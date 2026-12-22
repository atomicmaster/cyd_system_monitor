// SPDX-License-Identifier: GPL-3.0-only

//! Locks on a file that say who owns the serial port. The system drops them
//! when the holder dies. A Windows byte-range lock is mandatory (nobody else
//! may read locked bytes), so what is locked is one byte far beyond any text:
//! the holder's pid stays readable while it is locked.

use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
use windows_sys::Win32::Storage::FileSystem::{
    LockFileEx, UnlockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
};
use windows_sys::Win32::System::IO::OVERLAPPED;

/// Where the locked byte is: its offset is this times 2^32.
const OFFSET_HIGH: u32 = 0x7fff_ffff;

fn range() -> OVERLAPPED {
    // SAFETY: all zeroes is a valid OVERLAPPED.
    let mut range: OVERLAPPED = unsafe { std::mem::zeroed() };
    range.Anonymous.Anonymous.OffsetHigh = OFFSET_HIGH;
    range
}

fn try_lock(file: &File, flags: u32) -> io::Result<bool> {
    let mut range = range();
    // SAFETY: an open handle; std opens files for synchronous I/O, and with
    // FAIL_IMMEDIATELY nothing is left pending on `range`.
    let locked = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            flags | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut range,
        )
    };
    if locked != 0 {
        return Ok(true);
    }
    match io::Error::last_os_error() {
        e if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) => Ok(false),
        e => Err(e),
    }
}

/// Takes the lock for this handle alone; `false` when another handle has it.
pub fn try_exclusive(file: &File) -> io::Result<bool> {
    try_lock(file, LOCKFILE_EXCLUSIVE_LOCK)
}

/// Takes the lock beside other shared holders; `false` when a handle has it
/// exclusively.
pub fn try_shared(file: &File) -> io::Result<bool> {
    try_lock(file, 0)
}

/// Lets go of whatever this handle holds.
pub fn unlock(file: &File) {
    let mut range = range();
    // Each lock taken needs its own unlock; the call fails once none is left.
    // SAFETY: as in `try_lock`.
    while unsafe { UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut range) } != 0 {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};
    use std::io::{Seek, Write};

    #[test]
    fn shared_and_exclusive_exclude_each_other_and_the_text_stays_readable() {
        let path = std::env::temp_dir().join(format!("cyd-winlock-{}", std::process::id()));
        let open = || {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)
                .unwrap()
        };
        let (mut first, second, third) = (open(), open(), open());
        assert!(try_exclusive(&first).unwrap());
        first.set_len(0).unwrap();
        first.rewind().unwrap();
        write!(first, "4242").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "4242");
        assert!(!try_exclusive(&second).unwrap());
        assert!(!try_shared(&second).unwrap());
        unlock(&first);
        assert!(try_shared(&second).unwrap());
        assert!(try_shared(&third).unwrap());
        assert!(!try_exclusive(&first).unwrap());
        unlock(&second);
        unlock(&third);
        assert!(try_exclusive(&first).unwrap());
        // Closing the handle lets go as well.
        drop(first);
        assert!(try_exclusive(&second).unwrap());
        drop((second, third));
        fs::remove_file(&path).unwrap();
    }
}
