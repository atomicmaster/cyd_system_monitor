// SPDX-License-Identifier: GPL-3.0-only

//! Physical RAM Occupied: total minus free physical memory. What counts as
//! free is each platform's own choice (docs/host-metrics.md); the figure is
//! never relabelled as application memory or pressure.

use metrics::{Collector, MetricAvailability, MetricSample, RamReading};

/// Total physical bytes and free bytes, or `None` if the system cannot say.
pub type MemorySource = fn() -> Option<(u64, u64)>;

/// A rate needs no baseline: RAM is available on the first collection.
pub struct RamCollector {
    source: MemorySource,
}

impl RamCollector {
    pub fn new() -> Self {
        Self::with_source(crate::os::ram::read_memory)
    }
    pub fn with_source(source: MemorySource) -> Self {
        Self { source }
    }
}

impl Default for RamCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for RamCollector {
    type Reading = RamReading;
    fn collect(&mut self, _now_ms: u64) -> MetricSample<RamReading> {
        match (self.source)() {
            // Free above total (or a zero total) is a broken read, not "0 used".
            Some((total, free)) if total > 0 && free <= total => {
                MetricSample::available(RamReading {
                    used_bytes: total - free,
                    total_bytes: total,
                })
            }
            _ => MetricSample::unavailable(MetricAvailability::Error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn used_is_total_minus_free() {
        let mut ram = RamCollector::with_source(|| Some((16 << 30, 4 << 30)));
        let sample = ram.collect(0);
        assert_eq!(
            sample.value,
            Some(RamReading {
                used_bytes: 12 << 30,
                total_bytes: 16 << 30
            })
        );
        assert_eq!(sample.availability, MetricAvailability::Available);
    }

    #[test]
    fn a_failed_or_inconsistent_read_is_an_error_never_zero_used() {
        for source in [
            (|| None) as MemorySource,
            || Some((0, 0)),
            || Some((8 << 30, 9 << 30)), // free above total
        ] {
            let sample = RamCollector::with_source(source).collect(0);
            assert_eq!(sample.availability, MetricAvailability::Error);
            assert_eq!(sample.value, None);
        }
    }
}
