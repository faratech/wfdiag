//! The AI, remediation, and provider-setup read models.
//!
//! These live beside [`crate::AppSnapshot`] and follow the same rule: they are
//! written only inside [`crate::AppService::drain`], and everything in them is
//! already current. A host renders them; it never reconstructs them from the
//! event stream.

use crate::domain::ai_intent::PendingAiIntent;
use crate::domain::catalog::CatalogState;
use crate::domain::subscriptions::SignInRequirement;
use crate::domain::subscriptions::{AccountState, InstallPrompt};
use std::collections::BTreeMap;
use wfdiag_native_ai_analysis::{GroundingTrace, ValidatedFixPlan};
use wfdiag_native_ai_chat::{ChatToolHistory, ProviderUse, SubscriptionInstallProgress};
use wfdiag_native_remediation::broker::ActionProposal;
use wfdiag_native_remediation::runtime::ActionRunSummary;

/// A cloud-fallback question the host must answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloudFallbackPrompt {
    /// The cloud provider that would run next, as a wire id.
    pub candidate: String,
    /// The local provider's failure.
    pub reason: String,
    /// Whether the answer is being persisted right now.
    pub saving: bool,
}

/// A Full Scan the model asked for. No scan has started.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FullScanRequest {
    /// The scan the request was attributed to.
    pub source_scan_id: String,
    /// Opaque to hosts. Two identical requests on the same scan are separate decisions.
    pub(crate) turn: Option<crate::ids::RequestId>,
    /// Current local scan scope and storage policy, separate from model text.
    pub scope: String,
    /// Why the model wants more evidence.
    pub reason: String,
}

/// A remediation the model staged. Nothing was executed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedProposalRequest {
    /// The catalog id.
    pub remediation_id: String,
    /// The detected issue it was staged against.
    pub issue_id: Option<String>,
}

/// Local source times for the scan available to one request. These labels
/// never enter the provider prompt, support package or scan history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanSource {
    /// Original committed session time, preserved across rechecks.
    pub scanned: wfdiag_native_issues::Timestamp,
    /// A recheck updates only some checks, never the time of all the others.
    pub rechecked: Option<wfdiag_native_issues::Timestamp>,
    /// Count of task results in the committed snapshot.
    pub results: usize,
}
impl ScanSource {
    /// Describe where to look for the local measurements.
    #[must_use]
    pub fn label(self) -> String {
        let mut label = format!("Scan · {} UTC", self.scanned.format("%Y-%m-%d %H:%M:%S"));
        if let Some(later) = self.rechecked {
            label.push_str(" · Recheck ");
            label.push_str(&later.format("%Y-%m-%d %H:%M:%S"));
            label.push_str(" UTC");
        }
        label
    }
}

/// The agentic-chat read model.
#[derive(Clone, Debug, Default)]
pub struct ChatSnapshot {
    /// The scan available when the turn was admitted, including after fallback.
    pub source: Option<ScanSource>,
    /// A turn is streaming.
    pub streaming: bool,
    /// The provider handling the current or last turn, as a wire id.
    pub provider: Option<String>,
    /// The assistant text accumulated for the current turn.
    pub text: String,
    /// The turn's tool activity.
    pub tools: ChatToolHistory,
    /// Remediations the model staged during the turn.
    pub proposals: Vec<StagedProposalRequest>,
    /// A Full Scan the model asked for.
    pub full_scan_request: Option<FullScanRequest>,
    /// A cloud-fallback question awaiting an answer.
    pub cloud_fallback: Option<CloudFallbackPrompt>,
    /// The engine's finish reason for the last turn.
    pub finish_reason: Option<String>,
    /// Trust and model attribution for the last turn.
    pub provider_use: Option<ProviderUse>,
    /// The last turn's failure.
    pub error: Option<String>,
}

