// SPDX-License-Identifier: GPL-3.0-only

//! Host CLI: pairing, live snapshots in the foreground, recovery commands, the
//! background program's lifecycle and the client of the daemon's control
//! socket. The daemon (`cyd-hostd`) owns the serial port; while it runs,
//! commands that need the display go through it and never open the port themselves.

#[cfg(target_os = "macos")]
mod service;
#[cfg(windows)]
mod service_windows;

use cli::hooks;

use std::io;
use std::process::ExitCode;
use std::thread::sleep;
use std::time::Duration;

use hostcore::control::{self, json_string, simple_request};
use hostcore::daemon::Clock;
use hostcore::identity;
use hostcore::link::{
    Collected, Collectors, Link, LinkError, ServeEnd, ServeObserver, PAIR_TIMEOUT,
};
use hostcore::lock::{InstanceLock, LockError};
use hostcore::paths;
use metrics::wifi_context::{FixtureProvider, WifiContextProvider};
use platform::user::UserId;
use platform::wifi_context_server::{ServerConfig, WifiContextServer};
use protocol::{CommandOperation, CommandResult};

#[cfg(not(windows))]
macro_rules! service_usage {
    () => {
        "  service <action>   Manage the per-user LaunchAgent. Actions: install,
                     uninstall, start, stop, restart, status. Options:
                       --dry-run               print the plist and commands only
                       --no-load               (install) write the plist only
                       --daemon-path <path>    installed cyd-hostd (default:
                                               next to this program)
                       --launch-agents-dir <d> (default ~/Library/LaunchAgents)
                       --log-dir <d>           (default ~/Library/Logs/CYD System
                                               Monitor)
"
    };
}

#[cfg(windows)]
macro_rules! service_usage {
    () => {
        "  service <action>   Run the Host in the background for this user, from
                     sign-in (no administrator, no window). Actions: install,
                     uninstall, start, stop, restart, status. Options:
                       --dry-run               print what would be done only
                       --no-load               (install) do not start now
                       --daemon-path <path>    installed cyd-hostd.exe, with
                                               cyd-supervisor.exe beside it
                                               (default: next to this program)
                       --log-dir <d>           (default %LOCALAPPDATA%\\CYD
                                               System Monitor\\logs)
"
    };
}

const USAGE: &str = concat!(
    "\
usage: cyd-host <command> [--port <serial device>]

commands:
  run                Pair if needed, then send live snapshots once per second in
                     the foreground. Reconnects (with a new session) if the link
                     is lost. Refuses while the daemon owns the serial port.
  unpair             Ask the paired display to forget this computer.
  reset-calibration  Ask the paired display to clear touch calibration
                     and restart into guided calibration.
  forget             Forget the stored display on this computer only.
  status             Print the running daemon's status (one JSON line).
  monitors           List attached candidate displays (daemon required).
  pair [--port P]    Ask the daemon to start pairing; confirm the shown code on
                     the display. A display that already remembers five
                     computers asks which one to remove.
  pair-cancel        Ask the daemon to abandon a pairing attempt.
  stop               Ask the daemon to stop cleanly (exit 0; not restarted).
",
    service_usage!(),
    "  agent-event codex|claude|grok|gemini|opencode busy|idle
                     For an agent's hooks: record that the agent process
                     running the hook is busy or idle (shown on the Agents bar).
                     Reads nothing from the hook's input; always exits 0.
  hooks <action> [agent...]
                     Check, install or remove the agents' activity hooks (codex,
                     claude, grok, gemini, opencode; default all) so the Agents
                     bar shows busy and idle. Actions: status, install, remove.
                     Options:
                       --cyd-host <abs path>   binary the hooks run (default:
                                               this program)
                       --dry-run               (install, remove) print only
                       --trust                 (status, install) Codex hook
                                               trust: show it / grant it
                       --check                 (status) exit 1 unless every
                                               agent is installed or absent
                     Edits only each agent's hook config, keeps other hooks and
                     backs the file up first (<file>.bak-cyd-<timestamp>).
  help               Show this message.

When the daemon runs, unpair, reset-calibration and forget are sent to it.
`service status` exits 0 when the daemon is running and 3 otherwise.
"
);

fn port_arg(args: &[String]) -> Option<String> {
    option(args, "--port")
}

fn option(args: &[String], flag: &str) -> Option<String> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).cloned()
}

