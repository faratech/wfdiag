//! The AI page: assistant workspace and scan report.

#![deny(unsafe_code)]

use crate::app::WfdiagShell;
use crate::app::consts::{AI_PROVIDER_IDS, BOT_AVATAR, CODEX_MODEL_IDS};
use crate::app::message::Message;
use crate::app::policy::{
    OnboardingAction, OnboardingCandidate, SignInBanner, SignInBannerAction,
    ai_runtime_pill_compact, ai_workspace_height, onboarding_candidates, ondevice_preference_gate,
    provider_display_name, provider_display_name_from_wire, provider_selector_labels,
    shell_uses_short_layout, sign_in_banner,
};
use crate::app::screen::ShellEnv;
use crate::app::state::{
    AiMode, AiPreparationUi, ChatDisplayMessage, ChatDisplayRole, CloudFallbackConsent,
    FullScanConsent, Page,
};
use crate::dialogs::settings::msg::SettingsMsg;
use crate::dialogs::settings::state::SettingsSection;
use crate::fixtures::visual::VisualState;
use crate::screens::ai::state::{AiMsg, AiScreen};
use crate::widgets::badges::status_dot;
use crate::widgets::buttons::{Tone, Toned};
use crate::widgets::chrome::{
    empty_view, estimated_label_width, fa_icon_label, flow_rows, page_header_with, segment_button,
    segmented,
};
use crate::widgets::icons;
use crate::widgets::icons::FaIcon;
use crate::widgets::markdown_render::{
    MarkdownStyle, render_markdown_lite, render_markdown_lite_arc,
};
use crate::widgets::palette_colors::Palette;
use crate::widgets::typography::{
    BODY, CAPTION, CARD_RADIUS, CONTROL_RADIUS, DIALOG_RADIUS, LABEL, MONOSPACE_FONT, ROW_RADIUS,
    SECTION, TITLE,
};
use std::collections::BTreeMap;
use wfdiag_app::domain::catalog::CatalogState;
use wfdiag_native_ai_chat::{
    ChatToolActivity, ChatToolActivityState, ChatToolHistory, ProviderUse,
};
use wfdiag_native_ai_provider::{
    AIProvider, AIProviderPreference, AIProviderStatus, parse_provider_preference, route_provider,
};
use wfdiag_native_settings::AppSettings;
use windows_reactor::*;

pub(crate) fn ai_provider_pill_content(
    preferred_provider: &str,
    deterministic_visual: bool,
    ai_enabled: bool,
    provider_status: Option<&AIProviderStatus>,
    provider_loading: bool,
    error: Option<&str>,
    remote_servers: &[AIProvider],
) -> (String, String, Option<String>, bool, bool) {
    if deterministic_visual {
        return (
            "Windows AI".to_string(),
            "·  On device".to_string(),
            None,
            true,
            false,
        );
    }
    if !ai_enabled {
        return (
            "AI disabled".to_string(),
            "·  Settings".to_string(),
            None,
            false,
            false,
        );
    }
    if provider_loading && provider_status.is_none() {
        return (
            "Checking AI provider".to_string(),
            "·  Please wait".to_string(),
            None,
            false,
            false,
        );
    }
    if error.is_some() {
        return (
            "AI unavailable".to_string(),
            "·  Check Settings".to_string(),
            None,
            false,
            false,
        );
    }
    // The same pure decision the engine takes (`route_provider`): an explicit
    // preference is honoured only while that provider is available and never
    // falls back; Auto walks the local-first chain. An explicit but
    // unavailable provider therefore reads "No provider · Not connected",
    // exactly as the Tauri shell's AIContext mirror does.
    let preferred = parse_provider_preference(preferred_provider);
    let active = provider_status.map_or(AIProvider::None, |status| {
        route_provider(preferred, status.availability())
    });
    let remote = remote_servers.contains(&active);
    let (provider, execution, cloud) = match active {
        AIProvider::AionInstruct => ("Aion Instruct Preview", "·  On device", false),
        AIProvider::PhiSilica => ("Windows AI", "·  On device", false),
        AIProvider::FoundryLocal if remote => ("Foundry Local", "·  Remote server", true),
        AIProvider::FoundryLocal => ("Foundry Local", "·  Local server", false),
        AIProvider::Ollama if remote => ("Ollama", "·  Remote server or cloud model", true),
        AIProvider::Ollama => ("Ollama", "·  Local server", false),
        AIProvider::ChatGPT => ("Using ChatGPT plan", "·  Subscription cloud", true),
        // It can be on this PC, yet pass requests on. The question before
        // sending names its address; here, claim neither.
        AIProvider::CustomOpenAI => ("Custom endpoint", "·  Your server", true),
        AIProvider::CodexCli => ("ChatGPT via Codex", "·  Subscription cloud", true),
        AIProvider::ClaudeCode => ("Claude Code", "·  Subscription cloud", true),
        AIProvider::OpenAI => ("OpenAI", "·  API cloud", true),
        AIProvider::Anthropic => ("Anthropic Claude", "·  API cloud", true),
        AIProvider::Gemini => ("Google Gemini", "·  API cloud", true),
        AIProvider::DeepSeek => ("DeepSeek", "·  API cloud", true),
        AIProvider::None => ("No provider", "·  Not connected", false),
    };
    let model = provider_status.and_then(|status| {
        status
            .providers
            .iter()
            .find(|p| p.id == active)
            .and_then(|p| p.model.clone())
    });
    (
        provider.to_string(),
        execution.to_string(),
        model,
        active != AIProvider::None,
        cloud,
    )
}

impl AiScreen {
    /// Paint the page from the screen's own state plus the chrome's env.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn view(&self, env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
        if let Some(plan) = self.workflow.as_ref()
            && self.mode == AiMode::Assistant
            && !self.plan_tucked
        {
            return super::workflow::workspace(env, plan, vc);
        }
        let provider_menu_items = build_provider_chip_menu_items(
            env.settings,
            self.provider_status.as_ref(),
            self.status_loading,
            &self.remote_servers,
            &self.provider_catalogs,
            &self.chatgpt,
        );
        let provider_menu = Menu::new(
            provider_menu_items,
            vc.callback(|key: Key| {
                provider_chip_menu_message(&key).unwrap_or(Message::Settings(
                    SettingsMsg::OpenSection(SettingsSection::AiAssistant),
                ))
            }),
        );
        let offer = self.full_scan_consent.clone().unwrap_or_default();
        let reply_to = self.full_scan_consent.clone();
        ai_page(
            &env.settings.preferred_ai_provider,
            env.palette,
            env.narrow,
            ai_runtime_pill_compact(env.page_width),
            // The panel's padding (14 px each side) and a scrollbar's room.
            (env.page_width - 44.).clamp(240., 740.),
            env.window_size.height,
            env.visual_state,
            env.deterministic_visual,
            env.settings.ai_enabled,
            self.mode,
            if reply_to.is_some() {
                &self.scan_reply
            } else {
                &self.chat_input
            },
            &self.composer_reference,
            self.answer.as_deref(),
            &self.messages,
            self.full_scan_consent.as_ref(),
            self.cloud_fallback_consent.as_ref(),
            self.provider_status.as_ref(),
            self.status_loading,
            self.status_error.as_deref(),
            &self.remote_servers,
            AiPreparationUi {
                intent: self.pending_intent.as_ref(),
                error: self.preparation_error.as_deref(),
                scan_busy: env.scan.busy,
                scan_cancelling: env.scan.cancelling,
                completed: env.scan.completed,
                total: env.scan.total,
                current_task: env.scan.current_task,
            },
            AiStreamUi {
                plan: (!self.summary_only && self.workflow.is_none() && !env.deterministic_visual)
                    .then(|| vc.message(Message::Ai(AiMsg::Plan))),
                transcript_reference: &self.transcript_reference,
                pinned_to_bottom: self.pinned_to_bottom,
                preparing_label: self.preparing_label.as_deref(),
                has_last_prompt: self.last_prompt.is_some(),
                jump_to_latest: vc.message(Message::Ai(AiMsg::JumpToLatest)),
                copy_message: vc.callback(|turn| Message::Ai(AiMsg::CopyMessage(turn))),
                retry_last_prompt: vc.message(Message::Ai(AiMsg::RetryLastPrompt)),
                use_followup: vc.callback(|prompt| Message::Ai(AiMsg::UsePrompt(prompt))),
            },
            vc.message(Message::Ai(AiMsg::SetMode(AiMode::Assistant))),
            vc.message(Message::Ai(AiMsg::SetMode(AiMode::ScanReport))),
            vc.callback(move |value: std::rc::Rc<str>| {
                Message::Ai(if let Some(request) = &reply_to {
                    AiMsg::ScanReplyChanged(request.clone(), value.to_string())
                } else {
                    AiMsg::ChatInputChanged(value.to_string())
                })
            }),
            vc.callback(|focused: bool| Message::Ai(AiMsg::ComposerFocus(focused))),
            vc.callback(|value| Message::Ai(AiMsg::UsePrompt(value))),
            vc.message(Message::Ai(AiMsg::SendChat)),
            vc.message(Message::Ai(AiMsg::NewConversation)),
            vc.message(Message::Ai(AiMsg::AllowCloudFallback)),
            vc.message(Message::Ai(AiMsg::NeverCloudFallback)),
            vc.message(Message::Ai(AiMsg::AnswerFullScan(offer.clone(), true))),
            vc.message(Message::Ai(AiMsg::AnswerFullScan(offer, false))),
            vc.message(Message::Settings(SettingsMsg::OpenSection(
                SettingsSection::AiAssistant,
            ))),
            provider_menu,
            vc.message(Message::Ai(AiMsg::CancelPendingIntent)),
            vc.message(Message::Ai(AiMsg::RetryPendingIntent)),
            self.report_text.as_deref(),
            self.report_provider.as_deref(),
            self.report_provider_use.as_ref(),
            self.report_generating,
            self.report_error.as_deref(),
            env.scan.has_results,
            vc.message(Message::Ai(AiMsg::GenerateReport)),
            vc.message(Message::Ai(AiMsg::RegenerateReport)),
            vc.message(Message::Ai(AiMsg::CancelReport)),
            vc.message(Message::Ai(AiMsg::CopyReport)),
            self.streaming,
            vc.message(Message::Ai(AiMsg::CancelChat)),
            env.settings.ai_onboarding_seen,
            vc.callback(|action| Message::Ai(AiMsg::OnboardingAction(action))),
            vc.message(Message::Ai(AiMsg::DismissOnboarding)),
            sign_in_banner(
                self.sign_in_required.as_ref(),
                self.sign_in_banner_dismissed.as_ref(),
            ),
            vc.callback(|action| Message::Ai(AiMsg::SignInBannerAction(action))),
            vc.message(Message::Ai(AiMsg::DismissSignInBanner)),
            StackPanel::new()
                .children((
                    self.local_setup_strip(env, vc),
                    pinned_reference(env, vc),
                    local_evidence(env, vc),
                ))
                .into(),
        )
    }
}

/// Pinning a chart never changes the evidence sent to a provider.
fn pinned_reference(env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
    use crate::{
        app::{shell_msg::ShellMsg, state::Page},
        widgets::cards,
    };
    let c = &env.telemetry.cursor;
    if !c.pinned() || env.scan.busy {
        return empty_view();
    }
    let Some(when) = c.selected_time(&env.telemetry.history) else {
        return empty_view();
    };
    let stamp = wfdiag_native_issues::Timestamp::from_secs(when).format("%Y-%m-%d %H:%M:%S");
    let route = if env.navigator.back_to_graph() {
        ShellMsg::Back
    } else {
        ShellMsg::Navigate(Some(Page::Monitor.tag().into()))
    };
    let p = env.palette;
    Button::new().tone(p,Tone::Secondary)
        .automation_name("Return to pinned graph")
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .margin(Thickness::new(0.,0.,0.,8.))
        .padding(Thickness::xy(12.,8.))
        .content(cards::caption(p,format!("Pinned locally · {stamp} UTC. The pin stays here. Live requests use a separate current sample. Return to the graph.")))
        .on_click(vc.message(Message::Shell(route))).into()
}

