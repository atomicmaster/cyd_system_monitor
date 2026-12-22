// SPDX-License-Identifier: GPL-3.0-only

//! Runs the real daemon logic against the real firmware `HostLink` (the
//! `link_cli` scripted device built by `./dev check firmware`), with sockets,
//! lock and identity in temp directories and an injectable clock. Nothing here
//! touches a real serial port, the user's directories or launchd.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hostcore::control::{request, simple_request};
use hostcore::daemon::{Clock, Daemon, DaemonConfig, PortDiscovery, PortOpener, StartError};
use hostcore::hooks::{HookReport, HooksProbe};
use hostcore::identity::Identity;
use hostcore::link::{Channel, ConnectOptions, Link, LinkError, Progress};
use hostcore::logging::Logger;
use platform::ipc::Stream;
use protocol::{decode, Message, MessageType};
use protocol::{CommandOperation, CommandResult};
use transport::client::Refusal;

const PORT: &str = "/dev/cu.usbserial-FAKE";

fn link_cli() -> PathBuf {
    if let Ok(path) = std::env::var("CYD_LINK_CLI") {
        return path.into();
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../firmware/domain/tests/build/link_cli")
        .with_extension(std::env::consts::EXE_EXTENSION)
}

struct DeviceProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    inbox: VecDeque<u8>,
    paired: bool,
    seen: bool,
    phase: u32,
    /// The `hosts=` field: the remembered computers' labels, in hex.
    hosts: String,
    pushes: u64,
    /// The board's UART: `false` is the ASCII dev console (frames are text
    /// to it), `true` once it has seen a `CYD:LINK` line, until a reset.
    link_mode: bool,
    /// The console's line buffer.
    line: Vec<u8>,
}

/// What a board prints while it boots: far more than a few stray bytes.
const BOOT_TEXT: &[u8] = b"ESP-ROM:esp32-20220101\r\nBuild:Jan  1 2022\r\nrst:0x1 (POWERON_RESET),boot:0x13 (SPI_FAST_FLASH_BOOT)\r\nconfigsip: 0, SPIWP:0xee\r\nI (29) boot: ESP-IDF v5.4 2nd stage bootloader\r\nI (29) boot: compile time Jan  1 2022 00:00:00\r\nI (190) boot: Loaded app from partition at offset 0x10000\r\nI (320) fw.main: CYD System Monitor starting\r\n";

