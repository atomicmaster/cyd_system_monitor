// SPDX-License-Identifier: GPL-3.0-only

//! The load and kind of every logical processor (W12), in the operating
//! system's own order.

use metrics::cores::{Core, CoreKind, CoresSampler, TicksRead};
use metrics::{Collector, MetricAvailability, MetricSample};

/// The CPU cores collector. The sources are plain functions so tests can
/// script them.
pub struct CoresCollector {
    ticks: fn() -> TicksRead,
    kinds: fn() -> Option<Vec<CoreKind>>,
    sampler: CoresSampler,
    /// Read once, and again after a wake or when the number of processors
    /// changes.
    cached: Vec<CoreKind>,
}

impl CoresCollector {
    pub fn new() -> Self {
        Self::with_sources(crate::os::cores::read_ticks, crate::os::cores::read_kinds)
    }

    pub fn with_sources(ticks: fn() -> TicksRead, kinds: fn() -> Option<Vec<CoreKind>>) -> Self {
        Self {
            ticks,
            kinds,
            sampler: CoresSampler::default(),
            cached: Vec::new(),
        }
    }
}

impl Default for CoresCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for CoresCollector {
    type Reading = Vec<Core>;
    fn collect(&mut self, now_ms: u64) -> MetricSample<Vec<Core>> {
        let ticks = match (self.ticks)() {
            TicksRead::Ticks(ticks) if !ticks.is_empty() => ticks,
            other => {
                self.sampler.reset();
                return MetricSample::unavailable(match other {
                    TicksRead::Unsupported => MetricAvailability::Unsupported,
                    _ => MetricAvailability::Error,
                });
            }
        };
        let loads = self.sampler.sample(&ticks, now_ms);
        if loads.value.is_some() && self.cached.len() != ticks.len() {
            // Kinds that cannot be read, or not one per processor, leave all
            // Performance: the load is still true.
            self.cached = (self.kinds)()
                .filter(|kinds| kinds.len() == ticks.len())
                .unwrap_or_else(|| vec![CoreKind::Performance; ticks.len()]);
        }
        loads.map(|loads| {
            loads
                .into_iter()
                .zip(&self.cached)
                .map(|(load_percent, &kind)| Core { load_percent, kind })
                .collect()
        })
    }

    fn on_wake(&mut self) {
        self.sampler.reset();
        // Kinds that could not be read get another chance.
        self.cached.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metrics::CpuTicks;
    use std::cell::Cell;

    thread_local! {
        static READS: Cell<u64> = const { Cell::new(0) };
        static KIND_READS: Cell<u32> = const { Cell::new(0) };
    }

    /// Two processors for three reads, then three; the first is half busy.
    fn ticks() -> TicksRead {
        let n = READS.replace(READS.get() + 1);
        let count = if n < 3 { 2 } else { 3 };
        TicksRead::Ticks(
            (0..count)
                .map(|i| CpuTicks {
                    user: if i == 0 { 50 * n } else { 0 },
                    system: 0,
                    idle: if i == 0 { 50 * n } else { 100 * n },
                    nice: 0,
                })
                .collect(),
        )
    }

    fn two_kinds() -> Option<Vec<CoreKind>> {
        KIND_READS.set(KIND_READS.get() + 1);
        Some(vec![CoreKind::Efficient, CoreKind::Performance])
    }

    fn core(load_percent: u8, kind: CoreKind) -> Core {
        Core { load_percent, kind }
    }

    #[test]
    fn kinds_are_cached_until_the_count_changes_and_a_mismatch_is_all_performance() {
        let mut cores = CoresCollector::with_sources(ticks, two_kinds);
        assert_eq!(cores.collect(0).value, None, "a baseline first");
        let both = Some(vec![
            core(50, CoreKind::Efficient),
            core(0, CoreKind::Performance),
        ]);
        assert_eq!(cores.collect(1000).value, both);
        assert_eq!(cores.collect(2000).value, both);
        assert_eq!(KIND_READS.get(), 1, "read once");
        assert_eq!(cores.collect(3000).value, None, "a new processor");
        assert_eq!(
            cores.collect(4000).value,
            Some(vec![
                core(50, CoreKind::Performance),
                core(0, CoreKind::Performance),
                core(0, CoreKind::Performance),
            ])
        );
        assert_eq!(KIND_READS.get(), 2);
        cores.on_wake();
        assert_eq!(cores.collect(5000).value, None, "no rate across a sleep");
    }

    #[test]
    fn failed_and_unsupported_reads_say_so() {
        for (read, expected) in [
            (
                (|| TicksRead::Failed) as fn() -> TicksRead,
                MetricAvailability::Error,
            ),
            (|| TicksRead::Ticks(Vec::new()), MetricAvailability::Error),
            (|| TicksRead::Unsupported, MetricAvailability::Unsupported),
        ] {
            let mut cores = CoresCollector::with_sources(read, || None);
            assert_eq!(cores.collect(0), MetricSample::unavailable(expected));
        }
    }
}
