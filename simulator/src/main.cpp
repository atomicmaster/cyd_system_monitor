// SPDX-License-Identifier: GPL-3.0-only
#include <cstdint>
#include <cstdio>
#include <string>

#include "firmware/domain/generated/profile.hpp"
#include "firmware/domain/profile_check.hpp"
#include "scenarios/scenarios.hpp"

namespace {

// A controllable clock the smoke scenario advances explicitly, so replay
// stays deterministic instead of depending on wall-clock timing.
class SimClock {
 public:
  explicit SimClock(uint64_t start_ms) : now_ms_(start_ms) {}
  uint64_t NowMs() const { return now_ms_; }
  void AdvanceMs(uint64_t delta_ms) { now_ms_ += delta_ms; }

 private:
  uint64_t now_ms_;
};

int RunSmoke() {
  if (!firmware::domain::ValidateActiveProfile()) {
    std::fprintf(stderr, "smoke: active profile geometry is unsupported\n");
    return 1;
  }

  SimClock clock(0);
  clock.AdvanceMs(1000);

  std::printf("simulator smoke: profile=%s geometry=%dx%d clock_ms=%llu\n",
              firmware::domain::profile::kProfileId, firmware::domain::profile::kLogicalWidth,
              firmware::domain::profile::kLogicalHeight,
              static_cast<unsigned long long>(clock.NowMs()));
  return 0;
}

}  // namespace

int main(int argc, char** argv) {
  const std::string scenario = argc > 1 ? argv[1] : "";
  if (scenario == "smoke") {
    return RunSmoke();
  }
  if (scenario == "display-smoke") {
    return simulator::scenarios::RunDisplaySmoke();
  }
  if (scenario == "calibration") {
    return simulator::scenarios::RunCalibration();
  }
  if (scenario == "peripherals") {
    return simulator::scenarios::RunPeripherals();
  }
  if (scenario == "capacity") {
    return simulator::scenarios::RunCapacity();
  }
  if (scenario == "protocol-replay") {
    return simulator::scenarios::RunProtocolReplay();
  }
  if (scenario == "cpu-lifecycle") {
    return simulator::scenarios::RunCpuLifecycle();
  }
  if (scenario == "cpu-replay") {
    return simulator::scenarios::RunCpuReplay();
  }
  if (scenario == "settings") {
    return simulator::scenarios::RunSettings();
  }
  if (scenario == "system-screen") {
    return simulator::scenarios::RunSystemScreen();
  }
  if (scenario == "metric-cards") {
    return simulator::scenarios::RunMetricCards();
  }
  if (scenario == "storage-cards") {
    return simulator::scenarios::RunStorageCards();
  }
  if (scenario == "battery-cards") {
    return simulator::scenarios::RunBatteryCards();
  }
  if (scenario == "agents-bar") {
    return simulator::scenarios::RunAgentsBar();
  }
  if (scenario == "network-cards") {
    return simulator::scenarios::RunNetworkCards();
  }
  if (scenario == "redraw") {
    return simulator::scenarios::RunRedraw();
  }
  if (scenario == "coverage") {
    return simulator::scenarios::RunCoverage();
  }
  if (scenario == "wifi-observation") {
    return simulator::scenarios::RunWifiObservation();
  }
  if (scenario == "ble-observation") {
    return simulator::scenarios::RunBleObservation();
  }
  if (scenario == "radio-screens") {
    return simulator::scenarios::RunRadioScreens();
  }
  if (scenario == "preview") {
    return simulator::scenarios::RunPreview(argc > 2 ? argv[2] : ".");
  }
  std::fprintf(stderr,
               "usage: simulator <scenario>\n"
               "  scenario: smoke | display-smoke | calibration | peripherals | capacity | "
               "protocol-replay | cpu-lifecycle | cpu-replay | metric-cards | storage-cards | "
               "battery-cards | agents-bar | network-cards | system-screen | "
               "settings | redraw | coverage | wifi-observation | ble-observation | "
               "radio-screens | preview [dir]\n");
  return 2;
}
