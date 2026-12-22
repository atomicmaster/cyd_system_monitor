// SPDX-License-Identifier: GPL-3.0-only

//! Physical RAM: `hw.memsize` and the Mach `free_count` pages, both public
//! sources, no root.

use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_uint, c_void};

const HOST_VM_INFO64: c_int = 4;
// sizeof(vm_statistics64_data_t) / sizeof(integer_t) on macOS.
const HOST_VM_INFO64_COUNT: c_uint = 38;

extern "C" {
    fn host_page_size(host: c_uint, size: *mut usize) -> c_int;
    fn host_statistics64(
        host: c_uint,
        flavor: c_int,
        info: *mut c_int,
        count: *mut c_uint,
    ) -> c_int;
    fn sysctlbyname(
        name: *const c_char,
        old: *mut c_void,
        old_len: *mut usize,
        new: *mut c_void,
        new_len: usize,
    ) -> c_int;
}

fn total_bytes() -> Option<u64> {
    let name = CString::new("hw.memsize").ok()?;
    let mut value: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: `value` is an 8-byte buffer and `len` says so.
    let status = unsafe {
        sysctlbyname(
            name.as_ptr(),
            (&mut value as *mut u64).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (status == 0 && len == 8).then_some(value)
}

/// Total physical bytes and free bytes, or `None` if a kernel call fails.
/// "Free" is the kernel's free-page count, so reclaimable caches count as
/// occupied.
pub fn read_memory() -> Option<(u64, u64)> {
    let mut page_size = 0usize;
    // SAFETY: `page_size` is a valid out pointer.
    if unsafe { host_page_size(crate::mach::host(), &mut page_size) } != 0 || page_size == 0 {
        return None;
    }
    // The struct is 38 32-bit words; only the first, `free_count`
    // (natural_t pages), is read.
    let mut info = [0 as c_int; HOST_VM_INFO64_COUNT as usize];
    let mut count = HOST_VM_INFO64_COUNT;
    // SAFETY: `info` has room for `count` integers, what the flavor writes.
    let status = unsafe {
        host_statistics64(
            crate::mach::host(),
            HOST_VM_INFO64,
            info.as_mut_ptr(),
            &mut count,
        )
    };
    if status != 0 || count != HOST_VM_INFO64_COUNT {
        return None;
    }
    let free_pages = u64::from(info[0] as u32);
    Some((total_bytes()?, free_pages * page_size as u64))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_real_source_reports_plausible_memory() {
        let (total, free) = super::read_memory().expect("host_statistics64 and hw.memsize");
        assert!(total >= 1 << 30, "total {total}");
        assert!(free <= total, "free {free} total {total}");
        assert_eq!(total % 4096, 0);
    }
}
