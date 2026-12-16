//! The scan transaction end to end: quick scan, targeted rerun overlay,
//! rollback, cancellation, and the issue commit that rides on it.

mod support;

use std::time::Duration;
use support::{Harness, boot, boot_with};
use wfdiag_app::ports::mock::{MockPorts, ScriptedExecutor, TaskScript};
use wfdiag_app::{AppCommand, AppEvent, IssuesEvent, ScanEvent, SettingsEvent};
use wfdiag_native_diagnostics::ScanKind;
use wfdiag_native_settings::SettingsUpdate;

fn committed(events: &[AppEvent]) -> Option<(&String, usize, usize, bool)> {
    events.iter().find_map(|event| match event {
        AppEvent::Scan(ScanEvent::Committed {
            session_id,
            completed,
            errors,
            auto_save,
            ..
        }) => Some((session_id, *completed, *errors, *auto_save)),
        _ => None,
    })
}

#[test]
#[cfg(windows)]
fn default_quick_scan_accounts_for_the_thirteen_unselected_rules() {
    use wfdiag_native_diagnostics::{DiagnosticExecutor, NativeDiagnosticExecutor};
    use wfdiag_native_issues::overview::CheckGap;
    use wfdiag_native_issues::{DetectCtx, Timestamp, detect_all_with};
    // Read only the native catalog. No real collector runs in this test.
    let catalog = NativeDiagnosticExecutor.available_tasks();
    let ids =
        wfdiag_app::domain::scan::select_scan_tasks(&catalog, ScanKind::Quick, false, None, false);
    assert_eq!(ids.len(), 20);
    let rows = ids
        .iter()
        .map(|id| {
            wfdiag_ui_core::DiagnosticTaskResult::new(
                "quick",
                id,
                std::sync::Arc::new(wfdiag_native_issues::TaskResult {
                    success: true,
                    output: "{}".into(),
                    error: None,
                    duration_ms: 0,
                }),
            )
        })
        .collect();
    let scan = wfdiag_app::domain::scan::ScanSnapshot {
        results: rows,
        completed: ids.len(),
        total: ids.len(),
        task_ids: ids,
        ..wfdiag_app::domain::scan::ScanSnapshot::default()
    };
    let evidence = scan.evidence();
    let issues = detect_all_with(
        &DetectCtx {
            results: evidence.as_ref(),
            now: Timestamp::from_secs(1_800_000_000),
            temp_file_count: Some(0),
            parsed_cache: std::cell::RefCell::default(),
        },
        &|_| None,
    );
    let overview = scan.overview(&issues, &catalog, false, false);
    let count = |reason| {
        overview
            .gaps
            .iter()
            .filter(|(_, gap)| *gap == reason)
            .count()
    };
    assert_eq!(overview.counts.total, 37);
    assert_eq!(count(CheckGap::NotRun), 4);
    assert_eq!(count(CheckGap::Administrator), 6);
    assert_eq!(count(CheckGap::ConnectivityOff), 3);
    assert_eq!(
        overview.additional_tasks,
        ["drivers_list", "event_logs", "windows_update"]
    );
}

