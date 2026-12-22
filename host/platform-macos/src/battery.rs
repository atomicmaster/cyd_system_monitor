// SPDX-License-Identifier: GPL-3.0-only

//! Battery charge from the public IOPowerSources API and condition from
//! `system_profiler SPPowerDataType -json`, run with a hard timeout (the child
//! is killed) and an output cap.

use crate::cf::{self, Cf, CfRef};
use metrics::battery::{
    charge_reading, parse_power_profile, ChargeProbe, PowerProfile, ProfileError, ProfileFailure,
    MAX_PROFILER_BYTES,
};
use std::ffi::CStr;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// `system_profiler` is killed after this long.
pub const PROFILER_TIMEOUT: Duration = Duration::from_secs(10);

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> CfRef;
    fn IOPSCopyPowerSourcesList(blob: CfRef) -> CfRef;
    fn IOPSGetPowerSourceDescription(blob: CfRef, source: CfRef) -> CfRef;
    fn IOPSGetProvidingPowerSourceType(blob: CfRef) -> CfRef;
}

fn string_value(value: CfRef) -> Option<String> {
    cf::string_value::<96>(value)
}

pub fn providing_power_source() -> Option<String> {
    // SAFETY: the info blob is a +1 reference owned by `Cf`; the returned
    // string is borrowed from it and copied before the blob is released.
    unsafe {
        let info = Cf::owned(IOPSCopyPowerSourcesInfo())?;
        string_value(IOPSGetProvidingPowerSourceType(info.get()))
    }
}

pub fn read_charge() -> ChargeProbe {
    // SAFETY: every borrowed reference below is used only while `info` and
    // `list` (both owned by `Cf`) are alive, and each is type-checked.
    unsafe {
        let Some(info) = Cf::owned(IOPSCopyPowerSourcesInfo()) else {
            return ChargeProbe::Failed;
        };
        let Some(list) = Cf::owned(IOPSCopyPowerSourcesList(info.get())) else {
            return ChargeProbe::Failed;
        };
        for source in cf::array_values(list.get()) {
            let dict = IOPSGetPowerSourceDescription(info.get(), source);
            if !cf::is_dictionary(dict) {
                continue;
            }
            let text = |key: &CStr| cf::dictionary_value(dict, key).and_then(string_value);
            let number = |key: &CStr| cf::dictionary_value(dict, key).and_then(cf::i64_value);
            let flag = |key: &CStr| cf::dictionary_value(dict, key).and_then(cf::bool_value);
            if text(c"Type").as_deref() != Some("InternalBattery") {
                continue;
            }
            if flag(c"Is Present") == Some(false) {
                return ChargeProbe::NoBattery;
            }
            let on_ac = text(c"Power Source State").map(|s| s == "AC Power");
            return match (number(c"Current Capacity"), number(c"Max Capacity")) {
                (Some(current), Some(max)) => charge_reading(
                    current,
                    max,
                    flag(c"Is Charging"),
                    flag(c"Is Charged"),
                    on_ac,
                    number(c"Time to Empty"),
                    number(c"Time to Full Charge"),
                )
                .map_or(ChargeProbe::Failed, ChargeProbe::Battery),
                _ => ChargeProbe::Failed,
            };
        }
        ChargeProbe::NoBattery
    }
}

/// Runs `program` with a hard timeout and an output cap; the child is killed on
/// timeout or when the cap is exceeded, never merely because stdout closed.
/// Returns the captured stdout.
fn run_bounded(
    program: &str,
    args: &[&str],
    timeout: Duration,
    cap: usize,
) -> Result<Vec<u8>, ProfileFailure> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ProfileFailure::Spawn)?;
    let mut stdout = child.stdout.take().ok_or(ProfileFailure::Spawn)?;
    let (tx, rx) = mpsc::channel();
    // Reads at most cap + 1 bytes: one byte over is enough to know it is too big.
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = (&mut stdout).take(cap as u64 + 1).read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });
    let started = Instant::now();
    let output = rx.recv_timeout(timeout);
    let bytes = match output {
        Ok(bytes) if bytes.len() <= cap => bytes,
        other => {
            // Timed out or over the cap: the child is cut off.
            let _ = child.kill();
            let _ = child.wait();
            return match other {
                Err(_) => Err(ProfileFailure::Timeout),
                Ok(_) => Err(ProfileFailure::Profile(ProfileError::TooLarge)),
            };
        }
    };
    // stdout closed within the cap. A child that closes stdout is normally
    // about to exit, so wait for that within what is left of the timeout, and
    // kill it only if it does not.
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < timeout => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ProfileFailure::Timeout);
            }
            Err(_) => break None,
        }
    };
    match status {
        Some(s) if s.success() => Ok(bytes),
        _ => Err(ProfileFailure::ExitStatus),
    }
}

