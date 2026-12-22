// SPDX-License-Identifier: GPL-3.0-only

//! What running the Host in the background needs from Windows: the sign-in
//! value in the registry, the start of a windowless program, the job object
//! that ends the daemon with its supervisor, and the lock and stop request
//! that the supervisor and `cyd-host service` share in the run directory.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
    RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcess, ResumeThread, TerminateProcess, CREATE_BREAKAWAY_FROM_JOB,
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED, DETACHED_PROCESS,
    PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
};

use crate::user::{owned, raw};
use crate::{files, lock};

/// Where Windows looks for what to start at sign-in, below HKCU.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager's "Startup apps" switch is kept, below HKCU.
pub const APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

const SUPERVISOR_LOCK: &str = "supervisor.lock";
const STOP_REQUEST: &str = "supervisor.stop";

fn wide(text: &str) -> io::Result<Vec<u16>> {
    if text.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a text with a NUL in it",
        ));
    }
    Ok(text.encode_utf16().chain([0]).collect())
}

fn win32(status: u32) -> io::Result<()> {
    match status {
        ERROR_SUCCESS => Ok(()),
        status => Err(io::Error::from_raw_os_error(status as i32)),
    }
}

/// The bytes of one value below HKCU, `None` when it is not there.
fn read_value(key: &str, name: &str, kind: u32) -> io::Result<Option<Vec<u8>>> {
    let (key, name) = (wide(key)?, wide(name)?);
    loop {
        let mut size = 0u32;
        // SAFETY: NUL-terminated names, and no data pointer asks for the size.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                kind,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        win32(status)?;
        let mut data = vec![0u8; size as usize];
        // SAFETY: as above, with a buffer of `size` bytes.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                kind,
                std::ptr::null_mut(),
                data.as_mut_ptr().cast(),
                &mut size,
            )
        };
        match status {
            ERROR_SUCCESS => {
                data.truncate(size as usize);
                return Ok(Some(data));
            }
            // Grown between the two calls: ask again.
            windows_sys::Win32::Foundation::ERROR_MORE_DATA => continue,
            ERROR_FILE_NOT_FOUND => return Ok(None),
            status => return win32(status).map(|()| None),
        }
    }
}

/// A `REG_SZ` value below HKCU.
pub fn read_string(key: &str, name: &str) -> io::Result<Option<String>> {
    Ok(read_value(key, name, RRF_RT_REG_SZ)?.map(|bytes| {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|&unit| unit != 0)
            .collect();
        String::from_utf16_lossy(&units)
    }))
}

/// A `REG_BINARY` value below HKCU.
pub fn read_binary(key: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
    read_value(key, name, RRF_RT_REG_BINARY)
}

/// Writes a `REG_SZ` value below HKCU, making the key if needed.
pub fn write_string(key: &str, name: &str, value: &str) -> io::Result<()> {
    let (key, name, value) = (wide(key)?, wide(name)?, wide(value)?);
    // SAFETY: NUL-terminated strings; the size covers `value` with its NUL.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            (value.len() * 2) as u32,
        )
    };
    win32(status)
}

/// Removes one value below HKCU; one that is not there is fine.
pub fn delete_value(key: &str, name: &str) -> io::Result<()> {
    let (key, name) = (wide(key)?, wide(name)?);
    // SAFETY: NUL-terminated strings.
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        status => win32(status),
    }
}

/// One argument of a command line, quoted as `CommandLineToArgvW` and the C
/// runtime read it: a path with spaces stays one argument.
pub fn quote(argument: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in argument.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                // Backslashes before a quote count double, and the quote one more.
                out.extend(std::iter::repeat_n('\\', slashes + 1));
                slashes = 0;
            }
            _ => slashes = 0,
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', slashes));
    out.push('"');
    out
}

/// A program started on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Started {
    pub pid: u32,
    /// The caller's job object did not let it leave: closing what made the job
    /// (a terminal, an agent) may end it.
    pub held_by_job: bool,
}

/// Starts `command_line` with no window, outside the caller's job object when
/// that is allowed, and inheriting no handles: a caller reading this process's
/// output must not wait for the started program to end.
pub fn start_detached(command_line: &str, directory: Option<&Path>) -> io::Result<Started> {
    let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    match create(command_line, directory, flags | CREATE_BREAKAWAY_FROM_JOB) {
        // A job that forbids leaving refuses the whole start.
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
            let (pid, _) = create(command_line, directory, flags)?;
            Ok(Started {
                pid,
                held_by_job: true,
            })
        }
        other => other.map(|(pid, in_job)| Started {
            pid,
            held_by_job: in_job,
        }),
    }
}

