// SPDX-License-Identifier: GPL-3.0-only

//! CPU package and GPU power draw on Windows (W11), used only when the host
//! has no battery:
//! - CPU package power from the Windows PDH `Energy Meter` counter set
//!   (`\Energy Meter(*)\Power`), added via `PdhAddEnglishCounterW` so
//!   localized Windows works. Only `RAPL_Package*_PKG` instances are summed
//!   (never `_Total` and never per-core counters). The first sample and the
//!   first sample after sleep/wake establish a baseline and report
//!   `TemporarilyUnavailable`, never 0 W or an average across sleep.
//! - GPU power from `nvml.dll`, loaded at run time strictly from System32
//!   (`LoadLibraryExW` with `LOAD_LIBRARY_SEARCH_SYSTEM32`), summing all
//!   NVIDIA GPUs. Missing `nvml.dll` or zero NVIDIA GPUs is `Absent`, never
//!   an error and never 0 W.
//!
//! Callers run [`PowerSource`] on a single background thread so `collect`
//! never blocks on PDH or the GPU driver. Both handles are released in `Drop`.

use std::ffi::c_void;
use std::ptr;

use metrics::battery::{
    is_rapl_package_instance, sum_gpu_power, sum_package_power, GpuPowerError, PdhItemError,
    PowerReading,
};
use metrics::{MetricAvailability, MetricSample};
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
};

pub const POWER_SUPPORTED: bool = true;

// PDH status codes from `<pdhmsg.h>` (unsigned 32-bit values).
const PDH_VALID_DATA: u32 = 0x0000_0000;
const PDH_NEW_DATA: u32 = 0x0000_0001;
const PDH_CSTATUS_NO_OBJECT: u32 = 0xC000_0BB8;
const PDH_CSTATUS_NO_COUNTER: u32 = 0xC000_0BB9;
const PDH_CSTATUS_INVALID_DATA: u32 = 0xC000_0BBA;
const PDH_CSTATUS_NO_INSTANCE: u32 = 0x8000_07D1;
const PDH_MORE_DATA: u32 = 0x8000_07D2;
const PDH_NO_DATA: u32 = 0x8000_07D5;
const PDH_CALC_NEGATIVE_DENOMINATOR: u32 = 0x8000_07D6;
const PDH_CALC_NEGATIVE_TIMEBASE: u32 = 0x8000_07D7;
const PDH_CALC_NEGATIVE_VALUE: u32 = 0x8000_07D8;
const PDH_INVALID_DATA: u32 = 0xC000_0BC6;

/// Cap on the buffer allocated for `PdhGetFormattedCounterArrayW`.
const MAX_PDH_BUFFER_BYTES: usize = 256 * 1024;

// NVML return codes from `nvml.h`.
const NVML_SUCCESS: u32 = 0;
const NVML_ERROR_NOT_SUPPORTED: u32 = 3;
const NVML_ERROR_NO_PERMISSION: u32 = 4;
const NVML_ERROR_DRIVER_NOT_LOADED: u32 = 9;
const NVML_ERROR_LIBRARY_NOT_FOUND: u32 = 12;

/// Hard bound on the number of NVIDIA GPUs summed per read.
const MAX_GPUS: u32 = 64;

/// Failed reads in a row (about a minute) before a source is opened again. A
/// driver update or restart invalidates an open session for good, and at
/// sign-in the driver may not be ready yet.
const REOPEN_AFTER_READS: u32 = 60;

enum PdhState {
    Unsupported,
    Failed,
    Active {
        query: PDH_HQUERY,
        counter: PDH_HCOUNTER,
        has_baseline: bool,
    },
}

struct PdhCpuPower {
    state: PdhState,
}

// SAFETY: `PdhCpuPower` exclusively owns its `PDH_HQUERY`/`PDH_HCOUNTER`
// handles, uses them only on the owning worker thread, and closes them on drop.
unsafe impl Send for PdhCpuPower {}

impl Drop for PdhCpuPower {
    fn drop(&mut self) {
        if let PdhState::Active { query, .. } = self.state {
            // SAFETY: `query` was opened by `PdhOpenQueryW` and has not been closed.
            unsafe {
                PdhCloseQuery(query);
            }
        }
    }
}

