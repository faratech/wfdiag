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
            ScriptedTurn::text("Fresh conversation"),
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
    assert!(
        view.source.is_none(),
        "reviewed questions must not promise additional scan context"
    );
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
    let system = requests[1].system.as_deref().unwrap();
    assert!(system.contains("reviewed summary"));
    assert!(!system.contains("No scan evidence"));
    assert!(!system.contains("request_full_scan"));
    for forbidden in ["PRIVATE NOTES", "SECRET", "TEST-PC", "Computer name:"] {
        assert!(!format!("{:?}", requests[1]).contains(forbidden));
    }
    h.service.dispatch(AppCommand::ChatSend {
        prompt: "What comes next?".into(),
    });
    completed(&mut h);
    let follow = &h.mocks.ai.chat.requests()[2];
    assert!(follow.tools.is_empty());
    assert_eq!(follow.system.as_deref(), Some(system));
    assert_eq!(follow.messages[0].content, prompt);
    assert_eq!(follow.messages.last().unwrap().content, "What comes next?");
    h.service.dispatch(AppCommand::ChatReset);
    assert!(!h.service.snapshot().ai.summary_only);
    h.service.dispatch(AppCommand::ChatSend {
        prompt: "Hello again".into(),
    });
    completed(&mut h);
    let fresh = &h.mocks.ai.chat.requests()[3];
    assert_ne!(fresh.system.as_deref(), Some(system));
    assert_eq!(fresh.messages.len(), 1);
    assert_eq!(fresh.messages[0].content, "Hello again");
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
        if review.case_help {
            assert!(review.source.is_none());
        } else {
            let source = h.service.scan_source().unwrap();
            assert_eq!(review.source, Some(source));
            assert_eq!(source.results, h.service.snapshot().scan.results.len());
            assert_eq!(Some(source.scanned), h.service.snapshot().scan.captured_at);
        }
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
    let system = requests[0].system.as_deref().unwrap();
    assert!(system.contains("reviewed summary"));
    assert!(!system.contains("No scan evidence"));
    assert!(!prompt.contains("WFDiag scan summary"));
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
        assert_eq!(h.service.remote_local_servers(), [expected]);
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

