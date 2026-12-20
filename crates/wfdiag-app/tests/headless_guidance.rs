//! The dashboard uses the same scan, rights and history policies as Diagnostics.
mod support;

use std::time::Duration;
use support::{Harness, boot_with};
use wfdiag_app::{
    AppCommand, AppEvent, HistoryEvent, ScanEvent,
    ports::mock::{MockPorts, ScriptedExecutor, TaskScript},
};
use wfdiag_native_diagnostics::ScanKind;
use wfdiag_native_issues::guidance::{Area, Symptom};

// Reference, recovery and timeline tests below use the same NTFS volume.
// Keep both WMI string and numeric shapes in the fixture set.
fn known_disk(free: impl Into<serde_json::Value>) -> TaskScript {
    let free = free.into();
    TaskScript::ok(
        serde_json::json!([{
            "Name": "C:", "SystemName": "TEST-PC", "VolumeSerialNumber": "A90BD053",
            "FileSystem": "NTFS", "Size": "100000", "FreeSpace": free,
        }])
        .to_string(),
    )
}

fn setup() -> MockPorts {
    let mut ports = MockPorts::new();
    ports.executor = ScriptedExecutor::with_tasks(&[
        "comp_system",
        "os_info",
        "logical_disk",
        "network_adapter",
        "network_path",
        "performance",
        "media_devices",
        "boot_performance",
    ]);
    ports.executor.script("logical_disk", known_disk("2500"));
    ports
}

fn scan(h: &mut Harness, command: AppCommand) -> String {
    assert!(h.service.dispatch(command).is_accepted());
    h.pump_until(
        |h, _| {
            let snap = h.service.snapshot();
            snap.scan_overview.is_some()
                && !snap.scan_busy()
                && snap.guidance.current.is_some()
                && !snap.guidance.saving
        },
        "case saved",
    );
    let view = &h.service.snapshot().guidance;
    assert!(view.error.is_none(), "{:?}", view.error);
    view.current.as_ref().unwrap().session_id.clone()
}
fn start(s: Symptom) -> AppCommand {
    AppCommand::StartScan {
        kind: ScanKind::Guided(s),
    }
}

#[test]
fn guided_checks_respect_privacy_preserve_notes_and_clear_without_resurrecting_scans() {
    let mut h = boot_with("guided", setup());
    let id = scan(&mut h, start(Symptom::Internet));
    let s = h.service.snapshot();
    assert_eq!(
        s.scan.task_ids,
        ["comp_system", "os_info", "network_adapter"]
    );
    assert!(
        !h.mocks
            .executor
            .executed()
            .iter()
            .any(|t| t == "network_path")
    );
    assert!(s.guidance.retained);
    let note = |id: &str, text: &str| AppCommand::UpdateCase {
        session_id: id.into(),
        note: text.into(),
        resolved: false,
    };
    assert!(
        !h.service
            .dispatch(note(&id, &"x".repeat(801)))
            .is_accepted()
    );
    assert!(
        h.service
            .dispatch(note(&id, "Restarted router"))
            .is_accepted()
    );
    h.pump_until(|h, _| !h.service.snapshot().guidance.saving, "saved note");
    assert_eq!(scan(&mut h, AppCommand::RecheckCase), id);
    h.mocks.environment.advance(1500);
    let second = scan(&mut h, start(Symptom::Space));
    assert_ne!(second, id);
    assert!(!h.service.dispatch(note(&id, "stale")).is_accepted());
    let state = &h.service.snapshot().guidance;
    assert_eq!(state.current.as_ref().unwrap().note, "");
    assert!(
        state
            .health
            .iter()
            .any(|s| s.area == Area::Storage && s.found > 0)
    );
    assert_eq!(state.recent[0].note, "Restarted router");
    assert_eq!(state.recent[0].rechecks.len(), 1);
    assert!(
        state.changes.is_empty(),
        "previous scan never checked disk space"
    );
    h.mocks.environment.advance(1500);
    let resumed = scan(
        &mut h,
        AppCommand::ResumeCase {
            session_id: id.clone(),
        },
    );
    assert_ne!(resumed, id);
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    assert_eq!(case.note, "Restarted router");
    assert_eq!(case.symptom, Some(Symptom::Internet));
    assert!(h.service.dispatch(AppCommand::ClearHistory).is_accepted());
    h.pump_for("history clear", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Cleared))
    });
    let view = &h.service.snapshot().guidance;
    assert_eq!(view.current.as_ref().unwrap().note, "");
    assert!(!view.retained && view.recent.is_empty());
    assert!(
        !h.service
            .dispatch(AppCommand::ResumeCase { session_id: id })
            .is_accepted()
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn cases_reload_from_history_and_cancelled_replacement_does_not_leak_notes() {
    let mut h = boot_with("reopen", setup());
    let id = scan(&mut h, start(Symptom::Space));
    assert!(
        h.service
            .dispatch(AppCommand::UpdateCase {
                session_id: id.clone(),
                note: "My private case".into(),
                resolved: true
            })
            .is_accepted()
    );
    h.pump_until(|h, _| !h.service.snapshot().guidance.saving, "saved");
    let _ = h.service.shutdown(Duration::from_secs(2));
    let mut h2 = support::start_with("restart", setup(), |c| {
        c.with_history_dir(h.directory.path())
    });
    h2.service.dispatch(AppCommand::Start {
        startup_scan: false,
    });
    h2.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            !s.settings_loading && s.system_info.is_some() && !s.guidance.recent.is_empty()
        },
        "saved case",
    );
    let old = &h2.service.snapshot().guidance.recent[0];
    assert_eq!(old.session_id, id);
    assert!(old.symptom_resolved);
    assert_eq!(old.note, "My private case");
    let first = scan(&mut h2, start(Symptom::Internet));
    let held = h2.mocks.executor.hold("logical_disk");
    assert!(
        h2.service
            .dispatch(AppCommand::ResumeCase { session_id: id })
            .is_accepted()
    );
    h2.pump_for("start", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::Started { .. }))
    });
    held.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(h2.service.dispatch(AppCommand::CancelScan).is_accepted());
    h2.pump_for("acknowledge", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::CancelAcknowledged))
    });
    h2.mocks.executor.release();
    h2.pump_for("stopped", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::Cancelled))
    });
    assert_eq!(
        h2.service
            .snapshot()
            .guidance
            .current
            .as_ref()
            .unwrap()
            .session_id,
        first
    );
    scan(&mut h2, start(Symptom::Audio));
    assert_eq!(
        h2.service
            .snapshot()
            .guidance
            .current
            .as_ref()
            .unwrap()
            .note,
        ""
    );
    h2.shutdown(Duration::from_secs(2));
}

