<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# MVP interface model

The active E32R28T uses a calibrated 320×240 landscape touch interface with a dark, accessible theme. Color is always paired with text, icon, or shape; Alert severity colors are reserved for Alerts, while complementary accents distinguish navigation and data.

The palette ([`theme.hpp`](../firmware/ui/include/firmware/ui/theme.hpp)) is deep navy surfaces with rounded, thinly bordered panels, muted captions, and cool neon data accents: cyan, violet, blue, teal, green, pink and magenta. Numbers on the cards are white so they read easily, whatever the colour of their gauge; headings, link details (`ch6 2.4G`), states and causes stay muted. Red, orange, amber and yellow never appear as data accents, so no gauge or value can read as an Alert. The owner chose two exceptions, each known by its shape and its fixed place, and neither is a value: the Claude agent mascot, drawn in Claude Code's own terracotta and always with its crab shape, and the yellow lightning bolt of the Component Power Draw panel.

Paired rates share two colours everywhere: blue for data coming in (download, storage read) and pink for data going out (upload, storage write). The two power readings are named in blue (CPU) and green (GPU), which do not stand for a maker.

The chrome follows a quiet style: actions are outlined pills on a recessed fill (cyan outline and text for the expected one, muted for the rest; a bare text label did not read as a button in the first board session), hairlines instead of boxes where a box adds nothing, and overlays as sheets rising from the bottom edge with a grab handle. Repeated styles are shared LVGL styles, so each costs pool memory once.

## Persistent status bar

Every screen keeps:

- the clock, or an honest `Time unavailable` state before the first post-boot time source;
- the highest-priority unacknowledged Alert and remaining Alert count;
- compact host/USB state; and
- a radio tray: one fixed slot each for WiFi and BLE.

Live Host data shows as a cyan USB glyph rather than the word; every other connection state is spelled out. A hairline separates the bar from the cards. The bar is one 12 pt line, left to right: the connection, a flexible centre kept free for the future Alert, the radio tray, then the clock, then the Settings gear.

