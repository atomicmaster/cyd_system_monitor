// SPDX-License-Identifier: GPL-3.0-only

//! CPU load counters.

use metrics::CpuTicks;

/// Cumulative CPU ticks, or `None` if the system call fails.
pub fn read_ticks() -> Option<CpuTicks> {
    None
}
