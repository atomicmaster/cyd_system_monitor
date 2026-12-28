// SPDX-License-Identifier: Apache-2.0
#include "wifi_monitor.hpp"

#include <algorithm>
#include <cstdint>

#include "esp_event.h"
#include "esp_log.h"
#include "esp_netif.h"
#include "esp_timer.h"
#include "esp_wifi.h"
#include "firmware/domain/wifi_capture.hpp"
#include "load_test.hpp"

namespace firmware::platform::esp32::radio {

namespace {

using domain::DriverResult;
using domain::FaultOp;

static_assert(domain::kPromiscuousManagement == WIFI_PROMIS_FILTER_MASK_MGMT &&
              domain::kPromiscuousControl == WIFI_PROMIS_FILTER_MASK_CTRL &&
              domain::kPromiscuousData == WIFI_PROMIS_FILTER_MASK_DATA &&
              domain::kPromiscuousFcsFail == WIFI_PROMIS_FILTER_MASK_FCSFAIL &&
              domain::kPromiscuousControlFilter == WIFI_PROMIS_CTRL_FILTER_MASK_ALL);

WifiMonitor* g_monitor = nullptr;

// The promiscuous callback has no context argument, so it reaches the monitor
// through a file-scope pointer set by Init.
void PacketCallback(void* buffer, wifi_promiscuous_pkt_type_t type) {
  WifiMonitor::OnPacket(buffer, static_cast<int>(type));
}

// Airtime of one 2.4 GHz PPDU in microseconds, from its length and PHY data.
// False when that data is not understood: the estimate is then left out.
bool EstimateAirtimeUs(const wifi_pkt_rx_ctrl_t& rx, uint32_t length, uint16_t& airtime_us) {
  constexpr uint32_t kSignalExtensionUs = 6;  // ERP-OFDM and HT at 2.4 GHz
  uint32_t us = 0;
  if (rx.sig_mode == 0) {
    const unsigned rate = rx.rate;
    if (rate <= 3 || (rate >= 5 && rate <= 7)) {
      // DSSS and CCK, in units of 500 kbit/s; codes 5-7 use the short preamble.
      constexpr uint8_t kRate[4] = {2, 4, 11, 22};
      const uint32_t preamble_us = rate <= 3 ? 192 : 96;
      us = preamble_us + (length * 16 + kRate[rate & 3] - 1) / kRate[rate & 3];
    } else if (rate >= 8 && rate <= 15) {
      // OFDM: data bits per 4 us symbol for 48, 24, 12, 6, 54, 36, 18, 9 Mbit/s.
      constexpr uint16_t kBits[8] = {192, 96, 48, 24, 216, 144, 72, 36};
      const uint32_t bits = kBits[rate - 8];
      us = 20 + 4 * ((16 + 8 * length + 6 + bits - 1) / bits) + kSignalExtensionUs;
    } else {
      return false;
    }
  } else if (rx.sig_mode == 1) {
    // One spatial stream only. STBC, LDPC and A-MPDU subframes (which share a
    // preamble) are not estimated.
    if (rx.mcs > 7 || rx.stbc != 0 || rx.fec_coding != 0 || rx.aggregation != 0) return false;
    constexpr uint16_t kBits20[8] = {26, 52, 78, 104, 156, 208, 234, 260};
    constexpr uint16_t kBits40[8] = {54, 108, 162, 216, 324, 432, 486, 540};
    const uint32_t bits = rx.cwb != 0 ? kBits40[rx.mcs] : kBits20[rx.mcs];
    const uint32_t symbols = (16 + 8 * length + 6 + bits - 1) / bits;
    const uint32_t data_us = rx.sgi != 0 ? (symbols * 36 + 9) / 10 : symbols * 4;
    us = 36 + data_us + kSignalExtensionUs;  // mixed-format preamble
  } else {
    return false;
  }
  airtime_us = static_cast<uint16_t>(std::min<uint32_t>(us, UINT16_MAX));
  return true;
}

}  // namespace

void WifiMonitor::OnPacket(void* buffer, int type) {
  if (g_monitor == nullptr || buffer == nullptr) return;
  const load_test::Timed timed_stage(load_test::Stage::kWifiCallback);
  ObservationGate& gate = g_monitor->gate_;
  if (type != WIFI_PKT_MGMT && type != WIFI_PKT_CTRL && type != WIFI_PKT_DATA) {
    gate.CountMisc();  // no payload to parse
    return;
  }
  const auto* packet = static_cast<const wifi_promiscuous_pkt_t*>(buffer);
  const auto arrival_us = static_cast<uint64_t>(esp_timer_get_time());
  const size_t length = packet->rx_ctrl.sig_len;  // includes the FCS
  const uint8_t* payload = packet->payload;
  const bool fcs_valid = domain::FcsValid(packet->rx_ctrl.rx_state);
  uint16_t airtime_us = 0;
  const bool timed = EstimateAirtimeUs(packet->rx_ctrl, static_cast<uint32_t>(length), airtime_us);

  domain::ObservationSample sample;
  domain::LabelView ssid;
  switch (domain::ParseWifiFrame(payload, length, length, fcs_valid, sample, ssid)) {
    case domain::ParseResult::kCountOnly:
      gate.OfferCountOnly(domain::Radio::kWifi, arrival_us, (payload[0] >> 2) & 0x3, timed,
                          airtime_us);
      return;
    case domain::ParseResult::kRejected:
      // Nothing the parser half-filled is kept, only that a frame was malformed.
      sample = {};
      ssid = {};
      sample.length = static_cast<uint16_t>(length);
      if (length > 0) {
        sample.frame_class = static_cast<uint8_t>(((payload[0] >> 2) & 0x3) << 4 | payload[0] >> 4);
      }
      sample.flags = domain::kSampleMalformed | (fcs_valid ? domain::kSampleFcsValid : 0);
      break;
    case domain::ParseResult::kSample:
      break;
  }
  sample.rssi = static_cast<int8_t>(packet->rx_ctrl.rssi);
  sample.flags |= domain::kSampleRssi;
  if (timed) {
    sample.airtime_us = airtime_us;
    sample.flags |= domain::kSampleAirtime;
  }
  gate.Offer(domain::Radio::kWifi, arrival_us, sample, ssid);
}

DriverResult WifiMonitor::Init() {
  g_monitor = this;
  // The driver logs two INFO lines per window (ic_enable_sniffer and
  // ic_disable_sniffer), about five lines a second. Our own fw.* tags are untouched.
  esp_log_level_set("wifi", ESP_LOG_WARN);
  esp_err_t err = esp_netif_init();
  if (err == ESP_OK) {
    err = esp_event_loop_create_default();
    if (err == ESP_ERR_INVALID_STATE) err = ESP_OK;  // someone else already made it
  }
  if (err == ESP_OK) {
    wifi_init_config_t config = WIFI_INIT_CONFIG_DEFAULT();
    err = esp_wifi_init(&config);
  }
  if (err == ESP_OK) err = esp_wifi_set_storage(WIFI_STORAGE_RAM);
  if (err == ESP_OK) err = esp_wifi_set_mode(WIFI_MODE_NULL);
  if (err == ESP_OK) err = esp_wifi_start();
  if (err == ESP_OK) {
    wifi_promiscuous_filter_t filter = {.filter_mask = domain::kPromiscuousFilter};
    err = esp_wifi_set_promiscuous_filter(&filter);
  }
  if (err == ESP_OK) {
    wifi_promiscuous_filter_t filter = {.filter_mask = domain::kPromiscuousControlFilter};
    err = esp_wifi_set_promiscuous_ctrl_filter(&filter);
  }
  if (err == ESP_OK) {
    err = esp_wifi_set_promiscuous_rx_cb(PacketCallback);
  }
  init_result_ = err == ESP_OK ? DriverResult{} : DriverResult{false, FaultOp::kInit, err};
  return init_result_;
}

DriverResult WifiMonitor::Start(uint8_t channel) {
  if (!init_result_.ok) return init_result_;
  // Receive is gated by the observation window, which opens after this returns,
  // so frames heard while the channel settles are counted outside-window.
  esp_err_t err = esp_wifi_set_promiscuous(true);
  if (err != ESP_OK) return {false, FaultOp::kStart, err};
  err = esp_wifi_set_channel(channel, WIFI_SECOND_CHAN_NONE);
  if (err != ESP_OK) return {false, FaultOp::kSetChannel, err};
  uint8_t primary = 0;
  wifi_second_chan_t secondary = WIFI_SECOND_CHAN_NONE;
  err = esp_wifi_get_channel(&primary, &secondary);
  if (err != ESP_OK) return {false, FaultOp::kSetChannel, err};
  if (primary != channel) return {false, FaultOp::kSetChannel, kCodeChannelMismatchBase + primary};
  return {};
}

DriverResult WifiMonitor::Stop() {
  if (!init_result_.ok) return {};
  const esp_err_t err = esp_wifi_set_promiscuous(false);
  if (err != ESP_OK) return {false, FaultOp::kStop, err};
  return {};
}

}  // namespace firmware::platform::esp32::radio
