// SPDX-License-Identifier: GPL-3.0-only

//! Per-processor ticks from Mach `host_processor_info`, and core kinds from
//! the IORegistry's `cpuN` nodes (Apple Silicon's `cluster-type`).

use crate::cf::{self, Cf, CfRef};
use metrics::cores::{cluster_kinds, CoreKind, TicksRead, MAX_PROCESSORS};
use metrics::CpuTicks;
use std::ffi::{c_char, c_void, CStr};
use std::os::raw::{c_int, c_uint};

const PROCESSOR_CPU_LOAD_INFO: c_int = 2;
/// Integers per processor: user, system, idle, nice.
const CPU_STATE_MAX: usize = 4;

extern "C" {
    static mach_task_self_: c_uint;
    fn host_processor_info(
        host: c_uint,
        flavor: c_int,
        processors: *mut c_uint,
        info: *mut *mut c_int,
        count: *mut c_uint,
    ) -> c_int;
    fn vm_deallocate(task: c_uint, address: usize, size: usize) -> c_int;
    fn sysctlbyname(
        name: *const c_char,
        old: *mut c_void,
        old_len: *mut usize,
        new: *mut c_void,
        new_len: usize,
    ) -> c_int;
}

/// The array `host_processor_info` allocates in this task, freed on drop.
struct InfoArray {
    info: *mut c_int,
    count: c_uint,
}

impl Drop for InfoArray {
    fn drop(&mut self) {
        // SAFETY: the region the kernel allocated, `count` integers long,
        // freed once; `mach_task_self_` is this task's port.
        unsafe {
            vm_deallocate(
                mach_task_self_,
                self.info as usize,
                self.count as usize * std::mem::size_of::<c_int>(),
            )
        };
    }
}

/// Cumulative ticks of every logical processor.
pub fn read_ticks() -> TicksRead {
    processor_ticks().map_or(TicksRead::Failed, TicksRead::Ticks)
}

fn processor_ticks() -> Option<Vec<CpuTicks>> {
    let mut processors: c_uint = 0;
    let mut info: *mut c_int = std::ptr::null_mut();
    let mut count: c_uint = 0;
    // SAFETY: three valid out pointers; the host port is held for the process.
    let status = unsafe {
        host_processor_info(
            crate::mach::host(),
            PROCESSOR_CPU_LOAD_INFO,
            &mut processors,
            &mut info,
            &mut count,
        )
    };
    if status != 0 || info.is_null() {
        return None;
    }
    let array = InfoArray { info, count };
    if count as usize != processors as usize * CPU_STATE_MAX {
        return None;
    }
    // SAFETY: the kernel returned `count` integers, alive until `array` drops.
    let values = unsafe { std::slice::from_raw_parts(array.info, count as usize) };
    let ticks = values
        .chunks_exact(CPU_STATE_MAX)
        .map(|v| CpuTicks {
            user: u64::from(v[0] as u32),
            system: u64::from(v[1] as u32),
            idle: u64::from(v[2] as u32),
            nice: u64::from(v[3] as u32),
        })
        .collect();
    Some(ticks)
}

type IoObject = c_uint;

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IORegistryEntryFromPath(main_port: c_uint, path: *const c_char) -> IoObject;
    fn IORegistryEntryGetChildIterator(
        entry: IoObject,
        plane: *const c_char,
        iterator: *mut IoObject,
    ) -> c_int;
    fn IORegistryEntryGetName(entry: IoObject, name: *mut c_char) -> c_int;
    fn IOIteratorNext(iterator: IoObject) -> IoObject;
    fn IOObjectRelease(object: IoObject) -> c_int;
    fn IORegistryEntryCreateCFProperty(
        entry: IoObject,
        key: CfRef,
        alloc: CfRef,
        options: u32,
    ) -> CfRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFGetTypeID(object: CfRef) -> usize;
    fn CFDataGetTypeID() -> usize;
    fn CFDataGetLength(data: CfRef) -> isize;
    fn CFDataGetBytePtr(data: CfRef) -> *const c_void;
}

/// An owned IOKit object, released on drop.
struct Io(IoObject);

impl Io {
    fn new(object: IoObject) -> Option<Io> {
        (object != 0).then_some(Io(object))
    }
}

impl Drop for Io {
    fn drop(&mut self) {
        // SAFETY: a non-zero object this wrapper owns, released once.
        unsafe { IOObjectRelease(self.0) };
    }
}

