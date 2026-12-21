//! The Settings dialog: its draft, its epochs, its provider setup, its
//! subscription CLIs, and its one Save command.
//!
//! The draft is the dialog's — it is what the user is editing and has not
//! committed. Persistence, validation and the credential transaction all
//! belong to the engine, so Save is a single [`AppCommand::SaveSettings`] and
//! the answer arrives as a [`wfdiag_app::SettingsEvent`].
//!
//! These are `WfdiagShell` methods rather than `SettingsDialog` ones, which is
//! the one deliberate exception to the per-screen split: opening, cancelling
//! and saving all write shell state that
//! [`crate::app::screen::ScreenCx`] deliberately makes read-only (the
//! persisted settings document, the live theme, the navigation rail), and the
//! same `persist_shell_settings` is what the theme toggle and the rail toggle
//! call from outside the dialog.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::consts::{
    AI_PROVIDER_IDS, CODEX_MODEL_IDS, PROVIDER_SETUP_LABELS, SETTINGS_MAX_CONCURRENT_TASKS,
};
use crate::app::message::SettingsDialogAction;
use crate::app::policy::{
    configured_provider_setup_index, ondevice_preference_gate, provider_catalog_draft,
    provider_display_name, provider_from_wire, provider_setup_index_for_provider,
    provider_setup_provider, rejection_text, set_provider_setup_model,
    settings_dialog_callback_is_current, subscription_auth_state_index, subscription_wire_id,
    window_theme_from_setting, window_theme_setting,
};
use crate::dialogs::notice::state::{NoticeKind, NoticeRequest};
use crate::platform::window;
use wfdiag_app::{
    AppCommand, DispatchOutcome, ModelCatalogEvent, ProviderEvent, SettingsEvent,
    SubscriptionEvent, SubscriptionOperation,
};
use wfdiag_native_ai_chat::SubscriptionAuthOperation;
use wfdiag_native_ai_chat::SubscriptionAuthProvider;
use wfdiag_native_ai_provider::{AIProvider, AIProviderPreference, parse_provider_preference};
use wfdiag_native_settings::{AppSettings, CloudFallbackPolicy, ProviderKeyId};
use windows_reactor::*;

impl WfdiagShell {
    pub(crate) fn next_settings_dialog_epoch(&mut self) -> u64 {
        self.settings.epoch = self.settings.epoch.wrapping_add(1);
        if self.settings.epoch == 0 {
            self.settings.epoch = 1;
        }
        self.settings.epoch
    }

    pub(crate) fn settings_dialog_is_current(&self, epoch: u64) -> bool {
        settings_dialog_callback_is_current(self.settings.open, self.settings.epoch, epoch)
    }

    /// Adopt a document the engine persisted or reloaded.
    pub(crate) fn adopt_persisted_settings(&mut self, settings: &AppSettings, adopt_draft: bool) {
        self.shell.settings = settings.clone();
        self.shell.pane_open = !settings.nav_rail_collapsed;
        window::set_close_to_tray(settings.close_to_tray);
        if adopt_draft {
            self.settings.draft = settings.clone();
            self.settings.provider_setup_index = configured_provider_setup_index(settings);
            self.shell.theme = window_theme_from_setting(&settings.theme);
            self.settings.provider_key_drafts = Default::default();
        }
        self.settings.error = None;
    }

    /// Persist a settings change the shell made outside the dialog (the nav
    /// rail and the theme toggle) as a field-wise update, so it never writes
    /// back an older copy of anything else.
    pub(crate) fn persist_shell_settings(&mut self, submitted: AppSettings) -> bool {
        if self.shell.deterministic_visual {
            self.shell.settings = submitted.clone();
            self.settings.draft = submitted;
            return true;
        }
        // The shell owns these values: they take effect now, so a second
        // toggle before the reply builds on the first.
        let before = std::mem::replace(&mut self.shell.settings, submitted.clone());
        let update = wfdiag_native_settings::SettingsUpdate::Edit {
            before: Box::new(before.clone()),
            after: Box::new(submitted),
        };
        match self.dispatch(AppCommand::UpdateSetting(update)) {
            DispatchOutcome::Accepted { .. } => true,
            outcome => {
                self.shell.settings = before;
                if let Some(reason) = outcome.rejection() {
                    self.shell.status =
                        format!("Settings were not saved · {}", rejection_text(reason));
                }
                false
            }
        }
    }

    /// A newly saved document: the shell follows it, and an open dialog
    /// keeps what the person changed since it opened on top of it.
    fn adopt_saved_document(&mut self, settings: &AppSettings) {
        // The rail's open state stays the shell's: a reply to an earlier
        // toggle must not undo a later one.
        self.shell.settings = settings.clone();
        window::set_close_to_tray(settings.close_to_tray);
        if self.settings.open {
            let mut next = settings.clone();
            next.apply_edit(&self.settings.open_base, &self.settings.draft);
            self.settings.draft = next;
        } else {
            self.settings.draft = settings.clone();
            self.settings.provider_setup_index = configured_provider_setup_index(settings);
            self.shell.theme = window_theme_from_setting(&settings.theme);
        }
    }

