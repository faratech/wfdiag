//! Native WMI wrapper using windows-rs crate directly
//! Replaces the wmi crate with direct COM calls

use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::BuildHasher;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Variant::{
    VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_DATE, VT_EMPTY, VT_I1, VT_I2, VT_I4, VT_I8, VT_NULL,
    VT_R4, VT_R8, VT_UI1, VT_UI2, VT_UI4, VT_UI8, VariantClear,
};
use windows::Win32::System::Wmi::{
    CIM_FLAG_ARRAY, CIM_UINT32, IWbemClassObject, IWbemContext, IWbemLocator, IWbemServices,
    WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_NONSYSTEM_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WBEM_FLAG_RETURN_WBEM_COMPLETE, WbemContext, WbemLocator,
};
use windows::core::{BSTR, PCWSTR};

const WMI_NEXT_TIMEOUT_MS: i32 = 30_000;
const WBEM_S_TIMEDOUT: i32 = 0x0004_0004;

/// WMI hands a CIM `uint32` over in a signed 32-bit VARIANT (`VT_I4`), so a
/// value above `i32::MAX` arrives negative. The property's CIM type says which
/// reading is meant; an array property reports the element type with
/// `CIM_FLAG_ARRAY` set. Every other type keeps the signed value.
fn i4_to_json(cim_type: i32, raw: i32) -> Value {
    if cim_type & !CIM_FLAG_ARRAY.0 == CIM_UINT32.0 {
        json!(raw.cast_unsigned())
    } else {
        json!(raw)
    }
}

// Thread-local COM initialization state
thread_local! {
    static COM_INITIALIZED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// One reused WMI connection per thread, keyed by namespace (2026-09-03
    /// audit: a full scan paid CoCreateInstance + ConnectServer +
    /// CoSetProxyBlanket once per task, ~25 times). COM objects are
    /// thread-affine, so the cache is thread-local; every
    /// [`WmiConnection`] handed out shares the cached `IWbemServices`
    /// pointer, and dropping a handle never closes the shared connection.
    static REUSED_SERVICES:
        RefCell<Vec<(String, IWbemServices, std::time::Instant)>> =
        const { RefCell::new(Vec::new()) };
}

/// Evict the cached connection when older than this: WMI can go away
/// (service restart), so no cached connection is trusted forever.
const WMI_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(300);

/// Initialize COM for the current thread if not already done.
///
/// # Apartment choice, and why there is no `CoUninitialize` (issue #224)
///
/// The thread joins the **multi-threaded** apartment (`COINIT_MULTITHREADED`).
/// A stale comment here used to claim `COINIT_APARTMENTTHREADED` "for better
/// compatibility with GUI apps like Tauri"; the code has always passed
/// `COINIT_MULTITHREADED` and must keep doing so — WMI queries run on Tokio
/// blocking-pool threads, which have no message pump, and an STA there would
/// deadlock the first cross-apartment call.
///
/// The matching `CoUninitialize` is deliberately omitted: initialization is
/// once per thread and scoped to that thread's whole lifetime. A
/// [`WmiConnection`] holds live `IWbemServices` proxies that may outlast any
/// single call on the thread, so uninitializing at the end of a query would
/// invalidate them. The threads involved live until process exit, at which
/// point the apartment is torn down with the process anyway.
fn ensure_com_initialized() -> Result<()> {
    COM_INITIALIZED.with(|initialized| {
        if !initialized.get() {
            unsafe {
                // The result can be S_OK, S_FALSE (already initialized), or
                // RPC_E_CHANGED_MODE (this thread is already in an STA) - all
                // are acceptable, WMI still works.
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);

                // S_OK = success, S_FALSE = already initialized (fine)
                // RPC_E_CHANGED_MODE = already in STA (also fine, we can still use WMI)
                if hr.is_err() {
                    let code = hr.0.cast_unsigned();
                    // 0x8001_0106 = RPC_E_CHANGED_MODE - COM already initialized in different mode
                    // This is OK - we can still use WMI
                    if code != 0x8001_0106 && code != 1 {
                        // 1 = S_FALSE
                        // Only log, don't fail - COM might still work
                        eprintln!("CoInitializeEx returned: 0x{code:08X}");
                    }
                }

                // CoInitializeSecurity can only be called once per process.
                // If it fails, that's OK - security was likely already set by Tauri.
                // We don't need to set it ourselves.
            }
            initialized.set(true);
        }
        Ok(())
    })
}