#[test]
fn a_reviewed_scan_is_evidence_even_when_no_raw_scan_is_shared() {
    let mut h = cloud();
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::OpenAI,
        vec![
            ScriptedTurn::text("A finding"),
            ScriptedTurn::text("Follow-up"),
        ],
    );
    assert!(
        h.service
            .dispatch(AppCommand::PrepareCaseHelp { beginner: true })
            .is_accepted()
    );
    let question = h
        .service
        .snapshot()
        .ai
        .review
        .as_ref()
        .unwrap()
        .prompt
        .clone()
        .unwrap();
    assert!(decide(&mut h, true));
    completed(&mut h);
    let requests = h.mocks.ai.chat.requests();
    assert_eq!(h.service.snapshot().ai.chat.text, "A finding");
    let first = &requests[0];
    assert_eq!(first.messages[0].content, question);
    assert!(first.tools.is_empty());
    let system = first.system.as_deref().unwrap();
    assert!(
        !system.contains("No scan evidence is available"),
        "The system denied the scan described by the user message"
    );
    assert!(system.contains("reviewed summary"));
    assert!(system.contains("read-only"));
    assert!(!system.contains("Would you like me to run the Full Scan?"));
    assert!(question.contains("Low Disk Space"));
    assert!(question.contains("1.0% free"), "{question}");
    assert!(question.contains("1 B free of 100 B"));
    assert!(question.contains("Storage"));
    assert!(!question.contains("unassessed"));
    assert!(!question.contains("C:") && !question.contains("Recycle Bin"));
    assert!(!question.contains("Explain the risks and a recovery option"));
    assert!(!format!("{first:?}").contains("PrivateHostName"));
    assert!(
        h.service
            .dispatch(AppCommand::ChatSend {
                prompt: "What should I do first?".into()
            })
            .is_accepted()
    );
    assert!(decide(&mut h, true));
    completed(&mut h);
    let requests = h.mocks.ai.chat.requests();
    let follow = &requests[1];
    assert!(follow.tools.is_empty());
    assert_eq!(follow.system.as_deref(), Some(system));
    assert!(follow.messages.iter().any(|row| row.content == question));
    assert!(!format!("{follow:?}").contains("PrivateHostName"));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn revised_measurements_require_a_new_review_and_replace_the_previous_summary() {
    let mut h = cloud();
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::OpenAI,
        vec![
            ScriptedTurn::text("First answer"),
            ScriptedTurn::text("New answer"),
        ],
    );
    let review = |h: &mut Harness| {
        assert!(
            h.service
                .dispatch(AppCommand::PrepareCaseHelp { beginner: false })
                .is_accepted()
        );
        let view = h.service.snapshot().ai.review.as_ref().unwrap();
        assert!(view.disclosure.contains("measurements"));
        view.prompt.clone().unwrap()
    };
    let old = review(&mut h);
    assert!(old.contains("1.0% free"));
    assert!(old.contains("tasks collected") || old.contains("task collected"));
    assert!(decide(&mut h, true));
    completed(&mut h);
    assert_eq!(old, review(&mut h));
    h.mocks.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"D:","FreeSpace":7,"Size":100,"VolumeName":"PRIVATE"}]"#),
    );
    h.commit_scan();
    assert!(!decide(&mut h, true));
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    let new = review(&mut h);
    assert!(new.contains("7.0% free"));
    assert!(!new.contains("PRIVATE") && !new.contains("D:"));
    assert!(decide(&mut h, true));
    completed(&mut h);
    let requests = h.mocks.ai.chat.requests();
    assert_eq!(requests[1].messages.len(), 1);
    assert_eq!(requests[1].messages[0].content, new);
    assert!(!requests[1].messages[0].content.contains("1.0% free"));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_reviewed_answer_cannot_stream_or_replay_a_scan_denial_or_deletion_advice() {
    let mut h = cloud();
    h.commit_scan();
    let hold = h.mocks.ai.chat.hold();
    let answer = "The scan found low space. Check the measured items on that volume.";
    let drafts = [
        "I can’t tell what’s affecting your PC because no scan results were provided.",
        "You can safely delete these files to get some space back.",
    ];
    let mut script = Vec::new();
    for draft in drafts {
        // Enough individual chunks to fill the transport queue and force a
        // normal UI flush before the decisive sentence has even arrived.
        let mut broken = ScriptedTurn::text(&"DISCARDED ".repeat(300));
        broken.deltas.extend(draft.chars().map(|c| c.to_string()));
        script.extend([broken, ScriptedTurn::text(answer)]);
    }
    h.mocks.ai.chat.script(AIProvider::OpenAI, script);
    for (i, beginner) in [true, false].into_iter().enumerate() {
        assert!(
            h.service
                .dispatch(AppCommand::PrepareCaseHelp { beginner })
                .is_accepted()
        );
        assert!(decide(&mut h, true));
        if i == 0 {
            let mut events = h.pump_until(
                |h, _| !h.mocks.ai.chat.requests().is_empty(),
                "reviewed transport",
            );
            events.extend(h.pump_briefly());
            assert_eq!(h.service.snapshot().ai.chat.text, "");
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, AppEvent::Chat(ChatEvent::Delta { .. })))
            );
            hold.cancel();
        }
        let events = h.pump_for("checked answer", |e| {
            matches!(e, AppEvent::Chat(ChatEvent::Done { .. }))
        });
        let shown = h.service.snapshot().ai.chat.text.clone();
        let text: String = events
            .iter()
            .filter_map(|e| match e {
                AppEvent::Chat(ChatEvent::Delta { text }) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, shown);
        assert!(shown.contains("Built-in WFDiag assessment"));
        assert!(shown.contains("1.0% free") && shown.contains("Storage"));
        assert!(!shown.contains("DISCARDED") && !shown.contains("PrivateHostName"));
        assert!(
            h.service
                .dispatch(AppCommand::ChatSend {
                    prompt: "What does that mean?".into()
                })
                .is_accepted()
        );
        assert!(decide(&mut h, true));
        completed(&mut h);
        assert_eq!(h.service.snapshot().ai.chat.text, answer);
        let requests = h.mocks.ai.chat.requests();
        let initial = &requests[2 * i];
        let follow = &requests[2 * i + 1];
        assert!(!format!("{initial:?}").contains("Built-in WFDiag assessment"));
        assert_eq!(follow.messages[1].content, shown);
        for excluded in [
            "PrivateHostName",
            "DISCARDED",
            "no scan results",
            "safely delete",
        ] {
            assert!(!format!("{follow:?}").contains(excluded));
        }
        assert!(initial.tools.is_empty() && follow.tools.is_empty());
    }
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn cancelling_a_reviewed_explanation_keeps_the_unchecked_draft_private() {
    let mut h = cloud();
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::OpenAI,
        vec![ScriptedTurn::text(&"DRAFT ".repeat(350))],
    );
    let _hold = h.mocks.ai.chat.hold();
    assert!(
        h.service
            .dispatch(AppCommand::PrepareCaseHelp { beginner: true })
            .is_accepted()
    );
    assert!(decide(&mut h, true));
    let mut events = h.pump_until(
        |h, _| !h.mocks.ai.chat.requests().is_empty(),
        "reviewed draft",
    );
    events.extend(h.pump_briefly());
    assert!(h.service.dispatch(AppCommand::ChatCancel).is_accepted());
    events.extend(h.pump_for("cancelled", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Cancelled))
    }));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::Chat(ChatEvent::Delta { .. })))
    );
    assert_eq!(h.service.snapshot().ai.chat.text, "");
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_provider_refusal_is_not_replaced_with_an_assessment() {
    let mut h = cloud();
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::OpenAI,
        vec![ScriptedTurn::refusal("No scan results were provided.")],
    );
    assert!(
        h.service
            .dispatch(AppCommand::PrepareCaseHelp { beginner: true })
            .is_accepted()
    );
    assert!(decide(&mut h, true));
    let events = h.pump_for("provider refusal", |event| {
        matches!(
            event,
            AppEvent::Chat(ChatEvent::Failed { refused: true, .. })
        )
    });
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::Chat(ChatEvent::Delta { .. })))
    );
    let chat = &h.service.snapshot().ai.chat;
    assert_eq!(chat.text, "");
    assert_eq!(chat.finish_reason.as_deref(), Some("refusal"));
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    h.shutdown(Duration::from_secs(2));
}

