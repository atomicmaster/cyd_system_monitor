// SPDX-License-Identifier: GPL-3.0-only

//! The Windows command forms: their golden configs and spellings (on any
//! system), and on Windows each form run through its real shell with a
//! stand-in program that records its arguments.

use std::fs;
use std::path::Path;

use super::adapters::{self, invocation, Edit, Format, HookState, Scope, ADAPTERS};
use super::json::{self, Json};
use super::*;

/// Spaces, an apostrophe and a letter outside ASCII.
const BIN: &str = r"C:\Users\Zoë O'Brien\My Tools\cyd-host.exe";

fn fixture_path(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/hooks")
        .join(name)
}

fn present(_: &str) -> bool {
    true
}

fn state(slug: &str, text: &str, binary: &str) -> HookState {
    classify(adapter_for(slug).unwrap(), Some(text), binary, &present)
}

fn written(edit: Result<Edit, String>) -> String {
    match edit {
        Ok(Edit::Write(text)) => text,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_folder_named_like_a_shell_word_is_part_of_the_path() {
    for binary in [
        r"C:\call center\cyd-host.exe",
        r"C:\a \call me\cyd-host.exe",
        r"C:\agent-event codex busy\cyd-host.exe",
        "/Users/a/call center/cyd-host",
        "/Users/a/call me/it's/cyd-host",
    ] {
        for adapter in ADAPTERS {
            let slug = adapter.slug();
            let installed = written(adapters::install(adapter, None, binary));
            assert_eq!(
                state(slug, &installed, binary),
                HookState::Installed,
                "{slug} {binary}"
            );
        }
    }
}

#[test]
fn every_adapter_matches_its_windows_golden_and_round_trips() {
    for adapter in ADAPTERS {
        let slug = adapter.slug();
        let ext = adapter.file.rsplit('.').next().unwrap();
        // A foreign plugin is refused, so it is installed into nothing.
        let foreign = matches!(adapter.format, Format::Json { .. })
            .then(|| fs::read_to_string(fixture_path(&format!("{slug}.foreign.{ext}"))).unwrap());
        let installed = written(adapters::install(adapter, foreign.as_deref(), BIN));
        let golden = fixture_path(&format!("{slug}.installed.windows.{ext}"));
        if std::env::var_os("UPDATE_FIXTURES").is_some() {
            fs::write(&golden, &installed).unwrap();
        }
        assert_eq!(installed, fs::read_to_string(golden).unwrap(), "{slug}");
        assert_eq!(state(slug, &installed, BIN), HookState::Installed, "{slug}");
        assert_eq!(
            adapters::install(adapter, Some(&installed), BIN),
            Ok(Edit::Unchanged),
            "{slug}"
        );
        let removed = adapters::remove(adapter, Some(&installed)).unwrap();
        let restored = match adapter.format {
            Format::Json {
                scope: Scope::WholeFile,
                ..
            }
            | Format::Plugin => Edit::Delete,
            Format::Json { .. } => Edit::Write(foreign.unwrap()),
        };
        assert_eq!(removed, restored, "{slug}");
        // Moved: outdated, and re-pointed by the next install.
        let moved = r"D:\new place\cyd-host.exe";
        assert!(
            matches!(state(slug, &installed, moved), HookState::Outdated(why) if why.contains("pointing at")),
            "{slug}"
        );
        let repointed = written(adapters::install(adapter, Some(&installed), moved));
        assert_eq!(
            state(slug, &repointed, moved),
            HookState::Installed,
            "{slug}"
        );
    }
}

#[test]
fn another_spelling_of_the_same_path_is_still_ours() {
    for spelled in [
        r"c:\users\ZOË o'brien\my tools\CYD-HOST.EXE",
        "C:/Users/Zoë O'Brien/My Tools/cyd-host.exe",
        r"C:\Users\Zoë O'Brien\My Tools\cyd-host",
    ] {
        for adapter in ADAPTERS {
            let text = written(adapters::install(adapter, None, spelled));
            assert_eq!(
                state(adapter.slug(), &text, BIN),
                HookState::Installed,
                "{} {spelled}",
                adapter.slug()
            );
        }
    }
}

#[test]
fn an_older_form_is_outdated_replaced_and_removed() {
    // What a hand-made config or a macOS habit would leave.
    let old = format!(
        "'{}' agent-event claude idle 2>/dev/null || true",
        BIN.replace('\\', "/").replace('\'', r"'\''")
    );
    let text = format!(
        r#"{{"hooks":{{"Stop":[{{"hooks":[{{"type":"command","command":{}}}]}}]}}}}"#,
        json::compact(&Json::str(&old))
    );
    let HookState::Partial(note) = state("claude", &text, BIN) else {
        panic!("expected partial")
    };
    assert!(note.contains("cannot run as written"), "{note}");
    let claude = adapter_for("claude").unwrap();
    let after = written(adapters::install(claude, Some(&text), BIN));
    assert!(!after.contains("2>/dev/null"), "{after}");
    assert_eq!(state("claude", &after, BIN), HookState::Installed);
    assert_eq!(adapters::remove(claude, Some(&text)), Ok(Edit::Delete));

    // An exec form where only a string works: the args go.
    let codex = adapter_for("codex").unwrap();
    let exec = format!(
        r#"{{"hooks":{{"Stop":[{{"hooks":[{{"type":"command","command":{},"args":["agent-event","codex","idle"]}}]}}]}}}}"#,
        json::compact(&Json::str(BIN))
    );
    let HookState::Partial(note) = state("codex", &exec, BIN) else {
        panic!("expected partial")
    };
    assert!(note.contains("cannot run as written"), "{note}");
    let after = written(adapters::install(codex, Some(&exec), BIN));
    assert!(!after.contains("\"args\""), "{after}");
    assert_eq!(state("codex", &after, BIN), HookState::Installed);
    assert_eq!(adapters::remove(codex, Some(&exec)), Ok(Edit::Delete));
}

#[test]
fn another_programs_exec_hook_with_our_words_is_not_ours() {
    let claude = adapter_for("claude").unwrap();
    for (command, args) in [
        ("logger.exe", r#"["agent-event","claude","busy"]"#),
        (
            "C:/x/cyd-host.exe",
            r#"["agent-event","claude","busy","more"]"#,
        ),
        ("C:/x/cyd-host.exe", r#"["agent-event","claude","other"]"#),
        ("C:/x/cyd-host.exe", r#"["status"]"#),
    ] {
        let hook = format!(r#"{{"type":"command","command":"{command}","args":{args}}}"#);
        let text = format!(r#"{{"hooks":{{"Stop":[{{"hooks":[{hook}]}}]}}}}"#);
        assert_eq!(
            adapters::remove(claude, Some(&text)),
            Ok(Edit::Unchanged),
            "{hook}"
        );
        let after = written(adapters::install(claude, Some(&text), BIN));
        let removed = written(adapters::remove(claude, Some(&after)));
        assert_eq!(
            json::parse(&removed).unwrap(),
            json::parse(&text).unwrap(),
            "{hook}"
        );
    }
}

#[test]
fn a_foreign_hook_in_the_gemini_group_outlives_ours() {
    let gemini = adapter_for("gemini").unwrap();
    let text =
        r#"{"cyd-activity":{"enabled":true,"Stop":[{"type":"command","command":"theirs"}]}}"#;
    let after = written(adapters::install(gemini, Some(text), BIN));
    assert_eq!(state("gemini", &after, BIN), HookState::Installed);
    let removed = written(adapters::remove(gemini, Some(&after)));
    assert_eq!(json::parse(&removed).unwrap(), json::parse(text).unwrap());
}

#[test]
fn a_path_a_shell_would_change_is_refused_for_that_agent_only() {
    let works = |slug: &str, binary: &str| {
        invocation(adapter_for(slug).unwrap(), binary, HookActivity::Busy).is_ok()
    };
    for bad in ["%TEMP%", "a^b", "$home", "a`b", "a\u{201d}b"] {
        let binary = format!(r"C:\x {bad}\cyd-host.exe");
        assert!(!works("codex", &binary), "{bad}");
        assert_eq!(works("gemini", &binary), !bad.contains(['%', '^']), "{bad}");
        assert!(works("claude", &binary) && works("grok", &binary), "{bad}");
    }
    let joined = r"C:\R&D\cyd-host.exe";
    assert!(!works("codex", joined) && works("gemini", joined));
    assert!(works("codex", r"C:\R & D\cyd-host.exe"));
    let joined = r"C:\a(b)\cyd-host.exe";
    assert!(!works("codex", joined) && works("gemini", joined));
}

#[test]
fn a_plain_path_is_a_bare_word() {
    let command = |slug: &str| {
        invocation(
            adapter_for(slug).unwrap(),
            r"C:\cyd\cyd-host.exe",
            HookActivity::Idle,
        )
        .unwrap()
        .command
    };
    assert_eq!(
        command("codex"),
        r"C:\cyd\cyd-host.exe agent-event codex idle"
    );
    assert_eq!(
        command("gemini"),
        r"C:\cyd\cyd-host.exe agent-event gemini idle"
    );
}

#[cfg(windows)]
mod real {
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    use super::*;

    /// A scratch directory holding a program that writes its arguments beside
    /// itself, at `<dir>/<folder>/cyd-host.exe`.
    struct StandIn {
        dir: PathBuf,
        program: String,
    }

    impl StandIn {
        fn new(test: &str, folder: &str) -> StandIn {
            let dir = std::env::temp_dir().join(format!("cyd-shell-{test}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            let at = dir.join(folder);
            fs::create_dir_all(&at).unwrap();
            let source = dir.join("stand_in.rs");
            fs::write(
                &source,
                r#"fn main() {
                    let args: Vec<String> = std::env::args().skip(1).collect();
                    let out = std::env::current_exe().unwrap().with_extension("args");
                    std::fs::write(out, args.join("|")).unwrap();
                }"#,
            )
            .unwrap();
            let program = at.join("cyd-host.exe");
            let built = Command::new("rustc")
                .arg("-o")
                .arg(&program)
                .arg(&source)
                .status()
                .expect("rustc is on PATH");
            assert!(built.success());
            StandIn {
                program: program.to_str().unwrap().to_string(),
                dir,
            }
        }

        /// Runs `command` and returns what the stand-in was started with.
        fn run(&self, command: &mut Command) -> String {
            let record = Path::new(&self.program).with_extension("args");
            let _ = fs::remove_file(&record);
            let output = command
                .current_dir(&self.dir)
                .stdin(Stdio::null())
                .output()
                .unwrap();
            assert!(output.status.success(), "{command:?}: {output:?}");
            fs::read_to_string(record).unwrap_or_else(|e| panic!("{command:?}: {e}: {output:?}"))
        }

        fn invocation(&self, slug: &str) -> adapters::Invocation {
            invocation(
                adapter_for(slug).unwrap(),
                &self.program,
                HookActivity::Busy,
            )
            .unwrap()
        }
    }

    impl Drop for StandIn {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// Quoted with spaces, quoted without, and bare.
    const FOLDERS: [&str; 3] = ["Zoë O'Brien (x) & co", "O'Brien", "Zoë"];

    #[test]
    fn codex_commands_run_in_powershell_and_cmd_as_codex_starts_them() {
        for (n, folder) in FOLDERS.iter().enumerate() {
            let stand_in = StandIn::new(&format!("codex{n}"), folder);
            let line = stand_in.invocation("codex").command;
            // What codex-rs/hooks adds for PowerShell and for cmd.exe.
            let script = format!(
                "{line}\nif ($?) {{ exit 0 }}\nif ($LASTEXITCODE) {{ exit $LASTEXITCODE }}\nexit 1"
            );
            for shell in ["powershell.exe", "pwsh.exe"] {
                let found = Command::new(shell)
                    .args(["-NoProfile", "-Command", "exit 0"])
                    .status();
                // PowerShell 7 is optional.
                if found.is_err() {
                    assert_eq!(shell, "pwsh.exe");
                    continue;
                }
                let mut command = Command::new(shell);
                command.args(["-NoProfile", "-Command", &script]);
                assert_eq!(
                    stand_in.run(&mut command),
                    "agent-event|codex|busy",
                    "{line}"
                );
            }
            let mut command = Command::new("cmd.exe");
            command.arg("/C").raw_arg(format!("\"{line}\""));
            assert_eq!(
                stand_in.run(&mut command),
                "agent-event|codex|busy",
                "{line}"
            );
        }
    }

    #[test]
    fn gemini_commands_run_in_cmd_as_written() {
        for (n, folder) in FOLDERS.iter().enumerate() {
            let stand_in = StandIn::new(&format!("gemini{n}"), folder);
            let line = stand_in.invocation("gemini").command;
            for (flags, raw) in [
                (&["/c"][..], line.clone()),
                (&["/c"][..], format!("\"{line}\"")),
                (&["/d", "/s", "/c"][..], format!("\"{line}\"")),
            ] {
                let mut command = Command::new("cmd.exe");
                command.args(flags).raw_arg(&raw);
                assert_eq!(
                    stand_in.run(&mut command),
                    "agent-event|gemini|busy",
                    "{raw}"
                );
            }
        }
    }

    #[test]
    fn exec_forms_run_without_a_shell() {
        let stand_in = StandIn::new("exec", "Zoë O'Brien %TEMP% & co");
        for slug in ["claude", "grok"] {
            let hook = stand_in.invocation(slug);
            let mut command = Command::new(&hook.command);
            command.args(hook.args.unwrap());
            assert_eq!(
                stand_in.run(&mut command),
                format!("agent-event|{slug}|busy")
            );
        }
    }

    /// The plugin under Node, standing in for OpenCode's server. Skipped where
    /// Node is not installed.
    #[test]
    fn the_plugin_starts_the_program_at_its_path() {
        if Command::new("node").arg("--version").output().is_err() {
            eprintln!("skipped: no node");
            return;
        }
        let stand_in = StandIn::new("plugin", "Zoë O'Brien %TEMP% & co");
        let source = adapters::plugin_source(&stand_in.program);
        assert!(source.contains("windowsHide: true"), "{source}");
        fs::write(stand_in.dir.join("plugin.mjs"), source).unwrap();
        fs::write(
            stand_in.dir.join("host.mjs"),
            "import plugin from './plugin.mjs'\n\
             const hooks = {}\n\
             await plugin.setup({ tool: { hook: (name, f) => (hooks[name] = f) },\n\
               event: { subscribe: async function* () {} } })\n\
             hooks['execute.before']()\n",
        )
        .unwrap();
        let mut command = Command::new("node");
        command.arg("host.mjs").env_remove("CYD_HOST_BIN");
        assert_eq!(stand_in.run(&mut command), "agent-event|opencode|busy");
    }

    #[test]
    fn a_config_keeps_its_byte_order_mark_and_crlf_through_install_and_remove() {
        let home = std::env::temp_dir().join(format!("cyd-hooks-bom-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let claude = home.join(".claude/settings.json");
        let gemini = home.join(".gemini/config/hooks.json");
        for file in [&claude, &gemini] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
        }
        let original = "\u{feff}{\r\n  \"theme\": \"dark\"\r\n}";
        fs::write(&claude, original).unwrap();
        fs::write(&gemini, "\u{feff}{\r\n  \"other\": {}\r\n}\r\n").unwrap();
        let ctx = Context {
            home: &home,
            binary: BIN,
            unix_seconds: 0,
            codex: &Unchecked,
        };
        let run = |action: &str| {
            let args = [action, "claude", "gemini"].map(String::from);
            execute(&parse_args(&args).unwrap(), &ctx)
        };
        assert!(run("install").iter().all(|o| o.fine));
        let text = fs::read_to_string(&claude).unwrap();
        assert!(text.starts_with("\u{feff}{\r\n"), "{text:?}");
        assert!(!text.ends_with('\n'));
        assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
        // JSON escapes the path's backslashes.
        assert!(text.contains(r"C:\\Users\\Zoë O'Brien\\My Tools\\cyd-host.exe"));
        let text = fs::read_to_string(&gemini).unwrap();
        assert!(text.starts_with("{\r\n"), "agy takes no mark: {text:?}");
        for outcome in run("status") {
            assert!(
                outcome.lines[0].contains("does not exist"),
                "read through the mark: {:?}",
                outcome.lines
            );
        }
        assert!(run("remove").iter().all(|o| o.fine));
        assert_eq!(fs::read_to_string(&claude).unwrap(), original);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_mark_codex_cannot_read_and_a_lost_last_newline_are_mended_by_install() {
        let home = std::env::temp_dir().join(format!("cyd-hooks-mend-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let binary = home.join("cyd-host.exe");
        fs::write(&binary, "").unwrap();
        let ctx = Context {
            home: &home,
            binary: binary.to_str().unwrap(),
            unix_seconds: 0,
            codex: &Unchecked,
        };
        let run = |action: &str| {
            let args = [action, "codex", "opencode"].map(String::from);
            execute(&parse_args(&args).unwrap(), &ctx)
        };
        let codex = home.join(".codex/hooks.json");
        let plugin = home.join(".config/opencode/plugins/cyd-system-monitor.js");
        fs::create_dir_all(codex.parent().unwrap()).unwrap();
        fs::create_dir_all(home.join(".config/opencode")).unwrap();
        assert!(run("install").iter().all(|o| o.fine));
        assert!(run("status").iter().all(|o| o.lines[0] == "installed"));
        let good = [&codex, &plugin].map(|file| fs::read_to_string(file).unwrap());
        fs::write(&codex, format!("\u{feff}{}", good[0])).unwrap();
        fs::write(&plugin, good[1].trim_end()).unwrap();
        for outcome in run("status") {
            assert!(outcome.lines[0].starts_with("outdated"), "{outcome:?}");
        }
        assert!(run("install").iter().all(|o| o.fine));
        assert!(run("status").iter().all(|o| o.lines[0] == "installed"));
        assert_eq!(
            [&codex, &plugin].map(|file| fs::read_to_string(file).unwrap()),
            good
        );
        let _ = fs::remove_dir_all(&home);
    }
}
