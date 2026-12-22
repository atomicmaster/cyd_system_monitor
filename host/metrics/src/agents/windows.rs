// SPDX-License-Identifier: GPL-3.0-only

//! The Windows allowlist: which resolved executable paths are a supported
//! agent. Pure, like the macOS table next to it, so its tests run on either
//! system; the Windows collector supplies the [`WindowsRoots`] from Known
//! Folders and resolves the paths.
//!
//! Windows file names ignore case, so every segment matches ASCII
//! case-insensitively. Other rules are those of the macOS table: whole
//! segments, a strict version segment and no other wildcard, never a bare name.
//! `node.exe` and the npm `.cmd`/`.ps1` shims are deliberately not rows.
//!
//! "Verified" rows were found as files on a Windows 11 x86_64 development PC
//! (Claude and Codex also as running processes); the rest are the same installers'
//! layouts for other processors.

use super::{is_semver, lit, Agent, Allowlist, Seg, MAX_PATH_BYTES};

/// The current user's folders the rows are rooted in, as resolved absolute
/// paths without the `\\?\` prefix. An empty or malformed one disables its rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowsRoots {
    pub profile: String,
    pub local_app_data: String,
    pub roaming_app_data: String,
}

#[derive(Debug, Clone, Copy)]
enum Root {
    Profile,
    LocalAppData,
    RoamingAppData,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    agent: Agent,
    root: Root,
    path: &'static [Seg],
}

const fn row(agent: Agent, root: Root, path: &'static [Seg]) -> Entry {
    Entry { agent, root, path }
}

const X64_RELEASE: Seg = Seg::Versioned("", "-x86_64-pc-windows-msvc");
const ARM_RELEASE: Seg = Seg::Versioned("", "-aarch64-pc-windows-msvc");

const ALLOWLIST: &[Entry] = &[
    // Claude: the native installer (verified).
    row(
        Agent::Claude,
        Root::Profile,
        &[lit(".local"), lit("bin"), lit("claude.exe")],
    ),
    // Claude: the binary inside the VS Code extension (verified on disk).
    row(
        Agent::Claude,
        Root::Profile,
        &[
            lit(".vscode"),
            lit("extensions"),
            Seg::Versioned("anthropic.claude-code-", "-win32-x64"),
            lit("resources"),
            lit("native-binary"),
            lit("claude.exe"),
        ],
    ),
    // Codex: the standalone installer. `Programs\OpenAI\Codex\bin` is a junction
    // into the release directory, so both spellings are listed (verified).
    row(
        Agent::Codex,
        Root::LocalAppData,
        &[
            lit("Programs"),
            lit("OpenAI"),
            lit("Codex"),
            lit("bin"),
            lit("codex.exe"),
        ],
    ),
    row(
        Agent::Codex,
        Root::Profile,
        &[
            lit(".codex"),
            lit("packages"),
            lit("standalone"),
            lit("releases"),
            X64_RELEASE,
            lit("bin"),
            lit("codex.exe"),
        ],
    ),
    // Unverified (no ARM PC).
    row(
        Agent::Codex,
        Root::Profile,
        &[
            lit(".codex"),
            lit("packages"),
            lit("standalone"),
            lit("releases"),
            ARM_RELEASE,
            lit("bin"),
            lit("codex.exe"),
        ],
    ),
    // Codex: the same binary run as the app server daemon (verified on disk).
    row(
        Agent::Codex,
        Root::Profile,
        &[
            lit(".codex"),
            lit("packages"),
            lit("app-server-daemon"),
            lit("releases"),
            X64_RELEASE,
            lit("bin"),
            lit("codex.exe"),
        ],
    ),
    row(
        Agent::Codex,
        Root::Profile,
        &[
            lit(".codex"),
            lit("packages"),
            lit("app-server-daemon"),
            lit("releases"),
            ARM_RELEASE,
            lit("bin"),
            lit("codex.exe"),
        ],
    ),
    // Codex: the native binary the npm package's node launcher runs (verified
    // on disk).
    row(
        Agent::Codex,
        Root::RoamingAppData,
        &[
            lit("npm"),
            lit("node_modules"),
            lit("@openai"),
            lit("codex"),
            lit("node_modules"),
            lit("@openai"),
            lit("codex-win32-x64"),
            lit("vendor"),
            lit("x86_64-pc-windows-msvc"),
            lit("bin"),
            lit("codex.exe"),
        ],
    ),
    // Codex: the binary inside the VS Code extension (verified on disk).
    row(
        Agent::Codex,
        Root::Profile,
        &[
            lit(".vscode"),
            lit("extensions"),
            Seg::Versioned("openai.chatgpt-", "-win32-x64"),
            lit("bin"),
            lit("windows-x86_64"),
            lit("codex.exe"),
        ],
    ),
    // Grok Build: the install path, a plain copy of the download (verified).
    row(
        Agent::Grok,
        Root::Profile,
        &[lit(".grok"), lit("bin"), lit("grok.exe")],
    ),
    // Grok Build: the versioned download, which has no `.exe` here (verified on
    // disk); with `.exe` unverified.
    row(
        Agent::Grok,
        Root::Profile,
        &[
            lit(".grok"),
            lit("downloads"),
            Seg::Versioned("grok-", "-windows-x86_64"),
        ],
    ),
    row(
        Agent::Grok,
        Root::Profile,
        &[
            lit(".grok"),
            lit("downloads"),
            Seg::Versioned("grok-", "-windows-x86_64.exe"),
        ],
    ),
    // Gemini (`agy`), at its exact install path only (verified on disk).
    row(
        Agent::Gemini,
        Root::LocalAppData,
        &[lit("agy"), lit("bin"), lit("agy.exe")],
    ),
    // OpenCode: the npm packages' native binary and the platform package copies
    // nested inside them (all verified on disk).
    row(
        Agent::OpenCode,
        Root::RoamingAppData,
        &[
            lit("npm"),
            lit("node_modules"),
            lit("@opencode"),
            lit("cli"),
            lit("bin"),
            lit("opencode.exe"),
        ],
    ),
    row(
        Agent::OpenCode,
        Root::RoamingAppData,
        &[
            lit("npm"),
            lit("node_modules"),
            lit("@opencode"),
            lit("cli"),
            lit("node_modules"),
            lit("@opencode"),
            lit("cli-windows-x64"),
            lit("bin"),
            lit("opencode.exe"),
        ],
    ),
    row(
        Agent::OpenCode,
        Root::RoamingAppData,
        &[
            lit("npm"),
            lit("node_modules"),
            lit("@opencode"),
            lit("cli"),
            lit("node_modules"),
            lit("@opencode"),
            lit("cli-windows-x64-baseline"),
            lit("bin"),
            lit("opencode.exe"),
        ],
    ),
    row(
        Agent::OpenCode,
        Root::RoamingAppData,
        &[
            lit("npm"),
            lit("node_modules"),
            lit("opencode-ai"),
            lit("bin"),
            lit("opencode.exe"),
        ],
    ),
    row(
        Agent::OpenCode,
        Root::RoamingAppData,
        &[
            lit("npm"),
            lit("node_modules"),
            lit("opencode-ai"),
            lit("node_modules"),
            lit("opencode-windows-x64"),
            lit("bin"),
            lit("opencode.exe"),
        ],
    ),
    row(
        Agent::OpenCode,
        Root::RoamingAppData,
        &[
            lit("npm"),
            lit("node_modules"),
            lit("opencode-ai"),
            lit("node_modules"),
            lit("opencode-windows-x64-baseline"),
            lit("bin"),
            lit("opencode.exe"),
        ],
    ),
];

