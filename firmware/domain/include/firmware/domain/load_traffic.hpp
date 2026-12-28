// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <span>
#include <string_view>

namespace firmware::domain::load {

// Made-up packets for the radio load test (TB10, TB11). They exist in memory
// only and are handed to the receive code as if they had been received; nothing
// is ever transmitted. Every address is locally administered (WiFi) or random
// (BLE), and every SSID says what it is.

// How many different BSSs, stations and advertisers take turns. kKnown fills
// each 64-entry table and stays; with kStrangers almost every packet of a window
// has an address the tables do not hold, so each one evicts an entry.
inline constexpr uint32_t kKnown = 64;
inline constexpr uint32_t kStrangers = 4096;

inline constexpr size_t kMaxWifiBytes = 224;
inline constexpr uint32_t kReportsPerPacket = 4;
inline constexpr size_t kMaxBlePacketBytes = 5 + kReportsPerPacket * (10 + 31);

// Appends within `out`; the caller's buffers are sized for the largest packet.
class PacketWriter {
 public:
  explicit PacketWriter(std::span<uint8_t> out) : out_(out) {}
  void Byte(uint32_t value) {
    if (size_ < out_.size()) out_[size_++] = static_cast<uint8_t>(value);
  }
  void Fill(size_t count, uint8_t value) {
    while (count-- > 0) Byte(value);
  }
  template <typename Bytes>
  void Append(const Bytes& bytes) {
    for (const auto byte : bytes) Byte(static_cast<uint8_t>(byte));
  }
  // An information element or AD-like filler of `length` value bytes.
  void Element(uint8_t id, uint8_t length) {
    Byte(id);
    Byte(length);
    Fill(length, 0x11);
  }
  size_t size() const { return size_; }

 private:
  std::span<uint8_t> out_;
  size_t size_ = 0;
};

inline std::array<uint8_t, 6> LoadBssid(uint32_t index) {
  return {0x02, 'L', 'B', 0, static_cast<uint8_t>(index >> 8), static_cast<uint8_t>(index)};
}
inline std::array<uint8_t, 6> LoadStation(uint32_t index) {
  return {0x02, 'L', 'S', 0, static_cast<uint8_t>(index >> 8), static_cast<uint8_t>(index)};
}

// Frame `n` of the WiFi load; returns its length including four FCS bytes. Of
// every ten frames two are beacons with a 32-byte SSID, one is an ACK, one an
// RTS, one a probe request and five are QoS data, so 500 frames/s carry 100
// SSIDs/s of the longest kind.
inline size_t WriteWifiFrame(uint32_t n, uint32_t population, std::span<uint8_t> out) {
  constexpr std::array<uint8_t, 6> kBroadcast{0xff, 0xff, 0xff, 0xff, 0xff, 0xff};
  constexpr size_t kFcsBytes = 4;
  const uint32_t slot = n % 10;
  PacketWriter frame(out);
  if (slot == 0 || slot == 5) {
    const uint32_t index = (n / 10 * 2 + (slot == 5 ? 1 : 0)) % population;
    constexpr std::string_view kSsid = "CYD load test synthetic BSS ";
    static_assert(kSsid.size() == 28);
    frame.Append(std::array<uint8_t, 4>{0x80, 0, 0, 0});
    frame.Append(kBroadcast);
    frame.Append(LoadBssid(index));
    frame.Append(LoadBssid(index));
    frame.Fill(2 + 12, 0);  // sequence control, timestamp, interval, capabilities
    frame.Byte(0);
    frame.Byte(32);
    frame.Append(kSsid);
    for (uint32_t divisor = 1000; divisor != 0; divisor /= 10) {
      frame.Byte('0' + index / divisor % 10);
    }
    // The elements an ordinary access point sends, for a walk of real length.
    frame.Element(1, 8);
    frame.Element(3, 1);
    frame.Element(5, 4);
    frame.Element(48, 20);
    frame.Element(45, 26);
    frame.Element(61, 22);
    frame.Element(221, 24);
  } else if (slot == 1) {
    frame.Append(std::array<uint8_t, 4>{0xd4, 0, 0, 0});  // ACK: a receiver only
    frame.Append(LoadStation(n % population));
  } else {
    const uint32_t turn = slot < 5 ? slot - 2 : slot - 3;  // 0..6
    const uint32_t index = (n / 10 * 7 + turn) % population;
    if (slot == 2) {
      frame.Append(std::array<uint8_t, 4>{0xb4, 0, 0, 0});  // RTS
      frame.Append(LoadBssid(index));
      frame.Append(LoadStation(index));
    } else if (slot == 3) {
      frame.Append(std::array<uint8_t, 4>{0x40, 0, 0, 0});  // probe request
      frame.Append(kBroadcast);
      frame.Append(LoadStation(index));
      frame.Append(kBroadcast);
      frame.Fill(2, 0);
      frame.Element(0, 0);
      frame.Element(1, 8);
    } else {
      frame.Append(std::array<uint8_t, 4>{0x88, 0x01, 0, 0});  // QoS data to the BSS
      frame.Append(LoadBssid(index));
      frame.Append(LoadStation(index));
      frame.Append(kBroadcast);
      frame.Fill(2 + 2 + 90, 0);
    }
  }
  frame.Fill(kFcsBytes, 0);
  return frame.size();
}

// One H4 LE Advertising Report event with kReportsPerPacket reports, the first
// of them number `first`; returns its length. Advertisers take turns being an
// iBeacon, one with four 16-bit UUIDs and two with company data only.
inline size_t WriteBlePacket(uint32_t first, uint32_t population, std::span<uint8_t> out) {
  PacketWriter packet(out);
  packet.Append(std::array<uint8_t, 5>{0x04, 0x3e, 0, 0x02, kReportsPerPacket});
  for (uint32_t i = 0; i < kReportsPerPacket; ++i) {
    const uint32_t index = (first + i) % population;
    std::array<uint8_t, 31> data;
    PacketWriter ad(data);
    ad.Append(std::array<uint8_t, 3>{2, 0x01, 0x06});
    switch (index % 4) {
      case 0:
        ad.Append(std::array<uint8_t, 6>{26, 0xff, 0x4c, 0x00, 0x02, 0x15});
        ad.Fill(16, 0xa5);
        ad.Append(std::array<uint8_t, 5>{0, 1, static_cast<uint8_t>(index >> 8),
                                         static_cast<uint8_t>(index), 0xc5});
        break;
      case 1:
        ad.Append(std::array<uint8_t, 2>{9, 0x03});
        for (uint32_t uuid = 0; uuid < 4; ++uuid) {
          ad.Byte(index % kKnown);
          ad.Byte(0xf0 + uuid);
        }
        break;
      default:
        ad.Append(std::array<uint8_t, 4>{27, 0xff, 0xff, 0xff});  // the ID reserved for tests
        ad.Fill(24, 0x22);
        break;
    }
    packet.Append(std::array<uint8_t, 8>{0x00, 0x01, static_cast<uint8_t>(index),
                                         static_cast<uint8_t>(index >> 8), 0, 'L', 'T', 0xc0});
    packet.Byte(static_cast<uint32_t>(ad.size()));
    packet.Append(std::span<const uint8_t>(data.data(), ad.size()));
    packet.Byte(static_cast<uint8_t>(-40 - static_cast<int>(index % 40)));
  }
  if (packet.size() > 3) out[2] = static_cast<uint8_t>(packet.size() - 3);
  return packet.size();
}

}  // namespace firmware::domain::load
