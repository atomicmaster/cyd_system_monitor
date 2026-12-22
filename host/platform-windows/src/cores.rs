// SPDX-License-Identifier: GPL-3.0-only

//! Per-processor ticks from `NtQuerySystemInformation`, and core kinds from
//! `GetSystemCpuSetInformation`, with AMD's CPUID topology leaf where Windows
//! reports a single efficiency class. No elevation is needed.

use metrics::cores::{
    cpu_set_kinds, mark_stacked_cache, CoreKind, CpuSet, SharedCache, TicksRead, MAX_PROCESSORS,
};
use metrics::CpuTicks;
use std::mem::size_of;
use windows_sys::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SystemProcessorPerformanceInformation,
};
use windows_sys::Win32::System::SystemInformation::{
    CpuSetInformation, GetLogicalProcessorInformationEx, GetSystemCpuSetInformation, RelationCache,
    CACHE_RELATIONSHIP, SYSTEM_CPU_SET_INFORMATION,
};
use windows_sys::Win32::System::Threading::GetActiveProcessorGroupCount;
use windows_sys::Win32::System::WindowsProgramming::SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION;

/// Both calls below report one processor group only.
fn one_group() -> bool {
    // SAFETY: no arguments.
    unsafe { GetActiveProcessorGroupCount() <= 1 }
}

/// Cumulative time of every logical processor in 100 ns units.
pub fn read_ticks() -> TicksRead {
    if !one_group() {
        return TicksRead::Unsupported;
    }
    // A group has at most 64 processors.
    let mut info = [SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION::default(); MAX_PROCESSORS];
    let entry = size_of::<SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION>();
    let mut length = 0u32;
    // SAFETY: the buffer and its size in bytes, and a valid out pointer.
    let status = unsafe {
        NtQuerySystemInformation(
            SystemProcessorPerformanceInformation,
            info.as_mut_ptr().cast(),
            std::mem::size_of_val(&info) as u32,
            &mut length,
        )
    };
    let length = length as usize;
    if status < 0 || length == 0 || !length.is_multiple_of(entry) {
        return TicksRead::Failed;
    }
    info.iter()
        .take(length / entry)
        .map(|p| ticks(p.IdleTime, p.KernelTime, p.UserTime))
        .collect::<Option<_>>()
        .map_or(TicksRead::Failed, TicksRead::Ticks)
}

/// Kernel time includes idle time, as in `cpu.rs`.
fn ticks(idle: i64, kernel: i64, user: i64) -> Option<CpuTicks> {
    let idle = u64::try_from(idle).ok()?;
    Some(CpuTicks {
        user: u64::try_from(user).ok()?,
        system: u64::try_from(kernel).ok()?.checked_sub(idle)?,
        idle,
        nice: 0,
    })
}

/// The kind of every logical processor's core, in processor order, or `None`
/// if Windows does not say.
pub fn read_kinds() -> Option<Vec<CoreKind>> {
    if !one_group() {
        return None;
    }
    let sets = cpu_sets(&cpu_set_records()?)?;
    let uniform = sets
        .windows(2)
        .all(|w| w[0].efficiency_class == w[1].efficiency_class);
    let amd_types = uniform.then(|| amd::kinds(sets.len())).flatten();
    let mut kinds = amd_types.unwrap_or_else(|| cpu_set_kinds(&sets));
    // Only AMD stacks cache; a big L3 on another CPU means nothing.
    if amd::is_amd() {
        mark_stacked_cache(&mut kinds, &l3_caches());
    }
    Some(kinds)
}

/// The L3 caches of the one processor group; empty if Windows does not say.
fn l3_caches() -> Vec<SharedCache> {
    let mut length = 0u32;
    // SAFETY: a null buffer of length 0 asks for the length.
    unsafe {
        GetLogicalProcessorInformationEx(RelationCache, std::ptr::null_mut(), &mut length);
    }
    let mut buffer = vec![0u64; (length as usize).div_ceil(size_of::<u64>())];
    length = (buffer.len() * size_of::<u64>()) as u32;
    // SAFETY: an aligned buffer of `length` bytes.
    let ok = unsafe {
        GetLogicalProcessorInformationEx(RelationCache, buffer.as_mut_ptr().cast(), &mut length)
    };
    if ok == 0 {
        return Vec::new();
    }
    let bytes: Vec<u8> = buffer
        .iter()
        .flat_map(|word| word.to_ne_bytes())
        .take(length as usize)
        .collect();
    parse_l3(&bytes)
}

