// SPDX-License-Identifier: GPL-3.0-only

//! Host session over the board's serial port, shared by the foreground CLI
//! and the per-user daemon: handshake, pairing, one-second complete snapshots,
//! and the unpair / calibration-reset commands. The byte channel is a trait so
//! the daemon's integration tests can drive a scripted device.

use std::collections::VecDeque;
use std::io;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use metrics::wifi_context::WifiContextProvider;
use platform::serial::SerialPort;
use protocol::{Availability, CommandOperation, CommandResult, CpuSnapshot, Freshness, Snapshot};
use transport::client::{Event, HostClient, Phase, Refusal, LINK_LINE};

use crate::groups::{self, Group, Report};
use crate::identity::{self, Identity};

/// Opening the port may reset the ESP32 (see `transport::serial`); give it time
/// to boot to the console.
pub const BOOT_WAIT: Duration = Duration::from_millis(3_000);
/// How long a handshake step may go unanswered before it is repeated.
pub const HANDSHAKE_RETRY: Duration = Duration::from_millis(1_500);
/// Pause between `CYD:LINK` and the first frame.
pub const LINK_SETTLE: Duration = Duration::from_millis(150);
/// Longer than the board's own touch-confirmation timeout.
const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(75);
const SNAPSHOT_PERIOD: Duration = Duration::from_secs(1);
/// A first pairing repeats its `Pair` this many times at most, in case one was
/// lost. The display ignores an identical repeat (its own confirmation timer is
/// not restarted), so more would be only noise.
const MAX_PAIR_RESENDS: u32 = 3;
/// In a live session the board sends only frames, and its logs are silenced
/// (link mode), so any text is the board speaking from its console again: it
/// restarted. A booting or unlinked board prints hundreds of bytes at once
/// (ROM banner, bootloader, app start). This many non-frame bytes inside
/// [`RESTART_WINDOW`] mean the display restarted. It is far above a few
/// corrupted bytes, and above any frame the board sends in a session, which a
/// partial frame sitting in the buffer may briefly add (see the tests); the
/// ESP32 ROM's reset banner alone (about 330 bytes, printed on every reset
/// whatever the firmware's log level) is more than twice it.
const RESTART_BYTES: usize = 128;
const RESTART_WINDOW: Duration = Duration::from_secs(2);
/// A gap this much longer than the snapshot period between two ticks means the
/// Mac slept: the link is resynchronized with a fresh session.
const WAKE_GAP_MS: u64 = 5_000;

/// Whether a clock moved from `last` to `now` by more than a tick can explain.
fn slept(last: u64, now: u64) -> bool {
    now.saturating_sub(last) > SNAPSHOT_PERIOD.as_millis() as u64 + WAKE_GAP_MS
}

/// When the next snapshot is due after one scheduled for `due` was sent at
/// `now`. One period after `due` normally; after a stall that left it more
/// than a period behind, one period from now: late snapshots are not made up
/// in a burst, the display just gets the latest one.
fn following_deadline(due: Instant, now: Instant) -> Instant {
    let next = due + SNAPSHOT_PERIOD;
    if next > now {
        next
    } else {
        now + SNAPSHOT_PERIOD
    }
}

/// Counts the bytes of a live session that are not part of any frame.
struct TextWatch {
    /// `(when, how many)` of recent discards, oldest first.
    recent: VecDeque<(Instant, usize)>,
    discarded: usize,
}

impl TextWatch {
    /// Counts from `discarded`, the framer's total at the session's start.
    fn new(discarded: usize) -> Self {
        Self {
            recent: VecDeque::new(),
            discarded,
        }
    }

    /// Whether the display has restarted, given the framer's running totals:
    /// bytes it discarded inside the window plus bytes it is still undecided
    /// about (text can sit there, waiting to be a frame's length).
    fn restarted(&mut self, now: Instant, discarded: usize, undecided: usize) -> bool {
        if discarded > self.discarded {
            self.recent.push_back((now, discarded - self.discarded));
        }
        self.discarded = discarded;
        while self
            .recent
            .front()
            .is_some_and(|&(at, _)| now.saturating_duration_since(at) > RESTART_WINDOW)
        {
            self.recent.pop_front();
        }
        self.recent.iter().map(|&(_, n)| n).sum::<usize>() + undecided >= RESTART_BYTES
    }
}

