// SPDX-License-Identifier: GPL-3.0-only

//! The daemon's local sockets: Unix domain stream sockets (0600) in the
//! private run directory (0700). The peer's uid is checked at both ends.

use std::ffi::c_int;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::files::private_dir;
use crate::user::UserId;

/// `sizeof(sockaddr_un.sun_path)` on Darwin; the path plus NUL must fit.
const MAX_SOCKET_PATH: usize = 104;

extern "C" {
    fn getpeereid(fd: c_int, euid: *mut u32, egid: *mut u32) -> c_int;
}

/// A listening socket that only the current user can reach. Dropping it
/// removes the socket.
pub struct Listener {
    listener: UnixListener,
    path: PathBuf,
}

impl Listener {
    /// Binds `dir/name`: the path must fit `sun_path`, the directory is
    /// prepared, a socket left by a crashed daemon is reclaimed (one a live
    /// daemon answers on is `AddrInUse`), and the socket file is 0600 (the
    /// 0700 directory already keeps everyone else out; this is the documented
    /// file mode as well).
    pub fn bind(dir: &Path, name: &str) -> io::Result<Listener> {
        let path = dir.join(name);
        if path.as_os_str().len() >= MAX_SOCKET_PATH {
            return Err(io::Error::other("the socket path is too long for sun_path"));
        }
        private_dir(dir)?;
        clear_stale_socket(&path)?;
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(Listener { listener, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The next waiting connection, or `WouldBlock` when there is none.
    pub fn accept(&self) -> io::Result<Stream> {
        self.listener.accept().map(|(stream, _)| Stream(stream))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Removes a leftover socket from a crashed daemon; refuses when the path is
/// something else or a live daemon still answers on it.
fn clear_stale_socket(path: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !meta.file_type().is_socket() || UserId::from_uid(meta.uid()) != UserId::current() {
        return Err(io::Error::other(format!(
            "the socket path {} is occupied by something else",
            path.display()
        )));
    }
    if UnixStream::connect(path).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!(
                "another daemon already owns the socket {}",
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
            ),
        ));
    }
    fs::remove_file(path)
}

/// One end of a local connection.
pub struct Stream(UnixStream);

impl Stream {
    /// Connects to `dir/name` as it is, with no check of who serves it.
    pub fn connect(dir: &Path, name: &str) -> io::Result<Stream> {
        UnixStream::connect(dir.join(name)).map(Stream)
    }

    /// Connects to `user`'s own daemon and nobody else: the run directory and
    /// the socket must belong to `user` and be closed to everyone else, and
    /// the process at the other end must run as `user`. Anything else is
    /// `PermissionDenied`; no daemon is `NotFound` or `ConnectionRefused`.
    pub fn connect_trusted(dir: &Path, name: &str, user: &UserId) -> io::Result<Stream> {
        check_private(dir, user, false)?;
        check_private(&dir.join(name), user, true)?;
        let stream = Stream::connect(dir, name)?;
        match stream.peer() {
            Some(peer) if peer == *user => Ok(stream),
            Some(_) => Err(denied(
                "the control socket is served by another user's process; not sending".into(),
            )),
            None => Err(denied(
                "cannot tell who serves the control socket; not sending".into(),
            )),
        }
    }

    /// The user the process at the other end runs as, if that can be told.
    pub fn peer(&self) -> Option<UserId> {
        let (mut uid, mut gid) = (0u32, 0u32);
        // SAFETY: a valid socket fd and valid out pointers.
        (unsafe { getpeereid(self.0.as_raw_fd(), &mut uid, &mut gid) } == 0)
            .then(|| UserId::from_uid(uid))
    }

    /// How long one read and one write may wait; after that they fail with
    /// `WouldBlock` or `TimedOut`. Darwin gives an accepted socket the
    /// listener's non-blocking mode, under which the read timeout never
    /// applies and every read returns at once, so a loop waiting on a quiet
    /// peer spins a core. It is made blocking first.
    pub fn set_timeouts(&self, read: Duration, write: Duration) -> io::Result<()> {
        self.0.set_nonblocking(false)?;
        self.0.set_read_timeout(Some(read))?;
        self.0.set_write_timeout(Some(write))
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Stream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn denied(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

/// The directory, or the socket in it, as the one thing it should be.
fn check_private(path: &Path, user: &UserId, socket: bool) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?; // NotFound stays NotFound: no daemon
    let kind = if socket { "socket" } else { "directory" };
    let right_type = if socket {
        meta.file_type().is_socket()
    } else {
        meta.file_type().is_dir()
    };
    if !right_type {
        return Err(denied(format!(
            "{} is not a real {kind}; not connecting",
            path.display()
        )));
    }
    if UserId::from_uid(meta.uid()) != *user {
        return Err(denied(format!(
            "{} belongs to another user; not connecting",
            path.display()
        )));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(denied(format!(
            "{} is accessible to other users; not connecting",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-ipc-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().mode() & 0o777
    }

    #[test]
    fn the_socket_and_its_directory_are_private_and_the_socket_goes_with_the_listener() {
        let dir = temp("private");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        assert_eq!((mode(&dir), mode(listener.path())), (0o700, 0o600));
        drop(listener);
        assert!(!dir.join("t.sock").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_live_socket_error_names_the_socket_it_is_about() {
        let dir = temp("live");
        for name in ["control.sock", "wifi-context.sock"] {
            let _listener = Listener::bind(&dir, name).unwrap();
            let err = Listener::bind(&dir, name).err().unwrap();
            assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
            let text = err.to_string();
            assert!(text.contains(name), "{text}");
            assert!(!text.contains("WiFi"), "{text}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stale_socket_is_reclaimed_and_a_stranger_in_its_place_is_refused() {
        let dir = temp("stale");
        let path = dir.join("t.sock");
        private_dir(&dir).unwrap();
        // A crashed daemon leaves its socket file behind: bind and drop the
        // listener without removing the file.
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());
        drop(Listener::bind(&dir, "t.sock").unwrap());
        // Something that is not a socket is never deleted.
        fs::write(&path, b"precious").unwrap();
        assert!(Listener::bind(&dir, "t.sock").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"precious");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_that_is_a_symlink_or_a_too_long_path_is_refused() {
        let dir = temp("refused");
        let target = dir.join("real");
        fs::create_dir_all(&target).unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(Listener::bind(&link, "t.sock").is_err());
        assert!(Listener::bind(&dir.join("x".repeat(120)), "t.sock").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_client_refuses_a_directory_or_socket_that_is_not_the_users_own_and_private() {
        let dir = temp("client");
        let listener = Listener::bind(&dir, "t.sock").unwrap();
        let me = UserId::current();
        let ask = |dir: &Path| Stream::connect_trusted(dir, "t.sock", &me).map(drop);
        ask(&dir).unwrap();

        // Nothing there at all stays "no daemon" (the CLI relies on it).
        let absent = ask(&dir.join("absent")).unwrap_err();
        assert_eq!(absent.kind(), io::ErrorKind::NotFound);

        // Group/other access to the directory or the socket: refused.
        for (path, mode) in [(dir.clone(), 0o750), (listener.path().into(), 0o660)] {
            let original = fs::metadata(&path).unwrap().permissions();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            let refused = ask(&dir).unwrap_err();
            fs::set_permissions(&path, original).unwrap();
            assert_eq!(
                refused.kind(),
                io::ErrorKind::PermissionDenied,
                "{path:?} {mode:o}"
            );
        }

        // Another user's directory and socket.
        let stranger = Stream::connect_trusted(&dir, "t.sock", &UserId::stranger());
        let error = stranger.err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("another user"), "{error}");
        assert_eq!(
            Stream::connect(&dir, "t.sock").unwrap().peer(),
            Some(me.clone())
        );

        // A symlink in place of the directory.
        let link = dir.with_extension("link");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        let error = ask(&link).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let _ = fs::remove_file(&link);
        drop(listener);
        let _ = fs::remove_dir_all(&dir);
    }
}
