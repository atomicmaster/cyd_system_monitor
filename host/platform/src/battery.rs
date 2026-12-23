// SPDX-License-Identifier: GPL-3.0-only

//! Battery (TB06): charge/state from the system's power API (30 s, or at once
//! when the providing power source changes) and best-effort condition from a
//! source that may be slow (1 h).
//!
//! The two are independent halves with their own availability and sample age.
//! The slow half never blocks `collect`: it runs on a background thread and
//! `collect` only reads the cached result, so the one-second loop never waits
//! on it. A failed refresh keeps the last good sample with its growing age;
//! the device marks it stale rather than showing a zero. A batteryless host is
//! `Absent` for both halves, never a zero charge.

use std::sync::{Arc, Condvar, Mutex};

use metrics::battery::{
    BatteryChargeReading, BatteryConditionReading, ChargeProbe, PowerProfile, PowerReading,
    ProfileError, ProfileFailure,
};
use metrics::cache::{RefreshPolicy, SampleCache};
use metrics::{Collector, MetricAvailability, MetricSample};

/// Charge is re-read this often (and immediately when the power source changes).
pub const CHARGE_REFRESH_MS: u64 = 30_000;
/// The slow condition source is re-run this often after a success.
pub const CONDITION_REFRESH_MS: u64 = 3_600_000;
/// ... and after a failure, sooner, so a transient error does not cost an hour.
pub const CONDITION_RETRY_MS: u64 = 300_000;
/// A run that has not reported this long after it started is abandoned (its
/// thread is left to finish on its own; its late answer is discarded).
pub const CONDITION_ABANDON_MS: u64 = 15_000;
/// Power draw is sampled at the one-second snapshot cadence.
pub const POWER_REFRESH_MS: u64 = 1_000;
/// If the very first power read has not returned after this long, report Error
/// rather than staying TemporarilyUnavailable forever.
pub const POWER_STALL_MS: u64 = 15_000;

/// One cached power-draw sample, collected on a batteryless host.
#[derive(Debug, Clone, PartialEq)]
pub struct PowerSample {
    pub cpu: MetricSample<u32>,
    pub gpu: MetricSample<u32>,
    pub age_ms: u32,
}

/// One second's battery collection. Each half carries its own availability and
/// the age of its own sample. `power` is collected only when `charge` is
/// `Absent`.
#[derive(Debug, Clone, PartialEq)]
pub struct BatteryReading {
    pub charge: MetricSample<BatteryChargeReading>,
    pub charge_age_ms: u32,
    pub condition: MetricSample<BatteryConditionReading>,
    pub condition_age_ms: u32,
    pub power: Option<PowerSample>,
}

/// Persistent power reader owned by the single `"power-draw"` worker thread.
pub trait PowerReader: Send {
    fn read(&mut self) -> PowerReading;
    fn on_wake(&mut self) {}
}

impl PowerReader for crate::os::battery::PowerSource {
    fn read(&mut self) -> PowerReading {
        crate::os::battery::PowerSource::read(self)
    }

    fn on_wake(&mut self) {
        crate::os::battery::PowerSource::on_wake(self)
    }
}

pub type PowerFactory = Arc<dyn Fn() -> Box<dyn PowerReader> + Send + Sync>;

pub type ChargeSource = Box<dyn FnMut() -> ChargeProbe>;
/// The providing power source ("AC Power", "Battery Power"), to notice a change.
pub type PowerSourceProbe = Box<dyn FnMut() -> Option<String>>;
/// The slow source: runs on a background thread and may take arbitrarily long.
pub type ProfileRunner = Arc<dyn Fn() -> Result<PowerProfile, ProfileFailure> + Send + Sync>;

#[derive(Debug, Clone, Copy)]
enum ConditionCache {
    None,
    Absent,
    Sample(BatteryConditionReading, u64),
}

#[derive(Default)]
struct Slot {
    generation: u64,
    started_ms: Option<u64>,
    done: Option<(u64, Result<PowerProfile, ProfileFailure>)>,
}

#[derive(Default)]
struct PowerSlot {
    stop: bool,
    wake_epoch: u64,
    request_seq: u64,
    request_now_ms: u64,
    next_read_ms: u64,
    first_request_ms: Option<u64>,
    latest: Option<(u64, PowerReading)>,
}

/// One persistent background worker thread for CPU package and GPU power draw.
/// Started lazily only on a batteryless host and stopped on drop. Never spawns
/// a second thread if the driver hangs; `collect` only reads the cached slot.
struct PowerWorker {
    shared: Arc<(Mutex<PowerSlot>, Condvar)>,
}

