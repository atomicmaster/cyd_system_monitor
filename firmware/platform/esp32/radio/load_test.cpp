// SPDX-License-Identifier: Apache-2.0
#include "load_test.hpp"

#if CONFIG_CYD_RADIO_LOAD_TEST

#include <algorithm>
#include <atomic>
#include <cstddef>
#include <cstdio>
#include <span>
#include <utility>

#include "capacity/capacity_probe.hpp"
#include "esp_log.h"
#include "esp_timer.h"
#include "esp_wifi.h"
#include "firmware/domain/load_traffic.hpp"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "freertos/task.h"
#include "hci_transport.hpp"
#include "radio_task.hpp"
#include "usb/host_serial.hpp"
#include "wifi_monitor.hpp"

namespace firmware::platform::esp32::radio::load_test {

namespace {

constexpr const char* kTag = "fw.load";

// One packet source step: a WiFi frame, or every fourth step a BLE packet with
// four reports. Either way 500 a second.
constexpr uint64_t kStepUs = 2'000;
constexpr int64_t kDelayUs = 30'000'000;  // boot and the Host link settle first
constexpr int64_t kRunUs = 600'000'000;
constexpr int64_t kPhaseUs = 60'000'000;  // known and new addresses take turns
constexpr uint32_t kSlowPassUs = 150'000;
constexpr uint32_t kCeilingUs = 5'000;  // per stage and window (TB10)
// The WiFi task's core, just below its priority, so the load preempts the HCI
// worker and the radio task as received packets do.
constexpr BaseType_t kCore = 1;
constexpr UBaseType_t kPriority = configMAX_PRIORITIES - 3;
constexpr uint32_t kStackBytes = 3584;

enum class State : uint8_t { kWaiting, kRunning, kDone };
enum Phase : uint8_t { kKnownPhase, kStrangersPhase, kPhases };
enum Open : uint8_t { kNone, kWifiOpen, kBleOpen };

HciTransport* g_hci = nullptr;
SemaphoreHandle_t g_writer = nullptr;
TaskHandle_t g_task = nullptr;

std::atomic<State> g_state{State::kWaiting};
std::atomic<Phase> g_phase{kKnownPhase};
std::atomic<Open> g_open{kNone};
std::atomic<uint32_t> g_sent[2] = {};  // indexed by domain::Radio: frames, reports
int64_t g_boot_us = 0;
int64_t g_begin_us = 0;  // written before g_state becomes kRunning
RadioStatus g_before;    // likewise
RadioStatus g_after;     // written before g_state becomes kDone

// Of the window that is open; the radio task moves them into the maxima when it
// opens the next one.
std::atomic<uint32_t> g_stage_us[kStages] = {};
std::atomic<uint32_t> g_stage_max_us[kPhases][2][kStages] = {};  // by domain::Radio too
std::atomic<uint32_t> g_over[2][kStages] = {};  // windows above kCeilingUs, by radio
std::atomic<uint32_t> g_windows[kPhases] = {};
// Radio task only: whether the open window has been under load from its start.
bool g_window_loaded = false;
Phase g_window_phase = kKnownPhase;
size_t g_window_radio = 0;

// App loop only.
int64_t g_last_pass_us = 0;
int64_t g_last_log_us = 0;
uint32_t g_passes = 0;
// What the display was doing in a pass. The effects of a window change or a
// touch are drawn in the passes after it, hence kEffectUs.
enum Doing : uint8_t { kWindowChange, kScrolling, kOtherTouch, kUntouched, kDoings };
constexpr int64_t kEffectUs = 500'000;
uint32_t g_slow_passes[kDoings] = {};
uint32_t g_longest_pass_us[kDoings] = {};
uint32_t g_windows_open = 0;
int64_t g_window_change_us = -kEffectUs;
int64_t g_touch_us = -kEffectUs;
std::array<lv_obj_t*, 4> g_targets = {};
bool g_done_logged = false;

alignas(4) uint8_t g_wifi_packet[sizeof(wifi_promiscuous_pkt_t) + domain::load::kMaxWifiBytes];
uint8_t g_ble_packet[domain::load::kMaxBlePacketBytes];

void SendWifi(uint32_t population) {
  static uint32_t n = 0;
  auto* packet = reinterpret_cast<wifi_promiscuous_pkt_t*>(g_wifi_packet);
  uint8_t* payload = packet->payload;
  const size_t length =
      domain::load::WriteWifiFrame(n++, population, {payload, domain::load::kMaxWifiBytes});
  packet->rx_ctrl = {};
  packet->rx_ctrl.rssi = -50;
  packet->rx_ctrl.rate = 11;  // 6 Mbit/s OFDM
  packet->rx_ctrl.sig_len = length;
  constexpr wifi_promiscuous_pkt_type_t kTypes[4] = {WIFI_PKT_MGMT, WIFI_PKT_CTRL, WIFI_PKT_DATA,
                                                     WIFI_PKT_MISC};
  WifiMonitor::OnPacket(packet, kTypes[(payload[0] >> 2) & 3]);
  g_sent[0].fetch_add(1, std::memory_order_relaxed);
}

void SendBle(uint32_t population) {
  static uint32_t n = 0;
  const size_t length = domain::load::WriteBlePacket(n, population, g_ble_packet);
  n += domain::load::kReportsPerPacket;
  g_hci->OnReceive(g_ble_packet, static_cast<uint16_t>(length));
  g_sent[1].fetch_add(domain::load::kReportsPerPacket, std::memory_order_relaxed);
}

void SourceTask(void*) {
  uint32_t step = 0;
  for (;;) {
    // One notification per timer step; a late wake-up catches up.
    uint32_t due = ulTaskNotifyTake(pdTRUE, portMAX_DELAY);
    const int64_t now_us = esp_timer_get_time();
    const State state = g_state.load(std::memory_order_relaxed);
    if (state == State::kWaiting) {
      if (now_us - g_boot_us < kDelayUs) continue;
      g_before = ReadStatus();
      g_begin_us = now_us;
      g_state.store(State::kRunning, std::memory_order_release);
    } else if (state == State::kDone) {
      continue;
    } else if (now_us - g_begin_us >= kRunUs) {
      g_after = ReadStatus();
      g_state.store(State::kDone, std::memory_order_release);
      continue;
    }
    const Phase phase = (now_us - g_begin_us) / kPhaseUs % 2 == 0 ? kKnownPhase : kStrangersPhase;
    g_phase.store(phase, std::memory_order_relaxed);
    const uint32_t population =
        phase == kKnownPhase ? domain::load::kKnown : domain::load::kStrangers;
    for (; due > 0; --due) {
      ++step;
      const Open open = g_open.load(std::memory_order_acquire);
      if (open == kWifiOpen) SendWifi(population);
      if (open == kBleOpen && step % domain::load::kReportsPerPacket == 0) SendBle(population);
    }
  }
}

// Microseconds the calling task itself has run. FreeRTOS brings its counter up to
// date only when it switches tasks, hence the yield.
uint32_t OwnTimeUs() {
  taskYIELD();
  TaskStatus_t status;
  vTaskGetInfo(nullptr, &status, pdFALSE, eRunning);
  return static_cast<uint32_t>(status.ulRunTimeCounter);
}

// What reading it costs, which every OwnTimeUs() pair contains once.
uint32_t OwnTimeCostUs() {
  static const uint32_t cost_us = [] {
    uint32_t least = UINT32_MAX;
    for (int i = 0; i < 16; ++i) {
      const uint32_t start = OwnTimeUs();
      least = std::min(least, OwnTimeUs() - start);
    }
    return least;
  }();
  return cost_us;
}

// Every window is a child of the active screen, or brings a scrim that is one.
Doing WhatDisplayDid(int64_t pass_start_us, int64_t now_us) {
  const uint32_t open = lv_obj_get_child_count(lv_screen_active());
  if (open != std::exchange(g_windows_open, open)) g_window_change_us = now_us;
  lv_indev_t* touch = lv_indev_get_next(nullptr);
  if (touch != nullptr && lv_indev_get_state(touch) == LV_INDEV_STATE_PRESSED) g_touch_us = now_us;
  if (pass_start_us - g_window_change_us < kEffectUs) return kWindowChange;
  if (touch != nullptr && lv_indev_get_scroll_obj(touch) != nullptr) return kScrolling;
  return pass_start_us - g_touch_us < kEffectUs ? kOtherTouch : kUntouched;
}

void Charge(Stage stage, uint32_t us) {
  g_stage_us[static_cast<size_t>(stage)].fetch_add(us, std::memory_order_relaxed);
}

unsigned long Lu(uint32_t value) { return value; }

}  // namespace

void Start(HciTransport& hci) {
  g_hci = &hci;
  g_boot_us = esp_timer_get_time();
  g_writer = xSemaphoreCreateMutex();
  if (g_writer == nullptr || xTaskCreatePinnedToCore(SourceTask, "load_test", kStackBytes, nullptr,
                                                     kPriority, &g_task, kCore) != pdPASS) {
    ESP_LOGE(kTag, "load test not started: out of memory");
    return;
  }
  capacity::RegisterTask("load_test", g_task);
  esp_timer_create_args_t args = {};
  args.callback = [](void*) { xTaskNotifyGive(g_task); };
  args.name = "load_test";
  esp_timer_handle_t timer = nullptr;
  if (esp_timer_create(&args, &timer) != ESP_OK ||
      esp_timer_start_periodic(timer, kStepUs) != ESP_OK) {
    ESP_LOGE(kTag, "load test not started: no timer");
    return;
  }
  ESP_LOGW(kTag, "RADIO LOAD TEST BUILD: made-up packets for 10 minutes, starting in 30 s");
}

void WindowOpened(domain::Radio radio) {
  uint32_t took_us[kStages];
  for (size_t i = 0; i < kStages; ++i) took_us[i] = g_stage_us[i].exchange(0);
  if (g_window_loaded) {
    for (size_t i = 0; i < kStages; ++i) {
      auto& max = g_stage_max_us[g_window_phase][g_window_radio][i];
      if (took_us[i] > max.load(std::memory_order_relaxed)) max.store(took_us[i]);
      if (took_us[i] > kCeilingUs) g_over[g_window_radio][i].fetch_add(1);
    }
    g_windows[g_window_phase].fetch_add(1, std::memory_order_relaxed);
  }
  g_window_loaded = g_state.load(std::memory_order_acquire) == State::kRunning;
  g_window_phase = g_phase.load(std::memory_order_relaxed);
  g_window_radio = radio == domain::Radio::kWifi ? 0 : 1;
  g_open.store(radio == domain::Radio::kWifi ? kWifiOpen : kBleOpen, std::memory_order_release);
}

void WindowClosing() { g_open.store(kNone, std::memory_order_release); }

Timed::Timed(Stage stage) : stage_(stage) {
  if (stage == Stage::kRadioTask) {
    OwnTimeCostUs();  // measured before the first stage starts
    start_own_us_ = OwnTimeUs();
  }
  start_us_ = esp_timer_get_time();
}
Timed::~Timed() {
  Charge(stage_, static_cast<uint32_t>(esp_timer_get_time() - start_us_));
  if (stage_ == Stage::kRadioTask) {
    const uint32_t own_us = OwnTimeUs() - start_own_us_;
    Charge(Stage::kRadioTaskOwn, own_us - std::min(own_us, OwnTimeCostUs()));
  }
}

WriterTurn::WriterTurn() : taken_(g_writer != nullptr && !xPortInIsrContext()) {
  if (taken_) xSemaphoreTake(g_writer, portMAX_DELAY);
}
WriterTurn::~WriterTurn() {
  if (taken_) xSemaphoreGive(g_writer);
}

void NoteLoopPass() {
  const State state = g_state.load(std::memory_order_acquire);
  const int64_t now_us = esp_timer_get_time();
  if (state == State::kRunning && g_last_pass_us != 0) {
    const auto pass_us = static_cast<uint32_t>(now_us - g_last_pass_us);
    const Doing doing = WhatDisplayDid(g_last_pass_us, now_us);
    ++g_passes;
    if (pass_us > kSlowPassUs) ++g_slow_passes[doing];
    g_longest_pass_us[doing] = std::max(g_longest_pass_us[doing], pass_us);
  }
  // Only seen without a Host: the link turns logging off.
  const bool finished = state == State::kDone && !g_done_logged;
  if (finished || (state == State::kRunning && now_us - g_last_log_us >= kPhaseUs)) {
    g_done_logged = finished;
    g_last_log_us = now_us;
    std::vector<std::string> lines;
    AppendReport(lines);
    for (const std::string& line : lines) ESP_LOGI(kTag, "%s", line.c_str());
  }
  g_last_pass_us = esp_timer_get_time();  // the logging above is not the app's
}

void SetTouchTargets(const std::array<lv_obj_t*, 4>& targets) { g_targets = targets; }

bool ScriptedTouch(lv_indev_data_t& data) {
  // Counted in reads, not time, so a slow pass delays a tap but never skips it.
  constexpr uint32_t kTapReads = 3;
  constexpr uint32_t kDragReads = 10;
  constexpr uint32_t kActionReads = 40;  // about 1.3 s with the pause after it
  constexpr uint32_t kActions = 6;       // open, drag up three times, drag down, close
  static uint32_t read = 0;
  if (g_state.load(std::memory_order_acquire) != State::kRunning || usb::LinkModeActive()) {
    return false;
  }
  const uint32_t in_action = read % kActionReads;
  const uint32_t action = read / kActionReads % kActions;
  const size_t which = read / (kActionReads * kActions) % g_targets.size();
  lv_obj_t* target = g_targets[which];
  ++read;
  data.state = LV_INDEV_STATE_RELEASED;
  if (target == nullptr || !lv_obj_is_valid(target)) return true;
  if (action == 0 || action == kActions - 1) {
    if (in_action >= kTapReads) return true;
    lv_area_t box;
    lv_obj_get_coords(target, &box);
    data.point = {(box.x1 + box.x2) / 2, (box.y1 + box.y2) / 2};
  } else {
    // Only the radio screens, the first two, are lists; a drag in a settings
    // sheet could press a button.
    if (which > 1 || in_action >= kDragReads) return true;
    const auto moved = static_cast<int32_t>(in_action * 12);
    data.point = {160, action == kActions - 2 ? 100 + moved : 208 - moved};
  }
  data.state = LV_INDEV_STATE_PRESSED;
  return true;
}

void AppendReport(std::vector<std::string>& lines) {
  const State state = g_state.load(std::memory_order_acquire);
  char line[256];
  if (state == State::kWaiting) {
    lines.emplace_back("LOAD TEST BUILD: not started yet");
    return;
  }
  const RadioStatus now = state == State::kDone ? g_after : ReadStatus();
  const int64_t ran_us = state == State::kDone ? kRunUs : esp_timer_get_time() - g_begin_us;
  std::snprintf(line, sizeof line, "LOAD TEST %s: %lu of %lu s",
                state == State::kDone ? "done" : "running", Lu(ran_us / 1'000'000),
                Lu(kRunUs / 1'000'000));
  lines.emplace_back(line);
  std::snprintf(line, sizeof line, "load sent: WiFi %lu, BLE %lu, in %lu windows",
                Lu(g_sent[0].load()), Lu(g_sent[1].load()),
                Lu(g_windows[0].load() + g_windows[1].load()));
  lines.emplace_back(line);
  constexpr const char* kNames[kPhases] = {"known", "new"};
  for (size_t phase = 0; phase < kPhases; ++phase) {
    const auto& max = g_stage_max_us[phase];
    std::snprintf(line, sizeof line,
                  "load max us per window, %s addresses: WiFi callback %lu + task %lu, "
                  "BLE worker %lu + task %lu",
                  kNames[phase], Lu(max[0][0].load()), Lu(max[0][2].load()), Lu(max[1][1].load()),
                  Lu(max[1][2].load()));
    lines.emplace_back(line);
  }
  const uint32_t eligible = now.receive.eligible_windows - g_before.receive.eligible_windows;
  const uint32_t clean = now.receive.quiet_windows - g_before.receive.quiet_windows;
  std::snprintf(line, sizeof line,
                "load lost: ring %lu, HCI %lu, late %lu, unsettled %lu, unrecorded %lu; %lu of %lu "
                "windows not clean; labels missed %lu",
                Lu(static_cast<uint32_t>(now.ring_drops - g_before.ring_drops)),
                Lu(now.hci.rx_overflow - g_before.hci.rx_overflow),
                Lu(now.receive.late - g_before.receive.late),
                Lu(now.receive.settle_timeouts - g_before.receive.settle_timeouts),
                Lu(now.receive.unrecorded - g_before.receive.unrecorded), Lu(eligible - clean),
                Lu(eligible), Lu(now.receive.label_misses - g_before.receive.label_misses));
  lines.emplace_back(line);
  uint32_t own_max_us[2] = {};
  for (size_t radio = 0; radio < 2; ++radio) {
    for (const auto& phase : g_stage_max_us) {
      own_max_us[radio] = std::max(own_max_us[radio], phase[radio][3].load());
    }
  }
  std::snprintf(line, sizeof line,
                "load task alone: WiFi %lu us, BLE %lu us; windows over 5 ms: "
                "WiFi %lu + %lu (own %lu), BLE %lu + %lu (own %lu)",
                Lu(own_max_us[0]), Lu(own_max_us[1]), Lu(g_over[0][0].load()),
                Lu(g_over[0][2].load()), Lu(g_over[0][3].load()), Lu(g_over[1][1].load()),
                Lu(g_over[1][2].load()), Lu(g_over[1][3].load()));
  lines.emplace_back(line);
  const auto ms = [](Doing doing) { return Lu(g_longest_pass_us[doing] / 1'000); };
  std::snprintf(
      line, sizeof line,
      "app loop, longest pass and passes over 150 ms of %lu: window opened or closed %lu ms, "
      "%lu; scrolling %lu ms, %lu; other touch %lu ms, %lu; untouched %lu ms, %lu",
      Lu(g_passes), ms(kWindowChange), Lu(g_slow_passes[kWindowChange]), ms(kScrolling),
      Lu(g_slow_passes[kScrolling]), ms(kOtherTouch), Lu(g_slow_passes[kOtherTouch]),
      ms(kUntouched), Lu(g_slow_passes[kUntouched]));
  lines.emplace_back(line);
}

}  // namespace firmware::platform::esp32::radio::load_test

#endif  // CONFIG_CYD_RADIO_LOAD_TEST
