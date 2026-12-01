// Ported from Wine 11.23 dlls/d3d12core/ (LGPL-2.1-or-later)
//! d3d12core.dll: Direct3D 12 Core / Agility SDK entry points
//! (`D3D12GetInterface`, `D3D12CoreCreateLayeredDevice`,
//! `D3D12CoreGetLayeredDeviceSize`, `D3D12CoreRegisterLayers`,
//! `D3D12SDKVersion`) routing `CLSID_D3D12DeviceFactory`,
//! `CLSID_D3D12SDKConfiguration`, `CLSID_D3D12Debug`, `CLSID_D3D12Tools`,
//! `CLSID_D3D12DeviceRemovedExtendedData`, and
//! `CLSID_D3D12ApplicationIdentity` onto `crate::d3d12` (`d3d12-metal`).

use crate::com::{
    com_add_ref, com_release, guid, name_iid, qi_from_table, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid, IID_IUnknown,
};
use crate::d3d12::vtables::{
    IID_ID3D12ApplicationIdentity, IID_ID3D12Device, IID_ID3D12Device1, IID_ID3D12Device10,
    IID_ID3D12Device11, IID_ID3D12Device12, IID_ID3D12Device13, IID_ID3D12Device14,
    IID_ID3D12Device2, IID_ID3D12Device3, IID_ID3D12Device4, IID_ID3D12Device5, IID_ID3D12Device6,
    IID_ID3D12Device7, IID_ID3D12Device8, IID_ID3D12Device9, IID_ID3D12DeviceConfiguration,
    IID_ID3D12DeviceFactory, IID_ID3D12DeviceRemovedExtendedDataSettings,
    IID_ID3D12DeviceRemovedExtendedDataSettings1, IID_ID3D12DeviceRemovedExtendedDataSettings2,
    IID_ID3D12SDKConfiguration, IID_ID3D12SDKConfiguration1, IID_ID3D12Tools,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Exported Agility SDK version constant (`D3D12SDKVersion`, matching `d3d12.h`).
pub static D3D12_SDK_VERSION_DATA: u32 = 619;

pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "D3D12SDKVersion",
    ptr: crate::Ptr(&D3D12_SDK_VERSION_DATA as *const u32 as *const ()),
}];

/// Standard Microsoft Agility SDK `D3D12Core.dll` export ordinals.
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "D3D12GetInterface"),
    (2, "D3D12SDKVersion"),
];

// ---------------------------------------------------------------------------
// CLSIDs & Constants (<d3d12.h> / <d3d12.idl>)
// ---------------------------------------------------------------------------

pub const CLSID_D3D12Debug: Guid = guid("f2352aeb-dd84-49fe-b97b-a9dcfdcc1b4f");
pub const CLSID_D3D12Tools: Guid = guid("e38216b1-3c8c-4833-aa09-0a06b65d96c8");
pub const CLSID_D3D12DeviceRemovedExtendedData: Guid =
    guid("4a75bbc4-9ff4-4ad8-9f18-abae84dc5ff2");
pub const CLSID_D3D12SDKConfiguration: Guid = guid("7cda6aca-a03e-49c8-9458-0334d20e07ce");
pub const CLSID_D3D12DeviceFactory: Guid = guid("114863bf-c386-4aee-b39d-8f0bbb062955");
pub const CLSID_D3D12ApplicationIdentity: Guid = guid("08d8e1e8-75a6-42a7-bf3a-d05fe529c47c");

const D3D_FEATURE_LEVEL_11_0: u32 = 0xB000;

// D3D12_DRED_ENABLEMENT
const D3D12_DRED_ENABLEMENT_FORCED_ON: u32 = 2;

// D3D12_DEVICE_FLAGS (<d3d12.idl>)
const D3D12_DEVICE_FLAG_DRED_AUTO_BREADCRUMBS_ENABLED: u32 = 0x8;
const D3D12_DEVICE_FLAG_DRED_PAGE_FAULT_REPORTING_ENABLED: u32 = 0x10;
const D3D12_DEVICE_FLAG_DRED_WATSON_REPORTING_ENABLED: u32 = 0x20;
const D3D12_DEVICE_FLAG_DRED_BREADCRUMB_CONTEXT_ENABLED: u32 = 0x40;
const D3D12_DEVICE_FLAG_DRED_USE_MARKERS_ONLY_BREADCRUMBS: u32 = 0x80;
const D3D12_DEVICE_FLAG_SHADER_INSTRUMENTATION_ENABLED: u32 = 0x100;

/// Win64 `D3D12_DEVICE_CONFIGURATION_DESC` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct D3d12DeviceConfigurationDesc {
    pub flags: u32,
    pub gpu_based_validation_flags: u32,
    pub sdk_version: u32,
    pub num_enabled_experimental_features: u32,
}
const _: () = assert!(std::mem::size_of::<D3d12DeviceConfigurationDesc>() == 16);

/// Win64 `D3D12_APPLICATION_DESC` (40 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct D3d12ApplicationDesc {
    pub exe_filename: LPCWSTR,
    pub name: LPCWSTR,
    pub version: u64,
    pub engine_name: LPCWSTR,
    pub engine_version: u64,
}
const _: () = assert!(std::mem::size_of::<D3d12ApplicationDesc>() == 40);

#[derive(Default)]
struct ToolsState {
    shader_instrumentation: AtomicBool,
}

impl ToolsState {
    fn snapshot(&self) -> bool {
        self.shader_instrumentation.load(Ordering::Acquire)
    }

    fn apply(&self, enabled: bool) {
        self.shader_instrumentation.store(enabled, Ordering::Release);
    }
}

