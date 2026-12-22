// SPDX-License-Identifier: GPL-3.0-only

//! Agent Activity: same-user process presence for Codex, Claude, Grok Build, Gemini and OpenCode
//! (5 s cadence, its own age).
//!
//! The process list comes from the platform crate, which looks only at
//! processes of the current user and keeps only their resolved executable
//! path: no command-line arguments, environment, working directory or open
//! files are read, and no process name is stored. Classification is the pure
//! `metrics::agents` allowlist. Busy and idle come only from the agents' own
//! hooks, never from CPU use: `cyd-host agent-event <agent> busy|idle`
//! ([`record_hook_event`]) writes `busy`/`idle` to `<events dir>/<agent>-<pid>`
//! for the agent process that ran the hook, and each scan reads those files
//! ([`read_hook_events`]).
//!
//! The scan is bounded (a number of pids and a wall-clock budget, both in the
//! platform crate) and runs on the `collect` call only when the cached
//! sample is at least [`REFRESH_MS`] old, so the one-second loop is not
//! blocked (measured cost on the development Mac: see `docs/agent-integrations.md`).
//! A process that exits between listing and inspection is skipped; it does not
//! make the whole source an error. A budget overrun or a failed listing is a
//! failed scan: the last good sample is retained (its age keeps growing, and
//! the device marks it stale after 15 s) until [`RETAIN_MS`], then the source
//! is reported as an error. With no good sample yet, the source is temporarily
//! unavailable until scans have failed for [`RETAIN_MS`], then an error. A
//! failed scan is retried at the normal [`REFRESH_MS`] cadence.

use crate::files;
use crate::os::agents as os;
use metrics::agents::{
    classify, classify_activity, hook_file_name, parse_hook_file, Agent, AgentState, Allowlist,
    HookActivity, HookRecord, ProcessRecord, AGENT_COUNT,
};
use metrics::cache::{RefreshPolicy, SampleCache};
use metrics::{Collector, MetricAvailability, MetricSample};
use std::path::{Path, PathBuf};

/// How long a scan is reused before processes are listed again.
pub const REFRESH_MS: u64 = 5_000;
/// A failed scan keeps the last sample this long (three refreshes) before the
/// source is reported as an error.
pub const RETAIN_MS: u64 = 15_000;

/// One scan's result: the same-user processes' resolved executable paths, or
/// `None` when the process list could not be obtained (or the scan overran).
pub type ProcessSource = Box<dyn FnMut() -> Option<Vec<ProcessRecord>>>;
/// The agents' hook event files present now (empty when there are none).
pub type HookSource = Box<dyn FnMut() -> Vec<HookRecord>>;

/// At most this many event files are accepted per scan, each at most this long.
pub const MAX_HOOK_FILES: usize = 64;
const MAX_HOOK_FILE_BYTES: u64 = 16;
/// At most this many directory entries are looked at per scan (and per
/// cleanup), whatever they are, so a directory full of leftovers cannot make a
/// scan slow. It is separate from [`MAX_HOOK_FILES`]: junk must not use up the
/// entries that would have been live agents.
pub const MAX_HOOK_SCAN: usize = 1_024;
/// A temp file of a hook that is writing right now is younger than this; an
/// older one was left by a hook that died between creating it and renaming it.
const STALE_TEMP_SECS: u64 = 60;

/// The event files in `dir` (`<agent>-<pid>` holding `busy` or `idle`), with
/// their age from the modification time. Unreadable or malformed files and a
/// missing directory yield nothing.
pub fn read_hook_events(dir: &Path) -> Vec<HookRecord> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let now = std::time::SystemTime::now();
    let mut hooks = Vec::new();
    for entry in entries.flatten().take(MAX_HOOK_SCAN) {
        if hooks.len() >= MAX_HOOK_FILES {
            break;
        }
        // The name says whether it can be an event file at all: no need to
        // open anything else.
        let name = entry.file_name();
        if !name
            .to_str()
            .is_some_and(|n| parse_hook_file(n, "idle").is_some())
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() || meta.len() > MAX_HOOK_FILE_BYTES {
            continue;
        }
        let (Some(name), Ok(contents)) = (name.to_str(), std::fs::read_to_string(entry.path()))
        else {
            continue;
        };
        let Some((agent, pid, activity)) = parse_hook_file(name, &contents) else {
            continue;
        };
        let age_ms = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64);
        hooks.push(HookRecord {
            agent,
            pid,
            activity,
            age_ms,
        });
    }
    hooks
}

