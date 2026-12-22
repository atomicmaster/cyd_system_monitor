// SPDX-License-Identifier: GPL-3.0-only

//! The Windows view of the network for TB05: interfaces, Host Station Identity
//! and 64-bit byte counters from `GetIfTable2`, default routes from
//! `GetIpForwardTable2`, and each interface's metric from
//! `GetIpInterfaceTable` (IP Helper, netioapi.h). No administrator rights and no
//! `wlanapi`: band/channel and SSID/BSSID come only through the provider seam
//! (`metrics::wifi_context`, `docs/wifi-context-provider.md`).
//!
//! The decisions are pure functions over the plain rows below and are tested
//! with hand-built ones; `ffi` only fills them.
//!
//! # Interfaces
//!
//! Windows lists a row for every lightweight filter and QoS binding of an
//! adapter, each with the adapter's counters. Rows flagged `FilterInterface` are
//! dropped, so traffic is not counted once per filter. Names are not used to
//! decide anything: they are translated, and the flags and type say more.
//!
//! - Loopback: `IF_TYPE_SOFTWARE_LOOPBACK`.
//! - WiFi: `IF_TYPE_IEEE80211` and `HardwareInterface`. WiFi Direct virtual
//!   adapters are not hardware, so they are `Other`.
//! - Ethernet: `IF_TYPE_ETHERNET_CSMACD`, `HardwareInterface` and
//!   `ConnectorPresent`. A Hyper-V guest's synthetic adapter has both flags.
//! - Tunnel: `IF_TYPE_TUNNEL`, a PPP interface, or any other adapter that is not
//!   hardware but carries a default route (Wintun, TAP, WireGuard, VPN clients),
//!   when a WiFi or Ethernet port with carrier exists for it to run over. With
//!   none (a VPN over mobile broadband), it is all the traffic that is counted
//!   and stays `Other`.
//! - `Other`: everything else, including Hyper-V and WSL virtual switches.
//!
//! # Virtual switches and bridges
//!
//! A Hyper-V external switch (and a Windows network bridge, and a NIC team)
//! moves the IP settings from the physical adapter to a virtual one with the
//! same current MAC address. A default route on such a twin is reported on the
//! physical link, which is what must be counted: the virtual adapter's bytes
//! cross it already. A virtual switch given a MAC address of its own cannot be
//! matched and reads as a tunnel, which still counts the traffic once.
//!
//! # Default routes
//!
//! `scoped` marks macOS per-interface fallbacks; Windows has none, so every
//! route is unscoped and the list is in the system's order of preference: route
//! metric plus interface metric, IPv4 before IPv6 when equal. A VPN that does
//! not replace the default route but adds `0.0.0.0/1` and `128.0.0.0/1` (or
//! `::/1` and `8000::/1`) wins every destination by the longer prefix, so such a
//! pair ranks before every real default route. A full tunnel over WiFi is then
//! listed first, with the WiFi route next, which is where
//! `select_primary_route` looks for the link under a tunnel.

mod ffi;
#[cfg(test)]
mod tests;

use metrics::network::{
    DefaultRoute, InterfaceCounters, InterfaceInfo, LinkKind, NetworkSystem, SystemView,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IF_TYPE_PPP, IF_TYPE_SOFTWARE_LOOPBACK,
    IF_TYPE_TUNNEL,
};

