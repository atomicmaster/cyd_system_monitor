// SPDX-License-Identifier: GPL-3.0-only

//! `cyd-host hooks status|install|remove [agent...]`: check, install and
//! remove each agent's activity hooks (`cyd-host agent-event <agent> busy|idle`)
//! so a still mascot can be told apart from "hooks missing".
//!
//! The adapter table and the per-format edits are pure and fixture-tested
//! (`adapters`); file access is thin (`files`); Codex's hook trust goes through
//! its app server (`codex`). Only each agent's one listed config file is read
//! or written, always under the `home` passed in, and never a session, log or
//! credential. See `docs/tickets/TB19.md` and `docs/agent-integrations.md`.

mod adapters;
mod codex;
mod files;
mod json;

use std::env::consts::EXE_SUFFIX;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use adapters::{
    adapter_for, classify, install, remove, Adapter, Format, HookState, Scope, ADAPTERS,
};
use codex::{AppServer, CodexRpc};
use hostcore::hooks::{HookReport, HooksProbe};
use metrics::agents::{Agent, HookActivity};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Status,
    Install,
    Remove,
}

#[derive(Debug)]
struct Args {
    action: Action,
    adapters: Vec<&'static Adapter>,
    binary: Option<String>,
    dry_run: bool,
    trust: bool,
    check: bool,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let action = match args.first().map(String::as_str) {
        Some("status") => Action::Status,
        Some("install") => Action::Install,
        Some("remove") => Action::Remove,
        _ => return Err("hooks needs one of status, install, remove".to_string()),
    };
    let mut parsed = Args {
        action,
        adapters: Vec::new(),
        binary: None,
        dry_run: false,
        trust: false,
        check: false,
    };
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--cyd-host" => {
                parsed.binary = Some(rest.next().ok_or("--cyd-host needs a path")?.clone())
            }
            "--dry-run" if action != Action::Status => parsed.dry_run = true,
            "--trust" if action != Action::Remove => parsed.trust = true,
            "--check" if action == Action::Status => parsed.check = true,
            flag if flag.starts_with('-') => {
                return Err(format!("unknown option '{flag}' for hooks {}", args[0]))
            }
            slug => {
                let adapter = adapter_for(slug).ok_or_else(|| {
                    let known: Vec<&str> = ADAPTERS.iter().map(Adapter::slug).collect();
                    format!("unknown agent '{slug}' (one of {})", known.join(", "))
                })?;
                if !parsed.adapters.iter().any(|a| a.slug() == slug) {
                    parsed.adapters.push(adapter);
                }
            }
        }
    }
    if parsed.adapters.is_empty() {
        parsed.adapters = ADAPTERS.iter().collect();
    }
    Ok(parsed)
}

/// One printed result, and whether it counts as fine for the exit status.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    slug: &'static str,
    lines: Vec<String>,
    fine: bool,
}

pub struct Context<'a> {
    pub home: &'a Path,
    /// Absolute path of the `cyd-host` the hooks run.
    pub binary: &'a str,
    pub unix_seconds: u64,
    pub codex: &'a dyn CodexRpc,
}

impl Context<'_> {
    /// Where the agent's hooks go, its own configuration first. Empty when the
    /// agent is not installed.
    fn places(&self, adapter: &Adapter) -> Vec<Place> {
        let mut dirs = vec![self.home.join(adapter.config_dir)];
        if adapter.agent == Agent::Gemini {
            dirs.extend(t3_gemini_dirs(self.home));
        }
        dirs.retain(|dir| dir.is_dir());
        let below = adapter.file[adapter.config_dir.len()..].trim_start_matches('/');
        dirs.into_iter()
            .map(|dir| Place {
                // By component, so Windows shows one kind of separator.
                file: dir.join(below).components().collect(),
                dir,
            })
            .collect()
    }
}

/// One configuration directory of an agent, and the hook file in it.
struct Place {
    dir: PathBuf,
    file: PathBuf,
}

/// T3 Code runs `agy --gemini-dir <dir>` with a directory of its own per
/// provider, so the hooks in `~/.gemini` never run there. One that has no
/// `config` has not been used yet.
fn t3_gemini_dirs(home: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(home.join(".t3/userdata/providers/antigravity")) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|dir| dir.join("config").is_dir())
        .collect();
    dirs.sort();
    dirs
}

