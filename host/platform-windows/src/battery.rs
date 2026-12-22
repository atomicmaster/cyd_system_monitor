// SPDX-License-Identifier: GPL-3.0-only

//! Battery charge from `GetSystemPowerStatus`, a public call that reads the
//! system's own summary of its batteries without elevation. It reports no
//! battery health, and no time to full while charging.

use metrics::battery::{charge_reading, ChargeProbe, PowerProfile, ProfileError, ProfileFailure};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

pub use crate::power::{PowerSource, POWER_SUPPORTED};

// `SYSTEM_POWER_STATUS` values from the Win32 documentation.
const AC_OFFLINE: u8 = 0;
const AC_ONLINE: u8 = 1;
const FLAG_CHARGING: u8 = 8;
const FLAG_NO_BATTERY: u8 = 128;
const FLAG_UNKNOWN: u8 = 255;
const LIFE_TIME_UNKNOWN: u32 = u32::MAX;

fn power_status() -> Option<SYSTEM_POWER_STATUS> {
    // SAFETY: the struct is plain integers, for which zero is valid.
    let mut status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer.
    (unsafe { GetSystemPowerStatus(&mut status) } != 0).then_some(status)
}

/// The providing power source, to notice a change.
pub fn providing_power_source() -> Option<String> {
    source_name(&power_status()?).map(str::to_owned)
}

pub fn read_charge() -> ChargeProbe {
    power_status().map_or(ChargeProbe::Failed, |status| charge_probe(&status))
}

/// The battery's condition; callers run it on its own thread. Windows has no
/// documented summary of battery health, so a battery's condition is
/// unsupported; a computer without one has none to report.
pub fn read_condition() -> Result<PowerProfile, ProfileFailure> {
    condition(power_status().map_or(ChargeProbe::Failed, |status| charge_probe(&status)))
}

/// The names macOS uses, so both systems read alike.
fn source_name(status: &SYSTEM_POWER_STATUS) -> Option<&'static str> {
    match status.ACLineStatus {
        AC_ONLINE => Some("AC Power"),
        AC_OFFLINE => Some("Battery Power"),
        _ => None,
    }
}

fn charge_probe(status: &SYSTEM_POWER_STATUS) -> ChargeProbe {
    // "Unknown" has every bit set, the "no battery" bit among them.
    if status.BatteryFlag == FLAG_UNKNOWN {
        return ChargeProbe::Failed;
    }
    if status.BatteryFlag & FLAG_NO_BATTERY != 0 {
        return ChargeProbe::NoBattery;
    }
    let on_ac = match status.ACLineStatus {
        AC_ONLINE => Some(true),
        AC_OFFLINE => Some(false),
        _ => None,
    };
    let seconds_to_empty =
        (status.BatteryLifeTime != LIFE_TIME_UNKNOWN).then(|| i64::from(status.BatteryLifeTime));
    // An unknown percentage (255) is above the maximum, so it gives no reading.
    // Windows has no "charged" flag; `charge_reading` takes a full battery on
    // AC as charged.
    charge_reading(
        i64::from(status.BatteryLifePercent),
        100,
        Some(status.BatteryFlag & FLAG_CHARGING != 0),
        None,
        on_ac,
        seconds_to_empty.map(|s| s / 60),
        None,
    )
    .map_or(ChargeProbe::Failed, ChargeProbe::Battery)
}

/// Only a definite "no battery" is absent; anything else is a source that
/// cannot say how healthy the battery is.
fn condition(charge: ChargeProbe) -> Result<PowerProfile, ProfileFailure> {
    match charge {
        ChargeProbe::NoBattery => Ok(PowerProfile::NoBattery),
        _ => Err(ProfileFailure::Profile(ProfileError::NoPowerSection)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metrics::battery::{BatteryChargeReading, BatteryState};

    fn status(ac: u8, flag: u8, percent: u8, seconds: u32) -> SYSTEM_POWER_STATUS {
        SYSTEM_POWER_STATUS {
            ACLineStatus: ac,
            BatteryFlag: flag,
            BatteryLifePercent: percent,
            SystemStatusFlag: 0,
            BatteryLifeTime: seconds,
            BatteryFullLifeTime: LIFE_TIME_UNKNOWN,
        }
    }

    fn reading(per_mille: u16, state: BatteryState, minutes: Option<u16>) -> ChargeProbe {
        ChargeProbe::Battery(BatteryChargeReading {
            per_mille,
            state,
            time_remaining_min: minutes,
        })
    }

    #[test]
    fn every_battery_state_is_mapped() {
        use BatteryState::*;
        let unknown = LIFE_TIME_UNKNOWN;
        for (input, expected) in [
            // Discharging, with and without an estimate.
            (status(0, 1, 87, 5_430), reading(870, Discharging, Some(90))),
            (status(0, 2, 20, unknown), reading(200, Discharging, None)),
            (status(0, 4, 0, 59), reading(0, Discharging, Some(0))),
            (
                status(0, 0, 50, unknown - 1),
                reading(500, Discharging, None),
            ),
            // Charging never reports a time, whatever the life time says.
            (status(1, 8, 40, 600), reading(400, Charging, None)),
            (status(1, 9, 100, unknown), reading(1000, Charging, None)),
            (status(1, 1, 100, unknown), reading(1000, Charged, None)),
            (status(1, 1, 80, unknown), reading(800, AcNotCharging, None)),
            (status(255, 1, 80, 600), reading(800, Unknown, None)),
            // No battery, however the other fields read.
            (status(1, 128, 255, unknown), ChargeProbe::NoBattery),
            (status(255, 128, 0, unknown), ChargeProbe::NoBattery),
            // Unknown or impossible values are a failed read, never a zero.
            (status(1, 255, 80, unknown), ChargeProbe::Failed),
            (status(0, 1, 255, unknown), ChargeProbe::Failed),
            (status(0, 1, 101, unknown), ChargeProbe::Failed),
        ] {
            assert_eq!(
                charge_probe(&input),
                expected,
                "ac {} flag {} percent {} seconds {}",
                input.ACLineStatus,
                input.BatteryFlag,
                input.BatteryLifePercent,
                input.BatteryLifeTime
            );
        }
    }

    #[test]
    fn the_power_source_uses_the_macos_names() {
        assert_eq!(source_name(&status(1, 1, 50, 0)), Some("AC Power"));
        assert_eq!(source_name(&status(0, 1, 50, 0)), Some("Battery Power"));
        assert_eq!(source_name(&status(255, 1, 50, 0)), None);
    }

    #[test]
    fn condition_is_absent_without_a_battery_and_unsupported_with_one() {
        let unsupported = Err(ProfileFailure::Profile(ProfileError::NoPowerSection));
        assert_eq!(
            condition(ChargeProbe::NoBattery),
            Ok(PowerProfile::NoBattery)
        );
        assert_eq!(
            condition(reading(500, BatteryState::Discharging, None)),
            unsupported
        );
        assert_eq!(condition(ChargeProbe::Failed), unsupported);
    }

    #[test]
    fn the_real_sources_answer_without_panicking() {
        // What this machine reports, for a person to read with --nocapture.
        assert!(power_status().is_some(), "GetSystemPowerStatus answered");
        eprintln!("real charge probe: {:?}", read_charge());
        eprintln!("real power source: {:?}", providing_power_source());
        eprintln!("real profile: {:?}", read_condition());
    }
}