fn destination(provider: AIProvider, endpoint: &str, settings: Option<Vec<u8>>) -> Harness {
    let ports = ai_mocks();
    if let Some(doc) = settings {
        ports.settings_storage.seed(doc);
    }
    let mut probes = ProviderProbeSnapshot::default();
    match provider {
        AIProvider::FoundryLocal => probes.foundry_endpoint = Some(endpoint.to_string()),
        AIProvider::CustomOpenAI => probes.custom_endpoint = Some(endpoint.to_string()),
        _ => panic!("unexpected test provider"),
    }
    ports.provider_backend.set_probes(probes);
    let mut h = start_with(
        "sharing_destination",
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
                .is_some_and(|p| p.active_provider == provider)
                && !s.settings_loading
                && s.system_info.is_some()
        },
        "selected endpoint",
    );
    h
}

fn question(h: &mut Harness) {
    let result = h.service.dispatch(AppCommand::ChatSend {
        prompt: "Define a solid state drive.".into(),
    });
    assert!(result.is_accepted(), "{result:?}");
}

fn answer_sharing(h: &mut Harness, accepted: bool, remember: bool) -> AppCommand {
    let ticket = h.service.snapshot().ai.review.as_ref().unwrap().ticket;
    let cmd = AppCommand::RespondAiReview {
        ticket,
        accepted,
        remember,
    };
    let outcome = h.service.dispatch(cmd.clone());
    assert!(outcome.is_accepted(), "{outcome:?}");
    cmd
}