impl PowerWorker {
    fn spawn(factory: PowerFactory) -> Option<Self> {
        let shared = Arc::new((Mutex::new(PowerSlot::default()), Condvar::new()));
        let worker_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("power-draw".into())
            .spawn(move || power_worker_loop(factory, worker_shared))
            .ok()?;
        Some(Self { shared })
    }

    fn collect(&self, now_ms: u64) -> PowerSample {
        let (lock, wake) = &*self.shared;
        let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());
        if now_ms >= slot.next_read_ms {
            slot.request_seq = slot.request_seq.wrapping_add(1);
            slot.request_now_ms = now_ms;
            slot.next_read_ms = now_ms.saturating_add(POWER_REFRESH_MS);
            if slot.first_request_ms.is_none() {
                slot.first_request_ms = Some(now_ms);
            }
            wake.notify_one();
        }
        // A driver that hangs, also in the first read after a wake.
        let stalled = slot
            .first_request_ms
            .is_some_and(|start| now_ms.saturating_sub(start) > POWER_STALL_MS);
        match &slot.latest {
            Some((sampled_ms, reading)) => {
                let has_any = reading.cpu.value.is_some() || reading.gpu.value.is_some();
                let source = |sample: &MetricSample<u32>| match sample.availability {
                    MetricAvailability::TemporarilyUnavailable if stalled => {
                        MetricSample::unavailable(MetricAvailability::Error)
                    }
                    _ => sample.clone(),
                };
                PowerSample {
                    cpu: source(&reading.cpu),
                    gpu: source(&reading.gpu),
                    age_ms: if has_any { age(now_ms, *sampled_ms) } else { 0 },
                }
            }
            None => {
                let availability = if stalled {
                    MetricAvailability::Error
                } else {
                    MetricAvailability::TemporarilyUnavailable
                };
                PowerSample {
                    cpu: MetricSample::unavailable(availability),
                    gpu: MetricSample::unavailable(availability),
                    age_ms: 0,
                }
            }
        }
    }

    fn on_wake(&self) {
        let (lock, wake) = &*self.shared;
        let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());
        slot.wake_epoch = slot.wake_epoch.wrapping_add(1);
        slot.next_read_ms = 0;
        slot.first_request_ms = None;
        // Keep permanently unsupported/absent sources so a host with no power
        // sensors never flickers out of "No battery", while resetting any
        // live/transient source to TemporarilyUnavailable until re-sampled.
        if let Some((_, reading)) = &mut slot.latest {
            let reset_source = |sample: &mut MetricSample<u32>| {
                if !matches!(
                    sample.availability,
                    MetricAvailability::Unsupported | MetricAvailability::Absent
                ) {
                    *sample = MetricSample::unavailable(MetricAvailability::TemporarilyUnavailable);
                }
            };
            reset_source(&mut reading.cpu);
            reset_source(&mut reading.gpu);
        }
        wake.notify_one();
    }
}

impl Drop for PowerWorker {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());
        slot.stop = true;
        wake.notify_all();
    }
}

fn power_worker_loop(factory: PowerFactory, shared: Arc<(Mutex<PowerSlot>, Condvar)>) {
    let mut reader: Option<Box<dyn PowerReader>> = None;
    let mut handled_seq = 0u64;
    let mut handled_epoch = 0u64;
    let (lock, wake) = &*shared;
    loop {
        let (req_now_ms, req_epoch, woke) = {
            let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !slot.stop && slot.request_seq == handled_seq && slot.wake_epoch == handled_epoch
            {
                slot = wake.wait(slot).unwrap_or_else(|e| e.into_inner());
            }
            if slot.stop {
                break;
            }
            let woke = slot.wake_epoch != handled_epoch;
            handled_epoch = slot.wake_epoch;
            if slot.request_seq == handled_seq {
                // Only a wake arrived before the next collect; reset baseline now.
                drop(slot);
                if woke {
                    if let Some(r) = reader.as_mut() {
                        r.on_wake();
                    }
                }
                continue;
            }
            handled_seq = slot.request_seq;
            (slot.request_now_ms, slot.wake_epoch, woke)
        };
        let r = reader.get_or_insert_with(|| factory());
        if woke {
            r.on_wake();
        }
        let reading = r.read();
        let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());
        if slot.stop {
            break;
        }
        if slot.wake_epoch == req_epoch {
            slot.latest = Some((req_now_ms, reading));
            slot.first_request_ms = None;
        }
    }
}

pub struct BatteryCollector {
    charge_source: ChargeSource,
    power_source: PowerSourceProbe,
    charge: SampleCache<BatteryChargeReading>,
    /// The latest probe found no internal battery.
    no_battery: bool,
    /// The providing power source at the latest probe (`None` before one).
    charge_power_source: Option<Option<String>>,
    runner: ProfileRunner,
    slot: Arc<Mutex<Slot>>,
    condition: ConditionCache,
    condition_failure: Option<ProfileFailure>,
    next_condition_ms: u64,
    power_supported: bool,
    power_factory: PowerFactory,
    power_worker: Option<PowerWorker>,
    power_spawn_failed: bool,
}