impl PdhCpuPower {
    fn new() -> Self {
        let mut query: PDH_HQUERY = ptr::null_mut();
        // SAFETY: valid out pointer for a new real-time query.
        if unsafe { PdhOpenQueryW(ptr::null(), 0, &mut query) } != PDH_VALID_DATA || query.is_null()
        {
            return Self {
                state: PdhState::Failed,
            };
        }
        let path: Vec<u16> = "\\Energy Meter(*)\\Power\0".encode_utf16().collect();
        let mut counter: PDH_HCOUNTER = ptr::null_mut();
        // SAFETY: `query` is open, `path` is NUL-terminated UTF-16, `counter` is a valid out pointer.
        let status = unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) };
        if status == PDH_VALID_DATA && !counter.is_null() {
            return Self {
                state: PdhState::Active {
                    query,
                    counter,
                    has_baseline: false,
                },
            };
        }
        // SAFETY: closing the query on any error path avoids leaking the handle.
        unsafe {
            PdhCloseQuery(query);
        }
        let state = match status {
            PDH_CSTATUS_NO_OBJECT | PDH_CSTATUS_NO_COUNTER | PDH_CSTATUS_NO_INSTANCE => {
                PdhState::Unsupported
            }
            _ => PdhState::Failed,
        };
        Self { state }
    }

    fn on_wake(&mut self) {
        if let PdhState::Active { has_baseline, .. } = &mut self.state {
            *has_baseline = false;
        }
    }

    fn read(&mut self) -> MetricSample<u32> {
        let PdhState::Active {
            query,
            counter,
            has_baseline,
        } = &mut self.state
        else {
            return match self.state {
                PdhState::Unsupported => MetricSample::unavailable(MetricAvailability::Unsupported),
                _ => MetricSample::unavailable(MetricAvailability::Error),
            };
        };

        // SAFETY: `query` is open and owned exclusively by `self`.
        let collect_status = unsafe { PdhCollectQueryData(*query) };
        if collect_status == PDH_NO_DATA {
            *has_baseline = false;
            return MetricSample::unavailable(MetricAvailability::TemporarilyUnavailable);
        }
        if collect_status != PDH_VALID_DATA {
            *has_baseline = false;
            return MetricSample::unavailable(MetricAvailability::Error);
        }

        if !*has_baseline {
            *has_baseline = true;
            // First sample (or first sample after wake) establishes the PDH
            // baseline and never reports a value. If the counter set exists
            // but exposes no RAPL package instances, report Unsupported right
            // away instead of waiting another second.
            if let Ok(items) = formatted_items(*counter) {
                if !items.is_empty()
                    && !items.iter().any(|(name, _)| is_rapl_package_instance(name))
                {
                    return MetricSample::unavailable(MetricAvailability::Unsupported);
                }
            }
            return MetricSample::unavailable(MetricAvailability::TemporarilyUnavailable);
        }

        let items = match formatted_items(*counter) {
            Ok(items) => items,
            Err(availability) => return MetricSample::unavailable(availability),
        };

        let borrowed: Vec<(&str, Result<f64, PdhItemError>)> = items
            .iter()
            .map(|(name, value)| (name.as_str(), *value))
            .collect();
        sum_package_power(&borrowed)
    }
}

type PdhItem = (String, Result<f64, PdhItemError>);

