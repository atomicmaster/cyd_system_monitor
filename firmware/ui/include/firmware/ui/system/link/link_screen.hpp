// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <lvgl.h>

#include <array>
#include <functional>
#include <memory>
#include <optional>
#include <span>
#include <string>
#include <utility>
#include <vector>

#include "firmware/domain/agents_bar.hpp"
#include "firmware/domain/coverage.hpp"
#include "firmware/domain/cpu_view.hpp"
#include "firmware/domain/link_view.hpp"
#include "firmware/ui/ble_screen.hpp"
#include "firmware/ui/system/settings/settings_panel.hpp"
#include "firmware/ui/system/system_screen.hpp"
#include "firmware/ui/wifi_screen.hpp"

namespace firmware::ui::system {

// Callbacks from LinkScreen's pairing and computer-management screens back to
// the caller that owns HostLink.
struct LinkActions {
  std::function<void(uint32_t request, bool accepted,
                     std::optional<firmware::domain::Identity> remove)>
      answer;
  std::function<bool(const firmware::domain::Identity&)> forget;  // false: could not be stored
};

// The Overview (SystemScreen) plus the pairing prompt flow (free place or
// replacing one of five paired computers) and the Host link sheet (versions,
// Computers list, removal confirmation, and any link fault), and the WiFi and
// BLE screens. Only one of them is open at a time. All overlay
// screens are built on demand and torn down before building the next so the
// LVGL pool stays within budget.
class LinkScreen {
 public:
  enum class SheetPage { kClosed, kDetails, kComputers, kRemoving };
  enum class PromptStep { kInitial, kChoosing, kConfirming };

  // `on_settings` is called with every change made in the clock settings panel
  // (opened by tapping the status bar); persisting it is the caller's job.
  LinkScreen(lv_obj_t* parent, LinkActions actions, SettingsPanel::ChangeCallback on_settings,
             const firmware::domain::DisplaySettings& initial,
             SettingsPanel::Actions settings_actions = {});
  ~LinkScreen();
  LinkScreen(const LinkScreen&) = delete;
  LinkScreen& operator=(const LinkScreen&) = delete;

  void Update(const firmware::domain::CpuView& status,
              std::span<const firmware::domain::MetricCardView> cards,
              const firmware::domain::LinkView& link,
              const firmware::domain::AgentsBarView& agents = {},
              const firmware::domain::CoverageStatus& coverage = {});

  const SystemScreen& system() const { return system_; }
  SystemScreen& system() { return system_; }
  SettingsPanel& settings_panel() { return *settings_panel_; }
  const firmware::domain::DisplaySettings& settings() const { return settings_; }

  // The open radio screen, if any. A tap on a radio's slot in the status bar
  // opens it; its Back, a tap anywhere on the status bar and a pairing prompt
  // close it, and so does the way to Settings that a disabled radio offers. The owner feeds it: at
  // 1 Hz, and at once when TakeRadioDue says so.
  WifiScreen* wifi_screen() { return wifi_screen_.get(); }
  BleScreen* ble_screen() { return ble_screen_.get(); }
  // True once after a radio screen opened, scrolled or changed its selection.
  bool TakeRadioDue() { return std::exchange(radio_due_, false); }

  SheetPage sheet_page() const { return sheet_page_; }
  PromptStep prompt_step() const { return prompt_step_; }
  bool about_visible() const { return about_panel_ != nullptr; }
  bool prompt_visible() const { return prompt_panel_ != nullptr; }

  lv_obj_t* about_panel() const { return about_panel_; }
  lv_obj_t* about_scrim() const { return about_scrim_; }
  lv_obj_t* about_done_button() const { return about_done_; }
  lv_obj_t* computers_entry_row() const { return computers_entry_; }
  lv_obj_t* fault_label() const { return fault_label_; }
  lv_obj_t* sheet_cancel_button() const { return sheet_cancel_; }
  lv_obj_t* sheet_remove_button() const { return sheet_remove_; }
  lv_obj_t* remove_error_label() const { return remove_error_; }
  size_t sheet_row_count() const { return sheet_row_count_; }
  lv_obj_t* sheet_row(size_t index) const {
    return index < sheet_row_count_ ? sheet_rows_[index] : nullptr;
  }

  lv_obj_t* prompt_panel() const { return prompt_panel_; }
  lv_obj_t* prompt_title() const { return prompt_title_; }
  lv_obj_t* prompt_name_label() const { return prompt_name_; }
  lv_obj_t* prompt_remove_label() const { return prompt_remove_label_; }
  lv_obj_t* code_label() const { return code_label_; }
  lv_obj_t* prompt_hint() const { return prompt_hint_; }
  lv_obj_t* prompt_secondary_button() const { return prompt_secondary_; }
  lv_obj_t* prompt_primary_button() const { return prompt_primary_; }
  size_t prompt_row_count() const { return prompt_row_count_; }
  lv_obj_t* prompt_row(size_t index) const {
    return index < prompt_row_count_ ? prompt_rows_[index] : nullptr;
  }

