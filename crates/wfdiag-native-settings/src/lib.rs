//! UI-framework-neutral settings and provider-credential operations.
//!
#![allow(clippy::missing_errors_doc)]

//! The shipping Tauri shell and the native `WinUI` shell share this typed
//! contract. Platform storage remains injectable: callers retain ownership of
//! the existing settings path, atomic writer, and DPAPI/keyring implementation.
//! Secret values are write-only inputs and are never serialized or returned by
//! [`SettingsService::load`].

use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use zeroize::{Zeroize, Zeroizing};

mod persistence;
mod protected_document;
pub use protected_document::{
    MemoryProtectedDocumentStorage, ProtectedDocumentGuard, ProtectedDocumentStorage,
    WindowsDpapiDocumentStorage,
};

pub use persistence::{
    DPAPI_ADDITIONAL_ENTROPY, ShippingSettingsStorage, WindowsDpapiCredentialStorage,
    atomic_write_file, credential_path_from_local_data_dir, settings_path_from_config_dir,
    shipping_credential_path, shipping_settings_path,
};

/// Whether automatic local-provider failure may cross the network boundary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CloudFallbackPolicy {
    #[default]
    Ask,
    Allow,
    Never,
}

/// Automatic sharing applies only to the exact AI destination reviewed by
/// the user. This preference is independent of cloud fallback and all
/// permissions to act on the PC. No server URL or account identifier is saved.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiSharing {
    /// Show the normal disclosure before each applicable request.
    #[default]
    Ask,
    /// Preselect the checkbox on the next disclosure, without authorizing it.
    RememberNext,
    /// Skip repeated disclosures for this reviewed provider and route.
    Remembered {
        provider: String,
        destination: String,
    },
}

/// Display choices only. These never grant collection, sharing or repair permission.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DisplayOptions {
    pub favorite: Metric,
    pub compact: bool,
    pub exact_values: bool,
    pub reduce_motion: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    #[default]
    Cpu,
    Memory,
    DiskBusy,
    Latency,
    DiskRead,
    DiskWrite,
    Network,
    Gpu,
    Npu,
    Storage,
    Commit,
}

/// Canonical persisted settings schema shared by every `WFDiag` UI shell.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default = "default_true")]
    pub auto_save: bool,
    #[serde(default)]
    pub scan_on_startup: bool,
    #[serde(default = "default_max_concurrent")]
    pub max_concurrent_tasks: u32,
    #[serde(default = "default_export_format")]
    pub export_format: String,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default)]
    pub nav_rail_collapsed: bool,
    #[serde(default = "default_true")]
    pub show_notifications: bool,
    /// Watch for sustained resource pressure while the app is visible.
    #[serde(default)]
    pub proactive_monitoring: bool,
    /// Expand source links and detailed evidence on the PC health page.
    #[serde(default)]
    pub advanced_diagnostics: bool,
    #[serde(default)]
    pub display: DisplayOptions,
    /// Window layout and cadence, independent of process-action permissions.
    #[serde(default)]
    pub processes: wfdiag_process_core::Preferences,
    #[serde(default)]
    pub custom_export_path: Option<String>,
    #[serde(default = "default_true")]
    pub retain_history: bool,
    #[serde(default = "default_history_limit")]
    pub history_limit: u32,
    #[serde(default = "default_true")]
    pub ai_enabled: bool,
    #[serde(default = "default_ai_provider", rename = "preferredAIProvider")]
    pub preferred_ai_provider: String,
    #[serde(default)]
    pub network_grounding_enabled: bool,
    /// Whether scans may run the network connectivity test, which sends a
    /// few small probes off this machine. Off by default. A separately
    /// approved single test does not change this preference.
    #[serde(default)]
    pub network_tests_enabled: bool,
    /// Run the one-click safe fixes (`AutoSafe` tier, no restart) for
    /// detected issues automatically after every scan (2.6). Off by default.
    /// Repairs and tool handoffs are never run this way.
    #[serde(default)]
    pub auto_fix_safe_issues: bool,
    /// Let the AI assistant run a safe fix it stages, and run the safe part
    /// of a fix plan it proposed, without a further click (2.6). Off by
    /// default; Repair-tier actions still wait for the user's confirmation.
    #[serde(default)]
    pub assistant_may_run_safe_fixes: bool,
    /// Whether the one-time "connect an AI provider" offer was shown (#32).
    /// Only a fresh, nothing-configured profile is offered, and dismissing
    /// or connecting sets this so the offer never nags.
    #[serde(default)]
    pub ai_onboarding_seen: bool,
    #[serde(default)]
    pub cloud_fallback_policy: CloudFallbackPolicy,
    #[serde(default)]
    pub ai_sharing: AiSharing,
    // Write-only inputs from a typed SaveSettings request. Never hydrate
    // them from a settings file or write them back on unrelated updates.
    #[serde(skip)]
    pub open_ai_api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_ai_model: Option<String>,
    #[serde(skip)]
    pub anthropic_api_key: Option<String>,
    #[serde(skip)]
    pub gemini_api_key: Option<String>,
    #[serde(skip)]
    pub deepseek_api_key: Option<String>,
    #[serde(skip)]
    pub custom_api_key: Option<String>,
    #[serde(default, skip_deserializing)]
    pub open_ai_api_key_set: bool,
    #[serde(default, skip_deserializing)]
    pub anthropic_api_key_set: bool,
    #[serde(default, skip_deserializing)]
    pub gemini_api_key_set: bool,
    #[serde(default, skip_deserializing)]
    pub deepseek_api_key_set: bool,
    #[serde(default, skip_deserializing)]
    pub custom_api_key_set: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anthropic_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deepseek_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ollama_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ollama_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_cli_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_cli_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quick_scan_tasks: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_ai_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_ai_model: Option<String>,
    #[serde(default)]
    pub close_to_tray: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            auto_save: true,
            scan_on_startup: false,
            max_concurrent_tasks: default_max_concurrent(),
            export_format: default_export_format(),
            theme: default_theme(),
            nav_rail_collapsed: false,
            show_notifications: true,
            proactive_monitoring: false,
            advanced_diagnostics: false,
            display: DisplayOptions::default(),
            processes: wfdiag_process_core::Preferences::default(),
            custom_export_path: None,
            retain_history: true,
            history_limit: default_history_limit(),
            ai_enabled: true,
            preferred_ai_provider: default_ai_provider(),
            network_grounding_enabled: false,
            network_tests_enabled: false,
            auto_fix_safe_issues: false,
            assistant_may_run_safe_fixes: false,
            ai_onboarding_seen: false,
            cloud_fallback_policy: CloudFallbackPolicy::Ask,
            ai_sharing: AiSharing::Ask,
            open_ai_api_key: None,
            open_ai_model: None,
            anthropic_api_key: None,
            gemini_api_key: None,
            deepseek_api_key: None,
            custom_api_key: None,
            open_ai_api_key_set: false,
            anthropic_api_key_set: false,
            gemini_api_key_set: false,
            deepseek_api_key_set: false,
            custom_api_key_set: false,
            anthropic_model: None,
            gemini_model: None,
            deepseek_model: None,
            custom_endpoint: None,
            custom_model: None,
            ollama_endpoint: None,
            ollama_model: None,
            codex_cli_path: None,
            codex_model: None,
            claude_cli_path: None,
            claude_model: None,
            quick_scan_tasks: None,
            local_ai_endpoint: None,
            local_ai_model: None,
            close_to_tray: false,
        }
    }
}

fn without_byte_order_mark(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

const fn default_max_concurrent() -> u32 {
    5
}
fn default_export_format() -> String {
    "text".to_string()
}
fn default_theme() -> String {
    "dark".to_string()
}
const fn default_true() -> bool {
    true
}
const fn default_history_limit() -> u32 {
    30
}
fn default_ai_provider() -> String {
    "auto".to_string()
}

impl AppSettings {
    /// Repair legacy or malformed non-secret enum strings at the persistence
    /// boundary. Older builds could write an empty export format while the UI
    /// still displayed its first item (Text); keeping that empty value in the
    /// runtime snapshot made the Export command fail despite the visible
    /// selection.
    pub fn normalize_persisted_values(&mut self) {
        self.processes.normalize();
        self.export_format = match self.export_format.trim().to_ascii_lowercase().as_str() {
            "json" => "json",
            // A legacy "pdf" choice meant "something printable": HTML prints
            // and saves as PDF from any browser, so that intent is kept
            // instead of silently degrading to plain text.
            "html" | "pdf" => "html",
            _ => "text",
        }
        .to_string();
    }

    /// Return the only settings shape permitted to reach `settings.json`.
    #[must_use]
    pub fn for_disk(&self) -> Self {
        let mut settings = self.clone();
        settings.open_ai_api_key = None;
        settings.anthropic_api_key = None;
        settings.gemini_api_key = None;
        settings.deepseek_api_key = None;
        settings.custom_api_key = None;
        settings.open_ai_api_key_set = false;
        settings.anthropic_api_key_set = false;
        settings.gemini_api_key_set = false;
        settings.deepseek_api_key_set = false;
        settings.custom_api_key_set = false;
        settings
    }
}

/// Closed provider set; caller strings can never become filenames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderKeyId {
    OpenAI,
    Anthropic,
    Gemini,
    DeepSeek,
    Custom,
}

impl ProviderKeyId {
    pub const ALL: [Self; 5] = [
        Self::OpenAI,
        Self::Anthropic,
        Self::Gemini,
        Self::DeepSeek,
        Self::Custom,
    ];

    /// The wire name [`Self::parse`] accepts.
    #[must_use]
    pub const fn wire(self) -> &'static str {
        match self {
            Self::OpenAI => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::DeepSeek => "deepseek",
            Self::Custom => "custom_openai",
        }
    }

    pub fn parse(provider: &str) -> Result<Self, SettingsError> {
        match provider {
            "openai" => Ok(Self::OpenAI),
            "anthropic" => Ok(Self::Anthropic),
            "gemini" => Ok(Self::Gemini),
            "deepseek" => Ok(Self::DeepSeek),
            "custom_openai" | "custom" => Ok(Self::Custom),
            other => Err(SettingsError::Credential(format!(
                "Unknown API key provider '{other}'"
            ))),
        }
    }

    #[must_use]
    pub const fn credential_filename(self) -> &'static str {
        match self {
            Self::OpenAI => "credentials.bin",
            Self::Anthropic => "credentials_anthropic.bin",
            Self::Gemini => "credentials_gemini.bin",
            Self::DeepSeek => "credentials_deepseek.bin",
            Self::Custom => "credentials_custom.bin",
        }
    }

    #[must_use]
    pub const fn keyring_user(self) -> &'static str {
        match self {
            Self::OpenAI => "openai_api_key",
            Self::Anthropic => "anthropic_api_key",
            Self::Gemini => "gemini_api_key",
            Self::DeepSeek => "deepseek_api_key",
            Self::Custom => "custom_api_key",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::OpenAI => 0,
            Self::Anthropic => 1,
            Self::Gemini => 2,
            Self::DeepSeek => 3,
            Self::Custom => 4,
        }
    }
}

