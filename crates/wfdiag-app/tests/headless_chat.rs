//! Agentic chat end to end, on the real chat runtime.
//!
//! Only the provider transport is scripted: the worker thread, the tool loop,
//! the streaming emitter, the cancellation token, and the `Auto` fallback
//! decision are all the shipping code.

mod support;

use std::time::Duration;
use support::{ai_mocks, boot_ai, boot_ai_with};
use wfdiag_app::ports::mock_ai::ScriptedTurn;
use wfdiag_app::{AppCommand, AppEvent, ChatEvent, ScanEvent};
use wfdiag_native_ai_provider::AIProvider;
use wfdiag_native_settings::CloudFallbackPolicy;

fn deltas(events: &[AppEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            AppEvent::Chat(ChatEvent::Delta { text }) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn terminals(events: &[AppEvent]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                AppEvent::Chat(
                    ChatEvent::Done { .. } | ChatEvent::Failed { .. } | ChatEvent::Cancelled
                )
            )
        })
        .count()
}

#[test]
fn a_second_message_cannot_silently_replace_one_still_waiting() {
    // No provider status yet: the first message parks on provider discovery.
    let mut harness = support::boot_with("chat_second_parked", ai_mocks());
    harness
        .mocks
        .ai
        .chat
        .script(AIProvider::Ollama, vec![ScriptedTurn::text("first answer")]);
    let first = harness.service.dispatch(AppCommand::ChatSend {
        prompt: "What is a driver?".into(),
    });
    assert!(first.is_accepted(), "{first:?}");
    assert!(harness.service.snapshot().ai.pending_intent.is_some());
    let second = harness.service.dispatch(AppCommand::ChatSend {
        prompt: "What is a service?".into(),
    });
    assert!(
        second.rejection().is_some(),
        "the waiting message must not be dropped without an answer: {second:?}"
    );
    harness.pump_for("the first answer", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Done { .. }))
    });
    let prompts = harness.mocks.ai.chat.prompts();
    assert!(
        prompts.iter().any(|p| p.contains("What is a driver?")),
        "{prompts:?}"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_long_conversation_survives_worker_history_eviction() {
    let mut harness = boot_ai("chat_history_eviction");
    harness.mocks.ai.chat.script(
        AIProvider::Ollama,
        (0..60)
            .map(|_| ScriptedTurn::text("bounded answer"))
            .collect(),
    );
    harness.commit_scan();
    for index in 0..60 {
        let outcome = harness.service.dispatch(AppCommand::ChatSend {
            prompt: format!("Explain the scan, question {index}"),
        });
        assert!(
            outcome.is_accepted(),
            "turn {index} was refused: {outcome:?}"
        );
        let events = harness.pump_for("a terminal after history eviction", |event| {
            matches!(event, AppEvent::Chat(ChatEvent::Done { .. }))
        });
        assert_eq!(terminals(&events), 1);
        assert_eq!(harness.service.snapshot().ai.chat.text, "bounded answer");
    }
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_turn_streams_coalesced_deltas_and_ends_exactly_once() {
    let mut harness = boot_ai("chat_stream");
    harness.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![ScriptedTurn::text("Your C: drive is nearly full.")],
    );
    harness.commit_scan();

    assert!(
        harness
            .service
            .dispatch(AppCommand::ChatSend {
                prompt: "why is my disk full".to_string(),
            })
            .is_accepted()
    );
    let events = harness.pump_for("the turn to finish", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Done { .. }))
    });

    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Chat(ChatEvent::Started { .. }))),
        "the host learns which provider answered"
    );
    let streamed: String = deltas(&events).concat();
    assert_eq!(streamed, "Your C: drive is nearly full.");
    assert_eq!(
        terminals(&events),
        1,
        "exactly one terminal event ends a turn"
    );
    assert_eq!(
        harness.service.snapshot().ai.chat.text,
        "Your C: drive is nearly full."
    );
    assert!(!harness.service.snapshot().ai.chat.streaming);
    assert_eq!(harness.mocks.ai.chat.resolved(), [AIProvider::Ollama]);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn cancelling_mid_stream_keeps_what_arrived_and_ends_the_turn_once() {
    let mut harness = boot_ai("chat_cancel");
    harness.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![ScriptedTurn::text("partial answer")],
    );
    let _hold = harness.mocks.ai.chat.hold();
    harness.commit_scan();

    assert!(
        harness
            .service
            .dispatch(AppCommand::ChatSend {
                prompt: "why is my disk full".to_string(),
            })
            .is_accepted()
    );
    let streaming = harness.pump_for("the first delta", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Delta { .. }))
    });
    assert_ne!(deltas(&streaming), [] as [&str; 0]);

    assert!(
        harness
            .service
            .dispatch(AppCommand::ChatCancel)
            .is_accepted()
    );
    let events = harness.pump_for("the cancellation", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Cancelled))
    });
    assert_eq!(terminals(&events), 1);
    assert!(!harness.service.snapshot().ai.chat.streaming);
    assert!(
        harness.service.snapshot().ai.chat.text.contains("partial"),
        "text that already streamed is not thrown away"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_refusal_discards_tentative_text_without_contacting_another_provider() {
    let mut harness = boot_ai("chat_refusal");
    harness.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![ScriptedTurn {
            finished: Some(wfdiag_native_ai_chat::FinishReason::Refusal),
            ..ScriptedTurn::text("early text")
        }],
    );
    harness.commit_scan();
    assert!(
        harness
            .service
            .dispatch(AppCommand::ChatSend {
                prompt: "Explain the scan".into()
            })
            .is_accepted()
    );
    let events = harness.pump_for("refusal", |event| {
        matches!(
            event,
            AppEvent::Chat(ChatEvent::Failed { refused: true, .. })
        )
    });
    assert_eq!(terminals(&events), 1);
    let chat = &harness.service.snapshot().ai.chat;
    assert_eq!(chat.text, "");
    assert_eq!(chat.finish_reason.as_deref(), Some("refusal"));
    assert!(chat.cloud_fallback.is_none());
    assert_eq!(harness.mocks.ai.chat.resolved(), [AIProvider::Ollama]);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_clean_local_failure_asks_before_crossing_into_the_cloud_and_allow_resumes_the_turn() {
    let mut harness = boot_ai("chat_consent_allow");
    harness.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![ScriptedTurn::failure("Ollama is not running")],
    );
    harness
        .mocks
        .ai
        .chat
        .script(AIProvider::OpenAI, vec![ScriptedTurn::text("cloud answer")]);
    harness.commit_scan();

    assert!(
        harness
            .service
            .dispatch(AppCommand::ChatSend {
                prompt: "why is my disk full".to_string(),
            })
            .is_accepted()
    );
    let asked = harness.pump_for("the consent prompt", |event| {
        matches!(
            event,
            AppEvent::Chat(ChatEvent::CloudFallbackRequired { .. })
        )
    });
    assert_eq!(
        terminals(&asked),
        0,
        "asking is not a terminal event: the turn is still alive"
    );
    let prompt = harness
        .service
        .snapshot()
        .ai
        .chat
        .cloud_fallback
        .clone()
        .expect("the prompt is in the read model");
    assert_eq!(prompt.candidate, "openai");
    assert_eq!(prompt.reason, "Ollama is not running");
    assert!(!prompt.saving);

    assert!(
        harness
            .service
            .dispatch(AppCommand::CloudFallbackDecision { allow: true })
            .is_accepted()
    );
    let events = harness.pump_for("the resumed turn", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Done { .. }))
    });
    assert_eq!(deltas(&events).concat(), "cloud answer");
    assert_eq!(terminals(&events), 1);

    let done = events
        .iter()
        .find_map(|event| match event {
            AppEvent::Chat(ChatEvent::Done { provider_use, .. }) => Some(provider_use),
            _ => None,
        })
        .expect("the turn completed");
    assert_eq!(done.provider_id, "openai");
    assert_eq!(
        done.fallback_from.as_deref(),
        Some("ollama"),
        "attribution stays pinned to the provider the user actually chose"
    );
    assert_eq!(
        harness.service.snapshot().settings.cloud_fallback_policy,
        CloudFallbackPolicy::Allow,
        "Allow is remembered"
    );
    assert_eq!(
        harness.mocks.ai.chat.resolved(),
        [AIProvider::Ollama, AIProvider::OpenAI]
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_second_send_while_the_consent_prompt_is_open_is_refused_with_the_typed_reason() {
    let mut harness = boot_ai("chat_consent_block");
    harness.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![ScriptedTurn::failure("Ollama is not running")],
    );
    harness
        .mocks
        .ai
        .chat
        .script(AIProvider::OpenAI, vec![ScriptedTurn::text("cloud answer")]);
    harness.commit_scan();

    assert!(
        harness
            .service
            .dispatch(AppCommand::ChatSend {
                prompt: "why is my disk full".to_string(),
            })
            .is_accepted()
    );
    harness.pump_for("the consent prompt", |event| {
        matches!(
            event,
            AppEvent::Chat(ChatEvent::CloudFallbackRequired { .. })
        )
    });

    // The prompt owns the chat domain: a second send must be refused with
    // the reason that names the prompt, not silently dropped.
    let second = harness.service.dispatch(AppCommand::ChatSend {
        prompt: "and my cpu".to_string(),
    });
    let wfdiag_app::DispatchOutcome::Rejected(reason) = second else {
        panic!("a send during an open consent prompt must be refused");
    };
    let text = reason.to_string();
    assert!(text.contains("cloud-fallback prompt"), "{text}");
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn never_persists_the_refusal_and_ends_the_turn_without_reaching_the_cloud() {
    let mut harness = boot_ai("chat_consent_never");
    harness.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![ScriptedTurn::failure("Ollama is not running")],
    );
    harness
        .mocks
        .ai
        .chat
        .script(AIProvider::OpenAI, vec![ScriptedTurn::text("never sent")]);
    harness.commit_scan();

    let _ = harness.service.dispatch(AppCommand::ChatSend {
        prompt: "why is my disk full".to_string(),
    });
    harness.pump_for("the consent prompt", |event| {
        matches!(
            event,
            AppEvent::Chat(ChatEvent::CloudFallbackRequired { .. })
        )
    });
    assert!(
        harness
            .service
            .dispatch(AppCommand::CloudFallbackDecision { allow: false })
            .is_accepted()
    );
    let events = harness.pump_for("the refusal", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Failed { .. }))
    });
    assert_eq!(terminals(&events), 1);
    assert_eq!(
        harness.service.snapshot().settings.cloud_fallback_policy,
        CloudFallbackPolicy::Never,
        "Never is remembered so the next local failure does not ask again"
    );
    assert_eq!(
        harness.mocks.ai.chat.resolved(),
        [AIProvider::Ollama],
        "the cloud provider was never contacted"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_tool_call_reads_the_real_committed_scan_evidence() {
    let mocks = support::tool_ai_mocks();
    mocks.executor.script(
        "os_info",
        wfdiag_app::ports::mock::TaskScript::ok(r#"{"os":"Windows 11","build":26100}"#),
    );
    let mut harness = boot_ai_with("chat_tools", mocks);
    harness.mocks.ai.chat.script(
        AIProvider::CustomOpenAI,
        vec![
            ScriptedTurn::tool("call-1", "get_scan_summary", serde_json::json!({})),
            ScriptedTurn::text("Your scan looks healthy."),
        ],
    );
    harness.commit_scan();
    harness.mocks.environment.advance(47 * 60 * 1000);

    assert!(
        harness
            .service
            .dispatch(AppCommand::ChatSend {
                prompt: "summarise my scan".to_string(),
            })
            .is_accepted()
    );
    let events = harness.pump_for("the tool round trip", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Done { .. }))
    });

    // The first activity announces the call; the last carries its result.
    let activity = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AppEvent::Chat(ChatEvent::ToolActivity { activity, .. }) => Some(activity),
            _ => None,
        })
        .expect("the model's tool call is reported as activity");
    assert_eq!(activity.tool, "get_scan_summary");
    let preview = activity
        .result_preview
        .as_deref()
        .expect("a completed tool carries its result preview");
    assert!(
        preview.contains("SCAN_SCOPE"),
        "the tool answered from the committed scan, not from an empty snapshot: {preview}"
    );
    let requests = harness.mocks.ai.chat.requests();
    assert!(
        requests
            .last()
            .unwrap()
            .messages
            .iter()
            .any(|m| m.content.contains("47 minute")),
        "the assistant must see the age of the measured scan"
    );
    assert_eq!(deltas(&events).concat(), "Your scan looks healthy.");
    harness.shutdown(Duration::from_secs(2));
}

