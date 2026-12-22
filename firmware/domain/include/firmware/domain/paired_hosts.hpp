// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <array>
#include <cstdint>
#include <optional>
#include <span>
#include <string>
#include <vector>

#include "protocol.hpp"

namespace firmware::domain {

namespace protocol = cyd::protocol;

using Identity = std::array<uint8_t, protocol::kSessionIdBytes>;

constexpr size_t kMaxPairedHosts = 5;

// A computer this display is paired with. The identity decides who it is; the
// name is only for people to read, and is empty for a Host that sent none.
struct PairedHost {
  Identity identity{};
  std::string name;
  bool operator==(const PairedHost&) const = default;
};

// Last connected first, at most kMaxPairedHosts.
using PairedHosts = std::vector<PairedHost>;

// The stored form of the whole list: version, count, then for each computer its
// identity, name length and name.
std::vector<uint8_t> EncodePairedHosts(const PairedHosts& hosts);
// Unset when the bytes are not a list this firmware could have written.
std::optional<PairedHosts> DecodePairedHosts(std::span<const uint8_t> bytes);

// What the display calls a computer: its name, with a few digits of its identity
// when another one in `hosts` has the same name, or "Computer 1a2b3c4d" without one.
std::string HostLabel(const PairedHost& host, const PairedHosts& hosts);

}  // namespace firmware::domain
