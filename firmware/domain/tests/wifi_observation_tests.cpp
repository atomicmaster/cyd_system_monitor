// SPDX-License-Identifier: Apache-2.0
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <initializer_list>
#include <string>
#include <vector>

#include "firmware/domain/label_arena.hpp"
#include "firmware/domain/wifi_observation.hpp"

namespace {

using namespace firmware::domain;

int failures = 0;

void Expect(bool condition, const char* what) {
  if (!condition) {
    std::fprintf(stderr, "FAIL: %s\n", what);
    ++failures;
  }
}

using Bytes = std::vector<uint8_t>;

constexpr uint8_t kBeacon = 0x08, kProbeResponse = 0x05, kData = 0x20, kRts = 0x1b;
constexpr uint8_t kGood = kSampleFcsValid | kSampleTransmitter | kSampleBssid | kSampleRssi;

MacAddress Mac(uint32_t n) {
  return {0x02,
          0,
          static_cast<uint8_t>(n >> 24),
          static_cast<uint8_t>(n >> 16),
          static_cast<uint8_t>(n >> 8),
          static_cast<uint8_t>(n)};
}

ObservationRecord Record(uint8_t frame_class, const MacAddress& transmitter,
                         const MacAddress& bssid, uint8_t flags = kGood, int8_t rssi = -50,
                         uint32_t count = 1) {
  ObservationRecord r;
  r.count = count;
  r.frame_class = frame_class;
  r.transmitter = transmitter;
  r.bssid = bssid;
  r.flags = flags;
  r.last_rssi = rssi;
  r.max_rssi = rssi;
  return r;
}

ObservationRecord Beacon(uint32_t n, int8_t rssi = -50) {
  return Record(kBeacon, Mac(n), Mac(n), kGood, rssi);
}

ObservationRecord Station(uint32_t n, int8_t rssi = -50) {
  return Record(kData, Mac(n), Mac(n + 100000), kGood, rssi);
}

LabelView Name(const char* text) {
  return {reinterpret_cast<const uint8_t*>(text), static_cast<uint8_t>(std::strlen(text)), false};
}
constexpr LabelView kHidden{nullptr, 0, true};
constexpr LabelView kAbsent{};

WindowReport Report(uint64_t completed_ms, uint8_t channel = 6, uint32_t observed = 205,
                    uint32_t planned = 205) {
  WindowReport report;
  report.window = {Radio::kWifi, channel, completed_ms - planned, planned};
  report.observed_ms = observed;
  report.completed_ms = completed_ms;
  return report;
}

struct Add {
  ObservationRecord record;
  LabelView label{};
};

void Window(WifiTable& table, uint64_t at, std::initializer_list<Add> adds,
            const WindowTotals& totals = {}, bool quiet_ok = true, uint8_t channel = 6) {
  table.BeginWindow(Report(at, channel));
  for (const Add& add : adds) table.AddRecord(add.record, add.label);
  table.EndWindow(totals, quiet_ok);
}

RadioCoverageView Coverage(RadioState state = RadioState::kObserving) {
  RadioCoverageView view;
  view.state = state;
  return view;
}

WifiSnapshot Snap(const WifiTable& table, uint64_t now, const WifiQuery& query = {}) {
  return table.Snapshot(query, now, Coverage());
}

std::string Label(const WifiRow& row) {
  if (row.label_state == LabelState::kHidden) return "<hidden>";
  if (row.label_state == LabelState::kAbsent) return "<absent>";
  return std::string(row.label.begin(), row.label.begin() + row.label_size);
}

const WifiRow* Find(const WifiSnapshot& s, WifiRowKind kind, const MacAddress& address) {
  for (size_t i = 0; i < s.row_count; ++i) {
    if (s.rows[i].key == WifiKey{kind, address}) return &s.rows[i];
  }
  return nullptr;
}

constexpr WifiRowKind kBss = WifiRowKind::kBss;
constexpr WifiRowKind kTx = WifiRowKind::kTransmitter;

void Membership() {
  WifiTable table;
  Window(table, 1000,
         {{Beacon(1), Name("same")},
          {Beacon(2), Name("same")},
          {Record(kProbeResponse, Mac(3), Mac(3)), Name("answer")},
          {Record(kBeacon, Mac(4), Mac(4), kGood & ~kSampleFcsValid), Name("bad fcs")},
          {Record(kBeacon, Mac(5), Mac(5), kGood | kSampleMalformed), kAbsent},
          {Record(kBeacon, Mac(6), MacAddress{}, kGood & ~kSampleBssid), Name("no bssid")},
          {Record(kData, MacAddress{}, Mac(7), kSampleFcsValid | kSampleBssid), kAbsent}});
  const WifiSnapshot s = Snap(table, 1000);
  Expect(s.bss_count == 3, "two BSS with one SSID stay two, a probe response makes one");
  Expect(Find(s, kBss, Mac(1)) != nullptr && Find(s, kBss, Mac(2)) != nullptr, "both listed");
  Expect(Label(*Find(s, kBss, Mac(1))) == "same" && Label(*Find(s, kBss, Mac(3))) == "answer",
         "labels kept");
  // A malformed or BSSID-less beacon still came from a transmitter; a bad FCS
  // or an absent address gives nothing.
  Expect(s.transmitter_count == 2 && Find(s, kTx, Mac(5)) != nullptr &&
             Find(s, kTx, Mac(6)) != nullptr,
         "transmitters");
  Expect(Find(s, kTx, MacAddress{}) == nullptr && Find(s, kTx, Mac(4)) == nullptr,
         "no all-zero and no unchecked transmitter");
}

void Labels() {
  WifiTable table;
  Window(table, 1000,
         {{Record(kProbeResponse, Mac(1), Mac(1)), Name("learnt")},
          {Beacon(1), kHidden},
          {Beacon(2), kHidden},
          {Beacon(3), Name("old")}});
  Window(table, 2000, {{Beacon(1), kHidden}, {Beacon(3), kAbsent}});
  WifiSnapshot s = Snap(table, 2000);
  Expect(Label(*Find(s, kBss, Mac(1))) == "learnt", "a hidden beacon keeps the learnt name");
  Expect(Label(*Find(s, kBss, Mac(2))) == "<hidden>", "hidden");
  Expect(Label(*Find(s, kBss, Mac(3))) == "old", "no label changes nothing");
  Window(table, 3000, {{Beacon(2), Name("shown")}, {Beacon(3), Name("new")}});
  s = Snap(table, 3000);
  Expect(Label(*Find(s, kBss, Mac(2))) == "shown", "a name replaces hidden");
  Expect(Label(*Find(s, kBss, Mac(3))) == "new", "the latest name wins");

  const std::string longest(32, 'q');
  Window(table, 4000, {{Beacon(4), Name(longest.c_str())}});
  Expect(Label(*Find(Snap(table, 4000), kBss, Mac(4))) == longest, "32 bytes");
  uint8_t zeros[4] = {};
  Window(table, 5000, {{Beacon(5), LabelView{zeros, 4, true}}});
  Expect(Find(Snap(table, 5000), kBss, Mac(5))->label_size == 0, "hidden bytes are not kept");
}

void BssAndTransmitter() {
  WifiTable table;
  // The AP's data frame is seen before its first beacon.
  Window(table, 1000, {{Record(kData, Mac(1), Mac(1), kGood, -40, 7)}});
  Expect(Snap(table, 1000).transmitter_count == 1, "a transmitter before its beacon");
  Window(table, 2000,
         {{Beacon(1), Name("ap")}, {Record(kData, Mac(1), Mac(1), kGood, -60, 3)}, {Station(2)}});
  const WifiSnapshot s = Snap(table, 2000);
  Expect(s.bss_count == 1 && s.transmitter_count == 1 && s.total_rows == 2, "one row per radio");
  const WifiRow* ap = Find(s, kBss, Mac(1));
  Expect(ap != nullptr && ap->frames == 11 && ap->rssi_dbm == -60 && Label(*ap) == "ap",
         "its frames count on the BSS");
  const WifiRow* station = Find(s, kTx, Mac(2));
  Expect(station != nullptr && station->has_bssid && station->bssid == Mac(100002),
         "a station's BSS");

  MacAddress broadcast;
  broadcast.fill(0xff);
  Window(table, 3000, {{Record(0x04, Mac(3), broadcast)}});
  Expect(!Find(Snap(table, 3000), kTx, Mac(3))->has_bssid, "the wildcard BSSID is no BSS");
  Window(table, 4000, {{Station(2)}});
  Window(table, 5000, {{Record(kRts, Mac(2), MacAddress{}, kGood & ~kSampleBssid)}});
  Expect(Find(Snap(table, 5000), kTx, Mac(2))->has_bssid, "a frame without BSSID keeps it");

  // Frames from the BSS address keep it alive.
  Window(table, 250000, {{Record(kData, Mac(1), Mac(1))}});
  Expect(Find(Snap(table, 400000), kBss, Mac(1)) != nullptr, "kept alive by data frames");
}

void Rssi() {
  WifiTable table;
  Window(table, 1000,
         {{Record(kData, Mac(1), Mac(9), kGood & ~kSampleRssi, 0)},
          {Station(2, -30)},
          {Station(3, -30)},
          {Station(4, -90)},
          {Beacon(20, -95)},
          {Record(kBeacon, Mac(10), Mac(10), kGood & ~kSampleRssi, 0), kAbsent}});
  const WifiSnapshot s = Snap(table, 1000);
  const MacAddress order[] = {Mac(20), Mac(10), Mac(2), Mac(3), Mac(4), Mac(1)};
  bool ordered = s.row_count == 6;
  for (size_t i = 0; i < 6 && ordered; ++i) ordered = s.rows[i].key.address == order[i];
  Expect(ordered, "BSS first, then strongest, unavailable last, then address");
  Expect(!s.rows[5].rssi_valid && s.rows[2].rssi_valid && s.rows[2].rssi_dbm == -30, "validity");
  Window(table, 2000, {{Record(kData, Mac(2), Mac(9), kGood & ~kSampleRssi, 0)}});
  const WifiRow* row = Find(Snap(table, 2000), kTx, Mac(2));
  Expect(row->rssi_valid && row->rssi_dbm == -30, "a record without RSSI keeps the last");
}

void Expiry() {
  WifiTable table;
  Window(table, 1000, {{Beacon(1), Name("gone")}, {Station(2)}}, {}, true, 3);
  const WifiQuery query{0, WifiKey{kBss, Mac(1)}};
  WifiSnapshot s = Snap(table, 300900, query);
  Expect(s.bss_count == 1 && s.transmitter_count == 1 && s.selected.has_value(), "just before");
  Expect(s.rows[0].age_s == 299 && s.rows[0].channel == 3, "age and channel");
  s = Snap(table, 301000, query);
  Expect(s.total_rows == 0 && s.bss_count == 0 && s.transmitter_count == 0 && !s.selected,
         "expired at five minutes");
  Expect(Snap(table, 500, query).rows[0].age_s == 0, "a copy taken early has age 0");
  // Seen again after expiry: a new entry, without the old name or count.
  Window(table, 400000, {{Beacon(1)}});
  const WifiRow row = Snap(table, 400000).rows[0];
  Expect(row.frames == 1 && Label(row) == "<absent>", "the label expired with the entry");
}

void Eviction() {
  WifiTable table;
  table.BeginWindow(Report(1000));
  // Added highest first, so table order is not address order.
  for (uint32_t n = 64; n >= 1; --n) {
    table.AddRecord(Beacon(n), kAbsent);
    table.AddRecord(Station(1000 + n), kAbsent);
  }
  table.EndWindow({}, true);
  WifiSnapshot s = Snap(table, 1000);
  Expect(s.bss_count == 64 && s.transmitter_count == 64 && s.summary.evicted == 0, "full");
  Window(table, 2000, {{Beacon(1)}, {Beacon(500)}});
  const auto has = [&](WifiRowKind kind, uint32_t n) {
    return table.Snapshot({0, WifiKey{kind, Mac(n)}}, 2000, Coverage()).selected.has_value();
  };
  Expect(has(kBss, 500) && has(kBss, 1) && !has(kBss, 64) && has(kBss, 63) && has(kBss, 2),
         "the oldest goes, ties in table order");
  Window(table, 3000, {{Station(2000)}});
  s = Snap(table, 3000);
  Expect(s.summary.evicted == 2 && s.transmitter_count == 64 && !has(kTx, 1064), "counted");

  // Expired entries are reused without counting.
  Window(table, 400000, {{Beacon(600)}, {Station(3000)}});
  s = Snap(table, 400000);
  Expect(s.summary.evicted == 2 && s.bss_count == 1 && s.transmitter_count == 1, "reused");
}

void Paging() {
  WifiTable table;
  table.BeginWindow(Report(1000));
  for (uint32_t n = 1; n <= 20; ++n) {
    table.AddRecord(Beacon(n), kAbsent);
    table.AddRecord(Station(1000 + n), kAbsent);
  }
  table.EndWindow({}, true);
  WifiSnapshot s = Snap(table, 1000);
  Expect(s.total_rows == 40 && s.first_row == 0 && s.row_count == kRadioPageRows, "first page");
  s = Snap(table, 1000, {15, std::nullopt});
  Expect(s.first_row == 15 && s.rows[0].key == (WifiKey{kBss, Mac(16)}) &&
             s.rows[5].key == (WifiKey{kTx, Mac(1001)}),
         "a page across both kinds");
  s = Snap(table, 1000, {65535, std::nullopt});
  Expect(s.first_row == 28 && s.row_count == 12 && s.rows[11].key.address == Mac(1020),
         "clamped to the last full page");
  s = Snap(table, 1000, {0, WifiKey{kTx, Mac(1020)}});
  Expect(s.selected && s.selected->key.address == Mac(1020), "selected off the page");
  Expect(!Snap(table, 1000, {0, WifiKey{kBss, Mac(1020)}}).selected, "the kind is part of a key");

  WifiTable small;
  Window(small, 1000, {{Beacon(1)}});
  s = Snap(small, 1000, {5, std::nullopt});
  Expect(s.first_row == 0 && s.row_count == 1, "a short list starts at the top");
}

WindowTotals Totals(uint32_t management, uint32_t control, uint32_t data, uint64_t airtime_us,
                    uint32_t unknown = 0, uint32_t lost = 0, uint32_t malformed = 0) {
  WindowTotals t;
  t.by_type[0] = management;
  t.by_type[1] = control;
  t.by_type[2] = data;
  t.airtime_us = airtime_us;
  t.unknown_airtime = unknown;
  t.lost = lost;
  t.malformed = malformed;
  return t;
}

void Rates() {
  WifiTable table;
  WifiSnapshot s = Snap(table, 1000);
  Expect(!s.summary.rates_valid && !s.summary.lower_bound && s.channel == 0, "nothing yet");
  Window(table, 1000, {}, Totals(41, 82, 205, 20500, 2, 0, 1), true, 1);
  Window(table, 1410, {}, Totals(0, 0, 0, 0), true, 2);
  s = Snap(table, 1500);
  Expect(s.summary.rates_valid && s.management_x10 == 1000 && s.control_x10 == 2000 &&
             s.data_x10 == 5000,
         "rates per observed second, times ten");
  Expect(s.airtime_permille == 50 && s.airtime_unknown == 2 && s.channel == 2, "airtime");
  Expect(s.summary.malformed == 1 && !s.summary.lower_bound, "clean");

  Window(table, 2000, {}, Totals(0, 0, 0, 0, 0, 3), false);
  s = Snap(table, 2000);
  Expect(s.summary.lower_bound && s.summary.dropped == 3, "a lossy window");
  for (uint64_t i = 0; i < WifiTable::kRateWindows - 1; ++i) {
    Window(table, 3000 + 410 * i, {}, Totals(41, 0, 0, 0));
  }
  Expect(Snap(table, 12000).summary.lower_bound, "still inside the period");
  Window(table, 13000, {}, Totals(41, 0, 0, 0));
  s = Snap(table, 13000);
  Expect(!s.summary.lower_bound && s.management_x10 == 2000 && s.summary.dropped == 3,
         "only the last 22 windows; totals stay");

  s = Snap(table, 28000);
  Expect(s.summary.rates_valid && s.management_x10 == 2000, "15 s old still counts");
  s = Snap(table, 28100);
  Expect(!s.summary.rates_valid && s.management_x10 == 0 && !s.summary.lower_bound,
         "no recent window: unknown");

  WifiTable slow;
  slow.BeginWindow(Report(60000, 1, 30000, 60000));
  slow.EndWindow(Totals(30, 0, 0, 0), true);
  Expect(Snap(slow, 200000).summary.rates_valid && Snap(slow, 200000).management_x10 == 10,
         "a long window stays recent for three of its lengths");
}

// A window that turns out ineligible gets no EndWindow.
void NoTrace() {
  WifiTable table;
  Window(table, 1000, {{Beacon(1), Name("a")}}, Totals(1, 0, 0, 100), true, 4);
  const WifiSnapshot before = Snap(table, 2000);
  table.BeginWindow(Report(2000, 11, 10));
  const WifiSnapshot after = Snap(table, 2000);
  Expect(after.channel == 4 && after.management_x10 == before.management_x10 &&
             after.total_rows == 1 && after.rows[0].age_s == before.rows[0].age_s,
         "BeginWindow alone changes nothing");
  table.AddRecord(Beacon(1), kAbsent);
  table.EndWindow({}, true);
  table.AddRecord(Beacon(9), kAbsent);
  table.EndWindow(Totals(100, 0, 0, 0), false);
  const WifiSnapshot s = Snap(table, 2000);
  Expect(s.bss_count == 1 && !s.summary.lower_bound, "nothing is taken outside a window");
}

void ResetAndSaturation() {
  WifiTable table;
  const WindowTotals huge =
      Totals(UINT32_MAX, UINT32_MAX, UINT32_MAX, UINT64_MAX, UINT32_MAX, UINT32_MAX, UINT32_MAX);
  for (int i = 0; i < 2; ++i) {
    Window(table, 1000, {{Record(kData, Mac(1), Mac(2), kGood, -40, UINT32_MAX)}}, huge, false);
  }
  WifiSnapshot s = Snap(table, 1000);
  Expect(s.rows[0].frames == UINT32_MAX && s.summary.dropped == UINT32_MAX &&
             s.summary.malformed == UINT32_MAX,
         "counters saturate");
  Expect(s.management_x10 == UINT32_MAX && s.airtime_permille == UINT16_MAX &&
             s.airtime_unknown == UINT32_MAX,
         "rates saturate");
  Window(table, 1500, {{Record(kData, Mac(3), Mac(2), kGood, -40, UINT32_MAX)}});
  Window(table, 2000, {{Beacon(3)}});
  Expect(Find(Snap(table, 2000), kBss, Mac(3))->frames == UINT32_MAX, "the merge saturates");

  table.BeginWindow(Report(3000));
  table.Reset();
  table.AddRecord(Beacon(1), kAbsent);
  s = Snap(table, 3000);
  Expect(s.total_rows == 0 && !s.summary.rates_valid && !s.summary.lower_bound &&
             s.summary.dropped == 0 && s.summary.malformed == 0 && s.summary.evicted == 0 &&
             s.channel == 0,
         "Reset drops everything, the open window too");
}

void CoverageState() {
  WifiTable table;
  Window(table, 1000, {{Beacon(1)}}, Totals(1, 0, 0, 0));
  for (const RadioState state : {RadioState::kOperatorDisabled, RadioState::kFault,
                                 RadioState::kNoData, RadioState::kGap, RadioState::kObserving}) {
    const WifiSnapshot s = table.Snapshot({}, 1000, Coverage(state));
    Expect(s.summary.state == state && s.total_rows == 1 && s.summary.rates_valid,
           "the state is passed on and the numbers kept");
  }
}

// The receive path as the radio task runs it: raw frames through the parser and
// the window accumulator into the table.
class Pipeline : public RecordConsumer {
 public:
  WifiTable table;