/// A new, uniquely named temp file in `dir` for the event of `agent`'s `pid`:
/// the name has this process's id and a counter, so hooks of one agent running
/// in parallel (different processes, or threads of one) never share one, and
/// `create_new` never opens an existing file or a link planted at a name.
fn create_temp(dir: &Path, agent: Agent, pid: i32) -> std::io::Result<(PathBuf, std::fs::File)> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let mut last = None;
    for _ in 0..100 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!(
            ".{}.{}-{n}.tmp",
            hook_file_name(agent, pid),
            std::process::id()
        ));
        match files::open_private(
            std::fs::OpenOptions::new().write(true).create_new(true),
            &temp,
        ) {
            Ok(file) => return Ok((temp, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free temporary name")))
}

/// Removes what no longer belongs in `dir`: event files of processes that no
/// longer exist (other than `keep_pid`) and temp files old enough to be
/// abandoned. Looks at the same bounded number of entries as a scan.
fn prune(dir: &Path, keep_pid: i32) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten().take(MAX_HOOK_SCAN) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let stale = if let Some((_, other, _)) = parse_hook_file(name, "idle") {
            other != keep_pid && !os::process_exists(other)
        } else if name.starts_with('.') && name.ends_with(".tmp") {
            entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .is_some_and(|age| age.as_secs() >= STALE_TEMP_SECS)
        } else {
            false
        };
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Records a hook event for the `agent` process `pid`: writes `busy`/`idle` to
/// `<dir>/<agent>-<pid>` atomically (a uniquely named temp file, then rename)
/// in a private directory, and removes files of any agent's processes that no
/// longer exist and temp files that were abandoned.
pub fn record_hook_event(
    dir: &Path,
    agent: Agent,
    pid: i32,
    activity: HookActivity,
) -> std::io::Result<()> {
    use std::io::Write;
    files::private_dir(dir)?;
    let target = dir.join(hook_file_name(agent, pid));
    let text = match activity {
        HookActivity::Busy => "busy\n",
        HookActivity::Idle => "idle\n",
    };
    let (temp, mut file) = create_temp(dir, agent, pid)?;
    let written = file.write_all(text.as_bytes()).and_then(|()| {
        drop(file);
        files::replace(&temp, &target)
    });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    prune(dir, pid);
    Ok(())
}

/// The nearest ancestor of this process (at most eight levels up) that is a
/// running `agent` process of the current user: the agent process whose hook
/// is running this program.
pub fn hook_caller_pid(agent: Agent) -> Option<i32> {
    let uid = os::current_uid();
    let home = os::resolved_home().unwrap_or_default();
    os::agent_ancestor(uid, &home, agent)
}

/// The `codex.exe` this user's Codex runs, for talking to its app server: the
/// standalone installer's, else the native program inside npm's package (whose
/// `codex.cmd` only starts Node). Only a path on the agent allowlist counts.
#[cfg(windows)]
pub fn installed_codex() -> Option<PathBuf> {
    allowlisted_codex(&os::resolved_home()?, |path| {
        let resolved = std::fs::canonicalize(path).ok()?;
        let resolved = resolved.to_str()?;
        Some(
            resolved
                .strip_prefix(r"\\?\")
                .unwrap_or(resolved)
                .to_owned(),
        )
    })
}

/// [`installed_codex`], with `resolve` giving the final path of a file that
/// exists.
#[cfg(windows)]
fn allowlisted_codex(
    roots: &metrics::agents::windows::WindowsRoots,
    resolve: impl Fn(&str) -> Option<String>,
) -> Option<PathBuf> {
    const INSTALLS: [(bool, &str); 2] = [
        (false, r"Programs\OpenAI\Codex\bin\codex.exe"),
        (
            true,
            r"npm\node_modules\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe",
        ),
    ];
    INSTALLS.iter().find_map(|&(roaming, tail)| {
        let root = match roaming {
            true => &roots.roaming_app_data,
            false => &roots.local_app_data,
        };
        let path = resolve(&format!(r"{root}\{tail}"))?;
        (roots.identify(&path) == Some(Agent::Codex)).then(|| PathBuf::from(path))
    })
}

/// What the collector reports: the per-agent states and the age of the scan
/// they come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentsReading {
    pub states: [AgentState; AGENT_COUNT],
    pub age_ms: u32,
}

pub struct AgentsCollector {
    source: ProcessSource,
    uid: u32,
    allowlist: Box<dyn Allowlist>,
    presence: SampleCache<[AgentState; AGENT_COUNT]>,
    hooks: HookSource,
}

impl AgentsCollector {
    /// The real collector for the current user, reading the agents' hook events from `events_dir`.
    pub fn new(events_dir: PathBuf) -> Self {
        let uid = os::current_uid();
        let home = os::resolved_home().unwrap_or_default();
        let scan_home = home.clone();
        let mut collector = Self::with_allowlist(
            Box::new(move || os::scan(uid, &scan_home)),
            uid,
            Box::new(home),
        );
        collector.hooks = Box::new(move || read_hook_events(&events_dir));
        collector
    }

    /// Replaces the hook event source (tests).
    pub fn with_hooks(mut self, hooks: HookSource) -> Self {
        self.hooks = hooks;
        self
    }

    /// A collector over any source; `uid` and `home` (the current user's
    /// resolved home directory) are handed to the classifier, which applies
    /// the macOS table.
    pub fn with_source(source: ProcessSource, uid: u32, home: String) -> Self {
        Self::with_allowlist(source, uid, Box::new(home))
    }

    fn with_allowlist(source: ProcessSource, uid: u32, allowlist: Box<dyn Allowlist>) -> Self {
        Self {
            source,
            uid,
            allowlist,
            // Success or failure, the next scan is one refresh away: a failing
            // listing is not retried on every one-second tick.
            presence: SampleCache::new(RefreshPolicy {
                refresh_ms: REFRESH_MS,
                retry_until_sampled: false,
            }),
            hooks: Box::new(Vec::new),
        }
    }
}

impl Collector for AgentsCollector {
    type Reading = AgentsReading;

    fn collect(&mut self, now_ms: u64) -> MetricSample<AgentsReading> {
        let (source, uid, hooks) = (&mut self.source, self.uid, &mut self.hooks);
        let allowlist = self.allowlist.as_ref();
        self.presence.refresh_with(now_ms, || {
            source().map(|records| classify_activity(&records, uid, allowlist, &hooks()))
        });
        let failing_since = self.presence.failing_since_ms();
        match self.presence.get(now_ms) {
            Some(cached) => {
                if cached.age_ms >= RETAIN_MS && failing_since.is_some() {
                    // Scans have kept failing: stop showing an old presence.
                    MetricSample::unavailable(MetricAvailability::Error)
                } else {
                    MetricSample::available(AgentsReading {
                        states: *cached.value,
                        age_ms: cached.wire_age_ms(),
                    })
                }
            }
            // Never listed: a transient failure first, an error once scans
            // have failed as long as a retained sample would have lasted.
            None => MetricSample::unavailable(match failing_since {
                Some(since) if now_ms.saturating_sub(since) >= RETAIN_MS => {
                    MetricAvailability::Error
                }
                _ => MetricAvailability::TemporarilyUnavailable,
            }),
        }
    }

    /// Scan again before the next snapshot; a failing rescan leaves the old
    /// presence to age out by its sleep-inclusive age.
    fn on_wake(&mut self) {
        self.presence.expire();
    }
}

/// One real scan, for diagnostics: its states and how long it took.
pub fn probe() -> Option<([AgentState; AGENT_COUNT], std::time::Duration, usize)> {
    let uid = os::current_uid();
    let home = os::resolved_home().unwrap_or_default();
    let started = std::time::Instant::now();
    let (records, same_user) = os::scan_counted(uid, &home)?;
    let elapsed = started.elapsed();
    Some((classify(&records, uid, &home), elapsed, same_user))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    const UID: u32 = 501;
    const CLAUDE: &str = "/opt/homebrew/Caskroom/claude-code@latest/2.1.280/claude";
    const CODEX: &str = "/opt/homebrew/Caskroom/codex/0.155.1/bin/codex";

    fn rec(path: &str) -> ProcessRecord {
        ProcessRecord {
            uid: UID,
            pid: 1,
            path: path.to_string(),
            age_ms: None,
        }
    }

    type Script = Rc<RefCell<Vec<Option<Vec<ProcessRecord>>>>>;

    fn collector(script: Script, calls: Rc<Cell<u32>>) -> AgentsCollector {
        AgentsCollector::with_source(
            Box::new(move || {
                calls.set(calls.get() + 1);
                let mut script = script.borrow_mut();
                if script.len() > 1 {
                    script.remove(0)
                } else {
                    script[0].clone()
                }
            }),
            UID,
            "/Users/tester".to_string(),
        )
    }

    #[cfg(windows)]
    #[test]
    fn only_an_allowlisted_codex_is_run() {
        let roots = metrics::agents::windows::WindowsRoots {
            profile: r"C:\Users\tester".into(),
            local_app_data: r"C:\Users\tester\AppData\Local".into(),
            roaming_app_data: r"C:\Users\tester\AppData\Roaming".into(),
        };
        let found = |resolve: &dyn Fn(&str) -> Option<String>| {
            allowlisted_codex(&roots, resolve).map(|p| p.to_string_lossy().into_owned())
        };
        let all = |path: &str| Some(path.to_owned());
        assert!(found(&all).unwrap().contains(r"\Programs\OpenAI\"));
        let npm = |path: &str| path.contains(r"\npm\").then(|| path.to_owned());
        assert!(found(&npm).unwrap().contains(r"\npm\"));
        // A junction that leads off the allowlist is not followed to a run.
        assert_eq!(found(&|_| Some(r"C:\tools\codex.exe".into())), None);
        assert_eq!(found(&|_| None), None);
    }

    #[test]
    fn a_scan_is_reused_for_five_seconds_and_ages() {
        let calls = Rc::new(Cell::new(0));
        let script = Rc::new(RefCell::new(vec![Some(vec![rec(CLAUDE)])]));
        let mut c = collector(script, calls.clone());
        let first = c.collect(1_000).value.unwrap();
        assert_eq!(first.states[1], AgentState::RunningActivityUnknown);
        assert_eq!((first.states[0], first.age_ms), (AgentState::NotRunning, 0));
        let later = c.collect(5_999).value.unwrap();
        assert_eq!((calls.get(), later.age_ms), (1, 4_999));
        let refreshed = c.collect(6_000).value.unwrap();
        assert_eq!((calls.get(), refreshed.age_ms), (2, 0));
    }

    #[test]
    fn agents_follow_hook_events_for_their_running_processes() {
        let claude = ProcessRecord {
            pid: 9,
            ..rec(CLAUDE)
        };
        let codex = ProcessRecord {
            pid: 7,
            ..rec(CODEX)
        };
        let script = Rc::new(RefCell::new(vec![Some(vec![claude, codex])]));
        let events = Rc::new(RefCell::new(Vec::new()));
        let feed = events.clone();
        let mut c = collector(script, Rc::new(Cell::new(0)))
            .with_hooks(Box::new(move || feed.borrow().clone()));
        assert_eq!(
            c.collect(0).value.unwrap().states[1],
            AgentState::RunningActivityUnknown
        );
        let event = |agent, pid, activity| HookRecord {
            agent,
            pid,
            activity,
            age_ms: 0,
        };
        *events.borrow_mut() = vec![
            event(Agent::Claude, 9, HookActivity::Busy),
            event(Agent::Codex, 7, HookActivity::Idle),
        ];
        let states = c.collect(5_000).value.unwrap().states;
        assert_eq!((states[1], states[0]), (AgentState::Busy, AgentState::Idle));
        *events.borrow_mut() = vec![
            event(Agent::Claude, 9, HookActivity::Idle),
            event(Agent::Codex, 7, HookActivity::Busy),
        ];
        let states = c.collect(10_000).value.unwrap().states;
        assert_eq!((states[1], states[0]), (AgentState::Idle, AgentState::Busy));
    }

    #[test]
    fn hook_event_files_round_trip_and_dead_processes_are_pruned() {
        let dir = std::env::temp_dir().join(format!("cyd-agent-events-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let me = std::process::id() as i32;
        record_hook_event(&dir, Agent::Gemini, me, HookActivity::Busy).unwrap();
        // A file left by a process that no longer exists (pid 1 always exists, so use a huge one).
        std::fs::write(dir.join(hook_file_name(Agent::Grok, 999_999)), "busy\n").unwrap();
        std::fs::write(dir.join("unrelated"), "busy\n").unwrap();
        let events = read_hook_events(&dir);
        assert!(events
            .iter()
            .any(|e| e.agent == Agent::Gemini && e.pid == me && e.activity == HookActivity::Busy));
        assert_eq!(events.len(), 2, "the malformed name is ignored");
        record_hook_event(&dir, Agent::Gemini, me, HookActivity::Idle).unwrap();
        let events = read_hook_events(&dir);
        assert_eq!(
            events.len(),
            1,
            "the dead process's file was pruned: {events:?}"
        );
        assert_eq!(events[0].activity, HookActivity::Idle);
        assert!(files::is_private(&dir).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-agents-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn parallel_hooks_for_one_agent_never_race_on_a_shared_temp_name() {
        let dir = scratch("parallel");
        let me = std::process::id() as i32;
        let workers: Vec<_> = (0..8)
            .map(|worker| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    for round in 0..150 {
                        let activity = if (worker + round) % 2 == 0 {
                            HookActivity::Busy
                        } else {
                            HookActivity::Idle
                        };
                        record_hook_event(&dir, Agent::Claude, me, activity).unwrap();
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(file_names(&dir), [hook_file_name(Agent::Claude, me)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_record_leaves_no_temp_file_behind() {
        let dir = scratch("failed");
        let me = std::process::id() as i32;
        // A directory in the event file's place makes the rename fail.
        std::fs::create_dir(dir.join(hook_file_name(Agent::Codex, me))).unwrap();
        assert!(record_hook_event(&dir, Agent::Codex, me, HookActivity::Busy).is_err());
        assert_eq!(file_names(&dir), [hook_file_name(Agent::Codex, me)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leftovers_cannot_hide_a_live_agent() {
        let dir = scratch("hidden");
        let me = std::process::id() as i32;
        // Far more entries than a scan accepts, none of them an event file.
        for n in 0..(MAX_HOOK_FILES * 3) {
            std::fs::write(dir.join(format!(".claude-{n}.tmp")), "x").unwrap();
            std::fs::write(dir.join(format!("junk-{n}")), "x").unwrap();
        }
        record_hook_event(&dir, Agent::Gemini, me, HookActivity::Busy).unwrap();
        let events = read_hook_events(&dir);
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!((events[0].agent, events[0].pid), (Agent::Gemini, me));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dead_process_files_and_stale_temp_files_do_not_accumulate() {
        let dir = scratch("accumulate");
        let me = std::process::id() as i32;
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3_600);
        // Many leftovers, past what one scan reads, so one record cannot clear
        // them in a single pass if it only looks at the first few.
        for n in 0..(MAX_HOOK_FILES * 3) {
            let dead = dir.join(hook_file_name(Agent::Grok, 900_000 + n as i32));
            std::fs::write(&dead, "busy\n").unwrap();
            let stale = dir.join(format!(".claude-{n}.1.tmp"));
            std::fs::write(&stale, "busy\n").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&stale)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        // A temp file of a hook that is writing right now is left alone.
        std::fs::write(dir.join(".codex-1.2.tmp"), "idle\n").unwrap();
        record_hook_event(&dir, Agent::Gemini, me, HookActivity::Idle).unwrap();
        assert_eq!(
            file_names(&dir),
            [
                ".codex-1.2.tmp".to_string(),
                hook_file_name(Agent::Gemini, me)
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zero_matching_processes_is_available_and_not_running() {
        let script = Rc::new(RefCell::new(vec![Some(vec![rec("/usr/bin/zsh")])]));
        let mut c = collector(script, Rc::new(Cell::new(0)));
        let sample = c.collect(0);
        assert_eq!(sample.availability, MetricAvailability::Available);
        assert_eq!(sample.value.unwrap().states, [AgentState::NotRunning; 5]);
        let script = Rc::new(RefCell::new(vec![Some(vec![])]));
        let mut c = collector(script, Rc::new(Cell::new(0)));
        assert_eq!(c.collect(0).availability, MetricAvailability::Available);
    }

    #[test]
    fn a_listing_failure_is_unavailable_never_not_running() {
        let script = Rc::new(RefCell::new(vec![None]));
        let mut c = collector(script, Rc::new(Cell::new(0)));
        let sample = c.collect(0);
        assert_eq!(
            sample.availability,
            MetricAvailability::TemporarilyUnavailable
        );
        assert!(sample.value.is_none());
    }

    #[test]
    fn scans_failing_from_startup_become_an_error_after_15_s_at_the_normal_cadence() {
        let calls = Rc::new(Cell::new(0));
        let script = Rc::new(RefCell::new(vec![None]));
        let mut c = collector(script.clone(), calls.clone());
        for now in (0..RETAIN_MS).step_by(1_000) {
            assert_eq!(
                c.collect(now).availability,
                MetricAvailability::TemporarilyUnavailable,
                "at {now} ms"
            );
        }
        // Retried every 5 s, not on every one-second tick.
        assert_eq!(calls.get(), 3);
        assert_eq!(c.collect(RETAIN_MS).availability, MetricAvailability::Error);
        assert_eq!(
            c.collect(RETAIN_MS + 1_000).availability,
            MetricAvailability::Error
        );
        assert_eq!(calls.get(), 4);
        // The listing comes back: presence is reported at once from that scan.
        *script.borrow_mut() = vec![Some(vec![rec(CLAUDE)])];
        let back = c.collect(RETAIN_MS + 5_000).value.unwrap();
        assert_eq!(
            (back.states[1], back.age_ms),
            (AgentState::RunningActivityUnknown, 0)
        );
    }

    #[test]
    fn a_failed_refresh_retains_the_old_sample_then_reports_an_error() {
        let calls = Rc::new(Cell::new(0));
        let script = Rc::new(RefCell::new(vec![Some(vec![rec(CLAUDE)]), None]));
        let mut c = collector(script, calls.clone());
        c.collect(1_000);
        // Refresh fails: the sample stays, with its growing age, and the scan
        // is retried at the normal 5 s cadence.
        let kept = c.collect(6_000).value.unwrap();
        assert_eq!(kept.states[1], AgentState::RunningActivityUnknown);
        assert_eq!(kept.age_ms, 5_000);
        let kept = c.collect(7_000).value.unwrap();
        assert_eq!((kept.age_ms, calls.get()), (6_000, 2));
        c.collect(11_000);
        assert_eq!(calls.get(), 3);
        // Retention lapses: an error, not a stale "running" forever.
        let gone = c.collect(16_000);
        assert_eq!(gone.availability, MetricAvailability::Error);
    }

    #[test]
    fn a_recovered_scan_replaces_the_error() {
        let script = Rc::new(RefCell::new(vec![
            Some(vec![rec(CLAUDE)]),
            None,
            None,
            None,
            Some(vec![]),
        ]));
        let mut c = collector(script, Rc::new(Cell::new(0)));
        c.collect(0);
        c.collect(5_000);
        c.collect(10_000);
        assert_eq!(c.collect(15_000).availability, MetricAvailability::Error);
        assert_eq!(c.collect(16_000).availability, MetricAvailability::Error);
        let back = c.collect(20_000).value.unwrap();
        assert_eq!((back.states, back.age_ms), ([AgentState::NotRunning; 5], 0));
    }

    #[test]
    fn a_wake_rescans_at_once_and_a_failed_rescan_shows_the_sleep() {
        let calls = Rc::new(Cell::new(0));
        let script = Rc::new(RefCell::new(vec![
            Some(vec![rec(CLAUDE)]),
            Some(vec![]),
            None,
        ]));
        let mut c = collector(script, calls.clone());
        c.collect(1_000);
        c.collect(2_000);
        assert_eq!(calls.get(), 1);
        // Woken 1 s later by the monotonic clock's reckoning (a short nap):
        // the scan runs before the next snapshot anyway.
        c.on_wake();
        let r = c.collect(3_000).value.unwrap();
        assert_eq!(
            (calls.get(), r.states, r.age_ms),
            (2, [AgentState::NotRunning; 5], 0)
        );
        // A two-hour sleep and a failing rescan: the old presence is past its
        // retention by the sleep-inclusive age, so it is an error, not shown.
        c.on_wake();
        assert_eq!(
            c.collect(3_000 + 7_200_000).availability,
            MetricAvailability::Error
        );
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn a_scan_on_this_machine_finds_only_states_and_finishes_quickly() {
        let (states, elapsed, same_user) = probe().expect("the system lists processes");
        // Only states and counts are printed, never a path (`--nocapture`).
        eprintln!("agents scan: states {states:?}, {same_user} same-user processes, {elapsed:?}");
        assert!(same_user > 0, "this process itself is a same-user process");
        assert!(states.len() == AGENT_COUNT);
        assert!(
            elapsed < std::time::Duration::from_millis(os::SCAN_BUDGET_MS),
            "{elapsed:?}"
        );
    }
}