impl BatteryCollector {
    pub fn new() -> Self {
        Self::with_sources(
            Box::new(crate::os::battery::read_charge),
            Box::new(crate::os::battery::providing_power_source),
            Arc::new(crate::os::battery::read_condition),
        )
        .with_power_source(
            crate::os::battery::POWER_SUPPORTED,
            Arc::new(|| Box::new(crate::os::battery::PowerSource::new())),
        )
    }

    pub fn with_sources(
        charge_source: ChargeSource,
        power_source: PowerSourceProbe,
        runner: ProfileRunner,
    ) -> Self {
        Self {
            charge_source,
            power_source,
            charge: SampleCache::new(RefreshPolicy {
                refresh_ms: CHARGE_REFRESH_MS,
                retry_until_sampled: false,
            }),
            no_battery: false,
            charge_power_source: None,
            runner,
            slot: Arc::new(Mutex::new(Slot::default())),
            condition: ConditionCache::None,
            condition_failure: None,
            next_condition_ms: 0,
            power_supported: false,
            power_factory: Arc::new(|| Box::new(UnsupportedPowerReader)),
            power_worker: None,
            power_spawn_failed: false,
        }
    }

    /// Configures the power-draw reader used when `charge` is `Absent`.
    pub fn with_power_source(mut self, supported: bool, factory: PowerFactory) -> Self {
        self.power_supported = supported;
        self.power_factory = factory;
        self
    }

    fn power(&mut self, charge_absent: bool, now_ms: u64) -> Option<PowerSample> {
        if !charge_absent {
            // Never probed beside a battery. A worker there is keeps waiting:
            // one stuck in a driver could not be stopped, and a new one for
            // each change would add up.
            return None;
        }
        if !self.power_supported {
            return Some(PowerSample {
                cpu: MetricSample::unavailable(MetricAvailability::Unsupported),
                gpu: MetricSample::unavailable(MetricAvailability::Unsupported),
                age_ms: 0,
            });
        }
        if self.power_worker.is_none() && !self.power_spawn_failed {
            match PowerWorker::spawn(Arc::clone(&self.power_factory)) {
                Some(worker) => self.power_worker = Some(worker),
                None => self.power_spawn_failed = true,
            }
        }
        match &self.power_worker {
            Some(worker) => Some(worker.collect(now_ms)),
            None => Some(PowerSample {
                cpu: MetricSample::unavailable(MetricAvailability::Error),
                gpu: MetricSample::unavailable(MetricAvailability::Error),
                age_ms: 0,
            }),
        }
    }

    fn charge(&mut self, now_ms: u64) -> (MetricSample<BatteryChargeReading>, u32) {
        let power_source = (self.power_source)();
        if self
            .charge_power_source
            .as_ref()
            .is_some_and(|last| *last != power_source)
        {
            self.charge.expire(); // plugged or unplugged: read the charge now
        }
        if self.charge.begin_refresh(now_ms) {
            self.charge_power_source = Some(power_source);
            match (self.charge_source)() {
                ChargeProbe::Battery(reading) => {
                    self.charge.succeed(reading, now_ms);
                    self.no_battery = false;
                }
                ChargeProbe::NoBattery => {
                    self.charge.clear();
                    self.no_battery = true;
                }
                // A failed refresh keeps the last good sample and its age.
                ChargeProbe::Failed => {
                    self.charge.fail(now_ms);
                    self.no_battery = false;
                }
            }
        }
        match self.charge.get(now_ms) {
            Some(cached) => (MetricSample::available(*cached.value), cached.wire_age_ms()),
            None if self.no_battery => (MetricSample::unavailable(MetricAvailability::Absent), 0),
            None => (MetricSample::unavailable(MetricAvailability::Error), 0),
        }
    }

