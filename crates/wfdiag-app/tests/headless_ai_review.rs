//! Interactive privacy review at the provider boundary.
mod support;
use std::time::Duration;
use support::{Harness, ai_mocks, boot_ai, start_with};
use wfdiag_app::{
    AppCommand, AppEvent, ChatEvent,
    ports::{mock::TaskScript, mock_ai::ScriptedTurn},
};
use wfdiag_native_ai_provider::{AIProvider, ProviderProbeSnapshot};

fn decide(h: &mut Harness, accepted: bool) -> bool {
    h.service
        .dispatch(AppCommand::ReviewAiRequest { accepted })
        .is_accepted()
}
fn cloud() -> Harness {
    let ports = ai_mocks();
    ports.provider_backend.set_probes(ProviderProbeSnapshot {
        openai_available: true,
        ..ProviderProbeSnapshot::default()
    });
    ports.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"C:","FreeSpace":1,"Size":100,"Label":"PrivateHostName"}]"#),
    );
    let mut h = start_with(
        "review",
        ports,
        wfdiag_app::AppConfig::with_interactive_ai_review,
    );
    h.service.dispatch(AppCommand::Start {
        startup_scan: false,
    });
    h.service.dispatch(AppCommand::RequestProviderStatus);
    h.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            s.provider_status
                .as_ref()
                .is_some_and(|p| p.active_provider == AIProvider::OpenAI)
                && !s.settings_loading
                && s.system_info.is_some()
        },
        "remote provider ready",
    );
    h
}
fn completed(h: &mut Harness) {
    h.pump_for("chat completion", |e| {
        matches!(e, AppEvent::Chat(ChatEvent::Done { .. }))
    });
}

