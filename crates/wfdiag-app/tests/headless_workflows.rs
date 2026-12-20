//! Real coordinator, scan and action workers. Only the provider reply,
//! collectors and final catalog execution are scripted.
mod support;

use std::time::Duration;
use support::{Harness, ai_mocks, boot_ai, boot_ai_with, start_with, tool_ai_mocks};
use wfdiag_app::{
    ActionEvent, AppCommand, AppEvent, ChatEvent, ScanEvent,
    domain::{
        tools::Target,
        workflow::{Decision, Operation, Phase, Workflow},
    },
    ports::{
        mock::{ScriptedExecutor, TaskScript},
        mock_ai::ScriptedTurn,
    },
};
use wfdiag_native_ai_provider::AIProvider;
use wfdiag_native_diagnostics::ScanKind;
use wfdiag_native_settings::{AppSettings, SettingsUpdate};

const TIMEOUT: Duration = Duration::from_secs(2);
const CPU: &str = "Check Task processor";
const OS: &str = "Check Task os_info";
const DISK: &str = "Check Task logical_disk";
const NETWORK: &str = "Check Task network_path";
const PROCESS: &str = "Open Manage a process";

fn accepted(h: &mut Harness, cmd: AppCommand) {
    let result = h.service.dispatch(cmd);
    assert!(result.is_accepted(), "{result:?}");
}
fn plan(h: &Harness) -> &Workflow {
    let ai = &h.service.snapshot().ai;
    ai.workflow.as_ref().unwrap_or_else(|| {
        panic!(
            "missing plan, chat text {:?}, error {:?}",
            ai.chat.text, ai.chat.error
        )
    })
}
fn decide(h: &mut Harness, decision: Decision) {
    let ticket = plan(h).ticket;
    accepted(h, AppCommand::Workflow { ticket, decision });
}
fn wait(h: &mut Harness, phase: Phase) -> Vec<AppEvent> {
    h.pump_until(
        |h, _| {
            h.service
                .snapshot()
                .ai
                .workflow
                .as_ref()
                .is_some_and(|p| p.phase == phase)
        },
        &format!("plan to reach {phase:?}"),
    )
}
fn end_chat(h: &mut Harness) -> Vec<AppEvent> {
    h.pump_for("provider response", |e| {
        matches!(
            e,
            AppEvent::Chat(ChatEvent::Done { .. } | ChatEvent::Failed { .. })
        )
    })
}
fn propose(h: &mut Harness, steps: &[&str]) {
    h.mocks
        .ai
        .chat
        .script(AIProvider::Ollama, vec![ScriptedTurn::plan(steps)]);
    accepted(
        h,
        AppCommand::PrepareWorkflow {
            prompt: steps.join(", then "),
        },
    );
    end_chat(h);
    assert_eq!(plan(h).phase, Phase::Review);
    assert_eq!(plan(h).steps.len(), steps.len());
}
fn action(h: &Harness, id: &str) -> String {
    format!(
        "Review {}",
        h.service
            .snapshot()
            .remediations
            .iter()
            .find(|item| item.id == id)
            .unwrap()
            .label
    )
}
fn started(events: &[AppEvent]) -> Vec<(ScanKind, usize)> {
    events
        .iter()
        .filter_map(|e| match e {
            AppEvent::Scan(ScanEvent::Started { kind, total, .. }) => Some((*kind, *total)),
            _ => None,
        })
        .collect()
}

