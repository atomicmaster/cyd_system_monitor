// SPDX-License-Identifier: GPL-3.0-only

//! CPU cores (snapshot keys of group 10).

use metrics::cores::CoreKind as Kind;
use metrics::Collector;
use platform::cores::CoresCollector;
use protocol::{Availability, CoreKind, CoresSnapshot, Processor, Snapshot};

use super::{availability, without_value, Group, Report};

impl Group for CoresCollector {
    fn collect_into(&mut self, now_ms: u64, snapshot: &mut Snapshot, report: &mut Report) {
        let sample = self.collect(now_ms);
        let state = match sample.value {
            Some(_) => availability(sample.availability),
            None => without_value(sample.availability),
        };
        let processors: Vec<Processor> = sample
            .value
            .into_iter()
            .flatten()
            .map(|core| Processor {
                load_percent: core.load_percent,
                kind: match core.kind {
                    Kind::Performance => CoreKind::Performance,
                    Kind::Efficient => CoreKind::Efficient,
                    Kind::LowPower => CoreKind::LowPower,
                    Kind::Super => CoreKind::Super,
                    Kind::VCache => CoreKind::VCache,
                },
            })
            .collect();
        report.status("cores", state);
        report.line(match state {
            Availability::Available => format!(
                "cores: {} threads, {} at 50% or more",
                processors.len(),
                processors.iter().filter(|p| p.load_percent >= 50).count()
            ),
            Availability::Unsupported => "cores: unsupported".to_string(),
            Availability::Error => "cores: error".to_string(),
            _ => "cores: temporarily unavailable".to_string(),
        });
        snapshot.cores = Some(CoresSnapshot {
            availability: state,
            source_age_ms: 0,
            processors,
        });
    }

    fn wake(&mut self) {
        self.on_wake();
    }
}
