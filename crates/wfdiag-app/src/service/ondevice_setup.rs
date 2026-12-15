//! Windows AI preparation. A probe or an AI intent cannot approve a download.
use super::{AppService, DispatchOutcome, Internal, RejectReason, RequestId};
use crate::SnapshotChanges;
use crate::snapshot_ai::{LocalSetup, OnDeviceSetup};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use wfdiag_native_phi::{OnDeviceModelEngine as Engine, PreparationStage};

// The retail worker can spend ten minutes provisioning and two creating the
// model. Preview creation is bounded at ten minutes. Leave headroom for both.
const SETUP_LIMIT: Duration = Duration::from_mins(13);

pub(super) enum Reply {
    Tested(RequestId, Result<wfdiag_native_phi::WindowsAiTest, String>),
    Progress(RequestId, PreparationStage),
    Done(RequestId, Result<(), String>),
}

#[derive(Default)]
pub(super) struct SetupState {
    active: Option<(RequestId, Engine, CancellationToken)>,
}

impl SetupState {
    pub(super) fn cancel(&self) {
        if let Some((_, _, token)) = &self.active {
            token.cancel();
        }
    }
}

impl AppService {
    fn show_ondevice(&mut self, state: OnDeviceSetup) {
        self.snapshot.provider_setup.ondevice_setup = state;
        self.queue.mark_changes(SnapshotChanges::PROVIDERS);
    }

    fn ondevice_eligibility(&self, engine: Engine) -> Result<(), RejectReason> {
        if engine == Engine::AionInstruct && !wfdiag_native_ai_provider::PREVIEW_ENABLED {
            return Err(RejectReason::Invalid {
                detail: wfdiag_native_ai_provider::PREVIEW_DISABLED.into(),
            });
        }
        if !self.can_switch_assistant()
            || matches!(
                self.snapshot.provider_setup.local_setup,
                LocalSetup::Checking
                    | LocalSetup::Running(_)
                    | LocalSetup::Saving
                    | LocalSetup::Cancelling
            )
        {
            return Err(RejectReason::Busy {
                detail: "Finish the other setup or AI request first.".into(),
            });
        }
        if !self.ports.provider_backend.has_package_identity() {
            return Err(RejectReason::NotReady {
                detail: wfdiag_native_ai_provider::PHI_SILICA_STORE_REQUIRED.into(),
            });
        }
        let status = self
            .snapshot
            .provider_status
            .as_ref()
            .filter(|_| !self.snapshot.provider_loading)
            .ok_or_else(|| RejectReason::NotReady {
                detail: "Wait for the provider check and try again.".into(),
            })?;
        let (available, reason) = match engine {
            Engine::PhiSilica => (status.phi_silica_available, &status.phi_silica_message),
            Engine::AionInstruct => (status.aion_available, &status.aion_message),
        };
        if !available {
            return Err(RejectReason::NotReady {
                detail: reason.clone().unwrap_or_else(|| {
                    format!("{} is unavailable on this PC.", engine.display_name())
                }),
            });
        }
        Ok(())
    }