/// The new process's pid, and whether it is in a job.
fn create(
    command_line: &str,
    directory: Option<&Path>,
    flags: PROCESS_CREATION_FLAGS,
) -> io::Result<(u32, bool)> {
    // The call may write to the command line, so it is a buffer of our own.
    let mut line = wide(command_line)?;
    let directory = directory
        .map(|dir| wide(&dir.to_string_lossy()))
        .transpose()?;
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: a writable NUL-terminated command line, an optional
    // NUL-terminated directory, and structures that live across the call.
    let ok = unsafe {
        CreateProcessW(
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            // Suspended until looked at: a supervisor makes a job of its own.
            flags | CREATE_SUSPENDED,
            std::ptr::null(),
            directory.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
            &startup,
            &mut process,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let handle = owned(process.hProcess)?;
    let thread = owned(process.hThread)?;
    let mut in_job = 0;
    // SAFETY: an open process handle and a valid out pointer; a null job asks
    // about any job.
    let asked = unsafe { IsProcessInJob(raw(&handle), std::ptr::null_mut(), &mut in_job) };
    // SAFETY: the open handle of the suspended first thread.
    if unsafe { ResumeThread(raw(&thread)) } == u32::MAX {
        let error = io::Error::last_os_error();
        // SAFETY: an open process handle; a process that cannot run is ended.
        unsafe { TerminateProcess(raw(&handle), 1) };
        return Err(error);
    }
    Ok((process.dwProcessId, asked != 0 && in_job != 0))
}

/// Makes `command` start its program without a console window.
pub fn without_window(command: &mut Command) -> &mut Command {
    command.creation_flags(CREATE_NO_WINDOW)
}

/// Puts this process, and so every program it starts from now on, in a job
/// object that ends them all when this process ends, however it ends.
pub fn end_children_with_this_process() -> io::Result<()> {
    // SAFETY: no attributes (so the handle is not inherited) and no name.
    let job = owned(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) })?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the structure of this information class, with its size.
    let set = unsafe {
        SetInformationJobObject(
            raw(&job),
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            size_of_val(&limits) as u32,
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: an open job and this process's pseudo handle.
    if unsafe { AssignProcessToJobObject(raw(&job), GetCurrentProcess()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // The only handle: the system closes it when this process ends.
    std::mem::forget(job);
    Ok(())
}

/// Held by the one supervisor of a run directory for as long as it lives.
pub struct SupervisorLock {
    file: File,
}

impl SupervisorLock {
    /// `None` when another supervisor holds it.
    pub fn acquire(run_dir: &Path) -> io::Result<Option<SupervisorLock>> {
        files::private_dir(run_dir)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        let mut file = files::open_private(&mut options, &run_dir.join(SUPERVISOR_LOCK))?;
        // A look at whether it is held takes a shared lock for a moment.
        for _ in 0..10 {
            if lock::try_exclusive(&file)? {
                file.set_len(0)?;
                file.rewind()?;
                write!(file, "{}", std::process::id())?;
                return Ok(Some(SupervisorLock { file }));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(None)
    }
}

impl Drop for SupervisorLock {
    fn drop(&mut self) {
        lock::unlock(&self.file);
    }
}

/// Whether a supervisor runs for `run_dir`: `Some` with its pid if it does.
/// Nothing is created or written.
pub fn supervisor_running(run_dir: &Path) -> Option<Option<u32>> {
    let mut file = File::open(run_dir.join(SUPERVISOR_LOCK)).ok()?;
    match lock::try_shared(&file) {
        Ok(true) => {
            lock::unlock(&file);
            None
        }
        Ok(false) => {
            let mut text = String::new();
            let _ = file.read_to_string(&mut text);
            Some(text.trim().parse().ok())
        }
        Err(_) => None,
    }
}

/// Asks the supervisor of `run_dir` to end. It is a file, so that it is heard
/// also while no daemon runs to be asked.
pub fn request_supervisor_stop(run_dir: &Path) -> io::Result<()> {
    files::private_dir(run_dir)?;
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    files::open_private(&mut options, &run_dir.join(STOP_REQUEST)).map(drop)
}

pub fn supervisor_stop_requested(run_dir: &Path) -> bool {
    run_dir.join(STOP_REQUEST).exists()
}

pub fn clear_supervisor_stop(run_dir: &Path) {
    let _ = fs::remove_file(run_dir.join(STOP_REQUEST));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Stdio;
    use std::time::Instant;
    use windows_sys::Win32::System::Registry::{RegDeleteKeyW, RegDeleteTreeW};
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-bg-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// A throwaway key below HKCU, deleted on drop. Never the real Run key.
    struct TestKey(String);

    impl TestKey {
        fn new(name: &str) -> TestKey {
            TestKey(format!(r"Software\CYD-test-{}-{name}", std::process::id()))
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            let key = wide(&self.0).unwrap();
            // SAFETY: a NUL-terminated name of our own test key.
            unsafe {
                RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr());
                RegDeleteKeyW(HKEY_CURRENT_USER, key.as_ptr());
            }
        }
    }

    #[test]
    fn values_are_written_read_and_removed() {
        let key = TestKey::new("values");
        assert_eq!(read_string(&key.0, "a").unwrap(), None);
        delete_value(&key.0, "a").unwrap();
        let value = "\"C:\\Program Files\\é\\x.exe\" --log-dir \"D:\\l\"";
        write_string(&key.0, "a", value).unwrap();
        assert_eq!(read_string(&key.0, "a").unwrap().as_deref(), Some(value));
        write_string(&key.0, "a", "b").unwrap();
        assert_eq!(read_string(&key.0, "a").unwrap().as_deref(), Some("b"));
        assert!(read_binary(&key.0, "a").is_err(), "a string is not binary");
        delete_value(&key.0, "a").unwrap();
        assert_eq!(read_string(&key.0, "a").unwrap(), None);
        assert_eq!(read_binary(&key.0, "a").unwrap(), None);
    }

    fn split(line: &str) -> Vec<String> {
        let line = wide(line).unwrap();
        let mut count = 0;
        // SAFETY: a NUL-terminated line and a valid out pointer.
        let parts = unsafe { CommandLineToArgvW(line.as_ptr(), &mut count) };
        assert!(!parts.is_null());
        let _parts = crate::user::Local(parts.cast());
        (0..count as usize)
            .map(|i| {
                // SAFETY: `count` NUL-terminated strings, alive until freed.
                unsafe {
                    let part = *parts.add(i);
                    let length = (0..).take_while(|&n| *part.add(n) != 0).count();
                    String::from_utf16(std::slice::from_raw_parts(part, length)).unwrap()
                }
            })
            .collect()
    }

    #[test]
    fn quoted_arguments_come_back_as_they_were() {
        let arguments = [
            r"C:\Program Files\CYD\cyd-supervisor.exe",
            "--log-dir",
            r"C:\a dir\",
            r#"a "quoted" part\"#,
            r"\\server\share\\",
            "",
        ];
        let line = arguments.map(quote).join(" ");
        assert_eq!(split(&line), arguments);
    }

    #[test]
    fn a_detached_program_runs_and_does_not_hold_the_callers_pipes() {
        let dir = temp("detached");
        fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("ran.txt");
        let line = format!("cmd.exe /c echo ran> {}", quote(&marker.to_string_lossy()));
        let started = start_detached(&line, Some(&dir)).unwrap();
        assert!(started.pid > 0);
        let end = Instant::now() + Duration::from_secs(10);
        while !fs::read_to_string(&marker).is_ok_and(|t| t.contains("ran")) {
            assert!(Instant::now() < end, "the program did not run");
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = fs::remove_dir_all(&dir);
        assert!(start_detached("\"C:\\no\\such.exe\"", None).is_err());
    }

    #[test]
    fn a_program_without_a_window_still_gives_its_output() {
        let out = without_window(Command::new("cmd.exe").args(["/c", "echo", "hi"]))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hi");
    }

    #[test]
    fn one_supervisor_holds_the_lock_and_its_pid_can_be_read() {
        let dir = temp("lock");
        assert_eq!(supervisor_running(&dir), None);
        assert!(!dir.exists(), "a look creates nothing");
        let first = SupervisorLock::acquire(&dir).unwrap().unwrap();
        assert!(SupervisorLock::acquire(&dir).unwrap().is_none());
        assert_eq!(supervisor_running(&dir), Some(Some(std::process::id())));
        drop(first);
        assert_eq!(supervisor_running(&dir), None);
        assert!(SupervisorLock::acquire(&dir).unwrap().is_some());

        assert!(!supervisor_stop_requested(&dir));
        request_supervisor_stop(&dir).unwrap();
        request_supervisor_stop(&dir).unwrap();
        assert!(supervisor_stop_requested(&dir));
        clear_supervisor_stop(&dir);
        assert!(!supervisor_stop_requested(&dir));
        let _ = fs::remove_dir_all(&dir);
    }
}
