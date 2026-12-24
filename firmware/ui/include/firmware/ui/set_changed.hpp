// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <lvgl.h>

#include <cstring>

namespace firmware::ui {

// Setters for the screens the app loop refreshes several times a second. LVGL
// redraws an object whenever its text, style, image or visibility is set, also
// to what it already was, so these leave an unchanged one alone. They compare
// with the object itself and keep no copy. LVGL's own setters for position,
// size, bar and arc values already do this.

inline void SetText(lv_obj_t* label, const char* text) {
  if (std::strcmp(lv_label_get_text(label), text) != 0) lv_label_set_text(label, text);
}

// `text` must outlive the label.
inline void SetTextStatic(lv_obj_t* label, const char* text) {
  if (std::strcmp(lv_label_get_text(label), text) != 0) lv_label_set_text_static(label, text);
}

inline void SetHidden(lv_obj_t* object, bool hidden) {
  if (lv_obj_has_flag(object, LV_OBJ_FLAG_HIDDEN) == hidden) return;
  if (hidden) {
    lv_obj_add_flag(object, LV_OBJ_FLAG_HIDDEN);
  } else {
    lv_obj_remove_flag(object, LV_OBJ_FLAG_HIDDEN);
  }
}

// `source` is an image descriptor, not a path or a symbol.
inline void SetImage(lv_obj_t* image, const lv_image_dsc_t* source) {
  if (lv_image_get_src(image) != source) lv_image_set_src(image, source);
}

// The object's own (local) style properties, by the kind of value they hold.
inline void SetStyleColor(lv_obj_t* object, lv_style_prop_t property, lv_color_t color,
                          lv_style_selector_t selector = 0) {
  lv_style_value_t now;
  if (lv_obj_get_local_style_prop(object, property, &now, selector) == LV_STYLE_RES_FOUND &&
      lv_color_eq(now.color, color)) {
    return;
  }
  lv_style_value_t value;
  value.color = color;
  lv_obj_set_local_style_prop(object, property, value, selector);
}

inline void SetStyleNumber(lv_obj_t* object, lv_style_prop_t property, int32_t number,
                           lv_style_selector_t selector = 0) {
  lv_style_value_t now;
  if (lv_obj_get_local_style_prop(object, property, &now, selector) == LV_STYLE_RES_FOUND &&
      now.num == number) {
    return;
  }
  lv_style_value_t value;
  value.num = number;
  lv_obj_set_local_style_prop(object, property, value, selector);
}

inline void SetFont(lv_obj_t* object, const lv_font_t* font) {
  lv_style_value_t now;
  if (lv_obj_get_local_style_prop(object, LV_STYLE_TEXT_FONT, &now, 0) == LV_STYLE_RES_FOUND &&
      now.ptr == font) {
    return;
  }
  lv_obj_set_style_text_font(object, font, 0);
}

}  // namespace firmware::ui
