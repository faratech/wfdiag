#[repr(transparent)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContentFilterOptions(windows_core::IUnknown);
windows_core::imp::interface_hierarchy!(
    ContentFilterOptions,
    windows_core::IUnknown,
    windows_core::IInspectable
);
impl windows_core::RuntimeType for ContentFilterOptions {
    const SIGNATURE: windows_core::imp::ConstBuffer =
        windows_core::imp::ConstBuffer::for_class::<Self, IContentFilterOptions>();
}
unsafe impl windows_core::Interface for ContentFilterOptions {
    type Vtable = <IContentFilterOptions as windows_core::Interface>::Vtable;
    const IID: windows_core::GUID = <IContentFilterOptions as windows_core::Interface>::IID;
    const INSPECTABLE: bool = true;
}
impl windows_core::RuntimeName for ContentFilterOptions {
    const NAME: &'static str = "Microsoft.Windows.AI.ContentSafety.ContentFilterOptions";
}
unsafe impl Send for ContentFilterOptions {}
unsafe impl Sync for ContentFilterOptions {}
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
    IContentFilterOptions,
    IContentFilterOptions_Vtbl,
    0x6808be9f_80d2_5136_8a8a_1f5c52c824ad,
    b"Microsoft.Windows.AI.ContentSafety.IContentFilterOptions"
);
#[repr(C)]
pub struct IContentFilterOptions_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
}
windows_core::imp::define_winrt_interface!(
    ILanguageModel,
    ILanguageModel_Vtbl,
    0x7d0da183_e790_5291_b280_94ef38b22e42,
    b"AionInstructPreview.Text.ILanguageModel"
);
#[repr(C)]
pub struct ILanguageModel_Vtbl {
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
    pub CreateContext: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT,
    pub CreateContext2: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *mut core::ffi::c_void,
        *mut *mut core::ffi::c_void,
    ) -> windows_core::HRESULT,
    pub CreateContext3: unsafe extern "system" fn(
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
}
windows_core::imp::define_winrt_interface!(
    ILanguageModelContext,
    ILanguageModelContext_Vtbl,
    0x9c859b85_61a8_5d80_bddc_32006505f7a9,
    b"AionInstructPreview.Text.ILanguageModelContext"
);
#[repr(C)]
pub struct ILanguageModelContext_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
}
windows_core::imp::define_winrt_interface!(
    ILanguageModelOptions,
    ILanguageModelOptions_Vtbl,
    0x2268d469_673d_5fc9_b263_54a7bb070839,
    b"AionInstructPreview.Text.ILanguageModelOptions"
);
#[repr(C)]
pub struct ILanguageModelOptions_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
}
windows_core::imp::define_winrt_interface!(
    ILanguageModelResponseResult,
    ILanguageModelResponseResult_Vtbl,
    0x66200df5_2223_51eb_b616_d6279ec0b8c2,
    b"AionInstructPreview.Text.ILanguageModelResponseResult"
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
}
windows_core::imp::define_winrt_interface!(
    ILanguageModelStatics,
    ILanguageModelStatics_Vtbl,
    0xf37c8314_9118_5036_8f18_4a071bf9103d,
    b"AionInstructPreview.Text.ILanguageModelStatics"
);
#[repr(C)]
pub struct ILanguageModelStatics_Vtbl {
    pub base__: windows_core::IInspectable_Vtbl,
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
windows_core::imp::required_hierarchy!(LanguageModel, IClosable);
impl LanguageModel {
    pub fn Close(&self) -> windows_core::Result<()> {
        let this = &windows_core::Interface::cast::<IClosable>(self)?;
        unsafe {
            (windows_core::Interface::vtable(this).Close)(windows_core::Interface::as_raw(this))
                .ok()
        }
    }
    pub fn GenerateResponseAsync(
        &self,
        prompt: &windows_core::HSTRING,
    ) -> windows_core::Result<
        windows_future::IAsyncOperationWithProgress<
            LanguageModelResponseResult,
            windows_core::HSTRING,
        >,
    > {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).GenerateResponseAsync)(
                windows_core::Interface::as_raw(self),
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
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).GenerateResponseAsync2)(
                windows_core::Interface::as_raw(self),
                core::mem::transmute_copy(prompt),
                options.param().abi(),
                &mut result__,
            )
            .and_then(|| windows_core::imp::from_abi(result__))
        }
    }
    pub fn CreateContext(&self) -> windows_core::Result<LanguageModelContext> {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).CreateContext)(
                windows_core::Interface::as_raw(self),
                &mut result__,
            )
            .and_then(|| windows_core::imp::from_abi(result__))
        }
    }
    pub fn CreateContext2(
        &self,
        systemprompt: &windows_core::HSTRING,
    ) -> windows_core::Result<LanguageModelContext> {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).CreateContext2)(
                windows_core::Interface::as_raw(self),
                core::mem::transmute_copy(systemprompt),
                &mut result__,
            )
            .and_then(|| windows_core::imp::from_abi(result__))
        }
    }
    pub fn CreateContext3<P1>(
        &self,
        systemprompt: &windows_core::HSTRING,
        contentfilteroptions: P1,
    ) -> windows_core::Result<LanguageModelContext>
    where
        P1: windows_core::Param<ContentFilterOptions>,
    {
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).CreateContext3)(
                windows_core::Interface::as_raw(self),
                core::mem::transmute_copy(systemprompt),
                contentfilteroptions.param().abi(),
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
        unsafe {
            let mut result__ = core::mem::zeroed();
            (windows_core::Interface::vtable(self).GenerateResponseAsync3)(
                windows_core::Interface::as_raw(self),
                context.param().abi(),
                core::mem::transmute_copy(prompt),
                options.param().abi(),
                &mut result__,
            )
            .and_then(|| windows_core::imp::from_abi(result__))
        }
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
    const NAME: &'static str = "AionInstructPreview.Text.LanguageModel";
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
    const NAME: &'static str = "AionInstructPreview.Text.LanguageModelContext";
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
    const NAME: &'static str = "AionInstructPreview.Text.LanguageModelOptions";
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
    const NAME: &'static str = "AionInstructPreview.Text.LanguageModelResponseResult";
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
}
impl windows_core::imp::TypeKind for LanguageModelResponseStatus {
    type TypeKind = windows_core::imp::CopyType;
}
impl windows_core::RuntimeType for LanguageModelResponseStatus {
    const SIGNATURE: windows_core::imp::ConstBuffer = windows_core::imp::ConstBuffer::from_slice(
        b"enum(AionInstructPreview.Text.LanguageModelResponseStatus;i4)",
    );
    const NAME: windows_core::imp::ConstBuffer = windows_core::imp::ConstBuffer::from_slice(
        b"AionInstructPreview.Text.LanguageModelResponseStatus",
    );
}