#[test]
fn natural_language_batches_checks_waits_for_process_review_and_reports_real_results() {
    let mut h = boot_ai("plan_natural");
    h.mocks.ai.chat.script(
        AIProvider::Ollama,
        vec![ScriptedTurn::plan(&[OS, CPU, PROCESS, DISK])],
    );
    accepted(
        &mut h,
        AppCommand::ChatSend {
            prompt: "Check the OS and CPU, then open process actions and check the disk".into(),
        },
    );
    let chat = end_chat(&mut h);
    assert_eq!(plan(&h).phase, Phase::Review);
    assert!(!chat.iter().any(
        |e| matches!(e,AppEvent::Chat(ChatEvent::Delta{text}) if text.contains(r#""steps""#))
    ));
    assert_eq!(h.mocks.executor.executed().len(), 0);
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    let first = plan(&h).ticket;
    decide(&mut h, Decision::Advance);
    assert_eq!(plan(&h).phase, Phase::Checking);
    assert!(
        !h.service
            .dispatch(AppCommand::Workflow {
                ticket: first,
                decision: Decision::Advance
            })
            .is_accepted()
    );
    let events = wait(&mut h, Phase::Ready);
    assert_eq!(started(&events), [(ScanKind::Targeted, 2)]);
    assert_eq!(plan(&h).current, 2);
    assert!(
        plan(&h).steps[..2]
            .iter()
            .all(|s| s.outcome.as_ref().is_some_and(|v| v.contains("Collected")))
    );
    assert_eq!(h.mocks.executor.executed().len(), 2);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::Chat(ChatEvent::OpenWorkflowControl { .. })))
    );
    let session = h.service.snapshot().scan.session_id.clone();
    decide(&mut h, Decision::Advance);
    let handoff = wait(&mut h, Phase::AtControl);
    assert!(handoff.iter().any(|e| matches!(
        e,
        AppEvent::Chat(ChatEvent::OpenWorkflowControl {
            target: Target::ProcessActions
        })
    )));
    assert!(h.service.snapshot().processes.review.is_none());
    assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    assert_eq!(h.mocks.executor.executed().len(), 2);
    decide(&mut h, Decision::Advance);
    let events = wait(&mut h, Phase::Complete);
    assert_eq!(started(&events), [(ScanKind::Targeted, 1)]);
    assert_eq!(h.service.snapshot().scan.session_id, session);
    assert_eq!(h.service.snapshot().scan.results.len(), 3);
    assert!(plan(&h).report().contains("outcome not verified"));
    assert_eq!(h.mocks.ai.chat.requests().len(), 1, "results stay local");
    decide(&mut h, Decision::Close);
    assert!(h.service.snapshot().ai.workflow.is_none());
    assert!(
        h.service
            .snapshot()
            .ai
            .chat
            .text
            .starts_with("Plan finished")
    );
    assert!(
        h.service
            .snapshot()
            .ai
            .chat
            .text
            .contains("outcome not verified")
    );
    h.shutdown(TIMEOUT);
}

#[test]
fn planning_is_isolated_from_chat_tools_and_private_scan_context_even_on_tool_models() {
    let mut h = boot_ai_with("plan_isolated", tool_ai_mocks());
    h.commit_scan();
    let previous = h.mocks.executor.executed();
    h.mocks.ai.chat.script(
        AIProvider::CustomOpenAI,
        vec![
            ScriptedTurn::text("Earlier PRIVATE answer"),
            ScriptedTurn::plan(&["Scan Full scan", "Open Share or save"]),
            ScriptedTurn::text("Ordinary reply"),
        ],
    );
    accepted(
        &mut h,
        AppCommand::ChatSend {
            prompt: "PRIVATE prior question".into(),
        },
    );
    end_chat(&mut h);
    accepted(
        &mut h,
        AppCommand::PrepareWorkflow {
            prompt: "Prepare my requested STEPS".into(),
        },
    );
    end_chat(&mut h);
    assert_eq!(plan(&h).phase, Phase::Review);
    assert_eq!(h.mocks.executor.executed(), previous);
    let requests = h.mocks.ai.chat.requests();
    let planning = &requests[1];
    assert!(!requests[0].tools.is_empty());
    assert!(planning.tools.is_empty());
    assert_eq!(planning.messages.len(), 1);
    assert!(!format!("{planning:?}").contains("PRIVATE"));
    assert!(!format!("{planning:?}").contains("TEST-PC"));
    assert!(
        planning
            .system
            .as_deref()
            .unwrap()
            .contains("Scan Full scan")
    );
    decide(&mut h, Decision::Stop);
    decide(&mut h, Decision::Close);
    accepted(
        &mut h,
        AppCommand::ChatSend {
            prompt: "What did you mean?".into(),
        },
    );
    end_chat(&mut h);
    let text = format!("{:?}", h.mocks.ai.chat.requests()[2].messages);
    assert!(text.contains("PRIVATE"));
    assert!(!text.contains("requested STEPS"));
    assert!(!text.contains("steps\\\""));
    h.shutdown(TIMEOUT);
}

