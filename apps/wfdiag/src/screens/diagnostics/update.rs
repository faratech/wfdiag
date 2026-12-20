//! How the Diagnostics screen answers its own messages and the engine's events.

#![deny(unsafe_code)]

use crate::app::policy::{
    scan_complete_text, scan_kind_label, scan_progress_text, scan_result_text,
};
use crate::app::screen::{Effect, ScreenCx};
use crate::screens::diagnostics::state::{DiagnosticsMsg, DiagnosticsScreen, GuideTab};
use crate::screens::diagnostics::view::diagnostic_matches_filter;
use wfdiag_app::{AnalysisEvent, AppCommand, AppEvent, DispatchOutcome, ScanEvent};
use wfdiag_native_diagnostics::ScanKind;

impl DiagnosticsScreen {
    pub(crate) fn update(&mut self, message: DiagnosticsMsg, cx: &mut ScreenCx<'_>) {
        match message {
            DiagnosticsMsg::Elapsed => self.clock = None,
            DiagnosticsMsg::Checklist(action) => {
                use wfdiag_app::domain::checklist::Action;
                if cx.shell.deterministic_visual {
                    return;
                }
                let run = matches!(action, Action::Run(..));
                let result = cx.dispatch(AppCommand::Checklist(action));
                if !result.is_accepted() {
                    cx.report_rejection(&result);
                } else if run {
                    cx.status("Running the reviewed checks…");
                }
            }
            DiagnosticsMsg::CopyChecklist => {
                if !cx.shell.deterministic_visual
                    && let Some(review) = &self.checklist.review
                {
                    cx.effect(Effect::CopyText {
                        text: review.code().to_owned(),
                        label: "Checklist",
                    });
                }
            }
            DiagnosticsMsg::Application(choice) => {
                let result = cx.dispatch(AppCommand::InspectApplication(choice));
                if result.is_accepted() {
                    self.tab = GuideTab::Applications;
                    cx.effect(Effect::Transition(crate::app::state::Page::Diagnostics));
                } else {
                    cx.report_rejection(&result);
                }
            }
            DiagnosticsMsg::ExplainApplication => {
                let result = cx.dispatch(AppCommand::PrepareApplicationHelp);
                if !result.is_accepted() {
                    cx.report_rejection(&result);
                }
            }
            DiagnosticsMsg::OpenRecorder(link) => cx.effect(Effect::OpenRecorder(link)),
            DiagnosticsMsg::ApplicationLogs => {
                if !self.busy() {
                    cx.effect(Effect::BeginTargetedScan(vec!["event_logs".into()]));
                }
            }
            DiagnosticsMsg::KeepNextPrivate(enabled) => {
                let result = cx.dispatch(AppCommand::KeepNextScanPrivate(enabled));
                if !result.is_accepted() {
                    cx.report_rejection(&result);
                }
            }
            DiagnosticsMsg::Advanced(value) => {
                let result = cx.dispatch(AppCommand::UpdateSetting(
                    wfdiag_native_settings::SettingsUpdate::AdvancedDiagnostics(value),
                ));
                if let DispatchOutcome::Rejected(_) = result {
                    cx.report_rejection(&result);
                }
            }
            DiagnosticsMsg::Browse(id, choice) => {
                if self.tab == GuideTab::Details
                    && !self.raw_output
                    && !self.busy()
                    && self.effective_selected_task_id() == Some(id.as_str())
                {
                    if id != self.inspection.task {
                        self.inspection = wfdiag_native_issues::guidance::inspect::Browse::new(&id);
                    }
                    self.inspection.apply(choice);
                }
            }
            DiagnosticsMsg::OpenReading(id, choice) => {
                if !self.busy()
                    && self
                        .active_case()
                        .is_some_and(|c| c.insights.measurements.facts.contains_key(&id))
                {
                    self.inspection = wfdiag_native_issues::guidance::inspect::Browse::new(&id);
                    self.inspection.apply(choice);
                    self.update(DiagnosticsMsg::Inspect(id), cx);
                }
            }
            DiagnosticsMsg::Inspect(id) => {
                if self.results.iter().any(|r| r.task_id == id) {
                    self.filter.clear();
                    if self.inspection.task != id {
                        self.inspection = wfdiag_native_issues::guidance::inspect::Browse::new(&id);
                    }
                    self.selected_task_id = Some(id);
                    self.raw_output = false;
                    self.tab = GuideTab::Details;
                    cx.effect(Effect::Transition(crate::app::state::Page::Diagnostics));
                }
            }
            DiagnosticsMsg::AllProblems(show) => self.all_problems = show,
            DiagnosticsMsg::FullScope(full) => self.full_scope = full,
            DiagnosticsMsg::ScopeCategory(category) => self.scope_category = Some(category),
            DiagnosticsMsg::SectionChecks(area, topic, seen) => {
                if self.tab != GuideTab::Area(area)
                    || self.topic != topic
                    || self.busy()
                    || cx.scan.busy
                    || seen.is_empty()
                {
                    return;
                }
                let restricted = self.scan_kind == Some(ScanKind::Checklist)
                    || self.active_case().is_some_and(|c| !c.checklist.is_empty());
                let now = wfdiag_app::domain::scan::Scope::section(
                    &self.catalog,
                    area,
                    topic,
                    cx.shell.is_admin,
                    cx.shell.settings.network_tests_enabled,
                    restricted,
                );
                if now.permitted() == seen {
                    cx.effect(Effect::BeginTargetedScan(seen));
                } else {
                    cx.status("The available checks changed. Review this section again.");
                }
            }
            DiagnosticsMsg::Topic(topic) => {
                if let GuideTab::Area(area) = self.tab
                    && wfdiag_app::domain::dashboard::Topic::options(area)
                        .iter()
                        .any(|(t, _)| *t == topic)
                {
                    self.topic = topic;
                }
            }
            DiagnosticsMsg::SourceArea(id) => {
                if let Some(s) = wfdiag_native_issues::guidance::inspect::spec(&id) {
                    self.update(DiagnosticsMsg::Section(GuideTab::Area(s.area)), cx);
                    self.topic = wfdiag_app::domain::dashboard::Topic::for_task(s.area, &id);
                }
            }
            DiagnosticsMsg::RunCheck(id) => {
                if self.tab == GuideTab::Check
                    && self.guide_item.as_ref() == Some(&id)
                    && !self.busy()
                    && !cx.scan.busy
                    && let Some(task) = self.catalog.iter().find(|task| task.id == id)
                    && self
                        .check_blocked(
                            task,
                            cx.shell.is_admin,
                            cx.shell.settings.network_tests_enabled,
                        )
                        .is_none()
                {
                    cx.effect(Effect::BeginTargetedScan(vec![id]));
                }
            }
            DiagnosticsMsg::Section(tab) => {
                self.guide_item = None;
                if tab == GuideTab::Scope {
                    self.full_scope = true;
                    self.scope_category = None;
                }
                if tab == GuideTab::Problems && self.tab != tab {
                    self.all_problems = false;
                    self.symptom_query = Default::default();
                }
                self.topic = Default::default();
                self.tab = tab;
                self.more_timeline = false;
                cx.effect(Effect::Transition(crate::app::state::Page::Diagnostics));
            }
            DiagnosticsMsg::FindSymptom(query) => {
                self.symptom_query = query;
            }
            DiagnosticsMsg::CheckSymptom(symptom) => {
                cx.effect(Effect::BeginScan(ScanKind::Guided(symptom)))
            }
            DiagnosticsMsg::ChooseDevice(session_id, device) => {
                let outcome = cx.dispatch(AppCommand::ChooseCaseDevice { session_id, device });
                if matches!(outcome, DispatchOutcome::Rejected(_)) {
                    cx.report_rejection(&outcome);
                }
            }
            DiagnosticsMsg::FollowUp(session_id, choice) => {
                if cx.shell.deterministic_visual {
                    return;
                }
                let before = cx.checklist_review_mark();
                let result = cx.dispatch(AppCommand::AnswerFollowUp { session_id, choice });
                if !result.is_accepted() {
                    cx.report_rejection(&result);
                } else if cx.checklist_review_opened_since(before.as_ref()) {
                    // A checklist session returns to its own review.
                    self.tab = GuideTab::Checklist;
                    cx.status("Review the saved checks before running them.");
                }
            }
            DiagnosticsMsg::Recheck => {
                let result = cx.dispatch(AppCommand::RecheckCase);
                if result.is_accepted() {
                    cx.status("Rechecking the source diagnostics…");
                } else {
                    cx.report_rejection(&result);
                }
            }
            DiagnosticsMsg::RestartCheck(id) => {
                let before = cx.checklist_review_mark();
                let action = id.map_or(AppCommand::DismissRestartCheck, |session_id| {
                    AppCommand::CheckAfterRestart { session_id }
                });
                let result = cx.dispatch(action);
                if !result.is_accepted() {
                    cx.report_rejection(&result);
                } else if cx.checklist_review_opened_since(before.as_ref()) {
                    // A checklist session returns to its own review instead of scanning.
                    self.tab = GuideTab::Checklist;
                    cx.status("Review the saved checks before running them.");
                }
            }
            DiagnosticsMsg::Resume(session_id) => {
                let checklist = self
                    .guidance
                    .current
                    .iter()
                    .chain(&self.guidance.recent)
                    .any(|c| c.session_id == session_id && !c.checklist.is_empty());
                let result = cx.dispatch(AppCommand::ResumeCase { session_id });
                if result.is_accepted() {
                    if checklist {
                        self.tab = GuideTab::Checklist;
                    }
                    cx.effect(Effect::Transition(crate::app::state::Page::Diagnostics));
                    cx.status(if checklist {
                        "Review the saved checks before running them."
                    } else {
                        "Refreshing this session with a new scan…"
                    });
                } else {
                    cx.report_rejection(&result);
                }
            }
            DiagnosticsMsg::WriteNote(id, text) => {
                if self.visible_session_id() == Some(&id) {
                    self.note = Some((id, text));
                }
            }
            DiagnosticsMsg::SaveNote(session_id, resolved) => {
                let note = self.case_note(&session_id).to_owned();
                let result = cx.dispatch(AppCommand::UpdateCase {
                    session_id,
                    note,
                    resolved,
                });
                if result.is_accepted() {
                    self.note = None;
                    cx.status(if self.guidance.retained {
                        "Saving session…"
                    } else {
                        "Session updated for this window."
                    });
                } else {
                    cx.report_rejection(&result);
                }
            }
            DiagnosticsMsg::RateRecheck(checkpoint, answer) => {
                let result = cx.dispatch(AppCommand::RateRecheck { checkpoint, answer });
                if result.is_accepted() {
                    cx.status(format!("Symptom feedback recorded · {}", answer.label()));
                } else {
                    cx.report_rejection(&result);
                }
            }
            DiagnosticsMsg::Incident(action) => {
                self.incidents
                    .apply(action, wfdiag_native_issues::Timestamp::now());
                self.more_timeline = false;
                if matches!(
                    action,
                    wfdiag_native_issues::guidance::IncidentAction::Around(_)
                ) {
                    self.tab = GuideTab::Timeline;
                    cx.effect(Effect::Transition(crate::app::state::Page::Diagnostics));
                }
            }
            DiagnosticsMsg::MoreTimeline => self.more_timeline = !self.more_timeline,
            DiagnosticsMsg::RequestQuickScan => cx.effect(Effect::BeginScan(ScanKind::Quick)),
            DiagnosticsMsg::RequestFullScan => cx.effect(Effect::BeginScan(ScanKind::Full)),
            DiagnosticsMsg::CancelScan => {
                let outcome = cx.dispatch(AppCommand::CancelScan);
                if let DispatchOutcome::Rejected(_) = &outcome {
                    cx.report_rejection(&outcome);
                }
            }
            DiagnosticsMsg::FilterChanged(value) => self.apply_filter(value),
            DiagnosticsMsg::RetryCheck(id) => {
                if self.effective_selected_task_id() == Some(&id) && !self.busy() {
                    cx.effect(Effect::BeginTargetedScan(vec![id]));
                }
            }
            DiagnosticsMsg::RawPage(task, page) => {
                if self.raw_output
                    && !self.busy()
                    && self.effective_selected_task_id() == Some(&task)
                {
                    self.raw_page = page;
                }
            }
            DiagnosticsMsg::SetRawOutput(raw) => {
                self.raw_page = 0;
                self.inspection.conceal();
                self.raw_output = raw;
            }
            DiagnosticsMsg::SelectResult(task_id) => {
                if self.inspection.task != task_id {
                    self.inspection =
                        wfdiag_native_issues::guidance::inspect::Browse::new(&task_id);
                }
                let name = self
                    .catalog
                    .iter()
                    .find(|task| task.id == task_id)
                    .map_or_else(|| task_id.clone(), |task| task.name.clone());
                self.selected_task_id = Some(task_id);
                self.raw_output = false;
                cx.status(format!("Selected diagnostic: {name}"));
            }
            DiagnosticsMsg::AnalyzeSelected => self.begin_analysis(false, cx),
            DiagnosticsMsg::RetrySelectedAnalysis => self.begin_analysis(true, cx),
            DiagnosticsMsg::CancelAnalysis => {
                if cx.dispatch(AppCommand::CancelAnalysis).is_accepted() {
                    cx.status("Cancelling the diagnostic interpretation…");
                }
            }
        }
    }

