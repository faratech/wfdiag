//! Join case state only to committed, current evidence. History and issues
//! are independent workers and can finish in either order.
use super::{
    AppService, DispatchOutcome, Internal, RejectReason, RequestId, ScanKind, WorkerKind, flatten,
};
use crate::{SnapshotChanges, domain::cases::SessionRecovery};
use std::sync::{Arc, Weak};
use wfdiag_native_history::{CaseRecovery, KnownGood, ScanSummary, Timestamp};
use wfdiag_native_issues::guidance::{
    Attempt, Case, Coverage, Insights, Outcome, RecordingNote, issue_states,
};
use wfdiag_native_remediation::{
    RemediationTier, remediation::FixCompletionStatus, runtime::ActionExecution,
};

struct RecoveryTarget {
    identity: (String, Timestamp),
    // Only the exact report visible at the time of Clear can reattach.
    recording: Option<Weak<RecordingNote>>,
}

#[derive(Default)]
pub(super) struct CaseState {
    restore: Option<RequestId>,
    /// Local snapshot captured at the execution decision. An approval is
    /// not transferable to another case, even if that case has the same issue.
    pub(super) action_source: Option<(String, Arc<Case>)>,
    /// A failed clear may have left the open scan on disk. Only its exact
    /// stored session can re-enable writes to that record.
    recover: Option<RecoveryTarget>,
    /// Saves since the last listing, including ones made off the History page.
    pub(super) unlisted_saves: usize,
    pub(super) reference: Option<RequestId>,
    pub(super) write: Option<RequestId>,
    /// The case as last sent to History, while that write has not failed.
    /// Many edits leave the case as it was; rewriting the whole encrypted
    /// record for them would only repeat the last write.
    persisted: Option<Case>,
    awaiting_save: Option<String>,
    /// The parent awaiting the committed scan's first issue projection.
    continuing: Option<Arc<Case>>,
    /// A replacement cannot displace the committed parent until it commits.
    pub(super) next_continuation: Option<Arc<Case>>,
    /// The exact review that may continue a saved checklist.
    pub(super) checklist_continuation: Option<(crate::domain::checklist::ReviewMark, Arc<Case>)>,
    pub(super) rechecked: Vec<String>,
    pub(super) skipped: Vec<String>,
    declined: Option<String>,
}

impl AppService {
    /// One observation per process. A boot ends the process, so normal
    /// rechecks never need another WMI round trip on the UI thread.
    pub(super) fn observe_boot(&self) {
        let env = Arc::clone(&self.ports.environment);
        let sender = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        self.spawn(async move {
            let boot = tokio::task::spawn_blocking(move || wfdiag_native_issues::guidance::Boot {
                reported: env.boot_time(),
                started: env.boot_started(),
            })
            .await
            .unwrap_or_default();
            let _ = sender.send(Internal::BootObserved(boot));
            queue.wake();
        });
    }

    /// Rechecking the current session may carry its notes, feedback, actions
    /// and recording forward. A memory-only session must stay in place even
    /// when the user has since enabled automatic saving for future scans.
    fn memory_only_session(&self, id: &str) -> bool {
        let scan = self.scan.snapshot();
        scan.session_id.as_deref() == Some(id) && (scan.private || !self.snapshot.guidance.retained)
    }

    /// A continuation is a read-only check. Record that decision in the
    /// scan itself because the user can forget the parent while it runs.
    /// Offer a checklist case's saved checks for review, and continue that
    /// case if the user runs exactly this review.
    fn review_checklist_continuation(&mut self, old: Arc<Case>) -> DispatchOutcome {
        let outcome = self.review_saved_checklist(&old.checklist);
        if outcome.is_accepted()
            && let Some(mark) = self.snapshot.checklist.review_mark()
        {
            self.cases.checklist_continuation = Some((mark, old));
        }
        outcome
    }

    pub(super) fn continue_case(&mut self, previous: Arc<Case>) {
        self.scan.disarm_fixes();
        self.cases.next_continuation = Some(previous);
    }