#[test]
fn a_quick_scan_streams_progress_and_commits_catalog_ordered_evidence() {
    let mut harness = boot("quick_scan");
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Quick
            })
            .is_accepted()
    );
    let events = harness.pump_for("the scan to commit", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::Committed { .. }))
    });

    assert!(
        events.iter().any(|event| matches!(
            event,
            AppEvent::Scan(ScanEvent::Started {
                kind: ScanKind::Quick,
                ..
            })
        )),
        "the host learns the session started"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Scan(ScanEvent::TaskResult { .. }))),
        "per-task results stream while the scan runs"
    );
    let (session_id, completed, errors, auto_save) =
        committed(&events).expect("the scan committed");
    assert_eq!(completed, 3);
    assert_eq!(errors, 0);
    assert!(auto_save, "auto-save is on by default");

    let snapshot = harness.service.snapshot();
    assert_eq!(snapshot.scan.session_id.as_ref(), Some(session_id));
    let ids: Vec<&str> = snapshot
        .scan
        .results
        .iter()
        .map(|result| result.task_id.as_str())
        .collect();
    assert_eq!(
        ids,
        ["os_info", "processor", "logical_disk"],
        "results are ordered by the executor's catalog, not completion order"
    );
    assert_eq!(harness.mocks.executor.executed().len(), 3);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn issue_detection_commits_against_the_scanned_evidence() {
    let mut harness = boot("issue_commit");
    harness.service.dispatch(AppCommand::StartScan {
        kind: ScanKind::Quick,
    });
    let events = harness.pump_for("issue detection to answer", |event| {
        matches!(event, AppEvent::Issues(IssuesEvent::Updated { .. }))
    });

    let (session_id, _, _, _) = committed(&events).expect("the scan committed first");
    let AppEvent::Issues(IssuesEvent::Updated {
        session_id: issue_session,
        issues,
    }) = events
        .iter()
        .find(|event| matches!(event, AppEvent::Issues(IssuesEvent::Updated { .. })))
        .expect("issues were projected")
    else {
        unreachable!("filtered above")
    };
    assert_eq!(
        issue_session, session_id,
        "issues are tied to the committed scan, not to a later one"
    );
    assert!(!issues.is_empty(), "the catalog projects every issue row");
    assert_eq!(&harness.service.snapshot().issues, issues);
    assert!(harness.service.snapshot().issue_error.is_none());

    // Re-running detection against the same evidence is allowed and keeps the
    // same evidence identity.
    assert!(
        harness
            .service
            .dispatch(AppCommand::RefreshIssues)
            .is_accepted()
    );
    let refreshed = harness.pump_for("the refreshed projection", |event| {
        matches!(event, AppEvent::Issues(IssuesEvent::Updated { .. }))
    });
    assert!(refreshed.iter().any(|event| matches!(
        event,
        AppEvent::Issues(IssuesEvent::Updated { session_id, .. }) if session_id == issue_session
    )));
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_scan_with_duplicate_task_ids_commits_once_per_task() {
    let mut harness = boot("duplicate_tasks");
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec![
                    "processor".to_string(),
                    "processor".to_string(),
                    "os_info".to_string(),
                ],
            })
            .is_accepted()
    );
    let events = harness.pump_for("the scan to commit", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::Committed { .. }))
    });
    let (_, completed, _, _) = committed(&events).expect("the scan committed");
    assert_eq!(completed, 2, "duplicates are deduplicated before running");
    assert_eq!(harness.service.snapshot().scan.results.len(), 2);
    assert_eq!(
        harness
            .mocks
            .executor
            .executed()
            .iter()
            .filter(|id| id.as_str() == "processor")
            .count(),
        1
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_targeted_rerun_replaces_exactly_one_row_in_the_committed_scan() {
    let mut harness = boot("targeted_rerun");
    harness.service.dispatch(AppCommand::StartScan {
        kind: ScanKind::Quick,
    });
    let first = harness.pump_for("the base scan", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::Finalized { .. }))
    });
    let (base_session, _, _, _) = committed(&first).expect("base scan committed");
    let base_session = base_session.clone();
    let base_outputs: Vec<String> = harness
        .service
        .snapshot()
        .scan
        .results
        .iter()
        .map(|result| result.output.clone())
        .collect();

    // Re-run one row, and make it fail this time.
    harness
        .mocks
        .executor
        .script("processor", TaskScript::failed("processor probe failed"));
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec!["processor".to_string()],
            })
            .is_accepted()
    );
    let events = harness.pump_for("the rerun to merge", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::TargetedCommitted { .. }))
    });
    assert!(
        events.iter().any(|event| matches!(
            event,
            AppEvent::Scan(ScanEvent::TargetedCommitted { session_id, task_ids })
                if session_id == &base_session && task_ids.as_slice() == ["processor"]
        )),
        "the merged snapshot keeps the base session identity"
    );

    let snapshot = harness.service.snapshot();
    assert_eq!(snapshot.scan.results.len(), 3, "no row was added or lost");
    let replaced = snapshot
        .scan
        .results
        .iter()
        .find(|result| result.task_id == "processor")
        .expect("the target row");
    assert!(!replaced.success, "exactly the reran row changed");
    for result in &snapshot.scan.results {
        assert_eq!(result.session_id, base_session);
        if result.task_id != "processor" {
            assert!(
                base_outputs.contains(&result.output),
                "untouched rows keep their original output"
            );
        }
    }
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_failed_targeted_rerun_rolls_the_committed_scan_back_untouched() {
    let mut harness = boot("targeted_rollback");
    // Finalization and issue detection finish on different workers. Drain
    // both before attributing any new projection to the failed overlay.
    harness.commit_scan();
    let original_issues = harness.service.snapshot().issues.clone();
    let before = harness.service.snapshot().scan.clone();
    assert_eq!(before.results.len(), 3);

    // The task disappears from the executor between the scan and the rerun, so
    // `start_session` refuses it. That is the failure path the overlay must
    // roll back from: the committed scan has to survive it untouched.
    harness.mocks.executor.remove_task("processor");
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec!["processor".to_string()],
            })
            .is_accepted(),
        "the engine accepts the rerun; the runtime is what refuses it"
    );
    let events = harness.pump_for("the rerun to fail", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::StartFailed { .. }))
    });
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AppEvent::Issues(IssuesEvent::Updated { .. }))),
        "a failed rerun never re-projects issues"
    );

    let after = &harness.service.snapshot().scan;
    assert_eq!(after, &before);
    assert_eq!(harness.service.snapshot().issues, original_issues);
    assert_eq!(after.session_id, before.session_id);
    assert_eq!(after.results.len(), before.results.len());
    assert_eq!(after.completed, before.completed);
    assert_eq!(after.errors, before.errors);
    for (left, right) in after.results.iter().zip(before.results.iter()) {
        assert_eq!(left.task_id, right.task_id);
        assert_eq!(left.output, right.output);
    }
    assert!(!harness.service.snapshot().scan_busy());

    // A rerun of a task that still exists works afterwards: the machine is
    // not wedged by the failed transaction.
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec!["os_info".to_string()],
            })
            .is_accepted()
    );
    harness.pump_for("the recovery rerun", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::TargetedCommitted { .. }))
    });
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn stopping_a_scan_restores_the_previous_evidence() {
    let mut mocks = MockPorts::new();
    mocks.executor = wfdiag_app::ports::mock::ScriptedExecutor::with_tasks(&[
        "os_info",
        "processor",
        "logical_disk",
    ]);
    let mut harness = boot_with("scan_cancel", mocks);
    harness.service.dispatch(AppCommand::StartScan {
        kind: ScanKind::Quick,
    });
    harness.pump_for("the base scan", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::Finalized { .. }))
    });
    let before = harness.service.snapshot().scan.clone();

    let started = harness.mocks.executor.hold("processor");
    harness.service.dispatch(AppCommand::StartScan {
        kind: ScanKind::Full,
    });
    // The run only launches once the host drains the session-started message,
    // so pump before waiting on the executor.
    harness.pump_for("the replacement scan to start", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::Started { .. }))
    });
    started
        .recv_timeout(Duration::from_secs(5))
        .expect("the held task started");
    assert!(
        harness
            .service
            .dispatch(AppCommand::CancelScan)
            .is_accepted()
    );
    // Wait for the runtime to acknowledge the stop before releasing the held
    // task, so the run really observes cancellation instead of racing it.
    harness.pump_for("the cancellation acknowledgement", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::CancelAcknowledged))
    });
    harness.mocks.executor.release();

    harness.pump_for("the stopped scan to settle", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::Cancelled))
    });
    let after = &harness.service.snapshot().scan;
    assert_eq!(
        after.session_id, before.session_id,
        "the previous committed scan is visible again"
    );
    assert_eq!(after.results.len(), before.results.len());
    harness.shutdown(Duration::from_secs(2));
}

