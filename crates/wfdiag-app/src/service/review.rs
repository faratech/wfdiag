//! Interactive AI disclosure. Admission is checked at the last point before
//! worker enqueue, including requests parked for a provider or a Quick Scan.
//! The UI can only answer a pending review, never provide its own evidence.

use super::{AppService, DispatchOutcome, Generation, RejectReason};
use crate::{AppEvent, ChatEvent, SnapshotChanges, snapshot_ai::AiReview};
use wfdiag_native_ai_provider::{
    AIProvider, ProviderTrustZone, next_fallback_candidate, parse_provider_preference,
    provider_trust_zone,
};
use wfdiag_native_settings::AppSettings;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Work {
    Chat(String),
    Case { question: String, beginner: bool },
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
    summary_only: bool,
}

#[derive(Default)]
pub(super) struct ReviewState {
    waiting_case: Option<(Generation, bool)>,
    pending: Option<Pending>,
    admitted: Option<(Work, AIProvider)>,
}

fn stale() -> DispatchOutcome {
    DispatchOutcome::Rejected(RejectReason::NotReady {
        detail: "The selected provider, settings or scan changed. Review the request again.".into(),
    })
}

impl AppService {
    fn reviewed_model(&self, provider: AIProvider) -> Option<String> {
        self.snapshot
            .provider_status
            .as_ref()?
            .providers
            .iter()
            .find(|p| p.id == provider)?
            .model
            .clone()
    }

    pub(super) fn prepare_case_help(&mut self, beginner: bool) -> DispatchOutcome {
        if let Err(reason) = self.require_current_findings() {
            return DispatchOutcome::Rejected(reason);
        }
        if self.snapshot.ai.review.is_some()
            || self.ai_review.waiting_case.is_some()
            || self.chat_pending.is_some()
            || self.chat_consent.is_some()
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
            self.ai_review.waiting_case = Some((self.evidence_generation, beginner));
            return DispatchOutcome::accepted();
        }
        self.show_case_help(beginner)
    }

    pub(super) fn resume_case_review(&mut self) {
        if self.snapshot.provider_loading {
            return;
        }
        if let Some((generation, beginner)) = self.ai_review.waiting_case.take()
            && generation == self.evidence_generation
            && self.findings_current()
        {
            let _ = self.show_case_help(beginner);
        }
    }

    fn show_case_help(&mut self, beginner: bool) -> DispatchOutcome {
        let Some(case) = self.snapshot.guidance.current.as_ref() else {
            return stale();
        };
        let question = case.investigation(beginner);
        let preference = parse_provider_preference(&self.snapshot.settings.preferred_ai_provider);
        let provider = self
            .provider_status()
            .filter(|_| self.snapshot.settings.ai_enabled)
            .and_then(|s| next_fallback_candidate(preference, None, &[], s.availability()))
            .map_or(AIProvider::None, |candidate| candidate.provider);
        self.review_request(Work::Case { question, beginner }, provider)
            .unwrap_or_else(stale)
    }

    fn needs_disclosure(&self, provider: AIProvider) -> bool {
        let settings = &self.snapshot.settings;
        let endpoint = match provider {
            AIProvider::Ollama => settings.ollama_endpoint.as_deref(),
            AIProvider::FoundryLocal => settings.local_ai_endpoint.as_deref(),
            _ => None,
        };
        provider_trust_zone(provider) == Some(ProviderTrustZone::Cloud)
            || endpoint.is_some_and(|s| !wfdiag_native_ai_provider::is_loopback_endpoint(s))
            || (provider == AIProvider::Ollama
                && self
                    .reviewed_model(provider)
                    .is_some_and(|m| m.ends_with("-cloud") || m.ends_with(":cloud")))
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
        let (purpose, mut disclosure, prompt) = match &work {
            Work::Case { question, beginner } => {
                let title=if *beginner { "Explain simply" } else { "Investigate this problem" };
                if provider==AIProvider::None {
                    let local=self.snapshot.guidance.current.as_ref().map(|case|case.local_explanation(*beginner));
                    (title, "These explanations come from built-in checks. You can use them without setting up AI.".to_string(),local)
                } else {
                    (title, "This starts a new conversation with the question below and built-in safety instructions. No previous chat, tools, web searches, raw results, device names, recordings or notes are included. Follow-ups stay in summary-only mode.".to_string(),Some(question.clone()))
                }
            }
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
        let model = self.reviewed_model(provider);
        self.ai_review.pending = Some(Pending {
            work,
            provider,
            generation: self.evidence_generation,
            settings: self.snapshot.settings.clone(),
            model: model.clone(),
            summary_only: self.snapshot.ai.summary_only,
        });
        self.snapshot.ai.review = Some(AiReview {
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

    pub(super) fn decide_ai_request(&mut self, accepted: bool) -> DispatchOutcome {
        let Some(pending) = self.ai_review.pending.take() else {
            return DispatchOutcome::Ignored {
                detail: "No AI request needs review.",
            };
        };
        self.snapshot.ai.review = None;
        self.queue.mark_changes(SnapshotChanges::AI_CHAT);
        let chat = matches!(pending.work, Work::Chat(_));
        let outcome = if !accepted {
            DispatchOutcome::accepted()
        } else if pending.provider == AIProvider::None
            || pending.generation != self.evidence_generation
            || pending.settings != self.snapshot.settings
            || pending.summary_only != self.snapshot.ai.summary_only
            || self.reviewed_model(pending.provider) != pending.model
            || self.snapshot.provider_loading
            || !self.snapshot.settings.ai_enabled
        {
            stale()
        } else {
            self.send_reviewed(pending.work, pending.provider)
        };
        self.ai_review.admitted = None;
        if chat && (!accepted || !outcome.is_accepted()) {
            self.queue.push(AppEvent::Chat(ChatEvent::Cancelled));
        }
        outcome
    }

    fn send_reviewed(&mut self, work: Work, provider: AIProvider) -> DispatchOutcome {
        let command = match work {
            Work::Case { question, beginner } => {
                if !self.findings_current()
                    || self
                        .snapshot
                        .guidance
                        .current
                        .as_ref()
                        .is_none_or(|case| case.investigation(beginner) != question)
                    || self.chat_pending.is_some()
                    || self.chat_consent.is_some()
                {
                    return stale();
                }
                let reset = self.chat_reset();
                if !reset.is_accepted() {
                    return reset;
                }
                self.snapshot.ai.summary_only = true;
                Work::Chat(question)
            }
            other => other,
        };
        self.ai_review.admitted = Some((command.clone(), provider));
        match command {
            Work::Chat(prompt) => self.begin_chat_turn(prompt),
            Work::Task(id, refresh) => self.analyze_diagnostic(id, refresh),
            Work::Report(refresh) => self.generate_report(refresh),
            Work::Prioritize(refresh) => self.prioritize_issues(refresh),
            Work::Plan => self.generate_fix_plan(),
            Work::Case { .. } => stale(),
        }
    }
}
