// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <lvgl.h>

#include <array>
#include <cstddef>
#include <cstdint>
#include <functional>
#include <string>

#include "firmware/domain/radio_view.hpp"

namespace firmware::ui {

// Formatting helpers shared by the WiFi and BLE screens.
std::string FormatMacAddress(const firmware::domain::MacAddress& address);
std::string FormatAge(uint16_t age_s);
std::string FormatRateX10(uint32_t rate_x10);
std::string FormatRssi(bool valid, int8_t rssi_dbm, bool verbose);

// Visual variant of a row's leading badge: always paired with text so colour
// never carries meaning alone.
enum class BadgeStyle : uint8_t {
  kPrimaryPill,    // rounded pill, cyan outline (WiFi BSS, BLE Public)
  kSecondaryBox,   // square-cornered box, violet outline (WiFi TX)
  kTertiaryPill,   // rounded pill, blue outline (BLE Random RPA / NRPA)
  kQuaternaryBox,  // square-cornered box, teal outline (BLE Random static)
  kMutedBox,       // square-cornered box, muted outline (BLE Random reserved)
};

struct RadioListRowView {
  const char* badge = "";
  BadgeStyle badge_style = BadgeStyle::kPrimaryPill;
  std::string primary;  // already escaped; clipped with dots in the list
  std::string rssi;
  std::string meta;
  std::string age;

  bool operator==(const RadioListRowView& other) const = default;
};

struct RadioSummaryView {
  std::string line1;
  std::string line2;
  bool suppress_rows = false;  // true for Radio disabled / Radio fault
  std::string empty_message;   // shown when suppress_rows || total_rows == 0
  // A button under empty_message (static text), or null for none.
  const char* empty_action = nullptr;
};

struct RadioDetailView {
  std::string header_tag;  // e.g. "Detail" or "Expired"
  std::string kind_line;   // e.g. "Observed BSS", "Observed Transmitter", "Entry expired"
  bool kind_accent = true;
  std::string title;  // full escaped label or address (wrapped)
  std::string body;   // newline-separated retained fields (wrapped)
};

// Shared shell for WiFi (TB10) and BLE (TB11): sits below the persistent
// status bar (y = 28..239), reuses 5 custom-drawn row widgets across up to
// 128 virtual rows, freezes rows under a finger while pressing or scrolling,
// and tears down the inactive List or Detail body via lv_async_call so only
// one lives in the LVGL pool at a time.
class RadioList {
 public:
  static constexpr int32_t kTopOffset = 28;
  static constexpr int32_t kWidth = 320;
  static constexpr int32_t kHeight = 240 - kTopOffset;
  static constexpr int32_t kHeaderHeight = 32;
  static constexpr int32_t kSummaryHeight = 36;
  static constexpr int32_t kRowHeight = 36;
  static constexpr int32_t kViewportHeight = 144;  // 4 full rows of 36 px
  static constexpr size_t kPoolSlots = 5;

  enum class Mode : uint8_t { kList, kDetail };

  struct Delegate {
    // Invoked asynchronously outside the Back button's event callback.
    std::function<void()> on_back_from_list;
    // The empty_action button was tapped; asynchronous too, as the owner may
    // destroy the screen in it.
    std::function<void()> on_empty_action;
    // Scroll window moved enough to need a different snapshot page.
    std::function<void(uint16_t first_row)> on_scroll_window;
    // Touch lifecycle on visible row slots so the screen captures identity at press.
    std::function<void(size_t slot_index)> on_row_pressed;
    std::function<void()> on_row_press_cancelled;
    std::function<void(size_t slot_index)> on_row_clicked;
    // Back pressed while in detail (returns to the list at the same scroll position).
    std::function<void()> on_back_from_detail;
    // Populate one row from the current snapshot; returns false if outside its page.
    std::function<bool(size_t slot_index, uint16_t row_index, RadioListRowView& out)> fill_row;
    // Populate the detail view from the current snapshot.
    std::function<void(RadioDetailView& out)> fill_detail;
  };

  RadioList(lv_obj_t* parent, const char* title, Delegate delegate);
  ~RadioList();
  RadioList(const RadioList&) = delete;
  RadioList& operator=(const RadioList&) = delete;

  // Apply the latest snapshot to whichever mode is active. Safe to call at 1 Hz
  // or faster: unchanged values touch nothing and flush 0 pixels.
  void RefreshList(const RadioSummaryView& summary, uint16_t total_rows, uint16_t page_first_row,
                   uint8_t page_row_count);
  void RefreshDetail();

  // Transition between List and Detail (deferred when inside an LVGL callback).
  void EnterDetail();
  void ExitDetail();

