// SPDX-License-Identifier: Apache-2.0
//
// The product firmware's app loop. Boot brings up the board (including the dev
// console) and the radio task, then shows guided calibration if no valid
// record is stored, otherwise the System monitor. The loop polls touch, drains
// radio messages, serves the USB Host link and the DEV: CPU replay, and runs
// LVGL. The diagnostic screen is reached from the monitor's settings.
#include <cstdio>
#include <cstdlib>
#include <optional>
#include <string>
#include <utility>
#include <vector>

#include "board_init.hpp"
#include "capacity/capacity_probe.hpp"
#include "dev_console/dev_console.hpp"
#include "esp_log.h"
#include "esp_random.h"
#include "esp_system.h"
#include "esp_timer.h"
#include "firmware/domain/agents_bar.hpp"
#include "firmware/domain/calibration/calibration.hpp"
#include "firmware/domain/card_registry.hpp"
#include "firmware/domain/coverage.hpp"
#include "firmware/domain/cpu_replay.hpp"
#include "firmware/domain/cpu_view.hpp"
#include "firmware/domain/generated/profile.hpp"
#include "firmware/domain/host_link.hpp"
#include "firmware/domain/link_view.hpp"
#include "firmware/domain/loop_sleep.hpp"
#include "firmware/domain/profile_check.hpp"
#include "firmware/domain/radio_messages.hpp"
#include "firmware/ui/calibration/calibration_flow.hpp"
#include "firmware/ui/capacity/capacity_slice.hpp"
#include "firmware/ui/diagnostic/diagnostic_screen.hpp"
#include "firmware/ui/system/cpu/cpu_card.hpp"
#include "firmware/ui/system/link/link_screen.hpp"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "nvs/calibration_store.hpp"
#include "nvs/display_settings_store.hpp"
#include "nvs/pairing_store.hpp"
#include "radio/load_test.hpp"
#include "radio/radio_task.hpp"
#include "usb/host_serial.hpp"

namespace {

namespace board = firmware::platform::esp32::board;
namespace nvs = firmware::platform::esp32::nvs;
namespace calibration = firmware::domain::calibration;
namespace ui_calibration = firmware::ui::calibration;
namespace ui_diagnostic = firmware::ui::diagnostic;
namespace ui_capacity = firmware::ui::capacity;
namespace radio = firmware::platform::esp32::radio;

constexpr const char* kTag = "fw.main";
// The single orientation the MVP supports; see firmware/domain/geometry.hpp
// and profile.toml's display.default_orientation.
constexpr const char* kOrientation = "landscape";

// Everything app_main needs across loop iterations: the board handles from
// InitBoard, and exactly one of the two mutually-exclusive screens
// (calibration xor diagnostic) at a time.
struct AppState {
  board::BoardHandles board;
  firmware::domain::DiagnosticState diagnostic_state;

  std::optional<ui_calibration::CalibrationFlow> calibration;
  ui_diagnostic::DiagnosticScreenHandles diagnostic;
  // F08a's physical capacity-slice exercise (Work item 5): entered from the
  // diagnostic screen's "Capacity slice" button, exited back to it. Mutually
  // exclusive with `diagnostic` the same way `calibration` is -- exactly one
  // of the three is populated at a time.
  std::optional<ui_capacity::CapacitySliceController> capacity_slice;
  bool touch_was_pressed = false;

