// Ported from Wine 11.23 dlls/d3d12core/ (LGPL-2.1-or-later)
//! d3d12core.dll: Direct3D 12 Core / Agility SDK entry points
//! (`D3D12GetInterface`, `D3D12CoreCreateLayeredDevice`,
//! `D3D12CoreGetLayeredDeviceSize`, `D3D12CoreRegisterLayers`,
//! `D3D12SDKVersion`) routing `CLSID_D3D12DeviceFactory`,
//! `CLSID_D3D12SDKConfiguration`, `CLSID_D3D12Debug`, `CLSID_D3D12Tools`, and
//! `CLSID_D3D12DeviceRemovedExtendedData` onto `crate::d3d12`.

use crate::com::{
    com_add_ref, com_release, guid, name_iid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IUnknown,
};
use crate::d3d12::vtables::{
    IID_ID3D12Device, IID_ID3D12Device1, IID_ID3D12Device10, IID_ID3D12Device11,
    IID_ID3D12Device12, IID_ID3D12Device13, IID_ID3D12Device14, IID_ID3D12Device2,
    IID_ID3D12Device3, IID_ID3D12Device4, IID_ID3D12Device5, IID_ID3D12Device6, IID_ID3D12Device7,
    IID_ID3D12Device8, IID_ID3D12Device9, IID_ID3D12DeviceFactory,
    IID_ID3D12DeviceRemovedExtendedDataSettings, IID_ID3D12DeviceRemovedExtendedDataSettings1,
    IID_ID3D12DeviceRemovedExtendedDataSettings2, IID_ID3D12SDKConfiguration,
    IID_ID3D12SDKConfiguration1, IID_ID3D12Tools,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

/// Exported Agility SDK version constant (`D3D12SDKVersion`).
pub static D3D12_SDK_VERSION_DATA: u32 = 614;

pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "D3D12SDKVersion",
    ptr: crate::Ptr(&D3D12_SDK_VERSION_DATA as *const u32 as *const ()),
}];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs (<d3d12.h> / <d3d12.idl>)
// ---------------------------------------------------------------------------

pub const CLSID_D3D12Debug: Guid = guid("f2352aeb-dd84-49fe-b97b-a9dcfdcc1b4f");
pub const CLSID_D3D12Tools: Guid = guid("e38216b1-3c8c-4833-aa09-0a06b65d96c8");
pub const CLSID_D3D12DeviceRemovedExtendedData: Guid =
    guid("4a75bbc4-9ff4-4ad8-9f18-abae84dc5ff2");
pub const CLSID_D3D12SDKConfiguration: Guid = guid("7cda6aca-a03e-49c8-9458-0334d20e07ce");
pub const CLSID_D3D12DeviceFactory: Guid = guid("114863bf-c386-4aee-b39d-8f0bbb062955");

const D3D_FEATURE_LEVEL_11_0: u32 = 0xB000;

#[derive(Clone, Debug)]
struct SdkConfigState {
    sdk_version: u32,
    sdk_path: String,
    factory_flags: u32,
}

impl Default for SdkConfigState {
    fn default() -> Self {
        Self {
            sdk_version: D3D12_SDK_VERSION_DATA,
            sdk_path: String::new(),
            factory_flags: 0,
        }
    }
}

static GLOBAL_SDK_STATE: Mutex<Option<SdkConfigState>> = Mutex::new(None);
static REGISTERED_LAYER_COUNT: AtomicU32 = AtomicU32::new(0);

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
    shader_instrumentation: AtomicBool,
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
            .shader_instrumentation
            .store(enable != 0, Ordering::Release);
    }
}

unsafe extern "win64" fn tools_shader_instrumentation_enabled(this: PTools) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    if ComObj::inner(this)
        .shader_instrumentation
        .load(Ordering::Acquire)
    {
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

// ---------------------------------------------------------------------------
// ID3D12DeviceRemovedExtendedDataSettings / Settings1 / Settings2
// ---------------------------------------------------------------------------

struct DredSettings {
    auto_breadcrumbs: AtomicU32,
    page_fault: AtomicU32,
    watson_dump: AtomicU32,
    breadcrumb_context: AtomicU32,
    markers_only: AtomicBool,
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
            .auto_breadcrumbs
            .store(enablement, Ordering::Release);
    }
}

unsafe extern "win64" fn dred_set_page_fault(this: PDredSettings, enablement: u32) {
    if !this.is_null() {
        ComObj::inner(this)
            .page_fault
            .store(enablement, Ordering::Release);
    }
}