/// A drive-letter path (`C:\...`) of at most [`MAX_PATH_BYTES`], NUL-free, with
/// no empty, `.` or `..` segment, `/` or trailing separator. A UNC or device
/// path is never matched.
pub fn is_resolved_windows_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() < 4 || bytes.len() > MAX_PATH_BYTES || bytes.contains(&0) {
        return false;
    }
    bytes[0].is_ascii_alphabetic()
        && &bytes[1..3] == br":\"
        && path[3..]
            .split('\\')
            .all(|seg| !seg.is_empty() && seg != "." && seg != ".." && !seg.contains('/'))
}

fn segment_matches(seg: &Seg, actual: &str) -> bool {
    match seg {
        Seg::Lit(text) => actual.eq_ignore_ascii_case(text),
        Seg::Versioned(prefix, suffix) => {
            let Some(end) = actual.len().checked_sub(suffix.len()) else {
                return false;
            };
            matches!(actual.get(..prefix.len()), Some(p) if p.eq_ignore_ascii_case(prefix))
                && matches!(actual.get(end..), Some(s) if s.eq_ignore_ascii_case(suffix))
                && actual.get(prefix.len()..end).is_some_and(is_semver)
        }
    }
}

/// Whether some row's file name is `name`. A collector uses this to skip
/// processes cheaply; it is never identity, which is the whole path.
pub fn is_agent_file_name(name: &str) -> bool {
    ALLOWLIST.iter().any(|entry| {
        entry
            .path
            .last()
            .is_some_and(|seg| segment_matches(seg, name))
    })
}