/// [`LinkError::Timeout`]'s subject when the handshake ran out of time.
pub const PAIR_TIMEOUT: &str = "waiting for the display to pair";

/// The byte channel to the display: a serial port, or a scripted device.
pub trait Channel: Send {
    /// Reads up to `buf.len()` bytes, waiting at most `timeout`; 0 on timeout.
    fn read_timeout(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize>;
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()>;
}

impl Channel for SerialPort {
    fn read_timeout(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        SerialPort::read_timeout(self, buf, timeout)
    }
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        SerialPort::write_all(self, bytes)
    }
}

#[derive(Debug)]
pub enum LinkError {
    Io(io::Error),
    Refused(Refusal),
    Timeout(&'static str),
    /// The caller asked to stop while connecting or serving.
    Cancelled,
}

impl From<io::Error> for LinkError {
    fn from(error: io::Error) -> Self {
        LinkError::Io(error)
    }
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::Io(e) => write!(f, "serial error: {e}"),
            LinkError::Refused(Refusal::Incompatible) => {
                write!(f, "the display speaks an incompatible protocol version")
            }
            LinkError::Refused(Refusal::NotPairedWithYou) => write!(
                f,
                "the display does not remember this computer; run `cyd-host pair` (for \
                 `cyd-host run`, `cyd-host forget` first)"
            ),
            LinkError::Refused(Refusal::Declined) => {
                write!(f, "pairing was declined or timed out on the display")
            }
            LinkError::Refused(other) => write!(f, "the display refused the request ({other:?})"),
            LinkError::Timeout(what) => write!(f, "timed out {what}"),
            LinkError::Cancelled => write!(f, "stopped"),
        }
    }
}

pub fn utc_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn matching_code() -> io::Result<u32> {
    let bytes: [u8; 4] = identity::random_bytes()?;
    Ok(100_000 + u32::from_le_bytes(bytes) % 900_000)
}

/// What a connection attempt reports while it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Opened,
    Negotiated {
        major: u8,
        minor: u8,
    },
    /// First pairing: the operator must confirm this code on the display.
    AwaitingConfirmation {
        code: u32,
    },
    Paired,
}

/// Knobs and callbacks for [`Link::connect_with`].
pub struct ConnectOptions<'a> {
    pub boot_wait: Duration,
    pub deadline: Duration,
    /// How long a handshake step may go unanswered before it is repeated.
    pub retry: Duration,
    /// Pause between the `CYD:LINK` line and the first frame, so the board
    /// has left its console before binary bytes arrive.
    pub settle: Duration,
    /// Polled about every 100 ms; `true` abandons the attempt.
    pub cancel: &'a mut dyn FnMut() -> bool,
    pub on_progress: &'a mut dyn FnMut(Progress),
    /// Persists the identity after a first pairing.
    pub save_identity: &'a mut dyn FnMut(&Identity) -> io::Result<()>,
}

/// One serial connection with a completed handshake.
pub struct Link {
    port: Box<dyn Channel>,
    client: HostClient,
    watch: TextWatch,
    /// The board was heard speaking text: it restarted.
    restarted: bool,
}

impl Link {
    /// A paired link. Whatever the board printed while it booted, which the
    /// handshake swallowed, is not part of the session: only text from here
    /// on says the board restarted.
    fn new(port: Box<dyn Channel>, mut client: HostClient) -> Link {
        client.discard_undecided();
        let watch = TextWatch::new(client.discarded_bytes());
        Link {
            port,
            client,
            watch,
            restarted: false,
        }
    }

