// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <optional>
#include <string>
#include <vector>

#include "firmware/domain/host_link.hpp"

namespace firmware::domain {

// One Host link detail row: "Negotiated" / "1.0".
struct LinkDetail {
  std::string label;
  std::string value;
};

// A paired computer as the display lists it.
struct ComputerRow {
  Identity identity{};
  std::string label;
  bool connected = false;
};

// A computer that asks to pair.
struct PairingPrompt {
  uint32_t request = 0;  // changes with every new request; answers carry it back
  std::string label;
  std::string code;   // six digits
  bool full = false;  // accepting needs one of `computers` to remove
};

// The pairing prompt and the Host link details as plain values, so the board
// and simulator render identically and tests need no LVGL.
struct LinkView {
  std::optional<PairingPrompt> prompt;  // set while a touch decision is pending
  std::vector<ComputerRow> computers;   // last connected first, at most kMaxPairedHosts
  std::vector<LinkDetail> details;      // versions, one row each
  std::string fault;                    // visible incompatibility/refusal cause, else empty
};

LinkView MakeLinkView(const HostLink& link);

}  // namespace firmware::domain
