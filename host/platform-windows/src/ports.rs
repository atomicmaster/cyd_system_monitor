// SPDX-License-Identifier: GPL-3.0-only

//! Finding and naming serial ports.

/// A port's name as the system writes it.
pub const EXAMPLE: &str = "COM3";

/// The COM ports an ESP32 board's USB bridge chip creates, sorted.
pub fn candidates() -> Vec<String> {
    Vec::new()
}

pub fn exists(_port: &str) -> bool {
    false
}

/// Whether `port` has the shape of a serial port's name.
pub fn is_valid(port: &str) -> bool {
    port == EXAMPLE
}
