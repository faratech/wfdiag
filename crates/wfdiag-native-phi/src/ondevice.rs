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

/// The local test has no prompt, transcript, tool, account or settings input.
pub const LOCAL_TEST_QUESTION: &str = "What is two plus two? Answer in one short sentence.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsAiTest {
    pub model: Option<String>,
    pub first_text_ms: u128,
    pub completed_ms: u128,
}

impl WindowsAiTest {
    #[must_use]
    pub fn summary(&self) -> String {
        let model = self.model.as_deref().unwrap_or("Model name unavailable");
        format!(
            "Windows AI (on device) · {model}\nFirst text in {} ms · completed in {} ms. This fresh test used no scan or conversation.",
            self.first_text_ms, self.completed_ms
        )
    }
}

/// The fixed prompt goes straight to the installed retail model. No provider
/// resolver, conversation, network, response cache or download port is involved.
async fn test_installed_model(cancel: CancellationToken) -> Result<WindowsAiTest, String> {
    let engine = OnDeviceModelEngine::PhiSilica;
    let started = std::time::Instant::now();
    let load_cancel = cancel.clone();
    let context = crate::prepare_model_context(engine, move || load_cancel.is_cancelled()).await?;
    let generate_cancel = cancel.clone();
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let response = generate_prepared(
        engine,
        LOCAL_TEST_QUESTION,
        Some(context.clone()),
        move || generate_cancel.is_cancelled(),
        Some(tx),
    );
    measure_test(response, rx, cancel, started, context.label).await
}

async fn measure_test(
    response: impl std::future::Future<Output = Result<String, GenerationFailure>>,
    mut deltas: tokio::sync::mpsc::Receiver<String>,
    cancel: CancellationToken,
    started: std::time::Instant,
    model: Option<String>,
) -> Result<WindowsAiTest, String> {
    tokio::pin!(response);
    let mut first = None;
    let mut open = true;
    loop {
        tokio::select! {
            biased;
            ()=cancel.cancelled()=>return Err("Windows AI test cancelled.".into()),
            chunk=deltas.recv(), if open=>{
                if let Some(text)=chunk {
                    if first.is_none() && !text.trim().is_empty(){first=Some(started.elapsed().as_millis());}
                } else {open=false;}
            }
            answer=&mut response=>{
                let answer=answer.map_err(GenerationFailure::into_message)?;
                if answer.trim().is_empty() {return Err("Windows AI returned no final text. Check the model and try again.".into());}
                let completed_ms=started.elapsed().as_millis();
                return Ok(WindowsAiTest {model,first_text_ms:first.unwrap_or(completed_ms),completed_ms});
            }
        }
    }
}

/// Only an explicitly confirmed setup request uses this port. Normal
/// inference may load an installed retail model but cannot provision it.
pub trait OnDeviceSetupBackend: Send + Sync {
    fn test_local(
        &self,
        cancel: CancellationToken,
    ) -> BackendFuture<'_, Result<WindowsAiTest, String>>;

    fn provision(
        &self,
        engine: OnDeviceModelEngine,
        progress: PreparationProgress,
        cancel: CancellationToken,
    ) -> BackendFuture<'_, Result<(), String>>;
}

impl OnDeviceSetupBackend for crate::WindowsPhiStatusSource {
    fn test_local(
        &self,
        cancel: CancellationToken,
    ) -> BackendFuture<'_, Result<WindowsAiTest, String>> {
        Box::pin(test_installed_model(cancel))
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_test_requires_final_text_and_never_stores_the_answer() {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                for (result, success) in [
                    (Ok("PRIVATE simulated answer".into()), true),
                    (Ok("   ".into()), false),
                    (Err(GenerationFailure::Refused("blocked".into())), false),
                ] {
                    let (tx, rx) = tokio::sync::mpsc::channel(1);
                    tx.send("PRIVATE partial".into()).await.unwrap();
                    drop(tx);
                    let summary = measure_test(
                        async { result },
                        rx,
                        CancellationToken::new(),
                        std::time::Instant::now(),
                        None,
                    )
                    .await;
                    assert_eq!(summary.is_ok(), success);
                    if let Ok(report) = summary {
                        assert!(report.first_text_ms <= report.completed_ms);
                        assert!(report.summary().contains("Model name unavailable"));
                        assert!(!report.summary().contains("PRIVATE"));
                    }
                }
            });
    }
}
