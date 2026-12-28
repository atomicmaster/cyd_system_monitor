// SPDX-License-Identifier: Apache-2.0
#include "firmware/domain/wifi_observation.hpp"

#include <algorithm>
#include <cstring>

namespace firmware::domain {
namespace {

enum EntryFlag : uint8_t {
  kUsed = 1u << 0,
  kHasRssi = 1u << 1,
  kNameHidden = 1u << 2,  // BSS
  kNamePresent = 1u << 3,
  kHasBssid = 1u << 4,  // transmitter
};

constexpr uint8_t kProbeResponse = 0x05, kBeacon = 0x08;  // type << 4 | subtype
constexpr uint32_t kUnitMs = 100;
constexpr uint32_t kExpiryUnits = WifiTable::kExpiryMs / kUnitMs;

uint32_t Saturate(uint32_t value, uint64_t add) {
  return add > UINT32_MAX - value ? UINT32_MAX : static_cast<uint32_t>(value + add);
}

uint32_t Units(uint64_t ms) { return static_cast<uint32_t>(ms / kUnitMs); }

uint32_t Age(uint32_t now, uint32_t seen) { return now > seen ? now - seen : 0; }

template <typename Entry>
bool Live(const Entry& entry, uint32_t now) {
  return entry.flags != 0 && Age(now, entry.seen) < kExpiryUnits;
}

template <typename Entry, size_t N>
auto* Lookup(std::array<Entry, N>& table, const MacAddress& address, uint32_t now) {
  for (auto& entry : table) {
    if (SameAddress(entry.address, address) && Live(entry, now)) return &entry;
  }
  return static_cast<Entry*>(nullptr);
}

}  // namespace

// The live entry for `address`, or an emptied one for it: a free or expired
// entry, else the least recently seen, the lowest address among equals.
template <typename Entry, size_t N>
Entry& WifiTable::Claim(std::array<Entry, N>& table, const MacAddress& address) {
  const uint32_t now = pending_.completed;
  if (Entry* found = Lookup(table, address, now)) return *found;
  Entry* victim = nullptr;
  for (Entry& entry : table) {
    if (!Live(entry, now)) {
      victim = &entry;
      break;
    }
    if (victim == nullptr || entry.seen < victim->seen ||
        (entry.seen == victim->seen && entry.address < victim->address)) {
      victim = &entry;
    }
  }
  if (Live(*victim, now)) evicted_ = Saturate(evicted_, 1);
  *victim = Entry{};
  victim->address = address;
  victim->flags = kUsed;
  return *victim;
}

void WifiTable::Sight(Sighting& entry, const ObservationRecord& record) const {
  entry.seen = pending_.completed;
  entry.channel = pending_channel_;
  entry.frames = Saturate(entry.frames, record.count);
  if (record.flags & kSampleRssi) {
    entry.rssi = record.last_rssi;
    entry.flags |= kHasRssi;
  }
}

void WifiTable::BeginWindow(const WindowReport& report) {
  pending_ = RateWindow{};
  pending_.completed = Units(report.completed_ms);
  pending_.observed_ms = static_cast<uint16_t>(std::min(report.observed_ms, kMaxWindowMs));
  pending_.planned_ms = static_cast<uint16_t>(std::min(report.window.planned_ms, kMaxWindowMs));
  pending_channel_ = report.window.channel;
  open_ = true;
}

void WifiTable::AddRecord(const ObservationRecord& record, const LabelView& label) {
  if (!open_ || !(record.flags & kSampleFcsValid)) return;
  const bool has_transmitter = (record.flags & kSampleTransmitter) != 0;
  const bool has_bssid = (record.flags & kSampleBssid) != 0;
  const bool describes_bss =
      has_bssid && !(record.flags & kSampleMalformed) &&
      (record.frame_class == kBeacon || record.frame_class == kProbeResponse);

  if (describes_bss) {
    Bss& bss = Claim(bss_, record.bssid);
    Sight(bss, record);
    // The entry it had as a transmitter becomes part of this one.
    if (Transmitter* twin = Lookup(transmitters_, record.bssid, pending_.completed)) {
      bss.frames = Saturate(bss.frames, twin->frames);
      *twin = Transmitter{};
    }
    // A hidden beacon never erases a name; a name replaces hidden or another name.
    if (label.hidden) {
      if (!(bss.flags & kNamePresent)) bss.flags |= kNameHidden;
    } else if (label.data != nullptr && label.length != 0) {
      bss.label_size = static_cast<uint8_t>(std::min<size_t>(label.length, kMaxLabelBytes));
      std::memcpy(bss.label.data(), label.data, bss.label_size);
      bss.flags = static_cast<uint8_t>((bss.flags & ~kNameHidden) | kNamePresent);
    }
    if (record.transmitter == record.bssid) return;
  }
  if (!has_transmitter) return;

  if (Bss* bss = Lookup(bss_, record.transmitter, pending_.completed)) {
    Sight(*bss, record);
    return;
  }
  Transmitter& transmitter = Claim(transmitters_, record.transmitter);
  Sight(transmitter, record);
  // The wildcard of a probe request and other group addresses are no BSS.
  if (has_bssid && !(record.bssid[0] & 0x01)) {
    transmitter.bssid = record.bssid;
    transmitter.flags |= kHasBssid;
  }
}

void WifiTable::EndWindow(const WindowTotals& totals, bool quiet_ok) {
  if (!open_) return;
  open_ = false;
  channel_ = pending_channel_;
  dropped_ = Saturate(dropped_, totals.lost);
  malformed_ = Saturate(malformed_, totals.malformed);
  RateWindow& window = rates_[next_rate_];
  window = pending_;
  window.management = totals.by_type[0];
  window.control = totals.by_type[1];
  window.data = totals.by_type[2];
  window.unknown_airtime = totals.unknown_airtime;
  window.airtime_us = static_cast<uint32_t>(std::min<uint64_t>(totals.airtime_us, UINT32_MAX));
  window.lower_bound = !quiet_ok;
  next_rate_ = static_cast<uint8_t>((next_rate_ + 1) % kRateWindows);
}

void WifiTable::Reset() {
  bss_.fill(Bss{});
  transmitters_.fill(Transmitter{});
  rates_.fill(RateWindow{});
  pending_ = RateWindow{};
  pending_channel_ = channel_ = next_rate_ = 0;
  dropped_ = malformed_ = evicted_ = 0;
  open_ = false;
}

WifiRow WifiTable::MakeRow(const Bss& entry, uint32_t now) const {
  WifiRow row;
  row.key = {WifiRowKind::kBss, entry.address};
  row.channel = entry.channel;
  row.rssi_valid = (entry.flags & kHasRssi) != 0;
  row.rssi_dbm = entry.rssi;
  if (entry.flags & kNamePresent) {
    row.label_state = LabelState::kPresent;
    row.label_size = entry.label_size;
    row.label = entry.label;
  } else if (entry.flags & kNameHidden) {
    row.label_state = LabelState::kHidden;
  }
  row.age_s = static_cast<uint16_t>(Age(now, entry.seen) / (1000 / kUnitMs));
  row.frames = entry.frames;
  return row;
}

WifiRow WifiTable::MakeRow(const Transmitter& entry, uint32_t now) const {
  WifiRow row;
  row.key = {WifiRowKind::kTransmitter, entry.address};
  row.channel = entry.channel;
  row.rssi_valid = (entry.flags & kHasRssi) != 0;
  row.rssi_dbm = entry.rssi;
  row.has_bssid = (entry.flags & kHasBssid) != 0;
  row.bssid = entry.bssid;
  row.age_s = static_cast<uint16_t>(Age(now, entry.seen) / (1000 / kUnitMs));
  row.frames = entry.frames;
  return row;
}

// Appends one table's part of the page. The only working storage is one byte per
// entry, sorted by insertion.
template <typename Entry, size_t N>
void WifiTable::AddRows(const std::array<Entry, N>& table, uint32_t now, WifiSnapshot& out) const {
  static_assert(N <= 256);
  const auto before = [](const Entry& a, const Entry& b) {
    const bool a_valid = (a.flags & kHasRssi) != 0;
    const bool b_valid = (b.flags & kHasRssi) != 0;
    if (a_valid != b_valid) return a_valid;
    if (a_valid && a.rssi != b.rssi) return a.rssi > b.rssi;
    return a.address < b.address;
  };
  std::array<uint8_t, N> order;
  size_t count = 0;
  for (size_t i = 0; i < N; ++i) {
    if (!Live(table[i], now)) continue;
    size_t at = count++;
    for (; at > 0 && before(table[i], table[order[at - 1]]); --at) order[at] = order[at - 1];
    order[at] = static_cast<uint8_t>(i);
  }
  // total_rows counts the rows of the tables before this one.
  for (size_t i = 0; i < count; ++i) {
    const size_t row = out.total_rows + i;
    if (row >= out.first_row && out.row_count < kRadioPageRows) {
      out.rows[out.row_count++] = MakeRow(table[order[i]], now);
    }
  }
  out.total_rows = static_cast<uint16_t>(out.total_rows + count);
}

void WifiTable::AddRates(uint64_t now_ms, WifiSnapshot& out) const {
  uint64_t observed = 0, management = 0, control = 0, data = 0, airtime = 0;
  for (const RateWindow& window : rates_) {
    const uint64_t completed = uint64_t{window.completed} * kUnitMs;
    const uint64_t age = now_ms > completed ? now_ms - completed : 0;
    if (window.observed_ms == 0 ||
        age > std::max<uint64_t>(kRateMaxAgeMs, 3u * uint64_t{window.planned_ms})) {
      continue;
    }
    observed += window.observed_ms;
    management += window.management;
    control += window.control;
    data += window.data;
    airtime += window.airtime_us;
    out.airtime_unknown = Saturate(out.airtime_unknown, window.unknown_airtime);
    out.summary.lower_bound = out.summary.lower_bound || window.lower_bound;
  }
  if (observed == 0) return;
  const auto per_second_x10 = [observed](uint64_t frames) {
    return static_cast<uint32_t>(std::min<uint64_t>(frames * 10'000 / observed, UINT32_MAX));
  };
  out.summary.rates_valid = true;
  out.management_x10 = per_second_x10(management);
  out.control_x10 = per_second_x10(control);
  out.data_x10 = per_second_x10(data);
  // Microseconds over milliseconds is already per thousand.
  out.airtime_permille = static_cast<uint16_t>(std::min<uint64_t>(airtime / observed, UINT16_MAX));
}

WifiSnapshot WifiTable::Snapshot(const WifiQuery& query, uint64_t now_ms,
                                 const RadioCoverageView& coverage) const {
  const uint32_t now = Units(now_ms);
  WifiSnapshot out;
  out.summary.state = coverage.state;
  out.summary.dropped = dropped_;
  out.summary.malformed = malformed_;
  out.summary.evicted = evicted_;
  out.channel = channel_;
  AddRates(now_ms, out);

  const auto live = [now](const auto& entry) { return Live(entry, now); };
  out.bss_count = static_cast<uint16_t>(std::count_if(bss_.begin(), bss_.end(), live));
  out.transmitter_count =
      static_cast<uint16_t>(std::count_if(transmitters_.begin(), transmitters_.end(), live));
  const size_t total = size_t{out.bss_count} + out.transmitter_count;
  const size_t last_page = total > kRadioPageRows ? total - kRadioPageRows : 0;
  out.first_row = static_cast<uint16_t>(std::min<size_t>(query.first_row, last_page));
  AddRows(bss_, now, out);
  AddRows(transmitters_, now, out);

  if (query.selected) {
    const auto select = [&](const auto& table) {
      for (const auto& entry : table) {
        if (entry.address == query.selected->address && Live(entry, now)) {
          out.selected = MakeRow(entry, now);
        }
      }
    };
    if (query.selected->kind == WifiRowKind::kBss) {
      select(bss_);
    } else {
      select(transmitters_);
    }
  }
  return out;
}

}  // namespace firmware::domain
