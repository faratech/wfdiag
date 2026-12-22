//! Pure decision helpers lifted out of the component.
//!
//! Nothing here touches component state, Windows, or a worker: every function
//! is a total mapping from its arguments, which is what keeps them testable.

#![deny(unsafe_code)]

use crate::app::consts::{
    AI_PROVIDER_IDS, AI_PROVIDER_LABELS, AI_RUNTIME_PILL_COMPACT_BREAKPOINT,
    AI_WORKSPACE_MIN_HEIGHT, AI_WORKSPACE_VERTICAL_CHROME, CODEX_MODEL_IDS,
    DIAGNOSTICS_COMPACT_BREAKPOINT, NAV_RAIL_COLLAPSED_WIDTH, NAV_RAIL_EXPANDED_WIDTH,
    PROCESS_DETAILS_COLUMN_WIDTH, PROCESS_WIDE_CONTENT_MIN_WIDTH, PROVIDER_SETUP_PROVIDERS,
    SETTINGS_DIALOG_HORIZONTAL_MARGIN, SETTINGS_DIALOG_MAX_HEIGHT, SETTINGS_DIALOG_MAX_WIDTH,
    SETTINGS_DIALOG_MIN_HEIGHT, SETTINGS_DIALOG_MIN_WIDTH, SHELL_CONTENT_HORIZONTAL_CHROME,
    SHELL_NARROW_BREAKPOINT, SHELL_SHORT_BREAKPOINT, SHELL_TITLE_BAR_HEIGHT, WINDOW_HOOK_RETRY_MAX,
    WINDOW_HOOK_RETRY_MIN,
};
use crate::app::message::HistoryChangeKind;
use crate::app::state::{AiMode, HistoryTrendBadge, Page};
use crate::platform::window;
use std::sync::Arc;
use std::time::Duration;
use wfdiag_app::SignInRequirement;
use wfdiag_app::domain::subscriptions::AccountState;
use wfdiag_native_ai_chat::SubscriptionAuthProvider;
use wfdiag_native_ai_chat::workers::subscription_install::{
    SubscriptionInstallProgress, SubscriptionInstallStage,
};
use wfdiag_native_ai_chat::{
    CliObstacle, SubscriptionAuthOperation, SubscriptionAuthState, SubscriptionAuthStatus,
};
use wfdiag_native_ai_provider::subscription_cli_spec;
use wfdiag_native_ai_provider::{
    AIProvider, AIProviderPreference, AIProviderStatus, FoundryCliEndpointSource,
    PackageIdentitySource, ProcessSubscriptionCliStatusSource, ProviderInfo,
    ProviderManagementBackend, ProviderManagementService, ProviderModelDefaults,
    ProviderProbeBundle, ProviderSelectionState, SettingsServiceProviderConfigurationSource,
    SharedAiCache, parse_provider_preference, route_provider,
};
use wfdiag_native_diagnostics::ScanKind;
use wfdiag_native_export::ReportFormat;
use wfdiag_native_history::{ComparisonSummary, ScanSummary, TaskChangeSummary, TaskTrend};
use wfdiag_native_issues::RemediationTier;
use wfdiag_native_phi::WindowsPhiStatusSource;
use wfdiag_native_remediation::broker::ActionProposal;
use wfdiag_native_remediation::remediation;
use wfdiag_native_remediation::runtime::{ActionRunStatus, ActionRunSummary};
#[cfg(feature = "settings-test-path")]
use wfdiag_native_settings::{
    AllowAllSettings, ShippingSettingsStorage, WindowsDpapiCredentialStorage,
};
use wfdiag_native_settings::{
    AppSettings, ProviderKeyId, SettingsService, SettingsValidator,
    windows_shipping_settings_service,
};
use wfdiag_native_system::{ArchitectureSnapshot, SystemInfo};
use wfdiag_native_update::{SignatureProvider, WindowsPackageSignatureProvider};
use windows_reactor::*;

pub(crate) fn provider_setup_provider(index: usize) -> Option<AIProvider> {
    PROVIDER_SETUP_PROVIDERS.get(index).copied()
}

pub(crate) fn provider_setup_index_for_provider(provider: AIProvider) -> Option<usize> {
    if provider == AIProvider::AionInstruct {
        return Some(0);
    }
    PROVIDER_SETUP_PROVIDERS
        .iter()
        .position(|candidate| *candidate == provider)
}

pub(crate) fn configured_provider_setup_index(settings: &AppSettings) -> usize {
    let explicit = parse_provider_preference(&settings.preferred_ai_provider);
    if explicit != AIProviderPreference::Auto {
        let provider = match explicit {
            AIProviderPreference::Auto => AIProvider::None,
            AIProviderPreference::OpenAI => AIProvider::OpenAI,
            AIProviderPreference::ChatGPT => AIProvider::ChatGPT,
            AIProviderPreference::AionInstruct => AIProvider::AionInstruct,
            AIProviderPreference::PhiSilica => AIProvider::PhiSilica,
            AIProviderPreference::FoundryLocal => AIProvider::FoundryLocal,
            AIProviderPreference::Ollama => AIProvider::Ollama,
            AIProviderPreference::CustomOpenAI => AIProvider::CustomOpenAI,
            AIProviderPreference::CodexCli => AIProvider::CodexCli,
            AIProviderPreference::ClaudeCode => AIProvider::ClaudeCode,
            AIProviderPreference::Anthropic => AIProvider::Anthropic,
            AIProviderPreference::Gemini => AIProvider::Gemini,
            AIProviderPreference::DeepSeek => AIProvider::DeepSeek,
        };
        if let Some(index) = provider_setup_index_for_provider(provider) {
            return index;
        }
    }

    if settings.local_ai_endpoint.is_some() {
        1
    } else if settings.ollama_endpoint.is_some() || settings.ollama_model.is_some() {
        2
    } else if settings.custom_endpoint.is_some()
        || settings.custom_model.is_some()
        || settings.custom_api_key_set
    {
        9
    } else if settings.codex_cli_path.is_some() || settings.codex_model.is_some() {
        3
    } else if settings.claude_cli_path.is_some() || settings.claude_model.is_some() {
        4
    } else if settings.open_ai_api_key_set {
        5
    } else if settings.anthropic_api_key_set || settings.anthropic_model.is_some() {
        6
    } else if settings.gemini_api_key_set || settings.gemini_model.is_some() {
        7
    } else if settings.deepseek_api_key_set || settings.deepseek_model.is_some() {
        8
    } else {
        5
    }
}

pub(crate) use wfdiag_app::domain::providers::OnDevicePreferenceGate;

pub(crate) fn ondevice_preference_gate(
    preference: &str,
    provider_status: Option<&AIProviderStatus>,
    provider_loading: bool,
) -> OnDevicePreferenceGate {
    OnDevicePreferenceGate::evaluate(preference, provider_status, provider_loading)
}

/// Per-option suffixes for the Settings provider selector (#25): what each
/// choice is worth right now. Each on-device row uses the facade's readiness
/// gate for that model; every other row reads its `ProviderInfo`.
/// `Auto` names the provider the router would
/// pick at the moment the status was taken. With no status at all the labels
/// stay plain unless a refresh is in flight.
pub(crate) fn provider_selector_labels(
    provider_status: Option<&AIProviderStatus>,
    provider_loading: bool,
    remote_servers: &[AIProvider],
) -> [String; AI_PROVIDER_IDS.len()] {
    let mut labels = AI_PROVIDER_LABELS.map(str::to_string);
    for (label, id) in labels.iter_mut().zip(AI_PROVIDER_IDS) {
        *label = located_label(label, id, remote_servers);
    }
    for (label, id) in labels.iter_mut().zip(AI_PROVIDER_IDS) {
        let suffix = match id {
            "auto" => match provider_status {
                Some(status) => {
                    let resolved =
                        route_provider(AIProviderPreference::Auto, status.availability());
                    if resolved == AIProvider::None {
                        " — none ready".to_string()
                    } else {
                        format!(" — uses {}", provider_display_name(resolved))
                    }
                }
                None if provider_loading => " — checking…".to_string(),
                None => String::new(),
            },
            "phi_silica" | "aion_instruct" if provider_status.is_some() || provider_loading => {
                match ondevice_preference_gate(id, provider_status, provider_loading) {
                    OnDevicePreferenceGate::Checking => " — checking".to_string(),
                    OnDevicePreferenceGate::Blocked(_) => " — unavailable".to_string(),
                    OnDevicePreferenceGate::Ready => {
                        provider_row_suffix(provider_status, provider_loading, id)
                    }
                }
            }
            _ => provider_row_suffix(provider_status, provider_loading, id),
        };
        label.push_str(&suffix);
    }
    labels
}

/// A server named as local may be on another PC, or pass requests to a cloud
/// model. The engine decides which are.
fn located_label(label: &str, id: &str, remote_servers: &[AIProvider]) -> String {
    if remote_servers.iter().any(|server| server.to_string() == id) {
        label.replace("(local server)", "(remote server or cloud model)")
    } else {
        label.to_string()
    }
}

/// One caption line for the selector: with Auto selected it names the
/// provider the routing currently resolves to. `None` keeps the layout as
/// it ships today.
pub(crate) fn provider_selector_caption(
    preference: &str,
    provider_status: Option<&AIProviderStatus>,
    remote_servers: &[AIProvider],
) -> Option<String> {
    if preference != "auto" {
        return None;
    }
    let status = provider_status?;
    let resolved = route_provider(AIProviderPreference::Auto, status.availability());
    let active = resolved.to_string();
    let index = AI_PROVIDER_IDS.iter().position(|id| *id == active)?;
    Some(format!(
        "Auto currently resolves to {}.",
        located_label(AI_PROVIDER_LABELS[index], &active, remote_servers)
    ))
}

/// Whether the one-time "connect an AI provider" offer applies (#32): a
/// profile with AI on that has never seen it, routes by Auto, and has configured
/// nothing at all. Anything configured — a key, an endpoint, a CLI path —
/// means the user already made a choice and must not be nudged.
pub(crate) fn onboarding_probe_wanted(settings: &AppSettings) -> bool {
    settings.ai_enabled
        && !settings.ai_onboarding_seen
        && parse_provider_preference(&settings.preferred_ai_provider) == AIProviderPreference::Auto
        && !settings.open_ai_api_key_set
        && !settings.anthropic_api_key_set
        && !settings.gemini_api_key_set
        && !settings.deepseek_api_key_set
        && settings.local_ai_endpoint.is_none()
        && settings.ollama_endpoint.is_none()
        && settings.ollama_model.is_none()
        && settings.custom_endpoint.is_none()
        && settings.custom_model.is_none()
        && !settings.custom_api_key_set
        && settings.codex_cli_path.is_none()
        && settings.claude_cli_path.is_none()
}

