// SPDX-License-Identifier: GPL-3.0-only

//! Where the Host keeps its per-user files. Nothing here creates anything, and
//! the environment overrides are not here but in `hostcore::paths`.

use std::io;
use std::path::PathBuf;

/// What the per-user paths point below when the user's folders cannot be
/// found: a place nothing can be created in.
pub const UNUSABLE: &str = r"\\.\NUL\cyd-no-user-profile";

/// The user's home directory.
pub fn home() -> io::Result<PathBuf> {
    Err(no_home())
}

/// Why the per-user directories cannot be found, and what to do.
pub fn no_home() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "Windows did not say where this user's folders are; set CYD_RUN_DIR, CYD_LOG_DIR \
         and CYD_HOME explicitly",
    )
}

/// The per-user data directory, whose `run` holds the lock.
pub fn data_dir() -> io::Result<PathBuf> {
    Err(no_home())
}

pub fn log_dir() -> io::Result<PathBuf> {
    Err(no_home())
}

/// The pairing identity's directory.
pub fn state_dir() -> io::Result<PathBuf> {
    Err(no_home())
}
