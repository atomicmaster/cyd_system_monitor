// SPDX-License-Identifier: GPL-3.0-only

//! Agent Activity: same-user process presence for Codex, Claude, Grok Build, Gemini and OpenCode
//! (5 s cadence, its own age).
//!
//! The process list comes from `libproc`: `proc_listallpids` for the pids,
//! `proc_pidinfo(PROC_PIDTBSDINFO)` for the owner uid only, and `proc_pidpath`
//! for the executable path, which is then resolved with `realpath`. Only
//! processes of the current uid are looked at, and only their resolved path is
//! kept: no command-line arguments, environment, working directory, open files
//! or process names are read or stored. Classification is the pure
//! `metrics::agents` allowlist. Busy and idle come only from the agents' own
//! hooks, never from CPU use: `cyd-host agent-event <agent> busy|idle`
//! ([`record_hook_event`]) writes `busy`/`idle` to `<events dir>/<agent>-<pid>`
//! for the agent process that ran the hook, and each scan reads those files
//! ([`read_hook_events`]). No root, no new dependency.
//!
//! The scan is bounded (at most [`MAX_PIDS`] pids, a wall-clock budget of
//! [`SCAN_BUDGET_MS`]) and runs on the `collect` call only when the cached
//! sample is at least [`REFRESH_MS`] old, so the one-second loop is not
//! blocked (measured cost on the development Mac: see `docs/agent-integrations.md`).
//! A process that exits between listing and inspection is skipped; it does not
//! make the whole source an error. A budget overrun or a failed listing is a
//! failed scan: the last good sample is retained (its age keeps growing, and
//! the device marks it stale after 15 s) until [`RETAIN_MS`], then the source
//! is reported as an error. With no good sample yet, the source is temporarily
//! unavailable until scans have failed for [`RETAIN_MS`], then an error. A
//! failed scan is retried at the normal [`REFRESH_MS`] cadence.

use metrics::agents::{
    classify, classify_activity, hook_file_name, parse_hook_file, Agent, AgentState, HookActivity,
    HookRecord, ProcessRecord, AGENT_COUNT,
};
use metrics::cache::{RefreshPolicy, SampleCache};
use metrics::{Collector, MetricAvailability, MetricSample};
use std::path::{Path, PathBuf};

/// How long a scan is reused before processes are listed again.
pub const REFRESH_MS: u64 = 5_000;
/// A failed scan keeps the last sample this long (three refreshes) before the
/// source is reported as an error.
pub const RETAIN_MS: u64 = 15_000;
/// At most this many pids are examined per scan; a larger table fails the scan
/// rather than silently reporting "not running" for the unexamined ones.
pub const MAX_PIDS: usize = 4_096;
/// Wall-clock limit for one scan.
pub const SCAN_BUDGET_MS: u64 = 100;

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
    use std::os::unix::fs::OpenOptionsExt;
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
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
        {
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
            other != keep_pid && !imp::process_exists(other)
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
/// in a `0700` directory, and removes files of any agent's processes that no
/// longer exist and temp files that were abandoned.
pub fn record_hook_event(
    dir: &Path,
    agent: Agent,
    pid: i32,
    activity: HookActivity,
) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let target = dir.join(hook_file_name(agent, pid));
    let text = match activity {
        HookActivity::Busy => "busy\n",
        HookActivity::Idle => "idle\n",
    };
    let (temp, mut file) = create_temp(dir, agent, pid)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| std::fs::rename(&temp, &target));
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
    let uid = imp::current_uid();
    let home = imp::resolved_home().unwrap_or_default();
    imp::agent_ancestor(uid, &home, agent)
}

/// The resolved form of a process's path, `raw` as the kernel reported it, or
/// `None`. Only a path that can match the allowlist is resolved at all, so a
/// process running from a hung network volume cannot block the scan: the
/// kernel reports the executable's real path (every one of 882 processes on
/// the development Mac was already its own `realpath`), so a path that does
/// not match as reported does not match once resolved either.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn resolve_candidate(
    raw: &str,
    home: &str,
    resolve: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    metrics::agents::identify(raw, home)?;
    resolve(raw)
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
    home: String,
    presence: SampleCache<[AgentState; AGENT_COUNT]>,
    hooks: HookSource,
}

impl AgentsCollector {
    /// The real libproc-backed collector for the current user, reading the
    /// agents' hook events from `events_dir`.
    pub fn new(events_dir: PathBuf) -> Self {
        let uid = imp::current_uid();
        let home = imp::resolved_home().unwrap_or_default();
        let scan_home = home.clone();
        let mut collector =
            Self::with_source(Box::new(move || imp::scan(uid, &scan_home)), uid, home);
        collector.hooks = Box::new(move || read_hook_events(&events_dir));
        collector
    }

    /// Replaces the hook event source (tests).
    pub fn with_hooks(mut self, hooks: HookSource) -> Self {
        self.hooks = hooks;
        self
    }