#[test]
fn disabled_retention_keeps_the_case_in_memory() {
    let mocks = setup();
    let settings = wfdiag_native_settings::AppSettings {
        retain_history: false,
        ..wfdiag_native_settings::AppSettings::default()
    };
    mocks
        .settings_storage
        .seed(serde_json::to_vec(&settings).unwrap());
    let mut h = boot_with("session-only", mocks);
    let id = scan(&mut h, start(Symptom::Slow));
    assert!(
        h.service
            .dispatch(AppCommand::UpdateCase {
                session_id: id,
                note: "Local only".into(),
                resolved: false
            })
            .is_accepted()
    );
    assert!(!h.service.snapshot().guidance.retained);
    scan(&mut h, start(Symptom::Space));
    assert_eq!(h.service.snapshot().guidance.recent.len(), 0);
    h.service.dispatch(AppCommand::ListHistory);
    h.pump_for("empty history", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    assert_eq!(h.service.snapshot().history.summaries.len(), 0);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_health_area_refresh_keeps_other_results_and_full_scan_scope() {
    let mut h = boot_with("area", setup());
    let original = scan(
        &mut h,
        AppCommand::StartScan {
            kind: ScanKind::Full,
        },
    );
    let count = h.service.snapshot().scan.results.len();
    let before = h
        .service
        .snapshot()
        .scan
        .results
        .iter()
        .find(|r| r.task_id == "os_info")
        .unwrap()
        .result
        .clone();
    h.mocks.executor.script("logical_disk", known_disk("90000"));
    let overlay = scan(
        &mut h,
        AppCommand::StartTargetedScan {
            task_ids: Area::Storage.source_tasks(),
        },
    );
    assert_eq!(overlay, original);
    let s = h.service.snapshot();
    assert_eq!(s.scan.results.len(), count);
    assert!(std::sync::Arc::ptr_eq(
        &before,
        &s.scan
            .results
            .iter()
            .find(|r| r.task_id == "os_info")
            .unwrap()
            .result
    ));
    assert!(s.guidance.timeline.iter().any(
        |row| row.title == "Verified clear on recheck" && row.detail.contains("Low Disk Space")
    ));
    h.mocks.environment.advance(1800);
    let continued = scan(
        &mut h,
        AppCommand::ResumeCase {
            session_id: original.clone(),
        },
    );
    assert_ne!(continued, original);
    assert_eq!(h.service.snapshot().scan.scan_kind, Some(ScanKind::Full));
    assert_eq!(h.service.snapshot().scan.results.len(), count);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_clock_change_while_the_app_is_closed_is_not_offered_as_a_restart() {
    use wfdiag_native_issues::{
        Timestamp,
        guidance::{Attempt, Outcome},
    };
    let mut h = boot_with("before_clock_change", setup());
    let id = scan(&mut h, start(Symptom::Update));
    let mut saved = (*h.service.snapshot().guidance.current.clone().unwrap()).clone();
    let _ = h.service.shutdown(Duration::from_secs(2));
    // The repair ran 8000 seconds into a boot whose start record says 990001.
    saved.log(Attempt {
        at: Timestamp::from_secs(1_749_998_000),
        boot: Some(Timestamp::from_secs(1_749_990_000)),
        boot_started: Some(Timestamp::from_secs(1_749_990_001)),
        issue_id: Some("pending_reboot".into()),
        action_id: "restart_system".into(),
        outcome: Outcome::RestartNeeded,
    });
    let dir = h.directory.path();
    wfdiag_native_history::ScanStorage::new_in(dir.to_owned(), || (true, 30), Vec::new)
        .unwrap()
        .update_case(saved)
        .unwrap();
    // The clock was then set 9000 seconds forward, so Windows reports that
    // same boot as starting after the repair.
    let reopen = |label, started: i64| {
        let ports = setup();
        ports
            .environment
            .set_boot_time(Some(Timestamp::from_secs(1_749_999_000)));
        ports
            .environment
            .set_boot_started(Some(Timestamp::from_secs(started)));
        let mut run = support::start_with(label, ports, |c| c.with_history_dir(dir));
        run.service.dispatch(AppCommand::Start {
            startup_scan: false,
        });
        run.pump_until(
            |h, _| {
                let s = h.service.snapshot();
                !s.settings_loading
                    && s.system_info.is_some()
                    && s.guidance.recent.iter().any(|case| case.session_id == id)
            },
            "saved session restored",
        );
        run.pump_briefly();
        run
    };
    let mut same_boot = reopen("after_clock_change", 1_749_990_001);
    assert!(
        same_boot
            .service
            .snapshot()
            .guidance
            .restart_offer
            .is_none(),
        "the boot record is unchanged, so Windows did not restart"
    );
    assert!(
        !same_boot
            .service
            .dispatch(AppCommand::CheckAfterRestart {
                session_id: id.clone(),
            })
            .is_accepted(),
        "a restart check cannot be forced either"
    );
    same_boot.shutdown(Duration::from_secs(2));
    // A real restart writes a new record, and the offer appears as before.
    let restarted = reopen("after_real_restart", 1_749_999_001);
    assert!(
        restarted
            .service
            .snapshot()
            .guidance
            .restart_offer
            .is_some()
    );
    restarted.shutdown(Duration::from_secs(2));
}

#[test]
fn after_boot_only_offers_a_fresh_check_and_never_replays_the_repair() {
    use wfdiag_native_issues::{
        Timestamp,
        guidance::{Attempt, Outcome},
    };
    let mut h = boot_with("before_boot", setup());
    let id = scan(&mut h, start(Symptom::Update));
    let mut saved = (*h.service.snapshot().guidance.current.clone().unwrap()).clone();
    let _ = h.service.shutdown(Duration::from_secs(2));
    saved.log(Attempt {
        at: Timestamp::from_secs(1_749_998_000),
        boot: Some(Timestamp::from_secs(1_749_990_000)),
        boot_started: None,
        issue_id: Some("pending_reboot".into()),
        action_id: "restart_system".into(),
        outcome: Outcome::RestartNeeded,
    });
    let dir = h.directory.path();
    wfdiag_native_history::ScanStorage::new_in(dir.to_owned(), || (true, 30), Vec::new)
        .unwrap()
        .update_case(saved)
        .unwrap();
    let reopen = |label| {
        let mut ports = setup();
        ports
            .environment
            .set_boot_time(Some(Timestamp::from_secs(1_749_999_000)));
        ports.executor =
            ScriptedExecutor::with_tasks(&["os_info", "pending_reboot", "logical_disk"]);
        ports.executor.script(
            "pending_reboot",
            TaskScript::ok(r#"{"pending":false,"reasons":[]}"#),
        );
        let mut run = support::start_with(label, ports, |c| c.with_history_dir(dir));
        run.service.dispatch(AppCommand::Start {
            startup_scan: false,
        });
        run.pump_until(
            |h, _| {
                let s = h.service.snapshot();
                s.guidance.restart_offer.is_some() && !s.settings_loading && s.system_info.is_some()
            },
            "after-restart offer",
        );
        assert_eq!(run.mocks.executor.executed(), Vec::<String>::new());
        run
    };
    let mut later = reopen("dismiss_after_boot");
    assert!(
        later
            .service
            .dispatch(AppCommand::DismissRestartCheck)
            .is_accepted()
    );
    assert!(later.service.snapshot().guidance.restart_offer.is_none());
    assert!(
        !later
            .service
            .dispatch(AppCommand::CheckAfterRestart {
                session_id: id.clone()
            })
            .is_accepted()
    );
    later.shutdown(Duration::from_secs(2));
    let mut next = reopen("after_boot");
    scan(&mut next, AppCommand::CheckAfterRestart { session_id: id });
    assert_eq!(next.mocks.executor.executed(), ["pending_reboot"]);
    let view = &next.service.snapshot().guidance;
    assert!(view.restart_offer.is_none());
    assert_eq!(
        view.current.as_ref().unwrap().attempts[0].outcome,
        Outcome::Cleared
    );
    let outcomes: Vec<_> = view
        .timeline
        .iter()
        .filter(|row| row.source == wfdiag_native_issues::guidance::TimelineSource::Action)
        .map(|row| row.detail.as_str())
        .collect();
    assert_eq!(
        outcomes,
        [Outcome::Cleared.label()],
        "show only the latest verdict for the same action"
    );
    next.shutdown(Duration::from_secs(2));
}

/// A saved checklist session with a pending restart verdict, reopened after
/// a new boot with its own review on screen. The last item owns the History
/// folder and must outlive the test.
fn checklist_review_after_restart(
    name: &str,
) -> (
    support::Harness,
    String,
    wfdiag_app::domain::checklist::Review,
    support::TempDir,
) {
    use wfdiag_native_issues::{
        Timestamp,
        guidance::{Attempt, Outcome},
    };
    let mut h = boot_with(&format!("{name}_before_boot"), setup());
    let id = scan(&mut h, start(Symptom::Update));
    let mut saved = (*h.service.snapshot().guidance.current.clone().unwrap()).clone();
    let _ = h.service.shutdown(Duration::from_secs(2));
    // Shape the saved session as a reviewed WindowsForum checklist.
    saved.symptom = None;
    saved.note = "note from the saved session".into();
    saved.checklist = vec!["os_info".into(), "pending_reboot".into()];
    saved.log(Attempt {
        at: Timestamp::from_secs(1_749_998_000),
        boot: Some(Timestamp::from_secs(1_749_990_000)),
        boot_started: None,
        issue_id: Some("pending_reboot".into()),
        action_id: "restart_system".into(),
        outcome: Outcome::RestartNeeded,
    });
    let dir = h.directory.path();
    wfdiag_native_history::ScanStorage::new_in(dir.to_owned(), || (true, 30), Vec::new)
        .unwrap()
        .update_case(saved)
        .unwrap();
    let mut ports = setup();
    ports
        .environment
        .set_boot_time(Some(Timestamp::from_secs(1_749_999_000)));
    ports.executor = ScriptedExecutor::with_tasks(&["os_info", "pending_reboot", "logical_disk"]);
    ports.executor.script(
        "pending_reboot",
        TaskScript::ok(r#"{"pending":false,"reasons":[]}"#),
    );
    let mut later = support::start_with(&format!("{name}_after_boot"), ports, |c| {
        c.with_history_dir(dir)
    });
    later.service.dispatch(AppCommand::Start {
        startup_scan: false,
    });
    later.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            s.guidance.restart_offer.is_some() && !s.settings_loading && s.system_info.is_some()
        },
        "after-restart offer",
    );
    let outcome = later.service.dispatch(AppCommand::CheckAfterRestart {
        session_id: id.clone(),
    });
    assert!(outcome.is_accepted(), "{outcome:?}");
    later.pump_briefly();
    assert_eq!(
        later.mocks.executor.executed(),
        Vec::<String>::new(),
        "a checklist session is never rescanned outside its own review"
    );
    let review = later
        .service
        .snapshot()
        .checklist
        .review
        .clone()
        .expect("the saved checks are offered for review");
    (later, id, review, h.directory)
}

fn run_review(h: &mut support::Harness, review: &wfdiag_app::domain::checklist::Review) {
    let outcome = h.service.dispatch(AppCommand::Checklist(
        review.run(wfdiag_app::domain::checklist::Permission::LocalOnly),
    ));
    assert!(outcome.is_accepted(), "{outcome:?}");
    h.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            !s.scan_busy() && s.scan_overview.is_some() && !s.guidance.saving
        },
        "the reviewed checklist",
    );
}

#[test]
fn a_checklist_case_after_restart_returns_to_its_own_review() {
    use wfdiag_native_issues::guidance::Outcome;
    let (mut later, _, review, _history) = checklist_review_after_restart("checklist");
    // Running exactly that review records the restart verdict on the case.
    run_review(&mut later, &review);
    let view = &later.service.snapshot().guidance;
    assert!(view.restart_offer.is_none(), "the offer cannot loop");
    let current = view.current.as_ref().unwrap();
    assert!(!current.checklist.is_empty(), "still a checklist session");
    assert_eq!(
        current.attempts.last().map(|a| a.outcome),
        Some(Outcome::Cleared),
        "{:?}",
        current.attempts
    );
    assert_eq!(current.note, "note from the saved session");
    later.shutdown(Duration::from_secs(2));
}

#[test]
fn a_refused_checklist_run_keeps_the_offer_to_continue() {
    use wfdiag_app::domain::checklist::Permission;
    use wfdiag_native_issues::guidance::Outcome;
    let (mut later, _, review, _history) = checklist_review_after_restart("checklist_refused");
    // This review has no connection test, so that answer is refused and the
    // review stays open.
    let refused = later.service.dispatch(AppCommand::Checklist(
        review.run(Permission::IncludeOneConnectionTest),
    ));
    assert!(!refused.is_accepted(), "{refused:?}");
    assert!(later.service.snapshot().checklist.review.is_some());
    run_review(&mut later, &review);
    let current = later.service.snapshot().guidance.current.clone().unwrap();
    assert_eq!(
        current.attempts.last().map(|a| a.outcome),
        Some(Outcome::Cleared),
        "the second answer still records the restart verdict: {:?}",
        current.attempts
    );
    later.shutdown(Duration::from_secs(2));
}

fn assert_starts_fresh(later: &support::Harness, id: &str) {
    let current = later
        .service
        .snapshot()
        .guidance
        .current
        .clone()
        .expect("a new session");
    assert_ne!(current.session_id, id);
    assert_eq!(current.note, "", "the removed note is not copied");
    assert!(
        current.attempts.is_empty(),
        "the removed attempts are not copied: {:?}",
        current.attempts
    );
}

/// The record can also leave History without a delete command: retention,
/// or a file removed behind the app. The next listing shows that.
#[test]
fn a_checklist_session_that_left_history_is_not_continued() {
    let (mut later, id, review, history) = checklist_review_after_restart("checklist_gone");
    std::fs::remove_file(history.path().join(format!("{id}.enc"))).unwrap();
    assert!(
        later
            .service
            .dispatch(AppCommand::ListHistory)
            .is_accepted()
    );
    later.pump_for("saved sessions", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    assert!(later.service.snapshot().history.summaries.is_empty());
    run_review(&mut later, &review);
    assert_starts_fresh(&later, &id);
    later.shutdown(Duration::from_secs(2));
}

#[test]
fn deleting_a_checklist_session_ends_the_offer_to_continue_it() {
    let (mut later, id, review, _history) = checklist_review_after_restart("checklist_deleted");
    assert!(
        later
            .service
            .dispatch(AppCommand::ListHistory)
            .is_accepted()
    );
    later.pump_for("saved sessions", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    let outcome = later
        .service
        .dispatch(AppCommand::ReviewHistoryDeletion(Some(id.clone())));
    assert!(
        outcome.is_accepted(),
        "{outcome:?} {:?}",
        later.service.snapshot().history.summaries
    );
    let confirmed = later
        .service
        .snapshot()
        .history
        .delete_review
        .clone()
        .unwrap();
    assert!(
        later
            .service
            .dispatch(AppCommand::DeleteHistoryScan(confirmed))
            .is_accepted()
    );
    later.pump_for("deleted", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Deleted { .. }))
    });
    // The review is only a list of built-in checks, so it may still run.
    // Nothing of the deleted session may follow it into the new one.
    run_review(&mut later, &review);
    assert_starts_fresh(&later, &id);
    later.shutdown(Duration::from_secs(2));
}

