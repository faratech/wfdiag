//! The History screen's own view state and message alphabet.

#![deny(unsafe_code)]

use crate::app::state::HistoryTaskDiffProjection;
use wfdiag_native_history::{ComparisonSummary, ScanSummary, TaskTrend};

/// Everything the History page renders.
#[derive(Default)]
pub(crate) struct HistoryScreen {
    pub(crate) saved_timeline: Option<wfdiag_app::domain::history::SavedTimeline>,
    pub(crate) open_when_listed: Option<(String, wfdiag_native_history::Timestamp)>,
    pub(crate) verification: wfdiag_app::domain::history::VerificationState,
    pub(crate) unreadable: usize,
    pub(crate) summaries: Vec<ScanSummary>,
    pub(crate) filter: String,
    pub(crate) selected_id: Option<String>,
    pub(crate) known_good: Option<(String, String)>,
    pub(crate) reference_error: Option<String>,
    pub(crate) reference_pending: bool,
    pub(crate) comparison: Option<ComparisonSummary>,
    pub(crate) comparing: bool,
    pub(crate) comparison_error: Option<String>,
    pub(crate) expanded_task_id: Option<String>,
    pub(crate) task_diff: Option<HistoryTaskDiffProjection>,
    pub(crate) task_diff_loading: bool,
    pub(crate) task_diff_error: Option<String>,
    pub(crate) loading: bool,
    /// Why the list could not be read.
    pub(crate) error: Option<String>,
    /// What else went wrong here, as a whole sentence.
    pub(crate) problem: Option<String>,
    /// The latest scan is not in this list, and why.
    pub(crate) save_error: Option<String>,
    pub(crate) delete_review: Option<wfdiag_app::domain::history::DeleteReview>,
    pub(crate) deleting: bool,
    pub(crate) clear_confirm: bool,
    pub(crate) label_draft: String,
    pub(crate) label_editing: bool,
    pub(crate) tag_draft: String,
    pub(crate) ack_busy: bool,
    pub(crate) trends: Option<Vec<TaskTrend>>,
    pub(crate) trends_loading: bool,
    pub(crate) trends_error: Option<String>,
    pub(crate) trends_baseline_id: Option<String>,
    /// Compare the selected scan with "my normal" instead of the scan before it.
    pub(crate) compare_with_normal: bool,
}

/// Everything the History page can ask for.
#[derive(Clone)]
pub(crate) enum HistoryMsg {
    Verify,
    CancelVerification,
    Refresh,
    FilterChanged(String),
    Select(String),
    OpenSaved(String, wfdiag_native_history::Timestamp),
    Timeline(bool),
    ToggleTaskDetail(String),
    OutputPage {
        task_id: String,
        side: wfdiag_native_history::OutputSide,
        page: usize,
    },
    ReviewDelete(Option<String>),
    ConfirmDelete(wfdiag_app::domain::history::DeleteReview),
    ToggleClearConfirm(bool),
    ClearConfirmed,
    BeginLabelEdit,
    CancelLabelEdit,
    LabelDraftChanged(String),
    SaveLabel,
    TagDraftChanged(String),
    SaveTags,
    RequestTrends,
    SetKnownGood(Option<String>),
    CompareWithNormal(bool),
}
