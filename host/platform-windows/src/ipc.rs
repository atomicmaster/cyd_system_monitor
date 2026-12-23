// SPDX-License-Identifier: GPL-3.0-only

//! The daemon's local sockets: named pipes in byte mode that only the current
//! user can reach. The DACL names that user alone, remote clients are refused,
//! and the peer's user is checked at both ends.
//!
//! The pipe namespace is shared by every user of the computer, so a listener
//! takes a new random name each time and writes it to a file in the private
//! run directory: nobody can take the name first, and whoever can read the
//! directory finds the pipe, however they spell its path. A client still trusts
//! a pipe only after it has checked who owns it. The listener holds a lock on
//! the file, so there is one for each name. A pipe is gone when its last handle
//! closes; a name left in the file by a killed daemon leads nowhere.
//!
//! All I/O is overlapped, which is how a wait can be bounded.

use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::SE_KERNEL_OBJECT;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    GetNamedPipeServerProcessId, WaitNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use crate::files::{directory_security, open_private, private_dir, Descriptor, Open, Security};
use crate::lock;
use crate::user::{owned, process_user, raw, UserId};

/// Byte stream, and nobody from another computer.
const PIPE_MODE: u32 = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
/// The pipe's buffers. A whole reply (8 KiB at most) fits, so writing it does
/// not wait for the client to read.
const BUFFER: u32 = 16 * 1024;
/// The system's bound on a pipe name.
const MAX_PIPE_NAME: usize = 256;
/// The random part of a pipe name: 128 bits in hexadecimal.
const ID_CHARS: usize = 32;
/// How long `connect` waits while every instance is taken.
const CONNECT_WAIT: Duration = Duration::from_secs(2);

/// The file in the run directory that says which pipe is `name` now.
fn name_file(dir: &Path, name: &str) -> io::Result<PathBuf> {
    match name.contains(['\\', '/', '\0']) {
        true => Err(io::Error::other(
            "the socket name does not make a pipe name",
        )),
        false => Ok(dir.join(format!("{name}.pipe"))),
    }
}

/// A new random name for a pipe, as `name_file` holds it.
fn new_id() -> io::Result<String> {
    let mut bytes = [0; ID_CHARS / 2];
    crate::random::fill(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn pipe_path(id: &str, name: &str) -> io::Result<PathBuf> {
    let path = format!(r"\\.\pipe\cyd-system-monitor-{id}-{name}");
    match path.len() > MAX_PIPE_NAME {
        true => Err(io::Error::other(
            "the socket name does not make a pipe name",
        )),
        false => Ok(path.into()),
    }
}

/// The pipe that is `name` of the run directory `dir` now; `NotFound` when no
/// daemon has said.
fn published_path(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let mut id = Vec::new();
    File::open(name_file(dir, name)?)?
        .take(ID_CHARS as u64 + 1)
        .read_to_end(&mut id)?;
    match std::str::from_utf8(&id) {
        Ok(id) if id.len() == ID_CHARS && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
            pipe_path(id, name)
        }
        _ => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no daemon listens on {name}"),
        )),
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.to_string_lossy().encode_utf16().chain([0]).collect()
}

fn is_code(error: &io::Error, code: u32) -> bool {
    error.raw_os_error() == Some(code as i32)
}

/// One overlapped operation's state: the event it signals and the structure the
/// system writes to. It must not move or go while the operation runs, and no
/// Rust reference may claim it then: it is owned behind a raw pointer, and every
/// operation is waited for before this is reused or dropped.
struct Operation {
    overlapped: *mut OVERLAPPED,
    event: OwnedHandle,
}

// SAFETY: the pointers in OVERLAPPED are the system's own notes and our event
// handle; none is tied to a thread.
unsafe impl Send for Operation {}

impl Drop for Operation {
    fn drop(&mut self) {
        // SAFETY: from `Box::into_raw`, freed once, with nothing running.
        drop(unsafe { Box::from_raw(self.overlapped) });
    }
}

