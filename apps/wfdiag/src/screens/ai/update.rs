//! How the AI screen answers its own messages and the engine's events.

#![deny(unsafe_code)]

use crate::app::policy::SignInBannerAction;
use crate::app::policy::{
    OnboardingAction, ondevice_preference_gate, provider_catalog_draft, provider_display_name,
    provider_display_name_from_wire, provider_from_wire, provider_setup_index_for_provider,
    rejection_text,
};
use crate::app::screen::{Effect, ScreenCx};
use crate::app::state::{AiMode, ChatDisplayMessage, ChatDisplayRole, FullScanConsent, Page};
use crate::screens::ai::state::{AiMsg, AiScreen};
use wfdiag_app::SubscriptionEvent;
use wfdiag_app::{
    AppCommand, AppEvent, ChatEvent, DispatchOutcome, ProviderEvent, ReportEvent,
    SubscriptionOperation,
};
use wfdiag_native_ai_provider::{AIProvider, parse_provider_preference, route_provider};
use wfdiag_native_settings::{ProviderKeyId, SettingsUpdate};

/// How many rendered chat bubbles are kept.
const MAX_CHAT_DISPLAY_MESSAGES: usize = 200;

impl AiScreen {
    pub(crate) fn update(&mut self, message: AiMsg, cx: &mut ScreenCx<'_>) {
        match message {
            AiMsg::ComposerFocus(focused) => self.composer_focused = focused,
            AiMsg::OpenAssistantSetup => {
                if self.review.take().is_some() {
                    let _ = cx.dispatch(AppCommand::ReviewAiRequest { accepted: false });
                    self.mode = AiMode::Assistant;
                    cx.effect(Effect::Transition(Page::Ai));
                    if cx.shell.settings.ai_enabled {
                        cx.effect(Effect::Dispatch(AppCommand::RequestProviderStatus));
                    }
                }
            }
            AiMsg::CaseHelp(beginner) => {
                let outcome = cx.dispatch(AppCommand::PrepareCaseHelp { beginner });
                if outcome.is_accepted() {
                    cx.status("Preparing a summary for the assistant");
                } else {
                    cx.report_rejection(&outcome);
                }
            }
            AiMsg::RememberSharing(ticket, value) => {
                if self.review.as_ref().is_some_and(|r| r.ticket == ticket) {
                    self.remember_sharing = value;
                }
            }
            AiMsg::ReviewRequest(ticket, accepted) => {
                if self.review.as_ref().is_some_and(|r| r.ticket == ticket) {
                    self.review = None;
                    let remember = std::mem::take(&mut self.remember_sharing);
                    let outcome = cx.dispatch(AppCommand::RespondAiReview {
                        ticket,
                        accepted,
                        remember,
                    });
                    if !outcome.is_accepted() {
                        cx.report_rejection(&outcome);
                    } else if !accepted {
                        cx.status("AI request cancelled");
                    }
                }
            }
            AiMsg::PrepareLocal => Self::local_command(cx, AppCommand::PrepareLocalSetup),
            AiMsg::ConfirmLocal => Self::local_command(cx, AppCommand::ConfirmLocalSetup),
            AiMsg::DeclineLocal => {
                if matches!(
                    self.local_setup,
                    wfdiag_app::snapshot_ai::LocalSetup::Review(_)
                ) {
                    Self::local_command(cx, AppCommand::CancelLocalSetup);
                }
            }
            AiMsg::CancelLocal => Self::local_command(cx, AppCommand::CancelLocalSetup),
            AiMsg::UndoLocal => Self::local_command(cx, AppCommand::UndoLocalSetup),
            AiMsg::SetMode(mode) => self.mode = mode,
            AiMsg::ChatInputChanged(value) => {
                if !self.interaction_blocked() {
                    self.chat_input = value;
                }
            }
            AiMsg::UsePrompt(value) => {
                if self.streaming || self.interaction_blocked() {
                    cx.status("Finish or cancel the current AI request before starting another");
                } else {
                    self.begin_chat_send(value, cx);
                }
            }
            AiMsg::ScanReplyChanged(request, value) => {
                if self.full_scan_consent.as_ref() == Some(&request) {
                    self.scan_reply = value;
                }
            }
            AiMsg::Plan => {
                if !self.streaming && !self.summary_only && !self.interaction_blocked() {
                    self.send_prompt(self.chat_input.clone(), true, cx);
                }
            }
            AiMsg::Workflow(ticket, decision) => {
                let outcome = cx.dispatch(AppCommand::Workflow { ticket, decision });
                if outcome.is_accepted() {
                    if decision == wfdiag_app::domain::workflow::Decision::Close {
                        self.keep_plan_results();
                        self.focus_revision = self.focus_revision.wrapping_add(1);
                    }
                } else {
                    cx.report_rejection(&outcome);
                }
            }
            AiMsg::ViewPlanReadings(ticket) => {
                if self.workflow.as_ref().is_some_and(|p| p.ticket == ticket) {
                    cx.effect(Effect::OpenWorkflowControl(
                        wfdiag_app::domain::tools::Target::Results,
                    ));
                }
            }
            AiMsg::ReturnToPlan => {
                if self.workflow.is_some() {
                    self.plan_tucked = false;
                    self.mode = AiMode::Assistant;
                    cx.effect(Effect::Transition(Page::Ai));
                }
            }
            AiMsg::SendChat if self.full_scan_consent.is_some() => {
                if let Some(request) = self.full_scan_consent.clone() {
                    if let Some(approve) =
                        wfdiag_app::domain::ai_intent::full_scan_answer(&self.scan_reply)
                    {
                        self.answer_full_scan(request, approve, cx);
                    } else {
                        cx.status("Please reply Yes or No, or choose a button above.");
                    }
                }
            }
            AiMsg::SendChat => {
                // Enter stays live while a reply streams; without this guard
                // the rejected draft would overwrite the prompt Retry resends.
                if self.streaming || self.interaction_blocked() {
                    cx.status("Finish or cancel the current AI request before starting another");
                } else {
                    self.begin_chat_send(self.chat_input.clone(), cx);
                }
            }
            AiMsg::CancelChat => self.cancel_chat(cx),
            AiMsg::NewConversation => self.begin_new_conversation(cx),
            AiMsg::StreamTick => self.drain_stream_step(),
            AiMsg::TranscriptScrolled(metrics) => self.set_pinned(transcript_pinned(&metrics)),
            AiMsg::JumpToLatest => {
                self.set_pinned(true);
                self.request_scroll_to_bottom(true);
            }
            AiMsg::CopyMessage(turn) => {
                let text = self
                    .messages
                    .iter()
                    .rev()
                    .find(|message| {
                        message.turn == turn && message.role == ChatDisplayRole::Assistant
                    })
                    .map(|message| message.text.clone())
                    .filter(|text| !text.trim().is_empty());
                if let Some(text) = text {
                    cx.effect(Effect::CopyText {
                        text,
                        label: "AI response",
                    });
                } else {
                    cx.status("There is no assistant response to copy");
                }
            }
            AiMsg::RetryLastPrompt => {
                if self.streaming || self.interaction_blocked() {
                    cx.status("Finish or cancel the current AI request before retrying");
                } else if let Some(prompt) = self.last_prompt.clone() {
                    self.send_prompt(prompt, self.retry_as_plan, cx);
                }
            }
            AiMsg::AllowCloudFallback => self.answer_cloud_fallback(true, cx),
            AiMsg::NeverCloudFallback => self.answer_cloud_fallback(false, cx),
            AiMsg::AnswerFullScan(request, approve) => self.answer_full_scan(request, approve, cx),
            AiMsg::GenerateReport => self.begin_report_generation(false, cx),
            AiMsg::RegenerateReport => self.begin_report_generation(true, cx),
            AiMsg::CancelReport => self.cancel_report(cx),
            AiMsg::CopyReport => {
                let Some(report) = self.report_text.clone() else {
                    cx.status("There is no completed AI report to copy");
                    return;
                };
                cx.effect(Effect::CopyText {
                    text: report,
                    label: "AI report",
                });
            }
            AiMsg::CancelPendingIntent => self.cancel_pending_intent(cx),
            AiMsg::RetryPendingIntent => self.retry_pending_intent(cx),
            AiMsg::ExplainLatestScan => {
                cx.effect(Effect::Transition(Page::Ai));
                self.mode = AiMode::ScanReport;
                self.begin_report_generation(false, cx);
            }
            AiMsg::OnboardingAction(action) => self.onboarding_action(action, cx),
            AiMsg::SignInBannerAction(action) => self.sign_in_banner_action(action, cx),
            AiMsg::DismissSignInBanner => {
                self.sign_in_banner_dismissed = self.sign_in_required;
                cx.status("You can sign in anytime from Settings");
            }
            AiMsg::DismissOnboarding => {
                match cx.dispatch(AppCommand::UpdateSetting(SettingsUpdate::AiOnboardingSeen(
                    true,
                ))) {
                    DispatchOutcome::Rejected(reason) => cx.status(rejection_text(&reason)),
                    _ => cx.status("You can connect a provider anytime in Settings"),
                }
            }
            AiMsg::SelectProvider(preference) => self.select_provider(preference, cx),
            AiMsg::SelectModel { provider, model } => self.select_model(provider, model, cx),
            AiMsg::RefreshActiveModels => self.refresh_active_models(cx),
        }
    }

