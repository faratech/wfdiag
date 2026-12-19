//! UI-framework-neutral AI provider status, routing, and management.
//!
//! This crate owns the wire contracts and composition service used by the
//! shipping Tauri shell and prepared for the native `WinUI` shell. It includes
//! concrete Foundry, subscription CLI, Ollama, and custom-endpoint probes;
//! settings, identity, and Phi inputs remain explicit interfaces. Neither
//! Reactor nor this crate depends on Tauri, `WebView2`, or Phi activation.

#![allow(clippy::missing_errors_doc)]

use serde::{Deserialize, Serialize};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::thread::JoinHandle;
use tokio::sync::{mpsc, oneshot};

mod cache;
mod catalog_service;
mod compat;
mod composition;
mod credential_store;
mod fallback;
mod local_probes;
mod model_catalog;
mod network;
mod provider_config;
mod subscription_spec;

pub use cache::{ProviderCacheControl, SharedAiCache};
/// The starting point for every HTTP client the AI crates keep for longer
/// than one request: it keeps no idle connections.
///
/// A kept-alive connection is driven by a task on the runtime that opened
/// it. Each AI worker has its own runtime and runs it only while it handles
/// a command, so a request from another worker that was handed such a
/// connection (a chat turn to the local server a status check had just
/// probed, a fix plan after an analysis) waited on a task nobody was running
/// until it timed out.
pub fn http_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().pool_max_idle_per_host(0)
}

/// Shared HTTP client reused across provider probes, model catalogs, and AI
/// transports so the TLS configuration is not rebuilt on every request.
#[must_use]
pub fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        http_client_builder()
            .build()
            // The same fallback `Client::new` has: only a broken TLS backend
            // can fail here, and then every request reports it.
            .unwrap_or_default()
    })
}

pub use catalog_service::{
    ANTHROPIC_DEFAULT_MODEL, DEEPSEEK_DEFAULT_MODEL, FOUNDRY_DEFAULT_MODEL, ModelCatalog,
    ModelCatalogRequest, ModelCatalogService, OPENAI_DEFAULT_MODEL, SubscriptionModelCatalogSource,
    parse_model_catalog_provider,
};
pub use compat::{
    CompatConfigPorts, ProviderKeySource, ServerTargets, SettingsProviderKeySource,
    SubscriptionConfigPorts, compat_caps, provider_config_fingerprint, resolve_compat_config,
    resolve_subscription_config, sanitize_subscription_model,
};
pub use composition::{
    CustomEndpointSource, FoundryEndpointSource, OllamaSource, PackageIdentitySource,
    PhiStatusSnapshot, PhiStatusSource, ProviderConfigurationSnapshot, ProviderConfigurationSource,
    ProviderManagementService, ProviderPreferenceSettingsValidator, ProviderProbeBundle,
    ProviderSelectionState, SettingsServiceProviderConfigurationSource, SubscriptionCli,
    SubscriptionCliStatusSource,
};
pub use credential_store::{
    CredentialEnv, CredentialStore, CredentialStoreKind, CredentialStoreProbe, FileFact,
    HostCredentialStoreProbe, VENDOR_CONFIG_ENV_VARS, classify_file,
    claude_settings_use_key_helper, codex_config_uses_keyring, credential_store_file,
    detect_credential_store, file_fact, vendor_config_env_vars,
};
pub use fallback::{
    AUTO_FALLBACK_ORDER, FallbackCandidate, ProviderTrustZone, crosses_local_to_cloud,
    next_auto_route, next_fallback_candidate, provider_fallback_plan, provider_trust_zone,
    route_provider, wide_workload_provider,
};
pub use local_probes::{
    FoundryCliEndpointSource, ProcessSubscriptionCliStatusSource, SUBSCRIPTION_OVERRIDE_ENV_VARS,
    extract_http_base, foundry_service_is_healthy, is_batch_shim, valid_foundry_status_body,
};
pub use model_catalog::{
    GEMINI_API_BASE, GEMINI_DEFAULT_MODEL, ModelCatalogEntry, ModelCatalogMetadata,
    best_gemini_catalog_default, list_gemini_models, resolve_gemini_default_model,
    resolve_gemini_model,
};
pub use network::{
    OLLAMA_DEFAULT_ENDPOINT, OllamaTarget, ReqwestOllamaSource, TcpCustomEndpointSource,
    discover_ollama_endpoint, is_loopback_endpoint, list_ollama_models, normalize_base_url,
    ollama_cloud_model, ollama_model_supports_tools, parse_ollama_capabilities, parse_ollama_tags,
    probe_http_endpoint, probe_http_endpoint_async, resolve_ollama_model,
};
pub use provider_config::{ResolvedProviderConfig, resolve_chatgpt_config};
pub use subscription_spec::{
    CLAUDE_CODE_SPEC, CODEX_CLI_SPEC, StatusVerdict, SubscriptionCliSpec, parse_status_output,
    subscription_cli_spec,
};

