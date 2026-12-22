// SPDX-License-Identifier: GPL-3.0-only

//! Per-user LaunchAgent lifecycle for `cyd-hostd`: generate the plist, and
//! drive it with `launchctl bootstrap/bootout/kickstart/print` in the caller's
//! `gui/<uid>` domain. `launchctl` sits behind a trait so tests (and
//! `--dry-run`) never touch the real launchd, and the LaunchAgents directory
//! is a parameter so tests use a temp directory. No root is involved.
//!
//! Uninstall removes only the plist and the launchd registration; pairing
//! identity, histories and logs are never touched here (erase is a separate,
//! later action).

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

/// The launchd label of the per-user daemon. A placeholder until R01 fixes the
/// product's reverse-DNS identifier.
const SERVICE_LABEL: &str = "com.cydsystemmonitor.hostd";

/// Which launchd domain and label an operation targets.
pub struct ServiceConfig {
    pub label: String,
    pub daemon_path: PathBuf,
    pub launch_agents_dir: PathBuf,
    pub log_dir: PathBuf,
    pub uid: u32,
}

impl ServiceConfig {
    pub fn plist_path(&self) -> PathBuf {
        self.launch_agents_dir.join(format!("{}.plist", self.label))
    }

    fn domain(&self) -> String {
        format!("gui/{}", self.uid)
    }

    fn target(&self) -> String {
        format!("gui/{}/{}", self.uid, self.label)
    }
}

