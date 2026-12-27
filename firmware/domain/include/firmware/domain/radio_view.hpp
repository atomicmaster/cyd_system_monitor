// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>
#include <type_traits>

#include "firmware/domain/coverage.hpp"
#include "firmware/domain/observation_event.hpp"

namespace firmware::domain {

// What the WiFi and BLE screens show (TB10, TB11). The radio task keeps the
// tables; the app loop takes one of these copies at 1 Hz, or at once after a
// scroll or a tap, and never sees the tables. A copy holds the summary, one
// page of rows and the selected entry, so its size does not grow with the
// tables. All values are plain data.

// Rows in one copy: the ones on the display plus one page to scroll into.
inline constexpr size_t kRadioPageRows = 12;

// A decoded label is untrusted bytes off the air; escape it with EscapeLabel.
inline constexpr size_t kMaxLabelBytes = 32;
enum class LabelState : uint8_t {
  kAbsent,   // no label was seen
  kHidden,   // the network hides its name
  kPresent,  // label[0..label_size)
};

// Four output bytes for each input byte, plus the terminator.
inline constexpr size_t kEscapedLabelSize = kMaxLabelBytes * 4 + 1;
using EscapedLabel = std::array<char, kEscapedLabelSize>;
// Printable ASCII as it is, a backslash doubled, every other byte as \xNN.
// Input beyond kMaxLabelBytes is ignored.
EscapedLabel EscapeLabel(std::span<const uint8_t> label);

// The same for both radios. Counters are totals since boot or the last
// configuration change; rates cover the recent eligible windows only.
struct RadioSummary {
  RadioState state = RadioState::kNoData;  // decides whether the numbers are shown at all
  // No eligible window yet: the rates are unknown, not zero.
  bool rates_valid = false;
  // Windows whose counts are a lower bound (loss, uncertainty or too many keys).
  bool lower_bound = false;
  uint32_t dropped = 0;    // events known to be lost
  uint32_t malformed = 0;  // rejected frames or reports
  uint32_t evicted = 0;    // entries pushed out of a full table
};

enum class WifiRowKind : uint8_t { kBss, kTransmitter };

struct WifiKey {
  WifiRowKind kind = WifiRowKind::kBss;
  MacAddress address{};
  bool operator==(const WifiKey&) const = default;
};

struct WifiRow {
  WifiKey key;
  uint8_t channel = 0;
  int8_t rssi_dbm = 0;  // when rssi_valid
  bool rssi_valid = false;
  LabelState label_state = LabelState::kAbsent;  // a BSS's SSID
  uint8_t label_size = 0;
  std::array<uint8_t, kMaxLabelBytes> label{};
  bool has_bssid = false;  // a transmitter's BSS, when its frames named one
  MacAddress bssid{};
  uint16_t age_s = 0;  // since the last sighting
  uint32_t frames = 0;
};

struct WifiSnapshot {
  RadioSummary summary;
  uint8_t channel = 0;  // of the last window; 0 when unknown
  uint16_t bss_count = 0;
  uint16_t transmitter_count = 0;
  // Frames per observed second, times ten.
  uint32_t management_x10 = 0;
  uint32_t control_x10 = 0;
  uint32_t data_x10 = 0;
  // Estimated airtime of the received frames, per thousand of observed time.
  // Frames whose airtime could not be estimated are counted beside it.
  uint16_t airtime_permille = 0;
  uint32_t airtime_unknown = 0;
  // Every BSS row comes first, then every transmitter; strongest first.
  uint16_t total_rows = 0;
  uint16_t first_row = 0;  // index of rows[0]
  uint8_t row_count = 0;
  std::array<WifiRow, kRadioPageRows> rows{};
  // The entry asked for; empty once it has expired or was evicted.
  std::optional<WifiRow> selected;
};

struct WifiQuery {
  uint16_t first_row = 0;  // clamped so that a full page is returned when there is one
  std::optional<WifiKey> selected;
};

// The random subtypes follow from the address; public is never decoded as random.
enum class BleAddressKind : uint8_t {
  kPublic,
  kNonResolvable,
  kResolvable,
  kStatic,
  kReserved,
};

struct BleKey {
  BleAddressKind kind = BleAddressKind::kPublic;
  MacAddress address{};  // most significant byte first, as it is written
  bool operator==(const BleKey&) const = default;
};

enum class BleFormat : uint8_t {
  kNone,
  kIBeacon,
  kEddystoneUid,
  kEddystoneUrl,
  kEddystoneTlm,
  kEddystoneIncomplete,
  kFindMyPattern,  // a format, never a claim about a tracker or its owner
};

struct BleRow {
  BleKey key;
  int8_t rssi_dbm = 0;  // when rssi_valid; HCI's 127 is unavailable
  bool rssi_valid = false;
  uint8_t advertising_type = 0;  // legacy PDU type, as HCI reports it
  BleFormat format = BleFormat::kNone;
  bool has_company = false;
  uint16_t company_id = 0;
  uint16_t age_s = 0;
  uint32_t reports = 0;
};

// The selected transmitter's decoded fields.
struct BleDetail {
  BleRow row;
  bool has_flags = false;
  uint8_t flags = 0;
  uint8_t uuid_count = 0;
  bool uuids_incomplete = false;  // more were advertised than are kept
  struct Uuid {
    uint8_t size = 0;                 // 2, 4 or 16 bytes
    std::array<uint8_t, 16> bytes{};  // most significant byte first
  };
  std::array<Uuid, 4> uuids{};
  // iBeacon, when row.format says so.
  std::array<uint8_t, 16> beacon_uuid{};
  uint16_t beacon_major = 0;
  uint16_t beacon_minor = 0;
  int8_t beacon_power_dbm = 0;
};

struct BleSnapshot {
  RadioSummary summary;
  uint16_t transmitter_count = 0;
  uint32_t advertisements_x10 = 0;  // per observed second, times ten
  // Strongest first, unavailable Signal Strength last, then by address.
  uint16_t total_rows = 0;
  uint16_t first_row = 0;
  uint8_t row_count = 0;
  std::array<BleRow, kRadioPageRows> rows{};
  std::optional<BleDetail> selected;
};

struct BleQuery {
  uint16_t first_row = 0;
  std::optional<BleKey> selected;
};

// The two copies share 4,096 B (TB10's worksheet).
static_assert(std::is_trivially_copyable_v<WifiSnapshot>);
static_assert(std::is_trivially_copyable_v<BleSnapshot>);
static_assert(sizeof(WifiSnapshot) + sizeof(BleSnapshot) <= 4096);

}  // namespace firmware::domain
