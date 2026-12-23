// SPDX-License-Identifier: GPL-3.0-only

//! Runs `cyd-hostd` and starts it again after a failure, no sooner than 10 s
//! after the previous start (launchd's throttle). Exit status 0, a clean stop,
//! ends the supervisor, as does a stop request from `cyd-host service stop`.

use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use hostcore::link::utc_ms;
use hostcore::lock::InstanceLock;
use hostcore::paths;
use platform::background::{self, SupervisorLock};
use platform::files;

const LOG_FILE: &str = "supervisor.log";
/// The log and its one predecessor stay below about twice this.
const LOG_BYTES: u64 = 1024 * 1024;
const THROTTLE: Duration = Duration::from_secs(10);
/// How long a daemon asked to stop has before it is ended.
const GRACE: Duration = Duration::from_secs(10);
/// How often the child and the stop request are looked at.
const POLL: Duration = Duration::from_millis(100);
/// How much of what a daemon printed goes into the log when it ends.
const STDERR_LINES: usize = 5;
const STDERR_LINE: usize = 400;

pub struct Options {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub run_dir: PathBuf,
    pub throttle: Duration,
    pub grace: Duration,
    pub poll: Duration,
}

pub struct Log {
    dir: PathBuf,
    max_bytes: u64,
}

impl Log {
    pub fn new(dir: &Path, max_bytes: u64) -> Log {
        Log {
            dir: dir.into(),
            max_bytes,
        }
    }

    /// A log that cannot be written must not stop the daemon, so errors are
    /// dropped.
    pub fn line(&self, text: &str) {
        let _ = self.write(text);
    }

    fn write(&self, text: &str) -> io::Result<()> {
        files::create_private_dirs(&self.dir)?;
        let path = self.dir.join(LOG_FILE);
        let size = fs::metadata(&path).map_or(0, |m| m.len());
        if size >= self.max_bytes {
            // A reader may hold it in place; the line matters more, until the
            // file has twice its size.
            let renamed = fs::rename(&path, self.dir.join(format!("{LOG_FILE}.1")));
            if renamed.is_err() && size >= self.max_bytes.saturating_mul(2) {
                return renamed;
            }
        }
        let mut file = files::open_private(&path, files::Open::Append)?;
        writeln!(file, "{} {text}", utc_ms())
    }
}

/// Sleeps until `deadline`; `true` as soon as a stop is requested.
fn stopped_before(options: &Options, deadline: Instant) -> bool {
    loop {
        if background::supervisor_stop_requested(&options.run_dir) {
            return true;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        thread::sleep(left.min(options.poll));
    }
}

/// The last lines a child printed, sent when its output ends.
fn tail(stderr: impl Read + Send + 'static) -> Receiver<Vec<String>> {
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut lines = Vec::new();
        for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
            let mut line = String::from_utf8_lossy(&line).trim_end().to_string();
            if let Some((at, _)) = line.char_indices().nth(STDERR_LINE) {
                line.truncate(at);
            }
            if lines.len() == STDERR_LINES {
                lines.remove(0);
            }
            lines.push(line);
        }
        let _ = send.send(lines);
    });
    receive
}

fn start(options: &Options) -> io::Result<Child> {
    background::without_window(&mut Command::new(&options.program))
        .args(&options.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
}

/// Waits for the child to end. A stop request gives it the grace period to
/// end by itself (it was asked over the control pipe) and then ends it.
fn wait(options: &Options, child: &mut Child, log: &Log) -> io::Result<ExitStatus> {
    let mut stop_seen: Option<Instant> = None;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if background::supervisor_stop_requested(&options.run_dir) {
            let since = *stop_seen.get_or_insert_with(Instant::now);
            if since.elapsed() >= options.grace {
                log.line("the daemon did not stop when asked; ending it");
                child.kill()?;
                return child.wait();
            }
        }
        thread::sleep(options.poll);
    }
}