/// One dialog's password fields. Keep a single copy of the latest draft
/// and distinguish erasing an edit from explicitly removing a stored key.
#[derive(Default)]
pub struct ProviderKeyDrafts {
    values: Zeroizing<[String; ProviderKeyId::ALL.len()]>,
    remove: [bool; ProviderKeyId::ALL.len()],
}

impl AppSettings {
    fn key_fields(&mut self, provider: ProviderKeyId) -> (&mut Option<String>, &mut bool) {
        match provider {
            ProviderKeyId::OpenAI => (&mut self.open_ai_api_key, &mut self.open_ai_api_key_set),
            ProviderKeyId::Anthropic => {
                (&mut self.anthropic_api_key, &mut self.anthropic_api_key_set)
            }
            ProviderKeyId::Gemini => (&mut self.gemini_api_key, &mut self.gemini_api_key_set),
            ProviderKeyId::DeepSeek => (&mut self.deepseek_api_key, &mut self.deepseek_api_key_set),
            ProviderKeyId::Custom => (&mut self.custom_api_key, &mut self.custom_api_key_set),
        }
    }

    /// Apply the persisted fields that differ between `before` and `after`
    /// onto this document; key values and stored-key indicators stay as
    /// they are. Compared field by field as the document is written.
    pub fn apply_edit(&mut self, before: &Self, after: &Self) {
        use serde_json::Value;
        let (Ok(Value::Object(before)), Ok(Value::Object(after)), Ok(Value::Object(mut stored))) = (
            serde_json::to_value(before),
            serde_json::to_value(after),
            serde_json::to_value(&*self),
        ) else {
            return;
        };
        merge_changed(&mut stored, &before, &after);
        let Ok(mut merged) = serde_json::from_value::<Self>(Value::Object(stored)) else {
            return;
        };
        for provider in ProviderKeyId::ALL {
            let (value, configured) = {
                let (value, configured) = self.key_fields(provider);
                (value.clone(), *configured)
            };
            let (into_value, into_configured) = merged.key_fields(provider);
            *into_value = value;
            *into_configured = configured;
        }
        *self = merged;
    }

    /// Trim every typed provider field, and clear the blank ones. A host keeps
    /// the raw text while it is being typed: trimming on each keystroke would
    /// make a space impossible to type.
    pub fn trim_provider_text(&mut self) {
        for field in [
            &mut self.open_ai_model,
            &mut self.anthropic_model,
            &mut self.gemini_model,
            &mut self.deepseek_model,
            &mut self.custom_endpoint,
            &mut self.custom_model,
            &mut self.ollama_endpoint,
            &mut self.ollama_model,
            &mut self.codex_cli_path,
            &mut self.claude_cli_path,
            &mut self.claude_model,
            &mut self.local_ai_endpoint,
            &mut self.local_ai_model,
        ] {
            *field = field
                .take()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty());
        }
    }

    /// Record whether a key is stored for `provider`.
    pub fn set_key_flag(&mut self, provider: ProviderKeyId, stored: bool) {
        *self.key_fields(provider).1 = stored;
    }

    /// Non-secret indicators in the order used by the provider fields.
    #[must_use]
    pub const fn provider_key_flags(&self) -> [bool; ProviderKeyId::ALL.len()] {
        [
            self.open_ai_api_key_set,
            self.anthropic_api_key_set,
            self.gemini_api_key_set,
            self.deepseek_api_key_set,
            self.custom_api_key_set,
        ]
    }
}

/// Apply to `stored` what changed between `before` and `after`, field by
/// field and into nested groups (display, processes), so changing one
/// nested option never writes back an older copy of its neighbours.
fn merge_changed(
    stored: &mut serde_json::Map<String, serde_json::Value>,
    before: &serde_json::Map<String, serde_json::Value>,
    after: &serde_json::Map<String, serde_json::Value>,
) {
    use serde_json::Value;
    for (key, value) in after {
        match (before.get(key), value) {
            (Some(old), new) if old == new => {}
            (Some(Value::Object(old)), Value::Object(new)) => {
                if let Some(Value::Object(into)) = stored.get_mut(key) {
                    merge_changed(into, old, new);
                } else {
                    stored.insert(key.clone(), value.clone());
                }
            }
            _ => {
                stored.insert(key.clone(), value.clone());
            }
        }
    }
    // A field cleared in the dialog is left out of `after`.
    for key in before.keys() {
        if !after.contains_key(key) {
            stored.remove(key);
        }
    }
}

impl ProviderKeyDrafts {
    #[must_use]
    pub fn values(&self) -> &[String; ProviderKeyId::ALL.len()] {
        &self.values
    }

    /// Editing after staging always supersedes the older value. An empty
    /// callback after Remove (the control was cleared) keeps the removal.
    pub fn edit(
        &mut self,
        provider: ProviderKeyId,
        value: String,
        draft: &mut AppSettings,
        saved: &AppSettings,
    ) {
        let i = provider.index();
        if self.values[i] == value {
            return;
        }
        self.values[i].zeroize();
        self.values[i] = value;
        if !self.values[i].trim().is_empty() {
            self.remove[i] = false;
        }
        *draft.key_fields(provider).1 = !self.remove[i] && saved.provider_key_flags()[i];
    }

    /// Update the staged indicator without writing a credential or copying
    /// the password. Save also accepts a newly typed, unstaged value.
    pub fn stage(&mut self, provider: ProviderKeyId, draft: &mut AppSettings) -> bool {
        if self.values[provider.index()].trim().is_empty() {
            return false;
        }
        *draft.key_fields(provider).1 = true;
        true
    }

    pub fn remove(&mut self, provider: ProviderKeyId, draft: &mut AppSettings) {
        let i = provider.index();
        self.values[i].zeroize();
        self.remove[i] = true;
        *draft.key_fields(provider).1 = false;
    }

    /// Forget one row's typed value and removal after its commit landed.
    pub fn clear(&mut self, provider: ProviderKeyId) {
        let i = provider.index();
        self.values[i].zeroize();
        self.values[i] = String::new();
        self.remove[i] = false;
    }

    /// Build the only command payload that carries edits. The caller keeps
    /// this dialog state available for a retry until the save succeeds.
    #[must_use]
    pub fn submission(&self, draft: &AppSettings) -> AppSettings {
        let mut settings = draft.clone();
        for provider in ProviderKeyId::ALL {
            let i = provider.index();
            let value = self.values[i].trim();
            let (field, configured) = settings.key_fields(provider);
            *field = if self.remove[i] {
                *configured = false;
                Some(String::new())
            } else if value.is_empty() {
                None
            } else {
                *configured = true;
                Some(value.to_owned())
            };
        }
        settings
    }
}

/// Non-secret projection of a staged provider-credential change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderCredentialAction {
    Store,
    Clear,
}

#[derive(Clone)]
enum ProviderCredentialMutation {
    /// The staged plaintext lives in `Zeroizing` like the protector
    /// boundary: a cancelled dialog or a failed commit must not leave key
    /// bytes in freed heap (2026-09-03 audit).
    Store(Zeroizing<String>),
    Clear,
}

impl ProviderCredentialMutation {
    const fn action(&self) -> ProviderCredentialAction {
        match self {
            Self::Store(_) => ProviderCredentialAction::Store,
            Self::Clear => ProviderCredentialAction::Clear,
        }
    }
}

/// In-memory provider-credential edits for one settings-dialog lifetime.
///
/// Staging is side-effect free: credential storage is not read or written
/// until [`SettingsService::commit_provider_credentials`] is called. The
/// transaction deliberately has no serde implementation, and its `Debug`
/// representation exposes actions only, never secret values.
#[derive(Clone, Default)]
pub struct ProviderCredentialTransaction {
    mutations: [Option<ProviderCredentialMutation>; ProviderKeyId::ALL.len()],
}

impl ProviderCredentialTransaction {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stage a provider key without touching credential storage.
    ///
    /// An empty value preserves the existing immediate API's semantics and
    /// stages a clear operation.
    pub fn stage_store(&mut self, provider: ProviderKeyId, key: impl Into<String>) {
        let key = Zeroizing::new(key.into());
        self.mutations[provider.index()] = Some(if key.is_empty() {
            ProviderCredentialMutation::Clear
        } else {
            ProviderCredentialMutation::Store(key)
        });
    }

    /// Stage removal of a provider key without touching credential storage.
    pub fn stage_clear(&mut self, provider: ProviderKeyId) {
        self.mutations[provider.index()] = Some(ProviderCredentialMutation::Clear);
    }

    /// Remove one pending edit, restoring the dialog's inherited state.
    pub fn unstage(&mut self, provider: ProviderKeyId) {
        self.mutations[provider.index()] = None;
    }

    /// Discard every pending edit. Dropping the transaction has the same
    /// storage semantics.
    pub fn discard(&mut self) {
        self.mutations = Default::default();
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mutations.iter().all(Option::is_none)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.mutations.iter().flatten().count()
    }

    /// Inspect only whether a provider will be stored or cleared. Secret
    /// values remain write-only.
    #[must_use]
    pub fn staged_action(&self, provider: ProviderKeyId) -> Option<ProviderCredentialAction> {
        self.mutations[provider.index()]
            .as_ref()
            .map(ProviderCredentialMutation::action)
    }

    fn iter(&self) -> impl Iterator<Item = (ProviderKeyId, &ProviderCredentialMutation)> {
        ProviderKeyId::ALL.into_iter().filter_map(|provider| {
            self.mutations[provider.index()]
                .as_ref()
                .map(|mutation| (provider, mutation))
        })
    }
}

impl fmt::Debug for ProviderCredentialTransaction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut staged = formatter.debug_map();
        for (provider, mutation) in self.iter() {
            staged.entry(&provider, &mutation.action());
        }
        staged.finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsError {
    Storage(String),
    Serialization(String),
    Credential(String),
    Validation(String),
    Runtime(String),
}

impl fmt::Display for SettingsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, detail) = match self {
            Self::Storage(detail) => ("settings storage", detail),
            Self::Serialization(detail) => ("settings serialization", detail),
            Self::Credential(detail) => ("credential storage", detail),
            Self::Validation(detail) => ("settings validation", detail),
            Self::Runtime(detail) => ("settings runtime", detail),
        };
        write!(formatter, "{kind}: {detail}")
    }
}

impl std::error::Error for SettingsError {}

/// One credential that could not be restored after a failed commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCredentialRollbackFailure {
    pub provider: ProviderKeyId,
    pub error: SettingsError,
}

/// Structured failure from an atomic provider-credential commit.
///
/// `Apply` means every attempted mutation was restored. `Rollback` means at
/// least one prior value could not be restored and callers should refresh
/// credential-availability state before allowing another edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderCredentialTransactionError {
    Coordination {
        error: SettingsError,
    },
    Snapshot {
        provider: ProviderKeyId,
        error: SettingsError,
    },
    Apply {
        provider: ProviderKeyId,
        error: SettingsError,
    },
    Rollback {
        provider: ProviderKeyId,
        error: SettingsError,
        rollback_failures: Vec<ProviderCredentialRollbackFailure>,
    },
}

