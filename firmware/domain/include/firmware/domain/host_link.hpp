// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <cstdint>
#include <functional>
#include <optional>
#include <span>
#include <vector>

#include "firmware/domain/host_feed.hpp"
#include "firmware/domain/paired_hosts.hpp"
#include "protocol.hpp"

namespace firmware::domain {

// The computers this display is paired with, kept across restarts (NVS on the
// board, in memory in tests). Identities are confirmation data, not secrets.
class PairingStore {
 public:
  virtual ~PairingStore() = default;
  virtual Identity DeviceIdentity() = 0;
  // Read once, when the link starts.
  virtual PairedHosts LoadPairedHosts() = 0;
  // Replaces the whole list in one step: after a failure or a power cut the old
  // one is still there.
  virtual bool SavePairedHosts(const PairedHosts& hosts) = 0;
};

enum class LinkPhase { kIdle, kNegotiated, kAwaitingConfirmation, kSessionOpen, kIncompatible };

// Why the link refused the Host; surfaced on the About/diagnostics screen.
enum class LinkFault : uint8_t {
  kNone,
  kIncompatibleMajor,
  kNotPairedWithHost,
  kDeclined,
  kNotSaved,
};

// Wire values of the one-byte Error body (see CORE_PROTOCOL.md).
enum class LinkErrorCode : uint8_t {
  kIncompatible = 1,
  kNotPairedWithYou = 2,
  kDeclined = 3,
  kBadRequest = 4,
};

constexpr uint64_t kPairingConfirmTimeoutMs = 60'000;

struct LinkDiagnostics {
  uint8_t supported_major = 1;
  uint8_t supported_minor = 0;
  std::optional<uint8_t> host_major;  // unset until a Hello decodes
  std::optional<uint8_t> host_minor;
  std::optional<uint8_t> negotiated_minor;
  LinkFault fault = LinkFault::kNone;
};

// A computer waiting for the touch that pairs it.
struct PairingRequest {
  uint32_t id = 0;  // new for every request, so an answer cannot reach another one
  PairedHost host;
  uint32_t code = 0;
};

// Device side of the negotiated link: Hello/HelloReply, Pair with touch
// confirmation, session start, and the bounded unpair/calibration-reset
// commands. Owns the HostFeed so snapshots are only applied inside a
// session the link opened.
class HostLink {
 public:
  HostLink(const MonotonicClock& clock, PairingStore& store, uint32_t boot_identity);

  void Push(std::span<const uint8_t> bytes) { feed_.Push(bytes); }
  void Tick();
  // Frames to write to the Host, oldest first.
  std::vector<std::vector<uint8_t>> TakeOutgoing();

  // The touch decision on the request shown. An answer to an older request does
  // nothing. When `full()`, accepting needs the computer to `remove`; without a
  // stored one nothing happens and the request keeps waiting.
  void AnswerPairing(uint32_t request, bool accepted, std::optional<Identity> remove = {});
  // Forgets a computer by touch: its readings leave the display and, if it is
  // connected, it is told and its session ends. False, with nothing changed, when
  // the store could not forget it.
  // By value: the caller may name an entry of `hosts()`, which this replaces.
  bool Forget(Identity host);
  // Runs when a Host asks for a calibration reset; returns whether it applied
  // durably. A refusal is not cached, so the Host may ask again.
  void SetCalibrationResetHandler(std::function<bool()> handler) {
    calibration_reset_ = std::move(handler);
  }

  LinkPhase phase() const { return phase_; }
  const PairingRequest* pending() const {
    return phase_ == LinkPhase::kAwaitingConfirmation ? &pending_ : nullptr;
  }
  const PairedHosts& hosts() const { return hosts_; }
  bool full() const { return hosts_.size() >= kMaxPairedHosts; }
  // The computer whose session is open.
  const Identity* connected_host() const {
    return phase_ == LinkPhase::kSessionOpen ? &host_ : nullptr;
  }
  const LinkDiagnostics& diagnostics() const { return diagnostics_; }
  const HostFeed& feed() const { return feed_; }
  const HostState& state() const { return feed_.state(); }

 private:
  const MonotonicClock& clock_;
  PairingStore& store_;
  PairedHosts hosts_;
  HostFeed feed_;
  LinkPhase phase_ = LinkPhase::kIdle;
  LinkDiagnostics diagnostics_;
  std::vector<std::vector<uint8_t>> outgoing_;
  uint32_t tx_sequence_ = 0;

  PairingRequest pending_;
  Identity pending_session_{};
  uint64_t pending_since_ms_ = 0;

  // The clock of the last Hello, applied only once its computer has a session.
  struct HelloTime {
    uint64_t utc_ms;
    std::optional<int16_t> offset_minutes;
    uint64_t received_ms;
  };
  std::optional<HelloTime> hello_time_;

  Identity session_{};
  Identity host_{};
  uint32_t code_ = 0;
  // The Host whose readings the feed retains.
  std::optional<Identity> state_host_;
  // The last command that applied, so a retry repeats its outcome.
  struct AppliedCommand {
    uint32_t identity;
    uint8_t operation;
  };
  std::optional<AppliedCommand> applied_command_;

  std::function<bool()> calibration_reset_;

  void OnResult(const protocol::FrameStream::Result& result);
  void OnHello(const protocol::Envelope& envelope);
  void OnPair(const protocol::Envelope& envelope);
  void OnCommand(const protocol::Decoded& decoded);
  void OpenSession(const Identity& session, const Identity& host, uint32_t code);
  void SendPairReply();
  void CloseSession();
  // Puts a computer first in the stored list, in place of `remove` if given.
  bool Remember(PairedHost host, std::optional<Identity> remove = {});
  bool Erase(const Identity& host);
  void SendError(LinkErrorCode code, const Identity& session = {});
  void Send(protocol::Envelope envelope);
};

}  // namespace firmware::domain