The radio tray sits beside the clock, phone-style. Each radio has its own slot that no reading moves: the WiFi icon, then a fixed one-character flag box, then a fixed 27 px channel box (`ch11`, `ch14`; digits never shift anything); the BLE icon (a drawn rune: the font's Bluetooth symbol reads as a filled pill at 12 px), then a flag box. A flag sits right after its own icon so it can never be read as the other radio's, and the two slots are 8 px apart against 2 px inside a slot. BLE shows no channel: its controller cycles the three advertising channels itself. A 1x12 hairline in the rule colour and a 6 px gap come before the clock. The state is the icon's colour, always with a mark where colour alone would be ambiguous:

| State | Colour | Mark |
| --- | --- | --- |
| Working (scanning or waiting its turn) | WiFi cyan, BLE blue, icon and channel alike | none |
| Off (operator-disabled) | dim `0x3A4266` | a slash across the icon |
| Gap (the latest window was lost) | muted | `~` |
| No data (unknown, never idle or quiet) | muted | `?` |
| Fault | text | `!` |

The colour does not follow the Observation Window: windows alternate about five times a second, and lighting the open one read as pulsing on the board. Fault, gap, no data and off win over scanning and idle. The WiFi channel is the active window's while scanning, the last observed one while idle, gap or fault, and blank when unknown. An off radio drops its flag box and, for WiFi, its channel box, so the slashed icon sits beside its neighbour rather than before an empty gap; only an operator toggle moves the tray. Both radios off (Host only) is both slots off. Red, orange, amber and yellow stay reserved for Alerts.

This replaces a single coverage label that swapped between "WiFi chN" and "BLE scan" in one spot. Observation Windows alternate about five times a second, so it read as blinking (owner feedback from the first board run). With fixed slots only a colour changes, and only in that radio's own place.

The gear is the last item: `LV_SYMBOL_SETTINGS` in the text colour (never an Alert colour) in a fixed 26x20 box flush with the bar's right edge, so no text change moves it. The targets of the right-hand group are each 20 px tall with 4 px of extra touch margin all round (28 px, so the bar's height is covered and the margins of neighbours meet): tapping a radio's slot (its icon, flag or channel) opens that radio's [WiFi or BLE screen](#wifi-and-ble-screens), and tapping the clock or the gear opens Settings, whose **Radios** section is one tap further. The connection text keeps its own target (2 px margin, so it never meets the tray's even at the widest) and opens the Host link sheet. The flexible centre is not a target: it opens nothing and is reserved for the future Alert.

The worst case, "Disconnected" plus the whole tray with its flags shown plus "Time unavailable" plus the gear, measures 306 px of the 312 px (84 + 95 + 101 + 26), leaving the centre free; the simulator's `system-screen` scenario checks it. The clock has no zone suffix; when the zone is unknown it still says `UTC`, so it can never pass as local time.

Tapping the connection text opens the Host link sheet (versions, the paired computers, and any link fault, as rows built only while it is open); tapping a radio slot opens that radio's screen, and the gear or the clock opens the settings sheet at its Clock section. Only one of these is open at a time, and a pairing prompt closes them all. While one is open, a tap anywhere on the status bar closes it and opens nothing else.

A sheet closes with its Done pill or with a tap anywhere outside it, the status bar included. While a sheet is open a transparent full-screen scrim sits between the Overview and the sheet and takes every outside touch, so a tap on the bar or the gear only dismisses and never also opens something else. The scrim is created when the sheet opens and deleted when it closes, so a closed sheet holds no pool memory for it. This applies to both the settings sheet and the Host link sheet. A radio screen has the same scrim beneath it, so only the status bar's taps reach it; the pairing prompt has no scrim (it is a decision, not a sheet).

Alert priority sorts by Severity, then Confidence, then recency.

## Overview

Overview is the primary screen. Under the status bar it shows the Host Metric cards, and along the bottom the Agents bar:

- **dials**, three to a row: CPU, RAM (Physical RAM Occupied) and Storage. Each is a 270° gauge with its share in the centre and one short line under it: the core bars for CPU (below), used / total for RAM, and for Storage (the startup volume's used share) the read and write totals over every physical disk in two fixed slots (a blue `R` and a pink `W`, each followed by its value in its own box), so the line does not shift as the numbers change;
  - **Core bars:** one small bar per logical processor (thread) under the CPU dial, in the operating system's own order, its height the load. Up to 16 stand in one line of 11 px; 17 to 64 in two lines of 7 px, each with an even number so the two threads of a core stay together. The kind of core ([Core Kind](../CONTEXT.md)) has a fixed colour that means the same on every computer, so no legend is needed: pink super, cyan performance, violet performance with 3D V-Cache, green efficient, slate low power. The empty part of a bar is a dark tint of that colour, so an idle core shows its kind too. The height of the track ranks the speeds within the computer, the fastest at full height, so faster and slower do not depend on colour alone; a V-Cache core is as tall as a Performance one and differs from it by colour only. No words name the kinds. Without per-core readings there are no bars; a retained card keeps the empty tracks. One object draws all of them, so 64 bars take no more of the LVGL pool than one (about 240 bytes at peak).
- **panels**, two to a row, each led by a glyph instead of a title:
  - **Battery / Power:** on any host whose battery charge is not `Absent`, a drawn cell filled to the charge, with a bolt while on power; the charge and the time left (`5h12m left`, `1h15m to full`) or the state beside it; and a health line underneath (`Health`, `Service` or `Replace`, a bar and the maximum capacity). A retained charge greys the fill rather than emptying it, since an empty cell would read as a flat battery; a retained health is captioned `Last`. On a batteryless host (charge `Absent`), if the optional power keys are present and at least one source exists (availability not `Unsupported` or `Absent`), the panel switches automatically to **Component Power Draw**: a yellow lightning-bolt glyph replaces the cell (the owner's exception to the Alert colours), with summed watts (`60W`), what it covers (`CPU + GPU`, `CPU package`, or `GPU`), and the per-source breakdown (`CPU 25W  GPU 35W`, the names in blue and green, each part in a fixed slot) or a missing-source cause (`CPU Unavailable`, `GPU Read error`) underneath, with no bar. During a transient gap or read error while a source exists, it stays in power mode with `--` and its cause, never `No battery` and never `0W`; retained readings dim and carry `Last`. When charge is `Absent` and power keys are omitted or both sources are `Unsupported`/`Absent`, it shows `--` and `No battery`;
  - **Network:** the link line on top: one icon per Active Physical Link (the WiFi glyph, a drawn Ethernet port, or two joined nodes for another link; at most three, then `+N`), followed by `VPN` when the primary route is a tunnel and the Host WiFi coverage (`ch6 2.4G`, `5/6G unseen`; shortened to `ch6`, `5/6G` beside other icons) when the Host knows it, or `Offline` when there is no route. Then a blue download row and a pink upload row, the totals over those links, each a value and a log-scale meter (100 B/s to 1 GB/s) so a few KB/s and tens of MB/s both register. Retained rates keep their values, drop their meters, and the link line leads with `Last` and gives up the glyph unless it would be left with no words; and
- **the Agents bar**: each agent's mascot in a fixed fifth of the bar, left to right Codex, Claude, Gemini, Grok, OpenCode (the wire order differs: Gemini and OpenCode were appended after Grok, and the bar maps wire slot to position explicitly), with no words in the normal states. Not running is a dim silhouette; running or idle is the mascot in its own colour, still; busy animates it (Claude's crab dances, Codex's `>_` cursor blinks, Gemini's four-point sparkle spins and pulses between an upright and a diagonal star, the Grok mark rocks, OpenCode's inner block blinks). Gemini is drawn in its own blue and OpenCode as a rounded terminal-window outline with a small block, in a neutral light colour like the Codex and Grok marks; the largest mascot (Claude, 32 px) fits a fifth (61 px) unscaled. Busy comes from the Host's activity sources ([agent-integrations.md](agent-integrations.md)); a running agent with no such source is simply still. When processes cannot be listed the bar shows `--` and the cause and no mascot, so a failure never reads as nothing running. A retained reading is dimmed, labelled `Last`, and every mascot stops. A link fault takes the bar's place, so its cause stays visible.

Cards come from the card registry in order, and a card's view chooses dial or panel, so adding a metric needs no layout change while the grid has room. WiFi and BLE have no Overview view yet; their place is open until the radio slices (M5) define their summaries. The whole Overview uses about 43 KB of the board's 56 KB LVGL pool steadily and about 50 KB at peak (about 48 KB in use with the Host link sheet open, the scrim included), measured by `./dev run simulator -- preview`. Cards use dials, animated state icons, and at most two or three concise numerical values such as network RX/TX. Apart from the core bars, which show the present second only, the MVP Overview has no graphs, sparklines, automatic rotation, or scrolling. Tapping a card opens its expanded screen; a clear back control returns to Overview. Alerts open from the persistent status bar, and Settings opens from the gear at the bar's right end. A dial's value is 18 pt, but `100%` (46 px wide, almost the 48 px opening of the 64 px ring) drops to 14 pt (35 px); the Storage read and write boxes are 32 px, exactly the width of the widest rate `999M`.

## Stale host state

After three seconds without a one-second Host Metric snapshot, Host cards dim and show data age. Live gauges and animations decay toward their neutral minimum without claiming that a zero value was measured. The last numeric sample remains frozen and labeled `Last`, with Host Last Seen on Overview and expanded Host screens. After 15 seconds, the persistent bar shows the host disconnected while standalone radio monitoring continues if power remains available.

Expanded historical graphs remain a V1 feature. When they exist, a disconnect will freeze and dim their last dataset rather than erase it.

## Expanded screens

Expanded System, Storage, Network, and Agents screens show current detailed values, source age, Metric Availability reason, and relevant status lists; their historical graphs remain V1. Expanded Network and WiFi screens show Host WiFi Coverage as observable, outside supported coverage, or unknown; observable never implies continuous or current capture. The WiFi screen identifies its 2.4 GHz scope. Expanded WiFi and BLE screens follow the evidence and coverage views defined in [`radio-model.md`](radio-model.md).

### WiFi and BLE screens

A tap on a radio's slot in the status bar opens its screen below the bar, which stays visible. A tap anywhere on the bar closes the screen, from the list or a detail. Both work without a Host and refresh once a second. From top to bottom: Back with the title and the position in the list (`1-4 / 36`), two summary lines, then a scrolling list of 36 px rows.

- **WiFi summary:** channel, networks (`BSS`), other transmitters (`TX`), estimated airtime with the number of frames it leaves out (`unk`), then management, control and data frames per observed second (`M`, `C`, `D`) and losses (`Drop`).
- **BLE summary:** advertisements per observed second (`Adv`), transmitters, losses, evicted entries and malformed reports.
- **Rows:** a badge with text and its own outline (pill or box) for the kind, the name or address, Signal Strength and age. Networks come before transmitters; within each, the strongest first.
- **Detail:** a tap on a row opens everything kept about it; Back returns to the same place in the list. An entry that left the table reads `Entry expired`.
- **States:** `Radio disabled`, `Radio fault`, `Coverage gap` and `no-data` replace the numbers, never a zero. `Radio disabled` comes with a `Turn on in Settings` button, which closes the screen and opens the settings sheet at Radios. After a loss the counts read `at least`.

Names are untrusted: every byte that is not printable ASCII shows as `\xNN`. While a finger is on the list its rows hold still; new readings appear when it lifts. Five row objects serve the whole list, so a screen adds about 5.2 KB to the LVGL pool however long the list is.

## Alerts

A new Alert produces a persistent screen banner and RGB Severity signal. Opening a Radio Alert shows its evidence and Confidence; opening an Operational Alert shows its concrete cause and affected subsystem with no Confidence field. Distinct type icons prevent operational faults from appearing to be wireless events. A separate acknowledge action removes banner emphasis without ending an active episode or deleting it from history. During Coverage Gaps an active episode is labeled as currently unassessable. Recovery requires sufficient observed quiet time; reboot marks previously active episodes interrupted, preserves their last evidence, and starts fresh episodes only on new qualifying evidence. Interrupted must not be presented as recovered. Optional speaker alerts are deferred to [FR01](tickets/FR01.md).

Operational Alerts cover protocol incompatibility/negotiation failure, radio initialization failure, persistent-state corruption or recovery loss, and repeated firmware crash/reset. Ordinary host disconnect, denied Location permission, and Operator-disabled radios remain visible status rather than Alerts. Operational Severity is Low for degradation of a nonessential capability, Medium for one monitoring subsystem unavailable, and High when host monitoring cannot negotiate or retained evidence is damaged. MVP uses only Low, Medium, and High. Extreme is deferred until the relevant detections and sufficient validation data support it; no version is assigned.

In V2, an idle missing SD card is also status. Failure to start an explicitly requested Survey Session, SD removal, insufficient space, corruption, or a write failure during recording creates an Operational Alert and stops the session without stopping ordinary monitoring.

## Setup and settings

First start verifies the hardware profile, runs five-point touch calibration and validation, sets basic display preferences, shows USB host state, and then permits entry to Overview even without the daemon. First start does not block on a WiFi Channel Plan choice; the device starts observing on a world-safe default range. Settings provides normal recalibration and separate confirmed actions for erasing Radio History and performing a factory reset. A USB recovery command can clear unusable touch calibration.

Settings also provides independent persisted controls for enabling or disabling WiFi observation and BLE observation, plus a WiFi Channel Plan preference (a regional preset or the world-safe default) that the Operator may change at any time; it affects only which WiFi channels the scheduler dwells on and has no effect on BLE observation or on any radio's enabled state. A disabled radio must be labeled `Radio disabled`; it must never appear as measured zero activity or a Coverage Gap. Disabling a radio ends its active radio episodes with reason `configuration changed` but does not create an Alert or erase history. The remaining enabled radio receives the full scheduler budget; with both radios disabled, the device acts as a host-only monitor. The settings sheet has two sections chosen by a "Clock" | "Radios" pill pair in its header (Done sits at its right, Recalibrate and Debug along its bottom in both sections). Only the shown section's rows exist, so a closed sheet and the hidden section hold no pool memory. **Clock** has the 24-hour and manual-zone switches and the offset stepper. **Radios** has a WiFi observation switch and a BLE observation switch, independent of each other, with a caption that an off radio reads `Radio disabled`, not zero, and that the choice is not saved across restarts (persistence arrives with TB16). A switch sends the same control request as the `DEV:RADIO_WIFI_ON/OFF` and `DEV:RADIO_BLE_ON/OFF` serial commands, and the switches show the radio config in force whenever the section is shown and whenever it changes while open; a request the radio task could not queue puts the switch back. The sheet with Radios open uses about 49 KB of the LVGL pool (Clock 51 KB, Host link 50 KB; peak unchanged at about 54 KB). Settings explains that the WiFi Channel Plan selects listening channels and does not establish legal compliance. Product documentation retains the general reminder that Operators are responsible for complying with their local law.

## About

The About screen supports interoperability troubleshooting. It displays at least:

- firmware version and build identity;
- hardware profile and active variant;
- firmware-supported protocol range;
- negotiated protocol version;
- protocol version advertised by the connected Host;
- Host daemon version when available;
- rule, configuration, persistence-schema, and calibration-schema versions;
- device uptime and last reset reason; and
- setup-app version/status when the Host provides it; V2 adds privileged-helper version/status.

If Host and firmware cannot negotiate a protocol, About and firmware diagnostics remain usable. The screen shows the firmware-supported range and raw incoming Host version, rejects incompatible Host data and configuration, and directs the Operator to update guidance.

## Pairing and time

The first valid USB handshake shows a short matching code on both sides; the display shows it with the Host Name, large, in spaced cyan digits, with Confirm and Decline as text actions. Touch confirmation binds random Pairing Identities; unpairing stops Host exchange and returns immediately to standalone monitoring without deleting history. A Host pairs with one Monitor, and a Monitor remembers up to five Hosts ([ADR 0030](adr/0030-remember-up-to-five-computers.md)).

The screens, with `<name>` standing for the computer's label:

| Screen | Title | Content | Actions |
| --- | --- | --- | --- |
| Pairing, a place is free | `Pair with this computer?` | `<name>`, the code, `The computer shows the same code` | `Decline` `Confirm` |
| Pairing, all five taken | `Replace a computer?` | `<name>`, the code, `All 5 places are used` | `Decline` `Choose` |
| Choosing | `Remove which computer?` | five rows, last connected first | `Back`, or a tap on a row |
| Confirming | `Replace this computer?` | `Remove <old>`, `Add <new>`, the code | `Back` `Replace` |
| `Computers`, from the Host link sheet | `Computers` | one row each, last connected first, `Connected` on the current one; `No computers yet` when empty | `Done`, or a tap on a row |
| Removing | `Remove this computer?` | `<name>`, `It must pair again to come back` | `Cancel` `Remove` |

No single tap removes a computer, and the button that does is not where the row was. A new pairing request returns to the first screen. The rows of a screen exist only while it is shown, because the LVGL pool has no room to keep them.

The Host supplies UTC, timezone, and uncertainty during handshake and periodically afterward. Alert ordering uses monotonic device time within a boot and durable ordering across boot identities. Significant corrections create a Time Discontinuity and never rewrite retained timestamps. Retained Host-impact evidence displays timing uncertainty; MVP has no Extreme escalation. Future Extreme timing limits require validation.
