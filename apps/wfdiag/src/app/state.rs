//! The value types the root component stores as fields.
//!
//! Everything here is **view state**: what is on screen, what the user is
//! editing, and which overlay is open. Engine state — results, issues, history,
//! provider status, staged remediations — lives in
//! [`wfdiag_app::AppSnapshot`] and is projected into these types after every
//! drain. Nothing in this module holds a request id or a worker handle.

#![deny(unsafe_code)]

use crate::platform::save_picker::{ValidatedExportPath, ValidatedSupportPackagePaths};
use wfdiag_app::domain::ai_intent::PendingAiIntent;
use wfdiag_native_ai_analysis::GroundingTrace;
use wfdiag_native_ai_chat::{ChatToolHistory, ProviderUse};
use wfdiag_native_ai_provider::AIProvider;
use wfdiag_native_history::TaskDiffProjection;
use wfdiag_native_remediation::broker::ActionRequest;
#[cfg(test)]
use wfdiag_ui_core::SystemStats;

pub(crate) use wfdiag_app::domain::navigation::Page;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PageTransition {
    pub(crate) previous: Page,
    pub(crate) next: Page,
}

impl PageTransition {
    pub(crate) fn between(previous: Page, next: Page) -> Option<Self> {
        (previous != next).then_some(Self { previous, next })
    }

    pub(crate) fn leaves_processes(self) -> bool {
        self.previous == Page::Processes && self.next != Page::Processes
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum AiMode {
    #[default]
    Assistant,
    ScanReport,
}

#[derive(Clone, Copy)]
pub(crate) struct AiPreparationUi<'a> {
    pub(crate) intent: Option<&'a PendingAiIntent>,
    pub(crate) error: Option<&'a str>,
    pub(crate) scan_busy: bool,
    pub(crate) scan_cancelling: bool,
    pub(crate) completed: usize,
    pub(crate) total: usize,
    pub(crate) current_task: Option<&'a str>,
}

impl AiPreparationUi<'_> {
    pub(crate) fn is_chat(self) -> bool {
        self.intent.is_some_and(PendingAiIntent::is_chat)
    }

    pub(crate) fn is_report(self) -> bool {
        self.intent.is_some_and(PendingAiIntent::is_report)
    }
}

/// Approval is bound to the service-issued offer, including across native redraws.
pub(crate) use wfdiag_app::FullScanRequest as FullScanConsent;

/// The local-to-cloud question, projected for rendering.
///
/// The decision itself is [`wfdiag_app::AppCommand::CloudFallbackDecision`];
/// this is only what the panel prints.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CloudFallbackConsent {
    pub(crate) candidate: AIProvider,
    pub(crate) local_provider: AIProvider,
    pub(crate) reason: String,
    pub(crate) saving: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ChatDisplayRole {
    User,
    Assistant,
}

#[derive(Clone, Debug)]
pub(crate) struct ChatDisplayMessage {
    pub(crate) source: Option<wfdiag_app::snapshot_ai::ScanSource>,
    pub(crate) turn: u64,
    pub(crate) role: ChatDisplayRole,
    pub(crate) text: String,
    /// Memoized `Arc<str>` populated once a bubble stops streaming so
    /// `MarkdownComponent` takes the `Arc::ptr_eq` fast path on every frame.
    pub(crate) cached_text: Option<std::sync::Arc<str>>,
    pub(crate) provider_use: Option<ProviderUse>,
    pub(crate) finish_reason: Option<String>,
    pub(crate) terminal_message: Option<String>,
    pub(crate) tools: ChatToolHistory,
    pub(crate) proposals: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DiagnosticAnalysisDisplay {
    pub(crate) interpretation: Option<String>,
    pub(crate) provider_use: Option<ProviderUse>,
    pub(crate) grounding: Option<GroundingTrace>,
    pub(crate) cached: bool,
    pub(crate) error: Option<String>,
    pub(crate) busy: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct IssuePrioritizationDisplay {
    pub(crate) text: Option<String>,
    pub(crate) provider_use: Option<ProviderUse>,
    pub(crate) cached: bool,
    pub(crate) error: Option<String>,
    pub(crate) busy: bool,
}

/// The catalog ids one fix-plan row (or its "review together" batch) names,
/// pinned to the fingerprints the plan was generated against.
#[derive(Clone, Debug)]
pub(crate) struct FixPlanActionSelection {
    pub(crate) actions: Vec<ActionRequest>,
    pub(crate) expected_scan_fingerprint: String,
    pub(crate) expected_catalog_fingerprint: String,
}

/// Only the page positions belong to the shell. The worker owns the diff.
#[derive(Clone, Debug)]
pub(crate) struct HistoryTaskDiffProjection {
    pub(crate) data: std::sync::Arc<TaskDiffProjection>,
    pub(crate) previous_page: usize,
    pub(crate) current_page: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct HistoryTrendBadge {
    pub(crate) label: String,
    pub(crate) description: String,
}

/// What the shell must do with a rendered export payload once it arrives.
///
/// The destination was chosen before the render was requested (the picker
/// answers first, #140), so this is a pure "where does the payload go".
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PendingExportAction {
    ShareToWindowsForum,
    EmailReport,
    CopyDiagnosticReport,
    SupportPackage {
        paths: ValidatedSupportPackagePaths,
    },
    /// Write the rendered report to the user-chosen, policy-validated path.
    SaveToFile {
        path: ValidatedExportPath,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_disk_data_updates_one_point_and_two_captures_can_share_a_second() {
        use wfdiag_app::domain::telemetry::{History, Metric};
        let mut history = History::default();
        let mut stats = SystemStats {
            capture_id: 12,
            timestamp: 10,
            ..SystemStats::default()
        };
        history.push_stats(&stats);
        stats.storage_used_percent = 75.;
        history.push_stats(&stats);
        assert_eq!(history.samples[0].value(Metric::Storage), Some(75.0));
        stats.capture_id += 1;
        history.push_stats(&stats);
        assert_eq!(history.samples.len(), 2);
    }

    #[test]
    fn page_transition_classifies_every_process_exit_and_ignores_noops() {
        for previous in Page::ALL {
            for next in Page::ALL {
                let transition = PageTransition::between(previous, next);
                if previous == next {
                    assert_eq!(transition, None);
                    continue;
                }
                let transition = transition.expect("different pages produce a transition");
                assert_eq!(transition.previous, previous);
                assert_eq!(transition.next, next);
                assert_eq!(
                    transition.leaves_processes(),
                    previous == Page::Processes && next != Page::Processes,
                    "{previous:?} -> {next:?}"
                );
            }
        }
    }

    #[test]
    fn only_the_live_surfaces_consume_telemetry() {
        for page in Page::ALL {
            assert_eq!(
                page.consumes_live_telemetry(),
                matches!(page, Page::Monitor | Page::Processes),
                "{page:?}"
            );
        }
    }
}
