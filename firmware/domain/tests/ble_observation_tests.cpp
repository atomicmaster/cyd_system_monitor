// SPDX-License-Identifier: Apache-2.0
// The BLE transmitter table behind BleSnapshot, fed as the radio task feeds it
// (TB11).
#include <cstdint>
#include <cstdio>
#include <memory>
#include <source_location>
#include <vector>
#ifdef _MSC_VER
#include <crtdbg.h>

#include <cstdlib>
#endif

#include "firmware/domain/ble_observation.hpp"
#include "firmware/domain/label_arena.hpp"

using namespace firmware::domain;

namespace {

int failures = 0;

void Expect(bool condition, const char* what) {
  if (!condition) {
    std::fprintf(stderr, "FAIL: %s\n", what);
    ++failures;
  }
}

using Bytes = std::vector<uint8_t>;

struct Sent {
  MacAddress address{};  // HCI order
  uint8_t address_type = 0;
  Bytes data{};
  int8_t rssi = -60;
  uint8_t event_type = 0;
};

MacAddress Mac(uint32_t n) {
  return {static_cast<uint8_t>(n), static_cast<uint8_t>(n >> 8), 0, 0, 0, 0xc0};
}
// The same address as BleKey writes it.
MacAddress Written(const MacAddress& a) { return {a[5], a[4], a[3], a[2], a[1], a[0]}; }

Bytes Company(uint16_t id) {
  return {3, 0xff, static_cast<uint8_t>(id), static_cast<uint8_t>(id >> 8)};
}
Bytes IBeacon(uint8_t mark) {
  Bytes v{26, 0xff, 0x4c, 0x00, 0x02, 0x15};
  v.insert(v.end(), 16, mark);
  v.insert(v.end(), {0, 1, 0, 2, 0xc5});
  return v;
}

struct Rig : RecordConsumer {
  WindowAccumulator accumulator;
  WindowLabels labels;
  BleTable table;
  uint64_t now = 1000;
  uint32_t window_id = 0;
  bool quiet = false;
  std::vector<uint32_t> counts;

  void OnRecord(const ObservationRecord& record, uint64_t, uint64_t) override {
    counts.push_back(record.count);
    table.AddRecord(record, labels.Get(record.label));
  }
  void OnWindow(const WindowReport&, const WindowTotals& totals, bool quiet_ok) override {
    quiet = quiet_ok;
    table.EndWindow(totals, quiet_ok);
  }