/// A local route back to the readings. This never stages a provider call.
fn local_evidence(env: &ShellEnv<'_>, vc: &mut ViewContext<WfdiagShell>) -> View {
    use crate::screens::diagnostics::state::{DiagnosticsMsg, GuideTab};
    use crate::widgets::cards;
    let p = env.palette;
    if env.scan.busy {
        return cards::caption(
            p,
            "Checking the PC · New readings will be available after assessment.",
        )
        .margin(Thickness::new(0., 0., 0., 8.))
        .into();
    }
    let Some(source) = env.scan.assistant_source else {
        return empty_view();
    };
    let route = |tab| Message::Diagnostics(DiagnosticsMsg::Section(tab));
    let open = |name: &'static str, cb: Callback<()>| {
        Button::new()
            .tone(p, Tone::Secondary)
            .automation_name(name)
            .content(name)
            .on_click(cb)
    };
    let links = StackPanel::new()
        .grid_column(1)
        .orientation(Orientation::Horizontal)
        .spacing(6.)
        .children((
            open("Explain locally", vc.message(route(GuideTab::Explanation))),
            open("See readings", vc.message(route(GuideTab::Details))),
        ));
    Border::new()
        .margin(Thickness::new(0., 0., 0., 8.))
        .content(
            Grid::new()
                .columns([GridLength::Star(1.), GridLength::Auto])
                .column_spacing(10.)
                .children((
                    cards::caption(
                        p,
                        format!("{} · {} local results", source.label(), source.results),
                    )
                    .vertical_alignment(VerticalAlignment::Center)
                    .is_text_selection_enabled(true),
                    links,
                )),
        )
        .into()
}

pub(crate) struct AiStreamUi<'a> {
    pub(crate) plan: Option<Callback<()>>,
    pub(crate) transcript_reference: &'a ElementRef<ScrollView>,
    pub(crate) pinned_to_bottom: bool,
    pub(crate) preparing_label: Option<&'a str>,
    pub(crate) has_last_prompt: bool,
    pub(crate) jump_to_latest: Callback<()>,
    pub(crate) copy_message: Callback<u64>,
    pub(crate) retry_last_prompt: Callback<()>,
    pub(crate) use_followup: Callback<String>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn ai_page(
    preferred_provider: &str,
    palette: Palette,
    narrow: bool,
    pill_compact: bool,
    content_width: f64,
    window_height: f64,
    visual_state: VisualState,
    deterministic_visual: bool,
    ai_enabled: bool,
    mode: AiMode,
    input: &str,
    composer_reference: &ElementRef<TextBox>,
    answer: Option<&str>,
    chat_messages: &[ChatDisplayMessage],
    full_scan_consent: Option<&FullScanConsent>,
    cloud_fallback_consent: Option<&CloudFallbackConsent>,
    provider_status: Option<&AIProviderStatus>,
    provider_loading: bool,
    provider_error: Option<&str>,
    remote_servers: &[AIProvider],
    preparation: AiPreparationUi<'_>,
    stream_ui: AiStreamUi<'_>,
    assistant_mode: Callback<()>,
    report_mode: Callback<()>,
    input_changed: Callback<std::rc::Rc<str>>,
    composer_focus: Callback<bool>,
    use_prompt: Callback<String>,
    send: Callback<()>,
    new_conversation: Callback<()>,
    allow_cloud_fallback: Callback<()>,
    never_cloud_fallback: Callback<()>,
    approve_full_scan: Callback<()>,
    dismiss_full_scan: Callback<()>,
    open_settings: Callback<()>,
    provider_menu: Menu,
    cancel_preparation: Callback<()>,
    retry_preparation: Callback<()>,
    report_text: Option<&str>,
    report_provider: Option<&str>,
    report_provider_use: Option<&ProviderUse>,
    report_generating: bool,
    report_error: Option<&str>,
    report_has_scan: bool,
    generate_report: Callback<()>,
    regenerate_report: Callback<()>,
    cancel_report: Callback<()>,
    copy_report: Callback<()>,
    chat_pending: bool,
    cancel_chat: Callback<()>,
    ai_onboarding_seen: bool,
    onboarding_action: Callback<OnboardingAction>,
    dismiss_onboarding: Callback<()>,
    sign_in_banner: Option<SignInBanner>,
    sign_in_banner_action: Callback<SignInBannerAction>,
    dismiss_sign_in_banner: Callback<()>,
    local_setup_strip: View,
) -> View {
    // #32: the one-time connect offer, derived from the probed rows. It only
    // applies to an enabled profile that has not dismissed it before.
    let onboarding: Vec<OnboardingCandidate> = if ai_enabled && !ai_onboarding_seen {
        onboarding_candidates(provider_status)
    } else {
        Vec::new()
    };
    let chat_interaction_blocked = preparation.intent.is_some()
        || full_scan_consent.is_some()
        || cloud_fallback_consent.is_some();
    let conversation_active = visual_state.is_conversation() || !chat_messages.is_empty();
    let prompts = [
        "Summarize my latest scan",
        "What failed and why?",
        "Any security concerns?",
        "How do I free up disk space?",
    ];
    // Suggestion chips are optional chrome: the Store shell drops them under
    // 650 px of height so the composer keeps its room.
    let prompt_buttons = if shell_uses_short_layout(window_height) {
        Vec::new()
    } else {
        prompts
            .into_iter()
            .map(|prompt| {
                let callback = use_prompt.clone();
                (
                    Button::new()
                        .tone(palette, Tone::Secondary)
                        .min_height(28.0)
                        .is_enabled(!provider_loading && !chat_pending && !chat_interaction_blocked)
                        .on_click(move || {
                            callback.call(prompt.to_string());
                        })
                        .content(TextBlock::new().text(prompt).font_size(CAPTION))
                        .into(),
                    estimated_label_width(prompt, CAPTION, 26.0),
                )
            })
            .collect::<Vec<_>>()
    };

    let (provider_label, execution_label, model_label, provider_ready, cloud_execution) =
        ai_provider_pill_content(
            preferred_provider,
            deterministic_visual,
            ai_enabled,
            provider_status,
            provider_loading,
            provider_error,
            remote_servers,
        );
    let configure_ai = open_settings.clone();
    let locality = execution_label.trim_start_matches('·').trim().to_string();
    let provider_chip = provider_chip(
        palette,
        &provider_label,
        &locality,
        model_label.as_deref(),
        if cloud_execution {
            palette.warn
        } else if provider_ready {
            palette.ok
        } else {
            palette.muted
        },
        pill_compact,
        provider_menu,
    );

    // The composer is part of the workspace's fixed bottom row. Matching the
    // workspace to the actual client height keeps it pinned in view instead
    // of forcing users to scroll past an artificial 550/650 px minimum.
    let workspace_height = ai_workspace_height(window_height);

    let workspace = if mode == AiMode::Assistant {
        ai_assistant_workspace(
            palette,
            narrow,
            content_width,
            visual_state,
            input,
            composer_reference,
            answer,
            chat_messages,
            full_scan_consent,
            cloud_fallback_consent,
            prompt_buttons,
            input_changed,
            composer_focus,
            deterministic_visual,
            ai_enabled,
            provider_loading,
            provider_ready || deterministic_visual,
            configure_ai,
            send,
            allow_cloud_fallback,
            never_cloud_fallback,
            approve_full_scan,
            dismiss_full_scan,
            preparation,
            stream_ui,
            cancel_preparation.clone(),
            retry_preparation.clone(),
            chat_pending,
            cancel_chat,
            &onboarding,
            onboarding_action.clone(),
            dismiss_onboarding.clone(),
            provider_chip,
        )
    } else {
        ai_scan_report_workspace(
            palette,
            report_text,
            report_provider,
            report_provider_use,
            report_generating,
            report_error,
            deterministic_visual,
            ai_enabled,
            provider_loading,
            provider_ready || deterministic_visual,
            open_settings,
            report_has_scan,
            generate_report,
            regenerate_report,
            cancel_report,
            copy_report,
            preparation,
            cancel_preparation,
            retry_preparation,
        )
    };

    // Header: the mode switch is the page's metadata; New conversation is
    // its one page action. (The old "WindowsForum Assistant" card header and
    // the runtime pill's gear — a third Settings gear on screen — are gone:
    // the provider chip in the composer opens AI settings.)
    let mode_switch = segmented(
        palette,
        vec![
            segment_button(
                palette,
                "Assistant",
                mode == AiMode::Assistant,
                assistant_mode,
            ),
            segment_button(
                palette,
                "Scan Report",
                mode == AiMode::ScanReport,
                report_mode,
            ),
        ],
    );
    let new_conversation_button: View = if mode == AiMode::Assistant && conversation_active {
        Button::new()
            .tone(palette, Tone::Secondary)
            .is_enabled(conversation_active && !chat_pending && !chat_interaction_blocked)
            .on_click(new_conversation)
            .automation_name("New conversation")
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(7.0)
                    .children((
                        SymbolIcon::new()
                            .symbol(Symbol::Add)
                            .width(12.0)
                            .height(12.0)
                            .vertical_alignment(VerticalAlignment::Center),
                        TextBlock::new()
                            .text("New conversation")
                            .font_size(BODY)
                            .font_weight(FontWeight::MEDIUM)
                            .vertical_alignment(VerticalAlignment::Center),
                    )),
            )
            .into()
    } else {
        empty_view()
    };
    let header_actions = new_conversation_button;

    // The sign-in banner shares the workspace's fixed height (an Auto row
    // above it), so it can never push the composer below the viewport.
    let banner: View = match sign_in_banner {
        Some(banner) if ai_enabled && !deterministic_visual => sign_in_banner_card(
            palette,
            &banner,
            sign_in_banner_action,
            dismiss_sign_in_banner,
        ),
        _ => empty_view(),
    };
    StackPanel::new()
        .spacing(0.0)
        .children((
            if narrow {
                // In the panel: the panel's own title row names it, so the
                // modes and actions get the full width.
                Grid::new()
                    .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
                    .columns([GridLength::Star(1.0), GridLength::Auto])
                    .column_spacing(8.0)
                    .children((
                        Border::new()
                            .horizontal_alignment(HorizontalAlignment::Left)
                            .vertical_alignment(VerticalAlignment::Center)
                            .content(mode_switch),
                        Border::new().grid_column(1).content(header_actions),
                    ))
                    .into()
            } else {
                page_header_with(palette, Page::Ai, mode_switch, header_actions)
            },
            Grid::new()
                .height(workspace_height)
                .rows([GridLength::Auto, GridLength::Star(1.0)])
                .children((
                    StackPanel::new().children((local_setup_strip, banner)),
                    Border::new().grid_row(1).content(workspace),
                )),
        ))
        .into()
}

fn configured_model_for_provider(provider: AIProvider, settings: &AppSettings) -> Option<&str> {
    match provider {
        AIProvider::FoundryLocal => settings.local_ai_model.as_deref(),
        AIProvider::Ollama => settings.ollama_model.as_deref(),
        AIProvider::CodexCli => settings.codex_model.as_deref(),
        AIProvider::ClaudeCode => settings.claude_model.as_deref(),
        AIProvider::OpenAI => settings.open_ai_model.as_deref(),
        AIProvider::Anthropic => settings.anthropic_model.as_deref(),
        AIProvider::Gemini => settings.gemini_model.as_deref(),
        AIProvider::DeepSeek => settings.deepseek_model.as_deref(),
        AIProvider::CustomOpenAI => settings.custom_model.as_deref(),
        AIProvider::AionInstruct
        | AIProvider::PhiSilica
        | AIProvider::ChatGPT
        | AIProvider::None => None,
    }
    .map(str::trim)
    .filter(|value| !value.is_empty())
}

