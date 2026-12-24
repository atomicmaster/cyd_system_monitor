// SPDX-License-Identifier: Apache-2.0
#include <cstdint>
#include <cstdio>

#include "firmware/domain/loop_sleep.hpp"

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
  using firmware::domain::LoopSleepTicks;
  constexpr uint32_t kMaxMs = 20;
  constexpr uint32_t kTickMs = 10;

  bool sleeps = true;
  for (uint32_t due_ms = 0; due_ms <= 100; ++due_ms) {
    sleeps = sleeps && LoopSleepTicks(due_ms, kMaxMs, kTickMs) >= 1;
  }
  Expect(sleeps, "every wait sleeps at least one tick, so the loop never spins");

  Expect(LoopSleepTicks(1, kMaxMs, kTickMs) == 1, "a wait shorter than a tick takes one");
  Expect(LoopSleepTicks(10, kMaxMs, kTickMs) == 1, "a wait of one tick takes one");
  Expect(LoopSleepTicks(11, kMaxMs, kTickMs) == 2, "a wait between ticks rounds up");
  Expect(LoopSleepTicks(500, kMaxMs, kTickMs) == 2, "a long wait is capped");
  Expect(LoopSleepTicks(0, kMaxMs, kTickMs) == 2, "0 takes the cap");
  Expect(LoopSleepTicks(UINT32_MAX, kMaxMs, kTickMs) == 2, "LV_NO_TIMER_READY takes the cap");

  return failures == 0 ? 0 : 1;
}
