//! Wiring for agentic chat, the AI report, per-task analysis, issue
//! prioritisation, fix plans, remediation, model catalogs, and subscription
//! CLIs.
//!
//! This is a child module of [`super`] so it can reach the service's private
//! state directly: the whole point of the facade is that one type owns every
//! runtime and one `drain` judges every reply. Splitting the file keeps that
//! true while keeping each half readable.
//!
//! Three rules hold throughout:
//!
//! * **Deltas are coalesced per drain.** However many fragments a provider
//!   streamed, a host sees one `Delta` and exactly one terminal event.
//! * **Nothing here can authorise a remediation.** `approve` hands a freshly
//!   captured snapshot to the broker; the Repair gate lives there.
//! * **Every staleness comparison happens here**, against the newtypes in
//!   [`crate::ids`], never in a host.

use super::{AppService, Internal, failure_text};
use crate::WorkerKind;
use crate::command::{DispatchOutcome, RejectReason, SubscriptionOperation};
use crate::domain::actions::{
    ReviewSurface, StagedReview, admin_blocked, arm_verification, build_snapshot, proposal_matches,
    stale_reviews, verification_tasks,
};
use crate::domain::ai_intent::{
    IntentAction, IntentReadiness, PendingAiIntent, requires_scan_data,
};
use crate::domain::automation::{AutomationMode, SafeFixTotals, fixed_groups};
use crate::domain::catalog::{RefreshDecision, auto_discovery_allowed};
use crate::domain::consent::{
    ChatAttempt, ConsentAnswer, FallbackDecision, PendingConsent, PendingPolicyWrite,
    PolicyWriteOutcome, apply_policy_write, decide_fallback,
};
use crate::domain::history::{build_scan_record, scan_kind_history_tag};
use crate::domain::invalidation::Invalidation;
use crate::domain::providers::PendingAiProviderGate;
use crate::domain::subscriptions::{
    AuthAdmission, InstallAdmission, InstallPrompt, admit_auth, admit_install,
    completion_refreshes_models, progress_label, verified_install_path,
};
use crate::domain::subscriptions::{
    SignInRequirement, account_from_row, account_projection_allowed, sign_in_requirement,
};
use crate::event::SafeFixOrigin;
use crate::event::{
    ActionEvent, AnalysisEvent, AppEvent, ChatEvent, FixPlanEvent, ModelCatalogEvent,
    PrioritizationEvent, ProviderEvent, ReportEvent, SubscriptionEvent,
};
use crate::ids::{Generation, RequestId};
use crate::ports::audit::{AuditEntry, AuditKind};
use crate::ports::chat_tools::{ChatScanSnapshot, ChatToolSnapshot};
use crate::snapshot_ai::{CloudFallbackPrompt, StagedProposalRequest};
use std::sync::Arc;
use std::sync::mpsc::TryRecvError;
use std::time::Instant;
use wfdiag_native_ai_analysis::{
    AnalysisRoute, AnalysisWorkerEvent, DiagnosticAnalysisGeneration, FixPlanGeneration,
    FixPlanRoute, FixPlanWorkerEvent, IssuePrioritizationGeneration, initial_fix_plan_route,
};
use wfdiag_native_ai_chat::workers::provider_setup::ProviderSetupWorkerEvent;
use wfdiag_native_ai_chat::workers::subscription_auth::SubscriptionAuthWorkerEvent;
use wfdiag_native_ai_chat::workers::subscription_install::SubscriptionInstallWorkerEvent;
use wfdiag_native_ai_chat::{
    ChatWorkerEvent, SubscriptionAuthOperation, SubscriptionAuthProvider, SubscriptionInstallMethod,
};
use wfdiag_native_ai_chat::{SubscriptionAuthState, auth_status_from_probe};
use wfdiag_native_ai_provider::{
    AIProvider, AIProviderPreference, AIProviderStatus, ModelCatalogRequest,
    parse_provider_preference, wide_workload_provider,
};
use wfdiag_native_ai_provider::{ProviderCacheControl, SubscriptionProbes};
use wfdiag_native_ai_report::{ReportGeneration, ReportScan, ReportWorkerEvent};
use wfdiag_native_history::ComparisonResult;
use wfdiag_native_issues::IssueStatus;
use wfdiag_native_issues::auto_fix::safe_fix_plan;
use wfdiag_native_remediation::broker::{
    ActionApproval, ActionPrepareInput, ActionRequest, ActionSnapshot,
};
use wfdiag_native_remediation::broker::{ActionProposal, MAX_BATCH_ACTIONS};
use wfdiag_native_remediation::remediation::FixCompletionStatus;
use wfdiag_native_remediation::runtime::{
    ActionExecution, ActionItemStatus, ActionRunEvent, ActionRunStatus, ActionWorkerEvent,
};
use wfdiag_native_settings::SettingsUpdate;
use wfdiag_native_system::SystemInfo;

/// How many events one drain accepts from a single AI worker channel.
const AI_DRAIN_LIMIT: usize = 512;

/// One task's in-flight analysis.
#[derive(Clone, Debug)]
pub(super) struct PendingAnalysis {
    pub(super) request: RequestId,
    pub(super) task_id: String,
}

/// One in-flight subscription account operation.
#[derive(Clone, Copy, Debug)]
pub(super) struct PendingSubscriptionAuth {
    pub(super) request: RequestId,
    pub(super) provider: SubscriptionAuthProvider,
}

/// One in-flight subscription installation.
#[derive(Clone, Copy, Debug)]
pub(super) struct PendingSubscriptionInstall {
    pub(super) request: RequestId,
    pub(super) provider: SubscriptionAuthProvider,
    pub(super) method: SubscriptionInstallMethod,
}

/// The unsaved provider-setup values a catalog refresh discovers with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatalogDraft {
    /// An unsaved API key.
    pub api_key: Option<String>,
    /// An unsaved endpoint.
    pub endpoint: Option<String>,
    /// An unsaved CLI path.
    pub cli_path: Option<String>,
}

/// Resolve a provider wire id. The ids are the ones
/// [`AIProvider`]'s `Display` writes, which is also what the settings document
/// and every host payload use.
fn parse_provider(wire: &str) -> Result<AIProvider, RejectReason> {
    const PROVIDERS: [AIProvider; 12] = [
        AIProvider::OpenAI,
        AIProvider::ChatGPT,
        AIProvider::AionInstruct,
        AIProvider::PhiSilica,
        AIProvider::FoundryLocal,
        AIProvider::Ollama,
        AIProvider::CustomOpenAI,
        AIProvider::CodexCli,
        AIProvider::ClaudeCode,
        AIProvider::Anthropic,
        AIProvider::Gemini,
        AIProvider::DeepSeek,
    ];
    PROVIDERS
        .into_iter()
        .find(|provider| provider.to_string() == wire)
        .ok_or_else(|| RejectReason::Invalid {
            detail: format!("'{wire}' is not a known AI provider"),
        })
}

fn subscription_cli(
    provider: SubscriptionAuthProvider,
) -> wfdiag_native_ai_provider::SubscriptionCli {
    match provider {
        SubscriptionAuthProvider::Codex => wfdiag_native_ai_provider::SubscriptionCli::Codex,
        SubscriptionAuthProvider::ClaudeCode => {
            wfdiag_native_ai_provider::SubscriptionCli::ClaudeCode
        }
    }
}

fn parse_subscription_provider(wire: &str) -> Result<SubscriptionAuthProvider, RejectReason> {
    match parse_provider(wire)? {
        AIProvider::CodexCli => Ok(SubscriptionAuthProvider::Codex),
        AIProvider::ClaudeCode => Ok(SubscriptionAuthProvider::ClaudeCode),
        other => Err(RejectReason::Invalid {
            detail: format!("{other} is not a subscription CLI"),
        }),
    }
}

fn unavailable(domain: &'static str, detail: Option<&str>) -> RejectReason {
    RejectReason::WorkerUnavailable {
        worker: crate::command::WorkerKind::Provider,
        detail: detail.map_or_else(
            || format!("the {domain} runtime is unavailable"),
            std::string::ToString::to_string,
        ),
    }
}

/// A resumed intent whose re-dispatch is refused must not vanish: the host
/// already showed "Deferred". Returns the user-facing text when the outcome
/// dropped the request.
fn dropped_request_text(outcome: &DispatchOutcome) -> Option<String> {
    match outcome {
        DispatchOutcome::Accepted { .. } => None,
        DispatchOutcome::Rejected(reason) => Some(reason.to_string()),
        DispatchOutcome::Ignored { detail } => Some((*detail).to_string()),
    }
}

impl AppService {
    // ---- start-up bookkeeping -------------------------------------------

    /// Publish every AI runtime that refused to start, so its commands are
    /// refused with the real reason instead of a generic one.
    pub(super) fn record_ai_worker_errors(&mut self) {
        for (domain, detail) in self.workers.ai_errors.clone() {
            if domain == "remediation" {
                self.snapshot.actions.error = Some(detail.clone());
            }
            self.snapshot
                .record_worker_error(crate::command::WorkerKind::Provider, detail);
        }
    }

    /// Adopt the previews and runs the action runtime had before this service
    /// existed. Only unconsumed, unexpired previews survive.
    pub(super) fn adopt_rehydrated_actions(&mut self) {
        self.snapshot.actions.review = self.workers.rehydrated_proposals.first().cloned();
        self.snapshot
            .actions
            .history
            .clone_from(&self.workers.rehydrated_runs);
        self.snapshot
            .actions
            .active_run
            .clone_from(&self.workers.rehydrated_active_run);
    }

    /// Version the committed evidence every derived projection is bound to.
    pub(super) fn advance_evidence_generation(&mut self) {
        self.retire_scan_offer();
        if let Some(generation) = self.evidence_generations.issue() {
            self.evidence_generation = generation;
        }
    }

    /// Drop the derived projections a transaction invalidated, cancelling any
    /// generation still in flight for them.
    pub(super) fn apply_derived_invalidation(&mut self, invalidation: Invalidation) {
        if !invalidation.any() {
            return;
        }
        // Each projection reports `Invalidated` only when there was something
        // to drop: a replacement scan invalidates when its transaction opens
        // *and* when it commits, and a host must not be told twice that
        // nothing changed.
        if invalidation.report {
            let had = self.report_pending.is_some() || self.snapshot.ai.report.text.is_some();
            if let Some(request) = self.report_pending.take()
                && let Some(runtime) = self.workers.report.as_ref()
            {
                let _ = runtime.cancel(request.get());
            }
            self.report_pending = None;
            self.snapshot.ai.report = crate::snapshot_ai::ReportSnapshot::default();
            if had {
                self.queue.push(AppEvent::Report(ReportEvent::Invalidated));
            }
        }
        if invalidation.analyses {
            let had = self.analysis_pending.is_some() || !self.snapshot.ai.analyses.is_empty();
            if let Some(pending) = self.analysis_pending.take()
                && let Some(runtime) = self.workers.analysis.as_ref()
            {
                let _ = runtime.cancel(pending.request.get());
            }
            self.snapshot.ai.analyses.clear();
            if had {
                self.queue
                    .push(AppEvent::Analysis(AnalysisEvent::Invalidated));
            }
        }
        if invalidation.prioritization {
            let had = self.prioritization_pending.is_some()
                || self.snapshot.ai.prioritization.text.is_some();
            if let Some((request, _)) = self.prioritization_pending.take()
                && let Some(runtime) = self.workers.analysis.as_ref()
            {
                let _ = runtime.cancel(request.get());
            }
            self.snapshot.ai.prioritization = crate::snapshot_ai::PrioritizationSnapshot::default();
            if had {
                self.queue
                    .push(AppEvent::Prioritization(PrioritizationEvent::Invalidated));
            }
        }
        if invalidation.fix_plan {
            let had = self.fix_plan_pending.is_some() || self.snapshot.ai.fix_plan.plan.is_some();
            if let Some(request) = self.fix_plan_pending.take()
                && let Some(runtime) = self.workers.fix_plan.as_ref()
            {
                let _ = runtime.cancel(request.get());
            }
            self.snapshot.ai.fix_plan = crate::snapshot_ai::FixPlanSnapshot::default();
            if had {
                self.queue
                    .push(AppEvent::FixPlan(FixPlanEvent::Invalidated));
            }
        }
    }

    /// Discard staged previews that no longer describe the committed evidence.
    ///
    /// Both surfaces are judged against **one** snapshot: capturing two would
    /// let evidence land between them.
    pub(super) fn reconcile_staged_reviews(&mut self) {
        // A fresh issue generation invalidates the snapshot cache. Building a
        // replacement hashes every result on the host thread, even when there
        // is no proposal to check. Prepare and approve still validate in full.
        if self.snapshot.actions.review.is_none()
            && self.snapshot.actions.repair_confirmation.is_none()
        {
            return;
        }
        let snapshot = self.action_snapshot();
        let stale = stale_reviews(
            self.snapshot.actions.review.as_ref(),
            self.snapshot.actions.repair_confirmation.as_ref(),
            &snapshot,
        );
        if !stale.any() {
            return;
        }
        let mut dropped = Vec::new();
        if stale.review
            && let Some(proposal) = self.snapshot.actions.review.take()
        {
            dropped.push(proposal.proposal_id);
        }
        if stale.repair
            && let Some(proposal) = self.snapshot.actions.repair_confirmation.take()
        {
            dropped.push(proposal.proposal_id);
        }
        for proposal_id in dropped {
            if let Some(runtime) = self.workers.actions.as_ref() {
                let _ = runtime.discard(proposal_id.clone());
            }
            self.queue
                .push(AppEvent::Action(ActionEvent::Discarded { proposal_id }));
        }
    }

    // ---- the pending-intent gate ----------------------------------------

