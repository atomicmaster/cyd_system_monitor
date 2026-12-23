// SPDX-License-Identifier: GPL-3.0-only

//! The per-user background program on Windows: `cyd-supervisor` started at
//! sign-in by a value in the user's `Run` registry key, which runs
//! `cyd-hostd` (ADR 0029). The registry, process starts and the running
//! programs sit behind a trait, so tests and `--dry-run` change nothing. No
//! administrator is involved.
//!
//! Uninstall removes only our `Run` value; pairing identity, histories and
//! logs are never touched here.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hostcore::control::{self, simple_request};
use hostcore::lock::{InstanceLock, LOCK_NAME};
use platform::background::{self, Started, APPROVED_KEY, RUN_KEY};

/// The name of our value in the `Run` key, which Task Manager also shows.
pub const VALUE_NAME: &str = "CYD System Monitor";
const SUPERVISOR: &str = "cyd-supervisor.exe";
const DAEMON: &str = "cyd-hostd.exe";
/// Windows does not run a longer `Run` value.
const RUN_VALUE_LIMIT: usize = 260;

pub struct ServiceConfig {
    pub daemon_path: PathBuf,
    pub log_dir: PathBuf,
}

impl ServiceConfig {
    /// The supervisor runs the daemon next to itself.
    pub fn supervisor_path(&self) -> PathBuf {
        self.daemon_path.with_file_name(SUPERVISOR)
    }

    pub fn command_line(&self) -> String {
        format!(
            "{} --log-dir {}",
            background::quote(&self.supervisor_path().to_string_lossy()),
            background::quote(&self.log_dir.to_string_lossy())
        )
    }
}

/// What answers on the control pipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Daemon {
    /// Its reply to `status`.
    Answering(String),
    /// A pipe is there but nothing useful comes back.
    Silent,
    Absent,
}

pub trait System {
    fn run_value(&self) -> io::Result<Option<String>>;
    fn set_run_value(&self, command_line: &str) -> io::Result<()>;
    fn delete_run_value(&self) -> io::Result<()>;
    /// Whether the Operator switched us off in Task Manager's "Startup apps".
    fn startup_off(&self) -> io::Result<bool>;
    fn is_file(&self, path: &Path) -> bool;
    /// `Some` with its pid while a supervisor runs.
    fn supervisor(&self) -> Option<Option<u32>>;
    fn daemon(&self) -> Daemon;
    /// `Some` with its pid while any process owns the serial port.
    fn port_owner(&self) -> Option<Option<u32>>;
    fn start(&self, command_line: &str) -> io::Result<Started>;
    fn request_supervisor_stop(&self) -> io::Result<()>;
    fn request_daemon_stop(&self);
}

/// The registry and the programs of this user.
pub struct RealSystem {
    pub run_dir: PathBuf,
}

/// How long the daemon may take to answer one question.
const ANSWER_WAIT: Duration = Duration::from_secs(5);

impl RealSystem {
    fn ask(&self, command: &str) -> io::Result<String> {
        control::request(&self.run_dir, &simple_request(command), ANSWER_WAIT)
    }
}

impl System for RealSystem {
    fn run_value(&self) -> io::Result<Option<String>> {
        background::read_string(RUN_KEY, VALUE_NAME)
    }

    fn set_run_value(&self, command_line: &str) -> io::Result<()> {
        background::write_string(RUN_KEY, VALUE_NAME, command_line)
    }

    fn delete_run_value(&self) -> io::Result<()> {
        background::delete_value(RUN_KEY, VALUE_NAME)
    }

    fn startup_off(&self) -> io::Result<bool> {
        let value = background::read_binary(APPROVED_KEY, VALUE_NAME)?;
        Ok(value.is_some_and(|bytes| switched_off(&bytes)))
    }

    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn supervisor(&self) -> Option<Option<u32>> {
        background::supervisor_running(&self.run_dir)
    }

