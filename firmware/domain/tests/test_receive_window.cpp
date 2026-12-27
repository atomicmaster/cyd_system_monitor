// SPDX-License-Identifier: Apache-2.0
#include <cstdint>
#include <cstdio>

#include "firmware/domain/receive_window.hpp"
#include "firmware/domain/wifi_capture.hpp"

namespace {

using namespace firmware::domain;

int failures = 0;

void Expect(bool condition, const char* what) {
  if (!condition) {
    std::fprintf(stderr, "FAIL: %s\n", what);
    ++failures;
  }
}

void TestWindow() {
  ReceiveWindow window;
  Expect(window.Classify(Radio::kWifi, 0) == Arrival::kOutside, "nothing belongs before a window");

  window.Open(Radio::kBle, 1000, 2000);
  Expect(window.Classify(Radio::kBle, 1000) == Arrival::kInside &&
             window.Classify(Radio::kBle, 2000) == Arrival::kInside,
         "both ends of the interval are inside");
  Expect(window.Classify(Radio::kBle, 999) == Arrival::kOutside &&
             window.Classify(Radio::kBle, 2001) == Arrival::kOutside,
         "arrivals beyond either end are outside");
  Expect(window.Classify(Radio::kWifi, 1500) == Arrival::kOtherRadio,
         "the other radio has no window of its own");
  Expect(window.late() == 0, "an open window has no late arrivals");

  window.Close();
  Expect(window.Classify(Radio::kBle, 1999) == Arrival::kLate &&
             window.Classify(Radio::kBle, 2000) == Arrival::kLate && window.late() == 2,
         "an arrival in the interval that is processed after the close is late");
  Expect(window.Classify(Radio::kBle, 2001) == Arrival::kOutside &&
             window.Classify(Radio::kWifi, 1500) == Arrival::kOutside && window.late() == 2,
         "arrivals after the deadline or of the other radio are not late");

  window.Open(Radio::kWifi, 3000, 4000);
  Expect(window.late() == 0, "a new window starts without late arrivals");
  Expect(window.Classify(Radio::kBle, 1500) == Arrival::kOutside && window.late() == 0,
         "a packet of an older window never makes the next one uncertain");
}

void TestCaughtUp() {
  Expect(WorkerCaughtUp(5, 5) && WorkerCaughtUp(6, 5) && !WorkerCaughtUp(4, 5),
         "the worker has caught up once it settled as many as were received");
  Expect(WorkerCaughtUp(2, UINT32_MAX) && !WorkerCaughtUp(UINT32_MAX, 2), "the counts may wrap");
}

void TestWifiCapture() {
  Expect(kPromiscuousFilter == 0b111, "management, control and data frames are captured");
  Expect((kPromiscuousFilter & kPromiscuousFcsFail) == 0, "damaged frames are never asked for");
  // Subtypes 7 (wrapper) to 15 (CF-End + CF-Ack), one bit each from bit 23.
  bool all = true;
  for (uint32_t bit = 23; bit <= 31; ++bit) {
    all = all && (kPromiscuousControlFilter >> bit & 1u) != 0;
  }
  Expect(all, "every control subtype is captured");
  Expect(FcsValid(0), "receive state 0 is a verified frame");
  bool none = true;
  for (uint32_t state = 1; state < 256; ++state) none = none && !FcsValid(state);
  Expect(none, "no other receive state is a verified frame");
}

}  // namespace

int main() {
  TestWindow();
  TestCaughtUp();
  TestWifiCapture();
  if (failures == 0) std::printf("firmware_domain_receive_window_tests: ok\n");
  return failures == 0 ? 0 : 1;
}
