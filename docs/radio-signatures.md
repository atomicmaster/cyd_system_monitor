<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# Radio signature catalogue

This is the list of Signatures the Monitor Device matches against passively received WiFi frames and BLE advertisements, with each row's source and Signature Grade. [ADR 0028](adr/0028-report-graded-signature-matches.md) sets the policy; [TB20](tickets/TB20.md) implements the matcher and [TB21](tickets/TB21.md) the Alert rules built on it. Terms follow [CONTEXT.md](../CONTEXT.md).

A Signature Match is a Radio Observation. It names the registrant or format that matched and the category that registrant or format suggests, with the grade. It never says the physical object *is* that product. On its own, no match is an Alert.

## Grades

| Grade | Rule | Shown |
| --- | --- | --- |
| High | The identifier is registered to, or published by, the maker, and the category shown is that maker's main line or the format's stated purpose. | Category and grade |
| Medium | The registrant makes the category shown but also much else; or the signature is a self-chosen name or unassigned value known only from field reports. | Category, grade and the caveat |
| Low | A module or ODM vendor, or a value anyone may use. | Never by itself. It only strengthens a High or Medium match from the same transmitter in the same session. |

Locally administered addresses (bit 1 of the first octet set) and prefixes absent from the IEEE registry have no registrant, so they are not catalogued at any grade. A random BLE address carries no vendor prefix, so prefix rows apply to WiFi transmitters and to public BLE addresses only.

## Where the evidence comes from

Matching runs where the frame or advertisement is parsed (TB10's WiFi callback and TB11's HCI worker), so no payload bytes are kept after the match. These are the fields each kind of signature reads:

| Signature kind | WiFi | BLE |
| --- | --- | --- |
| Vendor prefix | Transmitter, receiver and BSSID of any captured frame, including probe requests | Public addresses only |
| Network name | SSID of beacons, probe responses and probe requests | — |
| Advertised name | — | Complete or shortened local name (AD `0x08`/`0x09`) |
| Company ID | — | Manufacturer-specific data (AD `0xFF`), first two bytes |
| 16-bit UUID | — | UUID lists (AD `0x02`/`0x03`) and service data (AD `0x16`), which is where most trackers announce themselves |
| Format | Vendor-specific elements (ID `0xDD`) and other numbered elements of beacons | Service-data and manufacturer-data bytes after the identifier |
| Text in the payload | — | Byte search of the whole advertisement |

## Vendor prefixes