    /// Narrow the result list, keeping the selection only while it stays
    /// visible.
    fn apply_filter(&mut self, value: String) {
        self.filter = value;
        let selected_visible = self.selected_task_id.as_deref().is_some_and(|id| {
            self.results.iter().any(|result| {
                result.task_id == id
                    && diagnostic_matches_filter(result, &self.catalog, &self.filter)
            })
        });
        if !selected_visible {
            self.inspection = Default::default();
            self.selected_task_id = self
                .results
                .iter()
                .find(|result| diagnostic_matches_filter(result, &self.catalog, &self.filter))
                .map(|result| result.task_id.clone());
            self.raw_output = false;
        }
    }

    /// The task currently visible in the detail pane, reconciled against the
    /// latest scan results and active text filter.
    pub(crate) fn effective_selected_task_id(&self) -> Option<&str> {
        let matches = |result: &&wfdiag_ui_core::DiagnosticTaskResult| {
            diagnostic_matches_filter(result, &self.catalog, &self.filter)
        };
        if let Some(selected) = self.selected_task_id.as_deref()
            && self
                .results
                .iter()
                .filter(matches)
                .any(|result| result.task_id == selected)
        {
            return Some(selected);
        }
        self.results
            .iter()
            .find(matches)
            .map(|result| result.task_id.as_str())
    }

