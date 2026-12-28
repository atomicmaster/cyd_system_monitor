// SPDX-License-Identifier: Apache-2.0
#include "radio_driver.hpp"

#include <algorithm>
#include <limits>

#include "esp_random.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "load_test.hpp"

namespace firmware::platform::esp32::radio {

namespace {

constexpr uint64_t kTickUs = 1'000'000ULL / configTICK_RATE_HZ;

// The radio task is the only writer.
void StoreMax(std::atomic<uint32_t>& max, uint32_t value) {
  if (value > max.load(std::memory_order_relaxed)) max.store(value, std::memory_order_relaxed);
}

}  // namespace

void Esp32RadioDriver::InitReceivers() {
  accumulator_.SeedIndex(esp_random());
  gate_.SetDrainTask(xTaskGetCurrentTaskHandle(), kDrainNotifyBit);
  Store(wifi_init_ok_, wifi_init_code_, wifi_.Init());
  Store(ble_init_ok_, ble_init_code_, ble_.Init());
}

uint64_t Esp32RadioDriver::NowUs() { return static_cast<uint64_t>(esp_timer_get_time()); }

void Esp32RadioDriver::BeginWindow(uint32_t window_id, uint32_t config_generation,
                                   uint64_t start_us, uint64_t deadline_us) {
  accumulator_.Begin(window_radio_, window_id, config_generation);
  window_labels_.Reset();
  window_drain_us_ = 0;
  hci_overflow_ = hci_.rx_overflow();
  settle_timed_out_ = false;
  gate_.BeginWindow(window_radio_, window_id, start_us, deadline_us);
  load_test::WindowOpened(window_radio_);
}

void Esp32RadioDriver::EndWindow() {
  load_test::WindowClosing();
  // Packets that arrived in time may still wait for the HCI worker. The gate
  // checks arrival times, so holding it open meanwhile admits nothing newer.
  if (window_radio_ == domain::Radio::kBle && !hci_.SettleReceived()) {
    settle_timed_out_ = true;
    settle_timeouts_.fetch_add(1, std::memory_order_relaxed);
  }
  gate_.EndWindow();
}

domain::DriverResult Esp32RadioDriver::StartWifi(uint8_t channel) {
  window_radio_ = domain::Radio::kWifi;
  return wifi_.Start(channel);
}

domain::DriverResult Esp32RadioDriver::StopWifi() { return wifi_.Stop(); }

domain::DriverResult Esp32RadioDriver::StartBle() {
  window_radio_ = domain::Radio::kBle;
  return ble_.Start();
}

domain::DriverResult Esp32RadioDriver::StopBle() { return ble_.Stop(); }

domain::DriverResult Esp32RadioDriver::TakeWindowFault() {
  // Only the Bluetooth controller reports breaking on its own.
  return window_radio_ == domain::Radio::kBle ? ble_.TakeWindowFault() : domain::DriverResult{};
}

domain::WakeReason Esp32RadioDriver::WaitUntilUs(uint64_t deadline_us) {
  for (;;) {
    TickType_t ticks = portMAX_DELAY;
    if (deadline_us != std::numeric_limits<uint64_t>::max()) {
      const uint64_t now_us = NowUs();
      if (now_us >= deadline_us) return domain::WakeReason::kDeadline;
      // Rounded up, so the wait is never shorter than asked (the runner re-checks the clock).
      ticks =
          static_cast<TickType_t>(std::min<uint64_t>((deadline_us - now_us + kTickUs - 1) / kTickUs,
                                                     std::numeric_limits<uint32_t>::max() - 1));
    }
    uint32_t bits = 0;
    // Both bits are cleared as the wait returns, and both are acted on below.
    if (xTaskNotifyWait(0, kControlNotifyBit | kDrainNotifyBit, &bits, ticks) != pdTRUE) {
      return domain::WakeReason::kDeadline;
    }
    if ((bits & kDrainNotifyBit) != 0) {
      live_drains_.fetch_add(1, std::memory_order_relaxed);
      Drain();
    }
    if ((bits & kControlNotifyBit) != 0) return domain::WakeReason::kControl;
    if ((bits & kDrainNotifyBit) == 0) return domain::WakeReason::kDeadline;
  }
}

void Esp32RadioDriver::Drain() {
  const load_test::Timed timed_stage(load_test::Stage::kRadioTask);
  const uint64_t begin_us = NowUs();
  gate_.Drain(accumulator_, window_labels_);
  const auto took_us = static_cast<uint32_t>(NowUs() - begin_us);
  window_drain_us_ += took_us;
  StoreMax(drain_max_us_, took_us);
  StoreMax(drain_window_max_us_, window_drain_us_);
}

// The runner bailed out of a wait whose clock did not move: let other tasks run.
void Esp32RadioDriver::Yield() { vTaskDelay(1); }

void Esp32RadioDriver::DrainEvents() { Drain(); }

uint32_t Esp32RadioDriver::TakeDrops(uint32_t window_id) { return gate_.TakeDrops(window_id); }

uint32_t Esp32RadioDriver::TakeUnattributed() { return gate_.TakeUnattributed(); }

void Esp32RadioDriver::FinalizeWindow(const domain::WindowReport& report) {
  const load_test::Timed timed_stage(load_test::Stage::kRadioTask);
  const uint64_t begin_us = NowUs();
  // Packets the VHCI callback could not buffer hold an unknown number of reports.
  if (window_radio_ == domain::Radio::kBle && hci_.rx_overflow() != hci_overflow_) {
    accumulator_.MarkLoss(domain::LossKind::kHciPacket, 0);
  }
  if (settle_timed_out_ || gate_.late() > 0) accumulator_.MarkLoss(domain::LossKind::kLate, 0);
  tables_.Replay(accumulator_, report, window_labels_);
  accumulator_.Discard();  // eligible or not, nothing carries into the next window
  StoreMax(finalize_max_us_, static_cast<uint32_t>(NowUs() - begin_us));
}

Esp32RadioDriver::ReceiveCounters Esp32RadioDriver::counters() const {
  const auto load = [](const std::atomic<uint32_t>& value) {
    return value.load(std::memory_order_relaxed);
  };
  ReceiveCounters counters;
  counters.ring_drops = static_cast<uint32_t>(
      std::min<uint64_t>(gate_.ring_drops_total(), std::numeric_limits<uint32_t>::max()));
  counters.ring_peak = gate_.ring_peak();
  counters.live_drains = load(live_drains_);
  counters.drain_max_us = load(drain_max_us_);
  counters.drain_window_max_us = load(drain_window_max_us_);
  counters.finalize_max_us = load(finalize_max_us_);
  counters.records = load(tables_.records);
  counters.samples = load(tables_.samples);
  counters.unrecorded = load(tables_.unrecorded);
  counters.ble_details_dropped = tables_.ble_details_dropped();
  counters.label_misses = gate_.label_misses();
  counters.eligible_windows = load(tables_.eligible);
  counters.quiet_windows = load(tables_.quiet);
  counters.misc_frames = gate_.misc_frames();
  counters.late = gate_.counts().late;
  counters.settle_timeouts = load(settle_timeouts_);
  return counters;
}

}  // namespace firmware::platform::esp32::radio
