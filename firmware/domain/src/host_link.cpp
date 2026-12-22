// SPDX-License-Identifier: Apache-2.0
#include "firmware/domain/host_link.hpp"

#include <algorithm>
#include <utility>

namespace firmware::domain {

namespace {
constexpr size_t kMaxQueuedFrames = 8;
constexpr uint32_t kMaxMatchingCode = 999'999;
constexpr Identity kZeroIdentity{};
}  // namespace

HostLink::HostLink(const MonotonicClock& clock, PairingStore& store, uint32_t boot_identity)
    : clock_(clock), store_(store), feed_(clock, boot_identity) {
  feed_.RequireExplicitSession();
  feed_.SetControlHandler([this](const protocol::FrameStream::Result& r) { OnResult(r); });
}

void HostLink::Tick() {
  feed_.Tick();
  if (phase_ == LinkPhase::kAwaitingConfirmation &&
      clock_.NowMs() - pending_since_ms_ >= kPairingConfirmTimeoutMs) {
    ConfirmPairing(false);
  }
}

std::vector<std::vector<uint8_t>> HostLink::TakeOutgoing() { return std::exchange(outgoing_, {}); }

void HostLink::OnResult(const protocol::FrameStream::Result& result) {
  if (result.error == protocol::Error::kUnsupportedMajor) {
    diagnostics_.fault = LinkFault::kIncompatibleMajor;
    phase_ = LinkPhase::kIncompatible;
    CloseSession();
    SendError(LinkErrorCode::kIncompatible);
    return;
  }
  if (result.error != protocol::Error::kNone) return;
  const auto& envelope = result.decoded.envelope;
  switch (envelope.type) {
    case protocol::MessageType::kHello:
      OnHello(envelope);
      break;
    case protocol::MessageType::kPair:
      OnPair(envelope);
      break;
    case protocol::MessageType::kCommand:
      OnCommand(result.decoded);
      break;
    default:
      break;  // HelloReply/CommandReply/Error are Host-bound; ignore.
  }
}

void HostLink::OnHello(const protocol::Envelope& envelope) {
  if (!envelope.hello) return;
  const auto& hello = *envelope.hello;
  diagnostics_.host_major = hello.supported_major;
  diagnostics_.host_minor = hello.supported_minor;
  // A fresh Hello is a new connection attempt: the old session is over.
  CloseSession();
  if (hello.supported_major != diagnostics_.supported_major) {
    diagnostics_.fault = LinkFault::kIncompatibleMajor;
    diagnostics_.negotiated_minor.reset();
    phase_ = LinkPhase::kIncompatible;
    SendError(LinkErrorCode::kIncompatible);
    return;
  }
  diagnostics_.fault = LinkFault::kNone;
  diagnostics_.negotiated_minor = std::min(hello.supported_minor, diagnostics_.supported_minor);
  phase_ = LinkPhase::kNegotiated;
  if (hello.utc_ms) feed_.ApplyHostUtc(*hello.utc_ms, envelope.local_offset_minutes);

  protocol::Envelope reply;
  reply.type = protocol::MessageType::kHelloReply;
  reply.hello = protocol::HelloBody{.supported_major = diagnostics_.supported_major,
                                    .supported_minor = diagnostics_.supported_minor};
  Send(std::move(reply));
}

void HostLink::OnPair(const protocol::Envelope& envelope) {
  if (!envelope.pair || phase_ == LinkPhase::kIdle || phase_ == LinkPhase::kIncompatible ||
      envelope.pair->matching_code > kMaxMatchingCode) {
    SendError(LinkErrorCode::kBadRequest);
    return;
  }
  const auto& pair = *envelope.pair;
  // A repeat (the Host saw no reply): opening the session again would reset its
  // sequences and let old frames replay, and asking again would extend the prompt.
  if (phase_ == LinkPhase::kSessionOpen && envelope.session == session_ &&
      pair.sender_identity == host_) {
    SendPairReply();
    return;
  }
  if (phase_ == LinkPhase::kAwaitingConfirmation && envelope.session == pending_session_ &&
      pair.sender_identity == pending_host_ && pair.matching_code == pending_code_) {
    return;
  }
  const auto paired_host = store_.PairedHost();
  const bool names_this_device = pair.intended_peer_identity == kZeroIdentity ||
                                 pair.intended_peer_identity == store_.DeviceIdentity();
  if (paired_host && *paired_host == pair.sender_identity && names_this_device) {
    OpenSession(envelope.session, pair.sender_identity, pair.matching_code);
    return;
  }
  // A Host that names a display expects to be known. One that names none asks to
  // pair: with a Host already stored, the touch also decides to replace it, and
  // until then (or if declined) the stored one stays.
  if (pair.intended_peer_identity != kZeroIdentity) {
    diagnostics_.fault = LinkFault::kNotPairedWithHost;
    SendError(LinkErrorCode::kNotPairedWithYou);
    return;
  }
  pending_host_ = pair.sender_identity;
  pending_session_ = envelope.session;
  pending_code_ = pair.matching_code;
  pending_since_ms_ = clock_.NowMs();
  pending_replaces_ = paired_host.has_value();
  phase_ = LinkPhase::kAwaitingConfirmation;
}

void HostLink::ConfirmPairing(bool accepted) {
  if (phase_ != LinkPhase::kAwaitingConfirmation) return;
  if (!accepted || !store_.SavePairedHost(pending_host_)) {
    diagnostics_.fault = LinkFault::kDeclined;
    phase_ = LinkPhase::kNegotiated;
    SendError(LinkErrorCode::kDeclined);
    return;
  }
  OpenSession(pending_session_, pending_host_, pending_code_);
}

void HostLink::OpenSession(const Identity& session, const Identity& host, uint32_t code) {
  session_ = session;
  host_ = host;
  code_ = code;
  applied_command_.reset();
  tx_sequence_ = 0;
  // Another Mac must not appear beside the last one's readings.
  if (state_host_ && *state_host_ != host) feed_.ForgetHost();
  state_host_ = host;
  feed_.StartSession(session);
  phase_ = LinkPhase::kSessionOpen;
  diagnostics_.fault = LinkFault::kNone;
  SendPairReply();
}

void HostLink::SendPairReply() {
  protocol::Envelope reply;
  reply.type = protocol::MessageType::kPair;
  reply.session = session_;
  reply.pair = protocol::PairBody{.sender_identity = store_.DeviceIdentity(),
                                  .intended_peer_identity = host_,
                                  .matching_code = code_};
  Send(std::move(reply));
}

void HostLink::CloseSession() {
  feed_.EndSession();
  if (phase_ == LinkPhase::kSessionOpen || phase_ == LinkPhase::kAwaitingConfirmation) {
    phase_ = LinkPhase::kNegotiated;
  }
}

bool HostLink::Unpair() {
  if (!store_.ClearPairedHost()) return false;
  CloseSession();
  return true;
}

void HostLink::OnCommand(const protocol::Decoded& decoded) {
  const auto& envelope = decoded.envelope;
  if (!envelope.command || envelope.session != session_) return;
  const auto& command = *envelope.command;
  const bool retry = applied_command_ && applied_command_->identity == command.command_identity &&
                     applied_command_->operation == command.operation;
  const bool open = phase_ == LinkPhase::kSessionOpen;
  // A command uses up a sequence of the session, like a snapshot. A retry is
  // answered whatever its sequence, and even if the command itself closed the
  // session (unpair); anything new needs an open session and a new sequence.
  const bool in_sequence = open && feed_.AcceptSequence(decoded);
  if (!retry && !in_sequence) return;
  uint8_t result = 2;  // rejected
  bool close_after = false;
  if (retry) {
    result = 1;  // already applied
  } else if (command.operation == 1) {
    // Success is only reported once it is stored: the Host forgets this display on it.
    close_after = store_.ClearPairedHost();
    result = close_after ? 0 : 2;
  } else if (command.operation == 2) {
    result = (calibration_reset_ && calibration_reset_()) ? 0 : 2;
  }
  if (result == 0) {
    applied_command_ = AppliedCommand{command.command_identity, command.operation};
  }
  protocol::Envelope reply;
  reply.type = protocol::MessageType::kCommandReply;
  reply.session = session_;
  reply.command = protocol::CommandBody{.command_identity = command.command_identity,
                                        .operation = command.operation,
                                        .result = result};
  Send(std::move(reply));
  if (close_after) CloseSession();
}

void HostLink::SendError(LinkErrorCode code) {
  protocol::Envelope error;
  error.type = protocol::MessageType::kError;
  error.body = {static_cast<uint8_t>(code)};
  Send(std::move(error));
}

void HostLink::Send(protocol::Envelope envelope) {
  envelope.sequence = ++tx_sequence_;
  std::vector<uint8_t> frame;
  if (protocol::Encode(envelope, &frame) != protocol::Error::kNone) return;
  if (outgoing_.size() >= kMaxQueuedFrames) outgoing_.erase(outgoing_.begin());
  outgoing_.push_back(std::move(frame));
}

}  // namespace firmware::domain