#[derive(Default)]
struct DredState {
    auto_breadcrumbs: AtomicU32,
    page_fault: AtomicU32,
    watson_dump: AtomicU32,
    breadcrumb_context: AtomicU32,
    markers_only: AtomicBool,
}

#[derive(Clone, Copy, Debug, Default)]
struct DredSnapshot {
    auto_breadcrumbs: u32,
    page_fault: u32,
    watson_dump: u32,
    breadcrumb_context: u32,
    markers_only: bool,
}

impl DredState {
    fn snapshot(&self) -> DredSnapshot {
        DredSnapshot {
            auto_breadcrumbs: self.auto_breadcrumbs.load(Ordering::Acquire),
            page_fault: self.page_fault.load(Ordering::Acquire),
            watson_dump: self.watson_dump.load(Ordering::Acquire),
            breadcrumb_context: self.breadcrumb_context.load(Ordering::Acquire),
            markers_only: self.markers_only.load(Ordering::Acquire),
        }
    }

    fn apply(&self, snap: DredSnapshot) {
        self.auto_breadcrumbs.store(snap.auto_breadcrumbs, Ordering::Release);
        self.page_fault.store(snap.page_fault, Ordering::Release);
        self.watson_dump.store(snap.watson_dump, Ordering::Release);
        self.breadcrumb_context.store(snap.breadcrumb_context, Ordering::Release);
        self.markers_only.store(snap.markers_only, Ordering::Release);
    }
}

#[derive(Clone, Debug, Default)]
struct ApplicationIdentityRecord {
    exe_filename: String,
    name: String,
    version: u64,
    engine_name: String,
    engine_version: u64,
    app_id: Guid,
}

#[derive(Clone, Debug)]
struct SdkConfigState {
    sdk_version: u32,
    sdk_path: String,
    factory_flags: u32,
    app_identity: Option<ApplicationIdentityRecord>,
}

impl Default for SdkConfigState {
    fn default() -> Self {
        Self {
            sdk_version: D3D12_SDK_VERSION_DATA,
            sdk_path: String::new(),
            factory_flags: 0,
            app_identity: None,
        }
    }
}

static GLOBAL_SDK_STATE: Mutex<Option<SdkConfigState>> = Mutex::new(None);
static REGISTERED_LAYER_COUNT: AtomicU32 = AtomicU32::new(0);

fn global_tools_state() -> &'static Arc<ToolsState> {
    static STATE: OnceLock<Arc<ToolsState>> = OnceLock::new();
    STATE.get_or_init(|| Arc::new(ToolsState::default()))
}

fn global_dred_state() -> &'static Arc<DredState> {
    static STATE: OnceLock<Arc<DredState>> = OnceLock::new();
    STATE.get_or_init(|| Arc::new(DredState::default()))
}

fn register_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        crate::d3d12::register_names();
        name_iid(CLSID_D3D12Debug, "CLSID_D3D12Debug");
        name_iid(CLSID_D3D12Tools, "CLSID_D3D12Tools");
        name_iid(
            CLSID_D3D12DeviceRemovedExtendedData,
            "CLSID_D3D12DeviceRemovedExtendedData",
        );
        name_iid(CLSID_D3D12SDKConfiguration, "CLSID_D3D12SDKConfiguration");
        name_iid(CLSID_D3D12DeviceFactory, "CLSID_D3D12DeviceFactory");
        name_iid(CLSID_D3D12ApplicationIdentity, "CLSID_D3D12ApplicationIdentity");
    });
}

fn is_d3d12_device_iid(iid: &Guid) -> bool {
    matches!(
        *iid,
        IID_IUnknown
            | IID_ID3D12Device
            | IID_ID3D12Device1
            | IID_ID3D12Device2
            | IID_ID3D12Device3
            | IID_ID3D12Device4
            | IID_ID3D12Device5
            | IID_ID3D12Device6
            | IID_ID3D12Device7
            | IID_ID3D12Device8
            | IID_ID3D12Device9
            | IID_ID3D12Device10
            | IID_ID3D12Device11
            | IID_ID3D12Device12
            | IID_ID3D12Device13
            | IID_ID3D12Device14
    )
}

// ---------------------------------------------------------------------------
// ID3D12Tools
// ---------------------------------------------------------------------------

struct D3d12Tools {
    state: Arc<ToolsState>,
}

type PTools = *mut ComObj<D3d12Tools>;

unsafe extern "win64" fn tools_qi(
    this: PTools,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ID3D12Tools])
}

unsafe extern "win64" fn tools_enable_shader_instrumentation(this: PTools, enable: BOOL) {
    if !this.is_null() {
        ComObj::inner(this)
            .state
            .shader_instrumentation
            .store(enable != 0, Ordering::Release);
    }
}

unsafe extern "win64" fn tools_shader_instrumentation_enabled(this: PTools) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    if ComObj::inner(this).state.snapshot() {
        TRUE
    } else {
        FALSE
    }
}

fn tools_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tools_qi as *const () as usize,
            com_add_ref::<D3d12Tools> as *const () as usize,
            com_release::<D3d12Tools> as *const () as usize,
            tools_enable_shader_instrumentation as *const () as usize,
            tools_shader_instrumentation_enabled as *const () as usize,
        ]
    })
}