#[test]
fn bad_truncated_and_tool_bearing_drafts_cannot_become_executable_or_visible() {
    use wfdiag_native_ai_chat::FinishReason;
    let mut h = boot_ai_with("plan_rejected", tool_ai_mocks());
    for response in [
        ScriptedTurn::text(r#"{"steps":[0],"command":"NEVER-DISPLAY"}"#),
        ScriptedTurn::text("NEVER-DISPLAY"),
        ScriptedTurn {
            finished: Some(FinishReason::MaxTokens),
            ..ScriptedTurn::text(r#"{"steps":[1]}"#)
        },
        ScriptedTurn::tool(
            "1",
            "run_diagnostic",
            serde_json::json!({"task_id":"os_info"}),
        ),
        ScriptedTurn::text(&"x".repeat(2049)),
    ] {
        h.mocks
            .ai
            .chat
            .script(AIProvider::CustomOpenAI, vec![response]);
        accepted(
            &mut h,
            AppCommand::PrepareWorkflow {
                prompt: "Show my options".into(),
            },
        );
        let events = end_chat(&mut h);
        assert!(h.service.snapshot().ai.workflow.is_none());
        assert!(!format!("{events:?}").contains("NEVER-DISPLAY"));
        assert_eq!(h.mocks.executor.executed().len(), 0);
        assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    }
    h.shutdown(TIMEOUT);
}

#[test]
fn network_approval_is_once_per_step_and_does_not_authorize_following_checks() {
    let mut ports = ai_mocks();
    ports.executor = ScriptedExecutor::with_tasks(&["os_info", "network_path", "processor"]);
    let mut h = boot_ai_with("plan_network", ports);
    propose(&mut h, &[OS, NETWORK, CPU]);
    assert!(plan(&h).steps[1].detail.contains("outside"));
    decide(&mut h, Decision::Advance);
    wait(&mut h, Phase::Connectivity);
    assert_eq!(h.mocks.executor.executed(), ["os_info"]);
    assert!(plan(&h).status.contains("1.1.1.1"));
    let ticket = plan(&h).ticket;
    decide(&mut h, Decision::Advance);
    let events = wait(&mut h, Phase::Complete);
    assert_eq!(
        started(&events),
        [(ScanKind::Targeted, 1), (ScanKind::Targeted, 1)]
    );
    assert_eq!(
        h.mocks.executor.executed(),
        ["os_info", "network_path", "processor"]
    );
    assert!(!h.service.snapshot().settings.network_tests_enabled);
    assert!(
        !h.service
            .dispatch(AppCommand::Workflow {
                ticket,
                decision: Decision::Advance
            })
            .is_accepted()
    );
    decide(&mut h, Decision::Close);
    propose(&mut h, &[NETWORK]);
    decide(&mut h, Decision::Advance);
    assert_eq!(plan(&h).phase, Phase::Connectivity);
    decide(&mut h, Decision::Skip);
    assert_eq!(plan(&h).phase, Phase::Complete);
    assert_eq!(h.mocks.executor.executed().len(), 3);
    h.shutdown(TIMEOUT);
}

#[test]
fn changed_scan_policy_requires_a_fresh_review_before_network_decision() {
    let mut ports = ai_mocks();
    ports.executor = ScriptedExecutor::with_tasks(&["os_info", "network_path"]);
    let mut h = boot_ai_with("plan_policy", ports);
    propose(&mut h, &["Scan Full scan"]);
    assert!(!plan(&h).steps[0].detail.contains("outside"));
    accepted(
        &mut h,
        AppCommand::UpdateSetting(SettingsUpdate::NetworkTests(true)),
    );
    h.pump_until(
        |h, _| h.service.snapshot().settings.network_tests_enabled,
        "preference",
    );
    decide(&mut h, Decision::Advance);
    assert_eq!(plan(&h).phase, Phase::Review);
    assert!(plan(&h).steps[0].detail.contains("outside"));
    decide(&mut h, Decision::Advance);
    assert_eq!(plan(&h).phase, Phase::Connectivity);
    assert_eq!(h.mocks.executor.executed().len(), 0);
    decide(&mut h, Decision::Stop);
    assert_eq!(plan(&h).phase, Phase::Stopped);
    assert_eq!(h.mocks.executor.executed().len(), 0);
    h.shutdown(TIMEOUT);
}

#[test]
fn blocked_admin_check_does_not_silently_run_a_different_step() {
    let ports = ai_mocks();
    ports.executor.require_admin("processor");
    ports.system.set_info(Ok(wfdiag_native_system::SystemInfo {
        computer_name: "TEST-PC".into(),
        os_version: "Windows".into(),
        is_admin: false,
    }));
    let mut h = boot_ai_with("plan_admin", ports);
    propose(&mut h, &[CPU, OS]);
    decide(&mut h, Decision::Advance);
    assert_eq!(plan(&h).phase, Phase::Blocked);
    assert!(plan(&h).status.contains("administrator"));
    assert_eq!(h.mocks.executor.executed().len(), 0);
    decide(&mut h, Decision::Skip);
    assert_eq!(plan(&h).phase, Phase::Ready);
    decide(&mut h, Decision::Advance);
    wait(&mut h, Phase::Complete);
    assert_eq!(h.mocks.executor.executed(), ["os_info"]);
    assert!(plan(&h).report().contains("Skipped by you"));
    h.shutdown(TIMEOUT);
}

#[test]
fn a_real_repair_still_needs_both_broker_decisions_and_does_not_advance_past_review() {
    let mut h = boot_ai("plan_repair");
    h.commit_scan();
    let repair = action(&h, "clear_temp_files");
    propose(&mut h, &[&repair, PROCESS]);
    decide(&mut h, Decision::Advance);
    h.pump_for("proposal", |e| {
        matches!(e, AppEvent::Action(ActionEvent::Proposal { .. }))
    });
    assert_eq!(plan(&h).phase, Phase::Reviewing);
    let proposal_id = h
        .service
        .snapshot()
        .actions
        .review
        .as_ref()
        .unwrap()
        .proposal_id
        .clone();
    assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    accepted(
        &mut h,
        AppCommand::ApproveAction {
            proposal_id: proposal_id.clone(),
            confirm_repair: false,
        },
    );
    h.pump_for("repair confirmation", |e| {
        matches!(
            e,
            AppEvent::Action(ActionEvent::RepairConfirmationRequired { .. })
        )
    });
    assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    assert_eq!(plan(&h).phase, Phase::Reviewing);
    assert!(
        !h.service
            .dispatch(AppCommand::Workflow {
                ticket: plan(&h).ticket,
                decision: Decision::Advance
            })
            .is_accepted()
    );
    accepted(
        &mut h,
        AppCommand::ApproveAction {
            proposal_id,
            confirm_repair: true,
        },
    );
    let events = wait(&mut h, Phase::Ready);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::Chat(ChatEvent::OpenWorkflowControl { .. })))
    );
    assert_eq!(h.mocks.ai.actions.executed(), ["clear_temp_files"]);
    assert_eq!(plan(&h).current, 1);
    assert!(
        plan(&h).steps[0]
            .outcome
            .as_ref()
            .unwrap()
            .contains("completed")
    );
    h.shutdown(TIMEOUT);
}

