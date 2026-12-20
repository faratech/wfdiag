//! Scan history: the auto-save that rides on a completed scan, listing,
//! comparison, labels, tags, trends, and clearing.

mod support;

use std::time::Duration;
use support::boot;
use wfdiag_app::{AppCommand, AppEvent, HistoryEvent, HistoryRequest, ScanEvent};
use wfdiag_native_diagnostics::ScanKind;

/// Run one quick scan to completion, returning its session id and every event
/// the run produced. The auto-save acknowledgement lands in the same batch as
/// the finalization, so callers assert on this list rather than pumping again.
fn run_scan(harness: &mut support::Harness) -> (String, Vec<AppEvent>) {
    harness.service.dispatch(AppCommand::StartScan {
        kind: ScanKind::Quick,
    });
    let events = harness.pump_for("a completed scan", |event| {
        matches!(event, AppEvent::Scan(ScanEvent::Finalized { .. }))
    });
    let session_id = events
        .iter()
        .find_map(|event| match event {
            AppEvent::Scan(ScanEvent::Finalized { session_id, .. }) => Some(session_id.clone()),
            _ => None,
        })
        .expect("the scan finalized");
    (session_id, events)
}

#[test]
fn selecting_another_scan_or_the_baseline_clears_stale_comparisons_and_diffs() {
    let mut h = boot("history_selection");
    let (first, _) = run_scan(&mut h);
    h.mocks.environment.advance(1500);
    let (second, _) = run_scan(&mut h);
    h.mocks.environment.advance(1500);
    let (latest, _) = run_scan(&mut h);
    h.service.dispatch(AppCommand::ListHistory);
    h.pump_for("list", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    let compare = |previous_id: &str| AppCommand::CompareHistory {
        current_id: latest.clone(),
        previous_id: previous_id.into(),
        summary_only: true,
    };
    assert!(h.service.dispatch(compare(&first)).is_accepted());
    h.pump_for("first comparison", |e| {
        matches!(e, AppEvent::History(HistoryEvent::ComparedSummary { .. }))
    });
    assert!(h.service.snapshot().history.comparison_summary.is_some());
    h.service.dispatch(AppCommand::HistoryTaskDiff {
        current_id: latest.clone(),
        previous_id: first.clone(),
        task_id: "processor".into(),
    });
    assert!(h.service.dispatch(compare(&second)).is_accepted());
    assert!(h.service.snapshot().history.comparison_summary.is_none());
    let events = h.pump_for("second comparison", |e| {
        matches!(e, AppEvent::History(HistoryEvent::ComparedSummary { .. }))
    });
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::History(HistoryEvent::TaskDiff { .. })))
    );
    assert_eq!(
        h.service
            .snapshot()
            .history
            .comparison_summary
            .as_ref()
            .unwrap()
            .previous_scan
            .id,
        second
    );
    assert!(h.service.dispatch(compare(&first)).is_accepted());
    assert!(
        h.service
            .dispatch(AppCommand::ClearHistoryComparison)
            .is_accepted()
    );
    assert!(!h.service.snapshot().history.loading);
    h.service.dispatch(AppCommand::ListHistory);
    let events = h.pump_for("baseline", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::History(HistoryEvent::ComparedSummary { .. })))
    );
    assert!(h.service.snapshot().history.comparison_summary.is_none());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_completed_scan_is_auto_saved_and_then_listed() {
    let mut harness = boot("history_autosave");
    let (session_id, saved) = run_scan(&mut harness);

    assert!(saved.iter().any(|event| matches!(
        event,
        AppEvent::History(HistoryEvent::ScanSaved { scan_id }) if scan_id == &session_id
    )));
    assert!(saved.iter().any(|event| matches!(
        event,
        AppEvent::Scan(ScanEvent::Finalized {
            history: Some(Ok(())),
            ..
        })
    )));

    assert!(
        harness
            .service
            .dispatch(AppCommand::ListHistory)
            .is_accepted()
    );
    harness.pump_for("the history list", |event| {
        matches!(event, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    let summaries = &harness.service.snapshot().history.summaries;
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].id, session_id);
    assert_eq!(summaries[0].task_count, 3);
    assert_eq!(
        summaries[0].tags,
        ["Quick Scan"],
        "the scan kind is recorded as the history tag"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn two_saved_scans_can_be_compared_and_labelled() {
    let mut harness = boot("history_compare");
    let (first, first_events) = run_scan(&mut harness);
    assert!(
        first_events
            .iter()
            .any(|event| matches!(event, AppEvent::History(HistoryEvent::ScanSaved { .. })))
    );

    // Make the second scan differ so the comparison has something to report.
    harness.mocks.executor.script(
        "processor",
        wfdiag_app::ports::mock::TaskScript::failed("processor probe failed"),
    );
    let (second, second_events) = run_scan(&mut harness);
    assert!(second_events.iter().any(|event| matches!(
        event,
        AppEvent::History(HistoryEvent::ScanSaved { scan_id }) if scan_id == &second
    )));

    assert!(
        harness
            .service
            .dispatch(AppCommand::CompareHistory {
                current_id: second.clone(),
                previous_id: first.clone(),
                summary_only: false,
            })
            .is_accepted()
    );
    let events = harness.pump_for("the comparison", |event| {
        matches!(event, AppEvent::History(HistoryEvent::Compared { .. }))
    });
    let AppEvent::History(HistoryEvent::Compared { comparison }) = events
        .iter()
        .find(|event| matches!(event, AppEvent::History(HistoryEvent::Compared { .. })))
        .expect("a comparison arrived")
    else {
        unreachable!("filtered above")
    };
    assert_eq!(comparison.current_scan.id, second);
    assert_eq!(comparison.previous_scan.id, first);
    assert_eq!(
        comparison.new_failures.len(),
        1,
        "the reran task regressed between the two scans"
    );

    assert!(
        harness
            .service
            .dispatch(AppCommand::SaveHistoryLabel {
                scan_id: second.clone(),
                label: Some("Baseline".to_string()),
            })
            .is_accepted()
    );
    assert!(
        harness
            .service
            .dispatch(AppCommand::SaveHistoryTags {
                scan_id: second.clone(),
                tags: vec!["stable".to_string()],
            })
            .is_accepted()
    );
    let events = harness.pump_until(
        |_, events| {
            events
                .iter()
                .any(|event| matches!(event, AppEvent::History(HistoryEvent::LabelSaved { .. })))
                && events
                    .iter()
                    .any(|event| matches!(event, AppEvent::History(HistoryEvent::TagsSaved { .. })))
        },
        "the label and tag writes",
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AppEvent::History(HistoryEvent::LabelSaved { scan_id }) if scan_id == &second
    )));

    harness.service.dispatch(AppCommand::ListHistory);
    harness.pump_for("the refreshed list", |event| {
        matches!(event, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    let stored = harness
        .service
        .snapshot()
        .history
        .summaries
        .iter()
        .find(|summary| summary.id == second)
        .expect("the labelled scan");
    assert_eq!(stored.label.as_deref(), Some("Baseline"));
    assert_eq!(stored.tags, ["stable"]);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn trends_and_clearing_operate_on_the_stored_scans() {
    let mut harness = boot("history_clear");
    // A trend only exists for a task that has failed at least once.
    harness.mocks.executor.script(
        "processor",
        wfdiag_app::ports::mock::TaskScript::failed("processor probe failed"),
    );
    let (_session_id, events) = run_scan(&mut harness);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::History(HistoryEvent::ScanSaved { .. })))
    );

    assert!(
        harness
            .service
            .dispatch(AppCommand::HistoryTrends { limit: 10 })
            .is_accepted()
    );
    harness.pump_for("the trends", |event| {
        matches!(event, AppEvent::History(HistoryEvent::Trends { .. }))
    });
    let trends = &harness.service.snapshot().history.trends;
    assert!(
        trends
            .iter()
            .any(|trend| trend.task_id == "processor" && trend.failed == 1),
        "the failing task shows up in the trend window: {trends:?}"
    );

    assert!(
        harness
            .service
            .dispatch(AppCommand::ClearHistory)
            .is_accepted()
    );
    harness.pump_for("the clear acknowledgement", |event| {
        matches!(event, AppEvent::History(HistoryEvent::Cleared))
    });
    assert_eq!(harness.service.snapshot().history.summaries.len(), 0);
    assert_eq!(harness.service.snapshot().history.trends.len(), 0);
    harness.shutdown(Duration::from_secs(2));
}

/// Keeps an entry undeletable for as long as it lives.
struct Stuck {
    #[cfg(windows)]
    _held: std::fs::File,
}

/// Put something in the store that Clear cannot delete, so it reports a
/// failure after removing everything else.
fn undeletable_entry(directory: &std::path::Path) -> Stuck {
    #[cfg(unix)]
    {
        // The store refuses to touch a name with a control character.
        std::fs::write(directory.join("stuck\u{1}name.enc"), b"not a scan").unwrap();
        Stuck {}
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let path = directory.join("stuck - Copy.enc");
        std::fs::write(&path, b"not a scan").unwrap();
        // Another program has it open without sharing deletion.
        Stuck {
            _held: std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(path)
                .unwrap(),
        }
    }
}

/// A real scan survives: another program has its file open for reading, so
/// Windows refuses to delete it while everything else is removed.
#[cfg(windows)]
#[test]
fn a_scan_open_in_another_program_survives_a_failed_clear_and_stays_visible() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    let saved = |harness: &mut support::Harness| {
        let (session_id, events) = run_scan(harness);
        if !events
            .iter()
            .any(|event| matches!(event, AppEvent::History(HistoryEvent::ScanSaved { .. })))
        {
            harness.pump_for("the save", |event| {
                matches!(event, AppEvent::History(HistoryEvent::ScanSaved { .. }))
            });
        }
        session_id
    };
    let mut harness = boot("history_clear_survivor");
    let kept = saved(&mut harness);
    let removed = saved(&mut harness);
    harness.pump_until(
        |h, _| !h.service.snapshot().guidance.saving,
        "session details written",
    );
    let reader = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(harness.directory.path().join(format!("{kept}.enc")))
        .unwrap();
    assert!(
        harness
            .service
            .dispatch(AppCommand::ClearHistory)
            .is_accepted()
    );
    harness.pump_for("the failed clear", |event| {
        matches!(
            event,
            AppEvent::History(HistoryEvent::Failed {
                request: wfdiag_app::HistoryRequest::Clear,
                ..
            })
        )
    });
    harness.pump_until(
        |h, _| {
            let snapshot = h.service.snapshot();
            !snapshot.history.loading
                && snapshot
                    .guidance
                    .recent
                    .iter()
                    .any(|case| case.session_id == kept)
        },
        "the surviving scan listed and its session restored",
    );
    let snapshot = harness.service.snapshot();
    assert_eq!(
        snapshot
            .history
            .summaries
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        [kept.as_str()],
        "only the scan Windows could not delete remains"
    );
    assert!(
        snapshot
            .guidance
            .recent
            .iter()
            .all(|case| case.session_id != removed),
        "a deleted session must not stay in Sessions"
    );
    drop(reader);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_partly_failed_clear_shows_what_actually_remains() {
    partly_failed_clear("history_partial_clear", false);
}

/// The user presses Refresh before the engine's own listing of the survivors
/// has answered. That listing is then the one that shows them.
#[test]
fn a_refresh_that_overtakes_the_recovery_listing_still_shows_the_failed_clear() {
    partly_failed_clear("history_partial_clear_refresh", true);
}

fn partly_failed_clear(name: &str, refresh_at_once: bool) {
    let mut harness = boot(name);
    let (session_id, events) = run_scan(&mut harness);
    if !events
        .iter()
        .any(|event| matches!(event, AppEvent::History(HistoryEvent::ScanSaved { .. })))
    {
        harness.pump_for("the save", |event| {
            matches!(event, AppEvent::History(HistoryEvent::ScanSaved { .. }))
        });
    }
    harness.service.dispatch(AppCommand::ListHistory);
    harness.pump_for("the listing", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    assert!(
        harness
            .service
            .snapshot()
            .history
            .summaries
            .iter()
            .any(|row| row.id == session_id)
    );
    // Something in the store cannot be deleted, so Clear reports failure
    // after removing everything else.
    let _stuck = undeletable_entry(harness.directory.path());
    assert!(
        harness
            .service
            .dispatch(AppCommand::ClearHistory)
            .is_accepted()
    );
    harness.pump_for("the failed clear", |event| {
        matches!(
            event,
            AppEvent::History(HistoryEvent::Failed {
                request: wfdiag_app::HistoryRequest::Clear,
                ..
            })
        )
    });
    if refresh_at_once {
        assert!(
            harness
                .service
                .dispatch(AppCommand::ListHistory)
                .is_accepted()
        );
    }
    harness.pump_until(
        |h, _| !h.service.snapshot().history.loading,
        "the refreshed listing",
    );
    let snapshot = harness.service.snapshot();
    assert!(
        snapshot
            .history
            .summaries
            .iter()
            .all(|row| row.id != session_id),
        "a deleted scan must not stay listed: {:?}",
        snapshot.history.summaries
    );
    assert!(
        snapshot
            .guidance
            .recent
            .iter()
            .all(|c| c.session_id != session_id),
        "a deleted session must not stay in Sessions"
    );
    assert!(
        snapshot.history.error.is_some(),
        "the listing of what survived must not erase why Clear failed"
    );
    assert!(
        !snapshot.guidance.retained,
        "the open session's record was deleted, so it is not a saved one"
    );
    // The failure belongs to that Clear. The user's next listing ends it.
    harness.service.dispatch(AppCommand::ListHistory);
    harness.pump_for("the next listing", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    assert_eq!(harness.service.snapshot().history.error, None);
    harness.shutdown(Duration::from_secs(2));
}

/// The record Clear could not delete is the open session's own. That session
/// is still a saved one, and a later edit must reach its record.
#[cfg(windows)]
#[test]
fn the_open_session_that_survives_a_failed_clear_is_still_a_saved_session() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    let mut harness = boot("history_clear_current_survives");
    let (current, events) = run_scan(&mut harness);
    if !events
        .iter()
        .any(|event| matches!(event, AppEvent::History(HistoryEvent::ScanSaved { .. })))
    {
        harness.pump_for("the save", |event| {
            matches!(event, AppEvent::History(HistoryEvent::ScanSaved { .. }))
        });
    }
    harness.pump_until(
        |h, _| {
            let view = &h.service.snapshot().guidance;
            view.retained && !view.saving && h.service.snapshot().scan_overview.is_some()
        },
        "session details written",
    );
    let edit = |h: &mut support::Harness, note: &str| {
        assert!(
            h.service
                .dispatch(AppCommand::UpdateCase {
                    session_id: current.clone(),
                    note: note.to_string(),
                    resolved: false,
                })
                .is_accepted()
        );
        h.pump_until(|h, _| !h.service.snapshot().guidance.saving, "edit saved");
    };
    edit(&mut harness, "before the failed clear");
    let reader = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(harness.directory.path().join(format!("{current}.enc")))
        .unwrap();
    assert!(
        harness
            .service
            .dispatch(AppCommand::ClearHistory)
            .is_accepted()
    );
    harness.pump_for("the failed clear", |event| {
        matches!(
            event,
            AppEvent::History(HistoryEvent::Failed {
                request: wfdiag_app::HistoryRequest::Clear,
                ..
            })
        )
    });
    harness.pump_until(
        |h, _| !h.service.snapshot().history.loading,
        "the listing of what survived",
    );
    let snapshot = harness.service.snapshot();
    assert_eq!(
        snapshot
            .history
            .summaries
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        [current.as_str()]
    );
    assert!(snapshot.history.error.is_some());
    assert!(
        snapshot.guidance.retained,
        "its record is still in History, so it is still a saved session"
    );
    drop(reader);
    assert_eq!(
        snapshot.guidance.current.as_ref().unwrap().note,
        "before the failed clear"
    );
    // An edit made now is written to that record.
    edit(&mut harness, "after the failed clear");
    // Keep the History folder until the record has been read back.
    let support::Harness {
        service, directory, ..
    } = harness;
    let _ = service.shutdown(Duration::from_secs(2));
    let stored = wfdiag_native_history::ScanStorage::new_in(
        directory.path().to_owned(),
        || (true, 30),
        Vec::new,
    )
    .unwrap()
    .load_scan(&current)
    .unwrap();
    assert_eq!(stored.case.unwrap().note, "after the failed clear");
}

#[test]
fn a_missing_scan_reports_a_typed_history_failure() {
    let mut harness = boot("history_missing");
    assert!(
        harness
            .service
            .dispatch(AppCommand::LoadHistoryScan {
                scan_id: "scan_does_not_exist".to_string(),
            })
            .is_accepted()
    );
    let events = harness.pump_for("the failure", |event| {
        matches!(event, AppEvent::History(HistoryEvent::Failed { .. }))
    });
    assert!(events.iter().any(|event| matches!(
        event,
        AppEvent::History(HistoryEvent::Failed {
            request: HistoryRequest::Load,
            ..
        })
    )));
    assert!(harness.service.snapshot().history.error.is_some());
    harness.shutdown(Duration::from_secs(2));
}

fn reload(h: &mut support::Harness) {
    assert!(h.service.dispatch(AppCommand::ListHistory).is_accepted());
    h.pump_for("saved sessions", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Listed { .. }))
    });
}

