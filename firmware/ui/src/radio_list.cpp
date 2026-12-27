// SPDX-License-Identifier: Apache-2.0
#include "firmware/ui/radio_list.hpp"

#include <algorithm>
#include <cstdio>
#include <utility>

#include "firmware/ui/set_changed.hpp"
#include "firmware/ui/theme.hpp"

namespace firmware::ui {
namespace {

constexpr int32_t kPadX = 4;
constexpr int32_t kContentWidth = RadioList::kWidth - 2 * kPadX;  // 312 px
constexpr int32_t kRowWidth = kContentWidth - 8;                  // 304 px, room for scrollbar
constexpr int32_t kBackButtonHeight = 28;
constexpr int32_t kBackTouchMargin = 4;  // 28 + 2*4 = 36 px tall touch target
constexpr int32_t kBadgeWidth = 42;
constexpr int32_t kBadgeHeight = 16;
constexpr int32_t kPrimaryX = kBadgeWidth + 4;
constexpr int32_t kPrimaryWidth = kRowWidth - kPrimaryX - 64;  // 194 px
constexpr int32_t kMetaWidth = kRowWidth - 58;                 // 246 px
constexpr int32_t kLineHeight12 = 15;

struct EventGuard {
  bool& flag;
  explicit EventGuard(bool& f) : flag(f) { flag = true; }
  ~EventGuard() { flag = false; }
};

// Minimal shared styles to keep LVGL pool overhead low alongside the Overview.
struct RadioListStyles {
  lv_style_t root, plain, scrollbar, row, right_muted, center_muted, detail_body, detail_alerts;

