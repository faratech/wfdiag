//! The one-click AI scan report on the real report runtime.

mod support;

use std::time::Duration;
use support::boot_ai;
use wfdiag_app::ports::mock_ai::ScriptedTurn;
use wfdiag_app::{AppCommand, AppEvent, ReportEvent};
use wfdiag_native_ai_provider::AIProvider;

const BODY: &str = "## Health summary\nThe PC looks healthy.";

fn report_deltas(events: &[AppEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            AppEvent::Report(ReportEvent::Delta { text }) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn script(harness: &support::Harness, turns: usize) {
    harness.mocks.ai.report.chat.script(
        AIProvider::Ollama,
        (0..turns).map(|_| ScriptedTurn::text(BODY)).collect(),
    );
}

#[test]
fn a_report_streams_and_finishes_once() {
    let mut harness = boot_ai("report_stream");
    script(&harness, 1);
    harness.commit_scan();

    assert!(
        harness
            .service
            .dispatch(AppCommand::GenerateReport {
                force_refresh: false,
            })
            .is_accepted()
    );
    let events = harness.pump_for("the report to finish", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Done { .. }))
    });

    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Report(ReportEvent::Started { .. }))),
        "the host learns which provider is writing the report"
    );
    assert_eq!(report_deltas(&events), BODY);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AppEvent::Report(ReportEvent::Done { .. })))
            .count(),
        1
    );
    let snapshot = harness.service.snapshot();
    assert_eq!(snapshot.ai.report.text.as_deref(), Some(BODY));
    assert!(!snapshot.ai.report.generating);
    assert!(!snapshot.ai.report.cached);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn the_second_report_for_the_same_evidence_is_served_inline_from_the_cache() {
    let mut harness = boot_ai("report_cached");
    // Only one scripted turn: a cache hit must not reach the provider again.
    script(&harness, 1);
    harness.commit_scan();

    let _ = harness.service.dispatch(AppCommand::GenerateReport {
        force_refresh: false,
    });
    harness.pump_for("the first report", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Done { .. }))
    });

    let _ = harness.service.dispatch(AppCommand::GenerateReport {
        force_refresh: false,
    });
    let events = harness.pump_for("the cached report", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Done { .. }))
    });
    let cached = events
        .iter()
        .find_map(|event| match event {
            AppEvent::Report(ReportEvent::Cached { report, .. }) => Some(report.as_str()),
            _ => None,
        })
        .expect("a cache hit returns the body inline");
    assert_eq!(cached, BODY);
    assert!(
        report_deltas(&events).is_empty(),
        "a cache hit streams nothing"
    );
    assert!(harness.service.snapshot().ai.report.cached);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_forced_regeneration_bypasses_the_cache_and_asks_the_provider_again() {
    let mut harness = boot_ai("report_force");
    script(&harness, 2);
    harness.commit_scan();

    let _ = harness.service.dispatch(AppCommand::GenerateReport {
        force_refresh: false,
    });
    harness.pump_for("the first report", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Done { .. }))
    });

    let _ = harness.service.dispatch(AppCommand::GenerateReport {
        force_refresh: true,
    });
    let events = harness.pump_for("the regenerated report", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Done { .. }))
    });
    assert_eq!(
        report_deltas(&events),
        BODY,
        "a forced report streams instead of replaying the cache"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AppEvent::Report(ReportEvent::Cached { .. })))
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn cancelling_a_report_ends_it_without_a_body() {
    let mut harness = boot_ai("report_cancel");
    script(&harness, 1);
    let _hold = harness.mocks.ai.report.chat.hold();
    harness.commit_scan();

    let _ = harness.service.dispatch(AppCommand::GenerateReport {
        force_refresh: false,
    });
    harness.pump_for("the report to start", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Started { .. }))
    });
    assert!(
        harness
            .service
            .dispatch(AppCommand::CancelReport)
            .is_accepted()
    );
    let events = harness.pump_for("the cancellation", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Cancelled))
    });
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AppEvent::Report(ReportEvent::Done { .. }))),
        "a cancelled report never also completes"
    );
    assert!(!harness.service.snapshot().ai.report.generating);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_new_scan_invalidates_the_report_it_described() {
    let mut harness = boot_ai("report_invalidated");
    script(&harness, 2);
    harness.commit_scan();

    let _ = harness.service.dispatch(AppCommand::GenerateReport {
        force_refresh: false,
    });
    harness.pump_for("the report", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Done { .. }))
    });
    assert!(harness.service.snapshot().ai.report.text.is_some());

    // A replacement scan invalidates the moment its transaction opens.
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: wfdiag_native_diagnostics::ScanKind::Quick,
            })
            .is_accepted()
    );
    let events = harness.pump_for("the invalidation", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Invalidated))
    });
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Report(ReportEvent::Invalidated)))
    );
    assert!(
        harness.service.snapshot().ai.report.text.is_none(),
        "nothing stale stays on screen"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn changing_the_reported_windows_revision_invalidates_the_previous_report_and_cache() {
    let mocks = wfdiag_app::ports::mock::MockPorts::new();
    mocks.provider_backend.set_package_identity(true);
    let ready = |version: &str| wfdiag_native_ai_provider::ProviderProbeSnapshot {
        phi_silica_available: true,
        phi_silica_ready: true,
        phi_model_name: Some(format!("Test model ({version})")),
        ..Default::default()
    };
    mocks.provider_backend.set_probes(ready("1.0"));
    mocks.ai.report.chat.script(
        AIProvider::PhiSilica,
        vec![
            ScriptedTurn::text(BODY),
            ScriptedTurn::text("New model answer"),
        ],
    );
    let mut h = support::boot_ai_with("windows_model_change", mocks);
    h.commit_scan();
    let generate = || AppCommand::GenerateReport {
        force_refresh: false,
    };
    assert!(h.service.dispatch(generate()).is_accepted());
    h.pump_for("initial report", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Done { .. }))
    });
    assert_eq!(h.service.snapshot().ai.report.text.as_deref(), Some(BODY));
    for (version, stale) in [("1.0", false), ("2.0", true)] {
        h.mocks.provider_backend.set_probes(ready(version));
        assert!(
            h.service
                .dispatch(AppCommand::RequestProviderStatus)
                .is_accepted()
        );
        let events = h.pump_for("refreshed version", |event| {
            matches!(
                event,
                AppEvent::Provider(wfdiag_app::ProviderEvent::Status(_))
            )
        });
        assert_eq!(
            events
                .iter()
                .any(|e| matches!(e, AppEvent::Report(ReportEvent::Invalidated))),
            stale
        );
        assert_eq!(h.service.snapshot().ai.report.text.is_none(), stale);
    }
    assert!(h.service.dispatch(generate()).is_accepted());
    h.pump_for("fresh report", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Done { .. }))
    });
    assert!(!h.service.snapshot().ai.report.cached);
    assert_eq!(
        h.service.snapshot().ai.report.text.as_deref(),
        Some("New model answer")
    );
    h.shutdown(Duration::from_secs(2));
}

