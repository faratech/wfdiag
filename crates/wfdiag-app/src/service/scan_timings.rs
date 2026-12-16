//! Validation evidence only. No full result, path, machine name, session
//! identity, diagnostic error or user-authored input can enter this document.
use serde_json::{Value, json};
use std::path::Path;
use wfdiag_native_diagnostics::DiagnosticRunResult;

pub(super) fn report(
    admin: bool,
    selected: &[String],
    skipped: &[String],
    run: &DiagnosticRunResult,
) -> Value {
    // These are the built-in IDs selected against the native task catalog.
    #[cfg(windows)]
    let catalog = wfdiag_native_diagnostics::catalog::get_all_tasks();
    let tasks: Vec<_> = selected
        .iter()
        .chain(skipped)
        .map(|id| {
            let valid = !id.is_empty()
                && id.len() <= 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            #[cfg(windows)]
            let valid = valid && catalog.iter().any(|task| &task.id == id);
            if !valid {
                return json!({"id":"invalid", "outcome":"missing", "queuedMs":0,"durationMs":0});
            }
            if skipped.contains(id) {
                return json!({"id":id, "outcome":"skipped", "queuedMs":0,"durationMs":0});
            }
            let queue_ms = run.queue_wait_ms.get(id);
            match run.evidence.get(id) {
                Some(result) if run.cancelled && id == wfdiag_native_issues::windows_image::DEEP &&
                    result.error.as_deref().is_some_and(|e| e.ends_with("Image scan cancelled.")) => json!({
                    "id":id, "queuedMs":queue_ms, "durationMs":result.duration_ms, "outcome":"cancelled",
                }),
                Some(result) => json!({
                    "id":id, "queuedMs":queue_ms, "durationMs":result.duration_ms,
                    "outcome":result.status_for(id),
                }),
                None => json!({
                    "id":id, "queuedMs":queue_ms, "durationMs":0,
                    "outcome":if run.cancelled { "cancelled" } else { "missing" },
                }),
            }
        })
        .collect();
    json!({"admin":admin, "cancelled":run.cancelled, "selected":selected.len(), "skipped":skipped.len(), "tasks":tasks})
}

pub(super) fn write(path: &Path, data: &Value) -> std::io::Result<()> {
    use std::io::Write;
    let mut output = std::fs::File::create_new(path)?;
    output.write_all(data.to_string().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wfdiag_native_diagnostics::DiagnosticOutput;

    #[test]
    fn measurements_never_contain_output_errors_or_session_details() {
        let result = |success, error: Option<&str>| {
            Arc::new(DiagnosticOutput {
                success,
                error: error.map(str::to_owned),
                output: "PRIVATE content".into(),
                duration_ms: 7,
            })
        };
        let run = DiagnosticRunResult {
            session_id: "PRIVATE session".into(),
            cancelled: true,
            evidence: Arc::new(
                [
                    ("os_info".into(), result(true, None)),
                    (
                        "dism_scan_health".into(),
                        result(false, Some("PRIVATE timed out after 300 s")),
                    ),
                    (
                        "battery_report".into(),
                        result(false, Some("PRIVATE error")),
                    ),
                ]
                .into_iter()
                .collect(),
            ),
            queue_wait_ms: [
                ("os_info".into(), 0),
                ("dism_scan_health".into(), 18),
                ("battery_report".into(), 21),
            ]
            .into_iter()
            .collect(),
        };
        let json = report(
            false,
            &[
                "os_info".into(),
                "dism_scan_health".into(),
                "battery_report".into(),
                "device_errors".into(),
            ],
            &["network_path".into()],
            &run,
        );
        assert!(!json.to_string().contains("PRIVATE"));
        let rows = &json["tasks"];
        assert_eq!(rows[0]["outcome"], "succeeded");
        assert_eq!(rows[1]["outcome"], "timed_out");
        assert_eq!(rows[1]["queuedMs"], 18);
        assert_eq!(rows[2]["outcome"], "failed");
        assert_eq!(rows[4]["outcome"], "skipped");
        assert_eq!(rows[4]["durationMs"], 0);
        assert_eq!(json["skipped"], 1);
        assert_eq!(json["selected"], 4);
        assert_eq!(rows[3]["outcome"], "cancelled");
    }
}
