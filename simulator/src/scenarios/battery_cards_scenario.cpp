// SPDX-License-Identifier: GPL-3.0-only
#include <string>
#include <vector>

#include "../card_scenario.hpp"
#include "protocol.hpp"
#include "scenarios.hpp"

namespace simulator::scenarios {
namespace {

namespace proto = cyd::protocol;

constexpr auto kOk = proto::Availability::kAvailable;
constexpr uint32_t kHourMs = 3600 * 1000;

constexpr auto kUnknownState = proto::BatteryState::kUnknown;
constexpr auto kCharging = proto::BatteryState::kCharging;
constexpr auto kDischarging = proto::BatteryState::kDischarging;
constexpr auto kCharged = proto::BatteryState::kCharged;
constexpr auto kAcIdle = proto::BatteryState::kAcIdle;

proto::BatterySnapshot Snap(uint16_t charge, proto::BatteryState state, uint16_t minutes,
                            uint32_t charge_age, uint32_t condition_age) {
  proto::BatterySnapshot g;
  g.charge_availability = kOk;
  g.charge_per_mille = charge;
  g.state = state;
  g.time_remaining_min = minutes;
  g.charge_age_ms = charge_age;
  g.condition_availability = kOk;
  g.max_capacity_per_mille = 910;
  g.condition = proto::BatteryCondition::kNormal;
  g.cycle_count = 312;
  g.condition_age_ms = condition_age;
  return g;
}

proto::BatterySnapshot PowerSnap(proto::Availability cpu_avail, uint32_t cpu_mw,
                                 proto::Availability gpu_avail, uint32_t gpu_mw,
                                 uint32_t age_ms = 0) {
  proto::BatterySnapshot g;
  g.charge_availability = proto::Availability::kAbsent;
  g.condition_availability = proto::Availability::kAbsent;
  g.power = proto::BatteryPowerSnapshot{cpu_avail, cpu_mw, gpu_avail, gpu_mw, age_ms};
  return g;
}

}  // namespace

int RunBatteryCards() {
  CardScenario scenario("battery", "battery-cards", CardScenario::Columns::kBar);
  if (!scenario.ready()) return scenario.Finish();
  ScenarioResult& result = scenario.result();
  const auto at = [&](uint64_t ms, const char* label) { return scenario.At(ms, label); };
  const auto push = [&](uint64_t ms, uint32_t sequence, const proto::BatterySnapshot& battery) {
    scenario.Push(ms, sequence, {.battery = battery});
  };

  uint32_t seq = 0;
  at(1000, "no Host data yet");
  auto g = Snap(870, kCharging, 95, 250, 30 * 60 * 1000);
  push(2000, ++seq, g);
  auto view = at(2000, "live charging: 87%, health 91% Normal");
  result.Expect(view.has_value && !view.dimmed && view.value == "87%" &&
                    view.detail == "1h35m to full" && view.charging &&
                    view.meter_caption == "Health" && view.meter_value == "91%" &&
                    view.show_meter && view.bar_per_mille == 870,
                "a live charging battery shows charge, state, a bolt, health, and the cell fill");
  g = Snap(640, kDischarging, 95, 100, 31 * 60 * 1000);
  push(3000, ++seq, g);
  at(3000, "discharging 64% with 95 min remaining");
  g = Snap(1000, kCharged, proto::kBatteryUnknownU16, 0, 32 * 60 * 1000);
  push(4000, ++seq, g);
  at(4000, "charged 100%, time remaining unknown");
  g = Snap(1000, kAcIdle, proto::kBatteryUnknownU16, 0, 33 * 60 * 1000);
  push(5000, ++seq, g);
  at(5000, "on AC, not charging");

  // A batteryless host: explicit absence, never 0%, never dimmed as stale.
  proto::BatterySnapshot absent;
  absent.charge_availability = proto::Availability::kAbsent;
  absent.condition_availability = proto::Availability::kAbsent;
  push(6000, ++seq, absent);
  view = at(6000, "batteryless host: absent");
  result.Expect(!view.has_value && view.value == "--" && view.note == "No battery" &&
                    !view.dimmed && view.bar_per_mille == 0,
                "absent shows -- and No battery, not 0%");
  view = at(120'000, "batteryless host, 114 s later: still absent, not stale-dimmed");
  result.Expect(!view.dimmed && view.note == "No battery", "absent is not dimmed as stale");

  // Condition unavailable while charge is live.
  g = Snap(870, kDischarging, 120, 200, 0);
  g.condition_availability = proto::Availability::kTemporarilyUnavailable;
  g.max_capacity_per_mille = 0;
  g.condition = proto::BatteryCondition::kUnknown;
  g.cycle_count = proto::kBatteryUnknownU16;
  push(130'000, ++seq, g);
  view = at(130'000, "condition unavailable while charge is live");
  result.Expect(view.has_value && !view.dimmed && view.meter_caption == "Health Unavailable" &&
                    view.meter_value.empty() && !view.show_meter,
                "charge stays live and undimmed while the condition is unavailable");

  // Condition sample sits at the 3 h boundary; charge is live.
  g = Snap(860, kDischarging, 118, 300, 3 * kHourMs - 1);
  push(200'000, ++seq, g);
  view = at(200'000, "condition 2 h 59 m 59.999 s old: fresh");
  result.Expect(!view.dimmed && view.meter_caption == "Health" && view.meter_value == "91%",
                "condition is fresh below 3 h");
  g = Snap(850, kDischarging, 117, 300, 3 * kHourMs);
  push(201'000, ++seq, g);
  view = at(201'000, "condition 3 h old, charge live: condition stale, charge live");
  result.Expect(view.dimmed && view.value == "85%" && view.meter_caption == "Last" &&
                    view.meter_value == "91%",
                "a 3 h old condition is retained and dimmed while the charge is live");
  // The same old sample re-sent later (its age keeps growing) is still stale.
  g = Snap(840, kDischarging, 116, 300, 3 * kHourMs + 60'000);
  push(261'000, ++seq, g);
  view = at(261'000, "old condition sample re-sent 60 s later: still stale");
  result.Expect(view.dimmed && view.meter_caption == "Last",
                "a re-sent old condition sample does not look fresh");
  // A refreshed condition sample is fresh again.
  g = Snap(830, kDischarging, 115, 300, 500);
  push(262'000, ++seq, g);
  view = at(262'000, "condition refreshed: fresh");
  result.Expect(!view.dimmed && view.meter_caption == "Health", "a refreshed condition is fresh");

  // Charge sample re-carried past 90 s is stale even in a new snapshot.
  g = Snap(830, kDischarging, 115, 91'000, 1000);
  push(263'000, ++seq, g);
  view = at(263'000, "charge sample 91 s old in a new snapshot: stale");
  result.Expect(view.dimmed && view.value == "Last 83%",
                "a re-sent old charge sample does not look fresh");

  // Charge read error with the condition still reported.
  g = Snap(0, kUnknownState, proto::kBatteryUnknownU16, 0, 1000);
  g.charge_availability = proto::Availability::kError;
  push(264'000, ++seq, g);
  view = at(264'000, "charge read error");
  result.Expect(!view.has_value && view.value == "--" && view.note == "Read error",
                "a charge error shows -- and its cause, never 0%");

  // Service recommended and replace wording; unknown state.
  g = Snap(500, kUnknownState, proto::kBatteryUnknownU16, 0, 1000);
  g.condition = proto::BatteryCondition::kServiceRecommended;
  g.max_capacity_per_mille = 790;
  push(265'000, ++seq, g);
  at(265'000, "unknown state, service recommended 79%");
  g = Snap(1000, kCharging, 5, 0, 1000);
  g.condition = proto::BatteryCondition::kPoor;
  g.max_capacity_per_mille = 1000;
  push(266'000, ++seq, g);
  at(266'000, "worst-case text: 100% charging, health 100% Replace");

  // Partial health: only the condition word, only the cycle count.
  g = Snap(500, kDischarging, 60, 0, 1000);
  g.max_capacity_per_mille = 0;
  push(266'500, ++seq, g);
  at(266'500, "condition known but maximum capacity unknown");
  g = Snap(500, kDischarging, 60, 0, 1000);
  g.max_capacity_per_mille = 0;
  g.condition = proto::BatteryCondition::kUnknown;
  push(266'800, ++seq, g);
  at(266'800, "only the cycle count known: nothing to show for health");

  // Frames stop: everything is retained and dimmed.
  at(269'700, "last frame 2.9 s ago: still live");
  view = at(300'000, "34 s without a frame: link stale, both halves retained and dimmed");
  result.Expect(view.dimmed && view.value.starts_with("Last ") && view.meter_caption == "Last",
                "link loss retains both readings with Last and dims");

  // --- Power draw on a batteryless host (W11) ---
  // First snapshot before any power sample exists: stays in power mode with
  // "--" and "Unavailable", never "No battery" and never 0 W.
  push(310'000, ++seq,
       PowerSnap(proto::Availability::kTemporarilyUnavailable, 0,
                 proto::Availability::kTemporarilyUnavailable, 0));
  view = at(310'000, "power: first snapshot before a sample exists");
  result.Expect(view.power_mode && !view.has_value && view.value == "--" &&
                    view.note == "Unavailable" && !view.dimmed && !view.show_bar,
                "first power snapshot shows -- and Unavailable in power mode, never No battery");

  // First PDH sample (CPU still baselining) while GPU is live: show GPU only,
  // never labelled "CPU + GPU".
  push(311'000, ++seq,
       PowerSnap(proto::Availability::kTemporarilyUnavailable, 0, kOk, 34'560, 100));
  view = at(311'000, "power: GPU live while CPU is temporarily unavailable");
  result.Expect(view.power_mode && view.has_value && view.value == "35W" && view.detail == "GPU" &&
                    view.meter_caption == "CPU Unavailable" && !view.dimmed,
                "GPU-only reading during CPU gap names GPU and notes CPU Unavailable");

  // Both CPU package and GPU live.
  push(312'000, ++seq, PowerSnap(kOk, 25'313, kOk, 34'560, 200));
  view = at(312'000, "power: CPU package and GPU both live");
  result.Expect(view.power_mode && view.has_value && view.value == "60W" &&
                    view.detail == "CPU + GPU" && view.cpu_watts == "25W" &&
                    view.gpu_watts == "35W" && !view.dimmed && !view.show_bar,
                "both sources live show summed watts, CPU + GPU, and breakdown with no bar");

  // Transient gap (e.g. after wake): stays in power mode, never flips to No battery.
  push(313'000, ++seq,
       PowerSnap(proto::Availability::kTemporarilyUnavailable, 0, proto::Availability::kAbsent, 0));
  view = at(313'000, "power: transient gap stays in power mode");
  result.Expect(
      view.power_mode && !view.has_value && view.value == "--" && view.note == "Unavailable",
      "a transient gap keeps power mode rather than flipping to No battery");

  // CPU package only (GPU absent, e.g. non-NVIDIA GPU).
  push(314'000, ++seq, PowerSnap(kOk, 25'313, proto::Availability::kAbsent, 0, 100));
  view = at(314'000, "power: CPU package only");
  result.Expect(view.power_mode && view.has_value && view.value == "25W" &&
                    view.detail == "CPU package" && view.meter_caption.empty(),
                "CPU-only power names CPU package with no breakdown line");

  // CPU live while GPU errored.
  push(315'000, ++seq, PowerSnap(kOk, 25'313, proto::Availability::kError, 0, 100));
  view = at(315'000, "power: CPU live while GPU read errored");
  result.Expect(view.power_mode && view.has_value && view.value == "25W" &&
                    view.detail == "CPU package" && view.meter_caption == "GPU Read error",
                "GPU read error with live CPU names CPU package and GPU Read error");

  // GPU only (CPU unsupported).
  push(316'000, ++seq, PowerSnap(proto::Availability::kUnsupported, 0, kOk, 34'560, 100));
  view = at(316'000, "power: GPU only");
  result.Expect(view.power_mode && view.has_value && view.value == "35W" && view.detail == "GPU" &&
                    view.meter_caption.empty(),
                "GPU-only power names GPU with no breakdown line");

  // Power sample goes stale (> 3 s source age): retained, dimmed, Last prefix.
  push(317'000, ++seq, PowerSnap(kOk, 25'313, kOk, 34'560, 3'500));
  view = at(317'000, "power: stale reading (age 3.5 s)");
  result.Expect(view.power_mode && view.has_value && view.dimmed && view.value == "Last 60W" &&
                    view.detail == "CPU + GPU" && view.cpu_watts == "25W" &&
                    view.gpu_watts == "35W",
                "stale power sample is dimmed with Last prefix");

  // Fresh power, then link lost: retained and dimmed.
  push(318'000, ++seq, PowerSnap(kOk, 25'313, kOk, 34'560, 100));
  view = at(325'000, "power: link lost retains Last watts");
  result.Expect(view.power_mode && view.has_value && view.dimmed && view.value == "Last 60W",
                "link loss retains power draw with Last and dims");

  // Neither power source supported (e.g. batteryless Mac): falls back to No battery.
  push(330'000, ++seq,
       PowerSnap(proto::Availability::kUnsupported, 0, proto::Availability::kAbsent, 0));
  view = at(330'000, "power: both sources unsupported/absent falls back to No battery");
  result.Expect(!view.power_mode && !view.has_value && view.value == "--" &&
                    view.note == "No battery" && !view.dimmed,
                "both power sources unsupported/absent show No battery");

  // Switching back to a battery host, then again to a batteryless power host.
  push(331'000, ++seq, Snap(750, kDischarging, 120, 100, 1000));
  view = at(331'000, "switched back to battery host");
  result.Expect(!view.power_mode && view.has_value && view.value == "75%" &&
                    view.detail == "2h00m left" && view.meter_caption == "Health",
                "switching back to a battery host restores Battery mode cleanly");
  push(332'000, ++seq, PowerSnap(kOk, 42'000, kOk, 180'000, 50));
  view = at(332'000, "switched again to batteryless power host");
  result.Expect(view.power_mode && view.has_value && view.value == "222W" &&
                    view.detail == "CPU + GPU" && view.cpu_watts == "42W" &&
                    view.gpu_watts == "180W",
                "switching back to a batteryless host restores Power mode cleanly");

  return scenario.Finish();
}

}  // namespace simulator::scenarios
