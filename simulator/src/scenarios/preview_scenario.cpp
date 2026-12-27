// SPDX-License-Identifier: GPL-3.0-only
#include <cstdio>
#include <cstring>
#include <optional>
#include <string>
#include <vector>

#include "../card_scenario.hpp"
#include "../lvgl_env.hpp"
#include "firmware/domain/agents_bar.hpp"
#include "firmware/domain/coverage.hpp"
#include "firmware/domain/cpu_view.hpp"
#include "firmware/domain/link_view.hpp"
#include "firmware/domain/radio_view.hpp"
#include "firmware/ui/ble_screen.hpp"
#include "firmware/ui/system/link/link_screen.hpp"
#include "firmware/ui/wifi_screen.hpp"
#include "scenarios.hpp"

namespace simulator::scenarios {
namespace {

namespace domain = firmware::domain;
namespace proto = cyd::protocol;

constexpr uint64_t kGB = 1000ULL * 1000 * 1000;
constexpr uint64_t kGiB = 1ULL << 30;

// A CPU's logical processors as runs of one kind, in its own order, with a
// repeating mix of idle, light and busy loads.
struct Run {
  uint8_t count;
  proto::CoreKind kind;
};
proto::CoresSnapshot Cores(std::initializer_list<Run> runs) {
  constexpr uint8_t kLoads[] = {52, 20, 77, 11, 59, 2, 30, 39, 14, 96, 28, 8, 34, 0, 27, 19, 71};
  proto::CoresSnapshot cores;
  cores.availability = proto::Availability::kAvailable;
  for (const Run& run : runs) {
    for (uint8_t i = 0; i < run.count; ++i, ++cores.count) {
      cores.load[cores.count] = kLoads[cores.count % std::size(kLoads)];
      cores.kind[cores.count] = run.kind;
    }
  }
  return cores;
}

// Every metric group live, as a busy laptop on WiFi would report it.
proto::SnapshotGroups LiveGroups(std::array<proto::AgentState, proto::kAgentSlots> agents) {
  proto::SnapshotGroups groups;
  groups.ram = proto::RamSnapshot{proto::Availability::kAvailable, 11 * kGiB, 16 * kGiB, 0,
                                  proto::Freshness::kFresh};
  groups.storage =
      proto::StorageSnapshot{proto::Availability::kAvailable, 500 * kGB,  200 * kGB, 0,
                             proto::Availability::kAvailable, 12'300'000, 4'500'000, 0};
  proto::BatterySnapshot battery;
  battery.charge_availability = proto::Availability::kAvailable;
  battery.charge_per_mille = 870;
  battery.state = proto::BatteryState::kDischarging;
  battery.time_remaining_min = 312;
  battery.condition_availability = proto::Availability::kAvailable;
  battery.max_capacity_per_mille = 910;
  battery.condition = proto::BatteryCondition::kNormal;
  battery.cycle_count = 214;
  groups.battery = battery;
  groups.agents = proto::AgentsSnapshot{proto::Availability::kAvailable, 0, agents};
  proto::NetworkSnapshot network;
  network.traffic_availability = proto::Availability::kAvailable;
  network.route_kind = proto::RouteKind::kWifi;
  network.rx_bytes_per_s = 1'200'000;
  network.tx_bytes_per_s = 340'000;
  network.context_availability = proto::AssociationContext::kAvailable;
  network.coverage = proto::WifiCoverage::kObservable;
  network.channel = 6;
  network.ssid = {'H', 'o', 'm', 'e', 'N', 'e', 't'};
  groups.network = network;
  groups.cores = Cores({{16, proto::CoreKind::kPerformance}});
  return groups;
}

class Preview {
 public:
  explicit Preview(lv_obj_t* screen, firmware::ui::system::LinkActions link_actions = {})
      : feed_(clock_, 1),
        ui_(screen, std::move(link_actions), [](const domain::DisplaySettings&) {}, {},
            {.read_radios =
                 [this](bool& wifi, bool& ble) {
                   wifi = wifi_on;
                   ble = ble_on;
                 },
             .set_radio = [](bool, bool) { return true; }}) {
    std::array<uint8_t, proto::kSessionIdBytes> session{};
    for (uint8_t i = 0; i < session.size(); ++i) session[i] = i;
    feed_.StartSession(session);
  }

