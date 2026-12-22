//! The read model a host renders from.
//!
//! [`AppSnapshot`] is owned by the service and mutated only inside
//! [`crate::AppService::drain`]. A host reads it after every drain; it never
//! reconstructs state from the event stream, and it never compares an id.
//!
//! `settings` is populated **synchronously** during
//! [`crate::AppService::start`], before the settings worker exists, so the very
//! first frame can use the persisted theme instead of flashing the default one.

use crate::command::WorkerKind;
use crate::domain::invalidation::Invalidation;
use crate::domain::scan::{ScanPhase, ScanSnapshot};
use crate::ports::monitor::ProcessDetail;
use crate::ports::monitor::{NetworkConnection, ProcessPage};
use crate::snapshot_ai::{ActionsSnapshot, AiSnapshot, ProviderSetupSnapshot};
use wfdiag_native_ai_provider::AIProviderStatus;
use wfdiag_native_diagnostics::DiagnosticTask;
use wfdiag_native_history::{ComparisonResult, ComparisonSummary, ScanSummary, TaskTrend};
use wfdiag_native_issues::{Issue, RemediationSummary};
use wfdiag_native_settings::AppSettings;
use wfdiag_native_system::{ArchitectureSnapshot, SystemInfo};
use wfdiag_native_update::{UpdateInfo, UpdateOutcome};
use wfdiag_ui_core::SystemStats;

/// Domains changed since the rendering host last acknowledged the snapshot.
/// This is invalidation metadata only, never a worker staleness identifier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SnapshotChanges(pub(crate) u16);

impl SnapshotChanges {
    /// No domain changed.
    pub const NONE: Self = Self(0);
    /// The settings read model changed.
    pub const SETTINGS: Self = Self(1 << 0);
    /// The host read model changed.
    pub const HOST: Self = Self(1 << 1);
    /// The scan read model changed.
    pub const SCAN: Self = Self(1 << 2);
    /// The issues read model changed.
    pub const ISSUES: Self = Self(1 << 3);
    /// The history read model changed.
    pub const HISTORY: Self = Self(1 << 4);
    /// The monitor read model changed.
    pub const MONITOR: Self = Self(1 << 5);
    /// The providers read model changed.
    pub const PROVIDERS: Self = Self(1 << 6);
    /// The AI chat read model changed (streaming tokens, consent, preparation).
    pub const AI_CHAT: Self = Self(1 << 7);
    /// The AI report read model changed.
    pub const AI_REPORT: Self = Self(1 << 10);
    /// The AI analysis / prioritization / fix-plan read model changed.
    pub const AI_ANALYSIS: Self = Self(1 << 11);
    /// Any AI read model changed (union of chat, report, and analysis).
    pub const AI: Self = Self(Self::AI_CHAT.0 | Self::AI_REPORT.0 | Self::AI_ANALYSIS.0);
    /// The actions read model changed.
    pub const ACTIONS: Self = Self(1 << 8);
    /// The updates read model changed.
    pub const UPDATES: Self = Self(1 << 9);
    /// Every domain needs synchronization, including the initial frame.
    pub const ALL: Self = Self((1 << 13) - 1);
    /// Process inventory, approvals and local results.
    pub const PROCESSES: Self = Self(1 << 12);
    /// Whether the supplied domain needs synchronization.
    #[must_use]
    pub const fn contains(self, domain: Self) -> bool {
        self.0 & domain.0 != 0
    }
}

/// A worker that could not start, or has stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerUnavailable {
    /// Which worker.
    pub worker: WorkerKind,
    /// The diagnostic to show the user.
    pub detail: String,
}

/// Scan-history read model.
#[derive(Clone, Debug, Default)]
pub struct HistorySnapshot {
    /// The single record awaiting explicit deletion confirmation.
    pub delete_review: Option<crate::domain::history::DeleteReview>,
    /// A deletion is in flight on the serialized history worker.
    pub deleting: Option<String>,
    /// Status of the optional full History index refresh.
    pub verification: crate::domain::history::VerificationState,
    /// Unreadable saved records. No path, label or raw error is exposed.
    pub unreadable: usize,
    /// Stored scans, newest first.
    pub summaries: Vec<ScanSummary>,
    /// A list or comparison request is in flight.
    pub loading: bool,
    /// The most recent history failure.
    pub error: Option<String>,
    /// Why the last Clear failed, while the listing beside it is the one
    /// that shows what survived. The next listing, or a Clear that
    /// succeeds, replaces it.
    pub clear_failure: Option<String>,
    /// The most recent full comparison.
    pub comparison: Option<ComparisonResult>,
    /// The most recent lightweight comparison.
    pub comparison_summary: Option<ComparisonSummary>,
    /// Per-task failure trends.
    pub trends: Vec<TaskTrend>,
}

/// Loading and freshness are independent from the system graphs.
#[derive(Clone, Debug, Default)]
pub struct ConnectionStatus {
    /// A socket capture is pending.
    pub loading: bool,
    /// Arrival time of the last successful table in Unix seconds.
    pub captured_at: Option<i64>,
    /// Which parts could not be read, or why a refresh failed.
    pub notice: Option<String>,
}

