// SPDX-License-Identifier: GPL-3.0-only

//! The daemon's routine log. Policy (docs/macos-components.md): rotate after
//! seven days or 50 MiB, whichever comes first. The current file is
//! `hostd.log`; on rotation it becomes `hostd.log.1`, replacing any older
//! rotation, so at most two files (about 100 MiB in the worst case) exist. A
//! program that holds the file in place can put a rotation off; lines are then
//! dropped once the file has twice its size.
//! Only state changes are logged, never per-second metrics, radio payloads,
//! prompts or personal data.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use platform::files;

pub const MAX_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const FILE: &str = "hostd.log";
/// How long after a rotation that failed the next is tried.
const ROTATE_AGAIN: Duration = Duration::from_secs(60);

pub struct RotatingLog {
    dir: PathBuf,
    file: File,
    size: u64,
    started: SystemTime,
    max_bytes: u64,
    max_age: Duration,
    not_before: Option<Instant>,
    /// The file was renamed, but a new one could not be made yet: `file` is the
    /// renamed one.
    renamed: bool,
}

fn open_file(dir: &Path) -> io::Result<File> {
    files::open_private(&dir.join(FILE), files::Open::Append)
}

impl RotatingLog {
    pub fn open(dir: &Path) -> io::Result<Self> {
        Self::open_with(dir, MAX_BYTES, MAX_AGE)
    }

    pub fn open_with(dir: &Path, max_bytes: u64, max_age: Duration) -> io::Result<Self> {
        files::create_private_dirs(dir)?;
        let file = open_file(dir)?;
        let meta = file.metadata()?;
        let started = meta.created().or_else(|_| meta.modified())?;
        let mut log = Self {
            dir: dir.into(),
            size: meta.len(),
            file,
            started,
            max_bytes,
            max_age,
            not_before: None,
            renamed: false,
        };
        log.rotate_if_due()?;
        Ok(log)
    }

    /// Goes on in a new file, or in the renamed one until that can be made.
    fn start_file(&mut self) {
        self.renamed = true;
        let Ok(file) = open_file(&self.dir) else {
            return;
        };
        self.size = file.metadata().map_or(0, |m| m.len());
        self.file = file;
        self.started = SystemTime::now();
        self.renamed = false;
    }

    fn rotate_if_due(&mut self) -> io::Result<()> {
        if self.renamed {
            self.start_file();
            return Ok(());
        }
        let old = SystemTime::now()
            .duration_since(self.started)
            .is_ok_and(|age| age >= self.max_age);
        let waiting = self.not_before.is_some_and(|at| Instant::now() < at);
        if self.size < self.max_bytes && !old || waiting {
            return Ok(());
        }
        // On Windows a program reading the log can hold it in place. Then this
        // file goes on, rather than a line waiting or being lost.
        let previous = self.dir.join(format!("{FILE}.1"));
        if fs::rename(self.dir.join(FILE), previous).is_err() {
            self.not_before = Some(Instant::now() + ROTATE_AGAIN);
            return Ok(());
        }
        self.not_before = None;
        self.start_file();
        Ok(())
    }

    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        self.rotate_if_due()?;
        if self.size >= self.max_bytes.saturating_mul(2) {
            return Ok(());
        }
        let text = format!("{line}\n");
        self.file.write_all(text.as_bytes())?;
        self.size += text.len() as u64;
        Ok(())
    }
}

/// Where the daemon's lines go.
pub enum Logger {
    Stderr,
    File(Mutex<RotatingLog>),
    /// Discards everything (tests).
    Null,
}

