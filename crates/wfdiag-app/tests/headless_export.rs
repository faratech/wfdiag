//! Export rendering and host identity.

mod support;

use std::time::Duration;
use support::{boot, boot_with};
use wfdiag_app::ports::mock::{MockPorts, TaskScript};
use wfdiag_app::{AppCommand, AppEvent, ExportEvent, ScanEvent, SystemEvent};
use wfdiag_native_diagnostics::ScanKind;
use wfdiag_native_export::{ExportMetadata, ExportPayload, ExportRequestKind, ReportFormat};

#[test]
fn a_committed_scan_renders_a_json_report() {
    let mut harness = boot("export_report");
    harness.commit_scan();

    assert!(
        harness
            .service
            .dispatch(AppCommand::ExportResults {
                kind: Box::new(ExportRequestKind::Report {
                    format: ReportFormat::Json,
                    include_raw: true,
                }),
            })
            .is_accepted()
    );
    let events = harness.pump_for("the rendered report", |event| {
        matches!(event, AppEvent::Export(ExportEvent::Completed { .. }))
    });
    let AppEvent::Export(ExportEvent::Completed { payload }) = events
        .iter()
        .find(|event| matches!(event, AppEvent::Export(ExportEvent::Completed { .. })))
        .expect("a payload arrived")
    else {
        unreachable!("filtered above")
    };
    let ExportPayload::Report(json) = payload.as_ref() else {
        panic!("expected a report payload, got {payload:?}")
    };
    assert!(
        json.contains("os_info"),
        "the report renders the committed evidence"
    );
    harness.shutdown(Duration::from_secs(2));
}

fn metadata() -> ExportMetadata {
    ExportMetadata {
        computer_name: "TEST-PC".into(),
        generated: "now".into(),
        local_date: "today".into(),
        os_version: "Windows".into(),
        is_admin: false,
    }
}

fn shared_report(harness: &mut support::Harness, kind: ExportRequestKind) -> String {
    assert!(
        harness
            .service
            .dispatch(AppCommand::ExportResults {
                kind: Box::new(kind)
            })
            .is_accepted()
    );
    let events = harness.pump_for("export", |e| matches!(e, AppEvent::Export(_)));
    events
        .into_iter()
        .find_map(|e| {
            if let AppEvent::Export(ExportEvent::Completed { payload }) = e {
                match *payload {
                    ExportPayload::WindowsForumPost(post) => Some(post),
                    ExportPayload::Email(email) => Some(email.clipboard_body),
                    _ => None,
                }
            } else {
                None
            }
        })
        .unwrap()
}

