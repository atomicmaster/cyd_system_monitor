<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# Radio memory: options for TB10 and TB11

**Status:** open. This page is the question for the council; the owner decides. Until then [TB10](../tickets/TB10.md) and [TB11](../tickets/TB11.md) stand as written. The options are listed in no order of preference.

## The problem

TB10's worksheet plans 54,272 B of radio and view memory. The board has about 19,560 B for it while keeping TB10's required 20 KiB of free heap. The plan is about 34.7 KB too large, before the Alert rules add their own state.

The event budget also contradicts the load it must carry. At TB10's acceptance load of 500 reports/s, a 205 ms window holds about 103 events. Staging holds 64 and the BLE ring 96.

- Every window at that load is lossy, so quiet can never be observed under it.
- Accepted evidence tops out near 320 events/s of Observed Time. The `ble-flood/1` Medium tier needs 500/s ([alert rules](../alert-rules.md), §3), so it cannot be reached. Its fixture `bleflood-medium-boundary` sends 100 reports per window.

## What was measured

E32R28T board, firmware of 2026-12-22, quiet room, no Host connected, 6 to 10 s after boot:

| Resource | Size | Free or peak |
| --- | ---: | ---: |
| Internal heap | | 31,456 B free, 27,496 B minimum |
| LVGL pool (`FIRMWARE_LV_MEM_SIZE_KIB` 64) | 60,948 B usable | 29,620 B peak use |
| Main task stack | 16,384 B | 11,716 B never used |
| Radio task stack | 8,192 B | 5,624 B never used |
| HCI worker stack | 3,584 B | 2,588 B never used (2,436 B after 12 min) |

Both event rings already exist: 224 slots of the shared 56 B `ObservationEvent`, 12,544 B. The radio task drains them only when a window closes (`RadioRunner::FinishWindow`) and discards the events after counting them.

Available: 27,496 − 20,480 + 12,544 = **19,560 B**.

**Not measured.** Each of these could lower the figures:

- heap under dense traffic (the WiFi driver allocates up to 8 receive buffers on demand) and with a Host connected;
- LVGL peak with the Settings or link sheets open. The simulator peaks at 54,064 of 56,600 B, but its 64-bit pointers overstate the device;
- main and radio stack use once TB10's code runs on them.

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

All options keep the worksheet's rows that are not event storage: tables 10,240 B, snapshots 4,096 B, bookkeeping 1,024 B and view 4,096 B, together 19,456 B. The sizes of B, C and D are estimates to check, not measurements.

### A. Keep the design and reclaim memory elsewhere

Rings, staging and event types stay as TB10 describes. The 34.7 KB comes from stacks, the LVGL pool and driver settings.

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

## Sizes compared

"Spare" is what remains above the 20 KiB floor. The rule state is 8,653 B: TB12 2,048, TB14 256, TB15 4,301 and an estimated 2,048 for a TB13 baseline index. TB20 is not included.

| Option | Total | Spare, nothing reclaimed | Spare, stacks trimmed | Spare, stacks and LVGL trimmed | The last, with rule state |
| --- | ---: | ---: | ---: | ---: | ---: |
| A | 54,272 B | −34,712 B | −23,448 B | −7,064 B | −15,717 B |
| B1 | 24,576 B | −5,016 B | 6,248 B | 22,632 B | 13,979 B |
| B2 | 28,672 B | −9,112 B | 2,152 B | 18,536 B | 9,883 B |
| C | 22,016 B | −2,456 B | 8,808 B | 25,192 B | 16,539 B |
| D | 23,552 B | −3,992 B | 7,272 B | 23,656 B | 15,003 B |

- **Stacks trimmed:** main 16 to 8 KiB and radio 8 to 5 KiB, 11,264 B. That leaves about 3.5 KB and 2.5 KB never used at today's load.
- **LVGL trimmed:** pool 64 to 48 KiB, 16,384 B. Depends on the unmeasured peak with sheets open.
- **Other candidates, not in the table:** `CONFIG_BTDM_CTRL_BLE_MAX_CONN` from 3 to its minimum of 1 (the SDK states 1 KB each, and the device never connects), the 25,600 B draw buffer (a smaller one redraws in more passes), the lwIP task's 3,072 B stack, and the tables and snapshots themselves.
- The 4,096 B view row may come out of the LVGL pool rather than the heap.

## Questions

1. Which option, or which combination or alternative not listed, should TB10 and TB11 use? What would change your answer?
2. Are any figures, estimates or constraints above wrong or missing? Check them against the code and documents.
3. How does your choice discard an ineligible window, assign evidence keys, and handle loss, configuration changes and late HCI packets?
4. Which memory should be reclaimed, in what order, and what must be measured first?
5. Is the 20 KiB floor right? Are 500 events/s and the table sizes the right targets?
6. Does your choice leave room for TB12 to TB15 and TB20, and what breaks first when it does not?
7. What is the smallest experiment on the board that would prove your choice wrong?