pub(crate) fn build_provider_chip_menu_items(
    settings: &AppSettings,
    provider_status: Option<&AIProviderStatus>,
    provider_loading: bool,
    remote_servers: &[AIProvider],
    provider_catalogs: &BTreeMap<String, CatalogState>,
    chatgpt: &wfdiag_native_chatgpt::AccountSnapshot,
) -> Vec<MenuItem> {
    if !settings.ai_enabled {
        return vec![
            MenuItem::disabled("header:disabled", "AI insights are turned off"),
            MenuItem::separator("sep:settings"),
            MenuItem::item("settings:ai", "AI settings…"),
            MenuItem::item("settings:providers", "Configure providers…"),
        ];
    }

    let mut items = Vec::new();
    let preferred = parse_provider_preference(&settings.preferred_ai_provider);
    let active = provider_status.map_or(AIProvider::None, |status| {
        route_provider(preferred, status.availability())
    });

    // ---- Active provider's model switcher ---------------------------------
    if active == AIProvider::ChatGPT {
        if let Some(account) = chatgpt.selected()
            && !account.models.is_empty()
        {
            let mut model_items: Vec<MenuItem> = account
                .models
                .iter()
                .map(|model| {
                    let checked = account.model.as_deref() == Some(model.slug.as_str());
                    let label = if checked {
                        format!("✓ {}", model.display_name)
                    } else {
                        model.display_name.clone()
                    };
                    MenuItem::item(format!("model:chatgpt:{}", model.slug), label)
                })
                .collect();
            model_items.push(MenuItem::item("refresh_models", "Refresh models"));
            let current = account
                .model
                .as_deref()
                .map_or_else(|| "Model".to_string(), |slug| format!("Model ({slug})"));
            items.push(MenuItem::submenu("submenu:models", current, model_items));
            items.push(MenuItem::separator("sep:models"));
        }
    } else if !matches!(
        active,
        AIProvider::None | AIProvider::PhiSilica | AIProvider::AionInstruct
    ) {
        let wire = active.to_string();
        let current_model = configured_model_for_provider(active, settings);
        let catalog_state = provider_catalogs.get(&wire);
        let default_label = catalog_state
            .and_then(|state| state.catalog.as_ref())
            .and_then(|catalog| catalog.default_model.as_deref())
            .map_or_else(
                || "Use provider default".to_string(),
                |model| format!("Default ({model})"),
            );
        let default_text = if current_model.is_none() {
            format!("✓ {default_label}")
        } else {
            default_label
        };
        let mut model_items = vec![MenuItem::item(format!("model:{wire}:"), default_text)];
        if let Some(catalog) = catalog_state.and_then(|state| state.catalog.as_ref()) {
            for model in &catalog.models {
                let checked = current_model == Some(model.id.as_str());
                let base = model
                    .label
                    .as_deref()
                    .filter(|label| *label != model.id.as_str())
                    .map_or_else(
                        || model.id.clone(),
                        |label| format!("{label} · {}", model.id),
                    );
                let label = if checked { format!("✓ {base}") } else { base };
                model_items.push(MenuItem::item(format!("model:{wire}:{}", model.id), label));
            }
        } else if active == AIProvider::CodexCli {
            for model_id in CODEX_MODEL_IDS {
                let checked = current_model == Some(model_id);
                let label = if checked {
                    format!("✓ {model_id}")
                } else {
                    model_id.to_string()
                };
                model_items.push(MenuItem::item(format!("model:{wire}:{model_id}"), label));
            }
        } else if catalog_state.is_some_and(|state| state.loading) {
            model_items.push(MenuItem::disabled("models:loading", "Loading models…"));
        }
        model_items.push(MenuItem::item("refresh_models", "Refresh models"));
        let current_summary = current_model.unwrap_or("Default");
        items.push(MenuItem::submenu(
            "submenu:models",
            format!("Model ({current_summary})"),
            model_items,
        ));
        items.push(MenuItem::separator("sep:models"));
    }

    // ---- Provider switcher ------------------------------------------------
    let mut providers = Vec::new();
    let labels = provider_selector_labels(provider_status, provider_loading, remote_servers);
    let selected_wire = match preferred {
        AIProviderPreference::Auto => "auto",
        AIProviderPreference::AionInstruct => "aion_instruct",
        AIProviderPreference::PhiSilica => "phi_silica",
        AIProviderPreference::FoundryLocal => "foundry_local",
        AIProviderPreference::Ollama => "ollama",
        AIProviderPreference::ChatGPT => "chatgpt",
        AIProviderPreference::CustomOpenAI => "custom_openai",
        AIProviderPreference::CodexCli => "codex_cli",
        AIProviderPreference::ClaudeCode => "claude_code",
        AIProviderPreference::OpenAI => "openai",
        AIProviderPreference::Anthropic => "anthropic",
        AIProviderPreference::Gemini => "gemini",
        AIProviderPreference::DeepSeek => "deepseek",
    };
    for (id, label) in AI_PROVIDER_IDS.into_iter().zip(labels) {
        let checked = id == selected_wire;
        let display = if checked {
            format!("✓ {label}")
        } else {
            label
        };
        let blocked = matches!(id, "phi_silica" | "aion_instruct")
            && ondevice_preference_gate(id, provider_status, provider_loading)
                .validate()
                .is_err();
        if blocked {
            providers.push(MenuItem::disabled(format!("provider:{id}"), display));
        } else {
            providers.push(MenuItem::item(format!("provider:{id}"), display));
        }
    }

    items.push(MenuItem::submenu(
        "submenu:providers",
        "Change provider",
        providers,
    ));
    items.push(MenuItem::submenu(
        "submenu:setup",
        "Accounts and setup",
        [
            MenuItem::item("settings:providers", "Configure providers…"),
            MenuItem::separator("sep:account"),
            MenuItem::item(
                "settings:chatgpt",
                if chatgpt.connected() {
                    "Manage ChatGPT account"
                } else {
                    "Continue with ChatGPT"
                },
            ),
            MenuItem::item("settings:usage", "ChatGPT usage"),
        ],
    ));
    items.push(MenuItem::separator("sep:settings"));
    items.push(MenuItem::item("settings:ai", "AI settings…"));
    items
}

pub(crate) fn provider_chip_menu_message(key: &Key) -> Option<Message> {
    let raw = key.as_str()?;
    if raw == "settings:chatgpt" {
        return Some(Message::Settings(SettingsMsg::OpenChatGpt));
    }
    if raw == "settings:usage" {
        return Some(Message::Settings(SettingsMsg::ChatGptUsage));
    }
    if raw == "settings:ai" {
        return Some(Message::Settings(SettingsMsg::OpenSection(
            SettingsSection::AiAssistant,
        )));
    }
    if raw == "settings:providers" {
        return Some(Message::Settings(SettingsMsg::OpenSection(
            SettingsSection::Providers,
        )));
    }
    if raw == "refresh_models" {
        return Some(Message::Ai(AiMsg::RefreshActiveModels));
    }
    if let Some(wire) = raw.strip_prefix("provider:") {
        return Some(Message::Ai(AiMsg::SelectProvider(wire.to_string())));
    }
    if let Some(rest) = raw.strip_prefix("model:")
        && let Some((provider, model)) = rest.split_once(':')
    {
        return Some(Message::Ai(AiMsg::SelectModel {
            provider: provider.to_string(),
            model: (!model.is_empty()).then(|| model.to_string()),
        }));
    }
    None
}

/// The provider chip in the composer: status dot, provider, active model or
/// locality, and a chevron. Clicking opens a native WinUI dropdown menu to
/// switch models, switch providers, or jump to AI settings.
fn provider_chip(
    palette: Palette,
    provider: &str,
    locality: &str,
    model: Option<&str>,
    dot: Color,
    compact: bool,
    menu: Menu,
) -> View {
    let mut children: Vec<View> = vec![
        status_dot(dot),
        TextBlock::new()
            .text(provider)
            .font_size(CAPTION)
            .max_width(if compact { 150.0 } else { 200.0 })
            .text_trimming(TextTrimming::CharacterEllipsis)
            .vertical_alignment(VerticalAlignment::Center)
            .into(),
    ];
    let secondary_detail = model
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case(provider))
        .or_else(|| (!locality.is_empty()).then_some(locality));
    if !compact && let Some(detail) = secondary_detail {
        children.push(
            TextBlock::new()
                .text(detail)
                .font_size(CAPTION)
                .max_width(170.0)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .foreground(palette.muted)
                .vertical_alignment(VerticalAlignment::Center)
                .into(),
        );
    }
    children.push(
        // A font glyph, not a resized PathIcon: PathIcon geometry is drawn at
        // its native 16 px and a smaller box clips it instead of scaling.
        FontIcon::new()
            .glyph("\u{E70D}")
            .font_size(10.0)
            .foreground(palette.muted)
            .vertical_alignment(VerticalAlignment::Center)
            .into(),
    );
    let mut name = format!("AI provider: {provider}");
    if !locality.is_empty() {
        name.push_str(", ");
        name.push_str(locality);
    }
    if let Some(model) = model {
        name.push_str(", ");
        name.push_str(model);
    }
    name.push_str(". Choose provider or model");
    let chip = Button::new()
        .height(26.0)
        .automation_name(name)
        .padding(Thickness::xy(8.0, 0.0))
        .resource_overrides(
            ResourceOverrides::new()
                .set("ButtonBackground", Color::transparent())
                .set("ButtonBackgroundPointerOver", palette.active)
                .set("ButtonBackgroundPressed", palette.selected)
                .set("ButtonForeground", palette.secondary)
                .set("ButtonForegroundPointerOver", palette.text)
                .set("ButtonForegroundPressed", palette.text)
                .set("ButtonBorderBrush", palette.border_strong)
                .set("ButtonBorderBrushPointerOver", palette.border_strong)
                .set("ButtonBorderBrushPressed", palette.border_strong)
                .set("ButtonBorderThemeThickness", Thickness::uniform(1.0))
                .set("ButtonPadding", Thickness::xy(8.0, 0.0))
                .set("ControlCornerRadius", CornerRadius::uniform(ROW_RADIUS)),
        )
        .content(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(7.0)
                .children(children),
        )
        .menu(menu);
    match model {
        Some(model) => chip.tooltip(model),
        None => chip,
    }
}

fn sign_in_banner_card(
    palette: Palette,
    banner: &SignInBanner,
    action: Callback<SignInBannerAction>,
    dismiss: Callback<()>,
) -> View {
    let act = {
        let action = action.clone();
        let banner_action = banner.action;
        move || {
            action.call(banner_action);
        }
    };
    Border::new()
        .background(palette.card)
        .border_brush(palette.border)
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS)
        .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
        .padding(Thickness::new(14.0, 10.0, 12.0, 10.0))
        .automation_name(banner.title.clone())
        .content(
            Grid::new()
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(12.0)
                .children((
                    StackPanel::new().spacing(3.0).children((
                        TextBlock::new()
                            .text(banner.title.clone())
                            .font_size(BODY)
                            .font_weight(FontWeight::MEDIUM),
                        TextBlock::new()
                            .text(banner.body.clone())
                            .font_size(CAPTION)
                            .foreground(palette.muted)
                            .text_wrapping(TextWrapping::Wrap),
                    )),
                    StackPanel::new()
                        .grid_column(1)
                        .orientation(Orientation::Horizontal)
                        .spacing(8.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .children((
                            Button::new()
                                .tone(palette, Tone::Secondary)
                                .automation_name(format!(
                                    "{} · {}",
                                    banner.action_label, banner.title
                                ))
                                .on_click(act)
                                .content(banner.action_label),
                            Button::new()
                                .tone(palette, Tone::Ghost)
                                .automation_name("Not now")
                                .on_click(dismiss)
                                .content("Not now"),
                        )),
                )),
        )
        .into()
}

