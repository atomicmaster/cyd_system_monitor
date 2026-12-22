// SPDX-License-Identifier: GPL-3.0-only

//! The IP Helper tables, copied into plain rows.

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, NO_ERROR, WIN32_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, GetIpForwardTable2, GetIpInterfaceTable, MIB_IF_ROW2, MIB_IF_TABLE2,
    MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2, MIB_IPINTERFACE_ROW, MIB_IPINTERFACE_TABLE,
};
use windows_sys::Win32::NetworkManagement::Ndis::{IfOperStatusUp, MediaConnectStateDisconnected};
use windows_sys::Win32::Networking::WinSock::{ADDRESS_FAMILY, AF_INET, AF_INET6, AF_UNSPEC};

use super::{Family, InterfaceRow, MetricRow, RouteRow};

/// `InterfaceAndOperStatusFlags`, one bit each in declaration order.
const HARDWARE_INTERFACE: u8 = 1 << 0;
const FILTER_INTERFACE: u8 = 1 << 1;
const CONNECTOR_PRESENT: u8 = 1 << 2;

/// A table allocated by IP Helper, freed on drop.
struct Table<T>(*mut T);

impl<T> Drop for Table<T> {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a successful Get*Table2 call and is
        // freed once.
        unsafe { FreeMibTable(self.0.cast()) };
    }
}

/// Runs a `Get*Table` call. `Ok(None)` is an empty table: the route and
/// interface calls answer `ERROR_NOT_FOUND` when a family has no rows.
fn table<T>(call: impl FnOnce(*mut *mut T) -> WIN32_ERROR) -> Option<Option<Table<T>>> {
    let mut pointer: *mut T = std::ptr::null_mut();
    match call(&mut pointer) {
        NO_ERROR if !pointer.is_null() => Some(Some(Table(pointer))),
        ERROR_NOT_FOUND => Some(None),
        _ => None,
    }
}

/// The rows of a table: `NumEntries` followed by a flexible array.
///
/// # Safety
/// `first` must point at the array of a live table holding `count` rows, and the
/// slice must not outlive that table.
unsafe fn rows<'a, R>(first: *const R, count: u32) -> &'a [R] {
    // SAFETY: the caller's contract.
    unsafe { std::slice::from_raw_parts(first, count as usize) }
}

pub(super) fn interfaces() -> Option<Vec<InterfaceRow>> {
    // SAFETY: `table` passes a valid out pointer.
    let held = table::<MIB_IF_TABLE2>(|out| unsafe { GetIfTable2(out) })??;
    // SAFETY: the live table has NumEntries rows; `held` outlives the slice.
    let all: &[MIB_IF_ROW2] = unsafe {
        rows(
            std::ptr::addr_of!((*held.0).Table).cast(),
            (*held.0).NumEntries,
        )
    };
    Some(all.iter().map(interface_row).collect())
}

fn interface_row(row: &MIB_IF_ROW2) -> InterfaceRow {
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    let mac: Option<[u8; 6]> = (row.PhysicalAddressLength == 6)
        .then(|| row.PhysicalAddress[..6].try_into().ok())
        .flatten()
        .filter(|mac| *mac != [0; 6]);
    InterfaceRow {
        // SAFETY: every bit pattern of the union is a valid u64.
        luid: unsafe { row.InterfaceLuid.Value },
        index: row.InterfaceIndex,
        if_type: row.Type,
        hardware: flags & HARDWARE_INTERFACE != 0,
        filter: flags & FILTER_INTERFACE != 0,
        connector: flags & CONNECTOR_PRESENT != 0,
        up: row.OperStatus == IfOperStatusUp,
        connected: row.MediaConnectState != MediaConnectStateDisconnected,
        mac,
        rx_bytes: row.InOctets,
        tx_bytes: row.OutOctets,
    }
}

fn family(family: ADDRESS_FAMILY) -> Option<Family> {
    match family {
        AF_INET => Some(Family::V4),
        AF_INET6 => Some(Family::V6),
        _ => None,
    }
}

/// Only the routes of prefix length 0 and 1, which are all the rules need.
pub(super) fn routes() -> Option<Vec<RouteRow>> {
    let held =
        // SAFETY: `table` passes a valid out pointer.
        table::<MIB_IPFORWARD_TABLE2>(|out| unsafe { GetIpForwardTable2(AF_UNSPEC, out) })?;
    let Some(held) = held else {
        return Some(Vec::new());
    };
    // SAFETY: the live table has NumEntries rows; `held` outlives the slice.
    let all: &[MIB_IPFORWARD_ROW2] = unsafe {
        rows(
            std::ptr::addr_of!((*held.0).Table).cast(),
            (*held.0).NumEntries,
        )
    };
    Some(all.iter().filter_map(route_row).collect())
}

fn route_row(row: &MIB_IPFORWARD_ROW2) -> Option<RouteRow> {
    let prefix = &row.DestinationPrefix;
    if prefix.PrefixLength > 1 || row.Loopback != 0 {
        return None;
    }
    // SAFETY: `si_family` is the common first field of every variant.
    let family = family(unsafe { prefix.Prefix.si_family })?;
    // SAFETY: `si_family` says which variant the system filled; any bytes are
    // valid for both.
    let first_byte = unsafe {
        match family {
            Family::V4 => prefix.Prefix.Ipv4.sin_addr.S_un.S_un_b.s_b1,
            Family::V6 => prefix.Prefix.Ipv6.sin6_addr.u.Byte[0],
        }
    };
    Some(RouteRow {
        // SAFETY: every bit pattern of the union is a valid u64.
        luid: unsafe { row.InterfaceLuid.Value },
        family,
        prefix_len: prefix.PrefixLength,
        first_byte,
        metric: row.Metric,
    })
}

pub(super) fn metrics() -> Option<Vec<MetricRow>> {
    let held =
        // SAFETY: `table` passes a valid out pointer.
        table::<MIB_IPINTERFACE_TABLE>(|out| unsafe { GetIpInterfaceTable(AF_UNSPEC, out) })?;
    let Some(held) = held else {
        return Some(Vec::new());
    };
    // SAFETY: the live table has NumEntries rows; `held` outlives the slice.
    let all: &[MIB_IPINTERFACE_ROW] = unsafe {
        rows(
            std::ptr::addr_of!((*held.0).Table).cast(),
            (*held.0).NumEntries,
        )
    };
    Some(
        all.iter()
            .filter_map(|row| {
                Some(MetricRow {
                    // SAFETY: every bit pattern of the union is a valid u64.
                    luid: unsafe { row.InterfaceLuid.Value },
                    family: family(row.Family)?,
                    metric: row.Metric,
                })
            })
            .collect(),
    )
}
