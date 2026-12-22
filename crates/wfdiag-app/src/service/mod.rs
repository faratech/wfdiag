//! The application service: one command in, one event stream out.
//!
//! # Threading model
//!
//! The service is a **single-threaded core owned by the host**. It is `!Sync`
//! by construction (`&mut self` for [`AppService::dispatch`] and
//! [`AppService::drain`]) and must live on one thread — for a GUI shell, the UI
//! thread.
//!
//! * [`AppService::dispatch`] never blocks. It validates against the local
//!   state machines, hands work to a worker runtime or the scan executor, and
//!   returns a [`DispatchOutcome`] immediately.
//! * Workers wake the host through [`AppEventReceiver::set_wake_handler`]. The
//!   event buses and the settings runtime call it themselves; the crates that
//!   answer on a bare channel are covered by one
//!   [`ReplyWatcher`](crate::replies) thread that ticks only while something is
//!   outstanding.
//! * [`AppService::drain`] is the *only* place worker output is read, the only
//!   place [`AppSnapshot`] is mutated, and the only place staleness is judged.
//!   A host that receives an event never has to ask whether it is current.

mod ai;
mod cases;
mod checklist;
mod connections;
mod dropout;
#[cfg(feature = "validation")]
mod exit_record;
mod local_setup;
mod ondevice_setup;
mod performance;
mod processes;
mod review;
mod scan_offer;
#[cfg(feature = "validation")]
mod scan_timings;
mod workflow;

use crate::command::{
    AppCommand, DispatchOutcome, ProviderCredentialCommand, RejectReason, UpdateCheckReason,
    WorkerKind,
};
use crate::config::AppConfig;
use crate::domain::actions::{PendingVerification, StagedReview, verification_result};
use crate::domain::ai_intent::PendingAiIntent;
use crate::domain::automation::Automation;
use crate::domain::catalog::RefreshThrottle;
use crate::domain::consent::{ChatAttempt, PendingConsent, PendingPolicyWrite};
use crate::domain::history::{
    RetentionPolicy, VerificationState, auto_save_allowed, build_scan_record, scan_concurrency,
    scan_kind_history_tag,
};
use crate::domain::invalidation::Invalidation;
use crate::domain::issues::{IssueTracker, preserve_unchecked_verdicts};
use crate::domain::providers::OnDevicePreferenceGate;
use crate::domain::scan::{RunOutcome, ScanPolicy, ScanState, select_scan_tasks, task_runnable};
use crate::domain::startup::{StartupReadiness, StartupScanGate};
use crate::domain::subscriptions::SignInRequirement;
use crate::domain::update::{START_DELAY, UpdateSchedule, schedule};
use crate::event::SafeFixOrigin;
use crate::event::{
    ActionEvent, AppEvent, AppEventReceiver, EventQueue, ExportEvent, HistoryEvent, HistoryRequest,
    IssuesEvent, MonitorEvent, ProviderEvent, ScanEvent, SettingsEvent as SettingsFact,
    SystemEvent, UpdateEvent,
};
use crate::ids::{Epoch, Generation, Generations, RequestId, RequestIds};
use crate::ports::AppPorts;
use crate::ports::monitor::ProcessDetail;
use crate::ports::monitor::{NetworkTable, ProcessQuery, ProcessQueryOutcome};
use crate::replies::{PendingReplies, ReplyFailure, ReplyTimeout, ReplyWatcher};
use crate::snapshot::AppSnapshot;
use crate::workers::{AppWorkers, WorkerStopRecord};
use ai::{CatalogDraft, PendingAnalysis, PendingSubscriptionAuth, PendingSubscriptionInstall};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use wfdiag_native_ai_provider::AIProviderStatus;
use wfdiag_native_ai_provider::SubscriptionProbes;
use wfdiag_native_ai_provider::parse_provider_preference;
use wfdiag_native_diagnostics::{DiagnosticRuntime, ScanKind};
use wfdiag_native_export::{ExportRequest, ExportRequestKind};
use wfdiag_native_history::{
    ComparisonResult, ComparisonSummary, HistoryInventory, ScanRecord, TaskDiffProjection,
    TaskTrend,
};
use wfdiag_native_issues::SharedScanEvidence;
use wfdiag_native_issues::projection::newly_critical;
use wfdiag_native_remediation::broker::ActionSnapshot;
use wfdiag_native_settings::{
    AppSettings, ProviderKeyId, SettingsCommand, SettingsEvent, SettingsService, SettingsUpdate,
};
use wfdiag_native_system::{SystemPayload, SystemRequest, SystemRequestKind};
use wfdiag_native_update::UpdateOutcome;
use wfdiag_ui_core::UiEvent;

/// How many events one drain accepts from a single unbuffered channel before
/// yielding, so a saturated worker cannot starve the host.
const CHANNEL_DRAIN_LIMIT: usize = 256;

/// Why the service could not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppStartError {
    /// The scan executor's Tokio runtime could not be created. Without it no
    /// scan can ever run, so this is the one fatal startup failure.
    Executor(String),
}

impl std::fmt::Display for AppStartError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Executor(reason) => {
                write!(formatter, "the scan executor could not start: {reason}")
            }
        }
    }
}

impl std::error::Error for AppStartError {}

/// What teardown achieved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Per-worker stop results, in teardown order. Workers that never
    /// started are absent.
    pub workers: Vec<WorkerStopRecord>,
    /// Whether the reply watcher exited inside its budget.
    pub watcher_stopped: bool,
    /// Whether the AI chat and report runtimes — joined through detached
    /// reapers, so they carry no `WorkerKind` record — exited inside their
    /// stop budget. `true` when no AI runtime was running.
    pub ai_stopped_within_budget: bool,
    /// Action outcomes were accounted for and all queued audit entries reached the sink.
    pub audit_drained: bool,
    /// How long teardown took.
    pub elapsed: Duration,
}

impl ShutdownReport {
    /// Whether every worker stopped inside its budget.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.watcher_stopped
            && self.ai_stopped_within_budget
            && self.audit_drained
            && self
                .workers
                .iter()
                .all(|record| record.stopped_within_budget)
    }
}

/// What applies while a settings document exists but cannot be read.
///
/// The defaults would save the next scan, trim History to the default thirty
/// scans and switch the assistant on. The user may have chosen otherwise on
/// all three, and a trim cannot be undone. So until they open Settings and
/// save: nothing is added to History, the assistant is off, and the limit is
/// the largest one, so that saving this document cannot shrink History.
/// Saved scans stay readable.
fn settings_when_unreadable() -> AppSettings {
    AppSettings {
        auto_save: false,
        ai_enabled: false,
        history_limit: UNREADABLE_SETTINGS_HISTORY_LIMIT,
        ..AppSettings::default()
    }
}

/// The largest limit History honours (see
/// `wfdiag_native_history::effective_history_limit`).
const UNREADABLE_SETTINGS_HISTORY_LIMIT: u32 = 500;

/// The longest [`AppService::shutdown`] can take with `budget` per worker:
/// five joined workers (issues, export, system, History, settings), the
/// reply watcher and the scan executor (including final action delivery)
/// each get `budget`, and the chat and
/// report runtimes get the fixed AI stop budget. A host that must finish
/// inside a deadline (an elevated copy waiting to take over) checks this.
#[must_use]
pub const fn worst_case_shutdown(budget: Duration) -> Duration {
    const BUDGETED_STEPS: u32 = 7;
    const AI_RUNTIMES: u32 = 2;
    budget
        .saturating_mul(BUDGETED_STEPS)
        .saturating_add(crate::ports::ai::AI_STOP_BUDGET.saturating_mul(AI_RUNTIMES))
}

/// What a host keeps for the moment its session ends: Windows gives no time
/// to tear anything down in order, and the host's own state may be out of
/// reach from where it learns of it.
///
/// It only waits for writes already queued. It reads nothing, changes no
/// state and is safe to call from any thread, any number of times.
#[derive(Clone)]
pub struct ExitFlush {
    audit: Arc<crate::ports::audit::AuditQueue>,
    history: Option<Arc<wfdiag_native_history::NativeHistoryRuntime>>,
}

impl ExitFlush {
    /// Wait up to `budget` for queued History and action audit writes.
    #[must_use]
    pub fn run(&self, budget: Duration) -> bool {
        let started = Instant::now();
        self.history
            .as_ref()
            .is_none_or(|history| history.flush(budget))
            && self.audit.flush(budget.saturating_sub(started.elapsed()))
    }
}

impl std::fmt::Debug for ExitFlush {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExitFlush")
            .field("history", &self.history.is_some())
            .finish_non_exhaustive()
    }
}

fn invalid_history_selection() -> DispatchOutcome {
    DispatchOutcome::Rejected(RejectReason::Invalid {
        detail: "Select a saved session and review it again before deleting.".into(),
    })
}

fn history_busy() -> DispatchOutcome {
    DispatchOutcome::Rejected(RejectReason::Busy {
        detail: "Wait for the current History change to finish.".into(),
    })
}

/// What one history reply carries.
enum HistoryPayload {
    Unit(Result<(), String>),
    Summaries(Result<Option<HistoryInventory>, String>),
    Record(Result<Box<ScanRecord>, String>),
    Comparison(Result<Box<ComparisonResult>, String>),
    ComparisonSummary(Result<Box<ComparisonSummary>, String>),
    OptionalComparison(Result<Option<Box<ComparisonResult>>, String>),
    TaskDiff(Result<Arc<TaskDiffProjection>, String>),
    Trends(Result<Vec<TaskTrend>, String>),
}

/// A message produced by a worker reply or a background task, before any
/// staleness guard has run.
enum Internal {
    Processes(RequestId, processes::Reply),
    ChatGptAccount {
        refresh_provider: bool,
        request: RequestId,
    },
    ScanStarted {
        session_id: String,
        kind: ScanKind,
        total: usize,
    },
    ScanStartFailed {
        error: String,
    },
    ScanFinished {
        session_id: String,
        cancelled: bool,
        evidence: Result<SharedScanEvidence, String>,
    },
    ScanCancelFinished {
        session_id: String,
        error: Option<String>,
    },
    Elevation(Result<bool, String>),
    History {
        request: RequestId,
        kind: HistoryRequest,
        /// The scan a label/tag write targeted, echoed back for the host.
        scan_id: Option<String>,
        payload: HistoryPayload,
    },
    OnDeviceSetup(ondevice_setup::Reply),
    Setup(local_setup::Reply),
    Dropout(RequestId, dropout::Reply),
    RecordingExpired(RequestId),
    RecordingEvents {
        request: RequestId,
        events: Option<performance::Correlation>,
    },
    BootObserved(wfdiag_native_issues::guidance::Boot),
    KnownGood {
        request: RequestId,
        reading: bool,
        result: Result<Option<Arc<wfdiag_native_issues::guidance::Case>>, String>,
    },
    RecentCases {
        request: RequestId,
        result: Result<Vec<wfdiag_native_issues::guidance::Case>, String>,
    },
    CaseSaved {
        request: RequestId,
        result: Result<(), String>,
    },
    HistoryAutoSave {
        session_id: String,
        result: Result<wfdiag_native_history::SaveOutcome, String>,
    },
    Update {
        request: RequestId,
        outcome: Result<Option<UpdateOutcome>, String>,
    },
    ProviderStatus {
        request: RequestId,
        status: Result<Box<AIProviderStatus>, String>,
    },
    SubscriptionAccounts {
        request: RequestId,
        probes: Result<SubscriptionProbes, String>,
    },
    ProviderPreference {
        request: RequestId,
        preference: String,
        status: Result<Box<AIProviderStatus>, String>,
    },
    ProviderCacheCleared {
        request: RequestId,
        result: Result<(), String>,
    },
    ProviderOllamaModels {
        request: RequestId,
        models: Result<Vec<String>, String>,
    },
    /// The report's optional history baseline finished resolving.
    ReportBaseline {
        request: RequestId,
        generation: Box<wfdiag_native_ai_report::ReportGeneration>,
        comparison: Option<Box<ComparisonResult>>,
    },
    ProcessPage {
        request: RequestId,
        outcome: Result<ProcessQueryOutcome, String>,
    },
    NetworkConnections {
        request: RequestId,
        connections: Result<NetworkTable, String>,
    },
    ProcessDetail {
        request: RequestId,
        pid: u32,
        stamp: Option<i64>,
        detail: Result<ProcessDetail, String>,
    },
}

fn failure_text(failure: ReplyFailure) -> String {
    failure.to_string()
}

/// What a settings request was for, so its reply can be interpreted.
enum SettingsRequestKind {
    Load,
    Save {
        echo: Box<AppSettings>,
        /// This save repairs a document that could not be read.
        repair: bool,
    },
    Update {
        sync_provider: bool,
    },
    /// A credential command; Store and Clear name the key they change.
    Credential(Option<(ProviderKeyId, bool)>),
}

/// The application service.
// The flags are independent lifecycle facts owned by different domains
// (started, terminating, one outstanding issue request); merging them would
// couple domains that have nothing to do with each other.
#[allow(clippy::struct_excessive_bools)]
pub struct AppService {
    chatgpt_pending: Option<(RequestId, tokio_util::sync::CancellationToken)>,
    config: AppConfig,
    ports: AppPorts,
    audit_queue: Arc<crate::ports::audit::AuditQueue>,
    settings_service: SettingsService,
    workers: AppWorkers,
    queue: Arc<EventQueue>,
    watcher: ReplyWatcher,
    replies: PendingReplies<Internal>,
    executor: Option<tokio::runtime::Runtime>,
    internal_tx: mpsc::Sender<Internal>,
    internal_rx: mpsc::Receiver<Internal>,
    snapshot: AppSnapshot,
    monitor_demand: bool,
    processes: processes::Runtime,
    dropout: Option<dropout::Active>,
    performance: performance::PerformanceState,
    scan: ScanState,
    issues: IssueTracker,
    startup_gate: StartupScanGate,
    startup_scan_allowed: bool,
    requests: RequestIds,
    system_info_request: Option<RequestId>,
    architecture_request: Option<RequestId>,
    settings_requests: HashMap<u64, SettingsRequestKind>,
    /// The settings the read model held before the first repairing save of an
    /// unreadable `settings.json`; restored if that save fails.
    settings_repair_base: Option<Box<AppSettings>>,
    /// The settings document could not be parsed at start and has not been
    /// saved since.
    settings_unreadable: bool,
    export_requests: Vec<u64>,
    history_verification: Option<wfdiag_native_history::Verification>,
    history_latest: HashMap<HistoryRequest, RequestId>,
    /// Why a Clear failed, while no listing has been applied since. The
    /// next one, whoever asked for it, shows what survived: this failure
    /// goes on screen beside it and the open session is taken back if its
    /// record is among the survivors. Kept as the text itself: a listing
    /// that fails in between must not replace it with its own error.
    history_recovering: Option<String>,
    cases: cases::CaseState,
    // A passive status refresh supersedes older observations only. It must
    // never discard an accepted preference change or its persistence.
    provider_preference_request: Option<RequestId>,
    provider_status_request: Option<RequestId>,
    ollama_models_request: Option<RequestId>,
    ondevice_setup: ondevice_setup::SetupState,
    local_setup: local_setup::SetupState,
    subscription_accounts_request: Option<RequestId>,
    /// The last sign-in requirement announced, so a refresh that changes
    /// nothing does not re-raise a dismissed banner.
    last_sign_in_requirement: Option<SignInRequirement>,
    // An explicit request can join a pending startup check. If the worker
    // suppressed it, the explicit request is still owed one real check.
    update_request: Option<(RequestId, UpdateCheckReason)>,
    process_page_request: Option<RequestId>,
    network_request_id: Option<RequestId>,
    connection_watch: connections::Watch,
    process_detail_request: Option<RequestId>,
    /// The scan whose issues are currently projected; a projection for a
    /// different scan compares against the previous one for escalations.
    projected_issue_session: Option<String>,
    // A new projection can arrive before history finalization releases the
    // scan slot needed for verification. Consume this intent exactly once.
    after_scan_pending: Option<Epoch>,
    update_startup_due: Option<Instant>,
    started: bool,
    terminating: bool,
    /// Teardown ran (asked for, or on drop), so it must not run again.
    stopped: bool,

    // ---- AI, remediation, and provider setup ---------------------------
    /// Versions the committed evidence a proposal or a ranking is bound to.
    evidence_generations: Generations,
    evidence_generation: Generation,
    ai_review: review::ReviewState,
    chat_turns: RequestIds,
    chat_turn: Option<RequestId>,
    chat_pending: Option<RequestId>,
    chat_attempt: Option<ChatAttempt>,
    /// The original question stays in the service and is retired with its evidence.
    scan_question: Option<(RequestId, String)>,
    workflow: workflow::Run,
    chat_consent: Option<PendingConsent>,
    chat_policy_write: Option<(RequestId, PendingPolicyWrite)>,
    pending_intent: Option<PendingAiIntent>,
    report_pending: Option<RequestId>,
    analysis_pending: Option<PendingAnalysis>,
    prioritization_pending: Option<(RequestId, Generation)>,
    fix_plan_pending: Option<RequestId>,
    action_pending: Option<RequestId>,
    action_pending_review: Option<StagedReview>,
    /// The safe-fix automation layer (see `domain::automation`).
    automation: Automation,
    /// A finished run whose fixed issues are being re-checked.
    verification: Option<PendingVerification>,
    /// Memoized `action_snapshot` keyed by (committed session, evidence
    /// generation); fingerprinting every task output is not free.
    #[allow(clippy::type_complexity)]
    action_snapshot_cache: Option<((Option<String>, u64, bool, usize), ActionSnapshot)>,
    catalog_pending: Option<(RequestId, String)>,
    catalog_throttle: RefreshThrottle,
    catalog_retry: Option<(String, CatalogDraft)>,
    subscription_auth_pending: Option<PendingSubscriptionAuth>,
    subscription_install_pending: Option<PendingSubscriptionInstall>,
}

impl std::fmt::Debug for AppService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AppService")
            .field("phase", &self.snapshot.scan_phase)
            .field("terminating", &self.terminating)
            .finish_non_exhaustive()
    }
}

/// A host whose window was closed lets the service go without a chance to
/// call [`AppService::shutdown`]. The writes already queued for History are
/// the user's, so wait for them here too, inside the configured budget.
impl Drop for AppService {
    fn drop(&mut self) {
        if self.stopped || std::thread::panicking() {
            return;
        }
        let _ = self.stop_workers(self.config.shutdown_budget, true);
    }
}

impl AppService {
    /// Start every worker and return the service plus the host's event handle.
    ///
    /// The settings document is loaded **synchronously** here so the returned
    /// snapshot already carries the persisted theme; a shell can paint its
    /// first frame correctly instead of flashing the default one.
    ///
    /// # Errors
    ///
    /// Returns [`AppStartError::Executor`] when the scan executor's runtime
    /// cannot be created. Every other worker failure is recorded in the
    /// snapshot and rejected per command instead of failing the whole start.
    // Every runtime is started in this one place, in order.
    #[allow(clippy::too_many_lines)]
    pub fn start(
        config: AppConfig,
        ports: AppPorts,
    ) -> Result<(Self, AppEventReceiver), AppStartError> {
        let queue = EventQueue::new(config.event_capacity);
        let receiver = AppEventReceiver::new(Arc::clone(&queue));

        let settings_service = SettingsService::new(
            Arc::clone(&ports.settings_storage),
            Arc::clone(&ports.credentials),
            Arc::clone(&ports.settings_validator),
        );
        let settings_unreadable = Self::settings_document_unreadable(&settings_service);
        let mut snapshot = Self::initial_snapshot(&settings_service);
        let executor = Self::diagnostic_executor(config.executor_threads)?;
        let retention = RetentionPolicy::from(&snapshot.settings);
        let (workers, failures) =
            AppWorkers::start(&config, &ports, &settings_service, retention, &queue);
        for failure in failures {
            snapshot.record_worker_error(failure.worker, failure.detail);
        }
        snapshot.catalog.clone_from(&workers.catalog);
        snapshot.remediations.clone_from(&workers.remediations);
        snapshot.monitor.available = workers.monitor.is_some();
        snapshot.window_visible = true;

        let watcher = ReplyWatcher::start(&queue, config.reply_poll_interval);
        let (internal_tx, internal_rx) = mpsc::channel();
        let mut service = Self {
            replies: PendingReplies::new(config.reply_timeout)
                .with_waker(std::task::Waker::from(Arc::clone(&queue))),
            config,
            audit_queue: crate::ports::audit::AuditQueue::new(Arc::clone(&ports.audit)),
            ports,
            settings_service,
            workers,
            queue,
            watcher,
            executor: Some(executor),
            internal_tx,
            internal_rx,
            snapshot,
            monitor_demand: true,
            processes: processes::Runtime::default(),
            dropout: None,
            performance: performance::PerformanceState::default(),
            scan: ScanState::new(),
            issues: IssueTracker::new(),
            startup_gate: StartupScanGate::default(),
            startup_scan_allowed: false,
            requests: RequestIds::new(),
            system_info_request: None,
            architecture_request: None,
            settings_requests: HashMap::new(),
            settings_repair_base: None,
            settings_unreadable,
            export_requests: Vec::new(),
            history_verification: None,
            history_latest: HashMap::new(),
            history_recovering: None,
            cases: cases::CaseState::default(),
            provider_preference_request: None,
            provider_status_request: None,
            ollama_models_request: None,
            ondevice_setup: ondevice_setup::SetupState::default(),
            local_setup: local_setup::SetupState::default(),
            subscription_accounts_request: None,
            last_sign_in_requirement: None,
            update_request: None,
            process_page_request: None,
            network_request_id: None,
            connection_watch: connections::Watch::default(),
            process_detail_request: None,
            projected_issue_session: None,
            after_scan_pending: None,
            update_startup_due: None,
            started: false,
            terminating: false,
            stopped: false,
            evidence_generations: Generations::new(),
            evidence_generation: Generation::from_raw(0),
            ai_review: review::ReviewState::default(),
            chat_turns: RequestIds::new(),
            chat_turn: None,
            chat_pending: None,
            chat_attempt: None,
            scan_question: None,
            workflow: workflow::Run::default(),
            chat_consent: None,
            chat_policy_write: None,
            pending_intent: None,
            report_pending: None,
            analysis_pending: None,
            prioritization_pending: None,
            fix_plan_pending: None,
            action_pending: None,
            action_pending_review: None,
            automation: Automation::default(),
            verification: None,
            action_snapshot_cache: None,
            catalog_pending: None,
            catalog_throttle: RefreshThrottle::new(),
            catalog_retry: None,
            chatgpt_pending: None,
            subscription_auth_pending: None,
            subscription_install_pending: None,
        };
        service.initialize_workers();
        Ok((service, receiver))
    }

    fn initialize_workers(&mut self) {
        self.follow_history_queue();
        self.adopt_rehydrated_actions();
        self.record_ai_worker_errors();
        self.request_system_identity();
        self.start_chatgpt_accounts();
    }

    /// The read model. Valid immediately after [`Self::drain`].
    #[must_use]
    pub const fn snapshot(&self) -> &AppSnapshot {
        &self.snapshot
    }

    /// A small activity summary with monotonic start times for the visible clock.
    #[must_use]
    pub fn scan_activity(&self) -> Option<crate::domain::scan::ScanActivity> {
        self.scan.activity()
    }

    /// A second handle on the event stream, for another thread's wake wiring.
    #[must_use]
    pub fn events(&self) -> AppEventReceiver {
        AppEventReceiver::new(Arc::clone(&self.queue))
    }