pub(crate) fn chat_tool_activity_view(palette: Palette, activity: &ChatToolActivity) -> View {
    let state_color = match activity.state {
        ChatToolActivityState::Done => palette.ok,
        ChatToolActivityState::Failed | ChatToolActivityState::TimedOut => palette.err,
        ChatToolActivityState::Cancelled | ChatToolActivityState::CancelRequested => palette.warn,
        ChatToolActivityState::Queued | ChatToolActivityState::Running => palette.accent,
    };
    let duration = activity
        .duration_ms
        .map(|duration| format!(" · {duration} ms"))
        .unwrap_or_default();
    let details = activity
        .model_error
        .as_deref()
        .or(activity.model_output.as_deref())
        .or(activity.result_preview.as_deref())
        .unwrap_or("No tool output is available yet.");
    // IsExpanded is left undeclared: a declared `false` is a controlled
    // property that Reactor writes back on the next render, snapping the
    // row shut while a reply streams.
    Expander::new()
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .header(
            Grid::new()
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(10.0)
                .children((
                    StackPanel::new().spacing(2.0).children((
                        TextBlock::new()
                            .text(activity.tool.clone())
                            .font_family(MONOSPACE_FONT)
                            .font_size(CAPTION)
                            .font_weight(FontWeight::SEMI_BOLD),
                        TextBlock::new()
                            .text(activity.args_summary.clone())
                            .font_size(LABEL)
                            .foreground(palette.muted)
                            .text_trimming(TextTrimming::CharacterEllipsis),
                    )),
                    TextBlock::new()
                        .grid_column(1)
                        .text(format!("{}{}", activity.state.as_str(), duration))
                        .font_size(LABEL)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .foreground(state_color)
                        .vertical_alignment(VerticalAlignment::Center),
                )),
        )
        .content(
            TextBlock::new()
                .text(details)
                .font_family(MONOSPACE_FONT)
                .font_size(LABEL)
                .foreground(if activity.model_error.is_some() {
                    palette.err
                } else {
                    palette.muted
                })
                .is_text_selection_enabled(true)
                .text_wrapping(TextWrapping::Wrap),
        )
        .into()
}

pub(crate) fn chat_tool_history_view(palette: Palette, history: &ChatToolHistory) -> View {
    if history.activities().is_empty() {
        return empty_view();
    }
    let rows = history
        .activities()
        .iter()
        .map(|activity| {
            KeyedView::new(
                activity.call_id.clone(),
                chat_tool_activity_view(palette, activity),
            )
        })
        .collect::<Vec<_>>();
    // The checks the assistant looked at fold into one quiet line; the raw
    // tool names, arguments and output stay one click away.
    let count = history.activities().len();
    Expander::new()
        .max_width(760.0)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .automation_name("What the assistant looked at")
        .header(
            TextBlock::new()
                .text(if count == 1 {
                    "Based on 1 look at this PC".to_owned()
                } else {
                    format!("Based on {count} looks at this PC")
                })
                .font_size(crate::widgets::typography::CAPTION)
                .foreground(palette.muted),
        )
        .content(StackPanel::new().spacing(4.0).keyed_children(rows))
        .into()
}

pub(crate) fn ai_preparation_panel(
    palette: Palette,
    title: &'static str,
    description: &'static str,
    preparation: AiPreparationUi<'_>,
    cancel: Callback<()>,
    retry: Callback<()>,
) -> View {
    let full_scan = matches!(
        preparation.intent,
        Some(wfdiag_app::domain::ai_intent::PendingAiIntent::AfterFullScan { .. })
    );
    let progress = if preparation.total == 0 {
        0.0
    } else {
        (preparation.completed as f64 / preparation.total as f64 * 100.0).clamp(0.0, 100.0)
    };
    let activity: View = if let Some(error) = preparation.error {
        StackPanel::new()
            .spacing(10.0)
            .children((
                TextBlock::new()
                    .text(error)
                    .font_size(12.0)
                    .foreground(palette.err)
                    .text_wrapping(TextWrapping::Wrap)
                    .max_width(560.0)
                    .horizontal_alignment(HorizontalAlignment::Center),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .children((
                        Button::new()
                            .tone(palette, Tone::Secondary)
                            .on_click(retry)
                            .automation_name("Retry pending AI request")
                            .content("Retry"),
                        Button::new()
                            .tone(palette, Tone::Ghost)
                            .on_click(cancel)
                            .automation_name("Cancel pending AI request")
                            .content("Cancel AI request"),
                    )),
            ))
            .into()
    } else {
        let activity_text = if preparation.scan_cancelling {
            "Stopping the prerequisite scan…".to_string()
        } else if preparation.scan_busy {
            preparation.current_task.map_or_else(
                || "Starting the prerequisite scan…".to_string(),
                |task| format!("Scanning · {task}"),
            )
        } else if full_scan {
            "Waiting for the Full Scan assessment…".to_string()
        } else {
            "Waiting to start the prerequisite scan…".to_string()
        };
        let mut action_buttons: Vec<View> = Vec::with_capacity(2);
        if !preparation.scan_busy && !full_scan {
            action_buttons.push(
                Button::new()
                    .tone(palette, Tone::Secondary)
                    .on_click(retry)
                    .automation_name("Start prerequisite scan")
                    .content("Start scan")
                    .into(),
            );
        }
        action_buttons.push(
            Button::new()
                .tone(palette, Tone::Ghost)
                .on_click(cancel)
                .automation_name("Cancel pending AI request")
                .content("Cancel AI request")
                .into(),
        );
        StackPanel::new()
            .spacing(10.0)
            .children((
                TextBlock::new()
                    .text(activity_text)
                    .font_size(12.0)
                    .foreground(palette.muted)
                    .horizontal_alignment(HorizontalAlignment::Center),
                if preparation.scan_busy && preparation.total == 0 {
                    crate::widgets::feedback::spinner(palette, 16.0)
                } else {
                    Border::new()
                        .max_width(310.0)
                        .content(crate::widgets::feedback::progress_line(
                            palette,
                            progress / 100.0,
                        ))
                        .into()
                },
                TextBlock::new()
                    .text(if preparation.total == 0 {
                        "Preparing scan plan".to_string()
                    } else {
                        format!(
                            "{} of {} diagnostics collected",
                            preparation.completed, preparation.total
                        )
                    })
                    .font_size(LABEL)
                    .foreground(palette.muted)
                    .horizontal_alignment(HorizontalAlignment::Center),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .children(action_buttons),
            ))
            .into()
    };

    StackPanel::new()
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center)
        .spacing(10.0)
        .children((
            icons::path(FaIcon::MagnifyingGlass)
                .width(24.0)
                .height(24.0)
                .horizontal_alignment(HorizontalAlignment::Center),
            TextBlock::new()
                .text(title)
                .font_size(TITLE)
                .font_weight(FontWeight::SEMI_BOLD)
                .horizontal_alignment(HorizontalAlignment::Center),
            TextBlock::new()
                .text(description)
                .font_size(12.0)
                .foreground(palette.muted)
                .text_wrapping(TextWrapping::Wrap)
                .max_width(540.0)
                .horizontal_alignment(HorizontalAlignment::Center),
            activity,
        ))
        .into()
}

/// The one-time connect offer's rows: one proposal per detected provider,
/// then "Not now" (dismiss) and the plain Settings route. With no
/// proposals the layout is exactly what shipped before #32.
#[allow(clippy::too_many_lines)]
fn onboarding_rows(
    onboarding: &[OnboardingCandidate],
    onboarding_action: Callback<OnboardingAction>,
    dismiss_onboarding: Callback<()>,
    open_settings: Callback<()>,
    configure_label: &'static str,
    palette: Palette,
) -> Vec<View> {
    if onboarding.is_empty() {
        return vec![
            Button::new()
                .tone(palette, Tone::Secondary)
                .on_click(open_settings)
                .content(configure_label)
                .into(),
        ];
    }
    let mut rows = Vec::new();
    for candidate in onboarding {
        let button = match candidate.action {
            OnboardingAction::OpenSettings => Button::new()
                .tone(palette, Tone::Ghost)
                .on_click(open_settings.clone())
                .content(candidate.label),
            _ => {
                let callback = onboarding_action.clone();
                let action = candidate.action;
                Button::new()
                    .tone(palette, Tone::Secondary)
                    .on_click(move || {
                        callback.call(action);
                    })
                    .content(candidate.label)
            }
        };
        rows.push(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(10.0)
                .vertical_alignment(VerticalAlignment::Center)
                .children((
                    TextBlock::new()
                        .text(candidate.detail)
                        .font_size(12.0)
                        .foreground(palette.muted)
                        .vertical_alignment(VerticalAlignment::Center),
                    button,
                ))
                .into(),
        );
    }
    rows.push(
        Button::new()
            .tone(palette, Tone::Ghost)
            .on_click(dismiss_onboarding)
            .content("Not now")
            .into(),
    );
    rows
}

/// The prose style for assistant replies and the scan report: 14 px body
/// with roomier block spacing, so a reply reads as text rather than a
/// widget.
fn prose_style(palette: Palette) -> MarkdownStyle {
    MarkdownStyle {
        body_font_size: SECTION,
        heading_font_size: TITLE,
        code_font_size: CAPTION,
        block_spacing: 12.0,
        ..MarkdownStyle::with_palette(palette.text, palette.card_strong, palette.border)
    }
}

/// The reading column every transcript row, consent card and the composer
/// share, so they line up at any window width.
const READING_WIDTH: f64 = 760.0;

fn reading_column(content: impl Into<View>) -> Border {
    Border::new()
        .max_width(READING_WIDTH)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .content(content)
}

/// "WF Assistant · <provider>" above an assistant reply.
fn assistant_attribution(palette: Palette, provider: &str) -> View {
    // A grid, not a horizontal StackPanel: the provider text needs a bounded
    // column to ellipsise.
    Grid::new()
        .columns([GridLength::Auto, GridLength::Star(1.0)])
        .column_spacing(8.0)
        .children((
            TextBlock::new()
                .text("WF Assistant")
                .font_size(CAPTION)
                .font_weight(FontWeight::MEDIUM)
                .foreground(palette.secondary),
            TextBlock::new()
                .grid_column(1)
                .text(provider)
                .font_size(CAPTION)
                .foreground(palette.muted)
                .text_wrapping(TextWrapping::NoWrap)
                .text_trimming(TextTrimming::CharacterEllipsis),
        ))
        .into()
}

/// A user turn: a right-aligned bubble with a tucked bottom-right corner.
fn user_bubble(palette: Palette, text: impl AsRef<str>) -> View {
    Border::new()
        .horizontal_alignment(HorizontalAlignment::Right)
        .max_width(READING_WIDTH * 0.78)
        .padding(Thickness::new(13.0, 9.0, 13.0, 9.0))
        .background(palette.selected)
        .corner_radius(CornerRadius::new(12.0, 12.0, 3.0, 12.0))
        .automation_name("You")
        .content(
            TextBlock::new()
                .text(text)
                .font_size(SECTION)
                .line_height(21.0)
                .foreground(palette.text)
                .is_text_selection_enabled(true)
                .text_wrapping(TextWrapping::Wrap),
        )
        .into()
}

