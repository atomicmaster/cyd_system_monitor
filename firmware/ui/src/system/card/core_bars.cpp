// SPDX-License-Identifier: Apache-2.0
#include "firmware/ui/system/card/core_bars.hpp"

#include <algorithm>
#include <iterator>

#include "firmware/ui/theme.hpp"

namespace firmware::ui::system {
namespace {

using firmware::domain::CoreBar;
using firmware::domain::protocol::CoreKind;

constexpr size_t kOneLineMax = 16;
constexpr int32_t kOneLineHeight = 11;
constexpr int32_t kTwoLineHeight = 7;
constexpr int32_t kLineGap = 1;
constexpr int32_t kMaxBarWidth = 8;
// A load below this shows an empty track; from here on at least one pixel.
constexpr int32_t kVisibleLoad = 3;

// How much of its core's colour an empty bar shows, of 255.
constexpr uint8_t kTrackTint = 56;

uint32_t KindColor(CoreKind kind) {
  switch (kind) {
    case CoreKind::kPerformance:
      return theme::kCorePerformance;
    case CoreKind::kEfficient:
      return theme::kCoreEfficient;
    case CoreKind::kLowPower:
      return theme::kCoreLowPower;
    case CoreKind::kSuper:
      return theme::kCoreSuper;
    case CoreKind::kVCache:
      return theme::kCoreVCache;
  }
  return theme::kCorePerformance;
}

// 0 is the fastest a core can be.
int32_t Speed(CoreKind kind) {
  switch (kind) {
    case CoreKind::kSuper:
      return 0;
    case CoreKind::kPerformance:
    case CoreKind::kVCache:
      return 1;
    case CoreKind::kEfficient:
      return 2;
    case CoreKind::kLowPower:
      return 3;
  }
  return 1;
}

}  // namespace

CoreBars::CoreBars(lv_obj_t* parent) : root_(lv_obj_create(parent)) {
  lv_obj_remove_style_all(root_);
  lv_obj_remove_flag(root_, LV_OBJ_FLAG_CLICKABLE);
  lv_obj_remove_flag(root_, LV_OBJ_FLAG_SCROLLABLE);
  lv_obj_add_flag(root_, LV_OBJ_FLAG_HIDDEN);
  lv_obj_set_size(root_, kWidth, kHeight);
  lv_obj_align(root_, LV_ALIGN_BOTTOM_MID, 0, 0);
  lv_obj_add_event_cb(root_, OnDraw, LV_EVENT_DRAW_MAIN, this);
}

void CoreBars::Update(const std::vector<CoreBar>& bars, bool retained) {
  const auto same = [](const CoreBar& a, const CoreBar& b) {
    return a.load_percent == b.load_percent && a.kind == b.kind;
  };
  if (retained == retained_ &&
      std::equal(bars.begin(), bars.end(), bars_.begin(), bars_.end(), same)) {
    return;
  }
  bars_ = bars;
  retained_ = retained;
  if (bars_.empty()) {
    lv_obj_add_flag(root_, LV_OBJ_FLAG_HIDDEN);
  } else {
    lv_obj_remove_flag(root_, LV_OBJ_FLAG_HIDDEN);
    lv_obj_invalidate(root_);
  }
}

CoreBarLayout CoreBars::Layout(size_t count) {
  CoreBarLayout layout;
  if (count == 0) return layout;
  const bool two = count > kOneLineMax;
  layout.lines = two ? 2 : 1;
  layout.per_line = two ? ((count + 1) / 2 + 1) / 2 * 2 : count;
  layout.line_height = two ? kTwoLineHeight : kOneLineHeight;
  layout.gap = layout.per_line <= kOneLineMax ? 2 : 1;
  const auto bars = static_cast<int32_t>(layout.per_line);
  layout.bar_width = std::min(kMaxBarWidth, (kWidth - (bars - 1) * layout.gap) / bars);
  layout.left = (kWidth - bars * layout.bar_width - (bars - 1) * layout.gap) / 2;
  return layout;
}

int32_t CoreBars::SpeedRank(CoreKind kind, const std::vector<CoreBar>& bars) {
  bool present[4] = {};
  for (const CoreBar& bar : bars) present[Speed(bar.kind)] = true;
  return static_cast<int32_t>(std::count(present, present + Speed(kind), true));
}

int32_t CoreBars::TrackHeight(int32_t rank, int32_t line_height) {
  const int32_t step = line_height >= kOneLineHeight ? 3 : 2;
  return line_height - std::min<int32_t>(rank, 2) * step;
}

void CoreBars::OnDraw(lv_event_t* event) {
  static_cast<const CoreBars*>(lv_event_get_user_data(event))->Draw(lv_event_get_layer(event));
}

void CoreBars::Draw(lv_layer_t* layer) const {
  const CoreBarLayout layout = Layout(bars_.size());
  lv_area_t area;
  lv_obj_get_coords(root_, &area);
  lv_draw_rect_dsc_t dsc;
  lv_draw_rect_dsc_init(&dsc);
  dsc.bg_opa = lv_obj_get_style_opa_recursive(root_, LV_PART_MAIN);
  int32_t tracks[firmware::domain::protocol::kCoreKinds];
  for (size_t kind = 0; kind < std::size(tracks); ++kind)
    tracks[kind] = TrackHeight(SpeedRank(static_cast<CoreKind>(kind), bars_), layout.line_height);
  for (size_t i = 0; i < bars_.size(); ++i) {
    const CoreBar& bar = bars_[i];
    const auto line = static_cast<int32_t>(i / layout.per_line);
    const auto column = static_cast<int32_t>(i % layout.per_line);
    const int32_t below = static_cast<int32_t>(layout.lines) - 1 - line;
    lv_area_t rect;
    rect.x1 = area.x1 + layout.left + column * (layout.bar_width + layout.gap);
    rect.x2 = rect.x1 + layout.bar_width - 1;
    rect.y2 = area.y2 - below * (layout.line_height + kLineGap);
    const int32_t track = tracks[static_cast<size_t>(bar.kind)];
    const lv_color_t color = theme::Color(KindColor(bar.kind));
    int32_t fill = 0;
    if (!retained_ && bar.load_percent >= kVisibleLoad)
      fill = std::clamp<int32_t>((bar.load_percent * track + 50) / 100, 1, track);
    if (fill < track) {
      const int32_t bottom = rect.y2;
      rect.y1 = bottom - track + 1;
      rect.y2 = bottom - fill;
      dsc.bg_color = lv_color_mix(color, theme::Color(theme::kPanel), kTrackTint);
      lv_draw_rect(layer, &dsc, &rect);
      rect.y2 = bottom;
    }
    if (fill > 0) {
      rect.y1 = rect.y2 - fill + 1;
      dsc.bg_color = color;
      lv_draw_rect(layer, &dsc, &rect);
    }
  }
}

}  // namespace firmware::ui::system
