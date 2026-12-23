// SPDX-License-Identifier: GPL-3.0-only

//! Files and directories only the current user can reach. A directory made
//! here has a protected DACL for the user, SYSTEM and Administrators that its
//! files inherit, so files need nothing of their own.

use std::fs::{self, File, FileTimes, Metadata, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::FileTimesExt;
use std::os::windows::io::OwnedHandle;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SHARING_VIOLATION, ERROR_SUCCESS,
    GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT, SE_OBJECT_TYPE,
};
use windows_sys::Win32::Security::{
    GetAce, GetSecurityDescriptorDacl, GetSecurityDescriptorSacl, ACCESS_ALLOWED_ACE, ACE_HEADER,
    ACL, DACL_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION, OBJECT_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, SYSTEM_MANDATORY_LABEL_ACE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, CreateFileW, GetFileInformationByHandle, ReOpenFile,
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_WRITE_DATA, OPEN_ALWAYS, OPEN_EXISTING, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::SystemServices::{
    ACCESS_ALLOWED_ACE_TYPE, ACCESS_ALLOWED_CALLBACK_ACE_TYPE, ACCESS_DENIED_ACE_TYPE,
    ACCESS_DENIED_CALLBACK_ACE_TYPE, ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE,
    ACCESS_DENIED_OBJECT_ACE_TYPE, SECURITY_MANDATORY_MEDIUM_RID, SYSTEM_MANDATORY_LABEL_ACE_TYPE,
    SYSTEM_MANDATORY_LABEL_NO_READ_UP, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
};

use crate::user::{holds_group, owned, raw, sid_string, Local, UserId, ADMINISTRATORS, SYSTEM};

/// CREATOR OWNER and OWNER RIGHTS: they stand for the owner.
const OWNER_STAND_INS: [&str; 2] = ["S-1-3-0", "S-1-3-4"];
/// How long `replace` keeps trying, and how long it waits between tries.
const REPLACE_FOR: Duration = Duration::from_secs(3);
const REPLACE_STEP: Duration = Duration::from_millis(20);
/// Others may use a file of ours while it is open, as std lets them.
const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

/// A security descriptor built from its text form (SDDL).
pub(crate) struct Descriptor(Local);

impl Descriptor {
    pub(crate) fn new(sddl: &str) -> io::Result<Descriptor> {
        let sddl: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: a NUL-terminated string and a valid out pointer.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        match ok {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(Descriptor(Local(descriptor))),
        }
    }

    /// For a call that creates an object; valid while `self` lives.
    pub(crate) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0 .0,
            bInheritHandle: 0,
        }
    }

    /// The label, as the SACL that holds it alone.
    fn label(&self) -> io::Result<*mut ACL> {
        let (mut present, mut defaulted) = (0, 0);
        let mut label: *mut ACL = std::ptr::null_mut();
        // SAFETY: a valid descriptor and valid out pointers.
        let ok = unsafe {
            GetSecurityDescriptorSacl(self.0 .0, &mut present, &mut label, &mut defaulted)
        };
        match ok != 0 && present != 0 {
            true => Ok(label),
            false => Err(io::Error::last_os_error()),
        }
    }

    fn dacl(&self) -> io::Result<*mut ACL> {
        let (mut present, mut defaulted) = (0, 0);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        // SAFETY: a valid descriptor and valid out pointers.
        let ok = unsafe {
            GetSecurityDescriptorDacl(self.0 .0, &mut present, &mut dacl, &mut defaulted)
        };
        match ok != 0 && present != 0 {
            true => Ok(dacl),
            false => Err(io::Error::last_os_error()),
        }
    }
}

/// The descriptor of a directory of ours: owned by the user (also when an
/// elevated process makes it), inheritance from above cut, and handed down to
/// everything inside. The label keeps the user's own sandboxed (low integrity)
/// processes from reading too, which Windows would otherwise let them.
fn directory_descriptor() -> io::Result<Descriptor> {
    let user = UserId::current();
    let user = user.sid();
    Descriptor::new(&format!(
        "O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)S:(ML;OICI;NWNR;;;ME)"
    ))
}