/// Runs until the daemon stops cleanly or a stop is requested. Returns at
/// once when another supervisor already runs for this run directory.
pub fn supervise(options: &Options, log: &Log) -> io::Result<()> {
    let Some(_lock) = SupervisorLock::acquire(&options.run_dir)? else {
        log.line("another supervisor is already running; ending");
        return Ok(());
    };
    background::clear_supervisor_stop(&options.run_dir);
    log.line(&format!("supervisor started (pid {})", std::process::id()));
    let mut waiting_for_owner = false;
    while !background::supervisor_stop_requested(&options.run_dir) {
        // A `cyd-host run` or a hand-started daemon owns the port: a second
        // one would only fail, so look again later.
        if InstanceLock::is_held(&options.run_dir) {
            if !waiting_for_owner {
                log.line("another cyd-host process owns the serial port; waiting for it to end");
                waiting_for_owner = true;
            }
            stopped_before(options, Instant::now() + options.throttle);
            continue;
        }
        waiting_for_owner = false;
        let started = Instant::now();
        match start(options) {
            Ok(mut child) => {
                log.line(&format!("daemon started (pid {})", child.id()));
                let printed = child.stderr.take().map(tail);
                let status = wait(options, &mut child, log)?;
                for line in printed
                    .and_then(|p| p.recv_timeout(Duration::from_secs(1)).ok())
                    .unwrap_or_default()
                {
                    log.line(&format!("daemon: {line}"));
                }
                if status.success() {
                    log.line("the daemon stopped cleanly");
                    break;
                }
                log.line(&format!("the daemon ended ({status})"));
            }
            Err(e) => log.line(&format!("cannot start {}: {e}", options.program.display())),
        }
        stopped_before(options, started + options.throttle);
    }
    log.line("supervisor ended");
    background::clear_supervisor_stop(&options.run_dir);
    Ok(())
}

