// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <lvgl.h>

#include <array>
#include <functional>
#include <optional>

#include "firmware/domain/radio_view.hpp"
#include "firmware/ui/radio_list.hpp"

namespace firmware::ui {

// Inspectable 2.4 GHz WiFi observation screen (TB10): sits below the persistent
// status bar, summarizes channel/counts/rates/estimated airtime/drops, scrolls
// up to 128 BSS and transmitter rows using recycled widgets, and opens a detail
// view for a selected entry.
class WifiScreen {
 public:
  struct Actions {
    // Back from the list: the owner destroys the screen, maybe not at once.
    std::function<void()> back;
    // Scrolled or selected: the owner sends a new snapshot soon.
    std::function<void()> query_changed;
    // Asked for the settings while the radio is disabled; the owner may destroy
    // the screen.
    std::function<void()> open_settings;
  };

  WifiScreen(lv_obj_t* parent, Actions actions);
  ~WifiScreen();
  WifiScreen(const WifiScreen&) = delete;
  WifiScreen& operator=(const WifiScreen&) = delete;

  firmware::domain::WifiQuery query() const;
  void Update(const firmware::domain::WifiSnapshot& snapshot);

  // Read-only accessors for simulator checks.
  lv_obj_t* root() const { return list_.root(); }
  lv_obj_t* back_button() const { return list_.back_button(); }
  lv_obj_t* settings_button() const { return list_.empty_action_button(); }
  lv_obj_t* viewport() const { return list_.viewport(); }
  lv_obj_t* detail_body() const { return list_.detail_body(); }
  lv_obj_t* row_slot(size_t index) const { return list_.row_slot(index); }
  const RadioListRowView* slot_view(size_t index) const { return list_.slot_view(index); }
  const std::string& slot_primary_clipped(size_t index) const {
    return list_.slot_primary_clipped(index);
  }
  bool in_detail() const { return list_.mode() == RadioList::Mode::kDetail; }

 private:
  bool FillRow(size_t slot_index, uint16_t row_index, RadioListRowView& out);
  void FillDetail(RadioDetailView& out);
  void OnScrollWindow(uint16_t first_row);
  void OnRowPressed(size_t slot_index);
  void OnRowPressCancelled();
  void OnRowClicked(size_t slot_index);
  void OnBackFromDetail();

  Actions actions_;
  firmware::domain::WifiSnapshot snapshot_{};
  bool has_snapshot_ = false;
  uint16_t query_first_row_ = 0;
  std::optional<firmware::domain::WifiKey> selected_key_;
  std::optional<firmware::domain::WifiRow> provisional_selected_;
  bool awaiting_selection_snapshot_ = false;
  std::array<std::optional<firmware::domain::WifiRow>, RadioList::kPoolSlots> slot_rows_{};
  std::optional<firmware::domain::WifiRow> pressed_row_;
  RadioList list_;
};

}  // namespace firmware::ui
