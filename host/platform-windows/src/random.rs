// SPDX-License-Identifier: GPL-3.0-only

//! Random bytes from the system.

use std::io;

pub fn fill(_bytes: &mut [u8]) -> io::Result<()> {
    Err(crate::unwritten())
}