    /// Route one command. Never blocks.
    #[allow(clippy::too_many_lines)]
    pub fn dispatch(&mut self, command: AppCommand) -> DispatchOutcome {
        if self.terminating && !matches!(command, AppCommand::Shutdown) {
            return DispatchOutcome::Rejected(RejectReason::Terminating);
        }
        // Don't acknowledge an edit to the temporary, annotation-free
        // view of a case while its previous contents are being recovered.
        if matches!(
            command,
            AppCommand::UpdateCase { .. }
                | AppCommand::ChooseCaseDevice { .. }
                | AppCommand::RateRecheck { .. }
                | AppCommand::RecheckCase
                | AppCommand::AttachRecording
        ) && let Some(reason) = self.case_edit_blocker()
        {
            return DispatchOutcome::Rejected(reason);
        }
        if matches!(
            command,
            AppCommand::ChatSend { .. }
                | AppCommand::PrepareWorkflow { .. }
                | AppCommand::GenerateReport { .. }
                | AppCommand::AnalyzeDiagnostic { .. }
                | AppCommand::PrioritizeIssues { .. }
                | AppCommand::GenerateFixPlan
                | AppCommand::ReviewAiRequest { accepted: true }
                | AppCommand::RespondAiReview { accepted: true, .. }
        ) {
            if wfdiag_native_ai_provider::retired_preview(
                &self.snapshot.settings.preferred_ai_provider,
            ) {
                return DispatchOutcome::Rejected(RejectReason::NotReady {
                    detail: wfdiag_native_ai_provider::PREVIEW_DISABLED.into(),
                });
            }
            if self.snapshot.provider_setup.ondevice_setup.busy() {
                return DispatchOutcome::Rejected(RejectReason::Busy {
                    detail: "Wait for Windows AI preparation or cancel it in Settings > Providers."
                        .into(),
                });
            }
        }
        self.queue.mark_changes(match &command {
            AppCommand::Processes(_) => crate::SnapshotChanges::PROCESSES,
            AppCommand::Checklist(_) | AppCommand::KeepNextScanPrivate(_) => {
                crate::SnapshotChanges::SCAN
            }
            AppCommand::Dropout(_)
            | AppCommand::MonitorPresentation { .. }
            | AppCommand::StartMinimizedRecording
            | AppCommand::TrayRecording(_)
            | AppCommand::StartRecording
            | AppCommand::MarkSlowdown
            | AppCommand::StopRecording
            | AppCommand::AttachRecording
            | AppCommand::DiscardRecording
            | AppCommand::MonitorRefresh
            | AppCommand::SetMonitorDemand { .. }
            | AppCommand::SetMonitorPaused { .. }
            | AppCommand::WindowVisibility { .. }
            | AppCommand::RequestProcessPage(_)
            | AppCommand::SetConnectionsVisible { .. }
            | AppCommand::RequestNetworkConnections
            | AppCommand::RequestProcessDetail { .. } => crate::SnapshotChanges::MONITOR,
            AppCommand::PrepareApplicationHelp
            | AppCommand::PrepareCaseHelp { .. }
            | AppCommand::ReviewAiRequest { .. }
            | AppCommand::RespondAiReview { .. }
            | AppCommand::Workflow { .. }
            | AppCommand::PrepareWorkflow { .. }
            | AppCommand::AnswerFullScan { .. }
            | AppCommand::ChatSend { .. }
            | AppCommand::ChatCancel
            | AppCommand::ChatReset
            | AppCommand::CloudFallbackDecision { .. } => crate::SnapshotChanges::AI_CHAT,
            AppCommand::GenerateReport { .. } | AppCommand::CancelReport => {
                crate::SnapshotChanges::AI_REPORT
            }
            AppCommand::AnalyzeDiagnostic { .. }
            | AppCommand::CancelAnalysis
            | AppCommand::PrioritizeIssues { .. }
            | AppCommand::GenerateFixPlan
            | AppCommand::CancelFixPlan => crate::SnapshotChanges::AI_ANALYSIS,
            AppCommand::InspectApplication(_)
            | AppCommand::ReviewHistoryDeletion(_)
            | AppCommand::DeleteHistoryScan(_)
            | AppCommand::ListHistory
            | AppCommand::VerifyHistory
            | AppCommand::CancelHistoryVerification
            | AppCommand::LoadHistoryScan { .. }
            | AppCommand::CompareHistory { .. }
            | AppCommand::CompareCurrentToLatest
            | AppCommand::ClearHistoryComparison
            | AppCommand::HistoryTaskDiff { .. }
            | AppCommand::SaveHistoryLabel { .. }
            | AppCommand::SaveHistoryTags { .. }
            | AppCommand::HistoryTrends { .. }
            | AppCommand::ClearHistory => crate::SnapshotChanges::HISTORY,
            AppCommand::LoadSettings
            | AppCommand::SaveSettings { .. }
            | AppCommand::UpdateSetting { .. }
            | AppCommand::ProviderCredential { .. } => crate::SnapshotChanges::SETTINGS,
            AppCommand::TestWindowsAi
            | AppCommand::ReviewOnDeviceSetup(_)
            | AppCommand::ConfirmOnDeviceSetup(_)
            | AppCommand::CancelOnDeviceSetup
            | AppCommand::PrepareLocalSetup
            | AppCommand::ConfirmLocalSetup
            | AppCommand::CancelLocalSetup
            | AppCommand::UndoLocalSetup
            | AppCommand::RequestProviderStatus
            | AppCommand::SetProviderPreference { .. }
            | AppCommand::ClearAiCache { .. }
            | AppCommand::ListOllamaModels
            | AppCommand::RefreshModelCatalog { .. }
            | AppCommand::CancelModelCatalog
            | AppCommand::SubscriptionAuth { .. }
            | AppCommand::CancelSubscriptionAuth
            | AppCommand::InstallSubscriptionCli { .. }
            | AppCommand::ConfirmSubscriptionInstall { .. }
            | AppCommand::CancelSubscriptionInstall => crate::SnapshotChanges::PROVIDERS,
            AppCommand::CheckForUpdates { .. } => crate::SnapshotChanges::UPDATES,
            AppCommand::RequestSystemInfo | AppCommand::RequestArchitecture => {
                crate::SnapshotChanges::HOST
            }
            AppCommand::ExportResults { .. } | AppCommand::RestartAsAdmin => {
                crate::SnapshotChanges::NONE
            }
            _ => crate::SnapshotChanges::ALL,
        });
        let outcome = match command {
            AppCommand::Processes(action) => self.process_action(action),
            AppCommand::Start { startup_scan } => self.start_host(startup_scan),
            AppCommand::WindowVisibility { visible } => self.set_window_visible(visible),
            AppCommand::Shutdown => self.begin_shutdown(),

            AppCommand::Checklist(action) => self.checklist_action(action),
            AppCommand::KeepNextScanPrivate(enabled) => {
                if self.scan.is_busy() {
                    DispatchOutcome::Rejected(RejectReason::Busy {
                        detail: "Finish this scan before choosing how to save the next scan."
                            .into(),
                    })
                } else {
                    self.snapshot.next_scan_private = enabled;
                    DispatchOutcome::accepted()
                }
            }
            AppCommand::StartScan { kind } => self.start_scan(kind, None),
            AppCommand::StartTargetedScan { task_ids } => {
                self.start_scan(ScanKind::Targeted, Some(task_ids))
            }
            AppCommand::CancelScan => self.cancel_scan(),
            AppCommand::RefreshIssues => self.refresh_issues(),

            AppCommand::ResumeCase { session_id } => self.resume_case(&session_id),
            AppCommand::UpdateCase {
                session_id,
                note,
                resolved,
            } => self.update_case(&session_id, &note, resolved),
            AppCommand::ChooseCaseDevice { session_id, device } => {
                self.choose_case_device(&session_id, device)
            }
            AppCommand::RateRecheck { checkpoint, answer } => {
                self.rate_recheck(&checkpoint, answer)
            }
            AppCommand::RecheckCase => self.recheck_case(),
            AppCommand::CheckAfterRestart { session_id } => self.check_after_restart(&session_id),
            AppCommand::DismissRestartCheck => {
                if let Some(offer) = self.snapshot.guidance.restart_offer.take() {
                    self.snapshot
                        .guidance
                        .dismissed_restarts
                        .insert(offer.session_id.clone());
                }
                DispatchOutcome::accepted()
            }
            AppCommand::AnswerFollowUp { session_id, choice } => {
                self.answer_follow_up(&session_id, choice)
            }
            AppCommand::SetKnownGood { session_id } => self.set_known_good(session_id),
            AppCommand::ListHistory => self.list_history(false),
            AppCommand::VerifyHistory => self.list_history(true),
            AppCommand::CancelHistoryVerification => self.cancel_history_verification(),
            AppCommand::LoadHistoryScan { scan_id } => self.history_load(scan_id),
            AppCommand::CompareHistory {
                current_id,
                previous_id,
                summary_only,
            } => self.history_compare(current_id, previous_id, summary_only),
            AppCommand::CompareCurrentToLatest => self.history_compare_to_latest(),
            AppCommand::ClearHistoryComparison => {
                self.clear_history_comparison();
                DispatchOutcome::accepted()
            }
            AppCommand::HistoryTaskDiff {
                current_id,
                previous_id,
                task_id,
            } => self.history_task_diff(current_id, previous_id, task_id),
            AppCommand::SaveHistoryLabel { scan_id, label } => self.history_label(scan_id, label),
            AppCommand::SaveHistoryTags { scan_id, tags } => self.history_tags(scan_id, tags),
            AppCommand::HistoryTrends { limit } => self.history_trends(limit),
            AppCommand::ReviewHistoryDeletion(id) => self.review_history_deletion(id),
            AppCommand::DeleteHistoryScan(review) => self.delete_history_scan(&review),
            AppCommand::ClearHistory => self.history_clear(),

            AppCommand::Dropout(action) => self.dropout_action(action),
            AppCommand::MonitorPresentation {
                window,
                tray_controls,
            } => self.monitor_presentation(window, tray_controls),
            AppCommand::StartRecording => self.start_recording(false),
            AppCommand::StartMinimizedRecording => self.start_recording(true),
            AppCommand::TrayRecording(action) => self.tray_recording(action),
            AppCommand::MarkSlowdown => self.mark_slowdown(),
            AppCommand::StopRecording => self.finish_recording(),
            AppCommand::AttachRecording => self.attach_recording(),
            AppCommand::DiscardRecording => self.discard_recording(),
            AppCommand::MonitorRefresh => self.monitor_refresh(),
            AppCommand::SetMonitorPaused { paused } => self.set_monitor_paused(paused),
            AppCommand::SetMonitorDemand { active } => {
                if self.monitor_demand != active {
                    self.monitor_demand = active;
                    self.process_visibility();
                }
                self.apply_monitor_activity()
            }
            AppCommand::RequestProcessPage(query) => self.request_process_page(query),
            AppCommand::SetConnectionsVisible { visible } => self.set_connections_visible(visible),
            AppCommand::RequestNetworkConnections => self.request_network_connections(),
            AppCommand::RequestProcessDetail { pid } => self.request_process_detail(pid),

            AppCommand::ChatGptAccount(command) => self.chatgpt_account(command),
            AppCommand::TestWindowsAi => self.test_windows_ai(),
            AppCommand::ReviewOnDeviceSetup(engine) => self.review_ondevice_setup(engine),
            AppCommand::ConfirmOnDeviceSetup(engine) => self.confirm_ondevice_setup(engine),
            AppCommand::CancelOnDeviceSetup => self.cancel_ondevice_setup(),
            AppCommand::PrepareLocalSetup => self.prepare_local_setup(),
            AppCommand::ConfirmLocalSetup => self.confirm_local_setup(),
            AppCommand::CancelLocalSetup => self.cancel_local_setup(),
            AppCommand::UndoLocalSetup => self.undo_local_setup(),
            AppCommand::RequestProviderStatus => self.request_provider_status(),
            AppCommand::SetProviderPreference { preference } => {
                self.set_provider_preference(preference)
            }
            AppCommand::ClearAiCache { session_id } => self.clear_ai_cache(session_id),
            AppCommand::ListOllamaModels => self.list_ollama_models(),

            AppCommand::LoadSettings => self.settings_load(),
            AppCommand::SaveSettings(settings) => self.settings_save(settings, false),
            AppCommand::UpdateSetting(update) => self.settings_update(update),
            AppCommand::ProviderCredential(action) => self.settings_credential(action),

            AppCommand::ExportResults { kind } => self.export_results(*kind),

            AppCommand::CheckForUpdates { reason } => self.check_for_updates(reason),
            AppCommand::RequestSystemInfo => self.request_system(SystemRequestKind::SystemInfo),
            AppCommand::RequestArchitecture => self.request_system(SystemRequestKind::Architecture),
            AppCommand::RestartAsAdmin => self.restart_as_admin(),

            // ---- AI, remediation, and provider setup ----------------------
            AppCommand::InspectApplication(selection) => {
                let observed = match &selection {
                    crate::domain::applications::Selection::Running { pid, start_time } => self
                        .snapshot
                        .processes
                        .observation(wfdiag_process_core::Key {
                            pid: *pid,
                            created: *start_time,
                        }),
                    crate::domain::applications::Selection::Recent(_) => None,
                };
                let page = if self.snapshot.processes.frame.data.serial == 0 {
                    self.snapshot.monitor.process_page.as_ref()
                } else {
                    observed.as_ref()
                };
                if self.snapshot.guidance.select_app(selection, page).is_some() {
                    DispatchOutcome::accepted()
                } else {
                    DispatchOutcome::Rejected(RejectReason::NotReady{detail:"This application is no longer available or its identity is unknown. Select a current process or a recent event.".into()})
                }
            }
            AppCommand::PrepareApplicationHelp => self.prepare_application_help(),
            AppCommand::PrepareCaseHelp { beginner } => self.prepare_case_help(beginner),
            AppCommand::ReviewAiRequest { accepted } => self.decide_ai_request(accepted, false),
            AppCommand::RespondAiReview {
                ticket,
                accepted,
                remember,
            } => {
                if self
                    .snapshot
                    .ai
                    .review
                    .as_ref()
                    .is_some_and(|r| r.ticket == ticket)
                {
                    self.decide_ai_request(accepted, remember)
                } else {
                    DispatchOutcome::Ignored {
                        detail: "That AI request is no longer pending.",
                    }
                }
            }
            AppCommand::PrepareWorkflow { prompt } => self.prepare_workflow(&prompt),
            AppCommand::Workflow { ticket, decision } => self.decide_workflow(ticket, decision),
            AppCommand::AnswerFullScan { request, approve } => {
                self.answer_full_scan(&request, approve)
            }
            AppCommand::ChatSend { prompt } => self.chat_send(&prompt),
            AppCommand::ChatCancel => self.chat_cancel(),
            AppCommand::ChatReset => self.chat_reset(),
            AppCommand::CloudFallbackDecision { allow } => self.cloud_fallback_decision(allow),
            AppCommand::GenerateReport { force_refresh } => self.generate_report(force_refresh),
            AppCommand::CancelReport => self.cancel_report(),
            AppCommand::AnalyzeDiagnostic {
                task_id,
                force_refresh,
            } => self.analyze_diagnostic(task_id, force_refresh),
            AppCommand::CancelAnalysis => self.cancel_analysis(),
            AppCommand::PrioritizeIssues { force_refresh } => self.prioritize_issues(force_refresh),
            AppCommand::GenerateFixPlan => self.generate_fix_plan(),
            AppCommand::CancelFixPlan => self.cancel_fix_plan(),
            AppCommand::PrepareRemediation {
                remediation_id,
                issue_id,
            } => self.prepare_remediation(remediation_id, issue_id),
            AppCommand::PrepareRemediations {
                actions,
                expected_scan_fingerprint,
                expected_catalog_fingerprint,
            } => self.prepare_remediations(
                actions,
                expected_scan_fingerprint,
                expected_catalog_fingerprint,
            ),
            AppCommand::RunSafeFixes => self.run_safe_fixes(SafeFixOrigin::User),
            AppCommand::RunAssistantRemediation {
                remediation_id,
                issue_id,
            } => self.run_assistant_remediation(remediation_id, issue_id),
            AppCommand::ApproveAction {
                proposal_id,
                confirm_repair,
            } => self.approve_action(&proposal_id, confirm_repair),
            AppCommand::DiscardProposal { proposal_id } => self.discard_proposal(&proposal_id),
            AppCommand::CancelAction { run_id } => self.cancel_action(&run_id),
            AppCommand::RefreshModelCatalog {
                provider,
                draft_api_key,
                draft_endpoint,
                draft_cli_path,
                forced,
            } => self.refresh_model_catalog(
                &provider,
                CatalogDraft {
                    api_key: draft_api_key,
                    endpoint: draft_endpoint,
                    cli_path: draft_cli_path,
                },
                forced,
            ),
            AppCommand::CancelModelCatalog => self.cancel_model_catalog(),
            AppCommand::SubscriptionAuth {
                provider,
                operation,
            } => self.subscription_auth(&provider, operation),
            AppCommand::CancelSubscriptionAuth => self.cancel_subscription_auth(),
            AppCommand::RequestSubscriptionAccounts => self.request_subscription_accounts(),
            AppCommand::InstallSubscriptionCli { provider } => {
                self.install_subscription_cli(&provider)
            }
            AppCommand::ConfirmSubscriptionInstall { accepted } => {
                self.confirm_subscription_install(accepted)
            }
            AppCommand::CancelSubscriptionInstall => self.cancel_subscription_install(),
        };
        self.sync_connection_watch();
        self.publish_pending_work();
        outcome
    }

    /// Read every worker, apply every staleness guard, update the snapshot,
    /// and return the resulting events.
    pub fn drain(&mut self) -> Vec<AppEvent> {
        self.drain_processes();
        self.drain_internal();
        self.expire_dropout();
        self.drain_chatgpt_accounts();
        self.drain_diagnostic_events();
        self.drain_monitor_events();
        self.drain_settings_events();
        self.drain_issue_replies();
        self.drain_export_replies();
        self.drain_system_replies();
        self.drain_ai_events();
        self.poll_replies();
        // A reply handled above can queue more internal work (a finished scan
        // starts its history save); take that in the same batch.
        self.drain_internal();
        self.sync_connection_watch();
        self.maybe_start_delayed_update_check();
        self.maybe_start_startup_scan();
        self.maybe_run_after_scan_fixes();
        if self.queue.changes().contains(crate::SnapshotChanges::SCAN) {
            self.snapshot.scan_phase = self.scan.phase();
            self.snapshot.scan = self.scan.snapshot().clone();
        }
        let scan_phase_before_resume = self.snapshot.scan_phase;
        self.resume_pending_intent();
        self.resume_case_review();
        // A resumed intent can start a scan inside this same drain (a parked
        // report request runs its Quick Scan here), and that begin pushes no
        // event — without this re-check the host renders one cycle with the
        // old phase.
        if self.scan.phase() != scan_phase_before_resume {
            self.snapshot.scan_phase = self.scan.phase();
            self.snapshot.scan = self.scan.snapshot().clone();
            self.queue.mark_changes(crate::SnapshotChanges::SCAN);
        }
        self.sync_overview();
        self.sync_suggestion();
        let mut events = self.queue.take();
        self.advance_workflow(&events);
        events.extend(self.queue.take());
        self.publish_pending_work();
        events
    }

    /// Acknowledge changed rendering domains after dispatch/drain. Only the
    /// rendering host consumes this; event receivers do not clear it.
    pub fn take_snapshot_changes(&mut self) -> crate::SnapshotChanges {
        self.queue.take_changes()
    }

    /// The handle to keep for a session that ends without an orderly exit.
    #[must_use]
    pub fn exit_flush(&self) -> ExitFlush {
        ExitFlush {
            audit: Arc::clone(&self.audit_queue),
            history: self.workers.history.clone(),
        }
    }

    /// Stop every worker in dependency order within `budget` per worker.
    ///
    /// The History worker is joined, so every save, session update and
    /// deletion already requested is on disk when this returns. A host that
    /// drops the service without calling this gets the same teardown from
    /// `Drop`, with the configured budget.
    #[must_use]
    pub fn shutdown(mut self, budget: Duration) -> ShutdownReport {
        self.stop_workers(budget, false)
    }

    fn stop_workers(&mut self, budget: Duration, dropped: bool) -> ShutdownReport {
        self.stopped = true;
        let _ = self.cancel_history_verification();
        let started = Instant::now();
        self.stop_processes();
        if let Some((_, cancel)) = &self.chatgpt_pending {
            cancel.cancel();
        }
        self.cancel_live_recording();
        self.discard_dropout();
        self.local_setup.cancel();
        self.ondevice_setup.cancel();
        self.ports.ai.chatgpt.cancel_generations();
        self.terminating = true;
        // Finish the action inbox before closing either persistence worker.
        // Charge the wait against the executor step, reserving at least
        // half of that step for the resulting audit writes and teardown.
        let actions_start = Instant::now();
        let accounted = self.finish_actions_for_exit(budget / 2);
        let executor_budget = budget.saturating_sub(actions_start.elapsed());
        let ai_stopped_within_budget = self.workers.stop_ai();
        for message in self.replies.drain_as_stopped() {
            self.apply_internal(message);
        }
        let workers = self.workers.stop(budget);
        let watcher_stopped = self.watcher.stop(budget);
        let executor_stop = Instant::now();
        let audit_drained = self.audit_queue.flush(executor_budget) && accounted;
        if let Some(executor) = self.executor.take() {
            executor.shutdown_timeout(executor_budget.saturating_sub(executor_stop.elapsed()));
        }
        self.queue.push(AppEvent::Terminated);
        self.queue.wake();
        let report = ShutdownReport {
            workers,
            watcher_stopped,
            ai_stopped_within_budget,
            audit_drained,
            elapsed: started.elapsed(),
        };
        #[cfg(feature = "validation")]
        if let Some(path) = self.config.validation_exit_record_path.take() {
            let _ = exit_record::write(&path, &exit_record::document(&report, dropped));
        }
        #[cfg(not(feature = "validation"))]
        let _ = dropped;
        report
    }

    // ---- lifecycle -----------------------------------------------------

    fn diagnostic_executor(threads: usize) -> Result<tokio::runtime::Runtime, AppStartError> {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(threads.max(1))
            .thread_name("wfdiag-diagnostic")
            .enable_all()
            .build()
            .map_err(|error| AppStartError::Executor(error.to_string()))
    }

    /// Whether the settings document cannot be parsed (its first save from
    /// Settings then replaces it).
    fn settings_document_unreadable(settings_service: &SettingsService) -> bool {
        settings_service.load_nonsecret_settings().is_err()
    }

    fn initial_snapshot(settings_service: &SettingsService) -> AppSnapshot {
        let mut snapshot = AppSnapshot::default();
        match settings_service.load() {
            Ok(settings) => snapshot.settings = settings,
            Err(error) => {
                // The document may be readable while the credential store is
                // not: then only the "a key is saved" flags are unknown, and
                // they stay off. If the document itself cannot be read, the
                // user's choices are unknown and nothing may assume them.
                snapshot.settings = settings_service
                    .load_nonsecret_settings()
                    .unwrap_or_else(|_| settings_when_unreadable());
                snapshot.settings_error = Some(error.to_string());
                snapshot.record_worker_error(WorkerKind::Settings, error.to_string());
            }
        }

        snapshot
    }
    fn start_host(&mut self, startup_scan: bool) -> DispatchOutcome {
        if self.started {
            return DispatchOutcome::Ignored {
                detail: "the host already started",
            };
        }
        self.started = true;
        self.startup_scan_allowed = startup_scan;
        if !startup_scan {
            self.startup_gate.consume();
        }
        self.update_startup_due = Some(Instant::now() + START_DELAY);
        self.observe_boot();
        self.settings_load();
        self.restore_cases();
        self.snapshot.scan_phase = self.scan.phase();
        self.queue.push(AppEvent::Started {
            snapshot: Box::new(self.snapshot.clone()),
        });
        DispatchOutcome::accepted()
    }

