// SPDX-License-Identifier: Apache-2.0
#include <cstdio>
#include <vector>

#include "firmware/domain/cpu_view.hpp"
#include "firmware/domain/host_link.hpp"
#include "firmware/domain/link_view.hpp"

using namespace firmware::domain;
namespace proto = cyd::protocol;

namespace {

int g_failures = 0;
#define CHECK(cond)                                       \
  do {                                                    \
    if (!(cond)) {                                        \
      std::printf("FAIL line %d: %s\n", __LINE__, #cond); \
      ++g_failures;                                       \
    }                                                     \
  } while (0)

struct Clock : MonotonicClock {
  uint64_t now = 1000;
  uint64_t NowMs() const override { return now; }
};

struct Store : PairingStore {
  Identity device{};
  std::optional<Identity> host;
  bool can_clear = true;
  Store() { device.fill(0xD0); }
  Identity DeviceIdentity() override { return device; }
  std::optional<Identity> PairedHost() override { return host; }
  bool SavePairedHost(const Identity& h) override {
    host = h;
    return true;
  }
  bool ClearPairedHost() override {
    if (!can_clear) return false;
    host.reset();
    return true;
  }
};

Identity Id(uint8_t v) {
  Identity i;
  i.fill(v);
  return i;
}

std::vector<uint8_t> Frame(proto::Envelope e) {
  std::vector<uint8_t> f;
  CHECK(proto::Encode(e, &f) == proto::Error::kNone);
  return f;
}

std::vector<uint8_t> Hello(uint8_t major = 1, uint8_t minor = 0, std::optional<uint64_t> utc = {}) {
  proto::Envelope e;
  e.type = proto::MessageType::kHello;
  e.sequence = 1;
  e.hello = proto::HelloBody{.supported_major = major, .supported_minor = minor, .utc_ms = utc};
  return Frame(e);
}

std::vector<uint8_t> Pair(const Identity& session, const Identity& host, const Identity& intended,
                          uint32_t code) {
  proto::Envelope e;
  e.type = proto::MessageType::kPair;
  e.session = session;
  e.sequence = 2;
  e.pair = proto::PairBody{
      .sender_identity = host, .intended_peer_identity = intended, .matching_code = code};
  return Frame(e);
}

std::vector<uint8_t> Snapshot(const Identity& session, uint32_t seq, uint16_t per_mille) {
  proto::Envelope e;
  e.type = proto::MessageType::kSnapshot;
  e.session = session;
  e.sequence = seq;
  proto::CpuSnapshot cpu{proto::Availability::kAvailable, per_mille, 0, proto::Freshness::kFresh,
                         0};
  std::vector<uint8_t> f;
  CHECK(proto::EncodeCpuSnapshot(e, cpu, &f) == proto::Error::kNone);
  return f;
}

// A snapshot that also carries RAM.
std::vector<uint8_t> RamSnapshot(const Identity& session, uint32_t seq) {
  proto::Envelope e;
  e.type = proto::MessageType::kSnapshot;
  e.session = session;
  e.sequence = seq;
  proto::CpuSnapshot cpu{proto::Availability::kAvailable, 100, 0, proto::Freshness::kFresh, 0};
  proto::SnapshotGroups groups;
  proto::RamSnapshot ram{};
  ram.availability = proto::Availability::kAvailable;
  ram.used_bytes = 8;
  ram.total_bytes = 16;
  groups.ram = ram;
  std::vector<uint8_t> f;
  CHECK(proto::EncodeSnapshot(e, cpu, groups, &f) == proto::Error::kNone);
  return f;
}

std::vector<uint8_t> Command(const Identity& session, uint32_t seq, uint32_t id, uint8_t op) {
  proto::Envelope e;
  e.type = proto::MessageType::kCommand;
  e.session = session;
  e.sequence = seq;
  e.command = proto::CommandBody{.command_identity = id, .operation = op};
  return Frame(e);
}

proto::Decoded Out(HostLink& link, size_t index = 0) {
  auto frames = link.TakeOutgoing();
  proto::Decoded d;
  if (index >= frames.size() || proto::Decode(frames[index], &d) != proto::Error::kNone) {
    std::printf("no decodable outgoing frame %zu (have %zu)\n", index, frames.size());
    ++g_failures;
  }
  return d;
}

uint8_t ErrorCode(const proto::Decoded& d) {
  CHECK(d.envelope.type == proto::MessageType::kError);
  return d.envelope.body.empty() ? 0 : d.envelope.body[0];
}

// Brings a fresh link to an open session for host H with session S.
void Pairing(HostLink& link, const Identity& s, const Identity& h) {
  link.Push(Hello());
  link.TakeOutgoing();
  link.Push(Pair(s, h, Id(0), 123456));
}

// The About rows as "Key=value" pairs, space separated.
std::string Details(const LinkView& view) {
  std::string text;
  for (const auto& row : view.details) {
    text += (text.empty() ? "" : " ") + row.label + "=" + row.value;
  }
  return text;
}

}  // namespace

int main() {
  const Identity S1 = Id(0x11), S2 = Id(0x22), H = Id(0xA1), H2 = Id(0xA2);

  {  // Nothing reaches the display before pairing.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    link.Push(Snapshot(S1, 1, 500));
    CHECK(!link.state().has_seen_host);
    link.Push(Hello());
    link.Push(Snapshot(S1, 1, 500));
    CHECK(!link.state().has_seen_host);
  }

  {  // Hello negotiates version, adopts Host UTC, and replies.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    link.Push(Hello(1, 3, 1'700'000'000'000ULL));
    auto reply = Out(link);
    CHECK(reply.envelope.type == proto::MessageType::kHelloReply);
    CHECK(reply.envelope.hello && reply.envelope.hello->supported_major == 1);
    CHECK(link.phase() == LinkPhase::kNegotiated);
    CHECK(link.diagnostics().host_minor == 3);
    CHECK(link.diagnostics().negotiated_minor == 0);
    CHECK(link.state().utc_anchor_ms == 1'700'000'000'000ULL);
  }

  {  // First pairing needs touch confirmation; then live data flows.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    CHECK(link.phase() == LinkPhase::kAwaitingConfirmation);
    CHECK(link.pending_code() == 123456u);
    CHECK(!store.host);
    CHECK(link.TakeOutgoing().empty());
    link.Push(Snapshot(S1, 1, 500));  // not yet
    CHECK(!link.state().has_seen_host);
    link.ConfirmPairing(true);
    auto pair = Out(link);
    CHECK(pair.envelope.type == proto::MessageType::kPair);
    CHECK(pair.envelope.session == S1);
    CHECK(pair.envelope.pair && pair.envelope.pair->sender_identity == store.device);
    CHECK(pair.envelope.pair->intended_peer_identity == H);
    CHECK(pair.envelope.pair->matching_code == 123456u);
    CHECK(store.host == H);
    CHECK(link.phase() == LinkPhase::kSessionOpen);
    link.Push(Snapshot(S1, 1, 500));
    CHECK(link.state().has_seen_host && link.state().cpu.value_per_mille == 500);
    link.Push(Snapshot(S2, 2, 900));  // another session is rejected
    CHECK(link.state().cpu.value_per_mille == 500);
  }

  {  // Declined and timed-out confirmation store nothing.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    link.ConfirmPairing(false);
    CHECK(ErrorCode(Out(link)) == 3);
    CHECK(!store.host && link.diagnostics().fault == LinkFault::kDeclined);
    Pairing(link, S1, H);
    clock.now += kPairingConfirmTimeoutMs;
    link.Tick();
    CHECK(ErrorCode(Out(link)) == 3);
    CHECK(!store.host && link.phase() == LinkPhase::kNegotiated);
  }

  {  // A paired Host reconnects without touch and gets a fresh session.
    Clock clock;
    Store store;
    store.host = H;
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    CHECK(link.phase() == LinkPhase::kSessionOpen);
    CHECK(Out(link).envelope.type == proto::MessageType::kPair);
    link.Push(Snapshot(S1, 1, 300));
    link.Push(Hello());  // Host restarted: old session is over
    link.TakeOutgoing();
    link.Push(Snapshot(S1, 2, 999));
    CHECK(link.state().cpu.value_per_mille == 300);
    link.Push(Pair(S2, H, store.device, 654321));
    CHECK(link.phase() == LinkPhase::kSessionOpen);
    link.Push(Snapshot(S2, 1, 700));
    CHECK(link.state().cpu.value_per_mille == 700);
  }

  {  // One-to-one: a different Host that expects to be known is refused.
    Clock clock;
    Store store;
    store.host = H;
    HostLink link(clock, store, 1);
    link.Push(Hello());
    link.TakeOutgoing();
    link.Push(Pair(S1, H2, store.device, 123456));
    CHECK(ErrorCode(Out(link)) == 2);
    CHECK(!link.pending_code() && store.host == H);
    CHECK(link.diagnostics().fault == LinkFault::kNotPairedWithHost);
    link.Push(Snapshot(S1, 1, 100));
    CHECK(!link.state().has_seen_host);
  }

  {  // A different Host asking to pair replaces the paired one only by touch.
    Clock clock;
    Store store;
    store.host = H;
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    link.Push(RamSnapshot(S1, 1));
    link.TakeOutgoing();
    Pairing(link, S2, H2);
    CHECK(link.pending_code() == 123456u && link.pending_replaces_host());
    CHECK(MakeLinkView(link, link.paired()).replaces_host);
    CHECK(link.TakeOutgoing().empty() && store.host == H);
    link.Push(Snapshot(S2, 1, 900));  // no data before the touch
    CHECK(link.state().cpu.value_per_mille == 100);
    link.ConfirmPairing(false);
    CHECK(ErrorCode(Out(link)) == 3 && store.host == H);
    Pairing(link, S2, H2);
    clock.now += kPairingConfirmTimeoutMs;
    link.Tick();
    CHECK(ErrorCode(Out(link)) == 3 && store.host == H);
    Pairing(link, S1, H);  // still paired: no touch
    CHECK(link.phase() == LinkPhase::kSessionOpen && !link.pending_replaces_host());
    Pairing(link, S2, H2);
    link.TakeOutgoing();
    link.ConfirmPairing(true);
    CHECK(Out(link).envelope.type == proto::MessageType::kPair);
    CHECK(store.host == H2 && link.phase() == LinkPhase::kSessionOpen);
    CHECK(!link.state().ram.has_data);  // the old one's readings are gone
    link.Push(Hello());
    link.TakeOutgoing();
    link.Push(Pair(S1, H, store.device, 123456));  // the old one expects to be known
    CHECK(ErrorCode(Out(link)) == 2);
    link.Unpair();
    Pairing(link, S1, H);
    CHECK(link.pending_code() && !link.pending_replaces_host());
  }

  {  // Incompatible versions: visible cause, nothing applied.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    link.Push(Hello(2, 0));
    CHECK(ErrorCode(Out(link)) == 1);
    CHECK(link.phase() == LinkPhase::kIncompatible);
    CHECK(link.diagnostics().host_major == 2);
    CHECK(link.diagnostics().fault == LinkFault::kIncompatibleMajor);
    link.Push(Pair(S1, H, Id(0), 123456));
    CHECK(ErrorCode(Out(link)) == 4);
    // An envelope with a different major is also answered with Error.
    Clock c2;
    Store s2;
    HostLink l2(c2, s2, 1);
    auto f = Hello();
    // Rewrite major (key 0 value) to 2 and fix the CRC.
    std::vector<uint8_t> cbor(f.begin() + 2, f.end() - 4);
    CHECK(cbor.size() > 2 && cbor[1] == 0x00 && cbor[2] == 0x01);
    cbor[2] = 0x02;
    const uint32_t crc = proto::Crc32(cbor);
    std::vector<uint8_t> g = {static_cast<uint8_t>((cbor.size() + 4) >> 8),
                              static_cast<uint8_t>(cbor.size() + 4)};
    g.insert(g.end(), cbor.begin(), cbor.end());
    for (int s = 24; s >= 0; s -= 8) g.push_back(static_cast<uint8_t>(crc >> s));
    l2.Push(g);
    CHECK(ErrorCode(Out(l2)) == 1);
    CHECK(l2.phase() == LinkPhase::kIncompatible);
  }

  {  // Pair before Hello is refused.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    link.Push(Pair(S1, H, Id(0), 123456));  // no Hello yet
    CHECK(ErrorCode(Out(link)) == 4);
  }

  {  // Commands are idempotent per session and identity.
    Clock clock;
    Store store;
    store.host = H;
    HostLink link(clock, store, 1);
    int resets = 0;
    link.SetCalibrationResetHandler([&] {
      ++resets;
      return true;
    });
    Pairing(link, S1, H);
    link.TakeOutgoing();
    link.Push(Command(S1, 2, 77, 2));
    CHECK(Out(link).envelope.command->result == 0);
    link.Push(Command(S1, 3, 77, 2));  // retry
    CHECK(Out(link).envelope.command->result == 1);
    CHECK(resets == 1);
    link.Push(Command(S2, 4, 78, 2));  // wrong session
    CHECK(link.TakeOutgoing().empty() && resets == 1);
    link.Push(Command(S1, 6, 80, 1));  // unpair
    CHECK(Out(link).envelope.command->result == 0);
    CHECK(!store.host && link.phase() == LinkPhase::kNegotiated);
    link.Push(Command(S1, 7, 80, 1));  // retry after the session closed
    CHECK(Out(link).envelope.command->result == 1);
    link.Push(Snapshot(S1, 8, 100));
    CHECK(!link.state().has_seen_host);
  }

  {  // A repeated Pair for the open session is answered again and changes nothing.
    Clock clock;
    Store store;
    store.host = H;
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    CHECK(Out(link).envelope.type == proto::MessageType::kPair);
    link.Push(Snapshot(S1, 20, 200));
    link.Push(Pair(S1, H, Id(0), 123456));
    const auto again = Out(link);
    CHECK(again.envelope.type == proto::MessageType::kPair && again.envelope.session == S1);
    CHECK(again.envelope.pair && again.envelope.pair->matching_code == 123456u);
    link.Push(Snapshot(S1, 1, 999));  // a replay stays rejected
    CHECK(link.state().cpu.value_per_mille == 200);
    link.Push(Snapshot(S1, 21, 210));
    CHECK(link.state().cpu.value_per_mille == 210);
  }

  {  // A repeated Pair while the prompt is up keeps the prompt and its deadline.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    clock.now += kPairingConfirmTimeoutMs - 1;
    link.Push(Pair(S1, H, Id(0), 123456));
    CHECK(link.pending_code() == 123456u && link.TakeOutgoing().empty());
    clock.now += 1;
    link.Tick();
    CHECK(ErrorCode(Out(link)) == 3);
  }

  {  // Commands share the session's sequence with snapshots.
    Clock clock;
    Store store;
    store.host = H;
    HostLink link(clock, store, 1);
    int resets = 0;
    link.SetCalibrationResetHandler([&] {
      ++resets;
      return true;
    });
    Pairing(link, S1, H);
    link.Push(Snapshot(S1, 20, 200));
    link.TakeOutgoing();
    link.Push(Command(S1, 10, 77, 2));  // older than the snapshot
    CHECK(link.TakeOutgoing().empty() && resets == 0);
    link.Push(Command(S1, 21, 77, 2));
    CHECK(Out(link).envelope.command->result == 0 && resets == 1);
    link.Push(Command(S1, 21, 77, 2));  // the same frame again: the cached reply
    CHECK(Out(link).envelope.command->result == 1 && resets == 1);
    link.Push(Snapshot(S1, 21, 999));  // a command uses up its sequence
    CHECK(link.state().cpu.value_per_mille == 200);
    link.Push(Command(S1, 22, 77, 1));  // same identity, another operation: not a retry
    CHECK(Out(link).envelope.command->result == 0);
    CHECK(!store.host);
  }

  {  // Success is reported only once it is stored; a failure can be retried.
    Clock clock;
    Store store;
    store.host = H;
    HostLink link(clock, store, 1);
    bool resettable = false;
    link.SetCalibrationResetHandler([&] { return resettable; });
    Pairing(link, S1, H);
    link.TakeOutgoing();
    store.can_clear = false;
    link.Push(Command(S1, 1, 80, 1));
    CHECK(Out(link).envelope.command->result == 2);
    CHECK(store.host == H && link.phase() == LinkPhase::kSessionOpen);
    store.can_clear = true;
    link.Push(Command(S1, 2, 81, 2));
    CHECK(Out(link).envelope.command->result == 2);
    resettable = true;
    link.Push(Command(S1, 3, 81, 2));
    CHECK(Out(link).envelope.command->result == 0);
    link.Push(Command(S1, 4, 80, 1));
    CHECK(Out(link).envelope.command->result == 0);
    CHECK(!store.host && link.phase() == LinkPhase::kNegotiated);
  }

  {  // Another Mac never inherits the last one's readings; the same Mac keeps them.
    Clock clock;
    Store store;
    store.host = H;
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    link.Push(RamSnapshot(S1, 1));
    Pairing(link, S2, H);  // the same Mac reconnects
    CHECK(link.state().ram.has_data);
    link.Unpair();
    CHECK(link.state().ram.has_data);  // still the last readings, not yet replaced
    link.Push(Hello(1, 0, 1'700'000'000'000ULL));
    link.Push(Pair(S1, H2, Id(0), 222222));
    link.ConfirmPairing(true);
    CHECK(!link.state().ram.has_data && !link.state().has_seen_host);
    CHECK(link.state().utc_anchor_ms == 1'700'000'000'000ULL);  // the new Mac's time stays
    link.Push(Snapshot(S1, 1, 500));
    CHECK(!link.state().ram.has_data && link.state().cpu.value_per_mille == 500);
  }

  {  // Retained state survives unpair; a stale display stays truthful.
    Clock clock;
    Store store;
    store.host = H;
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    link.Push(Snapshot(S1, 1, 420));
    link.Unpair();
    CHECK(!store.host && link.state().cpu.value_per_mille == 420);
    clock.now += 4000;
    link.Tick();
    CHECK(link.state().connection == ConnectionState::kStale);
  }

  {  // The About view shows versions, pairing status, and refusal causes.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    auto view = MakeLinkView(link, link.paired());
    CHECK(Details(view) == "Supported=1.0 Host=none Negotiated=none Pairing=Not paired");
    CHECK(!view.prompt_visible && view.fault.empty());
    Pairing(link, S1, H);
    view = MakeLinkView(link, link.paired());
    CHECK(view.prompt_visible && view.code == "123456");
    CHECK(Details(view).find("Host=1.0") != std::string::npos);
    link.ConfirmPairing(true);
    view = MakeLinkView(link, link.paired());
    CHECK(!view.prompt_visible && view.code.empty() &&
          Details(view).find("Pairing=Paired") != std::string::npos);
    Clock c2;
    Store s2;
    HostLink bad(c2, s2, 1);
    bad.Push(Hello(2, 0));
    view = MakeLinkView(bad, false);
    CHECK(view.fault == "Incompatible protocol: Host data rejected");
    CHECK(Details(view).find("Host=2.0") != std::string::npos);
  }

  {  // The Host's offset arrives with its UTC (Hello and snapshots) and shows local time.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    proto::Envelope hello;
    hello.type = proto::MessageType::kHello;
    hello.sequence = 1;
    hello.local_offset_minutes = -300;
    hello.hello = proto::HelloBody{.supported_major = 1, .utc_ms = 1'700'000'000'000ULL};
    link.Push(Frame(hello));
    CHECK(MakeCpuView(link.state(), clock.now).clock == "17:13");
    Pairing(link, S1, H);
    link.ConfirmPairing(true);
    proto::Envelope snap;
    snap.type = proto::MessageType::kSnapshot;
    snap.session = S1;
    snap.sequence = 1;
    snap.utc_ms = 1'700'003'600'000ULL;  // one hour later, now in UTC+1
    snap.local_offset_minutes = 60;
    proto::CpuSnapshot cpu{proto::Availability::kAvailable, 100, 0, proto::Freshness::kFresh, 0};
    std::vector<uint8_t> wire;
    CHECK(proto::EncodeSnapshot(snap, cpu, {}, &wire) == proto::Error::kNone);
    link.Push(wire);
    CHECK(MakeCpuView(link.state(), clock.now).clock == "00:13");
  }

  if (g_failures != 0) {
    std::printf("firmware_domain_host_link_tests: %d failure(s)\n", g_failures);
    return 1;
  }
  std::puts("firmware_domain_host_link_tests: ok");
  return 0;
}
