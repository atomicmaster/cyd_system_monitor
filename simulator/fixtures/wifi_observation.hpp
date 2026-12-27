// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

#include "firmware/domain/observation_event.hpp"

// Raw 802.11 frames, without their FCS, for the wifi-observation scenario. The
// addresses are locally administered and the names invented.
namespace simulator::fixtures {

using Frame = std::vector<uint8_t>;

inline firmware::domain::MacAddress Station(uint8_t n) { return {0x02, 0, 0, 0, 0, n}; }
inline const firmware::domain::MacAddress kBroadcast{0xff, 0xff, 0xff, 0xff, 0xff, 0xff};

inline Frame Addresses(Frame frame, std::initializer_list<firmware::domain::MacAddress> list) {
  for (const auto& address : list) frame.insert(frame.end(), address.begin(), address.end());
  return frame;
}

// A three-address management or data header. `flags` is the second byte.
inline Frame Header(uint8_t frame_control, uint8_t flags, const firmware::domain::MacAddress& a1,
                    const firmware::domain::MacAddress& a2,
                    const firmware::domain::MacAddress& a3) {
  Frame frame = Addresses({frame_control, flags, 0, 0}, {a1, a2, a3});
  frame.insert(frame.end(), 2, 0);  // sequence control
  return frame;
}

inline Frame Ssid(const std::string& name) {
  Frame element{0, static_cast<uint8_t>(name.size())};
  element.insert(element.end(), name.begin(), name.end());
  return element;
}

inline Frame Described(uint8_t frame_control, uint8_t bssid, const Frame& elements) {
  Frame frame = Header(frame_control, 0, kBroadcast, Station(bssid), Station(bssid));
  frame.insert(frame.end(), 12, 0);  // timestamp, interval, capability
  frame.insert(frame.end(), elements.begin(), elements.end());
  return frame;
}
inline Frame Beacon(uint8_t bssid, const Frame& elements) {
  return Described(0x80, bssid, elements);
}
inline Frame ProbeResponse(uint8_t bssid, const Frame& elements) {
  return Described(0x50, bssid, elements);
}
inline Frame ProbeRequest(uint8_t station) {
  return Header(0x40, 0, kBroadcast, Station(station), kBroadcast);
}
inline Frame Deauth(uint8_t to, uint8_t bssid) {
  Frame frame = Header(0xc0, 0, Station(to), Station(bssid), Station(bssid));
  frame.insert(frame.end(), {7, 0});  // reason
  return frame;
}
// QoS data from a station to its access point.
inline Frame DataUp(uint8_t station, uint8_t bssid) {
  Frame frame = Header(0x88, 0x01, Station(bssid), Station(station), Station(bssid));
  frame.insert(frame.end(), 2, 0);  // QoS control
  return frame;
}
inline Frame DataDown(uint8_t bssid, uint8_t station) {
  return Header(0x08, 0x02, Station(station), Station(bssid), Station(bssid));
}
// `bandwidth` sets the transmitter's group bit, as a wide-channel RTS does.
inline Frame Rts(uint8_t to, uint8_t from, bool bandwidth = false) {
  Frame frame = Addresses({0xb4, 0, 0, 0}, {Station(to), Station(from)});
  if (bandwidth) frame[10] |= 0x01;
  return frame;
}
inline Frame Ack(uint8_t to) { return Addresses({0xd4, 0, 0, 0}, {Station(to)}); }

}  // namespace simulator::fixtures