/// Exact provider identifiers exposed to every UI shell.
///
/// Wire strings are pinned explicitly. Serde's snake-case conversion turns
/// `OpenAI` into `open_a_i`, which is not the established frontend contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AIProvider {
    #[default]
    #[serde(rename = "none")]
    None,
    #[serde(rename = "chatgpt")]
    ChatGPT,
    #[serde(rename = "openai", alias = "open_a_i")]
    OpenAI,
    #[serde(rename = "aion_instruct", alias = "aion")]
    AionInstruct,
    #[serde(rename = "phi_silica")]
    PhiSilica,
    #[serde(rename = "foundry_local")]
    FoundryLocal,
    #[serde(rename = "ollama")]
    Ollama,
    #[serde(rename = "custom_openai")]
    CustomOpenAI,
    #[serde(rename = "codex_cli")]
    CodexCli,
    #[serde(rename = "claude_code")]
    ClaudeCode,
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "gemini")]
    Gemini,
    #[serde(rename = "deepseek")]
    DeepSeek,
}

impl fmt::Display for AIProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::None => "none",
            Self::ChatGPT => "chatgpt",
            Self::OpenAI => "openai",
            Self::AionInstruct => "aion_instruct",
            Self::PhiSilica => "phi_silica",
            Self::FoundryLocal => "foundry_local",
            Self::Ollama => "ollama",
            Self::CustomOpenAI => "custom_openai",
            Self::CodexCli => "codex_cli",
            Self::ClaudeCode => "claude_code",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::DeepSeek => "deepseek",
        })
    }
}

/// User-selected provider routing policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AIProviderPreference {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "chatgpt")]
    ChatGPT,
    #[serde(rename = "openai", alias = "open_a_i")]
    OpenAI,
    #[serde(rename = "aion_instruct", alias = "aion")]
    AionInstruct,
    #[serde(rename = "phi_silica")]
    PhiSilica,
    #[serde(rename = "foundry_local")]
    FoundryLocal,
    #[serde(rename = "ollama")]
    Ollama,
    #[serde(rename = "custom_openai")]
    CustomOpenAI,
    #[serde(rename = "codex_cli")]
    CodexCli,
    #[serde(rename = "claude_code")]
    ClaudeCode,
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "gemini")]
    Gemini,
    #[serde(rename = "deepseek")]
    DeepSeek,
}

/// Explicit on-device selection is valid only for an identified Store process.
pub const PHI_SILICA_STORE_REQUIRED: &str = "On-device AI requires the Microsoft Store version of this app (registered package identity with the systemAIModels capability). Select Auto or another available provider in this build.";

/// The standalone SDK is restricted to developer validation builds. Its
/// legacy wire identifiers must remain recognizable in every build.
pub const PREVIEW_ENABLED: bool = cfg!(feature = "validation");
pub const PREVIEW_DISABLED: &str = "This profile selected a developer preview. Choose Windows AI (on device) or another provider in Settings to continue.";

#[must_use]
pub fn retired_preview(preference: &str) -> bool {
    !PREVIEW_ENABLED && parse_provider_preference(preference) == AIProviderPreference::AionInstruct
}

