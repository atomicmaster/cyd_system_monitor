// SPDX-License-Identifier: GPL-3.0-only

//! Same-user process listing for Agent Activity, from `libproc`:
//! `proc_listallpids` for the pids, `proc_pidinfo(PROC_PIDTBSDINFO)` for the
//! owner uid only, and `proc_pidpath` for the executable path, which is then
//! resolved with `realpath`. Only processes of the current uid are looked at,
//! and only their resolved path is kept: no command-line arguments,
//! environment, working directory, open files or process names are read or
//! stored. A process that exits between listing and inspection is skipped; it
//! does not make the whole source an error. No root, no new dependency.

use metrics::agents::{is_resolved_path, Agent, ProcessRecord, MAX_PATH_BYTES};
use std::os::raw::{c_int, c_void};
use std::time::{Duration, Instant};

/// At most this many pids are examined per scan; a larger table fails the scan
/// rather than silently reporting "not running" for the unexamined ones.
pub const MAX_PIDS: usize = 4_096;
/// Wall-clock limit for one scan.
pub const SCAN_BUDGET_MS: u64 = 100;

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
/// process of `uid` that is any supported agent, and returns it if it is
/// `agent`. Another agent there means the hook is not `agent`'s own: Grok also
/// runs Claude's hooks, and may itself run inside a Claude session.
pub fn agent_ancestor(uid: u32, home: &str, agent: Agent) -> Option<i32> {
    // SAFETY: getppid has no preconditions.
    let mut pid = unsafe { getppid() };
    for _ in 0..8 {
        if pid <= 1 {
            return None;
        }
        let (owner, parent) = owner_and_parent(pid)?;
        if owner == uid {
            if let Some(found) =
                resolved_path(pid, home).and_then(|path| metrics::agents::identify(&path, home))
            {
                return (found == agent).then_some(pid);
            }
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
    resolve_candidate(raw, home, |raw| {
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
            records.push(ProcessRecord {
                uid,
                pid,
                path,
                age_ms: None,
            });
        }
    }
    Some((records, same_user))
}

/// The resolved form of a process's path, `raw` as the kernel reported it, or
/// `None`. Only a path that can match the allowlist is resolved at all, so a
/// process running from a hung network volume cannot block the scan: the
/// kernel reports the executable's real path (every one of 882 processes on
/// the development Mac was already its own `realpath`), so a path that does
/// not match as reported does not match once resolved either.
fn resolve_candidate(
    raw: &str,
    home: &str,
    resolve: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    metrics::agents::identify(raw, home)?;
    resolve(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const CLAUDE: &str = "/opt/homebrew/Caskroom/claude-code@latest/2.1.280/claude";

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
}
