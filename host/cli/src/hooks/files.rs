// SPDX-License-Identifier: GPL-3.0-only

//! The thin IO under the hook adapters: read one listed config file (bounded),
//! back it up, and replace it atomically. Paths are always under the `home`
//! the caller passes, so tests use a fake home and never the real one.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use platform::files::{create_private_dirs, replace_while, Access};

use super::adapters::Edit;
use super::json::MAX_BYTES;

/// The file's text, or `None` when there is no such file. A file that is too
/// large or not UTF-8 is an error ("config unreadable"), never truncated.
pub fn read_config(path: &Path) -> Result<Option<String>, String> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if bytes.len() > MAX_BYTES {
        return Err(format!(
            "{} is larger than {MAX_BYTES} bytes",
            path.display()
        ));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| format!("{} is not UTF-8", path.display()))
}

/// How a config's text is spelled beyond its content, so an edit does not
/// change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextForm {
    /// A UTF-8 byte order mark.
    pub bom: bool,
    crlf: bool,
    final_newline: bool,
}

impl Default for TextForm {
    fn default() -> Self {
        TextForm {
            bom: false,
            crlf: false,
            final_newline: true,
        }
    }
}

const BOM: char = '\u{feff}';

impl TextForm {
    pub fn of(text: &str) -> TextForm {
        TextForm {
            bom: text.starts_with(BOM),
            crlf: text.contains("\r\n"),
            final_newline: text.ends_with('\n'),
        }
    }

    /// `text` as the adapters edit it: no mark, and LF where it had CRLF.
    pub fn body(&self, text: &str) -> String {
        let text = match self.bom {
            true => text.strip_prefix(BOM).unwrap_or(text),
            false => text,
        };
        match self.crlf {
            true => text.replace("\r\n", "\n"),
            false => text.to_string(),
        }
    }

    /// An edit of the body, spelled like the file it came from.
    pub fn apply(&self, edit: Edit) -> Edit {
        let Edit::Write(mut text) = edit else {
            return edit;
        };
        if !self.final_newline && text.ends_with('\n') {
            text.pop();
        }
        if self.crlf {
            text = text.replace('\n', "\r\n");
        }
        if self.bom {
            text.insert(0, BOM);
        }
        Edit::Write(text)
    }
}

/// `YYYYMMDDHHMMSS` in UTC for seconds since the Unix epoch.
pub fn timestamp(unix_seconds: u64) -> String {
    let days = (unix_seconds / 86_400) as i64;
    let rest = unix_seconds % 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}{:02}{:02}{:02}",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

/// What `apply` did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub backup: Option<PathBuf>,
}

fn io_note(path: &Path, what: &str, e: io::Error) -> String {
    format!("cannot {what} {}: {e}", path.display())
}

/// Checks that `path` still holds exactly what the caller read (`expected`,
/// `None` for no file), so an edit made meanwhile by the agent or the user is
/// never overwritten.
fn unchanged_since_read(path: &Path, expected: Option<&str>) -> Result<(), String> {
    match read_config(path) {
        Ok(now) if now.as_deref() == expected => Ok(()),
        _ => Err(format!(
            "{} changed while it was being edited; nothing was written, run the command again",
            path.display()
        )),
    }
}

