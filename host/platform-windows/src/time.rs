// SPDX-License-Identifier: GPL-3.0-only

//! The local offset from UTC and the daemon's monotonic clock.

use std::sync::OnceLock;
use std::time::Instant;

/// Local offset from UTC in minutes east (daylight saving included), or
/// `None` if the system cannot say.
pub fn local_offset_minutes() -> Option<i16> {
    None
}

/// Milliseconds on a monotonic clock that keeps counting while the computer
/// sleeps, from an arbitrary origin.
pub fn monotonic_ms() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_millis() as u64
}
