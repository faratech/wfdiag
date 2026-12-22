//! Retail Microsoft.Windows.AI.Text on supported Windows devices.
//!
//! Windows App Runtime 2.6.4 supports token-free activation. Newer model
//! properties are optional and queried on the actual loaded object.

use crate::PhiError;
use serde::{Deserialize, Serialize};

/// Backend identity. The original wire IDs survive Windows model updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnDeviceModelEngine {
    AionInstruct,
    PhiSilica,
}

impl OnDeviceModelEngine {
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::AionInstruct => "Aion Instruct Preview",
            Self::PhiSilica => "Windows AI (on device)",
        }
    }
}

/// Response from checking on-device AI (Aion Instruct / Windows AI) availability
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhiSilicaStatus {
    pub available: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// Windows build number
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows_build: Option<u32>,
    /// Ready state from the API
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready_state: Option<String>,
    /// Detected on-device SLM model engine
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<OnDeviceModelEngine>,
}

pub type OnDeviceAiStatus = PhiSilicaStatus;

/// Runtime-measured prompt fit. Windows reports string lengths in UTF-16 code
/// units, so callers must not compare this value with UTF-8 bytes.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PhiPromptFit {
    pub input_utf16_units: u64,
    pub usable_utf16_units: u64,
    pub fits: bool,
}

impl PhiPromptFit {
    /// Bound retries even when the runtime supplies no useful estimate.
    /// Never treat a UTF-16 offset as a UTF-8 slicing index.
    #[must_use]
    pub fn reduced_budget(self, budget: usize, minimum: usize) -> Option<usize> {
        if self.fits || budget <= minimum {
            return None;
        }
        let excess = self
            .input_utf16_units
            .saturating_sub(self.usable_utf16_units);
        let reduction = usize::try_from(excess)
            .unwrap_or(usize::MAX)
            .max(budget.div_ceil(4));
        Some(budget.saturating_sub(reduction).max(minimum))
    }
}

/// Response from Windows AI analysis
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhiSilicaAnalysisResponse {
    pub analysis: String,
    pub diagnostics_run: Vec<String>,
    pub provider: String,
}

/// Get Windows build number
#[cfg(windows)]
fn get_windows_build() -> Option<u32> {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hklm
        .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        .ok()?;
    let build_str: String = key.get_value("CurrentBuildNumber").ok()?;
    build_str.parse().ok()
}

/// Get the Windows update build revision (UBR) — the number after the dot in
/// a full build string (e.g. `26200.7309`). Microsoft's Windows AI
/// requirements are sometimes stated down to this revision, but
/// `CurrentBuildNumber` alone can't distinguish an old vs. new servicing
/// update within the same major build; this is debug-log-only, not surfaced
/// in `PhiSilicaStatus` or any user-facing text.
#[cfg(windows)]
fn get_windows_ubr() -> Option<u32> {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hklm
        .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        .ok()?;
    key.get_value("UBR").ok()
}

// Keeps the process multi-threaded apartment alive for the whole run (#191).
//
// Every successful `RoInitialize` now has a matching `RoUninitialize` (see
// [`WinRtApartment`]), which means the apartment would otherwise be torn down
// the moment the last blocking-pool thread finished — taking the cached
// `LanguageModel` and the loaded AI DLLs with it. One dedicated, named thread
// initializes the MTA once and parks forever, so the apartment outlives every
// worker without serializing Phi work onto a single thread (status probes
// deliberately must not queue behind an in-flight generation).
#[cfg(windows)]
windows_link::link!("api-ms-win-core-winrt-l1-1-0.dll" "system" fn RoInitialize(init_type: i32) -> windows_core::HRESULT);
#[cfg(windows)]
windows_link::link!("api-ms-win-core-winrt-l1-1-0.dll" "system" fn RoUninitialize());
#[cfg(windows)]
const RO_INIT_MULTITHREADED: i32 = 1;

#[cfg(windows)]
fn ensure_mta_anchor() {
    static ANCHOR: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ANCHOR.get_or_init(|| {
        let started = std::thread::Builder::new()
            .name("wfdiag-phi-mta".to_string())
            .stack_size(64 * 1024)
            .spawn(|| {
                let hr = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
                if hr.is_ok() {
                    log_phi_silica("Phi MTA anchor thread holds the apartment");
                } else {
                    log_phi_silica(&format!(
                        "Phi MTA anchor could not initialize WinRT: 0x{:08X}",
                        hr.0.cast_unsigned()
                    ));
                }
                // The anchor exists purely to hold the apartment open; it never
                // runs Phi work and never exits (park can wake spuriously).
                loop {
                    std::thread::park();
                }
            });
        if let Err(error) = started {
            log_phi_silica(&format!(
                "Could not start the Phi MTA anchor thread: {error}"
            ));
        }
    });
}

/// RAII membership in the `WinRT` multi-threaded apartment for one thread (#191).
///
/// `RoInitialize` used to be fire-and-forget: its `HRESULT` was discarded, so a
/// thread that was already an STA (`RPC_E_CHANGED_MODE`) silently carried on as
/// if it had joined the MTA, and no call was ever balanced with
/// `RoUninitialize` — every retired `spawn_blocking` thread leaked an apartment
/// reference. COM requires one `RoUninitialize` per *successful* call,
/// including the `S_FALSE` "already initialized on this thread" case, which is
/// exactly what `owns_initialization` tracks.
#[cfg(windows)]
pub(super) struct WinRtApartment {
    owns_initialization: bool,
}

#[cfg(windows)]
impl Drop for WinRtApartment {
    fn drop(&mut self) {
        if self.owns_initialization {
            unsafe { RoUninitialize() };
        }
    }
}

/// Join the multi-threaded apartment for the lifetime of the returned guard.
///
/// Failure is tolerated rather than fatal, exactly as before: a thread that is
/// already an STA can still make these `WinRT` calls, and any other failure
/// surfaces through the specific API that needs the apartment. What changed is
/// that the outcome is inspected and logged instead of discarded, and only a
/// successful initialization is ever undone.
#[cfg(windows)]
pub(super) fn enter_winrt_apartment() -> WinRtApartment {
    ensure_mta_anchor();
    // S_OK (initialized by us) and S_FALSE (this thread was already in the
    // apartment) both come back as `Ok` from the binding and both take an
    // apartment reference, so both are released on drop.
    let hr = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if hr.is_ok() {
        WinRtApartment {
            owns_initialization: true,
        }
    } else if hr.0 == RPC_E_CHANGED_MODE {
        log_phi_silica(
            "Thread is already a single-threaded apartment (RPC_E_CHANGED_MODE); \
             continuing without changing it",
        );
        WinRtApartment {
            owns_initialization: false,
        }
    } else {
        log_phi_silica(&format!(
            "RoInitialize failed: 0x{:08X}",
            hr.0.cast_unsigned()
        ));
        WinRtApartment {
            owns_initialization: false,
        }
    }
}

/// `RPC_E_CHANGED_MODE`: the calling thread already belongs to a single-threaded
/// apartment, so the requested concurrency model was refused.
#[cfg(any(windows, test))]
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32.cast_signed();

/// `LanguageModel` creation is comparatively expensive and the runtime is most
/// reliable with one generation at a time. The generated `WinRT` type is
/// Send+Sync; the mutex serializes inference and lets us invalidate a model
/// after a genuine runtime failure without recreating it for every message.
#[cfg(windows)]
static LANGUAGE_MODEL_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<crate::windows_ai_bindings::LanguageModel>>,
> = std::sync::OnceLock::new();

/// A plain blocking lock, for tests that play the request holding the model.
/// No request may wait this way: it could not be cancelled.
#[cfg(all(windows, test))]
fn cached_model_guard()
-> std::sync::MutexGuard<'static, Option<crate::windows_ai_bindings::LanguageModel>> {
    LANGUAGE_MODEL_CACHE
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| {
            log_phi_silica("LanguageModel cache mutex was poisoned; using its inner value");
            poisoned.into_inner()
        })
}

/// Non-blocking variant for STATUS PROBES: the generation path holds the
/// cache guard for the whole response, so a probing `.lock()` used to queue
/// behind in-flight inference for minutes. Returns None only when another
/// thread actively holds the mutex (poison is tolerated: the inner value
/// is used; in a `panic = "abort"` build a poisoning panic ends the process
/// before this path can run).
#[cfg(windows)]
fn try_cached_model_guard()
-> Option<std::sync::MutexGuard<'static, Option<crate::windows_ai_bindings::LanguageModel>>> {
    let guard = try_cached_model_guard_quietly();
    if guard.is_none() {
        log_phi_silica("LanguageModel cache is busy (generation or model load in flight)");
    }
    guard
}