/// Backs up, then writes or deletes, `path`. `expected` is the text the edit
/// was computed from (`None`: there was no file); if the file differs from it
/// just before the change, nothing is written. Parent directories below
/// `config_dir` are created private; `config_dir` itself must already exist
/// (an agent that is not installed never gets a directory).
///
/// A config kept as a symlink (a dotfiles repository) is edited in place: the
/// link stays and its target gets the new text. Deleting never deletes the
/// target, because that file belongs to the dotfiles repository, not to us:
/// only the link is removed (the target is untouched and backed up). A link
/// that leads nowhere is refused, since there is no file to edit or to back up.
pub fn apply(
    path: &Path,
    edit: &Edit,
    config_dir: &Path,
    stamp: &str,
    expected: Option<&str>,
) -> Result<Applied, String> {
    if *edit == Edit::Unchanged {
        return Ok(Applied::default());
    }
    let link = path;
    let is_link = fs::symlink_metadata(link).is_ok_and(|m| m.file_type().is_symlink());
    let path = if is_link {
        fs::canonicalize(link).map_err(|e| {
            let to = fs::read_link(link).map_or_else(|_| "?".into(), |t| t.display().to_string());
            format!(
                "{} is a symbolic link to {to}, which cannot be resolved ({e}); \
                 fix or remove the link and run the command again",
                link.display()
            )
        })?
    } else {
        path.to_path_buf()
    };
    unchanged_since_read(&path, expected)?;
    let existing = fs::metadata(&path).ok();
    let backup = match &existing {
        Some(_) => Some(backup(&path, stamp)?),
        None => None,
    };
    match edit {
        Edit::Unchanged => {}
        Edit::Delete => {
            unchanged_since_read(&path, expected)?;
            match fs::remove_file(if is_link { link } else { &path }) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(io_note(&path, "delete", e)),
            }
        }
        Edit::Write(text) => {
            // What could not be read again could not be removed either.
            if text.len() > MAX_BYTES {
                return Err(format!(
                    "{} would become larger than {MAX_BYTES} bytes; nothing was written",
                    path.display()
                ));
            }
            let dir = path.parent().ok_or("config file has no directory")?;
            if !dir.is_dir() {
                if !config_dir.is_dir() {
                    return Err(format!("{} does not exist", config_dir.display()));
                }
                create_private_dirs(dir).map_err(|e| io_note(dir, "create", e))?;
            }
            let access = existing.as_ref().map_or(Access::DEFAULT, Access::of);
            write_atomic(&path, text, access, expected)?;
        }
    }
    Ok(Applied { backup })
}

fn backup(path: &Path, stamp: &str) -> Result<PathBuf, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    for attempt in 0..100 {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!("-{attempt}")
        };
        let target = path.with_file_name(format!("{name}.bak-cyd-{stamp}{suffix}"));
        let mut source = fs::File::open(path).map_err(|e| io_note(path, "back up", e))?;
        let access = source
            .metadata()
            .map_or(Access::DEFAULT, |m| Access::of(&m));
        match access
            .on_create(OpenOptions::new().write(true).create_new(true))
            .open(&target)
        {
            Ok(mut out) => {
                io::copy(&mut source, &mut out)
                    .and_then(|_| out.sync_all())
                    .map_err(|e| {
                        let _ = fs::remove_file(&target);
                        io_note(&target, "write", e)
                    })?;
                return Ok(target);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_note(&target, "write", e)),
        }
    }
    Err(format!("too many backups of {}", path.display()))
}

