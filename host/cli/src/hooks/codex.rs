// SPDX-License-Identifier: GPL-3.0-only

//! Codex runs only hooks it has been told to trust. Its app server reports
//! each hook's trust (`hooks/list`) and records trust (`config/batchWrite` on
//! `hooks.state`), the same calls its `/hooks` screen makes, so neither the
//! check nor the grant reimplements Codex's hash. The server is a child
//! process speaking newline-delimited JSON-RPC on stdio, behind
//! [`CodexRpc`] so everything else is tested with a fake. Every failure is
//! "trust unknown"; nothing here can block or break an install.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use super::adapters::is_ours;
use super::json::{self, Json};

/// The whole exchange with `codex app-server` is bounded to this long.
pub const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REPLY_BYTES: usize = 4 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexHook {
    pub key: String,
    /// `trusted`, `untrusted`, `modified` or `managed`.
    pub trust_status: String,
    pub current_hash: String,
    pub command: String,
}

impl CodexHook {
    fn is_ours(&self) -> bool {
        is_ours(&self.command, "codex")
    }
}

pub trait CodexRpc {
    /// Every hook Codex loads for sessions started in `home`.
    fn list(&self, home: &Path) -> Result<Vec<CodexHook>, String>;
    /// Records trust for `(key, hash)` pairs.
    fn grant(&self, home: &Path, grants: &[(String, String)]) -> Result<(), String>;
}

/// Hooks that Codex would not run, as `(key, current hash)`, of those whose
/// whole command is one `installed` just wrote. Trust lets a command run, so
/// one that only resembles ours gets none.
pub fn needs_grant(hooks: &[CodexHook], installed: &[String]) -> Vec<(String, String)> {
    hooks
        .iter()
        .filter(|h| {
            installed.contains(&h.command)
                && matches!(h.trust_status.as_str(), "untrusted" | "modified")
        })
        .filter(|h| !h.current_hash.is_empty())
        .map(|h| (h.key.clone(), h.current_hash.clone()))
        .collect()
}

/// One line of status text for the trust of our hooks.
pub fn describe(hooks: &[CodexHook]) -> String {
    let ours: Vec<&CodexHook> = hooks.iter().filter(|h| h.is_ours()).collect();
    if ours.is_empty() {
        return "no cyd-host hooks loaded by Codex".to_string();
    }
    let count = |status: &str| ours.iter().filter(|h| h.trust_status == status).count();
    let unrun = ours.len() - count("trusted") - count("managed");
    if unrun == 0 {
        return format!("all {} hooks trusted", ours.len());
    }
    let mut parts = Vec::new();
    for status in ["untrusted", "modified"] {
        if count(status) > 0 {
            parts.push(format!("{} {status}", count(status)));
        }
    }
    if parts.is_empty() {
        parts.push(format!("{unrun} in an unknown state"));
    }
    format!(
        "{} of {} hooks not trusted ({}); `cyd-host hooks install codex --trust` trusts them",
        unrun,
        ours.len(),
        parts.join(", ")
    )
}

/// The real thing: `codex app-server`.
pub struct AppServer {
    pub program: OsString,
    pub timeout: Duration,
}

impl Default for AppServer {
    fn default() -> Self {
        AppServer {
            program: codex_program(),
            timeout: TIMEOUT,
        }
    }
}

#[cfg(not(windows))]
fn codex_program() -> OsString {
    "codex".into()
}

/// On Windows only a `codex.exe` on the agent allowlist: a name searched on
/// `PATH`, or in the current directory, could be anyone's. Empty when there is
/// none.
#[cfg(windows)]
fn codex_program() -> OsString {
    platform::agents::installed_codex()
        .map(Into::into)
        .unwrap_or_default()
}

/// One line from the app server, or the news that one was too long to read.
enum Line {
    Text(String),
    TooLong,
}