    fn set_window_visible(&mut self, visible: bool) -> DispatchOutcome {
        // Compatibility with hosts that cannot distinguish minimization.
        self.monitor_presentation(
            crate::domain::performance::MonitorWindow::from_visibility(visible, false, false),
            false,
        )
    }

    fn begin_shutdown(&mut self) -> DispatchOutcome {
        self.stop_processes();
        if self.terminating {
            return DispatchOutcome::Ignored {
                detail: "shutdown already began",
            };
        }
        if let Some((_, cancel)) = &self.chatgpt_pending {
            cancel.cancel();
        }
        self.cancel_live_recording();
        self.discard_dropout();
        self.local_setup.cancel();
        self.ondevice_setup.cancel();
        self.ports.ai.chatgpt.cancel_generations();
        self.terminating = true;
        self.snapshot.terminating = true;
        if self.scan.is_busy() {
            let _ = self.cancel_scan();
        }
        DispatchOutcome::accepted()
    }

    // ---- scanning ------------------------------------------------------

    fn diagnostics(&self) -> Result<DiagnosticRuntime, RejectReason> {
        self.workers
            .diagnostics
            .clone()
            .ok_or_else(|| RejectReason::WorkerUnavailable {
                worker: WorkerKind::Diagnostics,
                detail: self
                    .snapshot
                    .worker_error(WorkerKind::Diagnostics)
                    .unwrap_or("native diagnostics are unavailable")
                    .to_string(),
            })
    }

    fn start_scan(&mut self, kind: ScanKind, task_ids: Option<Vec<String>>) -> DispatchOutcome {
        if kind == ScanKind::Checklist {
            return self.checklist_error("Review your checklist before starting this scan.");
        }
        self.start_scoped_scan(kind, task_ids, false, Vec::new())
    }

    fn scan_targets(
        &self,
        kind: ScanKind,
        task_ids: Option<Vec<String>>,
        connectivity_once: bool,
    ) -> (Vec<String>, Vec<String>) {
        // Compute requested scope first. Enforce permissions once, immediately
        // before queuing, without ever widening an explicit selection.
        let requested = task_ids.unwrap_or_else(|| {
            select_scan_tasks(
                &self.snapshot.catalog,
                kind,
                true,
                self.snapshot.settings.quick_scan_tasks.as_deref(),
                true,
            )
        });
        // A reviewed list always needs its own network choice. Even a
        // recheck of that session cannot reuse the grant.
        let network = match kind {
            ScanKind::Checklist => connectivity_once,
            ScanKind::Targeted if self.scan.snapshot().scan_kind == Some(ScanKind::Checklist) => {
                false
            }
            _ => self.snapshot.settings.network_tests_enabled,
        };
        crate::domain::scan::targeted_tasks(
            requested,
            &self.snapshot.catalog,
            self.snapshot.is_admin(),
            network,
            connectivity_once,
        )
    }

    fn start_scoped_scan(
        &mut self,
        kind: ScanKind,
        task_ids: Option<Vec<String>>,
        connectivity_once: bool,
        omitted: Vec<String>,
    ) -> DispatchOutcome {
        self.start_scan_request(
            kind,
            task_ids,
            connectivity_once,
            omitted,
            workflow::Origin::Manual,
        )
    }