/// Ollama's window holds the ten tools and little else. Its turns go without
/// them and answer from the scan evidence placed in the prompt.
#[test]
fn a_provider_whose_window_cannot_hold_the_tools_answers_from_the_scan_in_its_prompt() {
    let mocks = ai_mocks();
    mocks.executor.script(
        "os_info",
        wfdiag_app::ports::mock::TaskScript::ok(r#"{"os":"Windows 11","build":26100}"#),
    );
    let mut harness = boot_ai_with("chat_small_window", mocks);
    harness.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![ScriptedTurn::text("Your scan looks healthy.")],
    );
    harness.commit_scan();
    assert!(
        harness
            .service
            .dispatch(AppCommand::ChatSend {
                prompt: "summarise my scan".to_string(),
            })
            .is_accepted()
    );
    let events = harness.pump_for("the answer", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Done { .. }))
    });
    assert_eq!(deltas(&events).concat(), "Your scan looks healthy.");
    let requests = harness.mocks.ai.chat.requests();
    let request = requests.last().expect("one request was sent");
    assert!(
        request.tools.is_empty(),
        "no tool is offered: {} were",
        request.tools.len()
    );
    let system = request.system.as_deref().unwrap_or_default();
    assert!(
        system.contains("26100"),
        "the committed scan's evidence is in the prompt instead: {system}"
    );
    // Evidence is cut to fit the window. The instructions never are.
    assert!(system.contains("ANSWERS"), "{system}");
    harness.shutdown(Duration::from_secs(2));
}