impl Operation {
    fn new() -> io::Result<Operation> {
        // SAFETY: no attributes and no name; manual reset, not signalled.
        let event = owned(unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) })?;
        Ok(Operation {
            overlapped: Box::into_raw(Box::default()),
            event,
        })
    }

    /// A clean structure for the next operation (the starting call resets the
    /// event).
    fn prepare(&mut self) -> *mut OVERLAPPED {
        // SAFETY: a live structure with no operation running on it.
        unsafe {
            *self.overlapped = OVERLAPPED {
                hEvent: raw(&self.event),
                ..Default::default()
            };
        }
        self.overlapped
    }

    /// How the operation ended, waiting for it if it has not.
    fn result(&self, pipe: &OwnedHandle) -> io::Result<u32> {
        let mut bytes = 0;
        // SAFETY: the operation was started on this handle with this structure.
        match unsafe { GetOverlappedResult(raw(pipe), self.overlapped, &mut bytes, 1) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(bytes),
        }
    }

    fn done_within(&self, wait_ms: u32) -> io::Result<bool> {
        // SAFETY: our own event handle.
        match unsafe { WaitForSingleObject(raw(&self.event), wait_ms) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// Stops the operation and waits until the system is done with its buffer
    /// and this structure. It may have finished first: then that is the answer.
    fn cancel(&self, pipe: &OwnedHandle) -> io::Result<u32> {
        // SAFETY: as in `result`; a finished operation is not found, which is
        // harmless.
        unsafe { CancelIoEx(raw(pipe), self.overlapped) };
        self.result(pipe)
    }

    /// Waits for a transfer the call has just started (`started` is its
    /// return value), at most `wait_ms`.
    fn finish(&self, pipe: &OwnedHandle, started: i32, wait_ms: u32) -> io::Result<u32> {
        if started == 0 {
            let error = io::Error::last_os_error();
            if !is_code(&error, ERROR_IO_PENDING) {
                return Err(error);
            }
        }
        match self.done_within(wait_ms) {
            Ok(true) => self.result(pipe),
            Ok(false) => match self.cancel(pipe) {
                Ok(0) | Err(_) => Err(io::ErrorKind::TimedOut.into()),
                won => won,
            },
            Err(error) => {
                let _ = self.cancel(pipe);
                Err(error)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Connect {
    /// Not listening: the last try to failed.
    Idle,
    /// In the system's hands, and `Waiting::connect` must outlive it.
    Pending,
    Done,
}

/// The instance that waits for the next client.
struct Waiting {
    pipe: OwnedHandle,
    connect: Operation,
    state: Connect,
}

impl Waiting {
    fn new(path: &[u16], security: &Descriptor, first: bool) -> io::Result<Waiting> {
        let attributes = security.attributes();
        let first = if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
        // SAFETY: a NUL-terminated name and attributes that live across the
        // call.
        let pipe = unsafe {
            CreateNamedPipeW(
                path.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | first,
                PIPE_MODE,
                PIPE_UNLIMITED_INSTANCES,
                BUFFER,
                BUFFER,
                0,
                &attributes,
            )
        };
        if pipe == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut waiting = Waiting {
            pipe: owned(pipe)?,
            connect: Operation::new()?,
            state: Connect::Idle,
        };
        waiting.listen()?;
        Ok(waiting)
    }

    /// Starts waiting for a client.
    fn listen(&mut self) -> io::Result<()> {
        let overlapped = self.connect.prepare();
        // SAFETY: a pipe opened for overlapped I/O, and a structure that stays
        // until the operation is over (`Connect::Pending`).
        if unsafe { ConnectNamedPipe(raw(&self.pipe), overlapped) } != 0 {
            self.state = Connect::Done;
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if is_code(&error, ERROR_IO_PENDING) {
            self.state = Connect::Pending;
        } else if is_code(&error, ERROR_PIPE_CONNECTED) || is_code(&error, ERROR_NO_DATA) {
            // A client got there first; with NO_DATA it has left already, which
            // the reader will find out.
            self.state = Connect::Done;
        } else {
            return Err(error);
        }
        Ok(())
    }

    /// Whether a client has connected, without waiting for one.
    fn connected(&mut self) -> io::Result<bool> {
        if self.state == Connect::Idle {
            self.listen()?;
        }
        if self.state == Connect::Done {
            return Ok(true);
        }
        if !self.connect.done_within(0)? {
            return Ok(false);
        }
        match self.connect.result(&self.pipe) {
            Err(error) if !is_code(&error, ERROR_NO_DATA) => {
                // Keep the instance (and so the name); the next look listens
                // again.
                self.state = Connect::Idle;
                // SAFETY: our own server handle.
                unsafe { DisconnectNamedPipe(raw(&self.pipe)) };
                Err(error)
            }
            _ => {
                self.state = Connect::Done;
                Ok(true)
            }
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if self.state == Connect::Pending {
            let _ = self.connect.cancel(&self.pipe);
        }
    }
}

/// A listening socket that only the current user can reach. Dropping it
/// removes the socket.
pub struct Listener {
    path: PathBuf,
    security: Descriptor,
    waiting: Mutex<Waiting>,
    /// Holds the pipe's random name, and the lock that makes this the only
    /// listener.
    published: File,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.published.set_len(0);
        lock::unlock(&self.published);
    }
}

// SAFETY: the descriptor is memory of our own that is only read, and it is not
// tied to a thread; `Waiting` is Send through its parts.
unsafe impl Send for Listener {}

impl Listener {
    /// Listens as `name` for the run directory `dir`, which is prepared; a
    /// name a live daemon listens as is `AddrInUse`.
    pub fn bind(dir: &Path, name: &str) -> io::Result<Listener> {
        let file = name_file(dir, name)?;
        private_dir(dir)?;
        let mut published = open_private(&file, Open::ReadWrite)?;
        if !lock::try_exclusive(&published)? {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("another daemon already owns the socket {name}"),
            ));
        }
        let id = new_id()?;
        let path = pipe_path(&id, name)?;
        let user = UserId::current();
        let user = user.sid();
        // The owner is named too: an elevated process would otherwise leave
        // it to Administrators, and clients check it. The label shuts out the
        // user's own sandboxed (low integrity) processes, and they cannot put
        // it on a pipe of theirs, which clients check as well.
        let security = Descriptor::new(&format!("O:{user}D:P(A;;FA;;;{user})S:(ML;;NWNRNX;;;ME)"))?;
        let waiting = Waiting::new(&wide(&path), &security, true)?;
        // Only now, so a client never reads a name that is not there yet.
        published.rewind()?;
        published.write_all(id.as_bytes())?;
        published.set_len(ID_CHARS as u64)?;
        Ok(Listener {
            path,
            security,
            waiting: Mutex::new(waiting),
            published,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The next waiting connection, or `WouldBlock` when there is none.
    pub fn accept(&self) -> io::Result<Stream> {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if !waiting.connected()? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        // The next instance exists before this one is handed out, so clients
        // never find the name gone.
        let next = Waiting::new(&wide(&self.path), &self.security, false)?;
        let mut connected = std::mem::replace(&mut *waiting, next);
        let connect = std::mem::replace(&mut connected.connect, Operation::new()?);
        // `connected` is not `Pending`, so dropping it cancels nothing.
        Stream::new(connected.pipe.try_clone()?, connect, true)
    }
}

/// One end of a local connection.
pub struct Stream {
    pipe: OwnedHandle,
    read: Operation,
    write: Operation,
    server: bool,
    read_ms: AtomicU32,
    write_ms: AtomicU32,
}

fn milliseconds(wait: Duration) -> io::Result<u32> {
    if wait.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot set a 0 duration timeout",
        ));
    }
    let ms = wait.as_nanos().div_ceil(1_000_000);
    Ok(u32::try_from(ms).unwrap_or(INFINITE).min(INFINITE - 1))
}

/// Opens the client end of `path`, waiting a little while all instances are
/// taken. The server may only identify us, never act as us.
fn open_client(path: &Path) -> io::Result<OwnedHandle> {
    let name = wide(path);
    let end = Instant::now() + CONNECT_WAIT;
    loop {
        // SAFETY: a NUL-terminated name and no other pointers.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            return owned(handle);
        }
        let error = io::Error::last_os_error();
        if !is_code(&error, ERROR_PIPE_BUSY) {
            return Err(error);
        }
        let left = end.saturating_duration_since(Instant::now()).as_millis() as u32;
        if left == 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the socket is busy",
            ));
        }
        // Whatever it answers, the next open says how things stand.
        // SAFETY: as above.
        unsafe { WaitNamedPipeW(name.as_ptr(), left) };
    }
}

