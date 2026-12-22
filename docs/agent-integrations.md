<!-- SPDX-License-Identifier: CC-BY-SA-4.0 -->

# Agent integration boundary

The MVP reports exact same-user process presence for supported agents, and busy and idle only from activity events the agent itself reports through its hooks (below), never from CPU use. A running agent with no event source, or none reported yet, is `running with activity unknown`. V2 may add separately enabled adapters that distinguish busy, idle, and bounded usage through documented local APIs, structured logs, or hooks supplied by the agent.

Each adapter declares the source, fields read, availability states, sampling rate, and retention. It does not inspect private conversation files, prompt or response contents, source contents, command arguments, or credentials. Metric Availability uses the shared available/unsupported/absent/temporarily unavailable/error states. Adapter enablement and Metric Freshness are separate fields: disabled is an adapter setting, and stale describes the age of a retained sample rather than adding another availability enum value. An adapter may report only the evidence its source supports and may not infer semantic task activity from process load alone.

## Process presence: what counts as a supported agent (TB07)

Presence is one question per agent: does a process owned by the current user have a **resolved executable path** that is exactly on the allowlist below? The allowlist is the single table `ALLOWLIST` in `host/metrics/src/agents.rs` (pure, fixture-tested); the macOS collector `host/platform-macos/src/agents.rs` only lists processes with `libproc` (`proc_listallpids`, `proc_pidinfo(PROC_PIDTBSDINFO)` for the owner uid, `proc_pidpath`) and resolves with `realpath` each same-user path that already matches the allowlist.

Privacy rules, each covered by a test or by construction:

- Only the owner uid, the pid and the resolved executable path are kept. Command-line arguments, environment, working directory, open files, prompts, conversations, credentials, and process names are never read (the `proc_bsdinfo` name fields are part of the kernel struct and are not looked at). `classify` accepts only `ProcessRecord { uid, pid, path }`.
- Only the current uid counts; another user's process on an allowlisted path is ignored (`another_users_process_on_an_allowlisted_path_does_not_count`).
- Identity is never a bare name (`a_same_named_unrelated_binary_never_counts`).
- A path must be absolute, at most 1024 bytes, without NUL, empty, `.`, `..` or empty segments, or it is rejected, not truncated.
- Version-numbered directories match a strict `N.N.N[-|+tail]` segment (tail at most 32 of `[A-Za-z0-9.-]`), not a wildcard: `latest`, `1.2`, `1.2.3.4` and `..` do not match.
- A process that exits between listing and inspection is skipped; it does not make the source an error. A failed listing, a pid table above 4,096 entries, or a scan over 100 ms is a failed scan: the last good sample is kept with its growing age (the device dims it after 15 s) and after 15 s the source is an error (`--`, `Read error`), never "not running". With no good sample yet (failing from startup) the source is temporarily unavailable, then an error once scans have failed for 15 s. A failed scan is retried at the normal 5 s cadence, never every second.

