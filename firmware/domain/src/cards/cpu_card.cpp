// SPDX-License-Identifier: Apache-2.0
#include "firmware/domain/card_registry.hpp"
#include "firmware/domain/cpu_view.hpp"

namespace firmware::domain {

namespace {

// The bars belong to a CPU value: without one the note takes their place. Bars
// that stopped arriving while the total still does are dropped; on a retained
// card they stay, and the card draws them empty like its arc.
std::vector<CoreBar> CoreBars(const HostState& state, const CpuView& view) {
  const CoresMetricState& cores = state.cores;
  std::vector<CoreBar> bars;
  if (!view.has_value || !cores.has_data ||
      (cores.freshness == protocol::Freshness::kStale && !view.dimmed))
    return bars;
  bars.reserve(cores.count);
  for (size_t i = 0; i < cores.count; ++i)
    bars.push_back({.load_percent = cores.load[i], .kind = cores.kind[i]});
  return bars;
}

}  // namespace

// The CPU card is the existing CpuView minus its status bar, plus one bar per
// logical processor when the Host reports them.
MetricCardView MakeCpuCard(const HostState& state, uint64_t now_ms) {
  const CpuView view = MakeCpuView(state, now_ms);
  return {.title = "CPU",
          .value = view.value,
          .note = view.note,
          .has_value = view.has_value,
          .layout = CardLayout::kDial,
          .dimmed = view.dimmed,
          .bar_per_mille = view.bar_per_mille,
          .cores = CoreBars(state, view)};
}

}  // namespace firmware::domain
