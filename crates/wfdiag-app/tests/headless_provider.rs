//! AI provider status, the on-device preference gate, and the cache control.

mod support;

use std::time::Duration;
use support::{boot, boot_with};
use wfdiag_app::ports::mock::MockPorts;
use wfdiag_app::{AppCommand, AppEvent, ProviderEvent, RejectReason};
use wfdiag_native_ai_provider::{AIProvider, AIProviderPreference, ProviderProbeSnapshot};

#[test]
fn a_status_refresh_projects_the_backend_probes() {
    let mocks = MockPorts::new();
    mocks.provider_backend.set_probes(ProviderProbeSnapshot {
        ollama_endpoint: Some("http://127.0.0.1:11434".to_string()),
        ..ProviderProbeSnapshot::default()
    });
    let mut harness = boot_with("provider_status", mocks);
    assert!(
        harness
            .service
            .dispatch(AppCommand::RequestProviderStatus)
            .is_accepted()
    );
    let events = harness.pump_for("the provider status", |event| {
        matches!(event, AppEvent::Provider(ProviderEvent::Status(_)))
    });
    let AppEvent::Provider(ProviderEvent::Status(status)) = events
        .iter()
        .find(|event| matches!(event, AppEvent::Provider(ProviderEvent::Status(_))))
        .expect("a status arrived")
    else {
        unreachable!("filtered above")
    };
    assert_eq!(status.active_provider, AIProvider::Ollama);
    assert!(
        status
            .providers
            .iter()
            .any(|row| row.id == AIProvider::Ollama && row.available)
    );
    assert!(!harness.service.snapshot().provider_loading);
    assert_eq!(
        harness
            .service
            .snapshot()
            .provider_status
            .as_ref()
            .map(|status| status.active_provider),
        Some(AIProvider::Ollama)
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn phi_silica_cannot_be_selected_before_a_probe_or_when_it_is_not_ready() {
    let mut harness = boot("provider_phi_gate");
    // No status yet: the gate refuses rather than guessing.
    let outcome = harness.service.dispatch(AppCommand::SetProviderPreference {
        preference: "phi_silica".to_string(),
    });
    assert!(matches!(
        outcome.rejection(),
        Some(RejectReason::Invalid { .. })
    ));
    let events = harness.pump_briefly();
    assert!(
        events.iter().any(|event| matches!(
            event,
            AppEvent::Provider(ProviderEvent::PreferenceRejected { .. })
        )),
        "the host is told why the selection was refused"
    );
    assert_eq!(
        harness.mocks.provider_backend.preference(),
        AIProviderPreference::default(),
        "no preference reached the backend"
    );

    // A probe that reports Phi as unavailable keeps the gate closed.
    harness.service.dispatch(AppCommand::RequestProviderStatus);
    harness.pump_for("the provider status", |event| {
        matches!(event, AppEvent::Provider(ProviderEvent::Status(_)))
    });
    assert!(
        harness
            .service
            .dispatch(AppCommand::SetProviderPreference {
                preference: "phi_silica".to_string(),
            })
            .rejection()
            .is_some()
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn a_valid_preference_is_applied_and_answered_with_the_new_status() {
    let mocks = MockPorts::new();
    mocks.provider_backend.set_probes(ProviderProbeSnapshot {
        ollama_endpoint: Some("http://127.0.0.1:11434".to_string()),
        ..ProviderProbeSnapshot::default()
    });
    let mut harness = boot_with("provider_preference", mocks);
    assert!(
        harness
            .service
            .dispatch(AppCommand::SetProviderPreference {
                preference: "ollama".to_string(),
            })
            .is_accepted()
    );
    let events = harness.pump_for("the applied preference", |event| {
        matches!(
            event,
            AppEvent::Provider(ProviderEvent::PreferenceApplied { .. })
        )
    });
    assert!(events.iter().any(|event| matches!(
        event,
        AppEvent::Provider(ProviderEvent::PreferenceApplied { preference, status })
            if preference == "ollama" && status.preferred_provider == AIProvider::Ollama
    )));
    assert_eq!(
        harness.mocks.provider_backend.preference(),
        AIProviderPreference::Ollama
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn clearing_the_ai_cache_reaches_the_backend() {
    let mut harness = boot("provider_cache");
    assert!(
        harness
            .service
            .dispatch(AppCommand::ClearAiCache {
                session_id: Some("chat-1".to_string()),
            })
            .is_accepted()
    );
    harness.pump_for("the cache acknowledgement", |event| {
        matches!(event, AppEvent::Provider(ProviderEvent::CacheCleared))
    });
    assert_eq!(
        harness.mocks.provider_backend.cleared_caches(),
        [Some("chat-1".to_string())]
    );
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn the_ollama_model_list_is_forwarded_verbatim() {
    let mocks = MockPorts::new();
    mocks
        .provider_backend
        .set_ollama_models(Ok(vec!["llama3.3".to_string(), "qwen3".to_string()]));
    let mut harness = boot_with("provider_models", mocks);
    assert!(
        harness
            .service
            .dispatch(AppCommand::ListOllamaModels)
            .is_accepted()
    );
    let events = harness.pump_for("the model list", |event| {
        matches!(event, AppEvent::Provider(ProviderEvent::OllamaModels(_)))
    });
    assert!(events.iter().any(|event| matches!(
        event,
        AppEvent::Provider(ProviderEvent::OllamaModels(models)) if models == &["llama3.3", "qwen3"]
    )));
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn only_the_ready_ondevice_model_can_be_selected() {
    for aion in [false, true] {
        let mocks = MockPorts::new();
        mocks.provider_backend.set_package_identity(true);
        mocks.provider_backend.set_probes(ProviderProbeSnapshot {
            aion_available: aion,
            aion_ready: aion,
            phi_silica_available: !aion,
            phi_silica_ready: !aion,
            ..ProviderProbeSnapshot::default()
        });
        let mut harness = boot_with("ondevice_preference", mocks);
        let (ready, unavailable, expected) = if aion {
            (
                "aion_instruct",
                "phi_silica",
                AIProviderPreference::AionInstruct,
            )
        } else {
            (
                "phi_silica",
                "aion_instruct",
                AIProviderPreference::PhiSilica,
            )
        };
        // Even a model that will probe ready must wait for the probe.
        assert!(
            harness
                .service
                .dispatch(AppCommand::SetProviderPreference {
                    preference: ready.to_string(),
                })
                .rejection()
                .is_some()
        );
        harness.service.dispatch(AppCommand::RequestProviderStatus);
        harness.pump_for("the on-device status", |event| {
            matches!(event, AppEvent::Provider(ProviderEvent::Status(_)))
        });
        let outcome = harness.service.dispatch(AppCommand::SetProviderPreference {
            preference: unavailable.to_string(),
        });
        assert!(matches!(
            outcome.rejection(),
            Some(RejectReason::Invalid { .. })
        ));
        assert_eq!(
            harness.mocks.provider_backend.preference(),
            AIProviderPreference::Auto
        );
        if aion && !wfdiag_native_ai_provider::PREVIEW_ENABLED {
            assert!(
                harness
                    .service
                    .dispatch(AppCommand::SetProviderPreference {
                        preference: ready.into()
                    })
                    .rejection()
                    .is_some()
            );
            harness.shutdown(Duration::from_secs(2));
            continue;
        }
        assert!(
            harness
                .service
                .dispatch(AppCommand::SetProviderPreference {
                    preference: ready.to_string(),
                })
                .is_accepted()
        );
        harness.pump_for("the on-device preference", |event| {
            matches!(
                event,
                AppEvent::Provider(ProviderEvent::PreferenceApplied { .. })
            )
        });
        assert_eq!(harness.mocks.provider_backend.preference(), expected);
        harness.shutdown(Duration::from_secs(2));
    }
}

#[test]
fn set_provider_preference_updates_and_persists_settings_snapshot() {
    let mocks = MockPorts::new();
    mocks.provider_backend.set_probes(ProviderProbeSnapshot {
        ollama_endpoint: Some("http://127.0.0.1:11434".to_string()),
        ..ProviderProbeSnapshot::default()
    });
    let mut harness = boot_with("provider_pref_persists", mocks);
    assert!(
        harness
            .service
            .dispatch(AppCommand::SetProviderPreference {
                preference: "ollama".to_string(),
            })
            .is_accepted()
    );
    harness.pump_for("the applied preference", |event| {
        matches!(
            event,
            AppEvent::Provider(ProviderEvent::PreferenceApplied { .. })
        )
    });
    assert_eq!(
        harness.service.snapshot().settings.preferred_ai_provider,
        "ollama"
    );
    harness.pump_for("the persisted settings update", |event| {
        matches!(
            event,
            AppEvent::Settings(wfdiag_app::SettingsEvent::Updated { settings })
                if settings.preferred_ai_provider == "ollama"
        )
    });
    harness.shutdown(Duration::from_secs(2));
}

#[test]
fn update_setting_provider_and_model_syncs_provider_runtime() {
    let mocks = MockPorts::new();
    mocks.provider_backend.set_probes(ProviderProbeSnapshot {
        openai_available: true,
        ollama_endpoint: Some("http://127.0.0.1:11434".to_string()),
        ..ProviderProbeSnapshot::default()
    });
    let mut harness = boot_with("provider_setting_sync", mocks);
    assert!(
        harness
            .service
            .dispatch(AppCommand::UpdateSetting(
                wfdiag_native_settings::SettingsUpdate::PreferredAiProvider("openai".to_string())
            ))
            .is_accepted()
    );
    harness.pump_for("provider preference applied from setting update", |event| {
        matches!(
            event,
            AppEvent::Provider(ProviderEvent::PreferenceApplied { preference, status })
                if preference == "openai" && status.active_provider == AIProvider::OpenAI
        )
    });
    assert_eq!(
        harness.mocks.provider_backend.preference(),
        AIProviderPreference::OpenAI
    );

    assert!(
        harness
            .service
            .dispatch(AppCommand::UpdateSetting(
                wfdiag_native_settings::SettingsUpdate::ProviderModel {
                    provider: "openai".to_string(),
                    model: Some("gpt-5.4".to_string()),
                }
            ))
            .is_accepted()
    );
    harness.pump_for("provider status refreshed after model update", |event| {
        matches!(event, AppEvent::Provider(ProviderEvent::Status(_)))
    });
    assert_eq!(
        harness.service.snapshot().settings.open_ai_model.as_deref(),
        Some("gpt-5.4")
    );
    harness.shutdown(Duration::from_secs(2));
}

#[cfg(not(feature = "validation"))]
#[test]
fn retired_preview_settings_wait_for_a_deliberate_replacement() {
    let mocks = MockPorts::new();
    let settings = wfdiag_native_settings::AppSettings {
        preferred_ai_provider: "aion_instruct".into(),
        ..Default::default()
    };
    mocks
        .settings_storage
        .seed(serde_json::to_vec(&settings).unwrap());
    mocks.provider_backend.set_probes(ProviderProbeSnapshot {
        aion_ready: true,
        aion_available: true,
        openai_available: true,
        ..Default::default()
    });
    let mut h = support::boot_ai_with("retired_preview", mocks);
    for cmd in [
        AppCommand::ChatSend {
            prompt: "Help".into(),
        },
        AppCommand::GenerateReport {
            force_refresh: true,
        },
        AppCommand::GenerateFixPlan,
        AppCommand::PrioritizeIssues {
            force_refresh: true,
        },
    ] {
        let result = h.service.dispatch(cmd);
        assert!(
            matches!(result.rejection(),Some(RejectReason::NotReady{detail}) if detail.contains("developer preview"))
        );
    }
    assert_eq!(
        h.service.snapshot().settings.preferred_ai_provider,
        "aion_instruct"
    );
    assert!(
        h.service
            .dispatch(AppCommand::SetProviderPreference {
                preference: "auto".into()
            })
            .is_accepted()
    );
    h.pump_for("switch", |event| {
        matches!(
            event,
            AppEvent::Provider(ProviderEvent::PreferenceApplied { .. })
        )
    });
    assert_eq!(h.service.snapshot().settings.preferred_ai_provider, "auto");
    h.shutdown(Duration::from_secs(2));
}

#[test]
fn a_refresh_cannot_discard_an_already_accepted_preference() {
    let mut h = support::boot_ai("preference_and_refresh");
    assert!(
        h.service
            .dispatch(AppCommand::SetProviderPreference {
                preference: "openai".into(),
            })
            .is_accepted()
    );
    // A second UI surface opening can request status before the first drain.
    assert!(
        h.service
            .dispatch(AppCommand::RequestProviderStatus)
            .is_accepted()
    );
    let events = h.pump_until(
        |h, _| !h.service.snapshot().provider_loading,
        "provider selection and overlapping refresh",
    );
    assert_eq!(
        h.mocks.provider_backend.preference(),
        AIProviderPreference::OpenAI
    );
    assert_eq!(
        h.service.snapshot().settings.preferred_ai_provider,
        "openai"
    );
    assert_eq!(
        h.service
            .snapshot()
            .provider_status
            .as_ref()
            .unwrap()
            .active_provider,
        AIProvider::OpenAI
    );
    assert!(events.iter().any(|e| matches!(
        e,
        AppEvent::Provider(ProviderEvent::PreferenceApplied { preference, .. })
            if preference == "openai"
    )));
    h.pump_until(
        |h, _| {
            h.mocks.settings_storage.document().is_some_and(|bytes| {
                serde_json::from_slice::<wfdiag_native_settings::AppSettings>(&bytes)
                    .is_ok_and(|s| s.preferred_ai_provider == "openai")
            })
        },
        "persisted provider selection",
    );
    let mut next = MockPorts::new();
    next.settings_storage = h.mocks.settings_storage.clone();
    h.shutdown(Duration::from_secs(2));
    let reopened = boot_with("preference_reopened", next);
    assert_eq!(
        reopened.service.snapshot().settings.preferred_ai_provider,
        "openai"
    );
    reopened.shutdown(Duration::from_secs(2));
}

#[test]
fn only_the_last_explicit_choice_survives_interleaved_probes() {
    let mut h = support::boot_ai("last_preference");
    for preference in ["openai", "ollama"] {
        assert!(
            h.service
                .dispatch(AppCommand::SetProviderPreference {
                    preference: preference.into()
                })
                .is_accepted()
        );
        assert!(
            h.service
                .dispatch(AppCommand::RequestProviderStatus)
                .is_accepted()
        );
    }
    let events = h.pump_until(
        |h, _| !h.service.snapshot().provider_loading,
        "overlapping provider choices",
    );
    let applied: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            AppEvent::Provider(ProviderEvent::PreferenceApplied { preference, .. }) => {
                Some(preference.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(applied, ["ollama"]);
    assert_eq!(
        h.service.snapshot().settings.preferred_ai_provider,
        "ollama"
    );
    h.shutdown(Duration::from_secs(2));
}