    /// Opens the port, negotiates, and pairs (asking the operator to confirm
    /// on the display the first time). Persists the device identity. The
    /// foreground CLI's entry point: it prints its progress.
    pub fn connect(port_path: &str, identity: &mut Identity) -> Result<Link, LinkError> {
        let port = SerialPort::open(port_path)?;
        println!("Opened {port_path}; waiting for the board to boot...");
        let mut cancel = || false;
        let mut progress = |p: Progress| match p {
            Progress::Opened | Progress::Paired => {
                if p == Progress::Paired {
                    println!("Paired. Sending live data.");
                }
            }
            Progress::Negotiated { major, minor } => {
                println!("Display speaks protocol {major}.{minor}.");
            }
            Progress::AwaitingConfirmation { code } => {
                println!("Waiting for the display. If it asks, confirm code {code:06}.");
                println!(
                    "A display that already remembers five computers asks which one to remove."
                );
            }
        };
        Link::connect_with(
            Box::new(port),
            identity,
            ConnectOptions {
                boot_wait: BOOT_WAIT,
                deadline: HANDSHAKE_DEADLINE,
                retry: HANDSHAKE_RETRY,
                settle: LINK_SETTLE,
                cancel: &mut cancel,
                on_progress: &mut progress,
                save_identity: &mut |id| identity::save(id),
            },
        )
    }

    /// The handshake over any [`Channel`]. `identity.device` decides whether
    /// this reconnects to a known display or starts a first pairing.
    pub fn connect_with(
        mut port: Box<dyn Channel>,
        identity: &mut Identity,
        options: ConnectOptions<'_>,
    ) -> Result<Link, LinkError> {
        let ConnectOptions {
            boot_wait,
            deadline,
            retry,
            settle,
            cancel,
            on_progress,
            save_identity,
        } = options;
        on_progress(Progress::Opened);
        sleep_cancellable(boot_wait, cancel)?;

        let code = matching_code()?;
        let session = identity::random_bytes()?;
        let first_pairing = identity.device.is_none();
        let mut client = HostClient::new(identity.host, identity.device, code, session);
        client.set_host_name(&platform::computer::hostname());
        let started = Instant::now();
        // When the last Hello or Pair went out.
        let mut last_sent: Option<Instant> = None;
        let mut pair_resends = 0;
        let mut announced = false;
        let mut buf = [0u8; 512];

        while started.elapsed() < deadline {
            if cancel() {
                return Err(LinkError::Cancelled);
            }
            if last_sent.is_none_or(|t| t.elapsed() >= retry) {
                if client.phase() == Phase::PairSent && first_pairing {
                    // The Pair or its answer may have been lost, but a new
                    // Hello would cancel the prompt on the display: send the
                    // same Pair again (a few times), never restart.
                    if pair_resends < MAX_PAIR_RESENDS {
                        if let Some(frame) = client.resend_pair() {
                            port.write_all(&frame)?;
                            pair_resends += 1;
                        }
                        last_sent = Some(Instant::now());
                    }
                } else {
                    // A known display answers a Pair at once, so a Pair left
                    // unanswered (lost, or the display busy) restarts the
                    // handshake. `CYD:LINK` is idempotent: harmless if the
                    // board is already in link mode.
                    port.write_all(LINK_LINE)?;
                    sleep(settle);
                    client.set_local_offset_minutes(platform::time::local_offset_minutes());
                    port.write_all(&client.start(Some(utc_ms())).map_err(protocol_error)?)?;
                    last_sent = Some(Instant::now());
                }
            }
            let n = port.read_timeout(&mut buf, Duration::from_millis(100))?;
            let out = client.receive(&buf[..n]);
            for frame in &out.frames {
                port.write_all(frame)?;
                last_sent = Some(Instant::now());
            }
            for event in out.events {
                match event {
                    Event::Negotiated {
                        device_major,
                        device_minor,
                    } => on_progress(Progress::Negotiated {
                        major: device_major,
                        minor: device_minor,
                    }),
                    Event::Refused(reason) => return Err(LinkError::Refused(reason)),
                    Event::Paired { device_identity } => {
                        if identity.device != Some(device_identity) {
                            identity.device = Some(device_identity);
                            save_identity(identity)?;
                        }
                        on_progress(Progress::Paired);
                        return Ok(Link::new(port, client));
                    }
                    Event::CommandReply { .. } => {}
                }
            }
            if client.phase() == Phase::PairSent && first_pairing && !announced {
                announced = true;
                on_progress(Progress::AwaitingConfirmation { code });
            }
        }
        Err(LinkError::Timeout(PAIR_TIMEOUT))
    }

