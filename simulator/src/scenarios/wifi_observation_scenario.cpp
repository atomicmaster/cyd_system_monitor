// SPDX-License-Identifier: GPL-3.0-only
#include <cstdlib>
#include <fstream>
#include <memory>
#include <sstream>
#include <string>

#include "../../fixtures/wifi_observation.hpp"
#include "../expect.hpp"
#include "firmware/domain/label_arena.hpp"
#include "firmware/domain/wifi_observation.hpp"
#include "scenarios.hpp"

namespace simulator::scenarios {
namespace {

namespace domain = firmware::domain;
namespace air = simulator::fixtures;

// The radio task's side of the handoff, without the radio.
class Receiver : public domain::RecordConsumer {
 public:
  domain::WifiTable table;
  domain::ObservationScheduler scheduler{{.ble_enabled = false}};
  domain::CoverageLedger ledger;
  uint64_t now = 1000;

  // The next window of the plan, hearing `frames` and observing `observed` ms.
  struct Heard {
    air::Frame frame;
    int8_t rssi = -50;
    bool fcs_valid = true;
    uint16_t airtime_us = 500;  // 0 is unknown
  };
  bool Window(const std::vector<Heard>& frames, uint32_t observed = domain::kDefaultWifiDwellMs,
              uint32_t dropped = 0) {
    const domain::Window window = *scheduler.NextWindow(now);
    accumulator_.Begin(window.radio, ++window_id_, 1);
    for (const Heard& heard : frames) Receive(heard);

    domain::WindowReport report = domain::CompletedReport(window, observed, dropped);
    report.window_id = window_id_;
    report.config_generation = 1;
    now = report.completed_ms;
    ledger.Record(report);
    table.BeginWindow(report);
    const bool eligible = accumulator_.Finalize(report, *this);
    labels_.Reset();
    return eligible;
  }

  void OnRecord(const domain::ObservationRecord& record, uint64_t, uint64_t) override {
    table.AddRecord(record, labels_.Get(record.label));
  }
  void OnWindow(const domain::WindowReport&, const domain::WindowTotals& totals,
                bool quiet_ok) override {
    table.EndWindow(totals, quiet_ok);
  }
  void OnConfiguration(uint32_t) override { table.Reset(); }
  void OnFault(domain::Radio) override {}

 private:
  void Receive(const Heard& heard) {
    domain::ObservationSample sample;
    domain::LabelView ssid;
    const auto result =
        domain::ParseWifiFrame(heard.frame.data(), heard.frame.size(), heard.frame.size() + 4,
                               heard.fcs_valid, sample, ssid);
    if (result == domain::ParseResult::kCountOnly) {
      accumulator_.AddCountOnly(1, 1, heard.airtime_us, heard.airtime_us == 0 ? 1 : 0);
    }
    if (result != domain::ParseResult::kSample) return;
    sample.rssi = heard.rssi;
    sample.flags |= domain::kSampleRssi;
    if (heard.airtime_us != 0) {
      sample.airtime_us = heard.airtime_us;
      sample.flags |= domain::kSampleAirtime;
    }
    sample.label = ssid.hidden ? domain::kHiddenLabel : labels_.Intern(ssid.data, ssid.length);
    accumulator_.Add(sample);
  }