/// Parse the historical provider aliases accepted by Settings and IPC.
/// Unknown values intentionally retain the established Auto fallback.
#[must_use]
pub fn parse_provider_preference(preference: &str) -> AIProviderPreference {
    match preference.trim().to_ascii_lowercase().as_str() {
        "chatgpt" => AIProviderPreference::ChatGPT,
        "openai" => AIProviderPreference::OpenAI,
        "aion" | "aion_instruct" | "aioninstruct" => AIProviderPreference::AionInstruct,
        "phi_silica" | "phisilica" | "on_device" | "ondevice" | "npu" => {
            AIProviderPreference::PhiSilica
        }
        "foundry_local" | "foundrylocal" => AIProviderPreference::FoundryLocal,
        "ollama" => AIProviderPreference::Ollama,
        "custom_openai" | "custom" => AIProviderPreference::CustomOpenAI,
        "codex_cli" | "codexcli" | "codex" => AIProviderPreference::CodexCli,
        "claude_code" | "claudecode" | "claude" => AIProviderPreference::ClaudeCode,
        "anthropic" => AIProviderPreference::Anthropic,
        "gemini" => AIProviderPreference::Gemini,
        "deepseek" => AIProviderPreference::DeepSeek,
        _ => AIProviderPreference::Auto,
    }
}

/// Reject an explicit on-device preference for an unpackaged process.
pub fn validate_provider_preference(
    preference: AIProviderPreference,
    has_package_identity: bool,
) -> Result<AIProviderPreference, String> {
    if preference == AIProviderPreference::AionInstruct && !PREVIEW_ENABLED {
        return Err(PREVIEW_DISABLED.into());
    }
    if (preference == AIProviderPreference::PhiSilica
        || preference == AIProviderPreference::AionInstruct)
        && !has_package_identity
    {
        return Err(PHI_SILICA_STORE_REQUIRED.to_string());
    }
    Ok(preference)
}

/// Parse and validate one provider preference.
pub fn parse_and_validate_provider_preference(
    preference: &str,
    has_package_identity: bool,
) -> Result<AIProviderPreference, String> {
    validate_provider_preference(parse_provider_preference(preference), has_package_identity)
}

/// A saved explicit choice never grants permission to switch to Auto.
/// A missing identity, retired preview, or unavailable model blocks use.
#[must_use]
pub fn provider_preference_for_runtime(
    preference: &str,
    _has_package_identity: bool,
) -> AIProviderPreference {
    parse_provider_preference(preference)
}

/// Provider capabilities and context budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ProviderCaps {
    pub supports_tools: bool,
    pub supports_streaming: bool,
    pub context_budget_chars: usize,
}

/// Single source of truth for provider capabilities.
#[must_use]
pub const fn capabilities(provider: AIProvider) -> ProviderCaps {
    match provider {
        AIProvider::None => ProviderCaps {
            supports_tools: false,
            supports_streaming: false,
            context_budget_chars: 0,
        },
        AIProvider::AionInstruct | AIProvider::FoundryLocal => ProviderCaps {
            supports_tools: false,
            supports_streaming: true,
            context_budget_chars: 12_000,
        },
        AIProvider::PhiSilica => ProviderCaps {
            supports_tools: false,
            supports_streaming: true,
            context_budget_chars: 2_500,
        },
        AIProvider::Ollama => ProviderCaps {
            supports_tools: true,
            supports_streaming: true,
            context_budget_chars: 12_000,
        },
        AIProvider::CustomOpenAI => ProviderCaps {
            supports_tools: true,
            supports_streaming: true,
            context_budget_chars: 24_000,
        },
        AIProvider::CodexCli => ProviderCaps {
            supports_tools: false,
            supports_streaming: false,
            context_budget_chars: 24_000,
        },
        AIProvider::ClaudeCode => ProviderCaps {
            supports_tools: false,
            supports_streaming: true,
            context_budget_chars: 24_000,
        },
        AIProvider::ChatGPT
        | AIProvider::OpenAI
        | AIProvider::Anthropic
        | AIProvider::Gemini
        | AIProvider::DeepSeek => ProviderCaps {
            supports_tools: true,
            supports_streaming: true,
            context_budget_chars: 48_000,
        },
    }
}

/// Snapshot of which providers can serve a request right now.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProviderAvailability {
    pub targets: ServerTargets,
    pub chatgpt: bool,
    /// A connected account stops Auto at its cloud billing boundary, even while paused.
    pub chatgpt_connected: bool,
    pub aion: bool,
    pub phi: bool,
    pub foundry: bool,
    pub ollama: bool,
    pub custom: bool,
    pub codex: bool,
    pub claude: bool,
    pub openai: bool,
    pub anthropic: bool,
    pub gemini: bool,
    pub deepseek: bool,
}