pub fn default_label() -> String {
    SERVICE_LABEL.to_string()
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The LaunchAgent property list. `KeepAlive/SuccessfulExit=false` restarts
/// the daemon after a crash or failure but not after a clean stop (exit 0);
/// `Adaptive` lets launchd raise the priority while the app is interacted
/// with rather than pinning a once-per-second sampler to background QoS.
pub fn render_plist(config: &ServiceConfig) -> String {
    let log = xml(&config.log_dir.join("hostd-launchd.log").to_string_lossy());
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n\
<dict>\n\
\t<key>Label</key>\n\
\t<string>{label}</string>\n\
\t<key>ProgramArguments</key>\n\
\t<array>\n\
\t\t<string>{daemon}</string>\n\
\t\t<string>--log-dir</string>\n\
\t\t<string>{logs}</string>\n\
\t</array>\n\
\t<key>RunAtLoad</key>\n\
\t<true/>\n\
\t<key>KeepAlive</key>\n\
\t<dict>\n\
\t\t<key>SuccessfulExit</key>\n\
\t\t<false/>\n\
\t</dict>\n\
\t<key>ProcessType</key>\n\
\t<string>Adaptive</string>\n\
\t<key>ThrottleInterval</key>\n\
\t<integer>10</integer>\n\
\t<key>LimitLoadToSessionType</key>\n\
\t<string>Aqua</string>\n\
\t<key>StandardOutPath</key>\n\
\t<string>{log}</string>\n\
\t<key>StandardErrorPath</key>\n\
\t<string>{log}</string>\n\
</dict>\n\
</plist>\n",
        label = xml(&config.label),
        daemon = xml(&config.daemon_path.to_string_lossy()),
        logs = xml(&config.log_dir.to_string_lossy()),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchctlOutput {
    pub code: i32,
    pub stdout: String,
}

pub trait Launchctl {
    fn run(&self, args: &[String]) -> io::Result<LaunchctlOutput>;
}

pub struct SystemLaunchctl;

impl Launchctl for SystemLaunchctl {
    fn run(&self, args: &[String]) -> io::Result<LaunchctlOutput> {
        let out = Command::new("/bin/launchctl").args(args).output()?;
        Ok(LaunchctlOutput {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned()
                + &String::from_utf8_lossy(&out.stderr),
        })
    }
}

/// Runs nothing: records the commands that would run and reports "not loaded".
pub struct DryRunLaunchctl {
    pub commands: std::cell::RefCell<Vec<String>>,
}

impl Launchctl for DryRunLaunchctl {
    fn run(&self, args: &[String]) -> io::Result<LaunchctlOutput> {
        if args.first().map(String::as_str) == Some("print") {
            return Ok(LaunchctlOutput {
                code: 113,
                stdout: String::new(),
            });
        }
        self.commands
            .borrow_mut()
            .push(format!("launchctl {}", args.join(" ")));
        Ok(LaunchctlOutput {
            code: 0,
            stdout: String::new(),
        })
    }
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

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServiceStatus {
    pub installed: bool,
    pub loaded: bool,
    pub running: bool,
    pub pid: Option<u32>,
}

impl ServiceStatus {
    pub fn describe(&self) -> String {
        format!(
            "installed: {}\nloaded: {}\nrunning: {}\npid: {}",
            yes(self.installed),
            yes(self.loaded),
            yes(self.running),
            self.pid.map_or("none".into(), |p| p.to_string())
        )
    }
}

fn yes(v: bool) -> &'static str {
    if v {
        "yes"
    } else {
        "no"
    }
}

/// Reads `state = running` and `pid = N` from the top level (one tab of
/// indent) of `launchctl print` output.
pub fn parse_print(output: &str) -> (bool, Option<u32>) {
    let mut running = false;
    let mut pid = None;
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix('\t') {
            if rest.starts_with('\t') {
                continue; // nested (arguments, environment, endpoints)
            }
            if let Some(state) = rest.strip_prefix("state = ") {
                running = state.trim() == "running";
            } else if let Some(p) = rest.strip_prefix("pid = ") {
                pid = p.trim().parse().ok();
            }
        }
    }
    (running, pid)
}

#[derive(Debug)]
pub struct Report {
    /// What was done or would be done, one line each.
    pub lines: Vec<String>,
    pub status: Option<ServiceStatus>,
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn query(config: &ServiceConfig, ctl: &dyn Launchctl) -> Result<ServiceStatus, String> {
    let out = ctl
        .run(&args(&["print", &config.target()]))
        .map_err(|e| format!("cannot run launchctl: {e}"))?;
    let loaded = out.code == 0;
    let (running, pid) = if loaded {
        parse_print(&out.stdout)
    } else {
        (false, None)
    };
    Ok(ServiceStatus {
        installed: config.plist_path().is_file(),
        loaded,
        running,
        pid,
    })
}

fn launchctl(ctl: &dyn Launchctl, list: &[&str], lines: &mut Vec<String>) -> Result<(), String> {
    let out = ctl
        .run(&args(list))
        .map_err(|e| format!("cannot run launchctl: {e}"))?;
    lines.push(format!("launchctl {}", list.join(" ")));
    if out.code != 0 {
        return Err(format!(
            "launchctl {} failed ({}): {}",
            list.join(" "),
            out.code,
            out.stdout.trim()
        ));
    }
    Ok(())
}

/// `launchctl bootout` exit codes that mean the job is not loaded (any more).
const ALREADY_UNLOADED: [i32; 2] = [3, 113];
/// `launchctl bootstrap` exit codes launchd gives while it is still busy with
/// the same label (5, an I/O error, or 37, an operation in progress).
const TRANSIENT_BOOTSTRAP: [i32; 2] = [5, 37];

/// Boots the job out and waits until launchd really has dropped it:
/// `bootout` can return while the old job is still going away, and a
/// `bootstrap` or a status read in that window sees the old job. An exit
/// code saying it was not loaded is the state we wanted, so it is not an error.
fn bootout(
    config: &ServiceConfig,
    ctl: &dyn Launchctl,
    pacing: &Pacing,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    let list = ["bootout", &config.target()];
    let out = ctl
        .run(&args(&list))
        .map_err(|e| format!("cannot run launchctl: {e}"))?;
    lines.push(format!("launchctl {}", list.join(" ")));
    if out.code != 0 && !ALREADY_UNLOADED.contains(&out.code) {
        return Err(format!(
            "launchctl {} failed ({}): {}",
            list.join(" "),
            out.code,
            out.stdout.trim()
        ));
    }
    for poll in 0..pacing.unload_polls {
        if poll > 0 {
            std::thread::sleep(pacing.delay);
        }
        if !query(config, ctl)?.loaded {
            return Ok(());
        }
    }
    Err(format!(
        "{} is still loaded in launchd after bootout; try again in a moment",
        config.label
    ))
}

/// `launchctl bootstrap`, retried a few times on the transient failures
/// launchd gives while a previous job of the same label is still going away.
fn bootstrap(
    config: &ServiceConfig,
    ctl: &dyn Launchctl,
    pacing: &Pacing,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    let plist = config.plist_path();
    let list = ["bootstrap", &config.domain(), &plist.to_string_lossy()];
    for attempt in 1..=pacing.bootstrap_attempts.max(1) {
        let out = ctl
            .run(&args(&list))
            .map_err(|e| format!("cannot run launchctl: {e}"))?;
        lines.push(format!("launchctl {}", list.join(" ")));
        if out.code == 0 {
            return Ok(());
        }
        if !TRANSIENT_BOOTSTRAP.contains(&out.code) || attempt >= pacing.bootstrap_attempts {
            return Err(format!(
                "launchctl {} failed ({}): {}",
                list.join(" "),
                out.code,
                out.stdout.trim()
            ));
        }
        std::thread::sleep(pacing.delay);
    }
    unreachable!("the loop returns on its last attempt")
}

fn write_plist(config: &ServiceConfig, lines: &mut Vec<String>) -> Result<(), String> {
    let io_err = |what: &str, e: io::Error| format!("{what}: {e}");
    fs::create_dir_all(&config.launch_agents_dir)
        .map_err(|e| io_err("cannot create the LaunchAgents directory", e))?;
    fs::create_dir_all(&config.log_dir)
        .map_err(|e| io_err("cannot create the log directory", e))?;
    fs::set_permissions(&config.log_dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| io_err("cannot restrict the log directory", e))?;
    let path = config.plist_path();
    let (tmp, mut file) = create_temp(&path).map_err(|e| io_err("cannot write the plist", e))?;
    let written = file
        .write_all(render_plist(config).as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| io_err("cannot write the plist", e))
        .and_then(|()| {
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644))
                .map_err(|e| io_err("cannot set the plist mode", e))
        })
        .and_then(|()| fs::rename(&tmp, &path).map_err(|e| io_err("cannot install the plist", e)));
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    lines.push(format!("wrote {}", path.display()));
    Ok(())
}

