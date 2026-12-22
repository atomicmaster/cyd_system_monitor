// SPDX-License-Identifier: GPL-3.0-only

//! Portable Host Metric seam. Platform adapters (see `platform-macos`) and
//! concrete per-metric collectors are added by tracer tickets; this crate
//! only fixes the shared contract they implement against.
//!
//! Availability, freshness, and adapter enablement are kept separate: a
//! missing value never collapses into a measured zero (see
//! `docs/host-metrics.md`).

pub mod agents;
pub mod battery;
pub mod cache;
pub mod cores;
pub mod flat_json;
pub mod network;
pub mod storage;
pub mod wifi_context;

/// Whether a Host Metric's current value can be trusted, independent of
/// how fresh it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricAvailability {
    Available,
    Unsupported,
    Absent,
    TemporarilyUnavailable,
    Error,
}

/// A metric's value paired with its availability. `value` is only
/// meaningful when `availability` is `Available`.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricSample<T> {
    pub availability: MetricAvailability,
    pub value: Option<T>,
}

impl<T> MetricSample<T> {
    pub fn available(value: T) -> Self {
        Self {
            availability: MetricAvailability::Available,
            value: Some(value),
        }
    }

    pub fn unavailable(availability: MetricAvailability) -> Self {
        debug_assert_ne!(availability, MetricAvailability::Available);
        Self {
            availability,
            value: None,
        }
    }

    /// The same sample with its value converted; the availability is kept.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> MetricSample<U> {
        MetricSample {
            availability: self.availability,
            value: self.value.map(f),
        }
    }
}

/// One Host metric collector. The session loop calls `collect` once per
/// second with a monotonic clock and puts the result in the next complete
/// snapshot; a collector never opens ports, blocks on slow sources, or
/// decides how its value is displayed. A slow source (a subprocess, a
/// permission prompt) keeps its own cache and returns the last sample with
/// its age, or an unavailable sample, rather than stalling this call.
///
/// `now_ms` is a monotonic clock that keeps counting while the Mac sleeps, so
/// a cached sample's age includes any sleep since it was taken.
pub trait Collector {
    type Reading;
    fn collect(&mut self, now_ms: u64) -> MetricSample<Self::Reading>;

    /// The Mac slept. Forget every rate baseline (the next rate is
    /// unavailable, never an average across the sleep) and make every cached
    /// slow sample refresh on the next `collect`. A refresh that fails keeps
    /// the old sample with its true, sleep-inclusive age.
    fn on_wake(&mut self) {}
}

/// Physical RAM Occupied as two byte counts (total minus free pages).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RamReading {
    pub used_bytes: u64,
    pub total_bytes: u64,
}

/// A collector that replays a fixed script, one entry per call and then the
/// last entry forever. Fixture adapter for scenarios and tests.
pub struct ScriptedCollector<T: Clone> {
    script: Vec<MetricSample<T>>,
    next: usize,
}

impl<T: Clone> ScriptedCollector<T> {
    pub fn new(script: Vec<MetricSample<T>>) -> Self {
        assert!(!script.is_empty(), "a script needs at least one sample");
        Self { script, next: 0 }
    }
}

impl<T: Clone> Collector for ScriptedCollector<T> {
    type Reading = T;
    fn collect(&mut self, _now_ms: u64) -> MetricSample<T> {
        let sample = self.script[self.next.min(self.script.len() - 1)].clone();
        self.next += 1;
        sample
    }
}

/// Cumulative CPU tick counters in the platform's own unit; only ratios of
/// their deltas are used. A decrease means a reset or, for Mach's 32-bit
/// `HOST_CPU_LOAD_INFO` counters, a wrap. They are 64-bit here because Windows
/// counts 100 ns units summed over every processor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTicks {
    pub user: u64,
    pub system: u64,
    pub idle: u64,
    pub nice: u64,
}

/// Longest gap between two samples that still yields a rate, for every
/// counter-based sampler (CPU ticks, disk and interface bytes). A longer gap
/// (sleep/wake, a stalled collector) makes the delta meaningless, so the
/// sampler re-baselines instead of reporting an average over the gap.
pub const MAX_RATE_SAMPLE_GAP_MS: u64 = 5_000;

