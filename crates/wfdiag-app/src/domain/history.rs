//! History policy: what a completed scan writes, and what retention applies.
//!
//! The engine never guesses these. Retention comes from the live settings
//! document (the history worker re-reads it on every save), the auto-save
//! decision is captured when a scan starts, and the record itself is built
//! from the committed snapshot plus the host's system identity.

use std::collections::HashMap;
use wfdiag_native_diagnostics::ScanKind;
use wfdiag_native_history::{ScanRecord, Timestamp};
use wfdiag_native_settings::AppSettings;
use wfdiag_native_system::SystemInfo;
use wfdiag_ui_core::DiagnosticTaskResult;

/// Single-use confirmation for the exact entry selected in History.
/// Only the service constructs one. A fresh review retires the previous one.
#[derive(Debug, Clone)]
pub struct DeleteReview {
    pub(crate) id: String,
    pub(crate) at: Timestamp,
    pub(crate) token: std::sync::Arc<()>,
}

impl DeleteReview {
    /// The selected history identifier.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The time of the selected stored record.
    #[must_use]
    pub fn caption(&self) -> String {
        format!("{} UTC", self.at.format("%Y-%m-%d %H:%M:%S"))
    }
}

/// The history tag written with a saved scan.
#[must_use]
pub fn scan_kind_history_tag(scan_kind: ScanKind) -> &'static str {
    match scan_kind {
        ScanKind::Checklist => "WindowsForum checklist",
        ScanKind::Quick => "Quick Scan",
        ScanKind::Full => "Full Scan",
        ScanKind::Guided(symptom) => symptom.guide().label,
        ScanKind::Targeted => "Manual Diagnostic",
    }
}

/// The human label for a scan kind, used in status text.
#[must_use]
pub fn scan_kind_label(scan_kind: ScanKind) -> &'static str {
    match scan_kind {
        ScanKind::Checklist => "WindowsForum checklist",
        ScanKind::Quick => "Quick Scan",
        ScanKind::Full => "Full Scan",
        ScanKind::Guided(symptom) => symptom.guide().label,
        ScanKind::Targeted => "Targeted Scan",
    }
}

/// Executor concurrency, clamping the "unset" zero to the shipping default.
#[must_use]
pub fn scan_concurrency(max_concurrent_tasks: u32) -> usize {
    if max_concurrent_tasks == 0 {
        5
    } else {
        usize::try_from(max_concurrent_tasks).unwrap_or(5)
    }
}

/// Whether a completed scan of this shape is written to history.
///
/// A one-row rerun updates the currently committed scan in place. Persisting
/// it as a separate one-row history entry would lose the scan context, so a
/// targeted rerun never auto-saves regardless of the setting.
#[must_use]
pub const fn auto_save_allowed(auto_save_setting: bool, targeted_rerun: bool) -> bool {
    auto_save_setting && !targeted_rerun
}

/// Only one verification can occupy the serialized History worker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VerificationState {
    /// No explicit verification is active.
    #[default]
    Idle,
    /// Reading original saved files, not cached summaries.
    Reading,
    /// The worker is finishing its current file.
    Stopping,
    /// The current listing was rebuilt from the saved files.
    Complete,
    /// The previous listing and its indexes are still valid.
    Cancelled,
}

impl VerificationState {
    /// Keep unrelated writes and a second verification out of the review.
    #[must_use]
    pub const fn active(self) -> bool {
        matches!(self, Self::Reading | Self::Stopping)
    }

    /// Announce only changes of state, never filenames.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Idle => {
                "If the list looks out of date, recheck the saved files. Your scans and notes stay unchanged."
            }
            Self::Reading => "Checking saved scans on this PC…",
            Self::Stopping => "Stopping after the current file…",
            Self::Complete => {
                "Verification complete. The list was refreshed without changing any saved scan."
            }
            Self::Cancelled => "Verification cancelled. The previous list was kept.",
        }
    }
}

/// How many recorded files the user can review and how many are unavailable.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HistoryCounts {
    /// Entries which were successfully read.
    pub available: usize,
    /// Entries that are still on disk but could not be opened.
    pub unreadable: usize,
}

impl HistoryCounts {
    /// Whether Clear history has any records to remove.
    #[must_use]
    pub const fn any(self) -> bool {
        self.available != 0 || self.unreadable != 0
    }

    /// No filenames or account details are needed to explain the condition.
    #[must_use]
    pub fn warning(self) -> Option<String> {
        if self.unreadable == 0 {
            return None;
        }
        let available = match self.available {
            0 => "No scans available".into(),
            1 => "1 scan available".into(),
            n => format!("{n} scans available"),
        };
        let files = if self.unreadable == 1 {
            "saved scan"
        } else {
            "saved scans"
        };
        Some(format!(
            "{available}. {} {files} could not be opened. The files are still on this PC. Try the Windows account that saved them.",
            self.unreadable
        ))
    }

    /// The confirmation covers unreadable records as well as visible ones.
    #[must_use]
    pub fn clear_warning(self) -> String {
        format!(
            "Clear all saved scans, including records that could not be opened? Available · {}   Unreadable · {}. All saved scans, tags, notes and comparison references will be permanently deleted. This cannot be undone.",
            self.available, self.unreadable
        )
    }
}

/// The retention policy the history worker reads before each save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// Whether history is kept at all.
    pub retain_history: bool,
    /// How many scans are retained.
    pub history_limit: u32,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            retain_history: true,
            history_limit: 30,
        }
    }
}

impl From<&AppSettings> for RetentionPolicy {
    fn from(settings: &AppSettings) -> Self {
        Self {
            retain_history: settings.retain_history,
            history_limit: settings.history_limit,
        }
    }
}