  void Push(uint64_t ms, uint32_t sequence,
            std::array<proto::AgentState, proto::kAgentSlots> agents = {
                proto::AgentState::kNotRunning, proto::AgentState::kRunning,
                proto::AgentState::kNotRunning, proto::AgentState::kNotRunning,
                proto::AgentState::kNotRunning}) {
    clock_.Set(ms);
    feed_.Push(SnapshotFrame(sequence, LiveGroups(agents)));
  }

  // Pushes explicit groups, for a worst-case reading.
  void PushGroups(uint64_t ms, uint32_t sequence, const proto::SnapshotGroups& groups) {
    clock_.Set(ms);
    feed_.Push(SnapshotFrame(sequence, groups));
  }

  // Renders at `ms`. A non-empty `clock` or `connection` replaces the domain's
  // text, to show a Host-supplied time or a worst-case width.
  void Render(uint64_t ms, const domain::CoverageStatus& coverage,
              const std::string& clock_text = {}, const std::string& connection = {},
              const domain::LinkView& link = {}) {
    clock_.Set(ms);
    feed_.Tick();
    std::vector<domain::MetricCardView> cards;
    for (const auto& card : domain::Cards()) cards.push_back(card.make(feed_.state(), ms));
    auto status = domain::MakeCpuView(feed_.state(), ms);
    if (!clock_text.empty()) status.clock = clock_text;
    if (!connection.empty()) status.connection = connection;
    ui_.Update(status, cards, link, domain::MakeAgentsBar(feed_.state(), ms), coverage);
  }

  firmware::ui::system::LinkScreen& ui() { return ui_; }
  // The radio config the Radios section reads (the board's radio task, here).
  bool wifi_on = true;
  bool ble_on = true;

