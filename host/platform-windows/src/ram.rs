// SPDX-License-Identifier: GPL-3.0-only

//! Physical RAM from `GlobalMemoryStatusEx`, a public call that needs no
//! elevation.

use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

/// Total and available physical bytes, or `None` if the system call fails.
/// "Available" includes the standby cache, so occupied is close to Task
/// Manager's "In use" and, unlike macOS, leaves reclaimable cache out.
pub fn read_memory() -> Option<(u64, u64)> {
    // SAFETY: MEMORYSTATUSEX is plain integers, for which zero is valid.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a valid out pointer whose `dwLength` states its size.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return None;
    }
    Some((status.ullTotalPhys, status.ullAvailPhys))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_real_source_reports_plausible_memory() {
        let (total, available) = super::read_memory().expect("GlobalMemoryStatusEx");
        eprintln!("real memory: total {total}, available {available}");
        assert!(total >= 1 << 30, "total {total}");
        assert!(available > 0 && available <= total, "{available} {total}");
    }
}