#[cfg(feature = "validation")]
#[test]
fn explicit_preview_report_stays_ondevice_with_foundry_available() {
    let mocks = wfdiag_app::ports::mock::MockPorts::new();
    mocks.provider_backend.set_package_identity(true);
    mocks
        .provider_backend
        .set_probes(wfdiag_native_ai_provider::ProviderProbeSnapshot {
            aion_available: true,
            aion_ready: true,
            aion_model_name: Some("Aion Instruct".to_string()),
            foundry_endpoint: Some("http://127.0.0.1:54321".to_string()),
            ..wfdiag_native_ai_provider::ProviderProbeSnapshot::default()
        });
    mocks
        .ai
        .report
        .chat
        .script(AIProvider::AionInstruct, vec![ScriptedTurn::text(BODY)]);
    let mut harness = support::boot_ai_with("report_aion", mocks);
    assert!(
        harness
            .service
            .dispatch(AppCommand::SetProviderPreference {
                preference: "aion_instruct".into()
            })
            .is_accepted()
    );
    harness.pump_for("set preview", |e| {
        matches!(
            e,
            AppEvent::Provider(wfdiag_app::ProviderEvent::PreferenceApplied { .. })
        )
    });
    harness.commit_scan();
    assert!(
        harness
            .service
            .dispatch(AppCommand::GenerateReport {
                force_refresh: false
            })
            .is_accepted()
    );
    let events = harness.pump_for("the Aion report", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Done { .. }))
    });
    let attribution = events
        .iter()
        .find_map(|event| match event {
            AppEvent::Report(ReportEvent::Done {
                provider,
                provider_use,
                ..
            }) => {
                assert_eq!(provider, "aion_instruct");
                Some(provider_use)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(attribution.provider_id, "aion_instruct");
    assert_eq!(
        attribution.execution_class,
        wfdiag_native_ai_chat::ProviderExecutionClass::OnDevice
    );
    assert_eq!(attribution.fallback_from, None);
    assert_eq!(
        harness.mocks.ai.report.chat.resolved(),
        vec![AIProvider::AionInstruct]
    );
    assert_eq!(report_deltas(&events), BODY);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn report_parked_before_provider_probe_runs_prerequisite_scan_and_completes() {
    let mocks = wfdiag_app::ports::mock::MockPorts::new();
    mocks
        .provider_backend
        .set_probes(wfdiag_native_ai_provider::ProviderProbeSnapshot {
            ollama_endpoint: Some("http://127.0.0.1:11434".to_string()),
            ..wfdiag_native_ai_provider::ProviderProbeSnapshot::default()
        });
    let mut harness = support::boot_with("report_parked_probe_and_scan", mocks);
    script(&harness, 1);

    // Neither provider status nor a scan exists yet: GenerateReport must park
    // on provider discovery, then launch a prerequisite Quick Scan, initialize
    // the lazy report worker, and finish with ReportEvent::Done.
    assert!(
        harness
            .service
            .dispatch(AppCommand::GenerateReport {
                force_refresh: false,
            })
            .is_accepted()
    );
    let events = harness.pump_for("parked report to complete after scan", |event| {
        matches!(event, AppEvent::Report(ReportEvent::Done { .. }))
    });
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Report(ReportEvent::Deferred { .. }))),
        "expected the report to defer while waiting for prerequisites"
    );
    assert_eq!(report_deltas(&events), BODY);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn cancel_report_cancels_a_parked_report_intent() {
    let mocks = wfdiag_app::ports::mock::MockPorts::new();
    mocks
        .provider_backend
        .set_probes(wfdiag_native_ai_provider::ProviderProbeSnapshot {
            ollama_endpoint: Some("http://127.0.0.1:11434".to_string()),
            ..wfdiag_native_ai_provider::ProviderProbeSnapshot::default()
        });
    let mut harness = support::boot_with("report_cancel_parked", mocks);
    assert!(
        harness
            .service
            .dispatch(AppCommand::GenerateReport {
                force_refresh: false,
            })
            .is_accepted()
    );
    assert!(
        harness
            .service
            .snapshot()
            .ai
            .pending_intent
            .as_ref()
            .is_some_and(wfdiag_app::domain::ai_intent::PendingAiIntent::is_report)
    );
    assert!(
        harness
            .service
            .dispatch(AppCommand::CancelReport)
            .is_accepted()
    );
    assert!(harness.service.snapshot().ai.pending_intent.is_none());
    let events = harness.pump_briefly();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Report(ReportEvent::Cancelled)))
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn stopping_a_prerequisite_does_not_restart_or_send_an_older_scan() {
    use wfdiag_app::{ChatEvent, ScanEvent};
    use wfdiag_native_diagnostics::ScanKind;
    for previous in [false, true] {
        for report in [true, false] {
            let mut h = boot_ai("stop_prerequisite");
            if previous {
                h.commit_scan();
            }
            let before = h.mocks.executor.executed();
            assert!(
                h.service
                    .dispatch(AppCommand::KeepNextScanPrivate(true))
                    .is_accepted()
            );
            if previous {
                assert!(
                    h.service
                        .dispatch(AppCommand::StartScan {
                            kind: ScanKind::Full
                        })
                        .is_accepted()
                );
            }
            let ask = if report {
                AppCommand::GenerateReport {
                    force_refresh: true,
                }
            } else {
                AppCommand::ChatSend {
                    prompt: "What is wrong with my PC?".into(),
                }
            };
            assert!(h.service.dispatch(ask).is_accepted());
            assert!(h.service.snapshot().scan_busy());
            assert!(h.service.snapshot().ai.pending_intent.is_some());
            assert!(h.service.dispatch(AppCommand::CancelScan).is_accepted());
            let mut events = h.pump_for("stopped prerequisite", |e| {
                matches!(e, AppEvent::Scan(ScanEvent::Cancelled))
            });
            events.extend(h.pump_briefly());
            assert_eq!(
                h.mocks.executor.executed(),
                before,
                "a stopped prerequisite cannot launch another scan"
            );
            assert!(!h.service.snapshot().scan_busy());
            assert!(h.service.snapshot().ai.pending_intent.is_none());
            assert_eq!(h.mocks.ai.chat.requests().len(), 0);
            assert_eq!(h.mocks.ai.report.chat.requests().len(), 0);
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(
                        (report, e),
                        (true, AppEvent::Report(ReportEvent::Cancelled))
                            | (false, AppEvent::Chat(ChatEvent::Cancelled))
                    ))
                    .count(),
                1
            );
            h.shutdown(Duration::from_secs(2));
        }
    }
}

