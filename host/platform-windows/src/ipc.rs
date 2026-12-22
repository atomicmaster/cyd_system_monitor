// SPDX-License-Identifier: GPL-3.0-only

//! The daemon's local sockets: named pipes that only the current user can
//! reach.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::user::UserId;

/// A listening socket that only the current user can reach. Dropping it
/// removes the socket.
pub struct Listener {
    path: PathBuf,
}

impl Listener {
    /// Listens as `name` for the run directory `dir`; a name a live daemon
    /// answers on is `AddrInUse`.
    pub fn bind(_dir: &Path, _name: &str) -> io::Result<Listener> {
        Err(crate::unwritten())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The next waiting connection, or `WouldBlock` when there is none.
    pub fn accept(&self) -> io::Result<Stream> {
        Err(crate::unwritten())
    }
}

/// One end of a local connection.
pub struct Stream {
    _pipe: std::fs::File,
}

impl Stream {
    /// Connects to `name` of `dir` as it is, with no check of who serves it.
    pub fn connect(_dir: &Path, _name: &str) -> io::Result<Stream> {
        Err(crate::unwritten())
    }

    /// Connects to `user`'s own daemon and nobody else. Anything else is
    /// `PermissionDenied`; no daemon is `NotFound` or `ConnectionRefused`.
    pub fn connect_trusted(_dir: &Path, _name: &str, _user: &UserId) -> io::Result<Stream> {
        Err(crate::unwritten())
    }

    /// The user the process at the other end runs as, if that can be told.
    pub fn peer(&self) -> Option<UserId> {
        None
    }

    /// How long one read and one write may wait; after that they fail with
    /// `WouldBlock` or `TimedOut`.
    pub fn set_timeouts(&self, _read: Duration, _write: Duration) -> io::Result<()> {
        Err(crate::unwritten())
    }
}

impl Read for Stream {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(crate::unwritten())
    }
}

impl Write for Stream {
    fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
        Err(crate::unwritten())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
