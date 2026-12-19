//! Per-task analysis, issue prioritisation, and the fix plan — including the
//! only route a plan may take toward execution: through the action broker's
//! own staging, naming nothing but catalog ids.

mod support;

use std::time::Duration;
use support::{Harness, ai_mocks, boot_ai_with};
use wfdiag_app::ports::mock::TaskScript;
use wfdiag_app::ports::mock_ai::ScriptedAnalysisOutcome;
use wfdiag_app::{
    ActionEvent, AnalysisEvent, AppCommand, AppEvent, FixPlanEvent, PrioritizationEvent,
};
use wfdiag_native_ai_analysis::ValidatedFixPlan;
use wfdiag_native_ai_chat::ProviderUse;
use wfdiag_native_ai_provider::AIProvider;
use wfdiag_native_issues::{FixPlanEntry, IssueStatus};
use wfdiag_native_remediation::RemediationTier;

/// A scan whose `logical_disk` output trips the low-disk detector, which is
/// what gives prioritisation and the fix plan a real detected issue to work
/// from.
fn boot_with_detected_issue(label: &str) -> Harness {
    let mut mocks = ai_mocks();
    mocks.executor = wfdiag_app::ports::mock::ScriptedExecutor::with_tasks(&[
        "os_info",
        "processor",
        "logical_disk",
        "disk_usage",
    ]);
    mocks
        .executor
        .script("disk_usage", TaskScript::ok(support::TEMP_USAGE));
    mocks.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"C:","FreeSpace":"5000000000","Size":"100000000000"}]"#),
    );
    let mut harness = boot_ai_with(label, mocks);
    harness.commit_scan();
    assert!(
        harness
            .service
            .snapshot()
            .issues
            .iter()
            .any(|issue| issue.id == "low_disk_space" && issue.status == IssueStatus::Detected),
        "the scripted evidence must produce a detected issue"
    );
    harness
}

