//! The automation layer: safe fixes run without a review, everything else
//! waits for the user. The broker under test is the shipping one; only
//! catalog execution is a recorder.

mod support;

use std::time::Duration;
use support::{Harness, ai_mocks, boot_ai_with};
use wfdiag_app::ports::AuditKind;
use wfdiag_app::ports::mock::{ScriptedExecutor, TaskScript};
use wfdiag_app::{
    ActionEvent, AppCommand, AppEvent, IssuesEvent, SafeFixOrigin, ScanEvent, SettingsEvent,
};
use wfdiag_native_diagnostics::ScanKind;
use wfdiag_native_issues::auto_fix::DeferReason;
use wfdiag_native_settings::SettingsUpdate;

/// Defender health with stale definitions: `defender_definitions_stale` maps
/// to `update_defender_signatures`, an `AutoSafe`, non-admin catalog action.
const STALE_DEFENDER: &str = r#"{"defender": {"AMRunningMode": "Normal", "RealTimeProtectionEnabled": true, "AntivirusSignatureAge": 12, "QuickScanAge": 3, "FullScanAge": 60}}"#;
const FRESH_DEFENDER: &str = r#"{"defender": {"AMRunningMode": "Normal", "RealTimeProtectionEnabled": true, "AntivirusSignatureAge": 1, "QuickScanAge": 3, "FullScanAge": 60}}"#;
/// Low disk: `low_disk_space` maps to `clear_temp_files`, a Repair.
const LOW_DISK: &str = r#"[{"Name":"C:","FreeSpace":"5000000000","Size":"100000000000"}]"#;
const HEALTHY_DISK: &str = r#"[{"Name":"C:","FreeSpace":"50000000000","Size":"100000000000"}]"#;

fn boot_with_findings(label: &str, defender: &str, disk: &str) -> Harness {
    let mut mocks = ai_mocks();
    // The default scripted catalog has no Defender task; add it so the
    // stale-definitions rule can fire.
    mocks.executor = ScriptedExecutor::with_tasks(&[
        "os_info",
        "processor",
        "logical_disk",
        "defender_health",
        "disk_usage",
    ]);
    if disk == LOW_DISK {
        mocks
            .executor
            .script("disk_usage", TaskScript::ok(support::TEMP_USAGE));
    }
    mocks
        .executor
        .script("defender_health", TaskScript::ok(defender));
    mocks.executor.script("logical_disk", TaskScript::ok(disk));
    let mut harness = boot_ai_with(label, mocks);
    harness.commit_scan();
    harness
}

fn enable(harness: &mut Harness, update: SettingsUpdate) {
    assert!(
        harness
            .service
            .dispatch(AppCommand::UpdateSetting(update))
            .is_accepted()
    );
    harness.pump_for("the setting", |event| {
        matches!(event, AppEvent::Settings(SettingsEvent::Updated { .. }))
    });
}

fn finished(events: &[AppEvent]) -> Option<(SafeFixOrigin, usize, usize)> {
    events.iter().find_map(|event| match event {
        AppEvent::Action(ActionEvent::SafeFixesFinished {
            origin,
            runs,
            succeeded,
            ..
        }) => Some((*origin, *runs, *succeeded)),
        _ => None,
    })
}

/// The planned remediation ids and the deferred `(issue, reason)` pairs.
type PlannedFixes = (Vec<String>, Vec<(String, DeferReason)>);

fn planned(events: &[AppEvent]) -> Option<PlannedFixes> {
    events.iter().find_map(|event| match event {
        AppEvent::Action(ActionEvent::SafeFixesPlanned {
            actions, deferred, ..
        }) => Some((
            actions
                .iter()
                .map(|action| action.remediation_id.clone())
                .collect(),
            deferred
                .iter()
                .map(|deferred| (deferred.issue_id.clone(), deferred.reason))
                .collect(),
        )),
        _ => None,
    })
}

fn no_review_was_opened(events: &[AppEvent]) -> bool {
    !events.iter().any(|event| {
        matches!(
            event,
            AppEvent::Action(
                ActionEvent::Proposal { .. } | ActionEvent::RepairConfirmationRequired { .. }
            )
        )
    })
}

