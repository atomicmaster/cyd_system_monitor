// SPDX-License-Identifier: GPL-3.0-only

//! Files and directories only the current user can reach.

use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use crate::user::UserId;

/// Creates `dir` and any missing parents for the current user alone (0700).
/// Directories that exist are left as they are.
pub fn create_private_dirs(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

/// Creates `dir`, or tightens it, so it is a real directory of the current
/// user that nobody else can enter.
pub fn private_dir(dir: &Path) -> io::Result<()> {
    create_private_dirs(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.file_type().is_dir() {
        return Err(io::Error::other(
            "the run directory path is not a directory",
        ));
    }
    if UserId::from_uid(meta.uid()) != UserId::current() {
        return Err(io::Error::other(
            "the run directory belongs to another user",
        ));
    }
    if meta.mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Whether nobody but its owner has access to `path`.
pub fn is_private(path: &Path) -> io::Result<bool> {
    Ok(fs::symlink_metadata(path)?.mode() & 0o077 == 0)
}

/// How [`open_private`] opens a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Open {
    /// A new file to write; one that exists is `AlreadyExists`.
    New,
    /// Made if missing; every write goes to its end.
    Append,
    /// Made if missing; read and written, its content kept.
    ReadWrite,
}

/// Opens `path`; a file this creates is private to the current user (0600).
pub fn open_private(path: &Path, how: Open) -> io::Result<File> {
    let mut options = OpenOptions::new();
    match how {
        Open::New => options.write(true).create_new(true),
        Open::Append => options.append(true).create(true),
        Open::ReadWrite => options.read(true).write(true).create(true).truncate(false),
    };
    options.mode(0o600).open(path)
}

/// Renames `from` over `to` in one step.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// [`replace`], unless `check` fails first.
pub fn replace_while(
    from: &Path,
    to: &Path,
    mut check: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    check()?;
    replace(from, to)
}

/// Who may read and write a file that is not ours alone (an agent's config),
/// so a new version of it can be given the same access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access(u32);

impl Access {
    /// A new config file's (0644).
    pub const DEFAULT: Access = Access(0o644);

    pub fn of(meta: &Metadata) -> Access {
        // Never the setuid, setgid or sticky bits.
        Access(meta.mode() & 0o777)
    }

    /// Creates files with this access, as far as the umask lets it.
    pub fn on_create(self, options: &mut OpenOptions) -> &mut OpenOptions {
        options.mode(self.0)
    }

    /// Gives `file` exactly this access.
    pub fn set(self, file: &File) -> io::Result<()> {
        file.set_permissions(fs::Permissions::from_mode(self.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_open_to_others_is_tightened_and_a_link_is_refused() {
        let base = std::env::temp_dir().join(format!("cyd-files-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let dir = base.join("run");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!is_private(&dir).unwrap());
        private_dir(&dir).unwrap();
        assert!(is_private(&dir).unwrap());
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        let link = base.join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(private_dir(&link).is_err());
        fs::remove_dir_all(&base).unwrap();
    }
}
