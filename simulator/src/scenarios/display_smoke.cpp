// SPDX-License-Identifier: GPL-3.0-only
#include <cstring>

#include "../expect.hpp"
#include "../fixtures.hpp"
#include "../lvgl_env.hpp"
#include "firmware/ui/diagnostic/diagnostic_screen.hpp"
#include "scenarios.hpp"

namespace simulator::scenarios {

int RunDisplaySmoke() {
  ScenarioResult result;

  lv_obj_t* screen = InitLvglHeadless();
  const auto state = fixtures::MakeDiagnosticStateFixture();
  const auto handles = firmware::ui::diagnostic::BuildDiagnosticScreen(screen, state);
  RenderOnce();

  result.Expect(handles.root != nullptr, "diagnostic screen root object is created");

  const char* profile_text = lv_label_get_text(handles.profile_label);
  result.Expect(std::strstr(profile_text, state.profile_id.c_str()) != nullptr,
                "profile label contains the active profile id");

  const char* build_text = lv_label_get_text(handles.build_identity_label);
  result.Expect(std::strstr(build_text, "simulator-dev-build") != nullptr,
                "build identity label contains the fixture build identity");

  const char* reset_text = lv_label_get_text(handles.reset_reason_label);
  result.Expect(std::strstr(reset_text, "power-on") != nullptr,
                "reset reason label reports the fixture power-on reason");

  const uint32_t child_count = lv_obj_get_child_count(handles.peripheral_list);
  result.Expect(child_count == state.peripherals.size(),
                "peripheral list has one row per fixture peripheral");

  auto measured = state;
  measured.measurements = {"LVGL pool peak: 49152 of 61256 B", "heap: lowest 48152 B, now 52644 B"};
  const auto with_lines = firmware::ui::diagnostic::BuildDiagnosticScreen(screen, measured);
  RenderOnce();
  lv_obj_t* const first = lv_obj_get_child(with_lines.peripheral_list, 0);
  lv_area_t row_box, list_box;
  lv_obj_get_coords(first, &row_box);
  lv_obj_get_coords(with_lines.peripheral_list, &list_box);
  result.Expect(measured.measurements[0] == lv_label_get_text(first) && row_box.y1 >= list_box.y1 &&
                    row_box.y2 <= list_box.y2 &&
                    lv_obj_get_child_count(with_lines.peripheral_list) ==
                        state.peripherals.size() + measured.measurements.size(),
                "measurements come first in the list and show without scrolling");
  lv_obj_delete(with_lines.root);

  result.Expect(handles.back_button != nullptr, "back-to-monitor button is always present");
  result.Expect(handles.capacity_slice_button != nullptr,
                "capacity slice button is present when the fixture reports touch present");

  // The capacity slice is meaningless without a working touch panel; a
  // fixture with touch absent must not offer it.
  auto state_no_touch = state;
  state_no_touch.peripherals[0] = firmware::domain::PeripheralStatus{"touch", false, "init failed"};
  const auto handles_no_touch =
      firmware::ui::diagnostic::BuildDiagnosticScreen(screen, state_no_touch);
  result.Expect(handles_no_touch.capacity_slice_button == nullptr,
                "no capacity slice button is offered when touch is absent");

  return result.Finish("simulator display-smoke");
}

}  // namespace simulator::scenarios
