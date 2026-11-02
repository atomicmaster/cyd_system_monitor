// SPDX-License-Identifier: GPL-3.0-only

//! The `hooks` summary of the daemon's `status`: per agent, whether its
//! activity hook is installed. The checks themselves (reading each agent's one
//! hook config file) live in the CLI's `hooks` module and arrive here through
//! [`HooksProbe`]; this module caches the latest result, re-evaluates it on a
//! slow cadence and logs the moment an installed hook goes missing or stale.
//! It only reads: user config is never written from the daemon.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::control::JsonObject;
use crate::logging::Logger;

/// How often the daemon re-reads the hook configs.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(60);

/// A detail longer than this is cut, so a status reply stays small.
const MAX_DETAIL: usize = 160;

/// One agent's hook state, as reported in `status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookReport {
    pub agent: String,
    /// `installed`, `partial`, `outdated`, `not_installed`,
    /// `agent_not_installed` or `config_unreadable`.
    pub state: String,
    /// Why, for the states that have a reason.
    pub detail: Option<String>,
    /// Codex only: `unchecked` (trust is a `hooks status --trust` matter).
    pub trust: Option<String>,
}

pub trait HooksProbe: Send + Sync {
    /// Cheap file reads only; never writes, never starts a process.
    fn check(&self) -> Vec<HookReport>;
}

/// `"hooks"` object body: agent slug to `{state, detail, trust}`.
pub fn to_json(reports: &[HookReport]) -> JsonObject {
    reports.iter().fold(JsonObject::new(), |object, report| {
        let detail = report.detail.as_deref().map(truncate);
        object.object(
            &report.agent,
            JsonObject::new()
                .str("state", &report.state)
                .opt_str("detail", detail.as_deref())
                .opt_str("trust", report.trust.as_deref()),
        )
    })
}

fn truncate(text: &str) -> String {
    match text.char_indices().nth(MAX_DETAIL) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text.to_string(),
    }
}

/// The agents whose hook went from installed to something worse since `before`.
pub fn regressions<'a>(before: &[HookReport], after: &'a [HookReport]) -> Vec<&'a HookReport> {
    after
        .iter()
        .filter(|now| {
            !matches!(now.state.as_str(), "installed" | "agent_not_installed")
                && before
                    .iter()
                    .any(|b| b.agent == now.agent && b.state == "installed")
        })
        .collect()
}

/// The cached summary and the thread that refreshes it.
pub struct HooksWatch {
    latest: Arc<Mutex<Vec<HookReport>>>,
    thread: Option<JoinHandle<()>>,
}

impl HooksWatch {
    /// Checks once now, then every `interval` until `stop` is set. Without a
    /// probe the summary stays empty and no thread runs.
    pub fn start(
        probe: Option<Arc<dyn HooksProbe>>,
        interval: Duration,
        stop: Arc<AtomicBool>,
        logger: Arc<Logger>,
    ) -> HooksWatch {
        let latest = Arc::new(Mutex::new(Vec::new()));
        let Some(probe) = probe else {
            return HooksWatch {
                latest,
                thread: None,
            };
        };
        *lock(&latest) = probe.check();
        let cache = latest.clone();
        let thread = thread::Builder::new()
            .name("hooks".into())
            .spawn(move || {
                let tick = Duration::from_millis(100).min(interval);
                let mut waited = Duration::ZERO;
                while !stop.load(Ordering::Relaxed) {
                    thread::sleep(tick);
                    waited += tick;
                    if waited < interval {
                        continue;
                    }
                    waited = Duration::ZERO;
                    let now = probe.check();
                    let mut cached = lock(&cache);
                    for report in regressions(&cached, &now) {
                        logger.line(&format!(
                            "{} activity hook is now {}{}",
                            report.agent,
                            report.state,
                            report
                                .detail
                                .as_deref()
                                .map(|d| format!(" ({})", truncate(d)))
                                .unwrap_or_default()
                        ));
                    }
                    *cached = now;
                }
            })
            .ok();
        HooksWatch { latest, thread }
    }