/// The connectivity test is the one task that sends anything off the machine,
/// so it never runs — targeted or otherwise — until the user turns it on.
#[test]
fn network_probes_are_refused_until_connectivity_tests_are_on() {
    let mut mocks = MockPorts::new();
    mocks.executor = ScriptedExecutor::with_tasks(&["os_info", "network_path"]);
    mocks.executor.script(
        "network_path",
        TaskScript::ok(r#"{"verdict": "clear", "probes": {"gateway": "192.168.1.1"}}"#),
    );
    let mut harness = boot_with("network gate", mocks);

    assert!(
        !harness
            .service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec!["network_path".to_string()],
            })
            .is_accepted(),
        "a targeted probe run is refused while connectivity tests are off"
    );
    assert!(
        !harness
            .mocks
            .executor
            .executed()
            .iter()
            .any(|id| id == "network_path"),
        "nothing was probed"
    );

    assert!(
        harness
            .service
            .dispatch(AppCommand::UpdateSetting(SettingsUpdate::NetworkTests(
                true
            )))
            .is_accepted()
    );
    harness.pump_for("the setting to persist", |event| {
        matches!(event, AppEvent::Settings(SettingsEvent::Updated { .. }))
    });
    assert!(harness.service.snapshot().settings.network_tests_enabled);
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec!["network_path".to_string()],
            })
            .is_accepted(),
        "the same request is accepted once the user opted in"
    );
    harness.pump_for("the probe to run", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::Committed { .. }))
    });
    assert!(
        harness
            .mocks
            .executor
            .executed()
            .iter()
            .any(|id| id == "network_path"),
        "the probe ran after opt-in"
    );
    harness.shutdown(Duration::from_secs(2));
}