    fn daemon(&self) -> Daemon {
        match self.ask("status") {
            Ok(reply) => Daemon::Answering(reply),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Daemon::Absent
            }
            // Something refused us or did not answer. Without the daemon's
            // lock it is no daemon, only a pipe under a name one left behind.
            Err(_) if !InstanceLock::is_held(&self.run_dir) => Daemon::Absent,
            Err(_) => Daemon::Silent,
        }
    }

    fn port_owner(&self) -> Option<Option<u32>> {
        InstanceLock::is_held(&self.run_dir).then(|| {
            std::fs::read_to_string(self.run_dir.join(LOCK_NAME))
                .ok()
                .and_then(|text| text.trim().parse().ok())
        })
    }

    fn start(&self, command_line: &str) -> io::Result<Started> {
        // Not the caller's working directory, which it would keep in use.
        let directory = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        background::start_detached(command_line, directory.as_deref())
    }

    fn request_supervisor_stop(&self) -> io::Result<()> {
        background::request_supervisor_stop(&self.run_dir)
    }

    fn request_daemon_stop(&self) {
        // Whether it worked is seen by looking again.
        let _ = self.ask("stop");
    }
}

/// The first byte of the "Startup apps" value is even when on, odd when off.
fn switched_off(value: &[u8]) -> bool {
    value.first().is_some_and(|byte| byte & 1 == 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install { load: bool },
    Uninstall,
    Start,
    Stop,
    Restart,
    Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceStatus {
    /// The command the `Run` value holds, if installed.
    pub command: Option<String>,
    pub startup_off: bool,
    pub supervisor: Option<Option<u32>>,
    pub daemon: Daemon,
    pub port_owner: Option<Option<u32>>,
}

impl ServiceStatus {
    pub fn running(&self) -> bool {
        matches!(self.daemon, Daemon::Answering(_))
    }

    pub fn describe(&self) -> String {
        let pid = |p: &Option<u32>| p.map_or("unknown".into(), |p| p.to_string());
        let mut lines = vec![format!(
            "installed: {}",
            if self.command.is_some() { "yes" } else { "no" }
        )];
        if let Some(command) = &self.command {
            lines.push(format!("command: {command}"));
            lines.push(format!(
                "start at sign-in: {}",
                if self.startup_off {
                    "off (turned off in Task Manager, Startup apps)"
                } else {
                    "on"
                }
            ));
        }
        lines.push(match &self.supervisor {
            Some(p) => format!("supervisor: running (pid {})", pid(p)),
            None => "supervisor: not running".into(),
        });
        lines.push(match (&self.daemon, &self.port_owner) {
            (Daemon::Answering(reply), _) => format!("daemon: running\nstatus: {reply}"),
            (Daemon::Silent, _) => "daemon: not answering".into(),
            (Daemon::Absent, Some(p)) => format!(
                "daemon: not running (another cyd-host process, pid {}, owns the serial port)",
                pid(p)
            ),
            (Daemon::Absent, None) => "daemon: not running".into(),
        });
        lines.join("\n")
    }
}

#[derive(Debug)]
pub struct Report {
    /// What was done or would be done, one line each.
    pub lines: Vec<String>,
    pub status: Option<ServiceStatus>,
}

/// How long to wait for the programs to start or end: a bounded number of
/// looks with a pause between them, so tests run with no pause. A daemon that
/// does not answer makes a look slow, so the time all pauses take is a limit
/// too.
pub struct Pacing {
    pub stop_polls: u32,
    pub start_polls: u32,
    pub delay: Duration,
}

impl Pacing {
    /// Whether `polls` looks since `started` have taken their time.
    fn is_over(&self, polls: u32, started: Instant) -> bool {
        !self.delay.is_zero() && started.elapsed() >= self.delay * polls
    }
}

impl Default for Pacing {
    fn default() -> Self {
        // Stopping allows for the supervisor's 10 s grace to a hung daemon.
        Pacing {
            stop_polls: 200,
            start_polls: 50,
            delay: Duration::from_millis(100),
        }
    }
}

fn query(system: &dyn System) -> Result<ServiceStatus, String> {
    let registry = |e| format!("cannot read the registry: {e}");
    Ok(ServiceStatus {
        command: system.run_value().map_err(registry)?,
        startup_off: system.startup_off().map_err(registry)?,
        supervisor: system.supervisor(),
        daemon: system.daemon(),
        port_owner: system.port_owner(),
    })
}

/// Stops the supervisor and the daemon and waits until both are gone.
fn stop(system: &dyn System, pacing: &Pacing, lines: &mut Vec<String>) -> Result<(), String> {
    let had_supervisor = system.supervisor().is_some();
    let mut had_daemon = system.daemon() != Daemon::Absent;
    if !had_supervisor && !had_daemon {
        lines.push("already stopped".into());
        return Ok(());
    }
    lines.push("asking the Host to stop".into());
    let started = Instant::now();
    for poll in 0..pacing.stop_polls {
        if poll > 0 {
            if pacing.is_over(pacing.stop_polls, started) {
                break;
            }
            std::thread::sleep(pacing.delay);
        }
        // Asked again each time: a supervisor that was still starting clears
        // an earlier request.
        let supervisor = system.supervisor().is_some();
        if supervisor {
            system
                .request_supervisor_stop()
                .map_err(|e| format!("cannot ask the supervisor to stop: {e}"))?;
        }
        let daemon = system.daemon();
        if daemon != Daemon::Absent {
            had_daemon = true;
            system.request_daemon_stop();
        }
        // The pipe closes before the port's lock is let go, and a new daemon
        // needs the lock.
        let gone = daemon == Daemon::Absent && (!had_daemon || system.port_owner().is_none());
        if !supervisor && gone {
            return Ok(());
        }
    }
    Err("the Host did not stop; try again, or end cyd-hostd in Task Manager".into())
}

fn start(
    config: &ServiceConfig,
    system: &dyn System,
    pacing: &Pacing,
    command_line: &str,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    let started = system
        .start(command_line)
        .map_err(|e| format!("cannot start the supervisor ({command_line}): {e}"))?;
    lines.push(format!("started the supervisor (pid {})", started.pid));
    if started.held_by_job {
        lines.push(
            "note: a job object around this terminal kept the Host inside it, so the Host may \
             end when the terminal does; it starts on its own at the next sign-in"
                .into(),
        );
    }
    let asked = Instant::now();
    for poll in 0..pacing.start_polls {
        if poll > 0 {
            if pacing.is_over(pacing.start_polls, asked) {
                break;
            }
            std::thread::sleep(pacing.delay);
        }
        if matches!(system.daemon(), Daemon::Answering(_)) {
            return Ok(());
        }
    }
    if system.supervisor().is_none() {
        return Err(format!(
            "the supervisor ended at once; see {}",
            config.log_dir.join("supervisor.log").display()
        ));
    }
    lines.push("the daemon has not answered yet; see the logs".into());
    Ok(())
}

fn not_installed() -> String {
    "the service is not installed; run `cyd-host service install`".into()
}

/// The checks an install makes before it writes anything.
fn check(config: &ServiceConfig, system: &dyn System) -> Result<(), String> {
    let is_daemon = config
        .daemon_path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(DAEMON));
    if !is_daemon {
        return Err(format!(
            "the daemon must be named {DAEMON}, which is what the supervisor runs"
        ));
    }
    for (what, path) in [
        ("daemon", config.daemon_path.clone()),
        ("supervisor", config.supervisor_path()),
    ] {
        if !system.is_file(&path) {
            return Err(format!("cannot find the {what} at {}", path.display()));
        }
    }
    let length = config.command_line().encode_utf16().count();
    if length > RUN_VALUE_LIMIT {
        return Err(format!(
            "the sign-in command would be {length} characters and Windows runs at most \
             {RUN_VALUE_LIMIT}; use shorter paths"
        ));
    }
    Ok(())
}

/// Performs `action`. With `dry_run` nothing changes; the report lists what
/// would happen.
pub fn perform(
    config: &ServiceConfig,
    system: &dyn System,
    action: Action,
    dry_run: bool,
) -> Result<Report, String> {
    perform_paced(config, system, &Pacing::default(), action, dry_run)
}

pub fn perform_paced(
    config: &ServiceConfig,
    system: &dyn System,
    pacing: &Pacing,
    action: Action,
    dry_run: bool,
) -> Result<Report, String> {
    let mut lines = Vec::new();
    let before = query(system)?;
    let value = format!(r#"HKCU\{RUN_KEY} "{VALUE_NAME}""#);
    let off_note = "note: you turned \"CYD System Monitor\" off in Task Manager (Startup apps), \
                    so it will not start at sign-in; turn it on there if you want that";
    match action {
        Action::Status => {
            return Ok(Report {
                lines,
                status: Some(before),
            })
        }
        Action::Install { load } => {
            let command_line = config.command_line();
            if dry_run {
                lines.push(format!("would write {value} = {command_line}"));
                if load {
                    lines.push("would stop a running Host and start the supervisor".into());
                }
            } else {
                check(config, system)?;
                system
                    .set_run_value(&command_line)
                    .map_err(|e| format!("cannot write the registry: {e}"))?;
                lines.push(format!("wrote {value} = {command_line}"));
                if load {
                    if before.supervisor.is_some() || before.daemon != Daemon::Absent {
                        stop(system, pacing, &mut lines)?;
                    }
                    start(config, system, pacing, &command_line, &mut lines)?;
                }
            }
            if before.startup_off {
                lines.push(off_note.into());
            }
        }
        Action::Uninstall => {
            if dry_run {
                lines.push("would stop the Host".into());
                if before.command.is_some() {
                    lines.push(format!("would remove {value}"));
                }
            } else {
                stop(system, pacing, &mut lines)?;
                if before.command.is_some() {
                    system
                        .delete_run_value()
                        .map_err(|e| format!("cannot write the registry: {e}"))?;
                    lines.push(format!("removed {value}"));
                }
            }
            lines.push(
                "kept: pairing identity, histories and logs (erasing them is a separate action)"
                    .into(),
            );
        }
        Action::Start | Action::Restart => {
            let restart = action == Action::Restart;
            let command_line = match &before.command {
                Some(command) => command.clone(),
                None if dry_run => config.command_line(),
                None => return Err(not_installed()),
            };
            if dry_run {
                if restart {
                    lines.push("would stop the Host".into());
                }
                lines.push(format!("would start {command_line}"));
            } else if restart {
                stop(system, pacing, &mut lines)?;
                start(config, system, pacing, &command_line, &mut lines)?;
            } else if before.supervisor.is_some() {
                lines.push("already running".into());
            } else {
                start(config, system, pacing, &command_line, &mut lines)?;
            }
            if before.startup_off {
                lines.push(off_note.into());
            }
        }
        Action::Stop => {
            if dry_run {
                lines.push("would stop the Host".into());
            } else {
                stop(system, pacing, &mut lines)?;
                lines.push("stopped until `service start` or the next sign-in".into());
            }
        }
    }
    let status = if dry_run { None } else { Some(query(system)?) };
    Ok(Report { lines, status })
}

/// The daemon sits next to the CLI unless told otherwise.
pub fn default_daemon_path() -> PathBuf {
    std::env::current_exe()
        .map(|exe| exe.with_file_name(DAEMON))
        .unwrap_or_else(|_| DAEMON.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// One user's registry value and programs. Every change is recorded.
    #[derive(Default)]
    struct Fake {
        value: RefCell<Option<String>>,
        off: bool,
        missing: Option<&'static str>,
        supervisor: Cell<bool>,
        daemon: Cell<bool>,
        /// A `cyd-host run` holds the port and cannot be asked to stop.
        foreground: bool,
        /// Looks until a stopped supervisor is gone.
        lingering: Cell<u32>,
        ignores_stop: bool,
        start_dies: bool,
        held_by_job: bool,
        /// How long the daemon keeps every question waiting.
        answers_after: Duration,
        calls: RefCell<Vec<String>>,
    }

    impl Fake {
        fn installed_and_running() -> Fake {
            let fake = Fake::default();
            *fake.value.borrow_mut() = Some(config().command_line());
            fake.supervisor.set(true);
            fake.daemon.set(true);
            fake
        }

        fn record(&self, what: impl Into<String>) {
            self.calls.borrow_mut().push(what.into());
        }

        fn called(&self, what: &str) -> usize {
            self.calls.borrow().iter().filter(|c| *c == what).count()
        }
    }

    impl System for Fake {
        fn run_value(&self) -> io::Result<Option<String>> {
            Ok(self.value.borrow().clone())
        }
        fn set_run_value(&self, command_line: &str) -> io::Result<()> {
            self.record("set");
            *self.value.borrow_mut() = Some(command_line.into());
            Ok(())
        }
        fn delete_run_value(&self) -> io::Result<()> {
            self.record("delete");
            *self.value.borrow_mut() = None;
            Ok(())
        }
        fn startup_off(&self) -> io::Result<bool> {
            Ok(self.off)
        }
        fn is_file(&self, path: &Path) -> bool {
            self.missing.is_none_or(|name| !path.ends_with(name))
        }
        fn supervisor(&self) -> Option<Option<u32>> {
            if self.lingering.get() > 0 {
                self.lingering.set(self.lingering.get() - 1);
                if self.lingering.get() == 0 {
                    self.supervisor.set(false);
                }
            }
            self.supervisor.get().then_some(Some(10))
        }
        fn daemon(&self) -> Daemon {
            std::thread::sleep(self.answers_after);
            match self.daemon.get() {
                true if !self.answers_after.is_zero() => Daemon::Silent,
                true => Daemon::Answering("{\"ok\":true}".into()),
                false => Daemon::Absent,
            }
        }
        fn port_owner(&self) -> Option<Option<u32>> {
            (self.daemon.get() || self.foreground).then_some(Some(11))
        }
        fn start(&self, command_line: &str) -> io::Result<Started> {
            self.record(format!("start {command_line}"));
            self.supervisor.set(!self.start_dies);
            self.daemon.set(!self.start_dies && !self.foreground);
            Ok(Started {
                pid: 10,
                held_by_job: self.held_by_job,
            })
        }
        fn request_supervisor_stop(&self) -> io::Result<()> {
            self.record("stop supervisor");
            if !self.ignores_stop && self.lingering.get() == 0 {
                self.lingering.set(3);
            }
            Ok(())
        }
        fn request_daemon_stop(&self) {
            self.record("stop daemon");
            if !self.ignores_stop {
                self.daemon.set(false);
            }
        }
    }

    fn config() -> ServiceConfig {
        ServiceConfig {
            daemon_path: r"C:\Program Files\CYD\cyd-hostd.exe".into(),
            log_dir: r"C:\Users\a b\logs".into(),
        }
    }

    fn quick() -> Pacing {
        Pacing {
            stop_polls: 10,
            start_polls: 3,
            delay: Duration::ZERO,
        }
    }

    fn act(fake: &Fake, action: Action) -> Result<Report, String> {
        perform_paced(&config(), fake, &quick(), action, false)
    }

    const COMMAND: &str =
        r#""C:\Program Files\CYD\cyd-supervisor.exe" --log-dir "C:\Users\a b\logs""#;

    #[test]
    fn paths_with_spaces_are_quoted_in_the_sign_in_command() {
        assert_eq!(config().command_line(), COMMAND);
    }

    #[test]
    fn install_writes_the_value_and_starts_and_doing_it_again_restarts() {
        let fake = Fake::default();
        let report = act(&fake, Action::Install { load: true }).unwrap();
        assert_eq!(fake.value.borrow().as_deref(), Some(COMMAND));
        assert!(report.status.unwrap().running());
        assert_eq!(fake.called("stop supervisor"), 0);
        act(&fake, Action::Install { load: true }).unwrap();
        assert_eq!(fake.value.borrow().as_deref(), Some(COMMAND));
        assert!(fake.called("stop supervisor") > 0);
        assert_eq!(fake.called(&format!("start {COMMAND}")), 2);
        assert!(fake.supervisor.get() && fake.daemon.get());
    }

    #[test]
    fn install_without_load_only_writes() {
        let fake = Fake::default();
        act(&fake, Action::Install { load: false }).unwrap();
        assert_eq!(*fake.calls.borrow(), ["set"]);
    }

    #[test]
    fn install_refuses_missing_binaries_other_names_and_long_commands() {
        for missing in [DAEMON, SUPERVISOR] {
            let fake = Fake {
                missing: Some(missing),
                ..Fake::default()
            };
            let error = act(&fake, Action::Install { load: true }).unwrap_err();
            assert!(error.contains("cannot find"), "{error}");
            assert!(fake.calls.borrow().is_empty());
        }
        for (daemon, log_dir, expected) in [
            (r"C:\x\other.exe", r"C:\l".to_string(), "must be named"),
            (
                r"C:\x\cyd-hostd.exe",
                format!(r"C:\{}", "l".repeat(300)),
                "260",
            ),
        ] {
            let config = ServiceConfig {
                daemon_path: daemon.into(),
                log_dir: log_dir.into(),
            };
            let fake = Fake::default();
            let error = perform_paced(
                &config,
                &fake,
                &quick(),
                Action::Install { load: true },
                false,
            )
            .unwrap_err();
            assert!(error.contains(expected), "{error}");
            assert!(fake.calls.borrow().is_empty());
        }
    }

    #[test]
    fn the_task_manager_switch_is_reported_and_left_alone() {
        assert!(!switched_off(&[2, 0, 0, 0]));
        assert!(!switched_off(&[6, 0]));
        assert!(switched_off(&[3, 0, 0, 0]));
        assert!(switched_off(&[7]));
        assert!(!switched_off(&[]));
        let fake = Fake {
            off: true,
            ..Fake::default()
        };
        for action in [Action::Install { load: true }, Action::Restart] {
            let report = act(&fake, action).unwrap();
            assert!(report.lines.iter().any(|l| l.contains("Startup apps")));
            assert!(report.status.unwrap().describe().contains("sign-in: off"));
        }
    }

    #[test]
    fn uninstall_stops_and_removes_only_the_value() {
        let fake = Fake::installed_and_running();
        let report = act(&fake, Action::Uninstall).unwrap();
        assert_eq!(fake.called("delete"), 1);
        assert!(!fake.supervisor.get() && !fake.daemon.get());
        assert!(report.lines.iter().any(|l| l.starts_with("kept:")));
        assert!(report.status.unwrap().describe().contains("installed: no"));
        act(&fake, Action::Uninstall).unwrap();
        assert_eq!(fake.called("delete"), 1);
    }

    #[test]
    fn start_needs_an_install_and_runs_the_installed_command() {
        let fake = Fake::default();
        let error = act(&fake, Action::Start).unwrap_err();
        assert!(error.contains("not installed"), "{error}");
        assert!(act(&fake, Action::Restart).is_err());
        assert!(fake.calls.borrow().is_empty());

        *fake.value.borrow_mut() = Some("\"D:\\other\\s.exe\"".into());
        act(&fake, Action::Start).unwrap();
        assert_eq!(fake.called("start \"D:\\other\\s.exe\""), 1);
        let again = act(&fake, Action::Start).unwrap();
        assert!(again.lines.contains(&"already running".to_string()));
        assert_eq!(fake.called("start \"D:\\other\\s.exe\""), 1);
    }

    #[test]
    fn stop_waits_for_both_and_says_when_there_was_nothing_to_stop() {
        let fake = Fake::installed_and_running();
        let report = act(&fake, Action::Stop).unwrap();
        assert!(!report.status.unwrap().running());
        assert!(fake.called("stop supervisor") >= 2);
        assert_eq!(fake.called("delete"), 0);
        let again = act(&fake, Action::Stop).unwrap();
        assert_eq!(again.lines[0], "already stopped");
    }

    #[test]
    fn a_daemon_that_never_answers_does_not_hold_stop_up_for_long() {
        let fake = Fake {
            ignores_stop: true,
            answers_after: Duration::from_millis(50),
            ..Fake::installed_and_running()
        };
        let pacing = Pacing {
            stop_polls: 100,
            start_polls: 100,
            delay: Duration::from_millis(1),
        };
        let asked = Instant::now();
        assert!(stop(&fake, &pacing, &mut Vec::new()).is_err());
        assert!(asked.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_pipe_without_the_daemons_lock_is_no_daemon() {
        let run_dir = std::env::temp_dir().join(format!("cyd-fakepipe-{}", std::process::id()));
        let _pipe = platform::ipc::Listener::bind(&run_dir, control::SOCKET_NAME).unwrap();
        // The pipe is there, but nobody answers and nobody holds the lock.
        let system = RealSystem {
            run_dir: run_dir.clone(),
        };
        assert_eq!(system.daemon(), Daemon::Absent);
        drop(_pipe);
        let _ = std::fs::remove_dir_all(&run_dir);
    }

    #[test]
    fn stop_ends_a_supervisor_waiting_between_starts() {
        let fake = Fake::installed_and_running();
        fake.daemon.set(false);
        act(&fake, Action::Stop).unwrap();
        assert!(!fake.supervisor.get());
        assert_eq!(fake.called("stop daemon"), 0);
    }

    #[test]
    fn a_host_that_does_not_stop_is_an_error_and_stays_installed() {
        let fake = Fake {
            ignores_stop: true,
            ..Fake::installed_and_running()
        };
        for action in [Action::Stop, Action::Restart, Action::Uninstall] {
            let error = act(&fake, action).unwrap_err();
            assert!(error.contains("did not stop"), "{error}");
        }
        assert_eq!(fake.called("delete"), 0);
    }

    #[test]
    fn restart_stops_then_starts() {
        let fake = Fake::installed_and_running();
        act(&fake, Action::Restart).unwrap();
        let calls = fake.calls.borrow();
        assert_eq!(calls.first().map(String::as_str), Some("stop supervisor"));
        assert_eq!(calls.last().unwrap(), &format!("start {COMMAND}"));
    }

    #[test]
    fn a_start_reports_a_job_that_holds_it_and_a_supervisor_that_dies() {
        let fake = Fake {
            held_by_job: true,
            ..Fake::default()
        };
        let report = act(&fake, Action::Install { load: true }).unwrap();
        assert!(report.lines.iter().any(|l| l.contains("job object")));

        let fake = Fake {
            start_dies: true,
            ..Fake::default()
        };
        let error = act(&fake, Action::Install { load: true }).unwrap_err();
        assert!(error.contains("supervisor.log"), "{error}");
    }

    #[test]
    fn a_foreground_run_is_named_and_left_running() {
        let fake = Fake {
            foreground: true,
            ..Fake::default()
        };
        let status = act(&fake, Action::Status).unwrap().status.unwrap();
        assert!(!status.running());
        assert!(status.describe().contains("pid 11, owns the serial port"));
        act(&fake, Action::Stop).unwrap();
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn status_shows_what_is_installed_and_running() {
        let fake = Fake::installed_and_running();
        let report = act(&fake, Action::Status).unwrap();
        assert!(report.lines.is_empty());
        let text = report.status.unwrap().describe();
        for part in [
            "installed: yes",
            COMMAND,
            "start at sign-in: on",
            "supervisor: running (pid 10)",
            "daemon: running",
            "{\"ok\":true}",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }

    #[test]
    fn a_dry_run_changes_nothing() {
        for action in [
            Action::Install { load: true },
            Action::Uninstall,
            Action::Start,
            Action::Stop,
            Action::Restart,
        ] {
            let fake = Fake::installed_and_running();
            let report = perform_paced(&config(), &fake, &quick(), action, true).unwrap();
            assert!(fake.calls.borrow().is_empty(), "{action:?}");
            assert!(report.status.is_none());
            assert!(report.lines.iter().any(|l| l.starts_with("would")));
        }
    }
}