  void Begin() {
    accumulator.Begin(Radio::kBle, ++window_id, 1);
    labels.Reset();
  }
  void Add(const Sent& sent) {
    hci::Report report{sent.event_type,  sent.address_type,
                       sent.address,     static_cast<uint8_t>(sent.data.size()),
                       sent.data.data(), sent.rssi};
    const auto extracted = ExtractBleReport(report);
    if (!extracted) return;
    ObservationSample sample = extracted->sample;
    const LabelView label = extracted->label();
    sample.label = label.length == 0 ? kNoLabel : labels.Intern(label.data, label.length);
    accumulator.Add(sample);
  }
  WindowReport Report(uint32_t observed = 205, uint32_t drops = 0) {
    WindowReport report = CompletedReport({Radio::kBle, 0, now, 205}, observed, drops);
    report.window_id = window_id;
    report.config_generation = 1;
    return report;
  }
  bool End(const WindowReport& report) {
    counts.clear();
    table.BeginWindow(report);
    const bool eligible = accumulator.Finalize(report, *this);
    now = report.completed_ms;
    return eligible;
  }
  bool End(uint32_t observed = 205, uint32_t drops = 0) { return End(Report(observed, drops)); }
  void Window(const std::vector<Sent>& sent) {
    Begin();
    for (const Sent& s : sent) Add(s);
    End();
  }
  // Straight into the table, past the 1,024 B of labels one window can carry.
  void Direct(const std::vector<Sent>& sent) {
    table.BeginWindow(Report());
    for (const Sent& s : sent) {
      const auto extracted =
          ExtractBleReport({s.event_type, s.address_type, s.address,
                            static_cast<uint8_t>(s.data.size()), s.data.data(), s.rssi});
      if (!extracted) continue;
      ObservationRecord record;
      record.count = 1;
      record.transmitter = extracted->sample.transmitter;
      record.frame_class = extracted->sample.frame_class;
      record.flags = extracted->sample.flags;
      record.last_rssi = extracted->sample.rssi;
      table.AddRecord(record, extracted->label());
    }
    table.EndWindow({}, true);
    now += 205;
  }
  BleSnapshot Read(const BleQuery& query = {}, uint64_t later_ms = 0) const {
    RadioCoverageView coverage;
    coverage.state = RadioState::kObserving;
    return table.Snapshot(query, now + later_ms, coverage);
  }
};

std::unique_ptr<Rig> NewRig() { return std::make_unique<Rig>(); }

BleKey Key(BleAddressKind kind, const MacAddress& hci_order) { return {kind, Written(hci_order)}; }

std::optional<BleDetail> Select(const Rig& rig, const BleKey& key) {
  return rig.Read({0, key}).selected;
}

// The entry that must be there; a missing one fails here and reads as empty.
BleDetail Must(const Rig& rig, const BleKey& key,
               std::source_location at = std::source_location::current()) {
  const auto detail = Select(rig, key);
  if (!detail) {
    std::fprintf(stderr, "FAIL: line %u: no such entry\n", at.line());
    ++failures;
  }
  return detail.value_or(BleDetail{});
}

// fixture ble-multi-report
void Folding() {
  auto rig = NewRig();
  rig->Begin();
  for (int i = 0; i < 3; ++i) rig->Add({Mac(1), 0, Company(7), -50});
  rig->End();
  Expect(rig->counts == std::vector<uint32_t>{3}, "three identical reports are one record of 3");
  const BleSnapshot s = rig->Read();
  Expect(s.total_rows == 1 && s.row_count == 1 && s.rows[0].reports == 3 && s.rows[0].has_company &&
             s.rows[0].company_id == 7 && s.rows[0].rssi_dbm == -50 &&
             s.rows[0].key.address == Written(Mac(1)) && s.transmitter_count == 1,
         "every repeat counts");
  Expect(s.summary.rates_valid && s.advertisements_x10 == 3 * 10000 / 205 &&
             !s.summary.lower_bound && s.summary.state == RadioState::kObserving,
         "the rate per observed second");
}

// fixture ble-address-types
void AddressTypes() {
  auto rig = NewRig();
  const MacAddress same{1, 2, 3, 4, 5, 0xc0};
  rig->Window({{same, 0}, {same, 1}});
  Expect(rig->Read().total_rows == 2, "the same bytes as public and random are two entries");
  Expect(Select(*rig, Key(BleAddressKind::kPublic, same)).has_value() &&
             Select(*rig, Key(BleAddressKind::kStatic, same)).has_value(),
         "each selectable by its key");
  Expect(rig->Read().rows[0].key.kind == BleAddressKind::kPublic, "ties: public before random");

  auto other = NewRig();
  std::vector<Sent> sent;
  for (uint8_t high = 0; high < 4; ++high) {
    sent.push_back({{1, 2, 3, 4, 5, static_cast<uint8_t>(high << 6)}, 1});
  }
  other->Window(sent);
  const BleSnapshot s = other->Read();
  int churn = 0;
  for (size_t i = 0; i < s.row_count; ++i) churn += CountsForChurn(s.rows[i].key.kind) ? 1 : 0;
  Expect(s.total_rows == 4 && churn == 3, "reserved stays visible");
}

// fixture ble-ad-boundaries
void Boundaries() {
  auto rig = NewRig();
  rig->Window({{Mac(1), 0, {}, 127, 1}});
  BleSnapshot s = rig->Read();
  Expect(s.total_rows == 1 && s.rows[0].reports == 1 && !s.rows[0].rssi_valid &&
             s.rows[0].rssi_dbm == 0 && s.rows[0].advertising_type == 1,
         "an empty directed report counts one; 127 is unavailable");

  rig->table.Reset();
  rig->Window({{Mac(2), 0, {5, 0xff}}});
  s = rig->Read();
  Expect(s.total_rows == 0 && s.summary.malformed == 1 && s.advertisements_x10 == 0 &&
             s.summary.rates_valid,
         "malformed AD counts zero and is counted as malformed");

  rig->table.Reset();
  rig->Window({{Mac(3), 0, {}, -60, 4}});
  Expect(rig->Read().total_rows == 0, "a scan response is not counted");

  rig->table.Reset();
  rig->Window({{Mac(4), 0, {11, 0x03, 1, 0, 2, 0, 3, 0, 4, 0, 5, 0}}});
  const auto detail = Must(*rig, Key(BleAddressKind::kPublic, Mac(4)));
  Expect(detail.uuid_count == 4 && detail.uuids_incomplete && detail.uuids[3].bytes[1] == 4 &&
             detail.row.reports == 1,
         "five UUIDs keep four, flag overflow and count one report");
}

void Signals() {
  auto rig = NewRig();
  rig->Window({{Mac(1), 0, {}, -70},
               {Mac(2), 0, {}, 127},
               {Mac(3), 0, {}, -30},
               {Mac(4), 0, {}, -70},
               {Mac(5), 0, {}, -128}});
  const BleSnapshot s = rig->Read();
  const uint32_t order[] = {3, 1, 4, 5, 2};
  for (size_t i = 0; i < 5; ++i) {
    Expect(s.rows[i].key.address == Written(Mac(order[i])), "strongest first, unavailable last");
  }
  rig->Window({{Mac(3), 0, {}, 127}});
  const auto kept = Must(*rig, Key(BleAddressKind::kPublic, Mac(3)));
  Expect(kept.row.rssi_valid && kept.row.rssi_dbm == -30,
         "an unavailable reading keeps the last valid one");
}

// fixture ble-window-loss
void WindowLoss() {
  auto rig = NewRig();
  rig->Begin();
  rig->Add({Mac(1)});
  Expect(!rig->End(102), "102 of 205 ms is a gap");
  Expect(rig->Read().total_rows == 0 && !rig->Read().summary.rates_valid, "and yields nothing");
  rig->Begin();
  rig->Add({Mac(1)});
  Expect(rig->End(103) && rig->quiet && rig->Read().total_rows == 1, "103 ms is eligible");

  // A missing report: nothing is folded in, and a BeginWindow alone leaves no trace.
  const BleSnapshot before = rig->Read();
  WindowReport late = rig->Report();
  late.completed_ms += 1'000'000;
  rig->Begin();
  rig->Add({Mac(2)});
  rig->table.BeginWindow(late);
  const BleSnapshot after = rig->Read();
  Expect(after.total_rows == before.total_rows &&
             after.advertisements_x10 == before.advertisements_x10 &&
             after.rows[0].age_s == before.rows[0].age_s,
         "a window without EndWindow leaves no trace");

  rig->table.Reset();
  rig->Begin();
  for (uint32_t i = 0; i < 129; ++i) rig->Add({Mac(i)});
  rig->End();
  Expect(!rig->quiet && rig->Read().summary.lower_bound, "a 129th key is a lower bound");

  for (const LossKind kind : {LossKind::kRing, LossKind::kHciPacket, LossKind::kLate}) {
    rig->table.Reset();
    rig->Begin();
    rig->accumulator.MarkLoss(kind, kind == LossKind::kRing ? 2 : 0);
    rig->End();
    const BleSnapshot s = rig->Read();
    Expect(!rig->quiet && s.summary.lower_bound && s.total_rows == 0 &&
               s.summary.dropped == (kind == LossKind::kRing ? 2u : 0u),
           "loss marks the window even with no reports; unknown sizes are not counts");
  }
  // Only the recent windows decide the lower bound.
  for (size_t i = 0; i < BleTable::kRateWindows; ++i) rig->Window({});
  Expect(!rig->Read().summary.lower_bound, "a clean period is exact again");

  rig->table.Reset();
  rig->Begin();
  rig->Add({Mac(1)});
  WindowReport other = rig->Report();
  other.config_generation = 2;
  Expect(!rig->End(other) && rig->Read().total_rows == 0, "another generation is discarded");
}

void Rates() {
  auto rig = NewRig();
  Expect(!rig->Read().summary.rates_valid, "no window yet: unknown, not zero");
  for (size_t i = 0; i < BleTable::kRateWindows; ++i) rig->Window({{Mac(1)}, {Mac(1)}});
  Expect(rig->Read().advertisements_x10 == 2 * 10000 / 205, "a steady rate");
  for (size_t i = 0; i < BleTable::kRateWindows; ++i) rig->Window({});
  Expect(rig->Read().summary.rates_valid && rig->Read().advertisements_x10 == 0,
         "only the last windows count, and an observed zero is zero");
  Expect(rig->Read({}, BleTable::kRateHorizonMs).summary.rates_valid &&
             !rig->Read({}, BleTable::kRateHorizonMs + 1).summary.rates_valid,
         "old windows give no rate");
}

void Expiry() {
  auto rig = NewRig();
  rig->now = (uint64_t{1} << 32) - 100'000;  // across the stored low bits
  rig->Window({{Mac(1)}});
  Expect(rig->Read({}, BleTable::kExpiryMs - 1).total_rows == 1 &&
             rig->Read({}, BleTable::kExpiryMs - 1).rows[0].age_s == 299,
         "just inside five minutes");
  Expect(rig->Read({}, BleTable::kExpiryMs).total_rows == 0 &&
             !rig->Read({0, Key(BleAddressKind::kPublic, Mac(1))}, BleTable::kExpiryMs).selected,
         "expired at five minutes, selection too");
  rig->now += BleTable::kExpiryMs - 300;
  rig->Window({{Mac(2)}});
  Expect(rig->Read().total_rows == 2, "still held");
  rig->now += 200;
  rig->Window({{Mac(1)}});
  const auto back = Must(*rig, Key(BleAddressKind::kPublic, Mac(1)));
  Expect(back.row.reports == 1, "a returning transmitter starts again");
}

void Eviction() {
  auto rig = NewRig();
  for (uint32_t i = 1; i <= 64; ++i) rig->Window({{Mac(i)}});
  rig->Window({{Mac(1)}});  // 2 is now the least recently seen
  rig->Window({{Mac(100)}});
  BleSnapshot s = rig->Read();
  Expect(s.total_rows == 64 && s.summary.evicted == 1, "a full table evicts and counts");
  Expect(!Select(*rig, Key(BleAddressKind::kPublic, Mac(2))) &&
             Select(*rig, Key(BleAddressKind::kPublic, Mac(1))),
         "the least recently seen goes");

  // Seen in the same window: the lowest address goes, public before random.
  auto tie = NewRig();
  std::vector<Sent> sent;
  for (uint32_t i = 1; i <= 63; ++i) sent.push_back({Mac(i + 1)});
  sent.push_back({Mac(1), 1});
  tie->Window(sent);
  tie->Window({{Mac(200)}});
  Expect(!Select(*tie, Key(BleAddressKind::kStatic, Mac(1))) &&
             Select(*tie, Key(BleAddressKind::kPublic, Mac(2))),
         "tie by address");
}

void Paging() {
  auto rig = NewRig();
  for (uint32_t i = 1; i <= 30; ++i) {
    rig->Window({{Mac(i), 0, {}, static_cast<int8_t>(-static_cast<int>(i))}});
  }
  BleSnapshot s = rig->Read();
  Expect(s.first_row == 0 && s.row_count == 12 && s.total_rows == 30 && !s.selected, "first page");
  s = rig->Read({12, std::nullopt});
  Expect(s.first_row == 12 && s.rows[0].rssi_dbm == -13, "a later page");
  s = rig->Read({65535, Key(BleAddressKind::kPublic, Mac(2))});
  Expect(s.first_row == 18 && s.row_count == 12 && s.rows[11].rssi_dbm == -30, "clamped");
  Expect(s.selected && s.selected->row.rssi_dbm == -2, "a selection outside the page");
  Expect(!rig->Read({0, Key(BleAddressKind::kStatic, Mac(2))}).selected, "kind is part of the key");
}

void Details() {
  auto rig = NewRig();
  Bytes data{2, 0x01, 0x06};
  const Bytes beacon = IBeacon(0x5a);
  data.insert(data.end(), beacon.begin(), beacon.end());
  rig->Window({{Mac(1), 0, data}});
  const BleKey key = Key(BleAddressKind::kPublic, Mac(1));
  auto detail = Must(*rig, key);
  Expect(detail.has_flags && detail.flags == 6 && detail.row.format == BleFormat::kIBeacon &&
             detail.row.company_id == 0x004c && detail.beacon_uuid[15] == 0x5a &&
             detail.beacon_major == 1 && detail.beacon_minor == 2 && detail.beacon_power_dbm == -59,
         "selected iBeacon fields");
  rig->Window({{Mac(1)}});
  Expect(Must(*rig, key).row.format == BleFormat::kIBeacon,
         "an empty advertisement changes nothing");
  rig->Window({{Mac(1), 0, Company(9)}});
  detail = Must(*rig, key);
  Expect(detail.row.format == BleFormat::kNone && detail.row.company_id == 9 && !detail.has_flags &&
             detail.beacon_major == 0 && !detail.uuids_incomplete,
         "a newer advertisement replaces the fields");
}

void FullPool() {
  auto rig = NewRig();
  // 25 bytes of pool each: 61 fit in 1,536.
  const Bytes beacon = IBeacon(1);
  for (uint32_t i = 1; i <= 61; ++i) rig->Window({{Mac(i), 0, beacon}});
  Expect(rig->table.details_dropped() == 0, "61 fit");
  rig->Window({{Mac(62), 0, beacon}});
  Expect(rig->table.details_dropped() == 1 && rig->Read().total_rows == 62,
         "the 62nd takes a detail, not a transmitter");
  auto oldest = Must(*rig, Key(BleAddressKind::kPublic, Mac(1)));
  auto newest = Must(*rig, Key(BleAddressKind::kPublic, Mac(62)));
  Expect(oldest.row.format == BleFormat::kNone && oldest.row.has_company &&
             oldest.beacon_uuid[0] == 0 && newest.beacon_uuid[0] == 1,
         "the least recently seen loses its detail and the label that needs it");
  Expect(Must(*rig, Key(BleAddressKind::kPublic, Mac(2))).beacon_uuid[0] == 1,
         "the others keep theirs");

  // Within one window nobody is robbed: the newcomer goes without.
  auto crowd = NewRig();
  std::vector<Sent> sent;
  for (uint32_t i = 1; i <= 64; ++i) sent.push_back({Mac(i), 0, IBeacon(static_cast<uint8_t>(i))});
  crowd->Direct(sent);
  const uint32_t first = crowd->table.details_dropped();
  Expect(first > 0 && crowd->Read().total_rows == 64, "a crowd larger than the pool");
  Expect(Must(*crowd, Key(BleAddressKind::kPublic, Mac(1))).beacon_uuid[0] == 1,
         "the first holder keeps its detail");

  // A lost UUID list reads as incomplete, never as complete and empty.
  crowd->Window({{Mac(64), 0, {3, 0x03, 0x0a, 0x18}}});
  Expect(Must(*crowd, Key(BleAddressKind::kPublic, Mac(64))).uuid_count == 1,
         "an older detail makes room");
  auto uuids = NewRig();
  Bytes wide{17, 0x07};
  wide.insert(wide.end(), 16, 3);
  sent.back().data = wide;
  uuids->Direct(sent);
  const auto lost = Must(*uuids, Key(BleAddressKind::kPublic, Mac(64)));
  Expect(lost.uuid_count == 0 && lost.uuids_incomplete, "lost UUIDs are flagged");

  // Churn through the pool: entries are freed, moved and reused.
  auto churn = NewRig();
  for (uint32_t i = 0; i < 2000; ++i) {
    const uint32_t who = (i * 37) % 90 + 1;
    Bytes body = i % 3 == 0 ? IBeacon(static_cast<uint8_t>(who))
                            : Bytes{3, 0x03, static_cast<uint8_t>(who), 0};
    churn->Window({{Mac(who), 0, body}});
    const auto now = Must(*churn, Key(BleAddressKind::kPublic, Mac(who)));
    Expect((i % 3 == 0 ? now.beacon_uuid[7] == who : now.uuids[0].bytes[1] == who),
           "a detail survives its neighbours moving");
  }
}

void Reset() {
  auto rig = NewRig();
  rig->Window({{Mac(1), 0, IBeacon(1)}, {Mac(2), 0, {5, 0xff}}});
  rig->table.Reset();
  const BleSnapshot s = rig->Read({0, Key(BleAddressKind::kPublic, Mac(1))});
  Expect(s.total_rows == 0 && !s.selected && !s.summary.rates_valid && s.summary.malformed == 0 &&
             s.summary.dropped == 0 && s.summary.evicted == 0 && rig->table.details_dropped() == 0,
         "a configuration change clears everything");
  rig->now = 10;  // Reset forgets the time base too
  rig->Window({{Mac(3)}});
  Expect(rig->Read().total_rows == 1 && rig->Read().rows[0].age_s == 0, "and it starts again");
}

}  // namespace

int main() {
#ifdef _MSC_VER
  // A failed runtime check reports to stderr instead of waiting in a dialog.
  _CrtSetReportMode(_CRT_ASSERT, _CRTDBG_MODE_FILE);
  _CrtSetReportFile(_CRT_ASSERT, _CRTDBG_FILE_STDERR);
  _set_abort_behavior(0, _WRITE_ABORT_MSG | _CALL_REPORTFAULT);
#endif
  Folding();
  AddressTypes();
  Boundaries();
  Signals();
  WindowLoss();
  Rates();
  Expiry();
  Eviction();
  Paging();
  Details();
  FullPool();
  Reset();
  std::printf("sizeof(BleTable) = %zu\n", sizeof(BleTable));
  if (failures != 0) {
    std::fprintf(stderr, "ble_observation tests: %d failure(s)\n", failures);
    return 1;
  }
  std::puts("ble_observation tests: ok");
  return 0;
}
