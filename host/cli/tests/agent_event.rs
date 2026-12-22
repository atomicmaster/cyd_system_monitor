// SPDX-License-Identifier: GPL-3.0-only

//! `cyd-host agent-event` as an agent's hook runs it: the input is taken and
//! the exit status is 0 whatever happens.

use std::io::Write;
use std::process::{Command, Stdio};

const PROGRAM: &str = env!("CARGO_BIN_EXE_cyd-host");

#[test]
fn input_is_drained_unread_and_the_exit_status_is_always_zero() {
    let run_dir = std::env::temp_dir().join(format!("cyd-event-{}", std::process::id()));
    // More than a pipe holds, so writing fails unless it is read to its end.
    let input = vec![b'{'; 3 << 20];
    for args in [
        &["agent-event", "claude", "busy"][..],
        &["agent-event", "nobody", "busy"],
        &["agent-event", "codex", "resting"],
        &["agent-event"],
    ] {
        let mut child = Command::new(PROGRAM)
            .args(args)
            .env("CYD_RUN_DIR", &run_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        // `agy` and Codex read a hook's output as an answer.
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "{args:?}: {output:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&run_dir);
}

#[test]
fn an_input_that_is_never_closed_holds_the_agent_up_only_briefly() {
    let started = std::time::Instant::now();
    let mut child = Command::new(PROGRAM)
        .args(["agent-event", "nobody", "busy"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut open = child.stdin.take().unwrap();
    open.write_all(b"{}").unwrap();
    assert!(child.wait().unwrap().success());
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    drop(open);
}

/// What the window behaviour rests on; see `build.rs`.
#[cfg(all(windows, target_env = "msvc"))]
#[test]
fn the_program_carries_its_console_manifest() {
    let bytes = std::fs::read(PROGRAM).unwrap();
    let found = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    assert!(found(b"consoleAllocationPolicy") && found(b"detached"));
}