Registrant names are copied from the IEEE MA-L registry snapshot listed under [Provenance](#provenance).

#### Surveillance cameras, doorbells and plate readers

| Prefixes | Registrant (IEEE MA-L) | Shown as | Grade |
| --- | --- | --- | --- |
| `B4:1E:52` | Flock Safety | Flock Safety camera | High |
| `24:B2:B9`, `D0:39:57`, `00:F4:8D`, `14:5A:FC`, `80:30:49`, `E0:0A:F6`, `70:C9:4E`, `3C:91:80`, `D8:F3:BC`, `74:4C:A1`, `9C:2F:9D`, `C0:35:32`, `94:08:53`, `E4:AA:EA`, `F4:6A:DD`, `E8:D0:FC`, `B8:1E:A4`, `70:08:94`, `58:00:E3`, `5C:93:A2`, `64:6E:69`, `14:B5:CD` | Liteon Technology Corporation | Flock Safety camera (module vendor; corroborates a Flock SSID or name only) | Low |
| `08:3A:88`, `E0:4F:43` | Universal Global Scientific Industrial., Ltd | Flock Safety camera (module vendor; corroborates a Flock SSID or name only) | Low |
| `58:8E:81`, `EC:1B:BD`, `90:35:EA` | Silicon Laboratories | Flock Safety camera (module vendor; corroborates a Flock SSID or name only) | Low |
| `00:03:7F` | Atheros Communications, Inc. | Flock Safety camera (module vendor; corroborates a Flock SSID or name only) | Low |
| `00:A0:D8` | SPECTRA - TEK | Flock Safety camera (module vendor; corroborates a Flock SSID or name only) | Low |
| `00:04:7D`, `00:18:85`, `00:1F:92`, `4C:CC:34` | Motorola Solutions Inc. | Motorola Solutions (public-safety equipment, incl. plate readers) | Medium |
| `B8:E2:8C` | MOTOROLA SOLUTIONS MALAYSIA SDN. BHD. | Motorola Solutions (public-safety equipment, incl. plate readers) | Medium |
| `00:BF:15`, `0C:BF:15` | Genetec Inc. | Genetec (security systems, incl. AutoVu plate readers) | Medium |
| `AC:9F:C3`, `18:7F:88`, `34:3E:A4`, `54:E0:19`, `5C:47:5E`, `64:9A:63`, `90:48:6C`, `9C:76:13`, `CC:3B:FB`, `C4:DB:AD`, `24:2B:D6`, `00:B4:63`, `50:E4:67` | Ring LLC | Ring camera, doorbell or alarm | High |
| `3C:A0:70`, `70:AD:43`, `74:13:48`, `74:AB:93`, `C8:19:D8`, `F0:74:C1` | Blink by Amazon | Blink camera | High |
| `34:D2:70`, `F0:27:2D`, `FC:65:DE`, `68:37:E9` | Amazon Technologies Inc. | Amazon device (Echo, Fire TV, Ring, Blink…) | Medium |
| `2C:AA:8E`, `D0:3F:27`, `7C:78:B2` | Wyze Labs Inc | Wyze camera or smart-home device | Medium |
| `C0:56:E3`, `44:19:B6`, `28:57:BE` | Hangzhou Hikvision Digital Technology Co.,Ltd. | Hikvision camera | High |
| `E0:A7:00` | Verkada Inc | Verkada camera or access control | High |
| `70:1A:D5` | Avigilon Alta | Avigilon Alta camera | High |
| `00:40:8C`, `B8:A4:4F` | Axis Communications AB | Axis camera | High |
| `D4:2D:C5` | i-PRO Co., Ltd. | i-PRO camera | High |

#### Body cameras and public-safety sensors

| Prefixes | Registrant (IEEE MA-L) | Shown as | Grade |
| --- | --- | --- | --- |
| `00:25:DF` | Axon Enterprise, Inc. | Axon body camera or TASER | High |
| `28:24:FF` | WNC Corporation | Axon body camera (ODM; corroborates an Axon SSID or advert only) | Low |
| `00:1D:96` | WatchGuard Video | WatchGuard Video body or in-car camera | High |
| `00:23:BD` | Digital Ally, Inc. | Digital Ally body or in-car camera | High |
| `D4:11:D6` | ShotSpotter, Inc. | ShotSpotter gunshot sensor | High |

#### Camera glasses

| Prefixes | Registrant (IEEE MA-L) | Shown as | Grade |
| --- | --- | --- | --- |
| `98:59:49` | LUXOTTICA GROUP S.P.A. | Luxottica eyewear, e.g. Ray-Ban Meta (the group also owns ordinary IT equipment) | Medium |

#### Drones

| Prefixes | Registrant (IEEE MA-L) | Shown as | Grade |
| --- | --- | --- | --- |
| `60:60:1F`, `34:D2:62`, `48:1C:B9`, `E4:7A:2C`, `58:B8:58`, `04:A8:5A`, `8C:58:23`, `0C:9A:E6`, `88:29:85`, `4C:43:F6` | SZ DJI TECHNOLOGY CO.,LTD | DJI (drones, gimbals, cameras) | Medium |
| `9C:5A:8A`, `EC:72:F7`, `34:91:F0`, `C8:A1:62` | DJI BAIWANG TECHNOLOGY CO LTD | DJI (corroborates a Remote ID match only) | Low |
| `38:1D:14` | Skydio Inc. | Skydio drone | High |
| `90:03:B7`, `90:3A:E6`, `A0:14:3D` | PARROT SA | Parrot drone | Medium |
| `00:12:1C`, `00:26:7E` | PARROT SA | Parrot (older blocks also used by Parrot car kits) | Low |

#### Bluetooth serial modules

| Prefixes | Registrant (IEEE MA-L) | Shown as | Grade |
| --- | --- | --- | --- |
| `98:D3:31` | Shenzhen Bolutek Technology Co.,Ltd. | Bolutek serial module (HC-05 maker) (public BLE address only; corroborates a module name) | Low |
| `00:1A:7D` | cyber-blue(HK)Ltd | CSR-based Bluetooth dongle or module (public BLE address only; corroborates a module name) | Low |

## Bluetooth identifiers

Assignee names are copied from the Bluetooth SIG assigned-numbers snapshot listed under [Provenance](#provenance). A UUID matches in a UUID list or as service data.

| Category | Identifier | Assignee | Shown as | Grade |
| --- | --- | --- | --- | --- |
| Trackers | UUID `0xFCB2` with service data | Apple Inc. (the IETF DULT format) | Location tracker, plus its near-owner bit: *near owner* or *away from owner* | High |
| Trackers | UUID `0xFEED`, `0xFEEC`, `0xFD84` | Tile, Inc. | Tile tracker | High |
| Trackers | UUID `0xFD5A` | Samsung Electronics Co., Ltd. | Samsung SmartTag | High |
| Trackers | UUID `0xFE33`, `0xFE65`; company `0x08C3` | CHIPOLO d.o.o. | Chipolo tracker | High |
| Trackers | Service data `0xFEAA` whose first byte is `0x40` or `0x41` | Google LLC | Find Hub accessory (tracker or earbuds); `0x41` adds *unwanted-tracking protection on* | Medium |
| Trackers | Company `0x004C`, then type `0x12` with length `0x19` | Apple, Inc. | Find My network advertisement (AirTag, or an Apple device that is offline or lost); layout not checked, see [Formats and names](#formats-and-names) | Medium |
| Camera glasses | Company `0x0D53` | Luxottica Group S.p.A | Luxottica smart eyewear (Ray-Ban Meta, Oakley Meta) | High |
| Camera glasses | Company `0x03C2`; UUID `0xFE45` | Snapchat Inc | Snap Spectacles | High |
| Camera glasses | Company `0x060C` | Vuzix Corporation | Vuzix smart glasses | High |
| Camera glasses | UUID `0xFD5F` | Meta Platforms Technologies, LLC | Meta Reality Labs device (smart glasses or headset) | Medium |
| Camera glasses | Company `0x01AB`; UUID `0xFEB7`, `0xFEB8` | Meta Platforms, Inc. | Meta device | Medium |
| Body cameras | Company `0x034D`; UUID `0xFE6B`, `0xFE6C` | TASER International, Inc. | Axon body camera or TASER | High |
| Body cameras | UUID `0xFC81` | Axon Enterprise, Inc. | Axon body camera or TASER | High |
| Drones | Service data `0xFFFA`, app code `0x0D`, then one 25-byte ASTM F3411 message | ASTM Remote ID (SIG SDO list) | Remote ID drone, decoded: serial, position, altitude, operator position | High |
| Radio attack tools | UUID `0x3080`–`0x3083` | Unassigned; Flipper's own firmware advertises `0x3080` OR its case colour (1–3) | Flipper Zero | High |
| Flock accessories | Company `0x09C8` | XUNTONG | Flock Safety accessory (Flock's radio supplier) | Low |
| Gunshot sensors | UUID `0x3100`, `0x3200`, `0x3300`, `0x3400`, `0x3500`, exactly | Unassigned; field reports only | Raven gunshot sensor (unconfirmed on real hardware) | Medium |
| Serial modules | UUID `0x1101` | SIG service class SerialPort (a Classic profile) | Bluetooth serial port | Low |

## Formats and names

These have no registry. Each row names its source and whether it has been checked against that source.

| Category | Radio | Signature | Shown as | Grade | Source, checked? |
| --- | --- | --- | --- | --- | --- |
| Drones | WiFi | Beacon vendor element, OUI `FA:0B:BC`, type `0x0D`, carrying a Remote ID message pack | Remote ID drone, decoded; the serial names it | High | ASTM F3411 / ASD-STAN, as built by `opendroneid-core-c` `wifi.c`; checked |
| Drones | WiFi | Beacon vendor element, OUI `6A:5C:35` | French Remote ID (signalement électronique) drone | High | `opendroneid-core-c` `frdid_wifi_build_beacon_frame`; checked. Decoding is out of scope; match only |
| Radio attack tools | WiFi | Beacon with transmitter `DE:AD:BE:EF:DE:AD` and element ID 222 | Pwnagotchi; the unit's name when its payload is uncompressed printable ASCII | High | `pwngrid` `wifi/defines.go`, `wifi/pack.go`; checked. The payload may be compressed (element 223), so the address and element ID are the signature, not the JSON text |
| Radio attack tools | BLE | Name starting `Flipper ` | Flipper Zero (the owner can rename it) | Medium | Flipper firmware default; not checked |
| Radio attack tools | WiFi | SSID prefix `Pineapple_` | WiFi Pineapple setup network | Medium | Hak5 documentation; not checked (page needs a browser) |
| Radio attack tools | WiFi | SSID prefix `pwned` | ESP deauther control network | Medium | `esp8266_deauther` `A_config.h` default `AP_SSID "pwned"`; checked |
| Body cameras | WiFi | SSID prefix `AB2-`, `AB3-`, `AB4-`, `AXON-` | Axon body camera, pairing | Medium | Axon admin documentation; not checked (page needs a browser) |
| Body cameras | BLE | ASCII `BWCDEVICE` in either byte order anywhere in the advertisement | Axon body camera | Medium | Field captures (`all-cameras-are-beacons`, Apache-2.0); not checked |
| Body cameras | BLE | Name containing `BodyWorn` | BodyWorn (Utility) body camera remote | Medium | Field capture; not checked |
| Surveillance cameras | WiFi | SSID exactly `Flock`; prefix `flock-` (any case); prefix `Flock Camera` | Flock Safety camera network | Medium | Flock-You field reports; not checked |
| Surveillance cameras | BLE | Name `Flock`, `Pigvision`, `Flock_Setup`, `FS Ext Battery`, or `FS-` and 4–12 hex digits | Flock Safety accessory | Medium | Flock-You and field captures; not checked |
| Surveillance cameras | BLE | Name `Penguin`; a name of exactly ten digits | Flock Safety battery pack | Low | Flock-You; not checked. Common words and serials, so corroboration only |
| Serial modules | BLE | Default module names: `HM-10`, `HM-11`, `HM-19`, `AT-09`, `CC41-A`, `CC41`, `MLT-BT05`, `BT05`, `BT04-A`, `SPP-CA`, `HC-08`, `JDY-08`, `JDY-10`, `JDY-16`, `JDY-23`, `JDY-31` (compared without hyphens, any case) | BLE serial module with its factory name, as used in some card skimmers and many hobby projects | Medium | Module vendor defaults, as listed by ESP32-DIV (MIT) and SparkFun Skimmer Scanner (MIT); not checked |
| Beacons | BLE | iBeacon and Eddystone | As [TB11](tickets/TB11.md) defines them | High | TB11 |

The Apple type `0x12` layout is not published by Apple. It comes from Heinrich et al., "Who Can Find My Devices?" (PETS 2021), and the OpenHaystack project, and has not been checked against them yet.

A row marked *not checked* stays out of the firmware table until its source is checked during TB20 promotion, or the row is recorded as field-report-only with the owner's agreement.

## Behaviour, not signatures

These depend on rates or on how a transmitter behaves over time, not on one frame. Each needs its own versioned rule in [alert-rules.md](alert-rules.md) before fixtures are written.

| Behaviour | Rule and ticket |
| --- | --- |
| Deauthentication or disassociation rate | `deauth-rate/1`, [TB12](tickets/TB12.md) |
| BLE advertisement flooding, including Apple Continuity pop-up spam | `ble-flood/1`, [TB14](tickets/TB14.md) |
| BLE address churn | `ble-churn/1`, [TB15](tickets/TB15.md) |
| Floods of one tracker type from short-lived addresses (fake-AirTag spam) | Candidate `tracker-spam/1`, [TB21](tickets/TB21.md) |
| A tracker *away from its owner* that stays near the desk and is not in the Transmitter Baseline | Candidate `tracker-separated/1`, [TB21](tickets/TB21.md) |
| One SSID beaconed by BSSIDs that disagree about security | Candidate `evil-twin/1`, [TB21](tickets/TB21.md), still behind the roadmap's research gate |
| One BSSID answering probe requests for many unrelated SSIDs (Karma) | Research candidate ([roadmap](roadmap.md)) |

## Out of reach on this board

- **Classic-only Bluetooth skimmers** (HC-05, HC-06, RN42) answer only Classic inquiry, which transmits. The Monitor Device never transmits ([ADR 0001](adr/0001-keep-radio-monitoring-observational.md)), so only skimmers built on BLE modules can be matched.
- **Bluetooth 5 Long Range and extended advertising**, including long-range Remote ID: the ESP32-WROOM-32E's Bluetooth is 4.2.
- **5 and 6 GHz WiFi**: the radio receives 2.4 GHz only.
- **Nordic ESB (MouseJack) and sub-GHz jamming**: both need an add-on radio (nRF24L01+ or CC1101). The owner has deferred add-on radios.

## Considered and left out

| Value | Why |
| --- | --- |
| `00:0E:58` as a plate reader | Registered to Sonos, Inc. |
| `BC:DD:C2` as Arlo | Registered to Espressif Inc.; every ESP32, this board included |
| Espressif blocks as Flock | Same reason; field projects stopped trusting them |
| `A4:C1:38` as Tuya | Registered to Telink Semiconductor, in countless BLE gadgets |
| `00:E0:4C` Realtek, `B8:D7:AF` Murata as cameras | Generic chip or module makers, with no product source |
| `E4:05:40` (Axon), `B8:35:32` (Flock), `4C:69:05` (Blink), `20:13:00` (skimmer), `80:E1:26`/`80:E1:27` (Flipper) | Not in the IEEE registry |
| `82:6B:F2` (Flock), `02:C0:CA`, `02:13:37` (Hak5) | Locally administered; identify no vendor |
| `D8:1F:65` (Axon) | Registry lists it as Private |
| `0C:FA:22`, company `0x0E29` (Flipper Devices) | Real Flipper registrations, but a Zero sends neither; they match Flipper's BUSY Bar desk sign |
| Company `0x0FBA` as Flipper | Registered to Cosonic Intelligent Technologies (headsets) |
| Company `0x058E` as glasses | Meta Platforms Technologies; sent by Quest headsets |
| UUID `0xFD59`, `0xFD69` | Samsung; Galaxy phones send them for their own offline finding |
| `0xFEAA` without frame type `0x40`/`0x41` | Any Eddystone beacon; TB11 labels those as Eddystone |
| Apple type `0x07` (Proximity Pairing), "New AirTag" model bytes | Undocumented, sent by AirPods and copied by spoofers; useful to `ble-flood/1`, not as a tracker match |
| Raven UUIDs between `0x3100` and `0x3500` other than the five listed | Per SquachWatch issue #41, `0x3101`/`0x3102` are a Raven's GPS characteristics rather than its advertisement, and matching the whole range named an NVIDIA Shield a Raven |

## Provenance

Registries fetched 2026-11-02 (UTC):

| Source | URL | SHA-256 |
| --- | --- | --- |
| IEEE MA-L registry | `https://standards-oui.ieee.org/oui/oui.csv` | `52597d28a70cf44244df64515046a743b4faf709b79463e30c5726e5ad54a0b3` |
| SIG company identifiers | `bitbucket.org/bluetooth-SIG/public` `assigned_numbers/company_identifiers/company_identifiers.yaml` | `0683ea988bf949e4d9f38b790b3176a6ecabcf51753f837918b7fc6fb6120b98` |
| SIG member UUIDs | `assigned_numbers/uuids/member_uuids.yaml` | `f14992db1146963ffbfcebbbb134b77bdab8f36da5670d44912c3559710b2225` |
| SIG service UUIDs | `assigned_numbers/uuids/service_uuids.yaml` | `401d8e0962d2586dc2526e9ecedef40803c6e09b689767a526e86caa783c3166` |

The SIG SDO list (`uuids/sdo_uuids.yaml`: `0xFFFA` ASTM Remote ID) and service-class list (`uuids/service_class.yaml`: `0x1101` SerialPort) were read the same day.

Format sources: IETF `draft-ietf-dult-accessory-protocol-01` (location-enabled payload, §3.4–3.9); Google Fast Pair [Find Hub Network extension](https://developers.google.com/nearby/fast-pair/specifications/extensions/fmdn) (frame types `0x40`/`0x41`); `opendroneid-core-c` (Apache-2.0: message size, WiFi beacon elements); `pwngrid`; `flipperzero-firmware` `targets/f7/ble_glue/profiles/serial_profile.c`; SpacehuhnTech `esp8266_deauther` `A_config.h`. The Remote ID BLE app code `0x0D` is from ASTM F3411 as implemented by OpenDroneID receivers and is confirmed against F3411 during TB20 promotion.

The candidate list started from SquachWatch-CYD's `docs/DETECTIONS.md` (GPL-3.0) and ESP32-DIV (MIT); see [research/reference-detectors.md](research/reference-detectors.md). Every row above was re-derived from the sources named here. No code or table text was copied from either project.
