// SPDX-License-Identifier: GPL-3.0-only

//! What the daemon's two local sockets share (the WiFi context provider
//! socket, `docs/wifi-context-provider.md`, and the control socket,
//! `docs/host-control-ipc.md`): the platform's private listener and stream, a
//! bounded line reader, and a server thread that is stopped and joined on
//! drop.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

pub use crate::os::ipc::{Listener, Stream};

/// Bad lines in a row before a connection is dropped as a broken peer.
pub const MAX_CONSECUTIVE_BAD: u32 = 16;

/// A socket server's thread. Dropping it asks the thread to stop and waits for
/// it, and the listener goes with the thread.
pub struct ServerThread {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ServerThread {
    /// Binds `dir/name` ([`Listener::bind`]) and runs `serve` on a thread named
    /// `thread_name` until the stop flag it is given is set.
    pub fn spawn(
        dir: &Path,
        name: &str,
        thread_name: &str,
        serve: impl FnOnce(Listener, Arc<AtomicBool>) + Send + 'static,
    ) -> io::Result<Self> {
        let listener = Listener::bind(dir, name)?;
        let path = listener.path().to_path_buf();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            thread::Builder::new()
                .name(thread_name.into())
                .spawn(move || serve(listener, stop))?
        };
        Ok(Self {
            path,
            stop,
            thread: Some(thread),
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ServerThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What one byte did to a [`LineReader`].
#[derive(Debug, PartialEq, Eq)]
pub enum LineEvent {
    /// Nothing complete yet.
    Pending,
    /// A whole line (newline excluded; possibly empty).
    Line(Vec<u8>),
    /// The line just exceeded the bound: it is dropped, and its remaining
    /// bytes are discarded unbuffered up to its newline.
    Overflowed,
    /// The newline that ends a line that overflowed.
    OversizedEnd,
}

/// Splits a byte stream into newline-terminated lines of at most `max`
/// bytes, never buffering more than that.
#[derive(Debug)]
pub struct LineReader {
    max: usize,
    line: Vec<u8>,
    discarding: bool,
}

impl LineReader {
    pub fn new(max: usize) -> Self {
        Self {
            max,
            line: Vec::new(),
            discarding: false,
        }
    }

    pub fn push(&mut self, byte: u8) -> LineEvent {
        if byte == b'\n' {
            if self.discarding {
                self.discarding = false;
                return LineEvent::OversizedEnd;
            }
            return LineEvent::Line(std::mem::take(&mut self.line));
        }
        if self.discarding {
            return LineEvent::Pending;
        }
        if self.line.len() >= self.max {
            self.discarding = true;
            self.line.clear();
            return LineEvent::Overflowed;
        }
        self.line.push(byte);
        LineEvent::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-ipc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn accept(listener: &Listener) -> Stream {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match listener.accept() {
                Ok(stream) => return stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < end, "nobody connected");
                    thread::sleep(Duration::from_millis(1))
                }
                Err(e) => panic!("{e}"),
            }
        }
    }

    #[test]
    fn an_accepted_connection_waits_out_its_read_timeout_instead_of_spinning() {
        let dir = temp("accept");
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        let _client = Stream::connect(&dir, "t.sock").unwrap();
        let mut accepted = accept(&listener);
        let wait = Duration::from_millis(40);
        accepted.set_timeouts(wait, wait).unwrap();
        let started = Instant::now();
        let err = accepted.read(&mut [0u8; 8]).unwrap_err();
        assert!(matches!(
            err.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ));
        assert!(
            started.elapsed() >= Duration::from_millis(30),
            "returned after {:?}: still non-blocking",
            started.elapsed()
        );
        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bytes_cross_both_ways_and_a_closed_end_reads_as_the_end() {
        let dir = temp("cross");
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        assert_eq!(
            listener.accept().err().map(|e| e.kind()),
            Some(io::ErrorKind::WouldBlock)
        );
        let mut client = Stream::connect(&dir, "t.sock").unwrap();
        let mut server = accept(&listener);
        let wait = Duration::from_secs(2);
        client.set_timeouts(wait, wait).unwrap();
        server.set_timeouts(wait, wait).unwrap();
        assert_eq!(server.peer(), Some(crate::user::UserId::current()));
        let mut buf = [0u8; 4];
        client.write_all(b"ping").unwrap();
        server.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping");
        // What was sent before the close still arrives, then the end.
        server.write_all(b"pong").unwrap();
        drop(server);
        client.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"pong");
        assert_eq!(client.read(&mut buf).unwrap(), 0);
        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_listener_on_a_live_name_is_refused_until_the_first_is_gone() {
        let dir = temp("second");
        let first = Listener::bind(&dir, "t.sock").unwrap();
        let err = Listener::bind(&dir, "t.sock").err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
        drop(first);
        drop(Listener::bind(&dir, "t.sock").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn feed(reader: &mut LineReader, bytes: &[u8]) -> Vec<LineEvent> {
        bytes
            .iter()
            .map(|&b| reader.push(b))
            .filter(|e| *e != LineEvent::Pending)
            .collect()
    }

    #[test]
    fn lines_are_split_and_an_oversized_one_is_dropped_unbuffered() {
        let mut reader = LineReader::new(3);
        assert_eq!(
            feed(&mut reader, b"abc\n\nabcdef\nxy\n"),
            vec![
                LineEvent::Line(b"abc".to_vec()),
                LineEvent::Line(Vec::new()),
                LineEvent::Overflowed,
                LineEvent::OversizedEnd,
                LineEvent::Line(b"xy".to_vec()),
            ]
        );
        assert!(reader.line.capacity() <= 8);
    }
}
