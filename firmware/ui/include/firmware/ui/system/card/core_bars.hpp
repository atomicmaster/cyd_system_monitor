// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <lvgl.h>

#include <cstddef>
#include <vector>

#include "firmware/domain/card_registry.hpp"

namespace firmware::ui::system {

// Where the bars go: one line for up to 16 logical processors, two above that.
// A line holds an even number, so the two threads of a core stay together.
struct CoreBarLayout {
  size_t lines = 1;
  size_t per_line = 0;
  int32_t bar_width = 0;
  int32_t gap = 0;
  int32_t line_height = 0;
  int32_t left = 0;  // of the first bar, in the drawing area
};

// One small bar per logical processor under the CPU dial, in the computer's own
// order, its height the load. The kind of core shows twice, in the colour and
// in the height of the bar's track, so it does not depend on colour alone. One
// object draws them all: an object each would not fit the LVGL pool.
class CoreBars {
 public:
  static constexpr int32_t kWidth = 95;  // 32 bars of 2 px with 1 px between
  static constexpr int32_t kHeight = 15;

  // At the bottom centre of `parent`, hidden until there are bars.
  explicit CoreBars(lv_obj_t* parent);
  CoreBars(const CoreBars&) = delete;
  CoreBars& operator=(const CoreBars&) = delete;

  // `retained` keeps the tracks and empties them, as the dial does.
  void Update(const std::vector<firmware::domain::CoreBar>& bars, bool retained);

  static CoreBarLayout Layout(size_t count);
  // The track height of a core kind on a line of `line_height`.
  static int32_t TrackHeight(firmware::domain::protocol::CoreKind kind, int32_t line_height);

  lv_obj_t* root() const { return root_; }

 private:
  static void OnDraw(lv_event_t* event);
  void Draw(lv_layer_t* layer) const;

  lv_obj_t* root_;
  std::vector<firmware::domain::CoreBar> bars_;
  bool retained_ = false;
};

}  // namespace firmware::ui::system
