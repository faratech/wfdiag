//! The Settings dialog's overlay: its status line, its content, and the
//! subscription-install confirmation that belongs to it.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::message::{Message, SettingsDialogAction};
use crate::app::policy::{
    ondevice_preference_gate, settings_dialog_size, subscription_auth_provider_for_setup,
    subscription_auth_state_index,
};
use crate::app::screen::ShellEnv;
use crate::dialogs::settings::msg::SettingsMsg;
use crate::dialogs::settings::state::{SettingsDialog, SettingsSection};
use crate::dialogs::settings::view::settings_dialog;
use crate::fixtures::visual::VisualState;
use wfdiag_app::domain::subscriptions::InstallPrompt;
use wfdiag_native_ai_chat::SubscriptionAuthProvider;
use wfdiag_native_ai_chat::workers::subscription_install::SubscriptionInstallFallbackReason;
use wfdiag_native_ai_provider::AIProviderStatus;
use wfdiag_native_diagnostics::DiagnosticTask;
use wfdiag_native_settings::AppSettings;
use windows_reactor::*;

/// Whether the draft differs from the saved settings in a way Save would
/// persist. The Quick Scan selection compares as a set, with "no custom
/// selection" equal to the shipping defaults: un-ticking and re-ticking a task
/// reorders the list without changing what a Quick Scan runs.
fn settings_draft_is_dirty(draft: &AppSettings, saved: &AppSettings) -> bool {
    fn quick_scan_set(settings: &AppSettings) -> Vec<String> {
        let mut tasks: Vec<String> = settings
            .quick_scan_tasks
            .clone()
            .filter(|tasks| !tasks.is_empty())
            .unwrap_or_else(|| {
                crate::app::consts::QUICK_SCAN_TASK_IDS
                    .iter()
                    .map(|id| (*id).to_string())
                    .collect()
            });
        tasks.sort_unstable();
        tasks.dedup();
        tasks
    }
    if quick_scan_set(draft) != quick_scan_set(saved) {
        return true;
    }
    let mut draft = draft.clone();
    draft.quick_scan_tasks.clone_from(&saved.quick_scan_tasks);
    draft != *saved
}

