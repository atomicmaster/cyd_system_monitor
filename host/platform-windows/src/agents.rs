// SPDX-License-Identifier: GPL-3.0-only

//! Same-user process listing for Agent Activity.

use metrics::agents::{Agent, ProcessRecord};

/// Wall-clock limit for one scan.
pub const SCAN_BUDGET_MS: u64 = 100;

/// Windows users have no uid: a scan reports only this user's processes, all
/// with this one.
pub fn current_uid() -> u32 {
    0
}

pub fn resolved_home() -> Option<String> {
    None
}

pub fn process_exists(_pid: i32) -> bool {
    false
}

pub fn agent_ancestor(_uid: u32, _home: &str, _agent: Agent) -> Option<i32> {
    None
}

pub fn scan(uid: u32, home: &str) -> Option<Vec<ProcessRecord>> {
    scan_counted(uid, home).map(|(records, _)| records)
}

pub fn scan_counted(_uid: u32, _home: &str) -> Option<(Vec<ProcessRecord>, usize)> {
    None
}
