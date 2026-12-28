// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <cstddef>
#include <cstdint>

namespace firmware::domain {

// Picks the least recently seen entry of a full table, the first in table order
// among equals. Entries of one window share a time, so a full scan for each new
// address would find the same time again and again; this goes on where the last
// pick stopped and scans again only when no entry of that time is left.
//
// Between two Restart calls an entry may only be picked and replaced, or become
// newer. After anything else, call Restart.
class EvictionCursor {
 public:
  void Restart() { next_ = kDone; }

  // `seen(i)` is entry i's time, smaller for older. `size` is 1 to 254.
  template <typename Seen>
  size_t Pick(size_t size, Seen seen) {
    for (size_t i = next_; i < size; ++i) {
      if (seen(i) == oldest_) return Take(i);
    }
    size_t oldest = 0;
    oldest_ = seen(0);
    for (size_t i = 1; i < size; ++i) {
      const uint32_t at = seen(i);
      if (at < oldest_) {
        oldest_ = at;
        oldest = i;
      }
    }
    return Take(oldest);
  }

 private:
  static constexpr uint8_t kDone = 0xff;
  size_t Take(size_t index) {
    next_ = static_cast<uint8_t>(index + 1);
    return index;
  }

  uint32_t oldest_ = 0;
  uint8_t next_ = kDone;
};

}  // namespace firmware::domain
