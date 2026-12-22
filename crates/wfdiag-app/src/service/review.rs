//! Interactive AI disclosure. Admission is checked at the last point before
//! worker enqueue, including requests parked for a provider or a Quick Scan.
//! The UI can only answer a pending review, never provide its own evidence.

use super::{AppService, DispatchOutcome, Generation, RejectReason};
use crate::{AppEvent, ChatEvent, SnapshotChanges, snapshot_ai::AiReview};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use wfdiag_native_ai_provider::{
    AIProvider, ProviderTrustZone, next_fallback_candidate, parse_provider_preference,
    provider_trust_zone,
};
use wfdiag_native_settings::{AiSharing, AppSettings, SettingsUpdate};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Subject {
    Case(bool),
    Application(Box<crate::domain::applications::Focus>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Work {
    Chat(String),
    Workflow(String),
    Case { question: String, subject: Subject },
    Report(bool),
    Task(String, bool),
    Prioritize(bool),
    Plan,
}

struct Pending {
    work: Work,
    provider: AIProvider,
    generation: Generation,
    settings: AppSettings,
    model: Option<String>,
    destination: AiSharing,
    remote: bool,
    summary_only: bool,
}

#[derive(Default)]
pub(super) struct ReviewState {
    waiting_case: Option<(Generation, Subject)>,
    pending: Option<Pending>,
    admitted: Option<(Work, AIProvider)>,
}

fn stale() -> DispatchOutcome {
    DispatchOutcome::Rejected(RejectReason::NotReady {
        detail: "The selected provider, settings or scan changed. Review the request again.".into(),
    })
}

impl AppService {
    fn provider_row(
        &self,
        provider: AIProvider,
    ) -> Option<&wfdiag_native_ai_provider::ProviderInfo> {
        self.snapshot
            .provider_status
            .as_ref()?
            .providers
            .iter()
            .find(|row| row.id == provider)
    }

    fn reviewed_model(&self, provider: AIProvider) -> Option<String> {
        self.provider_row(provider)?.model.clone()
    }

    pub(super) fn prepare_case_help(&mut self, beginner: bool) -> DispatchOutcome {
        if let Err(reason) = self.require_current_findings() {
            return DispatchOutcome::Rejected(reason);
        }
        self.prepare_summary(Subject::Case(beginner))
    }

    pub(super) fn prepare_application_help(&mut self) -> DispatchOutcome {
        let Some(focus) = self.snapshot.guidance.application.clone() else {
            return stale();
        };
        self.prepare_summary(Subject::Application(Box::new(focus)))
    }

    fn question(&self, subject: &Subject) -> Option<String> {
        let view = &self.snapshot.guidance;
        match subject {
            Subject::Case(beginner) if self.findings_current() => Some(
                view.current
                    .as_ref()?
                    .reviewed_question(*beginner, self.snapshot.scan_overview.as_deref()),
            ),
            Subject::Application(focus) if view.application.as_ref() == Some(focus) => Some(
                view.app_report(self.snapshot.monitor.performance.report.as_deref())?
                    .question,
            ),
            _ => None,
        }
    }

    fn prepare_summary(&mut self, subject: Subject) -> DispatchOutcome {
        if self.question(&subject).is_none() {
            return stale();
        }
        if self.snapshot.ai.review.is_some()
            || self.ai_review.waiting_case.is_some()
            || self.chat_pending.is_some()
            || self.chat_consent.is_some()
            || self.chat_policy_write.is_some()
            || self.pending_intent.is_some()
        {
            return DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "Finish the current AI request first.".into(),
            });
        }
        if self.snapshot.settings.ai_enabled
            && (self.snapshot.provider_loading || self.snapshot.provider_status.is_none())
        {
            if !self.snapshot.provider_loading {
                let outcome = self.request_provider_status();
                if !outcome.is_accepted() {
                    return outcome;
                }
            }
            self.ai_review.waiting_case = Some((self.evidence_generation, subject));
            return DispatchOutcome::accepted();
        }
        self.show_case_help(subject)
    }

    pub(super) fn resume_case_review(&mut self) {
        if self.snapshot.provider_loading {
            return;
        }
        if let Some((generation, subject)) = self.ai_review.waiting_case.take()
            && generation == self.evidence_generation
        {
            let _ = self.show_case_help(subject);
        }
    }

    /// Use the same initial route at review and approval. Auto can change
    /// its choice while the original provider and model are still available.
    fn case_provider(&self) -> AIProvider {
        let preference = parse_provider_preference(&self.snapshot.settings.preferred_ai_provider);
        self.provider_status()
            .filter(|_| self.snapshot.settings.ai_enabled)
            .and_then(|s| next_fallback_candidate(preference, None, &[], s.availability()))
            .map_or(AIProvider::None, |candidate| candidate.provider)
    }

    fn show_case_help(&mut self, subject: Subject) -> DispatchOutcome {
        let Some(question) = self.question(&subject) else {
            return stale();
        };
        self.review_request(Work::Case { question, subject }, self.case_provider())
            .unwrap_or_else(stale)
    }

    fn reviewed_endpoint(&self, provider: AIProvider) -> Option<&str> {
        self.provider_row(provider)
            .and_then(|row| row.endpoint.as_deref())
            .or_else(|| {
                (provider == AIProvider::FoundryLocal)
                    .then(|| {
                        self.snapshot
                            .provider_status
                            .as_ref()?
                            .foundry_local_endpoint
                            .as_deref()
                    })
                    .flatten()
            })
    }

    fn configured_route(&self, provider: AIProvider) -> Option<&str> {
        let settings = &self.snapshot.settings;
        match provider {
            AIProvider::CustomOpenAI => settings.custom_endpoint.as_deref(),
            AIProvider::FoundryLocal => settings.local_ai_endpoint.as_deref(),
            AIProvider::Ollama => settings.ollama_endpoint.as_deref(),
            AIProvider::CodexCli => settings.codex_cli_path.as_deref(),
            AIProvider::ClaudeCode => settings.claude_cli_path.as_deref(),
            _ => None,
        }
    }

    /// Match the entire configured and effective destinations, including
    /// path, port and remote routing. An origin is only a display label.
    /// Account switches also retire the shortcut for the signed-in account.
    fn sharing_destination(&self, provider: AIProvider) -> AiSharing {
        let account = (provider == AIProvider::ChatGPT)
            .then_some(self.snapshot.provider_setup.chatgpt.active.as_deref())
            .flatten();
        let mut digest = Sha256::new();
        digest.update(b"wfdiag/ai-sharing/v1");
        digest.update([u8::from(self.needs_disclosure(provider))]);
        digest.update([u8::from(
            self.provider_row(provider).is_some_and(|p| p.remote_model),
        )]);
        for part in [
            self.configured_route(provider),
            self.reviewed_endpoint(provider),
            account,
        ] {
            if let Some(value) = part {
                digest.update([1]);
                digest.update((value.len() as u64).to_le_bytes());
                digest.update(value.as_bytes());
            } else {
                digest.update([0]);
            }
        }
        AiSharing::Remembered {
            provider: provider.to_string(),
            destination: digest.finalize().iter().fold(
                String::with_capacity(64),
                |mut result, byte| {
                    let _ = write!(&mut result, "{byte:02x}");
                    result
                },
            ),
        }
    }

    fn review_origin(&self, provider: AIProvider) -> Option<String> {
        if matches!(provider, AIProvider::CodexCli | AIProvider::ClaudeCode) {
            return None;
        }
        let address = self
            .reviewed_endpoint(provider)
            .or_else(|| self.configured_route(provider))?;
        let url = url::Url::parse(address).ok()?;
        matches!(url.scheme(), "https" | "http").then(|| url.origin().ascii_serialization())
    }

    /// The servers named as local that would send a request off this PC: a
    /// server on another computer, or a cloud model behind a local one.
    #[must_use]
    pub fn remote_local_servers(&self) -> Vec<AIProvider> {
        [AIProvider::FoundryLocal, AIProvider::Ollama]
            .into_iter()
            .filter(|provider| self.needs_disclosure(*provider))
            .collect()
    }

    pub(super) fn needs_disclosure(&self, provider: AIProvider) -> bool {
        let settings = &self.snapshot.settings;
        let configured = match provider {
            AIProvider::Ollama => settings.ollama_endpoint.as_deref(),
            AIProvider::FoundryLocal => settings.local_ai_endpoint.as_deref(),
            _ => return provider_trust_zone(provider) == Some(ProviderTrustZone::Cloud),
        };
        let remote_server = [configured, self.reviewed_endpoint(provider)]
            .into_iter()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .any(|s| !wfdiag_native_ai_provider::is_loopback_endpoint(s));
        remote_server
            || (provider == AIProvider::Ollama
                && (self
                    .provider_row(provider)
                    .is_some_and(|row| row.remote_model)
                    || [
                        settings.ollama_model.as_deref(),
                        self.provider_row(provider)
                            .and_then(|row| row.model.as_deref()),
                    ]
                    .into_iter()
                    .flatten()
                    .any(wfdiag_native_ai_provider::ollama_cloud_model)))
    }

    /// A loopback address can proxy a remote model. Keep the same trust
    /// decision as consent and never display endpoint credentials or CLI paths.
    fn review_destination(&self, provider: AIProvider) -> &'static str {
        use wfdiag_native_ai_provider::is_loopback_endpoint;
        match provider {
            AIProvider::None => "Built-in explanation on this PC",
            AIProvider::PhiSilica | AIProvider::AionInstruct => "Windows AI on this PC",
            AIProvider::Ollama | AIProvider::FoundryLocal if self.needs_disclosure(provider) => {
                "Remote server or cloud model · processing may leave this PC"
            }
            AIProvider::Ollama | AIProvider::FoundryLocal => "Local model server on this PC",
            AIProvider::CustomOpenAI
                if self
                    .reviewed_endpoint(provider)
                    .is_some_and(is_loopback_endpoint) =>
            {
                "Custom server on this PC · it may forward requests to another service"
            }
            AIProvider::CustomOpenAI => "Custom server · processing may leave this PC",
            AIProvider::CodexCli | AIProvider::ClaudeCode => {
                "Cloud service through a local command-line app"
            }
            _ => "Cloud service · processed outside this PC",
        }
    }

    /// Both the original plan and the current provider configuration must
    /// allow a local retry. Provider names alone do not locate a server.
    pub(super) fn classify_local_endpoints(
        &self,
        attempt: &mut crate::domain::consent::ChatAttempt,
    ) {
        for id in [AIProvider::FoundryLocal, AIProvider::Ollama] {
            if self.needs_disclosure(id) {
                attempt.require_remote_consent(id);
            }
        }
    }

    fn disclosure_text(
        &self,
        work: &Work,
        provider: AIProvider,
        case_help: bool,
    ) -> (&'static str, String, Option<String>) {
        let (purpose, mut disclosure, prompt) = match work {
            Work::Case { question, subject:Subject::Application(_) } => {
                let (text,body)=if provider==AIProvider::None {
                    ("Built-in assessment available offline.",self.snapshot.guidance.app_report(self.snapshot.monitor.performance.report.as_deref()).map(|r| format!("{}\n{}",r.assessment,r.next)))
                } else {
                    ("Only the question below and built-in instructions start a new conversation. App names, versions, times, paths, process IDs and previous chat stay on this PC. No tools or web searches are available.",Some(question.clone()))
                };
                ("Explain the app summary",text.to_string(),body)
            }
            Work::Case { question, subject:Subject::Case(beginner) } => {
                let title=if *beginner { "Explain simply" } else { "Investigate this problem" };
                if provider==AIProvider::None {
                    let local=self.snapshot.guidance.current.as_ref().map(|case|case.local_explanation(*beginner));
                    (title, "These explanations come from built-in checks. You can use them without setting up AI.".to_string(),local)
                } else {
                    (title, "This starts a new conversation with the reviewed findings, selected measurements and question shown below, plus built-in instructions. No previous chat, tools, web searches, raw results, device names, recordings or notes are included. Follow-ups stay in summary-only mode.".to_string(),Some(question.clone()))
                }
            }
            Work::Workflow(prompt)=>(
                "Prepare an AI plan",
                "Only this request and names of WFDiag functions are sent. No chat history, diagnostic results, settings, credentials or live tools are included. Review the proposed steps before starting.".into(),
                Some(prompt.clone()),
            ),
            Work::Chat(prompt) if self.snapshot.ai.summary_only=>(
                "Summary-only follow-up",
                "Sends this message and the reviewed conversation. No tools, web searches or extra system evidence are available.".into(),
                Some(prompt.clone()),
            ),
            Work::Chat(prompt)=>(
                "Assistant message",
                "The provider can receive your question, earlier conversation and diagnostic context. Read-only tools may return PC identity, results, process names, detected issues and history, including paths or network addresses. Use Explain simply on the dashboard for a summary-only conversation.".into(),
                Some(prompt.clone()),
            ),
            Work::Report(_)=>(
                "Scan report",
                format!("This uses selected evidence from {} diagnostics and a comparison with the previous scan when available. System, app and device details can identify this PC. Session notes and performance recordings are excluded.",self.scan.snapshot().results.len()),
                None,
            ),
            Work::Task(task,_)=>(
                "Interpret a diagnostic",
                format!("The provider may receive the output and errors for {task}, including device names, user paths or network addresses. Review Results first if you need to inspect the original data."),
                None,
            ),
            Work::Prioritize(_)|Work::Plan=>(
                if matches!(work,Work::Plan){"Prepare a fix plan"}else{"Prioritize issues"},
                "The provider receives detected issues, their descriptions and available actions. This can include system identifiers. Repair actions still need separate review and confirmation.".into(),
                None,
            ),
        };
        if self.needs_disclosure(provider) {
            disclosure.push_str(
                "\n\nThis provider may send information outside this PC and may charge for use.",
            );
        }
        if !(case_help || matches!(work, Work::Chat(_)) && self.snapshot.ai.summary_only) {
            if self.snapshot.settings.network_grounding_enabled
                && matches!(work, Work::Chat(_) | Work::Task(..) | Work::Prioritize(_))
            {
                disclosure.push_str(" Web grounding is enabled.");
            }
            if self.snapshot.settings.assistant_may_run_safe_fixes
                && matches!(work, Work::Chat(_) | Work::Plan)
            {
                disclosure
                    .push_str(" Your settings allow the assistant to run eligible safe fixes.");
            }
            if matches!(work, Work::Chat(_))
                && self.snapshot.settings.preferred_ai_provider == "auto"
            {
                disclosure.push_str(
                    " Auto may retry with another available provider under your fallback policy.",
                );
            }
        }
        (purpose, disclosure, prompt)
    }

    pub(super) fn review_request(
        &mut self,
        work: Work,
        provider: AIProvider,
    ) -> Option<DispatchOutcome> {
        if let Some((approved, bound)) = self.ai_review.admitted.take() {
            return (approved != work || bound != provider).then(stale);
        }
        if self.ai_review.pending.is_some() {
            return Some(DispatchOutcome::Rejected(RejectReason::Busy {
                detail: "Review or cancel the pending AI request first.".into(),
            }));
        }
        let case_help = matches!(work, Work::Case { .. });
        if !case_help && (!self.config.interactive_ai_review || !self.needs_disclosure(provider)) {
            return None;
        }
        let destination = self.sharing_destination(provider);
        if provider != AIProvider::None
            && self.snapshot.settings.ai_enabled
            && !self.snapshot.provider_loading
            && self.settings_requests.is_empty()
            && self.snapshot.settings.ai_sharing == destination
        {
            if case_help {
                let outcome = self.send_reviewed(work, provider);
                self.ai_review.admitted = None;
                return Some(outcome);
            }
            return None;
        }
        let Some(ticket) = self.requests.issue() else {
            return Some(DispatchOutcome::Rejected(RejectReason::IdentityExhausted));
        };
        let (purpose, disclosure, prompt) = self.disclosure_text(&work, provider, case_help);
        let source = if case_help
            || matches!(work, Work::Workflow(_))
            || matches!(work, Work::Chat(_)) && self.snapshot.ai.summary_only
        {
            None
        } else {
            self.scan_source()
        };
        let model = self.reviewed_model(provider);
        self.ai_review.pending = Some(Pending {
            destination,
            remote: self.needs_disclosure(provider),
            work,
            provider,
            generation: self.evidence_generation,
            settings: self.snapshot.settings.clone(),
            model: model.clone(),
            summary_only: self.snapshot.ai.summary_only,
        });
        self.snapshot.ai.review = Some(AiReview {
            ticket: crate::snapshot_ai::ReviewTicket(ticket.get()),
            origin: self.review_origin(provider),
            remember_next: self.snapshot.settings.ai_sharing == AiSharing::RememberNext,
            source,
            destination: self.review_destination(provider),
            provider,
            model,
            purpose,
            disclosure,
            prompt,
            case_help,
        });
        self.queue.mark_changes(SnapshotChanges::AI_CHAT);
        Some(DispatchOutcome::accepted())
    }

    /// Discard just the disclosure addressed by an explicit cancellation.
    /// An ordinary Chat reset must leave unrelated requests alone.
    pub(super) fn retire_review(&mut self, matches: impl FnOnce(&Work) -> bool) -> bool {
        if !self
            .ai_review
            .pending
            .as_ref()
            .is_some_and(|review| matches(&review.work))
        {
            return false;
        }
        self.decide_ai_request(false, false).is_accepted()
    }

    pub(super) fn retire_chat_review(&mut self) -> bool {
        let waiting = self.ai_review.waiting_case.take().is_some();
        self.retire_review(|work| {
            matches!(work, Work::Chat(_) | Work::Workflow(_) | Work::Case { .. })
        }) || waiting
    }

    /// Retire a disclosure at the start of a revision. The evidence
    /// generation changes only once the worker has finished.
    pub(super) fn retire_scan_reviews(&mut self) {
        self.retire_scan_offer();
        self.ai_review.waiting_case = None;
        self.retire_review(|_| true);
    }

    pub(super) fn decide_ai_request(&mut self, accepted: bool, remember: bool) -> DispatchOutcome {
        let Some(pending) = self.ai_review.pending.take() else {
            return DispatchOutcome::Ignored {
                detail: "No AI request needs review.",
            };
        };
        self.snapshot.ai.review = None;
        self.queue.mark_changes(SnapshotChanges::AI_CHAT);
        let chat = matches!(pending.work, Work::Chat(_) | Work::Workflow(_));
        let outcome = if !accepted {
            DispatchOutcome::accepted()
        // A completed assessment can be reviewed while the History worker
        // finishes saving it. Starting or running scans still change evidence.
        } else if matches!(
            self.scan.phase(),
            crate::domain::scan::ScanPhase::Starting
                | crate::domain::scan::ScanPhase::Running
                | crate::domain::scan::ScanPhase::Cancelling
        ) || self.issues.pending().is_some()
            || pending.provider == AIProvider::None
            || pending.generation != self.evidence_generation
            || pending.settings != self.snapshot.settings
            || pending.summary_only != self.snapshot.ai.summary_only
            || self.needs_disclosure(pending.provider) != pending.remote
            || self.sharing_destination(pending.provider) != pending.destination
            || self.reviewed_model(pending.provider) != pending.model
            || self.snapshot.provider_loading
            || !self.snapshot.settings.ai_enabled
        {
            stale()
        } else {
            self.send_reviewed(pending.work, pending.provider)
        };
        self.ai_review.admitted = None;
        if accepted && outcome.is_accepted() {
            if remember {
                self.save_sharing_choice(pending.destination);
            } else if pending.settings.ai_sharing == AiSharing::RememberNext {
                // Unchecking the preselected box means "Send once".
                self.save_sharing_choice(AiSharing::Ask);
            }
        }
        if chat && (!accepted || !outcome.is_accepted()) {
            // The person pressed Send: say why nothing was sent.
            let event = match &outcome {
                DispatchOutcome::Rejected(reason) => ChatEvent::Failed {
                    message: reason.message(),
                    refused: false,
                },
                _ => ChatEvent::Cancelled,
            };
            self.queue.push(AppEvent::Chat(event));
        }
        outcome
    }

    fn save_sharing_choice(&mut self, choice: AiSharing) {
        // No optimistic grant. If persistence fails, keep asking and show
        // the same failure as for any other settings edit.
        if !self
            .settings_update_with_sync(SettingsUpdate::AiSharing(choice), false)
            .is_accepted()
        {
            let error = "The AI sharing preference could not be saved.".to_string();
            self.snapshot.settings_error = Some(error.clone());
            self.queue
                .push(AppEvent::Settings(crate::event::SettingsEvent::Failed {
                    kind: crate::event::SettingsFailureKind::Update,
                    error,
                }));
        }
    }

    fn send_reviewed(&mut self, work: Work, provider: AIProvider) -> DispatchOutcome {
        let mut assessment = None;
        let command = match work {
            Work::Case { question, subject } => {
                // Reset starts a new worker session, so reject a stale
                // destination before discarding the existing conversation.
                if self.case_provider() != provider
                    || self.question(&subject).as_ref() != Some(&question)
                    || self.chat_pending.is_some()
                    || self.chat_consent.is_some()
                    || self.chat_policy_write.is_some()
                {
                    return stale();
                }
                // Only a freshly approved PC health question can use this
                // alternative. App-count summaries and follow-ups cannot.
                if matches!(subject, Subject::Case(_)) {
                    assessment = self.snapshot.guidance.current.as_ref().map(|case| {
                        case.reviewed_assessment(self.snapshot.scan_overview.as_deref())
                    });
                }
                let reset = self.chat_reset();
                if !reset.is_accepted() {
                    return reset;
                }
                self.snapshot.ai.summary_only = true;
                self.queue
                    .push(AppEvent::Chat(ChatEvent::SummaryConversation {
                        question: question.clone(),
                    }));
                Work::Chat(question)
            }
            other => other,
        };
        self.ai_review.admitted = Some((command.clone(), provider));
        match command {
            Work::Chat(prompt) => self.begin_chat_turn(prompt, assessment, false),
            Work::Workflow(prompt) => self.prepare_workflow(&prompt),
            Work::Task(id, refresh) => self.analyze_diagnostic(id, refresh),
            Work::Report(refresh) => self.generate_report(refresh),
            Work::Prioritize(refresh) => self.prioritize_issues(refresh),
            Work::Plan => self.generate_fix_plan(),
            Work::Case { .. } => stale(),
        }
    }
}