/// The next line of `reader` (without its line ending), reading at most `cap`
/// bytes of it: a longer line is `TooLong` and nothing more is read, so a
/// server that never sends a newline cannot make this buffer without limit.
/// `None` at the end of input, a read error or a line that is not UTF-8.
fn next_line(reader: &mut impl BufRead, cap: usize) -> Option<Line> {
    let mut bytes = Vec::new();
    let read = reader
        .by_ref()
        .take(cap as u64 + 1)
        .read_until(b'\n', &mut bytes)
        .ok()?;
    if read == 0 {
        return None;
    }
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    } else if bytes.len() > cap {
        return Some(Line::TooLong);
    }
    String::from_utf8(bytes).ok().map(Line::Text)
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<Line>,
    deadline: Instant,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn object(fields: Vec<(&str, Json)>) -> Json {
    Json::Obj(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

impl Session {
    fn start(server: &AppServer) -> Result<Session, String> {
        if server.program.is_empty() {
            return Err("cannot run codex: no codex.exe on the agent allowlist".to_string());
        }
        let mut child = Command::new(&server.program)
            .arg("app-server")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run codex: {e}"))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err("cannot talk to codex".to_string());
        };
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            while let Some(line) = next_line(&mut stdout, MAX_REPLY_BYTES) {
                let too_long = matches!(line, Line::TooLong);
                if tx.send(line).is_err() || too_long {
                    break;
                }
            }
        });
        let mut session = Session {
            child,
            stdin,
            lines,
            deadline: Instant::now() + server.timeout,
        };
        let info = object(vec![
            ("name", Json::str("cyd-host")),
            ("version", Json::str(env!("CARGO_PKG_VERSION"))),
        ]);
        session.request(0, "initialize", object(vec![("clientInfo", info)]))?;
        session.send(&object(vec![("method", Json::str("initialized"))]))?;
        Ok(session)
    }

    fn send(&mut self, message: &Json) -> Result<(), String> {
        let line = format!("{}\n", json::compact(message));
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.flush())
            .map_err(|e| format!("codex closed its input: {e}"))
    }

    /// Sends a request and returns its `result`, skipping notifications.
    fn request(&mut self, id: u32, method: &str, params: Json) -> Result<Json, String> {
        self.send(&object(vec![
            ("id", Json::Num(id.to_string())),
            ("method", Json::str(method)),
            ("params", params),
        ]))?;
        loop {
            let left = self.deadline.saturating_duration_since(Instant::now());
            let line = match self.lines.recv_timeout(left) {
                Ok(Line::Text(line)) => line,
                Ok(Line::TooLong) => {
                    return Err(format!(
                        "codex sent a line over {MAX_REPLY_BYTES} bytes: too long"
                    ))
                }
                Err(RecvTimeoutError::Timeout) => return Err("codex did not answer in time".into()),
                Err(RecvTimeoutError::Disconnected) => return Err("codex exited".into()),
            };
            let Ok(message) = json::parse_limited(&line, MAX_REPLY_BYTES) else {
                continue;
            };
            if message.get("id") != Some(&Json::Num(id.to_string())) {
                continue;
            }
            if let Some(error) = message.get("error") {
                let why = error
                    .get("message")
                    .and_then(Json::as_str)
                    .unwrap_or("error");
                return Err(format!("codex {method}: {why}"));
            }
            return message
                .get("result")
                .cloned()
                .ok_or_else(|| format!("codex {method}: no result"));
        }
    }
}

fn home_text(home: &Path) -> Result<&str, String> {
    home.to_str().ok_or_else(|| "home is not UTF-8".to_string())
}

