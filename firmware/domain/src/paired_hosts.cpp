// SPDX-License-Identifier: Apache-2.0
#include "firmware/domain/paired_hosts.hpp"

#include <algorithm>

namespace firmware::domain {
namespace {

constexpr uint8_t kListVersion = 1;

std::string Hex(const Identity& identity, size_t bytes) {
  constexpr char kDigits[] = "0123456789abcdef";
  std::string text;
  for (size_t i = 0; i < bytes; ++i) {
    text += kDigits[identity[i] >> 4];
    text += kDigits[identity[i] & 0xf];
  }
  return text;
}

}  // namespace

std::vector<uint8_t> EncodePairedHosts(const PairedHosts& hosts) {
  std::vector<uint8_t> bytes = {kListVersion, static_cast<uint8_t>(hosts.size())};
  for (const auto& host : hosts) {
    bytes.insert(bytes.end(), host.identity.begin(), host.identity.end());
    bytes.push_back(static_cast<uint8_t>(host.name.size()));
    bytes.insert(bytes.end(), host.name.begin(), host.name.end());
  }
  return bytes;
}

std::optional<PairedHosts> DecodePairedHosts(std::span<const uint8_t> bytes) {
  if (bytes.size() < 2 || bytes[0] != kListVersion || bytes[1] > kMaxPairedHosts) {
    return std::nullopt;
  }
  const size_t count = bytes[1];
  bytes = bytes.subspan(2);
  PairedHosts hosts;
  for (size_t i = 0; i < count; ++i) {
    PairedHost host;
    const size_t fixed = host.identity.size() + 1;
    if (bytes.size() < fixed) return std::nullopt;
    std::copy_n(bytes.begin(), host.identity.size(), host.identity.begin());
    const size_t length = bytes[fixed - 1];
    if (length > protocol::kMaxHostNameBytes || bytes.size() - fixed < length) return std::nullopt;
    const auto name = bytes.subspan(fixed, length);
    const bool printable =
        std::all_of(name.begin(), name.end(), [](uint8_t c) { return c >= 0x20 && c <= 0x7e; });
    const bool repeated = std::any_of(hosts.begin(), hosts.end(), [&](const PairedHost& other) {
      return other.identity == host.identity;
    });
    if (!printable || repeated) return std::nullopt;
    host.name.assign(name.begin(), name.end());
    hosts.push_back(std::move(host));
    bytes = bytes.subspan(fixed + length);
  }
  if (!bytes.empty()) return std::nullopt;
  return hosts;
}

std::string HostLabel(const PairedHost& host, const PairedHosts& hosts) {
  if (host.name.empty()) return "Computer " + Hex(host.identity, 4);
  const bool shared = std::any_of(hosts.begin(), hosts.end(), [&](const PairedHost& other) {
    return other.identity != host.identity && other.name == host.name;
  });
  return shared ? host.name + " (" + Hex(host.identity, 2) + ")" : host.name;
}

}  // namespace firmware::domain
