// SPDX-License-Identifier: GPL-3.0-only

//! Capacity is `statfs("/")`, the same volume-level figure Foundation reports;
//! on APFS it is the container's shared space, so volumes are never summed and
//! purgeable space is not counted as available. I/O is the public user-space
//! IOKit `IOBlockStorageDriver` `Statistics` dictionary ("Bytes (Read)" and
//! "Bytes (Write)") of every block-storage driver, internal and external,
//! except those on a virtual device (a mounted disk image, whose traffic is
//! already counted on the disk holding the image). APFS containers are not
//! block-storage drivers, so nothing is counted twice. No root, no dependency.

use crate::cf::{self, Cf, CfRef};
use metrics::storage::{physical_disk_name, whole_disk_name, DiskCounters, StorageCapacityReading};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};

/// What the real source resolved for `/`, for diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootDiskInfo {
    pub mounted_from: String,
    pub physical_disk: String,
    pub counters: DiskCounters,
}

type IoObject = u32;
const MAX_ANCESTOR_DEPTH: usize = 12;

#[repr(C)]
struct StatFs {
    f_bsize: u32,
    f_iosize: i32,
    f_blocks: u64,
    f_bfree: u64,
    f_bavail: u64,
    f_files: u64,
    f_ffree: u64,
    f_fsid: [i32; 2],
    f_owner: u32,
    f_type: u32,
    f_flags: u32,
    f_fssubtype: u32,
    f_fstypename: [c_char; 16],
    f_mntonname: [c_char; 1024],
    f_mntfromname: [c_char; 1024],
    f_flags_ext: u32,
    f_reserved: [u32; 7],
}

extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "statfs$INODE64")]
    fn statfs(path: *const c_char, buf: *mut StatFs) -> c_int;
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOBSDNameMatching(main_port: u32, options: u32, bsd_name: *const c_char) -> *mut c_void;
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IORegistryEntryGetRegistryEntryID(entry: IoObject, id: *mut u64) -> c_int;
    fn IOServiceGetMatchingServices(
        main_port: u32,
        matching: *mut c_void,
        existing: *mut IoObject,
    ) -> c_int;
    fn IOIteratorNext(iterator: IoObject) -> IoObject;
    fn IOObjectRelease(object: IoObject) -> c_int;
    fn IOObjectConformsTo(object: IoObject, class_name: *const c_char) -> u32;
    fn IORegistryEntryGetParentIterator(
        entry: IoObject,
        plane: *const c_char,
        iterator: *mut IoObject,
    ) -> c_int;
    fn IORegistryEntryCreateCFProperty(
        entry: IoObject,
        key: CfRef,
        allocator: CfRef,
        options: u32,
    ) -> CfRef;
}

/// An I/O Registry object released on drop.
struct Object(IoObject);
impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this wrapper and released once.
        unsafe { IOObjectRelease(self.0) };
    }
}

fn property(entry: IoObject, key: &CStr) -> Option<Cf> {
    let key = cf::string(key)?;
    // SAFETY: valid entry and key; the result is a +1 reference or null.
    unsafe {
        Cf::owned(IORegistryEntryCreateCFProperty(
            entry,
            key.get(),
            std::ptr::null(),
            0,
        ))
    }
}

fn string_property(entry: IoObject, key: &CStr) -> Option<String> {
    cf::string_value::<128>(property(entry, key)?.get())
}

fn media_for(bsd_name: &str) -> Option<Object> {
    let name = CString::new(bsd_name).ok()?;
    let mut iterator = 0;
    // SAFETY: the matching dictionary is consumed by the call; the
    // iterator is released by `Object`.
    unsafe {
        let matching = IOBSDNameMatching(0, 0, name.as_ptr());
        if matching.is_null()
            || IOServiceGetMatchingServices(0, matching, &mut iterator) != 0
            || iterator == 0
        {
            return None;
        }
    }
    let iterator = Object(iterator);
    // SAFETY: a valid iterator.
    let first = unsafe { IOIteratorNext(iterator.0) };
    (first != 0).then(|| Object(first))
}

