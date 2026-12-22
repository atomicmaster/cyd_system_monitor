// SPDX-License-Identifier: GPL-3.0-only

//! `cyd-supervisor`: what runs the daemon in the background on Windows, as
//! the LaunchAgent does on macOS. A GUI-subsystem program, so that starting it
//! at sign-in shows no console window.

#![cfg_attr(not(test), windows_subsystem = "windows")]

#[cfg(windows)]
mod run;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    run::main()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("cyd-supervisor is for Windows; on macOS use `cyd-host service`");
    std::process::ExitCode::FAILURE
}