/// One row of `GetIfTable2`.
#[derive(Debug, Clone, Copy, Default)]
struct InterfaceRow {
    luid: u64,
    index: u32,
    if_type: u32,
    hardware: bool,
    filter: bool,
    connector: bool,
    /// `OperStatus` is up.
    up: bool,
    /// `MediaConnectState` is not "disconnected"; some drivers never say.
    connected: bool,
    /// The current address, when it is six bytes and not all zero.
    mac: Option<[u8; 6]>,
    rx_bytes: u64,
    tx_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Family {
    V4,
    V6,
}

/// One row of `GetIpForwardTable2`.
#[derive(Debug, Clone, Copy)]
struct RouteRow {
    luid: u64,
    family: Family,
    prefix_len: u8,
    /// The first byte of the destination, which is all a /1 prefix has.
    first_byte: u8,
    metric: u32,
}

/// One row of `GetIpInterfaceTable`.
#[derive(Debug, Clone, Copy)]
struct MetricRow {
    luid: u64,
    family: Family,
    metric: u32,
}

/// A default route, or a /1 pair that replaces it, before the kinds are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Candidate {
    /// Field order is the sort order.
    specificity: Specificity,
    metric: u32,
    family: Family,
    index: u32,
    luid: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Specificity {
    SplitPair,
    Default,
}

fn name_of(luid: u64) -> String {
    format!("{luid:016x}")
}

/// The default routes, preferred first.
fn default_routes(
    interfaces: &[InterfaceRow],
    routes: &[RouteRow],
    metrics: &[MetricRow],
) -> Vec<Candidate> {
    let mut out = Vec::new();
    // Windows keeps a persistent route on an adapter that is down.
    for i in interfaces.iter().filter(|i| i.up) {
        for family in [Family::V4, Family::V6] {
            let interface_metric = metrics
                .iter()
                .find(|m| m.luid == i.luid && m.family == family)
                // Missing only while an adapter comes or goes: rank it last.
                .map_or(u32::MAX, |m| m.metric);
            let cheapest = |prefix_len: u8, first_byte: u8| {
                routes
                    .iter()
                    .filter(|r| {
                        r.luid == i.luid
                            && r.family == family
                            && r.prefix_len == prefix_len
                            && r.first_byte == first_byte
                    })
                    .map(|r| r.metric.saturating_add(interface_metric))
                    .min()
            };
            let found = |specificity, metric| Candidate {
                specificity,
                metric,
                family,
                index: i.index,
                luid: i.luid,
            };
            if let (Some(low), Some(high)) = (cheapest(1, 0), cheapest(1, 0x80)) {
                out.push(found(Specificity::SplitPair, low.max(high)));
            }
            if let Some(metric) = cheapest(0, 0) {
                out.push(found(Specificity::Default, metric));
            }
        }
    }
    out.sort();
    out
}

/// A WiFi or Ethernet port, decided by hardware flags and type alone.
fn physical_kind(i: &InterfaceRow) -> Option<LinkKind> {
    match i.if_type {
        IF_TYPE_IEEE80211 if i.hardware => Some(LinkKind::Wifi),
        IF_TYPE_ETHERNET_CSMACD if i.hardware && i.connector => Some(LinkKind::Ethernet),
        _ => None,
    }
}

fn has_carrier(i: &InterfaceRow) -> bool {
    i.up && i.connected
}

/// The physical link a virtual switch, bridge or team adapter stands for.
fn twin_of<'a>(adapter: &InterfaceRow, interfaces: &'a [InterfaceRow]) -> Option<&'a InterfaceRow> {
    if adapter.hardware || adapter.if_type != IF_TYPE_ETHERNET_CSMACD {
        return None;
    }
    let mac = adapter.mac?;
    interfaces
        .iter()
        .filter(|i| physical_kind(i).is_some() && i.mac == Some(mac))
        // One without carrier too: the switch above it can stay up, but its
        // route leads nowhere.
        .min_by_key(|i| (!has_carrier(i), i.index))
}

/// `carries_route`: a default route names this interface. `underlay`: a WiFi or
/// Ethernet port has carrier, so the traffic is counted there.
fn classify(i: &InterfaceRow, carries_route: bool, underlay: bool) -> LinkKind {
    match i.if_type {
        IF_TYPE_SOFTWARE_LOOPBACK => LinkKind::Loopback,
        IF_TYPE_TUNNEL | IF_TYPE_PPP if underlay => LinkKind::Tunnel,
        _ => match physical_kind(i) {
            Some(kind) => kind,
            None if !i.hardware && carries_route && underlay => LinkKind::Tunnel,
            None => LinkKind::Other,
        },
    }
}

/// The system view from the three tables.
fn system_view(rows: &[InterfaceRow], routes: &[RouteRow], metrics: &[MetricRow]) -> SystemView {
    let mut rows: Vec<InterfaceRow> = rows.iter().filter(|i| !i.filter).copied().collect();
    rows.sort_by_key(|i| i.index);
    // Routes on a twin belong to the physical link; its own kind stays Other.
    let routed: Vec<u64> = default_routes(&rows, routes, metrics)
        .iter()
        .filter_map(|d| rows.iter().find(|i| i.luid == d.luid))
        .map(|i| twin_of(i, &rows).unwrap_or(i).luid)
        .collect();
    let underlay = rows
        .iter()
        .any(|i| physical_kind(i).is_some() && has_carrier(i));
    let interfaces = rows
        .iter()
        .map(|i| {
            // A twin never appears in `routed`: its route moved to the NIC.
            let kind = classify(i, routed.contains(&i.luid), underlay);
            let physical = matches!(kind, LinkKind::Wifi | LinkKind::Ethernet);
            InterfaceInfo {
                name: name_of(i.luid),
                index: i.index,
                kind,
                up_running: if physical { has_carrier(i) } else { i.up },
                link_active: physical && has_carrier(i),
                station: if kind == LinkKind::Wifi { i.mac } else { None },
                counters: i.up.then_some(InterfaceCounters {
                    rx_bytes: i.rx_bytes,
                    tx_bytes: i.tx_bytes,
                }),
            }
        })
        .collect();
    let default_routes = routed
        .iter()
        .map(|&luid| DefaultRoute {
            interface: name_of(luid),
            scoped: false,
        })
        .collect();
    SystemView {
        interfaces,
        default_routes,
    }
}

/// Reads the three tables each time: they are cheap, and nothing is cached, so
/// there is nothing to invalidate after a sleep.
#[derive(Default)]
pub struct System {}

impl NetworkSystem for System {
    /// `None` when any table cannot be read: that is an error, and must not
    /// look like being offline.
    fn read(&mut self) -> Option<SystemView> {
        let interfaces = ffi::interfaces()?;
        let routes = ffi::routes()?;
        let metrics = ffi::metrics()?;
        Some(system_view(&interfaces, &routes, &metrics))
    }
}