Allowlist (`~` is the current user's `realpath`ed home; a version segment is `<semver>`). "Verified" rows were resolved on the development Mac by reading symlinks only (no agent was run and no agent file was read); the rest are the documented layouts of the same installers and are unverified there.

| Agent | Resolved path | Why |
| --- | --- | --- |
| Codex | `/opt/homebrew/Caskroom/codex/<semver>/bin/codex` | Verified: `/opt/homebrew/bin/codex` resolves here. Apple Silicon Homebrew cask. |
| Codex | `/usr/local/Caskroom/codex/<semver>/bin/codex` | Intel Homebrew cask prefix. Unverified. |
| Codex | `/opt/homebrew/Cellar/codex/<semver>/bin/codex`, `/usr/local/Cellar/codex/<semver>/bin/codex` | Homebrew formula layout. Unverified. |
| Codex | `~/.vscode/extensions/openai.chatgpt-<semver>-darwin-arm64/bin/macos-aarch64/codex` | Verified: the CLI bundled with OpenAI's VS Code extension, running from there on the development Mac. Apple Silicon only, like the MVP. |
| Codex | `/Applications/Codex.app/Contents/**` | Desktop app bundle root and its helper processes. Not installed on the development Mac; the bundle name is unverified. |
| Claude | `/opt/homebrew/Caskroom/claude-code@latest/<semver>/claude` | Verified: `/opt/homebrew/bin/claude` resolves here. |
| Claude | `/opt/homebrew/Caskroom/claude-code/<semver>/claude` | The versioned cask name. Unverified. |
| Claude | `/usr/local/Caskroom/claude-code@latest/<semver>/claude`, `/usr/local/Caskroom/claude-code/<semver>/claude` | Intel Homebrew prefix. Unverified. |
| Claude | `~/.local/share/claude/versions/<semver>` | Native installer `versions/<semver>` layout that `~/.local/bin/claude` links to. Unverified. |
| Claude | `~/.vscode/extensions/anthropic.claude-code-<semver>-darwin-arm64/resources/native-binary/claude` | Verified: the CLI bundled with the Claude Code VS Code extension, running from there on the development Mac. Apple Silicon only. |
| Claude | `/Applications/Claude.app/Contents/**` | Desktop app bundle root and helpers. Not installed on the development Mac. |
| Grok Build | `~/.grok/bin/grok` | The documented install path; kept for an install that ships a real file there. |
| Grok Build | `~/.grok/downloads/grok-<semver>-macos-aarch64`, `...-macos-x86_64` | Verified: `~/.grok/bin/grok` is a symlink to `../downloads/grok-<semver>-macos-aarch64` (`grok-1.0.70-macos-aarch64` on the development Mac), so a running process resolves to the versioned download. Only under `~/.grok`. |
| Gemini (`agy`) | `~/.local/bin/agy` | Verified: a regular, standalone arm64 Mach-O file on the development Mac (not a symlink), so a running process resolves to this very path. Google's Antigravity CLI, which this project calls Gemini; matched only at this exact home-relative path, never by the bare name `agy`. |
| OpenCode | `/opt/homebrew/Cellar/opencode-v2/<semver>/bin/opencode` | Verified: `/opt/homebrew/bin/opencode` is a symlink to `../Cellar/opencode-v2/2.2.5/bin/opencode`, a standalone arm64 Mach-O. A process launched through the link resolves (`proc_pidpath` and `realpath`) to the versioned Cellar path, the same way Codex resolves to its Caskroom path, so only the Cellar path is listed. Apple Silicon Homebrew. |
| OpenCode | `/usr/local/Cellar/opencode-v2/<semver>/bin/opencode` | Intel Homebrew prefix. Unverified. |

A `Contents/**` row is a bundle root: the path must be `<bundle root>/Contents/<something>`, so a helper counts only inside the bundle (not `/Applications/Claude.app` itself, not a same-named app elsewhere, not a bundle nested inside another app).

T3 Code needs no row of its own: on macOS it launches its configured Claude/Codex binary unchanged (by default the `claude` and `codex` on PATH, the Homebrew casks above), so its sessions count through those paths. The T3 Code app and its helpers are not agents (`t3_code_sessions_count_through_the_binaries_it_launches`). VS Code Insiders, Cursor and other forks keep extensions elsewhere and are not recognised yet.

Deliberately not recognised: `/opt/homebrew/bin/grok` and any other `grok` outside `~/.grok` (Homebrew distributes an unrelated tool under that name: `homebrew_grok_is_not_grok_build`); the unresolved link paths `/opt/homebrew/bin/claude`, `/opt/homebrew/bin/codex` and `/opt/homebrew/bin/opencode` (a process resolves through them to a Caskroom or Cellar path); `agy` or `opencode` at any other path (`/usr/local/bin/agy`, `~/bin/agy`, `~/.local/bin/opencode`: `gemini_and_opencode_never_match_by_name_or_look_alike_path`); npm or other installs that run the agent as a `node` process (identity would be `node`, a bare interpreter name shared with every other program; those Macs show the agent as not running until an accepted adapter or a new allowlist row is added). A cask upgrade that deletes the running version's directory makes that process unresolvable, so it stops counting until restarted.

Cost on the development Mac (437 same-user processes of about 700): a scan takes 6-17 ms (debug build), run inline on the `collect` call at most once every 5 s; the 1 s loop is otherwise a cache read.

### Windows

The collector `host/platform-windows/src/agents.rs` lists processes with `CreateToolhelp32Snapshot`, opens only those whose file name is on the allowlist (`PROCESS_QUERY_LIMITED_INFORMATION`), keeps those whose token belongs to the Host's user, and resolves the path from `QueryFullProcessImageNameW`. The file name only narrows the search; identity is the whole path. No command line, environment, working directory or window title is read, and a path on a network drive is never touched.

The allowlist is `host/metrics/src/agents/windows.rs`, rooted in the profile, LocalAppData and RoamingAppData Known Folders. Matching ignores ASCII case, segment by segment; version segments are as strict as on macOS. "Verified" rows were found as files on a Windows 11 x86_64 PC; Claude and Codex were also seen running.

| Agent | Resolved path | Status |
| --- | --- | --- |
| Codex | `%LOCALAPPDATA%\Programs\OpenAI\Codex\bin\codex.exe` | Verified, running: a junction into the next row |
| Codex | `~\.codex\packages\{standalone,app-server-daemon}\releases\<semver>-x86_64-pc-windows-msvc\bin\codex.exe` | Verified; `-aarch64-` unverified |
| Codex | `%APPDATA%\npm\node_modules\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe` | Verified: the native program that npm's launcher starts |
| Codex | `~\.vscode\extensions\openai.chatgpt-<semver>-win32-x64\bin\windows-x86_64\codex.exe` | Verified |
| Claude | `~\.local\bin\claude.exe` | Verified, running |
| Claude | `~\.vscode\extensions\anthropic.claude-code-<semver>-win32-x64\resources\native-binary\claude.exe` | Verified |
| Grok Build | `~\.grok\bin\grok.exe` | Verified |
| Grok Build | `~\.grok\downloads\grok-<semver>-windows-x86_64` | Verified; with `.exe` unverified |
| Gemini (`agy`) | `%LOCALAPPDATA%\agy\bin\agy.exe` | Verified |
| OpenCode | `%APPDATA%\npm\node_modules\{@opencode\cli,opencode-ai}\bin\opencode.exe`, and the `windows-x64` and `windows-x64-baseline` platform packages nested in each | Verified |

Not recognised: `node.exe` and npm's `.cmd` and `.ps1` launchers, a program an updater has renamed while it runs, and an agent run as administrator that the Host may not open.

The scan limits are those of macOS. A scan takes about 3 ms on the development PC (about 290 processes). The hook's walk to its agent stops at a parent created after its child, because Windows reuses process numbers. For the same reason an event file older than its process is ignored.

## Busy and idle: activity events (every agent)

Busy and idle are never inferred from CPU use. An earlier CPU heuristic (busy at 1% of one core) could not tell an agent waiting on a slow tool or the network from an idle one, and Claude Code's idle CPU sat too close to its working CPU, so it was removed. Instead, each agent's own lifecycle hooks report its state through one shared channel:

- **Command:** `cyd-host agent-event <agent> busy|idle`, where `<agent>` is `codex`, `claude`, `grok`, `gemini` or `opencode`. Anything else is ignored. It drains the hook's stdin unread (the JSON an agent writes there can include the prompt), for at most 2 s if the agent never closes it, and always exits 0, so it can never block a tool or a prompt.
- **Identity:** the command walks up its parent processes (at most eight) to the first same-user process whose resolved path is on any agent's allowlist rows, and uses it only if it is the named agent. That pid is the only identity used; a hook run by anything else records nothing. Grok also runs the hooks in Claude's `settings.json`; because the nearest agent decides, those never report for a Claude session that Grok was started from.
- **Written:** `busy` or `idle` to `<run dir>/agent-events/<agent>-<pid>` (directory `0700`), atomically. Files of processes that no longer exist are removed on each write.
- **Read:** each 5 s scan reads at most 64 files of at most 16 bytes, and only a file whose pid is a running process of that same agent counts. Its age is the file's modification time.
- **States:** busy while any running process of the agent last reported busy; idle when its processes have reported and none is busy; `running, activity unknown` before any report (hooks not installed, or a new session without a prompt yet). A busy report older than 15 minutes with nothing since counts as idle, for a session killed mid-turn.

Each agent's adapter is the set of its hooks that call this command, listed below. Checking from the Host that each agent's hooks are present, and installing them with one command, is [TB19](tickets/TB19.md): `cyd-host hooks status|install|remove [agent...]`. Every supported agent now has one; an agent whose hooks are not installed stays `running, activity unknown` while it runs. To find out why a mascot is still, run `cyd-host hooks status`, or read the `hooks` object of `cyd-host status` (the daemon re-reads each agent's hook config every 60 s, files only, and logs when an installed hook goes missing or outdated); neither reads a hook payload or starts Codex.

**T3 Code and Antigravity.** T3 Code starts `agy` with `--gemini-dir ~/.t3/userdata/providers/antigravity/<id>`, a configuration directory of its own, so the hooks in `~/.gemini` never run there and Gemini stays `running, activity unknown`. `hooks install`, `status` and `remove` therefore also cover `config/hooks.json` in each such directory; one that lacks the hooks (a provider added later) reads `partial`, and `hooks install` adds them. A session that is already running keeps the hooks it started with. Seen working on Windows on 2026-12-22; the path on a Mac is taken to be the same and not yet checked.

### Hooks on Windows

`cyd-host hooks status|install|remove` works for all five agents. The config files are the ones named below, under the profile folder (`%USERPROFILE%\.claude\settings.json` and so on; OpenCode also uses `%USERPROFILE%\.config\opencode`). As on macOS, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `GROK_HOME` and `XDG_CONFIG_HOME` are not followed. The program is `cyd-host.exe` by its absolute path; `--cyd-host` takes only a path with a drive letter, not a relative, drive-relative or network one.

Each agent starts a hook its own way, so each gets its own form. Below, `<exe>` is the path of `cyd-host.exe`.

| Agent | Written | Source |
| --- | --- | --- |
| Claude Code | `"command": "<exe>"`, `"args": ["agent-event", "claude", "busy"]`: no shell | [Hooks reference](https://code.claude.com/docs/en/hooks), exec form |
| Grok Build | the same, with `grok` | the guide installed with grok 1.0.106 (`~/.grok/docs/user-guide/10-hooks.md`, "Key Fields": a present `args` starts no shell) |
| Codex | a path of letters, digits and `\ : . _ - ~`: `<exe> agent-event codex busy`; any other: `C:\Windows\System32\cmd.exe /d /c call "<exe>" agent-event codex busy` | [`command_runner.rs`](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/hooks/src/engine/command_runner.rs) and `build_hooks_config`: the session's shell (PowerShell `-NoProfile -Command`), else `%COMSPEC% /C "<command>"`, with `CREATE_NO_WINDOW` |
| Gemini (`agy`) | a plain path as for Codex; any other: `call "<exe>" agent-event gemini busy` | [hooks documentation](https://antigravity.google/docs/hooks) (`cmd.exe`); [changelog](https://github.com/google-antigravity/antigravity-cli/blob/main/CHANGELOG.md) 1.5.8: the command reaches `cmd.exe` as written |
| OpenCode | the plugin's `spawnSync(<exe>, […], { …, windowsHide: true })` | Node's `child_process`; OpenCode's server has no console |

Without `cmd.exe`, PowerShell would read a quoted path as a string, not a program. A path that a shell would still change is refused for that agent: `%` and `^` for Codex and `agy`, and for Codex also `$`, a backtick or a curly double quote, and `& | < > ( ) = , ;` in a path without spaces. There is no `2>/dev/null || true`: a `cyd-host.exe` that has moved shows as a failed (not blocking) hook in the agent until `hooks install` re-points it.

Our entries are recognised however the path is written (case, `/` or `\`, with or without `.exe`); an entry in a form that agent cannot run reads `outdated`, and `install` rewrites it. A config keeps its line endings (one that mixes them gets CRLF throughout) and missing final newline. Claude's keeps its byte order mark; the others are written without one, because Codex cannot read a file that starts with it, and `agy` only since 1.5.8. A rewritten file gets the access its folder hands down: permissions set on the file itself are not carried over.

**No console window.** `cyd-host.exe` declares the `detached` console allocation policy (`host/cli/cyd-host.exe.manifest`), so an agent without a console that starts it directly gets no new window (checked on Windows 11 build 26300 with a probe; Windows 11 before 24H2 ignores the policy). Where a shell comes first, the window is the shell's: Codex hides it, `agy` states it does since 1.5.32 for its background daemon.

**Codex trust** is given only to a hook whose whole command is the one `install` writes. It talks to the standalone installer's `codex.exe`, else the native `codex.exe` inside the npm package, both on the process allowlist. A `codex` found on `PATH` is never run, nor is the `codex.cmd` shim.

**Verified on Windows** (x86_64, build 26300): each form in its shell (Windows PowerShell, PowerShell 7, `cmd.exe`, a direct start, the plugin under Node) with a stand-in program at a path with spaces, an apostrophe and a non-ASCII letter; `codex app-server` 0.179.0 with a temporary `CODEX_HOME` listing and trusting all seven hooks. **Not verified:** that any agent runs the installed hooks in a real session, including its parent chain to an allowlisted process.

## Busy and idle: Claude Code hooks

Claude Code runs a command on lifecycle events. With the hooks below installed in `~/.claude/settings.json`, Claude is **busy** from a prompt until it stops, including while it waits on tools, and **idle** otherwise.

| Event | Records |
| --- | --- |
| `UserPromptSubmit`, `PreToolUse`, `PostToolUse` | busy |
| `Stop`, `Notification` (a permission request or a wait for input), `SessionEnd` | idle |

Each hook runs `cyd-host agent-event claude busy|idle` (the shared channel above). The hook JSON is never read.

`cyd-host hooks install claude` does this: it merges the hooks into `~/.claude/settings.json`, keeping every other setting and hook.

## Busy and idle: Codex hooks

Codex supports command hooks in `~/.codex/hooks.json`. This setup targets codex-cli 0.166.0; [0.124.0 made hooks stable](https://github.com/openai/codex/releases/tag/rust-v0.124.0), but the minimum version supporting every event below has not been established. The installed CLI reports hooks as stable and enabled in `codex features list`; `codex --help` describes hook trust and `--no-daemon`. See OpenAI's [hooks documentation](https://developers.openai.com/codex/hooks) and [hook implementation](https://github.com/openai/codex/tree/rust-v0.166.0/codex-rs/hooks).

| Event | Records |
| --- | --- |
| `UserPromptSubmit`, `PreToolUse`, `PostToolUse` | busy |
| `PermissionRequest`, `Stop`, `SessionEnd`, `Interrupt` | idle |

Tool hooks refresh busy when supported tools start or finish. PermissionRequest occurs before approval; automatic approval can therefore briefly report idle. There is no verified event for every wait for user input or for resuming immediately after approval, so idle can persist until the next tool or prompt event. A tool or turn lasting over 15 minutes without another event is shown idle. Before the first event the bar shows activity unknown. Concurrent turns sharing one process can overwrite each other's state.

Merge the following into `~/.codex/hooks.json` (preserve existing hooks; inline `[[hooks.EVENT]]` tables in `~/.codex/config.toml` work too). Replace `/absolute/path/to/cyd-host` with the installed host binary's absolute path; a local debug build is `host/target/debug/cyd-host` under this checkout, after building it. Review and trust the hooks in Codex using `/hooks`.

```json
{
  "hooks": {
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event codex busy"}]}],
    "PreToolUse": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event codex busy"}]}],
    "PostToolUse": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event codex busy"}]}],
    "PermissionRequest": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event codex idle"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event codex idle"}]}],
    "SessionEnd": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event codex idle"}]}],
    "Interrupt": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event codex idle"}]}]
  }
}
```

`cyd-host hooks install codex` does this, and `--trust` also records Codex's hook trust through its app server (`hooks status --trust` shows it).

**Verified on this Mac (codex-cli 0.166.0, `codex exec`):** with `UserPromptSubmit` and `Stop` hooks given inline (`-c 'hooks.UserPromptSubmit=[...]'`, plus `--dangerously-bypass-hook-trust` for that one invocation, with a scratch `CYD_RUN_DIR`), both hooks ran as direct children of the `codex` process (the Homebrew cask binary on the allowlist), and `cyd-host agent-event` wrote `codex-<pid>` as `busy`, then `idle`. A `hooks.json` in an untrusted scratch project did not run: project hooks need a trusted project, and every non-managed hook needs trust (`/hooks`). Not verified: the interactive TUI, `codex app-server` (how T3 Code runs Codex), the daemon `--no-daemon` refers to, and the VS Code extension. If one of them runs hooks from a process that is not a Codex allowlist row within eight parents, nothing is recorded and the bar stays `running, activity unknown`; it never reads busy by mistake.

## Busy and idle: Grok Build hooks

Grok Build runs a command on lifecycle events. With the hooks below installed in `~/.grok/hooks/`, Grok is **busy** from a submitted prompt until its turn ends, including while it waits on tools, and **idle** otherwise. This setup targets grok 1.0.70 (the stable build on the development Mac). The shipped user guide (`~/.grok/docs/user-guide/10-hooks.md`, installed with the CLI) and xAI's [hooks documentation](https://docs.x.ai/build/features/hooks) describe the events; the lowest version that supports every event below has not been established (a third-party [release note](https://techdevnotes.com/releases/grok-build/1.0.11) puts `UserPromptSubmit` in 1.0.11).

| Event | Records |
| --- | --- |
| `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure` | busy |
| `Stop`, `StopFailure` (an API error), `StopCancelled` (an interrupt, a declined permission prompt, the turn limit), `SessionEnd` | idle |
| `Notification` of type `permission_prompt` or `idle_prompt` | idle |

Each hook runs `cyd-host agent-event grok busy|idle` (the shared channel above). The hook JSON on stdin is never read. The `Notification` hook has a matcher so that other notification types, such as `task_complete`, cannot report idle in the middle of a turn. `SessionStart` is not used: a new session has no prompt yet and stays `running, activity unknown` until the first event.

Tool hooks refresh busy on every tool call, which keeps the 15 minute timeout from expiring in a long turn. A single tool or model call lasting over 15 minutes without another event is shown idle. A permission prompt reports idle; after approval the bar stays idle until the tool finishes (`PostToolUse`) or the next tool starts. Subagents run hooks too: a subagent's `SessionEnd` can report idle while the main turn continues, until its next tool event. Concurrent sessions sharing one Grok process can overwrite each other's state. Grok also reads `~/.claude/settings.json` hooks; a `cyd-host agent-event claude ...` command there, run by Grok, records nothing because no Claude process is among its parents, unless Grok itself was started from inside a Claude Code session (for example from Claude's shell tool), in which case Grok's events also move the Claude mascot.

Create `~/.grok/hooks/cyd-system-monitor.json` (Grok merges every file in that directory with its other hooks, so nothing existing is edited). Replace `/absolute/path/to/cyd-host` with the installed host binary's absolute path; a local debug build is `host/target/debug/cyd-host` under this checkout, after building it. Grok holds back your own hooks in a folder it has not trusted (`/hooks-trust`, or `--trust`); your home directory, filesystem roots, and headless runs such as `grok -p` count as trusted. `/hooks` lists the loaded hooks.

```json
{
  "hooks": {
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event grok busy"}]}],
    "PreToolUse": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event grok busy"}]}],
    "PostToolUse": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event grok busy"}]}],
    "PostToolUseFailure": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event grok busy"}]}],
    "Notification": [{"matcher": "permission_prompt|idle_prompt", "hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event grok idle"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event grok idle"}]}],
    "StopFailure": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event grok idle"}]}],
    "StopCancelled": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event grok idle"}]}],
    "SessionEnd": [{"hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event grok idle"}]}]
  }
}
```

`cyd-host hooks install grok` does this (it owns the whole `cyd-system-monitor.json`).

**Verified on this Mac:** only the documentation and the CLI surface. `grok --help` lists no hook flag, and the shipped guide documents `$GROK_HOME` as the way to relocate the config directory, so an isolated test is possible in principle. A scratch `GROK_HOME` with a `config.toml` holding the hooks, a scratch `CYD_RUN_DIR` and `--leader-socket` in the scratch directory was tried with `grok -p`: grok 1.0.70 exits with "Not signed in" before starting a session, so no hook fired. A throwaway `XAI_API_KEY` did not change that. Copying credentials into the scratch home was not done. **Not verified:** that any hook runs, that its parent chain reaches a process on the Grok Build allowlist rows within eight parents (the rows match `~/.grok/downloads/grok-<semver>-macos-aarch64`, which is where `~/.grok/bin/grok` resolves), the interactive TUI, and the daemon route (`grok host-server`), which runs `Notification` and other observe hooks from a pool shared by sessions. If a hook is run by a process that is not on an allowlist row, or the hook is not run at all, nothing is recorded and the bar stays `running, activity unknown`; it never reads busy by mistake. A first run with a signed-in Grok, checking `<run dir>/agent-events/grok-<pid>`, would settle it; if the parent is an unlisted helper, add its exact resolved path as a new row.

## Busy and idle: Gemini (`agy`) hooks

Google's Antigravity CLI (`agy`, which this project calls Gemini) runs commands on lifecycle events listed in a `hooks.json`: the global `~/.gemini/config/hooks.json`, a workspace `<project>/.agents/hooks.json`, and one inside each installed plugin ([hooks documentation](https://antigravity.google/docs/hooks), [changelog](https://antigravity.google/changelog)). Each top-level key is a named group, so this adapter's hooks sit under their own `cyd-activity` group and can be disabled with `"enabled": false` without touching other groups. Unlike Codex and Grok Build, no trust step is documented. With the hooks below, Gemini is **busy** from a submitted prompt until the turn ends, including while it runs tools, and **idle** otherwise. This setup targets agy 1.4.12; `PreInvocation` ordering was settled in 1.1.10 according to the changelog.

| Event | Records |
| --- | --- |
| `PreInvocation` (before each model call), `PreToolUse`, `PostToolUse` (matcher `.*`, every tool) | busy |
| `Stop` (the turn ended: no more tool calls, cancelled, the invocation limit, or an error) | idle |

Each hook runs `cyd-host agent-event gemini busy|idle` (the shared channel above) through `/bin/sh -c`; the hook JSON on stdin is never read. `agy` has no event for a permission prompt, a wait for input, or the session ending: while it waits for a tool approval the bar stays busy (until the approval or the 15 minute timeout), and a session closed without a `Stop` reads idle after 15 minutes, or not running once the process exits. `SessionStart` is not used: a new session has no prompt yet and stays `running, activity unknown`.

Install as `~/.gemini/config/hooks.json`, or merge the `cyd-activity` group into an existing one. Replace `/absolute/path/to/cyd-host` with the installed host binary's absolute path.

```json
{
  "cyd-activity": {
    "PreInvocation": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event gemini busy"}],
    "PreToolUse": [{"matcher": ".*", "hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event gemini busy"}]}],
    "PostToolUse": [{"matcher": ".*", "hooks": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event gemini busy"}]}],
    "Stop": [{"type": "command", "command": "/absolute/path/to/cyd-host agent-event gemini idle"}]
  }
}
```

`cyd-host hooks install gemini` does this (it owns only the `cyd-activity` group).

**Verified on this Mac (agy 1.4.12, `agy -p`):** with `PreInvocation` and `Stop` hooks in a scratch project's `.agents/hooks.json` and a scratch `CYD_RUN_DIR`, both hooks ran as `/bin/sh` children of the `~/.local/bin/agy` process (two levels up from `cyd-host`), and `cyd-host agent-event` wrote `gemini-<pid>` as `busy`, then `idle`. That run hit the account's quota, and `Stop` still fired on the error. Not verified: `PreToolUse` and `PostToolUse` in a real turn, the interactive TUI, and the Antigravity desktop app and IDE (which read the same global file, but run their own processes that are not on the allowlist, so their hooks record nothing).

## Busy and idle: OpenCode plugin

OpenCode has no command hooks; its extension point is a plugin, a JavaScript module loaded by the OpenCode server. The plugin in [`host/integrations/opencode/cyd-system-monitor.js`](../host/integrations/opencode/cyd-system-monitor.js) subscribes to events and runs `cyd-host agent-event opencode busy|idle` (the shared channel above). It reads only each event's type name, never the event data. With it installed, OpenCode is **busy** from a submitted prompt until its turn ends, including while it waits on tools, and **idle** otherwise. This setup targets opencode 2.2.5 (Homebrew formula `opencode-v2`). The plugin format and event names below come from that binary's own plugin loader and `--print-logs` output, not from the public [plugins page](https://opencode.ai/docs/plugins), which describes the older format (`export const X = async () => ({...})` with `session.idle` and `permission.asked`); 2.2.5 rejects that format ("Plugin must export a default definition with an id and an effect or setup function"). The release that introduced the 2.x format has not been established.

| Event | Records |
| --- | --- |
| `session.execution.started`, `permission.replied`, tool hooks `execute.before` and `execute.after` | busy |
| `session.execution.succeeded`, `session.execution.failed`, `session.execution.interrupted`, `permission.asked`, `session.deleted` | idle |

The tool hooks refresh busy on every tool call, which keeps the 15 minute timeout from expiring in a long turn. A single model or tool call lasting over 15 minutes without another event is shown idle. `permission.replied` returns to busy once a permission prompt is answered, so a reply that rejects the tool can leave the bar busy until the turn ends. A new session has no prompt yet and stays `running, activity unknown` until the first event. OpenCode runs every session of every client in one server process (by default the background service, `opencode serve --service`), so concurrent sessions, and subagents, share one state file and can overwrite each other's state: the bar shows whichever reported last.

Install by copying the plugin to OpenCode's global plugin directory, `~/.config/opencode/plugins/cyd-system-monitor.js` (loaded at startup; `opencode reload` or restarting the background service picks up a change). Set the host binary's absolute path in the `CYD_HOST` line, replacing `/absolute/path/to/cyd-host`, or export `CYD_HOST_BIN` where the OpenCode server starts; a local debug build is `host/target/debug/cyd-host` under this checkout, after building it. Nothing else in OpenCode's configuration is edited. The plugin spawns the host with `spawnSync` (2 s limit, output discarded) so that the idle report is not lost when a one-shot `opencode run` exits right after its turn.

`cyd-host hooks install opencode` does this: it writes the plugin with the host binary's path filled in.

**Verified on this Mac (opencode 2.2.5):** with a scratch `OPENCODE_CONFIG_DIR`, scratch `XDG_*` directories and a scratch `CYD_RUN_DIR` (the real OpenCode configuration and background service were not touched; scratch files deleted afterwards), the plugin loaded. A one-line prompt to the free model `opencode/deepseek-v4.1-flash-free` that ran one shell command produced busy (turn start), busy (tool start), busy (tool end) and idle (turn end) in that order, both with `opencode run --standalone` and through a separate scratch `opencode serve` reached with `opencode run --server`. In both cases `cyd-host` was a direct child of the `opencode` server process, whose executable is `/opt/homebrew/Cellar/opencode-v2/2.2.5/bin/opencode`, an existing allowlist row, so the ancestor walk needs no new row, and `opencode-<pid>` was written with that pid. The real background service runs the same binary (`serve --service`), so it resolves the same way. **Not verified:** `permission.asked` and `permission.replied` (the default configuration asked for no permission in the test), `session.execution.failed` and `session.execution.interrupted`, the TUI, the desktop app, and `opencode mini`; they use the same server events, but none was run. If a hook ever runs outside an allowlisted process, nothing is recorded and the bar stays `running, activity unknown`; it never reads busy by mistake.