/// The level 3 caches in `GetLogicalProcessorInformationEx` records: a
/// relationship, the record's size, then the cache with its first group mask.
fn parse_l3(mut records: &[u8]) -> Vec<SharedCache> {
    const HEADER: usize = 8;
    let word = |r: &[u8], at: usize| Some(u32::from_ne_bytes(r.get(at..at + 4)?.try_into().ok()?));
    let mut found = Vec::new();
    while let (Some(relationship), Some(size)) = (word(records, 0), word(records, 4)) {
        let size = size as usize;
        if size < HEADER || size > records.len() {
            break;
        }
        if relationship == RelationCache as u32 && size >= HEADER + size_of::<CACHE_RELATIONSHIP>()
        {
            // SAFETY: the record holds the whole structure (checked above),
            // which is plain integers; the read is unaligned-safe.
            let cache = unsafe {
                records[HEADER..]
                    .as_ptr()
                    .cast::<CACHE_RELATIONSHIP>()
                    .read_unaligned()
            };
            if cache.Level == 3 {
                found.push(SharedCache {
                    bytes: cache.CacheSize,
                    // SAFETY: both variants of the union start with this mask.
                    processors: unsafe { cache.Anonymous.GroupMask.Mask } as u64,
                });
            }
        }
        records = &records[size..];
    }
    found
}