/// The same for a single file.
fn file_descriptor() -> io::Result<Descriptor> {
    let user = UserId::current();
    let user = user.sid();
    Descriptor::new(&format!(
        "O:{user}D:P(A;;FA;;;{user})(A;;FA;;;SY)(A;;FA;;;BA)S:(ML;;NWNR;;;ME)"
    ))
}

/// `path` as the system calls want it, in the long form when it needs it (std
/// does the same for its own calls).
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let text: Vec<u16> = path.as_os_str().encode_wide().collect();
    if text.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a path with a NUL in it",
        ));
    }
    const SEPARATOR: u16 = b'\\' as u16;
    // What counts is the length from the root, also for a short relative path.
    let full: Vec<u16> = std::path::absolute(path)?
        .as_os_str()
        .encode_wide()
        .collect();
    let (prefix, rest) = match full.as_slice() {
        short if short.len() < 240 => ("", short),
        // Already in the long form, or a device.
        [SEPARATOR, SEPARATOR, 0x3f | 0x2e, SEPARATOR, ..] => ("", full.as_slice()),
        [SEPARATOR, SEPARATOR, share @ ..] => (r"\\?\UNC\", share),
        drive => (r"\\?\", drive),
    };
    Ok(prefix
        .encode_utf16()
        .chain(rest.iter().copied())
        .chain([0])
        .collect())
}

/// Opens the file or directory itself, never what a link points at.
fn open_object(path: &Path, access: u32) -> io::Result<OwnedHandle> {
    let path = wide(path)?;
    // SAFETY: a NUL-terminated path and no other pointers.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            access,
            SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    match handle == INVALID_HANDLE_VALUE {
        true => Err(io::Error::last_os_error()),
        false => owned(handle),
    }
}

/// Who owns an object, and whether its DACL lets anyone else in.
pub(crate) struct Security {
    pub(crate) owner: String,
    /// The SIDs the DACL allows anything, or `None` for an entry (or a missing
    /// DACL) that cannot be vouched for.
    allowed: Option<Vec<String>>,
    /// The integrity level of its label, if it has one, and what the label
    /// refuses to processes below that level.
    integrity: Option<(u32, u32)>,
}

impl Security {
    pub(crate) fn of(object: &OwnedHandle, kind: SE_OBJECT_TYPE) -> io::Result<Security> {
        let mut owner: PSID = std::ptr::null_mut();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut label: *mut ACL = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: a handle with READ_CONTROL and valid out pointers.
        let status = unsafe {
            GetSecurityInfo(
                raw(object),
                kind,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                &mut dacl,
                &mut label,
                &mut descriptor,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        // `owner`, `dacl` and `label` point into the descriptor.
        let _descriptor = Local(descriptor);
        Ok(Security {
            owner: sid_string(owner).ok_or_else(io::Error::last_os_error)?,
            allowed: allowed(dacl),
            integrity: integrity(label),
        })
    }

    /// Whether it is labelled as made by an ordinary process or a stronger
    /// one. A sandboxed process cannot give an object this label.
    pub(crate) fn at_least_medium(&self) -> bool {
        self.integrity
            .is_some_and(|(level, _)| level >= SECURITY_MANDATORY_MEDIUM_RID as u32)
    }

    /// Whether the user's own sandboxed processes can neither read nor write
    /// it. Without a label of its own, Windows lets them read.
    fn shut_to_sandboxes(&self) -> bool {
        const BOTH: u32 = SYSTEM_MANDATORY_LABEL_NO_READ_UP | SYSTEM_MANDATORY_LABEL_NO_WRITE_UP;
        self.at_least_medium()
            && self
                .integrity
                .is_some_and(|(_, refused)| refused & BOTH == BOTH)
    }

    /// Who the DACL lets in, if that can be vouched for.
    #[cfg(test)]
    pub(crate) fn allowed(&self) -> Option<&[String]> {
        self.allowed.as_deref()
    }

    /// Whether only `user`, SYSTEM and Administrators are let in. The owner can
    /// always let itself in, so who that is needs `owned_by`.
    pub(crate) fn private_to(&self, user: &str) -> bool {
        self.allowed.as_ref().is_some_and(|allowed| {
            allowed.iter().all(|sid| {
                [user, SYSTEM, ADMINISTRATORS].contains(&sid.as_str())
                    || OWNER_STAND_INS.contains(&sid.as_str())
            })
        })
    }

    /// Whether `user` owns it. What an elevated process creates is owned by
    /// Administrators; for the current user that counts when the token holds
    /// that group, even deny-only (an administrator not elevated now). Another
    /// administrator could have made it, but could reach it anyway.
    pub(crate) fn owned_by(&self, user: &UserId) -> bool {
        self.owner == user.sid()
            || (self.owner == ADMINISTRATORS
                && *user == UserId::current()
                && holds_group(ADMINISTRATORS))
    }
}

fn allowed(dacl: *const ACL) -> Option<Vec<String>> {
    // No DACL at all lets everyone do everything.
    if dacl.is_null() {
        return None;
    }
    // SAFETY: a DACL inside a descriptor the caller keeps alive.
    let count = unsafe { (*dacl).AceCount };
    let mut sids = Vec::new();
    for index in 0..u32::from(count) {
        let mut ace = std::ptr::null_mut();
        // SAFETY: as above, with a valid out pointer.
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
            return None;
        }
        // SAFETY: every ACE starts with a header.
        let kind = u32::from(unsafe { (*ace.cast::<ACE_HEADER>()).AceType });
        match kind {
            ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_ACE_TYPE => {
                // SAFETY: both kinds have this layout, the SID starting at
                // `SidStart`.
                let sid =
                    unsafe { std::ptr::addr_of!((*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart) };
                sids.push(sid_string(sid as PSID)?);
            }
            ACCESS_DENIED_ACE_TYPE
            | ACCESS_DENIED_OBJECT_ACE_TYPE
            | ACCESS_DENIED_CALLBACK_ACE_TYPE
            | ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE => {}
            _ => return None,
        }
    }
    Some(sids)
}

/// The integrity level and the policy in a label (a SACL read for its label
/// alone).
fn integrity(label: *const ACL) -> Option<(u32, u32)> {
    if label.is_null() {
        return None;
    }
    let mut ace = std::ptr::null_mut();
    // SAFETY: an ACL inside a descriptor the caller keeps alive, and a valid
    // out pointer; it fails when there is no entry.
    if unsafe { GetAce(label, 0, &mut ace) } == 0 {
        return None;
    }
    // SAFETY: every ACE starts with a header.
    let kind = u32::from(unsafe { (*ace.cast::<ACE_HEADER>()).AceType });
    if kind != SYSTEM_MANDATORY_LABEL_ACE_TYPE {
        return None;
    }
    // SAFETY: this kind has this layout, the SID starting at `SidStart`.
    let (sid, policy) = unsafe {
        let ace = ace.cast::<SYSTEM_MANDATORY_LABEL_ACE>();
        (std::ptr::addr_of!((*ace).SidStart), (*ace).Mask)
    };
    // S-1-16-<level>
    let level = sid_string(sid as PSID)?
        .strip_prefix("S-1-16-")?
        .parse()
        .ok()?;
    Some((level, policy))
}

/// Attributes of what a handle is open on.
fn attributes(object: &OwnedHandle) -> io::Result<u32> {
    // SAFETY: plain data, filled in by the call below.
    let mut information: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: an open handle and a valid out pointer.
    match unsafe { GetFileInformationByHandle(raw(object), &mut information) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(information.dwFileAttributes),
    }
}

/// Whether `object` is a directory and not a junction or symlink to one.
fn is_real_directory(object: &OwnedHandle) -> io::Result<bool> {
    let flags = FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT;
    Ok(attributes(object)? & flags == FILE_ATTRIBUTE_DIRECTORY)
}

/// The security of the real directory at `path`, `None` when it is something
/// else.
pub(crate) fn directory_security(path: &Path) -> io::Result<Option<Security>> {
    let object = open_object(path, GENERIC_READ)?;
    match is_real_directory(&object)? {
        true => Security::of(&object, SE_FILE_OBJECT).map(Some),
        false => Ok(None),
    }
}

fn create_directory(dir: &Path, descriptor: &Descriptor) -> io::Result<()> {
    let path = wide(dir)?;
    let attributes = descriptor.attributes();
    // SAFETY: a NUL-terminated path and attributes that live across the call.
    if unsafe { CreateDirectoryW(path.as_ptr(), &attributes) } != 0 {
        return Ok(());
    }
    match io::Error::last_os_error() {
        e if e.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) && dir.is_dir() => Ok(()),
        e => Err(e),
    }
}

fn create_missing(dir: &Path, descriptor: &Descriptor) -> io::Result<()> {
    if dir.as_os_str().is_empty() || dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = dir.parent() {
        create_missing(parent, descriptor)?;
    }
    create_directory(dir, descriptor)
}

/// Creates `dir` and any missing parents for the current user alone (and the
/// system). Directories that exist are left as they are.
pub fn create_private_dirs(dir: &Path) -> io::Result<()> {
    create_missing(dir, &directory_descriptor()?)
}

/// Creates `dir`, or tightens it, so it is a real directory of the current
/// user that no other user can enter, and so is each entry in it: Windows lets
/// a user open a file they have access to by its full path, whatever its
/// directory says. An entry of another user's is an error, because its owner
/// could change it at any time. What is in a subdirectory is not looked at.
pub fn private_dir(dir: &Path) -> io::Result<()> {
    // A link at `dir` itself is not followed: it is refused below.
    if fs::symlink_metadata(dir).is_err() {
        create_private_dirs(dir)?;
    }
    let user = UserId::current();
    let directory = directory_descriptor()?;
    secure(dir, GENERIC_READ, |object, security| {
        if !is_real_directory(object)? {
            return Err(io::Error::other(format!(
                "{} is not a directory",
                dir.display()
            )));
        }
        match security.owned_by(&user) {
            true => Ok(&directory),
            false => Err(io::Error::other(format!(
                "{} belongs to another user",
                dir.display()
            ))),
        }
    })?;
    let file = file_descriptor()?;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        match tighten_entry(&path, &user, &directory, &file) {
            // It went while we looked.
            Err(_) if fs::symlink_metadata(&path).is_err() => {}
            other => other?,
        }
    }
    Ok(())
}

/// One entry of [`private_dir`]. These rights are granted also while somebody
/// holds the file open and shares nothing.
fn tighten_entry(
    path: &Path,
    user: &UserId,
    directory: &Descriptor,
    file: &Descriptor,
) -> io::Result<()> {
    secure(
        path,
        READ_CONTROL | FILE_READ_ATTRIBUTES,
        |object, security| {
            if !security.owned_by(user) && security.owner != SYSTEM {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{} belongs to another user; remove it", path.display()),
                ));
            }
            let is_directory = attributes(object)? & FILE_ATTRIBUTE_DIRECTORY != 0;
            Ok(if is_directory { directory } else { file })
        },
    )
}

