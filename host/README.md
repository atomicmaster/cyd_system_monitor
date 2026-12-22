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
LaunchAgent (never touched by tests: they use a fake `launchctl` and temp
directories).

`hostcore`, `cli` and `daemon` call no system API: they use `platform`, which
picks `platform-macos` or `platform-windows` by target. LaunchAgent management
(`cli/src/service.rs`) is macOS only.

```sh
./dev build host
./dev check host   # builds link_cli; fmt --check, clippy -D warnings, test, parity gate
./dev run host -- --help
```