unsafe fn create_tools_obj(
    state: Arc<ToolsState>,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let obj = ComObj::new(tools_vtbl(), D3d12Tools { state });
    let hr = tools_qi(obj, riid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// ID3D12DeviceRemovedExtendedDataSettings / Settings1 / Settings2
// ---------------------------------------------------------------------------

struct DredSettings {
    state: Arc<DredState>,
}

type PDredSettings = *mut ComObj<DredSettings>;

unsafe extern "win64" fn dred_qi(
    this: PDredSettings,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[
            IID_ID3D12DeviceRemovedExtendedDataSettings,
            IID_ID3D12DeviceRemovedExtendedDataSettings1,
            IID_ID3D12DeviceRemovedExtendedDataSettings2,
        ],
    )
}

unsafe extern "win64" fn dred_set_auto_breadcrumbs(this: PDredSettings, enablement: u32) {
    if !this.is_null() {
        ComObj::inner(this)
            .state
            .auto_breadcrumbs
            .store(enablement, Ordering::Release);
    }
}

unsafe extern "win64" fn dred_set_page_fault(this: PDredSettings, enablement: u32) {
    if !this.is_null() {
        ComObj::inner(this)
            .state
            .page_fault
            .store(enablement, Ordering::Release);
    }
}

unsafe extern "win64" fn dred_set_watson_dump(this: PDredSettings, enablement: u32) {
    if !this.is_null() {
        ComObj::inner(this)
            .state
            .watson_dump
            .store(enablement, Ordering::Release);
    }
}

unsafe extern "win64" fn dred_set_breadcrumb_context(this: PDredSettings, enablement: u32) {
    if !this.is_null() {
        ComObj::inner(this)
            .state
            .breadcrumb_context
            .store(enablement, Ordering::Release);
    }
}

unsafe extern "win64" fn dred_set_use_markers_only(this: PDredSettings, enable: BOOL) {
    if !this.is_null() {
        ComObj::inner(this)
            .state
            .markers_only
            .store(enable != 0, Ordering::Release);
    }
}

fn dred_settings_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dred_qi as *const () as usize,
            com_add_ref::<DredSettings> as *const () as usize,
            com_release::<DredSettings> as *const () as usize,
            dred_set_auto_breadcrumbs as *const () as usize,
            dred_set_page_fault as *const () as usize,
            dred_set_watson_dump as *const () as usize,
            dred_set_breadcrumb_context as *const () as usize,
            dred_set_use_markers_only as *const () as usize,
        ]
    })
}

unsafe fn create_dred_settings_obj(
    state: Arc<DredState>,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let obj = ComObj::new(dred_settings_vtbl(), DredSettings { state });
    let hr = dred_qi(obj, riid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// ID3D12ApplicationIdentity (4 vtable slots)
// ---------------------------------------------------------------------------

struct ApplicationIdentity;

type PAppIdentity = *mut ComObj<ApplicationIdentity>;

unsafe extern "win64" fn app_identity_qi(
    this: PAppIdentity,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ID3D12ApplicationIdentity])
}

unsafe extern "win64" fn app_identity_set(
    this: PAppIdentity,
    desc: *const D3d12ApplicationDesc,
    app_id: *const Guid,
) -> HRESULT {
    if this.is_null() || desc.is_null() || app_id.is_null() {
        return E_INVALIDARG;
    }
    let d = std::ptr::read_unaligned(desc);
    let Some(guid) = read_guid(app_id) else {
        return E_INVALIDARG;
    };
    let rec = ApplicationIdentityRecord {
        exe_filename: if d.exe_filename.is_null() {
            String::new()
        } else {
            crate::strings::from_wide(d.exe_filename)
        },
        name: if d.name.is_null() {
            String::new()
        } else {
            crate::strings::from_wide(d.name)
        },
        version: d.version,
        engine_name: if d.engine_name.is_null() {
            String::new()
        } else {
            crate::strings::from_wide(d.engine_name)
        },
        engine_version: d.engine_version,
        app_id: guid,
    };
    log::info!(
        target: "d3d",
        "ID3D12ApplicationIdentity::SetApplicationIdentity(exe={:?}, name={:?}, engine={:?}, ver={:#x}, engine_ver={:#x}, app_id={:?})",
        rec.exe_filename,
        rec.name,
        rec.engine_name,
        rec.version,
        rec.engine_version,
        rec.app_id,
    );
    let mut g = GLOBAL_SDK_STATE.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(SdkConfigState::default).app_identity = Some(rec);
    S_OK
}

fn app_identity_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            app_identity_qi as *const () as usize,
            com_add_ref::<ApplicationIdentity> as *const () as usize,
            com_release::<ApplicationIdentity> as *const () as usize,
            app_identity_set as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ID3D12DeviceFactory (10 slots) + ID3D12DeviceConfiguration (7 slots)
// ---------------------------------------------------------------------------

#[repr(C)]
struct DeviceFactory {
    config_vtbl: *const usize,
    flags: AtomicU32,
    sdk_version: u32,
    sdk_path: Mutex<String>,
    tools: Arc<ToolsState>,
    dred: Arc<DredState>,
}

type PFactory = *mut ComObj<DeviceFactory>;

const FACTORY_CONFIG_OFFSET: usize =
    std::mem::offset_of!(ComObj<DeviceFactory>, inner) + std::mem::offset_of!(DeviceFactory, config_vtbl);

#[inline]
unsafe fn factory_from_config(this: *mut c_void) -> PFactory {
    if (this as usize) < FACTORY_CONFIG_OFFSET {
        std::ptr::null_mut()
    } else {
        (this as *mut u8).sub(FACTORY_CONFIG_OFFSET) as PFactory
    }
}

