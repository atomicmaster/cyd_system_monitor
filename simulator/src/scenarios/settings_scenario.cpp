// SPDX-License-Identifier: GPL-3.0-only
#include <cstdio>
#include <cstring>
#include <optional>
#include <string>
#include <vector>

#include "../card_scenario.hpp"
#include "../expect.hpp"
#include "../lvgl_env.hpp"
#include "firmware/domain/agents_bar.hpp"
#include "firmware/domain/card_registry.hpp"
#include "firmware/domain/coverage.hpp"
#include "firmware/domain/host_feed.hpp"
#include "firmware/domain/link_view.hpp"
#include "firmware/ui/system/link/link_screen.hpp"
#include "firmware/ui/system/settings/settings_panel.hpp"
#include "scenarios.hpp"

namespace simulator::scenarios {
namespace {

// Whether any label under `object` contains `text`.
bool ContainsText(lv_obj_t* object, const char* text) {
  if (object == nullptr) return false;
  if (lv_obj_has_flag(object, LV_OBJ_FLAG_HIDDEN)) return false;
  if (lv_obj_check_type(object, &lv_label_class) &&
      std::strstr(lv_label_get_text(object), text) != nullptr) {
    return true;
  }
  for (uint32_t i = 0; i < lv_obj_get_child_count(object); ++i) {
    if (ContainsText(lv_obj_get_child(object, static_cast<int32_t>(i)), text)) return true;
  }
  return false;
}

// Finds the first visible label under `object` whose text matches `text`.
lv_obj_t* FindLabel(lv_obj_t* object, const char* text) {
  if (object == nullptr || lv_obj_has_flag(object, LV_OBJ_FLAG_HIDDEN)) return nullptr;
  if (lv_obj_check_type(object, &lv_label_class) &&
      std::strcmp(lv_label_get_text(object), text) == 0) {
    return object;
  }
  for (uint32_t i = 0; i < lv_obj_get_child_count(object); ++i) {
    if (lv_obj_t* found = FindLabel(lv_obj_get_child(object, static_cast<int32_t>(i)), text)) {
      return found;
    }
  }
  return nullptr;
}

// Finds the first visible label under `object` whose text starts with `prefix`.
lv_obj_t* FindLabelPrefix(lv_obj_t* object, const char* prefix) {
  if (object == nullptr || lv_obj_has_flag(object, LV_OBJ_FLAG_HIDDEN)) return nullptr;
  if (lv_obj_check_type(object, &lv_label_class) &&
      std::strncmp(lv_label_get_text(object), prefix, std::strlen(prefix)) == 0) {
    return object;
  }
  for (uint32_t i = 0; i < lv_obj_get_child_count(object); ++i) {
    if (lv_obj_t* found =
            FindLabelPrefix(lv_obj_get_child(object, static_cast<int32_t>(i)), prefix)) {
      return found;
    }
  }
  return nullptr;
}

bool AreasOverlap(const lv_area_t& a, const lv_area_t& b) {
  return !(a.x2 < b.x1 || b.x2 < a.x1 || a.y2 < b.y1 || b.y2 < a.y1);
}

// Every visible label under `root` sits inside its parent's content box and
// within the 320x240 display.
bool AllLabelsInside(lv_obj_t* root) {
  if (root == nullptr) return false;
  lv_obj_update_layout(root);
  bool ok = true;
  const auto walk = [&](auto& self, lv_obj_t* obj) -> void {
    if (lv_obj_has_flag(obj, LV_OBJ_FLAG_HIDDEN)) return;
    if (lv_obj_check_type(obj, &lv_label_class)) {
      lv_area_t area, parent_box;
      lv_obj_t* parent = lv_obj_get_parent(obj);
      lv_obj_get_coords(obj, &area);
      if (lv_obj_check_type(parent, &lv_button_class)) {
        lv_obj_get_coords(parent, &parent_box);
      } else {
        lv_obj_get_content_coords(parent, &parent_box);
      }
      if (area.x1 < 0 || area.x2 > 319 || area.y1 < 0 || area.y2 > 239 || area.x1 < parent_box.x1 ||
          area.x2 > parent_box.x2 || area.y1 < parent_box.y1 || area.y2 > parent_box.y2) {
        std::fprintf(stderr, "label \"%s\" (%d..%d, %d..%d) outside parent (%d..%d, %d..%d)\n",
                     lv_label_get_text(obj), static_cast<int>(area.x1), static_cast<int>(area.x2),
                     static_cast<int>(area.y1), static_cast<int>(area.y2),
                     static_cast<int>(parent_box.x1), static_cast<int>(parent_box.x2),
                     static_cast<int>(parent_box.y1), static_cast<int>(parent_box.y2));
        ok = false;
      }
    }
    for (uint32_t i = 0; i < lv_obj_get_child_count(obj); ++i) {
      self(self, lv_obj_get_child(obj, static_cast<int32_t>(i)));
    }
  };
  walk(walk, root);
  return ok;
}

namespace domain = firmware::domain;
namespace proto = cyd::protocol;
namespace ui = firmware::ui::system;

bool Checked(lv_obj_t* sw) { return lv_obj_has_state(sw, LV_STATE_CHECKED); }
bool Disabled(lv_obj_t* button) { return lv_obj_has_state(button, LV_STATE_DISABLED); }

void Toggle(lv_obj_t* sw) {
  if (Checked(sw)) {
    lv_obj_remove_state(sw, LV_STATE_CHECKED);
  } else {
    lv_obj_add_state(sw, LV_STATE_CHECKED);
  }
  lv_obj_send_event(sw, LV_EVENT_VALUE_CHANGED, nullptr);
}

void Click(lv_obj_t* object) {
  lv_obj_send_event(object, LV_EVENT_CLICKED, nullptr);
  // Async callbacks (deferred overlay teardown/rebuild) run in lv_timer_handler.
  lv_timer_handler();
}

domain::Identity MakeId(uint8_t tag) {
  domain::Identity id{};
  id.fill(tag);
  return id;
}

std::vector<domain::ComputerRow> FiveComputers() {
  return {
      {MakeId(0x11), "Studio-Mac", true},          {MakeId(0x22), "Workstation-PC", false},
      {MakeId(0x33), "MacBook-Air (3333)", false}, {MakeId(0x44), "Lab-Desktop", false},
      {MakeId(0x55), "Computer 55555555", false},
  };
}

std::vector<domain::LinkDetail> DefaultDetails() {
  return {{"Supported", "1.0"}, {"Host", "1.0"}, {"Negotiated", "1.0"}};
}

}  // namespace

// The settings sheet (Clock and Radios sections) and how each is reached from the status bar.
int RunSettings() {
  ScenarioResult result;
  lv_obj_t* screen = InitLvglHeadless();

  // --- the panel on its own ---
  {
    int changes = 0;
    domain::DisplaySettings last;
    ui::SettingsPanel panel(screen, [&](const domain::DisplaySettings& s) {
      ++changes;
      last = s;
    });
    result.Expect(!panel.visible(), "the panel starts hidden");
    panel.Show({});
    RenderOnce();
    result.Expect(panel.visible(), "Show makes the panel visible");
    result.Expect(Checked(panel.use_24h_switch()) && !Checked(panel.manual_zone_switch()),
                  "defaults: 24-hour on, following the Mac");
    result.Expect(
        std::strstr(lv_label_get_text(panel.offset_label()), "Follows the computer") != nullptr,
        "with no manual zone the offset row says it follows the Mac");
    result.Expect(Disabled(panel.offset_up_button()) && Disabled(panel.offset_down_button()),
                  "offset buttons are disabled while following the Mac");

    Click(panel.offset_up_button());
    result.Expect(changes == 0, "a disabled offset button changes nothing");

    Toggle(panel.use_24h_switch());
    result.Expect(changes == 1 && !last.use_24h, "turning 24-hour off reports 12-hour");
    Toggle(panel.manual_zone_switch());
    result.Expect(changes == 2 && last.manual_zone && last.manual_offset_minutes == 0,
                  "turning the manual zone on starts at UTC");
    result.Expect(std::strcmp(lv_label_get_text(panel.offset_label()), "UTC") == 0,
                  "the offset row reads UTC");
    result.Expect(!Disabled(panel.offset_up_button()) && !Disabled(panel.offset_down_button()),
                  "offset buttons are enabled for a manual zone");

    for (int i = 0; i < 3; ++i) Click(panel.offset_up_button());
    result.Expect(last.manual_offset_minutes == 45, "three +15m taps give +45 minutes");
    result.Expect(std::strcmp(lv_label_get_text(panel.offset_label()), "UTC+0:45") == 0,
                  "the offset row reads UTC+0:45");
    for (int i = 0; i < 24; ++i) Click(panel.offset_down_button());
    result.Expect(last.manual_offset_minutes == -315 &&
                      std::strcmp(lv_label_get_text(panel.offset_label()), "UTC-5:15") == 0,
                  "stepping down crosses zero to UTC-5:15");
    for (int i = 0; i < 100; ++i) Click(panel.offset_down_button());
    result.Expect(last.manual_offset_minutes == domain::kMinOffsetMinutes,
                  "the offset stops at UTC-12");

    Click(panel.done_button());
    result.Expect(!panel.visible(), "Done hides the panel");
  }

  // --- the Radios section on its own, against a stub radio task ---
  {
    using Section = ui::SettingsPanel::Section;
    struct Request {
      bool wifi;
      bool on;
    };
    std::vector<Request> requests;
    bool wifi_on = true, ble_on = true, queue_ok = true;
    ui::SettingsPanel::Actions actions;
    actions.read_radios = [&](bool& wifi, bool& ble) {
      wifi = wifi_on;
      ble = ble_on;
    };
    actions.set_radio = [&](bool wifi, bool on) {
      requests.push_back({wifi, on});
      return queue_ok;
    };
    ui::SettingsPanel radios(screen, [](const domain::DisplaySettings&) {}, actions);
    radios.Show({}, Section::kRadios);
    RenderOnce();
    result.Expect(radios.section() == Section::kRadios && radios.wifi_switch() != nullptr &&
                      radios.ble_switch() != nullptr && radios.use_24h_switch() == nullptr,
                  "Radios builds its two switches and none of the Clock rows");
    result.Expect(ContainsText(radios.panel(), "WiFi observation") &&
                      ContainsText(radios.panel(), "BLE observation") &&
                      ContainsText(radios.panel(), "Radio disabled") &&
                      ContainsText(radios.panel(), "Not saved across restarts"),
                  "Radios names both observations and explains Radio disabled and no saving");
    result.Expect(Checked(radios.wifi_switch()) && Checked(radios.ble_switch()),
                  "both switches start on when both radios observe");
    for (lv_obj_t* kept :
         {radios.recalibrate_button(), radios.debug_button(), radios.done_button()}) {
      lv_area_t box;
      lv_obj_get_coords(kept, &box);
      result.Expect(box.y1 >= 0 && box.y2 <= 239 && box.x1 >= 0 && box.x2 <= 319 &&
                        !lv_obj_has_flag(kept, LV_OBJ_FLAG_HIDDEN),
                    "Recalibrate, Debug and Done stay on screen in Radios");
    }
    Toggle(radios.wifi_switch());
    result.Expect(requests.size() == 1 && requests[0].wifi && !requests[0].on,
                  "switching WiFi off sends a WiFi-disable request");
    Toggle(radios.ble_switch());
    result.Expect(requests.size() == 2 && !requests[1].wifi && !requests[1].on,
                  "switching BLE off sends a BLE-disable request");
    Toggle(radios.wifi_switch());
    result.Expect(requests.size() == 3 && requests[2].wifi && requests[2].on,
                  "switching WiFi back on sends a WiFi-enable request");
    // The radio task applies them later; a sync while it has not caught up
    // must not undo the finger, and a DEV command that changes the config must show.
    radios.SyncRadios();
    result.Expect(Checked(radios.wifi_switch()) && !Checked(radios.ble_switch()),
                  "a sync before the config changes leaves the switches as touched");
    ble_on = false;  // the radio task applies the BLE request
    radios.SyncRadios();
    result.Expect(Checked(radios.wifi_switch()) && !Checked(radios.ble_switch()),
                  "a sync once the config catches up leaves them as touched");
    wifi_on = false;
    ble_on = true;
    radios.SyncRadios();
    result.Expect(!Checked(radios.wifi_switch()) && Checked(radios.ble_switch()),
                  "a config change from elsewhere moves the switches while shown");
    queue_ok = false;
    Toggle(radios.wifi_switch());
    result.Expect(!Checked(radios.wifi_switch()) && requests.size() == 4,
                  "a request the radio task did not queue puts the switch back");
    // Reopening reads the config afresh.
    radios.Hide();
    wifi_on = true;
    ble_on = false;
    radios.Show({}, Section::kRadios);
    result.Expect(Checked(radios.wifi_switch()) && !Checked(radios.ble_switch()),
                  "showing the section reads the current radio config");
    // The selector moves between sections and builds only the shown rows.
    Click(radios.clock_tab());
    result.Expect(radios.section() == Section::kClock && radios.wifi_switch() == nullptr &&
                      radios.use_24h_switch() != nullptr,
                  "the Clock tab swaps the Radios rows for the Clock rows");
    Click(radios.radios_tab());
    result.Expect(radios.wifi_switch() != nullptr && radios.use_24h_switch() == nullptr,
                  "the Radios tab swaps them back");
    radios.Hide();
    result.Expect(lv_obj_get_child_count(lv_obj_get_child(radios.panel(), 2)) == 0,
                  "a closed sheet holds no rows");
  }

  // --- reached through the status bar of the link screen ---
  {
    std::optional<domain::DisplaySettings> saved;
    struct AnswerCall {
      uint32_t request = 0;
      bool accepted = false;
      std::optional<domain::Identity> remove;
    };
    std::vector<AnswerCall> answers;
    std::vector<domain::Identity> forgotten;
    bool forget_succeeds = true;

    ui::LinkActions actions{
        .answer =
            [&](uint32_t request, bool accepted, std::optional<domain::Identity> remove) {
              answers.push_back({request, accepted, remove});
            },
        .forget =
            [&](const domain::Identity& id) {
              forgotten.push_back(id);
              return forget_succeeds;
            },
    };
    ui::LinkScreen link(
        screen, actions, [&](const domain::DisplaySettings& s) { saved = s; },
        domain::DisplaySettings{.use_24h = false});
    const domain::CpuView cpu{.connection = "Connected", .clock = "17:13"};
    link.Update(cpu, {}, domain::LinkView{});
    RenderOnce();
    result.Expect(!link.settings_panel().visible(), "settings are closed until the gear is tapped");
    result.Expect(link.about_panel() == nullptr && link.prompt_panel() == nullptr,
                  "neither the Host link sheet nor the pairing prompt is built while closed");
    // Fixed layout: none of these may scroll, so a drag on the bar moves nothing.
    for (lv_obj_t* fixed :
         {link.system().status_bar(), lv_obj_get_parent(link.system().status_bar()),
          link.settings_panel().panel()}) {
      result.Expect(!lv_obj_has_flag(fixed, LV_OBJ_FLAG_SCROLLABLE),
                    "the status bar, its container, and the settings panel are not scrollable");
    }
    Click(link.system().gear());
    result.Expect(link.settings_panel().visible() && !link.settings_panel().settings().use_24h &&
                      link.settings_panel().section() == ui::SettingsPanel::Section::kClock,
                  "tapping the gear opens the clock settings with the current values");
    Toggle(link.settings_panel().use_24h_switch());
    result.Expect(saved.has_value() && saved->use_24h && link.settings().use_24h,
                  "a change reaches the persistence callback and the screen's own settings");
    Click(link.settings_panel().done_button());
    result.Expect(link.settings_panel().scrim() == nullptr,
                  "Done removes the scrim with the sheet");
    // The bar itself opens nothing; the clock is a second path to settings.
    Click(link.system().status_bar());
    result.Expect(!link.settings_panel().visible(), "the bar's empty space opens nothing");
    Click(link.system().clock_label());
    result.Expect(link.settings_panel().visible() &&
                      link.settings_panel().section() == ui::SettingsPanel::Section::kClock,
                  "tapping the clock also opens the clock settings");
    RenderOnce();
    // A tap outside the sheet closes it: the scrim sits above the bar, so the
    // bar underneath never sees that tap.
    {
      lv_obj_t* scrim = link.settings_panel().scrim();
      result.Expect(scrim != nullptr &&
                        lv_obj_get_index(scrim) >
                            lv_obj_get_index(lv_obj_get_parent(link.system().status_bar())) &&
                        lv_obj_get_index(link.settings_panel().panel()) > lv_obj_get_index(scrim),
                    "the open sheet has a scrim above the Overview and below the sheet");
      lv_area_t coords;
      lv_obj_get_coords(scrim, &coords);
      result.Expect(coords.x1 == 0 && coords.y1 == 0 && coords.x2 == 319 && coords.y2 == 239 &&
                        lv_obj_has_flag(scrim, LV_OBJ_FLAG_CLICKABLE),
                    "the scrim is a clickable full-screen layer, covering the status bar");
      for (lv_obj_t* under : {link.system().connection_label(), link.system().gear()}) {
        lv_area_t box;
        lv_obj_get_coords(under, &box);
        lv_point_t point{(box.x1 + box.x2) / 2, (box.y1 + box.y2) / 2};
        result.Expect(lv_indev_search_obj(lv_screen_active(), &point) == scrim,
                      "a touch on the bar while the sheet is open lands on the scrim");
      }
      Click(scrim);
      result.Expect(!link.settings_panel().visible() && link.settings_panel().scrim() == nullptr,
                    "tapping outside the sheet closes it and removes the scrim");
    }

    // --- which part of the bar opens which section, by where a finger lands ---
    {
      using Section = ui::SettingsPanel::Section;
      const auto tap = [&](int32_t x, int32_t y) {
        lv_point_t point{x, y};
        lv_obj_t* hit = lv_indev_search_obj(lv_screen_active(), &point);
        if (hit != nullptr) Click(hit);
        return hit;
      };
      const auto centre_of = [](lv_obj_t* object) {
        lv_area_t box;
        lv_obj_get_coords(object, &box);
        return lv_point_t{(box.x1 + box.x2) / 2, (box.y1 + box.y2) / 2};
      };
      auto& sheet = link.settings_panel();
      const auto open = [&](const lv_obj_t* slot) -> bool {
        const bool wifi = slot == link.system().wifi_group();
        return !sheet.visible() && !link.about_visible() &&
               (link.wifi_screen() != nullptr) == wifi && (link.ble_screen() != nullptr) == !wifi;
      };
      const auto leave_radio = [&] {
        if (link.wifi_screen() != nullptr) Click(link.wifi_screen()->back_button());
        if (link.ble_screen() != nullptr) Click(link.ble_screen()->back_button());
        RenderOnce();  // Back is deferred out of its own event
      };
      const auto close = [&] {
        sheet.Hide();
        leave_radio();
      };
      auto& bar = link.system();

      for (lv_obj_t* slot : {bar.wifi_group(), bar.ble_group()}) {
        lv_area_t box;
        lv_obj_get_coords(slot, &box);
        const lv_point_t points[] = {centre_of(slot),
                                     {box.x1, box.y1},
                                     {box.x2, box.y2},
                                     {box.x1 - 3, box.y1 - 3},
                                     {box.x2 + 3, box.y2 + 3}};
        bool all = true;
        for (const lv_point_t& at : points) {
          close();
          tap(at.x, at.y);
          all = all && open(slot);
        }
        result.Expect(all, "a tap anywhere on a radio's slot (margin included) opens its screen");
      }
      for (lv_obj_t* part : {bar.wifi_icon(), bar.wifi_flag_label(), bar.wifi_channel_label(),
                             bar.ble_icon(), bar.ble_flag_label()}) {
        close();
        tap(centre_of(part).x, centre_of(part).y);
        result.Expect(open(lv_obj_get_parent(part) == bar.ble_group() || part == bar.ble_icon()
                               ? bar.ble_group()
                               : bar.wifi_group()),
                      "a tap on a slot's icon, flag or channel opens that radio's screen");
      }
      // Any tap on the bar leaves a radio screen and opens nothing else.
      close();
      result.Expect(link.wifi_screen() == nullptr && link.ble_screen() == nullptr,
                    "Back closes a radio screen");
      const auto tap_part = [&](lv_obj_t* part) { tap(centre_of(part).x, centre_of(part).y); };
      const auto nothing_open = [&] {
        return link.wifi_screen() == nullptr && link.ble_screen() == nullptr && !sheet.visible() &&
               !link.about_visible();
      };
      tap_part(bar.wifi_group());
      result.Expect(link.TakeRadioDue() && !link.TakeRadioDue(),
                    "an opened screen asks for its first reading once");
      close();
      const uint32_t closed_children = lv_obj_get_child_count(lv_screen_active());
      const int32_t bar_y = centre_of(bar.status_bar()).y;
      for (lv_obj_t* slot : {bar.wifi_group(), bar.ble_group()}) {
        bool all = true;
        for (const lv_point_t& at :
             {centre_of(bar.connection_label()), lv_point_t{160, bar_y},
              centre_of(bar.wifi_group()), centre_of(bar.ble_group()), centre_of(bar.clock_label()),
              centre_of(bar.gear()), lv_point_t{0, 0}, lv_point_t{319, 0}}) {
          tap_part(slot);
          RenderOnce();  // the scrim gets its size with the next layout
          all = all && open(slot);
          tap(at.x, at.y);
          RenderOnce();
          all = all && nothing_open() && !link.TakeRadioDue() &&
                lv_obj_get_child_count(lv_screen_active()) == closed_children;
        }
        result.Expect(all, "a tap anywhere on the bar closes a radio screen and opens nothing");
      }
      // A disabled radio's screen leads to the Radios section and closes.
      for (lv_obj_t* slot : {bar.wifi_group(), bar.ble_group()}) {
        const bool wifi = slot == bar.wifi_group();
        close();
        tap_part(slot);
        if (wifi) {
          domain::WifiSnapshot off;
          off.summary.state = domain::RadioState::kOperatorDisabled;
          link.wifi_screen()->Update(off);
        } else {
          domain::BleSnapshot off;
          off.summary.state = domain::RadioState::kOperatorDisabled;
          link.ble_screen()->Update(off);
        }
        RenderOnce();
        tap_part(wifi ? link.wifi_screen()->settings_button()
                      : link.ble_screen()->settings_button());
        RenderOnce();
        result.Expect(sheet.visible() && sheet.section() == Section::kRadios &&
                          link.wifi_screen() == nullptr && link.ble_screen() == nullptr,
                      "a disabled radio's button opens Settings at Radios");
        Click(sheet.scrim());
        RenderOnce();
        result.Expect(
            nothing_open() && lv_obj_get_child_count(lv_screen_active()) == closed_children,
            "closing Settings then returns to the Overview");
      }
      for (lv_obj_t* target : {bar.clock_label(), bar.gear()}) {
        close();
        tap(centre_of(target).x, centre_of(target).y);
        result.Expect(sheet.visible() && sheet.section() == Section::kClock,
                      "a tap on the clock or the gear opens Clock");
      }
      close();
      lv_area_t connection_box, tray_box;
      lv_obj_get_coords(bar.connection_label(), &connection_box);
      lv_obj_get_coords(bar.radio_tray(), &tray_box);
      const int32_t middle = (connection_box.x2 + 8 + tray_box.x1 - 4) / 2;
      tap(middle, centre_of(bar.status_bar()).y);
      result.Expect(!sheet.visible() && !link.about_visible(),
                    "a tap in the bar's flexible centre opens nothing");
      tap(centre_of(bar.connection_label()).x, centre_of(bar.connection_label()).y);
      result.Expect(link.about_visible() && !sheet.visible(),
                    "the connection text still opens the Host link sheet");
      Click(link.about_done_button());
    }

    // --- Host link sheet, Computers list, and Removing flow (TB22) ---
    {
      domain::LinkView view;
      view.details = DefaultDetails();
      view.computers = FiveComputers();
      view.computers.resize(3);  // 3 of 5
      link.Update(cpu, {}, view);
      result.Expect(!link.about_visible() && link.about_panel() == nullptr,
                    "the Host link sheet is closed and not built until tapped");

      Click(link.system().connection_label());
      RenderOnce();
      result.Expect(
          link.about_visible() && link.sheet_page() == ui::LinkScreen::SheetPage::kDetails,
          "tapping connection opens the Host link details sheet");
      result.Expect(!lv_obj_has_flag(link.about_panel(), LV_OBJ_FLAG_SCROLLABLE) &&
                        ContainsText(link.about_panel(), "Host link") &&
                        ContainsText(link.about_panel(), "Negotiated") &&
                        ContainsText(link.about_panel(), "Computers") &&
                        ContainsText(link.about_panel(), "3 of 5") &&
                        ContainsText(link.computers_entry_row(), LV_SYMBOL_RIGHT) &&
                        lv_obj_get_height(link.computers_entry_row()) >= 28 &&
                        AllLabelsInside(link.about_panel()),
                    "Host link shows versions and a >=28px tappable Computers row with 3 of 5");

      // Unchanged Update() does not rebuild the sheet.
      lv_obj_t* const details_panel = link.about_panel();
      link.Update(cpu, {}, view);
      link.Update(cpu, {}, view);
      result.Expect(link.about_panel() == details_panel,
                    "repeated unchanged Updates do not rebuild the Host link sheet");

      // Scrim sits beneath the sheet and closes it on tap.
      lv_obj_t* scrim = link.about_scrim();
      result.Expect(
          scrim != nullptr && lv_obj_get_index(scrim) < lv_obj_get_index(link.about_panel()),
          "the open Host link sheet has a scrim under it");
      Click(scrim);
      result.Expect(
          !link.about_visible() && link.about_scrim() == nullptr && link.about_panel() == nullptr,
          "tapping outside the Host link sheet closes and deletes it");

      // Open Computers list with 5 computers; check rows, Connected, and order.
      view.computers = FiveComputers();
      link.Update(cpu, {}, view);
      Click(link.system().connection_label());
      Click(link.computers_entry_row());
      RenderOnce();
      result.Expect(link.sheet_page() == ui::LinkScreen::SheetPage::kComputers &&
                        link.sheet_row_count() == 5 &&
                        !lv_obj_has_flag(link.about_panel(), LV_OBJ_FLAG_SCROLLABLE) &&
                        ContainsText(link.about_panel(), "Computers") &&
                        ContainsText(link.about_panel(), "Done") &&
                        ContainsText(link.sheet_row(0), "Studio-Mac") &&
                        ContainsText(link.sheet_row(0), "Connected") &&
                        !ContainsText(link.sheet_row(1), "Connected") &&
                        ContainsText(link.sheet_row(4), "Computer 55555555") &&
                        AllLabelsInside(link.about_panel()),
                    "Computers shows all 5 computers in order with Connected on the active one");
      std::vector<lv_area_t> computer_row_areas;
      bool rows_tall_enough = true;
      for (size_t i = 0; i < link.sheet_row_count(); ++i) {
        lv_area_t box;
        lv_obj_get_coords(link.sheet_row(i), &box);
        computer_row_areas.push_back(box);
        rows_tall_enough = rows_tall_enough && (box.y2 - box.y1 + 1 >= 28);
      }
      result.Expect(rows_tall_enough, "every Computers row is at least 28 px tall");

      // Unchanged Update() keeps the same Computers list objects.
      lv_obj_t* const list_row0 = link.sheet_row(0);
      link.Update(cpu, {}, view);
      result.Expect(link.sheet_row(0) == list_row0,
                    "unchanged Update does not rebuild the Computers list");

      // Tap row 1 (Workstation-PC) -> Removing screen.
      Click(link.sheet_row(1));
      RenderOnce();
      result.Expect(link.sheet_page() == ui::LinkScreen::SheetPage::kRemoving &&
                        !lv_obj_has_flag(link.about_panel(), LV_OBJ_FLAG_SCROLLABLE) &&
                        ContainsText(link.about_panel(), "Remove this computer?") &&
                        ContainsText(link.about_panel(), "Workstation-PC") &&
                        ContainsText(link.about_panel(), "It must pair again to come back") &&
                        ContainsText(link.sheet_cancel_button(), "Cancel") &&
                        ContainsText(link.sheet_remove_button(), "Remove") &&
                        !ContainsText(link.about_panel(), "Could not be saved") &&
                        AllLabelsInside(link.about_panel()),
                    "tapping a computer opens the Removing screen");

      // Destructive Remove button must not overlap ANY of the 5 Computers rows.
      lv_area_t remove_box;
      lv_obj_get_coords(link.sheet_remove_button(), &remove_box);
      bool remove_clear = true;
      for (const auto& row_box : computer_row_areas) {
        if (AreasOverlap(row_box, remove_box)) remove_clear = false;
      }
      result.Expect(remove_clear, "the Remove button does not lie where any Computers row was");

      // Cancel returns to Computers list.
      Click(link.sheet_cancel_button());
      RenderOnce();
      result.Expect(
          link.sheet_page() == ui::LinkScreen::SheetPage::kComputers && link.sheet_row_count() == 5,
          "Cancel returns to the Computers list");

      // Reopen Removing on row 1 (id 0x22), then reorder the list underneath!
      Click(link.sheet_row(1));
      RenderOnce();
      std::vector<domain::ComputerRow> reordered = {
          view.computers[4], view.computers[3], view.computers[0], view.computers[2],
          view.computers[1],  // 0x22 moved from index 1 to index 4
      };
      domain::LinkView reordered_view = view;
      reordered_view.computers = reordered;
      lv_obj_t* const removing_panel = link.about_panel();
      link.Update(cpu, {}, reordered_view);
      result.Expect(link.sheet_page() == ui::LinkScreen::SheetPage::kRemoving &&
                        link.about_panel() == removing_panel &&
                        ContainsText(link.about_panel(), "Workstation-PC"),
                    "list reordering keeps Removing on the same computer without rebuilding");

      // forget returning false shows "Could not be saved" and stays.
      forget_succeeds = false;
      forgotten.clear();
      Click(link.sheet_remove_button());
      RenderOnce();
      result.Expect(forgotten.size() == 1 && forgotten[0] == MakeId(0x22) &&
                        link.sheet_page() == ui::LinkScreen::SheetPage::kRemoving &&
                        ContainsText(link.about_panel(), "Could not be saved") &&
                        AllLabelsInside(link.about_panel()),
                    "failed forget passes the remembered identity, shows Could not be saved and "
                    "stays");
      // Subsequent unchanged Update keeps the failure notice visible.
      link.Update(cpu, {}, reordered_view);
      result.Expect(link.sheet_page() == ui::LinkScreen::SheetPage::kRemoving &&
                        ContainsText(link.about_panel(), "Could not be saved"),
                    "unchanged Update keeps Could not be saved visible");

      // Now forget succeeds -> returns to Computers list with 0x22 gone.
      forget_succeeds = true;
      forgotten.clear();
      Click(link.sheet_remove_button());
      RenderOnce();
      result.Expect(forgotten.size() == 1 && forgotten[0] == MakeId(0x22) &&
                        link.sheet_page() == ui::LinkScreen::SheetPage::kComputers &&
                        link.sheet_row_count() == 4 &&
                        !ContainsText(link.about_panel(), "Workstation-PC"),
                    "successful Remove forgets the remembered identity and returns to Computers");

      // Computer disappearing while selected on Removing returns to Computers.
      reordered_view.computers.pop_back();  // sync domain list with 0x22 removed
      link.Update(cpu, {}, reordered_view);
      Click(link.sheet_row(0));  // select 0x55
      RenderOnce();
      result.Expect(link.sheet_page() == ui::LinkScreen::SheetPage::kRemoving,
                    "selected another computer for removal");
      reordered_view.computers.erase(reordered_view.computers.begin());  // 0x55 vanishes
      link.Update(cpu, {}, reordered_view);
      RenderOnce();
      result.Expect(
          link.sheet_page() == ui::LinkScreen::SheetPage::kComputers && link.sheet_row_count() == 3,
          "if the selected computer disappears, Removing returns to the list");

      // Empty Computers list shows "No computers yet" and Host link shows "0 of 5".
      domain::LinkView empty_view;
      empty_view.details = DefaultDetails();
      link.Update(cpu, {}, empty_view);
      RenderOnce();
      result.Expect(link.sheet_page() == ui::LinkScreen::SheetPage::kComputers &&
                        link.sheet_row_count() == 0 &&
                        ContainsText(link.about_panel(), "No computers yet") &&
                        ContainsText(link.about_done_button(), "Done"),
                    "an empty Computers list reads No computers yet");
      Click(link.about_done_button());
      result.Expect(!link.about_visible(), "Done closes the Computers sheet");

      Click(link.system().connection_label());
      RenderOnce();
      result.Expect(ContainsText(link.about_panel(), "0 of 5"),
                    "Host link shows 0 of 5 when no computers are paired");
      Click(link.about_done_button());
    }

    // --- Pairing prompt: free place (full == false) ---
    {
      answers.clear();
      domain::LinkView view;
      view.details = DefaultDetails();
      Click(link.system().ble_group());
      const bool radio_was_open = link.ble_screen() != nullptr;
      view.prompt = domain::PairingPrompt{41, "Studio-Mac", "317734", false};
      link.Update(cpu, {}, view);
      RenderOnce();
      result.Expect(
          link.prompt_visible() && link.prompt_step() == ui::LinkScreen::PromptStep::kInitial &&
              !lv_obj_has_flag(link.prompt_panel(), LV_OBJ_FLAG_SCROLLABLE) &&
              std::strcmp(lv_label_get_text(link.prompt_title()), "Pair with this computer?") ==
                  0 &&
              std::strcmp(lv_label_get_text(link.prompt_name_label()), "Studio-Mac") == 0 &&
              std::strcmp(lv_label_get_text(link.code_label()), "317734") == 0 &&
              std::strcmp(lv_label_get_text(link.prompt_hint()),
                          "The computer shows the same code") == 0 &&
              ContainsText(link.prompt_secondary_button(), "Decline") &&
              ContainsText(link.prompt_primary_button(), "Confirm") &&
              AllLabelsInside(link.prompt_panel()),
          "free-place pairing prompt matches the table");
      Click(link.system().wifi_group());
      result.Expect(radio_was_open && link.ble_screen() == nullptr && link.wifi_screen() == nullptr,
                    "a pairing prompt closes a radio screen and keeps them closed");

      // Unchanged Update does not rebuild the prompt.
      lv_obj_t* const initial_panel = link.prompt_panel();
      link.Update(cpu, {}, view);
      result.Expect(link.prompt_panel() == initial_panel,
                    "unchanged Update does not rebuild the pairing prompt");

      Click(link.prompt_primary_button());
      Click(link.prompt_secondary_button());
      result.Expect(answers.size() == 2 && answers[0].request == 41 && answers[0].accepted &&
                        !answers[0].remove.has_value() && answers[1].request == 41 &&
                        !answers[1].accepted && !answers[1].remove.has_value(),
                    "Confirm calls answer(req, true, nullopt); Decline calls (req, false, "
                    "nullopt)");

      // Prompt disappears -> overlay deleted.
      view.prompt.reset();
      link.Update(cpu, {}, view);
      result.Expect(!link.prompt_visible() && link.prompt_panel() == nullptr,
                    "clearing prompt removes and deletes the overlay");
    }

    // --- Pairing prompt: all five taken (full == true) ---
    {
      answers.clear();
      domain::LinkView view;
      view.details = DefaultDetails();
      view.computers = FiveComputers();
      view.prompt = domain::PairingPrompt{100, "New-Laptop", "654321", true};
      link.Update(cpu, {}, view);
      RenderOnce();
      result.Expect(
          link.prompt_visible() && link.prompt_step() == ui::LinkScreen::PromptStep::kInitial &&
              std::strcmp(lv_label_get_text(link.prompt_title()), "Replace a computer?") == 0 &&
              std::strcmp(lv_label_get_text(link.prompt_name_label()), "New-Laptop") == 0 &&
              std::strcmp(lv_label_get_text(link.code_label()), "654321") == 0 &&
              std::strcmp(lv_label_get_text(link.prompt_hint()), "All 5 places are used") == 0 &&
              ContainsText(link.prompt_secondary_button(), "Decline") &&
              ContainsText(link.prompt_primary_button(), "Choose") &&
              AllLabelsInside(link.prompt_panel()),
          "full pairing prompt matches the table");

      // Decline on the first screen answers false with the shown request id.
      Click(link.prompt_secondary_button());
      result.Expect(answers.size() == 1 && answers[0].request == 100 && !answers[0].accepted &&
                        !answers[0].remove.has_value(),
                    "Decline on full prompt sends answer(100, false, nullopt)");

      // Choose -> Choosing list of the five.
      Click(link.prompt_primary_button());
      RenderOnce();
      result.Expect(
          link.prompt_step() == ui::LinkScreen::PromptStep::kChoosing &&
              !lv_obj_has_flag(link.prompt_panel(), LV_OBJ_FLAG_SCROLLABLE) &&
              std::strcmp(lv_label_get_text(link.prompt_title()), "Remove which computer?") == 0 &&
              link.prompt_row_count() == 5 && ContainsText(link.prompt_row(0), "Studio-Mac") &&
              ContainsText(link.prompt_row(4), "Computer 55555555") &&
              ContainsText(link.prompt_secondary_button(), "Back") &&
              link.prompt_primary_button() == nullptr && AllLabelsInside(link.prompt_panel()),
          "Choose opens the five-row Remove which computer? list");

      std::vector<lv_area_t> choose_row_areas;
      bool choose_rows_tall = true;
      for (size_t i = 0; i < link.prompt_row_count(); ++i) {
        lv_area_t box;
        lv_obj_get_coords(link.prompt_row(i), &box);
        choose_row_areas.push_back(box);
        choose_rows_tall = choose_rows_tall && (box.y2 - box.y1 + 1 >= 28);
      }
      result.Expect(choose_rows_tall, "every Choosing row is at least 28 px tall");

      // Back returns to the first screen.
      Click(link.prompt_secondary_button());
      RenderOnce();
      result.Expect(
          link.prompt_step() == ui::LinkScreen::PromptStep::kInitial &&
              std::strcmp(lv_label_get_text(link.prompt_title()), "Replace a computer?") == 0,
          "Back on Choosing returns to Replace a computer?");

      // Choose -> tap row 2 (MacBook-Air (3333), id 0x33) -> Confirming.
      Click(link.prompt_primary_button());
      Click(link.prompt_row(2));
      RenderOnce();
      result.Expect(
          link.prompt_step() == ui::LinkScreen::PromptStep::kConfirming &&
              !lv_obj_has_flag(link.prompt_panel(), LV_OBJ_FLAG_SCROLLABLE) &&
              std::strcmp(lv_label_get_text(link.prompt_title()), "Replace this computer?") == 0 &&
              std::strcmp(lv_label_get_text(link.prompt_remove_label()),
                          "Remove MacBook-Air (3333)") == 0 &&
              std::strcmp(lv_label_get_text(link.prompt_name_label()), "Add New-Laptop") == 0 &&
              std::strcmp(lv_label_get_text(link.code_label()), "654321") == 0 &&
              ContainsText(link.prompt_secondary_button(), "Back") &&
              ContainsText(link.prompt_primary_button(), "Replace") &&
              AllLabelsInside(link.prompt_panel()),
          "tapping a row opens Confirming with Remove <old>, Add <new>, and code");

      // Destructive Replace button must not overlap ANY of the 5 Choosing rows.
      lv_area_t replace_box;
      lv_obj_get_coords(link.prompt_primary_button(), &replace_box);
      bool replace_clear = true;
      for (const auto& row_box : choose_row_areas) {
        if (AreasOverlap(row_box, replace_box)) replace_clear = false;
      }
      result.Expect(replace_clear, "the Replace button does not lie where any Choosing row was");

      // Back from Confirming returns to Choosing.
      Click(link.prompt_secondary_button());
      RenderOnce();
      result.Expect(link.prompt_step() == ui::LinkScreen::PromptStep::kChoosing,
                    "Back on Confirming returns to Choosing");

      // Select row 2 again, reorder computers underneath, then tap Replace.
      Click(link.prompt_row(2));
      RenderOnce();
      std::vector<domain::ComputerRow> shuffled = {
          view.computers[4], view.computers[2], view.computers[1],
          view.computers[0], view.computers[3],
      };
      domain::LinkView shuffled_view = view;
      shuffled_view.computers = shuffled;
      lv_obj_t* const confirm_panel = link.prompt_panel();
      link.Update(cpu, {}, shuffled_view);
      result.Expect(link.prompt_step() == ui::LinkScreen::PromptStep::kConfirming &&
                        link.prompt_panel() == confirm_panel,
                    "reordering computers does not rebuild Confirming");
      answers.clear();
      Click(link.prompt_primary_button());
      result.Expect(answers.size() == 1 && answers[0].request == 100 && answers[0].accepted &&
                        answers[0].remove == MakeId(0x33),
                    "Replace sends answer(request, true, selected_identity)");

      // If the chosen computer disappears from view.computers, go back to Choosing.
      shuffled_view.computers.erase(shuffled_view.computers.begin() + 1);  // remove 0x33
      link.Update(cpu, {}, shuffled_view);
      RenderOnce();
      result.Expect(link.prompt_step() == ui::LinkScreen::PromptStep::kChoosing &&
                        link.prompt_row_count() == 4,
                    "chosen computer disappearing returns Confirming to the list");

      // Request id changing on EVERY step of the full flow resets to Initial
      // and forgets selection; answers carry the new request id.
      view.computers = FiveComputers();
      // Step 1 (Initial): request 101 -> 102
      view.prompt = domain::PairingPrompt{101, "Alpha", "111111", true};
      link.Update(cpu, {}, view);
      view.prompt = domain::PairingPrompt{102, "Beta", "222222", true};
      link.Update(cpu, {}, view);
      RenderOnce();
      answers.clear();
      Click(link.prompt_secondary_button());
      result.Expect(link.prompt_step() == ui::LinkScreen::PromptStep::kInitial &&
                        std::strcmp(lv_label_get_text(link.prompt_name_label()), "Beta") == 0 &&
                        answers.size() == 1 && answers[0].request == 102,
                    "request id change on Initial updates prompt and answers carry new id");

      // Step 2 (Choosing): request 102 -> 103
      Click(link.prompt_primary_button());
      result.Expect(link.prompt_step() == ui::LinkScreen::PromptStep::kChoosing,
                    "entered Choosing for request 102");
      view.prompt = domain::PairingPrompt{103, "Gamma", "333333", true};
      link.Update(cpu, {}, view);
      RenderOnce();
      result.Expect(link.prompt_step() == ui::LinkScreen::PromptStep::kInitial &&
                        std::strcmp(lv_label_get_text(link.prompt_name_label()), "Gamma") == 0 &&
                        std::strcmp(lv_label_get_text(link.code_label()), "333333") == 0,
                    "request id change on Choosing returns to Initial for the new request");

      // Step 3 (Confirming): request 103 -> 104
      Click(link.prompt_primary_button());
      Click(link.prompt_row(0));
      result.Expect(link.prompt_step() == ui::LinkScreen::PromptStep::kConfirming,
                    "entered Confirming for request 103");
      view.prompt = domain::PairingPrompt{104, "Delta", "444444", true};
      link.Update(cpu, {}, view);
      RenderOnce();
      result.Expect(link.prompt_step() == ui::LinkScreen::PromptStep::kInitial &&
                        std::strcmp(lv_label_get_text(link.prompt_name_label()), "Delta") == 0,
                    "request id change on Confirming returns to Initial and forgets selection");
      // Choosing again and replacing carries request 104, not 103.
      Click(link.prompt_primary_button());
      Click(link.prompt_row(4));
      answers.clear();
      Click(link.prompt_primary_button());
      result.Expect(answers.size() == 1 && answers[0].request == 104 && answers[0].accepted &&
                        answers[0].remove == MakeId(0x55),
                    "Replace after request change carries the new request id");

      // Clear prompt.
      view.prompt.reset();
      link.Update(cpu, {}, view);
      result.Expect(!link.prompt_visible(), "prompt removed cleanly");
    }

    // --- Priority: prompt closes Settings and every sheet page, and blocks opening them ---
    {
      domain::LinkView view;
      view.details = DefaultDetails();
      view.computers = FiveComputers();
      link.Update(cpu, {}, view);

      // Prompt closes Settings.
      Click(link.system().gear());
      result.Expect(link.settings_panel().visible(), "settings opened before prompt");
      view.prompt = domain::PairingPrompt{200, "New-PC", "123456", false};
      link.Update(cpu, {}, view);
      result.Expect(!link.settings_panel().visible() && link.prompt_visible(),
                    "a prompt arriving closes an open settings panel");
      Click(link.system().gear());
      Click(link.system().connection_label());
      result.Expect(!link.settings_panel().visible() && !link.about_visible(),
                    "neither settings nor Host link sheet opens over a pairing prompt");

      // Prompt closes Host link details, Computers list, and Removing sheet.
      view.prompt.reset();
      link.Update(cpu, {}, view);
      for (int depth = 0; depth < 3; ++depth) {
        Click(link.system().connection_label());
        if (depth >= 1) Click(link.computers_entry_row());
        if (depth >= 2) Click(link.sheet_row(0));
        result.Expect(link.about_visible(), "sheet opened before prompt");
        view.prompt =
            domain::PairingPrompt{static_cast<uint32_t>(201 + depth), "New-PC", "123456", false};
        link.Update(cpu, {}, view);
        result.Expect(!link.about_visible() && link.about_panel() == nullptr &&
                          link.about_scrim() == nullptr && link.prompt_visible(),
                      "a prompt arriving closes the sheet from any page");
        view.prompt.reset();
        link.Update(cpu, {}, view);
      }
    }

    // --- Longest labels (24x'W' and 24x'W' + " (a1b2)") and format-string safety ---
    {
      const std::string wide24(24, 'W');
      const std::string wide_suffix = wide24 + " (a1b2)";
      domain::LinkView view;
      view.details = DefaultDetails();
      view.computers = {
          {MakeId(0xa1), wide_suffix, true}, {MakeId(0xb2), wide24, false},
          {MakeId(0xc3), "%s%n%x", false},   {MakeId(0xd4), wide_suffix, false},
          {MakeId(0xe5), wide24, false},
      };
      link.Update(cpu, {}, view);

      // Computers list: connected longest row must not overlap "Connected" or chevron.
      Click(link.system().connection_label());
      Click(link.computers_entry_row());
      RenderOnce();
      lv_obj_t* row0 = link.sheet_row(0);
      lv_obj_t* name0 = FindLabelPrefix(row0, "WWWW");
      lv_obj_t* conn0 = FindLabel(row0, "Connected");
      lv_obj_t* chev0 = FindLabel(row0, LV_SYMBOL_RIGHT);
      bool row0_ok = name0 != nullptr && conn0 != nullptr && chev0 != nullptr;
      if (row0_ok) {
        lv_area_t name0_box, conn0_box, chev0_box, row0_box;
        lv_obj_get_coords(row0, &row0_box);
        lv_obj_get_coords(name0, &name0_box);
        lv_obj_get_coords(conn0, &conn0_box);
        lv_obj_get_coords(chev0, &chev0_box);
        const std::string ellipsized = lv_label_get_text(name0);
        row0_ok = lv_label_get_long_mode(name0) == LV_LABEL_LONG_DOT && ellipsized.size() >= 3 &&
                  ellipsized.compare(ellipsized.size() - 3, 3, "...") == 0 &&
                  name0_box.x2 < conn0_box.x1 && conn0_box.x2 < chev0_box.x1 &&
                  name0_box.x1 >= row0_box.x1 && chev0_box.x2 <= row0_box.x2;
      }
      result.Expect(row0_ok && AllLabelsInside(link.about_panel()),
                    "24xW + (a1b2) ellipsizes inside its box and never overlaps Connected or "
                    "chevron");
      // Format-specifier name is set verbatim (not formatted).
      result.Expect(ContainsText(link.sheet_row(2), "%s%n%x"),
                    "a computer name with % specifiers renders verbatim via lv_label_set_text");

      // Removing with longest name.
      Click(link.sheet_row(0));
      RenderOnce();
      result.Expect(AllLabelsInside(link.about_panel()),
                    "Removing with 24xW + (a1b2) keeps every label inside its box");
      Click(link.about_scrim());

      // Pairing free, full, Choosing, Confirming with longest names.
      view.prompt = domain::PairingPrompt{300, wide_suffix, "999999", false};
      link.Update(cpu, {}, view);
      RenderOnce();
      result.Expect(AllLabelsInside(link.prompt_panel()) &&
                        lv_label_get_long_mode(link.prompt_name_label()) == LV_LABEL_LONG_DOT,
                    "free prompt with 24xW + (a1b2) fits inside its box");

      view.prompt = domain::PairingPrompt{301, wide24, "999999", true};
      link.Update(cpu, {}, view);
      RenderOnce();
      result.Expect(AllLabelsInside(link.prompt_panel()),
                    "full prompt with 24xW fits inside its box");

      Click(link.prompt_primary_button());
      RenderOnce();
      result.Expect(AllLabelsInside(link.prompt_panel()),
                    "Choosing with five 24xW+(a1b2) rows fits inside its box");

      Click(link.prompt_row(0));
      RenderOnce();
      result.Expect(AllLabelsInside(link.prompt_panel()) &&
                        lv_label_get_long_mode(link.prompt_remove_label()) == LV_LABEL_LONG_DOT &&
                        lv_label_get_long_mode(link.prompt_name_label()) == LV_LABEL_LONG_DOT,
                    "Confirming with longest Remove/Add names fits inside its box");

      view.prompt.reset();
      link.Update(cpu, {}, view);
    }

    // --- 200x open/close leak check across every screen ---
    {
      domain::LinkView view;
      view.details = DefaultDetails();
      view.computers = FiveComputers();
      link.Update(cpu, {}, view);
      RenderOnce();

      const auto exercise_all = [&](uint32_t base_req) {
        // Sheet: Details -> Computers -> Removing -> Cancel -> Done
        Click(link.system().connection_label());
        Click(link.computers_entry_row());
        Click(link.sheet_row(0));
        Click(link.sheet_cancel_button());
        Click(link.about_done_button());
        // Free prompt -> disappear
        view.prompt = domain::PairingPrompt{base_req, "Studio-Mac", "123456", false};
        link.Update(cpu, {}, view);
        view.prompt.reset();
        link.Update(cpu, {}, view);
        // Full prompt -> Choosing -> Confirming -> Back -> Back -> disappear
        view.prompt = domain::PairingPrompt{base_req + 1, "New-Laptop", "654321", true};
        link.Update(cpu, {}, view);
        Click(link.prompt_primary_button());
        Click(link.prompt_row(1));
        Click(link.prompt_secondary_button());
        Click(link.prompt_secondary_button());
        view.prompt.reset();
        link.Update(cpu, {}, view);
      };

      // Warm up one cycle so any one-time shared styles are already allocated.
      exercise_all(1000);
      lv_timer_handler();
      lv_mem_monitor_t before{};
      lv_mem_monitor(&before);
      const size_t used_before = before.total_size - before.free_size;

      for (uint32_t i = 0; i < 200; ++i) {
        exercise_all(2000 + i * 2);
      }
      lv_timer_handler();
      lv_mem_monitor_t after{};
      lv_mem_monitor(&after);
      const size_t used_after = after.total_size - after.free_size;
      std::printf("LVGL pool after 200 cycles: before=%u after=%u\n",
                  static_cast<unsigned>(used_before), static_cast<unsigned>(used_after));
      result.Expect(used_after <= used_before,
                    "opening and closing every screen 200 times does not grow LVGL pool usage");
    }
  }

  // --- Full-Overview LVGL pool peak measurement with every new screen opened ---
  {
    ScriptedClock clock;
    domain::HostFeed feed(clock, 1);
    std::array<uint8_t, proto::kSessionIdBytes> session{};
    for (uint8_t i = 0; i < session.size(); ++i) session[i] = i;
    feed.StartSession(session);
    constexpr uint64_t kGB = 1000ULL * 1000 * 1000;
    constexpr uint64_t kGiB = 1ULL << 30;
    proto::SnapshotGroups groups;
    groups.ram = proto::RamSnapshot{proto::Availability::kAvailable, 11 * kGiB, 16 * kGiB, 0,
                                    proto::Freshness::kFresh};
    groups.storage =
        proto::StorageSnapshot{proto::Availability::kAvailable, 500 * kGB,  200 * kGB, 0,
                               proto::Availability::kAvailable, 12'300'000, 4'500'000, 0};
    proto::BatterySnapshot battery;
    battery.charge_availability = proto::Availability::kAvailable;
    battery.charge_per_mille = 870;
    battery.state = proto::BatteryState::kDischarging;
    battery.time_remaining_min = 312;
    battery.condition_availability = proto::Availability::kAvailable;
    battery.max_capacity_per_mille = 910;
    battery.condition = proto::BatteryCondition::kNormal;
    groups.battery = battery;
    groups.agents = proto::AgentsSnapshot{
        proto::Availability::kAvailable,
        0,
        {proto::AgentState::kBusy, proto::AgentState::kBusy, proto::AgentState::kBusy,
         proto::AgentState::kBusy, proto::AgentState::kBusy}};
    proto::NetworkSnapshot network;
    network.traffic_availability = proto::Availability::kAvailable;
    network.route_kind = proto::RouteKind::kWifi;
    network.rx_bytes_per_s = 1'200'000;
    network.tx_bytes_per_s = 340'000;
    network.coverage = proto::WifiCoverage::kObservable;
    network.channel = 6;
    groups.network = network;
    clock.Set(2000);
    feed.Push(SnapshotFrame(1, groups));
    feed.Tick();

    ui::LinkScreen full_link(screen, {.forget = [](const domain::Identity&) { return false; }},
                             [](const domain::DisplaySettings&) {}, {});
    std::vector<domain::MetricCardView> cards;
    for (const auto& card : domain::Cards()) cards.push_back(card.make(feed.state(), 2000));
    const auto status = domain::MakeCpuView(feed.state(), 2000);
    const auto agents = domain::MakeAgentsBar(feed.state(), 2000);
    domain::CoverageStatus coverage;
    coverage.wifi = {domain::RadioSlotState::kScanning, 6};
    coverage.ble = {domain::RadioSlotState::kIdle, 0};

    const std::string wide_suffix = std::string(24, 'W') + " (a1b2)";
    domain::LinkView view;
    view.details = DefaultDetails();
    view.computers = {
        {MakeId(0xa1), wide_suffix, true},  {MakeId(0xb2), wide_suffix, false},
        {MakeId(0xc3), wide_suffix, false}, {MakeId(0xd4), wide_suffix, false},
        {MakeId(0xe5), wide_suffix, false},
    };
    view.fault = "The pairing could not be saved";

    const auto render = [&] {
      full_link.Update(status, cards, view, agents, coverage);
      RenderOnce();
    };
    render();
    Click(full_link.system().connection_label());
    RenderOnce();
    Click(full_link.computers_entry_row());
    RenderOnce();
    Click(full_link.sheet_row(0));
    RenderOnce();
    Click(full_link.sheet_remove_button());
    RenderOnce();
    Click(full_link.about_scrim());
    RenderOnce();

    view.prompt = domain::PairingPrompt{900, wide_suffix, "317734", false};
    render();
    view.prompt = domain::PairingPrompt{901, wide_suffix, "654321", true};
    render();
    Click(full_link.prompt_primary_button());
    RenderOnce();
    Click(full_link.prompt_row(0));
    RenderOnce();
    view.prompt.reset();
    render();

    lv_mem_monitor_t memory{};
    lv_mem_monitor(&memory);
    std::printf("LVGL pool peak with full Overview + all TB22 screens: %u of %u bytes\n",
                static_cast<unsigned>(memory.max_used), static_cast<unsigned>(memory.total_size));
    result.Expect(memory.max_used <= 56600,
                  "LVGL pool max_used with all new screens stays within 56,600 bytes");
  }

  return result.Finish("simulator settings");
}

}  // namespace simulator::scenarios