/// Per-provider row used by Settings badges and provider pickers.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInfo {
    pub id: AIProvider,
    pub available: bool,
    pub configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// The server routes this model off the device, even via loopback.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote_model: bool,
    /// For the subscription CLIs: why an installed CLI is not usable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obstacle: Option<CliObstacle>,
    pub supports_tools: bool,
    pub supports_streaming: bool,
}

/// Why an installed subscription CLI is not usable right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliObstacle {
    /// The vendor's credential cache does not exist: never signed in here.
    NoStoredLogin,
    /// The vendor's status command says signed out.
    SignedOut,
    /// Only an npm script shim (`.cmd`/`.bat`) was found; it cannot be run.
    BatchShimOnly,
    /// The status command failed or timed out without saying signed out.
    StatusUnclear,
}

impl CliObstacle {
    /// A short phrase for status lines: "… is installed but {summary}".
    #[must_use]
    pub const fn summary(self) -> &'static str {
        match self {
            Self::NoStoredLogin => "has no stored login",
            Self::SignedOut => "is signed out",
            Self::BatchShimOnly => "is only the npm script shim, which WFDiag cannot run",
            Self::StatusUnclear => "could not confirm its account status",
        }
    }

    /// Whether signing in is the fix (as opposed to installing the native CLI
    /// or checking again).
    #[must_use]
    pub const fn needs_sign_in(self) -> bool {
        matches!(
            self,
            Self::NoStoredLogin | Self::SignedOut | Self::StatusUnclear
        )
    }
}

/// Exact `ai_get_status` wire contract.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AIProviderStatus {
    pub preferred_provider: AIProvider,
    pub openai_available: bool,
    pub openai_api_key_set: bool,
    pub phi_silica_available: bool,
    pub phi_silica_ready: bool,
    pub phi_silica_message: Option<String>,
    #[serde(default)]
    pub aion_available: bool,
    #[serde(default)]
    pub aion_ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aion_message: Option<String>,
    #[serde(default)]
    pub foundry_local_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foundry_local_endpoint: Option<String>,
    pub active_provider: AIProvider,
    #[serde(default)]
    pub providers: Vec<ProviderInfo>,
}

impl AIProviderStatus {
    /// A named retail model comes from the actual Windows runtime. A blank
    /// row or an unavailable provider cannot identify a model.
    #[must_use]
    pub fn windows_model(&self) -> Option<&str> {
        if !self.phi_silica_ready {
            return None;
        }
        self.providers
            .iter()
            .find(|p| p.id == AIProvider::PhiSilica)
            .and_then(|row| row.model.as_deref())
            .filter(|s| !s.trim().is_empty())
    }

    /// Project the public status rows back into the pure routing snapshot.
    ///
    /// Current status payloads always contain every provider row, and those
    /// rows are authoritative. The three legacy top-level flags
    /// (`phi_silica_ready`, `foundry_local_available`, `openai_available`)
    /// exist only for payloads serialized before `providers` was introduced:
    /// such a payload deserializes with an empty row list, so those three
    /// providers still route from their flags. No legacy flag exists for the
    /// other providers, so a row-less payload deliberately routes them as
    /// unavailable rather than inventing availability.
    #[must_use]
    pub fn availability(&self) -> ProviderAvailability {
        if self.providers.is_empty() {
            // Pre-`providers` wire payload: bridge from the legacy flags.
            return ProviderAvailability {
                aion: PREVIEW_ENABLED && self.aion_ready,
                phi: self.phi_silica_ready,
                foundry: self.foundry_local_available,
                openai: self.openai_available,
                ..ProviderAvailability::default()
            };
        }
        let row_available = |provider| {
            self.providers
                .iter()
                .find(|info| info.id == provider)
                .is_some_and(|info| info.available)
        };
        ProviderAvailability {
            targets: ServerTargets::capture(&self.providers),
            chatgpt: row_available(AIProvider::ChatGPT),
            chatgpt_connected: self
                .providers
                .iter()
                .any(|p| p.id == AIProvider::ChatGPT && p.configured),
            aion: PREVIEW_ENABLED && row_available(AIProvider::AionInstruct),
            phi: row_available(AIProvider::PhiSilica),
            foundry: row_available(AIProvider::FoundryLocal),
            ollama: row_available(AIProvider::Ollama),
            custom: row_available(AIProvider::CustomOpenAI),
            codex: row_available(AIProvider::CodexCli),
            claude: row_available(AIProvider::ClaudeCode),
            openai: row_available(AIProvider::OpenAI),
            anthropic: row_available(AIProvider::Anthropic),
            gemini: row_available(AIProvider::Gemini),
            deepseek: row_available(AIProvider::DeepSeek),
        }
    }
}