/// An inline failure notice: error-tinted row, never a red chat bubble.
fn failure_notice(palette: Palette, message: impl AsRef<str>, actions: Vec<View>) -> View {
    Border::new()
        .padding(Thickness::new(12.0, 7.0, 8.0, 7.0))
        .background(palette.err_bg)
        .border_brush(palette.err_bg)
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS)
        .content(
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(9.0)
                .children((
                    FontIcon::new()
                        .glyph("\u{E7BA}")
                        .font_size(14.0)
                        .foreground(palette.err)
                        .vertical_alignment(VerticalAlignment::Center),
                    TextBlock::new()
                        .grid_column(1)
                        .text(message)
                        .font_size(BODY)
                        .foreground(palette.err)
                        .is_text_selection_enabled(true)
                        .text_wrapping(TextWrapping::Wrap)
                        .vertical_alignment(VerticalAlignment::Center),
                    StackPanel::new()
                        .grid_column(2)
                        .orientation(Orientation::Horizontal)
                        .spacing(6.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .children(actions),
                )),
        )
        .into()
}

/// A bordered decision card (Full Scan request, cloud fallback consent).
fn decision_card(
    palette: Palette,
    title: String,
    details: Vec<String>,
    caption: &'static str,
    actions: Vec<View>,
) -> View {
    let mut text: Vec<View> = vec![
        TextBlock::new()
            .text(title)
            .font_size(BODY)
            .font_weight(FontWeight::SEMI_BOLD)
            .text_wrapping(TextWrapping::Wrap)
            .into(),
    ];
    for detail in details {
        text.push(
            TextBlock::new()
                .text(detail)
                .font_size(CAPTION)
                .foreground(palette.secondary)
                .text_wrapping(TextWrapping::Wrap)
                .into(),
        );
    }
    text.push(
        TextBlock::new()
            .text(caption)
            .font_size(CAPTION)
            .foreground(palette.muted)
            .text_wrapping(TextWrapping::Wrap)
            .into(),
    );
    Border::new()
        .padding(Thickness::new(14.0, 10.0, 10.0, 10.0))
        .background(palette.card)
        .border_brush(palette.border_strong)
        .border_thickness(1.0)
        .corner_radius(CARD_RADIUS)
        .content(
            Grid::new()
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(12.0)
                .children((
                    StackPanel::new().spacing(3.0).children(text),
                    StackPanel::new()
                        .grid_column(1)
                        .orientation(Orientation::Horizontal)
                        .spacing(6.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .children(actions),
                )),
        )
        .into()
}

/// A centred empty / status state inside a workspace.
fn workspace_empty_state(
    palette: Palette,
    icon: FaIcon,
    title: &'static str,
    detail: &'static str,
    actions: Vec<View>,
) -> View {
    StackPanel::new()
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center)
        .max_width(480.0)
        .spacing(10.0)
        .children((
            icons::path(icon)
                .width(24.0)
                .height(24.0)
                .horizontal_alignment(HorizontalAlignment::Center),
            TextBlock::new()
                .text(title)
                .font_size(TITLE)
                .font_weight(FontWeight::SEMI_BOLD)
                .text_wrapping(TextWrapping::Wrap)
                .text_alignment(TextAlignment::Center)
                .horizontal_alignment(HorizontalAlignment::Center)
                .automation_heading_level(AutomationHeadingLevel::Level2),
            TextBlock::new()
                .text(detail)
                .font_size(BODY)
                .line_height(20.0)
                .foreground(palette.secondary)
                .text_wrapping(TextWrapping::Wrap)
                .text_alignment(TextAlignment::Center)
                .horizontal_alignment(HorizontalAlignment::Center),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .margin(Thickness::new(0.0, 4.0, 0.0, 0.0))
                .horizontal_alignment(HorizontalAlignment::Center)
                .children(actions),
        ))
        .into()
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn ai_assistant_workspace(
    palette: Palette,
    narrow: bool,
    content_width: f64,
    visual_state: VisualState,
    input: &str,
    composer_reference: &ElementRef<TextBox>,
    answer: Option<&str>,
    chat_messages: &[ChatDisplayMessage],
    full_scan_consent: Option<&FullScanConsent>,
    cloud_fallback_consent: Option<&CloudFallbackConsent>,
    prompt_buttons: Vec<(View, f64)>,
    input_changed: Callback<std::rc::Rc<str>>,
    composer_focus: Callback<bool>,
    deterministic_visual: bool,
    ai_enabled: bool,
    provider_loading: bool,
    provider_ready: bool,
    open_settings: Callback<()>,
    send: Callback<()>,
    allow_cloud_fallback: Callback<()>,
    never_cloud_fallback: Callback<()>,
    approve_full_scan: Callback<()>,
    dismiss_full_scan: Callback<()>,
    preparation: AiPreparationUi<'_>,
    stream_ui: AiStreamUi<'_>,
    cancel_preparation: Callback<()>,
    retry_preparation: Callback<()>,
    chat_pending: bool,
    cancel_chat: Callback<()>,
    onboarding: &[OnboardingCandidate],
    onboarding_action: Callback<OnboardingAction>,
    dismiss_onboarding: Callback<()>,
    provider_chip: View,
) -> View {
    let conversation_active = visual_state.is_conversation() || !chat_messages.is_empty();
    let strip_open_settings = open_settings.clone();
    let interaction_blocked = preparation.intent.is_some()
        || full_scan_consent.is_some()
        || cloud_fallback_consent.is_some();
    let answering_scan = full_scan_consent.is_some()
        && cloud_fallback_consent.is_none()
        && preparation.intent.is_none()
        && !preparation.scan_busy
        && !chat_pending;
    let prose_max = if narrow { 620.0 } else { READING_WIDTH };

    // A decision the assistant is waiting on sits above the composer as a
    // card, so the conversation that led to it stays readable.
    let decision: Option<View> = if let Some(consent) = cloud_fallback_consent {
        Some(decision_card(
            palette,
            format!(
                "Continue with {}?",
                provider_display_name(consent.candidate)
            ),
            vec![format!(
                "{} could not answer before producing any output. {}",
                provider_display_name(consent.local_provider),
                consent.reason
            )],
            "Continuing may send this question and its bounded diagnostic evidence to the configured cloud provider. Your choice is saved in Settings.",
            vec![
                Button::new()
                    .tone(palette, Tone::Ghost)
                    .on_click(never_cloud_fallback)
                    .automation_name("Never use cloud fallback")
                    .content("Never use cloud")
                    .into(),
                Button::new()
                    .tone(palette, Tone::Primary)
                    .on_click(allow_cloud_fallback)
                    .automation_name("Allow cloud fallback")
                    .content("Allow cloud fallback")
                    .into(),
            ],
        ))
    } else {
        full_scan_consent.map(|consent| {
            decision_card(
                palette,
                "Run a Full Scan for more evidence?".to_string(),
                vec![consent.reason.clone(), consent.scope.clone()],
                "Reply Yes to run a new Full Scan and continue this question, or No to dismiss. No automatic repairs will run.",
                vec![
                    Button::new()
                        .tone(palette, Tone::Ghost)
                        .on_click(dismiss_full_scan)
                        .automation_name("Dismiss Full Scan request")
                        .content("Not now")
                        .into(),
                    Button::new()
                        .tone(palette, Tone::Primary)
                        .is_enabled(!chat_pending && !preparation.scan_busy)
                        .on_click(approve_full_scan)
                        .automation_name("Approve Full Scan")
                        .content("Approve Full Scan")
                        .into(),
                ],
            )
        })
    };

    let body: View = if preparation.is_chat() {
        let full = matches!(
            preparation.intent,
            Some(wfdiag_app::domain::ai_intent::PendingAiIntent::AfterFullScan { .. })
        );
        ai_preparation_panel(
            palette,
            if full {
                "Running your Full Scan"
            } else {
                "Preparing diagnostic context"
            },
            if full {
                "Your original question will continue with the new results. Cancel AI request stops the follow-up. You can stop the scan from PC health."
            } else {
                "Your question will continue once the scan and assessment finish."
            },
            preparation,
            cancel_preparation,
            retry_preparation,
        )
    } else if visual_state == VisualState::IssueToChat {
        ai_issue_to_chat_body(palette)
    } else if matches!(
        visual_state,
        VisualState::AiConversationDesktop
            | VisualState::AiConversationTopCompact
            | VisualState::AiConversationBottomCompact
    ) {
        ai_conversation_body(palette, visual_state)
    } else if !chat_messages.is_empty() {
        let rows = chat_messages
            .iter()
            .enumerate()
            .map(|(index, message)| {
                let is_user = message.role == ChatDisplayRole::User;
                let is_last = index + 1 == chat_messages.len();
                if is_user {
                    return KeyedView::new(
                        format!("{}-{:?}", message.turn, message.role),
                        user_bubble(palette, &message.text),
                    );
                }
                let provider = message.provider_use.as_ref().map_or_else(
                    || "Assistant".to_string(),
                    |provider| {
                        let name = provider_display_name_from_wire(&provider.provider_id);
                        let model = provider
                            .actual_models
                            .first()
                            .or(provider.requested_model.as_ref())
                            .map(|model| format!(" · {model}"))
                            .unwrap_or_default();
                        let fallback = provider
                            .fallback_from
                            .as_deref()
                            .map(|source| {
                                format!(
                                    " · fallback from {}",
                                    provider_display_name_from_wire(source)
                                )
                            })
                            .unwrap_or_default();
                        format!("{name}{model}{fallback}")
                    },
                );
                // Active assistant turn: show inline preparing/tool status
                // before the first token, stream smoothly as a live plain-text
                // `TextBlock` with a `▍` cursor (zero 60 Hz Markdown rebuild
                // flicker), then promote to memoized rich Markdown on `Done`.
                let failed = message.finish_reason.as_deref() == Some("error");
                let awaiting_first_token =
                    message.text.is_empty() && message.finish_reason.is_none();
                let streaming = chat_pending && message.finish_reason.is_none() && is_last;
                let active_tool_label = if streaming {
                    message
                        .tools
                        .activities()
                        .iter()
                        .rev()
                        .find(|activity| {
                            matches!(
                                activity.state,
                                wfdiag_native_ai_chat::ChatToolActivityState::Running
                            )
                        })
                        .map(wfdiag_native_ai_chat::ChatToolActivity::compatibility_summary)
                } else {
                    None
                };
                let message_content: View = if awaiting_first_token {
                    let wait_label = active_tool_label
                        .as_deref()
                        .or(stream_ui.preparing_label)
                        .unwrap_or("Thinking…");
                    Grid::new()
                        .columns([GridLength::Auto, GridLength::Star(1.0)])
                        .column_spacing(8.0)
                        .children((
                            crate::widgets::feedback::spinner(palette, 14.0),
                            TextBlock::new()
                                .grid_column(1)
                                .text(wait_label)
                                .font_size(BODY)
                                .foreground(palette.muted)
                                .text_wrapping(TextWrapping::Wrap)
                                .vertical_alignment(VerticalAlignment::Center),
                        ))
                        .into()
                } else if streaming {
                    let live_text = format!("{}▍", message.text);
                    let mut live_items: Vec<View> = Vec::with_capacity(2);
                    if let Some(tool_status) = active_tool_label {
                        live_items.push(
                            StackPanel::new()
                                .orientation(Orientation::Horizontal)
                                .spacing(6.0)
                                .children((
                                    crate::widgets::feedback::spinner(palette, 12.0),
                                    TextBlock::new()
                                        .text(tool_status)
                                        .font_size(CAPTION)
                                        .foreground(palette.muted)
                                        .vertical_alignment(VerticalAlignment::Center),
                                ))
                                .into(),
                        );
                    }
                    live_items.push(
                        TextBlock::new()
                            .text(live_text)
                            .font_size(SECTION)
                            .line_height(23.0)
                            .foreground(palette.text)
                            .is_text_selection_enabled(true)
                            .text_wrapping(TextWrapping::Wrap)
                            .into(),
                    );
                    StackPanel::new().spacing(6.0).children(live_items).into()
                } else if message.text.trim().is_empty() {
                    empty_view()
                } else if let Some(cached) = message.cached_text.as_ref() {
                    render_markdown_lite_arc(std::sync::Arc::clone(cached), prose_style(palette))
                } else {
                    render_markdown_lite(&message.text, prose_style(palette))
                };

                let mut reply_children: Vec<View> =
                    vec![assistant_attribution(palette, &provider), message_content];
                if let Some(source) = message.source {
                    reply_children.insert(
                        1,
                        crate::widgets::cards::caption(
                            palette,
                            format!("Available context · {}", source.label()),
                        )
                        .is_text_selection_enabled(true)
                        .into(),
                    );
                }
                if !message.tools.activities().is_empty() {
                    reply_children.push(chat_tool_history_view(palette, &message.tools));
                }
                if !message.proposals.is_empty() {
                    reply_children.push(
                        TextBlock::new()
                            .text(format!(
                                "Review requested: {}",
                                message.proposals.join(", ")
                            ))
                            .font_size(CAPTION)
                            .foreground(palette.warn)
                            .text_wrapping(TextWrapping::Wrap)
                            .into(),
                    );
                }
                let can_retry = is_last && !chat_pending && stream_ui.has_last_prompt;
                if let Some(terminal) = message.terminal_message.as_ref() {
                    if failed {
                        let mut actions: Vec<View> = Vec::new();
                        if can_retry {
                            actions.push(
                                Button::new()
                                    .tone(palette, Tone::Secondary)
                                    .min_height(28.0)
                                    .on_click(stream_ui.retry_last_prompt.clone())
                                    .automation_name("Retry last prompt")
                                    .content("Retry")
                                    .into(),
                            );
                        }
                        reply_children.push(failure_notice(palette, terminal, actions));
                    } else {
                        reply_children.push(
                            TextBlock::new()
                                .text(terminal.clone())
                                .font_size(CAPTION)
                                .foreground(palette.muted)
                                .into(),
                        );
                    }
                }
                if !streaming && message.finish_reason.is_some() {
                    let mut action_row: Vec<View> = Vec::with_capacity(2);
                    if !message.text.trim().is_empty() {
                        let copy_cb = stream_ui.copy_message.clone();
                        let turn_id = message.turn;
                        action_row.push(
                            View::from(
                                Button::new()
                                    .width(30.0)
                                    .tone_sized(palette, Tone::Icon, 28.0)
                                    .on_click(move || copy_cb.call(turn_id))
                                    .automation_name("Copy response")
                                    .content(icons::path(FaIcon::Copy).width(13.0).height(13.0)),
                            )
                            .tooltip("Copy"),
                        );
                    }
                    if can_retry && !failed {
                        action_row.push(
                            View::from(
                                Button::new()
                                    .width(30.0)
                                    .tone_sized(palette, Tone::Icon, 28.0)
                                    .on_click(stream_ui.retry_last_prompt.clone())
                                    .automation_name("Retry last prompt")
                                    .content(icons::path(FaIcon::Refresh).width(13.0).height(13.0)),
                            )
                            .tooltip("Regenerate"),
                        );
                    }
                    if !action_row.is_empty() {
                        reply_children.push(
                            StackPanel::new()
                                .orientation(Orientation::Horizontal)
                                .spacing(2.0)
                                .margin(Thickness::new(-6.0, 0.0, 0.0, 0.0))
                                .children(action_row)
                                .into(),
                        );
                    }
                }
                KeyedView::new(
                    format!("{}-{:?}", message.turn, message.role),
                    StackPanel::new()
                        .max_width(prose_max)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .spacing(8.0)
                        .children(reply_children),
                )
            })
            .collect::<Vec<_>>();
        let mut transcript_layers: Vec<View> = vec![
            ScrollView::new()
                .element_ref(stream_ui.transcript_reference)
                .content(
                    Border::new()
                        .padding(Thickness::new(4.0, 24.0, 4.0, 16.0))
                        .content(reading_column(
                            StackPanel::new()
                                .horizontal_alignment(HorizontalAlignment::Stretch)
                                .spacing(22.0)
                                .keyed_children(rows),
                        )),
                )
                .into(),
        ];
        if !stream_ui.pinned_to_bottom {
            transcript_layers.push(
                Button::new()
                    .tone(palette, Tone::Secondary)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .margin(Thickness::new(0.0, 0.0, 0.0, 10.0))
                    .min_height(28.0)
                    .on_click(stream_ui.jump_to_latest.clone())
                    .automation_name("Jump to latest message")
                    .content(
                        StackPanel::new()
                            .orientation(Orientation::Horizontal)
                            .spacing(6.0)
                            .children((
                                TextBlock::new().text("Jump to latest").font_size(CAPTION),
                                FontIcon::new().glyph("\u{E74B}").font_size(11.0),
                            )),
                    )
                    .into(),
            );
        }
        Grid::new().children(transcript_layers).into()
    } else if let Some(answer) = answer {
        ScrollViewer::new()
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(
                Border::new()
                    .padding(Thickness::new(4.0, 24.0, 4.0, 16.0))
                    .content(reading_column(StackPanel::new().spacing(8.0).children((
                        assistant_attribution(palette, "Assistant"),
                        render_markdown_lite(answer, prose_style(palette)),
                    )))),
            )
            .into()
    } else if !deterministic_visual && (provider_loading && !provider_ready) {
        workspace_empty_state(
            palette,
            FaIcon::Refresh,
            "Checking AI availability…",
            "The assistant will be ready as soon as the provider check finishes.",
            Vec::new(),
        )
    } else if !deterministic_visual && (!ai_enabled || !provider_ready) {
        let configure_label = if ai_enabled {
            "Configure AI"
        } else {
            "Open Settings"
        };
        let mut rows: Vec<View> = vec![
            icons::path(if ai_enabled {
                FaIcon::CircleInfo
            } else {
                FaIcon::Gear
            })
            .width(24.0)
            .height(24.0)
            .horizontal_alignment(HorizontalAlignment::Center)
            .into(),
            TextBlock::new()
                .text(if ai_enabled {
                    "Connect an AI provider"
                } else {
                    "AI insights are turned off"
                })
                .font_size(TITLE)
                .font_weight(FontWeight::SEMI_BOLD)
                .horizontal_alignment(HorizontalAlignment::Center)
                .into(),
            TextBlock::new()
                .text(if ai_enabled {
                    "Choose a local, subscription, or API provider in Settings. Diagnostics remain on this PC until a cloud provider is used."
                } else {
                    "Enable them in Settings to use the assistant or create scan reports."
                })
                .font_size(BODY)
                .line_height(20.0)
                .foreground(palette.secondary)
                .text_wrapping(TextWrapping::Wrap)
                .text_alignment(TextAlignment::Center)
                .horizontal_alignment(HorizontalAlignment::Center)
                .max_width(480.0)
                .into(),
        ];
        rows.extend(onboarding_rows(
            onboarding,
            onboarding_action,
            dismiss_onboarding,
            open_settings,
            configure_label,
            palette,
        ));
        StackPanel::new()
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .spacing(10.0)
            .keyed_children(
                rows.into_iter()
                    .enumerate()
                    .map(|(index, view)| KeyedView::new(index, view)),
            )
            .into()
    } else {
        StackPanel::new()
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .spacing(6.0)
            .children((
                Border::new()
                    .margin(Thickness::new(0.0, 0.0, 0.0, 8.0))
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .content(bot_avatar(36.0)),
                TextBlock::new()
                    .text("What would you like to understand?")
                    .font_size(TITLE)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .automation_heading_level(AutomationHeadingLevel::Level2),
                TextBlock::new()
                    .text("Ask about the latest diagnostics, failures, risks, or next steps.")
                    .font_size(BODY)
                    .foreground(palette.secondary)
                    .horizontal_alignment(HorizontalAlignment::Center),
            ))
            .into()
    };

    let prompts: View =
        if !deterministic_visual && (provider_loading || !ai_enabled || !provider_ready) {
            empty_view()
        } else if !conversation_active {
            reading_column(
                Border::new()
                    .margin(Thickness::new(0.0, 0.0, 0.0, 8.0))
                    .content(flow_rows(
                        prompt_buttons,
                        content_width,
                        6.0,
                        HorizontalAlignment::Left,
                    )),
            )
            .into()
        } else if !chat_pending && !interaction_blocked && !deterministic_visual {
            const FOLLOWUPS: [&str; 2] = ["What should I fix first?", "Explain the cause"];
            let followup_chips: Vec<(View, f64)> = FOLLOWUPS
                .iter()
                .map(|prompt| {
                    let cb = stream_ui.use_followup.clone();
                    let text = (*prompt).to_string();
                    (
                        Button::new()
                            .tone(palette, Tone::Secondary)
                            .min_height(26.0)
                            .on_click(move || cb.call(text.clone()))
                            .content(TextBlock::new().text(*prompt).font_size(CAPTION))
                            .into(),
                        estimated_label_width(prompt, CAPTION, 26.0),
                    )
                })
                .collect();
            reading_column(flow_rows(
                followup_chips,
                content_width,
                6.0,
                HorizontalAlignment::Left,
            ))
            .margin(Thickness::new(0.0, 0.0, 0.0, 8.0))
            .into()
        } else {
            empty_view()
        };

    // A conversation whose provider has since dropped keeps its transcript
    // but says why the composer is disabled, as the Store shell's
    // `.chat-unavailable` strip does.
    let unavailable_strip: View = if conversation_active
        && !deterministic_visual
        && !provider_loading
        && (!ai_enabled || !provider_ready)
    {
        reading_column(
            Border::new()
                .padding(Thickness::new(12.0, 6.0, 8.0, 6.0))
                .background(palette.card)
                .border_brush(palette.border)
                .border_thickness(1.0)
                .corner_radius(CARD_RADIUS)
                .content(
                    Grid::new()
                        .columns([GridLength::Star(1.0), GridLength::Auto])
                        .column_spacing(12.0)
                        .children((
                            TextBlock::new()
                                .text(if ai_enabled {
                                    "The AI provider is unavailable · connect a provider to continue this conversation"
                                } else {
                                    "AI insights are turned off · enable them to continue this conversation"
                                })
                                .font_size(CAPTION)
                                .foreground(palette.secondary)
                                .text_wrapping(TextWrapping::Wrap)
                                .vertical_alignment(VerticalAlignment::Center),
                            Button::new()
                                .grid_column(1)
                                .tone(palette, Tone::Secondary)
                                .min_height(28.0)
                                .on_click(strip_open_settings)
                                .automation_name("Open Settings")
                                .content("Open Settings"),
                        )),
                ),
        )
        .margin(Thickness::new(0.0, 0.0, 0.0, 8.0))
        .into()
    } else {
        empty_view()
    };

    let decision_row: View = decision.map_or_else(empty_view, |card| {
        reading_column(card)
            .margin(Thickness::new(0.0, 0.0, 0.0, 10.0))
            .into()
    });

    let composer_placeholder = if answering_scan {
        "Reply Yes or No…"
    } else if preparation.intent.is_some() {
        "Preparing scan evidence…"
    } else if !deterministic_visual && (provider_loading && !provider_ready) {
        "Checking AI provider…"
    } else if !deterministic_visual && (!ai_enabled || !provider_ready) {
        "Configure an AI provider to start…"
    } else {
        "Ask about a diagnostic, error, or trend…"
    };

    // Stop replaces Send while a reply streams. Send is the page's one
    // primary action, so it steps down while a decision card owns that role.
    let send_button: View = if chat_pending {
        View::from(
            Button::new()
                .grid_column(1)
                .width(32.0)
                .tone_sized(palette, Tone::Secondary, 28.0)
                .padding(Thickness::uniform(0.0))
                .on_click(cancel_chat)
                .automation_name("Stop generating")
                .content(FontIcon::new().glyph("\u{E71A}").font_size(12.0)),
        )
        .tooltip("Stop")
    } else {
        View::from(
            Button::new()
                .grid_column(1)
                .width(32.0)
                .tone_sized(
                    palette,
                    // Fixture captures can show a decision card, which owns
                    // the one primary there too.
                    if interaction_blocked || deterministic_visual {
                        Tone::Secondary
                    } else {
                        Tone::Primary
                    },
                    28.0,
                )
                // Icon-only: the Primary/Secondary tones pad 11 px a side,
                // which leaves 8 px for a 16 px glyph in this 30 px button.
                .padding(Thickness::uniform(0.0))
                .is_enabled(
                    (answering_scan || (provider_ready && !interaction_blocked))
                        && !input.trim().is_empty(),
                )
                .on_click(send)
                .automation_name("Send chat message")
                .content(icons::path(FaIcon::PaperPlane)),
        )
        .tooltip("Send")
    };

    let plan_button = if !answering_scan
        && !chat_pending
        && let Some(plan) = stream_ui.plan
    {
        View::from(
            Button::new()
                .tone_sized(palette, Tone::Secondary, 28.0)
                .automation_name("Prepare a plan")
                .content("Plan")
                .is_enabled(
                    provider_ready
                        && ai_enabled
                        && !provider_loading
                        && !interaction_blocked
                        && !input.trim().is_empty(),
                )
                .on_click(plan),
        )
        .tooltip("Turn this message into steps you can review before anything runs")
    } else {
        empty_view()
    };

    let hint = if answering_scan {
        "Yes runs the Full Scan · No dismisses it · Your reply stays on this PC"
    } else if chat_pending {
        if chat_messages.last().is_some_and(|m| m.text.is_empty()) {
            "Waiting for response… · click Stop to cancel"
        } else {
            "Streaming response · click Stop to cancel"
        }
    } else {
        "Enter to send · Shift+Enter for new line"
    };

    let composer = reading_column(
        StackPanel::new().spacing(6.0).children((
            Border::new()
                // Focus events bubble: the keyboard hook claims Enter only
                // while focus is inside the composer, never in another box.
                .on_got_focus({
                    let focus = composer_focus.clone();
                    move |_| focus.call(true)
                })
                .on_lost_focus({
                    let focus = composer_focus.clone();
                    move |_| focus.call(false)
                })
                .background(palette.subtle_hover)
                .border_brush(palette.border_strong)
                .border_thickness(1.0)
                .corner_radius(DIALOG_RADIUS)
                .padding(Thickness::new(6.0, 6.0, 8.0, 8.0))
                .content(
                    StackPanel::new().spacing(6.0).children((
                        TextBox::new()
                            // Grows with the draft (36 → 108 px); Enter
                            // sends, Shift+Enter adds a line.
                            .min_height(36.0)
                            .max_height(108.0)
                            .accepts_return(true)
                            .text_wrapping(TextWrapping::Wrap)
                            .text(input)
                            .placeholder_text(composer_placeholder)
                            // An outlined field of its own: WinUI's hover
                            // and focus visuals cannot be restyled through
                            // Reactor, so a borderless transparent box would
                            // flash a system-coloured square inside the
                            // composer.
                            .background(palette.card_strong)
                            .border_brush(palette.border)
                            .border_thickness(1.0)
                            .corner_radius(CONTROL_RADIUS)
                            .padding(Thickness::new(10.0, 7.0, 10.0, 6.0))
                            .is_enabled(
                                deterministic_visual
                                    || answering_scan
                                    || (ai_enabled
                                        && provider_ready
                                        && !provider_loading
                                        && !interaction_blocked),
                            )
                            .on_text_changed(input_changed)
                            .element_ref(composer_reference)
                            .automation_name("Chat message"),
                        Grid::new()
                            .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto])
                            .column_spacing(8.0)
                            .margin(Thickness::new(2.0, 0.0, 0.0, 0.0))
                            .children((
                                Border::new()
                                    .horizontal_alignment(HorizontalAlignment::Left)
                                    .content(provider_chip),
                                Border::new().grid_column(1).content(plan_button),
                                Border::new().grid_column(2).content(send_button),
                            )),
                    )),
                ),
            TextBlock::new()
                .text(hint)
                .font_size(LABEL)
                .foreground(palette.muted)
                .horizontal_alignment(HorizontalAlignment::Center),
        )),
    );

    Border::new()
        .content(
            Grid::new()
                .rows([
                    GridLength::Star(1.0),
                    GridLength::Auto,
                    GridLength::Auto,
                    GridLength::Auto,
                    GridLength::Auto,
                ])
                .children((
                    Border::new().content(body),
                    Border::new().grid_row(1).content(prompts),
                    Border::new().grid_row(2).content(unavailable_strip),
                    Border::new().grid_row(3).content(decision_row),
                    Border::new().grid_row(4).content(composer),
                )),
        )
        .into()
}

