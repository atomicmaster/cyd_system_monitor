// SPDX-License-Identifier: GPL-3.0-only

//! Raw 115200-8N1 serial port on overlapped Win32 I/O.
//!
//! - Settings and read timeouts:
//!   <https://learn.microsoft.com/windows/win32/api/winbase/ns-winbase-dcb>,
//!   <https://learn.microsoft.com/windows/win32/api/winbase/ns-winbase-commtimeouts>.
//! - Overlapped I/O and its cancellation:
//!   <https://learn.microsoft.com/windows/win32/fileio/canceling-pending-i-o-operations>.
//!
//! DTR and RTS drive the board's EN and IO0 reset circuit, so both are kept
//! released. The driver may still pulse them while opening, so callers allow
//! the board time to boot before talking.

use std::io;
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::Communication::{
    ClearCommError, GetCommState, PurgeComm, SetCommState, SetCommTimeouts, COMMTIMEOUTS, DCB,
    NOPARITY, ONESTOPBIT, PURGE_RXCLEAR, PURGE_TXCLEAR,
};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ACCESS_DENIED, ERROR_BAD_COMMAND, ERROR_BROKEN_PIPE,
    ERROR_DEVICE_NOT_CONNECTED, ERROR_GEN_FAILURE, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_OPERATION_ABORTED, ERROR_SHARING_VIOLATION, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

const BAUD: u32 = 115_200;
/// The longest a whole `write_all` may take. The Host's frames are far under a
/// kilobyte, which 115200 baud sends in under 100 ms.
const WRITE_DEADLINE: Duration = Duration::from_secs(2);
/// How long a cancelled operation may take to finish before the driver counts
/// as stuck.
const CANCEL_GRACE: Duration = Duration::from_secs(2);
const CHUNK: usize = 4096;

pub struct SerialPort {
    io: Io,
}

impl SerialPort {
    pub fn open(port: &str) -> io::Result<SerialPort> {
        if !crate::ports::is_valid(port) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{port:?} is not a serial port name"),
            ));
        }
        // The prefix is what reaches COM10 and above.
        let path: Vec<u16> = format!(r"\\.\{port}").encode_utf16().chain([0]).collect();
        // SAFETY: `path` is NUL terminated; the optional pointers are null.
        // Share mode 0 makes the open exclusive.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(open_error(port, io::Error::last_os_error()));
        }
        // SAFETY: a fresh, valid handle that nothing else owns. Every return
        // below closes it.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        set_up(handle.as_raw_handle())?;
        Ok(SerialPort {
            io: Io::new(handle)?,
        })
    }

    /// Reads up to `buf.len()` bytes, waiting at most `timeout`. Returns 0 on
    /// timeout; an unplugged device surfaces as an error.
    pub fn read_timeout(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let count = self.io.read_timeout(buf, timeout)?;
        if count == 0 {
            // Some USB drivers leave a read on a removed device waiting, or
            // finish it empty. The port's status call does fail then.
            let mut errors = 0;
            // SAFETY: the handle is open; `errors` is writable and the
            // statistics are not asked for.
            if unsafe { ClearCommError(self.io.handle(), &mut errors, null_mut()) } == 0 {
                // SAFETY: no preconditions; read straight after the failure.
                return Err(io_error(unsafe { GetLastError() }));
            }
        }
        Ok(count)
    }

    pub fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.io.write_all(bytes, WRITE_DEADLINE)
    }
}

