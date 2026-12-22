// SPDX-License-Identifier: Apache-2.0
#include "firmware/ui/theme.hpp"

#include <utility>

namespace firmware::ui::theme {

lv_color_t CardAccent(size_t index) {
  static constexpr uint32_t kAccents[] = {kCyan, kViolet, kBlue, kTeal, kPink, kMagenta};
  return Color(kAccents[index % (sizeof kAccents / sizeof kAccents[0])]);
}

lv_color_t AgentAccent(size_t slot) {
  static constexpr uint32_t kAccents[] = {kCyan, kMagenta, kViolet, kBlue, kTeal};
  return Color(kAccents[slot % (sizeof kAccents / sizeof kAccents[0])]);
}

namespace {

// Shared styles: one copy in the LVGL pool however many objects use them.
struct Styles {
  lv_style_t panel, prompt_panel, code, status_accent, note, caption, heading, sheet, handle,
      text_button, action_accent, action_quiet, pressed, disabled, rule;
  Styles() {
    lv_style_init(&panel);
    lv_style_set_bg_color(&panel, Color(kPanel));
    lv_style_set_bg_opa(&panel, LV_OPA_COVER);
    lv_style_set_border_color(&panel, Color(kPanelBorder));
    lv_style_set_border_width(&panel, 1);
    lv_style_set_radius(&panel, 6);
    lv_style_set_text_color(&panel, Color(kText));
    lv_style_init(&prompt_panel);
    lv_style_set_bg_color(&prompt_panel, Color(kPanel));
    lv_style_set_bg_opa(&prompt_panel, LV_OPA_COVER);
    lv_style_set_border_color(&prompt_panel, Color(kPanelBorder));
    lv_style_set_border_width(&prompt_panel, 1);
    lv_style_set_radius(&prompt_panel, 10);
    lv_style_set_pad_all(&prompt_panel, 10);
    lv_style_set_text_color(&prompt_panel, Color(kText));
    lv_style_init(&code);
    lv_style_set_text_font(&code, &lv_font_montserrat_18);
    lv_style_set_text_color(&code, Color(kCyan));
    lv_style_set_text_letter_space(&code, 8);
    lv_style_init(&status_accent);
    lv_style_set_text_font(&status_accent, &lv_font_montserrat_12);
    lv_style_set_text_color(&status_accent, Color(kCyan));
    lv_style_init(&note);
    lv_style_set_text_font(&note, &lv_font_montserrat_12);
    lv_style_set_text_color(&note, Color(kText));
    lv_style_init(&caption);
    lv_style_set_text_font(&caption, &lv_font_montserrat_12);
    lv_style_set_text_color(&caption, Color(kMuted));
    lv_style_init(&heading);
    lv_style_set_text_font(&heading, &lv_font_montserrat_14);
    lv_style_set_text_color(&heading, Color(kText));
    lv_style_init(&sheet);
    lv_style_set_bg_color(&sheet, Color(kPanel));
    lv_style_set_bg_opa(&sheet, LV_OPA_COVER);
    lv_style_set_border_side(&sheet, LV_BORDER_SIDE_TOP);
    lv_style_set_border_color(&sheet, Color(kPanelBorder));
    lv_style_set_border_width(&sheet, 1);
    lv_style_set_radius(&sheet, 14);
    lv_style_set_shadow_width(&sheet, 0);
    lv_style_set_pad_all(&sheet, 10);
    lv_style_set_pad_top(&sheet, 14);
    lv_style_set_text_color(&sheet, Color(kText));
    lv_style_init(&handle);
    lv_style_set_radius(&handle, 2);
    lv_style_set_bg_color(&handle, Color(kPanelBorder));
    lv_style_set_bg_opa(&handle, LV_OPA_COVER);
    lv_style_init(&text_button);
    lv_style_set_bg_opa(&text_button, LV_OPA_TRANSP);
    lv_style_set_border_width(&text_button, 0);
    lv_style_set_shadow_width(&text_button, 0);
    lv_style_set_pad_hor(&text_button, 6);
    // The pill look is the same for both; only the outline and text differ.
    for (auto [style, color] :
         {std::pair{&action_accent, kCyan}, std::pair{&action_quiet, kMuted}}) {
      lv_style_init(style);
      lv_style_set_bg_color(style, Color(kScreen));
      lv_style_set_bg_opa(style, LV_OPA_COVER);
      lv_style_set_border_width(style, 1);
      lv_style_set_border_color(style, Color(color));
      lv_style_set_text_color(style, Color(color));
      lv_style_set_radius(style, LV_RADIUS_CIRCLE);
      lv_style_set_pad_hor(style, 10);
    }
    lv_style_init(&pressed);
    lv_style_set_bg_color(&pressed, Color(kPanelBorder));
    lv_style_set_bg_opa(&pressed, LV_OPA_COVER);
    lv_style_init(&disabled);
    lv_style_set_opa(&disabled, LV_OPA_40);
    lv_style_init(&rule);
    lv_style_set_border_side(&rule, LV_BORDER_SIDE_BOTTOM);
    lv_style_set_border_color(&rule, Color(kPanelBorder));
    lv_style_set_border_width(&rule, 1);
  }
};

Styles& Shared() {
  static Styles styles;
  return styles;
}

}  // namespace

void StylePanel(lv_obj_t* object) {
  lv_obj_remove_flag(object, LV_OBJ_FLAG_SCROLLABLE);
  lv_obj_add_style(object, &Shared().panel, 0);
}

void StylePromptPanel(lv_obj_t* object) {
  lv_obj_remove_flag(object, LV_OBJ_FLAG_SCROLLABLE);
  lv_obj_add_style(object, &Shared().prompt_panel, 0);
}

void StyleCode(lv_obj_t* label) { lv_obj_add_style(label, &Shared().code, 0); }

void StyleStatusAccent(lv_obj_t* label) { lv_obj_add_style(label, &Shared().status_accent, 0); }

void StyleNote(lv_obj_t* label) { lv_obj_add_style(label, &Shared().note, 0); }

void StyleCaption(lv_obj_t* label) { lv_obj_add_style(label, &Shared().caption, 0); }

void StyleHeading(lv_obj_t* label) { lv_obj_add_style(label, &Shared().heading, 0); }

void StyleSheet(lv_obj_t* sheet, int32_t height) {
  lv_obj_remove_flag(sheet, LV_OBJ_FLAG_SCROLLABLE);
  lv_obj_add_style(sheet, &Shared().sheet, 0);
  // Flush with the bottom edge: anything below it would make the screen scroll.
  lv_obj_set_size(sheet, 320, height);
  lv_obj_align(sheet, LV_ALIGN_BOTTOM_MID, 0, 0);
  lv_obj_t* handle = lv_obj_create(sheet);
  lv_obj_remove_style_all(handle);
  lv_obj_add_flag(handle, LV_OBJ_FLAG_FLOATING);
  lv_obj_remove_flag(handle, LV_OBJ_FLAG_CLICKABLE);
  lv_obj_set_size(handle, 36, 4);
  lv_obj_add_style(handle, &Shared().handle, 0);
  lv_obj_align(handle, LV_ALIGN_TOP_MID, 0, -9);
}

void StyleActionButton(lv_obj_t* button, bool accent) {
  lv_obj_add_style(button, &Shared().text_button, 0);
  lv_obj_add_style(button, accent ? &Shared().action_accent : &Shared().action_quiet, 0);
  lv_obj_add_style(button, &Shared().pressed, LV_STATE_PRESSED);
  lv_obj_add_style(button, &Shared().disabled, LV_STATE_DISABLED);
}

void StylePressed(lv_obj_t* object) {
  lv_obj_add_style(object, &Shared().pressed, LV_STATE_PRESSED);
}

lv_obj_t* CreateScrim(lv_obj_t* parent) {
  lv_obj_t* scrim = lv_obj_create(parent);
  lv_obj_remove_style_all(scrim);
  lv_obj_remove_flag(scrim, LV_OBJ_FLAG_SCROLLABLE);
  lv_obj_add_flag(scrim, LV_OBJ_FLAG_CLICKABLE);
  lv_obj_set_size(scrim, 320, 240);
  return scrim;
}

void StyleSwitch(lv_obj_t* control) {
  lv_obj_set_style_bg_color(control, Color(kTrack), LV_PART_MAIN);
  lv_obj_set_style_bg_color(control, Color(kCyan),
                            static_cast<lv_style_selector_t>(LV_PART_INDICATOR) | LV_STATE_CHECKED);
  lv_obj_set_style_bg_color(control, Color(kText), LV_PART_KNOB);
}

void StyleRowRule(lv_obj_t* row) { lv_obj_add_style(row, &Shared().rule, 0); }

}  // namespace firmware::ui::theme
