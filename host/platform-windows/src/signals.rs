// SPDX-License-Identifier: GPL-3.0-only

//! Requests to stop from outside the process: the console's control events.
//!
//! For a closed console, a logoff and a shutdown Windows ends the process as
//! soon as the handler returns, so the handler is held while the process
//! stops by itself (it exits from `main`, taking the handler's thread along).
//! The hold is bounded, below the few seconds Windows allows before it ends
//! the process anyway. A process without a console gets no such events, and
//! Windows does not send logoff and shutdown to one that has loaded `user32`
//! (the shell's folder calls may): it is then ended without notice, which the
//! system's release of its lock and pipes makes safe.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use windows_sys::core::BOOL;
use windows_sys::Win32::System::Console::{
    SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT,
    CTRL_SHUTDOWN_EVENT,
};

/// How long the handler is held for the events that end the process.
const STOPPING: Duration = Duration::from_secs(4);

static STOP: OnceLock<&'static AtomicBool> = OnceLock::new();

/// Sets the flag for a request to stop; says how long to hold the handler, or
/// `None` for an event that is not ours.
fn on_event(event: u32) -> Option<Duration> {
    let hold = match event {
        CTRL_C_EVENT | CTRL_BREAK_EVENT => Duration::ZERO,
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => STOPPING,
        _ => return None,
    };
    STOP.get()?.store(true, Ordering::Relaxed);
    Some(hold)
}

unsafe extern "system" fn handler(event: u32) -> BOOL {
    match on_event(event) {
        Some(hold) => {
            std::thread::sleep(hold);
            1
        }
        None => 0,
    }
}

/// Sets `flag` when the process is asked to stop (Ctrl+C, Ctrl+Break, console
/// close, logoff or shutdown). Only the first call's flag is used.
pub fn stop_on_request(flag: &'static AtomicBool) {
    if STOP.set(flag).is_ok() {
        // SAFETY: the handler is a function of the right shape that lives as
        // long as the process; it runs on its own thread, not in a signal
        // context.
        unsafe { SetConsoleCtrlHandler(Some(handler), 1) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_stop_event_sets_the_first_flag() {
        static FIRST: AtomicBool = AtomicBool::new(false);
        static SECOND: AtomicBool = AtomicBool::new(false);
        stop_on_request(&FIRST);
        stop_on_request(&SECOND);
        for (event, hold) in [
            (CTRL_C_EVENT, Duration::ZERO),
            (CTRL_BREAK_EVENT, Duration::ZERO),
            (CTRL_CLOSE_EVENT, STOPPING),
            (CTRL_LOGOFF_EVENT, STOPPING),
            (CTRL_SHUTDOWN_EVENT, STOPPING),
        ] {
            FIRST.store(false, Ordering::Relaxed);
            assert_eq!(on_event(event), Some(hold));
            assert!(FIRST.load(Ordering::Relaxed), "{event}");
        }
        assert_eq!(on_event(99), None);
        assert!(!SECOND.load(Ordering::Relaxed));
    }
}
