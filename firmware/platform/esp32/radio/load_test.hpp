// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <cstdint>
#include <string>
#include <vector>

#include "firmware/domain/coverage.hpp"
#include "sdkconfig.h"

namespace firmware::platform::esp32::radio {

class HciTransport;

// The radio load test (TB10, TB11): with CONFIG_CYD_RADIO_LOAD_TEST the firmware
// feeds itself 500 WiFi frames/s and 500 BLE reports/s while a window of that
// radio is open, on top of what the radio really receives, and times each
// receive stage. Packets are made in memory (firmware/domain/load_traffic.hpp)
// and enter where the drivers deliver theirs; nothing is transmitted. In every
// other build the hooks below are empty.
namespace load_test {

// What is timed per window, by the clock: whatever interrupted a stage counts
// too. kRadioTaskOwn is kRadioTask without other tasks' time; it is filled in by
// timing kRadioTask.
enum class Stage : uint8_t { kWifiCallback, kHciWorker, kRadioTask, kRadioTaskOwn };
inline constexpr size_t kStages = 4;

#if CONFIG_CYD_RADIO_LOAD_TEST

void Start(HciTransport& hci);

// Radio task: a window was opened, or is about to be closed.
void WindowOpened(domain::Radio radio);
void WindowClosing();

// Charges its lifetime to a stage of the current window.
class Timed {
 public:
  explicit Timed(Stage stage);
  ~Timed();
  Timed(const Timed&) = delete;
  Timed& operator=(const Timed&) = delete;

 private:
  Stage stage_;
  int64_t start_us_;
  uint32_t start_own_us_ = 0;
};

// The transport's message buffers allow one writer; the controller and the load
// test take turns.
class WriterTurn {
 public:
  WriterTurn();
  ~WriterTurn();
  WriterTurn(const WriterTurn&) = delete;
  WriterTurn& operator=(const WriterTurn&) = delete;

 private:
  bool taken_;
};

// App loop: once per pass, which is how often touch is read.
void NoteLoopPass();
// App loop: the results so far, for the Debug screen.
void AppendReport(std::vector<std::string>& lines);

#else

inline void Start(HciTransport&) {}
inline void WindowOpened(domain::Radio) {}
inline void WindowClosing() {}
struct Timed {
  explicit Timed(Stage) {}
  ~Timed() {}
};
struct WriterTurn {
  WriterTurn() {}
  ~WriterTurn() {}
};
inline void NoteLoopPass() {}
inline void AppendReport(std::vector<std::string>&) {}

#endif

}  // namespace load_test
}  // namespace firmware::platform::esp32::radio