    /// Reads for up to `wait` and feeds the framer: the events decoded, and a
    /// note if the board has been heard speaking text (see [`RESTART_BYTES`]).
    fn read_events(&mut self, wait: Duration) -> Result<Vec<Event>, LinkError> {
        let mut buf = [0u8; 512];
        let n = self.port.read_timeout(&mut buf, wait)?;
        let out = self.client.receive(&buf[..n]);
        if self.watch.restarted(
            Instant::now(),
            self.client.discarded_bytes(),
            self.client.undecided_bytes(),
        ) {
            self.restarted = true;
        }
        Ok(out.events)
    }

    /// The display ended the session and said why (this computer was removed).
    fn check_refused(&self) -> Result<(), LinkError> {
        match self.client.phase() {
            Phase::Refused(reason) => Err(LinkError::Refused(reason)),
            _ => Ok(()),
        }
    }

    /// Sends one complete snapshot per second until the link fails, the
    /// observer asks to stop, a sleep/wake gap requires a fresh session, or
    /// the display restarts.
    pub fn serve(
        &mut self,
        collectors: &mut Collectors,
        clock: &dyn Fn() -> u64,
        wall: &dyn Fn() -> u64,
        observer: &mut dyn ServeObserver,
    ) -> Result<ServeEnd, LinkError> {
        let mut next = Instant::now();
        let (mut last_wall, mut last_mono) = (wall(), clock());
        loop {
            let (wall_now, mono_now) = (wall(), clock());
            // The pacing `Instant` stops while the Mac sleeps; the wall clock
            // and the sleep-inclusive monotonic clock do not.
            if slept(last_wall, wall_now) || slept(last_mono, mono_now) {
                // The Mac slept: whatever the display saw is stale and the
                // USB link may have been reset. No rate may span the sleep and
                // no cached sample may be re-sent as current: start over with
                // a new session and freshly read sources.
                collectors.on_wake();
                return Ok(ServeEnd::Resync);
            }
            (last_wall, last_mono) = (wall_now, mono_now);
            // Also a refusal that arrived right behind the reply that opened
            // the session, or while a command waited: nothing more is sent.
            self.check_refused()?;
            let collected = collectors.collect(mono_now);
            self.client
                .set_local_offset_minutes(platform::time::local_offset_minutes());
            let frame = self
                .client
                .snapshot(&collected.snapshot, Some(utc_ms()))
                .ok_or(LinkError::Timeout("sending: the link is no longer paired"))?;
            self.port.write_all(&frame)?;
            observer.on_snapshot(&collected);
            next = following_deadline(next, Instant::now());
            while Instant::now() < next {
                if self.restarted {
                    return Ok(ServeEnd::DisplayRestarted);
                }
                match observer.poll() {
                    ServeAction::Continue => {}
                    ServeAction::Stop => return Ok(ServeEnd::Stopped),
                    ServeAction::Command(operation) => {
                        let result = self.command(operation);
                        let done = matches!(
                            result,
                            Ok(CommandResult::Applied | CommandResult::AlreadyApplied)
                        );
                        observer.on_command(operation, result);
                        self.check_refused()?;
                        if done {
                            match operation {
                                CommandOperation::Unpair => return Ok(ServeEnd::Unpaired),
                                // The board restarts 300 ms after it replies.
                                CommandOperation::CalibrationReset => {
                                    return Ok(ServeEnd::CalibrationReset)
                                }
                            }
                        }
                        // The command may have taken seconds: restart the pace.
                        next = Instant::now();
                        (last_wall, last_mono) = (wall(), clock());
                    }
                }
                let wait = next.saturating_duration_since(Instant::now());
                self.read_events(wait.min(Duration::from_millis(100)))?;
                self.check_refused()?;
                if self.restarted {
                    return Ok(ServeEnd::DisplayRestarted);
                }
            }
        }
    }

