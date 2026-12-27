// SPDX-License-Identifier: Apache-2.0
#include <cstdint>
#include <cstdio>
#include <map>
#include <random>
#include <tuple>
#include <vector>

#include "firmware/domain/observation_record.hpp"

namespace {

using namespace firmware::domain;

int failures = 0;

void Expect(bool condition, const char* what) {
  if (!condition) {
    std::fprintf(stderr, "FAIL: %s\n", what);
    ++failures;
  }
}

struct Replayed {
  ObservationRecord record;
  uint64_t first_sequence = 0;
  uint64_t last_sequence = 0;
};

struct Consumer : RecordConsumer {
  std::vector<Replayed> records;
  int windows = 0;
  int records_before_window = 0;
  WindowTotals totals;
  bool quiet_ok = false;

  void OnRecord(const ObservationRecord& record, uint64_t first, uint64_t last) override {
    records.push_back({record, first, last});
  }
  void OnWindow(const WindowReport&, const WindowTotals& t, bool quiet) override {
    ++windows;
    records_before_window = static_cast<int>(records.size());
    totals = t;
    quiet_ok = quiet;
  }
  void OnConfiguration(uint32_t) override {}
  void OnFault(Radio) override {}
};

MacAddress Mac(uint32_t n) {
  return {0x02,
          0,
          static_cast<uint8_t>(n >> 24),
          static_cast<uint8_t>(n >> 16),
          static_cast<uint8_t>(n >> 8),
          static_cast<uint8_t>(n)};
}

constexpr uint8_t kPresent = kSampleTransmitter | kSampleReceiver | kSampleBssid;

ObservationSample Sample(uint32_t tx, uint8_t frame_class = 0x08) {
  ObservationSample s;
  s.transmitter = Mac(tx);
  s.receiver = Mac(1000);
  s.bssid = Mac(2000);
  s.frame_class = frame_class;
  s.flags = kPresent | kSampleFcsValid | kSampleRssi | kSampleAirtime;
  s.rssi = -60;
  s.airtime_us = 100;
  return s;
}

WindowReport Report(uint32_t id = 1, uint32_t generation = 1, uint32_t observed = 205,
                    WindowEnd end = WindowEnd::kCompleted) {
  WindowReport r = CompletedReport(Window{Radio::kWifi, 1, 0, 205}, observed);
  r.window_id = id;
  r.config_generation = generation;
  r.end = end;
  return r;
}

// One window over `samples`, finalized with a good report.
Consumer Run(WindowAccumulator& acc, const std::vector<ObservationSample>& samples,
             Radio radio = Radio::kWifi) {
  Consumer out;
  acc.Begin(radio, 1, 1);
  for (const auto& s : samples) acc.Add(s);
  acc.Finalize(Report(), out);
  return out;
}

void TestFolding() {
  WindowAccumulator acc;
  ObservationSample a = Sample(1);
  ObservationSample b = Sample(2);
  a.label = kNoLabel;
  a.rssi = -70;
  ObservationSample a2 = a;
  a2.rssi = -40;
  a2.label = 3;
  ObservationSample a3 = a;
  a3.rssi = -80;
  a3.label = 4;
  Consumer out = Run(acc, {a, b, a2, b, a3});
  Expect(out.records.size() == 2 && out.windows == 1 && out.records_before_window == 2,
         "two senders make two records, then one OnWindow");
  const Replayed& ra = out.records[0];
  const Replayed& rb = out.records[1];
  Expect(ra.record.transmitter == Mac(1) && rb.record.transmitter == Mac(2),
         "records replay in first-seen order");
  Expect(ra.record.count == 3 && ra.record.first == 0 && ra.record.last == 4, "A first and last");
  Expect(rb.record.count == 2 && rb.record.first == 1 && rb.record.last == 3, "B first and last");
  Expect(ra.first_sequence == 1 && ra.last_sequence == 5 && rb.first_sequence == 2 &&
             rb.last_sequence == 4,
         "sequences are base plus ordinal");
  Expect(ra.record.airtime_us == 300 && ra.record.last_rssi == -80 && ra.record.max_rssi == -40,
         "airtime adds up and RSSI keeps last and max");
  Expect(ra.record.label == 3, "the first label seen is kept");
  Expect(ra.record.bssid == Mac(2000) && ra.record.receiver == MacAddress{},
         "a data frame's receiver is not part of the record");
  Expect(out.totals.samples == 5 && out.totals.airtime_us == 500 && out.quiet_ok, "totals");
  Expect(acc.record_count() == 0 && acc.totals().samples == 0 && acc.next_sequence() == 6,
         "finalize clears and advances the sequence");
}

void TestKeys() {
  WindowAccumulator acc;
  const ObservationSample base = Sample(1);
  auto records = [&](ObservationSample other) { return Run(acc, {base, other}).records.size(); };

  ObservationSample s = base;
  s.transmitter = Mac(9);
  Expect(records(s) == 2, "transmitter is in the key");
  s = base;
  s.bssid = Mac(9);
  Expect(records(s) == 2, "BSSID is in the key");
  s = base;
  s.frame_class = 0x09;
  Expect(records(s) == 2, "frame class is in the key");
  for (uint8_t flag : {kSampleRetry, kSampleFcsValid, kSampleMalformed}) {
    s = base;
    s.flags ^= flag;
    Expect(records(s) == 2, "retry, FCS and malformed flags are in the key");
  }
  s = base;
  s.length = 9;
  s.rssi = -1;
  s.sequence_control = 7;
  s.offset_us = 50;
  s.airtime_us = 1;
  s.label = 2;
  s.flags ^= kSampleRssi | kSampleAirtime;
  Expect(records(s) == 1, "nothing else is in the key");

  for (int frame_class = 0; frame_class < 48; ++frame_class) {
    ObservationSample one = Sample(1, static_cast<uint8_t>(frame_class));
    ObservationSample two = one;
    two.receiver = Mac(7);
    Consumer out = Run(acc, {one, two});
    const bool keyed = frame_class == 0x0c || frame_class == 0x0a;
    Expect(out.records.size() == (keyed ? 2u : 1u),
           "receiver keys only deauthentication and disassociation");
    Expect(out.records[0].record.receiver == (keyed ? Mac(1000) : MacAddress{}),
           "receiver is zero unless keyed");
  }
  // BLE frame classes that look like 0x0c are not deauthentication.
  ObservationSample ble = Sample(1, 0x0c);
  ObservationSample ble2 = ble;
  ble2.receiver = Mac(7);
  Expect(Run(acc, {ble, ble2}, Radio::kBle).records.size() == 1, "BLE never keys the receiver");
}

void TestCapacity() {
  WindowAccumulator acc;
  std::vector<ObservationSample> samples;
  for (uint32_t i = 0; i < WindowAccumulator::kRecords; ++i) samples.push_back(Sample(i));
  Consumer out = Run(acc, samples);
  Expect(out.records.size() == 128 && out.totals.unrecorded == 0 && out.quiet_ok, "128 keys fit");

  samples.push_back(Sample(128));  // the 129th key, ordinal 128
  samples.push_back(Sample(0));    // a known key still folds, ordinal 129
  const uint64_t base = acc.next_sequence();
  out = Run(acc, samples);
  Expect(out.records.size() == 128 && out.totals.unrecorded == 1 && out.totals.samples == 130,
         "the 129th key counts in the totals only");
  Expect(out.records[0].record.last == 129 && out.records[0].last_sequence == base + 129,
         "an unrecorded sample still uses an ordinal");
  Expect(!out.quiet_ok && acc.next_sequence() == base + 130, "unrecorded blocks quiet");

  acc.Begin(Radio::kBle, 1, 1);
  std::mt19937 rng(5);
  for (int i = 0; i < 1000; ++i) {
    ObservationSample s = Sample(0, 0x10);
    for (auto& byte : s.transmitter) byte = static_cast<uint8_t>(rng());
    acc.Add(s);
  }
  Expect(acc.record_count() == 128 && acc.totals().samples == 1000 &&
             acc.totals().unrecorded == 872 && acc.totals().by_type[0] == 1000 &&
             acc.totals().airtime_us == 100000,
         "a flood of random addresses keeps exact totals");
  Consumer flood;
  const uint64_t before = acc.next_sequence();
  Expect(acc.Finalize(Report(), flood), "the flood window is eligible");
  Expect(acc.next_sequence() == before + 1000, "every sample takes a sequence");
  bool ordered = true;
  for (size_t i = 0; i < flood.records.size(); ++i) {
    ordered = ordered && flood.records[i].record.first == i;
  }
  Expect(ordered, "the first 128 addresses are the records");
}

void TestTotals() {
  WindowAccumulator acc;
  acc.Begin(Radio::kWifi, 1, 1);
  for (uint8_t type = 0; type < 3; ++type) {
    acc.Add(Sample(1, static_cast<uint8_t>(type << 4 | 4)));
  }
  ObservationSample bad = Sample(2);
  bad.flags = kSampleMalformed;
  acc.Add(bad);
  acc.AddCountOnly(1, 10, 440, 2);
  Expect(acc.totals().samples == 4 && acc.totals().count_only == 10 &&
             acc.totals().by_type[0] == 2 && acc.totals().by_type[1] == 11 &&
             acc.totals().by_type[2] == 1 && acc.totals().malformed == 1 &&
             acc.totals().unknown_airtime == 3 && acc.totals().airtime_us == 740,
         "totals by type, count-only, malformed and airtime");
  Consumer out;
  acc.Finalize(Report(), out);
  Expect(out.quiet_ok && out.totals.count_only == 10 && acc.next_sequence() == 5,
         "count-only frames use no sequence");

  acc.Begin(Radio::kWifi, 1, 1);
  acc.AddCountOnly(1, 3, 100, 0);
  Consumer only;
  Expect(acc.Finalize(Report(), only) && only.records.empty() && only.windows == 1 &&
             only.totals.by_type[1] == 3 && acc.next_sequence() == 5,
         "a window of count-only frames replays its totals");

  acc.Begin(Radio::kWifi, 1, 1);
  acc.AddCountOnly(1, 0xffffffffu, 0, 0);
  acc.AddCountOnly(1, 5, 0, 0);
  ObservationSample s = Sample(1);
  s.airtime_us = 0xffff;
  for (int i = 0; i < 70000; ++i) acc.Add(s);
  Consumer big;
  acc.Finalize(Report(), big);
  Expect(big.totals.count_only == 0xffffffffu && big.totals.by_type[1] == 0xffffffffu,
         "counts saturate");
  Expect(big.records[0].record.airtime_us == 0xffffffffu &&
             big.totals.airtime_us == uint64_t{70000} * 0xffff,
         "record airtime saturates, the total is wider");
}

void TestOptionalFields() {
  WindowAccumulator acc;
  ObservationSample none = Sample(1);
  none.flags = 0;
  ObservationSample some = Sample(1);
  some.flags = kSampleRssi | kSampleAirtime;
  some.rssi = -90;
  Consumer out = Run(acc, {none, some, none});
  Expect(out.records.size() == 1, "one record");
  const ObservationRecord& r = out.records[0].record;
  Expect(r.last_rssi == -90 && r.max_rssi == -90 && r.airtime_us == 100 &&
             (r.flags & kSampleRssi) && (r.flags & kSampleAirtime),
         "samples without RSSI or airtime do not disturb the values");
}

void TestEligibility() {
  WindowAccumulator acc;
  const struct {
    WindowReport report;
    bool eligible;
    const char* what;
  } cases[] = {
      {Report(1, 1, 103), true, "103 of 205 ms is eligible"},
      {Report(1, 1, 102), false, "102 of 205 ms is not"},
      {Report(2, 1), false, "wrong window ID"},
      {Report(1, 2), false, "wrong generation"},
      {Report(1, 1, 205, WindowEnd::kDriverFault), false, "driver fault"},
      {Report(1, 1, 205, WindowEnd::kConfigurationChanged), false, "configuration changed"},
  };
  uint64_t expected = 1;
  for (const auto& c : cases) {
    Consumer out;
    acc.Begin(Radio::kWifi, 1, 1);
    acc.Add(Sample(1));
    acc.Add(Sample(2));
    Expect(acc.Finalize(c.report, out) == c.eligible, c.what);
    Expect(out.windows == (c.eligible ? 1 : 0) && out.records.size() == (c.eligible ? 2u : 0u),
           c.what);
    if (c.eligible) expected += 2;
    Expect(acc.next_sequence() == expected && acc.record_count() == 0 && acc.totals().samples == 0,
           c.what);
  }
  Consumer out = Run(acc, {Sample(1)});
  Expect(out.records[0].first_sequence == expected && out.records[0].record.count == 1,
         "sequences continue after ineligible windows, with nothing left over");

  acc.Begin(Radio::kWifi, 1, 1);
  acc.Add(Sample(1));
  acc.Discard();
  Consumer gone;
  Expect(!acc.Finalize(Report(), gone) && gone.windows == 0 && acc.totals().samples == 0,
         "a discarded window is gone");
}

void TestLoss() {
  WindowAccumulator acc;
  for (LossKind kind :
       {LossKind::kRing, LossKind::kHciPacket, LossKind::kLate, LossKind::kReport}) {
    for (uint32_t lost : {0u, 3u}) {
      acc.Begin(Radio::kBle, 1, 1);
      acc.MarkLoss(kind, lost);
      Consumer out;
      Expect(acc.Finalize(Report(), out), "a lossy window is still eligible");
      Expect(!out.quiet_ok && out.totals.lost == lost && out.totals.uncertain == (lost == 0),
             "every loss kind blocks quiet");
    }
  }
  acc.Begin(Radio::kWifi, 1, 1);
  WindowReport report = Report();
  report.dropped_events = 2;
  Consumer out;
  acc.Finalize(report, out);
  Expect(!out.quiet_ok && out.totals.lost == 2, "dropped events in the report are loss");
  Consumer clean = Run(acc, {});
  Expect(clean.quiet_ok && clean.totals.lost == 0 && !clean.totals.uncertain,
         "loss does not carry over");
}

void TestAlternatingRadios() {
  WindowAccumulator acc;
  for (int round = 0; round < 4; ++round) {
    Consumer wifi = Run(acc, {Sample(1), Sample(2, 0x0c)}, Radio::kWifi);
    ObservationSample advert;
    advert.transmitter = Mac(1);
    advert.frame_class = 0x10;
    advert.flags = kSampleTransmitter;
    Consumer ble = Run(acc, {advert}, Radio::kBle);
    Expect(wifi.records.size() == 2 && wifi.totals.samples == 2, "WiFi window holds only WiFi");
    Expect(ble.records.size() == 1 && ble.totals.samples == 1 && ble.totals.by_type[0] == 1 &&
               ble.records[0].record.count == 1 && ble.records[0].record.bssid == MacAddress{} &&
               ble.records[0].record.flags == kSampleTransmitter,
           "BLE window holds only BLE");
  }
}

using Key = std::tuple<MacAddress, MacAddress, uint8_t, uint8_t, MacAddress>;

void TestAgainstModel() {
  WindowAccumulator acc;
  std::mt19937 rng(1234);
  auto pick = [&](uint32_t n) { return static_cast<uint32_t>(rng() % n); };
  uint64_t next = 1;
  int mismatches = 0;
  for (uint32_t window = 1; window <= 5000; ++window) {
    const Radio radio = pick(2) ? Radio::kWifi : Radio::kBle;
    acc.SeedIndex(rng());
    acc.Begin(radio, window, 7);
    std::map<Key, size_t> index;
    std::vector<ObservationRecord> model;
    uint32_t samples = 0;
    uint32_t unrecorded = 0;
    const uint32_t senders = pick(20) == 0 ? 300 : 1 + pick(12);
    const uint32_t count = pick(20) == 0 ? 400 : pick(40);
    for (uint32_t i = 0; i < count; ++i) {
      ObservationSample s = Sample(pick(senders));
      const uint8_t classes[] = {0x08, 0x0a, 0x0c, 0x28};
      s.frame_class = classes[pick(4)];
      s.receiver = Mac(pick(3));
      s.bssid = Mac(pick(3));
      s.flags = static_cast<uint8_t>(pick(4) == 0 ? rng() : kPresent | kSampleRssi);
      s.rssi = static_cast<int8_t>(-static_cast<int>(pick(100)));
      s.label = pick(3) == 0 ? static_cast<uint8_t>(pick(10)) : kNoLabel;
      acc.Add(s);

      const bool keyed = radio == Radio::kWifi && (s.frame_class == 0x0a || s.frame_class == 0x0c);
      const uint8_t key_flags = s.flags & (kSampleRetry | kSampleFcsValid | kSampleMalformed);
      const MacAddress rx = keyed ? s.receiver : MacAddress{};
      const Key key{s.transmitter, s.bssid, s.frame_class, key_flags, rx};
      const uint32_t ordinal = samples++;
      auto found = index.find(key);
      if (found == index.end()) {
        if (model.size() == WindowAccumulator::kRecords) {
          ++unrecorded;
          continue;
        }
        found = index.emplace(key, model.size()).first;
        ObservationRecord r;
        r.transmitter = s.transmitter;
        r.bssid = s.bssid;
        r.receiver = rx;
        r.frame_class = s.frame_class;
        r.flags = s.flags & (kPresent | kSampleRetry | kSampleFcsValid | kSampleMalformed);
        r.first = ordinal;
        model.push_back(r);
      }
      ObservationRecord& r = model[found->second];
      ++r.count;
      r.last = ordinal;
      if (s.flags & kSampleAirtime) {
        r.airtime_us += s.airtime_us;
        r.flags |= kSampleAirtime;
      }
      if (s.flags & kSampleRssi) {
        if (!(r.flags & kSampleRssi) || s.rssi > r.max_rssi) r.max_rssi = s.rssi;
        r.last_rssi = s.rssi;
        r.flags |= kSampleRssi;
      }
      if (r.label == kNoLabel) r.label = s.label;
    }
    const bool eligible = pick(4) != 0;
    Consumer out;
    bool ok = acc.Finalize(Report(window, 7, eligible ? 205 : 50), out) == eligible;
    if (!eligible) {
      ok = ok && out.windows == 0 && out.records.empty();
    } else {
      ok = ok && out.windows == 1 && out.records.size() == model.size() &&
           out.totals.samples == samples && out.totals.unrecorded == unrecorded &&
           out.quiet_ok == (unrecorded == 0);
      for (size_t i = 0; ok && i < model.size(); ++i) {
        const ObservationRecord& a = out.records[i].record;
        const ObservationRecord& b = model[i];
        ok = a.count == b.count && a.first == b.first && a.last == b.last &&
             a.airtime_us == b.airtime_us && a.transmitter == b.transmitter &&
             a.receiver == b.receiver && a.bssid == b.bssid && a.frame_class == b.frame_class &&
             a.flags == b.flags && a.last_rssi == b.last_rssi && a.max_rssi == b.max_rssi &&
             a.label == b.label && out.records[i].first_sequence == next + b.first &&
             out.records[i].last_sequence == next + b.last;
      }
      next += samples;
    }
    ok = ok && acc.next_sequence() == next;
    if (!ok) ++mismatches;
  }
  Expect(mismatches == 0, "5,000 random windows match the std::map model");
}

}  // namespace

int main() {
  TestFolding();
  TestKeys();
  TestCapacity();
  TestTotals();
  TestOptionalFields();
  TestEligibility();
  TestLoss();
  TestAlternatingRadios();
  TestAgainstModel();
  if (failures == 0) std::printf("window_accumulator: ok\n");
  return failures == 0 ? 0 : 1;
}
