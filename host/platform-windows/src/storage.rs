// SPDX-License-Identifier: GPL-3.0-only

//! Capacity is `GetDiskFreeSpaceExW` on the volume that holds the Windows
//! directory: total size and the bytes available to this user. I/O is
//! `IOCTL_DISK_PERFORMANCE` ("BytesRead" and "BytesWritten") of every
//! physical disk, internal and external, except those on a virtual bus (a
//! mounted disk image, or a Storage Spaces disk), whose traffic is already
//! counted on the disks below. A disk is opened with no access rights, so no
//! elevation is needed, and closed again after each read; the counters are
//! cumulative and do not depend on a handle staying open.

use metrics::storage::{DiskCounters, StorageCapacityReading};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{
    BusTypeFileBackedVirtual, BusTypeSpaces, BusTypeVirtual, CreateFileW, GetDiskFreeSpaceExW,
    GetVolumePathNameW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, STORAGE_BUS_TYPE,
};
use windows_sys::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE,
    IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY,
};
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows_sys::Win32::System::IO::DeviceIoControl;

/// Disk numbers asked about each second. A removed disk leaves a gap, so every
/// number is tried.
const MAX_DISKS: u32 = 32;

/// Room for a path: `MAX_PATH` and its NUL.
const PATH_UNITS: usize = 261;

/// Room for a device descriptor and the strings that follow it.
const DESCRIPTOR_WORDS: usize = 128;

/// The root of the volume Windows is installed on, NUL-terminated.
fn system_volume() -> Option<[u16; PATH_UNITS]> {
    let mut directory = [0u16; PATH_UNITS];
    // SAFETY: the buffer's length is passed with it.
    let length =
        unsafe { GetSystemWindowsDirectoryW(directory.as_mut_ptr(), directory.len() as u32) };
    // A result that does not fit is the size needed.
    if length == 0 || length as usize >= directory.len() {
        return None;
    }
    let mut volume = [0u16; PATH_UNITS];
    // SAFETY: `directory` is NUL-terminated and `volume`'s length is passed.
    let found =
        unsafe { GetVolumePathNameW(directory.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) };
    (found != 0).then_some(volume)
}

/// Capacity of the system volume.
pub fn read_capacity() -> Option<StorageCapacityReading> {
    let volume = system_volume()?;
    let (mut available, mut total) = (0u64, 0u64);
    // SAFETY: a NUL-terminated path and valid out pointers; the third is not
    // wanted.
    let status = unsafe {
        GetDiskFreeSpaceExW(
            volume.as_ptr(),
            &mut available,
            &mut total,
            std::ptr::null_mut(),
        )
    };
    // Available above total (or a zero total) is a broken read, not "0 used".
    (status != 0 && total > 0 && available <= total).then_some(StorageCapacityReading {
        total_bytes: total,
        available_bytes: available,
    })
}

/// Opens `\\.\PhysicalDriveN` for queries only.
fn open_disk(number: u32) -> Option<OwnedHandle> {
    let path: Vec<u16> = format!(r"\\.\PhysicalDrive{number}")
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: a NUL-terminated path; no security attributes or template.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: a new handle that nothing else owns.
    (handle != INVALID_HANDLE_VALUE).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// Which disk this is and what it is attached to.
struct Device {
    bus: STORAGE_BUS_TYPE,
    /// A hash of the vendor, product and serial number. The serial number
    /// itself is not kept, so it cannot reach a log.
    identity: u64,
}

fn device(disk: &OwnedHandle) -> Option<Device> {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    // `u64` words, for the alignment of the descriptor.
    let mut buffer = [0u64; DESCRIPTOR_WORDS];
    let mut returned = 0u32;
    // SAFETY: the input is the query and its size, the output buffer and its
    // size; the call is synchronous.
    let status = unsafe {
        DeviceIoControl(
            disk.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&query as *const STORAGE_PROPERTY_QUERY).cast(),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(&buffer) as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    let returned = returned as usize;
    // Everything up to and including the bus type has to be there.
    let header = std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType)
        + std::mem::size_of::<STORAGE_BUS_TYPE>();
    if status == 0 || returned < header || returned > std::mem::size_of_val(&buffer) {
        return None;
    }
    // SAFETY: the buffer is aligned, zeroed and larger than the descriptor,
    // and every field is an integer or a byte.
    let descriptor = unsafe { &*buffer.as_ptr().cast::<STORAGE_DEVICE_DESCRIPTOR>() };
    // SAFETY: `returned` is no more than the buffer's size.
    let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), returned) };
    let mut hasher = DefaultHasher::new();
    for offset in [
        descriptor.VendorIdOffset,
        descriptor.ProductIdOffset,
        descriptor.SerialNumberOffset,
    ] {
        text_at(bytes, offset).hash(&mut hasher);
    }
    Some(Device {
        bus: descriptor.BusType,
        identity: hasher.finish(),
    })
}

