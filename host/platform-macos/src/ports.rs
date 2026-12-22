// SPDX-License-Identifier: GPL-3.0-only

//! Finding and naming serial ports.

use std::path::Path;

/// A port's name as the system writes it.
pub const EXAMPLE: &str = "/dev/cu.usbserial-10";

/// The USB serial nodes an ESP32 board's bridge chip creates, sorted.
pub fn candidates() -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir("/dev")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            [
                "cu.usbserial",
                "cu.usbmodem",
                "cu.wchusbserial",
                "cu.SLAB_USBtoUART",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        })
        .map(|name| format!("/dev/{name}"))
        .collect();
    found.sort();
    found
}

pub fn exists(port: &str) -> bool {
    Path::new(port).exists()
}

/// Whether `port` has the shape of a serial port's name: only a device node
/// may be named as the port, never a path elsewhere.
pub fn is_valid(port: &str) -> bool {
    port.strip_prefix("/dev/").is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_device_nodes_are_port_names() {
        assert!(is_valid(EXAMPLE));
        for bad in ["/etc/passwd", "/dev/../etc/x", "/dev/", "COM3", ""] {
            assert!(!is_valid(bad), "{bad}");
        }
    }
}
