// SPDX-License-Identifier: GPL-3.0-only

//! What this computer calls itself.

use std::ffi::{c_char, c_int};

extern "C" {
    fn gethostname(name: *mut c_char, namelen: usize) -> c_int;
}

/// The local host name (with its `.local` suffix, if it has one), or empty
/// when the system gives none.
pub fn hostname() -> String {
    // macOS names are at most 255 bytes.
    let mut name = [0u8; 256];
    // SAFETY: the buffer is valid for the length passed.
    if unsafe { gethostname(name.as_mut_ptr().cast(), name.len()) } != 0 {
        return String::new();
    }
    let length = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    String::from_utf8_lossy(&name[..length]).into_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn this_computer_has_a_name() {
        assert!(!super::hostname().is_empty());
    }
}