/// Configures the line, then drops input the driver held from before this
/// open, which macOS never shows a new reader either.
fn set_up(handle: HANDLE) -> io::Result<()> {
    let mut dcb = DCB {
        DCBlength: size_of::<DCB>() as u32,
        ..Default::default()
    };
    // With `MAXDWORD` in both interval and multiplier, a read finishes as soon
    // as any byte is there. The constant is the driver's own limit: `read_timeout`
    // bounds the wait itself and asks again if the driver gives up first. It is
    // small enough for a driver that computes with signed 32-bit numbers.
    let timeouts = COMMTIMEOUTS {
        ReadIntervalTimeout: u32::MAX,
        ReadTotalTimeoutMultiplier: u32::MAX,
        ReadTotalTimeoutConstant: 60_000,
        WriteTotalTimeoutMultiplier: 0,
        WriteTotalTimeoutConstant: 0,
    };
    // SAFETY: `handle` is open, `dcb` has its length set and is writable, and
    // the structures outlive the calls that read them.
    let ok = unsafe {
        GetCommState(handle, &mut dcb) != 0 && {
            configure(&mut dcb);
            SetCommState(handle, &dcb) != 0
                && SetCommTimeouts(handle, &timeouts) != 0
                && PurgeComm(handle, PURGE_RXCLEAR | PURGE_TXCLEAR) != 0
        }
    };
    if ok {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// 115200 8N1, binary, no flow control, DTR and RTS released. Every field that
/// matters is set, whatever the driver's defaults were.
fn configure(dcb: &mut DCB) {
    dcb.DCBlength = size_of::<DCB>() as u32;
    dcb.BaudRate = BAUD;
    // The flags: bit 0 is fBinary. All others are zero, which means no parity
    // check, no CTS, DSR or XON/XOFF flow control, DTR_CONTROL_DISABLE,
    // RTS_CONTROL_DISABLE, no fNull and no fAbortOnError.
    dcb._bitfield = 1;
    dcb.ByteSize = 8;
    dcb.Parity = NOPARITY;
    dcb.StopBits = ONESTOPBIT;
    // Unused without XON/XOFF, but `SetCommState` rejects two equal values.
    dcb.XonChar = 0x11;
    dcb.XoffChar = 0x13;
    dcb.XonLim = 0;
    dcb.XoffLim = 0;
    dcb.ErrorChar = 0;
    dcb.EofChar = 0;
    dcb.EvtChar = 0;
}

fn open_error(port: &str, error: io::Error) -> io::Error {
    match error.raw_os_error().map(|code| code as u32) {
        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION) => io::Error::new(
            io::ErrorKind::ResourceBusy,
            format!("{port} is in use: another program has it open ({error})"),
        ),
        _ => error,
    }
}

/// The error of a read or write. A removed device reports one of several
/// codes, depending on the driver.
fn io_error(code: u32) -> io::Error {
    let os = io::Error::from_raw_os_error(code as i32);
    match code {
        ERROR_OPERATION_ABORTED
        | ERROR_BAD_COMMAND
        | ERROR_GEN_FAILURE
        | ERROR_ACCESS_DENIED
        | ERROR_DEVICE_NOT_CONNECTED
        | ERROR_BROKEN_PIPE
        | ERROR_NO_DATA => io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("serial device closed: {os}"),
        ),
        _ => os,
    }
}

/// What the kernel writes into while an operation is pending.
struct Transfer {
    overlapped: OVERLAPPED,
    event: OwnedHandle,
    buffer: [u8; CHUNK],
}

/// An owned [`Transfer`] behind a raw pointer, because the kernel writes to it
/// while an operation is pending and no Rust reference may claim it then. It
/// stays put, and can be leaked if the driver never lets go of it.
struct Slot(*mut Transfer);

// SAFETY: a slot owns its transfer. The raw pointers in OVERLAPPED are only used
// by the kernel, between the start and the end of one operation, which both
// happen within one `&mut` call. Nothing in it is tied to the thread that made
// it.
unsafe impl Send for Slot {}

impl Drop for Slot {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: from `Box::into_raw`, freed once, with nothing pending.
            drop(unsafe { Box::from_raw(self.0) });
        }
    }
}

