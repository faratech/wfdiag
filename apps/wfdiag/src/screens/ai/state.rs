//! The AI screen's own view state and message alphabet.

#![deny(unsafe_code)]

use crate::app::policy::OnboardingAction;
use crate::app::policy::SignInBannerAction;
use crate::app::state::{AiMode, ChatDisplayMessage, CloudFallbackConsent, FullScanConsent};
use std::collections::BTreeMap;
use wfdiag_app::SignInRequirement;
use wfdiag_app::domain::ai_intent::PendingAiIntent;
use wfdiag_app::domain::catalog::CatalogState;
use wfdiag_native_ai_chat::ProviderUse;
use wfdiag_native_ai_provider::AIProviderStatus;
use windows_reactor::*;

/// Everything the AI page renders: the assistant and the scan report.
pub(crate) struct AiScreen {
    pub(crate) review: Option<wfdiag_app::snapshot_ai::AiReview>,
    pub(crate) remember_sharing: bool,
    pub(crate) summary_only: bool,
    pub(crate) workflow: Option<wfdiag_app::domain::workflow::Workflow>,
    pub(crate) plan_turn: Option<u64>,
    pub(crate) plan_tucked: bool,
    pub(crate) retry_as_plan: bool,
    pub(crate) source: Option<wfdiag_app::snapshot_ai::ScanSource>,
    pub(crate) local_setup: wfdiag_app::snapshot_ai::LocalSetup,
    pub(crate) chatgpt: wfdiag_native_chatgpt::AccountSnapshot,
    pub(crate) mode: AiMode,

    // ---- assistant --------------------------------------------------------
    pub(crate) chat_input: String,
    pub(crate) composer_reference: ElementRef<TextBox>,
    /// Focus is inside the composer; only then does Enter send.
    pub(crate) composer_focused: bool,
    pub(crate) transcript_reference: ElementRef<ScrollView>,
    pub(crate) pinned_to_bottom: bool,
    /// `pinned_to_bottom` as the transcript's scroll observer last saw it,
    /// so a scroll is passed on only when it changes that. Shared with the
    /// observer closure, which runs on this thread.
    pub(crate) pinned_seen: std::rc::Rc<std::cell::Cell<bool>>,
    pub(crate) scroll_revision: u64,
    pub(crate) scroll_animate: bool,
    pub(crate) focus_revision: u64,
    pub(crate) answer: Option<String>,
    pub(crate) messages: Vec<ChatDisplayMessage>,
    /// Which rendered turn the current stream belongs to. The engine's own
    /// `Auto` retries are invisible, so one turn is one pair of bubbles.
    pub(crate) turn: u64,
    /// Whether the current turn already has its pair of rendered bubbles. An
    /// `Auto` fallback retry is the same logical turn, so it must not push a
    /// second pair.
    pub(crate) turn_open: bool,
    pub(crate) streaming: bool,
    /// Live preparation / waiting status surfaced inline in the active bubble.
    pub(crate) preparing_label: Option<String>,
    /// Incoming streamed text awaiting smooth 60 Hz typewriter reveal.
    pub(crate) pending_stream_chars: String,
    pub(crate) stream_timer: Option<ComponentTimer>,
    pub(crate) last_prompt: Option<String>,
    pub(crate) full_scan_consent: Option<FullScanConsent>,
    /// Never reuse a message typed before the offer as a decision.
    pub(crate) scan_reply: String,
    pub(crate) cloud_fallback_consent: Option<CloudFallbackConsent>,

    // ---- scan report ------------------------------------------------------
    pub(crate) report_text: Option<String>,
    pub(crate) report_provider: Option<String>,
    pub(crate) report_provider_use: Option<ProviderUse>,
    pub(crate) report_generating: bool,
    pub(crate) report_error: Option<String>,

    // ---- provider status --------------------------------------------------
    pub(crate) pending_intent: Option<PendingAiIntent>,
    pub(crate) preparation_error: Option<String>,
    pub(crate) provider_status: Option<AIProviderStatus>,
    /// "Local" servers that send requests off this PC, as the engine judges it.
    pub(crate) remote_servers: Vec<wfdiag_native_ai_provider::AIProvider>,
    pub(crate) provider_catalogs: BTreeMap<String, CatalogState>,
    pub(crate) status_loading: bool,
    pub(crate) status_error: Option<String>,
    /// An installed subscription CLI that is the reason nothing routes.
    pub(crate) sign_in_required: Option<SignInRequirement>,
    /// The requirement the user dismissed ("Not now"); a changed one returns.
    pub(crate) sign_in_banner_dismissed: Option<SignInRequirement>,
}

