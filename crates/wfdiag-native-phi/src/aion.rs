//! Aion preview backend. Its ABI is independent of retail Windows AI.
use crate::GenerationFailure;
use crate::aion_bindings::LanguageModel;
use crate::runtime::{attach_framework, enter_winrt_apartment};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};
use windows_core::Interface;
use windows_future::{AsyncOperationProgressHandler, AsyncStatus, IAsyncInfo};

const LOAD_TIMEOUT: Duration = Duration::from_mins(10);
const POLL_INITIAL: Duration = Duration::from_millis(20);
const POLL_MAX: Duration = Duration::from_millis(100);

fn next_poll_delay(current: Duration) -> Duration {
    (current * 2).min(POLL_MAX)
}
static MODEL: Mutex<Option<LanguageModel>> = Mutex::new(None);
const SETUP: &str = "Aion Preview needs the matching Microsoft preview framework, Windows App Runtime 2 and a supported Snapdragon, Intel Lunar Lake or AMD Ryzen AI Copilot+ NPU. Run the developer prerequisite check and Microsoft sample.";

pub(crate) fn prerequisites() -> Result<(), String> {
    if !crate::has_package_identity() {
        return Err("Use the registered WFDiag validation package for Aion Preview.".into());
    }
    // The CPU vendor selects a minimum SDK version only. The framework and
    // WinML validate the NPU and acquire the appropriate execution provider.
    let amd = cfg!(target_arch = "x86_64")
        && winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
            .open_subkey(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0")
            .and_then(|key| key.get_value::<String, _>("VendorIdentifier"))
            .is_ok_and(|vendor| vendor.eq_ignore_ascii_case("AuthenticAMD"));
    // Optional process dependencies preserve the production Runtime 2 pin.
    // Version fields are packed as major/minor/build/revision (16 bits each).
    attach_framework(
        "Microsoft.AionInstructPreview.Framework.1.0_8wekyb3d8bbwe",
        framework_floor(amd),
    )
    .map_err(|error| format!("{error}. {SETUP}"))?;
    Ok(())
}

const fn framework_floor(amd: bool) -> u64 {
    // 1.1.0.0 supports Snapdragon and Lunar Lake. AMD needs 1.1.0.2.
    (1_u64 << 48) | (1_u64 << 32) | if amd { 2 } else { 0 }
}

pub(crate) fn probe() -> Result<bool, String> {
    prerequisites()?;
    let _apartment = enter_winrt_apartment();
    crate::runtime::get_activation_factory_by_name::<crate::aion_bindings::ILanguageModelStatics>(
        "AionInstructPreview.Text.LanguageModel",
    )
    .map_err(|error| format!("Aion Preview activation failed: {error}. {SETUP}"))?;
    // The factory IID also exists in the incompatible 1.0 SDK.
    Ok(MODEL.try_lock().is_ok_and(|model| model.is_some()))
}

fn model_lock(
    cancel: &dyn Fn() -> bool,
) -> Result<MutexGuard<'static, Option<LanguageModel>>, String> {
    let deadline = Instant::now() + LOAD_TIMEOUT;
    let mut delay = POLL_INITIAL;
    loop {
        if cancel() {
            return Err("Aion operation cancelled".into());
        }
        match MODEL.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(_)) => {
                return Err("Aion model lock poisoned; restart WFDiag".into());
            }
            Err(TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err("Aion is busy; try again shortly".into());
                }
                std::thread::sleep(delay);
                delay = next_poll_delay(delay);
            }
        }
    }
}

pub(crate) fn prepare(
    cancel: &dyn Fn() -> bool,
    setup: Option<&(dyn Fn(crate::PreparationStage) + Send + Sync)>,
) -> Result<(), String> {
    let _apartment = enter_winrt_apartment();
    let mut cached = MODEL
        .try_lock()
        .map_err(|_| "The preview model is busy. Try again shortly.")?;
    if cached.is_some() {
        return Ok(());
    }
    // The preview framework can fetch a WinML execution provider on first
    // creation. Never start it from a probe, fallback or ordinary turn.
    let progress = setup.ok_or("Prepare the developer preview in Settings > Providers first.")?;
    prerequisites()?;
    if cancel() {
        return Err("Aion model preparation cancelled.".into());
    }
    progress(crate::PreparationStage::Loading);
    let op = LanguageModel::CreateAsync().map_err(|e| format!("Cannot load Aion: {e}. {SETUP}"))?;
    let info: IAsyncInfo = op.cast().map_err(|e| e.to_string())?;
    let deadline = Instant::now() + LOAD_TIMEOUT;
    let mut delay = POLL_INITIAL;
    loop {
        if cancel() || Instant::now() >= deadline {
            let _ = info.Cancel();
            return Err(if cancel() {
                "Aion model preparation cancelled"
            } else {
                "Aion model preparation timed out after 10 minutes"
            }
            .into());
        }
        match info.Status().map_err(|e| e.to_string())? {
            AsyncStatus::Completed => {
                let loaded = op
                    .GetResults()
                    .map_err(|e| format!("Aion model preparation failed: {e}. {SETUP}"))?;
                loaded
                    .cast::<crate::aion_bindings::ILanguageModel>()
                    .map_err(|_| "The installed Aion preview contract does not match SDK 1.1.1.")?;
                if cancel() {
                    let _ = loaded.Close();
                    return Err("Aion model preparation cancelled".into());
                }
                *cached = Some(loaded);
                return Ok(());
            }
            AsyncStatus::Started => {
                std::thread::sleep(delay);
                delay = next_poll_delay(delay);
            }
            _ => {
                return Err(format!(
                    "Aion model preparation failed: {:?}. {SETUP}",
                    info.ErrorCode()
                ));
            }
        }
    }
}

