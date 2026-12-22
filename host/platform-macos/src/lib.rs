// SPDX-License-Identifier: GPL-3.0-only

//! The macOS side of the `platform` crate (ADR 0029): raw metric sources, the
//! local sockets, the serial port and the per-user files and directories, on
//! public system APIs only (see `docs/macos-components.md`). Rules that are the
//! same on every system are in `platform`, not here. On any other target this
//! crate is empty. `platform-windows` offers the same modules.

#![cfg(target_os = "macos")]

pub mod agents;
pub mod battery;
mod cf;
pub mod computer;
pub mod cores;
pub mod cpu;
pub mod files;
pub mod ipc;
pub mod lock;
mod mach;
pub mod network;
pub mod paths;
pub mod ports;
pub mod ram;
pub mod random;
pub mod serial;
pub mod signals;
pub mod storage;
pub mod time;
pub mod user;
