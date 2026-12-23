<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# M2 USB protocol core

Frames are bounded to 2,048 bytes: a two-byte big-endian frame length,
canonical CBOR, then a big-endian IEEE CRC-32 over the CBOR bytes. The length
includes CBOR and CRC but not itself. A bad length, CRC, duplicate known key,
unknown required value, unsupported major, or nesting beyond the decoder limit
is rejected without allocation beyond the frame limit.

The CBOR envelope is an integer-key map: `0` major, `1` minor, `2` message
type, `3` 16-byte session identity, `4` sequence, `5` body, optional `6` UTC
milliseconds, optional `7` UTC uncertainty in milliseconds, and optional `8` the
Host's local offset from UTC in minutes east, biased by +1440 so it is an
unsigned integer (wire 1440 is UTC, 1740 is UTC+5, 1140 is UTC-5; above 2880 is
malformed). The offset is display context like UTC itself; the Host sends it
with every UTC value so daylight-saving changes follow the Host. Types are
Hello, HelloReply, Pair, complete Snapshot, Command, CommandReply, and Error.
UTC fields use canonical CBOR unsigned 64-bit integers when needed; they are
correlation/display context, not an ordering key. Unknown envelope keys are
optional and skipped as bounded CBOR values. Version major 1 is supported; a
different major produces `unsupported-major` and must not apply metrics or
configuration.

Every negotiated connection has a new random Pairing Identity/session identity.
The receiver accepts monotonically increasing sequences only within that
session. Commands include their sequence and must cache the reply for an
idempotent retry. Pair and command bodies are intentionally opaque in this
foundation; their maximum body is 512 bytes. The first concrete body is a
complete CPU snapshot (availability, utilization in per-mille, source age,
freshness, and configuration revision). There are no incremental metric
updates.

After Hello/HelloReply compatibility and Pair confirmation, the Host sends an
immediate complete snapshot and one complete snapshot per second. UTC is a
resolved display concern, not an ordering key: evidence ordering uses boot
identity plus monotonic sequence. A time correction records a Time
Discontinuity and never rewrites earlier evidence.

## Metric groups (C02)

The snapshot body is a field map. CPU keeps keys `0`-`4` exactly as before;
every further metric is an optional nested *group* map at a key `5` and up, so
a decoder that predates a group skips it as an unknown optional key and the
protocol stays 1.x. A group is all-or-nothing: when present, every field the
group defines is required, unknown extra keys inside it are skipped (same
bounds as anywhere), and a group appearing twice is malformed. The whole
snapshot still travels in one frame of at most 2,048 bytes.

