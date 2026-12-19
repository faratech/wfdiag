//! The GitHub update channel: every outcome, and the once-a-day throttle.

mod support;

use std::time::Duration;
use support::boot_with;
use wfdiag_app::ports::mock::MockPorts;
use wfdiag_app::{AppCommand, AppEvent, UpdateCheckReason, UpdateEvent};
use wfdiag_native_update::{ReleaseResponse, UpdateFailure, UpdateOutcome};

fn checked_outcome(events: &[AppEvent]) -> Option<UpdateOutcome> {
    events.iter().rev().find_map(|event| match event {
        AppEvent::Update(UpdateEvent::Checked(outcome)) => Some((**outcome).clone()),
        _ => None,
    })
}

fn check(harness: &mut support::Harness) -> UpdateOutcome {
    assert!(
        harness
            .service
            .dispatch(AppCommand::CheckForUpdates {
                reason: UpdateCheckReason::Manual,
            })
            .is_accepted()
    );
    let events = harness.pump_for("the update check", |event| {
        matches!(event, AppEvent::Update(UpdateEvent::Checked(_)))
    });
    checked_outcome(&events).expect("a check completed")
}

#[test]
fn a_store_install_never_contacts_github() {
    let mocks = MockPorts::new();
    mocks.signature.set_store_install(true);
    let mut harness = boot_with("update_store", mocks);
    assert_eq!(check(&mut harness), UpdateOutcome::Silent);
    assert!(
        harness.mocks.release_http.requests().is_empty(),
        "a Store install makes no request at all"
    );
    assert!(
        harness.mocks.update_throttle.last_run().is_none(),
        "a silent channel does not consume the daily throttle"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn an_older_published_release_reports_up_to_date() {
    let mut mocks = MockPorts::new();
    mocks.current_version = "2.5.8".to_string();
    mocks
        .release_http
        .set_release("v2.5.0", "https://example.invalid/tag/v2.5.0");
    let mut harness = boot_with("update_current", mocks);
    assert_eq!(check(&mut harness), UpdateOutcome::UpToDate);
    assert_eq!(harness.mocks.release_http.requests().len(), 1);
    assert!(
        harness.mocks.update_throttle.last_run().is_some(),
        "a completed check records the throttle timestamp"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_newer_published_release_is_offered_to_the_host() {
    let mut mocks = MockPorts::new();
    mocks.current_version = "2.5.8".to_string();
    mocks.release_http.set_release(
        "v9.9.9",
        "https://github.com/faratech/wfdiag/releases/tag/v9.9.9",
    );
    let mut harness = boot_with("update_available", mocks);
    let outcome = check(&mut harness);
    let UpdateOutcome::Available(update) = outcome else {
        panic!("expected an available release, got {outcome:?}")
    };
    assert_eq!(update.version, "9.9.9");
    assert_eq!(
        harness
            .service
            .snapshot()
            .update
            .available
            .as_ref()
            .map(|info| info.version.as_str()),
        Some("9.9.9"),
        "the read model carries the offer"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn transport_and_status_failures_are_distinguishable_from_being_current() {
    let mocks = MockPorts::new();
    mocks
        .release_http
        .set_response(Err("dns lookup failed".to_string()));
    let mut harness = boot_with("update_failed", mocks);
    assert_eq!(
        check(&mut harness),
        UpdateOutcome::Failed(UpdateFailure::Transport("dns lookup failed".to_string())),
        "an offline check is not the same fact as being up to date"
    );

    harness.mocks.release_http.set_response(Ok(ReleaseResponse {
        status: 403,
        body: Vec::new(),
    }));
    assert_eq!(
        check(&mut harness),
        UpdateOutcome::Failed(UpdateFailure::Status(403))
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn the_startup_check_is_throttled_but_a_manual_check_is_not() {
    let mut mocks = MockPorts::new();
    mocks.current_version = "2.5.8".to_string();
    mocks
        .release_http
        .set_release("v2.5.0", "https://example.invalid/tag/v2.5.0");
    let mut harness = boot_with("update_throttle", mocks);
    // A check ran a minute ago.
    let now = wfdiag_app::EnvironmentPort::now_millis(&harness.mocks.environment);
    harness
        .mocks
        .update_throttle
        .set_last_run(Some(now - 60_000));

    let outcome = harness.service.dispatch(AppCommand::CheckForUpdates {
        reason: UpdateCheckReason::Startup,
    });
    assert!(
        outcome.is_accepted(),
        "the throttle is evaluated on the update worker"
    );
    let events = harness.pump_for("daily throttle", |event| {
        matches!(event, AppEvent::Update(UpdateEvent::Throttled))
    });
    assert!(!harness.service.snapshot().update.in_flight);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AppEvent::Update(UpdateEvent::Throttled))),
        "the host is told why nothing happened"
    );
    assert_eq!(
        harness.mocks.release_http.requests(),
        [] as [wfdiag_native_update::ReleaseRequest; 0]
    );

    // The user asking explicitly still checks.
    assert_eq!(check(&mut harness), UpdateOutcome::UpToDate);
    assert_eq!(harness.mocks.release_http.requests().len(), 1);
    harness.shutdown(Duration::from_secs(2));
}

/// The daily throttle counts checks that completed. One that failed (offline
/// at start-up, a rate-limited answer) leaves the next start free to try.
#[test]
fn a_failed_check_does_not_use_up_the_days_check() {
    let mocks = MockPorts::new();
    mocks
        .release_http
        .set_response(Err("dns lookup failed".to_string()));
    let mut harness = boot_with("update_failed_not_throttled", mocks);
    assert!(matches!(check(&mut harness), UpdateOutcome::Failed(_)));
    assert_eq!(
        harness.mocks.update_throttle.last_run(),
        None,
        "a check that could not complete is not the day's check"
    );
    let outcome = harness.service.dispatch(AppCommand::CheckForUpdates {
        reason: UpdateCheckReason::Startup,
    });
    assert!(
        outcome.is_accepted(),
        "the next passive check still runs: {outcome:?}"
    );
    harness.pump_for("the second check", |event| {
        matches!(event, AppEvent::Update(UpdateEvent::Checked(_)))
    });

    // A completed check is recorded, whatever it found.
    harness
        .mocks
        .release_http
        .set_release("v0.0.1", "https://example.invalid/tag/v0.0.1");
    assert_eq!(check(&mut harness), UpdateOutcome::UpToDate);
    assert!(harness.mocks.update_throttle.last_run().is_some());
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn storage_never_runs_on_dispatch_or_drain_and_audits_flush_in_order() {
    use std::sync::{Arc, mpsc};
    use wfdiag_app::{
        AppService,
        ports::{AuditEntry, AuditSink, UpdateThrottlePort},
    };
    struct Calls(mpsc::Sender<(&'static str, std::thread::ThreadId)>);
    impl Calls {
        fn seen(&self, operation: &'static str) {
            self.0
                .send((operation, std::thread::current().id()))
                .unwrap();
        }
    }
    impl UpdateThrottlePort for Calls {
        fn should_check(&self, _: u64) -> bool {
            self.seen("read");
            true
        }
        fn record(&self, _: u64) -> Result<(), String> {
            self.seen("write");
            Ok(())
        }
    }
    impl AuditSink for Calls {
        fn record(&self, entry: &AuditEntry) {
            self.seen(entry.kind.id());
        }
    }
    let (tx, rx) = mpsc::channel();
    let calls = Arc::new(Calls(tx));
    let mocks = MockPorts::new();
    mocks
        .release_http
        .set_release("v0.0.1", "https://example.invalid/old");
    let mut ports = mocks.to_ports();
    ports.audit = calls.clone();
    ports.update_throttle = calls;
    let directory = support::TempDir::new("host_io");
    let (service, events) = AppService::start(support::test_config(&directory), ports).unwrap();
    let mut h = support::Harness {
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
        "ready",
    );
    h.commit_scan();
    let host = std::thread::current().id();
    let manual = || AppCommand::CheckForUpdates {
        reason: UpdateCheckReason::Manual,
    };
    assert!(h.service.dispatch(manual()).is_accepted());
    assert!(!h.service.dispatch(manual()).is_accepted());
    h.pump_for("manual", |e| {
        matches!(e, AppEvent::Update(UpdateEvent::Checked(_)))
    });
    assert!(
        h.service
            .dispatch(AppCommand::CheckForUpdates {
                reason: UpdateCheckReason::Startup
            })
            .is_accepted()
    );
    h.pump_for("startup", |e| {
        matches!(e, AppEvent::Update(UpdateEvent::Checked(_)))
    });
    h.service.dispatch(AppCommand::RunSafeFixes);
    assert!(h.service.exit_flush().run(Duration::from_secs(2)));
    h.service.dispatch(AppCommand::RunSafeFixes);
    assert!(h.shutdown(Duration::from_secs(2)).is_clean());
    let seen: Vec<_> = rx.try_iter().collect();
    assert!(seen.iter().all(|(_, thread)| *thread != host), "{seen:?}");
    assert_eq!(
        seen.into_iter().map(|(op, _)| op).collect::<Vec<_>>(),
        [
            "write",
            "read",
            "write",
            "safe_fixes_planned",
            "safe_fixes_planned"
        ]
    );
}

#[test]
fn manual_interest_upgrades_a_passive_decision_without_doubling_the_check() {
    for recent in [false, true] {
        let mocks = MockPorts::new();
        mocks
            .release_http
            .set_release("v0.0.1", "https://example.invalid/test");
        let mut h = boot_with("joined_update", mocks);
        let now = wfdiag_app::EnvironmentPort::now_millis(&h.mocks.environment);
        h.mocks
            .update_throttle
            .set_last_run(recent.then_some(now - 60_000));
        let request = |reason| AppCommand::CheckForUpdates { reason };
        assert!(
            h.service
                .dispatch(request(UpdateCheckReason::Startup))
                .is_accepted()
        );
        assert!(
            h.service
                .dispatch(request(UpdateCheckReason::Manual))
                .is_accepted()
        );
        assert!(
            !h.service
                .dispatch(request(UpdateCheckReason::Manual))
                .is_accepted()
        );
        let events = h.pump_until(
            |h, _| !h.service.snapshot().update.in_flight,
            "manual update",
        );
        assert_eq!(h.mocks.release_http.requests().len(), 1);
        assert_eq!(checked_outcome(&events), Some(UpdateOutcome::UpToDate));
        assert!(
            !events
                .iter()
                .any(|ev| matches!(ev, AppEvent::Update(UpdateEvent::Throttled)))
        );
        h.shutdown(Duration::from_secs(2));
    }
}