    pub(crate) fn open_settings(&mut self) {
        // Keep a predictable entry point. Dedicated provider links open
        // their own subpage and share this draft.
        self.open_settings_at(
            crate::dialogs::settings::state::SettingsSection::General,
            None,
        );
    }

    pub(crate) fn open_settings_at(
        &mut self,
        section: crate::dialogs::settings::state::SettingsSection,
        provider_setup_index: Option<usize>,
    ) {
        if self.settings.open || self.settings.saving || self.about.open {
            return;
        }
        self.next_settings_dialog_epoch();
        self.settings.section = section;
        self.settings.draft = self.shell.settings.clone();
        self.settings.provider_setup_index = provider_setup_index
            .filter(|index| *index < PROVIDER_SETUP_LABELS.len())
            .unwrap_or_else(|| configured_provider_setup_index(&self.shell.settings));
        self.settings.provider_key_drafts = Default::default();
        self.settings.edit_base = None;
        self.settings.close_refused = false;
        self.settings.open_base = self.shell.settings.clone();
        self.shell.theme = window_theme_from_setting(&self.shell.settings.theme);
        self.settings.save_error = None;
        self.settings.subscription_install_error = None;
        self.settings.open = true;
        if self.settings.draft.ai_enabled {
            self.discover_settings_providers();
        }
    }

    fn discover_settings_providers(&mut self) {
        let _ = self.dispatch(AppCommand::RequestProviderStatus);
        self.probe_selected_subscription_account();
        self.request_provider_model_refresh(false);
    }

    /// Make the provider currently selected in `Settings → Assistant → Set up a provider` the
    /// draft's preferred AI provider.
    pub(crate) fn activate_setup_provider(&mut self) {
        if !self.settings.open || self.settings.loading || self.settings.saving {
            return;
        }
        let Some(provider) = provider_setup_provider(self.settings.provider_setup_index) else {
            return;
        };
        let wire = provider.to_string();
        let gate = ondevice_preference_gate(
            &wire,
            self.ai.provider_status.as_ref(),
            self.ai.status_loading,
        );
        if let Err(reason) = gate.validate() {
            self.settings.save_error = Some(reason);
            self.shell.status = "AI provider preference was not changed".to_string();
            return;
        }
        let before = self.settings.draft.clone();
        self.settings.draft.preferred_ai_provider = wire;
        self.settings.save_error = None;
        self.shell.status = format!("{} is now the assistant", provider_display_name(provider));
        self.note_settings_edit(before);
        self.send_settings_edit();
    }

