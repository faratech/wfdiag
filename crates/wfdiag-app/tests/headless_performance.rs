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
    for item in [
        "CPU pressure",
        "app.exe",
        "GPU unavailable",
        "12 KB/s",
        "1.7 ms/transfer",
        "Marked",
    ] {
        assert!(report.summary.contains(item), "{item} missing");
    }
    assert!(!report.summary.contains("private"));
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
