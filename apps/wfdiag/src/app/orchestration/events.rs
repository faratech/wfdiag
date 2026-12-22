//! Projecting the engine's read model and event stream into view state.
//!
//! # The contract
//!
//! [`wfdiag_app::AppService::drain`] applies every worker reply to
//! [`wfdiag_app::AppSnapshot`] *before* it returns the batch, so by the time
//! this module sees an event the snapshot is already final. That is why
//! [`WfdiagShell::apply_app_events`] copies the snapshot **first** and then
//! walks the batch: the copy is the data, and each event only adds the parts
//! a read model cannot express — the status line, a toast, a focus move, a
//! follow-up command.
//!
//! Nothing here compares a request id, a session id or an epoch. Those guards
//! all live inside the service now; an event that reaches this file is current
//! by construction.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::orchestration::lifecycle::Successor;
use crate::app::policy::{
    provider_from_wire, scan_complete_text, subscription_auth_state_index,
    subscription_provider_from_wire, worker_timeout_text,
};
use crate::app::state::{
    CloudFallbackConsent, DiagnosticAnalysisDisplay, IssuePrioritizationDisplay, Page,
};
use crate::platform::window;
use wfdiag_app::{AppEvent, ExportEvent, ScanEvent, SystemEvent, UpdateEvent, WorkerKind};
use wfdiag_native_ai_provider::AIProvider;
use wfdiag_native_update::UpdateOutcome;
use wfdiag_native_update::policy::trusted_release_url;
use windows_reactor::*;

impl WfdiagShell {
    /// Copy the engine's read model into view state, then apply the batch.
    pub(crate) fn apply_app_events(
        &mut self,
        events: Vec<AppEvent>,
        context: &ComponentContext<Self>,
    ) {
        self.sync_from_snapshot();
        for event in events {
            // Screens that own their own state see every fact first and take
            // the part that is theirs; what is left below is the shell's own
            // (status text, focus, notifications, navigation).
            self.fan_out_app_event(&event, context);
            self.sync_ai_stream_timer(context);
            if matches!(
                &event,
                AppEvent::Scan(ScanEvent::Started { .. })
                    | AppEvent::History(
                        wfdiag_app::HistoryEvent::Cleared
                            | wfdiag_app::HistoryEvent::Deleted { .. }
                    )
            ) {
                self.dismiss_preview();
            }
            match event {
                AppEvent::Started { .. } | AppEvent::Terminated => {}
                AppEvent::Processes(wfdiag_app::domain::processes::Notice::ReviewRelaunch) => {
                    self.processes
                        .exit_review(crate::screens::processes::state::Exit::Elevate);
                }
                AppEvent::Processes(wfdiag_app::domain::processes::Notice::ExitReady(true)) => {
                    self.resolve_task_exit(None, context);
                }
                AppEvent::Scan(event) => self.apply_scan_event(&event, context),
                AppEvent::ChatGptAccount(wfdiag_native_chatgpt::AccountEvent::Notice(message)) => {
                    self.shell.status = message;
                }
                AppEvent::Provider(event) => {
                    let refresh_models = matches!(
                        event,
                        wfdiag_app::ProviderEvent::Status(_)
                            | wfdiag_app::ProviderEvent::PreferenceApplied { .. }
                    );
                    self.apply_provider_event(event);
                    if refresh_models && self.shell.assistant_open {
                        self.request_active_provider_model_refresh(false);
                    }
                }
                AppEvent::Settings(event) => self.apply_settings_event(event),
                AppEvent::Export(event) => self.apply_export_event(event),
                AppEvent::Update(event) => self.apply_update_event(event, context),
                AppEvent::System(event) => self.apply_system_event(event, context),
                AppEvent::WorkerStopped { worker, unexpected } => {
                    self.apply_worker_stopped(worker, unexpected);
                }
                // #195: the three `blocking_recv()` waits are gone with the
                // receivers. A reply that never arrives is now a typed
                // timeout that clears its domain instead of parking a thread.
                AppEvent::ReplyTimedOut { worker, .. } => {
                    self.clear_pending_for(worker);
                    self.shell.status = worker_timeout_text(worker.as_str());
                }
                _ => {}
            }
        }
    }