/// The same attempt without the "busy" log line, for a request that polls
/// while it waits its turn.
#[cfg(windows)]
fn try_cached_model_guard_quietly()
-> Option<std::sync::MutexGuard<'static, Option<crate::windows_ai_bindings::LanguageModel>>> {
    use std::sync::TryLockError;
    let mutex = LANGUAGE_MODEL_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    match mutex.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(poisoned)) => {
            log_phi_silica("LanguageModel cache mutex was poisoned; using its inner value");
            Some(poisoned.into_inner())
        }
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Inference requests waiting for the model, in arrival order.
#[cfg(windows)]
static MODEL_TURNS: Turns = Turns::new();

/// Wait for the model behind the requests that asked first. `None` means
/// this request was cancelled while it waited. Every inference step uses
/// this: a step that blocked on the mutex instead could not be cancelled
/// and would sit inside its turn's time limit until the other request ended.
#[cfg(windows)]
fn wait_for_model(
    cancel: &dyn Fn() -> bool,
) -> Option<std::sync::MutexGuard<'static, Option<crate::windows_ai_bindings::LanguageModel>>> {
    MODEL_TURNS.acquire(
        try_cached_model_guard_quietly,
        cancel,
        MODEL_GUARD_POLL,
        || log_phi_silica("Waiting for the Windows AI request that is already running"),
    )
}

#[cfg(all(windows, feature = "validation"))]
windows_link::link!("kernel32.dll" "system" fn GetProcAddress(
    module: *mut std::ffi::c_void,
    procname: *const i8,
) -> *mut std::ffi::c_void);

#[cfg(all(windows, feature = "validation"))]
windows_link::link!("kernel32.dll" "system" fn GetModuleHandleW(
    modulename: *const u16,
) -> *mut std::ffi::c_void);

#[cfg(all(windows, feature = "validation"))]
windows_link::link!("kernel32.dll" "system" fn GetProcessHeap() -> *mut std::ffi::c_void);

#[cfg(all(windows, feature = "validation"))]
windows_link::link!("kernel32.dll" "system" fn HeapFree(
    hheap: *mut std::ffi::c_void,
    dwflags: u32,
    lpmem: *const std::ffi::c_void,
) -> i32);

/// Function signatures for Windows `AppModel` Package Dependency APIs in kernelbase.dll
#[cfg(all(windows, feature = "validation"))]
type TryCreatePackageDependencyFn = unsafe extern "system" fn(
    user: *const std::ffi::c_void,
    package_family_name: windows_core::PCWSTR,
    min_version: u64,
    architectures: u32,
    lifetime_kind: u32,
    lifetime_artifact: windows_core::PCWSTR,
    options: u32,
    package_dependency_id: *mut *mut u16,
) -> windows_core::HRESULT;

#[cfg(all(windows, feature = "validation"))]
type AddPackageDependencyFn = unsafe extern "system" fn(
    package_dependency_id: windows_core::PCWSTR,
    rank: i32,
    options: u32,
    package_dependency_context: *mut *mut std::ffi::c_void,
    package_full_name: *mut *mut u16,
) -> windows_core::HRESULT;

/// Attach an optional installed framework for the process lifetime. Successful
/// contexts stay attached; failures remain retryable after prerequisite setup.
#[cfg(all(windows, feature = "validation"))]
pub(super) fn attach_framework(family: &str, minimum: u64) -> Result<(), String> {
    static ATTACHED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let mut attached = ATTACHED.lock().map_err(|_| "Package graph lock poisoned")?;
    if attached.iter().any(|entry| entry == family) {
        return Ok(());
    }
    unsafe {
        let find_proc = |name: windows_core::PCSTR| {
            for module in [
                windows_core::w!("kernel32.dll"),
                windows_core::w!("kernelbase.dll"),
            ] {
                let handle = GetModuleHandleW(module.as_ptr());
                if !handle.is_null() {
                    let proc = GetProcAddress(handle, name.as_ptr().cast());
                    if !proc.is_null() {
                        return Some(proc);
                    }
                }
            }
            None
        };
        let create: TryCreatePackageDependencyFn = std::mem::transmute(
            find_proc(windows_core::s!("TryCreatePackageDependency"))
                .ok_or("Windows package dependency API unavailable")?,
        );
        let add: AddPackageDependencyFn = std::mem::transmute(
            find_proc(windows_core::s!("AddPackageDependency"))
                .ok_or("Windows package dependency API unavailable")?,
        );
        let family_wide: Vec<u16> = family.encode_utf16().chain(Some(0)).collect();
        let mut id = std::ptr::null_mut();
        create(
            std::ptr::null(),
            windows_core::PCWSTR(family_wide.as_ptr()),
            minimum,
            0,
            0,
            windows_core::PCWSTR::null(),
            0,
            &raw mut id,
        )
        .ok()
        .map_err(|error| format!("Install {family}: {error}"))?;
        if id.is_null() {
            return Err(format!("No dependency ID returned for {family}"));
        }
        let mut context = std::ptr::null_mut();
        let result = add(
            windows_core::PCWSTR(id),
            0,
            0,
            &raw mut context,
            std::ptr::null_mut(),
        );
        let _ = HeapFree(GetProcessHeap(), 0, id.cast());
        result
            .ok()
            .map_err(|error| format!("Cannot attach {family}: {error}"))?;
        attached.push(family.to_string());
        Ok(())
    }
}

/// Resolves an activation factory by class name via `WinRT` `RoGetActivationFactory`.
#[cfg(all(windows, feature = "validation"))]
pub(super) fn get_activation_factory_by_name<I: windows_core::Interface>(
    class_name: &str,
) -> windows_core::Result<I> {
    let name = windows_core::HSTRING::from(class_name);
    let mut factory: Option<I> = None;
    unsafe {
        let hr = windows_core::imp::RoGetActivationFactory(
            std::mem::transmute_copy(&name),
            &I::IID,
            (&raw mut factory).cast(),
        );
        if hr.is_ok()
            && let Some(f) = factory
        {
            return Ok(f);
        }
        if hr.0 == 0x8004_01F0_u32.cast_signed() {
            let _apartment = enter_winrt_apartment();
            let retry_hr = windows_core::imp::RoGetActivationFactory(
                std::mem::transmute_copy(&name),
                &I::IID,
                (&raw mut factory).cast(),
            );
            return retry_hr.and_then(|| factory.ok_or_else(windows_core::Error::empty));
        }
        Err(hr.into())
    }
}

/// Model metadata belongs to a specific loaded object. Status reads never
/// wait for the model lock held by a generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetailModelIdentity {
    pub name: String,
    pub version: Option<String>,
}

impl RetailModelIdentity {
    #[must_use]
    pub fn label(&self) -> String {
        self.version.as_ref().map_or_else(
            || self.name.clone(),
            |version| format!("{} ({version})", self.name),
        )
    }

    #[cfg(any(windows, test))]
    fn from_properties(name: Option<String>, version: Option<String>) -> Option<Self> {
        fn field(value: Option<String>) -> Option<String> {
            let value = value?.trim().to_owned();
            (!value.is_empty() && value.len() <= 128 && !value.chars().any(char::is_control))
                .then_some(value)
        }
        Some(Self {
            name: field(name)?,
            version: field(version),
        })
    }
}

#[derive(Clone)]
struct RetailModel {
    identity: Option<RetailModelIdentity>,
    units: Option<u64>,
}

impl RetailModel {
    fn context(&self) -> wfdiag_native_ai_chat::OnDeviceContext {
        let identity = self.identity.as_ref();
        wfdiag_native_ai_chat::OnDeviceContext {
            label: identity.map(RetailModelIdentity::label),
            cache_identity: identity.and_then(|id| {
                id.version
                    .as_ref()
                    .map(|version| format!("{:?}:{version:?}", id.name))
            }),
            budget_chars: context_budget_from_usable_units(self.units),
        }
    }
}

static RETAIL_MODEL: std::sync::Mutex<Option<RetailModel>> = std::sync::Mutex::new(None);

fn retail_model() -> std::sync::MutexGuard<'static, Option<RetailModel>> {
    RETAIL_MODEL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Only the live runtime can name the model.
#[must_use]
pub fn retail_model_identity() -> Option<RetailModelIdentity> {
    retail_model()
        .as_ref()
        .and_then(|model| model.identity.clone())
}

pub(super) fn retail_context() -> Option<wfdiag_native_ai_chat::OnDeviceContext> {
    retail_model().as_ref().map(RetailModel::context)
}

