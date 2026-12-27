// SPDX-License-Identifier: Apache-2.0
#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <initializer_list>
#include <memory>
#include <vector>

#include "firmware/domain/observation_record.hpp"

using namespace firmware::domain;

namespace {

int failures = 0;

void Expect(bool condition, const char* what) {
  if (!condition) {
    std::fprintf(stderr, "FAIL: %s\n", what);
    ++failures;
  }
}

using Bytes = std::vector<uint8_t>;

constexpr MacAddress kA1{1, 2, 3, 4, 5, 6};
constexpr MacAddress kA2{11, 12, 13, 14, 15, 16};
constexpr MacAddress kA3{21, 22, 23, 24, 25, 26};
constexpr MacAddress kA4{31, 32, 33, 34, 35, 36};
constexpr MacAddress kNone{};
// The transmitter of control frames: unicast, so the parser leaves it as sent.
constexpr MacAddress kTa{10, 12, 13, 14, 15, 16};

constexpr uint8_t kToDs = 0x01, kFromDs = 0x02, kRetry = 0x08, kOrder = 0x80;
constexpr uint8_t kPresence = kSampleTransmitter | kSampleReceiver | kSampleBssid;

uint8_t Fc(int type, int subtype) { return static_cast<uint8_t>(type << 2 | subtype << 4); }

void Append(Bytes& out, const Bytes& more) { out.insert(out.end(), more.begin(), more.end()); }
void Append(Bytes& out, const MacAddress& mac) { out.insert(out.end(), mac.begin(), mac.end()); }

// A three-address management or data header; `extra` bytes follow it.
Bytes Header(int type, int subtype, uint8_t fc_flags = 0, size_t extra = 0) {
  Bytes f{Fc(type, subtype), fc_flags, 0x3a, 0x01};
  Append(f, kA1);
  Append(f, kA2);
  Append(f, kA3);
  f.push_back(0x34);
  f.push_back(0x12);
  f.insert(f.end(), extra, 0xee);
  return f;
}

Bytes Control(int subtype, size_t length) {
  Bytes f{Fc(1, subtype), 0, 0, 0};
  Append(f, kA1);
  Append(f, kTa);
  f.resize(length);
  return f;
}

struct Parsed {
  ParseResult result = ParseResult::kRejected;
  ObservationSample sample;
  // The label's bytes are copied out, so they outlive the exact-sized buffer.
  bool has_ssid = false;
  bool hidden = false;
  Bytes ssid;
};

// Parses from a heap buffer of exactly `captured` bytes, so that a sanitizer
// catches any over-read.
Parsed Parse(const Bytes& frame, size_t captured, size_t on_air, bool fcs_valid = true) {
  std::unique_ptr<uint8_t[]> buffer(new uint8_t[captured]);
  std::copy_n(frame.begin(), std::min(captured, frame.size()), buffer.get());
  Parsed p;
  LabelView ssid;
  p.result = ParseWifiFrame(buffer.get(), captured, on_air, fcs_valid, p.sample, ssid);
  if (ssid.data != nullptr) {
    p.has_ssid = true;
    p.ssid.assign(ssid.data, ssid.data + ssid.length);
  }
  p.hidden = ssid.hidden;
  return p;
}

Parsed Parse(const Bytes& frame) { return Parse(frame, frame.size(), frame.size() + 4); }

bool Roles(const Parsed& p, const MacAddress& receiver, const MacAddress& transmitter,
           const MacAddress& bssid) {
  const uint8_t flags = static_cast<uint8_t>((receiver != kNone ? kSampleReceiver : 0) |
                                             (transmitter != kNone ? kSampleTransmitter : 0) |
                                             (bssid != kNone ? kSampleBssid : 0));
  return p.sample.receiver == receiver && p.sample.transmitter == transmitter &&
         p.sample.bssid == bssid && (p.sample.flags & kPresence) == flags;
}

bool Malformed(const Parsed& p) { return (p.sample.flags & kSampleMalformed) != 0; }

// Every captured length short of the header is rejected, as is an on-air length
// that cannot hold the header and the FCS.
void CheckBoundaries(const Bytes& frame, size_t header, ParseResult complete, const char* what) {
  for (size_t n = 0; n < header; ++n) {
    Expect(Parse(frame, n, frame.size() + 4).result == ParseResult::kRejected, what);
  }
  Expect(Parse(frame, header, header + 4).result == complete, what);
  for (size_t on_air = 0; on_air < header + 4; ++on_air) {
    Expect(Parse(frame, header, on_air).result == ParseResult::kRejected, what);
  }
}

Bytes Beacon(const Bytes& elements, int subtype = 8, uint8_t fc_flags = 0) {
  Bytes f = Header(0, subtype, fc_flags);
  if ((fc_flags & kOrder) != 0) f.insert(f.end(), 4, 0);
  f.insert(f.end(), 12, 0x55);  // timestamp, interval, capability
  Append(f, elements);
  return f;
}

Bytes Element(uint8_t id, const Bytes& value) {
  Bytes e{id, static_cast<uint8_t>(value.size())};
  Append(e, value);
  return e;
}

Bytes Join(std::initializer_list<Bytes> parts) {
  Bytes out;
  for (const Bytes& part : parts) Append(out, part);
  return out;
}

void WifiRoles() {
  {
    const Parsed p = Parse(Header(0, 12, kRetry));
    Expect(p.result == ParseResult::kSample && Roles(p, kA1, kA2, kA3), "management roles");
    Expect(p.sample.frame_class == 0x0c && (p.sample.flags & kSampleRetry) != 0 &&
               (p.sample.flags & kSampleFcsValid) != 0 && !Malformed(p),
           "deauth class, retry and FCS flags");
    Expect(p.sample.length == 28 && p.sample.sequence_control == 0x1234, "length and sequence");
    const Parsed q = Parse(Header(0, 10), 24, 28, false);
    Expect((q.sample.flags & (kSampleRetry | kSampleFcsValid)) == 0, "neither flag is inferred");
  }
  {
    Expect(Roles(Parse(Header(2, 0)), kA1, kA2, kA3), "data IBSS: A3 is the BSSID");
    Expect(Roles(Parse(Header(2, 0, kToDs)), kA1, kA2, kA1), "data ToDS: A1 is the BSSID");
    Expect(Roles(Parse(Header(2, 0, kFromDs)), kA1, kA2, kA2), "data FromDS: A2 is the BSSID");
    Expect(Parse(Header(2, 0)).sample.frame_class == 0x20, "data class");
  }
  {
    Bytes four = Header(2, 0, kToDs | kFromDs);
    Append(four, kA4);
    Expect(Roles(Parse(four), kA1, kA2, kNone), "four addresses carry no BSSID");
    CheckBoundaries(four, 30, ParseResult::kSample, "four-address header boundaries");

    Bytes qos = Header(2, 8, kToDs | kFromDs);
    Append(qos, kA4);
    qos.insert(qos.end(), 2, 0);
    Expect(Roles(Parse(qos), kA1, kA2, kNone) && Parse(qos).sample.frame_class == 0x28,
           "four-address QoS");
    CheckBoundaries(qos, 32, ParseResult::kSample, "four-address QoS header boundaries");

    Bytes htc = Header(2, 8, kToDs | kFromDs | kOrder);
    htc.resize(36);
    CheckBoundaries(htc, 36, ParseResult::kSample, "four-address QoS HT control boundaries");
  }
  CheckBoundaries(Header(0, 12), 24, ParseResult::kSample, "management header boundaries");
  CheckBoundaries(Header(0, 12, kOrder, 4), 28, ParseResult::kSample, "management HT control");
  CheckBoundaries(Header(2, 0), 24, ParseResult::kSample, "data header boundaries");
  CheckBoundaries(Header(2, 0, kOrder), 24, ParseResult::kSample, "non-QoS order adds nothing");
  CheckBoundaries(Header(2, 8, kToDs, 2), 26, ParseResult::kSample, "QoS header boundaries");
  CheckBoundaries(Header(2, 12, kToDs, 2), 26, ParseResult::kSample, "QoS null boundaries");
  CheckBoundaries(Header(2, 8, kOrder, 6), 30, ParseResult::kSample, "QoS HT control boundaries");
}

void WifiControl() {
  for (const int subtype : {12, 13}) {
    const Bytes f = Control(subtype, 10);
    const Parsed p = Parse(f);
    Expect(p.result == ParseResult::kCountOnly && Roles(p, kA1, kNone, kNone),
           "ACK and CTS are counted only, with no transmitter");
    Expect(p.sample.frame_class == (0x10 | subtype), "counted class");
    CheckBoundaries(f, 10, ParseResult::kCountOnly, "short control boundaries");
  }
  for (const int subtype : {2, 4, 5, 8, 9, 11}) {
    const Bytes f = Control(subtype, 16);
    const Parsed p = Parse(f);
    Expect(p.result == ParseResult::kSample && Roles(p, kA1, kTa, kNone),
           "control with a transmitter is a sample");
    Expect(p.sample.sequence_control == 0, "control frames have no sequence");
    CheckBoundaries(f, 16, ParseResult::kSample, "control boundaries");
  }
  Expect(Roles(Parse(Control(10, 16)), kA1, kTa, kA1), "PS-Poll addresses its BSSID");
  CheckBoundaries(Control(10, 16), 16, ParseResult::kSample, "PS-Poll boundaries");
  for (const int subtype : {14, 15}) {
    Expect(Roles(Parse(Control(subtype, 16)), kA1, kTa, kTa), "CF-End comes from the BSSID");
  }
  for (const int subtype : {0, 1, 3, 6, 7}) {
    const Bytes f = Control(subtype, 10);
    const Parsed p = Parse(f);
    Expect(p.result == ParseResult::kSample && Roles(p, kA1, kNone, kNone),
           "unsupported control keeps only the receiver");
    CheckBoundaries(f, 10, ParseResult::kSample, "unsupported control boundaries");
  }
  // A control frame's transmitter may set its group bit to signal bandwidth.
  for (const int subtype : {9, 10, 11, 14}) {
    Bytes f = Control(subtype, 16);
    f[10] |= 0x01;
    const Parsed p = Parse(f);
    Expect(p.sample.transmitter == kTa, "bandwidth signalling is not an address");
    Expect(p.sample.receiver == kA1, "the receiver is left as sent");
    if (subtype == 14) Expect(p.sample.bssid == p.sample.transmitter, "CF-End BSSID too");
  }
  {
    Bytes f = Header(0, 12);
    f[10] |= 0x01;
    Expect(Parse(f).sample.transmitter[0] == (kA2[0] | 0x01), "other frames keep the address");
  }
  {
    const Bytes f = Control(0, 10);
    Bytes ext = f;
    ext[0] = Fc(3, 0);
    const Parsed p = Parse(ext);
    Expect(p.result == ParseResult::kSample && Roles(p, kNone, kNone, kNone) &&
               p.sample.frame_class == 0x30,
           "an extension frame counts with unknown roles");
    CheckBoundaries(ext, 10, ParseResult::kSample, "extension boundaries");
    Bytes versioned = Header(0, 8);
    versioned[0] |= 1;
    Expect(Parse(versioned).result == ParseResult::kRejected, "unknown protocol version");
    Expect(Parse(Header(2, 0), 24, 0x10000).result == ParseResult::kRejected,
           "an on-air length past the sample's field");
  }
  {
    ObservationSample sample;
    sample.transmitter = kA4;
    sample.bssid = kA4;
    sample.flags = 0xff;
    LabelView ssid{nullptr, 9, true};
    const Bytes f = Control(12, 10);
    ParseWifiFrame(f.data(), f.size(), 14, false, sample, ssid);
    Expect(sample.transmitter == kNone && sample.bssid == kNone &&
               sample.flags == kSampleReceiver && ssid.data == nullptr && ssid.length == 0 &&
               !ssid.hidden,
           "stale caller state never survives");
  }
}

void WifiSsid() {
  const Bytes rates = Element(1, {0x82, 0x84});
  for (const int subtype : {8, 5}) {
    const Parsed p = Parse(Beacon(Join({Element(0, {'n', 'e', 't'}), rates}), subtype));
    Expect(p.result == ParseResult::kSample && p.has_ssid && !p.hidden &&
               p.ssid == Bytes{'n', 'e', 't'} && !Malformed(p),
           "beacon and probe response SSID");
  }
  Expect(!Parse(Beacon(Element(0, {'x'}), 4)).has_ssid, "a probe request gives no label");
  Expect(Parse(Beacon(Element(0, {'x'}), 8, kOrder)).ssid == Bytes{'x'}, "SSID after HT control");
  Expect(Parse(Beacon(Join({rates, Element(0, {'x'})}))).ssid == Bytes{'x'}, "SSID not first");
  Expect(Parse(Beacon(Join({Element(0, {'a'}), Element(0, {'b'})}))).ssid == Bytes{'a'},
         "the first SSID wins");
  {
    const Parsed empty = Parse(Beacon(Element(0, {})));
    Expect(empty.has_ssid && empty.hidden && empty.ssid.empty() && !Malformed(empty),
           "an empty SSID is hidden");
    const Parsed one = Parse(Beacon(Element(0, {'z'})));
    Expect(one.ssid == Bytes{'z'} && !one.hidden, "one-byte SSID");
    const Parsed full = Parse(Beacon(Element(0, Bytes(32, 'q'))));
    Expect(full.ssid == Bytes(32, 'q') && !Malformed(full), "32-byte SSID");
    const Parsed over = Parse(Beacon(Element(0, Bytes(33, 'q'))));
    Expect(over.result == ParseResult::kSample && !over.has_ssid && Malformed(over),
           "a 33-byte SSID is malformed");
    const Parsed zeros = Parse(Beacon(Element(0, Bytes(8, 0))));
    Expect(zeros.hidden && zeros.ssid.size() == 8, "an all-zero SSID is hidden");
    const Parsed partly = Parse(Beacon(Element(0, {0, 0, 'a'})));
    Expect(!partly.hidden, "a leading zero is not hidden");
  }
  {
    const Parsed none = Parse(Beacon(rates));
    Expect(!none.has_ssid && !none.hidden && !Malformed(none), "a missing SSID is just absent");
    Expect(!Malformed(Parse(Beacon({}))), "an empty element list is well formed");
    for (const Bytes& bad : {Join({Element(0, {'a'}), Bytes{1}}),
                             Join({Element(0, {'a'}), Bytes{1, 5, 0}}), Bytes{0, 4, 'a'}}) {
      const Parsed p = Parse(Beacon(bad));
      Expect(p.result == ParseResult::kSample && !p.has_ssid && !p.hidden && Malformed(p),
             "a malformed element list gives no label");
    }
    Expect(Malformed(Parse(Header(0, 8, 0, 11))), "a beacon too short for its fixed fields");
  }
  {
    const Bytes f = Beacon(Join({Element(0, {'n', 'e', 't'}), rates}));
    CheckBoundaries(f, 24, ParseResult::kSample, "beacon header boundaries");
    // A short capture of a whole frame is not evidence of a malformed list.
    for (size_t n = 24; n <= f.size(); ++n) {
      const Parsed p = Parse(f, n, f.size() + 4);
      Expect(p.result == ParseResult::kSample && !Malformed(p), "short capture");
      Expect(p.has_ssid == (n >= 24 + 12 + 5), "the label needs its captured bytes");
    }
    // A short frame is, wherever the cut lands inside an element.
    for (size_t body = 24; body <= f.size(); ++body) {
      const Parsed p = Parse(f, body, body + 4);
      const bool boundary = body == 36 || body == 41 || body == f.size();
      Expect(p.result == ParseResult::kSample && Malformed(p) == !boundary, "short frame");
    }
    // The FCS is never read as elements, even when it is captured.
    Bytes with_fcs = f;
    with_fcs.insert(with_fcs.end(), {0x01, 0xff, 0xff, 0xff});
    const Parsed p = Parse(with_fcs, with_fcs.size(), with_fcs.size());
    Expect(!Malformed(p) && p.has_ssid, "captured FCS bytes are outside the body");
  }
}

struct Random {
  uint32_t state = 0x2545f491;
  uint32_t Next() {
    state ^= state << 13;
    state ^= state >> 17;
    state ^= state << 5;
    return state;
  }
  uint32_t Below(uint32_t n) { return Next() % n; }
};

void RandomFrames() {
  Random random;
  for (int i = 0; i < 100000; ++i) {
    Bytes f(random.Below(96));
    for (uint8_t& byte : f) byte = static_cast<uint8_t>(random.Next());
    // Half are beacons with short element lengths, to get deep into the walk.
    if (i % 2 == 0 && f.size() > 37) {
      f[0] = Fc(0, 8);
      for (size_t at = 36; at + 1 < f.size(); at += 2u + f[at + 1]) {
        f[at] = static_cast<uint8_t>(random.Below(3));
        f[at + 1] = static_cast<uint8_t>(random.Below(36));
      }
    }
    const size_t on_air = random.Below(2) == 0 ? f.size() + 4 : random.Below(160);
    std::unique_ptr<uint8_t[]> buffer(new uint8_t[f.size()]);
    std::copy(f.begin(), f.end(), buffer.get());
    ObservationSample sample;
    LabelView ssid;
    const ParseResult result = ParseWifiFrame(buffer.get(), f.size(), on_air, true, sample, ssid);
    Expect(ssid.length <= 32, "random SSID length");
    if (ssid.data != nullptr) {
      Expect(result == ParseResult::kSample && ssid.data >= buffer.get() &&
                 ssid.data + ssid.length <= buffer.get() + std::min(f.size(), on_air - 4),
             "a random label stays in the body");
    }
    Expect((sample.flags & kSampleTransmitter) != 0 || sample.transmitter == kNone,
           "absent transmitter is zero");
    Expect((sample.flags & kSampleReceiver) != 0 || sample.receiver == kNone,
           "absent receiver is zero");
    Expect((sample.flags & kSampleBssid) != 0 || sample.bssid == kNone, "absent BSSID is zero");
  }
}

}  // namespace

int main() {
  WifiRoles();
  WifiControl();
  WifiSsid();
  RandomFrames();
  if (failures != 0) {
    std::fprintf(stderr, "radio_parse tests: %d failure(s)\n", failures);
    return 1;
  }
  std::puts("radio_parse tests: ok");
  return 0;
}