/// Reads all formatted items for a wildcard PDH counter into owned `(name, value)`
/// pairs. Bounded to [`MAX_PDH_BUFFER_BYTES`].
fn formatted_items(counter: PDH_HCOUNTER) -> Result<Vec<PdhItem>, MetricAvailability> {
    let mut buffer_size: u32 = 0;
    let mut item_count: u32 = 0;
    // SAFETY: sizing call with null output buffer.
    let mut status = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &mut buffer_size,
            &mut item_count,
            ptr::null_mut(),
        )
    };
    let mut buffer: Vec<u64>;
    for attempt in 0..2 {
        match status {
            PDH_NO_DATA
            | PDH_INVALID_DATA
            | PDH_CSTATUS_INVALID_DATA
            | PDH_CALC_NEGATIVE_DENOMINATOR
            | PDH_CALC_NEGATIVE_TIMEBASE
            | PDH_CALC_NEGATIVE_VALUE => {
                return Err(MetricAvailability::TemporarilyUnavailable);
            }
            PDH_CSTATUS_NO_INSTANCE => return Err(MetricAvailability::Unsupported),
            PDH_MORE_DATA => {}
            _ => return Err(MetricAvailability::Error),
        }
        let needed = buffer_size as usize;
        if needed == 0 || needed > MAX_PDH_BUFFER_BYTES {
            return Err(MetricAvailability::Error);
        }
        // `u64` words satisfy the alignment of `PDH_FMT_COUNTERVALUE_ITEM_W`.
        buffer = vec![0u64; needed.div_ceil(std::mem::size_of::<u64>())];
        let mut size = (buffer.len() * std::mem::size_of::<u64>()) as u32;
        item_count = 0;
        // SAFETY: `buffer` is aligned and at least `size` bytes long.
        status = unsafe {
            PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut item_count,
                buffer.as_mut_ptr().cast(),
            )
        };
        if status == PDH_VALID_DATA {
            let count = item_count as usize;
            let max_items = (size as usize) / std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if count > max_items {
                return Err(MetricAvailability::Error);
            }
            // SAFETY: `PdhGetFormattedCounterArrayW` filled `count` items at the
            // start of `buffer`, followed by their NUL-terminated names inside `buffer`.
            let slice = unsafe {
                std::slice::from_raw_parts(
                    buffer.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(),
                    count,
                )
            };
            let mut out = Vec::with_capacity(count);
            for item in slice {
                let name = wide_cstr(item.szName);
                let value = match item.FmtValue.CStatus {
                    PDH_VALID_DATA | PDH_NEW_DATA => {
                        // SAFETY: `PDH_FMT_DOUBLE` selects `doubleValue`.
                        Ok(unsafe { item.FmtValue.Anonymous.doubleValue })
                    }
                    PDH_INVALID_DATA
                    | PDH_CSTATUS_INVALID_DATA
                    | PDH_NO_DATA
                    | PDH_CALC_NEGATIVE_DENOMINATOR
                    | PDH_CALC_NEGATIVE_TIMEBASE
                    | PDH_CALC_NEGATIVE_VALUE => Err(PdhItemError::Transient),
                    _ => Err(PdhItemError::Error),
                };
                out.push((name, value));
            }
            return Ok(out);
        }
        if status == PDH_MORE_DATA && attempt == 0 {
            buffer_size = size;
            continue;
        }
        return Err(match status {
            PDH_NO_DATA
            | PDH_INVALID_DATA
            | PDH_CSTATUS_INVALID_DATA
            | PDH_CALC_NEGATIVE_DENOMINATOR
            | PDH_CALC_NEGATIVE_TIMEBASE
            | PDH_CALC_NEGATIVE_VALUE => MetricAvailability::TemporarilyUnavailable,
            PDH_CSTATUS_NO_INSTANCE => MetricAvailability::Unsupported,
            _ => MetricAvailability::Error,
        });
    }
    Err(MetricAvailability::Error)
}

