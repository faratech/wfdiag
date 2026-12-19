//! Validation evidence only: proof that teardown ran and what it joined.
//! Holds worker names, booleans and one duration. Nothing from a scan, a
//! path, the machine or the user can enter this document.
use super::ShutdownReport;
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn document(report: &ShutdownReport, dropped: bool) -> Value {
    let workers: Vec<_> = report
        .workers
        .iter()
        .map(|record| {
            json!({
                "worker": format!("{:?}", record.worker),
                "stoppedWithinBudget": record.stopped_within_budget,
            })
        })
        .collect();
    json!({
        "auditDrained": report.audit_drained,
        "trigger": if dropped { "drop" } else { "shutdown" },
        "clean": report.is_clean(),
        "elapsedMs": u64::try_from(report.elapsed.as_millis()).unwrap_or(u64::MAX),
        "workers": workers,
    })
}

/// Replace any earlier record: one launch, one teardown.
pub(super) fn write(path: &Path, data: &Value) -> std::io::Result<()> {
    std::fs::write(path, data.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{WorkerKind, workers::WorkerStopRecord};
    use std::time::Duration;

    #[test]
    fn the_record_names_the_trigger_and_each_joined_worker() {
        let report = ShutdownReport {
            workers: vec![
                WorkerStopRecord {
                    worker: WorkerKind::History,
                    stopped_within_budget: true,
                },
                WorkerStopRecord {
                    worker: WorkerKind::Settings,
                    stopped_within_budget: false,
                },
            ],
            watcher_stopped: true,
            audit_drained: true,
            ai_stopped_within_budget: true,
            elapsed: Duration::from_millis(12),
        };
        let asked = document(&report, false);
        assert_eq!(asked["trigger"], "shutdown");
        assert_eq!(asked["clean"], false);
        assert_eq!(asked["elapsedMs"], 12);
        assert_eq!(asked["workers"][0]["worker"], "History");
        assert_eq!(asked["workers"][0]["stoppedWithinBudget"], true);
        assert_eq!(asked["workers"][1]["stoppedWithinBudget"], false);
        assert_eq!(document(&report, true)["trigger"], "drop");
    }
}