/// Minimal CLI-probe projection needed by provider status.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliProbeSnapshot {
    pub usable: bool,
    pub installed: bool,
    pub path: Option<String>,
    /// Why an installed CLI is not usable; `None` when usable or absent.
    pub obstacle: Option<CliObstacle>,
}

/// Results of all provider probes used by a status refresh.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderProbeSnapshot {
    pub chatgpt_ready: bool,
    pub chatgpt_connected: bool,
    pub chatgpt_model: Option<String>,
    pub openai_available: bool,
    pub aion_available: bool,
    pub aion_ready: bool,
    pub aion_message: Option<String>,
    pub phi_silica_available: bool,
    pub phi_silica_ready: bool,
    pub phi_silica_message: Option<String>,
    pub aion_model_name: Option<String>,
    pub phi_model_name: Option<String>,
    pub foundry_endpoint: Option<String>,
    pub ollama_endpoint: Option<String>,
    pub ollama_remote: bool,
    pub custom_endpoint: Option<String>,
    pub codex: CliProbeSnapshot,
    pub claude: CliProbeSnapshot,
    pub anthropic_available: bool,
    pub gemini_available: bool,
    pub deepseek_available: bool,
}

/// Model defaults remain injected from the provider implementations. This
/// prevents the status seam from becoming a second source of model ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderModelDefaults {
    pub foundry: String,
    pub openai: String,
    pub anthropic: String,
    pub gemini: String,
    pub deepseek: String,
}

/// Non-secret settings needed to project provider status.
///
/// This deliberately excludes every credential field from the canonical
/// application settings schema. Secure storage remains a separate seam.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderSettingsSnapshot {
    pub local_ai_model: Option<String>,
    pub ollama_model: Option<String>,
    pub custom_endpoint: Option<String>,
    pub custom_model: Option<String>,
    pub codex_model: Option<String>,
    pub claude_model: Option<String>,
    pub open_ai_model: Option<String>,
    pub anthropic_model: Option<String>,
    pub gemini_model: Option<String>,
    pub deepseek_model: Option<String>,
}

/// Complete pure input for one provider-status projection.
#[derive(Debug, Clone)]
pub struct ProviderStatusInput {
    pub preference: AIProviderPreference,
    pub settings: ProviderSettingsSnapshot,
    pub probes: ProviderProbeSnapshot,
    pub defaults: ProviderModelDefaults,
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|item| !item.trim().is_empty())
}

fn provider_info(
    id: AIProvider,
    available: bool,
    configured: bool,
    model: Option<String>,
    endpoint: Option<String>,
) -> ProviderInfo {
    let caps = capabilities(id);
    ProviderInfo {
        id,
        available,
        configured,
        remote_model: id == AIProvider::Ollama && model.as_deref().is_some_and(ollama_cloud_model),
        model: nonempty(model),
        endpoint,
        obstacle: None,
        supports_tools: caps.supports_tools,
        supports_streaming: caps.supports_streaming,
    }
}

/// A subscription CLI row carries the probe's obstacle.
fn with_obstacle(mut info: ProviderInfo, obstacle: Option<CliObstacle>) -> ProviderInfo {
    info.obstacle = obstacle;
    info
}