/// What the offer's card can propose, derived purely from the probed
/// provider rows. Detection never launches anything: `configured` for the
/// subscription CLIs means the CLI is installed, `available` means it is
/// signed in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OnboardingCandidate {
    pub(crate) label: &'static str,
    pub(crate) detail: &'static str,
    pub(crate) action: OnboardingAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OnboardingAction {
    /// Run the vendor CLI's browser sign-in; the payload is the wire id.
    SignIn(&'static str),
    /// Continue in Settings (local servers need an endpoint or model).
    OpenSettings,
    /// Make Windows AI the preference; the payload is the wire id.
    PreferOnDevice(&'static str),
}

pub(crate) fn onboarding_candidates(
    provider_status: Option<&AIProviderStatus>,
) -> Vec<OnboardingCandidate> {
    let Some(status) = provider_status else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    for row in &status.providers {
        match (row.id, row.configured, row.available) {
            (AIProvider::CodexCli, true, false) => candidates.push(OnboardingCandidate {
                label: "Sign in to ChatGPT",
                detail: "Codex CLI detected",
                action: OnboardingAction::SignIn(subscription_wire_id(
                    SubscriptionAuthProvider::Codex,
                )),
            }),
            (AIProvider::ClaudeCode, true, false) => candidates.push(OnboardingCandidate {
                label: "Sign in to Claude",
                detail: "Claude Code CLI detected",
                action: OnboardingAction::SignIn(subscription_wire_id(
                    SubscriptionAuthProvider::ClaudeCode,
                )),
            }),
            (AIProvider::PhiSilica, true, true) => candidates.push(OnboardingCandidate {
                label: "Use on-device AI",
                detail: "Windows AI is ready on this PC",
                action: OnboardingAction::PreferOnDevice("phi_silica"),
            }),
            (AIProvider::Ollama, _, true) => candidates.push(OnboardingCandidate {
                label: "Set up Ollama",
                detail: "An Ollama server is running",
                action: OnboardingAction::OpenSettings,
            }),
            (AIProvider::FoundryLocal, _, true) => candidates.push(OnboardingCandidate {
                label: "Set up Foundry Local",
                detail: "Foundry Local is running",
                action: OnboardingAction::OpenSettings,
            }),
            _ => {}
        }
    }
    candidates
}

fn provider_row_suffix(
    provider_status: Option<&AIProviderStatus>,
    provider_loading: bool,
    id: &str,
) -> String {
    let Some(row): Option<&ProviderInfo> = provider_status
        .and_then(|status| status.providers.iter().find(|row| row.id.to_string() == id))
    else {
        // A legacy or missing row set says nothing once settled; while a
        // refresh is in flight it says so rather than looking stale.
        if provider_loading {
            return " — checking…".to_string();
        }
        return String::new();
    };
    if row.available {
        return " ✓".to_string();
    }
    match id {
        // Subscription CLIs: configured means installed, available means
        // signed in, and the row says why not.
        "codex_cli" | "claude_code" if row.configured => match row.obstacle {
            Some(CliObstacle::NoStoredLogin) => " — no stored login".to_string(),
            Some(CliObstacle::BatchShimOnly) => " — npm shim only".to_string(),
            Some(CliObstacle::StatusUnclear) => " — status unclear".to_string(),
            Some(CliObstacle::SignedOut) | None => " — signed out".to_string(),
        },
        "codex_cli" | "claude_code" => " — not installed".to_string(),
        // Ollama's `configured` is always true; reachability is the fact.
        _ => {
            if row.configured {
                " — not reachable".to_string()
            } else {
                " — not set up".to_string()
            }
        }
    }
}

/// What the AI page asks the user to do about an installed subscription CLI
/// that is the reason no provider is ready.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SignInBanner {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) action: SignInBannerAction,
    pub(crate) action_label: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SignInBannerAction {
    /// Run the vendor CLI's sign-in; the payload is the wire id.
    SignIn(&'static str),
    /// Offer the native installer; the payload is the wire id.
    InstallNative(&'static str),
}

pub(crate) const fn subscription_wire_id(provider: SubscriptionAuthProvider) -> &'static str {
    match provider {
        SubscriptionAuthProvider::Codex => "codex_cli",
        SubscriptionAuthProvider::ClaudeCode => "claude_code",
    }
}

/// The banner for `requirement`, unless the user dismissed exactly this
/// requirement already (a changed obstacle brings it back).
pub(crate) fn sign_in_banner(
    requirement: Option<&SignInRequirement>,
    dismissed: Option<&SignInRequirement>,
) -> Option<SignInBanner> {
    let requirement = requirement?;
    if dismissed == Some(requirement) {
        return None;
    }
    let spec = subscription_cli_spec(requirement.provider.into());
    let wire = subscription_wire_id(requirement.provider);
    let console = format!(
        "Signing in opens a {} window; finish there and this page updates when it closes.",
        spec.label
    );
    Some(match requirement.obstacle {
        CliObstacle::NoStoredLogin => SignInBanner {
            title: format!("Sign in to {} to use {}", spec.account_label, spec.label),
            body: format!(
                "{} is installed but has no stored login, so AI requests would fail. {console}",
                spec.label
            ),
            action: SignInBannerAction::SignIn(wire),
            action_label: "Sign in",
        },
        CliObstacle::SignedOut => SignInBanner {
            title: format!("Sign in to {} to use {}", spec.account_label, spec.label),
            body: format!("{} is installed but signed out. {console}", spec.label),
            action: SignInBannerAction::SignIn(wire),
            action_label: "Sign in",
        },
        CliObstacle::StatusUnclear => SignInBanner {
            title: format!("Check your {} sign-in", spec.account_label),
            body: format!(
                "{} is installed but WFDiag could not confirm its account. {console}",
                spec.label
            ),
            action: SignInBannerAction::SignIn(wire),
            action_label: "Sign in",
        },
        CliObstacle::BatchShimOnly => SignInBanner {
            title: format!("Install the native {}", spec.label),
            body: format!(
                "Only the npm script shim of {} was found and WFDiag cannot run it. The native \
                 installer replaces it; nothing runs without your confirmation.",
                spec.label
            ),
            action: SignInBannerAction::InstallNative(wire),
            action_label: "Install",
        },
    })
}

/// The Settings account row's pill.
pub(crate) fn subscription_account_pill(state: &AccountState) -> &'static str {
    match state.operation {
        Some(SubscriptionAuthOperation::Status) => return "Checking…",
        Some(SubscriptionAuthOperation::SignIn) => return "Sign-in window open",
        Some(SubscriptionAuthOperation::SignOut) => return "Signing out…",
        None => {}
    }
    let Some(status) = state.status.as_ref() else {
        return "Not checked";
    };
    match (status.state, status.obstacle) {
        (SubscriptionAuthState::NotInstalled, _) => "CLI not detected",
        (SubscriptionAuthState::SignedIn, _) => "Signed in",
        (SubscriptionAuthState::SignedOut, Some(CliObstacle::NoStoredLogin)) => "No stored login",
        (SubscriptionAuthState::SignedOut, _) => "Signed out",
        (SubscriptionAuthState::Unknown, Some(CliObstacle::BatchShimOnly)) => "Native CLI required",
        (SubscriptionAuthState::Unknown, _) => "Status unclear",
    }
}

/// The Settings account row's detail line (no error case).
pub(crate) fn subscription_account_detail(state: &AccountState) -> String {
    if state.operation == Some(SubscriptionAuthOperation::SignIn) {
        return "A sign-in window opened. Finish there; this page updates when it closes."
            .to_string();
    }
    let Some(status) = state.status.as_ref() else {
        return "Check the locally installed vendor CLI account status.".to_string();
    };
    let path = status
        .path
        .as_ref()
        .map_or_else(String::new, |path| format!("CLI: {}", path.display()));
    match (status.state, status.obstacle) {
        (SubscriptionAuthState::NotInstalled, _) => format!(
            "Install the official {} CLI, then check again. WFDiag never installs command-line tools silently.",
            status.provider
        ),
        (SubscriptionAuthState::Unknown, Some(CliObstacle::BatchShimOnly)) => format!(
            "Only the npm script shim was found and WFDiag cannot run it. Install the native CLI below. {path}"
        ),
        (SubscriptionAuthState::Unknown, _) => {
            "The CLI was found, but its account status could not be confirmed.".to_string()
        }
        (SubscriptionAuthState::SignedOut, Some(CliObstacle::NoStoredLogin)) => {
            format!("{path} · never signed in on this PC")
        }
        _ if path.is_empty() => "Account status was reported by the vendor CLI.".to_string(),
        _ => path,
    }
}

/// Whether the account row's button signs in (vs. checks again). A shim-only
/// install is fixed by the install row, not by signing in.
pub(crate) fn subscription_account_offers_sign_in(state: &AccountState) -> bool {
    state
        .status
        .as_ref()
        .is_some_and(SubscriptionAuthStatus::needs_sign_in)
}

pub(crate) fn subscription_auth_provider_for_setup(
    index: usize,
) -> Option<SubscriptionAuthProvider> {
    match index {
        3 => Some(SubscriptionAuthProvider::Codex),
        4 => Some(SubscriptionAuthProvider::ClaudeCode),
        _ => None,
    }
}

pub(crate) fn subscription_auth_state_index(provider: SubscriptionAuthProvider) -> usize {
    match provider {
        SubscriptionAuthProvider::Codex => 0,
        SubscriptionAuthProvider::ClaudeCode => 1,
    }
}

pub(crate) const fn subscription_install_progress_label(
    progress: SubscriptionInstallProgress,
) -> &'static str {
    match progress.stage {
        SubscriptionInstallStage::CheckingExisting => "Checking for an existing CLI installation…",
        SubscriptionInstallStage::ResolvingInstaller => "Resolving the approved installer…",
        SubscriptionInstallStage::InstallingWinget => "Installing with Windows Package Manager…",
        SubscriptionInstallStage::InstallingVendorFallback => {
            "Running the separately approved vendor installer…"
        }
        SubscriptionInstallStage::Verifying => "Verifying the installed CLI path…",
        SubscriptionInstallStage::Completed => "CLI installation verified",
    }
}

pub(crate) fn provider_setup_model(index: usize, settings: &AppSettings) -> Option<&str> {
    match index {
        1 => settings.local_ai_model.as_deref(),
        2 => settings.ollama_model.as_deref(),
        3 => settings.codex_model.as_deref(),
        4 => settings.claude_model.as_deref(),
        5 => settings.open_ai_model.as_deref(),
        6 => settings.anthropic_model.as_deref(),
        7 => settings.gemini_model.as_deref(),
        8 => settings.deepseek_model.as_deref(),
        9 => settings.custom_model.as_deref(),
        _ => None,
    }
}

pub(crate) fn set_provider_setup_model(
    index: usize,
    settings: &mut AppSettings,
    model: Option<String>,
) {
    match index {
        1 => settings.local_ai_model = model,
        2 => settings.ollama_model = model,
        3 => settings.codex_model = model,
        4 => settings.claude_model = model,
        5 => settings.open_ai_model = model,
        6 => settings.anthropic_model = model,
        7 => settings.gemini_model = model,
        8 => settings.deepseek_model = model,
        9 => settings.custom_model = model,
        _ => {}
    }
}

/// The line under an API key row.
pub(crate) const fn key_row_hint(stored: bool, typed: bool, saving: bool) -> &'static str {
    match (saving, stored, typed) {
        (true, ..) => "Saving the key…",
        (_, true, true) => "Press Save to replace the stored key",
        (_, true, false) => "A key is stored for this provider",
        (_, false, _) => "Saved to Windows DPAPI; never enters settings.json",
    }
}

pub(crate) fn non_empty_provider_draft(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// The unsaved provider-setup values a catalog refresh discovers with.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct ProviderCatalogDraft {
    pub(crate) api_key: Option<String>,
    pub(crate) endpoint: Option<String>,
    pub(crate) cli_path: Option<String>,
}

impl std::fmt::Debug for ProviderCatalogDraft {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The draft carries the credential the user is still typing; a Debug
        // log of it must never print the secret itself.
        formatter
            .debug_struct("ProviderCatalogDraft")
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .field("endpoint", &self.endpoint)
            .field("cli_path", &self.cli_path)
            .finish()
    }
}