    fn select_provider(&mut self, preference: String, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual {
            return;
        }
        let gate = ondevice_preference_gate(
            &preference,
            self.provider_status.as_ref(),
            self.status_loading,
        );
        if let Err(reason) = gate.validate() {
            cx.status(reason);
            return;
        }
        match cx.dispatch(AppCommand::SetProviderPreference {
            preference: preference.clone(),
        }) {
            DispatchOutcome::Accepted { .. } => {
                let label = if preference == "auto" {
                    "Auto".to_string()
                } else {
                    provider_display_name_from_wire(&preference)
                };
                cx.status(format!("Switching AI provider to {label}…"));
            }
            outcome => cx.report_rejection(&outcome),
        }
    }

    fn select_model(&mut self, provider: String, model: Option<String>, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual {
            return;
        }
        if provider == "chatgpt" {
            let Some(slug) = model else {
                return;
            };
            match cx.dispatch(AppCommand::ChatGptAccount(
                wfdiag_native_chatgpt::AccountCommand::SelectModel(slug.clone()),
            )) {
                DispatchOutcome::Accepted { .. } => {
                    cx.status(format!("Switched ChatGPT model to {slug}"));
                }
                outcome => cx.report_rejection(&outcome),
            }
            return;
        }
        let display_model = model
            .as_deref()
            .map_or("provider default".to_string(), ToString::to_string);
        match cx.dispatch(AppCommand::UpdateSetting(SettingsUpdate::ProviderModel {
            provider: provider.clone(),
            model,
        })) {
            DispatchOutcome::Accepted { .. } => {
                cx.status(format!(
                    "{} model set to {display_model}",
                    provider_display_name_from_wire(&provider)
                ));
            }
            outcome => cx.report_rejection(&outcome),
        }
    }