    /// Applies a finished run and starts the next one when due. Never waits.
    fn condition(&mut self, now_ms: u64) -> (MetricSample<BatteryConditionReading>, u32) {
        let (finished, abandoned) = {
            let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            let finished = slot.done.take();
            let abandoned = finished.is_none()
                && slot
                    .started_ms
                    .is_some_and(|s| now_ms.saturating_sub(s) > CONDITION_ABANDON_MS);
            if finished.is_some() || abandoned {
                slot.started_ms = None;
                if abandoned {
                    slot.generation += 1; // a late answer from that run is dropped
                }
            }
            (finished, abandoned)
        };
        match finished {
            Some((started_ms, Ok(PowerProfile::Battery(reading)))) => {
                self.condition = ConditionCache::Sample(reading, started_ms);
                self.condition_failure = None;
                self.next_condition_ms = started_ms.saturating_add(CONDITION_REFRESH_MS);
            }
            Some((started_ms, Ok(PowerProfile::NoBattery))) => {
                self.condition = ConditionCache::Absent;
                self.condition_failure = None;
                self.next_condition_ms = started_ms.saturating_add(CONDITION_REFRESH_MS);
            }
            Some((_, Err(failure))) => {
                self.condition_failure = Some(failure);
                self.next_condition_ms = now_ms.saturating_add(CONDITION_RETRY_MS);
            }
            None if abandoned => {
                self.condition_failure = Some(ProfileFailure::Timeout);
                self.next_condition_ms = now_ms.saturating_add(CONDITION_RETRY_MS);
            }
            None => {}
        }
        self.start_run_if_due(now_ms);
        match self.condition {
            ConditionCache::Sample(reading, at) => {
                (MetricSample::available(reading), age(now_ms, at))
            }
            ConditionCache::Absent => (MetricSample::unavailable(MetricAvailability::Absent), 0),
            ConditionCache::None => (
                MetricSample::unavailable(match self.condition_failure {
                    None => MetricAvailability::TemporarilyUnavailable,
                    Some(ProfileFailure::Profile(
                        ProfileError::NoPowerSection | ProfileError::NoUsableFields,
                    )) => MetricAvailability::Unsupported,
                    Some(_) => MetricAvailability::Error,
                }),
                0,
            ),
        }
    }

    fn start_run_if_due(&mut self, now_ms: u64) {
        if now_ms < self.next_condition_ms {
            return;
        }
        let generation = {
            let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if slot.started_ms.is_some() {
                return;
            }
            slot.started_ms = Some(now_ms);
            slot.generation
        };
        let runner = Arc::clone(&self.runner);
        let slot = Arc::clone(&self.slot);
        let spawned = std::thread::Builder::new()
            .name("battery-condition".into())
            .spawn(move || {
                let result = runner();
                let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
                if slot.generation == generation {
                    slot.done = Some((now_ms, result));
                }
            });
        if spawned.is_err() {
            let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            slot.started_ms = None;
            self.condition_failure = Some(ProfileFailure::Spawn);
            self.next_condition_ms = now_ms.saturating_add(CONDITION_RETRY_MS);
        }
    }
}

struct UnsupportedPowerReader;

impl PowerReader for UnsupportedPowerReader {
    fn read(&mut self) -> PowerReading {
        PowerReading {
            cpu: MetricSample::unavailable(MetricAvailability::Unsupported),
            gpu: MetricSample::unavailable(MetricAvailability::Unsupported),
        }
    }
}

fn age(now_ms: u64, sampled_ms: u64) -> u32 {
    now_ms.saturating_sub(sampled_ms).min(u32::MAX.into()) as u32
}

impl Default for BatteryCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for BatteryCollector {
    type Reading = BatteryReading;
    /// Always returns a reading; each half carries its own availability. Never
    /// blocks: the slow condition and power sources run on their own threads.
    fn collect(&mut self, now_ms: u64) -> MetricSample<BatteryReading> {
        let (charge, charge_age_ms) = self.charge(now_ms);
        let (condition, condition_age_ms) = self.condition(now_ms);
        let power = self.power(charge.availability == MetricAvailability::Absent, now_ms);
        MetricSample::available(BatteryReading {
            charge,
            charge_age_ms,
            condition,
            condition_age_ms,
            power,
        })
    }

    /// The charge is read again before the next snapshot, and any active
    /// power-draw worker drops its pre-sleep baseline. The hourly condition is
    /// not re-run: its sleep-inclusive age already says how old it is, and it
    /// is re-run when that age makes it due.
    fn on_wake(&mut self) {
        self.charge.expire();
        if let Some(worker) = &self.power_worker {
            worker.on_wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metrics::battery::{BatteryCondition, BatteryState};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    fn charge(per_mille: u16) -> ChargeProbe {
        ChargeProbe::Battery(BatteryChargeReading {
            per_mille,
            state: BatteryState::Discharging,
            time_remaining_min: Some(90),
        })
    }

    fn health() -> BatteryConditionReading {
        BatteryConditionReading {
            max_capacity_per_mille: Some(910),
            condition: BatteryCondition::Normal,
            cycle_count: Some(312),
        }
    }

    fn quick_runner(result: Result<PowerProfile, ProfileFailure>) -> ProfileRunner {
        Arc::new(move || result)
    }

    /// Polls `collect` until the background result lands (bounded).
    fn settle(collector: &mut BatteryCollector, now_ms: u64) -> BatteryReading {
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(5));
            let reading = collector.collect(now_ms).value.unwrap();
            if reading.condition.availability != MetricAvailability::TemporarilyUnavailable {
                return reading;
            }
        }
        panic!("the background run never reported");
    }