impl Slot {
    fn new() -> io::Result<Slot> {
        // SAFETY: no attributes and no name. Manual reset, as overlapped I/O
        // requires.
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Slot(Box::into_raw(Box::new(Transfer {
            overlapped: OVERLAPPED::default(),
            // SAFETY: a fresh, valid handle that nothing else owns.
            event: unsafe { OwnedHandle::from_raw_handle(event) },
            buffer: [0; CHUNK],
        }))))
    }

    /// The transfer, or an error once it was abandoned: the port is dead.
    fn get(&self) -> io::Result<*mut Transfer> {
        if self.0.is_null() {
            return Err(stuck());
        }
        Ok(self.0)
    }

    /// Leaks the transfer, for an operation the driver would not end.
    fn abandon(&mut self) {
        self.0 = null_mut();
    }

    /// The buffer, while nothing is pending.
    fn buffer(&mut self) -> io::Result<&mut [u8; CHUNK]> {
        let transfer = self.get()?;
        // SAFETY: a live transfer; `Io::transfer` returns only when nothing is
        // pending or after abandoning it.
        Ok(unsafe { &mut (*transfer).buffer })
    }
}

/// How an operation ended.
enum End {
    /// It finished, or was cancelled after moving this many bytes.
    Done(usize),
    /// The wait ran out and nothing was moved.
    TimedOut,
}

#[derive(Clone, Copy)]
enum Direction {
    Read,
    Write,
}

/// Bounded reads and writes on any handle opened for overlapped I/O: a serial
/// port, or a named pipe in the tests.
struct Io {
    handle: OwnedHandle,
    read: Slot,
    write: Slot,
}

impl Io {
    fn new(handle: OwnedHandle) -> io::Result<Io> {
        Ok(Io {
            handle,
            read: Slot::new()?,
            write: Slot::new()?,
        })
    }

    fn handle(&self) -> HANDLE {
        self.handle.as_raw_handle()
    }

    fn read_timeout(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let want = buf.len().min(CHUNK);
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.transfer(Direction::Read, want, left)? {
                End::TimedOut => return Ok(0),
                End::Done(0) => {
                    // Finished empty before the wait ran out: ask again.
                    if left.is_zero() {
                        return Ok(0);
                    }
                    std::thread::sleep(left.min(Duration::from_millis(1)));
                }
                End::Done(count) => {
                    buf[..count].copy_from_slice(&self.read.buffer()?[..count]);
                    return Ok(count);
                }
            }
        }
    }

    fn write_all(&mut self, mut bytes: &[u8], limit: Duration) -> io::Result<()> {
        let deadline = Instant::now() + limit;
        while !bytes.is_empty() {
            let count = bytes.len().min(CHUNK);
            self.write.buffer()?[..count].copy_from_slice(&bytes[..count]);
            let left = deadline.saturating_duration_since(Instant::now());
            let written = match self.transfer(Direction::Write, count, left)? {
                End::Done(written) => written,
                // Never sent again: the driver may have taken some of it.
                End::TimedOut => return Err(write_timeout()),
            };
            bytes = &bytes[written..];
            if !bytes.is_empty() && Instant::now() >= deadline {
                return Err(write_timeout());
            }
            if written == 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        Ok(())
    }

    /// Runs one operation on the first `length` bytes of its buffer and waits
    /// at most `wait`. On return the kernel no longer uses the buffer, or it
    /// has been leaked.
    fn transfer(&mut self, direction: Direction, length: usize, wait: Duration) -> io::Result<End> {
        let handle = self.handle();
        let slot = match direction {
            Direction::Read => &mut self.read,
            Direction::Write => &mut self.write,
        };
        let transfer = slot.get()?;
        // SAFETY: a live transfer with nothing pending yet. Only the raw
        // pointers are used from here until the operation has ended.
        let (event, overlapped, buffer) = unsafe {
            let event = (*transfer).event.as_raw_handle();
            (*transfer).overlapped = OVERLAPPED {
                hEvent: event,
                ..Default::default()
            };
            (
                event,
                &raw mut (*transfer).overlapped,
                (&raw mut (*transfer).buffer).cast::<u8>(),
            )
        };
        // SAFETY: `length` is at most the buffer's size. The buffer and the
        // OVERLAPPED stay where they are, and this function does not let them
        // go before the operation has ended.
        let started = unsafe {
            match direction {
                Direction::Read => ReadFile(handle, buffer, length as u32, null_mut(), overlapped),
                Direction::Write => {
                    WriteFile(handle, buffer, length as u32, null_mut(), overlapped)
                }
            }
        };
        if started == 0 {
            // SAFETY: no preconditions; read straight after the failed call.
            let error = unsafe { GetLastError() };
            if error != ERROR_IO_PENDING {
                return Err(io_error(error));
            }
        }
        // Rounded up, so a wait under a millisecond is not zero.
        let millis = wait.as_nanos().div_ceil(1_000_000);
        let millis = u32::try_from(millis).map_or(INFINITE - 1, |m| m.min(INFINITE - 1));
        // SAFETY: `event` stays open while `transfer` lives.
        let waited = unsafe { WaitForSingleObject(event, millis) };
        let cancelled = waited != WAIT_OBJECT_0;
        let wait_error = (cancelled && waited != WAIT_TIMEOUT).then(io::Error::last_os_error);
        if cancelled {
            // SAFETY: both are live. A failure means the operation has already
            // ended, which the next wait sees.
            unsafe { CancelIoEx(handle, overlapped) };
            let grace = CANCEL_GRACE.as_millis() as u32;
            // SAFETY: as above.
            if unsafe { WaitForSingleObject(event, grace) } != WAIT_OBJECT_0 {
                // The kernel may still write here at any later time.
                slot.abandon();
                return Err(stuck());
            }
        }
        let mut count = 0;
        // SAFETY: the operation has signalled its event, so this does not
        // block, and `count` is writable.
        let ok = unsafe { GetOverlappedResult(handle, overlapped, &mut count, 0) };
        // SAFETY: no preconditions; only used when the call above failed.
        let error = if ok == 0 {
            unsafe { GetLastError() }
        } else {
            0
        };
        if let Some(error) = wait_error {
            return Err(error);
        }
        let count = (count as usize).min(length);
        // Bytes that arrived between the timeout and the cancel are kept.
        match ok {
            0 if cancelled && error == ERROR_OPERATION_ABORTED => Ok(match count {
                0 => End::TimedOut,
                _ => End::Done(count),
            }),
            0 => Err(io_error(error)),
            _ => Ok(End::Done(count)),
        }
    }
}

