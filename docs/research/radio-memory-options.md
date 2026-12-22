<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# Radio memory: options for TB10 and TB11

**Status:** open. This page is the question for the council; the owner decides. The first round of answers and a board run on 2026-12-22 corrected several figures and added options E to G. Until then [TB10](../tickets/TB10.md) and [TB11](../tickets/TB11.md) stand as written. The options are listed in no order of preference.

## The problem

TB10's worksheet plans 54,272 B of radio and view memory. The board has about 14,960 B for it while keeping TB10's required 20 KiB of free heap with a Host connected. The plan is about 39.3 KB too large, before the Alert rules add their own state.

The event budget also contradicts the load it must carry. At TB10's acceptance load of 500 reports/s, a 205 ms window holds about 103 events. Staging holds 64 and the BLE ring 96.

- At a steady 500/s every full window is lossy, so quiet cannot be observed under it.
- With 200 ms observed per window, accepted evidence tops out at 320 events/s. The `ble-flood/1` Medium tier needs 500/s ([alert rules](../alert-rules.md), §3), so it is out of reach unless windows are cut short. Its fixture `bleflood-medium-boundary` sends 100 reports per window.

## What was measured

E32R28T board, 2026-12-22, one room with little traffic. The load figures come from a throwaway build (branch `probe/radio-load`, `fc6a6db`, not for merging) that used the filter TB10 asks for: management, control and data frames.

| Resource | Size | Free or peak |
| --- | ---: | ---: |
| Internal heap, no Host | | 27,508 B minimum |
| Internal heap, Host connected | | about 22,900 B minimum (connecting costs 4,608 B) |
| LVGL pool (`FIRMWARE_LV_MEM_SIZE_KIB` 64) | 60,948 B usable | 36,872 B peak, Settings and Host link sheets opened (29,620 B without) |
| Main task stack | 16,384 B | 11,508 B never used, sheets opened |
| Radio task stack | 8,192 B | 5,616 B never used |
| HCI worker stack | 3,584 B | 2,436 B never used |

The connected figure is the normal build's 27,508 B less the drop seen in the probe build (22,312 to 17,704 B).

| Load, WiFi pinned to channel 11 | 302 windows, Host connected |
| --- | ---: |
| Frames per window, average and maximum | 21.5 and 125 |
| Windows over 48, 64 and 96 frames | 16, 3 and 1 |
| Distinct sender and frame-class pairs in a window, maximum | 16 (17 in a run over all channels) |
| Most frames in 10 ms and in 50 ms | 36 and 52 (64 in 50 ms over all channels) |
| WiFi callback, average and longest | 20 µs and 158 µs |
| WiFi callback, most in one window | 1,989 µs |
| Radio-priority task woken every 16 events: longest wait, most events waiting | 387 µs, 18 |
| BLE reports per window, maximum | 11 (10 on this run) |

The callback time includes interrupts, the present 56 B event copy and the probe's own keyed insert, but none of TB10's parsing. If it scales, 5 ms per window is reached at roughly 250 to 310 frames, or 1,200 to 1,500 frames/s.

Both event rings already exist: 224 slots of the shared 56 B `ObservationEvent`, 12,544 B. The radio task drains them only when a window closes (`RadioRunner::FinishWindow`) and discards the events after counting them.

Available: 22,900 − 20,480 + 12,544 = **14,964 B**.

**Still not measured:** a busy room, a BLE flood, large WiFi frames in bursts (the driver allocates up to 8 receive buffers on demand), and any stack once TB10's code runs on it.

## What any design must keep

