// SPDX-License-Identifier: Apache-2.0
#include "firmware/domain/radio_view.hpp"

#include <algorithm>

namespace firmware::domain {

EscapedLabel EscapeLabel(std::span<const uint8_t> label) {
  constexpr char kHex[] = "0123456789abcdef";
  EscapedLabel out{};
  size_t size = 0;
  for (const uint8_t byte : label.first(std::min(label.size(), kMaxLabelBytes))) {
    if (byte == '\\') {
      out[size++] = '\\';
      out[size++] = '\\';
    } else if (byte >= 0x20 && byte < 0x7f) {
      out[size++] = static_cast<char>(byte);
    } else {
      out[size++] = '\\';
      out[size++] = 'x';
      out[size++] = kHex[byte >> 4];
      out[size++] = kHex[byte & 0xf];
    }
  }
  return out;
}

}  // namespace firmware::domain
