// SPDX-License-Identifier: Apache-2.0
// The load test's packets must be what they claim to be: accepted by the real
// parsers, enough to fill every table, and within one window's capacities, so
// that a loss on the board is the board's.
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <memory>

#include "firmware/domain/ble_observation.hpp"
#include "firmware/domain/hci/hci.hpp"
#include "firmware/domain/label_arena.hpp"
#include "firmware/domain/load_traffic.hpp"
#include "firmware/domain/observation_record.hpp"
#include "firmware/domain/wifi_observation.hpp"

using namespace firmware::domain;

namespace {

int failures = 0;

void Expect(bool condition, const char* what) {
  if (!condition) {
    std::fprintf(stderr, "FAIL: %s\n", what);
    ++failures;
  }
}

constexpr uint32_t kPerWindow = 104;  // 500 a second for 205 ms, in whole BLE packets

struct Rig : RecordConsumer {
  WindowAccumulator accumulator;
  WindowLabels labels;
  WifiTable wifi;
  BleTable ble;
  Radio radio = Radio::kWifi;
  WindowTotals totals;
  bool quiet = false;
  uint32_t window_id = 0;
  uint64_t now = 1000;
  uint32_t label_misses = 0;

  void OnRecord(const ObservationRecord& record, uint64_t, uint64_t) override {
    const LabelView label = labels.Get(record.label);
    if (radio == Radio::kWifi) {
      wifi.AddRecord(record, label);
    } else {
      ble.AddRecord(record, label);
    }
  }
  void OnWindow(const WindowReport&, const WindowTotals& t, bool quiet_ok) override {
    totals = t;
    quiet = quiet_ok;
    if (radio == Radio::kWifi) {
      wifi.EndWindow(t, quiet_ok);
    } else {
      ble.EndWindow(t, quiet_ok);
    }
  }
  void OnConfiguration(uint32_t) override {}
  void OnFault(Radio) override {}