unsafe extern "win64" fn factory_qi(
    this: PFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        write_null_out(ppv);
        return if ppv.is_null() { E_POINTER } else { E_INVALIDARG };
    }
    let cfg_ptr = (this as *mut u8).add(FACTORY_CONFIG_OFFSET) as *mut c_void;
    qi_from_table(
        this,
        riid,
        ppv,
        &[
            (IID_ID3D12DeviceFactory, this as *mut c_void),
            (IID_ID3D12DeviceConfiguration, cfg_ptr),
        ],
    )
}

unsafe extern "win64" fn factory_init_from_global_state(this: PFactory) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let flags = {
        let mut g = GLOBAL_SDK_STATE.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(SdkConfigState::default).factory_flags
    };
    let inner = ComObj::inner(this);
    inner.flags.store(flags, Ordering::Release);
    inner.tools.apply(global_tools_state().snapshot());
    inner.dred.apply(global_dred_state().snapshot());
    S_OK
}

unsafe extern "win64" fn factory_apply_to_global_state(this: PFactory) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let flags = inner.flags.load(Ordering::Acquire);
    let path = inner
        .sdk_path
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    {
        let mut g = GLOBAL_SDK_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let state = g.get_or_insert_with(SdkConfigState::default);
        state.factory_flags = flags;
        if inner.sdk_version != 0 {
            state.sdk_version = inner.sdk_version;
        }
        if !path.is_empty() {
            state.sdk_path = path;
        }
    }
    global_tools_state().apply(inner.tools.snapshot());
    global_dred_state().apply(inner.dred.snapshot());
    S_OK
}

unsafe extern "win64" fn factory_set_flags(this: PFactory, flags: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).flags.store(flags, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn factory_get_flags(this: PFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).flags.load(Ordering::Acquire)
}

unsafe extern "win64" fn factory_get_configuration_interface(
    this: PFactory,
    clsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if this.is_null() || clsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    let Some(c) = read_guid(clsid) else {
        return E_INVALIDARG;
    };
    let inner = ComObj::inner(this);
    if c == CLSID_D3D12Tools {
        return create_tools_obj(Arc::clone(&inner.tools), riid, ppv);
    }
    if c == CLSID_D3D12DeviceRemovedExtendedData {
        return create_dred_settings_obj(Arc::clone(&inner.dred), riid, ppv);
    }
    get_interface_impl(clsid, riid, ppv)
}

unsafe extern "win64" fn factory_enable_experimental_features(
    _this: PFactory,
    num_features: u32,
    iids: *const Guid,
    configuration_structs: *mut c_void,
    configuration_struct_sizes: *mut u32,
) -> HRESULT {
    crate::d3d12::D3D12EnableExperimentalFeatures(
        num_features,
        iids,
        configuration_structs,
        configuration_struct_sizes,
    )
}

unsafe extern "win64" fn factory_create_device(
    _this: PFactory,
    adapter: *mut c_void,
    feature_level: u32,
    riid: *const Guid,
    ppv_device: *mut *mut c_void,
) -> HRESULT {
    crate::d3d12::D3D12CreateDevice(adapter, feature_level, riid, ppv_device)
}

unsafe extern "win64" fn dev_cfg_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    factory_qi(factory_from_config(this), riid, ppv)
}

unsafe extern "win64" fn dev_cfg_add_ref(this: *mut c_void) -> u32 {
    ComObj::add_ref(factory_from_config(this))
}

unsafe extern "win64" fn dev_cfg_release(this: *mut c_void) -> u32 {
    ComObj::release(factory_from_config(this))
}

/// `ID3D12DeviceConfiguration::GetDesc` (MSVC hidden `sret` in `rdx`, returned in `rax`).
unsafe extern "win64" fn dev_cfg_get_desc(
    this: *mut c_void,
    ret: *mut D3d12DeviceConfigurationDesc,
) -> *mut D3d12DeviceConfigurationDesc {
    if ret.is_null() {
        return std::ptr::null_mut();
    }
    let parent = factory_from_config(this);
    let desc = if parent.is_null() {
        D3d12DeviceConfigurationDesc::default()
    } else {
        let inner = ComObj::inner(parent);
        let dred = inner.dred.snapshot();
        let mut dev_flags = 0u32;
        if dred.auto_breadcrumbs == D3D12_DRED_ENABLEMENT_FORCED_ON {
            dev_flags |= D3D12_DEVICE_FLAG_DRED_AUTO_BREADCRUMBS_ENABLED;
        }
        if dred.page_fault == D3D12_DRED_ENABLEMENT_FORCED_ON {
            dev_flags |= D3D12_DEVICE_FLAG_DRED_PAGE_FAULT_REPORTING_ENABLED;
        }
        if dred.watson_dump == D3D12_DRED_ENABLEMENT_FORCED_ON {
            dev_flags |= D3D12_DEVICE_FLAG_DRED_WATSON_REPORTING_ENABLED;
        }
        if dred.breadcrumb_context == D3D12_DRED_ENABLEMENT_FORCED_ON {
            dev_flags |= D3D12_DEVICE_FLAG_DRED_BREADCRUMB_CONTEXT_ENABLED;
        }
        if dred.markers_only {
            dev_flags |= D3D12_DEVICE_FLAG_DRED_USE_MARKERS_ONLY_BREADCRUMBS;
        }
        if inner.tools.snapshot() {
            dev_flags |= D3D12_DEVICE_FLAG_SHADER_INSTRUMENTATION_ENABLED;
        }
        D3d12DeviceConfigurationDesc {
            flags: dev_flags,
            gpu_based_validation_flags: 0,
            sdk_version: if inner.sdk_version != 0 {
                inner.sdk_version
            } else {
                D3D12_SDK_VERSION_DATA
            },
            num_enabled_experimental_features: 0,
        }
    };
    std::ptr::write_unaligned(ret, desc);
    ret
}

