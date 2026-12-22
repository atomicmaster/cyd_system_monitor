// SPDX-License-Identifier: GPL-3.0-only

//! Requests to stop from outside the process.

use std::ffi::c_int;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;

static STOP: OnceLock<&'static AtomicBool> = OnceLock::new();

extern "C" {
    fn signal(signum: c_int, handler: extern "C" fn(c_int)) -> usize;
}

extern "C" fn on_signal(_: c_int) {
    if let Some(flag) = STOP.get() {
        flag.store(true, Ordering::Relaxed);
    }
}

/// Sets `flag` when the process is asked to stop (SIGTERM or SIGINT). Only the
/// first call's flag is used.
pub fn stop_on_request(flag: &'static AtomicBool) {
    let _ = STOP.set(flag);
    // SAFETY: the handler only loads and stores atomics, which is
    // async-signal-safe.
    unsafe {
        signal(SIGTERM, on_signal);
        signal(SIGINT, on_signal);
    }
}