/// A new file next to `path`, named uniquely and created with `create_new` so
/// an existing file or link of that name is never opened.
fn create_temp(path: &std::path::Path) -> io::Result<(PathBuf, fs::File)> {
    let mut last = None;
    for n in 0..100 {
        let tmp = path.with_extension(format!("plist.{}.{n}.tmp", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&tmp)
        {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no free temporary name")))
}

/// Performs `action`. With `dry_run` nothing on disk changes and `ctl` should
/// be a [`DryRunLaunchctl`]; the report lists what would happen.
pub fn perform(
    config: &ServiceConfig,
    ctl: &dyn Launchctl,
    action: Action,
    dry_run: bool,
) -> Result<Report, String> {
    perform_paced(config, ctl, &Pacing::default(), action, dry_run)
}

/// How long to wait for launchd; the wait is a bounded number of polls with a
/// pause between them, so tests run it with no pause.
pub struct Pacing {
    pub unload_polls: u32,
    pub bootstrap_attempts: u32,
    pub delay: Duration,
}

impl Default for Pacing {
    fn default() -> Self {
        Pacing {
            unload_polls: 100,
            bootstrap_attempts: 5,
            delay: Duration::from_millis(100),
        }
    }
}

pub fn perform_paced(
    config: &ServiceConfig,
    ctl: &dyn Launchctl,
    pacing: &Pacing,
    action: Action,
    dry_run: bool,
) -> Result<Report, String> {
    let mut lines = Vec::new();
    let before = query(config, ctl)?;
    match action {
        Action::Status => {
            return Ok(Report {
                lines,
                status: Some(before),
            })
        }
        Action::Install { load } => {
            if !dry_run {
                let meta = fs::metadata(&config.daemon_path).map_err(|e| {
                    format!(
                        "cannot find the daemon at {}: {e}",
                        config.daemon_path.display()
                    )
                })?;
                if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
                    return Err(format!(
                        "{} is not an executable file",
                        config.daemon_path.display()
                    ));
                }
                write_plist(config, &mut lines)?;
            } else {
                lines.push(format!("would write {}:", config.plist_path().display()));
                lines.push(render_plist(config));
            }
            if load {
                if before.loaded {
                    bootout(config, ctl, pacing, &mut lines)?;
                }
                bootstrap(config, ctl, pacing, &mut lines)?;
            }
        }
        Action::Uninstall => {
            if before.loaded {
                bootout(config, ctl, pacing, &mut lines)?;
            }
            if before.installed && !dry_run {
                fs::remove_file(config.plist_path())
                    .map_err(|e| format!("cannot remove the plist: {e}"))?;
                lines.push(format!("removed {}", config.plist_path().display()));
            } else if before.installed {
                lines.push(format!("would remove {}", config.plist_path().display()));
            }
            lines.push(
                "kept: pairing identity, histories and logs (erasing them is a separate action)"
                    .into(),
            );
        }
        Action::Start => {
            if !before.installed && !dry_run {
                return Err("the service is not installed; run `cyd-host service install`".into());
            }
            if !before.loaded {
                bootstrap(config, ctl, pacing, &mut lines)?;
            } else if !before.running {
                launchctl(ctl, &["kickstart", &config.target()], &mut lines)?;
            } else {
                lines.push("already running".into());
            }
        }
        Action::Stop => {
            if before.loaded {
                bootout(config, ctl, pacing, &mut lines)?;
                lines.push("stopped until `service start` or the next login".into());
            } else {
                lines.push("already stopped".into());
            }
        }
        Action::Restart => {
            if !before.installed && !dry_run {
                return Err("the service is not installed; run `cyd-host service install`".into());
            }
            if before.loaded {
                launchctl(ctl, &["kickstart", "-k", &config.target()], &mut lines)?;
            } else {
                bootstrap(config, ctl, pacing, &mut lines)?;
            }
        }
    }
    let status = if dry_run {
        None
    } else {
        Some(query(config, ctl)?)
    };
    Ok(Report { lines, status })
}

/// `~/Library/LaunchAgents`.
pub fn default_launch_agents_dir() -> PathBuf {
    platform::paths::launch_agents_dir().unwrap_or_else(|_| platform::paths::UNUSABLE.into())
}

/// The daemon sits next to the CLI unless told otherwise.
pub fn default_daemon_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("cyd-hostd")))
        .unwrap_or_else(|| PathBuf::from("cyd-hostd"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::Path;
    use std::time::Duration;

    /// A launchctl that models one job: loaded/running state changes with the
    /// verbs, and every call is recorded.
    ///
    /// Like launchd, `bootout` returns before the job is gone: the job stays
    /// loaded for `unload_polls` further `print` calls, and a `bootstrap` in
    /// that window fails with exit 5. `transient_bootstraps` makes the next
    /// that many bootstraps fail with exit 37.
    struct Fake {
        loaded: RefCell<bool>,
        running: RefCell<bool>,
        calls: RefCell<Vec<String>>,
        unload_polls: RefCell<u32>,
        unloading: RefCell<u32>,
        transient_bootstraps: RefCell<u32>,
    }

    impl Fake {
        fn new() -> Self {
            Fake {
                loaded: RefCell::new(false),
                running: RefCell::new(false),
                calls: RefCell::new(Vec::new()),
                unload_polls: RefCell::new(2),
                unloading: RefCell::new(0),
                transient_bootstraps: RefCell::new(0),
            }
        }

        fn calls_starting(&self, verb: &str) -> usize {
            self.calls
                .borrow()
                .iter()
                .filter(|c| c.starts_with(verb))
                .count()
        }
    }

    /// No waiting in tests; the bounds are what they check.
    fn quick() -> Pacing {
        Pacing {
            unload_polls: 10,
            bootstrap_attempts: 4,
            delay: Duration::ZERO,
        }
    }

    impl Launchctl for Fake {
        fn run(&self, args: &[String]) -> io::Result<LaunchctlOutput> {
            self.calls.borrow_mut().push(args.join(" "));
            let ok = |stdout: &str| {
                Ok(LaunchctlOutput {
                    code: 0,
                    stdout: stdout.into(),
                })
            };
            let fail = |code: i32, why: &str| {
                Ok(LaunchctlOutput {
                    code,
                    stdout: why.into(),
                })
            };
            match args[0].as_str() {
                "print" if *self.loaded.borrow() => {
                    let shown = if *self.running.borrow() {
                        include_str!("../fixtures/service/launchctl-print-running.txt")
                    } else {
                        include_str!("../fixtures/service/launchctl-print-waiting.txt")
                    };
                    let mut unloading = self.unloading.borrow_mut();
                    if *unloading > 0 {
                        *unloading -= 1;
                        if *unloading == 0 {
                            *self.loaded.borrow_mut() = false;
                            *self.running.borrow_mut() = false;
                        }
                    }
                    ok(shown)
                }
                "print" => Ok(LaunchctlOutput {
                    code: 113,
                    stdout: "Could not find service".into(),
                }),
                "bootstrap" if *self.loaded.borrow() => fail(5, "Input/output error"),
                "bootstrap" if *self.transient_bootstraps.borrow() > 0 => {
                    *self.transient_bootstraps.borrow_mut() -= 1;
                    fail(37, "Operation already in progress")
                }
                "bootstrap" => {
                    *self.loaded.borrow_mut() = true;
                    *self.running.borrow_mut() = true; // RunAtLoad
                    ok("")
                }
                "bootout" if !*self.loaded.borrow() => fail(3, "No such process"),
                "bootout" => {
                    let polls = *self.unload_polls.borrow();
                    if polls == 0 {
                        *self.loaded.borrow_mut() = false;
                        *self.running.borrow_mut() = false;
                    } else {
                        *self.unloading.borrow_mut() = polls;
                    }
                    ok("")
                }
                "kickstart" => {
                    *self.running.borrow_mut() = true;
                    ok("")
                }
                other => panic!("unexpected launchctl verb {other}"),
            }
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-svc-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config(dir: &Path) -> ServiceConfig {
        let daemon = dir.join("cyd-hostd");
        fs::write(&daemon, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&daemon, fs::Permissions::from_mode(0o755)).unwrap();
        ServiceConfig {
            label: default_label(),
            daemon_path: daemon,
            launch_agents_dir: dir.join("LaunchAgents"),
            log_dir: dir.join("Logs"),
            uid: 501,
        }
    }

    #[test]
    fn plist_matches_the_golden_fixture() {
        let config = ServiceConfig {
            label: default_label(),
            daemon_path: "/opt/cyd/bin/cyd-hostd".into(),
            launch_agents_dir: "/unused".into(),
            log_dir: "/Users/example/Library/Logs/CYD System Monitor".into(),
            uid: 501,
        };
        assert_eq!(
            render_plist(&config),
            include_str!("../fixtures/service/hostd.plist")
        );
    }

    #[test]
    fn plist_escapes_markup_in_paths() {
        let config = ServiceConfig {
            label: "x".into(),
            daemon_path: "/a&b/<d>".into(),
            launch_agents_dir: "/".into(),
            log_dir: "/l".into(),
            uid: 1,
        };
        assert!(render_plist(&config).contains("/a&amp;b/&lt;d&gt;"));
    }

    #[test]
    fn print_output_is_parsed_from_the_top_level_only() {
        assert_eq!(
            parse_print(include_str!(
                "../fixtures/service/launchctl-print-running.txt"
            )),
            (true, Some(4242))
        );
        assert_eq!(
            parse_print(include_str!(
                "../fixtures/service/launchctl-print-waiting.txt"
            )),
            (false, None)
        );
        assert_eq!(parse_print(""), (false, None));
    }

    #[test]
    fn install_writes_the_plist_and_bootstraps_then_status_reports_running() {
        let dir = temp("install");
        let config = config(&dir);
        let fake = Fake::new();
        let report = perform_paced(
            &config,
            &fake,
            &quick(),
            Action::Install { load: true },
            false,
        )
        .unwrap();
        assert!(config.plist_path().is_file());
        assert_eq!(
            fs::metadata(config.plist_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644
        );
        assert_eq!(
            report.status,
            Some(ServiceStatus {
                installed: true,
                loaded: true,
                running: true,
                pid: Some(4242)
            })
        );
        assert!(fake
            .calls
            .borrow()
            .iter()
            .any(|c| c == &format!("bootstrap gui/501 {}", config.plist_path().display())));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_start_restart_map_to_bootout_bootstrap_kickstart() {
        let dir = temp("cycle");
        let config = config(&dir);
        let fake = Fake::new();
        perform_paced(
            &config,
            &fake,
            &quick(),
            Action::Install { load: true },
            false,
        )
        .unwrap();
        let stopped = perform_paced(&config, &fake, &quick(), Action::Stop, false).unwrap();
        assert_eq!(
            stopped.status,
            Some(ServiceStatus {
                installed: true,
                ..Default::default()
            })
        );
        perform_paced(&config, &fake, &quick(), Action::Start, false).unwrap();
        assert!(*fake.running.borrow());
        fake.calls.borrow_mut().clear();
        perform_paced(&config, &fake, &quick(), Action::Restart, false).unwrap();
        assert!(fake
            .calls
            .borrow()
            .contains(&"kickstart -k gui/501/com.cydsystemmonitor.hostd".to_string()));
        // A loaded but stopped job is kickstarted, not re-bootstrapped.
        *fake.running.borrow_mut() = false;
        fake.calls.borrow_mut().clear();
        perform_paced(&config, &fake, &quick(), Action::Start, false).unwrap();
        assert!(fake
            .calls
            .borrow()
            .iter()
            .any(|c| c.starts_with("kickstart ")));
        assert!(!fake
            .calls
            .borrow()
            .iter()
            .any(|c| c.starts_with("bootstrap")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_and_restart_refuse_when_not_installed() {
        let dir = temp("missing");
        let config = config(&dir);
        let fake = Fake::new();
        assert!(perform_paced(&config, &fake, &quick(), Action::Start, false).is_err());
        assert!(perform_paced(&config, &fake, &quick(), Action::Restart, false).is_err());
        let status = perform_paced(&config, &fake, &quick(), Action::Status, false).unwrap();
        assert_eq!(status.status, Some(ServiceStatus::default()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn uninstall_removes_only_the_plist_and_registration() {
        let dir = temp("uninstall");
        let config = config(&dir);
        let fake = Fake::new();
        let state = dir.join("state");
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join("identity"), "host=00\n").unwrap();
        perform_paced(
            &config,
            &fake,
            &quick(),
            Action::Install { load: true },
            false,
        )
        .unwrap();
        fs::write(config.log_dir.join("hostd.log"), "x").unwrap();
        let report = perform_paced(&config, &fake, &quick(), Action::Uninstall, false).unwrap();
        assert_eq!(report.status, Some(ServiceStatus::default()));
        assert!(!config.plist_path().exists());
        assert!(state.join("identity").exists());
        assert!(config.log_dir.join("hostd.log").exists());
        assert!(config.daemon_path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dry_run_prints_the_plist_and_commands_and_writes_nothing() {
        let dir = temp("dry");
        let config = config(&dir);
        let dry = DryRunLaunchctl {
            commands: RefCell::new(Vec::new()),
        };
        let report = perform_paced(
            &config,
            &dry,
            &quick(),
            Action::Install { load: true },
            true,
        )
        .unwrap();
        assert!(!config.launch_agents_dir.exists());
        assert!(!config.log_dir.exists());
        assert!(report
            .lines
            .iter()
            .any(|l| l.contains("com.cydsystemmonitor.hostd")));
        assert_eq!(
            dry.commands.borrow().as_slice(),
            [format!(
                "launchctl bootstrap gui/501 {}",
                config.plist_path().display()
            )]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_refuses_a_missing_or_non_executable_daemon() {
        let dir = temp("nodaemon");
        let mut config = config(&dir);
        config.daemon_path = dir.join("absent");
        assert!(perform_paced(
            &config,
            &Fake::new(),
            &quick(),
            Action::Install { load: true },
            false
        )
        .is_err());
        assert!(!config.launch_agents_dir.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_over_a_loaded_job_waits_for_the_old_one_to_unload_before_bootstrapping() {
        let dir = temp("reinstall");
        let config = config(&dir);
        let fake = Fake::new();
        perform_paced(
            &config,
            &fake,
            &quick(),
            Action::Install { load: true },
            false,
        )
        .unwrap();
        fake.calls.borrow_mut().clear();
        let report = perform_paced(
            &config,
            &fake,
            &quick(),
            Action::Install { load: true },
            false,
        )
        .unwrap();
        assert_eq!(report.status.as_ref().map(|s| s.running), Some(true));
        let calls = fake.calls.borrow();
        let bootout = calls.iter().position(|c| c.starts_with("bootout")).unwrap();
        let bootstrap = calls
            .iter()
            .position(|c| c.starts_with("bootstrap"))
            .unwrap();
        // Two `print`s still saw the old job between the bootout and the bootstrap.
        assert!(
            calls[bootout..bootstrap]
                .iter()
                .filter(|c| c.starts_with("print"))
                .count()
                >= 2
        );
        assert_eq!(fake.calls_starting("bootstrap"), 1, "no retry was needed");
        drop(calls);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_gives_up_with_a_clear_error_when_the_old_job_never_unloads() {
        let dir = temp("stuck");
        let config = config(&dir);
        let fake = Fake::new();
        perform_paced(
            &config,
            &fake,
            &quick(),
            Action::Install { load: true },
            false,
        )
        .unwrap();
        *fake.unload_polls.borrow_mut() = 1000;
        fake.calls.borrow_mut().clear();
        let err = perform_paced(
            &config,
            &fake,
            &quick(),
            Action::Install { load: true },
            false,
        )
        .unwrap_err();
        assert!(err.contains("still loaded"), "{err}");
        assert_eq!(fake.calls_starting("bootstrap"), 0);
        assert!(fake.calls_starting("print") <= 12, "the wait is bounded");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bootstrap_retries_the_transient_failures_a_bounded_number_of_times() {
        let dir = temp("transient");
        let config = config(&dir);
        let fake = Fake::new();
        *fake.transient_bootstraps.borrow_mut() = 2;
        perform_paced(
            &config,
            &fake,
            &quick(),
            Action::Install { load: true },
            false,
        )
        .unwrap();
        assert_eq!(fake.calls_starting("bootstrap"), 3);
        let _ = fs::remove_dir_all(&dir);

        let dir = temp("transient-forever");
        let config = self::config(&dir);
        let fake = Fake::new();
        *fake.transient_bootstraps.borrow_mut() = 100;
        let err = perform_paced(
            &config,
            &fake,
            &quick(),
            Action::Install { load: true },
            false,
        )
        .unwrap_err();
        assert!(err.contains("(37)"), "{err}");
        assert_eq!(fake.calls_starting("bootstrap"), 4);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn uninstall_and_stop_treat_an_already_unloaded_job_as_done() {
        // `print` said loaded, then `bootout` said 3: it went away in between.
        struct Racy(Fake);
        impl Launchctl for Racy {
            fn run(&self, a: &[String]) -> io::Result<LaunchctlOutput> {
                let out = self.0.run(a)?;
                if a[0] == "print" && out.code == 0 {
                    // The job vanishes right after being seen.
                    *self.0.loaded.borrow_mut() = false;
                }
                Ok(out)
            }
        }
        let dir = temp("raced");
        let config = config(&dir);
        let racy = Racy(Fake::new());
        perform_paced(
            &config,
            &racy.0,
            &quick(),
            Action::Install { load: true },
            false,
        )
        .unwrap();
        let report = perform_paced(&config, &racy, &quick(), Action::Uninstall, false).unwrap();
        assert!(!config.plist_path().exists(), "the plist is still removed");
        assert_eq!(report.status, Some(ServiceStatus::default()));
        let _ = fs::remove_dir_all(&dir);

        let dir = temp("raced-stop");
        let config = self::config(&dir);
        let racy = Racy(Fake::new());
        perform_paced(
            &config,
            &racy.0,
            &quick(),
            Action::Install { load: true },
            false,
        )
        .unwrap();
        assert!(perform_paced(&config, &racy, &quick(), Action::Stop, false).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_plist_temp_file_is_unique_and_never_written_through_a_link() {
        let dir = temp("tmpname");
        let config = config(&dir);
        fs::create_dir_all(&config.launch_agents_dir).unwrap();
        // A planted link at the old fixed temp name must not be followed.
        let victim = dir.join("victim");
        fs::write(&victim, "keep me").unwrap();
        std::os::unix::fs::symlink(&victim, config.plist_path().with_extension("plist.tmp"))
            .unwrap();
        perform_paced(
            &config,
            &Fake::new(),
            &quick(),
            Action::Install { load: false },
            false,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");
        assert!(config.plist_path().is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_plist_install_leaves_no_temp_file() {
        let dir = temp("tmpclean");
        let config = config(&dir);
        // A directory in the plist's place makes the final rename fail.
        fs::create_dir_all(config.plist_path()).unwrap();
        fs::write(config.plist_path().join("keep"), "x").unwrap();
        assert!(perform_paced(
            &config,
            &Fake::new(),
            &quick(),
            Action::Install { load: false },
            false
        )
        .is_err());
        let names: Vec<_> = fs::read_dir(&config.launch_agents_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![format!("{}.plist", config.label)], "{names:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}