    fn refresh_active_models(&mut self, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual {
            return;
        }
        let Some(status) = self.provider_status.as_ref() else {
            return;
        };
        let preferred = parse_provider_preference(&cx.shell.settings.preferred_ai_provider);
        let active = route_provider(preferred, status.availability());
        if active == AIProvider::ChatGPT {
            let _ = cx.dispatch(AppCommand::ChatGptAccount(
                wfdiag_native_chatgpt::AccountCommand::Refresh,
            ));
            cx.status("Refreshing ChatGPT models…");
            return;
        }
        if matches!(
            active,
            AIProvider::None | AIProvider::PhiSilica | AIProvider::AionInstruct
        ) {
            return;
        }
        let Some(setup_index) = provider_setup_index_for_provider(active) else {
            return;
        };
        let empty_keys: [String; ProviderKeyId::ALL.len()] = Default::default();
        match provider_catalog_draft(setup_index, &cx.shell.settings, &empty_keys) {
            Ok(Some(draft)) => {
                let outcome = cx.dispatch(AppCommand::RefreshModelCatalog {
                    provider: active.to_string(),
                    draft_api_key: draft.api_key,
                    draft_endpoint: draft.endpoint,
                    draft_cli_path: draft.cli_path,
                    forced: true,
                });
                if outcome.is_accepted() {
                    cx.status(format!(
                        "Refreshing {} models…",
                        provider_display_name(active)
                    ));
                } else {
                    cx.report_rejection(&outcome);
                }
            }
            Ok(None) => {}
            Err(blocked) => cx.status(blocked),
        }
    }

    /// #32: one proposal of the one-time connect offer. Signing in routes
    /// through the vendor CLI's own browser flow; preferring on-device AI just sets
    /// the preference. Both mark the offer seen so it never nags again.
    fn onboarding_action(&mut self, action: OnboardingAction, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual {
            return;
        }
        let outcome = match action {
            // `OpenSettings` never reaches the update path: the view routes
            // that proposal straight to the existing open-settings callback.
            OnboardingAction::OpenSettings => return,
            OnboardingAction::SignIn(wire) => cx.dispatch(AppCommand::SubscriptionAuth {
                provider: wire.to_string(),
                operation: SubscriptionOperation::SignIn,
            }),
            OnboardingAction::PreferOnDevice(wire) => {
                cx.dispatch(AppCommand::SetProviderPreference {
                    preference: wire.to_string(),
                })
            }
        };
        match outcome {
            DispatchOutcome::Accepted { .. } => match action {
                OnboardingAction::SignIn(_) => {
                    cx.status("Complete the sign-in in the browser window the vendor CLI opened");
                }
                OnboardingAction::PreferOnDevice(_) => cx.status("AI will use the on-device model"),
                OnboardingAction::OpenSettings => {}
            },
            DispatchOutcome::Rejected(reason) => cx.status(rejection_text(&reason)),
            DispatchOutcome::Ignored { .. } => {}
        }
        let _ = cx.dispatch(AppCommand::UpdateSetting(SettingsUpdate::AiOnboardingSeen(
            true,
        )));
    }

