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
    : clock_(clock), store_(store), hosts_(store.LoadPairedHosts()), feed_(clock, boot_identity) {
  feed_.RequireExplicitSession();
  feed_.SetControlHandler([this](const protocol::FrameStream::Result& r) { OnResult(r); });
}

void HostLink::Tick() {
  feed_.Tick();
  if (phase_ == LinkPhase::kAwaitingConfirmation &&
      clock_.NowMs() - pending_since_ms_ >= kPairingConfirmTimeoutMs) {
    AnswerPairing(pending_.id, false);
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
  hello_time_.reset();
  if (hello.utc_ms) {
    hello_time_ = HelloTime{*hello.utc_ms, envelope.local_offset_minutes, clock_.NowMs()};
  }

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
      pair.sender_identity == pending_.host.identity && pair.matching_code == pending_.code) {
    return;
  }
  const bool known = std::any_of(hosts_.begin(), hosts_.end(), [&](const PairedHost& host) {
    return host.identity == pair.sender_identity;
  });
  const bool names_this_device = pair.intended_peer_identity == kZeroIdentity ||
                                 pair.intended_peer_identity == store_.DeviceIdentity();
  if (known && names_this_device) {
    // Only the order and the name can change here, so a failed save is harmless.
    Remember({pair.sender_identity, pair.name});
    OpenSession(envelope.session, pair.sender_identity, pair.matching_code);
    return;
  }
  // A Host that names a display expects to be known. One that names none asks to
  // pair, which needs a touch and, with every place taken, a computer to remove.
  if (pair.intended_peer_identity != kZeroIdentity) {
    diagnostics_.fault = LinkFault::kNotPairedWithHost;
    SendError(LinkErrorCode::kNotPairedWithYou);
    return;
  }
  CloseSession();
  pending_ = {pending_.id + 1, {pair.sender_identity, pair.name}, pair.matching_code};
  pending_session_ = envelope.session;
  pending_since_ms_ = clock_.NowMs();
  phase_ = LinkPhase::kAwaitingConfirmation;
}

void HostLink::AnswerPairing(uint32_t request, bool accepted, std::optional<Identity> remove) {
  if (pending() == nullptr || pending_.id != request) return;
  if (!full()) {
    remove.reset();
  } else if (accepted &&
             (!remove || std::none_of(hosts_.begin(), hosts_.end(), [&](const PairedHost& host) {
               return host.identity == *remove;
             }))) {
    return;
  }
  if (!accepted || !Remember(pending_.host, remove)) {
    diagnostics_.fault = accepted ? LinkFault::kNotSaved : LinkFault::kDeclined;
    phase_ = LinkPhase::kNegotiated;
    SendError(LinkErrorCode::kDeclined);
    return;
  }
  OpenSession(pending_session_, pending_.host.identity, pending_.code);
}

bool HostLink::Remember(PairedHost host, std::optional<Identity> remove) {
  PairedHosts next = {host};
  for (const auto& stored : hosts_) {
    if (stored.identity == host.identity) {
      if (host.name.empty()) next.front().name = stored.name;
    } else if (stored.identity != remove) {
      next.push_back(stored);
    }
  }
  if (next == hosts_) return true;
  if (!store_.SavePairedHosts(next)) return false;
  hosts_ = std::move(next);
  return true;
}

bool HostLink::Erase(const Identity& host) {
  PairedHosts next = hosts_;
  std::erase_if(next, [&](const PairedHost& stored) { return stored.identity == host; });
  if (next.size() != hosts_.size()) {
    if (!store_.SavePairedHosts(next)) return false;
    hosts_ = std::move(next);
  }
  if (state_host_ == host) {
    feed_.ForgetHost();
    state_host_.reset();
  }
  return true;
}

bool HostLink::Forget(const Identity& host) {
  if (!Erase(host)) return false;
  if (connected_host() != nullptr && host_ == host) {
    SendError(LinkErrorCode::kNotPairedWithYou, session_);
    CloseSession();
  }
  return true;
}

void HostLink::OpenSession(const Identity& session, const Identity& host, uint32_t code) {
  session_ = session;
  host_ = host;
  code_ = code;
  applied_command_.reset();
  tx_sequence_ = 0;
  // Another computer must not appear beside the last one's readings.
  if (state_host_ && *state_host_ != host) feed_.ForgetHost();
  state_host_ = host;
  if (hello_time_) {
    feed_.ApplyHostUtc(hello_time_->utc_ms + (clock_.NowMs() - hello_time_->received_ms),
                       hello_time_->offset_minutes);
    hello_time_.reset();
  }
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
    close_after = Erase(host_);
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

void HostLink::SendError(LinkErrorCode code, const Identity& session) {
  protocol::Envelope error;
  error.session = session;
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
