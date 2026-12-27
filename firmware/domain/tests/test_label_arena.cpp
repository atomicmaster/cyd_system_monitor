// SPDX-License-Identifier: Apache-2.0
#include <cstdint>
#include <cstdio>
#include <cstring>

#include "firmware/domain/label_arena.hpp"

namespace {

int failures = 0;

void Expect(bool condition, const char* what) {
  if (!condition) {
    std::fprintf(stderr, "FAIL: %s\n", what);
    ++failures;
  }
}

}  // namespace

int main() {
  using namespace firmware::domain;
  WindowLabels labels;
  const uint8_t cafe[] = {'C', 'a', 'f', 'e'};
  const uint8_t home[] = {'H', 'o', 'm', 'e', '1'};

  const uint8_t first = labels.Intern(cafe, sizeof cafe);
  const uint8_t second = labels.Intern(home, sizeof home);
  Expect(first != second, "different labels get their own entries");
  Expect(labels.Intern(cafe, sizeof cafe) == first, "an equal label is reused");
  const LabelView view = labels.Get(second);
  Expect(view.length == sizeof home && std::memcmp(view.data, home, sizeof home) == 0,
         "a label reads back as it was");

  Expect(labels.Add(cafe, 0) == kNoLabel, "an empty label takes no entry");
  Expect(labels.Get(kNoLabel).data == nullptr && !labels.Get(kNoLabel).hidden,
         "no label reads as absent");
  Expect(labels.Get(kHiddenLabel).data == nullptr && labels.Get(kHiddenLabel).hidden,
         "a hidden label reads as hidden");

  // Fill it with the smallest entries: no reference may be one of the two
  // special values.
  labels.Reset();
  size_t kept = 0;
  bool distinct = true;
  for (int i = 0; i < 400; ++i) {
    const auto byte = static_cast<uint8_t>(i);
    const uint8_t ref = labels.Add(&byte, 1);
    if (ref == kNoLabel) continue;
    distinct = distinct && ref < kHiddenLabel && *labels.Get(ref).data == byte;
    ++kept;
  }
  Expect(distinct && kept == kHiddenLabel, "a full arena refuses more and keeps what it has");

  return failures == 0 ? 0 : 1;
}
