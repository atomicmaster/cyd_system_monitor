// SPDX-License-Identifier: GPL-3.0-only
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <memory>
#include <optional>
#include <sstream>
#include <string>

#include "../../fixtures/ble_observation.hpp"
#include "../expect.hpp"
#include "firmware/domain/ble_observation.hpp"
#include "firmware/domain/label_arena.hpp"
#include "scenarios.hpp"

namespace simulator::scenarios {
namespace {

namespace domain = firmware::domain;
namespace fixtures = simulator::fixtures;

const char* KindName(domain::BleAddressKind kind) {
  constexpr const char* kNames[] = {"public", "non-resolvable", "resolvable", "static", "reserved"};
  return kNames[static_cast<size_t>(kind)];
}

const char* FormatName(domain::BleFormat format) {
  constexpr const char* kNames[] = {"-",
                                    "iBeacon",
                                    "Eddystone-UID",
                                    "Eddystone-URL",
                                    "Eddystone-TLM",
                                    "Eddystone-incomplete",
                                    "Find My-pattern"};
  return kNames[static_cast<size_t>(format)];
}

std::string Hex(const uint8_t* bytes, size_t size, const char* separator = "") {
  std::string out;
  char part[3];
  for (size_t i = 0; i < size; ++i) {
    std::snprintf(part, sizeof part, "%02x", bytes[i]);
    if (i != 0) out += separator;
    out += part;
  }
  return out;
}

void PrintRow(std::ostream& out, const domain::BleRow& row) {
  out << "  " << Hex(row.key.address.data(), row.key.address.size(), ":") << " "
      << KindName(row.key.kind)
      << " rssi=" << (row.rssi_valid ? std::to_string(row.rssi_dbm) : std::string("unavailable"))
      << " type=" << int{row.advertising_type} << " company="
      << (row.has_company ? Hex(std::array<uint8_t, 2>{static_cast<uint8_t>(row.company_id >> 8),
                                                       static_cast<uint8_t>(row.company_id)}
                                    .data(),
                                2)
                          : std::string("-"))
      << " label=" << FormatName(row.format) << " age=" << row.age_s << "s reports=" << row.reports
      << "\n";
}

void PrintDetail(std::ostream& out, const domain::BleDetail& detail) {
  out << "  detail flags=" << (detail.has_flags ? Hex(&detail.flags, 1) : std::string("-"))
      << " uuids=";
  if (detail.uuid_count == 0) out << "-";
  for (size_t i = 0; i < detail.uuid_count; ++i) {
    out << (i == 0 ? "" : ",") << Hex(detail.uuids[i].bytes.data(), detail.uuids[i].size);
  }
  if (detail.uuids_incomplete) out << " (incomplete)";
  if (detail.row.format == domain::BleFormat::kIBeacon) {
    out << " beacon=" << Hex(detail.beacon_uuid.data(), detail.beacon_uuid.size())
        << " major=" << detail.beacon_major << " minor=" << detail.beacon_minor
        << " power=" << int{detail.beacon_power_dbm};
  }
  out << "\n";
}

// The radio task's part, as the integrator drives it, over scripted packets.
class Radio : public domain::RecordConsumer {
 public:
  domain::BleTable table;
  uint64_t now = 1000;
  size_t records = 0;

  void Begin() {
    accumulator_.Begin(domain::Radio::kBle, ++window_id_, 1);
    labels_.Reset();
  }
  // Returns whether the packet was accepted; a truncated one yields nothing.
  bool Receive(const fixtures::Bytes& packet) {
    return domain::hci::Parse(packet.data(), packet.size(), &Radio::OnReport, this).kind ==
           domain::hci::Kind::kAdvertising;
  }
  void Lose(domain::LossKind kind, uint32_t count) { accumulator_.MarkLoss(kind, count); }
  bool End(uint32_t observed_ms = 205) {
    domain::WindowReport report =
        domain::CompletedReport({domain::Radio::kBle, 0, now, 205}, observed_ms);
    report.window_id = window_id_;
    report.config_generation = 1;
    records = 0;
    table.BeginWindow(report);
    const bool eligible = accumulator_.Finalize(report, *this);
    now = report.completed_ms;
    return eligible;
  }
  void Window(const std::vector<fixtures::Advertisement>& reports) {
    Begin();
    Receive(fixtures::Packet(reports));
    End();
  }
  domain::BleSnapshot Read(const domain::BleQuery& query = {}) const {
    domain::RadioCoverageView coverage;
    coverage.state = domain::RadioState::kObserving;
    return table.Snapshot(query, now, coverage);
  }

  void OnRecord(const domain::ObservationRecord& record, uint64_t, uint64_t) override {
    ++records;
    table.AddRecord(record, labels_.Get(record.label));
  }
  void OnWindow(const domain::WindowReport&, const domain::WindowTotals& totals,
                bool quiet_ok) override {
    table.EndWindow(totals, quiet_ok);
  }
  void OnConfiguration(uint32_t) override { table.Reset(); }
  void OnFault(domain::Radio) override {}

 private:
  static void OnReport(const domain::hci::Report& report, void* context) {
    auto* self = static_cast<Radio*>(context);
    const auto extracted = domain::ExtractBleReport(report);
    if (!extracted) return;
    domain::ObservationSample sample = extracted->sample;
    const domain::LabelView label = extracted->label();
    sample.label =
        label.length == 0 ? domain::kNoLabel : self->labels_.Intern(label.data, label.length);
    self->accumulator_.Add(sample);
  }