/// Gives what is at `path` the DACL and label it lacks of the descriptor that
/// `accept` chooses for it, if `accept` takes it at all. One handle serves the
/// checks and the change, so they are about one object.
fn secure<'a>(
    path: &Path,
    look: u32,
    accept: impl Fn(&OwnedHandle, &Security) -> io::Result<&'a Descriptor>,
) -> io::Result<()> {
    // Its present DACL may not give the right to change the label; ours does,
    // to a handle opened after it is set.
    for last in [false, true] {
        // Without the right to change it, it can still pass as it is.
        let object = open_object(path, look | WRITE_DAC | WRITE_OWNER)
            .or_else(|_| open_object(path, look | WRITE_DAC))
            .or_else(|_| open_object(path, look))?;
        let security = Security::of(&object, SE_FILE_OBJECT)?;
        let descriptor = accept(&object, &security)?;
        if !security.private_to(UserId::current().sid()) {
            set_dacl(&object, descriptor)?;
        }
        if security.shut_to_sandboxes() {
            break;
        }
        match set_label(&object, descriptor) {
            Err(e) if !last && e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {}
            other => return other,
        }
    }
    Ok(())
}

fn set_dacl(object: &OwnedHandle, descriptor: &Descriptor) -> io::Result<()> {
    set_security(
        object,
        DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
        descriptor.dacl()?,
    )
}