unsafe extern "win64" fn dev_cfg_get_enabled_experimental_features(
    this: *mut c_void,
    guids: *mut Guid,
    num_guids: u32,
) -> HRESULT {
    if factory_from_config(this).is_null() {
        return E_INVALIDARG;
    }
    if num_guids == 0 {
        return S_OK;
    }
    let _ = guids;
    // Zero experimental features are enabled, so any non-zero NumGuids does not match
    // `GetDesc().NumEnabledExperimentalFeatures`.
    E_INVALIDARG
}

unsafe extern "win64" fn dev_cfg_serialize_versioned_root_signature(
    this: *mut c_void,
    desc: *const c_void,
    result: *mut *mut c_void,
    error: *mut *mut c_void,
) -> HRESULT {
    if factory_from_config(this).is_null() {
        write_null_out(result);
        write_null_out(error);
        return E_INVALIDARG;
    }
    crate::d3d12::D3D12SerializeVersionedRootSignature(desc, result, error)
}

unsafe extern "win64" fn dev_cfg_create_versioned_root_signature_deserializer(
    this: *mut c_void,
    blob: *const c_void,
    size: usize,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if factory_from_config(this).is_null() {
        write_null_out(out);
        return E_INVALIDARG;
    }
    crate::d3d12::D3D12CreateVersionedRootSignatureDeserializer(blob, size, riid, out)
}

fn device_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            factory_qi as *const () as usize,
            com_add_ref::<DeviceFactory> as *const () as usize,
            com_release::<DeviceFactory> as *const () as usize,
            factory_init_from_global_state as *const () as usize,
            factory_apply_to_global_state as *const () as usize,
            factory_set_flags as *const () as usize,
            factory_get_flags as *const () as usize,
            factory_get_configuration_interface as *const () as usize,
            factory_enable_experimental_features as *const () as usize,
            factory_create_device as *const () as usize,
        ]
    })
}

fn device_configuration_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dev_cfg_qi as *const () as usize,
            dev_cfg_add_ref as *const () as usize,
            dev_cfg_release as *const () as usize,
            dev_cfg_get_desc as *const () as usize,
            dev_cfg_get_enabled_experimental_features as *const () as usize,
            dev_cfg_serialize_versioned_root_signature as *const () as usize,
            dev_cfg_create_versioned_root_signature_deserializer as *const () as usize,
        ]
    })
}

unsafe fn create_device_factory_obj(
    sdk_version: u32,
    sdk_path: String,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = ComObj::new(
        device_factory_vtbl(),
        DeviceFactory {
            config_vtbl: device_configuration_vtbl(),
            flags: AtomicU32::new(0),
            sdk_version,
            sdk_path: Mutex::new(sdk_path),
            tools: Arc::new(ToolsState::default()),
            dred: Arc::new(DredState::default()),
        },
    );
    let hr = factory_qi(obj, riid, ppv);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// ID3D12SDKConfiguration / ID3D12SDKConfiguration1 (6 vtable slots)
// ---------------------------------------------------------------------------

struct SdkConfiguration;

type PSdkConfig = *mut ComObj<SdkConfiguration>;

unsafe extern "win64" fn sdk_config_qi(
    this: PSdkConfig,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_ID3D12SDKConfiguration, IID_ID3D12SDKConfiguration1],
    )
}

unsafe extern "win64" fn sdk_config_set_sdk_version(
    this: PSdkConfig,
    version: u32,
    path: LPCSTR,
) -> HRESULT {
    if this.is_null() || path.is_null() {
        return E_INVALIDARG;
    }
    let path_str = crate::strings::from_ansi_opt(path).unwrap_or_default();
    let mut g = GLOBAL_SDK_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = g.get_or_insert_with(SdkConfigState::default);
    state.sdk_version = version;
    state.sdk_path = path_str;
    log::info!(
        target: "d3d",
        "ID3D12SDKConfiguration::SetSDKVersion({version}, {:?}) -> S_OK",
        state.sdk_path
    );
    S_OK
}

unsafe extern "win64" fn sdk_config_create_device_factory(
    this: PSdkConfig,
    sdk_version: u32,
    sdk_path: LPCSTR,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if this.is_null() || riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    if sdk_version != 0 && sdk_path.is_null() {
        return E_INVALIDARG;
    }
    let path_str = crate::strings::from_ansi_opt(sdk_path).unwrap_or_default();
    let effective_ver = if sdk_version != 0 {
        sdk_version
    } else {
        D3D12_SDK_VERSION_DATA
    };
    create_device_factory_obj(effective_ver, path_str, riid, ppv)
}

unsafe extern "win64" fn sdk_config_free_unused_sdks(_this: PSdkConfig) {}

fn sdk_config_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sdk_config_qi as *const () as usize,
            com_add_ref::<SdkConfiguration> as *const () as usize,
            com_release::<SdkConfiguration> as *const () as usize,
            sdk_config_set_sdk_version as *const () as usize,
            sdk_config_create_device_factory as *const () as usize,
            sdk_config_free_unused_sdks as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Core interface dispatcher & layered device structs
// ---------------------------------------------------------------------------

#[repr(C)]
struct LayeredDeviceHeader {
    magic: u32,
    flags: u32,
    reserved: [usize; 2],
}