impl Allowlist for WindowsRoots {
    fn identify(&self, path: &str) -> Option<Agent> {
        if !is_resolved_windows_path(path) {
            return None;
        }
        let segments: Vec<&str> = path.split('\\').collect();
        ALLOWLIST
            .iter()
            .find(|entry| {
                let root = match entry.root {
                    Root::Profile => &self.profile,
                    Root::LocalAppData => &self.local_app_data,
                    Root::RoamingAppData => &self.roaming_app_data,
                };
                if !is_resolved_windows_path(root) {
                    return false;
                }
                let root: Vec<&str> = root.split('\\').collect();
                segments.len() == root.len() + entry.path.len()
                    && root
                        .iter()
                        .zip(&segments)
                        .all(|(want, got)| want.eq_ignore_ascii_case(got))
                    && entry
                        .path
                        .iter()
                        .zip(&segments[root.len()..])
                        .all(|(seg, got)| segment_matches(seg, got))
            })
            .map(|entry| entry.agent)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{classify, AgentState, ProcessRecord, AGENTS};
    use super::*;

    const PROFILE: &str = r"C:\Users\tester";
    const LOCAL: &str = r"C:\Users\tester\AppData\Local";
    const ROAMING: &str = r"C:\Users\tester\AppData\Roaming";

    fn roots() -> WindowsRoots {
        WindowsRoots {
            profile: PROFILE.into(),
            local_app_data: LOCAL.into(),
            roaming_app_data: ROAMING.into(),
        }
    }

    fn check(expected: Option<Agent>, root: &str, rest: &[&str]) {
        for rest in rest {
            let path = format!(r"{root}\{rest}");
            assert_eq!(roots().identify(&path), expected, "{path}");
        }
    }

    #[test]
    fn the_install_paths_of_each_agent_match() {
        check(Some(Agent::Claude), PROFILE, &[r".local\bin\claude.exe"]);
        check(
            Some(Agent::Codex),
            PROFILE,
            &[
                r".codex\packages\standalone\releases\0.179.0-x86_64-pc-windows-msvc\bin\codex.exe",
                r".codex\packages\standalone\releases\0.180.0-alpha.1-aarch64-pc-windows-msvc\bin\codex.exe",
                r".codex\packages\app-server-daemon\releases\0.179.0-x86_64-pc-windows-msvc\bin\codex.exe",
                r".codex\packages\app-server-daemon\releases\0.179.0-aarch64-pc-windows-msvc\bin\codex.exe",
            ],
        );
        check(
            Some(Agent::Codex),
            LOCAL,
            &[r"Programs\OpenAI\Codex\bin\codex.exe"],
        );
        check(
            Some(Agent::Codex),
            ROAMING,
            &[
                r"npm\node_modules\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe",
            ],
        );
        check(
            Some(Agent::Grok),
            PROFILE,
            &[
                r".grok\bin\grok.exe",
                r".grok\downloads\grok-1.0.106-windows-x86_64",
                r".grok\downloads\grok-1.0.106-windows-x86_64.exe",
            ],
        );
        check(Some(Agent::Gemini), LOCAL, &[r"agy\bin\agy.exe"]);
        check(
            Some(Agent::OpenCode),
            ROAMING,
            &[
                r"npm\node_modules\@opencode\cli\bin\opencode.exe",
                r"npm\node_modules\@opencode\cli\node_modules\@opencode\cli-windows-x64\bin\opencode.exe",
                r"npm\node_modules\@opencode\cli\node_modules\@opencode\cli-windows-x64-baseline\bin\opencode.exe",
                r"npm\node_modules\opencode-ai\bin\opencode.exe",
                r"npm\node_modules\opencode-ai\node_modules\opencode-windows-x64\bin\opencode.exe",
                r"npm\node_modules\opencode-ai\node_modules\opencode-windows-x64-baseline\bin\opencode.exe",
            ],
        );
    }

    #[test]
    fn only_the_exact_vs_code_extension_layout_matches() {
        check(
            Some(Agent::Claude),
            PROFILE,
            &[
                r".vscode\extensions\anthropic.claude-code-2.1.330-win32-x64\resources\native-binary\claude.exe",
            ],
        );
        check(
            Some(Agent::Codex),
            PROFILE,
            &[
                r".vscode\extensions\openai.chatgpt-26.1117.41037-win32-x64\bin\windows-x86_64\codex.exe",
            ],
        );
        check(
            None,
            PROFILE,
            &[
                r".vscode\extensions\anthropic.claude-code-2.1.330\resources\native-binary\claude.exe",
                r".vscode\extensions\someone.claude-code-2.1.330-win32-x64\resources\native-binary\claude.exe",
                r".vscode\extensions\anthropic.claude-code-2.1.330-win32-x64\claude.exe",
                r".vscode\extensions\openai.chatgpt-latest-win32-x64\bin\windows-x86_64\codex.exe",
                r".vscode\extensions\openai.chatgpt-26.1117.41037-win32-x64\bin\codex.exe",
            ],
        );
    }

    #[test]
    fn case_is_ignored_in_roots_names_and_version_suffixes() {
        assert_eq!(
            roots().identify(r"c:\USERS\Tester\.LOCAL\Bin\Claude.EXE"),
            Some(Agent::Claude)
        );
        assert_eq!(
            roots().identify(r"C:\Users\tester\.grok\downloads\GROK-1.0.106-Windows-X86_64.Exe"),
            Some(Agent::Grok)
        );
    }

    #[test]
    fn look_alikes_shims_and_other_places_never_match() {
        check(
            None,
            PROFILE,
            &[
                r"bin\claude.exe",
                r".local\bin\claude.exe.old",
                r".local\bin\claude.exe\child",
                r".local\bin\claude.cmd",
                r".local\bin\codex.exe",
                r".grok\bin\agent.exe",
                r".grok\bin\grok.exe.old",
                r".grok\downloads\grok-windows-x86_64.exe",
                r".grok\downloads\grok-latest-windows-x86_64",
                r".grok\downloads\grok-1.0-windows-x86_64",
                r".grok\downloads\grok-1.0.106-macos-aarch64",
                r".codex\packages\standalone\current\bin\codex.exe",
                r".codex\packages\standalone\releases\latest-x86_64-pc-windows-msvc\bin\codex.exe",
                r".codex\packages\standalone\releases\0.179.0\bin\codex.exe",
                r".codex\packages\standalone\releases\0.179.0-x86_64-pc-windows-msvc\bin\codex-exec-server.exe",
                r".codex\packages\other\releases\0.179.0-x86_64-pc-windows-msvc\bin\codex.exe",
            ],
        );
        check(
            None,
            ROAMING,
            &[
                r"npm\codex.cmd",
                r"npm\opencode.ps1",
                r"npm\node.exe",
                r"npm\node_modules\opencode-ai\bin\opencode.cmd",
                r"npm\node_modules\evil\bin\opencode.exe",
                // Right tail under the wrong root.
                r"agy\bin\agy.exe",
            ],
        );
        for path in [
            "claude.exe",
            r"C:\Program Files\nodejs\node.exe",
            r"C:\Users\other\.local\bin\claude.exe",
            r"C:\Users\testerx\.local\bin\claude.exe",
            r"D:\Users\tester\.local\bin\claude.exe",
            // Not normalised, not a drive path, or too long.
            r"\\?\C:\Users\tester\.local\bin\claude.exe",
            r"\\server\share\.local\bin\claude.exe",
            r"C:\Users\tester\.local\bin\..\bin\claude.exe",
            r"C:\Users\tester\\.local\bin\claude.exe",
            r"C:\Users\tester\.local/bin\claude.exe",
            "C:\\Users\\tester\\.local\\bin\\claude.exe\0",
        ] {
            assert_eq!(roots().identify(path), None, "{path:?}");
        }
        let long = format!(r"{PROFILE}\{}", "a".repeat(MAX_PATH_BYTES));
        assert!(!is_resolved_windows_path(&long));
    }

    #[test]
    fn a_missing_or_bad_root_disables_only_its_rows() {
        for bad in [
            "",
            r"C:\",
            "relative",
            r"\\server\home",
            r"C:\Users\tester\",
        ] {
            let roots = WindowsRoots {
                profile: bad.into(),
                ..roots()
            };
            assert_eq!(
                roots.identify(&format!(r"{PROFILE}\.local\bin\claude.exe")),
                None,
                "{bad:?}"
            );
            assert_eq!(
                roots.identify(&format!(r"{LOCAL}\agy\bin\agy.exe")),
                Some(Agent::Gemini)
            );
        }
        assert_eq!(
            WindowsRoots::default().identify(r"C:\Users\tester\.local\bin\claude.exe"),
            None
        );
    }

    #[test]
    fn another_users_record_does_not_count() {
        let record = ProcessRecord {
            uid: 1,
            pid: 4,
            path: format!(r"{PROFILE}\.local\bin\claude.exe"),
            age_ms: None,
        };
        let records = [record];
        assert_eq!(classify(&records, 0, &roots()), [AgentState::NotRunning; 5]);
        assert_eq!(
            classify(&records, 1, &roots())[Agent::Claude as usize],
            AgentState::RunningActivityUnknown
        );
    }

    #[test]
    fn file_names_cover_every_row_and_nothing_generic() {
        for name in [
            "claude.exe",
            "CODEX.EXE",
            "grok.exe",
            "grok-1.0.106-windows-x86_64",
            "grok-1.0.106-windows-x86_64.exe",
            "agy.exe",
            "opencode.exe",
        ] {
            assert!(is_agent_file_name(name), "{name}");
        }
        for name in ["node.exe", "cmd.exe", "claude", "grok-x.exe", ""] {
            assert!(!is_agent_file_name(name), "{name}");
        }
        for agent in AGENTS {
            assert!(ALLOWLIST.iter().any(|e| e.agent == agent));
        }
    }
}
