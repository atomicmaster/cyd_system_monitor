// SPDX-License-Identifier: GPL-3.0-only
#include <algorithm>
#include <array>
#include <cctype>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <memory>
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
#include "firmware/domain/link_view.hpp"
#include "firmware/domain/radio_view.hpp"
#include "firmware/ui/ble_screen.hpp"
#include "firmware/ui/system/link/link_screen.hpp"
#include "firmware/ui/wifi_screen.hpp"
#include "scenarios.hpp"

namespace simulator::scenarios {
namespace {

namespace domain = firmware::domain;
namespace proto = cyd::protocol;
namespace ui = firmware::ui;

constexpr uint32_t kPoolLimitBytes = 8192;

// Synthetic pointer input device for testing resistive press/drag/release
// gestures through LVGL's own indev pipeline.
struct SimPointer {
  lv_point_t pos{0, 0};
  bool pressed = false;
  lv_indev_t* indev = nullptr;

  static void ReadCb(lv_indev_t* drv, lv_indev_data_t* data) {
    auto* self = static_cast<SimPointer*>(lv_indev_get_user_data(drv));
    data->point = self->pos;
    data->state = self->pressed ? LV_INDEV_STATE_PRESSED : LV_INDEV_STATE_RELEASED;
  }

  void Init() {
    indev = lv_indev_create();
    lv_indev_set_type(indev, LV_INDEV_TYPE_POINTER);
    lv_indev_set_read_cb(indev, ReadCb);
    lv_indev_set_user_data(indev, this);
  }

  void Step(int32_t x, int32_t y, bool down, uint32_t ms = 35) {
    pos = {x, y};
    pressed = down;
    lv_tick_inc(ms);
    lv_timer_handler();
  }

  void Settle(int steps = 10, uint32_t ms = 30) {
    for (int i = 0; i < steps; ++i) {
      lv_tick_inc(ms);
      lv_timer_handler();
    }
  }

