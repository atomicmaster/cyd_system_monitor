// SPDX-License-Identifier: Apache-2.0
#include "ble_scanner.hpp"

#include <utility>

namespace firmware::platform::esp32::radio {

namespace {

using domain::DriverResult;
using domain::FaultOp;

// HCI status Command Disallowed.
constexpr uint8_t kHciCommandDisallowed = 0x0c;

}  // namespace

bool BleScanner::StartTransport() {
  transport_started_ = transport_.Start(&BleScanner::OnReport, this);
  return transport_started_;
}

DriverResult BleScanner::Init() {
  if (!transport_started_) {
    init_result_ = {false, FaultOp::kInit, ESP_ERR_NO_MEM};
    return init_result_;
  }
  const esp_err_t err = transport_.BringUp();
  init_result_ = err == ESP_OK ? DriverResult{} : DriverResult{false, FaultOp::kInit, err};
  return init_result_;
}

DriverResult BleScanner::Failed(FaultOp op, int32_t code) { return {false, op, code}; }

DriverResult BleScanner::Map(const CommandResult& result, FaultOp op) {
  switch (result.code) {
    case CommandResult::Code::kCompleted:
      return {};
    case CommandResult::Code::kRejected:
      return Failed(FaultOp::kHciRejected, result.detail);
    case CommandResult::Code::kTimedOut:
      return Failed(FaultOp::kHciTimeout, 0);
    case CommandResult::Code::kUnavailable:
      return Failed(op, kCodeNotIssuedBase + result.detail);
    case CommandResult::Code::kNeedsReset:
      return Failed(op, kCodeControllerReset);
  }
  return Failed(op, -1);
}

bool BleScanner::RecoverController() {
  switch (transport_.Recover()) {
    case HciTransport::Recovery::kRecovered:
      scanning_ = false;
      init_result_ = {};
      return true;
    case HciTransport::Recovery::kCycledNotBooted:
      scanning_ = false;
      init_result_ = {false, FaultOp::kInit, kCodeControllerReset};
      return false;
    case HciTransport::Recovery::kNotCycled:
      init_result_ = {false, FaultOp::kInit, kCodeControllerReset};
      return false;
  }
  return false;
}

DriverResult BleScanner::SetScan(bool enable) {
  domain::hci::Options options;
  options.enable = enable;
  const CommandResult result = transport_.Execute(domain::hci::Command::kLeSetScanEnable, options,
                                                  HciTransport::kCommandTimeoutUs);
  // Whether a scan is running is only known to have changed once the packet was
  // actually sent: a command that never left leaves the state as it was.
  if (enable && result.sent) scanning_ = true;
  if (!enable) {
    if (result.code == CommandResult::Code::kCompleted) {
      scanning_ = false;
    } else if (result.code == CommandResult::Code::kRejected &&
               result.detail == kHciCommandDisallowed) {
      // Disabling a scan that is not running: it is off, which is what was asked.
      // Nobody else turns it off, so it did not scan for all of the window.
      stop_already_off_.fetch_add(1, std::memory_order_relaxed);
      scanning_ = false;
      window_fault_ = Map(result, FaultOp::kStop);
      return {};
    }
  }
  if (result.code == CommandResult::Code::kNeedsReset) {
    // The window is lost either way; recovering now leaves the next one clean.
    RecoverController();
    if (!enable) window_fault_ = Map(result, FaultOp::kStop);
  }
  return Map(result, enable ? FaultOp::kStart : FaultOp::kStop);
}

DriverResult BleScanner::Start() {
  window_fault_ = {};
  if (!init_result_.ok) return init_result_;
  uint8_t hardware_error = 0;
  if (transport_.TakeHardwareError(&hardware_error)) {
    // The controller said it is broken: reset it and lose this window.
    if (!RecoverController()) return init_result_;
    return Failed(FaultOp::kHardwareError, hardware_error);
  }
  const DriverResult result = SetScan(true);
  if (!init_result_.ok) return init_result_;  // the controller could not be recovered
  return result;
}

DriverResult BleScanner::Stop() {
  if (!scanning_) return {};
  // While a scan may be running Stop keeps failing, so the runner stays closed
  // and keeps retrying: first the disable command, then a controller cycle.
  // This holds even when the radio is latched failed.
  const DriverResult disabled = SetScan(false);
  if (!scanning_) return {};
  RecoverController();
  if (!scanning_) {
    window_fault_ = disabled.ok ? Failed(FaultOp::kStop, kCodeControllerReset) : disabled;
    return {};
  }
  return disabled.ok ? Failed(FaultOp::kStop, kCodeControllerReset) : disabled;
}

DriverResult BleScanner::TakeWindowFault() {
  uint8_t hardware_error = 0;
  if (transport_.TakeHardwareError(&hardware_error)) {
    // Even if stopping already took a reset: which came first is not known.
    RecoverController();
    window_fault_ = Failed(FaultOp::kHardwareError, hardware_error);
  }
  return std::exchange(window_fault_, {});
}

void BleScanner::OnReport(const domain::hci::Report& report, uint64_t arrival_us, void* context) {
  auto* self = static_cast<BleScanner*>(context);
  const domain::AdvertisementFields fields =
      domain::ParseAdvertisement(report.data, report.data_length);
  domain::ObservationSample sample;
  sample.length = report.data_length;
  sample.transmitter = report.address;
  sample.frame_class = static_cast<uint8_t>(report.address_type << 4 | (report.event_type & 0x0f));
  sample.flags = domain::kSampleTransmitter;
  if (fields.malformed) sample.flags |= domain::kSampleMalformed;
  constexpr int8_t kRssiUnavailable = 127;
  if (report.rssi != kRssiUnavailable) {
    sample.rssi = report.rssi;
    sample.flags |= domain::kSampleRssi;
  }
  self->gate_.Offer(domain::Radio::kBle, arrival_us, sample, fields.name);
}

}  // namespace firmware::platform::esp32::radio