const DISK_HEALTHY: &str =
    r#"[{"Name": "C:", "FreeSpace": "50000000000", "Size": "100000000000"}]"#;
const DISK_CRITICAL: &str =
    r#"[{"Name": "C:", "FreeSpace": "3000000000", "Size": "100000000000"}]"#;

fn new_critical_ids(events: &[AppEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            AppEvent::Issues(IssuesEvent::NewCritical { issues, .. }) => Some(
                issues
                    .iter()
                    .map(|issue| issue.id.clone())
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect()
}

/// Pump until a scan has both gone idle (`Finalized`) and published its issue
/// projection, so the next `StartScan` cannot be refused as busy: the
/// projection can arrive while the scan is still finalizing.
fn pump_scan_settled(harness: &mut Harness, what: &str) -> Vec<AppEvent> {
    harness.pump_until(
        |_, events| {
            events
                .iter()
                .any(|event| matches!(event, AppEvent::Scan(ScanEvent::Finalized { .. })))
                && events
                    .iter()
                    .any(|event| matches!(event, AppEvent::Issues(IssuesEvent::Updated { .. })))
        },
        what,
    )
}

/// A check that was clear in the previous scan and is Critical in this one is
/// announced once; a refresh of the same scan and a repeat of the same
/// verdict stay quiet.
#[test]
fn a_new_critical_issue_is_announced_once_between_scans() {
    let mut harness = boot("new critical");
    harness
        .mocks
        .executor
        .script("logical_disk", TaskScript::ok(DISK_HEALTHY));
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Quick,
            })
            .is_accepted()
    );
    let events = pump_scan_settled(&mut harness, "the first projection");
    assert!(
        new_critical_ids(&events).is_empty(),
        "nothing to compare with yet"
    );

    harness
        .mocks
        .executor
        .script("logical_disk", TaskScript::ok(DISK_CRITICAL));
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Quick,
            })
            .is_accepted()
    );
    let events = pump_scan_settled(&mut harness, "the escalation");
    assert_eq!(new_critical_ids(&events), ["low_disk_space"]);

    assert!(
        harness
            .service
            .dispatch(AppCommand::RefreshIssues)
            .is_accepted()
    );
    let events = harness.pump_for("the refresh", |event| {
        matches!(event, AppEvent::Issues(IssuesEvent::Updated { .. }))
    });
    assert!(
        new_critical_ids(&events).is_empty(),
        "a refresh never announces"
    );

    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Quick,
            })
            .is_accepted()
    );
    let events = pump_scan_settled(&mut harness, "the repeat scan");
    assert!(
        new_critical_ids(&events).is_empty(),
        "still Critical is not new"
    );
    harness.shutdown(Duration::from_secs(2));
}