    /// The sign-in banner's one action. Signing in opens the vendor CLI's
    /// own console window; the native install raises the usual confirmation.
    fn sign_in_banner_action(&mut self, action: SignInBannerAction, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual {
            return;
        }
        let outcome = match action {
            SignInBannerAction::SignIn(wire) => cx.dispatch(AppCommand::SubscriptionAuth {
                provider: wire.to_string(),
                operation: SubscriptionOperation::SignIn,
            }),
            SignInBannerAction::InstallNative(wire) => {
                cx.dispatch(AppCommand::InstallSubscriptionCli {
                    provider: wire.to_string(),
                })
            }
        };
        match outcome {
            DispatchOutcome::Accepted { .. } => match action {
                SignInBannerAction::SignIn(_) => cx.status(
                    "A sign-in window opened · finish there and this page updates when it closes",
                ),
                SignInBannerAction::InstallNative(_) => {
                    cx.status("Confirm the installer to replace the npm shim");
                }
            },
            DispatchOutcome::Rejected(reason) => cx.status(rejection_text(&reason)),
            DispatchOutcome::Ignored { .. } => {}
        }
    }

    pub(crate) fn begin_chat_send(&mut self, prompt: String, cx: &mut ScreenCx<'_>) {
        self.send_prompt(prompt, false, cx);
    }

    fn send_prompt(&mut self, prompt: String, plan: bool, cx: &mut ScreenCx<'_>) {
        let prompt = prompt.trim().to_string();
        if prompt.is_empty() {
            return;
        }
        if self.interaction_blocked() {
            cx.status(
                "Finish or cancel the pending AI request before sending another message"
                    .to_string(),
            );
            return;
        }
        if cx.shell.deterministic_visual {
            self.answer = Some(format!(
                "I checked the fixture scan for “{prompt}”. The urgent finding is low space on C:. Free at least 30 GB, then review the four recent Kernel-Power events."
            ));
            self.last_prompt = Some(prompt);
            self.chat_input.clear();
            cx.status("AI response complete · OpenAI cloud".to_string());
            return;
        }
        let command = if plan {
            AppCommand::PrepareWorkflow {
                prompt: prompt.clone(),
            }
        } else {
            AppCommand::ChatSend {
                prompt: prompt.clone(),
            }
        };
        match cx.dispatch(command) {
            DispatchOutcome::Accepted { .. } => {
                self.last_prompt = Some(prompt.clone());
                self.retry_as_plan = plan;
                self.answer = None;
                self.clear_sent_draft(&prompt);
                self.preparing_label = None;
                self.pending_stream_chars.clear();
                self.set_pinned(true);
                if !self.turn_open {
                    self.turn_open = true;
                    self.push_turn(prompt);
                }
                self.request_scroll_to_bottom(false);
                self.focus_revision = self.focus_revision.wrapping_add(1);
            }
            DispatchOutcome::Ignored { .. } => {}
            outcome => {
                self.answer = None;
                cx.report_rejection(&outcome);
            }
        }
    }

    /// Empty the composer once its own text is sent. A suggestion, a retry or
    /// a question from another page leaves an unsent draft alone.
    fn clear_sent_draft(&mut self, sent: &str) {
        if self.chat_input.trim() == sent.trim() {
            self.chat_input.clear();
        }
    }

    pub(crate) fn cancel_chat(&mut self, cx: &mut ScreenCx<'_>) {
        if !self.streaming && self.pending_intent.is_none() {
            return;
        }
        match cx.dispatch(AppCommand::ChatCancel) {
            DispatchOutcome::Accepted { .. } => {
                cx.status("Cancelling the AI response…".to_string());
            }
            outcome => cx.report_rejection(&outcome),
        }
    }

    pub(crate) fn begin_new_conversation(&mut self, cx: &mut ScreenCx<'_>) {
        if self.streaming || self.interaction_blocked() {
            cx.status(
                "Finish or cancel the current AI request before starting a new conversation"
                    .to_string(),
            );
            return;
        }
        self.chat_input.clear();
        self.focus_revision = self.focus_revision.wrapping_add(1);
        self.last_prompt = None;
        self.full_scan_consent = None;
        if cx.shell.deterministic_visual {
            self.messages.clear();
            self.answer = None;
            cx.status("New AI conversation started".to_string());
            return;
        }
        let outcome = cx.dispatch(AppCommand::ChatReset);
        if outcome.rejection().is_some() {
            cx.status("The native AI conversation could not be reset".to_string());
        }
    }

    pub(crate) fn answer_cloud_fallback(&mut self, allow: bool, cx: &mut ScreenCx<'_>) {
        match cx.dispatch(AppCommand::CloudFallbackDecision { allow }) {
            DispatchOutcome::Accepted { .. } => {
                cx.status("Saving the cloud fallback preference…".to_string());
            }
            outcome => cx.report_rejection(&outcome),
        }
    }

