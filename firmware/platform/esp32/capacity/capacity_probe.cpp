// SPDX-License-Identifier: Apache-2.0
#include "capacity/capacity_probe.hpp"

#include <lvgl.h>

#include <algorithm>
#include <atomic>
#include <iterator>

#include "esp_system.h"

namespace firmware::platform::esp32::capacity {

namespace {

constexpr size_t kMaxTrackedTasks = 8;

struct TrackedTask {
  const char* name = nullptr;
  TaskHandle_t handle = nullptr;
};

TrackedTask g_tracked_tasks[kMaxTrackedTasks];
size_t g_tracked_task_count = 0;
portMUX_TYPE g_tracked_tasks_lock = portMUX_INITIALIZER_UNLOCKED;

struct LvglPool {
  uint32_t total_bytes = 0;
  uint32_t peak_used_bytes = 0;
  uint32_t available_bytes = 0;
};

// Hands g_lvgl_pool between two tasks: the app loop writes it only while this is
// true, and clears it when done; the sampling task reads it only once false.
std::atomic<bool> g_lvgl_requested{false};
LvglPool g_lvgl_pool;

LvglPool RequestLvglPool() {
  constexpr int kWaitTicks = pdMS_TO_TICKS(500);
  g_lvgl_requested.store(true, std::memory_order_release);
  for (int i = 0; i < kWaitTicks; ++i) {
    if (!g_lvgl_requested.load(std::memory_order_acquire)) return g_lvgl_pool;
    vTaskDelay(1);
  }
  return {};  // the app loop is stuck; the request stays, so nothing reads a half-written pool
}

LvglPool ReadLvglPool() {
  lv_mem_monitor_t mon;
  lv_mem_monitor(&mon);
  return {static_cast<uint32_t>(mon.total_size), static_cast<uint32_t>(mon.max_used),
          static_cast<uint32_t>(mon.free_size)};
}

firmware::domain::capacity::CapacitySample MakeSample(const std::string& build_identity,
                                                      const LvglPool& pool);

}  // namespace

void RegisterTask(const char* name, TaskHandle_t handle) {
  taskENTER_CRITICAL(&g_tracked_tasks_lock);
  if (g_tracked_task_count < kMaxTrackedTasks) {
    g_tracked_tasks[g_tracked_task_count++] = TrackedTask{name, handle};
  }
  taskEXIT_CRITICAL(&g_tracked_tasks_lock);
}

void ServeLvglSample() {
  if (!g_lvgl_requested.load(std::memory_order_acquire)) return;
  g_lvgl_pool = ReadLvglPool();
  g_lvgl_requested.store(false, std::memory_order_release);
}

firmware::domain::capacity::CapacitySample Sample(const std::string& build_identity) {
  return MakeSample(build_identity, RequestLvglPool());
}

firmware::domain::capacity::CapacitySample SampleOnAppLoop(const std::string& build_identity) {
  return MakeSample(build_identity, ReadLvglPool());
}

namespace {

firmware::domain::capacity::CapacitySample MakeSample(const std::string& build_identity,
                                                      const LvglPool& pool) {
  firmware::domain::capacity::CapacitySample sample;
  sample.build_identity = build_identity;

  sample.lvgl_pool_total_bytes = pool.total_bytes;
  sample.lvgl_pool_peak_used_bytes = pool.peak_used_bytes;
  sample.lvgl_pool_available_bytes = pool.available_bytes;

  sample.free_heap_bytes = esp_get_free_heap_size();
  sample.minimum_free_heap_bytes = esp_get_minimum_free_heap_size();

  TrackedTask tasks[kMaxTrackedTasks];
  taskENTER_CRITICAL(&g_tracked_tasks_lock);
  const size_t count = g_tracked_task_count;
  std::copy(std::begin(g_tracked_tasks), std::end(g_tracked_tasks), tasks);
  taskEXIT_CRITICAL(&g_tracked_tasks_lock);
  for (size_t i = 0; i < count; ++i) {
    const TrackedTask& task = tasks[i];
    // uxTaskGetStackHighWaterMark returns the low-water mark in
    // StackType_t words, not bytes; FreeRTOS's own docs specify this.
    const UBaseType_t low_water_words = uxTaskGetStackHighWaterMark(task.handle);
    sample.task_stacks.push_back(firmware::domain::capacity::TaskStackSample{
        .task_name = task.name,
        .stack_low_water_mark_bytes =
            static_cast<uint32_t>(low_water_words) * static_cast<uint32_t>(sizeof(StackType_t)),
    });
  }

  return sample;
}

}  // namespace

}  // namespace firmware::platform::esp32::capacity
