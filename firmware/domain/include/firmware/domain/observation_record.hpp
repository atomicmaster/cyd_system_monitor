// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <type_traits>

#include "firmware/domain/coverage.hpp"
#include "firmware/domain/observation_event.hpp"

namespace firmware::domain {

// The radio handoff (TB10; option G of docs/research/radio-memory-options.md). A receive
// callback makes one ObservationSample per frame or advertisement and appends
// it to one small ring shared by both radios. The radio task drains the ring
// while the window is still open and folds samples into counted
// ObservationRecords. Nothing reaches a consumer until the window closes: an
// eligible window is replayed, any other is discarded without a trace.

enum SampleFlag : uint8_t {
  kSampleRetry = 1u << 0,
  kSampleFcsValid = 1u << 1,     // the driver checked the FCS; never inferred
  kSampleTransmitter = 1u << 2,  // the address is present; an absent one is all zero
  kSampleReceiver = 1u << 3,
  kSampleBssid = 1u << 4,
  kSampleMalformed = 1u << 5,
  kSampleRssi = 1u << 6,
  kSampleAirtime = 1u << 7,  // airtime_us is an estimate, not unknown
};

// A label reference is an entry of the label arena (label_arena.hpp) or one of
// these two.
inline constexpr uint8_t kNoLabel = 0xff;      // none was seen, or it did not fit
inline constexpr uint8_t kHiddenLabel = 0xfe;  // the network hides its SSID

// One received frame or advertisement. BLE uses `transmitter` only.
struct ObservationSample {
  uint32_t offset_us = 0;  // since the window's receive start
  uint16_t length = 0;     // WiFi: FCS-inclusive; BLE: advertising data length
  uint16_t airtime_us = 0;
  uint16_t sequence_control = 0;  // WiFi, diagnostic only
  MacAddress transmitter{};
  MacAddress receiver{};
  MacAddress bssid{};
  uint8_t frame_class = 0;  // WiFi: type << 4 | subtype; BLE: address type << 4 | adv type
  uint8_t flags = 0;        // SampleFlag
  int8_t rssi = 0;
  uint8_t label = kNoLabel;
  uint8_t signature = 0;  // reserved for TB20
};
static_assert(std::is_trivially_copyable_v<ObservationSample>);
static_assert(sizeof(ObservationSample) <= 36);

// Every sample of one window that shares a key. The key is the transmitter, the
// BSSID, the frame class, the retry, FCS and malformed flags, and for
// deauthentication and disassociation (management subtypes 12 and 10) the
// receiver too. Eligibility is therefore the same for the whole record.
struct ObservationRecord {
  uint32_t count = 0;
  uint32_t first = 0;  // ordinals among the window's folded samples, from 0
  uint32_t last = 0;
  uint32_t airtime_us = 0;  // saturating
  MacAddress transmitter{};
  MacAddress receiver{};  // all zero unless it is part of the key
  MacAddress bssid{};
  uint8_t frame_class = 0;
  uint8_t flags = 0;  // the key flags, plus presence flags of the first sample
  int8_t last_rssi = 0;
  int8_t max_rssi = 0;
  uint8_t label = kNoLabel;  // the first label seen for the key
  uint8_t signature = 0;
};
static_assert(std::is_trivially_copyable_v<ObservationRecord>);
static_assert(sizeof(ObservationRecord) <= 40);

// kReport has no source today: a window's report reaches Finalize by a direct
// call on the radio task, so no queue can lose it.
enum class LossKind : uint8_t { kRing, kHciPacket, kLate, kReport };

struct WindowTotals {
  uint32_t samples = 0;      // folded, in a record or not
  uint32_t unrecorded = 0;   // of those, past the record capacity: totals only
  uint32_t by_type[4] = {};  // WiFi frame type; BLE uses [0]. Includes count_only
  uint32_t count_only = 0;   // short control frames without a transmitter; no sequence
  uint32_t malformed = 0;
  uint32_t unknown_airtime = 0;  // frames excluded from airtime, count_only included
  uint64_t airtime_us = 0;
  uint32_t lost = 0;       // known lost samples
  bool uncertain = false;  // something was lost and its size is not known
};

class RecordConsumer {
 public:
  virtual ~RecordConsumer() = default;
  // In first-seen order. Sequences are per boot, start at 1 and never repeat.
  virtual void OnRecord(const ObservationRecord& record, uint64_t first_sequence,
                        uint64_t last_sequence) = 0;
  // After the window's records. `quiet_ok` is false whenever anything was lost,
  // unrecorded or uncertain: such a window never counts as quiet.
  virtual void OnWindow(const WindowReport& report, const WindowTotals& totals, bool quiet_ok) = 0;
  // A configuration took effect: after the last window of the old generation and
  // before anything of the new one. The first one comes before the first window.
  virtual void OnConfiguration(uint32_t generation) = 0;
  // The radio failed. The window it failed in is discarded, and this comes
  // before any later record. Repeated while the fault repeats.
  virtual void OnFault(Radio radio) = 0;
};

// Owned and called by the radio task only. Fixed storage, no allocation.
class WindowAccumulator {
 public:
  static constexpr size_t kRecords = 128;