/// Native WMI connection
/// Note: WMI COM objects are thread-local. This connection must be used
/// and dropped on the same thread it was created on.
pub struct WmiConnection {
    services: IWbemServices,
    /// The namespace this handle came from, so a failed query can evict the
    /// per-thread cache entry that produced it (2026-09-03 audit).
    namespace: Option<String>,
    // PhantomData to prevent Send/Sync auto-implementation
    _marker: std::marker::PhantomData<*const ()>,
}

impl WmiConnection {
    /// Create a new WMI connection to the default namespace (root\cimv2)
    ///
    /// # Errors
    /// Returns an error when COM cannot be initialized, `WbemLocator` cannot
    /// be created, or the namespace connection is refused.
    pub fn new() -> Result<Self> {
        Self::with_namespace("root\\cimv2")
    }

    /// Create a WMI connection to a specific namespace
    ///
    /// # Errors
    /// Returns an error when COM cannot be initialized, `WbemLocator` cannot
    /// be created, or `namespace` cannot be connected to.
    pub fn with_namespace(namespace: &str) -> Result<Self> {
        ensure_com_initialized()?;

        // Cache hit: hand out another handle to the shared connection.
        if let Some(services) = REUSED_SERVICES.with(|slot| {
            slot.borrow()
                .iter()
                .find(|(cached, _, created)| {
                    cached == namespace && created.elapsed() < WMI_CACHE_TTL
                })
                .map(|(_, services, _)| services.clone())
        }) {
            return Ok(Self {
                services,
                namespace: Some(namespace.to_string()),
                _marker: std::marker::PhantomData,
            });
        }

        unsafe {
            // Create WbemLocator instance
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| anyhow!("Failed to create WbemLocator: {e}"))?;

            // Connect to the namespace
            let namespace_bstr = BSTR::from(namespace);
            let services = locator
                .ConnectServer(
                    &namespace_bstr,
                    &BSTR::new(),
                    &BSTR::new(),
                    &BSTR::new(),
                    0,
                    &BSTR::new(),
                    None,
                )
                .map_err(|e| anyhow!("Failed to connect to WMI namespace '{namespace}': {e}"))?;

            // Set security on the proxy
            // CoSetProxyBlanket(proxy, authn_svc, authz_svc, server_princ_name, authn_level, imp_level, auth_info, capabilities)
            CoSetProxyBlanket(
                &services,
                10, // RPC_C_AUTHN_WINNT
                0,  // RPC_C_AUTHZ_NONE
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_DEFAULT,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )
            .ok();

            // Cache the connection for subsequent tasks on this thread.
            REUSED_SERVICES.with(|slot| {
                let mut entries = slot.borrow_mut();
                if let Some(existing) = entries
                    .iter_mut()
                    .find(|(cached, _, _)| cached == namespace)
                {
                    *existing = (
                        namespace.to_string(),
                        services.clone(),
                        std::time::Instant::now(),
                    );
                } else {
                    if entries.len() >= 4 {
                        entries.remove(0);
                    }
                    entries.push((
                        namespace.to_string(),
                        services.clone(),
                        std::time::Instant::now(),
                    ));
                }
            });

            Ok(Self {
                services,
                namespace: Some(namespace.to_string()),
                _marker: std::marker::PhantomData,
            })
        }
    }

    /// Execute a WQL query and return results as JSON
    ///
    /// # Errors
    /// Returns an error when the provider rejects the query, enumeration
    /// fails or times out, or the query panics inside the COM layer. The
    /// panic branch is reachable only in unwind builds (dev/test); the
    /// release profile builds with `panic = "abort"`, where a panic ends
    /// the process before `catch_unwind` could observe it.
    pub fn query(&self, wql: &str) -> Result<Vec<HashMap<String, Value>>> {
        self.query_with_context(wql, &[])
    }

    /// Execute a WQL query with named values for the provider. Some
    /// providers answer differently depending on them: the firewall classes
    /// read the stored local policy unless `PolicyStore` names another store.
    ///
    /// # Errors
    /// Same failures as [`WmiConnection::query`], and a context that could
    /// not be created.
    pub fn query_with_context(
        &self,
        wql: &str,
        context: &[(&str, &str)],
    ) -> Result<Vec<HashMap<String, Value>>> {
        // Unwind builds only: keep a panicking extraction from taking the
        // worker down. Under `panic = "abort"` (release) the first line of
        // defense is moot, but the guard is free.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.query_internal(wql, context)
        }));

        match result {
            Ok(r) => {
                // A failed query on a cached connection is most plausibly a
                // dead connection (service restart, RPC reset): evict the
                // cache entry so the next call reconnects instead of
                // failing for the rest of the TTL (2026-09-03 audit).
                if r.is_err()
                    && let Some(namespace) = &self.namespace
                {
                    REUSED_SERVICES.with(|slot| {
                        slot.borrow_mut()
                            .retain(|(cached, _, _)| cached != namespace);
                    });
                }
                r
            }
            Err(_) => Err(anyhow!("WMI query panicked")),
        }
    }

    /// The named values a provider reads beside the query, or `None` when
    /// there are none.
    fn provider_context(values: &[(&str, &str)]) -> Result<Option<IWbemContext>> {
        if values.is_empty() {
            return Ok(None);
        }
        // SAFETY: COM is initialised on this thread (a connection exists).
        // Each name is a NUL-terminated buffer that outlives its call, and
        // each VARIANT is owned here and released when it goes out of scope.
        unsafe {
            let context: IWbemContext = CoCreateInstance(&WbemContext, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| anyhow!("WMI context is unavailable: {e}"))?;
            for (name, value) in values {
                let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
                let value = VARIANT::from(*value);
                context
                    .SetValue(PCWSTR(name.as_ptr()), 0, &raw const value)
                    .map_err(|e| anyhow!("WMI context value was refused: {e}"))?;
            }
            Ok(Some(context))
        }
    }

    fn query_internal(
        &self,
        wql: &str,
        context: &[(&str, &str)],
    ) -> Result<Vec<HashMap<String, Value>>> {
        let context = Self::provider_context(context)?;
        unsafe {
            let query_lang = BSTR::from("WQL");
            let query_str = BSTR::from(wql);

            let enumerator = self
                .services
                .ExecQuery(
                    &query_lang,
                    &query_str,
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    context.as_ref(),
                )
                .map_err(|e| anyhow!("WMI query failed for '{wql}': {e}"))?;

            let mut results = Vec::new();

            loop {
                // Batch up to 32 WMI objects per COM/RPC roundtrip instead of
                // 1 at a time to cut cross-process WmiPrvSE overhead on large
                // classes (services, drivers, PnP devices).
                let mut objects: [Option<IWbemClassObject>; 32] = [const { None }; 32];
                let mut returned: u32 = 0;

                let hr = enumerator.Next(WMI_NEXT_TIMEOUT_MS, &mut objects, &raw mut returned);

                if hr.0 == WBEM_S_TIMEDOUT {
                    return Err(anyhow!("WMI query timed out for '{wql}'"));
                }
                if hr.is_err() {
                    return Err(anyhow!("WMI enumeration failed for '{wql}': {hr:?}"));
                }
                if returned == 0 {
                    break;
                }

                for slot in objects.iter_mut().take(returned as usize) {
                    if let Some(obj) = slot.take() {
                        // Unwind builds (dev/test): skip an object whose extraction
                        // panics instead of failing the whole query. Release builds
                        // use `panic = "abort"`, where the panic ends the process
                        // before this guard could run.
                        if let Ok(props) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                self.extract_properties(&obj)
                            }))
                        {
                            results.push(props);
                        }
                    }
                }
            }

            Ok(results)
        }
    }

    /// Execute a simple SELECT * query on a WMI class
    ///
    /// # Errors
    /// Same failures as [`WmiConnection::query`].
    pub fn query_class(&self, class_name: &str) -> Result<Vec<HashMap<String, Value>>> {
        self.query(&format!("SELECT * FROM {class_name}"))
    }

    /// Execute `SELECT` over every property of a class except `excluded`.
    ///
    /// Some properties are computed when asked for and cost far more than the
    /// rest: `Win32_Processor.LoadPercentage` samples the processor for about
    /// a second. The property list comes from the class itself, so a property
    /// that a Windows version lacks or adds is never named by hand.
    ///
    /// # Errors
    /// Same failures as [`WmiConnection::query`], and a class whose definition
    /// cannot be read.
    pub fn query_class_without(
        &self,
        class_name: &str,
        excluded: &[&str],
    ) -> Result<Vec<HashMap<String, Value>>> {
        let kept: Vec<String> = self
            .class_property_names(class_name)?
            .into_iter()
            .filter(|name| {
                !excluded
                    .iter()
                    .any(|left_out| left_out.eq_ignore_ascii_case(name))
            })
            .collect();
        if kept.is_empty() {
            return Err(anyhow!(
                "WMI class '{class_name}' has no property left to read"
            ));
        }
        self.query(&format!("SELECT {} FROM {class_name}", kept.join(", ")))
    }

    /// The names of a class's own (non-system) properties.
    fn class_property_names(&self, class_name: &str) -> Result<Vec<String>> {
        // SAFETY: `services` is a live connection on this thread. The class
        // object is owned here, and each name BSTR is owned by the loop and
        // freed when it is dropped. Value, type and flavor may be null.
        unsafe {
            let mut class: Option<IWbemClassObject> = None;
            self.services
                .GetObject(
                    &BSTR::from(class_name),
                    WBEM_FLAG_RETURN_WBEM_COMPLETE,
                    None,
                    Some(&raw mut class),
                    None,
                )
                .map_err(|e| anyhow!("WMI class '{class_name}' could not be read: {e}"))?;
            let class =
                class.ok_or_else(|| anyhow!("WMI class '{class_name}' was not returned"))?;
            class
                .BeginEnumeration(WBEM_FLAG_NONSYSTEM_ONLY.0)
                .map_err(|e| anyhow!("WMI class '{class_name}' could not be listed: {e}"))?;
            let mut names = Vec::new();
            loop {
                let mut name = BSTR::new();
                let step = class.Next(
                    0,
                    &raw mut name,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if step.is_err() || name.is_empty() {
                    break;
                }
                names.push(name.display().to_string());
            }
            let _ = class.EndEnumeration();
            Ok(names)
        }
    }

    /// Extract all properties from a WMI object. Properties that fail to read
    /// are skipped rather than failing the object, so this cannot fail.
    fn extract_properties(&self, obj: &IWbemClassObject) -> HashMap<String, Value> {
        let mut props = HashMap::new();

        unsafe {
            obj.BeginEnumeration(WBEM_FLAG_NONSYSTEM_ONLY.0).ok();

            loop {
                let mut name = BSTR::new();
                let mut value = VARIANT::default();
                let mut cim_type: i32 = 0;
                let mut flavor: i32 = 0;

                let hr = obj.Next(
                    0,
                    &raw mut name,
                    &raw mut value,
                    &raw mut cim_type,
                    &raw mut flavor,
                );

                if hr.is_err() {
                    break;
                }

                let prop_name = name.display().to_string();
                if prop_name.is_empty() {
                    break;
                }

                let json_value = self.variant_to_json(&value, cim_type);
                props.insert(prop_name, json_value);

                // Free the VARIANT's heap payload (BSTR / SAFEARRAY / COM ref). The Win32
                // VARIANT has no Drop, so without this every string/array-valued
                // WMI property leaks for the life of the process. `value` is re-zeroed by
                // VARIANT::default() at the top of the next iteration.
                let _ = VariantClear(&raw mut value);
            }

            obj.EndEnumeration().ok();
        }

        props
    }

    /// Convert a VARIANT to JSON Value. `cim_type` is the property's declared
    /// CIM type, which the VARIANT type alone does not carry.
    fn variant_to_json(&self, variant: &VARIANT, cim_type: i32) -> Value {
        unsafe {
            let vt = variant.Anonymous.Anonymous.vt;

            // Handle arrays first (check the VT_ARRAY flag)
            if (vt.0 & VT_ARRAY.0) != 0 {
                return self.safearray_to_json(variant, cim_type);
            }

            match vt {
                VT_NULL | VT_EMPTY => Value::Null,

                VT_BOOL => {
                    let b = variant.Anonymous.Anonymous.Anonymous.boolVal;
                    json!(b.0 != 0)
                }

                VT_BSTR => {
                    // Use the windows crate's safe BSTR handling
                    let bstr = &variant.Anonymous.Anonymous.Anonymous.bstrVal;
                    // BSTR len() returns 0 for null/empty, and display() is safe
                    if bstr.is_empty() {
                        json!("")
                    } else {
                        json!(bstr.display().to_string())
                    }
                }

                VT_I1 => {
                    let i = variant.Anonymous.Anonymous.Anonymous.cVal;
                    json!(i)
                }

                VT_I2 => {
                    let i = variant.Anonymous.Anonymous.Anonymous.iVal;
                    json!(i)
                }

                VT_I4 => {
                    let i = variant.Anonymous.Anonymous.Anonymous.lVal;
                    i4_to_json(cim_type, i)
                }

                VT_I8 => {
                    let i = variant.Anonymous.Anonymous.Anonymous.llVal;
                    json!(i)
                }

                VT_UI1 => {
                    let u = variant.Anonymous.Anonymous.Anonymous.bVal;
                    json!(u)
                }

                VT_UI2 => {
                    let u = variant.Anonymous.Anonymous.Anonymous.uiVal;
                    json!(u)
                }

                VT_UI4 => {
                    let u = variant.Anonymous.Anonymous.Anonymous.ulVal;
                    json!(u)
                }

                VT_UI8 => {
                    let u = variant.Anonymous.Anonymous.Anonymous.ullVal;
                    json!(u)
                }

                VT_R4 => {
                    let f = variant.Anonymous.Anonymous.Anonymous.fltVal;
                    json!(f)
                }

                VT_R8 => {
                    let f = variant.Anonymous.Anonymous.Anonymous.dblVal;
                    json!(f)
                }

                VT_DATE => {
                    let d = variant.Anonymous.Anonymous.Anonymous.date;
                    json!(d)
                }

                _ => {
                    // For other types, return null to avoid crashes
                    Value::Null
                }
            }
        }
    }

    /// Convert a `SafeArray` VARIANT to JSON array
    // One arm per SAFEARRAY element type, so the length is inherent; the
    // element count is non-negative by the `ubound < lbound` guard above it,
    // and `self` is kept for symmetry with the other converters.
    #[allow(
        clippy::too_many_lines,
        clippy::unused_self,
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation
    )]
    fn safearray_to_json(&self, variant: &VARIANT, cim_type: i32) -> Value {
        unsafe {
            use windows::Win32::System::Ole::{
                SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
            };

            let psa = variant.Anonymous.Anonymous.Anonymous.parray;
            if psa.is_null() {
                return json!([]);
            }

            let Ok(lbound) = SafeArrayGetLBound(psa, 1) else {
                return json!([]);
            };
            let Ok(ubound) = SafeArrayGetUBound(psa, 1) else {
                return json!([]);
            };

            if ubound < lbound {
                return json!([]);
            }

            let count = (ubound - lbound + 1) as usize;
            if count > 1000 {
                return json!(format!("[Array: {} elements]", count));
            }

            let base_vt = variant.Anonymous.Anonymous.vt.0 & !VT_ARRAY.0;
            let mut arr = Vec::new();

            for i in lbound..=ubound {
                let idx = i;

                if base_vt == VT_BSTR.0 {
                    // SafeArrayGetElement for BSTR returns a copy that we own
                    let mut bstr: BSTR = BSTR::new();
                    if SafeArrayGetElement(
                        psa,
                        &raw const idx,
                        (&raw mut bstr).cast::<std::ffi::c_void>(),
                    )
                    .is_ok()
                    {
                        // BSTR::display() handles null and empty cases
                        let s = bstr.display().to_string();
                        arr.push(json!(s));
                        // BSTR will be freed when it goes out of scope (Drop impl)
                    }
                } else if base_vt == VT_I4.0 {
                    let mut val: i32 = 0;
                    if SafeArrayGetElement(
                        psa,
                        &raw const idx,
                        (&raw mut val).cast::<std::ffi::c_void>(),
                    )
                    .is_ok()
                    {
                        arr.push(i4_to_json(cim_type, val));
                    }
                } else if base_vt == VT_UI1.0 {
                    let mut val: u8 = 0;
                    if SafeArrayGetElement(
                        psa,
                        &raw const idx,
                        (&raw mut val).cast::<std::ffi::c_void>(),
                    )
                    .is_ok()
                    {
                        arr.push(json!(val));
                    }
                } else if base_vt == VT_UI2.0 {
                    let mut val: u16 = 0;
                    if SafeArrayGetElement(
                        psa,
                        &raw const idx,
                        (&raw mut val).cast::<std::ffi::c_void>(),
                    )
                    .is_ok()
                    {
                        arr.push(json!(val));
                    }
                } else if base_vt == VT_UI4.0 {
                    let mut val: u32 = 0;
                    if SafeArrayGetElement(
                        psa,
                        &raw const idx,
                        (&raw mut val).cast::<std::ffi::c_void>(),
                    )
                    .is_ok()
                    {
                        arr.push(json!(val));
                    }
                } else if base_vt == VT_I2.0 {
                    let mut val: i16 = 0;
                    if SafeArrayGetElement(
                        psa,
                        &raw const idx,
                        (&raw mut val).cast::<std::ffi::c_void>(),
                    )
                    .is_ok()
                    {
                        arr.push(json!(val));
                    }
                } else if base_vt == VT_I8.0 {
                    let mut val: i64 = 0;
                    if SafeArrayGetElement(
                        psa,
                        &raw const idx,
                        (&raw mut val).cast::<std::ffi::c_void>(),
                    )
                    .is_ok()
                    {
                        arr.push(json!(val));
                    }
                } else if base_vt == VT_UI8.0 {
                    let mut val: u64 = 0;
                    if SafeArrayGetElement(
                        psa,
                        &raw const idx,
                        (&raw mut val).cast::<std::ffi::c_void>(),
                    )
                    .is_ok()
                    {
                        arr.push(json!(val));
                    }
                } else if base_vt == VT_R4.0 {
                    let mut val: f32 = 0.0;
                    if SafeArrayGetElement(
                        psa,
                        &raw const idx,
                        (&raw mut val).cast::<std::ffi::c_void>(),
                    )
                    .is_ok()
                    {
                        arr.push(json!(val));
                    }
                } else if base_vt == VT_R8.0 {
                    let mut val: f64 = 0.0;
                    if SafeArrayGetElement(
                        psa,
                        &raw const idx,
                        (&raw mut val).cast::<std::ffi::c_void>(),
                    )
                    .is_ok()
                    {
                        arr.push(json!(val));
                    }
                } else if base_vt == VT_BOOL.0 {
                    let mut val: i16 = 0;
                    if SafeArrayGetElement(
                        psa,
                        &raw const idx,
                        (&raw mut val).cast::<std::ffi::c_void>(),
                    )
                    .is_ok()
                    {
                        arr.push(json!(val != 0));
                    }
                }
                // Skip unknown types
            }

            if arr.is_empty() && count > 0 {
                json!(format!(
                    "[Array: {} elements, type 0x{:04X}]",
                    count, base_vt
                ))
            } else {
                json!(arr)
            }
        }
    }
}

