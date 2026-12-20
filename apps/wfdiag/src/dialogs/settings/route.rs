//! Routing the Settings dialog's messages.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::policy::subscription_auth_provider_for_setup;
use crate::dialogs::settings::msg::SettingsMsg;
use windows_reactor::*;

impl WfdiagShell {
    /// One Settings-dialog message.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn route_settings(
        &mut self,
        message: SettingsMsg,
        _context: &ComponentContext<Self>,
    ) {
        match message {
            SettingsMsg::OpenChatGpt => {
                self.open_settings_at(
                    crate::dialogs::settings::state::SettingsSection::Providers,
                    Some(10),
                );
            }
            SettingsMsg::ChatGpt(command) => {
                let outcome = self.dispatch(wfdiag_app::AppCommand::ChatGptAccount(command));
                if let Some(reason) = outcome.rejection() {
                    self.shell.status = crate::app::policy::rejection_text(reason);
                }
            }
            SettingsMsg::ChatGptUsage => {
                if let Err(error) = crate::platform::external::launch_chatgpt_usage() {
                    self.shell.status = error;
                }
            }
            SettingsMsg::ProviderKeyDraftChanged(index, value) => {
                if self.settings.open
                    && !self.settings.saving
                    && let Some(&provider) = wfdiag_native_settings::ProviderKeyId::ALL.get(index)
                {
                    self.settings.provider_key_drafts.edit(
                        provider,
                        value,
                        &mut self.settings.draft,
                        &self.shell.settings,
                    );
                    let setup_uses_key = matches!(
                        (self.settings.provider_setup_index, index),
                        (5, 0) | (6, 1) | (7, 2) | (8, 3) | (9, 4)
                    );
                    if setup_uses_key {
                        self.request_provider_model_refresh(false);
                    }
                }
            }
            SettingsMsg::StoreProviderKey(index) => self.submit_provider_key(index, true),
            SettingsMsg::ClearProviderKey(index) => {
                self.submit_provider_key(index, false);
                self.request_provider_model_refresh(false);
            }
            SettingsMsg::ToggleQuickScanTask(task_id) => {
                if !self.settings.open || self.settings.loading || self.settings.saving {
                    return;
                }
                let before = self.settings.draft.clone();
                let tasks = self.settings.draft.quick_scan_tasks.get_or_insert_with(|| {
                    crate::app::consts::QUICK_SCAN_TASK_IDS
                        .iter()
                        .map(|id| (*id).to_string())
                        .collect()
                });
                if tasks.is_empty() {
                    tasks.extend(
                        crate::app::consts::QUICK_SCAN_TASK_IDS
                            .iter()
                            .map(|id| (*id).to_string()),
                    );
                }
                match tasks.iter().position(|existing| existing == &task_id) {
                    Some(position) => {
                        tasks.remove(position);
                    }
                    None => tasks.push(task_id.clone()),
                }
                self.shell.status = format!("Quick Scan runs {} checks", tasks.len());
                self.note_settings_edit(before);
                self.send_settings_edit();
            }
            SettingsMsg::Open => self.open_settings(),
            SettingsMsg::OpenSection(section) => self.open_settings_at(section, None),
            SettingsMsg::ActivateSetupProvider => self.activate_setup_provider(),
            SettingsMsg::SelectSection(section) => self.settings.section = section,
            SettingsMsg::Dialog { epoch, action } => {
                self.apply_settings_dialog_action(epoch, action);
            }
            SettingsMsg::RefreshProviderModels => {
                if let Some(provider) =
                    subscription_auth_provider_for_setup(self.settings.provider_setup_index)
                {
                    self.begin_subscription_auth_operation(
                        provider,
                        wfdiag_app::SubscriptionOperation::Status,
                    );
                }
                self.request_provider_model_refresh(true);
            }
            SettingsMsg::CancelProviderModels => self.cancel_provider_model_request(),
            SettingsMsg::RefreshSubscriptionAuth(provider) => {
                self.begin_subscription_auth_operation(
                    provider,
                    wfdiag_app::SubscriptionOperation::Status,
                );
            }
            SettingsMsg::StartSubscriptionSignIn(provider) => {
                self.begin_subscription_auth_operation(
                    provider,
                    wfdiag_app::SubscriptionOperation::SignIn,
                );
            }
            SettingsMsg::StartSubscriptionSignOut(provider) => {
                self.begin_subscription_auth_operation(
                    provider,
                    wfdiag_app::SubscriptionOperation::SignOut,
                );
            }
            SettingsMsg::CancelSubscriptionAuth => self.cancel_subscription_auth(),
            SettingsMsg::RequestSubscriptionInstall(provider) => {
                self.request_subscription_install(provider);
            }
            SettingsMsg::SubscriptionInstallPromptClosed { prompt, result } => {
                if self.settings.subscription_install_prompt != Some(prompt) {
                    return;
                }
                self.answer_subscription_install_prompt(result == ContentDialogResult::Primary);
            }
            SettingsMsg::CancelSubscriptionInstall => self.cancel_subscription_install(),
        }
    }
}
