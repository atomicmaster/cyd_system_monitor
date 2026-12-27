// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <atomic>
#include <cstddef>
#include <cstdint>

#include "firmware/domain/coverage.hpp"
#include "firmware/domain/event_ring.hpp"
#include "firmware/domain/label_arena.hpp"
#include "firmware/domain/observation_record.hpp"
#include "firmware/domain/receive_window.hpp"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "port_lock.hpp"

namespace firmware::platform::esp32::radio {

// What the receive callbacks and the radio task share: the open-window record,
// one sample ring for both radios, its label arena and the counts of short
// control frames. A callback offers a sample; it is kept only if a window of its
// own radio is open and its arrival lies in [start, deadline]. Anything else is
// counted as outside-window (RadioDriver window contract).
//
// The window check and the append happen in one critical section, so once
// EndWindow returns nothing can enter for that window. Every window ends with a
// drain, so what the ring holds always belongs to the latest window.
class ObservationGate {
 public:
  static constexpr size_t kRingSamples = 48;
  // Waiting samples at which the radio task is asked to drain.
  static constexpr size_t kDrainThreshold = 16;
  // Samples moved per PopBatch; bounds the stack used while draining.
  static constexpr size_t kDrainBatch = 8;
  static constexpr size_t kRingLabelBytes = 512;

  // The first two arrays are indexed by domain::Radio (and EventProtocol).
  struct Counts {
    uint32_t outside_window[2] = {};  // late arrivals included
    uint32_t late = 0;                // subset: arrived in time, processed after the close
    uint32_t wrong_radio[2] = {};  // subset of outside_window: a window of the other radio was open
    uint32_t drained[2] = {};      // samples folded by the radio task
    uint32_t unattributed_drops = 0;  // drops taken without a window of their own
  };

  // The task to notify with `bit` when a drain is due. Call before receiving.
  void SetDrainTask(TaskHandle_t task, uint32_t bit);

  void BeginWindow(domain::Radio radio, uint32_t window_id, uint64_t start_us,
                   uint64_t deadline_us);
  void EndWindow();

  // Callback side (tasks, not ISRs). Each returns whether it was inside a
  // window. Offer fills offset_us and label.
  bool Offer(domain::Radio radio, uint64_t arrival_us, domain::ObservationSample sample,
             const domain::LabelView& label);
  // A short control frame (ACK, CTS): counted, no ring slot. `timed` is false
  // when its airtime could not be estimated.
  bool OfferCountOnly(domain::Radio radio, uint64_t arrival_us, uint8_t frame_type, bool timed,
                      uint32_t airtime_us);
  // A frame of a kind that is not parsed at all (WIFI_PKT_MISC).
  void CountMisc() { misc_.fetch_add(1, std::memory_order_relaxed); }

  // Radio task side: folds every queued sample (bounded batches) and the
  // control-frame counts into `accumulator`, moving labels to `labels`.
  void Drain(domain::WindowAccumulator& accumulator, domain::WindowLabels& labels);
  // Packets of the window that just closed that were processed too late for it.
  uint32_t late() const;
  uint32_t TakeDrops(uint32_t window_id);
  uint32_t TakeUnattributed();

  Counts counts() const;
  uint64_t ring_drops_total() const;
  uint32_t ring_peak() const { return ring_peak_.load(std::memory_order_relaxed); }
  uint32_t misc_frames() const { return misc_.load(std::memory_order_relaxed); }
  uint32_t label_misses() const { return label_misses_.load(std::memory_order_relaxed); }

 private:
  // Samples carry no window ID: a drop is charged to the window that is open
  // while pushing. Set and read inside mux_ only; there is one gate.
  struct OpenWindowKey {
    static inline uint32_t window_id = 0;
    uint32_t operator()(const domain::ObservationSample&) const { return window_id; }
  };

  // Whether a window of `radio` covers `arrival_us`; counts it if not. Holds mux_.
  bool Covers(domain::Radio radio, uint64_t arrival_us);

  mutable portMUX_TYPE mux_ = portMUX_INITIALIZER_UNLOCKED;
  domain::ReceiveWindow window_;
  uint32_t window_id_ = 0;
  uint32_t outside_window_[2] = {};
  uint32_t wrong_radio_[2] = {};
  uint32_t late_total_ = 0;
  uint32_t count_only_[4] = {};  // by WiFi frame type, since the last drain
  uint32_t count_only_airtime_us_[4] = {};
  uint32_t count_only_untimed_[4] = {};
  bool drain_requested_ = false;
  domain::EventRing<domain::ObservationSample, kRingSamples, PortMuxLock, OpenWindowKey> ring_;
  domain::LabelArena<kRingLabelBytes> labels_;
  TaskHandle_t drain_task_ = nullptr;
  uint32_t drain_bit_ = 0;
  // Read by the console.
  std::atomic<uint32_t> drained_[2] = {};
  std::atomic<uint32_t> unattributed_drops_{0};
  std::atomic<uint32_t> ring_peak_{0};
  std::atomic<uint32_t> misc_{0};
  std::atomic<uint32_t> label_misses_{0};
};

}  // namespace firmware::platform::esp32::radio
