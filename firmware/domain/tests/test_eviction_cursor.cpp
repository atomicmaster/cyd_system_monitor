// SPDX-License-Identifier: Apache-2.0
// Every pick must be a least recently seen entry, whatever happened before it in
// the window: checked against a full scan over random windows.
#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <random>

#include "firmware/domain/eviction_cursor.hpp"

using firmware::domain::EvictionCursor;

int main() {
  constexpr size_t kEntries = 64;
  std::mt19937 random(1);
  std::array<uint32_t, kEntries> seen{};  // 0: free
  EvictionCursor cursor;
  uint32_t picks = 0, wrong = 0;
  for (uint32_t window = 1; window <= 20'000; ++window) {
    cursor.Restart();
    // Two windows may share a time: the WiFi table counts in 100 ms.
    const uint32_t now = window / 2 + 1;
    const uint32_t records = random() % 129;
    const uint32_t new_share = random() % 101;
    for (uint32_t i = 0; i < records; ++i) {
      if (random() % 100 >= new_share) {
        seen[random() % kEntries] = now;  // sighted again
      } else if (random() % 50 == 0) {
        seen[random() % kEntries] = 0;  // freed within the window
        cursor.Restart();
      } else {
        const size_t at = cursor.Pick(kEntries, [&](size_t k) { return seen[k]; });
        ++picks;
        if (at >= kEntries || seen[at] != *std::min_element(seen.begin(), seen.end())) ++wrong;
        if (at < kEntries) seen[at] = now;
      }
    }
  }
  if (wrong != 0 || picks < 100'000) {
    std::fprintf(stderr, "FAIL: %u of %u picks were not the oldest\n", wrong, picks);
    return 1;
  }
  std::printf("eviction cursor: %u picks ok\n", picks);
  return 0;
}
