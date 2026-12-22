// SPDX-License-Identifier: GPL-3.0-only

//! Host side of the negotiated link (see `protocol/CORE_PROTOCOL.md`,
//! "Link handshake and pairing"). Pure state machine: bytes in, frames and
//! events out, so it is testable without a serial port.

use std::time::{Duration, Instant};

use protocol::{
    decode, encode_control, encode_groups, CommandBody, CommandOperation, CommandResult,
    ControlBody, Envelope, Error, FrameStream, HelloBody, Message, MessageType, PairBody, Snapshot,
};

const ZERO: [u8; 16] = [0; 16];

/// What switches the board from its ASCII console to frames (CORE_PROTOCOL.md,
/// "Link handshake and pairing"). The leading newline ends whatever the
/// console's line buffer already holds, so leftover bytes there cannot glue
/// themselves to `CYD:LINK`. A board already in link mode reads these bytes as
/// stream noise: `0x0a` can never start a frame (a frame's first byte is at
/// most `0x07`), so its frame scanner discards it at once.
pub const LINK_LINE: &[u8] = b"\nCYD:LINK\n";

/// A partial frame is abandoned after this long without new bytes
/// (CORE_PROTOCOL.md, "Stream framing and resynchronization"): a corrupted
/// length such as `07 fe` would otherwise hide every frame behind it until
/// 2,048 bytes arrived.
pub const PARTIAL_FRAME_IDLE: Duration = Duration::from_millis(250);

/// The device's reason for refusing the Host (one-byte `Error` body).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Incompatible,
    NotPairedWithYou,
    Declined,
    BadRequest,
    Unknown(u8),
}