1. **Eligibility is known only at window close.** A window counts if it observed at least half its planned time, had no fault, matches the configuration generation and its report arrived. Evidence from any other window must leave no trace in rule state (TB10, shared handoff contract; alert rules §1).
2. **Loss is honest.** A lossy eligible window gives a lower bound. It may help open an episode and never advances recovery.
3. **Evidence is ordered** by `(boot, sequence)`, assigned on acceptance. An episode keeps the keys of a few events, such as first, last and peak. No rule rereads old events.
4. **Rules need bounded state only:** `deauth-rate/1` about 2 KiB, `ble-flood/1` under 256 B, `ble-churn/1` about 4.2 KiB. Churn must classify each random address as new or repeat.
5. **One boundary.** Rule code consumes events only through the observation interface, in C++ shared with the simulator ([extension interfaces](../extension-interfaces.md)). Changing what crosses it means changing that document and TB10's contract.
6. **Context.** WiFi frames arrive in the WiFi task and BLE reports on the HCI worker; the radio task closes windows. WiFi and BLE windows never overlap.
7. **CPU.** Extraction and aggregation each take at most 5 ms per 205 ms window.
8. **Views** (TB10, TB11): 64 BSS with labels, 64 WiFi and 128 BLE transmitters, decoded BLE types, up to four UUIDs.
9. **Room for TB20:** a signature identifier, a name of up to 29 bytes, service data, and match state per transmitter.

## Options

All options keep the worksheet's rows that are not event storage: tables 10,240 B, snapshots 4,096 B, bookkeeping 1,024 B and view 4,096 B, together 19,456 B. The sizes of B to G are estimates to check, not measurements. The BLE row, 32 B per transmitter, is too small for the UUIDs and iBeacon fields TB11 keeps.

### A. Keep the design and reclaim memory elsewhere

Rings, staging and event types stay as TB10 describes. The 39.3 KB would have to come from stacks, the LVGL pool and driver settings.

- Keeps every contract and fixture as written.
- Does not resolve the 64-event contradiction. Staging for 128 events adds 8,192 B.

### B. One buffer of small records, replayed at window close

One buffer serves both radios, since their windows never overlap, and replaces both rings and staging. Window ID, generation and channel are stored once per window. A packed WiFi record is 32 B and a BLE record 29 B. SSIDs and UUIDs go through a separate 1,024 B side buffer into the tables.

- **B1:** 128 slots, 4,096 B, about 620 events/s.
- **B2:** 256 slots, 8,192 B, about 1,250 events/s.
- An ineligible window is dropped by clearing the buffer. `OnAccepted` per event, its order and its sequence survive.
- Loses labels, not evidence, when the side buffer fills; the label waits for a later sighting. The WiFi record has no spare byte for a signature identifier; adding one makes it 36 B with alignment.

### C. Counters per window, no stored events

The callbacks update a scratch area for the open window: counts, a top-source tally and up to 64 pending table changes (2,048 B + 512 B). Window close commits the scratch or clears it.

- Counts stay exact at any rate the CPU can follow. More than 64 distinct transmitters in a window loses table updates, not counts.
- Replaces `Stage` and `OnAccepted` with a per-window summary. Sequence numbers are assigned as a range at commit, and first, last and peak evidence is kept as positions within it.
- Rule inputs move into the callback path: Host-sourced frames, retry and FCS exclusion, and the new-or-repeat decision for churn. That work runs under a lock shared with the radio task.
- Event-level fixtures need an adapter. A later rule that needs a field nobody counted needs a firmware change to the scratch area.

### D. Counters, plus a small ring for selected events

As C, with a 48-slot ring of 32 B (1,536 B) for events a rule or view needs individually: deauthentication, disassociation and first sightings.

- Selected events keep per-event order and sequence; everything else is counted.
- Two paths carry evidence, and both must commit or clear together. A deauthentication flood can fill the ring, so the rate still has to come from the counters.

### Raised in the first round

- **E. Live drain into per-window counts.** One 48-slot ring for both radios, woken every 16 events. The radio task folds events into a scratch summary during the window and commits or clears it at close. `OnAccepted` becomes a per-window summary. Event storage about 6,144 B.
- **F. Counted records, replayed at close.** The callback keeps up to 128 records of 32 B, one per distinct transmitter and frame class, each with a count, plus exact totals. `OnAccepted` gains a count and a sequence range. Order inside a window is lost. Event storage about 5,376 B.
- **G. E's transport with F's records.** The small ring drained live, folded into counted records on the radio task instead of in the callback, and replayed at close. Not proposed by a member; it came from comparing E and F. Event storage about 7,296 B.