    /// Sends a command and waits for its reply, retrying with the same
    /// identity so a lost frame cannot apply it twice.
    pub fn command(&mut self, operation: CommandOperation) -> Result<CommandResult, LinkError> {
        self.check_refused()?;
        let (identity, frame) = self
            .client
            .command(operation)
            .ok_or(LinkError::Timeout("sending: the link is not paired"))?;
        self.port.write_all(&frame)?;
        for _attempt in 0..5 {
            let deadline = Instant::now() + Duration::from_secs(1);
            while Instant::now() < deadline {
                for event in self.read_events(Duration::from_millis(100))? {
                    if let Event::CommandReply {
                        command_identity,
                        result,
                        ..
                    } = event
                    {
                        if command_identity == identity {
                            return Ok(result);
                        }
                    }
                }
                self.check_refused()?;
                if self.restarted {
                    return Err(LinkError::Timeout(
                        "waiting for the command reply: the display restarted",
                    ));
                }
            }
            if let Some(retry) = self.client.retry_command(identity, operation) {
                self.port.write_all(&retry)?;
            }
        }
        Err(LinkError::Timeout("waiting for the command reply"))
    }
}

fn sleep_cancellable(total: Duration, cancel: &mut dyn FnMut() -> bool) -> Result<(), LinkError> {
    let end = Instant::now() + total;
    while Instant::now() < end {
        if cancel() {
            return Err(LinkError::Cancelled);
        }
        sleep(
            end.saturating_duration_since(Instant::now())
                .min(Duration::from_millis(50)),
        );
    }
    Ok(())
}

/// Why [`Link::serve`] returned without an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServeEnd {
    Stopped,
    /// A sleep/wake gap: reconnect with a fresh session.
    Resync,
    /// The display accepted an unpair.
    Unpaired,
    /// The display accepted a calibration reset and restarts into guided
    /// touch calibration, where it may not answer a Hello for minutes:
    /// reconnect with a fresh session, patiently.
    CalibrationReset,
    /// Text arrived in a live session: the board restarted (reset button,
    /// crash, watchdog) and is back in its console, so it is no longer
    /// listening to frames. Reconnect with a fresh session.
    DisplayRestarted,
}

pub enum ServeAction {
    Continue,
    Stop,
    Command(CommandOperation),
}

/// The caller's view of a running session.
pub trait ServeObserver {
    /// Called after each snapshot was written.
    fn on_snapshot(&mut self, collected: &Collected);
    /// Polled about every 100 ms between snapshots.
    fn poll(&mut self) -> ServeAction {
        ServeAction::Continue
    }
    fn on_command(
        &mut self,
        _operation: CommandOperation,
        _result: Result<CommandResult, LinkError>,
    ) {
    }
}

/// All metric groups (see [`crate::groups`]), kept across reconnects so rates
/// stay continuous (except across a sleep: see [`Collectors::on_wake`]).
pub struct Collectors {
    groups: Vec<Box<dyn Group>>,
}

/// One second of every wire group, plus what the status summary and the CLI
/// report about it.
pub struct Collected {
    pub snapshot: Snapshot,
    report: Report,
}

impl Collectors {
    pub fn new(provider: Box<dyn WifiContextProvider>) -> Self {
        Self::from_groups(groups::all(provider))
    }

    /// Collectors over given groups (tests use fakes).
    pub(crate) fn from_groups(groups: Vec<Box<dyn Group>>) -> Self {
        Self { groups }
    }

    /// The Mac slept: every rate re-baselines and every cached slow source
    /// is read again before the next snapshot (`Collector::on_wake`).
    pub fn on_wake(&mut self) {
        for group in &mut self.groups {
            group.wake();
        }
    }

    pub fn collect(&mut self, now_ms: u64) -> Collected {
        // The CPU group overwrites this placeholder.
        let mut snapshot = Snapshot::new(CpuSnapshot {
            availability: Availability::TemporarilyUnavailable,
            utilization_per_mille: 0,
            source_age_ms: 0,
            freshness: Freshness::Fresh,
            configuration_revision: 0,
        });
        let mut report = Report::default();
        for group in &mut self.groups {
            group.collect_into(now_ms, &mut snapshot, &mut report);
        }
        Collected { snapshot, report }
    }
}

impl Collected {
    /// Per-metric-group availability, for the status summary.
    pub fn group_availability(&self) -> Vec<(&'static str, Availability)> {
        self.report.group_availability()
    }

    /// The foreground CLI's per-second report. States and numbers only:
    /// never a path, process name, MAC address, SSID or BSSID.
    pub fn log_lines(&self, drops: Option<String>) -> Vec<String> {
        self.report.log_lines(drops)
    }
}

