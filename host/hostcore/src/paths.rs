// SPDX-License-Identifier: GPL-3.0-only

//! Per-user directories: the platform's own places, with environment overrides
//! for development and tests. Nothing here creates anything.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use platform::paths as os;

/// Errors when `path` is where the per-user paths point without a usable home
/// directory (see [`os::UNUSABLE`]).
pub fn check_usable(path: &Path) -> io::Result<()> {
    match path.starts_with(os::UNUSABLE) {
        true => Err(os::no_home()),
        false => Ok(()),
    }
}

fn or_unusable(dir: io::Result<PathBuf>) -> PathBuf {
    dir.unwrap_or_else(|_| os::UNUSABLE.into())
}

/// `$CYD_RUN_DIR`, else `run` in the platform's per-user data directory: the
/// lock, the provider socket and the control socket.
pub fn run_dir() -> PathBuf {
    run_dir_from(std::env::var_os("CYD_RUN_DIR"), os::data_dir())
}

fn run_dir_from(override_dir: Option<OsString>, data_dir: io::Result<PathBuf>) -> PathBuf {
    match override_dir {
        Some(dir) => dir.into(),
        None => or_unusable(data_dir.map(|dir| dir.join("run"))),
    }
}

/// `<run dir>/agent-events`: the agents' hook events (`cyd-host agent-event`).
pub fn agent_events_dir() -> PathBuf {
    run_dir().join("agent-events")
}

/// `$CYD_LOG_DIR`, else the platform's per-user log directory.
pub fn log_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("CYD_LOG_DIR") {
        return dir.into();
    }
    or_unusable(os::log_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_home_the_paths_are_unusable_and_never_shared() {
        let run = run_dir_from(None, Err(os::no_home()));
        assert!(check_usable(&run).is_err());
        assert!(!run.starts_with(std::env::temp_dir()), "{}", run.display());
        // An explicit run directory needs no home; a real home is fine too.
        let explicit = run_dir_from(Some("cyd-run".into()), Err(os::no_home()));
        assert_eq!(explicit, PathBuf::from("cyd-run"));
        assert!(check_usable(&explicit).is_ok());
        let home = std::env::temp_dir().join("tester");
        let at_home = run_dir_from(None, Ok(home.clone()));
        assert!(check_usable(&at_home).is_ok());
        assert_eq!(at_home, home.join("run"));
    }
}
