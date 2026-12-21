//! A provider may propose a Full Scan. Only the current user's answer can
//! start it, and the follow-up must use that scan's newly committed evidence.
mod support;
use std::time::Duration;
use support::{Harness, boot_ai};
use wfdiag_app::{AppCommand, AppEvent, ChatEvent, ports::mock_ai::ScriptedTurn};
use wfdiag_native_ai_provider::AIProvider;

const QUESTION: &str = "Why did my PC shut down unexpectedly?";
const OFFER: &str = "A Full Scan could provide the missing event and system context to help investigate the shutdown; the quick scan doesn’t identify its cause.\n\nWould you like me to run the Full Scan?";

fn send(h: &mut Harness, text: &str) {
    let result = h.service.dispatch(AppCommand::ChatSend {
        prompt: text.to_owned(),
    });
    assert!(result.is_accepted(), "{result:?}");
}

fn done(h: &mut Harness) -> Vec<AppEvent> {
    h.pump_for("completed chat turn", |e| {
        matches!(e, AppEvent::Chat(ChatEvent::Done { .. }))
    })
}

#[test]
fn shutdown_question_yields_one_offer_before_any_scan_runs() {
    let mut h = boot_ai("shutdown_offer");
    h.commit_scan();
    let evidence = h.service.snapshot().scan.session_id.clone().unwrap();
    let tasks = h.mocks.executor.executed();
    h.mocks
        .ai
        .chat
        .script(AIProvider::Ollama, vec![ScriptedTurn::text(OFFER)]);
    send(&mut h, QUESTION);
    let events = done(&mut h);
    assert_eq!(h.mocks.executor.executed(), tasks);
    assert_eq!(events.iter().filter(|event|matches!(event,AppEvent::Chat(ChatEvent::FullScanRequested{source_scan_id,reason}) if *source_scan_id==evidence && reason.contains("event and system context"))).count(),1,
        "The shutdown offer was only displayed as text instead of becoming a decision");
    assert!(h.service.snapshot().ai.chat.full_scan_request.is_some());
    h.shutdown(Duration::from_secs(2));
}

/// A provider without tools (Claude Code, Codex, a local model) gets the
/// offer whether it words it exactly, answers first and then offers, or only
/// says it cannot start a scan; an answer that never brings up a Full Scan
/// gets none.
#[test]
fn a_toolless_provider_that_brings_up_a_full_scan_gets_the_app_offer() {
    let cases: [(&str, &str, Option<&str>); 3] = [
        (
            "answer_then_offer",
            "Power was lost without a crash record.\n\nA Full Scan could provide the drivers loaded at shutdown.\n\nWould you like me to run the Full Scan?",
            Some("drivers loaded at shutdown"),
        ),
        (
            "cannot_start",
            "I can't start the Full Scan from this chat, and no Full Scan results are present.",
            Some("scan so far covered"),
        ),
        (
            "no_mention",
            "Power was lost without a crash record, so no driver is implicated.",
            None,
        ),
    ];
    for (name, reply, expected) in cases {
        let mut h = boot_ai(&format!("toolless_{name}"));
        h.commit_scan();
        let evidence = h.service.snapshot().scan.session_id.clone().unwrap();
        h.mocks
            .ai
            .chat
            .script(AIProvider::Ollama, vec![ScriptedTurn::text(reply)]);
        send(&mut h, QUESTION);
        let events = done(&mut h);
        let offered: Vec<&String> = events
            .iter()
            .filter_map(|event| match event {
                AppEvent::Chat(ChatEvent::FullScanRequested {
                    source_scan_id,
                    reason,
                }) if *source_scan_id == evidence => Some(reason),
                _ => None,
            })
            .collect();
        if let Some(part) = expected {
            assert_eq!(offered.len(), 1, "{name}: {offered:?}");
            assert!(offered[0].contains(part), "{name}: {}", offered[0]);
            assert!(h.service.snapshot().ai.chat.full_scan_request.is_some());
        } else {
            assert!(offered.is_empty(), "{name}: {offered:?}");
            assert!(h.service.snapshot().ai.chat.full_scan_request.is_none());
        }
        h.shutdown(Duration::from_secs(2));
    }
}

fn offer(h: &mut Harness, prompt: &str) -> wfdiag_app::FullScanRequest {
    h.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![
            ScriptedTurn::text(OFFER),
            ScriptedTurn::text("The full assessment is ready."),
        ],
    );
    send(h, prompt);
    done(h);
    h.service
        .snapshot()
        .ai
        .chat
        .full_scan_request
        .clone()
        .expect("one offer")
}

