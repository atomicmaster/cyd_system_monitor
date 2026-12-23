// SPDX-License-Identifier: GPL-3.0-only

//! Storage: capacity of the system volume (30 s cache) and the read/write byte
//! rates totalled over every physical storage device (1 s).
//!
//! Each device keeps its own baseline: a device that appears makes the total
//! unavailable for one sample, one that disappears simply stops counting.
//! Where the numbers come from is in each platform crate.

use metrics::cache::{RefreshPolicy, SampleCache};
use metrics::storage::{DiskCounters, DiskIoSampler, DiskRate, StorageCapacityReading};
use metrics::{Collector, MetricAvailability, MetricSample};
use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::time::Duration;

/// How long a capacity sample is reused before the system volume is asked again.
pub const CAPACITY_REFRESH_MS: u64 = 30_000;

/// One second's storage collection: capacity with the age of its own sample,
/// and the disk rate. Capacity and I/O availability are independent.
#[derive(Debug, Clone, PartialEq)]
pub struct StorageReading {
    pub capacity: MetricSample<StorageCapacityReading>,
    /// Milliseconds since the capacity sample was taken (0 when unavailable).
    pub capacity_age_ms: u32,
    pub io: MetricSample<DiskRate>,
}

/// Capacity of the system volume, or `None` if the call fails or the numbers are impossible.
pub type CapacitySource = Box<dyn FnMut() -> Option<StorageCapacityReading>>;
/// Cumulative counters of every physical storage device, each with a stable
/// identity (a new identity is a new device with its own baseline), or `None`
/// if the devices cannot be listed.
pub type CounterSource = Box<dyn FnMut() -> Option<Vec<(String, DiskCounters)>>>;

/// How long one collection waits for a disk. Usually an answer takes a
/// millisecond or two.
const DISK_WAIT: Duration = Duration::from_millis(250);

/// `read` on a thread of its own, because a driver can hold a disk request for
/// as long as it likes (a disk that is being removed, or waking up) and the
/// display must not wait for it. A read that is late is `None`, as is every
/// further one until it ends; its answer is then too old and is dropped. There
/// is never a second thread.
fn bounded<T: Send + 'static>(
    mut read: impl FnMut() -> Option<T> + Send + 'static,
    wait: Duration,
) -> Box<dyn FnMut() -> Option<T>> {
    let (ask, asked) = mpsc::channel::<()>();
    let (answer, answers) = mpsc::channel();
    // It ends once the collector is gone. If it cannot start, every answer is
    // `None`.
    let _ = std::thread::Builder::new()
        .name("disk-reads".into())
        .spawn(move || {
            while asked.recv().is_ok() {
                if answer.send(read()).is_err() {
                    break;
                }
            }
        });
    let mut late = false;
    Box::new(move || {
        if late && matches!(answers.try_recv(), Err(TryRecvError::Empty)) {
            return None;
        }
        late = false;
        ask.send(()).ok()?;
        let result = answers.recv_timeout(wait);
        late = matches!(result, Err(RecvTimeoutError::Timeout));
        result.ok()?
    })
}

pub struct StorageCollector {
    capacity_source: CapacitySource,
    counter_source: CounterSource,
    capacity: SampleCache<StorageCapacityReading>,
    samplers: HashMap<String, DiskIoSampler>,
}

impl StorageCollector {
    pub fn new() -> Self {
        Self::with_sources(
            bounded(crate::os::storage::read_capacity, DISK_WAIT),
            bounded(crate::os::storage::physical_disk_counters, DISK_WAIT),
        )
    }

    pub fn with_sources(capacity_source: CapacitySource, counter_source: CounterSource) -> Self {
        Self {
            capacity_source,
            counter_source,
            // Until the first good read, `/` is asked every second.
            capacity: SampleCache::new(RefreshPolicy {
                refresh_ms: CAPACITY_REFRESH_MS,
                retry_until_sampled: true,
            }),
            samplers: HashMap::new(),
        }
    }

    fn capacity(&mut self, now_ms: u64) -> (MetricSample<StorageCapacityReading>, u32) {
        self.capacity
            .refresh_with(now_ms, || (self.capacity_source)());
        match self.capacity.get(now_ms) {
            // A refresh that failed keeps the last sample with its growing age;
            // the device marks it stale rather than showing a zero.
            Some(cached) => (MetricSample::available(*cached.value), cached.wire_age_ms()),
            None => (MetricSample::unavailable(MetricAvailability::Error), 0),
        }
    }