  RadioListStyles() {
    lv_style_init(&root);
    lv_style_set_bg_color(&root, theme::Color(theme::kScreen));
    lv_style_set_bg_opa(&root, LV_OPA_COVER);
    lv_style_set_border_width(&root, 0);
    lv_style_set_radius(&root, 0);
    lv_style_set_pad_all(&root, 0);
    lv_style_set_text_color(&root, theme::Color(theme::kText));
    lv_style_set_text_font(&root, &lv_font_montserrat_12);

    lv_style_init(&plain);
    lv_style_set_bg_opa(&plain, LV_OPA_TRANSP);
    lv_style_set_border_width(&plain, 0);
    lv_style_set_radius(&plain, 0);
    lv_style_set_pad_all(&plain, 0);

    lv_style_init(&scrollbar);
    lv_style_set_bg_color(&scrollbar, theme::Color(theme::kMuted));
    lv_style_set_bg_opa(&scrollbar, LV_OPA_60);
    lv_style_set_width(&scrollbar, 4);
    lv_style_set_radius(&scrollbar, 2);
    lv_style_set_pad_right(&scrollbar, 0);
    lv_style_set_pad_ver(&scrollbar, 2);

    lv_style_init(&row);
    lv_style_set_bg_opa(&row, LV_OPA_TRANSP);
    lv_style_set_border_side(&row, LV_BORDER_SIDE_BOTTOM);
    lv_style_set_border_color(&row, theme::Color(theme::kPanelBorder));
    lv_style_set_border_width(&row, 1);
    lv_style_set_radius(&row, 0);
    lv_style_set_pad_all(&row, 0);

    lv_style_init(&right_muted);
    lv_style_set_text_font(&right_muted, &lv_font_montserrat_12);
    lv_style_set_text_color(&right_muted, theme::Color(theme::kMuted));
    lv_style_set_text_align(&right_muted, LV_TEXT_ALIGN_RIGHT);

    lv_style_init(&center_muted);
    lv_style_set_text_font(&center_muted, &lv_font_montserrat_12);
    lv_style_set_text_color(&center_muted, theme::Color(theme::kMuted));
    lv_style_set_text_align(&center_muted, LV_TEXT_ALIGN_CENTER);

    lv_style_init(&detail_body);
    lv_style_set_bg_opa(&detail_body, LV_OPA_TRANSP);
    lv_style_set_border_width(&detail_body, 0);
    lv_style_set_radius(&detail_body, 0);
    lv_style_set_pad_top(&detail_body, 4);
    lv_style_set_pad_bottom(&detail_body, 6);
    lv_style_set_pad_left(&detail_body, 2);
    lv_style_set_pad_right(&detail_body, 8);
    lv_style_set_pad_row(&detail_body, 4);

    lv_style_init(&detail_alerts);
    lv_style_set_text_font(&detail_alerts, &lv_font_montserrat_12);
    lv_style_set_text_color(&detail_alerts, theme::Color(theme::kMuted));
    lv_style_set_border_side(&detail_alerts, LV_BORDER_SIDE_TOP);
    lv_style_set_border_color(&detail_alerts, theme::Color(theme::kPanelBorder));
    lv_style_set_border_width(&detail_alerts, 1);
    lv_style_set_pad_top(&detail_alerts, 5);
  }
};

RadioListStyles& SharedStyles() {
  static RadioListStyles styles;
  return styles;
}

uint32_t BadgeColor(BadgeStyle style) {
  switch (style) {
    case BadgeStyle::kPrimaryPill:
      return theme::kCyan;
    case BadgeStyle::kSecondaryBox:
      return theme::kViolet;
    case BadgeStyle::kTertiaryPill:
      return theme::kBlue;
    case BadgeStyle::kQuaternaryBox:
      return theme::kTeal;
    case BadgeStyle::kMutedBox:
      return theme::kMuted;
  }
  return theme::kMuted;
}

int32_t BadgeRadius(BadgeStyle style) {
  switch (style) {
    case BadgeStyle::kPrimaryPill:
    case BadgeStyle::kTertiaryPill:
      return 6;
    case BadgeStyle::kSecondaryBox:
    case BadgeStyle::kQuaternaryBox:
    case BadgeStyle::kMutedBox:
      return 1;
  }
  return 1;
}

// Clips escaped ASCII text with trailing "..." to fit `max_width` pixels.
std::string ClipWithDots(const std::string& text, int32_t max_width, const lv_font_t* font) {
  if (text.empty()) return {};
  if (lv_text_get_width(text.c_str(), static_cast<uint32_t>(text.size()), font, 0) <= max_width) {
    return text;
  }
  const int32_t dots_w = lv_text_get_width("...", 3, font, 0);
  if (dots_w >= max_width) return "...";
  const int32_t budget = max_width - dots_w;
  size_t lo = 0;
  size_t hi = text.size();
  while (lo < hi) {
    const size_t mid = (lo + hi + 1) / 2;
    if (lv_text_get_width(text.c_str(), static_cast<uint32_t>(mid), font, 0) <= budget) {
      lo = mid;
    } else {
      hi = mid - 1;
    }
  }
  return text.substr(0, lo) + "...";
}

void DrawTextLine(lv_layer_t* layer, const char* text, const lv_area_t& box, uint32_t color,
                  lv_text_align_t align) {
  if (text == nullptr || text[0] == '\0') return;
  lv_draw_label_dsc_t dsc;
  lv_draw_label_dsc_init(&dsc);
  dsc.font = &lv_font_montserrat_12;
  dsc.color = theme::Color(color);
  dsc.align = align;
  dsc.text = text;
  dsc.text_local = 0;
  lv_draw_label(layer, &dsc, &box);
}

}  // namespace

std::string FormatMacAddress(const firmware::domain::MacAddress& address) {
  char buf[18];
  std::snprintf(buf, sizeof buf, "%02x:%02x:%02x:%02x:%02x:%02x", address[0], address[1],
                address[2], address[3], address[4], address[5]);
  return buf;
}

std::string FormatAge(uint16_t age_s) {
  char buf[16];
  if (age_s < 60) {
    std::snprintf(buf, sizeof buf, "%us", static_cast<unsigned>(age_s));
  } else {
    std::snprintf(buf, sizeof buf, "%um%02us", static_cast<unsigned>(age_s / 60),
                  static_cast<unsigned>(age_s % 60));
  }
  return buf;
}

std::string FormatRateX10(uint32_t rate_x10) {
  char buf[20];
  if (rate_x10 < 1000) {
    std::snprintf(buf, sizeof buf, "%u.%u", static_cast<unsigned>(rate_x10 / 10),
                  static_cast<unsigned>(rate_x10 % 10));
  } else {
    std::snprintf(buf, sizeof buf, "%u", static_cast<unsigned>((rate_x10 + 5) / 10));
  }
  return buf;
}

std::string FormatRssi(bool valid, int8_t rssi_dbm, bool verbose) {
  if (!valid) return verbose ? "Unavailable" : "--";
  char buf[16];
  std::snprintf(buf, sizeof buf, "%d dBm", static_cast<int>(rssi_dbm));
  return buf;
}

struct RadioListEvents {
  static RadioList* Owner(lv_event_t* e) {
    return static_cast<RadioList*>(lv_event_get_user_data(e));
  }
  static void RootEvent(lv_event_t* e) {
    const lv_event_code_t code = lv_event_get_code(e);
    if (code == LV_EVENT_REFR_EXT_DRAW_SIZE) {
      lv_event_set_ext_draw_size(e, kBackTouchMargin);
    } else if (code == LV_EVENT_DRAW_MAIN) {
      Owner(e)->DrawRootRules(lv_event_get_layer(e));
    }
  }
  static void Back(lv_event_t* e) { Owner(e)->OnBackClicked(); }
  static void EmptyAction(lv_event_t* e) { Owner(e)->OnEmptyActionClicked(); }
  static void ViewportEvent(lv_event_t* e) {
    switch (lv_event_get_code(e)) {
      case LV_EVENT_SCROLL_BEGIN:
        Owner(e)->OnViewportScrollBegin();
        break;
      case LV_EVENT_SCROLL:
        Owner(e)->OnViewportScroll();
        break;
      case LV_EVENT_SCROLL_END:
        Owner(e)->OnViewportScrollEnd();
        break;
      default:
        break;
    }
  }
  static void RowEvent(lv_event_t* e) {
    auto* slot = static_cast<RadioList::SlotWidgets*>(lv_event_get_user_data(e));
    switch (lv_event_get_code(e)) {
      case LV_EVENT_DRAW_MAIN:
        slot->owner->DrawSlot(*slot, lv_event_get_layer(e));
        break;
      case LV_EVENT_PRESSED:
        slot->owner->OnRowPressed(slot->slot_index);
        break;
      case LV_EVENT_RELEASED:
        slot->owner->OnRowReleased();
        break;
      case LV_EVENT_PRESS_LOST:
        slot->owner->OnRowPressLost();
        break;
      case LV_EVENT_CLICKED:
        slot->owner->OnRowClicked(slot->slot_index);
        break;
      default:
        break;
    }
  }
};

RadioList::RadioList(lv_obj_t* parent, const char* title, Delegate delegate)
    : delegate_(std::move(delegate)) {
  auto& styles = SharedStyles();

  root_ = lv_obj_create(parent);
  lv_obj_remove_style_all(root_);
  lv_obj_add_style(root_, &styles.root, 0);
  lv_obj_set_pos(root_, 0, kTopOffset);
  lv_obj_set_size(root_, kWidth, kHeight);
  lv_obj_remove_flag(root_, LV_OBJ_FLAG_SCROLLABLE);
  lv_obj_add_flag(root_, LV_OBJ_FLAG_CLICKABLE);
  lv_obj_add_flag(root_, LV_OBJ_FLAG_OVERFLOW_VISIBLE);
  lv_obj_add_event_cb(root_, RadioListEvents::RootEvent, LV_EVENT_ALL, this);
  lv_obj_refresh_ext_draw_size(root_);

  back_button_ = lv_button_create(root_);
  lv_obj_set_size(back_button_, LV_SIZE_CONTENT, kBackButtonHeight);
  theme::StyleActionButton(back_button_, false);
  lv_obj_set_pos(back_button_, kPadX, (kHeaderHeight - kBackButtonHeight) / 2);
  lv_obj_set_ext_click_area(back_button_, kBackTouchMargin);
  lv_obj_t* back_label = lv_label_create(back_button_);
  lv_label_set_text_static(back_label, LV_SYMBOL_LEFT " Back");
  lv_obj_center(back_label);
  lv_obj_add_event_cb(back_button_, RadioListEvents::Back, LV_EVENT_CLICKED, this);

  title_label_ = lv_label_create(root_);
  theme::StyleHeading(title_label_);
  lv_label_set_text_static(title_label_, title);
  lv_obj_set_pos(title_label_, kPadX + 76, 7);

  header_tag_ = lv_label_create(root_);
  lv_obj_add_style(header_tag_, &styles.right_muted, 0);
  lv_obj_set_pos(header_tag_, kWidth - kPadX - 116, 9);
  lv_obj_set_size(header_tag_, 116, kLineHeight12);
  lv_label_set_long_mode(header_tag_, LV_LABEL_LONG_CLIP);
  lv_label_set_text_static(header_tag_, "");

  BuildListBody();
}

RadioList::~RadioList() {
  if (deferred_scheduled_) {
    lv_async_call_cancel(&RadioList::FlushDeferred, this);
    deferred_scheduled_ = false;
  }
  if (root_ != nullptr) {
    lv_obj_delete(root_);
    root_ = nullptr;
  }
}

void RadioList::DrawRootRules(lv_layer_t* layer) const {
  lv_area_t box;
  lv_obj_get_coords(root_, &box);
  lv_draw_rect_dsc_t rule;
  lv_draw_rect_dsc_init(&rule);
  rule.bg_color = theme::Color(theme::kPanelBorder);
  rule.bg_opa = LV_OPA_COVER;

  const lv_area_t header_rule{box.x1 + kPadX, box.y1 + kHeaderHeight - 1, box.x2 - kPadX,
                              box.y1 + kHeaderHeight - 1};
  lv_draw_rect(layer, &rule, &header_rule);

  if (shown_mode_ == Mode::kList) {
    const int32_t y = box.y1 + kHeaderHeight + kSummaryHeight - 1;
    const lv_area_t summary_rule{box.x1 + kPadX, y, box.x2 - kPadX, y};
    lv_draw_rect(layer, &rule, &summary_rule);
  }
}

void RadioList::DrawSlot(const SlotWidgets& slot, lv_layer_t* layer) const {
  lv_area_t area;
  lv_obj_get_coords(slot.row, &area);

  if (slot.loading) {
    const lv_area_t box{area.x1 + 2, area.y1 + 10, area.x2 - 2, area.y1 + 25};
    DrawTextLine(layer, "Loading...", box, theme::kMuted, LV_TEXT_ALIGN_LEFT);
    return;
  }
  if (!slot.has_data) return;

  const uint32_t badge_color = BadgeColor(slot.view.badge_style);
  lv_draw_rect_dsc_t badge_rect;
  lv_draw_rect_dsc_init(&badge_rect);
  badge_rect.bg_color = theme::Color(theme::kPanel);
  badge_rect.bg_opa = LV_OPA_COVER;
  badge_rect.border_color = theme::Color(badge_color);
  badge_rect.border_width = 1;
  badge_rect.radius = BadgeRadius(slot.view.badge_style);
  const lv_area_t badge_box{area.x1, area.y1 + 2, area.x1 + kBadgeWidth - 1,
                            area.y1 + 2 + kBadgeHeight - 1};
  lv_draw_rect(layer, &badge_rect, &badge_box);

  const lv_area_t badge_text_box{badge_box.x1, badge_box.y1 + 1, badge_box.x2, badge_box.y2};
  DrawTextLine(layer, slot.view.badge, badge_text_box, badge_color, LV_TEXT_ALIGN_CENTER);

  const lv_area_t primary_box{area.x1 + kPrimaryX, area.y1 + 3,
                              area.x1 + kPrimaryX + kPrimaryWidth - 1,
                              area.y1 + 3 + kLineHeight12 - 1};
  DrawTextLine(layer, slot.primary_clipped.c_str(), primary_box, theme::kText, LV_TEXT_ALIGN_LEFT);

  const lv_area_t rssi_box{area.x2 - 59, area.y1 + 3, area.x2, area.y1 + 3 + kLineHeight12 - 1};
  DrawTextLine(layer, slot.view.rssi.c_str(), rssi_box, theme::kText, LV_TEXT_ALIGN_RIGHT);

  const lv_area_t meta_box{area.x1 + 2, area.y1 + 19, area.x1 + 2 + kMetaWidth - 1,
                           area.y1 + 19 + kLineHeight12 - 1};
  DrawTextLine(layer, slot.meta_clipped.c_str(), meta_box, theme::kMuted, LV_TEXT_ALIGN_LEFT);

  const lv_area_t age_box{area.x2 - 53, area.y1 + 19, area.x2, area.y1 + 19 + kLineHeight12 - 1};
  DrawTextLine(layer, slot.view.age.c_str(), age_box, theme::kMuted, LV_TEXT_ALIGN_RIGHT);
}

void RadioList::ScheduleDeferred() {
  if (deferred_scheduled_) return;
  deferred_scheduled_ = true;
  lv_async_call(&RadioList::FlushDeferred, this);
}

void RadioList::FlushDeferred(void* user_data) {
  auto* self = static_cast<RadioList*>(user_data);
  self->deferred_scheduled_ = false;
  if (self->back_pending_ || self->empty_action_pending_) {
    auto cb =
        self->back_pending_ ? self->delegate_.on_back_from_list : self->delegate_.on_empty_action;
    self->leave_requested_ = self->back_pending_;  // the action may leave the screen open
    self->back_pending_ = false;
    self->empty_action_pending_ = false;
    if (cb) cb();  // The owner may destroy `this` here; touch no member after.
    return;
  }
  self->ApplyPendingMode();
  if (self->deferred_list_refresh_ && !self->Frozen() && self->shown_mode_ == Mode::kList) {
    self->deferred_list_refresh_ = false;
    self->ApplySummaryAndState();
    self->SyncVisibleSlots(true);
    self->UpdatePositionTag();
  }
}

void RadioList::ApplyPendingMode() {
  if (!mode_dirty_) return;
  mode_dirty_ = false;
  if (mode_ == shown_mode_) return;

  if (mode_ == Mode::kDetail) {
    if (viewport_ != nullptr) {
      saved_scroll_y_ = std::max<int32_t>(0, lv_obj_get_scroll_y(viewport_));
    }
    DestroyListBody();
    BuildDetailBody();
    shown_mode_ = Mode::kDetail;
    lv_obj_invalidate(root_);
    RefreshDetail();
  } else {
    DestroyDetailBody();
    BuildListBody();
    shown_mode_ = Mode::kList;
    lv_obj_invalidate(root_);
    ApplySummaryAndState();
    if (viewport_ != nullptr) {
      lv_obj_update_layout(viewport_);
      const int32_t max_scroll = std::max<int32_t>(0, spacer_height_ - kViewportHeight);
      const int32_t target_y = std::clamp<int32_t>(saved_scroll_y_, 0, max_scroll);
      restoring_scroll_ = true;
      lv_obj_scroll_to_y(viewport_, target_y, LV_ANIM_OFF);
      restoring_scroll_ = false;
    }
    SyncVisibleSlots(true);
    UpdatePositionTag();
  }
}

void RadioList::BuildListBody() {
  auto& styles = SharedStyles();

  summary_line1_ = lv_label_create(root_);
  theme::StyleNote(summary_line1_);
  lv_obj_set_pos(summary_line1_, kPadX, kHeaderHeight + 2);
  lv_obj_set_size(summary_line1_, kContentWidth, kLineHeight12);
  lv_label_set_long_mode(summary_line1_, LV_LABEL_LONG_DOT);
  lv_label_set_text(summary_line1_, "");

  summary_line2_ = lv_label_create(root_);
  theme::StyleCaption(summary_line2_);
  lv_obj_set_pos(summary_line2_, kPadX, kHeaderHeight + 18);
  lv_obj_set_size(summary_line2_, kContentWidth, kLineHeight12);
  lv_label_set_long_mode(summary_line2_, LV_LABEL_LONG_DOT);
  lv_label_set_text(summary_line2_, "");

  viewport_ = lv_obj_create(root_);
  lv_obj_remove_style_all(viewport_);
  lv_obj_add_style(viewport_, &styles.plain, 0);
  lv_obj_add_style(viewport_, &styles.scrollbar, LV_PART_SCROLLBAR);
  lv_obj_set_pos(viewport_, kPadX, kHeaderHeight + kSummaryHeight);
  lv_obj_set_size(viewport_, kContentWidth, kViewportHeight);
  lv_obj_add_flag(viewport_, LV_OBJ_FLAG_SCROLLABLE);
  lv_obj_remove_flag(viewport_, LV_OBJ_FLAG_SCROLL_ELASTIC);
  lv_obj_set_scroll_dir(viewport_, LV_DIR_VER);
  lv_obj_set_scrollbar_mode(viewport_, LV_SCROLLBAR_MODE_AUTO);
  lv_obj_add_event_cb(viewport_, RadioListEvents::ViewportEvent, LV_EVENT_ALL, this);

  spacer_ = lv_obj_create(viewport_);
  lv_obj_remove_style_all(spacer_);
  lv_obj_remove_flag(spacer_,
                     static_cast<lv_obj_flag_t>(LV_OBJ_FLAG_SCROLLABLE | LV_OBJ_FLAG_CLICKABLE));
  lv_obj_set_pos(spacer_, 0, 0);
  lv_obj_set_size(spacer_, 1, 0);
  spacer_height_ = 0;

  empty_label_ = lv_label_create(viewport_);
  lv_obj_add_style(empty_label_, &styles.center_muted, 0);
  lv_obj_set_width(empty_label_, kContentWidth - 16);
  lv_label_set_long_mode(empty_label_, LV_LABEL_LONG_WRAP);
  lv_label_set_text_static(empty_label_, "");
  lv_obj_align(empty_label_, LV_ALIGN_CENTER, 0, 0);

  for (size_t i = 0; i < kPoolSlots; ++i) {
    SlotWidgets& slot = slots_[i];
    slot = SlotWidgets{};
    slot.owner = this;
    slot.slot_index = i;
    slot.bound_index = -1;

    slot.row = lv_obj_create(viewport_);
    lv_obj_remove_style_all(slot.row);
    lv_obj_add_style(slot.row, &styles.row, 0);
    theme::StylePressed(slot.row);
    lv_obj_remove_flag(slot.row, LV_OBJ_FLAG_SCROLLABLE);
    lv_obj_add_flag(slot.row, LV_OBJ_FLAG_CLICKABLE);
    lv_obj_add_flag(slot.row, LV_OBJ_FLAG_SCROLL_CHAIN_VER);
    lv_obj_set_size(slot.row, kRowWidth, kRowHeight);
    lv_obj_set_pos(slot.row, 0, 0);
    lv_obj_add_flag(slot.row, LV_OBJ_FLAG_HIDDEN);
    lv_obj_add_event_cb(slot.row, RadioListEvents::RowEvent, LV_EVENT_ALL, &slot);
  }

  row_pressed_ = false;
  scrolling_ = false;
  deferred_list_refresh_ = false;
}

void RadioList::DestroyListBody() {
  if (summary_line1_ != nullptr) {
    lv_obj_delete(summary_line1_);
    summary_line1_ = nullptr;
  }
  if (summary_line2_ != nullptr) {
    lv_obj_delete(summary_line2_);
    summary_line2_ = nullptr;
  }
  if (viewport_ != nullptr) {
    lv_obj_delete(viewport_);
    viewport_ = nullptr;
  }
  spacer_ = nullptr;
  empty_label_ = nullptr;
  empty_action_ = nullptr;
  spacer_height_ = 0;
  for (auto& slot : slots_) {
    slot = SlotWidgets{};
  }
  row_pressed_ = false;
  scrolling_ = false;
  deferred_list_refresh_ = false;
}

void RadioList::BuildDetailBody() {
  auto& styles = SharedStyles();
  const int32_t body_width = kContentWidth - 10;

  detail_body_ = lv_obj_create(root_);
  lv_obj_remove_style_all(detail_body_);
  lv_obj_add_style(detail_body_, &styles.detail_body, 0);
  lv_obj_add_style(detail_body_, &styles.scrollbar, LV_PART_SCROLLBAR);
  lv_obj_set_pos(detail_body_, kPadX, kHeaderHeight);
  lv_obj_set_size(detail_body_, kContentWidth, kHeight - kHeaderHeight);
  lv_obj_set_flex_flow(detail_body_, LV_FLEX_FLOW_COLUMN);
  lv_obj_add_flag(detail_body_, LV_OBJ_FLAG_SCROLLABLE);
  lv_obj_remove_flag(detail_body_, LV_OBJ_FLAG_SCROLL_ELASTIC);
  lv_obj_set_scroll_dir(detail_body_, LV_DIR_VER);
  lv_obj_set_scrollbar_mode(detail_body_, LV_SCROLLBAR_MODE_AUTO);

  detail_kind_ = lv_label_create(detail_body_);
  theme::StyleStatusAccent(detail_kind_);
  detail_kind_accent_ = true;
  lv_obj_set_width(detail_kind_, body_width);
  lv_label_set_long_mode(detail_kind_, LV_LABEL_LONG_WRAP);
  lv_label_set_text_static(detail_kind_, "");

  detail_title_ = lv_label_create(detail_body_);
  theme::StyleHeading(detail_title_);
  lv_obj_set_width(detail_title_, body_width);
  lv_label_set_long_mode(detail_title_, LV_LABEL_LONG_WRAP);
  lv_label_set_text_static(detail_title_, "");

  detail_fields_ = lv_label_create(detail_body_);
  theme::StyleNote(detail_fields_);
  lv_obj_set_width(detail_fields_, body_width);
  lv_label_set_long_mode(detail_fields_, LV_LABEL_LONG_WRAP);
  lv_label_set_text_static(detail_fields_, "");

  detail_alerts_ = lv_label_create(detail_body_);
  lv_obj_add_style(detail_alerts_, &styles.detail_alerts, 0);
  lv_obj_set_width(detail_alerts_, body_width);
  lv_label_set_long_mode(detail_alerts_, LV_LABEL_LONG_WRAP);
  lv_label_set_text_static(detail_alerts_, "Related Alerts: None yet");
}

void RadioList::DestroyDetailBody() {
  if (detail_body_ != nullptr) {
    lv_obj_delete(detail_body_);
    detail_body_ = nullptr;
  }
  detail_kind_ = nullptr;
  detail_title_ = nullptr;
  detail_fields_ = nullptr;
  detail_alerts_ = nullptr;
}

void RadioList::EnterDetail() {
  if (mode_ == Mode::kDetail) return;
  mode_ = Mode::kDetail;
  mode_dirty_ = true;
  if (in_event_cb_) {
    ScheduleDeferred();
  } else {
    ApplyPendingMode();
  }
}

void RadioList::ExitDetail() {
  if (mode_ == Mode::kList) return;
  mode_ = Mode::kList;
  mode_dirty_ = true;
  if (in_event_cb_) {
    ScheduleDeferred();
  } else {
    ApplyPendingMode();
  }
}

void RadioList::RefreshList(const RadioSummaryView& summary, uint16_t total_rows,
                            uint16_t page_first_row, uint8_t page_row_count) {
  summary_ = summary;
  total_rows_ = total_rows;
  page_first_row_ = page_first_row;
  page_row_count_ = page_row_count;

  if (mode_dirty_ && !in_event_cb_) {
    ApplyPendingMode();
  }
  if (shown_mode_ != Mode::kList || viewport_ == nullptr) return;

  if (Frozen()) {
    // Keep already-shown rows and scroll height steady under the finger; only
    // fill newly scrolled-in slots that were waiting for this snapshot page.
    deferred_list_refresh_ = true;
    SyncVisibleSlots(false);
    return;
  }

  ApplySummaryAndState();
  SyncVisibleSlots(true);
  UpdatePositionTag();
}

void RadioList::RefreshDetail() {
  if (mode_dirty_ && !in_event_cb_) {
    ApplyPendingMode();
  }
  if (shown_mode_ != Mode::kDetail || detail_body_ == nullptr || !delegate_.fill_detail) return;

  RadioDetailView detail;
  delegate_.fill_detail(detail);

  SetText(header_tag_, detail.header_tag.c_str());
  if (detail.kind_accent != detail_kind_accent_) {
    SetStyleColor(detail_kind_, LV_STYLE_TEXT_COLOR,
                  theme::Color(detail.kind_accent ? theme::kCyan : theme::kMuted));
    detail_kind_accent_ = detail.kind_accent;
  }
  SetText(detail_kind_, detail.kind_line.c_str());
  SetText(detail_title_, detail.title.c_str());
  SetHidden(detail_title_, detail.title.empty());
  SetText(detail_fields_, detail.body.c_str());
  SetHidden(detail_fields_, detail.body.empty());
}

void RadioList::ApplySummaryAndState() {
  if (summary_line1_ == nullptr) return;
  SetText(summary_line1_, summary_.line1.c_str());
  SetText(summary_line2_, summary_.line2.c_str());

  const uint16_t effective_rows = summary_.suppress_rows ? 0 : total_rows_;
  UpdateSpacerHeight(effective_rows);

  const bool show_empty = effective_rows == 0;
  SetHidden(empty_label_, !show_empty);
  if (show_empty) {
    SetText(empty_label_, summary_.empty_message.c_str());
  }
  SyncEmptyAction(show_empty ? summary_.empty_action : nullptr);
}

void RadioList::SyncEmptyAction(const char* text) {
  if ((text != nullptr) == (empty_action_ != nullptr)) return;
  if (text == nullptr) {
    lv_obj_delete(empty_action_);
    empty_action_ = nullptr;
    lv_obj_align(empty_label_, LV_ALIGN_CENTER, 0, 0);
    return;
  }
  // Built only while shown, so the usual list holds no pool memory for it.
  lv_obj_align(empty_label_, LV_ALIGN_CENTER, 0, -24);
  empty_action_ = lv_button_create(viewport_);
  lv_obj_set_size(empty_action_, LV_SIZE_CONTENT, kBackButtonHeight);
  theme::StyleActionButton(empty_action_, true);
  lv_obj_set_ext_click_area(empty_action_, kBackTouchMargin);
  lv_obj_align(empty_action_, LV_ALIGN_CENTER, 0, 10);
  lv_obj_t* label = lv_label_create(empty_action_);
  lv_label_set_text_static(label, text);
  lv_obj_center(label);
  lv_obj_add_event_cb(empty_action_, RadioListEvents::EmptyAction, LV_EVENT_CLICKED, this);
}

void RadioList::UpdateSpacerHeight(uint16_t effective_rows) {
  const uint16_t page_size = static_cast<uint16_t>(firmware::domain::kRadioPageRows);
  const uint16_t max_first = effective_rows > page_size ? effective_rows - page_size : 0;
  if (requested_first_row_ > max_first) {
    requested_first_row_ = max_first;
  }
  const int32_t target_height = static_cast<int32_t>(effective_rows) * kRowHeight;
  if (target_height != spacer_height_) {
    spacer_height_ = target_height;
    lv_obj_set_height(spacer_, target_height);
    const int32_t max_scroll = std::max<int32_t>(0, target_height - kViewportHeight);
    if (lv_obj_get_scroll_y(viewport_) > max_scroll) {
      restoring_scroll_ = true;
      lv_obj_scroll_to_y(viewport_, max_scroll, LV_ANIM_OFF);
      restoring_scroll_ = false;
    }
  }
}

void RadioList::SyncVisibleSlots(bool allow_overwrite_frozen) {
  if (viewport_ == nullptr) return;
  const uint16_t effective_rows = summary_.suppress_rows ? 0 : total_rows_;
  if (effective_rows == 0) {
    for (auto& slot : slots_) {
      SetHidden(slot.row, true);
      if (slot.y != 0) {
        slot.y = 0;
        lv_obj_set_pos(slot.row, 0, 0);
      }
      slot.bound_index = -1;
      slot.has_data = false;
      slot.loading = false;
    }
    return;
  }

  const int32_t scroll_y = std::max<int32_t>(0, lv_obj_get_scroll_y(viewport_));
  int32_t top_row = scroll_y / kRowHeight;
  const int32_t max_top =
      std::max<int32_t>(0, static_cast<int32_t>(effective_rows) - static_cast<int32_t>(kPoolSlots));
  if (top_row > max_top) top_row = max_top;

  std::array<bool, kPoolSlots> used{};
  const int32_t end_row =
      std::min<int32_t>(effective_rows, top_row + static_cast<int32_t>(kPoolSlots));

  for (int32_t row_index = top_row; row_index < end_row; ++row_index) {
    const size_t slot_index = static_cast<size_t>(row_index) % kPoolSlots;
    used[slot_index] = true;
    SlotWidgets& slot = slots_[slot_index];

    const int32_t target_y = row_index * kRowHeight;
    if (slot.y != target_y) {
      slot.y = target_y;
      lv_obj_set_pos(slot.row, 0, target_y);
    }
    SetHidden(slot.row, false);

    // While a finger is touching or dragging, never jump a slot that already
    // holds this row's data; only populate newly entered or pending slots.
    if (!allow_overwrite_frozen && slot.bound_index == row_index && slot.has_data) {
      continue;
    }

    slot.bound_index = row_index;
    RadioListRowView next;
    if (delegate_.fill_row &&
        delegate_.fill_row(slot_index, static_cast<uint16_t>(row_index), next)) {
      const bool changed = !slot.has_data || slot.loading || !(slot.view == next);
      slot.has_data = true;
      slot.loading = false;
      if (changed) {
        slot.view = std::move(next);
        slot.primary_clipped =
            ClipWithDots(slot.view.primary, kPrimaryWidth, &lv_font_montserrat_12);
        slot.meta_clipped = ClipWithDots(slot.view.meta, kMetaWidth, &lv_font_montserrat_12);
        lv_obj_invalidate(slot.row);
      }
    } else {
      const bool changed = slot.has_data || !slot.loading;
      slot.has_data = false;
      slot.loading = true;
      if (changed) lv_obj_invalidate(slot.row);
    }
  }

  for (size_t i = 0; i < kPoolSlots; ++i) {
    if (!used[i]) {
      SlotWidgets& slot = slots_[i];
      SetHidden(slot.row, true);
      if (slot.y != 0) {
        slot.y = 0;
        lv_obj_set_pos(slot.row, 0, 0);
      }
      slot.bound_index = -1;
      slot.has_data = false;
      slot.loading = false;
    }
  }
}

void RadioList::UpdatePositionTag() {
  if (shown_mode_ != Mode::kList) return;
  const uint16_t effective_rows = summary_.suppress_rows ? 0 : total_rows_;
  if (effective_rows == 0 || viewport_ == nullptr) {
    SetTextStatic(header_tag_, "");
    return;
  }
  const int32_t scroll_y = std::max<int32_t>(0, lv_obj_get_scroll_y(viewport_));
  const int32_t first_visible =
      std::min<int32_t>(effective_rows - 1, (scroll_y + kRowHeight / 2) / kRowHeight);
  const int32_t last_visible = std::min<int32_t>(effective_rows, first_visible + 4);
  char buf[24];
  std::snprintf(buf, sizeof buf, "%d-%d / %u", static_cast<int>(first_visible + 1),
                static_cast<int>(last_visible), static_cast<unsigned>(effective_rows));
  SetText(header_tag_, buf);
}

void RadioList::MaybeRequestScrollWindow(int32_t top_row) {
  const uint16_t effective_rows = summary_.suppress_rows ? 0 : total_rows_;
  const uint16_t page_size = static_cast<uint16_t>(firmware::domain::kRadioPageRows);
  const uint16_t max_first = effective_rows > page_size ? effective_rows - page_size : 0;

  const int32_t page_end = static_cast<int32_t>(requested_first_row_) + page_size;
  const bool near_start = requested_first_row_ > 0 && top_row < requested_first_row_ + 2;
  const bool near_end =
      requested_first_row_ < max_first && top_row + static_cast<int32_t>(kPoolSlots) > page_end - 2;
  const bool outside = top_row < requested_first_row_ || top_row >= page_end;
  const bool needs_clamp = requested_first_row_ > max_first;

  if (!near_start && !near_end && !outside && !needs_clamp) return;

  const int32_t buffered = std::max<int32_t>(0, top_row - 3);
  const uint16_t next_first =
      static_cast<uint16_t>(std::min<int32_t>(buffered, static_cast<int32_t>(max_first)));
  if (next_first == requested_first_row_) return;

  requested_first_row_ = next_first;
  if (delegate_.on_scroll_window) {
    EventGuard guard(in_event_cb_);
    delegate_.on_scroll_window(requested_first_row_);
  }
}

void RadioList::OnBackClicked() {
  if (mode_ == Mode::kDetail) {
    EventGuard guard(in_event_cb_);
    if (delegate_.on_back_from_detail) delegate_.on_back_from_detail();
    ExitDetail();
    return;
  }
  if (leave_requested_) return;
  leave_requested_ = true;
  back_pending_ = true;
  ScheduleDeferred();
}

void RadioList::OnEmptyActionClicked() {
  if (leave_requested_) return;
  leave_requested_ = true;
  empty_action_pending_ = true;
  ScheduleDeferred();
}

void RadioList::OnViewportScrollBegin() {
  if (restoring_scroll_) return;
  scrolling_ = true;
}

void RadioList::OnViewportScroll() {
  if (restoring_scroll_ || shown_mode_ != Mode::kList || viewport_ == nullptr) return;
  const int32_t scroll_y = std::max<int32_t>(0, lv_obj_get_scroll_y(viewport_));
  saved_scroll_y_ = scroll_y;
  const int32_t top_row = scroll_y / kRowHeight;
  SyncVisibleSlots(!Frozen());
  UpdatePositionTag();
  MaybeRequestScrollWindow(top_row);
}

void RadioList::OnViewportScrollEnd() {
  if (restoring_scroll_) return;
  scrolling_ = false;
  if (deferred_list_refresh_ && !Frozen() && shown_mode_ == Mode::kList) {
    deferred_list_refresh_ = false;
    ApplySummaryAndState();
    SyncVisibleSlots(true);
    UpdatePositionTag();
  }
}

void RadioList::OnRowPressed(size_t slot_index) {
  row_pressed_ = true;
  if (delegate_.on_row_pressed) {
    EventGuard guard(in_event_cb_);
    delegate_.on_row_pressed(slot_index);
  }
}

void RadioList::OnRowReleased() {
  row_pressed_ = false;
  // Wait until after LV_EVENT_CLICKED (which follows RELEASED) before applying
  // any deferred snapshot refresh so a tap still opens what was pressed.
  if (deferred_list_refresh_ && !scrolling_) {
    ScheduleDeferred();
  }
}

void RadioList::OnRowPressLost() {
  row_pressed_ = false;
  if (delegate_.on_row_press_cancelled) {
    EventGuard guard(in_event_cb_);
    delegate_.on_row_press_cancelled();
  }
  if (deferred_list_refresh_ && !Frozen() && shown_mode_ == Mode::kList) {
    deferred_list_refresh_ = false;
    ApplySummaryAndState();
    SyncVisibleSlots(true);
    UpdatePositionTag();
  }
}

void RadioList::OnRowClicked(size_t slot_index) {
  row_pressed_ = false;
  if (slot_index >= kPoolSlots || !slots_[slot_index].has_data) return;
  EventGuard guard(in_event_cb_);
  if (delegate_.on_row_clicked) {
    delegate_.on_row_clicked(slot_index);
  }
}

}  // namespace firmware::ui
