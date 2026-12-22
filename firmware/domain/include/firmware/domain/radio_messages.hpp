// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <cassert>
#include <cstddef>
#include <cstdint>
#include <string>
#include <type_traits>

#include "firmware/domain/coverage.hpp"

namespace firmware::domain {

// What the radio task tells the app loop. Every message is fixed-size and
// trivially copyable, so it crosses a task queue by value with no allocation.
// The app loop feeds kWindowReport to CoverageLedger::Record, kFault and
// kFaultCleared to SetFault/ClearFault (text from FaultText), and keeps the
// kConfigApplied configuration for MakeCoverageView.

// The driver step that failed.
enum class FaultOp : uint8_t {
  kInit,
  kStart,
  kStop,
  kSetChannel,
  kHciTimeout,
  kHciRejected,
  kReportQueueOverflow,
  kHardwareError,  // an HCI Hardware Error event; code is its HCI status
};

// Short reason for CoverageLedger::SetFault, e.g. "start (-258)"; the code is
// omitted when zero.
std::string FaultText(FaultOp op, int32_t code);

enum class RadioMessageKind : uint8_t {
  kWindowStarted,  // the receiver is on; the report follows when the window ends
  kWindowReport,
  kFault,
  kFaultCleared,
  kConfigApplied,
};

// The channel plan is at most one entry per channel 1-14.
inline constexpr size_t kMaxPlanChannels = kMaxWifiChannel;

struct WindowStartedMessage {
  uint32_t window_id = 0;
  uint32_t config_generation = 0;
  Radio radio = Radio::kWifi;
  uint8_t channel = 0;  // 0 for BLE
  uint64_t rx_start_ms = 0;
  uint32_t planned_ms = 0;
};

struct FaultMessage {
  Radio radio = Radio::kWifi;
  FaultOp op = FaultOp::kStart;
  int32_t code = 0;  // driver-specific error code
  // The receiver would not stop: it may be on even if the operator turned it off.
  bool receiver_on = false;
};

// The effective configuration the radio task applied, as plain data.
struct ConfigAppliedMessage {
  uint32_t config_generation = 0;
  bool wifi_enabled = true;
  bool ble_enabled = true;
  uint8_t channel_count = 0;
  uint8_t channels[kMaxPlanChannels] = {};
  uint32_t wifi_dwell_ms = kDefaultWifiDwellMs;
  uint32_t ble_window_ms = kDefaultBleWindowMs;
};

// A tagged union: a message holds the payload of one kind only, built by a
// factory and read through the accessor that matches kind(). Reading any other
// payload is a programming error and asserts. The app loop's queue holds 32 of
// these, so the size is bounded below.
class RadioMessage {
 public:
  // kFaultCleared for WiFi, so a receive buffer holds a harmless message.
  RadioMessage() = default;

  static RadioMessage WindowStarted(const WindowStartedMessage& started);
  static RadioMessage WindowReported(const WindowReport& report);
  static RadioMessage Fault(Radio radio, FaultOp op, int32_t code, bool receiver_on = false);
  static RadioMessage FaultCleared(Radio radio);
  static RadioMessage ConfigApplied(const ConfigAppliedMessage& config);

  RadioMessageKind kind() const { return kind_; }

  const WindowStartedMessage& started() const {
    assert(kind_ == RadioMessageKind::kWindowStarted);
    return payload_.started;
  }
  const WindowReport& report() const {
    assert(kind_ == RadioMessageKind::kWindowReport);
    return payload_.report;
  }
  const FaultMessage& fault() const {
    assert(kind_ == RadioMessageKind::kFault);
    return payload_.fault;
  }
  Radio cleared_radio() const {
    assert(kind_ == RadioMessageKind::kFaultCleared);
    return payload_.cleared_radio;
  }
  const ConfigAppliedMessage& config() const {
    assert(kind_ == RadioMessageKind::kConfigApplied);
    return payload_.config;
  }

 private:
  // One constructor per member, so the member that is written is the one whose
  // lifetime has started.
  union Payload {
    Payload() : cleared_radio(Radio::kWifi) {}
    explicit Payload(Radio radio) : cleared_radio(radio) {}
    explicit Payload(const WindowStartedMessage& value) : started(value) {}
    explicit Payload(const WindowReport& value) : report(value) {}
    explicit Payload(const FaultMessage& value) : fault(value) {}
    explicit Payload(const ConfigAppliedMessage& value) : config(value) {}

    Radio cleared_radio;           // kFaultCleared
    WindowStartedMessage started;  // kWindowStarted
    WindowReport report;           // kWindowReport
    FaultMessage fault;            // kFault
    ConfigAppliedMessage config;   // kConfigApplied
  };

  RadioMessage(RadioMessageKind kind, const Payload& payload) : kind_(kind), payload_(payload) {}

  RadioMessageKind kind_ = RadioMessageKind::kFaultCleared;
  Payload payload_;
};

static_assert(std::is_trivially_copyable_v<RadioMessage>, "messages cross a task queue by value");
static_assert(sizeof(RadioMessage) <= 64, "the message queue's memory is budgeted");

// kConfigApplied <-> ObservationConfig. ToConfigApplied normalises first, so
// the message always carries an effective plan of at most 14 channels.
ConfigAppliedMessage ToConfigApplied(uint32_t config_generation, const ObservationConfig& config);
ObservationConfig ToObservationConfig(const ConfigAppliedMessage& message);

}  // namespace firmware::domain