fn set_label(object: &OwnedHandle, descriptor: &Descriptor) -> io::Result<()> {
    set_security(object, LABEL_SECURITY_INFORMATION, descriptor.label()?)
}

/// Another handle to the very file `file` is open on.
fn reopen(file: &OwnedHandle, access: u32) -> io::Result<OwnedHandle> {
    // SAFETY: an open file and no pointers.
    let again = unsafe { ReOpenFile(raw(file), READ_CONTROL | access, SHARE_ALL, 0) };
    match again == INVALID_HANDLE_VALUE {
        true => Err(io::Error::last_os_error()),
        false => owned(again),
    }
}

/// Sets one list of `object`: its DACL or, for a label, its SACL. The caller
/// keeps the descriptor `list` points into.
fn set_security(
    object: &OwnedHandle,
    what: OBJECT_SECURITY_INFORMATION,
    list: *mut ACL,
) -> io::Result<()> {
    let (dacl, label) = match what {
        LABEL_SECURITY_INFORMATION => (std::ptr::null_mut(), list),
        _ => (list, std::ptr::null_mut()),
    };
    // SAFETY: an open handle and a list that lives across the call.
    let status = unsafe {
        SetSecurityInfo(
            raw(object),
            SE_FILE_OBJECT,
            what,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            label,
        )
    };
    match status {
        ERROR_SUCCESS => Ok(()),
        status => Err(io::Error::from_raw_os_error(status as i32)),
    }
}