impl Drop for DeviceProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn from_hex(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl DeviceProcess {
    fn command(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").unwrap();
        loop {
            let mut reply = String::new();
            assert!(
                self.stdout.read_line(&mut reply).unwrap() > 0,
                "link_cli exited"
            );
            let reply = reply.trim();
            if let Some(hex) = reply.strip_prefix("OUT ") {
                self.inbox.extend(from_hex(hex));
            } else if let Some(rest) = reply.strip_prefix("STATE ") {
                let field = |name: &str| {
                    rest.split_whitespace()
                        .find_map(|kv| kv.strip_prefix(&format!("{name}=")))
                        .unwrap()
                };
                self.paired = field("paired") == "1";
                self.seen = field("seen") == "1";
                self.phase = field("phase").parse().unwrap();
                self.hosts = field("hosts").into();
                return;
            }
        }
    }

    /// The board restarts: a new link state machine over the same flash, the
    /// console back in text mode, and whatever it printed so far gone.
    fn reset(&mut self, boot_text: bool) {
        self.command("REBOOT");
        self.inbox.clear();
        self.link_mode = false;
        self.line.clear();
        if boot_text {
            self.inbox.extend(BOOT_TEXT);
        }
    }

    /// A write from the Host: console text until `CYD:LINK`, frames after it.
    fn host_bytes(&mut self, device: &FakeDevice, bytes: &[u8]) {
        for (at, &byte) in bytes.iter().enumerate() {
            if self.link_mode {
                self.frames(device, &bytes[at..]);
                return;
            }
            if byte == b'\n' || byte == b'\r' {
                if self.line == b"CYD:LINK" {
                    self.link_mode = true;
                } else if !self.line.is_empty() {
                    self.inbox
                        .extend(b"W (4000) fw.dev_console: unrecognized dev console line\r\n");
                }
                self.line.clear();
            } else if self.line.len() < 127 {
                self.line.push(byte);
            } else {
                self.line.clear(); // overlong: dropped, like the firmware
            }
        }
    }

    fn frames(&mut self, device: &FakeDevice, bytes: &[u8]) {
        if let Ok(Message::Control(envelope, _)) = decode(bytes) {
            device.received.lock().unwrap().push(envelope.kind);
            if envelope.kind == MessageType::Pair
                && device
                    .lose_pairs
                    .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                    .is_ok()
            {
                return; // lost on the wire
            }
        }
        self.pushes += 1;
        self.command(&format!("PUSH {}", to_hex(bytes)));
    }
}

/// The scripted display: one persistent firmware instance (its pairing
/// survives a replug, like the board's flash) that can be plugged in or out.
struct FakeDevice {
    process: Mutex<DeviceProcess>,
    plugged: AtomicBool,
    generation: AtomicU64,
    /// A board stuck in guided calibration: it hears nothing and answers
    /// nothing until released.
    deaf: AtomicBool,
    /// How many Pair frames to lose on the wire.
    lose_pairs: AtomicU32,
    /// How many reads come back empty before anything is delivered (a reply
    /// that takes a moment, as on a real UART).
    quiet_reads: AtomicU32,
    /// The control messages the board's link received, in order.
    received: Mutex<Vec<MessageType>>,
    /// Console bytes that survive a reset (a line buffer holding junk).
    leftover: Mutex<Vec<u8>>,
}

impl FakeDevice {
    fn new() -> Arc<FakeDevice> {
        let path = link_cli();
        assert!(
            path.exists(),
            "{} is missing: run `./dev check firmware` (or set CYD_LINK_CLI) first",
            path.display()
        );
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn link_cli");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Arc::new(FakeDevice {
            process: Mutex::new(DeviceProcess {
                child,
                stdin,
                stdout,
                inbox: VecDeque::new(),
                paired: false,
                seen: false,
                phase: 0,
                hosts: String::new(),
                pushes: 0,
                link_mode: false,
                line: Vec::new(),
            }),
            plugged: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            deaf: AtomicBool::new(false),
            lose_pairs: AtomicU32::new(0),
            quiet_reads: AtomicU32::new(0),
            received: Mutex::new(Vec::new()),
            leftover: Mutex::new(Vec::new()),
        })
    }

    /// The board restarts by itself (a crash, a watchdog, the touch UI).
    fn reboot(&self) {
        self.process.lock().unwrap().reset(true);
    }

    /// What opening the serial port does: the bridge toggles DTR/RTS and the
    /// board restarts.
    fn reset_on_open(&self) {
        let mut p = self.process.lock().unwrap();
        p.reset(true);
        p.line.extend(self.leftover.lock().unwrap().iter());
    }

    fn set_deaf(&self, deaf: bool) {
        self.deaf.store(deaf, Ordering::SeqCst);
    }

    fn link_mode(&self) -> bool {
        self.process.lock().unwrap().link_mode
    }

    fn phase(&self) -> u32 {
        self.process.lock().unwrap().phase
    }

    fn received(&self, kind: MessageType) -> usize {
        self.received
            .lock()
            .unwrap()
            .iter()
            .filter(|&&k| k == kind)
            .count()
    }

    fn plug(&self) {
        self.plugged.store(true, Ordering::SeqCst);
    }

    fn unplug(&self) {
        self.plugged.store(false, Ordering::SeqCst);
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// The touch confirmation on the display.
    fn confirm(&self, accept: bool) {
        self.process
            .lock()
            .unwrap()
            .command(&format!("CONFIRM {}", u8::from(accept)));
    }

    /// The Operator removes the last connected computer by touch.
    fn forget_latest(&self) {
        self.process.lock().unwrap().command("FORGET 0");
    }

    fn hosts(&self) -> String {
        self.process.lock().unwrap().hosts.clone()
    }

    fn state(&self) -> (bool, bool, u64) {
        let p = self.process.lock().unwrap();
        (p.paired, p.seen, p.pushes)
    }
}

struct FakeChannel {
    device: Arc<FakeDevice>,
    generation: u64,
}

impl FakeChannel {
    fn check(&self) -> io::Result<()> {
        if self.device.generation.load(Ordering::SeqCst) != self.generation {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "unplugged"));
        }
        Ok(())
    }
}

impl Channel for FakeChannel {
    fn read_timeout(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.check()?;
        let quiet = self
            .device
            .quiet_reads
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok();
        let mut p = self.device.process.lock().unwrap();
        if quiet || p.inbox.is_empty() || self.device.deaf.load(Ordering::SeqCst) {
            drop(p);
            std::thread::sleep(timeout.min(Duration::from_millis(20)));
            return Ok(0);
        }
        let n = buf.len().min(p.inbox.len());
        for slot in buf.iter_mut().take(n) {
            *slot = p.inbox.pop_front().unwrap();
        }
        Ok(n)
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.check()?;
        if self.device.deaf.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut p = self.device.process.lock().unwrap();
        p.host_bytes(&self.device, bytes);
        Ok(())
    }
}

/// A handle the daemon config can own.
#[derive(Clone)]
struct Handle(Arc<FakeDevice>);

impl PortOpener for Handle {
    fn open(&self, _path: &str) -> io::Result<Box<dyn Channel>> {
        if !self.0.plugged.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no such device"));
        }
        self.0.reset_on_open();
        Ok(Box::new(FakeChannel {
            device: self.0.clone(),
            generation: self.0.generation.load(Ordering::SeqCst),
        }))
    }
}

impl PortDiscovery for Handle {
    fn candidates(&self) -> Vec<String> {
        if self.0.plugged.load(Ordering::SeqCst) {
            vec![PORT.into()]
        } else {
            vec![]
        }
    }

    fn exists(&self, path: &str) -> bool {
        self.0.plugged.load(Ordering::SeqCst) && path == PORT
    }
}

struct Rig {
    dir: PathBuf,
    device: Arc<FakeDevice>,
    clock: Clock,
    daemon: Option<Daemon>,
}

