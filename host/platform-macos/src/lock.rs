// SPDX-License-Identifier: GPL-3.0-only

//! Whole-file advisory locks (`flock`). The kernel drops them when the holder
//! dies, and the file stays readable to everyone else while it is locked.

use std::ffi::c_int;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;

const LOCK_SH: c_int = 1;
const LOCK_EX: c_int = 2;
const LOCK_NB: c_int = 4;
const LOCK_UN: c_int = 8;

extern "C" {
    fn flock(fd: c_int, operation: c_int) -> c_int;
}

fn try_lock(file: &File, kind: c_int) -> io::Result<bool> {
    // SAFETY: a valid open descriptor; flock has no memory effects.
    if unsafe { flock(file.as_raw_fd(), kind | LOCK_NB) } == 0 {
        return Ok(true);
    }
    match io::Error::last_os_error() {
        e if e.kind() == io::ErrorKind::WouldBlock => Ok(false),
        e => Err(e),
    }
}

/// Takes the lock for this handle alone; `false` when another handle has it.
pub fn try_exclusive(file: &File) -> io::Result<bool> {
    try_lock(file, LOCK_EX)
}

/// Takes the lock beside other shared holders; `false` when a handle has it
/// exclusively.
pub fn try_shared(file: &File) -> io::Result<bool> {
    try_lock(file, LOCK_SH)
}

/// Lets go of whatever this handle holds.
pub fn unlock(file: &File) {
    // SAFETY: as in `try_lock`.
    unsafe { flock(file.as_raw_fd(), LOCK_UN) };
}