  ParseResult Frame(const Bytes& frame, size_t captured, size_t on_air, bool fcs_valid = true) {
    ObservationSample sample;
    LabelView ssid;
    const ParseResult result =
        ParseWifiFrame(frame.data(), captured, on_air, fcs_valid, sample, ssid);
    if (result == ParseResult::kSample) {
      sample.label = ssid.hidden ? kHiddenLabel : labels_.Intern(ssid.data, ssid.length);
      accumulator_.Add(sample);
    } else if (result == ParseResult::kCountOnly) {
      accumulator_.AddCountOnly(1, 1, 0, 1);
    }
    return result;
  }
  ParseResult Frame(const Bytes& frame) { return Frame(frame, frame.size(), frame.size() + 4); }

  void Open() { accumulator_.Begin(Radio::kWifi, ++window_, 1); }
  bool Close(uint64_t at, uint32_t observed = 205) {
    WindowReport report = Report(at, 6, observed);
    report.window_id = window_;
    report.config_generation = 1;
    table.BeginWindow(report);
    const bool eligible = accumulator_.Finalize(report, *this);
    labels_.Reset();
    return eligible;
  }

  void OnRecord(const ObservationRecord& record, uint64_t, uint64_t) override {
    table.AddRecord(record, labels_.Get(record.label));
  }
  void OnWindow(const WindowReport&, const WindowTotals& totals, bool quiet_ok) override {
    table.EndWindow(totals, quiet_ok);
  }
  void OnConfiguration(uint32_t) override { table.Reset(); }
  void OnFault(Radio) override {}