fn protocol_error(error: protocol::Error) -> LinkError {
    LinkError::Io(io::Error::new(
        io::ErrorKind::InvalidData,
        format!("encode failed: {error:?}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use metrics::battery::{BatteryChargeReading, BatteryState};
    use metrics::network::NetworkCollector;
    use metrics::wifi_context::ContextAvailability;
    use platform::agents::AgentsCollector;
    use platform::battery::BatteryCollector;
    use platform::cpu::CpuCollector;
    use platform::ram::RamCollector;
    use platform::storage::StorageCollector;
    use protocol::AssociationContext;

    const BOOT_TEXT: &[u8] = b"ESP-ROM:esp32-20220101\r\nBuild:Jan  1 2022\r\nrst:0x1 (POWERON_RESET),boot:0x13 (SPI_FAST_FLASH_BOOT)\r\nconfigsip: 0, SPIWP:0xee\r\nI (29) boot: ESP-IDF v5.4 2nd stage bootloader\r\nI (29) boot: compile time Jan  1 2022 00:00:00\r\nI (190) boot: Loaded app from partition at offset 0x10000\r\nI (320) fw.main: CYD System Monitor starting\r\n";

    /// Feeds `bytes` to a client the way `Link::read_events` does and says
    /// whether the watch calls it a restart.
    fn restarted_after(
        watch: &mut TextWatch,
        client: &mut HostClient,
        bytes: &[u8],
        now: Instant,
    ) -> bool {
        client.receive_at(bytes, now);
        watch.restarted(now, client.discarded_bytes(), client.undecided_bytes())
    }

    fn live_client() -> HostClient {
        HostClient::new([1; 16], None, 123_456, [2; 16])
    }

    #[test]
    fn boot_text_is_a_restart_whole_or_in_pieces_but_a_few_corrupted_bytes_are_not() {
        let t0 = Instant::now();
        assert!(
            BOOT_TEXT.len() >= 2 * RESTART_BYTES,
            "boot text is well over the bar"
        );

        let (mut client, mut watch) = (live_client(), TextWatch::new(0));
        assert!(restarted_after(&mut watch, &mut client, BOOT_TEXT, t0));

        // However the UART chunks it, within the window.
        let (mut client, mut watch) = (live_client(), TextWatch::new(0));
        let mut hit = false;
        for (i, chunk) in BOOT_TEXT.chunks(7).enumerate() {
            hit |= restarted_after(
                &mut watch,
                &mut client,
                chunk,
                t0 + Duration::from_millis(10 * i as u64),
            );
        }
        assert!(hit);

        // A few bytes of line noise, then a clean frame: nothing.
        let (mut client, mut watch) = (live_client(), TextWatch::new(0));
        for noise in [&b"\xff\x00\x13"[..], b"\x80\x81\x82\x83\x84", b"zz"] {
            assert!(!restarted_after(&mut watch, &mut client, noise, t0));
        }
        // Even fifty such bytes in one window stay under the bar...
        assert!(!restarted_after(&mut watch, &mut client, &[0xAA; 50], t0));
        // ...and corruption spread over a long session never adds up.
        for second in 1..200u64 {
            let at = t0 + Duration::from_secs(3 * second);
            assert!(!restarted_after(&mut watch, &mut client, &[0xAA; 50], at));
        }
        assert!(client.discarded_bytes() > 10 * RESTART_BYTES);
    }

    #[test]
    fn text_waiting_undecided_in_the_framer_counts_before_it_is_ever_dropped() {
        // `07 fe` reads as the length of a 2,046-byte frame: the text behind
        // it is neither a frame nor discarded, it just sits in the buffer.
        let t0 = Instant::now();
        let (mut client, mut watch) = (live_client(), TextWatch::new(0));
        let mut text = vec![0x07, 0xfe];
        text.extend(BOOT_TEXT);
        client.receive_at(&text, t0);
        assert_eq!(client.discarded_bytes(), 0);
        assert!(client.undecided_bytes() > RESTART_BYTES);
        assert!(watch.restarted(t0, client.discarded_bytes(), client.undecided_bytes()));
    }

    #[test]
    fn no_frame_the_board_sends_in_a_live_session_comes_near_the_bar() {
        use protocol::{encode_control, CommandReplyBody, ControlBody, Envelope, MessageType};
        let envelope = |kind| Envelope {
            major: 1,
            minor: 255,
            kind,
            session: [0xFF; 16],
            sequence: u32::MAX,
            utc_ms: Some(u64::MAX),
            utc_uncertainty_ms: Some(u32::MAX),
            local_offset_minutes: Some(-720),
        };
        let reply = encode_control(
            &envelope(MessageType::CommandReply),
            &ControlBody::CommandReply(CommandReplyBody {
                command_identity: u32::MAX,
                operation: CommandOperation::CalibrationReset,
                result: CommandResult::AlreadyApplied,
            }),
        )
        .unwrap();
        let error =
            encode_control(&envelope(MessageType::Error), &ControlBody::Error(vec![4])).unwrap();
        // A frame still arriving is counted as undecided, with up to a few
        // stray bytes beside it: that must stay well under the bar.
        assert!(
            reply.len().max(error.len()) + 16 < RESTART_BYTES,
            "{} / {}",
            reply.len(),
            error.len()
        );
    }

    #[test]
    fn snapshots_that_fall_behind_are_not_made_up_in_a_burst() {
        let t0 = Instant::now();
        // On time: the schedule holds, with no drift.
        assert_eq!(
            following_deadline(t0, t0 + Duration::from_millis(40)),
            t0 + SNAPSHOT_PERIOD
        );
        // Two periods late: one period from now, not three snapshots at once.
        let now = t0 + Duration::from_secs(5);
        assert_eq!(following_deadline(t0, now), now + SNAPSHOT_PERIOD);
        // Exactly one period late is also not "due immediately".
        let now = t0 + SNAPSHOT_PERIOD;
        assert_eq!(following_deadline(t0, now), now + SNAPSHOT_PERIOD);
    }

    #[test]
    fn a_gap_on_either_clock_means_the_mac_slept() {
        assert!(!slept(10_000, 11_000));
        assert!(!slept(10_000, 10_000 + 6_000), "a late tick is not a sleep");
        assert!(slept(10_000, 10_000 + 6_001));
        assert!(!slept(10_000, 9_000), "a clock set back is not a sleep");
    }

    /// Every slow source and rate of the real collectors, over fakes: a
    /// simulated two-hour sleep (a monotonic jump plus the wake `serve`
    /// reports) never lets a pre-sleep reading through as current.
    #[test]
    fn a_simulated_sleep_restarts_every_rate_and_refreshes_or_ages_every_cached_source() {
        use metrics::battery::ChargeProbe;
        use metrics::network::{
            InterfaceCounters, InterfaceInfo, LinkKind, NetworkSystem, SystemView,
        };
        use metrics::storage::{DiskCounters, StorageCapacityReading};
        use metrics::wifi_context::{
            AssociationContext as Context, ContextTracker, TrackerProvider, WifiBand,
        };
        use metrics::CpuTicks;
        use std::cell::Cell;
        use std::rc::Rc;
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::{Arc, Mutex};

        static CPU_READS: AtomicU32 = AtomicU32::new(0);
        fn ticks() -> Option<CpuTicks> {
            let n = u64::from(CPU_READS.fetch_add(1, Ordering::SeqCst));
            Some(CpuTicks {
                user: 10 * n,
                system: 0,
                idle: 90 * n,
                nice: 0,
            })
        }
        struct Wifi(u64);
        impl NetworkSystem for Wifi {
            fn read(&mut self) -> Option<SystemView> {
                self.0 += 1_000;
                Some(SystemView {
                    interfaces: vec![InterfaceInfo {
                        name: "en0".into(),
                        index: 6,
                        kind: LinkKind::Wifi,
                        up_running: true,
                        link_active: true,
                        station: Some([2, 0, 0, 0, 0, 6]),
                        counters: Some(InterfaceCounters {
                            rx_bytes: self.0,
                            tx_bytes: self.0,
                        }),
                    }],
                    default_routes: vec![metrics::network::DefaultRoute {
                        interface: "en0".into(),
                        scoped: false,
                    }],
                })
            }
        }
        // After the sleep the charge and process listing fail; capacity works.
        let awake = Rc::new(Cell::new(true));
        let (charge_ok, scan_ok) = (awake.clone(), awake.clone());
        let capacity_reads = Rc::new(Cell::new(0u32));
        let capacity_seen = capacity_reads.clone();
        let mut disk = 0u64;
        let tracker = Arc::new(Mutex::new(ContextTracker::default()));
        let mut collectors = Collectors::from_groups(vec![
            Box::new(CpuCollector::with_source(ticks)),
            Box::new(RamCollector::new()),
            Box::new(StorageCollector::with_sources(
                Box::new(move || {
                    capacity_seen.set(capacity_seen.get() + 1);
                    Some(StorageCapacityReading {
                        total_bytes: 500,
                        available_bytes: 200,
                    })
                }),
                Box::new(move || {
                    disk += 4_096;
                    Some(vec![(
                        "disk0".into(),
                        DiskCounters {
                            read_bytes: disk,
                            write_bytes: disk,
                        },
                    )])
                }),
            )),
            Box::new(BatteryCollector::with_sources(
                Box::new(move || {
                    if charge_ok.get() {
                        ChargeProbe::Battery(BatteryChargeReading {
                            per_mille: 800,
                            state: BatteryState::Discharging,
                            time_remaining_min: Some(120),
                        })
                    } else {
                        ChargeProbe::Failed
                    }
                }),
                Box::new(|| Some("Battery Power".into())),
                Arc::new(|| Ok(metrics::battery::PowerProfile::NoBattery)),
            )),
            Box::new(AgentsCollector::with_source(
                Box::new(move || scan_ok.get().then(Vec::new)),
                501,
                "/Users/tester".into(),
            )),
            Box::new(NetworkCollector::new(
                Box::new(Wifi(0)),
                Box::new(TrackerProvider(tracker.clone())),
            )),
        ]);
        tracker.lock().unwrap().on_context(
            Context {
                availability: ContextAvailability::Available,
                band: Some(WifiBand::Ghz2_4),
                channel: Some(6),
                ssid: Some(b"CYD".to_vec()),
                bssid: None,
            },
            0,
            1_000,
        );
        collectors.collect(1_000);
        let before = collectors.collect(2_000).snapshot;
        assert_eq!(before.cpu.availability, Availability::Available);
        let storage = before.storage.clone().unwrap();
        assert_eq!(storage.io_availability, Availability::Available);
        assert_eq!(
            before.network.as_ref().unwrap().traffic_availability,
            Availability::Available
        );
        assert_eq!(before.battery.clone().unwrap().charge_age_ms, 1_000);
        assert_eq!(
            before.agents.as_ref().unwrap().availability,
            Availability::Available
        );
        assert_eq!(
            (
                before.network.as_ref().unwrap().context_availability,
                before.network.as_ref().unwrap().context_age_ms
            ),
            (AssociationContext::Available, 1_000)
        );

        // Two hours asleep: the daemon's clock jumps by the sleep.
        awake.set(false);
        collectors.on_wake();
        let after = collectors.collect(2_000 + 7_200_000).snapshot;
        // No rate is averaged across the sleep.
        assert_eq!(after.cpu.availability, Availability::TemporarilyUnavailable);
        let storage = after.storage.clone().unwrap();
        assert_eq!(
            storage.io_availability,
            Availability::TemporarilyUnavailable
        );
        assert_eq!(
            after.network.as_ref().unwrap().traffic_availability,
            Availability::TemporarilyUnavailable
        );
        // Capacity was read again; the charge re-read failed, so the 80% from
        // before the sleep carries its full age and the display shows it stale.
        assert_eq!((capacity_reads.get(), storage.capacity_age_ms), (2, 0));
        let battery = after.battery.clone().unwrap();
        assert_eq!(
            (battery.charge_per_mille, battery.charge_age_ms),
            (800, 7_201_000)
        );
        // The failed rescan leaves presence past its retention: an error.
        assert_eq!(
            after.agents.as_ref().unwrap().availability,
            Availability::Error
        );
        // The context from before the sleep is dropped, not re-sent as fresh.
        assert_eq!(
            after.network.as_ref().unwrap().context_availability,
            AssociationContext::Error
        );
        assert!(
            after.network.as_ref().unwrap().ssid.is_empty()
                && after.network.as_ref().unwrap().channel == 0
        );
    }
}