fn review_one(h: &mut support::Harness, id: &str) -> wfdiag_app::domain::history::DeleteReview {
    assert!(
        h.service
            .dispatch(AppCommand::ReviewHistoryDeletion(Some(id.into())))
            .is_accepted()
    );
    h.service.snapshot().history.delete_review.clone().unwrap()
}

#[test]
fn private_choice_survives_a_rejected_start_and_overlay_then_only_skips_one_new_session() {
    let mut h = boot("one_private");
    let (saved, _) = run_scan(&mut h);
    h.pump_until(
        |h, _| h.service.snapshot().guidance.current.is_some(),
        "first case",
    );
    assert!(
        h.service
            .dispatch(AppCommand::KeepNextScanPrivate(true))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::StartTargetedScan { task_ids: vec![] })
            .is_accepted()
    );
    assert!(h.service.snapshot().next_scan_private);
    assert!(h.service.dispatch(AppCommand::RecheckCase).is_accepted());
    h.pump_for("recheck", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::TargetedCommitted { .. }))
    });
    assert!(h.service.snapshot().next_scan_private && !h.service.snapshot().scan.private);
    h.mocks.environment.advance(1500);
    let (private, events) = run_scan(&mut h);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AppEvent::History(HistoryEvent::ScanSaved { .. })))
    );
    h.pump_until(
        |h, _| {
            h.service
                .snapshot()
                .guidance
                .current
                .as_ref()
                .is_some_and(|c| c.session_id == private)
        },
        "private case",
    );
    let s = h.service.snapshot();
    assert!(s.scan.private && !s.next_scan_private && !s.guidance.retained);
    assert!(s.settings.auto_save && s.settings.retain_history);
    assert!(
        h.service
            .dispatch(AppCommand::UpdateCase {
                session_id: private.clone(),
                note: "private".into(),
                resolved: false
            })
            .is_accepted()
    );
    assert!(!h.service.snapshot().guidance.saving);
    assert!(
        h.service
            .dispatch(AppCommand::ResumeCase {
                session_id: private.clone()
            })
            .is_accepted()
    );
    h.pump_for("private recheck", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::TargetedCommitted { .. }))
    });
    assert!(h.service.snapshot().scan.private);
    assert_eq!(
        h.service.snapshot().scan.session_id.as_ref(),
        Some(&private)
    );
    assert!(!h.directory.path().join(format!("{private}.enc")).exists());
    h.mocks.environment.advance(1500);
    let (next, _) = run_scan(&mut h);
    reload(&mut h);
    let s = h.service.snapshot();
    assert!(!s.scan.private && s.settings.auto_save);
    assert_eq!(
        s.history
            .summaries
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        [next, saved]
    );
    assert!(
        !s.guidance
            .recent
            .iter()
            .any(|case| case.session_id == private)
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn delete_one_requires_matching_confirmation_and_retires_stale_comparisons() {
    let mut h = boot("delete_one");
    h.mocks.executor.script(
        "logical_disk",
        wfdiag_app::ports::mock::TaskScript::ok(
            r#"[{"Name":"C:","Size":"100000","FreeSpace":"50000"}]"#,
        ),
    );
    let (base, _) = run_scan(&mut h);
    h.mocks.environment.advance(1500);
    let (current, _) = run_scan(&mut h);
    reload(&mut h);
    assert!(
        h.service
            .dispatch(AppCommand::SetKnownGood {
                session_id: Some(base.clone())
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().guidance.known_good.is_some(),
        "chosen scan",
    );
    assert!(
        !h.service
            .dispatch(AppCommand::ReviewHistoryDeletion(Some("../bad".into())))
            .is_accepted()
    );
    let first = review_one(&mut h, &base);
    assert!(
        h.service
            .dispatch(AppCommand::ReviewHistoryDeletion(None))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::DeleteHistoryScan(first))
            .is_accepted()
    );
    let stale = review_one(&mut h, &current);
    let reviewed = review_one(&mut h, &base);
    assert!(
        !h.service
            .dispatch(AppCommand::DeleteHistoryScan(stale))
            .is_accepted()
    );
    assert!(
        h.service
            .dispatch(AppCommand::CompareHistory {
                current_id: current.clone(),
                previous_id: base.clone(),
                summary_only: true
            })
            .is_accepted()
    );
    assert!(
        h.service
            .dispatch(AppCommand::HistoryTrends { limit: 5 })
            .is_accepted()
    );
    assert!(
        h.service
            .dispatch(AppCommand::DeleteHistoryScan(reviewed.clone()))
            .is_accepted()
    );
    assert!(!h.service.dispatch(AppCommand::ClearHistory).is_accepted());
    h.pump_for(
        "one deletion",
        |e| matches!(e,AppEvent::History(HistoryEvent::Deleted{scan_id})if scan_id==&base),
    );
    h.pump_briefly();
    let s = h.service.snapshot();
    assert!(s.history.comparison_summary.is_none() && !s.history.loading);
    assert_eq!(s.history.trends.len(), 0);
    assert!(s.guidance.known_good.is_none());
    assert!(
        s.guidance
            .reference_error
            .as_ref()
            .unwrap()
            .contains("deleted")
    );
    assert_eq!(s.history.summaries.len(), 1);
    assert_eq!(s.history.summaries[0].id, current);
    assert!(s.guidance.retained);
    assert!(!s.guidance.recent.iter().any(|c| c.session_id == base));
    assert!(
        !h.service
            .dispatch(AppCommand::DeleteHistoryScan(reviewed))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::ResumeCase { session_id: base })
            .is_accepted()
    );
    reload(&mut h);
    assert_eq!(h.service.snapshot().history.summaries.len(), 1);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn deleting_the_open_session_blocks_recreation_by_edits_and_rechecks() {
    let mut h = boot("delete_current");
    let (id, _) = run_scan(&mut h);
    reload(&mut h);
    h.pump_until(
        |h, _| h.service.snapshot().guidance.current.is_some(),
        "case",
    );
    let note = || AppCommand::UpdateCase {
        session_id: id.clone(),
        note: "note".into(),
        resolved: false,
    };
    let review = review_one(&mut h, &id);
    assert!(h.service.dispatch(note()).is_accepted());
    assert!(
        h.service
            .dispatch(AppCommand::DeleteHistoryScan(review))
            .is_accepted()
    );
    h.pump_for("deleted", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Deleted { .. }))
    });
    let view = &h.service.snapshot().guidance;
    assert!(!view.retained && !view.saving);
    assert_eq!(view.current.as_ref().unwrap().note, "");
    assert!(h.service.dispatch(note()).is_accepted());
    assert!(h.service.dispatch(AppCommand::RecheckCase).is_accepted());
    h.pump_for("in memory", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::TargetedCommitted { .. }))
    });
    reload(&mut h);
    assert_eq!(h.service.snapshot().history.summaries.len(), 0);
    assert!(!h.directory.path().join(format!("{id}.enc")).exists());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn private_mode_survives_runtime_refusal_and_a_started_cancellation_restores_the_base() {
    let mut h = boot("private_retry");
    let (base, _) = run_scan(&mut h);
    assert!(
        h.service
            .dispatch(AppCommand::KeepNextScanPrivate(true))
            .is_accepted()
    );
    for task in ["os_info", "logical_disk", "processor"] {
        h.mocks.executor.remove_task(task);
    }
    let first = h.service.dispatch(AppCommand::StartScan {
        kind: ScanKind::Quick,
    });
    assert!(first.is_accepted());
    h.pump_for("refused by executor", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::StartFailed { .. }))
    });
    let s = h.service.snapshot();
    assert!(s.next_scan_private && !s.scan.private);
    assert_eq!(s.scan.session_id.as_deref(), Some(base.as_str()));
    h.shutdown(Duration::from_secs(2));

    let mut h = boot("private_cancel");
    let (base, _) = run_scan(&mut h);
    let held = h.mocks.executor.hold("os_info");
    assert!(
        h.service
            .dispatch(AppCommand::KeepNextScanPrivate(true))
            .is_accepted()
    );
    assert!(
        h.service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Quick
            })
            .is_accepted()
    );
    h.pump_for("started", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::Started { .. }))
    });
    held.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(h.service.dispatch(AppCommand::CancelScan).is_accepted());
    h.mocks.executor.release();
    h.pump_until(|h, _| !h.service.snapshot().scan_busy(), "stopped");
    let s = h.service.snapshot();
    assert!(!s.next_scan_private);
    if s.scan.session_id.as_ref() == Some(&base) {
        assert!(!s.scan.private);
    } else {
        assert!(s.scan.private);
    }
    reload(&mut h);
    assert_eq!(h.service.snapshot().history.summaries.len(), 1);
    assert_eq!(h.service.snapshot().history.summaries[0].id, base);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn disabling_retention_never_reports_a_successful_write() {
    let mocks = wfdiag_app::ports::mock::MockPorts::new();
    let settings = wfdiag_native_settings::AppSettings {
        retain_history: false,
        ..Default::default()
    };
    mocks
        .settings_storage
        .seed(serde_json::to_vec(&settings).unwrap());
    let mut h = support::boot_with("disabled_retention", mocks);
    let (_, events) = run_scan(&mut h);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AppEvent::History(HistoryEvent::ScanSaved { .. })))
    );
    assert!(events.iter().any(|event| matches!(
        event,
        AppEvent::Scan(ScanEvent::Finalized { history: None, .. })
    )));
    reload(&mut h);
    assert_eq!(h.service.snapshot().history.summaries.len(), 0);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn enabling_retention_after_the_review_cannot_store_an_in_memory_checklist() {
    use wfdiag_app::domain::checklist::{Action, Permission};
    let mocks = wfdiag_app::ports::mock::MockPorts::new();
    let settings = wfdiag_native_settings::AppSettings {
        retain_history: false,
        ..Default::default()
    };
    mocks
        .settings_storage
        .seed(serde_json::to_vec(&settings).unwrap());
    let mut h = support::boot_with("checklist_retention", mocks);
    let started = h.mocks.executor.hold("os_info");
    for action in [Action::Edit("WFDIAG/1 os_info".into()), Action::Review] {
        assert!(
            h.service
                .dispatch(AppCommand::Checklist(action))
                .is_accepted()
        );
    }
    let review = h.service.snapshot().checklist.review.clone().unwrap();
    assert!(review.storage_notice().contains("stay out of History"));
    assert!(
        h.service
            .dispatch(AppCommand::Checklist(review.run(Permission::LocalOnly)))
            .is_accepted()
    );
    h.pump_for("running checklist", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::Started { .. }))
    });
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    let mut updated = h.service.snapshot().settings.clone();
    updated.retain_history = true;
    assert!(
        h.service
            .dispatch(AppCommand::SaveSettings(Box::new(updated)))
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().settings.retain_history,
        "retention enabled",
    );
    h.mocks.executor.release();
    h.pump_for("checklist complete", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::Finalized { .. }))
    });
    reload(&mut h);
    assert_eq!(h.service.snapshot().history.summaries.len(), 0);
    assert!(!h.service.snapshot().guidance.retained);
    run_scan(&mut h);
    reload(&mut h);
    assert_eq!(h.service.snapshot().history.summaries.len(), 1);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn comparing_an_open_scan_uses_its_commit_time_across_a_recheck() {
    use wfdiag_app::ports::EnvironmentPort;
    let mut h = boot("scan_time");
    run_scan(&mut h);
    h.mocks.environment.advance(3000);
    let captured = h.mocks.environment.now();
    let (id, _) = run_scan(&mut h);
    h.mocks.environment.advance(1_800_000);
    h.pump_until(|h, _| h.service.snapshot().scan_overview.is_some(), "ready");
    assert!(h.service.dispatch(AppCommand::RecheckCase).is_accepted());
    assert!(
        !h.service
            .dispatch(AppCommand::CompareCurrentToLatest)
            .is_accepted()
    );
    h.pump_for("targeted recheck", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::TargetedCommitted { .. }))
    });
    assert!(
        h.service
            .dispatch(AppCommand::CompareCurrentToLatest)
            .is_accepted()
    );
    let events = h.pump_for("dated comparison", |e| {
        matches!(e, AppEvent::History(HistoryEvent::ComparedToLatest { .. }))
    });
    assert!(events.iter().any(|e|matches!(e,AppEvent::History(HistoryEvent::ComparedToLatest{comparison:Some(c)}) if c.current_scan.timestamp==captured && c.current_scan.id==id)));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn two_different_collector_errors_are_a_change_with_explainable_history_details() {
    use wfdiag_app::ports::mock::TaskScript;
    let mut h = boot("different_failures");
    h.mocks
        .executor
        .script("processor", TaskScript::failed("Access denied"));
    let (previous_id, _) = run_scan(&mut h);
    h.mocks
        .executor
        .script("processor", TaskScript::failed("Timed out"));
    let (current_id, _) = run_scan(&mut h);
    let compare = |summary_only| AppCommand::CompareHistory {
        current_id: current_id.clone(),
        previous_id: previous_id.clone(),
        summary_only,
    };
    assert!(h.service.dispatch(compare(true)).is_accepted());
    h.pump_for("changed error summary", |e| {
        matches!(e, AppEvent::History(HistoryEvent::ComparedSummary { .. }))
    });
    let summary = h
        .service
        .snapshot()
        .history
        .comparison_summary
        .as_ref()
        .unwrap();
    assert_eq!(summary.total_changes, 1);
    assert!(summary.new_failures.is_empty() && summary.new_successes.is_empty());
    let row = summary
        .status_unchanged
        .iter()
        .find(|r| r.task_id == "processor")
        .unwrap();
    assert!(row.output_changed && row.changed_fields.is_none());
    assert!(h.service.dispatch(compare(false)).is_accepted());
    let events = h.pump_for("full result", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Compared { .. }))
    });
    let full = events
        .iter()
        .find_map(|e| match e {
            AppEvent::History(HistoryEvent::Compared { comparison }) => Some(comparison),
            _ => None,
        })
        .unwrap();
    assert_eq!(full.total_changes, 1);
    assert!(
        h.service
            .dispatch(AppCommand::HistoryTaskDiff {
                current_id,
                previous_id,
                task_id: "processor".into()
            })
            .is_accepted()
    );
    let events = h.pump_for("error details", |e| {
        matches!(e, AppEvent::History(HistoryEvent::TaskDiff { .. }))
    });
    let details = events
        .iter()
        .find_map(|e| match e {
            AppEvent::History(HistoryEvent::TaskDiff { diff, .. }) => Some(diff),
            _ => None,
        })
        .unwrap();
    assert!(details.differences().is_none());
    assert!(details.previous_text().contains("Access denied"));
    assert!(details.current_text().contains("Timed out"));
    assert!(details.previous_output.is_empty() && details.current_output.is_empty());
    h.shutdown(Duration::from_secs(2));
}