fn describe(state: &HookState) -> String {
    match state {
        HookState::Installed => "installed".to_string(),
        HookState::Partial(note) => format!("partial ({note})"),
        HookState::Outdated(note) => format!("outdated ({note})"),
        HookState::NotInstalled => "not installed".to_string(),
        HookState::AgentNotInstalled => "agent not installed".to_string(),
        HookState::Unreadable(why) => format!("config unreadable ({why})"),
    }
}

fn binary_exists(path: &str) -> bool {
    Path::new(path).is_file()
}

/// A config's text as the adapters edit it, and how to write it back. Only
/// Windows editors leave byte order marks and CRLF behind; on macOS the text is
/// taken and written as it always was. A file that is all ours is written our
/// way.
fn read_form(adapter: &Adapter, text: Option<&str>) -> (files::TextForm, Option<String>) {
    let mut form = match text {
        Some(text) if cfg!(windows) => files::TextForm::of(text),
        _ => files::TextForm::default(),
    };
    let body = text.map(|text| form.body(text));
    let all_ours = matches!(
        adapter.format,
        Format::Plugin
            | Format::Json {
                scope: Scope::WholeFile,
                ..
            }
    );
    if all_ours {
        form = files::TextForm::default();
    }
    form.bom &= takes_mark(adapter);
    (form, body)
}

/// Whether the agent is left a byte order mark it already had. Codex reads no
/// config that starts with one, and `agy` only since 1.5.8.
fn takes_mark(adapter: &Adapter) -> bool {
    adapter.agent == Agent::Claude
}

/// Whether the file starts with a mark its agent may stop at.
fn is_marked(adapter: &Adapter, text: Option<&str>) -> bool {
    cfg!(windows) && !takes_mark(adapter) && text.is_some_and(|t| files::TextForm::of(t).bom)
}

/// The state of one agent's hooks on disk: the same in every place, or what is
/// wrong in the first place that differs from installed.
fn read_state(ctx: &Context, adapter: &Adapter) -> HookState {
    let places = ctx.places(adapter);
    let states: Vec<HookState> = places
        .iter()
        .map(|place| state_at(ctx, adapter, place))
        .collect();
    let Some(wrong) = states.iter().position(|s| *s != HookState::Installed) else {
        return match states.is_empty() {
            true => HookState::AgentNotInstalled,
            false => HookState::Installed,
        };
    };
    let some_present = states.iter().any(|s| *s != HookState::NotInstalled);
    match &states[wrong] {
        HookState::NotInstalled if some_present => {
            HookState::Partial(format!("missing in {}", places[wrong].file.display()))
        }
        state => state.clone(),
    }
}

fn state_at(ctx: &Context, adapter: &Adapter, place: &Place) -> HookState {
    match files::read_config(&place.file) {
        Ok(text) => {
            let (_, body) = read_form(adapter, text.as_deref());
            match classify(adapter, body.as_deref(), ctx.binary, &binary_exists) {
                HookState::Installed if is_marked(adapter, text.as_deref()) => HookState::Outdated(
                    "the file starts with a byte order mark, which the agent may not read".into(),
                ),
                state => state,
            }
        }
        Err(why) => HookState::Unreadable(why),
    }
}

impl HookState {
    /// The name used in the daemon's `status` JSON.
    fn wire(&self) -> &'static str {
        match self {
            HookState::Installed => "installed",
            HookState::Partial(_) => "partial",
            HookState::Outdated(_) => "outdated",
            HookState::NotInstalled => "not_installed",
            HookState::AgentNotInstalled => "agent_not_installed",
            HookState::Unreadable(_) => "config_unreadable",
        }
    }

    fn reason(&self) -> Option<&str> {
        match self {
            HookState::Partial(why) | HookState::Outdated(why) | HookState::Unreadable(why) => {
                Some(why)
            }
            _ => None,
        }
    }
}

/// Codex's trust lives with its app server, which a periodic check must not
/// start: report it as not checked.
struct Unchecked;

impl CodexRpc for Unchecked {
    fn list(&self, _: &Path) -> Result<Vec<codex::CodexHook>, String> {
        Err("not checked".to_string())
    }