/// What the selected provider needs before discovery can even be attempted.
///
/// `Ok(None)` means the provider has no catalog at all (Windows AI); `Err` is
/// the user-facing reason the Settings pane shows instead of an empty list.
pub(crate) fn provider_catalog_draft(
    setup_index: usize,
    settings: &AppSettings,
    provider_key_drafts: &[String; ProviderKeyId::ALL.len()],
) -> Result<Option<ProviderCatalogDraft>, String> {
    let Some(provider) = provider_setup_provider(setup_index) else {
        return Err("The selected provider is not recognized".to_string());
    };
    if provider == AIProvider::PhiSilica || provider == AIProvider::AionInstruct {
        return Ok(None);
    }
    let (api_key, key_configured) = match provider {
        AIProvider::OpenAI => (
            non_empty_provider_draft(&provider_key_drafts[0]),
            settings.open_ai_api_key_set,
        ),
        AIProvider::Anthropic => (
            non_empty_provider_draft(&provider_key_drafts[1]),
            settings.anthropic_api_key_set,
        ),
        AIProvider::Gemini => (
            non_empty_provider_draft(&provider_key_drafts[2]),
            settings.gemini_api_key_set,
        ),
        AIProvider::DeepSeek => (
            non_empty_provider_draft(&provider_key_drafts[3]),
            settings.deepseek_api_key_set,
        ),
        AIProvider::CustomOpenAI => (
            non_empty_provider_draft(&provider_key_drafts[4]),
            settings.custom_api_key_set,
        ),
        _ => (None, false),
    };
    if matches!(
        provider,
        AIProvider::OpenAI | AIProvider::Anthropic | AIProvider::Gemini | AIProvider::DeepSeek
    ) && api_key.is_none()
        && !key_configured
    {
        return Err("Enter an API key to load the available models.".to_string());
    }

    let endpoint = match provider {
        AIProvider::FoundryLocal => settings.local_ai_endpoint.clone(),
        AIProvider::Ollama => settings.ollama_endpoint.clone(),
        AIProvider::CustomOpenAI => settings.custom_endpoint.clone(),
        _ => None,
    };
    if provider == AIProvider::CustomOpenAI
        && endpoint
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .is_empty()
    {
        return Err("Enter an endpoint URL to load the available models.".to_string());
    }
    let cli_path = match provider {
        AIProvider::CodexCli => settings.codex_cli_path.clone(),
        AIProvider::ClaudeCode => settings.claude_cli_path.clone(),
        _ => None,
    };
    Ok(Some(ProviderCatalogDraft {
        api_key,
        endpoint,
        cli_path,
    }))
}

/// The status line one live scan transition produces.
pub(crate) fn scan_progress_text(
    label: &str,
    cancelling: bool,
    completed: usize,
    total: usize,
    task_name: &str,
) -> String {
    if cancelling {
        format!("Stopping {label} · {task_name}")
    } else {
        format!("{label} · {completed} of {total} finished · {task_name}")
    }
}

/// The status line one arrived task result produces.
pub(crate) fn scan_result_text(
    label: &str,
    running: bool,
    completed: usize,
    total: usize,
    errors: usize,
) -> String {
    if running {
        format!(
            "{label} · {completed} of {total} finished · {errors} error{}",
            if errors == 1 { "" } else { "s" }
        )
    } else {
        scan_complete_text(label, completed, errors, false)
    }
}

/// The status line a finished scan produces.
///
/// History persistence is optional evidence: a scan whose auto-save failed is
/// still a complete scan, and says so before it says history was not saved.
pub(crate) fn scan_complete_text(
    label: &str,
    completed: usize,
    errors: usize,
    history_failed: bool,
) -> String {
    let collected = completed.saturating_sub(errors);
    let plural = if errors == 1 { "" } else { "s" };
    let suffix = if history_failed {
        " · history not saved"
    } else {
        ""
    };
    format!("{label} complete · {collected} collected · {errors} error{plural}{suffix}")
}

/// The status line a worker that missed its reply deadline produces (#195).
pub(crate) fn worker_timeout_text(worker: &str) -> String {
    format!("The {worker} worker did not answer in time · try again")
}

/// Map a subscription CLI's provider wire id back to its enum.
pub(crate) fn subscription_provider_from_wire(wire: &str) -> Option<SubscriptionAuthProvider> {
    match provider_from_wire(wire) {
        AIProvider::CodexCli => Some(SubscriptionAuthProvider::Codex),
        AIProvider::ClaudeCode => Some(SubscriptionAuthProvider::ClaudeCode),
        _ => None,
    }
}

/// Resolve a provider wire id back to its enum.
///
/// The ids are the ones [`AIProvider`]'s `Display` writes, which is what the
/// settings document and every engine event carry.
pub(crate) fn provider_from_wire(wire: &str) -> AIProvider {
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
        .unwrap_or(AIProvider::None)
}

/// The status-line text for one refused command.
///
/// The engine already phrases its refusals for a user ("Enable AI insights in
/// Settings before sending"), so the typed detail is the message; only the
/// structural reasons get the enum's own prose.
pub(crate) fn rejection_text(reason: &wfdiag_app::RejectReason) -> String {
    reason.message()
}

/// Build the AI provider backend the engine probes through.
///
/// Package identity, the shared response cache and the shipping model
/// defaults are application composition, which is why this stays with the
/// shell rather than moving into `wfdiag-app`.
pub(crate) fn reactor_provider_backend(
    settings: &SettingsService,
    identity: &Arc<dyn PackageIdentitySource>,
    cache: SharedAiCache,
    chatgpt: Arc<wfdiag_native_chatgpt::ChatGptService>,
) -> Arc<dyn ProviderManagementBackend> {
    // Seed the selection from the persisted setting: without this, the first
    // status refresh after a relaunch projected the Auto route as
    // `active_provider` while turns actually routed by the persisted
    // preference (2026-09-03 audit; sync_persisted had no callers).
    let selection = ProviderSelectionState::default();
    if let Ok(persisted) = settings.load_nonsecret_settings() {
        selection.sync_persisted(&persisted.preferred_ai_provider, identity.as_ref());
    }
    let probes = ProviderProbeBundle::shipping_networks(
        Arc::new(SettingsServiceProviderConfigurationSource::new(
            settings.clone(),
        )),
        Arc::clone(identity),
        Arc::new(WindowsPhiStatusSource),
        Arc::new(FoundryCliEndpointSource::new()),
        Arc::new(ProcessSubscriptionCliStatusSource::new()),
    );
    Arc::new(
        ProviderManagementService::new(
            probes,
            selection,
            Arc::new(cache),
            ProviderModelDefaults {
                foundry: "phi-4-mini".to_string(),
                openai: "gpt-5-nano".to_string(),
                anthropic: "claude-sonnet-5".to_string(),
                gemini: "gemini-3.6-flash".to_string(),
                deepseek: "deepseek-v4-flash".to_string(),
            },
        )
        .with_chatgpt(chatgpt),
    )
}

/// The settings store the engine should use, when it is not the shipping one.
///
/// Only the `settings-test-path` validation feature ever redirects it.
pub(crate) fn reactor_settings_storage() -> Option<Arc<dyn wfdiag_native_settings::SettingsStorage>>
{
    #[cfg(feature = "settings-test-path")]
    if let Some(path) = crate::fixtures::knobs::settings_test_path() {
        return Some(Arc::new(ShippingSettingsStorage::at_path(path.into())));
    }
    None
}

/// The update throttle the engine should use, when it is not the shipping one.
pub(crate) fn reactor_update_throttle_port() -> Option<Arc<dyn wfdiag_app::UpdateThrottlePort>> {
    #[cfg(feature = "settings-test-path")]
    if let Some(path) = crate::fixtures::knobs::settings_test_path() {
        return Some(Arc::new(IsolatedUpdateThrottle {
            throttle: wfdiag_native_update::policy::UpdateThrottle::beside_settings_file(
                std::path::Path::new(&path),
            ),
        }));
    }
    None
}

/// The validation-only throttle stored beside an isolated settings file.
#[cfg(feature = "settings-test-path")]
#[derive(Debug)]
struct IsolatedUpdateThrottle {
    throttle: wfdiag_native_update::policy::UpdateThrottle,
}

#[cfg(feature = "settings-test-path")]
impl wfdiag_app::UpdateThrottlePort for IsolatedUpdateThrottle {
    fn should_check(&self, now_millis: u64) -> bool {
        self.throttle.should_check_at(now_millis)
    }

    fn record(&self, now_millis: u64) -> Result<(), String> {
        self.throttle.record_at(now_millis)
    }
}

pub(crate) fn window_theme_from_setting(value: &str) -> WindowTheme {
    match value.trim().to_ascii_lowercase().as_str() {
        "auto" | "system" => WindowTheme::System,
        "light" => WindowTheme::Light,
        _ => WindowTheme::Dark,
    }
}

pub(crate) fn window_theme_setting(theme: WindowTheme) -> &'static str {
    match theme {
        WindowTheme::System => "auto",
        WindowTheme::Light => "light",
        WindowTheme::Dark => "dark",
    }
}

pub(crate) fn effective_window_theme(theme: WindowTheme, color_scheme: ColorScheme) -> WindowTheme {
    match theme {
        WindowTheme::System => match color_scheme {
            ColorScheme::Light => WindowTheme::Light,
            ColorScheme::Dark => WindowTheme::Dark,
        },
        explicit => explicit,
    }
}

pub(crate) fn navigation_rail_forced_collapsed(client_width: f64) -> bool {
    client_width <= 1100.0
}

pub(crate) fn diagnostics_uses_compact_layout(client_width: f64) -> bool {
    client_width < DIAGNOSTICS_COMPACT_BREAKPOINT
}

/// Whether the pages use their narrow arrangement (see
/// `SHELL_NARROW_BREAKPOINT`).
pub(crate) fn shell_uses_narrow_layout(client_width: f64) -> bool {
    client_width < SHELL_NARROW_BREAKPOINT
}

/// Whether the AI runtime pill drops its execution class and model (see
/// `AI_RUNTIME_PILL_COMPACT_BREAKPOINT`).
pub(crate) fn ai_runtime_pill_compact(client_width: f64) -> bool {
    client_width < AI_RUNTIME_PILL_COMPACT_BREAKPOINT
}

/// Whether the window is too short for optional page chrome (see
/// `SHELL_SHORT_BREAKPOINT`).
pub(crate) fn shell_uses_short_layout(client_height: f64) -> bool {
    client_height < SHELL_SHORT_BREAKPOINT
}

/// The Settings dialog's outer size for a client area (see
/// `SETTINGS_DIALOG_MAX_WIDTH`). The height is fitted to the area *under* the
/// title bar, where the panel is centred, leaving at least 12 px above and
/// below it.
pub(crate) fn settings_dialog_size(client_width: f64, client_height: f64) -> (f64, f64) {
    let width = (client_width - SETTINGS_DIALOG_HORIZONTAL_MARGIN)
        .clamp(SETTINGS_DIALOG_MIN_WIDTH, SETTINGS_DIALOG_MAX_WIDTH);
    let available = client_height - SHELL_TITLE_BAR_HEIGHT;
    let height = (available * 0.92)
        .min(available - 24.0)
        .floor()
        .clamp(SETTINGS_DIALOG_MIN_HEIGHT, SETTINGS_DIALOG_MAX_HEIGHT);
    (width, height)
}

/// Whether the shell's page host scrolls the open page (#193).
///
/// Most pages have a single outer viewer. Processes needs a bounded
/// viewport for lazy rows, and wide Diagnostics sizes itself to the window.
pub(crate) const fn page_host_scrolls(page: Page, diagnostics_compact: bool) -> bool {
    match page {
        Page::Processes => false,
        Page::Diagnostics => diagnostics_compact,
        _ => true,
    }
}

pub(crate) fn process_layout_metrics(
    client_width: f64,
    pane_expanded: bool,
    has_detail: bool,
) -> (bool, f64) {
    let pane_width = if pane_expanded {
        NAV_RAIL_EXPANDED_WIDTH
    } else {
        NAV_RAIL_COLLAPSED_WIDTH
    };
    let content_width = (client_width - pane_width - SHELL_CONTENT_HORIZONTAL_CHROME).max(1.0);
    let compact = content_width < PROCESS_WIDE_CONTENT_MIN_WIDTH;
    let details_width = if compact || !has_detail {
        0.0
    } else {
        PROCESS_DETAILS_COLUMN_WIDTH
    };
    (compact, (content_width - details_width).max(1.0))
}

