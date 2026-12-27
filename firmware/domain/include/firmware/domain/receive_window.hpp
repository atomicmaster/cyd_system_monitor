// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <cstdint>

#include "firmware/domain/coverage.hpp"

namespace firmware::domain {

// Where an arrival falls relative to the current receive window.
enum class Arrival : uint8_t {
  kInside,
  kLate,        // arrived inside the window, but its processing came after the close
  kOtherRadio,  // a window of the other radio was open
  kOutside,
};

// The rule that decides whether an arrival belongs to a window. It has no lock:
// the platform calls it inside its own critical section.
class ReceiveWindow {
 public:
  void Open(Radio radio, uint64_t start_us, uint64_t deadline_us) {
    radio_ = radio;
    start_us_ = start_us;
    deadline_us_ = deadline_us;
    opened_ = open_ = true;
    late_ = 0;
  }
  void Close() { open_ = false; }

  // Counts late arrivals; every other result leaves the window as it was.
  Arrival Classify(Radio radio, uint64_t arrival_us) {
    if (!opened_ || arrival_us < start_us_ || arrival_us > deadline_us_) return Arrival::kOutside;
    if (radio != radio_) return open_ ? Arrival::kOtherRadio : Arrival::kOutside;
    if (open_) return Arrival::kInside;
    if (late_ != UINT32_MAX) ++late_;
    return Arrival::kLate;
  }

  Radio radio() const { return radio_; }
  uint64_t start_us() const { return start_us_; }
  // Late arrivals of the latest window; Open starts again at 0.
  uint32_t late() const { return late_; }

 private:
  bool opened_ = false;
  bool open_ = false;
  Radio radio_ = Radio::kWifi;
  uint64_t start_us_ = 0;
  uint64_t deadline_us_ = 0;
  uint32_t late_ = 0;
};

// Whether a worker has dealt with every packet received up to some moment. The
// counts are free-running and may wrap: at most 2^31 packets can be in flight.
constexpr bool WorkerCaughtUp(uint32_t settled, uint32_t target) {
  return static_cast<int32_t>(settled - target) >= 0;
}

}  // namespace firmware::domain