    fn grant(&self, _: &Path, _: &[(String, String)]) -> Result<(), String> {
        Err("not checked".to_string())
    }
}

/// Every agent's hook state for the daemon's `status`: file reads only, under
/// `home`, against the `cyd-host` at `binary`. Codex trust is `unchecked`.
pub fn summary(home: &Path, binary: &str) -> Vec<HookReport> {
    let ctx = Context {
        home,
        binary,
        unix_seconds: 0,
        codex: &Unchecked,
    };
    ADAPTERS
        .iter()
        .map(|adapter| {
            let state = read_state(&ctx, adapter);
            HookReport {
                agent: adapter.slug().to_string(),
                state: state.wire().to_string(),
                detail: state.reason().map(str::to_string),
                trust: (adapter.agent == Agent::Codex).then(|| "unchecked".to_string()),
            }
        })
        .collect()
}

/// The daemon's periodic check of the hooks of the user running it.
pub struct FileProbe {
    home: PathBuf,
    binary: String,
}

impl FileProbe {
    pub fn new(home: PathBuf, binary: String) -> FileProbe {
        FileProbe { home, binary }
    }

    /// `$HOME` and the `cyd-host` beside the running executable, or `None`
    /// when either cannot be found (the daemon then reports no hooks).
    pub fn beside_current_exe() -> Option<FileProbe> {
        let home = home_dir().ok()?;
        let exe = std::env::current_exe()
            .and_then(std::fs::canonicalize)
            .ok()
            .map(plain_path)?;
        Some(FileProbe::new(home, sibling_binary(&exe)?))
    }
}

/// The `cyd-host` beside `exe`, by its canonical path: `hooks install` writes
/// its own canonical path, so a sibling that is a link (a package manager's
/// `bin` directory) must be resolved the same way or its hooks would read as
/// outdated. One that is not there yet keeps its path (and reads as missing).
fn sibling_binary(exe: &Path) -> Option<String> {
    let sibling = exe.with_file_name(format!("cyd-host{EXE_SUFFIX}"));
    let sibling = std::fs::canonicalize(&sibling).map_or(sibling, plain_path);
    binary_path(Some(sibling.to_str()?)).ok()
}

impl HooksProbe for FileProbe {
    fn check(&self) -> Vec<HookReport> {
        summary(&self.home, &self.binary)
    }
}

fn trust_line(ctx: &Context, adapter: &Adapter) -> Option<String> {
    (adapter.agent == Agent::Codex).then(|| match ctx.codex.list(ctx.home) {
        Ok(hooks) => format!("trust: {}", codex::describe(&hooks)),
        Err(why) => format!("trust unknown ({why})"),
    })
}

fn status_one(ctx: &Context, adapter: &'static Adapter, trust: bool) -> Outcome {
    let state = read_state(ctx, adapter);
    let mut lines = vec![describe(&state)];
    let hooks_present = !matches!(
        state,
        HookState::NotInstalled | HookState::AgentNotInstalled
    );
    if trust && hooks_present {
        lines.extend(trust_line(ctx, adapter));
    }
    Outcome {
        slug: adapter.slug(),
        lines,
        fine: state.is_fine(),
    }
}

/// Trusts our own Codex hooks, after an install.
fn grant_trust(ctx: &Context) -> String {
    let hooks = match ctx.codex.list(ctx.home) {
        Ok(hooks) => hooks,
        Err(why) => return format!("trust unknown ({why})"),
    };
    let installed: Vec<String> = [HookActivity::Busy, HookActivity::Idle]
        .into_iter()
        .filter_map(|activity| {
            let codex = adapter_for(Agent::Codex.slug())?;
            adapters::invocation(codex, ctx.binary, activity).ok()
        })
        .map(|invocation| invocation.command)
        .collect();
    let grants = codex::needs_grant(&hooks, &installed);
    if grants.is_empty() {
        return format!("trust: {}", codex::describe(&hooks));
    }
    match ctx.codex.grant(ctx.home, &grants) {
        Ok(()) => format!("trusted {} Codex hooks", grants.len()),
        Err(why) => format!("trust unknown ({why})"),
    }
}