    fn answer_full_scan(&mut self, request: FullScanConsent, approve: bool, cx: &mut ScreenCx<'_>) {
        if approve
            && (cx.scan.busy || cx.scan.session_id.as_deref() != Some(&request.source_scan_id))
        {
            cx.status("The scan has changed. Please review the current results.");
            return;
        }
        let result = cx.dispatch(AppCommand::AnswerFullScan { request, approve });
        if result.is_accepted() {
            self.scan_reply.clear();
            self.full_scan_consent = None;
            self.preparing_label = None;
            if approve {
                self.answer = None;
                self.turn_open = true;
                // The engine resubmits the original question. Keep the
                // approval visible here without presenting it as a new prompt.
                self.push_turn("Run the Full Scan and continue my question.".into());
                self.set_pinned(true);
                self.request_scroll_to_bottom(false);
                cx.status("Full Scan started. Your question will continue with the new results.");
            } else {
                cx.status("Full Scan dismissed. No scan was started.");
                self.focus_revision = self.focus_revision.wrapping_add(1);
            }
        } else if let Some(reason) = result.rejection() {
            cx.status(rejection_text(reason));
        } else {
            cx.status("This Full Scan offer is no longer current.");
        }
    }

    // ---- AI report and one-shot analysis -----------------------------------------

    pub(crate) fn begin_report_generation(&mut self, force_refresh: bool, cx: &mut ScreenCx<'_>) {
        if cx.shell.deterministic_visual {
            cx.status("Visual fixture mode · report generation is disabled".to_string());
            return;
        }
        match cx.dispatch(AppCommand::GenerateReport { force_refresh }) {
            DispatchOutcome::Accepted { .. } => {}
            DispatchOutcome::Ignored { .. } => {}
            outcome => {
                if let Some(reason) = outcome.rejection() {
                    let message = rejection_text(reason);
                    self.report_error = Some(message.clone());
                    cx.status(message);
                }
            }
        }
    }

    pub(crate) fn cancel_report(&mut self, cx: &mut ScreenCx<'_>) {
        // #199: cancellation reaches the generation runtime's own token
        // instead of only clearing the shell's local pending slot.
        match cx.dispatch(AppCommand::CancelReport) {
            DispatchOutcome::Accepted { .. } => {
                cx.status("Cancelling the AI report…".to_string());
            }
            outcome => cx.report_rejection(&outcome),
        }
    }

    pub(crate) fn cancel_pending_intent(&mut self, cx: &mut ScreenCx<'_>) {
        let Some(intent) = self.pending_intent.as_ref() else {
            return;
        };
        let busy = cx.scan.busy;
        let outcome = cx.dispatch(intent.cancel_command());
        if !outcome.is_accepted() {
            cx.report_rejection(&outcome);
            return;
        }
        cx.status(if busy {
            "AI request cancelled · the active diagnostic scan will continue".to_string()
        } else {
            "AI request cancelled".to_string()
        });
    }

    pub(crate) fn retry_pending_intent(&mut self, cx: &mut ScreenCx<'_>) {
        let Some(intent) = self.pending_intent.clone() else {
            return;
        };
        match intent {
            wfdiag_app::domain::ai_intent::PendingAiIntent::Chat { prompt } => {
                let _ = cx.dispatch(AppCommand::ChatSend { prompt });
            }
            wfdiag_app::domain::ai_intent::PendingAiIntent::AfterFullScan { .. } => {
                cx.status("Waiting for the approved Full Scan to finish.");
                return;
            }
            wfdiag_app::domain::ai_intent::PendingAiIntent::Report { force_refresh } => {
                let _ = cx.dispatch(AppCommand::GenerateReport { force_refresh });
            }
        }
        if !cx.scan.has_results && !cx.scan.busy {
            cx.status("Retrying the prerequisite Quick Scan…".to_string());
        } else if cx.scan.busy {
            cx.status("Waiting for the active scan before continuing AI…".to_string());
        }
    }