#[test]
fn run_safe_fixes_runs_the_safe_fix_defers_the_repair_and_re_detects() {
    let mut harness = boot_with_findings("automation_user", STALE_DEFENDER, LOW_DISK);
    // The fix "worked": the next detection pass sees fresh definitions.
    harness
        .mocks
        .executor
        .script("defender_health", TaskScript::ok(FRESH_DEFENDER));

    let outcome = harness.service.dispatch(AppCommand::RunSafeFixes);
    assert!(
        outcome.is_accepted(),
        "{outcome:?}; detected: {:?}",
        harness
            .service
            .snapshot()
            .issues
            .iter()
            .filter(|issue| issue.detected)
            .map(|issue| (
                issue.id.clone(),
                issue.remediation.as_ref().map(|r| r.id.clone())
            ))
            .collect::<Vec<_>>()
    );
    let events = harness.pump_for("the automation to finish", |event| {
        matches!(
            event,
            AppEvent::Action(ActionEvent::SafeFixesFinished { .. })
        )
    });
    assert_verified_case(&harness);
    let (actions, deferred) = planned(&events).expect("a plan was announced");
    assert_eq!(actions, ["update_defender_signatures"]);
    assert_eq!(
        deferred,
        [("low_disk_space".to_string(), DeferReason::NeedsConfirmation)],
        "a Repair is reported, never run"
    );
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        ["update_defender_signatures"]
    );
    assert!(
        no_review_was_opened(&events),
        "a safe fix runs without a review surface"
    );
    assert_eq!(finished(&events), Some((SafeFixOrigin::User, 1, 1)));
    // The run was verified: the fixed issue's source task was re-collected
    // and the fresh projection no longer detects it, while the deferred
    // repair is still on the list for the user.
    let verified = events
        .iter()
        .find_map(|event| match event {
            AppEvent::Action(ActionEvent::Verified {
                resolved,
                unresolved,
                ..
            }) => Some((resolved.clone(), unresolved.clone())),
            _ => None,
        })
        .expect("the fix was verified against fresh evidence");
    assert_eq!(
        verified,
        (vec!["defender_definitions_stale".to_string()], vec![])
    );
    // The audit trail has the plan, the run, its verification and the end.
    assert!(harness.service.exit_flush().run(Duration::from_secs(2)));
    let kinds: Vec<AuditKind> = harness
        .mocks
        .audit
        .entries()
        .iter()
        .map(|entry| entry.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            AuditKind::SafeFixesPlanned,
            AuditKind::RunFinished,
            AuditKind::Verified,
            AuditKind::SafeFixesFinished,
        ]
    );
    let run = &harness.mocks.audit.entries()[1];
    assert_eq!(run.origin, Some(SafeFixOrigin::User));
    assert_eq!(
        run.detail["run"]["actions"][0]["remediationId"],
        "update_defender_signatures"
    );
    let issues = &harness.service.snapshot().issues;
    assert!(
        issues
            .iter()
            .any(|issue| issue.id == "defender_definitions_stale" && !issue.detected)
    );
    assert!(
        issues
            .iter()
            .any(|issue| issue.id == "low_disk_space" && issue.detected)
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn nothing_safe_to_run_is_reported_not_faked() {
    let mut harness = boot_with_findings("automation_nothing", FRESH_DEFENDER, LOW_DISK);
    let outcome = harness.service.dispatch(AppCommand::RunSafeFixes);
    assert!(
        matches!(outcome, wfdiag_app::DispatchOutcome::Ignored { .. }),
        "{outcome:?}"
    );
    let events = harness.pump_for("the empty plan", |event| {
        matches!(
            event,
            AppEvent::Action(ActionEvent::SafeFixesFinished { .. })
        )
    });
    let (actions, deferred) = planned(&events).unwrap();
    assert_eq!(actions, [] as [std::string::String; 0]);
    assert_eq!(deferred[0].1, DeferReason::NeedsConfirmation);
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        [] as [std::string::String; 0]
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn after_scan_automation_runs_only_when_switched_on_and_only_for_new_scans() {
    let mut harness = boot_with_findings("automation_after_scan", STALE_DEFENDER, HEALTHY_DISK);
    // Off by default: the committed scan ran nothing.
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        [] as [std::string::String; 0]
    );

    enable(&mut harness, SettingsUpdate::AutoFixSafeIssues(true));
    // A refresh of the same scan never starts automation.
    assert!(
        harness
            .service
            .dispatch(AppCommand::RefreshIssues)
            .is_accepted()
    );
    let events = harness.pump_for("the refresh", |event| {
        matches!(event, AppEvent::Issues(IssuesEvent::Updated { .. }))
    });
    assert!(planned(&events).is_none(), "a refresh is not a new scan");

    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Quick,
            })
            .is_accepted()
    );
    let events = harness.pump_for("the after-scan automation", |event| {
        matches!(
            event,
            AppEvent::Action(ActionEvent::SafeFixesFinished { .. })
        )
    });
    assert_eq!(
        finished(&events).map(|(origin, runs, _)| (origin, runs)),
        Some((SafeFixOrigin::AfterScan, 1))
    );
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        ["update_defender_signatures"]
    );
    assert!(no_review_was_opened(&events));
    let finalized = events
        .iter()
        .position(|event| matches!(event, AppEvent::Scan(ScanEvent::Finalized { .. })))
        .unwrap();
    let planned = events
        .iter()
        .position(|event| {
            matches!(
                event,
                AppEvent::Action(ActionEvent::SafeFixesPlanned { .. })
            )
        })
        .unwrap();
    assert!(
        finalized < planned,
        "verification must have a free scan slot"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AppEvent::Scan(ScanEvent::TargetedCommitted { .. })))
    );
    assert!(events.iter().any(|e| matches!(e, AppEvent::Action(ActionEvent::Verified { unresolved, .. }) if unresolved == &["defender_definitions_stale"])));
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn history_failure_does_not_skip_automatic_fix_verification() {
    let mut mocks = ai_mocks();
    mocks.executor = ScriptedExecutor::with_tasks(&["defender_health"]);
    mocks
        .executor
        .script("defender_health", TaskScript::ok(STALE_DEFENDER));
    let mut harness = support::start_with("unavailable_history", mocks, |mut config| {
        config.history_storage_dir = None;
        config
    });
    harness.service.dispatch(AppCommand::Start {
        startup_scan: false,
    });
    harness.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            !s.settings_loading && s.system_info.is_some()
        },
        "startup",
    );
    enable(&mut harness, SettingsUpdate::AutoFixSafeIssues(true));
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Quick
            })
            .is_accepted()
    );
    let events = harness.pump_for("verification after failed save", |event| {
        matches!(
            event,
            AppEvent::Action(ActionEvent::SafeFixesFinished { .. })
        )
    });
    assert!(events.iter().any(|event| matches!(
        event,
        AppEvent::Scan(ScanEvent::Finalized {
            history: Some(Err(_)),
            ..
        })
    )));
    assert_eq!(
        harness.mocks.executor.executed(),
        ["defender_health", "defender_health"]
    );
    assert!(events.iter().any(|event| matches!(event, AppEvent::Action(
        ActionEvent::Verified { unresolved, .. }
    ) if unresolved == &["defender_definitions_stale"])));
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn failed_malformed_and_unavailable_rechecks_never_report_a_fix() {
    for script in [
        Some(TaskScript::failed("timed out")),
        Some(TaskScript::ok("{}")),
        Some(TaskScript::ok(
            r#"{"defender":{"AMRunningMode":"Passive Mode","AntivirusSignatureAge":91}}"#,
        )),
        Some(TaskScript::ok(
            r#"{"defender":{"AMRunningMode":"Normal","AntivirusSignatureAge":70000}}"#,
        )),
        None,
    ] {
        let mut harness = boot_with_findings("unverified", STALE_DEFENDER, HEALTHY_DISK);
        if let Some(script) = script {
            harness.mocks.executor.script("defender_health", script);
        } else {
            harness.mocks.executor.remove_task("defender_health");
        }
        assert!(
            harness
                .service
                .dispatch(AppCommand::RunSafeFixes)
                .is_accepted()
        );
        let events = harness.pump_for("recheck verdict", |event| {
            matches!(
                event,
                AppEvent::Action(ActionEvent::SafeFixesFinished { .. })
            )
        });
        assert!(events.iter().any(|event| matches!(event,
            AppEvent::Action(ActionEvent::Verified { resolved, unresolved, not_rechecked, .. })
            if resolved.is_empty() && unresolved.is_empty() && not_rechecked == &["defender_definitions_stale"])));
        assert!(events.iter().any(|event| matches!(event,
            AppEvent::Action(ActionEvent::SafeFixesFinished { totals, .. })
            if totals.not_rechecked == 1 && totals.resolved == 0)));
        harness.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn old_findings_cannot_start_actions_while_replacement_evidence_streams() {
    let mut harness = boot_with_findings("stale_during_scan", STALE_DEFENDER, HEALTHY_DISK);
    let _started = harness.mocks.executor.hold("defender_health");
    harness
        .mocks
        .executor
        .script("defender_health", TaskScript::ok(FRESH_DEFENDER));
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Quick
            })
            .is_accepted()
    );
    harness.pump_until(
        |h, _| h.service.snapshot().scan.completed > 0 && h.service.snapshot().scan_busy(),
        "streamed rows",
    );
    assert!(harness.service.snapshot().scan_overview.is_none());
    for command in [
        AppCommand::RunSafeFixes,
        AppCommand::PrepareRemediation {
            remediation_id: "update_defender_signatures".into(),
            issue_id: Some("defender_definitions_stale".into()),
        },
        AppCommand::RunAssistantRemediation {
            remediation_id: "update_defender_signatures".into(),
            issue_id: Some("defender_definitions_stale".into()),
        },
    ] {
        assert!(harness.service.dispatch(command).rejection().is_some());
    }
    harness.mocks.executor.release();
    harness.pump_until(
        |h, _| h.service.snapshot().scan_overview.is_some(),
        "new findings",
    );
    assert_eq!(harness.mocks.ai.actions.executed(), Vec::<String>::new());
    assert!(
        !harness
            .service
            .snapshot()
            .issues
            .iter()
            .any(|row| row.detected)
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_partial_batch_reports_each_action_and_only_verifies_the_successful_one() {
    let mut mocks = ai_mocks();
    mocks.executor = ScriptedExecutor::with_tasks(&["network_path", "defender_health"]);
    mocks
        .executor
        .script("defender_health", TaskScript::ok(STALE_DEFENDER));
    mocks.executor.script("network_path", TaskScript::ok(r#"{"verdict":"dns_resolution_failing","probes":{"gateway":"10.0.0.1","dns":"failed"}}"#));
    let mut harness = boot_ai_with("batch", mocks);
    enable(&mut harness, SettingsUpdate::NetworkTests(true));
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Full
            })
            .is_accepted()
    );
    harness.pump_until(
        |h, _| h.service.snapshot().scan_overview.is_some(),
        "two safe fixes",
    );
    harness
        .mocks
        .ai
        .actions
        .executor
        .fail_on("update_defender_signatures");
    harness.mocks.executor.script(
        "network_path",
        TaskScript::ok(r#"{"verdict":"clear","probes":{"dns":"ok"}}"#),
    );
    assert!(
        harness
            .service
            .dispatch(AppCommand::RunSafeFixes)
            .is_accepted()
    );
    let events = harness.pump_for("batch completion", |event| {
        matches!(
            event,
            AppEvent::Action(ActionEvent::SafeFixesFinished { .. })
        )
    });
    assert_eq!(finished(&events), Some((SafeFixOrigin::User, 1, 0)));
    assert!(events.iter().any(|event| matches!(event,
        AppEvent::Action(ActionEvent::SafeFixesFinished { totals, .. })
        if totals.total() == 2 && totals.succeeded == 1 && totals.failed == 1 && totals.resolved == 1)));
    assert!(events.iter().any(|event| matches!(event,
        AppEvent::Action(ActionEvent::Verified { resolved, unresolved, .. })
        if resolved == &["dns_resolution_failing"] && unresolved.is_empty())));
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn the_assistant_only_acts_with_standing_permission_and_never_on_a_repair() {
    let mut harness = boot_with_findings("automation_assistant", STALE_DEFENDER, LOW_DISK);

    // Permission off: the staged action goes to the review surface.
    assert!(
        harness
            .service
            .dispatch(AppCommand::RunAssistantRemediation {
                remediation_id: "update_defender_signatures".to_string(),
                issue_id: Some("defender_definitions_stale".to_string()),
            })
            .is_accepted()
    );
    let events = harness.pump_for("the review", |event| {
        matches!(event, AppEvent::Action(ActionEvent::Proposal { .. }))
    });
    assert!(planned(&events).is_none());
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        [] as [std::string::String; 0]
    );
    let proposal_id = harness
        .service
        .snapshot()
        .actions
        .review
        .as_ref()
        .map(|proposal| proposal.proposal_id.clone())
        .expect("staged for the user");
    assert!(
        harness
            .service
            .dispatch(AppCommand::DiscardProposal { proposal_id })
            .is_accepted()
    );
    harness.pump_for("the discard", |event| {
        matches!(event, AppEvent::Action(ActionEvent::Discarded { .. }))
    });

    // Permission on: the safe fix runs, the repair still asks.
    enable(&mut harness, SettingsUpdate::AssistantMayRunSafeFixes(true));
    assert!(
        harness
            .service
            .dispatch(AppCommand::RunAssistantRemediation {
                remediation_id: "update_defender_signatures".to_string(),
                issue_id: Some("defender_definitions_stale".to_string()),
            })
            .is_accepted()
    );
    let events = harness.pump_for("the assistant's fix", |event| {
        matches!(
            event,
            AppEvent::Action(ActionEvent::SafeFixesFinished { .. })
        )
    });
    assert_eq!(
        finished(&events).map(|(origin, runs, _)| (origin, runs)),
        Some((SafeFixOrigin::Assistant, 1))
    );
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        ["update_defender_signatures"]
    );
    assert!(no_review_was_opened(&events));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Action(ActionEvent::Verified { .. }))),
        "the assistant's fix was verified like any other"
    );

    assert!(
        harness
            .service
            .dispatch(AppCommand::RunAssistantRemediation {
                remediation_id: "clear_temp_files".to_string(),
                issue_id: Some("low_disk_space".to_string()),
            })
            .is_accepted()
    );
    let events = harness.pump_for("the repair's review", |event| {
        matches!(event, AppEvent::Action(ActionEvent::Proposal { .. }))
    });
    assert!(
        planned(&events).is_none(),
        "a Repair the assistant stages is never automated"
    );
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        ["update_defender_signatures"],
        "nothing else ran"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_failing_safe_fix_stops_the_session_and_is_not_retried() {
    let mut harness = boot_with_findings("automation_failure", STALE_DEFENDER, HEALTHY_DISK);
    harness
        .mocks
        .ai
        .actions
        .executor
        .fail_on("update_defender_signatures");
    assert!(
        harness
            .service
            .dispatch(AppCommand::RunSafeFixes)
            .is_accepted()
    );
    let events = harness.pump_for("the automation to finish", |event| {
        matches!(
            event,
            AppEvent::Action(ActionEvent::SafeFixesFinished { .. })
        )
    });
    let (_, runs, succeeded) = finished(&events).unwrap();
    assert_eq!((runs, succeeded), (1, 0));
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        ["update_defender_signatures"],
        "attempted exactly once"
    );
    // Asking again re-plans from the still-detected issue and tries once more
    // (a new session), but never loops inside one session.
    assert!(
        harness
            .service
            .dispatch(AppCommand::RunSafeFixes)
            .is_accepted()
    );
    harness.pump_for("the second session", |event| {
        matches!(
            event,
            AppEvent::Action(ActionEvent::SafeFixesFinished { .. })
        )
    });
    assert_eq!(harness.mocks.ai.actions.executed().len(), 2);
    harness.shutdown(Duration::from_secs(2));
}