    fn windows_ai_action(&mut self, command: AppCommand) {
        let outcome = self.dispatch(command);
        self.settings.save_error = outcome.rejection().map(rejection_text);
        self.report_rejection(&outcome);
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn apply_settings_dialog_action(
        &mut self,
        epoch: u64,
        action: SettingsDialogAction,
    ) {
        if !self.settings_dialog_is_current(epoch) {
            return;
        }
        let before = self.settings.draft.clone();
        let changes_draft = action.changes_draft();
        if !self.settings.loading && !self.settings.saving && changes_draft {
            self.settings.save_error = None;
        }
        // Settings apply as they change: every edit is written at once,
        // except typed text, which goes with the next write or on close.
        let typing = matches!(
            action,
            SettingsDialogAction::ProviderTextChanged(..)
                | SettingsDialogAction::CodexCliPathChanged(_)
        );
        let editable = changes_draft && !self.settings.loading && !self.settings.saving;

        match action {
            SettingsDialogAction::Cancel | SettingsDialogAction::Save => {
                self.close_settings(epoch);
            }
            // A typed field lost focus: write what was typed.
            SettingsDialogAction::CommitText => self.send_settings_edit(),
            _ if self.settings.loading || self.settings.saving => {}
            SettingsDialogAction::ReviewWindowsAi(engine) => {
                self.windows_ai_action(AppCommand::ReviewOnDeviceSetup(engine))
            }
            SettingsDialogAction::ConfirmWindowsAi(engine) => {
                self.windows_ai_action(AppCommand::ConfirmOnDeviceSetup(engine))
            }
            SettingsDialogAction::TestWindowsAi => {
                self.windows_ai_action(AppCommand::TestWindowsAi)
            }
            SettingsDialogAction::CancelWindowsAi => {
                self.windows_ai_action(AppCommand::CancelOnDeviceSetup)
            }
            SettingsDialogAction::CheckWindowsAi => {
                self.windows_ai_action(AppCommand::RequestProviderStatus)
            }
            SettingsDialogAction::ThemeSelectionChanged(Some(index)) => {
                self.shell.theme = match index {
                    0 => WindowTheme::System,
                    1 => WindowTheme::Light,
                    _ => WindowTheme::Dark,
                };
                self.settings.draft.theme = window_theme_setting(self.shell.theme).to_string();
            }
            SettingsDialogAction::ThemeSelectionChanged(None)
            | SettingsDialogAction::ExportFormatSelectionChanged(None)
            | SettingsDialogAction::PreferredAiProviderSelectionChanged(None)
            | SettingsDialogAction::CloudFallbackSelectionChanged(None)
            | SettingsDialogAction::CodexModelSelectionChanged(None)
            | SettingsDialogAction::ProviderModelSelectionChanged(None)
            | SettingsDialogAction::ProviderSetupSelectionChanged(None)
            | SettingsDialogAction::MaxConcurrentTasksChanged(None) => {}
            SettingsDialogAction::ExportFormatSelectionChanged(Some(index)) => {
                self.settings.draft.export_format = match index {
                    1 => "json",
                    2 => "html",
                    _ => "text",
                }
                .to_string();
            }
            SettingsDialogAction::AiEnabledChanged(value) => {
                // Turning the assistant on keeps the admission check for the
                // chosen on-device provider; a check still running does not
                // block it.
                if value {
                    let gate = ondevice_preference_gate(
                        &self.settings.draft.preferred_ai_provider,
                        self.ai.provider_status.as_ref(),
                        self.ai.status_loading,
                    );
                    if let Err(reason) = gate.validate() {
                        if matches!(gate, crate::app::policy::OnDevicePreferenceGate::Checking) {
                            // Find out, so the next try can be decided.
                            let _ = self.dispatch(AppCommand::RequestProviderStatus);
                        }
                        self.settings.save_error = Some(reason);
                        return;
                    }
                }
                self.settings.draft.ai_enabled = value;
                if value {
                    self.discover_settings_providers();
                } else {
                    self.cancel_provider_model_request();
                }
            }
            SettingsDialogAction::PreferredAiProviderSelectionChanged(Some(index)) => {
                if let Some(provider) = AI_PROVIDER_IDS.get(index) {
                    let gate = ondevice_preference_gate(
                        provider,
                        self.ai.provider_status.as_ref(),
                        self.ai.status_loading,
                    );
                    if let Err(reason) = gate.validate() {
                        self.settings.save_error = Some(reason);
                        self.shell.status = "AI provider preference was not changed".to_string();
                        return;
                    }
                    self.settings.draft.preferred_ai_provider = (*provider).to_string();
                    let preference = parse_provider_preference(provider);
                    if preference != AIProviderPreference::Auto {
                        let selected_provider = match preference {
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
                        if let Some(setup_index) =
                            provider_setup_index_for_provider(selected_provider)
                        {
                            self.settings.provider_setup_index = setup_index;
                            self.request_provider_model_refresh(false);
                        }
                    }
                }
            }
            SettingsDialogAction::RememberSharingChanged(value) => {
                use wfdiag_native_settings::AiSharing;
                if !value {
                    self.settings.draft.ai_sharing = AiSharing::Ask;
                } else if self.settings.draft.ai_sharing == AiSharing::Ask {
                    self.settings.draft.ai_sharing = AiSharing::RememberNext;
                }
            }
            SettingsDialogAction::CloudFallbackSelectionChanged(Some(index)) => {
                self.settings.draft.cloud_fallback_policy = match index {
                    1 => CloudFallbackPolicy::Allow,
                    2 => CloudFallbackPolicy::Never,
                    _ => CloudFallbackPolicy::Ask,
                };
            }
            SettingsDialogAction::NetworkGroundingChanged(value) => {
                self.settings.draft.network_grounding_enabled = value;
            }
            SettingsDialogAction::NetworkTestsChanged(value) => {
                self.settings.draft.network_tests_enabled = value;
            }
            SettingsDialogAction::AutoFixSafeIssuesChanged(value) => {
                self.settings.draft.auto_fix_safe_issues = value;
            }
            SettingsDialogAction::AssistantMayRunSafeFixesChanged(value) => {
                self.settings.draft.assistant_may_run_safe_fixes = value;
            }
            SettingsDialogAction::CodexCliPathChanged(value) => {
                self.settings.draft.codex_cli_path =
                    if value.is_empty() { None } else { Some(value) };
                self.request_provider_model_refresh(false);
            }
            SettingsDialogAction::CodexModelSelectionChanged(Some(index)) => match index {
                0 => self.settings.draft.codex_model = None,
                1..=3 => {
                    self.settings.draft.codex_model =
                        CODEX_MODEL_IDS.get(index - 1).map(ToString::to_string);
                }
                _ => {}
            },
            SettingsDialogAction::ProviderSetupSelectionChanged(Some(index)) => {
                if index < PROVIDER_SETUP_LABELS.len() {
                    self.settings.provider_setup_index = index;
                    self.probe_selected_subscription_account();
                    self.request_provider_model_refresh(false);
                }
            }
            SettingsDialogAction::ProviderModelSelectionChanged(Some(index)) => {
                let model = if index == 0 {
                    None
                } else {
                    self.settings
                        .provider_catalogs
                        .get(self.settings.provider_setup_index)
                        .and_then(|state| state.catalog.as_ref())
                        .and_then(|catalog| catalog.models.get(index - 1))
                        .map(|model| model.id.clone())
                };
                if index == 0 || model.is_some() {
                    set_provider_setup_model(
                        self.settings.provider_setup_index,
                        &mut self.settings.draft,
                        model,
                    );
                }
            }
            SettingsDialogAction::ProviderTextChanged(field, value) => {
                // Kept as typed: a trimmed value written back into the box
                // would swallow every space. `send_settings_edit` trims.
                let value = (!value.is_empty()).then_some(value);
                let refresh_catalog = matches!(field, 1 | 3 | 5 | 11);
                match field {
                    1 => self.settings.draft.local_ai_endpoint = value,
                    2 => self.settings.draft.local_ai_model = value,
                    3 => self.settings.draft.ollama_endpoint = value,
                    4 => self.settings.draft.ollama_model = value,
                    5 => self.settings.draft.claude_cli_path = value,
                    6 => self.settings.draft.claude_model = value,
                    7 => self.settings.draft.open_ai_model = value,
                    8 => self.settings.draft.anthropic_model = value,
                    9 => self.settings.draft.gemini_model = value,
                    10 => self.settings.draft.deepseek_model = value,
                    11 => self.settings.draft.custom_endpoint = value,
                    12 => self.settings.draft.custom_model = value,
                    _ => {}
                }
                if refresh_catalog {
                    self.request_provider_model_refresh(false);
                }
            }
            SettingsDialogAction::ScanOnStartupChanged(value) => {
                self.settings.draft.scan_on_startup = value;
            }
            SettingsDialogAction::CloseToTrayChanged(value) => {
                self.settings.draft.close_to_tray = value;
            }
            SettingsDialogAction::MaxConcurrentTasksChanged(Some(value)) => {
                if value.is_finite() {
                    self.settings.draft.max_concurrent_tasks =
                        (value.round() as u32).clamp(1, SETTINGS_MAX_CONCURRENT_TASKS);
                }
            }
            SettingsDialogAction::FavoriteChart(value) => {
                self.settings.draft.display.favorite = value
            }
            SettingsDialogAction::CompactReadouts(value) => {
                self.settings.draft.display.compact = value
            }
            SettingsDialogAction::ShowExactValues(value) => {
                self.settings.draft.display.exact_values = value
            }
            SettingsDialogAction::ReducedGraphMotion(value) => {
                self.settings.draft.display.reduce_motion = value
            }
            SettingsDialogAction::AutoSaveChanged(value) => {
                self.settings.draft.auto_save = value;
            }
            SettingsDialogAction::NotificationsChanged(value) => {
                self.settings.draft.show_notifications = value;
            }
        }
        if editable {
            self.note_settings_edit(before);
            if !typing {
                self.send_settings_edit();
            }
        }
    }

    /// Close Settings. Every change was written as it was made; typed text
    /// still waiting goes now.
    pub(crate) fn close_settings(&mut self, epoch: u64) {
        if !self.settings_dialog_is_current(epoch) || self.settings.saving {
            return;
        }
        self.send_settings_edit();
        if let Some(before) = self.settings.edit_base.take() {
            // It could not be sent: say so and stay, rather than drop it. The
            // second time the person has read that, and wants to leave.
            if !self.settings.close_refused {
                self.settings.edit_base = Some(before);
                self.settings.close_refused = true;
                let reason = self.settings.save_error.take();
                let reason = reason.as_deref().unwrap_or("Settings are unavailable");
                self.settings.save_error = Some(format!(
                    "{}. Choose Done again to discard it.",
                    reason.trim_end_matches('.')
                ));
                return;
            }
            self.settings.draft = before;
            self.shell.theme = window_theme_from_setting(&self.settings.draft.theme);
            self.shell.status = "The change that could not be saved was discarded".to_string();
        }
        self.settings.close_refused = false;
        if self
            .settings
            .provider_key_drafts
            .values()
            .iter()
            .any(|value| !value.trim().is_empty())
        {
            self.settings.save_error = Some(
                "You typed an API key without saving it. Press Save on its row, or clear it."
                    .to_string(),
            );
            return;
        }
        // Typed keys never outlive the dialog; a key already being stored
        // finishes on its own.
        self.settings.provider_key_drafts = Default::default();
        self.settings.save_error = None;
        // Done leaves a running Windows AI setup alone; only a review that
        // was never confirmed is dropped.
        if matches!(
            self.settings.ondevice_setup,
            wfdiag_app::snapshot_ai::OnDeviceSetup::Review(_)
        ) {
            let _ = self.dispatch(AppCommand::CancelOnDeviceSetup);
        }
        if self.settings.edits_in_flight == 0 {
            self.settings.draft = self.shell.settings.clone();
            self.shell.theme = window_theme_from_setting(&self.shell.settings.theme);
        }
        self.settings.open = false;
        self.cancel_provider_model_request();
        self.cancel_subscription_auth();
        self.cancel_subscription_install();
    }

    /// Remember where unsent changes started: `before` is the draft just
    /// before the change the draft took.
    pub(crate) fn note_settings_edit(&mut self, before: AppSettings) {
        if self.settings.draft != before {
            // A new change has not been refused yet.
            self.settings.close_refused = false;
            self.settings.edit_base.get_or_insert(before);
        }
    }

    /// Write the changes not yet sent as one typed update: only the fields
    /// that differ from where they started, applied onto the stored
    /// document, so nothing changed elsewhere is undone.
    pub(crate) fn send_settings_edit(&mut self) {
        let Some(before) = self.settings.edit_base.take() else {
            return;
        };
        self.settings.draft.trim_provider_text();
        if self.settings.draft == before {
            // Only spaces were typed.
            return;
        }
        if self.shell.deterministic_visual {
            let mut next = self.shell.settings.clone();
            next.apply_edit(&before, &self.settings.draft);
            self.shell.settings = next;
            window::set_close_to_tray(self.shell.settings.close_to_tray);
            return;
        }
        let update = wfdiag_native_settings::SettingsUpdate::Edit {
            before: Box::new(before.clone()),
            after: Box::new(self.settings.draft.clone()),
        };
        match self.dispatch(AppCommand::UpdateSetting(update)) {
            DispatchOutcome::Accepted { .. } => {
                self.settings.edits_in_flight += 1;
                self.settings.save_error = None;
            }
            outcome => {
                // Not sent: keep it for the next change or Done to retry.
                self.settings.edit_base = Some(before);
                // Keep the "Choose Done again" line once it is showing.
                if let Some(reason) = outcome.rejection()
                    && !self.settings.close_refused
                {
                    self.settings.save_error = Some(rejection_text(reason));
                    self.shell.status = "That change was not saved yet".to_string();
                }
            }
        }
    }

    /// Ask the engine for a subscription account probe when the dialog opens
    /// on a CLI provider.
    pub(crate) fn probe_selected_subscription_account(&mut self) {
        if !self.settings.draft.ai_enabled {
            return;
        }
        let Some(provider) = crate::app::policy::subscription_auth_provider_for_setup(
            self.settings.provider_setup_index,
        ) else {
            return;
        };
        let _: SubscriptionAuthProvider = provider;
        self.begin_subscription_auth_operation(provider, SubscriptionOperation::Status);
    }

    // ---- provider setup ---------------------------------------------------------------

    /// Stage a provider credential for the current Settings dialog. Storage is
    /// untouched until the dialog's primary Save action succeeds; Cancel
    /// discards the transaction and every plaintext draft.
    pub(crate) fn submit_provider_key(&mut self, index: usize, store: bool) {
        let Some(provider) = ProviderKeyId::ALL.get(index).copied() else {
            return;
        };
        if !self.settings.open || self.settings.saving {
            return;
        }
        if self.settings.key_in_flight.is_some() {
            // One key at a time, so a reply always belongs to its row.
            self.shell.status = "Wait for the key being saved to finish.".to_string();
            return;
        }
        let command = if store {
            let key = self.settings.provider_key_drafts.values()[index]
                .trim()
                .to_owned();
            if key.is_empty() {
                self.shell.status = "Enter an API key first".to_string();
                return;
            }
            wfdiag_app::ProviderCredentialCommand::Store {
                provider: provider.wire().to_owned(),
                key,
            }
        } else {
            wfdiag_app::ProviderCredentialCommand::Clear {
                provider: provider.wire().to_owned(),
            }
        };
        if self.shell.deterministic_visual {
            self.finish_key_commit(provider, store);
            return;
        }
        match self.dispatch(AppCommand::ProviderCredential(command)) {
            DispatchOutcome::Accepted { .. } => {
                self.settings.key_in_flight = Some((provider, store));
                self.settings.save_error = None;
                self.shell.status = if store {
                    "Saving API key…"
                } else {
                    "Removing API key…"
                }
                .to_string();
            }
            outcome => {
                if let Some(reason) = outcome.rejection() {
                    self.settings.save_error = Some(rejection_text(reason));
                }
            }
        }
    }

    /// A key row's store or removal landed: wipe what was typed there and
    /// show the stored state.
    fn finish_key_commit(&mut self, provider: ProviderKeyId, stored: bool) {
        self.settings.provider_key_drafts.clear(provider);
        self.shell.settings.set_key_flag(provider, stored);
        self.settings.draft.set_key_flag(provider, stored);
        if let Some(base) = self.settings.edit_base.as_mut() {
            base.set_key_flag(provider, stored);
        }
        self.shell.status = if stored {
            "API key saved"
        } else {
            "API key removed"
        }
        .to_string();
    }

    /// Ask the engine for the selected provider's model list.
    ///
    /// The 400 ms debounce, the cancel-and-retry latch and the "keep the last
    /// catalog visible" rule all live in the engine's own refresh policy, so
    /// this is one dispatch per edit rather than a shell timer.
    pub(crate) fn request_provider_model_refresh(&mut self, forced: bool) {
        if (!self.settings.draft.ai_enabled && !forced)
            || self.shell.deterministic_visual
            || !self.settings.open
            || matches!(
                provider_setup_provider(self.settings.provider_setup_index),
                Some(
                    wfdiag_native_ai_provider::AIProvider::PhiSilica
                        | wfdiag_native_ai_provider::AIProvider::AionInstruct
                )
            )
        {
            return;
        }
        let Some(provider) = provider_setup_provider(self.settings.provider_setup_index) else {
            return;
        };
        let mut typed = self.settings.draft.clone();
        typed.trim_provider_text();
        let draft = match provider_catalog_draft(
            self.settings.provider_setup_index,
            &typed,
            self.settings.provider_key_drafts.values(),
        ) {
            Ok(Some(draft)) => draft,
            // The provider has no catalog at all; show an empty pane.
            Ok(None) => {
                if let Some(state) = self
                    .settings
                    .provider_catalogs
                    .get_mut(self.settings.provider_setup_index)
                {
                    *state = wfdiag_app::domain::catalog::CatalogState::default();
                }
                return;
            }
            // Discovery cannot even be attempted with the current inputs.
            Err(blocked) => {
                if let Some(state) = self
                    .settings
                    .provider_catalogs
                    .get_mut(self.settings.provider_setup_index)
                {
                    state.blocked(blocked);
                }
                return;
            }
        };
        let outcome = self.dispatch(AppCommand::RefreshModelCatalog {
            provider: provider.to_string(),
            draft_api_key: draft.api_key,
            draft_endpoint: draft.endpoint,
            draft_cli_path: draft.cli_path,
            forced,
        });
        if let Some(reason) = outcome.rejection()
            && let Some(state) = self
                .settings
                .provider_catalogs
                .get_mut(self.settings.provider_setup_index)
        {
            state.failed(rejection_text(reason));
        }
    }

    pub(crate) fn cancel_provider_model_request(&mut self) {
        if self.dispatch(AppCommand::CancelModelCatalog).is_accepted() && self.settings.open {
            self.shell.status = "Cancelling model discovery…".to_string();
        }
    }

    /// Ask the engine for the active AI provider's model list so the chat
    /// composer dropdown can offer live model selection without requiring
    /// Settings to be opened first.
    pub(crate) fn request_active_provider_model_refresh(&mut self, forced: bool) {
        if self.shell.deterministic_visual || !self.shell.settings.ai_enabled {
            return;
        }
        let Some(status) = self.ai.provider_status.as_ref() else {
            return;
        };
        let preferred = parse_provider_preference(&self.shell.settings.preferred_ai_provider);
        let active = wfdiag_native_ai_provider::route_provider(preferred, status.availability());
        if matches!(
            active,
            AIProvider::None
                | AIProvider::PhiSilica
                | AIProvider::AionInstruct
                | AIProvider::ChatGPT
        ) {
            return;
        }
        let wire = active.to_string();
        if !forced
            && self
                .ai
                .provider_catalogs
                .get(&wire)
                .is_some_and(|state| state.loading || state.catalog.is_some())
        {
            return;
        }
        let Some(setup_index) = provider_setup_index_for_provider(active) else {
            return;
        };
        let empty_keys: [String; ProviderKeyId::ALL.len()] = Default::default();
        let Ok(Some(draft)) =
            provider_catalog_draft(setup_index, &self.shell.settings, &empty_keys)
        else {
            return;
        };
        let _ = self.dispatch(AppCommand::RefreshModelCatalog {
            provider: wire,
            draft_api_key: draft.api_key,
            draft_endpoint: draft.endpoint,
            draft_cli_path: draft.cli_path,
            forced,
        });
    }

    // ---- subscription CLIs ----------------------------------------------------------------

    pub(crate) fn begin_subscription_auth_operation(
        &mut self,
        provider: SubscriptionAuthProvider,
        operation: SubscriptionOperation,
    ) {
        if self.shell.deterministic_visual || !self.settings.open {
            return;
        }
        let wire = subscription_wire_id(provider);
        match self.dispatch(AppCommand::SubscriptionAuth {
            provider: wire.to_string(),
            operation,
        }) {
            DispatchOutcome::Accepted { .. } => {
                if let Some(state) = self
                    .settings
                    .subscription_auth_states
                    .get_mut(subscription_auth_state_index(provider))
                {
                    state.error = None;
                }
                self.shell.status = match operation {
                    SubscriptionOperation::Status => format!("Checking {provider} account…"),
                    SubscriptionOperation::SignIn => {
                        format!("Waiting for {provider} browser sign-in…")
                    }
                    SubscriptionOperation::SignOut => format!("Signing out of {provider}…"),
                };
            }
            outcome => {
                if let Some(reason) = outcome.rejection()
                    && let Some(state) = self
                        .settings
                        .subscription_auth_states
                        .get_mut(subscription_auth_state_index(provider))
                {
                    state.error = Some(rejection_text(reason));
                    state.operation = None;
                }
            }
        }
    }

    pub(crate) fn cancel_subscription_auth(&mut self) {
        if self
            .dispatch(AppCommand::CancelSubscriptionAuth)
            .is_accepted()
            && self.settings.open
        {
            self.shell.status = "Cancelling the subscription account action…".to_string();
        }
    }

    pub(crate) fn request_subscription_install(&mut self, provider: SubscriptionAuthProvider) {
        if self.shell.deterministic_visual || !self.settings.open {
            return;
        }
        let wire = subscription_wire_id(provider);
        // This only raises the confirmation. Nothing is installed until the
        // user answers, and the vendor bootstrap raises a second one of its own.
        let outcome = self.dispatch(AppCommand::InstallSubscriptionCli {
            provider: wire.to_string(),
        });
        if let Some(reason) = outcome.rejection() {
            self.shell.status = rejection_text(reason);
        }
    }

    pub(crate) fn answer_subscription_install_prompt(&mut self, accepted: bool) {
        match self.dispatch(AppCommand::ConfirmSubscriptionInstall { accepted }) {
            DispatchOutcome::Accepted { .. } if accepted => {
                self.settings.subscription_install_busy = true;
                self.shell.status = "Starting the subscription CLI installer…".to_string();
            }
            DispatchOutcome::Accepted { .. } => {}
            outcome => self.report_rejection(&outcome),
        }
    }

    pub(crate) fn cancel_subscription_install(&mut self) {
        if self
            .dispatch(AppCommand::CancelSubscriptionInstall)
            .is_accepted()
        {
            self.shell.status = "Cancelling the subscription CLI installer…".to_string();
        }
    }

    // ---- engine events ------------------------------------------------------

    /// What is left of the provider stream once the AI screen has taken the
    /// provider status it renders: the Settings dialog's own surfaces.
    pub(crate) fn apply_provider_event(&mut self, event: ProviderEvent) {
        match event {
            ProviderEvent::PreferenceRejected { reason } => {
                self.settings.save_error = Some(reason);
                self.shell.status = "AI provider preference was not changed".to_string();
            }
            ProviderEvent::ModelCatalog(event) => self.apply_model_catalog_event(event),
            ProviderEvent::Subscription(event) => self.apply_subscription_event(*event),
            _ => {}
        }
    }

    fn apply_model_catalog_event(&mut self, event: ModelCatalogEvent) {
        match event {
            ModelCatalogEvent::Started { provider } => {
                self.shell.status = format!(
                    "Loading {} models…",
                    provider_display_name(provider_from_wire(&provider))
                );
            }
            ModelCatalogEvent::Loaded { provider, catalog } => {
                let count = catalog.models.len();
                self.shell.status = format!(
                    "Loaded {count} {} model{}",
                    provider_display_name(provider_from_wire(&provider)),
                    if count == 1 { "" } else { "s" }
                );
            }
            ModelCatalogEvent::Failed { error, .. } => {
                self.shell.status = format!("Model discovery failed · {error}");
            }
            ModelCatalogEvent::Throttled { .. } | ModelCatalogEvent::Cancelled { .. } => {}
            _ => {}
        }
    }

    #[allow(clippy::too_many_lines)]
    fn apply_subscription_event(&mut self, event: SubscriptionEvent) {
        use wfdiag_native_ai_chat::workers::subscription_auth::SubscriptionAuthState;
        match event {
            SubscriptionEvent::Started {
                operation: SubscriptionAuthOperation::SignIn,
                provider,
            } => {
                self.shell.status = format!(
                    "A {provider} sign-in window opened · finish there and this page updates when it closes"
                );
            }
            SubscriptionEvent::Started { .. } | SubscriptionEvent::InstallStarted { .. } => {}
            SubscriptionEvent::SignInRequired { provider, .. } => {
                if self.settings.open {
                    self.shell.status = format!("{provider} is installed · sign in to use it");
                }
            }
            SubscriptionEvent::SignInOffered { provider } => {
                self.show_notice(NoticeRequest::new(
                    NoticeKind::Info,
                    "Sign in to finish setup",
                    format!(
                        "{provider} is installed. Sign in from the AI page or Settings; WFDiag never signs in for you."
                    ),
                ));
                if self.settings.open
                    && let Some(index) = provider_setup_index_for_provider(match provider {
                        wfdiag_native_ai_chat::SubscriptionAuthProvider::Codex => {
                            wfdiag_native_ai_provider::AIProvider::CodexCli
                        }
                        wfdiag_native_ai_chat::SubscriptionAuthProvider::ClaudeCode => {
                            wfdiag_native_ai_provider::AIProvider::ClaudeCode
                        }
                    })
                {
                    // Put the Sign in button in front of the user.
                    self.settings.provider_setup_index = index;
                }
            }
            SubscriptionEvent::Status { status } | SubscriptionEvent::Completed { status, .. } => {
                self.shell.status = match status.state {
                    SubscriptionAuthState::NotInstalled => {
                        format!("{} CLI was not detected", status.provider)
                    }
                    SubscriptionAuthState::SignedOut
                        if status.obstacle
                            == Some(wfdiag_native_ai_chat::CliObstacle::NoStoredLogin) =>
                    {
                        format!(
                            "{} is installed but has never been signed in here · sign-in required",
                            status.provider
                        )
                    }
                    SubscriptionAuthState::SignedOut => {
                        format!("{} is installed · sign-in required", status.provider)
                    }
                    SubscriptionAuthState::SignedIn => {
                        format!("{} account is signed in", status.provider)
                    }
                    SubscriptionAuthState::Unknown => {
                        format!("{} account status could not be confirmed", status.provider)
                    }
                };
            }
            SubscriptionEvent::Failed {
                provider, error, ..
            } => {
                self.settings.subscription_auth_error = Some(error.clone());
                self.shell.status = format!("{provider} account action failed · {error}");
            }
            SubscriptionEvent::Cancelled { provider, .. } => {
                if self.settings.open {
                    self.shell.status = format!("{provider} account action cancelled");
                }
            }
            SubscriptionEvent::InstallProgress { progress } => {
                self.settings.subscription_install_busy = true;
                self.shell.status =
                    crate::app::policy::subscription_install_progress_label(*progress).to_string();
            }
            SubscriptionEvent::InstallFallbackRequired { .. } => {
                self.settings.subscription_install_busy = false;
                self.shell.status =
                    "winget could not finish · vendor installer approval required".to_string();
            }
            SubscriptionEvent::Installed { status } => {
                self.settings.subscription_install_busy = false;
                // Saved like any other change, also when Settings was closed
                // meanwhile: the installer may have used a folder this
                // process does not have on its PATH.
                let before = self.settings.draft.clone();
                let path = Some(status.path.to_string_lossy().into_owned());
                match status.provider {
                    wfdiag_native_ai_chat::SubscriptionAuthProvider::Codex => {
                        self.settings.draft.codex_cli_path = path;
                    }
                    wfdiag_native_ai_chat::SubscriptionAuthProvider::ClaudeCode => {
                        self.settings.draft.claude_cli_path = path;
                    }
                }
                self.note_settings_edit(before);
                self.send_settings_edit();
                if self.settings.open {
                    self.request_provider_model_refresh(false);
                }
                self.shell.status = format!(
                    "{} CLI installed · sign in to finish setup",
                    status.provider
                );
            }
            SubscriptionEvent::InstallFailed {
                provider, error, ..
            } => {
                self.settings.subscription_install_busy = false;
                self.shell.status = format!("{provider} CLI installation failed · {error}");
            }
            SubscriptionEvent::InstallCancelled { provider, .. } => {
                self.settings.subscription_install_busy = false;
                self.shell.status = format!("{provider} CLI installation cancelled");
            }
            _ => {}
        }
    }

    // ---- settings -----------------------------------------------------------

    pub(crate) fn apply_settings_event(&mut self, event: SettingsEvent) {
        match event {
            SettingsEvent::Loaded { settings } => {
                self.adopt_persisted_settings(&settings, true);
            }
            SettingsEvent::Saved { settings } => {
                // Only the repair of an unreadable document still saves the
                // whole document.
                self.settings.saving = false;
                self.settings.save_epoch = None;
                self.settings.edits_in_flight = self.settings.edits_in_flight.saturating_sub(1);
                self.settings.save_error = None;
                self.adopt_saved_document(&settings);
            }
            SettingsEvent::Updated { settings } => {
                self.settings.edits_in_flight = self.settings.edits_in_flight.saturating_sub(1);
                self.adopt_saved_document(&settings);
            }
            SettingsEvent::CredentialsCommitted => {
                if let Some((provider, stored)) = self.settings.key_in_flight.take() {
                    self.finish_key_commit(provider, stored);
                }
                // A stored or cleared API key changes which providers are
                // available, so re-probe once the keys have actually landed.
                if self.shell.settings.ai_enabled {
                    let _ = self.dispatch(AppCommand::RequestProviderStatus);
                }
            }
            SettingsEvent::Failed { kind, error } => {
                use wfdiag_app::SettingsFailureKind as Kind;
                match kind {
                    Kind::Save => {
                        self.settings.saving = false;
                        self.settings.save_epoch = None;
                        // The repair of an unreadable document: show it again
                        // as it is.
                        self.settings.edits_in_flight =
                            self.settings.edits_in_flight.saturating_sub(1);
                        self.settings.open_base = self.shell.settings.clone();
                        self.settings.draft = self.shell.settings.clone();
                        window::set_close_to_tray(self.shell.settings.close_to_tray);
                        self.settings.save_error = Some(error);
                        self.shell.status = "Settings were not saved".to_string();
                    }
                    Kind::Update => {
                        if self.settings.edits_in_flight == 0 {
                            // Not one of the dialog's writes: a toggle the
                            // shell made at once (the navigation rail, the
                            // theme). Nothing changed on disk, and the
                            // facade still holds that document, so the
                            // shell goes back to it instead of showing a
                            // change that will vanish at the next start.
                            // (The facade's snapshot already holds every reply
                            // the shell has handled, so it cannot undo a save
                            // that succeeded. An open dialog keeps its own
                            // preview, so it is left as it is.)
                            let saved = self
                                .app
                                .as_ref()
                                .filter(|_| !self.settings.open)
                                .map(|app| app.snapshot().settings.clone());
                            if let Some(saved) = saved {
                                self.adopt_persisted_settings(&saved, false);
                                self.shell.theme = window_theme_from_setting(&saved.theme);
                            }
                            self.shell.status = "A setting was not saved".to_string();
                            return;
                        }
                        self.settings.edits_in_flight -= 1;
                        // Nothing changed on disk: show the saved document
                        // again (keeping text still being typed) and count the
                        // person's changes from it.
                        let mut next = self.shell.settings.clone();
                        if let Some(base) = &self.settings.edit_base {
                            next.apply_edit(base, &self.settings.draft);
                        }
                        self.settings.open_base = self.shell.settings.clone();
                        self.settings.draft = next;
                        self.shell.theme = window_theme_from_setting(&self.shell.settings.theme);
                        window::set_close_to_tray(self.shell.settings.close_to_tray);
                        if self.settings.open {
                            self.settings.save_error = Some(error);
                        }
                        self.shell.status = "That change was not saved".to_string();
                    }
                    Kind::Credentials => {
                        // The typed key stays on its row for a retry.
                        self.settings.key_in_flight = None;
                        if self.settings.open {
                            self.settings.save_error = Some(error);
                        }
                        self.shell.status = "The API key was not saved".to_string();
                    }
                    Kind::Load => {}
                }
            }
        }
    }
}
