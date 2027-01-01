<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# Development

Everything below runs through the root `./dev` dispatcher, a thin router
into `tools/dev/<target>.sh`. Each target script is a separately owned file:
adding or changing a target does not require editing `./dev` itself.

```sh
./dev help
./dev doctor
./dev build <target>
./dev check <target>
./dev run <target> [-- arguments]
```

Targets: `firmware`, `simulator`, `host`, `macos`, `protocol`, `hardware`, `all`.

`hardware` (F05) is a separate explicit board runner alongside `firmware`:
its `build`/`check` delegate to `firmware.sh`'s (no board needed), and its
`run` flashes and monitors a physically connected, exclusively claimed
E32R28T board on a confirmed serial port -- see
`hardware/profiles/lcdwiki-esp32-32e-2.8/development/README.md`. It is
intentionally not part of `./dev check all`/`./dev build all`'s lanes: `all`
covers what a clean machine can verify without hardware in hand.

`./dev doctor` reports which prerequisites are installed per target without
installing anything itself. None of `build`/`check`/`run` install privileged
software, flash a board, or start a long hardware run; a target with a
missing prerequisite fails clearly rather than silently succeeding or
falling back to another target.

## Prerequisites

| Tool | Used by | Pin | Acquire |
| --- | --- | --- | --- |
| ESP-IDF | firmware | v5.3.2 | `git clone -b v5.3.2 --recursive` + `install.sh esp32`; `source $IDF_PATH/export.sh` before `./dev build firmware` ([docs](https://docs.espressif.com/projects/esp-idf)) |
| CMake | firmware (native test), simulator, host, protocol | >= 3.20 (firmware/ESP-IDF: let `install.sh` fetch its own pinned 3.30.2 rather than relying on a newer system CMake — see below) | `brew install cmake` |
| Ninja | firmware (native test), simulator, host, protocol | latest | `brew install ninja` |
| Python 3 | firmware, simulator, host (parity gate), protocol (generation) | firmware: no floor (dependency-free parser, see below); protocol: >= 3.11 (stdlib `tomllib`) | `brew install python3` or Xcode Command Line Tools; after `source $IDF_PATH/export.sh`, confirm `python3 --version` still resolves to this one, not an older CommandLineTools Python ahead of it on `PATH` |
| Rust | host, protocol (generated crate) | 1.97.1, pinned in [`rust-toolchain.toml`](../rust-toolchain.toml) | `rustup` auto-installs the pinned toolchain on first use |
| Swift / Xcode | macos | Swift 6.4 (Xcode 16+) | Xcode from the App Store or developer.apple.com; accept its license once |
| LVGL | firmware, simulator | v9.2.2 | ESP32: managed component `lvgl/lvgl` via `firmware/ui/idf_component.yml` and `firmware/platform/esp32/esp32_platform/idf_component.yml` (ESP Component Registry); simulator: CMake `FetchContent` from `https://github.com/lvgl/lvgl.git` tag `v9.2.2`, built headless as a static library (no SDL/X11) |

**ESP-IDF is commonly already installed but not sourced:** unlike
cmake/ninja/python3, ESP-IDF is never on `PATH` by default -- every shell
that runs `idf.py` must `source $IDF_PATH/export.sh` first. Before assuming
ESP-IDF needs installing because `./dev doctor firmware` reports `idf.py`
missing, check for an existing checkout (the Espressif installer's default
location is `~/esp/esp-idf`; `./dev doctor firmware`'s failure message
checks that path and `$IDF_PATH/export.sh` automatically and prints the
exact `source ...` command if it finds one). This matters especially for an
agent whose tool calls each start a fresh subshell: sourcing `export.sh` in
one command does not carry over to the next, so `source` and the
`idf.py`/`./dev build firmware` call that needs it must run in the *same*
shell invocation (e.g. `source ~/esp/esp-idf/export.sh && ./dev build
firmware`), not two separate commands.

**ESP-IDF + system CMake:** a CMake newer than ESP-IDF v5.3.2's tested range
(observed with system CMake 4.4.3, and it does not depend on that major
version specifically) fails `idf.py set-target`/`build` with `CMake Error ...
define_property command is not scriptable`, thrown from `kconfig.cmake` deep
inside ESP-IDF's own early component-requirements scan. Run
`python $IDF_PATH/tools/idf_tools.py install cmake` once (installs ESP-IDF's
pinned 3.30.2 under `~/.espressif/tools/cmake/`) and re-source
`export.sh`; it then takes priority on `PATH` ahead of a newer system CMake
for any `idf.py` invocation, while `cmake`/`ninja` outside an ESP-IDF shell
(simulator, protocol, the native domain test) keep using the system one.

**ESP-IDF's own Python, not the system one, runs build-time scripts:**
`idf_component_register`'s custom commands run under whatever interpreter
ESP-IDF's own managed virtualenv resolves to (`~/.espressif/python_env/...`
locally, or the CI container's own venv), not necessarily the `python3` on
the outer `PATH`. `espressif/esp-idf-ci-action`'s v5.3 container ships
Python 3.10, which predates the stdlib `tomllib` module (3.11+). This is why
`firmware/tools/generate_profile_header.py` parses its TOML subset itself
(see that file's docstring) instead of depending on `tomllib`;
`protocol/tools/generate.py` still uses `tomllib` since it never runs inside
an ESP-IDF component build.

Developer dependency fetching (crates.io, ESP-IDF's own component registry,
Homebrew) is unrelated to the installed product's outbound-traffic
restriction ([ADR 0024](adr/0024-limit-outbound-traffic-to-explicit-github-release-actions.md)):
that restriction applies to the shipped Host daemon and firmware at runtime,
not to building them.

If an OS Python upgrade leaves ESP-IDF looking for a missing Python environment, set `IDF_PYTHON_ENV_PATH` to an existing `~/.espressif/python_env/idf5.3_py3.*_env` before sourcing `export.sh`, or run ESP-IDF's `install.sh esp32` to create a new environment.

## Windows

The protocol, simulator, host and firmware lanes run on Windows.

Prerequisites:

- [Git for Windows](https://gitforwindows.org), for Git Bash.
- Visual Studio Build Tools with "Desktop development with C++". It supplies
  `cl`, CMake and Ninja. `tools/dev/common.sh` imports them into Git Bash, so no
  Developer Prompt is needed. A `cmake` or `ninja` already on `PATH` keeps
  priority.
- Rust: `winget install Rustlang.Rustup`.
- Python 3.11 or newer that answers to `python3`. The Microsoft Store build
  does; the python.org installer provides only `python` and `py`.

Run `./dev` from Git Bash, or `.\dev.ps1` from PowerShell with the same
arguments. A bare `bash` in PowerShell can start WSL, which `dev.ps1` avoids. If
PowerShell refuses to run scripts, use
`powershell -ExecutionPolicy Bypass -File dev.ps1 <arguments>`.

`./dev check firmware` runs the native domain tests only. The ESP32 image needs
ESP-IDF, which does not run in Git Bash: build it from an ESP-IDF PowerShell
with `idf.py build` in `firmware/`. `./dev build all` therefore fails in its
firmware lane under Git Bash.

The `macos` lane needs Swift and macOS frameworks, so `./dev build all` and
`./dev check all` skip it and say so. To compile-check the Host's macOS code
from Windows, without a linker:

```sh
rustup target add aarch64-apple-darwin
cd host && cargo clippy --workspace --all-targets --target aarch64-apple-darwin -- -D warnings
```

## Target-script exit codes

Every `tools/dev/*.sh` function (`doctor`, `build`, `check`, `run`) returns a
non-zero status on failure and propagates it through `./dev` (the dispatcher
runs under `set -euo pipefail`). `./dev check all` runs every lane and fails
if any lane fails, printing which one.

## Ownership map

| Path | Owner |
| --- | --- |
| Root `dev`, `tools/dev/common.sh`, this document, `.gitignore` | F01 |
| `firmware/`, `simulator/`, `tools/dev/{firmware,simulator}.sh` | F02 |
| `host/`, `macos/setup-app/`, `tools/dev/{host,macos}.sh` | F03 |
| `.github/workflows/`, `protocol/`, `tools/dev/{all,protocol}.sh` | F04 |
| `firmware/platform/esp32/display/`, `firmware/ui/src/diagnostic/`, `tools/dev/hardware.sh` | F05 |
| `firmware/platform/esp32/touch/`, `firmware/platform/esp32/nvs/`, `firmware/domain/calibration/`, `firmware/ui/src/calibration/` | F06 |
| `firmware/platform/esp32/{led,audio,microsd,battery,button}/` | F07 |
| `hardware/profiles/` | pin/capability source of truth for all runtimes |

## Generated-file convention

Generated files carry a "Generated by ... Do not edit by hand" header naming
their generator. `protocol/generated/{cpp,rust}` (from `protocol/schema/`) is
committed, and its generator has a `--check` drift mode that CI runs. The
profile header (from `hardware/profiles/*/profile.toml`) is generated into the
build directory by CMake and is not committed. Consumers include or depend on
generated output; they never hand-edit it.

## M0 exit-criteria evidence

The [implementation plan](../IMPLEMENTATION_PLAN.md)'s M0 exit criteria are:
a clean Apple Silicon macOS 26 machine can bootstrap the toolchains, build
empty runnable targets, run formatting/tests, and verify the E32R28T profile
without depending on ignored vendor downloads.

- **Bootstrap + empty runnable targets:** `./dev doctor` and `./dev build
  {firmware,simulator,host,macos,protocol}` all succeed locally, including a
  real ESP-IDF v5.3.2 `idf.py build` producing a flashable
  `cyd_system_monitor_firmware.bin` (199588 bytes; 81% of the smallest app
  partition free) and a passing `idf.py size` report.
- **Protocol parity gate:** `./dev check protocol` (and the firmware and host lanes) end with `protocol/tools/parity_diff.py`, which fails if the C++ and Rust codecs disagree on any corpus input; `./dev run protocol -- parity [--seed N]` runs it alone.
- **Formatting/tests:** `./dev check {firmware,simulator,host,macos,protocol}`
  pass locally, including `cargo fmt --check`, `cargo clippy -D warnings`, and
  `cargo test` for host and the generated protocol crate, plus a
  `clang-format --dry-run --Werror` pass over `firmware/` and `simulator/`
  (skipped with a note if `clang-format` is not installed, same as
  `swift-format` for `macos/setup-app/`).
- **E32R28T profile verification without ignored vendor downloads:**
  `firmware/domain`'s native test (`./dev check firmware`) generates a
  header from `hardware/profiles/lcdwiki-esp32-32e-2.8/profile.toml` and
  asserts the supported 320x240 landscape geometry, using no files under
  `hardware/profiles/*/vendor/`.
- **Closed:** the `firmware-image` CI job (`.github/workflows/ci.yml`) has
  passed on a GitHub-hosted runner via `espressif/esp-idf-ci-action`
  ([run](https://github.com/atomicmaster/cyd_system_monitor/actions/runs/35040675697/job/104619596404)),
  confirming the fix for ESP-IDF's container-venv Python (3.10, predates
  `tomllib`) in commit `de9217d`. This closes the M0 exit-criteria gap that
  was previously open here.
- **CI runner version:** `.github/workflows/ci.yml` pins `macos-15`, the
  newest Apple Silicon macOS image GitHub-hosted runners currently offer.
  This is a known gap against "macOS 26": no such runner exists yet. Update
  the pin once GitHub ships one, or self-host a macOS 26 runner if that
  becomes a hard requirement before then.
- **`firmware-image` runs on `ubuntu-latest`, not macOS:** the ESP-IDF
  cross-compiler targets xtensa/riscv32, not the CI host's architecture, and
  the official ESP-IDF CI container only ships for Linux. The "supported
  Apple Silicon macOS" constraint in F02 is about the developer's local
  bootstrap, not the CI runner; every other job stays on `macos-15` because
  that is where developers actually work.

## Paired CPU session (TB02)

```sh
./dev run hardware -- paired-cpu --port /dev/cu.usbserial-XXXX   # flash, then run the Host producer
cd host && cargo run --bin cyd-host -- run --port /dev/cu.usbserial-XXXX
cyd-host unpair|reset-calibration --port ...                       # recovery commands
```

First pairing needs a touch on the display within 60 s; see `docs/tickets/TB02.md` for the operator steps.
The display remembers up to five computers and connects to any of them without a
touch; with five stored, pairing another also asks which one to remove.

## Board sessions

Use `./dev run hardware -- flash --port /dev/cu.usbserial-XXXX --fresh` to build from defaults and flash without a monitor. Start a timed transcript with `./dev run hardware -- session --port /dev/cu.usbserial-XXXX --seconds 60 '5:DEV:RADIO_STATUS' --log session.log`. Add `--no-reset` to leave EN untouched.

`DEV:RADIO_LIST` prints every row of the WiFi and BLE screens, for comparing them with a second sniffer. It contains the addresses of devices nearby: keep its output out of the repository.

Build and doctor warn when the existing `firmware/sdkconfig` differs from defaults. Use `--fresh`, or move that sdkconfig aside and rebuild. See the [hardware profile README](../hardware/profiles/lcdwiki-esp32-32e-2.8/development/README.md) for board setup and recovery.

### Radio load test

A separate build for TB10 and TB11's heavy load, never a release. It makes WiFi frames and BLE advertising packets in memory and hands them to the firmware's own receive code, 500 frames and 500 reports per second while a window of that radio is open, on top of what the radios really receive. Nothing is transmitted. The packets are in `firmware/domain/include/firmware/domain/load_traffic.hpp`, the generator in `firmware/platform/esp32/radio/load_test.cpp`; without `CONFIG_CYD_RADIO_LOAD_TEST` the hooks compile to nothing.

- **Build:** CI keeps it as the `load-test-image` artifact. With ESP-IDF: `idf.py -B build-load-test -D SDKCONFIG=build-load-test/sdkconfig -D SDKCONFIG_DEFAULTS="sdkconfig.defaults;sdkconfig.radio_load_test.defaults" build` in `firmware/`.
- **Run:** it starts 30 seconds after boot and lasts ten minutes. Each minute it switches between 64 known addresses, which fill the tables, and ever new ones, which push entries out. A reset starts it again.
- **Display:** without a Host the test taps for itself, over and over: it opens and closes the WiFi and BLE screens, Settings and the Host link sheet, and scrolls both lists. The touch panel is not read meanwhile. With a Host, use the display by hand.
- **Read:** Settings, Debug lists the results, during the run and after it. Without a Host the serial log prints them every minute. The passes of the app loop, which reads touch once per pass, are listed by what the display was doing.
- **Limits of the test:** the WiFi driver's own buffers and the Bluetooth controller see only the real traffic. Stage times include whatever interrupted the stage, so they are upper bounds; the radio task is also listed without other tasks' time. The generator's own task and buffers lower the free heap by about 5 KB.

Flash the normal image again afterwards.

## Agent activity (TB19)

The Agents bar shows an agent busy or idle only from the agent's own hooks, which
call `cyd-host agent-event <agent> busy|idle`; an agent without them reads
`running, activity unknown`. One command checks and installs them for every
agent on this Mac (Codex, Claude Code, Grok Build, Gemini `agy`, OpenCode):

```sh
cd host && cargo build --release
target/release/cyd-host hooks install --trust    # write the hooks; --trust also trusts Codex's
target/release/cyd-host hooks status             # one line per agent; --check exits 1 unless all are installed
```

`hooks install` points the hooks at the `cyd-host` you ran (override with
`--cyd-host <absolute path>`), so run it from the binary that should stay in
place: `cargo clean` removes it, and the `|| true` in each hook keeps the agent
unaffected until it is rebuilt. It edits only each agent's hook config, keeps
every other hook (herdr, tldraw), backs a changed file up as
`<file>.bak-cyd-<timestamp>`, changes nothing on a second run, and skips an agent
whose config directory does not exist. `--dry-run` prints what would change;
`hooks remove [agent...]` takes our hooks out again. `hooks status` says why a
mascot is still: `not installed`, `partial`, `outdated` (moved or rebuilt
binary), `agent not installed` or `config unreadable` (a comment or other
oddity: nothing is rewritten). With the daemon running, `cyd-host status` carries
the same answer in its `hooks` object (per agent `state`, `detail`; Codex trust is
`unchecked` there, so use `hooks status --trust`), refreshed every 60 s from file
reads only; the daemon log notes the moment an installed hook goes missing or
outdated (`claude activity hook is now outdated (...)`). It never edits a config.

Each agent picks the hooks up differently: Claude Code, Codex, Grok Build and
Gemini read them in a **new session**. Codex also needs the hooks trusted
(`install --trust`, or `/hooks` in Codex; `status --trust` shows it). OpenCode
loads its plugin at startup, so restart the OpenCode server (`opencode reload` or
restarting its background service). The events each agent reports and what is
verified are in [agent-integrations.md](agent-integrations.md).

## Host service and setup status (TB08)

```sh
cd host && cargo build                      # cyd-host and cyd-hostd in host/target/debug
cyd-host service install --dry-run --daemon-path "$PWD/target/debug/cyd-hostd"   # prints the plist
cyd-host service install|uninstall|start|stop|restart|status   # the real per-user LaunchAgent
cyd-host status | monitors | pair [--port P] | pair-cancel | stop  # talk to the running daemon
```

While `cyd-hostd` runs it owns the serial port: `cyd-host run` refuses and
`unpair`/`reset-calibration`/`forget` are sent to the daemon. To try the daemon
without touching real state:
`CYD_RUN_DIR=$(mktemp -d) CYD_HOME=$(mktemp -d) target/debug/cyd-hostd &`.
Tests use temp directories, a scripted device and a fake `launchctl`, never the
real `~/Library/LaunchAgents`. `./dev check macos` runs `swift build` and
`swift test` (Swift Testing; XCTest needs Xcode). Protocol:
[host-control-ipc.md](host-control-ipc.md).

### Development setup app bundle

Run `./dev build macos -- --app` to build the release app at
`macos/setup-app/build/CYD Setup.app`. It is signed ad hoc for local use;
add `--sign "<Apple Development identity>"` after `--app` to use an identity.
See [TB08](tickets/TB08.md#remaining-human-and-physical-steps) for the
Location permission session and reset command.
