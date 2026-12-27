// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <cstdint>
#include <initializer_list>
#include <vector>

#include "firmware/domain/observation_event.hpp"

// Scripted HCI LE Advertising Report packets for the ble-observation scenario.
// Every address is invented.
namespace simulator::fixtures {

using Bytes = std::vector<uint8_t>;

struct Advertisement {
  firmware::domain::MacAddress address{};  // HCI order, least significant first
  uint8_t address_type = 0;
  Bytes data{};
  int8_t rssi = -60;
  uint8_t event_type = 0;
};

inline Bytes Join(std::initializer_list<Bytes> parts) {
  Bytes out;
  for (const Bytes& part : parts) out.insert(out.end(), part.begin(), part.end());
  return out;
}

inline Bytes Structure(uint8_t type, const Bytes& value) {
  return Join({{static_cast<uint8_t>(value.size() + 1), type}, value});
}

inline Bytes Packet(const std::vector<Advertisement>& reports) {
  Bytes packet{4, 0x3e, 0, 2, static_cast<uint8_t>(reports.size())};
  for (const Advertisement& report : reports) {
    packet.push_back(report.event_type);
    packet.push_back(report.address_type);
    packet.insert(packet.end(), report.address.begin(), report.address.end());
    packet.push_back(static_cast<uint8_t>(report.data.size()));
    packet.insert(packet.end(), report.data.begin(), report.data.end());
    packet.push_back(static_cast<uint8_t>(report.rssi));
  }
  packet[2] = static_cast<uint8_t>(packet.size() - 3);
  return packet;
}

inline const Bytes kFlags = Structure(0x01, {0x06});
inline const Bytes kIBeacon =
    Structure(0xff, {0x4c, 0x00, 0x02, 0x15, 0xf7, 0x82, 0x6d, 0xa6, 0x4f, 0xa2, 0x4e, 0x98, 0x80,
                     0x24, 0xbc, 0x5b, 0x71, 0xe0, 0x89, 0x3e, 0x00, 0x0a, 0x00, 0x2a, 0xc5});
inline const Bytes kEddystoneUid =
    Join({Structure(0x03, {0xaa, 0xfe}),
          Structure(0x16, {0xaa, 0xfe, 0x00, 0xee, 1,  2,  3,  4,  5,  6,
                           7,    8,    9,    10,   11, 12, 13, 14, 15, 16})});
inline const Bytes kEddystoneUrl = Structure(0x16, {0xaa, 0xfe, 0x10, 0xee, 0x03, 'e', 'x', 0x07});
inline const Bytes kEddystoneTlm =
    Structure(0x16, {0xaa, 0xfe, 0x20, 0, 0x0b, 0xb8, 0x17, 0, 0, 0, 0, 1, 0, 0, 0, 2});
inline const Bytes kEddystoneShort = Structure(0x16, {0xaa, 0xfe, 0x00, 0xee});
inline const Bytes kFindMyPattern = Structure(0xff, {0x4c, 0x00, 0x12, 0x02, 0x00, 0x00});
// Apple's company ID with another type byte: no label.
inline const Bytes kAppleNearMiss = Structure(0xff, {0x4c, 0x00, 0x13, 0x02, 0x00, 0x00});
inline const Bytes kFiveUuids =
    Structure(0x03, {0x0a, 0x18, 0x0f, 0x18, 0x10, 0x18, 0x12, 0x18, 0x13, 0x18});
inline const Bytes kTruncatedStructure{9, 0xff, 0x4c};

}  // namespace simulator::fixtures
