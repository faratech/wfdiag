//! A clipboard line can select read-only diagnostics only after review.
mod support;
use std::time::Duration;
use support::{Harness, boot_with};
use wfdiag_app::{
    AppCommand, AppEvent, ScanEvent, SettingsEvent,
    domain::checklist::{Action, Permission, Review},
    ports::mock::{MockPorts, ScriptedExecutor, TaskScript},
};
use wfdiag_native_diagnostics::ScanKind;
use wfdiag_native_settings::SettingsUpdate;

fn boot(label: &str) -> Harness {
    let mut ports = MockPorts::new();
    ports.system.set_info(Ok(wfdiag_native_system::SystemInfo {
        computer_name: "PRIVATE".into(),
        os_version: "Windows".into(),
        is_admin: false,
    }));
    ports.executor = ScriptedExecutor::with_tasks(&[
        "os_info",
        "defender_health",
        "boot_performance",
        "network_path",
        "performance",
        "environment",
    ]);
    ports.executor.require_admin("boot_performance");
    ports.executor.script("defender_health",TaskScript::ok(r#"{"defender":{"AMRunningMode":"Normal","RealTimeProtectionEnabled":true,"AntivirusSignatureAge":12,"QuickScanAge":3,"FullScanAge":60}}"#));
    boot_with(label, ports)
}
fn dispatch(h: &mut Harness, a: Action) -> bool {
    h.service.dispatch(AppCommand::Checklist(a)).is_accepted()
}
fn review(h: &mut Harness, text: &str) -> Review {
    assert!(dispatch(h, Action::Edit(text.into())));
    assert!(dispatch(h, Action::Review));
    h.service.snapshot().checklist.review.clone().unwrap()
}
fn finish(h: &mut Harness) -> String {
    let events = h.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            !s.scan_busy()
                && s.scan_overview.is_some()
                && s.guidance.current.is_some()
                && !s.guidance.saving
        },
        "checklist assessment",
    );
    assert!(!events.iter().any(|e| matches!(
        e,
        AppEvent::Action(_) | AppEvent::Export(_) | AppEvent::Chat(_)
    )));
    let s = h.service.snapshot();
    assert_eq!(s.scan.scan_kind, Some(ScanKind::Checklist));
    s.scan.session_id.clone().unwrap()
}
fn enable(h: &mut Harness, setting: SettingsUpdate) {
    assert!(
        h.service
            .dispatch(AppCommand::UpdateSetting(setting))
            .is_accepted()
    );
    h.pump_for("setting", |e| {
        matches!(e, AppEvent::Settings(SettingsEvent::Updated { .. }))
    });
}