/// The model was told its request is waiting for confirmation, so the person
/// has to see it however the turn ended.
#[test]
fn a_full_scan_request_survives_a_turn_that_used_up_its_tools() {
    let mut harness = boot_ai_with("chat_scan_request_budget", support::tool_ai_mocks());
    let summary = |id: &str| ScriptedTurn::tool(id, "get_scan_summary", serde_json::json!({}));
    harness.mocks.ai.chat.script(
        AIProvider::CustomOpenAI,
        vec![
            summary("call-1"),
            summary("call-2"),
            summary("call-3"),
            ScriptedTurn::tool(
                "call-4",
                "request_full_scan",
                serde_json::json!({"reason": "the quick scan skipped driver evidence"}),
            ),
            ScriptedTurn::text("Please confirm the Full Scan."),
        ],
    );
    harness.commit_scan();
    assert!(
        harness
            .service
            .dispatch(AppCommand::ChatSend {
                prompt: "why did it crash".to_string(),
            })
            .is_accepted()
    );
    let events = harness.pump_for("the turn to finish", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Done { .. }))
    });
    assert!(
        events.iter().any(|event| matches!(
            event,
            AppEvent::Chat(ChatEvent::FullScanRequested { reason, .. })
                if reason.contains("driver evidence")
        )),
        "{events:?}"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_full_scan_request_survives_an_answer_cut_off_at_the_output_limit() {
    let mut harness = boot_ai_with("chat_scan_request_length", support::tool_ai_mocks());
    let mut cut_off = ScriptedTurn::text("Please confirm the");
    cut_off.finished = Some(wfdiag_native_ai_chat::FinishReason::MaxTokens);
    harness.mocks.ai.chat.script(
        AIProvider::CustomOpenAI,
        vec![
            ScriptedTurn::tool(
                "call-1",
                "request_full_scan",
                serde_json::json!({"reason": "the quick scan skipped driver evidence"}),
            ),
            cut_off,
        ],
    );
    harness.commit_scan();
    assert!(
        harness
            .service
            .dispatch(AppCommand::ChatSend {
                prompt: "why did it crash".to_string(),
            })
            .is_accepted()
    );
    let events = harness.pump_for("the turn to finish", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Done { .. }))
    });
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Chat(ChatEvent::FullScanRequested { .. }))),
        "{events:?}"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn the_two_action_shaped_tools_only_ever_ask_and_never_act() {
    let mut harness = boot_ai_with("chat_tool_requests", support::tool_ai_mocks());
    harness.mocks.ai.chat.script(
        AIProvider::CustomOpenAI,
        vec![
            ScriptedTurn::tool(
                "call-1",
                "stage_remediation",
                // A maintenance action is the only kind the model may stage
                // without naming a detected issue.
                serde_json::json!({"remediation_id": "flush_dns"}),
            ),
            ScriptedTurn::tool(
                "call-2",
                "request_full_scan",
                serde_json::json!({"reason": "the quick scan skipped driver evidence"}),
            ),
            ScriptedTurn::text("Shall I go ahead?"),
        ],
    );
    harness.commit_scan();
    let scans_before = harness.mocks.executor.executed().len();

    assert!(
        harness
            .service
            .dispatch(AppCommand::ChatSend {
                prompt: "can you fix my disk".to_string(),
            })
            .is_accepted()
    );
    let events = harness.pump_for("the turn to finish", |event| {
        matches!(event, AppEvent::Chat(ChatEvent::Done { .. }))
    });

    assert!(
        events.iter().any(|event| matches!(
            event,
            AppEvent::Chat(ChatEvent::ProposalStaged { remediation_id, .. })
                if remediation_id == "flush_dns"
        )),
        "staging is a request the user still has to approve"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Chat(ChatEvent::FullScanRequested { .. }))),
        "a Full Scan is requested, never started"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AppEvent::Scan(ScanEvent::Started { .. }))),
        "no scan started behind the user's back"
    );
    assert_eq!(
        harness.mocks.executor.executed().len(),
        scans_before,
        "no diagnostic ran"
    );
    assert!(
        harness.mocks.ai.actions.executed().is_empty(),
        "the tool registry is read-only: nothing reached catalog execution"
    );
    assert_eq!(
        harness.service.snapshot().ai.chat.proposals.len(),
        1,
        "the staged request is visible to the host as a request"
    );
    harness.shutdown(Duration::from_secs(2));
}

