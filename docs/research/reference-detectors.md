<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# SquachWatch-CYD and ESP32-DIV as reference detectors

Research date: 2026-11-02

The owner asked which of the detections in two public ESP32 projects the Monitor Device should carry. Both were cloned at their default branch heads into a temporary directory and read, not built or run, and nothing from them was copied into this repository. The signatures adopted from this survey are re-derived from primary sources in [radio-signatures.md](../radio-signatures.md); the policy is [ADR 0028](../adr/0028-report-graded-signature-matches.md).

## SquachWatch-CYD

[`skizzophrenic/SquachWatch-CYD`](https://github.com/skizzophrenic/SquachWatch-CYD), GPL-3.0. Arduino and NimBLE firmware for the ESP32-2432S028R and other boards; its README lists the E32R28T as running its 2.8" ILI9341 build, so everything it matches over WiFi and BLE is in reach of this board's radio.

It sorts matches into eighteen types: Flock, Axon, camera glasses, skimmers, Raven, AirTag, drones, plate readers, generic cameras, Samsung, Google and Tile trackers, Ring, deauthentication floods, evil twins, iBeacons and pentest tools (Flipper Zero, Pwnagotchi, WiFi Pineapple, deauthers). Its `docs/DETECTIONS.md` grades every vendor prefix against the IEEE registry and records several errors common to other detectors (`00:0E:58` is Sonos; Flipper's company ID is `0x0E29`, not `0x0FBA`; Espressif blocks flag every ESP32). That document was the starting list for this survey.

Re-checking its tables against the registries on 2026-11-02 found further rows this project does not adopt: `BC:DD:C2` "Arlo" is Espressif, `A4:C1:38` "Tuya" is Telink, five prefixes are unregistered or locally administered, and `0x1101` is a Classic service class that legacy BLE advertisements do not normally carry. It also misses `0x3080`, the Flipper Zero UUID for an unknown case colour, and matches Pwnagotchi on JSON text that `pwngrid` may compress.

Ideas worth keeping, independent of its code:

- Grading confidence per signature row rather than per type.
- A spam watch that trips a tracker type into a flood state when many of its addresses are each heard once and vanish. It informs the candidate `tracker-spam/1`.
- "Regulars": devices seen on several days stop interrupting. For a desk device this is the main noise control, and here it maps to Transmitter Baselines.
- Decoding Remote ID rather than just flagging it.

GPL-3.0 code cannot enter the Apache-2.0 firmware ([ADR 0027](../adr/0027-license-firmware-under-apache-2-0.md)). Signature values are facts and are taken from their primary sources instead.

## ESP32-DIV

[`cifertech/ESP32-DIV`](https://github.com/cifertech/ESP32-DIV), MIT. A multi-band toolkit for an ESP32-S3 handheld with add-on nRF24, CC1101, IR and RFID hardware; it also ships a CYD build. Most of its features transmit (deauthentication, beacon and BLE spam, jamming, Karma, keystroke injection, sub-GHz replay) and are excluded by [ADR 0001](../adr/0001-keep-radio-monitoring-observational.md).

Its receive-only detectors:

| Detector | What it does | Here |
| --- | --- | --- |
| Deauth Detector | Counts deauthentication frames while listening | Covered more strictly by `deauth-rate/1` (TB12) |
| Skimmer Detect | BLE scan for default serial-module names | Name list folded into the catalogue's serial-module row |
| AirTag Sniffer | Apple type `0x12`, and type `0x07` with model byte `0x05` | `0x12` catalogued at Medium; `0x07` left out (spoofer territory) |
| WPS Scanner | Reads the WPS element of beacons | A Radio Label for TB10's BSS view at most, not a signature |
| MouseJack Scan | nRF24 in promiscuous ESB mode, finds vulnerable Logitech/Microsoft receivers | Needs an nRF24; finds vulnerable devices, not attacks. Deferred with add-on radios |
| Jamming Detector | CC1101 sub-GHz energy versus packets | Needs a CC1101. Deferred with add-on radios |

The board has one spare external SPI chip select (GPIO 27, shared with MicroSD) and one input-only GPIO (35), so at most one add-on module would fit. The owner deferred add-on radios on 2026-11-02.
