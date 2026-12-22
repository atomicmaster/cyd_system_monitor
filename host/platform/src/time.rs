// SPDX-License-Identifier: GPL-3.0-only

//! Local time offset and the daemon's monotonic clock.

pub use crate::os::time::{local_offset_minutes, monotonic_ms};

/// A shareable monotonic clock in milliseconds (the daemon's `Clock`, or a
/// test's): the one every sample age is measured on.
pub type NowMs = std::sync::Arc<dyn Fn() -> u64 + Send + Sync>;
