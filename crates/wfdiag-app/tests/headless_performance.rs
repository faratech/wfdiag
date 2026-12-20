//! Recording and pressure warnings use mock telemetry and local event fixtures.
mod support;

use std::time::Duration;
use support::{Harness, boot, boot_with};
use wfdiag_app::{
    AppCommand, AppEvent, MonitorEvent, SettingsEvent,
    ports::{
        EnvironmentPort,
        mock::{MockPorts, ScriptedExecutor, TaskScript},
    },
};
use wfdiag_native_settings::SettingsUpdate;
use wfdiag_ui_core::{ProcessStats, SystemStats};

fn publish(h: &mut Harness, cpu: f32) -> Vec<AppEvent> {
    let sample = SystemStats {
        timestamp: h.mocks.environment.now().secs,
        cpu_utilization: cpu,
        memory_total_gb: 16.0,
        memory_utilization: 62.0,
        storage_used_percent: 99.8,
        disk_busy_percent: Some(15.0),
        disk_latency_ms: Some(1.7),
        network_upload_kb: 5.0,
        network_download_kb: 7.0,
        top_processes: vec![ProcessStats {
            pid: 10,
            name: r"C:\Users\private\app.exe".into(),
            cpu_percent: cpu,
            memory_percent: 66.0,
            memory_mb: 123.0,
            gpu_percent: 0.0,
            npu_percent: 0.0,
            status: String::new(),
        }],
        ..SystemStats::default()
    };
    assert!(h.mocks.monitor.publish(sample));
    let events = h.service.drain();
    h.mocks.environment.advance(1000);
    events
}

