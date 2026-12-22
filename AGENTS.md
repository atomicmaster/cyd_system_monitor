<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# Working in this repository

CYD System Monitor is a desk display (LCDWiki E32R28T, ESP32) fed by a Rust Host on an Apple Silicon Mac or, in progress, a Windows PC. [README.md](README.md) describes the product; [CONTEXT.md](CONTEXT.md) has the domain terms to use in code, UI text and docs.

## Before you change anything

- **Tickets:** read "Start here" and "Dispatch and completion" in [docs/tickets/README.md](docs/tickets/README.md), then your ticket and its prerequisites. Use its status words exactly as defined there.
- **Tooling:** read [docs/development.md](docs/development.md) and run `./dev doctor`. Every target goes through `./dev build|check|run <target>` (on Windows, from Git Bash, or `.\dev.ps1` in PowerShell). Before committing, run `./dev check <target>` for what you touched.
- **Licences:** new files carry the SPDX header for their area ([CONTRIBUTING.md](CONTRIBUTING.md)): firmware and the protocol code compiled into it `Apache-2.0`, other code `GPL-3.0-only`, docs `CC-BY-SA-4.0`.

## Rules that are easy to miss

- **ESP-IDF:** each agent tool call is a fresh shell, so run `source ~/esp/esp-idf/export.sh` in the same call as the `idf.py` or `./dev ... firmware` command that needs it.
- **Host tests need `link_cli`.** In a fresh clone or worktree, run `./dev check host` (or `firmware`) once before a bare `cargo test`; it builds the firmware link those tests drive.
- **Firmware settings:** a local `firmware/sdkconfig` overrides `sdkconfig.defaults`. After pulling a change to the defaults, build fresh ("Board sessions" in development.md).
- **The board is exclusive.** Flashing, opening the serial port, BOOT/RESET and RF measurements belong to one session at a time; builds and the simulator can overlap. Collect physical checks (looking at the display, touching it, starting agents) in the ticket's list and run them together with the owner.
- **Serial port:** confirm it each time, it changes between plugs (`/dev/cu.usbserial-*` on macOS, `COMn` on Windows). Until the Host service is installed, `cyd-host run --port <port>` in the foreground feeds the board.
- **Protocol changes** go through the [protocol change gate](protocol/CORE_PROTOCOL.md#protocol-change-gate): schema, golden fixtures, both codecs, and a clean C++/Rust parity run.
- **Display colours:** red, orange, amber and yellow are reserved for Alerts (the exceptions are listed there), and colour always comes with a shape or text ([docs/ui-design.md](docs/ui-design.md)).
- **Agent activity** comes only from each agent's own hooks through `cyd-host agent-event`, never from CPU use, transcripts or the hook payload ([docs/agent-integrations.md](docs/agent-integrations.md)). Install the hooks with `host/target/release/cyd-host hooks install --trust`.

## Commits and branches

- One branch or worktree per concurrent ticket; preserve other agents' changes.
- Commit messages: an imperative subject ending in the ticket tag, e.g. `Cap WiFi buffer pools for a receive-only radio (TB09)`, a blank line, a short wrapped body.
- Pushing, merging to `main`, and anything else that leaves the machine wait for the owner's go-ahead.

## Multi-agent workflow (the owner's current setup)

One main runner coordinates, integrates and does everyday work itself or with Sonnet and Neon. Each child gets its own worktree.

| Role | Models |
| --- | --- |
| Writing code; first attempt at fixing a bug | Claude Sonnet 5.6 (medium) |
| Any task the runner sees fit: writing code, research, analysis, a second opinion | Gemini Neon (high) |
| Searching files, running checks, commit messages | Claude Haiku 5.5 (medium) |
| Council: critical and larger architectural decisions | GPT-6.3-Astra, Gemini Neon, Claude Fable 5.2 (all high) |
| Adversarial review: finished, stable code | The council models, plus Kimi K3.1 Pro, DeepSeek V4.1 Flash 1214 and GLM-5.4 through OpenCode (all high) |

- Use Neon freely; the owner has plenty of Gemini usage. Work with it as a partner: share context, compare approaches and build on its answers through follow-ups, not only one-off tasks.
- Split work into independent parts and run one writer per part, all at once.
- Every brief states what the child owns, what it must not touch (other sections, real user config, the board) and the checks that must pass. The runner verifies each result before merging.
- If a writer's fix does not solve a bug, the runner fixes it. If a model is out of usage, the runner does that work or gives it to Sonnet or Neon.
- Set the effort explicitly; the models' defaults are lower than high.

### Council

For decisions that are expensive to reverse: a new or changed ADR, the wire protocol, Alert rule semantics, the flash journal format. Not for routine choices or for reviewing ordinary changes.

1. Send every member the same question, without the runner's opinion or the other members' answers.
2. Reproduce or trace each finding before accepting it. Send contested ones back to all members with the evidence for and against.
3. Report what was agreed, what stayed contested, and the runner's recommendation. The owner decides.

### Adversarial review

Run it only when a significant amount of change is complete, stable and passing its checks, or when a protocol has been implemented. Do not run it per commit or per ticket.

**Ask the owner before every run**, naming the scope and the models, so they can check there are enough credits. Start no reviewer until they agree.

- **Look for:** instability (crashes, hangs, races, failed recovery), leaks (memory, handles, tasks, unbounded growth) and security vulnerabilities. Style is out of scope.
- **OpenCode models:** `openrouter/moonshotai/kimi-k3.1-pro`, `openrouter/deepseek/deepseek-v4.1-flash-1214`, `openrouter/z-ai/glm-5.4`.
- **How:** reviewers work read-only on the same commit, without seeing each other's findings. Each finding needs a location and a concrete way to trigger it.
- **After:** the runner reproduces or traces each finding, fixes the real ones, and records in the ticket what stays open.
