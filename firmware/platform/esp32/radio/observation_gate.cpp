// SPDX-License-Identifier: Apache-2.0
#include "observation_gate.hpp"

namespace firmware::platform::esp32::radio {

namespace {

using domain::ObservationSample;
using domain::Radio;

size_t Index(Radio radio) { return radio == Radio::kWifi ? 0 : 1; }

uint32_t SaturatingAdd(uint32_t a, uint32_t b) { return b > UINT32_MAX - a ? UINT32_MAX : a + b; }

}  // namespace

void ObservationGate::SetDrainTask(TaskHandle_t task, uint32_t bit) {
  portENTER_CRITICAL(&mux_);
  drain_task_ = task;
  drain_bit_ = bit;
  portEXIT_CRITICAL(&mux_);
}

void ObservationGate::BeginWindow(Radio radio, uint32_t window_id, uint64_t start_us,
                                  uint64_t deadline_us) {
  portENTER_CRITICAL(&mux_);
  window_.Open(radio, start_us, deadline_us);
  window_id_ = window_id;
  for (size_t type = 0; type < 4; ++type) {
    count_only_[type] = 0;
    count_only_airtime_us_[type] = 0;
    count_only_untimed_[type] = 0;
  }
  drain_requested_ = false;
  if (ring_.size() == 0) labels_.Reset();
  portEXIT_CRITICAL(&mux_);
}

void ObservationGate::EndWindow() {
  portENTER_CRITICAL(&mux_);
  window_.Close();
  portEXIT_CRITICAL(&mux_);
}

bool ObservationGate::Covers(Radio radio, uint64_t arrival_us) {
  const domain::Arrival arrival = window_.Classify(radio, arrival_us);
  if (arrival == domain::Arrival::kInside) return true;
  ++outside_window_[Index(radio)];
  if (arrival == domain::Arrival::kOtherRadio) ++wrong_radio_[Index(radio)];
  if (arrival == domain::Arrival::kLate) ++late_total_;
  return false;
}

bool ObservationGate::Offer(Radio radio, uint64_t arrival_us, ObservationSample sample,
                            const domain::LabelView& label) {
  TaskHandle_t notify = nullptr;
  portENTER_CRITICAL(&mux_);
  const bool accepted = Covers(radio, arrival_us);
  if (accepted) {
    sample.offset_us = static_cast<uint32_t>(arrival_us - window_.start_us());
    sample.label = label.hidden ? domain::kHiddenLabel : domain::kNoLabel;
    if (label.length > 0 && !label.hidden) {
      sample.label = labels_.Add(label.data, label.length);
      if (sample.label == domain::kNoLabel) {
        label_misses_.fetch_add(1, std::memory_order_relaxed);
      }
    }
    // Nested spinlock: the ring's own, always taken inside this one.
    OpenWindowKey::window_id = window_id_;
    ring_.Push(sample);
    const size_t waiting = ring_.size();
    if (waiting > ring_peak_.load(std::memory_order_relaxed)) {
      ring_peak_.store(static_cast<uint32_t>(waiting), std::memory_order_relaxed);
    }
    if (waiting >= kDrainThreshold && !drain_requested_) {
      drain_requested_ = true;
      notify = drain_task_;
    }
  }
  const uint32_t bit = drain_bit_;
  portEXIT_CRITICAL(&mux_);
  if (notify != nullptr) xTaskNotify(notify, bit, eSetBits);
  return accepted;
}

bool ObservationGate::OfferCountOnly(Radio radio, uint64_t arrival_us, uint8_t frame_type,
                                     bool timed, uint32_t airtime_us) {
  portENTER_CRITICAL(&mux_);
  const bool accepted = Covers(radio, arrival_us);
  if (accepted) {
    const size_t type = frame_type & 0x3;
    ++count_only_[type];
    if (timed) {
      count_only_airtime_us_[type] = SaturatingAdd(count_only_airtime_us_[type], airtime_us);
    } else {
      ++count_only_untimed_[type];
    }
  }
  portEXIT_CRITICAL(&mux_);
  return accepted;
}

void ObservationGate::Drain(domain::WindowAccumulator& accumulator, domain::WindowLabels& labels) {
  portENTER_CRITICAL(&mux_);
  drain_requested_ = false;  // before popping, so a later crossing notifies again
  const size_t index = Index(window_.radio());
  portEXIT_CRITICAL(&mux_);

  ObservationSample batch[kDrainBatch];
  // A full ring plus what arrives while draining. Bounded: under a flood the
  // next push asks again.
  constexpr size_t kMaxBatches = kRingSamples / kDrainBatch + 4;
  for (size_t round = 0; round < kMaxBatches; ++round) {
    const size_t count = ring_.PopBatch(batch, kDrainBatch);
    if (count == 0) break;
    for (size_t i = 0; i < count; ++i) {
      ObservationSample& sample = batch[i];
      if (sample.label < domain::kHiddenLabel) {
        // Entries stay put until this task resets the arena.
        const domain::LabelView label = labels_.Get(sample.label);
        sample.label = labels.Intern(label.data, label.length);
        if (sample.label == domain::kNoLabel) {
          label_misses_.fetch_add(1, std::memory_order_relaxed);
        }
      }
      accumulator.Add(sample);
    }
    drained_[index].fetch_add(static_cast<uint32_t>(count), std::memory_order_relaxed);
  }

  uint32_t counted[4];
  uint32_t airtime_us[4];
  uint32_t untimed[4];
  portENTER_CRITICAL(&mux_);
  for (size_t type = 0; type < 4; ++type) {
    counted[type] = count_only_[type];
    airtime_us[type] = count_only_airtime_us_[type];
    untimed[type] = count_only_untimed_[type];
    count_only_[type] = 0;
    count_only_airtime_us_[type] = 0;
    count_only_untimed_[type] = 0;
  }
  if (ring_.size() == 0) labels_.Reset();  // no queued sample refers to it
  portEXIT_CRITICAL(&mux_);
  for (size_t type = 0; type < 4; ++type) {
    if (counted[type] > 0) {
      accumulator.AddCountOnly(static_cast<uint8_t>(type), counted[type], airtime_us[type],
                               untimed[type]);
    }
  }
}

uint32_t ObservationGate::late() const {
  portENTER_CRITICAL(&mux_);
  const uint32_t late = window_.late();
  portEXIT_CRITICAL(&mux_);
  return late;
}

uint32_t ObservationGate::TakeDrops(uint32_t window_id) { return ring_.TakeDrops(window_id); }

uint32_t ObservationGate::TakeUnattributed() {
  const uint32_t taken = ring_.TakeUnattributed();
  unattributed_drops_.fetch_add(taken, std::memory_order_relaxed);
  return taken;
}

ObservationGate::Counts ObservationGate::counts() const {
  Counts counts;
  portENTER_CRITICAL(&mux_);
  counts.late = late_total_;
  for (size_t i = 0; i < 2; ++i) {
    counts.outside_window[i] = outside_window_[i];
    counts.wrong_radio[i] = wrong_radio_[i];
  }
  portEXIT_CRITICAL(&mux_);
  for (size_t i = 0; i < 2; ++i) counts.drained[i] = drained_[i].load(std::memory_order_relaxed);
  counts.unattributed_drops = unattributed_drops_.load(std::memory_order_relaxed);
  return counts;
}

uint64_t ObservationGate::ring_drops_total() const { return ring_.dropped(); }

}  // namespace firmware::platform::esp32::radio