    fn readiness(&self) -> IntentReadiness<'_> {
        IntentReadiness {
            ai_enabled: self.snapshot.settings.ai_enabled,
            provider_loading: self.snapshot.provider_loading,
            provider_status: self.snapshot.provider_status.as_ref(),
            scan_busy: self.scan.is_busy() || self.issues.pending().is_some(),
            chat_busy: self.chat_pending.is_some(),
            report_busy: self.report_pending.is_some(),
        }
    }

    /// A stopped or failed prerequisite must end the original request
    /// before the next drain can retry it or expose an older session.
    pub(super) fn end_deferred_scan_work(&mut self, cancelled: bool) {
        let Some(intent) = self.pending_intent.as_ref() else {
            return;
        };
        if let PendingAiIntent::Chat { prompt } = intent
            && (self.snapshot.ai.summary_only || !requires_scan_data(prompt))
        {
            return;
        }
        let message = "The required scan could not complete. Run a new scan before trying again.";
        self.finish_deferred_work((!cancelled).then(|| message.to_owned()));
    }

    /// Finish exactly the operation waiting on a failed prerequisite.
    /// In particular, a timed-out probe cannot arm a new probe on each drain.
    pub(super) fn finish_deferred_work(&mut self, failure: Option<String>) {
        let Some(intent) = self.pending_intent.take() else {
            return;
        };
        self.snapshot.ai.pending_intent = None;
        self.snapshot.ai.preparation_error.clone_from(&failure);
        self.queue.push(match (intent.is_report(), failure) {
            (true, None) => AppEvent::Report(ReportEvent::Cancelled),
            (false, None) => AppEvent::Chat(ChatEvent::Cancelled),
            (true, Some(message)) => AppEvent::Report(ReportEvent::Failed { message }),
            (false, Some(message)) => AppEvent::Chat(ChatEvent::Failed {
                message,
                refused: false,
            }),
        });
    }

    /// Whether the parked request is waiting for scan evidence that a running
    /// scan will supply, with a usable provider status already in hand.
    ///
    /// A running scan streams its rows into the snapshot as they arrive, so
    /// "no results yet" cannot be part of this test: it would stop holding
    /// after the first row.
    pub(super) fn pending_intent_waits_for_scan(&self) -> bool {
        let Some(intent) = self.pending_intent.as_ref() else {
            return false;
        };
        let needs_scan = match intent {
            PendingAiIntent::Chat { prompt } => {
                !self.snapshot.ai.summary_only && requires_scan_data(prompt)
            }
            PendingAiIntent::Report { .. } | PendingAiIntent::AfterFullScan { .. } => true,
        };
        needs_scan
            && (self.scan.is_busy() || self.issues.pending().is_some())
            && matches!(
                PendingAiProviderGate::evaluate(
                    self.snapshot.settings.ai_enabled,
                    self.snapshot.provider_loading,
                    self.snapshot.provider_status.as_ref(),
                ),
                PendingAiProviderGate::Ready
            )
    }

    /// A request for evidence can never opt into after-scan repairs.
    fn start_ai_prerequisite(&mut self) -> DispatchOutcome {
        self.start_assistant_scan(wfdiag_native_diagnostics::ScanKind::Quick, None, false)
    }

    /// Launch or wait for a prerequisite Quick Scan when a parked AI intent
    /// still lacks scan evidence. Returns `true` if the intent remains parked
    /// (or failed) and should not run yet.
    fn ensure_pending_intent_scan(&mut self, intent: &PendingAiIntent) -> bool {
        if matches!(intent, PendingAiIntent::AfterFullScan { .. }) {
            let scan = self.scan.committed_snapshot();
            if self.findings_current()
                && scan.scan_kind == Some(wfdiag_native_diagnostics::ScanKind::Full)
                && !scan.results.is_empty()
            {
                return false;
            }
            self.finish_deferred_work(Some("The Full Scan did not finish with a current assessment. Ask again after a completed scan.".into()));
            return true;
        }
        let needs_scan = self.scan.snapshot().results.is_empty()
            && match intent {
                PendingAiIntent::Chat { prompt } => {
                    !self.snapshot.ai.summary_only && requires_scan_data(prompt)
                }
                PendingAiIntent::Report { .. } | PendingAiIntent::AfterFullScan { .. } => true,
            };
        if !needs_scan {
            return false;
        }
        let scan_busy = self.scan.is_busy();
        if !scan_busy {
            let outcome = self.start_ai_prerequisite();
            if let Some(message) = dropped_request_text(&outcome) {
                self.finish_deferred_work(Some(message));
                return true;
            }
        }
        let reason = match intent {
            PendingAiIntent::Chat { .. } | PendingAiIntent::AfterFullScan { .. } => {
                if scan_busy {
                    "Waiting for the active scan before asking the AI assistant…"
                } else {
                    "Running a Quick Scan before asking the AI assistant…"
                }
            }
            PendingAiIntent::Report { .. } => {
                if scan_busy {
                    "Waiting for the active scan before generating the AI report…"
                } else {
                    "Running a Quick Scan before generating the AI report…"
                }
            }
        };
        match intent {
            PendingAiIntent::Chat { .. } | PendingAiIntent::AfterFullScan { .. } => {
                self.queue.push(AppEvent::Chat(ChatEvent::Deferred {
                    reason: reason.to_string(),
                }));
            }
            PendingAiIntent::Report { .. } => {
                self.queue.push(AppEvent::Report(ReportEvent::Deferred {
                    reason: reason.to_string(),
                }));
            }
        }
        true
    }

    /// Re-evaluate the parked AI request after every prerequisite settles.
    pub(super) fn resume_pending_intent(&mut self) {
        let Some(intent) = self.pending_intent.clone() else {
            self.snapshot.ai.pending_intent = None;
            return;
        };
        if self.terminating {
            return;
        }
        match crate::domain::ai_intent::evaluate(&intent, self.readiness()) {
            IntentAction::Run => {
                if self.ensure_pending_intent_scan(&intent) {
                    return;
                }
                self.pending_intent = None;
                self.snapshot.ai.pending_intent = None;
                self.snapshot.ai.preparation_error = None;
                match intent {
                    PendingAiIntent::Chat { prompt }
                    | PendingAiIntent::AfterFullScan { prompt } => {
                        if let Some(message) =
                            dropped_request_text(&self.begin_chat_turn(prompt, None, false))
                        {
                            // A resumed turn can still be refused (a dead
                            // chat worker, exhausted identities); emitting
                            // the failure keeps the request from vanishing
                            // without any event.
                            self.snapshot.ai.preparation_error = Some(message.clone());
                            self.queue.push(AppEvent::Chat(ChatEvent::Failed {
                                message,
                                refused: false,
                            }));
                        }
                    }
                    PendingAiIntent::Report { force_refresh } => {
                        if let Some(message) =
                            dropped_request_text(&self.begin_report(force_refresh))
                        {
                            // Same class as the report's vanished scan
                            // prerequisite: the host saw "Deferred" and then
                            // nothing. Fail loudly instead.
                            self.snapshot.ai.preparation_error = Some(message.clone());
                            self.queue
                                .push(AppEvent::Report(ReportEvent::Failed { message }));
                        }
                    }
                }
            }
            IntentAction::Wait { .. } => {}
            IntentAction::RefreshProviders => {
                self.snapshot.ai.preparation_error = None;
                // A probe that cannot even be queued would otherwise be
                // retried on every drain forever, so it ends the parked
                // request instead of spinning.
                if !self.request_provider_status().is_accepted() {
                    self.finish_deferred_work(Some(
                        "Native AI provider discovery is unavailable".into(),
                    ));
                }
            }
            IntentAction::Fail { reason } => self.finish_deferred_work(Some(reason)),
        }
    }

    pub(super) fn park_intent(
        &mut self,
        intent: &PendingAiIntent,
        reason: &str,
    ) -> DispatchOutcome {
        // A message already waiting would otherwise be replaced without an
        // answer or a terminal event. Ask the user to wait or cancel it.
        if intent.is_chat()
            && self
                .pending_intent
                .as_ref()
                .is_some_and(PendingAiIntent::is_chat)
        {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "a message is already waiting to be sent".to_string(),
            });
        }
        if let Some(previous) = self.pending_intent.replace(intent.clone())
            && std::mem::discriminant(&previous) != std::mem::discriminant(intent)
        {
            match previous {
                PendingAiIntent::Chat { .. } | PendingAiIntent::AfterFullScan { .. } => {
                    self.queue.push(AppEvent::Chat(ChatEvent::Cancelled));
                }
                PendingAiIntent::Report { .. } => {
                    self.queue.push(AppEvent::Report(ReportEvent::Cancelled));
                }
            }
        }
        self.snapshot.ai.pending_intent = Some(intent.clone());
        self.snapshot.ai.preparation_error = None;
        match *intent {
            PendingAiIntent::Chat { .. } | PendingAiIntent::AfterFullScan { .. } => {
                self.queue.push(AppEvent::Chat(ChatEvent::Deferred {
                    reason: reason.to_string(),
                }));
            }
            PendingAiIntent::Report { .. } => {
                self.queue.push(AppEvent::Report(ReportEvent::Deferred {
                    reason: reason.to_string(),
                }));
            }
        }
        DispatchOutcome::accepted()
    }

    /// Why no provider is ready, as the user should hear it: a sign-in
    /// requirement names the CLI and the way out; otherwise the generic
    /// "set up a provider". Takes `&mut self` because the no-status-yet arm
    /// kicks a fresh status probe; see `provider_not_ready` for the event.
    fn provider_not_ready_reason(&mut self, verb: &str) -> RejectReason {
        let preference = parse_provider_preference(&self.snapshot.settings.preferred_ai_provider);
        let requirement = self
            .snapshot
            .provider_status
            .as_ref()
            .and_then(|status| sign_in_requirement(preference, status));
        if requirement.is_none() && self.snapshot.provider_status.is_none() {
            // No status yet. While a probe is in flight the providers are
            // being checked; after a probe ERROR nothing re-probes on its
            // own, so this dispatch kicks a fresh one instead of letting
            // "try again in a moment" repeat forever (the chat/report gates
            // already re-probe via their Refresh arm).
            if !self.snapshot.provider_loading {
                let _ = self.request_provider_status();
                return RejectReason::NotReady {
                    detail: format!(
                        "AI providers could not be checked — try {verb} again in a moment"
                    ),
                };
            }
            return RejectReason::NotReady {
                detail: format!("Checking AI providers — try {verb} again in a moment"),
            };
        }
        RejectReason::NotReady {
            detail: requirement.map_or_else(
                || format!("Set up an available AI provider before {verb}"),
                |requirement| requirement.refusal(verb),
            ),
        }
    }

    /// As `provider_not_ready_reason`, and a user action always deserves the
    /// typed prompt: the requirement is raised even if it was raised before.
    pub(super) fn provider_not_ready(&mut self, verb: &str) -> RejectReason {
        let preference = parse_provider_preference(&self.snapshot.settings.preferred_ai_provider);
        if let Some(requirement) = self
            .snapshot
            .provider_status
            .as_ref()
            .and_then(|status| sign_in_requirement(preference, status))
        {
            self.raise_sign_in_required(requirement);
        }
        self.provider_not_ready_reason(verb)
    }

    fn raise_sign_in_required(&mut self, requirement: SignInRequirement) {
        self.last_sign_in_requirement = Some(requirement);
        self.queue
            .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                SubscriptionEvent::SignInRequired {
                    provider: requirement.provider,
                    obstacle: requirement.obstacle,
                    reason: requirement.reason,
                },
            ))));
    }

    /// Read both subscription CLIs' accounts off a fresh provider status, so
    /// Settings never says "Not checked", and announce a changed sign-in
    /// requirement.
    pub(super) fn project_subscription_accounts(
        &mut self,
        status: &AIProviderStatus,
        preference: AIProviderPreference,
    ) {
        for row in &status.providers {
            let Some(account_status) = account_from_row(row) else {
                continue;
            };
            let account = self
                .snapshot
                .provider_setup
                .accounts
                .entry(subscription_key(account_status.provider))
                .or_default();
            if !account_projection_allowed(account) {
                continue;
            }
            if account_status.signed_in() {
                account.error = None;
            }
            account.status = Some(account_status);
        }
        let requirement = sign_in_requirement(preference, status);
        self.snapshot.provider_setup.sign_in_required = requirement;
        if requirement != self.last_sign_in_requirement {
            self.last_sign_in_requirement = requirement;
            if let Some(requirement) = requirement {
                self.raise_sign_in_required(requirement);
            }
        }
    }

    /// The cheap startup check: probe only the two CLIs.
    pub(super) fn request_subscription_accounts(&mut self) -> DispatchOutcome {
        let Some(runtime) = self.workers.provider.as_ref() else {
            return DispatchOutcome::Rejected(self.provider_unavailable());
        };
        if self.subscription_accounts_request.is_some() {
            return DispatchOutcome::Ignored {
                detail: "a subscription account check is already running",
            };
        }
        match runtime.request_subscription_probes() {
            Ok(reply) => {
                let Some(request) = self.requests.issue() else {
                    return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
                };
                self.subscription_accounts_request = Some(request);
                self.replies
                    .register(WorkerKind::Provider, request, reply, move |result| {
                        Internal::SubscriptionAccounts {
                            request,
                            probes: result.map_err(failure_text),
                        }
                    });
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Provider,
                detail: error.to_string(),
            }),
        }
    }

    /// The CLI-only probe answered: fill the account rows (never over an
    /// operation in flight).
    pub(super) fn apply_subscription_probes(&mut self, probes: &SubscriptionProbes) {
        for (provider, snapshot) in [
            (SubscriptionAuthProvider::Codex, &probes.codex),
            (SubscriptionAuthProvider::ClaudeCode, &probes.claude),
        ] {
            let account = self
                .snapshot
                .provider_setup
                .accounts
                .entry(subscription_key(provider))
                .or_default();
            if !account_projection_allowed(account) {
                continue;
            }
            let status = auth_status_from_probe(provider, snapshot);
            if status.signed_in() {
                account.error = None;
            }
            account.status = Some(status);
        }
        self.queue.mark_changes(crate::SnapshotChanges::PROVIDERS);
    }

    pub(super) fn provider_status(&self) -> Option<&AIProviderStatus> {
        self.snapshot
            .provider_status
            .as_ref()
            .filter(|status| status.active_provider != AIProvider::None)
    }

    // ---- chat -------------------------------------------------------------

    pub(super) fn chat_send(&mut self, prompt: &str) -> DispatchOutcome {
        if let Some(request) = self.snapshot.ai.chat.full_scan_request.clone() {
            return match crate::domain::ai_intent::full_scan_answer(prompt) {
                Some(approve) => self.answer_full_scan(&request, approve),
                None => DispatchOutcome::Rejected(RejectReason::Busy {
                    detail: "Please answer the Full Scan request with Yes or No first.".into(),
                }),
            };
        }
        if matches!(
            self.pending_intent,
            Some(PendingAiIntent::AfterFullScan { .. })
        ) {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "The original question is waiting for the Full Scan.".into(),
            });
        }
        if self.snapshot.ai.workflow.as_ref().is_some_and(|plan| {
            !plan.phase.finished() && plan.phase != crate::domain::workflow::Phase::AtControl
        }) {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "Finish or stop your current plan before asking another question.".into(),
            });
        }
        if !self.snapshot.ai.summary_only && crate::domain::workflow::requests_plan(prompt) {
            return self.prepare_workflow(prompt);
        }
        let prompt = prompt.trim().to_string();
        if prompt.is_empty() {
            return DispatchOutcome::Ignored {
                detail: "an empty prompt is not a question",
            };
        }
        if self.chat_consent.is_some() || self.chat_policy_write.is_some() {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "answer the cloud-fallback prompt before sending another message"
                    .to_string(),
            });
        }
        if self.chat_pending.is_some() {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "a chat turn is already streaming".to_string(),
            });
        }
        if self.workers.chat.is_none() {
            return DispatchOutcome::Rejected(unavailable("chat", self.workers.ai_error("chat")));
        }
        match PendingAiProviderGate::evaluate(
            self.snapshot.settings.ai_enabled,
            self.snapshot.provider_loading,
            self.snapshot.provider_status.as_ref(),
        ) {
            PendingAiProviderGate::Ready => {}
            PendingAiProviderGate::Waiting => {
                return self.park_intent(
                    &PendingAiIntent::Chat { prompt },
                    "Checking AI providers before continuing…",
                );
            }
            PendingAiProviderGate::Refresh => {
                let _ = self.request_provider_status();
                return self.park_intent(
                    &PendingAiIntent::Chat { prompt },
                    "Checking AI providers before continuing…",
                );
            }
            PendingAiProviderGate::Disabled => {
                return DispatchOutcome::Rejected(RejectReason::NotReady {
                    detail: "Enable AI insights in Settings before sending".to_string(),
                });
            }
            PendingAiProviderGate::Unavailable => {
                let reason = self.provider_not_ready("sending");
                return DispatchOutcome::Rejected(reason);
            }
        }
        // A question about *this* PC needs evidence. A general Windows
        // question does not justify running diagnostics on the user's machine.
        if !self.snapshot.ai.summary_only
            && requires_scan_data(&prompt)
            && (self.scan.snapshot().results.is_empty()
                || self.scan.is_busy()
                || self.issues.pending().is_some())
        {
            let scan_busy = self.scan.is_busy() || self.issues.pending().is_some();
            let outcome = self.park_intent(
                &PendingAiIntent::Chat {
                    prompt: prompt.clone(),
                },
                if scan_busy {
                    "Waiting for the active scan before asking the AI assistant…"
                } else {
                    "Running a Quick Scan before asking the AI assistant…"
                },
            );
            if !scan_busy {
                let _ = self.start_ai_prerequisite();
            }
            return outcome;
        }
        self.begin_chat_turn(prompt, None, false)
    }

    pub(super) fn begin_chat_turn(
        &mut self,
        prompt: String,
        assessment: Option<String>,
        planning: bool,
    ) -> DispatchOutcome {
        let Some(status) = self.provider_status().cloned() else {
            let reason = self.provider_not_ready("sending");
            return DispatchOutcome::Rejected(reason);
        };
        let preference = parse_provider_preference(&self.snapshot.settings.preferred_ai_provider);
        let Some(turn) = self.chat_turns.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let Some(mut attempt) =
            ChatAttempt::plan(turn.get(), prompt, preference, status.availability())
        else {
            let reason = self.provider_not_ready("sending");
            return DispatchOutcome::Rejected(reason);
        };
        let work = if planning {
            super::review::Work::Workflow(attempt.prompt.clone())
        } else {
            super::review::Work::Chat(attempt.prompt.clone())
        };
        if let Some(outcome) = self.review_request(work, attempt.current_provider) {
            return outcome;
        }
        // The prompt and the tool evidence are captured once, when the turn
        // is first sent (domain/consent.rs): every fallback retry answers
        // the same question against the same evidence.
        if planning {
            let menu = match crate::domain::workflow::menu::Menu::new(
                &self.snapshot.catalog,
                &self.snapshot.remediations,
                &attempt.prompt,
                wfdiag_native_ai_provider::compat_caps(attempt.current_provider)
                    .context_budget_chars,
            ) {
                Ok(menu) => menu,
                Err(detail) => return DispatchOutcome::Rejected(RejectReason::Invalid { detail }),
            };
            self.workflow.reply = None;
            attempt.preference = parse_provider_preference(&attempt.current_provider.to_string());
            attempt.evidence = ChatToolSnapshot {
                planning: Some(Arc::new(menu)),
                ..ChatToolSnapshot::default()
            };
        } else if self.snapshot.ai.summary_only {
            attempt.preference = parse_provider_preference(&attempt.current_provider.to_string());
            attempt.evidence = ChatToolSnapshot {
                mode: crate::ports::chat_tools::EvidenceMode::SummaryOnly,
                reviewed_assessment: assessment,
                ..ChatToolSnapshot::default()
            };
        } else {
            attempt.evidence = self.chat_tool_snapshot();
        }
        self.classify_local_endpoints(&mut attempt);
        self.chat_turn = Some(turn);
        self.scan_question = attempt
            .evidence
            .scan
            .as_ref()
            .filter(|scan| scan.scan_kind != wfdiag_native_diagnostics::ScanKind::Full)
            .map(|_| (turn, attempt.prompt.clone()));
        self.snapshot.ai.chat = crate::snapshot_ai::ChatSnapshot {
            source: attempt
                .evidence
                .scan
                .as_ref()
                .and_then(|_| self.scan_source()),
            ..Default::default()
        };
        if self.dispatch_chat_attempt(None, attempt) {
            DispatchOutcome::accepted()
        } else {
            DispatchOutcome::Rejected(unavailable("chat", self.workers.ai_error("chat")))
        }
    }

    fn dispatch_chat_attempt(&mut self, previous: Option<RequestId>, attempt: ChatAttempt) -> bool {
        let Some(runtime) = self.workers.chat.as_ref() else {
            return false;
        };
        let Some(request) = self.requests.issue() else {
            return false;
        };
        let provider = attempt.current_provider;
        let route = wfdiag_native_ai_chat::ChatRoute {
            provider,
            targets: attempt.availability.targets,
            fallback_from: attempt.fallback_from(),
            allow_fallback: attempt.allows_fallback(),
        };
        let evidence = attempt.evidence.clone();
        let queued = previous.map_or_else(
            || {
                runtime.send_attempt(
                    request.get(),
                    attempt.prompt.clone(),
                    route,
                    evidence.clone(),
                )
            },
            |previous| {
                runtime.retry_attempt(
                    previous.get(),
                    request.get(),
                    attempt.prompt.clone(),
                    route,
                    evidence.clone(),
                )
            },
        );
        if !queued {
            return false;
        }
        self.chat_pending = Some(request);
        self.chat_attempt = Some(attempt);
        self.chat_consent = None;
        self.snapshot.ai.chat.streaming = true;
        self.snapshot.ai.chat.provider = Some(provider.to_string());
        self.snapshot.ai.chat.error = None;
        self.snapshot.ai.chat.cloud_fallback = None;
        self.queue.push(AppEvent::Chat(ChatEvent::Started {
            provider: provider.to_string(),
        }));
        true
    }

    pub(super) fn chat_cancel(&mut self) -> DispatchOutcome {
        let dismiss =
            self.snapshot.ai.chat.full_scan_request.is_some() && self.chat_pending.is_none();
        self.retire_scan_offer();
        if dismiss {
            return DispatchOutcome::accepted();
        }
        if self.retire_chat_review() {
            return DispatchOutcome::accepted();
        }
        if let Some(write) = self.chat_policy_write.take() {
            self.finish_chat_cancelled();
            drop(write);
            return DispatchOutcome::accepted();
        }
        if self.chat_consent.take().is_some() {
            self.finish_chat_cancelled();
            return DispatchOutcome::accepted();
        }
        if self
            .pending_intent
            .as_ref()
            .is_some_and(PendingAiIntent::is_chat)
        {
            self.pending_intent = None;
            self.snapshot.ai.pending_intent = None;
            self.snapshot.ai.preparation_error = None;
            self.queue.push(AppEvent::Chat(ChatEvent::Cancelled));
            return DispatchOutcome::accepted();
        }
        if self.chat_pending.is_none() {
            return DispatchOutcome::Ignored {
                detail: "no chat turn is streaming",
            };
        }
        let cancelled = self
            .workers
            .chat
            .as_ref()
            .is_some_and(wfdiag_native_ai_chat::NativeChatRuntime::cancel);
        if cancelled {
            DispatchOutcome::accepted()
        } else {
            self.finish_chat_cancelled();
            DispatchOutcome::accepted()
        }
    }

    pub(super) fn chat_reset(&mut self) -> DispatchOutcome {
        let Some(runtime) = self.workers.chat.as_ref() else {
            return DispatchOutcome::Rejected(unavailable("chat", self.workers.ai_error("chat")));
        };
        if !runtime.new_session() {
            return DispatchOutcome::Rejected(unavailable("chat", self.workers.ai_error("chat")));
        }
        self.retire_chat_review();
        self.clear_workflow();
        self.retire_scan_offer();
        self.chat_pending = None;
        self.chat_attempt = None;
        self.chat_consent = None;
        self.snapshot.ai.summary_only = false;
        self.chat_policy_write = None;
        if self
            .pending_intent
            .as_ref()
            .is_some_and(PendingAiIntent::is_chat)
        {
            self.pending_intent = None;
            self.snapshot.ai.pending_intent = None;
            self.snapshot.ai.preparation_error = None;
        }
        self.snapshot.ai.chat = crate::snapshot_ai::ChatSnapshot::default();
        self.queue.push(AppEvent::Chat(ChatEvent::SessionReset));
        DispatchOutcome::accepted()
    }

    /// A consent applies to one retry under the previously shown route.
    /// A new policy chosen in Settings takes precedence over an old prompt.
    pub(super) fn retire_cloud_retry(&mut self) {
        if self.chat_consent.is_some() || self.chat_policy_write.is_some() {
            self.chat_policy_write = None;
            self.finish_chat_cancelled();
        }
    }

    pub(super) fn cloud_fallback_decision(&mut self, allow: bool) -> DispatchOutcome {
        if self.chat_consent.is_some()
            && (self.provider_preference_request.is_some() || !self.settings_requests.is_empty())
        {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "Wait for the current settings change before answering.".into(),
            });
        }
        let Some(consent) = self.chat_consent.take() else {
            return DispatchOutcome::Ignored {
                detail: "no cloud-fallback prompt is open",
            };
        };
        let answer = ConsentAnswer::from_allow(allow);
        let policy = answer.policy();
        // The answer is applied to the turn only once the preference write
        // lands: a failed write must re-arm the prompt, not silently lose the
        // message the user is waiting for.
        let outcome = self.settings_update(SettingsUpdate::CloudFallbackPolicy(policy));
        match outcome {
            DispatchOutcome::Accepted {
                request: Some(request),
            } => {
                self.snapshot.ai.chat.cloud_fallback = Some(CloudFallbackPrompt {
                    candidate: consent.candidate.to_string(),
                    reason: consent.reason.clone(),
                    saving: true,
                });
                self.chat_policy_write = Some((request, PendingPolicyWrite { policy, consent }));
                DispatchOutcome::accepted_request(request)
            }
            other => {
                self.chat_consent = Some(consent);
                other
            }
        }
    }

    /// Apply a completed cloud-fallback preference write.
    pub(super) fn resolve_cloud_fallback_write(
        &mut self,
        request: RequestId,
        persisted: Result<wfdiag_native_settings::CloudFallbackPolicy, ()>,
    ) {
        let Some((pending_request, pending)) = self.chat_policy_write.take() else {
            return;
        };
        if pending_request != request {
            self.chat_policy_write = Some((pending_request, pending));
            return;
        }
        match apply_policy_write(pending, persisted) {
            PolicyWriteOutcome::Continue(consent) => {
                let PendingConsent {
                    mut attempt,
                    candidate,
                    ..
                } = *consent;
                attempt.advance_to(candidate);
                let previous = self.chat_pending;
                self.snapshot.ai.chat.cloud_fallback = None;
                if !self.dispatch_chat_attempt(previous, attempt) {
                    self.finish_chat_failure("The native AI chat queue is unavailable".to_string());
                }
            }
            PolicyWriteOutcome::Refuse { message, .. } => {
                self.snapshot.ai.chat.cloud_fallback = None;
                self.finish_chat_failure(message);
            }
            PolicyWriteOutcome::Reprompt(consent) => {
                let consent = *consent;
                self.snapshot.ai.chat.cloud_fallback = Some(CloudFallbackPrompt {
                    candidate: consent.candidate.to_string(),
                    reason: consent.reason.clone(),
                    saving: false,
                });
                self.queue
                    .push(AppEvent::Chat(ChatEvent::CloudFallbackRequired {
                        candidate: consent.candidate.to_string(),
                        reason: consent.reason.clone(),
                    }));
                self.chat_consent = Some(consent);
            }
        }
    }

    pub(super) fn finish_chat_failure(&mut self, message: String) {
        self.finish_chat_error(message, false);
    }

    fn finish_chat_error(&mut self, message: String, refused: bool) {
        self.workflow.reply = None;
        self.retire_scan_offer();
        self.chat_pending = None;
        self.chat_attempt = None;
        self.chat_consent = None;
        self.snapshot.ai.chat.streaming = false;
        self.snapshot.ai.chat.cloud_fallback = None;
        self.snapshot.ai.chat.error = Some(message.clone());
        self.snapshot.ai.chat.finish_reason =
            Some(if refused { "refusal" } else { "error" }.into());
        self.queue
            .push(AppEvent::Chat(ChatEvent::Failed { message, refused }));
    }

    fn finish_chat_cancelled(&mut self) {
        self.workflow.reply = None;
        self.retire_scan_offer();
        self.chat_pending = None;
        self.chat_attempt = None;
        self.chat_consent = None;
        self.snapshot.ai.chat.streaming = false;
        self.snapshot.ai.chat.cloud_fallback = None;
        self.snapshot.ai.chat.finish_reason = Some("cancelled".to_string());
        self.queue.push(AppEvent::Chat(ChatEvent::Cancelled));
    }

    /// Capture everything one turn may read, once.
    /// Read-only reference for the local evidence view. Apply the same
    /// committed-generation guard as the provider's tool snapshot.
    #[must_use]
    pub fn scan_source(&self) -> Option<crate::snapshot_ai::ScanSource> {
        if !self.findings_current() {
            return None;
        }
        let scan = self.scan.committed_snapshot();
        let session = scan.effective_session_id()?;
        let rechecked = self
            .snapshot
            .guidance
            .current
            .as_ref()
            .filter(|case| case.session_id == session)
            .and_then(|case| case.rechecks.last())
            .map(|check| check.at);
        Some(crate::snapshot_ai::ScanSource {
            scanned: scan.captured_at?,
            rechecked,
            results: scan.results.len(),
        })
    }

    fn chat_tool_snapshot(&self) -> ChatToolSnapshot {
        let architecture = self.snapshot.architecture.as_ref().map_or_else(
            || "Unknown".to_string(),
            |arch| arch.emulation_status.clone(),
        );
        let identity = self.host_identity();
        let system_overview = Some(format!(
            "Computer name: {}\nOperating system: {}\nArchitecture: {architecture}\nElevated: {}",
            identity.computer_name,
            identity.os_version,
            if identity.is_admin { "yes" } else { "no" }
        ));
        // A general question can arrive while a replacement is streaming
        // or its issues are still pending. Never pair those rows with the
        // previous verdicts. A general turn needs no scan in that window.
        let committed = self
            .findings_current()
            .then(|| self.scan.committed_snapshot());
        let chat_scan = committed.and_then(|scan| {
            Some(ChatScanSnapshot {
                session_id: scan.effective_session_id()?,
                age_minutes: scan.captured_at.and_then(|at| {
                    let seconds = self.ports.environment.now().secs.checked_sub(at.secs)?;
                    u64::try_from(seconds).ok().map(|elapsed| elapsed / 60)
                }),
                scan_kind: scan
                    .scan_kind
                    .unwrap_or(wfdiag_native_diagnostics::ScanKind::Targeted),
                selected_tasks: if scan.task_ids.is_empty() {
                    scan.results.iter().map(|row| row.task_id.clone()).collect()
                } else {
                    scan.task_ids.clone()
                },
                results: scan.results.clone(),
                running: false,
            })
        });
        let current_history_scan = committed.and_then(|scan| {
            let captured_at = scan.captured_at?;
            let session = chat_scan.as_ref()?;
            (!scan.results.is_empty()).then(|| {
                build_scan_record(
                    session.session_id.clone(),
                    &identity,
                    &scan.results,
                    scan.duration_ms,
                    scan_kind_history_tag(session.scan_kind).to_string(),
                    captured_at,
                )
            })
        });
        ChatToolSnapshot {
            mode: crate::ports::chat_tools::EvidenceMode::Diagnostic,
            reviewed_assessment: None,
            planning: None,
            system_overview,
            scan: chat_scan,
            current_history_scan,
            issues: committed.map_or_else(Vec::new, |_| self.snapshot.issues.clone()),
            history: self.snapshot.history.summaries.clone(),
            live_stats: self
                .snapshot
                .monitor
                .latest
                .as_ref()
                .filter(|_| {
                    self.workers.monitor.is_some()
                        && !self.snapshot.monitor.paused
                        && self.sampling_permitted()
                })
                .cloned(),
            remediations: self.snapshot.remediations.clone(),
            network_grounding_enabled: self.snapshot.settings.network_grounding_enabled,
            network_tests_enabled: self.snapshot.settings.network_tests_enabled,
            assistant_may_run_safe_fixes: self.snapshot.settings.assistant_may_run_safe_fixes,
        }
    }

    fn host_identity(&self) -> SystemInfo {
        self.snapshot
            .system_info
            .clone()
            .unwrap_or_else(|| SystemInfo {
                computer_name: "Unknown".to_string(),
                os_version: "Unknown".to_string(),
                is_admin: false,
            })
    }

    // ---- report ----------------------------------------------------------

    pub(super) fn generate_report(&mut self, force_refresh: bool) -> DispatchOutcome {
        if self.report_pending.is_some() {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "a report is already being generated".to_string(),
            });
        }
        match PendingAiProviderGate::evaluate(
            self.snapshot.settings.ai_enabled,
            self.snapshot.provider_loading,
            self.snapshot.provider_status.as_ref(),
        ) {
            PendingAiProviderGate::Ready => {}
            PendingAiProviderGate::Waiting => {
                return self.park_intent(
                    &PendingAiIntent::Report { force_refresh },
                    "Checking AI providers before continuing…",
                );
            }
            PendingAiProviderGate::Refresh => {
                let _ = self.request_provider_status();
                return self.park_intent(
                    &PendingAiIntent::Report { force_refresh },
                    "Checking AI providers before continuing…",
                );
            }
            PendingAiProviderGate::Disabled => {
                return DispatchOutcome::Rejected(RejectReason::NotReady {
                    detail: "Enable AI insights in Settings before generating a report".to_string(),
                });
            }
            PendingAiProviderGate::Unavailable => {
                let reason = self.provider_not_ready("generating");
                return DispatchOutcome::Rejected(reason);
            }
        }
        // Lazy start: the runtime is only built once the gate has accepted,
        // so a first request with AI disabled never leaves a resident report
        // runtime behind (every sibling domain gates first).
        self.workers
            .ensure_optional("report", &self.ports, &self.settings_service, &self.queue);
        if self.workers.report.is_none() {
            return DispatchOutcome::Rejected(unavailable(
                "report",
                self.workers.ai_error("report"),
            ));
        }
        if self.scan.snapshot().results.is_empty()
            || self.scan.is_busy()
            || self.issues.pending().is_some()
        {
            let scan_busy = self.scan.is_busy() || self.issues.pending().is_some();
            let outcome = self.park_intent(
                &PendingAiIntent::Report { force_refresh },
                if scan_busy {
                    "Waiting for the active scan before generating the AI report…"
                } else {
                    "Running a Quick Scan before generating the AI report…"
                },
            );
            if !scan_busy {
                let _ = self.start_ai_prerequisite();
            }
            return outcome;
        }
        self.begin_report(force_refresh)
    }

    fn effective_ai_provider(&self, status: &AIProviderStatus) -> AIProvider {
        let explicit = parse_provider_preference(&self.snapshot.settings.preferred_ai_provider);
        match explicit {
            AIProviderPreference::CodexCli => AIProvider::CodexCli,
            AIProviderPreference::ClaudeCode => AIProvider::ClaudeCode,
            AIProviderPreference::OpenAI => AIProvider::OpenAI,
            AIProviderPreference::ChatGPT => AIProvider::ChatGPT,
            AIProviderPreference::Anthropic => AIProvider::Anthropic,
            AIProviderPreference::Gemini => AIProvider::Gemini,
            AIProviderPreference::DeepSeek => AIProvider::DeepSeek,
            AIProviderPreference::CustomOpenAI => AIProvider::CustomOpenAI,
            AIProviderPreference::Ollama => AIProvider::Ollama,
            AIProviderPreference::FoundryLocal => AIProvider::FoundryLocal,
            AIProviderPreference::AionInstruct => AIProvider::AionInstruct,
            AIProviderPreference::PhiSilica => AIProvider::PhiSilica,
            AIProviderPreference::Auto => status.active_provider,
        }
    }

    pub(super) fn begin_report(&mut self, force_refresh: bool) -> DispatchOutcome {
        if let Err(reason) = self.require_current_findings() {
            return DispatchOutcome::Rejected(reason);
        }
        let Some(status) = self.provider_status().cloned() else {
            let reason = self.provider_not_ready("generating");
            return DispatchOutcome::Rejected(reason);
        };
        self.workers
            .ensure_optional("report", &self.ports, &self.settings_service, &self.queue);
        if self.workers.report.is_none() {
            return DispatchOutcome::Rejected(unavailable(
                "report",
                self.workers.ai_error("report"),
            ));
        }
        let Some(session_id) = self.scan.snapshot().effective_session_id() else {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Run a scan before generating a report".to_string(),
            });
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let provider = self.effective_ai_provider(&status);
        let preference = parse_provider_preference(&self.snapshot.settings.preferred_ai_provider);
        let actual = wide_workload_provider(
            preference,
            provider,
            status.availability(),
            wfdiag_native_phi::retail_context_budget_chars(),
        );
        if let Some(outcome) =
            self.review_request(super::review::Work::Report(force_refresh), actual)
        {
            return outcome;
        }
        let generation = ReportGeneration {
            scan: ReportScan {
                session_id: session_id.clone(),
                results: self.scan.snapshot().evidence(),
                issues: self.snapshot.issues.clone().into(),
            },
            provider: actual,
            fallback_from: (actual != provider).then_some(provider),
            availability: status.availability(),
            comparison: None,
            force_refresh,
        };
        self.report_pending = Some(request);
        self.snapshot.ai.report = crate::snapshot_ai::ReportSnapshot {
            generating: true,
            source_session_id: Some(session_id),
            // Attribution from dispatch, not from the first Ack: a failure
            // before streaming must still say which provider failed
            // (R4-F4-3).
            provider: Some(actual.to_string()),
            ..crate::snapshot_ai::ReportSnapshot::default()
        };
        // The "Changed since last scan" section needs the newest stored scan.
        // Resolving it here keeps the report worker free of history I/O, and a
        // baseline that cannot be resolved is a soft failure: the report is
        // still worth generating without it.
        if !self.request_report_baseline(request, &generation) {
            self.start_report_generation(request, generation, None);
        }
        DispatchOutcome::accepted_request(request)
    }

    fn request_report_baseline(
        &mut self,
        request: RequestId,
        generation: &ReportGeneration,
    ) -> bool {
        let Some(history) = self.workers.history.as_ref().map(Arc::clone) else {
            return false;
        };
        let identity = self.host_identity();
        let scan = self.scan.snapshot();
        let Some(captured_at) = scan.captured_at else {
            return false;
        };
        let record = build_scan_record(
            generation.scan.session_id.clone(),
            &identity,
            &scan.results,
            scan.duration_ms,
            scan.scan_kind
                .map_or("Diagnostic Scan", scan_kind_history_tag)
                .to_string(),
            captured_at,
        );
        let Ok(reply) = history.request_compare_current_to_latest(Arc::new(record)) else {
            return false;
        };
        let generation = generation.clone();
        self.replies.register(
            crate::command::WorkerKind::History,
            request,
            reply,
            move |result| Internal::ReportBaseline {
                request,
                generation: Box::new(generation),
                comparison: match result {
                    Ok(Ok(comparison)) => comparison.map(Box::new),
                    _ => None,
                },
            },
        );
        true
    }

    pub(super) fn start_report_generation(
        &mut self,
        request: RequestId,
        mut generation: ReportGeneration,
        comparison: Option<ComparisonResult>,
    ) {
        if self.report_pending != Some(request) {
            return;
        }
        generation.comparison = comparison;
        let queued = self
            .workers
            .report
            .as_ref()
            .is_some_and(|runtime| runtime.generate(request.get(), generation));
        if !queued {
            self.report_pending = None;
            self.snapshot.ai.report.generating = false;
            let message = "The native report queue is unavailable".to_string();
            self.snapshot.ai.report.error = Some(message.clone());
            self.queue
                .push(AppEvent::Report(ReportEvent::Failed { message }));
        }
    }

    pub(super) fn cancel_report(&mut self) -> DispatchOutcome {
        if self.retire_review(|work| matches!(work, super::review::Work::Report(_))) {
            return DispatchOutcome::accepted();
        }
        if self
            .pending_intent
            .as_ref()
            .is_some_and(PendingAiIntent::is_report)
        {
            self.pending_intent = None;
            self.snapshot.ai.pending_intent = None;
            self.snapshot.ai.preparation_error = None;
            self.queue.push(AppEvent::Report(ReportEvent::Cancelled));
            return DispatchOutcome::accepted();
        }
        let Some(request) = self.report_pending else {
            return DispatchOutcome::Ignored {
                detail: "no report is being generated",
            };
        };
        let cancelled = self
            .workers
            .report
            .as_ref()
            .is_some_and(|runtime| runtime.cancel(request.get()));
        if !cancelled {
            self.report_pending = None;
            self.snapshot.ai.report.generating = false;
            self.queue.push(AppEvent::Report(ReportEvent::Cancelled));
        }
        DispatchOutcome::accepted()
    }

    // ---- analysis, prioritisation, fix plan ------------------------------

    fn analysis_route(&mut self) -> Result<AnalysisRoute, RejectReason> {
        let Some(status) = self.provider_status() else {
            return Err(self.provider_not_ready_reason("interpreting"));
        };
        let preference = parse_provider_preference(&self.snapshot.settings.preferred_ai_provider);
        let active = self.effective_ai_provider(status);
        let provider = wide_workload_provider(
            preference,
            active,
            status.availability(),
            wfdiag_native_phi::retail_context_budget_chars(),
        );
        Ok(AnalysisRoute {
            preference,
            provider,
            availability: status.availability(),
            fallback_from: (provider != active).then_some(active),
        })
    }

    pub(super) fn analyze_diagnostic(
        &mut self,
        task_id: String,
        force_refresh: bool,
    ) -> DispatchOutcome {
        if !self.snapshot.settings.ai_enabled {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Enable AI insights in Settings before interpreting".to_string(),
            });
        }
        if self.analysis_pending.is_some() || self.prioritization_pending.is_some() {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "another one-shot AI analysis is already running".to_string(),
            });
        }
        // A running scan streams rows it may still discard (Stop, failure,
        // an incomplete run). Interpret only committed evidence; the scan's
        // start already retired every earlier interpretation.
        if self.scan.is_busy() {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "Wait for the scan to finish before asking for an interpretation"
                    .to_string(),
            });
        }
        let scan = self.scan.snapshot();
        let Some(result) = scan
            .results
            .iter()
            .find(|result| result.task_id == task_id)
            .cloned()
        else {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Run a diagnostic scan before asking for an interpretation".to_string(),
            });
        };
        let route = match self.analysis_route() {
            Ok(route) => route,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        if let Some(outcome) = self.review_request(
            super::review::Work::Task(task_id.clone(), force_refresh),
            route.provider,
        ) {
            return outcome;
        }
        self.workers
            .ensure_optional("analysis", &self.ports, &self.settings_service, &self.queue);
        let Some(runtime) = self.workers.analysis.as_ref() else {
            return DispatchOutcome::Rejected(unavailable(
                "analysis",
                self.workers.ai_error("analysis"),
            ));
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let task_name = self
            .snapshot
            .catalog
            .iter()
            .find(|task| task.id == task_id)
            .map_or_else(|| task_id.clone(), |task| task.name.clone());
        let generation = DiagnosticAnalysisGeneration {
            session_id: result.session_id.clone(),
            task_id: task_id.clone(),
            task_name,
            diagnostic_result: Arc::clone(&result.result),
            route,
            network_grounding_enabled: self.snapshot.settings.network_grounding_enabled,
            force_refresh,
        };
        if !runtime.generate(request.get(), generation) {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "the native diagnostic AI queue is unavailable".to_string(),
            });
        }
        self.analysis_pending = Some(PendingAnalysis {
            request,
            task_id: task_id.clone(),
        });
        let entry = self.snapshot.ai.analyses.entry(task_id).or_default();
        entry.busy = true;
        entry.error = None;
        DispatchOutcome::accepted_request(request)
    }

    pub(super) fn cancel_analysis(&mut self) -> DispatchOutcome {
        if self.retire_review(|work| {
            matches!(
                work,
                super::review::Work::Task(..) | super::review::Work::Prioritize(_)
            )
        }) {
            return DispatchOutcome::accepted();
        }
        if let Some(pending) = self.analysis_pending.as_ref() {
            let request = pending.request;
            let cancelled = self
                .workers
                .analysis
                .as_ref()
                .is_some_and(|runtime| runtime.cancel(request.get()));
            // The result is already queued (or the worker is gone): the
            // request guard will drop it, so end the request here.
            if !cancelled && let Some(pending) = self.analysis_pending.take() {
                if let Some(entry) = self.snapshot.ai.analyses.get_mut(&pending.task_id) {
                    entry.busy = false;
                }
                self.queue
                    .push(AppEvent::Analysis(AnalysisEvent::Cancelled {
                        task_id: pending.task_id,
                    }));
            }
            return DispatchOutcome::accepted();
        }
        if let Some((request, _)) = self.prioritization_pending {
            let cancelled = self
                .workers
                .analysis
                .as_ref()
                .is_some_and(|runtime| runtime.cancel(request.get()));
            if !cancelled {
                self.prioritization_pending = None;
                self.snapshot.ai.prioritization.busy = false;
                self.queue
                    .push(AppEvent::Prioritization(PrioritizationEvent::Cancelled));
            }
            return DispatchOutcome::accepted();
        }
        DispatchOutcome::Ignored {
            detail: "no analysis is running",
        }
    }

    pub(super) fn prioritize_issues(&mut self, force_refresh: bool) -> DispatchOutcome {
        if let Err(reason) = self.require_current_findings() {
            return DispatchOutcome::Rejected(reason);
        }
        if !self.snapshot.settings.ai_enabled {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Enable AI insights in Settings before prioritizing issues".to_string(),
            });
        }
        if self.analysis_pending.is_some() || self.prioritization_pending.is_some() {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "another one-shot AI analysis is already running".to_string(),
            });
        }
        let Some(session_id) = self.issues.committed_session_id().map(str::to_string) else {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Run a diagnostic scan before prioritizing issues".to_string(),
            });
        };
        let detected: Vec<_> = self
            .snapshot
            .issues
            .iter()
            .filter(|issue| issue.status == IssueStatus::Detected)
            .collect();
        if detected.is_empty() {
            return DispatchOutcome::Ignored {
                detail: "no detected issues need prioritization",
            };
        }
        let issues_data = serde_json::to_string(&detected).unwrap_or_else(|_| "[]".to_string());
        let route = match self.analysis_route() {
            Ok(route) => route,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        if let Some(outcome) = self.review_request(
            super::review::Work::Prioritize(force_refresh),
            route.provider,
        ) {
            return outcome;
        }
        self.workers
            .ensure_optional("analysis", &self.ports, &self.settings_service, &self.queue);
        let Some(runtime) = self.workers.analysis.as_ref() else {
            return DispatchOutcome::Rejected(unavailable(
                "analysis",
                self.workers.ai_error("analysis"),
            ));
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let generation = IssuePrioritizationGeneration {
            session_id,
            issues_data,
            route,
            network_grounding_enabled: self.snapshot.settings.network_grounding_enabled,
            force_refresh,
        };
        if !runtime.prioritize(request.get(), generation) {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "the native AI issue-prioritization queue is unavailable".to_string(),
            });
        }
        self.prioritization_pending = Some((request, self.evidence_generation));
        self.snapshot.ai.prioritization = crate::snapshot_ai::PrioritizationSnapshot {
            busy: true,
            ..crate::snapshot_ai::PrioritizationSnapshot::default()
        };
        DispatchOutcome::accepted_request(request)
    }

    pub(super) fn generate_fix_plan(&mut self) -> DispatchOutcome {
        if !self.snapshot.settings.ai_enabled {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Enable AI insights in Settings before proposing a fix plan".to_string(),
            });
        }
        if self.fix_plan_pending.is_some() {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "a fix plan is already being generated".to_string(),
            });
        }
        let detected: Vec<_> = self
            .snapshot
            .issues
            .iter()
            .filter(|issue| issue.detected && issue.status == IssueStatus::Detected)
            .cloned()
            .collect();
        if detected.is_empty() {
            return DispatchOutcome::Ignored {
                detail: "no detected issues need a fix plan",
            };
        }
        if let Err(reason) = self.require_current_findings() {
            return DispatchOutcome::Rejected(reason);
        }
        let Some(status) = self.provider_status().cloned() else {
            let reason = self.provider_not_ready("proposing a fix plan");
            return DispatchOutcome::Rejected(reason);
        };
        let preference = parse_provider_preference(&self.snapshot.settings.preferred_ai_provider);
        let route: FixPlanRoute =
            initial_fix_plan_route(preference, status.active_provider, status.availability());
        if route.provider == AIProvider::None || !route.availability.contains(route.provider) {
            let reason = self.provider_not_ready("proposing a fix plan");
            return DispatchOutcome::Rejected(reason);
        }
        if let Some(outcome) = self.review_request(super::review::Work::Plan, route.provider) {
            return outcome;
        }
        let snapshot = self.action_snapshot();
        self.workers
            .ensure_optional("fix plan", &self.ports, &self.settings_service, &self.queue);
        let Some(runtime) = self.workers.fix_plan.as_ref() else {
            return DispatchOutcome::Rejected(unavailable(
                "fix plan",
                self.workers.ai_error("fix plan"),
            ));
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let generation = FixPlanGeneration {
            detected_issues: detected,
            route,
            scan_fingerprint: snapshot.scan_fingerprint,
            catalog_fingerprint: snapshot.catalog_fingerprint,
        };
        if !runtime.generate(request.get(), generation) {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "the native AI fix-plan queue is unavailable".to_string(),
            });
        }
        self.fix_plan_pending = Some(request);
        self.snapshot.ai.fix_plan = crate::snapshot_ai::FixPlanSnapshot {
            busy: true,
            ..crate::snapshot_ai::FixPlanSnapshot::default()
        };
        DispatchOutcome::accepted_request(request)
    }

    pub(super) fn cancel_fix_plan(&mut self) -> DispatchOutcome {
        if self.retire_review(|work| matches!(work, super::review::Work::Plan)) {
            return DispatchOutcome::accepted();
        }
        let Some(request) = self.fix_plan_pending else {
            return DispatchOutcome::Ignored {
                detail: "no fix plan is being generated",
            };
        };
        let cancelled = self
            .workers
            .fix_plan
            .as_ref()
            .is_some_and(|runtime| runtime.cancel(request.get()));
        if !cancelled {
            self.fix_plan_pending = None;
            self.snapshot.ai.fix_plan.busy = false;
            self.queue.push(AppEvent::FixPlan(FixPlanEvent::Cancelled));
        }
        DispatchOutcome::accepted()
    }

    // ---- remediation ------------------------------------------------------

    /// The authoritative snapshot every prepare and approve is validated
    /// against. Captured fresh at each boundary, never cached.
    pub(super) fn action_snapshot(&mut self) -> ActionSnapshot {
        // The fingerprint hashes every task output, so re-deriving it at
        // every remediation boundary and issue projection cost O(total
        // output bytes) each time. The value only changes when the committed
        // session or the evidence generation does; memoize against exactly
        // those (2026-09-03 audit).
        let results = &self.scan.committed_snapshot().results;
        let key = (
            self.issues.committed_session_id().map(str::to_string),
            self.evidence_generation.get(),
            self.snapshot.is_admin(),
            results.len(),
        );
        if self
            .action_snapshot_cache
            .as_ref()
            .is_some_and(|(cached, _)| *cached == key)
        {
            return self
                .action_snapshot_cache
                .as_ref()
                .expect("checked above")
                .1
                .clone();
        }
        let snapshot = build_snapshot(
            self.issues.committed_session_id(),
            self.evidence_generation.get(),
            results,
            &self.snapshot.issues,
            self.snapshot.is_admin(),
        );
        self.action_snapshot_cache = Some((key, snapshot.clone()));
        snapshot
    }

    pub(super) fn prepare_remediation(
        &mut self,
        remediation_id: String,
        issue_id: Option<String>,
    ) -> DispatchOutcome {
        self.prepare_remediations(
            vec![ActionRequest {
                remediation_id,
                issue_id,
            }],
            None,
            None,
        )
    }

    /// Stage one preview covering several catalog ids.
    ///
    /// The fingerprints are the caller's: a fix plan names ids against the
    /// evidence and catalog it was generated from, and passing those through
    /// lets the broker refuse a preview whose evidence has since changed.
    /// `None` means "use the fingerprints as of right now", which is what a
    /// single click on a live issue row wants.
    pub(super) fn prepare_remediations(
        &mut self,
        actions: Vec<ActionRequest>,
        expected_scan_fingerprint: Option<String>,
        expected_catalog_fingerprint: Option<String>,
    ) -> DispatchOutcome {
        if actions.is_empty() {
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "no remediation was selected".to_string(),
            });
        }
        if actions.iter().any(|action| action.issue_id.is_some())
            && let Err(reason) = self.require_current_findings()
        {
            return DispatchOutcome::Rejected(reason);
        }
        if self.action_pending.is_some()
            || self.snapshot.processes.busy.is_some()
            || self.snapshot.processes.review.is_some()
        {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "a remediation request is already active".to_string(),
            });
        }
        let snapshot = self.action_snapshot();
        let Some(runtime) = self.workers.actions.as_ref() else {
            return DispatchOutcome::Rejected(unavailable(
                "remediation",
                self.workers.ai_error("remediation"),
            ));
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let input = ActionPrepareInput {
            actions,
            expected_scan_fingerprint: Some(
                expected_scan_fingerprint.unwrap_or_else(|| snapshot.scan_fingerprint.clone()),
            ),
            expected_catalog_fingerprint: Some(
                expected_catalog_fingerprint
                    .unwrap_or_else(|| snapshot.catalog_fingerprint.clone()),
            ),
        };
        if !runtime.prepare(request.get(), input, snapshot) {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "the native remediation preview queue is unavailable".to_string(),
            });
        }
        self.action_pending = Some(request);
        self.action_pending_review = None;
        DispatchOutcome::accepted_request(request)
    }

    pub(super) fn approve_action(
        &mut self,
        proposal_id: &str,
        confirm_repair: bool,
    ) -> DispatchOutcome {
        if self.action_pending.is_some()
            || self.snapshot.processes.busy.is_some()
            || self.snapshot.processes.review.is_some()
        {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "a remediation request is already active".to_string(),
            });
        }
        let (proposal, surface) = if self
            .snapshot
            .actions
            .repair_confirmation
            .as_ref()
            .is_some_and(|proposal| proposal.proposal_id == proposal_id)
        {
            (
                self.snapshot.actions.repair_confirmation.take(),
                ReviewSurface::RepairConfirmation,
            )
        } else if self
            .snapshot
            .actions
            .review
            .as_ref()
            .is_some_and(|proposal| proposal.proposal_id == proposal_id)
        {
            (self.snapshot.actions.review.take(), ReviewSurface::Review)
        } else {
            (None, ReviewSurface::Review)
        };
        let Some(proposal) = proposal else {
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "that action preview is not staged for review".to_string(),
            });
        };
        let approval = if confirm_repair {
            ActionApproval::RepairConfirmed
        } else {
            ActionApproval::Reviewed
        };
        self.submit_approval(proposal, surface, approval)
    }

    /// Hand an owned preview to the broker for approval. On any refusal the
    /// preview goes back to `surface` so the user can still act on it.
    fn submit_approval(
        &mut self,
        proposal: ActionProposal,
        surface: ReviewSurface,
        approval: ActionApproval,
    ) -> DispatchOutcome {
        if proposal
            .actions
            .iter()
            .any(|action| action.issue_id.is_some())
            && let Err(reason) = self.require_current_findings()
        {
            self.restore_review(StagedReview { proposal, surface });
            return DispatchOutcome::Rejected(reason);
        }
        let snapshot = self.action_snapshot();
        if admin_blocked(&proposal, snapshot.is_admin) {
            let review = StagedReview { proposal, surface };
            self.restore_review(review);
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "This action requires administrator rights".to_string(),
            });
        }
        let Some(runtime) = self.workers.actions.as_ref() else {
            let review = StagedReview { proposal, surface };
            self.restore_review(review);
            return DispatchOutcome::Rejected(unavailable(
                "remediation",
                self.workers.ai_error("remediation"),
            ));
        };
        let Some(request) = self.requests.issue() else {
            let review = StagedReview { proposal, surface };
            self.restore_review(review);
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        if !runtime.approve(
            request.get(),
            proposal.proposal_id.clone(),
            snapshot,
            approval,
        ) {
            let review = StagedReview { proposal, surface };
            self.restore_review(review);
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "the native remediation approval queue is unavailable".to_string(),
            });
        }
        self.action_pending = Some(request);
        self.cases.action_source = self
            .snapshot
            .guidance
            .current
            .as_ref()
            .map(|case| (proposal.proposal_id.clone(), Arc::clone(case)));
        self.action_pending_review = Some(StagedReview { proposal, surface });
        DispatchOutcome::accepted_request(request)
    }

    // ---- automation: safe fixes without a review ---------------------------

    /// Run every one-click safe fix for the current projection.
    pub(super) fn run_safe_fixes(&mut self, origin: SafeFixOrigin) -> DispatchOutcome {
        if let Err(reason) = self.require_current_findings() {
            return DispatchOutcome::Rejected(reason);
        }
        if self.automation.active() {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "safe fixes are already running".to_string(),
            });
        }
        if self.action_pending.is_some()
            || self.snapshot.processes.busy.is_some()
            || self.snapshot.processes.review.is_some()
        {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "a remediation request is already active".to_string(),
            });
        }
        let plan = safe_fix_plan(
            &self.snapshot.issues,
            self.snapshot.is_admin(),
            MAX_BATCH_ACTIONS,
        );
        let actions: Vec<ActionRequest> = plan
            .actions()
            .map(|action| ActionRequest {
                remediation_id: action.remediation_id.clone(),
                issue_id: Some(action.issue_id.clone()),
            })
            .collect();
        self.audit_planned(origin, &actions, &plan.deferred);
        self.queue
            .push(AppEvent::Action(ActionEvent::SafeFixesPlanned {
                origin,
                actions: actions.clone(),
                deferred: plan.deferred.clone(),
            }));
        if actions.is_empty() {
            self.queue
                .push(AppEvent::Action(ActionEvent::SafeFixesFinished {
                    origin,
                    runs: 0,
                    succeeded: 0,
                    totals: SafeFixTotals::default(),
                }));
            return DispatchOutcome::Ignored {
                detail: "no detected issue has a one-click safe fix",
            };
        }
        self.automation.start(origin, AutomationMode::Replan);
        self.continue_automation();
        DispatchOutcome::accepted()
    }

    /// Run a decided list of actions (the assistant's, a fix plan's safe
    /// part) without a review; `deferred` is reported, not run.
    fn run_fixed_safe_fixes(
        &mut self,
        origin: SafeFixOrigin,
        groups: std::collections::VecDeque<Vec<ActionRequest>>,
        deferred: Vec<wfdiag_native_issues::auto_fix::DeferredFix>,
    ) -> DispatchOutcome {
        let actions: Vec<ActionRequest> = groups.iter().flatten().cloned().collect();
        if actions.iter().any(|action| action.issue_id.is_some())
            && let Err(reason) = self.require_current_findings()
        {
            return DispatchOutcome::Rejected(reason);
        }
        self.audit_planned(origin, &actions, &deferred);
        self.queue
            .push(AppEvent::Action(ActionEvent::SafeFixesPlanned {
                origin,
                actions,
                deferred,
            }));
        if groups.is_empty() {
            self.queue
                .push(AppEvent::Action(ActionEvent::SafeFixesFinished {
                    origin,
                    runs: 0,
                    succeeded: 0,
                    totals: SafeFixTotals::default(),
                }));
            return DispatchOutcome::Ignored {
                detail: "none of the requested actions is a one-click safe fix",
            };
        }
        self.automation.start(origin, AutomationMode::Fixed(groups));
        self.continue_automation();
        DispatchOutcome::accepted()
    }

    /// A remediation the assistant staged: run it when the user allows the
    /// assistant to run safe fixes and it qualifies, else stage it for the
    /// normal review.
    pub(super) fn run_assistant_remediation(
        &mut self,
        remediation_id: String,
        issue_id: Option<String>,
    ) -> DispatchOutcome {
        let request = ActionRequest {
            remediation_id,
            issue_id,
        };
        if self.snapshot.settings.assistant_may_run_safe_fixes
            && !self.automation.active()
            && self.action_pending.is_none()
        {
            let (groups, deferred) = fixed_groups(
                std::slice::from_ref(&request),
                &self.snapshot.issues,
                &self.snapshot.remediations,
                self.snapshot.is_admin(),
                MAX_BATCH_ACTIONS,
            );
            if !groups.is_empty() {
                return self.run_fixed_safe_fixes(SafeFixOrigin::Assistant, groups, deferred);
            }
        }
        self.prepare_remediation(request.remediation_id, request.issue_id)
    }

    /// Whether the setting that started the active session still allows it.
    /// The user can switch it off at any time; the next step then ends the
    /// session instead of running another fix.
    fn automation_permitted(&self) -> bool {
        if self.terminating {
            return false;
        }
        let settings = &self.snapshot.settings;
        match self.automation.origin {
            Some(SafeFixOrigin::User) => true,
            Some(SafeFixOrigin::AfterScan) => settings.auto_fix_safe_issues,
            Some(SafeFixOrigin::Assistant | SafeFixOrigin::FixPlan) => {
                settings.ai_enabled && settings.assistant_may_run_safe_fixes
            }
            None => false,
        }
    }

    /// Stage the next group of the active automation session, or finish it.
    pub(super) fn continue_automation(&mut self) {
        if !self.automation.active() || self.automation.pending {
            return;
        }
        if self.automation.stop_requested || !self.automation_permitted() {
            self.finish_automation();
            return;
        }
        let plan = safe_fix_plan(
            &self.snapshot.issues,
            self.snapshot.is_admin(),
            MAX_BATCH_ACTIONS,
        );
        let Some(group) = self.automation.next_group(&plan) else {
            self.finish_automation();
            return;
        };
        match self.prepare_remediations(group, None, None) {
            DispatchOutcome::Accepted { .. } => self.automation.pending = true,
            DispatchOutcome::Ignored { detail } => {
                self.queue.push(AppEvent::Action(ActionEvent::Rejected {
                    message: detail.to_string(),
                }));
                self.finish_automation();
            }
            DispatchOutcome::Rejected(reason) => {
                self.queue.push(AppEvent::Action(ActionEvent::Rejected {
                    message: format!("Safe fixes stopped: {reason}"),
                }));
                self.finish_automation();
            }
        }
    }

    /// Re-collect the evidence behind `issue_ids` with a targeted rerun so
    /// the next projection verifies the fix. An unavailable rerun must
    /// never turn an older projection into a verdict.
    fn begin_verification(&mut self, run_id: String, issue_ids: &[String]) -> bool {
        let mut rerun_tasks = verification_tasks(issue_ids, &self.snapshot.issues);
        // The space breakdown enriches low-disk advice when available. Don't
        // keep recommending an item that was just removed.
        if issue_ids.iter().any(|id| id == "low_disk_space")
            && self
                .scan
                .snapshot()
                .results
                .iter()
                .any(|row| row.task_id == "disk_usage")
            && !rerun_tasks.iter().any(|task| task == "disk_usage")
        {
            rerun_tasks.push("disk_usage".into());
        }
        // Verify the original folder's volume with the breakdown only
        // when both checks previously produced an identified subject.
        // A checklist cannot acquire a new task through this path.
        if issue_ids.iter().any(|id| id == "space_consumers")
            && rerun_tasks.iter().any(|id| id == "disk_usage")
            && !rerun_tasks.iter().any(|id| id == "logical_disk")
            && self.snapshot.guidance.current.as_ref().is_some_and(|case| {
                case.checklist.is_empty()
                    && case.insights.storage.as_ref().is_some_and(|reading| {
                        !reading.historical()
                            && case
                                .insights
                                .measurements
                                .volumes
                                .iter()
                                .any(|volume| reading.belongs_to(volume))
                    })
            })
        {
            rerun_tasks.push("logical_disk".into());
        }
        if !rerun_tasks.is_empty()
            && self
                .start_scan(
                    wfdiag_native_diagnostics::ScanKind::Targeted,
                    Some(rerun_tasks.clone()),
                )
                .is_accepted()
        {
            // Armed with the actual filtered task list `start_scan` admitted,
            // not the raw requested list, so skipped admin/network tasks stay
            // `not_rechecked` rather than falsely resolving.
            let actual_rerun_tasks = self.scan.snapshot().task_ids.clone();
            self.verification = Some(arm_verification(
                run_id,
                issue_ids,
                &self.snapshot.issues,
                actual_rerun_tasks,
                /* evidence_ready */ false,
            ));
            return true;
        }
        let sampled = rerun_tasks.is_empty() && self.refresh_issues().is_accepted();
        let pending = arm_verification(
            run_id,
            issue_ids,
            &self.snapshot.issues,
            Vec::new(),
            sampled,
        );
        if sampled {
            self.verification = Some(pending);
        } else {
            self.publish_verification(&pending);
        }
        sampled
    }

    /// A run reached its terminal state: record it, verify the fix, and let
    /// the automation layer continue.
    fn finish_action_run(&mut self, execution: ActionExecution, automated: bool) {
        self.action_pending = None;
        self.action_pending_review = None;
        self.record_attempts(&execution);
        // Only actions that did at least part of their work can have a fix to
        // verify. Opening Settings hands control back to the user, and a
        // restart is pending.
        let mut changed = false;
        let mut fixed_issue_ids = Vec::new();
        for item in &execution.items {
            if item.remediation.tier != wfdiag_native_issues::RemediationTier::OpenTool
                && item.result.as_ref().is_ok_and(|r| {
                    (r.success || r.completion_status == FixCompletionStatus::Partial)
                        && !r.requires_restart
                })
            {
                changed = true;
                fixed_issue_ids.extend(item.issue_id.iter().cloned());
            }
        }
        // A run the user stopped ends the session: Stop is the only control
        // the user has over automatic fixes, so the next group never starts.
        if automated
            && (execution.summary.status == ActionRunStatus::Cancelled
                || execution
                    .summary
                    .actions
                    .iter()
                    .any(|item| item.status == ActionItemStatus::Cancelled))
        {
            self.automation.stop_requested = true;
        }
        if automated {
            self.automation.pending = false;
            self.automation.record_run(&execution.summary);
        }
        let run_id = execution.summary.run_id.clone();
        self.apply_run_summary(execution.summary);
        if self.terminating {
            // No new checks or grants while closing. An action completing
            // during teardown is recorded but its result has not been verified.
            if automated {
                self.automation.totals.not_rechecked += fixed_issue_ids.len();
            }
            return;
        }
        let refreshing = if !changed {
            false
        } else if fixed_issue_ids.is_empty() {
            self.refresh_issues().is_accepted()
        } else {
            self.begin_verification(run_id, &fixed_issue_ids)
        };
        if automated {
            if refreshing {
                // The next group is planned against the refreshed
                // projection, so a cleared issue is not fixed twice. A stop
                // takes effect there, after the verification is recorded
                // under this session.
                self.automation.await_projection = true;
            } else if changed || self.automation.stop_requested {
                self.finish_automation();
            } else {
                self.continue_automation();
            }
        }
    }

    pub(super) fn finish_automation(&mut self) {
        let runs = self.automation.runs;
        let succeeded = self.automation.succeeded;
        let totals = self.automation.totals;
        if let Some(origin) = self.automation.finish() {
            self.enqueue_audit(AuditEntry {
                at: self.ports.environment.now(),
                kind: AuditKind::SafeFixesFinished,
                origin: Some(origin),
                detail: serde_json::json!({
                    "runs": runs, "succeeded": succeeded,
                    "actions": {
                        "succeeded": totals.succeeded, "partial": totals.partial,
                        "failed": totals.failed, "cancelled": totals.cancelled, "skipped": totals.skipped,
                    },
                    "resolved": totals.resolved, "unresolved": totals.unresolved,
                    "notRechecked": totals.not_rechecked,
                }),
            });
            self.queue
                .push(AppEvent::Action(ActionEvent::SafeFixesFinished {
                    origin,
                    runs,
                    succeeded,
                    totals,
                }));
        }
    }

    pub(super) fn enqueue_audit(&self, entry: AuditEntry) {
        if let Some(executor) = self.executor.as_ref() {
            self.audit_queue.submit(executor, entry);
        }
    }

    /// Record one audit entry attributed to the active automation session,
    /// or to the user's own review when none is active.
    pub(super) fn audit(&self, kind: AuditKind, detail: serde_json::Value) {
        self.enqueue_audit(AuditEntry {
            at: self.ports.environment.now(),
            kind,
            origin: self.automation.origin,
            detail,
        });
    }

    fn audit_planned(
        &self,
        origin: SafeFixOrigin,
        actions: &[ActionRequest],
        deferred: &[wfdiag_native_issues::auto_fix::DeferredFix],
    ) {
        self.enqueue_audit(AuditEntry {
            at: self.ports.environment.now(),
            kind: AuditKind::SafeFixesPlanned,
            origin: Some(origin),
            detail: serde_json::json!({
                "actions": actions
                    .iter()
                    .map(|action| serde_json::json!({
                        "remediationId": action.remediation_id,
                        "issueId": action.issue_id,
                    }))
                    .collect::<Vec<_>>(),
                "deferred": deferred
                    .iter()
                    .map(|deferred| serde_json::json!({
                        "issueId": deferred.issue_id,
                        "remediationId": deferred.remediation_id,
                        "reason": deferred.reason.label(),
                    }))
                    .collect::<Vec<_>>(),
            }),
        });
    }

    /// The broker prepared a preview the automation asked for: approve it
    /// with the plain review approval. The broker refuses anything above the
    /// `AutoSafe` tier with that approval, so a Repair can only ever land on
    /// the user's confirmation surface, never run.
    fn approve_automation_proposal(&mut self, proposal: ActionProposal) {
        self.automation.pending = false;
        if self.automation.stop_requested || !self.automation_permitted() {
            if let Some(runtime) = self.workers.actions.as_ref() {
                let _ = runtime.discard(proposal.proposal_id);
            }
            self.finish_automation();
            return;
        }
        if !proposal_matches(&proposal, &self.action_snapshot()) {
            if let Some(runtime) = self.workers.actions.as_ref() {
                let _ = runtime.discard(proposal.proposal_id);
            }
            self.queue.push(AppEvent::Action(ActionEvent::Rejected {
                message: "Safe fixes stopped: the evidence changed while a fix was being prepared"
                    .to_string(),
            }));
            self.finish_automation();
            return;
        }
        match self.submit_approval(proposal, ReviewSurface::Review, ActionApproval::Reviewed) {
            DispatchOutcome::Accepted { .. } => self.automation.pending = true,
            outcome => {
                // The preview was put back on the review surface for the user.
                if let Some(proposal) = self.snapshot.actions.review.clone() {
                    self.queue.push(AppEvent::Action(ActionEvent::Proposal {
                        proposal: Box::new(proposal),
                    }));
                }
                let message = match outcome {
                    DispatchOutcome::Rejected(reason) => format!("Safe fixes stopped: {reason}"),
                    _ => "Safe fixes stopped".to_string(),
                };
                self.queue
                    .push(AppEvent::Action(ActionEvent::Rejected { message }));
                self.finish_automation();
            }
        }
    }

    fn restore_review(&mut self, review: StagedReview) {
        match review.surface {
            ReviewSurface::Review => self.snapshot.actions.review = Some(review.proposal),
            ReviewSurface::RepairConfirmation => {
                self.snapshot.actions.repair_confirmation = Some(review.proposal);
            }
        }
    }

    /// Put a bounced preview back only if it still describes the committed
    /// evidence and the broker still holds it.
    fn restore_review_if_current(&mut self, review: StagedReview) -> bool {
        let snapshot = self.action_snapshot();
        let still_staged = self.workers.actions.as_ref().is_some_and(|runtime| {
            runtime
                .pending_proposals()
                .iter()
                .any(|proposal| proposal.proposal_id == review.proposal.proposal_id)
        });
        if still_staged && proposal_matches(&review.proposal, &snapshot) {
            self.restore_review(review);
            return true;
        }
        if still_staged && let Some(runtime) = self.workers.actions.as_ref() {
            let _ = runtime.discard(review.proposal.proposal_id);
        }
        false
    }

    pub(super) fn discard_proposal(&mut self, proposal_id: &str) -> DispatchOutcome {
        let matches = |proposal: &wfdiag_native_remediation::broker::ActionProposal| {
            proposal.proposal_id == proposal_id
        };
        if self.snapshot.actions.review.as_ref().is_some_and(matches) {
            self.snapshot.actions.review = None;
        } else if self
            .snapshot
            .actions
            .repair_confirmation
            .as_ref()
            .is_some_and(matches)
        {
            self.snapshot.actions.repair_confirmation = None;
        }
        let Some(runtime) = self.workers.actions.as_ref() else {
            return DispatchOutcome::Rejected(unavailable(
                "remediation",
                self.workers.ai_error("remediation"),
            ));
        };
        if runtime.discard(proposal_id.to_string()) {
            self.queue.push(AppEvent::Action(ActionEvent::Discarded {
                proposal_id: proposal_id.to_string(),
            }));
            DispatchOutcome::accepted()
        } else {
            DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "an approved action preview cannot be dismissed".to_string(),
            })
        }
    }

    /// Drop the command handle first, keeping both receivers alive until
    /// the last dispatched approval answers. The native handle requests
    /// cancellation at a safe boundary. A proposal alone must never start work.
    pub(super) fn finish_actions_for_exit(&mut self, budget: std::time::Duration) -> bool {
        let start = Instant::now();
        drop(self.workers.actions.take());
        let events = self.workers.action_events.take();
        let pending = self
            .action_pending
            .filter(|_| self.action_pending_review.is_some());
        let mut accounted = pending.is_none();
        if let (Some(request), Some(events)) = (pending, events) {
            while let Ok(event) = events.recv_timeout(budget.saturating_sub(start.elapsed())) {
                if event.request_id() != request.get() {
                    continue;
                }
                accounted = true;
                if let ActionWorkerEvent::Done { execution, .. } = event {
                    self.finish_action_run(
                        execution,
                        self.automation.active() && self.automation.pending,
                    );
                }
                break;
            }
        }
        // Some terminal failures have only a run summary. Done and the
        // stream can arrive in either order, including across the last drain.
        if let Some(runs) = self.workers.action_runs.take() {
            for event in runs.try_iter() {
                self.apply_action_run(event);
            }
        }
        let active = self.snapshot.actions.active_run.as_ref();
        accounted &= active.is_none();
        if !accounted {
            self.audit(AuditKind::RunUnconfirmed, serde_json::json!({
                "runId": active.map(|run| &run.run_id),
                "proposalId": self.action_pending_review.as_ref().map(|review| &review.proposal.proposal_id),
                "reason": "Exit before the final action result was available",
            }));
        }
        if let Some(mut verification) = self.verification.take() {
            verification.evidence_ready = false;
            self.publish_verification(&verification);
        }
        self.finish_automation();
        accounted
    }

    pub(super) fn cancel_action(&mut self, run_id: &str) -> DispatchOutcome {
        // A late Stop can still end the current automation while its last
        // result is being verified. It must not stop a different session.
        if self.run_finished(run_id) {
            let current = self.automation.active()
                && self.snapshot.actions.history.first().is_some_and(|run| {
                    run.run_id == run_id
                        && (self.automation.runs > 0
                            || self.action_pending_review.as_ref().is_some_and(|review| {
                                review.proposal.proposal_id == run.proposal_id
                            }))
                });
            return if current {
                self.automation.stop_requested = true;
                DispatchOutcome::accepted()
            } else {
                DispatchOutcome::Ignored {
                    detail: "the action has already finished",
                }
            };
        }
        // A non-interruptible step still honors Stop at the next boundary.
        if self.automation.active()
            && self
                .snapshot
                .actions
                .active_run
                .as_ref()
                .is_some_and(|run| run.run_id == run_id)
        {
            self.automation.stop_requested = true;
        }
        let Some(runtime) = self.workers.actions.as_ref() else {
            return DispatchOutcome::Rejected(unavailable(
                "remediation",
                self.workers.ai_error("remediation"),
            ));
        };
        match runtime.cancel(run_id) {
            Ok(summary) => {
                if self.automation.active() {
                    self.automation.stop_requested = true;
                }
                self.apply_run_summary(summary);
                DispatchOutcome::accepted()
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::Invalid { detail: error }),
        }
    }

    fn run_finished(&self, run_id: &str) -> bool {
        self.snapshot
            .actions
            .history
            .iter()
            .any(|run| run.run_id == run_id && run.status.terminal())
    }

    fn apply_run_summary(&mut self, summary: wfdiag_native_remediation::runtime::ActionRunSummary) {
        // The execution reply, progress stream and a racing Stop can all
        // return the same final result. Publish and audit it exactly once.
        if self.run_finished(&summary.run_id) {
            return;
        }
        if summary.status.terminal() {
            self.snapshot
                .actions
                .history
                .retain(|run| run.run_id != summary.run_id);
            self.snapshot.actions.history.insert(0, summary.clone());
            self.snapshot.actions.history.truncate(50);
            if self
                .snapshot
                .actions
                .active_run
                .as_ref()
                .is_some_and(|run| run.run_id == summary.run_id)
            {
                self.snapshot.actions.active_run = None;
            }
            self.audit(
                AuditKind::RunFinished,
                serde_json::json!({ "run": serde_json::to_value(&summary).unwrap_or_default() }),
            );
            self.queue.push(AppEvent::Action(ActionEvent::Summary {
                summary: Box::new(summary),
            }));
        } else {
            self.snapshot.actions.active_run = Some(summary.clone());
            self.queue.push(AppEvent::Action(ActionEvent::Run {
                summary: Box::new(summary),
            }));
        }
    }

    // ---- model catalog ----------------------------------------------------

    pub(super) fn refresh_model_catalog(
        &mut self,
        provider: &str,
        draft: CatalogDraft,
        forced: bool,
    ) -> DispatchOutcome {
        let provider = match parse_provider(provider) {
            Ok(provider) => provider,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        if !forced && !auto_discovery_allowed(provider) {
            return DispatchOutcome::Ignored {
                detail: "this provider is only discovered on an explicit refresh",
            };
        }
        match self.catalog_throttle.decide(Instant::now(), forced) {
            RefreshDecision::Refresh => {}
            RefreshDecision::Throttled => {
                let last = self
                    .snapshot
                    .provider_setup
                    .catalogs
                    .get(&provider.to_string())
                    .and_then(|state| state.catalog.clone());
                self.queue
                    .push(AppEvent::Provider(ProviderEvent::ModelCatalog(
                        ModelCatalogEvent::Throttled {
                            provider: provider.to_string(),
                            last: last.map(Box::new),
                        },
                    )));
                return DispatchOutcome::Ignored {
                    detail: "a catalog refresh already ran inside the debounce window",
                };
            }
            RefreshDecision::CancelAndRetry => {
                self.catalog_throttle.request_retry();
                self.catalog_retry = Some((provider.to_string(), draft));
                if let Some((request, _)) = self.catalog_pending.as_ref()
                    && let Some(runtime) = self.workers.model_catalog.as_ref()
                {
                    let _ = runtime.cancel(request.get());
                }
                return DispatchOutcome::accepted();
            }
        }
        self.start_catalog_refresh(provider, draft)
    }

    fn start_catalog_refresh(
        &mut self,
        provider: AIProvider,
        draft: CatalogDraft,
    ) -> DispatchOutcome {
        self.workers.ensure_optional(
            "model discovery",
            &self.ports,
            &self.settings_service,
            &self.queue,
        );
        let Some(runtime) = self.workers.model_catalog.as_ref() else {
            return DispatchOutcome::Rejected(unavailable(
                "model discovery",
                self.workers.ai_error("model discovery"),
            ));
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        // Supersede any pending refresh: cancel its request, clear its
        // provider's loading flag, and emit its terminal event before the
        // new request overwrites `catalog_pending`, or the old provider
        // would stay `loading` forever and its late reply would be
        // dropped silently.
        if let Some((old_request, old_provider)) = self.catalog_pending.take() {
            let _ = runtime.cancel(old_request.get());
            if let Some(state) = self.snapshot.provider_setup.catalogs.get_mut(&old_provider) {
                state.loading = false;
            }
            let _ = self.catalog_throttle.finished();
            self.queue
                .push(AppEvent::Provider(ProviderEvent::ModelCatalog(
                    ModelCatalogEvent::Cancelled {
                        provider: old_provider,
                    },
                )));
        }
        let queued = runtime.list_models(
            request.get(),
            ModelCatalogRequest {
                provider,
                draft_api_key: draft.api_key,
                draft_endpoint: draft.endpoint,
                draft_cli_path: draft.cli_path,
            },
        );
        if !queued {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "the native model discovery queue is busy".to_string(),
            });
        }
        self.catalog_throttle.started(Instant::now());
        self.catalog_pending = Some((request, provider.to_string()));
        let state = self
            .snapshot
            .provider_setup
            .catalogs
            .entry(provider.to_string())
            .or_default();
        state.loading = true;
        state.error = None;
        state.blocked = None;
        self.queue
            .push(AppEvent::Provider(ProviderEvent::ModelCatalog(
                ModelCatalogEvent::Started {
                    provider: provider.to_string(),
                },
            )));
        DispatchOutcome::accepted_request(request)
    }

    pub(super) fn cancel_model_catalog(&mut self) -> DispatchOutcome {
        self.catalog_throttle.clear_retry();
        self.catalog_retry = None;
        let Some((request, _)) = self.catalog_pending.as_ref() else {
            return DispatchOutcome::Ignored {
                detail: "no model catalog refresh is running",
            };
        };
        let request = *request;
        let cancelled = self
            .workers
            .model_catalog
            .as_ref()
            .is_some_and(|runtime| runtime.cancel(request.get()));
        if cancelled {
            DispatchOutcome::accepted()
        } else {
            if let Some((_, provider)) = self.catalog_pending.take()
                && let Some(state) = self.snapshot.provider_setup.catalogs.get_mut(&provider)
            {
                state.loading = false;
            }
            let _ = self.catalog_throttle.finished();
            DispatchOutcome::accepted()
        }
    }

    // ---- subscription CLIs ------------------------------------------------

    pub(super) fn subscription_auth(
        &mut self,
        provider: &str,
        operation: SubscriptionOperation,
    ) -> DispatchOutcome {
        let provider = match parse_subscription_provider(provider) {
            Ok(provider) => provider,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        match admit_auth(
            self.subscription_auth_pending.is_some(),
            self.subscription_install_pending.is_some(),
            self.workers.ai_error("subscription CLI"),
        ) {
            AuthAdmission::Start => {}
            AuthAdmission::Refuse { reason } => {
                return DispatchOutcome::Rejected(RejectReason::Busy { detail: reason });
            }
        }
        let operation = match operation {
            SubscriptionOperation::Status => SubscriptionAuthOperation::Status,
            SubscriptionOperation::SignIn => SubscriptionAuthOperation::SignIn,
            SubscriptionOperation::SignOut => SubscriptionAuthOperation::SignOut,
        };
        let cli_path = match provider {
            SubscriptionAuthProvider::Codex => self.snapshot.settings.codex_cli_path.clone(),
            SubscriptionAuthProvider::ClaudeCode => self.snapshot.settings.claude_cli_path.clone(),
        };
        self.workers.ensure_optional(
            "subscription CLI",
            &self.ports,
            &self.settings_service,
            &self.queue,
        );
        let Some(runtime) = self.workers.subscription_auth.as_ref() else {
            return DispatchOutcome::Rejected(unavailable(
                "subscription CLI",
                self.workers.ai_error("subscription CLI"),
            ));
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let queued = match operation {
            SubscriptionAuthOperation::Status => {
                runtime.request_status(request.get(), provider, cli_path)
            }
            SubscriptionAuthOperation::SignIn => runtime.sign_in(request.get(), provider, cli_path),
            SubscriptionAuthOperation::SignOut => {
                runtime.sign_out(request.get(), provider, cli_path)
            }
        };
        if !queued {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "the subscription account queue is busy".to_string(),
            });
        }
        self.subscription_auth_pending = Some(PendingSubscriptionAuth { request, provider });
        let account = self
            .snapshot
            .provider_setup
            .accounts
            .entry(subscription_key(provider))
            .or_default();
        account.operation = Some(operation);
        account.error = None;
        self.queue
            .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                SubscriptionEvent::Started {
                    provider,
                    operation,
                },
            ))));
        DispatchOutcome::accepted_request(request)
    }

    pub(super) fn cancel_subscription_auth(&mut self) -> DispatchOutcome {
        let Some(pending) = self.subscription_auth_pending else {
            return DispatchOutcome::Ignored {
                detail: "no subscription account action is running",
            };
        };
        let cancelled = self
            .workers
            .subscription_auth
            .as_ref()
            .is_some_and(|runtime| runtime.cancel(pending.request.get()));
        if !cancelled {
            self.subscription_auth_pending = None;
            if let Some(account) = self
                .snapshot
                .provider_setup
                .accounts
                .get_mut(&subscription_key(pending.provider))
            {
                account.operation = None;
            }
        }
        DispatchOutcome::accepted()
    }

    pub(super) fn install_subscription_cli(&mut self, provider: &str) -> DispatchOutcome {
        let provider = match parse_subscription_provider(provider) {
            Ok(provider) => provider,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        match admit_install(
            provider,
            self.subscription_install_pending.is_some(),
            self.subscription_auth_pending.is_some(),
            self.snapshot.provider_setup.install_prompt.is_some(),
            self.workers.ai_error("subscription CLI"),
        ) {
            InstallAdmission::Confirm { prompt } => {
                // Nothing is installed until the confirmation is accepted.
                self.snapshot.provider_setup.install_prompt = Some(prompt);
                self.snapshot.provider_setup.install_error = None;
                DispatchOutcome::accepted()
            }
            InstallAdmission::Refuse { reason } => {
                DispatchOutcome::Rejected(RejectReason::Busy { detail: reason })
            }
        }
    }

    pub(super) fn confirm_subscription_install(&mut self, accepted: bool) -> DispatchOutcome {
        let Some(prompt) = self.snapshot.provider_setup.install_prompt.take() else {
            return DispatchOutcome::Ignored {
                detail: "no installation confirmation is open",
            };
        };
        if !accepted {
            return DispatchOutcome::accepted();
        }
        let provider = prompt.provider();
        let method = prompt.method();
        self.workers.ensure_optional(
            "subscription CLI",
            &self.ports,
            &self.settings_service,
            &self.queue,
        );
        let Some(runtime) = self.workers.subscription_install.as_ref() else {
            return DispatchOutcome::Rejected(unavailable(
                "subscription CLI",
                self.workers.ai_error("subscription CLI"),
            ));
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        // The confirmation booleans are the user's answers, carried verbatim:
        // the vendor bootstrap runs only when both were given.
        let queued = match prompt {
            InstallPrompt::Winget { .. } => {
                runtime.install_with_winget(request.get(), provider, true)
            }
            InstallPrompt::VendorFallback { .. } => {
                runtime.install_with_vendor_fallback(request.get(), provider, true, true)
            }
        };
        if !queued {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "the subscription installer is already busy".to_string(),
            });
        }
        self.subscription_install_pending = Some(PendingSubscriptionInstall {
            request,
            provider,
            method,
        });
        self.snapshot.provider_setup.install_progress = None;
        self.snapshot.provider_setup.install_error = None;
        self.queue
            .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                SubscriptionEvent::InstallStarted { provider, method },
            ))));
        DispatchOutcome::accepted_request(request)
    }

    pub(super) fn cancel_subscription_install(&mut self) -> DispatchOutcome {
        self.snapshot.provider_setup.install_prompt = None;
        let Some(pending) = self.subscription_install_pending else {
            return DispatchOutcome::Ignored {
                detail: "no subscription installation is running",
            };
        };
        let cancelled = self
            .workers
            .subscription_install
            .as_ref()
            .is_some_and(|runtime| runtime.cancel(pending.request.get()));
        if !cancelled {
            self.subscription_install_pending = None;
            self.snapshot.provider_setup.install_progress = None;
        }
        DispatchOutcome::accepted()
    }

    pub(super) fn start_chatgpt_accounts(&mut self) {
        let wake_queue = Arc::clone(&self.queue);
        self.ports
            .ai
            .chatgpt
            .set_wake_handler(Arc::new(move || wake_queue.wake()));
        let _ = self.chatgpt_account(wfdiag_native_chatgpt::AccountCommand::Refresh);
    }
    pub(super) fn chatgpt_account(
        &mut self,
        command: wfdiag_native_chatgpt::AccountCommand,
    ) -> DispatchOutcome {
        use wfdiag_native_chatgpt::AccountCommand;
        let account_snapshot = &self.snapshot.provider_setup.chatgpt;
        if matches!(&command, AccountCommand::SelectAccount(id) if account_snapshot.active.as_ref() == Some(id))
            || matches!(&command, AccountCommand::SelectModel(model) if account_snapshot.selected().and_then(|a| a.model.as_ref()) == Some(model))
        {
            return DispatchOutcome::Ignored {
                detail: "the ChatGPT selection is already active",
            };
        }
        if matches!(command, AccountCommand::Cancel) {
            // Clear pending immediately: a hung account action must not
            // keep every later account command Busy. Taking the slot also
            // invalidates the request id, so the cancelled action's late
            // completion is dropped by the guard in `apply_internal`.
            if let Some((_, cancel)) = self.chatgpt_pending.take() {
                cancel.cancel();
            }
            return DispatchOutcome::accepted();
        }
        if self.chatgpt_pending.is_some() {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "A ChatGPT account action is already running".into(),
            });
        }
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        if matches!(
            command,
            AccountCommand::SelectAccount(_)
                | AccountCommand::SelectModel(_)
                | AccountCommand::SignOut(_)
        ) {
            self.invalidate_chatgpt_context();
        }
        let cancel = tokio_util::sync::CancellationToken::new();
        self.chatgpt_pending = Some((request, cancel.clone()));
        let refresh_provider = matches!(
            command,
            AccountCommand::Connect { .. }
                | AccountCommand::SelectAccount(_)
                | AccountCommand::SelectModel(_)
                | AccountCommand::SignOut(_)
        );
        let service = Arc::clone(&self.ports.ai.chatgpt);
        let sender = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        self.spawn(async move {
            let _ = service.execute(command, cancel).await;
            let _ = sender.send(super::Internal::ChatGptAccount {
                request,
                refresh_provider,
            });
            queue.wake();
        });
        DispatchOutcome::accepted_request(request)
    }

    /// Keep an update to the Windows model from relabelling old answers.
    /// First discovery is not a replacement, even if a cold model just loaded.
    pub(super) fn adopt_provider_status(&mut self, status: &AIProviderStatus) {
        let changed = self
            .snapshot
            .provider_status
            .as_ref()
            .is_some_and(|previous| {
                (previous.phi_silica_ready && !status.phi_silica_ready)
                    || (previous.windows_model().is_some()
                        && previous.windows_model() != status.windows_model())
            });
        self.snapshot.provider_status = Some(status.clone());
        if !changed {
            return;
        }
        let retail = |usage: &wfdiag_native_ai_chat::ProviderUse| usage.provider_id == "phi_silica";
        let ai = &self.snapshot.ai;
        let clear_chat = ai.chat.provider.as_deref() == Some("phi_silica");
        let stale = Invalidation {
            report: ai.report.provider.as_deref() == Some("phi_silica"),
            analyses: ai
                .analyses
                .values()
                .any(|entry| entry.provider_use.as_ref().is_some_and(retail)),
            prioritization: ai.prioritization.provider_use.as_ref().is_some_and(retail),
            fix_plan: ai
                .fix_plan
                .plan
                .as_ref()
                .is_some_and(|plan| retail(&plan.provider_use)),
        };
        if clear_chat {
            let _ = self.chat_cancel();
            let _ = self.chat_reset();
        }
        self.apply_derived_invalidation(stale);
        self.ports.ai.cache.clear(None);
    }

    fn invalidate_chatgpt_context(&mut self) {
        self.ports.ai.chatgpt.cancel_generations();
        let _ = self.chat_cancel();
        let _ = self.chat_reset();
        self.apply_derived_invalidation(Invalidation::all());
        self.ports.ai.cache.clear(None);
    }

    pub(super) fn drain_chatgpt_accounts(&mut self) {
        for event in self.ports.ai.chatgpt.take_events() {
            if let wfdiag_native_chatgpt::AccountEvent::Changed(snapshot) = &event {
                let previous = &self.snapshot.provider_setup.chatgpt;
                let identity_changed = previous.active != snapshot.active
                    || previous.selected().zip(snapshot.selected()).is_some_and(
                        |(previous, next)| {
                            previous.generation != next.generation
                                || (previous.model.is_some() && previous.model != next.model)
                        },
                    );
                self.snapshot.provider_setup.chatgpt = snapshot.clone();
                if identity_changed {
                    self.invalidate_chatgpt_context();
                }
            }
            self.queue.push(AppEvent::ChatGptAccount(event));
        }
    }

    // ---- draining ---------------------------------------------------------

    /// Read every AI worker, guard every reply, and publish one coalesced
    /// delta per streaming domain.
    #[allow(clippy::too_many_lines)]
    pub(super) fn drain_ai_events(&mut self) {
        let mut chat_delta = String::new();
        let mut report_delta = String::new();
        let had_chat = self.workers.chat_events.is_some();
        for event in take_events(&mut self.workers.chat_events, &self.queue) {
            self.apply_chat_event(event, &mut chat_delta);
        }
        if !chat_delta.is_empty() {
            self.snapshot.ai.chat.text.push_str(&chat_delta);
            self.queue
                .push(AppEvent::Chat(ChatEvent::Delta { text: chat_delta }));
        }
        // A worker that dies without emitting its terminal would leave its
        // domain Busy until restart; the channel disconnect is the death
        // signal, so it resolves the pending request as a failure instead.
        if had_chat && self.workers.chat_events.is_none() && self.chat_pending.take().is_some() {
            self.finish_chat_failure("The chat worker stopped unexpectedly.".to_string());
        }
        let had_report = self.workers.report_events.is_some();
        for event in take_events(&mut self.workers.report_events, &self.queue) {
            self.apply_report_event(event, &mut report_delta);
        }
        self.flush_report_delta(&mut report_delta);
        if had_report
            && self.workers.report_events.is_none()
            && self.report_pending.take().is_some()
        {
            self.snapshot.ai.report.generating = false;
            self.queue.push(AppEvent::Report(ReportEvent::Failed {
                message: "The report worker stopped unexpectedly.".to_string(),
            }));
        }
        let had_analysis = self.workers.analysis_events.is_some();
        for event in take_events(&mut self.workers.analysis_events, &self.queue) {
            self.apply_analysis_event(event);
        }
        if had_analysis && self.workers.analysis_events.is_none() {
            if let Some(pending) = self.analysis_pending.take() {
                let message = "The analysis worker stopped unexpectedly.".to_string();
                if let Some(entry) = self.snapshot.ai.analyses.get_mut(&pending.task_id) {
                    entry.busy = false;
                    entry.error = Some(message.clone());
                }
                self.queue.push(AppEvent::Analysis(AnalysisEvent::Failed {
                    task_id: pending.task_id,
                    message,
                    retryable: true,
                }));
            }
            if self.prioritization_pending.take().is_some() {
                let message = "The analysis worker stopped unexpectedly.".to_string();
                self.snapshot.ai.prioritization.busy = false;
                self.snapshot.ai.prioritization.error = Some(message.clone());
                self.queue
                    .push(AppEvent::Prioritization(PrioritizationEvent::Failed {
                        message,
                        retryable: true,
                    }));
            }
        }
        let had_fix_plan = self.workers.fix_plan_events.is_some();
        for event in take_events(&mut self.workers.fix_plan_events, &self.queue) {
            self.apply_fix_plan_event(event);
        }
        if had_fix_plan
            && self.workers.fix_plan_events.is_none()
            && self.fix_plan_pending.take().is_some()
        {
            let message = "The fix-plan worker stopped unexpectedly.".to_string();
            self.snapshot.ai.fix_plan.busy = false;
            self.snapshot.ai.fix_plan.error = Some(message.clone());
            self.queue.push(AppEvent::FixPlan(FixPlanEvent::Failed {
                message,
                retryable: true,
            }));
        }
        // Run transitions before command replies: a run's terminal summary
        // arrives on both streams, and applying the reply first would let the
        // earlier `Running` transition resurrect a finished run.
        let had_action_runs = self.workers.action_runs.is_some();
        for event in take_events(&mut self.workers.action_runs, &self.queue) {
            self.apply_action_run(event);
        }
        let had_action = self.workers.action_events.is_some();
        for event in take_events(&mut self.workers.action_events, &self.queue) {
            self.apply_action_event(event);
        }
        let mut action_failed = false;
        if had_action
            && self.workers.action_events.is_none()
            && self.action_pending.take().is_some()
        {
            action_failed = true;
            let message = "The remediation worker stopped unexpectedly.".to_string();
            self.action_pending_review = None;
            if self.automation.active() && self.automation.pending {
                self.automation.pending = false;
                self.snapshot.actions.error = Some(message.clone());
                self.queue.push(AppEvent::Action(ActionEvent::Rejected {
                    message: format!("Safe fixes stopped: {message}"),
                }));
                self.finish_automation();
            } else {
                self.snapshot.actions.error = Some(message.clone());
                self.queue
                    .push(AppEvent::Action(ActionEvent::Rejected { message }));
            }
        }
        if had_action_runs
            && self.workers.action_runs.is_none()
            && !action_failed
            && self.snapshot.actions.active_run.take().is_some()
        {
            let message = "The remediation worker stopped unexpectedly.".to_string();
            self.snapshot.actions.error = Some(message.clone());
            self.queue
                .push(AppEvent::Action(ActionEvent::Rejected { message }));
        }
        let had_catalog = self.workers.model_catalog_events.is_some();
        for event in take_events(&mut self.workers.model_catalog_events, &self.queue) {
            self.apply_catalog_event(event);
        }
        if had_catalog
            && self.workers.model_catalog_events.is_none()
            && let Some((_, provider)) = self.catalog_pending.take()
        {
            let message = "The model discovery worker stopped unexpectedly.".to_string();
            let state = self
                .snapshot
                .provider_setup
                .catalogs
                .entry(provider.clone())
                .or_default();
            state.failed(message.clone());
            let last = state.catalog.clone();
            let _ = self.catalog_throttle.finished();
            self.catalog_retry = None;
            self.queue
                .push(AppEvent::Provider(ProviderEvent::ModelCatalog(
                    ModelCatalogEvent::Failed {
                        provider,
                        error: message,
                        last: last.map(Box::new),
                    },
                )));
        }
        let had_subscription_auth = self.workers.subscription_auth_events.is_some();
        for event in take_events(&mut self.workers.subscription_auth_events, &self.queue) {
            self.apply_subscription_auth_event(event);
        }
        if had_subscription_auth
            && self.workers.subscription_auth_events.is_none()
            && let Some(pending) = self.subscription_auth_pending.take()
        {
            let message = "The subscription account worker stopped unexpectedly.".to_string();
            let operation = self
                .snapshot
                .provider_setup
                .accounts
                .get(&subscription_key(pending.provider))
                .and_then(|account| account.operation)
                .unwrap_or(SubscriptionAuthOperation::Status);
            self.record_account(pending.provider, None, Some(message.clone()));
            self.queue
                .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                    SubscriptionEvent::Failed {
                        provider: pending.provider,
                        operation,
                        error: message,
                    },
                ))));
        }
        let had_subscription_install = self.workers.subscription_install_events.is_some();
        for event in take_events(&mut self.workers.subscription_install_events, &self.queue) {
            self.apply_subscription_install_event(event);
        }
        if had_subscription_install
            && self.workers.subscription_install_events.is_none()
            && let Some(pending) = self.subscription_install_pending.take()
        {
            let message = "The subscription installer stopped unexpectedly.".to_string();
            self.snapshot.provider_setup.install_progress = None;
            self.snapshot.provider_setup.install_error = Some(message.clone());
            self.queue
                .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                    SubscriptionEvent::InstallFailed {
                        provider: pending.provider,
                        method: pending.method,
                        error: message,
                    },
                ))));
        }
    }

    fn apply_chat_event(&mut self, event: ChatWorkerEvent, delta: &mut String) {
        let Some(pending) = self.chat_pending else {
            return;
        };
        if pending.get() != event.request_id() {
            return;
        }
        match event {
            ChatWorkerEvent::Preparing { message, .. } => {
                self.queue
                    .push(AppEvent::Chat(ChatEvent::Deferred { reason: message }));
            }
            ChatWorkerEvent::Delta { text, .. } => {
                if self.planning_chat() {
                    self.workflow.reply = Some(text);
                } else {
                    delta.push_str(&text);
                }
            }
            ChatWorkerEvent::ToolActivity {
                activity, history, ..
            } => {
                self.snapshot.ai.chat.tools = history.clone();
                self.queue.push(AppEvent::Chat(ChatEvent::ToolActivity {
                    activity: Box::new(activity),
                    history: Box::new(history),
                }));
            }
            ChatWorkerEvent::Proposal {
                remediation_id,
                issue_id,
                ..
            } => {
                // The model may name a catalog id; nothing is staged with the
                // broker and nothing runs until the user prepares it.
                self.snapshot.ai.chat.proposals.push(StagedProposalRequest {
                    remediation_id: remediation_id.clone(),
                    issue_id: issue_id.clone(),
                });
                self.queue.push(AppEvent::Chat(ChatEvent::ProposalStaged {
                    remediation_id,
                    issue_id,
                }));
            }
            ChatWorkerEvent::FullScanRequested {
                source_scan_id,
                reason,
                ..
            } => {
                self.offer_full_scan(source_scan_id, reason);
            }
            ChatWorkerEvent::Done {
                provider,
                provider_use,
                finish_reason,
                tool_history,
                ..
            } => {
                if self.planning_chat() {
                    delta.push_str(&self.finish_workflow_plan(&finish_reason));
                }
                self.chat_pending = None;
                self.chat_attempt = None;
                if self.snapshot.ai.chat.full_scan_request.is_none() {
                    self.scan_question = None;
                }
                self.snapshot.ai.chat.streaming = false;
                self.snapshot.ai.chat.provider = Some(provider.clone());
                self.snapshot.ai.chat.provider_use = Some(provider_use.clone());
                self.snapshot.ai.chat.finish_reason = Some(finish_reason.clone());
                self.snapshot.ai.chat.tools = tool_history.clone();
                self.flush_chat_delta(delta);
                self.queue.push(AppEvent::Chat(ChatEvent::Done {
                    provider,
                    provider_use: Box::new(provider_use),
                    finish_reason,
                    tool_history: Box::new(tool_history),
                }));
            }
            ChatWorkerEvent::RetryableFailure { message, .. } => {
                self.apply_chat_retryable_failure(message, delta);
            }
            ChatWorkerEvent::Failed {
                message,
                finish_reason,
                ..
            } => {
                let refused = finish_reason == "refusal";
                if refused {
                    delta.clear();
                    self.snapshot.ai.chat.text.clear();
                } else {
                    self.flush_chat_delta(delta);
                }
                self.finish_chat_error(message, refused);
            }
            ChatWorkerEvent::Cancelled { .. } => {
                self.flush_chat_delta(delta);
                self.finish_chat_cancelled();
            }
        }
    }

    fn flush_chat_delta(&mut self, delta: &mut String) {
        if !delta.is_empty() {
            self.snapshot.ai.chat.text.push_str(delta);
            self.queue.push(AppEvent::Chat(ChatEvent::Delta {
                text: std::mem::take(delta),
            }));
        }
    }

    fn apply_chat_retryable_failure(&mut self, message: String, delta: &mut String) {
        let Some(mut attempt) = self.chat_attempt.take() else {
            self.finish_chat_failure(message);
            return;
        };
        // A clean failure can already be queued when the user disables
        // AI or switches away from Auto. Never start a new provider then.
        let settings = &self.snapshot.settings;
        if !settings.ai_enabled
            || attempt.preference != parse_provider_preference(&settings.preferred_ai_provider)
        {
            self.finish_chat_cancelled();
            return;
        }
        self.classify_local_endpoints(&mut attempt);
        attempt.record_failure(message);
        match decide_fallback(&attempt, self.snapshot.settings.cloud_fallback_policy) {
            FallbackDecision::Continue { provider } => {
                let previous = self.chat_pending;
                attempt.advance_to(provider);
                // The retry is terminal-event-invisible: no terminal event
                // was emitted and the conversation is untouched. A fresh
                // ChatEvent::Started does fire per attempt (it carries the
                // provider badge), so hosts keying resets on Started will
                // see the new provider.
                if !self.dispatch_chat_attempt(previous, attempt) {
                    self.finish_chat_failure("The native AI chat queue is unavailable".to_string());
                }
            }
            FallbackDecision::Prompt { provider, reason } => {
                self.chat_pending = None;
                self.snapshot.ai.chat.streaming = false;
                self.snapshot.ai.chat.cloud_fallback = Some(CloudFallbackPrompt {
                    candidate: provider.to_string(),
                    reason: reason.clone(),
                    saving: false,
                });
                self.chat_consent = Some(PendingConsent {
                    attempt,
                    candidate: provider,
                    reason: reason.clone(),
                });
                self.flush_chat_delta(delta);
                self.queue
                    .push(AppEvent::Chat(ChatEvent::CloudFallbackRequired {
                        candidate: provider.to_string(),
                        reason,
                    }));
            }
            FallbackDecision::Refuse { message } | FallbackDecision::Exhausted { message } => {
                self.finish_chat_failure(message);
            }
        }
    }

    pub(super) fn apply_report_event(&mut self, event: ReportWorkerEvent, delta: &mut String) {
        let Some(pending) = self.report_pending else {
            return;
        };
        if pending.get() != event.request_id() {
            return;
        }
        match event {
            ReportWorkerEvent::Ack {
                provider,
                provider_use,
                ..
            } => {
                // A previous report's body must not bleed into the new
                // stream: the shell syncs this field before it applies the
                // queued Started/Delta events (2026-09-03 audit).
                self.snapshot.ai.report.text = None;
                self.snapshot.ai.report.provider = Some(provider.clone());
                self.snapshot.ai.report.provider_use = Some(provider_use);
                self.queue
                    .push(AppEvent::Report(ReportEvent::Started { provider }));
            }
            ReportWorkerEvent::Preparing { message, .. } => {
                self.queue
                    .push(AppEvent::Report(ReportEvent::Deferred { reason: message }));
            }
            ReportWorkerEvent::Delta { text, .. } => delta.push_str(&text),
            ReportWorkerEvent::Done {
                provider,
                cached,
                finish_reason,
                provider_use,
                report,
                ..
            } => {
                self.report_pending = None;
                self.snapshot.ai.report.generating = false;
                self.snapshot.ai.report.provider = Some(provider.clone());
                self.snapshot.ai.report.provider_use = Some(provider_use.clone());
                self.snapshot.ai.report.cached = cached;
                if let Some(report) = report {
                    // A cached report is returned inline: the core streams no
                    // deltas for a cache hit.
                    delta.clear();
                    self.snapshot.ai.report.text = Some(report.clone());
                    self.queue.push(AppEvent::Report(ReportEvent::Cached {
                        provider: provider.clone(),
                        report,
                    }));
                } else {
                    self.flush_report_delta(delta);
                }
                self.queue.push(AppEvent::Report(ReportEvent::Done {
                    provider,
                    finish_reason,
                    provider_use: Box::new(provider_use),
                }));
            }
            ReportWorkerEvent::Failed {
                message,
                finish_reason,
                ..
            } => {
                if finish_reason == "refusal" {
                    delta.clear();
                    self.snapshot.ai.report.text = None;
                } else {
                    // The text received in this batch comes first: the host
                    // must not learn of it after the stream has ended.
                    self.flush_report_delta(delta);
                }
                self.report_pending = None;
                self.snapshot.ai.report.generating = false;
                self.snapshot.ai.report.error = Some(message.clone());
                self.queue
                    .push(AppEvent::Report(ReportEvent::Failed { message }));
            }
            ReportWorkerEvent::Cancelled { .. } => {
                self.flush_report_delta(delta);
                self.report_pending = None;
                self.snapshot.ai.report.generating = false;
                self.queue.push(AppEvent::Report(ReportEvent::Cancelled));
            }
        }
    }

    /// Publish the report text received so far.
    fn flush_report_delta(&mut self, delta: &mut String) {
        if !delta.is_empty() {
            self.snapshot
                .ai
                .report
                .text
                .get_or_insert_with(String::new)
                .push_str(delta);
            self.queue.push(AppEvent::Report(ReportEvent::Delta {
                text: std::mem::take(delta),
            }));
        }
    }

    #[allow(clippy::too_many_lines)] // One event surface, two guarded domains.
    fn apply_analysis_event(&mut self, event: AnalysisWorkerEvent) {
        let request = event.request_id();
        if let Some((pending, generation)) = self.prioritization_pending
            && pending.get() == request
        {
            self.apply_prioritization_event(event, generation);
            return;
        }
        let Some(pending) = self.analysis_pending.clone() else {
            return;
        };
        if pending.request.get() != request {
            return;
        }
        let task_id = pending.task_id;
        match event {
            AnalysisWorkerEvent::Ack {
                provider_use,
                grounding,
                cached,
                ..
            } => {
                let entry = self
                    .snapshot
                    .ai
                    .analyses
                    .entry(task_id.clone())
                    .or_default();
                entry.busy = true;
                entry.cached = cached;
                entry.grounding = grounding;
                entry.provider_use = Some(provider_use.clone());
                self.queue.push(AppEvent::Analysis(AnalysisEvent::Started {
                    task_id,
                    provider: provider_use.provider_id,
                    cached,
                }));
            }
            AnalysisWorkerEvent::Done {
                interpretation,
                provider_use,
                grounding,
                cached,
                ..
            } => {
                self.analysis_pending = None;
                let entry = self
                    .snapshot
                    .ai
                    .analyses
                    .entry(task_id.clone())
                    .or_default();
                entry.busy = false;
                entry.cached = cached;
                entry.grounding = grounding;
                entry.error = None;
                entry.interpretation = Some(interpretation.clone());
                entry.provider_use = Some(provider_use.clone());
                self.queue
                    .push(AppEvent::Analysis(AnalysisEvent::Completed {
                        task_id,
                        interpretation,
                        cached,
                        provider_use: Box::new(provider_use),
                    }));
            }
            AnalysisWorkerEvent::Failed {
                message,
                retryable,
                provider_use,
                grounding,
                ..
            } => {
                self.analysis_pending = None;
                let entry = self
                    .snapshot
                    .ai
                    .analyses
                    .entry(task_id.clone())
                    .or_default();
                entry.busy = false;
                entry.grounding = grounding;
                entry.provider_use = Some(provider_use);
                entry.error = Some(message.clone());
                self.queue.push(AppEvent::Analysis(AnalysisEvent::Failed {
                    task_id,
                    message,
                    retryable,
                }));
            }
            AnalysisWorkerEvent::Cancelled { .. } => {
                self.analysis_pending = None;
                if let Some(entry) = self.snapshot.ai.analyses.get_mut(&task_id) {
                    entry.busy = false;
                }
                self.queue
                    .push(AppEvent::Analysis(AnalysisEvent::Cancelled { task_id }));
            }
        }
    }

    fn apply_prioritization_event(&mut self, event: AnalysisWorkerEvent, generation: Generation) {
        match event {
            AnalysisWorkerEvent::Ack {
                provider_use,
                grounding,
                ..
            } => {
                self.snapshot.ai.prioritization.busy = true;
                self.snapshot.ai.prioritization.grounding = grounding;
                self.snapshot.ai.prioritization.provider_use = Some(provider_use.clone());
                self.queue
                    .push(AppEvent::Prioritization(PrioritizationEvent::Started {
                        provider: provider_use.provider_id,
                    }));
            }
            AnalysisWorkerEvent::Done {
                interpretation,
                provider_use,
                grounding,
                cached,
                ..
            } => {
                self.prioritization_pending = None;
                if generation != self.evidence_generation {
                    // The issues this ranking describes are gone; showing it
                    // over newer evidence would be a lie.
                    self.snapshot.ai.prioritization =
                        crate::snapshot_ai::PrioritizationSnapshot::default();
                    self.queue
                        .push(AppEvent::Prioritization(PrioritizationEvent::Invalidated));
                    return;
                }
                self.snapshot.ai.prioritization = crate::snapshot_ai::PrioritizationSnapshot {
                    text: Some(interpretation.clone()),
                    provider_use: Some(provider_use),
                    grounding,
                    cached,
                    busy: false,
                    error: None,
                };
                self.queue
                    .push(AppEvent::Prioritization(PrioritizationEvent::Completed {
                        ranking: interpretation,
                        cached,
                    }));
            }
            AnalysisWorkerEvent::Failed {
                message,
                retryable,
                provider_use,
                grounding,
                ..
            } => {
                self.prioritization_pending = None;
                self.snapshot.ai.prioritization.busy = false;
                self.snapshot.ai.prioritization.grounding = grounding;
                self.snapshot.ai.prioritization.provider_use = Some(provider_use);
                self.snapshot.ai.prioritization.error = Some(message.clone());
                self.queue
                    .push(AppEvent::Prioritization(PrioritizationEvent::Failed {
                        message,
                        retryable,
                    }));
            }
            AnalysisWorkerEvent::Cancelled { .. } => {
                self.prioritization_pending = None;
                self.snapshot.ai.prioritization.busy = false;
                self.queue
                    .push(AppEvent::Prioritization(PrioritizationEvent::Cancelled));
            }
        }
    }

    fn apply_fix_plan_event(&mut self, event: FixPlanWorkerEvent) {
        let Some(pending) = self.fix_plan_pending else {
            return;
        };
        if pending.get() != event.request_id() {
            return;
        }
        match event {
            FixPlanWorkerEvent::Ack { provider_use, .. } => {
                self.queue.push(AppEvent::FixPlan(FixPlanEvent::Started {
                    provider: provider_use.provider_id,
                }));
            }
            FixPlanWorkerEvent::Done { plan, .. } => {
                self.fix_plan_pending = None;
                self.snapshot.ai.fix_plan.busy = false;
                let current = self.action_snapshot();
                if plan.scan_fingerprint != current.scan_fingerprint
                    || plan.catalog_fingerprint != current.catalog_fingerprint
                {
                    self.snapshot.ai.fix_plan.plan = None;
                    let message = "The scan or remediation catalog changed while the plan was being generated. Generate a fresh plan.".to_string();
                    self.snapshot.ai.fix_plan.error = Some(message.clone());
                    self.queue.push(AppEvent::FixPlan(FixPlanEvent::Failed {
                        message,
                        retryable: true,
                    }));
                    return;
                }
                self.snapshot.ai.fix_plan.plan = Some(plan.clone());
                self.snapshot.ai.fix_plan.error = None;
                self.queue.push(AppEvent::FixPlan(FixPlanEvent::Completed {
                    plan: Box::new(plan.clone()),
                }));
                if self.snapshot.settings.assistant_may_run_safe_fixes
                    && !self.automation.active()
                    && self.action_pending.is_none()
                {
                    // The user let the assistant act: run the plan's safe
                    // part now. Its Repair entries stay in the plan for the
                    // user's own review.
                    let requests: Vec<ActionRequest> = plan
                        .entries
                        .iter()
                        .map(|entry| ActionRequest {
                            remediation_id: entry.remediation_id.clone(),
                            issue_id: Some(entry.issue_id.clone()),
                        })
                        .collect();
                    let (groups, deferred) = fixed_groups(
                        &requests,
                        &self.snapshot.issues,
                        &self.snapshot.remediations,
                        self.snapshot.is_admin(),
                        MAX_BATCH_ACTIONS,
                    );
                    if !groups.is_empty() {
                        let _ = self.run_fixed_safe_fixes(SafeFixOrigin::FixPlan, groups, deferred);
                    }
                }
            }
            FixPlanWorkerEvent::Failed {
                message, retryable, ..
            } => {
                self.fix_plan_pending = None;
                self.snapshot.ai.fix_plan.busy = false;
                self.snapshot.ai.fix_plan.error = Some(message.clone());
                self.queue.push(AppEvent::FixPlan(FixPlanEvent::Failed {
                    message,
                    retryable,
                }));
            }
            FixPlanWorkerEvent::Cancelled { .. } => {
                self.fix_plan_pending = None;
                self.snapshot.ai.fix_plan.busy = false;
                self.queue.push(AppEvent::FixPlan(FixPlanEvent::Cancelled));
            }
        }
    }

    fn apply_action_event(&mut self, event: ActionWorkerEvent) {
        let Some(pending) = self.action_pending else {
            return;
        };
        if pending.get() != event.request_id() {
            return;
        }
        let automated = self.automation.active() && self.automation.pending;
        if !matches!(&event, ActionWorkerEvent::Done { .. }) {
            self.cases.action_source = None;
        }
        match event {
            ActionWorkerEvent::Prepared { proposal, .. } if automated => {
                self.action_pending = None;
                self.action_pending_review = None;
                self.approve_automation_proposal(proposal);
            }
            ActionWorkerEvent::Prepared { proposal, .. } => {
                self.action_pending = None;
                self.action_pending_review = None;
                if self.workflow.abandoned_review == Some(pending) {
                    self.workflow.abandoned_review = None;
                    let _ = self.discard_proposal(&proposal.proposal_id);
                    return;
                }
                if self.workflow.preparing == Some(pending) {
                    self.workflow.preparing = None;
                    self.workflow.proposal = Some(proposal.proposal_id.clone());
                }
                if proposal_matches(&proposal, &self.action_snapshot()) {
                    self.snapshot.actions.review = Some(proposal.clone());
                    self.snapshot.actions.error = None;
                    self.queue.push(AppEvent::Action(ActionEvent::Proposal {
                        proposal: Box::new(proposal),
                    }));
                } else {
                    if let Some(runtime) = self.workers.actions.as_ref() {
                        let _ = runtime.discard(proposal.proposal_id);
                    }
                    let message =
                        "Discarded a stale remediation preview; review the current issue again"
                            .to_string();
                    self.snapshot.actions.error = Some(message.clone());
                    self.queue
                        .push(AppEvent::Action(ActionEvent::Rejected { message }));
                }
            }
            ActionWorkerEvent::NeedsRepairConfirmation { proposal, .. } => {
                self.action_pending = None;
                self.action_pending_review = None;
                if automated {
                    // Never reached for a planner-chosen action; kept as the
                    // hard stop should one ever be Repair-tier.
                    self.automation.pending = false;
                    self.finish_automation();
                }
                // The broker did NOT consume the preview: it is still
                // reviewable, and nothing ran.
                let review = StagedReview {
                    proposal: proposal.clone(),
                    surface: ReviewSurface::RepairConfirmation,
                };
                if self.restore_review_if_current(review) {
                    self.queue
                        .push(AppEvent::Action(ActionEvent::RepairConfirmationRequired {
                            proposal: Box::new(proposal),
                        }));
                } else {
                    self.queue.push(AppEvent::Action(ActionEvent::Rejected {
                        message: "The remediation preview changed before repair confirmation"
                            .to_string(),
                    }));
                }
            }
            ActionWorkerEvent::Done { execution, .. } => {
                self.finish_action_run(execution, automated);
            }
            ActionWorkerEvent::Failed { message, .. } => {
                self.action_pending = None;
                if automated {
                    self.automation.pending = false;
                    self.queue.push(AppEvent::Action(ActionEvent::Rejected {
                        message: format!("Safe fixes stopped: {message}"),
                    }));
                    self.finish_automation();
                    return;
                }
                let restored = self
                    .action_pending_review
                    .take()
                    .is_some_and(|review| self.restore_review_if_current(review));
                let message = if restored {
                    format!("{message} · the staged action is still available for review")
                } else {
                    message
                };
                self.snapshot.actions.error = Some(message.clone());
                self.queue
                    .push(AppEvent::Action(ActionEvent::Rejected { message }));
            }
        }
    }

    fn apply_action_run(&mut self, event: ActionRunEvent) {
        let first = self
            .snapshot
            .actions
            .active_run
            .as_ref()
            .is_none_or(|run| run.run_id != event.summary.run_id);
        if first && !event.summary.status.terminal() && !self.run_finished(&event.summary.run_id) {
            self.queue.push(AppEvent::Action(ActionEvent::Approved {
                run_id: event.summary.run_id.clone(),
                summary: Box::new(event.summary.clone()),
            }));
            self.snapshot.actions.active_run = Some(event.summary);
            return;
        }
        self.apply_run_summary(event.summary);
    }

    fn apply_catalog_event(&mut self, event: ProviderSetupWorkerEvent) {
        let Some((pending, provider_id)) = self.catalog_pending.clone() else {
            return;
        };
        if pending.get() != event.request_id() {
            return;
        }
        match event {
            ProviderSetupWorkerEvent::Ack { .. } => return,
            ProviderSetupWorkerEvent::ModelsLoaded { catalog, .. } => {
                self.snapshot
                    .provider_setup
                    .catalogs
                    .entry(provider_id.clone())
                    .or_default()
                    .loaded(catalog.clone());
                self.queue
                    .push(AppEvent::Provider(ProviderEvent::ModelCatalog(
                        ModelCatalogEvent::Loaded {
                            provider: provider_id,
                            catalog: Box::new(catalog),
                        },
                    )));
            }
            ProviderSetupWorkerEvent::Failed { message, .. } => {
                let state = self
                    .snapshot
                    .provider_setup
                    .catalogs
                    .entry(provider_id.clone())
                    .or_default();
                state.failed(message.clone());
                // The last good list stays on screen, flagged stale.
                let last = state.catalog.clone();
                self.queue
                    .push(AppEvent::Provider(ProviderEvent::ModelCatalog(
                        ModelCatalogEvent::Failed {
                            provider: provider_id,
                            error: message,
                            last: last.map(Box::new),
                        },
                    )));
            }
            ProviderSetupWorkerEvent::Cancelled { .. } => {
                if let Some(state) = self.snapshot.provider_setup.catalogs.get_mut(&provider_id) {
                    state.loading = false;
                }
                self.queue
                    .push(AppEvent::Provider(ProviderEvent::ModelCatalog(
                        ModelCatalogEvent::Cancelled {
                            provider: provider_id,
                        },
                    )));
            }
        }
        self.catalog_pending = None;
        let retry = self.catalog_throttle.finished();
        if retry
            && let Some((provider, draft)) = self.catalog_retry.take()
            && let Ok(provider) = parse_provider(&provider)
        {
            let _ = self.start_catalog_refresh(provider, draft);
        }
    }

    fn apply_subscription_auth_event(&mut self, event: SubscriptionAuthWorkerEvent) {
        let Some(pending) = self.subscription_auth_pending else {
            return;
        };
        if pending.request.get() != event.operation_id() {
            return;
        }
        match event {
            SubscriptionAuthWorkerEvent::Ack { .. } => {}
            SubscriptionAuthWorkerEvent::StatusLoaded { status, .. } => {
                self.subscription_auth_pending = None;
                self.record_account(status.provider, Some(status.clone()), None);
                self.queue
                    .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                        SubscriptionEvent::Status {
                            status: Box::new(status),
                        },
                    ))));
            }
            SubscriptionAuthWorkerEvent::Completed {
                operation, status, ..
            } => {
                self.subscription_auth_pending = None;
                self.record_account(status.provider, Some(status.clone()), None);
                // The refresh below must observe the CLI's NEW state, not the
                // TTL-cached pre-operation probe: without this invalidation
                // the stale answer re-overwrote the recorded state for the
                // cache's whole TTL (2026-09-03 audit).
                wfdiag_native_ai_provider::ProcessSubscriptionCliStatusSource::new()
                    .invalidate(subscription_cli(status.provider));
                self.queue
                    .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                        SubscriptionEvent::Completed {
                            operation,
                            status: Box::new(status),
                        },
                    ))));
                let _ = self.request_provider_status();
                if completion_refreshes_models(operation) {
                    let _ = self.refresh_model_catalog(
                        &subscription_key(pending.provider),
                        CatalogDraft::default(),
                        true,
                    );
                }
            }
            SubscriptionAuthWorkerEvent::Failed {
                provider,
                operation,
                message,
                ..
            } => {
                self.subscription_auth_pending = None;
                self.record_account(provider, None, Some(message.clone()));
                self.queue
                    .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                        SubscriptionEvent::Failed {
                            provider,
                            operation,
                            error: message,
                        },
                    ))));
            }
            SubscriptionAuthWorkerEvent::Cancelled {
                provider,
                operation,
                ..
            } => {
                self.subscription_auth_pending = None;
                if let Some(account) = self
                    .snapshot
                    .provider_setup
                    .accounts
                    .get_mut(&subscription_key(provider))
                {
                    account.operation = None;
                }
                self.queue
                    .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                        SubscriptionEvent::Cancelled {
                            provider,
                            operation,
                        },
                    ))));
            }
        }
    }

    fn record_account(
        &mut self,
        provider: SubscriptionAuthProvider,
        status: Option<wfdiag_native_ai_chat::SubscriptionAuthStatus>,
        error: Option<String>,
    ) {
        let account = self
            .snapshot
            .provider_setup
            .accounts
            .entry(subscription_key(provider))
            .or_default();
        account.operation = None;
        if let Some(status) = status {
            account.status = Some(status);
            account.error = None;
        }
        if error.is_some() {
            account.error = error;
        }
    }

    fn apply_subscription_install_event(&mut self, event: SubscriptionInstallWorkerEvent) {
        let Some(pending) = self.subscription_install_pending else {
            return;
        };
        if pending.request.get() != event.request_id() {
            return;
        }
        match event {
            SubscriptionInstallWorkerEvent::Ack { .. } => {}
            SubscriptionInstallWorkerEvent::Progress { progress, .. } => {
                self.snapshot.provider_setup.install_progress = Some(progress);
                let _ = progress_label(&progress);
                self.queue
                    .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                        SubscriptionEvent::InstallProgress {
                            progress: Box::new(progress),
                        },
                    ))));
            }
            SubscriptionInstallWorkerEvent::VendorFallbackConfirmationRequired {
                provider,
                reason,
                ..
            } => {
                // A separate, second approval: accepting the first never
                // implies running the vendor's script.
                self.subscription_install_pending = None;
                self.snapshot.provider_setup.install_progress = None;
                self.snapshot.provider_setup.install_prompt =
                    Some(InstallPrompt::VendorFallback { provider, reason });
                self.queue
                    .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                        SubscriptionEvent::InstallFallbackRequired { provider, reason },
                    ))));
            }
            SubscriptionInstallWorkerEvent::Installed { status, .. } => {
                self.subscription_install_pending = None;
                self.snapshot.provider_setup.install_progress = None;
                if verified_install_path(&status.path) {
                    self.record_account(status.provider, Some(status.auth_status()), None);
                    self.snapshot.provider_setup.install_error = None;
                    let provider = status.provider;
                    let signed_in = status.state == SubscriptionAuthState::SignedIn;
                    self.queue
                        .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                            SubscriptionEvent::Installed {
                                status: Box::new(status),
                            },
                        ))));
                    if !signed_in {
                        // Installation never signs in; the next step is
                        // offered, in front of the user, right away.
                        self.queue
                            .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                                SubscriptionEvent::SignInOffered { provider },
                            ))));
                    }
                    wfdiag_native_ai_provider::ProcessSubscriptionCliStatusSource::new()
                        .invalidate(subscription_cli(provider));
                    let _ = self.request_provider_status();
                } else {
                    let error =
                        "The installer did not return a verified absolute CLI path".to_string();
                    self.snapshot.provider_setup.install_error = Some(error.clone());
                    self.queue
                        .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                            SubscriptionEvent::InstallFailed {
                                provider: status.provider,
                                method: pending.method,
                                error,
                            },
                        ))));
                }
            }
            SubscriptionInstallWorkerEvent::Failed {
                provider,
                method,
                message,
                ..
            } => {
                self.subscription_install_pending = None;
                self.snapshot.provider_setup.install_progress = None;
                self.snapshot.provider_setup.install_error = Some(message.clone());
                self.queue
                    .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                        SubscriptionEvent::InstallFailed {
                            provider,
                            method,
                            error: message,
                        },
                    ))));
            }
            SubscriptionInstallWorkerEvent::Cancelled {
                provider, method, ..
            } => {
                self.subscription_install_pending = None;
                self.snapshot.provider_setup.install_progress = None;
                self.queue
                    .push(AppEvent::Provider(ProviderEvent::Subscription(Box::new(
                        SubscriptionEvent::InstallCancelled { provider, method },
                    ))));
            }
        }
    }
}

