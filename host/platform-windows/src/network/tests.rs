// SPDX-License-Identifier: GPL-3.0-only

use metrics::network::{
    active_links, select_primary_route, NetworkCollector, PrimaryRoute, RouteKind,
};
use metrics::wifi_context::FixtureProvider;
use metrics::Collector;

use super::*;

const PROP_VIRTUAL: u32 = 53;

fn row(index: u32, if_type: u32, hardware: bool) -> InterfaceRow {
    InterfaceRow {
        luid: u64::from(index) << 24,
        index,
        if_type,
        hardware,
        connector: hardware,
        up: true,
        connected: true,
        mac: Some([2, 0, 0, 0, 0, index as u8]),
        ..Default::default()
    }
}

fn ethernet(index: u32) -> InterfaceRow {
    row(index, IF_TYPE_ETHERNET_CSMACD, true)
}

fn wifi(index: u32) -> InterfaceRow {
    row(index, IF_TYPE_IEEE80211, true)
}

/// A Hyper-V host adapter or a TAP device: virtual Ethernet.
fn virtual_ethernet(index: u32) -> InterfaceRow {
    row(index, IF_TYPE_ETHERNET_CSMACD, false)
}

/// Wintun and WireGuard: no MAC address.
fn wintun(index: u32) -> InterfaceRow {
    InterfaceRow {
        mac: None,
        ..row(index, PROP_VIRTUAL, false)
    }
}

fn unplugged(mut i: InterfaceRow) -> InterfaceRow {
    i.up = false;
    i.connected = false;
    i
}

fn route(i: &InterfaceRow, family: Family, prefix_len: u8, first_byte: u8) -> RouteRow {
    RouteRow {
        luid: i.luid,
        family,
        prefix_len,
        first_byte,
        metric: 0,
    }
}

fn v4(i: &InterfaceRow) -> RouteRow {
    route(i, Family::V4, 0, 0)
}

fn metric(i: &InterfaceRow, metric: u32) -> MetricRow {
    MetricRow {
        luid: i.luid,
        family: Family::V4,
        metric,
    }
}

fn primary(view: &SystemView) -> Option<PrimaryRoute> {
    select_primary_route(view)
}

fn is(p: &PrimaryRoute, i: &InterfaceRow) -> bool {
    p.interface == name_of(i.luid)
}

/// The names of the links the totals count.
fn counted(view: &SystemView) -> Vec<String> {
    active_links(view, primary(view).as_ref())
        .iter()
        .map(|i| i.name.clone())
        .collect()
}

fn names(rows: &[&InterfaceRow]) -> Vec<String> {
    rows.iter().map(|i| name_of(i.luid)).collect()
}

#[test]
fn ethernet_only() {
    let e = ethernet(5);
    let view = system_view(&[e], &[v4(&e)], &[metric(&e, 20)]);
    let p = primary(&view).unwrap();
    assert!(is(&p, &e));
    assert_eq!((p.kind, p.via_tunnel), (RouteKind::Ethernet, false));
    assert_eq!(p.station, None);
    assert_eq!(counted(&view), names(&[&e]));
}

#[test]
fn wifi_only_reports_its_station_identity() {
    let w = wifi(8);
    let view = system_view(&[w], &[v4(&w)], &[]);
    let p = primary(&view).unwrap();
    assert_eq!(p.kind, RouteKind::Wifi);
    assert_eq!(p.station, w.mac);
    assert_eq!(view.interfaces[0].station, w.mac);
}

#[test]
fn both_links_are_counted_and_the_lower_metric_is_primary() {
    let (e, w) = (ethernet(5), wifi(8));
    let view = system_view(
        &[e, w],
        &[v4(&w), v4(&e)],
        &[metric(&e, 25), metric(&w, 40)],
    );
    assert!(is(&primary(&view).unwrap(), &e));
    assert_eq!(counted(&view), names(&[&w, &e]));
}

#[test]
fn an_unplugged_port_is_not_a_link_and_has_no_counters() {
    let (e, w) = (unplugged(ethernet(5)), wifi(8));
    // Windows can keep a persistent route on a disconnected adapter.
    let view = system_view(&[e, w], &[v4(&e), v4(&w)], &[metric(&w, 50)]);
    assert!(is(&primary(&view).unwrap(), &w));
    assert_eq!(counted(&view), names(&[&w]));
    assert_eq!(view.interfaces[0].counters, None);
}