  ~SimPointer() {
    if (indev != nullptr) lv_indev_delete(indev);
  }
};

void Pump(int ticks = 4, uint32_t ms = 25) {
  for (int i = 0; i < ticks; ++i) {
    lv_tick_inc(ms);
    lv_timer_handler();
  }
}

void Click(lv_obj_t* object) {
  lv_obj_send_event(object, LV_EVENT_CLICKED, nullptr);
  Pump();
}

uint32_t LvglUsedBytes() {
  lv_mem_monitor_t mem;
  lv_mem_monitor(&mem);
  return static_cast<uint32_t>(mem.total_size - mem.free_size);
}

uint32_t LvglMaxUsedBytes() {
  lv_mem_monitor_t mem;
  lv_mem_monitor(&mem);
  return static_cast<uint32_t>(mem.max_used);
}

std::string CollectText(lv_obj_t* object) {
  if (object == nullptr || lv_obj_has_flag(object, LV_OBJ_FLAG_HIDDEN)) return {};
  std::string out;
  if (lv_obj_check_type(object, &lv_label_class)) {
    out += lv_label_get_text(object);
    out += '\n';
  }
  for (uint32_t i = 0; i < lv_obj_get_child_count(object); ++i) {
    out += CollectText(lv_obj_get_child(object, static_cast<int32_t>(i)));
  }
  return out;
}

bool ContainsText(lv_obj_t* object, const char* needle) {
  return CollectText(object).find(needle) != std::string::npos;
}

template <typename Screen>
std::string CollectRowsText(const Screen& screen) {
  std::string out;
  for (size_t i = 0; i < ui::RadioList::kPoolSlots; ++i) {
    if (const auto* view = screen.slot_view(i)) {
      out += view->badge;
      out += ' ';
      out += view->primary;
      out += ' ';
      out += view->rssi;
      out += ' ';
      out += view->meta;
      out += ' ';
      out += view->age;
      out += '\n';
    }
  }
  return out;
}

template <typename Screen>
bool RowsContain(const Screen& screen, const char* needle) {
  return CollectRowsText(screen).find(needle) != std::string::npos;
}

// The Settings button is labelled and lands under a finger at its centre.
bool SettingsButtonUsable(lv_obj_t* button) {
  lv_area_t box;
  lv_obj_get_coords(button, &box);
  lv_point_t centre{(box.x1 + box.x2) / 2, (box.y1 + box.y2) / 2};
  return lv_area_get_height(&box) >= 28 && box.x1 >= 0 && box.x2 < 320 && box.y2 < 240 &&
         lv_indev_search_obj(lv_screen_active(), &centre) == button &&
         std::strcmp(lv_label_get_text(lv_obj_get_child(button, 0)), "Turn on in Settings") == 0;
}

template <typename Screen>
bool SlotContains(const Screen& screen, size_t slot, const char* needle) {
  const auto* view = screen.slot_view(slot);
  if (view == nullptr) return false;
  const std::string combined = std::string(view->badge) + " " + view->primary + " " + view->rssi +
                               " " + view->meta + " " + view->age;
  return combined.find(needle) != std::string::npos;
}

std::string ToLower(std::string text) {
  for (char& ch : text) ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
  return text;
}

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
      // Inside a scrollable viewport/detail container, vertical scroll may
      // place labels outside the visible clip vertically; check horizontal fit
      // and non-scrollable containment strictly.
      const bool parent_scrolls = lv_obj_has_flag(parent, LV_OBJ_FLAG_SCROLLABLE);
      const bool bad_x =
          area.x1 < 0 || area.x2 > 319 || area.x1 < parent_box.x1 || area.x2 > parent_box.x2;
      const bool bad_y = !parent_scrolls && (area.y1 < 0 || area.y2 > 239 ||
                                             area.y1 < parent_box.y1 || area.y2 > parent_box.y2);
      if (bad_x || bad_y) {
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

domain::MacAddress MakeMac(uint8_t prefix, uint16_t index) {
  return {prefix,
          0x11,
          0x22,
          0x33,
          static_cast<uint8_t>((index >> 8) & 0xff),
          static_cast<uint8_t>(index & 0xff)};
}

std::vector<domain::WifiRow> MakeWifiTable(size_t bss_count, size_t tx_count) {
  std::vector<domain::WifiRow> rows;
  rows.reserve(bss_count + tx_count);
  for (size_t i = 0; i < bss_count; ++i) {
    domain::WifiRow row;
    row.key = {domain::WifiRowKind::kBss, MakeMac(0xaa, static_cast<uint16_t>(i))};
    row.channel = static_cast<uint8_t>((i % 11) + 1);
    row.rssi_valid = true;
    row.rssi_dbm = static_cast<int8_t>(-40 - static_cast<int>(i % 50));
    row.age_s = static_cast<uint16_t>(i * 2);
    row.frames = static_cast<uint32_t>(100 + i);
    if (i == 1) {
      row.label_state = domain::LabelState::kHidden;
    } else if (i == 2) {
      row.label_state = domain::LabelState::kAbsent;
    } else {
      row.label_state = domain::LabelState::kPresent;
      char name[32];
      std::snprintf(name, sizeof name, "OfficeNet-%03u", static_cast<unsigned>(i));
      const size_t len = std::strlen(name);
      row.label_size = static_cast<uint8_t>(len);
      std::memcpy(row.label.data(), name, len);
    }
    rows.push_back(row);
  }
  for (size_t i = 0; i < tx_count; ++i) {
    domain::WifiRow row;
    row.key = {domain::WifiRowKind::kTransmitter, MakeMac(0xbb, static_cast<uint16_t>(i))};
    row.channel = static_cast<uint8_t>((i % 11) + 1);
    row.rssi_valid = (i % 7 != 0);
    row.rssi_dbm = static_cast<int8_t>(-55 - static_cast<int>(i % 40));
    row.label_state = domain::LabelState::kAbsent;
    row.has_bssid = (i % 2 == 0);
    if (row.has_bssid)
      row.bssid = MakeMac(0xaa, static_cast<uint16_t>(i % std::max<size_t>(1, bss_count)));
    row.age_s = static_cast<uint16_t>(5 + i);
    row.frames = static_cast<uint32_t>(20 + i);
    rows.push_back(row);
  }
  return rows;
}

domain::WifiSnapshot BuildWifiSnapshot(const std::vector<domain::WifiRow>& table,
                                       const domain::WifiQuery& query,
                                       domain::RadioState state = domain::RadioState::kObserving,
                                       bool rates_valid = true, bool lower_bound = false,
                                       uint32_t airtime_unknown = 0) {
  domain::WifiSnapshot snap;
  snap.summary.state = state;
  snap.summary.rates_valid = rates_valid;
  snap.summary.lower_bound = lower_bound;
  snap.summary.dropped = lower_bound ? 7 : 0;
  snap.summary.malformed = 1;
  snap.summary.evicted = 3;
  snap.channel = 6;
  uint16_t bss = 0, tx = 0;
  for (const auto& r : table) {
    if (r.key.kind == domain::WifiRowKind::kBss) {
      ++bss;
    } else {
      ++tx;
    }
  }
  snap.bss_count = bss;
  snap.transmitter_count = tx;
  snap.management_x10 = 124;
  snap.control_x10 = 31;
  snap.data_x10 = 450;
  snap.airtime_permille = 142;
  snap.airtime_unknown = airtime_unknown;
  snap.total_rows = static_cast<uint16_t>(table.size());
  const uint16_t max_first =
      snap.total_rows > domain::kRadioPageRows ? snap.total_rows - domain::kRadioPageRows : 0;
  snap.first_row = std::min(query.first_row, max_first);
  const size_t count = std::min<size_t>(
      domain::kRadioPageRows, table.size() - std::min<size_t>(snap.first_row, table.size()));
  snap.row_count = static_cast<uint8_t>(count);
  for (size_t i = 0; i < count; ++i) {
    snap.rows[i] = table[snap.first_row + i];
  }
  if (query.selected.has_value()) {
    for (const auto& r : table) {
      if (r.key == *query.selected) {
        snap.selected = r;
        break;
      }
    }
  }
  return snap;
}

std::vector<domain::BleDetail> MakeBleTable(size_t count) {
  std::vector<domain::BleDetail> table;
  table.reserve(count);
  constexpr domain::BleAddressKind kKinds[] = {
      domain::BleAddressKind::kPublic,        domain::BleAddressKind::kResolvable,
      domain::BleAddressKind::kNonResolvable, domain::BleAddressKind::kStatic,
      domain::BleAddressKind::kReserved,
  };
  constexpr domain::BleFormat kFormats[] = {
      domain::BleFormat::kIBeacon,      domain::BleFormat::kFindMyPattern,
      domain::BleFormat::kEddystoneUid, domain::BleFormat::kEddystoneUrl,
      domain::BleFormat::kEddystoneTlm, domain::BleFormat::kEddystoneIncomplete,
      domain::BleFormat::kNone,
  };
  for (size_t i = 0; i < count; ++i) {
    domain::BleDetail d;
    d.row.key = {kKinds[i % std::size(kKinds)], MakeMac(0xc0, static_cast<uint16_t>(i))};
    d.row.rssi_valid = (i != count - 1);  // last row has unavailable RSSI
    d.row.rssi_dbm = static_cast<int8_t>(-45 - static_cast<int>(i % 45));
    d.row.advertising_type = static_cast<uint8_t>(i % 4);
    d.row.format = kFormats[i % std::size(kFormats)];
    d.row.has_company = (i % 2 == 0);
    d.row.company_id = (d.row.format == domain::BleFormat::kIBeacon ||
                        d.row.format == domain::BleFormat::kFindMyPattern)
                           ? 0x004c
                           : 0x0075;
    d.row.age_s = static_cast<uint16_t>(i * 2);
    d.row.reports = static_cast<uint32_t>(10 + i);
    d.has_flags = true;
    d.flags = 0x06;
    if (i == 0) {
      d.uuid_count = 4;
      d.uuids_incomplete = true;
      d.uuids[0] = {2, {0xfe, 0xaa}};
      d.uuids[1] = {2, {0x18, 0x0f}};
      d.uuids[2] = {4, {0x12, 0x34, 0x56, 0x78}};
      d.uuids[3] = {16,
                    {0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
                     0x0e, 0x0f, 0x10}};
      d.beacon_uuid = {0xe2, 0xc5, 0x6d, 0xb5, 0xdf, 0xfb, 0x48, 0xd2,
                       0xb0, 0x60, 0xd0, 0xf5, 0xa7, 0x10, 0x96, 0xe0};
      d.beacon_major = 101;
      d.beacon_minor = 202;
      d.beacon_power_dbm = -59;
    }
    table.push_back(d);
  }
  return table;
}

domain::BleSnapshot BuildBleSnapshot(const std::vector<domain::BleDetail>& table,
                                     const domain::BleQuery& query,
                                     domain::RadioState state = domain::RadioState::kObserving,
                                     bool rates_valid = true, bool lower_bound = false) {
  domain::BleSnapshot snap;
  snap.summary.state = state;
  snap.summary.rates_valid = rates_valid;
  snap.summary.lower_bound = lower_bound;
  snap.summary.dropped = lower_bound ? 9 : 0;
  snap.summary.malformed = 2;
  snap.summary.evicted = 5;
  snap.transmitter_count = static_cast<uint16_t>(table.size());
  snap.advertisements_x10 = 248;
  snap.total_rows = static_cast<uint16_t>(table.size());
  const uint16_t max_first =
      snap.total_rows > domain::kRadioPageRows ? snap.total_rows - domain::kRadioPageRows : 0;
  snap.first_row = std::min(query.first_row, max_first);
  const size_t count = std::min<size_t>(
      domain::kRadioPageRows, table.size() - std::min<size_t>(snap.first_row, table.size()));
  snap.row_count = static_cast<uint8_t>(count);
  for (size_t i = 0; i < count; ++i) {
    snap.rows[i] = table[snap.first_row + i].row;
  }
  if (query.selected.has_value()) {
    for (const auto& d : table) {
      if (d.row.key == *query.selected) {
        snap.selected = d;
        break;
      }
    }
  }
  return snap;
}

// Builds a live Overview (LinkScreen) with every card and active Agents bar so
// pool usage and status-bar coexistence match the real board.
struct LiveOverview {
  ScriptedClock clock;
  domain::HostFeed feed;
  ui::system::LinkScreen ui;

  explicit LiveOverview(lv_obj_t* screen)
      : feed(clock, 1), ui(screen, {}, [](const domain::DisplaySettings&) {}, {}) {
    constexpr uint64_t kGB = 1000ULL * 1000 * 1000;
    constexpr uint64_t kGiB = 1ULL << 30;
    std::array<uint8_t, proto::kSessionIdBytes> session{};
    for (uint8_t i = 0; i < session.size(); ++i) session[i] = i;
    feed.StartSession(session);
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
    groups.battery = battery;
    groups.agents = proto::AgentsSnapshot{
        proto::Availability::kAvailable,
        0,
        {proto::AgentState::kRunning, proto::AgentState::kIdle, proto::AgentState::kNotRunning,
         proto::AgentState::kRunning, proto::AgentState::kNotRunning}};
    proto::NetworkSnapshot network;
    network.traffic_availability = proto::Availability::kAvailable;
    network.route_kind = proto::RouteKind::kWifi;
    network.rx_bytes_per_s = 1'200'000;
    network.tx_bytes_per_s = 340'000;
    network.context_availability = proto::AssociationContext::kAvailable;
    network.coverage = proto::WifiCoverage::kObservable;
    network.channel = 6;
    groups.network = network;
    proto::CoresSnapshot cores;
    cores.availability = proto::Availability::kAvailable;
    cores.count = 16;
    for (uint8_t i = 0; i < cores.count; ++i) cores.load[i] = static_cast<uint8_t>(i * 6);
    groups.cores = cores;

    clock.Set(2000);
    feed.Push(SnapshotFrame(1, groups));
    feed.Tick();
    std::vector<domain::MetricCardView> cards;
    for (const auto& card : domain::Cards()) cards.push_back(card.make(feed.state(), 2000));
    auto status = domain::MakeCpuView(feed.state(), 2000);
    status.clock = "10:42 PM";
    domain::CoverageView cov;
    cov.wifi.state = domain::RadioState::kObserving;
    cov.wifi.last_channel = 6;
    cov.ble.state = domain::RadioState::kObserving;
    cov.current = domain::Radio::kWifi;
    ui.Update(status, cards, {}, domain::MakeAgentsBar(feed.state(), 2000),
              domain::MakeCoverageStatus(cov));
    Pump(10, 50);
  }
};

lv_point_t CenterOf(lv_obj_t* obj) {
  lv_area_t box;
  lv_obj_get_coords(obj, &box);
  return {(box.x1 + box.x2) / 2, (box.y1 + box.y2) / 2};
}

}  // namespace

int RunRadioScreens() {
  ScenarioResult result;
  lv_obj_t* screen = InitLvglHeadless();
  SimPointer pointer;
  pointer.Init();

  // Keep the full Overview alive beneath both radio screens to test pool
  // headroom and persistent status-bar coexistence.
  LiveOverview overview(screen);
  RenderOnce();
  const uint32_t overview_used = LvglUsedBytes();
  std::printf("overview baseline: %u bytes used (peak %u)\n", overview_used, LvglMaxUsedBytes());

  uint32_t wifi_list_used = 0, wifi_detail_used = 0, wifi_peak_used = 0;
  uint32_t ble_list_used = 0, ble_detail_used = 0, ble_peak_used = 0;

  // =========================================================================
  // WiFi screen checks (TB10)
  // =========================================================================
  {
    auto table = MakeWifiTable(64, 64);  // 128 rows total: 64 BSS then 64 TX
    int back_calls = 0;
    int query_calls = 0;
    std::unique_ptr<ui::WifiScreen> wifi;
    wifi = std::make_unique<ui::WifiScreen>(
        screen, ui::WifiScreen::Actions{
                    .back = [&]() { ++back_calls; },
                    .query_changed =
                        [&]() {
                          ++query_calls;
                          if (wifi) wifi->Update(BuildWifiSnapshot(table, wifi->query()));
                        },
                });

    // 1. Every radio state: never reads as zero or empty quiet.
    const auto check_state = [&](domain::RadioState st, const char* expected_word,
                                 bool expect_rows_hidden) {
      const std::vector<domain::WifiRow> empty_table;
      wifi->Update(BuildWifiSnapshot(empty_table, wifi->query(), st, false, false, 0));
      RenderOnce();
      const std::string text = CollectText(wifi->root());
      result.Expect(text.find(expected_word) != std::string::npos, expected_word);
      result.Expect(text.find("0.0") == std::string::npos,
                    "non-observing WiFi state never shows 0.0 rate");
      result.Expect(AllLabelsInside(wifi->root()), "WiFi state labels fit inside bounds");
      if (expect_rows_hidden) {
        wifi->Update(BuildWifiSnapshot(table, wifi->query(), st, true, false, 0));
        RenderOnce();
        bool any_visible = false;
        for (size_t i = 0; i < ui::RadioList::kPoolSlots; ++i) {
          if (!lv_obj_has_flag(wifi->row_slot(i), LV_OBJ_FLAG_HIDDEN)) any_visible = true;
        }
        result.Expect(!any_visible, "disabled/fault WiFi hides list rows");
      }
    };
    check_state(domain::RadioState::kOperatorDisabled, "Radio disabled", true);
    result.Expect(
        wifi->settings_button() != nullptr && SettingsButtonUsable(wifi->settings_button()),
        "a disabled WiFi radio offers Settings");
    check_state(domain::RadioState::kFault, "Radio fault", true);
    result.Expect(wifi->settings_button() == nullptr, "only a disabled radio offers Settings");
    check_state(domain::RadioState::kNoData, "no-data", false);
    check_state(domain::RadioState::kGap, "gap", false);

    // 2. Observing with rates_valid=false, lower_bound=true, airtime_unknown>0, empty list.
    {
      const std::vector<domain::WifiRow> empty_table;
      wifi->Update(BuildWifiSnapshot(empty_table, wifi->query(), domain::RadioState::kObserving,
                                     false, true, 4));
      RenderOnce();
      const std::string text = CollectText(wifi->root());
      result.Expect(text.find("--") != std::string::npos,
                    "WiFi rates_valid=false shows -- instead of zero");
      result.Expect(text.find("at least") != std::string::npos,
                    "WiFi lower_bound marks counts as at least");
      result.Expect(
          text.find("Est.") != std::string::npos && text.find("4 unk") != std::string::npos,
          "WiFi airtime is labelled estimated with unknown count");
      result.Expect(AllLabelsInside(wifi->root()), "WiFi empty observing labels fit inside bounds");
    }

    // 3. Full 128-row live list, layout geometry, status bar usability, touch targets.
    wifi->Update(
        BuildWifiSnapshot(table, wifi->query(), domain::RadioState::kObserving, true, false, 3));
    RenderOnce();
    wifi_list_used = LvglUsedBytes() - overview_used;
    wifi_peak_used = std::max(wifi_peak_used, wifi_list_used);

    lv_area_t root_box;
    lv_obj_get_coords(wifi->root(), &root_box);
    result.Expect(root_box.y1 == 28 && root_box.y2 == 239 && root_box.x1 == 0 && root_box.x2 == 319,
                  "WiFi screen sits below the persistent status bar");
    result.Expect(ContainsText(wifi->root(), "WiFi 2.4 GHz") && RowsContain(*wifi, "BSS") &&
                      RowsContain(*wifi, "Hidden network") &&
                      RowsContain(*wifi, "aa:11:22:33:00:02") &&
                      ContainsText(wifi->root(), "1-4 / 128"),
                  "WiFi list shows title, BSS badge, Hidden network, absent-SSID address, range");
    result.Expect(AllLabelsInside(wifi->root()), "WiFi 128-row list labels fit inside bounds");

    // Touch targets >= 36 px effective height: probe actual hit-testing across
    // the Back button's extended click area (28 px button + 4 px top/bottom).
    lv_area_t back_box;
    lv_obj_get_coords(wifi->back_button(), &back_box);
    const int32_t back_cx = (back_box.x1 + back_box.x2) / 2;
    lv_point_t back_top_ext{back_cx, back_box.y1 - 4};
    lv_point_t back_bot_ext{back_cx, back_box.y2 + 4};
    result.Expect(
        (back_bot_ext.y - back_top_ext.y + 1) >= 36 &&
            lv_indev_search_obj(lv_screen_active(), &back_top_ext) == wifi->back_button() &&
            lv_indev_search_obj(lv_screen_active(), &back_bot_ext) == wifi->back_button(),
        "WiFi Back button effective touch height >= 36 px");
    result.Expect(lv_obj_get_height(wifi->row_slot(0)) >= 36, "WiFi row height >= 36 px");
    // Only 5 row widgets exist (spacer + empty_label + 5 slots = 7 children).
    result.Expect(lv_obj_get_child_count(wifi->viewport()) == 7,
                  "WiFi list reuses exactly 5 row widgets for 128 rows");

    // Status bar targets remain reachable while WiFi screen is open.
    for (lv_obj_t* bar_target :
         {overview.ui.system().connection_label(), overview.ui.system().wifi_group(),
          overview.ui.system().ble_group(), overview.ui.system().clock_label(),
          overview.ui.system().gear()}) {
      lv_point_t pt = CenterOf(bar_target);
      lv_obj_t* hit = lv_indev_search_obj(lv_screen_active(), &pt);
      result.Expect(hit == bar_target, "status bar target remains usable with WiFi screen open");
    }

    // 4. Unchanged Update redraws 0 pixels in List mode.
    const auto unchanged_snap =
        BuildWifiSnapshot(table, wifi->query(), domain::RadioState::kObserving, true, false, 3);
    wifi->Update(unchanged_snap);
    RenderOnce();
    TakeFlushedPixels();
    wifi->Update(unchanged_snap);
    RenderOnce();
    const uint64_t wifi_list_px = TakeFlushedPixels();
    result.Expect(wifi_list_px == 0, "unchanged WiFi list Update flushes 0 pixels");

    // 5. Scroll all 128 rows from end to end (verifying BSS rows -> TX rows -> back to 0).
    bool saw_tx_badge = false;
    bool saw_last_row = false;
    for (int32_t row = 0; row <= 124; row += 4) {
      lv_obj_scroll_to_y(wifi->viewport(), row * ui::RadioList::kRowHeight, LV_ANIM_OFF);
      Pump(2, 20);
      wifi_peak_used = std::max(wifi_peak_used, LvglUsedBytes() - overview_used);
      if (row == 64 && RowsContain(*wifi, "TX")) saw_tx_badge = true;
      if (row == 124 && RowsContain(*wifi, "bb:11:22:33:00:3f")) saw_last_row = true;
    }
    result.Expect(saw_tx_badge, "scrolling into transmitter group shows TX badge");
    result.Expect(saw_last_row, "scrolling to end of 128 WiFi rows shows row 127");
    result.Expect(lv_obj_get_child_count(wifi->viewport()) == 7,
                  "WiFi row widget count stays at 5 after scrolling 128 rows");

    // Scroll back to row 0 and verify resistive drag gesture scrolls without opening detail.
    lv_obj_scroll_to_y(wifi->viewport(), 0, LV_ANIM_OFF);
    Pump(2, 20);
    result.Expect(RowsContain(*wifi, "OfficeNet-000"), "scrolling back to top restores row 0");
    pointer.Step(160, 210, true);
    pointer.Step(160, 175, true);
    pointer.Step(160, 140, true);
    pointer.Step(160, 110, true);
    pointer.Step(160, 110, false);
    // Let LVGL's scroll momentum finish completely before the next check.
    pointer.Settle(45, 30);
    result.Expect(!wifi->in_detail() && lv_obj_get_scroll_y(wifi->viewport()) > 0,
                  "resistive drag scrolls WiFi list without triggering a tap");

    // 6. Scroll to row 20, select row while order changes under finger!
    lv_obj_scroll_to_y(wifi->viewport(), 20 * ui::RadioList::kRowHeight, LV_ANIM_OFF);
    RenderOnce();
    Pump(2, 20);
    lv_obj_update_layout(wifi->root());
    const int32_t saved_y_before_detail = lv_obj_get_scroll_y(wifi->viewport());
    // Row 21 is in slot 21 % 5 = 1 ("OfficeNet-021", key aa:11:22:33:00:15).
    const domain::WifiKey target_key = table[21].key;
    lv_point_t row21_center = CenterOf(wifi->row_slot(1));
    // Finger presses down on row 21.
    pointer.Step(row21_center.x, row21_center.y, true);
    // While finger is held down, the table completely reverses order and Update runs!
    auto reversed = table;
    std::reverse(reversed.begin(), reversed.end());
    wifi->Update(BuildWifiSnapshot(reversed, wifi->query()));
    RenderOnce();
    result.Expect(SlotContains(*wifi, 1, "OfficeNet-021"),
                  "row does not jump under a held finger when order changes");
    // Short imprecise jitter (3 px) before releasing -> still counts as a tap!
    pointer.Step(row21_center.x + 2, row21_center.y - 2, true);
    pointer.Step(row21_center.x + 2, row21_center.y - 2, false);
    pointer.Settle(6, 25);
    // Feed snapshot from the reordered table for the new query.
    wifi->Update(BuildWifiSnapshot(reversed, wifi->query()));
    RenderOnce();
    result.Expect(wifi->in_detail() && wifi->query().selected.has_value() &&
                      *wifi->query().selected == target_key &&
                      ContainsText(wifi->detail_body(), "OfficeNet-021") &&
                      ContainsText(wifi->detail_body(), "aa:11:22:33:00:15") &&
                      ContainsText(wifi->detail_body(), "Related Alerts: None yet"),
                  "tap opens the row that was showing when touched even after reorder");

    // Unchanged Update redraws 0 pixels in Detail mode.
    const auto detail_snap = BuildWifiSnapshot(reversed, wifi->query());
    wifi->Update(detail_snap);
    RenderOnce();
    TakeFlushedPixels();
    wifi->Update(detail_snap);
    RenderOnce();
    result.Expect(TakeFlushedPixels() == 0, "unchanged WiFi detail Update flushes 0 pixels");

    // 7. Expired selection while in Detail, then Back returns to the same scroll place.
    auto expired_snap = detail_snap;
    expired_snap.selected.reset();
    wifi->Update(expired_snap);
    RenderOnce();
    result.Expect(wifi->in_detail() && ContainsText(wifi->root(), "Expired") &&
                      ContainsText(wifi->detail_body(), "expired") &&
                      ContainsText(wifi->detail_body(), "Related Alerts: None yet"),
                  "expired WiFi selection says it expired");

    Click(wifi->back_button());
    wifi->Update(BuildWifiSnapshot(table, wifi->query()));
    RenderOnce();
    result.Expect(!wifi->in_detail() && !wifi->query().selected.has_value() &&
                      lv_obj_get_scroll_y(wifi->viewport()) == saved_y_before_detail,
                  "Back from expired WiFi detail returns to list at the same scroll position");

    // 8. Longest label: 32 bytes that all need escaping (128 escaped chars) + recolor test.
    {
      std::vector<domain::WifiRow> escape_table;
      domain::WifiRow max_esc;
      max_esc.key = {domain::WifiRowKind::kBss, MakeMac(0xee, 1)};
      max_esc.channel = 11;
      max_esc.rssi_valid = true;
      max_esc.rssi_dbm = -48;
      max_esc.label_state = domain::LabelState::kPresent;
      max_esc.label_size = 32;
      for (uint8_t b = 0; b < 32; ++b) max_esc.label[b] = b;  // all 32 bytes escape to \xNN (128 B)
      escape_table.push_back(max_esc);

      domain::WifiRow recolor_row;
      recolor_row.key = {domain::WifiRowKind::kBss, MakeMac(0xee, 2)};
      recolor_row.channel = 1;
      recolor_row.rssi_valid = true;
      recolor_row.rssi_dbm = -61;
      recolor_row.label_state = domain::LabelState::kPresent;
      const char* trick = "#ff0000 RED#\\bad";
      recolor_row.label_size = static_cast<uint8_t>(std::strlen(trick));
      std::memcpy(recolor_row.label.data(), trick, recolor_row.label_size);
      escape_table.push_back(recolor_row);

      wifi->Update(BuildWifiSnapshot(escape_table, wifi->query()));
      RenderOnce();
      const auto expected_full = domain::EscapeLabel(max_esc.label);
      result.Expect(std::strlen(expected_full.data()) == 128,
                    "32 control bytes escape to 128 chars");
      result.Expect(wifi->slot_primary_clipped(0).size() < 128 &&
                        wifi->slot_primary_clipped(0).ends_with("..."),
                    "longest escaped label clips with dots in the list");
      result.Expect(SlotContains(*wifi, 1, "#ff0000 RED#\\\\bad"),
                    "LVGL label recolouring stays off and backslashes are escaped");
      result.Expect(AllLabelsInside(wifi->root()), "escaped WiFi labels fit in list");

      // Open detail on the 128-char escaped label and check full wrapped text + peak pool.
      Click(wifi->row_slot(0));
      wifi->Update(BuildWifiSnapshot(escape_table, wifi->query()));
      RenderOnce();
      wifi_detail_used = LvglUsedBytes() - overview_used;
      wifi_peak_used = std::max(wifi_peak_used, wifi_detail_used);
      result.Expect(ContainsText(wifi->detail_body(), expected_full.data()),
                    "WiFi detail shows all 128 characters of the longest escaped label");
      result.Expect(AllLabelsInside(wifi->root()), "WiFi detail longest label fits horizontally");

      Click(wifi->back_button());
      wifi->Update(BuildWifiSnapshot(escape_table, wifi->query()));
      RenderOnce();
    }

    // 9. Back from list invokes actions.back asynchronously.
    Click(wifi->back_button());
    result.Expect(back_calls == 1, "Back from WiFi list calls actions.back");
    wifi.reset();
    Pump();
  }

  // =========================================================================
  // BLE screen checks (TB11)
  // =========================================================================
  {
    auto table = MakeBleTable(128);
    int back_calls = 0;
    std::unique_ptr<ui::BleScreen> ble;
    ble = std::make_unique<ui::BleScreen>(
        screen, ui::BleScreen::Actions{
                    .back = [&]() { ++back_calls; },
                    .query_changed =
                        [&]() {
                          if (ble) ble->Update(BuildBleSnapshot(table, ble->query()));
                        },
                });

    // 1. Every state.
    const auto check_state = [&](domain::RadioState st, const char* expected_word) {
      const std::vector<domain::BleDetail> empty_table;
      ble->Update(BuildBleSnapshot(empty_table, ble->query(), st, false, false));
      RenderOnce();
      const std::string text = CollectText(ble->root());
      result.Expect(text.find(expected_word) != std::string::npos, expected_word);
      result.Expect(text.find("0.0") == std::string::npos,
                    "non-observing BLE state never shows 0.0 rate");
      result.Expect(AllLabelsInside(ble->root()), "BLE state labels fit inside bounds");
    };
    check_state(domain::RadioState::kOperatorDisabled, "Radio disabled");
    result.Expect(ble->settings_button() != nullptr && SettingsButtonUsable(ble->settings_button()),
                  "a disabled BLE radio offers Settings");
    check_state(domain::RadioState::kFault, "Radio fault");
    result.Expect(ble->settings_button() == nullptr, "a BLE fault does not offer Settings");
    check_state(domain::RadioState::kNoData, "no-data");
    check_state(domain::RadioState::kGap, "gap");

    // 2. Observing with rates_valid=false, lower_bound=true, empty list.
    {
      const std::vector<domain::BleDetail> empty_table;
      ble->Update(
          BuildBleSnapshot(empty_table, ble->query(), domain::RadioState::kObserving, false, true));
      RenderOnce();
      const std::string text = CollectText(ble->root());
      result.Expect(
          text.find("--") != std::string::npos && text.find("at least") != std::string::npos,
          "BLE rates_valid=false shows -- and lower_bound shows at least");
    }

    // 3. Full 128-row BLE list + terminology check.
    ble->Update(BuildBleSnapshot(table, ble->query(), domain::RadioState::kObserving, true, false));
    RenderOnce();
    ble_list_used = LvglUsedBytes() - overview_used;
    ble_peak_used = std::max(ble_peak_used, ble_list_used);

    const std::string list_text = CollectText(ble->root()) + CollectRowsText(*ble);
    const std::string lower_list = ToLower(list_text);
    result.Expect(list_text.find("BLE") != std::string::npos &&
                      list_text.find("Find My-pattern") != std::string::npos &&
                      list_text.find("iBeacon") != std::string::npos &&
                      list_text.find("Evicted 5") != std::string::npos,
                  "BLE list shows title, Find My-pattern, iBeacon, eviction count");
    result.Expect(lower_list.find("tracker") == std::string::npos &&
                      lower_list.find("airtag") == std::string::npos &&
                      lower_list.find("near") == std::string::npos &&
                      lower_list.find("close") == std::string::npos &&
                      lower_list.find("range") == std::string::npos &&
                      lower_list.find("distance") == std::string::npos,
                  "BLE list never claims tracker, AirTag, or distance/proximity");
    result.Expect(AllLabelsInside(ble->root()), "BLE 128-row list labels fit inside bounds");
    result.Expect(lv_obj_get_child_count(ble->viewport()) == 7,
                  "BLE list reuses exactly 5 row widgets for 128 rows");

    // Status bar remains usable over BLE screen too.
    lv_point_t gear_pt = CenterOf(overview.ui.system().gear());
    result.Expect(lv_indev_search_obj(lv_screen_active(), &gear_pt) == overview.ui.system().gear(),
                  "status bar gear remains usable with BLE screen open");

    // 4. Unchanged Update flushes 0 pixels in BLE List.
    const auto ble_same = BuildBleSnapshot(table, ble->query());
    ble->Update(ble_same);
    RenderOnce();
    TakeFlushedPixels();
    ble->Update(ble_same);
    RenderOnce();
    result.Expect(TakeFlushedPixels() == 0, "unchanged BLE list Update flushes 0 pixels");

    // 5. Scroll all 128 BLE rows end to end; last row has unavailable RSSI ("--").
    bool saw_last_ble = false;
    for (int32_t row = 0; row <= 124; row += 4) {
      lv_obj_scroll_to_y(ble->viewport(), row * ui::RadioList::kRowHeight, LV_ANIM_OFF);
      Pump(2, 20);
      ble_peak_used = std::max(ble_peak_used, LvglUsedBytes() - overview_used);
      if (row == 124 && RowsContain(*ble, "c0:11:22:33:00:7f") && RowsContain(*ble, "--")) {
        saw_last_ble = true;
      }
    }
    result.Expect(saw_last_ble, "scrolling 128 BLE rows reaches row 127 with unavailable RSSI");

    // 6. Open detail on row 0 (full iBeacon + flags + company + 4 UUIDs + incomplete).
    lv_obj_scroll_to_y(ble->viewport(), 0, LV_ANIM_OFF);
    Pump(2, 20);
    Click(ble->row_slot(0));
    ble->Update(BuildBleSnapshot(table, ble->query()));
    RenderOnce();
    ble_detail_used = LvglUsedBytes() - overview_used;
    ble_peak_used = std::max(ble_peak_used, ble_detail_used);

    const std::string detail_text = CollectText(ble->detail_body());
    result.Expect(
        detail_text.find("Observed Transmitter") != std::string::npos &&
            detail_text.find("Public") != std::string::npos &&
            detail_text.find("ADV_IND") != std::string::npos &&
            detail_text.find("iBeacon") != std::string::npos &&
            detail_text.find("0x004c") != std::string::npos &&
            detail_text.find("0x06") != std::string::npos &&
            detail_text.find("0xfeaa") != std::string::npos &&
            detail_text.find("incomplete") != std::string::npos &&
            detail_text.find("major 101, minor 202, measured -59 dBm") != std::string::npos &&
            detail_text.find("Related Alerts: None yet") != std::string::npos,
        "BLE detail shows all retained fields and Related Alerts: None yet");
    result.Expect(AllLabelsInside(ble->root()), "BLE detail labels fit inside bounds");

    // Unchanged Update flushes 0 pixels in BLE Detail.
    const auto ble_detail_snap = BuildBleSnapshot(table, ble->query());
    ble->Update(ble_detail_snap);
    RenderOnce();
    TakeFlushedPixels();
    ble->Update(ble_detail_snap);
    RenderOnce();
    result.Expect(TakeFlushedPixels() == 0, "unchanged BLE detail Update flushes 0 pixels");

    // Expired BLE selection + Back still works.
    auto ble_expired = ble_detail_snap;
    ble_expired.selected.reset();
    ble->Update(ble_expired);
    RenderOnce();
    result.Expect(ble->in_detail() && ContainsText(ble->root(), "Expired") &&
                      ContainsText(ble->detail_body(), "expired"),
                  "expired BLE selection says it expired");

    Click(ble->back_button());
    ble->Update(BuildBleSnapshot(table, ble->query()));
    RenderOnce();
    result.Expect(!ble->in_detail(), "Back from expired BLE detail returns to list");

    // Tap row 1 (Find My-pattern) while order changes under finger!
    const domain::BleKey find_my_key = table[1].row.key;
    lv_point_t row1_pt = CenterOf(ble->row_slot(1));
    pointer.Step(row1_pt.x, row1_pt.y, true);
    auto reversed = table;
    std::reverse(reversed.begin(), reversed.end());
    ble->Update(BuildBleSnapshot(reversed, ble->query()));
    RenderOnce();
    result.Expect(SlotContains(*ble, 1, "Find My-pattern"),
                  "BLE row does not jump under a held finger when order changes");
    pointer.Step(row1_pt.x, row1_pt.y, false);
    pointer.Settle(6, 25);
    ble->Update(BuildBleSnapshot(reversed, ble->query()));
    RenderOnce();
    const std::string fm_detail = ToLower(CollectText(ble->detail_body()));
    result.Expect(ble->in_detail() && ble->query().selected.has_value() &&
                      *ble->query().selected == find_my_key &&
                      ContainsText(ble->detail_body(), "Find My-pattern") &&
                      fm_detail.find("tracker") == std::string::npos &&
                      fm_detail.find("airtag") == std::string::npos,
                  "BLE tap opens Find My-pattern row after reorder and never says tracker");

    Click(ble->back_button());
    Click(ble->back_button());
    result.Expect(back_calls == 1, "Back from BLE list calls actions.back");
    ble.reset();
    Pump();
  }

  // =========================================================================
  // Create and destroy 50 times without the LVGL pool growing (including
  // destroying the screen directly inside actions.back).
  // =========================================================================
  {
    const auto wifi_table = MakeWifiTable(10, 10);
    const auto ble_table = MakeBleTable(20);
    Pump();
    const uint32_t before_churn = LvglUsedBytes();
    for (int i = 0; i < 50; ++i) {
      {
        std::unique_ptr<ui::WifiScreen> w;
        w = std::make_unique<ui::WifiScreen>(
            screen, ui::WifiScreen::Actions{
                        .back = [&]() { w.reset(); },
                        .query_changed =
                            [&]() {
                              if (w) w->Update(BuildWifiSnapshot(wifi_table, w->query()));
                            },
                    });
        w->Update(BuildWifiSnapshot(wifi_table, w->query()));
        RenderOnce();
        Click(w->row_slot(0));
        w->Update(BuildWifiSnapshot(wifi_table, w->query()));
        RenderOnce();
        Click(w->back_button());  // detail -> list
        Click(w->back_button());  // list -> actions.back() destroys w asynchronously
        result.Expect(w == nullptr, "WiFi actions.back safely destroyed screen");
      }
      {
        std::unique_ptr<ui::BleScreen> b;
        b = std::make_unique<ui::BleScreen>(
            screen, ui::BleScreen::Actions{
                        .back = [&]() { b.reset(); },
                        .query_changed =
                            [&]() {
                              if (b) b->Update(BuildBleSnapshot(ble_table, b->query()));
                            },
                    });
        b->Update(BuildBleSnapshot(ble_table, b->query()));
        RenderOnce();
        Click(b->row_slot(0));
        b->Update(BuildBleSnapshot(ble_table, b->query()));
        RenderOnce();
        Click(b->back_button());  // detail -> list
        Click(b->back_button());  // list -> actions.back() destroys b asynchronously
        result.Expect(b == nullptr, "BLE actions.back safely destroyed screen");
      }
    }
    Pump();
    const uint32_t after_churn = LvglUsedBytes();
    std::printf("50x create/destroy pool: before %u B, after %u B\n", before_churn, after_churn);
    result.Expect(after_churn <= before_churn,
                  "50x create/destroy of WiFi and BLE screens does not grow LVGL pool");
  }

  // =========================================================================
  // Pool budget check (< 8 KB peak with Overview alive beneath it)
  // =========================================================================
  const uint32_t total_max_used = LvglMaxUsedBytes();
  const uint32_t total_peak_delta =
      total_max_used > overview_used ? (total_max_used - overview_used) : 0;
  std::printf("WiFi screen pool delta: list %u B, detail %u B, peak %u B (limit %u B)\n",
              wifi_list_used, wifi_detail_used, wifi_peak_used, kPoolLimitBytes);
  std::printf("BLE screen pool delta:  list %u B, detail %u B, peak %u B (limit %u B)\n",
              ble_list_used, ble_detail_used, ble_peak_used, kPoolLimitBytes);
  std::printf("LVGL pool total max_used with Overview alive: %u B (delta %u B, limit %u B)\n",
              total_max_used, total_peak_delta, kPoolLimitBytes);

  result.Expect(wifi_peak_used < kPoolLimitBytes, "WiFi screen peak pool use < 8 KB");
  result.Expect(ble_peak_used < kPoolLimitBytes, "BLE screen peak pool use < 8 KB");
  result.Expect(total_peak_delta < kPoolLimitBytes,
                "transient peak LVGL pool delta over Overview < 8 KB");

  return result.Finish("simulator radio-screens");
}

}  // namespace simulator::scenarios