 private:
  ScriptedClock clock_;
  domain::HostFeed feed_;
  firmware::ui::system::LinkScreen ui_;
};

domain::CoverageStatus Coverage(domain::RadioState wifi, domain::RadioState ble,
                                std::optional<domain::Radio> current, uint8_t channel) {
  domain::CoverageView view;
  view.wifi.state = wifi;
  view.wifi.last_channel = channel;
  view.ble.state = ble;
  view.current = current;
  return domain::MakeCoverageStatus(view);
}

}  // namespace

// Writes the Overview in representative states as BMPs (3x scale) to `dir`,
// for reviewing layout by eye. Not part of `./dev check`.
int RunPreview(const std::string& dir) {
  lv_obj_t* screen = InitLvglHeadless();
  int failures = 0;
  const auto save = [&](const char* name) {
    // Let animations (the 300 ms stale fade) finish so the image shows their end state.
    for (int i = 0; i < 10; ++i) {
      lv_tick_inc(100);
      lv_timer_handler();
    }
    const std::string path = dir + "/" + name + ".bmp";
    lv_mem_monitor_t memory;
    lv_mem_monitor(&memory);
    if (SaveScreenshot(path, 3)) {
      std::printf("wrote %s (LVGL pool %u used, peak %u)\n", path.c_str(),
                  static_cast<unsigned>(memory.total_size - memory.free_size),
                  static_cast<unsigned>(memory.max_used));
    } else {
      std::fprintf(stderr, "preview: could not write %s\n", path.c_str());
      ++failures;
    }
  };
  using domain::Radio;
  using domain::RadioState;
  {
    Preview preview(screen);
    preview.Render(1000, Coverage(RadioState::kNoData, RadioState::kNoData, {}, 0));
    save("1-waiting");
  }
  {
    Preview preview(screen);
    preview.Push(2000, 1);
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM");
    save("2-live");
  }
  {
    Preview preview(screen);
    preview.Push(2000, 1);
    preview.Render(8000, Coverage(RadioState::kObserving, RadioState::kGap, Radio::kBle, 6),
                   "10:42 PM");
    save("3-stale");
  }
  {
    // Wire order [codex, claude, grok, gemini, opencode]: Codex busy, Claude
    // activity unknown, Grok idle, Gemini busy, OpenCode busy.
    Preview preview(screen);
    preview.Push(2000, 1,
                 {proto::AgentState::kBusy, proto::AgentState::kRunning, proto::AgentState::kIdle,
                  proto::AgentState::kBusy, proto::AgentState::kBusy});
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kBle, 6),
                   "22:42");
    save("4-agents-busy-unknown-idle");
    // The busiest Overview (every card, three animated badges) against the
    // board's LVGL pool (firmware/ui/lv_conf.h).
    lv_mem_monitor_t memory;
    lv_mem_monitor(&memory);
    std::printf("LVGL pool: %u of %u bytes used, peak %u\n",
                static_cast<unsigned>(memory.total_size - memory.free_size),
                static_cast<unsigned>(memory.total_size), static_cast<unsigned>(memory.max_used));
  }
  {
    Preview preview(screen);
    domain::LinkView link;
    link.fault = "Incompatible protocol: Host data rejected";
    preview.Render(1000, Coverage(RadioState::kFault, RadioState::kGap, Radio::kWifi, 13),
                   "Time unavailable", "Incompatible", link);
    save("5-status-bar-worst-case");
  }
  {
    // A radio problem: WiFi lost its last window, BLE switched off.
    Preview preview(screen);
    preview.Push(2000, 1);
    preview.Render(2000, Coverage(RadioState::kGap, RadioState::kOperatorDisabled, {}, 9),
                   "10:42 PM");
    save("5b-radio-problem");
  }
  {
    // Host only: both radios off, each slashed.
    Preview preview(screen);
    preview.Push(2000, 1);
    preview.Render(2000,
                   Coverage(RadioState::kOperatorDisabled, RadioState::kOperatorDisabled, {}, 0),
                   "10:42 PM");
    save("5c-host-only");
  }
  {
    Preview preview(screen);
    preview.Push(2000, 1);
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM");
    preview.ui().settings_panel().Show(domain::DisplaySettings{});
    save("6-clock-settings");
  }
  {
    // Settings at Radios; here WiFi is on and BLE off.
    Preview preview(screen);
    preview.Push(2000, 1);
    preview.Render(2000,
                   Coverage(RadioState::kObserving, RadioState::kOperatorDisabled, Radio::kWifi, 6),
                   "10:42 PM");
    preview.ble_on = false;
    preview.ui().settings_panel().Show(domain::DisplaySettings{},
                                       firmware::ui::system::SettingsPanel::Section::kRadios);
    save("6b-radio-settings");
  }
  {
    const auto make_id = [](uint8_t tag) {
      domain::Identity id{};
      id.fill(tag);
      return id;
    };
    const std::vector<domain::ComputerRow> three = {
        {make_id(0x11), "Studio-Mac", true},
        {make_id(0x22), "Workstation-PC", false},
        {make_id(0x33), "MacBook-Air (3333)", false},
    };
    const std::vector<domain::ComputerRow> five = {
        {make_id(0x11), "Studio-Mac", true},          {make_id(0x22), "Workstation-PC", false},
        {make_id(0x33), "MacBook-Air (3333)", false}, {make_id(0x44), "Lab-Desktop", false},
        {make_id(0x55), "Computer 55555555", false},
    };
    const std::vector<domain::LinkDetail> details = {
        {"Supported", "1.0"}, {"Host", "1.0"}, {"Negotiated", "1.0"}};

    // 7-host-link: version rows + tappable Computers row ("3 of 5").
    Preview preview(screen, {.forget = [](const domain::Identity&) { return false; }});
    preview.Push(2000, 1);
    domain::LinkView link;
    link.details = details;
    link.computers = three;
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM", {}, link);
    for (int i = 0; i < 10; ++i) {
      lv_tick_inc(100);
      lv_timer_handler();
    }
    lv_obj_send_event(preview.ui().system().connection_label(), LV_EVENT_CLICKED, nullptr);
    save("7-host-link");

    // 7b-computers: 5 paired computers, first connected.
    link.computers = five;
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM", {}, link);
    lv_obj_send_event(preview.ui().computers_entry_row(), LV_EVENT_CLICKED, nullptr);
    save("7b-computers");

    // 7d-remove-computer: tap a row -> Removing confirmation sheet.
    lv_obj_send_event(preview.ui().sheet_row(1), LV_EVENT_CLICKED, nullptr);
    save("7d-remove-computer");

    // 7e-remove-failed: Remove fails -> "Could not be saved".
    lv_obj_send_event(preview.ui().sheet_remove_button(), LV_EVENT_CLICKED, nullptr);
    save("7e-remove-failed");

    // 7c-computers-empty: empty Computers list.
    lv_obj_send_event(preview.ui().sheet_cancel_button(), LV_EVENT_CLICKED, nullptr);
    lv_timer_handler();
    link.computers.clear();
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM", {}, link);
    save("7c-computers-empty");

    // 7f-computers-longest: 24x'W' and 24x'W' + " (a1b2)", connected and unconnected.
    const std::string wide24(24, 'W');
    link.computers = {
        {make_id(0xa1), wide24 + " (a1b2)", true},
        {make_id(0xb2), wide24 + " (a1b2)", false},
        {make_id(0xc3), wide24, false},
        {make_id(0xd4), "Short", false},
        {make_id(0xe5), "Computer e5e5e5e5", false},
    };
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM", {}, link);
    save("7f-computers-longest");
  }
  {
    const auto make_id = [](uint8_t tag) {
      domain::Identity id{};
      id.fill(tag);
      return id;
    };
    const std::vector<domain::ComputerRow> five = {
        {make_id(0x11), "Studio-Mac", false},         {make_id(0x22), "Workstation-PC", false},
        {make_id(0x33), "MacBook-Air (3333)", false}, {make_id(0x44), "Lab-Desktop", false},
        {make_id(0x55), "Computer 55555555", false},
    };

    Preview preview(screen);
    domain::LinkView link;
    link.prompt = domain::PairingPrompt{1, "Studio-Mac", "317734", false};
    preview.Render(1000, Coverage(RadioState::kNoData, RadioState::kNoData, {}, 0), {}, {}, link);
    save("8-pairing-prompt");

    link.computers = five;
    link.prompt = domain::PairingPrompt{2, "New-Laptop", "654321", true};
    preview.Render(1000, Coverage(RadioState::kNoData, RadioState::kNoData, {}, 0), {}, {}, link);
    save("8b-pairing-full");

    lv_obj_send_event(preview.ui().prompt_primary_button(), LV_EVENT_CLICKED, nullptr);
    save("8c-pairing-choose");

    lv_obj_send_event(preview.ui().prompt_row(4), LV_EVENT_CLICKED, nullptr);
    save("8d-pairing-confirm");

    // Longest names in Confirming: 24x'W' + " (a1b2)".
    const std::string wide24(24, 'W');
    link.computers[4].label = wide24 + " (a1b2)";
    link.prompt->label = wide24 + " (c3d4)";
    preview.Render(1000, Coverage(RadioState::kNoData, RadioState::kNoData, {}, 0), {}, {}, link);
    save("8e-pairing-confirm-longest");
  }
  {
    // Nothing running: five silhouettes, no words.
    Preview preview(screen);
    preview.Push(2000, 1,
                 {proto::AgentState::kNotRunning, proto::AgentState::kNotRunning,
                  proto::AgentState::kNotRunning, proto::AgentState::kNotRunning,
                  proto::AgentState::kNotRunning});
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM");
    save("9-agents-none");
  }
  {
    // The two newest agents running with activity unknown beside silhouettes:
    // Gemini and OpenCode lit, still.
    Preview preview(screen);
    preview.Push(
        2000, 1,
        {proto::AgentState::kNotRunning, proto::AgentState::kNotRunning,
         proto::AgentState::kNotRunning, proto::AgentState::kRunning, proto::AgentState::kRunning});
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM");
    save("10-agents-gemini-opencode-running");
  }
  {
    // The widest dial readings: RAM and Storage at 100% with 128 GB and
    // 999 MB/s rates.
    Preview preview(screen);
    auto groups = LiveGroups({});
    groups.ram = proto::RamSnapshot{proto::Availability::kAvailable, 128 * kGiB, 128 * kGiB, 0,
                                    proto::Freshness::kFresh};
    groups.storage =
        proto::StorageSnapshot{proto::Availability::kAvailable, 994 * kGB,   0,           0,
                               proto::Availability::kAvailable, 999'000'000, 999'000'000, 0};
    preview.PushGroups(2000, 1, groups);
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM");
    save("12-full-dials");
  }
  {
    // Every agent busy: five animated badges, the Overview's peak.
    Preview preview(screen);
    preview.Push(2000, 1,
                 {proto::AgentState::kBusy, proto::AgentState::kBusy, proto::AgentState::kBusy,
                  proto::AgentState::kBusy, proto::AgentState::kBusy});
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM");
    save("11-agents-all-busy");
    lv_mem_monitor_t memory;
    lv_mem_monitor(&memory);
    std::printf("LVGL pool, all five busy: %u of %u bytes used, peak %u\n",
                static_cast<unsigned>(memory.total_size - memory.free_size),
                static_cast<unsigned>(memory.total_size), static_cast<unsigned>(memory.max_used));
  }
  {
    // Gemini busy: step through its four 180 ms frames (720 ms cycle) on the
    // live Overview so each frame can be inspected in context beside the other
    // mascots.
    Preview preview(screen);
    preview.Push(
        2000, 1,
        {proto::AgentState::kRunning, proto::AgentState::kRunning, proto::AgentState::kRunning,
         proto::AgentState::kBusy, proto::AgentState::kRunning});
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM");
    const auto advance_and_save = [&](const char* name, uint32_t ms) {
      constexpr uint32_t kTickMs = 20;
      for (uint32_t elapsed = 0; elapsed < ms; elapsed += kTickMs) {
        lv_tick_inc(kTickMs);
        lv_timer_handler();
      }
      const std::string path = dir + "/" + name + ".bmp";
      lv_mem_monitor_t memory;
      lv_mem_monitor(&memory);
      if (SaveScreenshot(path, 3)) {
        std::printf("wrote %s (LVGL pool %u used, peak %u)\n", path.c_str(),
                    static_cast<unsigned>(memory.total_size - memory.free_size),
                    static_cast<unsigned>(memory.max_used));
      } else {
        std::fprintf(stderr, "preview: could not write %s\n", path.c_str());
        ++failures;
      }
    };
    // Let the Overview settle for one full 720 ms cycle plus 40 ms so frame 0
    // is sampled cleanly, then step 180 ms to each remaining frame.
    advance_and_save("13-gemini-busy-f0", 760);
    advance_and_save("13-gemini-busy-f1", 180);
    advance_and_save("13-gemini-busy-f2", 180);
    advance_and_save("13-gemini-busy-f3", 180);
  }
  {
    // Batteryless desktop showing live CPU package + GPU power draw (W11).
    Preview preview(screen);
    auto groups = LiveGroups({});
    proto::BatterySnapshot power;
    power.charge_availability = proto::Availability::kAbsent;
    power.condition_availability = proto::Availability::kAbsent;
    power.power = proto::BatteryPowerSnapshot{proto::Availability::kAvailable, 25'313,
                                              proto::Availability::kAvailable, 34'560, 100};
    groups.battery = power;
    preview.PushGroups(2000, 1, groups);
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM");
    save("14-power-draw");
  }
  {
    // The CPU core bars of several processors, in their own order.
    using enum proto::CoreKind;
    const std::pair<const char*, proto::CoresSnapshot> cpus[] = {
        {"15a-cores-core-i9-14900k", Cores({{16, kPerformance}, {16, kEfficient}})},
        {"15b-cores-core-ultra-155u",
         Cores({{2, kPerformance}, {8, kEfficient}, {2, kPerformance}, {2, kLowPower}})},
        {"15c-cores-ryzen-hx-370", Cores({{8, kPerformance}, {16, kEfficient}})},
        {"15d-cores-apple-m3-pro", Cores({{6, kEfficient}, {6, kPerformance}})},
        {"15e-cores-apple-m5-max", Cores({{12, kPerformance}, {6, kSuper}})},
        {"15g-cores-ryzen-9800x3d", Cores({{16, kVCache}})},
        {"15h-cores-ryzen-9950x3d", Cores({{16, kVCache}, {16, kPerformance}})},
        {"15f-cores-64-threads", Cores({{64, kPerformance}})},
    };
    for (const auto& [name, cores] : cpus) {
      Preview preview(screen);
      auto groups = LiveGroups({});
      groups.cores = cores;
      preview.PushGroups(2000, 1, groups);
      preview.Render(2000,
                     Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                     "10:42 PM");
      save(name);
    }
  }
  {
    // WiFi (TB10) screens over a live Overview status bar.
    Preview preview(screen);
    preview.Push(2000, 1);
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kWifi, 6),
                   "10:42 PM");

    domain::WifiSnapshot snap;
    snap.summary.state = RadioState::kObserving;
    snap.summary.rates_valid = true;
    snap.summary.lower_bound = false;
    snap.summary.dropped = 2;
    snap.channel = 6;
    snap.bss_count = 14;
    snap.transmitter_count = 22;
    snap.management_x10 = 184;
    snap.control_x10 = 62;
    snap.data_x10 = 540;
    snap.airtime_permille = 142;
    snap.airtime_unknown = 3;
    snap.total_rows = 36;
    snap.first_row = 0;
    snap.row_count = 4;

    auto set_ssid = [](domain::WifiRow& r, const char* s) {
      r.label_state = domain::LabelState::kPresent;
      const size_t n = std::strlen(s);
      r.label_size = static_cast<uint8_t>(n);
      std::memcpy(r.label.data(), s, n);
    };
    snap.rows[0].key = {domain::WifiRowKind::kBss, {0xa4, 0x2b, 0x8c, 0x10, 0x44, 0x01}};
    snap.rows[0].channel = 6;
    snap.rows[0].rssi_valid = true;
    snap.rows[0].rssi_dbm = -44;
    snap.rows[0].age_s = 2;
    snap.rows[0].frames = 312;
    set_ssid(snap.rows[0], "Studio-WiFi-2G");

    snap.rows[1].key = {domain::WifiRowKind::kBss, {0xa4, 0x2b, 0x8c, 0x10, 0x44, 0x02}};
    snap.rows[1].channel = 1;
    snap.rows[1].rssi_valid = true;
    snap.rows[1].rssi_dbm = -61;
    snap.rows[1].age_s = 14;
    snap.rows[1].frames = 84;
    snap.rows[1].label_state = domain::LabelState::kHidden;

    snap.rows[2].key = {domain::WifiRowKind::kBss, {0xd8, 0x5d, 0x4c, 0x99, 0x20, 0x11}};
    snap.rows[2].channel = 11;
    snap.rows[2].rssi_valid = true;
    snap.rows[2].rssi_dbm = -72;
    snap.rows[2].age_s = 47;
    snap.rows[2].frames = 19;
    snap.rows[2].label_state = domain::LabelState::kAbsent;

    snap.rows[3].key = {domain::WifiRowKind::kTransmitter, {0x3c, 0x22, 0xfb, 0x71, 0x08, 0xaa}};
    snap.rows[3].channel = 6;
    snap.rows[3].rssi_valid = true;
    snap.rows[3].rssi_dbm = -53;
    snap.rows[3].has_bssid = true;
    snap.rows[3].bssid = snap.rows[0].key.address;
    snap.rows[3].age_s = 5;
    snap.rows[3].frames = 145;

    firmware::ui::WifiScreen wifi(screen, {});
    wifi.Update(snap);
    save("16a-wifi-list");

    // Detail view for BSS row 0.
    lv_obj_send_event(wifi.row_slot(0), LV_EVENT_CLICKED, nullptr);
    lv_timer_handler();
    snap.selected = snap.rows[0];
    wifi.Update(snap);
    save("16b-wifi-detail");

    // Longest escaped label (32 bytes all needing escaping -> 128 chars).
    domain::WifiRow escaped_row = snap.rows[0];
    escaped_row.label_state = domain::LabelState::kPresent;
    escaped_row.label_size = 32;
    for (uint8_t b = 0; b < 32; ++b) escaped_row.label[b] = b;
    snap.selected = escaped_row;
    wifi.Update(snap);
    save("16c-wifi-detail-escaped");

    // Back to list and show Operator disabled and Coverage gap states.
    lv_obj_send_event(wifi.back_button(), LV_EVENT_CLICKED, nullptr);
    lv_timer_handler();
    domain::WifiSnapshot disabled_snap;
    disabled_snap.summary.state = RadioState::kOperatorDisabled;
    preview.Render(2000,
                   Coverage(RadioState::kOperatorDisabled, RadioState::kObserving, Radio::kBle, 0),
                   "10:42 PM");
    wifi.Update(disabled_snap);
    save("16d-wifi-disabled");

    domain::WifiSnapshot gap_snap;
    gap_snap.summary.state = RadioState::kGap;
    gap_snap.channel = 6;
    gap_snap.summary.dropped = 4;
    preview.Render(2000, Coverage(RadioState::kGap, RadioState::kObserving, Radio::kBle, 6),
                   "10:42 PM");
    wifi.Update(gap_snap);
    save("16e-wifi-gap");
  }
  {
    // BLE (TB11) screens over a live Overview status bar.
    Preview preview(screen);
    preview.Push(2000, 1);
    preview.Render(2000, Coverage(RadioState::kObserving, RadioState::kObserving, Radio::kBle, 6),
                   "10:42 PM");

    domain::BleSnapshot snap;
    snap.summary.state = RadioState::kObserving;
    snap.summary.rates_valid = true;
    snap.summary.lower_bound = false;
    snap.summary.dropped = 0;
    snap.summary.evicted = 4;
    snap.summary.malformed = 1;
    snap.transmitter_count = 28;
    snap.advertisements_x10 = 315;
    snap.total_rows = 28;
    snap.first_row = 0;
    snap.row_count = 4;

    snap.rows[0].key = {domain::BleAddressKind::kPublic, {0x04, 0x52, 0xc7, 0x11, 0x22, 0x33}};
    snap.rows[0].rssi_valid = true;
    snap.rows[0].rssi_dbm = -49;
    snap.rows[0].advertising_type = 0x00;
    snap.rows[0].format = domain::BleFormat::kIBeacon;
    snap.rows[0].has_company = true;
    snap.rows[0].company_id = 0x004c;
    snap.rows[0].age_s = 1;
    snap.rows[0].reports = 64;

    snap.rows[1].key = {domain::BleAddressKind::kResolvable, {0x5a, 0x91, 0x44, 0x80, 0x12, 0x0f}};
    snap.rows[1].rssi_valid = true;
    snap.rows[1].rssi_dbm = -58;
    snap.rows[1].advertising_type = 0x03;
    snap.rows[1].format = domain::BleFormat::kFindMyPattern;
    snap.rows[1].has_company = true;
    snap.rows[1].company_id = 0x004c;
    snap.rows[1].age_s = 4;
    snap.rows[1].reports = 18;

    snap.rows[2].key = {domain::BleAddressKind::kStatic, {0xd4, 0x10, 0xab, 0xcd, 0xef, 0x01}};
    snap.rows[2].rssi_valid = true;
    snap.rows[2].rssi_dbm = -71;
    snap.rows[2].advertising_type = 0x02;
    snap.rows[2].format = domain::BleFormat::kEddystoneUid;
    snap.rows[2].age_s = 23;
    snap.rows[2].reports = 9;

    snap.rows[3].key = {domain::BleAddressKind::kNonResolvable,
                        {0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc}};
    snap.rows[3].rssi_valid = false;
    snap.rows[3].advertising_type = 0x03;
    snap.rows[3].format = domain::BleFormat::kNone;
    snap.rows[3].age_s = 132;
    snap.rows[3].reports = 3;

    firmware::ui::BleScreen ble(screen, {});
    ble.Update(snap);
    save("17a-ble-list");

    // Detail view for row 0 with full iBeacon + flags + 4 UUIDs + incomplete.
    lv_obj_send_event(ble.row_slot(0), LV_EVENT_CLICKED, nullptr);
    lv_timer_handler();
    domain::BleDetail detail;
    detail.row = snap.rows[0];
    detail.has_flags = true;
    detail.flags = 0x06;
    detail.uuid_count = 4;
    detail.uuids_incomplete = true;
    detail.uuids[0] = {2, {0xfe, 0xaa}};
    detail.uuids[1] = {2, {0x18, 0x0f}};
    detail.uuids[2] = {4, {0x12, 0x34, 0x56, 0x78}};
    detail.uuids[3] = {16,
                       {0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c,
                        0x0d, 0x0e, 0x0f, 0x10}};
    detail.beacon_uuid = {0xe2, 0xc5, 0x6d, 0xb5, 0xdf, 0xfb, 0x48, 0xd2,
                          0xb0, 0x60, 0xd0, 0xf5, 0xa7, 0x10, 0x96, 0xe0};
    detail.beacon_major = 101;
    detail.beacon_minor = 202;
    detail.beacon_power_dbm = -59;
    snap.selected = detail;
    ble.Update(snap);
    save("17b-ble-detail");

    // Expired BLE selection.
    snap.selected.reset();
    ble.Update(snap);
    save("17c-ble-expired");
  }
  return failures == 0 ? 0 : 1;
}

}  // namespace simulator::scenarios
