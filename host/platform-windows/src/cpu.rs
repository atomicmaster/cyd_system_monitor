// SPDX-License-Identifier: GPL-3.0-only

//! CPU load from `GetSystemTimes`, which sums the idle, kernel and user time
//! of the processors. No elevation is needed.

use metrics::CpuTicks;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Threading::GetSystemTimes;

/// Cumulative CPU time in 100 ns units, or `None` if the system call fails.
pub fn read_ticks() -> Option<CpuTicks> {
    const ZERO: FILETIME = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut idle, mut kernel, mut user) = (ZERO, ZERO, ZERO);
    // SAFETY: three valid out pointers to FILETIMEs.
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    ticks(units(idle), units(kernel), units(user))
}

fn units(time: FILETIME) -> u64 {
    u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
}

/// Windows counts idle time as part of kernel time, so system time is what is
/// left of kernel time without it. Idle above kernel is a broken read.
fn ticks(idle: u64, kernel: u64, user: u64) -> Option<CpuTicks> {
    Some(CpuTicks {
        user,
        system: kernel.checked_sub(idle)?,
        idle,
        nice: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_is_taken_out_of_kernel_time() {
        let t = ticks(70, 90, 10).unwrap();
        assert_eq!((t.user, t.system, t.idle, t.nice), (10, 20, 70, 0));
        assert!(ticks(91, 90, 10).is_none());
        let high = FILETIME {
            dwLowDateTime: 2,
            dwHighDateTime: 1,
        };
        assert_eq!(units(high), (1 << 32) + 2);
    }

    #[test]
    fn the_system_reports_ticks_that_advance() {
        let a = read_ticks().expect("GetSystemTimes");
        std::thread::sleep(std::time::Duration::from_millis(100));
        let b = read_ticks().expect("GetSystemTimes");
        let total = |t: &CpuTicks| t.user + t.system + t.idle;
        assert!(total(&b) > total(&a));
        assert!(b.user >= a.user && b.idle >= a.idle);
    }
}