fn local_then_remote(policy: CloudFallbackPolicy, endpoint: &str, model: &str) -> support::Harness {
    use wfdiag_native_ai_provider::{ProviderProbeSnapshot, ProviderSettingsSnapshot};
    let mocks = ai_mocks();
    mocks.provider_backend.set_probes(ProviderProbeSnapshot {
        foundry_endpoint: Some("http://127.0.0.1:55222".into()),
        ollama_endpoint: Some(endpoint.into()),
        ollama_remote: model == "plain-alias",
        ..Default::default()
    });
    mocks
        .provider_backend
        .set_settings(ProviderSettingsSnapshot {
            ollama_model: Some(model.into()),
            ..Default::default()
        });
    let settings = wfdiag_native_settings::AppSettings {
        cloud_fallback_policy: policy,
        ollama_endpoint: Some(endpoint.into()),
        ollama_model: Some(model.into()),
        ..Default::default()
    };
    mocks
        .settings_storage
        .seed(serde_json::to_vec(&settings).unwrap());
    let mut h = boot_ai_with("remote_retry", mocks);
    h.mocks.ai.chat.script(
        AIProvider::FoundryLocal,
        vec![ScriptedTurn::failure("local model not ready")],
    );
    h.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![ScriptedTurn::text("second server")],
    );
    h.commit_scan();
    assert!(
        h.service
            .dispatch(AppCommand::ChatSend {
                prompt: "Explain my scan".into()
            })
            .is_accepted()
    );
    h
}