/// `result.data[0].hooks[]` of a `hooks/list` reply.
fn parse_hooks(result: &Json) -> Result<Vec<CodexHook>, String> {
    let hooks = result
        .get("data")
        .and_then(Json::as_array)
        .and_then(|data| data.first())
        .and_then(|first| first.get("hooks"))
        .and_then(Json::as_array)
        .ok_or("unexpected hooks/list reply")?;
    Ok(hooks
        .iter()
        .filter_map(|hook| {
            Some(CodexHook {
                key: hook.get("key")?.as_str()?.to_string(),
                trust_status: hook.get("trustStatus")?.as_str()?.to_string(),
                current_hash: hook
                    .get("currentHash")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_string(),
                command: hook
                    .get("command")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
        })
        .collect())
}

impl CodexRpc for AppServer {
    fn list(&self, home: &Path) -> Result<Vec<CodexHook>, String> {
        let mut session = Session::start(self)?;
        let cwds = Json::Arr(vec![Json::str(home_text(home)?)]);
        let result = session.request(1, "hooks/list", object(vec![("cwds", cwds)]))?;
        parse_hooks(&result)
    }

    fn grant(&self, home: &Path, grants: &[(String, String)]) -> Result<(), String> {
        home_text(home)?;
        let mut session = Session::start(self)?;
        let state = Json::Obj(
            grants
                .iter()
                .map(|(key, hash)| (key.clone(), object(vec![("trusted_hash", Json::str(hash))])))
                .collect(),
        );
        let edit = object(vec![
            ("keyPath", Json::str("hooks.state")),
            ("value", state),
            ("mergeStrategy", Json::str("upsert")),
        ]);
        let params = object(vec![
            ("edits", Json::Arr(vec![edit])),
            ("filePath", Json::Null),
            ("expectedVersion", Json::Null),
            ("reloadUserConfig", Json::Bool(true)),
        ]);
        session.request(2, "config/batchWrite", params).map(|_| ())
    }
}

#[cfg(test)]
pub mod tests {
    use std::cell::RefCell;

    use super::*;

    /// What the macOS form writes for `/opt/cyd/cyd-host`.
    pub const OURS: &str = "'/opt/cyd/cyd-host' agent-event codex busy 2>/dev/null || true";

    pub fn hook(key: &str, status: &str, ours: bool) -> CodexHook {
        CodexHook {
            key: key.to_string(),
            trust_status: status.to_string(),
            current_hash: format!("sha256:{key}"),
            command: if ours { OURS } else { "herdr notify" }.to_string(),
        }
    }

    /// A fake Codex: what it lists, and the grants it was given.
    pub struct Fake {
        pub hooks: Result<Vec<CodexHook>, String>,
        pub granted: RefCell<Vec<(String, String)>>,
    }

    impl CodexRpc for Fake {
        fn list(&self, _: &Path) -> Result<Vec<CodexHook>, String> {
            self.hooks.clone()
        }

        fn grant(&self, _: &Path, grants: &[(String, String)]) -> Result<(), String> {
            self.granted.borrow_mut().extend_from_slice(grants);
            Ok(())
        }
    }

    #[test]
    fn only_our_untrusted_or_modified_hooks_need_a_grant() {
        let hooks = vec![
            hook("a", "trusted", true),
            hook("b", "untrusted", true),
            hook("c", "modified", true),
            hook("d", "untrusted", false),
            hook("e", "managed", true),
        ];
        assert_eq!(
            needs_grant(&hooks, &[OURS.into()]),
            [
                ("b".to_string(), "sha256:b".to_string()),
                ("c".to_string(), "sha256:c".to_string())
            ]
        );
        let mut empty_hash = hook("f", "untrusted", true);
        empty_hash.current_hash.clear();
        assert!(needs_grant(&[empty_hash], &[OURS.into()]).is_empty());
        // Our words in someone else's command earn it nothing.
        let mut alike = hook("g", "untrusted", true);
        alike.command = "echo agent-event codex busy".into();
        assert!(needs_grant(&[alike], &[OURS.into()]).is_empty());
    }

    #[test]
    fn trust_is_described_for_our_hooks_only() {
        assert_eq!(describe(&[]), "no cyd-host hooks loaded by Codex");
        assert_eq!(
            describe(&[hook("x", "untrusted", false)]),
            "no cyd-host hooks loaded by Codex"
        );
        assert_eq!(
            describe(&[
                hook("a", "trusted", true),
                hook("b", "managed", true),
                hook("c", "untrusted", false)
            ]),
            "all 2 hooks trusted"
        );
        let text = describe(&[
            hook("a", "trusted", true),
            hook("b", "untrusted", true),
            hook("c", "modified", true),
        ]);
        assert!(
            text.starts_with("2 of 3 hooks not trusted (1 untrusted, 1 modified)"),
            "{text}"
        );
    }

    #[test]
    fn a_hooks_list_reply_is_read() {
        let reply = json::parse(
            r#"{"data":[{"cwd":"/h","hooks":[
              {"key":"/h/.codex/hooks.json:stop:0:0","trustStatus":"untrusted","currentHash":"sha256:1","command":"'/b/cyd-host' agent-event codex idle 2>/dev/null || true"},
              {"key":"other","trustStatus":"trusted","currentHash":"sha256:2","command":"herdr"},
              {"trustStatus":"trusted"}
            ]}]}"#,
        )
        .unwrap();
        let hooks = parse_hooks(&reply).unwrap();
        assert_eq!(hooks.len(), 2);
        assert!(hooks[0].is_ours() && !hooks[1].is_ours());
        assert_eq!(hooks[0].current_hash, "sha256:1");
        assert!(parse_hooks(&json::parse("{}").unwrap()).is_err());
        assert!(parse_hooks(&json::parse(r#"{"data":[]}"#).unwrap()).is_err());
    }

    #[cfg(unix)]
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-codex-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn script(dir: &Path, body: &str) -> OsString {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("codex");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.into()
    }

    #[cfg(unix)]
    #[test]
    fn the_app_server_exchange_lists_and_grants() {
        let dir = scratch("exchange");
        // A fake `codex app-server`: answers initialize, ignores the
        // notification, then answers whatever single request follows.
        let program = script(
            &dir,
            r#"read init; echo '{"jsonrpc":"2.0","method":"noise","params":{}}'
echo '{"id":0,"result":{"userAgent":"fake"}}'
read initialized
read request
case "$request" in
  *hooks/list*) echo '{"id":1,"result":{"data":[{"hooks":[{"key":"k1","trustStatus":"untrusted","currentHash":"h1","command":"x agent-event codex busy"}]}]}}' ;;
  *config/batchWrite*) echo "$request" > "$(dirname "$0")/write.txt"; echo '{"id":2,"result":{"status":"ok"}}' ;;
esac"#,
        );
        let server = AppServer {
            program,
            timeout: Duration::from_secs(10),
        };
        let hooks = server.list(Path::new("/h")).unwrap();
        assert_eq!(
            hooks,
            [CodexHook {
                key: "k1".into(),
                trust_status: "untrusted".into(),
                current_hash: "h1".into(),
                command: "x agent-event codex busy".into(),
            }]
        );
        server
            .grant(Path::new("/h"), &[("k1".into(), "h1".into())])
            .unwrap();
        let sent = std::fs::read_to_string(dir.join("write.txt")).unwrap();
        assert!(sent.contains("\"keyPath\":\"hooks.state\""), "{sent}");
        assert!(
            sent.contains("{\"k1\":{\"trusted_hash\":\"h1\"}}"),
            "{sent}"
        );
        assert!(
            sent.contains("\"mergeStrategy\":\"upsert\"")
                && sent.contains("\"reloadUserConfig\":true"),
            "{sent}"
        );
        assert!(
            sent.contains("\"filePath\":null") && sent.contains("\"expectedVersion\":null"),
            "{sent}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reply_line_over_the_cap_is_refused_before_it_is_buffered() {
        // An endless line: reading it whole would never end, so only a bounded
        // read can answer at all.
        let mut endless = BufReader::new(std::io::repeat(b'a'));
        assert!(matches!(
            next_line(&mut endless, 1_024),
            Some(Line::TooLong)
        ));
        let mut lines = BufReader::new(&b"short\r\nsecond\nlast"[..]);
        let mut read = || match next_line(&mut lines, 16) {
            Some(Line::Text(text)) => Some(text),
            _ => None,
        };
        assert_eq!(read().as_deref(), Some("short"));
        assert_eq!(read().as_deref(), Some("second"));
        assert_eq!(read().as_deref(), Some("last"), "no final newline");
        assert_eq!(read(), None);
        // Exactly at the cap is fine, one over is not.
        let mut at_cap = BufReader::new(&b"0123456789abcdef\n"[..]);
        assert!(matches!(next_line(&mut at_cap, 16), Some(Line::Text(t)) if t.len() == 16));
        let mut over = BufReader::new(&b"0123456789abcdefg\n"[..]);
        assert!(matches!(next_line(&mut over, 16), Some(Line::TooLong)));
    }

    #[cfg(unix)]
    #[test]
    fn an_oversized_reply_from_codex_is_an_error_not_a_wait() {
        let dir = scratch("oversized");
        // One 5 MiB line (over the 4 MiB cap), then silence.
        let program = script(
            &dir,
            "read init; head -c 5242880 /dev/zero | tr '\\000' a; echo; sleep 30",
        );
        let server = AppServer {
            program,
            timeout: Duration::from_secs(10),
        };
        let started = Instant::now();
        let error = server.list(Path::new("/h")).unwrap_err();
        assert!(error.contains("too long"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_codex_times_out_and_is_killed() {
        let dir = scratch("silent");
        let program = script(&dir, "echo $$ > \"$(dirname \"$0\")/pid.txt\"; sleep 30");
        let server = AppServer {
            program,
            timeout: Duration::from_millis(300),
        };
        let started = Instant::now();
        let error = server.list(Path::new("/h")).unwrap_err();
        assert!(error.contains("in time"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
        let pid: i32 = std::fs::read_to_string(dir.join("pid.txt"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let alive = Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!alive, "the child was not killed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn errors_exits_and_a_missing_program_are_reported_not_raised() {
        let dir = scratch("errors");
        let server = AppServer {
            program: script(
                &dir,
                "read l; echo '{\"id\":0,\"error\":{\"message\":\"nope\"}}'",
            ),
            timeout: Duration::from_secs(5),
        };
        assert!(server.list(Path::new("/h")).unwrap_err().contains("nope"));
        let server = AppServer {
            program: script(&dir, "exit 3"),
            timeout: Duration::from_secs(5),
        };
        assert!(server.list(Path::new("/h")).is_err());
        let server = AppServer {
            program: dir.join("absent").into(),
            timeout: Duration::from_secs(5),
        };
        assert!(server
            .list(Path::new("/h"))
            .unwrap_err()
            .contains("cannot run codex"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