 private:
  WindowAccumulator accumulator_;
  WindowLabels labels_;
  uint32_t window_ = 0;
};

Bytes Header(uint8_t fc0, uint8_t fc1, const MacAddress& a1, const MacAddress& a2,
             const MacAddress& a3) {
  Bytes f{fc0, fc1, 0, 0};
  for (const MacAddress& a : {a1, a2, a3}) f.insert(f.end(), a.begin(), a.end());
  f.insert(f.end(), 2, 0);
  return f;
}

Bytes BeaconFrame(uint32_t bssid, const Bytes& elements, uint8_t fc0 = 0x80) {
  MacAddress broadcast;
  broadcast.fill(0xff);
  Bytes f = Header(fc0, 0, broadcast, Mac(bssid), Mac(bssid));
  f.insert(f.end(), 12, 0);
  f.insert(f.end(), elements.begin(), elements.end());
  return f;
}

Bytes Ssid(const std::string& name) {
  Bytes e{0, static_cast<uint8_t>(name.size())};
  e.insert(e.end(), name.begin(), name.end());
  return e;
}

void Frames() {
  Pipeline p;
  const std::string longest(32, 's');
  p.Open();
  p.Frame(BeaconFrame(1, Ssid("twin")));
  p.Frame(BeaconFrame(2, Ssid("twin")));
  p.Frame(BeaconFrame(3, Ssid(longest), 0x50));
  p.Frame(BeaconFrame(4, Ssid("")));
  p.Frame(BeaconFrame(5, Bytes{0, 9, 'x'}));  // malformed element list
  Bytes ack{0xd4, 0, 0, 0}, cts{0xc4, 0, 0, 0};
  for (Bytes* f : {&ack, &cts}) {
    const MacAddress to = Mac(50);
    f->insert(f->end(), to.begin(), to.end());
    Expect(p.Frame(*f) == ParseResult::kCountOnly, "ACK and CTS");
  }
  Bytes four = Header(0x88, 0x03, Mac(60), Mac(61), Mac(62));  // QoS data, ToDS+FromDS
  four.insert(four.end(), 8, 0);                               // fourth address and QoS control
  p.Frame(four);
  // Metadata only, and a frame cut short of its header.
  Expect(p.Frame(four, 0, 100) == ParseResult::kRejected, "metadata only");
  Expect(p.Frame(Header(0x08, 0, Mac(70), Mac(71), Mac(72)), 24, 27) == ParseResult::kRejected,
         "on-air length without room for the FCS");
  p.Frame(Header(0x08, 0, Mac(80), Mac(81), Mac(82)), 24, 28, false);  // FCS not checked
  // One station asking for bandwidth with the group bit, and not.
  Bytes rts{0xb4, 0, 0, 0};
  for (const MacAddress& a : {Mac(1), Mac(90)}) rts.insert(rts.end(), a.begin(), a.end());
  p.Frame(rts);
  rts[10] |= 0x01;
  p.Frame(rts);
  Expect(p.Close(1000), "eligible");

  const WifiSnapshot s = Snap(p.table, 1000);
  Expect(s.bss_count == 4, "two twins, the probe response and the hidden one");
  Expect(Label(*Find(s, kBss, Mac(1))) == "twin" && Label(*Find(s, kBss, Mac(2))) == "twin",
         "identical SSIDs");
  Expect(Label(*Find(s, kBss, Mac(3))) == longest, "32-byte SSID");
  Expect(Label(*Find(s, kBss, Mac(4))) == "<hidden>", "hidden SSID");
  Expect(s.summary.malformed == 1, "the malformed list is counted");
  Expect(s.transmitter_count == 3, "the malformed beacon, the QoS sender and the RTS sender");
  const WifiRow* rts_sender = Find(s, kTx, Mac(90));
  Expect(rts_sender != nullptr && rts_sender->frames == 2, "one station, not two");
  const WifiRow* qos = Find(s, kTx, Mac(61));
  Expect(qos != nullptr && !qos->has_bssid, "four addresses name no BSSID");
  // 5 management, 2 counted-only and 2 RTS control, 2 data.
  Expect(s.management_x10 == 243 && s.control_x10 == 195 && s.data_x10 == 97, "rates");

  p.Open();
  p.Frame(BeaconFrame(100, Ssid("late")));
  Expect(!p.Close(2000, 102), "102 of 205 ms is a gap");
  Expect(Snap(p.table, 2000).bss_count == 4, "and leaves nothing");
  p.Open();
  p.Frame(BeaconFrame(100, Ssid("late")));
  Expect(p.Close(3000, 103), "103 of 205 ms is eligible");
  Expect(Snap(p.table, 3000).bss_count == 5, "and is taken");
}

}  // namespace

int main() {
  Membership();
  Labels();
  BssAndTransmitter();
  Rssi();
  Expiry();
  Eviction();
  Paging();
  Rates();
  NoTrace();
  ResetAndSaturation();
  CoverageState();
  Frames();
  if (failures != 0) {
    std::fprintf(stderr, "wifi_observation tests: %d failure(s)\n", failures);
    return 1;
  }
  std::puts("wifi_observation tests: ok");
  return 0;
}