#[test]
fn filter_duplicates_are_dropped() {
    let e = InterfaceRow {
        rx_bytes: 1,
        ..ethernet(5)
    };
    let duplicate = |index| InterfaceRow {
        filter: true,
        hardware: false,
        luid: u64::from(index) << 24,
        index,
        ..e
    };
    let view = system_view(&[e, duplicate(20), duplicate(21)], &[v4(&e)], &[]);
    assert_eq!(view.interfaces.len(), 1);
    assert_eq!(counted(&view), names(&[&e]));
}

#[test]
fn internal_virtual_switches_and_wifi_direct_are_other_and_not_counted() {
    let e = ethernet(5);
    let wsl = virtual_ethernet(30);
    let direct = row(31, IF_TYPE_IEEE80211, false);
    let view = system_view(&[e, wsl, direct], &[v4(&e)], &[]);
    assert_eq!(view.interfaces[1].kind, LinkKind::Other);
    assert_eq!(view.interfaces[2].kind, LinkKind::Other);
    assert_eq!(view.interfaces[2].station, None);
    assert_eq!(counted(&view), names(&[&e]));
}

#[test]
fn an_external_switch_routes_through_the_physical_nic_it_twins() {
    let e = ethernet(5);
    let switch = InterfaceRow {
        mac: e.mac,
        ..virtual_ethernet(30)
    };
    let view = system_view(&[e, switch], &[v4(&switch)], &[metric(&switch, 15)]);
    let p = primary(&view).unwrap();
    assert!(is(&p, &e));
    assert_eq!((p.kind, p.via_tunnel), (RouteKind::Ethernet, false));
    assert_eq!(counted(&view), names(&[&e]));
}

#[test]
fn an_unplugged_nic_takes_its_switchs_route_down_with_it() {
    let e = InterfaceRow {
        up: false,
        connected: false,
        ..ethernet(5)
    };
    let w = wifi(8);
    // The virtual adapter can stay up without the cable below it.
    let switch = InterfaceRow {
        mac: e.mac,
        ..virtual_ethernet(30)
    };
    let metrics = [metric(&switch, 5), metric(&w, 50)];
    assert_eq!(
        primary(&system_view(&[e, switch], &[v4(&switch)], &metrics)),
        None
    );
    let view = system_view(&[e, w, switch], &[v4(&switch), v4(&w)], &metrics);
    let p = primary(&view).unwrap();
    assert!(is(&p, &w));
    assert!(!p.via_tunnel);
}

#[test]
fn a_vpn_over_hardware_that_is_no_counted_link_is_counted_itself() {
    // A mobile broadband modem has carrier but is neither WiFi nor Ethernet.
    let modem = row(9, 243, true);
    let tun = wintun(40);
    let view = system_view(&[modem, tun], &[v4(&tun)], &[metric(&tun, 5)]);
    assert!(!primary(&view).unwrap().via_tunnel);
    assert_eq!(counted(&view), names(&[&tun]));
}

#[test]
fn a_port_that_is_up_without_carrier_is_not_a_route() {
    let e = InterfaceRow {
        connected: false,
        ..ethernet(5)
    };
    let w = wifi(8);
    let metrics = [metric(&e, 5), metric(&w, 50)];
    assert_eq!(primary(&system_view(&[e], &[v4(&e)], &metrics)), None);
    let view = system_view(&[e, w], &[v4(&e), v4(&w)], &metrics);
    assert!(is(&primary(&view).unwrap(), &w));
}

#[test]
fn a_route_left_on_a_disconnected_switch_does_not_move_to_its_physical_nic() {
    let (e, w) = (ethernet(5), wifi(8));
    let switch = InterfaceRow {
        mac: e.mac,
        ..unplugged(virtual_ethernet(30))
    };
    let view = system_view(
        &[e, w, switch],
        &[v4(&switch), v4(&w)],
        &[metric(&switch, 5), metric(&w, 50)],
    );
    assert!(is(&primary(&view).unwrap(), &w));
}