/// The AI scan-report read model.
#[derive(Clone, Debug, Default)]
pub struct ReportSnapshot {
    /// Generation is in flight.
    pub generating: bool,
    /// The report body, streamed or served from the cache.
    pub text: Option<String>,
    /// The provider, as a wire id.
    pub provider: Option<String>,
    /// Trust and model attribution.
    pub provider_use: Option<ProviderUse>,
    /// The evidence the report describes.
    pub source_session_id: Option<String>,
    /// Whether the body came from the cache.
    pub cached: bool,
    /// The last failure.
    pub error: Option<String>,
}

/// One task's AI interpretation.
#[derive(Clone, Debug, Default)]
pub struct AnalysisSnapshot {
    /// The interpretation.
    pub interpretation: Option<String>,
    /// Trust and model attribution.
    pub provider_use: Option<ProviderUse>,
    /// The live-grounding trace, when the provider consulted sources.
    pub grounding: Option<GroundingTrace>,
    /// Whether it came from the cache.
    pub cached: bool,
    /// Analysis is in flight.
    pub busy: bool,
    /// The last failure.
    pub error: Option<String>,
}

/// The AI issue-prioritisation read model.
#[derive(Clone, Debug, Default)]
pub struct PrioritizationSnapshot {
    /// The model's ranking.
    pub text: Option<String>,
    /// Trust and model attribution.
    pub provider_use: Option<ProviderUse>,
    /// The live-grounding trace, when the provider consulted sources.
    pub grounding: Option<GroundingTrace>,
    /// Whether it came from the cache.
    pub cached: bool,
    /// Prioritisation is in flight.
    pub busy: bool,
    /// The last failure.
    pub error: Option<String>,
}

/// The AI fix-plan read model.
#[derive(Clone, Debug, Default)]
pub struct FixPlanSnapshot {
    /// The validated plan.
    pub plan: Option<ValidatedFixPlan>,
    /// Generation is in flight.
    pub busy: bool,
    /// The last failure.
    pub error: Option<String>,
}

/// Every AI-derived projection.
#[derive(Clone, Debug, Default)]
pub struct AiSnapshot {
    /// The request waiting for one explicit decision.
    pub review: Option<AiReview>,
    /// The conversation uses only reviewed summaries and typed follow-ups.
    pub summary_only: bool,
    /// Agentic chat.
    pub chat: ChatSnapshot,
    /// Local review and progress for the assistant's proposed steps.
    pub workflow: Option<crate::domain::workflow::Workflow>,
    /// The scan report.
    pub report: ReportSnapshot,
    /// Per-task interpretations, keyed by task id.
    pub analyses: BTreeMap<String, AnalysisSnapshot>,
    /// Issue prioritisation.
    pub prioritization: PrioritizationSnapshot,
    /// The fix plan.
    pub fix_plan: FixPlanSnapshot,
    /// AI work waiting on a prerequisite.
    pub pending_intent: Option<PendingAiIntent>,
    /// Why the waiting work cannot start.
    pub preparation_error: Option<String>,
}

/// Identifies a single disclosure. A delayed dialog callback cannot
/// authorize the next request, even to the very same server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReviewTicket(pub(crate) u64);

/// User-visible scope of one AI request. Never contains credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiReview {
    /// Identity of the request displayed on screen.
    pub ticket: ReviewTicket,
    /// The server's origin, excluding URL credentials, path and query.
    pub origin: Option<String>,
    /// Initial state of the opt-in checkbox.
    pub remember_next: bool,
    /// Time of the committed scan, when this review has scan context.
    pub source: Option<ScanSource>,
    /// Plain-language processing location. Never includes a raw endpoint.
    pub destination: &'static str,
    /// Provider selected for this request.
    pub provider: wfdiag_native_ai_provider::AIProvider,
    /// Current model name, when reported.
    pub model: Option<String>,
    /// Name of the requested operation.
    pub purpose: &'static str,
    /// Data and permissions used by the operation.
    pub disclosure: String,
    /// The question or summary the user can inspect.
    pub prompt: Option<String>,
    /// Whether accepting starts a fresh conversation with no tools.
    pub case_help: bool,
}

