<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# host/

Rust workspace for the per-user daemon and CLI, on macOS and (in progress) Windows.

```text
host/
├── daemon/          cyd-hostd: per-user daemon (owns the serial port; TB08)
├── hostcore/        shared: session runner, identity, lock, control IPC, supervisor, log
├── cli/             cyd-host: run, unpair, reset-calibration, forget, status, monitors, pair,
│                    pair-cancel, stop, service, agent-event, hooks
├── metrics/         portable Host Metric seam and pure collector logic (MetricSample, parsers, rates)
├── platform/        the one view of the system: collectors, caches, socket servers (ADR 0029)
├── platform-macos/  macOS metric sources, sockets, lock, private files, paths, serial port
├── platform-windows/ the same modules on Windows
├── integrations/    agent plugins installed by `cyd-host hooks` (OpenCode)
├── transport/       HostClient handshake/pairing state machine (TB02)
└── protocol/        Host-side codec home, wrapping protocol/generated/rust
```

The daemon and CLI share `hostcore`; the local status/control protocol is in
[docs/host-control-ipc.md](../docs/host-control-ipc.md). `cyd-host service
install|uninstall|start|stop|restart|status [--dry-run]` manages the
LaunchAgent on macOS and the sign-in supervisor on Windows (neither is touched
by tests: they use fakes, temp directories and throwaway registry keys).

`hostcore`, `cli` and `daemon` call no system API: they use `platform`, which
picks `platform-macos` or `platform-windows` by target. LaunchAgent management
(`cli/src/service.rs`) is macOS only; Windows has `cli/src/service_windows.rs`
and the supervisor in `daemon/src/supervisor/`.

```sh
./dev build host
./dev check host   # builds link_cli; fmt --check, clippy -D warnings, test, parity gate
./dev run host -- --help
```

## Background service on Windows

```sh
cd host && cargo build --release                     # cyd-host, cyd-hostd and cyd-supervisor
target/release/cyd-host service install --dry-run    # prints what would be written
target/release/cyd-host service install              # or uninstall|start|stop|restart|status
```

`install` writes the value `CYD System Monitor` in the current user's `Run` key
and starts the Host now; `--no-load` only writes it. No administrator is needed
and no window appears. The value points at the `cyd-supervisor.exe` beside the
program you ran (or beside `--daemon-path`), so run it from a place that stays.
A running Host keeps its programs open: `cyd-host service stop` before
rebuilding them.

`status` shows the installed command, whether the supervisor and daemon run, and
the daemon's status; it exits 3 when the daemon does not answer. If `CYD System
Monitor` is switched off under Task Manager's "Startup apps", `status` and
`install` say so and leave the switch alone. `uninstall` removes only that
value; the pairing identity and logs in `%LOCALAPPDATA%\CYD System Monitor`
stay. How the supervisor behaves is in
[host-control-ipc.md](../docs/host-control-ipc.md#windows-named-pipes-and-the-background-program).