fn subscription_key(provider: SubscriptionAuthProvider) -> String {
    match provider {
        SubscriptionAuthProvider::Codex => AIProvider::CodexCli.to_string(),
        SubscriptionAuthProvider::ClaudeCode => AIProvider::ClaudeCode.to_string(),
    }
}

/// Take up to [`AI_DRAIN_LIMIT`] events, dropping the receiver when the worker
/// has stopped so a dead channel is not polled forever.
fn take_events<T>(
    receiver: &mut Option<std::sync::mpsc::Receiver<T>>,
    queue: &crate::event::EventQueue,
) -> Vec<T> {
    let mut events = Vec::new();
    let mut disconnected = false;
    if let Some(channel) = receiver.as_ref() {
        for _ in 0..AI_DRAIN_LIMIT {
            match channel.try_recv() {
                Ok(event) => events.push(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
    }
    if disconnected {
        *receiver = None;
    }
    if events.len() == AI_DRAIN_LIMIT {
        queue.wake();
    }
    events
}

#[cfg(test)]
mod catalog_supersede_tests {
    use super::*;
    use crate::AppConfig;
    use crate::ports::mock::MockPorts;
    use std::time::Duration;

    #[test]
    fn superseding_a_catalog_refresh_cancels_the_old_provider() {
        let mocks = MockPorts::new();
        mocks.ai.model_catalog.hold();
        let (mut service, _) = AppService::start(AppConfig::default(), mocks.to_ports()).unwrap();
        assert!(
            service
                .start_catalog_refresh(AIProvider::Ollama, CatalogDraft::default())
                .is_accepted()
        );
        assert!(service.snapshot.provider_setup.catalogs["ollama"].loading);
        assert!(
            service
                .start_catalog_refresh(AIProvider::OpenAI, CatalogDraft::default())
                .is_accepted()
        );
        assert!(
            !service.snapshot.provider_setup.catalogs["ollama"].loading,
            "the superseded provider no longer shows loading"
        );
        assert!(service.snapshot.provider_setup.catalogs["openai"].loading);
        assert_eq!(
            service
                .catalog_pending
                .as_ref()
                .map(|(_, provider)| provider.as_str()),
            Some("openai")
        );
        let events = service.queue.take();
        assert!(events.iter().any(|event| matches!(
            event,
            AppEvent::Provider(ProviderEvent::ModelCatalog(ModelCatalogEvent::Cancelled {
                provider
            })) if provider == "ollama"
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            AppEvent::Provider(ProviderEvent::ModelCatalog(ModelCatalogEvent::Started {
                provider
            })) if provider == "openai"
        )));
        let _ = service.shutdown(Duration::from_secs(2));
    }
}