pub fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let mut log_dir = None;
    while let Some(arg) = args.next() {
        if arg == "--log-dir" {
            log_dir = args.next().map(PathBuf::from);
        }
    }
    let log_dir = log_dir.unwrap_or_else(paths::log_dir);
    let log = Log::new(&log_dir, LOG_BYTES);
    let run_dir = paths::run_dir();
    let daemon = std::env::current_exe().map(|exe| exe.with_file_name("cyd-hostd.exe"));
    let outcome = paths::check_usable(&run_dir)
        .and(daemon)
        .and_then(|program| {
            if let Err(e) = background::end_children_with_this_process() {
                log.line(&format!(
                    "cannot tie the daemon to the supervisor ({e}); it would outlive a killed one"
                ));
            }
            let options = Options {
                program,
                args: vec!["--log-dir".into(), log_dir.into()],
                run_dir,
                throttle: THROTTLE,
                grace: GRACE,
                poll: POLL,
            };
            supervise(&options, &log)
        });
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log.line(&format!("supervisor failed: {e}"));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread::JoinHandle;

    const PATIENCE: Duration = Duration::from_secs(20);

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-sup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// A stand-in child run by `cmd.exe`, with a throttle of the test's choice.
    fn options(name: &str, script: &str, throttle: Duration) -> Arc<Options> {
        let base = temp(name);
        Arc::new(Options {
            program: "cmd.exe".into(),
            args: ["/d", "/c"]
                .into_iter()
                .chain(script.split(' '))
                .map(Into::into)
                .collect(),
            run_dir: base.join("run"),
            throttle,
            grace: Duration::from_millis(100),
            poll: Duration::from_millis(10),
        })
    }

    fn spawn(options: &Arc<Options>) -> JoinHandle<()> {
        let options = options.clone();
        thread::spawn(move || {
            supervise(&options, &Log::new(&log_dir(&options), LOG_BYTES)).unwrap()
        })
    }

    fn log_dir(options: &Options) -> PathBuf {
        options.run_dir.with_file_name("logs")
    }

    fn log_text(options: &Options) -> String {
        fs::read_to_string(log_dir(options).join(LOG_FILE)).unwrap_or_default()
    }

    fn count(options: &Options, what: &str) -> usize {
        log_text(options).matches(what).count()
    }

    fn eventually(what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + PATIENCE;
        while !done() {
            assert!(Instant::now() < end, "never: {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn finish(options: &Options, thread: JoinHandle<()>) {
        eventually("the supervisor ends", || thread.is_finished());
        thread.join().unwrap();
        assert_eq!(background::supervisor_running(&options.run_dir), None);
        assert!(!background::supervisor_stop_requested(&options.run_dir));
        let _ = fs::remove_dir_all(options.run_dir.parent().unwrap());
    }

    #[test]
    fn a_failing_daemon_is_started_again_no_sooner_than_the_throttle() {
        let throttle = Duration::from_millis(300);
        let options = options("crash", "exit 3", throttle);
        let started = Instant::now();
        let thread = spawn(&options);
        eventually("three starts", || count(&options, "daemon started") >= 3);
        assert!(started.elapsed() >= throttle * 2, "{:?}", started.elapsed());
        assert!(log_text(&options).contains("exit code: 3"));
        background::request_supervisor_stop(&options.run_dir).unwrap();
        finish(&options, thread);
    }

    #[test]
    fn a_clean_stop_ends_the_supervisor_after_one_start() {
        let options = options("clean", "exit 0", Duration::from_secs(60));
        let thread = spawn(&options);
        eventually("the clean stop", || {
            count(&options, "supervisor ended") == 1
        });
        assert_eq!(count(&options, "daemon started"), 1);
        finish(&options, thread);
    }

    #[test]
    fn a_stop_request_ends_the_wait_between_starts() {
        let options = options("wait", "exit 1", Duration::from_secs(600));
        let thread = spawn(&options);
        eventually("the failure", || count(&options, "the daemon ended") == 1);
        background::request_supervisor_stop(&options.run_dir).unwrap();
        finish(&options, thread);
    }

    #[test]
    fn a_daemon_that_does_not_stop_when_asked_is_ended() {
        // Run directly: a `cmd.exe` in between would leave its child behind.
        let options = options("hung", "", Duration::from_secs(600));
        let options = Arc::new(Options {
            program: "ping.exe".into(),
            args: ["-n", "60", "127.0.0.1"].map(Into::into).into(),
            ..Arc::into_inner(options).unwrap()
        });
        let thread = spawn(&options);
        eventually("the start", || count(&options, "daemon started") == 1);
        background::request_supervisor_stop(&options.run_dir).unwrap();
        eventually("the end", || count(&options, "did not stop") == 1);
        finish(&options, thread);
    }

    #[test]
    fn a_second_supervisor_leaves_at_once() {
        let options = options("second", "exit 0", Duration::from_secs(60));
        let first = SupervisorLock::acquire(&options.run_dir).unwrap().unwrap();
        supervise(&options, &Log::new(&log_dir(&options), LOG_BYTES)).unwrap();
        assert_eq!(count(&options, "daemon started"), 0);
        assert_eq!(count(&options, "already running"), 1);
        drop(first);
        let _ = fs::remove_dir_all(options.run_dir.parent().unwrap());
    }

    #[test]
    fn nothing_is_started_while_another_process_owns_the_port() {
        let options = options("owned", "exit 0", Duration::from_millis(50));
        let owner = InstanceLock::acquire(&options.run_dir).unwrap();
        let thread = spawn(&options);
        eventually("the wait", || count(&options, "owns the serial port") == 1);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(count(&options, "daemon started"), 0);
        assert_eq!(count(&options, "owns the serial port"), 1, "logged once");
        drop(owner);
        finish(&options, thread);
    }

    #[test]
    fn what_a_failing_daemon_printed_is_kept() {
        let options = options("print", "echo why>&2& exit 1", Duration::from_secs(600));
        let thread = spawn(&options);
        eventually("the message", || count(&options, "daemon: why") == 1);
        background::request_supervisor_stop(&options.run_dir).unwrap();
        finish(&options, thread);
    }

    #[test]
    fn the_log_is_bounded_to_two_files() {
        let dir = temp("log");
        let log = Log::new(&dir, 100);
        for i in 0..50 {
            log.line(&format!("line {i}"));
        }
        assert!(dir.join("supervisor.log.1").exists());
        for name in ["supervisor.log", "supervisor.log.1"] {
            assert!(fs::metadata(dir.join(name)).unwrap().len() < 200);
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        let _ = fs::remove_dir_all(&dir);
    }
}
