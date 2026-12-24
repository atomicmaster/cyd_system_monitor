// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <cstdint>

namespace firmware::domain {

// How many whole scheduler ticks the app loop sleeps after lv_timer_handler()
// said the next timer is due in `due_ms`. A tick is longer than many of those
// waits (10 ms on the board), so the wait rounds up: rounded down it becomes a
// sleep of zero ticks, and the loop spins until the timer is due. Never more
// than `max_ms`, which also stands in for 0 and for LV_NO_TIMER_READY.
constexpr uint32_t LoopSleepTicks(uint32_t due_ms, uint32_t max_ms, uint32_t tick_ms) {
  const uint32_t sleep_ms = due_ms > 0 && due_ms < max_ms ? due_ms : max_ms;
  return (sleep_ms + tick_ms - 1) / tick_ms;
}

}  // namespace firmware::domain
