//! Two-phase local assistant setup. The service owns the inspected plan, so
//! a UI cannot swap a model or expand an approval into a different install.
use super::{AppService, DispatchOutcome, Internal, RejectReason, RequestId};
use crate::{SnapshotChanges, snapshot_ai::LocalSetup};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use wfdiag_native_ai_chat::ollama_setup::{Plan, Stage};
use wfdiag_native_ai_provider::OLLAMA_DEFAULT_ENDPOINT;
use wfdiag_native_settings::{AssistantChoice, SettingsUpdate};

pub(super) enum Reply {
    Inspected(RequestId, Result<Plan, String>),
    Progress(RequestId, Stage),
    Done(RequestId, Result<(), String>),
}

#[derive(Default)]
pub(super) struct SetupState {
    run: Option<(RequestId, CancellationToken)>,
    initial: Option<AssistantChoice>,
    selected: Option<AssistantChoice>,
    saving: Option<(u64, bool)>,
}
impl SetupState {
    pub(super) fn cancel(&self) {
        if let Some((_, cancel)) = &self.run {
            cancel.cancel();
        }
    }
}

fn busy() -> DispatchOutcome {
    DispatchOutcome::Rejected(RejectReason::Busy {
        detail: "Finish the active setup or AI request first.".into(),
    })
}
impl AppService {
    fn setup_view(&mut self, state: LocalSetup) {
        self.snapshot.provider_setup.local_setup = state;
        self.queue.mark_changes(SnapshotChanges::PROVIDERS);
    }

    pub(super) fn can_switch_assistant(&self) -> bool {
        !self.snapshot.provider_setup.ondevice_setup.busy()
            && self.snapshot.ai.review.is_none()
            && self.chat_pending.is_none()
            && self.chat_consent.is_none()
            && self.pending_intent.is_none()
            && self.analysis_pending.is_none()
            && self.report_pending.is_none()
            && self.prioritization_pending.is_none()
            && self.fix_plan_pending.is_none()
            && self.subscription_install_pending.is_none()
            && !self.snapshot.settings_loading
    }

    pub(super) fn prepare_local_setup(&mut self) -> DispatchOutcome {
        if self.local_setup.run.is_some()
            || self.local_setup.saving.is_some()
            || !self.can_switch_assistant()
        {
            return busy();
        }
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let backend = Arc::clone(&self.ports.ollama_setup);
        let cancel = CancellationToken::new();
        self.local_setup = SetupState {
            run: Some((request, cancel.clone())),
            initial: Some(AssistantChoice::from(&self.snapshot.settings)),
            ..SetupState::default()
        };
        self.setup_view(LocalSetup::Checking);
        let tx = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        self.spawn(async move{
            let result=tokio::select!{
                biased;
                ()=cancel.cancelled()=>Err("Setup cancelled.".into()),
                result=tokio::time::timeout(Duration::from_secs(12),backend.inspect())=>result.unwrap_or_else(|_|Err("Local setup check timed out. Check Ollama and retry.".into())),
            };
            let _=tx.send(Internal::Setup(Reply::Inspected(request,result)));
            queue.wake();
        });
        DispatchOutcome::accepted_request(request)
    }

