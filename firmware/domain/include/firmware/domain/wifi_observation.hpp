// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>

#include "firmware/domain/coverage.hpp"
#include "firmware/domain/eviction_cursor.hpp"
#include "firmware/domain/observation_record.hpp"
#include "firmware/domain/radio_view.hpp"

namespace firmware::domain {

// The WiFi half of the radio tables (TB10): the replayed records of eligible
// windows become bounded BSS and transmitter tables plus rates. Fixed storage,
// no allocation; the caller serialises access.
//
// A BSS is listed once. Frames sent from a listed BSS's address count on its row
// and keep it alive, and that address has no transmitter row; an entry it had
// from before its first beacon is merged into the BSS.
class WifiTable {
 public:
  static constexpr size_t kBssCapacity = 64;
  static constexpr size_t kTransmitterCapacity = 64;
  // Eligible windows behind the rates: two passes over an 11-channel plan.
  static constexpr size_t kRateWindows = 22;
  static constexpr uint32_t kExpiryMs = 5 * 60 * 1000;
  // A window stops counting towards the rates after the longer of this and
  // three of its own planned lengths.
  static constexpr uint32_t kRateMaxAgeMs = 15'000;

  // Before a window's records; stores its channel, observed and completion time.
  void BeginWindow(const WindowReport& report);
  // `label` is the resolved record.label: hidden, absent (no data) or bytes that
  // are valid during the call only.
  void AddRecord(const ObservationRecord& record, const LabelView& label);
  void EndWindow(const WindowTotals& totals, bool quiet_ok);
  void Reset();  // configuration changed: everything goes
  // Sorts one index byte per entry: under 1 KiB of stack beyond the result.
  WifiSnapshot Snapshot(const WifiQuery& query, uint64_t now_ms,
                        const RadioCoverageView& coverage) const;

 private:
  // Times are in units of 100 ms, which do not wrap for 13 years.
  struct Sighting {
    uint32_t seen = 0;
    uint32_t frames = 0;
    MacAddress address{};
    int8_t rssi = 0;
    uint8_t flags = 0;  // EntryFlag; 0 is a free entry
    uint8_t channel = 0;
  };
  struct Bss : Sighting {
    uint8_t label_size = 0;
    std::array<uint8_t, kMaxLabelBytes> label{};
  };
  struct Transmitter : Sighting {
    MacAddress bssid{};
  };
  struct RateWindow {
    uint32_t completed = 0;
    uint16_t observed_ms = 0;
    uint16_t planned_ms = 0;
    uint32_t management = 0;
    uint32_t control = 0;
    uint32_t data = 0;
    uint32_t unknown_airtime = 0;
    uint32_t airtime_us = 0;
    bool lower_bound = false;
  };

  template <typename Entry, size_t N>
  Entry& Claim(std::array<Entry, N>& table, EvictionCursor& eviction, const MacAddress& address);
  void Sight(Sighting& entry, const ObservationRecord& record) const;
  WifiRow MakeRow(const Bss& entry, uint32_t now) const;
  WifiRow MakeRow(const Transmitter& entry, uint32_t now) const;
  template <typename Entry, size_t N>
  void AddRows(const std::array<Entry, N>& table, uint32_t now, WifiSnapshot& out) const;
  void AddRates(uint64_t now_ms, WifiSnapshot& out) const;

  std::array<Bss, kBssCapacity> bss_{};
  std::array<Transmitter, kTransmitterCapacity> transmitters_{};
  EvictionCursor bss_eviction_;
  EvictionCursor transmitter_eviction_;
  std::array<RateWindow, kRateWindows> rates_{};
  RateWindow pending_{};
  uint8_t pending_channel_ = 0;
  bool open_ = false;
  uint8_t channel_ = 0;
  uint8_t next_rate_ = 0;
  uint32_t dropped_ = 0;
  uint32_t malformed_ = 0;
  uint32_t evicted_ = 0;
};

static_assert(sizeof(WifiTable) <= 6144);

}  // namespace firmware::domain
