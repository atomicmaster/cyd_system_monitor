// SPDX-License-Identifier: Apache-2.0
#include "firmware/ui/system/card/core_bars.hpp"

#include <algorithm>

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

uint32_t KindColor(CoreKind kind) {
  switch (kind) {
    case CoreKind::kFastest:
      return theme::kCoreFastest;
    case CoreKind::kEfficient:
      return theme::kCoreEfficient;
    case CoreKind::kLowPower:
      return theme::kCoreLowPower;
  }
  return theme::kCoreFastest;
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

int32_t CoreBars::TrackHeight(CoreKind kind, int32_t line_height) {
  const bool tall = line_height >= kOneLineHeight;
  switch (kind) {
    case CoreKind::kFastest:
      return line_height;
    case CoreKind::kEfficient:
      return line_height - (tall ? 3 : 2);
    case CoreKind::kLowPower:
      return line_height - (tall ? 6 : 4);
  }
  return line_height;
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
  for (size_t i = 0; i < bars_.size(); ++i) {
    const CoreBar& bar = bars_[i];
    const auto line = static_cast<int32_t>(i / layout.per_line);
    const auto column = static_cast<int32_t>(i % layout.per_line);
    const int32_t below = static_cast<int32_t>(layout.lines) - 1 - line;
    lv_area_t rect;
    rect.x1 = area.x1 + layout.left + column * (layout.bar_width + layout.gap);
    rect.x2 = rect.x1 + layout.bar_width - 1;
    rect.y2 = area.y2 - below * (layout.line_height + kLineGap);
    const int32_t track = TrackHeight(bar.kind, layout.line_height);
    int32_t fill = 0;
    if (!retained_ && bar.load_percent >= kVisibleLoad)
      fill = std::clamp<int32_t>((bar.load_percent * track + 50) / 100, 1, track);
    if (fill < track) {
      const int32_t bottom = rect.y2;
      rect.y1 = bottom - track + 1;
      rect.y2 = bottom - fill;
      dsc.bg_color = theme::Color(theme::kTrack);
      lv_draw_rect(layer, &dsc, &rect);
      rect.y2 = bottom;
    }
    if (fill > 0) {
      rect.y1 = rect.y2 - fill + 1;
      dsc.bg_color = theme::Color(KindColor(bar.kind));
      lv_draw_rect(layer, &dsc, &rect);
    }
  }
}

}  // namespace firmware::ui::system