    pub(super) fn check_after_restart(&mut self, id: &str) -> DispatchOutcome {
        let view = &self.snapshot.guidance;
        let Some(old) = view
            .restart_offer
            .clone()
            .filter(|case| case.session_id == id)
        else {
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "This follow-up is no longer available.".into(),
            });
        };
        let tasks = old.restart_tasks(view.boot);
        if self.memory_only_session(id) {
            return self.start_scan(ScanKind::Targeted, Some(tasks));
        }
        // A reviewed checklist is rescanned only through its own review:
        // never as a Quick scan under the general probe settings.
        if !old.checklist.is_empty() {
            return self.review_checklist_continuation(old);
        }
        let kind = old.symptom.map_or(ScanKind::Quick, ScanKind::Guided);
        let result = self.start_scan(kind, Some(tasks));
        if result.is_accepted() {
            self.continue_case(old);
        }
        result
    }

    pub(super) fn set_known_good(&mut self, session_id: Option<String>) -> DispatchOutcome {
        let view = &self.snapshot.guidance;
        if let Some(id) = &session_id {
            let visible = view
                .current
                .as_ref()
                .is_some_and(|c| view.retained && &c.session_id == id)
                || view.recent.iter().any(|c| &c.session_id == id)
                || self.snapshot.history.summaries.iter().any(|c| &c.id == id);
            if !visible || !self.snapshot.settings.retain_history {
                return DispatchOutcome::Rejected(RejectReason::Invalid {
                    detail: "Choose a retained scan from Sessions or History.".into(),
                });
            }
        }
        self.known_good(session_id.map_or(KnownGood::Clear, KnownGood::Choose))
    }

    fn known_good(&mut self, action: KnownGood) -> DispatchOutcome {
        let history = match self.history() {
            Ok(history) => history,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let reading = matches!(action, KnownGood::Read);
        let reply = match history.request_known_good(action) {
            Ok(reply) => reply,
            Err(e) => {
                return DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                    worker: WorkerKind::History,
                    detail: e.to_string(),
                });
            }
        };
        self.cases.reference = Some(request);
        self.snapshot.guidance.reference_pending = true;
        self.snapshot.guidance.project();
        self.queue.mark_changes(SnapshotChanges::HISTORY);
        self.replies
            .register(WorkerKind::History, request, reply, move |result| {
                Internal::KnownGood {
                    request,
                    reading,
                    result: flatten(result).map(|v| v.map(Arc::new)),
                }
            });
        DispatchOutcome::accepted_request(request)
    }

    pub(super) fn resolved_known_good(
        &mut self,
        request: RequestId,
        reading: bool,
        result: Result<Option<Arc<Case>>, String>,
    ) {
        if self.cases.reference != Some(request) {
            return;
        }
        self.cases.reference = None;
        let view = &mut self.snapshot.guidance;
        view.reference_pending = false;
        match result {
            Ok(reference) => {
                view.reference_error = (reading
                    && (view.known_good.is_some() || view.reference_error.is_some())
                    && reference.is_none())
                .then(|| {
                    "Your known-good scan has expired. Choose another scan or clear the reference."
                        .into()
                });
                view.known_good = reference;
            }
            Err(error) => {
                if reading {
                    view.known_good = None;
                }
                view.reference_error = Some(format!("Could not use this reference · {error}"));
            }
        }
        view.project();
        self.queue.mark_changes(SnapshotChanges::HISTORY);
    }

    pub(super) fn reconcile_retained_cases(&mut self, scans: &[ScanSummary]) {
        let view = &mut self.snapshot.guidance;
        let kept = |case: &Arc<Case>| scans.iter().any(|s| s.id == case.session_id);
        view.recent.retain(kept);
        if view.resumed.as_ref().is_some_and(|c| !kept(c)) {
            view.resumed = None;
        }
        if view.known_good.as_ref().is_some_and(|c| !kept(c)) {
            view.known_good = None;
            view.reference_error=Some("Your known-good scan is no longer retained. Choose another scan or clear the reference.".into());
        }
        // A session that left History cannot hand its notes to a new one.
        if self
            .cases
            .checklist_continuation
            .as_ref()
            .is_some_and(|(_, case)| !kept(case))
        {
            self.cases.checklist_continuation = None;
        }
        view.project();
        self.queue.mark_changes(SnapshotChanges::HISTORY);
    }

    pub(super) fn recheck_retention(&mut self) {
        let view = &mut self.snapshot.guidance;
        let remaining =
            wfdiag_native_history::effective_history_limit(self.snapshot.settings.history_limit)
                .saturating_sub(usize::from(view.retained));
        view.recent.truncate(remaining);
        if remaining < 12
            && view
                .resumed
                .as_ref()
                .is_some_and(|c| !view.recent.contains(c))
        {
            view.resumed = None;
        }
        view.project();
        self.queue.mark_changes(SnapshotChanges::HISTORY);
        let _ = self.known_good(KnownGood::Read);
    }

    pub(super) fn restore_cases(&mut self) {
        if !self.snapshot.settings.retain_history {
            return;
        }
        let _ = self.known_good(KnownGood::Read);
        let Some(history) = self.workers.history.as_ref() else {
            return;
        };
        let Some(request) = self.requests.issue() else {
            return;
        };
        match history.request_cases() {
            Ok(reply) => {
                self.cases.restore = Some(request);
                self.replies
                    .register(WorkerKind::History, request, reply, move |result| {
                        Internal::RecentCases {
                            request,
                            result: flatten(result),
                        }
                    });
            }
            Err(error) => self.snapshot.guidance.error = Some(error.to_string()),
        }
    }

    pub(super) fn restored_cases(&mut self, request: RequestId, result: Result<Vec<Case>, String>) {
        if self.cases.restore != Some(request) {
            return;
        }
        self.cases.restore = None;
        let view = &mut self.snapshot.guidance;
        match result {
            Ok(records) => {
                for record in records {
                    if view
                        .current
                        .as_ref()
                        .is_none_or(|c| c.session_id != record.session_id)
                        && !view
                            .recent
                            .iter()
                            .any(|c| c.session_id == record.session_id)
                    {
                        view.recent.push(Arc::new(record));
                    }
                }
                let remaining = wfdiag_native_history::effective_history_limit(
                    self.snapshot.settings.history_limit,
                )
                .saturating_sub(usize::from(view.retained));
                view.recent.truncate(remaining.min(12));
                view.project();
            }
            Err(error) => view.error = Some(error),
        }
        self.queue.mark_changes(SnapshotChanges::HISTORY);
    }

    pub(super) fn forget_one_case(&mut self, id: &str) {
        if self.recovery_target().is_some_and(|(key, _)| key == id) {
            self.end_case_recovery();
        }
        self.cases.restore = None;
        if self.cases.awaiting_save.as_deref() == Some(id) {
            self.cases.awaiting_save = None;
        }
        if self.cases.declined.as_deref() == Some(id) {
            self.cases.declined = None;
        }
        if self
            .cases
            .continuing
            .as_ref()
            .is_some_and(|case| case.session_id == id)
        {
            self.cases.continuing = None;
        }
        if self
            .cases
            .next_continuation
            .as_ref()
            .is_some_and(|case| case.session_id == id)
        {
            self.cases.next_continuation = None;
        }
        // An open review of the deleted session's checks may still run, but
        // as a new session: nothing of the deleted one is carried into it.
        if self
            .cases
            .checklist_continuation
            .as_ref()
            .is_some_and(|(_, case)| case.session_id == id)
        {
            self.cases.checklist_continuation = None;
        }
        if self
            .snapshot
            .guidance
            .current
            .as_ref()
            .is_some_and(|case| case.session_id == id)
        {
            self.clear_recording_link();
            self.cases.write = None;
            self.cases.persisted = None;
            let view = &mut self.snapshot.guidance;
            view.saving = false;
            view.retained = false;
            view.error = None;
            view.resumed = None;
            if let Some(case) = view.current.as_mut() {
                let current = Arc::make_mut(case);
                current.forget_session_details();
                view.recommendation = current.recommendation(&self.snapshot.issues);
                self.snapshot.scan_overview = None;
            }
        }
        let view = &mut self.snapshot.guidance;
        view.application = None;
        view.recent.retain(|c| c.session_id != id);
        view.dismissed_restarts.remove(id);
        if view.resumed.as_ref().is_some_and(|c| c.session_id == id) {
            view.resumed = None;
        }
        let pending = self.cases.reference.take().is_some();
        view.reference_pending = false;
        if view.known_good.as_ref().is_some_and(|c| c.session_id == id) {
            view.known_good = None;
            view.reference_error = Some(
                "Your known-good scan was deleted. Choose another scan or clear the reference."
                    .into(),
            );
        }
        view.project();
        if pending {
            let _ = self.known_good(KnownGood::Read);
        }
        self.queue.mark_changes(SnapshotChanges::HISTORY);
    }

    /// Forget saved sessions after Clear History ran. The one History worker
    /// answers in request order, so a save still pending here was queued
    /// behind the clear and its record is written after it.
    pub(super) fn forget_cleared_cases(&mut self) {
        let pending_save = self.cases.awaiting_save.take();
        self.forget_cases();
        self.cases.awaiting_save = pending_save;
    }

    pub(super) fn forget_cases(&mut self) {
        // A current scan may still be waiting for its issue projection. Its
        // collector scope belongs to the active scan, not saved history.
        self.cases = CaseState {
            rechecked: std::mem::take(&mut self.cases.rechecked),
            skipped: std::mem::take(&mut self.cases.skipped),
            ..CaseState::default()
        };
        self.clear_recording_link();
        let view = &mut self.snapshot.guidance;
        let current = view.current.take();
        *view = crate::domain::cases::CaseSnapshot {
            boot: view.boot,
            ..Default::default()
        };
        // The current scan remains open, just as it does in Diagnostics.
        if let Some(mut case) = current {
            let c = Arc::make_mut(&mut case);
            c.forget_session_details();
            // Recompute from the open findings after removing attempt and
            // device context. The normal drain rebuilds conclusions as well.
            view.recommendation = c.recommendation(&self.snapshot.issues);
            self.snapshot.scan_overview = None;
            view.current = Some(case);
        }
        view.project();
        self.queue.mark_changes(SnapshotChanges::HISTORY);
    }

    pub(super) fn start_case_recovery(&mut self) {
        let view = &self.snapshot.guidance;
        let recording = &self.snapshot.monitor.performance;
        // If Clear is retried before a successful listing, the temporary
        // detached view cannot tell us whether the file actually survived.
        let target = self.cases.recover.take().or_else(|| {
            view.current
                .as_ref()
                .filter(|_| view.retained)
                .map(|case| RecoveryTarget {
                    identity: (case.session_id.clone(), case.at),
                    recording: recording
                        .report
                        .as_ref()
                        .filter(|_| recording.attached)
                        .map(Arc::downgrade),
                })
        });
        self.forget_cleared_cases();
        self.cases.recover = target;
        self.set_case_recovery(SessionRecovery::NeedsRetry);
    }

    pub(super) fn recovery_target(&self) -> Option<&(String, Timestamp)> {
        self.cases.recover.as_ref().map(|r| &r.identity)
    }

    pub(super) fn set_case_recovery(&mut self, state: SessionRecovery) {
        if self.cases.recover.is_some() {
            self.snapshot.guidance.recovery = state;
            self.queue.mark_changes(SnapshotChanges::HISTORY);
        }
    }

    fn end_case_recovery(&mut self) {
        self.cases.recover = None;
        self.snapshot.guidance.recovery = SessionRecovery::Idle;
        self.queue.mark_changes(SnapshotChanges::HISTORY);
    }

    pub(super) fn case_edit_blocker(&self) -> Option<RejectReason> {
        if self
            .history_latest
            .contains_key(&super::HistoryRequest::Clear)
        {
            return Some(RejectReason::Busy {
                detail: "Wait for History to finish clearing before editing this session.".into(),
            });
        }
        let state = self.snapshot.guidance.recovery;
        let detail = state.message()?.to_owned();
        Some(if state == SessionRecovery::NeedsRetry {
            RejectReason::NotReady { detail }
        } else {
            RejectReason::Busy { detail }
        })
    }

    pub(super) fn recording_may_be_attached(&self) -> bool {
        let view = &self.snapshot.monitor.performance;
        view.attached
            || self
                .cases
                .recover
                .as_ref()
                .and_then(|target| target.recording.as_ref()?.upgrade())
                .zip(view.report.as_ref())
                .is_some_and(|(old, current)| Arc::ptr_eq(&old, current))
    }

    pub(super) fn adopt_clear_survivor(&mut self, recovery: CaseRecovery) {
        let Some((id, at)) = self.recovery_target() else {
            return;
        };
        let case = match recovery {
            CaseRecovery::Unavailable => {
                self.set_case_recovery(SessionRecovery::NeedsRetry);
                return;
            }
            CaseRecovery::Recovered(case) if case.session_id == *id && case.at == *at => case,
            CaseRecovery::Recovered(_) | CaseRecovery::NoMatch => {
                self.end_case_recovery();
                return;
            }
        };
        let reattach = self.recording_may_be_attached();
        self.end_case_recovery();
        let view = &mut self.snapshot.guidance;
        if view.retained
            || !self.snapshot.settings.retain_history
            || self.scan.committed_private()
            || !view
                .current
                .as_ref()
                .is_some_and(|c| c.session_id == case.session_id && c.at == case.at)
        {
            return;
        }
        view.recommendation = case.recommendation(&self.snapshot.issues);
        let recording = &mut self.snapshot.monitor.performance;
        if reattach
            && case.recording.is_some()
            && case.recording.as_ref() == recording.report.as_deref()
        {
            recording.attached = true;
            self.queue.mark_changes(SnapshotChanges::MONITOR);
        }
        self.cases.persisted = Some(case.as_ref().clone());
        view.current = Some(case);
        view.retained = true;
        self.snapshot.scan_overview = None;
        self.queue.mark_changes(SnapshotChanges::HISTORY);
    }

    pub(super) fn begin_case(&mut self, id: &str, save: bool) {
        self.end_case_recovery();
        self.cases.continuing = self.cases.next_continuation.take();
        self.cases.declined = None;
        self.clear_recording_link();
        let view = &mut self.snapshot.guidance;
        if let Some(previous) = view.current.take()
            && view.retained
        {
            view.recent.insert(0, previous);
        }
        let will_save = save && self.snapshot.settings.retain_history;
        let remaining =
            wfdiag_native_history::effective_history_limit(self.snapshot.settings.history_limit)
                .saturating_sub(usize::from(will_save));
        view.resumed = self
            .cases
            .continuing
            .as_ref()
            .filter(|old| {
                self.snapshot.settings.retain_history
                    && view
                        .recent
                        .iter()
                        .take(remaining)
                        .any(|case| case.session_id == old.session_id)
            })
            .cloned();
        view.recent.truncate(remaining.min(12));
        view.recommendation = None;
        view.retained = false;
        view.saving = false;
        view.error = None;
        self.cases.write = None;
        self.cases.persisted = None;
        self.cases.awaiting_save = will_save.then(|| id.to_owned());
        self.cases
            .rechecked
            .clone_from(&self.scan.snapshot().task_ids);
        view.project();
        self.queue.mark_changes(SnapshotChanges::HISTORY);
    }

    pub(super) fn case_not_saved(&mut self, id: &str) {
        if self.cases.awaiting_save.as_deref() == Some(id) {
            self.cases.awaiting_save = None;
            self.snapshot.guidance.retained = false;
            self.queue.mark_changes(SnapshotChanges::HISTORY);
        }
    }

    pub(super) fn scan_saved_for_case(&mut self, id: &str) {
        self.cases.unlisted_saves = self.cases.unlisted_saves.saturating_add(1);
        if self.cases.awaiting_save.as_deref() != Some(id) {
            return;
        }
        self.cases.awaiting_save = None;
        self.snapshot.guidance.retained = true;
        if self.reference_may_have_expired() {
            let _ = self.known_good(KnownGood::Read);
        }
        self.persist_case();
    }

    /// Whether the scan just saved can have pushed the known-good scan out of
    /// the scans History keeps. Reading the reference loads and decrypts its
    /// whole record, so it is read again only when that is possible: the
    /// listing places it among the last scans kept, or the listing does not
    /// show it at all.
    fn reference_may_have_expired(&self) -> bool {
        let guidance = &self.snapshot.guidance;
        if guidance.reference_pending {
            return true;
        }
        let Some(reference) = guidance.known_good.as_ref() else {
            return false;
        };
        let kept =
            wfdiag_native_history::effective_history_limit(self.snapshot.settings.history_limit);
        self.snapshot
            .history
            .summaries
            .iter()
            .position(|row| row.id == reference.session_id)
            // The screen may still show a list from many saves ago.
            .is_none_or(|place| place.saturating_add(self.cases.unlisted_saves) >= kept)
    }

    pub(super) fn project_case(&mut self, id: &str, mut insights: Insights) {
        let is_admin = self.snapshot.is_admin();
        insights.measurements.scope = self.snapshot.system_info.as_ref().and_then(|host| {
            wfdiag_native_issues::guidance::inspect::Scope::new(&host.computer_name, is_admin)
        });
        let view = &mut self.snapshot.guidance;
        let scan = self.scan.committed_snapshot();
        if scan.session_id.as_deref() != Some(id) {
            return;
        }
        let case = if let Some(case) = view.current.as_mut().filter(|c| c.session_id == id) {
            let current = Arc::make_mut(case);
            if self.cases.rechecked.is_empty() {
                current.rules = issue_states(&self.snapshot.issues);
                // Refreshing issue projections does not collect new data.
                insights.storage = current.insights.storage.take();
                let temp_entries = insights.measurements.temp_entries;
                insights.measurements = std::mem::take(&mut current.insights.measurements);
                insights.measurements.temp_entries = temp_entries;
                current.insights = insights;
            } else {
                let mut coverage = Coverage {
                    skipped: std::mem::take(&mut self.cases.skipped),
                    ..Coverage::default()
                };
                for id in &self.cases.rechecked {
                    use wfdiag_native_issues::CollectionStatus;
                    let status = scan
                        .results
                        .iter()
                        .find(|row| row.task_id == *id)
                        .map_or(CollectionStatus::Failed, |row| row.status_for(id));
                    match status {
                        CollectionStatus::Succeeded => coverage.collected.push(id.clone()),
                        CollectionStatus::Failed => coverage.failed.push(id.clone()),
                        CollectionStatus::TimedOut => coverage.timed_out.push(id.clone()),
                        CollectionStatus::Inconclusive => coverage.incomplete.push(id.clone()),
                    }
                }
                current.recheck(
                    self.ports.environment.now(),
                    &self.snapshot.issues,
                    insights,
                    coverage,
                );
            }
            current
        } else {
            let symptom = match scan.scan_kind {
                Some(ScanKind::Guided(s)) => Some(s),
                _ => None,
            };
            let mut current = Case::new(
                id.to_owned(),
                scan.captured_at
                    .unwrap_or_else(|| self.ports.environment.now()),
                symptom,
                &self.snapshot.issues,
                insights,
            );
            if scan.scan_kind == Some(ScanKind::Checklist) {
                current.checklist.clone_from(&scan.task_ids);
            }
            current.full = scan.scan_kind == Some(ScanKind::Full);
            if let Some(old) = self.cases.continuing.take() {
                current.resumed_from = Some(old.session_id.clone());
                current.attempts.clone_from(&old.attempts);
                current.receipts.clone_from(&old.receipts);
                current.inherited_attempts = current.attempts.len();
                current.feedback.clone_from(&old.feedback);
                current.note.clone_from(&old.note);
                current.device.clone_from(&old.device);
                current.recording.clone_from(&old.recording);
                // A resumed case can inherit the report still on screen.
                // Discard must remove only that exact copy from this case.
                let monitor = &mut self.snapshot.monitor.performance;
                if !monitor.checking_events
                    && monitor.samples > 0
                    && current
                        .recording
                        .as_ref()
                        .is_some_and(|note| Some(note) == monitor.report.as_deref())
                {
                    monitor.attached = true;
                    self.queue.mark_changes(SnapshotChanges::MONITOR);
                }
            }
            Arc::make_mut(view.current.insert(Arc::new(current)))
        };
        case.deferred_source =
            crate::domain::follow_up::deferred_source(case, &self.snapshot.catalog, is_admin);
        // Only actual re-collection can resolve a prior attempt. The broker's
        // own verdict is applied separately, including the sampled temp count.
        if self.verification.is_none() {
            case.reconcile_on_boot(&self.cases.rechecked, view.boot);
        }
        self.cases.rechecked.clear();
        view.project();
        self.persist_case();
    }

    pub(super) fn persist_case(&mut self) {
        self.snapshot.guidance.recommendation = self
            .snapshot
            .guidance
            .current
            .as_ref()
            .and_then(|c| c.recommendation(&self.snapshot.issues));
        self.queue.mark_changes(SnapshotChanges::HISTORY);
        let view = &mut self.snapshot.guidance;
        if !view.retained
            || !self.snapshot.settings.retain_history
            || self.scan.committed_private()
            || self
                .snapshot
                .history
                .deleting
                .as_ref()
                .is_some_and(|id| view.current.as_ref().is_some_and(|c| &c.session_id == id))
        {
            return;
        }
        let Some(case) = view.current.as_ref() else {
            return;
        };
        if self.cases.persisted.as_ref() == Some(case.as_ref()) {
            return;
        }
        let Some(history) = self.workers.history.as_ref() else {
            return;
        };
        let Some(request) = self.requests.issue() else {
            return;
        };
        match history.request_update_case(case.as_ref().clone()) {
            Ok(reply) => {
                view.saving = true;
                self.cases.persisted = Some(case.as_ref().clone());
                self.cases.write = Some(request);
                self.replies
                    .register(WorkerKind::History, request, reply, move |result| {
                        Internal::CaseSaved {
                            request,
                            result: flatten(result),
                        }
                    });
            }
            Err(error) => view.error = Some(error.to_string()),
        }
    }

    pub(super) fn case_saved(&mut self, request: RequestId, result: Result<(), String>) {
        if self.cases.write != Some(request) {
            return;
        }
        self.cases.write = None;
        if result.is_err() {
            // Not known to be on disk: the next edit writes it again.
            self.cases.persisted = None;
        }
        self.snapshot.guidance.saving = false;
        self.snapshot.guidance.error = result.err();
        self.queue.mark_changes(SnapshotChanges::HISTORY);
    }

    pub(super) fn resume_case(&mut self, id: &str) -> DispatchOutcome {
        let view = &self.snapshot.guidance;
        let Some(old) = view
            .recent
            .iter()
            .chain(view.current.iter())
            .find(|c| c.session_id == id)
            .cloned()
        else {
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "This troubleshooting session is no longer available.".into(),
            });
        };
        if !old.checklist.is_empty() {
            // A session that is only in memory is left behind by a new scan,
            // so there is no saved record to continue.
            return if self.memory_only_session(id) {
                self.review_saved_checklist(&old.checklist)
            } else {
                self.review_checklist_continuation(old)
            };
        }
        if self.memory_only_session(id) {
            return self.recheck_case();
        }
        let scope = if old.full {
            ScanKind::Full
        } else {
            old.symptom.map_or(ScanKind::Quick, ScanKind::Guided)
        };
        let result = self.start_scan(scope, None);
        if result.is_accepted() {
            self.continue_case(old);
        }
        result
    }

    pub(super) fn choose_case_device(
        &mut self,
        id: &str,
        device: Option<wfdiag_native_issues::guidance::DeviceKey>,
    ) -> DispatchOutcome {
        if let Err(reason) = self.require_current_findings() {
            return DispatchOutcome::Rejected(reason);
        }
        let Some(case) = self
            .snapshot
            .guidance
            .current
            .as_mut()
            .filter(|case| case.session_id == id)
        else {
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "Choose the device in the current session.".into(),
            });
        };
        if device.as_ref().is_some_and(|d| !case.devices().contains(d)) {
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "This device is no longer listed. Recheck the devices.".into(),
            });
        }
        if case.device == device {
            return DispatchOutcome::Ignored {
                detail: "The same device is selected",
            };
        }
        Arc::make_mut(case).device = device;
        self.snapshot.scan_overview = None;
        self.sync_overview();
        self.persist_case();
        DispatchOutcome::accepted()
    }

    pub(super) fn update_case(&mut self, id: &str, note: &str, resolved: bool) -> DispatchOutcome {
        if note.chars().count() > 800 {
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "Use 800 characters or fewer for the local note.".into(),
            });
        }
        if let Err(reason) = self.require_current_findings() {
            return DispatchOutcome::Rejected(reason);
        }
        let Some(current) = self
            .snapshot
            .guidance
            .current
            .as_mut()
            .filter(|c| c.session_id == id)
        else {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Select the current troubleshooting session.".into(),
            });
        };
        let case = Arc::make_mut(current);
        case.note = note
            .trim()
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .collect();
        case.symptom_resolved = resolved;
        self.snapshot.guidance.project();
        self.persist_case();
        DispatchOutcome::accepted()
    }

    pub(super) fn rate_recheck(
        &mut self,
        target: &wfdiag_native_issues::guidance::Checkpoint,
        answer: wfdiag_native_issues::guidance::SymptomAnswer,
    ) -> DispatchOutcome {
        if let Err(reason) = self.require_current_findings() {
            return DispatchOutcome::Rejected(reason);
        }
        let now = self.ports.environment.now();
        if !self
            .snapshot
            .guidance
            .current
            .as_mut()
            .is_some_and(|case| Arc::make_mut(case).rate_recheck(target, answer, now))
        {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "That recheck is no longer current. Review the latest results.".into(),
            });
        }
        self.snapshot.guidance.project();
        self.persist_case();
        DispatchOutcome::accepted()
    }

    pub(super) fn recheck_case(&mut self) -> DispatchOutcome {
        if let Err(reason) = self.require_current_findings() {
            return DispatchOutcome::Rejected(reason);
        }
        let mut tasks = self
            .snapshot
            .guidance
            .current
            .as_ref()
            .map_or_else(Vec::new, |case| case.pending_tasks());
        if tasks.is_empty() {
            tasks.clone_from(&self.scan.snapshot().task_ids);
        }
        self.start_scan(ScanKind::Targeted, Some(tasks))
    }

    pub(super) fn record_attempts(&mut self, execution: &ActionExecution) {
        use wfdiag_native_issues::guidance::receipts::Execution;
        let source = self.cases.action_source.take();
        let view = &mut self.snapshot.guidance;
        let Some(case) = view.current.as_mut() else {
            return;
        };
        if self.scan.snapshot().session_id.as_deref() != Some(&case.session_id) {
            return;
        }
        let now = self.ports.environment.now();
        let Some((_, before)) = source.as_ref().filter(|(id, c)| {
            id == &execution.proposal_id && c.session_id == case.session_id && c.at == case.at
        }) else {
            return;
        };
        for item in &execution.items {
            let command = match &item.result {
                Ok(r) => match r.completion_status {
                    FixCompletionStatus::Partial => Execution::Partial,
                    FixCompletionStatus::Cancelled => Execution::Cancelled,
                    FixCompletionStatus::Failed => Execution::Failed,
                    FixCompletionStatus::Succeeded
                        if item.remediation.tier == RemediationTier::OpenTool =>
                    {
                        Execution::Opened
                    }
                    FixCompletionStatus::Succeeded if !r.success => Execution::Failed,
                    FixCompletionStatus::Succeeded => Execution::Completed,
                },
                Err(_) => Execution::Failed,
            };
            let outcome = match &item.result {
                Ok(r) if r.completion_status == FixCompletionStatus::Cancelled => {
                    Outcome::Cancelled
                }
                Ok(r) if r.requires_restart => Outcome::RestartNeeded,
                Ok(r) if r.success && item.remediation.tier == RemediationTier::OpenTool => {
                    Outcome::ToolOpened
                }
                Ok(r) if r.success && item.issue_id.is_some() => Outcome::AwaitingRecheck,
                Ok(r) if r.success => Outcome::Unverified,
                // Part of the work was done, so the recheck decides. A cleanup
                // that skips files in use always ends this way.
                Ok(r) if r.completion_status == FixCompletionStatus::Partial => {
                    if item.issue_id.is_some() {
                        Outcome::AwaitingRecheck
                    } else {
                        Outcome::Unverified
                    }
                }
                _ => Outcome::Failed,
            };
            let active = Arc::make_mut(case);
            active.record_execution(
                Attempt {
                    at: now,
                    boot: view
                        .boot
                        .reported
                        .filter(|_| outcome == Outcome::RestartNeeded),
                    boot_started: view
                        .boot
                        .started
                        .filter(|_| outcome == Outcome::RestartNeeded),
                    action_id: item.remediation.id.clone(),
                    issue_id: item.issue_id.clone(),
                    outcome,
                },
                &execution.run_id,
                command,
                before,
            );
            if let (Some(receipt), Ok(result)) = (active.receipts.last_mut(), &item.result) {
                use wfdiag_native_issues::guidance::outcomes::StepState;
                use wfdiag_native_remediation::remediation::RemediationStepStatus;
                receipt.steps = result
                    .steps
                    .iter()
                    .take(32)
                    .map(|step| match step.status {
                        RemediationStepStatus::Succeeded => StepState::Done,
                        RemediationStepStatus::AlreadySatisfied => StepState::Already,
                        RemediationStepStatus::Failed => StepState::Failed,
                        RemediationStepStatus::Cancelled => StepState::Cancelled,
                    })
                    .collect();
            }
        }
        view.project();
        self.persist_case();
    }

    pub(super) fn case_verdict(
        &mut self,
        run_id: &str,
        cleared: &[String],
        detected: &[String],
        unknown: &[String],
    ) {
        let view = &mut self.snapshot.guidance;
        let Some(current) = view.current.as_mut() else {
            return;
        };
        let current = Arc::make_mut(current);
        let now = self.ports.environment.now();
        for r in current.receipts.iter_mut().filter(|r| r.run_id == run_id) {
            if let Some((_, after)) = &mut r.counts
                && (cleared.iter().chain(detected).any(|id| id == "temp_files"))
            {
                *after = current.insights.measurements.temp_entries;
                r.checked_at = Some(now);
            }
        }
        for (index, step) in current.attempts.iter_mut().enumerate() {
            if !current
                .receipts
                .iter()
                .any(|r| r.index == index && r.run_id == run_id)
            {
                continue;
            }
            if step.outcome != Outcome::AwaitingRecheck {
                continue;
            }
            let Some(id) = step.issue_id.as_ref() else {
                continue;
            };
            if cleared.contains(id) {
                step.outcome = Outcome::Cleared;
            } else if detected.contains(id) {
                step.outcome = Outcome::StillDetected;
            } else if unknown.contains(id) {
                step.outcome = Outcome::Unverified;
            }
            if let Some(receipt) = current
                .receipts
                .iter_mut()
                .find(|r| r.index == index && r.run_id == run_id)
            {
                receipt.initial_verdict.get_or_insert(step.outcome);
                receipt.checked_at.get_or_insert(now);
            }
        }
        view.project();
        self.persist_case();
    }
}

