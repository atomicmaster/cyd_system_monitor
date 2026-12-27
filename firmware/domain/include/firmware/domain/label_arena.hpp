// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <cstring>

#include "firmware/domain/observation_record.hpp"

namespace firmware::domain {

// Label bytes (SSIDs, packed BLE fields) kept beside samples or records. Append only,
// until Reset. A reference is the entry's offset in 4-byte units.
template <size_t N>
class LabelArena {
  static_assert(N % 4 == 0 && N <= 1024, "references are one byte of 4-byte units");

 public:
  // kNoLabel when the label is empty or does not fit.
  uint8_t Add(const uint8_t* data, uint8_t length) {
    const size_t size = (size_t{length} + 1 + 3) & ~size_t{3};
    if (length == 0 || used_ + size > N || used_ / 4 >= kHiddenLabel) return kNoLabel;
    bytes_[used_] = length;
    std::memcpy(&bytes_[used_ + 1], data, length);
    const auto ref = static_cast<uint8_t>(used_ / 4);
    used_ += size;
    return ref;
  }
  // Like Add, but an equal label already held is reused.
  uint8_t Intern(const uint8_t* data, uint8_t length) {
    for (size_t at = 0; at < used_; at += (size_t{bytes_[at]} + 1 + 3) & ~size_t{3}) {
      if (bytes_[at] == length && std::memcmp(&bytes_[at + 1], data, length) == 0) {
        return static_cast<uint8_t>(at / 4);
      }
    }
    return Add(data, length);
  }
  // `ref` comes from Add or Intern since the last Reset, or is kNoLabel or
  // kHiddenLabel.
  LabelView Get(uint8_t ref) const {
    if (ref >= kHiddenLabel) return {nullptr, 0, ref == kHiddenLabel};
    const size_t at = size_t{ref} * 4;
    return {&bytes_[at + 1], bytes_[at], false};
  }
  void Reset() { used_ = 0; }

 private:
  std::array<uint8_t, N> bytes_{};
  size_t used_ = 0;
};

// The labels of one window's records, held by the radio task.
using WindowLabels = LabelArena<1024>;

}  // namespace firmware::domain