pub(crate) fn generate(
    prompt: &str,
    cancel: &dyn Fn() -> bool,
    tx: Option<tokio::sync::mpsc::Sender<String>>,
) -> Result<String, GenerationFailure> {
    let _apartment = enter_winrt_apartment();
    let mut cached = model_lock(cancel)?;
    let model = cached
        .as_ref()
        .ok_or("Aion needs preparation before inference")?;
    let result = generate_with_model(model, prompt, cancel, tx);
    // Keep request failures (including context overflow) isolated from future
    // requests, while preserving the loaded model across normal user cancels.
    if matches!(result, Err(GenerationFailure::Runtime(_)))
        && !cancel()
        && let Some(model) = cached.take()
    {
        let _ = model.Close();
    }
    result
}

fn generate_with_model(
    model: &LanguageModel,
    prompt: &str,
    cancel: &dyn Fn() -> bool,
    tx: Option<tokio::sync::mpsc::Sender<String>>,
) -> Result<String, GenerationFailure> {
    let op = model
        .GenerateResponseAsync(&prompt.into())
        .map_err(|e| e.to_string())?;
    let emitted = Arc::new(Mutex::new(crate::stream::StreamReconciler::default()));
    let progress = Arc::clone(&emitted);
    let progress_tx = tx.clone();
    op.SetProgress(&AsyncOperationProgressHandler::new(
        move |_, delta: windows_core::InRef<'_, windows_core::HSTRING>| {
            let mut state = progress.lock().map_err(|_| windows_core::Error::empty())?;
            // Never block a runtime callback on a full consumer queue. On failure,
            // remember the error and cancel from the polling thread.
            if let Some(tx) = &progress_tx {
                state.forward(&delta.to_string_lossy(), |text| send_delta(tx, text));
            }
            Ok(())
        },
    ))
    .map_err(|e| e.to_string())?;
    let response = crate::runtime::wait_for_async_with_progress_blocking_timeout(
        op,
        Duration::from_secs(150),
        "Aion generation",
        &|| cancel() || emitted.lock().map_or(true, |s| s.failed()),
    )?;
    let status = response.Status().map_err(|e| e.to_string())?;
    crate::runtime::check_response_status(status.0)?;
    let text = response
        .Text()
        .map_err(|e| e.to_string())?
        .to_string_lossy();
    if let Some(tx) = tx {
        let mut state = emitted.lock().map_err(|_| "Aion stream state poisoned")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        state.finish(&text, |text| {
            loop {
                if cancel() || Instant::now() >= deadline {
                    return Err("Aion stream cancelled or stalled".into());
                }
                if send_delta(&tx, text.clone())? {
                    return Ok(true);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })?;
    }
    Ok(text)
}

fn send_delta(tx: &tokio::sync::mpsc::Sender<String>, text: String) -> Result<bool, String> {
    match tx.try_send(text) {
        Ok(()) => Ok(true),
        Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => Ok(false),
        Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
            Err("Aion response consumer closed".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aion_bindings::LanguageModelResponseStatus;
    use crate::aion_bindings::{ILanguageModel, ILanguageModelStatics, ILanguageModelStatics_Vtbl};

    #[test]
    fn poll_delay_backs_off_to_cap() {
        assert_eq!(next_poll_delay(POLL_INITIAL), Duration::from_millis(40));
        assert_eq!(next_poll_delay(Duration::from_millis(80)), POLL_MAX);
        assert_eq!(next_poll_delay(POLL_MAX), POLL_MAX);
    }

    #[test]
    fn preview_contract_cannot_be_reinterpreted_as_retail() {
        assert_eq!(
            ILanguageModelStatics::IID,
            windows_core::GUID::from_u128(0xf37c8314_9118_5036_8f18_4a071bf9103d)
        );
        assert_eq!(
            ILanguageModel::IID,
            windows_core::GUID::from_u128(0x7d0da183_e790_5291_b280_94ef38b22e42)
        );
        assert_ne!(
            ILanguageModelStatics::IID,
            crate::windows_ai_bindings::ILanguageModelStatics::IID
        );
        assert_eq!(
            size_of::<ILanguageModelStatics_Vtbl>(),
            size_of::<windows_core::IInspectable_Vtbl>() + size_of::<usize>()
        );
        assert_eq!(
            size_of::<crate::aion_bindings::ILanguageModel_Vtbl>(),
            size_of::<windows_core::IInspectable_Vtbl>() + 6 * size_of::<usize>()
        );
        assert_eq!(super::framework_floor(true), 0x0001_0001_0000_0002);
        assert_eq!(super::framework_floor(false), 0x0001_0001_0000_0000);
        assert_eq!(LanguageModelResponseStatus::Error.0, 6);
        assert_eq!(LanguageModelResponseStatus::BlockedByPolicy.0, 2);
        assert_eq!(
            LanguageModelResponseStatus::PromptBlockedByContentModeration.0,
            4
        );
        assert_eq!(
            LanguageModelResponseStatus::ResponseBlockedByContentModeration.0,
            5
        );
        assert_eq!(LanguageModelResponseStatus::PromptLargerThanContext.0, 3);
    }
}