impl AppService {
    fn follow_up(&self) -> Option<crate::domain::follow_up::Suggestion> {
        use crate::domain::follow_up;
        let view = &self.snapshot.guidance;
        if self.scan.is_busy()
            || self.system_info_request.is_some()
            || self.snapshot.settings_loading
            || self.action_pending.is_some()
            || self.verification.is_some()
        {
            return None;
        }
        if let Some(offer) = &view.restart_offer {
            let tasks = offer.restart_tasks(view.boot);
            return (!self.snapshot.settings.network_tests_enabled
                && tasks == ["network_path"]
                && self
                    .snapshot
                    .catalog
                    .iter()
                    .any(|t| t.id == "network_path" && !t.admin_required))
            .then(|| follow_up::connection_offer(offer, true));
        }
        let current = view.current.as_ref();
        if let Some(case) = current {
            if !self.findings_current() || self.cases.declined.as_ref() == Some(&case.session_id) {
                return None;
            }
            if !self.snapshot.settings.network_tests_enabled
                && let Some(epoch) = self.issues.committed_epoch()
                && let Some(retry) =
                    follow_up::connection_retry(case, &self.snapshot.catalog, epoch)
            {
                return Some(retry);
            }
        }
        if let Some(case) = current.filter(|c| c.symptom.is_some()) {
            return follow_up::suggest(
                case,
                self.scan.snapshot(),
                &self.snapshot.catalog,
                self.snapshot.is_admin(),
                self.snapshot.settings.network_tests_enabled,
                view.retained,
            );
        }
        // On a later elevated launch, use the last saved case only. The user
        // must still choose to run its missing, fixed, read-only diagnostic.
        if self.snapshot.is_admin() && self.snapshot.settings.retain_history {
            let recent = view
                .recent
                .first()
                .filter(|c| self.cases.declined.as_ref() != Some(&c.session_id))?;
            return follow_up::after_elevation(recent, &self.snapshot.catalog);
        }
        None
    }

