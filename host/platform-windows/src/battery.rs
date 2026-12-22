// SPDX-License-Identifier: GPL-3.0-only

//! Battery charge and condition.

use metrics::battery::{ChargeProbe, PowerProfile, ProfileError, ProfileFailure};

/// The providing power source, to notice a change.
pub fn providing_power_source() -> Option<String> {
    None
}

pub fn read_charge() -> ChargeProbe {
    ChargeProbe::Failed
}

/// The battery's condition; callers run it on its own thread.
pub fn read_condition() -> Result<PowerProfile, ProfileFailure> {
    Err(ProfileFailure::Profile(ProfileError::NoPowerSection))
}
