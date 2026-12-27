// SPDX-License-Identifier: Apache-2.0
// HCI legacy advertising reports, the advertisement parser and the packed
// entry that carries its fields (TB11).
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <memory>
#include <vector>
#ifdef _MSC_VER
#include <crtdbg.h>

#include <cstdlib>
#endif

#include "firmware/domain/ble_observation.hpp"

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

void Append(Bytes& out, const Bytes& more) { out.insert(out.end(), more.begin(), more.end()); }

Bytes Join(std::initializer_list<Bytes> parts) {
  Bytes out;
  for (const Bytes& part : parts) Append(out, part);
  return out;
}

Bytes Structure(uint8_t type, const Bytes& value) {
  Bytes s{static_cast<uint8_t>(value.size() + 1), type};
  Append(s, value);
  return s;
}

// Parses from a heap buffer of exactly the data's size, so that a sanitizer
// catches any over-read.
AdvertisementFields Ad(const Bytes& data) {
  std::unique_ptr<uint8_t[]> buffer(new uint8_t[data.size()]);
  std::copy(data.begin(), data.end(), buffer.get());
  return ParseAdvertisement(buffer.get(), data.size());
}

bool Empty(const AdvertisementFields& a) {
  return !a.has_flags && !a.has_company && a.uuid_count == 0 && !a.uuids_incomplete &&
         a.format == BleFormat::kNone;
}

Bytes Packed(const AdvertisementFields& fields) {
  std::array<uint8_t, kMaxPackedBleBytes> buffer{};
  const uint8_t size = PackAdvertisement(fields, buffer);
  return Bytes(buffer.begin(), buffer.begin() + size);
}

bool SameUuid(const BleDetail::Uuid& a, const BleDetail::Uuid& b) {
  return a.size == b.size && a.bytes == b.bytes;
}

bool Same(const AdvertisementFields& a, const AdvertisementFields& b) {
  bool uuids = a.uuid_count == b.uuid_count;
  for (size_t i = 0; uuids && i < a.uuid_count; ++i) uuids = SameUuid(a.uuids[i], b.uuids[i]);
  return uuids && a.has_flags == b.has_flags && a.flags == b.flags &&
         a.has_company == b.has_company && a.company == b.company &&
         a.uuids_incomplete == b.uuids_incomplete && a.format == b.format &&
         a.eddystone_frame == b.eddystone_frame && a.find_my_length == b.find_my_length &&
         a.beacon_uuid == b.beacon_uuid && a.beacon_major == b.beacon_major &&
         a.beacon_minor == b.beacon_minor && a.beacon_power_dbm == b.beacon_power_dbm;
}

// A round trip through the packed entry keeps every field.
void CheckPacking(const AdvertisementFields& fields, const char* what) {
  const Bytes packed = Packed(fields);
  Expect(packed.size() <= kMaxPackedBleBytes, what);
  if (packed.empty()) {
    Expect(fields.malformed || Empty(fields), what);
    return;
  }
  AdvertisementFields back;
  Expect(UnpackAdvertisement(packed, back) && Same(fields, back), what);
}