#[test]
fn remote_ollama_and_cloud_tags_respect_never_ask_and_allow() {
    for (endpoint, model) in [
        ("https://remote.example.invalid", "example"),
        ("http://localhost:11434", "plain-alias"),
        ("http://localhost:11434", "example:cloud"),
        ("http://127.0.0.1:11434", "example:20b-cloud"),
    ] {
        for policy in [
            CloudFallbackPolicy::Never,
            CloudFallbackPolicy::Ask,
            CloudFallbackPolicy::Allow,
        ] {
            let mut h = local_then_remote(policy, endpoint, model);
            let events = h.pump_for("response or fallback review", |e| {
                matches!(
                    e,
                    AppEvent::Chat(
                        ChatEvent::CloudFallbackRequired { .. }
                            | ChatEvent::Failed { .. }
                            | ChatEvent::Done { .. }
                    )
                )
            });
            let calls = h.mocks.ai.chat.resolved();
            if policy == CloudFallbackPolicy::Allow {
                assert_eq!(calls, [AIProvider::FoundryLocal, AIProvider::Ollama]);
            } else {
                assert_eq!(
                    calls,
                    [AIProvider::FoundryLocal],
                    "{policy:?} {endpoint} {model}"
                );
                if policy == CloudFallbackPolicy::Ask {
                    assert!(h.service.snapshot().ai.chat.cloud_fallback.is_some());
                    assert!(
                        h.service
                            .dispatch(AppCommand::CloudFallbackDecision { allow: true })
                            .is_accepted()
                    );
                    h.pump_for("resumed", |e| {
                        matches!(e, AppEvent::Chat(ChatEvent::Done { .. }))
                    });
                    assert_eq!(
                        h.mocks.ai.chat.resolved(),
                        [AIProvider::FoundryLocal, AIProvider::Ollama]
                    );
                } else {
                    assert!(
                        events
                            .iter()
                            .any(|e| matches!(e, AppEvent::Chat(ChatEvent::Failed { .. })))
                    );
                }
            }
            h.shutdown(Duration::from_secs(2));
        }
    }
}