fn property(entry: &Io, key: &CStr) -> Option<Cf> {
    let key = cf::string(key)?;
    // SAFETY: a live entry and key; the result is a +1 reference or null.
    unsafe {
        Cf::owned(IORegistryEntryCreateCFProperty(
            entry.0,
            key.get(),
            std::ptr::null(),
            0,
        ))
    }
}

/// The first byte of a CFData property.
fn first_byte(value: &Cf) -> Option<u8> {
    // SAFETY: a live reference; its type is checked before the data calls,
    // and the byte is read only when there is one.
    unsafe {
        if CFGetTypeID(value.get()) != CFDataGetTypeID() || CFDataGetLength(value.get()) < 1 {
            return None;
        }
        Some(*CFDataGetBytePtr(value.get()).cast::<u8>())
    }
}

/// The N of a node named `cpuN`.
fn node_index(entry: &Io) -> Option<usize> {
    // `io_name_t` is 128 bytes.
    let mut name = [0 as c_char; 128];
    // SAFETY: the buffer has the size the call writes into.
    if unsafe { IORegistryEntryGetName(entry.0, name.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: NUL-terminated on success.
    let name = unsafe { CStr::from_ptr(name.as_ptr()) }.to_str().ok()?;
    name.strip_prefix("cpu")?.parse().ok()
}

/// `logical-cpu-id`, a number or little-endian data, else the node name's N.
fn processor_index(entry: &Io) -> Option<usize> {
    let id = property(entry, c"logical-cpu-id").and_then(|value| {
        if let Some(n) = cf::i64_value(value.get()) {
            return usize::try_from(n).ok();
        }
        // Higher bytes are zero for any index this group can carry.
        first_byte(&value).map(usize::from)
    });
    id.or_else(|| node_index(entry))
}

/// The kind of every logical processor's core, by processor index, or `None`
/// when the registry does not say it for each (an Intel Mac, a virtual
/// machine).
pub fn read_kinds() -> Option<Vec<CoreKind>> {
    // SAFETY: a NUL-terminated path; port 0 is the default main port.
    let cpus = Io::new(unsafe { IORegistryEntryFromPath(0, c"IODeviceTree:/cpus".as_ptr()) })?;
    let mut iterator = 0;
    // SAFETY: a live entry, a plane name and a valid out pointer.
    if unsafe { IORegistryEntryGetChildIterator(cpus.0, c"IODeviceTree".as_ptr(), &mut iterator) }
        != 0
    {
        return None;
    }
    let iterator = Io::new(iterator)?;
    let mut found: Vec<(usize, u8)> = Vec::new();
    // SAFETY: a live iterator; each object it returns is owned by `Io`.
    while let Some(entry) = Io::new(unsafe { IOIteratorNext(iterator.0) }) {
        let letter = first_byte(&property(&entry, c"cluster-type")?)?;
        found.push((processor_index(&entry)?, letter));
        if found.len() > MAX_PROCESSORS {
            return None;
        }
    }
    found.sort_unstable_by_key(|&(index, _)| index);
    if found.is_empty() || found.iter().enumerate().any(|(i, &(index, _))| i != index) {
        return None;
    }
    let letters: Vec<u8> = found.iter().map(|&(_, letter)| letter).collect();
    cluster_kinds(&letters, &level_names())
}

/// `hw.perflevelN.name` for each performance level, fastest first.
fn level_names() -> Vec<String> {
    [
        c"hw.perflevel0.name",
        c"hw.perflevel1.name",
        c"hw.perflevel2.name",
    ]
    .iter()
    .map_while(|name| sysctl_text(name))
    .collect()
}

fn sysctl_text(name: &CStr) -> Option<String> {
    let mut text = [0u8; 64];
    let mut length = text.len();
    // SAFETY: a NUL-terminated name, a buffer of `length` bytes and no new
    // value.
    let status = unsafe {
        sysctlbyname(
            name.as_ptr(),
            text.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return None;
    }
    let text = CStr::from_bytes_until_nul(text.get(..length)?).ok()?;
    Some(text.to_str().ok()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mach_reports_ticks_for_every_processor() {
        let ticks = processor_ticks().expect("host_processor_info");
        assert_eq!(
            ticks.len(),
            std::thread::available_parallelism().unwrap().get()
        );
        assert!(ticks.iter().any(|t| t.user + t.system + t.idle > 0));
        // Kinds are absent in a virtual machine; when present, one each.
        if let Some(kinds) = read_kinds() {
            assert_eq!(kinds.len(), ticks.len());
        }
    }
}