impl SettingsDialog {
    /// The dialog itself, and the install prompt it can raise.
    ///
    /// Returns `(dialog, install_prompt)`: the shell hosts the first in the
    /// root grid and the second in the permanent overlay host.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn view(
        &self,
        env: &ShellEnv<'_>,
        provider_status: Option<&AIProviderStatus>,
        status_loading: bool,
        engine_running: bool,
        catalog: &[DiagnosticTask],
        vc: &mut ViewContext<WfdiagShell>,
    ) -> (View, View) {
        let settings_status = if self.loading {
            Some(("Loading settings…".to_string(), false))
        } else if self.saving {
            Some(("Saving settings…".to_string(), false))
        } else if let Some(error) = self.save_error.as_ref() {
            Some((format!("Settings were not saved: {error}"), true))
        } else {
            self.error.as_ref().map(|error| {
                (
                    format!("Settings persistence is unavailable: {error}"),
                    true,
                )
            })
        };
        let settings_editable = !self.loading && !self.saving && !self.subscription_install_busy;
        let settings_can_save = settings_editable
            && !self.ondevice_setup.busy()
            && (env.deterministic_visual || engine_running);
        let settings_phi_gate = ondevice_preference_gate(
            &self.draft.preferred_ai_provider,
            provider_status,
            status_loading,
        );
        let dialog: View = if self.open {
            let epoch = self.epoch;
            let subscription_provider =
                subscription_auth_provider_for_setup(self.provider_setup_index)
                    .unwrap_or(SubscriptionAuthProvider::Codex);
            let subscription_state = subscription_auth_provider_for_setup(
                self.provider_setup_index,
            )
            .and_then(|provider| {
                self.subscription_auth_states
                    .get(subscription_auth_state_index(provider))
            });
            let subscription_install_active = self.subscription_install_busy
                && subscription_auth_provider_for_setup(self.provider_setup_index)
                    == Some(subscription_provider);
            // The fixture that used to scroll to the dialog's foot now opens
            // the General section, which holds the same rows.
            let section = if env.visual_state == VisualState::SettingsBottom {
                SettingsSection::General
            } else {
                self.section
            };
            let dirty = settings_draft_is_dirty(&self.draft, env.settings)
                || self
                    .provider_key_drafts
                    .values()
                    .iter()
                    .any(|draft| !draft.is_empty());
            let (dialog_width, dialog_height) =
                settings_dialog_size(env.window_size.width, env.window_size.height);
            let help = crate::widgets::chrome::flow_rows(
                vec![
                    (
                        crate::widgets::buttons::popup_button(env.palette, false)
                            .content("Keyboard shortcuts")
                            .automation_name("Keyboard shortcuts")
                            .on_click(vc.message(Message::Shortcuts(
                                crate::dialogs::shortcuts_help::state::ShortcutHelpMsg::Show,
                            )))
                            .into(),
                        177.,
                    ),
                    (
                        crate::widgets::buttons::popup_button(env.palette, false)
                            .content("About")
                            .automation_name("About")
                            .on_click(vc.message(Message::About(
                                crate::dialogs::about::state::AboutMsg::Open,
                            )))
                            .into(),
                        91.,
                    ),
                ],
                (dialog_width / env.text_scale - 204.).max(200.),
                8.,
                HorizontalAlignment::Left,
            );
            settings_dialog(
                env.text_scale,
                help,
                env.palette,
                env.theme,
                section,
                dirty,
                vc.callback(|section| Message::Settings(SettingsMsg::SelectSection(section))),
                (dialog_width, dialog_height),
                &self.draft,
                &settings_phi_gate,
                provider_status,
                status_loading,
                env.deterministic_visual,
                self.provider_setup_index,
                self.provider_catalogs.get(self.provider_setup_index),
                if self.provider_setup_index == 0 {
                    crate::dialogs::settings::view::ondevice_setup_view(
                        env.palette,
                        &self.ondevice_setup,
                        provider_status,
                        status_loading,
                        settings_editable && engine_running,
                        epoch,
                        vc,
                    )
                } else {
                    crate::widgets::chrome::empty_view()
                },
                crate::dialogs::settings::view::chatgpt_accounts_view(
                    env.palette,
                    &self.chatgpt,
                    self.provider_setup_index == 10,
                    settings_editable,
                    vc,
                ),
                subscription_state,
                self.subscription_auth_error.as_deref(),
                subscription_install_active,
                self.subscription_install_progress.as_ref(),
                self.subscription_install_error.as_deref(),
                settings_editable,
                settings_can_save,
                self.saving,
                settings_status,
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::ThemeSelectionChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::ExportFormatSelectionChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::AutoSaveChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::NotificationsChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::ScanOnStartupChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::CloseToTrayChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::MaxConcurrentTasksChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::AiEnabledChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::PreferredAiProviderSelectionChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::RememberSharingChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::CloudFallbackSelectionChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::NetworkGroundingChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::NetworkTestsChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::AutoFixSafeIssuesChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::AssistantMayRunSafeFixesChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::CodexCliPathChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::CodexModelSelectionChanged(value),
                    })
                }),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::ProviderSetupSelectionChanged(value),
                    })
                }),
                vc.message(Message::Settings(SettingsMsg::ActivateSetupProvider)),
                vc.callback(move |value| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::ProviderModelSelectionChanged(value),
                    })
                }),
                vc.message(Message::Settings(SettingsMsg::RefreshProviderModels)),
                vc.message(Message::Settings(SettingsMsg::CancelProviderModels)),
                vc.message(Message::Settings(SettingsMsg::RefreshSubscriptionAuth(
                    subscription_provider,
                ))),
                vc.message(Message::Settings(SettingsMsg::StartSubscriptionSignIn(
                    subscription_provider,
                ))),
                vc.message(Message::Settings(SettingsMsg::StartSubscriptionSignOut(
                    subscription_provider,
                ))),
                vc.message(Message::Settings(SettingsMsg::CancelSubscriptionAuth)),
                vc.message(Message::Settings(SettingsMsg::RequestSubscriptionInstall(
                    subscription_provider,
                ))),
                vc.message(Message::Settings(SettingsMsg::CancelSubscriptionInstall)),
                vc.callback(move |(field, value)| {
                    Message::Settings(SettingsMsg::Dialog {
                        epoch,
                        action: SettingsDialogAction::ProviderTextChanged(field, value),
                    })
                }),
                vc.message(Message::Settings(SettingsMsg::Dialog {
                    epoch,
                    action: SettingsDialogAction::Cancel,
                })),
                vc.message(Message::Settings(SettingsMsg::Dialog {
                    epoch,
                    action: SettingsDialogAction::Save,
                })),
                self.provider_key_drafts.values(),
                self.draft.provider_key_flags(),
                vc.callback(move |(index, value)| {
                    Message::Settings(SettingsMsg::ProviderKeyDraftChanged(index, value))
                }),
                vc.callback(|value| Message::Settings(SettingsMsg::StoreProviderKey(value))),
                vc.callback(|value| Message::Settings(SettingsMsg::ClearProviderKey(value))),
                catalog,
                vc.callback(|value| Message::Settings(SettingsMsg::ToggleQuickScanTask(value))),
                crate::dialogs::settings::view::graph_preview(env, &self.draft, section),
                vc.callback(move |action| Message::Settings(SettingsMsg::Dialog { epoch, action })),
            )
        } else {
            crate::widgets::chrome::empty_view()
        };

        let install_dialog: View = if let Some(prompt) = self.subscription_install_prompt {
            let (title, primary, body) = match prompt {
                InstallPrompt::Winget { provider } => {
                    let cli = match provider {
                        SubscriptionAuthProvider::Codex => "OpenAI Codex CLI",
                        SubscriptionAuthProvider::ClaudeCode => "Anthropic Claude Code CLI",
                    };
                    (
                        format!("Install {cli}?"),
                        "Install with winget",
                        format!(
                            "WFDiag will ask Windows Package Manager to install the official {cli} package. The installer runs only after this confirmation. After installation, WFDiag verifies the absolute executable path and does not sign in automatically."
                        ),
                    )
                }
                InstallPrompt::VendorFallback { provider, reason } => {
                    let cli = match provider {
                        SubscriptionAuthProvider::Codex => "OpenAI Codex CLI",
                        SubscriptionAuthProvider::ClaudeCode => "Anthropic Claude Code CLI",
                    };
                    let reason = match reason {
                        SubscriptionInstallFallbackReason::WingetUnavailable => {
                            "Windows Package Manager is unavailable"
                        }
                        SubscriptionInstallFallbackReason::WingetFailed => {
                            "Windows Package Manager could not complete the installation"
                        }
                        SubscriptionInstallFallbackReason::ExplicitApprovalMissing => {
                            "the vendor fallback has not been approved"
                        }
                    };
                    (
                        "Run the vendor PowerShell installer?".to_string(),
                        "Run vendor installer",
                        format!(
                            "{reason}. This is a separate approval to download and execute the current {cli} PowerShell bootstrap maintained by the vendor. Vendor scripts can change over time. WFDiag contains the process tree, applies a timeout, verifies the installed executable, and still does not sign in automatically."
                        ),
                    )
                }
            };
            let on_closed = vc.callback(move |result| {
                Message::Settings(SettingsMsg::SubscriptionInstallPromptClosed { prompt, result })
            });
            crate::widgets::chrome::dialog_host(
                ContentDialog::new()
                    .title(title)
                    .is_open(true)
                    .primary_button_text(primary)
                    .secondary_button_text("Cancel")
                    .on_closed(on_closed)
                    .content(
                        Border::new()
                            .width(430.0)
                            .padding(Thickness::new(18.0, 14.0, 18.0, 14.0))
                            .content(
                                TextBlock::new()
                                    .text(body)
                                    .font_size(crate::widgets::typography::BODY)
                                    .is_text_selection_enabled(true)
                                    .text_wrapping(TextWrapping::Wrap),
                            ),
                    ),
            )
        } else {
            crate::widgets::chrome::empty_view()
        };
        (dialog, install_dialog)
    }
}