fn write_timeout() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "timed out writing to the serial device",
    )
}

fn stuck() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "the serial driver did not cancel an operation",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::thread;
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::Pipes::{
        CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    /// An overlapped pipe end under test, and its ordinary peer.
    fn pair(buffer: u32) -> (Io, File) {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            r"\\.\pipe\cyd-serial-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: `wide` is NUL terminated and there are no attributes.
        let server = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                buffer,
                buffer,
                0,
                null(),
            )
        };
        assert_ne!(server, INVALID_HANDLE_VALUE);
        // SAFETY: a fresh, valid handle that nothing else owns.
        let server = unsafe { OwnedHandle::from_raw_handle(server) };
        let peer = OpenOptions::new()
            .read(true)
            .write(true)
            .open(name)
            .unwrap();
        (Io::new(server).unwrap(), peer)
    }

    #[test]
    fn a_quiet_port_reads_nothing_after_the_timeout() {
        let (mut io, _peer) = pair(4096);
        let start = Instant::now();
        let mut buf = [0; 16];
        assert_eq!(
            io.read_timeout(&mut buf, Duration::from_millis(100))
                .unwrap(),
            0
        );
        assert!(start.elapsed() >= Duration::from_millis(90));
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(io.read_timeout(&mut buf, Duration::ZERO).unwrap(), 0);
    }

    #[test]
    fn a_read_returns_as_soon_as_bytes_arrive() {
        let (mut io, mut peer) = pair(4096);
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            peer.write_all(b"hello").unwrap();
            peer
        });
        let start = Instant::now();
        let mut buf = [0; 16];
        let n = io.read_timeout(&mut buf, Duration::from_secs(10)).unwrap();
        assert_eq!(&buf[..n], b"hello");
        assert!(start.elapsed() < Duration::from_secs(5));
        drop(writer.join().unwrap());
    }

    #[test]
    fn cancelled_reads_lose_no_bytes() {
        const TOTAL: usize = 4000;
        let (mut io, mut peer) = pair(4096);
        let writer = thread::spawn(move || {
            for i in 0..TOTAL {
                peer.write_all(&[(i % 251) as u8]).unwrap();
                // Vary where the write lands against the reader's cancel.
                for _ in 0..(i * 7919 % 4001) * 10 {
                    std::hint::spin_loop();
                }
                if i % 97 == 0 {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            peer
        });
        let mut got = Vec::new();
        let mut buf = [0; 3];
        let start = Instant::now();
        while got.len() < TOTAL && start.elapsed() < Duration::from_secs(60) {
            let wait = Duration::from_millis(got.len() as u64 % 2);
            let n = io.read_timeout(&mut buf, wait).unwrap();
            got.extend_from_slice(&buf[..n]);
        }
        let expected: Vec<u8> = (0..TOTAL).map(|i| (i % 251) as u8).collect();
        assert_eq!(got, expected);
        drop(writer.join().unwrap());
    }

    #[test]
    fn a_closed_peer_is_an_error_not_silence() {
        let (mut io, peer) = pair(4096);
        drop(peer);
        let mut buf = [0; 16];
        let error = io
            .read_timeout(&mut buf, Duration::from_millis(100))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(io.write_all(b"x", Duration::from_millis(100)).is_err());
    }

    #[test]
    fn a_long_write_arrives_whole() {
        let (mut io, mut peer) = pair(64);
        let sent: Vec<u8> = (0..3 * CHUNK + 17).map(|i| (i % 253) as u8).collect();
        let length = sent.len();
        let reader = thread::spawn(move || {
            let mut got = vec![0; length];
            peer.read_exact(&mut got).unwrap();
            got
        });
        io.write_all(&sent, Duration::from_secs(10)).unwrap();
        assert_eq!(reader.join().unwrap(), sent);
    }

    #[test]
    fn a_write_nobody_takes_times_out() {
        let (mut io, _peer) = pair(64);
        let start = Instant::now();
        let error = io
            .write_all(&[0; 1 << 16], Duration::from_millis(200))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn the_line_settings_ignore_the_drivers_defaults() {
        let mut dcb = DCB {
            BaudRate: 9600,
            _bitfield: u32::MAX,
            ByteSize: 7,
            Parity: 2,
            StopBits: 2,
            XonLim: 9,
            ..Default::default()
        };
        configure(&mut dcb);
        assert_eq!(dcb.DCBlength as usize, size_of::<DCB>());
        assert_eq!(dcb.BaudRate, 115_200);
        // Only fBinary: DTR, RTS and every kind of flow control are off.
        assert_eq!(dcb._bitfield, 1);
        assert_eq!((dcb.ByteSize, dcb.Parity, dcb.StopBits), (8, 0, 0));
        assert_ne!(dcb.XonChar, dcb.XoffChar);
    }

    #[test]
    fn a_busy_port_says_so() {
        let busy = io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32);
        let error = open_error("COM3", busy);
        assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
        assert!(error.to_string().contains("another program has it open"));
    }

    #[test]
    fn open_rejects_names_that_are_not_ports_and_reports_missing_ones() {
        let kind = |port| SerialPort::open(port).err().map(|e| e.kind());
        assert_eq!(kind(r"\\.\COM3"), Some(io::ErrorKind::InvalidInput));
        assert_eq!(kind("NUL"), Some(io::ErrorKind::InvalidInput));
        // Absent on any test machine, so no real port is opened.
        if !crate::ports::exists("COM999") {
            assert_eq!(kind("COM999"), Some(io::ErrorKind::NotFound));
        }
    }

    #[test]
    fn the_port_can_move_between_threads() {
        fn send<T: Send>() {}
        send::<SerialPort>();
    }
}