/// Build the exact shipping status response from injected settings and probe
/// results. Provider order is the Auto routing order.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn project_provider_status(input: ProviderStatusInput) -> AIProviderStatus {
    let ProviderStatusInput {
        preference,
        settings,
        probes,
        defaults,
    } = input;
    let availability = ProviderAvailability {
        targets: ServerTargets::EMPTY,
        chatgpt: probes.chatgpt_ready,
        chatgpt_connected: probes.chatgpt_connected,
        aion: PREVIEW_ENABLED && probes.aion_ready,
        phi: probes.phi_silica_ready,
        foundry: probes.foundry_endpoint.is_some(),
        ollama: probes.ollama_endpoint.is_some(),
        custom: probes.custom_endpoint.is_some(),
        codex: probes.codex.usable,
        claude: probes.claude.usable,
        openai: probes.openai_available,
        anthropic: probes.anthropic_available,
        gemini: probes.gemini_available,
        deepseek: probes.deepseek_available,
    };
    let active = route_provider(preference, availability);
    let custom_configured = settings
        .custom_endpoint
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
        && settings
            .custom_model
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty());
    // Each backend owns its model name, including when both are installed.
    let providers = vec![
        #[cfg(feature = "validation")]
        provider_info(
            AIProvider::AionInstruct,
            probes.aion_ready,
            probes.aion_available,
            Some(
                nonempty(
                    probes
                        .aion_model_name
                        .filter(|_| probes.aion_available || probes.aion_ready),
                )
                .unwrap_or_else(|| "Aion Instruct Preview".to_string()),
            ),
            None,
        ),
        provider_info(
            AIProvider::PhiSilica,
            probes.phi_silica_ready,
            probes.phi_silica_available,
            nonempty(probes.phi_model_name.filter(|_| probes.phi_silica_ready)),
            None,
        ),
        provider_info(
            AIProvider::FoundryLocal,
            probes.foundry_endpoint.is_some(),
            probes.foundry_endpoint.is_some(),
            Some(nonempty(settings.local_ai_model).unwrap_or(defaults.foundry)),
            probes.foundry_endpoint.clone(),
        ),
        {
            let mut row = provider_info(
                AIProvider::Ollama,
                probes.ollama_endpoint.is_some(),
                true,
                settings.ollama_model,
                probes.ollama_endpoint,
            );
            row.remote_model |= probes.ollama_remote;
            row
        },
        provider_info(
            AIProvider::ChatGPT,
            probes.chatgpt_ready,
            probes.chatgpt_connected,
            probes.chatgpt_model,
            None,
        ),
        provider_info(
            AIProvider::CustomOpenAI,
            probes.custom_endpoint.is_some(),
            custom_configured,
            settings.custom_model,
            probes.custom_endpoint.or(settings.custom_endpoint),
        ),
        with_obstacle(
            provider_info(
                AIProvider::CodexCli,
                probes.codex.usable,
                probes.codex.installed,
                settings.codex_model,
                probes.codex.path,
            ),
            probes.codex.obstacle,
        ),
        with_obstacle(
            provider_info(
                AIProvider::ClaudeCode,
                probes.claude.usable,
                probes.claude.installed,
                settings.claude_model,
                probes.claude.path,
            ),
            probes.claude.obstacle,
        ),
        provider_info(
            AIProvider::OpenAI,
            probes.openai_available,
            probes.openai_available,
            Some(nonempty(settings.open_ai_model).unwrap_or(defaults.openai)),
            None,
        ),
        provider_info(
            AIProvider::Anthropic,
            probes.anthropic_available,
            probes.anthropic_available,
            Some(nonempty(settings.anthropic_model).unwrap_or(defaults.anthropic)),
            None,
        ),
        provider_info(
            AIProvider::Gemini,
            probes.gemini_available,
            probes.gemini_available,
            Some(nonempty(settings.gemini_model).unwrap_or(defaults.gemini)),
            None,
        ),
        provider_info(
            AIProvider::DeepSeek,
            probes.deepseek_available,
            probes.deepseek_available,
            Some(nonempty(settings.deepseek_model).unwrap_or(defaults.deepseek)),
            None,
        ),
    ];

    AIProviderStatus {
        // Historical contract: this field reports the resolved provider, not
        // the raw `auto` preference. Keep it byte-compatible with 2.5.8.
        preferred_provider: active,
        openai_available: probes.openai_available,
        openai_api_key_set: probes.openai_available,
        phi_silica_available: probes.phi_silica_available,
        phi_silica_ready: probes.phi_silica_ready,
        phi_silica_message: probes.phi_silica_message,
        aion_available: PREVIEW_ENABLED && probes.aion_available,
        aion_ready: PREVIEW_ENABLED && probes.aion_ready,
        aion_message: if PREVIEW_ENABLED {
            probes.aion_message
        } else {
            None
        },
        foundry_local_available: probes.foundry_endpoint.is_some(),
        foundry_local_endpoint: probes.foundry_endpoint,
        active_provider: active,
        providers,
    }
}

