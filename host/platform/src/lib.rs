// SPDX-License-Identifier: GPL-3.0-only

//! The Host's one view of the operating system (ADR 0029). The collectors,
//! their caches, the socket servers and every other rule that is the same
//! everywhere live here; the raw sources live in one crate per system
//! (`platform-macos`, `platform-windows`), which offer the same modules and
//! functions. The target chooses the crate; nothing above this one names it.

#[cfg(target_os = "macos")]
use platform_macos as os;
#[cfg(windows)]
use platform_windows as os;

#[cfg(not(any(target_os = "macos", windows)))]
compile_error!("the Host supports macOS and Windows; see docs/adr/0029");

pub mod agents;
pub mod battery;
pub mod cores;
pub mod cpu;
pub mod ipc;
pub mod network;
pub mod ram;
pub mod storage;
pub mod time;
pub mod wifi_context_server;

#[cfg(windows)]
pub use os::background;
pub use os::{computer, files, lock, paths, ports, random, serial, signals, user};