pub(crate) fn ai_user_message(palette: Palette, text: &'static str) -> View {
    user_bubble(palette, text)
}

pub(crate) fn ai_assistant_message(palette: Palette, content: impl Into<View>) -> View {
    StackPanel::new()
        .spacing(8.0)
        .children((
            assistant_attribution(palette, "Windows AI · on device"),
            content.into(),
        ))
        .into()
}

pub(crate) fn ai_error_message(palette: Palette) -> View {
    ai_assistant_message(
        palette,
        failure_notice(
            palette,
            "The local provider failed, and cloud fallback was declined.",
            vec![
                Button::new()
                    .tone(palette, Tone::Ghost)
                    .min_height(28.0)
                    .content("Allow cloud fallback")
                    .into(),
                Button::new()
                    .tone(palette, Tone::Secondary)
                    .min_height(28.0)
                    .content("Retry")
                    .into(),
            ],
        ),
    )
}

pub(crate) fn ai_response_message(palette: Palette) -> View {
    let paragraph = |text: &'static str| {
        TextBlock::new()
            .text(text)
            .font_size(SECTION)
            .line_height(23.0)
            .text_wrapping(TextWrapping::Wrap)
    };

    ai_assistant_message(
        palette,
        StackPanel::new().spacing(12.0).children((
            paragraph(
                "CPU usage refers to the amount of processing power being used by the computer's processor at any given time. It's a measure of how much work the CPU is doing, which can be influenced by the number of tasks it's handling, the type of tasks, and the efficiency of the system's software and hardware.",
            ),
            paragraph("Would you like me to run the Full Scan?"),
            decision_card(
                palette,
                "Run a Full Scan for more evidence?".to_string(),
                Vec::new(),
                "Reply Yes to run a new Full Scan with your current scan settings and continue this question, or No to dismiss.",
                vec![
                    Button::new()
                        .tone(palette, Tone::Ghost)
                        .min_height(28.0)
                        .content("Not now")
                        .into(),
                    Button::new()
                        .tone(palette, Tone::Primary)
                        .min_height(28.0)
                        .content("Approve Full Scan")
                        .into(),
                ],
            ),
        )),
    )
}

