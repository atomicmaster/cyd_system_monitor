// SPDX-License-Identifier: Apache-2.0
#include "firmware/domain/observation_record.hpp"

namespace firmware::domain {
namespace {

constexpr uint8_t kKeyFlags = kSampleRetry | kSampleFcsValid | kSampleMalformed;
constexpr uint8_t kPresenceFlags = kSampleTransmitter | kSampleReceiver | kSampleBssid;
constexpr uint8_t kDisassociation = 0x0a;  // type 0, subtype 10
constexpr uint8_t kDeauthentication = 0x0c;

uint32_t Saturate(uint32_t value, uint32_t add) {
  return add > UINT32_MAX - value ? UINT32_MAX : value + add;
}

uint64_t Saturate(uint64_t value, uint64_t add) {
  return add > UINT64_MAX - value ? UINT64_MAX : value + add;
}

uint32_t Mix(uint32_t hash, uint32_t word) {
  hash = (hash ^ word) * 0x9e3779b1u;
  return hash ^ (hash >> 15);
}

uint32_t Word(const MacAddress& mac, size_t at) {
  return uint32_t{mac[at]} | uint32_t{mac[at + 1]} << 8 | uint32_t{mac[at + 2]} << 16 |
         uint32_t{mac[at + 3]} << 24;
}

// Every byte of the key reaches the top eight bits, which pick the slot.
uint8_t Hash(uint32_t seed, const ObservationSample& sample, const MacAddress& receiver) {
  uint32_t hash = Mix(seed, Word(sample.transmitter, 0));
  hash = Mix(hash, Word(sample.bssid, 0));
  hash = Mix(hash, Word(receiver, 0));
  hash = Mix(hash, uint32_t{sample.transmitter[4]} | uint32_t{sample.transmitter[5]} << 8 |
                       uint32_t{sample.bssid[4]} << 16 | uint32_t{sample.bssid[5]} << 24);
  hash = Mix(hash, uint32_t{receiver[4]} | uint32_t{receiver[5]} << 8 |
                       uint32_t{sample.frame_class} << 16 |
                       uint32_t{static_cast<uint8_t>(sample.flags & kKeyFlags)} << 24);
  return static_cast<uint8_t>((hash * 0x9e3779b1u) >> 24);
}

}  // namespace

void WindowAccumulator::Begin(Radio radio, uint32_t window_id, uint32_t config_generation) {
  Discard();
  radio_ = radio;
  window_id_ = window_id;
  generation_ = config_generation;
  open_ = true;
}

void WindowAccumulator::Add(const ObservationSample& sample) {
  if (!open_) return;
  const uint32_t ordinal = totals_.samples;
  totals_.samples = Saturate(totals_.samples, 1);
  uint32_t& of_type = totals_.by_type[radio_ == Radio::kWifi ? (sample.frame_class >> 4) & 3u : 0u];
  of_type = Saturate(of_type, 1);
  if (sample.flags & kSampleMalformed) totals_.malformed = Saturate(totals_.malformed, 1);
  if (sample.flags & kSampleAirtime) {
    totals_.airtime_us = Saturate(totals_.airtime_us, uint64_t{sample.airtime_us});
  } else {
    totals_.unknown_airtime = Saturate(totals_.unknown_airtime, 1);
  }

  const bool keyed_receiver = radio_ == Radio::kWifi && (sample.frame_class == kDeauthentication ||
                                                         sample.frame_class == kDisassociation);
  const MacAddress receiver = keyed_receiver ? sample.receiver : MacAddress{};
  const uint8_t key_flags = sample.flags & kKeyFlags;

  // At most kRecords of the kIndexSlots are taken, so a free slot ends every probe.
  static_assert(kIndexSlots == 256 && kRecords < kIndexSlots);
  uint8_t slot = Hash(seed_, sample, receiver);
  ObservationRecord* record = nullptr;
  for (; index_[slot] != 0; ++slot) {  // uint8_t wraps at the table size
    ObservationRecord& candidate = records_[index_[slot] - 1];
    if (candidate.transmitter == sample.transmitter && candidate.bssid == sample.bssid &&
        candidate.receiver == receiver && candidate.frame_class == sample.frame_class &&
        (candidate.flags & kKeyFlags) == key_flags) {
      record = &candidate;
      break;
    }
  }
  if (record == nullptr) {
    if (size_ == kRecords) {
      totals_.unrecorded = Saturate(totals_.unrecorded, 1);
      return;
    }
    record = &records_[size_];
    *record = ObservationRecord{};
    record->transmitter = sample.transmitter;
    record->receiver = receiver;
    record->bssid = sample.bssid;
    record->frame_class = sample.frame_class;
    record->flags = sample.flags & (kKeyFlags | kPresenceFlags);
    record->first = ordinal;
    index_[slot] = static_cast<uint8_t>(++size_);
  }

  record->count = Saturate(record->count, 1);
  record->last = ordinal;
  // On a record, kSampleRssi and kSampleAirtime say that some sample gave a value.
  if (sample.flags & kSampleAirtime) {
    record->airtime_us = Saturate(record->airtime_us, uint32_t{sample.airtime_us});
    record->flags |= kSampleAirtime;
  }
  if (sample.flags & kSampleRssi) {
    if (!(record->flags & kSampleRssi) || sample.rssi > record->max_rssi) {
      record->max_rssi = sample.rssi;
    }
    record->last_rssi = sample.rssi;
    record->flags |= kSampleRssi;
  }
  if (record->label == kNoLabel) record->label = sample.label;
  if (record->signature == 0) record->signature = sample.signature;
}

void WindowAccumulator::AddCountOnly(uint8_t frame_type, uint32_t count, uint32_t airtime_us,
                                     uint32_t unknown_airtime) {
  if (!open_) return;
  totals_.count_only = Saturate(totals_.count_only, count);
  uint32_t& of_type = totals_.by_type[frame_type & 3u];
  of_type = Saturate(of_type, count);
  totals_.airtime_us = Saturate(totals_.airtime_us, uint64_t{airtime_us});
  totals_.unknown_airtime = Saturate(totals_.unknown_airtime, unknown_airtime);
}

void WindowAccumulator::MarkLoss(LossKind, uint32_t lost) {
  if (!open_) return;
  if (lost == 0) {
    totals_.uncertain = true;
  } else {
    totals_.lost = Saturate(totals_.lost, lost);
  }
}

bool WindowAccumulator::Finalize(const WindowReport& report, RecordConsumer& consumer) {
  const bool eligible = open_ && report.window_id == window_id_ &&
                        report.config_generation == generation_ &&
                        report.end == WindowEnd::kCompleted &&
                        uint64_t{report.observed_ms} * 2 >= report.window.planned_ms;
  if (eligible) {
    totals_.lost = Saturate(totals_.lost, report.dropped_events);
    for (size_t i = 0; i < size_; ++i) {
      const ObservationRecord& record = records_[i];
      consumer.OnRecord(record, next_sequence_ + record.first, next_sequence_ + record.last);
    }
    const bool quiet_ok = totals_.lost == 0 && !totals_.uncertain && totals_.unrecorded == 0;
    consumer.OnWindow(report, totals_, quiet_ok);
    next_sequence_ += totals_.samples;
  }
  Discard();
  return eligible;
}

void WindowAccumulator::Discard() {
  index_.fill(0);
  size_ = 0;
  totals_ = WindowTotals{};
  open_ = false;
}

}  // namespace firmware::domain
