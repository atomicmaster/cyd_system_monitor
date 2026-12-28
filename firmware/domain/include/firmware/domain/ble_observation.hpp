// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>

#include "firmware/domain/eviction_cursor.hpp"
#include "firmware/domain/hci/hci.hpp"
#include "firmware/domain/observation_record.hpp"
#include "firmware/domain/radio_view.hpp"

namespace firmware::domain {

// BLE observation (TB11): decoding one legacy advertisement, carrying the
// decoded fields across the radio handoff, and the transmitter table behind
// BleSnapshot. No raw advertising data and no advertised name is kept.

// The most one legacy advertisement decodes to. UUID bytes are most significant
// first.
struct AdvertisementFields {
  bool malformed = false;  // nothing else is filled then
  bool has_flags = false;
  bool has_company = false;
  bool uuids_incomplete = false;  // more than the four kept
  uint8_t flags = 0;
  uint16_t company = 0;
  uint8_t uuid_count = 0;
  std::array<BleDetail::Uuid, 4> uuids{};
  BleFormat format = BleFormat::kNone;
  uint8_t eddystone_frame = 0;  // Eddystone formats
  uint8_t find_my_length = 0;   // kFindMyPattern: the declared subtype length
  std::array<uint8_t, 16> beacon_uuid{};
  uint16_t beacon_major = 0;
  uint16_t beacon_minor = 0;
  int8_t beacon_power_dbm = 0;
};

// Bounded pass over at most 31 bytes; a zero length ends the list.
AdvertisementFields ParseAdvertisement(const uint8_t* data, size_t length);

// A packed entry never exceeds this: every byte of it but three stands for at
// least one byte of the at most 31 received, and any structure that contributes
// has two bytes of its own. The largest that can be received is 28.
inline constexpr size_t kMaxPackedBleBytes = 32;

// Writes the fields as one label entry and returns its size; 0 when there is
// nothing to keep (or `out` is too small).
uint8_t PackAdvertisement(const AdvertisementFields& fields, std::span<uint8_t> out);
// False, leaving `out` unspecified, for anything PackAdvertisement cannot write.
bool UnpackAdvertisement(std::span<const uint8_t> packed, AdvertisementFields& out);

// One HCI legacy report as the radio handoff takes it.
struct BleReport {
  ObservationSample sample;  // offset_us and label are the gate's to fill
  std::array<uint8_t, kMaxPackedBleBytes> packed{};
  uint8_t packed_size = 0;
  LabelView label() const { return {packed.data(), packed_size, false}; }
};

// Empty for what is not counted: scan responses and unknown PDU types.
std::optional<BleReport> ExtractBleReport(const hci::Report& report);

// `address` is in HCI order (least significant byte first). Only a random
// address has a subtype.
BleAddressKind BleAddressKindOf(uint8_t address_type, const MacAddress& address);
// Whether a sighting of this kind of address can count towards address churn.
bool CountsForChurn(BleAddressKind kind);

// Owned by the radio task; the caller's mutex guards it against Snapshot.
// Fixed storage, no allocation.
class BleTable {
 public:
  static constexpr size_t kEntries = 64;
  static constexpr size_t kDetailPoolBytes = 1536;
  static constexpr size_t kRateWindows = 22;
  static constexpr uint32_t kExpiryMs = 5 * 60 * 1000;
  // Older windows no longer say what the rate is.
  static constexpr uint32_t kRateHorizonMs = 30 * 1000;

  void BeginWindow(const WindowReport& report);  // before a window's records
  // `packed` is the resolved record.label: your packed fields, or no data.
  // Its bytes are valid during the call only.
  void AddRecord(const ObservationRecord& record, const LabelView& packed);
  void EndWindow(const WindowTotals& totals, bool quiet_ok);
  void Reset();  // configuration changed: everything goes
  // `now_ms` is on the clock of WindowReport::completed_ms.
  BleSnapshot Snapshot(const BleQuery& query, uint64_t now_ms,
                       const RadioCoverageView& coverage) const;

  // Times a transmitter's decoded detail was lost to a full pool.
  uint32_t details_dropped() const { return details_dropped_; }

 private:
  struct Entry {
    uint32_t seen_ms = 0;  // low bits of the window's time, relative to latest_ms_
    uint32_t reports = 0;
    MacAddress address{};  // most significant byte first
    uint16_t company = 0;
    uint16_t detail_at = 0;  // in pool_, when detail_size is not 0
    uint8_t detail_size = 0;
    int8_t rssi = 0;
    uint8_t bits = 0;
    uint8_t flags = 0;
    BleFormat format = BleFormat::kNone;
  };
  struct RateWindow {
    uint32_t end_ms = 0;
    uint32_t advertisements = 0;
    uint16_t observed_ms = 0;
    bool lower_bound = false;
  };

  uint64_t SeenAt(uint32_t low_ms) const;
  BleKey KeyOf(const Entry& entry) const;
  // Moves the time base to `now_ms` and drops what expired by then.
  void Advance(uint64_t now_ms);
  void Remove(size_t index);
  void FreeDetail(Entry& entry);
  void StoreDetail(Entry& entry, const LabelView& packed);
  void LoseDetail(Entry& entry);
  // The least recently seen of the entries `filter` accepts, the first in table
  // order among equals; kEntries when there is none.
  template <typename Filter>
  size_t Oldest(Filter filter) const;

  std::array<Entry, kEntries> entries_{};  // the first size_ are in use
  std::array<uint8_t, kDetailPoolBytes> pool_{};
  std::array<RateWindow, kRateWindows> rates_{};
  EvictionCursor eviction_;
  uint64_t latest_ms_ = 0;
  uint64_t window_ms_ = 0;  // of the window between BeginWindow and EndWindow
  uint32_t dropped_ = 0;
  uint32_t malformed_ = 0;
  uint32_t evicted_ = 0;
  uint32_t details_dropped_ = 0;
  uint16_t window_observed_ms_ = 0;
  uint16_t pool_used_ = 0;
  uint8_t size_ = 0;
  uint8_t rate_next_ = 0;
  uint8_t rate_count_ = 0;
  bool in_window_ = false;
};
static_assert(sizeof(BleTable) <= 4416);

}  // namespace firmware::domain
