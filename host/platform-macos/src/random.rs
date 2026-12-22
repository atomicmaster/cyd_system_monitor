// SPDX-License-Identifier: GPL-3.0-only

//! Random bytes from the kernel.

use std::fs::File;
use std::io::{self, Read};

pub fn fill(bytes: &mut [u8]) -> io::Result<()> {
    File::open("/dev/urandom")?.read_exact(bytes)
}