  uint16_t requested_first_row() const { return requested_first_row_; }
  Mode mode() const { return mode_; }
  bool in_event_cb() const { return in_event_cb_; }

  // Read-only accessors for simulator verification.
  lv_obj_t* root() const { return root_; }
  lv_obj_t* back_button() const { return back_button_; }
  lv_obj_t* header_tag_label() const { return header_tag_; }
  lv_obj_t* summary_line1_label() const { return summary_line1_; }
  lv_obj_t* summary_line2_label() const { return summary_line2_; }
  lv_obj_t* viewport() const { return viewport_; }
  lv_obj_t* detail_body() const { return detail_body_; }
  lv_obj_t* empty_action_button() const { return empty_action_; }  // null when none
  lv_obj_t* row_slot(size_t index) const {
    return index < kPoolSlots ? slots_[index].row : nullptr;
  }
  const RadioListRowView* slot_view(size_t index) const {
    return (index < kPoolSlots && slots_[index].row != nullptr && slots_[index].has_data)
               ? &slots_[index].view
               : nullptr;
  }
  const std::string& slot_primary_clipped(size_t index) const {
    return slots_[index].primary_clipped;
  }

 private:
  friend struct RadioListEvents;

  struct SlotWidgets {
    RadioList* owner = nullptr;
    size_t slot_index = 0;
    lv_obj_t* row = nullptr;
    int32_t bound_index = -1;
    int32_t y = 0;
    bool has_data = false;
    bool loading = false;
    RadioListRowView view{};
    std::string primary_clipped;
    std::string meta_clipped;
  };

  bool Frozen() const {
    return row_pressed_ || scrolling_ || (viewport_ != nullptr && lv_obj_is_scrolling(viewport_));
  }
  void ScheduleDeferred();
  static void FlushDeferred(void* user_data);
  void ApplyPendingMode();

  void BuildListBody();
  void DestroyListBody();
  void BuildDetailBody();
  void DestroyDetailBody();

  void DrawRootRules(lv_layer_t* layer) const;
  void DrawSlot(const SlotWidgets& slot, lv_layer_t* layer) const;

  void ApplySummaryAndState();
  void SyncEmptyAction(const char* text);
  void UpdateSpacerHeight(uint16_t effective_rows);
  void SyncVisibleSlots(bool allow_overwrite_frozen);
  void UpdatePositionTag();
  void MaybeRequestScrollWindow(int32_t top_row);

  void OnBackClicked();
  void OnEmptyActionClicked();
  void OnViewportScrollBegin();
  void OnViewportScroll();
  void OnViewportScrollEnd();
  void OnRowPressed(size_t slot_index);
  void OnRowReleased();
  void OnRowPressLost();
  void OnRowClicked(size_t slot_index);

  Delegate delegate_;
  lv_obj_t* root_ = nullptr;
  lv_obj_t* back_button_ = nullptr;
  lv_obj_t* title_label_ = nullptr;
  lv_obj_t* header_tag_ = nullptr;

  // List body (non-null only while shown_mode_ == kList).
  lv_obj_t* summary_line1_ = nullptr;
  lv_obj_t* summary_line2_ = nullptr;
  lv_obj_t* viewport_ = nullptr;
  lv_obj_t* spacer_ = nullptr;
  lv_obj_t* empty_label_ = nullptr;
  lv_obj_t* empty_action_ = nullptr;
  std::array<SlotWidgets, kPoolSlots> slots_{};
  int32_t spacer_height_ = 0;

  // Detail body (non-null only while shown_mode_ == kDetail).
  lv_obj_t* detail_body_ = nullptr;
  lv_obj_t* detail_kind_ = nullptr;
  bool detail_kind_accent_ = true;
  lv_obj_t* detail_title_ = nullptr;
  lv_obj_t* detail_fields_ = nullptr;
  lv_obj_t* detail_alerts_ = nullptr;

  // Latest list metadata retained across Detail round-trips and deferred updates.
  RadioSummaryView summary_{};
  uint16_t total_rows_ = 0;
  uint16_t page_first_row_ = 0;
  uint8_t page_row_count_ = 0;
  uint16_t requested_first_row_ = 0;
  int32_t saved_scroll_y_ = 0;

  Mode mode_ = Mode::kList;
  Mode shown_mode_ = Mode::kList;
  bool mode_dirty_ = false;
  bool leave_requested_ = false;  // Back or the empty action, whichever came first
  bool back_pending_ = false;
  bool empty_action_pending_ = false;
  bool deferred_scheduled_ = false;
  bool in_event_cb_ = false;
  bool restoring_scroll_ = false;
  bool row_pressed_ = false;
  bool scrolling_ = false;
  bool deferred_list_refresh_ = false;
};

}  // namespace firmware::ui
