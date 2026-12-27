// SPDX-License-Identifier: Apache-2.0
#include "firmware/ui/system/link/link_screen.hpp"

#include <algorithm>

#include "firmware/ui/theme.hpp"

namespace firmware::ui::system {
namespace {

namespace domain = firmware::domain;

constexpr int32_t kSheetContentWidth = 300;
constexpr int32_t kPromptWidth = 304;
constexpr int32_t kPromptContentWidth = kPromptWidth - 22;  // 10 px pad each side + 1 px border
constexpr int32_t kRowHeight = 28;                          // resistive touch minimum
constexpr int32_t kDetailsRowHeight = 24;
constexpr int32_t kComputersEntryHeight = 30;
constexpr int32_t kButtonHeight = 28;
constexpr int32_t kPromptButtonHeight = 32;
constexpr int32_t kActionButtonWidth = 116;

struct EventGuard {
  bool& flag;
  explicit EventGuard(bool& f) : flag(f) { flag = true; }
  ~EventGuard() { flag = false; }
};

bool SameDetails(const std::vector<domain::LinkDetail>& a,
                 const std::vector<domain::LinkDetail>& b) {
  if (a.size() != b.size()) return false;
  for (size_t i = 0; i < a.size(); ++i) {
    if (a[i].label != b[i].label || a[i].value != b[i].value) return false;
  }
  return true;
}

bool SameComputers(const std::vector<domain::ComputerRow>& a,
                   const std::vector<domain::ComputerRow>& b) {
  if (a.size() != b.size()) return false;
  for (size_t i = 0; i < a.size(); ++i) {
    if (a[i].identity != b[i].identity || a[i].label != b[i].label ||
        a[i].connected != b[i].connected) {
      return false;
    }
  }
  return true;
}

bool SamePrompt(const std::optional<domain::PairingPrompt>& a,
                const std::optional<domain::PairingPrompt>& b) {
  if (a.has_value() != b.has_value()) return false;
  if (!a.has_value()) return true;
  return a->request == b->request && a->label == b->label && a->code == b->code &&
         a->full == b->full;
}

const domain::ComputerRow* FindComputer(const std::vector<domain::ComputerRow>& computers,
                                        const domain::Identity& identity) {
  for (const auto& row : computers) {
    if (row.identity == identity) return &row;
  }
  return nullptr;
}

// Single-line fixed-width label with trailing ellipsis: bounding height to one
// line makes LVGL's LV_LABEL_LONG_DOT ellipsize instead of wrapping.
lv_obj_t* MakeNameLabel(lv_obj_t* parent, int32_t width, const std::string& text) {
  const int32_t line_height = lv_font_get_line_height(&lv_font_montserrat_14) + 2;
  lv_obj_t* label = lv_label_create(parent);
  lv_obj_set_size(label, width, line_height);
  lv_label_set_long_mode(label, LV_LABEL_LONG_DOT);
  lv_label_set_text(label, text.c_str());
  return label;
}

lv_obj_t* MakePill(lv_obj_t* parent, const char* text, bool accent, int32_t width, int32_t height,
                   lv_event_cb_t cb, void* user_data) {
  lv_obj_t* button = lv_button_create(parent);
  lv_obj_set_size(button, width, height);
  theme::StyleActionButton(button, accent);
  lv_obj_t* label = lv_label_create(button);
  lv_label_set_text_static(label, text);
  lv_obj_center(label);
  lv_obj_add_event_cb(button, cb, LV_EVENT_CLICKED, user_data);
  return button;
}

lv_obj_t* MakeTappableRow(lv_obj_t* parent, int32_t width, int32_t height, int32_t y) {
  lv_obj_t* row = lv_obj_create(parent);
  lv_obj_remove_style_all(row);
  lv_obj_remove_flag(row, LV_OBJ_FLAG_SCROLLABLE);
  lv_obj_add_flag(row, LV_OBJ_FLAG_CLICKABLE);
  lv_obj_set_size(row, width, height);
  lv_obj_set_pos(row, 0, y);
  theme::StyleRowRule(row);
  theme::StylePressed(row);
  return row;
}

}  // namespace

struct LinkScreenEvents {
  static LinkScreen* Screen(lv_event_t* event) {
    return static_cast<LinkScreen*>(lv_event_get_user_data(event));
  }
  static void CloseSheet(lv_event_t* event) { Screen(event)->CloseSheetAsync(); }
  static void CloseRadio(lv_event_t* event) { Screen(event)->CloseRadioScreen(); }
  static void OpenComputers(lv_event_t* event) { Screen(event)->OnComputersEntry(); }
  static void SheetComputer(lv_event_t* event) {
    auto* target = static_cast<LinkScreen::RowTarget*>(lv_event_get_user_data(event));
    target->screen->OnSheetComputerSelected(target->index);
  }
  static void RemoveCancel(lv_event_t* event) { Screen(event)->OnRemoveCancel(); }
  static void RemoveConfirm(lv_event_t* event) { Screen(event)->OnRemoveConfirm(); }
  static void PromptSecondary(lv_event_t* event) { Screen(event)->OnPromptSecondary(); }
  static void PromptPrimary(lv_event_t* event) { Screen(event)->OnPromptPrimary(); }
  static void PromptComputer(lv_event_t* event) {
    auto* target = static_cast<LinkScreen::RowTarget*>(lv_event_get_user_data(event));
    target->screen->OnPromptComputerSelected(target->index);
  }
};

LinkScreen::LinkScreen(lv_obj_t* parent, LinkActions actions,
                       SettingsPanel::ChangeCallback on_settings,
                       const domain::DisplaySettings& initial,
                       SettingsPanel::Actions settings_actions)
    : parent_(parent), system_(parent), settings_(initial), actions_(std::move(actions)) {
  for (size_t i = 0; i < row_targets_.size(); ++i) {
    row_targets_[i] = {this, i};
  }
  settings_panel_ = std::make_unique<SettingsPanel>(
      parent,
      [this, on_settings = std::move(on_settings)](const domain::DisplaySettings& s) {
        settings_ = s;
        if (on_settings) on_settings(s);
      },
      std::move(settings_actions));

  // The pairing prompt has priority: it closes sheets and radio screens, and
  // blocks them while up.
  system_.SetStatusBarTapCallback([this]() {
    if (PromptActive()) return;
    CloseSheetNow();
    CloseRadioScreen();
    settings_panel_->Show(settings_, SettingsPanel::Section::kClock);
  });
  system_.SetRadioTapCallback([this](domain::Radio radio) {
    if (PromptActive()) return;
    CloseSheetNow();
    settings_panel_->Hide();
    OpenRadioScreen(radio);
  });
  system_.SetConnectionTapCallback([this]() {
    if (PromptActive()) return;
    settings_panel_->Hide();
    CloseRadioScreen();
    sheet_page_ = SheetPage::kDetails;
    selected_sheet_computer_.reset();
    remove_failed_ = false;
    sheet_dirty_ = true;
    // connection_label_ stays alive; when nothing is being deleted, build now.
    if (about_panel_ == nullptr && !rebuild_scheduled_) {
      ApplyPending();
    } else {
      ScheduleRebuild();
    }
  });
}

LinkScreen::~LinkScreen() {
  if (rebuild_scheduled_) {
    lv_async_call_cancel(&LinkScreen::FlushDeferred, this);
    rebuild_scheduled_ = false;
  }
  CloseRadioScreen();
  DestroySheet(true);
  DestroyPrompt();
  settings_panel_.reset();
}

void LinkScreen::CloseSheetNow() {
  if (sheet_page_ == SheetPage::kClosed && about_panel_ == nullptr) return;
  sheet_page_ = SheetPage::kClosed;
  selected_sheet_computer_.reset();
  remove_failed_ = false;
  sheet_dirty_ = false;
  DestroySheet(true);
}

void LinkScreen::OpenRadioScreen(domain::Radio radio) {
  if (radio == domain::Radio::kWifi ? wifi_screen_ != nullptr : ble_screen_ != nullptr) return;
  CloseRadioScreen();  // never both in the pool
  // Under the screen, so only the status bar's taps reach it: as with a sheet,
  // any tap on the bar leaves and never also opens something else.
  radio_scrim_ = theme::CreateScrim(parent_);
  lv_obj_add_event_cb(radio_scrim_, LinkScreenEvents::CloseRadio, LV_EVENT_CLICKED, this);
  const auto back = [this] { CloseRadioScreen(); };
  const auto query_changed = [this] { radio_due_ = true; };
  const auto open_settings = [this] {
    CloseRadioScreen();
    settings_panel_->Show(settings_, SettingsPanel::Section::kRadios);
  };
  if (radio == domain::Radio::kWifi) {
    wifi_screen_ = std::make_unique<WifiScreen>(
        parent_, WifiScreen::Actions{back, query_changed, open_settings});
  } else {
    ble_screen_ = std::make_unique<BleScreen>(
        parent_, BleScreen::Actions{back, query_changed, open_settings});
  }
  radio_due_ = true;
}

void LinkScreen::CloseRadioScreen() {
  wifi_screen_.reset();
  ble_screen_.reset();
  if (radio_scrim_ != nullptr) {
    lv_obj_delete(radio_scrim_);
    radio_scrim_ = nullptr;
  }
  radio_due_ = false;
}

void LinkScreen::ScheduleRebuild() {
  if (rebuild_scheduled_) return;
  rebuild_scheduled_ = true;
  lv_async_call(&LinkScreen::FlushDeferred, this);
}

void LinkScreen::FlushDeferred(void* user_data) {
  auto* self = static_cast<LinkScreen*>(user_data);
  self->rebuild_scheduled_ = false;
  self->ApplyPending();
}

void LinkScreen::ApplyPending() {
  // Always tear down/update the sheet before building a prompt so the two
  // never overlap in the LVGL pool.
  if (sheet_dirty_) {
    sheet_dirty_ = false;
    RebuildSheet();
  }
  if (prompt_dirty_) {
    prompt_dirty_ = false;
    RebuildPrompt();
  }
}

void LinkScreen::DestroySheet(bool delete_scrim) {
  if (about_panel_ != nullptr) {
    lv_obj_delete(about_panel_);
    about_panel_ = nullptr;
  }
  if (delete_scrim && about_scrim_ != nullptr) {
    lv_obj_delete(about_scrim_);
    about_scrim_ = nullptr;
  }
  about_done_ = nullptr;
  computers_entry_ = nullptr;
  fault_label_ = nullptr;
  sheet_cancel_ = nullptr;
  sheet_remove_ = nullptr;
  remove_error_ = nullptr;
  sheet_rows_.fill(nullptr);
  sheet_row_count_ = 0;
  shown_sheet_page_ = SheetPage::kClosed;
  shown_details_.clear();
  shown_details_computer_count_ = 0;
  shown_fault_.clear();
  shown_sheet_computers_.clear();
  shown_removing_label_.clear();
}

void LinkScreen::RebuildSheet() {
  if (sheet_page_ == SheetPage::kClosed) {
    DestroySheet(true);
    return;
  }
  // Delete the previous page's objects before building the next.
  DestroySheet(false);
  if (about_scrim_ == nullptr) {
    about_scrim_ = theme::CreateScrim(parent_);
    lv_obj_add_event_cb(about_scrim_, LinkScreenEvents::CloseSheet, LV_EVENT_CLICKED, this);
  }
  lv_obj_move_foreground(about_scrim_);

  switch (sheet_page_) {
    case SheetPage::kDetails:
      BuildDetailsSheet();
      break;
    case SheetPage::kComputers:
      BuildComputersSheet();
      break;
    case SheetPage::kRemoving:
      if (!selected_sheet_computer_.has_value() ||
          FindComputer(latest_computers_, *selected_sheet_computer_) == nullptr) {
        selected_sheet_computer_.reset();
        remove_failed_ = false;
        sheet_page_ = SheetPage::kComputers;
        BuildComputersSheet();
      } else {
        BuildRemovingSheet();
      }
      break;
    case SheetPage::kClosed:
      break;
  }
  if (about_panel_ != nullptr) lv_obj_move_foreground(about_panel_);
}

void LinkScreen::BuildDetailsSheet() {
  about_panel_ = lv_obj_create(parent_);
  theme::StyleSheet(about_panel_, 186);

  lv_obj_t* title = lv_label_create(about_panel_);
  theme::StyleHeading(title);
  lv_label_set_text_static(title, "Host link");
  lv_obj_align(title, LV_ALIGN_TOP_LEFT, 0, 4);

  about_done_ =
      MakePill(about_panel_, "Done", true, LV_SIZE_CONTENT, 26, LinkScreenEvents::CloseSheet, this);
  lv_obj_align(about_done_, LV_ALIGN_TOP_RIGHT, 0, 0);

  int32_t y = 32;
  for (const auto& detail : latest_details_) {
    lv_obj_t* row = lv_obj_create(about_panel_);
    lv_obj_remove_style_all(row);
    lv_obj_remove_flag(row,
                       static_cast<lv_obj_flag_t>(LV_OBJ_FLAG_CLICKABLE | LV_OBJ_FLAG_SCROLLABLE));
    lv_obj_set_size(row, kSheetContentWidth, kDetailsRowHeight);
    lv_obj_set_pos(row, 0, y);
    theme::StyleRowRule(row);

    lv_obj_t* label = lv_label_create(row);
    theme::StyleCaption(label);
    lv_label_set_text(label, detail.label.c_str());
    lv_obj_align(label, LV_ALIGN_LEFT_MID, 0, 0);

    lv_obj_t* value = lv_label_create(row);
    lv_label_set_text(value, detail.value.c_str());
    lv_obj_align(value, LV_ALIGN_RIGHT_MID, 0, 0);
    y += kDetailsRowHeight;
  }

  computers_entry_ = MakeTappableRow(about_panel_, kSheetContentWidth, kComputersEntryHeight, y);
  lv_obj_add_event_cb(computers_entry_, LinkScreenEvents::OpenComputers, LV_EVENT_CLICKED, this);

  lv_obj_t* comp_label = lv_label_create(computers_entry_);
  lv_label_set_text_static(comp_label, "Computers");
  lv_obj_align(comp_label, LV_ALIGN_LEFT_MID, 0, 0);

  const std::string count_text =
      std::to_string(latest_computers_.size()) + " of " + std::to_string(domain::kMaxPairedHosts);
  lv_obj_t* count = lv_label_create(computers_entry_);
  lv_label_set_text(count, count_text.c_str());
  lv_obj_align(count, LV_ALIGN_RIGHT_MID, -16, 0);

  lv_obj_t* chevron = lv_label_create(computers_entry_);
  theme::StyleCaption(chevron);
  lv_label_set_text_static(chevron, LV_SYMBOL_RIGHT);
  lv_obj_align(chevron, LV_ALIGN_RIGHT_MID, 0, 0);
  y += kComputersEntryHeight + 4;

  if (!latest_fault_.empty()) {
    fault_label_ = lv_label_create(about_panel_);
    theme::StyleNote(fault_label_);
    lv_obj_set_width(fault_label_, kSheetContentWidth);
    lv_obj_set_pos(fault_label_, 0, y);
    lv_label_set_text(fault_label_, latest_fault_.c_str());
  }

  shown_sheet_page_ = SheetPage::kDetails;
  shown_details_ = latest_details_;
  shown_details_computer_count_ = latest_computers_.size();
  shown_fault_ = latest_fault_;
}

void LinkScreen::BuildComputersSheet() {
  about_panel_ = lv_obj_create(parent_);
  theme::StyleSheet(about_panel_, 214);
  lv_obj_set_style_pad_top(about_panel_, 12, 0);
  lv_obj_set_style_pad_bottom(about_panel_, 8, 0);

  lv_obj_t* title = lv_label_create(about_panel_);
  theme::StyleHeading(title);
  lv_label_set_text_static(title, "Computers");
  lv_obj_align(title, LV_ALIGN_TOP_LEFT, 0, 0);

  if (latest_computers_.empty()) {
    lv_obj_t* empty = lv_label_create(about_panel_);
    theme::StyleCaption(empty);
    lv_label_set_text_static(empty, "No computers yet");
    lv_obj_set_pos(empty, 0, 26);
  } else {
    const size_t count = std::min(latest_computers_.size(), domain::kMaxPairedHosts);
    // Rows occupy content y = 20..160 (screen y = 59..198), strictly above
    // Removing's Remove button (screen y = 203..230).
    for (size_t i = 0; i < count; ++i) {
      const auto& computer = latest_computers_[i];
      lv_obj_t* row = MakeTappableRow(about_panel_, kSheetContentWidth, kRowHeight,
                                      20 + static_cast<int32_t>(i) * kRowHeight);
      lv_obj_add_event_cb(row, LinkScreenEvents::SheetComputer, LV_EVENT_CLICKED, &row_targets_[i]);

      lv_obj_t* chevron = lv_label_create(row);
      theme::StyleCaption(chevron);
      lv_label_set_text_static(chevron, LV_SYMBOL_RIGHT);
      lv_obj_align(chevron, LV_ALIGN_RIGHT_MID, 0, 0);

      int32_t name_width = kSheetContentWidth - 20;
      if (computer.connected) {
        lv_obj_t* connected = lv_label_create(row);
        theme::StyleStatusAccent(connected);
        lv_label_set_text_static(connected, "Connected");
        lv_obj_align(connected, LV_ALIGN_RIGHT_MID, -16, 0);
        // "Connected" in 12 pt is ~66 px plus 16 px chevron zone and 14 px gap.
        name_width = kSheetContentWidth - 96;
      }
      lv_obj_t* name = MakeNameLabel(row, name_width, computer.label);
      lv_obj_align(name, LV_ALIGN_LEFT_MID, 0, 0);
      sheet_rows_[i] = row;
    }
    sheet_row_count_ = count;
  }

  about_done_ = MakePill(about_panel_, "Done", true, LV_SIZE_CONTENT, kButtonHeight,
                         LinkScreenEvents::CloseSheet, this);
  lv_obj_align(about_done_, LV_ALIGN_BOTTOM_RIGHT, 0, 0);

  shown_sheet_page_ = SheetPage::kComputers;
  shown_sheet_computers_ = latest_computers_;
}

void LinkScreen::BuildRemovingSheet() {
  const auto* computer = FindComputer(latest_computers_, *selected_sheet_computer_);
  if (computer == nullptr) return;

  about_panel_ = lv_obj_create(parent_);
  theme::StyleSheet(about_panel_, 150);
  lv_obj_set_style_pad_bottom(about_panel_, 8, 0);

  lv_obj_t* title = lv_label_create(about_panel_);
  theme::StyleHeading(title);
  lv_label_set_text_static(title, "Remove this computer?");
  lv_obj_align(title, LV_ALIGN_TOP_LEFT, 0, 0);

  lv_obj_t* name = MakeNameLabel(about_panel_, kSheetContentWidth, computer->label);
  lv_obj_align(name, LV_ALIGN_TOP_LEFT, 0, 24);

  lv_obj_t* hint = lv_label_create(about_panel_);
  theme::StyleCaption(hint);
  lv_label_set_text_static(hint, "It must pair again to come back");
  lv_obj_align(hint, LV_ALIGN_TOP_LEFT, 0, 48);

  remove_error_ = lv_label_create(about_panel_);
  theme::StyleNote(remove_error_);
  lv_label_set_text_static(remove_error_, "Could not be saved");
  lv_obj_align(remove_error_, LV_ALIGN_TOP_LEFT, 0, 70);
  if (!remove_failed_) lv_obj_add_flag(remove_error_, LV_OBJ_FLAG_HIDDEN);

  sheet_cancel_ = MakePill(about_panel_, "Cancel", false, kActionButtonWidth, kButtonHeight,
                           LinkScreenEvents::RemoveCancel, this);
  lv_obj_align(sheet_cancel_, LV_ALIGN_BOTTOM_LEFT, 0, 0);

  sheet_remove_ = MakePill(about_panel_, "Remove", true, kActionButtonWidth, kButtonHeight,
                           LinkScreenEvents::RemoveConfirm, this);
  lv_obj_align(sheet_remove_, LV_ALIGN_BOTTOM_RIGHT, 0, 0);

  shown_sheet_page_ = SheetPage::kRemoving;
  shown_removing_label_ = computer->label;
}

void LinkScreen::DestroyPrompt() {
  if (prompt_panel_ != nullptr) {
    lv_obj_delete(prompt_panel_);
    prompt_panel_ = nullptr;
  }
  prompt_title_ = nullptr;
  prompt_name_ = nullptr;
  prompt_remove_label_ = nullptr;
  code_label_ = nullptr;
  prompt_hint_ = nullptr;
  prompt_secondary_ = nullptr;
  prompt_primary_ = nullptr;
  prompt_rows_.fill(nullptr);
  prompt_row_count_ = 0;
  shown_prompt_.reset();
  shown_prompt_step_ = PromptStep::kInitial;
  shown_prompt_computers_.clear();
  shown_confirm_old_label_.clear();
}

void LinkScreen::RebuildPrompt() {
  DestroyPrompt();
  if (!latest_prompt_.has_value()) return;

  switch (prompt_step_) {
    case PromptStep::kInitial:
      BuildPromptInitial();
      break;
    case PromptStep::kChoosing:
      if (!latest_prompt_->full) {
        prompt_step_ = PromptStep::kInitial;
        selected_prompt_computer_.reset();
        BuildPromptInitial();
      } else {
        BuildPromptChoosing();
      }
      break;
    case PromptStep::kConfirming:
      if (!latest_prompt_->full) {
        prompt_step_ = PromptStep::kInitial;
        selected_prompt_computer_.reset();
        BuildPromptInitial();
      } else if (!selected_prompt_computer_.has_value() ||
                 FindComputer(latest_computers_, *selected_prompt_computer_) == nullptr) {
        selected_prompt_computer_.reset();
        prompt_step_ = PromptStep::kChoosing;
        BuildPromptChoosing();
      } else {
        BuildPromptConfirming();
      }
      break;
  }
  if (prompt_panel_ != nullptr) lv_obj_move_foreground(prompt_panel_);
}

void LinkScreen::BuildPromptInitial() {
  const auto& prompt = *latest_prompt_;
  prompt_panel_ = lv_obj_create(parent_);
  theme::StylePromptPanel(prompt_panel_);
  lv_obj_set_size(prompt_panel_, kPromptWidth, 170);
  lv_obj_align(prompt_panel_, LV_ALIGN_CENTER, 0, 8);

  prompt_title_ = lv_label_create(prompt_panel_);
  theme::StyleHeading(prompt_title_);
  lv_label_set_text_static(prompt_title_,
                           prompt.full ? "Replace a computer?" : "Pair with this computer?");
  lv_obj_align(prompt_title_, LV_ALIGN_TOP_MID, 0, 0);

  prompt_name_ = MakeNameLabel(prompt_panel_, kPromptContentWidth, prompt.label);
  lv_obj_set_style_text_align(prompt_name_, LV_TEXT_ALIGN_CENTER, 0);
  lv_obj_align(prompt_name_, LV_ALIGN_TOP_MID, 0, 22);

  code_label_ = lv_label_create(prompt_panel_);
  theme::StyleCode(code_label_);
  lv_label_set_text(code_label_, prompt.code.c_str());
  lv_obj_align(code_label_, LV_ALIGN_TOP_MID, 0, 46);

  prompt_hint_ = lv_label_create(prompt_panel_);
  theme::StyleCaption(prompt_hint_);
  lv_obj_set_style_text_align(prompt_hint_, LV_TEXT_ALIGN_CENTER, 0);
  lv_label_set_text_static(
      prompt_hint_, prompt.full ? "All 5 places are used" : "The computer shows the same code");
  lv_obj_align(prompt_hint_, LV_ALIGN_TOP_MID, 0, 76);

  prompt_secondary_ = MakePill(prompt_panel_, "Decline", false, kActionButtonWidth,
                               kPromptButtonHeight, LinkScreenEvents::PromptSecondary, this);
  lv_obj_align(prompt_secondary_, LV_ALIGN_BOTTOM_LEFT, 0, 0);

  prompt_primary_ =
      MakePill(prompt_panel_, prompt.full ? "Choose" : "Confirm", true, kActionButtonWidth,
               kPromptButtonHeight, LinkScreenEvents::PromptPrimary, this);
  lv_obj_align(prompt_primary_, LV_ALIGN_BOTTOM_RIGHT, 0, 0);

  shown_prompt_ = prompt;
  shown_prompt_step_ = PromptStep::kInitial;
}

void LinkScreen::BuildPromptChoosing() {
  const auto& prompt = *latest_prompt_;
  prompt_panel_ = lv_obj_create(parent_);
  theme::StylePromptPanel(prompt_panel_);
  lv_obj_set_size(prompt_panel_, kPromptWidth, 210);
  lv_obj_set_style_pad_top(prompt_panel_, 6, 0);
  lv_obj_set_style_pad_bottom(prompt_panel_, 8, 0);
  lv_obj_align(prompt_panel_, LV_ALIGN_BOTTOM_MID, 0, -4);

  prompt_title_ = lv_label_create(prompt_panel_);
  theme::StyleHeading(prompt_title_);
  lv_label_set_text_static(prompt_title_, "Remove which computer?");
  lv_obj_align(prompt_title_, LV_ALIGN_TOP_LEFT, 0, 0);

  const size_t count = std::min(latest_computers_.size(), domain::kMaxPairedHosts);
  // Rows occupy content y = 22..162 (screen y = 55..194), strictly above
  // Confirming's Replace button (screen y = 199..226).
  for (size_t i = 0; i < count; ++i) {
    const auto& computer = latest_computers_[i];
    lv_obj_t* row = MakeTappableRow(prompt_panel_, kPromptContentWidth, kRowHeight,
                                    22 + static_cast<int32_t>(i) * kRowHeight);
    lv_obj_add_event_cb(row, LinkScreenEvents::PromptComputer, LV_EVENT_CLICKED, &row_targets_[i]);

    lv_obj_t* chevron = lv_label_create(row);
    theme::StyleCaption(chevron);
    lv_label_set_text_static(chevron, LV_SYMBOL_RIGHT);
    lv_obj_align(chevron, LV_ALIGN_RIGHT_MID, 0, 0);

    lv_obj_t* name = MakeNameLabel(row, kPromptContentWidth - 20, computer.label);
    lv_obj_align(name, LV_ALIGN_LEFT_MID, 0, 0);
    prompt_rows_[i] = row;
  }
  prompt_row_count_ = count;

  prompt_secondary_ = MakePill(prompt_panel_, "Back", false, 96, kButtonHeight,
                               LinkScreenEvents::PromptSecondary, this);
  lv_obj_align(prompt_secondary_, LV_ALIGN_BOTTOM_LEFT, 0, 0);

  shown_prompt_ = prompt;
  shown_prompt_step_ = PromptStep::kChoosing;
  shown_prompt_computers_ = latest_computers_;
}

void LinkScreen::BuildPromptConfirming() {
  const auto& prompt = *latest_prompt_;
  const auto* old_computer = FindComputer(latest_computers_, *selected_prompt_computer_);
  if (old_computer == nullptr) return;

  prompt_panel_ = lv_obj_create(parent_);
  theme::StylePromptPanel(prompt_panel_);
  lv_obj_set_size(prompt_panel_, kPromptWidth, 156);
  lv_obj_set_style_pad_top(prompt_panel_, 8, 0);
  lv_obj_set_style_pad_bottom(prompt_panel_, 8, 0);
  lv_obj_align(prompt_panel_, LV_ALIGN_BOTTOM_MID, 0, -4);

  prompt_title_ = lv_label_create(prompt_panel_);
  theme::StyleHeading(prompt_title_);
  lv_label_set_text_static(prompt_title_, "Replace this computer?");
  lv_obj_align(prompt_title_, LV_ALIGN_TOP_MID, 0, 0);

  prompt_remove_label_ =
      MakeNameLabel(prompt_panel_, kPromptContentWidth, "Remove " + old_computer->label);
  lv_obj_align(prompt_remove_label_, LV_ALIGN_TOP_LEFT, 0, 22);

  prompt_name_ = MakeNameLabel(prompt_panel_, kPromptContentWidth, "Add " + prompt.label);
  lv_obj_align(prompt_name_, LV_ALIGN_TOP_LEFT, 0, 42);

  code_label_ = lv_label_create(prompt_panel_);
  theme::StyleCode(code_label_);
  lv_label_set_text(code_label_, prompt.code.c_str());
  lv_obj_align(code_label_, LV_ALIGN_TOP_MID, 0, 68);

  prompt_secondary_ = MakePill(prompt_panel_, "Back", false, kActionButtonWidth, kButtonHeight,
                               LinkScreenEvents::PromptSecondary, this);
  lv_obj_align(prompt_secondary_, LV_ALIGN_BOTTOM_LEFT, 0, 0);

  prompt_primary_ = MakePill(prompt_panel_, "Replace", true, kActionButtonWidth, kButtonHeight,
                             LinkScreenEvents::PromptPrimary, this);
  lv_obj_align(prompt_primary_, LV_ALIGN_BOTTOM_RIGHT, 0, 0);

  shown_prompt_ = prompt;
  shown_prompt_step_ = PromptStep::kConfirming;
  shown_confirm_old_label_ = old_computer->label;
}

void LinkScreen::CloseSheetAsync() {
  if (rebuild_scheduled_) return;
  sheet_page_ = SheetPage::kClosed;
  selected_sheet_computer_.reset();
  remove_failed_ = false;
  sheet_dirty_ = true;
  ScheduleRebuild();
}

void LinkScreen::OnComputersEntry() {
  if (rebuild_scheduled_) return;
  sheet_page_ = SheetPage::kComputers;
  selected_sheet_computer_.reset();
  remove_failed_ = false;
  sheet_dirty_ = true;
  ScheduleRebuild();
}

void LinkScreen::OnSheetComputerSelected(size_t index) {
  if (rebuild_scheduled_ || index >= shown_sheet_computers_.size()) return;
  selected_sheet_computer_ = shown_sheet_computers_[index].identity;
  remove_failed_ = false;
  sheet_page_ = SheetPage::kRemoving;
  sheet_dirty_ = true;
  ScheduleRebuild();
}

void LinkScreen::OnRemoveCancel() {
  if (rebuild_scheduled_) return;
  selected_sheet_computer_.reset();
  remove_failed_ = false;
  sheet_page_ = SheetPage::kComputers;
  sheet_dirty_ = true;
  ScheduleRebuild();
}

void LinkScreen::OnRemoveConfirm() {
  if (rebuild_scheduled_ || !selected_sheet_computer_.has_value()) return;
  const domain::Identity target = *selected_sheet_computer_;
  bool ok = false;
  {
    EventGuard guard(in_event_cb_);
    ok = actions_.forget ? actions_.forget(target) : false;
  }
  if (PromptActive()) return;
  if (!ok) {
    remove_failed_ = true;
    if (remove_error_ != nullptr && !sheet_dirty_) {
      lv_obj_remove_flag(remove_error_, LV_OBJ_FLAG_HIDDEN);
    }
    return;
  }
  latest_computers_.erase(
      std::remove_if(latest_computers_.begin(), latest_computers_.end(),
                     [&](const domain::ComputerRow& row) { return row.identity == target; }),
      latest_computers_.end());
  selected_sheet_computer_.reset();
  remove_failed_ = false;
  sheet_page_ = SheetPage::kComputers;
  sheet_dirty_ = true;
  ScheduleRebuild();
}

void LinkScreen::OnPromptSecondary() {
  if (rebuild_scheduled_ || !shown_prompt_.has_value()) return;
  switch (shown_prompt_step_) {
    case PromptStep::kInitial: {
      const uint32_t request = shown_prompt_->request;
      EventGuard guard(in_event_cb_);
      if (actions_.answer) actions_.answer(request, false, std::nullopt);
      break;
    }
    case PromptStep::kChoosing:
      prompt_step_ = PromptStep::kInitial;
      selected_prompt_computer_.reset();
      prompt_dirty_ = true;
      ScheduleRebuild();
      break;
    case PromptStep::kConfirming:
      prompt_step_ = PromptStep::kChoosing;
      selected_prompt_computer_.reset();
      prompt_dirty_ = true;
      ScheduleRebuild();
      break;
  }
}

void LinkScreen::OnPromptPrimary() {
  if (rebuild_scheduled_ || !shown_prompt_.has_value()) return;
  switch (shown_prompt_step_) {
    case PromptStep::kInitial:
      if (shown_prompt_->full) {
        prompt_step_ = PromptStep::kChoosing;
        selected_prompt_computer_.reset();
        prompt_dirty_ = true;
        ScheduleRebuild();
      } else {
        const uint32_t request = shown_prompt_->request;
        EventGuard guard(in_event_cb_);
        if (actions_.answer) actions_.answer(request, true, std::nullopt);
      }
      break;
    case PromptStep::kChoosing:
      break;
    case PromptStep::kConfirming: {
      if (!selected_prompt_computer_.has_value()) return;
      const uint32_t request = shown_prompt_->request;
      const domain::Identity remove = *selected_prompt_computer_;
      EventGuard guard(in_event_cb_);
      if (actions_.answer) actions_.answer(request, true, remove);
      break;
    }
  }
}

void LinkScreen::OnPromptComputerSelected(size_t index) {
  if (rebuild_scheduled_ || !shown_prompt_.has_value() || index >= shown_prompt_computers_.size()) {
    return;
  }
  selected_prompt_computer_ = shown_prompt_computers_[index].identity;
  prompt_step_ = PromptStep::kConfirming;
  prompt_dirty_ = true;
  ScheduleRebuild();
}

void LinkScreen::Update(const domain::CpuView& status,
                        std::span<const domain::MetricCardView> cards, const domain::LinkView& link,
                        const domain::AgentsBarView& agents,
                        const domain::CoverageStatus& coverage) {
  system_.Update(status, cards, agents, coverage, link.fault);
  settings_panel_->SyncRadios();

  latest_details_ = link.details;
  latest_computers_ = link.computers;
  latest_fault_ = link.fault;
  latest_prompt_ = link.prompt;

  if (link.prompt.has_value()) {
    if (settings_panel_->visible()) settings_panel_->Hide();
    CloseRadioScreen();
    if (sheet_page_ != SheetPage::kClosed || about_panel_ != nullptr) {
      sheet_page_ = SheetPage::kClosed;
      selected_sheet_computer_.reset();
      remove_failed_ = false;
      sheet_dirty_ = true;
    }

    const bool new_request =
        !shown_prompt_.has_value() || shown_prompt_->request != link.prompt->request;
    if (new_request) {
      prompt_step_ = PromptStep::kInitial;
      selected_prompt_computer_.reset();
      prompt_dirty_ = true;
    } else if (!link.prompt->full && prompt_step_ != PromptStep::kInitial) {
      prompt_step_ = PromptStep::kInitial;
      selected_prompt_computer_.reset();
      prompt_dirty_ = true;
    } else if (prompt_step_ != shown_prompt_step_) {
      prompt_dirty_ = true;
    } else {
      switch (prompt_step_) {
        case PromptStep::kInitial:
          if (!SamePrompt(link.prompt, shown_prompt_)) prompt_dirty_ = true;
          break;
        case PromptStep::kChoosing:
          if (!SameComputers(link.computers, shown_prompt_computers_)) prompt_dirty_ = true;
          break;
        case PromptStep::kConfirming: {
          const auto* found = selected_prompt_computer_.has_value()
                                  ? FindComputer(link.computers, *selected_prompt_computer_)
                                  : nullptr;
          if (found == nullptr) {
            selected_prompt_computer_.reset();
            prompt_step_ = PromptStep::kChoosing;
            prompt_dirty_ = true;
          } else if (found->label != shown_confirm_old_label_ ||
                     !SamePrompt(link.prompt, shown_prompt_)) {
            prompt_dirty_ = true;
          }
          break;
        }
      }
    }
  } else {
    if (prompt_panel_ != nullptr || shown_prompt_.has_value()) {
      prompt_step_ = PromptStep::kInitial;
      selected_prompt_computer_.reset();
      prompt_dirty_ = true;
    }

    if (sheet_page_ != SheetPage::kClosed) {
      if (sheet_page_ != shown_sheet_page_) {
        sheet_dirty_ = true;
      } else {
        switch (sheet_page_) {
          case SheetPage::kDetails:
            if (!SameDetails(link.details, shown_details_) ||
                link.computers.size() != shown_details_computer_count_ ||
                link.fault != shown_fault_) {
              sheet_dirty_ = true;
            }
            break;
          case SheetPage::kComputers:
            if (!SameComputers(link.computers, shown_sheet_computers_)) sheet_dirty_ = true;
            break;
          case SheetPage::kRemoving: {
            const auto* found = selected_sheet_computer_.has_value()
                                    ? FindComputer(link.computers, *selected_sheet_computer_)
                                    : nullptr;
            if (found == nullptr) {
              selected_sheet_computer_.reset();
              remove_failed_ = false;
              sheet_page_ = SheetPage::kComputers;
              sheet_dirty_ = true;
            } else if (found->label != shown_removing_label_) {
              sheet_dirty_ = true;
            }
            break;
          }
          case SheetPage::kClosed:
            break;
        }
      }
    }
  }

  if (sheet_dirty_ || prompt_dirty_) {
    if (in_event_cb_) {
      ScheduleRebuild();
    } else {
      if (rebuild_scheduled_) {
        lv_async_call_cancel(&LinkScreen::FlushDeferred, this);
        rebuild_scheduled_ = false;
      }
      ApplyPending();
    }
  }
}

}  // namespace firmware::ui::system