impl ProviderCredentialTransactionError {
    /// Whether the storage state is known to match its pre-commit snapshot.
    #[must_use]
    pub const fn storage_restored(&self) -> bool {
        !matches!(self, Self::Rollback { .. })
    }
}

impl fmt::Display for ProviderCredentialTransactionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Coordination { error } => {
                write!(formatter, "could not coordinate credential commit: {error}")
            }
            Self::Snapshot { provider, error } => {
                write!(
                    formatter,
                    "could not snapshot {provider:?} credential: {error}"
                )
            }
            Self::Apply { provider, error } => {
                write!(
                    formatter,
                    "could not update {provider:?} credential: {error}"
                )
            }
            Self::Rollback {
                provider,
                error,
                rollback_failures,
            } => write!(
                formatter,
                "could not update {provider:?} credential and failed to restore {} credential(s): {error}",
                rollback_failures.len()
            ),
        }
    }
}

impl std::error::Error for ProviderCredentialTransactionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        let error = match self {
            Self::Coordination { error }
            | Self::Snapshot { error, .. }
            | Self::Apply { error, .. }
            | Self::Rollback { error, .. } => error,
        };
        Some(error)
    }
}

pub trait SettingsStorage: Send + Sync + 'static {
    fn load(&self) -> Result<Option<Vec<u8>>, SettingsError>;
    fn save(&self, serialized: &[u8]) -> Result<(), SettingsError>;
}

pub trait CredentialStorage: Send + Sync + 'static {
    fn store(&self, provider: ProviderKeyId, key: &str) -> Result<(), SettingsError>;
    fn load(&self, provider: ProviderKeyId) -> Result<Option<String>, SettingsError>;
    fn clear(&self, provider: ProviderKeyId) -> Result<(), SettingsError>;

    /// Credential availability without materializing its value. The default
    /// answers through [`Self::load`]; an implementation with a cheaper
    /// presence signal should override it — `load()` decrypts, and answering
    /// the `*_api_key_set` booleans must not materialize every stored secret
    /// on every settings load (2026-09-03 audit).
    fn is_set(&self, provider: ProviderKeyId) -> Result<bool, SettingsError> {
        Ok(self.load(provider)?.is_some())
    }
}

pub trait SettingsValidator: Send + Sync + 'static {
    fn validate(&self, settings: &AppSettings) -> Result<(), SettingsError>;
}

#[derive(Default)]
pub struct AllowAllSettings;

impl SettingsValidator for AllowAllSettings {
    fn validate(&self, _settings: &AppSettings) -> Result<(), SettingsError> {
        Ok(())
    }
}

/// The non-secret subset changed by an optional local assistant setup.
/// A long-running download cannot replace newer choices made in Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantChoice {
    pub enabled: bool,
    pub preferred: String,
    pub endpoint: Option<String>,
    pub model: Option<String>,
    pub network_grounding: bool,
}
impl From<&AppSettings> for AssistantChoice {
    fn from(value: &AppSettings) -> Self {
        Self {
            enabled: value.ai_enabled,
            preferred: value.preferred_ai_provider.clone(),
            endpoint: value.ollama_endpoint.clone(),
            model: value.ollama_model.clone(),
            network_grounding: value.network_grounding_enabled,
        }
    }
}

/// Typed mutation used by the native command runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsUpdate {
    SwitchAssistant {
        expected: Box<AssistantChoice>,
        next: Box<AssistantChoice>,
    },
    AutoSave(bool),
    ScanOnStartup(bool),
    MaxConcurrentTasks(u32),
    ExportFormat(String),
    Theme(String),
    ShowNotifications(bool),
    ProactiveMonitoring(bool),
    AdvancedDiagnostics(bool),
    Display(DisplayOptions),
    Processes(Box<wfdiag_process_core::Preferences>),
    CloseToTray(bool),
    PreferredAiProvider(String),
    NetworkGrounding(bool),
    NetworkTests(bool),
    AutoFixSafeIssues(bool),
    AssistantMayRunSafeFixes(bool),
    CloudFallbackPolicy(CloudFallbackPolicy),
    AiSharing(AiSharing),
    AiOnboardingSeen(bool),
    ProviderModel {
        provider: String,
        model: Option<String>,
    },
    /// Settings dialog edits: the fields that differ between `before` and
    /// `after`, applied onto the stored document. Every other field keeps
    /// its stored value, so an update made elsewhere is never undone.
    Edit {
        before: Box<AppSettings>,
        after: Box<AppSettings>,
    },
}