/// Stale definitions (batch: `update_defender_signatures`) and an overdue scan
/// (single: `defender_quick_scan`), so a session has two groups.
const STALE_AND_UNSCANNED: &str = r#"{"defender": {"AMRunningMode": "Normal", "RealTimeProtectionEnabled": true, "AntivirusSignatureAge": 12, "QuickScanAge": 45, "FullScanAge": 60}}"#;

#[test]
fn stopping_a_safe_fix_ends_the_session_before_the_next_group() {
    let mut harness = boot_with_findings("automation_cancel", STALE_AND_UNSCANNED, HEALTHY_DISK);
    harness
        .mocks
        .ai
        .actions
        .executor
        .cancel_on("update_defender_signatures");
    assert!(
        harness
            .service
            .dispatch(AppCommand::RunSafeFixes)
            .is_accepted()
    );
    let events = harness.pump_for("the stopped session to finish", |event| {
        matches!(
            event,
            AppEvent::Action(ActionEvent::SafeFixesFinished { .. })
        )
    });
    let (actions, _) = planned(&events).expect("a plan was announced");
    assert_eq!(
        actions,
        ["update_defender_signatures", "defender_quick_scan"]
    );
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        ["update_defender_signatures"],
        "a stopped run must not be followed by the next safe fix"
    );
    let (_, runs, succeeded) = finished(&events).unwrap();
    assert_eq!((runs, succeeded), (1, 0));
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_stop_after_the_run_finished_still_ends_the_session() {
    let mut harness = boot_with_findings("automation_late_stop", STALE_AND_UNSCANNED, HEALTHY_DISK);
    // Hold the verification recheck of the first group, so Stop arrives
    // after that run succeeded but before the next group is planned.
    let started = harness.mocks.executor.hold("defender_health");
    assert!(
        harness
            .service
            .dispatch(AppCommand::RunSafeFixes)
            .is_accepted()
    );
    let mut events = harness.pump_until(
        |_, _| started.try_recv().is_ok(),
        "the verification recheck to start",
    );
    let run_id = harness.service.snapshot().actions.history[0].run_id.clone();
    let stop = harness
        .service
        .dispatch(AppCommand::CancelAction { run_id });
    harness.mocks.executor.release();
    events.extend(harness.pump_for("the stopped session", |event| {
        matches!(
            event,
            AppEvent::Action(ActionEvent::SafeFixesFinished { .. })
        )
    }));
    events.extend(harness.pump_briefly());
    assert!(stop.is_accepted(), "{stop:?}");
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        ["update_defender_signatures"],
        "Stop ends the session even when its run had already finished"
    );
    // The first group's verification is still recorded under the session.
    assert!(harness.service.exit_flush().run(Duration::from_secs(2)));
    let verified = harness
        .mocks
        .audit
        .entries()
        .into_iter()
        .find(|entry| entry.kind == AuditKind::Verified)
        .expect("the finished fix was still verified");
    assert_eq!(verified.origin, Some(SafeFixOrigin::User));
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn switching_after_scan_fixes_off_ends_the_running_session() {
    let mut harness =
        boot_with_findings("automation_switch_off", STALE_AND_UNSCANNED, HEALTHY_DISK);
    enable(&mut harness, SettingsUpdate::AutoFixSafeIssues(true));
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Quick,
            })
            .is_accepted()
    );
    let mut events = harness.pump_for("the new scan to finalize", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::Finalized { .. }))
    });
    // Hold the verification recheck of the first fix, so the second group
    // is planned only after the user has switched the setting off.
    let started = harness.mocks.executor.hold("defender_health");
    events.extend(harness.pump_until(
        |_, _| started.try_recv().is_ok(),
        "the verification recheck to start",
    ));
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        ["update_defender_signatures"]
    );
    assert!(
        harness
            .service
            .dispatch(AppCommand::UpdateSetting(
                SettingsUpdate::AutoFixSafeIssues(false)
            ))
            .is_accepted()
    );
    events.extend(harness.pump_for("the setting", |event| {
        matches!(event, AppEvent::Settings(SettingsEvent::Updated { .. }))
    }));
    harness.mocks.executor.release();
    events.extend(harness.pump_for("the recheck", |event| {
        matches!(event, AppEvent::Action(ActionEvent::Verified { .. }))
    }));
    // Let any follow-on planning run before checking what executed.
    events.extend(harness.pump_briefly());
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        ["update_defender_signatures"],
        "no automatic fix may start after its setting was switched off"
    );
    assert_eq!(
        finished(&events).map(|(origin, ..)| origin),
        Some(SafeFixOrigin::AfterScan)
    );
    harness.shutdown(Duration::from_secs(2));
}