    pub(crate) fn begin_analysis(&mut self, force_refresh: bool, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual {
            cx.status("Visual fixture mode · diagnostic AI is disabled");
            return;
        }
        let Some(task_id) = self.effective_selected_task_id().map(str::to_string) else {
            cx.status("Run a diagnostic scan before asking for an interpretation");
            return;
        };
        if !force_refresh
            && self
                .analyses
                .get(&task_id)
                .and_then(|display| display.interpretation.as_ref())
                .is_some()
        {
            cx.status("Diagnostic interpretation is already available");
            return;
        }
        match cx.dispatch(AppCommand::AnalyzeDiagnostic {
            task_id,
            force_refresh,
        }) {
            DispatchOutcome::Accepted { .. } => {
                cx.status("Interpreting the selected diagnostic…");
            }
            outcome => cx.report_rejection(&outcome),
        }
    }

    pub(crate) fn on_app_event(&mut self, event: &AppEvent, cx: &mut ScreenCx<'_>) {
        match event {
            AppEvent::Scan(event) => self.on_scan_event(event, cx),
            AppEvent::History(wfdiag_app::HistoryEvent::Deleted { scan_id })
                if self.note.as_ref().is_some_and(|(id, _)| id == scan_id) =>
            {
                self.note = None
            }
            AppEvent::History(wfdiag_app::HistoryEvent::Cleared) => self.note = None,
            AppEvent::Analysis(event) => Self::on_analysis_event(event, cx),
            _ => {}
        }
    }