/// Whether the History comparison pane must stack under the session table.
///
/// Side by side, the pane and the table's fixed columns leave the label
/// column whatever is left; just above the narrow breakpoint that used to be
/// about 25 px. The pane stays beside the table only while the label column
/// keeps `min_label_width`.
pub(crate) fn history_stacks_comparison(
    client_width: f64,
    pane_expanded: bool,
    comparison_pane_width: f64,
    fixed_table_width: f64,
    min_label_width: f64,
) -> bool {
    let rail = if pane_expanded {
        NAV_RAIL_EXPANDED_WIDTH
    } else {
        NAV_RAIL_COLLAPSED_WIDTH
    };
    // The split bleeds through the page gutter, so only the panel's own
    // margin and border come off the client width.
    let panel_chrome =
        SHELL_CONTENT_HORIZONTAL_CHROME - 2.0 * crate::widgets::typography::PAGE_GUTTER;
    let table = client_width - rail - panel_chrome - comparison_pane_width;
    shell_uses_narrow_layout(client_width) || table - fixed_table_width < min_label_width
}

pub(crate) fn ai_workspace_height(client_height: f64) -> f64 {
    (client_height - AI_WORKSPACE_VERTICAL_CHROME).max(AI_WORKSPACE_MIN_HEIGHT)
}

pub(crate) fn selected_setting_index(value: &str, values: &[&str]) -> Option<usize> {
    Some(
        values
            .iter()
            .position(|candidate| value.eq_ignore_ascii_case(candidate))
            .unwrap_or_default(),
    )
}

pub(crate) fn codex_model_options(settings: &AppSettings) -> (Vec<String>, Option<usize>) {
    let mut options = vec!["Use CLI default".to_string()];
    options.extend(CODEX_MODEL_IDS.into_iter().map(ToString::to_string));
    let selected = match settings.codex_model.as_deref().map(str::trim) {
        None | Some("") => 0,
        Some(model) => CODEX_MODEL_IDS
            .iter()
            .position(|candidate| model.eq_ignore_ascii_case(candidate))
            .map_or_else(
                || {
                    options.push(model.to_string());
                    options.len() - 1
                },
                |index| index + 1,
            ),
    };
    (options, Some(selected))
}

#[derive(Debug, Default)]
pub(crate) struct ReactorPackageIdentitySource {
    pub(crate) provider: WindowsPackageSignatureProvider,
}

impl PackageIdentitySource for ReactorPackageIdentitySource {
    fn has_package_identity(&self) -> bool {
        SignatureProvider::has_package_identity(&self.provider)
    }
}

pub(crate) fn provider_display_name(provider: AIProvider) -> &'static str {
    match provider {
        AIProvider::None => "No provider",
        AIProvider::AionInstruct => "Aion Instruct Preview",
        AIProvider::PhiSilica => "Windows AI",
        AIProvider::FoundryLocal => "Foundry Local",
        AIProvider::Ollama => "Ollama",
        AIProvider::ChatGPT => "ChatGPT plan",
        AIProvider::CustomOpenAI => "Custom endpoint",
        AIProvider::CodexCli => "Codex CLI",
        AIProvider::ClaudeCode => "Claude Code",
        AIProvider::OpenAI => "OpenAI",
        AIProvider::Anthropic => "Anthropic Claude",
        AIProvider::Gemini => "Google Gemini",
        AIProvider::DeepSeek => "DeepSeek",
    }
}

/// Human-readable provider name for a wire id, falling back to the raw string
/// when it is not a known provider wire id.
pub(crate) fn provider_display_name_from_wire(wire: &str) -> String {
    match provider_from_wire(wire) {
        AIProvider::None => {
            let trimmed = wire.trim();
            if trimmed.is_empty() {
                "No provider".to_string()
            } else {
                trimmed.to_string()
            }
        }
        provider => provider_display_name(provider).to_string(),
    }
}

pub(crate) fn reactor_settings_service(validator: Arc<dyn SettingsValidator>) -> SettingsService {
    #[cfg(feature = "settings-test-path")]
    if let Some(path) = crate::fixtures::knobs::settings_test_path() {
        return SettingsService::new(
            Arc::new(ShippingSettingsStorage::at_path(path.into())),
            Arc::new(WindowsDpapiCredentialStorage::new()),
            validator,
        );
    }
    windows_shipping_settings_service(validator)
}

#[cfg(feature = "settings-test-path")]
pub(crate) fn load_live_test_settings() -> Result<AppSettings, String> {
    let path = crate::fixtures::knobs::settings_test_path()
        .filter(|path| !path.is_empty())
        .ok_or_else(|| {
            format!(
                "{} is required for this validation fixture",
                crate::fixtures::knobs::settings_test_path_env_name()
            )
        })?;
    SettingsService::new(
        Arc::new(ShippingSettingsStorage::at_path(path.into())),
        Arc::new(WindowsDpapiCredentialStorage::new()),
        Arc::new(AllowAllSettings),
    )
    .load_nonsecret_settings()
    .map_err(|error| format!("could not load isolated validation settings: {error}"))
}

#[cfg(not(feature = "settings-test-path"))]
pub(crate) fn load_live_test_settings() -> Result<AppSettings, String> {
    Err("the settings-test-path validation feature is not enabled".to_string())
}

pub(crate) fn scan_kind_label(scan_kind: ScanKind) -> &'static str {
    match scan_kind {
        ScanKind::Checklist => "WindowsForum checklist",
        ScanKind::Quick => "Quick Scan",
        ScanKind::Full => "Full Scan",
        ScanKind::Guided(symptom) => symptom.guide().label,
        ScanKind::Targeted => "Targeted Scan",
    }
}

pub(crate) fn action_run_status_text(summary: &ActionRunSummary) -> String {
    let total = summary.actions.len();
    let current = summary
        .current_index
        .and_then(|index| summary.actions.get(index))
        .map(|action| action.label.as_str());
    match summary.status {
        ActionRunStatus::Running => current.map_or_else(
            || "Running vetted remediation…".to_string(),
            |label| format!("Running remediation · {label}"),
        ),
        ActionRunStatus::CancelRequested => {
            "Stopping remediation after the current safe boundary…".to_string()
        }
        ActionRunStatus::Succeeded if action_run_schedules_restart(summary) => {
            "Restart scheduled · Windows will restart in 60 seconds; save your work now · run “shutdown /a” to cancel"
                .to_string()
        }
        ActionRunStatus::Succeeded if action_run_is_open_tool_handoff(summary) => {
            "Tool opened · complete the action in Windows, then re-run the relevant diagnostic"
                .to_string()
        }
        ActionRunStatus::Succeeded => format!(
            "Remediation complete · {total} action{} succeeded{}",
            if total == 1 { "" } else { "s" },
            if summary.requires_restart() {
                " · restart required"
            } else {
                ""
            }
        ),
        ActionRunStatus::Partial => format!(
            "Remediation finished with partial results · {total} action{} reviewed{}",
            if total == 1 { "" } else { "s" },
            if summary.requires_restart() {
                " · restart required"
            } else {
                ""
            }
        ),
        ActionRunStatus::Failed => "Remediation failed · review the step details".to_string(),
        ActionRunStatus::Cancelled => "Remediation cancelled".to_string(),
    }
}

pub(crate) fn action_proposal_schedules_restart(proposal: &ActionProposal) -> bool {
    proposal
        .actions
        .iter()
        .any(|action| action.remediation.id == "restart_system")
}

pub(crate) fn action_run_schedules_restart(summary: &ActionRunSummary) -> bool {
    summary
        .actions
        .iter()
        .any(|action| action.remediation_id == "restart_system")
}

pub(crate) fn action_run_is_open_tool_handoff(summary: &ActionRunSummary) -> bool {
    !summary.actions.is_empty()
        && summary.actions.iter().all(|action| {
            remediation::find(&action.remediation_id)
                .is_some_and(|spec| spec.tier == RemediationTier::OpenTool)
        })
}

pub(crate) const fn chat_completion_notice(finish_reason: &str) -> Option<&'static str> {
    match finish_reason.as_bytes() {
        b"length" => Some("Response stopped at the provider’s output limit."),
        b"tool_budget" => {
            Some("Tool budget reached; this answer uses the evidence already gathered.")
        }
        _ => None,
    }
}

pub(crate) fn settings_dialog_callback_is_current(
    settings_open: bool,
    current_epoch: u64,
    callback_epoch: u64,
) -> bool {
    settings_open && current_epoch == callback_epoch
}

pub(crate) fn about_dialog_callback_is_current(
    about_open: bool,
    current_epoch: u64,
    callback_epoch: u64,
) -> bool {
    about_open && current_epoch == callback_epoch
}

pub(crate) fn update_notice_remaining_after_elapsed(
    remaining: Duration,
    elapsed: Duration,
) -> Duration {
    remaining.saturating_sub(elapsed)
}

pub(crate) fn update_notice_timer_callback_is_current(
    notice_visible: bool,
    current_epoch: u64,
    current_timer_generation: u64,
    callback_epoch: u64,
    callback_timer_generation: u64,
) -> bool {
    notice_visible
        && current_epoch == callback_epoch
        && current_timer_generation == callback_timer_generation
}

pub(crate) fn pending_system_info() -> SystemInfo {
    SystemInfo {
        computer_name: "This PC".to_string(),
        os_version: "Windows".to_string(),
        is_admin: false,
    }
}

pub(crate) fn privilege_label(is_admin: bool) -> &'static str {
    if is_admin {
        "Administrator"
    } else {
        "Standard user"
    }
}

pub(crate) fn machine_card_accessibility_name(
    system_info: &SystemInfo,
    architecture: Option<&ArchitectureSnapshot>,
    system_error: Option<&str>,
) -> String {
    let mut label = format!(
        "Computer {}, {}, {}",
        system_info.computer_name,
        system_info.os_version,
        privilege_label(system_info.is_admin)
    );
    if let Some(architecture) = architecture {
        label.push_str(", ");
        label.push_str(&architecture.emulation_status);
    }
    if let Some(error) = system_error {
        label.push_str(", system information warning: ");
        label.push_str(error);
    }
    label
}

pub(crate) const fn chat_stream_visible(
    page: Page,
    mode: AiMode,
    window: window::WindowLifecycleSnapshot,
) -> bool {
    matches!((page, mode), (Page::Ai, AiMode::Assistant)) && scan_clock_visible(window)
}

/// A visible scan can be read beside another app. Losing the keyboard
/// must not freeze its elapsed time. Before hook registration, continue
/// painting the active scan until the window publishes a visibility fact.
pub(crate) const fn scan_clock_visible(snapshot: window::WindowLifecycleSnapshot) -> bool {
    (!snapshot.registered || snapshot.visible) && !snapshot.minimized && !snapshot.interrupted
}

pub(crate) fn window_is_usable(snapshot: window::WindowLifecycleSnapshot) -> bool {
    snapshot.registered
        && snapshot.visible
        && !snapshot.minimized
        && snapshot.focused
        && !snapshot.interrupted
}

pub(crate) fn global_shortcut_is_allowed(
    event: window::GlobalShortcutEvent,
    blocking_overlay_open: bool,
    palette_open: bool,
    diagnostics_busy: bool,
) -> bool {
    if matches!(
        event.command,
        window::GlobalShortcutCommand::PalettePrevious
            | window::GlobalShortcutCommand::PaletteNext
            | window::GlobalShortcutCommand::PaletteExecute
            | window::GlobalShortcutCommand::PaletteClose
    ) {
        return palette_open;
    }
    if event.command == window::GlobalShortcutCommand::TogglePalette && palette_open {
        return true;
    }
    if event.command == window::GlobalShortcutCommand::ComposerSend {
        // Enter inside the chat composer: the editable focus is the point,
        // and a scan in progress does not block sending a message.
        return !blocking_overlay_open;
    }
    if blocking_overlay_open {
        return false;
    }
    if event.editable_focused && event.command != window::GlobalShortcutCommand::TogglePalette {
        return false;
    }
    !diagnostics_busy
        || !matches!(
            event.command,
            window::GlobalShortcutCommand::QuickScan | window::GlobalShortcutCommand::FullScan
        )
}