#[cfg(windows)]
fn create_language_model(
    is_cancelled: &dyn Fn() -> bool,
) -> Result<crate::windows_ai_bindings::LanguageModel, String> {
    if is_cancelled() {
        return Err("Windows AI model loading cancelled.".into());
    }
    let operation = crate::windows_ai_bindings::LanguageModel::CreateAsync()
        .map_err(|e| runtime_error(e.code().0.cast_unsigned()))?;
    let model = wait_for_async_blocking(operation, is_cancelled)?;
    if is_cancelled() {
        return Err("Windows AI model loading cancelled.".into());
    }
    // Bindgen queries ILanguageModel4 for each optional property. An older
    // Runtime 2.6.4 object simply has no such interface.
    let identity = RetailModelIdentity::from_properties(
        model.ModelName().ok().map(|s| s.to_string_lossy()),
        model.ModelVersion().ok().map(|s| s.to_string_lossy()),
    );
    // Never publish one model's identity next to another model's capacity.
    let units = measure_retail_capacity(&model);
    if is_cancelled() {
        return Err("Windows AI model loading cancelled.".into());
    }
    *retail_model() = Some(RetailModel { identity, units });
    Ok(model)
}

/// Minimum usable UTF-16 units required before treating the retail
/// `LanguageModel` as an expanded-context model (12,000-char budget) instead
/// of legacy Windows AI (2,500-char budget).
const RETAIL_EXPANDED_CONTEXT_MIN_UNITS: u64 = 24_000;

/// Conservative prompt character budget derived from a retail model's measured
/// `GetUsablePromptLength` value. Legacy Windows AI (~3.5K tokens) stays at
/// 2,500 chars; expanded-context retail models (e.g. Aion 1.0 Instruct at 32K
/// tokens) unlock the 12,000-char budget.
#[must_use]
pub const fn context_budget_from_usable_units(usable_units: Option<u64>) -> usize {
    match usable_units {
        Some(units) if units >= RETAIL_EXPANDED_CONTEXT_MIN_UNITS => 12_000,
        _ => 2_500,
    }
}

/// Returns the last measured usable UTF-16 prompt length for the cached retail
/// `Microsoft.Windows.AI.Text.LanguageModel`, or `None` if not yet loaded.
#[must_use]
pub fn retail_usable_prompt_units() -> Option<u64> {
    retail_model().as_ref().and_then(|model| model.units)
}

/// Returns the prompt character budget for the retail `LanguageModel` based on
/// its measured runtime capacity (falling back to 2,500 chars before load).
#[must_use]
pub fn retail_context_budget_chars() -> usize {
    context_budget_from_usable_units(retail_usable_prompt_units())
}

#[cfg(windows)]
fn measure_retail_capacity(model: &crate::windows_ai_bindings::LanguageModel) -> Option<u64> {
    use std::fmt::Write as _;
    // A run of one letter compresses into very few tokens. Measure a fixed,
    // synthetic mix of diagnostic labels, symbols, numbers and Unicode.
    // This estimate chooses the budget. Every actual prompt is measured too.
    let mut sample = String::with_capacity(36_000);
    for index in 0..512 {
        let _ = writeln!(
            sample,
            "disk_{index}: free={} MiB | status=warning | Δ={} | check #{index}",
            index * 73,
            index % 17
        );
    }
    let probe = windows_core::HSTRING::from(sample);
    model
        .GetUsablePromptLength(&probe)
        .ok()
        .filter(|&units| units > 0)
}

#[cfg(windows)]
fn ensure_cached_model_locked(
    cached: &mut Option<crate::windows_ai_bindings::LanguageModel>,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    if cached.is_none() {
        let model = create_language_model(is_cancelled)?;
        *cached = Some(model);
    }
    Ok(())
}

#[cfg(windows)]
fn invalidate_cached_model_locked(cached: &mut Option<crate::windows_ai_bindings::LanguageModel>) {
    *retail_model() = None;
    if let Some(model) = cached.take() {
        use windows_core::Interface;
        let _ = model
            .cast::<crate::windows_ai_bindings::IClosable>()
            .and_then(|i| i.Close());
        log_phi_silica("Invalidated cached LanguageModel after a runtime failure");
    }
}

#[cfg(windows)]
fn prompt_fit_for_model(
    model: &crate::windows_ai_bindings::LanguageModel,
    prompt: &str,
) -> Result<PhiPromptFit, String> {
    use windows_core::HSTRING;

    let input_utf16_units = prompt.encode_utf16().count() as u64;
    let prompt = HSTRING::from(prompt);
    let usable_utf16_units = model.GetUsablePromptLength(&prompt).map_err(|error| {
        format!(
            "Windows AI could not measure prompt fit: 0x{:08X}: {}",
            error.code().0.cast_unsigned(),
            error.message()
        )
    })?;
    Ok(PhiPromptFit {
        input_utf16_units,
        usable_utf16_units,
        fits: usable_utf16_units >= input_utf16_units,
    })
}

#[cfg(any(windows, test))]
fn runtime_error(hr: u32) -> String {
    let detail = match hr {
        0x8007_0005 => {
            "Access denied. Verify the signed Store package, systemAIModels capability and Windows AI policy."
        }
        0x8004_0154 | 0x8000_4002 => {
            "Windows AI components are unavailable. Update Windows and Windows App Runtime 2, then restart the app."
        }
        _ => "Could not access Windows AI. Check Windows Update and the installed AI components.",
    };
    format!("{detail} (0x{hr:08X})")
}

#[cfg(any(windows, test))]
fn readiness(state: Result<i32, u32>, build: Option<u32>) -> PhiSilicaStatus {
    let (available, name, message) = match state {
        Ok(0) => (true, "Ready", "Windows AI is ready on this PC.".into()),
        Ok(1) => (true, "NotReady", "In Settings > Providers, choose Windows AI and prepare the on-device model.".into()),
        Ok(2) => (false, "NotSupportedOnCurrentSystem", "Windows AI is unsupported on this system. Check the Windows version and hardware requirements.".into()),
        Ok(3) => (false, "DisabledByUser", "Windows AI is disabled. Check Windows AI settings or ask your administrator.".into()),
        Ok(4) => (false, "CapabilityMissing", "This package lacks systemAIModels. Install the current Microsoft Store build.".into()),
        Ok(5) => (false, "NotCompatibleWithSystemHardware", "This hardware cannot run Windows AI. Check supported accelerators and update the NPU or GPU driver.".into()),
        Ok(6) => (false, "OSUpdateNeeded", "Install the latest Windows updates, restart this PC, then check Windows AI again.".into()),
        Ok(other) => (false, "Unknown", format!("Windows AI reported readiness state {other}. Check for Windows updates.")),
        Err(code) => (false, "Unavailable", runtime_error(code)),
    };
    PhiSilicaStatus {
        available,
        message,
        windows_build: build,
        ready_state: state.ok().map(|_| name.to_owned()),
        error_code: state
            .err()
            .map(|code| format!("0x{code:08X}"))
            .or_else(|| (!available).then(|| name.to_owned())),
        engine: available.then_some(OnDeviceModelEngine::PhiSilica),
    }
}

#[cfg(windows)]
fn retail_state() -> Result<crate::windows_ai_bindings::AIFeatureReadyState, u32> {
    crate::windows_ai_bindings::LanguageModel::GetReadyState()
        .map_err(|e| e.code().0.cast_unsigned())
}

/// Hold the apartment guard through all subsequent operations on this thread.
/// Only an explicitly authorized preparation may start a component download.
#[cfg(windows)]
fn prepare_phi_runtime(
    is_cancelled: &dyn Fn() -> bool,
    setup: Option<&(dyn Fn(crate::PreparationStage) + Send + Sync)>,
) -> Result<WinRtApartment, String> {
    use crate::windows_ai_bindings::{
        AIFeatureReadyResultState, AIFeatureReadyState, LanguageModel,
    };
    if !crate::has_package_identity() {
        return Err(wfdiag_native_ai_provider::PHI_SILICA_STORE_REQUIRED.into());
    }
    if is_cancelled() {
        return Err("Windows AI preparation cancelled.".into());
    }
    let apartment = enter_winrt_apartment();
    let mut state = retail_state().map_err(runtime_error)?;
    if state == AIFeatureReadyState::NotReady
        && let Some(progress) = setup
    {
        progress(crate::PreparationStage::Provisioning);
        if is_cancelled() {
            return Err("Windows AI preparation cancelled.".into());
        }
        let operation = LanguageModel::EnsureReadyAsync()
            .map_err(|e| runtime_error(e.code().0.cast_unsigned()))?;
        let result = wait_for_async_with_progress_blocking_timeout(
            operation,
            std::time::Duration::from_mins(10),
            "Windows AI preparation",
            is_cancelled,
        )
        .map_err(|error| {
            if error.contains("timed out") {
                format!("{error}. Windows Update may still be downloading the model. Check Windows Update, then try again.")
            } else {
                error
            }
        })?;
        let status = result
            .Status()
            .map_err(|e| runtime_error(e.code().0.cast_unsigned()))?;
        if status != AIFeatureReadyResultState::Success {
            let detail = result
                .ErrorDisplayText()
                .ok()
                .map_or_default(|s| s.to_string_lossy());
            return Err(format!(
                "Windows AI preparation failed. {detail} Check Windows Update and retry. ({}, {})",
                format_hresult(result.Error().ok()),
                format_hresult(result.ExtendedError().ok())
            ));
        }
        state = retail_state().map_err(runtime_error)?;
    }
    if state != AIFeatureReadyState::Ready {
        return Err(readiness(Ok(state.0), None).message);
    }
    Ok(apartment)
}

