use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// Completed diagnostic evidence consumed by issue detection.
///
/// This is the shipping `TaskResult` wire contract. The Tauri backend and the
/// native diagnostic coordinator re-export it under their existing names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskResult {
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
    pub duration_ms: u64,
}

/// A collector can finish without producing usable evidence. A successful
/// measurement can still lead to an inconclusive rule in the assessment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionStatus {
    Succeeded,
    Failed,
    TimedOut,
    Inconclusive,
}

impl CollectionStatus {
    /// Fixed vocabulary suitable even for a public report.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Succeeded => "Collected",
            Self::Failed => "Failed",
            Self::TimedOut => "Timed out",
            Self::Inconclusive => "Inconclusive",
        }
    }
}

impl TaskResult {
    /// History, comparisons and AI evidence need a usable observation.
    /// The original success bit still records how the command completed.
    #[must_use]
    pub fn collected_for(&self, task_id: &str) -> bool {
        self.status_for(task_id) == CollectionStatus::Succeeded
    }

    /// Identify incomplete results even when the command itself succeeded.
    /// Successful empty lists can legitimately mean there are no entries.
    #[must_use]
    pub fn status_for(&self, task_id: &str) -> CollectionStatus {
        let status = self.collection_status();
        if status == CollectionStatus::Succeeded
            && matches!(
                task_id,
                crate::windows_image::QUICK | crate::windows_image::DEEP
            )
            && !crate::windows_image::usable_reading(task_id, &self.output)
        {
            return CollectionStatus::Inconclusive;
        }
        status
    }

    /// Classify the existing command and collector deadline contracts without
    /// changing the format of saved scans. Never inspect raw diagnostic output
    /// for timeout keywords (a log can legitimately mention other timeouts).
    #[must_use]
    pub fn collection_status(&self) -> CollectionStatus {
        let error = self
            .error
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(error) = error {
            let lower = error.to_ascii_lowercase();
            if lower.contains("did not finish within ")
                || lower.contains("timed out after ")
                || lower.starts_with("timed out")
                || lower == "timeout"
            {
                return CollectionStatus::TimedOut;
            }
        }
        if !self.success {
            CollectionStatus::Failed
        } else if error.is_some() || matches!(self.output.trim(), "" | "null") {
            CollectionStatus::Inconclusive
        } else {
            CollectionStatus::Succeeded
        }
    }
}

/// One diagnostic result shared by every in-process consumer.
///
/// Native collectors allocate the potentially large `output` string once.
/// Cloning this handle for UI delivery, issue detection, export, history, or
/// AI context assembly only increments the reference count.
pub type SharedTaskResult = Arc<TaskResult>;

/// Immutable-by-convention task evidence for one scan.
pub type ScanEvidence = HashMap<String, SharedTaskResult>;

/// Complete immutable evidence snapshot shared across application workers.
pub type SharedScanEvidence = Arc<ScanEvidence>;

/// Read-only result lookup accepted by the detector catalog.
///
/// The compatibility implementation for the shipping owned map lets Tauri
/// retain its existing state contract while native shells pass shared scan
/// evidence without materializing another map of large strings.
pub trait TaskResultLookup {
    fn get_task_result(&self, task_id: &str) -> Option<&TaskResult>;
    /// Available IDs, without materializing the diagnostic text. Point-only
    /// lookup implementations may leave the display inventory empty.
    fn task_ids(&self) -> Vec<&str> {
        Vec::new()
    }
}

impl<S: std::hash::BuildHasher> TaskResultLookup for HashMap<String, TaskResult, S> {
    fn task_ids(&self) -> Vec<&str> {
        self.keys().map(String::as_str).collect()
    }
    fn get_task_result(&self, task_id: &str) -> Option<&TaskResult> {
        self.get(task_id)
    }
}

impl TaskResultLookup for ScanEvidence {
    fn task_ids(&self) -> Vec<&str> {
        self.keys().map(String::as_str).collect()
    }
    fn get_task_result(&self, task_id: &str) -> Option<&TaskResult> {
        self.get(task_id).map(AsRef::as_ref)
    }
}

/// Return shared task results in stable task-id order.
///
/// JSON object order is not semantically significant, but exports, cache
/// fingerprints, and diagnostic tests benefit from deterministic traversal.
#[must_use]
pub fn ordered_scan_evidence(evidence: &ScanEvidence) -> Vec<(&str, &SharedTaskResult)> {
    let mut entries = evidence
        .iter()
        .map(|(task_id, result)| (task_id.as_str(), result))
        .collect::<Vec<_>>();
    entries.sort_unstable_by_key(|(task_id, _)| *task_id);
    entries
}

/// Diagnostic metadata used by the catalog's cross-catalog invariant test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticTask {
    pub id: String,
}

/// Test adapter over the shipping task catalog source.
///
/// Parsing the source keeps the portable invariant test tied to the one
/// shipping catalog without maintaining a second list of task identifiers.
#[cfg(test)]
pub(crate) fn get_all_tasks() -> Vec<DiagnosticTask> {
    include_str!("../../wfdiag-native-diagnostics/src/catalog.rs")
        .lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("id: \"")
                .and_then(|rest| rest.split_once('"'))
                .map(|(id, _)| DiagnosticTask { id: id.to_string() })
        })
        .collect()
}