#[test]
fn a_route_whose_interface_metric_is_missing_ranks_last_but_still_counts() {
    // The three tables are read one after another, so an adapter that comes or
    // goes can be in one and not in another.
    let (e, w) = (ethernet(5), wifi(8));
    let view = system_view(&[e, w], &[v4(&e), v4(&w)], &[metric(&w, 50)]);
    assert!(is(&primary(&view).unwrap(), &w));
    let view = system_view(&[e], &[v4(&e)], &[]);
    assert!(is(&primary(&view).unwrap(), &e));
}

#[test]
fn a_switch_with_its_own_mac_still_counts_the_traffic_once() {
    let e = ethernet(5);
    let switch = virtual_ethernet(30);
    let view = system_view(&[e, switch], &[v4(&switch)], &[]);
    assert!(primary(&view).unwrap().via_tunnel);
    assert_eq!(counted(&view), names(&[&e]));
}

#[test]
fn a_full_tunnel_over_wifi_is_primary_with_the_wifi_under_it() {
    let (w, tun) = (wifi(8), wintun(40));
    let view = system_view(
        &[w, tun],
        &[v4(&w), v4(&tun)],
        &[metric(&w, 40), metric(&tun, 5)],
    );
    let p = primary(&view).unwrap();
    assert!(is(&p, &tun) && p.via_tunnel);
    assert_eq!(p.kind, RouteKind::Wifi);
    assert_eq!(p.underlying, Some(name_of(w.luid)));
    assert_eq!(counted(&view), names(&[&w]));
}

#[test]
fn a_tap_adapter_with_a_mac_of_its_own_is_a_tunnel() {
    let (e, tap) = (ethernet(5), virtual_ethernet(40));
    let view = system_view(
        &[e, tap],
        &[v4(&e), v4(&tap)],
        &[metric(&e, 20), metric(&tap, 5)],
    );
    assert!(primary(&view).unwrap().via_tunnel);
    assert_eq!(counted(&view), names(&[&e]));
}

#[test]
fn a_split_default_vpn_outranks_a_cheaper_default_route() {
    let (w, tun) = (wifi(8), wintun(40));
    for (family, high) in [(Family::V4, 128), (Family::V6, 0x80)] {
        let view = system_view(
            &[w, tun],
            &[
                v4(&w),
                route(&tun, family, 1, 0),
                route(&tun, family, 1, high),
            ],
            &[metric(&w, 1), metric(&tun, 500)],
        );
        let p = primary(&view).unwrap();
        assert!(is(&p, &tun) && p.via_tunnel);
        assert_eq!(p.kind, RouteKind::Wifi);
    }
}

#[test]
fn half_a_split_pair_is_not_a_default_route() {
    let (w, tun) = (wifi(8), wintun(40));
    let view = system_view(&[w, tun], &[v4(&w), route(&tun, Family::V4, 1, 0)], &[]);
    assert!(is(&primary(&view).unwrap(), &w));
    assert_eq!(view.interfaces[1].kind, LinkKind::Other);
}

#[test]
fn ppp_is_a_tunnel_only_over_a_physical_link() {
    let (e, ppp) = (ethernet(5), row(12, IF_TYPE_PPP, false));
    let view = system_view(&[e, ppp], &[v4(&ppp)], &[]);
    assert!(primary(&view).unwrap().via_tunnel);
    assert_eq!(counted(&view), names(&[&e]));
    // A dial-up link with nothing under it is the traffic.
    let alone = system_view(&[ppp], &[v4(&ppp)], &[]);
    assert!(!primary(&alone).unwrap().via_tunnel);
    assert_eq!(counted(&alone), names(&[&ppp]));
}

#[test]
fn a_virtual_machine_whose_nic_lacks_the_hardware_flag_is_still_online() {
    let nic = virtual_ethernet(5);
    let view = system_view(&[nic], &[v4(&nic)], &[]);
    let p = primary(&view).unwrap();
    assert_eq!((p.kind, p.via_tunnel), (RouteKind::Other, false));
    assert_eq!(counted(&view), names(&[&nic]));
}

#[test]
fn ipv6_only() {
    let e = ethernet(5);
    let view = system_view(&[e], &[route(&e, Family::V6, 0, 0)], &[]);
    assert_eq!(primary(&view).unwrap().kind, RouteKind::Ethernet);
}