fn open_upgraded_profile(directory: &support::TempDir, id: &str) -> support::Harness {
    use serde_json::json;
    use wfdiag_app::ports::mock::MockPorts;
    use wfdiag_native_settings::CloudFallbackPolicy;
    let ports = MockPorts::new();
    ports.settings_storage.seed(
        serde_json::to_vec(&json!({
            "scanOnStartup":false, "autoSave":true, "retainHistory":true, "historyLimit":15,
            "networkTestsEnabled":false, "networkGroundingEnabled":false,
            "autoFixSafeIssues":false, "assistantMayRunSafeFixes":false,
            "aiEnabled":false, "cloudFallbackPolicy":"never", "theme":"dark"
        }))
        .unwrap(),
    );
    let mut h = support::start_with("upgrade_check", ports, |c| {
        c.with_history_dir(directory.path())
    });
    h.service.dispatch(AppCommand::Start { startup_scan: true });
    h.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            !s.settings_loading
                && s.system_info.is_some()
                && !s.guidance.recent.is_empty()
                && !s.guidance.reference_pending
        },
        "open legacy history",
    );
    reload(&mut h);
    let s = h.service.snapshot();
    assert!(!s.settings.auto_fix_safe_issues && !s.settings.assistant_may_run_safe_fixes);
    assert!(!s.settings.network_grounding_enabled && !s.settings.network_tests_enabled);
    assert!(
        !s.settings.proactive_monitoring && !s.settings.scan_on_startup && !s.settings.ai_enabled
    );
    assert_eq!(s.settings.cloud_fallback_policy, CloudFallbackPolicy::Never);
    assert_eq!(s.settings.history_limit, 15);
    assert!(s.history.summaries.iter().any(|r| r.id == id
        && r.tags == ["Quick Scan", "working"]
        && r.label.as_deref() == Some("Before upgrade")));
    assert!(h.mocks.executor.executed().is_empty() && h.mocks.ai.actions.executed().is_empty());
    assert!(h.mocks.ai.chat.requests().is_empty());
    h
}