#[test]
fn enabling_existing_automation_does_not_bypass_plan_review_or_run_after_a_plan_scan() {
    let ports = ai_mocks();
    ports.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"C:","FreeSpace":1,"Size":100}]"#),
    );
    ports.settings_storage.seed(
        serde_json::to_vec(&AppSettings {
            assistant_may_run_safe_fixes: true,
            auto_fix_safe_issues: true,
            ..Default::default()
        })
        .unwrap(),
    );
    let mut h = boot_ai_with("plan_automatic", ports);
    let repair = action(&h, "flush_dns");
    propose(&mut h, &["Scan Full scan", &repair]);
    assert!(h.service.snapshot().settings.auto_fix_safe_issues);
    decide(&mut h, Decision::Advance);
    let events = wait(&mut h, Phase::Ready);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::Action(ActionEvent::SafeFixesPlanned { .. })))
    );
    assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    assert!(
        plan(&h).steps[0]
            .outcome
            .as_deref()
            .unwrap()
            .contains("collected")
    );
    decide(&mut h, Decision::Advance);
    h.pump_for("manual proposal", |e| {
        matches!(e, AppEvent::Action(ActionEvent::Proposal { .. }))
    });
    assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    let proposal_id = h
        .service
        .snapshot()
        .actions
        .review
        .as_ref()
        .unwrap()
        .proposal_id
        .clone();
    decide(&mut h, Decision::Stop);
    h.pump_for("dismiss preview", |e| {
        matches!(e, AppEvent::Action(ActionEvent::Discarded { .. }))
    });
    assert!(h.service.snapshot().actions.review.is_none());
    let _ = h.service.dispatch(AppCommand::ApproveAction {
        proposal_id,
        confirm_repair: true,
    });
    h.pump_briefly();
    assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    assert_eq!(plan(&h).phase, Phase::Stopped);
    h.shutdown(TIMEOUT);
}