    pub(super) fn sync_suggestion(&mut self) {
        let changed = self.queue.changes();
        if ![
            SnapshotChanges::SCAN,
            SnapshotChanges::ISSUES,
            SnapshotChanges::HISTORY,
            SnapshotChanges::SETTINGS,
            SnapshotChanges::HOST,
            SnapshotChanges::ACTIONS,
        ]
        .iter()
        .any(|flag| changed.contains(*flag))
        {
            return;
        }
        let next = self.follow_up();
        if next != self.snapshot.guidance.suggestion {
            self.snapshot.guidance.suggestion = next;
            self.queue.mark_changes(SnapshotChanges::HISTORY);
        }
    }

    pub(super) fn answer_follow_up(
        &mut self,
        id: &str,
        choice: crate::domain::follow_up::CheckChoice,
    ) -> DispatchOutcome {
        use crate::domain::follow_up::CheckChoice;
        let Some(offer) = self.follow_up().filter(|offer| {
            offer.session_id == id
                && (choice == CheckChoice::Decline || offer.choice == choice)
                && self.snapshot.guidance.suggestion.as_ref() == Some(offer)
        }) else {
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "The suggested check has changed. Review the current session.".into(),
            });
        };
        let result = match choice {
            CheckChoice::Decline => {
                if let Some(restart) = self.snapshot.guidance.restart_offer.take() {
                    self.snapshot
                        .guidance
                        .dismissed_restarts
                        .insert(restart.session_id.clone());
                }
                DispatchOutcome::accepted()
            }
            CheckChoice::Elevate => self.restart_as_admin(),
            CheckChoice::ConnectivityOnce | CheckChoice::RetryConnectivity(_) => {
                // This explicit click authorizes exactly one fixed task. No
                // capability enters settings, AI tools or another scan.
                let restart = self
                    .snapshot
                    .guidance
                    .restart_offer
                    .clone()
                    .filter(|case| !self.memory_only_session(&case.session_id));
                if let Some(old) = restart.clone().filter(|old| !old.checklist.is_empty()) {
                    // The checklist review asks for its own connection choice.
                    self.review_checklist_continuation(old)
                } else {
                    let kind = restart.as_ref().map_or(ScanKind::Targeted, |old| {
                        old.symptom.map_or(ScanKind::Quick, ScanKind::Guided)
                    });
                    let outcome = self.start_scoped_scan(
                        kind,
                        Some(vec!["network_path".into()]),
                        true,
                        Vec::new(),
                    );
                    if outcome.is_accepted()
                        && let Some(old) = restart
                    {
                        self.continue_case(old);
                    }
                    outcome
                }
            }
            CheckChoice::Measure => {
                if let Some(old) = self
                    .snapshot
                    .guidance
                    .recent
                    .first()
                    .filter(|c| c.session_id == id)
                    .cloned()
                {
                    if old.checklist.is_empty() {
                        let kind = old.symptom.map_or(ScanKind::Quick, ScanKind::Guided);
                        let outcome = self.start_scan(kind, Some(vec![offer.task]));
                        if outcome.is_accepted() {
                            self.continue_case(old);
                        }
                        outcome
                    } else {
                        self.review_checklist_continuation(old)
                    }
                } else {
                    self.start_scan(ScanKind::Targeted, Some(vec![offer.task]))
                }
            }
        };
        if result.is_accepted() {
            // An accepted probe consumes its approval. If it fails, the new
            // evidence epoch gives the next prompt a different choice.
            self.cases.declined = (!matches!(
                choice,
                CheckChoice::ConnectivityOnce | CheckChoice::RetryConnectivity(_)
            ))
            .then(|| id.to_owned());
            self.snapshot.guidance.suggestion = None;
            self.queue.mark_changes(SnapshotChanges::HISTORY);
        }
        result
    }
}