/// A new temp file next to `path`, with a name no one else has: `create_new`
/// never opens (or follows a link at) an existing name.
fn create_temp(path: &Path, access: Access) -> io::Result<(PathBuf, fs::File)> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut last = None;
    for _ in 0..100 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_file_name(format!(".{name}.cyd-tmp-{}-{n}", std::process::id()));
        match access
            .on_create(OpenOptions::new().write(true).create_new(true))
            .open(&temp)
        {
            Ok(file) => return Ok((temp, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no free temporary name")))
}

/// Temp file in the same directory, then rename over the target, unless the
/// target no longer holds what was read.
fn write_atomic(
    path: &Path,
    text: &str,
    access: Access,
    expected: Option<&str>,
) -> Result<(), String> {
    let (temp, mut file) = create_temp(path, access).map_err(|e| io_note(path, "write", e))?;
    let written = (|| -> Result<(), String> {
        let io = |e| io_note(path, "write", e);
        file.write_all(text.as_bytes()).map_err(io)?;
        // The umask may have trimmed the mode; set it exactly.
        access.set(&file).map_err(io)?;
        file.sync_all().map_err(io)?;
        drop(file);
        unchanged_since_read(path, expected)?;
        // Asked again before each try: an editor that held the file may have
        // saved it. A file that cannot be read now cannot be replaced either.
        let mut changed = None;
        let replaced = replace_while(&temp, path, || {
            if read_config(path).is_ok_and(|now| now.as_deref() != expected) {
                changed = unchanged_since_read(path, expected).err();
                return Err(io::Error::other("changed"));
            }
            Ok(())
        });
        match (replaced, changed) {
            (Err(_), Some(why)) => Err(why),
            (result, _) => result.map_err(io),
        }
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut all: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        all.sort();
        all
    }

    #[test]
    fn an_edit_is_spelled_like_the_file_it_came_from() {
        for original in [
            "{\n}\n",
            "{\r\n}\r\n",
            "\u{feff}{\r\n}",
            "\u{feff}{\n}\n",
            "{}",
        ] {
            let form = TextForm::of(original);
            let body = form.body(original);
            assert!(!body.contains(['\r', BOM]), "{body:?}");
            assert_eq!(form.apply(Edit::Write(body + "\n")), {
                let same = match original.ends_with('\n') {
                    true => format!("{original}{}", if form.crlf { "\r\n" } else { "\n" }),
                    false => original.to_string(),
                };
                Edit::Write(same)
            });
        }
        assert_eq!(
            TextForm::default().apply(Edit::Write("a\n".into())),
            Edit::Write("a\n".into())
        );
    }

    #[test]
    fn timestamps_are_utc_civil_time() {
        assert_eq!(timestamp(0), "19700101000000");
        assert_eq!(timestamp(951_782_400), "20000229000000");
        assert_eq!(timestamp(1_782_864_000 + 3_661), "20260701010101");
        assert_eq!(timestamp(4_102_444_799), "20991231235959");
    }

    #[test]
    fn reading_is_bounded_and_strict() {
        let dir = scratch("read");
        let file = dir.join("c.json");
        assert_eq!(read_config(&file), Ok(None));
        fs::write(&file, "{}").unwrap();
        assert_eq!(read_config(&file), Ok(Some("{}".to_string())));
        fs::write(&file, vec![b' '; MAX_BYTES + 1]).unwrap();
        assert!(read_config(&file).unwrap_err().contains("larger"));
        fs::write(&file, [0xff, 0xfe]).unwrap();
        assert!(read_config(&file).unwrap_err().contains("UTF-8"));
        assert!(read_config(&dir).is_err(), "a directory is not a config");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_write_backs_up_keeps_the_mode_and_leaves_no_temp_file() {
        let dir = scratch("write");
        let file = dir.join("settings.json");
        fs::write(&file, "old").unwrap();
        #[cfg(unix)]
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let applied = apply(
            &file,
            &Edit::Write("new".into()),
            &dir,
            "20260101000000",
            Some("old"),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
        #[cfg(unix)]
        assert_eq!(mode(&file), 0o600);
        let backup = applied.backup.unwrap();
        assert_eq!(
            backup.file_name().unwrap(),
            "settings.json.bak-cyd-20260101000000"
        );
        assert_eq!(fs::read_to_string(&backup).unwrap(), "old");
        assert_eq!(
            names(&dir),
            ["settings.json", "settings.json.bak-cyd-20260101000000"]
        );
        // The same second again does not overwrite the first backup.
        fs::write(&file, "older").unwrap();
        let second = apply(
            &file,
            &Edit::Write("newer".into()),
            &dir,
            "20260101000000",
            Some("older"),
        )
        .unwrap();
        assert_eq!(
            second.backup.unwrap().file_name().unwrap(),
            "settings.json.bak-cyd-20260101000000-1"
        );
        assert_eq!(fs::read_to_string(&backup).unwrap(), "old");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_file_needs_no_backup_and_unchanged_does_nothing() {
        let dir = scratch("new");
        let file = dir.join("hooks.json");
        assert_eq!(
            apply(&file, &Edit::Unchanged, &dir, "s", None),
            Ok(Applied::default())
        );
        assert!(!file.exists());
        let applied = apply(&file, &Edit::Write("x".into()), &dir, "s", None).unwrap();
        assert_eq!(applied.backup, None);
        #[cfg(unix)]
        assert_eq!(mode(&file), 0o644);
        assert_eq!(names(&dir), ["hooks.json"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_backs_up_first() {
        let dir = scratch("delete");
        let file = dir.join("p.js");
        fs::write(&file, "js").unwrap();
        let applied = apply(&file, &Edit::Delete, &dir, "20260101000000", Some("js")).unwrap();
        assert!(!file.exists());
        assert_eq!(fs::read_to_string(applied.backup.unwrap()).unwrap(), "js");
        assert_eq!(
            apply(&file, &Edit::Delete, &dir, "s", None),
            Ok(Applied::default())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parent_directories_are_created_private_only_below_an_existing_config_dir() {
        let home = scratch("parents");
        let config = home.join(".grok");
        let file = config.join("hooks/cyd-system-monitor.json");
        // No ~/.grok: nothing is created.
        let error = apply(&file, &Edit::Write("x".into()), &config, "s", None).unwrap_err();
        assert!(error.contains("does not exist"), "{error}");
        assert!(!config.exists());
        fs::create_dir(&config).unwrap();
        apply(&file, &Edit::Write("x".into()), &config, "s", None).unwrap();
        #[cfg(unix)]
        assert_eq!(mode(&config.join("hooks")), 0o700);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_config_that_changed_since_it_was_read_is_refused() {
        let dir = scratch("changed");
        let file = dir.join("settings.json");
        fs::write(&file, "as read").unwrap();
        fs::write(&file, "edited by the agent meanwhile").unwrap();
        let error = apply(
            &file,
            &Edit::Write("new".into()),
            &dir,
            "s",
            Some("as read"),
        )
        .unwrap_err();
        assert!(error.contains("changed"), "{error}");
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "edited by the agent meanwhile"
        );
        let error = apply(&file, &Edit::Delete, &dir, "s", Some("as read")).unwrap_err();
        assert!(error.contains("changed"), "{error}");
        assert!(file.exists());
        // A file that appeared after we saw none is also a change.
        let error = apply(&file, &Edit::Write("new".into()), &dir, "s", None).unwrap_err();
        assert!(error.contains("changed"), "{error}");
        // Nothing is left behind but the backups.
        assert!(
            names(&dir).iter().all(|n| !n.contains("cyd-tmp")),
            "{:?}",
            names(&dir)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_planted_link_at_the_old_temp_name_is_never_written_through() {
        let dir = scratch("tempname");
        let file = dir.join("settings.json");
        fs::write(&file, "old").unwrap();
        let victim = dir.join("victim");
        fs::write(&victim, "keep me").unwrap();
        let planted = dir.join(format!(".settings.json.cyd-tmp-{}", std::process::id()));
        std::os::unix::fs::symlink(&victim, &planted).unwrap();
        apply(&file, &Edit::Write("new".into()), &dir, "s", Some("old")).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn special_mode_bits_are_never_copied_to_the_new_file_or_the_backup() {
        let dir = scratch("modes");
        let file = dir.join("settings.json");
        fs::write(&file, "old").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o4640)).unwrap();
        let applied = apply(&file, &Edit::Write("new".into()), &dir, "s", Some("old")).unwrap();
        assert_eq!(mode(&file), 0o640);
        assert_eq!(mode(&applied.backup.unwrap()), 0o640);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn deleting_a_symlinked_config_removes_the_link_never_its_target() {
        let dir = scratch("linkdelete");
        let real = dir.join("dotfiles/p.js");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, "js").unwrap();
        let link = dir.join("p.js");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let applied = apply(&link, &Edit::Delete, &dir, "s", Some("js")).unwrap();
        assert_eq!(fs::read_to_string(&real).unwrap(), "js");
        assert!(fs::symlink_metadata(&link).is_err(), "the link is gone");
        assert_eq!(fs::read_to_string(applied.backup.unwrap()).unwrap(), "js");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_is_refused_with_a_clear_message_and_left_alone() {
        let dir = scratch("dangling");
        let link = dir.join("settings.json");
        std::os::unix::fs::symlink(dir.join("missing/real.json"), &link).unwrap();
        for edit in [Edit::Write("new".into()), Edit::Delete] {
            let error = apply(&link, &edit, &dir, "s", None).unwrap_err();
            assert!(error.contains("symbolic link"), "{error}");
            assert!(error.contains("missing/real.json"), "{error}");
        }
        assert!(fs::symlink_metadata(&link).is_ok());
        assert!(!dir.join("missing").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_config_is_edited_through_the_link() {
        let dir = scratch("link");
        let real = dir.join("dotfiles/settings.json");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, "old").unwrap();
        let link = dir.join("settings.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        apply(&link, &Edit::Write("new".into()), &dir, "s", Some("old")).unwrap();
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "new");
        let _ = fs::remove_dir_all(&dir);
    }
}
