// SPDX-License-Identifier: GPL-3.0-only

//! Where the Host keeps its per-user files, from the Known Folders (never from
//! environment variables). Nothing here creates anything, and the environment
//! overrides are not here but in `hostcore::paths`.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows_sys::core::GUID;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_Profile, SHGetKnownFolderPath, KF_FLAG_DONT_VERIFY,
};

/// What the per-user paths point below when the user's folders cannot be
/// found: a place nothing can be created in, because no Windows file name may
/// hold `<` or `>`. (A path below the `NUL` device will not do: making a
/// directory there reports success.)
pub const UNUSABLE: &str = r"C:\<no-user-profile>";

/// A string the shell allocated, freed on drop.
struct TaskString(*mut u16);

impl Drop for TaskString {
    fn drop(&mut self) {
        // SAFETY: the pointer is from SHGetKnownFolderPath (or null) and is
        // freed only here.
        unsafe { CoTaskMemFree(self.0.cast()) };
    }
}

fn known_folder(id: &GUID) -> io::Result<PathBuf> {
    let mut path = TaskString(std::ptr::null_mut());
    // SAFETY: a folder id, no token, and a valid out pointer.
    let result = unsafe {
        SHGetKnownFolderPath(
            id,
            KF_FLAG_DONT_VERIFY as u32,
            std::ptr::null_mut(),
            &mut path.0,
        )
    };
    if result < 0 || path.0.is_null() {
        return Err(no_home());
    }
    // SAFETY: on success the string is NUL-terminated.
    let length = (0..)
        .take_while(|&i| unsafe { *path.0.add(i) } != 0)
        .count();
    // SAFETY: `length` units were just read.
    let units = unsafe { std::slice::from_raw_parts(path.0, length) };
    let folder = PathBuf::from(OsString::from_wide(units));
    match folder.is_absolute() {
        true => Ok(folder),
        false => Err(no_home()),
    }
}

/// The user's home directory: the profile folder.
pub fn home() -> io::Result<PathBuf> {
    known_folder(&FOLDERID_Profile)
}

/// Why the per-user directories cannot be found, and what to do.
pub fn no_home() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "Windows did not say where this user's folders are; set CYD_RUN_DIR, CYD_LOG_DIR \
         and CYD_HOME explicitly",
    )
}

/// `%LOCALAPPDATA%\CYD System Monitor`, whose `run` holds the lock.
pub fn data_dir() -> io::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_LocalAppData)?.join("CYD System Monitor"))
}

/// `logs` in the data directory.
pub fn log_dir() -> io::Result<PathBuf> {
    Ok(data_dir()?.join("logs"))
}

/// `pairing` in the data directory: the pairing identity.
pub fn state_dir() -> io::Result<PathBuf> {
    Ok(data_dir()?.join("pairing"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_folders_are_absolute_and_under_the_profile_and_local_app_data() {
        let data = data_dir().unwrap();
        assert!(home().unwrap().is_absolute());
        assert!(data.ends_with("CYD System Monitor"));
        assert_eq!(log_dir().unwrap(), data.join("logs"));
        assert_eq!(state_dir().unwrap(), data.join("pairing"));
    }

    #[test]
    fn nothing_can_be_created_below_the_unusable_path_and_it_is_recognised() {
        let run = Path::new(UNUSABLE).join("run");
        assert!(std::fs::create_dir_all(&run).is_err());
        assert!(crate::files::create_private_dirs(&run).is_err());
        assert!(crate::files::private_dir(Path::new(UNUSABLE)).is_err());
        assert!(std::fs::write(&run, "x").is_err());
        assert!(!run.exists());
        assert!(run.starts_with(UNUSABLE));
        assert!(!std::env::temp_dir().starts_with(UNUSABLE));
    }
}
