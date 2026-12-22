// SPDX-License-Identifier: GPL-3.0-only

//! Per-user directories. Environment overrides exist for development and
//! tests; nothing here creates anything.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// The launchd label of the per-user daemon. A placeholder until R01 fixes the
/// product's reverse-DNS identifier.
pub const SERVICE_LABEL: &str = "com.cydsystemmonitor.hostd";

/// Where the per-user paths point when there is no usable `HOME`: a directory
/// nobody but root can write in, so nothing is created or found there, and
/// never a place other users share (such as `/tmp`). [`check_usable`] turns it
/// into an error that says what is wrong.
const NO_HOME: &str = "/var/empty/cyd-HOME-is-not-set";

/// The user's home directory: `$HOME`, which must be an absolute path.
pub fn home() -> io::Result<PathBuf> {
    home_from(std::env::var_os("HOME"))
}

fn home_from(var: Option<OsString>) -> io::Result<PathBuf> {
    match var {
        Some(home) if Path::new(&home).is_absolute() => Ok(home.into()),
        _ => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "HOME is not set to an absolute path, so the per-user directories cannot be \
             found; set HOME, or CYD_RUN_DIR, CYD_LOG_DIR and CYD_HOME explicitly",
        )),
    }
}

fn home_or_unusable() -> PathBuf {
    home().unwrap_or_else(|_| NO_HOME.into())
}

/// Errors when `path` came from a missing `HOME` (see [`NO_HOME`]).
pub fn check_usable(path: &Path) -> io::Result<()> {
    match path.starts_with(NO_HOME) {
        true => home_from(None).map(drop),
        false => Ok(()),
    }
}

/// `$CYD_RUN_DIR`, else `~/Library/Application Support/CYD System Monitor/run`:
/// the lock, the provider socket and the control socket.
pub fn run_dir() -> PathBuf {
    run_dir_from(std::env::var_os("CYD_RUN_DIR"), home_or_unusable())
}

fn run_dir_from(override_dir: Option<OsString>, home: PathBuf) -> PathBuf {
    match override_dir {
        Some(dir) => dir.into(),
        None => home.join("Library/Application Support/CYD System Monitor/run"),
    }
}

/// `<run dir>/agent-events`: the agents' hook events (`cyd-host agent-event`).
pub fn agent_events_dir() -> PathBuf {
    run_dir().join("agent-events")
}

/// `$CYD_LOG_DIR`, else `~/Library/Logs/CYD System Monitor`.
pub fn log_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("CYD_LOG_DIR") {
        return dir.into();
    }
    home_or_unusable().join("Library/Logs/CYD System Monitor")
}

/// `~/Library/LaunchAgents`.
pub fn launch_agents_dir() -> PathBuf {
    home_or_unusable().join("Library/LaunchAgents")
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
    }

    #[test]
    fn without_a_home_the_paths_are_unusable_and_never_under_tmp() {
        let none = || PathBuf::from(NO_HOME);
        let run = run_dir_from(None, none());
        assert!(check_usable(&run).is_err());
        assert!(check_usable(&none().join("Library/Logs")).is_err());
        for path in [&run, &none()] {
            assert!(
                !["/tmp", "/private/tmp", "/var/tmp"]
                    .iter()
                    .any(|shared| path.starts_with(shared)),
                "{}",
                path.display()
            );
        }
        // An explicit run directory needs no HOME; a real home is fine too.
        let explicit = run_dir_from(Some("/tmp/cyd-run".into()), none());
        assert_eq!(explicit, PathBuf::from("/tmp/cyd-run"));
        assert!(check_usable(&explicit).is_ok());
        let at_home = run_dir_from(None, "/Users/tester".into());
        assert!(check_usable(&at_home).is_ok());
        assert!(at_home.starts_with("/Users/tester/Library"));
    }
}