/// Boxed backend future keeps the service object-safe without a macro/runtime
/// dependency leaking into the Tauri or Reactor adapter.
pub type BackendFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Provider-specific operations injected by the application backend.
///
/// Implementations may perform network, CLI, secure-storage, or `WinRT` work.
/// They always execute on [`NativeAiProviderRuntime`]'s worker, never on the
/// caller's UI thread.
/// The two subscription CLIs' probe results on their own: the cheap check a
/// host runs at startup without probing every provider.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubscriptionProbes {
    pub codex: CliProbeSnapshot,
    pub claude: CliProbeSnapshot,
}

pub trait ProviderManagementBackend: Send + Sync + 'static {
    fn status_input(&self) -> BackendFuture<'_, ProviderStatusInput>;
    /// Probe only the subscription CLIs (a file check, and the vendor status
    /// command only when a login cache exists). Backends without CLI probes
    /// report both as absent.
    fn subscription_probes(&self) -> BackendFuture<'_, SubscriptionProbes> {
        Box::pin(async { SubscriptionProbes::default() })
    }
    fn has_package_identity(&self) -> bool;
    fn set_preference(&self, preference: AIProviderPreference);
    fn clear_cache(&self, session_id: Option<&str>);
    fn list_ollama_models(&self) -> BackendFuture<'_, Result<Vec<String>, String>>;
}

enum ProviderCommand {
    GetStatus {
        reply: oneshot::Sender<AIProviderStatus>,
    },
    ProbeSubscriptions {
        reply: oneshot::Sender<SubscriptionProbes>,
    },
    SetPreference {
        preference: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SetPreferenceAndGetStatus {
        preference: String,
        reply: oneshot::Sender<Result<AIProviderStatus, String>>,
    },
    ClearCache {
        session_id: Option<String>,
        reply: oneshot::Sender<()>,
    },
    ListOllamaModels {
        reply: oneshot::Sender<Result<Vec<String>, String>>,
    },
    Shutdown,
}

pub type ProviderStatusReply = oneshot::Receiver<AIProviderStatus>;
pub type SubscriptionProbesReply = oneshot::Receiver<SubscriptionProbes>;
pub type ProviderMutationReply = oneshot::Receiver<Result<(), String>>;
pub type ProviderPreferenceStatusReply = oneshot::Receiver<Result<AIProviderStatus, String>>;
pub type ProviderCacheReply = oneshot::Receiver<()>;
pub type OllamaModelsReply = oneshot::Receiver<Result<Vec<String>, String>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderRuntimeError {
    SpawnFailed,
    WorkerStopped,
}

impl fmt::Display for ProviderRuntimeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SpawnFailed => formatter.write_str("failed to start native AI provider worker"),
            Self::WorkerStopped => formatter.write_str("native AI provider worker stopped"),
        }
    }
}

impl std::error::Error for ProviderRuntimeError {}

fn reap_worker(worker: JoinHandle<()>) {
    let _ = std::thread::Builder::new()
        .name("wfdiag-ai-provider-reaper".to_string())
        .spawn(move || {
            let _ = worker.join();
        });
}

/// Dedicated provider-management worker for native UI shells.
///
/// Request methods enqueue typed commands and return immediately. The worker
/// owns a Tokio runtime for existing asynchronous provider probes.
pub struct NativeAiProviderRuntime {
    commands: mpsc::UnboundedSender<ProviderCommand>,
    worker: Option<JoinHandle<()>>,
}