    fn io(&mut self, now_ms: u64) -> MetricSample<DiskRate> {
        let disks = match (self.counter_source)() {
            Some(disks) if !disks.is_empty() => disks,
            _ => {
                self.samplers.clear();
                return MetricSample::unavailable(MetricAvailability::Error);
            }
        };
        // Every device is sampled each second, so each keeps its baseline; a
        // device without one (just attached) leaves the total unavailable.
        let mut total = Some(DiskRate {
            read_bytes_per_s: 0,
            write_bytes_per_s: 0,
        });
        let mut availability = MetricAvailability::Available;
        for (device, counters) in &disks {
            let sample = self
                .samplers
                .entry(device.clone())
                .or_default()
                .sample(*counters, now_ms);
            match (sample.value, total) {
                (Some(rate), Some(sum)) => {
                    total = Some(DiskRate {
                        read_bytes_per_s: sum
                            .read_bytes_per_s
                            .saturating_add(rate.read_bytes_per_s),
                        write_bytes_per_s: sum
                            .write_bytes_per_s
                            .saturating_add(rate.write_bytes_per_s),
                    });
                }
                (None, _) => {
                    availability = sample.availability;
                    total = None;
                }
                (Some(_), None) => {}
            }
        }
        self.samplers
            .retain(|device, _| disks.iter().any(|(d, _)| d == device));
        match total {
            Some(rate) => MetricSample::available(rate),
            None => MetricSample::unavailable(availability),
        }
    }
}

impl Default for StorageCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for StorageCollector {
    type Reading = StorageReading;
    /// Always returns a reading; each half carries its own availability.
    fn collect(&mut self, now_ms: u64) -> MetricSample<StorageReading> {
        let (capacity, capacity_age_ms) = self.capacity(now_ms);
        let io = self.io(now_ms);
        MetricSample::available(StorageReading {
            capacity,
            capacity_age_ms,
            io,
        })
    }