#[test]
fn local_ollama_fallback_still_works_with_cloud_disabled() {
    let mut h = local_then_remote(
        CloudFallbackPolicy::Never,
        "http://[::1]:11434",
        "example:3b",
    );
    h.pump_for("local answer", |e| {
        matches!(e, AppEvent::Chat(ChatEvent::Done { .. }))
    });
    assert_eq!(
        h.mocks.ai.chat.resolved(),
        [AIProvider::FoundryLocal, AIProvider::Ollama]
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_settings_change_can_retire_a_cloud_fallback_prompt() {
    for change in ["disable", "never", "switch"] {
        let mut h = boot_ai("stale_fallback_prompt");
        h.mocks.ai.chat.script(
            AIProvider::Ollama,
            vec![ScriptedTurn::failure("local not ready")],
        );
        h.mocks
            .ai
            .chat
            .script(AIProvider::OpenAI, vec![ScriptedTurn::text("unexpected")]);
        h.commit_scan();
        assert!(
            h.service
                .dispatch(AppCommand::ChatSend {
                    prompt: "Why is my computer slow?".into()
                })
                .is_accepted()
        );
        h.pump_for("cloud approval", |ev| {
            matches!(ev, AppEvent::Chat(ChatEvent::CloudFallbackRequired { .. }))
        });
        let mut settings = h.service.snapshot().settings.clone();
        match change {
            "disable" => settings.ai_enabled = false,
            "never" => settings.cloud_fallback_policy = CloudFallbackPolicy::Never,
            _ => settings.preferred_ai_provider = "ollama".into(),
        }
        assert!(
            h.service
                .dispatch(AppCommand::SaveSettings(Box::new(settings)))
                .is_accepted()
        );
        let events = h.pump_for("changed settings", |e| {
            matches!(
                e,
                AppEvent::Settings(wfdiag_app::SettingsEvent::Saved { .. })
            )
        });
        let stale = h
            .service
            .dispatch(AppCommand::CloudFallbackDecision { allow: true });
        h.pump_briefly();
        assert!(!stale.is_accepted(), "accepted stale prompt after {change}");
        assert_eq!(h.mocks.ai.chat.resolved(), [AIProvider::Ollama]);
        assert!(h.service.snapshot().ai.chat.cloud_fallback.is_none());
        assert_eq!(terminals(&events), 1);
        assert_ne!(
            h.service.snapshot().settings.cloud_fallback_policy,
            CloudFallbackPolicy::Allow
        );
        h.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn the_old_retry_cannot_overtake_a_pending_write_but_a_theme_change_keeps_it() {
    use wfdiag_native_settings::SettingsUpdate;
    let mut h = boot_ai("pending_retry_settings");
    h.mocks
        .ai
        .chat
        .script(AIProvider::Ollama, vec![ScriptedTurn::failure("offline")]);
    h.commit_scan();
    h.service.dispatch(AppCommand::ChatSend {
        prompt: "Explain this scan".into(),
    });
    h.pump_for("consent", |e| {
        matches!(e, AppEvent::Chat(ChatEvent::CloudFallbackRequired { .. }))
    });
    assert!(
        h.service
            .dispatch(AppCommand::UpdateSetting(SettingsUpdate::Theme(
                "light".into()
            )))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::CloudFallbackDecision { allow: true })
            .is_accepted()
    );
    h.pump_for("theme", |ev| {
        matches!(
            ev,
            AppEvent::Settings(wfdiag_app::SettingsEvent::Updated { .. })
        )
    });
    assert!(h.service.snapshot().ai.chat.cloud_fallback.is_some());
    assert!(
        h.service
            .dispatch(AppCommand::UpdateSetting(
                SettingsUpdate::CloudFallbackPolicy(CloudFallbackPolicy::Never)
            ))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::CloudFallbackDecision { allow: true })
            .is_accepted()
    );
    h.pump_for("retry cancelled", |ev| {
        matches!(ev, AppEvent::Chat(ChatEvent::Cancelled))
    });
    assert!(h.service.snapshot().ai.chat.cloud_fallback.is_none());
    assert_eq!(
        h.service.snapshot().settings.cloud_fallback_policy,
        CloudFallbackPolicy::Never
    );
    assert_eq!(h.mocks.ai.chat.resolved(), [AIProvider::Ollama]);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn disabling_ai_stops_a_stream_once_without_erasing_received_text() {
    let mut h = boot_ai("disable_during_chat");
    h.mocks
        .ai
        .chat
        .script(AIProvider::Ollama, vec![ScriptedTurn::text("Useful part")]);
    let hold = h.mocks.ai.chat.hold();
    h.commit_scan();
    h.service.dispatch(AppCommand::ChatSend {
        prompt: "Explain this scan".into(),
    });
    h.pump_for("partial reply", |ev| {
        matches!(ev, AppEvent::Chat(ChatEvent::Delta { .. }))
    });
    let mut settings = h.service.snapshot().settings.clone();
    settings.ai_enabled = false;
    assert!(
        h.service
            .dispatch(AppCommand::SaveSettings(Box::new(settings)))
            .is_accepted()
    );
    let mut events = h.pump_for("stopped", |ev| {
        matches!(ev, AppEvent::Chat(ChatEvent::Cancelled))
    });
    hold.cancel();
    events.extend(h.pump_briefly());
    assert_eq!(terminals(&events), 1);
    assert!(!h.service.snapshot().ai.chat.streaming);
    assert!(h.service.snapshot().ai.chat.text.contains("Useful"));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_large_driver_list_cannot_crowd_out_a_detected_storage_issue() {
    use wfdiag_app::ports::mock::{ScriptedExecutor, TaskScript};
    let mut mocks = ai_mocks();
    mocks.executor = ScriptedExecutor::with_tasks(&["drivers_list", "logical_disk"]);
    mocks.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"C:","Size":"100000","FreeSpace":"2500"}]"#),
    );
    let drivers: Vec<_> = (0..100)
        .map(|i| {
            serde_json::json!({
                "DeviceName": format!("Mock device {i}"),
                "IsSigned": true,
                "DriverProviderName": "Microsoft",
            })
        })
        .collect();
    mocks.executor.script(
        "drivers_list",
        TaskScript::ok(serde_json::to_string(&drivers).unwrap()),
    );
    let mut h = boot_ai_with("chat_ollama_disk", mocks);
    h.mocks
        .ai
        .chat
        .script(AIProvider::Ollama, vec![ScriptedTurn::text("done")]);
    h.service.dispatch(AppCommand::StartScan {
        kind: wfdiag_native_diagnostics::ScanKind::Full,
    });
    h.pump_until(|h, _| h.service.snapshot().scan_overview.is_some(), "scan");
    assert!(
        h.service
            .snapshot()
            .issues
            .iter()
            .any(|i| i.id == "low_disk_space" && i.detected)
    );
    assert!(
        h.service
            .dispatch(AppCommand::ChatSend {
                prompt: "Is my disk too full?".into()
            })
            .is_accepted()
    );
    h.pump_for("answer", |e| {
        matches!(e, AppEvent::Chat(ChatEvent::Done { .. }))
    });
    let request = h.mocks.ai.chat.requests().pop().unwrap();
    assert!(request.tools.is_empty());
    let system = request.system.unwrap();
    assert!(
        system.contains("low_disk_space") && system.contains("2.50%"),
        "{system}"
    );
    assert!(system.contains("SCAN_SCOPE kind=full") && system.contains("OMITTED"));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_failed_collector_is_a_failed_tool_for_the_model_and_the_display() {
    use wfdiag_native_ai_chat::ChatToolActivityState;
    let mut h = boot_ai_with("chat_failed_collection", support::tool_ai_mocks());
    h.commit_scan();
    h.mocks.executor.script(
        "os_info",
        wfdiag_app::ports::mock::TaskScript::failed("unavailable"),
    );
    h.mocks.ai.chat.script(
        AIProvider::CustomOpenAI,
        vec![
            ScriptedTurn::tool(
                "failed-check",
                "run_diagnostic",
                serde_json::json!({"task_id":"os_info","reason":"read the current build"}),
            ),
            ScriptedTurn::text("I could not check this."),
        ],
    );
    assert!(
        h.service
            .dispatch(AppCommand::ChatSend {
                prompt: "What build is running?".into()
            })
            .is_accepted()
    );
    h.pump_for("answer", |e| {
        matches!(e, AppEvent::Chat(ChatEvent::Done { .. }))
    });
    let request = h.mocks.ai.chat.requests().pop().unwrap();
    let error = request
        .messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("failed-check"))
        .unwrap();
    assert!(error.tool_result_is_error);
    assert!(error.content.contains("unavailable"));
    let activity = &h.service.snapshot().ai.chat.tools.activities()[0];
    assert_eq!(activity.state, ChatToolActivityState::Failed);
    assert_eq!(activity.model_error.as_ref(), Some(&error.content));
    assert!(activity.model_output.is_none());
    h.shutdown(Duration::from_secs(2));
}

fn ask_without_tools(h: &mut support::Harness, prompt: &str) -> String {
    h.mocks
        .ai
        .chat
        .script(AIProvider::Ollama, vec![ScriptedTurn::text("Done")]);
    assert!(
        h.service
            .dispatch(AppCommand::ChatSend {
                prompt: prompt.into()
            })
            .is_accepted()
    );
    h.pump_for("answer", |ev| {
        matches!(ev, AppEvent::Chat(ChatEvent::Done { .. }))
    });
    let request = h.mocks.ai.chat.requests().pop().unwrap();
    assert!(request.tools.is_empty());
    request.system.unwrap()
}

#[test]
fn the_only_targeted_reading_survives_without_a_keyword_match() {
    use wfdiag_app::ports::mock::{ScriptedExecutor, TaskScript};
    for (id, output, question, answer) in [
        (
            "power_status",
            r#"[{"BatteryStatus":1,"EstimatedChargeRemaining":87}]"#,
            "What is my battery percentage?",
            "EstimatedChargeRemaining=87",
        ),
        (
            "baseboard",
            r#"[{"Manufacturer":"Example","Product":"Z500"}]"#,
            "Which motherboard do I have?",
            "Z500",
        ),
        (
            "dxdiag",
            r#"{"video_controllers":[{"Name":"Example GPU-X91"}]}"#,
            "What graphics card do I have?",
            "GPU-X91",
        ),
        (
            "bios",
            r#"[{"SMBIOSBIOSVersion":"BX17"}]"#,
            "Tell me what this result means",
            "BX17",
        ),
    ] {
        let mut mocks = ai_mocks();
        mocks.executor = ScriptedExecutor::with_tasks(&[id]);
        mocks.executor.script(id, TaskScript::ok(output));
        let mut h = boot_ai_with("only_reading", mocks);
        assert!(
            h.service
                .dispatch(AppCommand::StartTargetedScan {
                    task_ids: vec![id.into()]
                })
                .is_accepted()
        );
        h.pump_until(
            |h, _| h.service.snapshot().scan_overview.is_some(),
            "targeted scan",
        );
        let system = ask_without_tools(&mut h, question);
        assert!(
            system.contains(answer) && system.contains("OMITTED"),
            "{system}"
        );
        h.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn general_chat_during_a_replacement_never_combines_two_scans() {
    use wfdiag_app::ports::mock::{ScriptedExecutor, TaskScript};
    use wfdiag_native_diagnostics::ScanKind;
    let mut mocks = ai_mocks();
    mocks.executor = ScriptedExecutor::with_tasks(&["logical_disk", "os_info"]);
    mocks.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"C:","Size":"100000","FreeSpace":"2500"}]"#),
    );
    let mut h = boot_ai_with("mixed_scans", mocks);
    h.commit_scan();
    assert!(
        h.service
            .snapshot()
            .issues
            .iter()
            .any(|i| i.id == "low_disk_space" && i.detected)
    );
    h.mocks.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"C:","Size":"100000","FreeSpace":"85000"}]"#),
    );
    let _held = h.mocks.executor.hold("os_info");
    assert!(
        h.service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Full
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| {
            h.service
                .snapshot()
                .scan
                .results
                .iter()
                .any(|r| r.output.contains("85000"))
        },
        "new disk reading",
    );
    let prompt = ask_without_tools(&mut h, "In general, how much free space does Windows need?");
    h.mocks.executor.release();
    assert!(prompt.contains("SCAN_SCOPE kind=none"));
    assert!(!prompt.contains("85000") && !prompt.contains("2.50%"));
    h.pump_until(
        |h, _| h.service.snapshot().scan_overview.is_some(),
        "second scan",
    );
    let next = ask_without_tools(&mut h, "How full is my disk?");
    assert!(next.contains("85000") && !next.contains("2.50%"));
    h.shutdown(Duration::from_secs(2));
}

