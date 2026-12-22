// SPDX-License-Identifier: Apache-2.0
#include "firmware/domain/link_view.hpp"

#include <cstdio>

namespace firmware::domain {
namespace {

std::string Version(uint8_t major, uint8_t minor) {
  return std::to_string(major) + "." + std::to_string(minor);
}

const char* FaultText(LinkFault fault) {
  switch (fault) {
    case LinkFault::kIncompatibleMajor:
      return "Incompatible protocol: Host data rejected";
    case LinkFault::kNotPairedWithHost:
      return "Not paired: start pairing on the computer";
    case LinkFault::kDeclined:
      return "Pairing declined or timed out";
    case LinkFault::kNotSaved:
      return "The pairing could not be saved";
    case LinkFault::kNone:
      break;
  }
  return "";
}

}  // namespace

LinkView MakeLinkView(const HostLink& link) {
  const auto& d = link.diagnostics();
  LinkView view;
  if (const auto* pending = link.pending()) {
    char code[8];
    std::snprintf(code, sizeof(code), "%06u", static_cast<unsigned>(pending->code));
    view.prompt =
        PairingPrompt{pending->id, HostLabel(pending->host, link.hosts()), code, link.full()};
  }
  const auto* connected = link.connected_host();
  for (const auto& host : link.hosts()) {
    view.computers.push_back({host.identity, HostLabel(host, link.hosts()),
                              connected != nullptr && *connected == host.identity});
  }
  view.details = {
      {"Supported", Version(d.supported_major, d.supported_minor)},
      {"Host", d.host_major ? Version(*d.host_major, d.host_minor.value_or(0)) : "none"},
      {"Negotiated", d.negotiated_minor ? Version(d.supported_major, *d.negotiated_minor) : "none"},
  };
  view.fault = FaultText(d.fault);
  return view;
}

}  // namespace firmware::domain