    fn on_wake(&mut self) {
        self.capacity.expire();
        self.samplers.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn cap(total: u64, available: u64) -> StorageCapacityReading {
        StorageCapacityReading {
            total_bytes: total,
            available_bytes: available,
        }
    }

    fn counters(read: u64, write: u64, device: &str) -> Option<Vec<(String, DiskCounters)>> {
        Some(vec![(
            device.to_string(),
            DiskCounters {
                read_bytes: read,
                write_bytes: write,
            },
        )])
    }

    #[test]
    fn a_disk_that_hangs_costs_one_short_wait_and_its_late_answer_is_dropped() {
        let (release, gate) = mpsc::channel::<()>();
        let mut calls = 0;
        let mut read = bounded(
            move || {
                calls += 1;
                if calls == 2 {
                    let _ = gate.recv();
                }
                Some(calls)
            },
            Duration::from_millis(400),
        );
        assert_eq!(read(), Some(1));
        assert_eq!(read(), None);
        let started = std::time::Instant::now();
        for _ in 0..100 {
            assert_eq!(read(), None);
        }
        assert!(started.elapsed() < Duration::from_millis(400), "no wait");
        release.send(()).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(5);
        let next = loop {
            assert!(std::time::Instant::now() < end);
            if let Some(n) = read() {
                break n;
            }
        };
        assert_eq!(next, 3, "the second answer was late");
    }

    #[test]
    fn capacity_is_cached_for_30_seconds_with_its_own_age() {
        let calls = Rc::new(RefCell::new(0u32));
        let seen = calls.clone();
        let mut c = StorageCollector::with_sources(
            Box::new(move || {
                *seen.borrow_mut() += 1;
                Some(cap(500, 200 + u64::from(*seen.borrow())))
            }),
            Box::new(|| counters(0, 0, "disk0")),
        );
        let first = c.collect(1000).value.unwrap();
        assert_eq!(first.capacity_age_ms, 0);
        let later = c.collect(20_000).value.unwrap();
        assert_eq!(*calls.borrow(), 1, "no re-read inside 30 s");
        assert_eq!(later.capacity_age_ms, 19_000);
        assert_eq!(later.capacity.value, Some(cap(500, 201)));
        let refreshed = c.collect(31_000).value.unwrap();
        assert_eq!(*calls.borrow(), 2);
        assert_eq!(refreshed.capacity_age_ms, 0);
        assert_eq!(refreshed.capacity.value, Some(cap(500, 202)));
    }

    #[test]
    fn a_failed_capacity_read_is_an_error_first_and_keeps_the_old_sample_later() {
        let ok = Rc::new(RefCell::new(false));
        let flag = ok.clone();
        let mut c = StorageCollector::with_sources(
            Box::new(move || flag.borrow().then(|| cap(500, 100))),
            Box::new(|| counters(0, 0, "disk0")),
        );
        let none = c.collect(0).value.unwrap();
        assert_eq!(none.capacity.availability, MetricAvailability::Error);
        assert_eq!(none.capacity.value, None);
        *ok.borrow_mut() = true;
        assert!(c.collect(1000).value.unwrap().capacity.value.is_some());
        *ok.borrow_mut() = false;
        let kept = c.collect(31_000).value.unwrap();
        assert_eq!(kept.capacity.value, Some(cap(500, 100)));
        assert_eq!(kept.capacity_age_ms, 30_000, "the old sample keeps ageing");
    }

    #[test]
    fn a_wake_rereads_capacity_and_rebaselines_io_and_a_failed_reread_shows_the_sleep() {
        let calls = Rc::new(RefCell::new(0u32));
        let seen = calls.clone();
        let fail = Rc::new(RefCell::new(false));
        let failing = fail.clone();
        let mut n = 0u64;
        let mut c = StorageCollector::with_sources(
            Box::new(move || {
                *seen.borrow_mut() += 1;
                (!*failing.borrow()).then(|| cap(500, 200))
            }),
            Box::new(move || {
                n += 1;
                counters(n * 1_000, n * 1_000, "disk0")
            }),
        );
        c.collect(1_000);
        assert!(c.collect(2_000).value.unwrap().io.value.is_some());
        // A 10 s sleep: shorter than the 30 s capacity cadence, but the
        // capacity is read again at once and the rate starts over.
        c.on_wake();
        let woke = c.collect(12_000).value.unwrap();
        assert_eq!(*calls.borrow(), 2, "capacity re-read on wake");
        assert_eq!(woke.capacity_age_ms, 0);
        assert_eq!(
            woke.io.availability,
            MetricAvailability::TemporarilyUnavailable
        );
        // After a two-hour sleep a failed re-read keeps the old sample aged by
        // the sleep, so the device shows it stale rather than seconds old.
        *fail.borrow_mut() = true;
        c.on_wake();
        let late = c.collect(12_000 + 7_200_000).value.unwrap();
        assert_eq!(late.capacity.value, Some(cap(500, 200)));
        assert_eq!(late.capacity_age_ms, 7_200_000);
        assert_eq!(late.io.value, None);
    }

    #[test]
    fn io_needs_a_baseline_and_capacity_stays_available_meanwhile() {
        let mut n = 0u64;
        let mut c = StorageCollector::with_sources(
            Box::new(|| Some(cap(500, 200))),
            Box::new(move || {
                n += 1;
                counters(n * 1_000_000, n * 500_000, "disk0")
            }),
        );
        let first = c.collect(0).value.unwrap();
        assert_eq!(first.capacity.availability, MetricAvailability::Available);
        assert_eq!(
            first.io.availability,
            MetricAvailability::TemporarilyUnavailable
        );
        let second = c.collect(1000).value.unwrap();
        assert_eq!(
            second.io.value,
            Some(DiskRate {
                read_bytes_per_s: 1_000_000,
                write_bytes_per_s: 500_000
            })
        );
    }

    #[test]
    fn a_new_backing_device_or_lost_source_rebaselines() {
        let script = Rc::new(RefCell::new(None));
        let feed = script.clone();
        let mut c = StorageCollector::with_sources(
            Box::new(|| Some(cap(500, 200))),
            Box::new(move || feed.borrow().clone()),
        );
        *script.borrow_mut() = counters(1_000, 1_000, "disk0");
        c.collect(0);
        *script.borrow_mut() = counters(3_000, 1_000, "disk0");
        assert!(c.collect(1000).value.unwrap().io.value.is_some());
        // Another device with smaller counters is not a "decrease" but a new baseline.
        *script.borrow_mut() = counters(9_000_000, 9_000_000, "disk4");
        assert_eq!(c.collect(2000).value.unwrap().io.value, None);
        *script.borrow_mut() = counters(9_001_000, 9_000_000, "disk4");
        assert_eq!(
            c.collect(3000)
                .value
                .unwrap()
                .io
                .value
                .unwrap()
                .read_bytes_per_s,
            1_000
        );
        // The source failing is an error and forgets the baseline.
        *script.borrow_mut() = None;
        let lost = c.collect(4000).value.unwrap();
        assert_eq!(lost.io.availability, MetricAvailability::Error);
        assert_eq!(lost.capacity.availability, MetricAvailability::Available);
        *script.borrow_mut() = counters(9_002_000, 9_000_000, "disk4");
        assert_eq!(c.collect(5000).value.unwrap().io.value, None);
    }

    fn disks(list: &[(&str, u64, u64)]) -> Option<Vec<(String, DiskCounters)>> {
        Some(
            list.iter()
                .map(|(device, read, write)| {
                    (
                        device.to_string(),
                        DiskCounters {
                            read_bytes: *read,
                            write_bytes: *write,
                        },
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn io_is_the_total_over_every_physical_disk() {
        let script = Rc::new(RefCell::new(disks(&[
            ("internal", 0, 0),
            ("external", 0, 0),
        ])));
        let feed = script.clone();
        let mut c = StorageCollector::with_sources(
            Box::new(|| Some(cap(500, 100))),
            Box::new(move || feed.borrow().clone()),
        );
        c.collect(0);
        *script.borrow_mut() = disks(&[("internal", 1_000, 500), ("external", 4_000, 8_000)]);
        let io = c.collect(1000).value.unwrap().io;
        assert_eq!(
            io.value,
            Some(DiskRate {
                read_bytes_per_s: 5_000,
                write_bytes_per_s: 8_500
            })
        );
    }

    #[test]
    fn an_attached_disk_needs_a_baseline_and_a_removed_one_stops_counting() {
        let script = Rc::new(RefCell::new(disks(&[("internal", 0, 0)])));
        let feed = script.clone();
        let mut c = StorageCollector::with_sources(
            Box::new(|| Some(cap(500, 100))),
            Box::new(move || feed.borrow().clone()),
        );
        c.collect(0);
        *script.borrow_mut() = disks(&[("internal", 1_000, 0)]);
        assert!(c.collect(1000).value.unwrap().io.value.is_some());
        // A USB disk plugged in: no baseline for it yet, so no total this second.
        *script.borrow_mut() = disks(&[("internal", 2_000, 0), ("usb", 70_000, 0)]);
        let attached = c.collect(2000).value.unwrap().io;
        assert_eq!(
            (attached.availability, attached.value),
            (MetricAvailability::TemporarilyUnavailable, None)
        );
        *script.borrow_mut() = disks(&[("internal", 3_000, 0), ("usb", 90_000, 0)]);
        assert_eq!(
            c.collect(3000)
                .value
                .unwrap()
                .io
                .value
                .unwrap()
                .read_bytes_per_s,
            21_000
        );
        // Ejected: the internal disk's total carries on.
        *script.borrow_mut() = disks(&[("internal", 4_000, 0)]);
        assert_eq!(
            c.collect(4000)
                .value
                .unwrap()
                .io
                .value
                .unwrap()
                .read_bytes_per_s,
            1_000
        );
    }

    #[test]
    fn the_real_collector_yields_capacity_then_a_rate_on_the_second_sample() {
        let mut collector = StorageCollector::new();
        let first = collector.collect(0).value.unwrap();
        assert_eq!(first.capacity.availability, MetricAvailability::Available);
        assert_eq!(first.io.value, None, "the first I/O sample is a baseline");
        std::thread::sleep(std::time::Duration::from_millis(1000));
        let second = collector.collect(1000).value.unwrap();
        println!("storage collector: {second:?}");
        assert_eq!(second.io.availability, MetricAvailability::Available);
        assert_eq!(second.capacity_age_ms, 1000);
    }
}
