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
  PairedHosts hosts;
  bool can_save = true;
  int saves = 0;
  Store() { device.fill(0xD0); }
  Identity DeviceIdentity() override { return device; }
  PairedHosts LoadPairedHosts() override { return hosts; }
  bool SavePairedHosts(const PairedHosts& next) override {
    if (!can_save) return false;
    ++saves;
    hosts = next;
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
                          uint32_t code, const std::string& name = {}) {
  proto::Envelope e;
  e.type = proto::MessageType::kPair;
  e.session = session;
  e.sequence = 2;
  e.pair = proto::PairBody{.sender_identity = host,
                           .intended_peer_identity = intended,
                           .matching_code = code,
                           .name = name};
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
void Pairing(HostLink& link, const Identity& s, const Identity& h, const std::string& name = {}) {
  link.Push(Hello());
  link.TakeOutgoing();
  link.Push(Pair(s, h, Id(0), 123456, name));
}

// The touch decision on whatever request is shown.
void Answer(HostLink& link, bool accepted, std::optional<Identity> remove = {}) {
  CHECK(link.pending() != nullptr);
  if (link.pending() != nullptr) link.AnswerPairing(link.pending()->id, accepted, remove);
}

// The listed computers' labels, comma separated, the connected one with a star.
std::string Computers(const HostLink& link) {
  std::string text;
  for (const auto& row : MakeLinkView(link).computers) {
    text += (text.empty() ? "" : ",") + row.label + (row.connected ? "*" : "");
  }
  return text;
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

  {  // Hello negotiates version and replies; its time counts once paired.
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
    CHECK(!link.state().time_available);  // not before the computer has a session
    clock.now += 40'000;                  // the Operator takes a while
    link.Push(Pair(S1, H, Id(0), 123456));
    Answer(link, false);
    CHECK(!link.state().time_available);
    link.Push(Pair(S1, H, Id(0), 123456));
    Answer(link, true);
    CHECK(link.state().utc_anchor_ms == 1'700'000'040'000ULL);
  }

  {  // First pairing needs touch confirmation; then live data flows.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    CHECK(link.phase() == LinkPhase::kAwaitingConfirmation);
    CHECK(link.pending() && link.pending()->code == 123456u);
    CHECK(store.hosts.empty());
    CHECK(link.TakeOutgoing().empty());
    link.Push(Snapshot(S1, 1, 500));  // not yet
    CHECK(!link.state().has_seen_host);
    Answer(link, true);
    auto pair = Out(link);
    CHECK(pair.envelope.type == proto::MessageType::kPair);
    CHECK(pair.envelope.session == S1);
    CHECK(pair.envelope.pair && pair.envelope.pair->sender_identity == store.device);
    CHECK(pair.envelope.pair->intended_peer_identity == H);
    CHECK(pair.envelope.pair->matching_code == 123456u);
    CHECK(store.hosts == PairedHosts{{H}});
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
    Answer(link, false);
    CHECK(ErrorCode(Out(link)) == 3);
    CHECK(store.hosts.empty() && link.diagnostics().fault == LinkFault::kDeclined);
    Pairing(link, S1, H);
    clock.now += kPairingConfirmTimeoutMs;
    link.Tick();
    CHECK(ErrorCode(Out(link)) == 3);
    CHECK(store.hosts.empty() && link.phase() == LinkPhase::kNegotiated);
  }

  {  // A paired Host reconnects without touch and gets a fresh session.
    Clock clock;
    Store store;
    store.hosts = {{H}};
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

  {  // A computer it does not know that expects to be known is refused.
    Clock clock;
    Store store;
    store.hosts = {{H}};
    HostLink link(clock, store, 1);
    link.Push(Hello());
    link.TakeOutgoing();
    link.Push(Pair(S1, H2, store.device, 123456));
    CHECK(ErrorCode(Out(link)) == 2);
    CHECK(!link.pending() && store.hosts == PairedHosts{{H}});
    CHECK(link.diagnostics().fault == LinkFault::kNotPairedWithHost);
    link.Push(Snapshot(S1, 1, 100));
    CHECK(!link.state().has_seen_host);
  }

  {  // Up to five computers are remembered; each comes back without a touch.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    const char* names[] = {"mac", "nabla", "", "nabla", "build box"};
    for (uint8_t i = 0; i < 5; ++i) {
      Pairing(link, Id(0x30 + i), Id(0xB0 + i), names[i]);
      CHECK(link.pending() && !MakeLinkView(link).prompt->full);
      Answer(link, true);
      CHECK(link.phase() == LinkPhase::kSessionOpen);
    }
    CHECK(Computers(link) == "build box*,nabla (b3b3),Computer b2b2b2b2,nabla (b1b1),mac");
    CHECK(link.full() && store.saves == 5);
    link.Push(RamSnapshot(Id(0x34), 1));
    link.TakeOutgoing();
    // One it knows: no touch, and it moves to the front. No name keeps the old one.
    link.Push(Hello());
    link.Push(Pair(S1, Id(0xB0), store.device, 123456));
    CHECK(link.phase() == LinkPhase::kSessionOpen && !link.state().ram.has_data);
    CHECK(Computers(link) == "mac*,build box,nabla (b3b3),Computer b2b2b2b2,nabla (b1b1)");
    CHECK(store.saves == 6);
    Pairing(link, S2, Id(0xB0), "mac");  // nothing new: nothing written
    CHECK(store.saves == 6 && link.phase() == LinkPhase::kSessionOpen);
    Pairing(link, S1, Id(0xB0), "studio");  // renamed
    CHECK(store.saves == 7 && store.hosts.front().name == "studio");
    // The list survives a restart.
    HostLink again(clock, store, 2);
    CHECK(Computers(again) == "studio,build box,nabla (b3b3),Computer b2b2b2b2,nabla (b1b1)");
    // A failed write of the order or name does not keep a known computer out.
    store.can_save = false;
    Pairing(link, S2, Id(0xB1), "nabla");
    CHECK(link.phase() == LinkPhase::kSessionOpen && store.saves == 7);
  }

  {  // A sixth needs a computer to remove, and until the touch nothing changes.
    Clock clock;
    Store store;
    for (uint8_t i = 0; i < 5; ++i) store.hosts.push_back({Id(0xB0 + i), "pc"});
    const auto before = store.hosts;
    HostLink link(clock, store, 1);
    Pairing(link, S1, Id(0xB0));
    link.Push(RamSnapshot(S1, 1));
    link.TakeOutgoing();
    Pairing(link, S2, H2, "pc");
    CHECK(MakeLinkView(link).prompt->full && MakeLinkView(link).prompt->label == "pc (a2a2)");
    link.Push(Snapshot(S2, 1, 900));
    link.Push(Snapshot(S1, 2, 900));
    CHECK(link.state().cpu.value_per_mille == 100);  // no data before the touch
    Answer(link, true);                              // no computer chosen
    Answer(link, true, Id(0xEE));                    // not one of them
    CHECK(link.pending() && link.TakeOutgoing().empty() && store.hosts == before);
    Answer(link, false);
    CHECK(ErrorCode(Out(link)) == 3 && store.hosts == before);
    Pairing(link, S2, H2, "pc");
    clock.now += kPairingConfirmTimeoutMs;
    link.Tick();
    CHECK(ErrorCode(Out(link)) == 3 && store.hosts == before);
    Pairing(link, S2, H2, "pc");
    store.can_save = false;
    Answer(link, true, Id(0xB3));
    CHECK(ErrorCode(Out(link)) == 3 && store.hosts == before && link.hosts() == before);
    CHECK(link.diagnostics().fault == LinkFault::kNotSaved);
    store.can_save = true;
    Pairing(link, S2, H2, "new");
    Answer(link, true, Id(0xB3));
    CHECK(Out(link).envelope.type == proto::MessageType::kPair);
    CHECK(Computers(link) == "new*,pc (b0b0),pc (b1b1),pc (b2b2),pc (b4b4)");
    CHECK(!link.state().ram.has_data);
    link.Push(Hello());
    link.TakeOutgoing();
    link.Push(Pair(S1, Id(0xB3), store.device, 123456));  // the removed one is a stranger
    CHECK(ErrorCode(Out(link)) == 2);
  }

  {  // An answer reaches only the request it was given for.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    const uint32_t shown = link.pending()->id;
    link.Push(Pair(S2, H2, Id(0), 654321));  // another one takes its place
    link.AnswerPairing(shown, true);
    CHECK(link.pending() && link.pending()->code == 654321u && store.hosts.empty());
    link.AnswerPairing(shown, false);
    CHECK(link.pending() && link.TakeOutgoing().empty());
    Answer(link, true);
    CHECK(store.hosts == PairedHosts{{H2}});
  }

  {  // Removing a computer by touch tells it, ends its session and clears its readings.
    Clock clock;
    Store store;
    store.hosts = {{H, "mac"}, {H2, "pc"}};
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    link.Push(RamSnapshot(S1, 1));
    link.TakeOutgoing();
    CHECK(link.Forget(H2));  // not connected: nothing else changes
    CHECK(link.TakeOutgoing().empty() && link.state().ram.has_data && Computers(link) == "mac*");
    store.can_save = false;
    CHECK(!link.Forget(H) && link.phase() == LinkPhase::kSessionOpen);
    CHECK(link.state().ram.has_data && Computers(link) == "mac*");
    store.can_save = true;
    CHECK(link.Forget(H));
    const auto told = Out(link);
    CHECK(ErrorCode(told) == 2 && told.envelope.session == S1);
    CHECK(link.phase() == LinkPhase::kNegotiated && store.hosts.empty());
    CHECK(!link.state().ram.has_data && !link.state().has_seen_host);
    link.Push(Snapshot(S1, 2, 900));
    CHECK(!link.state().has_seen_host);
  }

  {  // The stored list: exact round trip, anything else is refused.
    const PairedHosts hosts = {{H, "nabla"}, {H2, ""}, {S1, std::string(24, '~')}};
    const auto bytes = EncodePairedHosts(hosts);
    CHECK(DecodePairedHosts(bytes) == hosts);
    CHECK(DecodePairedHosts(EncodePairedHosts({})) == PairedHosts{});
    for (size_t n = 0; n < bytes.size(); ++n) {
      CHECK(!DecodePairedHosts(std::span(bytes).first(n)));
    }
    const auto changed = [&](size_t at, uint8_t value) {
      auto copy = bytes;
      copy[at] = value;
      return copy;
    };
    CHECK(!DecodePairedHosts(changed(0, 2)));     // another version
    CHECK(!DecodePairedHosts(changed(1, 6)));     // too many
    CHECK(!DecodePairedHosts(changed(1, 2)));     // bytes left over
    CHECK(!DecodePairedHosts(changed(18, 255)));  // a name past the end
    CHECK(!DecodePairedHosts(changed(19, '\n')));
    CHECK(!DecodePairedHosts(EncodePairedHosts({{H, "a"}, {H, "b"}})));
    CHECK(!DecodePairedHosts(EncodePairedHosts({{H, std::string(25, 'n')}})));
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
    store.hosts = {{H}};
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
    CHECK(store.hosts.empty() && link.phase() == LinkPhase::kNegotiated);
    link.Push(Command(S1, 7, 80, 1));  // retry after the session closed
    CHECK(Out(link).envelope.command->result == 1);
    link.Push(Snapshot(S1, 8, 100));
    CHECK(!link.state().has_seen_host);
  }

  {  // A repeated Pair for the open session is answered again and changes nothing.
    Clock clock;
    Store store;
    store.hosts = {{H}};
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
    CHECK(link.pending() && link.TakeOutgoing().empty());
    clock.now += 1;
    link.Tick();
    CHECK(ErrorCode(Out(link)) == 3);
  }

  {  // Commands share the session's sequence with snapshots.
    Clock clock;
    Store store;
    store.hosts = {{H}};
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
    CHECK(store.hosts.empty());
  }

  {  // Success is reported only once it is stored; a failure can be retried.
    Clock clock;
    Store store;
    store.hosts = {{H}};
    HostLink link(clock, store, 1);
    bool resettable = false;
    link.SetCalibrationResetHandler([&] { return resettable; });
    Pairing(link, S1, H);
    link.TakeOutgoing();
    store.can_save = false;
    link.Push(Command(S1, 1, 80, 1));
    CHECK(Out(link).envelope.command->result == 2);
    CHECK(!store.hosts.empty() && link.phase() == LinkPhase::kSessionOpen);
    store.can_save = true;
    link.Push(Command(S1, 2, 81, 2));
    CHECK(Out(link).envelope.command->result == 2);
    resettable = true;
    link.Push(Command(S1, 3, 81, 2));
    CHECK(Out(link).envelope.command->result == 0);
    link.Push(Command(S1, 4, 80, 1));
    CHECK(Out(link).envelope.command->result == 0);
    CHECK(store.hosts.empty() && link.phase() == LinkPhase::kNegotiated);
  }

  {  // Another computer never inherits the last one's readings; the same one keeps them.
    Clock clock;
    Store store;
    store.hosts = {{H}};
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    link.Push(RamSnapshot(S1, 1));
    Pairing(link, S2, H);  // the same one reconnects
    CHECK(link.state().ram.has_data);
    link.Push(Hello(1, 0, 1'700'000'000'000ULL));
    link.Push(Pair(S1, H2, Id(0), 222222));
    Answer(link, true);
    CHECK(!link.state().ram.has_data && !link.state().has_seen_host);
    CHECK(link.state().utc_anchor_ms == 1'700'000'000'000ULL);  // the new one's time stays
    link.Push(Snapshot(S1, 1, 500));
    CHECK(!link.state().ram.has_data && link.state().cpu.value_per_mille == 500);
  }

  {  // Readings stay after a disconnect and go stale; unpairing clears them.
    Clock clock;
    Store store;
    store.hosts = {{H}};
    HostLink link(clock, store, 1);
    Pairing(link, S1, H);
    link.Push(Snapshot(S1, 1, 420));
    link.Push(Hello());
    CHECK(link.state().cpu.value_per_mille == 420);
    clock.now += 4000;
    link.Tick();
    CHECK(link.state().connection == ConnectionState::kStale);
    link.Push(Pair(S2, H, Id(0), 123456));
    link.TakeOutgoing();
    link.Push(Command(S2, 1, 7, 1));
    CHECK(Out(link).envelope.command->result == 0);
    CHECK(store.hosts.empty() && !link.state().has_seen_host);
  }

  {  // The Host link view shows versions, the prompt, and refusal causes.
    Clock clock;
    Store store;
    HostLink link(clock, store, 1);
    auto view = MakeLinkView(link);
    CHECK(Details(view) == "Supported=1.0 Host=none Negotiated=none");
    CHECK(!view.prompt && view.computers.empty() && view.fault.empty());
    Pairing(link, S1, H);
    view = MakeLinkView(link);
    CHECK(view.prompt && view.prompt->code == "123456" && !view.prompt->full);
    CHECK(view.prompt->label == "Computer a1a1a1a1");
    CHECK(Details(view).find("Host=1.0") != std::string::npos);
    Answer(link, true);
    view = MakeLinkView(link);
    CHECK(!view.prompt && Computers(link) == "Computer a1a1a1a1*");
    Clock c2;
    Store s2;
    HostLink bad(c2, s2, 1);
    bad.Push(Hello(2, 0));
    view = MakeLinkView(bad);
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
    link.Push(Pair(S1, H, Id(0), 123456));
    Answer(link, true);
    CHECK(MakeCpuView(link.state(), clock.now).clock == "17:13");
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
