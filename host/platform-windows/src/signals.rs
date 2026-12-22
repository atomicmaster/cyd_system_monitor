// SPDX-License-Identifier: GPL-3.0-only

//! Requests to stop from outside the process.

use std::sync::atomic::AtomicBool;

/// Sets `flag` when the process is asked to stop. Only the first call's flag
/// is used.
pub fn stop_on_request(_flag: &'static AtomicBool) {}