impl Logger {
    pub fn line(&self, text: &str) {
        let stamped = format!("{} {text}", crate::link::utc_ms());
        match self {
            Logger::Stderr => eprintln!("{stamped}"),
            Logger::File(log) => {
                let _ = log
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .write_line(&stamped);
            }
            Logger::Null => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-log-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn rotates_at_the_size_limit_keeping_one_previous_file() {
        let dir = temp("size");
        let mut log = RotatingLog::open_with(&dir, 64, MAX_AGE).unwrap();
        for i in 0..20 {
            log.write_line(&format!("line number {i}")).unwrap();
        }
        assert!(dir.join("hostd.log.1").exists());
        assert!(fs::metadata(dir.join("hostd.log")).unwrap().len() <= 64 + 20);
        assert!(!dir.join("hostd.log.2").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotates_when_the_file_is_older_than_the_age_limit() {
        let dir = temp("age");
        {
            let mut log = RotatingLog::open_with(&dir, MAX_BYTES, MAX_AGE).unwrap();
            log.write_line("first").unwrap();
        }
        std::thread::sleep(Duration::from_millis(150));
        let mut log = RotatingLog::open_with(&dir, MAX_BYTES, Duration::from_millis(100)).unwrap();
        log.write_line("second").unwrap();
        assert!(fs::read_to_string(dir.join("hostd.log.1"))
            .unwrap()
            .contains("first"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rotated_log_starts_a_new_age() {
        let dir = temp("new-age");
        let limit = Duration::from_millis(1500);
        drop(RotatingLog::open_with(&dir, MAX_BYTES, limit).unwrap());
        std::thread::sleep(limit);
        let mut log = RotatingLog::open_with(&dir, MAX_BYTES, limit).unwrap();
        log.write_line("second").unwrap();
        drop(log);
        // The next start finds it young, and keeps it.
        RotatingLog::open_with(&dir, MAX_BYTES, limit).unwrap();
        let kept = fs::read_to_string(dir.join("hostd.log")).unwrap();
        assert!(kept.contains("second"), "rotated again: {kept:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_file_that_cannot_be_made_at_once_is_made_later() {
        let dir = temp("reopen");
        let mut log = RotatingLog::open_with(&dir, 64, MAX_AGE).unwrap();
        log.write_line(&"x".repeat(64)).unwrap();
        // The rename has worked, and something is in the new file's place.
        fs::rename(dir.join(FILE), dir.join("hostd.log.1")).unwrap();
        fs::create_dir(dir.join(FILE)).unwrap();
        log.start_file();
        log.write_line("still in the old file").unwrap();
        let old = fs::read_to_string(dir.join("hostd.log.1")).unwrap();
        assert!(old.ends_with("still in the old file\n"));
        fs::remove_dir(dir.join(FILE)).unwrap();
        log.write_line("in the new file").unwrap();
        let new = fs::read_to_string(dir.join(FILE)).unwrap();
        assert_eq!(new, "in the new file\n");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A program that shares reading and writing but not renaming, as many do.
    #[cfg(windows)]
    #[test]
    fn a_reader_that_holds_the_log_in_place_costs_no_line_and_no_wait_until_it_is_too_big() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = temp("held");
        let mut log = RotatingLog::open_with(&dir, 250, MAX_AGE).unwrap();
        log.write_line("first").unwrap();
        let reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(dir.join("hostd.log"))
            .unwrap();
        let started = Instant::now();
        for i in 0..20 {
            log.write_line(&format!("line number {i}")).unwrap();
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        let text = fs::read_to_string(dir.join("hostd.log")).unwrap();
        assert_eq!(text.lines().count(), 21);
        assert!(text.len() > 250);
        for i in 0..100 {
            log.write_line(&format!("line number {i}")).unwrap();
        }
        let size = fs::metadata(dir.join("hostd.log")).unwrap().len();
        assert!((500..550).contains(&size), "{size}");
        // Let go, it rotates once the pause is over.
        drop(reader);
        log.not_before = Some(Instant::now());
        log.write_line("last").unwrap();
        assert_eq!(fs::read_to_string(dir.join("hostd.log")).unwrap(), "last\n");
        let _ = fs::remove_dir_all(&dir);
    }
}