    fn fixed_charge(probe: ChargeProbe) -> (ChargeSource, PowerSourceProbe) {
        (
            Box::new(move || probe),
            Box::new(|| Some("Battery Power".to_string())),
        )
    }

    #[test]
    fn charge_is_cached_for_30_seconds_with_its_own_age() {
        let calls = Rc::new(Cell::new(0));
        let counter = Rc::clone(&calls);
        let mut c = BatteryCollector::with_sources(
            Box::new(move || {
                counter.set(counter.get() + 1);
                charge(870)
            }),
            Box::new(|| Some("Battery Power".to_string())),
            quick_runner(Ok(PowerProfile::Battery(health()))),
        );
        let r = c.collect(1000).value.unwrap();
        assert_eq!(
            (r.charge.value.unwrap().per_mille, r.charge_age_ms),
            (870, 0)
        );
        let r = c.collect(20_000).value.unwrap();
        assert_eq!(r.charge_age_ms, 19_000, "the age grows between samples");
        assert_eq!(calls.get(), 1);
        c.collect(31_000);
        assert_eq!(calls.get(), 2, "re-read after 30 s");
        assert_eq!(c.collect(31_000).value.unwrap().charge_age_ms, 0);
    }

    #[test]
    fn a_wake_rereads_the_charge_and_a_failed_reread_shows_the_sleep() {
        let reads = Rc::new(Cell::new(0u32));
        let counter = Rc::clone(&reads);
        let mut c = BatteryCollector::with_sources(
            Box::new(move || {
                counter.set(counter.get() + 1);
                match counter.get() {
                    1 => charge(800),
                    2 => charge(640),
                    _ => ChargeProbe::Failed,
                }
            }),
            Box::new(|| Some("Battery Power".to_string())),
            quick_runner(Ok(PowerProfile::NoBattery)),
        );
        assert_eq!(c.collect(1_000).value.unwrap().charge_age_ms, 0);
        c.collect(5_000);
        assert_eq!(reads.get(), 1);
        // A 10 s sleep: inside the 30 s cadence, yet the charge is re-read
        // before the next snapshot instead of re-sending 80% as current.
        c.on_wake();
        let r = c.collect(15_000).value.unwrap();
        assert_eq!(reads.get(), 2);
        assert_eq!(
            (r.charge.value.unwrap().per_mille, r.charge_age_ms),
            (640, 0)
        );
        // Two hours asleep and the re-read fails: the old charge is kept with
        // its sleep-inclusive age (stale on the device), never as fresh.
        c.on_wake();
        let r = c.collect(15_000 + 7_200_000).value.unwrap();
        assert_eq!(reads.get(), 3);
        assert_eq!(
            (r.charge.value.unwrap().per_mille, r.charge_age_ms),
            (640, 7_200_000)
        );
    }

    #[test]
    fn a_power_source_change_resamples_at_once() {
        let source = Rc::new(Cell::new("AC Power"));
        let seen = Rc::clone(&source);
        let reads = Rc::new(Cell::new(0u16));
        let counter = Rc::clone(&reads);
        let mut c = BatteryCollector::with_sources(
            Box::new(move || {
                counter.set(counter.get() + 1);
                charge(500 + counter.get())
            }),
            Box::new(move || Some(seen.get().to_string())),
            quick_runner(Ok(PowerProfile::NoBattery)),
        );
        c.collect(1000);
        c.collect(2000);
        assert_eq!(reads.get(), 1);
        source.set("Battery Power"); // unplugged
        let r = c.collect(3000).value.unwrap();
        assert_eq!(reads.get(), 2, "resampled well before the 30 s cadence");
        assert_eq!(
            (r.charge.value.unwrap().per_mille, r.charge_age_ms),
            (502, 0)
        );
    }

    #[test]
    fn a_batteryless_host_is_absent_for_both_halves_never_zero() {
        let (charge_source, power) = fixed_charge(ChargeProbe::NoBattery);
        let mut c = BatteryCollector::with_sources(
            charge_source,
            power,
            quick_runner(Ok(PowerProfile::NoBattery)),
        );
        let r = settle(&mut c, 1000);
        assert_eq!(r.charge.availability, MetricAvailability::Absent);
        assert_eq!(r.charge.value, None);
        assert_eq!(r.condition.availability, MetricAvailability::Absent);
        assert_eq!(r.condition.value, None);
    }