#[test]
fn yes_is_local_and_resumes_the_original_question_on_new_full_evidence() {
    use wfdiag_native_diagnostics::ScanKind;
    let mut h = boot_ai("full_scan_yes");
    h.commit_scan();
    let request = offer(&mut h, QUESTION);
    let held = h.mocks.executor.hold("os_info");
    send(&mut h, "Yes");
    assert!(h.service.snapshot().scan_busy());
    assert!(h.service.snapshot().ai.chat.full_scan_request.is_none());
    assert!(
        !h.service
            .dispatch(AppCommand::AnswerFullScan {
                request: request.clone(),
                approve: true
            })
            .is_accepted()
    );
    h.pump_until(
        |_, _| held.try_recv().is_ok(),
        "the real full scan to reach the executor",
    );
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    h.mocks.executor.release();
    done(&mut h);
    let current = h.service.snapshot();
    assert_eq!(current.scan.scan_kind, Some(ScanKind::Full));
    assert_ne!(
        current.scan.session_id.as_ref(),
        Some(&request.source_scan_id)
    );
    assert!(current.ai.chat.full_scan_request.is_none());
    assert_eq!(current.ai.chat.text, "The full assessment is ready.");
    let requests = h.mocks.ai.chat.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .system
            .as_deref()
            .unwrap()
            .contains("SCAN_SCOPE kind=full")
    );
    assert_eq!(requests[1].messages.last().unwrap().content, QUESTION);
    assert!(!requests[1].messages.iter().any(|m| m.content == "Yes"));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn no_dismisses_and_neither_old_buttons_nor_ambiguous_words_count() {
    let mut h = boot_ai("full_scan_no");
    h.commit_scan();
    let before = h.mocks.executor.executed();
    let first = offer(&mut h, QUESTION);
    assert!(
        !h.service
            .dispatch(AppCommand::ChatSend {
                prompt: "yes, but not yet".into()
            })
            .is_accepted()
    );
    assert!(h.service.snapshot().ai.chat.full_scan_request.is_some());
    send(&mut h, "No");
    assert!(h.service.snapshot().ai.chat.full_scan_request.is_none());
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    let second = offer(&mut h, QUESTION);
    assert_ne!(first, second);
    assert!(
        !h.service
            .dispatch(AppCommand::AnswerFullScan {
                request: first,
                approve: true
            })
            .is_accepted()
    );
    assert_eq!(
        h.service.snapshot().ai.chat.full_scan_request.as_ref(),
        Some(&second)
    );
    assert!(h.service.dispatch(AppCommand::ChatReset).is_accepted());
    assert!(
        !h.service
            .dispatch(AppCommand::AnswerFullScan {
                request: second,
                approve: true
            })
            .is_accepted()
    );
    assert_eq!(h.mocks.executor.executed(), before);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn cancelled_full_scan_never_resubmits_a_question_even_when_a_quick_scan_was_optional() {
    let mut h = boot_ai("full_scan_stop");
    h.commit_scan();
    let request = offer(&mut h, "What does an unexpected shutdown mean?");
    let held = h.mocks.executor.hold("os_info");
    assert!(
        h.service
            .dispatch(AppCommand::AnswerFullScan {
                request,
                approve: true
            })
            .is_accepted()
    );
    h.pump_until(|_, _| held.try_recv().is_ok(), "held scan");
    assert!(h.service.dispatch(AppCommand::CancelScan).is_accepted());
    h.mocks.executor.release();
    h.pump_for("discard continuation", |ev| {
        matches!(ev, AppEvent::Chat(ChatEvent::Cancelled))
    });
    h.pump_briefly();
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    assert!(h.service.snapshot().ai.pending_intent.is_none());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_recheck_with_the_same_session_id_invalidates_the_offer() {
    use wfdiag_app::ScanEvent;
    let mut h = boot_ai("full_scan_rechecked");
    h.commit_scan();
    let request = offer(&mut h, QUESTION);
    assert!(
        h.service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec!["os_info".into()]
            })
            .is_accepted()
    );
    assert!(h.service.snapshot().ai.chat.full_scan_request.is_none());
    h.pump_for("recheck", |ev| {
        matches!(ev, AppEvent::Scan(ScanEvent::TargetedCommitted { .. }))
    });
    assert_eq!(
        h.service.snapshot().scan.session_id.as_ref(),
        Some(&request.source_scan_id)
    );
    assert!(
        !h.service
            .dispatch(AppCommand::AnswerFullScan {
                request,
                approve: true
            })
            .is_accepted()
    );
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_repeated_offer_after_success_is_replaced_with_measured_results_and_never_replayed() {
    let mut h = boot_ai("full_scan_loop");
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![
            ScriptedTurn::text(OFFER),
            ScriptedTurn::text(OFFER),
            ScriptedTurn::text("Follow-up"),
        ],
    );
    send(&mut h, QUESTION);
    done(&mut h);
    send(&mut h, "Yes, please.");
    let events = done(&mut h);
    let chat = &h.service.snapshot().ai.chat;
    assert!(chat.full_scan_request.is_none());
    assert!(
        chat.text.contains("WFDiag completed the Full Scan"),
        "{}",
        chat.text
    );
    assert!(chat.text.contains("3 of 3"));
    assert!(!chat.text.contains("Would you like"));
    assert!(!events.iter().any(
        |e| matches!(e,AppEvent::Chat(ChatEvent::Delta{text}) if text.contains("Would you like"))
    ));
    send(&mut h, "What tests returned data?");
    done(&mut h);
    let requests = h.mocks.ai.chat.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1].messages.len(), 1);
    assert_eq!(requests[1].messages[0].content, QUESTION);
    assert!(
        requests[1]
            .system
            .as_deref()
            .unwrap()
            .contains("approved Full Scan just finished")
    );
    assert!(!format!("{:?}", requests[2].messages).contains("Would you like"));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn both_direct_and_tool_offers_are_answerable_on_tool_capable_providers() {
    for native in [false, true] {
        let mut h = support::boot_ai_with("tool_full_scan", support::tool_ai_mocks());
        h.commit_scan();
        let mut script = vec![];
        if native {
            script.push(ScriptedTurn::tool(
                "call-1",
                "request_full_scan",
                serde_json::json!({"reason":"Look for event evidence"}),
            ));
        }
        script.push(ScriptedTurn::text(if native {
            "Run a Full Scan?"
        } else {
            OFFER
        }));
        script.push(ScriptedTurn::text("Full assessment complete"));
        h.mocks.ai.chat.script(AIProvider::CustomOpenAI, script);
        send(&mut h, QUESTION);
        done(&mut h);
        let request = h
            .service
            .snapshot()
            .ai
            .chat
            .full_scan_request
            .clone()
            .unwrap();
        assert!(request.scope.contains("checks"));
        assert!(
            h.service
                .dispatch(AppCommand::AnswerFullScan {
                    request,
                    approve: true
                })
                .is_accepted()
        );
        done(&mut h);
        let requests = h.mocks.ai.chat.requests();
        let last = requests.last().unwrap();
        assert_eq!(last.messages.len(), 1);
        assert_eq!(last.messages[0].content, QUESTION);
        assert!(!last.tools.is_empty());
        assert_eq!(
            h.service.snapshot().scan.scan_kind,
            Some(wfdiag_native_diagnostics::ScanKind::Full)
        );
        assert_eq!(
            h.service.snapshot().ai.chat.text,
            "Full assessment complete"
        );
        h.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn a_partial_or_late_offer_cannot_be_approved() {
    let mut h = boot_ai("full_late");
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![
            ScriptedTurn {
                finished: Some(wfdiag_native_ai_chat::FinishReason::MaxTokens),
                ..ScriptedTurn::text(OFFER)
            },
            ScriptedTurn::text(OFFER),
        ],
    );
    send(&mut h, QUESTION);
    done(&mut h);
    assert!(h.service.snapshot().ai.chat.full_scan_request.is_none());
    let held = h.mocks.ai.chat.hold();
    send(&mut h, QUESTION);
    h.pump_until(|h, _| h.mocks.ai.chat.requests().len() == 2, "held request");
    assert!(
        h.service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec!["os_info".into()]
            })
            .is_accepted()
    );
    h.pump_for("overlay committed", |ev| {
        matches!(
            ev,
            AppEvent::Scan(wfdiag_app::ScanEvent::TargetedCommitted { .. })
        )
    });
    held.cancel();
    done(&mut h);
    assert!(h.service.snapshot().ai.chat.full_scan_request.is_none());
    h.shutdown(Duration::from_secs(2));
}