    pub(super) fn confirm_local_setup(&mut self) -> DispatchOutcome {
        let LocalSetup::Review(plan) = self.snapshot.provider_setup.local_setup.clone() else {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Review the local setup offer before confirming.".into(),
            });
        };
        if !self.can_switch_assistant() {
            return busy();
        }
        if self.local_setup.initial.as_ref()
            != Some(&AssistantChoice::from(&self.snapshot.settings))
        {
            self.setup_view(LocalSetup::Notice(
                "Your AI settings changed. Review setup again.".into(),
            ));
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "Assistant settings changed.".into(),
            });
        }
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let cancel = CancellationToken::new();
        self.local_setup.run = Some((request, cancel.clone()));
        self.local_setup.selected = Some(AssistantChoice {
            enabled: true,
            preferred: "ollama".into(),
            model: Some(plan.model().into()),
            endpoint: Some(OLLAMA_DEFAULT_ENDPOINT.into()),
            network_grounding: false,
        });
        self.setup_view(LocalSetup::Running(Stage::Waiting));
        let tx = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        let backend = Arc::clone(&self.ports.ollama_setup);
        self.spawn(async move {
            let updates = tx.clone();
            let wake = Arc::clone(&queue);
            let progress = Arc::new(move |stage| {
                let _ = updates.send(Internal::Setup(Reply::Progress(request, stage)));
                wake.wake();
            });
            let result = backend.apply(plan, true, progress, cancel).await;
            let _ = tx.send(Internal::Setup(Reply::Done(request, result)));
            queue.wake();
        });
        DispatchOutcome::accepted_request(request)
    }

    pub(super) fn cancel_local_setup(&mut self) -> DispatchOutcome {
        if self.local_setup.saving.is_some() {
            return busy();
        }
        if self.local_setup.run.is_some() {
            self.local_setup.cancel();
            self.setup_view(LocalSetup::Cancelling);
        } else {
            self.local_setup = SetupState::default();
            self.setup_view(LocalSetup::Idle);
        }
        DispatchOutcome::accepted()
    }

    pub(super) fn apply_local_setup(&mut self, reply: Reply) {
        let (Reply::Inspected(id, _) | Reply::Progress(id, _) | Reply::Done(id, _)) = &reply;
        let Some((current, cancel)) = &self.local_setup.run else {
            return;
        };
        if current != id {
            return;
        }
        if let Reply::Progress(_, stage) = reply {
            if !cancel.is_cancelled() {
                self.setup_view(LocalSetup::Running(stage));
            }
            return;
        }
        let cancelled = cancel.is_cancelled();
        self.local_setup.run = None;
        if cancelled {
            self.setup_view(if matches!(reply,Reply::Inspected(..)){LocalSetup::Idle}else{
                LocalSetup::Notice("Cancelled. Completed installs or model files may remain. Your provider was not changed.".into())
            });
            return;
        }
        match reply {
            Reply::Inspected(_, Ok(plan)) => self.setup_view(LocalSetup::Review(plan)),
            Reply::Inspected(_, Err(error)) | Reply::Done(_, Err(error)) => {
                self.setup_view(LocalSetup::Notice(error));
            }
            Reply::Done(_, Ok(())) => {
                if self.can_switch_assistant() {
                    let _ = self.write_assistant_choice(false);
                } else {
                    self.setup_view(LocalSetup::Notice("The model is ready. Finish the active request and retry setup to select it.".into()));
                }
            }
            Reply::Progress(..) => {}
        }
    }

    pub(super) fn undo_local_setup(&mut self) -> DispatchOutcome {
        if !matches!(
            self.snapshot.provider_setup.local_setup,
            LocalSetup::Ready(_)
        ) || !self.can_switch_assistant()
        {
            return busy();
        }
        self.write_assistant_choice(true)
    }

    fn write_assistant_choice(&mut self, undo: bool) -> DispatchOutcome {
        let (Some(initial), Some(selected)) =
            (&self.local_setup.initial, &self.local_setup.selected)
        else {
            return busy();
        };
        let (expected, next) = if undo {
            (selected, initial)
        } else {
            (initial, selected)
        };
        if *expected != AssistantChoice::from(&self.snapshot.settings) {
            self.setup_view(LocalSetup::Notice(
                "Preserved a newer assistant preference. Choose your provider in Settings.".into(),
            ));
            return DispatchOutcome::Rejected(RejectReason::Invalid {
                detail: "The assistant selection changed.".into(),
            });
        }
        let result = self.settings_update(SettingsUpdate::SwitchAssistant {
            expected: Box::new(expected.clone()),
            next: Box::new(next.clone()),
        });
        if let DispatchOutcome::Accepted {
            request: Some(request),
        } = &result
        {
            self.local_setup.saving = Some((request.get(), undo));
            self.setup_view(LocalSetup::Saving);
        } else {
            self.setup_view(LocalSetup::Notice(
                "Could not save the assistant settings.".into(),
            ));
        }
        result
    }

    pub(super) fn setup_setting_result(&mut self, request: u64, error: Option<String>) {
        let Some((current, undo)) = self.local_setup.saving else {
            return;
        };
        if current != request {
            return;
        }
        self.local_setup.saving = None;
        if let Some(error) = error {
            self.setup_view(LocalSetup::Notice(error));
            return;
        }
        let _ = self.chat_reset();
        self.queue.mark_changes(SnapshotChanges::AI_CHAT);
        if undo {
            self.local_setup = SetupState::default();
            self.setup_view(LocalSetup::Notice(
                "Previous assistant settings restored. Installed files were left in place.".into(),
            ));
        } else {
            let model = self
                .snapshot
                .settings
                .ollama_model
                .clone()
                .unwrap_or_default();
            self.setup_view(LocalSetup::Ready(model));
        }
    }
}