unsafe fn get_interface_impl(
    clsid: *const Guid,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out);
    if out.is_null() {
        return E_POINTER;
    }
    let Some(c) = read_guid(clsid) else {
        return E_INVALIDARG;
    };
    let Some(_r) = read_guid(riid) else {
        return E_INVALIDARG;
    };

    if c == CLSID_D3D12DeviceFactory {
        let (ver, path) = {
            let mut g = GLOBAL_SDK_STATE.lock().unwrap_or_else(|e| e.into_inner());
            let s = g.get_or_insert_with(SdkConfigState::default);
            (s.sdk_version, s.sdk_path.clone())
        };
        return create_device_factory_obj(ver, path, riid, out);
    }

    if c == CLSID_D3D12SDKConfiguration {
        let obj = ComObj::new(sdk_config_vtbl(), SdkConfiguration);
        let hr = sdk_config_qi(obj, riid, out);
        ComObj::release(obj);
        return hr;
    }

    if c == CLSID_D3D12Debug {
        return crate::d3d12::D3D12GetDebugInterface(riid, out);
    }

    if c == CLSID_D3D12Tools {
        return create_tools_obj(Arc::clone(global_tools_state()), riid, out);
    }

    if c == CLSID_D3D12DeviceRemovedExtendedData {
        return create_dred_settings_obj(Arc::clone(global_dred_state()), riid, out);
    }

    if c == CLSID_D3D12ApplicationIdentity {
        let obj = ComObj::new(app_identity_vtbl(), ApplicationIdentity);
        let hr = app_identity_qi(obj, riid, out);
        ComObj::release(obj);
        return hr;
    }

    log::debug!(
        target: "d3d",
        "d3d12core!D3D12GetInterface({c:?}, {:?}) -> E_NOINTERFACE",
        read_guid(riid).unwrap_or_default()
    );
    E_NOINTERFACE
}

// ---------------------------------------------------------------------------
// Exported Win64 Functions (`d3d12core.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn D3D12GetInterface(
    clsid: *const Guid,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    get_interface_impl(clsid, riid, out)
}

pub unsafe extern "win64" fn D3D12CoreCreateLayeredDevice(
    _unknown0: *const c_void,
    _unknown1: u32,
    _unknown2: *const c_void,
    riid: *const Guid,
    out_device: *mut *mut c_void,
) -> HRESULT {
    register_names();
    write_null_out(out_device);
    if out_device.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if is_d3d12_device_iid(&iid) {
        return crate::d3d12::D3D12CreateDevice(
            std::ptr::null_mut(),
            D3D_FEATURE_LEVEL_11_0,
            riid,
            out_device,
        );
    }
    E_NOINTERFACE
}

pub unsafe extern "win64" fn D3D12CoreGetLayeredDeviceSize(
    unknown0: *const c_void,
    _unknown1: u32,
) -> usize {
    if unknown0.is_null() {
        return 0;
    }
    std::mem::size_of::<LayeredDeviceHeader>()
}

