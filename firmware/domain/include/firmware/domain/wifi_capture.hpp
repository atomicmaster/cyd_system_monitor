// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <cstdint>

namespace firmware::domain {

// What the WiFi receiver is asked to deliver, as the ESP-IDF promiscuous filter
// bits. They are written out here so a host test can pin them; wifi_monitor.cpp
// asserts at compile time that they are the SDK's own values.
inline constexpr uint32_t kPromiscuousManagement = 1u << 0;
inline constexpr uint32_t kPromiscuousControl = 1u << 1;
inline constexpr uint32_t kPromiscuousData = 1u << 2;
inline constexpr uint32_t kPromiscuousFcsFail = 1u << 6;

// Never kPromiscuousFcsFail: a damaged frame is not evidence.
inline constexpr uint32_t kPromiscuousFilter =
    kPromiscuousManagement | kPromiscuousControl | kPromiscuousData;
// Every control subtype the receiver can filter (bits 23 to 31).
inline constexpr uint32_t kPromiscuousControlFilter = 0xff800000u;

// `rx_state` is the driver's receive status. Only 0 says that the frame check
// sequence was verified; no other value is read as valid.
constexpr bool FcsValid(uint32_t rx_state) { return rx_state == 0; }

}  // namespace firmware::domain
