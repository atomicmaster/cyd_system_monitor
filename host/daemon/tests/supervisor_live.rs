// SPDX-License-Identifier: GPL-3.0-only

//! The real `cyd-supervisor` running the real `cyd-hostd` on Windows, with the
//! run, log and pairing directories in a temporary place. The daemon is not
//! paired, so it opens no serial port.

#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use hostcore::control::{request, simple_request};
use hostcore::lock::InstanceLock;
use platform::background;

const PATIENCE: Duration = Duration::from_secs(20);

/// Ends the supervisor, and with it the daemon, however the test ends.
struct Supervisor {
    child: Child,
    base: PathBuf,
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        eventually("the daemon is gone", || {
            !InstanceLock::is_held(&self.base.join("run"))
        });
        let _ = fs::remove_dir_all(&self.base);
    }
}

impl Supervisor {
    fn start(name: &str) -> Supervisor {
        let base = std::env::temp_dir().join(format!("cyd-live-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let child = Command::new(env!("CARGO_BIN_EXE_cyd-supervisor"))
            .arg("--log-dir")
            .arg(base.join("logs"))
            .env("CYD_RUN_DIR", base.join("run"))
            .env("CYD_LOG_DIR", base.join("logs"))
            .env("CYD_HOME", base.join("home"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let supervisor = Supervisor { child, base };
        eventually("the daemon answers", || {
            ask(&supervisor.base.join("run"), "status").is_some()
        });
        supervisor
    }
}

fn ask(run_dir: &Path, command: &str) -> Option<String> {
    request(run_dir, &simple_request(command), Duration::from_secs(5)).ok()
}

fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < end, "never: {what}");
        sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_stop_through_the_control_pipe_ends_daemon_and_supervisor() {
    let mut supervisor = Supervisor::start("stop");
    let run = supervisor.base.join("run");
    assert_eq!(
        background::supervisor_running(&run),
        Some(Some(supervisor.child.id()))
    );
    assert!(ask(&run, "stop").unwrap().contains("\"ok\":true"));
    let mut status = None;
    eventually("the supervisor ends", || {
        status = supervisor.child.try_wait().unwrap();
        status.is_some()
    });
    assert!(status.unwrap().success());
    assert_eq!(background::supervisor_running(&run), None);
    assert!(!InstanceLock::is_held(&run));
    let log = fs::read_to_string(supervisor.base.join("logs").join("supervisor.log")).unwrap();
    assert!(log.contains("the daemon stopped cleanly"), "{log}");
    assert!(supervisor.base.join("logs").join("hostd.log").is_file());
}

#[test]
fn a_killed_supervisor_takes_its_daemon_with_it() {
    let mut supervisor = Supervisor::start("kill");
    let run = supervisor.base.join("run");
    assert!(InstanceLock::is_held(&run));
    supervisor.child.kill().unwrap();
    supervisor.child.wait().unwrap();
    eventually("the daemon ends", || !InstanceLock::is_held(&run));
    assert_eq!(ask(&run, "status"), None);
}