#[test]
fn nothing_up_is_offline() {
    let (e, w) = (unplugged(ethernet(5)), unplugged(wifi(8)));
    let loopback = row(1, IF_TYPE_SOFTWARE_LOOPBACK, false);
    let view = system_view(&[loopback, e, w], &[], &[]);
    assert_eq!(primary(&view), None);
    assert!(counted(&view).is_empty());
    assert_eq!(view.interfaces[0].kind, LinkKind::Loopback);
}

#[test]
fn equal_metrics_prefer_ipv4_then_the_lower_index() {
    let (e, w) = (ethernet(5), wifi(8));
    let view = system_view(&[e, w], &[route(&e, Family::V6, 0, 0), v4(&w)], &[]);
    assert!(is(&primary(&view).unwrap(), &w));
    let view = system_view(&[w, e], &[v4(&w), v4(&e)], &[]);
    assert!(is(&primary(&view).unwrap(), &e));
}

#[test]
fn the_route_metric_and_the_interface_metric_add_up() {
    let (e, w) = (ethernet(5), wifi(8));
    let dear = RouteRow {
        metric: 30,
        ..v4(&e)
    };
    let view = system_view(&[e, w], &[dear, v4(&w)], &[metric(&e, 10), metric(&w, 35)]);
    assert!(is(&primary(&view).unwrap(), &w));
}

/// Needs a connected network, which a CI virtual machine has too. Prints only
/// the cost.
#[test]
fn this_machine_reads_as_online_with_a_counted_link() {
    let mut system = System::default();
    let started = std::time::Instant::now();
    let view = system.read().expect("system view");
    let first = started.elapsed();
    for _ in 0..19 {
        system.read().expect("system view");
    }
    println!(
        "read(): first {first:?}, mean of 20 {:?}",
        started.elapsed() / 20
    );
    let mut ids: Vec<&str> = view.interfaces.iter().map(|i| i.name.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), view.interfaces.len(), "names are unique");
    let route = select_primary_route(&view).expect("not offline");
    let links = active_links(&view, Some(&route));
    assert!(!links.is_empty(), "a link to count");
    assert!(links.iter().all(|i| i.counters.is_some()));
    assert!(links
        .iter()
        .any(|i| i.counters.is_some_and(|c| c.rx_bytes > 0)));
}

/// Prints what this PC reports right now, without names or addresses:
/// `cargo test -p platform-windows observe_this_pc -- --ignored --nocapture`.
#[test]
#[ignore = "reads the real network; run by hand"]
fn observe_this_pc() {
    let rows = ffi::interfaces().expect("interface table");
    println!(
        "{} rows, {} filter rows",
        rows.len(),
        rows.iter().filter(|r| r.filter).count()
    );
    let view = System::default().read().expect("system view");
    for i in &view.interfaces {
        if !i.up_running && i.kind == LinkKind::Other {
            continue;
        }
        println!(
            "idx {} {:?} up_running {} link_active {} station {} counters {:?}",
            i.index,
            i.kind,
            i.up_running,
            i.link_active,
            if i.station.is_some() {
                "present"
            } else {
                "absent"
            },
            i.counters
        );
    }
    let index_of = |name: &str| {
        view.interfaces
            .iter()
            .find(|i| i.name == name)
            .map(|i| i.index)
    };
    println!(
        "default routes (idx): {:?}",
        view.default_routes
            .iter()
            .map(|r| index_of(&r.interface))
            .collect::<Vec<_>>()
    );
    println!(
        "primary: {:?}",
        select_primary_route(&view).map(|p| (p.index, p.kind, p.via_tunnel))
    );
    let mut c = NetworkCollector::new(
        Box::new(System::default()),
        Box::new(FixtureProvider::absent()),
    );
    for second in 0..4u64 {
        let r = c.collect(second * 1000).value.unwrap();
        println!(
            "t={second}s {:?} kind {:?} tunnel {} links {:?} rate {:?} station {}",
            r.traffic.availability,
            r.traffic.route_kind,
            r.traffic.via_tunnel,
            r.traffic.links,
            r.traffic.rate,
            if r.wifi.station.is_some() {
                "present"
            } else {
                "absent"
            }
        );
        std::thread::sleep(std::time::Duration::from_millis(1000));
    }
}