    fn on_scan_event(&mut self, event: &ScanEvent, cx: &mut ScreenCx<'_>) {
        match event {
            ScanEvent::Started { kind, .. } => {
                self.inspection.conceal();
                self.raw_page = 0;
                self.task_statuses.clear();
                cx.status(format!("{} started", scan_kind_label(*kind)));
            }
            ScanEvent::StartFailed { error } => {
                cx.status(format!("Could not start diagnostics · {error}"));
            }
            ScanEvent::Progress {
                task_id,
                status,
                task_name,
                completed,
                total,
            } => {
                let task_name = task_name.clone().unwrap_or_else(|| {
                    self.catalog
                        .iter()
                        .find(|task| &task.id == task_id)
                        .map_or_else(|| task_id.clone(), |task| task.name.clone())
                });
                self.task_statuses.insert(task_id.clone(), *status);
                cx.status(scan_progress_text(
                    self.scan_label(),
                    self.cancelling(),
                    *completed,
                    *total,
                    &task_name,
                ));
            }
            ScanEvent::TaskResult {
                completed, errors, ..
            } => {
                cx.status(scan_result_text(
                    self.scan_label(),
                    self.busy(),
                    *completed,
                    self.total,
                    *errors,
                ));
            }
            ScanEvent::Committed {
                completed,
                errors,
                auto_save,
                ..
            } => {
                if !matches!(self.tab, GuideTab::Applications | GuideTab::Area(_))
                    || self.scan_kind != Some(ScanKind::Targeted)
                {
                    self.symptom_query = Default::default();
                    self.guide_item = None;
                    self.tab = GuideTab::Start;
                }
                self.note = None;
                cx.status(if *auto_save {
                    format!("Finalizing {}…", self.scan_label().to_ascii_lowercase())
                } else {
                    scan_complete_text(self.scan_label(), *completed, *errors, false)
                });
            }
            ScanEvent::TargetedCommitted { task_ids, .. } => {
                let errors = self
                    .results
                    .iter()
                    .filter(|row| task_ids.contains(&row.task_id) && !row.success)
                    .count();
                cx.status(scan_complete_text(
                    "Diagnostic rerun",
                    task_ids.len(),
                    errors,
                    false,
                ));
            }
            ScanEvent::TargetedFailed { error } => {
                cx.status(format!(
                    "Targeted Scan failed · {error} · previous results restored"
                ));
            }
            ScanEvent::Cancelled => {
                cx.status(format!(
                    "{} stopped · previous results restored",
                    self.scan_label()
                ));
            }
            ScanEvent::CancelAcknowledged => {
                cx.status(format!(
                    "Stopping {} after in-flight checks finish…",
                    self.scan_kind.map_or("scan", scan_kind_label)
                ));
            }
            ScanEvent::CancelFailed { error } => {
                cx.status(format!("Could not stop the scan · {error}"));
            }
            ScanEvent::Failed { error, stopped } => {
                let label = self.scan_label();
                cx.status(if *stopped {
                    format!("{label} stopped · previous results restored")
                } else {
                    format!("{label} failed · {error} · previous results restored")
                });
            }
            ScanEvent::Incomplete {
                completed,
                expected,
            } => {
                cx.status(format!(
                    "{} returned an invalid result set ({completed} results for {expected} expected checks) · previous results restored",
                    self.scan_label()
                ));
            }
            // The shell owns finalization: the completion toast, the history
            // reload, and the final status line all outlive this screen.
            ScanEvent::Finalized { .. } => {}
        }
    }

    fn on_analysis_event(event: &AnalysisEvent, cx: &mut ScreenCx<'_>) {
        match event {
            AnalysisEvent::Started { cached, .. } => {
                cx.status(if *cached {
                    "Loading the cached diagnostic interpretation…"
                } else {
                    "The AI provider is interpreting the diagnostic…"
                });
            }
            AnalysisEvent::Completed {
                cached,
                provider_use,
                ..
            } => {
                let provider = provider_use.provider_id.clone();
                cx.status(if *cached {
                    format!("Diagnostic interpretation ready · {provider} · cached")
                } else {
                    format!("Diagnostic interpretation ready · {provider}")
                });
            }
            AnalysisEvent::Failed { message, .. } => {
                cx.status(format!("Diagnostic interpretation failed · {message}"));
            }
            AnalysisEvent::Cancelled { .. } => {
                cx.status("Diagnostic interpretation cancelled");
            }
            _ => {}
        }
    }
}