/// The battery's condition; takes seconds, so callers run it on its own thread.
pub fn read_condition() -> Result<PowerProfile, ProfileFailure> {
    let output = run_bounded(
        "/usr/sbin/system_profiler",
        &["SPPowerDataType", "-json"],
        PROFILER_TIMEOUT,
        MAX_PROFILER_BYTES,
    )?;
    parse_power_profile(&output).map_err(ProfileFailure::Profile)
}

/// macOS has no public, non-privileged CPU/GPU power API; private SMC
/// interfaces are not used, so power draw is reported as unsupported.
pub const POWER_SUPPORTED: bool = false;

#[derive(Default)]
pub struct PowerSource;

impl PowerSource {
    pub fn new() -> Self {
        Self
    }

    pub fn read(&mut self) -> metrics::battery::PowerReading {
        metrics::battery::PowerReading {
            cpu: metrics::MetricSample::unavailable(metrics::MetricAvailability::Unsupported),
            gpu: metrics::MetricSample::unavailable(metrics::MetricAvailability::Unsupported),
        }
    }

    pub fn on_wake(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_bounded_kills_a_hung_child_at_the_timeout() {
        let started = Instant::now();
        let result = run_bounded("/bin/sleep", &["30"], Duration::from_millis(200), 1024);
        assert_eq!(result, Err(ProfileFailure::Timeout));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn run_bounded_caps_output_and_reports_a_missing_program() {
        let started = Instant::now();
        // A producer that stops by itself (64 KiB, far over the cap), never an
        // endless one like `yes`: a test killed mid-run must not leave it spinning.
        let result = run_bounded(
            "/usr/bin/head",
            &["-c", "65536", "/dev/zero"],
            Duration::from_secs(5),
            4096,
        );
        assert_eq!(result, Err(ProfileFailure::Profile(ProfileError::TooLarge)));
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "the producer was cut off"
        );
        assert_eq!(
            run_bounded("/nonexistent/program", &[], Duration::from_secs(1), 10),
            Err(ProfileFailure::Spawn)
        );
        assert_eq!(
            run_bounded("/bin/echo", &["hello"], Duration::from_secs(5), 100),
            Ok(b"hello\n".to_vec())
        );
        assert_eq!(
            run_bounded("/usr/bin/false", &[], Duration::from_secs(5), 100),
            Err(ProfileFailure::ExitStatus)
        );
    }

    #[test]
    fn run_bounded_waits_for_a_child_that_exits_cleanly_after_closing_stdout() {
        // stdout is closed first, the clean exit comes a moment later: that is
        // a success, not an exit-status failure.
        let result = run_bounded(
            "/bin/sh",
            &["-c", "echo ok; exec >&-; sleep 0.05"],
            Duration::from_secs(5),
            100,
        );
        assert_eq!(result, Ok(b"ok\n".to_vec()));
        // A child that closes stdout and then hangs is still bounded by the timeout.
        let started = Instant::now();
        let result = run_bounded(
            "/bin/sh",
            &["-c", "echo ok; exec >&-; sleep 30"],
            Duration::from_millis(300),
            100,
        );
        assert_eq!(result, Err(ProfileFailure::Timeout));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_real_sources_answer_without_panicking() {
        // What this machine reports, for a person to read with --nocapture.
        let charge = read_charge();
        eprintln!("real charge probe: {charge:?}");
        assert!(
            !matches!(charge, ChargeProbe::Failed),
            "IOPowerSources answered"
        );
        eprintln!("real power source: {:?}", providing_power_source());
        let profile = read_condition();
        eprintln!("real profile: {profile:?}");
        if let Ok(PowerProfile::Battery(b)) = profile {
            assert!(b.max_capacity_per_mille.is_some() || b.cycle_count.is_some());
        }
    }
}