pub(crate) fn history_tag_draft_for_selection(
    summaries: &[ScanSummary],
    selected_id: &str,
) -> String {
    summaries
        .iter()
        .find(|summary| summary.id == selected_id)
        .map(|summary| summary.tags.join(", "))
        .unwrap_or_default()
}

pub(crate) fn history_display_label(scan: &ScanSummary) -> &str {
    scan.label
        .as_deref()
        .or_else(|| scan.tags.first().map(String::as_str))
        .unwrap_or("Scan")
}

pub(crate) fn history_label_draft_for_selection(
    summaries: &[ScanSummary],
    selected_id: &str,
) -> String {
    summaries
        .iter()
        .find(|summary| summary.id == selected_id)
        .and_then(|summary| {
            summary
                .label
                .as_deref()
                .or_else(|| summary.tags.first().map(String::as_str))
        })
        .unwrap_or_default()
        .to_string()
}

pub(crate) fn history_scan_matches_filter(scan: &ScanSummary, needle: &str) -> bool {
    needle.is_empty()
        || scan.id.to_ascii_lowercase().contains(needle)
        || scan.computer_name.to_ascii_lowercase().contains(needle)
        || scan
            .label
            .as_deref()
            .is_some_and(|label| label.to_ascii_lowercase().contains(needle))
        || scan
            .tags
            .iter()
            .any(|tag| tag.to_ascii_lowercase().contains(needle))
        || scan
            .timestamp
            .to_iso_string()
            .to_ascii_lowercase()
            .contains(needle)
        // The rows show `2026-07-12 20:25:35 UTC`; typing what is on screen
        // must find the row.
        || scan
            .timestamp
            .format("%Y-%m-%d %H:%M:%S UTC")
            .to_ascii_lowercase()
            .contains(needle)
}

pub(crate) fn history_change_rows(
    comparison: &ComparisonSummary,
) -> Vec<(HistoryChangeKind, &TaskChangeSummary)> {
    comparison
        .new_failures
        .iter()
        .map(|change| (HistoryChangeKind::Regressed, change))
        .chain(
            comparison
                .new_successes
                .iter()
                .map(|change| (HistoryChangeKind::Recovered, change)),
        )
        .chain(
            comparison
                .status_unchanged
                .iter()
                .filter(|change| change.output_changed)
                .map(|change| (HistoryChangeKind::Changed, change)),
        )
        .collect()
}

pub(crate) fn history_comparison_refresh_target(
    previous_latest_id: Option<&str>,
    summaries: &[ScanSummary],
    selected_id: Option<&str>,
) -> Option<String> {
    let latest_id = summaries.first().map(|summary| summary.id.as_str());
    if previous_latest_id == latest_id {
        return None;
    }
    selected_id
        .filter(|selected| summaries.iter().any(|scan| scan.id == *selected))
        .map(str::to_string)
}

pub(crate) fn history_trends_baseline_changed(
    trends_baseline_id: Option<&str>,
    current_baseline_id: Option<&str>,
) -> bool {
    trends_baseline_id != current_baseline_id
}

pub(crate) fn history_trend_badge(
    trends: Option<&[TaskTrend]>,
    task_id: &str,
) -> Option<HistoryTrendBadge> {
    let trend = trends?
        .iter()
        .find(|trend| trend.task_id == task_id && trend.failed >= 2)?;
    Some(HistoryTrendBadge {
        label: format!("{}/{} errors", trend.failed, trend.scans_considered),
        description: format!(
            "This diagnostic had a collection error in {} of the last {} scans",
            trend.failed, trend.scans_considered
        ),
    })
}

pub(crate) fn window_hook_retry_delay(failures: u8) -> Duration {
    let exponent = u32::from(failures.saturating_sub(1).min(5));
    WINDOW_HOOK_RETRY_MIN
        .saturating_mul(1_u32 << exponent)
        .min(WINDOW_HOOK_RETRY_MAX)
}

/// User-facing label for a report format, matching the save-dialog filter
/// names.
#[must_use]
pub(crate) const fn export_format_label(format: ReportFormat) -> &'static str {
    match format {
        ReportFormat::Json => "JSON",
        ReportFormat::Text => "TXT",
        ReportFormat::Html => "HTML",
    }
}

/// Resolve persisted export settings defensively at the action boundary.
///
/// The settings service normalizes legacy, empty, and unsupported values to
/// `text` while loading and saving. Keeping the same fallback here prevents a
/// stale in-memory snapshot from turning an otherwise valid export click into
/// the old "selected export format is not available" dead end.
pub(crate) fn resolved_export_format(value: &str) -> ReportFormat {
    if value.trim().eq_ignore_ascii_case("pdf") {
        // Legacy value: the printable format, never silently plain text.
        return ReportFormat::Html;
    }
    ReportFormat::try_from(value).unwrap_or(ReportFormat::Text)
}

// `write_version_probe_if_requested` / `version_probe_document` moved to
// `fixtures::knobs` (#212): the probe reads the command line and an
// environment variable, so it now lives with the other knobs and is compiled
// out entirely without the `validation` feature.

/// What the shell does about live monitoring after a window-lifecycle change.
pub(crate) enum MonitoringTransition {
    /// The engine resumed since the shell last looked: refresh telemetry (and
    /// the process table when the processes page is showing).
    Resume,
    /// The engine paused while the window is unusable: drop stale loading state.
    PausedWhileUnusable,
    /// Nothing to do.
    None,
}

