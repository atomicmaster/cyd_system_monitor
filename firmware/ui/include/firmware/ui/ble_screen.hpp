// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <lvgl.h>

#include <array>
#include <functional>
#include <optional>

#include "firmware/domain/radio_view.hpp"
#include "firmware/ui/radio_list.hpp"

namespace firmware::ui {

// Inspectable passive BLE advertisement screen (TB11): sits below the
// persistent status bar, summarizes advertisement rate, transmitter count,
// drops and evictions, scrolls up to 128 transmitters using recycled widgets,
// and opens a detail view showing all retained fields.
class BleScreen {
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

  BleScreen(lv_obj_t* parent, Actions actions);
  ~BleScreen();
  BleScreen(const BleScreen&) = delete;
  BleScreen& operator=(const BleScreen&) = delete;

  firmware::domain::BleQuery query() const;
  void Update(const firmware::domain::BleSnapshot& snapshot);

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
  firmware::domain::BleSnapshot snapshot_{};
  bool has_snapshot_ = false;
  uint16_t query_first_row_ = 0;
  std::optional<firmware::domain::BleKey> selected_key_;
  std::optional<firmware::domain::BleRow> provisional_selected_;
  bool awaiting_selection_snapshot_ = false;
  std::array<std::optional<firmware::domain::BleRow>, RadioList::kPoolSlots> slot_rows_{};
  std::optional<firmware::domain::BleRow> pressed_row_;
  RadioList list_;
};

}  // namespace firmware::ui
