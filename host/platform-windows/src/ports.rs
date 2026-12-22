// SPDX-License-Identifier: GPL-3.0-only

//! Finding and naming serial ports.
//!
//! Candidates come from SetupAPI's list of present devices in the Ports class,
//! filtered by the USB vendor and product in the hardware ID, with the COM name
//! read from the device's `PortName` value:
//! <https://learn.microsoft.com/windows/win32/api/setupapi/nf-setupapi-setupdigetclassdevsw>.
//! The list is an allow list because the daemon opens a lone candidate, and
//! opening a Bluetooth COM port can block for a long time.

use std::mem::size_of;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDevRegKey, DICS_FLAG_GLOBAL, DIGCF_PRESENT,
    DIREG_DEV, GUID_DEVCLASS_PORTS, HDEVINFO, SPDRP_HARDWAREID, SP_DEVINFO_DATA,
};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegQueryValueExW, HKEY, KEY_QUERY_VALUE, REG_SZ,
};

/// A port's name as the system writes it.
pub const EXAMPLE: &str = "COM3";

/// A bound on the enumeration, far above any real machine.
const MAX_DEVICES: u32 = 1024;

/// The COM ports an ESP32 board's USB bridge chip creates, sorted.
pub fn candidates() -> Vec<String> {
    let mut found = enumerate().unwrap_or_default();
    sort(&mut found);
    found
}

