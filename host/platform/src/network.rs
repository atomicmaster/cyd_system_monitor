// SPDX-License-Identifier: GPL-3.0-only

//! The network collector over the real system (TB05). Interfaces, counters and
//! routes come from the platform crate, WiFi context only through the provider
//! seam (`metrics::wifi_context`, `docs/wifi-context-provider.md`).

use metrics::network::NetworkCollector;
use metrics::wifi_context::WifiContextProvider;

/// A collector over the real system and the given provider (the socket
/// server's tracker in the daemon, a fixture in tests and scenarios).
pub fn collector(provider: Box<dyn WifiContextProvider>) -> NetworkCollector {
    NetworkCollector::new(Box::new(crate::os::network::System::default()), provider)
}
