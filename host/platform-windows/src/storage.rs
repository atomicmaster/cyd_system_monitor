// SPDX-License-Identifier: GPL-3.0-only

//! Capacity of the system volume and the byte counters of physical disks.

use metrics::storage::{DiskCounters, StorageCapacityReading};

/// Capacity of the system volume.
pub fn read_capacity() -> Option<StorageCapacityReading> {
    None
}

/// The counters of every physical disk, each keyed by a stable identity, or
/// `None` when the disks cannot be listed.
pub fn physical_disk_counters() -> Option<Vec<(String, DiskCounters)>> {
    None
}