/// Whether `path` is the current user's and nobody else (but the system itself)
/// has access to it, nor a sandboxed process of the user.
pub fn is_private(path: &Path) -> io::Result<bool> {
    let object = open_object(path, GENERIC_READ)?;
    let security = Security::of(&object, SE_FILE_OBJECT)?;
    let user = UserId::current();
    Ok(security.owned_by(&user) && security.private_to(user.sid()) && security.shut_to_sandboxes())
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

/// Opens `path`, private to the current user. A file this makes has its own
/// protected DACL from the start, whatever its directory hands down. One that
/// exists is tightened if others can reach it, and refused if it is another
/// user's or no ordinary file: in a directory others can write to, a link could
/// lead to any file of the user's. The directory is left alone.
pub fn open_private(path: &Path, how: Open) -> io::Result<File> {
    let (access, disposition) = match how {
        Open::New => (GENERIC_READ | GENERIC_WRITE, CREATE_NEW),
        // Without FILE_WRITE_DATA every write is an append.
        Open::Append => (FILE_GENERIC_WRITE & !FILE_WRITE_DATA, OPEN_ALWAYS),
        Open::ReadWrite => (GENERIC_READ | GENERIC_WRITE, OPEN_ALWAYS),
    };
    let name = wide(path)?;
    let descriptor = file_descriptor()?;
    let creation = descriptor.attributes();
    // SAFETY: a NUL-terminated path and attributes that live across the call.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            SHARE_ALL,
            &creation,
            disposition,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    // Asked at once: a success says here whether the file was there already.
    let outcome = io::Error::last_os_error();
    if handle == INVALID_HANDLE_VALUE {
        return Err(outcome);
    }
    let made = how == Open::New || outcome.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32);
    let file = owned(handle)?;
    // All about the open file itself: its name may lead elsewhere by now.
    if attributes(&file)? & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0 {
        return Err(io::Error::other(format!(
            "{} is not an ordinary file",
            path.display()
        )));
    }
    let security = Security::of(&file, SE_FILE_OBJECT)?;
    let user = UserId::current();
    if !security.owned_by(&user) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} belongs to another user", path.display()),
        ));
    }
    if !security.private_to(user.sid()) {
        set_dacl(&reopen(&file, WRITE_DAC)?, &descriptor)?;
    }
    // After the DACL, which gives the right to do this.
    if !security.shut_to_sandboxes() {
        set_label(&reopen(&file, WRITE_OWNER)?, &descriptor)?;
    }
    let file = File::from(file);
    if made {
        // Windows gives a file the creation time of one of the same name that
        // was renamed seconds ago, so a new log would look as old as the last.
        let _ = file.set_times(FileTimes::new().set_created(SystemTime::now()));
    }
    Ok(file)
}

