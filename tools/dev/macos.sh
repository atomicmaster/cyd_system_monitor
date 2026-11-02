# SPDX-License-Identifier: GPL-3.0-only
# Dispatch script for the `macos` target (SwiftUI setup app).
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

_macos_dir() { echo "$(dev_root)/macos/setup-app"; }

doctor() {
  report_tool swift "install Xcode / Command Line Tools"
  report_tool xcodebuild "install Xcode (needed for signing later; not required at M0)"
  report_tool swift-format "brew install swift-format (optional at M0)"
}

build() {
  require_tool swift "install Xcode / Command Line Tools" || return 1
  if [[ "${1:-}" == "--" ]]; then shift; fi
  if [[ "${1:-}" != "--app" ]]; then
    if (( $# )); then echo "usage: ./dev build macos -- --app [--sign IDENTITY]" >&2; return 1; fi
    (cd "$(_macos_dir)" && swift build)
    return
  fi
  shift
  local identity="-" app_dir bin_dir
  if [[ "${1:-}" == "--sign" && -n "${2:-}" ]]; then identity="$2"; shift 2; fi
  if (( $# )); then echo "usage: ./dev build macos -- --app [--sign IDENTITY]" >&2; return 1; fi
  require_tool codesign "install Xcode / Command Line Tools" || return 1
  app_dir="$(_macos_dir)/build/CYD Setup.app"
  (cd "$(_macos_dir)" && swift build -c release) || return 1
  bin_dir=$(cd "$(_macos_dir)" && swift build -c release --show-bin-path) || return 1
  rm -rf "$app_dir"
  mkdir -p "$app_dir/Contents/MacOS"
  cp "$bin_dir/SetupApp" "$app_dir/Contents/MacOS/SetupApp"
  cat > "$app_dir/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>org.cydsystemmonitor.temporary.setup</string>
<key>CFBundleName</key><string>CYD Setup</string>
<key>CFBundleExecutable</key><string>SetupApp</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>NSLocationWhenInUseUsageDescription</key><string>CYD System Monitor uses Location permission only to read the WiFi network name and channel for Host WiFi coverage.</string>
<key>NSLocationUsageDescription</key><string>CYD System Monitor uses Location permission only to read the WiFi network name and channel for Host WiFi coverage.</string>
</dict></plist>
PLIST
  codesign --force --sign "$identity" "$app_dir" || return 1
  echo "Built $app_dir"
}

check() {
  require_tool swift "install Xcode / Command Line Tools" || return 1
  if command -v swift-format >/dev/null 2>&1; then
    (cd "$(_macos_dir)" && swift-format lint --recursive Sources Tests)
  else
    echo "note: swift-format not installed; skipping lint (see ./dev doctor)"
  fi
  build
  # Swift Testing (XCTest needs Xcode). Pure logic, temp-dir sockets only: no
  # real Location, WiFi, launchd or user directory is touched.
  (cd "$(_macos_dir)" && swift test)
}

run() {
  if [[ "${1:-}" == "--" ]]; then shift; fi
  require_tool swift "install Xcode / Command Line Tools" || return 1
  (cd "$(_macos_dir)" && swift run "$@")
}