    pub(super) fn test_windows_ai(&mut self) -> DispatchOutcome {
        let engine = Engine::PhiSilica;
        if let Err(reason) = self.ondevice_eligibility(engine) {
            return DispatchOutcome::Rejected(reason);
        }
        if !self
            .snapshot
            .provider_status
            .as_ref()
            .is_some_and(|s| s.phi_silica_ready)
        {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Prepare Windows AI before testing it.".into(),
            });
        }
        let Some(id) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let cancel = CancellationToken::new();
        self.ondevice_setup.active = Some((id, engine, cancel.clone()));
        self.show_ondevice(OnDeviceSetup::Testing);
        let backend = Arc::clone(&self.ports.ondevice_setup);
        let tx = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        self.spawn(async move {
            let result=tokio::select! {
                biased;
                ()=cancel.cancelled()=>Err("Windows AI test cancelled.".into()),
                result=tokio::time::timeout(Duration::from_mins(5),backend.test_local(cancel.clone()))=>
                    result.unwrap_or_else(|_|{
                        cancel.cancel();
                        Err("Windows AI did not finish the local test in five minutes. Try again.".into())
                    }),
            };
            let _=tx.send(Internal::OnDeviceSetup(Reply::Tested(id,result)));
            queue.wake();
        });
        DispatchOutcome::accepted_request(id)
    }

    pub(super) fn review_ondevice_setup(&mut self, engine: Engine) -> DispatchOutcome {
        if let Err(reason) = self.ondevice_eligibility(engine) {
            return DispatchOutcome::Rejected(reason);
        }
        self.show_ondevice(OnDeviceSetup::Review(engine));
        DispatchOutcome::accepted()
    }

    pub(super) fn confirm_ondevice_setup(&mut self, engine: Engine) -> DispatchOutcome {
        if self.snapshot.provider_setup.ondevice_setup != OnDeviceSetup::Review(engine) {
            return DispatchOutcome::Rejected(RejectReason::NotReady {
                detail: "Review the on-device download before confirming.".into(),
            });
        }
        if let Err(reason) = self.ondevice_eligibility(engine) {
            self.show_ondevice(OnDeviceSetup::Idle);
            return DispatchOutcome::Rejected(reason);
        }
        let Some(request) = self.requests.issue() else {
            return DispatchOutcome::Rejected(RejectReason::IdentityExhausted);
        };
        let cancel = CancellationToken::new();
        self.ondevice_setup.active = Some((request, engine, cancel.clone()));
        self.show_ondevice(OnDeviceSetup::Running(engine, PreparationStage::Checking));
        let backend = Arc::clone(&self.ports.ondevice_setup);
        let tx = self.internal_tx.clone();
        let queue = Arc::clone(&self.queue);
        self.spawn(async move {
            let updates = tx.clone();
            let wake = Arc::clone(&queue);
            let progress = Arc::new(move |stage| {
                let _ = updates.send(Internal::OnDeviceSetup(Reply::Progress(request, stage)));
                wake.wake();
            });
            let result = tokio::select! {
                biased;
                () = cancel.cancelled() => Err("Preparation cancelled.".into()),
                result = tokio::time::timeout(SETUP_LIMIT, backend.provision(engine, progress, cancel.clone())) =>
                    result.unwrap_or_else(|_| {
                        cancel.cancel();
                        Err("Preparation timed out. Check Windows Update and retry.".into())
                    }),
            };
            let _ = tx.send(Internal::OnDeviceSetup(Reply::Done(request, result)));
            queue.wake();
        });
        DispatchOutcome::accepted_request(request)
    }

    pub(super) fn cancel_ondevice_setup(&mut self) -> DispatchOutcome {
        if let Some((_, engine, token)) = &self.ondevice_setup.active {
            token.cancel();
            self.show_ondevice(OnDeviceSetup::Cancelling(*engine));
        } else {
            self.show_ondevice(OnDeviceSetup::Idle);
        }
        DispatchOutcome::accepted()
    }

    pub(super) fn apply_ondevice_setup(&mut self, reply: Reply) {
        let (Reply::Progress(id, _) | Reply::Done(id, _) | Reply::Tested(id, _)) = &reply;
        let Some((active, engine, _)) = &self.ondevice_setup.active else {
            return;
        };
        if active != id || self.terminating {
            return;
        }
        let engine = *engine;
        let cancelling = matches!(
            self.snapshot.provider_setup.ondevice_setup,
            OnDeviceSetup::Cancelling(_)
        );
        match reply {
            Reply::Tested(_, result) => {
                self.ondevice_setup.active = None;
                self.show_ondevice(OnDeviceSetup::TestResult(if cancelling {
                    Err("Windows AI test cancelled.".into())
                } else {
                    result
                }));
            }
            Reply::Progress(_, stage) => {
                if !cancelling {
                    self.show_ondevice(OnDeviceSetup::Running(engine, stage));
                }
            }
            Reply::Done(_, result) => {
                self.ondevice_setup.active = None;
                self.show_ondevice(if cancelling {
                    OnDeviceSetup::Notice(engine, "Cancelled. Windows may keep downloaded files. Your provider choice is unchanged.".into())
                } else {
                    match result {
                        Ok(()) => OnDeviceSetup::Loaded(engine),
                        Err(message) => OnDeviceSetup::Notice(engine, message),
                    }
                });
                // Never synthesize provider availability, even after a successful load.
                if !self.request_provider_status().is_accepted() {
                    self.show_ondevice(OnDeviceSetup::Notice(
                        engine,
                        "Could not refresh Windows AI status. Check providers again.".into(),
                    ));
                }
            }
        }
    }
}