// Convenience functions (currently unused but available for future use)
/// Run one WQL query against `root\cimv2` on a fresh connection.
///
/// # Errors
/// Same failures as [`WmiConnection::new`] and [`WmiConnection::query`].
#[allow(dead_code)]
pub fn wmi_query(wql: &str) -> Result<Vec<HashMap<String, Value>>> {
    let conn = WmiConnection::new()?;
    conn.query(wql)
}

/// Run one WQL query against `namespace` on a fresh connection.
///
/// # Errors
/// Same failures as [`WmiConnection::with_namespace`] and
/// [`WmiConnection::query`].
#[allow(dead_code)]
pub fn wmi_query_ns(namespace: &str, wql: &str) -> Result<Vec<HashMap<String, Value>>> {
    let conn = WmiConnection::with_namespace(namespace)?;
    conn.query(wql)
}

/// `SELECT * FROM <class_name>` against `root\cimv2` on a fresh connection.
///
/// # Errors
/// Same failures as [`WmiConnection::new`] and [`WmiConnection::query_class`].
#[allow(dead_code)]
pub fn wmi_query_class(class_name: &str) -> Result<Vec<HashMap<String, Value>>> {
    let conn = WmiConnection::new()?;
    conn.query_class(class_name)
}

#[allow(dead_code)]
#[must_use]
pub fn get_string<S: BuildHasher>(props: &HashMap<String, Value, S>, key: &str) -> Option<String> {
    props
        .get(key)
        .and_then(|v| v.as_str())
        .map(std::string::ToString::to_string)
}