    fn on_chat_event(&mut self, event: ChatEvent, cx: &mut ScreenCx<'_>) {
        match event {
            ChatEvent::OpenWorkflowControl {target} => {
                if self.workflow.as_ref().is_some_and(|plan| plan.phase == wfdiag_app::domain::workflow::Phase::AtControl
                    && matches!(plan.next().map(|s| &s.operation), Some(wfdiag_app::domain::workflow::Operation::Open(current)) if *current == target))
                {
                    self.plan_tucked = matches!(target, wfdiag_app::domain::tools::Target::Page(Page::Ai));
                    cx.effect(Effect::OpenWorkflowControl(target));
                }
            }
            ChatEvent::LocalPlan { summary } => {
                self.preparing_label = None;
                self.turn_open = false;
                if let Some(message)=self.assistant_message_mut(self.turn) {
                    message.text.clone_from(&summary);
                    message.cached_text=Some(std::sync::Arc::from(summary.as_str()));
                    message.finish_reason=Some("stop".into());
                }
                self.answer=Some(summary);
                cx.status("Review this request before starting");
            }
            ChatEvent::SummaryConversation { question } => {
                self.retry_as_plan = false;
                self.clear_sent_draft(&question);
                self.last_prompt = Some(question);
                self.mode = AiMode::Assistant;
                cx.effect(Effect::Transition(Page::Ai));
            }
            ChatEvent::Started { provider } => {
                if !self.turn_open {
                    self.turn_open = true;
                    let prompt = self.last_prompt.clone().unwrap_or_default();
                    self.push_turn(prompt);
                    if self.pinned_to_bottom {
                        self.request_scroll_to_bottom(false);
                    }
                }
                let source = self.source;
                if let Some(assistant) = self.assistant_message_mut(self.turn) {
                    assistant.source = source;
                }
                cx.status(format!(
                    "Asking the AI assistant · {}…",
                    provider_display_name(provider_from_wire(&provider))
                ));
            }
            ChatEvent::Deferred { reason } => {
                self.preparing_label = Some(reason.clone());
                cx.status(reason);
            }
            ChatEvent::Delta { text } => {
                self.preparing_label = None;
                self.answer.get_or_insert_with(String::new).push_str(&text);
                self.pending_stream_chars.push_str(&text);
                // Reveal the first slice immediately so the very first token
                // has zero 16 ms timer lag; remaining backlog paces smoothly.
                self.drain_stream_step();
            }
            ChatEvent::ToolActivity { activity, history } => {
                let summary = activity.compatibility_summary();
                let turn = self.turn;
                if let Some(message) = self.assistant_message_mut(turn) {
                    message.tools = *history;
                }
                if self.pinned_to_bottom {
                    self.request_scroll_to_bottom(false);
                }
                cx.status(summary);
            }
            ChatEvent::ProposalStaged {
                remediation_id,
                issue_id,
            } => {
                let turn = self.turn;
                let label = format!(
                    "{remediation_id}{}",
                    issue_id
                        .as_deref()
                        .map_or_else(String::new, |issue| format!(" for {issue}"))
                );
                if let Some(message) = self.assistant_message_mut(turn) {
                    message.proposals.push(label);
                }
                // The engine staged nothing: it reported that the model asked.
                // The normal prepare/approve flow still runs from here.
                cx.effect(Effect::StageRemediation {
                    remediation_id,
                    issue_id,
                });
            }
            ChatEvent::FullScanRequested { .. } => {
                // Snapshot synchronization owns the live decision. An older
                // event in this same batch cannot recreate a stale offer.
                cx.status("A Full Scan is available. Reply Yes or No.");
            }
            ChatEvent::CloudFallbackRequired { .. } => {
                cx.status("Local AI was unavailable · cloud permission required");
            }
            ChatEvent::Done {
                provider,
                provider_use,
                finish_reason,
                tool_history,
            } => {
                self.preparing_label = None;
                self.flush_pending_stream();
                let notice = crate::app::policy::chat_completion_notice(&finish_reason);
                let turn = self.turn;
                if let Some(message) = self.assistant_message_mut(turn) {
                    message.cached_text = Some(std::sync::Arc::from(message.text.as_str()));
                    message.provider_use = Some(*provider_use);
                    message.finish_reason = Some(finish_reason);
                    message.terminal_message = notice.map(str::to_string);
                    message.tools = *tool_history;
                }
                self.turn_open = false;
                if self.pinned_to_bottom {
                    self.request_scroll_to_bottom(false);
                }
                let provider_name = provider_display_name_from_wire(&provider);
                cx.status(notice.map_or_else(
                    || format!("AI response complete · {provider_name}"),
                    |notice| format!("AI response complete · {provider_name} · {notice}"),
                ));
            }
            ChatEvent::Failed { message, refused } => {
                self.preparing_label = None;
                if refused {
                    self.answer = None;
                    self.pending_stream_chars.clear();
                } else {
                    self.flush_pending_stream();
                }
                if std::mem::take(&mut self.turn_open) {
                    let turn = self.turn;
                    if let Some(display) = self.assistant_message_mut(turn) {
                        if refused {
                            display.text.clear();
                        }
                        display.cached_text = Some(std::sync::Arc::from(display.text.as_str()));
                        display.finish_reason =
                            Some(if refused { "refusal" } else { "error" }.into());
                        display.terminal_message = Some(message.clone());
                    }
                }
                if self.pinned_to_bottom {
                    self.request_scroll_to_bottom(false);
                }
                cx.status(message);
            }
            ChatEvent::Cancelled => {
                self.preparing_label = None;
                self.flush_pending_stream();
                if std::mem::take(&mut self.turn_open) {
                    let turn = self.turn;
                    if let Some(display) = self.assistant_message_mut(turn) {
                        display.cached_text = Some(std::sync::Arc::from(display.text.as_str()));
                        display.finish_reason = Some("cancelled".to_string());
                        display.terminal_message = Some("Response cancelled".to_string());
                    }
                }
                if self.pinned_to_bottom {
                    self.request_scroll_to_bottom(false);
                }
                cx.status("AI response cancelled".to_string());
            }
            ChatEvent::SessionReset => {
                self.turn_open = false;
                self.preparing_label = None;
                self.pending_stream_chars.clear();
                self.set_pinned(true);
                self.messages.clear();
                self.answer = None;
                cx.status("New AI conversation started".to_string());
            }
            _ => {}
        }
        if !self.turn_open {
            self.trim_display_history();
        }
    }