fn wide_cstr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    // Cap at 1024 UTF-16 code units as a defensive bound.
    while len < 1024 {
        // SAFETY: `szName` points to a NUL-terminated string inside the PDH buffer.
        if unsafe { *ptr.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    // SAFETY: `len` code units up to the NUL terminator.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
}

type NvmlInitFn = unsafe extern "C" fn() -> u32;
type NvmlShutdownFn = unsafe extern "C" fn() -> u32;
type NvmlDeviceGetCountFn = unsafe extern "C" fn(*mut u32) -> u32;
type NvmlDeviceGetHandleFn = unsafe extern "C" fn(u32, *mut *mut c_void) -> u32;
type NvmlDeviceGetPowerFn = unsafe extern "C" fn(*mut c_void, *mut u32) -> u32;

struct NvmlApi {
    shutdown: NvmlShutdownFn,
    device_get_count: NvmlDeviceGetCountFn,
    device_get_handle: NvmlDeviceGetHandleFn,
    device_get_power_usage: NvmlDeviceGetPowerFn,
}

enum NvmlState {
    Absent,
    Unsupported,
    Failed,
    Active { module: HMODULE, api: NvmlApi },
}

struct NvmlGpuPower {
    state: NvmlState,
}

// SAFETY: `NvmlGpuPower` exclusively owns its loaded `HMODULE` and NVML
// session, uses them on the single worker thread, and releases them on drop.
unsafe impl Send for NvmlGpuPower {}

impl Drop for NvmlGpuPower {
    fn drop(&mut self) {
        if let NvmlState::Active { module, api } = &self.state {
            // SAFETY: `nvmlInit_v2` succeeded and `module` is valid until `FreeLibrary`.
            unsafe {
                (api.shutdown)();
                FreeLibrary(*module);
            }
        }
    }
}

/// Resolves a C-ABI symbol from `module`.
unsafe fn load_symbol<T: Copy>(module: HMODULE, name: &[u8]) -> Option<T> {
    debug_assert!(name.ends_with(b"\0"));
    let proc = GetProcAddress(module, name.as_ptr())?;
    // SAFETY: caller ensures `T` matches the exported C function signature.
    Some(std::mem::transmute_copy(&proc))
}

impl NvmlGpuPower {
    fn new() -> Self {
        let dll: Vec<u16> = "nvml.dll\0".encode_utf16().collect();
        // SAFETY: `LOAD_LIBRARY_SEARCH_SYSTEM32` restricts the search strictly
        // to System32, avoiding DLL hijacking from the working directory or PATH.
        let module =
            unsafe { LoadLibraryExW(dll.as_ptr(), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if module.is_null() {
            return Self {
                state: NvmlState::Absent,
            };
        }
        // SAFETY: all five symbols follow NVML's documented C ABI (`nvml.h`).
        let loaded = unsafe {
            (
                load_symbol::<NvmlInitFn>(module, b"nvmlInit_v2\0"),
                load_symbol::<NvmlShutdownFn>(module, b"nvmlShutdown\0"),
                load_symbol::<NvmlDeviceGetCountFn>(module, b"nvmlDeviceGetCount_v2\0"),
                load_symbol::<NvmlDeviceGetHandleFn>(module, b"nvmlDeviceGetHandleByIndex_v2\0"),
                load_symbol::<NvmlDeviceGetPowerFn>(module, b"nvmlDeviceGetPowerUsage\0"),
            )
        };
        let (
            Some(init),
            Some(shutdown),
            Some(device_get_count),
            Some(device_get_handle),
            Some(device_get_power_usage),
        ) = loaded
        else {
            // SAFETY: `module` was loaded above.
            unsafe {
                FreeLibrary(module);
            }
            return Self {
                state: NvmlState::Unsupported,
            };
        };
        // SAFETY: `nvmlInit_v2` takes no arguments.
        let status = unsafe { init() };
        if status == NVML_SUCCESS {
            return Self {
                state: NvmlState::Active {
                    module,
                    api: NvmlApi {
                        shutdown,
                        device_get_count,
                        device_get_handle,
                        device_get_power_usage,
                    },
                },
            };
        }
        // SAFETY: `nvmlInit_v2` did not succeed, so only free the module.
        unsafe {
            FreeLibrary(module);
        }
        let state = match status {
            NVML_ERROR_DRIVER_NOT_LOADED | NVML_ERROR_LIBRARY_NOT_FOUND => NvmlState::Absent,
            NVML_ERROR_NOT_SUPPORTED | NVML_ERROR_NO_PERMISSION => NvmlState::Unsupported,
            _ => NvmlState::Failed,
        };
        Self { state }
    }

    fn read(&mut self) -> MetricSample<u32> {
        let NvmlState::Active { api, .. } = &self.state else {
            return match self.state {
                NvmlState::Absent => MetricSample::unavailable(MetricAvailability::Absent),
                NvmlState::Unsupported => {
                    MetricSample::unavailable(MetricAvailability::Unsupported)
                }
                _ => MetricSample::unavailable(MetricAvailability::Error),
            };
        };
        let mut count = 0u32;
        // SAFETY: valid out pointer.
        match unsafe { (api.device_get_count)(&mut count) } {
            NVML_SUCCESS => {}
            NVML_ERROR_DRIVER_NOT_LOADED => {
                return MetricSample::unavailable(MetricAvailability::Absent);
            }
            NVML_ERROR_NOT_SUPPORTED | NVML_ERROR_NO_PERMISSION => {
                return MetricSample::unavailable(MetricAvailability::Unsupported);
            }
            _ => return MetricSample::unavailable(MetricAvailability::Error),
        }
        if count == 0 {
            return MetricSample::unavailable(MetricAvailability::Absent);
        }
        let mut readings = Vec::with_capacity(count.min(MAX_GPUS) as usize);
        for index in 0..count.min(MAX_GPUS) {
            let mut handle: *mut c_void = ptr::null_mut();
            // SAFETY: valid out pointer.
            if unsafe { (api.device_get_handle)(index, &mut handle) } != NVML_SUCCESS
                || handle.is_null()
            {
                readings.push(Err(GpuPowerError::Error));
                continue;
            }
            let mut mw = 0u32;
            // SAFETY: `handle` came from `nvmlDeviceGetHandleByIndex_v2`.
            let status = unsafe { (api.device_get_power_usage)(handle, &mut mw) };
            readings.push(match status {
                NVML_SUCCESS => Ok(mw),
                NVML_ERROR_NOT_SUPPORTED | NVML_ERROR_NO_PERMISSION => {
                    Err(GpuPowerError::Unsupported)
                }
                _ => Err(GpuPowerError::Error),
            });
        }
        sum_gpu_power(&readings)
    }
}

/// Counts failed reads in a row and says when to open the source again.
#[derive(Default)]
struct Reopen {
    failed_reads: u32,
}

impl Reopen {
    fn due(&mut self, failed: bool) -> bool {
        self.failed_reads = if failed { self.failed_reads + 1 } else { 0 };
        if self.failed_reads < REOPEN_AFTER_READS {
            return false;
        }
        self.failed_reads = 0;
        true
    }
}

/// Combined Windows CPU package (PDH Energy Meter) + NVIDIA GPU (NVML) power
/// reader. Owned by one background thread.
pub struct PowerSource {
    cpu: PdhCpuPower,
    gpu: NvmlGpuPower,
    cpu_reopen: Reopen,
    gpu_reopen: Reopen,
}

impl Default for PowerSource {
    fn default() -> Self {
        Self::new()
    }
}

impl PowerSource {
    pub fn new() -> Self {
        Self {
            cpu: PdhCpuPower::new(),
            gpu: NvmlGpuPower::new(),
            cpu_reopen: Reopen::default(),
            gpu_reopen: Reopen::default(),
        }
    }

    pub fn read(&mut self) -> PowerReading {
        let reading = PowerReading {
            cpu: self.cpu.read(),
            gpu: self.gpu.read(),
        };
        // Only an error: a computer without package counters would otherwise
        // read as "not yet" while each new query takes its first sample.
        if self
            .cpu_reopen
            .due(reading.cpu.availability == MetricAvailability::Error)
        {
            self.cpu = PdhCpuPower::new();
        }
        // Any missing value: without its driver, an NVIDIA GPU reads as absent.
        if self.gpu_reopen.due(reading.gpu.value.is_none()) {
            // NVML counts its users, so close the old session before opening.
            self.gpu = NvmlGpuPower {
                state: NvmlState::Absent,
            };
            self.gpu = NvmlGpuPower::new();
        }
        reading
    }

    pub fn on_wake(&mut self) {
        self.cpu.on_wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_source_is_reopened_only_after_a_run_of_failures() {
        let mut reopen = Reopen::default();
        for _ in 1..REOPEN_AFTER_READS {
            assert!(!reopen.due(true));
        }
        assert!(!reopen.due(false), "a good read starts the count again");
        for _ in 1..REOPEN_AFTER_READS {
            assert!(!reopen.due(true));
        }
        assert!(reopen.due(true));
        assert!(!reopen.due(true), "the next attempt waits as long");
    }

    #[test]
    fn a_failed_source_recovers_by_itself() {
        let mut source = PowerSource::new();
        let gpu_worked = source.gpu.read().value.is_some();
        let cpu_worked = matches!(source.cpu.state, PdhState::Active { .. });
        source.cpu = PdhCpuPower {
            state: PdhState::Failed,
        };
        source.gpu = NvmlGpuPower {
            state: NvmlState::Failed,
        };
        for _ in 0..REOPEN_AFTER_READS {
            assert_eq!(source.read().cpu.availability, MetricAvailability::Error);
        }
        assert_eq!(
            matches!(source.cpu.state, PdhState::Active { .. }),
            cpu_worked
        );
        assert_eq!(source.gpu.read().value.is_some(), gpu_worked);
    }

    #[test]
    fn the_real_power_sources_answer_without_panicking_and_respect_first_sample() {
        let mut source = PowerSource::new();
        let first = source.read();
        eprintln!("real power sample 1: {first:?}");
        // First sample on CPU must never claim a reading or a hard error
        // (TemporarilyUnavailable while baselining, or Unsupported on a VM).
        assert!(
            matches!(
                first.cpu.availability,
                MetricAvailability::TemporarilyUnavailable | MetricAvailability::Unsupported
            ),
            "unexpected first CPU power sample: {first:?}"
        );
        std::thread::sleep(Duration::from_millis(1100));
        let second = source.read();
        eprintln!("real power sample 2: {second:?}");
        // After wake, CPU re-baselines and never averages across the gap.
        source.on_wake();
        let after_wake = source.read();
        eprintln!("real power after wake: {after_wake:?}");
        assert!(
            matches!(
                after_wake.cpu.availability,
                MetricAvailability::TemporarilyUnavailable | MetricAvailability::Unsupported
            ),
            "unexpected post-wake CPU power sample: {after_wake:?}"
        );
        std::thread::sleep(Duration::from_millis(1100));
        let recovered = source.read();
        eprintln!("real power recovered: {recovered:?}");
    }
}