    /// A collector over any source; `uid` and `home` (the current user's
    /// resolved home directory) are handed to the classifier.
    pub fn with_source(source: ProcessSource, uid: u32, home: String) -> Self {
        Self {
            source,
            uid,
            home,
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
        let (source, uid, home, hooks) = (&mut self.source, self.uid, &self.home, &mut self.hooks);
        self.presence.refresh_with(now_ms, || {
            source().map(|records| classify_activity(&records, uid, home, &hooks()))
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
    let uid = imp::current_uid();
    let home = imp::resolved_home().unwrap_or_default();
    let started = std::time::Instant::now();
    let (records, same_user) = imp::scan_counted(uid, &home)?;
    let elapsed = started.elapsed();
    Some((classify(&records, uid, &home), elapsed, same_user))
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{MAX_PIDS, SCAN_BUDGET_MS};
    use metrics::agents::{is_resolved_path, Agent, ProcessRecord, MAX_PATH_BYTES};
    use std::os::raw::{c_int, c_void};
    use std::time::{Duration, Instant};

    const PROC_PIDTBSDINFO: c_int = 3;

    const PROC_PIDPATHINFO_MAXSIZE: usize = 4 * 1024;

    /// `struct proc_bsdinfo` from `<sys/proc_info.h>`; only `pbi_uid` is read.
    /// The name fields are part of the kernel's fixed layout and are ignored.
    #[repr(C)]
    struct BsdInfo {
        flags: u32,
        status: u32,
        xstatus: u32,
        pid: u32,
        ppid: u32,
        uid: u32,
        gid: u32,
        ruid: u32,
        rgid: u32,
        svuid: u32,
        svgid: u32,
        rfu_1: u32,
        comm: [u8; 16],
        name: [u8; 32],
        nfiles: u32,
        pgid: u32,
        pjobc: u32,
        e_tdev: u32,
        e_tpgid: u32,
        nice: i32,
        start_tvsec: u64,
        start_tvusec: u64,
    }

    extern "C" {
        fn getuid() -> u32;
        fn proc_listallpids(buffer: *mut c_void, buffersize: c_int) -> c_int;
        fn proc_pidinfo(
            pid: c_int,
            flavor: c_int,
            arg: u64,
            buffer: *mut c_void,
            buffersize: c_int,
        ) -> c_int;
        fn proc_pidpath(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
    }

    pub fn current_uid() -> u32 {
        // SAFETY: getuid has no preconditions and cannot fail.
        unsafe { getuid() }
    }

    extern "C" {
        fn getppid() -> c_int;
        fn kill(pid: c_int, sig: c_int) -> c_int;
    }

    /// Whether `pid` exists (signal 0 only checks; EPERM still means it exists).
    pub fn process_exists(pid: i32) -> bool {
        // SAFETY: signal 0 sends nothing.
        let sent = unsafe { kill(pid, 0) };
        sent == 0 || std::io::Error::last_os_error().raw_os_error() == Some(1)
    }

    /// `(owner uid, parent pid)` of `pid`.
    fn owner_and_parent(pid: c_int) -> Option<(u32, c_int)> {
        let mut info = std::mem::MaybeUninit::<BsdInfo>::zeroed();
        let size = std::mem::size_of::<BsdInfo>() as c_int;
        // SAFETY: the buffer is a properly sized, writable BsdInfo.
        let got = unsafe { proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) };
        if got != size {
            return None;
        }
        // SAFETY: the kernel filled the whole struct (got == size).
        let info = unsafe { info.assume_init() };
        Some((info.uid, info.ppid as c_int))
    }

    /// Walks up from this process's parent, at most eight levels, to the first
    /// process of `uid` whose resolved path is `agent`.
    pub fn agent_ancestor(uid: u32, home: &str, agent: Agent) -> Option<i32> {
        // SAFETY: getppid has no preconditions.
        let mut pid = unsafe { getppid() };
        for _ in 0..8 {
            if pid <= 1 {
                return None;
            }
            let (owner, parent) = owner_and_parent(pid)?;
            if owner == uid
                && resolved_path(pid, home)
                    .is_some_and(|path| metrics::agents::identify(&path, home) == Some(agent))
            {
                return Some(pid);
            }
            pid = parent;
        }
        None
    }

    /// `$HOME` with symlinks resolved, or `None` if unset or not resolvable.
    pub fn resolved_home() -> Option<String> {
        let home = std::env::var_os("HOME")?;
        let resolved = std::fs::canonicalize(home).ok()?;
        resolved.to_str().map(str::to_owned)
    }

    /// Owner uid of `pid`, or `None` if it is gone or unreadable.
    fn owner(pid: c_int) -> Option<u32> {
        let mut info = std::mem::MaybeUninit::<BsdInfo>::zeroed();
        let size = std::mem::size_of::<BsdInfo>() as c_int;
        // SAFETY: the buffer is a properly sized, writable BsdInfo.
        let got = unsafe { proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) };
        if got != size {
            return None;
        }
        // SAFETY: the kernel filled the whole struct (got == size).
        Some(unsafe { info.assume_init() }.uid)
    }

    /// Resolved executable path of `pid`, or `None` if the process exited, the
    /// path is not readable, it is not a sane absolute path, or it cannot be
    /// an agent's (those are not resolved, see `resolve_candidate`).
    fn resolved_path(pid: c_int, home: &str) -> Option<String> {
        let mut buf = vec![0u8; PROC_PIDPATHINFO_MAXSIZE];
        // SAFETY: the buffer is writable for PROC_PIDPATHINFO_MAXSIZE bytes.
        let len = unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        if len <= 0 || len as usize > MAX_PATH_BYTES {
            return None;
        }
        let raw = std::str::from_utf8(&buf[..len as usize]).ok()?;
        if !is_resolved_path(raw) {
            return None;
        }
        // The exit race applies here too: a path that no longer resolves is skipped.
        super::resolve_candidate(raw, home, |raw| {
            let resolved = std::fs::canonicalize(raw).ok()?;
            resolved.to_str().map(str::to_owned)
        })
    }

    /// Lists processes of `uid`. `None` if the listing failed, the pid table is
    /// larger than `MAX_PIDS`, or the wall-clock budget ran out.
    pub fn scan(uid: u32, home: &str) -> Option<Vec<ProcessRecord>> {
        scan_counted(uid, home).map(|(records, _)| records)
    }

    /// [`scan`], with how many processes of `uid` it looked at: the records
    /// are only those that can be an agent, so none is normal.
    pub fn scan_counted(uid: u32, home: &str) -> Option<(Vec<ProcessRecord>, usize)> {
        let started = Instant::now();
        let budget = Duration::from_millis(SCAN_BUDGET_MS);
        let mut pids = vec![0 as c_int; MAX_PIDS];
        // SAFETY: the buffer holds MAX_PIDS c_ints and the size says so.
        let count = unsafe {
            proc_listallpids(
                pids.as_mut_ptr().cast(),
                (pids.len() * std::mem::size_of::<c_int>()) as c_int,
            )
        };
        if count <= 0 || count as usize >= MAX_PIDS {
            return None;
        }
        let mut records = Vec::new();
        let mut same_user = 0;
        for &pid in &pids[..count as usize] {
            if pid <= 0 {
                continue;
            }
            if started.elapsed() > budget {
                return None;
            }
            // A process that exited since the listing is skipped, not an error.
            if owner(pid) != Some(uid) {
                continue;
            }
            same_user += 1;
            if let Some(path) = resolved_path(pid, home) {
                records.push(ProcessRecord { uid, pid, path });
            }
        }
        Some((records, same_user))
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use metrics::agents::{Agent, ProcessRecord};

    pub fn current_uid() -> u32 {
        0
    }
    pub fn resolved_home() -> Option<String> {
        None
    }
    pub fn scan(_uid: u32, _home: &str) -> Option<Vec<ProcessRecord>> {
        None
    }
    pub fn scan_counted(_uid: u32, _home: &str) -> Option<(Vec<ProcessRecord>, usize)> {
        None
    }
    pub fn process_exists(_pid: i32) -> bool {
        false
    }
    pub fn agent_ancestor(_uid: u32, _home: &str, _agent: Agent) -> Option<i32> {
        None
    }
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
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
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
    fn only_paths_that_can_match_the_allowlist_are_resolved() {
        let resolved = Cell::new(0);
        let resolve = |raw: &str| {
            resolved.set(resolved.get() + 1);
            Some(raw.to_string())
        };
        // A path on some other mount is never touched: it could not match, and
        // resolving it can block on a hung network volume.
        assert_eq!(
            resolve_candidate("/Volumes/nas/tools/server", "/Users/tester", resolve),
            None
        );
        assert_eq!(resolved.get(), 0);
        assert_eq!(
            resolve_candidate(CLAUDE, "/Users/tester", resolve),
            Some(CLAUDE.to_string())
        );
        assert_eq!(resolved.get(), 1);
        // What it resolves to is what is returned, and no resolution is no record.
        assert_eq!(
            resolve_candidate(CLAUDE, "/Users/tester", |_| Some("/usr/bin/zsh".into())),
            Some("/usr/bin/zsh".to_string())
        );
        assert_eq!(resolve_candidate(CLAUDE, "/Users/tester", |_| None), None);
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
        if !cfg!(target_os = "macos") {
            return;
        }
        let (states, elapsed, same_user) = probe().expect("libproc lists processes");
        // Only states and counts are printed, never a path (`--nocapture`).
        eprintln!("agents scan: states {states:?}, {same_user} same-user processes, {elapsed:?}");
        assert!(same_user > 0, "this process itself is a same-user process");
        assert!(states.len() == AGENT_COUNT);
        assert!(
            elapsed < std::time::Duration::from_millis(SCAN_BUDGET_MS),
            "{elapsed:?}"
        );
    }
}
