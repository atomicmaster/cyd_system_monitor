// SPDX-License-Identifier: Apache-2.0
// Extraction for the receive callbacks (TB10, TB11): one bounded pass over
// bytes that are only valid during the callback. No allocation, no copies of
// frame bodies; labels are returned as views into the caller's packet.
#include <algorithm>
#include <cstring>

#include "firmware/domain/observation_record.hpp"

namespace firmware::domain {
namespace {

constexpr size_t kFcsBytes = 4;

// 802.11 frame control: types, and the flags of its second byte.
constexpr uint8_t kManagement = 0, kControl = 1, kData = 2;
constexpr uint8_t kToDs = 0x01, kFromDs = 0x02, kRetryBit = 0x08, kOrderBit = 0x80;

constexpr size_t kAddress1 = 4, kAddress2 = 10, kAddress3 = 16, kSequence = 22;
constexpr size_t kShortControlHeader = 10;  // frame control, duration, one address
constexpr size_t kControlHeader = 16;       // with the transmitter
constexpr size_t kThreeAddressHeader = 24;
constexpr size_t kHtControlBytes = 4;

constexpr uint8_t kProbeResponse = 5, kBeacon = 8;
constexpr size_t kBeaconFixedBytes = 12;  // timestamp, interval, capability
constexpr uint8_t kSsidElement = 0;
constexpr size_t kMaxSsid = 32;

constexpr uint8_t kPsPoll = 10, kCts = 12, kAck = 13, kCfEnd = 14, kCfEndAck = 15;

void SetAddress(const uint8_t* from, MacAddress& to, uint8_t flag, ObservationSample& sample) {
  std::memcpy(to.data(), from, to.size());
  sample.flags |= flag;
}

// Trigger, beamforming report poll, NDP announcement, block ack request and
// block ack, PS-Poll, RTS and CF-End carry a transmitter after the receiver.
bool HasTransmitter(uint8_t subtype) {
  constexpr uint16_t kMask = (1u << 2) | (1u << 4) | (1u << 5) | (1u << 8) | (1u << 9) |
                             (1u << kPsPoll) | (1u << 11) | (1u << kCfEnd) | (1u << kCfEndAck);
  return ((kMask >> subtype) & 1u) != 0;
}

// Looks for the SSID among the elements of a beacon or probe response. `body` is
// the body's length on air and `readable` the part of it that was captured. Only
// what contradicts the on-air length is malformed; a short capture is not.
void FindSsid(const uint8_t* elements, size_t readable, size_t body, ObservationSample& sample,
              LabelView& ssid) {
  LabelView found;
  size_t at = 0;
  while (at < body) {
    if (body - at < 2) break;  // half an element header
    if (readable - at < 2) {
      ssid = found;
      return;
    }
    const uint8_t id = elements[at];
    const size_t length = elements[at + 1];
    if (length > body - at - 2 || (id == kSsidElement && length > kMaxSsid)) break;
    if (length > readable - at - 2) {
      ssid = found;
      return;
    }
    if (id == kSsidElement && found.data == nullptr) {
      found.data = elements + at + 2;
      found.length = static_cast<uint8_t>(length);
      found.hidden =
          std::all_of(found.data, found.data + length, [](uint8_t byte) { return byte == 0; });
    }
    at += 2 + length;
  }
  if (at == body) {
    ssid = found;
  } else {
    sample.flags |= kSampleMalformed;
  }
}

}  // namespace

ParseResult ParseWifiFrame(const uint8_t* frame, size_t captured, size_t on_air, bool fcs_valid,
                           ObservationSample& sample, LabelView& ssid) {
  ssid = {};
  sample.length = 0;
  sample.sequence_control = 0;
  sample.transmitter = {};
  sample.receiver = {};
  sample.bssid = {};
  sample.frame_class = 0;
  sample.flags = 0;

  if (captured < 2 || on_air > UINT16_MAX) return ParseResult::kRejected;
  if ((frame[0] & 0x03) != 0) return ParseResult::kRejected;  // unknown protocol version
  const uint8_t type = (frame[0] >> 2) & 0x03;
  const uint8_t subtype = frame[0] >> 4;
  const uint8_t ds = frame[1] & (kToDs | kFromDs);
  const bool qos = type == kData && (subtype & 0x08) != 0;

  size_t header = kShortControlHeader;  // also the least an extension frame needs
  if (type == kControl) {
    if (HasTransmitter(subtype)) header = kControlHeader;
  } else if (type == kManagement || type == kData) {
    header = kThreeAddressHeader;
    if (type == kData && ds == (kToDs | kFromDs)) header += 6;  // fourth address
    if (qos) header += 2;
    // The order bit announces HT Control in management and QoS data frames only.
    if ((type == kManagement || qos) && (frame[1] & kOrderBit) != 0) header += kHtControlBytes;
  }
  if (captured < header || on_air < header + kFcsBytes) return ParseResult::kRejected;

  sample.length = static_cast<uint16_t>(on_air);
  sample.frame_class = static_cast<uint8_t>(type << 4 | subtype);
  if ((frame[1] & kRetryBit) != 0) sample.flags |= kSampleRetry;
  if (fcs_valid) sample.flags |= kSampleFcsValid;

  if (type == kControl) {
    SetAddress(frame + kAddress1, sample.receiver, kSampleReceiver, sample);
    if (subtype == kCts || subtype == kAck) return ParseResult::kCountOnly;
    if (HasTransmitter(subtype)) {
      SetAddress(frame + kAddress2, sample.transmitter, kSampleTransmitter, sample);
      // A control frame may set the group bit to signal bandwidth.
      sample.transmitter[0] &= 0xfe;
      if (subtype == kPsPoll) {
        SetAddress(frame + kAddress1, sample.bssid, kSampleBssid, sample);
      } else if (subtype == kCfEnd || subtype == kCfEndAck) {
        sample.bssid = sample.transmitter;
        sample.flags |= kSampleBssid;
      }
    }
    return ParseResult::kSample;
  }
  if (type != kManagement && type != kData) return ParseResult::kSample;  // roles unknown

  SetAddress(frame + kAddress1, sample.receiver, kSampleReceiver, sample);
  SetAddress(frame + kAddress2, sample.transmitter, kSampleTransmitter, sample);
  if (type == kManagement || ds == 0) {
    SetAddress(frame + kAddress3, sample.bssid, kSampleBssid, sample);
  } else if (ds == kToDs) {
    SetAddress(frame + kAddress1, sample.bssid, kSampleBssid, sample);
  } else if (ds == kFromDs) {
    SetAddress(frame + kAddress2, sample.bssid, kSampleBssid, sample);
  }
  sample.sequence_control =
      static_cast<uint16_t>(frame[kSequence] | static_cast<uint16_t>(frame[kSequence + 1]) << 8);

  if (type == kManagement && (subtype == kBeacon || subtype == kProbeResponse)) {
    const size_t start = header + kBeaconFixedBytes;
    const size_t end = on_air - kFcsBytes;
    if (end < start) {
      sample.flags |= kSampleMalformed;
    } else if (captured >= start) {
      FindSsid(frame + start, std::min(captured, end) - start, end - start, sample, ssid);
    }
  }
  return ParseResult::kSample;
}

namespace {

constexpr size_t kLegacyDataBytes = 31;

constexpr uint8_t kUuid16Partial = 0x02, kUuid16Complete = 0x03;
constexpr uint8_t kUuid32Partial = 0x04, kUuid32Complete = 0x05;
constexpr uint8_t kUuid128Partial = 0x06, kUuid128Complete = 0x07;
constexpr uint8_t kShortName = 0x08, kCompleteName = 0x09;
constexpr uint8_t kServiceData16 = 0x16, kServiceData32 = 0x20, kServiceData128 = 0x21;
constexpr uint8_t kManufacturerData = 0xff;

constexpr uint16_t kApple = 0x004c, kEddystoneUuid = 0xfeaa;

uint16_t Le16(const uint8_t* at) { return static_cast<uint16_t>(at[0] | at[1] << 8); }

void Keep16(uint16_t uuid, AdvertisementFields& out) {
  if (out.has_uuid16) return;
  out.uuid16 = uuid;
  out.has_uuid16 = true;
}

// One AD structure's value. False when its length does not suit its type.
bool DecodeStructure(uint8_t type, const uint8_t* value, size_t length, AdvertisementFields& out,
                     bool& complete_name) {
  using Format = AdvertisementFields::Format;
  switch (type) {
    case kUuid16Partial:
    case kUuid16Complete:
      if (length % 2 != 0) return false;
      if (length != 0) Keep16(Le16(value), out);
      out.uuid_count = static_cast<uint8_t>(out.uuid_count + length / 2);
      return true;
    case kUuid32Partial:
    case kUuid32Complete:
      if (length % 4 != 0) return false;
      out.uuid_count = static_cast<uint8_t>(out.uuid_count + length / 4);
      return true;
    case kUuid128Partial:
    case kUuid128Complete:
      if (length % 16 != 0) return false;
      out.uuid_count = static_cast<uint8_t>(out.uuid_count + length / 16);
      return true;
    case kShortName:
    case kCompleteName:
      if (length != 0 && (out.name.data == nullptr || (type == kCompleteName && !complete_name))) {
        out.name.data = value;
        out.name.length = static_cast<uint8_t>(length);
        complete_name = type == kCompleteName;
      }
      return true;
    case kServiceData16: {
      if (length < 2) return false;
      const uint16_t uuid = Le16(value);
      Keep16(uuid, out);
      ++out.uuid_count;
      // UUID and frame type; a frame body too short to decode stays Eddystone.
      if (out.format == Format::kNone && uuid == kEddystoneUuid && length >= 3) {
        out.format = Format::kEddystone;
      }
      return true;
    }
    case kServiceData32:
    case kServiceData128:
      if (length < (type == kServiceData32 ? 4u : 16u)) return false;
      ++out.uuid_count;
      return true;
    case kManufacturerData: {
      if (length < 2) return false;
      const uint16_t company = Le16(value);
      if (!out.has_company) {
        out.company = company;
        out.has_company = true;
      }
      if (out.format != Format::kNone || company != kApple || length < 4) return true;
      if (value[2] == 0x02 && value[3] == 0x15 && length >= 25) {
        out.format = Format::kIBeacon;
      } else if (value[2] == 0x12 && value[3] <= length - 4) {
        out.format = Format::kFindMyPattern;
      }
      return true;
    }
    default:
      return true;
  }
}

}  // namespace

AdvertisementFields ParseAdvertisement(const uint8_t* data, size_t length) {
  AdvertisementFields out;
  bool complete_name = false;
  bool valid = length <= kLegacyDataBytes;
  for (size_t at = 0; valid && at < length;) {
    const size_t size = data[at];  // the type byte and the value
    if (size == 0) break;
    valid = size <= length - at - 1 &&
            DecodeStructure(data[at + 1], data + at + 2, size - 1, out, complete_name);
    at += 1 + size;
  }
  if (valid) return out;
  // Nothing from a malformed advertisement is trustworthy enough to show.
  AdvertisementFields rejected;
  rejected.malformed = true;
  return rejected;
}

}  // namespace firmware::domain
