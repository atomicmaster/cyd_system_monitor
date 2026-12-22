// SPDX-License-Identifier: GPL-3.0-only
#include <algorithm>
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
#include "firmware/domain/cpu_view.hpp"
#include "firmware/domain/host_feed.hpp"
#include "firmware/ui/system/system_screen.hpp"
#include "firmware/ui/theme.hpp"
#include "protocol.hpp"
#include "scenarios.hpp"

namespace simulator::scenarios {
namespace {

namespace domain = firmware::domain;
namespace proto = cyd::protocol;
using firmware::ui::system::MetricCard;
using firmware::ui::system::SystemScreen;
namespace theme = firmware::ui::theme;

constexpr uint64_t kGiB = 1ULL << 30;
constexpr uint64_t kGB = 1000ULL * 1000 * 1000;

bool Has(lv_obj_t* label, const char* text) {
  return std::strstr(lv_label_get_text(label), text) != nullptr;
}

int TextWidth(lv_obj_t* label, const std::string& text) {
  lv_point_t size;
  lv_text_get_size(&size, text.c_str(), lv_obj_get_style_text_font(label, 0), 0, 0, LV_COORD_MAX,
                   LV_TEXT_FLAG_NONE);
  return static_cast<int>(size.x);
}

// Every visible label under `object` lies inside the card's content box and
// its text fits its own width (each is a single clipped line), except
// `wrapped`, a dial's value, which is checked separately.
bool LabelsFit(lv_obj_t* object, const lv_area_t& box, lv_obj_t* wrapped, std::string* why) {
  for (uint32_t i = 0; i < lv_obj_get_child_count(object); ++i) {
    lv_obj_t* child = lv_obj_get_child(object, static_cast<int32_t>(i));
    if (lv_obj_has_flag(child, LV_OBJ_FLAG_HIDDEN)) continue;
    if (lv_obj_check_type(child, &lv_label_class) && child != wrapped) {
      const std::string text = lv_label_get_text(child);
      lv_area_t area;
      lv_obj_get_coords(child, &area);
      if (area.x1 < box.x1 || area.x2 > box.x2 || area.y1 < box.y1 || area.y2 > box.y2) {
        *why = "outside the card \"" + text + "\"";
        return false;
      }
      if (TextWidth(child, text) > lv_obj_get_content_width(child)) {
        *why = "clipped \"" + text + "\"";
        return false;
      }
    }
    if (!LabelsFit(child, box, wrapped, why)) return false;
  }
  return true;
}

// Whether a card's text fits its widget without clipping. Every line is a
// single clipped label. A dial's value may wrap at spaces ("Last" / "62%") but
// no word may be wider than the ring's opening, and the wrapped text must fit
// the ring's inner height.
bool CardFits(const MetricCard& card, std::string* why) {
  lv_obj_update_layout(card.root());
  lv_area_t box;
  lv_obj_get_content_coords(card.root(), &box);
  lv_obj_t* value = card.dial() ? card.value_label() : nullptr;
  if (!LabelsFit(card.root(), box, value, why)) return false;
  if (value == nullptr) return true;
  const std::string value_text = lv_label_get_text(value);
  size_t start = 0;
  while (start <= value_text.size()) {
    const size_t end = std::min(value_text.find(' ', start), value_text.size());
    if (TextWidth(value, value_text.substr(start, end - start)) > lv_obj_get_width(value)) {
      *why = "dial word in \"" + value_text + "\"";
      return false;
    }
    start = end + 1;
  }
  lv_point_t wrapped;
  lv_text_get_size(&wrapped, value_text.c_str(), lv_obj_get_style_text_font(value, 0), 0, 0,
                   lv_obj_get_width(value), LV_TEXT_FLAG_NONE);
  if (wrapped.y > lv_obj_get_width(value)) {
    *why = "dial value too tall \"" + value_text + "\"";
    return false;
  }
  return true;
}

// Every visible child of `parent` lies inside its content area.
bool ChildrenInside(lv_obj_t* parent, std::string* why) {
  lv_obj_update_layout(parent);
  lv_area_t box;
  lv_obj_get_content_coords(parent, &box);
  for (uint32_t i = 0; i < lv_obj_get_child_count(parent); ++i) {
    lv_obj_t* child = lv_obj_get_child(parent, static_cast<int32_t>(i));
    if (lv_obj_has_flag(child, LV_OBJ_FLAG_HIDDEN)) continue;
    const bool label = lv_obj_check_type(child, &lv_label_class);
    lv_area_t area;
    lv_obj_get_coords(child, &area);
    if (area.x1 < box.x1 || area.x2 > box.x2 || area.y1 < box.y1 || area.y2 > box.y2) {
      *why = (label ? std::string(lv_label_get_text(child)) : std::string("a badge")) + " x " +
             std::to_string(area.x1) + ".." + std::to_string(area.x2) + " y " +
             std::to_string(area.y1) + ".." + std::to_string(area.y2) + " in " +
             std::to_string(box.x1) + ".." + std::to_string(box.x2) + " y " +
             std::to_string(box.y1) + ".." + std::to_string(box.y2);
      return false;
    }
    if (label && TextWidth(child, lv_label_get_text(child)) > lv_obj_get_content_width(child)) {
      *why = lv_label_get_text(child);
      return false;
    }
  }
  return true;
}

// A HostFeed with an open session, a scripted clock, and the Overview drawn
// from it through the registry, exactly as the board draws it.
class Overview {
 public:
  explicit Overview(lv_obj_t* screen) : feed_(clock_, 1), ui_(screen) {
    std::array<uint8_t, proto::kSessionIdBytes> session{};
    for (uint8_t i = 0; i < session.size(); ++i) session[i] = i;
    feed_.StartSession(session);
  }

  void Push(uint64_t ms, const proto::SnapshotGroups& groups, uint16_t cpu_per_mille = 480) {
    clock_.Set(ms);
    proto::Envelope envelope;
    envelope.type = proto::MessageType::kSnapshot;
    envelope.sequence = ++sequence_;
    for (uint8_t i = 0; i < envelope.session.size(); ++i) envelope.session[i] = i;
    const proto::CpuSnapshot cpu{proto::Availability::kAvailable, cpu_per_mille, 0,
                                 proto::Freshness::kFresh, 0};
    std::vector<uint8_t> frame;
    proto::EncodeSnapshot(envelope, cpu, groups, &frame);
    feed_.Push(frame);
  }

  void Render(uint64_t ms, const domain::CoverageStatus& coverage = {},
              const std::string& notice = {}) {
    clock_.Set(ms);
    feed_.Tick();
    std::vector<domain::MetricCardView> cards;
    for (const auto& card : domain::Cards()) cards.push_back(card.make(feed_.state(), ms));
    ui_.Update(domain::MakeCpuView(feed_.state(), ms), cards,
               domain::MakeAgentsBar(feed_.state(), ms), coverage, notice);
    RenderOnce();
  }