    #[test]
    fn a_failed_charge_read_is_an_error_first_and_keeps_the_old_sample_later() {
        let probes = Rc::new(Cell::new(0));
        let n = Rc::clone(&probes);
        let mut c = BatteryCollector::with_sources(
            Box::new(move || {
                n.set(n.get() + 1);
                if n.get() == 2 {
                    ChargeProbe::Failed
                } else {
                    charge(700)
                }
            }),
            Box::new(|| None),
            quick_runner(Ok(PowerProfile::NoBattery)),
        );
        let r = c.collect(0).value.unwrap();
        assert_eq!(r.charge.value.unwrap().per_mille, 700);
        let r = c.collect(30_000).value.unwrap();
        assert_eq!(probes.get(), 2);
        assert_eq!(
            (r.charge.value.unwrap().per_mille, r.charge_age_ms),
            (700, 30_000),
            "the failed refresh kept the old sample, aging"
        );
        let mut failing = BatteryCollector::with_sources(
            Box::new(|| ChargeProbe::Failed),
            Box::new(|| None),
            quick_runner(Ok(PowerProfile::NoBattery)),
        );
        let r = failing.collect(0).value.unwrap();
        assert_eq!(r.charge.availability, MetricAvailability::Error);
        assert_eq!(r.charge.value, None);
    }

    #[test]
    fn condition_arrives_from_the_background_thread_and_is_cached_for_an_hour() {
        let runs = Arc::new(Mutex::new(0u32));
        let counter = Arc::clone(&runs);
        let runner: ProfileRunner = Arc::new(move || {
            *counter.lock().unwrap() += 1;
            Ok(PowerProfile::Battery(health()))
        });
        let (charge_source, power) = fixed_charge(charge(870));
        let mut c = BatteryCollector::with_sources(charge_source, power, runner);
        let first = c.collect(0).value.unwrap();
        assert!(
            matches!(
                first.condition.availability,
                MetricAvailability::TemporarilyUnavailable | MetricAvailability::Available
            ),
            "not yet available is temporarily unavailable, never zero"
        );
        let r = settle(&mut c, 500);
        assert_eq!(r.condition.value, Some(health()));
        assert_eq!(r.condition_age_ms, 500, "aged from when the run started");
        let r = c.collect(CONDITION_REFRESH_MS - 1).value.unwrap();
        assert_eq!(r.condition_age_ms as u64, CONDITION_REFRESH_MS - 1);
        assert_eq!(*runs.lock().unwrap(), 1);
        c.collect(CONDITION_REFRESH_MS);
        let r = settle(&mut c, CONDITION_REFRESH_MS + 1);
        assert_eq!(*runs.lock().unwrap(), 2, "re-run after an hour");
        assert!(r.condition_age_ms < 1000);
    }

    #[test]
    fn a_failed_condition_run_keeps_the_old_sample_and_retries_sooner() {
        let results = Arc::new(Mutex::new(vec![
            Err(ProfileFailure::Timeout),
            Ok(PowerProfile::Battery(health())),
        ]));
        let queue = Arc::clone(&results);
        let runner: ProfileRunner = Arc::new(move || queue.lock().unwrap().pop().unwrap());
        let (charge_source, power) = fixed_charge(charge(870));
        let mut c = BatteryCollector::with_sources(charge_source, power, runner);
        c.collect(0);
        let r = settle(&mut c, 100);
        assert_eq!(r.condition.value, Some(health()));
        // The hourly run fails: the last good sample stays, with its age.
        c.collect(CONDITION_REFRESH_MS);
        std::thread::sleep(Duration::from_millis(50));
        let r = c.collect(CONDITION_REFRESH_MS + 100).value.unwrap();
        assert_eq!(r.condition.value, Some(health()));
        assert!(r.condition_age_ms as u64 >= CONDITION_REFRESH_MS);
    }

    #[test]
    fn failure_kinds_map_to_availability_when_there_is_no_sample() {
        for (failure, expected) in [
            (
                ProfileFailure::Profile(ProfileError::NoPowerSection),
                MetricAvailability::Unsupported,
            ),
            (
                ProfileFailure::Profile(ProfileError::NoUsableFields),
                MetricAvailability::Unsupported,
            ),
            (
                ProfileFailure::Profile(ProfileError::Malformed),
                MetricAvailability::Error,
            ),
            (
                ProfileFailure::Profile(ProfileError::TooLarge),
                MetricAvailability::Error,
            ),
            (ProfileFailure::Timeout, MetricAvailability::Error),
            (ProfileFailure::Spawn, MetricAvailability::Error),
        ] {
            let (charge_source, power) = fixed_charge(charge(870));
            let mut c =
                BatteryCollector::with_sources(charge_source, power, quick_runner(Err(failure)));
            let r = settle(&mut c, 100);
            assert_eq!(r.condition.availability, expected, "{failure:?}");
            assert_eq!(r.condition.value, None);
            assert_eq!(r.charge.availability, MetricAvailability::Available);
        }
    }