/// The approved scan's answer knows it is one, whatever words the provider
/// used to bring the scan up.
#[test]
fn a_loosely_worded_offer_still_resumes_as_the_approved_scan() {
    let mut h = boot_ai("full_scan_mention");
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![
            ScriptedTurn::text("A Full Scan would show the drivers loaded at shutdown."),
            ScriptedTurn::text("The full assessment is ready."),
        ],
    );
    send(&mut h, QUESTION);
    done(&mut h);
    send(&mut h, "Yes");
    done(&mut h);
    let requests = h.mocks.ai.chat.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .system
            .as_deref()
            .unwrap()
            .contains("approved Full Scan just finished")
    );
    assert_eq!(requests[1].messages.len(), 1, "the stale answer is gone");
    h.shutdown(Duration::from_secs(2));
}

/// The provider that answers after another one failed gets the same context.
#[test]
fn a_fallback_after_the_approved_scan_keeps_its_context() {
    use wfdiag_native_ai_provider::ProviderProbeSnapshot;
    let mocks = support::ai_mocks();
    mocks.provider_backend.set_probes(ProviderProbeSnapshot {
        foundry_endpoint: Some("http://127.0.0.1:55222".into()),
        ollama_endpoint: Some("http://localhost:11434".into()),
        ..Default::default()
    });
    let mut h = support::boot_ai_with("full_scan_fallback", mocks);
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::FoundryLocal,
        vec![
            ScriptedTurn::text(OFFER),
            ScriptedTurn::failure("local model not ready"),
        ],
    );
    h.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![ScriptedTurn::text("The full assessment is ready.")],
    );
    send(&mut h, QUESTION);
    done(&mut h);
    send(&mut h, "Yes");
    done(&mut h);
    assert_eq!(
        h.mocks.ai.chat.resolved().last(),
        Some(&AIProvider::Ollama),
        "{:?}",
        h.mocks.ai.chat.resolved()
    );
    let last = h.mocks.ai.chat.requests().last().unwrap().clone();
    assert!(
        last.system
            .as_deref()
            .unwrap()
            .contains("approved Full Scan just finished")
    );
    assert_eq!(last.messages.len(), 1);
    h.shutdown(Duration::from_secs(2));
}