fn ask_tool(
    h: &mut support::Harness,
    tool: &str,
    prompt: &str,
) -> wfdiag_native_ai_chat::ChatMessage {
    h.mocks.ai.chat.script(
        AIProvider::CustomOpenAI,
        vec![
            ScriptedTurn::tool("source", tool, serde_json::json!({})),
            ScriptedTurn::text("Done"),
        ],
    );
    assert!(
        h.service
            .dispatch(AppCommand::ChatSend {
                prompt: prompt.into()
            })
            .is_accepted()
    );
    h.pump_for("answer", |ev| {
        matches!(ev, AppEvent::Chat(ChatEvent::Done { .. }))
    });
    h.mocks
        .ai
        .chat
        .requests()
        .pop()
        .unwrap()
        .messages
        .into_iter()
        .rev()
        .find(|m| m.tool_call_id.as_deref() == Some("source"))
        .unwrap()
}

#[test]
fn live_stats_require_active_sampling_and_a_recent_capture() {
    use wfdiag_app::EnvironmentPort;
    let mut h = boot_ai_with("live_freshness", support::tool_ai_mocks());
    h.commit_scan();
    let sample = wfdiag_ui_core::SystemStats {
        timestamp: h.mocks.environment.now().secs,
        cpu_utilization: 99.,
        network_unavailable: true,
        memory_total_gb: 16.,
        memory_utilization: 40.,
        ..Default::default()
    };
    assert!(h.mocks.monitor.publish(sample));
    h.service.drain();
    let ask = |h: &mut support::Harness| ask_tool(h, "get_live_stats", "How busy is my CPU now?");
    let current = ask(&mut h);
    assert!(!current.tool_result_is_error);
    let json: serde_json::Value = serde_json::from_str(&current.content).unwrap();
    assert_eq!(json["sample_age_seconds"], 0);
    assert_eq!(json["cpu_utilization"], 99.);
    assert!(json.get("network_upload_kb").is_none());
    assert!(json.get("network_download_kb").is_none());
    assert!(json.get("gpu_memory_used_mb").is_none());
    assert!(json.get("storage_used_percent").is_none());
    h.service
        .dispatch(AppCommand::SetMonitorDemand { active: false });
    let paused = ask(&mut h);
    assert!(paused.tool_result_is_error && paused.content.contains("paused"));
    assert!(!paused.content.contains("99.0"));
    assert!(h.mocks.monitor.control().is_paused());
    h.mocks.environment.advance(3_600_000);
    h.service
        .dispatch(AppCommand::SetMonitorDemand { active: true });
    let stale = ask(&mut h);
    assert!(stale.tool_result_is_error && stale.content.contains("stale"));
    assert!(!stale.content.contains("99.0"));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn the_summary_tool_keeps_late_readings_beside_an_oversized_inventory() {
    use wfdiag_app::ports::mock::{ScriptedExecutor, TaskScript};
    let mut mocks = support::tool_ai_mocks();
    mocks.executor = ScriptedExecutor::with_tasks(&["drivers_list", "logical_disk", "os_info"]);
    mocks
        .executor
        .script("drivers_list", TaskScript::ok("🪟".repeat(50_000)));
    mocks.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"C:","Size":"100000","FreeSpace":"2500"}]"#),
    );
    mocks
        .executor
        .script("os_info", TaskScript::ok(r#"{"Caption":"Windows 11"}"#));
    let mut h = boot_ai_with("summary_rows", mocks);
    assert!(
        h.service
            .dispatch(AppCommand::StartScan {
                kind: wfdiag_native_diagnostics::ScanKind::Full
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().scan_overview.is_some(),
        "full scan",
    );
    let result = ask_tool(&mut h, "get_scan_summary", "How full is my C drive?");
    assert!(!result.tool_result_is_error);
    for part in [
        "SCAN_SCOPE",
        "drivers_list",
        "logical_disk",
        "2500",
        "os_info",
        "Windows 11",
        "OMITTED details=1",
    ] {
        assert!(
            result.content.contains(part),
            "missing {part} in {}",
            result.content
        );
    }
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn general_chat_waits_to_use_evidence_until_projection_and_recognizes_rollback() {
    use wfdiag_app::ports::mock::TaskScript;
    let mocks = ai_mocks();
    mocks.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"C:","Size":"100000","FreeSpace":"2500"}]"#),
    );
    let mut h = boot_ai_with("pending_chat_scan", mocks);
    h.commit_scan();
    assert!(h.service.dispatch(AppCommand::RefreshIssues).is_accepted());
    let general = ask_without_tools(&mut h, "What does a low disk space warning mean?");
    assert!(h.service.snapshot().ai.chat.source.is_none());
    assert!(general.contains("SCAN_SCOPE kind=none"));
    assert!(!general.contains("2.50%"));
    h.pump_until(
        |h, _| h.service.snapshot().scan_overview.is_some(),
        "refresh done",
    );
    let hold = h.mocks.executor.hold("logical_disk");
    assert!(
        h.service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec!["logical_disk".into()]
            })
            .is_accepted()
    );
    h.pump_until(|_, _| hold.try_recv().is_ok(), "rerun in progress");
    assert!(h.service.dispatch(AppCommand::CancelScan).is_accepted());
    h.pump_for("cancelled", |ev| {
        matches!(ev, AppEvent::Scan(ScanEvent::CancelAcknowledged))
    });
    h.mocks.executor.release();
    h.pump_until(
        |h, _| h.service.snapshot().scan_overview.is_some() && !h.service.snapshot().scan_busy(),
        "scan restored",
    );
    let restored = ask_without_tools(&mut h, "How full is my drive?");
    let source = h
        .service
        .scan_source()
        .expect("the original source was restored");
    assert_eq!(h.service.snapshot().ai.chat.source, Some(source));
    assert_eq!(source.rechecked, None);
    assert!(source.label().ends_with(" UTC"));
    assert!(restored.contains("2.50%") && restored.contains("low_disk_space"));
    h.shutdown(Duration::from_secs(2));
}