fn has(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

/// Prints drop counters only when something was dropped.
struct PrintObserver {
    server: Option<WifiContextServer>,
}

impl ServeObserver for PrintObserver {
    fn on_snapshot(&mut self, collected: &Collected) {
        let drops = self.server.as_ref().and_then(|s| {
            let n = s.stats();
            (n.malformed + n.oversized + n.out_of_order + n.wrong_uid + n.rate_limited > 0).then(
                || {
                    format!(
                        " (dropped: {} malformed, {} oversized, {} out of order, {} wrong uid, {} rate limited)",
                        n.malformed, n.oversized, n.out_of_order, n.wrong_uid, n.rate_limited
                    )
                },
            )
        });
        for line in collected.log_lines(drops) {
            println!("{line}");
        }
    }
}

/// Takes the single-instance lock, or explains who has it.
fn take_lock() -> Result<InstanceLock, ExitCode> {
    InstanceLock::acquire(&paths::run_dir()).map_err(|error| {
        match error {
            LockError::Held { .. } => eprintln!("error: {error}"),
            LockError::Io(_) => eprintln!("error: {error}"),
        }
        ExitCode::FAILURE
    })
}

fn connect(port: &str) -> Result<Link, LinkError> {
    let mut identity = identity::load_or_create()?;
    Link::connect(port, &mut identity)
}

fn run(port: &str) -> ExitCode {
    if let Err(error) = paths::check_usable(&paths::run_dir()) {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }
    let _lock = match take_lock() {
        Ok(lock) => lock,
        Err(code) => return code,
    };
    let clock = Clock::new();
    // The WiFi context provider socket. Failing to open it costs only the
    // optional context: traffic and Host Station Identity still flow.
    let (server, provider): (Option<WifiContextServer>, Box<dyn WifiContextProvider>) =
        match WifiContextServer::start(ServerConfig {
            dir: paths::run_dir(),
            user: UserId::current(),
            now_ms: clock.now_fn(),
        }) {
            Ok(server) => {
                println!("WiFi context socket: {}", server.socket_path().display());
                let provider = Box::new(server.provider());
                (Some(server), provider)
            }
            Err(error) => {
                println!("WiFi context provider unavailable ({error}); continuing without it");
                (None, Box::new(FixtureProvider::absent()))
            }
        };
    let mut collectors = Collectors::new(provider);
    let mut observer = PrintObserver { server };
    let (now, wall) = (clock.clone(), clock);
    loop {
        // A pairing identity that cannot be read is not "first use": stop
        // and say which file, instead of connecting as a stranger.
        let mut identity = match identity::load_or_create() {
            Ok(identity) => identity,
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::FAILURE;
            }
        };
        let outcome = Link::connect(port, &mut identity).and_then(|mut link| {
            link.serve(
                &mut collectors,
                &|| now.now_ms(),
                &|| wall.wall_ms(),
                &mut observer,
            )
        });
        match outcome {
            Err(LinkError::Io(error)) => {
                eprintln!("link lost ({error}); reconnecting in 2 s with a new session");
                sleep(Duration::from_secs(2));
            }
            // A display that is already paired and does not answer is busy
            // (guided calibration after a reset, a slow boot), not unpaired.
            Err(LinkError::Timeout(PAIR_TIMEOUT)) if identity.device.is_some() => {
                eprintln!("the display did not answer; retrying in 2 s with a new session");
                sleep(Duration::from_secs(2));
            }
            Ok(ServeEnd::Resync) => println!("resynchronizing after sleep/wake with a new session"),
            Ok(ServeEnd::DisplayRestarted) => {
                println!("the display restarted; reconnecting with a new session");
            }
            Ok(ServeEnd::CalibrationReset) => {
                println!("the display is restarting after a calibration reset; reconnecting");
                sleep(Duration::from_secs(2));
            }
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::FAILURE;
            }
            Ok(ServeEnd::Stopped | ServeEnd::Unpaired) => return ExitCode::SUCCESS,
        }
    }
}

/// Some(response line) when a daemon answers on its control socket, None when
/// there is no daemon to talk to.
fn ask_daemon(line: &str) -> Option<io::Result<String>> {
    match control::request(&paths::run_dir(), line, Duration::from_secs(25)) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            None
        }
        other => Some(other),
    }
}

