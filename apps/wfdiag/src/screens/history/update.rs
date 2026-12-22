//! How the History screen answers its own messages and the engine's events.

#![deny(unsafe_code)]

use crate::app::consts::HISTORY_TREND_SCAN_LIMIT;
use crate::app::policy::rejection_text;
use crate::app::screen::ScreenCx;
use crate::app::state::HistoryTaskDiffProjection;
use crate::dialogs::notice::state::NoticeKind;
use crate::screens::history::state::{HistoryMsg, HistoryScreen};
use wfdiag_app::{AppCommand, AppEvent, DispatchOutcome, HistoryEvent, HistoryRequest};

impl HistoryScreen {
    pub(crate) fn update(&mut self, message: HistoryMsg, cx: &mut ScreenCx<'_>) {
        match message {
            HistoryMsg::SetKnownGood(session_id) => {
                let result = cx.dispatch(AppCommand::SetKnownGood { session_id });
                if !result.is_accepted() {
                    cx.report_rejection(&result);
                }
            }
            HistoryMsg::Verify => {
                if !cx.shell.deterministic_visual && !self.ack_busy && !self.label_editing {
                    let outcome = cx.dispatch(AppCommand::VerifyHistory);
                    if outcome.is_accepted() {
                        self.clear_confirm = false;
                        self.error = None;
                        cx.status("Checking the saved scan files…".to_string());
                    } else {
                        cx.report_rejection(&outcome);
                    }
                }
            }
            HistoryMsg::CancelVerification => {
                let outcome = cx.dispatch(AppCommand::CancelHistoryVerification);
                if outcome.is_accepted() {
                    cx.status("Stopping after the current file…".to_string());
                }
            }
            HistoryMsg::Refresh => self.request_list(cx),
            HistoryMsg::FilterChanged(value) => {
                self.dismiss_delete(cx);
                self.filter = value;
            }
            HistoryMsg::Select(scan_id) => self.select_scan(scan_id, cx),
            HistoryMsg::CompareWithNormal(on) => self.compare_with_normal = on,
            HistoryMsg::OpenSaved(id, time) => {
                self.filter.clear();
                self.open_when_listed = Some((id, time));
                cx.effect(crate::app::screen::Effect::Transition(
                    crate::app::state::Page::History,
                ));
                self.request_list(cx);
            }
            HistoryMsg::Timeline(show) => {
                self.saved_timeline = None;
                if show
                    && let Some(scan) = self
                        .selected_id
                        .as_ref()
                        .and_then(|id| self.summaries.iter().find(|s| s.id == *id))
                {
                    let mut timeline = wfdiag_app::domain::history::SavedTimeline::new(
                        scan.id.clone(),
                        scan.timestamp,
                    );
                    let result = cx.dispatch(AppCommand::LoadHistoryScan {
                        scan_id: scan.id.clone(),
                    });
                    if !result.is_accepted() {
                        timeline.unavailable = true;
                        cx.report_rejection(&result);
                    }
                    self.saved_timeline = Some(timeline);
                }
            }
            HistoryMsg::ToggleTaskDetail(task_id) => self.toggle_task_detail(task_id, cx),
            HistoryMsg::OutputPage {
                task_id,
                side,
                page,
            } => {
                use wfdiag_native_history::OutputSide;
                if let Some(projection) = self
                    .task_diff
                    .as_mut()
                    .filter(|p| p.data.task_id == task_id)
                {
                    let page = projection.data.page(side, page).index;
                    match side {
                        OutputSide::Previous => projection.previous_page = page,
                        OutputSide::Current => projection.current_page = page,
                    }
                }
            }
            HistoryMsg::ToggleClearConfirm(open) => {
                self.dismiss_delete(cx);
                self.clear_confirm = open;
            }
            HistoryMsg::ReviewDelete(id) => {
                if !cx.shell.deterministic_visual && (id.is_none() || self.selected_id == id) {
                    self.clear_confirm = false;
                    let result = cx.dispatch(AppCommand::ReviewHistoryDeletion(id));
                    if !result.is_accepted() {
                        cx.report_rejection(&result);
                    }
                }
            }
            HistoryMsg::ConfirmDelete(review) => {
                if !cx.shell.deterministic_visual
                    && !self.ack_busy
                    && self.selected_id.as_deref() == Some(review.id())
                {
                    let result = cx.dispatch(AppCommand::DeleteHistoryScan(review));
                    if result.is_accepted() {
                        self.ack_busy = true;
                        cx.status("Deleting this session…");
                    } else {
                        cx.report_rejection(&result);
                    }
                }
            }
            HistoryMsg::ClearConfirmed => self.request_clear(cx),
            HistoryMsg::BeginLabelEdit => self.begin_label_edit(),
            HistoryMsg::CancelLabelEdit => self.cancel_label_edit(),
            HistoryMsg::LabelDraftChanged(value) => self.label_draft = value,
            HistoryMsg::SaveLabel => self.request_label_save(cx),
            HistoryMsg::TagDraftChanged(value) => self.tag_draft = value,
            HistoryMsg::SaveTags => self.request_tags_save(cx),
            HistoryMsg::RequestTrends => self.request_trends(cx),
        }
    }