#[test]
fn an_asynchronous_scan_start_failure_ends_the_deferred_request_once() {
    use wfdiag_app::ScanEvent;
    let mut h = boot_ai("fail_prerequisite");
    for id in ["os_info", "processor", "logical_disk"] {
        h.mocks.executor.remove_task(id);
    }
    assert!(
        h.service
            .dispatch(AppCommand::GenerateReport {
                force_refresh: false
            })
            .is_accepted()
    );
    let mut events = h.pump_for("refused prerequisite", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::StartFailed { .. }))
    });
    events.extend(h.pump_briefly());
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AppEvent::Scan(ScanEvent::StartFailed { .. })))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AppEvent::Report(ReportEvent::Failed { .. })))
            .count(),
        1
    );
    assert!(h.service.snapshot().ai.pending_intent.is_none());
    assert!(!h.service.snapshot().scan_busy());
    assert_eq!(h.mocks.ai.report.chat.requests().len(), 0);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn cancel_pending_only_stops_the_queued_domain() {
    use wfdiag_app::ChatEvent;
    for chat_running in [true, false] {
        let mut h = boot_ai("independent_cancel");
        h.commit_scan();
        let chat = || AppCommand::ChatSend {
            prompt: "Explain the latest result".into(),
        };
        let report = || AppCommand::GenerateReport {
            force_refresh: true,
        };
        let hold = if chat_running {
            h.mocks.ai.chat.script(
                AIProvider::Ollama,
                vec![ScriptedTurn::text("Still chatting")],
            );
            h.mocks.ai.chat.hold()
        } else {
            script(&h, 1);
            h.mocks.ai.report.chat.hold()
        };
        assert!(
            h.service
                .dispatch(if chat_running { chat() } else { report() })
                .is_accepted()
        );
        h.pump_for("active request", |e| {
            matches!(
                e,
                AppEvent::Chat(ChatEvent::Delta { .. })
                    | AppEvent::Report(ReportEvent::Delta { .. })
            )
        });
        assert!(
            h.service
                .dispatch(AppCommand::RequestProviderStatus)
                .is_accepted()
        );
        assert!(
            h.service
                .dispatch(if chat_running { report() } else { chat() })
                .is_accepted()
        );
        let intent = h.service.snapshot().ai.pending_intent.clone().unwrap();
        assert_eq!(intent.is_report(), chat_running);
        assert!(h.service.dispatch(intent.cancel_command()).is_accepted());
        assert!(h.service.snapshot().ai.pending_intent.is_none());
        let events = h.pump_briefly();
        let cancelled = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    AppEvent::Chat(ChatEvent::Cancelled) | AppEvent::Report(ReportEvent::Cancelled)
                )
            })
            .count();
        assert_eq!(cancelled, 1, "cancel only the pending request");
        assert_eq!(h.service.snapshot().ai.chat.streaming, chat_running);
        assert_eq!(h.service.snapshot().ai.report.generating, !chat_running);
        hold.cancel();
        h.pump_for("other work finishes", |ev| {
            matches!(
                ev,
                AppEvent::Chat(ChatEvent::Done { .. }) | AppEvent::Report(ReportEvent::Done { .. })
            )
        });
        h.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn report_tracks_the_committed_temp_finding_and_refreshes_its_cache() {
    let mut h = boot_ai("report_temp");
    h.mocks.environment.set_temp_file_count(Some(501));
    script(&h, 2);
    h.commit_scan();
    let generate = |h: &mut support::Harness| {
        assert!(
            h.service
                .dispatch(AppCommand::GenerateReport {
                    force_refresh: false
                })
                .is_accepted()
        );
        h.pump_for("report", |e| {
            matches!(e, AppEvent::Report(ReportEvent::Done { .. }))
        });
        h.mocks.ai.report.chat.prompts().pop().unwrap()
    };
    assert!(
        h.service
            .snapshot()
            .issues
            .iter()
            .any(|i| i.detected && i.id == "temp_files")
    );
    let first = generate(&mut h);
    assert!(first.contains("501 files") && first.contains("checks:1 detected"));
    h.mocks.environment.set_temp_file_count(Some(0));
    h.service.dispatch(AppCommand::RefreshIssues);
    let events = h.pump_for("updated findings", |e| {
        matches!(e, AppEvent::Issues(wfdiag_app::IssuesEvent::Updated { .. }))
    });
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AppEvent::Report(ReportEvent::Invalidated)))
    );
    let fresh = generate(&mut h);
    assert!(fresh.contains("checks:0 detected"));
    assert!(!fresh.contains("501 files"));
    assert_eq!(h.mocks.ai.report.chat.requests().len(), 2);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn timeout_followed_by_an_inconclusive_image_result_never_claims_recovery() {
    use wfdiag_app::ports::mock::{ScriptedExecutor, TaskScript};
    use wfdiag_native_issues::{CollectionStatus, windows_image};
    let mut mocks = support::ai_mocks();
    mocks.executor = ScriptedExecutor::with_tasks(&[windows_image::QUICK]);
    let mut h = support::boot_ai_with("image_report", mocks);
    let text = "Operation completed successfully.";
    let (status, repairable, message) = windows_image::parse_health_output(text);
    let unknown = serde_json::json!({
        "check":"CheckHealth","raw_output":text,"status":status,"repairable":repairable,"message":message
    });
    script(&h, 2);
    for result in [
        TaskScript::failed("timeout"),
        TaskScript::ok(unknown.to_string()),
        TaskScript::ok(r#"{"status":"Healthy"}"#),
    ] {
        h.mocks.environment.advance(1000);
        h.mocks.executor.script(windows_image::QUICK, result);
        assert!(
            h.service
                .dispatch(AppCommand::StartScan {
                    kind: wfdiag_native_diagnostics::ScanKind::Full
                })
                .is_accepted()
        );
        h.pump_until(
            |h, _| {
                h.service.snapshot().scan_overview.is_some()
                    && !h.service.snapshot().scan_busy()
                    && !h.service.snapshot().guidance.saving
            },
            "image scan",
        );
        let row = &h.service.snapshot().scan.results[0];
        if !row.success {
            continue;
        }
        let usable = row.status_for(windows_image::QUICK) == CollectionStatus::Succeeded;
        assert!(
            h.service
                .dispatch(AppCommand::GenerateReport {
                    force_refresh: true
                })
                .is_accepted()
        );
        h.pump_for("report", |e| {
            matches!(e, AppEvent::Report(ReportEvent::Done { .. }))
        });
        let prompt = h.mocks.ai.report.chat.prompts().pop().unwrap();
        assert_eq!(prompt.contains("change/recovered"), usable, "{prompt}");
        if !usable {
            assert!(
                prompt.contains("1 inconclusive") && prompt.contains("change/unknown"),
                "{prompt}"
            );
        }
    }
    assert_eq!(h.mocks.ai.report.chat.prompts().len(), 2);
    h.shutdown(Duration::from_secs(2));
}