#[test]
fn previous_262_data_survives_startup_and_a_damaged_neighbor_without_enabling_work() {
    use serde_json::json;
    use wfdiag_native_history::EncryptedStorage;

    // v2.6.2 wrote a ScanRecord with labels and tags but no case field.
    // Write that exact shape through the shared envelope (real DPAPI on
    // Windows). No machine data or installed WFDiag profile is involved.
    let directory = support::TempDir::new("upgrade_262");
    let store = EncryptedStorage::new(directory.path().to_owned()).unwrap();
    let id = "scan_262_original";
    let old = json!({
        "id":id,"timestamp":"2026-01-10T13:05:10Z",
        "computer_name":"TEST-PC","os_version":"Windows 11","is_admin":false,
        "results":{"logical_disk":{"success":true, "duration_ms":7, "error": null,
            "output": r#"[{"Name":"C:","Size":"100000","FreeSpace":"80000"}]"#}},
        "task_count":1,"success_count":1,"failure_count":0,"duration_ms":7,
        "label":"Before upgrade","tags":["Quick Scan","working"]
    });
    store.store(id, &old).unwrap();
    let damaged = directory.path().join("scan_damaged.enc");
    std::fs::write(&damaged, b"unreadable").unwrap();
    let mut h = open_upgraded_profile(&directory, id);
    assert_eq!(h.service.snapshot().history.summaries.len(), 1);
    assert!(
        h.service
            .dispatch(AppCommand::SetKnownGood {
                session_id: Some(id.into())
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().guidance.known_good.is_some(),
        "choose legacy known good",
    );
    // Notes and known-good references first became available in 2.6.3.
    h.commit_scan();
    let session_id = h.service.snapshot().scan.session_id.clone().unwrap();
    assert!(
        h.service
            .dispatch(AppCommand::UpdateCase {
                session_id: session_id.clone(),
                note: "Upgrade check".into(),
                resolved: false
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| !h.service.snapshot().guidance.saving,
        "save new note",
    );
    h.shutdown(Duration::from_secs(2));
    let next = open_upgraded_profile(&directory, id);
    let guidance = &next.service.snapshot().guidance;
    assert_eq!(guidance.known_good.as_ref().unwrap().session_id, id);
    assert!(
        guidance
            .recent
            .iter()
            .any(|c| c.session_id == session_id && c.note == "Upgrade check")
    );
    assert_eq!(store.load::<serde_json::Value>(id).unwrap(), old);
    assert_eq!(std::fs::read(damaged).unwrap(), b"unreadable");
    next.shutdown(Duration::from_secs(2));
}

#[test]
fn the_history_list_distinguishes_empty_unreadable_and_mixed_stores() {
    use wfdiag_app::domain::history::HistoryCounts;
    let mut h = boot("unreadable_history");
    let refresh = |h: &mut support::Harness| {
        assert!(h.service.dispatch(AppCommand::ListHistory).is_accepted());
        h.pump_for("inventory", |ev| {
            matches!(ev, AppEvent::History(HistoryEvent::Listed { .. }))
        });
        let view = &h.service.snapshot().history;
        HistoryCounts {
            available: view.summaries.len(),
            unreadable: view.unreadable,
        }
    };
    let clean = refresh(&mut h);
    assert!(!clean.any() && clean.warning().is_none());
    let path = h.directory.path().join("scan_PRIVATE.enc");
    std::fs::write(&path, b"invalid").unwrap();
    let unavailable = refresh(&mut h);
    assert_eq!(
        unavailable,
        HistoryCounts {
            available: 0,
            unreadable: 1
        }
    );
    assert!(unavailable.any());
    assert!(!unavailable.warning().unwrap().contains("PRIVATE"));
    assert!(unavailable.clear_warning().contains("Unreadable · 1"));
    let _ = run_scan(&mut h);
    let mixed = refresh(&mut h);
    assert_eq!(
        mixed,
        HistoryCounts {
            available: 1,
            unreadable: 1
        }
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"invalid");
    assert!(h.service.dispatch(AppCommand::ClearHistory).is_accepted());
    h.pump_for("cleared", |ev| {
        matches!(ev, AppEvent::History(HistoryEvent::Cleared))
    });
    assert_eq!(h.service.snapshot().history.unreadable, 0);
    assert!(!path.exists());
    assert!(!refresh(&mut h).any());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn verification_runs_on_the_history_worker_and_cannot_be_superseded_by_refresh_or_clear() {
    use wfdiag_app::domain::history::VerificationState;
    let mut h = boot("history_verify");
    let (id, _) = run_scan(&mut h);
    h.pump_until(
        |h, _| {
            h.service.snapshot().guidance.current.is_some() && !h.service.snapshot().guidance.saving
        },
        "case saved",
    );
    let path = h.directory.path().join(format!("{id}.enc"));
    let original = std::fs::read(&path).unwrap();
    std::fs::write(h.directory.path().join("bad.enc"), b"broken").unwrap();
    assert!(h.service.dispatch(AppCommand::VerifyHistory).is_accepted());
    assert_eq!(
        h.service.snapshot().history.verification,
        VerificationState::Reading
    );
    for cmd in [
        AppCommand::VerifyHistory,
        AppCommand::ListHistory,
        AppCommand::ClearHistory,
        AppCommand::ReviewHistoryDeletion(Some(id.clone())),
    ] {
        assert!(!h.service.dispatch(cmd).is_accepted());
    }
    h.pump_for("verified", |ev| {
        matches!(ev, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    let view = &h.service.snapshot().history;
    assert!(!view.loading);
    assert_eq!(view.verification, VerificationState::Complete);
    assert_eq!(view.unreadable, 1);
    assert_eq!(view.summaries.len(), 1);
    assert_eq!(std::fs::read(path).unwrap(), original);
    assert!(
        !h.service
            .dispatch(AppCommand::CancelHistoryVerification)
            .is_accepted()
    );
    h.shutdown(Duration::from_secs(2));
}

#[cfg(windows)]
mod recovery {
    use super::{AppCommand, AppEvent, HistoryEvent, HistoryRequest, boot, reload, support};
    use std::fs::{File, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::Duration;
    use support::Harness;
    use wfdiag_app::{
        DispatchOutcome, EnvironmentPort, RejectReason, domain::cases::SessionRecovery,
    };
    use wfdiag_native_history::ScanStorage;

    fn edit(id: &str, note: &str) -> AppCommand {
        AppCommand::UpdateCase {
            session_id: id.into(),
            note: note.into(),
            resolved: false,
        }
    }

    fn saved(h: &mut Harness) {
        h.pump_until(
            |h, _| !h.service.snapshot().guidance.saving,
            "saved the session",
        );
        assert!(h.service.snapshot().guidance.error.is_none());
    }

    fn open_session() -> (Harness, String) {
        let mut h = boot("locked_history");
        h.commit_scan();
        let id = h.service.snapshot().scan.session_id.clone().unwrap();
        assert!(h.service.dispatch(edit(&id, "original")).is_accepted());
        saved(&mut h);
        assert!(h.service.snapshot().guidance.retained);
        (h, id)
    }

    fn lock(h: &Harness, id: &str, share: u32) -> File {
        OpenOptions::new()
            .read(true)
            .share_mode(share)
            .open(h.directory.path().join(format!("{id}.enc")))
            .unwrap()
    }

    fn fail_clear(h: &mut Harness) {
        assert!(h.service.dispatch(AppCommand::ClearHistory).is_accepted());
        h.pump_for("locked file blocked clearing", |ev| {
            matches!(
                ev,
                AppEvent::History(HistoryEvent::Failed {
                    request: HistoryRequest::Clear,
                    ..
                })
            )
        });
        assert_eq!(
            h.service.snapshot().guidance.recovery,
            SessionRecovery::Reading
        );
    }

    fn reopen(h: Harness, id: &str) -> wfdiag_native_issues::guidance::Case {
        let _ = h.service.shutdown(Duration::from_secs(2));
        *ScanStorage::new_in(h.directory.path().to_owned(), || (true, 30), Vec::new)
            .unwrap()
            .load_scan(id)
            .unwrap()
            .case
            .unwrap()
    }

    #[test]
    fn unlocking_an_unreadable_survivor_and_refreshing_restores_editing() {
        let (mut h, id) = open_session();
        let reader = lock(&h, &id, 0);
        fail_clear(&mut h);
        h.pump_until(
            |h, _| !h.service.snapshot().history.loading,
            "first listing",
        );
        assert_eq!(h.service.snapshot().history.unreadable, 1);
        assert_eq!(
            h.service.snapshot().guidance.recovery,
            SessionRecovery::NeedsRetry
        );
        assert!(!h.service.dispatch(edit(&id, "too early")).is_accepted());
        assert!(
            !h.service
                .dispatch(AppCommand::StartTargetedScan {
                    task_ids: vec!["os_info".into()]
                })
                .is_accepted()
        );
        drop(reader);
        reload(&mut h);
        let view = &h.service.snapshot().guidance;
        assert!(view.retained);
        assert_eq!(view.current.as_ref().unwrap().note, "original");
        assert!(h.service.dispatch(edit(&id, "after unlock")).is_accepted());
        saved(&mut h);
        assert_eq!(reopen(h, &id).note, "after unlock");
    }

    fn record(h: &mut Harness, capture_id: u64) {
        assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
        assert!(h.mocks.monitor.publish(wfdiag_ui_core::SystemStats {
            capture_id,
            timestamp: h.mocks.environment.now().secs,
            cpu_utilization: 82.0,
            memory_total_gb: 16.0,
            memory_utilization: 40.0,
            ..Default::default()
        }));
        h.service.drain();
        assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
        h.pump_until(
            |h, _| !h.service.snapshot().monitor.performance.checking_events,
            "recorded",
        );
        assert!(h.service.snapshot().monitor.performance.report.is_some());
        saved(h);
    }

    #[test]
    fn an_independent_recording_with_the_same_summary_cannot_replace_the_survivor() {
        let (mut h, id) = open_session();
        record(&mut h, 1);
        let original = h.service.snapshot().monitor.performance.report.clone();
        let reader = lock(&h, &id, 0);
        fail_clear(&mut h);
        h.pump_until(
            |h, _| !h.service.snapshot().history.loading,
            "unreadable record",
        );
        record(&mut h, 2);
        assert_eq!(original, h.service.snapshot().monitor.performance.report);
        assert!(!h.service.snapshot().monitor.performance.attached);
        drop(reader);
        reload(&mut h);
        assert!(!h.service.snapshot().monitor.performance.attached);
        assert!(
            h.service
                .dispatch(AppCommand::DiscardRecording)
                .is_accepted()
        );
        assert!(
            h.service
                .snapshot()
                .guidance
                .current
                .as_ref()
                .unwrap()
                .recording
                .is_some()
        );
        assert!(reopen(h, &id).recording.is_some());
    }

    #[test]
    fn discard_during_recovery_is_retryable_and_removes_the_attached_recording() {
        let (mut h, id) = open_session();
        record(&mut h, 1);
        assert!(h.service.snapshot().monitor.performance.attached);
        let reader = lock(&h, &id, 1);
        fail_clear(&mut h);
        assert!(
            !h.service
                .dispatch(AppCommand::DiscardRecording)
                .is_accepted()
        );
        assert!(h.service.snapshot().monitor.performance.report.is_some());
        h.pump_until(|h, _| !h.service.snapshot().history.loading, "survivor");
        drop(reader);
        assert!(h.service.snapshot().monitor.performance.attached);
        assert!(
            h.service
                .dispatch(AppCommand::DiscardRecording)
                .is_accepted()
        );
        saved(&mut h);
        let case = reopen(h, &id);
        assert_eq!(case.note, "original");
        assert!(case.recording.is_none());
    }

    #[test]
    fn a_failed_index_reload_requests_a_retry_instead_of_waiting_forever() {
        let (mut h, id) = open_session();
        let reader = lock(&h, &id, 1);
        let index = lock(&h, "_scan_summary_index", 0);
        fail_clear(&mut h);
        for attempt in 0..2 {
            // Keep the index locked through a second listing so any
            // parallel request for recent sessions also meets the lock.
            if attempt != 0 {
                assert!(h.service.dispatch(AppCommand::ListHistory).is_accepted());
            }
            h.pump_for("failed listing", |ev| {
                matches!(
                    ev,
                    AppEvent::History(HistoryEvent::Failed {
                        request: HistoryRequest::List,
                        ..
                    })
                )
            });
            assert_eq!(
                h.service.snapshot().guidance.recovery,
                SessionRecovery::NeedsRetry
            );
        }
        drop((reader, index));
        assert!(matches!(h.service.dispatch(AppCommand::RecheckCase),
            DispatchOutcome::Rejected(RejectReason::NotReady { detail }) if detail.contains("refresh History")));
        // A separate live recording must never be trapped by recovery of a saved one.
        assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
        assert!(
            h.service
                .dispatch(AppCommand::DiscardRecording)
                .is_accepted()
        );
        reload(&mut h);
        assert_eq!(
            h.service.snapshot().guidance.recovery,
            SessionRecovery::Idle
        );
        assert_eq!(
            h.service.snapshot().guidance.current.as_ref().unwrap().note,
            "original"
        );
        let view = &h.service.snapshot().guidance;
        assert!(view.retained && view.error.is_none(), "{:?}", view.error);
        assert!(h.service.dispatch(edit(&id, "after retry")).is_accepted());
        saved(&mut h);
        assert_eq!(reopen(h, &id).note, "after retry");
    }
}

#[test]
fn reading_a_saved_timeline_cannot_replace_an_active_scan_or_replay_a_command() {
    use wfdiag_app::domain::history::SavedTimeline;
    let mut harness = boot("timeline_open_only");
    let (saved, _) = run_scan(&mut harness);
    let (active, _) = run_scan(&mut harness);
    assert_ne!(active, saved);
    assert!(
        harness
            .service
            .dispatch(AppCommand::ListHistory)
            .is_accepted()
    );
    harness.pump_for("saved sessions", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Listed { .. }))
    });
    let stamp = harness
        .service
        .snapshot()
        .history
        .summaries
        .iter()
        .find(|s| s.id == saved)
        .unwrap()
        .timestamp;
    let mut timeline = SavedTimeline::new(saved.clone(), stamp);
    assert!(
        harness
            .service
            .dispatch(AppCommand::LoadHistoryScan {
                scan_id: saved.clone()
            })
            .is_accepted()
    );
    let batch = harness.pump_for("saved timeline", |e| {
        matches!(e, AppEvent::History(HistoryEvent::Loaded { .. }))
    });
    let record = batch
        .iter()
        .find_map(|e| match e {
            AppEvent::History(HistoryEvent::Loaded { scan }) => Some(scan.as_ref()),
            _ => None,
        })
        .unwrap();
    timeline.accept(record);
    assert!(timeline.rows.is_some() && !timeline.unavailable);
    let mut reused = SavedTimeline::new(
        saved,
        wfdiag_native_history::Timestamp::from_secs(stamp.secs + 1),
    );
    reused.accept(record);
    assert!(reused.rows.is_none() && reused.unavailable);
    let mut switched = SavedTimeline::new(active.clone(), stamp);
    switched.accept(record);
    assert!(switched.rows.is_none());
    assert!(!batch.iter().any(|e| matches!(
        e,
        AppEvent::Scan(ScanEvent::Started { .. }) | AppEvent::Action(_) | AppEvent::Export(_)
    )));
    assert_eq!(
        harness.service.snapshot().scan.session_id.as_ref(),
        Some(&active)
    );
    harness.shutdown(Duration::from_secs(2));
}
