# SPDX-License-Identifier: GPL-3.0-only
# Dispatch script for the `all` target: runs every lane's build/check.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

_lanes() { echo firmware simulator host macos protocol; }

_for_each_lane() {
  export CYD_IN_ALL=1
  local command="$1"
  local lane script status failed=0
  for lane in $(_lanes); do
    if [[ $lane == macos && $command != doctor ]] && is_windows; then
      echo "=== $command $lane: skipped on Windows (needs Swift and macOS frameworks) ==="
      continue
    fi
    script="$(dirname "${BASH_SOURCE[0]}")/$lane.sh"
    echo "=== $command $lane ==="
    # Bash ignores `set -e` in anything on the left of `||` or in an `if`, so a
    # lane run that way would carry on past a failed step and pass. Run it as a
    # plain command and read its status instead.
    set +e
    (
      set -e
      # shellcheck source=/dev/null
      source "$script"
      "$command"
    )
    status=$?
    set -e
    if [[ $status -ne 0 ]]; then
      echo "!!! $command $lane failed" >&2
      failed=1
    fi
  done
  return $failed
}

doctor() {
  _for_each_lane doctor
}

build() {
  _for_each_lane build
}

check() {
  _for_each_lane check
}

run() {
  echo "error: 'run' has no meaning for the 'all' target; run a specific target" >&2
  return 1
}