#[test]
fn stopping_while_a_preview_is_being_prepared_discards_the_late_preview() {
    let mut h = boot_ai("plan_late_review");
    h.commit_scan();
    let repair = action(&h, "flush_dns");
    propose(&mut h, &[&repair]);
    decide(&mut h, Decision::Advance);
    decide(&mut h, Decision::Stop);
    decide(&mut h, Decision::Close);
    let events = h.pump_for("late proposal discarded", |e| {
        matches!(e, AppEvent::Action(ActionEvent::Discarded { .. }))
    });
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::Action(ActionEvent::Proposal { .. })))
    );
    assert!(h.service.snapshot().actions.review.is_none());
    assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    h.shutdown(TIMEOUT);
}

#[test]
fn a_missing_finding_cannot_be_swapped_for_an_unrelated_repair() {
    let mut h = boot_ai("plan_conditional");
    h.commit_scan();
    let item = h
        .service
        .snapshot()
        .remediations
        .iter()
        .find(|r| {
            !r.maintenance
                && !h
                    .service
                    .snapshot()
                    .issues
                    .iter()
                    .any(|i| i.remediation.as_ref().is_some_and(|it| it.id == r.id))
        })
        .unwrap();
    let id = item.id.clone();
    let label = action(&h, &id);
    propose(&mut h, &[&label]);
    assert_eq!(plan(&h).steps[0].operation, Operation::Review(id));
    decide(&mut h, Decision::Advance);
    assert_eq!(plan(&h).phase, Phase::Blocked);
    assert!(plan(&h).status.contains("finding"));
    assert!(h.service.snapshot().actions.review.is_none());
    assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    h.shutdown(TIMEOUT);
}

#[test]
fn a_failed_reading_pauses_before_the_next_scan_and_a_stop_prevents_it() {
    let ports = ai_mocks();
    ports
        .executor
        .script("processor", TaskScript::failed("unavailable"));
    let mut h = boot_ai_with("plan_incomplete", ports);
    propose(&mut h, &[CPU, "Scan Full scan"]);
    decide(&mut h, Decision::Advance);
    wait(&mut h, Phase::Ready);
    assert!(
        plan(&h).steps[0]
            .outcome
            .as_ref()
            .unwrap()
            .contains("No conclusive")
    );
    decide(&mut h, Decision::Stop);
    h.pump_briefly();
    assert_eq!(h.mocks.executor.executed(), ["processor"]);
    assert!(plan(&h).report().contains("Not completed"));
    h.shutdown(TIMEOUT);
}