  void Begin(Radio which) {
    radio = which;
    accumulator.Begin(which, ++window_id, 1);
    labels.Reset();
  }
  void Add(ObservationSample sample, const LabelView& label) {
    if (label.length != 0) {
      sample.label = labels.Intern(label.data, label.length);
      if (sample.label == kNoLabel) ++label_misses;
    }
    accumulator.Add(sample);
  }
  void End() {
    WindowReport report = CompletedReport({radio, 6, now, 205}, 205);
    report.window_id = window_id;
    report.config_generation = 1;
    if (radio == Radio::kWifi) {
      wifi.BeginWindow(report);
    } else {
      ble.BeginWindow(report);
    }
    Expect(accumulator.Finalize(report, *this), "window eligible");
    now = report.completed_ms;
  }
};

struct WifiCounts {
  uint32_t rejected = 0, malformed = 0, count_only = 0, long_ssids = 0, by_type[4] = {};
};

void WifiWindow(Rig& rig, uint32_t& n, uint32_t population, WifiCounts& counts) {
  rig.Begin(Radio::kWifi);
  for (uint32_t i = 0; i < kPerWindow; ++i) {
    uint8_t frame[load::kMaxWifiBytes];
    const size_t length = load::WriteWifiFrame(n++, population, frame);
    Expect(length < sizeof(frame), "WiFi frame fits its buffer");
    ++counts.by_type[(frame[0] >> 2) & 3];
    ObservationSample sample;
    LabelView ssid;
    switch (ParseWifiFrame(frame, length, length, true, sample, ssid)) {
      case ParseResult::kRejected:
        ++counts.rejected;
        break;
      case ParseResult::kCountOnly:
        ++counts.count_only;
        rig.accumulator.AddCountOnly(1, 1, 0, 0);
        break;
      case ParseResult::kSample:
        if ((sample.flags & kSampleMalformed) != 0) ++counts.malformed;
        if (ssid.length == 32 && !ssid.hidden) ++counts.long_ssids;
        rig.Add(sample, ssid);
        break;
    }
  }
  rig.End();
}

struct BleContext {
  Rig* rig;
  uint32_t reports = 0, malformed = 0;
};

void BleWindow(Rig& rig, uint32_t& n, uint32_t population, BleContext& context) {
  rig.Begin(Radio::kBle);
  for (uint32_t i = 0; i < kPerWindow; i += load::kReportsPerPacket) {
    uint8_t packet[load::kMaxBlePacketBytes];
    const size_t length = load::WriteBlePacket(n, population, packet);
    n += load::kReportsPerPacket;
    const hci::Event event = hci::Parse(
        packet, length,
        [](const hci::Report& report, void* raw) {
          auto* c = static_cast<BleContext*>(raw);
          const auto extracted = ExtractBleReport(report);
          if (!extracted) return;
          ++c->reports;
          if ((extracted->sample.flags & kSampleMalformed) != 0) ++c->malformed;
          c->rig->Add(extracted->sample, extracted->label());
        },
        &context);
    Expect(event.kind == hci::Kind::kAdvertising, "BLE packet accepted");
  }
  rig.End();
}

void TestWifi(uint32_t population) {
  auto rig = std::make_unique<Rig>();
  WifiCounts counts;
  uint32_t n = 0;
  constexpr uint32_t kWindows = 10;
  for (uint32_t i = 0; i < kWindows; ++i) {
    WifiWindow(*rig, n, population, counts);
    Expect(rig->quiet && rig->totals.unrecorded == 0, "WiFi window within the record capacity");
  }
  Expect(counts.rejected == 0 && counts.malformed == 0, "every WiFi frame is well-formed");
  Expect(counts.long_ssids == kWindows * kPerWindow / 5, "one frame in five has a 32-byte SSID");
  Expect(counts.count_only == kWindows * kPerWindow / 10, "one frame in ten is an ACK");
  Expect(counts.by_type[0] != 0 && counts.by_type[1] != 0 && counts.by_type[2] != 0,
         "all three frame types");
  Expect(rig->label_misses == 0, "one window's SSIDs fit");
  RadioCoverageView coverage;
  coverage.state = RadioState::kObserving;
  const WifiSnapshot snapshot = rig->wifi.Snapshot({}, rig->now, coverage);
  Expect(snapshot.bss_count == WifiTable::kBssCapacity, "BSS table full");
  Expect(snapshot.transmitter_count == WifiTable::kTransmitterCapacity, "transmitter table full");
  Expect((snapshot.summary.evicted > 0) == (population > load::kKnown),
         "only strangers push entries out");
}

void TestBle(uint32_t population) {
  auto rig = std::make_unique<Rig>();
  BleContext context{rig.get()};
  uint32_t n = 0;
  constexpr uint32_t kWindows = 10;
  for (uint32_t i = 0; i < kWindows; ++i) {
    BleWindow(*rig, n, population, context);
    Expect(rig->quiet && rig->totals.unrecorded == 0, "BLE window within the record capacity");
  }
  Expect(context.reports == kWindows * kPerWindow, "every report counted");
  Expect(context.malformed == 0, "every advertisement is well-formed");
  Expect(rig->label_misses == 0, "one window's decoded fields fit");
  Expect(rig->ble.details_dropped() == 0, "the detail pool holds");
  RadioCoverageView coverage;
  coverage.state = RadioState::kObserving;
  const BleSnapshot snapshot = rig->ble.Snapshot({}, rig->now, coverage);
  Expect(snapshot.transmitter_count == BleTable::kEntries, "BLE table full");
  Expect((snapshot.summary.evicted > 0) == (population > load::kKnown),
         "only strangers push advertisers out");
}

}  // namespace

int main() {
  for (const uint32_t population : {load::kKnown, load::kStrangers}) {
    TestWifi(population);
    TestBle(population);
  }
  if (failures == 0) std::puts("load traffic: ok");
  return failures == 0 ? 0 : 1;
}
