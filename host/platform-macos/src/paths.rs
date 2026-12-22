// SPDX-License-Identifier: GPL-3.0-only

//! Where the Host keeps its per-user files. Nothing here creates anything, and
//! the environment overrides are not here but in `hostcore::paths`.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// What the per-user paths point below when there is no usable `HOME`: a
/// directory nobody but root can write in, so nothing is created or found
/// there, and never a place other users share (such as `/tmp`).
pub const UNUSABLE: &str = "/var/empty/cyd-HOME-is-not-set";

/// The user's home directory: `$HOME`, which must be an absolute path.
pub fn home() -> io::Result<PathBuf> {
    home_from(std::env::var_os("HOME"))
}

fn home_from(var: Option<OsString>) -> io::Result<PathBuf> {
    match var {
        Some(home) if Path::new(&home).is_absolute() => Ok(home.into()),
        _ => Err(no_home()),
    }
}

/// Why the per-user directories cannot be found, and what to do.
pub fn no_home() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "HOME is not set to an absolute path, so the per-user directories cannot be \
         found; set HOME, or CYD_RUN_DIR, CYD_LOG_DIR and CYD_HOME explicitly",
    )
}

/// `~/Library/Application Support/CYD System Monitor`.
pub fn data_dir() -> io::Result<PathBuf> {
    Ok(home()?.join("Library/Application Support/CYD System Monitor"))
}

/// `~/Library/Logs/CYD System Monitor`.
pub fn log_dir() -> io::Result<PathBuf> {
    Ok(home()?.join("Library/Logs/CYD System Monitor"))
}

/// `~/.cyd-host`: the pairing identity.
pub fn state_dir() -> io::Result<PathBuf> {
    Ok(home()?.join(".cyd-host"))
}

/// `~/Library/LaunchAgents`.
pub fn launch_agents_dir() -> io::Result<PathBuf> {
    Ok(home()?.join("Library/LaunchAgents"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_empty_or_relative_home_is_an_error_not_a_shared_directory() {
        for bad in [None, Some(""), Some("relative/home"), Some(".")] {
            let error = home_from(bad.map(OsString::from)).unwrap_err();
            assert!(error.to_string().contains("HOME"), "{bad:?}: {error}");
        }
        assert_eq!(
            home_from(Some("/Users/tester".into())).unwrap(),
            PathBuf::from("/Users/tester")
        );
        for shared in ["/tmp", "/private/tmp", "/var/tmp"] {
            assert!(!Path::new(UNUSABLE).starts_with(shared));
        }
    }
}