fn parents(entry: IoObject) -> Vec<Object> {
    let plane = c"IOService";
    let mut iterator = 0;
    // SAFETY: valid entry, NUL-terminated plane, valid out pointer.
    if unsafe { IORegistryEntryGetParentIterator(entry, plane.as_ptr(), &mut iterator) } != 0 {
        return Vec::new();
    }
    let iterator = Object(iterator);
    let mut found = Vec::new();
    loop {
        // SAFETY: a valid iterator.
        let next = unsafe { IOIteratorNext(iterator.0) };
        if next == 0 {
            return found;
        }
        found.push(Object(next));
    }
}

/// The nearest ancestor (breadth first) satisfying `wanted`.
fn nearest_ancestor(start: IoObject, wanted: &dyn Fn(IoObject) -> bool) -> Option<Object> {
    let mut level = parents(start);
    for _ in 0..MAX_ANCESTOR_DEPTH {
        if level.is_empty() {
            return None;
        }
        if let Some(i) = level.iter().position(|o| wanted(o.0)) {
            return Some(level.swap_remove(i));
        }
        level = level.iter().flat_map(|o| parents(o.0)).collect();
    }
    None
}

/// The BSD name of the partition an APFS container (or any whole disk) is
/// stored on: the nearest `IOMedia` ancestor that is on a different disk.
fn store_of(whole_disk: &str) -> Option<String> {
    let media = media_for(whole_disk)?;
    let found = nearest_ancestor(media.0, &|o| {
        string_property(o, c"BSD Name")
            .and_then(|n| whole_disk_name(&n).map(|w| w != whole_disk))
            .unwrap_or(false)
    })?;
    string_property(found.0, c"BSD Name")
}

fn driver_for(physical_disk: &str) -> Option<Object> {
    let media = media_for(physical_disk)?;
    nearest_ancestor(media.0, &|o| {
        // SAFETY: valid object, NUL-terminated class name.
        unsafe { IOObjectConformsTo(o, c"IOBlockStorageDriver".as_ptr()) != 0 }
    })
}

fn statistic(statistics: CfRef, key: &CStr) -> Option<u64> {
    let value = cf::i64_value(cf::dictionary_value(statistics, key)?)?;
    (value >= 0).then_some(value as u64)
}

fn read_statistics(driver: IoObject) -> Option<DiskCounters> {
    let statistics = property(driver, c"Statistics")?;
    if !cf::is_dictionary(statistics.get()) {
        return None;
    }
    Some(DiskCounters {
        read_bytes: statistic(statistics.get(), c"Bytes (Read)")?,
        write_bytes: statistic(statistics.get(), c"Bytes (Write)")?,
    })
}

fn root_statfs() -> Option<StatFs> {
    let mut buf = std::mem::MaybeUninit::<StatFs>::zeroed();
    // SAFETY: a valid path and a buffer of the platform's struct statfs.
    let status = unsafe { statfs(c"/".as_ptr(), buf.as_mut_ptr()) };
    // SAFETY: zero-initialised, and statfs filled it on success.
    (status == 0).then(|| unsafe { buf.assume_init() })
}

/// Capacity of the filesystem containing `/`.
pub fn read_capacity() -> Option<StorageCapacityReading> {
    let fs = root_statfs()?;
    let block = u64::from(fs.f_bsize);
    let total = fs.f_blocks.checked_mul(block)?;
    let available = fs.f_bavail.checked_mul(block)?;
    // Available above total (or a zero total) is a broken read, not "0 used".
    (total > 0 && available <= total).then_some(StorageCapacityReading {
        total_bytes: total,
        available_bytes: available,
    })
}

fn mounted_from() -> Option<String> {
    let fs = root_statfs()?;
    // SAFETY: the kernel NUL-terminates f_mntfromname.
    let name = unsafe { CStr::from_ptr(fs.f_mntfromname.as_ptr()) };
    Some(name.to_string_lossy().into_owned())
}

