// SPDX-License-Identifier: Apache-2.0
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <vector>

#include "firmware/domain/radio_view.hpp"

namespace {

int failures = 0;

void Expect(bool condition, const char* what) {
  if (!condition) {
    std::fprintf(stderr, "FAIL: %s\n", what);
    ++failures;
  }
}

bool Escapes(const std::vector<uint8_t>& label, const char* expected) {
  return std::strcmp(firmware::domain::EscapeLabel(label).data(), expected) == 0;
}

}  // namespace

int main() {
  Expect(Escapes({}, ""), "an empty label is an empty string");
  Expect(Escapes({'C', 'a', 'f', 'e', ' ', '2'}, "Cafe 2"), "printable ASCII is kept");
  Expect(Escapes({'a', '\\', 'x'}, "a\\\\x"), "a backslash cannot fake an escape");
  Expect(Escapes({0x00, 0x1b, 0x7f, 0xff}, "\\x00\\x1b\\x7f\\xff"), "other bytes become hex");

  const std::vector<uint8_t> longest(firmware::domain::kMaxLabelBytes, 0xff);
  const auto escaped = firmware::domain::EscapeLabel(longest);
  Expect(std::strlen(escaped.data()) == firmware::domain::kEscapedLabelSize - 1,
         "the longest label fills the buffer and stays terminated");
  const std::vector<uint8_t> too_long(firmware::domain::kMaxLabelBytes + 8, 'a');
  Expect(std::strlen(firmware::domain::EscapeLabel(too_long).data()) ==
             firmware::domain::kMaxLabelBytes,
         "bytes beyond the limit are ignored");

  return failures == 0 ? 0 : 1;
}