/// Renames `from` over `to` in one step. Virus scanners and readers hold files
/// open for a moment, which Windows answers with a refusal, so it is tried for
/// a few seconds (just over one was needed in a stress test).
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    replace_while(from, to, || Ok(()))
}

/// [`replace`], asking `check` before every try; its error ends it.
pub fn replace_while(
    from: &Path,
    to: &Path,
    mut check: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let end = Instant::now() + REPLACE_FOR;
    loop {
        check()?;
        let error = match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        let held = [ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION]
            .iter()
            .any(|&code| error.raw_os_error() == Some(code as i32));
        if !held || Instant::now() >= end {
            return Err(error);
        }
        std::thread::sleep(REPLACE_STEP);
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user::at_low_integrity;
    use std::io::{Read, Write};
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::PathBuf;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
    };

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The DACL of `path` in SDDL.
    fn dacl(path: &Path) -> String {
        let path = wide(path).unwrap();
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: a NUL-terminated path and a valid out pointer.
        let status = unsafe {
            GetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(status, ERROR_SUCCESS);
        let _descriptor = Local(descriptor);
        let mut text: *mut u16 = std::ptr::null_mut();
        let mut length = 0;
        // SAFETY: a valid descriptor and valid out pointers.
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                &mut length,
            )
        };
        assert_ne!(ok, 0);
        let _text = Local(text.cast());
        // SAFETY: `length` units, the NUL included.
        let units = unsafe { std::slice::from_raw_parts(text, length as usize) };
        String::from_utf16_lossy(units)
            .trim_end_matches('\0')
            .into()
    }

    /// The SIDs (or their SDDL aliases) named by a DACL's entries.
    fn entries(sddl: &str) -> Vec<String> {
        sddl.split('(')
            .skip(1)
            .map(|ace| ace.trim_end_matches(')').rsplit(';').next().unwrap().into())
            .collect()
    }

    fn set_dacl(path: &Path, sddl: &str) {
        let status = std::process::Command::new("icacls")
            .arg(path)
            .args(["/grant", sddl])
            .output()
            .unwrap()
            .status;
        assert!(status.success());
    }

    #[test]
    fn a_new_directory_and_its_files_are_for_the_user_system_and_administrators() {
        let base = temp("new");
        let dir = base.join("a").join("b");
        create_private_dirs(&dir).unwrap();
        let me = UserId::current();
        for made in [base.join("a"), dir.clone()] {
            let sddl = dacl(&made);
            assert!(sddl.starts_with("D:P"), "protected: {sddl}");
            let entries = entries(&sddl);
            assert_eq!(entries.len(), 3, "{sddl}");
            assert!(entries.contains(&"SY".into()) && entries.contains(&"BA".into()));
            assert!(
                sddl.contains(me.sid()) || entries.contains(&"LA".into()),
                "{sddl}"
            );
            assert_eq!(sddl.matches("OICI").count(), 3, "inherited: {sddl}");
        }
        let file = dir.join("file");
        open_private(&file, Open::New).unwrap();
        assert_eq!(entries(&dacl(&file)).len(), 3);
        assert!(is_private(&file).unwrap());
        assert!(directory_security(&dir).unwrap().unwrap().owned_by(&me));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_users_sandboxed_processes_cannot_read_what_is_in_a_new_directory() {
        let base = temp("sandbox");
        let dir = base.join("run");
        create_private_dirs(&dir).unwrap();
        let file = dir.join("file");
        drop(open_private(&file, Open::New).unwrap());
        // In a directory that is not ours, too.
        let alone = base.join("alone");
        drop(open_private(&alone, Open::New).unwrap());
        fs::write(base.join("plain"), "x").unwrap();
        at_low_integrity(|| {
            File::open(base.join("plain")).expect("an ordinary file can be read");
            for private in [&file, &alone] {
                let error = File::open(private).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            }
        });
        File::open(&file).unwrap();
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn what_was_there_before_is_shut_to_sandboxed_processes_too() {
        let base = temp("relabel");
        let dir = base.join("run");
        // Made by anyone but us: no label, or a sandbox's own.
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("plain"), "x").unwrap();
        fs::write(base.join("log"), "x").unwrap();
        for low in [&dir, &dir.join("plain")] {
            let set = std::process::Command::new("icacls")
                .arg(low)
                .args(["/setintegritylevel", "L"])
                .output()
                .unwrap();
            assert!(set.status.success());
        }
        at_low_integrity(|| fs::write(dir.join("planted"), "x").unwrap());
        private_dir(&dir).unwrap();
        drop(open_private(&base.join("log"), Open::Append).unwrap());
        for path in [
            &dir,
            &dir.join("plain"),
            &dir.join("planted"),
            &base.join("log"),
        ] {
            assert!(is_private(path).unwrap(), "{}", path.display());
        }
        at_low_integrity(|| {
            assert!(File::open(dir.join("plain")).is_err());
            assert!(File::open(base.join("log")).is_err());
            assert!(OpenOptions::new()
                .write(true)
                .open(dir.join("plain"))
                .is_err());
            assert!(fs::write(dir.join("new"), "x").is_err());
        });
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_link_or_a_directory_is_not_opened_as_a_private_file() {
        let base = temp("filelink");
        fs::write(base.join("victim"), "x").unwrap();
        fs::create_dir(base.join("dir")).unwrap();
        assert!(open_private(&base.join("dir"), Open::Append).is_err());
        // Making a file link needs a right that not every account has; a
        // junction is the same kind of object.
        let link = base.join("log");
        if std::os::windows::fs::symlink_file(base.join("victim"), &link).is_err() {
            let made = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([&link, &base.join("dir")])
                .output()
                .unwrap();
            assert!(made.status.success());
        }
        assert!(open_private(&link, Open::Append).is_err());
        assert_eq!(fs::read_to_string(base.join("victim")).unwrap(), "x");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_directory_open_to_others_is_tightened() {
        let base = temp("open");
        let dir = base.join("run");
        private_dir(&dir).unwrap();
        fs::write(dir.join("file"), "x").unwrap();
        // Everyone, inherited by what is inside.
        set_dacl(&dir, "*S-1-1-0:(OI)(CI)F");
        assert!(!is_private(&dir).unwrap());
        assert!(!is_private(&dir.join("file")).unwrap());
        private_dir(&dir).unwrap();
        assert!(is_private(&dir).unwrap());
        assert!(is_private(&dir.join("file")).unwrap(), "handed down");
        assert_eq!(entries(&dacl(&dir)).len(), 3);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_entry_with_access_of_its_own_is_tightened_also_in_a_private_directory() {
        let base = temp("entries");
        let dir = base.join("run");
        private_dir(&dir).unwrap();
        let (file, inner) = (dir.join("file"), dir.join("inner"));
        fs::write(&file, "x").unwrap();
        fs::create_dir(&inner).unwrap();
        fs::write(inner.join("deep"), "x").unwrap();
        for open in [&file, &inner] {
            set_dacl(open, "*S-1-1-0:F");
            assert!(!is_private(open).unwrap());
        }
        assert!(is_private(&dir).unwrap());
        // Held by somebody who shares nothing, as a scanner may.
        let held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&file)
            .unwrap();
        private_dir(&dir).unwrap();
        drop(held);
        for closed in [&file, &inner, &inner.join("deep")] {
            assert!(is_private(closed).unwrap(), "{}", closed.display());
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), "x");
        let descriptor = file_descriptor().unwrap();
        let error = tighten_entry(&file, &UserId::stranger(), &descriptor, &descriptor);
        assert!(error.unwrap_err().to_string().contains("another user"));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_private_file_in_a_shared_directory_leaves_the_directory_alone() {
        let base = temp("shared");
        set_dacl(&base, "*S-1-1-0:(OI)(CI)F");
        let before = dacl(&base);
        let file = base.join("file");
        open_private(&file, Open::Append).unwrap();
        assert!(is_private(&file).unwrap());
        assert_eq!(entries(&dacl(&file)).len(), 3);
        assert_eq!(dacl(&base), before);
        // It stays so when renamed, and opens again.
        let moved = base.join("moved");
        replace(&file, &moved).unwrap();
        assert!(is_private(&moved).unwrap());
        open_private(&moved, Open::Append).unwrap();
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_that_exists_is_opened_as_asked_and_tightened() {
        let base = temp("existing");
        set_dacl(&base, "*S-1-1-0:(OI)(CI)F");
        let path = base.join("file");
        fs::write(&path, "one").unwrap();
        assert!(!is_private(&path).unwrap());
        let mut log = open_private(&path, Open::Append).unwrap();
        assert!(is_private(&path).unwrap());
        log.write_all(b" two").unwrap();
        drop(log);
        let mut file = open_private(&path, Open::ReadWrite).unwrap();
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        assert_eq!(text, "one two");
        let error = open_private(&path, Open::New).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_owner_let_in_by_the_dacl_is_not_taken_for_the_user() {
        let stranger = UserId::stranger().sid().to_owned();
        let me = UserId::current();
        let security = Security {
            owner: stranger.clone(),
            allowed: Some(vec![stranger, me.sid().to_owned()]),
            integrity: None,
        };
        assert!(!security.owned_by(&me));
        assert!(!security.private_to(me.sid()));
    }

    #[test]
    fn long_paths_get_the_long_form_whatever_their_kind() {
        let text = |path: &str| {
            let mut units = wide(Path::new(path)).unwrap();
            assert_eq!(units.pop(), Some(0));
            String::from_utf16(&units).unwrap()
        };
        let long = "x".repeat(240);
        assert_eq!(text(r"C:\short"), r"C:\short");
        assert_eq!(text(&format!("C:/{long}")), format!(r"\\?\C:\{long}"));
        assert_eq!(
            text(&format!("//server/share/{long}")),
            format!(r"\\?\UNC\server\share\{long}")
        );
        let done = format!(r"\\?\C:\{long}");
        assert_eq!(text(&done), done);
        assert!(text(&long).starts_with(r"\\?\"), "relative");
        assert!(wide(Path::new("a\0b")).is_err());
    }

    #[test]
    fn a_junction_a_file_and_a_strangers_claim_are_refused() {
        let base = temp("junction");
        let target = base.join("real");
        fs::create_dir_all(&target).unwrap();
        set_dacl(&target, "*S-1-1-0:(OI)(CI)F");
        let link = base.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let error = private_dir(&link).unwrap_err();
        assert!(error.to_string().contains("not a directory"), "{error}");
        assert!(!is_private(&target).unwrap(), "the target was left alone");
        assert!(directory_security(&link).unwrap().is_none());

        fs::write(base.join("file"), "x").unwrap();
        assert!(private_dir(&base.join("file")).is_err());
        let security = directory_security(&target).unwrap().unwrap();
        assert!(!security.owned_by(&UserId::stranger()));
        fs::remove_dir(&link).unwrap();
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_check_that_fails_between_tries_ends_the_replacement() {
        let base = temp("recheck");
        let (from, to) = (base.join("from"), base.join("to"));
        fs::write(&from, "new").unwrap();
        fs::write(&to, "old").unwrap();
        let _editor = OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&to)
            .unwrap();
        let mut looks = 0;
        let result = replace_while(&from, &to, || {
            looks += 1;
            match looks {
                3 => Err(io::Error::other("edited")),
                _ => Ok(()),
            }
        });
        assert_eq!(result.unwrap_err().to_string(), "edited");
        assert_eq!(fs::read_to_string(&to).unwrap(), "old");
        drop(_editor);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn replace_waits_for_a_reader_to_let_go_and_gives_up_in_the_end() {
        let base = temp("replace");
        let (from, to) = (base.join("from"), base.join("to"));
        fs::write(&from, "new").unwrap();
        fs::write(&to, "old").unwrap();
        // A reader that shares nothing, as a scanner may.
        let reader = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&to)
            .unwrap();
        let started = Instant::now();
        assert!(replace(&from, &to).is_err());
        assert!(started.elapsed() >= Duration::from_millis(900));
        assert!(started.elapsed() < Duration::from_secs(5));
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(reader);
        });
        replace(&from, &to).unwrap();
        release.join().unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "new");
        fs::remove_dir_all(&base).unwrap();
    }
}