    fn request_scroll_to_bottom(&mut self, animate: bool) {
        self.scroll_animate = animate;
        self.scroll_revision = self.scroll_revision.wrapping_add(1);
        if self.scroll_revision == 0 {
            self.scroll_revision = 1;
        }
    }

    /// Reveal the next smooth typewriter slice from `pending_stream_chars`.
    /// Adapts step size to the backlog so short tokens type smoothly while
    /// large buffered chunks catch up cleanly without lagging behind.
    pub(crate) fn drain_stream_step(&mut self) {
        if self.pending_stream_chars.is_empty() {
            return;
        }
        let backlog_chars = self.pending_stream_chars.chars().count();
        let step_chars = (backlog_chars / 12).clamp(2, 48);
        let split_byte = self
            .pending_stream_chars
            .char_indices()
            .nth(step_chars)
            .map_or(self.pending_stream_chars.len(), |(index, _)| index);
        let chunk: String = self.pending_stream_chars.drain(..split_byte).collect();
        let turn = self.turn;
        if let Some(message) = self.assistant_message_mut(turn) {
            message.text.push_str(&chunk);
        }
        if self.pinned_to_bottom {
            self.request_scroll_to_bottom(false);
        }
    }

    /// Whether auto-scroll follows the answer. The scroll observer sees the
    /// same value, so it passes on only the scrolls that change it.
    pub(crate) fn set_pinned(&mut self, pinned: bool) {
        self.pinned_to_bottom = pinned;
        self.pinned_seen.set(pinned);
    }

    /// Flush all buffered typewriter text immediately into the active bubble.
    pub(crate) fn flush_pending_stream(&mut self) {
        if self.pending_stream_chars.is_empty() {
            return;
        }
        let rest = std::mem::take(&mut self.pending_stream_chars);
        let turn = self.turn;
        if let Some(message) = self.assistant_message_mut(turn) {
            message.text.push_str(&rest);
        }
    }

    /// Append the user and assistant bubbles for one submitted turn.
    pub(crate) fn push_turn(&mut self, prompt: String) {
        self.turn = self.turn.wrapping_add(1);
        let turn = self.turn;
        self.messages.push(ChatDisplayMessage {
            source: None,
            turn,
            role: ChatDisplayRole::User,
            text: prompt,
            cached_text: None,
            provider_use: None,
            finish_reason: Some("submitted".to_string()),
            terminal_message: None,
            tools: wfdiag_native_ai_chat::ChatToolHistory::default(),
            proposals: Vec::new(),
        });
        self.messages.push(ChatDisplayMessage {
            source: None,
            turn,
            role: ChatDisplayRole::Assistant,
            text: String::new(),
            cached_text: None,
            provider_use: None,
            finish_reason: None,
            terminal_message: None,
            tools: wfdiag_native_ai_chat::ChatToolHistory::default(),
            proposals: Vec::new(),
        });
        self.trim_display_history();
    }

    fn trim_display_history(&mut self) {
        let records = self
            .messages
            .iter()
            .map(|message| {
                let tool_chars = message
                    .tools
                    .activities()
                    .iter()
                    .map(|tool| {
                        tool.call_id.chars().count()
                            + tool.tool.chars().count()
                            + tool.args_summary.chars().count()
                            + tool
                                .result_preview
                                .as_deref()
                                .unwrap_or_default()
                                .chars()
                                .count()
                            + tool
                                .model_output
                                .as_deref()
                                .unwrap_or_default()
                                .chars()
                                .count()
                            + tool
                                .model_error
                                .as_deref()
                                .unwrap_or_default()
                                .chars()
                                .count()
                    })
                    .sum::<usize>();
                (
                    message.role == ChatDisplayRole::User,
                    message.text.chars().count()
                        + message
                            .terminal_message
                            .as_deref()
                            .unwrap_or_default()
                            .chars()
                            .count()
                        + message
                            .proposals
                            .iter()
                            .map(|value| value.chars().count())
                            .sum::<usize>()
                        + tool_chars,
                )
            })
            .collect::<Vec<_>>();
        let cut = wfdiag_native_ai_chat::completed_history_cut(&records, MAX_CHAT_DISPLAY_MESSAGES);
        self.messages.drain(..cut);
    }