impl RetentionPolicy {
    /// The tuple shape the history runtime's retention callback returns.
    #[must_use]
    pub const fn as_tuple(self) -> (bool, u32) {
        (self.retain_history, self.history_limit)
    }
}

/// Build the persisted record for one committed scan.
#[must_use]
pub fn build_scan_record(
    session_id: String,
    system_info: &SystemInfo,
    results: &[DiagnosticTaskResult],
    duration_ms: u64,
    history_tag: String,
    now: Timestamp,
) -> ScanRecord {
    let results: HashMap<String, wfdiag_native_history::SharedTaskResult> = results
        .iter()
        .map(|result| {
            (
                result.task_id.clone(),
                std::sync::Arc::clone(&result.result),
            )
        })
        .collect();
    let success_count = results
        .iter()
        .filter(|(id, result)| result.collected_for(id))
        .count();
    let failure_count = results.len().saturating_sub(success_count);
    ScanRecord {
        case: None,
        id: session_id,
        timestamp: now,
        computer_name: system_info.computer_name.clone(),
        os_version: system_info.os_version.clone(),
        is_admin: system_info.is_admin,
        task_count: results.len(),
        success_count,
        failure_count,
        results,
        duration_ms,
        label: None,
        tags: vec![history_tag],
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RetentionPolicy, auto_save_allowed, build_scan_record, scan_concurrency,
        scan_kind_history_tag,
    };
    use std::sync::Arc;
    use wfdiag_native_diagnostics::ScanKind;
    use wfdiag_native_history::Timestamp;
    use wfdiag_native_issues::TaskResult;
    use wfdiag_native_settings::AppSettings;
    use wfdiag_native_system::SystemInfo;
    use wfdiag_ui_core::DiagnosticTaskResult;

    #[test]
    fn a_targeted_rerun_never_auto_saves() {
        assert!(auto_save_allowed(true, false));
        assert!(!auto_save_allowed(true, true));
        assert!(!auto_save_allowed(false, false));
    }

    #[test]
    fn concurrency_and_tags_match_the_shipping_policy() {
        assert_eq!(scan_concurrency(0), 5);
        assert_eq!(scan_concurrency(3), 3);
        assert_eq!(
            scan_kind_history_tag(ScanKind::Targeted),
            "Manual Diagnostic"
        );
        assert_eq!(scan_kind_history_tag(ScanKind::Quick), "Quick Scan");
    }

    #[test]
    fn retention_follows_the_settings_document() {
        let settings = AppSettings {
            retain_history: false,
            history_limit: 7,
            ..AppSettings::default()
        };
        assert_eq!(
            RetentionPolicy::from(&settings).as_tuple(),
            (false, 7),
            "the worker reads the live policy before each save"
        );
        assert_eq!(RetentionPolicy::default().as_tuple(), (true, 30));
    }

    #[test]
    fn a_record_counts_successes_and_failures_from_the_committed_rows() {
        let rows = vec![
            DiagnosticTaskResult::new(
                "scan_1",
                "os_info",
                Arc::new(TaskResult {
                    success: true,
                    output: "ok".to_string(),
                    error: None,
                    duration_ms: 1,
                }),
            ),
            DiagnosticTaskResult::new(
                "scan_1",
                "processor",
                Arc::new(TaskResult {
                    success: false,
                    output: String::new(),
                    error: Some("failed".to_string()),
                    duration_ms: 2,
                }),
            ),
        ];
        let record = build_scan_record(
            "scan_1".to_string(),
            &SystemInfo {
                computer_name: "TEST-PC".to_string(),
                os_version: "Windows 11".to_string(),
                is_admin: true,
            },
            &rows,
            42,
            "Quick Scan".to_string(),
            Timestamp::from_secs(1_700_000_000),
        );
        assert_eq!(record.task_count, 2);
        assert_eq!(record.success_count, 1);
        assert_eq!(record.failure_count, 1);
        assert_eq!(record.duration_ms, 42);
        assert_eq!(record.tags, ["Quick Scan"]);
        assert!(record.label.is_none());
    }
}

/// Read-only timeline for one selected History entry. Never convert this
/// selection into an active case, a rescan, a repair or a sharing request.
#[derive(Debug)]
pub struct SavedTimeline {
    id: String,
    timestamp: Timestamp,
    /// A completed read may legitimately contain no events.
    pub rows: Option<Vec<wfdiag_native_issues::guidance::TimelineItem>>,
    /// The record was unavailable or the selection changed.
    pub unavailable: bool,
}
impl SavedTimeline {
    /// Start a read for the exact entry shown to the user.
    #[must_use]
    pub fn new(id: String, timestamp: Timestamp) -> Self {
        Self {
            id,
            timestamp,
            rows: None,
            unavailable: false,
        }
    }
    /// Ignore another lifetime even if an old identifier is recycled.
    #[must_use]
    pub fn matches(&self, id: &str, at: Timestamp) -> bool {
        self.id == id && self.timestamp == at
    }
    /// Keep only the timeline projection. Raw diagnostic output is never
    /// copied into the navigation stack or stored in the screen state.
    pub fn accept(&mut self, record: &ScanRecord) {
        if record.id != self.id || self.rows.is_some() {
            return;
        }
        if !self.matches(&record.id, record.timestamp) {
            self.unavailable = true;
            return;
        }
        let Some(case) = record.case.as_deref() else {
            self.rows = Some(Vec::new());
            return;
        };
        if !self.matches(&case.session_id, case.at) {
            self.unavailable = true;
            return;
        }
        self.rows = Some(wfdiag_native_issues::guidance::timeline(&[case]));
    }
}