/// Whether the port is present now, ours or not. The name in the DOS device
/// namespace answers that without opening the port.
pub fn exists(port: &str) -> bool {
    if !is_valid(port) {
        return false;
    }
    let name = wide(port);
    let mut target = [0u16; 512];
    // SAFETY: `name` is NUL terminated and `target` is writable for the length
    // passed with it.
    let length =
        unsafe { QueryDosDeviceW(name.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
    // SAFETY: no preconditions; read straight after the failed call.
    length != 0 || unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER
}

/// Whether `port` has the shape of a serial port's name: `COM1` to `COM999`,
/// so never a path or another device.
pub fn is_valid(port: &str) -> bool {
    port.strip_prefix("COM").is_some_and(|number| {
        (1..=3).contains(&number.len())
            && !number.starts_with('0')
            && number.bytes().all(|c| c.is_ascii_digit())
    })
}

/// By number, so `COM3` comes before `COM10`.
fn sort(ports: &mut Vec<String>) {
    ports.sort_by_key(|port| (port.len(), port.clone()));
    ports.dedup();
}

/// Whether a hardware ID names a USB serial bridge an ESP32 board uses:
/// `USB\VID_1A86&PID_7523&REV_0264`, or for FTDI's own driver
/// `FTDIBUS\COMPORT&VID_0403&PID_6001` and `FTDIBUS\VID_0403+PID_6001+...`.
fn is_board_bridge(hardware_id: &str) -> bool {
    let id = hardware_id.to_ascii_uppercase();
    let mut parts = id.split(['\\', '&', '+']);
    let enumerator = parts.next();
    if !matches!(enumerator, Some("USB" | "FTDIBUS")) {
        return false;
    }
    let (mut vendor, mut product) = (None, None);
    for part in parts {
        if let Some(hex) = part.strip_prefix("VID_") {
            vendor = vendor.or_else(|| hex4(hex));
        } else if let Some(hex) = part.strip_prefix("PID_") {
            product = product.or_else(|| hex4(hex));
        }
    }
    matches!(
        (vendor, product),
        // WCH CH340 family.
        (Some(0x1A86), Some(0x7523 | 0x5523 | 0x55D3 | 0x55D4))
            // Silicon Labs CP210x.
            | (Some(0x10C4), Some(0xEA60))
            // FTDI.
            | (Some(0x0403), Some(0x6001 | 0x6010 | 0x6011 | 0x6014 | 0x6015))
            // Espressif's native USB, under any product ID.
            | (Some(0x303A), Some(_))
    )
}

fn hex4(text: &str) -> Option<u16> {
    (text.len() == 4 && text.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| u16::from_str_radix(text, 16).ok())
        .flatten()
}

/// The strings of a `REG_MULTI_SZ`.
fn multi_sz(units: &[u16]) -> impl Iterator<Item = String> + '_ {
    units
        .split(|&unit| unit == 0)
        .take_while(|part| !part.is_empty())
        .map(String::from_utf16_lossy)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

struct DeviceList(HDEVINFO);

impl Drop for DeviceList {
    fn drop(&mut self) {
        // SAFETY: the list came from SetupDiGetClassDevsW and is destroyed
        // only here.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

fn enumerate() -> Option<Vec<String>> {
    // SAFETY: the class GUID is a constant; the optional pointers are null.
    let list =
        unsafe { SetupDiGetClassDevsW(&GUID_DEVCLASS_PORTS, null(), null_mut(), DIGCF_PRESENT) };
    if list == INVALID_HANDLE_VALUE as HDEVINFO {
        return None;
    }
    let list = DeviceList(list);
    let mut found = Vec::new();
    for index in 0..MAX_DEVICES {
        let mut device = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: `list` is live and `device` is writable with its size set.
        if unsafe { SetupDiEnumDeviceInfo(list.0, index, &mut device) } == 0 {
            break;
        }
        if hardware_ids(&list, &device).any(|id| is_board_bridge(&id)) {
            found.extend(port_name(&list, &device).filter(|name| is_valid(name)));
        }
    }
    Some(found)
}

fn hardware_ids(list: &DeviceList, device: &SP_DEVINFO_DATA) -> impl Iterator<Item = String> {
    let mut units = [0u16; 1024];
    // SAFETY: `units` is writable for the byte length passed; the other
    // outputs are optional and null.
    let ok = unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            list.0,
            device,
            SPDRP_HARDWAREID,
            null_mut(),
            units.as_mut_ptr().cast(),
            size_of_val(&units) as u32,
            null_mut(),
        )
    };
    if ok == 0 {
        units = [0; 1024];
    }
    multi_sz(&units).collect::<Vec<_>>().into_iter()
}

/// The device's `PortName` value, read only.
fn port_name(list: &DeviceList, device: &SP_DEVINFO_DATA) -> Option<String> {
    // SAFETY: `list` is live and `device` came from it.
    let key: HKEY = unsafe {
        SetupDiOpenDevRegKey(
            list.0,
            device,
            DICS_FLAG_GLOBAL,
            0,
            DIREG_DEV,
            KEY_QUERY_VALUE,
        )
    };
    if key == INVALID_HANDLE_VALUE {
        return None;
    }
    let value = wide("PortName");
    let mut units = [0u16; 32];
    let mut bytes = size_of_val(&units) as u32;
    let mut kind = 0;
    // SAFETY: `key` is open, `value` is NUL terminated, and `units` is writable
    // for `bytes` bytes. The key is closed once, after its last use.
    let status = unsafe {
        let status = RegQueryValueExW(
            key,
            value.as_ptr(),
            null(),
            &mut kind,
            units.as_mut_ptr().cast(),
            &mut bytes,
        );
        RegCloseKey(key);
        status
    };
    if status != ERROR_SUCCESS || kind != REG_SZ {
        return None;
    }
    // The stored string may or may not include its NUL.
    let text = &units[..bytes as usize / 2];
    let end = text.iter().position(|&u| u == 0).unwrap_or(text.len());
    Some(String::from_utf16_lossy(&text[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_canonical_com_names_are_port_names() {
        for good in [EXAMPLE, "COM1", "COM10", "COM999"] {
            assert!(is_valid(good), "{good}");
        }
        for bad in [
            "",
            "COM",
            "COM0",
            "COM03",
            "COM1000",
            "com3",
            "COM3 ",
            "COM3:",
            "COM+3",
            r"\\.\COM3",
            "/dev/cu.usbserial-10",
            "LPT1",
        ] {
            assert!(!is_valid(bad), "{bad}");
        }
    }

    #[test]
    fn only_board_bridges_are_candidates() {
        for good in [
            r"USB\VID_1A86&PID_7523&REV_0264",
            r"USB\VID_1A86&PID_7523",
            r"USB\VID_1A86&PID_5523",
            r"USB\VID_1A86&PID_55D3&REV_0444",
            r"USB\VID_1A86&PID_55D4",
            r"USB\VID_10C4&PID_EA60&REV_0100",
            r"usb\vid_10c4&pid_ea60",
            r"FTDIBUS\COMPORT&VID_0403&PID_6001",
            r"FTDIBUS\VID_0403+PID_6015+A50285BIA\0000",
            r"FTDIBUS\VID_0403+PID_6010+A50285BIB",
            r"USB\VID_303A&PID_1001&REV_0101&MI_00",
            r"USB\VID_303A&PID_4001",
        ] {
            assert!(is_board_bridge(good), "{good}");
        }
        for bad in [
            r"BTHENUM\{00001101-0000-1000-8000-00805f9b34fb}_LOCALMFG&0002",
            r"BTHENUM\{00001101-0000-1000-8000-00805f9b34fb}_VID&000110C4_PID&EA60",
            r"ACPI\PNP0501",
            r"USB\VID_1A86&PID_7522",
            r"USB\VID_2341&PID_0043",
            r"USB\VID_10C4&PID_EA70",
            r"USB\VID_0403",
            r"USB\VID_303A",
            r"USB\VID_1A8&PID_7523",
            "",
        ] {
            assert!(!is_board_bridge(bad), "{bad}");
        }
    }

    #[test]
    fn ports_sort_by_number() {
        let mut ports = ["COM10", "COM3", "COM100", "COM9", "COM3"]
            .map(String::from)
            .to_vec();
        sort(&mut ports);
        assert_eq!(ports, ["COM3", "COM9", "COM10", "COM100"]);
    }

    #[test]
    fn a_multi_string_ends_at_the_empty_string() {
        let units: Vec<u16> = "a\0bc\0\0junk\0".encode_utf16().collect();
        assert_eq!(multi_sz(&units).collect::<Vec<_>>(), ["a", "bc"]);
    }

    #[test]
    fn an_absent_or_invalid_port_does_not_exist() {
        assert!(!exists("COM999"));
        assert!(!exists("NUL"));
    }

    /// Lists devices without opening any port. Run with `--nocapture` for the
    /// cost of one poll.
    #[test]
    fn enumeration_succeeds_and_reports_its_cost() {
        let start = std::time::Instant::now();
        let rounds = 100;
        for _ in 0..rounds {
            assert!(enumerate().is_some());
        }
        println!(
            "candidates(): {:?} per call, found {:?}",
            start.elapsed() / rounds,
            candidates()
        );
    }
}