#[cfg(windows)]
fn format_hresult(value: Option<windows_core::HRESULT>) -> String {
    value.map_or_else(
        || "unavailable".to_string(),
        |value| format!("0x{:08X}", value.0.cast_unsigned()),
    )
}

/// Discovery never attempts activation without package identity and never
/// starts a download or creates a model.
#[cfg(any(windows, test))]
fn probe_retail(
    packaged: bool,
    build: Option<u32>,
    get_state: impl FnOnce() -> Result<i32, u32>,
) -> PhiSilicaStatus {
    if !packaged {
        return PhiSilicaStatus {
            available: false,
            message: wfdiag_native_ai_provider::PHI_SILICA_STORE_REQUIRED.to_owned(),
            error_code: Some("NO_PACKAGE_IDENTITY".into()),
            windows_build: build,
            ready_state: None,
            engine: None,
        };
    }
    readiness(get_state(), build)
}

#[cfg(windows)]
#[must_use]
pub fn is_phi_silica_available() -> PhiSilicaStatus {
    let build = get_windows_build();
    let mut status = probe_retail(crate::has_package_identity(), build, || {
        let _apartment = enter_winrt_apartment();
        log_phi_silica(&format!(
            "Checking packaged Windows AI on Windows {build:?}.{:?}",
            get_windows_ubr()
        ));
        retail_state().map(|state| state.0)
    });
    if status.ready_state.as_deref() == Some("Ready") {
        match try_cached_model_guard() {
            None => {
                status.message =
                    "Windows AI is busy loading a model or answering a request.".into();
            }
            Some(guard) if guard.is_some() => {
                if let Some(identity) = retail_model_identity() {
                    status.message = format!("Windows AI is ready. Loaded {}.", identity.label());
                }
            }
            _ => {}
        }
    } else if let Some(mut cached) = try_cached_model_guard()
        && cached.is_some()
    {
        let _apartment = enter_winrt_apartment();
        invalidate_cached_model_locked(&mut cached);
    }
    status
}

#[cfg(not(windows))]
#[must_use]
pub fn is_phi_silica_available() -> PhiSilicaStatus {
    PhiSilicaStatus {
        available: false,
        message: "Windows AI requires Windows".to_string(),
        error_code: None,
        windows_build: None,
        ready_state: None,
        engine: None,
    }
}

/// How long to sleep between polls of a `WinRT` async operation (#205).
///
/// The bindings expose only `IAsyncInfo::Status`, so these waits poll rather
/// than wait on a completion handler; a flat 10 ms tick spent ~6,000 wakeups a
/// minute on operations that routinely run for minutes. Stay at 10 ms while a
/// fast completion is still plausible, then back off — 50 ms is still far
/// finer-grained than any user-visible deadline, including cancellation.
#[cfg(any(windows, test))]
fn async_poll_interval(elapsed: std::time::Duration) -> std::time::Duration {
    if elapsed < std::time::Duration::from_millis(500) {
        std::time::Duration::from_millis(10)
    } else {
        std::time::Duration::from_millis(50)
    }
}

