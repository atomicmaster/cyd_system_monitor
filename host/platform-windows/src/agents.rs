// SPDX-License-Identifier: GPL-3.0-only

//! Same-user process listing for Agent Activity: `CreateToolhelp32Snapshot` for
//! the pids, parent pids and executable file names,
//! `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` with the token's user SID
//! for the owner, and `QueryFullProcessImageNameW` for the executable path,
//! which is then resolved to its final path (junctions followed). Only processes
//! of the current user are kept, and only their resolved path: no command-line
//! arguments, environment, working directory, window titles or open files are
//! read. A process that cannot be opened (another user's, a protected one, one
//! that exited) is skipped; it does not make the whole source an error. No
//! elevation.
//!
//! Only processes whose file name is an allowlisted one are opened, to keep a
//! scan cheap. The name is never identity: that is the whole path.

use crate::user::{handle_user, UserId};
use metrics::agents::windows::{is_agent_file_name, is_resolved_windows_path, WindowsRoots};
use metrics::agents::{Agent, Allowlist, ProcessRecord, MAX_PATH_BYTES};
use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;
use std::time::{Duration, Instant};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, FILETIME,
    HANDLE, INVALID_HANDLE_VALUE, STILL_ACTIVE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, GetProcessId, GetProcessTimes, OpenProcess,
    QueryFullProcessImageNameW, WaitForSingleObject, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_REMOTE;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_Profile, FOLDERID_RoamingAppData, SHGetKnownFolderPath,
    KF_FLAG_DONT_VERIFY,
};

/// At most this many processes are examined per scan; a larger table fails the
/// scan rather than silently reporting "not running" for the unexamined ones.
pub const MAX_PIDS: usize = 4_096;
/// Wall-clock limit for one scan.
pub const SCAN_BUDGET_MS: u64 = 100;

/// Windows users have no uid: a scan reports only this user's processes, all
/// with this one.
pub fn current_uid() -> u32 {
    0
}

/// The user's profile and AppData folders from Known Folders, resolved like the
/// executable paths they are compared with.
pub fn resolved_home() -> Option<WindowsRoots> {
    let folder = |id| {
        known_folder(id)
            .and_then(|path| final_path(&path))
            .unwrap_or_default()
    };
    let roots = WindowsRoots {
        profile: folder(&FOLDERID_Profile),
        local_app_data: folder(&FOLDERID_LocalAppData),
        roaming_app_data: folder(&FOLDERID_RoamingAppData),
    };
    (roots != WindowsRoots::default()).then_some(roots)
}

fn known_folder(id: &GUID) -> Option<String> {
    let mut wide: *mut u16 = null_mut();
    // Unverified, because looking at a folder redirected to a network share can
    // block; `final_path` refuses those before touching them.
    let flags = KF_FLAG_DONT_VERIFY as u32;
    // SAFETY: `wide` receives a string that is freed below.
    let result = unsafe { SHGetKnownFolderPath(id, flags, null_mut(), &mut wide) };
    let path = (result >= 0 && !wide.is_null()).then(|| {
        // SAFETY: on success the string is NUL-terminated.
        let len = (0..).take_while(|&i| unsafe { *wide.add(i) } != 0).count();
        // SAFETY: `len` units before the terminator are initialised.
        String::from_utf16(unsafe { std::slice::from_raw_parts(wide, len) }).ok()
    });
    // SAFETY: the documented way to free it, needed also on failure; null is allowed.
    unsafe { CoTaskMemFree(wide.cast()) };
    path.flatten()
}