// fixture ble-ad-boundaries
void Boundaries() {
  Expect(Empty(Ad({})) && !Ad({}).malformed, "empty advertising data is valid");
  Expect(Empty(ParseAdvertisement(nullptr, 0)), "no data at all");
  {
    const AdvertisementFields a = Ad(Join({Structure(0x01, {0x06}), Bytes{0}, Bytes{9, 9}}));
    Expect(a.has_flags && a.flags == 0x06 && a.uuid_count == 0 && !a.malformed,
           "a zero length ends the list; trailing bytes are ignored");
  }
  {
    const AdvertisementFields a = Ad(Join({Structure(0x01, {}), Structure(0x01, {4, 5}),
                                           Structure(0x01, {6}), Structure(0x09, {'n'})}));
    Expect(a.has_flags && a.flags == 4 && !a.malformed, "the first flags byte that exists");
  }
  {
    const AdvertisementFields a =
        Ad(Join({Structure(0x03, {0x0a, 0x18, 0x0f, 0x18}), Structure(0x02, {0x10, 0x18}),
                 Structure(0x16, {0x12, 0x18, 1}), Structure(0x03, {0x13, 0x18})}));
    Expect(a.uuid_count == 4 && a.uuids_incomplete && !a.malformed, "five UUIDs keep four");
    Expect(a.uuids[0].size == 2 && a.uuids[0].bytes[0] == 0x18 && a.uuids[0].bytes[1] == 0x0a &&
               a.uuids[2].bytes[1] == 0x10 && a.uuids[3].bytes[1] == 0x12,
           "the first four in wire order, most significant byte first");
    CheckPacking(a, "four UUIDs pack");
  }
  {
    const AdvertisementFields four = Ad(Structure(0x03, {1, 0, 2, 0, 3, 0, 4, 0}));
    Expect(four.uuid_count == 4 && !four.uuids_incomplete, "exactly four are complete");
  }
  {
    Bytes wide(16, 0);
    for (size_t i = 0; i < wide.size(); ++i) wide[i] = static_cast<uint8_t>(i);
    const AdvertisementFields a = Ad(Join({Structure(0x05, {1, 2, 3, 4}), Structure(0x07, wide)}));
    Expect(a.uuid_count == 2 && a.uuids[0].size == 4 && a.uuids[0].bytes[0] == 4 &&
               a.uuids[1].size == 16 && a.uuids[1].bytes[0] == 15 && a.uuids[1].bytes[15] == 0,
           "32 and 128-bit UUIDs");
    CheckPacking(a, "mixed widths pack");
    Bytes data128 = wide;
    data128.push_back(1);
    Expect(Ad(Structure(0x21, data128)).uuid_count == 1, "128-bit service data");
    Expect(Ad(Structure(0x20, {1, 2, 3, 4, 5})).uuids[0].size == 4, "32-bit service data");
  }
  {
    const AdvertisementFields c = Ad(Structure(0xff, {0x34, 0x12}));
    Expect(c.has_company && c.company == 0x1234 && c.format == BleFormat::kNone, "company ID");
    Expect(Ad(Join({Structure(0xff, {1, 0}), Structure(0xff, {2, 0})})).company == 1,
           "the first company ID wins");
    Expect(Empty(Ad(Structure(0x09, {'C', 'Y', 'D'}))), "the advertised name is not kept");
    Expect(Packed(Ad(Structure(0x09, {'C'}))).empty(), "nothing decoded packs to nothing");
  }
  for (const Bytes& bad :
       {Bytes{1}, Bytes{3, 0x09, 'a'}, Join({Structure(0x01, {6}), Bytes{2, 0x01}}),
        Structure(0xff, {0x4c}), Structure(0x03, {1, 2, 3}), Structure(0x05, {1, 2}),
        Structure(0x07, {1, 2}), Structure(0x16, {1}), Structure(0x20, {1, 2, 3}),
        Structure(0x21, {1, 2}), Bytes(32, 0), Bytes{255, 0xff}}) {
    const AdvertisementFields a = Ad(bad);
    Expect(a.malformed && Empty(a), "a malformed advertisement decodes nothing");
    Expect(Packed(a).empty(), "and packs to nothing");
  }
  Expect(!Ad(Structure(0x09, Bytes(29, 'a'))).malformed, "31 bytes is the legacy limit");
  {
    const Bytes f = Join(
        {Structure(0x01, {0x06}), Structure(0x03, {0x0a, 0x18}), Structure(0x09, {'a', 'b', 'c'})});
    for (size_t n = 0; n <= f.size(); ++n) {
      const AdvertisementFields a = Ad(Bytes(f.begin(), f.begin() + static_cast<long>(n)));
      const bool boundary = n == 0 || n == 3 || n == 7 || n == f.size();
      Expect(a.malformed == !boundary, "every truncation length");
    }
  }
}

// Every data length from 0 to 31 with each length byte, and hostile type bytes.
void EveryLength() {
  const uint8_t types[] = {0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
                           0x09, 0x16, 0x20, 0x21, 0xff, 0x00};
  for (size_t length = 0; length <= 31; ++length) {
    for (const uint8_t type : types) {
      for (unsigned declared = 0; declared <= 255; ++declared) {
        Bytes data(length, 0xfe);
        if (length > 0) data[0] = static_cast<uint8_t>(declared);
        if (length > 1) data[1] = type;
        if (length > 3) data[2] = type == 0x16 ? 0xaa : 0x4c;
        if (length > 3) data[3] = type == 0x16 ? 0xfe : 0x00;
        const AdvertisementFields a = Ad(data);
        if (declared > 0 && length > 0 && declared > length - 1) {
          Expect(a.malformed, "a structure past the data is malformed");
        }
        CheckPacking(a, "every length packs");
      }
    }
  }
}