    fn keep_plan_results(&mut self) {
        let Some(turn) = self.plan_turn.take() else {
            return;
        };
        let Some(plan) = self.workflow.as_ref().filter(|plan| plan.phase.finished()) else {
            return;
        };
        let result = plan.report();
        if let Some(message) = self.assistant_message_mut(turn) {
            message.text.clone_from(&result);
            message.cached_text = Some(std::sync::Arc::from(result.as_str()));
        }
        if turn == self.turn {
            self.answer = Some(result);
        }
        self.request_scroll_to_bottom(false);
    }

    fn assistant_message_mut(&mut self, turn: u64) -> Option<&mut ChatDisplayMessage> {
        self.messages
            .iter_mut()
            .rev()
            .find(|message| message.turn == turn && message.role == ChatDisplayRole::Assistant)
    }

    fn on_report_event(&mut self, event: &ReportEvent, cx: &mut ScreenCx<'_>) {
        match event {
            ReportEvent::Started { provider } => {
                // The body belongs to the snapshot, which was synced before
                // this handler ran and already holds any text that arrived
                // in the same batch. Clearing it here would hide a report
                // that streamed in one batch until something else changed.
                self.report_generating = true;
                self.report_error = None;
                cx.status(format!(
                    "Generating AI report · {}…",
                    provider_display_name(provider_from_wire(provider))
                ));
            }
            ReportEvent::Delta { .. } => {
                self.report_generating = true;
                // The chunk body is owned by the snapshot: the facade
                // appends every delta to `snapshot.ai.report.text` before
                // queuing the event, and `sync_from_snapshot` runs before
                // this handler in the same batch. Appending here as well
                // doubled every chunk after the first (2026-09-03 audit);
                // only the flags are event-driven now.
            }
            ReportEvent::Deferred { reason } => cx.status(reason.clone()),
            ReportEvent::Cached {
                provider, report, ..
            } => {
                self.report_text = Some(report.clone());
                self.report_generating = false;
                self.report_error = None;
                let provider_name = provider_display_name_from_wire(provider);
                cx.status(format!("AI report ready · {provider_name} · cached"));
            }
            ReportEvent::Done { provider, .. } => {
                self.report_generating = false;
                self.report_error = None;
                let provider_name = provider_display_name_from_wire(provider);
                cx.status(format!("AI report ready · {provider_name}"));
            }
            ReportEvent::Failed { message } => {
                self.report_generating = false;
                self.report_error = Some(message.clone());
                cx.status(message.clone());
            }
            ReportEvent::Cancelled => {
                self.report_generating = false;
                cx.status("AI report cancelled");
            }
            _ => {}
        }
    }

    fn on_provider_event(&mut self, event: &ProviderEvent, cx: &mut ScreenCx<'_>) {
        match event {
            ProviderEvent::Status(status) | ProviderEvent::PreferenceApplied { status, .. } => {
                self.status_error = None;
                if cx.shell.assistant_open {
                    cx.status(if status.active_provider == AIProvider::None {
                        "AI provider check complete · no provider is ready".to_string()
                    } else {
                        format!(
                            "AI provider ready · {}",
                            provider_display_name(status.active_provider)
                        )
                    });
                }
            }
            ProviderEvent::Failed { source, error } => {
                // Only the status check is a status failure; a model-list or
                // subscription-probe problem must not clear the status bar's
                // good state (2026-09-03 audit).
                if source != &wfdiag_app::ProviderFailureSource::Status {
                    return;
                }
                self.status_error = Some(error.clone());
                if cx.shell.assistant_open {
                    cx.status(format!("AI provider check failed · {error}"));
                }
            }
            ProviderEvent::Subscription(event) => {
                if let SubscriptionEvent::SignInRequired { provider, .. } = event.as_ref() {
                    // A raised requirement is news: a dismissal no longer applies.
                    self.sign_in_banner_dismissed = None;
                    if cx.shell.assistant_open {
                        cx.status(format!("Sign in to use {provider} · see the banner above"));
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn on_app_event(&mut self, event: &AppEvent, cx: &mut ScreenCx<'_>) {
        match event {
            AppEvent::Chat(event) => self.on_chat_event(event.clone(), cx),
            AppEvent::Report(event) => self.on_report_event(event, cx),
            AppEvent::Provider(event) => self.on_provider_event(event, cx),
            _ => {}
        }
    }
}

/// Auto-scroll stays pinned while the user is within 48 px of the bottom
/// extent and pauses as soon as they scroll up to read.
pub(crate) fn transcript_pinned(metrics: &windows_reactor::ScrollViewMetrics) -> bool {
    metrics.vertical_offset + metrics.viewport_height >= metrics.extent_height - 48.0
}
