use crate::{GenerationFailure, OnDeviceModelEngine};

use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use wfdiag_native_ai_provider::BackendFuture;

/// The preparation UI reports real stages. Windows does not promise a
/// download size or a monotonically increasing progress percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreparationStage {
    Checking,
    Provisioning,
    Loading,
}

impl PreparationStage {
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Checking => "Checking package identity and Windows AI availability…",
            Self::Provisioning => "Preparing Windows AI components. Windows may download files…",
            Self::Loading => "Loading and verifying the on-device model…",
        }
    }
}

pub type PreparationProgress = Arc<dyn Fn(PreparationStage) + Send + Sync>;

/// Only an explicitly confirmed setup request uses this port. Normal
/// inference may load an installed retail model but cannot provision it.
pub trait OnDeviceSetupBackend: Send + Sync {
    fn provision(
        &self,
        engine: OnDeviceModelEngine,
        progress: PreparationProgress,
        cancel: CancellationToken,
    ) -> BackendFuture<'_, Result<(), String>>;
}

impl OnDeviceSetupBackend for crate::WindowsPhiStatusSource {
    fn provision(
        &self,
        engine: OnDeviceModelEngine,
        progress: PreparationProgress,
        cancel: CancellationToken,
    ) -> BackendFuture<'_, Result<(), String>> {
        Box::pin(load(engine, move || cancel.is_cancelled(), Some(progress)))
    }
}

/// Prepare the selected backend before starting the inference deadline.
/// Dropping this future also cancels outstanding native work.
pub async fn prepare_ondevice(
    engine: OnDeviceModelEngine,
    cancel: impl Fn() -> bool + Send + 'static,
) -> Result<(), String> {
    load(engine, cancel, None).await
}

#[cfg_attr(not(windows), allow(clippy::unused_async))] // The Windows worker is awaited only on Windows.
async fn load(
    engine: OnDeviceModelEngine,
    cancel: impl Fn() -> bool + Send + 'static,
    setup: Option<PreparationProgress>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        let abandoned = Abandoned::default();
        let dropped = abandoned.0.clone();
        tokio::task::spawn_blocking(move || {
            let cancel = || cancel() || dropped.load(std::sync::atomic::Ordering::Relaxed);
            match engine {
                #[cfg(feature = "validation")]
                OnDeviceModelEngine::AionInstruct => {
                    crate::aion::prepare(&cancel, setup.as_deref())
                }
                #[cfg(not(feature = "validation"))]
                OnDeviceModelEngine::AionInstruct => {
                    Err(wfdiag_native_ai_provider::PREVIEW_DISABLED.into())
                }
                OnDeviceModelEngine::PhiSilica => {
                    crate::runtime::prepare_cached_phi(&cancel, setup.as_deref())
                }
            }
        })
        .await
        .map_err(|e| format!("On-device preparation failed: {e}"))?
    }
    #[cfg(not(windows))]
    {
        let _ = (engine, cancel, setup);
        Err("On-device AI requires Windows".into())
    }
}

/// One-shot entry point used by analysis, prioritization and fix plans.
pub async fn generate_ondevice_response(
    engine: OnDeviceModelEngine,
    prompt: &str,
    cancel: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<String, GenerationFailure> {
    let cancel = std::sync::Arc::new(cancel);
    let preparation_cancel = cancel.clone();
    let model = crate::prepare_model_context(engine, move || preparation_cancel()).await?;
    generate_loaded_response(engine, &model, prompt, move || cancel()).await
}

/// Generate against the same model used to build the evidence and cache key.
pub async fn generate_loaded_response(
    engine: OnDeviceModelEngine,
    context: &wfdiag_native_ai_chat::OnDeviceContext,
    prompt: &str,
    cancel: impl Fn() -> bool + Send + 'static,
) -> Result<String, GenerationFailure> {
    generate_prepared(engine, prompt, Some(context.clone()), cancel, None).await
}

#[cfg_attr(not(windows), allow(clippy::unused_async))] // Same async API on unsupported hosts.
pub(crate) async fn generate_prepared(
    engine: OnDeviceModelEngine,
    prompt: &str,
    expected: Option<wfdiag_native_ai_chat::OnDeviceContext>,
    cancel: impl Fn() -> bool + Send + 'static,
    tx: Option<tokio::sync::mpsc::Sender<String>>,
) -> Result<String, GenerationFailure> {
    #[cfg(windows)]
    {
        let abandoned = Abandoned::default();
        let dropped = abandoned.0.clone();
        #[cfg(not(feature = "validation"))]
        if engine == OnDeviceModelEngine::AionInstruct {
            return Err(wfdiag_native_ai_provider::PREVIEW_DISABLED.into());
        }
        #[cfg(feature = "validation")]
        if engine == OnDeviceModelEngine::AionInstruct {
            let prompt = prompt.to_string();
            return tokio::task::spawn_blocking(move || {
                crate::aion::generate(
                    &prompt,
                    &|| cancel() || dropped.load(std::sync::atomic::Ordering::Relaxed),
                    tx,
                )
            })
            .await
            .map_err(|e| format!("Aion generation failed: {e}"))?;
        }
        crate::runtime::generate_response_streaming(
            prompt,
            expected,
            move || cancel() || dropped.load(std::sync::atomic::Ordering::Relaxed),
            tx,
        )
        .await
    }
    #[cfg(not(windows))]
    {
        let _ = (engine, prompt, expected, cancel, tx);
        Err("On-device AI requires Windows".into())
    }
}

#[cfg(windows)]
#[derive(Default)]
struct Abandoned(std::sync::Arc<std::sync::atomic::AtomicBool>);
#[cfg(windows)]
impl Drop for Abandoned {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