/// The NUL-terminated string at `offset` of a descriptor; empty when the disk
/// has none (offset 0, or all ones) or the offset is out of range.
fn text_at(bytes: &[u8], offset: u32) -> &[u8] {
    let rest = match offset {
        0 => None,
        _ => bytes.get(offset as usize..),
    };
    rest.and_then(|r| r.split(|&b| b == 0).next())
        .unwrap_or(&[])
}

fn is_virtual(bus: STORAGE_BUS_TYPE) -> bool {
    [BusTypeVirtual, BusTypeFileBackedVirtual, BusTypeSpaces].contains(&bus)
}

fn counters(disk: &OwnedHandle) -> Option<DiskCounters> {
    // SAFETY: the struct is integers, for which zero is valid.
    let mut performance: DISK_PERFORMANCE = unsafe { std::mem::zeroed() };
    let mut returned = 0u32;
    // SAFETY: no input; the output is the struct and its size; the call is
    // synchronous.
    let status = unsafe {
        DeviceIoControl(
            disk.as_raw_handle(),
            IOCTL_DISK_PERFORMANCE,
            std::ptr::null(),
            0,
            (&mut performance as *mut DISK_PERFORMANCE).cast(),
            std::mem::size_of::<DISK_PERFORMANCE>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if status == 0 || (returned as usize) < std::mem::size_of::<DISK_PERFORMANCE>() {
        return None;
    }
    Some(DiskCounters {
        read_bytes: u64::try_from(performance.BytesRead).ok()?,
        write_bytes: u64::try_from(performance.BytesWritten).ok()?,
    })
}

/// The counters of every physical disk, each keyed by its disk number and a
/// hash of what it says it is, so a different disk under the same number is a
/// new one. `None` when no disk can be opened.
pub fn physical_disk_counters() -> Option<Vec<(String, DiskCounters)>> {
    let mut opened = false;
    let mut disks = Vec::new();
    for number in 0..MAX_DISKS {
        let Some(disk) = open_disk(number) else {
            continue;
        };
        opened = true;
        let Some(device) = device(&disk).filter(|d| !is_virtual(d.bus)) else {
            continue;
        };
        if let Some(counters) = counters(&disk) {
            disks.push((format!("{number}-{:016x}", device.identity), counters));
        }
    }
    opened.then_some(disks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Storage::FileSystem::{BusTypeNvme, BusTypeSata, BusTypeUsb};

    #[test]
    fn virtual_buses_are_left_out() {
        for bus in [BusTypeVirtual, BusTypeFileBackedVirtual, BusTypeSpaces] {
            assert!(is_virtual(bus), "{bus}");
        }
        for bus in [BusTypeNvme, BusTypeSata, BusTypeUsb] {
            assert!(!is_virtual(bus), "{bus}");
        }
    }

    #[test]
    fn descriptor_strings_stay_inside_the_descriptor() {
        let bytes = b"xxab\0cd";
        assert_eq!(text_at(bytes, 2), b"ab");
        assert_eq!(text_at(bytes, 5), b"cd", "no NUL before the end");
        for none in [0, 7, 100, u32::MAX] {
            assert_eq!(text_at(bytes, none), b"", "{none}");
        }
    }

    #[test]
    fn the_real_system_volume_reports_plausible_capacity() {
        let capacity = read_capacity().expect("GetDiskFreeSpaceExW");
        eprintln!("real capacity: {capacity:?}");
        assert!(capacity.total_bytes >= 1 << 30, "{capacity:?}");
        assert!(capacity.available_bytes <= capacity.total_bytes);
    }

    #[test]
    fn the_real_disks_report_counters_that_never_go_back() {
        let started = std::time::Instant::now();
        let first = physical_disk_counters();
        let elapsed = started.elapsed();
        let second = physical_disk_counters();
        eprintln!("real disks in {elapsed:?}: {first:?}");
        // A virtual machine may show only virtual disks, or refuse the
        // counters; what is listed has to behave.
        let (Some(first), Some(second)) = (first, second) else {
            return;
        };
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