#[test]
fn a_diagnostic_is_interpreted_without_reaching_the_network() {
    let mut harness = boot_with_detected_issue("analysis_task");
    harness.mocks.ai.analysis.script_analysis(
        "logical_disk",
        ScriptedAnalysisOutcome::completed("C: is nearly full."),
    );

    assert!(
        harness
            .service
            .dispatch(AppCommand::AnalyzeDiagnostic {
                task_id: "logical_disk".to_string(),
                force_refresh: false,
            })
            .is_accepted()
    );
    let events = harness.pump_for("the interpretation", |event| {
        matches!(event, AppEvent::Analysis(AnalysisEvent::Completed { .. }))
    });

    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Analysis(AnalysisEvent::Started { .. })))
    );
    let interpretation = events
        .iter()
        .find_map(|event| match event {
            AppEvent::Analysis(AnalysisEvent::Completed { interpretation, .. }) => {
                Some(interpretation.as_str())
            }
            _ => None,
        })
        .expect("the analysis completed");
    assert_eq!(interpretation, "C: is nearly full.");
    assert_eq!(
        harness.mocks.ai.analysis.grounding_flags(),
        [false],
        "live grounding is off by default and the request says so"
    );
    let snapshot = harness.service.snapshot();
    let entry = snapshot
        .ai
        .analyses
        .get("logical_disk")
        .expect("the read model carries the interpretation");
    assert!(!entry.busy);
    assert_eq!(entry.interpretation.as_deref(), Some("C: is nearly full."));
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_streaming_result_cannot_be_interpreted_and_outlive_a_stopped_scan() {
    let mut harness = boot_with_detected_issue("analysis_stopped_scan");
    harness.mocks.ai.analysis.script_analysis(
        "logical_disk",
        ScriptedAnalysisOutcome::completed("Describes the discarded scan."),
    );
    let committed = harness.service.snapshot().scan.session_id.clone();
    // Hold the last task so the replacement's `logical_disk` row streams in.
    let _started = harness.mocks.executor.hold("disk_usage");
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: wfdiag_native_diagnostics::ScanKind::Quick,
            })
            .is_accepted()
    );
    harness.pump_until(
        |h, _| {
            let scan = &h.service.snapshot().scan;
            scan.session_id != committed
                && scan.results.iter().any(|row| {
                    row.task_id == "logical_disk"
                        && scan.session_id.as_deref() == Some(row.session_id.as_str())
                })
        },
        "the replacement row",
    );
    let outcome = harness.service.dispatch(AppCommand::AnalyzeDiagnostic {
        task_id: "logical_disk".to_string(),
        force_refresh: false,
    });
    // Let the analysis (if accepted) finish against the streamed row, then
    // stop the scan. Release before asserting so a failure cannot hang.
    harness.pump_briefly();
    let stopped = harness.service.dispatch(AppCommand::CancelScan);
    harness.mocks.executor.release();
    assert!(stopped.is_accepted());
    harness.pump_for("the stopped scan", |event| {
        matches!(event, AppEvent::Scan(wfdiag_app::ScanEvent::Cancelled))
    });
    harness.pump_briefly();
    assert!(
        outcome.rejection().is_some(),
        "evidence that is still streaming cannot be interpreted: {outcome:?}"
    );
    let snapshot = harness.service.snapshot();
    assert_eq!(
        snapshot.scan.session_id, committed,
        "the committed scan is back"
    );
    assert!(
        snapshot
            .ai
            .analyses
            .get("logical_disk")
            .is_none_or(|entry| entry.interpretation.is_none()),
        "no interpretation of the discarded result survives"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn analysis_and_prioritization_share_one_slot_and_prioritization_ranks_detected_issues() {
    let mut harness = boot_with_detected_issue("analysis_priority");
    harness
        .mocks
        .ai
        .analysis
        .script_prioritization(ScriptedAnalysisOutcome::completed("1. Free disk space"));

    assert!(
        harness
            .service
            .dispatch(AppCommand::PrioritizeIssues {
                force_refresh: false,
            })
            .is_accepted()
    );
    let events = harness.pump_for("the ranking", |event| {
        matches!(
            event,
            AppEvent::Prioritization(PrioritizationEvent::Completed { .. })
        )
    });
    let ranking = events
        .iter()
        .find_map(|event| match event {
            AppEvent::Prioritization(PrioritizationEvent::Completed { ranking, .. }) => {
                Some(ranking.as_str())
            }
            _ => None,
        })
        .expect("prioritisation completed");
    assert_eq!(ranking, "1. Free disk space");
    assert_eq!(harness.mocks.ai.analysis.prioritized(), 1);
    assert_eq!(
        harness.service.snapshot().ai.prioritization.text.as_deref(),
        Some("1. Free disk space")
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_validated_fix_plan_names_only_catalog_ids_and_stages_through_the_broker() {
    let mut harness = boot_with_detected_issue("fix_plan");
    harness.mocks.ai.fix_plan.script(ValidatedFixPlan {
        entries: vec![FixPlanEntry {
            issue_id: "low_disk_space".to_string(),
            remediation_id: "clear_temp_files".to_string(),
            rationale: "C: is under 10% free".to_string(),
            tier: RemediationTier::Repair,
        }],
        notes: "One safe action.".to_string(),
        provider_use: ProviderUse::for_provider(AIProvider::Ollama, None),
        scan_fingerprint: String::new(),
        catalog_fingerprint: String::new(),
    });

    assert!(
        harness
            .service
            .dispatch(AppCommand::GenerateFixPlan)
            .is_accepted()
    );
    let events = harness.pump_for("the plan", |event| {
        matches!(event, AppEvent::FixPlan(FixPlanEvent::Completed { .. }))
    });
    let plan = events
        .iter()
        .find_map(|event| match event {
            AppEvent::FixPlan(FixPlanEvent::Completed { plan }) => Some(plan.clone()),
            _ => None,
        })
        .expect("a plan arrived");
    assert_eq!(plan.entries.len(), 1);
    let entry = &plan.entries[0];
    assert!(
        wfdiag_native_remediation::remediation::find(&entry.remediation_id).is_some(),
        "a plan may only ever name a compile-time catalog id"
    );

    // The only route from a plan to execution: the user stages the named id
    // through the broker, which revalidates it against live evidence.
    assert!(
        harness
            .service
            .dispatch(AppCommand::PrepareRemediation {
                remediation_id: entry.remediation_id.clone(),
                issue_id: Some(entry.issue_id.clone()),
            })
            .is_accepted()
    );
    let staged = harness.pump_for("the staged proposal", |event| {
        matches!(event, AppEvent::Action(ActionEvent::Proposal { .. }))
    });
    let proposal = staged
        .iter()
        .find_map(|event| match event {
            AppEvent::Action(ActionEvent::Proposal { proposal }) => Some(proposal.clone()),
            _ => None,
        })
        .expect("the broker staged the plan's action");
    assert_eq!(proposal.actions.len(), 1);
    assert_eq!(proposal.actions[0].remediation.id, "clear_temp_files");
    assert_eq!(
        proposal.actions[0].issue_id.as_deref(),
        Some("low_disk_space")
    );
    assert!(
        harness.mocks.ai.actions.executed().is_empty(),
        "staging is not execution"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_plan_generated_against_evidence_that_moved_on_is_discarded() {
    let mut harness = boot_with_detected_issue("fix_plan_stale");
    harness.mocks.ai.fix_plan.script(ValidatedFixPlan {
        entries: vec![FixPlanEntry {
            issue_id: "low_disk_space".to_string(),
            remediation_id: "open_disk_cleanup".to_string(),
            rationale: "stale".to_string(),
            tier: RemediationTier::OpenTool,
        }],
        notes: String::new(),
        provider_use: ProviderUse::for_provider(AIProvider::Ollama, None),
        // The scripted worker overwrites these from the request, so a plan is
        // stale only when the evidence changes underneath it.
        scan_fingerprint: String::new(),
        catalog_fingerprint: String::new(),
    });
    harness.mocks.ai.analysis.hold();

    assert!(
        harness
            .service
            .dispatch(AppCommand::GenerateFixPlan)
            .is_accepted()
    );
    harness.pump_for("the plan", |event| {
        matches!(event, AppEvent::FixPlan(FixPlanEvent::Completed { .. }))
    });
    assert!(harness.service.snapshot().ai.fix_plan.plan.is_some());

    // New evidence invalidates the plan it described.
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: wfdiag_native_diagnostics::ScanKind::Quick,
            })
            .is_accepted()
    );
    harness.pump_for("the invalidation", |event| {
        matches!(event, AppEvent::FixPlan(FixPlanEvent::Invalidated))
    });
    assert!(harness.service.snapshot().ai.fix_plan.plan.is_none());
    harness.shutdown(Duration::from_secs(2));
}
#[test]
fn a_failed_analysis_surfaces_the_typed_failure_with_its_retry_flag() {
    let mut harness = boot_with_detected_issue("analysis_task");
    harness.mocks.ai.analysis.script_analysis(
        "logical_disk",
        ScriptedAnalysisOutcome::Failed {
            message: "the local model did not answer".to_string(),
            retryable: true,
        },
    );

    assert!(
        harness
            .service
            .dispatch(AppCommand::AnalyzeDiagnostic {
                task_id: "logical_disk".to_string(),
                force_refresh: false,
            })
            .is_accepted()
    );
    let events = harness.pump_for("the analysis failure", |event| {
        matches!(event, AppEvent::Analysis(AnalysisEvent::Failed { .. }))
    });

    assert!(events.iter().any(|event| matches!(
        event,
        AppEvent::Analysis(AnalysisEvent::Failed {
            message, retryable: true, ..
        }) if message == "the local model did not answer"
    )));
    let snapshot = harness.service.snapshot();
    let entry = snapshot
        .ai
        .analyses
        .get("logical_disk")
        .expect("the read model keeps the failed entry");
    assert!(!entry.busy, "the slot must free for a retry");
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_failed_prioritization_surfaces_the_typed_failure_with_its_retry_flag() {
    let mut harness = boot_with_detected_issue("analysis_task");
    harness
        .mocks
        .ai
        .analysis
        .script_prioritization(ScriptedAnalysisOutcome::Failed {
            message: "prioritisation transport failed".to_string(),
            retryable: false,
        });

    assert!(
        harness
            .service
            .dispatch(AppCommand::PrioritizeIssues {
                force_refresh: false
            })
            .is_accepted()
    );
    let events = harness.pump_for("the prioritisation failure", |event| {
        matches!(
            event,
            AppEvent::Prioritization(PrioritizationEvent::Failed { .. })
        )
    });

    assert!(events.iter().any(|event| matches!(
        event,
        AppEvent::Prioritization(PrioritizationEvent::Failed {
            message, retryable: false, ..
        }) if message == "prioritisation transport failed"
    )));
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_failed_fix_plan_surfaces_the_typed_failure_with_its_retry_flag() {
    let mut harness = boot_with_detected_issue("analysis_task");
    harness
        .mocks
        .ai
        .fix_plan
        .script_failure("the planner did not answer", true);

    assert!(
        harness
            .service
            .dispatch(AppCommand::GenerateFixPlan)
            .is_accepted()
    );
    let events = harness.pump_for("the fix-plan failure", |event| {
        matches!(event, AppEvent::FixPlan(FixPlanEvent::Failed { .. }))
    });

    assert!(events.iter().any(|event| matches!(
        event,
        AppEvent::FixPlan(FixPlanEvent::Failed {
            message, retryable: true, ..
        }) if message == "the planner did not answer"
    )));
    harness.shutdown(Duration::from_secs(2));
}
