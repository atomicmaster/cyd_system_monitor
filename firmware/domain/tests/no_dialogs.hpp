// SPDX-License-Identifier: Apache-2.0
#pragma once

// Included in every test by the build (MSVC only). A failed debug assertion or
// abort() otherwise opens a dialog that blocks ctest until somebody clicks it;
// here it goes to stderr and the test fails.
#include <crtdbg.h>

#include <cstdlib>
#include <initializer_list>

namespace test_support {
inline const bool kNoDialogs = [] {
  for (const int kind : {_CRT_WARN, _CRT_ERROR, _CRT_ASSERT}) {
    _CrtSetReportMode(kind, _CRTDBG_MODE_FILE);
    _CrtSetReportFile(kind, _CRTDBG_FILE_STDERR);
  }
  _set_abort_behavior(0, _WRITE_ABORT_MSG | _CALL_REPORTFAULT);
  return true;
}();
}  // namespace test_support
