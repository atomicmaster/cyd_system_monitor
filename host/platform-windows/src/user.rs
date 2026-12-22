// SPDX-License-Identifier: GPL-3.0-only

//! Who a process or a file belongs to: a security identifier (SID), in its
//! string form. The token and SID helpers the files and pipes need live here
//! as well.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{LocalFree, HANDLE};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenGroups, TokenUser, PSID, SID_AND_ATTRIBUTES, TOKEN_GROUPS,
    TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// The local system account.
pub(crate) const SYSTEM: &str = "S-1-5-18";
/// The built-in Administrators group.
pub(crate) const ADMINISTRATORS: &str = "S-1-5-32-544";

/// A user, by SID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserId(String);

impl UserId {
    /// The user this process runs as (its token's user).
    pub fn current() -> UserId {
        static CURRENT: OnceLock<String> = OnceLock::new();
        UserId(
            CURRENT
                .get_or_init(|| {
                    // A process can always read its own token. Should that
                    // fail, the empty SID matches nobody and no descriptor can
                    // be built from it: everything is refused.
                    own_token().and_then(|t| token_user(&t)).unwrap_or_default()
                })
                .clone(),
        )
    }

    pub(crate) fn from_sid(sid: String) -> UserId {
        UserId(sid)
    }

    pub(crate) fn sid(&self) -> &str {
        &self.0
    }

    /// The numeric uid, on systems that have one.
    pub fn uid(&self) -> Option<u32> {
        None
    }

    /// Some other user, for tests of what a stranger is refused.
    pub fn stranger() -> UserId {
        // A well-formed account SID of no real domain.
        let other = "S-1-5-21-1-2-3-1001";
        match UserId::current().0 == other {
            false => UserId(other.into()),
            true => UserId("S-1-5-21-1-2-3-1002".into()),
        }
    }
}

/// Memory the system allocated with `LocalAlloc`, freed on drop.
pub(crate) struct Local(pub(crate) *mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a call that says to use LocalFree,
            // and is freed only here.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// Takes ownership of a handle a call returned; null is the call's failure.
pub(crate) fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    match handle.is_null() {
        true => Err(io::Error::last_os_error()),
        // SAFETY: a handle just returned to us, owned by nobody else.
        false => Ok(unsafe { OwnedHandle::from_raw_handle(handle) }),
    }
}

pub(crate) fn raw(handle: &OwnedHandle) -> HANDLE {
    handle.as_raw_handle()
}

/// The string form of a SID that the system gave us.
pub(crate) fn sid_string(sid: PSID) -> Option<String> {
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` points at a SID inside a buffer the caller keeps alive,
    // and `text` is a valid out pointer.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return None;
    }
    let _text = Local(text.cast());
    // SAFETY: the call returns a NUL-terminated string, alive until `_text`
    // is dropped.
    let length = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
    // SAFETY: `length` units were just read.
    String::from_utf16(unsafe { std::slice::from_raw_parts(text, length) }).ok()
}

fn own_token() -> Option<OwnedHandle> {
    // SAFETY: the pseudo handle of this process needs no closing.
    process_token(unsafe { GetCurrentProcess() })
}

fn process_token(process: HANDLE) -> Option<OwnedHandle> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: a process handle and a valid out pointer.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    owned(token).ok()
}

/// The user of the process `pid`, if this process may look.
pub(crate) fn process_user(pid: u32) -> Option<String> {
    // SAFETY: no pointers.
    let process = owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) }).ok()?;
    handle_user(&process)
}

/// The user of an open process.
pub(crate) fn handle_user(process: &OwnedHandle) -> Option<String> {
    token_user(&process_token(raw(process))?)
}

/// One `GetTokenInformation` answer, in a buffer aligned for its structures.
fn token_info(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
    let mut length = 0;
    // SAFETY: a null buffer of length 0 asks for the size.
    unsafe { GetTokenInformation(raw(token), class, std::ptr::null_mut(), 0, &mut length) };
    let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
    // SAFETY: the buffer holds at least `length` bytes.
    let ok = unsafe {
        GetTokenInformation(
            raw(token),
            class,
            buffer.as_mut_ptr().cast(),
            length,
            &mut length,
        )
    };
    (ok != 0 && !buffer.is_empty()).then_some(buffer)
}

pub(crate) fn token_user(token: &OwnedHandle) -> Option<String> {
    let info = token_info(token, TokenUser)?;
    // SAFETY: the buffer holds a TOKEN_USER whose SID points into it.
    sid_string(unsafe { (*info.as_ptr().cast::<TOKEN_USER>()).User.Sid })
}

/// Whether this process's token lists the group `sid` at all. An unelevated
/// administrator holds Administrators as a deny-only group, which
/// `CheckTokenMembership` would not count.
pub(crate) fn holds_group(sid: &str) -> bool {
    let Some(info) = own_token().and_then(|t| token_info(&t, TokenGroups)) else {
        return false;
    };
    let groups = info.as_ptr().cast::<TOKEN_GROUPS>();
    // SAFETY: the buffer holds a TOKEN_GROUPS followed by GroupCount entries,
    // whose SIDs point into it.
    let groups: &[SID_AND_ATTRIBUTES] = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*groups).Groups).cast(),
            (*groups).GroupCount as usize,
        )
    };
    groups
        .iter()
        .any(|group| sid_string(group.Sid).as_deref() == Some(sid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_current_user_is_a_sid_and_this_process_runs_as_it() {
        let me = UserId::current();
        assert!(me.sid().starts_with("S-1-"), "{me:?}");
        assert_eq!(process_user(std::process::id()), Some(me.sid().into()));
        assert_ne!(UserId::stranger(), me);
        assert_eq!(me.uid(), None);
    }
}