/// Blocking wait for an async operation - runs in `spawn_blocking` to be Send-safe
///
/// `is_cancelled` is honoured for the same reason the generation wait honours
/// it (#205): `LanguageModel` creation can occupy the process-wide model mutex
/// for up to two minutes, so an abandoned turn must be able to cancel the `WinRT`
/// operation and release the lock instead of idling out the full budget.
#[cfg(windows)]
// Takes the WinRT operation by value on purpose: the wait owns it, releases it
// when it returns, and no caller can poll a completed operation again.
#[allow(clippy::needless_pass_by_value)]
fn wait_for_async_blocking<T>(
    op: windows_future::IAsyncOperation<T>,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<T, String>
where
    T: windows_core::RuntimeType,
{
    use std::thread::sleep;
    use std::time::{Duration, Instant};
    use windows_core::Interface;
    use windows_future::{AsyncStatus, IAsyncInfo};

    // Poll the async operation
    let info: IAsyncInfo = op
        .cast()
        .map_err(|e| format!("Failed to cast to IAsyncInfo: {}", e.message()))?;

    let started = Instant::now();
    loop {
        let status = info
            .Status()
            .map_err(|e| format!("Failed to get status: {}", e.message()))?;
        match status {
            AsyncStatus::Completed => {
                return op
                    .GetResults()
                    .map_err(|e| format!("Failed to get results: {}", e.message()));
            }
            AsyncStatus::Error => {
                let hr = info
                    .ErrorCode()
                    .map_err(|e| format!("Failed to get error: {}", e.message()))?;
                return Err(PhiError::ai_unavailable(
                    "phi_silica",
                    format!("Async operation failed: 0x{:08X}", hr.0.cast_unsigned()),
                )
                .into());
            }
            AsyncStatus::Canceled => {
                return Err(
                    PhiError::ai_unavailable("phi_silica", "Async operation was canceled").into(),
                );
            }
            AsyncStatus::Started => {
                let elapsed = started.elapsed();
                if is_cancelled() {
                    let _ = info.Cancel();
                    return Err(PhiError::ai_unavailable(
                        "phi_silica",
                        "Windows AI model creation was cancelled",
                    )
                    .into());
                }
                if elapsed >= Duration::from_mins(2) {
                    let _ = info.Cancel();
                    return Err(PhiError::ai_unavailable(
                        "phi_silica",
                        "LanguageModel creation timed out after 2 minutes",
                    )
                    .into());
                }
                sleep(async_poll_interval(elapsed));
            }
            _ => {
                return Err(PhiError::ai_unavailable(
                    "phi_silica",
                    format!("Unknown async status: {status:?}"),
                )
                .into());
            }
        }
    }
}

/// Blocking wait for a normal inference operation. Model preparation uses a
/// longer explicit timeout because it may download assets.
///
/// The 150s budget MUST stay strictly below the chat engine's
/// `TURN_TIMEOUT_SECS` (180s): the engine's outer timeout only drops the
/// stream future, while this `spawn_blocking` call keeps running and holds the
/// process-wide model mutex. Bounding inference below the outer deadline means
/// the lock is always released before a superseding turn can starve behind it.
/// `is_cancelled` additionally lets an abandoned turn release the mutex well
/// before that 150s ceiling: the engine's `select!` already returns
/// "Cancelled" to the UI the instant its token fires and drops its handle to
/// this future, but the `spawn_blocking` closure keeps running underneath
/// regardless — polling `is_cancelled()` here (a plain closure, not
/// `tokio_util::CancellationToken`, so this crate doesn't need that
/// dependency just to check a bool) is what actually stops it and calls
/// `IAsyncInfo::Cancel()` on the `WinRT` operation instead of idling out.
#[cfg(windows)]
fn wait_for_async_with_progress_blocking<T, P>(
    op: windows_future::IAsyncOperationWithProgress<T, P>,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<T, String>
where
    T: windows_core::RuntimeType,
    P: windows_core::RuntimeType,
{
    wait_for_async_with_progress_blocking_timeout(
        op,
        std::time::Duration::from_secs(150),
        "Windows AI generation",
        is_cancelled,
    )
}

#[cfg(windows)]
// Same ownership contract as `wait_for_async_blocking`: the wait consumes the
// WinRT operation and releases it on return.
#[allow(clippy::needless_pass_by_value)]
pub(super) fn wait_for_async_with_progress_blocking_timeout<T, P>(
    op: windows_future::IAsyncOperationWithProgress<T, P>,
    timeout: std::time::Duration,
    operation_name: &str,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<T, String>
where
    T: windows_core::RuntimeType,
    P: windows_core::RuntimeType,
{
    use std::thread::sleep;
    use std::time::Instant;
    use windows_core::Interface;
    use windows_future::{AsyncStatus, IAsyncInfo};

    // Poll the async operation
    let info: IAsyncInfo = op
        .cast()
        .map_err(|e| format!("Failed to cast to IAsyncInfo: {}", e.message()))?;

    let started = Instant::now();
    loop {
        let status = info
            .Status()
            .map_err(|e| format!("Failed to get status: {}", e.message()))?;
        match status {
            AsyncStatus::Completed => {
                return op
                    .GetResults()
                    .map_err(|e| format!("Failed to get results: {}", e.message()));
            }
            AsyncStatus::Error => {
                let hr = info
                    .ErrorCode()
                    .map_err(|e| format!("Failed to get error: {}", e.message()))?;
                return Err(PhiError::ai_unavailable(
                    operation_name,
                    format!("Async operation failed: 0x{:08X}", hr.0.cast_unsigned()),
                )
                .into());
            }
            AsyncStatus::Canceled => {
                return Err(PhiError::ai_unavailable(
                    operation_name,
                    "Async operation was canceled",
                )
                .into());
            }
            AsyncStatus::Started => {
                let elapsed = started.elapsed();
                if is_cancelled() {
                    let _ = info.Cancel();
                    return Err(PhiError::ai_unavailable(
                        operation_name,
                        format!("{operation_name} was cancelled"),
                    )
                    .into());
                }
                if elapsed >= timeout {
                    let _ = info.Cancel();
                    return Err(PhiError::ai_unavailable(
                        operation_name,
                        format!(
                            "{operation_name} timed out after {} seconds",
                            timeout.as_secs()
                        ),
                    )
                    .into());
                }
                sleep(async_poll_interval(elapsed));
            }
            _ => {
                return Err(PhiError::ai_unavailable(
                    operation_name,
                    format!("Unknown async status: {status:?}"),
                )
                .into());
            }
        }
    }
}

/// The opt-in debug log's location under a local-app-data root (#217).
///
/// It used to be a hardcoded `C:\temp\phi-silica-rust.log`: a world-writable
/// directory outside the app's own storage, which any user on the machine can
/// pre-create or plant a link in. This follows the same
/// `%LOCALAPPDATA%\WFDiag` convention as the credential store in
/// `wfdiag-native-settings`.
#[cfg(any(windows, test))]
fn phi_log_path_in(local_data_dir: &std::path::Path) -> std::path::PathBuf {
    local_data_dir
        .join("WFDiag")
        .join("logs")
        .join("phi-silica.log")
}

/// True when this metadata describes a file with more than one hard link.
/// Only the Unix test build can ask: `number_of_links` is still unstable in
/// `std::os::windows::fs::MetadataExt`, so the Windows build relies on the
/// symlink/reparse refusal plus per-user directory ownership.
#[cfg(all(unix, test))]
fn is_multiply_linked(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.nlink() > 1
}

/// Open the debug log for appending without ever following a link (#217).
///
/// An existing entry is used only when it is a plain file: `symlink_metadata`
/// does not traverse, so a symlink or reparse point planted at the path is
/// refused rather than redirecting the appended text somewhere else. When
/// nothing is there, `create_new` makes creation itself the atomic check, so a
/// link that appears between the probe and the open cannot win the race.
#[cfg(any(windows, test))]
fn open_log_file(path: &std::path::Path) -> Option<std::fs::File> {
    use std::fs::OpenOptions;

    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file() {
                return None;
            }
            #[cfg(all(unix, test))]
            if is_multiply_linked(&metadata) {
                return None;
            }
            // Windows: the append must not follow a reparse point swapped in
            // after the probe above - plain OPEN_EXISTING would traverse it
            // (2026-09-03 audit). FILE_FLAG_OPEN_REPARSE_POINT opens the
            // link object itself instead of its target.
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                OpenOptions::new()
                    .append(true)
                    .custom_flags(0x0020_0000) // FILE_FLAG_OPEN_REPARSE_POINT
                    .open(path)
                    .ok()
            }
            #[cfg(not(windows))]
            {
                OpenOptions::new().append(true).open(path).ok()
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(path)
            .ok(),
        Err(_) => None,
    }
}

/// File logging for debugging MSIX apps, opt-in via `WFDIAG_AI_LOG=1` so
/// production runs don't write to disk on every AI call.
#[cfg(windows)]
fn log_phi_silica(msg: &str) {
    use std::io::Write;
    use std::sync::OnceLock;

    static LOG_PATH: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    let path = LOG_PATH.get_or_init(|| {
        let enabled = std::env::var("WFDIAG_AI_LOG")
            .is_ok_and(|value| !value.trim().is_empty() && value != "0");
        if !enabled {
            return None;
        }
        let path = phi_log_path_in(&dirs::data_local_dir()?);
        // Ordinary directory permissions: this lives under the user's own
        // local app data, not a shared root (#217).
        std::fs::create_dir_all(path.parent()?).ok()?;
        Some(path)
    });
    let Some(path) = path.as_deref() else {
        return;
    };

    if let Some(mut file) = open_log_file(path) {
        let _ = writeln!(
            file,
            "[{}] {}",
            crate::format_log_time(std::time::SystemTime::now()),
            msg
        );
    }
}

/// How often an inference request rechecks the model guard while another
/// Windows AI request holds it.
#[cfg(windows)]
const MODEL_GUARD_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// What a request that was cancelled while waiting for the model reports.
#[cfg(windows)]
const REQUEST_CANCELLED: &str = "Windows AI request cancelled.";

/// First come, first served among requests waiting for one resource that
/// another request may hold for a whole generation.
#[cfg_attr(not(windows), allow(dead_code))]
struct Turns {
    waiting: std::sync::Mutex<std::collections::VecDeque<u64>>,
    next: std::sync::atomic::AtomicU64,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Turns {
    const fn new() -> Self {
        Self {
            waiting: std::sync::Mutex::new(std::collections::VecDeque::new()),
            next: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn line(&self) -> std::sync::MutexGuard<'_, std::collections::VecDeque<u64>> {
        self.waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Wait for the resource: only the request at the head of the line
    /// tries to take it, so one that arrives later cannot slip in ahead.
    /// Stops as soon as `cancel` reports the request is gone, and then
    /// returns `None`. `waiting` runs once, the first time the resource is
    /// found busy or the line is not empty.
    fn acquire<T>(
        &self,
        mut try_take: impl FnMut() -> Option<T>,
        cancel: &dyn Fn() -> bool,
        poll: std::time::Duration,
        waiting: impl FnOnce(),
    ) -> Option<T> {
        let ticket = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.line().push_back(ticket);
        let mut waiting = Some(waiting);
        let taken = loop {
            let first = self.line().front() == Some(&ticket);
            if first && let Some(taken) = try_take() {
                break Some(taken);
            }
            if cancel() {
                break None;
            }
            if let Some(announce) = waiting.take() {
                announce();
            }
            std::thread::sleep(poll);
        };
        self.line().retain(|waiter| *waiter != ticket);
        taken
    }
}

#[cfg(windows)]
pub(super) fn prepare_cached_phi(
    cancel: &dyn Fn() -> bool,
    setup: Option<&(dyn Fn(crate::PreparationStage) + Send + Sync)>,
) -> Result<(), String> {
    // A second download must never queue behind an ongoing request. Take
    // the guard before rechecking the live readiness result. Inference, on
    // the other hand, waits for the request ahead of it: failing at once
    // would send Auto to another, possibly cloud, provider.
    let mut cached = if setup.is_some() {
        try_cached_model_guard()
            .ok_or("Windows AI is busy. Wait for the current request and try again.")?
    } else {
        wait_for_model(cancel).ok_or("Windows AI preparation cancelled.")?
    };
    let _apartment = prepare_phi_runtime(cancel, setup)?;
    if cancel() {
        return Err("Windows AI preparation cancelled.".into());
    }
    if let Some(progress) = setup {
        progress(crate::PreparationStage::Loading);
    }
    ensure_cached_model_locked(&mut cached, cancel)
}

/// Load only an already installed model. Setup uses the explicit provisioning
/// port, keeping every inferred and automatic route download-free.
pub async fn ensure_phi_silica_ready() -> Result<(), String> {
    crate::prepare_ondevice(OnDeviceModelEngine::PhiSilica, || false).await
}

/// Ask the installed Windows AI runtime how much of this exact prompt fits. This is
/// useful to callers assembling an evidence packet: if `fits` is false they
/// can rebuild it with fewer whole records instead of chopping off the latest
/// user question.
///
/// # Panics
///
/// Panics if the cached model is absent immediately after
/// `ensure_cached_model_locked` reported success while this thread still holds
/// the cache guard — an invariant violation rather than a runtime condition.
#[cfg(windows)]
pub async fn measure_prompt_fit(
    prompt: &str,
    is_cancelled: impl Fn() -> bool + Send + 'static,
) -> Result<PhiPromptFit, String> {
    let prompt = prompt.to_string();
    tokio::task::spawn_blocking(move || {
        // Another request may hold the model for a whole generation.
        let mut cached = wait_for_model(&is_cancelled).ok_or(REQUEST_CANCELLED)?;
        let _apartment = prepare_phi_runtime(&is_cancelled, None)?;
        ensure_cached_model_locked(&mut cached, &is_cancelled)?;
        let result =
            prompt_fit_for_model(cached.as_ref().expect("cached model initialized"), &prompt);
        if result.is_err() {
            invalidate_cached_model_locked(&mut cached);
        }
        result
    })
    .await
    .map_err(|error| format!("Windows AI prompt-fit task failed: {error}"))?
}

#[cfg(not(windows))]
pub async fn measure_prompt_fit(
    _prompt: &str,
    _is_cancelled: impl Fn() -> bool + Send + 'static,
) -> Result<PhiPromptFit, String> {
    Err(PhiError::PlatformNotSupported {
        operation: "Windows AI".to_string(),
    }
    .into())
}

/// Keep policy decisions typed across chat, reports and all one-shot workers.
/// Only a runtime error suggests the native object itself is unusable.
#[derive(Debug, PartialEq, Eq)]
pub enum GenerationFailure {
    Refused(String),
    Request(String),
    Runtime(String),
}

impl GenerationFailure {
    #[must_use]
    pub const fn refused(&self) -> bool {
        matches!(self, Self::Refused(_))
    }

    #[must_use]
    pub fn into_message(self) -> String {
        match self {
            Self::Refused(text) | Self::Request(text) | Self::Runtime(text) => text,
        }
    }

    #[cfg(windows)]
    fn request(message: impl Into<String>) -> Self {
        Self::Request(message.into())
    }

    #[cfg(windows)]
    fn runtime(message: impl Into<String>) -> Self {
        Self::Runtime(message.into())
    }
}

impl From<String> for GenerationFailure {
    fn from(message: String) -> Self {
        Self::Runtime(message)
    }
}

impl From<&str> for GenerationFailure {
    fn from(message: &str) -> Self {
        Self::Runtime(message.into())
    }
}

/// Both reviewed SDK contracts share values 0..=6. Only the retail API
/// currently defines values 7..=11. Never use partial text as a result.
#[cfg(any(windows, test))]
pub(super) fn check_response_status(status: i32) -> Result<(), GenerationFailure> {
    use GenerationFailure::{Refused, Request, Runtime};
    Err(match status {
        0 => return Ok(()),
        1 => Runtime("The model reported an incomplete response. Try again.".into()),
        2 => Refused("Windows AI policy blocked this request.".into()),
        3 => Request(
            "The prompt exceeds the model context. Reduce the evidence or start a new chat.".into(),
        ),
        4 => Refused("On-device content moderation blocked the prompt.".into()),
        5 => Refused("On-device content moderation blocked the response.".into()),
        6 => Runtime("On-device generation failed. Try loading the model again.".into()),
        7 => Request("The Windows AI model adapter is incompatible. Check Windows Update.".into()),
        8 => Request(
            "This language is unsupported. Try a language supported by the installed model.".into(),
        ),
        9 => {
            Request("The prompt and response languages differ. Try one language throughout.".into())
        }
        10 => Request(
            "Not enough video memory for Windows AI. Close graphics-intensive apps and retry."
                .into(),
        ),
        11 => Request(
            "Game Mode is blocking Windows AI. Finish the game or turn off Game Mode and retry."
                .into(),
        ),
        other => Runtime(format!(
            "Unexpected on-device response status {other}. Check Windows Update."
        )),
    })
}

#[cfg(windows)]
fn send_retail_delta(tx: &tokio::sync::mpsc::Sender<String>, text: String) -> Result<bool, String> {
    match tx.try_send(text) {
        Ok(()) => Ok(true),
        Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => Ok(false),
        Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
            Err("On-device AI response consumer closed".into())
        }
    }
}

#[cfg(windows)]
fn generate_with_model(
    model: &crate::windows_ai_bindings::LanguageModel,
    prompt: &str,
    is_cancelled: &dyn Fn() -> bool,
    tx: Option<tokio::sync::mpsc::Sender<String>>,
) -> Result<String, GenerationFailure> {
    use crate::windows_ai_bindings::LanguageModelOptions;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use windows_core::HSTRING;
    use windows_future::AsyncOperationProgressHandler;

    // Failure to query the model is a runtime/object health failure, not an
    // oversized user request. Invalidate the cached COM object so the next
    // turn can recreate it. Only a successful measurement with `fits=false`
    // is classified as a request error below.
    let fit = prompt_fit_for_model(model, prompt).map_err(GenerationFailure::runtime)?;
    if !fit.fits {
        return Err(GenerationFailure::request(format!(
            "Windows AI can use {} of {} input units. Try a shorter question or a targeted scan.",
            fit.usable_utf16_units, fit.input_utf16_units
        )));
    }

    let prompt = HSTRING::from(prompt);
    // Unsupported tuning options use the model's defaults.
    let options = LanguageModelOptions::new().ok().and_then(|options| {
        let configured = options
            .SetTemperature(0.2)
            .and_then(|()| options.SetTopP(0.9))
            .and_then(|()| options.SetTopK(20));
        match configured {
            Ok(()) => Some(options),
            Err(error) => {
                log_phi_silica(&format!(
                    "Windows AI options are unavailable; using runtime defaults: 0x{:08X}: {}",
                    error.code().0.cast_unsigned(),
                    error.message()
                ));
                None
            }
        }
    });
    if options.is_none() {
        log_phi_silica("Windows AI LanguageModelOptions activation unavailable; using defaults");
    }
    let operation = match options {
        Some(options) => model.GenerateResponseAsync2(&prompt, &options),
        None => model.GenerateResponseAsync(&prompt),
    }
    .map_err(|error| {
        GenerationFailure::runtime(format!(
            "Failed to start Windows AI generation: 0x{:08X}: {}",
            error.code().0.cast_unsigned(),
            error.message()
        ))
    })?;

    let emitted = Arc::new(Mutex::new(crate::stream::StreamReconciler::default()));
    if let Some(progress_tx) = tx.clone() {
        let progress = Arc::clone(&emitted);
        if let Err(error) = operation.SetProgress(&AsyncOperationProgressHandler::new(
            move |_, delta: windows_core::InRef<'_, HSTRING>| {
                let mut state = progress.lock().map_err(|_| windows_core::Error::empty())?;
                // Never block a WinRT progress callback on a full consumer queue.
                state.forward(&delta.to_string_lossy(), |text| {
                    send_retail_delta(&progress_tx, text)
                });
                Ok(())
            },
        )) {
            log_phi_silica(&format!(
                "Retail LanguageModel progress handler unavailable; completing without streaming: 0x{:08X}: {}",
                error.code().0.cast_unsigned(),
                error.message()
            ));
        }
    }

    let response = wait_for_async_with_progress_blocking(operation, &|| {
        is_cancelled() || emitted.lock().map_or(true, |state| state.failed())
    })
    .map_err(|error| {
        if is_cancelled() {
            GenerationFailure::request(error)
        } else {
            GenerationFailure::runtime(error)
        }
    })?;
    let text = complete_generation_response(&response)?;

    if let Some(tx) = tx {
        let mut state = emitted
            .lock()
            .map_err(|_| GenerationFailure::runtime("On-device stream state poisoned"))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        state
            .finish(&text, |chunk| {
                loop {
                    if is_cancelled() || Instant::now() >= deadline {
                        return Err("On-device AI stream cancelled or stalled".into());
                    }
                    if send_retail_delta(&tx, chunk.clone())? {
                        return Ok(true);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            })
            .map_err(GenerationFailure::request)?;
    }

    Ok(text)
}

#[cfg(windows)]
fn complete_generation_response(
    response: &crate::windows_ai_bindings::LanguageModelResponseResult,
) -> Result<String, GenerationFailure> {
    let status = response.Status().map_err(|error| {
        GenerationFailure::runtime(format!(
            "Could not read Windows AI response status: {error}"
        ))
    })?;
    check_response_status(status.0)?;
    response
        .Text()
        .map(|text| text.to_string_lossy())
        .map_err(|error| {
            GenerationFailure::runtime(format!("Could not read Windows AI response text: {error}"))
        })
}

/// Generate a response using Windows AI. `is_cancelled` lets an abandoned
/// turn release the process-wide model mutex early instead of idling out the
/// full 150s generation budget — pass `|| false` when no external
/// cancellation applies (e.g. the report/analysis one-shot paths). Deliberately
/// a plain closure rather than `tokio_util::sync::CancellationToken`: the
/// check only needs to be a cheap, thread-safe bool read from the blocking
/// pool, and callers that already hold a `CancellationToken` can pass
/// `move || token.is_cancelled()` without this crate taking on that
/// dependency itself.
#[cfg(windows)]
pub(crate) async fn generate_response_streaming(
    prompt: &str,
    expected: Option<wfdiag_native_ai_chat::OnDeviceContext>,
    is_cancelled: impl Fn() -> bool + Send + 'static,
    tx: Option<tokio::sync::mpsc::Sender<String>>,
) -> Result<String, GenerationFailure> {
    let prompt_owned = prompt.to_string();
    tokio::task::spawn_blocking(move || {
        // The wait for another request's generation is part of this turn
        // too, so cancelling the turn ends it.
        let mut cached = wait_for_model(&is_cancelled)
            .ok_or_else(|| GenerationFailure::request(REQUEST_CANCELLED))?;
        // #205: model preparation and creation can take minutes on a cold
        // runtime, so the turn's cancellation reaches them too — not just the
        // generation call below.
        let _apartment = prepare_phi_runtime(&is_cancelled, None)?;
        ensure_cached_model_locked(&mut cached, &is_cancelled)?;
        if let Some(expected) = expected
            && retail_context().as_ref() != Some(&expected)
        {
            return Err(GenerationFailure::request(
                "The Windows AI model changed. Refresh the provider and try again.",
            ));
        }
        let Some(model) = cached.as_ref() else {
            return Err(GenerationFailure::runtime(
                "Windows AI model was unavailable after preparation",
            ));
        };
        let result = generate_with_model(model, &prompt_owned, &is_cancelled, tx);
        if matches!(result, Err(GenerationFailure::Runtime(_))) {
            invalidate_cached_model_locked(&mut cached);
        }
        result
    })
    .await
    .map_err(|e| format!("Task join error: {e}"))?
}

#[cfg(windows)]
pub async fn generate_response(
    prompt: &str,
    is_cancelled: impl Fn() -> bool + Send + 'static,
) -> Result<String, String> {
    generate_response_streaming(prompt, None, is_cancelled, None)
        .await
        .map_err(GenerationFailure::into_message)
}

#[cfg(not(windows))]
pub async fn generate_response(
    _prompt: &str,
    _is_cancelled: impl Fn() -> bool + Send + 'static,
) -> Result<String, String> {
    Err(PhiError::PlatformNotSupported {
        operation: "Windows AI".to_string(),
    }
    .into())
}

/// Platform-neutral tests for the pure helpers behind the `WinRT` waits, the
/// apartment bookkeeping, and the debug log location. These run on the Linux
/// engine build as well as on Windows.
#[cfg(test)]
mod acquire_tests {
    use super::Turns;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    #[test]
    fn a_busy_resource_is_awaited_until_it_frees() {
        let turns = Turns::new();
        let attempts = Cell::new(0);
        let announced = Cell::new(0);
        let taken = turns.acquire(
            || {
                attempts.set(attempts.get() + 1);
                (attempts.get() == 3).then_some("model")
            },
            &|| false,
            Duration::ZERO,
            || announced.set(announced.get() + 1),
        );
        assert_eq!(taken, Some("model"));
        assert_eq!(attempts.get(), 3, "busy is not a failure while waiting");
        assert_eq!(
            announced.get(),
            1,
            "the wait is announced once, not per poll"
        );
        assert!(turns.line().is_empty());
    }

    #[test]
    fn a_free_resource_is_taken_without_announcing_a_wait() {
        let turns = Turns::new();
        let announced = Cell::new(false);
        let taken = turns.acquire(
            || Some(7),
            &|| false,
            Duration::ZERO,
            || announced.set(true),
        );
        assert_eq!(taken, Some(7));
        assert!(!announced.get());
    }

    #[test]
    fn cancelling_stops_the_wait_and_leaves_the_line() {
        let turns = Turns::new();
        let attempts = Cell::new(0);
        let cancelled = Cell::new(false);
        let taken = turns.acquire(
            || {
                attempts.set(attempts.get() + 1);
                cancelled.set(attempts.get() == 2);
                None::<()>
            },
            &|| cancelled.get(),
            Duration::ZERO,
            || {},
        );
        assert_eq!(taken, None);
        assert_eq!(attempts.get(), 2);
        assert!(
            turns.line().is_empty(),
            "a cancelled request must not hold up the ones behind it"
        );
    }

    #[test]
    fn the_request_that_asked_first_is_served_first() {
        let turns = Arc::new(Turns::new());
        let free = Arc::new(AtomicBool::new(false));
        let order = Arc::new(Mutex::new(Vec::new()));
        let queued = Arc::new(AtomicUsize::new(0));
        let (done, finished) = mpsc::channel();
        let mut waiters = Vec::new();
        for name in ["first", "second", "third"] {
            let (turns, free, order, in_line, done) = (
                Arc::clone(&turns),
                Arc::clone(&free),
                Arc::clone(&order),
                Arc::clone(&queued),
                done.clone(),
            );
            waiters.push(std::thread::spawn(move || {
                let taken = turns.acquire(
                    // One holder at a time: taking it makes it busy again.
                    || free.swap(false, Ordering::SeqCst).then_some(()),
                    &|| false,
                    Duration::from_millis(1),
                    || {
                        in_line.fetch_add(1, Ordering::SeqCst);
                    },
                );
                assert!(taken.is_some());
                order.lock().unwrap().push(name);
                free.store(true, Ordering::SeqCst);
                done.send(()).unwrap();
            }));
            // Let this request reach the line before the next one asks.
            let expected = waiters.len();
            while queued.load(Ordering::SeqCst) < expected {
                std::thread::yield_now();
            }
        }
        free.store(true, Ordering::SeqCst);
        for _ in 0..3 {
            finished.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        for waiter in waiters {
            waiter.join().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), ["first", "second", "third"]);
    }
}

/// The real model guard and the real preparation entry point. The guard is
/// held for the whole test, so preparation never gets as far as the Windows
/// AI runtime and the test needs no supported hardware.
#[cfg(all(test, windows))]
mod model_guard_tests {
    use super::{
        MODEL_GUARD_POLL, REQUEST_CANCELLED, cached_model_guard, prepare_cached_phi,
        try_cached_model_guard, wait_for_model,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    #[test]
    fn a_second_request_waits_for_the_model_while_setup_and_probes_do_not() {
        let (held, is_held) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let generation = std::thread::spawn(move || {
            let _model = cached_model_guard();
            held.send(()).unwrap();
            let _ = released.recv();
        });
        is_held.recv().unwrap();

        // A status probe and a setup request still answer at once.
        assert!(try_cached_model_guard().is_none());
        let setup = prepare_cached_phi(&|| false, Some(&|_| {}));
        assert_eq!(
            setup,
            Err("Windows AI is busy. Wait for the current request and try again.".into())
        );

        // A report or chat request waits behind the generation. It is not
        // refused as busy, which would send Auto to another provider.
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        let (answered, answer) = mpsc::channel();
        let request = std::thread::spawn(move || {
            let result = prepare_cached_phi(&|| flag.load(Ordering::SeqCst), None);
            answered.send(result).unwrap();
        });
        assert!(
            answer.recv_timeout(MODEL_GUARD_POLL * 6).is_err(),
            "the request must still be waiting for the model"
        );
        // Abandoning the request ends its wait without touching the model.
        cancelled.store(true, Ordering::SeqCst);
        assert_eq!(
            answer.recv_timeout(Duration::from_secs(5)).unwrap(),
            Err("Windows AI preparation cancelled.".into())
        );
        request.join().unwrap();

        // The later steps of a request wait the same way. Measuring a
        // prompt and generating both stop when the request is cancelled,
        // instead of blocking on the lock until the other request ends.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        for step in ["measure", "generate"] {
            let cancelled = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&cancelled);
            let stop = move || flag.load(Ordering::SeqCst);
            let (answered, answer) = mpsc::channel();
            let handle = runtime.handle().clone();
            let request = std::thread::spawn(move || {
                let outcome = if step == "measure" {
                    handle
                        .block_on(super::measure_prompt_fit("question", stop))
                        .map(|_| ())
                } else {
                    handle
                        .block_on(super::generate_response("question", stop))
                        .map(|_| ())
                };
                answered.send(outcome).unwrap();
            });
            assert!(
                answer.recv_timeout(MODEL_GUARD_POLL * 6).is_err(),
                "{step} must still be waiting for the model"
            );
            cancelled.store(true, Ordering::SeqCst);
            assert_eq!(
                answer.recv_timeout(Duration::from_secs(5)).unwrap(),
                Err(REQUEST_CANCELLED.into()),
                "{step}"
            );
            request.join().unwrap();
        }

        // A request that keeps waiting gets the model when it is released.
        let (taken, was_taken) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let model = wait_for_model(&|| false);
            taken.send(model.is_some()).unwrap();
        });
        assert!(was_taken.recv_timeout(MODEL_GUARD_POLL * 3).is_err());
        release.send(()).unwrap();
        assert!(was_taken.recv_timeout(Duration::from_secs(5)).unwrap());
        waiter.join().unwrap();
        generation.join().unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    #[test]
    fn only_complete_text_succeeds_and_both_sdk_contracts_enforce_blocks() {
        assert_eq!(check_response_status(0), Ok(()));
        for status in [2, 4, 5] {
            let failure = check_response_status(status).unwrap_err();
            assert!(failure.refused());
            assert!(!failure.into_message().contains("failed"));
        }
        for (status, hint) in [
            (3, "context"),
            (7, "adapter"),
            (8, "language"),
            (9, "languages"),
            (10, "video memory"),
            (11, "Game Mode"),
        ] {
            let failure = check_response_status(status).unwrap_err();
            assert!(matches!(failure, GenerationFailure::Request(_)));
            assert!(failure.into_message().contains(hint));
        }
        for status in [1, 6, 12345] {
            assert!(matches!(
                check_response_status(status),
                Err(GenerationFailure::Runtime(_))
            ));
        }
    }

    #[test]
    fn reassembly_reduces_the_budget_until_the_minimum_without_cutting_strings() {
        let fit = PhiPromptFit {
            input_utf16_units: 1_000,
            usable_utf16_units: 999,
            fits: false,
        };
        assert_eq!(fit.reduced_budget(800, 320), Some(600));
        assert_eq!(fit.reduced_budget(321, 320), Some(320));
        assert_eq!(fit.reduced_budget(320, 320), None);
        assert_eq!(
            PhiPromptFit { fits: true, ..fit }.reduced_budget(800, 320),
            None
        );
    }

    #[test]
    fn a_runtime_revision_partitions_caches_and_capacity_never_invents_a_name() {
        let profile = |version: Option<&str>| {
            RetailModel {
                identity: Some(RetailModelIdentity {
                    name: "Test model".into(),
                    version: version.map(str::to_owned),
                }),
                units: Some(25_000),
            }
            .context()
        };
        let model = profile(Some("1.0"));
        assert_eq!(model.budget_chars, 12_000);
        assert_ne!(
            model.fingerprint("same"),
            profile(Some("2.0")).fingerprint("same")
        );
        assert_eq!(profile(None).label.as_deref(), Some("Test model"));
        assert!(profile(None).cache_identity.is_none());
        let unknown = RetailModel {
            identity: None,
            units: Some(30_000),
        }
        .context();
        assert!(unknown.label.is_none());
        assert!(unknown.cache_identity.is_none());
        let mut usage = wfdiag_native_ai_chat::ProviderUse::for_provider(
            wfdiag_native_ai_provider::AIProvider::PhiSilica,
            None,
        );
        model.attribute(&mut usage);
        assert_eq!(usage.actual_models, ["Test model (1.0)"]);
    }

    #[test]
    fn discovery_stops_before_activation_without_package_identity() {
        let status = probe_retail(false, Some(26_200), || panic!("no WinRT call"));
        assert!(!status.available);
        assert_eq!(status.error_code.as_deref(), Some("NO_PACKAGE_IDENTITY"));
        assert!(status.message.contains("Microsoft Store"));
        assert!(status.ready_state.is_none());
        assert!(status.engine.is_none());
    }

    #[test]
    fn readiness_is_authoritative_on_every_windows_build() {
        for build in [None, Some(26_100), Some(26_300)] {
            for (value, expected, may_prepare) in [
                (0, "Ready", true),
                (1, "NotReady", true),
                (2, "NotSupportedOnCurrentSystem", false),
                (3, "DisabledByUser", false),
                (4, "CapabilityMissing", false),
                (5, "NotCompatibleWithSystemHardware", false),
                (6, "OSUpdateNeeded", false),
                (99, "Unknown", false),
            ] {
                let status = probe_retail(true, build, || Ok(value));
                assert_eq!(status.ready_state.as_deref(), Some(expected));
                assert_eq!(status.available, may_prepare);
                assert_eq!(status.engine.is_some(), may_prepare);
                assert!(!status.message.contains("Aion"));
                assert!(!status.message.contains("Phi"));
                assert_ne!(status.message, "");
            }
        }
        let denied = probe_retail(true, None, || Err(0x8007_0005));
        assert_eq!(denied.error_code.as_deref(), Some("0x80070005"));
        assert!(!denied.available);
        assert!(denied.message.contains("systemAIModels"));
        assert!(!denied.message.contains("token"));
    }

    #[test]
    fn only_usable_live_properties_can_identify_the_retail_model() {
        let parse = RetailModelIdentity::from_properties;
        for name in [
            None,
            Some(" ".into()),
            Some("model\nname".into()),
            Some("a".repeat(129)),
        ] {
            assert!(parse(name, Some("1.0".into())).is_none());
        }
        assert_eq!(
            parse(Some(" Phi Silica ".into()), None).unwrap().label(),
            "Phi Silica"
        );
        let actual = parse(Some("Aion Instruct".into()), Some(" 1.0 ".into())).unwrap();
        assert_eq!(actual.label(), "Aion Instruct (1.0)");
    }

    fn test_directory(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "wfdiag_phi_{label}_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&directory).expect("create test directory");
        directory
    }

    #[test]
    fn poll_interval_backs_off_after_the_first_moments() {
        // #205: responsive while a fast completion is plausible, then cheap.
        assert_eq!(
            async_poll_interval(Duration::ZERO),
            Duration::from_millis(10)
        );
        assert_eq!(
            async_poll_interval(Duration::from_millis(499)),
            Duration::from_millis(10)
        );
        assert_eq!(
            async_poll_interval(Duration::from_millis(500)),
            Duration::from_millis(50)
        );
        assert_eq!(
            async_poll_interval(Duration::from_secs(90)),
            Duration::from_millis(50)
        );
        // A cancellation check must never wait longer than a UI frame budget.
        assert!(async_poll_interval(Duration::from_secs(600)) <= Duration::from_millis(50));
    }

    #[test]
    fn changed_mode_is_the_documented_sta_hresult() {
        // #191: the value the apartment guard tolerates instead of treating a
        // pre-existing STA thread as a hard failure.
        assert_eq!(RPC_E_CHANGED_MODE.cast_unsigned(), 0x8001_0106);
    }

    #[test]
    fn debug_log_lives_under_the_app_local_data_directory() {
        // #217: no more hardcoded C:\temp.
        let path = phi_log_path_in(Path::new("C:/Users/x/AppData/Local"));
        assert_eq!(
            path,
            Path::new("C:/Users/x/AppData/Local")
                .join("WFDiag")
                .join("logs")
                .join("phi-silica.log")
        );
        assert!(!path.starts_with("C:/temp"));
    }

    #[test]
    fn debug_log_appends_to_a_plain_file_and_creates_it_when_absent() {
        let directory = test_directory("log_plain");
        let path = directory.join("phi-silica.log");

        let mut file = open_log_file(&path).expect("create the log");
        std::io::Write::write_all(&mut file, b"first\n").expect("write");
        drop(file);
        let mut file = open_log_file(&path).expect("reopen the log");
        std::io::Write::write_all(&mut file, b"second\n").expect("append");
        drop(file);

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\nsecond\n");
        std::fs::remove_dir_all(&directory).ok();
    }

    #[cfg(unix)]
    #[test]
    fn debug_log_refuses_a_planted_symlink_or_hard_link() {
        // #217: appending through a link planted at the log path would write
        // into a file of someone else's choosing.
        let directory = test_directory("log_links");
        let victim = directory.join("victim.txt");
        std::fs::write(&victim, b"untouched").expect("write victim");

        let symlinked = directory.join("symlinked.log");
        std::os::unix::fs::symlink(&victim, &symlinked).expect("symlink");
        assert!(open_log_file(&symlinked).is_none());

        let hard_linked = directory.join("hardlinked.log");
        std::fs::hard_link(&victim, &hard_linked).expect("hard link");
        assert!(open_log_file(&hard_linked).is_none());

        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
        std::fs::remove_dir_all(&directory).ok();
    }
}