    fn dismiss_delete(&mut self, cx: &mut ScreenCx<'_>) {
        if self.delete_review.take().is_some() {
            cx.dispatch(AppCommand::ReviewHistoryDeletion(None));
        }
    }

    pub(crate) fn request_list(&mut self, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual {
            return;
        }
        let outcome = cx.dispatch(AppCommand::ListHistory);
        if outcome.is_accepted() {
            self.error = None;
            self.problem = None;
        } else if let Some(reason) = outcome.rejection() {
            self.error = Some(rejection_text(reason));
        }
    }

    pub(crate) fn select_scan(&mut self, scan_id: String, cx: &mut ScreenCx<'_>) {
        self.saved_timeline = None;
        self.open_when_listed = None;
        self.dismiss_delete(cx);
        self.label_draft =
            crate::app::policy::history_label_draft_for_selection(&self.summaries, &scan_id);
        self.label_editing = false;
        self.tag_draft =
            crate::app::policy::history_tag_draft_for_selection(&self.summaries, &scan_id);
        self.selected_id = Some(scan_id.clone());
        self.request_comparison(scan_id, cx);
    }

    pub(crate) fn request_comparison(&mut self, selected_id: String, cx: &mut ScreenCx<'_>) {
        self.clear_task_diff();
        self.comparing = false;
        self.comparison = None;
        self.comparison_error = None;
        let Some(latest_id) = self.summaries.first().map(|scan| scan.id.clone()) else {
            cx.dispatch(AppCommand::ClearHistoryComparison);
            self.selected_id = None;
            cx.status("No history comparison is available".to_string());
            return;
        };
        if selected_id == latest_id {
            cx.dispatch(AppCommand::ClearHistoryComparison);
            cx.status("Latest scan is the comparison baseline".to_string());
            return;
        }
        match cx.dispatch(AppCommand::CompareHistory {
            current_id: latest_id,
            previous_id: selected_id,
            summary_only: true,
        }) {
            DispatchOutcome::Accepted { .. } => {
                self.comparing = true;
                cx.status("Comparing the selected scan with latest…".to_string());
            }
            outcome => {
                if let Some(reason) = outcome.rejection() {
                    self.comparison_error = Some(rejection_text(reason));
                }
            }
        }
    }

    pub(crate) fn clear_task_diff(&mut self) {
        self.expanded_task_id = None;
        self.task_diff = None;
        self.task_diff_error = None;
        self.task_diff_loading = false;
    }