/// A baseline that could not decide (the task was not run) never turns into
/// an announcement when the next scan does decide.
#[test]
fn an_undecided_baseline_never_announces_a_new_critical_issue() {
    let mut harness = boot("unknown baseline");
    // A failed collector leaves `low_disk_space` Unknown, not clear.
    harness
        .mocks
        .executor
        .script("logical_disk", TaskScript::failed("WMI unavailable"));
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Quick,
            })
            .is_accepted()
    );
    pump_scan_settled(&mut harness, "the undecided projection");

    harness
        .mocks
        .executor
        .script("logical_disk", TaskScript::ok(DISK_CRITICAL));
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Quick,
            })
            .is_accepted()
    );
    let events = pump_scan_settled(&mut harness, "the decided projection");
    assert!(
        new_critical_ids(&events).is_empty(),
        "Unknown -> Critical is silent"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_targeted_request_without_any_targets_cannot_run_the_entire_catalog() {
    let mut ports = MockPorts::new();
    ports.executor = ScriptedExecutor::with_tasks(&["os_info", "logical_disk", "network_path"]);
    let mut h = boot_with("no_implicit_targets", ports);
    h.service
        .dispatch(AppCommand::UpdateSetting(SettingsUpdate::NetworkTests(
            true,
        )));
    h.pump_for("saved network setting", |e| {
        matches!(e, AppEvent::Settings(SettingsEvent::Updated { .. }))
    });
    for command in [
        AppCommand::StartScan {
            kind: ScanKind::Targeted,
        },
        AppCommand::StartTargetedScan { task_ids: vec![] },
        AppCommand::StartTargetedScan {
            task_ids: vec!["unknown".into()],
        },
    ] {
        assert!(
            !h.service.dispatch(command).is_accepted(),
            "a targeted request must name runnable tasks"
        );
    }
    h.pump_briefly();
    assert_eq!(h.mocks.executor.executed(), Vec::<String>::new());
    assert!(h.service.snapshot().scan.session_id.is_none());
    assert!(
        h.service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec!["os_info".into(), "os_info".into()]
            })
            .is_accepted()
    );
    h.pump_for("targeted result", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::Finalized { .. }))
    });
    assert_eq!(h.mocks.executor.executed(), ["os_info"]);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn five_disjoint_outcomes_and_a_retry_only_collect_the_permitted_gaps() {
    let mut mocks = MockPorts::new();
    mocks.executor = ScriptedExecutor::with_tasks(&[
        "os_info",
        "processor",
        "battery_report",
        "dism_scan_health",
        "network_path",
    ]);
    for (task, result) in [
        (
            "os_info",
            TaskScript::ok(r#"{"text":"timed out after 3 s"}"#),
        ),
        ("processor", TaskScript::failed("PRIVATE")),
        (
            "battery_report",
            TaskScript::failed("Battery did not finish within 120 s."),
        ),
        (
            "dism_scan_health",
            TaskScript::ok(r#"{"status":"Unreadable"}"#),
        ),
    ] {
        mocks.executor.script(task, result);
    }
    let mut h = boot_with("five_outcomes", mocks);
    assert!(
        h.service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Full
            })
            .is_accepted()
    );
    pump_scan_settled(&mut h, "full scope");
    let s = h.service.snapshot();
    let before = s.scan.session_id.clone();
    let original = s.scan.results[0].result.clone();
    let summary = s.scan_overview.as_deref().unwrap();
    assert_eq!(
        summary.task_summary(),
        "1 task collected · 1 failed · 1 timed out · 1 skipped · 1 inconclusive"
    );
    assert_eq!(s.scan.skipped_ids, ["network_path"]);
    assert_eq!(
        summary.retry_tasks,
        ["processor", "battery_report", "dism_scan_health"]
    );
    assert!(!summary.collection_details.join(" ").contains("PRIVATE"));
    let retry = summary.retry_tasks.clone();
    for id in &retry {
        h.mocks
            .executor
            .script(id, TaskScript::ok(r#"{"status":"Healthy"}"#));
    }
    assert!(
        h.service
            .dispatch(AppCommand::StartTargetedScan { task_ids: retry })
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().scan_overview.is_some() && !h.service.snapshot().scan_busy(),
        "retry only",
    );
    let s = h.service.snapshot();
    assert_eq!(s.scan.session_id, before);
    assert!(std::sync::Arc::ptr_eq(&s.scan.results[0].result, &original));
    let view = s.scan_overview.as_deref().unwrap();
    assert_eq!(
        (
            view.collected,
            view.failed,
            view.timed_out,
            view.skipped,
            view.inconclusive
        ),
        (4, 0, 0, 1, 0)
    );
    assert!(view.retry_label().is_none());
    let executed = h.mocks.executor.executed();
    assert_eq!(executed.len(), 7);
    assert_eq!(executed.iter().filter(|id| *id == "os_info").count(), 1);
    assert!(!executed.iter().any(|id| id == "network_path"));
    h.shutdown(Duration::from_secs(2));
}

#[cfg(feature = "validation")]
#[test]
fn isolated_validation_times_only_selected_tasks_and_never_persists_payloads() {
    let mocks = MockPorts::new();
    mocks
        .executor
        .script("os_info", TaskScript::ok("private raw data"));
    mocks.executor.script(
        "processor",
        TaskScript::failed("private timed out after 9 s"),
    );
    let mut h = support::start_with("timings", mocks, |mut config| {
        config.validation_scan_timing_path = Some(
            config
                .history_storage_dir
                .as_ref()
                .unwrap()
                .join("times.json"),
        );
        config
    });
    let file = h.directory.path().join("times.json");
    assert!(
        h.service
            .dispatch(AppCommand::Start {
                startup_scan: false
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().system_info.is_some() && !h.service.snapshot().settings_loading,
        "host",
    );
    h.commit_scan();
    let bytes = std::fs::read_to_string(&file).unwrap();
    assert!(!bytes.contains("private"));
    let evidence: serde_json::Value = serde_json::from_str(&bytes).unwrap();
    let tasks = evidence["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 3);
    assert!(
        tasks
            .iter()
            .all(|row| row["queuedMs"].is_u64() && row["durationMs"].is_u64())
    );
    assert!(
        tasks
            .iter()
            .any(|row| row["id"] == "processor" && row["outcome"] == "timed_out")
    );
    std::fs::remove_file(&file).unwrap();
    assert!(
        h.service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec!["os_info".into()]
            })
            .is_accepted()
    );
    h.pump_for("rechecked", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::TargetedCommitted { .. }))
    });
    let evidence: serde_json::Value =
        serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(evidence["selected"], 1);
    assert_eq!(evidence["tasks"][0]["id"], "os_info");
    h.shutdown(Duration::from_secs(2));
}
