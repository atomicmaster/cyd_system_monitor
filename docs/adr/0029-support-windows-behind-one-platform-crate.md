<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# Support Windows behind one platform crate

The Host will run on Windows 11 as well as macOS, from one Rust codebase. The owner decided this on 2026-12-22, ahead of Linux (which [roadmap.md](../roadmap.md) had put first), after a council review of the design.

- **One facade, one crate per system.** `host/platform` holds everything that is the same everywhere: collectors, caches, hook event files, the socket servers. `host/platform-macos` and `host/platform-windows` hold only raw sources and system calls, and offer the same modules and functions. The target chooses the crate, never a Cargo feature, so a build cannot mix them. `hostcore`, `cli` and `daemon` use `platform` and call no system API. Service management is the exception: it differs too much to share, so each system has its own module in `cli`.
- **`windows-sys` is the first third-party crate.** It is Microsoft's raw bindings (MIT or Apache-2.0), pinned exactly, and used in Windows builds only. The alternative was hundreds of hand-copied declarations. macOS builds stay free of third-party crates.
- **Named pipes for the local sockets.** The JSON protocol of [host-control-ipc.md](../host-control-ipc.md) does not change. The pipe has a random name, new at each start and written to a file in the private run directory, so no other user can take it first. Its access list admits only that user, remote clients are refused, and both ends check who the other is before sending anything. TCP on localhost was rejected because any local user can connect to it.
- **Metrics keep their names and say where their meaning differs.** Physical RAM Occupied on Windows is total minus available memory, which leaves out reclaimable cache; on macOS it includes it. Both match what the system's own tool shows its user ([host-metrics.md](../host-metrics.md)).
- **WiFi context is not collected on Windows for now.** Windows gates it behind its location permission, as macOS does. The daemon never calls those functions; band, channel and network name read as unavailable until an opt-in provider exists.
- **A per-user background program, not a Windows service.** A service runs in another session, usually as another user, and needs an administrator to install. A small supervisor starts at sign-in and restarts the daemon after a failure, but not after a clean stop. This is what launchd does on macOS. Task Scheduler was measured and does not restart a program that exits with an error.

Consequences: a new source needs an implementation, or an explicit "unavailable", in each platform crate, and CI builds and tests both systems. The wire protocol and firmware do not change. Linux later means one more crate with the same modules.
