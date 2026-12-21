//! Remediation staging and execution.
//!
//! The broker under test is the shipping [`ActionBroker`] — fingerprints,
//! issue reconciliation, and the Repair gate are all real. Only catalog
//! execution is replaced, by a recorder that runs no command.

mod support;

use std::time::Duration;
use support::{Harness, ai_mocks, boot_ai_with};
use wfdiag_app::ports::mock::{ScriptedExecutor, TaskScript};
use wfdiag_app::{ActionEvent, AppCommand, AppEvent, IssuesEvent, ScanEvent};
use wfdiag_native_issues::IssueStatus;
use wfdiag_native_remediation::runtime::ActionRunStatus;

/// An `AutoSafe`, maintenance, non-admin catalog action.
const AUTO_SAFE: &str = "flush_dns";
/// A `Repair`, maintenance, non-admin catalog action.
const REPAIR: &str = "clear_temp_files";

fn boot_actions(label: &str) -> Harness {
    let mocks = ai_mocks();
    mocks.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"C:","FreeSpace":"5000000000","Size":"100000000000"}]"#),
    );
    let mut harness = boot_ai_with(label, mocks);
    harness.commit_scan();
    harness
}

fn stage(harness: &mut Harness, remediation_id: &str) -> String {
    assert!(
        harness
            .service
            .dispatch(AppCommand::PrepareRemediation {
                remediation_id: remediation_id.to_string(),
                issue_id: None,
            })
            .is_accepted()
    );
    let events = harness.pump_for("the staged proposal", |event| {
        matches!(event, AppEvent::Action(ActionEvent::Proposal { .. }))
    });
    events
        .iter()
        .find_map(|event| match event {
            AppEvent::Action(ActionEvent::Proposal { proposal }) => {
                Some(proposal.proposal_id.clone())
            }
            _ => None,
        })
        .expect("a proposal was staged")
}

