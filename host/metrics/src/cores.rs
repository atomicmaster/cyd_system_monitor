// SPDX-License-Identifier: GPL-3.0-only

//! Per-processor load from tick counters, and the rules that turn what each
//! system says about its cores into kinds (W12). Pure: the platform crates
//! read the raw facts.

use crate::{CpuSampler, CpuTicks, MetricAvailability, MetricSample, MAX_RATE_SAMPLE_GAP_MS};

/// The most logical processors the CPU cores group carries (the wire's limit).
pub const MAX_PROCESSORS: usize = 64;

/// The kind of one core: a rank within one computer (Core Kind in CONTEXT.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreKind {
    Fastest,
    Efficient,
    LowPower,
}

impl CoreKind {
    /// Rank 0 is the fastest; a third or later rank is low power.
    fn from_rank(rank: usize) -> Self {
        match rank {
            0 => CoreKind::Fastest,
            1 => CoreKind::Efficient,
            _ => CoreKind::LowPower,
        }
    }
}

/// One logical processor's load in percent and its core's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Core {
    pub load_percent: u8,
    pub kind: CoreKind,
}

/// One read of every logical processor's ticks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicksRead {
    Ticks(Vec<CpuTicks>),
    /// This computer cannot report all of its processors.
    Unsupported,
    Failed,
}

/// Turns each processor's cumulative ticks into its load in percent, with the
/// rules of `CpuSampler`, in the order given.
#[derive(Debug, Default)]
pub struct CoresSampler {
    processors: Vec<(CpuSampler, CpuTicks)>,
    last_ms: u64,
}

impl CoresSampler {
    /// A changed processor count is a new baseline. A processor whose counters
    /// did not move while others' did (parked or powered down) is at 0 %; the
    /// group is unavailable if none moved, or one has no usable baseline.
    pub fn sample(&mut self, ticks: &[CpuTicks], now_ms: u64) -> MetricSample<Vec<u8>> {
        let unavailable = || MetricSample::unavailable(MetricAvailability::TemporarilyUnavailable);
        if ticks.len() > MAX_PROCESSORS {
            self.reset();
            return MetricSample::unavailable(MetricAvailability::Unsupported);
        }
        let gap_ok = now_ms > self.last_ms && now_ms - self.last_ms <= MAX_RATE_SAMPLE_GAP_MS;
        self.last_ms = now_ms;
        if ticks.len() != self.processors.len() {
            self.processors = ticks
                .iter()
                .map(|&t| {
                    let mut sampler = CpuSampler::default();
                    sampler.sample(t, now_ms);
                    (sampler, t)
                })
                .collect();
            return unavailable();
        }
        let mut any_moved = false;
        let mut all_usable = true;
        let loads: Vec<u8> = self
            .processors
            .iter_mut()
            .zip(ticks)
            .map(|((sampler, before), &after)| {
                let idle_processor = gap_ok && *before == after;
                *before = after;
                // Every sampler is fed, so each keeps a current baseline.
                let sample = sampler.sample(after, now_ms);
                any_moved |= sample.value.is_some();
                all_usable &= sample.value.is_some() || idle_processor;
                sample.value.map_or(0, |v| ((v + 5) / 10) as u8)
            })
            .collect();
        if any_moved && all_usable {
            MetricSample::available(loads)
        } else {
            unavailable()
        }
    }

    pub fn reset(&mut self) {
        self.processors.clear();
    }
}

/// Kinds from a rank key per processor, where a greater key is a faster core:
/// the distinct keys, greatest first, are fastest, efficient, then low power.
pub fn kinds_by_rank<T: Ord + Copy>(keys: &[T]) -> Vec<CoreKind> {
    let mut distinct = keys.to_vec();
    distinct.sort_unstable_by(|a, b| b.cmp(a));
    distinct.dedup();
    keys.iter()
        .map(|k| CoreKind::from_rank(distinct.iter().position(|d| d == k).unwrap_or(0)))
        .collect()
}

/// What Windows says about one logical processor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuSet {
    /// A higher number is a faster core.
    pub efficiency_class: u8,
    pub last_level_cache: u8,
}