pub(crate) fn ai_conversation_body(palette: Palette, _state: VisualState) -> View {
    ScrollViewer::new()
        .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
        .content(
            Border::new()
                .padding(Thickness::new(4.0, 24.0, 4.0, 16.0))
                .content(
                    reading_column(StackPanel::new().spacing(22.0).children((
                        ai_user_message(
                            palette,
                            "Help me understand and fix “Excessive Temporary Files”.",
                        ),
                        ai_error_message(palette),
                        ai_user_message(palette, "What does CPU usage mean?"),
                        ai_response_message(palette),
                    )))
                    .horizontal_alignment(HorizontalAlignment::Center),
                ),
        )
        .into()
}

pub(crate) fn ai_issue_to_chat_body(palette: Palette) -> View {
    ScrollViewer::new()
        .vertical_scroll_bar_visibility(ScrollBarVisibility::Hidden)
        .content(
            Border::new().padding(Thickness::new(4.0, 24.0, 4.0, 16.0)).content(
                reading_column(StackPanel::new().spacing(22.0).children((
                    ai_user_message(
                        palette,
                        "Help me understand and fix “Excessive Temporary Files”.",
                    ),
                    ai_assistant_message(
                        palette,
                        StackPanel::new()
                            .orientation(Orientation::Horizontal)
                            .spacing(8.0)
                            .children((
                                crate::widgets::feedback::spinner(palette, 14.0),
                                TextBlock::new()
                                    .text("Reasoning…")
                                    .font_size(BODY)
                                    .foreground(palette.muted)
                                    .vertical_alignment(VerticalAlignment::Center),
                            )),
                    ),
                    decision_card(
                        palette,
                        "Continue with ChatGPT via Codex?".to_string(),
                        vec![
                            "The private provider could not finish. Continuing sends this question and its selected diagnostic context to a subscription cloud provider.".to_string(),
                            "This provider cannot fit a reliable evidence packet: evidence budget is too small; at least 561 characters are required, but only 343 are available".to_string(),
                        ],
                        "This choice is remembered and can be changed in Settings.",
                        vec![
                            Button::new()
                                .tone(palette, Tone::Ghost)
                                .min_height(28.0)
                                .content("Keep data local")
                                .into(),
                            Button::new()
                                .tone(palette, Tone::Primary)
                                .min_height(28.0)
                                .content("Allow cloud fallback")
                                .into(),
                        ],
                    ),
                )))
                .horizontal_alignment(HorizontalAlignment::Center),
            ),
        )
        .into()
}

pub(crate) fn bot_avatar(size: f64) -> View {
    Border::new()
        .width(size)
        .height(size)
        .corner_radius(size / 2.0)
        .content(
            Image::new()
                .source_data(EncodedImage::from_static(BOT_AVATAR))
                .width(size)
                .height(size)
                .stretch(Stretch::UniformToFill),
        )
        .into()
}

pub(crate) fn report_provider_attribution(
    fallback_provider: Option<&str>,
    provider_use: Option<&ProviderUse>,
) -> String {
    let Some(provider_use) = provider_use else {
        return fallback_provider.map_or_else(
            || "Generated by the local AI assistant".to_string(),
            |provider| format!("Generated by {}", provider_display_name_from_wire(provider)),
        );
    };

    let provider = if provider_use.provider_id.trim().is_empty() {
        fallback_provider
            .map(provider_display_name_from_wire)
            .unwrap_or_else(|| "the AI assistant".to_string())
    } else {
        provider_display_name_from_wire(&provider_use.provider_id)
    };
    let actual_models = provider_use.actual_models.join(", ");
    let requested_model = provider_use
        .requested_model
        .as_deref()
        .filter(|model| !model.trim().is_empty());

    let mut attribution = format!("Generated by {provider}");
    if !actual_models.is_empty() {
        attribution.push_str(" · ");
        attribution.push_str(&actual_models);
        if requested_model.is_some_and(|requested| {
            !provider_use
                .actual_models
                .iter()
                .any(|actual| actual == requested)
        }) {
            attribution.push_str(" (requested ");
            attribution.push_str(requested_model.unwrap_or_default());
            attribution.push(')');
        }
    } else if let Some(requested) = requested_model {
        attribution.push_str(" · requested ");
        attribution.push_str(requested);
    }
    if let Some(source) = provider_use
        .fallback_from
        .as_deref()
        .filter(|source| !source.trim().is_empty())
    {
        attribution.push_str(" · fallback from ");
        attribution.push_str(&provider_display_name_from_wire(source));
    }
    attribution
}