    fn start_scan_request(
        &mut self,
        kind: ScanKind,
        task_ids: Option<Vec<String>>,
        connectivity_once: bool,
        omitted: Vec<String>,
        origin: workflow::Origin,
    ) -> DispatchOutcome {
        // A direct retry also updates the current case in place. Do not
        // acknowledge a checkpoint that recovery would immediately replace.
        if kind == ScanKind::Targeted
            && self.snapshot.guidance.current.is_some()
            && let Some(reason) = self.case_edit_blocker()
        {
            return DispatchOutcome::Rejected(reason);
        }
        if self.action_pending.is_some() || self.verification.is_some() {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "Wait for the current action and its recheck to finish".to_string(),
            });
        }
        if self.scan.is_busy() {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "a diagnostic scan is already running".to_string(),
            });
        }
        if self.snapshot.settings_loading {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "scan settings are still loading".to_string(),
            });
        }
        if self.system_info_request.is_some() {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "administrator access is still being detected".to_string(),
            });
        }
        let runtime = match self.diagnostics() {
            Ok(runtime) => runtime,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        let (task_ids, mut skipped) = self.scan_targets(kind, task_ids, connectivity_once);
        skipped.extend(omitted);
        if task_ids.is_empty() {
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: if skipped.iter().any(|task| task == "network_path") {
                    "A new connectivity test needs permission. Choose Internet or Wi-Fi, or enable connection tests in Settings.".into()
                } else if !skipped.is_empty() {
                    "This check requires administrator access.".into()
                } else {
                    "no runnable diagnostic tasks were selected".to_string()
                },
            });
        }

        // Any targeted rerun over a committed session merges in place, one
        // task or many: capping the overlay at a single task forced wider
        // post-fix verification reruns into replacement transactions that
        // wiped the committed scan (2026-09-03 audit).
        let targeted_rerun =
            kind == ScanKind::Targeted && self.scan.snapshot().session_id.is_some();
        let policy = ScanPolicy {
            private: !targeted_rerun && self.snapshot.next_scan_private,
            after_scan_fixes: !targeted_rerun
                && origin == workflow::Origin::Manual
                && kind != ScanKind::Checklist
                && self.snapshot.settings.auto_fix_safe_issues,
            auto_save: auto_save_allowed(
                self.snapshot.settings.auto_save && self.snapshot.settings.retain_history,
                targeted_rerun,
            ),
            max_concurrent_tasks: scan_concurrency(self.snapshot.settings.max_concurrent_tasks),
            history_tag: scan_kind_history_tag(kind).to_string(),
        };
        // Neither a replacement nor a later overlay may inherit an
        // earlier scan's question while its assessment is still pending.
        if matches!(
            self.pending_intent,
            Some(PendingAiIntent::AfterFullScan { .. })
        ) {
            self.finish_deferred_work(None);
        }
        self.interrupt_plan_checks(origin);
        self.retire_scan_reviews();
        self.snapshot.checklist.review = None;
        self.cases.checklist_continuation = None;
        let invalidates = self.scan.begin(kind, task_ids.clone(), policy);
        self.scan.record_skipped(&skipped);
        self.after_scan_pending = None;
        self.cases.next_continuation = None;
        self.snapshot.scan_phase = self.scan.phase();
        self.snapshot.scan = self.scan.snapshot().clone();
        self.snapshot.scan_overview = None;
        self.queue.mark_changes(crate::SnapshotChanges::SCAN);
        let invalidation = Invalidation::on_scan_start(!invalidates);
        self.snapshot.derived_invalidated = invalidation;
        // A replacement scan invalidates every derived projection the moment
        // its transaction opens; a targeted rerun defers until it commits, so
        // every failure path leaves the previous evidence and everything
        // derived from it intact.
        self.apply_derived_invalidation(invalidation);

        let total = task_ids.len();
        let sender = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        self.spawn(async move {
            let message = match runtime.start_session(task_ids, kind).await {
                Ok(session_id) => Internal::ScanStarted {
                    session_id,
                    kind,
                    total,
                },
                Err(error) => Internal::ScanStartFailed {
                    error: error.to_string(),
                },
            };
            let _ = sender.send(message);
            queue.wake();
        });
        DispatchOutcome::accepted()
    }

    fn launch_scan_run(&mut self, session_id: String) {
        let Ok(runtime) = self.diagnostics() else {
            self.scan.start_failed();
            self.abandon_scan_dependents(false);
            self.queue.push(AppEvent::Scan(ScanEvent::StartFailed {
                error: "native diagnostics stopped before the scan began".to_string(),
            }));
            return;
        };
        let max_concurrent = self
            .scan
            .policy()
            .map_or(5, |policy| policy.max_concurrent_tasks);
        let sender = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        let fallback_session = session_id.clone();
        #[cfg(feature = "validation")]
        let timing = self.config.validation_scan_timing_path.clone().map(|path| {
            (
                path,
                self.snapshot.is_admin(),
                self.scan.snapshot().skipped_ids.clone(),
                self.scan.snapshot().task_ids.clone(),
            )
        });
        self.spawn(async move {
            let result = runtime.run_session(session_id, max_concurrent).await;
            #[cfg(feature = "validation")]
            if let (Some((path, admin, skipped, tasks)), Ok(run)) = (timing, &result) {
                let report = scan_timings::report(admin, &tasks, &skipped, run);
                // The validation script requires a new report for each scan.
                // A reporting error must never change a diagnostic outcome.
                let _ =
                    tokio::task::spawn_blocking(move || scan_timings::write(&path, &report)).await;
            }
            let message = match result {
                Ok(result) if result.cancelled => Internal::ScanFinished {
                    session_id: result.session_id,
                    cancelled: true,
                    evidence: Err("scan was cancelled".to_string()),
                },
                Ok(result) => Internal::ScanFinished {
                    session_id: result.session_id,
                    cancelled: false,
                    evidence: Ok(result.evidence),
                },
                Err(error) => Internal::ScanFinished {
                    session_id: fallback_session,
                    cancelled: false,
                    evidence: Err(error.to_string()),
                },
            };
            let _ = sender.send(message);
            queue.wake();
        });
    }

    fn cancel_scan(&mut self) -> DispatchOutcome {
        if !self.scan.is_busy() || self.scan.phase() == crate::domain::scan::ScanPhase::Finalizing {
            return DispatchOutcome::Ignored {
                detail: "no scan is running",
            };
        }
        self.after_scan_pending = None;
        self.abandon_scan_dependents(true);
        if !self.scan.request_cancel() {
            // Starting or already cancelling: the intent is recorded and acted
            // on as soon as the session exists.
            return DispatchOutcome::accepted();
        }
        self.snapshot.scan_phase = self.scan.phase();
        let Some(session_id) = self.scan.snapshot().session_id.clone() else {
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "the active diagnostic session could not be identified".to_string(),
            });
        };
        let Ok(runtime) = self.diagnostics() else {
            return DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Diagnostics,
                detail: "native diagnostics are unavailable".to_string(),
            });
        };
        let sender = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        self.spawn(async move {
            let error = runtime
                .cancel_session(&session_id)
                .await
                .err()
                .map(|error| error.to_string());
            let _ = sender.send(Internal::ScanCancelFinished { session_id, error });
            queue.wake();
        });
        DispatchOutcome::accepted()
    }

    fn commit_scan_evidence(&mut self, session_id: String, evidence: SharedScanEvidence) {
        self.snapshot.derived_invalidated = Invalidation::on_targeted_commit();
        self.apply_derived_invalidation(Invalidation::on_targeted_commit());
        self.advance_evidence_generation();
        if self
            .issues
            .commit_for_scan(session_id, evidence, self.scan.snapshot().scan_kind)
            .is_err()
        {
            self.stop_issue_delivery("native issue evidence identity was exhausted");
            // A verification rerun that commits but cannot produce a
            // projection must still release the automation session
            // (2026-09-03 audit).
            self.abandon_scan_dependents(false);
            return;
        }
        let _ = self.enqueue_issue_detection();
    }

    fn enqueue_issue_detection(&mut self) -> Result<(), RejectReason> {
        self.snapshot.scan_overview = None;
        self.queue.mark_changes(crate::SnapshotChanges::ISSUES);
        let Some(runtime) = self.workers.issues.as_ref() else {
            let detail = self
                .snapshot
                .worker_error(WorkerKind::Issues)
                .unwrap_or("native issue detection is unavailable")
                .to_string();
            self.snapshot.issue_error = Some(detail.clone());
            self.queue.push(AppEvent::Issues(IssuesEvent::Failed {
                error: detail.clone(),
            }));
            self.abandon_scan_dependents(false);
            return Err(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Issues,
                detail,
            });
        };
        let now = self.ports.environment.now();
        let request = match self.issues.prepare(now, None) {
            Ok(request) => request,
            Err(refusal) => {
                let detail = format!("{refusal:?}");
                self.snapshot.issue_error = Some(detail.clone());
                self.abandon_scan_dependents(false);
                return Err(RejectReason::NotReady { detail });
            }
        };
        if let Err(error) = runtime.enqueue(request) {
            let detail = format!("native issue detection stopped · {error}");
            self.stop_issue_delivery(detail.clone());
            self.abandon_scan_dependents(false);
            return Err(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Issues,
                detail,
            });
        }
        self.retire_scan_reviews();
        self.snapshot.issue_error = None;
        Ok(())
    }

    fn stop_issue_delivery(&mut self, reason: impl Into<String>) {
        let reason = reason.into();
        self.issues.abandon();
        self.workers.issues = None;
        self.workers.issue_replies = None;
        self.snapshot.issue_error = Some(reason.clone());
        self.snapshot
            .record_worker_error(WorkerKind::Issues, reason.clone());
        self.queue
            .push(AppEvent::Issues(IssuesEvent::Failed { error: reason }));
    }

    fn refresh_issues(&mut self) -> DispatchOutcome {
        if self.issues.committed_session_id().is_none() {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "no scan evidence has been committed yet".to_string(),
            });
        }
        if self.workers.issues.is_none() {
            return DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Issues,
                detail: "native issue detection is unavailable".to_string(),
            });
        }
        match self.enqueue_issue_detection() {
            Ok(()) => DispatchOutcome::accepted(),
            Err(reason) => DispatchOutcome::Rejected(reason),
        }
    }

    /// Match both the session and its evidence revision. A targeted rerun
    /// reuses the base session, and a replacement can still be streaming.
    fn findings_current(&self) -> bool {
        !self.scan.is_busy()
            && self.issues.projection_current()
            && self.snapshot.issue_error.is_none()
            && self.issues.committed_session_id() == self.scan.snapshot().session_id.as_deref()
    }

    fn require_current_findings(&self) -> Result<(), RejectReason> {
        if self.scan.is_busy() || self.issues.pending().is_some() {
            return Err(RejectReason::Busy {
                detail: "Wait for the scan and issue checks to finish".to_string(),
            });
        }
        if !self.findings_current() {
            return Err(RejectReason::NotReady {
                detail: "Run a scan or refresh Issues to get current findings".to_string(),
            });
        }
        Ok(())
    }

    fn sync_overview(&mut self) {
        use crate::SnapshotChanges;
        if !self.findings_current() {
            if self.snapshot.scan_overview.take().is_some() {
                self.queue.mark_changes(SnapshotChanges::ISSUES);
            }
            return;
        }
        if self.snapshot.scan_overview.is_none() {
            let mut overview = self.scan.snapshot().overview(
                &self.snapshot.issues,
                &self.snapshot.catalog,
                self.snapshot.is_admin(),
                self.snapshot.settings.network_tests_enabled,
            );
            if let Some(case) = self
                .snapshot
                .guidance
                .current
                .as_ref()
                .filter(|case| case.symptom.is_some())
            {
                overview.focused_findings = Some(
                    overview
                        .findings
                        .iter()
                        .filter(|row| case.relevant(&row.issue_id))
                        .map(|row| row.issue_id.clone())
                        .collect(),
                );
            }
            self.snapshot.guidance.conclusions = self
                .snapshot
                .guidance
                .current
                .as_ref()
                .map_or_else(Vec::new, |case| case.conclusions(&overview));
            self.queue.mark_changes(SnapshotChanges::HISTORY);
            self.snapshot.scan_overview = Some(Arc::new(overview));
            self.queue.mark_changes(SnapshotChanges::ISSUES);
        }
    }

    fn maybe_run_after_scan_fixes(&mut self) {
        if self.scan.is_busy() || self.issues.pending().is_some() {
            return;
        }
        if let Some(epoch) = self.after_scan_pending.take()
            && !self.terminating
            && self.snapshot.settings.auto_fix_safe_issues
            && self.scan.snapshot().scan_kind != Some(ScanKind::Checklist)
            && self.issues.committed_epoch() == Some(epoch)
            && !self.automation.active()
        {
            let _ = self.run_safe_fixes(SafeFixOrigin::AfterScan);
        }
    }

    fn begin_history_auto_save(&mut self, session_id: String) {
        let Some(history) = self.workers.history.as_ref().map(Arc::clone) else {
            self.finish_scan(
                session_id,
                Some(Err("native scan history is unavailable".to_string())),
            );
            return;
        };
        let Some(tag) = self.scan.policy().map(|policy| policy.history_tag.clone()) else {
            self.finish_scan(
                session_id,
                Some(Err(
                    "the scan-start history policy was unavailable".to_string()
                )),
            );
            return;
        };
        let identity =
            self.snapshot
                .system_info
                .clone()
                .unwrap_or(wfdiag_native_system::SystemInfo {
                    computer_name: "Unknown".to_string(),
                    os_version: "Unknown".to_string(),
                    is_admin: false,
                });
        let record = build_scan_record(
            session_id.clone(),
            &identity,
            &self.scan.snapshot().results,
            self.scan.snapshot().duration_ms,
            tag,
            self.scan
                .snapshot()
                .captured_at
                .unwrap_or_else(|| self.ports.environment.now()),
        );
        match history.request_tracked_save(record) {
            Ok(reply) => {
                let Some(request) = self.requests.issue() else {
                    self.finish_scan(
                        session_id,
                        Some(Err("request identity exhausted".to_string())),
                    );
                    return;
                };
                let saved_session = session_id;
                self.replies
                    .register(WorkerKind::History, request, reply, move |result| {
                        Internal::HistoryAutoSave {
                            session_id: saved_session,
                            result: match result {
                                Ok(inner) => inner,
                                Err(failure) => Err(failure_text(failure)),
                            },
                        }
                    });
            }
            Err(error) => self.finish_scan(session_id, Some(Err(error.to_string()))),
        }
    }

    fn finish_scan(&mut self, session_id: String, history: Option<Result<(), String>>) {
        if self.scan.finish_finalization(&session_id) {
            self.queue.push(AppEvent::Scan(ScanEvent::Finalized {
                session_id,
                history,
            }));
        }
    }

    // ---- history -------------------------------------------------------

    fn history(&self) -> Result<Arc<wfdiag_native_history::NativeHistoryRuntime>, RejectReason> {
        self.workers
            .history
            .as_ref()
            .map(Arc::clone)
            .ok_or_else(|| RejectReason::WorkerUnavailable {
                worker: WorkerKind::History,
                detail: self
                    .snapshot
                    .worker_error(WorkerKind::History)
                    .unwrap_or("native history is unavailable")
                    .to_string(),
            })
    }

    /// Time History requests from when the worker begins each one (#709).
    fn follow_history_queue(&mut self) {
        if let Some(history) = self.workers.history.as_ref() {
            self.replies
                .follow_history_queue(Box::new(history.progress()));
        }
    }

    fn record_history_request(&mut self, kind: HistoryRequest, request: RequestId) {
        let replaced = self.history_latest.insert(kind, request);
        // A read replaced by a newer one of its kind will be ignored when it
        // answers. Dropping its reply lets the worker skip it, so the newer
        // one is answered sooner.
        if let Some(replaced) = replaced
            && replaced != request
            && retirable_read(kind)
        {
            self.replies.retire(WorkerKind::History, replaced);
        }
        self.sync_history_loading();
    }

    fn sync_history_loading(&mut self) {
        self.snapshot.history.loading = self.history_latest.contains_key(&HistoryRequest::List)
            || self.history_latest.contains_key(&HistoryRequest::Compare);
    }

    fn cancel_history_verification(&mut self) -> DispatchOutcome {
        if self
            .history_verification
            .as_ref()
            .is_some_and(wfdiag_native_history::Verification::cancel)
        {
            self.snapshot.history.verification = VerificationState::Stopping;
            return DispatchOutcome::accepted();
        }
        DispatchOutcome::Ignored {
            detail: "History verification has already stopped or finished.",
        }
    }

    fn list_history(&mut self, verify: bool) -> DispatchOutcome {
        if self.history_verification.is_some()
            || (verify
                && (self.snapshot.history.loading
                    || self.snapshot.history.deleting.is_some()
                    || self.history_latest.contains_key(&HistoryRequest::Clear)))
        {
            return history_busy();
        }
        let kind = HistoryRequest::List;
        let history = match self.history() {
            Ok(history) => history,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let token = verify.then(wfdiag_native_history::Verification::default);
        match history.request_inventory_with_case(token.clone(), self.recovery_target().cloned()) {
            Ok(reply) => {
                self.set_case_recovery(crate::domain::cases::SessionRecovery::Reading);
                self.history_verification = token;
                self.snapshot.history.verification = if verify {
                    VerificationState::Reading
                } else {
                    VerificationState::Idle
                };
                self.snapshot.history.delete_review = None;
                self.record_history_request(kind, request);
                self.replies
                    .register(WorkerKind::History, request, reply, move |result| {
                        Internal::History {
                            request,
                            kind,
                            scan_id: None,
                            payload: HistoryPayload::Summaries(flatten(result)),
                        }
                    });
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::History,
                detail: error.to_string(),
            }),
        }
    }

    fn history_load(&mut self, scan_id: String) -> DispatchOutcome {
        let history = match self.history() {
            Ok(history) => history,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        match history.request_load(scan_id) {
            Ok(reply) => {
                self.record_history_request(HistoryRequest::Load, request);
                self.replies
                    .register(WorkerKind::History, request, reply, move |result| {
                        Internal::History {
                            request,
                            kind: HistoryRequest::Load,
                            scan_id: None,
                            payload: HistoryPayload::Record(flatten(result).map(Box::new)),
                        }
                    });
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::History,
                detail: error.to_string(),
            }),
        }
    }

    fn clear_history_comparison(&mut self) {
        // Their answers would be ignored: let the worker skip them.
        for kind in [HistoryRequest::Compare, HistoryRequest::TaskDiff] {
            if let Some(request) = self.history_latest.remove(&kind) {
                self.replies.retire(WorkerKind::History, request);
            }
        }
        self.snapshot.history.comparison_summary = None;
        self.snapshot.history.comparison = None;
        self.sync_history_loading();
    }

    fn history_compare(
        &mut self,
        current_id: String,
        previous_id: String,
        summary_only: bool,
    ) -> DispatchOutcome {
        self.clear_history_comparison();
        let history = match self.history() {
            Ok(history) => history,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let queued = if summary_only {
            history
                .request_compare_summary(current_id, previous_id)
                .map(|reply| {
                    self.replies
                        .register(WorkerKind::History, request, reply, move |result| {
                            Internal::History {
                                request,
                                kind: HistoryRequest::Compare,
                                scan_id: None,
                                payload: HistoryPayload::ComparisonSummary(
                                    flatten(result).map(Box::new),
                                ),
                            }
                        });
                })
        } else {
            history
                .request_compare(current_id, previous_id)
                .map(|reply| {
                    self.replies
                        .register(WorkerKind::History, request, reply, move |result| {
                            Internal::History {
                                request,
                                kind: HistoryRequest::Compare,
                                scan_id: None,
                                payload: HistoryPayload::Comparison(flatten(result).map(Box::new)),
                            }
                        });
                })
        };
        match queued {
            Ok(()) => {
                self.record_history_request(HistoryRequest::Compare, request);
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::History,
                detail: error.to_string(),
            }),
        }
    }

    fn history_compare_to_latest(&mut self) -> DispatchOutcome {
        let history = match self.history() {
            Ok(history) => history,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        let Some(session_id) = self.scan.snapshot().effective_session_id() else {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "no scan has been committed yet".to_string(),
            });
        };
        let Some(captured_at) = self
            .scan
            .snapshot()
            .captured_at
            .filter(|_| !self.scan.is_busy())
        else {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Wait for a completed scan before comparing History.".into(),
            });
        };
        let identity =
            self.snapshot
                .system_info
                .clone()
                .unwrap_or(wfdiag_native_system::SystemInfo {
                    computer_name: "Unknown".to_string(),
                    os_version: "Unknown".to_string(),
                    is_admin: false,
                });
        let record = build_scan_record(
            session_id,
            &identity,
            &self.scan.snapshot().results,
            self.scan.snapshot().duration_ms,
            self.scan.snapshot().scan_kind.map_or_else(
                || "Scan".to_string(),
                |kind| scan_kind_history_tag(kind).to_string(),
            ),
            captured_at,
        );
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        match history.request_compare_current_to_latest(Arc::new(record)) {
            Ok(reply) => {
                self.record_history_request(HistoryRequest::CompareToLatest, request);
                self.replies
                    .register(WorkerKind::History, request, reply, move |result| {
                        Internal::History {
                            request,
                            kind: HistoryRequest::CompareToLatest,
                            scan_id: None,
                            payload: HistoryPayload::OptionalComparison(
                                flatten(result).map(|value| value.map(Box::new)),
                            ),
                        }
                    });
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::History,
                detail: error.to_string(),
            }),
        }
    }

    fn history_task_diff(
        &mut self,
        current_id: String,
        previous_id: String,
        task_id: String,
    ) -> DispatchOutcome {
        let history = match self.history() {
            Ok(history) => history,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        match history.request_task_diff(current_id, previous_id, task_id) {
            Ok(reply) => {
                self.record_history_request(HistoryRequest::TaskDiff, request);
                self.replies
                    .register(WorkerKind::History, request, reply, move |result| {
                        Internal::History {
                            request,
                            kind: HistoryRequest::TaskDiff,
                            scan_id: None,
                            payload: HistoryPayload::TaskDiff(flatten(result).map(Arc::new)),
                        }
                    });
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::History,
                detail: error.to_string(),
            }),
        }
    }

    fn history_label(&mut self, scan_id: String, label: Option<String>) -> DispatchOutcome {
        let history = match self.history() {
            Ok(history) => history,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let saved_id = scan_id.clone();
        match history.request_update_label(scan_id, label) {
            Ok(reply) => {
                self.record_history_request(HistoryRequest::Label, request);
                self.replies
                    .register(WorkerKind::History, request, reply, move |result| {
                        Internal::History {
                            request,
                            kind: HistoryRequest::Label,
                            scan_id: Some(saved_id),
                            payload: HistoryPayload::Unit(flatten(result)),
                        }
                    });
                self.snapshot.history.error = None;
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::History,
                detail: error.to_string(),
            }),
        }
    }

    fn history_tags(&mut self, scan_id: String, tags: Vec<String>) -> DispatchOutcome {
        let history = match self.history() {
            Ok(history) => history,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let saved_id = scan_id.clone();
        match history.request_update_tags(scan_id, tags) {
            Ok(reply) => {
                self.record_history_request(HistoryRequest::Tags, request);
                self.replies
                    .register(WorkerKind::History, request, reply, move |result| {
                        Internal::History {
                            request,
                            kind: HistoryRequest::Tags,
                            scan_id: Some(saved_id),
                            payload: HistoryPayload::Unit(flatten(result)),
                        }
                    });
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::History,
                detail: error.to_string(),
            }),
        }
    }

    fn history_trends(&mut self, limit: usize) -> DispatchOutcome {
        let history = match self.history() {
            Ok(history) => history,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        match history.request_trends(limit) {
            Ok(reply) => {
                self.record_history_request(HistoryRequest::Trends, request);
                self.replies
                    .register(WorkerKind::History, request, reply, move |result| {
                        Internal::History {
                            request,
                            kind: HistoryRequest::Trends,
                            scan_id: None,
                            payload: HistoryPayload::Trends(flatten(result)),
                        }
                    });
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::History,
                detail: error.to_string(),
            }),
        }
    }

    fn review_history_deletion(&mut self, id: Option<String>) -> DispatchOutcome {
        self.snapshot.history.delete_review = None;
        let Some(id) = id else {
            return DispatchOutcome::accepted();
        };
        if self.history_latest.contains_key(&HistoryRequest::Clear)
            || self.history_verification.is_some()
            || self.snapshot.history.deleting.is_some()
        {
            return history_busy();
        }
        let Some(row) = self
            .snapshot
            .history
            .summaries
            .iter()
            .find(|row| row.id == id)
        else {
            return invalid_history_selection();
        };
        self.snapshot.history.delete_review = Some(crate::domain::history::DeleteReview {
            id,
            at: row.timestamp,
            token: Arc::new(()),
        });
        DispatchOutcome::accepted()
    }

    fn delete_history_scan(
        &mut self,
        answer: &crate::domain::history::DeleteReview,
    ) -> DispatchOutcome {
        let view = &self.snapshot.history;
        if view.deleting.is_some()
            || self.history_verification.is_some()
            || self.history_latest.contains_key(&HistoryRequest::Clear)
        {
            return history_busy();
        }
        if !view.delete_review.as_ref().is_some_and(|review| {
            Arc::ptr_eq(&review.token, &answer.token)
                && view
                    .summaries
                    .iter()
                    .any(|r| r.id == review.id && r.timestamp == review.at)
        }) {
            return invalid_history_selection();
        }
        let Some(review) = self.snapshot.history.delete_review.take() else {
            return invalid_history_selection();
        };
        let history = match self.history() {
            Ok(h) => h,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let id = review.id;
        let reply = match history.request_delete(id.clone(), review.at) {
            Ok(reply) => reply,
            Err(error) => {
                return DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                    worker: WorkerKind::History,
                    detail: error.to_string(),
                });
            }
        };
        let kind = HistoryRequest::Delete;
        self.snapshot.history.deleting = Some(id.clone());
        self.record_history_request(kind, request);
        self.replies
            .register(WorkerKind::History, request, reply, move |result| {
                Internal::History {
                    request,
                    kind,
                    scan_id: Some(id),
                    payload: HistoryPayload::Unit(flatten(result)),
                }
            });
        DispatchOutcome::accepted_request(request)
    }

    fn retire_history_views(&mut self) {
        self.retire_scan_reviews();
        self.set_case_recovery(crate::domain::cases::SessionRecovery::NeedsRetry);
        // A read started before a destructive write may arrive after it, even
        // though operations on the worker itself are strictly serialized.
        // Its answer will be ignored, so the worker may skip it.
        let retired: Vec<RequestId> = self
            .history_latest
            .iter()
            .filter(|(kind, _)| retirable_read(**kind))
            .map(|(_, request)| *request)
            .collect();
        for request in retired {
            self.replies.retire(WorkerKind::History, request);
        }
        self.history_latest
            .retain(|kind, _| matches!(kind, HistoryRequest::Tags | HistoryRequest::Label));
        self.snapshot.history.verification = VerificationState::Idle;
        self.snapshot.history.delete_review = None;
        self.snapshot.history.error = None;
        self.clear_history_comparison();
        self.snapshot.history.trends.clear();
        self.sync_history_loading();
    }

    fn history_clear(&mut self) -> DispatchOutcome {
        if self.snapshot.history.deleting.is_some() || self.history_verification.is_some() {
            return history_busy();
        }
        self.snapshot.history.delete_review = None;
        let history = match self.history() {
            Ok(history) => history,
            Err(reason) => return DispatchOutcome::Rejected(reason),
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        match history.request_clear() {
            Ok(reply) => {
                self.record_history_request(HistoryRequest::Clear, request);
                self.replies
                    .register(WorkerKind::History, request, reply, move |result| {
                        Internal::History {
                            request,
                            kind: HistoryRequest::Clear,
                            scan_id: None,
                            payload: HistoryPayload::Unit(flatten(result)),
                        }
                    });
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::History,
                detail: error.to_string(),
            }),
        }
    }

    // ---- monitoring ----------------------------------------------------

    fn monitor_refresh(&mut self) -> DispatchOutcome {
        match self.workers.monitor.as_ref() {
            Some(handle) if handle.refresh() => DispatchOutcome::accepted(),
            Some(_) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Monitor,
                detail: "the monitor worker stopped".to_string(),
            }),
            None => DispatchOutcome::Rejected(self.monitor_unavailable()),
        }
    }

    fn monitor_unavailable(&self) -> RejectReason {
        RejectReason::WorkerUnavailable {
            worker: WorkerKind::Monitor,
            detail: self
                .snapshot
                .worker_error(WorkerKind::Monitor)
                .unwrap_or("live monitoring is not running")
                .to_string(),
        }
    }

    fn set_monitor_paused(&mut self, paused: bool) -> DispatchOutcome {
        self.process_pause(paused);
        let changed = self.snapshot.monitor.user_paused != paused;
        self.snapshot.monitor.user_paused = paused;
        if paused {
            self.interrupt_dropout("Stopped when monitoring paused");
        }
        let outcome = self.apply_monitor_activity();
        if changed
            && self.workers.monitor.is_some()
            && matches!(outcome, DispatchOutcome::Ignored { .. })
        {
            DispatchOutcome::accepted()
        } else {
            outcome
        }
    }

    fn apply_monitor_activity(&mut self) -> DispatchOutcome {
        let paused = self.snapshot.monitor.user_paused
            || (!self.monitor_demand
                && !self.snapshot.monitor.performance.recording
                && !self.snapshot.settings.proactive_monitoring)
            || !self.sampling_permitted();
        let Some(handle) = self.workers.monitor.as_ref() else {
            return DispatchOutcome::Ignored {
                detail: "live monitoring is not running",
            };
        };
        if self.snapshot.monitor.paused == paused {
            return DispatchOutcome::Ignored {
                detail: "the monitor is already in that state",
            };
        }
        let applied = if paused {
            handle.pause()
        } else {
            handle.resume()
        };
        if !applied {
            return DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Monitor,
                detail: "the monitor worker stopped".to_string(),
            });
        }
        self.snapshot.monitor.paused = paused;
        if paused {
            self.reset_pressure();
        }
        self.queue
            .push(AppEvent::Monitor(MonitorEvent::PausedChanged { paused }));
        DispatchOutcome::accepted()
    }

    fn request_process_page(&mut self, query: ProcessQuery) -> DispatchOutcome {
        let Some(handle) = self.workers.monitor.as_ref() else {
            return DispatchOutcome::Rejected(self.monitor_unavailable());
        };
        match handle.request_processes(query) {
            Ok(reply) => {
                let Some(request) = self.requests.issue() else {
                    return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
                };
                self.process_page_request = Some(request);
                self.replies
                    .register(WorkerKind::Monitor, request, reply, move |result| {
                        Internal::ProcessPage {
                            request,
                            outcome: result.map_err(failure_text),
                        }
                    });
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Monitor,
                detail: error,
            }),
        }
    }

    fn request_process_detail(&mut self, pid: u32) -> DispatchOutcome {
        let Some(handle) = self.workers.monitor.as_ref() else {
            return DispatchOutcome::Rejected(self.monitor_unavailable());
        };
        match handle.request_process_detail(pid) {
            Ok(reply) => {
                let Some(request) = self.requests.issue() else {
                    return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
                };
                self.process_detail_request = Some(request);
                self.snapshot.monitor.process_detail = None;
                let stamp = self
                    .snapshot
                    .monitor
                    .process_page
                    .as_ref()
                    .and_then(|page| page.creation_stamp(pid));
                self.replies
                    .register(WorkerKind::Monitor, request, reply, move |result| {
                        Internal::ProcessDetail {
                            request,
                            pid,
                            stamp,
                            detail: result.map_err(failure_text),
                        }
                    });
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Monitor,
                detail: error,
            }),
        }
    }

    // ---- providers -----------------------------------------------------

    fn provider_unavailable(&self) -> RejectReason {
        RejectReason::WorkerUnavailable {
            worker: WorkerKind::Provider,
            detail: self
                .snapshot
                .worker_error(WorkerKind::Provider)
                .unwrap_or("native AI provider discovery is unavailable")
                .to_string(),
        }
    }

    fn request_provider_status(&mut self) -> DispatchOutcome {
        let Some(runtime) = self.workers.provider.as_ref() else {
            return DispatchOutcome::Rejected(self.provider_unavailable());
        };
        match runtime.request_status() {
            Ok(reply) => {
                let Some(request) = self.requests.issue() else {
                    return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
                };
                self.provider_status_request = Some(request);
                self.snapshot.provider_loading = true;
                self.replies
                    .register(WorkerKind::Provider, request, reply, move |result| {
                        Internal::ProviderStatus {
                            request,
                            status: result.map(Box::new).map_err(failure_text),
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

    fn set_provider_preference(&mut self, preference: String) -> DispatchOutcome {
        let gate = OnDevicePreferenceGate::evaluate(
            &preference,
            self.snapshot.provider_status.as_ref(),
            self.snapshot.provider_loading,
        );
        if let Err(reason) = gate.validate() {
            self.queue
                .push(AppEvent::Provider(ProviderEvent::PreferenceRejected {
                    reason: reason.clone(),
                }));
            return DispatchOutcome::Rejected(RejectReason::Invalid { detail: reason });
        }
        let Some(runtime) = self.workers.provider.as_ref() else {
            return DispatchOutcome::Rejected(self.provider_unavailable());
        };
        match runtime.request_set_preference_and_status(preference.clone()) {
            Ok(reply) => {
                let Some(request) = self.requests.issue() else {
                    return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
                };
                self.provider_preference_request = Some(request);
                self.provider_status_request = Some(request);
                self.snapshot.provider_loading = true;
                self.replies
                    .register(WorkerKind::Provider, request, reply, move |result| {
                        Internal::ProviderPreference {
                            request,
                            preference,
                            status: match result {
                                Ok(inner) => inner.map(Box::new),
                                Err(failure) => Err(failure_text(failure)),
                            },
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

    fn clear_ai_cache(&mut self, session_id: Option<String>) -> DispatchOutcome {
        let Some(runtime) = self.workers.provider.as_ref() else {
            return DispatchOutcome::Rejected(self.provider_unavailable());
        };
        match runtime.request_clear_cache(session_id) {
            Ok(reply) => {
                let Some(request) = self.requests.issue() else {
                    return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
                };
                self.replies
                    .register(WorkerKind::Provider, request, reply, move |result| {
                        Internal::ProviderCacheCleared {
                            request,
                            result: result.map_err(failure_text),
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

    fn list_ollama_models(&mut self) -> DispatchOutcome {
        let Some(runtime) = self.workers.provider.as_ref() else {
            return DispatchOutcome::Rejected(self.provider_unavailable());
        };
        match runtime.request_ollama_models() {
            Ok(reply) => {
                let Some(request) = self.requests.issue() else {
                    return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
                };
                self.ollama_models_request = Some(request);
                self.replies
                    .register(WorkerKind::Provider, request, reply, move |result| {
                        Internal::ProviderOllamaModels {
                            request,
                            models: match result {
                                Ok(inner) => inner,
                                Err(failure) => Err(failure_text(failure)),
                            },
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

    // ---- settings ------------------------------------------------------

    fn send_settings(
        &mut self,
        kind: SettingsRequestKind,
        build: impl FnOnce(u64) -> SettingsCommand,
    ) -> DispatchOutcome {
        let Some(runtime) = self.workers.settings.as_ref() else {
            return DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Settings,
                detail: self
                    .snapshot
                    .worker_error(WorkerKind::Settings)
                    .unwrap_or("the settings worker is unavailable")
                    .to_string(),
            });
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        match runtime.send(build(request.get())) {
            Ok(()) => {
                if matches!(kind, SettingsRequestKind::Load) {
                    self.snapshot.settings_loading = true;
                }
                self.settings_requests.insert(request.get(), kind);
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Settings,
                detail: error.to_string(),
            }),
        }
    }

    fn settings_load(&mut self) -> DispatchOutcome {
        self.send_settings(SettingsRequestKind::Load, |request_id| {
            SettingsCommand::Load { request_id }
        })
    }

    fn settings_save(&mut self, settings: Box<AppSettings>, repair: bool) -> DispatchOutcome {
        // The echo feeds the snapshot and the `Saved` fact, so it must carry
        // the availability flags the staged actions imply but never the
        // plaintext the dialog put in the document's secret fields: the
        // drafts were wiped on save, and re-injecting them here kept every
        // key in shell state for the rest of the session (2026-09-03
        // audit). The document itself (moved into the command below) still
        // drives the engine's transactional save.
        let mut echo = (*settings).clone();
        echo.open_ai_api_key = None;
        echo.anthropic_api_key = None;
        echo.gemini_api_key = None;
        echo.deepseek_api_key = None;
        echo.custom_api_key = None;
        self.send_settings(
            SettingsRequestKind::Save {
                echo: Box::new(echo),
                repair,
            },
            move |request_id| SettingsCommand::Save {
                request_id,
                settings,
            },
        )
    }

    fn settings_update(&mut self, update: SettingsUpdate) -> DispatchOutcome {
        // An unreadable document cannot take a field update; the person's
        // first change in Settings saves the safe fallback with that change,
        // which is the "until the user saves Settings" of
        // `settings_when_unreadable`.
        if self.settings_unreadable
            && let SettingsUpdate::Edit { before, after } = &update
        {
            let mut next = self.snapshot.settings.clone();
            let previous = Box::new(next.clone());
            next.apply_edit(before, after);
            let outcome = self.settings_save(Box::new(next.clone()), true);
            if outcome.is_accepted() {
                // The read model shows the repaired document at once, and
                // later edits build on it. The file counts as repaired only
                // when the worker confirms the write (`SettingsOutcome::Saved`
                // clears the flag): a failed save leaves it unreadable, so the
                // next edit repairs it again instead of failing on a field
                // update against a corrupt document. What the change sets off
                // (monitoring, History, the provider) waits for that too.
                self.settings_repair_base.get_or_insert(previous);
                self.snapshot.settings = next;
            }
            return outcome;
        }
        self.settings_update_with_sync(update, true)
    }

    fn settings_update_with_sync(
        &mut self,
        update: SettingsUpdate,
        sync_provider: bool,
    ) -> DispatchOutcome {
        self.send_settings(
            SettingsRequestKind::Update { sync_provider },
            move |request_id| SettingsCommand::Update { request_id, update },
        )
    }

    fn settings_credential(&mut self, action: ProviderCredentialCommand) -> DispatchOutcome {
        match action {
            ProviderCredentialCommand::Commit(transaction) => {
                self.send_settings(SettingsRequestKind::Credential(None), move |request_id| {
                    SettingsCommand::CommitProviderCredentials {
                        request_id,
                        transaction: *transaction,
                    }
                })
            }
            ProviderCredentialCommand::Store { provider, key } => {
                match ProviderKeyId::parse(&provider) {
                    Ok(provider) => {
                        let stored = !key.is_empty();
                        self.send_settings(
                            SettingsRequestKind::Credential(Some((provider, stored))),
                            move |request_id| SettingsCommand::StoreProviderKey {
                                request_id,
                                provider,
                                key,
                            },
                        )
                    }
                    Err(error) => DispatchOutcome::Rejected(RejectReason::Invalid {
                        detail: error.to_string(),
                    }),
                }
            }
            ProviderCredentialCommand::Clear { provider } => {
                match ProviderKeyId::parse(&provider) {
                    Ok(provider) => self.send_settings(
                        SettingsRequestKind::Credential(Some((provider, false))),
                        move |request_id| SettingsCommand::ClearProviderKey {
                            request_id,
                            provider,
                        },
                    ),
                    Err(error) => DispatchOutcome::Rejected(RejectReason::Invalid {
                        detail: error.to_string(),
                    }),
                }
            }
        }
    }

    fn apply_loaded_settings(&mut self, settings: AppSettings) {
        if !settings.auto_save || !settings.retain_history {
            self.scan.disarm_history();
        }
        if !settings.auto_fix_safe_issues {
            self.scan.disarm_fixes();
            self.after_scan_pending = None;
        }
        if (self.chat_consent.is_some() || self.chat_policy_write.is_some())
            && (!settings.ai_enabled
                || self.snapshot.settings.preferred_ai_provider != settings.preferred_ai_provider
                || Self::provider_models_changed(&self.snapshot.settings, &settings)
                || self.snapshot.settings.custom_endpoint != settings.custom_endpoint
                || self.snapshot.settings.local_ai_endpoint != settings.local_ai_endpoint
                || (self.chat_consent.is_some()
                    && self.snapshot.settings.cloud_fallback_policy
                        != settings.cloud_fallback_policy))
        {
            self.retire_cloud_retry();
        }
        if !settings.ai_enabled && self.snapshot.settings.ai_enabled {
            self.clear_workflow();
            self.retire_scan_reviews();
            let _ = self.chat_cancel();
            let _ = self.cancel_report();
            let _ = self.cancel_analysis();
            let _ = self.cancel_fix_plan();
            // A delayed probe or earlier provider selection must not replace
            // an assistant choice just restored with AI disabled.
            self.provider_status_request = None;
            self.provider_preference_request = None;
            self.subscription_accounts_request = None;
            self.snapshot.provider_loading = false;
            self.snapshot.provider_status = None;
            self.queue.mark_changes(crate::SnapshotChanges::PROVIDERS);
        }
        self.workers.set_retention(RetentionPolicy::from(&settings));
        self.startup_gate.apply_preference(settings.scan_on_startup);
        if self.snapshot.settings.network_tests_enabled != settings.network_tests_enabled {
            self.snapshot.scan_overview = None;
        }
        let monitoring_changed =
            self.snapshot.settings.proactive_monitoring != settings.proactive_monitoring;
        let retention_changed = self.snapshot.settings.retain_history != settings.retain_history;
        let limit_changed = self.snapshot.settings.history_limit != settings.history_limit;
        self.snapshot.settings = settings;
        if monitoring_changed {
            self.reset_pressure();
            let _ = self.apply_monitor_activity();
        }
        if retention_changed {
            if self.snapshot.settings.retain_history {
                self.restore_cases();
            } else {
                self.forget_cases();
            }
        } else if limit_changed && self.snapshot.settings.retain_history {
            self.recheck_retention();
        }
        self.snapshot.settings_error = None;
    }

    // ---- export --------------------------------------------------------

    fn export_results(&mut self, mut kind: ExportRequestKind) -> DispatchOutcome {
        if let Err(reason) = self.require_current_findings() {
            return DispatchOutcome::Rejected(reason);
        }
        let Some(overview) = self.snapshot.scan_overview.clone() else {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "The scan summary is still being prepared".to_string(),
            });
        };
        let Some(runtime) = self.workers.export.as_ref() else {
            return DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Export,
                detail: self
                    .snapshot
                    .worker_error(WorkerKind::Export)
                    .unwrap_or("native report generation is unavailable")
                    .to_string(),
            });
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let results = self.scan.snapshot().evidence();
        if let ExportRequestKind::Review(review) = &mut kind {
            review.attach_case(self.snapshot.guidance.current.clone());
            review.attach_link(self.snapshot.guidance.linked_case());
            review.attach_changes(&self.snapshot.guidance.changes);
        }
        match runtime.enqueue(ExportRequest {
            request_id: request.get(),
            kind,
            results,
            overview,
        }) {
            Ok(()) => {
                self.export_requests.push(request.get());
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Export,
                detail: error.to_string(),
            }),
        }
    }

    // ---- system and updates -------------------------------------------

    fn request_system_identity(&mut self) {
        let _ = self.request_system(SystemRequestKind::SystemInfo);
        let _ = self.request_system(SystemRequestKind::Architecture);
    }

    fn request_system(&mut self, kind: SystemRequestKind) -> DispatchOutcome {
        let Some(runtime) = self.workers.system.as_ref() else {
            return DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::System,
                detail: self
                    .snapshot
                    .worker_error(WorkerKind::System)
                    .unwrap_or("the system worker is unavailable")
                    .to_string(),
            });
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        match runtime.enqueue(SystemRequest {
            request_id: request.get(),
            kind,
        }) {
            Ok(()) => {
                match kind {
                    SystemRequestKind::SystemInfo => self.system_info_request = Some(request),
                    SystemRequestKind::Architecture => self.architecture_request = Some(request),
                }
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::System,
                detail: error.to_string(),
            }),
        }
    }

    fn check_for_updates(&mut self, reason: UpdateCheckReason) -> DispatchOutcome {
        if let Some((_, interest)) = &mut self.update_request {
            if reason == UpdateCheckReason::Manual && *interest == UpdateCheckReason::Startup {
                *interest = UpdateCheckReason::Manual;
                return DispatchOutcome::accepted();
            }
            return DispatchOutcome::Ignored {
                detail: "an update check is already running",
            };
        }
        let Some(runtime) = self.workers.update.as_ref() else {
            return DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Update,
                detail: self
                    .snapshot
                    .worker_error(WorkerKind::Update)
                    .unwrap_or("the update worker is unavailable")
                    .to_string(),
            });
        };
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let throttle = Arc::clone(&self.ports.update_throttle);
        let clock = Arc::clone(&self.ports.environment);
        let writer = Arc::clone(&throttle);
        let completion_clock = Arc::clone(&clock);
        let queued = runtime.request_scheduled_check(
            move || {
                let allowed = reason == UpdateCheckReason::Manual
                    || throttle.should_check(clock.now_millis());
                schedule(reason, false, allowed) == UpdateSchedule::Check
            },
            move || {
                let _ = writer.record(completion_clock.now_millis());
            },
        );
        match queued {
            Ok(reply) => {
                self.snapshot.update.in_flight = true;
                self.snapshot.update.failed = false;
                self.update_request = Some((request, reason));
                self.replies
                    .register(WorkerKind::Update, request, reply, move |result| {
                        Internal::Update {
                            request,
                            outcome: result.map_err(failure_text),
                        }
                    });
                DispatchOutcome::accepted_request(request)
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::WorkerUnavailable {
                worker: WorkerKind::Update,
                detail: error.to_string(),
            }),
        }
    }

    fn restart_as_admin(&mut self) -> DispatchOutcome {
        if !self.prepare_relaunch() {
            return DispatchOutcome::Ignored {
                detail: "Review suspended applications before restarting.",
            };
        }
        self.restart_after_review()
    }

    fn restart_after_review(&mut self) -> DispatchOutcome {
        if self.processes.relaunch_pending {
            return DispatchOutcome::Ignored {
                detail: "An administrator restart is already pending.",
            };
        }
        self.release_review();
        let elevation = Arc::clone(&self.ports.elevation);
        let sender = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        let spawned = std::thread::Builder::new()
            .name("wfdiag-app-elevation".to_string())
            .spawn(move || {
                let _ = sender.send(Internal::Elevation(elevation.restart_as_admin()));
                queue.wake();
            });
        match spawned {
            Ok(_) => {
                self.processes.relaunch_pending = true;
                DispatchOutcome::accepted()
            }
            Err(error) => DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: error.to_string(),
            }),
        }
    }

    // ---- draining ------------------------------------------------------

    fn spawn<F>(&self, future: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        if let Some(executor) = self.executor.as_ref() {
            executor.spawn(future);
        }
    }

    fn drain_internal(&mut self) {
        let mut messages = Vec::new();
        for _ in 0..CHANNEL_DRAIN_LIMIT {
            match self.internal_rx.try_recv() {
                Ok(message) => messages.push(message),
                Err(_) => break,
            }
        }
        if messages.len() == CHANNEL_DRAIN_LIMIT {
            self.queue.wake();
        }
        for message in messages {
            self.apply_internal(message);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn apply_internal(&mut self, message: Internal) {
        match message {
            Internal::ChatGptAccount {
                request,
                refresh_provider,
            } => {
                if self
                    .chatgpt_pending
                    .as_ref()
                    .is_some_and(|(id, _)| *id == request)
                {
                    self.chatgpt_pending = None;
                    if refresh_provider && !self.terminating {
                        let _ = self.request_provider_status();
                    }
                }
            }
            Internal::ScanStarted {
                session_id,
                kind,
                total,
            } => {
                if !self.scan.session_started(session_id.clone(), kind, total) {
                    return;
                }
                // Validation failures and overlay rechecks must not consume the
                // privacy choice. A session that started consumes it once.
                if !self.scan.has_overlay() && self.scan.snapshot().private {
                    self.snapshot.next_scan_private = false;
                }
                self.queue.push(AppEvent::Scan(ScanEvent::Started {
                    session_id: session_id.clone(),
                    kind,
                    total,
                }));
                if self.scan.cancel_requested() {
                    // The user cancelled while `start_session` was still in
                    // flight. Cancel the newly created session on the runtime
                    // and finalize locally — `launch_scan_run` was never
                    // spawned, so no runner will emit `Internal::ScanFinished`.
                    let _ = self.cancel_scan();
                    self.apply_scan_finished(&session_id, true, Ok(Arc::new(HashMap::new())));
                } else {
                    self.launch_scan_run(session_id);
                }
            }
            Internal::ScanStartFailed { error } => {
                self.scan.start_failed();
                self.abandon_scan_dependents(false);
                self.queue
                    .push(AppEvent::Scan(ScanEvent::StartFailed { error }));
            }
            Internal::ScanFinished {
                session_id,
                cancelled,
                evidence,
            } => self.apply_scan_finished(&session_id, cancelled, evidence),
            Internal::ScanCancelFinished { session_id, error } => {
                if self.scan.snapshot().session_id.as_deref() != Some(session_id.as_str()) {
                    return;
                }
                if let Some(error) = error {
                    self.scan.cancel_failed();
                    self.queue
                        .push(AppEvent::Scan(ScanEvent::CancelFailed { error }));
                } else {
                    self.queue
                        .push(AppEvent::Scan(ScanEvent::CancelAcknowledged));
                }
            }
            Internal::Elevation(result) => {
                self.processes.relaunch_pending = false;
                let event = match result {
                    Ok(restarted) => SystemEvent::ElevationAttempted { restarted },
                    Err(error) => SystemEvent::ElevationFailed { error },
                };
                self.queue.push(AppEvent::System(event));
            }
            Internal::History {
                request,
                kind,
                scan_id,
                payload,
            } => self.apply_history_reply(request, kind, scan_id, payload),
            Internal::OnDeviceSetup(reply) => self.apply_ondevice_setup(reply),
            Internal::Setup(reply) => self.apply_local_setup(reply),
            Internal::Dropout(request, reply) => self.dropout_reply(request, reply),
            Internal::Processes(request, reply) => self.process_reply(request, reply),
            Internal::RecordingExpired(request) => self.recording_expired(request),
            Internal::RecordingEvents { request, events } => self.recording_events(request, events),
            Internal::KnownGood {
                request,
                reading,
                result,
            } => self.resolved_known_good(request, reading, result),
            Internal::RecentCases { request, result } => self.restored_cases(request, result),
            Internal::BootObserved(boot) => {
                let now = self.ports.environment.now();
                let view = &mut self.snapshot.guidance;
                view.boot = wfdiag_native_issues::guidance::Boot {
                    reported: boot.reported.filter(|time| time.secs > 0 && *time <= now),
                    started: boot.started.filter(|time| time.secs > 0),
                };
                view.project();
                self.queue.mark_changes(crate::SnapshotChanges::HISTORY);
            }
            Internal::CaseSaved { request, result } => self.case_saved(request, result),
            Internal::HistoryAutoSave { session_id, result } => {
                if result == Ok(wfdiag_native_history::SaveOutcome::NotRetained) {
                    self.case_not_saved(&session_id);
                    self.snapshot.history.error = None;
                    self.finish_scan(session_id, None);
                    return;
                }
                let result = result.map(|_| ());
                if result.is_ok() {
                    self.scan_saved_for_case(&session_id);
                    self.snapshot.history.error = None;
                } else if let Err(error) = result.as_ref() {
                    self.case_not_saved(&session_id);
                    self.snapshot.history.error = Some(error.clone());
                }
                self.queue.push(AppEvent::History(match result.clone() {
                    Ok(()) => HistoryEvent::ScanSaved {
                        scan_id: session_id.clone(),
                    },
                    Err(error) => HistoryEvent::Failed {
                        request: HistoryRequest::AutoSave,
                        error,
                    },
                }));
                self.finish_scan(session_id, Some(result));
            }
            Internal::Update { request, outcome } => {
                let Some((_, interest)) = self.update_request.take_if(|(id, _)| *id == request)
                else {
                    // A superseded or already-expired check.
                    return;
                };
                self.snapshot.update.in_flight = false;
                match outcome {
                    Ok(None) if interest == UpdateCheckReason::Manual && !self.terminating => {
                        if let DispatchOutcome::Rejected(reason) =
                            self.check_for_updates(UpdateCheckReason::Manual)
                        {
                            self.snapshot.update.failed = true;
                            self.queue.push(AppEvent::Update(UpdateEvent::Failed {
                                error: reason.to_string(),
                            }));
                        }
                    }
                    Ok(None) => self.queue.push(AppEvent::Update(UpdateEvent::Throttled)),
                    Ok(Some(outcome)) => {
                        self.snapshot.update.available = outcome.available().cloned();
                        self.snapshot.update.last_outcome = Some(outcome.clone());
                        self.queue
                            .push(AppEvent::Update(UpdateEvent::Checked(Box::new(outcome))));
                    }
                    Err(error) => {
                        self.snapshot.update.failed = true;
                        self.queue
                            .push(AppEvent::Update(UpdateEvent::Failed { error }));
                    }
                }
            }
            Internal::ProviderStatus { request, status } => {
                if self.provider_status_request != Some(request) {
                    return;
                }
                self.provider_status_request = None;
                self.snapshot.provider_loading = self.provider_preference_request.is_some();
                match status {
                    Ok(status) => {
                        self.adopt_provider_status(&status);
                        self.queue
                            .push(AppEvent::Provider(ProviderEvent::Status(status.clone())));
                        let preference = parse_provider_preference(
                            &self.snapshot.settings.preferred_ai_provider,
                        );
                        self.project_subscription_accounts(&status, preference);
                    }
                    Err(error) => {
                        // End work that was waiting on this check. A request
                        // parked only behind its prerequisite scan, with a
                        // usable status already known, keeps waiting: the
                        // scan's completion resumes it.
                        if !self.pending_intent_waits_for_scan() {
                            self.finish_deferred_work(Some(
                                "Could not check the AI provider. Check your setup and retry."
                                    .into(),
                            ));
                        }
                        self.queue.push(AppEvent::Provider(ProviderEvent::Failed {
                            source: crate::event::ProviderFailureSource::Status,
                            error,
                        }));
                    }
                }
            }
            Internal::SubscriptionAccounts { request, probes } => {
                if self.subscription_accounts_request != Some(request) {
                    return;
                }
                self.subscription_accounts_request = None;
                match probes {
                    Ok(probes) => self.apply_subscription_probes(&probes),
                    Err(error) => {
                        self.queue.push(AppEvent::Provider(ProviderEvent::Failed {
                            source: crate::event::ProviderFailureSource::Subscription,
                            error,
                        }));
                    }
                }
            }
            Internal::ProviderPreference {
                request,
                preference,
                status,
            } => {
                if self.provider_preference_request != Some(request) {
                    return;
                }
                self.provider_preference_request = None;
                // A newer read can finish before this reply is drained. It
                // owns the projected status, but not the settings mutation.
                let project_status = self.provider_status_request.is_some();
                if self.provider_status_request == Some(request) {
                    self.provider_status_request = None;
                }
                self.snapshot.provider_loading = self.provider_status_request.is_some();
                match status {
                    Ok(status) => {
                        if project_status {
                            self.adopt_provider_status(&status);
                        }
                        // Keep the snapshot's settings in sync with the applied
                        // preference and persist it when the preference was
                        // changed outside a full SaveSettings round-trip.
                        if self.snapshot.settings.preferred_ai_provider != preference {
                            self.retire_cloud_retry();
                            self.snapshot
                                .settings
                                .preferred_ai_provider
                                .clone_from(&preference);
                            let _ = self.settings_update_with_sync(
                                SettingsUpdate::PreferredAiProvider(preference.clone()),
                                false,
                            );
                        }
                        let applied = parse_provider_preference(&preference);
                        self.queue
                            .push(AppEvent::Provider(ProviderEvent::PreferenceApplied {
                                preference,
                                status: status.clone(),
                            }));
                        if project_status {
                            self.project_subscription_accounts(&status, applied);
                        }
                    }
                    Err(error) => {
                        self.finish_deferred_work(Some(
                            "The requested provider change failed. Review your selection and retry.".into()
                        ));
                        self.queue
                            .push(AppEvent::Provider(ProviderEvent::PreferenceRejected {
                                reason: error,
                            }));
                    }
                }
            }
            Internal::ProviderCacheCleared { request, result } => {
                let _ = request;
                match result {
                    Ok(()) => {
                        self.queue
                            .push(AppEvent::Provider(ProviderEvent::CacheCleared));
                    }
                    Err(error) => {
                        self.queue.push(AppEvent::Provider(ProviderEvent::Failed {
                            source: crate::event::ProviderFailureSource::CacheClear,
                            error,
                        }));
                    }
                }
            }
            Internal::ProviderOllamaModels { request, models } => {
                if self.ollama_models_request != Some(request) {
                    // A superseded model-list request: only the newest
                    // issued request may publish its list.
                    return;
                }
                self.ollama_models_request = None;
                match models {
                    Ok(models) => self
                        .queue
                        .push(AppEvent::Provider(ProviderEvent::OllamaModels(models))),
                    Err(error) => {
                        self.queue.push(AppEvent::Provider(ProviderEvent::Failed {
                            source: crate::event::ProviderFailureSource::ModelList,
                            error,
                        }));
                    }
                }
            }
            Internal::ReportBaseline {
                request,
                generation,
                comparison,
            } => self.start_report_generation(request, *generation, comparison.map(|value| *value)),
            Internal::ProcessPage { request, outcome } => {
                if self.process_page_request != Some(request) {
                    return;
                }
                self.process_page_request = None;
                match outcome {
                    Ok(ProcessQueryOutcome::Page(page)) => {
                        if self
                            .snapshot
                            .monitor
                            .process_detail
                            .as_ref()
                            .is_some_and(|d| page.creation_stamp(d.pid) != Some(d.creation_ticks))
                        {
                            self.snapshot.monitor.process_detail = None;
                        }
                        self.snapshot.monitor.process_page = Some((*page).clone());
                        self.queue
                            .push(AppEvent::Monitor(MonitorEvent::ProcessPage(page)));
                    }
                    Ok(ProcessQueryOutcome::Superseded) => {
                        self.queue
                            .push(AppEvent::Monitor(MonitorEvent::ProcessPageSuperseded));
                    }
                    Err(error) => {
                        self.snapshot.monitor.error = Some(error.clone());
                        self.queue
                            .push(AppEvent::Monitor(MonitorEvent::Unavailable {
                                reason: error,
                            }));
                    }
                }
            }
            Internal::ProcessDetail {
                request,
                pid,
                stamp,
                detail,
            } => {
                // Only the newest request's reply is applied (#198): the port
                // answers each request on its own thread, so an older reply can
                // land after a newer one was issued.
                if self.process_detail_request != Some(request) {
                    return;
                }
                self.process_detail_request = None;
                match detail {
                    Ok(mut detail) => {
                        if detail.pid != pid {
                            return;
                        }
                        if !stamp.is_some_and(|time| {
                            detail.matches(pid, time)
                                && self
                                    .snapshot
                                    .monitor
                                    .process_page
                                    .as_ref()
                                    .and_then(|page| page.creation_stamp(pid))
                                    == Some(time)
                        }) {
                            detail.image_path = None;
                        }
                        self.snapshot.monitor.process_detail = Some(detail.clone());
                        self.queue
                            .push(AppEvent::Monitor(MonitorEvent::ProcessDetail(Box::new(
                                detail,
                            ))));
                    }
                    Err(error) => {
                        // Page and network report their failures in the
                        // domain's own terms; detail must not be the silent
                        // one (the host otherwise learns only the generic
                        // ReplyTimedOut).
                        self.snapshot.monitor.error = Some(error.clone());
                        self.queue
                            .push(AppEvent::Monitor(MonitorEvent::Unavailable {
                                reason: error,
                            }));
                    }
                }
            }
            Internal::NetworkConnections {
                request,
                connections,
            } => {
                self.finish_connections(request, connections);
            }
        }
    }

    fn apply_scan_finished(
        &mut self,
        session_id: &str,
        cancelled: bool,
        evidence: Result<SharedScanEvidence, String>,
    ) {
        // Every event was accepted before `run_session` returned; take them
        // here too so the final counters never depend on thread ordering.
        self.drain_diagnostic_events();
        let allow_fixes = self.scan.policy().is_some_and(|p| p.after_scan_fixes)
            && self.cases.next_continuation.is_none()
            && self.verification.is_none()
            && !self.automation.active();
        let skipped = self.scan.snapshot().skipped_ids.clone();
        let outcome = self
            .scan
            .finish_run(session_id, cancelled, evidence, &self.snapshot.catalog);
        match outcome {
            RunOutcome::Stale => {}
            RunOutcome::Cancelled => {
                self.abandon_scan_dependents(true);
                self.queue.push(AppEvent::Scan(ScanEvent::Cancelled));
            }
            RunOutcome::Failed { error, stopped } => {
                self.abandon_scan_dependents(false);
                self.queue
                    .push(AppEvent::Scan(ScanEvent::Failed { error, stopped }));
            }
            RunOutcome::Incomplete {
                completed,
                expected,
            } => {
                self.abandon_scan_dependents(false);
                self.queue.push(AppEvent::Scan(ScanEvent::Incomplete {
                    completed,
                    expected,
                }));
            }
            RunOutcome::TargetedFailed { error } => {
                self.abandon_scan_dependents(false);
                self.queue
                    .push(AppEvent::Scan(ScanEvent::TargetedFailed { error }));
            }
            RunOutcome::TargetedCommitted {
                session_id,
                task_ids,
                evidence,
            } => {
                self.cases.skipped = skipped;
                // A second overlay can supersede a pending detection before
                // the first reply arrives. Both sets of inputs are fresh.
                for id in &task_ids {
                    if !self.cases.rechecked.contains(id) {
                        self.cases.rechecked.push(id.clone());
                    }
                }
                // The verification rerun's evidence is in: only a projection
                // committed from here on is a verdict (2026-09-03 audit).
                if let Some(pending) = self.verification.as_mut() {
                    pending.evidence_ready = true;
                }
                self.queue
                    .push(AppEvent::Scan(ScanEvent::TargetedCommitted {
                        session_id: session_id.clone(),
                        task_ids,
                    }));
                self.commit_scan_evidence(session_id, evidence);
            }
            RunOutcome::Committed {
                session_id,
                evidence,
                auto_save,
            } => {
                self.scan.mark_captured(self.ports.environment.now());
                self.cases.skipped = skipped;
                self.begin_case(&session_id, auto_save);
                // A verification that had no committed session to overlay
                // runs as a replacement; its commit is still the rerun's.
                if let Some(pending) = self.verification.as_mut() {
                    pending.evidence_ready = true;
                }
                let snapshot = self.scan.snapshot();
                self.queue.push(AppEvent::Scan(ScanEvent::Committed {
                    session_id: session_id.clone(),
                    completed: snapshot.completed,
                    errors: snapshot.errors,
                    duration_ms: snapshot.duration_ms,
                    auto_save,
                }));
                self.commit_scan_evidence(session_id.clone(), evidence);
                // The completed session is the only place that can arm
                // automation. A projection or refresh by itself cannot.
                if allow_fixes
                    && self
                        .issues
                        .pending()
                        .is_some_and(|p| p.session_id == session_id)
                {
                    self.after_scan_pending = self.issues.committed_epoch();
                }
                if auto_save {
                    self.begin_history_auto_save(session_id);
                } else {
                    self.queue.push(AppEvent::Scan(ScanEvent::Finalized {
                        session_id,
                        history: None,
                    }));
                }
            }
        }
    }

    /// End AI work that required this evidence. A verification rerun
    /// that could not commit must also release the automation session.
    fn abandon_scan_dependents(&mut self, cancelled: bool) {
        self.cases.next_continuation = None;
        self.after_scan_pending = None;
        self.end_deferred_scan_work(cancelled);
        if let Some(mut pending) = self.verification.take() {
            pending.evidence_ready = false;
            self.publish_verification(&pending);
        }
        // Whatever the session was waiting for (a verification or a plain
        // refresh after a maintenance action) can no longer arrive.
        if self.automation.await_projection {
            self.finish_automation();
        }
    }

    fn publish_verification(&mut self, pending: &PendingVerification) {
        let (mut resolved, unresolved, mut not_rechecked) =
            verification_result(pending, &self.snapshot.issues);
        if let Some(case) = &self.snapshot.guidance.current {
            resolved.retain(|id| {
                if case.unverified_target(&pending.run_id, id) {
                    not_rechecked.push(id.clone());
                    false
                } else {
                    true
                }
            });
        }
        self.case_verdict(&pending.run_id, &resolved, &unresolved, &not_rechecked);
        if self.automation.active() {
            let totals = &mut self.automation.totals;
            totals.resolved += resolved.len();
            totals.unresolved += unresolved.len();
            totals.not_rechecked += not_rechecked.len();
        }
        self.audit(
            crate::ports::audit::AuditKind::Verified,
            serde_json::json!({
                "runId": pending.run_id,
                "resolved": resolved,
                "unresolved": unresolved,
                "notRechecked": not_rechecked,
            }),
        );
        self.queue.push(AppEvent::Action(ActionEvent::Verified {
            run_id: pending.run_id.clone(),
            resolved,
            unresolved,
            not_rechecked,
        }));
    }

    fn apply_history_listing(&mut self, listing: HistoryInventory, verified: bool) -> HistoryEvent {
        let HistoryInventory {
            summaries: scans,
            unreadable,
            recovery,
        } = listing;
        self.cases.unlisted_saves = 0;
        self.adopt_clear_survivor(recovery);
        if verified {
            self.snapshot.history.verification = VerificationState::Complete;
            self.clear_history_comparison();
            self.snapshot.history.trends.clear();
        }
        self.snapshot.history.unreadable = unreadable;
        if self.snapshot.history.summaries.first().map(|scan| &scan.id)
            != scans.first().map(|scan| &scan.id)
        {
            self.clear_history_comparison();
        }
        self.reconcile_retained_cases(&scans);
        if self
            .snapshot
            .history
            .delete_review
            .as_ref()
            .is_some_and(|pending| {
                !scans
                    .iter()
                    .any(|r| r.id == pending.id && r.timestamp == pending.at)
            })
        {
            self.snapshot.history.delete_review = None;
        }
        if verified && self.snapshot.settings.retain_history {
            // Re-read retained assessments and the existing reference
            // using their original identity. Never replace the live case.
            self.snapshot.guidance.recent.clear();
            self.snapshot.guidance.resumed = None;
            self.snapshot.guidance.project();
            self.restore_cases();
        }
        self.snapshot.history.summaries.clone_from(&scans);
        self.snapshot.history.error = None;
        HistoryEvent::Listed { scans }
    }

    fn apply_history_reply(
        &mut self,
        request: RequestId,
        kind: HistoryRequest,
        scan_id: Option<String>,
        payload: HistoryPayload,
    ) {
        if self.history_latest.get(&kind) != Some(&request) {
            // A superseded request of the same kind. Dropping it is what keeps
            // an older list from overwriting the newest one.
            return;
        }
        self.history_latest.remove(&kind);
        if kind == HistoryRequest::Delete {
            self.snapshot.history.deleting = None;
        }
        self.sync_history_loading();
        let token = if kind == HistoryRequest::List {
            // Cancelling or failing a read leaves a retryable identity. A
            // successful listing resolves it below, in this same drain.
            self.set_case_recovery(crate::domain::cases::SessionRecovery::NeedsRetry);
            self.history_verification.take()
        } else {
            None
        };
        let event = match payload {
            HistoryPayload::Summaries(Ok(None)) => {
                self.snapshot.history.verification = VerificationState::Cancelled;
                HistoryEvent::VerificationCancelled
            }
            HistoryPayload::Summaries(Ok(Some(listing))) => {
                self.apply_listed(listing, token.is_some())
            }
            HistoryPayload::Record(Ok(scan)) => HistoryEvent::Loaded { scan },
            HistoryPayload::Comparison(Ok(comparison)) => {
                self.snapshot.history.comparison = Some((*comparison).clone());
                HistoryEvent::Compared { comparison }
            }
            HistoryPayload::ComparisonSummary(Ok(comparison)) => {
                self.snapshot.history.comparison_summary = Some((*comparison).clone());
                HistoryEvent::ComparedSummary { comparison }
            }
            HistoryPayload::OptionalComparison(Ok(comparison)) => {
                HistoryEvent::ComparedToLatest { comparison }
            }
            HistoryPayload::TaskDiff(Ok(diff)) => HistoryEvent::TaskDiff { diff },
            HistoryPayload::Trends(Ok(trends)) => {
                self.snapshot.history.trends.clone_from(&trends);
                HistoryEvent::Trends { trends }
            }
            HistoryPayload::Unit(Ok(())) => match kind {
                HistoryRequest::Label => HistoryEvent::LabelSaved {
                    scan_id: scan_id.unwrap_or_default(),
                },
                HistoryRequest::Tags => HistoryEvent::TagsSaved {
                    scan_id: scan_id.unwrap_or_default(),
                },
                HistoryRequest::Delete => {
                    let Some(scan_id) = scan_id else {
                        return;
                    };
                    self.retire_history_views();
                    self.snapshot
                        .history
                        .summaries
                        .retain(|row| row.id != scan_id);
                    self.forget_one_case(&scan_id);
                    HistoryEvent::Deleted { scan_id }
                }
                HistoryRequest::Clear => {
                    self.retire_history_views();
                    self.forget_cleared_cases();
                    self.snapshot.history.summaries.clear();
                    self.snapshot.history.unreadable = 0;
                    // Nothing survived, so an earlier failed Clear has
                    // nothing left to explain.
                    self.history_recovering = None;
                    self.snapshot.history.clear_failure = None;
                    HistoryEvent::Cleared
                }
                _ => return,
            },
            HistoryPayload::Summaries(Err(error))
            | HistoryPayload::Record(Err(error))
            | HistoryPayload::Comparison(Err(error))
            | HistoryPayload::ComparisonSummary(Err(error))
            | HistoryPayload::OptionalComparison(Err(error))
            | HistoryPayload::TaskDiff(Err(error))
            | HistoryPayload::Trends(Err(error))
            | HistoryPayload::Unit(Err(error)) => {
                if let Some(token) = token {
                    let _ = token.cancel();
                    self.snapshot.history.verification = VerificationState::Idle;
                }
                self.snapshot.history.error = Some(error.clone());
                HistoryEvent::Failed {
                    request: kind,
                    error,
                }
            }
        };
        let failed_clear = matches!(
            event,
            HistoryEvent::Failed {
                request: HistoryRequest::Clear,
                ..
            }
        );
        self.queue.push(AppEvent::History(event));
        if failed_clear {
            self.recover_from_failed_clear();
        }
    }

    /// A failed Clear still deleted whatever it could, so nothing the views
    /// hold can be trusted. Re-read what survived: the listing, the retained
    /// sessions and the known-good reference (if its scan is still there).
    /// The failure itself stays in the snapshot until the user acts again.
    fn recover_from_failed_clear(&mut self) {
        // Teardown answers every pending request as stopped. Nobody is left
        // to show a recovery to, and new reads would only delay the wait
        // for History's queued writes.
        if self.terminating {
            return;
        }
        let failure = self.snapshot.history.error.clone();
        self.retire_history_views();
        self.start_case_recovery();
        // A listing the user asks for before this one answers replaces it,
        // and if this one is refused or fails, theirs is the first to be
        // applied. Either way that listing is the one that shows what
        // survived.
        let _ = self.list_history(false);
        self.history_recovering.clone_from(&failure);
        self.snapshot.history.error = failure;
    }

    /// One applied listing. The first one after a failed Clear shows what
    /// survived, so it keeps that failure on screen and takes the open
    /// session back if its record is among the survivors.
    fn apply_listed(&mut self, listing: HistoryInventory, verified: bool) -> HistoryEvent {
        let failed_clear = self.history_recovering.take();
        let event = self.apply_history_listing(listing, verified);
        if failed_clear.is_some() {
            self.snapshot.history.error.clone_from(&failed_clear);
            // Recent sessions read the same index. Wait for a successful
            // listing so a locked index cannot leave a stale save error
            // after the user retries. Verification already reloads them.
            if !verified {
                self.restore_cases();
            }
        }
        // Its own field, so a later failure of another kind cannot be read
        // as the reason these scans remain. The next listing replaces it.
        self.snapshot.history.clear_failure = failed_clear;
        event
    }

    fn drain_diagnostic_events(&mut self) {
        let Some(receiver) = self.workers.diagnostic_events.as_ref() else {
            return;
        };
        let events = receiver.drain();
        let terminated = receiver.is_terminated();
        if events.is_empty() && !terminated {
            return;
        }
        for event in events {
            match event {
                UiEvent::TaskProgress(progress) => {
                    if self.scan.apply_progress(&progress, &self.snapshot.catalog) {
                        let snapshot = self.scan.snapshot();
                        self.queue.push(AppEvent::Scan(ScanEvent::Progress {
                            task_id: progress.task_id,
                            status: progress.status,
                            task_name: progress.task_name,
                            completed: snapshot.completed,
                            total: snapshot.total,
                        }));
                    }
                }
                UiEvent::DiagnosticResult(result) => {
                    let task_id = result.task_id.clone();
                    let success = result.success;
                    if self.scan.apply_result(result, &self.snapshot.catalog) {
                        let snapshot = self.scan.snapshot();
                        self.queue.push(AppEvent::Scan(ScanEvent::TaskResult {
                            task_id,
                            success,
                            completed: snapshot.completed,
                            errors: snapshot.errors,
                        }));
                    }
                }
                _ => {}
            }
        }
        if terminated && !self.terminating {
            self.queue.push(AppEvent::WorkerStopped {
                worker: WorkerKind::Diagnostics,
                unexpected: true,
            });
            self.workers.diagnostic_events = None;
        }
    }

    fn drain_monitor_events(&mut self) {
        let Some(receiver) = self.workers.monitor_events.as_ref() else {
            return;
        };
        let events = receiver.drain();
        let terminated = receiver.is_terminated();
        for event in events {
            if let UiEvent::SystemStats(stats) = event {
                // A cached CPU frame can acquire fresh drive and NPU data.
                // Publish that improvement without counting another reading.
                // For legacy producers only an identical frame is a duplicate.
                let previous = self.snapshot.monitor.latest.as_ref();
                if previous.is_some_and(|last| {
                    last == &stats || (stats.capture_id != 0 && last.capture_id > stats.capture_id)
                }) {
                    continue;
                }
                let cached = stats.capture_id != 0
                    && previous.is_some_and(|last| last.capture_id == stats.capture_id);
                self.snapshot.monitor.error = None;
                if !cached {
                    self.accept_performance_sample(&stats);
                }
                self.snapshot.monitor.latest = Some(stats.clone());
                self.queue
                    .push(AppEvent::Monitor(MonitorEvent::Stats(Box::new(stats))));
            }
        }
        if terminated && !self.terminating {
            if self.snapshot.monitor.performance.recording {
                let _ = self.finish_recording();
            }
            self.reset_pressure();
            self.snapshot.monitor.available = false;
            self.workers.monitor_events = None;
            self.workers.monitor = None;
            self.queue.push(AppEvent::WorkerStopped {
                worker: WorkerKind::Monitor,
                unexpected: true,
            });
        }
    }

    fn drain_settings_events(&mut self) {
        let mut events = Vec::new();
        let mut stopped = false;
        if let Some(receiver) = self.workers.settings_events.as_ref() {
            for _ in 0..CHANNEL_DRAIN_LIMIT {
                match receiver.try_recv() {
                    Ok(event) => events.push(event),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        stopped = true;
                        break;
                    }
                }
            }
        }
        let hit_limit = events.len() == CHANNEL_DRAIN_LIMIT;
        for event in events {
            self.apply_settings_event(event);
        }
        if hit_limit && !stopped {
            self.queue.wake();
        }
        if stopped && !self.terminating {
            let clean_stop = self.workers.settings_events.is_none();
            self.workers.settings_events = None;
            self.workers.settings = None;
            self.fail_outstanding_settings_requests();
            if !clean_stop {
                self.queue.push(AppEvent::WorkerStopped {
                    worker: WorkerKind::Settings,
                    unexpected: true,
                });
            }
        }
    }

    fn fail_outstanding_settings_requests(&mut self) {
        // Outstanding settings requests can never be answered once the worker
        // has stopped: clear loading and surface a failure per request so no
        // domain stays Busy/loading until restart.
        if self.snapshot.settings_loading || !self.settings_requests.is_empty() {
            self.snapshot.settings_loading = false;
            let error = "the settings worker stopped before replying".to_string();
            self.snapshot.settings_error = Some(error.clone());
            let outstanding = std::mem::take(&mut self.settings_requests);
            let mut kinds: Vec<(u64, SettingsRequestKind)> = outstanding.into_iter().collect();
            kinds.sort_by_key(|(request_id, _)| *request_id);
            for (id, kind) in kinds {
                self.setup_setting_result(id, Some(error.clone()));
                let failure_kind = match kind {
                    SettingsRequestKind::Load => crate::event::SettingsFailureKind::Load,
                    SettingsRequestKind::Save { .. } => crate::event::SettingsFailureKind::Save,
                    SettingsRequestKind::Update { .. } => crate::event::SettingsFailureKind::Update,
                    SettingsRequestKind::Credential(_) => {
                        crate::event::SettingsFailureKind::Credentials
                    }
                };
                self.queue.push(AppEvent::Settings(SettingsFact::Failed {
                    kind: failure_kind,
                    error: error.clone(),
                }));
            }
        }
        // A pending consent answer dies with the worker: resolve it as a chat
        // failure so the domain does not stay Busy on a prompt that can never
        // be answered (ChatReset remains the manual escape hatch).
        if self.chat_policy_write.take().is_some() || self.chat_consent.take().is_some() {
            self.finish_chat_failure(
                "Settings storage stopped before your choice could be saved — send the message again."
                    .to_string(),
            );
        }
    }

    fn provider_models_changed(previous: &AppSettings, next: &AppSettings) -> bool {
        previous.local_ai_model != next.local_ai_model
            || previous.ollama_model != next.ollama_model
            || previous.ollama_endpoint != next.ollama_endpoint
            || previous.ai_enabled != next.ai_enabled
            || previous.codex_model != next.codex_model
            || previous.claude_model != next.claude_model
            || previous.open_ai_model != next.open_ai_model
            || previous.anthropic_model != next.anthropic_model
            || previous.gemini_model != next.gemini_model
            || previous.deepseek_model != next.deepseek_model
            || previous.custom_model != next.custom_model
    }

    fn apply_settings_updated(
        &mut self,
        request_id: u64,
        mut settings: Box<AppSettings>,
        sync_provider: bool,
    ) {
        let has_newer_write = self.settings_requests.values().any(|pending| {
            matches!(
                pending,
                SettingsRequestKind::Save { .. } | SettingsRequestKind::Update { .. }
            )
        });
        let policy = settings.cloud_fallback_policy;
        // Sync a choice restored while AI was off only when AI is
        // re-enabled. Neither disabling nor editing a dormant model should
        // launch a status probe.
        let refresh = sync_provider && settings.ai_enabled;
        let preference_changed = refresh
            && (!self.snapshot.settings.ai_enabled
                || self.snapshot.settings.preferred_ai_provider != settings.preferred_ai_provider);
        let model_changed =
            refresh && Self::provider_models_changed(&self.snapshot.settings, &settings);
        let next_preference = settings.preferred_ai_provider.clone();
        if !sync_provider && has_newer_write {
            // Preserve a newer optimistic provider preference while an older
            // internal preference persistence finishes.
            settings
                .preferred_ai_provider
                .clone_from(&self.snapshot.settings.preferred_ai_provider);
        }
        self.apply_loaded_settings((*settings).clone());
        self.queue
            .push(AppEvent::Settings(SettingsFact::Updated { settings }));
        self.resolve_cloud_fallback_write(RequestId::from_raw(request_id), Ok(policy));
        if preference_changed {
            let _ = self.set_provider_preference(next_preference);
        } else if model_changed {
            let _ = self.request_provider_status();
        }
    }

    fn apply_settings_event(&mut self, event: SettingsEvent) {
        let (request_id, fact) = match event {
            SettingsEvent::Loaded { request_id, result } => (
                request_id,
                result.map(|settings| SettingsOutcome::Loaded(Box::new(settings))),
            ),
            SettingsEvent::Saved { request_id, result } => {
                (request_id, result.map(|()| SettingsOutcome::Saved))
            }
            SettingsEvent::Updated { request_id, result } => (
                request_id,
                result.map(|settings| SettingsOutcome::Updated(Box::new(settings))),
            ),
            SettingsEvent::ProviderKeyStored { request_id, result }
            | SettingsEvent::ProviderKeyCleared { request_id, result } => {
                (request_id, result.map(|()| SettingsOutcome::Credential))
            }
            SettingsEvent::ProviderCredentialsCommitted { request_id, result } => (
                request_id,
                result
                    .map(|()| SettingsOutcome::Credential)
                    .map_err(|error| {
                        wfdiag_native_settings::SettingsError::Runtime(error.to_string())
                    }),
            ),
            SettingsEvent::Stopped => {
                self.workers.settings_events = None;
                self.workers.settings = None;
                if !self.terminating {
                    self.fail_outstanding_settings_requests();
                    self.queue.push(AppEvent::WorkerStopped {
                        worker: WorkerKind::Settings,
                        unexpected: false,
                    });
                }
                return;
            }
        };
        let Some(kind) = self.settings_requests.remove(&request_id) else {
            // A reply for a request this service never made, or already
            // superseded: dropping it is the guard.
            return;
        };
        if matches!(kind, SettingsRequestKind::Load) {
            self.snapshot.settings_loading = self
                .settings_requests
                .values()
                .any(|pending| matches!(pending, SettingsRequestKind::Load));
        }
        match fact {
            Ok(SettingsOutcome::Loaded(settings)) => {
                self.note_settings_document_read_back();
                self.apply_loaded_settings((*settings).clone());
                self.queue
                    .push(AppEvent::Settings(SettingsFact::Loaded { settings }));
            }
            Ok(SettingsOutcome::Saved) => {
                if let SettingsRequestKind::Save { echo, repair } = kind {
                    self.apply_settings_saved(echo, repair);
                }
            }
            Ok(SettingsOutcome::Updated(settings)) => {
                let sync_provider = matches!(
                    kind,
                    SettingsRequestKind::Update {
                        sync_provider: true
                    }
                );
                self.apply_settings_updated(request_id, settings, sync_provider);
                self.setup_setting_result(request_id, None);
            }
            Ok(SettingsOutcome::Credential) => {
                // The read model says whether a key is stored, without
                // waiting for a reload.
                if let SettingsRequestKind::Credential(Some((provider, stored))) = kind {
                    self.snapshot.settings.set_key_flag(provider, stored);
                }
                self.queue
                    .push(AppEvent::Settings(SettingsFact::CredentialsCommitted));
            }
            Err(error) => {
                let error = error.to_string();
                self.setup_setting_result(request_id, Some(error.clone()));
                let failure_kind = match kind {
                    SettingsRequestKind::Load => crate::event::SettingsFailureKind::Load,
                    SettingsRequestKind::Save { .. } => crate::event::SettingsFailureKind::Save,
                    SettingsRequestKind::Update { .. } => crate::event::SettingsFailureKind::Update,
                    SettingsRequestKind::Credential(_) => {
                        crate::event::SettingsFailureKind::Credentials
                    }
                };
                self.snapshot.settings_error = Some(error.clone());
                if matches!(failure_kind, crate::event::SettingsFailureKind::Save) {
                    self.undo_failed_settings_repair();
                }
                self.queue.push(AppEvent::Settings(SettingsFact::Failed {
                    kind: failure_kind,
                    error,
                }));
                self.resolve_cloud_fallback_write(RequestId::from_raw(request_id), Err(()));
            }
        }
    }

    fn apply_settings_saved(&mut self, settings: Box<AppSettings>, repair: bool) {
        // The snapshot already shows a repairing change. Compare it with what
        // was in force before, or nothing would count as changed.
        if let Some(base) = self.settings_repair_base.take() {
            self.snapshot.settings = *base;
        }
        self.note_settings_saved();
        let current = &self.snapshot.settings;
        let chosen = (repair
            && settings.ai_enabled
            && (!current.ai_enabled
                || current.preferred_ai_provider != settings.preferred_ai_provider))
            .then(|| settings.preferred_ai_provider.clone());
        self.apply_loaded_settings((*settings).clone());
        self.queue
            .push(AppEvent::Settings(SettingsFact::Saved { settings }));
        if let Some(preference) = chosen {
            let _ = self.set_provider_preference(preference);
        }
    }

    /// A complete document was written: whatever was unreadable is repaired.
    fn note_settings_saved(&mut self) {
        self.settings_unreadable = false;
    }

    /// The document read back, so it is not unreadable any more (for example
    /// after the person fixed the file by hand). A load answered while a
    /// repairing save is still pending says nothing yet: that save decides.
    fn note_settings_document_read_back(&mut self) {
        if !self
            .settings_requests
            .values()
            .any(|pending| matches!(pending, SettingsRequestKind::Save { .. }))
        {
            self.settings_unreadable = false;
        }
    }

    /// A repairing save of an unreadable `settings.json` that failed leaves
    /// the file corrupt: the read model must not keep showing the change as
    /// made.
    fn undo_failed_settings_repair(&mut self) {
        if self.settings_unreadable
            && let Some(base) = self.settings_repair_base.take()
        {
            self.snapshot.settings = *base;
        }
    }

    fn drain_issue_replies(&mut self) {
        let mut completions = Vec::new();
        let mut stopped = false;
        if let Some(receiver) = self.workers.issue_replies.as_ref() {
            for _ in 0..CHANNEL_DRAIN_LIMIT {
                match receiver.try_recv() {
                    Ok(completion) => completions.push(completion),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        stopped = true;
                        break;
                    }
                }
            }
        }
        let hit_limit = completions.len() == CHANNEL_DRAIN_LIMIT;
        for mut completion in completions {
            let Some(pending) = self.issues.accept(&completion) else {
                // The evidence this reply was computed from is no longer
                // committed; a newer pending request stays intact.
                continue;
            };
            // A projection for a *new* scan is compared with the previous
            // scan's projection; a refresh of the same scan never announces.
            let previous_session = self
                .projected_issue_session
                .replace(pending.session_id.clone());
            let escalated = if previous_session.as_deref() == Some(pending.session_id.as_str()) {
                preserve_unchecked_verdicts(
                    &self.snapshot.issues,
                    &mut completion.issues,
                    &self.cases.rechecked,
                );
                Vec::new()
            } else {
                newly_critical(&self.snapshot.issues, &completion.issues)
            };
            let changed = self.snapshot.issues != completion.issues;
            self.snapshot.issues.clone_from(&completion.issues);
            self.project_case(&pending.session_id, completion.insights);
            self.snapshot.issue_error = None;
            self.snapshot.derived_invalidated = Invalidation::on_issue_projection(changed);
            self.apply_derived_invalidation(self.snapshot.derived_invalidated);
            self.advance_evidence_generation();
            self.reconcile_staged_reviews();
            self.queue.push(AppEvent::Issues(IssuesEvent::Updated {
                session_id: pending.session_id.clone(),
                issues: completion.issues,
            }));
            if !escalated.is_empty() {
                self.queue.push(AppEvent::Issues(IssuesEvent::NewCritical {
                    session_id: pending.session_id,
                    issues: escalated,
                }));
            }
            // Post-fix verification: a projection completes the verdict only
            // once the verification rerun's evidence has committed. Before
            // that, any accepted projection (a host RefreshIssues, say)
            // describes pre-fix evidence and must not be mistaken for a
            // verdict (2026-09-03 audit).
            let verification_ready = self
                .verification
                .as_ref()
                .is_some_and(|pending| pending.evidence_ready);
            if verification_ready {
                let pending = self.verification.take().expect("checked above");
                self.publish_verification(&pending);
            }
            // The automation layer: continue a session that waited for this
            // projection. New sessions are armed at commit time only. A
            // session whose verification is still mid-rerun keeps waiting.
            if self.automation.await_projection
                && self
                    .verification
                    .as_ref()
                    .is_none_or(|pending| pending.evidence_ready)
            {
                self.automation.await_projection = false;
                self.continue_automation();
            }
        }
        if hit_limit && !stopped {
            self.queue.wake();
        }
        if stopped && !self.terminating {
            self.workers.issue_replies = None;
            self.workers.issues = None;
            self.issues.abandon();
            self.snapshot.issue_error =
                Some("Issue detection stopped. Restart the app to retry.".into());
            self.queue.mark_changes(crate::SnapshotChanges::ISSUES);
            self.abandon_scan_dependents(false);
            self.queue.push(AppEvent::WorkerStopped {
                worker: WorkerKind::Issues,
                unexpected: true,
            });
        }
    }

    fn drain_export_replies(&mut self) {
        let mut completions = Vec::new();
        let mut stopped = false;
        if let Some(receiver) = self.workers.export_replies.as_ref() {
            for _ in 0..CHANNEL_DRAIN_LIMIT {
                match receiver.try_recv() {
                    Ok(completion) => completions.push(completion),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        stopped = true;
                        break;
                    }
                }
            }
        }
        let hit_limit = completions.len() == CHANNEL_DRAIN_LIMIT;
        for completion in completions {
            let Some(index) = self
                .export_requests
                .iter()
                .position(|request| *request == completion.request_id)
            else {
                continue;
            };
            self.export_requests.remove(index);
            let event = match completion.result {
                Ok(payload) => ExportEvent::Completed {
                    payload: Box::new(payload),
                },
                Err(error) => ExportEvent::Failed {
                    error: error.to_string(),
                },
            };
            self.queue.push(AppEvent::Export(event));
        }
        if hit_limit && !stopped {
            self.queue.wake();
        }
        if stopped && !self.terminating {
            self.workers.export_replies = None;
            self.workers.export = None;
            // Outstanding exports can never complete: fail each one so a
            // host waiting on a payload is not stranded.
            if !self.export_requests.is_empty() {
                let error = "the export worker stopped before replying".to_string();
                for _ in std::mem::take(&mut self.export_requests) {
                    self.queue.push(AppEvent::Export(ExportEvent::Failed {
                        error: error.clone(),
                    }));
                }
            }
            self.queue.push(AppEvent::WorkerStopped {
                worker: WorkerKind::Export,
                unexpected: true,
            });
        }
    }

    fn drain_system_replies(&mut self) {
        let mut completions = Vec::new();
        let mut stopped = false;
        if let Some(receiver) = self.workers.system_replies.as_ref() {
            for _ in 0..CHANNEL_DRAIN_LIMIT {
                match receiver.try_recv() {
                    Ok(completion) => completions.push(completion),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        stopped = true;
                        break;
                    }
                }
            }
        }
        let hit_limit = completions.len() == CHANNEL_DRAIN_LIMIT;
        for completion in completions {
            let request = RequestId::from_raw(completion.request_id);
            let is_info = self.system_info_request == Some(request);
            let is_architecture = self.architecture_request == Some(request);
            if !is_info && !is_architecture {
                // A superseded probe: the newest request owns the snapshot.
                continue;
            }
            if is_info {
                self.system_info_request = None;
            }
            if is_architecture {
                self.architecture_request = None;
            }
            match completion.result {
                Ok(SystemPayload::SystemInfo(info)) => {
                    if info.is_admin != self.snapshot.is_admin() {
                        self.snapshot.scan_overview = None;
                    }
                    self.snapshot.system_info = Some(info.clone());
                    self.snapshot.system_error = None;
                    self.queue
                        .push(AppEvent::System(SystemEvent::Info(Box::new(info))));
                }
                Ok(SystemPayload::Architecture(architecture)) => {
                    self.snapshot.architecture = Some(architecture.clone());
                    self.queue
                        .push(AppEvent::System(SystemEvent::Architecture(Box::new(
                            architecture,
                        ))));
                }
                Err(error) => {
                    let error = error.to_string();
                    self.snapshot.system_error = Some(error.clone());
                    self.queue
                        .push(AppEvent::System(SystemEvent::Failed { error }));
                }
            }
        }
        if hit_limit && !stopped {
            self.queue.wake();
        }
        if stopped && !self.terminating {
            self.workers.system_replies = None;
            self.workers.system = None;
            // The worker is gone, and system probes carry no reply deadline
            // (they share one completion channel), so a probe still held at
            // this point can never complete: clearing it here is what keeps
            // start_scan's "administrator access is still being detected"
            // gate from rejecting every future scan forever.
            let info_pending = self.system_info_request.take().is_some();
            let arch_pending = self.architecture_request.take().is_some();
            // WorkerStopped first, the specific failure last: both reach the
            // shell in this batch, and the status line keeps whichever text
            // arrived latest — the user should see why, not the generic
            // "stopped unexpectedly".
            self.queue.push(AppEvent::WorkerStopped {
                worker: WorkerKind::System,
                unexpected: true,
            });
            if info_pending || arch_pending {
                let error = "the system worker stopped before answering".to_string();
                self.snapshot.system_error = Some(error.clone());
                self.queue
                    .push(AppEvent::System(SystemEvent::Failed { error }));
            }
        }
    }

    fn poll_replies(&mut self) {
        let batch = self.replies.poll(Instant::now());
        for timeout in &batch.timeouts {
            self.queue.push(AppEvent::ReplyTimedOut {
                worker: timeout.worker,
                request: timeout.request,
            });
        }
        for message in batch.messages {
            self.apply_internal(message);
        }
        // The release runs last: an expired entry also arrives as an
        // Internal failure message whose request-id guard must still see
        // the held slot, or the domain's own failure report is silently
        // dropped. Handlers that already cleared the slot make this a
        // no-op; entries whose expiry carried no message rely on it.
        for timeout in &batch.timeouts {
            self.release_timed_out_request(timeout);
        }
    }

    /// A reply that outlives the facade deadline releases the request-side
    /// in-flight state it holds. The late answer is discarded by the
    /// request-id guard either way, so without this the domain stays
    /// "already running" forever and every later command of that kind is
    /// rejected or parked until restart.
    fn release_timed_out_request(&mut self, timeout: &ReplyTimeout) {
        let expired = |held: &Option<RequestId>| *held == Some(timeout.request);
        if expired(&self.provider_preference_request) || expired(&self.provider_status_request) {
            if expired(&self.provider_preference_request) {
                self.provider_preference_request = None;
            }
            if expired(&self.provider_status_request) {
                self.provider_status_request = None;
            }
            self.snapshot.provider_loading = self.provider_preference_request.is_some()
                || self.provider_status_request.is_some();
        }
        if expired(&self.subscription_accounts_request) {
            self.subscription_accounts_request = None;
        }
        if expired(&self.ollama_models_request) {
            self.ollama_models_request = None;
        }
        if expired(&self.update_request.map(|(request, _)| request)) {
            self.update_request = None;
            self.snapshot.update.failed = true;
            self.snapshot.update.in_flight = false;
        }
        // Single-slot request ids: a stale entry makes every later command of
        // the kind answer to a reply that is never coming. (The multi-entry
        // maps — settings/export/history — are keyed lookups and cannot wedge
        // a domain, so they need no release. The system probe slots are NOT
        // here: they share one completion channel with no reply deadline, so
        // no ReplyTimeout can ever carry their ids — they are released where
        // that channel disconnects, in drain_system_replies.)
        if expired(&self.process_page_request) {
            self.process_page_request = None;
        }
        if expired(&self.process_detail_request) {
            self.process_detail_request = None;
        }
        if let Some(request) = self
            .network_request_id
            .filter(|_| expired(&self.network_request_id))
        {
            self.finish_connections(
                request,
                Err("The connection table refresh timed out.".into()),
            );
        }
    }

    fn maybe_start_delayed_update_check(&mut self) {
        let Some(due) = self.update_startup_due else {
            return;
        };
        if Instant::now() < due {
            return;
        }
        self.update_startup_due = None;
        let _ = self.check_for_updates(UpdateCheckReason::Startup);
    }

    fn maybe_start_startup_scan(&mut self) {
        let readiness = StartupReadiness {
            allowed: self.startup_scan_allowed && !self.terminating,
            settings_loading: self.snapshot.settings_loading,
            system_info_pending: self.system_info_request.is_some(),
            architecture_pending: self.architecture_request.is_some(),
        };
        if self.startup_gate.take_when_ready(readiness) {
            let _ = self.start_scan(ScanKind::Quick, None);
        }
    }

    fn publish_pending_work(&self) {
        let outstanding = usize::from(self.issues.pending().is_some())
            + self.export_requests.len()
            + usize::from(self.system_info_request.is_some())
            + usize::from(self.architecture_request.is_some());
        let deadline = self
            .replies
            .next_deadline()
            .into_iter()
            .chain(self.update_startup_due)
            .chain(self.connection_watch.deadline)
            .min();
        self.watcher.signal().set_schedule(outstanding, deadline);
    }

    /// The settings service, for hosts that need one synchronous read.
    #[must_use]
    pub fn settings_service(&self) -> SettingsService {
        self.settings_service.clone()
    }

    /// The configuration this service was started with.
    #[must_use]
    pub const fn config(&self) -> &AppConfig {
        &self.config
    }
}

enum SettingsOutcome {
    Loaded(Box<AppSettings>),
    Saved,
    Updated(Box<AppSettings>),
    Credential,
}

/// A History read whose reply can be dropped once nobody will look at its
/// answer, so the worker skips it. Writes always run, and so does a listing:
/// a verification and the recovery after a failed Clear ride on it.
const fn retirable_read(kind: HistoryRequest) -> bool {
    matches!(
        kind,
        HistoryRequest::Load
            | HistoryRequest::Compare
            | HistoryRequest::CompareToLatest
            | HistoryRequest::TaskDiff
            | HistoryRequest::Trends
    )
}

fn flatten<T>(result: Result<Result<T, String>, ReplyFailure>) -> Result<T, String> {
    match result {
        Ok(inner) => inner,
        Err(failure) => Err(failure_text(failure)),
    }
}

#[cfg(test)]
mod performance_tests {
    use super::*;

    #[test]
    fn an_issue_refresh_without_reviews_does_not_build_an_action_snapshot() {
        let (mut app, _) = AppService::start(AppConfig::default(), AppPorts::mock()).unwrap();
        app.advance_evidence_generation();
        app.reconcile_staged_reviews();
        assert!(app.action_snapshot_cache.is_none());
        // The first real consumer still receives an authoritative fingerprint.
        let _ = app.action_snapshot();
        assert!(app.action_snapshot_cache.is_some());
    }

    #[test]
    fn optional_ai_workers_start_only_on_demand_and_are_retained() {
        let (mut service, _) = AppService::start(AppConfig::default(), AppPorts::mock()).unwrap();
        assert!(service.workers.report.is_none());
        assert!(service.workers.analysis.is_none());
        assert!(service.workers.fix_plan.is_none());
        assert!(service.workers.model_catalog.is_none());
        assert!(service.workers.subscription_auth.is_none());
        assert!(service.workers.subscription_install.is_none());
        assert!(
            service.workers.actions.is_some(),
            "remediation recovery remains eager"
        );
        for domain in [
            "report",
            "analysis",
            "fix plan",
            "model discovery",
            "subscription CLI",
        ] {
            service.workers.ensure_optional(
                domain,
                &service.ports,
                &service.settings_service,
                &service.queue,
            );
        }
        assert!(service.workers.report.is_some());
        assert!(service.workers.analysis.is_some());
        assert!(service.workers.fix_plan.is_some());
        assert!(service.workers.model_catalog.is_some());
        assert!(service.workers.subscription_auth.is_some());
        assert!(service.workers.subscription_install.is_some());
        let report = std::ptr::from_ref(service.workers.report.as_ref().unwrap());
        service.workers.ensure_optional(
            "report",
            &service.ports,
            &service.settings_service,
            &service.queue,
        );
        assert_eq!(
            report,
            std::ptr::from_ref(service.workers.report.as_ref().unwrap())
        );
        let _ = service.shutdown(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod reply_timeout_tests {
    use super::*;

    #[test]
    fn a_passive_timeout_does_not_release_a_pending_selection() {
        let (mut service, _) = AppService::start(AppConfig::default(), AppPorts::mock()).unwrap();
        let preference = service.requests.issue().unwrap();
        let refresh = service.requests.issue().unwrap();
        service.provider_preference_request = Some(preference);
        service.provider_status_request = Some(refresh);
        service.snapshot.provider_loading = true;
        for request in [refresh, preference] {
            service.release_timed_out_request(&ReplyTimeout {
                worker: WorkerKind::Provider,
                request,
            });
            assert_eq!(service.snapshot.provider_loading, request == refresh);
            assert!(service.provider_status_request.is_none());
        }
        assert!(service.provider_preference_request.is_none());
        let _ = service.shutdown(Duration::from_secs(2));
    }

    #[test]
    fn a_timed_out_reply_releases_the_in_flight_state_it_holds() {
        let (mut service, _) = AppService::start(AppConfig::default(), AppPorts::mock()).unwrap();

        let provider = service.requests.issue().unwrap();
        service.provider_status_request = Some(provider);
        service.snapshot.provider_loading = true;
        let accounts = service.requests.issue().unwrap();
        service.subscription_accounts_request = Some(accounts);
        let update = service.requests.issue().unwrap();
        service.update_request = Some((update, UpdateCheckReason::Startup));
        service.snapshot.update.in_flight = true;
        let mut single_slot_ids = Vec::new();
        for held in [
            &mut service.process_page_request,
            &mut service.process_detail_request,
            &mut service.network_request_id,
        ] {
            let id = service.requests.issue().unwrap();
            *held = Some(id);
            single_slot_ids.push(id);
        }

        // A foreign request id releases nothing.
        let stranger = service.requests.issue().unwrap();
        service.release_timed_out_request(&ReplyTimeout {
            worker: WorkerKind::Provider,
            request: stranger,
        });
        assert!(service.provider_status_request.is_some());
        assert!(service.snapshot.provider_loading);
        assert!(service.subscription_accounts_request.is_some());
        assert!(service.snapshot.update.in_flight);

        service.release_timed_out_request(&ReplyTimeout {
            worker: WorkerKind::Provider,
            request: provider,
        });
        assert!(service.provider_status_request.is_none());
        assert!(!service.snapshot.provider_loading);
        assert!(service.subscription_accounts_request.is_some());

        service.release_timed_out_request(&ReplyTimeout {
            worker: WorkerKind::Provider,
            request: accounts,
        });
        assert!(service.subscription_accounts_request.is_none());

        service.release_timed_out_request(&ReplyTimeout {
            worker: WorkerKind::Update,
            request: update,
        });
        assert!(service.update_request.is_none());
        assert!(service.snapshot.update.failed);
        assert!(!service.snapshot.update.in_flight);

        // Every deadline-tracked single-slot request id releases on its own
        // timeout. (The system probe slots are not deadline-tracked at all;
        // they release when the shared completion channel disconnects.)
        for id in &single_slot_ids {
            service.release_timed_out_request(&ReplyTimeout {
                worker: WorkerKind::Diagnostics,
                request: *id,
            });
        }
        assert!(service.process_page_request.is_none());
        assert!(service.process_detail_request.is_none());
        assert!(service.network_request_id.is_none());

        let _ = service.shutdown(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod pending_death_tests {
    use super::*;

    fn started_service() -> AppService {
        let (service, _) = AppService::start(AppConfig::default(), AppPorts::mock()).unwrap();
        service
    }

    #[test]
    fn an_unconfirmed_action_cannot_be_reported_as_a_clean_exit() {
        use crate::ports::{AuditKind, mock::MockPorts};
        let mocks = MockPorts::new();
        let (mut app, _) = AppService::start(AppConfig::default(), mocks.to_ports()).unwrap();
        assert!(
            app.dispatch(AppCommand::PrepareRemediation {
                remediation_id: "flush_dns".into(),
                issue_id: None,
            })
            .is_accepted()
        );
        app.drain();
        let proposal_id = app
            .snapshot()
            .actions
            .review
            .as_ref()
            .unwrap()
            .proposal_id
            .clone();
        assert!(
            app.dispatch(AppCommand::ApproveAction {
                proposal_id,
                confirm_repair: false
            })
            .is_accepted()
        );
        // Simulate a disconnected execution worker with no terminal reply.
        app.workers.action_events = None;
        app.workers.action_runs = None;
        let shutdown = app.shutdown(Duration::from_secs(2));
        assert!(!shutdown.audit_drained && !shutdown.is_clean());
        assert!(
            mocks
                .audit
                .entries()
                .iter()
                .any(|entry| entry.kind == AuditKind::RunUnconfirmed)
        );
    }

    #[test]
    fn cancelling_an_analysis_that_already_finished_still_ends_it_for_the_host() {
        let mut service = started_service();
        let request = service.requests.issue().unwrap();
        service.analysis_pending = Some(super::ai::PendingAnalysis {
            request,
            task_id: "logical_disk".into(),
        });
        service
            .snapshot
            .ai
            .analyses
            .entry("logical_disk".into())
            .or_default()
            .busy = true;
        // No worker can cancel it: its result is already queued (or gone).
        service.workers.analysis = None;
        assert!(service.cancel_analysis().is_accepted());
        assert!(!service.snapshot.ai.analyses["logical_disk"].busy);
        let events = service.drain();
        assert!(
            events.iter().any(|event| matches!(
                event,
                AppEvent::Analysis(crate::event::AnalysisEvent::Cancelled { task_id })
                    if task_id == "logical_disk"
            )),
            "the host needs a terminal event to stop its spinner: {events:?}"
        );
    }

    /// The known-good scan is read again after a save only when that save
    /// can have pushed it out of the scans History keeps.
    #[test]
    fn a_save_reads_the_reference_again_only_when_it_may_have_expired() {
        use wfdiag_native_issues::guidance::{Case, Insights};
        let directory =
            std::env::temp_dir().join(format!("wfdiag_app_reference_{}", std::process::id()));
        let config = AppConfig::default().with_history_dir(&directory);
        let (mut service, _) = AppService::start(config, AppPorts::mock()).unwrap();
        let reference = Case::new(
            "scan_reference".into(),
            service.ports.environment.now(),
            None,
            &[],
            Insights::default(),
        );
        service.snapshot.guidance.known_good = Some(Arc::new(reference));
        service.snapshot.settings.history_limit = 3;
        let now = service.ports.environment.now();
        let row = |id: &str| wfdiag_native_history::ScanSummary {
            id: id.into(),
            timestamp: now,
            computer_name: String::new(),
            task_count: 1,
            success_count: 1,
            failure_count: 0,
            duration_ms: 1,
            label: None,
            tags: Vec::new(),
        };
        let reads_again = |service: &mut AppService, rows: &[&str]| {
            service.snapshot.history.summaries = rows.iter().map(|id| row(id)).collect();
            service.cases.unlisted_saves = 0;
            service.cases.reference = None;
            service.snapshot.guidance.reference_pending = false;
            service.begin_case("scan_saved", true);
            service.scan_saved_for_case("scan_saved");
            service.cases.reference.is_some()
        };
        assert!(
            !reads_again(&mut service, &["scan_reference", "b", "c"]),
            "first of three"
        );
        assert!(
            !reads_again(&mut service, &["a", "scan_reference", "c"]),
            "second of three"
        );
        assert!(
            reads_again(&mut service, &["a", "b", "scan_reference"]),
            "the last kept"
        );
        assert!(reads_again(&mut service, &["a", "b"]), "not in the listing");
        service.snapshot.guidance.known_good = None;
        assert!(!reads_again(&mut service, &["a"]), "no reference");
        let _ = service.shutdown(Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn a_clear_answered_after_commit_keeps_the_scan_saved_behind_it() {
        let mut service = started_service();
        // The scan committed while Clear History was still running, so its
        // save is queued behind the clear on the one History worker.
        service.begin_case("scan_new", true);
        let request = service.requests.issue().unwrap();
        service
            .history_latest
            .insert(HistoryRequest::Clear, request);
        service.apply_history_reply(
            request,
            HistoryRequest::Clear,
            None,
            HistoryPayload::Unit(Ok(())),
        );
        assert!(!service.snapshot.guidance.retained);
        // The save then succeeds: that record exists and is this session's.
        service.scan_saved_for_case("scan_new");
        assert!(
            service.snapshot.guidance.retained,
            "a record written after the clear belongs to the open session"
        );
        // A save that was answered before the clear was deleted by it.
        service.begin_case("scan_old", true);
        service.scan_saved_for_case("scan_old");
        let request = service.requests.issue().unwrap();
        service
            .history_latest
            .insert(HistoryRequest::Clear, request);
        service.apply_history_reply(
            request,
            HistoryRequest::Clear,
            None,
            HistoryPayload::Unit(Ok(())),
        );
        assert!(!service.snapshot.guidance.retained);
    }

    fn settle(s: &mut AppService, ready: fn(&AppService) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            s.drain();
            if ready(s) {
                break;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn failed_clear_keeps_the_surviving_note_through_a_recheck() {
        use wfdiag_native_issues::guidance::{Attempt, Outcome, RecordingNote};
        let path =
            std::env::temp_dir().join(format!("wfdiag_clear_recheck_{}", std::process::id()));
        let config = AppConfig::default().with_history_dir(&path);
        let (mut service, _) = AppService::start(config, AppPorts::mock()).unwrap();
        service.dispatch(AppCommand::Start {
            startup_scan: false,
        });
        settle(&mut service, |s| {
            !s.snapshot.settings_loading && s.snapshot.system_info.is_some()
        });
        assert!(
            service
                .dispatch(AppCommand::StartScan {
                    kind: ScanKind::Quick
                })
                .is_accepted()
        );
        settle(&mut service, |s| {
            s.findings_current() && !s.snapshot.guidance.saving
        });
        let id = service.snapshot.scan.session_id.clone().unwrap();
        let at = service.ports.environment.now();
        let current = Arc::make_mut(service.snapshot.guidance.current.as_mut().unwrap());
        current.log(Attempt {
            at,
            boot: None,
            boot_started: None,
            action_id: "open_disk_cleanup".into(),
            issue_id: None,
            outcome: Outcome::ToolOpened,
        });
        current.recording = Some(RecordingNote {
            at,
            summary: "a saved recording".into(),
            marks: vec![at],
            nearby: Vec::new(),
            windows: Vec::new(),
            app_leads: Vec::new(),
            pressure: None,
        });
        assert!(
            service
                .dispatch(AppCommand::UpdateCase {
                    session_id: id.clone(),
                    note: "keep this note".into(),
                    resolved: true,
                })
                .is_accepted()
        );
        settle(&mut service, |s| !s.snapshot.guidance.saving);

        // Inject the worker outcome for an open file Windows could not unlink.
        // Everything after this, including listing and persistence, is real.
        let request = service.requests.issue().unwrap();
        service
            .history_latest
            .insert(HistoryRequest::Clear, request);
        service.apply_history_reply(
            request,
            HistoryRequest::Clear,
            None,
            HistoryPayload::Unit(Err("file in use".into())),
        );
        assert!(
            !service
                .dispatch(AppCommand::UpdateCase {
                    session_id: id.clone(),
                    note: "too early".into(),
                    resolved: false,
                })
                .is_accepted()
        );
        settle(&mut service, |s| {
            !s.snapshot.history.loading && s.snapshot.guidance.retained
        });
        let current = service.snapshot.guidance.current.as_ref().unwrap();
        assert_eq!(current.note, "keep this note");
        assert!(current.symptom_resolved);
        assert!(service.dispatch(AppCommand::RecheckCase).is_accepted());
        settle(&mut service, |s| {
            s.findings_current() && !s.snapshot.guidance.saving
        });
        let _ = service.shutdown(Duration::from_secs(2));
        let disk =
            wfdiag_native_history::ScanStorage::new_in(path.clone(), || (true, 30), Vec::new)
                .unwrap()
                .load_scan(&id)
                .unwrap()
                .case
                .unwrap();
        std::fs::remove_dir_all(path).unwrap();
        assert_eq!(disk.note, "keep this note");
        assert_eq!(disk.recording.unwrap().summary, "a saved recording");
        assert_eq!(disk.attempts[0].outcome, Outcome::ToolOpened);
    }

    /// A case is written to History only when it changed since its last
    /// write, and again after a write that failed.
    #[test]
    fn an_unchanged_case_is_not_written_again() {
        use wfdiag_native_issues::guidance::{Case, Insights};
        let directory =
            std::env::temp_dir().join(format!("wfdiag_app_case_writes_{}", std::process::id()));
        let config = AppConfig::default().with_history_dir(&directory);
        let (mut service, _) = AppService::start(config, AppPorts::mock()).unwrap();
        let case = Case::new(
            "scan_case".into(),
            service.ports.environment.now(),
            None,
            &[],
            Insights::default(),
        );
        service.snapshot.settings.retain_history = true;
        service.snapshot.guidance.retained = true;
        service.snapshot.guidance.current = Some(Arc::new(case));

        service.persist_case();
        let first = service.cases.write.expect("the first persist writes");
        service.persist_case();
        assert_eq!(
            service.cases.write,
            Some(first),
            "nothing changed: no write"
        );

        service.case_saved(first, Err("disk full".into()));
        service.persist_case();
        let retried = service
            .cases
            .write
            .expect("a failed write is written again");
        assert_ne!(retried, first);
        service.case_saved(retried, Ok(()));

        Arc::make_mut(service.snapshot.guidance.current.as_mut().unwrap()).note = "edited".into();
        service.persist_case();
        assert!(service.cases.write.is_some(), "an edit is written");
        let _ = service.shutdown(Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(directory);
    }

    /// The host ends a History wait on that request's own failure, not on
    /// the generic timeout notice: requests queued behind it are still live.
    /// So each kind of request the History screen waits for must fail under
    /// its own name once its answer is an error.
    #[test]
    fn a_history_request_that_times_out_fails_under_its_own_kind() {
        fn timed_out<T>() -> Result<T, String> {
            Err("the worker did not reply in time".to_string())
        }
        for (kind, payload) in [
            (
                HistoryRequest::Compare,
                HistoryPayload::Comparison(timed_out()),
            ),
            (
                HistoryRequest::TaskDiff,
                HistoryPayload::TaskDiff(timed_out()),
            ),
            (HistoryRequest::Trends, HistoryPayload::Trends(timed_out())),
            (HistoryRequest::Label, HistoryPayload::Unit(timed_out())),
            (HistoryRequest::Tags, HistoryPayload::Unit(timed_out())),
            (HistoryRequest::Delete, HistoryPayload::Unit(timed_out())),
            (HistoryRequest::Clear, HistoryPayload::Unit(timed_out())),
        ] {
            let mut service = started_service();
            let request = service.requests.issue().unwrap();
            service.history_latest.insert(kind, request);
            let _ = service.queue.take();
            service.apply_history_reply(request, kind, Some("scan_x".into()), payload);
            let events = service.queue.take();
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    AppEvent::History(HistoryEvent::Failed { request, .. }) if *request == kind
                )),
                "{kind:?}: {events:?}"
            );
            let _ = service.shutdown(Duration::from_secs(2));
        }
    }

    /// The reason a Clear failed is shown beside the first listing of what
    /// survived. A listing that fails in between has its own error, and a
    /// later failure of another kind is not the reason those scans remain.
    #[test]
    fn the_reason_a_clear_failed_is_kept_for_the_listing_that_shows_what_survived() {
        fn answer(service: &mut AppService, kind: HistoryRequest, payload: HistoryPayload) {
            let request = service.requests.issue().unwrap();
            service.history_latest.insert(kind, request);
            service.apply_history_reply(request, kind, None, payload);
        }
        let listed = || {
            HistoryPayload::Summaries(Ok(Some(wfdiag_native_history::HistoryInventory {
                ..Default::default()
            })))
        };
        let directory =
            std::env::temp_dir().join(format!("wfdiag_app_clear_reason_{}", std::process::id()));
        let config = AppConfig::default().with_history_dir(&directory);
        let (mut service, _) = AppService::start(config, AppPorts::mock()).unwrap();

        answer(
            &mut service,
            HistoryRequest::Clear,
            HistoryPayload::Unit(Err("one scan could not be deleted".into())),
        );
        // The listing that was to show what survived fails for its own reason.
        answer(
            &mut service,
            HistoryRequest::List,
            HistoryPayload::Summaries(Err("the worker did not reply in time".into())),
        );
        let history = &service.snapshot.history;
        assert_eq!(
            history.error.as_deref(),
            Some("the worker did not reply in time")
        );
        assert!(history.clear_failure.is_none(), "nothing is listed yet");

        // The next listing that works is the one that shows what survived.
        answer(&mut service, HistoryRequest::List, listed());
        let history = &service.snapshot.history;
        assert_eq!(
            history.clear_failure.as_deref(),
            Some("one scan could not be deleted")
        );
        assert_eq!(history.error, history.clear_failure);

        answer(
            &mut service,
            HistoryRequest::Compare,
            HistoryPayload::Comparison(Err("a scan could not be read".into())),
        );
        assert_eq!(
            service.snapshot.history.clear_failure.as_deref(),
            Some("one scan could not be deleted"),
            "another failure is not why these scans remain"
        );

        answer(&mut service, HistoryRequest::List, listed());
        assert!(service.snapshot.history.clear_failure.is_none());
        let _ = service.shutdown(Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn a_clear_answered_as_stopped_during_teardown_starts_no_recovery() {
        let directory =
            std::env::temp_dir().join(format!("wfdiag_app_teardown_clear_{}", std::process::id()));
        let config = AppConfig::default().with_history_dir(&directory);
        let (mut service, _) = AppService::start(config, AppPorts::mock()).unwrap();
        let answer = |service: &mut AppService| {
            let request = service.requests.issue().unwrap();
            service
                .history_latest
                .insert(HistoryRequest::Clear, request);
            service.apply_history_reply(
                request,
                HistoryRequest::Clear,
                None,
                HistoryPayload::Unit(Err("stopped".into())),
            );
        };
        // While running, a failed Clear re-reads what survived.
        answer(&mut service);
        assert_eq!(service.history_recovering.as_deref(), Some("stopped"));
        assert!(service.history_latest.contains_key(&HistoryRequest::List));
        assert_eq!(service.snapshot.history.error.as_deref(), Some("stopped"));
        // During teardown the same answer is only bookkeeping.
        service.history_latest.clear();
        service.history_recovering = None;
        service.terminating = true;
        answer(&mut service);
        assert!(service.history_recovering.is_none());
        assert!(
            service.history_latest.is_empty(),
            "no new History read may be queued ahead of the exit: {:?}",
            service.history_latest
        );
        let _ = service.shutdown(Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn report_text_reaches_the_host_before_the_event_that_ends_the_stream() {
        use wfdiag_native_ai_report::ReportWorkerEvent;
        for (ending, refused) in [("failed", false), ("cancelled", false), ("failed", true)] {
            let mut service = started_service();
            let request = service.requests.issue().unwrap();
            service.report_pending = Some(request);
            service.snapshot.ai.report.generating = true;
            let _ = service.queue.take();
            let id = request.get();
            // One drain batch: the text so far, then the end of the stream.
            let mut delta = String::new();
            service.apply_report_event(
                ReportWorkerEvent::Delta {
                    request_id: id,
                    text: "Partial answer".into(),
                },
                &mut delta,
            );
            let last = if ending == "failed" {
                ReportWorkerEvent::Failed {
                    request_id: id,
                    message: "The provider stopped.".into(),
                    finish_reason: if refused { "refusal" } else { "error" }.into(),
                }
            } else {
                ReportWorkerEvent::Cancelled {
                    request_id: id,
                    finish_reason: "cancelled".into(),
                }
            };
            service.apply_report_event(last, &mut delta);
            assert!(delta.is_empty(), "nothing is left to publish after the end");
            let events: Vec<_> = service
                .queue
                .take()
                .into_iter()
                .filter_map(|event| match event {
                    AppEvent::Report(crate::ReportEvent::Delta { text }) => Some(text),
                    AppEvent::Report(crate::ReportEvent::Failed { .. }) => Some("<failed>".into()),
                    AppEvent::Report(crate::ReportEvent::Cancelled) => Some("<cancelled>".into()),
                    _ => None,
                })
                .collect();
            if refused {
                // A refusal withdraws the text instead of publishing it.
                assert_eq!(events, ["<failed>"]);
                assert_eq!(service.snapshot.ai.report.text, None);
            } else {
                assert_eq!(events, ["Partial answer", &format!("<{ending}>")]);
                assert_eq!(
                    service.snapshot.ai.report.text.as_deref(),
                    Some("Partial answer")
                );
            }
            let _ = service.shutdown(Duration::from_secs(2));
        }
    }

    #[test]
    fn losing_the_issue_worker_ends_automation_waiting_on_a_plain_refresh() {
        let mut service = started_service();
        // An assistant maintenance action that fixes no issue waits for a
        // plain projection refresh, with no verification pending.
        service.automation.start(
            crate::event::SafeFixOrigin::Assistant,
            crate::domain::automation::AutomationMode::Replan,
        );
        service.automation.await_projection = true;
        assert!(service.verification.is_none());
        service.abandon_scan_dependents(false);
        assert!(
            !service.automation.active(),
            "a refresh that can never land must not leave safe fixes busy"
        );
    }

    #[test]
    fn natural_completion_racing_stop_must_not_schedule_automatic_repairs() {
        use wfdiag_native_issues::TaskResult;
        for stop in [false, true] {
            let mut service = started_service();
            service.snapshot.settings.auto_fix_safe_issues = true;
            let kind = ScanKind::Quick;
            let id = "race";
            let policy = ScanPolicy {
                private: false,
                after_scan_fixes: true,
                auto_save: false,
                max_concurrent_tasks: 1,
                history_tag: "test".into(),
            };
            assert!(
                service
                    .scan
                    .begin(kind, vec!["defender_health".into()], policy)
            );
            assert!(service.scan.session_started(id.into(), kind, 1));
            if stop {
                assert!(service.dispatch(AppCommand::CancelScan).is_accepted());
            }
            // The native runner already finished but the host has not yet
            // applied its queued message. Reproduce that exact ordering.
            let evidence = HashMap::from([(
                "defender_health".to_owned(),
                Arc::new(TaskResult {
                    success: true,
                    output: r#"{"defender":{"AMRunningMode":"Normal","AntivirusSignatureAge":91}}"#
                        .into(),
                    error: None,
                    duration_ms: 1,
                }),
            )]);
            service.apply_scan_finished(id, false, Ok(Arc::new(evidence)));
            let deadline = Instant::now() + Duration::from_secs(5);
            while service.issues.pending().is_some() {
                service.drain_issue_replies();
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            assert_eq!(
                service.scan.snapshot().session_id.as_deref(),
                (!stop).then_some(id)
            );
            assert_eq!(
                service
                    .snapshot
                    .issues
                    .iter()
                    .any(|r| r.detected && r.id == "defender_definitions_stale"),
                !stop,
                "stopped evidence must not become a current finding",
            );
            assert_eq!(service.after_scan_pending.is_some(), !stop);
            let _ = service.shutdown(Duration::from_secs(2));
        }
    }

    /// A usable provider status from an earlier read.
    fn ready_status() -> wfdiag_native_ai_provider::AIProviderStatus {
        use wfdiag_native_ai_provider::{AIProvider, AIProviderStatus};
        AIProviderStatus {
            preferred_provider: AIProvider::None,
            openai_available: false,
            openai_api_key_set: false,
            phi_silica_available: false,
            phi_silica_ready: false,
            phi_silica_message: None,
            aion_available: false,
            aion_ready: false,
            aion_message: None,
            foundry_local_available: false,
            foundry_local_endpoint: None,
            active_provider: AIProvider::Ollama,
            providers: Vec::new(),
        }
    }

    #[test]
    fn a_message_parked_on_a_failed_status_check_fails_instead_of_using_the_old_status() {
        let mut service = started_service();
        service.snapshot.provider_status = Some(ready_status());
        // A refresh is in flight, so a general question parks on it.
        let refresh = service.requests.issue().unwrap();
        service.provider_status_request = Some(refresh);
        service.snapshot.provider_loading = true;
        assert!(
            service
                .dispatch(AppCommand::ChatSend {
                    prompt: "What is a driver?".into(),
                })
                .is_accepted()
        );
        assert!(service.snapshot.ai.pending_intent.is_some());
        let _ = service.queue.take();
        service.apply_internal(Internal::ProviderStatus {
            request: refresh,
            status: Err("test timeout".into()),
        });
        assert!(service.snapshot.ai.pending_intent.is_none());
        assert!(service.chat_pending.is_none(), "no turn on a stale status");
        let events = service.queue.take();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AppEvent::Chat(crate::ChatEvent::Failed { .. }))),
            "{events:?}"
        );
        let _ = service.shutdown(Duration::from_secs(2));
    }

    #[test]
    fn a_failed_status_refresh_keeps_a_request_that_only_waits_for_its_scan() {
        // The scan streams its rows as they arrive, so the request must keep
        // waiting both before the first row and after it.
        for streamed_rows in [0, 1] {
            let mut service = started_service();
            service.snapshot.provider_status = Some(ready_status());
            // A scan is collecting: the report parks behind that scan.
            let policy = ScanPolicy {
                private: false,
                after_scan_fixes: false,
                auto_save: false,
                max_concurrent_tasks: 1,
                history_tag: "test".into(),
            };
            assert!(service.scan.begin(
                ScanKind::Quick,
                vec!["os_info".into(), "logical_disk".into()],
                policy
            ));
            assert!(
                service
                    .scan
                    .session_started("parked".into(), ScanKind::Quick, 2)
            );
            assert!(
                service
                    .dispatch(AppCommand::GenerateReport {
                        force_refresh: false,
                    })
                    .is_accepted()
            );
            assert!(service.snapshot.ai.pending_intent.is_some());
            if streamed_rows == 1 {
                let row = wfdiag_ui_core::DiagnosticTaskResult::new(
                    "parked",
                    "os_info",
                    Arc::new(wfdiag_native_issues::TaskResult {
                        success: true,
                        output: "{}".into(),
                        error: None,
                        duration_ms: 1,
                    }),
                );
                let catalog = service.snapshot.catalog.clone();
                assert!(service.scan.apply_result(row, &catalog));
                assert_eq!(service.scan.snapshot().results.len(), 1);
            }
            let _ = service.queue.take();
            // An unrelated status refresh (screen open, settings) then fails.
            let refresh = service.requests.issue().unwrap();
            service.provider_status_request = Some(refresh);
            service.snapshot.provider_loading = true;
            service.apply_internal(Internal::ProviderStatus {
                request: refresh,
                status: Err("test timeout".into()),
            });
            assert!(
                service.snapshot.ai.pending_intent.is_some(),
                "the provider was already known; only the scan is outstanding \
                 ({streamed_rows} rows streamed)"
            );
            let events = service.queue.take();
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, AppEvent::Report(crate::ReportEvent::Failed { .. }))),
                "{events:?}"
            );
            let _ = service.shutdown(Duration::from_secs(2));
        }
    }

    #[test]
    fn a_provider_timeout_ends_deferred_work_once_instead_of_starting_another_probe() {
        for report in [false, true] {
            let mut service = started_service();
            let old = service.requests.issue().unwrap();
            let current = service.requests.issue().unwrap();
            service.provider_status_request = Some(current);
            service.snapshot.provider_loading = true;
            let command = if report {
                AppCommand::GenerateReport {
                    force_refresh: false,
                }
            } else {
                AppCommand::ChatSend {
                    prompt: "What is a driver?".into(),
                }
            };
            assert!(service.dispatch(command).is_accepted());
            let timeout = |request| Internal::ProviderStatus {
                request,
                status: Err("test timeout".into()),
            };
            service.apply_internal(timeout(old));
            assert!(service.snapshot.ai.pending_intent.is_some());
            service.apply_internal(timeout(current));
            service.resume_pending_intent();
            assert!(service.snapshot.ai.pending_intent.is_none());
            assert!(!service.snapshot.provider_loading);
            assert!(service.provider_status_request.is_none());
            let events = service.queue.take();
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(
                        (report, e),
                        (false, AppEvent::Chat(crate::ChatEvent::Failed { .. }))
                            | (true, AppEvent::Report(crate::ReportEvent::Failed { .. }))
                    ))
                    .count(),
                1
            );
            service.resume_pending_intent();
            assert!(service.queue.take().is_empty());
            let _ = service.shutdown(Duration::from_secs(2));
        }
    }

    #[test]
    fn cache_clear_reports_failure_instead_of_cleared_and_ollama_ignores_superseded() {
        let mut service = started_service();
        let request = service.requests.issue().unwrap();
        service.apply_internal(Internal::ProviderCacheCleared {
            request,
            result: Err("worker stopped".to_string()),
        });
        let events = service.queue.take();
        assert!(events.iter().any(|event| matches!(
            event,
            AppEvent::Provider(ProviderEvent::Failed {
                source: crate::event::ProviderFailureSource::CacheClear,
                ..
            })
        )));
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AppEvent::Provider(ProviderEvent::CacheCleared)))
        );
        service.apply_internal(Internal::ProviderCacheCleared {
            request,
            result: Ok(()),
        });
        assert!(
            service
                .queue
                .take()
                .iter()
                .any(|event| matches!(event, AppEvent::Provider(ProviderEvent::CacheCleared)))
        );

        let old = service.requests.issue().unwrap();
        let newest = service.requests.issue().unwrap();
        service.ollama_models_request = Some(newest);
        service.apply_internal(Internal::ProviderOllamaModels {
            request: old,
            models: Ok(vec!["stale".to_string()]),
        });
        assert!(
            service.queue.take().is_empty(),
            "superseded list is dropped"
        );
        service.apply_internal(Internal::ProviderOllamaModels {
            request: newest,
            models: Ok(vec!["fresh".to_string()]),
        });
        assert!(service.queue.take().iter().any(|event| matches!(
            event,
            AppEvent::Provider(ProviderEvent::OllamaModels(models)) if models == &["fresh"]
        )));
        assert!(service.ollama_models_request.is_none());
        let _ = service.shutdown(Duration::from_secs(2));
    }

    #[test]
    fn chatgpt_cancel_clears_pending_and_late_completion_is_dropped() {
        let mut service = started_service();
        let request = service.requests.issue().unwrap();
        let token = tokio_util::sync::CancellationToken::new();
        service.chatgpt_pending = Some((request, token.clone()));
        let outcome = service.dispatch(AppCommand::ChatGptAccount(
            wfdiag_native_chatgpt::AccountCommand::Cancel,
        ));
        assert!(outcome.is_accepted());
        assert!(
            service.chatgpt_pending.is_none(),
            "cancel frees the slot at once"
        );
        assert!(token.is_cancelled());
        // A subsequent account command is not stuck behind the cancelled one.
        let next = service.requests.issue().unwrap();
        let next_token = tokio_util::sync::CancellationToken::new();
        service.chatgpt_pending = Some((next, next_token));
        service.apply_internal(Internal::ChatGptAccount {
            request,
            refresh_provider: true,
        });
        assert!(
            service
                .chatgpt_pending
                .as_ref()
                .is_some_and(|(held, _)| *held == next),
            "the late completion of the cancelled action is dropped"
        );
        let _ = service.shutdown(Duration::from_secs(2));
    }

    #[test]
    fn settings_and_export_disconnects_clear_outstanding_requests() {
        let mut service = started_service();
        let (sender, receiver) = mpsc::channel();
        service.workers.settings_events = Some(receiver);
        drop(sender);
        service.snapshot.settings_loading = true;
        let load_id = service.requests.issue().unwrap();
        service
            .settings_requests
            .insert(load_id.get(), SettingsRequestKind::Load);
        service.drain_settings_events();
        assert!(!service.snapshot.settings_loading);
        assert_eq!(service.settings_requests.len(), 0);
        assert!(service.queue.take().iter().any(|event| matches!(
            event,
            AppEvent::Settings(SettingsFact::Failed {
                kind: crate::event::SettingsFailureKind::Load,
                ..
            })
        )));

        let (sender, receiver) = mpsc::channel();
        service.workers.export_replies = Some(receiver);
        drop(sender);
        service.export_requests = vec![11, 12];
        service.drain_export_replies();
        assert_eq!(service.export_requests.len(), 0);
        let failed = service
            .queue
            .take()
            .iter()
            .filter(|event| matches!(event, AppEvent::Export(ExportEvent::Failed { .. })))
            .count();
        assert_eq!(failed, 2, "one failure per outstanding export");
        let _ = service.shutdown(Duration::from_secs(2));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn ai_worker_deaths_clear_pending_and_reset_busy_flags() {
        let mut service = started_service();
        // Analysis + prioritisation share one (now dead) channel.
        let (tx, rx) = mpsc::channel();
        service.workers.analysis_events = Some(rx);
        drop(tx);
        let analysis_request = service.requests.issue().unwrap();
        service.analysis_pending = Some(PendingAnalysis {
            request: analysis_request,
            task_id: "os_info".to_string(),
        });
        service
            .snapshot
            .ai
            .analyses
            .entry("os_info".to_string())
            .or_default()
            .busy = true;
        let prio_request = service.requests.issue().unwrap();
        service.prioritization_pending = Some((prio_request, Generation::from_raw(0)));
        service.snapshot.ai.prioritization.busy = true;
        // Fix plan.
        let (tx, rx) = mpsc::channel();
        service.workers.fix_plan_events = Some(rx);
        drop(tx);
        service.fix_plan_pending = Some(service.requests.issue().unwrap());
        service.snapshot.ai.fix_plan.busy = true;
        // Model catalog.
        let (tx, rx) = mpsc::channel();
        service.workers.model_catalog_events = Some(rx);
        drop(tx);
        service.catalog_pending = Some((service.requests.issue().unwrap(), "ollama".to_string()));
        service
            .snapshot
            .provider_setup
            .catalogs
            .entry("ollama".to_string())
            .or_default()
            .loading = true;
        // Subscription auth + install.
        let (tx, rx) = mpsc::channel();
        service.workers.subscription_auth_events = Some(rx);
        drop(tx);
        service.subscription_auth_pending = Some(PendingSubscriptionAuth {
            request: service.requests.issue().unwrap(),
            provider: wfdiag_native_ai_chat::SubscriptionAuthProvider::Codex,
        });
        service
            .snapshot
            .provider_setup
            .accounts
            .entry("codex_cli".to_string())
            .or_default()
            .operation = Some(wfdiag_native_ai_chat::SubscriptionAuthOperation::SignIn);
        let (tx, rx) = mpsc::channel();
        service.workers.subscription_install_events = Some(rx);
        drop(tx);
        service.subscription_install_pending = Some(PendingSubscriptionInstall {
            request: service.requests.issue().unwrap(),
            provider: wfdiag_native_ai_chat::SubscriptionAuthProvider::Codex,
            method: wfdiag_native_ai_chat::SubscriptionInstallMethod::Winget,
        });
        // Remediation action.
        let (tx, rx) = mpsc::channel();
        service.workers.action_events = Some(rx);
        drop(tx);
        service.action_pending = Some(service.requests.issue().unwrap());

        service.drain_ai_events();
        let events = service.queue.take();

        assert!(service.analysis_pending.is_none());
        assert!(!service.snapshot.ai.analyses["os_info"].busy);
        assert!(service.prioritization_pending.is_none());
        assert!(!service.snapshot.ai.prioritization.busy);
        assert!(service.fix_plan_pending.is_none());
        assert!(!service.snapshot.ai.fix_plan.busy);
        assert!(service.catalog_pending.is_none());
        assert!(
            !service.snapshot.provider_setup.catalogs["ollama"].loading,
            "catalog death clears loading"
        );
        assert!(service.subscription_auth_pending.is_none());
        assert!(service.subscription_install_pending.is_none());
        assert!(service.action_pending.is_none());
        assert!(events.iter().any(|event| matches!(
            event,
            AppEvent::Analysis(crate::AnalysisEvent::Failed { .. })
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            AppEvent::Prioritization(crate::PrioritizationEvent::Failed { .. })
        )));
        assert!(
            events.iter().any(|event| matches!(
                event,
                AppEvent::FixPlan(crate::FixPlanEvent::Failed { .. })
            ))
        );
        assert!(events.iter().any(|event| matches!(
            event,
            AppEvent::Provider(ProviderEvent::ModelCatalog(
                crate::ModelCatalogEvent::Failed { .. }
            ))
        )));
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AppEvent::Provider(ProviderEvent::Subscription(_))))
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AppEvent::Action(ActionEvent::Rejected { .. })))
        );
        let _ = service.shutdown(Duration::from_secs(2));
    }
}