    #[test]
    fn a_hung_slow_source_never_blocks_collect() {
        let release = Arc::new(Mutex::new(()));
        let held = release.lock().unwrap(); // the fake runner blocks on this
        let gate = Arc::clone(&release);
        let runner: ProfileRunner = Arc::new(move || {
            let _wait = gate.lock().unwrap();
            Ok(PowerProfile::Battery(health()))
        });
        let (charge_source, power) = fixed_charge(charge(870));
        let mut c = BatteryCollector::with_sources(charge_source, power, runner);
        let started = Instant::now();
        for second in 0..20 {
            let r = c.collect(second * 1000).value.unwrap();
            assert_eq!(r.charge.value.unwrap().per_mille, 870, "charge stays live");
            if second < 15 {
                assert_eq!(
                    r.condition.availability,
                    MetricAvailability::TemporarilyUnavailable
                );
            }
        }
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "twenty collections took {:?}",
            started.elapsed()
        );
        // Past the abandon deadline the hung run is written off as an error.
        let r = c.collect(20_000).value.unwrap();
        assert_eq!(r.condition.availability, MetricAvailability::Error);
        // Its late answer is discarded; a retry later gets a fresh result.
        drop(held);
        std::thread::sleep(Duration::from_millis(50));
        let r = c.collect(21_000).value.unwrap();
        assert_eq!(r.condition.availability, MetricAvailability::Error);
        c.collect(20_000 + CONDITION_RETRY_MS);
        let mut r = c.collect(20_000 + CONDITION_RETRY_MS).value.unwrap();
        for _ in 0..200 {
            if r.condition.value.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            r = c.collect(20_000 + CONDITION_RETRY_MS).value.unwrap();
        }

