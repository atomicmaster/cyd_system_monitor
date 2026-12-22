// SPDX-License-Identifier: GPL-3.0-only

//! The Windows side of the `platform` crate (ADR 0029): the same modules and
//! functions as `platform-macos`, on documented Windows APIs through
//! `windows-sys`. Rules that are the same on every system are in `platform`,
//! not here. On any other target this crate is empty.

#![cfg(windows)]

pub mod agents;
pub mod background;
pub mod battery;
pub mod computer;
pub mod cores;
pub mod cpu;
pub mod files;
pub mod ipc;
pub mod lock;
pub mod network;
pub mod paths;
pub mod ports;
pub mod power;
pub mod ram;
pub mod random;
pub mod serial;
pub mod signals;
pub mod storage;
pub mod time;
pub mod user;
