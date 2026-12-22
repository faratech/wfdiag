//! Settings: load, save, typed update, credentials, and the retention policy
//! the history worker reads back.

mod support;

use std::time::Duration;
use support::boot;
use wfdiag_app::{
    AppCommand, AppEvent, ProviderCredentialCommand, ProviderEvent, RejectReason, SettingsEvent,
};
use wfdiag_native_settings::{AppSettings, ProviderKeyId, SettingsUpdate};

#[test]
fn a_settings_document_round_trips_through_save_and_reload() {
    let mut harness = boot("settings_roundtrip");
    assert_eq!(harness.service.snapshot().settings.theme, "dark");

    let mut settings = harness.service.snapshot().settings.clone();
    settings.theme = "light".to_string();
    settings.history_limit = 7;
    settings.retain_history = false;
    assert!(
        harness
            .service
            .dispatch(AppCommand::SaveSettings(Box::new(settings)))
            .is_accepted()
    );
    let events = harness.pump_for("the save acknowledgement", |event| {
        matches!(event, AppEvent::Settings(SettingsEvent::Saved { .. }))
    });
    assert!(events.iter().any(|event| matches!(
        event,
        AppEvent::Settings(SettingsEvent::Saved { settings }) if settings.theme == "light"
    )));
    assert_eq!(harness.service.snapshot().settings.theme, "light");

    // The document really reached storage: a fresh load reads it back.
    assert!(
        harness
            .service
            .dispatch(AppCommand::LoadSettings)
            .is_accepted()
    );
    let events = harness.pump_for("the reload", |event| {
        matches!(event, AppEvent::Settings(SettingsEvent::Loaded { .. }))
    });
    let AppEvent::Settings(SettingsEvent::Loaded { settings }) = events
        .iter()
        .rev()
        .find(|event| matches!(event, AppEvent::Settings(SettingsEvent::Loaded { .. })))
        .expect("a reload arrived")
    else {
        unreachable!("filtered above")
    };
    assert_eq!(settings.theme, "light");
    assert_eq!(settings.history_limit, 7);
    assert!(!settings.retain_history);
    assert!(
        harness
            .mocks
            .settings_storage
            .document()
            .is_some_and(|bytes| {
                let document = String::from_utf8_lossy(&bytes).replace(' ', "");
                document.contains("\"theme\":\"light\"") && document.contains("\"historyLimit\":7")
            }),
        "the persisted document is the one the host saved"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_typed_update_is_applied_persisted_and_reflected_in_the_snapshot() {
    let mut harness = boot("settings_update");
    assert!(
        harness
            .service
            .dispatch(AppCommand::UpdateSetting(
                SettingsUpdate::MaxConcurrentTasks(2)
            ))
            .is_accepted()
    );
    harness.pump_for("the update acknowledgement", |event| {
        matches!(event, AppEvent::Settings(SettingsEvent::Updated { .. }))
    });
    assert_eq!(harness.service.snapshot().settings.max_concurrent_tasks, 2);
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_settings_edit_changes_only_its_fields() {
    let mut harness = boot("settings_edit");
    let before = harness.service.snapshot().settings.clone();
    // Another part of the app changes a setting first.
    harness.service.dispatch(AppCommand::UpdateSetting(
        SettingsUpdate::MaxConcurrentTasks(2),
    ));
    harness.pump_for("the first update", |event| {
        matches!(event, AppEvent::Settings(SettingsEvent::Updated { .. }))
    });
    // The dialog, opened before that, changes notifications only.
    let mut after = before.clone();
    after.show_notifications = !before.show_notifications;
    assert!(
        harness
            .service
            .dispatch(AppCommand::UpdateSetting(SettingsUpdate::Edit {
                before: Box::new(before.clone()),
                after: Box::new(after),
            }))
            .is_accepted()
    );
    harness.pump_for("the edit", |event| {
        matches!(event, AppEvent::Settings(SettingsEvent::Updated { .. }))
    });
    let settings = &harness.service.snapshot().settings;
    assert_eq!(settings.show_notifications, !before.show_notifications);
    assert_eq!(
        settings.max_concurrent_tasks, 2,
        "the earlier update is kept"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn provider_credentials_are_stored_and_cleared_through_the_worker() {
    let mut harness = boot("settings_credentials");
    assert!(
        harness
            .service
            .dispatch(AppCommand::ProviderCredential(
                ProviderCredentialCommand::Store {
                    provider: "openai".to_string(),
                    key: "sk-test".to_string(),
                }
            ))
            .is_accepted()
    );
    harness.pump_for("the credential write", |event| {
        matches!(
            event,
            AppEvent::Settings(SettingsEvent::CredentialsCommitted)
        )
    });
    assert!(harness.mocks.credentials.is_set(ProviderKeyId::OpenAI));
    // The read model knows at once, before any reload.
    assert!(harness.service.snapshot().settings.open_ai_api_key_set);

    // A load reports availability without ever exposing the secret.
    harness.service.dispatch(AppCommand::LoadSettings);
    harness.pump_for("the reload", |event| {
        matches!(event, AppEvent::Settings(SettingsEvent::Loaded { .. }))
    });
    assert!(harness.service.snapshot().settings.open_ai_api_key_set);
    assert!(
        harness
            .service
            .snapshot()
            .settings
            .open_ai_api_key
            .is_none(),
        "the plaintext key never enters the read model"
    );

    assert!(
        harness
            .service
            .dispatch(AppCommand::ProviderCredential(
                ProviderCredentialCommand::Clear {
                    provider: "openai".to_string(),
                }
            ))
            .is_accepted()
    );
    harness.pump_for("the credential clear", |event| {
        matches!(
            event,
            AppEvent::Settings(SettingsEvent::CredentialsCommitted)
        )
    });
    assert!(!harness.mocks.credentials.is_set(ProviderKeyId::OpenAI));
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn an_unknown_credential_provider_is_refused_before_any_worker_sees_it() {
    let mut harness = boot("settings_bad_provider");
    let outcome = harness.service.dispatch(AppCommand::ProviderCredential(
        ProviderCredentialCommand::Clear {
            provider: "not-a-provider".to_string(),
        },
    ));
    assert!(matches!(
        outcome.rejection(),
        Some(RejectReason::Invalid { .. })
    ));
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn the_startup_scan_preference_is_honoured_exactly_once() {
    let mocks = wfdiag_app::ports::mock::MockPorts::new();
    mocks
        .settings_storage
        .seed(br#"{"scanOnStartup":true}"#.to_vec());
    let directory = support::TempDir::new("startup_scan");
    let config = support::test_config(&directory);
    let (mut service, events) =
        wfdiag_app::AppService::start(config, mocks.to_ports()).expect("the service starts");
    assert!(
        service
            .dispatch(AppCommand::Start { startup_scan: true })
            .is_accepted()
    );
    let mut harness = support::Harness {
        service,
        events,
        mocks,
        directory,
        startup_events: Vec::new(),
    };
    let events = harness.pump_for("the automatic startup scan", |event| {
        matches!(
            event,
            AppEvent::Scan(wfdiag_app::ScanEvent::Committed { .. })
        )
    });
    assert!(
        events.iter().any(|event| matches!(
            event,
            AppEvent::Scan(wfdiag_app::ScanEvent::Started { kind, .. })
                if *kind == wfdiag_native_diagnostics::ScanKind::Quick
        )),
        "the startup scan is a quick scan"
    );
    let executed = harness.mocks.executor.executed().len();
    harness.pump_briefly();
    assert_eq!(
        harness.mocks.executor.executed().len(),
        executed,
        "the gate is single-use: no second automatic scan runs"
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn turning_off_ai_does_not_start_discovery_for_disabled_providers() {
    use wfdiag_native_settings::AssistantChoice;
    let mut h = boot("disable_discovery");
    let mut next = AssistantChoice::from(&h.service.snapshot().settings);
    next.enabled = false;
    next.preferred = "openai".into();
    assert!(
        h.service
            .dispatch(AppCommand::UpdateSetting(SettingsUpdate::SwitchAssistant {
                expected: Box::new(AssistantChoice::from(&h.service.snapshot().settings)),
                next: Box::new(next.clone())
            }))
            .is_accepted()
    );
    let mut events = h.pump_for("AI disabled", |ev| {
        matches!(
            ev, AppEvent::Settings(SettingsEvent::Updated { settings }) if !settings.ai_enabled
        )
    });
    events.extend(h.pump_briefly());
    assert!(!h.service.snapshot().provider_loading);
    assert!(h.service.snapshot().provider_status.is_none());
    assert!(!events.iter().any(|ev| matches!(ev, AppEvent::Provider(_))));
    assert!(
        h.service
            .dispatch(AppCommand::UpdateSetting(SettingsUpdate::ProviderModel {
                provider: "ollama".into(),
                model: Some("other-model".into()),
            }))
            .is_accepted()
    );
    h.pump_for("stored model without discovery", |e| matches!(
        e, AppEvent::Settings(SettingsEvent::Updated{settings}) if settings.ollama_model.as_deref()==Some("other-model")
    ));
    assert!(!h.service.snapshot().provider_loading);
    assert!(h.service.snapshot().provider_status.is_none());
    let expected = AssistantChoice::from(&h.service.snapshot().settings);
    let mut next = expected.clone();
    next.enabled = true;
    assert!(
        h.service
            .dispatch(AppCommand::UpdateSetting(SettingsUpdate::SwitchAssistant {
                expected: Box::new(expected),
                next: Box::new(next)
            }))
            .is_accepted()
    );
    h.pump_for("provider status after re-enabling", |ev| matches!(
        ev, AppEvent::Provider(wfdiag_app::ProviderEvent::PreferenceApplied{ preference, .. }) if preference=="openai"
    ));
    assert_eq!(
        h.mocks.provider_backend.preference(),
        wfdiag_native_ai_provider::AIProviderPreference::OpenAI
    );
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn one_dialog_save_commits_credentials_without_echoing_drafts() {
    let mut h = boot("one_key_save");
    let saved = h.service.snapshot().settings.clone();
    let mut draft = saved.clone();
    let mut edits = wfdiag_native_settings::ProviderKeyDrafts::default();
    edits.edit(
        ProviderKeyId::OpenAI,
        "mock-only".into(),
        &mut draft,
        &saved,
    );
    assert!(
        h.service
            .dispatch(AppCommand::SaveSettings(Box::new(edits.submission(&draft))))
            .is_accepted()
    );
    let events = h.pump_for("saved with credentials", |ev| {
        matches!(ev, AppEvent::Settings(SettingsEvent::Saved { .. }))
    });
    assert!(!format!("{events:?}").contains("mock-only"));
    let settings = &h.service.snapshot().settings;
    assert!(settings.open_ai_api_key_set);
    assert!(settings.open_ai_api_key.is_none());
    assert!(h.mocks.credentials.is_set(ProviderKeyId::OpenAI));
    assert!(
        !String::from_utf8(h.mocks.settings_storage.document().unwrap())
            .unwrap()
            .contains("mock-only")
    );
    h.shutdown(Duration::from_secs(2));
}

fn stored_scans(directory: &std::path::Path) -> usize {
    std::fs::read_dir(directory)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("scan_") && name.ends_with(".enc")
        })
        .count()
}

fn finish_scan(harness: &mut support::Harness) {
    assert!(
        harness
            .service
            .dispatch(AppCommand::StartScan {
                kind: wfdiag_native_diagnostics::ScanKind::Quick,
            })
            .is_accepted()
    );
    harness.pump_for("a completed scan", |event| {
        matches!(
            event,
            AppEvent::Scan(wfdiag_app::ScanEvent::Finalized { .. })
        )
    });
    harness.pump_until(
        |h, _| {
            let snapshot = h.service.snapshot();
            !snapshot.scan_busy() && !snapshot.guidance.saving
        },
        "the scan and its save to settle",
    );
}

/// A settings file that cannot be read used to mean "every default": the
/// next scan was saved, History was trimmed to thirty scans and the
/// assistant was switched on, whatever the user had chosen.
#[test]
fn an_unreadable_settings_file_neither_trims_history_nor_restores_opt_outs() {
    const KEPT: usize = 33;
    let mocks = wfdiag_app::ports::mock::MockPorts::new();
    mocks
        .settings_storage
        .seed(br#"{"historyLimit":500}"#.to_vec());
    let mut first = support::boot_with("settings_unreadable_fill", mocks);
    for _ in 0..KEPT {
        finish_scan(&mut first);
        first.mocks.environment.advance(1500);
    }
    let support::Harness {
        service, directory, ..
    } = first;
    let _ = service.shutdown(Duration::from_secs(5));
    assert_eq!(stored_scans(directory.path()), KEPT);

    // The same History, and a settings file cut short by a bad write.
    let mocks = wfdiag_app::ports::mock::MockPorts::new();
    mocks
        .settings_storage
        .seed(br#"{"historyLimit":500,"aiEnabled":false,"#.to_vec());
    let mut second = support::start_with("settings_unreadable", mocks, |config| {
        config.with_history_dir(directory.path())
    });
    assert!(
        second
            .service
            .dispatch(AppCommand::Start {
                startup_scan: false
            })
            .is_accepted()
    );
    // `boot_with` also waits for the administrator check; a scan is refused
    // until it answers, so wait for it here too.
    second.pump_until(
        |h, _| !h.service.snapshot().settings_loading && h.service.snapshot().system_info.is_some(),
        "the settings load to fail and the system probe to answer",
    );
    let snapshot = second.service.snapshot();
    assert!(snapshot.settings_error.is_some(), "the failure is shown");
    assert!(!snapshot.settings.ai_enabled, "the assistant stays off");
    assert!(!snapshot.settings.auto_save, "nothing new is saved");
    assert!(
        snapshot.settings.retain_history,
        "saved scans stay readable"
    );

    finish_scan(&mut second);
    second.pump_briefly();
    assert_eq!(
        stored_scans(directory.path()),
        KEPT,
        "no scan may be added or trimmed while the user's limit is unknown"
    );
    assert!(
        !second.service.snapshot().guidance.retained,
        "the new scan was not saved"
    );
    // Saving this document must not shrink History either.
    assert!(
        wfdiag_native_history::effective_history_limit(
            second.service.snapshot().settings.history_limit
        ) >= KEPT
    );
    second.shutdown(Duration::from_secs(5));
}

/// A settings file saved by a text editor with a byte-order mark is a
/// readable file: its values apply.
#[test]
fn a_settings_file_with_a_byte_order_mark_is_honoured() {
    let mocks = wfdiag_app::ports::mock::MockPorts::new();
    let mut document = b"\xEF\xBB\xBF".to_vec();
    document.extend_from_slice(br#"{"historyLimit":500,"aiEnabled":false,"autoSave":false}"#);
    mocks.settings_storage.seed(document);
    let harness = support::boot_with("settings_bom", mocks);
    let snapshot = harness.service.snapshot();
    assert_eq!(snapshot.settings_error, None);
    assert_eq!(snapshot.settings.history_limit, 500);
    assert!(!snapshot.settings.ai_enabled);
    assert!(!snapshot.settings.auto_save);
    harness.shutdown(Duration::from_secs(2));
}

/// An unreadable settings file is only repaired once the write is confirmed.
/// If the repairing save fails, the file is still corrupt: the next change
/// must repair it again instead of trying a field update against it.
#[test]
fn a_failed_repair_of_an_unreadable_settings_file_is_tried_again() {
    let mocks = wfdiag_app::ports::mock::MockPorts::new();
    mocks
        .settings_storage
        .seed(br#"{"historyLimit":500,"aiEnabled":false,"#.to_vec());
    mocks.settings_storage.fail_saves(true);
    let storage = mocks.settings_storage.clone();
    let mut h = support::start_with("settings_repair_retry", mocks, |config| config);
    assert!(
        h.service
            .dispatch(AppCommand::Start {
                startup_scan: false
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| !h.service.snapshot().settings_loading,
        "the settings load to fail",
    );

    let original_notifications = h.service.snapshot().settings.show_notifications;
    let edit = |h: &support::Harness| {
        let before = h.service.snapshot().settings.clone();
        let mut after = before.clone();
        after.show_notifications = !before.show_notifications;
        AppCommand::UpdateSetting(SettingsUpdate::Edit {
            before: Box::new(before),
            after: Box::new(after),
        })
    };

    // The repairing save fails: the disk is full.
    let command = edit(&h);
    assert!(h.service.dispatch(command).is_accepted());
    h.pump_for("the failed repair", |event| {
        matches!(event, AppEvent::Settings(SettingsEvent::Failed { .. }))
    });
    assert!(
        serde_json::from_slice::<serde_json::Value>(&storage.document().unwrap()).is_err(),
        "the file is still the corrupt one"
    );
    assert_eq!(
        h.service.snapshot().settings.show_notifications,
        original_notifications,
        "the change that was not saved is not shown as made"
    );

    // The disk has room again: the next change repairs the file.
    storage.fail_saves(false);
    let command = edit(&h);
    assert!(h.service.dispatch(command).is_accepted());
    h.pump_for("the repair", |event| {
        matches!(
            event,
            AppEvent::Settings(SettingsEvent::Saved { .. } | SettingsEvent::Updated { .. })
        )
    });
    let document: serde_json::Value =
        serde_json::from_slice(&storage.document().unwrap()).expect("a readable document");
    assert!(document.get("showNotifications").is_some(), "{document}");
    h.shutdown(Duration::from_secs(2));
}

/// The change that repairs an unreadable document takes effect like any other
/// change: it is compared with what was in force before it.
#[test]
fn the_edit_that_repairs_the_settings_file_takes_full_effect() {
    let mocks = wfdiag_app::ports::mock::MockPorts::new();
    mocks
        .settings_storage
        .seed(br#"{"historyLimit":500,"#.to_vec());
    let storage = mocks.settings_storage.clone();
    let mut h = support::start_with("settings_repair_effects", mocks, |config| config);
    assert!(
        h.service
            .dispatch(AppCommand::Start {
                startup_scan: false
            })
            .is_accepted()
    );
    h.pump_until(
        |h, _| !h.service.snapshot().settings_loading,
        "the settings load to fail",
    );
    let _ = h
        .service
        .dispatch(AppCommand::SetMonitorDemand { active: false });
    assert!(h.service.snapshot().monitor.paused, "nothing samples yet");
    let before = h.service.snapshot().settings.clone();
    let mut after = before.clone();
    after.proactive_monitoring = true;
    after.ai_enabled = true;
    after.preferred_ai_provider = "ollama".into();
    let edit = |before: &AppSettings, after: &AppSettings| {
        AppCommand::UpdateSetting(SettingsUpdate::Edit {
            before: Box::new(before.clone()),
            after: Box::new(after.clone()),
        })
    };

    // A repair that could not be written chooses no provider either.
    storage.fail_saves(true);
    assert!(h.service.dispatch(edit(&before, &after)).is_accepted());
    assert!(!h.service.snapshot().provider_loading);
    h.pump_for("the failed repair", |event| {
        matches!(event, AppEvent::Settings(SettingsEvent::Failed { .. }))
    });
    assert!(!h.service.snapshot().provider_loading);
    assert!(h.service.snapshot().monitor.paused);

    storage.fail_saves(false);
    assert!(h.service.dispatch(edit(&before, &after)).is_accepted());
    // Wait for the check itself: it can finish in the drain that reports the
    // save, and then nothing shows as loading.
    let applied = |event: &AppEvent| {
        matches!(event, AppEvent::Provider(ProviderEvent::PreferenceApplied { preference, .. })
            if preference == "ollama")
    };
    let saved = |event: &AppEvent| matches!(event, AppEvent::Settings(SettingsEvent::Saved { .. }));
    let events = h.pump_until(
        |_, events| events.iter().any(applied) && events.iter().any(saved),
        "the repair and the check of the chosen provider",
    );
    assert!(
        events.iter().position(saved) < events.iter().position(applied),
        "the provider is chosen only once the repair is stored"
    );
    let view = h.service.snapshot();
    assert!(!view.monitor.paused, "background sampling started");
    assert_eq!(view.settings.preferred_ai_provider, "ollama");
    h.shutdown(Duration::from_secs(2));
}
