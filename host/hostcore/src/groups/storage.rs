// SPDX-License-Identifier: GPL-3.0-only

//! Root storage (group key 6).

use metrics::Collector;
use platform_macos::storage::{StorageCollector, StorageReading};
use protocol::{Availability, Snapshot, StorageSnapshot};

use super::{availability, without_value, worst, Group, Report};

impl Group for StorageCollector {
    fn collect_into(&mut self, now_ms: u64, snapshot: &mut Snapshot, report: &mut Report) {
        snapshot.storage = storage_snapshot(self.collect(now_ms).value);
        if let Some(g) = &snapshot.storage {
            report.status("storage", worst(g.capacity_availability, g.io_availability));
            report.line(storage_line(g));
        }
    }

    fn wake(&mut self) {
        self.on_wake();
    }
}

/// The wire group for one second of storage collection. A half that is not
/// available carries zero values and its availability; capacity and I/O are
/// independent.
fn storage_snapshot(reading: Option<StorageReading>) -> Option<StorageSnapshot> {
    let reading = reading?;
    let capacity = reading
        .capacity
        .value
        .filter(|c| c.available_bytes <= c.total_bytes);
    let io = reading.io.value;
    Some(StorageSnapshot {
        capacity_availability: match capacity {
            Some(_) => Availability::Available,
            None => without_value(reading.capacity.availability),
        },
        total_bytes: capacity.map_or(0, |c| c.total_bytes),
        available_bytes: capacity.map_or(0, |c| c.available_bytes),
        capacity_age_ms: if capacity.is_some() {
            reading.capacity_age_ms
        } else {
            0
        },
        io_availability: availability(reading.io.availability),
        read_bytes_per_s: io.map_or(0, |r| r.read_bytes_per_s),
        write_bytes_per_s: io.map_or(0, |r| r.write_bytes_per_s),
        io_age_ms: 0,
    })
}

/// The CLI's per-second line. A half that is not available says so, with its
/// availability, instead of printing the zero it carries on the wire.
fn storage_line(g: &StorageSnapshot) -> String {
    let capacity = if g.capacity_availability == Availability::Available {
        format!(
            "{:.1} / {:.1} GB",
            g.total_bytes.saturating_sub(g.available_bytes) as f64 / 1e9,
            g.total_bytes as f64 / 1e9
        )
    } else {
        format!("capacity unavailable ({:?})", g.capacity_availability)
    };
    let io = if g.io_availability == Availability::Available {
        format!(
            "read {} B/s  write {} B/s",
            g.read_bytes_per_s, g.write_bytes_per_s
        )
    } else {
        format!("io unavailable ({:?})", g.io_availability)
    };
    format!("storage {capacity}  {io}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group() -> StorageSnapshot {
        StorageSnapshot {
            capacity_availability: Availability::Available,
            total_bytes: 500_000_000_000,
            available_bytes: 200_000_000_000,
            capacity_age_ms: 0,
            io_availability: Availability::Available,
            read_bytes_per_s: 12_300_000,
            write_bytes_per_s: 4_500_000,
            io_age_ms: 0,
        }
    }

    #[test]
    fn the_log_line_for_available_storage_keeps_its_format() {
        assert_eq!(
            storage_line(&group()),
            "storage 300.0 / 500.0 GB  read 12300000 B/s  write 4500000 B/s"
        );
    }

    #[test]
    fn unavailable_storage_is_not_printed_as_zero() {
        let down = StorageSnapshot {
            capacity_availability: Availability::TemporarilyUnavailable,
            total_bytes: 0,
            available_bytes: 0,
            io_availability: Availability::Error,
            read_bytes_per_s: 0,
            write_bytes_per_s: 0,
            ..group()
        };
        let line = storage_line(&down);
        assert_eq!(
            line,
            "storage capacity unavailable (TemporarilyUnavailable)  io unavailable (Error)"
        );
        assert!(
            !line.contains("0.0 GB") && !line.contains("0 B/s"),
            "{line}"
        );

        // The halves are independent.
        let half = StorageSnapshot {
            io_availability: Availability::TemporarilyUnavailable,
            read_bytes_per_s: 0,
            write_bytes_per_s: 0,
            ..group()
        };
        assert_eq!(
            storage_line(&half),
            "storage 300.0 / 500.0 GB  io unavailable (TemporarilyUnavailable)"
        );
    }
}
