// SPDX-License-Identifier: GPL-3.0-only

//! Per-processor load from tick counters, and the rules that turn what each
//! system says about its cores into kinds (W12). Pure: the platform crates
//! read the raw facts.

use crate::{CpuSampler, CpuTicks, MetricAvailability, MetricSample, MAX_RATE_SAMPLE_GAP_MS};

/// The most logical processors the CPU cores group carries (the wire's limit).
pub const MAX_PROCESSORS: usize = 64;

/// The kind of one core (Core Kind in CONTEXT.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreKind {
    Performance,
    Efficient,
    LowPower,
    /// Apple's fastest, above its Performance cores.
    Super,
    /// A Performance core with stacked cache (AMD 3D V-Cache).
    VCache,
}

impl CoreKind {
    /// Of cores that are only ranked: a third or later rank is low power.
    fn from_rank(rank: usize) -> Self {
        match rank {
            0 => CoreKind::Performance,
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
/// the distinct keys, greatest first, are performance, efficient, then low power.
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
        .filter(|(_, k)| **k == CoreKind::Performance)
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
/// `arch/x86/include/asm/processor.h`). `None`
/// when the first processor says the cores are not heterogeneous, or for an
/// unknown type.
pub fn amd_kinds(registers: &[(u32, u32)]) -> Option<Vec<CoreKind>> {
    if !amd_heterogeneous(registers.first()?.0) {
        return None;
    }
    registers
        .iter()
        .map(|&(_, ebx)| match ebx >> 28 {
            0 => Some(CoreKind::Performance),
            1 => Some(CoreKind::Efficient),
            2 => Some(CoreKind::LowPower),
            _ => None,
        })
        .collect()
}

/// An L3 cache: its size and the processors that share it, as a bit mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedCache {
    pub bytes: u32,
    pub processors: u64,
}

/// From this size an AMD L3 cache is a stacked one. Without the stack one group
/// of cores shares at most 32 MB up to Zen 5; with it, 96 MB.
const STACKED_CACHE_BYTES: u32 = 64 << 20;

/// Marks the Performance cores of an AMD CPU that share a stacked L3 cache.
pub fn mark_stacked_cache(kinds: &mut [CoreKind], caches: &[SharedCache]) {
    let stacked = caches
        .iter()
        .filter(|c| c.bytes >= STACKED_CACHE_BYTES)
        .fold(0, |mask, c| mask | c.processors);
    for (i, kind) in kinds.iter_mut().enumerate().take(64) {
        if *kind == CoreKind::Performance && stacked & (1 << i) != 0 {
            *kind = CoreKind::VCache;
        }
    }
}

/// Kinds from Apple's `cluster-type` letter per processor, in processor order,
/// and the names of the performance levels (`hw.perflevelN.name`), fastest
/// first. The letters `P`, `M`, `E` only rank the clusters: `P` is a Performance
/// core on an M4 and a Super core on an M5. Without one known name per letter,
/// `P` counts as Super only beside `M`. `None` for any other letter.
pub fn cluster_kinds(letters: &[u8], names: &[String]) -> Option<Vec<CoreKind>> {
    let present: Vec<u8> = (*b"PME")
        .into_iter()
        .filter(|l| letters.contains(l))
        .collect();
    let named: Option<Vec<CoreKind>> = names
        .iter()
        .map(|name| match name.as_str() {
            "Super" => Some(CoreKind::Super),
            "Performance" => Some(CoreKind::Performance),
            "Efficiency" => Some(CoreKind::Efficient),
            _ => None,
        })
        .collect();
    let named = named.filter(|n| n.len() == present.len());
    letters
        .iter()
        .map(|l| {
            let level = present.iter().position(|p| p == l)?;
            Some(match (&named, l) {
                (Some(named), _) => named[level],
                (None, b'P') if present.contains(&b'M') => CoreKind::Super,
                (None, b'E') => CoreKind::Efficient,
                (None, _) => CoreKind::Performance,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use CoreKind::{Efficient as E, LowPower as L, Performance as F, Super as S, VCache as V};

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
    fn a_uniform_cpu_is_all_performance_whatever_its_caches() {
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
            Some(vec![L, E]),
            "a type means the same on every CPU"
        );
        assert_eq!(amd_kinds(&[(het, 0x3000_0000)]), None);
        assert_eq!(amd_kinds(&[(!het, 0x1000_0000)]), None);
        assert_eq!(amd_kinds(&[]), None);
    }

    #[test]
    fn only_performance_cores_on_a_stacked_cache_are_marked() {
        let mb = |n: u32, processors| SharedCache {
            bytes: n << 20,
            processors,
        };
        let mut x3d = vec![F; 6];
        mark_stacked_cache(&mut x3d, &[mb(96, 0b000111), mb(32, 0b111000)]);
        assert_eq!(x3d, [V, V, V, F, F, F], "one of two groups has the stack");
        let mut plain = vec![F, F, E];
        mark_stacked_cache(&mut plain, &[mb(32, 0b111)]);
        assert_eq!(plain, [F, F, E]);
        mark_stacked_cache(&mut plain, &[mb(96, u64::MAX)]);
        assert_eq!(plain, [V, V, E]);
    }

    #[test]
    fn apple_clusters_take_the_names_of_their_levels() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let m4 = names(&["Performance", "Efficiency"]);
        assert_eq!(cluster_kinds(b"EEPP", &m4), Some(vec![E, E, F, F]));
        let m5 = names(&["Super", "Efficiency"]);
        assert_eq!(cluster_kinds(b"EEPP", &m5), Some(vec![E, E, S, S]));
        let m5_max = names(&["Super", "Performance"]);
        assert_eq!(cluster_kinds(b"MMP", &m5_max), Some(vec![F, F, S]));
        // No names, an unknown one, or not one per letter: the letters decide.
        assert_eq!(cluster_kinds(b"EPP", &[]), Some(vec![E, F, F]));
        assert_eq!(cluster_kinds(b"MP", &[]), Some(vec![F, S]));
        assert_eq!(
            cluster_kinds(b"EP", &names(&["Turbo", "Efficiency"])),
            Some(vec![E, F])
        );
        assert_eq!(cluster_kinds(b"EMP", &m5), Some(vec![E, F, S]));
        assert_eq!(cluster_kinds(b"PX", &m4), None);
    }
}
