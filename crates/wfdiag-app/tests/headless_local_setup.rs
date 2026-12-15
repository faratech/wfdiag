//! All local setup requests use the mock installer, including on Windows.
mod support;
use std::time::Duration;
use support::{Harness, boot, boot_with};
use wfdiag_app::{AppCommand, ports::mock::MockPorts, snapshot_ai::LocalSetup};
use wfdiag_native_settings::{AppSettings, AssistantChoice};

fn review(h: &mut Harness) {
    assert!(
        h.service
            .dispatch(AppCommand::PrepareLocalSetup)
            .is_accepted()
    );
    h.pump_until(
        |h, _| {
            matches!(
                h.service.snapshot().provider_setup.local_setup,
                LocalSetup::Review(_)
            )
        },
        "review",
    );
    assert_eq!(h.mocks.ollama_setup.runs(), 0);
}

#[test]
fn preparation_and_decline_are_side_effect_free() {
    let mut h = boot("decline_local");
    let before = h.mocks.settings_storage.document();
    assert!(
        !h.service
            .dispatch(AppCommand::ConfirmLocalSetup)
            .is_accepted()
    );
    review(&mut h);
    assert!(
        h.service
            .dispatch(AppCommand::CancelLocalSetup)
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::ConfirmLocalSetup)
            .is_accepted()
    );
    assert_eq!(h.mocks.ollama_setup.runs(), 0);
    assert_eq!(h.mocks.settings_storage.document(), before);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn approval_saves_verified_model_together_and_can_restore_exact_previous_choice() {
    let mocks = MockPorts::new();
    let previous = AppSettings {
        ai_enabled: false,
        preferred_ai_provider: "openai".into(),
        network_grounding_enabled: true,
        ollama_model: Some("local-older".into()),
        ollama_endpoint: Some("http://localhost:11399".into()),
        ..AppSettings::default()
    };
    mocks
        .settings_storage
        .seed(serde_json::to_vec(&previous).unwrap());
    let mut h = boot_with("install_local", mocks);
    review(&mut h);
    assert!(
        h.service
            .dispatch(AppCommand::ConfirmLocalSetup)
            .is_accepted()
    );
    assert!(
        !h.service
            .dispatch(AppCommand::ConfirmLocalSetup)
            .is_accepted()
    );
    h.pump_until(
        |h, _| {
            matches!(
                h.service.snapshot().provider_setup.local_setup,
                LocalSetup::Ready(_)
            ) && !h.service.snapshot().provider_loading
        },
        "ready",
    );
    assert_eq!(h.mocks.ollama_setup.runs(), 1);
    let settings = &h.service.snapshot().settings;
    assert!(settings.ai_enabled && !settings.network_grounding_enabled);
    assert_eq!(settings.ollama_model.as_deref(), Some("qwen2.5:1.5b"));
    assert_eq!(settings.preferred_ai_provider, "ollama");
    assert_eq!(
        settings.ollama_endpoint.as_deref(),
        Some("http://127.0.0.1:11434")
    );
    let saved: AppSettings =
        serde_json::from_slice(&h.mocks.settings_storage.document().unwrap()).unwrap();
    assert_eq!(
        AssistantChoice::from(&saved),
        AssistantChoice::from(settings)
    );
    assert!(h.service.dispatch(AppCommand::UndoLocalSetup).is_accepted());
    h.pump_until(
        |h, _| {
            matches!(
                h.service.snapshot().provider_setup.local_setup,
                LocalSetup::Notice(_)
            )
        },
        "restored",
    );
    assert_eq!(
        AssistantChoice::from(&h.service.snapshot().settings),
        AssistantChoice::from(&previous)
    );
    assert_eq!(h.mocks.ollama_setup.runs(), 1);
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn cancelled_or_failed_download_never_changes_settings() {
    for fail in [true, false] {
        let mut mocks = MockPorts::new();
        mocks.ollama_setup.fail = fail;
        mocks.ollama_setup.hold = !fail;
        let mut h = boot_with("cancel_local", mocks);
        let original = h.service.snapshot().settings.clone();
        review(&mut h);
        h.service.dispatch(AppCommand::ConfirmLocalSetup);
        if !fail {
            h.pump_until(|h, _| h.mocks.ollama_setup.runs() == 1, "install started");
            assert!(
                h.service
                    .dispatch(AppCommand::CancelLocalSetup)
                    .is_accepted()
            );
        }
        h.pump_until(
            |h, _| {
                matches!(
                    h.service.snapshot().provider_setup.local_setup,
                    LocalSetup::Notice(_)
                )
            },
            "did not save",
        );
        assert_eq!(h.service.snapshot().settings, original);
        h.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn a_newer_provider_choice_wins_even_if_the_settings_worker_has_not_reloaded_it() {
    let mut h = boot("stale_setup");
    review(&mut h);
    let changed = AppSettings {
        preferred_ai_provider: "anthropic".into(),
        ..AppSettings::default()
    };
    h.mocks
        .settings_storage
        .seed(serde_json::to_vec(&changed).unwrap());
    h.service.dispatch(AppCommand::ConfirmLocalSetup);
    h.pump_until(
        |h, _| {
            matches!(
                h.service.snapshot().provider_setup.local_setup,
                LocalSetup::Notice(_)
            )
        },
        "stale save rejected",
    );
    let saved: AppSettings =
        serde_json::from_slice(&h.mocks.settings_storage.document().unwrap()).unwrap();
    assert_eq!(saved.preferred_ai_provider, "anthropic");
    assert_eq!(saved.ollama_model, None);
    h.shutdown(Duration::from_secs(2));
}
