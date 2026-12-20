//! The Diagnostics screen's own view state and message alphabet.

#![deny(unsafe_code)]

use crate::app::policy::scan_kind_label;
use crate::app::state::DiagnosticAnalysisDisplay;
use std::collections::{BTreeMap, HashMap};
use wfdiag_app::domain::scan::ScanPhase;
use wfdiag_native_diagnostics::{DiagnosticTask, ScanKind};
use wfdiag_ui_core::{DiagnosticTaskResult, TaskProgressStatus};

/// The detailed task panes keep their own scroll areas. These sections use
/// the page host's standard scroller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum GuideTab {
    #[default]
    Start,
    Problems,
    Areas,
    Coverage,
    Maintenance,
    Health,
    Scope,
    Area(wfdiag_native_issues::guidance::Area),
    Explanation,
    Timeline,
    Cases,
    Applications,
    Checklist,
    Check,
    Share,
    Details,
    /// One problem with its ways to fix, by catalog rule id.
    Problem(&'static str),
}

/// Everything the Diagnostics page renders.
#[derive(Default)]
pub(crate) struct DiagnosticsScreen {
    pub(crate) topic: wfdiag_app::domain::dashboard::Topic,
    pub(crate) inspection: wfdiag_native_issues::guidance::inspect::Browse,
    pub(crate) full_scope: bool,
    pub(crate) all_problems: bool,
    pub(crate) scope_category: Option<String>,
    pub(crate) symptom_query: wfdiag_native_issues::guidance::SymptomQuery,
    pub(crate) first_guide: windows_reactor::ElementRef<windows_reactor::Button>,
    pub(crate) next_scan_private: bool,
    pub(crate) private_scan: bool,
    pub(crate) checklist: wfdiag_app::domain::checklist::Checklist,
    pub(crate) tab: GuideTab,
    /// A catalog ID selected in All tools, never a path or a raw reading.
    pub(crate) guide_item: Option<String>,
    pub(crate) guidance: wfdiag_app::domain::cases::CaseSnapshot,
    pub(crate) note: Option<(String, String)>,
    pub(crate) incidents: wfdiag_native_issues::guidance::IncidentBrowser,
    pub(crate) recent_clip: Option<std::sync::Arc<wfdiag_native_issues::guidance::RecordingNote>>,
    pub(crate) more_timeline: bool,
    pub(crate) overview: Option<std::sync::Arc<wfdiag_native_issues::overview::ScanOverview>>,
    pub(crate) results: Vec<DiagnosticTaskResult>,
    pub(crate) catalog: Vec<DiagnosticTask>,
    pub(crate) expected_task_ids: Vec<String>,
    pub(crate) task_statuses: HashMap<String, TaskProgressStatus>,
    pub(crate) scan_kind: Option<ScanKind>,
    pub(crate) duration_ms: u64,
    pub(crate) total: usize,
    pub(crate) completed: usize,
    pub(crate) errors: usize,
    pub(crate) activity: Option<wfdiag_app::domain::scan::ScanActivity>,
    pub(crate) clock: Option<windows_reactor::ComponentTimer>,
    pub(crate) scan_phase: ScanPhase,
    pub(crate) selected_task_id: Option<String>,
    pub(crate) filter: String,
    pub(crate) raw_output: bool,
    pub(crate) raw_page: usize,
    pub(crate) analyses: BTreeMap<String, DiagnosticAnalysisDisplay>,
}

impl DiagnosticsScreen {
    /// Whether a scan occupies the engine.
    pub(crate) const fn busy(&self) -> bool {
        !matches!(self.scan_phase, ScanPhase::Idle)
    }

    /// Whether the scan is winding down after a Stop.
    pub(crate) const fn cancelling(&self) -> bool {
        matches!(self.scan_phase, ScanPhase::Cancelling)
    }

    /// The name the status line uses for the running or last scan.
    pub(crate) fn scan_label(&self) -> &'static str {
        self.scan_kind.map_or("Scan", scan_kind_label)
    }

    /// The session the visible results came from.
    pub(crate) fn visible_session_id(&self) -> Option<&str> {
        self.results
            .first()
            .map(|result| result.session_id.as_str())
    }
}