fn temp_dir(name: &str) -> PathBuf {
    // `sun_path` is short on macOS: keep the run directory path small.
    let base = if cfg!(unix) {
        "/tmp".into()
    } else {
        std::env::temp_dir()
    };
    let dir = base.join(format!("cyd-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn config(dir: &Path, device: &Arc<FakeDevice>, clock: &Clock) -> DaemonConfig {
    DaemonConfig {
        run_dir: dir.join("run"),
        state_dir: dir.join("state"),
        port: None,
        opener: Arc::new(Handle(device.clone())),
        discovery: Arc::new(Handle(device.clone())),
        clock: clock.clone(),
        boot_wait: Duration::from_millis(10),
        retry_wait: Duration::from_millis(50),
        handshake_deadline: Duration::from_secs(20),
        handshake_retry: Duration::from_millis(150),
        link_settle: Duration::from_millis(5),
        logger: Arc::new(Logger::Null),
        hooks: None,
        hooks_interval: Duration::from_secs(60),
    }
}

impl Rig {
    fn new(name: &str) -> Rig {
        Rig::with_config(name, |_| {})
    }

    fn with_hooks(name: &str, hooks: Option<Arc<dyn HooksProbe>>, hooks_interval: Duration) -> Rig {
        Rig::with_config(name, |config| {
            config.hooks = hooks;
            config.hooks_interval = hooks_interval;
        })
    }

    fn with_config(name: &str, tweak: impl FnOnce(&mut DaemonConfig)) -> Rig {
        let dir = temp_dir(name);
        let device = FakeDevice::new();
        let clock = Clock::new();
        let mut config = config(&dir, &device, &clock);
        tweak(&mut config);
        let daemon = Daemon::start(config).expect("daemon starts");
        Rig {
            dir,
            device,
            clock,
            daemon: Some(daemon),
        }
    }

    fn run_dir(&self) -> PathBuf {
        self.dir.join("run")
    }

    fn ask(&self, line: &str) -> String {
        request(&self.run_dir(), line, Duration::from_secs(10)).expect("daemon answers")
    }

    fn status(&self) -> String {
        self.ask(&simple_request("status"))
    }

    /// Polls `status` until `check` accepts it.
    fn wait_status(&self, what: &str, check: impl Fn(&str) -> bool) -> String {
        self.wait_status_for(Duration::from_secs(15), what, check)
    }

    fn wait_status_for(
        &self,
        within: Duration,
        what: &str,
        check: impl Fn(&str) -> bool,
    ) -> String {
        let end = Instant::now() + within;
        loop {
            let status = self.status();
            if check(&status) {
                return status;
            }
            assert!(
                Instant::now() < end,
                "timed out waiting for {what}; last status: {status}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn pair(&self) {
        self.device.plug();
        self.wait_status("pairing_required", |s| {
            field(s, "state") == "pairing_required"
        });
        assert!(self
            .ask(&simple_request("pair_start"))
            .contains("\"ok\":true"));
        self.wait_status("a matching code", |s| field(s, "pairing_code") != "null");
        self.device.confirm(true);
        self.wait_status("paired_connected", |s| {
            field(s, "state") == "paired_connected"
        });
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            daemon.shutdown();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The raw JSON value after `"key":` (strings unquoted), `""` when absent.
fn field<'a>(json: &'a str, key: &str) -> &'a str {
    let Some(at) = json.find(&format!("\"{key}\":")) else {
        return "";
    };
    let rest = &json[at + key.len() + 3..];
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    rest[..end].trim_matches('"')
}

fn number(json: &str, key: &str) -> u64 {
    field(json, key)
        .parse()
        .unwrap_or_else(|_| panic!("{key} in {json}"))
}

#[test]
fn status_reports_every_link_state_from_no_device_to_paired() {
    let rig = Rig::new("status");
    let status = rig.status();
    assert!(status.contains("\"ok\":true"), "{status}");
    assert_eq!(field(&status, "state"), "no_device");
    assert_eq!(number(&status, "pid"), u64::from(std::process::id()));
    assert_eq!(field(&status, "provider"), "never_connected");
    assert_eq!(field(&status, "availability"), "not_requested");
    assert_eq!(field(&status, "permission"), "null");
    assert_eq!(field(&status, "pairing_identity"), "null");
    assert!(status.contains("\"metrics\":{}"), "{status}");
    assert_eq!(
        rig.ask(&simple_request("monitors")),
        "{\"v\":1,\"ok\":true,\"cmd\":\"monitors\",\"monitors\":[]}"
    );

    // A display appears but this Mac is not paired with it: it is not touched
    // until pairing is asked for.
    rig.device.plug();
    let status = rig.wait_status("pairing_required", |s| {
        field(s, "state") == "pairing_required"
    });
    assert_eq!(field(&status, "port"), PORT);
    assert_eq!(number(&status, "sessions"), 0);
    assert!(rig.ask(&simple_request("monitors")).contains(PORT));

    assert!(rig
        .ask(&simple_request("pair_start"))
        .contains("\"ok\":true"));
    let status = rig.wait_status("a matching code", |s| field(s, "pairing_code") != "null");
    assert_eq!(field(&status, "pairing_code").len(), 6);
    assert_eq!(field(&status, "state"), "pairing_required");

    rig.device.confirm(true);
    let status = rig.wait_status("snapshots", |s| {
        field(s, "state") == "paired_connected" && field(s, "snapshots") != "0"
    });
    assert_eq!(field(&status, "pairing_identity").len(), 8);
    assert_eq!(field(&status, "pairing_code"), "null");
    for group in ["cpu", "ram", "storage", "agents", "network"] {
        assert!(
            status.contains(&format!("\"{group}\":\"")),
            "{group} in {status}"
        );
    }
    assert_ne!(field(&status, "last_snapshot_utc_ms"), "null");
    assert!(number(&status, "last_snapshot_age_ms") < 5_000);
    let (paired, seen, _) = rig.device.state();
    assert!(paired && seen, "the display saw a snapshot");

    // Pairing again is refused while paired.
    assert!(rig
        .ask(&simple_request("pair_start"))
        .contains("already_paired"));
}

#[test]
fn a_second_daemon_is_refused_while_the_first_runs_and_allowed_after() {
    let rig = Rig::new("second");
    let device = FakeDevice::new();
    let clock = Clock::new();
    match Daemon::start(config(&rig.dir, &device, &clock)) {
        Err(StartError::AlreadyRunning { pid }) => {
            assert_eq!(pid, Some(std::process::id()));
            assert!(StartError::AlreadyRunning { pid }
                .to_string()
                .contains("already owns the display's serial port"));
        }
        Err(other) => panic!("unexpected error {other}"),
        Ok(_) => panic!("a second daemon must be refused"),
    }
    // The first is undisturbed.
    assert!(rig.status().contains("\"ok\":true"));
    let mut rig = rig;
    rig.daemon.take().unwrap().shutdown();
    assert!(Daemon::start(config(&rig.dir, &device, &clock))
        .map(Daemon::shutdown)
        .is_ok());
}

fn send_provider(stream: &mut Stream, lines: &[&str]) {
    for line in lines {
        stream.write_all(line.as_bytes()).unwrap();
        stream.write_all(b"\n").unwrap();
    }
}

const HELLO: &str = r#"{"v":1,"type":"hello","provider":"it","provider_version":"1"}"#;
const PERMISSION: &str = r#"{"v":1,"type":"permission_status","seq":1,"status":"granted"}"#;
const CONTEXT: &str = r#"{"v":1,"type":"context","seq":2,"t_ms":1000,"age_ms":0,"availability":"available","band":"5","channel":36,"ssid_hex":"74657374","bssid":"aa:bb:cc:dd:ee:ff"}"#;

#[test]
fn provider_context_degrades_to_error_after_15_s_of_silence_or_disconnect() {
    let rig = Rig::new("provider");
    let connect = |rig: &Rig| Stream::connect(&rig.run_dir(), "wifi-context.sock").unwrap();

    // Silent but connected provider.
    let mut stream = connect(&rig);
    send_provider(&mut stream, &[HELLO, PERMISSION, CONTEXT]);
    let status = rig.wait_status("available context", |s| {
        field(s, "availability") == "available"
    });
    assert_eq!(field(&status, "provider"), "connected");
    assert_eq!(field(&status, "permission"), "granted");
    rig.clock.advance(14_000);
    assert_eq!(
        field(&rig.status(), "availability"),
        "available",
        "still fresh at 14 s"
    );
    rig.clock.advance(2_000);
    let status = rig.status();
    assert_eq!(
        field(&status, "availability"),
        "error",
        "stale at 16 s: {status}"
    );
    assert_eq!(field(&status, "provider"), "connected");
    assert_eq!(
        field(&status, "permission"),
        "granted",
        "last reported state kept"
    );
    // The provider socket receives on the daemon's own (sleep-inclusive)
    // clock, so a context sent after the jump is fresh again.
    send_provider(
        &mut stream,
        &[CONTEXT.replace("\"seq\":2", "\"seq\":3").as_str()],
    );
    rig.wait_status("fresh context after the jump", |s| {
        field(s, "availability") == "available"
    });

    // A provider that goes away: the value ages out the same way, and the
    // daemon carries on.
    let rig2 = Rig::new("provider2");
    let mut stream = connect(&rig2);
    send_provider(&mut stream, &[HELLO, PERMISSION, CONTEXT]);
    rig2.wait_status("available context", |s| {
        field(s, "availability") == "available"
    });
    drop(stream);
    let status = rig2.wait_status("disconnect", |s| field(s, "provider") == "disconnected");
    assert_eq!(field(&status, "availability"), "available");
    rig2.clock.advance(16_000);
    assert_eq!(field(&rig2.status(), "availability"), "error");
    assert!(rig2.ask(&simple_request("status")).contains("\"ok\":true"));

    // A provider that never spoke a valid line is counted, not fatal.
    let mut junk = connect(&rig);
    send_provider(&mut junk, &["garbage"]);
    rig.wait_status("malformed counted", |s| field(s, "malformed") != "0");
}

#[test]
fn closing_and_reopening_status_clients_does_not_disturb_the_snapshot_loop() {
    let rig = Rig::new("clients");
    rig.pair();
    let first = rig.status();
    let (sessions, snapshots) = (number(&first, "sessions"), number(&first, "snapshots"));
    assert_eq!(sessions, 1);
    for round in 0..30 {
        let mut stream = Stream::connect(&rig.run_dir(), "control.sock").unwrap();
        match round % 3 {
            0 => {}                                                    // connect and hang up at once
            1 => stream.write_all(b"{\"v\":1,\"cmd\":\"sta").unwrap(), // half a request
            _ => {
                stream
                    .write_all(simple_request("status").as_bytes())
                    .unwrap();
                stream.write_all(b"\n").unwrap();
                let mut byte = [0u8; 1];
                let _ = stream.read(&mut byte); // read part of the reply, then vanish
            }
        }
    }
    let status = rig.wait_status("further snapshots", |s| {
        number(s, "snapshots") >= snapshots + 3
    });
    assert_eq!(
        number(&status, "sessions"),
        1,
        "no reconnect, no second serial owner"
    );
    assert_eq!(field(&status, "state"), "paired_connected");
}

#[test]
fn unplug_and_replug_resynchronizes_with_a_fresh_session() {
    let rig = Rig::new("replug");
    rig.pair();
    assert_eq!(number(&rig.status(), "sessions"), 1);

    rig.device.unplug();
    let status = rig.wait_status("the loss", |s| field(s, "state") == "no_device");
    assert!(
        status.contains("\"metrics\":{}"),
        "no stale group summary: {status}"
    );
    assert_ne!(
        field(&status, "pairing_identity"),
        "null",
        "the pairing is kept"
    );
    let (_, _, pushes_before) = rig.device.state();

    rig.device.plug();
    let status = rig.wait_status("resync", |s| {
        field(s, "state") == "paired_connected" && number(s, "sessions") == 2
    });
    // No touch was needed (known display) and complete snapshots resumed.
    assert_eq!(field(&status, "pairing_code"), "null");
    rig.wait_status("snapshots on the new session", |s| {
        number(s, "snapshots") > number(&status, "snapshots") + 1
    });
    let (paired, seen, pushes_after) = rig.device.state();
    assert!(paired && seen);
    assert!(
        pushes_after >= pushes_before + 3,
        "hello, pair and snapshots"
    );
}

#[test]
fn sleep_wake_resynchronizes_with_a_fresh_session() {
    let rig = Rig::new("wake");
    rig.pair();
    let before = rig.status();
    assert_eq!(number(&before, "sessions"), 1);
    rig.clock.advance(30_000); // the Mac slept for 30 s
    let status = rig.wait_status("resync after wake", |s| {
        field(s, "state") == "paired_connected" && number(s, "sessions") == 2
    });
    assert_eq!(field(&status, "pairing_code"), "null");
    rig.wait_status("snapshots again", |s| {
        number(s, "snapshots") > number(&status, "snapshots")
    });
}

#[test]
fn unpair_is_explicit_and_forgets_only_the_stored_display() {
    let rig = Rig::new("unpair");
    rig.pair();
    let identity_file = rig.dir.join("state/identity");
    assert!(std::fs::read_to_string(&identity_file)
        .unwrap()
        .contains("device="));
    let reply = rig.ask(&simple_request("unpair"));
    assert!(reply.contains("\"ok\":true"), "{reply}");
    let status = rig.wait_status("unpaired", |s| field(s, "state") == "pairing_required");
    assert_eq!(field(&status, "pairing_identity"), "null");
    let text = std::fs::read_to_string(&identity_file).unwrap();
    assert!(
        text.contains("host=") && !text.contains("device="),
        "host identity kept"
    );
    // Not reconnected on its own; pairing needs an explicit request again.
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(field(&rig.status(), "sessions"), "1");
    // Unpair with no live link says so.
    assert!(rig.ask(&simple_request("unpair")).contains("not_connected"));
}

#[test]
fn the_stop_command_ends_the_daemon_cleanly_and_releases_everything() {
    let mut rig = Rig::new("stop");
    let daemon = rig.daemon.as_ref().unwrap();
    assert!(daemon.is_running());
    assert!(rig.ask(&simple_request("stop")).contains("\"ok\":true"));
    let end = Instant::now() + Duration::from_secs(5);
    while rig.daemon.as_ref().unwrap().is_running() {
        assert!(Instant::now() < end, "the supervisor did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
    rig.daemon.take().unwrap().shutdown();
    for socket in ["control.sock", "wifi-context.sock"] {
        let gone = Stream::connect(&rig.run_dir(), socket).err().unwrap();
        assert_eq!(gone.kind(), io::ErrorKind::NotFound, "{socket}");
    }
    assert!(!hostcore::lock::InstanceLock::is_held(&rig.run_dir()));
}

/// A probe whose answer the test flips, standing in for the CLI's file reads.
struct FlippingProbe(AtomicBool);

impl HooksProbe for FlippingProbe {
    fn check(&self) -> Vec<HookReport> {
        let gone = self.0.load(Ordering::Relaxed);
        vec![HookReport {
            agent: "claude".into(),
            state: if gone { "not_installed" } else { "installed" }.into(),
            detail: None,
            trust: None,
        }]
    }
}

#[test]
fn status_reports_hooks_and_the_periodic_check_notices_drift() {
    let probe = Arc::new(FlippingProbe(AtomicBool::new(false)));
    let rig = Rig::with_hooks("hooks", Some(probe.clone()), Duration::from_millis(50));
    let status = rig.status();
    assert!(
        status.contains(
            "\"hooks\":{\"claude\":{\"state\":\"installed\",\"detail\":null,\"trust\":null}}"
        ),
        "{status}"
    );
    probe.0.store(true, Ordering::Relaxed);
    rig.wait_status("the drift to show", |s| {
        s.contains("\"state\":\"not_installed\"")
    });
}

#[test]
fn status_without_a_probe_has_an_empty_hooks_object() {
    let rig = Rig::new("nohooks");
    assert!(rig.status().ends_with("\"hooks\":{}}}"), "{}", rig.status());
}

fn detail(status: &str) -> &str {
    field(status, "detail")
}

#[test]
fn a_display_that_restarts_mid_session_is_noticed_and_relinked() {
    let rig = Rig::new("restart");
    rig.pair();
    assert_eq!(number(&rig.status(), "sessions"), 1);
    assert!(rig.device.link_mode());

    // The board resets (watchdog, crash, someone's finger on RESET): it is
    // back in its text console, printing its boot log, and hears nothing it
    // is sent as frames.
    rig.device.reboot();
    assert!(!rig.device.link_mode());
    rig.wait_status_for(
        Duration::from_secs(8),
        "a new session after the restart",
        |s| field(s, "state") == "paired_connected" && number(s, "sessions") == 2,
    );
    assert!(rig.device.link_mode(), "the board is linked again");
    let status = rig.wait_status("snapshots on the new session", |s| {
        field(s, "state") == "paired_connected" && field(s, "snapshots") != "0"
    });
    assert_eq!(field(&status, "pairing_code"), "null", "no touch needed");
    let (paired, seen, _) = rig.device.state();
    assert!(paired && seen);
}

#[test]
fn while_a_restarted_display_is_being_reconnected_the_status_says_so() {
    // A long pause before reconnecting leaves time to look at the status.
    let rig = Rig::with_config("restart-detail", |config| {
        config.retry_wait = Duration::from_millis(800);
    });
    rig.pair();
    rig.device.reboot();
    let status = rig.wait_status_for(Duration::from_secs(8), "the restart to show", |s| {
        field(s, "state") != "paired_connected"
    });
    assert!(
        detail(&status).contains("restart"),
        "the detail names the cause: {status}"
    );
    assert!(status.contains("\"metrics\":{}"), "no stale summary");
    // The display is slow to answer (guided calibration): through the whole
    // reconnection the status must not claim a connection or forget why.
    rig.device.set_deaf(true);
    std::thread::sleep(Duration::from_millis(1_200));
    let status = rig.status();
    assert_ne!(field(&status, "state"), "paired_connected", "{status}");
    assert!(detail(&status).contains("restart"), "{status}");
    rig.device.set_deaf(false);
    let status = rig.wait_status("the link to return", |s| {
        field(s, "state") == "paired_connected"
    });
    assert_eq!(field(&status, "detail"), "null", "the reason is cleared");
}

#[test]
fn a_console_line_buffer_holding_junk_does_not_stop_the_board_from_linking() {
    let rig = Rig::new("junk");
    *rig.device.leftover.lock().unwrap() = b"stray bytes".to_vec();
    rig.pair();
    assert!(rig.device.link_mode());
    rig.wait_status("snapshots", |s| field(s, "snapshots") != "0");
}

#[test]
fn a_successful_calibration_reset_ends_the_session_for_reconnection() {
    let rig = Rig::new("calibration");
    rig.pair();
    assert_eq!(number(&rig.status(), "sessions"), 1);
    let reply = rig.ask(&simple_request("reset_calibration"));
    assert!(reply.contains("\"ok\":true"), "{reply}");
    // The board restarts 300 ms after it replies; the Host starts over with a
    // new session without being asked.
    rig.wait_status_for(
        Duration::from_secs(8),
        "a new session after the reset",
        |s| field(s, "state") == "paired_connected" && number(s, "sessions") == 2,
    );
}

#[test]
fn a_display_busy_in_calibration_is_retried_and_not_parked() {
    let rig = Rig::with_config("busy", |config| {
        config.handshake_deadline = Duration::from_millis(600);
    });
    rig.pair();
    // The board is in guided calibration: it answers no Hello for minutes.
    rig.device.set_deaf(true);
    rig.clock.advance(30_000); // the Mac woke: a fresh session is needed
    let status = rig.wait_status_for(
        Duration::from_secs(8),
        "a handshake that gave up once",
        |s| detail(s).contains("did not answer"),
    );
    assert_ne!(
        field(&status, "state"),
        "pairing_required",
        "a paired display is not asked to pair again: {status}"
    );
    // Let it time out several times over: it is never parked.
    std::thread::sleep(Duration::from_millis(1_800));
    let status = rig.status();
    assert_ne!(field(&status, "state"), "pairing_required", "{status}");
    let sessions = number(&status, "sessions");
    assert!(sessions >= 3, "it kept retrying: {status}");
    // Calibration done: the next attempt links again, with no operator action.
    rig.device.set_deaf(false);
    rig.wait_status_for(Duration::from_secs(8), "the link to return", |s| {
        field(s, "state") == "paired_connected"
    });
}

#[test]
fn a_lost_pair_frame_for_a_known_display_restarts_the_handshake() {
    let rig = Rig::new("lost-pair-known");
    rig.pair();
    assert_eq!(rig.device.received(MessageType::Hello), 1);
    // The next connection loses its Pair on the wire.
    rig.device.lose_pairs.store(1, Ordering::SeqCst);
    rig.clock.advance(30_000); // wake: a fresh session
    rig.wait_status_for(Duration::from_secs(8), "the second session", |s| {
        field(s, "state") == "paired_connected" && number(s, "sessions") == 2
    });
    assert!(
        rig.device.received(MessageType::Hello) >= 3,
        "Hello was repeated after the lost Pair"
    );
    assert_eq!(rig.device.lose_pairs.load(Ordering::SeqCst), 0);
}

#[test]
fn a_lost_pair_frame_in_a_first_pairing_is_resent_not_restarted() {
    let rig = Rig::new("lost-pair-first");
    rig.device.lose_pairs.store(1, Ordering::SeqCst);
    rig.device.plug();
    rig.wait_status("pairing_required", |s| {
        field(s, "state") == "pairing_required"
    });
    assert!(rig
        .ask(&simple_request("pair_start"))
        .contains("\"ok\":true"));
    // The display shows the prompt only once a Pair has really reached it.
    let end = Instant::now() + Duration::from_secs(8);
    while rig.device.phase() != 2 {
        assert!(
            Instant::now() < end,
            "the display never got the Pair: {}",
            rig.status()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        rig.device.received(MessageType::Hello),
        1,
        "a new Hello would cancel the prompt on the display"
    );
    rig.device.confirm(true);
    rig.wait_status("paired_connected", |s| {
        field(s, "state") == "paired_connected"
    });
}

#[test]
fn a_declined_pairing_is_an_explicit_refusal_and_parks_the_port() {
    let rig = Rig::new("declined");
    rig.device.plug();
    rig.wait_status("pairing_required", |s| {
        field(s, "state") == "pairing_required"
    });
    assert!(rig
        .ask(&simple_request("pair_start"))
        .contains("\"ok\":true"));
    rig.wait_status("a matching code", |s| field(s, "pairing_code") != "null");
    rig.device.confirm(false);
    rig.wait_status("the refusal", |s| {
        field(s, "state") == "pairing_required" && field(s, "pairing_code") == "null"
    });
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(number(&rig.status(), "sessions"), 1, "not retried");
}

/// One display moves from computer A to B by a touch, and back to A without one.
#[test]
fn a_display_moves_back_to_a_computer_it_remembers_without_a_touch() {
    let mut a = Rig::new("switch-a");
    a.pair();
    a.daemon.take().unwrap().shutdown();

    let start = |name: &str, dir: &Path| Rig {
        dir: dir.to_owned(),
        device: a.device.clone(),
        clock: Clock::new(),
        daemon: Some(Daemon::start(config(dir, &a.device, &Clock::new())).expect(name)),
    };

    let b_dir = temp_dir("switch-b");
    let mut b = start("daemon b", &b_dir);
    b.pair();
    b.daemon.take().unwrap().shutdown();
    assert_eq!(a.device.hosts().split(',').count(), 2);

    let back = start("daemon a again", &a.dir);
    let status = back.wait_status("A without a touch", |s| {
        field(s, "state") == "paired_connected" && field(s, "snapshots") != "0"
    });
    assert_eq!(field(&status, "pairing_code"), "null");
}

#[test]
fn the_daemon_tells_the_display_this_computers_name() {
    let rig = Rig::new("name");
    rig.pair();
    let name = transport::client::wire_name(&platform::computer::hostname());
    assert!(
        !name.is_empty(),
        "this computer has no usable name to test with"
    );
    // Never printed: a host name often holds a person's name.
    assert!(rig.device.hosts() == to_hex(name.as_bytes()));
}

#[test]
fn a_computer_removed_while_connected_stops_until_the_operator_pairs_again() {
    let rig = Rig::new("removed");
    rig.pair();
    rig.wait_status("snapshots", |s| field(s, "snapshots") != "0");

    rig.device.forget_latest();
    let status = rig.wait_status("the removal", |s| field(s, "state") == "pairing_required");
    assert!(detail(&status).contains("does not remember"), "{status}");
    assert!(detail(&status).contains("cyd-host pair"), "{status}");
    assert!(status.contains("\"metrics\":{}"), "no stale summary");
    // Parked: nothing more is sent and the port is not opened again.
    let (_, _, pushes) = rig.device.state();
    std::thread::sleep(Duration::from_millis(1_500));
    assert_eq!(rig.device.state().2, pushes, "nothing more was sent");
    let status = rig.status();
    assert_eq!(field(&status, "state"), "pairing_required");
    assert_eq!(number(&status, "sessions"), 1);

    // A replug tries the stored display once; it says the same, and no prompt.
    rig.device.unplug();
    rig.wait_status("the loss", |s| field(s, "state") == "no_device");
    rig.device.plug();
    rig.wait_status("the refusal again", |s| {
        number(s, "sessions") == 2
            && field(s, "state") == "pairing_required"
            && detail(s).contains("does not remember")
    });
    assert_eq!(rig.device.phase(), 1, "no prompt on the display");

    assert!(rig
        .ask(&simple_request("pair_start"))
        .contains("\"ok\":true"));
    rig.wait_status("a matching code", |s| field(s, "pairing_code") != "null");
    rig.device.confirm(true);
    rig.wait_status("paired again", |s| field(s, "state") == "paired_connected");
}

#[test]
fn a_first_pairing_nobody_confirms_gives_up_and_parks() {
    let rig = Rig::with_config("unconfirmed", |config| {
        config.handshake_deadline = Duration::from_millis(700);
    });
    rig.device.plug();
    rig.wait_status("pairing_required", |s| {
        field(s, "state") == "pairing_required"
    });
    assert!(rig
        .ask(&simple_request("pair_start"))
        .contains("\"ok\":true"));
    rig.wait_status("a matching code", |s| field(s, "pairing_code") != "null");
    rig.wait_status("the timeout", |s| {
        field(s, "pairing_code") == "null" && detail(s).contains("timed out")
    });
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(number(&rig.status(), "sessions"), 1, "not retried");
}

#[test]
fn a_damaged_identity_file_is_reported_and_never_overwritten() {
    let rig = Rig::new("damaged-identity");
    let identity = rig.dir.join("state/identity");
    std::fs::create_dir_all(identity.parent().unwrap()).unwrap();
    std::fs::write(&identity, "host=not-hex\n").unwrap();
    rig.device.plug();
    let status = rig.wait_status("the identity problem", |s| {
        detail(s).contains("pairing identity")
    });
    assert_eq!(field(&status, "state"), "stale");
    assert!(status.contains("move it away"), "{status}");
    assert!(rig
        .ask(&simple_request("pair_start"))
        .contains("\"error\":\"identity\""));
    assert_eq!(
        std::fs::read_to_string(&identity).unwrap(),
        "host=not-hex\n"
    );
    assert_eq!(
        number(&rig.status(), "sessions"),
        0,
        "the port was never opened"
    );
}

#[test]
fn the_daemon_will_not_start_without_a_usable_home_for_its_directories() {
    // The stand-in `paths::run_dir()` gives without a home (see paths.rs).
    let unusable = Path::new(platform::paths::UNUSABLE).join("run");
    let device = FakeDevice::new();
    let mut config = config(&temp_dir("no-home"), &device, &Clock::new());
    config.run_dir = unusable;
    let why = platform::paths::no_home().to_string();
    match Daemon::start(config) {
        Err(StartError::Io(error)) => assert_eq!(error.to_string(), why),
        Err(other) => panic!("unexpected error {other}"),
        Ok(_) => panic!("must not start"),
    }
}

/// Pairs a `Link` with a fresh scripted display, without a daemon.
fn linked(device: &Arc<FakeDevice>) -> Link {
    device.plug();
    let channel = Handle(device.clone()).open(PORT).unwrap();
    let mut identity = Identity {
        host: [7; 16],
        device: None,
    };
    let confirmer = device.clone();
    let link = Link::connect_with(
        channel,
        &mut identity,
        ConnectOptions {
            boot_wait: Duration::from_millis(10),
            deadline: Duration::from_secs(20),
            retry: Duration::from_millis(150),
            settle: Duration::from_millis(5),
            cancel: &mut || false,
            on_progress: &mut |progress| {
                if let Progress::AwaitingConfirmation { .. } = progress {
                    confirmer.confirm(true);
                }
            },
            save_identity: &mut |_| Ok(()),
        },
    )
    .expect("pairs");
    assert!(identity.device.is_some());
    link
}

/// `cyd-host unpair` or `reset-calibration` on a computer removed meanwhile.
#[test]
fn a_command_to_a_display_that_removed_this_computer_reports_the_refusal() {
    let device = FakeDevice::new();
    let mut link = linked(&device);
    device.forget_latest();
    for _ in 0..2 {
        assert!(matches!(
            link.command(CommandOperation::Unpair),
            Err(LinkError::Refused(Refusal::NotPairedWithYou))
        ));
    }
}

#[test]
fn a_command_sent_right_after_connecting_is_not_mistaken_for_a_restart() {
    // `cyd-host unpair` and `reset-calibration` connect and send one command
    // without a serve loop. The boot text the handshake already swallowed
    // (the port opening resets the board) is not "text in a live session".
    let device = FakeDevice::new();
    let mut link = linked(&device);
    // The reply takes a moment: the first read after the command is empty.
    device.quiet_reads.store(1, Ordering::SeqCst);
    assert_eq!(
        link.command(CommandOperation::CalibrationReset).unwrap(),
        CommandResult::Applied
    );
}
