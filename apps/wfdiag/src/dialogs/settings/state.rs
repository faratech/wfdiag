//! The Settings dialog's own state and message alphabet.
//!
//! The draft is the dialog's — it is what the user is editing and has not
//! committed. The persisted document lives in
//! [`crate::app::shell::ShellState::settings`]; persistence, validation and
//! the credential transaction all belong to the engine.

#![deny(unsafe_code)]

use crate::app::consts::PROVIDER_SETUP_LABELS;
use wfdiag_app::domain::catalog::CatalogState;
use wfdiag_app::domain::subscriptions::{AccountState, InstallPrompt};
use wfdiag_native_ai_chat::workers::subscription_install::SubscriptionInstallProgress;
use wfdiag_native_settings::{AppSettings, ProviderKeyDrafts};

pub(crate) use wfdiag_app::domain::navigation::SettingsSection;

/// Everything the Settings dialog renders.
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct SettingsDialog {
    pub(crate) ondevice_setup: wfdiag_app::snapshot_ai::OnDeviceSetup,
    pub(crate) chatgpt: wfdiag_native_chatgpt::AccountSnapshot,
    pub(crate) open: bool,
    /// The section the rail has selected (view state only; never persisted).
    pub(crate) section: SettingsSection,
    pub(crate) draft: AppSettings,
    pub(crate) epoch: u64,
    /// The dialog epoch of the Save that is still being persisted.
    pub(crate) save_epoch: Option<u64>,
    pub(crate) loading: bool,
    pub(crate) saving: bool,
    pub(crate) error: Option<String>,
    pub(crate) save_error: Option<String>,
    /// The draft before the first change not yet written (typed text goes
    /// with the next change or when Settings closes).
    pub(crate) edit_base: Option<wfdiag_native_settings::AppSettings>,
    /// Done was chosen while a change could not be sent. Choosing it again
    /// discards that change, so Settings can always be closed.
    pub(crate) close_refused: bool,
    /// The draft as Settings opened (or after a refused change): what the
    /// person changed since is merged onto every newly saved document.
    pub(crate) open_base: wfdiag_native_settings::AppSettings,
    /// Typed updates sent and not yet answered (for "Saving…" only).
    pub(crate) edits_in_flight: u32,
    /// The key row being stored (true) or cleared (false).
    pub(crate) key_in_flight: Option<(wfdiag_native_settings::ProviderKeyId, bool)>,

    // ---- provider setup ---------------------------------------------------
    pub(crate) provider_key_drafts: ProviderKeyDrafts,
    pub(crate) provider_setup_index: usize,
    pub(crate) provider_catalogs: Vec<CatalogState>,

    // ---- subscription CLIs ------------------------------------------------
    pub(crate) subscription_auth_error: Option<String>,
    pub(crate) subscription_auth_states: Vec<AccountState>,
    pub(crate) subscription_install_prompt: Option<InstallPrompt>,
    pub(crate) subscription_install_progress: Option<SubscriptionInstallProgress>,
    pub(crate) subscription_install_error: Option<String>,
    pub(crate) subscription_install_busy: bool,
}

impl SettingsDialog {
    /// The first frame's dialog, before anything is edited.
    pub(crate) fn new(defaults: AppSettings, open: bool, provider_setup_index: usize) -> Self {
        Self {
            ondevice_setup: Default::default(),
            chatgpt: Default::default(),
            open,
            section: SettingsSection::default(),
            draft: defaults,
            epoch: u64::from(open),
            save_epoch: None,
            loading: false,
            saving: false,
            error: None,
            save_error: None,
            edit_base: None,
            close_refused: false,
            open_base: wfdiag_native_settings::AppSettings::default(),
            edits_in_flight: 0,
            key_in_flight: None,
            provider_key_drafts: Default::default(),
            provider_setup_index,
            provider_catalogs: (0..PROVIDER_SETUP_LABELS.len())
                .map(|_| CatalogState::default())
                .collect(),
            subscription_auth_error: None,
            subscription_auth_states: vec![AccountState::default(), AccountState::default()],
            subscription_install_prompt: None,
            subscription_install_progress: None,
            subscription_install_error: None,
            subscription_install_busy: false,
        }
    }
}
