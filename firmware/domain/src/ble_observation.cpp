// SPDX-License-Identifier: Apache-2.0
#include "firmware/domain/ble_observation.hpp"

#include <algorithm>
#include <cstring>

namespace firmware::domain {
namespace {

// --- Parsing ---

constexpr size_t kLegacyDataBytes = 31;

constexpr uint8_t kFlagsType = 0x01;
constexpr uint8_t kUuid16Partial = 0x02, kUuid16Complete = 0x03;
constexpr uint8_t kUuid32Partial = 0x04, kUuid32Complete = 0x05;
constexpr uint8_t kUuid128Partial = 0x06, kUuid128Complete = 0x07;
constexpr uint8_t kServiceData16 = 0x16, kServiceData32 = 0x20, kServiceData128 = 0x21;
constexpr uint8_t kManufacturerData = 0xff;

constexpr uint16_t kApple = 0x004c, kEddystoneUuid = 0xfeaa;
constexpr uint8_t kEddystoneUidFrame = 0x00, kEddystoneUrlFrame = 0x10, kEddystoneTlmFrame = 0x20;
// Lengths are of the AD value: everything after the type byte.
constexpr size_t kEddystoneLeast = 3, kEddystoneUidLeast = 20, kEddystoneUrlLeast = 4,
                 kEddystoneTlmLeast = 16;
constexpr size_t kIBeaconLeast = 25, kFindMyLeast = 4;
constexpr uint8_t kMaxFindMyLength = kLegacyDataBytes - 2 - kFindMyLeast;

uint16_t Le16(const uint8_t* at) { return static_cast<uint16_t>(at[0] | at[1] << 8); }
uint16_t Be16(const uint8_t* at) { return static_cast<uint16_t>(at[0] << 8 | at[1]); }

void KeepUuid(const uint8_t* wire, uint8_t size, AdvertisementFields& out) {
  if (out.uuid_count == out.uuids.size()) {
    out.uuids_incomplete = true;
    return;
  }
  BleDetail::Uuid& uuid = out.uuids[out.uuid_count++];
  uuid.size = size;
  std::reverse_copy(wire, wire + size, uuid.bytes.begin());
}

bool KeepUuidList(const uint8_t* value, size_t length, uint8_t size, AdvertisementFields& out) {
  if (length % size != 0) return false;
  for (size_t at = 0; at < length; at += size) KeepUuid(value + at, size, out);
  return true;
}

void DecodeEddystone(const uint8_t* value, size_t length, AdvertisementFields& out) {
  const uint8_t frame = value[2];
  out.eddystone_frame = frame;
  if (frame == kEddystoneUidFrame && length >= kEddystoneUidLeast) {
    out.format = BleFormat::kEddystoneUid;
  } else if (frame == kEddystoneUrlFrame && length >= kEddystoneUrlLeast) {
    out.format = BleFormat::kEddystoneUrl;
  } else if (frame == kEddystoneTlmFrame && length >= kEddystoneTlmLeast) {
    out.format = BleFormat::kEddystoneTlm;
  } else {
    out.format = BleFormat::kEddystoneIncomplete;
  }
}

void DecodeApple(const uint8_t* value, size_t length, AdvertisementFields& out) {
  if (length >= kIBeaconLeast && value[2] == 0x02 && value[3] == 0x15) {
    out.format = BleFormat::kIBeacon;
    std::memcpy(out.beacon_uuid.data(), value + 4, out.beacon_uuid.size());
    out.beacon_major = Be16(value + 20);
    out.beacon_minor = Be16(value + 22);
    out.beacon_power_dbm = static_cast<int8_t>(value[24]);
  } else if (length >= kFindMyLeast && value[2] == 0x12 && value[3] <= length - kFindMyLeast) {
    out.format = BleFormat::kFindMyPattern;
    out.find_my_length = value[3];
  }
}

// One AD structure's value. False when its length does not suit its type.
// The first recognized format wins, in wire order.
bool DecodeStructure(uint8_t type, const uint8_t* value, size_t length, AdvertisementFields& out) {
  switch (type) {
    case kFlagsType:
      if (length != 0 && !out.has_flags) {
        out.flags = value[0];
        out.has_flags = true;
      }
      return true;
    case kUuid16Partial:
    case kUuid16Complete:
      return KeepUuidList(value, length, 2, out);
    case kUuid32Partial:
    case kUuid32Complete:
      return KeepUuidList(value, length, 4, out);
    case kUuid128Partial:
    case kUuid128Complete:
      return KeepUuidList(value, length, 16, out);
    case kServiceData16:
      if (length < 2) return false;
      KeepUuid(value, 2, out);
      if (out.format == BleFormat::kNone && length >= kEddystoneLeast &&
          Le16(value) == kEddystoneUuid) {
        DecodeEddystone(value, length, out);
      }
      return true;
    case kServiceData32:
      if (length < 4) return false;
      KeepUuid(value, 4, out);
      return true;
    case kServiceData128:
      if (length < 16) return false;
      KeepUuid(value, 16, out);
      return true;
    case kManufacturerData: {
      if (length < 2) return false;
      const uint16_t company = Le16(value);
      if (!out.has_company) {
        out.company = company;
        out.has_company = true;
      }
      if (out.format == BleFormat::kNone && company == kApple) DecodeApple(value, length, out);
      return true;
    }
    default:
      return true;
  }
}

// --- Packing ---
//
// Byte 0: the bits below and the UUID count. Byte 1: the format. Then, each
// only when present: flags; company (little-endian); one byte of 2-bit UUID
// width codes; the UUIDs; the format's fields.

constexpr uint8_t kPackedFlags = 1u << 0;
constexpr uint8_t kPackedCompany = 1u << 1;
constexpr uint8_t kPackedIncomplete = 1u << 2;
constexpr uint8_t kPackedCountShift = 3;
constexpr uint8_t kPackedCountMask = 7u << kPackedCountShift;
constexpr size_t kPackedHeader = 2;
constexpr size_t kPackedBeacon = 16 + 2 + 2 + 1;
constexpr std::array<uint8_t, 3> kUuidSizes{2, 4, 16};

size_t FormatBytes(BleFormat format) {
  switch (format) {
    case BleFormat::kNone:
      return 0;
    case BleFormat::kIBeacon:
      return kPackedBeacon;
    default:
      return 1;  // Eddystone frame type or Find My length
  }
}

bool IsEddystone(BleFormat format) {
  return format >= BleFormat::kEddystoneUid && format <= BleFormat::kEddystoneIncomplete;
}

// --- Table ---

constexpr uint8_t kEntryRandom = 1u << 0;
constexpr uint8_t kEntryRssi = 1u << 1;
constexpr uint8_t kEntryCompany = 1u << 2;
constexpr uint8_t kEntryFlags = 1u << 3;
constexpr uint8_t kEntryUuids = 1u << 4;
constexpr uint8_t kEntryTypeShift = 5;
constexpr uint8_t kEntryTypeMask = 3u << kEntryTypeShift;

uint32_t Saturate(uint32_t value, uint32_t add) {
  return add > UINT32_MAX - value ? UINT32_MAX : value + add;
}

}  // namespace

AdvertisementFields ParseAdvertisement(const uint8_t* data, size_t length) {
  AdvertisementFields out;
  bool valid = length <= kLegacyDataBytes;
  for (size_t at = 0; valid && at < length;) {
    const size_t size = data[at];  // the type byte and the value
    if (size == 0) break;
    valid = size <= length - at - 1 && DecodeStructure(data[at + 1], data + at + 2, size - 1, out);
    at += 1 + size;
  }
  if (valid) return out;
  // Nothing from a malformed advertisement is trustworthy enough to show.
  AdvertisementFields rejected;
  rejected.malformed = true;
  return rejected;
}

uint8_t PackAdvertisement(const AdvertisementFields& fields, std::span<uint8_t> out) {
  const size_t count = std::min<size_t>(fields.uuid_count, fields.uuids.size());
  if (fields.malformed || (!fields.has_flags && !fields.has_company && count == 0 &&
                           fields.format == BleFormat::kNone)) {
    return 0;
  }
  size_t size = kPackedHeader + (fields.has_flags ? 1 : 0) + (fields.has_company ? 2 : 0) +
                (count != 0 ? 1 : 0) + FormatBytes(fields.format);
  for (size_t i = 0; i < count; ++i) size += fields.uuids[i].size;
  if (size > out.size() || size > kMaxPackedBleBytes) return 0;

  uint8_t* at = out.data();
  *at++ = static_cast<uint8_t>(
      (fields.has_flags ? kPackedFlags : 0) | (fields.has_company ? kPackedCompany : 0) |
      (fields.uuids_incomplete ? kPackedIncomplete : 0) | count << kPackedCountShift);
  *at++ = static_cast<uint8_t>(fields.format);
  if (fields.has_flags) *at++ = fields.flags;
  if (fields.has_company) {
    *at++ = static_cast<uint8_t>(fields.company);
    *at++ = static_cast<uint8_t>(fields.company >> 8);
  }
  if (count != 0) {
    uint8_t widths = 0;
    for (size_t i = 0; i < count; ++i) {
      const uint8_t uuid_size = fields.uuids[i].size;
      widths |= static_cast<uint8_t>((uuid_size == 2 ? 0u : (uuid_size == 4 ? 1u : 2u)) << (2 * i));
    }
    *at++ = widths;
    for (size_t i = 0; i < count; ++i) {
      std::memcpy(at, fields.uuids[i].bytes.data(), fields.uuids[i].size);
      at += fields.uuids[i].size;
    }
  }
  if (fields.format == BleFormat::kIBeacon) {
    std::memcpy(at, fields.beacon_uuid.data(), fields.beacon_uuid.size());
    at += fields.beacon_uuid.size();
    *at++ = static_cast<uint8_t>(fields.beacon_major >> 8);
    *at++ = static_cast<uint8_t>(fields.beacon_major);
    *at++ = static_cast<uint8_t>(fields.beacon_minor >> 8);
    *at++ = static_cast<uint8_t>(fields.beacon_minor);
    *at++ = static_cast<uint8_t>(fields.beacon_power_dbm);
  } else if (fields.format == BleFormat::kFindMyPattern) {
    *at++ = fields.find_my_length;
  } else if (IsEddystone(fields.format)) {
    *at++ = fields.eddystone_frame;
  }
  return static_cast<uint8_t>(size);
}

bool UnpackAdvertisement(std::span<const uint8_t> packed, AdvertisementFields& out) {
  out = AdvertisementFields{};
  if (packed.size() < kPackedHeader || packed.size() > kMaxPackedBleBytes) return false;
  const uint8_t bits = packed[0];
  if ((bits & ~(kPackedFlags | kPackedCompany | kPackedIncomplete | kPackedCountMask)) != 0) {
    return false;
  }
  const size_t count = (bits & kPackedCountMask) >> kPackedCountShift;
  if (count > out.uuids.size() || packed[1] > static_cast<uint8_t>(BleFormat::kFindMyPattern)) {
    return false;
  }
  out.format = static_cast<BleFormat>(packed[1]);
  out.has_flags = (bits & kPackedFlags) != 0;
  out.has_company = (bits & kPackedCompany) != 0;
  out.uuids_incomplete = (bits & kPackedIncomplete) != 0;
  if (out.uuids_incomplete && count != out.uuids.size()) return false;
  if (!out.has_flags && !out.has_company && count == 0 && out.format == BleFormat::kNone) {
    return false;
  }
  const bool apple = out.format == BleFormat::kIBeacon || out.format == BleFormat::kFindMyPattern;
  if (apple && !out.has_company) return false;

  size_t at = kPackedHeader;
  const auto has = [&](size_t bytes) { return packed.size() - at >= bytes; };
  if (out.has_flags) {
    if (!has(1)) return false;
    out.flags = packed[at++];
  }
  if (out.has_company) {
    if (!has(2)) return false;
    out.company = Le16(packed.data() + at);
    at += 2;
  }
  if (count != 0) {
    if (!has(1)) return false;
    const uint8_t widths = packed[at++];
    if ((widths >> (2 * count)) != 0) return false;
    out.uuid_count = static_cast<uint8_t>(count);
    for (size_t i = 0; i < count; ++i) {
      const unsigned code = (widths >> (2 * i)) & 3u;
      if (code >= kUuidSizes.size() || !has(kUuidSizes[code])) return false;
      out.uuids[i].size = kUuidSizes[code];
      std::memcpy(out.uuids[i].bytes.data(), packed.data() + at, kUuidSizes[code]);
      at += kUuidSizes[code];
    }
  }
  if (packed.size() - at != FormatBytes(out.format)) return false;
  if (out.format == BleFormat::kIBeacon) {
    std::memcpy(out.beacon_uuid.data(), packed.data() + at, out.beacon_uuid.size());
    at += out.beacon_uuid.size();
    out.beacon_major = Be16(packed.data() + at);
    out.beacon_minor = Be16(packed.data() + at + 2);
    out.beacon_power_dbm = static_cast<int8_t>(packed[at + 4]);
  } else if (out.format == BleFormat::kFindMyPattern) {
    out.find_my_length = packed[at];
    if (out.find_my_length > kMaxFindMyLength) return false;
  } else if (IsEddystone(out.format)) {
    out.eddystone_frame = packed[at];
    if ((out.format == BleFormat::kEddystoneUid && out.eddystone_frame != kEddystoneUidFrame) ||
        (out.format == BleFormat::kEddystoneUrl && out.eddystone_frame != kEddystoneUrlFrame) ||
        (out.format == BleFormat::kEddystoneTlm && out.eddystone_frame != kEddystoneTlmFrame)) {
      return false;
    }
  }
  return true;
}

std::optional<BleReport> ExtractBleReport(const hci::Report& report) {
  // ADV_IND, ADV_DIRECT_IND, ADV_SCAN_IND, ADV_NONCONN_IND; 4 is a scan response.
  constexpr uint8_t kLastAdvertisingType = 3;
  constexpr int8_t kRssiUnavailable = 127;
  if (report.event_type > kLastAdvertisingType) return std::nullopt;

  const AdvertisementFields fields = ParseAdvertisement(report.data, report.data_length);
  BleReport out;
  out.sample.length = report.data_length;
  out.sample.transmitter = report.address;
  // Identity address types (2, 3) read as their public or random counterpart.
  out.sample.frame_class =
      static_cast<uint8_t>((report.address_type & 1u) << 4 | report.event_type);
  out.sample.flags = kSampleTransmitter;
  if (fields.malformed) out.sample.flags |= kSampleMalformed;
  if (report.rssi != kRssiUnavailable) {
    out.sample.rssi = report.rssi;
    out.sample.flags |= kSampleRssi;
  }
  out.packed_size = PackAdvertisement(fields, out.packed);
  return out;
}

BleAddressKind BleAddressKindOf(uint8_t address_type, const MacAddress& address) {
  if ((address_type & 1u) == 0) return BleAddressKind::kPublic;
  switch (address[5] >> 6) {
    case 0:
      return BleAddressKind::kNonResolvable;
    case 1:
      return BleAddressKind::kResolvable;
    case 3:
      return BleAddressKind::kStatic;
    default:
      return BleAddressKind::kReserved;
  }
}

bool CountsForChurn(BleAddressKind kind) {
  return kind == BleAddressKind::kNonResolvable || kind == BleAddressKind::kResolvable ||
         kind == BleAddressKind::kStatic;
}

uint64_t BleTable::SeenAt(uint32_t low_ms) const {
  return latest_ms_ - static_cast<uint32_t>(static_cast<uint32_t>(latest_ms_) - low_ms);
}

BleKey BleTable::KeyOf(const Entry& entry) const {
  MacAddress hci_order;
  std::reverse_copy(entry.address.begin(), entry.address.end(), hci_order.begin());
  return {BleAddressKindOf(entry.bits & kEntryRandom, hci_order), entry.address};
}

template <typename Filter>
size_t BleTable::Oldest(Filter filter) const {
  // Ages against latest_ms_, as in SeenAt, but in 32 bits: this runs for every
  // new address once the table is full.
  const auto latest = static_cast<uint32_t>(latest_ms_);
  size_t best = kEntries;
  uint32_t best_age = 0;
  for (size_t i = 0; i < size_; ++i) {
    const Entry& entry = entries_[i];
    if (!filter(entry)) continue;
    const uint32_t age = latest - entry.seen_ms;
    if (best == kEntries) {
      best = i;
      best_age = age;
      continue;
    }
    const Entry& other = entries_[best];
    if (age > best_age ||
        (age == best_age && (entry.address < other.address ||
                             (entry.address == other.address &&
                              (entry.bits & kEntryRandom) < (other.bits & kEntryRandom))))) {
      best = i;
      best_age = age;
    }
  }
  return best;
}

void BleTable::FreeDetail(Entry& entry) {
  const uint16_t at = entry.detail_at;
  const uint8_t size = entry.detail_size;
  if (size == 0) return;
  entry.detail_size = 0;
  std::memmove(pool_.data() + at, pool_.data() + at + size, pool_used_ - at - size);
  pool_used_ = static_cast<uint16_t>(pool_used_ - size);
  for (size_t i = 0; i < size_; ++i) {
    Entry& other = entries_[i];
    if (other.detail_size != 0 && other.detail_at > at) {
      other.detail_at = static_cast<uint16_t>(other.detail_at - size);
    }
  }
}

void BleTable::Remove(size_t index) {
  FreeDetail(entries_[index]);
  entries_[index] = entries_[--size_];
}

void BleTable::LoseDetail(Entry& entry) {
  FreeDetail(entry);
  // The label would otherwise stand beside all-zero beacon fields.
  if (entry.format == BleFormat::kIBeacon) entry.format = BleFormat::kNone;
  details_dropped_ = Saturate(details_dropped_, 1);
}

// The pool holds only what the entry itself cannot: UUIDs and format fields.
// When it is full, the least recently seen transmitter loses its detail. One
// already seen in this window is never robbed, or a crowd larger than the pool
// would swap details among itself every window.
void BleTable::StoreDetail(Entry& entry, const LabelView& packed) {
  if (entry.detail_size == packed.length &&
      std::memcmp(pool_.data() + entry.detail_at, packed.data, packed.length) == 0) {
    return;
  }
  FreeDetail(entry);
  while (pool_.size() - pool_used_ < packed.length) {
    const size_t victim = Oldest([&](const Entry& other) {
      return other.detail_size != 0 && SeenAt(other.seen_ms) < window_ms_;
    });
    if (victim == kEntries) {
      LoseDetail(entry);
      return;
    }
    LoseDetail(entries_[victim]);
  }
  entry.detail_at = pool_used_;
  entry.detail_size = packed.length;
  std::memcpy(pool_.data() + pool_used_, packed.data, packed.length);
  pool_used_ = static_cast<uint16_t>(pool_used_ + packed.length);
}

void BleTable::Advance(uint64_t now_ms) {
  now_ms = std::max(now_ms, latest_ms_);
  for (size_t i = size_; i-- > 0;) {
    if (now_ms - SeenAt(entries_[i].seen_ms) >= kExpiryMs) Remove(i);
  }
  latest_ms_ = now_ms;
}

void BleTable::BeginWindow(const WindowReport& report) {
  window_ms_ = std::max(report.completed_ms, latest_ms_);
  window_observed_ms_ = static_cast<uint16_t>(std::min<uint32_t>(report.observed_ms, UINT16_MAX));
  in_window_ = true;
}

void BleTable::AddRecord(const ObservationRecord& record, const LabelView& packed) {
  if (!in_window_ || record.count == 0) return;
  // Once per window is enough: nothing can expire until the time base moves.
  if (latest_ms_ != window_ms_) Advance(window_ms_);
  const uint8_t type = record.frame_class & 0x0f;
  // Malformed reports are counted by the window totals only.
  if ((record.flags & kSampleMalformed) != 0 || type > 3) return;

  const uint8_t random = (record.frame_class >> 4) & 1u;
  MacAddress address;
  std::reverse_copy(record.transmitter.begin(), record.transmitter.end(), address.begin());

  Entry* entry = nullptr;
  for (size_t i = 0; i < size_; ++i) {
    if (SameAddress(entries_[i].address, address) && (entries_[i].bits & kEntryRandom) == random) {
      entry = &entries_[i];
      break;
    }
  }
  if (entry == nullptr) {
    if (size_ == kEntries) {
      Remove(Oldest([](const Entry&) { return true; }));
      evicted_ = Saturate(evicted_, 1);
    }
    entry = &entries_[size_++];
    *entry = Entry{};
    entry->address = address;
    entry->bits = random;
  }

  entry->seen_ms = static_cast<uint32_t>(window_ms_);
  entry->reports = Saturate(entry->reports, record.count);
  entry->bits = static_cast<uint8_t>((entry->bits & ~kEntryTypeMask) | type << kEntryTypeShift);
  if ((record.flags & kSampleRssi) != 0) {
    entry->rssi = record.last_rssi;
    entry->bits |= kEntryRssi;
  }

  // An advertisement that decoded to nothing leaves what is known in place.
  AdvertisementFields fields;
  if (packed.data == nullptr || !UnpackAdvertisement({packed.data, packed.length}, fields)) return;
  entry->bits &= static_cast<uint8_t>(~(kEntryCompany | kEntryFlags | kEntryUuids));
  if (fields.has_company) entry->bits |= kEntryCompany;
  if (fields.has_flags) entry->bits |= kEntryFlags;
  if (fields.uuid_count != 0) entry->bits |= kEntryUuids;
  entry->company = fields.company;
  entry->flags = fields.flags;
  entry->format = fields.format;
  if (fields.uuid_count != 0 || fields.format != BleFormat::kNone) {
    StoreDetail(*entry, packed);
  } else {
    FreeDetail(*entry);
  }
}

void BleTable::EndWindow(const WindowTotals& totals, bool quiet_ok) {
  if (!in_window_) return;
  in_window_ = false;
  Advance(window_ms_);
  dropped_ = Saturate(dropped_, totals.lost);
  malformed_ = Saturate(malformed_, totals.malformed);
  rates_[rate_next_] = {static_cast<uint32_t>(window_ms_),
                        totals.samples - std::min(totals.samples, totals.malformed),
                        window_observed_ms_, !quiet_ok};
  rate_next_ = static_cast<uint8_t>((rate_next_ + 1) % kRateWindows);
  if (rate_count_ < kRateWindows) ++rate_count_;
}

void BleTable::Reset() {
  // Field by field: a temporary table would not fit the radio task's stack well.
  size_ = 0;
  pool_used_ = 0;
  rate_next_ = 0;
  rate_count_ = 0;
  dropped_ = 0;
  malformed_ = 0;
  evicted_ = 0;
  details_dropped_ = 0;
  latest_ms_ = 0;
  window_ms_ = 0;
  in_window_ = false;
}

BleSnapshot BleTable::Snapshot(const BleQuery& query, uint64_t now_ms,
                               const RadioCoverageView& coverage) const {
  BleSnapshot out;
  out.summary.state = coverage.state;
  out.summary.dropped = dropped_;
  out.summary.malformed = malformed_;
  out.summary.evicted = evicted_;

  uint64_t advertisements = 0, observed_ms = 0;
  for (size_t i = 0; i < rate_count_; ++i) {
    const RateWindow& window = rates_[i];
    const uint64_t end = SeenAt(window.end_ms);
    if (now_ms > end && now_ms - end > kRateHorizonMs) continue;
    advertisements += window.advertisements;
    observed_ms += window.observed_ms;
    out.summary.lower_bound = out.summary.lower_bound || window.lower_bound;
  }
  if (observed_ms != 0) {
    out.summary.rates_valid = true;
    out.advertisements_x10 =
        static_cast<uint32_t>(std::min<uint64_t>(advertisements * 10000 / observed_ms, UINT32_MAX));
  }

  const auto age_ms = [&](const Entry& entry) {
    const uint64_t seen = SeenAt(entry.seen_ms);
    return now_ms > seen ? now_ms - seen : 0;
  };
  const auto row_of = [&](const Entry& entry) {
    BleRow row;
    row.key = KeyOf(entry);
    row.rssi_valid = (entry.bits & kEntryRssi) != 0;
    if (row.rssi_valid) row.rssi_dbm = entry.rssi;
    row.advertising_type = (entry.bits & kEntryTypeMask) >> kEntryTypeShift;
    row.format = entry.format;
    row.has_company = (entry.bits & kEntryCompany) != 0;
    if (row.has_company) row.company_id = entry.company;
    row.age_s = static_cast<uint16_t>(age_ms(entry) / 1000);
    row.reports = entry.reports;
    return row;
  };
  const auto before = [&](uint8_t a, uint8_t b) {
    const Entry &left = entries_[a], &right = entries_[b];
    const bool left_rssi = (left.bits & kEntryRssi) != 0;
    const bool right_rssi = (right.bits & kEntryRssi) != 0;
    if (left_rssi != right_rssi) return left_rssi;
    if (left_rssi && left.rssi != right.rssi) return left.rssi > right.rssi;
    if (left.address != right.address) return left.address < right.address;
    return (left.bits & kEntryRandom) < (right.bits & kEntryRandom);
  };

  // Insertion sort of indices: the only storage sorting needs.
  std::array<uint8_t, kEntries> order;
  size_t live = 0;
  for (size_t i = 0; i < size_; ++i) {
    if (age_ms(entries_[i]) >= kExpiryMs) continue;
    size_t at = live++;
    for (; at > 0 && before(static_cast<uint8_t>(i), order[at - 1]); --at)
      order[at] = order[at - 1];
    order[at] = static_cast<uint8_t>(i);
  }

  out.transmitter_count = static_cast<uint16_t>(live);
  out.total_rows = out.transmitter_count;
  const size_t last_first = live > kRadioPageRows ? live - kRadioPageRows : 0;
  out.first_row = static_cast<uint16_t>(std::min<size_t>(query.first_row, last_first));
  out.row_count = static_cast<uint8_t>(std::min(kRadioPageRows, live - out.first_row));
  for (size_t i = 0; i < out.row_count; ++i) {
    out.rows[i] = row_of(entries_[order[out.first_row + i]]);
  }

  if (!query.selected) return out;
  for (size_t i = 0; i < live; ++i) {
    const Entry& entry = entries_[order[i]];
    if (!(KeyOf(entry) == *query.selected)) continue;
    BleDetail& detail = out.selected.emplace();
    detail.row = row_of(entry);
    detail.has_flags = (entry.bits & kEntryFlags) != 0;
    if (detail.has_flags) detail.flags = entry.flags;
    AdvertisementFields fields;
    if (entry.detail_size != 0 &&
        UnpackAdvertisement({pool_.data() + entry.detail_at, entry.detail_size}, fields)) {
      detail.uuid_count = fields.uuid_count;
      detail.uuids_incomplete = fields.uuids_incomplete;
      detail.uuids = fields.uuids;
      detail.beacon_uuid = fields.beacon_uuid;
      detail.beacon_major = fields.beacon_major;
      detail.beacon_minor = fields.beacon_minor;
      detail.beacon_power_dbm = fields.beacon_power_dbm;
    } else {
      detail.uuids_incomplete = (entry.bits & kEntryUuids) != 0;  // lost to a full pool
    }
    break;
  }
  return out;
}

}  // namespace firmware::domain
