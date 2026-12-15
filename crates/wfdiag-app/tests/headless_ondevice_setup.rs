//! Exercise preparation without real downloads, model activation or consent.
mod support;

use std::time::Duration;
use support::{Harness, boot_ai_with};
use wfdiag_app::{AppCommand, ports::mock::MockPorts, snapshot_ai::OnDeviceSetup};
use wfdiag_native_ai_provider::ProviderProbeSnapshot;
use wfdiag_native_phi::{OnDeviceModelEngine as Engine, PreparationStage};

const RETAIL: Engine = Engine::PhiSilica;
const PREVIEW: Engine = Engine::AionInstruct;

fn eligible() -> MockPorts {
    let mocks = MockPorts::new();
    mocks.provider_backend.set_package_identity(true);
    mocks.provider_backend.set_probes(ProviderProbeSnapshot {
        phi_silica_available: true,
        phi_silica_ready: false,
        aion_available: true,
        aion_ready: false,
        ..Default::default()
    });
    mocks
}

fn state(h: &Harness) -> &OnDeviceSetup {
    &h.service.snapshot().provider_setup.ondevice_setup
}

fn approve(h: &mut Harness) {
    assert!(
        h.service
            .dispatch(AppCommand::ReviewOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    assert_eq!(*state(h), OnDeviceSetup::Review(RETAIL));
    assert!(
        h.service
            .dispatch(AppCommand::ConfirmOnDeviceSetup(RETAIL))
            .is_accepted()
    );
}

#[test]
fn review_requires_identity_and_future_confirmation_matches_only_the_reviewed_target() {
    let mut h = boot_ai_with("windows_ai_review", eligible());
    assert!(
        !h.service
            .dispatch(AppCommand::ConfirmOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    assert_eq!(h.mocks.ondevice_setup.runs(), []);
    assert_eq!(
        h.service
            .dispatch(AppCommand::ReviewOnDeviceSetup(PREVIEW))
            .is_accepted(),
        cfg!(feature = "validation")
    );
    assert!(
        h.service
            .dispatch(AppCommand::ReviewOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::ConfirmOnDeviceSetup(PREVIEW))
            .is_accepted()
    );
    assert!(
        h.service
            .dispatch(AppCommand::CancelOnDeviceSetup)
            .is_accepted()
    );
    assert_eq!(*state(&h), OnDeviceSetup::Idle);
    assert!(
        !h.service
            .dispatch(AppCommand::ConfirmOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    assert!(
        h.service
            .dispatch(AppCommand::ReviewOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    h.mocks.provider_backend.set_package_identity(false);
    assert!(
        !h.service
            .dispatch(AppCommand::ConfirmOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::ReviewOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    assert_eq!(h.mocks.ondevice_setup.runs(), []);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn missing_components_need_a_supported_probe_before_preparation() {
    let mocks = eligible();
    mocks
        .provider_backend
        .set_probes(ProviderProbeSnapshot::default());
    let mut h = boot_ai_with("windows_ai_unavailable", mocks);
    assert!(
        !h.service
            .dispatch(AppCommand::ReviewOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    assert_eq!(h.mocks.ondevice_setup.runs(), []);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn setup_precedes_selection_rechecks_live_readiness_and_leaves_preferences_untouched() {
    let mut mocks = eligible();
    mocks.ondevice_setup.fail_once = true;
    let mut h = boot_ai_with("windows_ai_retry", mocks);
    let before = h.mocks.settings_storage.document();
    let select = || AppCommand::SetProviderPreference {
        preference: "phi_silica".into(),
    };
    assert!(!h.service.dispatch(select()).is_accepted());
    approve(&mut h);
    h.pump_until(
        |h, _| {
            matches!(state(h), OnDeviceSetup::Notice(_, text) if text.contains("Windows Update"))
                && !h.service.snapshot().provider_loading
        },
        "actionable failure",
    );
    assert!(
        !h.service
            .dispatch(AppCommand::ConfirmOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    approve(&mut h);
    h.mocks.provider_backend.set_probes(ProviderProbeSnapshot {
        phi_silica_available: true,
        phi_silica_ready: true,
        phi_model_name: Some("Test model (2)".into()),
        ..Default::default()
    });
    h.pump_until(
        |h, _| {
            matches!(state(h), OnDeviceSetup::Loaded(_))
                && !h.service.snapshot().provider_loading
                && h.service
                    .snapshot()
                    .provider_status
                    .as_ref()
                    .is_some_and(|s| s.phi_silica_ready)
        },
        "fresh live probe",
    );
    assert_eq!(h.mocks.ondevice_setup.runs(), [RETAIL, RETAIL]);
    assert_eq!(h.mocks.settings_storage.document(), before);
    assert!(h.service.dispatch(select()).is_accepted());
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn duplicate_requests_and_other_ai_cannot_race_setup_and_cancellation_is_final() {
    let mut mocks = eligible();
    mocks.ondevice_setup.hold = true;
    let mut h = boot_ai_with("windows_ai_cancel", mocks);
    approve(&mut h);
    h.pump_until(
        |h, _| {
            matches!(
                state(h),
                OnDeviceSetup::Running(_, PreparationStage::Provisioning)
            )
        },
        "download progress",
    );
    assert!(
        !h.service
            .dispatch(AppCommand::ConfirmOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::ReviewOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::PrepareLocalSetup)
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::ChatSend {
                prompt: "test".into()
            })
            .is_accepted()
    );
    assert!(
        h.service
            .dispatch(AppCommand::CancelOnDeviceSetup)
            .is_accepted()
    );
    assert!(matches!(state(&h), OnDeviceSetup::Cancelling(_)));
    h.pump_until(
        |h, _| {
            matches!(state(h), OnDeviceSetup::Notice(_,text) if text.contains("Cancelled"))
                && !h.service.snapshot().provider_loading
        },
        "cancelled status",
    );
    assert_eq!(h.mocks.ondevice_setup.runs(), [RETAIL]);
    assert!(
        !h.service
            .snapshot()
            .provider_status
            .as_ref()
            .unwrap()
            .phi_silica_ready
    );
    assert_eq!(h.mocks.ai.chat.resolved(), []);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_loaded_model_cannot_override_a_negative_refresh_or_a_late_cancellation() {
    let mut h = boot_ai_with("windows_ai_refresh", eligible());
    approve(&mut h);
    h.pump_until(
        |h, _| {
            matches!(state(h), OnDeviceSetup::Loaded(_)) && !h.service.snapshot().provider_loading
        },
        "model loaded",
    );
    assert!(
        !h.service
            .snapshot()
            .provider_status
            .as_ref()
            .unwrap()
            .phi_silica_ready
    );
    approve(&mut h);
    assert!(
        h.service
            .dispatch(AppCommand::CancelOnDeviceSetup)
            .is_accepted()
    );
    h.pump_until(|h,_| matches!(state(h), OnDeviceSetup::Notice(_, message) if message.contains("Cancelled")), "cancellation wins race");
    h.shutdown(Duration::from_secs(2));
}

#[cfg(feature = "validation")]
#[test]
fn preview_setup_requires_a_separate_explicit_confirmation() {
    let mut h = boot_ai_with("windows_ai_preview", eligible());
    assert!(
        h.service
            .dispatch(AppCommand::ReviewOnDeviceSetup(PREVIEW))
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::ConfirmOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    assert!(
        h.service
            .dispatch(AppCommand::ConfirmOnDeviceSetup(PREVIEW))
            .is_accepted()
    );
    h.pump_until(
        |h, _| matches!(state(h), OnDeviceSetup::Loaded(PREVIEW)),
        "isolated preview load",
    );
    assert_eq!(h.mocks.ondevice_setup.runs(), [PREVIEW]);
    assert_eq!(h.mocks.ai.chat.resolved(), []);
    h.shutdown(Duration::from_secs(2));
}

fn ready_for_test() -> MockPorts {
    let mocks = eligible();
    mocks.provider_backend.set_probes(ProviderProbeSnapshot {
        phi_silica_available: true,
        phi_silica_ready: true,
        openai_available: true,
        ..Default::default()
    });
    mocks
}

#[test]
fn local_test_never_provisions_or_sends_a_chat_and_never_uses_a_cached_answer() {
    let mut unready = boot_ai_with("not_prepared", eligible());
    assert!(
        !unready
            .service
            .dispatch(AppCommand::TestWindowsAi)
            .is_accepted()
    );
    assert_eq!(unready.mocks.ondevice_setup.tests(), 0);
    assert_eq!(unready.mocks.ondevice_setup.runs(), []);
    unready.shutdown(Duration::from_secs(2));
    let mut mocks = ready_for_test();
    mocks.ondevice_setup.fail_once = true;
    let mut h = boot_ai_with("local_model_test", mocks);
    let before = h.mocks.settings_storage.document();
    for attempt in 1..=3 {
        assert!(h.service.dispatch(AppCommand::TestWindowsAi).is_accepted());
        h.pump_until(
            |h, _| matches!(state(h), OnDeviceSetup::TestResult(_)),
            "test response",
        );
        let OnDeviceSetup::TestResult(result) = state(&h) else {
            panic!()
        };
        if attempt == 1 {
            assert!(result.is_err());
        } else {
            let report = result.as_ref().unwrap();
            assert!(report.summary().contains("Synthetic model (1)"));
            assert_eq!(report.first_text_ms, 21);
            assert_eq!(report.completed_ms, 65);
        }
        assert_eq!(h.mocks.ondevice_setup.tests(), attempt);
    }
    assert_eq!(h.mocks.ondevice_setup.runs(), []);
    assert_eq!(h.mocks.ai.chat.resolved(), []);
    assert_eq!(h.mocks.ai.report.chat.resolved(), []);
    assert_eq!(h.mocks.settings_storage.document(), before);
    assert!(h.service.snapshot().ai.chat.provider.is_none());
    assert!(!h.service.snapshot().provider_loading);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn cancelling_local_test_is_terminal_and_does_not_change_the_preferred_provider() {
    let mut mocks = ready_for_test();
    mocks.ondevice_setup.hold = true;
    let mut h = boot_ai_with("local_test_cancel", mocks);
    let before = h.mocks.provider_backend.preference();
    assert!(h.service.dispatch(AppCommand::TestWindowsAi).is_accepted());
    assert!(!h.service.dispatch(AppCommand::TestWindowsAi).is_accepted());
    assert!(
        !h.service
            .dispatch(AppCommand::ReviewOnDeviceSetup(RETAIL))
            .is_accepted()
    );
    assert!(
        h.service
            .dispatch(AppCommand::CancelOnDeviceSetup)
            .is_accepted()
    );
    h.pump_until(|h,_| matches!(state(h),OnDeviceSetup::TestResult(Err(message)) if message.contains("cancelled")),"cancelled test");
    assert_eq!(h.mocks.provider_backend.preference(), before);
    assert_eq!(h.mocks.ai.chat.resolved(), []);
    h.shutdown(Duration::from_secs(2));
}