#[test]
fn stop_during_collection_preserves_the_base_and_retires_the_plan_ticket() {
    let mut h = boot_ai("plan_stop");
    h.commit_scan();
    let base = h.service.snapshot().scan.session_id.clone();
    let held = h.mocks.executor.hold("processor");
    propose(&mut h, &[CPU, "Scan Full scan"]);
    decide(&mut h, Decision::Advance);
    h.pump_until(|_, _| held.try_recv().is_ok(), "held collection");
    decide(&mut h, Decision::Stop);
    h.mocks.executor.release();
    h.pump_until(
        |h, _| !h.service.snapshot().scan_busy(),
        "stopped collection",
    );
    assert_eq!(plan(&h).phase, Phase::Stopped);
    assert_eq!(h.service.snapshot().scan.session_id, base);
    let old = plan(&h).ticket;
    decide(&mut h, Decision::Close);
    propose(&mut h, &[OS]);
    assert!(
        !h.service
            .dispatch(AppCommand::Workflow {
                ticket: old,
                decision: Decision::Advance
            })
            .is_accepted()
    );
    accepted(&mut h, AppCommand::ChatReset);
    assert!(h.service.snapshot().ai.workflow.is_none());
    h.shutdown(TIMEOUT);
}

#[test]
fn the_cloud_sees_only_a_reviewed_request_and_the_local_menu() {
    let ports = tool_ai_mocks();
    let mut h = start_with(
        "plan_cloud",
        ports,
        wfdiag_app::AppConfig::with_interactive_ai_review,
    );
    accepted(
        &mut h,
        AppCommand::Start {
            startup_scan: false,
        },
    );
    accepted(&mut h, AppCommand::RequestProviderStatus);
    h.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            s.provider_status.is_some() && !s.settings_loading && s.system_info.is_some()
        },
        "cloud ready",
    );
    h.commit_scan();
    h.mocks.ai.chat.script(
        AIProvider::CustomOpenAI,
        vec![ScriptedTurn::plan(&["Scan Quick scan"])],
    );
    accepted(
        &mut h,
        AppCommand::PrepareWorkflow {
            prompt: "Check my PC".into(),
        },
    );
    let review = h.service.snapshot().ai.review.as_ref().unwrap();
    assert!(review.source.is_none());
    assert_eq!(review.prompt.as_deref(), Some("Check my PC"));
    assert!(h.mocks.ai.chat.requests().is_empty());
    accepted(&mut h, AppCommand::ReviewAiRequest { accepted: true });
    end_chat(&mut h);
    assert_eq!(plan(&h).phase, Phase::Review);
    assert!(h.mocks.ai.chat.requests()[0].tools.is_empty());
    assert!(!format!("{:?}", h.mocks.ai.chat.requests()).contains("TEST-PC"));
    h.shutdown(TIMEOUT);
}

#[test]
fn direct_scan_requests_are_local_and_still_require_a_fresh_review() {
    let mut h = boot_ai("plan_direct");
    for (prompt, kind) in [
        ("Run a Full Scan.", ScanKind::Full),
        ("Could you please start a quick scan?", ScanKind::Quick),
    ] {
        let before = h.mocks.executor.executed();
        accepted(
            &mut h,
            AppCommand::ChatSend {
                prompt: prompt.into(),
            },
        );
        assert_eq!(plan(&h).phase, Phase::Review);
        assert_eq!(plan(&h).steps.len(), 1);
        assert_eq!(plan(&h).steps[0].operation, Operation::Scan(kind));
        assert_eq!(h.mocks.executor.executed(), before);
        assert!(h.service.snapshot().ai.review.is_none());
        assert!(
            h.service
                .drain()
                .iter()
                .any(|e| matches!(e, AppEvent::Chat(ChatEvent::LocalPlan { .. })))
        );
        decide(&mut h, Decision::Advance);
        let events = wait(&mut h, Phase::Complete);
        assert_eq!(started(&events), [(kind, 3)]);
        assert!(plan(&h).report().contains("3 collected"));
        decide(&mut h, Decision::Close);
    }
    assert_eq!(h.mocks.ai.chat.requests().len(), 0);
    h.shutdown(TIMEOUT);
}