/// Turns a pair of cumulative byte counters into bytes per second. A rate is
/// unavailable (never zero) on the first sample, a changed `key` (another
/// device or interface), a counter decrease (reset or re-created source), a
/// non-monotonic clock, a gap over [`MAX_RATE_SAMPLE_GAP_MS`], or zero elapsed
/// time; every call re-baselines, so the next sample can yield a rate. A
/// source without identity uses `()` as its key. An idle source is a measured
/// zero rate, not unavailable. `now_ms` must come from a monotonic clock.
#[derive(Debug)]
pub struct CounterRateSampler<K> {
    baseline: Option<(K, [u64; 2], u64)>,
}

impl<K> Default for CounterRateSampler<K> {
    fn default() -> Self {
        Self { baseline: None }
    }
}

impl<K: PartialEq> CounterRateSampler<K> {
    pub fn sample(&mut self, key: K, counters: [u64; 2], now_ms: u64) -> MetricSample<[u64; 2]> {
        let unavailable = || MetricSample::unavailable(MetricAvailability::TemporarilyUnavailable);
        let Some((before_key, before, before_ms)) = self.baseline.replace((key, counters, now_ms))
        else {
            return unavailable();
        };
        let same_key = self
            .baseline
            .as_ref()
            .is_some_and(|(key, _, _)| *key == before_key);
        let gap_ok = now_ms > before_ms && now_ms - before_ms <= MAX_RATE_SAMPLE_GAP_MS;
        let monotonic = counters[0] >= before[0] && counters[1] >= before[1];
        if !same_key || !gap_ok || !monotonic {
            return unavailable();
        }
        let elapsed = u128::from(now_ms - before_ms);
        let per_s =
            |delta: u64| (u128::from(delta) * 1000 / elapsed).min(u128::from(u64::MAX)) as u64;
        MetricSample::available([
            per_s(counters[0] - before[0]),
            per_s(counters[1] - before[1]),
        ])
    }

    /// Forget the baseline: a wake, or a source known to have changed.
    pub fn reset(&mut self) {
        self.baseline = None;
    }
}

/// Turns cumulative tick counters into utilization per mille. Rates are
/// unavailable until a valid baseline exists: on the first sample, after
/// a counter reset, a non-monotonic clock, an over-long gap, or an
/// interval with no elapsed ticks. `now_ms` must come from a monotonic
/// clock.
#[derive(Debug, Default)]
pub struct CpuSampler {
    baseline: Option<(CpuTicks, u64)>,
}

impl CpuSampler {
    pub fn sample(&mut self, ticks: CpuTicks, now_ms: u64) -> MetricSample<u16> {
        let previous = self.baseline.replace((ticks, now_ms));
        let Some((before, before_ms)) = previous else {
            return MetricSample::unavailable(MetricAvailability::TemporarilyUnavailable);
        };
        let gap_ok = now_ms > before_ms && now_ms - before_ms <= MAX_RATE_SAMPLE_GAP_MS;
        let monotonic = ticks.user >= before.user
            && ticks.system >= before.system
            && ticks.idle >= before.idle
            && ticks.nice >= before.nice;
        if !gap_ok || !monotonic {
            return MetricSample::unavailable(MetricAvailability::TemporarilyUnavailable);
        }
        let busy = (ticks.user - before.user)
            + (ticks.nice - before.nice)
            + (ticks.system - before.system);
        let total = busy + (ticks.idle - before.idle);
        if total == 0 {
            return MetricSample::unavailable(MetricAvailability::TemporarilyUnavailable);
        }
        MetricSample::available(((busy * 1000 + total / 2) / total) as u16)
    }

