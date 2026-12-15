#[repr(transparent)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AIFeatureReadyResult(windows_core::IUnknown);
windows_core::imp::interface_hierarchy!(
    AIFeatureReadyResult,
    windows_core::IUnknown,
    windows_core::IInspectable
);
impl AIFeatureReadyResult {
    pub fn Error(&self) -> windows_core::Result<windows_core::HRESULT> {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).Error)(
                windows_core::Interface::as_raw(self),
                &mut result__,
            )
            .map(|| result__)
        }
    }
    pub fn ErrorDisplayText(&self) -> windows_core::Result<windows_core::HSTRING> {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).ErrorDisplayText)(
                windows_core::Interface::as_raw(self),
                &mut result__,
            )
            .map(|| core::mem::transmute(result__))
        }
    }
    pub fn ExtendedError(&self) -> windows_core::Result<windows_core::HRESULT> {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).ExtendedError)(
                windows_core::Interface::as_raw(self),
                &mut result__,
            )
            .map(|| result__)
        }
    }
    pub fn Status(&self) -> windows_core::Result<AIFeatureReadyResultState> {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).Status)(
                windows_core::Interface::as_raw(self),
                &mut result__,
            )
            .map(|| result__)
        }
    }
    pub fn PackageInstallationFailed(&self) -> windows_core::Result<bool> {
        let this = &windows_core::Interface::cast::<IAIFeatureReadyResult2>(self)?;
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(this).PackageInstallationFailed)(
                windows_core::Interface::as_raw(this),
                &mut result__,
            )
            .map(|| result__)
        }
    }
}
impl windows_core::RuntimeType for AIFeatureReadyResult {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_class::<Self, IAIFeatureReadyResult>();
}
unsafe impl windows_core::Interface for AIFeatureReadyResult {
    type Vtable = <IAIFeatureReadyResult as windows_core::Interface>::Vtable;
    const IID: windows_core::GUID = <IAIFeatureReadyResult as windows_core::Interface>::IID;
    const INSPECTABLE: bool = true;
}
impl windows_core::RuntimeName for AIFeatureReadyResult {
    const NAME: &'static str = "Microsoft.Windows.AI.AIFeatureReadyResult";
}
unsafe impl Send for AIFeatureReadyResult {}
unsafe impl Sync for AIFeatureReadyResult {}
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AIFeatureReadyResultState(pub i32);
impl AIFeatureReadyResultState {
    pub const InProgress: Self = Self(0);
    pub const Success: Self = Self(1);
    pub const Failure: Self = Self(2);
}
impl windows_core::imp::TypeKind for AIFeatureReadyResultState {
    type TypeKind = windows_core::imp::CopyType;
}
impl windows_core::RuntimeType for AIFeatureReadyResultState {
    const SIGNATURE: windows_core::imp::ConstBuffer = windows_core::imp::ConstBuffer::from_slice(
        b"enum(Microsoft.Windows.AI.AIFeatureReadyResultState;i4)",
    );
    const NAME: windows_core::imp::ConstBuffer = windows_core::imp::ConstBuffer::from_slice(
        b"Microsoft.Windows.AI.AIFeatureReadyResultState",
    );
}
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AIFeatureReadyState(pub i32);
impl AIFeatureReadyState {
    pub const Ready: Self = Self(0);
    pub const NotReady: Self = Self(1);
    pub const NotSupportedOnCurrentSystem: Self = Self(2);
    pub const DisabledByUser: Self = Self(3);
    pub const CapabilityMissing: Self = Self(4);
    pub const NotCompatibleWithSystemHardware: Self = Self(5);
    pub const OSUpdateNeeded: Self = Self(6);
}
impl windows_core::imp::TypeKind for AIFeatureReadyState {
    type TypeKind = windows_core::imp::CopyType;
}
impl windows_core::RuntimeType for AIFeatureReadyState {
    const SIGNATURE: windows_core::imp::ConstBuffer = windows_core::imp::ConstBuffer::from_slice(
        b"enum(Microsoft.Windows.AI.AIFeatureReadyState;i4)",
    );
    const NAME: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::from_slice(b"Microsoft.Windows.AI.AIFeatureReadyState");
}
windows_core::imp::define_winrt_interface!(
    IAIFeatureReadyResult,
    IAIFeatureReadyResult_Vtbl,
    0x936a78a6_c242_5937_9814_e512d4193a6d,
    b"Microsoft.Windows.AI.IAIFeatureReadyResult"
);
#[repr(C)]
pub struct IAIFeatureReadyResult_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
    pub Error: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut windows_core::HRESULT,
    ) -> windows_core::HRESULT,
    pub ErrorDisplayText: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT,
    pub ExtendedError: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut windows_core::HRESULT,
    ) -> windows_core::HRESULT,
    pub Status: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut AIFeatureReadyResultState,
    ) -> windows_core::HRESULT,
}
windows_core::imp::define_winrt_interface!(
    IAIFeatureReadyResult2,
    IAIFeatureReadyResult2_Vtbl,
    0xec5f1d67_43c1_5bdb_b9f4_a0c7110582cb,
    b"Microsoft.Windows.AI.IAIFeatureReadyResult2"
);
#[repr(C)]
pub struct IAIFeatureReadyResult2_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
    pub PackageInstallationFailed:
        unsafe extern "system" fn(*mut core::ffi::c_void, *mut bool) -> windows_core::HRESULT,
}
windows_core::imp::define_winrt_interface!(
    IClosable,
    IClosable_Vtbl,
    0x30d5a829_7fa4_4026_83bb_d75bae4ea99e,
    b"Windows.Foundation.IClosable"
);
windows_core::imp::interface_hierarchy!(
    IClosable,
    windows_core::IUnknown,
    windows_core::IInspectable
);
impl IClosable {
    pub fn Close(&self) -> windows_core::Result<()> {
        unsafe {
            (windows_core::Interface::vtable(self).Close)(windows_core::Interface::as_raw(self))
                .ok()
        }
    }
}
impl windows_core::RuntimeName for IClosable {
    const NAME: &'static str = "Windows.Foundation.IClosable";
}
pub trait IClosable_Impl: windows_core::IUnknownImpl {
    fn Close(&self) -> windows_core::Result<()>;
}
impl IClosable_Vtbl {
    pub const fn new<Identity: IClosable_Impl, const OFFSET: isize>() -> Self {
        unsafe extern "system" fn Close<Identity: IClosable_Impl, const OFFSET: isize>(
            this: *mut core::ffi::c_void,
        ) -> windows_core::HRESULT {
            unsafe {
                let this: &Identity =
                    &*((this as *const *const ()).offset(OFFSET) as *const Identity);
                IClosable_Impl::Close(this).into()
            }
        }
        Self {
            base__: windows_core::IInspectable_Vtbl::new::<Identity, OFFSET>(),
            Close: Close::<Identity, OFFSET>,
        }
    }
    pub fn matches(iid: &windows_core::GUID) -> bool {
        iid == &<IClosable as windows_core::Interface>::IID
    }
}
#[repr(C)]
pub struct IClosable_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
    pub Close: unsafe extern "system" fn(*mut core::ffi::c_void) -> windows_core::HRESULT,
}
windows_core::imp::define_winrt_interface!(
    ILanguageModel,
    ILanguageModel_Vtbl,
    0x6331c629_8c86_5bfe_8c4e_9ca5573cc14b,
    b"Microsoft.Windows.AI.Text.ILanguageModel"
);
#[repr(C)]
pub struct ILanguageModel_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
}
windows_core::imp::define_winrt_interface!(
    ILanguageModel2,
    ILanguageModel2_Vtbl,
    0x653b714e_f9b3_51cb_954f_5ea58f63ab89,
    b"Microsoft.Windows.AI.Text.ILanguageModel2"
);
#[repr(C)]
pub struct ILanguageModel2_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
    pub GenerateResponseAsync: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT,
    pub GenerateResponseAsync2: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT,
    pub GenerateResponseAsync3: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT,
    GenerateResponseFromEmbeddingsAsync: usize,
    GenerateResponseFromEmbeddingsAsync2: usize,
    GenerateResponseFromEmbeddingsAsync3: usize,
    GenerateEmbeddingVectors: usize,
    GenerateEmbeddingVectors2: usize,
    pub GetUsablePromptLength: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut u64,
    ) -> windows_core::HRESULT,
    pub GetUsablePromptLength2: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut u64,
    ) -> windows_core::HRESULT,
}
windows_core::imp::define_winrt_interface!(
    ILanguageModel4,
    ILanguageModel4_Vtbl,
    0xd58f4b08_f3fb_5f50_905b_d23f7866d933,
    b"Microsoft.Windows.AI.Text.ILanguageModel4"
);
#[repr(C)]
pub struct ILanguageModel4_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
    pub ModelName: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT,
    pub ModelVersion: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT,
}
windows_core::imp::define_winrt_interface!(
    ILanguageModelContext,
    ILanguageModelContext_Vtbl,
    0x518b305c_7b69_5a33_8129_d47d6b8eec4e,
    b"Microsoft.Windows.AI.Text.ILanguageModelContext"
);
#[repr(C)]
pub struct ILanguageModelContext_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
}
windows_core::imp::define_winrt_interface!(
    ILanguageModelOptions,
    ILanguageModelOptions_Vtbl,
    0x7f380003_5a09_5f1f_afb0_aa483e3670cc,
    b"Microsoft.Windows.AI.Text.ILanguageModelOptions"
);
#[repr(C)]
pub struct ILanguageModelOptions_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
    pub Temperature:
        unsafe extern "system" fn(*mut core::ffi::c_void, *mut f32) -> windows_core::HRESULT,
    pub SetTemperature:
        unsafe extern "system" fn(*mut core::ffi::c_void, f32) -> windows_core::HRESULT,
    pub TopP: unsafe extern "system" fn(*mut core::ffi::c_void, *mut f32) -> windows_core::HRESULT,
    pub SetTopP: unsafe extern "system" fn(*mut core::ffi::c_void, f32) -> windows_core::HRESULT,
    pub TopK: unsafe extern "system" fn(*mut core::ffi::c_void, *mut u32) -> windows_core::HRESULT,
    pub SetTopK: unsafe extern "system" fn(*mut core::ffi::c_void, u32) -> windows_core::HRESULT,
}
windows_core::imp::define_winrt_interface!(
    ILanguageModelResponseResult,
    ILanguageModelResponseResult_Vtbl,
    0x3a256fff_a426_5d3b_8e4b_3ac84162471e,
    b"Microsoft.Windows.AI.Text.ILanguageModelResponseResult"
);
#[repr(C)]
pub struct ILanguageModelResponseResult_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
    pub Text: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT,
    pub Status: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut LanguageModelResponseStatus,
    ) -> windows_core::HRESULT,
    pub ExtendedError: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut windows_core::HRESULT,
    ) -> windows_core::HRESULT,
}
windows_core::imp::define_winrt_interface!(
    ILanguageModelStatics,
    ILanguageModelStatics_Vtbl,
    0x8f18f9af_6095_553b_8d9d_6bcc98026546,
    b"Microsoft.Windows.AI.Text.ILanguageModelStatics"
);
#[repr(C)]
pub struct ILanguageModelStatics_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
    pub GetReadyState: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut AIFeatureReadyState,
    ) -> windows_core::HRESULT,
    pub EnsureReadyAsync: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT,
    pub CreateAsync: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT,
}
#[repr(transparent)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LanguageModel(windows_core::IUnknown);
windows_core::imp::interface_hierarchy!(
    LanguageModel,
    windows_core::IUnknown,
    windows_core::IInspectable
);
impl LanguageModel {
    pub fn GenerateResponseAsync(
        &self,
        prompt: &windows_core::HSTRING,
    ) -> windows_core::Result<
        windows_future::IAsyncOperationWithProgress<
            LanguageModelResponseResult,
            windows_core::HSTRING,
        >,
    > {
        let this = &windows_core::Interface::cast::<ILanguageModel2>(self)?;
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(this).GenerateResponseAsync)(
                windows_core::Interface::as_raw(this),
                core::mem::transmute_copy(prompt),
                &mut result__,
            )
            .and_then(|| windows_core::imp::from_abi(result__))
        }
    }
    pub fn GenerateResponseAsync2<P1>(
        &self,
        prompt: &windows_core::HSTRING,
        options: P1,
    ) -> windows_core::Result<
        windows_future::IAsyncOperationWithProgress<
            LanguageModelResponseResult,
            windows_core::HSTRING,
        >,
    >
    where
        P1: windows_core::Param<LanguageModelOptions>,
    {
        let this = &windows_core::Interface::cast::<ILanguageModel2>(self)?;
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(this).GenerateResponseAsync2)(
                windows_core::Interface::as_raw(this),
                core::mem::transmute_copy(prompt),
                options.param().abi(),
                &mut result__,
            )
            .and_then(|| windows_core::imp::from_abi(result__))
        }
    }
    pub fn GenerateResponseAsync3<P0, P2>(
        &self,
        context: P0,
        prompt: &windows_core::HSTRING,
        options: P2,
    ) -> windows_core::Result<
        windows_future::IAsyncOperationWithProgress<
            LanguageModelResponseResult,
            windows_core::HSTRING,
        >,
    >
    where
        P0: windows_core::Param<LanguageModelContext>,
        P2: windows_core::Param<LanguageModelOptions>,
    {
        let this = &windows_core::Interface::cast::<ILanguageModel2>(self)?;
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(this).GenerateResponseAsync3)(
                windows_core::Interface::as_raw(this),
                context.param().abi(),
                core::mem::transmute_copy(prompt),
                options.param().abi(),
                &mut result__,
            )
            .and_then(|| windows_core::imp::from_abi(result__))
        }
    }
    pub fn GetUsablePromptLength(
        &self,
        prompt: &windows_core::HSTRING,
    ) -> windows_core::Result<u64> {
        let this = &windows_core::Interface::cast::<ILanguageModel2>(self)?;
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(this).GetUsablePromptLength)(
                windows_core::Interface::as_raw(this),
                core::mem::transmute_copy(prompt),
                &mut result__,
            )
            .map(|| result__)
        }
    }
    pub fn GetUsablePromptLength2<P0>(
        &self,
        context: P0,
        prompt: &windows_core::HSTRING,
    ) -> windows_core::Result<u64>
    where
        P0: windows_core::Param<LanguageModelContext>,
    {
        let this = &windows_core::Interface::cast::<ILanguageModel2>(self)?;
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(this).GetUsablePromptLength2)(
                windows_core::Interface::as_raw(this),
                context.param().abi(),
                core::mem::transmute_copy(prompt),
                &mut result__,
            )
            .map(|| result__)
        }
    }
    pub fn ModelName(&self) -> windows_core::Result<windows_core::HSTRING> {
        let this = &windows_core::Interface::cast::<ILanguageModel4>(self)?;
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(this).ModelName)(
                windows_core::Interface::as_raw(this),
                &mut result__,
            )
            .map(|| core::mem::transmute(result__))
        }
    }
    pub fn ModelVersion(&self) -> windows_core::Result<windows_core::HSTRING> {
        let this = &windows_core::Interface::cast::<ILanguageModel4>(self)?;
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(this).ModelVersion)(
                windows_core::Interface::as_raw(this),
                &mut result__,
            )
            .map(|| core::mem::transmute(result__))
        }
    }
    pub fn GetReadyState() -> windows_core::Result<AIFeatureReadyState> {
        Self::ILanguageModelStatics(|this| unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(this).GetReadyState)(
                windows_core::Interface::as_raw(this),
                &mut result__,
            )
            .map(|| result__)
        })
    }
    pub fn EnsureReadyAsync()
    -> windows_core::Result<windows_future::IAsyncOperationWithProgress<AIFeatureReadyResult, f64>>
    {
        Self::ILanguageModelStatics(|this| unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(this).EnsureReadyAsync)(
                windows_core::Interface::as_raw(this),
                &mut result__,
            )
            .and_then(|| windows_core::imp::from_abi(result__))
        })
    }
    pub fn CreateAsync() -> windows_core::Result<windows_future::IAsyncOperation<Self>> {
        Self::ILanguageModelStatics(|this| unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(this).CreateAsync)(
                windows_core::Interface::as_raw(this),
                &mut result__,
            )
            .and_then(|| windows_core::imp::from_abi(result__))
        })
    }
    fn ILanguageModelStatics<R, F: FnOnce(&ILanguageModelStatics) -> windows_core::Result<R>>(
        callback: F,
    ) -> windows_core::Result<R> {
        static SHARED: windows_core::imp::FactoryCache<LanguageModel, ILanguageModelStatics> =
            windows_core::imp::FactoryCache::new();
        SHARED.call(callback)
    }
}
impl windows_core::RuntimeType for LanguageModel {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_class::<Self, ILanguageModel>();
}
unsafe impl windows_core::Interface for LanguageModel {
    type Vtable = <ILanguageModel as windows_core::Interface>::Vtable;
    const IID: windows_core::GUID = <ILanguageModel as windows_core::Interface>::IID;
    const INSPECTABLE: bool = true;
}
impl windows_core::RuntimeName for LanguageModel {
    const NAME: &'static str = "Microsoft.Windows.AI.Text.LanguageModel";
}
unsafe impl Send for LanguageModel {}
unsafe impl Sync for LanguageModel {}
#[repr(transparent)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LanguageModelContext(windows_core::IUnknown);
windows_core::imp::interface_hierarchy!(
    LanguageModelContext,
    windows_core::IUnknown,
    windows_core::IInspectable
);
impl windows_core::RuntimeType for LanguageModelContext {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_class::<Self, ILanguageModelContext>();
}
unsafe impl windows_core::Interface for LanguageModelContext {
    type Vtable = <ILanguageModelContext as windows_core::Interface>::Vtable;
    const IID: windows_core::GUID = <ILanguageModelContext as windows_core::Interface>::IID;
    const INSPECTABLE: bool = true;
}
impl windows_core::RuntimeName for LanguageModelContext {
    const NAME: &'static str = "Microsoft.Windows.AI.Text.LanguageModelContext";
}
unsafe impl Send for LanguageModelContext {}
unsafe impl Sync for LanguageModelContext {}
#[repr(transparent)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LanguageModelOptions(windows_core::IUnknown);
windows_core::imp::interface_hierarchy!(
    LanguageModelOptions,
    windows_core::IUnknown,
    windows_core::IInspectable
);
impl LanguageModelOptions {
    pub fn new() -> windows_core::Result<Self> {
        Self::IActivationFactory(|f| f.ActivateInstance::<Self>())
    }
    fn IActivationFactory<
        R,
        F: FnOnce(&windows_core::imp::IGenericFactory) -> windows_core::Result<R>,
    >(
        callback: F,
    ) -> windows_core::Result<R> {
        static SHARED: windows_core::imp::FactoryCache<
            LanguageModelOptions,
            windows_core::imp::IGenericFactory,
        > = windows_core::imp::FactoryCache::new();
        SHARED.call(callback)
    }
    pub fn Temperature(&self) -> windows_core::Result<f32> {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).Temperature)(
                windows_core::Interface::as_raw(self),
                &mut result__,
            )
            .map(|| result__)
        }
    }
    pub fn SetTemperature(&self, value: f32) -> windows_core::Result<()> {
        unsafe {
            (windows_core::Interface::vtable(self).SetTemperature)(
                windows_core::Interface::as_raw(self),
                value,
            )
            .ok()
        }
    }
    pub fn TopP(&self) -> windows_core::Result<f32> {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).TopP)(
                windows_core::Interface::as_raw(self),
                &mut result__,
            )
            .map(|| result__)
        }
    }
    pub fn SetTopP(&self, value: f32) -> windows_core::Result<()> {
        unsafe {
            (windows_core::Interface::vtable(self).SetTopP)(
                windows_core::Interface::as_raw(self),
                value,
            )
            .ok()
        }
    }
    pub fn TopK(&self) -> windows_core::Result<u32> {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).TopK)(
                windows_core::Interface::as_raw(self),
                &mut result__,
            )
            .map(|| result__)
        }
    }
    pub fn SetTopK(&self, value: u32) -> windows_core::Result<()> {
        unsafe {
            (windows_core::Interface::vtable(self).SetTopK)(
                windows_core::Interface::as_raw(self),
                value,
            )
            .ok()
        }
    }
}
impl windows_core::RuntimeType for LanguageModelOptions {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_class::<Self, ILanguageModelOptions>();
}
unsafe impl windows_core::Interface for LanguageModelOptions {
    type Vtable = <ILanguageModelOptions as windows_core::Interface>::Vtable;
    const IID: windows_core::GUID = <ILanguageModelOptions as windows_core::Interface>::IID;
    const INSPECTABLE: bool = true;
}
impl windows_core::RuntimeName for LanguageModelOptions {
    const NAME: &'static str = "Microsoft.Windows.AI.Text.LanguageModelOptions";
}
unsafe impl Send for LanguageModelOptions {}
unsafe impl Sync for LanguageModelOptions {}
#[repr(transparent)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LanguageModelResponseResult(windows_core::IUnknown);
windows_core::imp::interface_hierarchy!(
    LanguageModelResponseResult,
    windows_core::IUnknown,
    windows_core::IInspectable
);
impl LanguageModelResponseResult {
    pub fn Text(&self) -> windows_core::Result<windows_core::HSTRING> {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).Text)(
                windows_core::Interface::as_raw(self),
                &mut result__,
            )
            .map(|| core::mem::transmute(result__))
        }
    }
    pub fn Status(&self) -> windows_core::Result<LanguageModelResponseStatus> {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).Status)(
                windows_core::Interface::as_raw(self),
                &mut result__,
            )
            .map(|| result__)
        }
    }
    pub fn ExtendedError(&self) -> windows_core::Result<windows_core::HRESULT> {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).ExtendedError)(
                windows_core::Interface::as_raw(self),
                &mut result__,
            )
            .map(|| result__)
        }
    }
}
impl windows_core::RuntimeType for LanguageModelResponseResult {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_class::<Self, ILanguageModelResponseResult>();
}
unsafe impl windows_core::Interface for LanguageModelResponseResult {
    type Vtable = <ILanguageModelResponseResult as windows_core::Interface>::Vtable;
    const IID: windows_core::GUID = <ILanguageModelResponseResult as windows_core::Interface>::IID;
    const INSPECTABLE: bool = true;
}
impl windows_core::RuntimeName for LanguageModelResponseResult {
    const NAME: &'static str = "Microsoft.Windows.AI.Text.LanguageModelResponseResult";
}
unsafe impl Send for LanguageModelResponseResult {}
unsafe impl Sync for LanguageModelResponseResult {}
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LanguageModelResponseStatus(pub i32);
impl LanguageModelResponseStatus {
    pub const Complete: Self = Self(0);
    pub const InProgress: Self = Self(1);
    pub const BlockedByPolicy: Self = Self(2);
    pub const PromptLargerThanContext: Self = Self(3);
    pub const PromptBlockedByContentModeration: Self = Self(4);
    pub const ResponseBlockedByContentModeration: Self = Self(5);
    pub const Error: Self = Self(6);
    pub const IncompatibleLowRankAdapter: Self = Self(7);
    pub const UnsupportedLanguage: Self = Self(8);
    pub const LanguageMismatch: Self = Self(9);
    pub const InsufficientVideoRam: Self = Self(10);
    pub const BlockedByGameMode: Self = Self(11);
}
impl windows_core::imp::TypeKind for LanguageModelResponseStatus {
    type TypeKind = windows_core::imp::CopyType;
}
impl windows_core::RuntimeType for LanguageModelResponseStatus {
    const SIGNATURE: windows_core::imp::ConstBuffer = windows_core::imp::ConstBuffer::from_slice(
        b"enum(Microsoft.Windows.AI.Text.LanguageModelResponseStatus;i4)",
    );
    const NAME: windows_core::imp::ConstBuffer = windows_core::imp::ConstBuffer::from_slice(
        b"Microsoft.Windows.AI.Text.LanguageModelResponseStatus",
    );
}
