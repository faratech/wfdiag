use crate::{GenerationFailure, OnDeviceModelEngine};

/// Prepare the selected backend before starting the inference deadline.
/// Dropping this future also cancels outstanding native work.
pub async fn prepare_ondevice(
    engine: OnDeviceModelEngine,
    cancel: impl Fn() -> bool + Send + 'static,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        let abandoned = Abandoned::default();
        let dropped = abandoned.0.clone();
        tokio::task::spawn_blocking(move || {
            let cancel = || cancel() || dropped.load(std::sync::atomic::Ordering::Relaxed);
            match engine {
                #[cfg(feature = "validation")]
                OnDeviceModelEngine::AionInstruct => crate::aion::prepare(&cancel),
                #[cfg(not(feature = "validation"))]
                OnDeviceModelEngine::AionInstruct => {
                    Err(wfdiag_native_ai_provider::PREVIEW_DISABLED.into())
                }
                OnDeviceModelEngine::PhiSilica => crate::runtime::prepare_cached_phi(&cancel),
            }
        })
        .await
        .map_err(|e| format!("On-device preparation failed: {e}"))?
    }
    #[cfg(not(windows))]
    {
        let _ = (engine, cancel);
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
    prepare_ondevice(engine, move || preparation_cancel()).await?;
    generate_prepared(engine, prompt, move || cancel(), None).await
}

#[cfg_attr(not(windows), allow(clippy::unused_async))] // Same async API on unsupported hosts.
pub(crate) async fn generate_prepared(
    engine: OnDeviceModelEngine,
    prompt: &str,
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
            move || cancel() || dropped.load(std::sync::atomic::Ordering::Relaxed),
            tx,
        )
        .await
    }
    #[cfg(not(windows))]
    {
        let _ = (engine, prompt, cancel, tx);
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