    pub(crate) fn toggle_task_detail(&mut self, task_id: String, cx: &mut ScreenCx<'_>) {
        if self.expanded_task_id.as_deref() == Some(task_id.as_str()) {
            self.clear_task_diff();
            return;
        }
        let Some(comparison) = self.comparison.as_ref() else {
            return;
        };
        if !crate::app::policy::history_change_rows(comparison)
            .iter()
            .any(|(_, change)| change.task_id == task_id)
        {
            return;
        }
        let current_id = comparison.current_scan.id.clone();
        let previous_id = comparison.previous_scan.id.clone();
        self.clear_task_diff();
        self.expanded_task_id = Some(task_id.clone());
        match cx.dispatch(AppCommand::HistoryTaskDiff {
            current_id,
            previous_id,
            task_id,
        }) {
            DispatchOutcome::Accepted { .. } => {
                self.task_diff_loading = true;
                cx.status("Loading stored task details…".to_string());
            }
            outcome => {
                if let Some(reason) = outcome.rejection() {
                    let message = rejection_text(reason);
                    self.task_diff_error = Some(message.clone());
                    cx.status(format!("Could not load stored task details · {message}"));
                }
            }
        }
    }

    pub(crate) fn invalidate_trends(&mut self) {
        self.trends = None;
        self.trends_loading = false;
        self.trends_error = None;
        self.trends_baseline_id = None;
    }

    pub(crate) fn request_trends(&mut self, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual || self.trends_loading {
            return;
        }
        self.trends_baseline_id = self.summaries.first().map(|scan| scan.id.clone());
        self.trends_error = None;
        match cx.dispatch(AppCommand::HistoryTrends {
            limit: HISTORY_TREND_SCAN_LIMIT,
        }) {
            DispatchOutcome::Accepted { .. } => self.trends_loading = true,
            outcome => {
                if let Some(reason) = outcome.rejection() {
                    self.trends_error = Some(rejection_text(reason));
                }
            }
        }
    }

    pub(crate) fn begin_label_edit(&mut self) {
        let Some(scan_id) = self.selected_id.as_deref() else {
            return;
        };
        self.label_draft =
            crate::app::policy::history_label_draft_for_selection(&self.summaries, scan_id);
        self.label_editing = true;
    }

    pub(crate) fn cancel_label_edit(&mut self) {
        if let Some(scan_id) = self.selected_id.as_deref() {
            self.label_draft =
                crate::app::policy::history_label_draft_for_selection(&self.summaries, scan_id);
        }
        self.label_editing = false;
    }

    pub(crate) fn request_label_save(&mut self, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual || self.ack_busy {
            return;
        }
        let Some(scan_id) = self.selected_id.clone() else {
            return;
        };
        let label = self.label_draft.trim();
        let label = (!label.is_empty()).then(|| label.to_string());
        match cx.dispatch(AppCommand::SaveHistoryLabel { scan_id, label }) {
            DispatchOutcome::Accepted { .. } => {
                self.ack_busy = true;
                cx.status("Saving label…".to_string());
            }
            outcome => cx.report_rejection(&outcome),
        }
    }

    pub(crate) fn request_tags_save(&mut self, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual || self.ack_busy {
            return;
        }
        let Some(scan_id) = self.selected_id.clone() else {
            return;
        };
        let tags: Vec<String> = self
            .tag_draft
            .split(',')
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .map(str::to_string)
            .collect();
        match cx.dispatch(AppCommand::SaveHistoryTags { scan_id, tags }) {
            DispatchOutcome::Accepted { .. } => {
                self.ack_busy = true;
                cx.status("Saving tags…".to_string());
            }
            outcome => cx.report_rejection(&outcome),
        }
    }

    pub(crate) fn request_clear(&mut self, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual || self.ack_busy {
            return;
        }
        match cx.dispatch(AppCommand::ClearHistory) {
            DispatchOutcome::Accepted { .. } => {
                self.ack_busy = true;
                self.clear_confirm = false;
                cx.status("Clearing scan history…".to_string());
            }
            outcome => {
                // Close the confirmation: a dialog still declared open would
                // be re-shown by Reactor with nothing left to answer.
                self.clear_confirm = false;
                cx.report_rejection(&outcome);
            }
        }
    }