    /// Copy [`wfdiag_app::AppSnapshot`] into the fields the views read.
    ///
    /// The service is moved out for the duration so the snapshot can be read
    /// while the rest of `self` is written; nothing else may borrow it here.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn sync_from_snapshot(&mut self) {
        let Some(mut app) = self.app.take() else {
            return;
        };
        let changes = app.take_snapshot_changes();
        {
            let snapshot = app.snapshot();

            // ---- settings ---------------------------------------------
            if changes.contains(wfdiag_app::SnapshotChanges::SETTINGS) {
                let old = self.shell.settings.display;
                let new = snapshot.settings.display;
                if old.favorite != new.favorite {
                    self.monitor.cursor.metric = None;
                }
                if old.exact_values != new.exact_values {
                    self.monitor.cursor.detailed = None;
                    self.monitor.exact_volume = None;
                }
                if old.reduce_motion != new.reduce_motion {
                    self.monitor.set_motion_preference(new.reduce_motion);
                }
                self.shell.settings = snapshot.settings.clone();
                self.ai.remote_servers = app.remote_local_servers();
                self.settings.loading = snapshot.settings_loading;
                self.settings.error = snapshot.settings_error.clone();
            }

            // ---- host identity ----------------------------------------
            if changes.contains(wfdiag_app::SnapshotChanges::HOST) {
                if let Some(info) = snapshot.system_info.as_ref() {
                    self.shell.is_admin = info.is_admin;
                    self.shell.system_info = info.clone();
                }
                self.shell.architecture = snapshot.architecture.clone();
                self.shell.system_error = snapshot.system_error.clone();
            }

            if changes.contains(wfdiag_app::SnapshotChanges::HISTORY) {
                let old_session = self
                    .diagnostics
                    .guidance
                    .current
                    .as_ref()
                    .map(|case| (&case.session_id, case.at));
                let new_session = snapshot
                    .guidance
                    .current
                    .as_ref()
                    .map(|case| (&case.session_id, case.at));
                if old_session != new_session {
                    self.navigator.clear();
                    self.diagnostics.inspection = Default::default();

                    self.processes.clear_pins();
                    self.monitor.selected_volume = None;
                    self.monitor.scan_volumes = None;
                    self.monitor.compare_locations = false;
                    self.monitor.hardware_details = false;
                    self.monitor.exact_volume = None;
                }
                self.diagnostics.guidance.clone_from(&snapshot.guidance);
                if !snapshot.scan_busy()
                    && self
                        .monitor
                        .visit
                        .as_ref()
                        .is_some_and(|link| link.return_to(snapshot).is_none())
                {
                    self.monitor.visit = None;
                }
            }

            // ---- scan --------------------------------------------------
            if changes.contains(wfdiag_app::SnapshotChanges::SCAN)
                || changes.contains(wfdiag_app::SnapshotChanges::ISSUES)
            {
                self.diagnostics
                    .overview
                    .clone_from(&snapshot.scan_overview);
            }
            if changes.contains(wfdiag_app::SnapshotChanges::SCAN) {
                if self.diagnostics.catalog.is_empty() && !snapshot.catalog.is_empty() {
                    self.diagnostics.catalog.clone_from(&snapshot.catalog);
                    if self.palette.open {
                        self.palette.directory = Some(wfdiag_app::domain::tools::Directory::new(
                            &self.diagnostics.catalog,
                            &self.issues.maintenance,
                        ));
                    }
                }
                self.diagnostics.checklist.clone_from(&snapshot.checklist);
                self.diagnostics.next_scan_private = snapshot.next_scan_private;
                self.diagnostics.private_scan = snapshot.scan.private;
                self.diagnostics.results.clone_from(&snapshot.scan.results);
                self.diagnostics
                    .expected_task_ids
                    .clone_from(&snapshot.scan.task_ids);
                self.diagnostics.scan_kind = snapshot.scan.scan_kind;
                self.diagnostics.duration_ms = snapshot.scan.duration_ms;
                self.diagnostics.total = snapshot.scan.total;
                self.diagnostics.completed = snapshot.scan.completed;
                self.diagnostics.errors = snapshot.scan.errors;
                self.diagnostics.activity = app.scan_activity();
                self.diagnostics.scan_phase = snapshot.scan_phase;
                // A running scan seeds every requested task as Queued; live
                // transitions arrive as `ScanEvent::Progress`.
                for task_id in &snapshot.scan.task_ids {
                    self.diagnostics
                        .task_statuses
                        .entry(task_id.clone())
                        .or_insert(wfdiag_ui_core::TaskProgressStatus::Queued);
                }
            }

            // ---- issues -------------------------------------------------
            if changes.contains(wfdiag_app::SnapshotChanges::ISSUES) {
                self.issues.issues.clone_from(&snapshot.issues);
                self.issues.cached_nav_badge_count =
                    wfdiag_native_issues::projection::project_issues(&self.issues.issues)
                        .counts
                        .attention();
                self.issues.error = snapshot.issue_error.clone();
                if self.issues.maintenance.is_empty() {
                    self.issues.maintenance = snapshot.maintenance_remediations();
                    if self.palette.open {
                        self.palette.directory = Some(wfdiag_app::domain::tools::Directory::new(
                            &self.diagnostics.catalog,
                            &self.issues.maintenance,
                        ));
                    }
                }
            }

            // ---- history ------------------------------------------------
            if changes.contains(wfdiag_app::SnapshotChanges::HISTORY) {
                self.history
                    .summaries
                    .clone_from(&snapshot.history.summaries);
                self.history
                    .delete_review
                    .clone_from(&snapshot.history.delete_review);
                self.history.deleting = snapshot.history.deleting.is_some();
                self.history.verification = snapshot.history.verification;
                self.history.unreadable = snapshot.history.unreadable;
                self.history.loading = snapshot.history.loading;
                self.history.known_good = snapshot
                    .guidance
                    .known_good
                    .as_ref()
                    .map(|c| (c.session_id.clone(), c.caption()));
                self.history
                    .reference_error
                    .clone_from(&snapshot.guidance.reference_error);
                self.history.reference_pending = snapshot.guidance.reference_pending;
                self.history.comparison = snapshot.history.comparison_summary.clone();
                self.history.trends = if !snapshot.history.trends.is_empty() {
                    Some(snapshot.history.trends.clone())
                } else if self.history.trends.is_some() {
                    Some(Vec::new())
                } else {
                    None
                };
            }

            if changes.contains(wfdiag_app::SnapshotChanges::PROCESSES) {
                self.processes.sync(&snapshot.processes);
            }
            // ---- monitoring ---------------------------------------------
            if changes.contains(wfdiag_app::SnapshotChanges::MONITOR) {
                self.diagnostics
                    .recent_clip
                    .clone_from(&snapshot.monitor.performance.report);
                window::set_tray_recording(
                    snapshot.monitor.performance.recording,
                    snapshot.monitor.paused,
                );
                self.monitor.dropout.clone_from(&snapshot.monitor.dropout);
                if snapshot.monitor.paused && !self.monitor.paused {
                    self.monitor.history.interrupt();
                }
                self.monitor.paused = snapshot.monitor.paused;
                self.monitor
                    .performance
                    .clone_from(&snapshot.monitor.performance);
                self.monitor.user_paused = snapshot.monitor.user_paused;
                self.monitor
                    .connections
                    .update(snapshot.monitor.connections.as_ref());
                self.monitor
                    .connection_status
                    .clone_from(&snapshot.monitor.connection_status);
                if let Some(error) = snapshot.monitor.error.as_ref() {
                    self.monitor.error = Some(error.clone());
                }
            }

            // ---- providers -----------------------------------------------
            if changes.contains(wfdiag_app::SnapshotChanges::PROVIDERS) {
                self.settings
                    .ondevice_setup
                    .clone_from(&snapshot.provider_setup.ondevice_setup);
                self.settings
                    .chatgpt
                    .clone_from(&snapshot.provider_setup.chatgpt);
                self.ai.chatgpt.clone_from(&snapshot.provider_setup.chatgpt);
                self.ai
                    .local_setup
                    .clone_from(&snapshot.provider_setup.local_setup);
                self.ai.provider_status = snapshot.provider_status.clone();
                self.ai.remote_servers = app.remote_local_servers();
                self.ai
                    .provider_catalogs
                    .clone_from(&snapshot.provider_setup.catalogs);
                self.ai.status_loading = snapshot.provider_loading;
                self.ai.sign_in_required = snapshot.provider_setup.sign_in_required;
                for (index, state) in self.settings.provider_catalogs.iter_mut().enumerate() {
                    if let Some(provider) = crate::app::policy::provider_setup_provider(index)
                        && let Some(engine) =
                            snapshot.provider_setup.catalogs.get(&provider.to_string())
                    {
                        state.clone_from(engine);
                    }
                }
                for (wire, account) in &snapshot.provider_setup.accounts {
                    if let Some(provider) = subscription_provider_from_wire(wire)
                        && let Some(state) = self
                            .settings
                            .subscription_auth_states
                            .get_mut(subscription_auth_state_index(provider))
                    {
                        state.clone_from(account);
                    }
                }
                self.settings.subscription_install_prompt = snapshot.provider_setup.install_prompt;
                self.settings.subscription_install_progress =
                    snapshot.provider_setup.install_progress;
                self.settings.subscription_install_error =
                    snapshot.provider_setup.install_error.clone();
            }

            // ---- AI -------------------------------------------------------
            if changes.contains(wfdiag_app::SnapshotChanges::AI_CHAT) {
                if self.ai.review.as_ref().map(|r| r.ticket)
                    != snapshot.ai.review.as_ref().map(|r| r.ticket)
                {
                    self.ai.remember_sharing =
                        snapshot.ai.review.as_ref().is_some_and(|r| r.remember_next);
                    self.ai.review.clone_from(&snapshot.ai.review);
                }
                if self.ai.workflow.is_none() && snapshot.ai.workflow.is_some() {
                    self.ai.plan_turn = Some(self.ai.turn);
                    self.ai.plan_tucked = false;
                    self.ai.mode = crate::app::state::AiMode::Assistant;
                }
                if snapshot.ai.workflow.is_none() {
                    self.ai.plan_tucked = false;
                    self.ai.plan_turn = None;
                }
                self.ai.workflow.clone_from(&snapshot.ai.workflow);
                self.ai.summary_only = snapshot.ai.summary_only;
                self.ai.streaming = snapshot.ai.chat.streaming;
                self.ai.source = snapshot.ai.chat.source;
                if self.ai.full_scan_consent != snapshot.ai.chat.full_scan_request {
                    self.ai.scan_reply.clear();
                    self.ai
                        .full_scan_consent
                        .clone_from(&snapshot.ai.chat.full_scan_request);
                    if self.ai.full_scan_consent.is_some() {
                        self.ai.focus_revision = self.ai.focus_revision.wrapping_add(1);
                    }
                }
                self.ai.cloud_fallback_consent =
                    snapshot
                        .ai
                        .chat
                        .cloud_fallback
                        .as_ref()
                        .map(|prompt| CloudFallbackConsent {
                            candidate: provider_from_wire(&prompt.candidate),
                            local_provider: snapshot
                                .ai
                                .chat
                                .provider
                                .as_deref()
                                .map_or(AIProvider::None, provider_from_wire),
                            reason: prompt.reason.clone(),
                            saving: prompt.saving,
                        });
                self.ai.pending_intent = snapshot.ai.pending_intent.clone();
                self.ai.preparation_error = snapshot.ai.preparation_error.clone();
            }
            if changes.contains(wfdiag_app::SnapshotChanges::AI_REPORT) {
                self.ai.report_text = snapshot.ai.report.text.clone();
                self.ai.report_provider = snapshot.ai.report.provider.clone();
                self.ai.report_provider_use = snapshot.ai.report.provider_use.clone();
                self.ai.report_generating = snapshot.ai.report.generating;
                self.ai.report_error = snapshot.ai.report.error.clone();
                self.ai.preparation_error = snapshot.ai.preparation_error.clone();
            }
            if changes.contains(wfdiag_app::SnapshotChanges::AI_ANALYSIS) {
                self.diagnostics.analyses = snapshot
                    .ai
                    .analyses
                    .iter()
                    .map(|(task_id, analysis)| {
                        (
                            task_id.clone(),
                            DiagnosticAnalysisDisplay {
                                interpretation: analysis.interpretation.clone(),
                                provider_use: analysis.provider_use.clone(),
                                grounding: analysis.grounding.clone(),
                                cached: analysis.cached,
                                error: analysis.error.clone(),
                                busy: analysis.busy,
                            },
                        )
                    })
                    .collect();
                self.issues.prioritization = IssuePrioritizationDisplay {
                    text: snapshot.ai.prioritization.text.clone(),
                    provider_use: snapshot.ai.prioritization.provider_use.clone(),
                    cached: snapshot.ai.prioritization.cached,
                    error: snapshot.ai.prioritization.error.clone(),
                    busy: snapshot.ai.prioritization.busy,
                };
                self.issues.fix_plan = snapshot.ai.fix_plan.plan.clone();
                self.issues.fix_plan_busy = snapshot.ai.fix_plan.busy;
                self.issues.fix_plan_error = snapshot.ai.fix_plan.error.clone();
            }

            // ---- remediation ----------------------------------------------
            if changes.contains(wfdiag_app::SnapshotChanges::ACTIONS) {
                self.action_review.review = snapshot.actions.review.clone();
                self.action_review.repair_confirm = snapshot.actions.repair_confirmation.clone();
                // The double-answer guards only cover the gap between a click
                // and the engine's next ACTIONS snapshot. Any such snapshot
                // re-arms them: a proposal the engine restages after a failed
                // run (same id) must be answerable again.
                self.action_review.answered_review = None;
                self.action_review.answered_repair = None;
                self.issues.active_run = snapshot.actions.active_run.clone();
                self.issues
                    .run_history
                    .clone_from(&snapshot.actions.history);
                self.issues.busy = snapshot.actions.active_run.is_some();
            }

            // ---- updates ---------------------------------------------------
            if changes.contains(wfdiag_app::SnapshotChanges::UPDATES) {
                if let Some(update) = snapshot.update.available.as_ref() {
                    self.update_notice.info = Some(update.clone());
                }
                self.about.check = wfdiag_app::domain::update::about_check(
                    snapshot.update.in_flight,
                    snapshot.update.failed,
                    snapshot.update.last_outcome.as_ref(),
                );
            }
        }
        self.app = Some(app);
        if changes.contains(wfdiag_app::SnapshotChanges::ACTIONS) {
            self.prune_action_expansion();
        }
    }

    /// Keep the Expander set to runs the user can actually see.
    ///
    /// Runs are *opened* on first observation in `apply_action_event`; this
    /// only drops ids the engine no longer reports, so a run the user
    /// deliberately collapsed stays collapsed.
    fn prune_action_expansion(&mut self) {
        let visible = self
            .issues
            .active_run
            .iter()
            .chain(self.issues.run_history.iter())
            .map(|run| run.run_id.as_str())
            .collect::<std::collections::HashSet<_>>();
        let keep = self
            .issues
            .expanded_runs
            .iter()
            .filter(|expanded| visible.contains(expanded.as_str()))
            .cloned()
            .collect();
        self.issues.expanded_runs = keep;
        self.issues
            .verifications
            .retain(|id, _| visible.contains(id.as_str()));
    }

    /// Clear the pending flag a timed-out worker owned.
    fn clear_pending_for(&mut self, worker: WorkerKind) {
        match worker {
            // History requests wait their turn on one worker and are timed
            // from it, so one timing out says nothing about those behind it.
            // A timed-out request that is still the latest of its kind also
            // arrives as its own failure, which ends exactly that wait. One
            // that was replaced or retired has no wait left: it belongs to
            // the request that replaced it, or ended with the deletion,
            // Clear or listing that retired it.
            WorkerKind::History => {}
            // Socket state is owned by the facade. A timeout for a
            // different monitor request must not clear its loading flag.
            WorkerKind::Monitor => {}
            WorkerKind::Issues => self.issues.refreshing = false,
            WorkerKind::Settings => self.settings.saving = false,
            WorkerKind::Export => self.export.pending = None,
            _ => {}
        }
    }

    fn apply_worker_stopped(&mut self, worker: WorkerKind, unexpected: bool) {
        self.clear_pending_for(worker);
        let detail = if unexpected { " unexpectedly" } else { "" };
        self.shell.status = format!("The {} worker stopped{detail}", worker.as_str());
    }

    // ---- scanning --------------------------------------------------------

    /// What is left of the scan stream once the Diagnostics screen has taken
    /// its own progress and the Issues screen its re-detection latch:
    /// finalization, which is genuinely the shell's — the completion toast,
    /// the history reload, and the closing status line.
    fn apply_scan_event(&mut self, event: &ScanEvent, context: &ComponentContext<Self>) {
        let ScanEvent::Finalized { history, .. } = event else {
            return;
        };
        self.notify_scan_completion();
        let label = self.diagnostics.scan_label();
        match history {
            Some(Err(error)) => {
                self.history.save_error = Some(format!("Scan history was not saved: {error}"));
                self.shell.status = scan_complete_text(
                    label,
                    self.diagnostics.completed,
                    self.diagnostics.errors,
                    true,
                );
            }
            other => {
                // A scan with auto-save off finalizes with `None`: nothing
                // was attempted, so it must not leave the *previous*
                // scan's save failure on the History page (2026-09-03
                // audit). Only a real save reloads the list.
                self.history.save_error = None;
                if other.is_some() && self.shell.page == Page::History {
                    self.request_history_list(context);
                }
                self.shell.status = scan_complete_text(
                    label,
                    self.diagnostics.completed,
                    self.diagnostics.errors,
                    false,
                );
            }
        }
    }

    // ---- export --------------------------------------------------------------

    fn apply_export_event(&mut self, event: ExportEvent) {
        match event {
            ExportEvent::Completed { payload } => self.receive_preview(*payload),
            ExportEvent::Failed { error } => {
                self.export.pending = None;
                self.export.error = Some(error);
                self.shell.status = "Failed to prepare share. Please try again.".to_string();
            }
        }
    }

    // ---- updates --------------------------------------------------------------

    fn apply_update_event(&mut self, event: UpdateEvent, context: &ComponentContext<Self>) {
        // Store builds, debug builds, offline hosts, malformed responses and
        // runtime failures all intentionally remain invisible.
        let UpdateEvent::Checked(outcome) = event else {
            return;
        };
        let UpdateOutcome::Available(update) = *outcome else {
            return;
        };
        if trusted_release_url(&update).is_none() {
            return;
        }
        self.update_notice.info = Some(update);
        self.show_update_notice(context);
    }

    // ---- host identity ---------------------------------------------------------

    fn apply_system_event(&mut self, event: SystemEvent, context: &ComponentContext<Self>) {
        match event {
            SystemEvent::Info(_) | SystemEvent::Architecture(_) => {}
            SystemEvent::ElevationAttempted { restarted } => {
                if restarted {
                    self.shell.status = "Relaunching with administrator rights…".to_string();
                    // The elevated child waits on the process-owned
                    // single-instance mutex. Close this copy for real (not to
                    // tray) so that child can become the new primary. The
                    // engine stops first, so nothing queued for History is
                    // lost in the hand-off.
                    if !self.close_for_real(context, Successor::ElevatedCopy) {
                        self.shell.status = "The elevated copy launched, but this window could not close · exit the current copy and try again"
                            .to_string();
                    }
                } else {
                    // Dismissed UAC prompt — keep running, no error.
                    self.shell.status = "Administrator relaunch was cancelled".to_string();
                }
            }
            SystemEvent::ElevationFailed { error } => {
                self.shell.status = format!("Could not restart as administrator · {error}");
            }
            SystemEvent::Failed { error } => {
                self.shell.status = format!("Could not read native system identity · {error}");
            }
        }
    }
}