#[test]
fn sharing_includes_the_current_findings_without_raw_task_details() {
    let mut harness = boot("share_assessment");
    for free in [1, 90] {
        harness.mocks.executor.script(
            "logical_disk",
            TaskScript::ok(format!(
                r#"[{{"Name":"C:","FreeSpace":{free},"Size":100,"Label":"private-label"}}]"#
            )),
        );
        harness.commit_scan();
        let snapshot = harness.service.snapshot();
        let overview = snapshot.scan_overview.as_ref().unwrap();
        assert_eq!(
            overview
                .first_message(&snapshot.issues)
                .is_some_and(|text| text.contains("1.00% free")),
            free == 1,
        );
        for kind in [
            ExportRequestKind::WindowsForumPost {
                metadata: metadata(),
            },
            ExportRequestKind::Email {
                metadata: metadata(),
            },
        ] {
            let body = shared_report(&mut harness, kind);
            assert!(body.contains("3 tasks collected") && body.contains("unverified"));
            assert!(body.contains("Status: Collected"));
            assert!(!body.contains("private-label") && !body.contains("FreeSpace"));
            assert!(
                !body.contains("1.00% free"),
                "the device-local explanation must stay local"
            );
            assert_eq!(body.contains("Critical · Low Disk Space"), free == 1);
        }
    }
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_partial_scan_cannot_be_shared_and_failed_progress_is_preserved() {
    let mut harness = boot("partial_share");
    let _started = harness.mocks.executor.hold("logical_disk");
    harness
        .mocks
        .executor
        .script("os_info", TaskScript::failed("timed out"));
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: ScanKind::Quick
            })
            .is_accepted()
    );
    let events = harness.pump_until(
        |h, _| h.service.snapshot().scan.completed == 2,
        "partial scan",
    );
    let outcome = harness.service.dispatch(AppCommand::ExportResults {
        kind: Box::new(ExportRequestKind::WindowsForumPost {
            metadata: metadata(),
        }),
    });
    harness.mocks.executor.release();
    assert!(outcome.rejection().is_some());
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Scan(ScanEvent::Progress {
        task_id, status:wfdiag_ui_core::TaskProgressStatus::Failed, ..
    }) if task_id=="os_info"))
    );
    harness.pump_until(
        |h, _| h.service.snapshot().scan_overview.is_some(),
        "assessment",
    );
    let overview = harness.service.snapshot().scan_overview.as_ref().unwrap();
    assert_eq!(
        (overview.collected, overview.failed, overview.timed_out),
        (2, 0, 1)
    );
    assert_eq!(overview.retry_tasks, ["os_info"]);
    let body = shared_report(
        &mut harness,
        ExportRequestKind::WindowsForumPost {
            metadata: metadata(),
        },
    );
    assert!(body.contains("1 timed out") && body.contains("Status: Timed out"));
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn host_identity_and_architecture_are_probed_at_start() {
    let mut harness = boot("system_identity");
    // Boot waits for host identity. The separate architecture reply can
    // arrive on a later drain, even without another request.
    harness.pump_until(
        |h, _| h.service.snapshot().architecture.is_some(),
        "the startup architecture probe",
    );
    let snapshot = harness.service.snapshot();
    assert_eq!(
        snapshot
            .system_info
            .as_ref()
            .map(|info| info.computer_name.as_str()),
        Some("TEST-PC")
    );
    assert!(snapshot.is_admin());
    assert_eq!(
        snapshot
            .architecture
            .as_ref()
            .map(|arch| arch.process_architecture_name.as_str()),
        Some("x64")
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_failing_identity_probe_is_reported_without_stopping_the_service() {
    let mocks = MockPorts::new();
    mocks
        .system
        .set_info(Err("the registry is unavailable".to_string()));
    let mut harness = boot_with_failing_identity("system_failure", mocks);
    assert!(harness.service.snapshot().system_error.is_some());
    // Architecture still answered, and the service still accepts commands.
    assert!(harness.service.snapshot().architecture.is_some());
    assert!(
        harness
            .service
            .dispatch(AppCommand::RequestArchitecture)
            .is_accepted()
    );
    harness.pump_for("the architecture probe", |event| {
        matches!(event, AppEvent::System(SystemEvent::Architecture(_)))
    });
    harness.shutdown(Duration::from_secs(2));
}

/// `boot` waits for host identity, which never arrives when the probe fails,
/// so this variant waits for the failure instead.
fn boot_with_failing_identity(label: &str, mocks: MockPorts) -> support::Harness {
    let mut harness = support::start_with(label, mocks, |config| config);
    assert!(
        harness
            .service
            .dispatch(AppCommand::Start {
                startup_scan: false
            })
            .is_accepted()
    );
    // The identity failure and the architecture answer come from separate
    // worker events with no ordering between them; wait for both so a test
    // that checks the architecture right after boot cannot race it.
    harness.startup_events = harness.pump_until(
        |_, events| {
            let has = |wanted: fn(&SystemEvent) -> bool| {
                events
                    .iter()
                    .any(|event| matches!(event, AppEvent::System(system) if wanted(system)))
            };
            has(|system| matches!(system, SystemEvent::Failed { .. }))
                && has(|system| matches!(system, SystemEvent::Architecture(_)))
        },
        "the identity failure and the architecture answer",
    );
    harness
}

#[test]
fn an_elevation_request_is_forwarded_to_the_host_port() {
    let mocks = MockPorts::new();
    mocks.elevation.set_outcome(Ok(true));
    let mut harness = boot_with("elevation", mocks);
    assert!(
        harness
            .service
            .dispatch(AppCommand::RestartAsAdmin)
            .is_accepted()
    );
    let events = harness.pump_for("the elevation result", |event| {
        matches!(
            event,
            AppEvent::System(SystemEvent::ElevationAttempted { .. })
        )
    });
    assert!(events.iter().any(|event| matches!(
        event,
        AppEvent::System(SystemEvent::ElevationAttempted { restarted: true })
    )));
    assert_eq!(harness.mocks.elevation.requests(), 1);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_failed_elevation_is_not_reported_as_an_identity_failure() {
    let mocks = MockPorts::new();
    mocks.elevation.set_outcome(Err("denied by policy".into()));
    let mut harness = boot_with("elevation_failed", mocks);
    assert!(
        harness
            .service
            .dispatch(AppCommand::RestartAsAdmin)
            .is_accepted()
    );
    harness.pump_for("the elevation failure", |event| {
        matches!(event, AppEvent::System(SystemEvent::ElevationFailed { error }) if error == "denied by policy")
    });
    harness.shutdown(Duration::from_secs(2));
}