/// Live-monitoring read model.
#[derive(Clone, Debug, Default)]
pub struct MonitorSnapshot {
    /// A separate, in-memory connectivity recording. No implicit probe consent.
    pub dropout: crate::domain::dropout::DropoutView,
    /// Bounded, user-initiated performance recording and opt-in warnings.
    pub performance: crate::domain::performance::PerformanceView,
    /// Whether a collector is running.
    pub available: bool,
    /// Whether sampling is paused.
    pub paused: bool,
    /// Explicit user pause, independent of host visibility and page demand.
    pub user_paused: bool,
    /// The newest telemetry sample.
    pub latest: Option<SystemStats>,
    /// The most recent monitoring failure.
    pub error: Option<String>,
    /// The most recent process page.
    pub process_page: Option<ProcessPage>,
    /// The most recent network-connection list.
    pub connections: Option<std::sync::Arc<[NetworkConnection]>>,
    /// Read state of the connection table.
    pub connection_status: ConnectionStatus,
    /// The most recently answered process detail.
    pub process_detail: Option<ProcessDetail>,
}

/// Update-channel read model.
#[derive(Clone, Debug, Default)]
pub struct UpdateSnapshot {
    /// The outcome of the last completed check.
    pub last_outcome: Option<UpdateOutcome>,
    /// The newer release, when one was found.
    pub available: Option<UpdateInfo>,
    /// A check is in flight.
    pub in_flight: bool,
    /// The latest check ended without an outcome.
    pub failed: bool,
}

/// The complete application read model.
// Independent per-domain facts a host renders directly; there is no single
// state machine that would replace them.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, Default)]
pub struct AppSnapshot {
    /// Process lifetimes and operation state. Never persisted.
    pub processes: crate::domain::processes::Workspace,
    /// The persisted settings document, loaded synchronously at start.
    pub settings: AppSettings,
    /// A settings load or save is in flight.
    pub settings_loading: bool,
    /// The most recent settings failure.
    pub settings_error: Option<String>,
    /// The diagnostic task catalog.
    pub catalog: Vec<DiagnosticTask>,
    /// Host identity, once the system worker answers.
    pub system_info: Option<SystemInfo>,
    /// CPU architecture, once the system worker answers.
    pub architecture: Option<ArchitectureSnapshot>,
    /// The most recent system-identity failure.
    pub system_error: Option<String>,
    /// Versioned, inert checklist editor and its one-shot preview.
    pub checklist: crate::domain::checklist::Checklist,
    /// In-memory choice consumed when the next new session starts.
    pub next_scan_private: bool,
    /// The committed (or in-flight) scan.
    pub scan: ScanSnapshot,
    /// Where the scan machine is.
    pub scan_phase: ScanPhase,
    /// Present only for an idle, committed scan with a current assessment.
    pub scan_overview: Option<std::sync::Arc<wfdiag_native_issues::overview::ScanOverview>>,
    /// The current issue projection.
    pub issues: Vec<Issue>,
    /// The most recent issue-detection failure.
    pub issue_error: Option<String>,
    /// Read-only remediation metadata, in stable id order.
    pub remediations: Vec<RemediationSummary>,
    /// Which AI-derived content the last transaction invalidated. The derived
    /// domains are declared extension points, so nothing consumes this yet;
    /// it is published so the wiring step has one authoritative answer.
    pub derived_invalidated: Invalidation,
    /// Local troubleshooting, independent of the AI provider.
    pub guidance: crate::domain::cases::CaseSnapshot,
    /// Scan history.
    pub history: HistorySnapshot,
    /// Live monitoring.
    pub monitor: MonitorSnapshot,
    /// Every AI-derived projection.
    pub ai: AiSnapshot,
    /// Staged and executed remediations.
    pub actions: ActionsSnapshot,
    /// Model catalogs and subscription accounts.
    pub provider_setup: ProviderSetupSnapshot,
    /// The last AI provider status.
    pub provider_status: Option<AIProviderStatus>,
    /// A provider probe is in flight.
    pub provider_loading: bool,
    /// The update channel.
    pub update: UpdateSnapshot,
    /// Whether the host window is visible.
    pub window_visible: bool,
    /// Whether shutdown has begun.
    pub terminating: bool,
    /// Workers that could not start, or stopped.
    pub worker_errors: Vec<WorkerUnavailable>,
}

impl AppSnapshot {
    /// Whether the host is an administrator, once identity is known.
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.system_info.as_ref().is_some_and(|info| info.is_admin)
    }

    /// Whether a scan occupies the engine.
    #[must_use]
    pub const fn scan_busy(&self) -> bool {
        !matches!(self.scan_phase, ScanPhase::Idle)
    }

    /// The remediations flagged as always-available maintenance actions.
    #[must_use]
    pub fn maintenance_remediations(&self) -> Vec<RemediationSummary> {
        self.remediations
            .iter()
            .filter(|summary| summary.maintenance)
            .cloned()
            .collect()
    }

    /// Record a worker that is unavailable, replacing any earlier record.
    pub(crate) fn record_worker_error(&mut self, worker: WorkerKind, detail: impl Into<String>) {
        let detail = detail.into();
        if let Some(existing) = self
            .worker_errors
            .iter_mut()
            .find(|error| error.worker == worker)
        {
            existing.detail = detail;
        } else {
            self.worker_errors
                .push(WorkerUnavailable { worker, detail });
        }
    }

    /// The recorded failure for one worker, if any.
    #[must_use]
    pub fn worker_error(&self, worker: WorkerKind) -> Option<&str> {
        self.worker_errors
            .iter()
            .find(|error| error.worker == worker)
            .map(|error| error.detail.as_str())
    }
}