#[test]
fn summary_turn_starts_fresh_and_only_sends_the_reviewed_prompt() {
    let mut h = boot_ai("summary_only");
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![
            ScriptedTurn::text("Do not repeat my SECRET chat"),
            ScriptedTurn::text("One step"),
            ScriptedTurn::text("Follow up"),
        ],
    );
    h.service.dispatch(AppCommand::ChatSend {
        prompt: "Personal SECRET prompt".into(),
    });
    completed(&mut h);
    let id = h.service.snapshot().scan.session_id.clone().unwrap();
    h.service.dispatch(AppCommand::UpdateCase {
        session_id: id,
        note: "PRIVATE NOTES".into(),
        resolved: false,
    });
    assert!(
        h.service
            .dispatch(AppCommand::PrepareCaseHelp { beginner: true })
            .is_accepted()
    );
    let view = h.service.snapshot().ai.review.as_ref().unwrap();
    assert!(view.case_help);
    assert_eq!(view.provider, AIProvider::Ollama);
    let prompt = view.prompt.clone().unwrap();
    assert!(prompt.contains("everyday language"));
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    assert!(decide(&mut h, true));
    assert!(!decide(&mut h, true));
    completed(&mut h);
    let requests = h.mocks.ai.chat.requests();
    assert_eq!(requests[1].tools.len(), 0);
    assert_eq!(requests[1].messages.len(), 1);
    assert_eq!(requests[1].messages[0].content, prompt);
    for forbidden in ["PRIVATE NOTES", "SECRET", "TEST-PC", "Computer name:"] {
        assert!(!format!("{:?}", requests[1]).contains(forbidden));
    }
    h.service.dispatch(AppCommand::ChatSend {
        prompt: "What comes next?".into(),
    });
    completed(&mut h);
    assert_eq!(h.mocks.ai.chat.requests()[2].tools.len(), 0);
    h.service.dispatch(AppCommand::ChatReset);
    assert!(!h.service.snapshot().ai.summary_only);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn interactive_cloud_calls_wait_for_review_in_every_workflow() {
    let mut h = cloud();
    h.commit_scan();
    let commands = [
        AppCommand::ChatSend {
            prompt: "Hello".into(),
        },
        AppCommand::GenerateReport {
            force_refresh: false,
        },
        AppCommand::AnalyzeDiagnostic {
            task_id: "logical_disk".into(),
            force_refresh: false,
        },
        AppCommand::PrioritizeIssues {
            force_refresh: false,
        },
        AppCommand::GenerateFixPlan,
        AppCommand::PrepareCaseHelp { beginner: false },
    ];
    for command in commands {
        let outcome = h.service.dispatch(command);
        assert!(outcome.is_accepted(), "{outcome:?}");
        let review = h.service.snapshot().ai.review.as_ref().unwrap();
        assert_eq!(review.provider, AIProvider::OpenAI);
        assert!(review.disclosure.contains("outside this PC"));
        assert!(!format!("{review:?}").contains("PrivateHostName"));
        assert!(decide(&mut h, false));
        assert!(!decide(&mut h, true));
        h.pump_briefly();
    }
    assert_eq!(h.mocks.ai.chat.resolved().len(), 0);
    assert_eq!(h.mocks.ai.report.chat.resolved().len(), 0);
    assert_eq!(h.mocks.ai.analysis.grounding_flags().len(), 0);
    assert_eq!(h.mocks.ai.fix_plan.requests(), 0);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_deferred_cloud_request_reviews_fresh_scan_and_rejects_a_stale_approval() {
    let mut h = cloud();
    assert!(
        h.service
            .dispatch(AppCommand::ChatSend {
                prompt: "Check my computer".into()
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().ai.review.is_some(),
        "review after Quick Scan",
    );
    assert_eq!(h.mocks.ai.chat.resolved().len(), 0);
    assert!(
        h.service.snapshot().scan_overview.is_some(),
        "review must follow the evidence projection"
    );
    h.commit_scan();
    assert!(!decide(&mut h, true));
    assert_eq!(h.mocks.ai.chat.resolved().len(), 0);
    h.mocks
        .ai
        .chat
        .script(AIProvider::OpenAI, vec![ScriptedTurn::text("Ready")]);
    h.service.dispatch(AppCommand::ChatSend {
        prompt: "Check my computer".into(),
    });
    assert!(decide(&mut h, true));
    completed(&mut h);
    assert_eq!(h.mocks.ai.chat.resolved(), [AIProvider::OpenAI]);
    assert_eq!(h.mocks.ai.chat.requests()[0].tools.len(), 10);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn summary_help_never_silently_retries_in_the_cloud() {
    let mut h = boot_ai("no_summary_fallback");
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![ScriptedTurn::failure("unavailable")],
    );
    h.service
        .dispatch(AppCommand::PrepareCaseHelp { beginner: false });
    assert!(decide(&mut h, true));
    h.pump_until(
        |h, _| !h.service.snapshot().ai.chat.streaming,
        "local error",
    );
    assert_eq!(h.mocks.ai.chat.resolved(), [AIProvider::Ollama]);
    assert!(h.service.snapshot().ai.chat.cloud_fallback.is_none());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn without_a_provider_the_case_offers_an_answer_and_cannot_be_sent() {
    let mut h = support::boot("offline_answer");
    h.mocks.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"C:","FreeSpace":"1000","Size":"100000"}]"#),
    );
    h.commit_scan();
    assert!(
        h.service
            .dispatch(AppCommand::PrepareCaseHelp { beginner: true })
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().ai.review.is_some(),
        "local explanation",
    );
    let view = h.service.snapshot().ai.review.as_ref().unwrap();
    assert_eq!(view.provider, AIProvider::None);
    let answer = view.prompt.as_deref().unwrap();
    assert!(answer.contains("Low Disk Space") && answer.contains("working space"));
    assert!(!decide(&mut h, true));
    assert_eq!(h.mocks.ai.chat.requests().len(), 0);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn reset_between_review_and_confirmation_cannot_expand_followup_permissions() {
    let mut h = cloud();
    h.commit_scan();
    h.mocks
        .ai
        .chat
        .script(AIProvider::OpenAI, vec![ScriptedTurn::text("One step")]);
    h.service
        .dispatch(AppCommand::PrepareCaseHelp { beginner: true });
    assert!(decide(&mut h, true));
    completed(&mut h);
    h.service.dispatch(AppCommand::ChatSend {
        prompt: "Why that step?".into(),
    });
    assert!(h.service.snapshot().ai.review.is_some());
    h.service.dispatch(AppCommand::ChatReset);
    assert!(!decide(&mut h, true));
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    h.shutdown(Duration::from_secs(2));
}
