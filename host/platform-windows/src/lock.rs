// SPDX-License-Identifier: GPL-3.0-only

//! Locks on a file that say who owns the serial port. The system drops them
//! when the holder dies, and the file's text stays readable while it is locked.

use std::fs::File;
use std::io;

/// Takes the lock for this handle alone; `false` when another handle has it.
pub fn try_exclusive(_file: &File) -> io::Result<bool> {
    Err(crate::unwritten())
}

/// Takes the lock beside other shared holders; `false` when a handle has it
/// exclusively.
pub fn try_shared(_file: &File) -> io::Result<bool> {
    Err(crate::unwritten())
}

/// Lets go of whatever this handle holds.
pub fn unlock(_file: &File) {}