#[test]
fn builder_and_paste_never_run_and_an_old_review_cannot_be_replayed() {
    let mut h = boot("checklist_edit");
    for id in ["performance", "network_path"] {
        assert!(dispatch(&mut h, Action::Toggle(id.into())));
    }
    let code = h.service.snapshot().checklist.draft().to_owned();
    assert_eq!(code, "WFDIAG/1 performance,network_path");
    assert!(dispatch(&mut h, Action::Review));
    let original = h.service.snapshot().checklist.review.clone().unwrap();
    assert_eq!(original.code(), code);
    assert!(
        !h.service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Checklist
            })
            .is_accepted()
    );
    for invalid in [
        "WFDIAG/1 environment",
        "WFDIAG/1 run_diagnostic",
        "WFDIAG/1 os_info,https://example.invalid",
        "WFDIAG/1 os_info\nwhoami",
        "WFDIAG/1 update_defender_signatures",
    ] {
        assert!(dispatch(&mut h, Action::Edit(invalid.into())));
        assert!(!dispatch(&mut h, Action::Review));
        assert!(h.service.snapshot().checklist.review.is_none());
    }
    let next = review(&mut h, &code);
    assert!(!dispatch(
        &mut h,
        original.run(Permission::IncludeOneConnectionTest)
    ));
    assert!(dispatch(&mut h, Action::Back));
    assert!(!dispatch(
        &mut h,
        next.run(Permission::IncludeOneConnectionTest)
    ));
    let before = review(&mut h, &code);
    h.service.dispatch(AppCommand::KeepNextScanPrivate(true));
    assert!(!dispatch(&mut h, before.run(Permission::LocalOnly)));
    assert_eq!(h.mocks.executor.executed().len(), 0);
    assert_eq!(h.mocks.elevation.requests(), 0);
    assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    assert_eq!(h.mocks.ai.chat.requests().len(), 0);
    h.shutdown(Duration::from_secs(2));
}
#[test]
fn local_review_overrides_general_network_access_and_never_triggers_safe_fixes() {
    let mut h = boot("checklist_local");
    h.commit_scan();
    let prior = h.service.snapshot().scan.session_id.clone().unwrap();
    let previous = h.mocks.executor.executed().len();
    enable(&mut h, SettingsUpdate::NetworkTests(true));
    enable(&mut h, SettingsUpdate::AutoFixSafeIssues(true));
    let r = review(
        &mut h,
        "WFDIAG/1 defender_health,boot_performance,logical_disk,network_path",
    );
    let rows = r.descriptions().join("\n");
    assert!(rows.contains("requires administrator") && rows.contains("unavailable on this PC"));
    let disclosure = r.network_disclosure().unwrap();
    for expected in [
        "gateway",
        "1.1.1.1:443",
        "8.8.8.8:443",
        "www.msftconnecttest.com",
    ] {
        assert!(disclosure.contains(expected));
    }
    assert!(dispatch(&mut h, r.run(Permission::LocalOnly)));
    let current = finish(&mut h);
    assert_ne!(prior, current);
    h.pump_briefly();
    let s = h.service.snapshot();
    assert!(
        s.issues
            .iter()
            .any(|issue| issue.id == "defender_definitions_stale"
                && issue.status == wfdiag_native_issues::IssueStatus::Detected)
    );
    assert_eq!(s.scan.task_ids, ["defender_health"]);
    assert_eq!(
        s.scan.skipped_ids,
        ["boot_performance", "logical_disk", "network_path"]
    );
    let overview = s.scan_overview.as_deref().unwrap();
    assert_eq!(overview.skipped, 3);
    assert!(!overview.retry_tasks.iter().any(|id| id == "network_path"));
    assert!(
        !overview
            .additional_tasks
            .iter()
            .any(|id| id == "network_path")
    );
    assert_eq!(s.scan.results.len(), 1);
    assert_eq!(
        &h.mocks.executor.executed()[previous..],
        ["defender_health"]
    );
    assert_eq!(h.mocks.elevation.requests(), 0);
    assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    assert!(s.settings.auto_fix_safe_issues && s.settings.network_tests_enabled);
    assert!(!dispatch(
        &mut h,
        r.run(Permission::IncludeOneConnectionTest)
    ));
    assert!(
        h.service
            .dispatch(AppCommand::ResumeCase {
                session_id: current
            })
            .is_accepted()
    );
    let s = h.service.snapshot();
    assert!(!s.scan_busy());
    assert_eq!(
        s.checklist.review.as_ref().unwrap().code(),
        "WFDIAG/1 defender_health"
    );
    assert_eq!(h.mocks.ai.actions.executed().len(), 0);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn explicit_connection_consent_is_used_once_and_a_recheck_does_not_repeat_it() {
    let mut h = boot("checklist_network");
    assert!(
        h.service
            .dispatch(AppCommand::KeepNextScanPrivate(true))
            .is_accepted()
    );
    let r = review(&mut h, "WFDIAG/1 performance,network_path");
    assert!(r.storage_notice().contains("stay out of History"));
    assert!(dispatch(
        &mut h,
        r.run(Permission::IncludeOneConnectionTest)
    ));
    let id = finish(&mut h);
    assert!(!h.service.snapshot().settings.network_tests_enabled);
    assert!(!h.service.snapshot().guidance.retained);
    assert_eq!(
        h.service.snapshot().scan.task_ids,
        ["performance", "network_path"]
    );
    assert!(!dispatch(
        &mut h,
        r.run(Permission::IncludeOneConnectionTest)
    ));
    enable(&mut h, SettingsUpdate::NetworkTests(true));
    assert!(h.service.dispatch(AppCommand::RecheckCase).is_accepted());
    h.pump_for("local recheck only", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::TargetedCommitted { .. }))
    });
    h.pump_briefly();
    let calls = h.mocks.executor.executed();
    assert_eq!(calls.iter().filter(|id| *id == "network_path").count(), 1);
    assert_eq!(calls.iter().filter(|id| *id == "performance").count(), 2);
    assert_eq!(h.service.snapshot().scan.session_id.as_ref(), Some(&id));
    assert!(h.service.snapshot().scan.private);
    assert!(!h.directory.path().join(format!("{id}.enc")).exists());
    assert!(h.service.snapshot().monitor.dropout.review.is_none());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_checklist_with_no_runnable_selection_never_expands_to_a_full_scan() {
    let mut h = boot("checklist_empty");
    let r = review(&mut h, "WFDIAG/1 boot_performance,network_path");
    assert!(!r.has_local());
    assert!(!dispatch(&mut h, r.run(Permission::LocalOnly)));
    let r = review(&mut h, "WFDIAG/1 logical_disk");
    assert!(!dispatch(
        &mut h,
        r.run(Permission::IncludeOneConnectionTest)
    ));
    assert_eq!(h.mocks.executor.executed().len(), 0);
    let r = review(&mut h, "WFDIAG/1 performance,os_info");
    h.mocks.executor.remove_task("performance");
    assert!(dispatch(&mut h, r.run(Permission::LocalOnly)));
    h.pump_for("refuse a changed catalog", |e| {
        matches!(e, AppEvent::Scan(ScanEvent::StartFailed { .. }))
    });
    assert_eq!(h.mocks.executor.executed().len(), 0);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_reviewed_list_cannot_silently_add_a_temp_folder_check() {
    use wfdiag_native_issues::IssueStatus;
    let mut h = boot("checklist_scope");
    h.mocks.environment.set_temp_file_count(Some(501));
    let temp = |h: &Harness| {
        h.service
            .snapshot()
            .issues
            .iter()
            .find(|r| r.id == "temp_files")
            .unwrap()
            .status
    };
    // A regular scan collects this source. The reviewed scan must not
    // inherit or resample it, even after a refresh or overlay recheck.
    h.commit_scan();
    assert_eq!(temp(&h), IssueStatus::Detected);
    let r = review(&mut h, "WFDIAG/1 os_info");
    assert!(dispatch(&mut h, r.run(Permission::LocalOnly)));
    finish(&mut h);
    assert_eq!(temp(&h), IssueStatus::Unknown);
    h.mocks.environment.set_temp_file_count(Some(1));
    for action in [AppCommand::RefreshIssues, AppCommand::RecheckCase] {
        assert!(h.service.dispatch(action).is_accepted());
        h.pump_for("new projection", |e| {
            matches!(e, AppEvent::Issues(wfdiag_app::IssuesEvent::Updated { .. }))
        });
        assert_eq!(temp(&h), IssueStatus::Unknown);
    }
    h.commit_scan();
    assert_eq!(temp(&h), IssueStatus::Ok);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn resuming_a_checklist_session_carries_its_notes_forward() {
    let mut h = boot("checklist_resume");
    let r = review(&mut h, "WFDIAG/1 os_info,defender_health");
    assert!(dispatch(&mut h, r.run(Permission::LocalOnly)));
    let id = finish(&mut h);
    let settled = |h: &support::Harness| {
        let view = &h.service.snapshot().guidance;
        view.retained && !view.saving
    };
    h.pump_until(|h, _| settled(h), "the saved session");
    assert!(
        h.service
            .dispatch(AppCommand::UpdateCase {
                session_id: id.clone(),
                note: "Restarted the router".into(),
                resolved: false,
            })
            .is_accepted()
    );
    h.pump_until(|h, _| settled(h), "the saved note");
    assert!(
        h.service
            .dispatch(AppCommand::ResumeCase {
                session_id: id.clone()
            })
            .is_accepted()
    );
    let again = h.service.snapshot().checklist.review.clone().unwrap();
    assert!(dispatch(&mut h, again.run(Permission::LocalOnly)));
    let next = finish(&mut h);
    assert_ne!(id, next);
    let case = h.service.snapshot().guidance.current.clone().unwrap();
    assert_eq!(case.note, "Restarted the router");
    h.shutdown(Duration::from_secs(2));
}
