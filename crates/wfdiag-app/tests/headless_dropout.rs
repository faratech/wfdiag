//! These are simulated collectors. No ICMP, TCP or DNS operation runs.
mod support;
use std::time::Duration;
use support::{Harness, boot_with};
use wfdiag_app::{
    AppCommand,
    domain::dropout::{Action, Review},
    ports::mock::{MockPorts, ScriptedExecutor, TaskScript},
};
use wfdiag_native_settings::SettingsUpdate;

fn boot(label: &str) -> Harness {
    let mut mocks = MockPorts::new();
    mocks.executor = ScriptedExecutor::with_tasks(&["os_info", "network_adapter", "network_path"]);
    mocks.executor.script("network_adapter",TaskScript::ok(r#"[{"IPEnabled":true,"NetConnectionStatus":2,"Index":1,"Name":"PRIVATE","DefaultIPGateway":["192.0.2.1"]}]"#));
    mocks.executor.script("network_path",TaskScript::ok(r#"{"probes":{"gateway":"192.0.2.1","gateway_ping":"ok","tcp":[["1.1.1.1","ok"],["8.8.8.8","ok"]],"dns":"failed","ipv6_only":false}}"#));
    boot_with(label, mocks)
}
fn run(h: &mut Harness, action: Action) -> bool {
    h.service
        .dispatch(AppCommand::Dropout(action))
        .is_accepted()
}
fn review(h: &mut Harness) -> Review {
    assert!(run(h, Action::Review));
    h.service.snapshot().monitor.dropout.review.clone().unwrap()
}

#[test]
fn local_capture_ignores_general_permission_stays_out_of_history_and_expires() {
    let mut h = boot("local_drop");
    h.service
        .dispatch(AppCommand::UpdateSetting(SettingsUpdate::NetworkTests(
            true,
        )));
    h.pump_until(
        |h, _| h.service.snapshot().settings.network_tests_enabled,
        "network setting",
    );
    let scan = h.service.snapshot().scan.clone();
    let pending = review(&mut h);
    assert_eq!(h.mocks.executor.executed(), [] as [String; 0]);
    assert!(run(&mut h, Action::Local));
    assert!(!run(&mut h, Action::Approve(pending.clone())));
    h.pump_until(
        |h, _| h.service.snapshot().monitor.dropout.samples == 1,
        "local reading",
    );
    assert!(run(&mut h, Action::Mark));
    assert!(!run(&mut h, Action::Mark));
    h.mocks.environment.advance(120_000);
    h.service.drain();
    let s = h.service.snapshot();
    let view = &s.monitor.dropout;
    assert!(!view.probes && !view.recording);
    assert_eq!(view.comparisons.len(), 1);
    assert!(view.comparisons[0].contains("not tested"));
    assert!(view.report.as_ref().unwrap().contains("120s"));
    assert_eq!(s.scan, scan);
    assert!(s.guidance.current.is_none());
    assert_eq!(h.mocks.executor.executed(), ["network_adapter"]);
    assert!(run(&mut h, Action::Discard));
    assert!(!run(&mut h, Action::Approve(pending)));
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn repeated_probes_need_the_current_single_use_review_and_stop_when_hidden() {
    let mut h = boot("review_drop");
    let previous_review = review(&mut h);
    for target in [
        "1.1.1.1:443",
        "8.8.8.8:443",
        "www.msftconnecttest.com",
        "gateway",
        "12 rounds",
    ] {
        assert!(previous_review.description().contains(target));
    }
    assert!(run(&mut h, Action::Dismiss));
    let current = review(&mut h);
    assert!(!run(&mut h, Action::Approve(previous_review)));
    assert_eq!(h.mocks.executor.executed(), [] as [String; 0]);
    assert!(run(&mut h, Action::Approve(current.clone())));
    h.pump_until(
        |h, _| {
            let state = &h.service.snapshot().monitor.dropout;
            state.samples > 0 && state.rounds > 0
        },
        "approved probe and adapter",
    );
    h.service
        .dispatch(AppCommand::WindowVisibility { visible: false });
    let view = &h.service.snapshot().monitor.dropout;
    assert!(!view.recording);
    let text = view.report.as_ref().unwrap();
    assert!(text.contains("DNS no answer") && text.contains("Router answered"));
    assert!(!text.contains("192.0.") && !text.contains("PRIVATE"));
    assert!(!h.service.snapshot().settings.network_tests_enabled);
    assert!(run(&mut h, Action::Discard));
    assert!(!run(&mut h, Action::Local));
    h.service
        .dispatch(AppCommand::WindowVisibility { visible: true });
    assert!(!run(&mut h, Action::Approve(current)));
    assert!(run(&mut h, Action::Local));
    assert!(run(&mut h, Action::Stop));
    assert!(!h.service.snapshot().monitor.dropout.probes);
    assert_eq!(
        h.mocks
            .executor
            .executed()
            .iter()
            .filter(|x| *x == "network_path")
            .count(),
        1
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn discarded_worker_cannot_replace_a_new_capture_or_leak_across_pause() {
    let mut h = boot("discard_drop");
    let started = h.mocks.executor.hold("network_path");
    let approval = review(&mut h);
    assert!(run(&mut h, Action::Approve(approval)));
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(run(&mut h, Action::Discard));
    assert!(run(&mut h, Action::Local));
    h.mocks.executor.release();
    h.pump_until(
        |h, _| h.service.snapshot().monitor.dropout.samples == 1,
        "replacement local collection",
    );
    h.service
        .dispatch(AppCommand::SetMonitorPaused { paused: true });
    h.pump_briefly();
    let view = &h.service.snapshot().monitor.dropout;
    assert!(!view.recording && !view.probes);
    assert_eq!(view.rounds, 0);
    assert!(view.report.as_ref().unwrap().contains("paused"));
    assert!(run(&mut h, Action::Discard));
    assert!(h.service.snapshot().monitor.dropout.report.is_none());
    h.shutdown(Duration::from_secs(2));
}