    /// Forget the baseline, e.g. on a detected sleep/wake.
    pub fn reset(&mut self) {
        self.baseline = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_counters_beyond_32_bits_still_yield_a_rate() {
        // 100 ns units on 16 processors pass u32::MAX in under half a minute.
        let start = u64::from(u32::MAX) - 1_000;
        let mut sampler = CpuSampler::default();
        sampler.sample(ticks(start, 0, start, 0), 0);
        let sample = sampler.sample(ticks(start + 40_000_000, 0, start + 120_000_000, 0), 1_000);
        assert_eq!(sample.value, Some(250));
    }

    #[test]
    fn available_sample_carries_its_value() {
        let sample = MetricSample::available(42u64);
        assert_eq!(sample.availability, MetricAvailability::Available);
        assert_eq!(sample.value, Some(42));
    }

    #[test]
    fn unavailable_sample_carries_no_value() {
        let sample: MetricSample<u64> =
            MetricSample::unavailable(MetricAvailability::TemporarilyUnavailable);
        assert_eq!(
            sample.availability,
            MetricAvailability::TemporarilyUnavailable
        );
        assert_eq!(sample.value, None);
    }

    fn ticks(user: u64, system: u64, idle: u64, nice: u64) -> CpuTicks {
        CpuTicks {
            user,
            system,
            idle,
            nice,
        }
    }

    #[test]
    fn cpu_first_sample_is_unavailable_not_zero() {
        let mut s = CpuSampler::default();
        let r = s.sample(ticks(10, 10, 80, 0), 0);
        assert_eq!(r.availability, MetricAvailability::TemporarilyUnavailable);
        assert_eq!(r.value, None);
    }

    #[test]
    fn cpu_rate_is_busy_over_total_in_per_mille() {
        let mut s = CpuSampler::default();
        s.sample(ticks(0, 0, 0, 0), 0);
        let r = s.sample(ticks(20, 10, 60, 10), 1000);
        assert_eq!(r.value, Some(400));
        let r = s.sample(ticks(20, 10, 160, 10), 2000);
        assert_eq!(r.value, Some(0)); // a measured zero is still available
        assert_eq!(r.availability, MetricAvailability::Available);
    }

    #[test]
    fn cpu_counter_reset_rebaselines() {
        let mut s = CpuSampler::default();
        s.sample(ticks(100, 100, 100, 0), 0);
        let r = s.sample(ticks(1, 1, 1, 0), 1000);
        assert_eq!(r.availability, MetricAvailability::TemporarilyUnavailable);
        assert_eq!(s.sample(ticks(11, 1, 11, 0), 2000).value, Some(500));
    }

    #[test]
    fn cpu_long_gap_or_backwards_clock_rebaselines() {
        let mut s = CpuSampler::default();
        s.sample(ticks(0, 0, 0, 0), 0);
        let r = s.sample(ticks(50, 0, 50, 0), MAX_RATE_SAMPLE_GAP_MS + 1);
        assert_eq!(r.value, None);
        assert_eq!(
            s.sample(ticks(60, 0, 90, 0), MAX_RATE_SAMPLE_GAP_MS + 1001)
                .value,
            Some(200)
        );
        assert_eq!(s.sample(ticks(70, 0, 130, 0), 10).value, None);
    }

    #[test]
    fn cpu_no_elapsed_ticks_is_unavailable() {
        let mut s = CpuSampler::default();
        s.sample(ticks(5, 5, 5, 5), 0);
        assert_eq!(s.sample(ticks(5, 5, 5, 5), 1000).value, None);
    }

    #[test]
    fn cpu_reset_drops_the_baseline() {
        let mut s = CpuSampler::default();
        s.sample(ticks(0, 0, 0, 0), 0);
        s.reset();
        assert_eq!(s.sample(ticks(10, 0, 10, 0), 1000).value, None);
    }

    #[test]
    fn a_wake_is_a_no_op_for_a_stateless_collector() {
        let mut ram = ScriptedCollector::new(vec![MetricSample::available(1u8)]);
        ram.on_wake();
        assert_eq!(ram.collect(0).value, Some(1));
    }

    #[test]
    fn scripted_collectors_replay_then_hold_the_last_sample() {
        let mut ram = ScriptedCollector::new(vec![
            MetricSample::unavailable(MetricAvailability::TemporarilyUnavailable),
            MetricSample::available(RamReading {
                used_bytes: 8,
                total_bytes: 16,
            }),
        ]);
        assert_eq!(ram.collect(0).value, None);
        let second = ram.collect(1000);
        assert_eq!(
            second.value,
            Some(RamReading {
                used_bytes: 8,
                total_bytes: 16
            })
        );
        assert_eq!(ram.collect(2000), second, "the last sample is held");
    }
}