  SystemScreen& ui() { return ui_; }
  const MetricCard& Card(const char* id) const {
    for (size_t i = 0; i < domain::Cards().size(); ++i) {
      if (std::string(domain::Cards()[i].id) == id) return ui_.card(i);
    }
    return ui_.card(0);
  }

 private:
  ScriptedClock clock_;
  domain::HostFeed feed_;
  SystemScreen ui_;
  uint32_t sequence_ = 0;
};

// Sweeps one card over many snapshots, checking each rendering fits.
class FitSweep {
 public:
  FitSweep(Overview& overview, const char* id) : overview_(overview), id_(id) {}
  void Check(uint64_t ms, const proto::SnapshotGroups& groups, uint64_t render_ms = 0) {
    overview_.Push(ms, groups);
    overview_.Render(render_ms != 0 ? render_ms : ms);
    Measure();
  }
  void Measure() {
    ++variants_;
    std::string why;
    if (!CardFits(overview_.Card(id_), &why)) {
      std::printf("%s card text does not fit: %s\n", id_, why.c_str());
      fits_ = false;
    }
  }
  int variants() const { return variants_; }
  bool fits() const { return fits_; }

 private:
  Overview& overview_;
  const char* id_;
  int variants_ = 0;
  bool fits_ = true;
};

}  // namespace

// Draws the Overview through the card registry and checks its content, its
// fixed layout, and that every text variant the domain can produce fits.
int RunSystemScreen() {
  ScenarioResult result;
  lv_obj_t* screen = InitLvglHeadless();
  Overview overview(screen);
  SystemScreen& ui = overview.ui();

  domain::ObservationScheduler scheduler;
  domain::CoverageLedger ledger;
  const auto run_windows = [&](uint64_t now_ms, int count, bool lossy) {
    for (int i = 0; i < count; ++i) {
      const auto window = scheduler.NextWindow(now_ms);
      if (!window) break;
      ledger.Record(domain::CompletedReport(*window, lossy ? 0u : window->planned_ms, 0u));
      now_ms += window->planned_ms;
    }
  };
  const auto render = [&](uint64_t now_ms) {
    overview.Render(
        now_ms, domain::MakeCoverageStatus(domain::MakeCoverageView(scheduler, ledger, now_ms)));
  };

  render(1000);
  result.Expect(ui.card_count() == domain::Cards().size(), "one card widget per registered card");
  // The lowest pixel of each dial's title is above the top of its ring.
  for (int i = 0; i < 3; ++i) {
    lv_obj_t* title = ui.card(i).title_label();
    lv_obj_update_layout(title);
    const lv_font_t* font = lv_obj_get_style_text_font(title, 0);
    int32_t lowest = 0;
    for (const char* c = lv_label_get_text(title); *c != '\0'; ++c) {
      lv_font_glyph_dsc_t glyph;
      if (lv_font_get_glyph_dsc(font, &glyph, static_cast<uint8_t>(*c), 0))
        lowest = std::max<int32_t>(lowest, font->line_height - font->base_line - glyph.ofs_y);
    }
    lv_area_t title_area, ring_area;
    lv_obj_get_coords(title, &title_area);
    lv_obj_get_coords(ui.card(i).arc(), &ring_area);
    result.Expect(title_area.y1 + lowest < ring_area.y1, "a dial's title clears its ring");
  }
  result.Expect(Has(ui.card(0).title_label(), "CPU") && Has(ui.card(1).title_label(), "RAM"),
                "cards appear in registry order: CPU, RAM");
  result.Expect(ui.card(0).dial() && ui.card(1).dial() && overview.Card("storage").dial() &&
                    !overview.Card("battery").dial() && !overview.Card("network").dial(),
                "CPU, RAM and Storage are dials; Battery and Network are panels");
  result.Expect(Has(ui.card(1).value_label(), "--") && !ui.card(1).dimmed() &&
                    lv_obj_has_flag(ui.card(1).arc(), LV_OBJ_FLAG_HIDDEN),
                "RAM shows -- and no arc before any Host data");

  const proto::RamSnapshot ram{proto::Availability::kAvailable, 8 * kGiB, 16 * kGiB, 0,
                               proto::Freshness::kFresh};
  overview.Push(2000, {.ram = ram});
  render(2000);
  result.Expect(Has(ui.card(0).value_label(), "48%"), "CPU dial shows the live CPU value");
  result.Expect(Has(ui.card(1).value_label(), "50%") &&
                    Has(ui.card(1).note_label(), "8.0 / 16.0 GB") && !ui.card(1).dimmed() &&
                    lv_arc_get_value(ui.card(1).arc()) == 500,
                "RAM dial shows the occupied share, used / total under it, and a live arc");
  result.Expect(Has(ui.connection_label(), LV_SYMBOL_USB),
                "status bar shows live Host data as the USB glyph");

  overview.Push(3000, {.ram = proto::RamSnapshot{proto::Availability::kError, 0, 0, 0,
                                                 proto::Freshness::kFresh}});
  render(3000);
  result.Expect(Has(ui.card(1).value_label(), "--") && Has(ui.card(1).note_label(), "Read error") &&
                    lv_obj_has_flag(ui.card(1).arc(), LV_OBJ_FLAG_HIDDEN),
                "a RAM read error shows -- and its cause, and no arc: never zero");
  result.Expect(Has(ui.card(0).value_label(), "48%"), "CPU is unaffected by the RAM error");

  overview.Push(4000, {.ram = ram});
  render(4000);
  result.Expect(Has(ui.card(1).value_label(), "50%"), "RAM recovers when readable again");

  render(7100);                   // 3.1 s since the last frame
  for (int i = 0; i < 10; ++i) {  // let the decay animation finish
    lv_tick_inc(100);
    lv_timer_handler();
  }
  result.Expect(Has(ui.card(1).value_label(), "Last 50%") && ui.card(1).dimmed() &&
                    lv_arc_get_value(ui.card(1).arc()) == 0 &&
                    !lv_obj_has_flag(ui.card(1).arc(), LV_OBJ_FLAG_HIDDEN),
                "stale RAM keeps its last value labelled Last while the dial decays to neutral");

  // Each radio keeps its own slot in the bar's tray; colour and a mark show
  // its state, and unknown never reads as quiet.
  const auto slot_is = [](lv_obj_t* icon, lv_obj_t* flag, lv_obj_t* slash, uint32_t color,
                          const char* flag_text, bool slashed) {
    // WiFi's icon is a symbol label; BLE's is a drawn rune (a line).
    const lv_color_t icon_color = lv_obj_check_type(icon, &lv_line_class)
                                      ? lv_obj_get_style_line_color(icon, 0)
                                      : lv_obj_get_style_text_color(icon, 0);
    return lv_color_eq(icon_color, theme::Color(color)) &&
           lv_color_eq(lv_obj_get_style_text_color(flag, 0), theme::Color(color)) &&
           std::strcmp(lv_label_get_text(flag), flag_text) == 0 &&
           lv_obj_has_flag(slash, LV_OBJ_FLAG_HIDDEN) != slashed;
  };
  const auto wifi_is = [&](uint32_t color, const char* flag, const char* channel, bool slashed) {
    return slot_is(ui.wifi_icon(), ui.wifi_flag_label(), ui.wifi_slash(), color, flag, slashed) &&
           std::strcmp(lv_label_get_text(ui.wifi_channel_label()), channel) == 0 &&
           lv_color_eq(lv_obj_get_style_text_color(ui.wifi_channel_label(), 0),
                       theme::Color(color));
  };
  const auto ble_is = [&](uint32_t color, const char* flag, bool slashed) {
    return slot_is(ui.ble_icon(), ui.ble_flag_label(), ui.ble_slash(), color, flag, slashed);
  };
  result.Expect(wifi_is(theme::kMuted, "?", "", false) && ble_is(theme::kMuted, "?", false),
                "both radios read unknown (muted, ?), not quiet, before the radio reports");
  run_windows(8000, 2, false);
  render(8500);
  result.Expect(wifi_is(theme::kCyan, "", "ch1", false) && ble_is(theme::kBlue, "", false),
                "in a BLE window both radios keep their steady colours; WiFi keeps its channel");
  run_windows(8500, 1, false);
  render(8750);
  result.Expect(wifi_is(theme::kCyan, "", "ch2", false) && ble_is(theme::kBlue, "", false),
                "a WiFi window names its channel; neither colour follows the window");
  // A window whose receiver is on but has not reported yet is already current.
  overview.Render(8800, domain::MakeCoverageStatus(domain::MakeCoverageView(
                            scheduler.config(), ledger, 8800,
                            domain::ActiveWindow{domain::Radio::kWifi, 3, 0, 8750, 205})));
  result.Expect(wifi_is(theme::kCyan, "", "ch3", false),
                "an active window names its channel before its report arrives");
  run_windows(8705, 2, true);
  render(9200);
  result.Expect(wifi_is(theme::kMuted, "~", "ch3", false) && ble_is(theme::kMuted, "~", false),
                "a lost window shows a muted ~ in its slot");
  scheduler.Configure({.wifi_enabled = false});
  render(9300);
  result.Expect(wifi_is(theme::kDim, "", "", true) && ble_is(theme::kMuted, "~", false),
                "a disabled radio is dim with a slash and no channel");
  scheduler.Configure({.wifi_enabled = false, .ble_enabled = false});
  render(9400);
  result.Expect(wifi_is(theme::kDim, "", "", true) && ble_is(theme::kDim, "", true),
                "Host only is both slots dim and slashed");
  render(200000);
  result.Expect(wifi_is(theme::kDim, "", "", true) && ble_is(theme::kDim, "", true) &&
                    !Has(ui.connection_label(), "Connected"),
                "the tray stays in the bar while the Host link goes stale");

  // Every slot state for both radios: its colour, mark, slash and channel, and
  // nothing in the bar moves when the state changes.
  {
    using domain::RadioSlotState;
    struct Expected {
      RadioSlotState state;
      uint32_t wifi_color;
      uint32_t ble_color;
      const char* flag;
      bool slashed;
    };
    const Expected expected[] = {
        {RadioSlotState::kScanning, theme::kCyan, theme::kBlue, "", false},
        {RadioSlotState::kIdle, theme::kCyan, theme::kBlue, "", false},
        {RadioSlotState::kOff, theme::kDim, theme::kDim, "", true},
        {RadioSlotState::kGap, theme::kMuted, theme::kMuted, "~", false},
        {RadioSlotState::kNoData, theme::kMuted, theme::kMuted, "?", false},
        {RadioSlotState::kFault, theme::kText, theme::kText, "!", false},
    };
    lv_obj_t* const parts[] = {ui.connection_label(),   ui.radio_tray(),      ui.wifi_icon(),
                               ui.wifi_channel_label(), ui.wifi_flag_label(), ui.ble_icon(),
                               ui.ble_flag_label(),     ui.tray_separator(),  ui.clock_label()};
    const auto coords = [&] {
      std::vector<lv_area_t> areas;
      lv_obj_update_layout(screen);
      for (lv_obj_t* part : parts) {
        lv_area_t area;
        lv_obj_get_coords(part, &area);
        areas.push_back(area);
      }
      return areas;
    };
    const auto same = [](const std::vector<lv_area_t>& a, const std::vector<lv_area_t>& b) {
      for (size_t i = 0; i < a.size(); ++i) {
        if (a[i].x1 != b[i].x1 || a[i].x2 != b[i].x2 || a[i].y1 != b[i].y1 || a[i].y2 != b[i].y2)
          return false;
      }
      return true;
    };
    overview.Render(300000, {});
    const auto reference = coords();
    bool fixed = true, all_right = true, collapsed = true;
    for (const Expected& e : expected) {
      for (const uint8_t channel : {uint8_t{0}, uint8_t{6}, uint8_t{11}, uint8_t{14}}) {
        domain::CoverageStatus status;
        status.wifi = {e.state, channel};
        status.ble = {e.state, 0};
        overview.Render(300000, status);
        const std::string text = channel == 0 ? "" : "ch" + std::to_string(channel);
        all_right = all_right && wifi_is(e.wifi_color, e.flag, text.c_str(), e.slashed) &&
                    ble_is(e.ble_color, e.flag, e.slashed);
        if (e.state == RadioSlotState::kOff) {
          // Off is an operator toggle, not a reading: its empty boxes collapse.
          collapsed = collapsed && lv_obj_has_flag(ui.wifi_channel_label(), LV_OBJ_FLAG_HIDDEN) &&
                      lv_obj_has_flag(ui.wifi_flag_label(), LV_OBJ_FLAG_HIDDEN) &&
                      lv_obj_has_flag(ui.ble_flag_label(), LV_OBJ_FLAG_HIDDEN);
        } else {
          fixed = fixed && same(reference, coords());
        }
      }
    }
    result.Expect(all_right, "every slot state shows its colour, mark, slash and channel");
    result.Expect(fixed, "no tray, connection or clock position moves with any reading or channel");
    result.Expect(collapsed, "an off radio collapses its flag box and WiFi's channel box");
    // WiFi off with BLE working: the slashed WiFi icon sits a slot gap from BLE.
    {
      domain::CoverageStatus status;
      status.wifi = {RadioSlotState::kOff, 0};
      status.ble = {RadioSlotState::kScanning, 0};
      overview.Render(300000, status);
      lv_obj_update_layout(screen);
      lv_area_t wifi, ble;
      lv_obj_get_coords(ui.wifi_icon(), &wifi);
      lv_obj_get_coords(ui.ble_icon(), &ble);
      result.Expect(ble.x1 - wifi.x2 <= 12, "WiFi off leaves no empty channel gap before BLE");
      overview.Render(300000, {});
      fixed = same(reference, coords());
      result.Expect(fixed, "turning WiFi back on restores every position");
    }
  }

  // The persistent bar: connection, a free centre, the tray and the clock.
  // The tray is fixed-width, so its flags count in the worst case; the longest
  // connection and clock must fit with it.
  {
    lv_obj_update_layout(screen);
    const auto widest = [&](lv_obj_t* label, const std::vector<std::string>& texts,
                            std::string* which) {
      int best = 0;
      for (const auto& text : texts) {
        if (TextWidth(label, text) > best) {
          best = TextWidth(label, text);
          *which = text;
        }
      }
      return best;
    };
    // Every connection text MakeCpuView writes, and the longest clocks: 12 h
    // with an unknown zone (so it reads UTC), and no time at all.
    std::vector<std::string> connections;
    for (const auto connection :
         {domain::ConnectionState::kNegotiating, domain::ConnectionState::kLive,
          domain::ConnectionState::kStale, domain::ConnectionState::kDisconnected,
          domain::ConnectionState::kIncompatible}) {
      domain::HostState state;
      state.connection = connection;
      connections.push_back(domain::MakeCpuView(state, 0).connection);
    }
    const std::vector<std::string> clocks = {"Time unavailable", "12:58 PM UTC", "12:58 PM",
                                             "23:58 UTC", "23:58"};
    std::string long_connection, long_clock;
    const int connection_w = widest(ui.connection_label(), connections, &long_connection);
    const int clock_w = widest(ui.clock_label(), clocks, &long_clock);
    // Show the flags on both radios and the widest channel, then measure.
    domain::CoverageStatus worst;
    worst.wifi = {domain::RadioSlotState::kFault, 14};
    worst.ble = {domain::RadioSlotState::kNoData, 0};
    overview.Render(300000, worst);
    lv_obj_update_layout(screen);
    const int tray_w = lv_obj_get_width(ui.radio_tray());
    const int bar_w = lv_obj_get_content_width(ui.status_bar());
    const int gear_w = lv_obj_get_width(ui.gear());
    const int need_worst = connection_w + tray_w + clock_w + gear_w;
    std::printf(
        "status bar %d px: worst connection \"%s\" %d + tray (flags shown) %d + clock \"%s\" %d + "
        "gear %d "
        "= %d\n",
        bar_w, long_connection.c_str(), connection_w, tray_w, long_clock.c_str(), clock_w, gear_w,
        need_worst);
    result.Expect(
        need_worst <= bar_w,
        "the longest connection and clock fit the bar together with the tray and the gear");
    // Each fixed box holds its widest text.
    bool boxes_fit = true;
    for (const char* text : {"ch11", "ch14", "ch10", "ch13", "ch12"})
      boxes_fit = boxes_fit && TextWidth(ui.wifi_channel_label(), text) <= 27;
    for (const char* text : {"~", "?", "!"})
      boxes_fit = boxes_fit && TextWidth(ui.wifi_flag_label(), text) <= 7;
    result.Expect(boxes_fit, "the channel box fits ch14 and the flag box fits ~ ? !");
    lv_area_t gear_box, bar_box;
    lv_obj_get_coords(ui.gear(), &gear_box);
    lv_obj_get_coords(ui.status_bar(), &bar_box);
    result.Expect(gear_box.x2 == bar_box.x2 && lv_obj_get_width(ui.gear()) >= 24 &&
                      lv_obj_get_height(ui.gear()) >= 20 &&
                      lv_obj_has_flag(ui.gear(), LV_OBJ_FLAG_CLICKABLE),
                  "the gear is a 24x20 touch target at the bar's right end");
    lv_area_t tray_box, connection_box, clock_box;
    lv_obj_get_coords(ui.radio_tray(), &tray_box);
    lv_obj_get_coords(ui.connection_label(), &connection_box);
    lv_obj_get_coords(ui.clock_label(), &clock_box);
    result.Expect(tray_box.x1 > connection_box.x2 && tray_box.x2 < clock_box.x1,
                  "the tray sits between the connection and the clock");
    result.Expect(clock_box.x2 < gear_box.x1, "the gear sits right of the clock");
    result.Expect(
        lv_obj_get_height(ui.tray_separator()) == 12 && lv_obj_get_width(ui.tray_separator()) == 1,
        "the separator is a 1x12 hairline");
    // Touch targets: the whole right-hand group opens Settings (a slot opens
    // Radios); none overlaps the connection's (the settings scenario taps the centre).
    lv_area_t wifi_hit, ble_hit, clock_hit, gear_hit, connection_hit, wifi_box, ble_box;
    lv_obj_get_click_area(ui.wifi_group(), &wifi_hit);
    lv_obj_get_click_area(ui.ble_group(), &ble_hit);
    lv_obj_get_click_area(ui.clock_label(), &clock_hit);
    lv_obj_get_click_area(ui.gear(), &gear_hit);
    lv_obj_get_click_area(ui.connection_label(), &connection_hit);
    lv_obj_get_coords(ui.wifi_group(), &wifi_box);
    lv_obj_get_coords(ui.ble_group(), &ble_box);
    result.Expect(lv_obj_has_flag(ui.wifi_group(), LV_OBJ_FLAG_CLICKABLE) &&
                      lv_obj_has_flag(ui.ble_group(), LV_OBJ_FLAG_CLICKABLE) &&
                      lv_obj_has_flag(ui.clock_label(), LV_OBJ_FLAG_CLICKABLE) &&
                      lv_obj_has_flag(ui.gear(), LV_OBJ_FLAG_CLICKABLE),
                  "the WiFi slot, BLE slot, clock and gear are all touch targets");
    for (const lv_area_t* hit : {&wifi_hit, &ble_hit, &clock_hit, &gear_hit}) {
      result.Expect(hit->y2 - hit->y1 + 1 >= 28 && hit->y1 <= bar_box.y1 && hit->y2 >= bar_box.y2,
                    "each right-hand target covers the bar's full height with margin");
    }
    result.Expect(wifi_hit.x1 <= wifi_box.x1 - 4 && ble_hit.x2 >= ble_box.x2 + 4 &&
                      wifi_hit.x2 + 1 >= ble_hit.x1,
                  "the two slots' targets cover the slots and meet across the gap between them");
    result.Expect(ble_hit.x2 < clock_hit.x2 && clock_hit.x2 + 1 >= gear_hit.x1,
                  "the clock's target runs on into the gear's");
    result.Expect(connection_hit.x2 < wifi_hit.x1,
                  "the connection's target does not overlap the radio slots'");
  }

  // The fixed layout: every card and the Agents bar sit inside the 320x240
  // display without overlapping, and nothing scrolls.
  {
    lv_obj_update_layout(screen);
    std::vector<lv_area_t> boxes;
    for (size_t i = 0; i < ui.card_count(); ++i) {
      lv_area_t box;
      lv_obj_get_coords(ui.card(i).root(), &box);
      boxes.push_back(box);
    }
    lv_area_t bar_box, agents_box;
    lv_obj_get_coords(ui.status_bar(), &bar_box);
    lv_obj_get_coords(ui.agents_bar().root(), &agents_box);
    boxes.push_back(bar_box);
    boxes.push_back(agents_box);
    bool inside = true, apart = true;
    for (size_t i = 0; i < boxes.size(); ++i) {
      const lv_area_t& a = boxes[i];
      inside = inside && a.x1 >= 0 && a.x2 < 320 && a.y1 >= 0 && a.y2 < 240;
      for (size_t j = i + 1; j < boxes.size(); ++j) {
        const lv_area_t& b = boxes[j];
        apart = apart && (a.x2 < b.x1 || b.x2 < a.x1 || a.y2 < b.y1 || b.y2 < a.y1);
      }
    }
    result.Expect(inside, "the status bar, every card and the Agents bar sit inside 320x240");
    result.Expect(apart, "no two Overview parts overlap");
    result.Expect(agents_box.y1 > bar_box.y2 && agents_box.y2 >= 230,
                  "the Agents bar runs along the bottom");
    result.Expect(!lv_obj_has_flag(ui.root(), LV_OBJ_FLAG_SCROLLABLE) &&
                      lv_obj_get_scroll_bottom(ui.root()) <= 0,
                  "the Overview does not scroll");
  }

  // CPU: every whole percentage, live and Last.
  {
    FitSweep sweep(overview, "cpu");
    for (uint16_t per_mille = 0; per_mille <= 1000; per_mille += 5) {
      overview.Push(100'000, {}, per_mille);
      overview.Render(100'000);
      sweep.Measure();
    }
    overview.Render(104'000);
    sweep.Measure();
    result.Expect(sweep.fits(), "every CPU dial text fits (fresh and Last)");
  }

  // CPU cores: one bar per logical processor in the Host's order, for 1 to 64.
  {
    using Bars = firmware::ui::system::CoreBars;
    using enum proto::CoreKind;
    bool fits = true;
    for (size_t count = 1; count <= proto::kMaxProcessors; ++count) {
      const auto layout = Bars::Layout(count);
      const auto per_line = static_cast<int32_t>(layout.per_line);
      const int32_t width = per_line * layout.bar_width + (per_line - 1) * layout.gap;
      fits = fits && layout.bar_width >= 2 && layout.left >= 0 &&
             layout.left + width <= Bars::kWidth && layout.lines * layout.per_line >= count &&
             (layout.lines == 1) == (count <= 16) &&
             (layout.lines == 1 || layout.per_line % 2 == 0) &&
             static_cast<int32_t>(layout.lines) * (layout.line_height + 1) - 1 <= Bars::kHeight;
    }
    result.Expect(fits, "1 to 64 core bars fit under the dial, at least 2 px wide");
    // Heights rank the speeds present: a lone kind is always full height.
    const auto heights = [](std::initializer_list<proto::CoreKind> kinds, size_t count) {
      std::vector<domain::CoreBar> bars;
      for (const auto kind : kinds) bars.push_back({.load_percent = 0, .kind = kind});
      std::vector<int32_t> out;
      for (const auto kind : kinds)
        out.push_back(
            Bars::TrackHeight(Bars::SpeedRank(kind, bars), Bars::Layout(count).line_height));
      return out;
    };
    using Heights = std::vector<int32_t>;
    const bool shapes = heights({kPerformance, kEfficient, kLowPower}, 16) == Heights{11, 8, 5} &&
                        heights({kPerformance, kEfficient, kLowPower}, 64) == Heights{7, 5, 3} &&
                        heights({kSuper, kPerformance}, 18) == Heights{7, 5} &&
                        heights({kSuper, kEfficient}, 10) == Heights{11, 8} &&
                        heights({kVCache, kPerformance}, 32) == Heights{7, 7} &&
                        heights({kVCache}, 16) == Heights{11};
    result.Expect(shapes,
                  "faster cores are taller than slower ones, and a lone kind is full height");

    const auto cores = [](uint8_t count) {
      proto::CoresSnapshot g;
      g.availability = proto::Availability::kAvailable;
      g.count = count;
      g.load.fill(0);
      for (size_t i = 0; i < count; ++i) g.load[i] = static_cast<uint8_t>(i % 101);
      return g;
    };
    const MetricCard& cpu = overview.Card("cpu");
    const auto shown = [&] {
      return cpu.core_bars() != nullptr && !lv_obj_has_flag(cpu.core_bars(), LV_OBJ_FLAG_HIDDEN);
    };
    result.Expect(!shown(), "no core bars before a Host reports cores");
    overview.Push(120'000, {.cores = cores(64)});
    overview.Render(120'000);
    lv_obj_update_layout(cpu.root());
    lv_area_t bars, ring, card;
    lv_obj_get_coords(cpu.core_bars(), &bars);
    lv_obj_get_coords(cpu.arc(), &ring);
    lv_obj_get_coords(cpu.root(), &card);
    // The ring is open at the bottom: its stroke ends 45 degrees below the
    // middle, 23 px down the 32 px radius, plus half of its rounded end.
    const int32_t stroke_end = (ring.y1 + ring.y2) / 2 + 23 + 2;
    result.Expect(shown() && bars.y1 > stroke_end && bars.x1 > card.x1 && bars.x2 < card.x2 &&
                      bars.y2 < card.y2,
                  "the core bars sit inside the card, clear of the dial");
    overview.Push(121'000, {.cores = proto::CoresSnapshot{proto::Availability::kUnsupported}});
    overview.Render(121'000);
    result.Expect(!shown(), "unsupported cores show no bars, never empty ones");
    lv_mem_monitor_t before, after;
    const auto cycle = [&](uint64_t ms) {
      overview.Push(ms, {.cores = cores(16)});
      overview.Render(ms);
      overview.Push(ms + 1000, {.cores = cores(64)});
      overview.Render(ms + 1000);
    };
    cycle(122'000);
    lv_mem_monitor(&before);
    for (uint64_t i = 1; i <= 50; ++i) cycle(122'000 + i * 2000);
    lv_mem_monitor(&after);
    result.Expect(after.free_size >= before.free_size, "changing core bars hold no more memory");
    overview.Render(230'000);
    result.Expect(cpu.dimmed() && shown(), "a retained CPU card keeps its core bars, emptied");
  }

  // RAM: shares and sizes up to 512 GB, live, Last, and each unavailable wording.
  {
    FitSweep sweep(overview, "ram");
    for (const uint64_t total : {8 * kGiB, 16 * kGiB, 128 * kGiB, 192 * kGiB, 512 * kGiB}) {
      for (const uint64_t used : {uint64_t{0}, total / 3, total - kGiB / 10, total}) {
        const proto::RamSnapshot g{proto::Availability::kAvailable, used, total, 0,
                                   proto::Freshness::kFresh};
        sweep.Check(200'000, {.ram = g});
        sweep.Check(200'000, {.ram = g}, 204'000);
      }
    }
    for (uint8_t availability = 1; availability <= 4; ++availability) {
      sweep.Check(210'000,
                  {.ram = proto::RamSnapshot{static_cast<proto::Availability>(availability), 0, 0,
                                             0, proto::Freshness::kFresh}});
    }
    result.Expect(sweep.variants() == 44 && sweep.fits(),
                  "every RAM dial text fits (fresh, Last and unavailable)");
    // The worst dial: 100% on 128 GB. Report how much room is left.
    sweep.Check(220'000, {.ram = proto::RamSnapshot{proto::Availability::kAvailable, 128 * kGiB,
                                                    128 * kGiB, 0, proto::Freshness::kFresh}});
    const MetricCard& full = overview.Card("ram");
    const int value_w = TextWidth(full.value_label(), lv_label_get_text(full.value_label()));
    const int ring_w = lv_obj_get_width(full.value_label());
    std::printf("RAM dial \"%s\" %d px in a %d px ring opening; note \"%s\" %d px in %d px\n",
                lv_label_get_text(full.value_label()), value_w, ring_w,
                lv_label_get_text(full.note_label()),
                TextWidth(full.note_label(), lv_label_get_text(full.note_label())),
                lv_obj_get_content_width(full.note_label()));
    result.Expect(sweep.fits() && value_w <= ring_w - 8,
                  "RAM at 100% of 128 GB sits in the dial centre with 4 px clear each side");
  }

  // Storage: capacity and I/O fresh, stale or unavailable in every
  // combination, with the widest rates.
  {
    FitSweep sweep(overview, "storage");
    const proto::Availability availabilities[] = {
        proto::Availability::kAvailable, proto::Availability::kUnsupported,
        proto::Availability::kAbsent, proto::Availability::kTemporarilyUnavailable,
        proto::Availability::kError};
    for (const auto capacity : availabilities) {
      for (const auto io : availabilities) {
        for (const uint64_t rate : {uint64_t{0}, uint64_t{999}, uint64_t{9'990'000}, UINT64_MAX}) {
          for (const uint32_t capacity_age : {0u, 100'000u}) {
            for (const uint32_t io_age : {0u, 4'000u}) {
              const bool cap_ok = capacity == proto::Availability::kAvailable;
              const bool io_ok = io == proto::Availability::kAvailable;
              const proto::StorageSnapshot g{
                  capacity, cap_ok ? 994 * kGB : 0, cap_ok ? 5 * kGB : 0, capacity_age,
                  io,       io_ok ? rate : 0,       io_ok ? rate : 0,     io_age};
              sweep.Check(300'000, {.storage = g});
            }
          }
        }
      }
    }
    // The worst dial: 100% full with 999 MB/s each way.
    sweep.Check(350'000, {.storage = proto::StorageSnapshot{
                              proto::Availability::kAvailable, 994 * kGB, 0, 0,
                              proto::Availability::kAvailable, 999'000'000, 999'000'000, 0}});
    const MetricCard& full = overview.Card("storage");
    std::printf(
        "Storage dial \"%s\" %d px in a %d px ring opening; R \"%s\" %d px, W \"%s\" %d "
        "px in %d px boxes\n",
        lv_label_get_text(full.value_label()),
        TextWidth(full.value_label(), lv_label_get_text(full.value_label())),
        lv_obj_get_width(full.value_label()), lv_label_get_text(full.rate_value(0)),
        TextWidth(full.rate_value(0), lv_label_get_text(full.rate_value(0))),
        lv_label_get_text(full.rate_value(1)),
        TextWidth(full.rate_value(1), lv_label_get_text(full.rate_value(1))),
        lv_obj_get_width(full.rate_value(0)));
    result.Expect(sweep.fits() && TextWidth(full.value_label(), "100%") <= 40,
                  "Storage at 100% with 999M read and write fits the dial");
    overview.Render(340'000);  // link lost: everything retained
    sweep.Measure();
    result.Expect(sweep.variants() > 400 && sweep.fits(),
                  "every Storage dial text fits (fresh, Last and unavailable)");
  }

  // Battery: every state and condition wire value, fresh and Last.
  {
    FitSweep sweep(overview, "battery");
    for (const uint32_t age : {0u, 200'000u}) {
      for (uint8_t state = 0; state <= 4; ++state) {
        for (uint8_t condition = 0; condition <= 3; ++condition) {
          for (const uint16_t per_mille : {uint16_t{1000}, uint16_t{870}, uint16_t{5}}) {
            proto::BatterySnapshot g;
            g.charge_availability = proto::Availability::kAvailable;
            g.charge_per_mille = per_mille;
            g.state = static_cast<proto::BatteryState>(state);
            g.charge_age_ms = age;
            g.condition_availability = proto::Availability::kAvailable;
            g.max_capacity_per_mille = per_mille;
            g.condition = static_cast<proto::BatteryCondition>(condition);
            g.condition_age_ms = age * 100;
            sweep.Check(1'000'000, {.battery = g});
          }
        }
      }
    }
    result.Expect(sweep.variants() == 120 && sweep.fits(),
                  "every Battery value and note variant fits (fresh and Last)");

    // Power mode (batteryless host): every combination of source availability,
    // watt magnitudes up to the u32 mW wire maximum, fresh and Last, fits the
    // panel; switching between Battery and Power hides old widgets and leaks
    // nothing in the LVGL pool.
    FitSweep power_sweep(overview, "battery");
    const proto::Availability avails[] = {
        proto::Availability::kAvailable, proto::Availability::kUnsupported,
        proto::Availability::kAbsent, proto::Availability::kTemporarilyUnavailable,
        proto::Availability::kError};
    const uint32_t watt_mws[] = {0u,         25'313u,    650'000u,    999'000u,
                                 1'250'000u, 9'940'000u, 12'500'000u, UINT32_MAX};
    for (const auto cpu_a : avails) {
      for (const auto gpu_a : avails) {
        for (const uint32_t age : {0u, 4'000u}) {
          const bool both_ok =
              cpu_a == proto::Availability::kAvailable && gpu_a == proto::Availability::kAvailable;
          const std::vector<uint32_t> samples =
              (cpu_a == proto::Availability::kAvailable || gpu_a == proto::Availability::kAvailable)
                  ? std::vector<uint32_t>(std::begin(watt_mws), std::end(watt_mws))
                  : std::vector<uint32_t>{0u};
          for (const uint32_t mw : samples) {
            proto::BatterySnapshot g;
            g.charge_availability = proto::Availability::kAbsent;
            g.condition_availability = proto::Availability::kAbsent;
            g.power = proto::BatteryPowerSnapshot{
                cpu_a, cpu_a == proto::Availability::kAvailable ? mw : 0u, gpu_a,
                gpu_a == proto::Availability::kAvailable ? mw : 0u, age};
            power_sweep.Check(1'100'000, {.battery = g});
            if (both_ok && age == 4'000u && mw == 9'940'000u) {
              const MetricCard& card = overview.Card("battery");
              std::printf(
                  "Power panel worst case: value \"%s\" %d px in %d px, detail \"%s\" %d px, "
                  "watts \"%s\" %d px in %d px\n",
                  lv_label_get_text(card.value_label()),
                  TextWidth(card.value_label(), lv_label_get_text(card.value_label())),
                  lv_obj_get_content_width(card.value_label()),
                  lv_label_get_text(card.note_label()),
                  TextWidth(card.note_label(), lv_label_get_text(card.note_label())),
                  lv_label_get_text(card.gpu_value()),
                  TextWidth(card.gpu_value(), lv_label_get_text(card.gpu_value())),
                  lv_obj_get_content_width(card.gpu_value()));
            }
          }
        }
      }
    }
    result.Expect(power_sweep.variants() > 100 && power_sweep.fits(),
                  "every Power panel text variant fits (fresh, Last, single-source, unavailable)");

    // Runtime switch between Battery and Power mode: widgets toggle cleanly
    // with no leftover visuals and no LVGL heap growth.
    const MetricCard& panel = overview.Card("battery");
    proto::BatterySnapshot bat;
    bat.charge_availability = proto::Availability::kAvailable;
    bat.charge_per_mille = 870;
    bat.state = proto::BatteryState::kCharging;
    bat.condition_availability = proto::Availability::kAvailable;
    bat.max_capacity_per_mille = 910;
    bat.condition = proto::BatteryCondition::kNormal;
    proto::BatterySnapshot pwr;
    pwr.charge_availability = proto::Availability::kAbsent;
    pwr.condition_availability = proto::Availability::kAbsent;
    pwr.power = proto::BatteryPowerSnapshot{proto::Availability::kAvailable, 25'313,
                                            proto::Availability::kAvailable, 34'560, 100};
    overview.Push(1'200'000, {.battery = bat});
    overview.Render(1'200'000);
    result.Expect(!lv_obj_has_flag(panel.cell(), LV_OBJ_FLAG_HIDDEN) &&
                      lv_obj_has_flag(panel.power_icon(), LV_OBJ_FLAG_HIDDEN) &&
                      lv_obj_has_flag(panel.gpu_name(), LV_OBJ_FLAG_HIDDEN) &&
                      lv_obj_has_flag(panel.gpu_value(), LV_OBJ_FLAG_HIDDEN) &&
                      !lv_obj_has_flag(panel.bar(), LV_OBJ_FLAG_HIDDEN) &&
                      !lv_obj_has_flag(panel.meter(), LV_OBJ_FLAG_HIDDEN),
                  "Battery mode shows cell, fill bar and health meter and hides power icon");
    lv_mem_monitor_t before_switch, after_switch;
    lv_mem_monitor(&before_switch);
    for (int i = 0; i < 20; ++i) {
      overview.Push(1'201'000 + i * 2000, {.battery = pwr});
      overview.Render(1'201'000 + i * 2000);
      overview.Push(1'202'000 + i * 2000, {.battery = bat});
      overview.Render(1'202'000 + i * 2000);
    }
    lv_mem_monitor(&after_switch);
    result.Expect(after_switch.free_size + 256 >= before_switch.free_size,
                  "repeated Battery <-> Power mode switches do not leak LVGL memory");
    overview.Push(1'250'000, {.battery = pwr});
    overview.Render(1'250'000);
    result.Expect(lv_obj_has_flag(panel.cell(), LV_OBJ_FLAG_HIDDEN) &&
                      lv_obj_has_flag(panel.bar(), LV_OBJ_FLAG_HIDDEN) &&
                      lv_obj_has_flag(panel.bolt(), LV_OBJ_FLAG_HIDDEN) &&
                      lv_obj_has_flag(panel.meter(), LV_OBJ_FLAG_HIDDEN) &&
                      !lv_obj_has_flag(panel.gpu_value(), LV_OBJ_FLAG_HIDDEN) &&
                      !lv_obj_has_flag(panel.power_icon(), LV_OBJ_FLAG_HIDDEN) &&
                      Has(panel.value_label(), "60W") && Has(panel.note_label(), "CPU + GPU") &&
                      Has(panel.meter_caption(), "CPU") && Has(panel.meter_value(), "25W") &&
                      Has(panel.gpu_name(), "GPU") && Has(panel.gpu_value(), "35W"),
                  "Power mode shows power icon, watts and breakdown with no battery widgets");
  }

  // Network: each route kind (tunnel or not), coverage and channel up to the
  // wire maximum of 255, fresh and stale halves, the widest rates, and each
  // unavailable wording.
  {
    FitSweep sweep(overview, "network");
    const proto::RouteKind kinds[] = {proto::RouteKind::kUnknown, proto::RouteKind::kWifi,
                                      proto::RouteKind::kEthernet, proto::RouteKind::kOther,
                                      proto::RouteKind::kNone};
    const proto::WifiCoverage coverages[] = {proto::WifiCoverage::kUnknown,
                                             proto::WifiCoverage::kObservable,
                                             proto::WifiCoverage::kOutsideSupported};
    using Links = std::optional<std::vector<proto::RouteKind>>;
    const Links link_sets[] = {
        std::nullopt, std::vector<proto::RouteKind>{proto::RouteKind::kWifi},
        std::vector<proto::RouteKind>{proto::RouteKind::kWifi, proto::RouteKind::kEthernet},
        std::vector<proto::RouteKind>{proto::RouteKind::kWifi, proto::RouteKind::kEthernet,
                                      proto::RouteKind::kOther, proto::RouteKind::kOther,
                                      proto::RouteKind::kEthernet}};
    for (const Links& links : link_sets)
      for (const proto::RouteKind kind : kinds) {
        for (const bool tunnel : {false, true}) {
          if (tunnel && (kind == proto::RouteKind::kUnknown || kind == proto::RouteKind::kNone))
            continue;  // the codec refuses a tunnel with no route under it
          for (const proto::WifiCoverage coverage : coverages) {
            for (const uint8_t channel : {0, 6, 14, 149, 255}) {
              if (coverage == proto::WifiCoverage::kUnknown && channel != 0) continue;
              for (const uint64_t rate : {uint64_t{0}, uint64_t{999}, uint64_t{1'234'567},
                                          uint64_t{999'400'000'000ULL}, UINT64_MAX}) {
                for (const uint32_t context_age : {0u, 20'000u}) {
                  for (const uint32_t traffic_age : {0u, 4'000u}) {
                    proto::NetworkSnapshot g;
                    g.traffic_availability = kind == proto::RouteKind::kNone
                                                 ? proto::Availability::kAbsent
                                                 : proto::Availability::kAvailable;
                    g.route_kind = kind;
                    g.via_tunnel = tunnel;
                    g.rx_bytes_per_s =
                        g.traffic_availability == proto::Availability::kAvailable ? rate : 0;
                    g.tx_bytes_per_s = g.rx_bytes_per_s;
                    g.traffic_age_ms = traffic_age;
                    g.context_age_ms = context_age;
                    g.coverage = coverage;
                    g.channel = channel;
                    g.links = links;
                    sweep.Check(3'000'000, {.network = g});
                  }
                }
              }
            }
          }
        }
      }
    for (uint8_t availability = 1; availability <= 4; ++availability) {
      proto::NetworkSnapshot g;
      g.traffic_availability = static_cast<proto::Availability>(availability);
      g.route_kind = proto::RouteKind::kWifi;
      sweep.Check(3'000'000, {.network = g});
    }
    // Offline retained after the Host link is lost: "Last Offline", dimmed.
    proto::NetworkSnapshot offline;
    offline.traffic_availability = proto::Availability::kAbsent;
    offline.route_kind = proto::RouteKind::kNone;
    sweep.Check(3'000'000, {.network = offline}, 3'040'000);
    result.Expect(Has(overview.Card("network").note_label(), "Last Offline") &&
                      overview.Card("network").dimmed(),
                  "offline after link loss reads Last Offline, dimmed");
    result.Expect(sweep.variants() > 500 && sweep.fits(),
                  "every Network value and note variant fits (fresh and Last)");
  }

  // The Agents bar: every combination of the five agents' wire states, fresh
  // and Last, plus each unavailable wording, fits the bar; and each state has
  // its own look, whose animation stops when the reading is retained.
  {
    const firmware::ui::system::AgentsBar& bar = ui.agents_bar();
    int variants = 0;
    bool fits = true;
    const auto measure = [&] {
      ++variants;
      std::string why;
      if (!ChildrenInside(bar.root(), &why)) {
        std::string shown = lv_label_get_text(bar.message_label());
        for (size_t slot = 0; slot < proto::kAgentSlots; ++slot) {
          if (bar.lit(slot)) shown += " [slot " + std::to_string(slot) + "]";
        }
        std::printf("agents bar does not fit: %s (%s)\n", why.c_str(), shown.c_str());
        fits = false;
      }
    };
    for (const uint32_t age : {0u, 20'000u}) {
      // 4^5 combinations: one base-4 digit per wire slot.
      for (unsigned combination = 0; combination < 1024; ++combination) {
        proto::AgentsSnapshot g;
        g.availability = proto::Availability::kAvailable;
        g.source_age_ms = age;
        for (size_t slot = 0; slot < proto::kAgentSlots; ++slot) {
          g.state[slot] = static_cast<proto::AgentState>((combination >> (2 * slot)) & 3);
        }
        overview.Push(2'000'000, {.agents = g});
        overview.Render(2'000'000);
        measure();
      }
    }
    for (uint8_t availability = 1; availability <= 4; ++availability) {
      proto::AgentsSnapshot g;
      g.availability = static_cast<proto::Availability>(availability);
      overview.Push(2'000'000, {.agents = g});
      overview.Render(2'000'000);
      measure();
      bool any_visible = false;
      for (size_t slot = 0; slot < proto::kAgentSlots; ++slot) {
        any_visible = any_visible || bar.mascot_visible(slot);
      }
      result.Expect(Has(bar.message_label(), "--") && !any_visible,
                    "an unavailable process listing is -- with its cause and no mascots, never "
                    "silhouettes that read as nothing running");
    }
    result.Expect(variants == 2052 && fits, "every Agents bar variant fits (fresh and Last)");

    proto::AgentsSnapshot mixed;
    mixed.availability = proto::Availability::kAvailable;
    mixed.state = {proto::AgentState::kBusy, proto::AgentState::kRunning, proto::AgentState::kIdle,
                   proto::AgentState::kBusy, proto::AgentState::kRunning};
    overview.Push(2'100'000, {.agents = mixed});
    overview.Render(2'100'000);
    result.Expect(bar.lit(0) && bar.animating(0), "a busy agent's mascot is lit and animated");
    result.Expect(bar.lit(1) && !bar.animating(1),
                  "an agent of unknown activity is lit and still, never shown busy");
    result.Expect(bar.lit(2) && !bar.animating(2), "an idle agent is lit and still");
    result.Expect(bar.lit(3) && bar.animating(3), "a busy Gemini sparkle is lit and twinkling");
    result.Expect(bar.lit(4) && !bar.animating(4),
                  "an OpenCode of unknown activity is lit and still");
    {
      // Left to right: Codex, Claude, Gemini (wire slot 3), Grok (2), OpenCode (4).
      lv_obj_update_layout(bar.root());
      const auto centre = [&](size_t slot) {
        return lv_obj_get_x(bar.mascot(slot)) + lv_obj_get_width(bar.mascot(slot)) / 2;
      };
      result.Expect(centre(0) < centre(1) && centre(1) < centre(3) && centre(3) < centre(2) &&
                        centre(2) < centre(4),
                    "the mascots sit left to right Codex, Claude, Gemini, Grok, OpenCode");
    }
    overview.Render(2'104'000);  // 4 s without a frame: link stale
    result.Expect(bar.dimmed() && Has(bar.message_label(), "Last") && bar.lit(0) && bar.lit(1) &&
                      bar.lit(3) && !bar.animating(0) && !bar.animating(3),
                  "a retained reading keeps its mascots lit, labelled Last, every one still");
    proto::AgentsSnapshot none;
    none.availability = proto::Availability::kAvailable;
    overview.Push(2'110'000, {.agents = none});
    overview.Render(2'110'000);
    result.Expect(lv_obj_has_flag(bar.message_label(), LV_OBJ_FLAG_HIDDEN) &&
                      bar.mascot_visible(0) && bar.mascot_visible(1) && bar.mascot_visible(2) &&
                      bar.mascot_visible(3) && bar.mascot_visible(4) && !bar.lit(0) &&
                      !bar.lit(1) && !bar.lit(2) && !bar.lit(3) && !bar.lit(4) && !bar.dimmed(),
                  "with nothing running every mascot is a dim silhouette, with no words");
    overview.Render(2'110'000, {}, "Incompatible protocol: Host data rejected");
    std::string why;
    result.Expect(!lv_obj_has_flag(bar.notice_label(), LV_OBJ_FLAG_HIDDEN) &&
                      lv_obj_has_flag(bar.message_label(), LV_OBJ_FLAG_HIDDEN) &&
                      !bar.mascot_visible(0) && ChildrenInside(bar.root(), &why),
                  "a link fault takes the Agents bar's place and fits it");
  }
  return result.Finish("simulator system-screen");
}

}  // namespace simulator::scenarios