/// Kinds from Windows' CPU sets, in processor order. With exactly two classes,
/// the processors of the lower class outside the higher class's last-level
/// cache are low power, if others of that class are inside it (Intel's LP E
/// cores share the E cores' class but not the P cores' cache).
pub fn cpu_set_kinds(sets: &[CpuSet]) -> Vec<CoreKind> {
    let classes: Vec<u8> = sets.iter().map(|s| s.efficiency_class).collect();
    let mut kinds = kinds_by_rank(&classes);
    let two_classes = kinds.contains(&CoreKind::Efficient) && !kinds.contains(&CoreKind::LowPower);
    if !two_classes {
        return kinds;
    }
    let fast_caches: Vec<u8> = sets
        .iter()
        .zip(&kinds)
        .filter(|(_, k)| **k == CoreKind::Fastest)
        .map(|(s, _)| s.last_level_cache)
        .collect();
    let shares = |s: &CpuSet| fast_caches.contains(&s.last_level_cache);
    let some_share = sets
        .iter()
        .zip(&kinds)
        .any(|(s, k)| *k == CoreKind::Efficient && shares(s));
    if some_share {
        for (set, kind) in sets.iter().zip(&mut kinds) {
            if *kind == CoreKind::Efficient && !shares(set) {
                *kind = CoreKind::LowPower;
            }
        }
    }
    kinds
}

/// EAX bit 30 of AMD's CPUID `Fn8000_0026`: heterogeneous core topology (AMD
/// APM volume 3 E.4.24; Linux `X86_FEATURE_AMD_HTR_CORES`). When it is clear
/// the core types mean nothing.
pub fn amd_heterogeneous(eax: u32) -> bool {
    eax & (1 << 30) != 0
}

/// Kinds from `(EAX, EBX)` of `Fn8000_0026`, subleaf 0, read on each
/// processor in order. EBX bits 31:28 are the core type: 0 performance,
/// 1 efficiency, 2 low power (Linux, `enum amd_cpu_type` in
/// `arch/x86/include/asm/processor.h`). The types present are ranked. `None`
/// when the first processor says the cores are not heterogeneous, or for an
/// unknown type.
pub fn amd_kinds(registers: &[(u32, u32)]) -> Option<Vec<CoreKind>> {
    if !amd_heterogeneous(registers.first()?.0) {
        return None;
    }
    let ranks: Option<Vec<u32>> = registers
        .iter()
        .map(|&(_, ebx)| 2u32.checked_sub(ebx >> 28))
        .collect();
    ranks.map(|r| kinds_by_rank(&r))
}

/// Kinds from Apple's `cluster-type` letter per processor, in processor order:
/// `P`, `M`, `E` ranked among those present. `None` for any other letter.
pub fn cluster_kinds(letters: &[u8]) -> Option<Vec<CoreKind>> {
    let ranks: Option<Vec<u8>> = letters
        .iter()
        .map(|l| match l {
            b'P' => Some(2),
            b'M' => Some(1),
            b'E' => Some(0),
            _ => None,
        })
        .collect();
    ranks.map(|r| kinds_by_rank(&r))
}

#[cfg(test)]
mod tests {
    use super::*;
    use CoreKind::{Efficient as E, Fastest as F, LowPower as L};

    fn ticks(busy: u64, idle: u64) -> CpuTicks {
        CpuTicks {
            user: busy,
            system: 0,
            idle,
            nice: 0,
        }
    }

    fn unavailable(sample: MetricSample<Vec<u8>>) {
        assert_eq!(
            sample,
            MetricSample::unavailable(MetricAvailability::TemporarilyUnavailable)
        );
    }

    #[test]
    fn loads_are_rounded_percent_in_the_given_order() {
        let mut s = CoresSampler::default();
        unavailable(s.sample(&[ticks(0, 0), ticks(0, 0), ticks(0, 0)], 0));
        let r = s.sample(&[ticks(1000, 0), ticks(0, 1000), ticks(125, 875)], 1000);
        assert_eq!(r.value, Some(vec![100, 0, 13]));
    }

    #[test]
    fn a_parked_processor_is_idle_but_all_parked_is_unavailable() {
        let mut s = CoresSampler::default();
        unavailable(s.sample(&[ticks(5, 5), ticks(5, 5)], 0));
        assert_eq!(
            s.sample(&[ticks(10, 10), ticks(5, 5)], 1000).value,
            Some(vec![50, 0])
        );
        unavailable(s.sample(&[ticks(10, 10), ticks(5, 5)], 2000));
    }