/// What no assistant message ever carries, whatever the provider or the
/// operation: API keys stay in the credential store (a provider's own key
/// only authenticates its request), and the private fields of the process
/// inspector stay on this PC. Keep this to guarantees the engine enforces:
/// a check's output, such as service and startup command lines or the
/// hosts file, can be part of an analysis, so it is not listed.
pub const NEVER_SENT: &str = "Never included in the message: API keys, or the private details the process inspector shows you.";

/// The remediation read model.
#[derive(Clone, Debug, Default)]
pub struct ActionsSnapshot {
    /// A staged preview awaiting first review.
    pub review: Option<ActionProposal>,
    /// A preview awaiting the Repair-specific second confirmation.
    pub repair_confirmation: Option<ActionProposal>,
    /// The run currently executing.
    pub active_run: Option<ActionRunSummary>,
    /// Completed runs, newest first.
    pub history: Vec<ActionRunSummary>,
    /// The last remediation failure.
    pub error: Option<String>,
}

/// Every local setup transition is explicit and cancellable before saving.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LocalSetup {
    /// No setup in progress.
    #[default]
    Idle,
    /// Inspecting local capacity and existing installation.
    Checking,
    /// Awaiting explicit user confirmation.
    Review(wfdiag_native_ai_chat::ollama_setup::Plan),
    /// Installing, downloading or verifying.
    Running(wfdiag_native_ai_chat::ollama_setup::Stage),
    /// Download cancelled, waiting for the worker to release its handles.
    Cancelling,
    /// Saving the verified model or restoring the previous preference.
    Saving,
    /// A verified model and its settings are ready.
    Ready(String),
    /// The worker failed or cancellation was acknowledged.
    Notice(String),
}

/// The Windows AI workflow owns its reviewed target. A confirmation is
/// valid only while the corresponding review is current.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum OnDeviceSetup {
    /// No reviewed setup.
    #[default]
    Idle,
    /// One isolated, cancellable local inference. No model provisioning.
    Testing,
    /// Timing and verified identity only. The answer is discarded.
    TestResult(Result<wfdiag_native_phi::WindowsAiTest, String>),
    /// Waiting for approval of a possible download.
    Review(wfdiag_native_phi::OnDeviceModelEngine),
    /// Windows is working on the selected engine.
    Running(
        wfdiag_native_phi::OnDeviceModelEngine,
        wfdiag_native_phi::PreparationStage,
    ),
    /// A cancellation was sent to the active worker.
    Cancelling(wfdiag_native_phi::OnDeviceModelEngine),
    /// Loading finished. Current availability still comes from the live probe.
    Loaded(wfdiag_native_phi::OnDeviceModelEngine),
    /// Cancellation or an actionable error. A retry requires fresh approval.
    Notice(wfdiag_native_phi::OnDeviceModelEngine, String),
}

impl OnDeviceSetup {
    /// Whether the worker owns the setup slot.
    #[must_use]
    pub const fn busy(&self) -> bool {
        matches!(
            self,
            Self::Testing | Self::Running(..) | Self::Cancelling(_)
        )
    }
}

/// The provider-setup read model.
#[derive(Clone, Debug, Default)]
pub struct ProviderSetupSnapshot {
    /// Explicit preparation is independent of the selected provider.
    pub ondevice_setup: OnDeviceSetup,
    /// Optional local setup is independent of subscription CLI installation.
    pub local_setup: LocalSetup,
    /// Native `ChatGPT` registrations; credentials never enter this read model.
    pub chatgpt: wfdiag_native_chatgpt::AccountSnapshot,
    /// Model catalogs, keyed by provider wire id.
    pub catalogs: BTreeMap<String, CatalogState>,
    /// Subscription CLI accounts, keyed by provider wire id.
    pub accounts: BTreeMap<String, AccountState>,
    /// A confirmation the user has not answered.
    pub install_prompt: Option<InstallPrompt>,
    /// The installer's current stage.
    pub install_progress: Option<SubscriptionInstallProgress>,
    /// The last installation failure.
    pub install_error: Option<String>,
    /// An installed subscription CLI that is the one thing between the user
    /// and a usable assistant (see `SubscriptionEvent::SignInRequired`).
    pub sign_in_required: Option<SignInRequirement>,
}