Bytes IBeacon(size_t length = 25) {
  Bytes v{0x4c, 0x00, 0x02, 0x15};
  for (uint8_t i = 0; i < 16; ++i) v.push_back(static_cast<uint8_t>(0xa0 + i));
  Append(v, {0x01, 0x02, 0x03, 0x04, 0xc5});
  v.resize(length, 0);
  return v;
}

BleFormat FormatOf(uint8_t type, const Bytes& value) {
  const AdvertisementFields a = Ad(Structure(type, value));
  Expect(!a.malformed, "signature fixtures are well formed");
  CheckPacking(a, "signatures pack");
  return a.format;
}

Bytes Eddystone(uint8_t frame, size_t length) {
  Bytes v{0xaa, 0xfe, frame};
  v.resize(length, 0x11);
  return v;
}

// fixture ble-signatures
void Signatures() {
  {
    const AdvertisementFields a = Ad(Structure(0xff, IBeacon()));
    Expect(a.format == BleFormat::kIBeacon && a.company == 0x004c && a.beacon_uuid[0] == 0xa0 &&
               a.beacon_uuid[15] == 0xaf && a.beacon_major == 0x0102 && a.beacon_minor == 0x0304 &&
               a.beacon_power_dbm == -59,
           "iBeacon fields");
    CheckPacking(a, "iBeacon packs");
  }
  Expect(FormatOf(0xff, IBeacon(24)) == BleFormat::kNone, "iBeacon one byte short");
  for (const size_t at : {0u, 1u, 2u, 3u}) {
    Bytes v = IBeacon();
    ++v[at];
    Expect(FormatOf(0xff, v) == BleFormat::kNone, "iBeacon wrong company or prefix");
  }
  Expect(FormatOf(0x16, IBeacon()) == BleFormat::kNone, "iBeacon wrong AD type");

  const struct {
    uint8_t frame;
    size_t least;
    BleFormat format;
  } frames[] = {{0x00, 20, BleFormat::kEddystoneUid},
                {0x10, 4, BleFormat::kEddystoneUrl},
                {0x20, 16, BleFormat::kEddystoneTlm}};
  for (const auto& f : frames) {
    const AdvertisementFields a = Ad(Structure(0x16, Eddystone(f.frame, f.least)));
    Expect(a.format == f.format && a.eddystone_frame == f.frame && a.uuid_count == 1,
           "Eddystone at its minimum");
    CheckPacking(a, "Eddystone packs");
    Expect(FormatOf(0x16, Eddystone(f.frame, f.least - 1)) == BleFormat::kEddystoneIncomplete,
           "Eddystone one byte short of its frame is incomplete");
    Expect(FormatOf(0x16, Eddystone(f.frame, 3)) == BleFormat::kEddystoneIncomplete,
           "a bare frame type is incomplete");
  }
  Expect(FormatOf(0x16, Eddystone(0x30, 20)) == BleFormat::kEddystoneIncomplete,
         "a frame type without its own label is incomplete");
  Expect(FormatOf(0x16, {0xaa, 0xfe}) == BleFormat::kNone, "Eddystone without a frame type");
  Expect(FormatOf(0x16, {0xab, 0xfe, 0x00}) == BleFormat::kNone, "Eddystone wrong UUID");
  Expect(FormatOf(0x03, {0xaa, 0xfe, 0xaa, 0xfe}) == BleFormat::kNone, "a UUID list is not data");

  Expect(FormatOf(0xff, {0x4c, 0x00, 0x12, 0x00}) == BleFormat::kFindMyPattern, "Find My minimum");
  Expect(Ad(Structure(0xff, {0x4c, 0x00, 0x12, 0x02, 1, 2})).find_my_length == 2,
         "Find My subtype length");
  {
    Bytes v{0x4c, 0x00, 0x12, 0x19};
    v.resize(29, 1);
    Expect(FormatOf(0xff, v) == BleFormat::kFindMyPattern, "a full Find My advertisement");
    v.resize(28);
    Expect(FormatOf(0xff, v) == BleFormat::kNone, "declared length one past the data");
  }
  Expect(FormatOf(0xff, {0x4c, 0x00, 0x12}) == BleFormat::kNone, "Find My one byte short");
  Expect(FormatOf(0xff, {0x4d, 0x00, 0x12, 0x00}) == BleFormat::kNone, "Find My wrong company");
  Expect(FormatOf(0xff, {0x4c, 0x00, 0x13, 0x00}) == BleFormat::kNone, "Find My wrong type");
}