fn install_one(ctx: &Context, adapter: &'static Adapter, dry_run: bool, trust: bool) -> Outcome {
    let slug = adapter.slug();
    let places = ctx.places(adapter);
    if places.is_empty() {
        return Outcome {
            slug,
            lines: vec!["agent not installed; skipped".to_string()],
            fine: true,
        };
    }
    let mut all = Outcome {
        slug,
        lines: Vec::new(),
        fine: true,
    };
    for place in &places {
        let one = install_at(ctx, adapter, place, dry_run);
        all.lines.extend(one.lines);
        all.fine &= one.fine;
    }
    if trust && all.fine && adapter.agent == Agent::Codex {
        all.lines.push(if dry_run {
            "would trust the hooks in Codex".to_string()
        } else {
            grant_trust(ctx)
        });
    }
    all
}

fn install_at(ctx: &Context, adapter: &'static Adapter, place: &Place, dry_run: bool) -> Outcome {
    let slug = adapter.slug();
    let done = |lines: Vec<String>, fine: bool| Outcome { slug, lines, fine };
    let file = &place.file;
    let existing = match files::read_config(file) {
        Ok(text) => text,
        Err(why) => {
            return done(
                vec![format!("config unreadable ({why}); left alone")],
                false,
            )
        }
    };
    // A path no command can be written for is not the config's fault.
    if let Err(why) = adapters::invocation(adapter, ctx.binary, HookActivity::Busy) {
        return done(vec![format!("failed: {why}")], false);
    }
    let (form, body) = read_form(adapter, existing.as_deref());
    let edit = match install(adapter, body.as_deref(), ctx.binary) {
        // Ours are in it, but the agent cannot read them.
        Ok(adapters::Edit::Unchanged) if is_marked(adapter, existing.as_deref()) => {
            form.apply(adapters::Edit::Write(body.clone().unwrap_or_default()))
        }
        Ok(edit) => form.apply(edit),
        Err(why) => {
            return done(
                vec![format!("config unreadable ({why}); left alone")],
                false,
            )
        }
    };
    let mut lines = Vec::new();
    if edit == adapters::Edit::Unchanged {
        lines.push("already installed; nothing changed".to_string());
    } else if dry_run {
        let before = classify(adapter, body.as_deref(), ctx.binary, &binary_exists);
        lines.push(format!(
            "would write {} (now: {})",
            file.display(),
            describe(&before)
        ));
    } else {
        let stamp = files::timestamp(ctx.unix_seconds);
        match files::apply(file, &edit, &place.dir, &stamp, existing.as_deref()) {
            Ok(applied) => {
                lines.push(format!("installed in {}", file.display()));
                lines.extend(applied.backup.map(|b| format!("backup: {}", b.display())));
            }
            Err(why) => return done(vec![format!("failed: {why}")], false),
        }
    }
    done(lines, true)
}

fn remove_one(ctx: &Context, adapter: &'static Adapter, dry_run: bool) -> Outcome {
    let places = ctx.places(adapter);
    let mut all = Outcome {
        slug: adapter.slug(),
        lines: Vec::new(),
        fine: true,
    };
    if places.is_empty() {
        all.lines
            .push("agent not installed; nothing to remove".to_string());
    }
    for place in &places {
        let one = remove_at(ctx, adapter, place, dry_run);
        all.lines.extend(one.lines);
        all.fine &= one.fine;
    }
    all
}

fn remove_at(ctx: &Context, adapter: &'static Adapter, place: &Place, dry_run: bool) -> Outcome {
    let slug = adapter.slug();
    let done = |line: String, fine: bool| Outcome {
        slug,
        lines: vec![line],
        fine,
    };
    let file = &place.file;
    let existing = match files::read_config(file) {
        Ok(text) => text,
        Err(why) => return done(format!("config unreadable ({why}); left alone"), false),
    };
    let (form, body) = read_form(adapter, existing.as_deref());
    let edit = match remove(adapter, body.as_deref()) {
        Ok(edit) => form.apply(edit),
        Err(why) => return done(format!("config unreadable ({why}); left alone"), false),
    };
    if edit == adapters::Edit::Unchanged {
        return done("no hooks of ours; nothing changed".to_string(), true);
    }
    if dry_run {
        return done(
            format!("would remove our hooks from {}", file.display()),
            true,
        );
    }
    let stamp = files::timestamp(ctx.unix_seconds);
    match files::apply(file, &edit, &place.dir, &stamp, existing.as_deref()) {
        Ok(applied) => {
            let backup = applied
                .backup
                .map(|b| format!(" (backup: {})", b.display()));
            done(
                format!(
                    "removed our hooks from {}{}",
                    file.display(),
                    backup.unwrap_or_default()
                ),
                true,
            )
        }
        Err(why) => done(format!("failed: {why}"), false),
    }
}