| Key | Group | Fields |
| --- | --- | --- |
| 5 | RAM | `0` availability (0-4), `1` used bytes, `2` total bytes, `3` source age ms (32-bit), `4` freshness (0 fresh, 1 stale). Used is at most total; both are canonical unsigned 64-bit. |
| 6 | Storage | `0` capacity availability (0-4), `1` total bytes, `2` available bytes, `3` capacity source age ms (32-bit), `4` I/O availability (0-4), `5` read bytes/s, `6` write bytes/s, `7` I/O source age ms (32-bit). All eight required; byte counts and rates are canonical unsigned 64-bit; available is at most total. When an availability is not 0 its value fields are 0 (the device shows `--`). Capacity and I/O availability are independent. No freshness field: the device derives freshness from the ages. At most 58 bytes (key, map header, eight keys, two availabilities, four 9-byte counts, two 5-byte ages). |
| 7 | Battery | Charge half: `0` charge availability (0-4), `1` charge per-mille (0-1000), `2` state (0 unknown, 1 charging, 2 discharging, 3 charged, 4 on AC not charging), `3` minutes to empty/full (16-bit; 65535 unknown), `4` charge source age ms (32-bit). Condition half: `5` condition availability (0-4), `6` maximum capacity per-mille (0-1000, battery health), `7` condition (0 unknown, 1 normal, 2 service recommended, 3 poor/replace), `8` cycle count (16-bit; 65535 unknown), `9` condition source age ms (32-bit). Optional Component Power Draw (W11, sent only on a batteryless host when `0` is 2 absent; all five keys or none): `10` CPU package power availability (0-4), `11` CPU package power in milliwatts (32-bit), `12` GPU power availability (0-4), `13` GPU power in milliwatts (32-bit), `14` power source age ms (32-bit). Keys `0`-`9` are required; the halves are independent. A batteryless host sends both battery availabilities 2 (absent), never a 0% charge. When a battery availability is not 0 its value fields are 0 (times and cycle counts 65535). For keys `10`-`14`, a partial set is malformed, and a milliwatt field must be 0 whenever its availability is not 0; a Host that omits keys `10`-`14` decodes as before, and already-flashed firmware skips them as unknown optional keys, so protocol stays 1.0. No freshness field: the device derives freshness from the ages (charge 90 s, condition 3 h, power 3 s). At most 38 bytes without power keys, or 60 bytes with all fifteen keys (`battery-snapshot-v1-power-max.hex`, within the 64-byte budget). |
| 8 | Agents | `0` availability (0-4) of the process-listing source as a whole, `1` source age ms (32-bit), then five fixed agent slots in fixed order: `2` Codex, `3` Claude, `4` Grok Build, `5` Gemini, `6` OpenCode. Keys 2-4 keep the slots they always had; Gemini and OpenCode were appended. Each slot is a state: 0 not running, 1 running with activity unknown, 2 busy, 3 idle. MVP Hosts send only 0 and 1; 2 and 3 need an activity adapter that does not exist yet, but both codecs and the card accept and label them. All seven required; when availability is not 0 every state is 0 and the device shows `--` (never "not running"). No freshness field: the device derives freshness from the age. At most 20 bytes (key, map header, seven keys, one availability byte, one 5-byte age, five 1-byte states). **Compatibility of the five-slot extension:** protocol stays 1.0 (no major or minor bump). Adding fields inside a group is the documented extension mechanism (a decoder skips unknown keys inside a group, same bounds as anywhere), so a Host that sends keys 5 and 6 to firmware that predates them still applies the snapshot and shows its three agents. The converse is deliberately not tolerated: the group is all-or-nothing, so firmware that knows five slots rejects a group that carries only keys 0-4 as malformed (`agents-snapshot-v1-three-slot.hex`) rather than guessing that the missing agents are not running. Host and firmware ship together, and an older Host against newer firmware is shown as a rejected snapshot, not as wrong data. No version bump is needed because nothing negotiated changes: Hello/HelloReply compare only the major, and the group's key 8 and keys 0-4 are unchanged byte for byte. A per-agent process count was deliberately left out: it adds no user-visible value. |
| 9 | Network | Traffic half: `0` traffic availability (0-4) of the rates, `1` traffic source age ms (32-bit), `2` primary-route interface kind (0 unknown, 1 WiFi, 2 Ethernet, 3 other link, 4 none/offline), `3` `via_tunnel` (0 or 1: the primary route is a tunnel, a VPN, and `2` names the underlying link's kind), `4` RX bytes/s, `5` TX bytes/s (canonical unsigned 64-bit: the totals over the active physical links, so tunnel traffic, which also crosses a physical link, is never counted twice). WiFi context half: `6` Association Context Availability (0 available, 1 permission not requested, 2 denied, 3 restricted, 4 authorized but unavailable, 5 unsupported, 6 error), `7` context source age ms (32-bit), `8` Host WiFi Coverage (0 unknown, 1 observable = 2.4 GHz, 2 outside supported coverage = 5/6 GHz), `9` channel (0 unknown, at most 255), `10` Host Station Identity (byte string: 6 bytes, or empty when there is no active WiFi interface), `11` SSID (byte string of 0-32 raw octets, not necessarily UTF-8), `12` BSSID (6 bytes or empty). Links: `13` the active physical links (byte string of 0-8 kinds, one byte each: 1 WiFi, 2 Ethernet, 3 other link), one per interface whose traffic the rates total; optional, so a Host that predates it is decoded as before and the device falls back to `2` alone. Keys `0`-`12` are required; the halves are independent, so a WiFi context that is unavailable never blocks the traffic rates. Rules both codecs enforce (a violation is malformed): rates are 0 unless `0` is 0 (temporarily unavailable, never zero, on the first sample, a counter reset, a bad clock, a long gap or a route change; 2 absent with kind 4 when offline); `3` is 1 only with kind 1-3; a non-zero channel needs coverage 1 or 2; SSID and BSSID are non-empty only when `6` is 0; a link kind is 1-3 and there are at most 8; byte-string lengths are exactly as stated. Station identity does not need Location permission and is sent whenever the Host has an active WiFi interface, whatever `6` says. A Host with no WiFi context provider sends `6` = 1 (permission not requested) and coverage 0, never a guess. Observable never implies continuous capture, and a matching SSID alone never establishes Host-targeted evidence. No freshness field: the device derives freshness from the two ages. At most 108 bytes (key, map header, fourteen keys, five 1-byte enums/flags, one 2-byte channel, two 9-byte rates, two 5-byte ages, an 8-byte station, a 35-byte SSID, an 8-byte BSSID, a 9-byte list of eight links); this exceeds the 64-byte per-group budget and is checked by `network-snapshot-v1-max.hex`, and the whole snapshot with all groups stays far below 2,048. Adding this group raised the snapshot body's own key limit from 9 to 10 keys. |
| 10 | CPU cores | `0` availability (0-4), `1` source age ms (32-bit), `2` the load of every logical processor in the operating system's own order (byte string of 1-64 bytes, each 0-100 percent), `3` the kind of each one's core (byte string of the same length: 0 performance, 1 efficient, 2 low power, 3 super, 4 performance with stacked cache; a uniform CPU without stacked cache sends only 0). All four required; both strings are empty exactly when `0` is not 0 (the device then draws no bars, never zeros). A Host with more than 64 logical processors sends `0` = 1 (unsupported), never a part of them. The kinds mean the same on every computer (Core Kind in CONTEXT.md). No freshness field: the device derives freshness from the age. At most 144 bytes (key, map header, four keys, one availability byte, one 5-byte age, two 66-byte strings), checked by `cores-snapshot-v1-max.hex`. This group raised the snapshot body's own key limit from 10 to 16, the limit of every other map, so the next groups need no further raise. Firmware that predates it rejects a snapshot with all six groups, so the display is updated before the Host. |

Physical RAM Occupied is physical total minus free pages
(`docs/host-metrics.md`); the group carries the two byte counts, never a
percentage, so the display chooses the presentation.

## Link handshake and pairing (TB02)

The USB link is the board's UART bridge. Device output interleaves ASCII log
lines with frames; a log byte can never start a frame because a frame's first
byte (the high length byte) is at most `0x07`, so the host framer resyncs past
log text. Host bytes are frames only once the Host has sent the text line
`CYD:LINK` (which leaves the ASCII dev console for the negotiated link).

1. `Hello` (Host, session all-zero) carries supported version, capabilities,
   configuration revision, and Host UTC. The device answers `HelloReply` with
   its own supported version/capabilities/revision. A different major is
   answered with `Error` (body: one byte, `1` incompatible) and nothing is
   applied.
2. `Pair` (Host, in the fresh session identity the Host chose) carries the Host
   identity, the intended device identity (all-zero on first pairing), the
   matching code (six digits, chosen by the Host and shown in its terminal) and
   the Host's name. The device remembers up to five Hosts and accepts a `Pair`
   from any of them without a touch. Any other Host that sends an all-zero
   device identity asks to pair: the device shows the name and the code and
   waits for touch confirmation. With five Hosts stored, the Operator also
   chooses which one to remove, and the list stays as it is until then. A Host
   that names a device identity expects to be known and is answered `Error`
   (body byte `2`, not paired with you). A confirmation that is declined, times
   out or cannot be stored answers `Error` (body byte `3`). The UTC of the
   `Hello` is applied only when the session opens.
3. On acceptance the device answers `Pair` (its identity, the Host identity,
   the same code, no name) in the session of the Host's own `Pair` envelope. Both sides then use that session
   with sequence restarting at one. Snapshots for any other session, or sent
   before a session exists, are rejected.
4. Unpair is a `Command` (operation `1`) inside a session; the device forgets
   that Host and its readings, closes the session, and replies. Other Hosts stay
   paired. When the Operator removes the connected Host on the device, the
   device sends `Error` (body byte `2`) in the open session and closes it; the
   Host stops and does not pair again by itself.

## Control bodies

Control-message bodies are canonical CBOR maps; they remain bounded by the
512-byte non-snapshot body limit. `Hello` and `HelloReply` carry `0` supported
major, `1` supported minor, `2` capability bits, `3` configuration revision,
and optional `4` UTC milliseconds / `5` UTC uncertainty milliseconds. A peer
with an incompatible major replies with `Error` rather than applying a body.

`Pair` carries `0` the sender's 16-byte persistent Pairing Identity, `1` the
intended peer identity (or an all-zero identity on the first display of the
matching code), `2` the six-digit matching code, and optional `3` the Host's
name: a byte string of 1-24 bytes, each `0x20`-`0x7E` (anything else is
malformed). A Host without a usable name leaves it out, and so does the device's
reply. The name is descriptive, never identity. `Pair` is confirmation data,
not a secret or cryptographic credential. A successful confirmation starts a
fresh session identity and restarts its sequence at one.

`Command` and `CommandReply` carry `0` command identity and `1` operation.
The first operations are `1` unpair and `2` calibration reset. A reply repeats
the command identity and includes `2` result (`0` applied, `1` already
applied, `2` rejected). Receivers cache the bounded reply by session and
command identity so a retry is idempotent. Unpair never deletes retained radio
history or unrelated settings.

The shared reducer makes a retained metric stale after 3 seconds and the Host
disconnected after 15 seconds. Adapter enablement is separate from both metric
availability and freshness. Alert acknowledgements mark an episode seen only;
observed-quiet is the only normal end transition, while recovery after a boot
marks active episodes interrupted. Radio-rule numeric thresholds, minimum
Observed Time, evidence counts, Confidence, and quiet recovery eligibility
remain intentionally uncommitted until M5/M6 measurements.

## Stream framing and resynchronization

Both codecs provide the same `FrameStream`. Bytes may arrive in any
fragmentation. At the buffer start it reads the length: a length under 5 or
over 2,046 discards one byte; an incomplete frame waits; a complete frame with
a bad CRC discards one byte. A frame with a valid length and CRC but a rejected
body (unsupported major, malformed CBOR, wrong body) is consumed whole and its
error is reported, so a bad message never desynchronizes the stream. Resync
after corruption can be delayed while a false length waits for up to 2,046
bytes. Byte-count alone is not a good recovery bound, so the receiving adapter
also abandons a partial frame after 250 ms without new bytes (the Host writes
each frame in one burst): `DropLeadingByte()` discards one byte and the caller
rescans. `HostFeed::Tick` does this in firmware/simulator.

Unknown optional values are skipped only when they are unsigned/negative
integers, byte/text strings, or arrays/maps of at most 16 items nested fewer
than 4 deep. Tags, floats, and simple values are outside the profile and
malformed. Envelope and body map keys must be strictly increasing; a repeat or
reordering is malformed.

## Idempotency and session reset examples

`command-v1.hex` (command 42, calibration reset) and `command-reply-v1.hex`
(same identity, result `1` already applied) are the retry pair: a duplicate
command sequence in the same session is `stale-sequence` at the sequence gate,
and the receiver resends its cached reply rather than re-applying. A new
session (matching-code Pair confirmation) restarts sequences at one and
discards the old session's cached replies; `session-parity-matrix.txt` lists
accept, stale, wrong-session, and reset rows that both receivers run.

## Fixtures and matrices

`protocol/fixtures/parity-matrix.txt` lists every vector with its expected
outcome (`none`, `bad-crc`, `unsupported-major`, `malformed`, `truncated`,
`too-large`); C++ and Rust both run every row. The golden CPU vector is
produced by the codecs; the compatibility and malformed vectors are produced by
`protocol/tools/gen_vectors.py`, which assembles bytes independently of either
codec. `./dev run protocol -- decode <fixture>` inspects any of them.

## Decoding rules both codecs share

These were settled by the parity gate below; each has a fixture row in
`parity-matrix.txt` and a matching entry in the `any`/`cpu`/`control` decoders.

- **Order of rejection:** frame length/CRC, then the envelope map (at most 16
  entries, strictly increasing keys), evaluated in key order.
- **Major first:** major is envelope key 0. A value other than 1 is
  `unsupported-major` immediately; nothing after it is interpreted, because a
  future major may change the layout. A repeated or misordered key is
  `malformed` before any version error.
- **Message type before body:** an unknown message type is `malformed`
  whatever the body. A non-snapshot body over 512 bytes is `too-large`. A
  Snapshot body must be a field map with every CPU field present.
- **Unknown optional keys** are skipped in the envelope, the snapshot body, and
  every control body (keys above the type's last known key: Hello 5, Pair 2,
  Command 1, CommandReply 2). A skipped value is an integer, string, or
  array/map of at most 16 items; its nesting is counted from that value (a
  body's own map is not a level, nor is a snapshot's group map), so up to 3 arrays deep is accepted and 4 is
  `malformed`. Tags, floats, simple values, and indefinite lengths are outside
  the profile.
- **No trailing bytes** after the envelope map or a body.

## Protocol change gate

Any change to the C++ codec (`protocol/core/cpp/`), the Rust codec
(`host/protocol/`), the schema, or a fixture is not done until the two codecs
have been analyzed against each other:

1. Run `./dev check protocol` (also run by the firmware and host lanes).
   It ends with `protocol/tools/parity_diff.py`, which feeds one deterministic
   corpus (every fixture, byte-level and structure-aware mutations, extension
   entries with every CBOR value kind, and fragmented/damaged byte streams;
   722,057 inputs with seed 1) to both codecs and compares the outcome, every decoded
   field, re-encoded bytes, and stream-resynchronization results.
2. Any `MISMATCH` is a misalignment. **Test first:** add the input as a
   fixture (`protocol/tools/gen_vectors.py`) with a row in `parity-matrix.txt`,
   and confirm it fails. Decide which side is wrong from this document (or
   amend this document with the decision), then fix the codec. Never fix a
   mismatch without its fixture.
3. A misalignment found by reading code rather than by the corpus gets the same
   treatment, and its mutation class should be added to the corpus generator so
   the gate can find its siblings.
4. Do not mark a protocol ticket or section Done until the gate reports
   `0 mismatch(es)`; record the summary line (inputs, seed, mismatches) and run
   at least two extra seeds (`./dev run protocol -- parity --seed 2`) in the
   ticket's handoff.
5. Behavior only one codec exercises (framing helpers, session gates) still
   needs a shared row in `session-parity-matrix.txt` or a `FrameStream` case in
   the corpus.

