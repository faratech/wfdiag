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
    assert_eq!(view.destination, "Local model server on this PC");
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
        assert!(review.destination.contains("outside this PC"));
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
    assert!(view.destination.contains("on this PC"));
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

#[test]
fn app_failures_are_distinct_offline_and_only_reviewed_counts_can_leave() {
    use wfdiag_app::domain::recording_link::{RecordingLink, ReturnTo};
    use wfdiag_app::ports::mock::ScriptedExecutor;
    let mut ports = ai_mocks();
    ports.executor = ScriptedExecutor::with_tasks(&["os_info", "event_logs"]);
    let row = |t: u64, name: &str, path: &str, code: u32| {
        serde_json::json!({
            "SourceName": if code==1002 {"Application Hang"}else{"Application Error"},
            "LogFile":"Application","EventCode":code,"TimeGenerated":t,
            "EventData":{"AppName":name,"AppPath":path,"AppVersion":"5.4.3.22","Message":"PRIVATE"}
        })
    };
    let demo = r"C:\private\demo.exe";
    ports.executor.script(
        "event_logs",
        TaskScript::ok(
            serde_json::json!([
                row(500, "demo.exe", demo, 1002),
                row(500, "demo.exe", demo, 1002),
                row(499, "DEMO.EXE", demo, 1002),
                row(497, "demo.exe", r"D:\other\demo.exe", 1000),
                row(496, "private.exe", r"D:\other\private.exe", 1000),
                row(495, "demo.exe", "", 1000),
                row(494, "demo.exe", "", 1000)
            ])
            .to_string(),
        ),
    );
    let mut h = support::boot_ai_with("app_focus", ports);
    assert!(
        h.service
            .dispatch(AppCommand::StartScan {
                kind: wfdiag_native_diagnostics::ScanKind::Full
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().guidance.current.is_some(),
        "application events",
    );
    let choices = h.service.snapshot().guidance.recent_apps();
    assert_eq!(choices.len(), 5);
    let choose = |i: usize| AppCommand::InspectApplication(choices[i].0.clone());
    assert!(h.service.dispatch(choose(0)).is_accepted());
    h.pump_until(
        |h, _| !h.service.snapshot().scan_busy(),
        "ready app assessment",
    );
    let link = RecordingLink::from_application(&h.service.snapshot().guidance).unwrap();
    assert_eq!(
        link.return_to(h.service.snapshot()),
        Some(ReturnTo::Application)
    );
    let report = h.service.snapshot().guidance.app_report(None).unwrap();
    assert_eq!(report.events.len(), 2);
    assert!(report.next.contains("Repeated hangs"));
    check_app_mark(&h);
    assert!(
        report
            .events
            .iter()
            .all(|v| v.contains("1002") && v.contains("5.4.3.22"))
    );
    assert!(!format!("{report:?}").contains("private"));
    assert!(
        h.service
            .dispatch(AppCommand::PrepareApplicationHelp)
            .is_accepted()
    );
    assert!(h.service.dispatch(choose(2)).is_accepted());
    assert!(link.return_to(h.service.snapshot()).is_none());
    assert!(!decide(&mut h, true));
    assert!(h.service.dispatch(choose(0)).is_accepted());
    assert!(
        h.service
            .dispatch(AppCommand::PrepareApplicationHelp)
            .is_accepted()
    );
    let view = h.service.snapshot().ai.review.as_ref().unwrap();
    let prompt = view.prompt.clone().unwrap();
    assert!(view.case_help && prompt.contains("hangs: 2, crashes: 0"));
    for word in ["demo", "PRIVATE", "5.4.3.22", "exe", "private"] {
        assert!(!prompt.contains(word));
    }
    assert_eq!(h.mocks.ai.chat.requests().len(), 0);
    h.mocks
        .ai
        .chat
        .script(AIProvider::Ollama, vec![ScriptedTurn::text("One step")]);
    assert!(decide(&mut h, true));
    completed(&mut h);
    let requests = h.mocks.ai.chat.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].tools.len(), 0);
    assert_eq!(requests[0].messages.len(), 1);
    assert_eq!(requests[0].messages[0].content, prompt);
    h.shutdown(Duration::from_secs(2));
}