/// Prints the daemon's reply; success means `"ok":true`.
fn show_reply(reply: io::Result<String>) -> ExitCode {
    match reply {
        Ok(text) => {
            println!("{text}");
            if text.contains("\"ok\":true") {
                if text.contains("\"cmd\":\"pair_start\"") {
                    // Beside the reply on stdout, which stays one JSON line.
                    eprintln!(
                        "Confirm the code (`cyd-host status`) on the display. A display that \
                         already remembers five computers asks which one to remove."
                    );
                }
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("error: the daemon did not answer: {e}");
            ExitCode::FAILURE
        }
    }
}

fn daemon_command(cmd: &str, port: Option<&str>) -> ExitCode {
    let line = match port {
        Some(port) => format!(
            "{{\"v\":{},\"cmd\":{},\"port\":{}}}",
            control::IPC_VERSION,
            json_string(cmd),
            json_string(port)
        ),
        None => simple_request(cmd),
    };
    match ask_daemon(&line) {
        Some(reply) => show_reply(reply),
        None => {
            eprintln!("error: the daemon is not running (no control socket); start it with `cyd-host service start`");
            ExitCode::FAILURE
        }
    }
}

fn command(port: &str, operation: CommandOperation, forget_device: bool) -> ExitCode {
    let name = match operation {
        CommandOperation::Unpair => "unpair",
        CommandOperation::CalibrationReset => "reset_calibration",
    };
    // The daemon owns the port while it runs: never open it from here then.
    if let Some(reply) = ask_daemon(&simple_request(name)) {
        return show_reply(reply);
    }
    let _lock = match take_lock() {
        Ok(lock) => lock,
        Err(code) => return code,
    };
    let outcome = connect(port).and_then(|mut link| link.command(operation));
    match outcome {
        Ok(CommandResult::Applied | CommandResult::AlreadyApplied) => {
            if forget_device {
                if let Ok(mut id) = identity::load_or_create() {
                    id.device = None;
                    let _ = identity::save(&id);
                }
            }
            println!("done");
            ExitCode::SUCCESS
        }
        Ok(CommandResult::Rejected) => {
            eprintln!("error: the display rejected the command");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn forget() -> ExitCode {
    if let Some(reply) = ask_daemon(&simple_request("forget")) {
        return show_reply(reply);
    }
    match identity::load_or_create() {
        Ok(mut id) => {
            id.device = None;
            match identity::save(&id) {
                Ok(()) => {
                    println!("forgot the stored display");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn service_command(args: &[String]) -> ExitCode {
    use service_windows::{Action, RealSystem, ServiceConfig};

    let action = match args.get(1).map(String::as_str) {
        Some("install") => Action::Install {
            load: !has(args, "--no-load"),
        },
        Some("uninstall") => Action::Uninstall,
        Some("start") => Action::Start,
        Some("stop") => Action::Stop,
        Some("restart") => Action::Restart,
        Some("status") => Action::Status,
        _ => {
            eprintln!(
                "error: service needs one of install, uninstall, start, stop, restart, status"
            );
            eprint!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    let dry_run = has(args, "--dry-run");
    let config = ServiceConfig {
        daemon_path: option(args, "--daemon-path")
            .map(Into::into)
            .unwrap_or_else(service_windows::default_daemon_path),
        log_dir: option(args, "--log-dir")
            .map(Into::into)
            .unwrap_or_else(paths::log_dir),
    };
    if !config.daemon_path.is_absolute() || !config.log_dir.is_absolute() {
        eprintln!("error: --daemon-path and --log-dir must be absolute paths");
        return ExitCode::FAILURE;
    }
    let run_dir = paths::run_dir();
    if let Err(error) = paths::check_usable(&run_dir) {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }
    match service_windows::perform(&config, &RealSystem { run_dir }, action, dry_run) {
        Ok(report) => {
            for line in &report.lines {
                println!("{line}");
            }
            if dry_run {
                println!("dry run: nothing was written, started or stopped");
            }
            let Some(status) = report.status else {
                return ExitCode::SUCCESS;
            };
            println!("{}", status.describe());
            if action == Action::Status && !status.running() {
                ExitCode::from(3)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "macos")]
fn service_command(args: &[String]) -> ExitCode {
    use service::{Action, DryRunLaunchctl, Launchctl, ServiceConfig, SystemLaunchctl};
    use std::rc::Rc;

    let action = match args.get(1).map(String::as_str) {
        Some("install") => Action::Install {
            load: !has(args, "--no-load"),
        },
        Some("uninstall") => Action::Uninstall,
        Some("start") => Action::Start,
        Some("stop") => Action::Stop,
        Some("restart") => Action::Restart,
        Some("status") => Action::Status,
        _ => {
            eprintln!(
                "error: service needs one of install, uninstall, start, stop, restart, status"
            );
            eprint!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    let dry_run = has(args, "--dry-run");
    let config = ServiceConfig {
        label: service::default_label(),
        daemon_path: option(args, "--daemon-path")
            .map(Into::into)
            .unwrap_or_else(service::default_daemon_path),
        launch_agents_dir: option(args, "--launch-agents-dir")
            .map(Into::into)
            .unwrap_or_else(service::default_launch_agents_dir),
        log_dir: option(args, "--log-dir")
            .map(Into::into)
            .unwrap_or_else(paths::log_dir),
        uid: UserId::current().uid().unwrap_or_default(),
    };
    if !config.daemon_path.is_absolute() {
        eprintln!("error: --daemon-path must be an absolute path");
        return ExitCode::FAILURE;
    }
    let dry = Rc::new(DryRunLaunchctl {
        commands: Default::default(),
    });
    let ctl: &dyn Launchctl = if dry_run {
        dry.as_ref()
    } else {
        &SystemLaunchctl
    };
    match service::perform(&config, ctl, action, dry_run) {
        Ok(report) => {
            for line in &report.lines {
                println!("{line}");
            }
            if dry_run {
                println!("dry run: nothing was written and no launchctl command was run");
            }
            match (action, report.status) {
                (Action::Status, Some(status)) => {
                    println!("{}", status.describe());
                    if status.running {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(3)
                    }
                }
                (_, Some(status)) => {
                    println!("{}", status.describe());
                    ExitCode::SUCCESS
                }
                _ => ExitCode::SUCCESS,
            }
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

/// The agents' hook entry point. It must never fail or slow the hook: any
/// problem is ignored and the exit status is always 0 (a non-zero status from a
/// pre-tool hook would block the tool).
fn agent_event(args: &[String]) -> ExitCode {
    record_agent_event(args);
    drain_stdin(Duration::from_secs(2));
    ExitCode::SUCCESS
}

/// Agents write JSON (which can include the prompt) to a hook's stdin; drain it
/// unread so the writer never sees a broken pipe. One that never closes it is
/// not waited for longer than `limit`.
fn drain_stdin(limit: Duration) {
    use io::IsTerminal;
    if io::stdin().is_terminal() {
        return;
    }
    let (done, drained) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
        let _ = done.send(());
    });
    let _ = drained.recv_timeout(limit);
}

fn record_agent_event(args: &[String]) {
    use metrics::agents::HookActivity;
    let activity = match (
        args.get(1).map(String::as_str),
        args.get(2).map(String::as_str),
    ) {
        (Some(agent), Some("busy")) => (agent, HookActivity::Busy),
        (Some(agent), Some("idle")) => (agent, HookActivity::Idle),
        _ => return,
    };
    let (agent, activity) = activity;
    let Some(agent) = metrics::agents::Agent::from_slug(agent) else {
        return;
    };
    if let Some(pid) = platform::agents::hook_caller_pid(agent) {
        let _ =
            platform::agents::record_hook_event(&paths::agent_events_dir(), agent, pid, activity);
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let name = args.first().map(String::as_str).unwrap_or("help");
    let needs_port = matches!(name, "run" | "unpair" | "reset-calibration");
    let port = port_arg(&args);
    if needs_port && port.is_none() {
        eprintln!("error: '{name}' needs --port <serial device>");
        eprint!("{USAGE}");
        return ExitCode::FAILURE;
    }
    match (name, port) {
        ("help" | "-h" | "--help", _) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        ("run", Some(port)) => run(&port),
        ("unpair", Some(port)) => command(&port, CommandOperation::Unpair, true),
        ("reset-calibration", Some(port)) => {
            command(&port, CommandOperation::CalibrationReset, false)
        }
        ("forget", _) => forget(),
        ("status", _) => daemon_command("status", None),
        ("monitors", _) => daemon_command("monitors", None),
        ("pair", port) => daemon_command("pair_start", port.as_deref()),
        ("pair-cancel", _) => daemon_command("pair_cancel", None),
        ("stop", _) => daemon_command("stop", None),
        ("service", _) => service_command(&args),
        ("agent-event", _) => agent_event(&args),
        ("hooks", _) => hooks::command(&args),
        (other, _) => {
            eprintln!("error: unknown command '{other}'");
            eprint!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn usage_mentions_every_command() {
        for word in [
            "run",
            "unpair",
            "reset-calibration",
            "forget",
            "status",
            "monitors",
            "pair-cancel",
            "stop",
            "service",
            "agent-event",
            "hooks",
            "--cyd-host",
            "--dry-run",
            "--trust",
            "--check",
            "help",
        ] {
            assert!(super::USAGE.contains(word), "{word}");
        }
    }

    #[test]
    fn port_argument_is_parsed() {
        let args: Vec<String> = ["run", "--port", "/dev/cu.x"].map(String::from).into();
        assert_eq!(super::port_arg(&args).as_deref(), Some("/dev/cu.x"));
        assert_eq!(super::port_arg(&args[..2]), None);
    }
}