#[test]
fn failed_and_skipped_rechecks_keep_prior_readings_until_a_verified_recovery() {
    use wfdiag_native_issues::guidance::ChangeKind;
    let mut h = boot_with("evidence_gap", setup());
    scan(&mut h, start(Symptom::Space));
    let original = h.service.snapshot().guidance.current.as_ref().unwrap().at;
    h.mocks.environment.advance(4000);
    h.mocks
        .executor
        .script("logical_disk", TaskScript::failed("PRIVATE disk timeout"));
    let targeted = |tasks: &[&str]| AppCommand::StartTargetedScan {
        task_ids: tasks.iter().map(|t| (*t).to_owned()).collect(),
    };
    scan(
        &mut h,
        targeted(&["logical_disk", "network_path", "os_info"]),
    );
    let view = &h.service.snapshot().guidance;
    let case = view.current.as_ref().unwrap();
    let last = case.rechecks.last().unwrap();
    let coverage = last.coverage.as_ref().unwrap();
    assert_eq!(last.changes.len(), 0);
    assert_eq!(coverage.collected, ["os_info"]);
    assert_eq!(coverage.failed, ["logical_disk"]);
    assert_eq!(coverage.skipped, ["network_path"]);
    assert_eq!(coverage.comparable, 0);
    assert_eq!(coverage.previous[0].at, original);
    let notes = coverage.notices(|id| Some(id.to_owned()));
    assert_eq!(notes[0].retry.as_deref(), Some("Retry disk check"));
    assert!(notes[0].detail.contains("Free space on C:"));
    assert!(notes[1].retry.is_none());
    assert!(
        view.timeline
            .iter()
            .any(|v| v.title == "Rechecked" && v.detail.contains("1 failed"))
    );
    let question = case.investigation(true);
    assert!(question.contains("1 skipped"));
    assert!(!question.contains("PRIVATE") && !question.contains("Free space on C:"));
    h.mocks
        .executor
        .script("logical_disk", TaskScript::ok("{}"));
    scan(&mut h, targeted(&["logical_disk"]));
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    let coverage = case.rechecks.last().unwrap().coverage.as_ref().unwrap();
    assert_eq!(coverage.incomplete, ["logical_disk"]);
    assert_eq!(coverage.previous[0].at, original);
    h.mocks.executor.script("logical_disk", known_disk("50000"));
    scan(&mut h, targeted(&["logical_disk"]));
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    let last = case.rechecks.last().unwrap();
    assert!(
        last.changes
            .iter()
            .any(|c| c.kind == ChangeKind::Resolved && c.text == "Low Disk Space")
    );
    assert_eq!(last.coverage.as_ref().unwrap().comparable, 1);
    let count = case.rechecks.len();
    let held = h.mocks.executor.hold("logical_disk");
    h.service.dispatch(targeted(&["logical_disk"]));
    h.pump_for("start", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::Started { .. }))
    });
    held.recv_timeout(Duration::from_secs(5)).unwrap();
    h.service.dispatch(AppCommand::CancelScan);
    h.pump_for("ack", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::CancelAcknowledged))
    });
    h.mocks.executor.release();
    h.pump_for("cancel", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::Cancelled))
    });
    assert_eq!(
        h.service
            .snapshot()
            .guidance
            .current
            .as_ref()
            .unwrap()
            .rechecks
            .len(),
        count
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn printer_and_audio_advice_tracks_the_service_and_selected_device() {
    let mut mocks = setup();
    mocks.executor = ScriptedExecutor::with_tasks(&[
        "comp_system",
        "os_info",
        "services",
        "printer",
        "media_devices",
        "device_errors",
    ]);
    let services = |spooler: &str| {
        TaskScript::ok(format!(
            r#"[{{"Name":"Themes","State":"Stopped","StartMode":"Auto"}},{{"Name":"Spooler","State":"{spooler}","StartMode":"Auto"}},{{"Name":"wuauserv","State":"Running","StartMode":"Auto"}},{{"Name":"Audiosrv","State":"Running","StartMode":"Auto"}},{{"Name":"BITS","State":"Running","StartMode":"Auto"}},{{"Name":"bthserv","State":"Stopped","StartMode":"Manual"}}]"#
        ))
    };
    mocks.executor.script("services", services("Running"));
    mocks.executor.script("printer",TaskScript::ok(r#"[{"Name":"Office PRIVATE","WorkOffline":false,"PrinterStatus":3},{"Name":"Downstairs PRIVATE","WorkOffline":true}]"#));
    mocks.executor.script(
        "device_errors",
        TaskScript::ok(r#"[{"Name":"GPU","PNPClass":"Display","ConfigManagerErrorCode":10}]"#),
    );
    mocks.executor.script(
        "media_devices",
        TaskScript::ok(
            r#"[{"Name":"Headset PRIVATE","PNPClass":"Bluetooth","ConfigManagerErrorCode":0}]"#,
        ),
    );
    let mut h = boot_with("specific_device", mocks);
    for symptom in [Symptom::Audio, Symptom::Printer] {
        h.mocks.environment.advance(2500);
        scan(&mut h, start(symptom));
        let s = h.service.snapshot();
        let case = s.guidance.current.as_ref().unwrap();
        assert!(s.guidance.recommendation.is_none());
        let overview = s.scan_overview.as_ref().unwrap();
        assert!(overview.first_message(&s.issues).is_none());
        assert!(
            overview
                .findings
                .iter()
                .any(|f| f.issue_id == "stopped_services")
        );
        assert!(!case.investigation(false).contains("Stopped Services"));
        assert!(!case.investigation(false).contains("PRIVATE"));
        assert!(!case.relevant("device_manager_errors"));
        assert!(!case.relevant("stopped_services"));
    }
    let case = h.service.snapshot().guidance.current.clone().unwrap();
    let select = |i| AppCommand::ChooseCaseDevice {
        session_id: case.session_id.clone(),
        device: case.devices().get(i).cloned(),
    };
    assert!(h.service.dispatch(select(1usize)).is_accepted());
    let current = h.service.snapshot().guidance.current.as_ref().unwrap();
    assert!(current.device_advice().unwrap().contains("marked offline"));
    assert!(!current.investigation(false).contains("PRIVATE"));
    assert!(h.service.dispatch(select(0)).is_accepted());
    assert!(
        h.service
            .snapshot()
            .guidance
            .current
            .as_ref()
            .unwrap()
            .device_advice()
            .unwrap()
            .contains("test page")
    );
    h.mocks.executor.script("services", services("Stopped"));
    scan(&mut h, AppCommand::RecheckCase);
    let s = h.service.snapshot();
    assert!(
        s.guidance
            .current
            .as_ref()
            .unwrap()
            .device_advice()
            .unwrap()
            .contains("Print Spooler is stopped")
    );
    assert!(s.guidance.recommendation.is_none());
    h.mocks.environment.advance(2500);
    scan(&mut h, start(Symptom::Audio));
    assert!(!h.service.dispatch(select(0)).is_accepted());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn resume_compares_against_selected_disk_session_even_after_a_network_scan() {
    use wfdiag_native_issues::guidance::ChangeKind;
    let mut h = boot_with("correct_baseline", setup());
    let source = scan(&mut h, start(Symptom::Space));
    h.mocks.environment.advance(2500);
    scan(&mut h, start(Symptom::Internet));
    h.mocks.executor.script("logical_disk", known_disk("50000"));
    h.mocks.environment.advance(2500);
    scan(
        &mut h,
        AppCommand::ResumeCase {
            session_id: source.clone(),
        },
    );
    let view = &h.service.snapshot().guidance;
    assert_eq!(
        view.current.as_ref().unwrap().resumed_from.as_ref(),
        Some(&source)
    );
    assert!(
        view.comparison_label
            .as_deref()
            .unwrap()
            .starts_with("Resumed session · Low disk space")
    );
    assert!(
        view.changes
            .iter()
            .any(|r| r.kind == ChangeKind::Resolved && r.text == "Low Disk Space")
    );
    assert!(view.changes.iter().any(|r| r.text.contains("Free space")));
    h.service.dispatch(AppCommand::ClearHistory);
    h.pump_for("clear", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Cleared))
    });
    let view = &h.service.snapshot().guidance;
    assert!(view.changes.is_empty() && view.comparison_label.is_none());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn clearing_history_during_a_scan_keeps_that_scan_linked_to_its_new_record() {
    let mut h = boot_with("clear_mid_scan", setup());
    let first = scan(&mut h, start(Symptom::Space));
    // The next scan is still collecting when History is cleared.
    let started = h.mocks.executor.hold("logical_disk");
    assert!(h.service.dispatch(start(Symptom::Space)).is_accepted());
    h.pump_until(|_, _| started.try_recv().is_ok(), "the second scan");
    assert!(h.service.dispatch(AppCommand::ClearHistory).is_accepted());
    h.pump_for("clear", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Cleared))
    });
    h.mocks.executor.release();
    h.pump_for("the second scan saved after the clear", |e| {
        matches!(
            e,
            AppEvent::Scan(ScanEvent::Finalized {
                history: Some(Ok(())),
                ..
            })
        )
    });
    h.pump_until(
        |h, _| !h.service.snapshot().guidance.saving,
        "session details written",
    );
    h.pump_briefly();
    let view = &h.service.snapshot().guidance;
    let second = view.current.as_ref().unwrap().session_id.clone();
    assert_ne!(second, first);
    assert!(view.error.is_none(), "{:?}", view.error);
    assert!(
        view.retained,
        "the record was written after the clear, so the session is saved"
    );
    // Its session details were written beside the scan, so it survives a relaunch.
    let saved = wfdiag_native_history::ScanStorage::new_in(
        h.directory.path().to_owned(),
        || (true, 30),
        Vec::new,
    )
    .unwrap()
    .recent_cases()
    .unwrap();
    assert_eq!(
        saved
            .iter()
            .map(|case| case.session_id.as_str())
            .collect::<Vec<_>>(),
        [second.as_str()]
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn consecutive_saves_expire_the_reference_without_another_history_visit() {
    let mut h = boot_with("unlisted_saves", setup());
    let mut settings = h.service.snapshot().settings.clone();
    settings.history_limit = 2;
    assert!(
        h.service
            .dispatch(AppCommand::SaveSettings(Box::new(settings)))
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().settings.history_limit == 2,
        "retention",
    );
    let first = scan(&mut h, start(Symptom::Space));
    h.service.dispatch(AppCommand::ListHistory);
    h.pump_for("list", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    assert!(
        h.service
            .dispatch(AppCommand::SetKnownGood {
                session_id: Some(first.clone())
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().guidance.known_good.is_some(),
        "reference",
    );
    for still_kept in [true, false] {
        h.mocks.environment.advance(3000);
        scan(&mut h, start(Symptom::Space));
        h.pump_until(
            |h, _| !h.service.snapshot().guidance.reference_pending,
            "reference settled",
        );
        let g = &h.service.snapshot().guidance;
        assert_eq!(g.known_good.is_some(), still_kept);
        assert_eq!(g.reference_error.is_some(), !still_kept);
    }
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn known_good_compares_original_readings_survives_relaunch_and_respects_clear() {
    let mut h = boot_with("pick_known_good", setup());
    h.mocks.executor.script("logical_disk", known_disk("90000"));
    let first = scan(&mut h, start(Symptom::Space));
    let choose = |id| AppCommand::SetKnownGood { session_id: id };
    assert!(
        !h.service
            .dispatch(choose(Some("missing".into())))
            .is_accepted()
    );
    assert!(
        h.service
            .dispatch(choose(Some(first.clone())))
            .is_accepted()
    );
    h.pump_until(
        |h, _| !h.service.snapshot().guidance.reference_pending,
        "stored baseline",
    );
    assert_eq!(
        h.service
            .snapshot()
            .guidance
            .known_good
            .as_ref()
            .unwrap()
            .session_id,
        first
    );
    h.mocks.executor.script("logical_disk", known_disk("3000"));
    scan(&mut h, AppCommand::RecheckCase);
    assert!(
        h.service
            .snapshot()
            .guidance
            .changes
            .iter()
            .any(|c| c.text == "Low Disk Space")
    );
    let _ = h.service.shutdown(Duration::from_secs(2));
    let mut next = support::start_with("known_good_reopened", setup(), |c| {
        c.with_history_dir(h.directory.path())
    });
    next.service.dispatch(AppCommand::Start {
        startup_scan: false,
    });
    next.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            !s.settings_loading && s.system_info.is_some() && s.guidance.known_good.is_some()
        },
        "baseline restored",
    );
    next.mocks.environment.advance(4000);
    scan(&mut next, start(Symptom::Space));
    next.pump_until(
        |h, _| !h.service.snapshot().guidance.reference_pending,
        "baseline retention",
    );
    let view = &next.service.snapshot().guidance;
    assert!(
        view.comparison_label
            .as_deref()
            .unwrap()
            .contains("Known-good scan")
    );
    assert!(view.changes.iter().any(|c| c.text == "Low Disk Space"));
    assert!(next.service.dispatch(choose(None)).is_accepted());
    next.pump_until(
        |h, _| h.service.snapshot().guidance.known_good.is_none(),
        "cleared reference",
    );
    assert!(next.service.dispatch(choose(Some(first))).is_accepted());
    next.service.dispatch(AppCommand::ClearHistory);
    next.pump_for("clear history", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Cleared))
    });
    let view = &next.service.snapshot().guidance;
    assert!(view.known_good.is_none() && view.recent.is_empty() && view.changes.is_empty());
    next.shutdown(Duration::from_secs(2));
}

#[test]
fn one_time_network_choice_cannot_leak_to_rechecks_or_other_sessions() {
    use wfdiag_app::domain::follow_up::CheckChoice;
    let mut h = boot_with("once_only", setup());
    let answer = |id: &str, choice| AppCommand::AnswerFollowUp {
        session_id: id.to_string(),
        choice,
    };
    let first = scan(&mut h, start(Symptom::Internet));
    let offer = h.service.snapshot().guidance.suggestion.as_ref().unwrap();
    assert_eq!(offer.choice, CheckChoice::ConnectivityOnce);
    assert!(
        offer.detail.contains("1.1.1.1:443") && offer.detail.contains("www.msftconnecttest.com")
    );
    assert!(
        h.service
            .dispatch(answer(&first, CheckChoice::Decline))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(answer(&first, CheckChoice::ConnectivityOnce))
            .is_accepted()
    );
    let id = scan(&mut h, start(Symptom::Internet));
    assert!(
        !h.service
            .dispatch(answer(&first, CheckChoice::ConnectivityOnce))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(answer(&id, CheckChoice::Elevate))
            .is_accepted()
    );
    assert!(
        h.mocks
            .executor
            .executed()
            .iter()
            .all(|id| id != "network_path")
    );
    assert_eq!(scan(&mut h, answer(&id, CheckChoice::ConnectivityOnce)), id);
    assert!(
        !h.service
            .dispatch(answer(&id, CheckChoice::ConnectivityOnce))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec!["network_path".into()]
            })
            .is_accepted()
    );
    scan(&mut h, AppCommand::RecheckCase);
    scan(
        &mut h,
        AppCommand::StartScan {
            kind: ScanKind::Full,
        },
    );
    assert!(!h.service.snapshot().settings.network_tests_enabled);
    assert_eq!(
        h.mocks
            .executor
            .executed()
            .iter()
            .filter(|id| *id == "network_path")
            .count(),
        1
    );
    assert_eq!(h.mocks.elevation.requests(), 0);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn elevated_follow_up_offers_only_the_named_missing_task_after_reopening() {
    use wfdiag_app::domain::follow_up::CheckChoice;
    use wfdiag_native_system::SystemInfo;
    let mocks = setup();
    mocks.system.set_info(Ok(SystemInfo {
        computer_name: "TEST".into(),
        os_version: "Windows".into(),
        is_admin: false,
    }));
    mocks.executor.require_admin("boot_performance");
    let mut first = boot_with("without_permission", mocks);
    let id = scan(&mut first, start(Symptom::Startup));
    let offer = first
        .service
        .snapshot()
        .guidance
        .suggestion
        .as_ref()
        .unwrap();
    assert_eq!(offer.choice, CheckChoice::Elevate);
    assert!(
        !first
            .mocks
            .executor
            .executed()
            .contains(&"boot_performance".to_string())
    );
    assert_eq!(first.mocks.elevation.requests(), 0);
    assert!(
        first
            .service
            .dispatch(AppCommand::AnswerFollowUp {
                session_id: id.clone(),
                choice: CheckChoice::Elevate
            })
            .is_accepted()
    );
    first.pump_for("fake UAC", |e| {
        matches!(
            e,
            AppEvent::System(wfdiag_app::SystemEvent::ElevationAttempted { .. })
        )
    });
    assert_eq!(first.mocks.elevation.requests(), 1);
    let _ = first.service.shutdown(Duration::from_secs(2));
    let elevated = setup();
    elevated.executor.require_admin("boot_performance");
    let mut next = support::start_with("permission_available", elevated, |c| {
        c.with_history_dir(first.directory.path())
    });
    next.service.dispatch(AppCommand::Start {
        startup_scan: false,
    });
    next.pump_until(
        |h, _| h.service.snapshot().guidance.suggestion.is_some(),
        "elevated check",
    );
    assert_eq!(next.mocks.executor.executed(), Vec::<String>::new());
    scan(
        &mut next,
        AppCommand::AnswerFollowUp {
            session_id: id,
            choice: CheckChoice::Measure,
        },
    );
    assert_eq!(next.mocks.executor.executed(), ["boot_performance"]);
    assert_eq!(next.mocks.elevation.requests(), 0);
    next.shutdown(Duration::from_secs(2));
}