#[allow(dead_code)]
#[must_use]
pub fn get_u64<S: BuildHasher>(props: &HashMap<String, Value, S>, key: &str) -> Option<u64> {
    props.get(key).and_then(serde_json::Value::as_u64)
}

#[allow(dead_code)]
#[must_use]
pub fn get_i64<S: BuildHasher>(props: &HashMap<String, Value, S>, key: &str) -> Option<i64> {
    props.get(key).and_then(serde_json::Value::as_i64)
}

#[allow(dead_code)]
#[must_use]
// Historical behaviour: WMI u32 properties round-trip through JSON as u64,
// and an oversized value truncates rather than disappearing.
#[allow(clippy::cast_possible_truncation)]
pub fn get_u32<S: BuildHasher>(props: &HashMap<String, Value, S>, key: &str) -> Option<u32> {
    props
        .get(key)
        .and_then(serde_json::Value::as_u64)
        .map(|u| u as u32)
}

#[allow(dead_code)]
#[must_use]
pub fn get_bool<S: BuildHasher>(props: &HashMap<String, Value, S>, key: &str) -> Option<bool> {
    props.get(key).and_then(serde_json::Value::as_bool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wmi_connection() {
        let conn = WmiConnection::new();
        assert!(conn.is_ok());
    }

    /// The firewall check depends on the provider seeing `PolicyStore`. A
    /// store that does not exist must be refused, which can only happen if
    /// the value arrived; the active store answers with the three profiles.
    #[test]
    fn a_context_value_reaches_the_provider() {
        const PROFILES: &str = "SELECT Name, Enabled FROM MSFT_NetFirewallProfile";
        let connection = WmiConnection::with_namespace(r"root\StandardCimv2").unwrap();
        if let Err(error) = connection.query(PROFILES) {
            // Nothing to compare against where the firewall provider itself
            // cannot answer, such as a machine with its service stopped.
            eprintln!("skipped: the firewall provider is unavailable here ({error})");
            return;
        }

        let active = connection
            .query_with_context(PROFILES, &[("PolicyStore", "ActiveStore")])
            .unwrap();
        let mut names: Vec<String> = active
            .iter()
            .filter_map(|row| get_string(row, "Name"))
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["Domain", "Private", "Public"]);

        let unknown = connection.query_with_context(PROFILES, &[("PolicyStore", "NoSuchStore")]);
        assert!(
            unknown.as_ref().map_or(true, Vec::is_empty),
            "a store that does not exist answered: {unknown:?}"
        );
    }

    /// Leaving out a property returns every other one, as `SELECT *` does.
    #[test]
    fn a_class_can_be_read_without_one_of_its_properties() {
        let connection = WmiConnection::new().unwrap();
        let everything = connection.query_class("Win32_OperatingSystem").unwrap();
        let without = connection
            .query_class_without("Win32_OperatingSystem", &["FreePhysicalMemory"])
            .unwrap();
        assert_eq!(everything.len(), 1);
        assert_eq!(without.len(), 1);
        let mut expected: Vec<&String> = everything[0]
            .keys()
            .filter(|name| name.as_str() != "FreePhysicalMemory")
            .collect();
        let mut got: Vec<&String> = without[0].keys().collect();
        expected.sort();
        got.sort();
        assert_eq!(got, expected);
        assert!(
            connection
                .query_class_without("Win32_OperatingSystem", &["*"])
                .is_ok()
        );
    }

    #[test]
    fn a_uint32_property_is_read_unsigned_and_other_types_keep_their_sign() {
        use windows::Win32::System::Wmi::{CIM_SINT32, CIM_UINT16};

        assert_eq!(i4_to_json(CIM_UINT32.0, -1), json!(4_294_967_295_u32));
        assert_eq!(
            i4_to_json(CIM_UINT32.0, -1_048_576),
            json!(4_293_918_720_u32)
        );
        assert_eq!(i4_to_json(CIM_UINT32.0, 7), json!(7));
        // An array property reports its element type with the array flag.
        assert_eq!(
            i4_to_json(CIM_UINT32.0 | CIM_FLAG_ARRAY.0, -1),
            json!(4_294_967_295_u32)
        );
        assert_eq!(i4_to_json(CIM_SINT32.0, -1), json!(-1));
        assert_eq!(i4_to_json(CIM_SINT32.0 | CIM_FLAG_ARRAY.0, -1), json!(-1));
        // A uint16 also travels as VT_I4 and never needs the wider reading.
        assert_eq!(i4_to_json(CIM_UINT16.0, 65_535), json!(65_535));
        // A property whose type was not reported keeps the signed value.
        assert_eq!(i4_to_json(0, -1), json!(-1));
    }
}