impl Default for AiScreen {
    fn default() -> Self {
        Self {
            review: None,
            remember_sharing: false,
            summary_only: false,
            workflow: None,
            plan_turn: None,
            plan_tucked: false,
            retry_as_plan: false,
            source: None,
            local_setup: wfdiag_app::snapshot_ai::LocalSetup::Idle,
            chatgpt: wfdiag_native_chatgpt::AccountSnapshot::default(),
            mode: AiMode::default(),
            chat_input: String::new(),
            composer_reference: ElementRef::new(),
            composer_focused: false,
            transcript_reference: ElementRef::new(),
            pinned_to_bottom: true,
            pinned_seen: std::rc::Rc::new(std::cell::Cell::new(true)),
            scroll_revision: 0,
            scroll_animate: false,
            focus_revision: 0,
            answer: None,
            messages: Vec::new(),
            turn: 0,
            turn_open: false,
            streaming: false,
            preparing_label: None,
            pending_stream_chars: String::new(),
            stream_timer: None,
            last_prompt: None,
            full_scan_consent: None,
            scan_reply: String::new(),
            cloud_fallback_consent: None,
            report_text: None,
            report_provider: None,
            report_provider_use: None,
            report_generating: false,
            report_error: None,
            pending_intent: None,
            preparation_error: None,
            provider_status: None,
            remote_servers: Vec::new(),
            provider_catalogs: BTreeMap::new(),
            status_loading: false,
            status_error: None,
            sign_in_required: None,
            sign_in_banner_dismissed: None,
        }
    }
}

impl AiScreen {
    /// Whether a consent surface is blocking the composer.
    pub(crate) const fn interaction_blocked(&self) -> bool {
        self.review.is_some()
            || self.workflow.is_some() && !self.plan_tucked
            || self.pending_intent.is_some()
            || self.full_scan_consent.is_some()
            || self.cloud_fallback_consent.is_some()
    }
}

/// Everything the AI page can ask for.
#[derive(Clone)]
pub(crate) enum AiMsg {
    /// Focus entered (true) or left (false) the chat composer.
    ComposerFocus(bool),
    OpenAssistantSetup,
    CaseHelp(bool),
    ReviewRequest(wfdiag_app::snapshot_ai::ReviewTicket, bool),
    RememberSharing(wfdiag_app::snapshot_ai::ReviewTicket, bool),
    PrepareLocal,
    ConfirmLocal,
    DeclineLocal,
    CancelLocal,
    UndoLocal,
    SetMode(AiMode),
    ChatInputChanged(String),
    UsePrompt(String),
    SendChat,
    Plan,
    Workflow(
        wfdiag_app::domain::workflow::Ticket,
        wfdiag_app::domain::workflow::Decision,
    ),
    ReturnToPlan,
    ViewPlanReadings(wfdiag_app::domain::workflow::Ticket),
    CancelChat,
    NewConversation,
    /// Reveal the next smooth typewriter slice of `pending_stream_chars`.
    StreamTick,
    /// Live scroll metrics from the transcript `ScrollView`.
    TranscriptScrolled(ScrollViewMetrics),
    /// Snap the transcript back to the latest message and re-pin auto-scroll.
    JumpToLatest,
    /// Copy a completed assistant turn's Markdown text to the clipboard.
    CopyMessage(u64),
    /// Re-send the last submitted prompt.
    RetryLastPrompt,
    AllowCloudFallback,
    NeverCloudFallback,
    AnswerFullScan(FullScanConsent, bool),
    ScanReplyChanged(FullScanConsent, String),
    GenerateReport,
    RegenerateReport,
    CancelReport,
    CopyReport,
    CancelPendingIntent,
    RetryPendingIntent,
    /// Jump to the report tab and generate it for the latest scan.
    ExplainLatestScan,
    /// #32: act on one proposal of the one-time connect offer.
    OnboardingAction(OnboardingAction),
    /// #32: never show the connect offer again.
    DismissOnboarding,
    /// Act on the sign-in banner: run the vendor sign-in or offer the
    /// native install.
    SignInBannerAction(SignInBannerAction),
    /// Hide the banner for this exact requirement.
    DismissSignInBanner,
    /// Switch the preferred AI provider directly from the chat composer menu.
    SelectProvider(String),
    /// Switch the active provider's model directly from the chat composer menu.
    SelectModel {
        provider: String,
        model: Option<String>,
    },
    /// Refresh the active provider's model catalog from the chat composer menu.
    RefreshActiveModels,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_consent_surface_blocks_the_composer() {
        assert!(!AiScreen::default().interaction_blocked());
        let blocked = AiScreen {
            full_scan_consent: Some(FullScanConsent::default()),
            ..AiScreen::default()
        };
        assert!(blocked.interaction_blocked());
        let pending = AiScreen {
            pending_intent: Some(PendingAiIntent::Report {
                force_refresh: false,
            }),
            ..AiScreen::default()
        };
        assert!(pending.interaction_blocked());
    }

    #[test]
    fn typewriter_drain_respects_utf8_boundaries_and_adapts_step_size() {
        let mut screen = AiScreen {
            turn_open: true,
            ..AiScreen::default()
        };
        screen.push_turn("Hello".to_string());
        screen.pending_stream_chars = "Hi 👋 — café!".to_string();
        let initial_rev = screen.scroll_revision;
        screen.drain_stream_step();
        let visible = &screen.messages.last().expect("assistant bubble").text;
        assert!(!visible.is_empty());
        assert!(visible.chars().count() >= 2);
        assert!(screen.scroll_revision > initial_rev);
        while !screen.pending_stream_chars.is_empty() {
            screen.drain_stream_step();
        }
        assert_eq!(
            screen.messages.last().expect("assistant bubble").text,
            "Hi 👋 — café!"
        );
    }
}