/// Everything the Diagnostics page can ask for.
#[derive(Clone)]
pub(crate) enum DiagnosticsMsg {
    /// Repaint the visible elapsed time without polling the diagnostic workers.
    Elapsed,
    Checklist(wfdiag_app::domain::checklist::Action),
    CopyChecklist,
    KeepNextPrivate(bool),
    Section(GuideTab),
    RunCheck(String),
    Topic(wfdiag_app::domain::dashboard::Topic),
    SectionChecks(
        wfdiag_native_issues::guidance::Area,
        wfdiag_app::domain::dashboard::Topic,
        Vec<String>,
    ),
    SourceArea(String),
    AllProblems(bool),
    FullScope(bool),
    ScopeCategory(String),
    Application(wfdiag_app::domain::applications::Selection),
    ExplainApplication,
    OpenRecorder(wfdiag_app::domain::recording_link::RecordingLink),
    ApplicationLogs,
    Advanced(bool),
    Inspect(String),
    OpenReading(String, wfdiag_native_issues::guidance::inspect::Choice),
    Browse(String, wfdiag_native_issues::guidance::inspect::Choice),
    FindSymptom(wfdiag_native_issues::guidance::SymptomQuery),
    CheckSymptom(wfdiag_native_issues::guidance::Symptom),
    Recheck,
    FollowUp(String, wfdiag_app::domain::follow_up::CheckChoice),
    ChooseDevice(String, Option<wfdiag_native_issues::guidance::DeviceKey>),
    RestartCheck(Option<String>),
    Resume(String),
    WriteNote(String, String),
    SaveNote(String, bool),
    RateRecheck(
        wfdiag_native_issues::guidance::Checkpoint,
        wfdiag_native_issues::guidance::SymptomAnswer,
    ),
    Incident(wfdiag_native_issues::guidance::IncidentAction),
    MoreTimeline,
    RequestQuickScan,
    RequestFullScan,
    CancelScan,
    FilterChanged(String),
    SetRawOutput(bool),
    RawPage(String, usize),
    SelectResult(String),
    RetryCheck(String),
    AnalyzeSelected,
    RetrySelectedAnalysis,
    CancelAnalysis,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wfdiag_native_diagnostics::DiagnosticOutput;

    fn screen(phase: ScanPhase) -> DiagnosticsScreen {
        DiagnosticsScreen {
            scan_phase: phase,
            ..DiagnosticsScreen::default()
        }
    }

    #[test]
    fn only_a_non_idle_phase_is_busy() {
        assert!(!screen(ScanPhase::Idle).busy());
        assert!(screen(ScanPhase::Cancelling).busy());
    }

    #[test]
    fn only_the_cancelling_phase_is_cancelling() {
        assert!(!screen(ScanPhase::Idle).cancelling());
        assert!(screen(ScanPhase::Cancelling).cancelling());
    }

    #[test]
    fn the_scan_label_falls_back_before_the_first_scan() {
        assert_eq!(DiagnosticsScreen::default().scan_label(), "Scan");
        assert_eq!(
            DiagnosticsScreen {
                scan_kind: Some(ScanKind::Quick),
                ..DiagnosticsScreen::default()
            }
            .scan_label(),
            scan_kind_label(ScanKind::Quick)
        );
    }

    #[test]
    fn the_visible_session_is_the_first_results_session() {
        assert_eq!(DiagnosticsScreen::default().visible_session_id(), None);
        let screen = DiagnosticsScreen {
            results: vec![DiagnosticTaskResult::new(
                "session-7",
                "computer_system",
                Arc::new(DiagnosticOutput {
                    success: true,
                    output: String::new(),
                    error: None,
                    duration_ms: 1,
                }),
            )],
            ..DiagnosticsScreen::default()
        };
        assert_eq!(screen.visible_session_id(), Some("session-7"));
    }
}