#[test]
fn an_auto_safe_maintenance_action_runs_through_the_recorder() {
    let mut harness = boot_actions("action_autosafe");
    let proposal_id = stage(&mut harness, AUTO_SAFE);

    assert!(
        harness
            .service
            .dispatch(AppCommand::ApproveAction {
                proposal_id,
                confirm_repair: false,
            })
            .is_accepted()
    );
    let events = harness.pump_for("the run to finish", |event| {
        matches!(event, AppEvent::Action(ActionEvent::Summary { .. }))
    });

    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Action(ActionEvent::Approved { .. }))),
        "the host is told a run started"
    );
    let summary = events
        .iter()
        .rev()
        .find_map(|event| match event {
            AppEvent::Action(ActionEvent::Summary { summary }) => Some(summary.clone()),
            _ => None,
        })
        .expect("the run reached a terminal state");
    assert_eq!(summary.status, ActionRunStatus::Succeeded);
    assert_eq!(harness.mocks.ai.actions.executed(), [AUTO_SAFE]);
    assert!(harness.service.snapshot().actions.active_run.is_none());
    assert_eq!(harness.service.snapshot().actions.history.len(), 1);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_repair_approved_with_mere_review_runs_nothing_and_asks_again() {
    let mut harness = boot_actions("action_repair_gate");
    let proposal_id = stage(&mut harness, REPAIR);

    assert!(
        harness
            .service
            .dispatch(AppCommand::ApproveAction {
                proposal_id: proposal_id.clone(),
                confirm_repair: false,
            })
            .is_accepted()
    );
    let events = harness.pump_for("the repair gate", |event| {
        matches!(
            event,
            AppEvent::Action(ActionEvent::RepairConfirmationRequired { .. })
        )
    });
    assert!(
        harness.mocks.ai.actions.executed().is_empty(),
        "a Repair without its explicit confirmation must run nothing"
    );
    let returned = events
        .iter()
        .find_map(|event| match event {
            AppEvent::Action(ActionEvent::RepairConfirmationRequired { proposal }) => {
                Some(proposal.clone())
            }
            _ => None,
        })
        .expect("the preview came back unconsumed");
    assert_eq!(returned.proposal_id, proposal_id);
    assert_eq!(
        harness
            .service
            .snapshot()
            .actions
            .repair_confirmation
            .as_ref()
            .map(|proposal| proposal.proposal_id.clone()),
        Some(proposal_id.clone()),
        "the preview stays reviewable on the confirmation surface"
    );

    // The second, repair-specific confirmation is what runs it.
    assert!(
        harness
            .service
            .dispatch(AppCommand::ApproveAction {
                proposal_id,
                confirm_repair: true,
            })
            .is_accepted()
    );
    harness.pump_for("the repair to run", |event| {
        matches!(event, AppEvent::Action(ActionEvent::Summary { .. }))
    });
    assert_eq!(harness.mocks.ai.actions.executed(), [REPAIR]);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn opening_storage_settings_leaves_the_recheck_for_the_user() {
    let mut h = boot_actions("open_storage");
    let before = h.mocks.executor.executed();
    assert!(
        h.service
            .dispatch(AppCommand::PrepareRemediation {
                issue_id: Some("low_disk_space".into()),
                remediation_id: "open_storage_settings".into(),
            })
            .is_accepted()
    );
    h.pump_for("tool preview", |event| {
        matches!(event, AppEvent::Action(ActionEvent::Proposal { .. }))
    });
    let proposal_id = h
        .service
        .snapshot()
        .actions
        .review
        .as_ref()
        .unwrap()
        .proposal_id
        .clone();
    assert!(
        h.service
            .dispatch(AppCommand::ApproveAction {
                proposal_id,
                confirm_repair: false,
            })
            .is_accepted()
    );
    let mut events = h.pump_for("tool launch", |event| {
        matches!(event, AppEvent::Action(ActionEvent::Summary { .. }))
    });
    events.extend(h.pump_briefly());
    assert_eq!(h.mocks.ai.actions.executed(), ["open_storage_settings"]);
    assert_eq!(h.mocks.executor.executed(), before);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AppEvent::Action(ActionEvent::Verified { .. })))
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn shared_repair_stays_bound_to_the_selected_finding_through_verification() {
    let mut mocks = ai_mocks();
    mocks.executor = ScriptedExecutor::with_tasks(&["logical_disk", "disk_usage"]);
    mocks.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"C:","Size":100000000000,"FreeSpace":1000000000}]"#),
    );
    mocks
        .executor
        .script("disk_usage", TaskScript::ok(support::TEMP_USAGE));
    let mut h = boot_ai_with("same_remediation", mocks);
    h.commit_scan();
    let same_action = h
        .service
        .snapshot()
        .issues
        .iter()
        .filter(|i| i.remediation.as_ref().is_some_and(|r| r.id == REPAIR))
        .map(|i| i.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(same_action, ["low_disk_space", "space_consumers"]);
    let selected = "space_consumers";
    assert!(
        h.service
            .dispatch(AppCommand::PrepareRemediation {
                remediation_id: REPAIR.into(),
                issue_id: Some(selected.into())
            })
            .is_accepted()
    );
    h.pump_for("preview", |e| {
        matches!(e, AppEvent::Action(ActionEvent::Proposal { .. }))
    });
    let proposal = h.service.snapshot().actions.review.as_ref().unwrap();
    assert_eq!(proposal.actions[0].issue_id.as_deref(), Some(selected));
    let proposal_id = proposal.proposal_id.clone();
    assert!(
        h.service
            .dispatch(AppCommand::ApproveAction {
                proposal_id: proposal_id.clone(),
                confirm_repair: false,
            })
            .is_accepted()
    );
    h.pump_for("confirmation", |e| {
        matches!(
            e,
            AppEvent::Action(ActionEvent::RepairConfirmationRequired { .. })
        )
    });
    h.mocks.executor.script(
        "disk_usage",
        TaskScript::ok(support::TEMP_USAGE.replace("3100000000", "0")),
    );
    assert!(
        h.service
            .dispatch(AppCommand::ApproveAction {
                proposal_id,
                confirm_repair: true
            })
            .is_accepted()
    );
    let events = h.pump_for("verdict", |e| {
        matches!(e, AppEvent::Action(ActionEvent::Verified { .. }))
    });
    assert!(events.iter().any(|e|matches!(e,AppEvent::Scan(ScanEvent::TargetedCommitted{task_ids,..}) if task_ids==&["disk_usage"])));
    assert!(events.iter().any(|e|matches!(e,AppEvent::Action(ActionEvent::Verified{resolved,..}) if resolved==&[selected])));
    assert!(
        h.service
            .snapshot()
            .issues
            .iter()
            .any(|i| i.id == "low_disk_space" && i.detected)
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_preview_whose_evidence_moved_on_is_refused_and_never_runs() {
    let mut harness = boot_actions("action_stale");
    let proposal_id = stage(&mut harness, AUTO_SAFE);

    // A replacement scan changes the fingerprint the preview was bound to.
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: wfdiag_native_diagnostics::ScanKind::Quick,
            })
            .is_accepted()
    );
    harness.pump_until(
        |harness, _| !harness.service.snapshot().scan_busy(),
        "the replacement scan",
    );
    harness.pump_briefly();

    let outcome = harness.service.dispatch(AppCommand::ApproveAction {
        proposal_id,
        confirm_repair: false,
    });
    // Either the reconciliation already dropped the stale preview, or the
    // broker refuses it on the fresh snapshot. Both must run nothing.
    if outcome.is_accepted() {
        harness.pump_for("the refusal", |event| {
            matches!(event, AppEvent::Action(ActionEvent::Rejected { .. }))
        });
    }
    assert!(
        harness.mocks.ai.actions.executed().is_empty(),
        "a preview bound to evidence that is gone must never execute"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn issues_are_re_detected_after_a_successful_remediation() {
    let mut harness = boot_actions("action_refresh");
    assert!(
        harness
            .service
            .snapshot()
            .issues
            .iter()
            .any(|issue| issue.id == "low_disk_space" && issue.status == IssueStatus::Detected)
    );
    let proposal_id = stage(&mut harness, AUTO_SAFE);

    // The repair "fixed" the disk: the next detection pass sees free space.
    harness.mocks.executor.script(
        "logical_disk",
        TaskScript::ok(r#"[{"Name":"C:","FreeSpace":"90000000000","Size":"100000000000"}]"#),
    );
    assert!(
        harness
            .service
            .dispatch(AppCommand::ApproveAction {
                proposal_id,
                confirm_repair: false,
            })
            .is_accepted()
    );
    let events = harness.pump_for("the post-run issue refresh", |event| {
        matches!(event, AppEvent::Issues(IssuesEvent::Updated { .. }))
    });
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Action(ActionEvent::Summary { .. }))),
        "the run finished before the refresh"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Issues(IssuesEvent::Updated { .. }))),
        "returning to the Issues view must never show a known-stale projection"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn discarding_a_preview_removes_it_from_both_review_surfaces() {
    let mut harness = boot_actions("action_discard");
    let proposal_id = stage(&mut harness, AUTO_SAFE);
    assert!(harness.service.snapshot().actions.review.is_some());

    assert!(
        harness
            .service
            .dispatch(AppCommand::DiscardProposal {
                proposal_id: proposal_id.clone(),
            })
            .is_accepted()
    );
    assert!(harness.service.snapshot().actions.review.is_none());

    // An id the broker no longer holds cannot be approved.
    let outcome = harness.service.dispatch(AppCommand::ApproveAction {
        proposal_id,
        confirm_repair: false,
    });
    assert!(outcome.rejection().is_some());
    assert_eq!(
        harness.mocks.ai.actions.executed(),
        [] as [std::string::String; 0]
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn shutdown_records_completed_actions_once_with_or_without_a_final_drain() {
    use wfdiag_app::ports::AuditKind;
    for (drained, implicit_drop) in [(false, false), (true, false), (false, true)] {
        let mut h = boot_actions("exit_action");
        let id = h.service.snapshot().scan.session_id.clone().unwrap();
        let proposal_id = stage(&mut h, AUTO_SAFE);
        let scans = h.mocks.executor.executed();
        assert!(
            h.service
                .dispatch(AppCommand::ApproveAction {
                    proposal_id,
                    confirm_repair: false
                })
                .is_accepted()
        );
        // The recorder queues the final run and execution synchronously.
        assert_eq!(h.mocks.ai.actions.executed(), [AUTO_SAFE]);
        if drained {
            h.pump_for("completed action", |e| {
                matches!(e, AppEvent::Action(ActionEvent::Summary { .. }))
            });
            let run_id = h.service.snapshot().actions.history[0].run_id.clone();
            assert!(
                !h.service
                    .dispatch(AppCommand::CancelAction { run_id })
                    .is_accepted()
            );
            assert!(
                !h.service
                    .drain()
                    .iter()
                    .any(|e| matches!(e, AppEvent::Action(ActionEvent::Summary { .. })))
            );
        }
        if implicit_drop {
            drop(h.service);
        } else {
            assert!(h.service.dispatch(AppCommand::Shutdown).is_accepted());
            let status = h.service.shutdown(Duration::from_secs(2));
            assert!(status.is_clean(), "{status:?}");
        }
        assert_eq!(
            h.mocks
                .audit
                .entries()
                .iter()
                .filter(|e| e.kind == AuditKind::RunFinished)
                .count(),
            1
        );
        assert_eq!(h.mocks.executor.executed(), scans);
        let store = wfdiag_native_history::ScanStorage::new_in(
            h.directory.path().to_owned(),
            || (true, 30),
            Vec::new,
        )
        .unwrap();
        let case = store.load_scan(&id).unwrap().case.unwrap();
        assert_eq!(case.attempts.len(), 1);
        assert_eq!(case.attempts[0].action_id, AUTO_SAFE);
    }
}

fn numeric_space_report(free_gib: u64, key: &str) -> TaskScript {
    TaskScript::ok(
        serde_json::json!([{
            "Name":"C:","SystemName":"Example","FileSystem":"NTFS","VolumeSerialNumber":key,
            "Size":"549755813888","FreeSpace":(free_gib<<30).to_string()
        }])
        .to_string(),
    )
}

fn measured_cleanup(label: &str, after: TaskScript) -> Harness {
    measured_cleanup_with(label, after, ai_mocks())
}

fn measured_cleanup_with(
    label: &str,
    after: TaskScript,
    mut mocks: wfdiag_app::ports::mock::MockPorts,
) -> Harness {
    mocks.executor = ScriptedExecutor::with_tasks(&["logical_disk", "disk_usage"]);
    mocks
        .executor
        .script("logical_disk", numeric_space_report(24, "0011ABCD"));
    mocks.executor.script("disk_usage",TaskScript::ok(serde_json::json!({
        "drive":"C:","total_bytes":512_u64<<30,"free_bytes":24_u64<<30,
        "consumers":[{"id":"user_temp","label":"Temporary files","bytes":44_u64<<30,
           "remediation":"clear_temp_files","reclaimable":true,"truncated":false,"missing":false,"access_denied":false}]
    }).to_string()));
    let mut h = boot_ai_with(label, mocks);
    h.commit_scan();
    assert!(
        h.service
            .dispatch(AppCommand::PrepareRemediation {
                remediation_id: REPAIR.into(),
                issue_id: Some("low_disk_space".into())
            })
            .is_accepted()
    );
    h.pump_for("review low space", |e| {
        matches!(e, AppEvent::Action(ActionEvent::Proposal { .. }))
    });
    let proposal_id = h
        .service
        .snapshot()
        .actions
        .review
        .as_ref()
        .unwrap()
        .proposal_id
        .clone();
    assert!(
        h.service
            .dispatch(AppCommand::ApproveAction {
                proposal_id: proposal_id.clone(),
                confirm_repair: false
            })
            .is_accepted()
    );
    h.pump_for("explicit Repair gate", |e| {
        matches!(
            e,
            AppEvent::Action(ActionEvent::RepairConfirmationRequired { .. })
        )
    });
    assert_eq!(
        h.mocks.ai.actions.executed(),
        [] as [std::string::String; 0]
    );
    h.mocks.executor.script("logical_disk", after);
    assert!(
        h.service
            .dispatch(AppCommand::ApproveAction {
                proposal_id,
                confirm_repair: true
            })
            .is_accepted()
    );
    h.pump_for("low space verification", |e| {
        matches!(e, AppEvent::Action(ActionEvent::Verified { .. }))
    });
    assert_eq!(h.mocks.ai.actions.executed(), [REPAIR]);
    h
}

#[test]
fn receipt_survives_reopen_with_exact_values_and_keeps_symptoms_independent() {
    use wfdiag_native_issues::guidance::{Outcome, SymptomAnswer};
    let mut h = measured_cleanup("space_pair", numeric_space_report(64, "0011ABCD"));
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    let id = case.session_id.clone();
    let r = case.receipt(0).unwrap();
    assert_eq!(r.before.as_ref().unwrap().volume.free, 24 << 30);
    assert_eq!(r.after.as_ref().unwrap().volume.free, 64 << 30);
    assert_eq!(r.delta().as_deref(), Some("40.0 GiB more free"));
    assert_eq!(case.measured_outcome(0), Some(Outcome::Cleared));
    let mut check = case.as_ref().clone();
    let checkpoint = check.latest_checkpoint().unwrap();
    assert!(check.rate_recheck(&checkpoint, SymptomAnswer::Same, checkpoint.at));
    assert_eq!(
        check.feedback_for_attempt(0).unwrap().answer,
        SymptomAnswer::Same
    );
    assert_eq!(check.measured_outcome(0), Some(Outcome::Cleared));
    h.pump_until(
        |h, _| !h.service.snapshot().guidance.saving && h.service.snapshot().guidance.retained,
        "retained result",
    );
    let _ = h.service.shutdown(Duration::from_secs(2));
    let record = wfdiag_native_history::ScanStorage::new_in(
        h.directory.path().to_owned(),
        || (true, 30),
        Vec::new,
    )
    .unwrap()
    .load_scan(&id)
    .unwrap();
    let case = record.case.unwrap();
    assert_eq!(
        case.receipt(0).unwrap().delta().as_deref(),
        Some("40.0 GiB more free")
    );
}

/// Files in use make every real temp cleanup partial. It deleted files, so it
/// is rechecked and never reported as a fix that changed nothing.
#[test]
fn a_partly_completed_cleanup_is_rechecked_and_never_called_unchanged() {
    use wfdiag_app::domain::fix_outcome::{FixState, fix_outcome};
    use wfdiag_native_issues::guidance::{Outcome, receipts::Execution};
    for (label, free, verdict, state) in [
        ("partial_clear", 64, Outcome::Cleared, FixState::Fixed),
        (
            "partial_still_low",
            36,
            Outcome::StillDetected,
            FixState::StillAProblem,
        ),
    ] {
        let mocks = ai_mocks();
        mocks.ai.actions.executor.partial_on(REPAIR);
        let h = measured_cleanup_with(label, numeric_space_report(free, "0011ABCD"), mocks);
        let case = h.service.snapshot().guidance.current.as_ref().unwrap();
        let receipt = case.receipt(0).unwrap();
        assert_eq!(receipt.execution, Execution::Partial);
        assert!(receipt.delta().is_some(), "the recheck measured the volume");
        assert_eq!(case.measured_outcome(0), Some(verdict));
        assert_eq!(
            fix_outcome(case.measured_outcome(0), Some(receipt)).state,
            state
        );
        h.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn a_partial_improvement_is_not_a_verified_clear() {
    let h = measured_cleanup("space_still_low", numeric_space_report(36, "0011ABCD"));
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    assert_eq!(
        case.measured_outcome(0),
        Some(wfdiag_native_issues::guidance::Outcome::StillDetected)
    );
    assert_eq!(
        case.receipt(0).unwrap().delta().as_deref(),
        Some("12.0 GiB more free")
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_new_device_or_timeout_never_produces_a_delta_or_verified_repair() {
    for after in [
        numeric_space_report(64, "11223344"),
        TaskScript::failed("Timed out"),
    ] {
        let h = measured_cleanup("reused_letter", after);
        let case = h.service.snapshot().guidance.current.as_ref().unwrap();
        assert_eq!(
            case.measured_outcome(0),
            Some(wfdiag_native_issues::guidance::Outcome::Unverified)
        );
        let receipt = case.receipt(0).unwrap();
        assert!(receipt.after.is_none() && receipt.delta().is_none());
        h.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn later_rechecks_keep_the_original_pair_and_cannot_replay_or_retarget_a_repair() {
    use wfdiag_native_issues::guidance::Outcome;
    let mut h = measured_cleanup("later_space_evidence", numeric_space_report(36, "0011ABCD"));
    let rerun = |h: &mut Harness, source: &str| {
        h.mocks.environment.advance(5_000);
        assert!(
            h.service
                .dispatch(AppCommand::StartTargetedScan {
                    task_ids: vec![source.into()]
                })
                .is_accepted()
        );
        h.pump_for("fresh source", |e| {
            matches!(e, AppEvent::Issues(IssuesEvent::Updated { .. }))
        });
    };
    let receipt = h
        .service
        .snapshot()
        .guidance
        .current
        .as_ref()
        .unwrap()
        .receipt(0)
        .unwrap()
        .clone();
    assert_eq!(receipt.initial_verdict, Some(Outcome::StillDetected));
    rerun(&mut h, "disk_usage");
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    assert!(case.action_checkpoint(0).is_none());
    assert_eq!(case.receipt(0).unwrap(), &receipt);
    h.mocks
        .executor
        .script("logical_disk", numeric_space_report(64, "0011ABCD"));
    rerun(&mut h, "logical_disk");
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    assert_eq!(case.measured_outcome(0), Some(Outcome::Cleared));
    assert!(case.action_checkpoint(0).is_some());
    assert_eq!(case.receipt(0).unwrap(), &receipt);
    h.mocks
        .executor
        .script("logical_disk", numeric_space_report(64, "12345678"));
    rerun(&mut h, "logical_disk");
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    assert_eq!(case.measured_outcome(0), Some(Outcome::Unverified));
    assert_eq!(case.current_outcome(&case.attempts[0]), Outcome::Unverified);
    assert_eq!(case.receipt(0).unwrap(), &receipt);
    assert_eq!(h.mocks.ai.actions.executed(), [REPAIR]);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn no_space_change_is_a_measurement_and_future_failures_do_not_become_zeroes() {
    let h = measured_cleanup(
        "unchanged_space_evidence",
        numeric_space_report(24, "0011ABCD"),
    );
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    assert_eq!(
        case.receipt(0).unwrap().delta().as_deref(),
        Some("Free space unchanged")
    );
    assert_eq!(
        case.measured_outcome(0),
        Some(wfdiag_native_issues::guidance::Outcome::StillDetected)
    );
    assert_eq!(case.attempts.len(), 1);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn identified_location_verification_requires_a_fresh_matching_volume() {
    use wfdiag_native_issues::guidance::{Outcome, receipts::LocationPair};
    for serial in ["0011ABCD", "7890ABCD"] {
        let mut mocks = ai_mocks();
        mocks.executor = ScriptedExecutor::with_tasks(&["logical_disk", "disk_usage"]);
        let usage = |n: u64| {
            TaskScript::ok(
                serde_json::json!({
                    "drive":"C:","total_bytes":512_u64<<30,"free_bytes":24_u64<<30,
                    "measured_at":"2025-06-15T15:06:40Z",
                    "consumers":[{"id":"user_temp","label":"Temporary files","bytes":n,
                       "remediation":"clear_temp_files","reclaimable":true,"truncated":false,
                       "missing":false,"access_denied":false}]
                })
                .to_string(),
            )
        };
        mocks
            .executor
            .script("logical_disk", numeric_space_report(24, "0011ABCD"));
        mocks.executor.script("disk_usage", usage(44_u64 << 30));
        let mut h = boot_ai_with("identified_folder", mocks);
        h.commit_scan();
        let issue = Some("space_consumers");
        let baseline = h.service.snapshot().guidance.current.as_ref().unwrap();
        let source = LocationPair::capture(baseline, issue, REPAIR).unwrap();
        assert_eq!(source.before, 44_u64 << 30);
        assert!(LocationPair::capture(baseline, issue, "clear_windows_temp").is_none());
        assert!(
            h.service
                .dispatch(AppCommand::PrepareRemediation {
                    remediation_id: REPAIR.into(),
                    issue_id: issue.map(str::to_owned),
                })
                .is_accepted()
        );
        h.pump_for("location proposal", |e| {
            matches!(e, AppEvent::Action(ActionEvent::Proposal { .. }))
        });
        let id = h
            .service
            .snapshot()
            .actions
            .review
            .as_ref()
            .unwrap()
            .proposal_id
            .clone();
        let approve = |confirm_repair| AppCommand::ApproveAction {
            proposal_id: id.clone(),
            confirm_repair,
        };
        assert!(h.service.dispatch(approve(false)).is_accepted());
        h.pump_for("second decision", |e| {
            matches!(
                e,
                AppEvent::Action(ActionEvent::RepairConfirmationRequired { .. })
            )
        });
        assert_eq!(h.mocks.ai.actions.executed().len(), 0);
        h.mocks.executor.script("disk_usage", usage(0));
        h.mocks
            .executor
            .script("logical_disk", numeric_space_report(68, serial));
        assert!(h.service.dispatch(approve(true)).is_accepted());
        let events = h.pump_for("location check", |e| {
            matches!(e, AppEvent::Action(ActionEvent::Verified { .. }))
        });
        assert!(events.iter().any(|e|matches!(e,AppEvent::Scan(ScanEvent::TargetedCommitted{task_ids,..}) if
            task_ids.len()==2 && task_ids.iter().any(|v|v=="logical_disk") && task_ids.iter().any(|v|v=="disk_usage"))));
        let state = h.service.snapshot().guidance.current.as_ref().unwrap();
        let receipt = state.receipt(0).unwrap();
        if serial == "0011ABCD" {
            assert_eq!(receipt.location.as_ref().unwrap().after, Some(0));
            assert_eq!(state.measured_outcome(0), Some(Outcome::Cleared));
        } else {
            assert!(receipt.changed_target && receipt.location.as_ref().unwrap().after.is_none());
            assert_eq!(state.measured_outcome(0), Some(Outcome::Unverified));
        }
        assert_eq!(h.mocks.ai.actions.executed(), [REPAIR]);
        h.shutdown(Duration::from_secs(2));
    }
}