fn denied(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

/// The run directory as a real one, private and `user`'s. A missing one stays
/// `NotFound`: no daemon.
fn check_directory(dir: &Path, user: &UserId) -> io::Result<()> {
    let refused = |why: &str| Err(denied(format!("{} {why}; not connecting", dir.display())));
    match directory_security(dir)? {
        None => refused("is not a real directory"),
        Some(security) if !security.owned_by(user) => refused("belongs to another user"),
        Some(security) if !security.private_to(user.sid()) => {
            refused("is accessible to other users")
        }
        Some(_) => Ok(()),
    }
}

impl Stream {
    fn new(pipe: OwnedHandle, read: Operation, server: bool) -> io::Result<Stream> {
        Ok(Stream {
            pipe,
            read,
            write: Operation::new()?,
            server,
            read_ms: AtomicU32::new(INFINITE),
            write_ms: AtomicU32::new(INFINITE),
        })
    }

    /// Connects to `name` of `dir` as it is, with no check of who serves it.
    pub fn connect(dir: &Path, name: &str) -> io::Result<Stream> {
        let pipe = open_client(&published_path(dir, name)?)?;
        Stream::new(pipe, Operation::new()?, false)
    }

    /// Connects to `user`'s own daemon and nobody else: the run directory must
    /// be private and `user`'s, and the pipe owned by `user` and labelled as no
    /// sandboxed process can. The process at the other end must be `user`'s if
    /// that can be told; if not, the pipe's owner says enough, because only an
    /// administrator can make a pipe in another user's name. Anything else is
    /// `PermissionDenied`, before a byte is sent; no daemon is `NotFound`.
    pub fn connect_trusted(dir: &Path, name: &str, user: &UserId) -> io::Result<Stream> {
        check_directory(dir, user)?;
        let stream = Stream::connect(dir, name)?;
        let security = Security::of(&stream.pipe, SE_KERNEL_OBJECT)?;
        if security.owner != user.sid() {
            return Err(denied(
                "the control socket belongs to another user; not sending".into(),
            ));
        }
        if !security.at_least_medium() {
            return Err(denied(
                "the control socket is not the daemon's; not sending".into(),
            ));
        }
        match stream.process_owner() {
            Some(peer) if peer != *user => Err(denied(
                "the control socket is served by another user's process; not sending".into(),
            )),
            _ => Ok(stream),
        }
    }

    /// The user at the other end. An elevated process of the user can refuse to
    /// say whose it is; the server then goes by the pipe's DACL, which lets
    /// nobody else connect.
    pub fn peer(&self) -> Option<UserId> {
        self.process_owner()
            .or_else(|| self.server.then(UserId::current))
    }

    /// The user the process at the other end runs as, if that can be told. The
    /// pid can be another process's by now, so this only adds to what the
    /// pipe's DACL and label already refuse.
    fn process_owner(&self) -> Option<UserId> {
        let mut pid = 0;
        // SAFETY: our own handle and a valid out pointer.
        let known = unsafe {
            match self.server {
                true => GetNamedPipeClientProcessId(raw(&self.pipe), &mut pid),
                false => GetNamedPipeServerProcessId(raw(&self.pipe), &mut pid),
            }
        };
        (known != 0)
            .then(|| process_user(pid))
            .flatten()
            .map(UserId::from_sid)
    }

    /// How long one read and one write may wait; after that they fail with
    /// `TimedOut`.
    pub fn set_timeouts(&self, read: Duration, write: Duration) -> io::Result<()> {
        let (read, write) = (milliseconds(read)?, milliseconds(write)?);
        self.read_ms.store(read, Ordering::Relaxed);
        self.write_ms.store(write, Ordering::Relaxed);
        Ok(())
    }
}

/// The other end has closed.
fn is_gone(error: &io::Error) -> bool {
    [ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, ERROR_NO_DATA]
        .iter()
        .any(|&code| is_code(error, code))
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let length = u32::try_from(buf.len()).unwrap_or(BUFFER);
        let wait = self.read_ms.load(Ordering::Relaxed);
        let overlapped = self.read.prepare();
        // SAFETY: `buf` and `overlapped` stay borrowed until `finish` has seen
        // the operation end or has cancelled it and waited.
        let started = unsafe {
            ReadFile(
                raw(&self.pipe),
                buf.as_mut_ptr(),
                length,
                std::ptr::null_mut(),
                overlapped,
            )
        };
        match self.read.finish(&self.pipe, started, wait) {
            Ok(n) => Ok(n as usize),
            // Everything sent before the close has been read.
            Err(error) if is_gone(&error) => Ok(0),
            Err(error) => Err(error),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // An empty write would read as the end at the other side.
        if bytes.is_empty() {
            return Ok(0);
        }
        let length = u32::try_from(bytes.len()).unwrap_or(BUFFER);
        let wait = self.write_ms.load(Ordering::Relaxed);
        let overlapped = self.write.prepare();
        // SAFETY: as in `read`.
        let started = unsafe {
            WriteFile(
                raw(&self.pipe),
                bytes.as_ptr(),
                length,
                std::ptr::null_mut(),
                overlapped,
            )
        };
        match self.write.finish(&self.pipe, started, wait) {
            Ok(n) => Ok(n as usize),
            Err(error) if is_gone(&error) => Err(io::Error::new(io::ErrorKind::BrokenPipe, error)),
            Err(error) => Err(error),
        }
    }
    /// Nothing is buffered here; `FlushFileBuffers` would wait for the peer to
    /// read.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// Dropping a server stream only closes its handle: what was written stays for
// the client to read. `DisconnectNamedPipe` would throw it away, and
// `FlushFileBuffers` would wait for a client that may never read.

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-pipe-{name}-{}", std::process::id()));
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

    fn pair(dir: &Path, listener: &Listener) -> (Stream, Stream) {
        let client = Stream::connect(dir, "t.sock").unwrap();
        let server = accept(listener);
        let wait = Duration::from_secs(2);
        client.set_timeouts(wait, wait).unwrap();
        server.set_timeouts(wait, wait).unwrap();
        (client, server)
    }

    fn assert_send<T: Send>() {}

    #[test]
    fn the_ends_can_be_moved_to_other_threads() {
        assert_send::<Listener>();
        assert_send::<Stream>();
    }

    #[test]
    fn the_pipe_is_for_the_current_user_alone_and_refuses_remote_clients() {
        let dir = temp("dacl");
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        let (client, server) = pair(&dir, &listener);
        let me = UserId::current();
        for end in [&client, &server] {
            let security = Security::of(&end.pipe, SE_KERNEL_OBJECT).unwrap();
            assert_eq!(security.owner, me.sid());
            assert!(security.private_to(me.sid()));
        }
        assert_eq!(
            Security::of(&client.pipe, SE_KERNEL_OBJECT)
                .unwrap()
                .allowed(),
            Some(&[me.sid().to_string()][..])
        );
        // Nothing reads the flag back from a pipe, so the mode every instance
        // is made with is checked.
        assert_ne!(PIPE_MODE & PIPE_REJECT_REMOTE_CLIENTS, 0);
        drop((client, server, listener));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_sandboxed_process_of_the_user_can_neither_connect_nor_pose_as_the_daemon() {
        let dir = temp("sandbox");
        let me = UserId::current();
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        let id = std::fs::read_to_string(dir.join("t.sock.pipe")).unwrap();
        let name = wide(listener.path());
        for access in [GENERIC_READ, GENERIC_WRITE, GENERIC_READ | GENERIC_WRITE] {
            let error = crate::user::at_low_integrity(|| {
                // SAFETY: a NUL-terminated name and no other pointers.
                let handle = unsafe {
                    CreateFileW(
                        name.as_ptr(),
                        access,
                        0,
                        std::ptr::null(),
                        OPEN_EXISTING,
                        0,
                        std::ptr::null_mut(),
                    )
                };
                assert_eq!(handle, INVALID_HANDLE_VALUE);
                io::Error::last_os_error()
            });
            assert!(is_code(&error, ERROR_ACCESS_DENIED), "{error}");
        }
        drop(listener);

        // The same owner and access, made by a sandboxed process, under the name
        // a killed daemon left behind.
        std::fs::write(dir.join("t.sock.pipe"), id).unwrap();
        let posing = Descriptor::new(&format!("O:{0}D:P(A;;FA;;;{0})", me.sid())).unwrap();
        let _posing = crate::user::at_low_integrity(|| Waiting::new(&name, &posing, true).unwrap());
        let error = Stream::connect_trusted(&dir, "t.sock", &me).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("not the daemon's"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn both_ends_know_the_peer_also_after_a_read() {
        let dir = temp("peer");
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        let (mut client, mut server) = pair(&dir, &listener);
        let me = Some(UserId::current());
        assert_eq!((client.peer(), server.peer()), (me.clone(), me.clone()));
        client.write_all(b"x").unwrap();
        server.read_exact(&mut [0]).unwrap();
        assert_eq!(server.peer(), me);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_instance_that_could_not_listen_listens_again_before_it_is_handed_out() {
        let dir = temp("again-listen");
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        {
            let mut waiting = listener.waiting.lock().unwrap();
            let _ = waiting.connect.cancel(&waiting.pipe);
            assert!(waiting.connected().is_err());
            assert!(waiting.state == Connect::Idle);
        }
        let error = listener.accept().err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let (client, server) = pair(&dir, &listener);
        assert_eq!(server.peer(), client.peer());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clients_that_connect_and_leave_do_not_break_the_listener() {
        let dir = temp("leave");
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        for round in 0..5 {
            // Gone before it is accepted.
            drop(Stream::connect(&dir, "t.sock").unwrap());
            let mut left = accept(&listener);
            left.set_timeouts(Duration::from_secs(2), Duration::from_secs(2))
                .unwrap();
            assert_eq!(left.read(&mut [0; 8]).unwrap(), 0, "{round}");
            assert!(left.write_all(b"x").is_err());
        }
        let (mut client, mut server) = pair(&dir, &listener);
        client.write_all(b"ok").unwrap();
        let mut got = [0; 2];
        server.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"ok");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reply_survives_the_server_and_a_client_that_never_reads_holds_nothing_up() {
        let dir = temp("reply");
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        let (mut client, mut server) = pair(&dir, &listener);
        let reply = vec![7u8; 8193];
        server.write_all(&reply).unwrap();
        let started = Instant::now();
        drop(server);
        assert!(started.elapsed() < Duration::from_secs(1));
        let mut got = Vec::new();
        client.read_to_end(&mut got).unwrap();
        assert_eq!(got, reply);
        drop(client);

        // Nobody reads: the write gives up at its timeout.
        let (_client, mut server) = pair(&dir, &listener);
        server
            .set_timeouts(Duration::from_secs(1), Duration::from_millis(100))
            .unwrap();
        let big = vec![1u8; 4 * BUFFER as usize];
        let started = Instant::now();
        let error = server.write_all(&big).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_read_after_a_timed_out_read_still_gets_what_arrives() {
        let dir = temp("again");
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        let (mut client, mut server) = pair(&dir, &listener);
        server
            .set_timeouts(Duration::from_millis(10), Duration::from_secs(1))
            .unwrap();
        let writer = thread::spawn(move || {
            for i in 0..50u8 {
                client.write_all(&[i]).unwrap();
                thread::sleep(Duration::from_millis(7 + u64::from(i % 7)));
            }
        });
        let mut got = Vec::new();
        let mut buf = [0; 16];
        loop {
            match server.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => got.extend_from_slice(&buf[..n]),
                Err(e) => assert_eq!(e.kind(), io::ErrorKind::TimedOut),
            }
        }
        writer.join().unwrap();
        assert_eq!(got, (0..50).collect::<Vec<u8>>(), "nothing lost in a race");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_directories_have_their_own_pipes_however_they_are_written() {
        let base = temp("two");
        let (one, two) = (base.join("one"), base.join("two"));
        let first = Listener::bind(&one, "t.sock").unwrap();
        let second = Listener::bind(&two, "t.sock").unwrap();
        assert_ne!(first.path(), second.path());
        let link = temp("two-link");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &base])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let upper = format!("{}/x/../ONE/", base.to_string_lossy().to_uppercase());
        for written in [PathBuf::from(upper), link.join("one")] {
            let _client = Stream::connect_trusted(&written, "t.sock", &UserId::current()).unwrap();
            let _server = accept(&first);
            let error = Listener::bind(&written, "t.sock").err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
        }
        std::fs::remove_dir(&link).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_name_taken_by_somebody_else_is_never_needed_again() {
        let dir = temp("squat");
        let first = Listener::bind(&dir, "t.sock").unwrap();
        let old = first.path().to_path_buf();
        drop(first);
        let squatter = Descriptor::new("D:P(A;;FA;;;WD)").unwrap();
        let _squatter = Waiting::new(&wide(&old), &squatter, true).unwrap();
        let second = Listener::bind(&dir, "t.sock").unwrap();
        assert_ne!(second.path(), old);
        let (client, server) = pair(&dir, &second);
        assert_eq!(client.peer(), server.peer());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_name_file_that_is_empty_cut_or_stale_is_no_daemon() {
        let dir = temp("stale");
        private_dir(&dir).unwrap();
        let long = "a".repeat(ID_CHARS + 1);
        let (cut, dead) = (&long[..ID_CHARS - 1], &long[..ID_CHARS]);
        for id in ["", cut, dead, &long, &"\\".repeat(ID_CHARS)] {
            std::fs::write(dir.join("t.sock.pipe"), id).unwrap();
            let error = Stream::connect(&dir, "t.sock").err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::NotFound, "{id}");
        }
        // The next daemon writes its own over it.
        std::fs::write(dir.join("t.sock.pipe"), &long).unwrap();
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        pair(&dir, &listener);
        for name in [r"..\t", "a/b"] {
            assert!(Listener::bind(&dir, name).is_err());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_name_in_use_is_named_and_is_free_again_once_both_ends_are_closed() {
        let dir = temp("inuse");
        let listener = Listener::bind(&dir, "control.sock").unwrap();
        let error = Listener::bind(&dir, "control.sock").err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
        assert!(error.to_string().contains("control.sock"), "{error}");
        drop(listener);
        let gone = Stream::connect(&dir, "control.sock").err().unwrap();
        assert_eq!(gone.kind(), io::ErrorKind::NotFound);
        drop(Listener::bind(&dir, "control.sock").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn connect_waits_a_bounded_time_while_every_instance_is_taken() {
        let dir = temp("busy");
        let _listener = Listener::bind(&dir, "t.sock").unwrap();
        let _first = Stream::connect(&dir, "t.sock").unwrap();
        let started = Instant::now();
        let error = Stream::connect(&dir, "t.sock").err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < CONNECT_WAIT * 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_client_refuses_a_directory_that_is_not_private_and_a_strangers_daemon() {
        let dir = temp("client");
        let me = UserId::current();
        let ask =
            |dir: &Path, user: &UserId| Stream::connect_trusted(dir, "t.sock", user).map(drop);
        let absent = ask(&dir, &me).unwrap_err();
        assert_eq!(absent.kind(), io::ErrorKind::NotFound);
        private_dir(&dir).unwrap();
        let no_daemon = ask(&dir, &me).unwrap_err();
        assert_eq!(no_daemon.kind(), io::ErrorKind::NotFound);
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        ask(&dir, &me).unwrap();
        let _server = accept(&listener);

        let error = ask(&dir, &UserId::stranger()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("another user"), "{error}");

        let granted = std::process::Command::new("icacls")
            .arg(&dir)
            .args(["/grant", "*S-1-1-0:(OI)(CI)F"])
            .output()
            .unwrap();
        assert!(granted.status.success());
        let error = ask(&dir, &me).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