    #[test]
    fn a_changed_count_a_gap_and_a_reset_counter_rebaseline() {
        let mut s = CoresSampler::default();
        unavailable(s.sample(&[ticks(0, 0)], 0));
        unavailable(s.sample(&[ticks(1, 1), ticks(1, 1)], 1000));
        let late = 1000 + MAX_RATE_SAMPLE_GAP_MS + 1;
        unavailable(s.sample(&[ticks(2, 2), ticks(1, 1)], late));
        unavailable(s.sample(&[ticks(0, 0), ticks(3, 3)], late + 1000));
        assert_eq!(
            s.sample(&[ticks(1, 1), ticks(4, 4)], late + 2000).value,
            Some(vec![50, 50])
        );
        s.reset();
        unavailable(s.sample(&[ticks(2, 2), ticks(5, 5)], late + 3000));
    }

    #[test]
    fn more_than_64_processors_are_unsupported() {
        let mut s = CoresSampler::default();
        let many = vec![ticks(0, 0); MAX_PROCESSORS + 1];
        assert_eq!(
            s.sample(&many, 0),
            MetricSample::unavailable(MetricAvailability::Unsupported)
        );
    }

    fn sets(of: &[(u8, u8)]) -> Vec<CpuSet> {
        of.iter()
            .map(|&(efficiency_class, last_level_cache)| CpuSet {
                efficiency_class,
                last_level_cache,
            })
            .collect()
    }

    #[test]
    fn a_uniform_cpu_is_all_fastest_whatever_its_caches() {
        assert_eq!(cpu_set_kinds(&sets(&[(0, 0), (0, 1)])), [F, F]);
        assert_eq!(cpu_set_kinds(&[]), []);
    }

    #[test]
    fn classes_rank_highest_first_and_keep_the_order() {
        assert_eq!(
            cpu_set_kinds(&sets(&[(0, 0), (2, 0), (1, 0), (2, 0)])),
            [L, F, E, F]
        );
        assert_eq!(
            cpu_set_kinds(&sets(&[(3, 0), (2, 0), (1, 0), (0, 0)])),
            [F, E, L, L]
        );
    }

    #[test]
    fn lower_class_cores_outside_the_fast_cache_are_low_power() {
        // Meteor Lake: E cores share the P cores' cache, LP E cores do not.
        assert_eq!(
            cpu_set_kinds(&sets(&[(1, 0), (0, 0), (0, 0), (0, 4), (0, 4)])),
            [F, E, E, L, L]
        );
        // None share it (Lunar Lake, AMD dense cores): all efficient.
        assert_eq!(cpu_set_kinds(&sets(&[(1, 0), (0, 4), (0, 8)])), [F, E, E]);
    }

    #[test]
    fn amd_registers_need_the_heterogeneous_bit_on_the_first_processor() {
        let het = 1 << 30;
        assert_eq!(
            amd_kinds(&[
                (het | 7, 0x0000_0002),
                (het, 0x1fff_ffff),
                (het, 0x2000_0000)
            ]),
            Some(vec![F, E, L])
        );
        assert_eq!(
            amd_kinds(&[(het, 0x2000_0000), (het, 0x1000_0000)]),
            Some(vec![E, F]),
            "ranked among those present"
        );
        assert_eq!(amd_kinds(&[(het, 0x3000_0000)]), None);
        assert_eq!(amd_kinds(&[(!het, 0x1000_0000)]), None);
        assert_eq!(amd_kinds(&[]), None);
    }

    #[test]
    fn apple_clusters_rank_among_those_present() {
        assert_eq!(cluster_kinds(b"EEPP"), Some(vec![E, E, F, F]));
        assert_eq!(cluster_kinds(b"MPM"), Some(vec![E, F, E]));
        assert_eq!(cluster_kinds(b"EMP"), Some(vec![L, E, F]));
        assert_eq!(cluster_kinds(b"EE"), Some(vec![F, F]));
        assert_eq!(cluster_kinds(b"PX"), None);
    }
}