  // Mixed into the key lookup, so a sender cannot choose addresses that collide.
  // Call once with a random value before the first window.
  void SeedIndex(uint32_t seed) { seed_ = seed; }
  void Begin(Radio radio, uint32_t window_id, uint32_t config_generation);
  void Add(const ObservationSample& sample);
  // Short control frames (ACK, CTS) the callback only counted. `unknown_airtime`
  // of them have no estimate and are not in `airtime_us`.
  void AddCountOnly(uint8_t frame_type, uint32_t count, uint32_t airtime_us,
                    uint32_t unknown_airtime);
  // `lost` is 0 when the size of the loss is not known. Drops already in the
  // window's report (`dropped_events`) are added by Finalize: do not mark them.
  void MarkLoss(LossKind kind, uint32_t lost);
  // Replays the window if it is eligible (matching ID and generation, completed,
  // observed at least half its plan), then clears it. Returns whether it was
  // eligible. An ineligible window reaches the consumer not at all and uses no
  // sequence numbers.
  bool Finalize(const WindowReport& report, RecordConsumer& consumer);
  void Discard();

  const WindowTotals& totals() const { return totals_; }
  size_t record_count() const { return size_; }
  uint64_t next_sequence() const { return next_sequence_; }

 private:
  static constexpr size_t kIndexSlots = 256;
  std::array<ObservationRecord, kRecords> records_{};
  std::array<uint8_t, kIndexSlots> index_{};  // record number + 1; 0 is free
  size_t size_ = 0;
  WindowTotals totals_{};
  Radio radio_ = Radio::kWifi;
  uint32_t window_id_ = 0;
  uint32_t generation_ = 0;
  bool open_ = false;
  uint64_t next_sequence_ = 1;
  uint32_t seed_ = 0;
};

// --- Extraction, called in the receive callbacks. Bounded, no allocation. ---

// A label found while parsing; points into the caller's packet.
struct LabelView {
  const uint8_t* data = nullptr;
  uint8_t length = 0;
  bool hidden = false;  // WiFi: an empty or all-zero SSID
};

enum class ParseResult : uint8_t {
  kSample,     // `sample` is complete: append it
  kCountOnly,  // ACK or CTS: count it by type, no sample
  kRejected,   // truncated or malformed: count it as malformed
};

// `frame` starts at the frame control field and holds `captured` readable
// bytes; `on_air` is the FCS-inclusive length. Fills everything except
// offset_us, rssi, airtime_us, kSampleRssi, kSampleAirtime, label and signature.
ParseResult ParseWifiFrame(const uint8_t* frame, size_t captured, size_t on_air, bool fcs_valid,
                           ObservationSample& sample, LabelView& ssid);

// Decoded fields of one legacy advertisement; a compact form of TB11's event.
struct AdvertisementFields {
  uint16_t company = 0;
  uint16_t uuid16 = 0;  // the first 16-bit UUID, list or service data
  uint8_t uuid_count = 0;
  bool has_company = false;
  bool has_uuid16 = false;
  bool malformed = false;
  enum class Format : uint8_t {
    kNone,
    kIBeacon,
    kEddystone,
    kFindMyPattern
  } format = Format::kNone;
  LabelView name;
};
AdvertisementFields ParseAdvertisement(const uint8_t* data, size_t length);

}  // namespace firmware::domain