impl Refusal {
    fn from_body(body: &[u8]) -> Refusal {
        match body.first() {
            Some(1) => Refusal::Incompatible,
            Some(2) => Refusal::NotPairedWithYou,
            Some(3) => Refusal::Declined,
            Some(4) => Refusal::BadRequest,
            Some(other) => Refusal::Unknown(*other),
            None => Refusal::Unknown(0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    HelloSent,
    /// Pair sent; a first pairing waits here for the touch confirmation.
    PairSent,
    Live,
    Refused(Refusal),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// HelloReply received; carries the device's supported version.
    Negotiated {
        device_major: u8,
        device_minor: u8,
    },
    /// Pair confirmed; snapshots may now be sent. Carries the device identity
    /// to persist for later reconnects.
    Paired {
        device_identity: [u8; 16],
    },
    Refused(Refusal),
    CommandReply {
        command_identity: u32,
        operation: CommandOperation,
        result: CommandResult,
    },
}

#[derive(Debug, Default)]
pub struct Output {
    /// Frames to write to the device, in order.
    pub frames: Vec<Vec<u8>>,
    pub events: Vec<Event>,
}

pub struct HostClient {
    host: [u8; 16],
    known_device: Option<[u8; 16]>,
    code: u32,
    session: [u8; 16],
    phase: Phase,
    stream: FrameStream,
    /// When bytes last arrived (monotonic), for [`PARTIAL_FRAME_IDLE`].
    last_bytes: Instant,
    sequence: u32,
    next_command: u32,
    minor: u8,
    local_offset_minutes: Option<i16>,
}

impl HostClient {
    /// `code` is the six-digit matching code shown to the operator;
    /// `session` is the fresh random identity for this connection.
    pub fn new(
        host: [u8; 16],
        known_device: Option<[u8; 16]>,
        code: u32,
        session: [u8; 16],
    ) -> Self {
        Self {
            host,
            known_device,
            code,
            session,
            phase: Phase::Idle,
            stream: FrameStream::default(),
            last_bytes: Instant::now(),
            sequence: 0,
            next_command: 1,
            minor: 0,
            local_offset_minutes: None,
        }
    }

    /// The Host's local offset from UTC in minutes east, sent in every
    /// envelope from now on so the display can show local time and follow
    /// daylight-saving changes.
    pub fn set_local_offset_minutes(&mut self, offset: Option<i16>) {
        self.local_offset_minutes = offset;
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    fn envelope(&self, kind: MessageType, session: [u8; 16], sequence: u32) -> Envelope {
        Envelope {
            major: 1,
            minor: self.minor,
            kind,
            session,
            sequence,
            utc_ms: None,
            utc_uncertainty_ms: None,
            local_offset_minutes: self.local_offset_minutes,
        }
    }

    /// The opening `Hello`. `utc_ms` lets the device show wall-clock time.
    pub fn start(&mut self, utc_ms: Option<u64>) -> Result<Vec<u8>, Error> {
        self.phase = Phase::HelloSent;
        let envelope = self.envelope(MessageType::Hello, ZERO, 1);
        encode_control(
            &envelope,
            &ControlBody::Hello(HelloBody {
                supported_major: 1,
                supported_minor: 0,
                capabilities: 0,
                configuration_revision: 0,
                utc_ms,
                utc_uncertainty_ms: None,
            }),
        )
    }

    /// Feeds bytes from the device (frames interleaved with log text). Call
    /// it with no bytes while the line is quiet so a stalled partial frame is
    /// abandoned on time.
    pub fn receive(&mut self, bytes: &[u8]) -> Output {
        self.receive_at(bytes, Instant::now())
    }

    /// [`HostClient::receive`] at a given monotonic instant (tests).
    pub fn receive_at(&mut self, bytes: &[u8], now: Instant) -> Output {
        if !bytes.is_empty() {
            self.stream.push(bytes);
            self.last_bytes = now;
        }
        let mut out = Output::default();
        self.drain(&mut out);
        // The device writes each frame in one burst: bytes still undecided
        // after a quiet gap are not going to be completed.
        while self.stream.buffered_bytes() > 0
            && now.saturating_duration_since(self.last_bytes) >= PARTIAL_FRAME_IDLE
        {
            self.stream.drop_leading_byte();
            self.drain(&mut out);
        }
        out
    }

    fn drain(&mut self, out: &mut Output) {
        while let Some(frame) = self.stream.next_frame() {
            if let Ok(message) = decode(&frame) {
                self.handle(message, out);
            }
        }
    }

    /// Bytes the framer discarded as not part of any frame, in total.
    pub fn discarded_bytes(&self) -> usize {
        self.stream.dropped_bytes()
    }

    /// Bytes received but not yet decided: a partial frame, or text whose
    /// first byte could still be a frame's length.
    pub fn undecided_bytes(&self) -> usize {
        self.stream.buffered_bytes()
    }

    /// Forgets undecided input (the start of a session: whatever the board
    /// printed while it booted is not part of it).
    pub fn discard_undecided(&mut self) {
        while self.stream.buffered_bytes() > 0 {
            self.stream.drop_leading_byte();
        }
    }

    /// The `Pair` frame again (same session, same matching code), for a first
    /// pairing whose first copy may have been lost. It does
    /// not restart the handshake: a new `Hello` would cancel the prompt on the
    /// display. `None` unless a `Pair` is outstanding.
    pub fn resend_pair(&self) -> Option<Vec<u8>> {
        (self.phase == Phase::PairSent)
            .then(|| self.pair_frame())
            .flatten()
    }

    fn pair_frame(&self) -> Option<Vec<u8>> {
        let intended = self.known_device.unwrap_or(ZERO);
        let pair = self.envelope(MessageType::Pair, self.session, 2);
        encode_control(
            &pair,
            &ControlBody::Pair(PairBody {
                pairing_identity: self.host,
                intended_peer_identity: intended,
                matching_code: self.code,
                name: String::new(),
            }),
        )
        .ok()
    }

    fn handle(&mut self, message: Message, out: &mut Output) {
        let Message::Control(envelope, body) = message else {
            return;
        };
        match (self.phase, body) {
            (Phase::HelloSent, ControlBody::HelloReply(reply)) => {
                self.minor = 0;
                out.events.push(Event::Negotiated {
                    device_major: reply.supported_major,
                    device_minor: reply.supported_minor,
                });
                if let Some(frame) = self.pair_frame() {
                    out.frames.push(frame);
                    self.phase = Phase::PairSent;
                }
            }
            (Phase::PairSent, ControlBody::Pair(pair))
                if envelope.session == self.session
                    && pair.intended_peer_identity == self.host
                    && pair.matching_code == self.code =>
            {
                self.phase = Phase::Live;
                self.sequence = 0;
                out.events.push(Event::Paired {
                    device_identity: pair.pairing_identity,
                });
            }
            (Phase::HelloSent | Phase::PairSent, ControlBody::Error(body)) => {
                let refusal = Refusal::from_body(&body);
                self.phase = Phase::Refused(refusal);
                out.events.push(Event::Refused(refusal));
            }
            (Phase::Live, ControlBody::CommandReply(reply)) if envelope.session == self.session => {
                out.events.push(Event::CommandReply {
                    command_identity: reply.command_identity,
                    operation: reply.operation,
                    result: reply.result,
                });
            }
            _ => {}
        }
    }

    fn next_sequence(&mut self) -> u32 {
        self.sequence += 1;
        self.sequence
    }

    /// A complete snapshot: CPU plus each optional metric group it carries.
    /// Only valid once paired.
    pub fn snapshot(&mut self, snapshot: &Snapshot, utc_ms: Option<u64>) -> Option<Vec<u8>> {
        if self.phase != Phase::Live {
            return None;
        }
        let sequence = self.next_sequence();
        let mut envelope = self.envelope(MessageType::Snapshot, self.session, sequence);
        envelope.utc_ms = utc_ms;
        encode_groups(&envelope, snapshot).ok()
    }

    /// A command frame and the identity to match its reply against. Reusing
    /// the returned identity with `retry_command` is an idempotent retry.
    pub fn command(&mut self, operation: CommandOperation) -> Option<(u32, Vec<u8>)> {
        let identity = self.next_command;
        self.next_command += 1;
        self.retry_command(identity, operation)
            .map(|frame| (identity, frame))
    }

    pub fn retry_command(&mut self, identity: u32, operation: CommandOperation) -> Option<Vec<u8>> {
        if self.phase != Phase::Live {
            return None;
        }
        let sequence = self.next_sequence();
        let envelope = self.envelope(MessageType::Command, self.session, sequence);
        encode_control(
            &envelope,
            &ControlBody::Command(CommandBody {
                command_identity: identity,
                operation,
            }),
        )
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{decode, Availability, CpuSnapshot, Freshness};

    fn hello_reply(session: [u8; 16]) -> Vec<u8> {
        let envelope = Envelope {
            major: 1,
            minor: 0,
            kind: MessageType::HelloReply,
            session,
            sequence: 1,
            utc_ms: None,
            utc_uncertainty_ms: None,
            local_offset_minutes: None,
        };
        encode_control(
            &envelope,
            &ControlBody::HelloReply(HelloBody {
                supported_major: 1,
                supported_minor: 0,
                capabilities: 0,
                configuration_revision: 0,
                utc_ms: None,
                utc_uncertainty_ms: None,
            }),
        )
        .unwrap()
    }

    #[test]
    fn a_corrupted_length_hides_the_reply_behind_it_only_until_250_ms_of_silence() {
        let mut client = HostClient::new([1; 16], None, 123_456, [2; 16]);
        client.start(None).unwrap();
        let t0 = Instant::now();
        // `07 fe` reads as a 2,046-byte frame: the whole reply is "inside" it.
        let mut wire = vec![0x07, 0xfe];
        wire.extend(hello_reply(ZERO));
        let out = client.receive_at(&wire, t0);
        assert!(out.events.is_empty() && out.frames.is_empty());
        assert_eq!(client.phase(), Phase::HelloSent);

        let out = client.receive_at(&[], t0 + Duration::from_millis(249));
        assert!(out.events.is_empty(), "not yet: 249 ms");
        // A byte arriving restarts the quiet period.
        let out = client.receive_at(&[0x00], t0 + Duration::from_millis(400));
        assert!(out.events.is_empty());
        let out = client.receive_at(&[], t0 + Duration::from_millis(649));
        assert!(out.events.is_empty(), "249 ms since the last byte");

        let out = client.receive_at(&[], t0 + Duration::from_millis(650));
        assert_eq!(
            out.events,
            vec![Event::Negotiated {
                device_major: 1,
                device_minor: 0
            }]
        );
        assert_eq!(out.frames.len(), 1, "the Pair that answers it");
        assert_eq!(client.phase(), Phase::PairSent);
        assert_eq!(client.undecided_bytes(), 0);
    }

    #[test]
    fn text_is_all_discarded_and_an_idle_line_then_changes_nothing() {
        let mut client = HostClient::new([1; 16], None, 123_456, [2; 16]);
        let t0 = Instant::now();
        client.receive_at(b"boot text", t0);
        // The last byte could still start a frame: undecided until the gap.
        assert_eq!((client.discarded_bytes(), client.undecided_bytes()), (8, 1));
        client.receive_at(&[], t0 + Duration::from_secs(10));
        assert_eq!((client.discarded_bytes(), client.undecided_bytes()), (9, 0));
        client.receive_at(&[], t0 + Duration::from_secs(20));
        assert_eq!((client.discarded_bytes(), client.undecided_bytes()), (9, 0));
    }

    #[test]
    fn the_pair_can_be_resent_unchanged_only_while_it_is_outstanding() {
        let mut client = HostClient::new([1; 16], None, 123_456, [2; 16]);
        assert!(client.resend_pair().is_none(), "nothing sent yet");
        client.start(None).unwrap();
        assert!(client.resend_pair().is_none(), "still negotiating");
        let out = client.receive(&hello_reply(ZERO));
        let pair = out.frames[0].clone();
        assert_eq!(client.phase(), Phase::PairSent);
        assert_eq!(client.resend_pair(), Some(pair), "same session and code");
        assert_eq!(
            client.phase(),
            Phase::PairSent,
            "no new Hello, no new phase"
        );
    }

    #[test]
    fn the_link_line_starts_with_a_newline_that_ends_any_junk_in_the_console() {
        assert_eq!(LINK_LINE, b"\nCYD:LINK\n");
    }

    #[test]
    fn the_local_offset_rides_every_envelope_once_set() {
        let mut client = HostClient::new([1; 16], None, 123_456, [2; 16]);
        client.set_local_offset_minutes(Some(-300));
        let hello = client.start(Some(1_700_000_000_000)).unwrap();
        let Ok(Message::Control(envelope, _)) = decode(&hello) else {
            panic!("hello")
        };
        assert_eq!(envelope.local_offset_minutes, Some(-300));

        client.phase = Phase::Live;
        let cpu = CpuSnapshot {
            availability: Availability::Available,
            utilization_per_mille: 1,
            source_age_ms: 0,
            freshness: Freshness::Fresh,
            configuration_revision: 0,
        };
        client.set_local_offset_minutes(Some(60)); // daylight saving changed
        let frame = client
            .snapshot(&Snapshot::new(cpu.clone()), Some(1))
            .unwrap();
        let Ok(Message::Snapshot(envelope, _)) = decode(&frame) else {
            panic!("snapshot")
        };
        assert_eq!(envelope.local_offset_minutes, Some(60));

        client.set_local_offset_minutes(None);
        let frame = client
            .snapshot(&Snapshot::new(cpu.clone()), Some(2))
            .unwrap();
        let Ok(Message::Snapshot(envelope, _)) = decode(&frame) else {
            panic!("snapshot")
        };
        assert_eq!(envelope.local_offset_minutes, None);
    }
}