fn check_app_mark(h: &Harness) {
    let mark = wfdiag_native_issues::Timestamp::from_secs(501);
    let lead = |image: &str| wfdiag_native_issues::guidance::applications::MarkLead {
        at: mark,
        image: image.to_owned(),
        cpu: true,
        memory: false,
        gpu: false,
    };
    let clip = wfdiag_native_issues::guidance::RecordingNote {
        at: mark,
        summary: "PRIVATE".to_owned(),
        marks: vec![mark],
        nearby: vec![],
        windows: vec![],
        app_leads: vec![lead("demo.exe"), lead("other.exe")],
        pressure: None,
    };
    let observations = h
        .service
        .snapshot()
        .guidance
        .app_report(Some(&clip))
        .unwrap();
    assert_eq!(observations.marks.len(), 1);
    assert!(observations.marks[0].contains("CPU"));
}

#[test]
fn cloud_approval_cannot_follow_a_replaced_or_in_flight_scan() {
    let mut h = cloud();
    h.commit_scan();
    let ask = || AppCommand::ChatSend {
        prompt: "Explain my computer's scan".into(),
    };
    assert!(h.service.dispatch(ask()).is_accepted());
    assert!(h.service.snapshot().ai.review.is_some());
    assert!(
        h.service
            .dispatch(AppCommand::StartScan {
                kind: wfdiag_native_diagnostics::ScanKind::Full
            })
            .is_accepted()
    );
    assert!(!decide(&mut h, true), "the replacement has already begun");
    h.pump_until(
        |h, _| !h.service.snapshot().scan_busy() && h.service.snapshot().scan_overview.is_some(),
        "replacement",
    );
    assert!(h.service.dispatch(ask()).is_accepted());
    assert!(h.service.dispatch(AppCommand::RefreshIssues).is_accepted());
    assert!(!decide(&mut h, true), "the assessment is still pending");
    h.pump_briefly();
    assert_eq!(h.mocks.ai.chat.resolved().len(), 0);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_new_conversation_retires_even_an_ordinary_pending_review() {
    let mut h = cloud();
    h.commit_scan();
    assert!(
        h.service
            .dispatch(AppCommand::ChatSend {
                prompt: "Review this PC".into()
            })
            .is_accepted()
    );
    assert!(h.service.snapshot().ai.review.is_some());
    assert!(h.service.dispatch(AppCommand::ChatReset).is_accepted());
    assert!(!decide(&mut h, true));
    h.pump_briefly();
    assert_eq!(h.mocks.ai.chat.resolved().len(), 0);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn each_cancellation_also_retires_its_own_unapproved_work() {
    let mut h = cloud();
    h.commit_scan();
    for (begin, cancel) in [
        (
            AppCommand::ChatSend {
                prompt: "Review my PC".into(),
            },
            AppCommand::ChatCancel,
        ),
        (
            AppCommand::GenerateReport {
                force_refresh: true,
            },
            AppCommand::CancelReport,
        ),
        (AppCommand::GenerateFixPlan, AppCommand::CancelFixPlan),
        (
            AppCommand::PrioritizeIssues {
                force_refresh: true,
            },
            AppCommand::CancelAnalysis,
        ),
    ] {
        assert!(h.service.dispatch(begin).is_accepted());
        assert!(h.service.snapshot().ai.review.is_some());
        assert!(h.service.dispatch(cancel).is_accepted());
        assert!(h.service.snapshot().ai.review.is_none());
        assert!(!decide(&mut h, true));
    }
    assert_eq!(h.mocks.ai.chat.requests().len(), 0);
    assert_eq!(h.mocks.ai.report.chat.requests().len(), 0);
    assert_eq!(h.mocks.ai.fix_plan.requests(), 0);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_remote_probed_endpoint_needs_review_even_without_an_override() {
    for (expected, probes) in [
        (
            AIProvider::FoundryLocal,
            ProviderProbeSnapshot {
                foundry_endpoint: Some("https://example.invalid".into()),
                ..Default::default()
            },
        ),
        (
            AIProvider::Ollama,
            ProviderProbeSnapshot {
                ollama_endpoint: Some("http://localhost:11434".into()),
                ollama_remote: true,
                ..Default::default()
            },
        ),
        (
            AIProvider::Ollama,
            ProviderProbeSnapshot {
                ollama_endpoint: Some("https://example.invalid".into()),
                ..Default::default()
            },
        ),
    ] {
        let ports = ai_mocks();
        ports.provider_backend.set_probes(probes);
        let mut h = start_with(
            "remote_server",
            ports,
            wfdiag_app::AppConfig::with_interactive_ai_review,
        );
        h.service.dispatch(AppCommand::Start {
            startup_scan: false,
        });
        h.service.dispatch(AppCommand::RequestProviderStatus);
        h.pump_until(
            |h, _| {
                h.service.snapshot().provider_status.is_some()
                    && !h.service.snapshot().settings_loading
                    && h.service.snapshot().system_info.is_some()
            },
            "provider",
        );
        h.commit_scan();
        assert!(
            h.service
                .dispatch(AppCommand::ChatSend {
                    prompt: "Check my computer".into()
                })
                .is_accepted()
        );
        let request = h.service.snapshot().ai.review.as_ref().unwrap();
        assert_eq!(request.provider, expected);
        assert!(request.destination.contains("Remote server or cloud model"));
        assert!(request.disclosure.contains("outside this PC"));
        assert!(decide(&mut h, false));
        assert_eq!(h.mocks.ai.chat.resolved().len(), 0);
        h.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn reading_a_built_in_answer_and_declining_ai_preserves_the_existing_cloud_chat() {
    let mut h = cloud();
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::OpenAI,
        vec![
            ScriptedTurn::text("First private answer"),
            ScriptedTurn::text("Second answer"),
        ],
    );
    assert!(
        h.service
            .dispatch(AppCommand::ChatSend {
                prompt: "Earlier private question".into()
            })
            .is_accepted()
    );
    assert!(decide(&mut h, true));
    completed(&mut h);
    let current = h.service.snapshot().guidance.current.clone().unwrap();
    let answer = current.local_explanation(true);
    assert!(answer.contains("Low Disk Space"));
    assert!(!answer.contains("Earlier private question"));
    assert!(h.service.snapshot().ai.review.is_none());
    assert_eq!(h.mocks.ai.chat.resolved(), [AIProvider::OpenAI]);
    assert!(
        h.service
            .dispatch(AppCommand::PrepareCaseHelp { beginner: true })
            .is_accepted()
    );
    let review = h.service.snapshot().ai.review.as_ref().unwrap();
    assert!(review.destination.contains("Cloud service"));
    assert!(review.model.is_some());
    let prompt = review.prompt.as_ref().unwrap();
    assert_ne!(&answer, prompt);
    assert!(!prompt.contains("Earlier private question") && !prompt.contains("PrivateHostName"));
    assert!(decide(&mut h, false));
    assert_eq!(h.service.snapshot().ai.chat.text, "First private answer");
    assert!(!h.service.snapshot().ai.summary_only);
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    assert!(
        h.service
            .dispatch(AppCommand::ChatSend {
                prompt: "Continue".into()
            })
            .is_accepted()
    );
    assert!(decide(&mut h, true));
    completed(&mut h);
    let requests = h.mocks.ai.chat.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| m.content == "Earlier private question")
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_changed_auto_route_refuses_case_help_without_resetting_chat() {
    let mut h = cloud();
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::OpenAI,
        vec![ScriptedTurn::text("First private answer")],
    );
    assert!(
        h.service
            .dispatch(AppCommand::ChatSend {
                prompt: "Earlier private question".into()
            })
            .is_accepted()
    );
    assert!(decide(&mut h, true));
    completed(&mut h);
    assert!(
        h.service
            .dispatch(AppCommand::PrepareCaseHelp { beginner: true })
            .is_accepted()
    );
    assert_eq!(
        h.service.snapshot().ai.review.as_ref().unwrap().provider,
        AIProvider::OpenAI
    );

    // The original model is still available but Auto would now choose a
    // different one. A declined or stale review must preserve the conversation.
    h.mocks.provider_backend.set_probes(ProviderProbeSnapshot {
        openai_available: true,
        ollama_endpoint: Some("http://127.0.0.1:11434".into()),
        ..ProviderProbeSnapshot::default()
    });
    assert!(
        h.service
            .dispatch(AppCommand::RequestProviderStatus)
            .is_accepted()
    );
    h.pump_until(
        |h, _| {
            h.service
                .snapshot()
                .provider_status
                .as_ref()
                .is_some_and(|status| status.active_provider == AIProvider::Ollama)
        },
        "new local provider",
    );
    assert!(!decide(&mut h, true));
    assert_eq!(h.service.snapshot().ai.chat.text, "First private answer");
    assert!(!h.service.snapshot().ai.summary_only);
    let events = h.pump_briefly();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::Chat(ChatEvent::SessionReset)))
    );
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    h.shutdown(Duration::from_secs(2));
}