#[test]
fn recording_captures_marks_links_nearby_hangs_and_releases_process_demand() {
    let mut mocks = MockPorts::new();
    mocks.executor = ScriptedExecutor::with_tasks(&["os_info", "event_logs"]);
    let start = mocks.environment.now().secs;
    mocks.executor.script("event_logs",TaskScript::ok(serde_json::json!([
        {"LogFile":"Application","SourceName":"Application Hang","EventCode":1002,"TimeGenerated":start+2,"EventData":{"AppName":"Nearby"}},
        {"LogFile":"Application","SourceName":"Application Error","EventCode":1000,"TimeGenerated":start-100,"EventData":{"AppName":"Earlier"}}
    ]).to_string()));
    let mut h = boot_with("record", mocks);
    h.commit_scan();
    let scan = h.service.snapshot().scan.clone();
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    assert!(h.mocks.monitor.control().is_recording());
    assert!(!h.service.dispatch(AppCommand::StartRecording).is_accepted());
    h.service
        .dispatch(AppCommand::SetMonitorDemand { active: false });
    assert!(!h.mocks.monitor.control().is_paused());
    for _ in 0..3 {
        publish(&mut h, 99.0);
    }
    assert!(h.service.dispatch(AppCommand::MarkSlowdown).is_accepted());
    assert!(!h.service.dispatch(AppCommand::MarkSlowdown).is_accepted());
    for _ in 0..4 {
        publish(&mut h, 94.0);
    }
    assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
    h.pump_for("event correlation", |e| {
        matches!(e, AppEvent::Monitor(MonitorEvent::RecordingFinished))
    });
    assert!(!h.mocks.monitor.control().is_recording());
    assert!(h.mocks.monitor.control().is_paused());
    let s = h.service.snapshot();
    assert_eq!(s.scan, scan);
    let view = &s.monitor.performance;
    assert!(view.attached);
    assert_eq!(view.samples, 7);
    let report = view.report.as_ref().unwrap();
    assert_eq!(view.mark_times.len(), 1);
    assert_eq!(view.mark_times, report.marks);
    for item in [
        "CPU pressure",
        "app.exe",
        "GPU unavailable",
        "12 KiB/s",
        "1.7 ms/transfer",
        "Marked",
    ] {
        assert!(report.summary.contains(item), "{item} missing");
    }
    assert!(!report.summary.contains("private"));
    assert_eq!(report.app_leads.len(), 1);
    let lead = &report.app_leads[0];
    assert_eq!(lead.image, "app.exe");
    assert!(lead.cpu && lead.memory && !lead.gpu);
    assert_eq!(lead.at, report.marks[0]);
    assert_eq!(report.nearby.len(), 1);
    assert_eq!(report.nearby[0].detail, "Nearby");
    assert!(
        s.guidance
            .timeline
            .iter()
            .any(|item| item.title == "Slowdown marked")
    );
    h.service.dispatch(AppCommand::DiscardRecording);
    assert!(
        h.service
            .snapshot()
            .guidance
            .current
            .as_ref()
            .unwrap()
            .recording
            .is_none()
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn record_is_bounded_and_pauses_do_not_count_stale_samples() {
    let mut h = boot("timeout");
    h.service
        .dispatch(AppCommand::SetMonitorPaused { paused: true });
    assert!(!h.service.dispatch(AppCommand::StartRecording).is_accepted());
    h.service
        .dispatch(AppCommand::SetMonitorPaused { paused: false });
    h.service.dispatch(AppCommand::StartRecording);
    h.service
        .dispatch(AppCommand::WindowVisibility { visible: false });
    publish(&mut h, 100.0);
    assert_eq!(h.service.snapshot().monitor.performance.samples, 0);
    h.service
        .dispatch(AppCommand::WindowVisibility { visible: true });
    for _ in 0..125 {
        publish(&mut h, 21.0);
    }
    let view = &h.service.snapshot().monitor.performance;
    assert_eq!(view.samples, 120);
    assert!(!view.recording);
    assert!(!h.mocks.monitor.control().is_recording());
    assert!(
        view.report
            .as_ref()
            .unwrap()
            .summary
            .contains("No sustained resource pressure")
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn pressure_is_opt_in_debounced_and_respects_visibility_and_cooldown() {
    let mut h = boot("pressure");
    let high = |h: &mut Harness| {
        publish(h, 95.0)
            .iter()
            .any(|e| matches!(e, AppEvent::Monitor(MonitorEvent::Pressure(_))))
    };
    for _ in 0..20 {
        assert!(!high(&mut h));
    }
    assert!(
        h.service
            .dispatch(AppCommand::UpdateSetting(
                SettingsUpdate::ProactiveMonitoring(true)
            ))
            .is_accepted()
    );
    h.pump_for("opt in", |e| {
        matches!(e, AppEvent::Settings(SettingsEvent::Updated { .. }))
    });
    h.service
        .dispatch(AppCommand::SetMonitorDemand { active: false });
    assert!(!h.mocks.monitor.control().is_paused());
    for _ in 0..14 {
        assert!(!high(&mut h));
    }
    h.service
        .dispatch(AppCommand::WindowVisibility { visible: false });
    assert!(h.mocks.monitor.control().is_paused());
    assert!(!high(&mut h));
    h.service
        .dispatch(AppCommand::WindowVisibility { visible: true });
    for _ in 0..14 {
        assert!(!high(&mut h));
    }
    assert!(high(&mut h));
    publish(&mut h, 20.0);
    for _ in 0..16 {
        assert!(!high(&mut h));
    }
    h.mocks.environment.advance(610_000);
    for _ in 0..14 {
        assert!(!high(&mut h));
    }
    assert!(high(&mut h));
    h.service.dispatch(AppCommand::UpdateSetting(
        SettingsUpdate::ProactiveMonitoring(false),
    ));
    h.pump_for("opt out", |e| {
        matches!(e, AppEvent::Settings(SettingsEvent::Updated { .. }))
    });
    assert!(h.service.snapshot().monitor.performance.pressure.is_none());
    assert!(h.mocks.monitor.control().is_paused());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn late_mark_catches_a_spike_and_the_gap_breaks_the_streak() {
    let mut h = boot("window");
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    for _ in 0..10 {
        publish(&mut h, 10.0);
    }
    // t=10 is the unique peak. The mark will come at t=20.
    for value in [99.0, 97.0, 97.0] {
        publish(&mut h, value);
    }
    h.mocks.environment.advance(3000);
    for _ in 0..3 {
        publish(&mut h, 98.0);
    }
    publish(&mut h, 10.0);
    assert!(h.service.dispatch(AppCommand::MarkSlowdown).is_accepted());
    for _ in 0..12 {
        publish(&mut h, 20.0);
    }
    h.service.dispatch(AppCommand::StopRecording);
    let note = h
        .service
        .snapshot()
        .monitor
        .performance
        .report
        .as_ref()
        .unwrap();
    let text = note.mark_detail(0).unwrap();
    assert!(text.contains("peak 99.0% (-10 s)"), "{text}");
    assert!(
        text.contains("Sampling gap") && text.contains("rest 10.9%"),
        "{text}"
    );
    assert!(text.contains("GPU unavailable"));
    assert!(!text.contains("private"));
    assert!(note.mark_detail(1).is_none());
    let pressure = note.pressure.as_ref().unwrap();
    assert_eq!(pressure.longest[0], 3);
    assert_eq!(pressure.observed[3], 0);
    assert_eq!(pressure.observed[0], 29);
    assert!(note.summary.contains("No sustained resource pressure"));
    assert!(
        !serde_json::to_string(note.as_ref())
            .unwrap()
            .contains("top_processes")
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn live_and_recorded_cpu_pressure_agree_across_sampling_gaps() {
    for (extra_ms, longest) in [(0, 15), (1000, 1), (3000, 1)] {
        let mut h = boot("pressure_intervals");
        assert!(
            h.service
                .dispatch(AppCommand::UpdateSetting(
                    SettingsUpdate::ProactiveMonitoring(true)
                ))
                .is_accepted()
        );
        h.pump_for("opt in", |e| {
            matches!(e, AppEvent::Settings(SettingsEvent::Updated { .. }))
        });
        assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
        let mut alerts = 0;
        for i in 0..15 {
            if i > 0 {
                // publish already advances the clock by one second.
                h.mocks.environment.advance(extra_ms);
            }
            alerts += publish(&mut h, 90.0)
                .iter()
                .filter(|e| matches!(e, AppEvent::Monitor(MonitorEvent::Pressure(_))))
                .count();
        }
        assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
        let view = &h.service.snapshot().monitor.performance;
        let report = view.report.as_ref().unwrap();
        let pressure = report.pressure.as_ref().unwrap();
        let uninterrupted = extra_ms == 0;
        assert_eq!(pressure.observed[0], 15);
        assert_eq!(pressure.longest[0], longest);
        assert_eq!(alerts, usize::from(uninterrupted));
        assert_eq!(view.pressure.is_some(), uninterrupted);
        assert_eq!(
            report.summary.contains("CPU pressure lasted 15"),
            uninterrupted
        );
        assert_eq!(report.summary.contains("Sampling gap"), !uninterrupted);
        h.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn unusable_samples_cannot_extend_a_pressure_alert() {
    let mut h = boot("pressure_missing");
    assert!(
        h.service
            .dispatch(AppCommand::UpdateSetting(
                SettingsUpdate::ProactiveMonitoring(true)
            ))
            .is_accepted()
    );
    h.pump_for("opt in", |e| {
        matches!(e, AppEvent::Settings(SettingsEvent::Updated { .. }))
    });
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    for _ in 0..14 {
        publish(&mut h, 99.0);
    }
    let invalid = SystemStats {
        timestamp: h.mocks.environment.now().secs,
        cpu_utilization: 99.0,
        memory_utilization: f32::NAN,
        memory_total_gb: 16.0,
        ..SystemStats::default()
    };
    assert!(h.mocks.monitor.publish(invalid));
    assert!(
        !h.service
            .drain()
            .iter()
            .any(|e| matches!(e, AppEvent::Monitor(MonitorEvent::Pressure(_))))
    );
    h.mocks.environment.advance(1000);
    publish(&mut h, 99.0);
    assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
    let view = &h.service.snapshot().monitor.performance;
    assert!(view.pressure.is_none());
    assert_eq!(view.samples, 15);
    assert_eq!(
        view.report
            .as_ref()
            .unwrap()
            .pressure
            .as_ref()
            .unwrap()
            .longest[0],
        14
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn an_empty_recording_cannot_replace_a_useful_session_summary() {
    let mut h = boot("empty_recording");
    h.commit_scan();
    h.pump_until(
        |h, _| {
            h.service.snapshot().guidance.current.is_some() && !h.service.snapshot().guidance.saving
        },
        "case",
    );
    let linked = |h: &Harness| {
        h.service
            .snapshot()
            .guidance
            .current
            .as_ref()
            .unwrap()
            .recording
            .clone()
    };
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    for _ in 0..8 {
        publish(&mut h, 99.0);
    }
    assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
    h.pump_until(
        |h, _| {
            let snapshot = h.service.snapshot();
            snapshot.monitor.performance.attached && !snapshot.guidance.saving
        },
        "saved a usable report",
    );
    let prior = linked(&h);
    assert!(prior.as_ref().unwrap().summary.contains("CPU pressure"));

    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
    let view = &h.service.snapshot().monitor.performance;
    assert_eq!(view.samples, 0);
    assert!(!view.attached);
    assert!(
        view.report
            .as_ref()
            .unwrap()
            .summary
            .contains("No usable samples")
    );
    assert!(
        !h.service
            .dispatch(AppCommand::AttachRecording)
            .is_accepted()
    );
    assert_eq!(linked(&h), prior);
    assert!(
        h.service
            .dispatch(AppCommand::DiscardRecording)
            .is_accepted()
    );
    assert_eq!(linked(&h), prior);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn minimized_capture_is_a_single_visible_tray_choice_and_respects_interruptions() {
    use wfdiag_app::domain::performance::{
        MinimizedRecording as Permission, MonitorWindow as Window, TrayRecordingAction as Action,
    };
    let mut h = boot("minimized_recording");
    let present = |window, tray_controls| AppCommand::MonitorPresentation {
        window,
        tray_controls,
    };
    let tray = |action| AppCommand::TrayRecording(action);
    assert!(
        !h.service
            .dispatch(AppCommand::StartMinimizedRecording)
            .is_accepted()
    );
    h.service.dispatch(present(Window::Visible, true));
    assert!(
        h.service
            .dispatch(AppCommand::StartMinimizedRecording)
            .is_accepted()
    );
    h.service.dispatch(present(Window::Minimized, true));
    assert!(!h.mocks.monitor.control().is_paused());
    publish(&mut h, 99.);
    assert_eq!(h.service.snapshot().monitor.performance.samples, 1);
    assert!(h.service.dispatch(tray(Action::Mark)).is_accepted());
    h.service
        .dispatch(AppCommand::SetMonitorPaused { paused: true });
    assert!(h.mocks.monitor.control().is_paused());
    h.service
        .dispatch(AppCommand::SetMonitorPaused { paused: false });
    h.service.dispatch(present(Window::Inactive, true));
    assert!(h.mocks.monitor.control().is_paused());
    assert!(!h.service.dispatch(tray(Action::Mark)).is_accepted());
    h.mocks.environment.advance(8_000);
    h.service.dispatch(present(Window::Minimized, true));
    publish(&mut h, 41.);
    assert!(h.service.dispatch(tray(Action::Stop)).is_accepted());
    assert!(!h.mocks.monitor.control().is_recording());
    assert!(h.mocks.monitor.control().is_paused());
    assert!(!h.service.dispatch(tray(Action::Discard)).is_accepted());
    let view = &h.service.snapshot().monitor.performance;
    assert!(
        view.report
            .as_ref()
            .unwrap()
            .summary
            .contains("Sampling gap")
    );
    assert_eq!(view.minimized, Permission::Available);
    h.service.dispatch(present(Window::Visible, true));
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    h.service.dispatch(present(Window::Minimized, true));
    assert!(h.mocks.monitor.control().is_paused());
    assert!(h.service.dispatch(tray(Action::Discard)).is_accepted());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn lost_tray_revokes_capture_and_a_sleep_cannot_extend_the_deadline() {
    use wfdiag_app::domain::performance::{
        MinimizedRecording as Permission, MonitorWindow as Window,
    };
    let mut h = boot("record_deadline");
    let present = |window, tray_controls| AppCommand::MonitorPresentation {
        window,
        tray_controls,
    };
    assert_eq!(Window::from_visibility(true, true, true), Window::Inactive);
    assert_eq!(
        Window::from_visibility(false, true, false),
        Window::Inactive
    );
    h.service.dispatch(present(Window::Visible, true));
    assert!(
        h.service
            .dispatch(AppCommand::StartMinimizedRecording)
            .is_accepted()
    );
    h.service.dispatch(present(Window::Minimized, false));
    assert!(h.mocks.monitor.control().is_paused());
    h.service.dispatch(present(Window::Minimized, true));
    assert_eq!(
        h.service.snapshot().monitor.performance.minimized,
        Permission::Available
    );
    assert!(h.mocks.monitor.control().is_paused());
    h.service.dispatch(present(Window::Inactive, true));
    h.mocks.environment.advance(125_000);
    h.service.dispatch(present(Window::Visible, true));
    assert!(!h.service.snapshot().monitor.performance.recording);
    assert!(!h.mocks.monitor.control().is_recording());
    assert!(
        h.service
            .dispatch(AppCommand::StartMinimizedRecording)
            .is_accepted()
    );
    h.service.dispatch(AppCommand::Shutdown);
    assert!(!h.mocks.monitor.control().is_recording());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn successful_but_incomplete_log_lookups_cannot_claim_a_quiet_recording() {
    let mut mocks = MockPorts::new();
    mocks.executor = ScriptedExecutor::with_tasks(&["event_logs", "event_codes_critical"]);
    mocks
        .executor
        .script("event_logs", TaskScript::failed("Access denied"));
    mocks.executor.script(
        "event_codes_critical",
        TaskScript::ok(r#"{"events":[],"incomplete_sources":["disk"]}"#),
    );
    let mut h = boot_with("gaps_in_logs", mocks);
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    publish(&mut h, 15.0);
    assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
    h.pump_for("partial lookup", |e| {
        matches!(e, AppEvent::Monitor(MonitorEvent::RecordingFinished))
    });
    let text = &h
        .service
        .snapshot()
        .monitor
        .performance
        .report
        .as_ref()
        .unwrap()
        .summary;
    assert!(!text.contains("No nearby incidents"), "{text}");
    assert!(text.contains("incomplete") || text.contains("unavailable"));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn an_event_logged_after_stop_does_not_make_the_lookup_incomplete() {
    let mut mocks = MockPorts::new();
    mocks.executor = ScriptedExecutor::with_tasks(&["event_logs", "event_codes_critical"]);
    mocks
        .executor
        .script("event_codes_critical", TaskScript::ok(r#"{"events":[]}"#));
    let mut h = boot_with("event_after_stop", mocks);
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    publish(&mut h, 15.0);
    // An application error logged 3 s after the recording stops, before
    // the log lookup reads it.
    let stop = h.mocks.environment.now();
    let late = wfdiag_native_issues::Timestamp::from_secs(stop.secs + 3).to_iso_string();
    h.mocks.executor.script(
        "event_logs",
        TaskScript::ok(
            serde_json::json!([{
                "LogFile": "Application", "TimeGenerated": late, "Type": "Error",
                "SourceName": "Application Error", "EventCode": 1000
            }])
            .to_string(),
        ),
    );
    let started = h.mocks.executor.hold("event_logs");
    assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
    h.pump_until(|_, _| started.try_recv().is_ok(), "the log lookup");
    h.mocks.environment.advance(10_000);
    h.mocks.executor.release();
    h.pump_for("the lookup", |e| {
        matches!(e, AppEvent::Monitor(MonitorEvent::RecordingFinished))
    });
    let text = &h
        .service
        .snapshot()
        .monitor
        .performance
        .report
        .as_ref()
        .unwrap()
        .summary;
    assert!(!text.contains("incomplete"), "{text}");
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_late_burst_cannot_push_events_away_from_their_own_slowdown_mark() {
    let mut mocks = MockPorts::new();
    mocks.executor = ScriptedExecutor::with_tasks(&["event_logs"]);
    let start = mocks.environment.now().secs;
    let row = |t: i64, name: &str| serde_json::json!({"LogFile":"Application","SourceName":"Application Hang","EventCode":1002,"TimeGenerated":start+t,"EventData":{"AppName":name}});
    let mut events = vec![
        row(1, "first.exe"),
        row(70, "second.exe"),
        row(69, "before.exe"),
        row(71, "after.exe"),
    ];
    for i in 1..=12 {
        events.push(row(71 + i, &format!("later{i}.exe")));
    }
    mocks.executor.script(
        "event_logs",
        TaskScript::ok(serde_json::Value::Array(events).to_string()),
    );
    let mut h = boot_with("near_marks", mocks);
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    publish(&mut h, 10.);
    assert!(h.service.dispatch(AppCommand::MarkSlowdown).is_accepted());
    h.mocks.environment.advance(69_000);
    assert!(h.service.dispatch(AppCommand::MarkSlowdown).is_accepted());
    h.mocks.environment.advance(20_000);
    assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
    h.pump_for("event lookup", |e| {
        matches!(e, AppEvent::Monitor(MonitorEvent::RecordingFinished))
    });
    let clip = h
        .service
        .snapshot()
        .monitor
        .performance
        .report
        .as_ref()
        .unwrap();
    let first = clip.mark_detail(0).unwrap();
    assert!(first.contains("first.exe"), "{first}");
    let second = clip.mark_detail(1).unwrap();
    assert!(!second.contains("first.exe"));
    for name in ["second.exe", "before.exe", "after.exe"] {
        assert!(second.contains(name), "{second}");
    }
    assert!(second.matches("Nearby ·").count() <= 8);
    assert!(clip.nearby.len() <= 16);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn discard_after_resuming_removes_the_matching_recording_from_the_active_session() {
    let mut h = boot("resume_discard");
    h.commit_scan();
    let original = h.service.snapshot().scan.session_id.clone().unwrap();
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    publish(&mut h, 60.);
    assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
    h.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            s.monitor.performance.attached && !s.guidance.saving
        },
        "initial recording",
    );
    h.commit_scan();
    assert!(!h.service.snapshot().monitor.performance.attached);
    assert!(
        h.service
            .dispatch(AppCommand::ResumeCase {
                session_id: original.clone()
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            s.scan_overview.is_some() && !s.scan_busy() && s.guidance.retained && !s.guidance.saving
        },
        "resumed case",
    );
    let s = h.service.snapshot();
    let resumed = s.guidance.current.as_ref().unwrap().session_id.clone();
    assert_ne!(original, resumed);
    assert_eq!(
        s.guidance.current.as_ref().unwrap().recording.as_ref(),
        s.monitor.performance.report.as_deref()
    );
    let linked = s.monitor.performance.attached;
    assert!(
        h.service
            .dispatch(AppCommand::DiscardRecording)
            .is_accepted()
    );
    h.pump_until(
        |h, _| !h.service.snapshot().guidance.saving,
        "discarded report",
    );
    let s = h.service.snapshot();
    assert!(s.guidance.current.as_ref().unwrap().recording.is_none());
    assert!(linked);
    assert!(s.monitor.performance.report.is_none());
    assert!(
        s.guidance
            .recent
            .iter()
            .any(|c| c.session_id == original && c.recording.is_some())
    );
    let directory = h.directory.path().to_owned();
    let _ = h.service.shutdown(Duration::from_secs(2));
    let storage =
        wfdiag_native_history::ScanStorage::new_in(directory, || (true, 30), Vec::new).unwrap();
    assert!(
        storage
            .load_scan(&resumed)
            .unwrap()
            .case
            .unwrap()
            .recording
            .is_none()
    );
    assert!(
        storage
            .load_scan(&original)
            .unwrap()
            .case
            .unwrap()
            .recording
            .is_some()
    );
}

#[test]
fn discarding_during_a_private_scan_still_removes_the_saved_recording() {
    let mut h = boot("private_discard");
    h.commit_scan();
    let saved = h.service.snapshot().scan.session_id.clone().unwrap();
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    publish(&mut h, 60.);
    assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
    h.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            s.monitor.performance.attached && !s.guidance.saving
        },
        "attached recording",
    );
    // The next scan is private; the saved case is still the current one
    // while that scan collects.
    assert!(
        h.service
            .dispatch(AppCommand::KeepNextScanPrivate(true))
            .is_accepted()
    );
    let started = h.mocks.executor.hold("os_info");
    assert!(
        h.service
            .dispatch(AppCommand::StartScan {
                kind: wfdiag_native_diagnostics::ScanKind::Quick,
            })
            .is_accepted()
    );
    h.pump_until(|_, _| started.try_recv().is_ok(), "the private scan");
    assert!(
        h.service
            .dispatch(AppCommand::DiscardRecording)
            .is_accepted()
    );
    // The private scan's commit resets the saving flag, and shutdown does not
    // wait for the History worker. Let the discard reach the saved session
    // before the scan may finish, so the read below sees it.
    h.pump_until(
        |h, _| !h.service.snapshot().guidance.saving,
        "the discard to be saved",
    );
    assert_eq!(h.service.snapshot().guidance.error, None);
    h.mocks.executor.release();
    h.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            s.scan_overview.is_some() && !s.scan_busy() && !s.guidance.saving
        },
        "the private scan to finish",
    );
    let directory = h.directory.path().to_owned();
    let _ = h.service.shutdown(Duration::from_secs(2));
    let storage =
        wfdiag_native_history::ScanStorage::new_in(directory, || (true, 30), Vec::new).unwrap();
    assert!(
        storage
            .load_scan(&saved)
            .unwrap()
            .case
            .unwrap()
            .recording
            .is_none(),
        "a discarded recording must not come back from History"
    );
}

#[derive(Clone, Copy, PartialEq)]
enum Exit {
    /// The host asked for an orderly shutdown.
    Shutdown,
    /// The host's window closed and it let the service go.
    Dropped,
    /// Windows is ending the session: only the flush handle can run.
    SessionEnd,
}

/// The user discards the recording and the app ends at once.
fn discard_then_exit(name: &str, exit: Exit) {
    let mut h = boot(name);
    h.commit_scan();
    let saved = h.service.snapshot().scan.session_id.clone().unwrap();
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    publish(&mut h, 60.);
    assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
    h.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            s.monitor.performance.attached && !s.guidance.saving
        },
        "attached recording",
    );
    let directory = h.directory.path().to_owned();
    let open = || {
        wfdiag_native_history::ScanStorage::new_in(directory.clone(), || (true, 30), Vec::new)
            .unwrap()
    };
    assert!(
        open()
            .load_scan(&saved)
            .unwrap()
            .case
            .unwrap()
            .recording
            .is_some()
    );
    // Nothing pumps the service again, so only its teardown can let the
    // write finish.
    assert!(
        h.service
            .dispatch(AppCommand::DiscardRecording)
            .is_accepted()
    );
    // Keep the History folder until the record has been read back.
    let support::Harness {
        service,
        directory: _folder,
        ..
    } = h;
    let _still_running = match exit {
        Exit::Shutdown => {
            let report = service.shutdown(Duration::from_secs(10));
            assert!(report.is_clean(), "{report:?}");
            None
        }
        Exit::Dropped => {
            drop(service);
            None
        }
        Exit::SessionEnd => {
            // Taken at start-up by the host; the service itself is not asked.
            let flush = service.exit_flush();
            assert!(flush.run(Duration::from_secs(10)));
            // It may be asked again, from any copy of the handle.
            assert!(flush.clone().run(Duration::from_secs(10)));
            Some(service)
        }
    };
    assert!(
        open()
            .load_scan(&saved)
            .unwrap()
            .case
            .unwrap()
            .recording
            .is_none(),
        "the process may end when teardown returns, so the discard must already be saved"
    );
}

#[test]
fn a_discard_made_just_before_exit_is_saved_before_shutdown_returns() {
    discard_then_exit("discard_then_exit", Exit::Shutdown);
}

/// A closed window drops the service without asking it to shut down.
#[test]
fn a_discard_made_just_before_the_service_is_dropped_is_saved() {
    discard_then_exit("discard_then_drop", Exit::Dropped);
}

#[test]
fn a_discard_made_just_before_the_session_ends_is_saved_by_the_flush() {
    discard_then_exit("discard_then_logoff", Exit::SessionEnd);
}

#[test]
fn a_different_recording_stays_detached_when_an_older_case_resumes() {
    let mut h = boot("resume_detached");
    h.commit_scan();
    let id = h.service.snapshot().scan.session_id.clone().unwrap();
    for (index, cpu) in [25., 75.].into_iter().enumerate() {
        if index > 0 {
            h.commit_scan();
        }
        assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
        publish(&mut h, cpu);
        assert!(h.service.dispatch(AppCommand::StopRecording).is_accepted());
        h.pump_until(
            |h, _| {
                let s = h.service.snapshot();
                s.monitor.performance.attached && !s.guidance.saving
            },
            "saved recording",
        );
    }
    assert!(
        h.service
            .dispatch(AppCommand::ResumeCase { session_id: id })
            .is_accepted()
    );
    h.pump_until(
        |h, _| {
            let s = h.service.snapshot();
            s.scan_overview.is_some() && !s.scan_busy() && s.guidance.retained && !s.guidance.saving
        },
        "resumed older case",
    );
    let s = h.service.snapshot();
    let prior = s
        .guidance
        .current
        .as_ref()
        .unwrap()
        .recording
        .clone()
        .unwrap();
    assert_ne!(Some(&prior), s.monitor.performance.report.as_deref());
    assert!(!s.monitor.performance.attached);
    assert!(
        h.service
            .dispatch(AppCommand::DiscardRecording)
            .is_accepted()
    );
    assert_eq!(
        h.service
            .snapshot()
            .guidance
            .current
            .as_ref()
            .unwrap()
            .recording
            .as_ref(),
        Some(&prior)
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn recorder_shortcuts_carry_no_capture_permission_and_expire_on_session_replacement() {
    use wfdiag_app::domain::recording_link::{Recorder, RecordingLink, ReturnTo};
    let mut h = boot("recorder_links");
    h.service
        .dispatch(AppCommand::SetMonitorPaused { paused: true });
    assert!(
        h.service
            .dispatch(AppCommand::KeepNextScanPrivate(true))
            .is_accepted()
    );
    h.commit_scan();
    let s = h.service.snapshot();
    let case = s.guidance.current.as_ref().unwrap();
    let controls = [Recorder::Performance, Recorder::Connection];
    let links = controls.map(|kind| RecordingLink::from_case(case, kind));
    let executed = h.mocks.executor.executed();
    for (link, kind) in links.iter().zip(controls) {
        assert_eq!(link.recorder(), kind);
        assert_eq!(link.return_to(s), Some(ReturnTo::Health));
        assert!(s.scan.private && !s.guidance.retained);
        assert!(!s.monitor.dropout.recording && !s.monitor.dropout.probes);
        assert!(!s.monitor.performance.recording && s.monitor.user_paused);
    }
    assert_eq!(executed, h.mocks.executor.executed());
    assert!(!h.mocks.monitor.control().is_recording());
    h.commit_scan();
    for link in links {
        assert!(link.return_to(h.service.snapshot()).is_none());
    }
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_cached_sample_is_only_observed_once_even_after_recording_starts() {
    let mut h = boot("cached_pressure");
    h.service.dispatch(AppCommand::UpdateSetting(
        SettingsUpdate::ProactiveMonitoring(true),
    ));
    h.pump_for("opt in", |event| {
        matches!(event, AppEvent::Settings(SettingsEvent::Updated { .. }))
    });
    let sample = SystemStats {
        timestamp: h.mocks.environment.now().secs,
        cpu_utilization: 97.0,
        memory_total_gb: 16.0,
        memory_utilization: 50.0,
        ..Default::default()
    };
    assert!(h.mocks.monitor.publish(sample.clone()));
    h.service.drain();
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    for _ in 0..15 {
        assert!(h.mocks.monitor.publish(sample.clone()));
        let events = h.service.drain();
        assert!(!events.iter().any(|e| matches!(
            e,
            AppEvent::Monitor(MonitorEvent::Stats(_) | MonitorEvent::Pressure(_))
        )));
        h.mocks.environment.advance(1000);
    }
    assert_eq!(h.service.snapshot().monitor.performance.samples, 0);
    assert!(h.service.snapshot().monitor.performance.pressure.is_none());
    publish(&mut h, 97.);
    assert_eq!(h.service.snapshot().monitor.performance.samples, 1);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn independent_cache_updates_reach_the_monitor_without_recording_a_second_sample() {
    let mut h = boot("capture_identity");
    let mut sample = SystemStats {
        timestamp: h.mocks.environment.now().secs,
        capture_id: 20,
        cpu_utilization: 9.0,
        memory_total_gb: 16.0,
        memory_utilization: 25.0,
        ..Default::default()
    };
    assert!(h.mocks.monitor.publish(sample.clone()));
    h.service.drain();
    assert!(h.service.dispatch(AppCommand::StartRecording).is_accepted());
    sample.storage_used_percent = 78.;
    sample.npu_available = true;
    assert!(h.mocks.monitor.publish(sample.clone()));
    assert!(
        h.service
            .drain()
            .iter()
            .any(|e| matches!(e, AppEvent::Monitor(MonitorEvent::Stats(_))))
    );
    assert_eq!(h.service.snapshot().monitor.latest.as_ref(), Some(&sample));
    assert_eq!(h.service.snapshot().monitor.performance.samples, 0);
    let older = sample.clone();
    sample.capture_id += 1;
    sample.cpu_utilization = 84.;
    assert!(h.mocks.monitor.publish(sample.clone()));
    h.service.drain();
    assert_eq!(h.service.snapshot().monitor.performance.samples, 1);
    assert!(h.mocks.monitor.publish(older));
    h.service.drain();
    assert_eq!(h.service.snapshot().monitor.latest.as_ref(), Some(&sample));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn different_legacy_frames_in_the_same_second_are_delivered() {
    let mut h = boot("legacy_frames");
    let mut sample = SystemStats {
        timestamp: 123,
        cpu_utilization: 5.,
        ..Default::default()
    };
    for cpu in [5., 95.] {
        sample.cpu_utilization = cpu;
        assert!(h.mocks.monitor.publish(sample.clone()));
        h.service.drain();
        assert_eq!(h.service.snapshot().monitor.latest.as_ref(), Some(&sample));
    }
    h.shutdown(Duration::from_secs(2));
}