/// The raw variable-size records, in a buffer aligned for them.
fn cpu_set_records() -> Option<Vec<u8>> {
    let mut length = 0u32;
    // SAFETY: a null buffer of length 0 asks for the length; a null process
    // handle is allowed.
    unsafe {
        GetSystemCpuSetInformation(
            std::ptr::null_mut(),
            0,
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if length == 0 {
        return None;
    }
    let mut buffer = vec![0u64; (length as usize).div_ceil(size_of::<u64>())];
    let size = (buffer.len() * size_of::<u64>()) as u32;
    // SAFETY: an aligned buffer of `size` bytes and a valid out pointer.
    let ok = unsafe {
        GetSystemCpuSetInformation(
            buffer.as_mut_ptr().cast::<SYSTEM_CPU_SET_INFORMATION>(),
            size,
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 || length > size {
        return None;
    }
    Some(
        buffer
            .iter()
            .flat_map(|word| word.to_ne_bytes())
            .take(length as usize)
            .collect(),
    )
}

/// The CPU sets of one processor group, ordered by processor index. `None`
/// unless there is exactly one for each index from 0.
fn cpu_sets(mut records: &[u8]) -> Option<Vec<CpuSet>> {
    let mut found = Vec::new();
    while !records.is_empty() {
        // Each record starts with its own size.
        let size = u32::from_ne_bytes(records.get(..4)?.try_into().ok()?) as usize;
        if size < 8 || size > records.len() {
            return None;
        }
        let kind = i32::from_ne_bytes(records.get(4..8)?.try_into().ok()?);
        if kind == CpuSetInformation {
            if size < size_of::<SYSTEM_CPU_SET_INFORMATION>() {
                return None;
            }
            // SAFETY: the record holds at least the whole structure (checked
            // above), which is plain integers; the read is unaligned-safe.
            let set = unsafe {
                records
                    .as_ptr()
                    .cast::<SYSTEM_CPU_SET_INFORMATION>()
                    .read_unaligned()
                    .Anonymous
                    .CpuSet
            };
            found.push((
                set.LogicalProcessorIndex,
                CpuSet {
                    efficiency_class: set.EfficiencyClass,
                    last_level_cache: set.LastLevelCacheIndex,
                },
            ));
        }
        records = &records[size..];
    }
    found.sort_unstable_by_key(|&(index, _)| index);
    let complete = !found.is_empty()
        && found
            .iter()
            .enumerate()
            .all(|(i, &(index, _))| i == usize::from(index));
    complete.then(|| found.into_iter().map(|(_, set)| set).collect())
}

/// AMD's extended CPU topology leaf: it describes the processor it is read on,
/// so a short-lived thread visits each one.
#[cfg(target_arch = "x86_64")]
mod amd {
    use metrics::cores::{amd_heterogeneous, amd_kinds, CoreKind};
    use std::arch::x86_64::{__cpuid, __cpuid_count};
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};

    const TOPOLOGY_LEAF: u32 = 0x8000_0026;

    pub(super) fn is_amd() -> bool {
        let vendor = __cpuid(0);
        let name = [vendor.ebx, vendor.edx, vendor.ecx].map(u32::to_le_bytes);
        name.as_flattened() == b"AuthenticAMD"
    }

    /// Kinds of `count` processors of the one processor group, or `None` when
    /// this is not an AMD CPU that reports heterogeneous cores.
    pub(super) fn kinds(count: usize) -> Option<Vec<CoreKind>> {
        if !is_amd() || __cpuid(0x8000_0000).eax < TOPOLOGY_LEAF || count > usize::BITS as usize {
            return None;
        }
        // Its affinity ends with it.
        let visit = std::thread::Builder::new().spawn(move || {
            let mut registers = Vec::with_capacity(count);
            for processor in 0..count {
                // SAFETY: the pseudo handle of this thread and a mask of one
                // processor; 0 means it was refused.
                if unsafe { SetThreadAffinityMask(GetCurrentThread(), 1 << processor) } == 0 {
                    return None;
                }
                let leaf = __cpuid_count(TOPOLOGY_LEAF, 0);
                registers.push((leaf.eax, leaf.ebx));
                if !amd_heterogeneous(registers[0].0) {
                    break;
                }
            }
            amd_kinds(&registers)
        });
        visit.ok()?.join().ok()?
    }
}

#[cfg(not(target_arch = "x86_64"))]
mod amd {
    pub(super) fn is_amd() -> bool {
        false
    }
    pub(super) fn kinds(_count: usize) -> Option<Vec<metrics::cores::CoreKind>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record of `size` bytes as `GetSystemCpuSetInformation` lays it out.
    fn record(size: usize, index: u8, cache: u8, class: u8) -> Vec<u8> {
        let mut r = vec![0u8; size];
        r[..4].copy_from_slice(&(size as u32).to_ne_bytes());
        (r[14], r[16], r[18]) = (index, cache, class);
        r
    }

    fn set(efficiency_class: u8, last_level_cache: u8) -> CpuSet {
        CpuSet {
            efficiency_class,
            last_level_cache,
        }
    }

    #[test]
    fn records_are_walked_by_their_size_and_ordered_by_processor() {
        let records = [record(40, 1, 2, 3), record(32, 0, 4, 5)].concat();
        assert_eq!(cpu_sets(&records), Some(vec![set(5, 4), set(3, 2)]));
        assert_eq!(cpu_sets(&records[..50]), None, "a cut record");
        assert_eq!(cpu_sets(&record(32, 1, 0, 0)), None, "index 0 missing");
        let mut short = record(32, 0, 0, 0)[..16].to_vec();
        short[..4].copy_from_slice(&16u32.to_ne_bytes());
        assert_eq!(cpu_sets(&short), None, "too short");
        assert_eq!(cpu_sets(&[0; 8]), None, "a zero size never loops");
        assert_eq!(cpu_sets(&[]), None);
    }

    #[test]
    fn only_level_3_caches_are_read_and_a_cut_record_ends_the_list() {
        let cache = |level: u8, bytes: u32, mask: u64| {
            let mut r = vec![0u8; 8 + size_of::<CACHE_RELATIONSHIP>()];
            let size = r.len() as u32;
            r[..4].copy_from_slice(&(RelationCache as u32).to_ne_bytes());
            r[4..8].copy_from_slice(&size.to_ne_bytes());
            r[8] = level;
            r[12..16].copy_from_slice(&bytes.to_ne_bytes());
            r[40..48].copy_from_slice(&mask.to_ne_bytes());
            r
        };
        let records = [cache(2, 1, 1), cache(3, 96 << 20, 0xff)].concat();
        let l3 = SharedCache {
            bytes: 96 << 20,
            processors: 0xff,
        };
        assert_eq!(parse_l3(&records), [l3]);
        assert_eq!(parse_l3(&records[..records.len() - 1]), []);
        assert_eq!(parse_l3(&[0; 16]), [], "a zero size never loops");
    }

    #[test]
    fn idle_is_taken_out_of_kernel_time() {
        let t = ticks(70, 90, 10).unwrap();
        assert_eq!((t.user, t.system, t.idle, t.nice), (10, 20, 70, 0));
        assert!(ticks(91, 90, 10).is_none());
        assert!(ticks(-1, 90, 10).is_none());
    }

    #[test]
    fn the_system_reports_every_processor_and_its_kind() {
        let count = std::thread::available_parallelism().unwrap().get();
        if !one_group() {
            assert_eq!(read_ticks(), TicksRead::Unsupported);
            return;
        }
        let TicksRead::Ticks(first) = read_ticks() else {
            panic!("NtQuerySystemInformation");
        };
        assert_eq!(first.len(), count);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let TicksRead::Ticks(second) = read_ticks() else {
            panic!("NtQuerySystemInformation");
        };
        let total = |t: &[CpuTicks]| t.iter().map(|t| t.user + t.system + t.idle).sum::<u64>();
        assert!(total(&second) > total(&first));
        assert_eq!(read_kinds().expect("CPU sets").len(), count);
    }
}