fn assert_verified_case(harness: &support::Harness) {
    let case = harness
        .service
        .snapshot()
        .guidance
        .current
        .as_ref()
        .unwrap();
    assert_eq!(case.attempts.len(), 1);
    assert_eq!(
        case.attempts[0].outcome,
        wfdiag_native_issues::guidance::Outcome::Cleared
    );
}

#[test]
fn forgetting_history_during_a_resumed_check_cannot_enable_after_scan_fixes() {
    let mut h = boot_with_findings("resume_disable_retention", STALE_DEFENDER, HEALTHY_DISK);
    enable(&mut h, SettingsUpdate::AutoFixSafeIssues(true));
    let id = h
        .service
        .snapshot()
        .guidance
        .current
        .as_ref()
        .unwrap()
        .session_id
        .clone();
    assert!(h.service.snapshot().guidance.retained);
    let started = h.mocks.executor.hold("defender_health");
    assert!(
        h.service
            .dispatch(AppCommand::ResumeCase { session_id: id })
            .is_accepted()
    );
    h.pump_until(|_, _| started.try_recv().is_ok(), "held resumed check");
    let mut next = h.service.snapshot().settings.clone();
    next.retain_history = false;
    assert!(
        h.service
            .dispatch(AppCommand::SaveSettings(Box::new(next)))
            .is_accepted()
    );
    h.pump_for("history retention disabled", |ev| {
        matches!(ev, AppEvent::Settings(SettingsEvent::Saved { .. }))
    });
    h.mocks.executor.release();
    let mut events = h.pump_until(
        |h, events| {
            !h.service.snapshot().scan_busy()
                && events
                    .iter()
                    .any(|e| matches!(e, AppEvent::Issues(IssuesEvent::Updated { .. })))
        },
        "resumed results",
    );
    events.extend(h.pump_briefly());
    assert!(h.service.snapshot().settings.auto_fix_safe_issues);
    assert!(
        h.mocks.ai.actions.executed().is_empty(),
        "a resumed check must stay read-only"
    );
    assert!(planned(&events).is_none());
    assert!(!h.service.snapshot().guidance.retained);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn closing_does_not_approve_a_waiting_proposal_or_start_a_verification() {
    for approved in [false, true] {
        let mut h = boot_with_findings("automation_exit", STALE_DEFENDER, HEALTHY_DISK);
        let before = h.mocks.executor.executed();
        assert!(h.service.dispatch(AppCommand::RunSafeFixes).is_accepted());
        if approved {
            // One drain handles Prepared and puts Done in the reply queue.
            h.service.drain();
        }
        assert_eq!(h.mocks.ai.actions.executed().len(), usize::from(approved));
        h.service.dispatch(AppCommand::Shutdown);
        let result = h.service.shutdown(Duration::from_secs(2));
        assert!(result.is_clean(), "{result:?}");
        assert_eq!(h.mocks.ai.actions.executed().len(), usize::from(approved));
        assert_eq!(h.mocks.executor.executed(), before);
        let entries = h.mocks.audit.entries();
        assert_eq!(
            entries
                .iter()
                .filter(|e| e.kind == AuditKind::RunFinished)
                .count(),
            usize::from(approved)
        );
        assert_eq!(entries.last().unwrap().kind, AuditKind::SafeFixesFinished);
    }
}

#[test]
fn an_old_stop_does_not_cancel_a_new_session_or_audit_the_old_run_again() {
    let mut h = boot_with_findings("stale_stop", STALE_DEFENDER, HEALTHY_DISK);
    assert!(h.service.dispatch(AppCommand::RunSafeFixes).is_accepted());
    h.pump_until(|_, events| finished(events).is_some(), "first session");
    let run_id = h.service.snapshot().actions.history[0].run_id.clone();
    h.mocks
        .executor
        .script("defender_health", TaskScript::ok(FRESH_DEFENDER));
    assert!(h.service.dispatch(AppCommand::RunSafeFixes).is_accepted());
    assert!(
        !h.service
            .dispatch(AppCommand::CancelAction { run_id })
            .is_accepted()
    );
    h.pump_until(|_, events| finished(events).is_some(), "second session");
    assert_eq!(h.mocks.ai.actions.executed().len(), 2);
    assert!(h.service.exit_flush().run(Duration::from_secs(2)));
    assert_eq!(
        h.mocks
            .audit
            .entries()
            .iter()
            .filter(|e| e.kind == AuditKind::RunFinished)
            .count(),
        2
    );
    h.shutdown(Duration::from_secs(2));
}