unsafe extern "win64" fn dred_set_watson_dump(this: PDredSettings, enablement: u32) {
    if !this.is_null() {
        ComObj::inner(this)
            .watson_dump
            .store(enablement, Ordering::Release);
    }
}

unsafe extern "win64" fn dred_set_breadcrumb_context(this: PDredSettings, enablement: u32) {
    if !this.is_null() {
        ComObj::inner(this)
            .breadcrumb_context
            .store(enablement, Ordering::Release);
    }
}

unsafe extern "win64" fn dred_set_use_markers_only(this: PDredSettings, enable: BOOL) {
    if !this.is_null() {
        ComObj::inner(this)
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

// ---------------------------------------------------------------------------
// ID3D12DeviceFactory (10 vtable slots)
// ---------------------------------------------------------------------------

struct DeviceFactory {
    flags: AtomicU32,
    sdk_version: u32,
    sdk_path: Mutex<String>,
}

type PFactory = *mut ComObj<DeviceFactory>;

unsafe extern "win64" fn factory_qi(
    this: PFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ID3D12DeviceFactory])
}

unsafe extern "win64" fn factory_init_from_global_state(this: PFactory) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let flags = {
        let mut g = GLOBAL_SDK_STATE.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(SdkConfigState::default).factory_flags
    };
    ComObj::inner(this).flags.store(flags, Ordering::Release);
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
    let mut g = GLOBAL_SDK_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = g.get_or_insert_with(SdkConfigState::default);
    state.factory_flags = flags;
    if inner.sdk_version != 0 {
        state.sdk_version = inner.sdk_version;
    }
    if !path.is_empty() {
        state.sdk_path = path;
    }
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

unsafe fn create_device_factory_obj(
    sdk_version: u32,
    sdk_path: String,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = ComObj::new(
        device_factory_vtbl(),
        DeviceFactory {
            flags: AtomicU32::new(0),
            sdk_version,
            sdk_path: Mutex::new(sdk_path),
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
    if this.is_null() {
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
    let path_str = crate::strings::from_ansi_opt(sdk_path).unwrap_or_default();
    create_device_factory_obj(sdk_version, path_str, riid, ppv)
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
        let obj = ComObj::new(
            tools_vtbl(),
            D3d12Tools {
                shader_instrumentation: AtomicBool::new(false),
            },
        );
        let hr = tools_qi(obj, riid, out);
        ComObj::release(obj);
        return hr;
    }

    if c == CLSID_D3D12DeviceRemovedExtendedData {
        let obj = ComObj::new(
            dred_settings_vtbl(),
            DredSettings {
                auto_breadcrumbs: AtomicU32::new(0),
                page_fault: AtomicU32::new(0),
                watson_dump: AtomicU32::new(0),
                breadcrumb_context: AtomicU32::new(0),
                markers_only: AtomicBool::new(false),
            },
        );
        let hr = dred_qi(obj, riid, out);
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
        E_NOTIMPL
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release};

    #[test]
    fn d3d12core_exports_registered() {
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
    }

    #[test]
    fn sdk_configuration_and_device_factory_flow() {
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

            // SetSDKVersion (slot 3)
            let vtbl = *(cfg as *const *const usize);
            let set_ver: unsafe extern "win64" fn(*mut c_void, u32, LPCSTR) -> HRESULT =
                std::mem::transmute(*vtbl.add(3));
            let path = b".\\D3D12\\\0";
            assert_eq!(set_ver(cfg, 614, path.as_ptr()), S_OK);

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
                create_fac(cfg, 614, path.as_ptr(), &IID_ID3D12DeviceFactory, &mut fac),
                S_OK
            );
            assert!(!fac.is_null());

            // SetFlags / GetFlags (slots 5, 6)
            let fvtbl = *(fac as *const *const usize);
            let set_flags: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT =
                std::mem::transmute(*fvtbl.add(5));
            let get_flags: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute(*fvtbl.add(6));
            assert_eq!(set_flags(fac, 0x5), S_OK);
            assert_eq!(get_flags(fac), 0x5);

            // GetConfigurationInterface -> ID3D12Tools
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

            assert_eq!(com_call_release(tools), 0);
            assert_eq!(com_call_release(fac), 0);
            assert_eq!(com_call_release(cfg), 0);
        }
    }

    #[test]
    fn debug_and_layered_helpers() {
        unsafe {
            let mut out: *mut c_void = 0x1234 as *mut c_void;
            // CLSID_D3D12Debug routes to d3d12::D3D12GetDebugInterface -> E_NOINTERFACE
            assert_eq!(
                D3D12GetInterface(&CLSID_D3D12Debug, &IID_IUnknown, &mut out),
                E_NOINTERFACE
            );
            assert!(out.is_null());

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