        assert_eq!(r.condition.value, Some(health()));
    }

    #[test]
    fn power_is_never_probed_on_a_host_with_a_battery() {
        let created = Arc::new(Mutex::new(0u32));
        let count = Arc::clone(&created);
        let (charge_source, power) = fixed_charge(charge(870));
        let mut c = BatteryCollector::with_sources(
            charge_source,
            power,
            quick_runner(Ok(PowerProfile::Battery(health()))),
        )
        .with_power_source(
            true,
            Arc::new(move || {
                *count.lock().unwrap() += 1;
                Box::new(UnsupportedPowerReader)
            }),
        );
        let r = c.collect(1_000).value.unwrap();
        assert!(r.power.is_none(), "no power keys on a battery host");
        assert_eq!(*created.lock().unwrap(), 0, "power source was never opened");
    }

    #[test]
    fn power_worker_caches_readings_handles_wake_and_never_blocks_on_a_hung_driver() {
        struct ScriptedPower {
            reads: Arc<Mutex<u32>>,
            wakes: Arc<Mutex<u32>>,
            gate: Arc<Mutex<()>>,
        }
        impl PowerReader for ScriptedPower {
            fn read(&mut self) -> PowerReading {
                let n = {
                    let mut r = self.reads.lock().unwrap();
                    *r += 1;
                    *r
                };
                match n {
                    1 => PowerReading {
                        cpu: MetricSample::unavailable(MetricAvailability::TemporarilyUnavailable),
                        gpu: MetricSample::available(34_560),
                    },
                    2 => PowerReading {
                        cpu: MetricSample::available(25_313),
                        gpu: MetricSample::available(34_560),
                    },
                    3 => {
                        let _hold = self.gate.lock().unwrap();
                        PowerReading {
                            cpu: MetricSample::available(20_000),
                            gpu: MetricSample::available(30_000),
                        }
                    }
                    _ => PowerReading {
                        cpu: MetricSample::available(21_000),
                        gpu: MetricSample::available(31_000),
                    },
                }
            }
            fn on_wake(&mut self) {
                *self.wakes.lock().unwrap() += 1;
            }
        }

        let reads = Arc::new(Mutex::new(0u32));
        let wakes = Arc::new(Mutex::new(0u32));
        let gate = Arc::new(Mutex::new(()));
        let (r_clone, w_clone, g_clone) =
            (Arc::clone(&reads), Arc::clone(&wakes), Arc::clone(&gate));
        let (charge_source, power) = fixed_charge(ChargeProbe::NoBattery);
        let mut c = BatteryCollector::with_sources(
            charge_source,
            power,
            quick_runner(Ok(PowerProfile::NoBattery)),
        )
        .with_power_source(
            true,
            Arc::new(move || {
                Box::new(ScriptedPower {
                    reads: Arc::clone(&r_clone),
                    wakes: Arc::clone(&w_clone),
                    gate: Arc::clone(&g_clone),
                })
            }),
        );

        // First collect triggers read #1 without blocking; before it lands, both
        // sources are TemporarilyUnavailable (never 0 W).
        let initial = c.collect(1_000).value.unwrap().power.unwrap();
        assert!(
            initial.cpu.availability == MetricAvailability::TemporarilyUnavailable
                || initial.gpu.value == Some(34_560)
        );
        // Wait for read #1 (CPU TemporarilyUnavailable, GPU live).
        let mut p1 = initial;
        for _ in 0..200 {
            if p1.gpu.value == Some(34_560) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            p1 = c.collect(1_000).value.unwrap().power.unwrap();
        }
        assert_eq!(
            p1.cpu.availability,
            MetricAvailability::TemporarilyUnavailable
        );
        assert_eq!(p1.gpu.value, Some(34_560));

        // Second tick triggers read #2 (both live).
        c.collect(2_000);
        let mut p2 = p1;
        for _ in 0..200 {
            p2 = c.collect(2_000).value.unwrap().power.unwrap();
            if p2.cpu.value == Some(25_313) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(p2.cpu.value, Some(25_313));
        assert_eq!(p2.gpu.value, Some(34_560));
        assert_eq!(p2.age_ms, 0);

        // Hold the gate so read #3 hangs; collect must never block and age grows.
        let held = gate.lock().unwrap();
        let started = Instant::now();
        for s in 3..10 {
            let p = c.collect(s * 1_000).value.unwrap().power.unwrap();
            assert_eq!(p.cpu.value, Some(25_313));
            assert_eq!(p.age_ms, (s as u32 - 2) * 1_000);
        }
        assert!(started.elapsed() < Duration::from_millis(500));
        drop(held);
        for _ in 0..200 {
            if c.collect(10_000).value.unwrap().power.unwrap().cpu.value == Some(20_000) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        // Sleep/wake resets the cached sample immediately and notifies the reader.
        c.on_wake();
        let after_wake = c.collect(50_000).value.unwrap().power.unwrap();
        assert!(
            after_wake.cpu.availability == MetricAvailability::TemporarilyUnavailable
                || after_wake.cpu.value == Some(21_000)
        );
        for _ in 0..200 {
            if *wakes.lock().unwrap() > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*wakes.lock().unwrap(), 1);
    }

    /// A reader whose reads never end, counted.
    fn hung_power(
        charge_source: ChargeSource,
        power: PowerSourceProbe,
        good_reads: u32,
    ) -> (BatteryCollector, Arc<Mutex<u32>>) {
        struct Hung(u32);
        impl PowerReader for Hung {
            fn read(&mut self) -> PowerReading {
                if self.0 == 0 {
                    loop {
                        std::thread::park();
                    }
                }
                self.0 -= 1;
                PowerReading {
                    cpu: MetricSample::available(1_000),
                    gpu: MetricSample::available(2_000),
                }
            }
            fn on_wake(&mut self) {}
        }
        let started = Arc::new(Mutex::new(0));
        let count = Arc::clone(&started);
        let collector = BatteryCollector::with_sources(
            charge_source,
            power,
            quick_runner(Ok(PowerProfile::NoBattery)),
        )
        .with_power_source(
            true,
            Arc::new(move || {
                *count.lock().unwrap() += 1;
                Box::new(Hung(good_reads))
            }),
        );
        (collector, started)
    }

    #[test]
    fn a_driver_that_hangs_after_a_wake_reads_as_an_error() {
        let (charge_source, power) = fixed_charge(ChargeProbe::NoBattery);
        let (mut c, _) = hung_power(charge_source, power, 1);
        let mut read = |now| c.collect(now).value.unwrap().power.unwrap().cpu;
        for _ in 0..200 {
            if read(1_000).value.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(read(1_000).value, Some(1_000));
        c.on_wake();
        let mut read = |now| c.collect(now).value.unwrap().power.unwrap().cpu;
        assert_eq!(
            read(50_000).availability,
            MetricAvailability::TemporarilyUnavailable
        );
        assert_eq!(
            read(50_001 + POWER_STALL_MS).availability,
            MetricAvailability::Error
        );
    }

    #[test]
    fn a_battery_that_comes_and_goes_never_adds_a_second_worker() {
        let probes = Arc::new(Mutex::new(0u32));
        let count = Arc::clone(&probes);
        let (_, power) = fixed_charge(ChargeProbe::NoBattery);
        let (mut c, started) = hung_power(
            Box::new(move || {
                let mut n = count.lock().unwrap();
                *n += 1;
                match *n % 2 {
                    1 => ChargeProbe::NoBattery,
                    _ => ChargeProbe::Failed,
                }
            }),
            power,
            0,
        );
        for round in 0..20 {
            c.collect(1_000 + round * CHARGE_REFRESH_MS);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(*probes.lock().unwrap() >= 20);
        assert_eq!(*started.lock().unwrap(), 1);
    }
}