  // The transform LVGL's pointer indev (see TouchIndevReadCb) maps raw
  // touch into screen coordinates with -- set once a calibration is known
  // good (loaded at boot or just accepted), cleared while re-calibrating.
  // Only meaningful once g_app.calibration has no value (the diagnostic
  // screen, where widgets like recalibrate_button need real click
  // detection); during CalibrationFlow itself, raw samples are fed
  // directly to SubmitRawSample() instead, deliberately bypassing this,
  // since establishing the transform is the whole point of that flow.
  std::optional<calibration::AffineTransform> active_transform;
};

// esp_timer supplies the monotonic clock the replay's HostFeed reads.
class EspClock : public firmware::domain::MonotonicClock {
 public:
  uint64_t NowMs() const override { return static_cast<uint64_t>(esp_timer_get_time() / 1000); }
};

// TB01's board replay: the scripted CPU-snapshot timeline drawn on the CPU
// screen (DEV:CPU_REPLAY). It borrows the display from the diagnostic screen
// and hands it back when the script ends, so calibration and touch navigation
// are untouched.
struct CpuReplaySession {
  EspClock clock;
  firmware::domain::CpuReplay replay{clock, 1};
  firmware::ui::system::CpuScreen screen;
  explicit CpuReplaySession(lv_obj_t* parent) : screen(parent) { replay.Start(); }
};

// TB02's negotiated Host link: the board side of pairing and live CPU over
// the USB-serial bridge. Created when the Host sends "CYD:LINK". The screen
// exists only when the diagnostic screen was showing (calibrated touch is
// what makes the pairing prompt answerable).
struct LinkSession {
  EspClock clock;
  nvs::NvsPairingStore store;
  firmware::domain::HostLink link{clock, store, esp_random()};
  std::optional<firmware::ui::system::LinkScreen> screen;
  int64_t last_draw_us = 0;
  int64_t last_radio_draw_us = 0;
  int64_t restart_at_us = 0;  // set by a calibration-reset command
};

// Settings-panel buttons request a screen change here; PumpLink runs it after
// LVGL's event dispatch, because the change deletes the button being clicked.
enum class PendingAction { kNone, kRecalibrate, kDebug };
PendingAction g_pending_action = PendingAction::kNone;

// The app loop's picture of the radio task, built only from its RadioMessages
// (kConfigApplied, kWindowStarted, kWindowReport, kFault, kFaultCleared). The
// radio subsystem runs on its own from boot, so this is fed on every loop
// iteration whichever screen is shown and whether or not a Host is linked.
struct RadioApp {
  firmware::domain::ObservationConfig config;  // the effective config; default until announced
  uint32_t generation = 0;
  std::optional<firmware::domain::ActiveWindow> active;
  std::optional<firmware::domain::WindowReport> last;
  firmware::domain::CoverageLedger ledger;
};

AppState g_app;
RadioApp g_radio;
std::optional<CpuReplaySession> g_cpu_replay;
std::optional<LinkSession> g_link;

// LVGL's own widget click/gesture detection (LV_EVENT_CLICKED, used by
// recalibrate_button below) only ever fires for input fed through a
// registered lv_indev_t -- it has no connection to PumpTouch()'s manual
// polling, which drives CalibrationFlow directly and never touches LVGL's
// indev system at all. Without this, no LVGL widget on any screen could
// ever receive a touch event. Registered once at boot; inert (always
// reports released) until active_transform has a value.
void TouchIndevReadCb(lv_indev_t* /*indev*/, lv_indev_data_t* data) {
  static bool s_was_pressed = false;

  if (!g_app.board.touch_ready || !g_app.active_transform.has_value()) {
    data->state = LV_INDEV_STATE_RELEASED;
    s_was_pressed = false;
    return;
  }

  if (radio::load_test::ScriptedTouch(*data)) return;

  calibration::RawTouchSample raw;
  if (!g_app.board.touch.ReadRaw(raw)) {
    data->state = LV_INDEV_STATE_RELEASED;
    s_was_pressed = false;
    return;
  }

  const calibration::ScreenPoint point = calibration::ApplyTransform(*g_app.active_transform, raw);
  data->point.x = point.x;
  data->point.y = point.y;
  data->state = LV_INDEV_STATE_PRESSED;

  // Logged once per press (not on every read while held), so where a tap lands
  // can be read off the serial monitor.
  if (!s_was_pressed) {
    ESP_LOGI(kTag, "indev press: raw_x=%ld raw_y=%ld -> screen_x=%ld screen_y=%ld",
             static_cast<long>(raw.raw_x), static_cast<long>(raw.raw_y), static_cast<long>(point.x),
             static_cast<long>(point.y));
  }
  s_was_pressed = true;
}

// Forward declared: ShowDiagnosticScreen's capacity_slice_button handler
// below and AdvanceCapacitySlice (defined after ShowDiagnosticScreen, so it
// can call back into it on exit) both need this before its own definition.
void AttachCapacityAdvanceHandler();
void ShowMonitorScreen();

void ShowDiagnosticScreen() {
  lv_obj_t* screen = lv_display_get_screen_active(g_app.board.display);
  g_app.diagnostic = ui_diagnostic::BuildDiagnosticScreen(screen, g_app.diagnostic_state);
  if (g_app.diagnostic.back_button != nullptr) {
    lv_obj_add_event_cb(
        g_app.diagnostic.back_button,
        [](lv_event_t*) {
          if (g_app.diagnostic.root != nullptr) {
            lv_obj_delete(g_app.diagnostic.root);
            g_app.diagnostic = {};
          }
          g_app.touch_was_pressed = false;
          ShowMonitorScreen();
        },
        LV_EVENT_CLICKED, nullptr);
  }

  if (g_app.diagnostic.capacity_slice_button != nullptr) {
    lv_obj_add_event_cb(
        g_app.diagnostic.capacity_slice_button,
        [](lv_event_t*) {
          ESP_LOGI(kTag, "capacity_slice_button: LV_EVENT_CLICKED");
          if (g_app.diagnostic.root != nullptr) {
            lv_obj_delete(g_app.diagnostic.root);
            g_app.diagnostic = {};
          }
          lv_obj_t* screen = lv_display_get_screen_active(g_app.board.display);
          g_app.capacity_slice.emplace(screen, ui_capacity::MakeMaxRepresentativeState());
          AttachCapacityAdvanceHandler();
          g_app.touch_was_pressed = false;
        },
        LV_EVENT_CLICKED, nullptr);
  }
}

// Tapping the capacity-slice screen's "Next" button advances it (F08a Work
// item 5: "exercise ... the capacity slice with active touch"); tapping it
// past the last screen (Settings) exits back to the diagnostic screen
// instead of looping forever, since a real board session needs a way out.
// Registered fresh on every screen because
// CapacitySliceController::DestroyCurrent() deletes the previous root
// (and the button under it) -- any LVGL event callback on it goes with it.
//
// PHYSICAL EVIDENCE: an earlier version of this wired LV_EVENT_CLICKED to
// the whole screen root instead of a dedicated button. On a real board
// that never advanced past the Alert list/Settings screens: their
// scrollable list child covers nearly the whole root, and LVGL delivers
// the press/release to the list (which consumes it for its own
// scroll-gesture detection) rather than bubbling it to root. A real
// always-on-top button avoids that ambiguity.
void AdvanceCapacitySlice() {
  if (!g_app.capacity_slice.has_value()) {
    return;
  }
  if (g_app.capacity_slice->current_screen() == ui_capacity::CapacityScreen::kSettings) {
    g_app.capacity_slice.reset();
    g_app.touch_was_pressed = false;
    ShowDiagnosticScreen();
    return;
  }
  g_app.capacity_slice->AdvanceScreen();
  AttachCapacityAdvanceHandler();
}

void AttachCapacityAdvanceHandler() {
  if (!g_app.capacity_slice.has_value() || g_app.capacity_slice->next_button() == nullptr) {
    return;
  }
  lv_obj_add_event_cb(
      g_app.capacity_slice->next_button(), [](lv_event_t*) { AdvanceCapacitySlice(); },
      LV_EVENT_CLICKED, nullptr);
}

void StartCpuReplay() {
  if (g_app.board.display == nullptr || g_app.calibration.has_value() || g_cpu_replay.has_value() ||
      g_app.capacity_slice.has_value()) {
    ESP_LOGW(kTag, "cpu-replay: ignored (needs the diagnostic screen showing)");
    return;
  }
  if (g_app.diagnostic.root != nullptr) {
    lv_obj_delete(g_app.diagnostic.root);
    g_app.diagnostic = {};
  }
  g_cpu_replay.emplace(lv_display_get_screen_active(g_app.board.display));
  ESP_LOGI(kTag, "cpu-replay: begin");
}

// Draws each checkpoint the replay reports and logs the same line the
// simulator's cpu-replay.expected holds, so a serial capture can be diffed.
void PumpCpuReplay() {
  if (firmware::platform::esp32::dev_console::ConsumeCpuReplayRequest()) {
    StartCpuReplay();
  }
  if (!g_cpu_replay.has_value()) {
    return;
  }
  const auto now_ms = g_cpu_replay->clock.NowMs();
  bool checkpoint_hit = false;
  while (const char* label = g_cpu_replay->replay.Poll()) {
    const auto view = firmware::domain::MakeCpuView(g_cpu_replay->replay.feed().state(), now_ms);
    g_cpu_replay->screen.Update(view);
    ESP_LOGI(kTag, "cpu-replay: %s", firmware::domain::FormatCheckpoint(label, view).c_str());
    checkpoint_hit = true;
  }
  if (!checkpoint_hit) {
    // Keep the clock text and staleness fresh between checkpoints.
    g_cpu_replay->screen.Update(
        firmware::domain::MakeCpuView(g_cpu_replay->replay.feed().state(), now_ms));
  }
  if (g_cpu_replay->replay.done()) {
    ESP_LOGI(kTag, "cpu-replay: done");
    g_cpu_replay.reset();
    g_app.touch_was_pressed = false;
    ShowDiagnosticScreen();
  }
}

// Opens touch recalibration from the monitor's settings panel.
void StartRecalibration() {
  if (g_link.has_value()) g_link->screen.reset();
  g_app.active_transform.reset();
  g_app.calibration.emplace(lv_display_get_screen_active(g_app.board.display));
  g_app.touch_was_pressed = false;
}

// The figures DEV:CAPACITY_STATUS and DEV:RADIO_STATUS print, for the debug
// screen: those commands are off while a Host is linked.
std::vector<std::string> ReadMeasurements() {
  const auto memory = firmware::platform::esp32::capacity::SampleOnAppLoop("");
  const auto status = radio::ReadStatus();
  const auto lu = [](uint32_t value) { return static_cast<unsigned long>(value); };
  char line[128];
  std::vector<std::string> lines;
  std::snprintf(line, sizeof line, "LVGL pool peak: %lu of %lu B",
                lu(memory.lvgl_pool_peak_used_bytes), lu(memory.lvgl_pool_total_bytes));
  lines.emplace_back(line);
  std::snprintf(line, sizeof line, "heap: lowest %lu B, now %lu B",
                lu(memory.minimum_free_heap_bytes), lu(memory.free_heap_bytes));
  lines.emplace_back(line);
  std::string stacks = "stack left:";
  for (const auto& task : memory.task_stacks) {
    std::snprintf(line, sizeof line, " %s %lu", task.task_name.c_str(),
                  lu(task.stack_low_water_mark_bytes));
    stacks += line;
  }
  lines.push_back(std::move(stacks));
  std::snprintf(line, sizeof line, "radio max: drain %lu us, finalize %lu us",
                lu(status.receive.drain_window_max_us), lu(status.receive.finalize_max_us));
  lines.emplace_back(line);
  std::snprintf(line, sizeof line, "events: WiFi %lu, BLE %lu, dropped %llu, unrecorded %lu",
                lu(status.events_drained[0]), lu(status.events_drained[1]),
                static_cast<unsigned long long>(status.ring_drops), lu(status.receive.unrecorded));
  lines.emplace_back(line);
  radio::load_test::AppendReport(lines);
  return lines;
}

// Opens the debug landing screen (the diagnostic screen) from the settings panel.
void StartDebugScreen() {
  g_app.diagnostic_state.measurements = ReadMeasurements();  // before this screen adds its own use
  if (g_link.has_value()) g_link->screen.reset();
  g_app.touch_was_pressed = false;
  ShowDiagnosticScreen();
}

void EnsureLinkSession() {
  if (g_link.has_value()) return;
  g_link.emplace();
  g_link->link.SetCalibrationResetHandler([] {
    // Clear now, restart shortly after the reply has been written so the
    // board comes back into guided calibration. A record that is still stored
    // would only be loaded again, so then nothing was reset.
    if (!nvs::ClearCalibrationRecord()) return false;
    g_link->restart_at_us = esp_timer_get_time() + 300'000;
    return true;
  });
}

// The landing screen: the System monitor with its settings panel. It shows
// whatever the Host link has fed it (or its no-data state) and is the screen
// the board returns to after calibration and from the debug screens.
void ShowMonitorScreen() {
  EnsureLinkSession();
  if (g_app.board.display == nullptr || g_app.calibration.has_value() ||
      g_app.capacity_slice.has_value() || g_cpu_replay.has_value() ||
      g_app.diagnostic.root != nullptr || g_link->screen.has_value()) {
    return;
  }
  g_link->screen.emplace(
      lv_display_get_screen_active(g_app.board.display),
      firmware::ui::system::LinkActions{
          .answer =
              [](uint32_t request, bool accepted,
                 std::optional<firmware::domain::Identity> remove) {
                g_link->link.AnswerPairing(request, accepted, remove);
              },
          .forget =
              [](const firmware::domain::Identity& host) { return g_link->link.Forget(host); }},
      [](const firmware::domain::DisplaySettings& settings) { nvs::SaveDisplaySettings(settings); },
      nvs::LoadDisplaySettings(),
      firmware::ui::system::SettingsPanel::Actions{
          // Deferred: both tear down the screen that owns the button being clicked.
          .on_recalibrate = [] { g_pending_action = PendingAction::kRecalibrate; },
          .on_debug = [] { g_pending_action = PendingAction::kDebug; },
          // The config the radio task last applied (what the tray reflects).
          .read_radios =
              [](bool& wifi, bool& ble) {
                wifi = g_radio.config.wifi_enabled;
                ble = g_radio.config.ble_enabled;
              },
          // The same queued ControlRequest as DEV:RADIO_WIFI_OFF/ON and
          // DEV:RADIO_BLE_OFF/ON; not persisted yet (TB16).
          .set_radio =
              [](bool wifi, bool on) {
                firmware::domain::ControlRequest request;
                if (wifi) {
                  request.wifi_enabled = on;
                } else {
                  request.ble_enabled = on;
                }
                return radio::RequestControl(request);
              }});
  const auto& system = g_link->screen->system();
  radio::load_test::SetTouchTargets(
      {system.wifi_group(), system.ble_group(), system.gear(), system.connection_label()});
}

void PumpLinkTransport() {
  namespace usb = firmware::platform::esp32::usb;
  uint8_t buffer[256];
  while (const size_t n = usb::Read(buffer, sizeof(buffer))) {
    g_link->link.Push({buffer, n});
  }
  g_link->link.Tick();
  for (const auto& frame : g_link->link.TakeOutgoing()) {
    usb::Write(frame);
  }
  if (g_link->restart_at_us != 0 && esp_timer_get_time() >= g_link->restart_at_us) {
    esp_restart();
  }
}

// Copies the radio view for the dev console, which reads it from its own task.
void PublishRadioView() {
  namespace domain = firmware::domain;
  radio::AppView view;
  view.config = domain::ToConfigApplied(g_radio.generation, g_radio.config);
  view.has_active = g_radio.active.has_value();
  if (view.has_active) view.active = *g_radio.active;
  view.has_last = g_radio.last.has_value();
  if (view.has_last) view.last = *g_radio.last;
  for (const domain::Radio which : {domain::Radio::kWifi, domain::Radio::kBle}) {
    const size_t i = which == domain::Radio::kWifi ? 0 : 1;
    view.totals[i] = g_radio.ledger.totals(which);
    std::snprintf(view.fault[i], sizeof(view.fault[i]), "%s", g_radio.ledger.fault(which).c_str());
  }
  radio::PublishAppView(view);
}

// Drains the radio task's messages. Bounded per call so a burst cannot hold the
// loop; the queue is sized for a multi-second stall.
void PumpRadio() {
  namespace domain = firmware::domain;
  constexpr int kMaxMessagesPerPump = 32;
  bool changed = false;
  domain::RadioMessage message;
  for (int i = 0; i < kMaxMessagesPerPump && radio::ReceiveMessage(message); ++i) {
    changed = true;
    switch (message.kind()) {
      case domain::RadioMessageKind::kConfigApplied:
        g_radio.config = domain::ToObservationConfig(message.config());
        g_radio.generation = message.config().config_generation;
        break;
      case domain::RadioMessageKind::kWindowStarted:
        g_radio.active = domain::ActiveWindow{
            message.started().radio, message.started().channel, message.started().window_id,
            message.started().rx_start_ms, message.started().planned_ms};
        break;
      case domain::RadioMessageKind::kWindowReport:
        g_radio.ledger.Record(message.report());
        g_radio.last = message.report();
        if (g_radio.active && g_radio.active->window_id == message.report().window_id) {
          g_radio.active.reset();
        }
        break;
      case domain::RadioMessageKind::kFault:
        g_radio.ledger.SetFault(message.fault().radio,
                                domain::FaultText(message.fault().op, message.fault().code),
                                message.fault().receiver_on);
        break;
      case domain::RadioMessageKind::kFaultCleared:
        g_radio.ledger.ClearFault(message.cleared_radio());
        break;
    }
  }
  if (changed) PublishRadioView();
}

void DrawMonitor() {
  const int64_t now_us = esp_timer_get_time();
  if (g_link->screen.has_value() && now_us - g_link->last_draw_us >= 100'000) {
    g_link->last_draw_us = now_us;
    const auto now_ms = g_link->clock.NowMs();
    const auto& state = g_link->link.state();
    std::vector<firmware::domain::MetricCardView> cards;
    for (const auto& card : firmware::domain::Cards()) cards.push_back(card.make(state, now_ms));
    g_link->screen->Update(firmware::domain::MakeCpuView(state, now_ms, g_link->screen->settings()),
                           cards, firmware::domain::MakeLinkView(g_link->link),
                           firmware::domain::MakeAgentsBar(state, now_ms),
                           firmware::domain::MakeCoverageStatus(firmware::domain::MakeCoverageView(
                               g_radio.config, g_radio.ledger, now_ms, g_radio.active)));
  }
}

// Feeds the open WiFi or BLE screen, with or without a Host: at 1 Hz, and at
// once after it opened, scrolled or changed its selection.
void PumpRadioScreen() {
  if (!g_link->screen.has_value()) return;
  auto& screen = *g_link->screen;
  auto* wifi = screen.wifi_screen();
  auto* ble = screen.ble_screen();
  if (wifi == nullptr && ble == nullptr) return;
  const int64_t now_us = esp_timer_get_time();
  const bool due = screen.TakeRadioDue();
  if (!due && now_us - g_link->last_radio_draw_us < 1'000'000) return;
  g_link->last_radio_draw_us = now_us;
  const uint64_t now_ms = g_link->clock.NowMs();
  const auto coverage =
      firmware::domain::MakeCoverageView(g_radio.config, g_radio.ledger, now_ms, g_radio.active);
  if (wifi != nullptr) wifi->Update(radio::ReadWifi(wifi->query(), now_ms, coverage.wifi));
  if (ble != nullptr) ble->Update(radio::ReadBle(ble->query(), now_ms, coverage.ble));
}

void PumpLink() {
  const PendingAction action = std::exchange(g_pending_action, PendingAction::kNone);
  if (action == PendingAction::kRecalibrate) StartRecalibration();
  if (action == PendingAction::kDebug) StartDebugScreen();
  if (!g_link.has_value()) {
    return;
  }
  if (firmware::platform::esp32::usb::LinkModeActive()) {
    PumpLinkTransport();
  }
  DrawMonitor();
  PumpRadioScreen();
}

void PersistAndShowMonitor(const calibration::AffineTransform& transform) {
  calibration::CalibrationRecord record;
  record.profile_id = firmware::domain::profile::kProfileId;
  record.orientation = kOrientation;
  record.schema_version = calibration::kCalibrationSchemaVersion;
  record.transform = transform;
  record.checksum = calibration::ComputeChecksum(record);
  if (!nvs::SaveCalibrationRecord(record)) {
    ESP_LOGE(
        kTag,
        "failed to persist calibration record; recalibration will be required again next boot");
  }

  if (g_app.calibration.has_value()) {
    lv_obj_delete(g_app.calibration->root());
    g_app.calibration.reset();
  }
  g_app.active_transform = transform;
  ShowMonitorScreen();
}

// Polls the touch driver once per loop iteration and drives whichever
// screen is active. Touch-down is edge-triggered (touch_was_pressed) so a
// single physical tap advances the flow exactly once, not once per poll
// while held. A tap anywhere after a rejection retries from target 0,
// rather than requiring a separate control.
void PumpTouch() {
  if (!g_app.board.touch_ready || !g_app.calibration.has_value()) {
    return;
  }

  calibration::RawTouchSample sample;
  const bool pressed = g_app.board.touch.ReadRaw(sample);
  const bool edge = pressed && !g_app.touch_was_pressed;
  g_app.touch_was_pressed = pressed;
  if (!edge) {
    return;
  }

  // Logged once per press during calibration, with the raw reading, so a tap
  // that gets no response can be traced from the serial monitor.
  ESP_LOGI(kTag, "touch-down: raw_x=%ld raw_y=%ld stage=%d target=%d",
           static_cast<long>(sample.raw_x), static_cast<long>(sample.raw_y),
           static_cast<int>(g_app.calibration->stage()), g_app.calibration->current_target_index());

  if (g_app.calibration->stage() == ui_calibration::CalibrationFlow::Stage::kRejected) {
    g_app.calibration->Reset();
    return;
  }

  g_app.calibration->SubmitRawSample(sample);
  if (g_app.calibration->stage() == ui_calibration::CalibrationFlow::Stage::kAccepted) {
    PersistAndShowMonitor(*g_app.calibration->transform());
  }
}

// firmware/ui/lv_conf.h sets LV_TICK_CUSTOM 0, which means LVGL supplies no
// tick source of its own: the app must give it one via lv_tick_set_cb(),
// or lv_timer_handler()'s internal refresh-period timer never sees real
// elapsed time and the display stalls after its first draw (this is the
// exact ESP32 wrapper LVGL's own porting docs recommend: see
// docs/porting/tick.rst in the vendored lvgl source).
uint32_t TickGetMs() { return static_cast<uint32_t>(esp_timer_get_time() / 1000); }

}  // namespace