#[allow(clippy::too_many_arguments)] // mirror ai_page's explicit view-parameter style
pub(crate) fn ai_scan_report_workspace(
    palette: Palette,
    report_text: Option<&str>,
    report_provider: Option<&str>,
    report_provider_use: Option<&ProviderUse>,
    report_generating: bool,
    report_error: Option<&str>,
    deterministic_visual: bool,
    ai_enabled: bool,
    provider_loading: bool,
    provider_ready: bool,
    open_settings: Callback<()>,
    has_scan: bool,
    generate: Callback<()>,
    regenerate: Callback<()>,
    cancel: Callback<()>,
    copy: Callback<()>,
    preparation: AiPreparationUi<'_>,
    cancel_preparation: Callback<()>,
    retry_preparation: Callback<()>,
) -> View {
    // Same state order as the Tauri ScanReportPanel: an existing report is
    // always shown, otherwise the reasons a report cannot start come before
    // the invitation to generate one.
    let has_report = report_text.is_some();
    let can_generate = deterministic_visual || (ai_enabled && provider_ready && !provider_loading);
    let primary = |label: &'static str, name: &'static str, action: Callback<()>| -> Vec<View> {
        vec![
            Button::new()
                .tone(palette, Tone::Primary)
                .on_click(action)
                .automation_name(name)
                .content(label)
                .into(),
        ]
    };
    let body: View = if preparation.is_report() {
        ai_preparation_panel(
            palette,
            "Preparing report evidence",
            "The health report will start automatically after the prerequisite scan completes.",
            preparation,
            cancel_preparation,
            retry_preparation,
        )
    } else if !has_scan && !has_report && !report_generating {
        workspace_empty_state(
            palette,
            FaIcon::FileExport,
            "Run a scan to create a report",
            "A Quick Scan will run first, then the AI report will generate automatically.",
            primary(
                "Run Quick Scan & Generate",
                "Run Quick Scan and generate report",
                generate,
            ),
        )
    } else if !deterministic_visual && !ai_enabled && !has_report {
        workspace_empty_state(
            palette,
            FaIcon::Gear,
            "AI insights are turned off",
            "Enable AI insights in Settings to create a report.",
            primary("Open Settings", "Open Settings", open_settings),
        )
    } else if !deterministic_visual && provider_loading && !provider_ready && !has_report {
        workspace_empty_state(
            palette,
            FaIcon::Refresh,
            "Checking AI provider…",
            "Report actions will be available when the provider check finishes.",
            Vec::new(),
        )
    } else if !deterministic_visual && !provider_ready && !has_report {
        workspace_empty_state(
            palette,
            FaIcon::CircleInfo,
            "Connect an AI provider",
            "Configure a local, subscription, or API provider before generating a report.",
            primary("Configure AI", "Configure AI", open_settings),
        )
    } else if let Some(error) = report_error {
        StackPanel::new()
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .max_width(READING_WIDTH)
            .spacing(12.0)
            .children((
                TextBlock::new()
                    .text("Report could not be generated")
                    .font_size(TITLE)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .horizontal_alignment(HorizontalAlignment::Center),
                failure_notice(
                    palette,
                    error,
                    vec![
                        Button::new()
                            .tone(palette, Tone::Secondary)
                            .min_height(28.0)
                            .is_enabled(can_generate)
                            .on_click(regenerate)
                            .automation_name("Try again")
                            .content("Try again")
                            .into(),
                    ],
                ),
            ))
            .into()
    } else if has_report || report_generating {
        let text = report_text.unwrap_or_default();
        let header_actions: View = if report_generating {
            Button::new()
                .tone(palette, Tone::Secondary)
                .on_click(cancel)
                .automation_name("Stop report generation")
                .content("Stop")
                .into()
        } else {
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(6.0)
                .children((
                    Button::new()
                        .tone(palette, Tone::Ghost)
                        .on_click(copy)
                        .automation_name("Copy report")
                        .content(fa_icon_label(FaIcon::Copy, "Copy")),
                    Button::new()
                        .tone(palette, Tone::Secondary)
                        .is_enabled(can_generate)
                        .on_click(regenerate)
                        .automation_name("Regenerate report")
                        .content(fa_icon_label(FaIcon::Refresh, "Regenerate")),
                ))
                .into()
        };
        let content: View = if text.is_empty() {
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    crate::widgets::feedback::spinner(palette, 14.0),
                    TextBlock::new()
                        .text("Reading the latest scan…")
                        .font_size(BODY)
                        .foreground(palette.muted)
                        .vertical_alignment(VerticalAlignment::Center),
                ))
                .into()
        } else {
            render_markdown_lite(text, prose_style(palette))
        };
        ScrollViewer::new()
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(
                Border::new()
                    .padding(Thickness::new(4.0, 20.0, 4.0, 20.0))
                    .content(reading_column(
                        StackPanel::new().spacing(14.0).children((
                            Grid::new()
                                .columns([GridLength::Star(1.0), GridLength::Auto])
                                .column_spacing(12.0)
                                .children((
                                    StackPanel::new().spacing(2.0).children((
                                        TextBlock::new()
                                            .text("Scan health report")
                                            .font_size(TITLE)
                                            .font_weight(FontWeight::SEMI_BOLD)
                                            .automation_heading_level(
                                                AutomationHeadingLevel::Level2,
                                            ),
                                        TextBlock::new()
                                            .text(report_provider_attribution(
                                                report_provider,
                                                report_provider_use,
                                            ))
                                            .font_size(CAPTION)
                                            .foreground(palette.muted)
                                            .text_wrapping(TextWrapping::Wrap),
                                    )),
                                    Border::new()
                                        .grid_column(1)
                                        .vertical_alignment(VerticalAlignment::Center)
                                        .content(header_actions),
                                )),
                            Border::new().height(1.0).background(palette.border),
                            content,
                        )),
                    )),
            )
            .into()
    } else {
        workspace_empty_state(
            palette,
            FaIcon::FileExport,
            "Ready to create your report",
            "A focused health report will summarize collected diagnostics, errors, risks, and next steps.",
            primary("Generate report", "Generate report", generate),
        )
    };
    Border::new().content(body).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::policy::tests::provider_status;

    #[test]
    fn ai_provider_pill_is_fixture_exact_but_live_state_driven() {
        assert_eq!(
            ai_provider_pill_content("auto", true, true, None, false, None, &[]),
            (
                "Windows AI".to_string(),
                "·  On device".to_string(),
                None,
                true,
                false
            )
        );
        assert_eq!(
            ai_provider_pill_content("auto", false, true, None, true, None, &[]),
            (
                "Checking AI provider".to_string(),
                "·  Please wait".to_string(),
                None,
                false,
                false
            )
        );
        assert_eq!(
            ai_provider_pill_content(
                "auto",
                false,
                false,
                Some(&provider_status(AIProvider::OpenAI)),
                false,
                None,
                &[]
            ),
            (
                "AI disabled".to_string(),
                "·  Settings".to_string(),
                None,
                false,
                false
            )
        );
        assert_eq!(
            ai_provider_pill_content(
                "auto",
                false,
                true,
                Some(&provider_status(AIProvider::OpenAI)),
                false,
                None,
                &[]
            ),
            (
                "OpenAI".to_string(),
                "·  API cloud".to_string(),
                None,
                true,
                true
            )
        );
        assert_eq!(
            ai_provider_pill_content(
                "auto",
                false,
                true,
                Some(&provider_status(AIProvider::OpenAI)),
                false,
                Some("worker stopped"),
                &[]
            ),
            (
                "AI unavailable".to_string(),
                "·  Check Settings".to_string(),
                None,
                false,
                false
            )
        );
    }

    #[test]
    fn a_remote_foundry_server_is_not_shown_as_local() {
        let status = provider_status(AIProvider::FoundryLocal);
        let pill = |remote: &[AIProvider]| {
            let (_, place, _, _, cloud) = ai_provider_pill_content(
                "foundry_local",
                false,
                true,
                Some(&status),
                false,
                None,
                remote,
            );
            (place, cloud)
        };
        assert_eq!(pill(&[]), ("·  Local server".to_string(), false));
        assert_eq!(
            pill(&[AIProvider::FoundryLocal]),
            ("·  Remote server".to_string(), true)
        );
    }

    #[test]
    fn an_explicit_preference_never_falls_back_in_the_pill() {
        // Anthropic is preferred but only OpenAI is available: the pill says
        // so instead of silently advertising OpenAI.
        assert_eq!(
            ai_provider_pill_content(
                "anthropic",
                false,
                true,
                Some(&provider_status(AIProvider::OpenAI)),
                false,
                None,
                &[]
            ),
            (
                "No provider".to_string(),
                "·  Not connected".to_string(),
                None,
                false,
                false
            )
        );
        // The preferred provider is available: it is named even while a
        // background refresh is running.
        assert_eq!(
            ai_provider_pill_content(
                "openai",
                false,
                true,
                Some(&provider_status(AIProvider::OpenAI)),
                true,
                None,
                &[]
            ),
            (
                "OpenAI".to_string(),
                "·  API cloud".to_string(),
                None,
                true,
                true
            )
        );
    }

    #[test]
    fn provider_chip_menu_lists_models_providers_and_settings() {
        let settings = AppSettings {
            preferred_ai_provider: "openai".to_string(),
            open_ai_model: Some("gpt-5.4".to_string()),
            ..AppSettings::default()
        };
        let status = provider_status(AIProvider::OpenAI);
        let mut catalogs = BTreeMap::new();
        catalogs.insert(
            "openai".to_string(),
            CatalogState {
                catalog: Some(wfdiag_native_ai_provider::ModelCatalog {
                    default_model: Some("gpt-5.4-mini".to_string()),
                    models: vec![wfdiag_native_ai_provider::ModelCatalogEntry {
                        id: "gpt-5.4".to_string(),
                        label: Some("GPT-5.4".to_string()),
                        description: None,
                        metadata: None,
                    }],
                }),
                loading: false,
                stale: false,
                error: None,
                blocked: None,
            },
        );
        let items = build_provider_chip_menu_items(
            &settings,
            Some(&status),
            false,
            &[],
            &catalogs,
            &wfdiag_native_chatgpt::AccountSnapshot::default(),
        );
        let submenu = |id: &str| {
            items
                .iter()
                .find_map(|item| match item {
                    MenuItem::Submenu { key, items, .. } if key.as_str() == Some(id) => {
                        Some(items.as_ref())
                    }
                    _ => None,
                })
                .expect("group is present")
        };
        assert!(items.len() <= 7);
        assert!(submenu("submenu:models").iter().any(|item| matches!(
            item,
            MenuItem::Item { key, label, .. }
                if key.as_str() == Some("model:openai:gpt-5.4") && label.starts_with("✓ ")
        )));
        assert!(submenu("submenu:providers").iter().any(|item| matches!(
            item,
            MenuItem::Item { key, label, .. }
                if key.as_str() == Some("provider:openai") && label.starts_with("✓ ")
        )));
        assert!(items.iter().any(|item| matches!(
            item,
            MenuItem::Item { key, .. } if key.as_str() == Some("settings:ai")
        )));
        assert!(matches!(
            provider_chip_menu_message(&Key::from("provider:ollama")),
            Some(Message::Ai(AiMsg::SelectProvider(p))) if p == "ollama"
        ));
        assert!(matches!(
            provider_chip_menu_message(&Key::from("model:openai:gpt-5.4")),
            Some(Message::Ai(AiMsg::SelectModel { provider, model }))
                if provider == "openai" && model.as_deref() == Some("gpt-5.4")
        ));
        assert!(matches!(
            provider_chip_menu_message(&Key::from("model:openai:")),
            Some(Message::Ai(AiMsg::SelectModel { provider, model }))
                if provider == "openai" && model.is_none()
        ));
    }
}
