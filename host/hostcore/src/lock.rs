// SPDX-License-Identifier: GPL-3.0-only

//! Single ownership of the USB serial port: an exclusive lock on a file in the
//! per-user run directory. The kernel drops the lock when the holder dies,
//! so a crash never leaves a stale lock. Whoever wants to open the port (the
//! daemon, or a foreground CLI run) holds it first.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::Path;

use platform::{files, lock};

pub const LOCK_NAME: &str = "daemon.lock";
/// A refused `acquire` looks again this many times, this far apart, before it
/// reports the lock as held: a probe (`is_held`) takes a shared lock for a
/// few microseconds, and a daemon starting at that moment must not be told
/// that another one owns the port.
const ACQUIRE_LOOKS: u32 = 10;
const ACQUIRE_LOOK_GAP: std::time::Duration = std::time::Duration::from_millis(5);

#[derive(Debug)]
pub enum LockError {
    /// Another process owns the port; carries its pid when it wrote one.
    Held {
        pid: Option<u32>,
    },
    Io(io::Error),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LockError::Held { pid: Some(pid) } => write!(
                f,
                "another cyd-host process (pid {pid}) already owns the display's serial port; \
                 use `cyd-host status` to see it or `cyd-host service stop` to stop it"
            ),
            LockError::Held { pid: None } => write!(
                f,
                "another cyd-host process already owns the display's serial port"
            ),
            LockError::Io(e) => write!(f, "cannot take the single-instance lock: {e}"),
        }
    }
}

impl From<io::Error> for LockError {
    fn from(error: io::Error) -> Self {
        LockError::Io(error)
    }
}

/// Held for as long as this value lives.
#[derive(Debug)]
pub struct InstanceLock {
    file: File,
}

impl InstanceLock {
    pub fn acquire(run_dir: &Path) -> Result<InstanceLock, LockError> {
        files::private_dir(run_dir)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        let mut file = files::open_private(&mut options, &run_dir.join(LOCK_NAME))?;
        let mut looks = 0;
        while !lock::try_exclusive(&file)? {
            looks += 1;
            if looks == ACQUIRE_LOOKS {
                let mut text = String::new();
                let _ = file.read_to_string(&mut text);
                return Err(LockError::Held {
                    pid: text.trim().parse().ok(),
                });
            }
            std::thread::sleep(ACQUIRE_LOOK_GAP);
        }
        file.set_len(0)?;
        file.rewind()?;
        write!(file, "{}", std::process::id())?;
        Ok(InstanceLock { file })
    }

    /// Whether some process holds the lock right now, without taking it: the
    /// file is opened read-only (never created, never written) and a shared
    /// lock is tried and let go at once. What remains is a window of a few
    /// microseconds in which that shared lock keeps an exclusive request out;
    /// `acquire` looks again for 50 ms before it reports the lock as held,
    /// so only a probe stalled that long mid-call could make a starting
    /// daemon fail. When the answer cannot be determined it is "not held".
    pub fn is_held(run_dir: &Path) -> bool {
        let Ok(file) = File::open(run_dir.join(LOCK_NAME)) else {
            return false;
        };
        match lock::try_shared(&file) {
            Ok(true) => {
                lock::unlock(&file);
                false
            }
            Ok(false) => true,
            Err(_) => false,
        }
    }
}

impl Drop for InstanceLock {
    /// Closing the file would let go as well, but not at once everywhere.
    fn drop(&mut self) {
        lock::unlock(&self.file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-lock-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn probing_never_rewrites_the_lock_file_or_creates_it() {
        let dir = temp("probe");
        // Nothing there: not held, and the probe made nothing.
        assert!(!InstanceLock::is_held(&dir));
        assert!(!dir.exists());

        // A file left by a crashed holder, no one holding it: the probe
        // leaves its contents alone.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(LOCK_NAME), "424242").unwrap();
        assert!(!InstanceLock::is_held(&dir));
        assert_eq!(
            std::fs::read_to_string(dir.join(LOCK_NAME)).unwrap(),
            "424242"
        );

        // While held, the holder's pid stays what the holder wrote.
        let holder = InstanceLock::acquire(&dir).unwrap();
        let pid = std::process::id().to_string();
        for _ in 0..5 {
            assert!(InstanceLock::is_held(&dir));
            assert_eq!(std::fs::read_to_string(dir.join(LOCK_NAME)).unwrap(), pid);
        }
        drop(holder);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_daemon_starting_while_status_probes_the_lock_is_never_refused() {
        let dir = temp("startup");
        InstanceLock::acquire(&dir).map(drop).unwrap(); // the directory exists
        let probing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let prober = {
            let (dir, probing) = (dir.clone(), probing.clone());
            std::thread::spawn(move || {
                let mut probes = 0u64;
                while probing.load(std::sync::atomic::Ordering::Relaxed) {
                    InstanceLock::is_held(&dir);
                    probes += 1;
                }
                probes
            })
        };
        for round in 0..300 {
            let lock = InstanceLock::acquire(&dir)
                .unwrap_or_else(|e| panic!("start {round} refused while probed: {e}"));
            drop(lock);
        }
        probing.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(
            prober.join().unwrap() > 300,
            "the probe really ran alongside"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_holder_is_refused_with_the_first_pid_until_the_first_drops() {
        let dir = temp("second");
        let first = InstanceLock::acquire(&dir).unwrap();
        match InstanceLock::acquire(&dir) {
            Err(LockError::Held { pid }) => assert_eq!(pid, Some(std::process::id())),
            other => panic!("expected Held, got {other:?}"),
        }
        assert!(InstanceLock::is_held(&dir));
        drop(first);
        assert!(!InstanceLock::is_held(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