    /// A watch holding fixed reports (tests of the status reply).
    pub fn fixed(reports: Vec<HookReport>) -> HooksWatch {
        HooksWatch {
            latest: Arc::new(Mutex::new(reports)),
            thread: None,
        }
    }

    pub fn reports(&self) -> Vec<HookReport> {
        lock(&self.latest).clone()
    }

    /// Joins the refresh thread; `stop` must be set first.
    pub fn join(&mut self) {
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn report(agent: &str, state: &str) -> HookReport {
        HookReport {
            agent: agent.into(),
            state: state.into(),
            detail: None,
            trust: None,
        }
    }

    #[test]
    fn json_is_additive_and_pinned() {
        let mut codex = report("codex", "outdated");
        codex.detail = Some("a \"b\"".into());
        codex.trust = Some("unchecked".into());
        assert_eq!(
            to_json(&[report("claude", "installed"), codex]).finish(),
            "{\"claude\":{\"state\":\"installed\",\"detail\":null,\"trust\":null},\
             \"codex\":{\"state\":\"outdated\",\"detail\":\"a \\\"b\\\"\",\"trust\":\"unchecked\"}}"
        );
        assert_eq!(to_json(&[]).finish(), "{}");
    }

    #[test]
    fn long_details_are_cut() {
        let mut r = report("claude", "outdated");
        r.detail = Some("x".repeat(500));
        let json = to_json(&[r]).finish();
        assert!(json.len() < 300, "{json}");
        assert!(json.contains("..."));
    }

    #[test]
    fn only_installed_to_worse_is_a_regression() {
        let before = [
            report("claude", "installed"),
            report("codex", "installed"),
            report("grok", "not_installed"),
            report("gemini", "installed"),
        ];
        let after = [
            report("claude", "outdated"),
            report("codex", "installed"),
            report("grok", "outdated"),
            report("gemini", "agent_not_installed"),
            report("opencode", "partial"),
        ];
        let names: Vec<&str> = regressions(&before, &after)
            .iter()
            .map(|r| r.agent.as_str())
            .collect();
        assert_eq!(names, ["claude"]);
    }

    struct Scripted(Mutex<Vec<Vec<HookReport>>>, AtomicUsize);
    impl HooksProbe for Scripted {
        fn check(&self) -> Vec<HookReport> {
            self.1.fetch_add(1, Ordering::Relaxed);
            let mut script = self.0.lock().unwrap();
            if script.len() > 1 {
                script.remove(0)
            } else {
                script[0].clone()
            }
        }
    }

    #[test]
    fn the_watch_checks_at_start_and_refreshes_and_stops() {
        let probe = Arc::new(Scripted(
            Mutex::new(vec![
                vec![report("claude", "installed")],
                vec![report("claude", "not_installed")],
            ]),
            AtomicUsize::new(0),
        ));
        let stop = Arc::new(AtomicBool::new(false));
        let mut watch = HooksWatch::start(
            Some(probe.clone()),
            Duration::from_millis(20),
            stop.clone(),
            Arc::new(Logger::Null),
        );
        assert_eq!(probe.1.load(Ordering::Relaxed), 1);
        assert_eq!(watch.reports()[0].state, "installed");
        let mut seen = false;
        for _ in 0..100 {
            if watch.reports()[0].state == "not_installed" {
                seen = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(seen, "the periodic check did not refresh the summary");
        stop.store(true, Ordering::Relaxed);
        watch.join();
    }

    #[test]
    fn no_probe_means_an_empty_summary() {
        let watch = HooksWatch::start(
            None,
            CHECK_INTERVAL,
            Arc::new(AtomicBool::new(false)),
            Arc::new(Logger::Null),
        );
        assert!(watch.reports().is_empty());
    }
}
