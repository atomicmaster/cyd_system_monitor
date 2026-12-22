// SPDX-License-Identifier: GPL-3.0-only

//! What this computer calls itself.

use windows_sys::Win32::System::SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW};

/// The DNS host name, or empty when the system gives none.
pub fn hostname() -> String {
    // A DNS label is at most 63 characters.
    let mut name = [0u16; 256];
    let mut length = name.len() as u32;
    // SAFETY: `length` holds the buffer's size in UTF-16 units, and the call
    // sets it to the number written, without the terminating NUL.
    let ok = unsafe { GetComputerNameExW(ComputerNameDnsHostname, name.as_mut_ptr(), &mut length) };
    match ok {
        0 => String::new(),
        _ => String::from_utf16_lossy(name.get(..length as usize).unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn this_computer_has_a_name() {
        assert!(!super::hostname().is_empty());
    }
}
