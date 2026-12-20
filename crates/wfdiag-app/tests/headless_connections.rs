//! The production cadence, reply guards and table model, with no desktop
//! and no local, external or loopback sockets.
mod support;

use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use support::{Harness, boot, start_with};
use wfdiag_app::{
    AppCommand, AppEvent, MonitorEvent,
    ports::{mock::MockPorts, monitor::NetworkConnection},
};
use wfdiag_ui_core::UiWakeHandler;

const STOP: Duration = Duration::from_secs(2);

fn open(h: &mut Harness, visible: bool) {
    assert!(
        h.service
            .dispatch(AppCommand::SetConnectionsVisible { visible })
            .is_accepted()
    );
}

fn observed(h: &mut Harness) {
    h.pump_for("the socket table", |e| {
        matches!(e, AppEvent::Monitor(MonitorEvent::NetworkConnections(_)))
    });
}

fn rows(port: u16) -> Vec<NetworkConnection> {
    vec![NetworkConnection {
        protocol: "TCP".into(),
        local_addr: format!("127.0.0.1:{port}"),
        remote_addr: "203.0.113.9:443".into(),
        pid: 42,
        process_name: Some(Arc::from("Example.exe")),
        status: "ESTABLISHED".into(),
    }]
}

#[test]
fn automatic_refresh_wakes_an_idle_host_and_replaces_connections() {
    let mut h = boot("auto_netstat");
    let (notify, wake) = mpsc::channel();
    h.events.set_wake_handler(UiWakeHandler::new(move || {
        let _ = notify.send(());
    }));
    assert_eq!(h.mocks.monitor.connection_requests(), 0);
    h.mocks.monitor.set_connections(rows(5000));
    open(&mut h, true);
    observed(&mut h);
    assert_eq!(h.mocks.monitor.connection_requests(), 1);
    assert_eq!(
        h.service.snapshot().monitor.connections.as_deref().unwrap(),
        rows(5000)
    );
    h.mocks.monitor.set_connections(Vec::new());
    let until = Instant::now() + Duration::from_secs(6);
    while !h
        .service
        .snapshot()
        .monitor
        .connections
        .as_deref()
        .is_some_and(<[_]>::is_empty)
    {
        // Only a production wake can drive a new refresh. No polling loop.
        wake.recv_timeout(until.saturating_duration_since(Instant::now()))
            .expect("automatic refresh wake");
        h.service.drain();
    }
    assert_eq!(h.mocks.monitor.connection_requests(), 2);
    assert!(
        h.service
            .snapshot()
            .monitor
            .connection_status
            .captured_at
            .is_some()
    );
    open(&mut h, false);
    assert!(h.service.snapshot().monitor.connections.is_none());
    assert!(
        h.service
            .snapshot()
            .monitor
            .connection_status
            .captured_at
            .is_none()
    );
    assert_eq!(h.mocks.executor.executed().len(), 0);
    h.shutdown(STOP);
}

#[test]
fn slow_refresh_never_overlaps_or_reuses_a_reply_after_leaving() {
    let mut h = boot("netstat_race");
    h.mocks.monitor.set_connections(rows(6001));
    h.mocks.monitor.stall_connections(true);
    open(&mut h, true);
    for _ in 0..3 {
        assert!(
            !h.service
                .dispatch(AppCommand::RequestNetworkConnections)
                .is_accepted()
        );
        h.service.drain();
    }
    assert!(h.service.snapshot().monitor.connection_status.loading);
    open(&mut h, false);
    open(&mut h, true);
    assert_eq!(h.mocks.monitor.connection_requests(), 1);
    h.mocks.monitor.stall_connections(false);
    h.mocks.monitor.set_connections(rows(6002));
    let events = h.pump_for("a fresh table", |e| {
        matches!(e, AppEvent::Monitor(MonitorEvent::NetworkConnections(_)))
    });
    assert_eq!(h.mocks.monitor.connection_requests(), 2);
    assert_eq!(
        h.service.snapshot().monitor.connections.as_deref().unwrap(),
        rows(6002)
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AppEvent::Monitor(MonitorEvent::NetworkConnections(_))))
            .count(),
        1
    );
    h.shutdown(STOP);
}