impl NativeAiProviderRuntime {
    pub fn start(
        backend: Arc<dyn ProviderManagementBackend>,
    ) -> Result<Self, ProviderRuntimeError> {
        let (commands, mut receiver) = mpsc::unbounded_channel();
        let worker = std::thread::Builder::new()
            .name("wfdiag-native-ai-provider".to_string())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                let Ok(runtime) = runtime else {
                    return;
                };
                while let Some(command) = receiver.blocking_recv() {
                    match command {
                        ProviderCommand::GetStatus { mut reply } => {
                            let input = runtime.block_on(async {
                                tokio::select! {
                                    biased;
                                    () = reply.closed() => None,
                                    input = backend.status_input() => Some(input),
                                }
                            });
                            if let Some(input) = input {
                                let _ = reply.send(project_provider_status(input));
                            }
                        }
                        ProviderCommand::ProbeSubscriptions { mut reply } => {
                            let probes = runtime.block_on(async {
                                tokio::select! {
                                    biased;
                                    () = reply.closed() => None,
                                    probes = backend.subscription_probes() => Some(probes),
                                }
                            });
                            if let Some(probes) = probes {
                                let _ = reply.send(probes);
                            }
                        }
                        ProviderCommand::SetPreference { preference, reply } => {
                            let result = parse_and_validate_provider_preference(
                                &preference,
                                backend.has_package_identity(),
                            )
                            .map(|preference| backend.set_preference(preference));
                            let _ = reply.send(result);
                        }
                        ProviderCommand::SetPreferenceAndGetStatus {
                            preference,
                            mut reply,
                        } => {
                            let result = parse_and_validate_provider_preference(
                                &preference,
                                backend.has_package_identity(),
                            );
                            match result {
                                Ok(preference) => {
                                    backend.set_preference(preference);
                                    let input = runtime.block_on(async {
                                        tokio::select! {
                                            biased;
                                            () = reply.closed() => None,
                                            input = backend.status_input() => Some(input),
                                        }
                                    });
                                    if let Some(input) = input {
                                        let _ = reply.send(Ok(project_provider_status(input)));
                                    }
                                }
                                Err(error) => {
                                    let _ = reply.send(Err(error));
                                }
                            }
                        }
                        ProviderCommand::ClearCache { session_id, reply } => {
                            backend.clear_cache(session_id.as_deref());
                            let _ = reply.send(());
                        }
                        ProviderCommand::ListOllamaModels { reply } => {
                            let result = runtime.block_on(backend.list_ollama_models());
                            let _ = reply.send(result);
                        }
                        ProviderCommand::Shutdown => break,
                    }
                }
            })
            .map_err(|_| ProviderRuntimeError::SpawnFailed)?;
        Ok(Self {
            commands,
            worker: Some(worker),
        })
    }

    pub fn request_status(&self) -> Result<ProviderStatusReply, ProviderRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.commands
            .send(ProviderCommand::GetStatus { reply })
            .map_err(|_| ProviderRuntimeError::WorkerStopped)?;
        Ok(receiver)
    }

    /// Probe only the two subscription CLIs.
    ///
    /// # Errors
    /// The worker thread has stopped.
    pub fn request_subscription_probes(
        &self,
    ) -> Result<SubscriptionProbesReply, ProviderRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.commands
            .send(ProviderCommand::ProbeSubscriptions { reply })
            .map_err(|_| ProviderRuntimeError::WorkerStopped)?;
        Ok(receiver)
    }

    pub fn request_set_preference(
        &self,
        preference: String,
    ) -> Result<ProviderMutationReply, ProviderRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.commands
            .send(ProviderCommand::SetPreference { preference, reply })
            .map_err(|_| ProviderRuntimeError::WorkerStopped)?;
        Ok(receiver)
    }

    /// Atomically apply a validated preference and return the status projected
    /// after that mutation. FIFO worker ordering prevents a stale selection
    /// from being rendered between a committed Settings save and its refresh.
    pub fn request_set_preference_and_status(
        &self,
        preference: String,
    ) -> Result<ProviderPreferenceStatusReply, ProviderRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.commands
            .send(ProviderCommand::SetPreferenceAndGetStatus { preference, reply })
            .map_err(|_| ProviderRuntimeError::WorkerStopped)?;
        Ok(receiver)
    }

    pub fn request_clear_cache(
        &self,
        session_id: Option<String>,
    ) -> Result<ProviderCacheReply, ProviderRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.commands
            .send(ProviderCommand::ClearCache { session_id, reply })
            .map_err(|_| ProviderRuntimeError::WorkerStopped)?;
        Ok(receiver)
    }

    pub fn request_ollama_models(&self) -> Result<OllamaModelsReply, ProviderRuntimeError> {
        let (reply, receiver) = oneshot::channel();
        self.commands
            .send(ProviderCommand::ListOllamaModels { reply })
            .map_err(|_| ProviderRuntimeError::WorkerStopped)?;
        Ok(receiver)
    }
}

impl Drop for NativeAiProviderRuntime {
    fn drop(&mut self) {
        let _ = self.commands.send(ProviderCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            reap_worker(worker);
        }
    }
}

#[cfg(test)]
mod tests;