fn saved_choice(h: &mut Harness) -> Vec<u8> {
    h.pump_until(
        |h, _| {
            matches!(
                h.service.snapshot().settings.ai_sharing,
                wfdiag_native_settings::AiSharing::Remembered { .. }
            )
        },
        "remembered preference",
    );
    h.mocks.settings_storage.document().unwrap()
}

#[test]
fn only_the_reviewed_provider_and_destination_are_remembered_across_restarts() {
    const FIRST: &str = "https://test.invalid:8241/tenant-a?token=private";
    let mut h = destination(AIProvider::CustomOpenAI, FIRST, None);
    h.mocks
        .ai
        .chat
        .script(AIProvider::CustomOpenAI, vec![ScriptedTurn::text("First")]);
    question(&mut h);
    let review = h.service.snapshot().ai.review.as_ref().unwrap();
    assert_eq!(review.origin.as_deref(), Some("https://test.invalid:8241"));
    assert!(!format!("{review:?}").contains("token="));
    assert!(!review.remember_next);
    answer_sharing(&mut h, true, true);
    completed(&mut h);
    let bytes = saved_choice(&mut h);
    assert!(!String::from_utf8_lossy(&bytes).contains("tenant-a"));
    assert!(!String::from_utf8_lossy(&bytes).contains("private"));
    h.shutdown(Duration::from_secs(2));

    let mut restored = destination(AIProvider::CustomOpenAI, FIRST, Some(bytes.clone()));
    restored.mocks.ai.chat.script(
        AIProvider::CustomOpenAI,
        vec![ScriptedTurn::text("Restored")],
    );
    question(&mut restored);
    assert!(restored.service.snapshot().ai.review.is_none());
    completed(&mut restored);
    assert_eq!(restored.mocks.ai.chat.requests().len(), 1);
    restored.shutdown(Duration::from_secs(2));

    for (provider, endpoint) in [
        (
            AIProvider::CustomOpenAI,
            "https://test.invalid:8241/tenant-b?token=private",
        ),
        (
            AIProvider::CustomOpenAI,
            "https://test.invalid:8242/tenant-a?token=private",
        ),
        (
            AIProvider::CustomOpenAI,
            "https://test.invalid:8241/tenant-a?token=new",
        ),
        (AIProvider::FoundryLocal, FIRST),
    ] {
        let mut h = destination(provider, endpoint, Some(bytes.clone()));
        question(&mut h);
        let view = h.service.snapshot().ai.review.as_ref().unwrap();
        assert!(!view.remember_next);
        answer_sharing(&mut h, false, true);
        assert!(h.mocks.ai.chat.requests().is_empty());
        assert_eq!(h.mocks.settings_storage.document().unwrap(), bytes);
        h.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn dismissal_and_stale_dialog_callbacks_cannot_remember_or_send() {
    use wfdiag_native_settings::AiSharing;
    let mut h = cloud();
    h.mocks
        .ai
        .chat
        .script(AIProvider::OpenAI, vec![ScriptedTurn::text("Once")]);
    question(&mut h);
    let stale = answer_sharing(&mut h, false, true);
    question(&mut h);
    let AppCommand::RespondAiReview { ticket, .. } = stale else {
        unreachable!()
    };
    assert!(
        !h.service
            .dispatch(AppCommand::RespondAiReview {
                ticket,
                accepted: true,
                remember: true,
            })
            .is_accepted()
    );
    assert!(h.service.snapshot().ai.review.is_some());
    assert!(h.mocks.ai.chat.requests().is_empty());
    let once = answer_sharing(&mut h, true, false);
    completed(&mut h);
    assert_eq!(h.service.snapshot().settings.ai_sharing, AiSharing::Ask);
    question(&mut h);
    assert!(!h.service.dispatch(once).is_accepted());
    answer_sharing(&mut h, false, true);
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    assert_eq!(h.service.snapshot().settings.ai_sharing, AiSharing::Ask);
    h.shutdown(Duration::from_secs(2));
}

fn sharing_preference(h: &mut Harness, value: &wfdiag_native_settings::AiSharing) {
    let update = wfdiag_native_settings::SettingsUpdate::AiSharing(value.clone());
    assert!(
        h.service
            .dispatch(AppCommand::UpdateSetting(update))
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().settings.ai_sharing == *value,
        "saved choice",
    );
}

#[test]
fn toggling_on_requires_a_destination_review_and_toggling_off_forgets_it() {
    use wfdiag_native_settings::AiSharing;
    let mut h = cloud();
    h.mocks.ai.chat.script(
        AIProvider::OpenAI,
        vec![ScriptedTurn::text("Once"), ScriptedTurn::text("Remembered")],
    );
    sharing_preference(&mut h, &AiSharing::RememberNext);
    question(&mut h);
    assert!(
        h.service
            .snapshot()
            .ai
            .review
            .as_ref()
            .unwrap()
            .remember_next
    );
    answer_sharing(&mut h, true, false);
    completed(&mut h);
    h.pump_until(
        |h, _| h.service.snapshot().settings.ai_sharing == AiSharing::Ask,
        "unchecked",
    );
    question(&mut h);
    answer_sharing(&mut h, true, true);
    completed(&mut h);
    saved_choice(&mut h);
    assert_eq!(
        h.service.snapshot().settings.cloud_fallback_policy,
        wfdiag_native_settings::CloudFallbackPolicy::Ask
    );
    sharing_preference(&mut h, &AiSharing::Ask);
    question(&mut h);
    answer_sharing(&mut h, false, false);
    assert_eq!(h.mocks.ai.chat.requests().len(), 2);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn remembered_summary_still_discards_the_old_conversation_and_forbids_tools() {
    let mut h = cloud();
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::OpenAI,
        vec![
            ScriptedTurn::text("Old SECRET response"),
            ScriptedTurn::text("Limited"),
        ],
    );
    question(&mut h);
    answer_sharing(&mut h, true, true);
    completed(&mut h);
    saved_choice(&mut h);
    assert!(
        h.service
            .dispatch(AppCommand::PrepareCaseHelp { beginner: true })
            .is_accepted()
    );
    assert!(h.service.snapshot().ai.review.is_none());
    let events = h.pump_for("summary", |e| {
        matches!(e, AppEvent::Chat(ChatEvent::Done { .. }))
    });
    assert!(events.iter().any(|e|matches!(e,AppEvent::Chat(ChatEvent::SummaryConversation{question}) if question.contains("everyday language"))));
    let req = &h.mocks.ai.chat.requests()[1];
    assert!(req.tools.is_empty());
    assert_eq!(req.messages.len(), 1);
    assert!(!format!("{req:?}").contains("SECRET"));
    assert!(h.service.snapshot().ai.summary_only);
    assert!(
        !h.service
            .dispatch(AppCommand::PrepareWorkflow {
                prompt: "Run a Full Scan".into()
            })
            .is_accepted()
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn full_scan_approval_is_independent_from_sharing_the_new_evidence() {
    for remember in [false, true] {
        let mut h = cloud();
        h.commit_scan();
        let saved = h.service.snapshot().scan.session_id.clone();
        h.mocks.ai.chat.script(
            AIProvider::OpenAI,
            vec![
                ScriptedTurn::tool(
                    "1",
                    "request_full_scan",
                    serde_json::json!({"reason":"Missing event context"}),
                ),
                ScriptedTurn::text("May I request a Full Scan?"),
                ScriptedTurn::text("Answer based on the new results."),
            ],
        );
        let question = "Why did my PC shut down unexpectedly?";
        assert!(
            h.service
                .dispatch(AppCommand::ChatSend {
                    prompt: question.into()
                })
                .is_accepted()
        );
        answer_sharing(&mut h, true, remember);
        completed(&mut h);
        if remember {
            saved_choice(&mut h);
        }
        assert!(h.service.snapshot().ai.chat.full_scan_request.is_some());
        assert_eq!(h.service.snapshot().scan.session_id, saved);
        assert_eq!(h.mocks.ai.chat.requests().len(), 2);
        assert!(
            h.service
                .dispatch(AppCommand::ChatSend {
                    prompt: "Yes".into()
                })
                .is_accepted()
        );
        if !remember {
            h.pump_until(
                |h, _| h.service.snapshot().ai.review.is_some(),
                "new evidence disclosure",
            );
            let new = h.service.snapshot().ai.review.as_ref().unwrap();
            assert_eq!(new.prompt.as_deref(), Some(question));
            assert!(new.source.is_some());
            assert_ne!(h.service.snapshot().scan.session_id, saved);
            assert_eq!(h.mocks.ai.chat.requests().len(), 2);
            answer_sharing(&mut h, true, false);
        }
        completed(&mut h);
        let requests = h.mocks.ai.chat.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[2].messages.len(), 1);
        assert_eq!(requests[2].messages[0].content, question);
        assert!(!h.service.snapshot().scan_busy());
        assert!(h.service.snapshot().ai.chat.full_scan_request.is_none());
        h.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn a_remembered_cloud_never_silently_grants_local_to_cloud_fallback() {
    let mut initial = cloud();
    initial
        .mocks
        .ai
        .chat
        .script(AIProvider::OpenAI, vec![ScriptedTurn::text("Hi")]);
    question(&mut initial);
    answer_sharing(&mut initial, true, true);
    completed(&mut initial);
    let bytes = saved_choice(&mut initial);
    initial.shutdown(Duration::from_secs(2));
    let ports = ai_mocks();
    ports.settings_storage.seed(bytes);
    let mut h = start_with(
        "remember_fallback",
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
                .is_some_and(|p| p.active_provider == AIProvider::Ollama)
                && !s.settings_loading
                && s.system_info.is_some()
        },
        "auto local",
    );
    h.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![ScriptedTurn::failure("local unavailable")],
    );
    question(&mut h);
    h.pump_until(
        |h, _| h.service.snapshot().ai.chat.cloud_fallback.is_some(),
        "separate fallback decision",
    );
    assert_eq!(h.mocks.ai.chat.resolved(), [AIProvider::Ollama]);
    h.service.dispatch(AppCommand::ChatCancel);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn remembering_a_plan_does_not_share_prior_chat_or_approve_a_scan() {
    let mut h = cloud();
    h.mocks.ai.chat.script(
        AIProvider::OpenAI,
        vec![
            ScriptedTurn::text("Old private chat"),
            ScriptedTurn::plan(&["Scan Full scan"]),
        ],
    );
    question(&mut h);
    answer_sharing(&mut h, true, true);
    completed(&mut h);
    saved_choice(&mut h);
    assert!(
        h.service
            .dispatch(AppCommand::PrepareWorkflow {
                prompt: "Please prepare a plan for a full scan.".into()
            })
            .is_accepted()
    );
    assert!(h.service.snapshot().ai.review.is_none());
    completed(&mut h);
    let plan = h.service.snapshot().ai.workflow.as_ref().unwrap();
    assert_eq!(plan.phase, wfdiag_app::domain::workflow::Phase::Review);
    assert_eq!(h.mocks.executor.executed().len(), 0);
    let requests = h.mocks.ai.chat.requests();
    assert_eq!(requests[1].messages.len(), 1);
    assert!(requests[1].tools.is_empty());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_send_refused_after_review_says_why() {
    let mut h = cloud();
    h.commit_scan();
    assert!(
        h.service
            .dispatch(AppCommand::ChatSend {
                prompt: "Why is it slow?".into()
            })
            .is_accepted()
    );
    assert!(h.service.snapshot().ai.review.is_some());
    // The provider status is being read again, so the review is out of date.
    h.service.dispatch(AppCommand::RequestProviderStatus);
    assert!(!decide(&mut h, true));
    let events = h.pump_for("the refusal", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Failed { message, refused: false })
            if message.contains("Review the request again"))
    });
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::Chat(ChatEvent::Cancelled)))
    );
    assert_eq!(h.mocks.ai.chat.requests().len(), 0);
    h.shutdown(Duration::from_secs(2));
}
