// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <atomic>
#include <cstdint>

#include "ble_scanner.hpp"
#include "firmware/domain/radio_runner.hpp"
#include "hci_transport.hpp"
#include "observation_gate.hpp"
#include "wifi_monitor.hpp"

namespace firmware::platform::esp32::radio {

// The ESP32 implementation of the domain RadioDriver seam. It owns the receive
// paths (WiFi promiscuous, BLE over VHCI) and the observation gate. All
// RadioDriver methods are called from the radio task only.
class Esp32RadioDriver final : public domain::RadioDriver {
 public:
  // Notification bit that ControlSource enqueueing sets on the radio task.
  static constexpr uint32_t kControlNotifyBit = 1u << 0;
  // Set by the gate when samples are waiting; WaitUntilUs handles it itself.
  static constexpr uint32_t kDrainNotifyBit = 1u << 1;

  // Totals since boot for the console; each is read on its own.
  struct ReceiveCounters {
    uint32_t ring_drops = 0;
    uint32_t ring_peak = 0;  // deepest ring fill
    uint32_t live_drains = 0;
    uint32_t drain_max_us = 0;         // longest single drain, live or at close
    uint32_t drain_window_max_us = 0;  // most drain time within one window
    uint32_t finalize_max_us = 0;
    uint32_t records = 0;     // replayed, of eligible windows
    uint32_t samples = 0;     // folded, of eligible windows
    uint32_t unrecorded = 0;  // of those, past the record capacity
    uint32_t label_misses = 0;
    uint32_t eligible_windows = 0;
    uint32_t quiet_windows = 0;
    uint32_t misc_frames = 0;      // WIFI_PKT_MISC, rejected
    uint32_t late = 0;             // arrived in a window, processed after its close
    uint32_t settle_timeouts = 0;  // BLE windows closed before the HCI worker caught up
  };

  Esp32RadioDriver() : wifi_(gate_), ble_(hci_, gate_) {}

  // Allocates the HCI buffers and starts the HCI worker; returns at once.
  bool StartWorkers() { return ble_.StartTransport(); }
  TaskHandle_t hci_worker() const { return hci_.worker(); }

  // Brings both receivers up, one after the other (their PHY bring-up must not
  // overlap). A failure faults only that radio, at its first window.
  void InitReceivers();

  uint64_t NowUs() override;
  void BeginWindow(uint32_t window_id, uint32_t config_generation, uint64_t start_us,
                   uint64_t deadline_us) override;
  void EndWindow() override;
  domain::DriverResult StartWifi(uint8_t channel) override;
  domain::DriverResult StopWifi() override;
  domain::DriverResult StartBle() override;
  domain::DriverResult StopBle() override;
  domain::DriverResult TakeWindowFault() override;
  domain::WakeReason WaitUntilUs(uint64_t deadline_us) override;
  void Yield() override;
  void DrainEvents() override;
  uint32_t TakeDrops(uint32_t window_id) override;
  uint32_t TakeUnattributed() override;
  void FinalizeWindow(const domain::WindowReport& report) override;
  void ConfigurationChanged(uint32_t generation) override { consumer_.OnConfiguration(generation); }
  void RadioFaulted(domain::Radio radio) override { consumer_.OnFault(radio); }

  ReceiveCounters counters() const;
  const ObservationGate& gate() const { return gate_; }
  const HciTransport& hci() const { return hci_; }
  // The bring-up results, readable from other tasks (the console).
  domain::DriverResult wifi_init() const { return Load(wifi_init_ok_, wifi_init_code_); }
  domain::DriverResult ble_init() const { return Load(ble_init_ok_, ble_init_code_); }
  uint32_t scan_stop_already_off() const { return ble_.stop_already_off(); }

 private:
  // Counts what a window replays; rule code takes this place later.
  class CountingConsumer final : public domain::RecordConsumer {
   public:
    void OnRecord(const domain::ObservationRecord&, uint64_t, uint64_t) override {
      records.fetch_add(1, std::memory_order_relaxed);
    }
    void OnWindow(const domain::WindowReport&, const domain::WindowTotals& totals,
                  bool quiet_ok) override {
      samples.fetch_add(totals.samples, std::memory_order_relaxed);
      unrecorded.fetch_add(totals.unrecorded, std::memory_order_relaxed);
      eligible.fetch_add(1, std::memory_order_relaxed);
      if (quiet_ok) quiet.fetch_add(1, std::memory_order_relaxed);
    }
    void OnConfiguration(uint32_t) override {}
    void OnFault(domain::Radio) override {}
    std::atomic<uint32_t> records{0};
    std::atomic<uint32_t> samples{0};
    std::atomic<uint32_t> unrecorded{0};
    std::atomic<uint32_t> eligible{0};
    std::atomic<uint32_t> quiet{0};
  };

  void Drain();

  ObservationGate gate_;
  // Radio task only.
  domain::WindowAccumulator accumulator_;
  domain::WindowLabels window_labels_;
  CountingConsumer consumer_;
  uint32_t window_drain_us_ = 0;
  bool settle_timed_out_ = false;  // the closing BLE window's
  uint32_t hci_overflow_ = 0;      // the transport's count when the window began
  // Written by the radio task, read by the console.
  std::atomic<uint32_t> live_drains_{0};
  std::atomic<uint32_t> drain_max_us_{0};
  std::atomic<uint32_t> drain_window_max_us_{0};
  std::atomic<uint32_t> finalize_max_us_{0};
  std::atomic<uint32_t> settle_timeouts_{0};
  HciTransport hci_;
  WifiMonitor wifi_;
  BleScanner ble_;
  domain::Radio window_radio_ = domain::Radio::kWifi;  // the receiver Start* last turned on
  static domain::DriverResult Load(const std::atomic<bool>& ok, const std::atomic<int32_t>& code) {
    return ok.load(std::memory_order_acquire)
               ? domain::DriverResult{}
               : domain::DriverResult{false, domain::FaultOp::kInit,
                                      code.load(std::memory_order_relaxed)};
  }
  static void Store(std::atomic<bool>& ok, std::atomic<int32_t>& code,
                    const domain::DriverResult& result) {
    code.store(result.code, std::memory_order_relaxed);
    ok.store(result.ok, std::memory_order_release);
  }

  std::atomic<bool> wifi_init_ok_{false};
  std::atomic<int32_t> wifi_init_code_{0};
  std::atomic<bool> ble_init_ok_{false};
  std::atomic<int32_t> ble_init_code_{0};
};

}  // namespace firmware::platform::esp32::radio
