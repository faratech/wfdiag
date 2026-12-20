//! Drive the native service, history worker and projections without a
//! renderer. All inventories, clock observations and actions are in memory.
mod support;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use support::{Harness, boot_with};
use wfdiag_app::{
    AppCommand,
    domain::{
        dashboard::{self, Topic},
        telemetry::{Cursor, History},
    },
    ports::mock::{MockPorts, ScriptedExecutor, TaskScript},
};
use wfdiag_native_diagnostics::ScanKind;
use wfdiag_native_issues::guidance::inspect::{self, Browse, Choice, Mode};

fn observed() -> MockPorts {
    let mut m = MockPorts::new();
    m.executor = ScriptedExecutor::with_tasks(&[
        "installed_programs",
        "drivers_list",
        "services",
        "power_status",
        "performance",
        "network_path",
    ]);
    m.executor.script(
        "power_status",
        TaskScript::ok(
            r#"[{"BatteryStatus":1,"EstimatedChargeRemaining":62,"EstimatedRunTime":95}]"#,
        ),
    );
    m.executor.script(
        "performance",
        TaskScript::ok(
            r#"{"cpu_performance":{"LoadPercentage":54},"memory_performance":{"UsedPercent":33}}"#,
        ),
    );
    m.executor.script(
        "services",
        TaskScript::ok(r#"[{"Name":"Sample","StartMode":"Manual","State":"Stopped"}]"#),
    );
    m.executor.script("drivers_list",TaskScript::ok(r#"[{"Name":"Graphics","DeviceID":"Unique","DeviceClass":"Display","IsSigned":true,"DriverVersion":"1"}]"#));
    m
}
fn app(id: &str, version: &str) -> Value {
    json!({"DisplayName":"Example","DisplayVersion":version,"Publisher":"Vendor",
        "Scope":"Machine","InstallationRef":inspect::opaque_id(&["Machine",id]),
        "InstallLocation":"PRIVATE-SOURCE","InventoryComplete":true})
}
fn script(v: &Value) -> TaskScript {
    TaskScript::ok(v.to_string())
}
fn scan(h: &mut Harness, cmd: AppCommand) -> String {
    assert!(h.service.dispatch(cmd).is_accepted());
    h.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            !s.scan_busy()
                && s.scan_overview.is_some()
                && s.guidance.current.is_some()
                && !s.guidance.saving
        },
        "measurements and case",
    );
    h.service
        .snapshot()
        .guidance
        .current
        .as_ref()
        .unwrap()
        .session_id
        .clone()
}
const FULL: AppCommand = AppCommand::StartScan {
    kind: ScanKind::Full,
};

#[test]
fn a_scan_marks_its_own_time_even_in_a_gap_without_supplying_a_sample() {
    let mut h = boot_with("scan_marker", observed());
    scan(&mut h, FULL);
    let mut case = (**h.service.snapshot().guidance.current.as_ref().unwrap()).clone();
    let at = case.insights.measurements.facts["performance"].at;
    let mut history = History::default();
    let mut cursor = Cursor::default();
    let sample = |timestamp, capture_id| wfdiag_ui_core::SystemStats {
        timestamp,
        capture_id,
        cpu_utilization: 24.,
        ..Default::default()
    };
    history.push_stats(&sample(at.secs - 1, 1));
    assert_eq!(dashboard::scan_marker(Some(&case), &cursor, &history), None);
    history.push_stats(&sample(at.secs + 1, 2));
    let marker = dashboard::scan_marker(Some(&case), &cursor, &history).unwrap();
    assert_eq!(marker, (cursor.window.seconds() - 1, at.secs));
    cursor.pin_moment(
        &history,
        wfdiag_app::domain::telemetry::Moment::at(marker.1),
    );
    assert!(cursor.selected(&history).is_none());
    case.insights
        .measurements
        .facts
        .get_mut("performance")
        .unwrap()
        .historical = true;
    assert_eq!(dashboard::scan_marker(Some(&case), &cursor, &history), None);
    case.insights
        .measurements
        .facts
        .get_mut("performance")
        .unwrap()
        .historical = false;
    cursor.release();
    history.push_stats(&sample(at.secs + 180, 3));
    assert_eq!(dashboard::scan_marker(Some(&case), &cursor, &history), None);
}

#[test]
fn seven_area_inspection_does_not_rescan_or_grant_access() {
    let m = observed();
    m.executor
        .script("installed_programs", script(&json!([app("a", "1")])));
    let mut h = boot_with("view_only", m);
    scan(&mut h, FULL);
    let before = h.mocks.executor.executed();
    assert!(!before.iter().any(|id| id == "network_path"));
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    assert_eq!(h.service.snapshot().guidance.health.len(), 7);
    for area in dashboard::AREAS {
        let summary = dashboard::glance(
            area,
            Some(case),
            &Cursor::default(),
            &History::default(),
            "Waiting",
        );
        assert_ne!(summary.value, "");
        for panel in case.panel_previews(area) {
            let fact = &case.insights.measurements.facts[panel.task];
            let topic = Topic::for_task(area, panel.task);
            assert!(topic.shows(area, panel.task));
            let mut state = Browse::new(panel.task);
            for point in panel.points {
                state.apply(point.choice);
                let page = state.page(&fact.dataset, None).unwrap();
                assert!(page.lines.iter().any(|line| line.selected));
            }
        }
    }
    assert_eq!(h.mocks.executor.executed(), before);
    let saved = serde_json::to_string(&case.insights).unwrap();
    assert!(!saved.contains("PRIVATE-SOURCE") && !saved.contains("InstallationRef"));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn known_good_and_recheck_versions_stay_scoped_to_the_original_machine() {
    let m = observed();
    m.executor.script(
        "installed_programs",
        script(&json!([app("a", "1"), app("b", "1")])),
    );
    let mut h = boot_with("inventory_rechecks", m);
    let id = scan(&mut h, FULL);
    assert!(
        h.service
            .dispatch(AppCommand::SetKnownGood {
                session_id: Some(id)
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| h.service.snapshot().guidance.known_good.is_some(),
        "known good",
    );
    h.mocks.environment.advance(10_000);
    h.mocks.executor.script(
        "installed_programs",
        script(&json!([app("b", "2"), app("c", "1")])),
    );
    h.mocks.executor.script("drivers_list",TaskScript::ok(r#"[{"Name":"Graphics","DeviceID":"Unique","DeviceClass":"Display","DriverVersion":"2","IsSigned":true}]"#));
    scan(&mut h, FULL);
    let g = &h.service.snapshot().guidance;
    let change = g
        .source_differences
        .iter()
        .find(|d| d.source.id == "installed_programs")
        .unwrap();
    assert_eq!(
        (
            change.delta.changed,
            change.delta.removed,
            change.delta.added
        ),
        (1, 1, 1)
    );
    let earlier = g.inspection_reference("installed_programs").unwrap();
    assert_eq!(earlier.label, "Known-good scan");
    let latest = &g.current.as_ref().unwrap().insights.measurements.facts["installed_programs"];
    let mut state = Browse::new("installed_programs");
    state.apply(Choice::SetMode(Mode::Changed));
    let page = state.page(&latest.dataset, Some(earlier.data)).unwrap();
    assert_eq!(page.count, 1);
    assert_eq!(page.lines[0].prior.unwrap().value, "1");
    assert_eq!(page.lines[0].item.value, "2");
    assert_eq!(
        g.source_differences
            .iter()
            .find(|v| v.source.id == "drivers_list")
            .unwrap()
            .delta
            .changed,
        1
    );
    for scope in [
        inspect::Scope::new("OTHER", true),
        inspect::Scope::new("TEST-PC", false),
        None,
    ] {
        let mut changed = g.clone();
        Arc::make_mut(changed.known_good.as_mut().unwrap())
            .insights
            .measurements
            .scope = scope;
        assert!(changed.inspection_reference("installed_programs").is_none());
    }
    let mut pending = g.clone();
    pending.reference_pending = true;
    assert!(pending.inspection_reference("installed_programs").is_none());
    let mut deleted = g.clone();
    deleted.known_good = None;
    deleted.reference_error = Some("Reference no longer available".into());
    assert!(deleted.inspection_reference("installed_programs").is_none());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_failed_recheck_is_historical_and_partial_inventory_cannot_imply_removal() {
    let m = observed();
    m.executor.script(
        "installed_programs",
        script(&json!([app("a", "1"), app("b", "1")])),
    );
    let mut h = boot_with("inventory_missing", m);
    scan(&mut h, FULL);
    let rerun = || AppCommand::StartTargetedScan {
        task_ids: vec!["installed_programs".into()],
    };
    h.mocks
        .executor
        .script("installed_programs", TaskScript::failed("unavailable"));
    scan(&mut h, rerun());
    let g = &h.service.snapshot().guidance;
    assert!(
        g.current.as_ref().unwrap().insights.measurements.facts["installed_programs"].historical
    );
    assert!(g.inspection_reference("installed_programs").is_none());
    let mut changed = app("a", "3");
    changed["InventoryComplete"] = json!(false);
    h.mocks
        .executor
        .script("installed_programs", script(&json!([changed])));
    scan(&mut h, rerun());
    let g = &h.service.snapshot().guidance;
    let delta = g
        .source_differences
        .iter()
        .find(|r| r.source.id == "installed_programs")
        .unwrap();
    assert_eq!(delta.delta.changed, 1);
    assert_eq!(delta.delta.removed, 0);
    assert!(!delta.delta.membership);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn unrelated_running_services_cannot_create_a_verified_automation_event() {
    use wfdiag_app::{ActionEvent, AppEvent};
    use wfdiag_native_issues::guidance::Outcome;
    let make = |mode: &str, state: &str| {
        let mut services = vec![
            json!({"Name":"BITS","State":"Stopped","StartMode":mode}),
            json!({"Name":"Other","State":state,"StartMode":"Manual"}),
        ];
        for name in ["wuauserv", "Spooler", "Themes", "AudioSrv"] {
            services.push(json!({"Name":name,"State":"Running","StartMode":"Auto"}));
        }
        TaskScript::ok(Value::Array(services).to_string())
    };
    let mut m = support::ai_mocks();
    m.executor = ScriptedExecutor::with_tasks(&["services"]);
    m.executor.script("services", make("Auto", "Stopped"));
    let mut h = support::boot_ai_with("target_report", m);
    scan(&mut h, FULL);
    h.mocks
        .executor
        .script("services", make("Manual", "Running"));
    assert!(h.service.dispatch(AppCommand::RunSafeFixes).is_accepted());
    let events = h.pump_for("completion of the recorded safe action", |event| {
        matches!(
            event,
            AppEvent::Action(ActionEvent::SafeFixesFinished { .. })
        )
    });
    assert!(events.iter().any(
        |event| matches!(event,AppEvent::Action(ActionEvent::Verified{resolved,not_rechecked,..})
        if resolved.is_empty() && not_rechecked==&["stopped_services"])
    ));
    let case = h.service.snapshot().guidance.current.as_ref().unwrap();
    let evidence = case.receipt(0).unwrap().evidence.as_ref().unwrap();
    assert_eq!(case.measured_outcome(0), Some(Outcome::Unverified));
    assert_eq!(evidence.rows[0].before.name, "BITS");
    assert_eq!(
        evidence.rows[0].after.as_ref().unwrap().value,
        "Manual · Stopped"
    );
    assert_eq!(h.mocks.ai.actions.executed(), ["start_critical_services"]);
    h.shutdown(Duration::from_secs(2));
}
