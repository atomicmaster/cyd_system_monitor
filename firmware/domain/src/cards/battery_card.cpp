// SPDX-License-Identifier: Apache-2.0
#include <algorithm>
#include <cstdio>
#include <string>

#include "firmware/domain/card_registry.hpp"

namespace firmware::domain {
namespace {

// The state when no time estimate is available.
const char* StateText(protocol::BatteryState state) {
  switch (state) {
    case protocol::BatteryState::kCharging:
      return "Charging";
    case protocol::BatteryState::kDischarging:
      return "On battery";
    case protocol::BatteryState::kCharged:
      return "Charged";
    case protocol::BatteryState::kAcIdle:
      return "On AC";
    case protocol::BatteryState::kUnknown:
      break;
  }
  return "";
}

// "5h12m left" while discharging, "1h15m to full" while charging, else the
// state word. At most 16 characters: the wire minutes are a u16 below the
// unknown sentinel, so "1092h14m to full" is the longest.
std::string DetailText(protocol::BatteryState state, uint16_t minutes) {
  const bool timed =
      minutes != 0 && minutes != protocol::kBatteryUnknownU16 &&
      (state == protocol::BatteryState::kCharging || state == protocol::BatteryState::kDischarging);
  if (!timed) return StateText(state);
  char text[24];
  std::snprintf(text, sizeof text, "%uh%02um %s", static_cast<unsigned>(minutes / 60),
                static_cast<unsigned>(minutes % 60),
                state == protocol::BatteryState::kCharging ? "to full" : "left");
  return text;
}

const char* ConditionCaption(protocol::BatteryCondition condition) {
  switch (condition) {
    case protocol::BatteryCondition::kServiceRecommended:
      return "Service";
    case protocol::BatteryCondition::kPoor:
      return "Replace";
    case protocol::BatteryCondition::kNormal:
    case protocol::BatteryCondition::kUnknown:
      break;
  }
  return "Health";
}

// A power source exists on this Host when its availability is neither
// Unsupported nor Absent (so a transient gap or read error stays in power mode
// rather than flipping back to "No battery").
bool PowerSourceExists(protocol::Availability availability) {
  return availability != protocol::Availability::kUnsupported &&
         availability != protocol::Availability::kAbsent;
}

uint64_t RoundWatts(uint32_t milliwatts) {
  return (static_cast<uint64_t>(milliwatts) + 500) / 1000;
}

// Formats whole watts in at most five compact characters ("0W".."999W",
// "1.0kW".."9.9kW", "10kW".."99kW"; clamped at 99 kW like CompactRate clamps
// at 999 GB/s), so every wire value up to u32::MAX mW fits both the headline
// and the "CPU ...  GPU ..." breakdown line without clipping.
std::string FormatWatts(uint64_t watts) {
  char text[16];
  if (watts < 1'000) {
    std::snprintf(text, sizeof text, "%lluW", static_cast<unsigned long long>(watts));
  } else if (watts < 9'950) {
    std::snprintf(text, sizeof text, "%.1fkW", static_cast<double>(watts) / 1000.0);
  } else {
    const uint64_t kw = std::min<uint64_t>((watts + 500) / 1000, 99);
    std::snprintf(text, sizeof text, "%llukW", static_cast<unsigned long long>(kw));
  }
  return text;
}

MetricCardView MakePowerCard(const HostState& state, const BatteryMetricState& battery) {
  MetricCardView view{.title = "Power",
                      .value = "--",
                      .show_bar = false,
                      .layout = CardLayout::kBattery,
                      .power_mode = true};
  const bool cpu_ok = battery.cpu_power_availability == protocol::Availability::kAvailable;
  const bool gpu_ok = battery.gpu_power_availability == protocol::Availability::kAvailable;
  const bool cpu_exists = PowerSourceExists(battery.cpu_power_availability);
  const bool gpu_exists = PowerSourceExists(battery.gpu_power_availability);

  if (!cpu_ok && !gpu_ok) {
    // At least one source exists on this Host; report why no reading is live
    // right now without claiming 0 W or flipping to "No battery".
    const auto cause = (battery.cpu_power_availability == protocol::Availability::kError ||
                        battery.gpu_power_availability == protocol::Availability::kError)
                           ? protocol::Availability::kError
                           : protocol::Availability::kTemporarilyUnavailable;
    view.note = AvailabilityNote(cause);
    return view;
  }

  const bool retained =
      state.LinkLost() || battery.power_freshness == protocol::Freshness::kStale;
  const uint64_t cpu_w = cpu_ok ? RoundWatts(battery.cpu_power_mw) : 0;
  const uint64_t gpu_w = gpu_ok ? RoundWatts(battery.gpu_power_mw) : 0;
  view.has_value = true;
  view.dimmed = retained;
  const std::string prefix = retained ? "Last " : "";

  if (cpu_ok) view.cpu_watts = FormatWatts(cpu_w);
  if (gpu_ok) view.gpu_watts = FormatWatts(gpu_w);
  if (cpu_ok && gpu_ok) {
    // Sum the rounded component watts so the headline and breakdown never
    // disagree by 1 W on the same card.
    view.value = prefix + FormatWatts(cpu_w + gpu_w);
    view.detail = "CPU + GPU";
  } else if (cpu_ok) {
    view.value = prefix + FormatWatts(cpu_w);
    view.detail = "CPU package";
    if (gpu_exists) {
      view.meter_caption = std::string("GPU ") + AvailabilityNote(battery.gpu_power_availability);
    }
  } else {
    view.value = prefix + FormatWatts(gpu_w);
    view.detail = "GPU";
    if (cpu_exists) {
      view.meter_caption = std::string("CPU ") + AvailabilityNote(battery.cpu_power_availability);
    }
  }
  return view;
}

}  // namespace

// Battery: a cell filled to the charge with a bolt while on power, the charge
// as the value with the time left (or the state) under it, and a health meter
// (maximum capacity) captioned by the condition. The two halves are
// independent: each has its own availability and retained-and-dimmed state; a
// retained health is captioned "Last". On a batteryless host (charge Absent)
// whose power keys report at least one existing CPU package or GPU power
// source, the panel switches to Power mode; otherwise it shows `--` plus "No
// battery", never 0%, and is not dimmed as if it were stale.
MetricCardView MakeBatteryCard(const HostState& state, uint64_t /*now_ms*/) {
  MetricCardView view{.title = "Battery", .value = "--", .layout = CardLayout::kBattery};
  const BatteryMetricState& battery = state.battery;
  if (!battery.has_data) return view;
  if (battery.charge_availability == protocol::Availability::kAbsent) {
    if (battery.has_power && (PowerSourceExists(battery.cpu_power_availability) ||
                              PowerSourceExists(battery.gpu_power_availability))) {
      return MakePowerCard(state, battery);
    }
    view.note = "No battery";
    return view;
  }
  if (battery.charge_availability != protocol::Availability::kAvailable) {
    // `--` always carries its cause; the health half is not shown without a charge.
    view.note = AvailabilityNote(battery.charge_availability);
    return view;
  }
  const bool link_lost = state.LinkLost();
  const bool charge_retained = link_lost || battery.charge_freshness == protocol::Freshness::kStale;
  // The decoder refuses a per-mille value over 1000.
  view.value = std::string(charge_retained ? "Last " : "") +
               std::to_string(battery.charge_per_mille / 10) + "%";
  view.has_value = true;
  view.bar_per_mille = battery.charge_per_mille;
  view.dimmed = charge_retained;
  view.detail = DetailText(battery.state, battery.time_remaining_min);
  view.charging = battery.state == protocol::BatteryState::kCharging ||
                  battery.state == protocol::BatteryState::kCharged;

  if (battery.condition_availability == protocol::Availability::kAvailable) {
    const bool retained = link_lost || battery.condition_freshness == protocol::Freshness::kStale;
    view.meter_caption = retained ? "Last" : ConditionCaption(battery.condition);
    // The wire sends 0 for an unknown maximum capacity.
    const uint16_t capacity = battery.max_capacity_per_mille;
    view.meter_value = capacity != 0 ? std::to_string(capacity / 10) + "%" : "--";
    view.show_meter = capacity != 0;
    view.meter_per_mille = capacity;
    view.dimmed = view.dimmed || retained;
  } else {
    // No value and no bar: the cause takes the whole meter line.
    view.meter_caption = std::string("Health ") + AvailabilityNote(battery.condition_availability);
  }
  return view;
}

}  // namespace firmware::domain
