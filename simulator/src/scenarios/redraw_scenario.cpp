// SPDX-License-Identifier: GPL-3.0-only
#include <array>
#include <cstdint>
#include <cstdio>
#include <vector>

#include "../card_scenario.hpp"
#include "../expect.hpp"
#include "../lvgl_env.hpp"
#include "firmware/domain/agents_bar.hpp"
#include "firmware/domain/card_registry.hpp"
#include "firmware/domain/coverage.hpp"
#include "firmware/domain/cpu_view.hpp"
#include "firmware/domain/host_feed.hpp"
#include "firmware/ui/system/system_screen.hpp"
#include "protocol.hpp"
#include "scenarios.hpp"

namespace simulator::scenarios {
namespace {

namespace domain = firmware::domain;
namespace proto = cyd::protocol;

// Every group available. `power` picks the panel's power mode over the battery.
proto::SnapshotGroups LiveGroups(bool power) {
  constexpr uint64_t kGiB = 1ULL << 30;
  const auto available = proto::Availability::kAvailable;
  proto::SnapshotGroups groups;
  groups.ram = proto::RamSnapshot{available, 8 * kGiB, 16 * kGiB, 0, proto::Freshness::kFresh};
  groups.storage = proto::StorageSnapshot{available, 500 * kGiB, 200 * kGiB, 0,
                                          available, 12'000'000, 3'400'000,  0};
  proto::BatterySnapshot battery;
  if (power) {
    battery.charge_availability = proto::Availability::kUnsupported;
    battery.condition_availability = proto::Availability::kUnsupported;
    battery.power = proto::BatteryPowerSnapshot{available, 65'000, available, 120'000, 0};
  } else {
    battery.charge_availability = available;
    battery.charge_per_mille = 730;
    battery.state = proto::BatteryState::kDischarging;
    battery.time_remaining_min = 312;
    battery.condition_availability = available;
    battery.max_capacity_per_mille = 910;
  }
  groups.battery = battery;
  // Running but not busy: a busy mascot is animated and redraws on purpose.
  groups.agents = proto::AgentsSnapshot{available, 0, {proto::AgentState::kIdle}};
  proto::NetworkSnapshot network;
  network.traffic_availability = available;
  network.route_kind = proto::RouteKind::kEthernet;
  network.rx_bytes_per_s = 1'200'000;
  network.tx_bytes_per_s = 340'000;
  groups.network = network;
  proto::CoresSnapshot cores;
  cores.availability = available;
  cores.count = 16;
  for (uint8_t i = 0; i < cores.count; ++i) cores.load[i] = static_cast<uint8_t>(i * 6);
  groups.cores = cores;
  return groups;
}

domain::CoverageStatus Radios(uint8_t channel) {
  domain::CoverageStatus status;
  status.wifi = {domain::RadioSlotState::kScanning, channel};
  status.ble = {domain::RadioSlotState::kIdle, 0};
  return status;
}

class Monitor {
 public:
  explicit Monitor(lv_obj_t* screen) : feed_(clock_, 1), ui_(screen) {}

  void Connect(bool power) {
    std::array<uint8_t, proto::kSessionIdBytes> session{};
    for (uint8_t i = 0; i < session.size(); ++i) session[i] = i;
    feed_.StartSession(session);
    feed_.Push(SnapshotFrame(++sequence_, LiveGroups(power)));
  }

  // One pass of the app loop's refresh; returns the pixels it redrew.
  uint64_t Refresh(const domain::CoverageStatus& radios) {
    const uint64_t now_ms = clock_.NowMs();
    std::vector<domain::MetricCardView> cards;
    for (const auto& card : domain::Cards()) cards.push_back(card.make(feed_.state(), now_ms));
    TakeFlushedPixels();
    ui_.Update(domain::MakeCpuView(feed_.state(), now_ms), cards,
               domain::MakeAgentsBar(feed_.state(), now_ms), radios);
    RenderOnce();
    return TakeFlushedPixels();
  }

 private:
  ScriptedClock clock_;
  domain::HostFeed feed_;
  firmware::ui::system::SystemScreen ui_;
  uint32_t sequence_ = 0;
};

}  // namespace

int RunRedraw() {
  ScenarioResult result;
  Monitor monitor(InitLvglHeadless());
  // WiFi's channel changes several times a second, so it must stay cheap: the
  // tray, not the bar or the cards.
  constexpr uint64_t kTrayPixels = 60 * 20;

  const auto check = [&](const char* state) {
    // Finish the animations a state change starts.
    monitor.Refresh(Radios(1));
    for (int i = 0; i < 20; ++i) {
      lv_tick_inc(100);
      lv_timer_handler();
    }
    monitor.Refresh(Radios(1));
    const uint64_t still = monitor.Refresh(Radios(1));
    const uint64_t channel = monitor.Refresh(Radios(2));
    std::printf("%s: unchanged %llu px, channel change %llu px (screen %d px)\n", state,
                static_cast<unsigned long long>(still), static_cast<unsigned long long>(channel),
                320 * 240);
    result.Expect(still == 0, "a refresh with no new reading redraws nothing");
    result.Expect(channel > 0 && channel <= kTrayPixels,
                  "a new WiFi channel redraws only the radio tray");
  };

  check("waiting for a Host");
  monitor.Connect(true);
  check("live, power panel");
  monitor.Connect(false);
  check("live, battery panel");
  return result.Finish("simulator redraw");
}

}  // namespace simulator::scenarios