B1 was also proposed with 68 B slots that carry their attributes, 8,704 B with no side buffer.

## Sizes compared

"Spare" is what remains above the 20 KiB floor. The rule state is 8,653 B: TB12 2,048, TB14 256, TB15 4,301 and an estimated 2,048 for a TB13 baseline index. It is a low figure: up to 32 active Alerts (4,096 B if all are held in RAM), episode state and TB20 are not included.

| Option | Total | Spare, nothing reclaimed | Spare, stacks trimmed | Spare, stacks and LVGL trimmed | The last, with rule state |
| --- | ---: | ---: | ---: | ---: | ---: |
| A | 54,272 B | −39,308 B | −28,044 B | −11,660 B | −20,313 B |
| B1 | 24,576 B | −9,612 B | 1,652 B | 18,036 B | 9,383 B |
| B1, 68 B slots | 28,160 B | −13,196 B | −1,932 B | 14,452 B | 5,799 B |
| B2 | 28,672 B | −13,708 B | −2,444 B | 13,940 B | 5,287 B |
| C | 22,016 B | −7,052 B | 4,212 B | 20,596 B | 11,943 B |
| D | 23,552 B | −8,588 B | 2,676 B | 19,060 B | 10,407 B |
| E | 25,600 B | −10,636 B | 628 B | 17,012 B | 8,359 B |
| F | 24,832 B | −9,868 B | 1,396 B | 17,780 B | 9,127 B |
| G | 26,752 B | −11,788 B | −524 B | 15,860 B | 7,207 B |

- **Stacks trimmed:** main 16 to 8 KiB and radio 8 to 5 KiB, 11,264 B. That leaves about 3.3 KB and 2.5 KB never used at today's load.
- **LVGL trimmed:** pool 64 to 48 KiB, 16,384 B. That leaves about 7.7 KB above the measured peak, before TB10 and TB11 add their views.
- **Other candidates, not in the table:** `CONFIG_BTDM_CTRL_BLE_MAX_CONN` from 3 to its minimum of 1 (the SDK states 1 KB each, and the device never connects), the 25,600 B draw buffer (a smaller one redraws in more passes), the lwIP task's 3,072 B stack, and the tables and snapshots themselves.
- **Found in the first round, sizes read from the build:** `RadioMessage` is 144 B in a 32-slot queue, and as a 64 B union would free 2,560 B; the serial test buffer in the dev console holds 4,096 B; `esp_netif_init` may be unnecessary (3 to 5 KB, not tested).
- The 4,096 B view row is mostly LVGL objects, which come out of the LVGL pool and not the heap.

## Rule faults found on the way

These stand whichever option is chosen, and need their own decisions.

- `ble-churn/1` cannot reach Medium. Replaying `blechurn-medium-boundary` against §4.2, the known-set fills at bucket 78 and counts as ambient-dominated from bucket 109, so new addresses stop counting. By bucket 179, where the fixture expects Medium, the count is 0.
- `deauth-rate/1` keeps 12 windows per channel. Windows of 103 ms are eligible, and 2,000 ms of them takes 20.

## Questions

1. Which option, or which combination or alternative not listed, should TB10 and TB11 use? What would change your answer?
2. Are any figures, estimates or constraints above wrong or missing? Check them against the code and documents.
3. How does your choice discard an ineligible window, assign evidence keys, and handle loss, configuration changes and late HCI packets?
4. Which memory should be reclaimed, in what order, and what must be measured first?
5. Is the 20 KiB floor right? Are 500 events/s and the table sizes the right targets?
6. Does your choice leave room for TB12 to TB15 and TB20, and what breaks first when it does not?
7. What is the smallest experiment on the board that would prove your choice wrong?