 private:
  friend struct LinkScreenEvents;
  struct RowTarget {
    LinkScreen* screen = nullptr;
    size_t index = 0;
  };

  bool PromptActive() const { return latest_prompt_.has_value() || prompt_panel_ != nullptr; }
  void OpenRadioScreen(firmware::domain::Radio radio);
  void CloseRadioScreen();
  void CloseSheetNow();
  void ScheduleRebuild();
  static void FlushDeferred(void* user_data);
  void ApplyPending();

  void DestroySheet(bool delete_scrim);
  void RebuildSheet();
  void BuildDetailsSheet();
  void BuildComputersSheet();
  void BuildRemovingSheet();

  void DestroyPrompt();
  void RebuildPrompt();
  void BuildPromptInitial();
  void BuildPromptChoosing();
  void BuildPromptConfirming();

  void CloseSheetAsync();
  void OnComputersEntry();
  void OnSheetComputerSelected(size_t index);
  void OnRemoveCancel();
  void OnRemoveConfirm();
  void OnPromptSecondary();
  void OnPromptPrimary();
  void OnPromptComputerSelected(size_t index);

  lv_obj_t* parent_ = nullptr;
  SystemScreen system_;
  firmware::domain::DisplaySettings settings_;
  std::unique_ptr<SettingsPanel> settings_panel_;
  std::unique_ptr<WifiScreen> wifi_screen_;
  std::unique_ptr<BleScreen> ble_screen_;
  lv_obj_t* radio_scrim_ = nullptr;  // takes the bar's taps while one is open
  bool radio_due_ = false;
  LinkActions actions_;
  std::array<RowTarget, firmware::domain::kMaxPairedHosts> row_targets_{};

  // Latest view data supplied by Update().
  std::vector<firmware::domain::LinkDetail> latest_details_;
  std::vector<firmware::domain::ComputerRow> latest_computers_;
  std::string latest_fault_;
  std::optional<firmware::domain::PairingPrompt> latest_prompt_;

  // Host link sheet state and currently rendered objects (all null while closed).
  SheetPage sheet_page_ = SheetPage::kClosed;
  SheetPage shown_sheet_page_ = SheetPage::kClosed;
  std::optional<firmware::domain::Identity> selected_sheet_computer_;
  bool remove_failed_ = false;
  std::vector<firmware::domain::LinkDetail> shown_details_;
  size_t shown_details_computer_count_ = 0;
  std::string shown_fault_;
  std::vector<firmware::domain::ComputerRow> shown_sheet_computers_;
  std::string shown_removing_label_;
  lv_obj_t* about_scrim_ = nullptr;
  lv_obj_t* about_panel_ = nullptr;
  lv_obj_t* about_done_ = nullptr;
  lv_obj_t* computers_entry_ = nullptr;
  lv_obj_t* fault_label_ = nullptr;
  lv_obj_t* sheet_cancel_ = nullptr;
  lv_obj_t* sheet_remove_ = nullptr;
  lv_obj_t* remove_error_ = nullptr;
  std::array<lv_obj_t*, firmware::domain::kMaxPairedHosts> sheet_rows_{};
  size_t sheet_row_count_ = 0;

  // Pairing prompt state and currently rendered objects (all null when no prompt).
  PromptStep prompt_step_ = PromptStep::kInitial;
  PromptStep shown_prompt_step_ = PromptStep::kInitial;
  std::optional<firmware::domain::PairingPrompt> shown_prompt_;
  std::optional<firmware::domain::Identity> selected_prompt_computer_;
  std::vector<firmware::domain::ComputerRow> shown_prompt_computers_;
  std::string shown_confirm_old_label_;
  lv_obj_t* prompt_panel_ = nullptr;
  lv_obj_t* prompt_title_ = nullptr;
  lv_obj_t* prompt_name_ = nullptr;
  lv_obj_t* prompt_remove_label_ = nullptr;
  lv_obj_t* code_label_ = nullptr;
  lv_obj_t* prompt_hint_ = nullptr;
  lv_obj_t* prompt_secondary_ = nullptr;
  lv_obj_t* prompt_primary_ = nullptr;
  std::array<lv_obj_t*, firmware::domain::kMaxPairedHosts> prompt_rows_{};
  size_t prompt_row_count_ = 0;

  bool sheet_dirty_ = false;
  bool prompt_dirty_ = false;
  bool rebuild_scheduled_ = false;
  bool in_event_cb_ = false;
};

}  // namespace firmware::ui::system
