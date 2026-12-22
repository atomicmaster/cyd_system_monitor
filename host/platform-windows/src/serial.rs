// SPDX-License-Identifier: GPL-3.0-only

//! Raw 115200-8N1 serial port.

use std::io;
use std::time::Duration;

pub struct SerialPort;

impl SerialPort {
    pub fn open(_port: &str) -> io::Result<SerialPort> {
        Err(crate::unwritten())
    }

    /// Reads up to `buf.len()` bytes, waiting at most `timeout`. Returns 0 on
    /// timeout; an unplugged device surfaces as an error.
    pub fn read_timeout(&mut self, _buf: &mut [u8], _timeout: Duration) -> io::Result<usize> {
        Err(crate::unwritten())
    }

    pub fn write_all(&mut self, _bytes: &[u8]) -> io::Result<()> {
        Err(crate::unwritten())
    }
}