  domain::WindowAccumulator accumulator_;
  domain::WindowLabels labels_;
  uint32_t window_id_ = 0;
};

const char* StateName(domain::RadioState state) {
  switch (state) {
    case domain::RadioState::kOperatorDisabled:
      return "disabled";
    case domain::RadioState::kFault:
      return "fault";
    case domain::RadioState::kNoData:
      return "no-data";
    case domain::RadioState::kObserving:
      return "observing";
    case domain::RadioState::kGap:
      return "gap";
  }
  return "?";
}

std::string Address(const domain::MacAddress& address) {
  char text[18];
  std::snprintf(text, sizeof(text), "%02x:%02x:%02x:%02x:%02x:%02x", address[0], address[1],
                address[2], address[3], address[4], address[5]);
  return text;
}

std::string Tenths(uint32_t x10) {
  return std::to_string(x10 / 10) + "." + std::to_string(x10 % 10);
}

void Print(std::ostream& out, const domain::WifiRow& row) {
  const bool bss = row.key.kind == domain::WifiRowKind::kBss;
  out << (bss ? "  bss " : "  tx  ") << Address(row.key.address) << " ch=" << int{row.channel}
      << " rssi=" << (row.rssi_valid ? std::to_string(row.rssi_dbm) : "-") << " age=" << row.age_s
      << "s frames=" << row.frames;
  if (bss) {
    if (row.label_state == domain::LabelState::kHidden) {
      out << " hidden";
    } else if (row.label_state == domain::LabelState::kAbsent) {
      out << " no-name";
    } else {
      out << " \"" << domain::EscapeLabel(std::span(row.label).first(row.label_size)).data()
          << "\"";
    }
  } else if (row.has_bssid) {
    out << " bss=" << Address(row.bssid);
  }
  out << "\n";
}

void Checkpoint(std::ostream& out, const char* name, const Receiver& receiver,
                const domain::WifiQuery& query = {}) {
  const auto view =
      domain::MakeCoverageView(receiver.scheduler, receiver.ledger, receiver.now).wifi;
  const auto s =
      std::make_unique<domain::WifiSnapshot>(receiver.table.Snapshot(query, receiver.now, view));
  out << name << " @" << receiver.now << " " << StateName(s->summary.state)
      << " ch=" << int{s->channel} << " bss=" << s->bss_count << " tx=" << s->transmitter_count
      << "\n";
  if (s->summary.rates_valid) {
    out << "  mgmt=" << Tenths(s->management_x10) << "/s ctrl=" << Tenths(s->control_x10)
        << "/s data=" << Tenths(s->data_x10) << "/s airtime=" << s->airtime_permille
        << "/1000 unknown=" << s->airtime_unknown << (s->summary.lower_bound ? " at-least" : "")
        << "\n";
  } else {
    out << "  rates unknown\n";
  }
  out << "  dropped=" << s->summary.dropped << " malformed=" << s->summary.malformed
      << " evicted=" << s->summary.evicted << "\n";
  if (s->row_count != 0) {
    out << "  rows " << s->first_row << "+" << int{s->row_count} << " of " << s->total_rows << "\n";
  }
  for (size_t i = 0; i < s->row_count; ++i) Print(out, s->rows[i]);
  if (s->selected) {
    out << "  selected:\n";
    Print(out, *s->selected);
  }
}

}  // namespace

int RunWifiObservation() {
  ScenarioResult result;
  std::ostringstream transcript;
  auto receiver = std::make_unique<Receiver>();

  Checkpoint(transcript, "boot", *receiver);

  // Station 20 talks before its access point's first beacon is heard.
  result.Expect(receiver->Window({{air::DataDown(1, 20), -48},
                                  {air::DataUp(20, 1), -60},
                                  {air::Beacon(1, air::Ssid("Example Net")), -48},
                                  {air::Beacon(2, air::Ssid("Example Net")), -70},
                                  {air::Beacon(3, air::Ssid("")), -82},
                                  {air::Ack(20), -48},
                                  {air::ProbeRequest(21), -65, true, 0}}),
                "a full window is eligible");
  Checkpoint(transcript, "first", *receiver);

  // The hidden network answers a probe; a bandwidth-signalling RTS, a deauth,
  // a damaged SSID list and a frame the driver did not check.
  receiver->Window({{air::ProbeResponse(3, air::Ssid("Back\\Room\x01")), -80},
                    {air::Rts(1, 20), -61},
                    {air::Rts(1, 20, true), -62},
                    {air::Deauth(20, 1), -47},
                    {air::Beacon(4, {0, 9, 'x'}), -55},
                    {air::DataUp(22, 1), -40, false}},
                   domain::kDefaultWifiDwellMs, 4);
  Checkpoint(transcript, "second", *receiver,
             {0, domain::WifiKey{domain::WifiRowKind::kBss, air::Station(3)}});

  // A hidden beacon does not erase the name learnt.
  receiver->Window({{air::Beacon(3, air::Ssid("")), -81}});
  Checkpoint(transcript, "hidden-again", *receiver,
             {65535, domain::WifiKey{domain::WifiRowKind::kBss, air::Station(3)}});

  result.Expect(!receiver->Window({{air::Beacon(9, air::Ssid("Lost")), -30}}, 102),
                "102 of 205 ms is not eligible");
  Checkpoint(transcript, "gap", *receiver);

  receiver->now += 60'000;
  Checkpoint(transcript, "silent", *receiver);

  receiver->scheduler.Configure({.wifi_enabled = false});
  Checkpoint(transcript, "disabled", *receiver);

  receiver->scheduler.Configure({.ble_enabled = false});
  receiver->table.Reset();
  Checkpoint(transcript, "reconfigured", *receiver);

  receiver->Window({{air::Beacon(1, air::Ssid("Example Net")), -50}});
  receiver->now += domain::WifiTable::kExpiryMs;
  Checkpoint(transcript, "expired", *receiver,
             {0, domain::WifiKey{domain::WifiRowKind::kBss, air::Station(1)}});

  const std::string path = std::string(CYD_SIMULATOR_SCENARIO_DIR) + "/wifi-observation.expected";
  if (std::getenv("CYD_UPDATE_EXPECTED") != nullptr) {
    std::ofstream(path, std::ios::binary) << transcript.str();
  }
  std::ifstream expected_file(path);
  std::stringstream expected;
  expected << expected_file.rdbuf();
  result.Expect(expected.str() == transcript.str(),
                "the transcript matches simulator/scenarios/wifi-observation.expected "
                "(CYD_UPDATE_EXPECTED=1 regenerates it)");
  if (expected.str() != transcript.str()) std::fputs(transcript.str().c_str(), stderr);
  return result.Finish("simulator wifi-observation");
}

}  // namespace simulator::scenarios
