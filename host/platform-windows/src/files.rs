// SPDX-License-Identifier: GPL-3.0-only

//! Files and directories only the current user can reach.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

/// Creates `dir` and any missing parents for the current user alone.
/// Directories that exist are left as they are.
pub fn create_private_dirs(_dir: &Path) -> io::Result<()> {
    Err(crate::unwritten())
}

/// Creates `dir`, or tightens it, so it is a real directory of the current
/// user that nobody else can enter.
pub fn private_dir(_dir: &Path) -> io::Result<()> {
    Err(crate::unwritten())
}

/// Whether nobody but its owner (and the system itself) has access to `path`.
pub fn is_private(_path: &Path) -> io::Result<bool> {
    Err(crate::unwritten())
}

/// Makes a file these options create private to the current user.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// Renames `from` over `to` in one step.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Who may read and write a file that is not ours alone (an agent's config),
/// so a new version of it can be given the same access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access;

impl Access {
    /// A new config file's: what its directory hands down.
    pub const DEFAULT: Access = Access;

    pub fn of(_meta: &Metadata) -> Access {
        Access
    }

    pub fn on_create(self, options: &mut OpenOptions) -> &mut OpenOptions {
        options
    }

    pub fn set(self, _file: &File) -> io::Result<()> {
        Ok(())
    }
}
