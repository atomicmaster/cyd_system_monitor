// SPDX-License-Identifier: GPL-3.0-only

//! The computer's local offset from UTC, so the display can show local time,
//! and the daemon's monotonic clock.

use windows_sys::Win32::System::SystemServices::{
    TIME_ZONE_ID_DAYLIGHT, TIME_ZONE_ID_STANDARD, TIME_ZONE_ID_UNKNOWN,
};
use windows_sys::Win32::System::Time::{
    GetDynamicTimeZoneInformation, DYNAMIC_TIME_ZONE_INFORMATION,
};
use windows_sys::Win32::System::WindowsProgramming::QueryInterruptTime;

/// Local offset from UTC in minutes east (daylight saving included), or
/// `None` if the system cannot say. Called each second by the session so a
/// daylight-saving change or a timezone move reaches the display.
pub fn local_offset_minutes() -> Option<i16> {
    // SAFETY: the struct is integers, arrays and a flag, for which zero is
    // valid.
    let mut zone: DYNAMIC_TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer.
    let id = unsafe { GetDynamicTimeZoneInformation(&mut zone) };
    offset_east(id, zone.Bias, zone.StandardBias, zone.DaylightBias)
}

/// Windows defines the biases as UTC minus local time, so the sign is turned
/// round. `id` says which of the two seasonal biases applies now; a zone
/// without daylight saving (`UNKNOWN`) has only `bias`. Anything else is the
/// call failing.
fn offset_east(id: u32, bias: i32, standard_bias: i32, daylight_bias: i32) -> Option<i16> {
    let seasonal = match id {
        TIME_ZONE_ID_UNKNOWN => 0,
        TIME_ZONE_ID_STANDARD => standard_bias,
        TIME_ZONE_ID_DAYLIGHT => daylight_bias,
        _ => return None,
    };
    let minutes = bias.checked_add(seasonal)?.checked_neg()?;
    i16::try_from(minutes)
        .ok()
        .filter(|m| (-1440..=1440).contains(m))
}

/// Milliseconds on a monotonic clock that keeps counting while the computer
/// sleeps, from an arbitrary origin. Every sample age and staleness limit in
/// the daemon is measured on it, so a reading taken before a sleep is as old
/// after wake as the sleep was long. (The "unbiased" interrupt time and
/// performance counter variants leave sleep out.)
pub fn monotonic_ms() -> u64 {
    let mut time = 0u64;
    // SAFETY: a valid out pointer; the call cannot fail.
    unsafe { QueryInterruptTime(&mut time) };
    // 100 ns units.
    time / 10_000
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Time::TIME_ZONE_ID_INVALID;

    #[test]
    fn the_offset_is_east_of_utc_with_the_current_seasons_bias() {
        // Central Europe: UTC+1, and +2 in summer.
        let cet = |id| offset_east(id, -60, 0, -60);
        assert_eq!(cet(TIME_ZONE_ID_STANDARD), Some(60));
        assert_eq!(cet(TIME_ZONE_ID_DAYLIGHT), Some(120));
        assert_eq!(cet(TIME_ZONE_ID_UNKNOWN), Some(60));
        assert_eq!(cet(TIME_ZONE_ID_INVALID), None);
        // West of UTC, a half-hour zone, and a zone whose seasonal biases
        // must be ignored because it has no daylight saving.
        assert_eq!(offset_east(TIME_ZONE_ID_DAYLIGHT, 300, 0, -60), Some(-240));
        assert_eq!(offset_east(TIME_ZONE_ID_UNKNOWN, -330, -7, -60), Some(330));
        assert_eq!(offset_east(TIME_ZONE_ID_UNKNOWN, 1441, 0, 0), None);
        assert_eq!(offset_east(TIME_ZONE_ID_STANDARD, i32::MAX, 1, 0), None);
        assert_eq!(offset_east(TIME_ZONE_ID_UNKNOWN, i32::MIN, 0, 0), None);
    }

    #[test]
    fn the_monotonic_clock_runs_forward_at_real_speed() {
        let (start, instant) = (monotonic_ms(), std::time::Instant::now());
        assert!(start > 0);
        std::thread::sleep(std::time::Duration::from_millis(120));
        let (ours, theirs) = (monotonic_ms() - start, instant.elapsed().as_millis() as u64);
        // Interrupt time advances in clock ticks of up to 15.6 ms.
        assert!(ours.abs_diff(theirs) <= 40, "{ours} vs {theirs}");
        assert!(monotonic_ms() >= start + ours);
    }

    #[test]
    fn the_offset_matches_dotnet() {
        let offset = local_offset_minutes().expect("GetDynamicTimeZoneInformation");
        let output = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[int][TimeZoneInfo]::Local.GetUtcOffset([DateTime]::Now).TotalMinutes",
            ])
            .output()
            .expect("powershell");
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(text.trim().parse(), Ok(offset), "powershell said {text}");
    }
}