pub unsafe extern "win64" fn D3D12CoreRegisterLayers(
    layers: *const c_void,
    num_layers: u32,
) -> HRESULT {
    if num_layers > 0 && layers.is_null() {
        return E_INVALIDARG;
    }
    REGISTERED_LAYER_COUNT.store(num_layers, Ordering::Release);
    if num_layers == 0 {
        S_OK
    } else {
        log::warn!(
            target: "d3d",
            "d3d12core!D3D12CoreRegisterLayers({num_layers} layers) -> E_NOTIMPL"
        );
        E_NOTIMPL
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release};
    use crate::d3d12::vtables::IID_ID3D12VersionedRootSignatureDeserializer;
    use dxil_metal::root_signature::{RootSignatureDesc, RootSignatureVersion};

    #[test]
    fn d3d12core_exports_and_ordinals_registered() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case("d3d12core.dll"))
            .expect("d3d12core.dll missing from misc::dlls()");
        for name in [
            "D3D12CoreCreateLayeredDevice",
            "D3D12CoreGetLayeredDeviceSize",
            "D3D12CoreRegisterLayers",
            "D3D12GetInterface",
            "D3D12SDKVersion",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == name),
                "d3d12core.dll missing export {name}"
            );
        }
        assert!(
            crate::lookup_ordinal("d3d12core.dll", 1).is_some(),
            "d3d12core.dll missing ordinal #1 (D3D12GetInterface)"
        );
        let ver_ptr = crate::lookup_ordinal("d3d12core.dll", 2)
            .expect("d3d12core.dll missing ordinal #2 (D3D12SDKVersion)")
            as *const u32;
        assert_eq!(unsafe { *ver_ptr }, 619);
    }

    #[test]
    fn sdk_configuration_device_factory_and_device_configuration_flow() {
        unsafe {
            let mut cfg: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                D3D12GetInterface(
                    &CLSID_D3D12SDKConfiguration,
                    &IID_ID3D12SDKConfiguration1,
                    &mut cfg,
                ),
                S_OK
            );
            assert!(!cfg.is_null());

            // SetSDKVersion (slot 3) rejects null path, accepts valid path.
            let vtbl = *(cfg as *const *const usize);
            let set_ver: unsafe extern "win64" fn(*mut c_void, u32, LPCSTR) -> HRESULT =
                std::mem::transmute(*vtbl.add(3));
            assert_eq!(set_ver(cfg, 613, std::ptr::null()), E_INVALIDARG);
            let path = b".\\D3D12\\\0";
            assert_eq!(set_ver(cfg, 613, path.as_ptr()), S_OK);

            // CreateDeviceFactory (slot 4)
            let create_fac: unsafe extern "win64" fn(
                *mut c_void,
                u32,
                LPCSTR,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*vtbl.add(4));
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_fac(cfg, 613, std::ptr::null(), &IID_ID3D12DeviceFactory, &mut fac),
                E_INVALIDARG
            );
            assert_eq!(
                create_fac(cfg, 613, path.as_ptr(), &IID_ID3D12DeviceFactory, &mut fac),
                S_OK
            );
            assert!(!fac.is_null());

            // SetFlags / GetFlags (slots 5, 6)
            let fvtbl = *(fac as *const *const usize);
            let init_global: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(*fvtbl.add(3));
            let apply_global: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(*fvtbl.add(4));
            let set_flags: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT =
                std::mem::transmute(*fvtbl.add(5));
            let get_flags: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute(*fvtbl.add(6));
            assert_eq!(set_flags(fac, 0x5), S_OK);
            assert_eq!(get_flags(fac), 0x5);

            // GetConfigurationInterface -> ID3D12Tools + DRED mutate per-factory state
            let get_cfg: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*fvtbl.add(7));
            let mut tools: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                get_cfg(fac, &CLSID_D3D12Tools, &IID_ID3D12Tools, &mut tools),
                S_OK
            );
            let tvtbl = *(tools as *const *const usize);
            let en: unsafe extern "win64" fn(*mut c_void, BOOL) =
                std::mem::transmute(*tvtbl.add(3));
            let is_en: unsafe extern "win64" fn(*mut c_void) -> BOOL =
                std::mem::transmute(*tvtbl.add(4));
            assert_eq!(is_en(tools), FALSE);
            en(tools, TRUE);
            assert_eq!(is_en(tools), TRUE);

            let mut dred: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                get_cfg(
                    fac,
                    &CLSID_D3D12DeviceRemovedExtendedData,
                    &IID_ID3D12DeviceRemovedExtendedDataSettings2,
                    &mut dred,
                ),
                S_OK
            );
            let dvtbl = *(dred as *const *const usize);
            let set_bc: unsafe extern "win64" fn(*mut c_void, u32) =
                std::mem::transmute(*dvtbl.add(3));
            let set_markers: unsafe extern "win64" fn(*mut c_void, BOOL) =
                std::mem::transmute(*dvtbl.add(7));
            set_bc(dred, D3D12_DRED_ENABLEMENT_FORCED_ON);
            set_markers(dred, TRUE);

            // Dual-interface QI to ID3D12DeviceConfiguration preserves COM identity.
            let mut dev_cfg: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(fac, &IID_ID3D12DeviceConfiguration, &mut dev_cfg),
                S_OK
            );
            assert!(!dev_cfg.is_null());
            assert_ne!(dev_cfg, fac);

            let mut unk_a: *mut c_void = std::ptr::null_mut();
            let mut unk_b: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IUnknown, &mut unk_a), S_OK);
            assert_eq!(com_call_qi(dev_cfg, &IID_IUnknown, &mut unk_b), S_OK);
            assert_eq!(unk_a, unk_b);
            assert_eq!(unk_a, fac);
            com_call_release(unk_a);
            com_call_release(unk_b);

            // ID3D12DeviceConfiguration::GetDesc reflects factory SDK version & enabled flags
            let cvtbl = *(dev_cfg as *const *const usize);
            let get_desc: unsafe extern "win64" fn(
                *mut c_void,
                *mut D3d12DeviceConfigurationDesc,
            ) -> *mut D3d12DeviceConfigurationDesc = std::mem::transmute(*cvtbl.add(3));
            let mut desc_raw = [0u8; 32];
            let unaligned_desc =
                desc_raw.as_mut_ptr().add(1) as *mut D3d12DeviceConfigurationDesc;
            assert_eq!(get_desc(dev_cfg, unaligned_desc), unaligned_desc);
            let desc = std::ptr::read_unaligned(unaligned_desc);
            assert_eq!(desc.sdk_version, 613);
            assert_eq!(desc.num_enabled_experimental_features, 0);
            assert_eq!(
                desc.flags,
                D3D12_DEVICE_FLAG_DRED_AUTO_BREADCRUMBS_ENABLED
                    | D3D12_DEVICE_FLAG_DRED_USE_MARKERS_ONLY_BREADCRUMBS
                    | D3D12_DEVICE_FLAG_SHADER_INSTRUMENTATION_ENABLED
            );

            // GetEnabledExperimentalFeatures (slot 4)
            let get_exp: unsafe extern "win64" fn(*mut c_void, *mut Guid, u32) -> HRESULT =
                std::mem::transmute(*cvtbl.add(4));
            assert_eq!(get_exp(std::ptr::null_mut(), std::ptr::null_mut(), 0), E_INVALIDARG);
            assert_eq!(get_exp(0x4 as *mut c_void, std::ptr::null_mut(), 0), E_INVALIDARG);
            assert_eq!(get_exp(dev_cfg, std::ptr::null_mut(), 0), S_OK);
            let mut dummy_guid = Guid::ZERO;
            assert_eq!(get_exp(dev_cfg, &mut dummy_guid, 1), E_INVALIDARG);

            // CreateVersionedRootSignatureDeserializer (slot 6) forwards to d3d12
            let create_deser: unsafe extern "win64" fn(
                *mut c_void,
                *const c_void,
                usize,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*cvtbl.add(6));
            let blob = RootSignatureDesc {
                version: RootSignatureVersion::V1_1,
                parameters: vec![],
                static_samplers: vec![],
                flags: 0,
            }
            .to_blob();
            let mut deser: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_deser(
                    dev_cfg,
                    blob.as_ptr() as *const c_void,
                    blob.len(),
                    &IID_ID3D12VersionedRootSignatureDeserializer,
                    &mut deser,
                ),
                S_OK
            );
            assert!(!deser.is_null());
            assert_eq!(com_call_release(deser), 0);

            // ApplyToGlobalState -> second factory InitializeFromGlobalState inherits settings
            assert_eq!(apply_global(fac), S_OK);
            let mut fac2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_fac(cfg, 619, path.as_ptr(), &IID_ID3D12DeviceFactory, &mut fac2),
                S_OK
            );
            assert_eq!(init_global(fac2), S_OK);
            assert_eq!(get_flags(fac2), 0x5);
            let mut dev_cfg2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(fac2, &IID_ID3D12DeviceConfiguration, &mut dev_cfg2),
                S_OK
            );
            let mut desc2 = D3d12DeviceConfigurationDesc::default();
            get_desc(dev_cfg2, &mut desc2);
            assert_eq!(desc2.sdk_version, 619);
            assert_eq!(desc2.flags, desc.flags);

            // Restore clean global SDK/tools/DRED state so tests remain isolated
            en(tools, FALSE);
            set_bc(dred, 0);
            set_markers(dred, FALSE);
            set_flags(fac, 0);
            assert_eq!(apply_global(fac), S_OK);
            *GLOBAL_SDK_STATE.lock().unwrap_or_else(|e| e.into_inner()) = None;

            assert_eq!(com_call_release(dev_cfg2), 1);
            assert_eq!(com_call_release(fac2), 0);
            assert_eq!(com_call_release(dev_cfg), 1);
            assert_eq!(com_call_release(dred), 0);
            assert_eq!(com_call_release(tools), 0);
            assert_eq!(com_call_release(fac), 0);
            assert_eq!(com_call_release(cfg), 0);
        }
    }

    #[test]
    fn application_identity_debug_and_layered_helpers() {
        unsafe {
            let mut out: *mut c_void = 0x1234 as *mut c_void;
            // CLSID_D3D12Debug routes to d3d12::D3D12GetDebugInterface -> E_NOINTERFACE
            assert_eq!(
                D3D12GetInterface(&CLSID_D3D12Debug, &IID_IUnknown, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            // CLSID_D3D12ApplicationIdentity -> SetApplicationIdentity
            assert_eq!(
                D3D12GetInterface(
                    &CLSID_D3D12ApplicationIdentity,
                    &IID_ID3D12ApplicationIdentity,
                    &mut out,
                ),
                S_OK
            );
            let avtbl = *(out as *const *const usize);
            let set_app_id: unsafe extern "win64" fn(
                *mut c_void,
                *const D3d12ApplicationDesc,
                *const Guid,
            ) -> HRESULT = std::mem::transmute(*avtbl.add(3));
            let exe = crate::strings::to_wide_z("TestApp.exe");
            let name = crate::strings::to_wide_z("TestApp");
            let eng = crate::strings::to_wide_z("TestEngine");
            let desc = D3d12ApplicationDesc {
                exe_filename: exe.as_ptr(),
                name: name.as_ptr(),
                version: 0x0001_0000_0000_0001,
                engine_name: eng.as_ptr(),
                engine_version: 0x0002_0000_0000_0000,
            };
            let app_guid = guid("11223344-5566-7788-99aa-bbccddeeff00");
            assert_eq!(set_app_id(out, std::ptr::null(), &app_guid), E_INVALIDARG);
            assert_eq!(set_app_id(out, &desc, std::ptr::null()), E_INVALIDARG);
            // Unaligned D3d12ApplicationDesc check
            let mut buf = [0u8; 64];
            let unaligned = buf.as_mut_ptr().add(1) as *mut D3d12ApplicationDesc;
            std::ptr::write_unaligned(unaligned, desc);
            assert_eq!(set_app_id(out, unaligned, &app_guid), S_OK);
            assert_eq!(com_call_release(out), 0);
            *GLOBAL_SDK_STATE.lock().unwrap_or_else(|e| e.into_inner()) = None;

            // CLSID_D3D12DeviceRemovedExtendedData -> Settings2
            assert_eq!(
                D3D12GetInterface(
                    &CLSID_D3D12DeviceRemovedExtendedData,
                    &IID_ID3D12DeviceRemovedExtendedDataSettings2,
                    &mut out,
                ),
                S_OK
            );
            let mut q: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(out, &IID_ID3D12DeviceRemovedExtendedDataSettings, &mut q),
                S_OK
            );
            assert_eq!(com_call_release(q), 1);
            assert_eq!(com_call_release(out), 0);

            // Layered size & register
            assert_eq!(D3D12CoreGetLayeredDeviceSize(std::ptr::null(), 0), 0);
            let dummy = 1u32;
            assert!(D3D12CoreGetLayeredDeviceSize(&dummy as *const u32 as *const c_void, 1) > 0);
            assert_eq!(D3D12CoreRegisterLayers(std::ptr::null(), 0), S_OK);
            assert_eq!(D3D12CoreRegisterLayers(std::ptr::null(), 1), E_INVALIDARG);
            assert_eq!(
                D3D12CoreRegisterLayers(&dummy as *const u32 as *const c_void, 1),
                E_NOTIMPL
            );

            // Unknown IID to CreateLayeredDevice
            assert_eq!(
                D3D12CoreCreateLayeredDevice(
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    &CLSID_D3D12Debug,
                    &mut out,
                ),
                E_NOINTERFACE
            );
            assert_eq!(D3D12GetInterface(std::ptr::null(), &IID_IUnknown, &mut out), E_INVALIDARG);
            assert_eq!(
                D3D12GetInterface(&CLSID_D3D12DeviceFactory, &IID_IUnknown, std::ptr::null_mut()),
                E_POINTER
            );
        }
    }
}