  domain::WindowAccumulator accumulator_;
  domain::WindowLabels labels_;
  uint32_t window_id_ = 0;
};

}  // namespace

int RunBleObservation() {
  ScenarioResult result;
  std::ostringstream transcript;
  auto radio = std::make_unique<Radio>();

  const auto show = [&](const char* label) {
    const domain::BleSnapshot s = radio->Read();
    transcript << label << " @" << radio->now << " | rate_x10="
               << (s.summary.rates_valid ? std::to_string(s.advertisements_x10) : "unknown")
               << (s.summary.lower_bound ? " lower-bound" : "") << " dropped=" << s.summary.dropped
               << " malformed=" << s.summary.malformed << " evicted=" << s.summary.evicted
               << " transmitters=" << s.transmitter_count << "\n";
    for (size_t i = 0; i < s.row_count; ++i) PrintRow(transcript, s.rows[i]);
  };
  const auto select = [&](uint8_t address_type, const domain::MacAddress& hci_order) {
    const domain::BleKey key{
        domain::BleAddressKindOf(address_type, hci_order),
        {hci_order[5], hci_order[4], hci_order[3], hci_order[2], hci_order[1], hci_order[0]}};
    const auto selected = radio->Read({0, key}).selected;
    result.Expect(selected.has_value(), "the selected transmitter is present");
    if (!selected) return;
    PrintRow(transcript, selected->row);
    PrintDetail(transcript, *selected);
  };

  // One packet, three identical reports; the same bytes as public and random.
  const domain::MacAddress kShared{0x66, 0x55, 0x44, 0x33, 0x22, 0xc1};
  const fixtures::Advertisement plain{kShared, 0, fixtures::kFlags, -48, 0};
  radio->Window({plain, plain, plain});
  result.Expect(radio->records == 1, "three identical reports are one record");
  show("multi-report");
  radio->Window({plain,
                 {kShared, 1, {}, -52, 3},
                 {{1, 0, 0, 0, 0, 0x01}, 1, {}, -70, 2},
                 {{2, 0, 0, 0, 0, 0x41}, 1, {}, -71, 2},
                 {{3, 0, 0, 0, 0, 0x81}, 1, {}, -72, 2}});
  show("address-types");

  radio->table.Reset();
  const auto at = [](uint8_t n) { return domain::MacAddress{n, 0, 0, 0, 0, 0xc0}; };
  radio->Window({{at(1), 1, fixtures::Join({fixtures::kFlags, fixtures::kIBeacon}), -40},
                 {at(2), 1, fixtures::kEddystoneUid, -41},
                 {at(3), 1, fixtures::kEddystoneUrl, -42},
                 {at(4), 1, fixtures::kEddystoneTlm, -43}});
  radio->Window({{at(5), 1, fixtures::kEddystoneShort, -44},
                 {at(6), 1, fixtures::kFindMyPattern, -45},
                 {at(7), 1, fixtures::kAppleNearMiss, -46}});
  show("signatures");
  select(1, at(1));
  select(1, at(2));

  radio->table.Reset();
  radio->Begin();
  radio->Receive(fixtures::Packet({{at(8), 1, {}, 127, 1},
                                   {at(9), 1, fixtures::kTruncatedStructure, -50},
                                   {at(10), 1, fixtures::kFiveUuids, -55},
                                   {at(11), 1, fixtures::kFlags, -50, 4}}));
  fixtures::Bytes cut = fixtures::Packet({{at(12), 1, fixtures::kFlags, -30}});
  cut.pop_back();
  cut[2] = static_cast<uint8_t>(cut.size() - 3);
  result.Expect(!radio->Receive(cut), "a truncated HCI report is rejected entirely");
  radio->End();
  show("ad-boundaries");
  select(1, at(10));

  radio->table.Reset();
  radio->Begin();
  radio->Receive(fixtures::Packet({{at(1), 1, fixtures::kFlags, -50}}));
  result.Expect(!radio->End(102), "102 of 205 ms is a gap");
  show("observed-102ms");
  radio->Begin();
  radio->Receive(fixtures::Packet({{at(1), 1, fixtures::kFlags, -50}}));
  result.Expect(radio->End(103), "103 of 205 ms is eligible");
  show("observed-103ms");
  radio->Begin();
  radio->Lose(domain::LossKind::kHciPacket, 0);
  radio->End();
  show("overflow-without-reports");
  radio->Begin();
  radio->Lose(domain::LossKind::kRing, 3);
  radio->End();
  show("ring-loss");

  radio->now += domain::BleTable::kExpiryMs - 1000;
  show("nearly-expired");
  radio->now += 1000;
  show("expired");

  radio->table.Reset();
  show("reset");

  const std::string path = std::string(CYD_SIMULATOR_SCENARIO_DIR) + "/ble-observation.expected";
  if (std::getenv("CYD_UPDATE_EXPECTED") != nullptr) {
    std::ofstream(path, std::ios::binary) << transcript.str();
  }
  std::ifstream expected_file(path);
  std::stringstream expected;
  expected << expected_file.rdbuf();
  result.Expect(expected.str() == transcript.str(),
                "the transcript matches simulator/scenarios/ble-observation.expected "
                "(CYD_UPDATE_EXPECTED=1 regenerates it)");
  return result.Finish("simulator ble-observation");
}

}  // namespace simulator::scenarios