#[test]
fn pauses_hide_and_page_changes_control_demand_independently() {
    let mut h = boot("netstat_visible");
    let command = |h: &mut Harness, cmd| {
        h.service.dispatch(cmd);
    };
    h.mocks.monitor.set_connections(rows(7001));
    open(&mut h, true);
    observed(&mut h);
    let first = h.service.snapshot().monitor.connections.clone().unwrap();
    command(&mut h, AppCommand::SetMonitorPaused { paused: true });
    assert_eq!(h.mocks.monitor.connection_requests(), 1);
    command(&mut h, AppCommand::RequestNetworkConnections);
    observed(&mut h);
    let view = &h.service.snapshot().monitor;
    assert!(view.user_paused);
    assert!(
        Arc::ptr_eq(&first, view.connections.as_ref().unwrap()),
        "unchanged table reused"
    );
    command(&mut h, AppCommand::WindowVisibility { visible: false });
    assert!(h.service.snapshot().monitor.connections.is_none());
    command(&mut h, AppCommand::WindowVisibility { visible: true });
    assert_eq!(h.mocks.monitor.connection_requests(), 2);
    command(&mut h, AppCommand::SetMonitorPaused { paused: false });
    observed(&mut h);
    command(&mut h, AppCommand::SetMonitorDemand { active: false });
    assert!(h.service.snapshot().monitor.connections.is_none());
    h.mocks.monitor.set_connections(rows(7002));
    command(&mut h, AppCommand::SetMonitorDemand { active: true });
    observed(&mut h);
    assert_eq!(
        h.service.snapshot().monitor.connections.as_deref().unwrap(),
        rows(7002)
    );
    assert_eq!(h.mocks.monitor.connection_requests(), 4);
    h.shutdown(STOP);
}

#[test]
fn failures_preserve_last_good_table_and_do_not_turn_off_telemetry() {
    let mut h = boot("netstat_failure");
    h.mocks.monitor.set_connections(rows(8000));
    h.mocks.monitor.missing_connection_tables(vec!["UDP IPv6"]);
    open(&mut h, true);
    observed(&mut h);
    let view = &h.service.snapshot().monitor;
    assert!(
        view.connection_status
            .notice
            .as_ref()
            .unwrap()
            .contains("UDP IPv6")
    );
    let at = view.connection_status.captured_at;
    h.mocks.monitor.fail_connections("table unavailable");
    assert!(
        h.service
            .dispatch(AppCommand::RequestNetworkConnections)
            .is_accepted()
    );
    h.pump_for("independent table error", |e| {
        matches!(e, AppEvent::Monitor(MonitorEvent::ConnectionError(_)))
    });
    let view = &h.service.snapshot().monitor;
    assert_eq!(view.connection_status.captured_at, at);
    assert_eq!(view.connections.as_deref().unwrap(), rows(8000));
    assert!(!view.connection_status.loading);
    assert!(view.error.is_none());
    h.mocks.monitor.set_connections(rows(8001));
    assert!(
        h.service
            .dispatch(AppCommand::RequestNetworkConnections)
            .is_accepted()
    );
    observed(&mut h);
    assert!(
        h.service
            .snapshot()
            .monitor
            .connection_status
            .notice
            .is_none()
    );
    h.shutdown(STOP);
}

#[test]
fn a_timeout_releases_the_refresh_slot_and_late_results_are_ignored() {
    let mut h = start_with("netstat_timeout", MockPorts::new(), |cfg| {
        cfg.with_reply_timeout(Duration::from_millis(150))
    });
    h.service.dispatch(AppCommand::Start {
        startup_scan: false,
    });
    h.mocks.monitor.stall_connections(true);
    open(&mut h, true);
    h.pump_until(
        |h, _| {
            h.service
                .snapshot()
                .monitor
                .connection_status
                .notice
                .is_some()
        },
        "timeout",
    );
    assert!(!h.service.snapshot().monitor.connection_status.loading);
    h.mocks.monitor.stall_connections(false);
    h.mocks.monitor.set_connections(rows(9000));
    assert!(
        h.service
            .dispatch(AppCommand::RequestNetworkConnections)
            .is_accepted()
    );
    observed(&mut h);
    assert_eq!(
        h.service.snapshot().monitor.connections.as_deref().unwrap(),
        rows(9000)
    );
    h.shutdown(STOP);
}

#[test]
fn netstat_in_chat_only_offers_the_same_local_table_without_sending_or_scanning() {
    use wfdiag_app::domain::{
        tools::Target,
        workflow::{Decision, Operation, Phase},
    };
    let mut h = support::boot_ai("local_netstat");
    for prompt in [
        "netstat",
        "show netstat",
        "open network connections",
        "netstat -ano",
    ] {
        assert!(
            h.service
                .dispatch(AppCommand::ChatSend {
                    prompt: prompt.into()
                })
                .is_accepted()
        );
        let view = h.service.snapshot().ai.workflow.as_ref().unwrap();
        assert_eq!(view.phase, Phase::Review);
        assert_eq!(view.steps.len(), 1);
        assert_eq!(
            view.steps[0].operation,
            Operation::Open(Target::Connections)
        );
        assert_eq!(h.mocks.monitor.connection_requests(), 0);
        let ticket = view.ticket;
        assert!(
            h.service
                .dispatch(AppCommand::Workflow {
                    ticket,
                    decision: Decision::Advance
                })
                .is_accepted()
        );
        let events = h.service.drain();
        assert!(events.iter().any(|event| matches!(
            event,
            AppEvent::Chat(wfdiag_app::ChatEvent::OpenWorkflowControl {
                target: Target::Connections
            })
        )));
        assert_eq!(h.mocks.ai.chat.requests().len(), 0);
        assert_eq!(h.mocks.executor.executed().len(), 0);
        assert!(h.service.dispatch(AppCommand::ChatReset).is_accepted());
    }
    h.shutdown(STOP);
}