extern "C" void app_main(void) {
  // An unsupported profile geometry must fail clearly rather than boot
  // into an unvalidated layout.
  if (!firmware::domain::ValidateActiveProfile()) {
    abort();
  }

  lv_init();
  lv_tick_set_cb(TickGetMs);

  // F08a's capacity probe reports this task's stack low-water mark under
  // "main" -- there is no separate display/UI task to register: LVGL's
  // timer handler and all touch polling run inline in this same app_main
  // loop (see the for(;;) loop below), not on a dedicated FreeRTOS task.
  firmware::platform::esp32::capacity::RegisterTask("main", xTaskGetCurrentTaskHandle());

  g_app.diagnostic_state = board::InitBoard(g_app.board);
  // Asynchronous: creates the radio and HCI tasks and returns. WiFi/BLE bring-up
  // happens on the radio task and a failure there faults that radio only.
  radio::StartRadio();

  // lv_indev_create() binds the new device to lv_display_get_default() at
  // the moment it's called -- created before InitBoard() (which is where
  // the real lv_display_t comes from, deep inside display::InitDisplay())
  // permanently bound the indev to no display at all. LVGL logs a warning
  // for exactly this ("no display was created so far"), but LV_USE_LOG 0
  // in firmware/ui/lv_conf.h silently swallows it, which is why this went
  // unnoticed until physical testing showed the recalibrate button's
  // LV_EVENT_CLICKED (and even LV_EVENT_PRESSED) never firing despite
  // confirmed real touches. Must run after InitBoard() succeeds.
  if (g_app.board.touch_ready) {
    lv_indev_t* indev = lv_indev_create();
    lv_indev_set_type(indev, LV_INDEV_TYPE_POINTER);
    lv_indev_set_read_cb(indev, TouchIndevReadCb);
  }

  ESP_LOGI(kTag, "profile=%s build=%s reset_reason=%s", g_app.diagnostic_state.profile_id.c_str(),
           g_app.diagnostic_state.build_identity.c_str(),
           firmware::domain::ToString(g_app.diagnostic_state.reset_reason));

  // F07 evidence: board_init.cpp's DiagnosticState.peripherals is normally
  // only ever seen on the diagnostic screen itself; logging it too means
  // LED/audio/microSD/battery/button results from the boot-time probe are
  // captured in UART evidence without needing a photo of that screen.
  for (const auto& peripheral : g_app.diagnostic_state.peripherals) {
    ESP_LOGI(kTag, "peripheral: %s present=%d detail=\"%s\"", peripheral.name.c_str(),
             peripheral.present, peripheral.detail.c_str());
  }

  if (g_app.board.display == nullptr) {
    ESP_LOGE(kTag, "display init failed; running headless (UART diagnostics and dev console only)");
  } else {
    lv_obj_t* screen = lv_display_get_screen_active(g_app.board.display);

    if (!firmware::domain::profile::kTouchCalibrateOnFirstStart) {
      // The profile's screen has no calibratable touch: skip calibration and
      // land on the monitor. Touch is never armed, so recalibration and the
      // settings panel stay out of reach.
      ESP_LOGI(kTag, "boot: profile has no calibratable touch; showing monitor screen");
      ShowMonitorScreen();
    } else {
      calibration::CalibrationRecord stored;
      const bool have_valid_calibration =
          g_app.board.touch_ready &&
          nvs::LoadCalibrationRecord(stored, firmware::domain::profile::kProfileId, kOrientation,
                                     calibration::kCalibrationSchemaVersion);

      if (have_valid_calibration) {
        ESP_LOGI(kTag, "boot: showing monitor screen (valid stored calibration)");
        g_app.active_transform = stored.transform;
        ShowMonitorScreen();
      } else if (!g_app.board.touch_ready) {
        // The profile expects touch but it failed to initialise: calibration
        // can never advance, so show diagnostics.
        ESP_LOGI(kTag, "boot: touch init failed; showing diagnostic screen");
        ShowDiagnosticScreen();
      } else {
        ESP_LOGI(kTag, "boot: entering guided calibration (no valid stored record)");
        g_app.calibration.emplace(screen);
      }
    }
  }

  // Bit-banged touch polling happens once per loop iteration, not inside
  // LVGL's own timer/input-device framework (see PumpTouch's comment), so
  // it must never be starved by a long vTaskDelay. lv_timer_handler()
  // returns LV_NO_TIMER_READY (0xFFFFFFFF) once nothing is due to redraw
  // soon -- unclamped, pdMS_TO_TICKS() of that turns into an effectively
  // infinite delay, silently stalling touch polling the moment the screen
  // finishes its first render and goes idle. Clamp to a small bound so the
  // loop always stays touch-responsive regardless of what LVGL reports.
  constexpr uint32_t kMaxLoopSleepMs = 20;
  for (;;) {
    radio::load_test::NoteLoopPass();
    PumpTouch();
    PumpCpuReplay();
    PumpRadio();
    PumpLink();
    firmware::platform::esp32::capacity::ServeLvglSample();
    const uint32_t due_ms = lv_timer_handler();
    vTaskDelay(firmware::domain::LoopSleepTicks(due_ms, kMaxLoopSleepMs, portTICK_PERIOD_MS));
  }
}