    pub(crate) fn on_app_event(&mut self, event: &AppEvent, cx: &mut ScreenCx<'_>) {
        let AppEvent::History(event) = event else {
            return;
        };
        if let HistoryEvent::Loaded { scan } = event {
            if let Some(timeline) = &mut self.saved_timeline {
                timeline.accept(scan);
            }
            return;
        }
        match event.clone() {
            HistoryEvent::VerificationCancelled => {
                cx.status(self.verification.message().to_string());
            }
            HistoryEvent::Listed { scans } => {
                // A listing normally ends an earlier error. The one that
                // follows a failed Clear shows what survived, and the engine
                // keeps that failure for it: it must stay on screen.
                self.error = None;
                self.problem = cx
                    .history_clear_failure()
                    .map(|error| format!("Some scans could not be cleared · {error}"));
                let latest_id = scans.first().map(|scan| scan.id.clone());
                let verified =
                    self.verification == wfdiag_app::domain::history::VerificationState::Complete;
                if verified {
                    self.clear_task_diff();
                    self.comparison_error = None;
                }
                let baseline_changed = verified
                    || crate::app::policy::history_trends_baseline_changed(
                        self.trends_baseline_id.as_deref(),
                        latest_id.as_deref(),
                    );
                // A newer scan at the top changes what "compare with latest"
                // means, so the open comparison is re-requested.
                let comparison_refresh_target =
                    crate::app::policy::history_comparison_refresh_target(
                        self.comparison
                            .as_ref()
                            .map(|comparison| comparison.current_scan.id.as_str()),
                        &scans,
                        self.selected_id.as_deref(),
                    );
                if self
                    .selected_id
                    .as_ref()
                    .is_some_and(|selected| !scans.iter().any(|scan| &scan.id == selected))
                {
                    self.selected_id = None;
                    cx.dispatch(AppCommand::ClearHistoryComparison);
                    self.comparing = false;
                    self.comparison = None;
                    self.comparison_error = None;
                    self.clear_task_diff();
                    self.label_draft.clear();
                    self.label_editing = false;
                    self.tag_draft.clear();
                }
                cx.status(if let Some(error) = &self.problem {
                    format!("{} scans remain · {error}", scans.len())
                } else if verified {
                    format!(
                        "History verified · {} available · {} unreadable",
                        scans.len(),
                        self.unreadable
                    )
                } else {
                    format!("History loaded · {} scans", scans.len())
                });
                if baseline_changed {
                    self.invalidate_trends();
                    if latest_id.is_some() {
                        self.request_trends(cx);
                    }
                }
                if self
                    .saved_timeline
                    .as_ref()
                    .is_some_and(|t| !scans.iter().any(|s| t.matches(&s.id, s.timestamp)))
                {
                    self.saved_timeline = None;
                }
                if let Some((id, stamp)) = self.open_when_listed.take() {
                    if scans.iter().any(|s| s.id == id && s.timestamp == stamp) {
                        self.select_scan(id, cx);
                    } else {
                        self.problem = Some("The saved scan is no longer available.".into());
                    }
                } else if let Some(selected) = comparison_refresh_target {
                    self.request_comparison(selected, cx);
                } else if !self.label_editing
                    && let Some(selected) = self.selected_id.clone()
                {
                    self.label_draft = crate::app::policy::history_label_draft_for_selection(
                        &self.summaries,
                        &selected,
                    );
                }
            }
            HistoryEvent::ComparedSummary { comparison } => {
                self.comparing = false;
                self.comparison_error = None;
                cx.status(comparison.coverage_text());
            }
            HistoryEvent::TaskDiff { diff } => {
                if self.expanded_task_id.as_deref() != Some(diff.task_id.as_str()) {
                    return;
                }
                self.task_diff_loading = false;
                self.task_diff = Some(HistoryTaskDiffProjection {
                    data: diff,
                    previous_page: 0,
                    current_page: 0,
                });
                self.task_diff_error = None;
                cx.status("Stored task details loaded".to_string());
            }
            HistoryEvent::Trends { trends } => {
                // An empty answer is a real answer: it renders "no trends yet"
                // rather than staying on the spinner.
                self.trends_loading = false;
                self.trends_error = None;
                self.trends = Some(trends);
            }
            HistoryEvent::LabelSaved { .. } => {
                self.ack_busy = false;
                self.label_editing = false;
                let outcome = if self.label_draft.trim().is_empty() {
                    "Label removed"
                } else {
                    "Label saved"
                };
                cx.status(outcome.to_string());
                cx.notice(NoticeKind::Success, outcome, "Scan history updated");
                self.request_list(cx);
            }
            HistoryEvent::TagsSaved { .. } => {
                self.ack_busy = false;
                cx.status("Tags saved".to_string());
                cx.notice(NoticeKind::Success, "Tags saved", "Scan history updated");
                self.request_list(cx);
            }
            HistoryEvent::Deleted { scan_id } => {
                if self.selected_id.as_ref() == Some(&scan_id) {
                    self.saved_timeline = None;
                }
                self.ack_busy = false;
                self.error = None;
                self.comparing = false;
                self.comparison = None;
                self.comparison_error = None;
                self.clear_task_diff();
                self.invalidate_trends();
                if self.selected_id.as_ref() == Some(&scan_id) {
                    self.selected_id = None;
                    self.label_draft.clear();
                    self.label_editing = false;
                    self.tag_draft.clear();
                }
                cx.status("Session deleted from History");
                cx.notice(
                    NoticeKind::Success,
                    "Session deleted",
                    "Other saved sessions were kept.",
                );
                self.request_list(cx);
            }
            HistoryEvent::Cleared => {
                self.open_when_listed = None;
                self.saved_timeline = None;
                self.ack_busy = false;
                self.error = None;
                self.problem = None;
                self.save_error = None;
                self.selected_id = None;
                self.comparing = false;
                self.comparison = None;
                self.comparison_error = None;
                self.clear_task_diff();
                self.invalidate_trends();
                self.label_draft.clear();
                self.label_editing = false;
                self.tag_draft.clear();
                cx.status("Scan history cleared".to_string());
                cx.notice(
                    NoticeKind::Success,
                    "Scan history cleared",
                    "Every saved scan was removed",
                );
            }
            HistoryEvent::Failed { request, error } => match request {
                HistoryRequest::List => {
                    self.error = Some(error.clone());
                    cx.status(format!("Could not load history · {error}"));
                }
                HistoryRequest::Compare | HistoryRequest::CompareToLatest => {
                    self.comparing = false;
                    self.comparison = None;
                    self.comparison_error = Some(error.clone());
                    cx.status(format!("Could not compare history · {error}"));
                }
                HistoryRequest::TaskDiff => {
                    self.task_diff_loading = false;
                    self.task_diff = None;
                    self.task_diff_error = Some(error.clone());
                    cx.status(format!("Could not load stored task details · {error}"));
                }
                HistoryRequest::Trends => {
                    self.trends_loading = false;
                    self.trends_error = Some(error);
                }
                HistoryRequest::Label => {
                    self.ack_busy = false;
                    cx.status(format!("Could not save label · {error}"));
                    cx.notice(NoticeKind::Error, "Label not saved", error);
                }
                HistoryRequest::Tags => {
                    self.ack_busy = false;
                    cx.status(format!("Could not save tags · {error}"));
                    cx.notice(NoticeKind::Error, "Tags not saved", error);
                }
                HistoryRequest::Delete => {
                    self.ack_busy = false;
                    self.clear_task_diff();
                    self.invalidate_trends();
                    cx.status(format!("Could not confirm deletion · {error}"));
                    cx.notice(NoticeKind::Error, "Check the refreshed History list", error);
                    self.request_list(cx);
                }
                HistoryRequest::Clear => {
                    self.ack_busy = false;
                    self.problem = Some(format!("History was not cleared · {error}"));
                    // The engine dropped every read that was under way and
                    // is listing what survived. No answer will come for
                    // those reads, so end their waits here.
                    self.comparing = false;
                    self.comparison = None;
                    self.comparison_error = None;
                    self.clear_task_diff();
                    self.invalidate_trends();
                    cx.status(format!("Could not clear history · {error}"));
                    cx.notice(NoticeKind::Error, "History not cleared", error);
                }
                HistoryRequest::Load => {
                    if let Some(open) = &mut self.saved_timeline {
                        open.unavailable = true;
                    }
                }
                HistoryRequest::AutoSave => {
                    self.save_error = Some(format!("Scan history was not saved: {error}"));
                }
            },
            _ => {}
        }
    }
}