fn execute(args: &Args, ctx: &Context) -> Vec<Outcome> {
    args.adapters
        .iter()
        .map(|&adapter| match args.action {
            Action::Status => status_one(ctx, adapter, args.trust),
            Action::Install => install_one(ctx, adapter, args.dry_run, args.trust),
            Action::Remove => remove_one(ctx, adapter, args.dry_run),
        })
        .collect()
}

/// Windows gives a canonical path in its `\\?\C:\` form, which `cmd.exe` cannot
/// run.
fn plain_path(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(plain) if cfg!(windows) && adapters::is_windows_path(plain) => PathBuf::from(plain),
        _ => path,
    }
}

/// `--cyd-host`, or why it cannot be a hook's program. On Windows that takes a
/// drive: `C:x` and `\x` depend on where a hook happens to run, and a network
/// share can stall one.
fn requested_path(path: &str) -> Result<PathBuf, String> {
    let (path, absolute) = if cfg!(windows) {
        let path = path.replace('/', "\\");
        let absolute = adapters::is_windows_path(&path);
        (path, absolute)
    } else {
        (path.to_string(), Path::new(path).is_absolute())
    };
    match absolute {
        true => Ok(PathBuf::from(path)),
        false => Err("--cyd-host must be an absolute path".to_string()),
    }
}

/// This executable's own canonical path, or `--cyd-host`.
fn binary_path(requested: Option<&str>) -> Result<String, String> {
    let path = match requested {
        Some(path) => requested_path(path)?,
        None => {
            let own = std::env::current_exe()
                .and_then(std::fs::canonicalize)
                .map(plain_path)
                .map_err(|e| format!("cannot find this program's path: {e}"))?;
            if cfg!(windows) && !own.to_str().is_some_and(adapters::is_windows_path) {
                return Err("cyd-host must run from a local drive, not a network share".into());
            }
            own
        }
    };
    let text = path.to_str().ok_or("the cyd-host path is not UTF-8")?;
    if text.chars().any(char::is_control) {
        return Err("the cyd-host path has a control character".to_string());
    }
    Ok(text.to_string())
}

fn home_dir() -> Result<PathBuf, String> {
    platform::paths::home().map_err(|e| e.to_string())
}

/// `cyd-host hooks ...`; `args` starts at `hooks`.
pub fn command(args: &[String]) -> ExitCode {
    let parsed = match parse_args(&args[1..]) {
        Ok(parsed) => parsed,
        Err(why) => {
            eprintln!("error: {why}");
            return ExitCode::FAILURE;
        }
    };
    let (home, binary) = match (home_dir(), binary_path(parsed.binary.as_deref())) {
        (Ok(home), Ok(binary)) => (home, binary),
        (Err(why), _) | (_, Err(why)) => {
            eprintln!("error: {why}");
            return ExitCode::FAILURE;
        }
    };
    let unix_seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let server = AppServer::default();
    let ctx = Context {
        home: &home,
        binary: &binary,
        unix_seconds,
        codex: &server,
    };
    if parsed.action == Action::Install && !binary_exists(&binary) {
        eprintln!("warning: {binary} does not exist; the hooks will do nothing until it does");
    }
    let outcomes = execute(&parsed, &ctx);
    for outcome in &outcomes {
        let mut lines = outcome.lines.iter();
        if let Some(first) = lines.next() {
            println!("{:<10}{first}", format!("{}:", outcome.slug));
        }
        for line in lines {
            println!("{:<10}{line}", "");
        }
    }
    let all_fine = outcomes.iter().all(|o| o.fine);
    if parsed.action == Action::Status && !all_fine {
        println!("run `cyd-host hooks install` to install or re-point them");
    }
    if all_fine || (parsed.action == Action::Status && !parsed.check) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod windows_tests;