/// Pure decision for the shell's window-lifecycle monitor handling. The shell
/// refreshes only when the ENGINE resumed (the shell's `monitor.paused` shadow
/// said paused), and treats a pause as visible only while the window cannot
/// show the pages that consume telemetry. 6dc31b9 inlined this; the 2026-09-23
/// audit put the decision back where the repo convention keeps it testable.
pub(crate) fn monitoring_lifecycle_transition(
    engine_paused: bool,
    shell_thought_paused: bool,
    window_usable: bool,
) -> MonitoringTransition {
    if !engine_paused && shell_thought_paused {
        MonitoringTransition::Resume
    } else if engine_paused && !window_usable {
        MonitoringTransition::PausedWhileUnusable
    } else {
        MonitoringTransition::None
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_key_row_says_saving_only_while_its_key_is_being_stored() {
        assert!(key_row_hint(true, true, true).starts_with("Saving"));
        assert!(key_row_hint(false, true, true).starts_with("Saving"));
        assert!(key_row_hint(true, true, false).starts_with("Press Save"));
        assert!(!key_row_hint(true, false, false).contains("Saving"));
        assert!(!key_row_hint(false, true, false).contains("Saving"));
    }

    #[test]
    fn scan_clock_tracks_visibility_without_activating_background_telemetry() {
        let visible = window::WindowLifecycleSnapshot {
            registered: true,
            visible: true,
            focused: false,
            ..Default::default()
        };
        assert!(scan_clock_visible(visible));
        assert!(chat_stream_visible(Page::Ai, AiMode::Assistant, visible));
        assert!(!chat_stream_visible(Page::Ai, AiMode::ScanReport, visible));
        assert!(!chat_stream_visible(
            Page::Diagnostics,
            AiMode::Assistant,
            visible
        ));
        assert!(!window_is_usable(visible));
        assert!(scan_clock_visible(window::WindowLifecycleSnapshot {
            focused: true,
            ..visible
        }));
        assert!(scan_clock_visible(
            window::WindowLifecycleSnapshot::default()
        ));
        for hidden in [
            window::WindowLifecycleSnapshot {
                minimized: true,
                ..visible
            },
            window::WindowLifecycleSnapshot {
                visible: false,
                ..visible
            },
            window::WindowLifecycleSnapshot {
                interrupted: true,
                ..visible
            },
        ] {
            assert!(!scan_clock_visible(hidden));
            assert!(!chat_stream_visible(Page::Ai, AiMode::Assistant, hidden));
        }
    }

    #[test]
    fn bounded_process_view_and_wide_diagnostics_are_never_in_an_unbounded_scroller() {
        // #193: a nested viewer measured at infinite height cannot scroll.
        assert!(page_host_scrolls(Page::Issues, false));
        assert!(page_host_scrolls(Page::Monitor, false));
        assert!(!page_host_scrolls(Page::Processes, false));
        assert!(!page_host_scrolls(Page::Processes, true));
        assert!(page_host_scrolls(Page::Ai, false));
        assert!(page_host_scrolls(Page::History, false));
        assert!(!page_host_scrolls(Page::Diagnostics, false));
        assert!(page_host_scrolls(Page::Diagnostics, true));
    }
    use crate::app::message::SettingsDialogAction;
    use crate::screens::history::view::history_comparison_placeholder;

    #[test]
    fn window_hook_retry_uses_bounded_exponential_backoff() {
        assert_eq!(window_hook_retry_delay(0), Duration::from_millis(100));
        assert_eq!(window_hook_retry_delay(1), Duration::from_millis(100));
        assert_eq!(window_hook_retry_delay(2), Duration::from_millis(200));
        assert_eq!(window_hook_retry_delay(6), Duration::from_millis(3_200));
        assert_eq!(
            window_hook_retry_delay(u8::MAX),
            Duration::from_millis(3_200)
        );
    }

    #[test]
    fn system_theme_follows_observed_window_color_scheme() {
        assert_eq!(
            effective_window_theme(WindowTheme::System, ColorScheme::Light),
            WindowTheme::Light
        );
        assert_eq!(
            effective_window_theme(WindowTheme::System, ColorScheme::Dark),
            WindowTheme::Dark
        );
        assert_eq!(
            effective_window_theme(WindowTheme::Light, ColorScheme::Dark),
            WindowTheme::Light
        );
        assert_eq!(
            effective_window_theme(WindowTheme::Dark, ColorScheme::Light),
            WindowTheme::Dark
        );
    }

    #[test]
    fn navigation_rail_matches_the_shipping_force_collapse_breakpoint() {
        assert!(!navigation_rail_forced_collapsed(1100.1));
        assert!(navigation_rail_forced_collapsed(1100.0));
        assert!(navigation_rail_forced_collapsed(720.0));
    }

    #[test]
    fn the_narrow_shell_layout_covers_the_compact_capture_and_the_minimum_window() {
        assert!(!shell_uses_narrow_layout(1200.0));
        assert!(!shell_uses_narrow_layout(940.0));
        assert!(shell_uses_narrow_layout(939.9));
        assert!(shell_uses_narrow_layout(900.0));
        assert!(shell_uses_narrow_layout(720.0));
    }

    #[test]
    fn the_ai_pill_trims_only_below_the_store_content_query_width() {
        // The 900 px compact captures keep the full pill.
        assert!(!ai_runtime_pill_compact(900.0));
        assert!(!ai_runtime_pill_compact(764.0));
        assert!(ai_runtime_pill_compact(763.9));
        assert!(ai_runtime_pill_compact(720.0));
    }

    #[test]
    fn the_short_shell_layout_matches_the_store_max_height_rule() {
        assert!(!shell_uses_short_layout(800.0));
        assert!(!shell_uses_short_layout(650.0));
        assert!(shell_uses_short_layout(649.9));
        assert!(shell_uses_short_layout(540.0));
    }

    #[test]
    fn the_settings_dialog_keeps_its_footer_inside_every_shipping_window() {
        // Default 1200×800: full width, 92% of the area under the 40 px
        // title bar.
        assert_eq!(settings_dialog_size(1200.0, 800.0), (880.0, 699.0));
        // Wide 1440×1000: capped at the designed 880×810.
        assert_eq!(settings_dialog_size(1440.0, 1000.0), (880.0, 810.0));
        // Minimum 720×540: the panel (460) plus the title bar (40) fits the
        // client height with room to spare, so the footer stays on screen
        // and nothing sits under the drag region.
        assert_eq!(settings_dialog_size(720.0, 540.0), (672.0, 460.0));
        // Below the minimum the floors keep the dialog usable.
        assert_eq!(settings_dialog_size(400.0, 300.0), (360.0, 360.0));
    }

    #[test]
    fn composer_send_is_allowed_only_without_a_blocking_overlay() {
        let event = window::GlobalShortcutEvent {
            command: window::GlobalShortcutCommand::ComposerSend,
            editable_focused: true,
        };
        assert!(global_shortcut_is_allowed(event, false, false, true));
        assert!(!global_shortcut_is_allowed(event, true, false, false));
    }

    #[test]
    fn diagnostics_compact_layout_is_reserved_for_the_true_minimum_width() {
        assert!(!diagnostics_uses_compact_layout(900.0));
        assert!(!diagnostics_uses_compact_layout(840.0));
        assert!(diagnostics_uses_compact_layout(839.9));
        assert!(diagnostics_uses_compact_layout(720.0));
    }

    #[test]
    fn process_rows_match_the_available_table_width_in_every_shell_mode() {
        assert_eq!(process_layout_metrics(720.0, false, true), (true, 618.0));
        assert_eq!(process_layout_metrics(1_200.0, true, true), (true, 934.0));
        assert_eq!(process_layout_metrics(1_200.0, false, true), (false, 798.0));
        assert_eq!(process_layout_metrics(1_440.0, true, true), (false, 874.0));
        assert_eq!(
            process_layout_metrics(1_200.0, false, false),
            (false, 1_098.0)
        );
        assert_eq!(
            process_layout_metrics(1_440.0, true, false),
            (false, 1_174.0)
        );
    }

    #[test]
    fn ai_workspace_never_pushes_the_composer_below_the_minimum_window() {
        assert_eq!(ai_workspace_height(540.0), 380.0);
        assert_eq!(ai_workspace_height(800.0), 640.0);
        assert_eq!(ai_workspace_height(200.0), AI_WORKSPACE_MIN_HEIGHT);
    }

    #[test]
    fn global_shortcut_policy_matches_shipping_overlay_and_editable_guards() {
        use window::{GlobalShortcutCommand as Command, GlobalShortcutEvent as Event};

        let commands = [
            Command::TogglePalette,
            Command::Navigate(1),
            Command::ShowHelp,
            Command::QuickScan,
            Command::FullScan,
        ];
        for command in commands {
            assert!(global_shortcut_is_allowed(
                Event {
                    command,
                    editable_focused: false,
                },
                false,
                false,
                false,
            ));
            assert!(!global_shortcut_is_allowed(
                Event {
                    command,
                    editable_focused: false,
                },
                true,
                false,
                false,
            ));
        }

        assert!(global_shortcut_is_allowed(
            Event {
                command: Command::TogglePalette,
                editable_focused: true,
            },
            false,
            false,
            false,
        ));
        for command in [
            Command::Navigate(2),
            Command::ShowHelp,
            Command::QuickScan,
            Command::FullScan,
        ] {
            assert!(!global_shortcut_is_allowed(
                Event {
                    command,
                    editable_focused: true,
                },
                false,
                false,
                false,
            ));
        }

        for command in [
            Command::PalettePrevious,
            Command::PaletteNext,
            Command::PaletteExecute,
            Command::PaletteClose,
        ] {
            assert!(!global_shortcut_is_allowed(
                Event {
                    command,
                    editable_focused: true,
                },
                false,
                false,
                false,
            ));
            assert!(global_shortcut_is_allowed(
                Event {
                    command,
                    editable_focused: true,
                },
                true,
                true,
                false,
            ));
        }
        assert!(global_shortcut_is_allowed(
            Event {
                command: Command::TogglePalette,
                editable_focused: true,
            },
            true,
            true,
            false,
        ));
    }

    #[test]
    fn active_scan_blocks_only_scan_shortcuts() {
        use window::{GlobalShortcutCommand as Command, GlobalShortcutEvent as Event};

        for command in [Command::QuickScan, Command::FullScan] {
            assert!(!global_shortcut_is_allowed(
                Event {
                    command,
                    editable_focused: false,
                },
                false,
                false,
                true,
            ));
        }
        for command in [
            Command::TogglePalette,
            Command::Navigate(6),
            Command::ShowHelp,
        ] {
            assert!(global_shortcut_is_allowed(
                Event {
                    command,
                    editable_focused: false,
                },
                false,
                false,
                true,
            ));
        }
    }

    #[test]
    fn provider_catalog_requests_use_unsaved_credentials_without_logging_them() {
        let settings = AppSettings::default();
        let mut drafts: [String; ProviderKeyId::ALL.len()] = Default::default();
        assert!(provider_catalog_draft(6, &settings, &drafts).is_err());

        drafts[1] = "  test-anthropic-secret  ".to_string();
        let draft = provider_catalog_draft(6, &settings, &drafts)
            .expect("the draft should be usable")
            .expect("Anthropic has a catalog");
        assert_eq!(draft.api_key.as_deref(), Some("test-anthropic-secret"));
        assert!(!format!("{draft:?}").contains("test-anthropic-secret"));

        // Windows AI has no catalog at all, which is not an error.
        assert_eq!(provider_catalog_draft(0, &settings, &drafts), Ok(None));
    }

    #[test]
    fn provider_setup_helpers_update_only_the_selected_setting() {
        let mut settings = AppSettings::default();
        set_provider_setup_model(6, &mut settings, Some("claude-sonnet-5".to_string()));
        assert_eq!(settings.anthropic_model.as_deref(), Some("claude-sonnet-5"));
        assert!(settings.open_ai_model.is_none());

        let mut edits = wfdiag_native_settings::ProviderKeyDrafts::default();
        edits.edit(
            ProviderKeyId::Anthropic,
            "test-value".into(),
            &mut settings,
            &AppSettings::default(),
        );
        assert!(edits.stage(ProviderKeyId::Anthropic, &mut settings));
        assert!(settings.anthropic_api_key_set);
        assert!(!settings.open_ai_api_key_set);
        edits.remove(ProviderKeyId::Anthropic, &mut settings);
        assert!(!settings.anthropic_api_key_set);
    }

    // `version_probe_document_uses_the_canonical_build_version` moved with the
    // probe itself to `fixtures::knobs` (#212).

    pub(crate) fn provider_status(active_provider: AIProvider) -> AIProviderStatus {
        AIProviderStatus {
            preferred_provider: active_provider,
            openai_available: active_provider == AIProvider::OpenAI,
            openai_api_key_set: active_provider == AIProvider::OpenAI,
            phi_silica_available: active_provider == AIProvider::PhiSilica,
            phi_silica_ready: active_provider == AIProvider::PhiSilica,
            phi_silica_message: None,
            aion_available: active_provider == AIProvider::AionInstruct,
            aion_ready: active_provider == AIProvider::AionInstruct,
            aion_message: None,
            foundry_local_available: active_provider == AIProvider::FoundryLocal,
            foundry_local_endpoint: None,
            active_provider,
            providers: Vec::new(),
        }
    }

    fn selector_row(id: AIProvider, available: bool, configured: bool) -> ProviderInfo {
        ProviderInfo {
            remote_model: false,
            id,
            available,
            configured,
            model: None,
            endpoint: None,
            obstacle: None,
            supports_tools: false,
            supports_streaming: false,
        }
    }

    #[test]
    fn provider_selector_labels_report_each_providers_state() {
        let mut status = provider_status(AIProvider::Ollama);
        status.phi_silica_available = true;
        status.phi_silica_ready = true;
        status.providers = vec![
            selector_row(AIProvider::PhiSilica, true, true),
            selector_row(AIProvider::FoundryLocal, true, true),
            selector_row(AIProvider::Ollama, true, true),
            selector_row(AIProvider::CodexCli, false, true),
            selector_row(AIProvider::ClaudeCode, false, false),
            selector_row(AIProvider::OpenAI, false, true),
            selector_row(AIProvider::Anthropic, false, false),
        ];

        let labels = provider_selector_labels(Some(&status), false, &[]);

        let label = |id| {
            &labels[AI_PROVIDER_IDS
                .iter()
                .position(|candidate| *candidate == id)
                .unwrap()]
        };
        #[cfg(feature = "validation")]
        assert_eq!(
            label("aion_instruct"),
            "Aion Instruct Preview (developer only) — unavailable"
        );
        #[cfg(not(feature = "validation"))]
        assert!(!AI_PROVIDER_IDS.contains(&"aion_instruct"));
        // Even though `status.active_provider` is Ollama (an explicit preference),
        // Auto resolves local-first to Windows AI.
        assert_eq!(label("auto"), "Auto — uses Windows AI");
        assert_eq!(label("phi_silica"), "Windows AI (on device) ✓");
        assert_eq!(label("ollama"), "Ollama (local server) ✓");
        assert_eq!(
            label("codex_cli"),
            "ChatGPT via Codex CLI (subscription) — signed out"
        );
        assert_eq!(
            label("claude_code"),
            "Claude via Claude Code CLI (subscription) — not installed"
        );
        assert_eq!(label("openai"), "OpenAI (cloud) — not reachable");
        assert_eq!(label("anthropic"), "Anthropic Claude (cloud) — not set up");
        // Rows the status did not include say nothing rather than inventing state.
        assert_eq!(label("gemini"), "Google Gemini (cloud)");
    }

    #[test]
    fn provider_selector_labels_without_status_stay_plain_or_checking() {
        let checking = provider_selector_labels(None, true, &[]);
        assert!(checking[0].ends_with("— checking…"));
        assert!(
            checking
                .iter()
                .skip(1)
                .all(|label| label.ends_with("checking") || label.ends_with("checking…"))
        );

        let remote = provider_selector_labels(None, false, &[AIProvider::Ollama]);
        assert!(remote.contains(&"Ollama (remote server or cloud model)".to_string()));
        assert!(remote.contains(&"Foundry Local (local server)".to_string()));
        let plain = provider_selector_labels(None, false, &[]);
        for (label, base) in plain.iter().zip(AI_PROVIDER_LABELS) {
            assert_eq!(label, base);
        }
    }

    #[test]
    fn provider_selector_caption_names_the_auto_resolution_only_for_auto() {
        let mut phi_status = provider_status(AIProvider::OpenAI);
        phi_status.phi_silica_available = true;
        phi_status.phi_silica_ready = true;
        phi_status.providers = vec![
            selector_row(AIProvider::PhiSilica, true, true),
            selector_row(AIProvider::OpenAI, true, true),
        ];
        // Even when OpenAI is currently active, Auto resolves to Windows AI.
        assert_eq!(
            provider_selector_caption("auto", Some(&phi_status), &[]),
            Some("Auto currently resolves to Windows AI (on device).".to_string())
        );

        let mut aion_status = provider_status(AIProvider::AionInstruct);
        aion_status.aion_available = true;
        aion_status.aion_ready = true;
        aion_status.providers = vec![selector_row(AIProvider::AionInstruct, true, true)];
        assert_eq!(
            provider_selector_caption("auto", Some(&aion_status), &[]),
            None
        );

        assert_eq!(
            provider_selector_caption("openai", Some(&phi_status), &[]),
            None
        );
        assert_eq!(provider_selector_caption("auto", None, &[]), None);
    }

    #[test]
    fn onboarding_candidates_propose_only_detected_and_unconnected_providers() {
        let mut status = provider_status(AIProvider::None);
        status.providers = vec![
            selector_row(AIProvider::CodexCli, false, true),
            selector_row(AIProvider::ClaudeCode, false, false),
            selector_row(AIProvider::PhiSilica, true, true),
            selector_row(AIProvider::Ollama, true, true),
            selector_row(AIProvider::OpenAI, false, false),
        ];

        let candidates = onboarding_candidates(Some(&status));

        assert_eq!(candidates.len(), 3);
        assert_eq!(candidates[0].action, OnboardingAction::SignIn("codex_cli"));
        assert_eq!(
            candidates[1].action,
            OnboardingAction::PreferOnDevice("phi_silica")
        );
        assert_eq!(candidates[2].action, OnboardingAction::OpenSettings);

        let mut aion_status = provider_status(AIProvider::None);
        aion_status.providers = vec![
            selector_row(AIProvider::AionInstruct, true, true),
            selector_row(AIProvider::OpenAI, false, false),
        ];
        let aion_candidates = onboarding_candidates(Some(&aion_status));
        assert_eq!(aion_candidates.len(), 0);

        // Without a probe there is nothing to offer but also nothing to say.
        assert_eq!(onboarding_candidates(None).len(), 0);
    }

    #[test]
    fn sign_in_banner_shows_for_an_installed_signed_out_cli_when_nothing_else_is_usable() {
        let requirement = SignInRequirement {
            provider: SubscriptionAuthProvider::Codex,
            obstacle: CliObstacle::NoStoredLogin,
            reason: wfdiag_app::SignInRequiredReason::OnlyCandidate,
        };
        let banner = sign_in_banner(Some(&requirement), None).unwrap();
        assert_eq!(banner.title, "Sign in to ChatGPT to use Codex CLI");
        assert!(banner.body.contains("no stored login"));
        assert_eq!(banner.action, SignInBannerAction::SignIn("codex_cli"));
        assert!(
            sign_in_banner(None, None).is_none(),
            "nothing required, no banner"
        );
    }

    #[test]
    fn sign_in_banner_returns_after_dismissal_when_the_obstacle_changes() {
        let no_login = SignInRequirement {
            provider: SubscriptionAuthProvider::ClaudeCode,
            obstacle: CliObstacle::NoStoredLogin,
            reason: wfdiag_app::SignInRequiredReason::OnlyCandidate,
        };
        assert!(sign_in_banner(Some(&no_login), Some(&no_login)).is_none());
        let signed_out = SignInRequirement {
            obstacle: CliObstacle::SignedOut,
            ..no_login
        };
        let banner = sign_in_banner(Some(&signed_out), Some(&no_login)).unwrap();
        assert_eq!(banner.action, SignInBannerAction::SignIn("claude_code"));
        assert!(banner.body.contains("signed out"));
    }

    #[test]
    fn shim_only_install_offers_the_native_installer_not_sign_in() {
        let shim = SignInRequirement {
            provider: SubscriptionAuthProvider::Codex,
            obstacle: CliObstacle::BatchShimOnly,
            reason: wfdiag_app::SignInRequiredReason::ExplicitPreference,
        };
        let banner = sign_in_banner(Some(&shim), None).unwrap();
        assert_eq!(
            banner.action,
            SignInBannerAction::InstallNative("codex_cli")
        );
        assert_eq!(banner.title, "Install the native Codex CLI");
        let mut row = selector_row(AIProvider::CodexCli, false, true);
        row.obstacle = Some(CliObstacle::BatchShimOnly);
        let status = {
            let mut status = provider_status(AIProvider::None);
            status.providers = vec![row];
            status
        };
        assert_eq!(
            provider_row_suffix(Some(&status), false, "codex_cli"),
            " — npm shim only"
        );
    }

    #[test]
    fn account_row_copy_names_the_obstacle() {
        let account = |state: SubscriptionAuthState, obstacle: Option<CliObstacle>| AccountState {
            status: Some(SubscriptionAuthStatus {
                provider: SubscriptionAuthProvider::Codex,
                state,
                path: Some(std::path::PathBuf::from("C:/tools/codex.exe")),
                obstacle,
            }),
            operation: None,
            error: None,
        };
        let no_login = account(
            SubscriptionAuthState::SignedOut,
            Some(CliObstacle::NoStoredLogin),
        );
        assert_eq!(subscription_account_pill(&no_login), "No stored login");
        assert!(subscription_account_detail(&no_login).ends_with("never signed in on this PC"));
        assert!(subscription_account_offers_sign_in(&no_login));
        let shim = account(
            SubscriptionAuthState::Unknown,
            Some(CliObstacle::BatchShimOnly),
        );
        assert_eq!(subscription_account_pill(&shim), "Native CLI required");
        assert!(!subscription_account_offers_sign_in(&shim));
        let signing_in = AccountState {
            operation: Some(SubscriptionAuthOperation::SignIn),
            ..no_login.clone()
        };
        assert_eq!(
            subscription_account_pill(&signing_in),
            "Sign-in window open"
        );
        assert!(subscription_account_detail(&signing_in).starts_with("A sign-in window opened"));
        assert_eq!(
            subscription_account_pill(&AccountState::default()),
            "Not checked"
        );
    }

    #[test]
    fn a_fresh_profile_skips_automatic_provider_discovery_with_ai_off() {
        let mut settings = AppSettings {
            ai_enabled: false,
            ..AppSettings::default()
        };
        assert!(!onboarding_probe_wanted(&settings));
        settings.ai_enabled = true;
        assert!(onboarding_probe_wanted(&settings));
    }

    #[test]
    fn onboarding_probe_wanted_requires_fresh_auto_and_nothing_configured() {
        let mut settings = AppSettings::default();
        assert!(onboarding_probe_wanted(&settings));

        settings.ai_onboarding_seen = true;
        assert!(!onboarding_probe_wanted(&settings));
        settings.ai_onboarding_seen = false;

        settings.preferred_ai_provider = "openai".to_string();
        assert!(!onboarding_probe_wanted(&settings));
        settings.preferred_ai_provider = "auto".to_string();

        settings.open_ai_api_key_set = true;
        assert!(!onboarding_probe_wanted(&settings));
        settings.open_ai_api_key_set = false;

        settings.ollama_endpoint = Some("http://127.0.0.1:11434".to_string());
        assert!(!onboarding_probe_wanted(&settings));
        settings.ollama_endpoint = None;

        settings.codex_cli_path = Some("codex".to_string());
        assert!(!onboarding_probe_wanted(&settings));
    }

    #[test]
    fn configured_provider_setup_seeding_matches_shipping_precedence() {
        let mut settings = AppSettings::default();
        assert_eq!(configured_provider_setup_index(&settings), 5);

        settings.anthropic_api_key_set = true;
        assert_eq!(configured_provider_setup_index(&settings), 6);

        settings.custom_endpoint = Some("https://example.invalid/v1".to_string());
        assert_eq!(configured_provider_setup_index(&settings), 9);

        settings.preferred_ai_provider = "deepseek".to_string();
        assert_eq!(configured_provider_setup_index(&settings), 8);
    }

    #[test]
    fn every_explicit_provider_maps_to_its_setup_pane() {
        for (index, provider) in PROVIDER_SETUP_PROVIDERS.into_iter().enumerate() {
            assert_eq!(provider_setup_index_for_provider(provider), Some(index));
        }
        assert_eq!(
            provider_setup_index_for_provider(AIProvider::AionInstruct),
            Some(0)
        );
        let settings = AppSettings {
            preferred_ai_provider: "aion_instruct".to_string(),
            ..AppSettings::default()
        };
        assert_eq!(configured_provider_setup_index(&settings), 0);
        assert!(
            provider_catalog_draft(0, &settings, &Default::default())
                .unwrap()
                .is_none()
        );
        assert_eq!(provider_setup_index_for_provider(AIProvider::None), None);
    }

    #[test]
    fn settings_dialog_epoch_rejects_closed_and_reopened_dialog_callbacks() {
        assert!(settings_dialog_callback_is_current(true, 7, 7));
        assert!(!settings_dialog_callback_is_current(false, 7, 7));
        assert!(!settings_dialog_callback_is_current(true, 8, 7));
        assert!(SettingsDialogAction::AutoSaveChanged(false).changes_draft());
        assert!(!SettingsDialogAction::ThemeSelectionChanged(None).changes_draft());
        assert!(!SettingsDialogAction::Save.changes_draft());
    }

    #[test]
    fn about_dialog_epoch_rejects_closed_and_reopened_action_callbacks() {
        assert!(about_dialog_callback_is_current(true, 11, 11));
        assert!(!about_dialog_callback_is_current(false, 11, 11));
        assert!(!about_dialog_callback_is_current(true, 12, 11));
    }

    #[test]
    fn update_notice_hover_pause_preserves_only_unelapsed_time() {
        assert_eq!(
            update_notice_remaining_after_elapsed(
                Duration::from_secs(5),
                Duration::from_millis(1_250)
            ),
            Duration::from_millis(3_750)
        );
        assert_eq!(
            update_notice_remaining_after_elapsed(Duration::from_secs(5), Duration::from_secs(6)),
            Duration::ZERO
        );
    }

    #[test]
    fn update_notice_rejects_old_timer_messages_after_resume_or_replacement() {
        // Hover-pause cancels generation 3; immediate resume starts generation
        // 4 in the same notice epoch. The late cancellation cannot clear it.
        assert!(!update_notice_timer_callback_is_current(true, 7, 4, 7, 3));
        assert!(update_notice_timer_callback_is_current(true, 7, 4, 7, 4));

        // A new update notice advances the epoch as well, so every completion
        // from the replaced notice is stale even if a generation wrapped.
        assert!(!update_notice_timer_callback_is_current(true, 8, 1, 7, 1));
        assert!(!update_notice_timer_callback_is_current(false, 8, 1, 8, 1));
    }

    #[test]
    fn machine_identity_accessibility_exposes_native_architecture_and_errors() {
        let architecture = ArchitectureSnapshot {
            process_architecture: 9,
            process_architecture_name: "x64".to_string(),
            native_architecture: 12,
            native_architecture_name: "ARM64".to_string(),
            is_emulated: true,
            page_size: 4096,
            processor_count: 12,
            emulation_status: "x64 app running on ARM64 hardware".to_string(),
        };
        assert_eq!(
            machine_card_accessibility_name(
                // Same identity as the Store 2.5.8 fixture
                // (`fixtures::visual::fixture_258_system_info`); pinned inline
                // so this accessibility contract holds in every feature shape.
                &wfdiag_native_system::SystemInfo {
                    computer_name: "ANDROMEDA".to_string(),
                    os_version: "Windows 11 Professional (25H2)".to_string(),
                    is_admin: false,
                },
                Some(&architecture),
                Some("architecture probe degraded"),
            ),
            "Computer ANDROMEDA, Windows 11 Professional (25H2), Standard user, x64 app running on ARM64 hardware, system information warning: architecture probe degraded"
        );
        assert_eq!(privilege_label(true), "Administrator");
    }

    #[test]
    fn export_action_falls_back_to_text_for_stale_or_unsupported_settings() {
        assert_eq!(resolved_export_format("text"), ReportFormat::Text);
        assert_eq!(resolved_export_format("json"), ReportFormat::Json);
        assert_eq!(resolved_export_format("html"), ReportFormat::Html);
        assert_eq!(resolved_export_format(""), ReportFormat::Text);
        assert_eq!(resolved_export_format("pdf"), ReportFormat::Html);
    }

    #[test]
    fn latest_history_scan_never_reports_a_pending_comparison() {
        assert_eq!(
            history_comparison_placeholder(Some("latest"), Some("latest"), false, None),
            "The latest scan is the comparison baseline. Select an earlier scan to compare."
        );
        assert_eq!(
            history_comparison_placeholder(Some("older"), Some("latest"), true, None),
            "Loading comparison…"
        );
        assert_eq!(
            history_comparison_placeholder(Some("older"), Some("latest"), false, None),
            "Comparison is unavailable. Select the scan again to retry."
        );
    }

    #[test]
    fn selecting_history_reseeds_the_editable_tag_draft() {
        let summary = ScanSummary {
            id: "scan-2".to_string(),
            timestamp: wfdiag_native_history::Timestamp { secs: 0 },
            computer_name: "TEST-PC".to_string(),
            task_count: 2,
            success_count: 2,
            failure_count: 0,
            duration_ms: 42,
            label: None,
            tags: vec!["Quick Scan".to_string(), "before-update".to_string()],
        };

        assert_eq!(
            history_tag_draft_for_selection(&[summary], "scan-2"),
            "Quick Scan, before-update"
        );
        assert_eq!(history_tag_draft_for_selection(&[], "missing"), "");
    }

    #[test]
    fn history_label_display_draft_and_filter_use_the_first_tag_fallback() {
        let mut summary = ScanSummary {
            id: "scan-2".to_string(),
            timestamp: wfdiag_native_history::Timestamp { secs: 0 },
            computer_name: "TEST-PC".to_string(),
            task_count: 2,
            success_count: 2,
            failure_count: 0,
            duration_ms: 42,
            label: None,
            tags: vec!["Quick Scan".to_string(), "before-update".to_string()],
        };

        assert_eq!(history_display_label(&summary), "Quick Scan");
        assert_eq!(
            history_label_draft_for_selection(&[summary.clone()], "scan-2"),
            "Quick Scan"
        );
        assert!(history_scan_matches_filter(&summary, "before-update"));
        assert!(history_scan_matches_filter(&summary, "test-pc"));
        assert!(!history_scan_matches_filter(&summary, "after-update"));

        summary.label = Some("Baseline".to_string());
        assert_eq!(history_display_label(&summary), "Baseline");
        assert!(history_scan_matches_filter(&summary, "baseline"));
        assert!(history_scan_matches_filter(&summary, "quick scan"));

        summary.label = None;
        summary.tags.clear();
        assert_eq!(history_display_label(&summary), "Scan");
        assert_eq!(history_label_draft_for_selection(&[summary], "scan-2"), "");
    }

    #[test]
    fn history_filter_matches_the_timestamp_as_displayed() {
        let scan = ScanSummary {
            id: "scan-1".to_string(),
            timestamp: wfdiag_native_history::Timestamp {
                secs: 86_400 + 3_661,
            },
            computer_name: "TEST-PC".to_string(),
            task_count: 1,
            success_count: 1,
            failure_count: 0,
            duration_ms: 1,
            label: None,
            tags: Vec::new(),
        };
        assert!(history_scan_matches_filter(&scan, "1970-01-02 01:01:01"));
        assert!(history_scan_matches_filter(&scan, "01:01:01 utc"));
        assert!(!history_scan_matches_filter(&scan, "1970-01-03 01:01:01"));
    }

    #[test]
    fn history_comparison_stacks_until_the_label_column_has_room() {
        // 420 px pane, 460 px of fixed columns, 120 px minimum label.
        let stacks = |width: f64, expanded: bool| {
            history_stacks_comparison(width, expanded, 420.0, 460.0, 120.0)
        };
        assert!(stacks(720.0, false));
        assert!(stacks(939.0, false));
        // Just above the narrow breakpoint the label column would be ~0 px.
        assert!(stacks(940.0, false));
        assert!(stacks(1_061.0, false));
        assert!(!stacks(1_062.0, false));
        // The expanded rail takes 164 px more.
        assert!(stacks(1_225.0, true));
        assert!(!stacks(1_226.0, true));
    }

    #[test]
    fn history_comparison_rows_include_regressions_recoveries_and_output_changes() {
        let summary = |id: &str| ScanSummary {
            id: id.to_string(),
            timestamp: wfdiag_native_history::Timestamp { secs: 0 },
            computer_name: "TEST-PC".to_string(),
            task_count: 3,
            success_count: 2,
            failure_count: 1,
            duration_ms: 42,
            label: None,
            tags: Vec::new(),
        };
        let change = |task_id: &str, output_changed: bool| TaskChangeSummary {
            task_id: task_id.to_string(),
            task_name: task_id.to_string(),
            category: "System".to_string(),
            current_success: true,
            previous_success: true,
            output_changed,
            changed_fields: None,
        };
        let comparison = ComparisonSummary {
            readings: vec![],
            current_scan: summary("latest"),
            previous_scan: summary("older"),
            total_changes: 3,
            new_failures: vec![change("regressed", true)],
            new_successes: vec![change("recovered", true)],
            status_unchanged: vec![change("unchanged", false), change("changed", true)],
        };

        assert_eq!(
            history_change_rows(&comparison)
                .into_iter()
                .map(|(kind, change)| (kind, change.task_id.as_str()))
                .collect::<Vec<_>>(),
            [
                (HistoryChangeKind::Regressed, "regressed"),
                (HistoryChangeKind::Recovered, "recovered"),
                (HistoryChangeKind::Changed, "changed"),
            ]
        );
    }

    #[test]
    fn history_refresh_rebases_only_a_preserved_selection_when_latest_changes() {
        let summary = |id: &str| ScanSummary {
            id: id.to_string(),
            timestamp: wfdiag_native_history::Timestamp { secs: 0 },
            computer_name: "TEST-PC".to_string(),
            task_count: 1,
            success_count: 1,
            failure_count: 0,
            duration_ms: 1,
            label: None,
            tags: Vec::new(),
        };
        let scans = vec![summary("new-latest"), summary("selected")];

        assert_eq!(
            history_comparison_refresh_target(Some("old-latest"), &scans, Some("selected")),
            Some("selected".to_string())
        );
        assert_eq!(
            history_comparison_refresh_target(Some("new-latest"), &scans, Some("selected")),
            None
        );
        assert_eq!(
            history_comparison_refresh_target(Some("old-latest"), &scans, Some("missing")),
            None
        );
    }

    #[test]
    fn history_trend_refresh_tracks_the_current_baseline_identity() {
        assert!(!history_trends_baseline_changed(None, None));
        assert!(history_trends_baseline_changed(None, Some("latest")));
        assert!(!history_trends_baseline_changed(
            Some("latest"),
            Some("latest")
        ));
        assert!(history_trends_baseline_changed(
            Some("old-latest"),
            Some("new-latest")
        ));
        assert!(history_trends_baseline_changed(Some("latest"), None));
    }

    #[test]
    fn history_trend_badge_matches_react_threshold_and_task_lookup() {
        let one_failure = [TaskTrend {
            task_id: "os_info".to_string(),
            failed: 1,
            seen_in: 10,
            scans_considered: 10,
        }];
        assert_eq!(history_trend_badge(Some(&one_failure), "os_info"), None);

        let recurring = [
            TaskTrend {
                task_id: "other".to_string(),
                failed: 9,
                seen_in: 10,
                scans_considered: 10,
            },
            TaskTrend {
                task_id: "os_info".to_string(),
                failed: 2,
                seen_in: 7,
                scans_considered: 10,
            },
        ];
        assert_eq!(
            history_trend_badge(Some(&recurring), "os_info"),
            Some(HistoryTrendBadge {
                label: "2/10 errors".to_string(),
                description: "This diagnostic had a collection error in 2 of the last 10 scans"
                    .to_string(),
            })
        );
        assert_eq!(history_trend_badge(Some(&recurring), "missing"), None);
        assert_eq!(history_trend_badge(None, "os_info"), None);
    }

    #[test]
    fn scan_status_text_distinguishes_running_stopping_and_complete() {
        assert_eq!(
            scan_progress_text("Quick Scan", false, 3, 17, "TPM"),
            "Quick Scan · 3 of 17 finished · TPM"
        );
        assert_eq!(
            scan_progress_text("Quick Scan", true, 3, 17, "TPM"),
            "Stopping Quick Scan · TPM"
        );
        assert_eq!(
            scan_result_text("Full Scan", true, 4, 17, 1),
            "Full Scan · 4 of 17 finished · 1 error"
        );
        assert_eq!(
            scan_result_text("Full Scan", false, 17, 17, 1),
            "Full Scan complete · 16 collected · 1 error"
        );
    }

    #[test]
    fn a_failed_history_save_never_hides_a_completed_scan() {
        assert_eq!(
            scan_complete_text("Quick Scan", 17, 0, false),
            "Quick Scan complete · 17 collected · 0 errors"
        );
        let failed = scan_complete_text("Quick Scan", 17, 0, true);
        assert!(failed.starts_with("Quick Scan complete · 17 collected · 0 errors"));
        assert!(failed.ends_with("· history not saved"));
    }

    #[test]
    fn provider_wire_ids_round_trip_and_unknown_ids_are_none() {
        for provider in [
            AIProvider::OpenAI,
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
        ] {
            assert_eq!(provider_from_wire(&provider.to_string()), provider);
        }
        assert_eq!(provider_from_wire("open_a_i"), AIProvider::None);
        assert_eq!(provider_from_wire(""), AIProvider::None);

        assert_eq!(
            subscription_provider_from_wire(&AIProvider::CodexCli.to_string()),
            Some(SubscriptionAuthProvider::Codex)
        );
        assert_eq!(
            subscription_provider_from_wire(&AIProvider::ClaudeCode.to_string()),
            Some(SubscriptionAuthProvider::ClaudeCode)
        );
        assert_eq!(
            subscription_provider_from_wire(&AIProvider::OpenAI.to_string()),
            None
        );
    }

    #[test]
    fn a_refusal_shows_the_engines_own_wording_not_the_enum_name() {
        use wfdiag_app::{RejectReason, WorkerKind};
        assert_eq!(
            rejection_text(&RejectReason::NotReady {
                detail: "Enable AI insights in Settings before sending".to_string(),
            }),
            "Enable AI insights in Settings before sending"
        );
        assert_eq!(
            rejection_text(&RejectReason::Busy {
                detail: "a chat turn is already streaming".to_string(),
            }),
            "a chat turn is already streaming"
        );
        assert_eq!(
            rejection_text(&RejectReason::WorkerUnavailable {
                worker: WorkerKind::History,
                detail: "native history is unavailable".to_string(),
            }),
            "native history is unavailable"
        );
        // A structural refusal has no user-facing detail of its own, so the
        // enum's prose is the message.
        assert_eq!(
            rejection_text(&RejectReason::IdentityExhausted),
            RejectReason::IdentityExhausted.to_string()
        );
        assert_eq!(
            worker_timeout_text("history"),
            "The history worker did not answer in time · try again"
        );
    }
    #[test]
    fn monitoring_resumes_only_on_an_engine_resume_and_pauses_only_when_unusable() {
        use MonitoringTransition::{None as NoTransition, PausedWhileUnusable, Resume};
        // The engine resumed while the shell thought it was paused: refresh.
        assert!(matches!(
            monitoring_lifecycle_transition(false, true, true),
            Resume
        ));
        // The engine was already running: nothing to do, whatever the shadow.
        assert!(matches!(
            monitoring_lifecycle_transition(false, false, true),
            NoTransition
        ));
        assert!(matches!(
            monitoring_lifecycle_transition(false, false, false),
            NoTransition
        ));
        // A pause is acted on only while the window cannot show telemetry.
        assert!(matches!(
            monitoring_lifecycle_transition(true, false, false),
            PausedWhileUnusable
        ));
        assert!(matches!(
            monitoring_lifecycle_transition(true, true, false),
            PausedWhileUnusable
        ));
        // Paused but the window is usable: the user did that on purpose.
        assert!(matches!(
            monitoring_lifecycle_transition(true, true, true),
            NoTransition
        ));
        assert!(matches!(
            monitoring_lifecycle_transition(true, false, true),
            NoTransition
        ));
    }
}
