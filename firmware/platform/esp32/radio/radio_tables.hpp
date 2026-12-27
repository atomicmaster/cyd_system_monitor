// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <atomic>
#include <cstdint>

#include "firmware/domain/ble_observation.hpp"
#include "firmware/domain/label_arena.hpp"
#include "firmware/domain/observation_record.hpp"
#include "firmware/domain/wifi_observation.hpp"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"

namespace firmware::platform::esp32::radio {

// What the WiFi and BLE screens read (TB10, TB11). The radio task feeds it one
// window at a time; the app loop takes bounded copies. One mutex covers both
// tables: the radio task holds it while a window is replayed (a few
// milliseconds at most), the app loop while a copy is made.
class RadioTables final : public domain::RecordConsumer {
 public:
  // Replays one window while holding the lock. `labels` are the window's.
  // Returns whether the window was eligible.
  bool Replay(domain::WindowAccumulator& accumulator, const domain::WindowReport& report,
              const domain::WindowLabels& labels) {
    Lock lock(mutex_);
    labels_ = &labels;
    radio_ = report.window.radio;
    // Without an EndWindow, which only an eligible window reaches, this leaves no trace.
    if (radio_ == domain::Radio::kWifi) {
      wifi_.BeginWindow(report);
    } else {
      ble_.BeginWindow(report);
    }
    const bool eligible = accumulator.Finalize(report, *this);
    labels_ = nullptr;
    return eligible;
  }

  domain::WifiSnapshot Wifi(const domain::WifiQuery& query, uint64_t now_ms,
                            const domain::RadioCoverageView& coverage) const {
    Lock lock(mutex_);
    return wifi_.Snapshot(query, now_ms, coverage);
  }
  domain::BleSnapshot Ble(const domain::BleQuery& query, uint64_t now_ms,
                          const domain::RadioCoverageView& coverage) const {
    Lock lock(mutex_);
    return ble_.Snapshot(query, now_ms, coverage);
  }
  uint32_t ble_details_dropped() const {
    Lock lock(mutex_);
    return ble_.details_dropped();
  }

  // Called by Finalize, inside Replay.
  void OnRecord(const domain::ObservationRecord& record, uint64_t, uint64_t) override {
    const domain::LabelView label = labels_->Get(record.label);
    if (radio_ == domain::Radio::kWifi) {
      wifi_.AddRecord(record, label);
    } else {
      ble_.AddRecord(record, label);
    }
    records.fetch_add(1, std::memory_order_relaxed);
  }
  void OnWindow(const domain::WindowReport&, const domain::WindowTotals& totals,
                bool quiet_ok) override {
    if (radio_ == domain::Radio::kWifi) {
      wifi_.EndWindow(totals, quiet_ok);
    } else {
      ble_.EndWindow(totals, quiet_ok);
    }
    samples.fetch_add(totals.samples, std::memory_order_relaxed);
    unrecorded.fetch_add(totals.unrecorded, std::memory_order_relaxed);
    eligible.fetch_add(1, std::memory_order_relaxed);
    if (quiet_ok) quiet.fetch_add(1, std::memory_order_relaxed);
  }

  // Entries and rates belong to the configuration they were observed under.
  void OnConfiguration(uint32_t) override {
    Lock lock(mutex_);
    wifi_.Reset();
    ble_.Reset();
  }
  // The coverage state already says so on the screens; alert rules will need it.
  void OnFault(domain::Radio) override {}

  // Totals since boot, for the console.
  std::atomic<uint32_t> records{0};
  std::atomic<uint32_t> samples{0};
  std::atomic<uint32_t> unrecorded{0};
  std::atomic<uint32_t> eligible{0};
  std::atomic<uint32_t> quiet{0};

 private:
  class Lock {
   public:
    explicit Lock(SemaphoreHandle_t mutex) : mutex_(mutex) {
      xSemaphoreTake(mutex_, portMAX_DELAY);
    }
    ~Lock() { xSemaphoreGive(mutex_); }
    Lock(const Lock&) = delete;
    Lock& operator=(const Lock&) = delete;

   private:
    SemaphoreHandle_t mutex_;
  };

  // A mutex, not a spinlock: a copy sorts up to 128 entries. It inherits
  // priority, so the app loop cannot hold the radio task up behind other work.
  StaticSemaphore_t mutex_storage_;
  SemaphoreHandle_t mutex_ = xSemaphoreCreateMutexStatic(&mutex_storage_);
  domain::WifiTable wifi_;
  domain::BleTable ble_;
  // Of the window being replayed.
  const domain::WindowLabels* labels_ = nullptr;
  domain::Radio radio_ = domain::Radio::kWifi;
};

}  // namespace firmware::platform::esp32::radio