#[test]
fn diagnostic_view_choice_is_persisted_without_changing_scan_or_permissions() {
    use wfdiag_native_settings::{AppSettings, SettingsUpdate};
    let mut h = boot_with("diagnostic_view", setup());
    scan(&mut h, start(Symptom::Space));
    let before = h.service.snapshot().scan.clone();
    let critical = h
        .service
        .snapshot()
        .guidance
        .conclusions
        .iter()
        .find(|r| r.critical)
        .unwrap();
    assert!(critical.visible(5, false) && critical.visible(5, true));
    assert!(critical.sources().contains(&"logical_disk"));
    assert!(!h.service.snapshot().settings.advanced_diagnostics);
    for advanced in [true, false] {
        assert!(
            h.service
                .dispatch(AppCommand::UpdateSetting(
                    SettingsUpdate::AdvancedDiagnostics(advanced)
                ))
                .is_accepted()
        );
        h.pump_until(
            |h, _| h.service.snapshot().settings.advanced_diagnostics == advanced,
            "view changed",
        );
        let stored: AppSettings =
            serde_json::from_slice(&h.mocks.settings_storage.document().unwrap()).unwrap();
        assert_eq!(stored.advanced_diagnostics, advanced);
        assert!(!stored.network_tests_enabled && !stored.auto_fix_safe_issues);
        assert_eq!(h.service.snapshot().scan, before);
    }
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn restart_follow_up_requires_fresh_permission_for_a_connection_test() {
    use wfdiag_app::domain::follow_up::CheckChoice;
    use wfdiag_native_issues::{
        Timestamp,
        guidance::{Attempt, Outcome},
    };
    let mut h = boot_with("before_network_boot", setup());
    let id = scan(&mut h, start(Symptom::Internet));
    let mut saved = (*h.service.snapshot().guidance.current.clone().unwrap()).clone();
    let _ = h.service.shutdown(Duration::from_secs(2));
    saved.log(Attempt {
        at: Timestamp::from_secs(1_749_998_000),
        boot: Some(Timestamp::from_secs(1_749_990_000)),
        boot_started: None,
        issue_id: Some("no_internet".into()),
        action_id: "network_reset".into(),
        outcome: Outcome::RestartNeeded,
    });
    let dir = h.directory.path();
    wfdiag_native_history::ScanStorage::new_in(dir.to_owned(), || (true, 30), Vec::new)
        .unwrap()
        .update_case(saved)
        .unwrap();
    let mocks = setup();
    mocks
        .environment
        .set_boot_time(Some(Timestamp::from_secs(1_749_999_000)));
    mocks.executor.script(
        "network_path",
        TaskScript::ok(r#"{"verdict":"clear","probes":{"dns":"ok"}}"#),
    );
    let mut next = support::start_with("after_network_boot", mocks, |c| c.with_history_dir(dir));
    next.service.dispatch(AppCommand::Start {
        startup_scan: false,
    });
    next.pump_until(
        |h, _| h.service.snapshot().guidance.suggestion.is_some(),
        "fresh network consent",
    );
    assert_eq!(
        next.service
            .snapshot()
            .guidance
            .suggestion
            .as_ref()
            .unwrap()
            .choice,
        CheckChoice::ConnectivityOnce
    );
    assert!(
        !next
            .service
            .dispatch(AppCommand::CheckAfterRestart {
                session_id: id.clone()
            })
            .is_accepted()
    );
    assert_eq!(next.mocks.executor.executed(), Vec::<String>::new());
    scan(
        &mut next,
        AppCommand::AnswerFollowUp {
            session_id: id.clone(),
            choice: CheckChoice::ConnectivityOnce,
        },
    );
    assert_eq!(next.mocks.executor.executed(), ["network_path"]);
    let s = next.service.snapshot();
    assert_eq!(
        s.guidance.current.as_ref().unwrap().attempts[0].outcome,
        Outcome::Cleared
    );
    assert!(!s.settings.network_tests_enabled && s.guidance.restart_offer.is_none());
    assert!(
        !next
            .service
            .dispatch(AppCommand::AnswerFollowUp {
                session_id: id,
                choice: CheckChoice::ConnectivityOnce
            })
            .is_accepted()
    );
    next.shutdown(Duration::from_secs(2));
}

fn forum_preview(h: &mut Harness) -> String {
    use wfdiag_app::ExportEvent;
    use wfdiag_native_export::{
        ExportMetadata, ExportPayload, ExportRequestKind,
        sharing::{Destination, Selection, ShareRequest},
    };

    let request = ShareRequest::new(
        Destination::Forum,
        Selection::default(),
        ExportMetadata {
            computer_name: "TEST".into(),
            os_version: "Windows".into(),
            is_admin: true,
            generated: "now".into(),
            local_date: "today".into(),
        },
    );
    let kind = Box::new(ExportRequestKind::Review(Box::new(request)));
    assert!(
        h.service
            .dispatch(AppCommand::ExportResults { kind })
            .is_accepted()
    );
    h.pump_for("forum preview", |event| {
        matches!(event, AppEvent::Export(_))
    })
    .into_iter()
    .find_map(|event| match event {
        AppEvent::Export(ExportEvent::Completed { payload }) => match *payload {
            ExportPayload::WindowsForumPost(post) => Some(post),
            _ => None,
        },
        _ => None,
    })
    .expect("reviewed forum post")
}

#[test]
fn a_disk_only_recheck_cannot_clear_a_cached_crash_at_the_thirty_day_boundary() {
    use wfdiag_app::ports::EnvironmentPort;
    use wfdiag_native_issues::{IssueStatus, guidance::ChangeKind};

    let mut ports = MockPorts::new();
    ports.executor = ScriptedExecutor::with_tasks(&["logical_disk", "minidump"]);
    let crash = ports.environment.now().secs - 30 * 86_400 + 1;
    ports.executor.script(
        "minidump",
        TaskScript::ok(serde_json::json!({"dumps":[{"created":crash}]}).to_string()),
    );
    ports.executor.script("logical_disk", known_disk(1000));
    let mut h = boot_with("cached_crash", ports);
    let id = scan(
        &mut h,
        AppCommand::StartScan {
            kind: ScanKind::Full,
        },
    );
    let status = |h: &Harness, rule: &str| {
        h.service
            .snapshot()
            .issues
            .iter()
            .find(|i| i.id == rule)
            .unwrap()
            .status
    };
    assert_eq!(status(&h, "bsod_recent"), IssueStatus::Detected);
    assert_eq!(status(&h, "temp_files"), IssueStatus::Ok);

    h.mocks.environment.advance(2000);
    // Temp count is sampled independently on every detection request.
    h.mocks.environment.set_temp_file_count(Some(101));
    h.mocks.executor.script("logical_disk", known_disk(65000));
    let rerun = |source: &str| AppCommand::StartTargetedScan {
        task_ids: vec![source.into()],
    };
    assert_eq!(scan(&mut h, rerun("logical_disk")), id);
    let guidance = &h.service.snapshot().guidance;
    let latest = guidance.current.as_ref().unwrap().rechecks.last().unwrap();
    let cleared: Vec<_> = latest
        .changes
        .iter()
        .filter(|c| c.kind == ChangeKind::Resolved)
        .filter_map(|c| c.rule.as_deref())
        .collect();
    assert_eq!(cleared, ["low_disk_space"]);
    assert_eq!(status(&h, "bsod_recent"), IssueStatus::Detected);
    assert_eq!(status(&h, "temp_files"), IssueStatus::Detected);
    assert!(!guidance.timeline.iter().any(
        |e| e.title == "Verified clear on recheck" && e.detail == "Recent Blue Screen Crashes"
    ));
    assert_eq!(
        h.mocks
            .executor
            .executed()
            .iter()
            .filter(|t| *t == "minidump")
            .count(),
        1
    );
    let post = forum_preview(&mut h);
    assert!(post.contains("Verified clear · Low Disk Space"));
    assert!(post.contains("Critical · Recent Blue Screen Crashes"));
    assert!(!post.contains("Verified clear · Recent Blue Screen Crashes"));

    h.mocks
        .executor
        .script("minidump", TaskScript::ok(r#"{"dumps":[]}"#));
    assert_eq!(scan(&mut h, rerun("minidump")), id);
    assert_eq!(status(&h, "bsod_recent"), IssueStatus::Ok);
    let guidance = &h.service.snapshot().guidance;
    assert!(guidance.timeline.iter().any(
        |e| e.title == "Verified clear on recheck" && e.detail == "Recent Blue Screen Crashes"
    ));
    assert!(forum_preview(&mut h).contains("Verified clear · Recent Blue Screen Crashes"));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn refresh_does_not_verify_a_crash_recovery_from_the_clock_alone() {
    use wfdiag_app::{EnvironmentPort, IssuesEvent};
    use wfdiag_native_issues::IssueStatus;

    let mut mocks = MockPorts::new();
    mocks.executor = ScriptedExecutor::with_tasks(&["minidump", "logical_disk"]);
    let crash = mocks.environment.now().secs - 30 * 86_400 + 4;
    mocks.executor.script(
        "minidump",
        TaskScript::ok(serde_json::json!({"dumps":[{"created":crash}]}).to_string()),
    );
    let mut h = boot_with("audit_refresh", mocks);
    let full = || AppCommand::StartScan {
        kind: ScanKind::Full,
    };
    let old = scan(&mut h, full());
    h.mocks.environment.advance(2000);
    let current = scan(&mut h, full());
    assert_ne!(current, old);
    assert!(
        h.service
            .snapshot()
            .issues
            .iter()
            .any(|i| i.id == "bsod_recent" && i.status == IssueStatus::Detected)
    );
    let claim = "Verified clear · Recent Blue Screen Crashes";
    assert!(!forum_preview(&mut h).contains(claim));

    let before = h.mocks.executor.executed();
    h.mocks.environment.advance(3000);
    h.mocks.environment.set_temp_file_count(Some(101));
    assert!(h.service.dispatch(AppCommand::RefreshIssues).is_accepted());
    h.pump_for("refreshed findings", |event| {
        matches!(event, AppEvent::Issues(IssuesEvent::Updated {session_id, ..}) if session_id == &current)
    });
    h.pump_until(
        |h, _| !h.service.snapshot().guidance.saving,
        "saved projection",
    );
    let post = forum_preview(&mut h);
    assert_eq!(h.mocks.executor.executed(), before);
    let snapshot = h.service.snapshot();
    for rule in ["bsod_recent", "temp_files"] {
        assert!(
            snapshot
                .issues
                .iter()
                .any(|i| i.id == rule && i.status == IssueStatus::Detected)
        );
    }
    assert!(
        !snapshot
            .guidance
            .changes
            .iter()
            .any(|change| change.rule.as_deref() == Some("bsod_recent"))
    );
    assert!(
        !post.contains(claim),
        "No new collector calls, yet the draft says '{claim}'. Changes = {:?}",
        h.service.snapshot().guidance.changes
    );
    h.mocks
        .executor
        .script("minidump", TaskScript::ok(r#"{"dumps":[]}"#));
    assert_eq!(
        scan(
            &mut h,
            AppCommand::StartTargetedScan {
                task_ids: vec!["minidump".into()]
            }
        ),
        current
    );
    assert!(forum_preview(&mut h).contains(claim));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn clear_history_keeps_current_disk_guidance() {
    let mut h = boot_with("audit_clear", setup());
    let id = scan(&mut h, start(Symptom::Space));
    let state = |h: &Harness| {
        let s = h.service.snapshot();
        (
            s.scan_overview.as_ref().unwrap().counts.critical,
            s.guidance.conclusions.iter().filter(|c| c.critical).count(),
            s.guidance
                .recommendation
                .as_ref()
                .map(|step| step.issue_id.clone()),
        )
    };
    let before = state(&h);
    assert_eq!(before, (1, 1, Some("low_disk_space".into())));
    assert!(
        h.service
            .dispatch(AppCommand::UpdateCase {
                session_id: id.clone(),
                note: "private note".into(),
                resolved: true,
            })
            .is_accepted()
    );
    h.pump_until(|h, _| !h.service.snapshot().guidance.saving, "save note");
    assert!(state(&h).2.is_none());
    assert!(h.service.dispatch(AppCommand::ClearHistory).is_accepted());
    h.pump_for("clear history", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Cleared))
    });
    h.pump_briefly();
    let guidance = &h.service.snapshot().guidance;
    assert!(!guidance.retained && guidance.recent.is_empty());
    assert_eq!(guidance.current.as_ref().unwrap().session_id, id);
    assert_eq!(guidance.current.as_ref().unwrap().note, "");
    assert_eq!(
        state(&h),
        before,
        "The active overview, critical conclusions and recommendation should agree"
    );
    assert!(h.service.dispatch(AppCommand::ListHistory).is_accepted());
    h.pump_for("empty history", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    assert!(h.service.snapshot().history.summaries.is_empty());

    // Turning off retention also drops private case state.
    scan(&mut h, start(Symptom::Space));
    let mut settings = h.service.snapshot().settings.clone();
    settings.retain_history = false;
    assert!(
        h.service
            .dispatch(AppCommand::SaveSettings(Box::new(settings)))
            .is_accepted()
    );
    h.pump_for("retention off", |e| {
        matches!(
            e,
            AppEvent::Settings(wfdiag_app::SettingsEvent::Saved { .. })
        )
    });
    assert!(!h.service.snapshot().guidance.retained);
    assert_eq!(state(&h), before);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn one_time_connection_retries_require_a_new_decision_for_each_failed_run() {
    use wfdiag_app::domain::follow_up::{CheckChoice, recheck_notices};
    let mut h = boot_with("retry_consent", setup());
    h.mocks
        .executor
        .script("network_path", TaskScript::failed("timeout"));
    let id = scan(&mut h, start(Symptom::Internet));
    let answer = |choice| AppCommand::AnswerFollowUp {
        session_id: id.clone(),
        choice,
    };
    let calls = |h: &Harness| {
        h.mocks
            .executor
            .executed()
            .iter()
            .filter(|task| *task == "network_path")
            .count()
    };
    let retry = |h: &Harness| {
        let s = h.service.snapshot();
        assert!(!s.settings.network_tests_enabled);
        let offer = s.guidance.suggestion.as_ref().unwrap();
        assert!(matches!(offer.choice, CheckChoice::RetryConnectivity(_)));
        assert!(
            offer.detail.contains("1.1.1.1:443")
                && offer.detail.contains("www.msftconnecttest.com")
        );
        offer.choice
    };
    assert_eq!(scan(&mut h, answer(CheckChoice::ConnectivityOnce)), id);
    let first = retry(&h);
    let s = h.service.snapshot();
    let case = s.guidance.current.as_ref().unwrap();
    let coverage = case.rechecks.last().unwrap().coverage.as_ref().unwrap();
    assert_eq!(coverage.failed.len(), 0);
    assert_eq!(coverage.timed_out, ["network_path"]);
    let summary = s.scan_overview.as_deref().unwrap();
    assert_eq!((summary.timed_out, summary.skipped), (1, 0));
    assert!(!summary.retry_tasks.iter().any(|id| id == "network_path"));
    let notices = |network| recheck_notices(coverage, &s.catalog, false, network);
    assert!(notices(false)[0].retry.is_none());
    assert!(notices(true)[0].retry.is_some());
    assert!(
        !h.service
            .dispatch(AppCommand::StartTargetedScan {
                task_ids: vec!["network_path".into()]
            })
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(answer(CheckChoice::ConnectivityOnce))
            .is_accepted()
    );
    assert_eq!(calls(&h), 1);
    assert_eq!(scan(&mut h, answer(first)), id);
    let second = retry(&h);
    assert_ne!(first, second);
    assert!(!h.service.dispatch(answer(first)).is_accepted());
    assert_eq!(calls(&h), 2);
    h.mocks.executor.script(
        "network_path",
        TaskScript::ok(r#"{"verdict":"clear","probes":{"dns":"ok"}}"#),
    );
    assert_eq!(scan(&mut h, answer(second)), id);
    assert_eq!(calls(&h), 3);
    assert!(!h.service.snapshot().settings.network_tests_enabled);
    assert!(h.service.snapshot().guidance.suggestion.is_none());
    assert!(!h.service.dispatch(answer(second)).is_accepted());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn declining_an_inconclusive_connection_retry_keeps_the_session_offline() {
    use wfdiag_app::domain::follow_up::CheckChoice;
    let mut h = boot_with("decline_retry", setup());
    h.mocks.executor.script(
        "network_path",
        TaskScript::ok(r#"{"verdict":"inconclusive"}"#),
    );
    let id = scan(&mut h, start(Symptom::Internet));
    let answer = |choice| AppCommand::AnswerFollowUp {
        session_id: id.clone(),
        choice,
    };
    assert_eq!(scan(&mut h, answer(CheckChoice::ConnectivityOnce)), id);
    let retry = h
        .service
        .snapshot()
        .guidance
        .suggestion
        .as_ref()
        .unwrap()
        .choice;
    assert!(matches!(retry, CheckChoice::RetryConnectivity(_)));
    assert!(
        h.service
            .dispatch(answer(CheckChoice::Decline))
            .is_accepted()
    );
    h.pump_briefly();
    assert!(h.service.snapshot().guidance.suggestion.is_none());
    assert!(!h.service.dispatch(answer(retry)).is_accepted());
    assert!(!h.service.snapshot().settings.network_tests_enabled);
    assert_eq!(
        h.mocks
            .executor
            .executed()
            .iter()
            .filter(|task| *task == "network_path")
            .count(),
        1
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn partial_performance_sample_preserves_prior_memory_for_recovery() {
    use wfdiag_native_issues::{IssueStatus, guidance::ChangeKind};
    let mut h = boot_with("audit_memory", setup());
    let complete = |v| {
        TaskScript::ok(
            serde_json::json!({
                "cpu_performance":{"LoadPercentage":20}, "memory_performance":{"UsedPercent":v}
            })
            .to_string(),
        )
    };
    let status = |h: &Harness| {
        h.service
            .snapshot()
            .issues
            .iter()
            .find(|i| i.id == "high_memory_usage")
            .unwrap()
            .status
    };
    let retry = || AppCommand::StartTargetedScan {
        task_ids: vec!["performance".into()],
    };
    h.mocks.executor.script("performance", complete(97));
    let id = scan(&mut h, start(Symptom::Slow));
    assert_eq!(status(&h), IssueStatus::Detected);
    let original = h.service.snapshot().guidance.current.as_ref().unwrap().at;

    h.mocks.environment.advance(2000);
    h.mocks.executor.script(
        "performance",
        TaskScript::ok(r#"{"cpu_performance":{"LoadPercentage":20}}"#),
    );
    assert_eq!(scan(&mut h, retry()), id);
    assert_eq!(status(&h), IssueStatus::Unknown);

    // Keep only the missing rule at its own time, even across several gaps.
    h.mocks.environment.advance(2000);
    assert_eq!(scan(&mut h, retry()), id);
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    let readings: Vec<_> = case
        .last_readings
        .iter()
        .filter(|r| r.source == "performance")
        .collect();
    assert_eq!(readings.len(), 2);
    assert_eq!(readings[0].at, original);
    assert_eq!(
        readings[0].states,
        [("high_memory_usage".into(), IssueStatus::Detected)]
    );
    assert!(readings[1].at > original);
    let coverage = case.rechecks.last().unwrap().coverage.as_ref().unwrap();
    let detail = &coverage.notices(|id| Some(id.to_owned()))[0].detail;
    assert!(detail.contains("High Memory Usage · detected"));
    assert_eq!(detail.matches("High CPU Usage · clear").count(), 1);

    h.mocks.environment.advance(2000);
    h.mocks.executor.script("performance", complete(40));
    assert_eq!(scan(&mut h, retry()), id);
    assert_eq!(status(&h), IssueStatus::Ok);
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    let changes = &case.rechecks.last().unwrap().changes;
    assert!(
        changes
            .iter()
            .any(|c| c.rule.as_deref() == Some("high_memory_usage")
                && c.kind == ChangeKind::Resolved),
        "Memory went from 97% to unknown to 40%, but the recovery is missing. Changes = {changes:?}"
    );
    assert_eq!(
        case.last_readings
            .iter()
            .filter(|r| r.source == "performance")
            .count(),
        1
    );
    assert_eq!(scan(&mut h, retry()), id);
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    assert_eq!(case.rechecks.last().unwrap().changes, []);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn rejecting_a_replacement_keeps_the_saved_reference_and_its_comparison() {
    let mut h = boot_with("keep_reference", setup());
    let empty = scan(&mut h, start(Symptom::Audio));
    h.mocks.environment.advance(2000);
    let good = scan(&mut h, start(Symptom::Space));
    h.mocks.environment.advance(2000);
    h.mocks.executor.script("logical_disk", known_disk(73000));
    scan(&mut h, start(Symptom::Space));
    let choose = |h: &mut Harness, session: &str| {
        assert!(
            h.service
                .dispatch(AppCommand::SetKnownGood {
                    session_id: Some(session.into()),
                })
                .is_accepted()
        );
        h.pump_until(
            |h, _| !h.service.snapshot().guidance.reference_pending,
            "reference settled",
        );
    };
    choose(&mut h, &good);
    let active = &h.service.snapshot().guidance;
    let before = active.changes.clone();
    let label = active.comparison_label.clone();
    assert_eq!(before.len(), 2);
    choose(&mut h, &empty);
    let after = &h.service.snapshot().guidance;
    assert!(after.reference_error.is_some());
    assert_eq!(after.known_good.as_ref().unwrap().session_id, good);
    assert_eq!(after.changes, before);
    assert_eq!(after.comparison_label, label);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn healthy_device_guides_can_be_references_and_show_only_related_service_changes() {
    use wfdiag_native_issues::guidance::ChangeKind;
    let mut mocks = MockPorts::new();
    mocks.executor =
        ScriptedExecutor::with_tasks(&["printer", "services", "device_errors", "media_devices"]);
    mocks.executor.script(
        "printer",
        TaskScript::ok(r#"[{"Name":"Office","WorkOffline":false,"PrinterStatus":3}]"#),
    );
    mocks.executor.script(
        "media_devices",
        TaskScript::ok(r#"[{"Name":"Speakers","PNPClass":"MEDIA","ConfigManagerErrorCode":0}]"#),
    );
    mocks.executor.script("device_errors", TaskScript::ok("[]"));
    let mut h = boot_with("device_baseline", mocks);
    for (symptom, service) in [(Symptom::Printer, "Spooler"), (Symptom::Audio, "Audiosrv")] {
        let run = |h: &mut Harness, stopped: &str| {
            let services: Vec<_> = ["Themes","Spooler","wuauserv","Audiosrv","BITS"].iter().map(|name|
                serde_json::json!({"Name":name, "StartMode":"Auto", "State":if *name==stopped{"Stopped"}else{"Running"}})
            ).collect();
            h.mocks.executor.script(
                "services",
                TaskScript::ok(serde_json::to_string(&services).unwrap()),
            );
            h.mocks.environment.advance(2000);
            scan(h, start(symptom))
        };
        let select = |h: &mut Harness, session_id| {
            assert!(
                h.service
                    .dispatch(AppCommand::SetKnownGood { session_id })
                    .is_accepted()
            );
            h.pump_until(
                |h, _| !h.service.snapshot().guidance.reference_pending,
                "reference",
            );
            assert!(h.service.snapshot().guidance.reference_error.is_none());
        };
        let healthy = run(&mut h, "");
        select(&mut h, Some(healthy.clone()));
        let view = &h.service.snapshot().guidance;
        assert_eq!(view.known_good.as_ref().unwrap().session_id, healthy);
        assert!(!view.current.as_ref().unwrap().relevant("stopped_services"));
        run(&mut h, service);
        h.pump_until(
            |h, _| !h.service.snapshot().guidance.reference_pending,
            "reference refreshed",
        );
        let changed = |h: &Harness, kind| {
            h.service
                .snapshot()
                .guidance
                .changes
                .iter()
                .any(|row| row.rule.as_deref() == Some("stopped_services") && row.kind == kind)
        };
        assert!(changed(&h, ChangeKind::New));
        select(&mut h, None);
        run(&mut h, "");
        assert!(changed(&h, ChangeKind::Resolved));
        run(&mut h, "Themes");
        assert!(!changed(&h, ChangeKind::New));
        run(&mut h, "");
        assert!(!changed(&h, ChangeKind::Resolved));
    }
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn timeline_dates_changes_from_their_own_evidence_without_duplicate_recoveries() {
    let mut h = boot_with("dated_changes", setup());
    scan(&mut h, start(Symptom::Space));
    h.mocks.environment.advance(2000);
    let disk = |h: &mut Harness, free| {
        h.mocks.executor.script("logical_disk", known_disk(free));
    };
    disk(&mut h, 73_000);
    scan(&mut h, start(Symptom::Space));
    let recorded = h.service.snapshot().guidance.current.as_ref().unwrap().at;
    let recheck = |id: &str| AppCommand::StartTargetedScan {
        task_ids: vec![id.into()],
    };
    h.mocks.environment.advance(120_000);
    scan(&mut h, recheck("os_info"));
    let view = &h.service.snapshot().guidance;
    for title in ["Verified clear", "Change observed at scan"] {
        let entry = view.timeline.iter().find(|e| e.title == title).unwrap();
        assert_eq!(entry.at, recorded);
    }
    // A real second recovery gets its own recheck row, not a second
    // simultaneous copy labeled as if it came from the initial scan.
    h.mocks.environment.advance(2000);
    disk(&mut h, 1000);
    scan(&mut h, recheck("logical_disk"));
    h.mocks.environment.advance(2000);
    disk(&mut h, 73_000);
    scan(&mut h, recheck("logical_disk"));
    let view = &h.service.snapshot().guidance;
    let last = view.current.as_ref().unwrap().rechecks.last().unwrap().at;
    let clearances: Vec<_> = view
        .timeline
        .iter()
        .filter(|e| {
            e.at == last && e.title.starts_with("Verified clear") && e.detail == "Low Disk Space"
        })
        .collect();
    assert_eq!(clearances.len(), 1);
    assert_eq!(clearances[0].title, "Verified clear on recheck");
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn an_installed_hotfix_list_cannot_verify_pending_updates_are_cleared() {
    use wfdiag_native_issues::{IssueStatus, overview::CheckGap};
    let mut mocks = MockPorts::new();
    mocks.executor = ScriptedExecutor::with_tasks(&["windows_update"]);
    mocks.executor.script(
        "windows_update",
        TaskScript::ok(r#"{"pending_update_count":2,"installed_updates":[]}"#),
    );
    let mut h = boot_with("update_status", mocks);
    let status = |h: &Harness| {
        h.service
            .snapshot()
            .issues
            .iter()
            .find(|i| i.id == "pending_windows_updates")
            .unwrap()
            .status
    };
    scan(&mut h, start(Symptom::Update));
    assert_eq!(status(&h), IssueStatus::Detected);
    h.mocks.executor.script(
        "windows_update",
        TaskScript::ok(r#"{"installed_updates":[{"HotFixID":"KB1"}]}"#),
    );
    scan(&mut h, AppCommand::RecheckCase);
    assert_eq!(status(&h), IssueStatus::Unknown);
    let s = h.service.snapshot();
    let overview = s.scan_overview.as_ref().unwrap();
    assert_eq!(
        overview.gap_for("pending_windows_updates"),
        Some(CheckGap::WindowsUpdate)
    );
    assert!(!overview.retry_tasks.iter().any(|id| id == "windows_update"));
    let case = s.guidance.current.as_ref().unwrap();
    assert!(
        case.insights
            .details
            .iter()
            .any(|d| d.title == "Update history")
    );
    let coverage = case.rechecks.last().unwrap().coverage.as_ref().unwrap();
    let rows = coverage.notices(|id| Some(id.to_owned()));
    assert!(rows[0].retry.is_none() && rows[0].title.contains("Windows Update"));
    let claim = "Verified clear · Windows Reports Pending Updates";
    assert!(!forum_preview(&mut h).contains(claim));
    h.mocks.executor.script(
        "windows_update",
        TaskScript::ok(r#"{"pending_updates":[]}"#),
    );
    scan(&mut h, AppCommand::RecheckCase);
    assert_eq!(status(&h), IssueStatus::Ok);
    assert!(forum_preview(&mut h).contains(claim));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn rating_a_recheck_preserves_machine_evidence_and_cannot_be_replayed() {
    use wfdiag_native_issues::guidance::SymptomAnswer;
    let mut h = boot_with("recheck_rating", setup());
    let id = scan(&mut h, start(Symptom::Space));
    scan(
        &mut h,
        AppCommand::StartTargetedScan {
            task_ids: vec!["logical_disk".into()],
        },
    );
    let now = h.service.snapshot().guidance.current.clone().unwrap();
    let checkpoint = now.latest_checkpoint().unwrap();
    let cmd = |answer| AppCommand::RateRecheck {
        checkpoint: checkpoint.clone(),
        answer,
    };
    let steps = h.mocks.executor.executed();
    assert!(h.service.dispatch(cmd(SymptomAnswer::Fixed)).is_accepted());
    assert!(
        h.service
            .dispatch(AppCommand::UpdateCase {
                session_id: id.clone(),
                note: String::new(),
                resolved: true
            })
            .is_accepted()
    );
    assert!(
        h.service
            .dispatch(cmd(SymptomAnswer::CameBack))
            .is_accepted()
    );
    h.pump_until(
        |h, _| !h.service.snapshot().guidance.saving,
        "feedback saved",
    );
    let after = h.service.snapshot().guidance.current.as_ref().unwrap();
    assert_eq!(now.rules, after.rules);
    assert_eq!(now.attempts, after.attempts);
    assert!(!after.symptom_resolved);
    assert_eq!(h.mocks.executor.executed(), steps);
    let new_id = scan(&mut h, AppCommand::ResumeCase { session_id: id });
    assert_ne!(new_id, checkpoint.session_id);
    assert_eq!(
        h.service
            .snapshot()
            .guidance
            .current
            .as_ref()
            .unwrap()
            .feedback
            .len(),
        2
    );
    assert!(!h.service.dispatch(cmd(SymptomAnswer::Same)).is_accepted());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn storage_growth_uses_the_selected_known_good_scan_and_stays_out_of_raw_changes() {
    let mut mocks = setup();
    mocks.executor = ScriptedExecutor::with_tasks(&["logical_disk", "disk_usage"]);
    let mut h = boot_with("storage_growth", mocks);
    let run = |h: &mut Harness, n: u64| {
        h.mocks.executor.script(
            "logical_disk",
            TaskScript::ok(
                serde_json::json!([{
                    "Name":"C:", "SystemName":"TEST-PC", "VolumeSerialNumber":"1234ABCD",
                    "Size":90000, "FileSystem":"NTFS", "FreeSpace":50000-n
                }])
                .to_string(),
            ),
        );
        let value = serde_json::json!({"drive":"C:","total_bytes":90000,"free_bytes":50000-n,
            "measured_at": format!("2026-12-15T0{}:00:00Z", n/100),"consumers":[
            {"id":"downloads","label":"Downloads","bytes":n,"truncated":false,"access_denied":false,"missing":false}
        ]});
        h.mocks
            .executor
            .script("disk_usage", TaskScript::ok(value.to_string()));
        scan(h, start(Symptom::Space))
    };
    let base = run(&mut h, 500);
    assert!(
        h.service
            .dispatch(AppCommand::SetKnownGood {
                session_id: Some(base)
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().guidance.known_good.is_some(),
        "known-good storage",
    );
    run(&mut h, 600);
    run(&mut h, 800);
    let growth = h.service.snapshot().guidance.storage.as_ref().unwrap();
    assert!(growth.summary.contains("Known-good"));
    assert!(growth.growth[0].contains("300 B"));
    assert!(growth.summary.contains("05:00:00 UTC") && growth.summary.contains("08:00:00 UTC"));
    assert!(
        !h.service
            .snapshot()
            .guidance
            .changes
            .iter()
            .any(|c| c.text.contains("Downloads"))
    );
    // A same-size replacement at the same letter must not inherit growth.
    h.mocks.executor.script(
        "logical_disk",
        TaskScript::ok(
            serde_json::json!([{
                "Name":"C:", "SystemName":"TEST-PC", "VolumeSerialNumber":"5555AAAB",
                "Size":90000, "FileSystem":"NTFS", "FreeSpace":49200
            }])
            .to_string(),
        ),
    );
    scan(&mut h, start(Symptom::Space));
    let replaced = h.service.snapshot().guidance.storage.as_ref().unwrap();
    assert!(replaced.partial);
    assert_eq!(replaced.growth, Vec::<String>::new());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn sleep_profile_only_reads_local_evidence_and_exposes_a_wake_on_the_timeline() {
    let mut mocks = setup();
    mocks.executor = ScriptedExecutor::with_tasks(&[
        "os_info",
        "comp_system",
        "sleep_history",
        "event_codes_critical",
        "event_logs",
        "network_path",
    ]);
    mocks.executor.script("sleep_history",TaskScript::ok(r#"{"incomplete":false,"pair":{"sleep_at":900,"wake_at":1000,"wake_source":"USB device","kind":"windows"}}"#));
    let mut h = boot_with("sleep_history", mocks);
    scan(&mut h, start(Symptom::Sleep));
    let snap = h.service.snapshot();
    assert_eq!(
        snap.scan.task_ids,
        [
            "os_info",
            "comp_system",
            "sleep_history",
            "event_codes_critical",
            "event_logs"
        ]
    );
    assert!(
        snap.guidance
            .timeline
            .iter()
            .any(|e| e.title == "Windows resumed")
    );
    assert_eq!(snap.guidance.current.as_ref().unwrap().attempts.len(), 0);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn resuming_an_unsaved_case_cannot_move_its_note_into_history() {
    for retention in [true, false] {
        let mocks = setup();
        let settings = wfdiag_native_settings::AppSettings {
            retain_history: retention,
            auto_save: !retention,
            ..Default::default()
        };
        mocks
            .settings_storage
            .seed(serde_json::to_vec(&settings).unwrap());
        let mut h = boot_with("memory_only_resume", mocks);
        let id = scan(&mut h, start(Symptom::Space));
        assert!(!h.service.snapshot().guidance.retained);
        assert!(
            h.service
                .dispatch(AppCommand::UpdateCase {
                    session_id: id.clone(),
                    note: "memory-only note".into(),
                    resolved: false,
                })
                .is_accepted()
        );
        let mut updated = h.service.snapshot().settings.clone();
        updated.retain_history = true;
        updated.auto_save = true;
        assert!(
            h.service
                .dispatch(AppCommand::SaveSettings(Box::new(updated)))
                .is_accepted()
        );
        h.pump_for("future saving enabled", |event| {
            matches!(
                event,
                AppEvent::Settings(wfdiag_app::SettingsEvent::Saved { .. })
            )
        });
        let resumed = scan(
            &mut h,
            AppCommand::ResumeCase {
                session_id: id.clone(),
            },
        );
        let view = &h.service.snapshot().guidance;
        assert_eq!(view.current.as_ref().unwrap().note, "memory-only note");
        assert!(
            !view.retained,
            "a resumed memory-only note must stay out of History"
        );
        assert_eq!(resumed, id);
        h.service.dispatch(AppCommand::ListHistory);
        h.pump_for("still empty", |e| {
            matches!(e, AppEvent::History(HistoryEvent::Listed { .. }))
        });
        assert!(h.service.snapshot().history.summaries.is_empty());
        scan(&mut h, start(Symptom::Internet));
        let view = &h.service.snapshot().guidance;
        assert!(view.retained && view.current.as_ref().unwrap().note.is_empty());
        h.shutdown(Duration::from_secs(2));
    }
}

fn brief(h: &Harness) -> wfdiag_app::domain::health::HealthBrief<'_> {
    use wfdiag_app::ports::EnvironmentPort;
    let s = h.service.snapshot();
    s.guidance
        .health_brief(
            s.scan_overview.as_deref().unwrap(),
            h.mocks.environment.now(),
        )
        .unwrap()
}

#[test]
fn a_clean_printer_case_is_observed_and_a_failed_service_check_stays_visible() {
    use wfdiag_native_issues::guidance::Confidence;
    let mut mocks = MockPorts::new();
    mocks.executor =
        ScriptedExecutor::with_tasks(&["printer", "services", "device_errors", "media_devices"]);
    mocks.executor.script(
        "printer",
        TaskScript::ok(r#"[{"Name":"Office","WorkOffline":false,"PrinterStatus":3}]"#),
    );
    mocks.executor.script("device_errors", TaskScript::ok("[]"));
    let services: Vec<_> = ["Themes", "Spooler", "wuauserv", "Audiosrv", "BITS"]
        .iter()
        .map(|name| serde_json::json!({"Name":name, "StartMode":"Auto", "State":"Running"}))
        .collect();
    mocks.executor.script(
        "services",
        TaskScript::ok(serde_json::to_string(&services).unwrap()),
    );
    let mut h = boot_with("printer_health", mocks);
    scan(&mut h, start(Symptom::Printer));
    let clean = brief(&h);
    assert_eq!(clean.confidence, Confidence::Observed, "{clean:?}");
    assert_eq!(clean.title, "No matching finding in completed checks");

    h.mocks
        .executor
        .script("services", TaskScript::failed("access denied"));
    h.mocks.environment.advance(2000);
    scan(&mut h, start(Symptom::Printer));
    let view = &h.service.snapshot().guidance;
    assert!(
        view.conclusions.iter().any(|row| {
            row.issue_id == "stopped_services" && row.confidence == Confidence::Missing
        }),
        "the unverified spooler check must stay visible: {:?}",
        view.conclusions
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn the_health_lead_uses_the_measured_rule_and_a_failed_check_is_historical() {
    use wfdiag_app::domain::health::HealthAction;
    use wfdiag_native_issues::guidance::Confidence;
    let mut h = boot_with("timed_health", setup());
    assert!(
        h.service
            .snapshot()
            .guidance
            .health_brief(
                &wfdiag_native_issues::overview::ScanOverview::default(),
                wfdiag_native_issues::Timestamp::from_secs(0)
            )
            .is_none()
    );
    scan(&mut h, start(Symptom::Space));
    let initial = brief(&h);
    assert!(initial.title.contains("Low Disk Space"), "{initial:?}");
    assert_eq!(initial.confidence, Confidence::Observed);
    assert!(initial.evidence.contains("less than a minute"));
    assert!(
        matches!(initial.next, HealthAction::Recommendation(step) if step.issue_id == "low_disk_space")
    );
    h.mocks.environment.advance(2_820_000);
    let rerun = |task: &str| AppCommand::StartTargetedScan {
        task_ids: vec![task.into()],
    };
    scan(&mut h, rerun("os_info"));
    assert!(brief(&h).evidence.contains("47 min ago"));
    h.mocks
        .executor
        .script("logical_disk", TaskScript::failed("missing drive"));
    scan(&mut h, rerun("logical_disk"));
    let missing = brief(&h);
    assert_eq!(missing.confidence, Confidence::Missing);
    assert!(
        missing
            .evidence
            .contains("Previous reading only · 47 min ago"),
        "{missing:?}"
    );
    assert!(missing.coverage.contains("Failed · 1"));
    assert!(
        matches!(missing.next,HealthAction::FollowUp(offer) if offer.label.contains("Recheck"))
    );
    h.mocks.executor.script("logical_disk", known_disk(100));
    scan(&mut h, rerun("logical_disk"));
    assert!(brief(&h).evidence.contains("less than a minute"));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_wifi_brief_distinguishes_opted_out_from_failed_and_keeps_unrelated_critical_findings() {
    use wfdiag_app::domain::{follow_up::CheckChoice, health::HealthAction};
    use wfdiag_native_issues::guidance::Confidence;
    let mut h = boot_with("wifi_health", setup());
    scan(&mut h, start(Symptom::Internet));
    scan(
        &mut h,
        AppCommand::StartTargetedScan {
            task_ids: vec!["logical_disk".into()],
        },
    );
    let info = brief(&h);
    assert!(
        info.title.contains("Internet") || info.title.contains("Router"),
        "{info:?}"
    );
    assert_eq!(info.confidence, Confidence::Missing);
    assert!(info.other_critical.contains(&"Low Disk Space"));
    assert!(info.coverage.contains("Outside this scan"));
    assert!(info.coverage.contains("Failed · 0"));
    assert!(info.coverage.contains("Connectivity tests off"));
    let HealthAction::FollowUp(offer) = info.next else {
        panic!("one-time approval expected")
    };
    assert_eq!(offer.choice, CheckChoice::ConnectivityOnce);
    assert_eq!(offer.label, "Test connection once");
    assert!(offer.detail.contains("1.1.1.1") && offer.detail.contains("8.8.8.8"));
    let session_id = offer.session_id.clone();
    assert!(
        !h.mocks
            .executor
            .executed()
            .contains(&"network_path".to_string())
    );
    assert!(
        h.service
            .dispatch(AppCommand::AnswerFollowUp {
                session_id,
                choice: CheckChoice::Decline
            })
            .is_accepted()
    );
    h.service.drain();
    assert!(!matches!(brief(&h).next, HealthAction::FollowUp(_)));
    assert!(!h.service.snapshot().settings.network_tests_enabled);
    assert!(
        !h.mocks
            .executor
            .executed()
            .contains(&"network_path".to_string())
    );
    h.shutdown(Duration::from_secs(2));
}

fn check_deep_timeout(h: &Harness) {
    use wfdiag_native_issues::windows_image::DEEP;
    let s = h.service.snapshot();
    let overview = s.scan_overview.as_deref().unwrap();
    let image = s
        .guidance
        .conclusions
        .iter()
        .find(|r| r.issue_id == wfdiag_native_issues::windows_image::RULE)
        .unwrap();
    assert_eq!(image.sources(), [DEEP]);
    assert_eq!(overview.timed_out, 1);
    assert_eq!(overview.failed, 0);
    assert_eq!(overview.retry_tasks, [DEEP]);
    assert_eq!(
        overview.retry_label().as_deref(),
        Some("Retry incomplete check")
    );
    assert!(overview.collection_details[0].starts_with("Timed out"));
    let last = s
        .guidance
        .current
        .as_ref()
        .unwrap()
        .rechecks
        .last()
        .unwrap()
        .coverage
        .as_ref()
        .unwrap();
    assert_eq!(last.timed_out, [DEEP]);
    assert!(last.summary().contains("1 timed out"));
    assert_eq!(last.notices(|id| Some(id.to_owned()))[0].id, DEEP);
}

#[test]
fn deep_image_results_survive_quick_rechecks_and_are_shared_without_raw_output() {
    use wfdiag_native_issues::{
        IssueSeverity, IssueStatus,
        windows_image::{DEEP, QUICK, RULE},
    };
    let mut mocks = MockPorts::new();
    mocks.executor = ScriptedExecutor::with_tasks(&["os_info", QUICK, DEEP]);
    mocks.executor.script(
        QUICK,
        TaskScript::ok(r#"{"status":"Healthy","check":"CheckHealth"}"#),
    );
    mocks.executor.script(
        DEEP,
        TaskScript::ok(
            r#"{"status":"Corrupted","check":"ScanHealth","raw_output":"PRIVATE WINDOWS DETAILS"}"#,
        ),
    );
    let mut h = boot_with("image_sources", mocks);
    let id = scan(
        &mut h,
        AppCommand::StartScan {
            kind: ScanKind::Full,
        },
    );
    let image = |h: &Harness| {
        h.service
            .snapshot()
            .issues
            .iter()
            .find(|i| i.id == RULE)
            .unwrap()
            .clone()
    };
    let initial = image(&h);
    assert_eq!(initial.status, IssueStatus::Detected);
    assert_eq!(initial.severity, IssueSeverity::Critical);
    assert!(brief(&h).reason.contains("Deep Windows image scan"));
    let shared = forum_preview(&mut h);
    assert!(shared.contains("Deep Windows image scan"));
    assert!(!shared.contains("PRIVATE WINDOWS DETAILS"));

    h.mocks.environment.advance(240_000);
    assert_eq!(
        scan(
            &mut h,
            AppCommand::StartTargetedScan {
                task_ids: vec![QUICK.into()]
            }
        ),
        id
    );
    assert_eq!(image(&h).severity, IssueSeverity::Critical);
    assert!(brief(&h).evidence.contains("4 min ago"));
    h.mocks
        .executor
        .script(DEEP, TaskScript::failed("timed out after 300 s"));
    scan(
        &mut h,
        AppCommand::StartTargetedScan {
            task_ids: vec![DEEP.into()],
        },
    );
    assert_eq!(image(&h).status, IssueStatus::Unknown);
    check_deep_timeout(&h);
    assert!(forum_preview(&mut h).contains("deep scan was incomplete"));
    h.mocks
        .executor
        .script(DEEP, TaskScript::ok(r#"{"status":"Healthy"}"#));
    scan(
        &mut h,
        AppCommand::StartTargetedScan {
            task_ids: vec![DEEP.into()],
        },
    );
    assert_eq!(image(&h).status, IssueStatus::Ok);
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    assert!(case.can_verify(RULE));
    let store = wfdiag_native_history::ScanStorage::new_in(
        h.directory.path().to_path_buf(),
        || (true, 30),
        Vec::new,
    )
    .unwrap();
    let original = store.load_scan(&id).unwrap();
    assert!(original.results[DEEP].output.contains("Corrupted"));
    assert!(original.case.unwrap().insights.image_health.deep_verified());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_changed_quick_image_flag_cannot_leave_a_stale_repair_when_deep_is_missing() {
    use wfdiag_native_issues::{
        IssueStatus,
        windows_image::{DEEP, QUICK, RULE},
    };
    let mut mocks = MockPorts::new();
    mocks.executor = ScriptedExecutor::with_tasks(&[QUICK, DEEP]);
    mocks
        .executor
        .script(QUICK, TaskScript::ok(r#"{"status":"Repairable"}"#));
    mocks.executor.script(DEEP, TaskScript::failed("timeout"));
    let mut h = boot_with("image_changed_flag", mocks);
    let image = |h: &Harness| {
        h.service
            .snapshot()
            .issues
            .iter()
            .find(|i| i.id == RULE)
            .unwrap()
            .clone()
    };
    let details = |h: &Harness| {
        h.service
            .snapshot()
            .guidance
            .conclusions
            .iter()
            .find(|i| i.issue_id == RULE)
            .unwrap()
            .clone()
    };
    scan(
        &mut h,
        AppCommand::StartScan {
            kind: ScanKind::Full,
        },
    );
    assert_eq!(image(&h).status, IssueStatus::Detected);
    assert!(image(&h).remediation.is_some());
    h.mocks
        .executor
        .script(QUICK, TaskScript::ok(r#"{"status":"Healthy"}"#));
    scan(
        &mut h,
        AppCommand::StartTargetedScan {
            task_ids: vec![QUICK.into()],
        },
    );
    let verdict = image(&h);
    assert_eq!(verdict.status, IssueStatus::Unknown);
    assert!(verdict.remediation.is_none());
    assert_eq!(details(&h).reason, verdict.description);
    assert_eq!(details(&h).sources(), [DEEP]);
    h.mocks
        .executor
        .script(DEEP, TaskScript::ok(r#"{"status":"Repairable"}"#));
    scan(
        &mut h,
        AppCommand::StartTargetedScan {
            task_ids: vec![DEEP.into()],
        },
    );
    assert_eq!(image(&h).status, IssueStatus::Detected);
    assert_eq!(details(&h).sources(), [DEEP]);
    h.mocks
        .executor
        .script(QUICK, TaskScript::ok(r#"{"status":"NonRepairable"}"#));
    scan(
        &mut h,
        AppCommand::StartTargetedScan {
            task_ids: vec![QUICK.into()],
        },
    );
    assert!(image(&h).remediation.is_none());
    assert_eq!(details(&h).sources(), [QUICK, DEEP]);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn replacing_review_of_same_code_starts_fresh() {
    let (mut h, id, offer, _old) = checklist_review_after_restart("review_same_code");
    assert!(
        h.service
            .dispatch(AppCommand::Checklist(
                wfdiag_app::domain::checklist::Action::Review
            ))
            .is_accepted()
    );
    let reviewed = h.service.snapshot().checklist.review.clone().unwrap();
    assert_ne!(reviewed.mark(), offer.mark());
    assert_eq!(reviewed.code(), offer.code());
    run_review(&mut h, &reviewed);
    assert_starts_fresh(&h, &id);
    h.shutdown(Duration::from_secs(2));
}
#[test]
fn losing_a_busy_start_does_not_consume_this_review() {
    let (mut h, _, offer, _old) = checklist_review_after_restart("review_busy");
    assert!(h.service.dispatch(AppCommand::LoadSettings).is_accepted());
    let outcome = h.service.dispatch(AppCommand::Checklist(
        offer.run(wfdiag_app::domain::checklist::Permission::LocalOnly),
    ));
    assert!(!outcome.is_accepted());
    h.pump_until(
        |h, _| !h.service.snapshot().settings_loading,
        "loaded settings",
    );
    assert_eq!(
        h.service.snapshot().checklist.review_mark(),
        Some(offer.mark())
    );
    run_review(&mut h, &offer);
    assert_eq!(
        h.service.snapshot().guidance.current.as_ref().unwrap().note,
        "note from the saved session"
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_late_projection_belongs_to_the_restored_guided_scan() {
    use std::sync::{Arc, Mutex, mpsc};
    use wfdiag_app::{AppService, IssuesEvent, ports::EnvironmentPort};
    struct Pause(Mutex<mpsc::Receiver<()>>);
    impl EnvironmentPort for Pause {
        fn now(&self) -> wfdiag_native_history::Timestamp {
            wfdiag_native_history::Timestamp::from_secs(1_777_000_000)
        }
        fn now_millis(&self) -> u64 {
            1_777_000_000_000
        }
        fn temp_file_count(&self) -> Option<usize> {
            self.0
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            Some(10)
        }
    }

    let directory = support::TempDir::new("case_race");
    let mocks = setup();
    let mut ports = mocks.to_ports();
    let (release, held) = mpsc::channel();
    ports.environment = Arc::new(Pause(Mutex::new(held)));
    let (service, events) = AppService::start(support::test_config(&directory), ports).unwrap();
    let mut h = Harness {
        service,
        events,
        mocks,
        directory,
        startup_events: vec![],
    };
    h.service.dispatch(AppCommand::Start {
        startup_scan: false,
    });
    h.pump_until(
        |h, _| !h.service.snapshot().settings_loading && h.service.snapshot().system_info.is_some(),
        "boot",
    );
    assert!(h.service.dispatch(start(Symptom::Space)).is_accepted());
    h.pump_for("saved A", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::Finalized { .. }))
    });
    let first = h.service.snapshot().scan.session_id.clone().unwrap();
    assert!(h.service.snapshot().guidance.current.is_none());
    let started = h.mocks.executor.hold("logical_disk");
    let outcome = h.service.dispatch(AppCommand::StartScan {
        kind: ScanKind::Full,
    });
    assert!(outcome.is_accepted());
    h.pump_for("B started", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::Started { .. }))
    });
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    release.send(()).unwrap();
    h.pump_for(
        "A issues arrived",
        |e| matches!(e,AppEvent::Issues(IssuesEvent::Updated{session_id,..}) if session_id==&first),
    );
    assert!(h.service.dispatch(AppCommand::CancelScan).is_accepted());
    h.pump_for("ack stop B", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::CancelAcknowledged))
    });
    h.mocks.executor.release();
    h.pump_for("B cancelled", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::Cancelled))
    });
    let s = h.service.snapshot();
    assert_eq!(s.scan.session_id.as_deref(), Some(first.as_str()));
    assert_eq!(
        s.guidance.current.as_ref().unwrap().symptom,
        Some(Symptom::Space)
    );
    assert!(
        h.service
            .dispatch(AppCommand::UpdateCase {
                session_id: first,
                note: "note".into(),
                resolved: false
            })
            .is_accepted()
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn battery_verdict_follows_both_collectors_in_either_order() {
    use wfdiag_native_issues::{IssueStatus, issue_detector::battery_report_without_a_battery};
    for (first, second) in [
        ("battery_report", "power_status"),
        ("power_status", "battery_report"),
    ] {
        let mut m = MockPorts::new();
        m.executor = ScriptedExecutor::with_tasks(&["battery_report", "power_status"]);
        m.executor.script(
            "battery_report",
            TaskScript::ok(battery_report_without_a_battery().to_string()),
        );
        m.executor.script("power_status", TaskScript::ok("[]"));
        let mut h = boot_with("review_battery", m);
        for (next, expected) in [
            (first, IssueStatus::Unknown),
            (second, IssueStatus::Ok),
            ("power_status", IssueStatus::Unknown),
        ] {
            if h.service.snapshot().scan.task_ids.len() == 2 {
                h.mocks.executor.script(
                    "power_status",
                    TaskScript::ok(r#"[{"EstimatedChargeRemaining":80}]"#),
                );
            }
            scan(
                &mut h,
                AppCommand::StartTargetedScan {
                    task_ids: vec![next.into()],
                },
            );
            let s = h.service.snapshot();
            let rule = s
                .issues
                .iter()
                .find(|i| i.id == "battery_degraded")
                .unwrap();
            assert_eq!(rule.status, expected, "first {first}, latest {next}");
        }
        h.shutdown(Duration::from_secs(2));
    }
}