/// `path` with junctions and links followed and without the `\\?\` prefix, or
/// `None` if it cannot be resolved, is not a drive path, or is on a network
/// volume (touching one can block for a long time).
fn final_path(path: &str) -> Option<String> {
    if !is_local(path) {
        return None;
    }
    let resolved = std::fs::canonicalize(path).ok()?;
    let resolved = resolved.to_str()?;
    let plain = resolved.strip_prefix(r"\\?\").unwrap_or(resolved);
    is_local(plain).then(|| plain.to_owned())
}

fn is_local(path: &str) -> bool {
    if !is_resolved_windows_path(path) {
        return false;
    }
    let root: Vec<u16> = path[..3].encode_utf16().chain([0]).collect();
    // SAFETY: a NUL-terminated drive root; this does not touch the volume.
    unsafe { GetDriveTypeW(root.as_ptr()) != DRIVE_REMOTE }
}

/// An open handle, or the system error code.
fn open(pid: u32, access: u32) -> Result<OwnedHandle, u32> {
    // SAFETY: no pointers; a null result is checked.
    let handle = unsafe { OpenProcess(access, 0, pid) };
    if handle.is_null() {
        // SAFETY: reads this thread's last error.
        return Err(unsafe { GetLastError() });
    }
    // SAFETY: a new handle that nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// The user this process runs as, by SID.
fn current_user() -> Option<UserId> {
    Some(UserId::current()).filter(|me| !me.sid().is_empty())
}

fn belongs_to(process: &OwnedHandle, me: &UserId) -> bool {
    handle_user(process).is_some_and(|sid| sid == me.sid())
}

/// A handle to `pid` if it belongs to `me`.
fn open_own(pid: u32, me: &UserId) -> Option<OwnedHandle> {
    let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    belongs_to(&process, me).then_some(process)
}

/// Resolved executable path of an open process, or `None` if it cannot be read
/// or cannot be an agent's (those are not resolved, see `resolve_candidate`).
fn resolved_path(process: &OwnedHandle, roots: &WindowsRoots) -> Option<String> {
    let mut buf = [0u16; MAX_PATH_BYTES + 1];
    let mut len = buf.len() as u32;
    // SAFETY: the buffer is writable for `len` units.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    if ok == 0 {
        return None;
    }
    let raw = String::from_utf16(buf.get(..len as usize)?).ok()?;
    resolve_candidate(&raw, roots, final_path)
}

/// The resolved form of a process's path, `raw` as the system reported it, or
/// `None`. Only a path that can match the allowlist is touched at all, so a
/// process running from a slow volume cannot block the scan. Windows reports a
/// program started through a junction by its real path (seen on the development
/// PC), so a path that does not match as reported would not match once resolved
/// either, except one with short (8.3) names, which is resolved to find out;
/// Codex's junction spelling is a row too in case that ever differs.
fn resolve_candidate(
    raw: &str,
    roots: &WindowsRoots,
    resolve: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    if roots.identify(raw).is_none() && !raw.contains('~') {
        return None;
    }
    resolve(raw).filter(|path| roots.identify(path).is_some())
}

/// One process of a snapshot.
struct Entry {
    pid: u32,
    parent: u32,
    name: String,
}

/// Every process now. `None` if the listing failed or has more than `MAX_PIDS`.
fn snapshot() -> Option<Vec<Entry>> {
    // SAFETY: no pointers; the result is checked.
    let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: a new handle that nothing else owns.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    // SAFETY: all-zero is a valid PROCESSENTRY32W.
    let mut raw: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    raw.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: `raw` is writable and its size is set.
    let mut more = unsafe { Process32FirstW(handle.as_raw_handle(), &mut raw) };
    let mut entries = Vec::new();
    while more != 0 {
        if entries.len() == MAX_PIDS {
            return None;
        }
        let name = &raw.szExeFile;
        let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        entries.push(Entry {
            pid: raw.th32ProcessID,
            parent: raw.th32ParentProcessID,
            name: String::from_utf16_lossy(&name[..len]),
        });
        // SAFETY: as for the first call.
        more = unsafe { Process32NextW(handle.as_raw_handle(), &mut raw) };
    }
    // SAFETY: reads this thread's last error, set by the call that ended the loop.
    let ended = unsafe { GetLastError() } == ERROR_NO_MORE_FILES;
    ended.then_some(entries)
}

/// Lists this user's processes that can be an agent. `None` if the listing
/// failed, there are more than `MAX_PIDS` processes, or the wall-clock budget
/// ran out. `uid` is stamped on the records (see [`current_uid`]).
pub fn scan(uid: u32, roots: &WindowsRoots) -> Option<Vec<ProcessRecord>> {
    walk(uid, roots, false).map(|(records, _)| records)
}

/// [`scan`], with how many processes of this user can be seen at all. Counting
/// them means opening every process, which only this diagnostic does.
pub fn scan_counted(uid: u32, roots: &WindowsRoots) -> Option<(Vec<ProcessRecord>, usize)> {
    walk(uid, roots, true)
}

fn walk(uid: u32, roots: &WindowsRoots, count_all: bool) -> Option<(Vec<ProcessRecord>, usize)> {
    let started = Instant::now();
    let budget = Duration::from_millis(SCAN_BUDGET_MS);
    // Without the user's folders no path can match, which is not "not running".
    if *roots == WindowsRoots::default() {
        return None;
    }
    let me = current_user()?;
    let mut records = Vec::new();
    let mut same_user = 0;
    for entry in snapshot()? {
        if started.elapsed() > budget {
            return None;
        }
        // A program started by its short (8.3) path is listed by its short name.
        let candidate = is_agent_file_name(&entry.name) || entry.name.contains('~');
        if !candidate && !count_all {
            continue;
        }
        // A process that exited since the listing is skipped, not an error.
        let Some(process) = open_own(entry.pid, &me) else {
            continue;
        };
        same_user += 1;
        if !candidate {
            continue;
        }
        let (Ok(pid), Some(path)) = (i32::try_from(entry.pid), resolved_path(&process, roots))
        else {
            continue;
        };
        records.push(ProcessRecord {
            uid,
            pid,
            path,
            age_ms: created(process.as_raw_handle()).and_then(age_ms),
        });
    }
    Some((records, same_user))
}

/// When a process was created, in the system's 100 ns units.
fn created(process: HANDLE) -> Option<u64> {
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut creation, mut exit, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: all four are writable FILETIMEs.
    let ok = unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) };
    (ok != 0)
        .then(|| (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
}

/// How long ago `created` was, by the clock that also stamps files.
fn age_ms(created: u64) -> Option<u64> {
    // From 1601, where FILETIMEs start, to 1970.
    const EPOCH_MS: u64 = 11_644_473_600_000;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let now_ms = u64::try_from(now.as_millis()).ok()? + EPOCH_MS;
    Some(now_ms.saturating_sub(created / 10_000))
}

/// Walks up from this process's parent, at most eight levels, to the first
/// process of this user that is any supported agent, and returns it if it is
/// `agent`. Another agent there means the hook is not `agent`'s own: Grok also
/// runs Claude's hooks, and may itself run inside a Claude session. The walk
/// ends at a parent that cannot be opened, or that is younger than its child: Windows
/// reuses the pid of an exited parent for unrelated processes.
pub fn agent_ancestor(_uid: u32, roots: &WindowsRoots, agent: Agent) -> Option<i32> {
    let me = current_user()?;
    let parents: HashMap<u32, u32> = snapshot()?.iter().map(|e| (e.pid, e.parent)).collect();
    let mut pid = std::process::id();
    // SAFETY: a pseudo handle that needs no closing.
    let mut child_created = created(unsafe { GetCurrentProcess() })?;
    for _ in 0..8 {
        pid = *parents.get(&pid)?;
        let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
        let parent_created = created(process.as_raw_handle())?;
        if parent_created > child_created {
            return None;
        }
        if belongs_to(&process, &me) {
            if let Some(found) =
                resolved_path(&process, roots).and_then(|path| roots.identify(&path))
            {
                return i32::try_from(pid).ok().filter(|_| found == agent);
            }
        }
        child_created = parent_created;
    }
    None
}

/// Whether a process with this pid is running. One that has exited is not, even
/// while open handles keep its pid taken; one this user may not open is.
pub fn process_exists(pid: i32) -> bool {
    let Ok(pid) = u32::try_from(pid) else {
        return false;
    };
    // `OpenProcess` ignores the low bits of a pid, so ask which one it opened.
    // SAFETY: both calls take an open handle and no pointers.
    let same = |process: &OwnedHandle| unsafe { GetProcessId(process.as_raw_handle()) } == pid;
    match open(pid, PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION) {
        // SAFETY: a handle with SYNCHRONIZE access; a zero timeout never blocks.
        Ok(process) => {
            same(&process)
                && unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } != WAIT_OBJECT_0
        }
        Err(ERROR_INVALID_PARAMETER) => false,
        Err(ERROR_ACCESS_DENIED) => match open(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
            Ok(process) => {
                let mut code = 0;
                // SAFETY: `code` is writable.
                let ok = unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) };
                same(&process) && (ok == 0 || code == STILL_ACTIVE as u32)
            }
            Err(error) => error != ERROR_INVALID_PARAMETER,
        },
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::path::Path;
    use std::process::{Command, Stdio};

    /// Where the helper processes find the scratch roots.
    const PROFILE_ENV: &str = "CYD_TEST_AGENT_PROFILE";

    fn scratch_roots(profile: &str) -> WindowsRoots {
        WindowsRoots {
            profile: profile.to_owned(),
            ..WindowsRoots::default()
        }
    }

    fn helper(exe: &Path, name: &str) -> Command {
        let mut command = Command::new(exe);
        command.args([
            "--exact",
            &format!("agents::tests::{name}"),
            "--ignored",
            "--nocapture",
        ]);
        command
    }

    /// Stands in for an agent: runs a "hook" through a shell, then waits for its
    /// stdin to close.
    #[test]
    #[ignore = "a helper process of the test below"]
    fn helper_fake_agent() {
        let Ok(original) = std::env::var("CYD_TEST_ORIGINAL_EXE") else {
            return;
        };
        let status = Command::new("cmd")
            .arg("/c")
            .arg(original)
            .args([
                "--exact",
                "agents::tests::helper_hook",
                "--ignored",
                "--nocapture",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
    }

    /// Stands in for an agent that starts another agent.
    #[test]
    #[ignore = "a helper process of a test below"]
    fn helper_outer_agent() {
        let Ok(inner) = std::env::var("CYD_TEST_INNER_EXE") else {
            return;
        };
        let status = helper(Path::new(&inner), "helper_fake_agent")
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    #[ignore = "a helper process of the test below"]
    fn helper_hook() {
        let Ok(profile) = std::env::var(PROFILE_ENV) else {
            return;
        };
        let roots = scratch_roots(&profile);
        for (label, agent) in [("claude", Agent::Claude), ("grok", Agent::Grok)] {
            let found = agent_ancestor(current_uid(), &roots, agent);
            println!("found {label} {}", found.unwrap_or(0));
        }
        std::io::stdout().flush().unwrap();
    }

    /// A copy of this test program at an allowlisted path under a scratch
    /// profile is found by a scan and by its own "hook", and is gone once it
    /// exits although its handle is still open. No real agent is involved.
    #[test]
    fn a_process_at_an_allowlisted_path_is_found_until_it_exits() {
        let dir = std::env::temp_dir().join(format!("cyd-fake-agent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(r".local\bin")).unwrap();
        let profile = final_path(dir.to_str().unwrap()).unwrap();
        let roots = scratch_roots(&profile);
        let fake = dir.join(r".local\bin\claude.exe");
        let original = std::env::current_exe().unwrap();
        std::fs::copy(&original, &fake).unwrap();

        let mut child = helper(&fake, "helper_fake_agent")
            .env("CYD_TEST_ORIGINAL_EXE", &original)
            .env(PROFILE_ENV, &profile)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let mut found = Vec::new();
        // Kept open until the helpers have exited: they still print after this.
        let mut output = BufReader::new(child.stdout.take().unwrap());
        for line in (&mut output).lines() {
            let line = line.unwrap();
            if let Some(at) = line.find("found ") {
                found.push(line[at..].to_owned());
            }
            if found.len() == 2 {
                break;
            }
        }
        assert_eq!(
            found,
            [format!("found claude {pid}"), "found grok 0".into()]
        );

        let records = scan(current_uid(), &roots).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].pid, pid);
        assert_eq!(roots.identify(&records[0].path), Some(Agent::Claude));
        assert!(process_exists(pid));

        drop(child.stdin.take());
        output.read_to_end(&mut Vec::new()).unwrap();
        assert!(child.wait().unwrap().success());
        // `child` still holds a handle, so the pid cannot have been reused.
        assert!(!process_exists(pid));
        assert!(scan(current_uid(), &roots).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Grok runs Claude's hooks as well as its own. Inside a Claude session
    /// they must not report for that session.
    #[test]
    fn a_hook_of_an_agent_inside_another_never_reports_for_the_outer_one() {
        let dir = std::env::temp_dir().join(format!("cyd-nested-agent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let original = std::env::current_exe().unwrap();
        let [outer, inner] = [r".local\bin\claude.exe", r".grok\bin\grok.exe"].map(|tail| {
            let exe = dir.join(tail);
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            std::fs::copy(&original, &exe).unwrap();
            exe
        });
        let output = helper(&outer, "helper_outer_agent")
            .env("CYD_TEST_INNER_EXE", &inner)
            .env("CYD_TEST_ORIGINAL_EXE", &original)
            .env(PROFILE_ENV, final_path(dir.to_str().unwrap()).unwrap())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{text}");
        assert!(text.contains("found claude 0"), "{text}");
        assert!(
            text.contains("found grok ") && !text.contains("found grok 0"),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn processes_of_other_users_exist_and_impossible_pids_do_not() {
        let me = std::process::id() as i32;
        assert!(process_exists(me));
        // The System process, which a normal user may not fully open.
        assert!(process_exists(4));
        for pid in [-1, 0, me + 1, i32::MAX] {
            assert!(!process_exists(pid), "{pid}");
        }
    }

    #[test]
    fn this_process_is_owned_by_the_current_user() {
        let me = current_user().unwrap();
        assert!(open_own(std::process::id(), &me).is_some());
        assert!(open_own(4, &me).is_none());
    }

    #[test]
    fn known_folders_are_plain_local_paths() {
        let roots = resolved_home().expect("this user has a profile");
        for root in [
            &roots.profile,
            &roots.local_app_data,
            &roots.roaming_app_data,
        ] {
            assert!(is_local(root));
        }
    }

    #[test]
    fn only_paths_that_can_match_the_allowlist_are_resolved() {
        let roots = scratch_roots(r"C:\Users\tester");
        let claude = r"C:\Users\tester\.local\bin\claude.exe";
        let resolved = Cell::new(0);
        let resolve = |raw: &str| {
            resolved.set(resolved.get() + 1);
            Some(raw.to_owned())
        };
        assert_eq!(
            resolve_candidate(r"Z:\tools\claude.exe", &roots, resolve),
            None
        );
        assert_eq!(resolved.get(), 0);
        assert_eq!(
            resolve_candidate(claude, &roots, resolve),
            Some(claude.to_owned())
        );
        assert_eq!(resolve_candidate(claude, &roots, |_| None), None);
        // A short path can be one of ours, or not.
        let short = r"C:\Users\TESTER~1\LOCAL~1\bin\claude.exe";
        let long = |to: &'static str| move |_: &str| Some(to.to_owned());
        assert_eq!(
            resolve_candidate(short, &roots, long(claude)),
            Some(claude.to_owned())
        );
        assert_eq!(
            resolve_candidate(short, &roots, long(r"C:\other\claude.exe")),
            None
        );
    }

    #[test]
    fn a_process_age_is_measured_from_its_creation() {
        // SAFETY: a pseudo handle that needs no closing.
        let created = created(unsafe { GetCurrentProcess() }).unwrap();
        let age = age_ms(created).unwrap();
        assert!(age < 10 * 60_000, "{age}");
        assert!(age_ms(created - 50_000_000).unwrap() >= age + 5_000);
    }

    #[test]
    fn network_and_device_paths_are_never_local() {
        for path in [
            r"\\server\share\claude.exe",
            r"\\?\C:\claude.exe",
            r"UNC\server\share",
            "claude.exe",
        ] {
            assert!(!is_local(path), "{path}");
            assert_eq!(final_path(path), None);
        }
    }
}