impl SettingsUpdate {
    fn apply(self, settings: &mut AppSettings) {
        match self {
            Self::Edit { before, after } => settings.apply_edit(&before, &after),
            Self::SwitchAssistant { next, .. } => {
                settings.ai_enabled = next.enabled;
                settings.preferred_ai_provider = next.preferred;
                settings.ollama_endpoint = next.endpoint;
                settings.ollama_model = next.model;
                settings.network_grounding_enabled = next.network_grounding;
            }
            Self::AutoSave(value) => settings.auto_save = value,
            Self::ScanOnStartup(value) => settings.scan_on_startup = value,
            Self::MaxConcurrentTasks(value) => settings.max_concurrent_tasks = value,
            Self::ExportFormat(value) => settings.export_format = value,
            Self::Theme(value) => settings.theme = value,
            Self::ShowNotifications(value) => settings.show_notifications = value,
            Self::ProactiveMonitoring(value) => settings.proactive_monitoring = value,
            Self::AdvancedDiagnostics(value) => settings.advanced_diagnostics = value,
            Self::Display(value) => settings.display = value,
            Self::Processes(mut value) => {
                value.normalize();
                settings.processes = *value;
            }
            Self::CloseToTray(value) => settings.close_to_tray = value,
            Self::PreferredAiProvider(value) => settings.preferred_ai_provider = value,
            Self::NetworkGrounding(value) => settings.network_grounding_enabled = value,
            Self::NetworkTests(value) => settings.network_tests_enabled = value,
            Self::AutoFixSafeIssues(value) => settings.auto_fix_safe_issues = value,
            Self::AssistantMayRunSafeFixes(value) => settings.assistant_may_run_safe_fixes = value,
            Self::AiOnboardingSeen(value) => settings.ai_onboarding_seen = value,
            Self::CloudFallbackPolicy(value) => settings.cloud_fallback_policy = value,
            Self::AiSharing(value) => settings.ai_sharing = value,
            Self::ProviderModel { provider, model } => {
                let model = model.and_then(|value| {
                    let trimmed = value.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                });
                match provider.trim().to_ascii_lowercase().as_str() {
                    "foundry_local" => settings.local_ai_model = model,
                    "ollama" => settings.ollama_model = model,
                    "codex_cli" => settings.codex_model = model,
                    "claude_code" => settings.claude_model = model,
                    "openai" => settings.open_ai_model = model,
                    "anthropic" => settings.anthropic_model = model,
                    "gemini" => settings.gemini_model = model,
                    "deepseek" => settings.deepseek_model = model,
                    "custom_openai" => settings.custom_model = model,
                    _ => {}
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct SettingsService {
    settings: Arc<dyn SettingsStorage>,
    credentials: Arc<dyn CredentialStorage>,
    validator: Arc<dyn SettingsValidator>,
    credential_transaction_lock: Arc<Mutex<()>>,
}

/// Pre-mutation credential snapshots for rollback compensation: each entry
/// remembers the value (zeroized on drop) a provider had before its write.
type CredentialSnapshots = Vec<(ProviderKeyId, Option<Zeroizing<String>>)>;

impl SettingsService {
    #[must_use]
    pub fn new(
        settings: Arc<dyn SettingsStorage>,
        credentials: Arc<dyn CredentialStorage>,
        validator: Arc<dyn SettingsValidator>,
    ) -> Self {
        Self {
            settings,
            credentials,
            validator,
            credential_transaction_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn load(&self) -> Result<AppSettings, SettingsError> {
        let _guard = self.lock_provider_credentials()?;
        let mut settings = self.load_nonsecret_settings()?;
        // Availability only: never hydrate plaintext secret fields.
        settings.open_ai_api_key_set = self.credentials.is_set(ProviderKeyId::OpenAI)?;
        settings.anthropic_api_key_set = self.credentials.is_set(ProviderKeyId::Anthropic)?;
        settings.gemini_api_key_set = self.credentials.is_set(ProviderKeyId::Gemini)?;
        settings.deepseek_api_key_set = self.credentials.is_set(ProviderKeyId::DeepSeek)?;
        settings.custom_api_key_set = self.credentials.is_set(ProviderKeyId::Custom)?;
        Ok(settings)
    }

    /// Load only the non-secret persisted settings document.
    ///
    /// Provider status uses this separately from credential availability so
    /// a malformed settings file cannot hide otherwise valid DPAPI/keyring
    /// entries. That preserves the shipping 2.5.8 probe behavior.
    pub fn load_nonsecret_settings(&self) -> Result<AppSettings, SettingsError> {
        let mut settings = match self.settings.load()? {
            // Notepad and Windows PowerShell put a byte-order mark in front
            // of UTF-8. JSON forbids it, and a hand-edited file that failed
            // to parse would put every setting back to its default.
            Some(bytes) => serde_json::from_slice(without_byte_order_mark(&bytes))
                .map_err(|error| SettingsError::Serialization(error.to_string())),
            None => Ok(AppSettings::default()),
        }?;
        settings.normalize_persisted_values();
        Ok(settings)
    }

    pub fn save(&self, settings: &AppSettings) -> Result<(), SettingsError> {
        let mut normalized = settings.clone();
        normalized.normalize_persisted_values();
        // Validation must precede every secret or file write.
        self.validator.validate(&normalized)?;
        let mut credentials = ProviderCredentialTransaction::new();
        for (provider, value) in [
            (ProviderKeyId::OpenAI, normalized.open_ai_api_key.as_deref()),
            (
                ProviderKeyId::Anthropic,
                normalized.anthropic_api_key.as_deref(),
            ),
            (ProviderKeyId::Gemini, normalized.gemini_api_key.as_deref()),
            (
                ProviderKeyId::DeepSeek,
                normalized.deepseek_api_key.as_deref(),
            ),
            (ProviderKeyId::Custom, normalized.custom_api_key.as_deref()),
        ] {
            if let Some(value) = value {
                credentials.stage_store(provider, value);
            }
        }
        let serialized = serde_json::to_vec_pretty(&normalized.for_disk())
            .map_err(|error| SettingsError::Serialization(error.to_string()))?;
        if credentials.is_empty() {
            return self.settings.save(&serialized);
        }
        // A second writer must not change a key between the first edit
        // and a possible restoration of the pre-save snapshot.
        let guard = self.lock_provider_credentials()?;
        let snapshots = self
            .apply_credentials(&credentials, &guard)
            .map_err(|error| SettingsError::Credential(error.to_string()))?;
        if let Err(error) = self.settings.save(&serialized) {
            let failures = self.rollback_provider_credentials(&snapshots);
            if !failures.is_empty() {
                return Err(SettingsError::Credential(format!(
                    "Settings could not be saved. Could not restore {} provider credential(s). Review your saved keys before retrying.",
                    failures.len()
                )));
            }
            return Err(error);
        }
        Ok(())
    }

    pub fn update(&self, update: SettingsUpdate) -> Result<AppSettings, SettingsError> {
        let mut settings = self.load()?;
        if let SettingsUpdate::SwitchAssistant { expected, .. } = &update
            && AssistantChoice::from(&settings) != **expected
        {
            return Err(SettingsError::Validation(
                "Your assistant settings changed. Review the new provider before continuing."
                    .into(),
            ));
        }
        update.apply(&mut settings);
        settings.normalize_persisted_values();
        self.save(&settings)?;
        Ok(settings)
    }

    pub fn store_provider_key(
        &self,
        provider: ProviderKeyId,
        key: &str,
    ) -> Result<(), SettingsError> {
        let _guard = self.lock_provider_credentials()?;
        if key.is_empty() {
            self.credentials.clear(provider)
        } else {
            self.credentials.store(provider, key)
        }
    }

    pub fn clear_provider_key(&self, provider: ProviderKeyId) -> Result<(), SettingsError> {
        let _guard = self.lock_provider_credentials()?;
        self.credentials.clear(provider)
    }

    pub fn load_provider_key(
        &self,
        provider: ProviderKeyId,
    ) -> Result<Option<String>, SettingsError> {
        let _guard = self.lock_provider_credentials()?;
        self.credentials.load(provider)
    }

    /// Return credential availability without exposing or decrypting it.
    pub fn provider_key_is_set(&self, provider: ProviderKeyId) -> Result<bool, SettingsError> {
        let _guard = self.lock_provider_credentials()?;
        self.credentials.is_set(provider)
    }

    /// Apply every staged provider-key edit as one compensating transaction.
    ///
    /// All prior values are loaded before the first write. If an apply step
    /// fails, every attempted provider (including the failing step, which may
    /// have partially mutated an injected store) is restored in reverse order.
    /// A structured `Rollback` error makes the only non-atomic outcome
    /// explicit when the underlying storage also fails during compensation.
    pub fn commit_provider_credentials(
        &self,
        transaction: &ProviderCredentialTransaction,
    ) -> Result<(), ProviderCredentialTransactionError> {
        if transaction.is_empty() {
            return Ok(());
        }
        let guard = self
            .lock_provider_credentials()
            .map_err(|error| ProviderCredentialTransactionError::Coordination { error })?;
        self.apply_credentials(transaction, &guard).map(|_| ())
    }

    /// Keep the caller's coordination lock alive until it has committed
    /// the document or finished restoring the previous values.
    fn apply_credentials(
        &self,
        transaction: &ProviderCredentialTransaction,
        _guard: &std::sync::MutexGuard<'_, ()>,
    ) -> Result<CredentialSnapshots, ProviderCredentialTransactionError> {
        let mut snapshots = Vec::with_capacity(transaction.len());
        for (provider, _) in transaction.iter() {
            let value = self.credentials.load(provider).map_err(|error| {
                ProviderCredentialTransactionError::Snapshot { provider, error }
            })?;
            snapshots.push((provider, value.map(Zeroizing::new)));
        }

        for (index, (provider, mutation)) in transaction.iter().enumerate() {
            let result = match mutation {
                ProviderCredentialMutation::Store(key) => {
                    self.credentials.store(provider, key.as_str())
                }
                ProviderCredentialMutation::Clear => self.credentials.clear(provider),
            };
            if let Err(error) = result {
                let rollback_failures =
                    self.rollback_provider_credentials(snapshots[..=index].to_vec().as_ref());
                return Err(if rollback_failures.is_empty() {
                    ProviderCredentialTransactionError::Apply { provider, error }
                } else {
                    ProviderCredentialTransactionError::Rollback {
                        provider,
                        error,
                        rollback_failures,
                    }
                });
            }
        }

        Ok(snapshots)
    }

    fn lock_provider_credentials(&self) -> Result<std::sync::MutexGuard<'_, ()>, SettingsError> {
        self.credential_transaction_lock.lock().map_err(|_| {
            SettingsError::Runtime(
                "provider credential transaction lock is unavailable".to_string(),
            )
        })
    }

    fn rollback_provider_credentials(
        &self,
        snapshots: &CredentialSnapshots,
    ) -> Vec<ProviderCredentialRollbackFailure> {
        snapshots
            .iter()
            .rev()
            .filter_map(|(provider, value)| {
                let result = value.as_ref().map_or_else(
                    || self.credentials.clear(*provider),
                    |value| self.credentials.store(*provider, value.as_str()),
                );
                result.err().map(|error| ProviderCredentialRollbackFailure {
                    provider: *provider,
                    error,
                })
            })
            .collect()
    }
}

/// Construct the shipping Windows persistence service without importing a UI
/// framework. The caller supplies provider-policy validation because package
/// identity and AI-provider admission remain application concerns.
#[cfg(windows)]
#[must_use]
pub fn windows_shipping_settings_service(validator: Arc<dyn SettingsValidator>) -> SettingsService {
    SettingsService::new(
        Arc::new(ShippingSettingsStorage::new()),
        Arc::new(WindowsDpapiCredentialStorage::new()),
        validator,
    )
}

#[derive(Debug, Clone)]
pub enum SettingsCommand {
    Load {
        request_id: u64,
    },
    Save {
        request_id: u64,
        settings: Box<AppSettings>,
    },
    Update {
        request_id: u64,
        update: SettingsUpdate,
    },
    StoreProviderKey {
        request_id: u64,
        provider: ProviderKeyId,
        key: String,
    },
    ClearProviderKey {
        request_id: u64,
        provider: ProviderKeyId,
    },
    CommitProviderCredentials {
        request_id: u64,
        transaction: ProviderCredentialTransaction,
    },
    Stop,
}

#[derive(Debug, Clone)]
pub enum SettingsEvent {
    Loaded {
        request_id: u64,
        result: Result<AppSettings, SettingsError>,
    },
    Saved {
        request_id: u64,
        result: Result<(), SettingsError>,
    },
    Updated {
        request_id: u64,
        result: Result<AppSettings, SettingsError>,
    },
    ProviderKeyStored {
        request_id: u64,
        result: Result<(), SettingsError>,
    },
    ProviderKeyCleared {
        request_id: u64,
        result: Result<(), SettingsError>,
    },
    ProviderCredentialsCommitted {
        request_id: u64,
        result: Result<(), ProviderCredentialTransactionError>,
    },
    Stopped,
}

/// Optional notification hook for native UIs that drain the event receiver
/// from their own dispatcher. The hook runs only after an event is accepted.
pub type SettingsWakeHandler = Arc<dyn Fn() + Send + Sync + 'static>;

fn send_settings_event(
    events: &mpsc::Sender<SettingsEvent>,
    wake: Option<&SettingsWakeHandler>,
    event: SettingsEvent,
) -> bool {
    if events.send(event).is_err() {
        return false;
    }
    if let Some(wake) = wake {
        wake();
    }
    true
}

/// Background command worker. `WinUI` can send commands without blocking its
/// single UI thread and poll/bridge the returned event receiver.
pub struct SettingsRuntime {
    commands: mpsc::Sender<SettingsCommand>,
    worker: Option<thread::JoinHandle<()>>,
}

impl SettingsRuntime {
    pub fn start(
        service: SettingsService,
    ) -> Result<(Self, mpsc::Receiver<SettingsEvent>), SettingsError> {
        Self::start_inner(service, None)
    }

    /// Start the settings worker with event-driven UI notification.
    ///
    /// Existing shells can keep using [`Self::start`]; native dispatchers use
    /// this form to avoid a permanent receiver-poll task while idle.
    pub fn start_with_wake(
        service: SettingsService,
        wake: SettingsWakeHandler,
    ) -> Result<(Self, mpsc::Receiver<SettingsEvent>), SettingsError> {
        Self::start_inner(service, Some(wake))
    }

    fn start_inner(
        service: SettingsService,
        wake: Option<SettingsWakeHandler>,
    ) -> Result<(Self, mpsc::Receiver<SettingsEvent>), SettingsError> {
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("wfdiag-native-settings".to_string())
            .spawn(move || {
                while let Ok(command) = command_rx.recv() {
                    let event = match command {
                        SettingsCommand::Load { request_id } => SettingsEvent::Loaded {
                            request_id,
                            result: service.load(),
                        },
                        SettingsCommand::Save {
                            request_id,
                            settings,
                        } => SettingsEvent::Saved {
                            request_id,
                            result: service.save(&settings),
                        },
                        SettingsCommand::Update { request_id, update } => SettingsEvent::Updated {
                            request_id,
                            result: service.update(update),
                        },
                        SettingsCommand::StoreProviderKey {
                            request_id,
                            provider,
                            key,
                        } => SettingsEvent::ProviderKeyStored {
                            request_id,
                            result: service.store_provider_key(provider, &key),
                        },
                        SettingsCommand::ClearProviderKey {
                            request_id,
                            provider,
                        } => SettingsEvent::ProviderKeyCleared {
                            request_id,
                            result: service.clear_provider_key(provider),
                        },
                        SettingsCommand::CommitProviderCredentials {
                            request_id,
                            transaction,
                        } => SettingsEvent::ProviderCredentialsCommitted {
                            request_id,
                            result: service.commit_provider_credentials(&transaction),
                        },
                        SettingsCommand::Stop => {
                            let _ = send_settings_event(
                                &event_tx,
                                wake.as_ref(),
                                SettingsEvent::Stopped,
                            );
                            break;
                        }
                    };
                    if !send_settings_event(&event_tx, wake.as_ref(), event) {
                        break;
                    }
                }
            })
            .map_err(|error| SettingsError::Runtime(error.to_string()))?;
        Ok((
            Self {
                commands: command_tx,
                worker: Some(worker),
            },
            event_rx,
        ))
    }

    pub fn send(&self, command: SettingsCommand) -> Result<(), SettingsError> {
        self.commands
            .send(command)
            .map_err(|_| SettingsError::Runtime("settings worker stopped".to_string()))
    }
}

impl SettingsRuntime {
    /// Ask the worker to stop and wait at most `budget` for it to exit.
    ///
    /// Returns `true` when the worker exited within the budget. The worker
    /// loop is strict FIFO, so `Stop` queues behind any in-flight save or
    /// credential commit (DPAPI + write-through file I/O); a worker that is
    /// still busy when the budget elapses is reaped on a detached thread
    /// rather than stalling the caller. Hosts that need ordered teardown call
    /// this explicitly; `Drop` performs the same stop without waiting.
    pub fn stop_and_join(&mut self, budget: std::time::Duration) -> bool {
        let _ = self.commands.send(SettingsCommand::Stop);
        let Some(worker) = self.worker.take() else {
            return true;
        };
        let (done, finished) = mpsc::channel();
        reap_worker(worker, Some(done));
        finished.recv_timeout(budget).is_ok()
    }
}

impl Drop for SettingsRuntime {
    fn drop(&mut self) {
        // Never join on the dropping thread: the runtime is owned by the UI
        // shell, and joining behind a queued DPAPI/file save froze the window
        // at close (#184). Mirror the detached reaper the other workers use.
        let _ = self.commands.send(SettingsCommand::Stop);
        if let Some(worker) = self.worker.take() {
            reap_worker(worker, None);
        }
    }
}

/// Join a stopped worker on a detached thread so the caller never blocks.
/// `done` (when supplied) receives one message once the join completes.
fn reap_worker(worker: thread::JoinHandle<()>, done: Option<mpsc::Sender<()>>) {
    let spawned = thread::Builder::new()
        .name("wfdiag-settings-reaper".to_string())
        .spawn(move || {
            let _ = worker.join();
            if let Some(done) = done {
                let _ = done.send(());
            }
        });
    if spawned.is_err() {
        // Thread creation failed: the worker still exits on its own after
        // `Stop`; leaking the handle is the only non-blocking option left.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_changes_only_the_fields_it_touched() {
        let stored = AppSettings {
            show_notifications: false,
            open_ai_api_key_set: true,
            codex_cli_path: Some("C:/codex.exe".into()),
            ..AppSettings::default()
        };
        // The dialog opened on an older document.
        let before = AppSettings {
            show_notifications: true,
            codex_cli_path: Some("C:/codex.exe".into()),
            ..AppSettings::default()
        };
        let mut after = before.clone();
        after.auto_save = !before.auto_save;
        after.codex_cli_path = None;
        let mut doc = stored.clone();
        doc.apply_edit(&before, &after);
        assert_eq!(doc.auto_save, after.auto_save);
        assert_eq!(doc.codex_cli_path, None);
        // Untouched fields keep the stored value, and keys stay as stored.
        assert!(!doc.show_notifications);
        assert!(doc.open_ai_api_key_set);
        assert_eq!(
            ProviderKeyId::parse(ProviderKeyId::Custom.wire()).ok(),
            Some(ProviderKeyId::Custom)
        );
        // A nested option: only the one changed is applied.
        let mut stored = AppSettings::default();
        stored.display.compact = true;
        let before = AppSettings::default();
        let mut after = before.clone();
        after.display.exact_values = !before.display.exact_values;
        stored.apply_edit(&before, &after);
        assert!(
            stored.display.compact,
            "a neighbour changed elsewhere is kept"
        );
        assert_eq!(stored.display.exact_values, after.display.exact_values);
    }

    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;
    use std::time::Duration;

    #[test]
    fn disk_fields_cannot_populate_passwords_or_replace_credentials_on_a_theme_change() {
        let (service, storage, credentials) = service();
        credentials
            .store(ProviderKeyId::OpenAI, "saved-credential")
            .unwrap();
        storage
            .save(
                br#"{
            "openAiApiKey":"obsolete", "anthropicApiKey":"obsolete",
            "geminiApiKey":"obsolete", "deepseekApiKey":"obsolete",
            "customApiKey":"obsolete", "customApiKeySet":true
        }"#,
            )
            .unwrap();
        let mut nonsecret = service.load_nonsecret_settings().unwrap();
        let mut loaded = service.load().unwrap();
        for provider in ProviderKeyId::ALL {
            assert!(nonsecret.key_fields(provider).0.is_none());
            assert!(loaded.key_fields(provider).0.is_none());
        }
        assert_eq!(
            loaded.provider_key_flags(),
            [true, false, false, false, false]
        );
        service
            .update(SettingsUpdate::Theme("light".into()))
            .unwrap();
        assert_eq!(
            credentials.load(ProviderKeyId::OpenAI).unwrap().as_deref(),
            Some("saved-credential")
        );
        assert_eq!(credentials.0.lock().unwrap().len(), 1);
        assert!(
            !String::from_utf8(storage.load().unwrap().unwrap())
                .unwrap()
                .contains("obsolete")
        );
    }

    #[test]
    fn previous_windows_ai_token_is_ignored_and_never_saved_again() {
        let mut document = serde_json::to_value(AppSettings::default()).unwrap();
        document["phiSilicaLafToken"] = "legacy-secret".into();
        document["preferredAIProvider"] = "phi_silica".into();
        let loaded: AppSettings = serde_json::from_value(document).unwrap();
        assert_eq!(loaded.preferred_ai_provider, "phi_silica");
        let saved = serde_json::to_string(&loaded).unwrap();
        assert!(!saved.contains("legacy-secret"));
        assert!(!saved.contains("phiSilicaLafToken"));
    }

    #[derive(Default)]
    struct MemorySettings(Mutex<Option<Vec<u8>>>);

    impl SettingsStorage for MemorySettings {
        fn load(&self) -> Result<Option<Vec<u8>>, SettingsError> {
            Ok(self.0.lock().unwrap().clone())
        }

        fn save(&self, serialized: &[u8]) -> Result<(), SettingsError> {
            *self.0.lock().unwrap() = Some(serialized.to_vec());
            Ok(())
        }
    }

    #[derive(Default)]
    struct MemoryCredentials(Mutex<HashMap<ProviderKeyId, String>>);

    impl CredentialStorage for MemoryCredentials {
        fn store(&self, provider: ProviderKeyId, key: &str) -> Result<(), SettingsError> {
            self.0.lock().unwrap().insert(provider, key.to_string());
            Ok(())
        }

        fn load(&self, provider: ProviderKeyId) -> Result<Option<String>, SettingsError> {
            Ok(self.0.lock().unwrap().get(&provider).cloned())
        }

        fn clear(&self, provider: ProviderKeyId) -> Result<(), SettingsError> {
            self.0.lock().unwrap().remove(&provider);
            Ok(())
        }
    }

    struct TextExportFormatValidator;

    impl SettingsValidator for TextExportFormatValidator {
        fn validate(&self, settings: &AppSettings) -> Result<(), SettingsError> {
            if settings.export_format == "text" {
                Ok(())
            } else {
                Err(SettingsError::Validation(format!(
                    "export format was not normalized: {}",
                    settings.export_format
                )))
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum CredentialCall {
        Load(ProviderKeyId),
        Store(ProviderKeyId),
        Clear(ProviderKeyId),
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum FailureTiming {
        Before,
        After,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct InjectedFailure {
        call: CredentialCall,
        timing: FailureTiming,
    }

    #[derive(Default)]
    struct FaultInjectingCredentials {
        values: Mutex<HashMap<ProviderKeyId, String>>,
        calls: Mutex<Vec<CredentialCall>>,
        failures: Mutex<VecDeque<InjectedFailure>>,
    }

    impl FaultInjectingCredentials {
        fn with_values(values: &[(ProviderKeyId, &str)]) -> Self {
            Self {
                values: Mutex::new(
                    values
                        .iter()
                        .map(|(provider, value)| (*provider, (*value).to_string()))
                        .collect(),
                ),
                ..Self::default()
            }
        }

        fn fail(&self, call: CredentialCall, timing: FailureTiming) {
            self.failures
                .lock()
                .unwrap()
                .push_back(InjectedFailure { call, timing });
        }

        fn should_fail(&self, call: CredentialCall, timing: FailureTiming) -> bool {
            let mut failures = self.failures.lock().unwrap();
            if failures
                .front()
                .is_some_and(|failure| failure.call == call && failure.timing == timing)
            {
                failures.pop_front();
                true
            } else {
                false
            }
        }

        fn record(&self, call: CredentialCall) {
            self.calls.lock().unwrap().push(call);
        }

        fn injected_error() -> SettingsError {
            SettingsError::Credential("injected failure".to_string())
        }

        fn values(&self) -> HashMap<ProviderKeyId, String> {
            self.values.lock().unwrap().clone()
        }

        fn calls(&self) -> Vec<CredentialCall> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl CredentialStorage for FaultInjectingCredentials {
        fn store(&self, provider: ProviderKeyId, key: &str) -> Result<(), SettingsError> {
            let call = CredentialCall::Store(provider);
            self.record(call);
            if self.should_fail(call, FailureTiming::Before) {
                return Err(Self::injected_error());
            }
            self.values
                .lock()
                .unwrap()
                .insert(provider, key.to_string());
            if self.should_fail(call, FailureTiming::After) {
                Err(Self::injected_error())
            } else {
                Ok(())
            }
        }

        fn load(&self, provider: ProviderKeyId) -> Result<Option<String>, SettingsError> {
            let call = CredentialCall::Load(provider);
            self.record(call);
            if self.should_fail(call, FailureTiming::Before) {
                return Err(Self::injected_error());
            }
            let value = self.values.lock().unwrap().get(&provider).cloned();
            if self.should_fail(call, FailureTiming::After) {
                Err(Self::injected_error())
            } else {
                Ok(value)
            }
        }

        fn clear(&self, provider: ProviderKeyId) -> Result<(), SettingsError> {
            let call = CredentialCall::Clear(provider);
            self.record(call);
            if self.should_fail(call, FailureTiming::Before) {
                return Err(Self::injected_error());
            }
            self.values.lock().unwrap().remove(&provider);
            if self.should_fail(call, FailureTiming::After) {
                Err(Self::injected_error())
            } else {
                Ok(())
            }
        }
    }

    fn service() -> (SettingsService, Arc<MemorySettings>, Arc<MemoryCredentials>) {
        let settings = Arc::new(MemorySettings::default());
        let credentials = Arc::new(MemoryCredentials::default());
        (
            SettingsService::new(
                settings.clone(),
                credentials.clone(),
                Arc::new(AllowAllSettings),
            ),
            settings,
            credentials,
        )
    }

    fn fault_service(
        credentials: Arc<FaultInjectingCredentials>,
    ) -> (SettingsService, Arc<MemorySettings>) {
        let settings = Arc::new(MemorySettings::default());
        (
            SettingsService::new(settings.clone(), credentials, Arc::new(AllowAllSettings)),
            settings,
        )
    }

    #[test]
    fn nav_rail_collapsed_defaults_false_for_new_and_legacy_settings() {
        assert!(!AppSettings::default().nav_rail_collapsed);

        let empty_legacy: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(!empty_legacy.nav_rail_collapsed);

        let populated_legacy: AppSettings = serde_json::from_str(
            r#"{
                "theme": "light",
                "closeToTray": true,
                "preferredAIProvider": "openai"
            }"#,
        )
        .unwrap();
        assert!(!populated_legacy.nav_rail_collapsed);
        assert_eq!(populated_legacy.theme, "light");
        assert!(populated_legacy.close_to_tray);
        assert_eq!(populated_legacy.preferred_ai_provider, "openai");
    }

    #[test]
    fn nav_rail_collapsed_serializes_with_canonical_camel_case_and_round_trips() {
        let collapsed = AppSettings {
            nav_rail_collapsed: true,
            ..AppSettings::default()
        };

        let serialized = serde_json::to_value(&collapsed).unwrap();
        assert_eq!(serialized["navRailCollapsed"], true);
        assert!(serialized.get("nav_rail_collapsed").is_none());
        assert_eq!(
            serde_json::from_value::<AppSettings>(serialized).unwrap(),
            collapsed
        );

        let expanded = serde_json::to_value(AppSettings::default()).unwrap();
        assert_eq!(expanded["navRailCollapsed"], false);
    }

    #[test]
    fn legacy_empty_or_txt_export_format_loads_as_visible_text_selection() {
        for (persisted, expected) in [
            (r#"{"exportFormat":""}"#, "text"),
            (r#"{"exportFormat":"TXT"}"#, "text"),
            (r#"{"exportFormat":" JSON "}"#, "json"),
            (r#"{"exportFormat":"unsupported"}"#, "text"),
        ] {
            let settings_store = Arc::new(MemorySettings(Mutex::new(Some(
                persisted.as_bytes().to_vec(),
            ))));
            let service = SettingsService::new(
                settings_store,
                Arc::new(MemoryCredentials::default()),
                Arc::new(AllowAllSettings),
            );
            assert_eq!(
                service.load_nonsecret_settings().unwrap().export_format,
                expected,
                "persisted value: {persisted}"
            );
        }
    }

    #[test]
    fn save_normalizes_empty_and_invalid_export_formats_before_validation_and_persistence() {
        for raw in ["", "unsupported"] {
            let settings_store = Arc::new(MemorySettings::default());
            let service = SettingsService::new(
                settings_store.clone(),
                Arc::new(MemoryCredentials::default()),
                Arc::new(TextExportFormatValidator),
            );
            let settings = AppSettings {
                export_format: raw.to_string(),
                ..AppSettings::default()
            };

            service.save(&settings).unwrap();

            let bytes = settings_store.0.lock().unwrap().clone().unwrap();
            let persisted: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                persisted["exportFormat"].as_str(),
                Some("text"),
                "input: {raw:?}"
            );
        }
    }

    #[test]
    fn legacy_pdf_export_format_becomes_printable_html() {
        let mut settings = AppSettings {
            export_format: " PDF ".to_string(),
            ..AppSettings::default()
        };
        settings.normalize_persisted_values();
        assert_eq!(settings.export_format, "html");
    }

    #[test]
    fn update_returns_and_persists_text_for_empty_and_invalid_export_formats() {
        for raw in ["", "unsupported"] {
            let (service, settings_store, _) = service();

            let updated = service
                .update(SettingsUpdate::ExportFormat(raw.to_string()))
                .unwrap();

            assert_eq!(updated.export_format, "text", "input: {raw:?}");
            let bytes = settings_store.0.lock().unwrap().clone().unwrap();
            let persisted: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                persisted["exportFormat"].as_str(),
                Some("text"),
                "input: {raw:?}"
            );
        }
    }

    #[test]
    fn a_byte_order_mark_from_a_text_editor_does_not_make_settings_unreadable() {
        let (service, settings_store, _) = service();
        let mut document = b"\xEF\xBB\xBF".to_vec();
        document.extend_from_slice(br#"{"historyLimit":500,"aiEnabled":false,"autoSave":false}"#);
        *settings_store.0.lock().unwrap() = Some(document);
        let loaded = service.load().unwrap();
        assert_eq!(loaded.history_limit, 500);
        assert!(!loaded.ai_enabled);
        assert!(!loaded.auto_save);
        // Anything else in front of the document is still an error, not a
        // silent return to defaults.
        *settings_store.0.lock().unwrap() = Some(b"\xEF\xBB{}".to_vec());
        assert!(service.load().is_err());
    }

    #[test]
    fn nav_rail_collapsed_survives_disk_projection_and_service_persistence() {
        let (service, settings_store, _) = service();
        let settings = AppSettings {
            nav_rail_collapsed: true,
            open_ai_api_key: Some("secret-not-json".to_string()),
            ..AppSettings::default()
        };

        let disk = settings.for_disk();
        assert!(disk.nav_rail_collapsed);
        assert!(disk.open_ai_api_key.is_none());
        service.save(&settings).unwrap();

        let persisted =
            String::from_utf8(settings_store.0.lock().unwrap().clone().unwrap()).unwrap();
        assert!(persisted.contains(r#""navRailCollapsed": true"#));
        assert!(!persisted.contains("secret-not-json"));
        assert!(service.load().unwrap().nav_rail_collapsed);
    }

    #[test]
    fn nav_rail_collapsed_rejects_malformed_values_instead_of_changing_the_default() {
        for malformed in [
            r#"{"navRailCollapsed":"true"}"#,
            r#"{"navRailCollapsed":1}"#,
            r#"{"navRailCollapsed":null}"#,
            r#"{"navRailCollapsed":{}}"#,
        ] {
            assert!(
                serde_json::from_str::<AppSettings>(malformed).is_err(),
                "accepted malformed settings: {malformed}"
            );
        }

        let settings_store = Arc::new(MemorySettings(Mutex::new(Some(
            br#"{"navRailCollapsed":"collapsed"}"#.to_vec(),
        ))));
        let service = SettingsService::new(
            settings_store,
            Arc::new(MemoryCredentials::default()),
            Arc::new(AllowAllSettings),
        );
        assert!(matches!(
            service.load_nonsecret_settings(),
            Err(SettingsError::Serialization(_))
        ));
    }

    #[test]
    fn save_routes_secrets_out_of_json_and_load_returns_flags_only() {
        let (service, settings_store, _) = service();
        let settings = AppSettings {
            open_ai_api_key: Some("sk-secret".to_string()),
            anthropic_api_key: Some("ant-secret".to_string()),
            ..AppSettings::default()
        };
        service.save(&settings).unwrap();
        let bytes = settings_store.0.lock().unwrap().clone().unwrap();
        let json = String::from_utf8(bytes).unwrap();
        assert!(!json.contains("sk-secret"));
        assert!(!json.contains("ant-secret"));
        // Preserve the shipping schema: availability fields remain present but
        // are always persisted as false and re-derived from secure storage.
        assert!(json.contains("\"openAiApiKeySet\": false"));

        let loaded = service.load().unwrap();
        assert!(loaded.open_ai_api_key.is_none());
        assert!(loaded.anthropic_api_key.is_none());
        assert!(loaded.open_ai_api_key_set);
        assert!(loaded.anthropic_api_key_set);
    }

    #[test]
    fn display_preferences_round_trip_independently_of_every_permission() {
        let (service, _, _) = service();
        let original = AppSettings {
            ai_enabled: false,
            network_tests_enabled: false,
            auto_fix_safe_issues: false,
            assistant_may_run_safe_fixes: false,
            proactive_monitoring: false,
            retain_history: false,
            auto_save: false,
            ..AppSettings::default()
        };
        service.save(&original).unwrap();
        let display = DisplayOptions {
            favorite: Metric::Latency,
            compact: true,
            exact_values: true,
            reduce_motion: true,
        };
        let updated = service.update(SettingsUpdate::Display(display)).unwrap();
        let restored = service.load_nonsecret_settings().unwrap();
        assert_eq!(restored.display, display);
        assert_eq!(updated.display, display);
        let mut expected = original;
        expected.display = display;
        assert_eq!(
            serde_json::to_value(restored).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
        let old: AppSettings =
            serde_json::from_str(r#"{"theme":"dark","networkTestsEnabled":false}"#).unwrap();
        assert_eq!(old.display, DisplayOptions::default());
        assert!(!old.network_tests_enabled);
    }
    #[test]
    fn process_views_round_trip_without_adding_private_data_or_authority() {
        use wfdiag_process_core::{Column, Mode, Preferences, Speed};
        let (store, _, _) = service();
        let original = AppSettings {
            theme: "light".into(),
            history_limit: 6,
            ai_enabled: false,
            ..AppSettings::default()
        };
        store.save(&original).unwrap();
        let mut prefs = Preferences {
            mode: Mode::Tree,
            speed: Speed::Fast,
            ..Preferences::default()
        };
        let first = prefs.tree.columns[0];
        prefs.tree.columns.extend([first, first]);
        prefs.tree.columns[0].width = u16::MAX;
        prefs.tree.sort_by(Column::Gpu);
        let update = store
            .update(SettingsUpdate::Processes(Box::new(prefs)))
            .unwrap();
        let saved = store.load().unwrap();
        assert_eq!(update.processes, saved.processes);
        assert_eq!(saved.processes.mode, Mode::Tree);
        assert_eq!(saved.processes.speed, Speed::Fast);
        assert_eq!(saved.processes.tree.columns[0].width, 640);
        assert_eq!(
            saved
                .processes
                .tree
                .columns
                .iter()
                .filter(|s| s.column == Column::Name)
                .count(),
            1
        );
        assert_eq!(saved.processes.tree.sort, Column::Gpu);
        assert_eq!(saved.processes.list, Preferences::default().list);
        let mut expected = original;
        expected.processes = saved.processes.clone();
        assert_eq!(
            serde_json::to_value(&saved).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
        let document = serde_json::to_value(&saved).unwrap();
        let view = document["processes"].as_object().unwrap();
        assert_eq!(view.len(), 5);
        for key in ["mode", "speed", "list", "tree", "io"] {
            assert!(view.contains_key(key));
        }
        let previous: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(previous.processes, Preferences::default());
    }

    #[test]
    fn update_is_typed_and_preserves_unrelated_fields() {
        let (service, _, _) = service();
        let initial = AppSettings {
            custom_model: Some("existing-model".to_string()),
            ..AppSettings::default()
        };
        service.save(&initial).unwrap();
        let updated = service
            .update(SettingsUpdate::CloudFallbackPolicy(
                CloudFallbackPolicy::Never,
            ))
            .unwrap();
        assert_eq!(updated.cloud_fallback_policy, CloudFallbackPolicy::Never);
        assert_eq!(updated.custom_model.as_deref(), Some("existing-model"));
    }

    #[test]
    fn provider_ids_are_closed_and_keep_shipping_names() {
        assert_eq!(
            ProviderKeyId::parse("custom_openai"),
            Ok(ProviderKeyId::Custom)
        );
        assert!(ProviderKeyId::parse("../escape").is_err());
        assert_eq!(
            ProviderKeyId::OpenAI.credential_filename(),
            "credentials.bin"
        );
        assert_eq!(ProviderKeyId::OpenAI.keyring_user(), "openai_api_key");
    }

    struct RejectAll;
    impl SettingsValidator for RejectAll {
        fn validate(&self, _settings: &AppSettings) -> Result<(), SettingsError> {
            Err(SettingsError::Validation("rejected".to_string()))
        }
    }

    #[test]
    fn validation_happens_before_any_secret_or_settings_write() {
        let settings = Arc::new(MemorySettings::default());
        let credentials = Arc::new(MemoryCredentials::default());
        let service =
            SettingsService::new(settings.clone(), credentials.clone(), Arc::new(RejectAll));
        let candidate = AppSettings {
            open_ai_api_key: Some("must-not-write".to_string()),
            ..AppSettings::default()
        };
        assert!(service.save(&candidate).is_err());
        assert!(settings.0.lock().unwrap().is_none());
        assert_eq!(credentials.0.lock().unwrap().len(), 0);
    }

    #[derive(Default)]
    struct RejectFirstWrite(std::sync::atomic::AtomicBool);

    impl SettingsStorage for RejectFirstWrite {
        fn load(&self) -> Result<Option<Vec<u8>>, SettingsError> {
            Ok(None)
        }

        fn save(&self, _: &[u8]) -> Result<(), SettingsError> {
            if self.0.swap(true, std::sync::atomic::Ordering::SeqCst) {
                Ok(())
            } else {
                Err(SettingsError::Storage("test write failed".into()))
            }
        }
    }

    #[test]
    fn saving_keys_keeps_the_transaction_lock_until_the_document_write_finishes() {
        struct DuringSave(Arc<Mutex<()>>);
        impl SettingsStorage for DuringSave {
            fn load(&self) -> Result<Option<Vec<u8>>, SettingsError> {
                Ok(None)
            }

            fn save(&self, _: &[u8]) -> Result<(), SettingsError> {
                assert!(matches!(
                    self.0.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                ));
                Err(SettingsError::Storage("full".into()))
            }
        }
        let lock = Arc::new(Mutex::new(()));
        let mut service = SettingsService::new(
            Arc::new(DuringSave(lock.clone())),
            Arc::new(MemoryCredentials::default()),
            Arc::new(AllowAllSettings),
        );
        service.credential_transaction_lock = lock;
        let payload = AppSettings {
            open_ai_api_key: Some("transient".into()),
            ..AppSettings::default()
        };
        assert!(matches!(
            service.save(&payload),
            Err(SettingsError::Storage(_))
        ));
        assert!(!service.provider_key_is_set(ProviderKeyId::OpenAI).unwrap());
    }

    #[test]
    fn a_failed_rollback_after_a_document_error_warns_without_echoing_key_values() {
        let credentials = Arc::new(FaultInjectingCredentials::default());
        // The store succeeds, but clearing it after a failed settings write fails.
        credentials.fail(
            CredentialCall::Clear(ProviderKeyId::OpenAI),
            FailureTiming::Before,
        );
        let service = SettingsService::new(
            Arc::new(RejectFirstWrite::default()),
            credentials.clone(),
            Arc::new(AllowAllSettings),
        );
        let payload = AppSettings {
            open_ai_api_key: Some("mock-private-value".into()),
            anthropic_api_key: Some("another".into()),
            ..AppSettings::default()
        };
        let error = service.save(&payload).unwrap_err();
        assert!(credentials.values().contains_key(&ProviderKeyId::OpenAI));
        assert!(!credentials.values().contains_key(&ProviderKeyId::Anthropic));
        assert!(matches!(error, SettingsError::Credential(_)));
        assert!(error.to_string().contains("restore"));
        assert!(!error.to_string().contains("mock-private-value"));
    }

    #[test]
    fn a_rejected_dialog_save_restores_keys_and_retry_uses_the_latest_drafts() {
        use ProviderKeyId::{Gemini, OpenAI};
        let storage = Arc::new(RejectFirstWrite::default());
        let credentials = Arc::new(FaultInjectingCredentials::with_values(&[
            (OpenAI, "previous"),
            (Gemini, "old"),
        ]));
        let service =
            SettingsService::new(storage, credentials.clone(), Arc::new(AllowAllSettings));
        let saved = service.load().unwrap();
        let mut draft = saved.clone();
        let mut edits = ProviderKeyDrafts::default();
        edits.edit(OpenAI, "first-draft".into(), &mut draft, &saved);
        assert!(edits.stage(OpenAI, &mut draft));
        edits.remove(Gemini, &mut draft);
        assert!(matches!(
            service.save(&edits.submission(&draft)),
            Err(SettingsError::Storage(_))
        ));
        assert_eq!(credentials.values()[&OpenAI], "previous");
        assert_eq!(credentials.values()[&Gemini], "old");
        let before = credentials.calls().len();
        edits.edit(OpenAI, "latest-draft".into(), &mut draft, &saved);
        service.save(&edits.submission(&draft)).unwrap();
        assert_eq!(credentials.values()[&OpenAI], "latest-draft");
        assert!(!credentials.values().contains_key(&Gemini));
        assert_eq!(
            &credentials.calls()[before..],
            [
                CredentialCall::Load(OpenAI),
                CredentialCall::Load(Gemini),
                CredentialCall::Store(OpenAI),
                CredentialCall::Clear(Gemini)
            ]
        );
    }

    #[test]
    fn dialog_key_edits_save_only_the_final_value_and_require_explicit_removal() {
        let (service, document, credentials) = service();
        for provider in ProviderKeyId::ALL {
            service.store_provider_key(provider, "original").unwrap();
            let saved = service.load().unwrap();
            let mut draft = saved.clone();
            let mut edits = ProviderKeyDrafts::default();
            edits.edit(provider, "first".into(), &mut draft, &saved);
            assert!(edits.stage(provider, &mut draft));
            edits.edit(provider, String::new(), &mut draft, &saved);
            assert!(edits.submission(&draft).key_fields(provider).0.is_none());
            assert!(draft.provider_key_flags()[provider.index()]);
            edits.remove(provider, &mut draft);
            edits.edit(provider, String::new(), &mut draft, &saved);
            assert!(!draft.provider_key_flags()[provider.index()]);
            assert_eq!(
                edits.submission(&draft).key_fields(provider).0.as_deref(),
                Some("")
            );
            edits.edit(provider, "second".into(), &mut draft, &saved);
            assert!(edits.stage(provider, &mut draft));
            edits.edit(provider, "  final-draft  ".into(), &mut draft, &saved);
            assert_eq!(
                credentials.load(provider).unwrap().as_deref(),
                Some("original")
            );
            service.save(&edits.submission(&draft)).unwrap();
            assert_eq!(
                credentials.load(provider).unwrap().as_deref(),
                Some("final-draft")
            );
            assert!(
                !String::from_utf8(document.load().unwrap().unwrap())
                    .unwrap()
                    .contains("final-draft")
            );
            edits.remove(provider, &mut draft);
            service.save(&edits.submission(&draft)).unwrap();
            assert!(!credentials.is_set(provider).unwrap());
        }
    }

    #[test]
    fn credential_transaction_staging_and_discard_never_touch_storage_or_reveal_secrets() {
        let credentials = Arc::new(FaultInjectingCredentials::with_values(&[(
            ProviderKeyId::OpenAI,
            "old-openai",
        )]));
        let (service, settings) = fault_service(credentials.clone());
        let mut transaction = ProviderCredentialTransaction::new();

        transaction.stage_store(ProviderKeyId::OpenAI, "new-secret-never-log");
        transaction.stage_clear(ProviderKeyId::Anthropic);
        assert_eq!(transaction.len(), 2);
        assert_eq!(
            transaction.staged_action(ProviderKeyId::OpenAI),
            Some(ProviderCredentialAction::Store)
        );
        assert_eq!(
            transaction.staged_action(ProviderKeyId::Anthropic),
            Some(ProviderCredentialAction::Clear)
        );
        assert!(!format!("{transaction:?}").contains("new-secret-never-log"));
        assert_eq!(credentials.calls(), [] as [tests::CredentialCall; 0]);
        assert!(settings.0.lock().unwrap().is_none());

        transaction.unstage(ProviderKeyId::Anthropic);
        transaction.discard();
        assert_eq!(transaction.len(), 0);
        service.commit_provider_credentials(&transaction).unwrap();
        assert_eq!(credentials.calls(), [] as [tests::CredentialCall; 0]);
        assert_eq!(
            credentials
                .values()
                .get(&ProviderKeyId::OpenAI)
                .map(String::as_str),
            Some("old-openai")
        );
    }

    #[test]
    fn credential_transaction_commits_set_and_clear_in_fixed_order_without_settings_json() {
        let credentials = Arc::new(FaultInjectingCredentials::with_values(&[
            (ProviderKeyId::OpenAI, "old-openai"),
            (ProviderKeyId::Anthropic, "old-anthropic"),
            (ProviderKeyId::Custom, "untouched-custom"),
        ]));
        let (service, settings) = fault_service(credentials.clone());
        let mut transaction = ProviderCredentialTransaction::new();
        transaction.stage_clear(ProviderKeyId::Anthropic);
        transaction.stage_store(ProviderKeyId::OpenAI, "new-openai");

        service.commit_provider_credentials(&transaction).unwrap();

        let values = credentials.values();
        assert_eq!(
            values.get(&ProviderKeyId::OpenAI).map(String::as_str),
            Some("new-openai")
        );
        assert!(!values.contains_key(&ProviderKeyId::Anthropic));
        assert_eq!(
            values.get(&ProviderKeyId::Custom).map(String::as_str),
            Some("untouched-custom")
        );
        assert_eq!(
            credentials.calls(),
            vec![
                CredentialCall::Load(ProviderKeyId::OpenAI),
                CredentialCall::Load(ProviderKeyId::Anthropic),
                CredentialCall::Store(ProviderKeyId::OpenAI),
                CredentialCall::Clear(ProviderKeyId::Anthropic),
            ]
        );
        assert!(settings.0.lock().unwrap().is_none());
    }

    #[test]
    fn credential_transaction_snapshot_failure_performs_no_writes() {
        let credentials = Arc::new(FaultInjectingCredentials::with_values(&[
            (ProviderKeyId::OpenAI, "old-openai"),
            (ProviderKeyId::Anthropic, "old-anthropic"),
        ]));
        credentials.fail(
            CredentialCall::Load(ProviderKeyId::Anthropic),
            FailureTiming::Before,
        );
        let (service, _) = fault_service(credentials.clone());
        let mut transaction = ProviderCredentialTransaction::new();
        transaction.stage_store(ProviderKeyId::OpenAI, "new-openai");
        transaction.stage_store(ProviderKeyId::Anthropic, "new-anthropic");

        let error = service
            .commit_provider_credentials(&transaction)
            .unwrap_err();

        assert!(matches!(
            error,
            ProviderCredentialTransactionError::Snapshot {
                provider: ProviderKeyId::Anthropic,
                ..
            }
        ));
        assert!(error.storage_restored());
        assert_eq!(
            credentials.calls(),
            vec![
                CredentialCall::Load(ProviderKeyId::OpenAI),
                CredentialCall::Load(ProviderKeyId::Anthropic),
            ]
        );
        let values = credentials.values();
        assert_eq!(
            values.get(&ProviderKeyId::OpenAI).map(String::as_str),
            Some("old-openai")
        );
        assert_eq!(
            values.get(&ProviderKeyId::Anthropic).map(String::as_str),
            Some("old-anthropic")
        );
    }

    #[test]
    fn credential_transaction_rolls_back_a_partial_apply_in_reverse_order() {
        let credentials = Arc::new(FaultInjectingCredentials::with_values(&[
            (ProviderKeyId::OpenAI, "old-openai"),
            (ProviderKeyId::Anthropic, "old-anthropic"),
        ]));
        credentials.fail(
            CredentialCall::Store(ProviderKeyId::Anthropic),
            FailureTiming::After,
        );
        let (service, _) = fault_service(credentials.clone());
        let mut transaction = ProviderCredentialTransaction::new();
        transaction.stage_store(ProviderKeyId::OpenAI, "new-openai-never-log");
        transaction.stage_store(ProviderKeyId::Anthropic, "new-anthropic-never-log");

        let error = service
            .commit_provider_credentials(&transaction)
            .unwrap_err();

        assert!(matches!(
            error,
            ProviderCredentialTransactionError::Apply {
                provider: ProviderKeyId::Anthropic,
                ..
            }
        ));
        assert!(error.storage_restored());
        let rendered = format!("{error:?} {error}");
        assert!(!rendered.contains("new-openai-never-log"));
        assert!(!rendered.contains("new-anthropic-never-log"));
        let values = credentials.values();
        assert_eq!(
            values.get(&ProviderKeyId::OpenAI).map(String::as_str),
            Some("old-openai")
        );
        assert_eq!(
            values.get(&ProviderKeyId::Anthropic).map(String::as_str),
            Some("old-anthropic")
        );
        assert_eq!(
            credentials.calls(),
            vec![
                CredentialCall::Load(ProviderKeyId::OpenAI),
                CredentialCall::Load(ProviderKeyId::Anthropic),
                CredentialCall::Store(ProviderKeyId::OpenAI),
                CredentialCall::Store(ProviderKeyId::Anthropic),
                CredentialCall::Store(ProviderKeyId::Anthropic),
                CredentialCall::Store(ProviderKeyId::OpenAI),
            ]
        );
    }

    #[test]
    fn credential_transaction_reports_incomplete_rollback_and_keeps_compensating() {
        let credentials = Arc::new(FaultInjectingCredentials::with_values(&[
            (ProviderKeyId::OpenAI, "old-openai"),
            (ProviderKeyId::Anthropic, "old-anthropic"),
        ]));
        credentials.fail(
            CredentialCall::Store(ProviderKeyId::Anthropic),
            FailureTiming::After,
        );
        credentials.fail(
            CredentialCall::Store(ProviderKeyId::Anthropic),
            FailureTiming::Before,
        );
        let (service, _) = fault_service(credentials.clone());
        let mut transaction = ProviderCredentialTransaction::new();
        transaction.stage_store(ProviderKeyId::OpenAI, "new-openai");
        transaction.stage_store(ProviderKeyId::Anthropic, "new-anthropic");

        let error = service
            .commit_provider_credentials(&transaction)
            .unwrap_err();

        let ProviderCredentialTransactionError::Rollback {
            provider,
            rollback_failures,
            ..
        } = &error
        else {
            panic!("expected rollback error, got {error:?}");
        };
        assert_eq!(*provider, ProviderKeyId::Anthropic);
        assert_eq!(rollback_failures.len(), 1);
        assert_eq!(rollback_failures[0].provider, ProviderKeyId::Anthropic);
        assert!(!error.storage_restored());
        let values = credentials.values();
        assert_eq!(
            values.get(&ProviderKeyId::OpenAI).map(String::as_str),
            Some("old-openai")
        );
        assert_eq!(
            values.get(&ProviderKeyId::Anthropic).map(String::as_str),
            Some("new-anthropic")
        );
        assert_eq!(
            credentials.calls().last(),
            Some(&CredentialCall::Store(ProviderKeyId::OpenAI))
        );
    }

    #[test]
    fn legacy_save_uses_atomic_credential_commit_before_writing_settings() {
        let credentials = Arc::new(FaultInjectingCredentials::with_values(&[
            (ProviderKeyId::OpenAI, "old-openai"),
            (ProviderKeyId::Anthropic, "old-anthropic"),
        ]));
        credentials.fail(
            CredentialCall::Store(ProviderKeyId::Anthropic),
            FailureTiming::After,
        );
        let (service, settings) = fault_service(credentials.clone());
        let candidate = AppSettings {
            open_ai_api_key: Some("new-openai".to_string()),
            anthropic_api_key: Some("new-anthropic".to_string()),
            ..AppSettings::default()
        };

        assert!(service.save(&candidate).is_err());

        assert!(settings.0.lock().unwrap().is_none());
        let values = credentials.values();
        assert_eq!(
            values.get(&ProviderKeyId::OpenAI).map(String::as_str),
            Some("old-openai")
        );
        assert_eq!(
            values.get(&ProviderKeyId::Anthropic).map(String::as_str),
            Some("old-anthropic")
        );
    }

    #[test]
    fn runtime_commits_a_redacted_credential_transaction_off_thread() {
        let (service, _, credentials) = service();
        let (runtime, events) = SettingsRuntime::start(service).unwrap();
        let mut transaction = ProviderCredentialTransaction::new();
        transaction.stage_store(ProviderKeyId::Gemini, "runtime-secret-never-log");
        let command = SettingsCommand::CommitProviderCredentials {
            request_id: 19,
            transaction,
        };
        assert!(!format!("{command:?}").contains("runtime-secret-never-log"));

        runtime.send(command).unwrap();

        match events.recv_timeout(Duration::from_secs(1)).unwrap() {
            SettingsEvent::ProviderCredentialsCommitted { request_id, result } => {
                assert_eq!(request_id, 19);
                result.unwrap();
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert_eq!(
            credentials
                .0
                .lock()
                .unwrap()
                .get(&ProviderKeyId::Gemini)
                .map(String::as_str),
            Some("runtime-secret-never-log")
        );
        drop(runtime);
    }

    #[test]
    fn runtime_executes_commands_off_caller_thread() {
        let (service, _, _) = service();
        let (runtime, events) = SettingsRuntime::start(service).unwrap();
        runtime
            .send(SettingsCommand::Update {
                request_id: 7,
                update: SettingsUpdate::Theme("light".to_string()),
            })
            .unwrap();
        match events.recv_timeout(Duration::from_secs(1)).unwrap() {
            SettingsEvent::Updated { request_id, result } => {
                assert_eq!(request_id, 7);
                assert_eq!(result.unwrap().theme, "light");
            }
            other => panic!("unexpected event: {other:?}"),
        }
        drop(runtime);
    }

    #[test]
    fn provider_model_update_persists_and_clears_per_provider() {
        let (service, _, _) = service();
        let updated = service
            .update(SettingsUpdate::ProviderModel {
                provider: "openai".to_string(),
                model: Some("  gpt-5.4  ".to_string()),
            })
            .unwrap();
        assert_eq!(updated.open_ai_model.as_deref(), Some("gpt-5.4"));

        let cleared = service
            .update(SettingsUpdate::ProviderModel {
                provider: "openai".to_string(),
                model: Some("   ".to_string()),
            })
            .unwrap();
        assert_eq!(cleared.open_ai_model, None);

        let ollama = service
            .update(SettingsUpdate::ProviderModel {
                provider: "ollama".to_string(),
                model: Some("llama3.2".to_string()),
            })
            .unwrap();
        assert_eq!(ollama.ollama_model.as_deref(), Some("llama3.2"));
    }

    #[test]
    fn event_driven_runtime_wakes_only_after_delivery() {
        let (service, _, _) = service();
        let (wake_tx, wake_rx) = mpsc::channel();
        let (runtime, events) = SettingsRuntime::start_with_wake(
            service,
            Arc::new(move || {
                let _ = wake_tx.send(());
            }),
        )
        .unwrap();

        runtime
            .send(SettingsCommand::Load { request_id: 23 })
            .unwrap();
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(1)).unwrap(),
            SettingsEvent::Loaded { request_id: 23, .. }
        ));
        wake_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("accepted settings event wakes the native dispatcher");
        assert!(wake_rx.try_recv().is_err());
        drop(runtime);
    }

    /// Settings storage whose `save` parks until the test releases it, so a
    /// runtime can be torn down while its worker is genuinely busy (#184).
    struct StalledSettings {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl SettingsStorage for StalledSettings {
        fn load(&self) -> Result<Option<Vec<u8>>, SettingsError> {
            Ok(None)
        }

        fn save(&self, _serialized: &[u8]) -> Result<(), SettingsError> {
            let _ = self.entered.send(());
            let _ = self.release.lock().unwrap().recv();
            Ok(())
        }
    }

    /// Starts a runtime whose worker is parked inside a `Save`; the returned
    /// sender releases it.
    fn stalled_runtime() -> (
        SettingsRuntime,
        mpsc::Receiver<SettingsEvent>,
        mpsc::Sender<()>,
    ) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let storage = Arc::new(StalledSettings {
            entered: entered_tx,
            release: Mutex::new(release_rx),
        });
        let service = SettingsService::new(
            storage,
            Arc::new(MemoryCredentials::default()),
            Arc::new(AllowAllSettings),
        );
        let (runtime, events) = SettingsRuntime::start(service).unwrap();
        runtime
            .send(SettingsCommand::Save {
                request_id: 1,
                settings: Box::new(AppSettings::default()),
            })
            .unwrap();
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker entered the stalled save");
        (runtime, events, release_tx)
    }

    #[test]
    fn runtime_stop_and_join_reports_an_idle_worker_within_budget() {
        let (service, _, _) = service();
        let (mut runtime, _events) = SettingsRuntime::start(service).unwrap();
        assert!(runtime.stop_and_join(Duration::from_secs(2)));
        // Once the worker handle is gone a second call is a no-op.
        assert!(runtime.stop_and_join(Duration::from_millis(1)));
    }

    #[test]
    fn runtime_drop_never_blocks_behind_a_stalled_save() {
        let (runtime, events, release) = stalled_runtime();
        let started = std::time::Instant::now();
        drop(runtime);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "drop joined the stalled worker inline: {:?}",
            started.elapsed()
        );
        // Releasing the save lets the worker finish its queued work and stop
        // on its own; the completion still reaches the event channel.
        release.send(()).unwrap();
        let event = events.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            format!("{event:?}").contains("request_id: 1"),
            "unexpected event: {event:?}"
        );
    }

    #[test]
    fn typed_provider_text_is_trimmed_only_at_its_ends() {
        let mut settings = AppSettings {
            claude_cli_path: Some(r"  C:\Program Files\Claude\claude.exe ".to_string()),
            ollama_model: Some("   ".to_string()),
            ..AppSettings::default()
        };
        settings.trim_provider_text();
        assert_eq!(
            settings.claude_cli_path.as_deref(),
            Some(r"C:\Program Files\Claude\claude.exe")
        );
        assert_eq!(settings.ollama_model, None);
    }

    #[test]
    fn runtime_stop_and_join_times_out_on_a_stalled_worker_then_reaps_it() {
        let (mut runtime, _events, release) = stalled_runtime();
        let started = std::time::Instant::now();
        assert!(!runtime.stop_and_join(Duration::from_millis(100)));
        assert!(started.elapsed() < Duration::from_millis(500));
        release.send(()).unwrap();
        // The worker handle has already been handed to the detached reaper.
        assert!(runtime.stop_and_join(Duration::from_millis(1)));
    }
}