#[test]
fn asking_to_stop_an_external_scan_only_opens_the_control() {
    let mut h = boot_ai("plan_progress");
    let held = h.mocks.executor.hold("os_info");
    accepted(
        &mut h,
        AppCommand::StartScan {
            kind: ScanKind::Full,
        },
    );
    h.pump_until(|_, _| held.try_recv().is_ok(), "active external scan");
    accepted(
        &mut h,
        AppCommand::ChatSend {
            prompt: "Stop the scan".into(),
        },
    );
    decide(&mut h, Decision::Advance);
    let events = wait(&mut h, Phase::AtControl);
    assert!(events.iter().any(|e| matches!(
        e,
        AppEvent::Chat(ChatEvent::OpenWorkflowControl {
            target: Target::Progress
        })
    )));
    decide(&mut h, Decision::Stop);
    assert!(h.service.snapshot().scan_busy());
    h.mocks.executor.release();
    h.pump_for("unrelated scan completes", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::Committed { .. }))
    });
    assert_eq!(h.mocks.ai.chat.requests().len(), 0);
    h.shutdown(TIMEOUT);
}

#[test]
fn completed_steps_show_only_current_local_readings_without_device_labels() {
    let ports = ai_mocks();
    ports.executor.script("logical_disk",TaskScript::ok(r#"[{"Name":"C:","FreeSpace":2000000000,"Size":100000000000,"VolumeName":"PRIVATE-VOLUME"}]"#));
    let mut h = boot_ai_with("plan_readings", ports);
    propose(&mut h, &[DISK]);
    decide(&mut h, Decision::Advance);
    wait(&mut h, Phase::Complete);
    let result = plan(&h).report();
    assert!(result.contains("free of"), "{result}");
    assert!(result.contains("2%") || result.contains("2.0%"), "{result}");
    assert!(!result.contains("PRIVATE-VOLUME"));
    assert_eq!(h.mocks.ai.chat.requests().len(), 1);
    h.shutdown(TIMEOUT);
}

#[test]
fn ordinary_chat_prerequisites_never_start_automatic_repairs() {
    let ports = ai_mocks();
    ports.settings_storage.seed(
        serde_json::to_vec(&AppSettings {
            auto_fix_safe_issues: true,
            ..Default::default()
        })
        .unwrap(),
    );
    let mut h = boot_ai_with("plan_prerequisite", ports);
    h.mocks
        .ai
        .chat
        .script(AIProvider::Ollama, vec![ScriptedTurn::text("Ready")]);
    accepted(
        &mut h,
        AppCommand::ChatSend {
            prompt: "Why did my PC shut down unexpectedly?".into(),
        },
    );
    let events = end_chat(&mut h);
    assert_eq!(started(&events), [(ScanKind::Quick, 3)]);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::Action(ActionEvent::SafeFixesPlanned { .. })))
    );
    assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    assert!(h.service.snapshot().settings.auto_fix_safe_issues);
    h.shutdown(TIMEOUT);
}

#[test]
fn cancelling_a_provider_draft_discards_every_partial_step() {
    let mut h = boot_ai("plan_partial");
    h.mocks
        .ai
        .chat
        .script(AIProvider::Ollama, vec![ScriptedTurn::plan(&[CPU, DISK])]);
    let pending = h.mocks.ai.chat.hold();
    accepted(
        &mut h,
        AppCommand::PrepareWorkflow {
            prompt: "Check memory and free space".into(),
        },
    );
    h.pump_until(
        |h, _| h.mocks.ai.chat.requests().len() == 1,
        "the provider is streaming",
    );
    assert!(h.service.snapshot().ai.workflow.is_none());
    assert_eq!(h.service.snapshot().ai.chat.text, "");
    accepted(&mut h, AppCommand::ChatCancel);
    h.pump_for("draft cancelled", |e| {
        matches!(e, AppEvent::Chat(ChatEvent::Cancelled))
    });
    pending.cancel();
    h.pump_briefly();
    assert!(h.service.snapshot().ai.workflow.is_none());
    assert_eq!(h.mocks.executor.executed().len(), 0);
    h.shutdown(TIMEOUT);
}