/// Resolves `/` to its physical whole disk and the block-storage driver.
fn resolve() -> Option<(String, String, Object)> {
    let from = mounted_from()?;
    let physical = physical_disk_name(&from, &store_of)?;
    let driver = driver_for(&physical)?;
    Some((from, physical, driver))
}

/// Resolves `/` once and reads its counters.
pub fn probe() -> Option<RootDiskInfo> {
    let (mounted_from, physical_disk, driver) = resolve()?;
    Some(RootDiskInfo {
        mounted_from,
        physical_disk,
        counters: read_statistics(driver.0)?,
    })
}

/// At most this many storage devices are read per second.
const MAX_DISKS: usize = 32;

/// Whether a block-storage driver sits on a virtual device (a mounted disk
/// image): its device's Protocol Characteristics say so.
fn is_virtual(driver: IoObject) -> bool {
    parents(driver).iter().any(|device| {
        let Some(characteristics) = property(device.0, c"Protocol Characteristics") else {
            return false;
        };
        if !cf::is_dictionary(characteristics.get()) {
            return false;
        }
        // A mounted disk image says "Virtual Interface" (verified with
        // `hdiutil attach`; its location is "File").
        cf::dictionary_value(characteristics.get(), c"Physical Interconnect")
            .and_then(cf::string_value::<64>)
            .as_deref()
            == Some("Virtual Interface")
    })
}

/// The counters of every physical block-storage driver, each keyed by its
/// I/O Registry entry ID (stable while the device is attached). `None` when
/// the drivers cannot be listed.
pub fn physical_disk_counters() -> Option<Vec<(String, DiskCounters)>> {
    let mut iterator = 0;
    // SAFETY: the matching dictionary is consumed by the call; the
    // iterator is released by `Object`.
    unsafe {
        let matching = IOServiceMatching(c"IOBlockStorageDriver".as_ptr());
        if matching.is_null()
            || IOServiceGetMatchingServices(0, matching, &mut iterator) != 0
            || iterator == 0
        {
            return None;
        }
    }
    let iterator = Object(iterator);
    let mut disks = Vec::new();
    loop {
        // SAFETY: a valid iterator.
        let next = unsafe { IOIteratorNext(iterator.0) };
        if next == 0 {
            break;
        }
        let driver = Object(next);
        if disks.len() >= MAX_DISKS || is_virtual(driver.0) {
            continue;
        }
        let mut id = 0u64;
        // SAFETY: a valid entry and out pointer.
        if unsafe { IORegistryEntryGetRegistryEntryID(driver.0, &mut id) } != 0 {
            continue;
        }
        if let Some(counters) = read_statistics(driver.0) {
            disks.push((format!("{id:x}"), counters));
        }
    }
    Some(disks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_real_root_reports_plausible_capacity() {
        let capacity = read_capacity().expect("statfs on /");
        assert!(capacity.total_bytes >= 1 << 30, "{capacity:?}");
        assert!(capacity.available_bytes <= capacity.total_bytes);
    }

    #[test]
    fn the_real_io_source_resolves_root_to_a_physical_driver() {
        let info = probe().expect("IOKit IOBlockStorageDriver statistics for /");
        println!("storage probe: {info:?}");
        println!("storage capacity: {:?}", read_capacity());
        assert!(info.mounted_from.starts_with("/dev/disk"), "{info:?}");
        assert!(metrics::storage::whole_disk_name(&info.physical_disk).is_some());
        // Every physical disk is listed, the root's among them, and counters
        // never go backwards between reads.
        let first = physical_disk_counters().expect("block-storage drivers");
        let second = physical_disk_counters().expect("block-storage drivers");
        println!("physical disks: {}", first.len());
        assert!(!first.is_empty());
        for (device, before) in &first {
            if let Some((_, after)) = second.iter().find(|(d, _)| d == device) {
                assert!(
                    after.read_bytes >= before.read_bytes
                        && after.write_bytes >= before.write_bytes
                );
            }
        }
    }
}
