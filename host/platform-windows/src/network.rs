// SPDX-License-Identifier: GPL-3.0-only

//! Interfaces, their byte counters and the default routes.

use metrics::network::{NetworkSystem, SystemView};

#[derive(Default)]
pub struct System {
    _state: Option<u32>,
}

impl NetworkSystem for System {
    fn read(&mut self) -> Option<SystemView> {
        None
    }
}
