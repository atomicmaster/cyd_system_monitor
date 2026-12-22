// SPDX-License-Identifier: GPL-3.0-only

//! The Mach host port, shared by the CPU and RAM collectors.
//!
//! `mach_host_self()` adds a send-right reference to the port on every call,
//! and nothing here would release them, so a once-a-second sampler calling it
//! each time leaks a reference per sample. The port name never changes, so it
//! is fetched once per process.

use std::os::raw::c_uint;
use std::sync::OnceLock;

extern "C" {
    fn mach_host_self() -> c_uint;
}

/// The host port, fetched on first use.
pub fn host() -> c_uint {
    static HOST: OnceLock<c_uint> = OnceLock::new();
    // SAFETY: `mach_host_self` has no preconditions.
    *HOST.get_or_init(|| unsafe { mach_host_self() })
}

#[cfg(test)]
mod tests {
    use std::os::raw::{c_int, c_uint};

    extern "C" {
        fn mach_task_self() -> c_uint;
        fn mach_port_get_refs(
            task: c_uint,
            name: c_uint,
            right: c_uint,
            refs: *mut c_uint,
        ) -> c_int;
    }

    const MACH_PORT_RIGHT_SEND: c_uint = 0;

    fn send_refs(port: c_uint) -> c_uint {
        let mut refs = 0;
        // SAFETY: `refs` is a valid out pointer.
        let status =
            unsafe { mach_port_get_refs(mach_task_self(), port, MACH_PORT_RIGHT_SEND, &mut refs) };
        assert_eq!(status, 0, "mach_port_get_refs");
        refs
    }

    #[test]
    fn sampling_does_not_add_a_send_right_reference_each_time() {
        // The first calls may create the one cached reference.
        crate::cpu::read_ticks().expect("host_statistics");
        crate::ram::read_memory().expect("host_statistics64");
        let before = send_refs(super::host());
        for _ in 0..25 {
            crate::cpu::read_ticks().expect("host_statistics");
            crate::ram::read_memory().expect("host_statistics64");
        }
        assert_eq!(send_refs(super::host()), before);
    }
}