void Unpacking() {
  const Bytes good = Packed(Ad(Join({Structure(0x01, {6}), Structure(0xff, IBeacon())})));
  Expect(good.size() == 2 + 1 + 2 + 21, "the iBeacon entry's size");
  AdvertisementFields out;
  for (size_t n = 0; n < good.size(); ++n) {
    Expect(!UnpackAdvertisement(Bytes(good.begin(), good.begin() + static_cast<long>(n)), out),
           "a truncated entry");
  }
  Bytes longer = good;
  longer.push_back(0);
  Expect(!UnpackAdvertisement(longer, out), "trailing bytes");
  const auto rejects = [&](Bytes entry, const char* what) {
    Expect(!UnpackAdvertisement(entry, out), what);
  };
  rejects({0, 0}, "nothing in it");
  rejects({0x40, 0}, "a reserved bit");
  rejects({5 << 3, 0, 0}, "five UUIDs");
  rejects({1, 7, 0}, "an unknown format");
  rejects({1 << 3, 0, 3, 1, 2}, "an unknown width");
  rejects({1 << 3, 0, 4, 1, 2}, "a width for a UUID that is not there");
  rejects({4 | 1 << 3, 0, 0, 1, 2}, "incomplete with fewer than four");
  rejects({1, static_cast<uint8_t>(BleFormat::kFindMyPattern), 6, 0}, "Apple without a company");
  rejects({2, static_cast<uint8_t>(BleFormat::kFindMyPattern), 0x4c, 0, 26}, "Find My too long");
  rejects({1, static_cast<uint8_t>(BleFormat::kEddystoneUid), 6, 0x10}, "a UID with a URL frame");
  rejects(Bytes(kMaxPackedBleBytes + 1, 0), "too long");
  // The largest entry 31 received bytes can produce.
  Expect(Packed(Ad(Join({Structure(0xff, IBeacon()), Structure(0x03, {1, 2})}))).size() == 28,
         "iBeacon beside one UUID");
  std::array<uint8_t, 4> small{};
  Expect(PackAdvertisement(Ad(Structure(0xff, IBeacon())), small) == 0, "a small buffer");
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

void RandomAdvertisements() {
  Random random;
  size_t largest = 0;
  for (int i = 0; i < 300000; ++i) {
    Bytes data(random.Below(32));
    for (uint8_t& byte : data) byte = static_cast<uint8_t>(random.Next());
    if (i % 2 == 0) {  // plausible structures of the decoded types
      const uint8_t types[] = {0x01, 0x02, 0x03, 0x05, 0x07, 0x16, 0x20, 0x21, 0xff};
      for (size_t at = 0; at + 1 < data.size(); at += 1u + data[at]) {
        const uint8_t type = types[random.Below(sizeof(types))];
        const size_t room = data.size() - at - 1;
        data[at] = static_cast<uint8_t>(1 + random.Below(static_cast<uint32_t>(room)));
        data[at + 1] = type;
        if (at + 5 < data.size() && random.Below(2) == 0) {
          data[at + 2] = type == 0xff ? 0x4c : 0xaa;
          data[at + 3] = type == 0xff ? 0x00 : 0xfe;
          if (type == 0xff) data[at + 4] = 0x12;
        }
      }
    }
    const AdvertisementFields a = Ad(data);
    Expect(!a.malformed || Empty(a), "random malformed decodes nothing");
    CheckPacking(a, "random data packs");
    largest = std::max(largest, Packed(a).size());
    // Arbitrary entry bytes are rejected or re-pack to themselves.
    Bytes entry(random.Below(40));
    for (uint8_t& byte : entry) byte = static_cast<uint8_t>(random.Below(8));
    AdvertisementFields fields;
    if (UnpackAdvertisement(entry, fields)) Expect(Packed(fields) == entry, "canonical entries");
  }
  std::printf("largest random packed entry: %zu bytes\n", largest);
}

struct Captured {
  std::vector<BleReport> reports;
  size_t skipped = 0;
};

void Capture(const hci::Report& report, void* context) {
  auto* captured = static_cast<Captured*>(context);
  if (auto extracted = ExtractBleReport(report)) {
    captured->reports.push_back(*extracted);
  } else {
    ++captured->skipped;
  }
}

struct Sent {
  uint8_t event_type = 0;
  uint8_t address_type = 0;
  MacAddress address{};  // HCI order
  Bytes data;
  int8_t rssi = -60;
};

Bytes Packet(const std::vector<Sent>& reports) {
  Bytes p{4, 0x3e, 0, 2, static_cast<uint8_t>(reports.size())};
  for (const Sent& r : reports) {
    p.push_back(r.event_type);
    p.push_back(r.address_type);
    p.insert(p.end(), r.address.begin(), r.address.end());
    p.push_back(static_cast<uint8_t>(r.data.size()));
    Append(p, r.data);
    p.push_back(static_cast<uint8_t>(r.rssi));
  }
  p[2] = static_cast<uint8_t>(p.size() - 3);
  return p;
}

void Hci() {
  const MacAddress address{6, 5, 4, 3, 2, 1};
  const Bytes packet = Packet({{0, 0, address, Structure(0x01, {6}), -40},
                               {1, 1, address, {}, 127},
                               {4, 0, address, {}, -1},
                               {3, 3, address, Bytes{5, 0xff}, -90}});
  Captured captured;
  Expect(
      hci::Parse(packet.data(), packet.size(), Capture, &captured).kind == hci::Kind::kAdvertising,
      "a multi-report packet");
  Expect(captured.reports.size() == 3 && captured.skipped == 1, "the scan response is not counted");
  if (captured.reports.size() != 3) return;
  const ObservationSample& first = captured.reports[0].sample;
  Expect(first.transmitter == address && first.frame_class == 0x00 && first.length == 3 &&
             first.rssi == -40 && first.flags == (kSampleTransmitter | kSampleRssi) &&
             captured.reports[0].label().length == 3,
         "the first sample");
  const ObservationSample& directed = captured.reports[1].sample;
  Expect(directed.frame_class == 0x11 && directed.length == 0 &&
             directed.flags == kSampleTransmitter && directed.rssi == 0 &&
             captured.reports[1].label().length == 0,
         "an empty directed report is valid and RSSI 127 is unavailable");
  const ObservationSample& malformed = captured.reports[2].sample;
  Expect(malformed.frame_class == 0x13 && (malformed.flags & kSampleMalformed) != 0 &&
             captured.reports[2].label().length == 0,
         "malformed AD marks the sample; an identity type reads as random");

  // A truncated report rejects the whole packet, at every cut.
  for (size_t n = 0; n < packet.size(); ++n) {
    Bytes cut(packet.begin(), packet.begin() + static_cast<long>(n));
    if (cut.size() >= 3) cut[2] = static_cast<uint8_t>(cut.size() - 3);
    Captured none;
    const hci::Kind kind = hci::Parse(cut.data(), cut.size(), Capture, &none).kind;
    Expect(kind != hci::Kind::kAdvertising && none.reports.empty() && none.skipped == 0,
           "a truncated HCI packet yields no report");
  }
}

// fixture ble-address-types
void AddressKinds() {
  MacAddress address{1, 2, 3, 4, 5, 0};
  const BleAddressKind kinds[] = {BleAddressKind::kNonResolvable, BleAddressKind::kResolvable,
                                  BleAddressKind::kReserved, BleAddressKind::kStatic};
  for (unsigned high = 0; high < 4; ++high) {
    address[5] = static_cast<uint8_t>(high << 6 | 0x15);
    Expect(BleAddressKindOf(1, address) == kinds[high], "random subtypes");
    Expect(BleAddressKindOf(0, address) == BleAddressKind::kPublic,
           "public is never decoded as random");
    Expect(CountsForChurn(kinds[high]) == (high != 2), "reserved adds no churn");
  }
  Expect(!CountsForChurn(BleAddressKind::kPublic), "public adds no churn");
}

}  // namespace

int main() {
#ifdef _MSC_VER
  // A failed runtime check reports to stderr instead of waiting in a dialog.
  _CrtSetReportMode(_CRT_ASSERT, _CRTDBG_MODE_FILE);
  _CrtSetReportFile(_CRT_ASSERT, _CRTDBG_FILE_STDERR);
  _set_abort_behavior(0, _WRITE_ABORT_MSG | _CALL_REPORTFAULT);
#endif
  Boundaries();
  EveryLength();
  Signatures();
  Unpacking();
  RandomAdvertisements();
  Hci();
  AddressKinds();
  if (failures != 0) {
    std::fprintf(stderr, "hci_advertising tests: %d failure(s)\n", failures);
    return 1;
  }
  std::puts("hci_advertising tests: ok");
  return 0;
}
