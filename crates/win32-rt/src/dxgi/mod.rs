//! dxgi.dll: factory, adapter and output objects on top of Metal.
//!
//! One adapter is reported: the system default `MTLDevice`.
//!
//! **What the adapter reports, and why** (checked against the game's
//! `d3d12_init_and_check` @ 0x14208d490 and `gpu_feature_validator`
//! @ 0x142070370):
//! * `VendorId = 0x106B` (Apple). The game maps 0x1002/0x10DE/0x8086 to its
//!   AMD/NVIDIA/Intel paths (`param_1+0xa8` = 2/1/3) and only runs the
//!   NVAPI driver-version gate for NVIDIA; any other vendor is "unknown"
//!   (0), which skips NVAPI/AGS-style vendor extensions that cannot work
//!   here. Streamline's DLSS/Reflex plugins also require an NVIDIA adapter,
//!   so they stay disabled. Reporting the truth is both honest and the
//!   safest path.
//! * `DeviceId` = a stable 16-bit hash of the Metal device name (no PCI
//!   identity exists; drivers/caches keyed on DeviceId stay consistent
//!   across runs), `SubSysId = 0`, `Revision = 0`.
//! * `DedicatedVideoMemory = recommendedMaxWorkingSetSize` clamped to
//!   [5.375 GiB, 48 GiB] (`AW2_VRAM_MB` overrides): unified memory, so the
//!   amount the GPU can use without paging, but capped so the game's pool
//!   sizing stays sane on 512 GB machines. The game warns when this is
//!   <= 0x157bfffff bytes (~5.4 GB); `DedicatedSystemMemory = 0`,
//!   `SharedSystemMemory = RAM - DedicatedVideoMemory`.
//! * `AdapterLuid` = the Metal registry ID (stable per boot).
//! * Tearing (`DXGI_FEATURE_PRESENT_ALLOW_TEARING`) is reported FALSE for
//!   M3: presentation always goes through `CAMetalLayer` with display sync;
//!   revisit with `displaySyncEnabled = NO` once presentation is solid.

pub mod adapter;
pub(crate) mod layers;
pub use layers::{DXGID3D10CreateDevice, DXGID3D10RegisterLayers};
pub mod swapchain;

use crate::d3d12::com::*;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub const DXGI_MWA_NO_WINDOW_CHANGES: u32 = 1 << 0;
pub const DXGI_MWA_NO_ALT_ENTER: u32 = 1 << 1;
pub const DXGI_MWA_NO_PRINT_SCREEN: u32 = 1 << 2;
pub const DXGI_MWA_VALID: u32 =
    DXGI_MWA_NO_WINDOW_CHANGES | DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_PRINT_SCREEN;

pub static EXPORTS: &[crate::Export] =
    exports![CreateDXGIFactory, CreateDXGIFactory1, CreateDXGIFactory2, DXGIGetDebugInterface1, DXGIDeclareAdapterRemovalSupport, DXGID3D10CreateDevice, DXGID3D10RegisterLayers];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const IID_IDXGIObject: Guid = guid("aec22fb8-76f3-4639-9be0-28eb43a67a2e");
pub const IID_IDXGIFactory: Guid = guid("7b7166ec-21c7-44ae-b21a-c9ae321ae369");
pub const IID_IDXGIFactory1: Guid = guid("770aae78-f26f-4dba-a829-253c83d1b387");
pub const IID_IDXGIFactory2: Guid = guid("50c83a1c-e072-4c48-87b0-3630fa36a6d0");
pub const IID_IDXGIFactory3: Guid = guid("25483823-cd46-4c7d-86ca-47aa95b837bd");
pub const IID_IDXGIFactory4: Guid = guid("1bc6ea02-ef36-464f-bf0c-21ca39e5168a");
pub const IID_IDXGIFactory5: Guid = guid("7632e1f5-ee65-4dca-87fd-84cd75f8838d");
pub const IID_IDXGIFactory6: Guid = guid("c1b6694f-ff09-44a9-b03c-77900a0a1d17");
pub const IID_IDXGIFactory7: Guid = guid("a4966eed-76db-44da-84c1-ee9a7afb20a8");
pub const IID_IDXGIDebug: Guid = guid("119e7452-de9e-40fe-8806-88f90c12b441");
pub const IID_IDXGIDebug1: Guid = guid("c5a05f0c-16f2-4adf-9f4d-a8c4d58ac550");
pub const IID_IDXGIInfoQueue: Guid = guid("d67441c7-672a-476f-9e82-cd55b44949ce");

const DXGI_CREATE_FACTORY_DEBUG: u32 = 1;

pub fn register_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        for (g, n) in [
            (IID_IDXGIObject, "IDXGIObject"),
            (IID_IDXGIFactory, "IDXGIFactory"),
            (IID_IDXGIFactory1, "IDXGIFactory1"),
            (IID_IDXGIFactory2, "IDXGIFactory2"),
            (IID_IDXGIFactory3, "IDXGIFactory3"),
            (IID_IDXGIFactory4, "IDXGIFactory4"),
            (IID_IDXGIFactory5, "IDXGIFactory5"),
            (IID_IDXGIFactory6, "IDXGIFactory6"),
            (IID_IDXGIFactory7, "IDXGIFactory7"),
            (IID_IDXGIDebug, "IDXGIDebug"),
            (IID_IDXGIDebug1, "IDXGIDebug1"),
            (IID_IDXGIInfoQueue, "IDXGIInfoQueue"),
        ] {
            name_iid(g, n);
        }
        adapter::register_names();
        swapchain::register_names();
    });
}

// ---------------------------------------------------------------------------
// Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateDXGIFactory(riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    CreateDXGIFactory2(0, riid, out)
}

pub unsafe extern "win64" fn CreateDXGIFactory1(riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    CreateDXGIFactory2(0, riid, out)
}

pub unsafe extern "win64" fn CreateDXGIFactory2(flags: u32, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    register_names();
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if flags & DXGI_CREATE_FACTORY_DEBUG != 0 {
        log::info!(target: "d3d", "CreateDXGIFactory2: DXGI_CREATE_FACTORY_DEBUG ignored (no debug layer)");
    }
    let f = Obj::new(Factory {
        id: next_factory_id(),
        flags,
        window: AtomicUsize::new(0),
        mwa_flags: AtomicU32::new(0),
    });
    let hr = query_out_obj(f, riid, out);
    Obj::release(f);
    log::info!(target: "d3d", "CreateDXGIFactory2(flags {flags:#x}, {:?}) -> {hr:#x}", Guid::read(riid).unwrap_or_default());
    hr
}

/// Native-unsupported: Windows Graphics Tools optional feature (`dxgidebug.dll`)
/// is not present on macOS/iOS. Matches Windows behavior when Graphics Tools are
/// not installed by zeroing `*ppDebug` and returning `E_NOINTERFACE`
/// (Microsoft Learn: `DXGIGetDebugInterface1`, matching `D3D12GetDebugInterface`).
pub unsafe extern "win64" fn DXGIGetDebugInterface1(
    _flags: u32,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    register_names();
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if out.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    log::info!(
        target: "d3d",
        "DXGIGetDebugInterface1({:?}) -> E_NOINTERFACE (no DXGI debug layer installed)",
        Guid::read(riid).unwrap_or_default()
    );
    E_NOINTERFACE
}

pub unsafe extern "win64" fn DXGIDeclareAdapterRemovalSupport() -> HRESULT {
    crate::misc::win32u::kmt::declare_removal_support()
}

// ---------------------------------------------------------------------------
// IDXGIFactory7
// ---------------------------------------------------------------------------

pub struct Factory {
    id: u64,
    pub flags: u32,
    window: AtomicUsize,
    mwa_flags: AtomicU32,
}

fn next_factory_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

static FACTORY_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for Factory {
    fn class() -> &'static Class {
        class_once(&FACTORY_CLASS, || {
            type F = Factory;
            let mut s = dxgi_object_slots::<F>();
            s.extend([
                slot!("GetParent" => factory_get_parent),
                slot!("EnumAdapters" => enum_adapters),
                slot!("MakeWindowAssociation" => make_window_association),
                slot!("GetWindowAssociation" => get_window_association),
                slot!("CreateSwapChain" => swapchain::factory_create_swap_chain),
                slot!("CreateSoftwareAdapter" => create_software_adapter),
                slot!("EnumAdapters1" => enum_adapters),
                slot!("IsCurrent" => is_current),
                slot!("IsWindowedStereoEnabled" => is_windowed_stereo_enabled),
                slot!("CreateSwapChainForHwnd" => swapchain::factory_create_swap_chain_for_hwnd),
                slot!("CreateSwapChainForCoreWindow" => create_swap_chain_for_core_window),
                slot!("GetSharedResourceAdapterLuid" => get_shared_resource_adapter_luid),
                slot!("RegisterStereoStatusWindow" => register_stereo_status_window),
                slot!("RegisterStereoStatusEvent" => register_stereo_status_event),
                slot!("UnregisterStereoStatus" => unregister_stereo_status),
                slot!("RegisterOcclusionStatusWindow" => register_occlusion_status_window),
                slot!("RegisterOcclusionStatusEvent" => register_occlusion_status_event),
                slot!("UnregisterOcclusionStatus" => unregister_occlusion_status),
                slot!("CreateSwapChainForComposition" => create_swap_chain_for_composition),
                slot!("GetCreationFlags" => get_creation_flags),
                slot!("EnumAdapterByLuid" => enum_adapter_by_luid),
                slot!("EnumWarpAdapter" => enum_warp_adapter),
                slot!("CheckFeatureSupport" => check_feature_support),
                slot!("EnumAdapterByGpuPreference" => enum_adapter_by_gpu_preference),
                slot!("RegisterAdaptersChangedEvent" => register_adapters_changed_event),
                slot!("UnregisterAdaptersChangedEvent" => unregister_adapters_changed_event),
            ]);
            Class {
                name: "IDXGIFactory7",
                vtbl: build_vtable("IDXGIFactory7", &s),
                iids: &[
                    IID_IDXGIObject,
                    IID_IDXGIFactory,
                    IID_IDXGIFactory1,
                    IID_IDXGIFactory2,
                    IID_IDXGIFactory3,
                    IID_IDXGIFactory4,
                    IID_IDXGIFactory5,
                    IID_IDXGIFactory6,
                    IID_IDXGIFactory7,
                ],
            }
        })
    }

    fn final_release(&self) {
        let hwnd = self.window.swap(0, Ordering::AcqRel);
        if hwnd != 0 {
            let mut reg = mwa_registry().lock().unwrap();
            if reg.get(&hwnd).is_some_and(|e| e.owner_factory_id == self.id) {
                reg.remove(&hwnd);
            }
        }
    }
}

type PF = *mut Obj<Factory>;

unsafe extern "win64" fn factory_get_parent(_this: PF, _riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn enum_adapters(this: PF, i: u32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if i != 0 || crate::d3d12::mtl::device().is_none() {
        return DXGI_ERROR_NOT_FOUND;
    }
    std::ptr::write_unaligned(out, adapter::new_adapter(this) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn enum_adapter_by_gpu_preference(this: PF, i: u32, pref: u32, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    log::debug!(target: "d3d", "EnumAdapterByGpuPreference({i}, pref {pref})");
    if i != 0 || crate::d3d12::mtl::device().is_none() {
        return DXGI_ERROR_NOT_FOUND;
    }
    let a = adapter::new_adapter(this);
    let hr = query_out_obj(a, riid, out);
    Obj::release(a);
    hr
}

unsafe extern "win64" fn enum_adapter_by_luid(this: PF, luid: u64, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if crate::d3d12::mtl::device().is_none() || luid != adapter::adapter_luid() {
        log::warn!(target: "d3d", "EnumAdapterByLuid({luid:#x}): no such adapter");
        return DXGI_ERROR_NOT_FOUND;
    }
    let a = adapter::new_adapter(this);
    let hr = query_out_obj(a, riid, out);
    Obj::release(a);
    hr
}

/// Native-unsupported: Microsoft WARP (`d3d10warp.dll`) is a Windows-proprietary CPU
/// software rasterizer that does not exist on macOS/iOS. Matches Windows when WARP is
/// unavailable by zeroing `*ppvAdapter` and returning `DXGI_ERROR_NOT_FOUND`
/// (Microsoft Learn: `IDXGIFactory4::EnumWarpAdapter`).
unsafe extern "win64" fn enum_warp_adapter(
    _this: PF,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if riid.is_null() {
        return E_INVALIDARG;
    }
    log::debug!(target: "d3d", "IDXGIFactory4::EnumWarpAdapter -> DXGI_ERROR_NOT_FOUND (no WARP on Apple Silicon)");
    DXGI_ERROR_NOT_FOUND
}

/// Native-unsupported: WDDM user-mode software rasterizer DLLs (`OpenAdapter10`) do not
/// exist on macOS/Metal. Matches Windows when software adapters are unsupported by
/// returning `DXGI_ERROR_UNSUPPORTED` (Microsoft Learn: `IDXGIFactory::CreateSoftwareAdapter`).
unsafe extern "win64" fn create_software_adapter(
    _this: PF,
    module: HMODULE,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if out.is_null() || module.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    log::debug!(target: "d3d", "IDXGIFactory::CreateSoftwareAdapter -> DXGI_ERROR_UNSUPPORTED");
    DXGI_ERROR_UNSUPPORTED
}

#[derive(Clone, Copy)]
struct MwaEntry {
    owner_factory_id: u64,
    flags: u32,
}

fn mwa_registry() -> &'static Mutex<HashMap<usize, MwaEntry>> {
    static MAP: OnceLock<Mutex<HashMap<usize, MwaEntry>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Active `DXGI_MWA_*` flags associated with `hwnd` via `IDXGIFactory::MakeWindowAssociation`.
pub fn window_mwa_flags(hwnd: usize) -> u32 {
    if hwnd == 0 {
        return 0;
    }
    mwa_registry().lock().unwrap().get(&hwnd).map(|e| e.flags).unwrap_or(0)
}

/// True when DXGI is permitted to toggle fullscreen on Alt+Enter for `hwnd`.
pub fn alt_enter_allowed(hwnd: usize) -> bool {
    (window_mwa_flags(hwnd) & (DXGI_MWA_NO_WINDOW_CHANGES | DXGI_MWA_NO_ALT_ENTER)) == 0
}

struct AltEnterEntry {
    id: u64,
    sc_ptr: usize,
    try_add_ref: unsafe fn(usize) -> bool,
    toggle: unsafe fn(usize) -> HRESULT,
    release: unsafe fn(usize),
}

fn alt_enter_registry() -> &'static Mutex<HashMap<usize, AltEnterEntry>> {
    static MAP: OnceLock<Mutex<HashMap<usize, AltEnterEntry>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn next_swapchain_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn register_swapchain_alt_enter(
    hwnd: usize,
    id: u64,
    sc_ptr: usize,
    try_add_ref: unsafe fn(usize) -> bool,
    toggle: unsafe fn(usize) -> HRESULT,
    release: unsafe fn(usize),
) {
    if hwnd == 0 {
        return;
    }
    alt_enter_registry().lock().unwrap().insert(
        hwnd,
        AltEnterEntry {
            id,
            sc_ptr,
            try_add_ref,
            toggle,
            release,
        },
    );
}

pub(crate) fn unregister_swapchain_alt_enter(hwnd: usize, id: u64) {
    if hwnd == 0 {
        return;
    }
    let mut map = alt_enter_registry().lock().unwrap();
    if map.get(&hwnd).is_some_and(|e| e.id == id) {
        map.remove(&hwnd);
    }
}

/// Lock-free weak upgrade helper for COM `Obj<T>` refcounts: increments `refs`
/// iff `refs > 0`, returning `true` when the object is still alive and retained.
pub(crate) fn try_inc_refcount(refs: &AtomicU32) -> bool {
    let mut cur = refs.load(Ordering::Acquire);
    while cur != 0 {
        match refs.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(next) => cur = next,
        }
    }
    false
}

/// Handle `Alt+Enter` on `hwnd` (invoked by `DefWindowProc` on `WM_SYSKEYDOWN`).
/// Returns `true` if a swapchain fullscreen transition was triggered.
pub fn handle_alt_enter(hwnd: usize) -> bool {
    if hwnd == 0 || !alt_enter_allowed(hwnd) {
        return false;
    }
    let target = {
        let map = alt_enter_registry().lock().unwrap();
        map.get(&hwnd).and_then(|e| {
            if unsafe { (e.try_add_ref)(e.sc_ptr) } {
                Some((e.sc_ptr, e.toggle, e.release))
            } else {
                None
            }
        })
    };
    let Some((sc_ptr, toggle, release)) = target else {
        return false;
    };
    let hr = unsafe { toggle(sc_ptr) };
    unsafe { release(sc_ptr) };
    hr == S_OK
}

unsafe extern "win64" fn make_window_association(this: PF, hwnd: HWND, flags: u32) -> HRESULT {
    if (flags & !DXGI_MWA_VALID) != 0 {
        log::warn!(target: "d3d", "MakeWindowAssociation(hwnd {:#x}, flags {flags:#x}) -> DXGI_ERROR_INVALID_CALL (unknown flags)", hwnd as usize);
        return DXGI_ERROR_INVALID_CALL;
    }
    if hwnd.is_null() && flags != 0 {
        log::warn!(target: "d3d", "MakeWindowAssociation(NULL, flags {flags:#x}) -> DXGI_ERROR_INVALID_CALL");
        return DXGI_ERROR_INVALID_CALL;
    }
    let f = Obj::get(this);
    let prev = f.window.swap(hwnd as usize, Ordering::AcqRel);
    f.mwa_flags.store(flags, Ordering::Release);
    {
        let mut reg = mwa_registry().lock().unwrap();
        if prev != 0 && prev != hwnd as usize {
            if reg.get(&prev).is_some_and(|e| e.owner_factory_id == f.id) {
                reg.remove(&prev);
            }
        }
        if !hwnd.is_null() {
            reg.insert(hwnd as usize, MwaEntry { owner_factory_id: f.id, flags });
        }
    }
    log::debug!(target: "d3d", "MakeWindowAssociation(hwnd {:#x}, flags {flags:#x}) -> S_OK", hwnd as usize);
    S_OK
}

unsafe extern "win64" fn get_window_association(this: PF, out: *mut HWND) -> HRESULT {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    std::ptr::write_unaligned(out, Obj::get(this).window.load(Ordering::Acquire) as HWND);
    S_OK
}

unsafe extern "win64" fn is_current(_this: PF) -> BOOL {
    TRUE
}

unsafe extern "win64" fn is_windowed_stereo_enabled(_this: PF) -> BOOL {
    FALSE
}

/// Native-unsupported: UWP `Windows.UI.Core.ICoreWindow` does not exist on macOS/iOS.
/// Returns `DXGI_ERROR_UNSUPPORTED` after validating parameters
/// (Microsoft Learn: `IDXGIFactory2::CreateSwapChainForCoreWindow`).
unsafe extern "win64" fn create_swap_chain_for_core_window(
    _this: PF,
    device: *mut c_void,
    window: *mut c_void,
    desc: *const c_void,
    _restrict: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if out.is_null() || device.is_null() || window.is_null() || desc.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    log::debug!(target: "d3d", "IDXGIFactory2::CreateSwapChainForCoreWindow -> DXGI_ERROR_UNSUPPORTED (no UWP CoreWindow)");
    DXGI_ERROR_UNSUPPORTED
}

/// Native-unsupported: Windows DirectComposition (`IDCompositionDevice`) does not exist
/// on macOS/iOS. Returns `DXGI_ERROR_UNSUPPORTED` after validating parameters
/// (Microsoft Learn: `IDXGIFactory2::CreateSwapChainForComposition`).
unsafe extern "win64" fn create_swap_chain_for_composition(
    _this: PF,
    device: *mut c_void,
    desc: *const c_void,
    _restrict: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    if out.is_null() || device.is_null() || desc.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    log::debug!(target: "d3d", "IDXGIFactory2::CreateSwapChainForComposition -> DXGI_ERROR_UNSUPPORTED (no DirectComposition)");
    DXGI_ERROR_UNSUPPORTED
}

unsafe extern "win64" fn get_shared_resource_adapter_luid(
    _this: PF,
    h: HANDLE,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, 0);
    if h.is_null() {
        return E_INVALIDARG;
    }
    let valid = crate::d3d11::resources::lookup_nt_shared_resource(h).is_ok()
        || crate::d3d11::resources::lookup_legacy_shared_resource(h).is_ok();
    if valid {
        std::ptr::write_unaligned(out, adapter::adapter_luid());
        S_OK
    } else {
        E_INVALIDARG
    }
}

static COOKIE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

struct NotificationRegistry {
    occlusion_windows: Vec<(u32, usize, u32)>,
    occlusion_events: Vec<(u32, std::sync::Arc<crate::handles::Event>)>,
    stereo_windows: Vec<(u32, usize, u32)>,
    stereo_events: Vec<(u32, std::sync::Arc<crate::handles::Event>)>,
    adapters_events: Vec<(u32, std::sync::Arc<crate::handles::Event>)>,
}

fn notifications() -> &'static std::sync::Mutex<NotificationRegistry> {
    static REG: OnceLock<std::sync::Mutex<NotificationRegistry>> = OnceLock::new();
    REG.get_or_init(|| {
        std::sync::Mutex::new(NotificationRegistry {
            occlusion_windows: Vec::new(),
            occlusion_events: Vec::new(),
            stereo_windows: Vec::new(),
            stereo_events: Vec::new(),
            adapters_events: Vec::new(),
        })
    })
}

fn next_cookie() -> u32 {
    let c = COOKIE.fetch_add(1, Ordering::AcqRel);
    if c == 0 {
        COOKIE.fetch_add(1, Ordering::AcqRel)
    } else {
        c
    }
}

unsafe extern "win64" fn register_occlusion_status_window(
    _this: PF,
    hwnd: HWND,
    msg: u32,
    cookie: *mut u32,
) -> HRESULT {
    if hwnd.is_null() || cookie.is_null() {
        return E_INVALIDARG;
    }
    let id = next_cookie();
    notifications().lock().unwrap().occlusion_windows.push((id, hwnd as usize, msg));
    std::ptr::write_unaligned(cookie, id);
    S_OK
}

unsafe extern "win64" fn register_occlusion_status_event(
    _this: PF,
    ev: HANDLE,
    cookie: *mut u32,
) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    let Some(event) = crate::handles::get_as::<crate::handles::Event>(ev) else {
        return E_INVALIDARG;
    };
    let id = next_cookie();
    notifications().lock().unwrap().occlusion_events.push((id, event));
    std::ptr::write_unaligned(cookie, id);
    S_OK
}

unsafe extern "win64" fn unregister_occlusion_status(_this: PF, cookie: u32) {
    let mut reg = notifications().lock().unwrap();
    reg.occlusion_windows.retain(|&(id, _, _)| id != cookie);
    reg.occlusion_events.retain(|&(id, _)| id != cookie);
}

unsafe extern "win64" fn register_stereo_status_window(
    _this: PF,
    hwnd: HWND,
    msg: u32,
    cookie: *mut u32,
) -> HRESULT {
    if hwnd.is_null() || cookie.is_null() {
        return E_INVALIDARG;
    }
    let id = next_cookie();
    notifications().lock().unwrap().stereo_windows.push((id, hwnd as usize, msg));
    std::ptr::write_unaligned(cookie, id);
    S_OK
}

unsafe extern "win64" fn register_stereo_status_event(
    _this: PF,
    ev: HANDLE,
    cookie: *mut u32,
) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    let Some(event) = crate::handles::get_as::<crate::handles::Event>(ev) else {
        return E_INVALIDARG;
    };
    let id = next_cookie();
    notifications().lock().unwrap().stereo_events.push((id, event));
    std::ptr::write_unaligned(cookie, id);
    S_OK
}

unsafe extern "win64" fn unregister_stereo_status(_this: PF, cookie: u32) {
    let mut reg = notifications().lock().unwrap();
    reg.stereo_windows.retain(|&(id, _, _)| id != cookie);
    reg.stereo_events.retain(|&(id, _)| id != cookie);
}

unsafe extern "win64" fn register_adapters_changed_event(
    _this: PF,
    ev: HANDLE,
    cookie: *mut u32,
) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    let Some(event) = crate::handles::get_as::<crate::handles::Event>(ev) else {
        return E_INVALIDARG;
    };
    let id = next_cookie();
    notifications().lock().unwrap().adapters_events.push((id, event));
    std::ptr::write_unaligned(cookie, id);
    S_OK
}

unsafe extern "win64" fn unregister_adapters_changed_event(_this: PF, cookie: u32) -> HRESULT {
    let mut reg = notifications().lock().unwrap();
    let before = reg.adapters_events.len();
    reg.adapters_events.retain(|&(id, _)| id != cookie);
    if reg.adapters_events.len() < before {
        S_OK
    } else {
        E_INVALIDARG
    }
}

/// Signal all registered DXGI occlusion events and post registered window messages
/// (invoked from AppKit's `windowDidChangeOcclusionState:`).
pub fn notify_occlusion_status_changed() {
    let (events, windows) = {
        let reg = notifications().lock().unwrap();
        (
            reg.occlusion_events.iter().map(|(_, e)| e.clone()).collect::<Vec<_>>(),
            reg.occlusion_windows.iter().map(|&(_, h, m)| (h, m)).collect::<Vec<_>>(),
        )
    };
    for ev in events {
        ev.set();
    }
    for (hwnd, msg) in windows {
        unsafe {
            crate::user32::message::PostMessageW(hwnd as HWND, msg, 0, 0);
        }
    }
}

/// Signal all registered DXGI stereo events and post registered window messages.
pub fn notify_stereo_status_changed() {
    let (events, windows) = {
        let reg = notifications().lock().unwrap();
        (
            reg.stereo_events.iter().map(|(_, e)| e.clone()).collect::<Vec<_>>(),
            reg.stereo_windows.iter().map(|&(_, h, m)| (h, m)).collect::<Vec<_>>(),
        )
    };
    for ev in events {
        ev.set();
    }
    for (hwnd, msg) in windows {
        unsafe {
            crate::user32::message::PostMessageW(hwnd as HWND, msg, 0, 0);
        }
    }
}

/// Signal all registered `IDXGIFactory7::RegisterAdaptersChangedEvent` wait handles
/// (invoked from AppKit's `applicationDidChangeScreenParameters:`).
pub fn notify_adapters_changed() {
    let events = {
        let reg = notifications().lock().unwrap();
        reg.adapters_events.iter().map(|(_, e)| e.clone()).collect::<Vec<_>>()
    };
    for ev in events {
        ev.set();
    }
}

unsafe extern "win64" fn get_creation_flags(this: PF) -> u32 {
    Obj::get(this).flags
}

const DXGI_FEATURE_PRESENT_ALLOW_TEARING: u32 = 0;

unsafe extern "win64" fn check_feature_support(_this: PF, feature: u32, data: *mut c_void, size: u32) -> HRESULT {
    match feature {
        DXGI_FEATURE_PRESENT_ALLOW_TEARING if size == 4 && !data.is_null() => {
            std::ptr::write_unaligned(data as *mut BOOL, TRUE);
            S_OK
        }
        _ => {
            log::warn!(target: "d3d", "IDXGIFactory5::CheckFeatureSupport({feature}, size {size}) -> DXGI_ERROR_INVALID_CALL");
            DXGI_ERROR_INVALID_CALL
        }
    }
}

/// Pure-integer leaf DXGI COM vtable methods (`<= 8` integer args, no XMM args,
/// never re-enter guest code) eligible for `DF_PLAIN` direct calls.
pub fn plain_com_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        let mut v = vec![
            factory_get_parent as *const () as usize,
            enum_adapters as *const () as usize,
            enum_adapter_by_gpu_preference as *const () as usize,
            enum_adapter_by_luid as *const () as usize,
            enum_warp_adapter as *const () as usize,
            create_software_adapter as *const () as usize,
            make_window_association as *const () as usize,
            get_window_association as *const () as usize,
            is_current as *const () as usize,
            is_windowed_stereo_enabled as *const () as usize,
            get_creation_flags as *const () as usize,
            check_feature_support as *const () as usize,
            get_shared_resource_adapter_luid as *const () as usize,
        ];
        v.extend_from_slice(&iunknown_leaf_fns::<Factory>());
        v.extend_from_slice(adapter::plain_fns());
        v.into_boxed_slice()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::Event;

    unsafe fn vtbl_slot(obj: *mut c_void, slot: usize) -> *const () {
        let vt = *(obj as *const *const *const ());
        *vt.add(slot)
    }

    #[test]
    fn dxgi_native_unsupported_paths_match_windows_hresults() {
        unsafe {
            // DXGIGetDebugInterface1 -> E_NOINTERFACE (Graphics Tools absent), E_INVALIDARG on null.
            let mut dbg: *mut c_void = 1usize as *mut c_void;
            assert_eq!(DXGIGetDebugInterface1(0, &IID_IDXGIDebug1, &mut dbg), E_NOINTERFACE);
            assert!(dbg.is_null());
            assert_eq!(DXGIGetDebugInterface1(0, std::ptr::null(), &mut dbg), E_INVALIDARG);
            assert_eq!(DXGIGetDebugInterface1(0, &IID_IDXGIDebug1, std::ptr::null_mut()), E_INVALIDARG);

            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateDXGIFactory2(0, &IID_IDXGIFactory7, &mut fac), S_OK);
            assert!(!fac.is_null());

            // CreateSoftwareAdapter (slot 11): DXGI_ERROR_UNSUPPORTED, invalid call on null.
            let create_sw: unsafe extern "win64" fn(*mut c_void, HMODULE, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(fac, 11));
            let mut adp: *mut c_void = 1usize as *mut c_void;
            assert_eq!(create_sw(fac, std::ptr::null_mut(), &mut adp), DXGI_ERROR_INVALID_CALL);
            assert!(adp.is_null());
            adp = 1usize as *mut c_void;
            assert_eq!(create_sw(fac, 0x1234usize as HMODULE, &mut adp), DXGI_ERROR_UNSUPPORTED);
            assert!(adp.is_null());

            // EnumWarpAdapter (slot 27): DXGI_ERROR_NOT_FOUND, invalid call on null out.
            let enum_warp: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(fac, 27));
            adp = 1usize as *mut c_void;
            assert_eq!(enum_warp(fac, &adapter::IID_IDXGIAdapter1, &mut adp), DXGI_ERROR_NOT_FOUND);
            assert!(adp.is_null());
            assert_eq!(enum_warp(fac, &adapter::IID_IDXGIAdapter1, std::ptr::null_mut()), DXGI_ERROR_INVALID_CALL);

            // CreateSwapChainForCoreWindow (slot 16) & CreateSwapChainForComposition (slot 24):
            // DXGI_ERROR_UNSUPPORTED on valid args, DXGI_ERROR_INVALID_CALL on null args.
            let csc_cw: unsafe extern "win64" fn(
                *mut c_void, *mut c_void, *mut c_void, *const c_void, *mut c_void, *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(fac, 16));
            let csc_comp: unsafe extern "win64" fn(
                *mut c_void, *mut c_void, *const c_void, *mut c_void, *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(fac, 24));
            let dummy = 1usize as *mut c_void;
            let mut sc: *mut c_void = dummy;
            assert_eq!(csc_cw(fac, dummy, dummy, dummy, std::ptr::null_mut(), &mut sc), DXGI_ERROR_UNSUPPORTED);
            assert!(sc.is_null());
            assert_eq!(csc_cw(fac, std::ptr::null_mut(), dummy, dummy, std::ptr::null_mut(), &mut sc), DXGI_ERROR_INVALID_CALL);
            sc = dummy;
            assert_eq!(csc_comp(fac, dummy, dummy, std::ptr::null_mut(), &mut sc), DXGI_ERROR_UNSUPPORTED);
            assert!(sc.is_null());
            assert_eq!(csc_comp(fac, dummy, std::ptr::null(), std::ptr::null_mut(), &mut sc), DXGI_ERROR_INVALID_CALL);

            com_release(fac);
        }
    }

    #[test]
    fn dxgi_factory_status_events_and_windows_register_signal_unregister() {
        unsafe {
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateDXGIFactory2(0, &IID_IDXGIFactory7, &mut fac), S_OK);

            // Slot indices on IDXGIFactory7:
            // 18: RegisterStereoStatusWindow, 19: RegisterStereoStatusEvent, 20: UnregisterStereoStatus
            // 21: RegisterOcclusionStatusWindow, 22: RegisterOcclusionStatusEvent, 23: UnregisterOcclusionStatus
            // 30: RegisterAdaptersChangedEvent, 31: UnregisterAdaptersChangedEvent
            let reg_stereo_ev: unsafe extern "win64" fn(*mut c_void, HANDLE, *mut u32) -> HRESULT =
                std::mem::transmute(vtbl_slot(fac, 19));
            let unreg_stereo: unsafe extern "win64" fn(*mut c_void, u32) =
                std::mem::transmute(vtbl_slot(fac, 20));
            let reg_occ_ev: unsafe extern "win64" fn(*mut c_void, HANDLE, *mut u32) -> HRESULT =
                std::mem::transmute(vtbl_slot(fac, 22));
            let unreg_occ: unsafe extern "win64" fn(*mut c_void, u32) =
                std::mem::transmute(vtbl_slot(fac, 23));
            let reg_adp_ev: unsafe extern "win64" fn(*mut c_void, HANDLE, *mut u32) -> HRESULT =
                std::mem::transmute(vtbl_slot(fac, 30));
            let unreg_adp: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT =
                std::mem::transmute(vtbl_slot(fac, 31));

            let ev_occ = std::sync::Arc::new(Event::new(true, false, None));
            let h_occ = crate::handles::insert(ev_occ.clone());
            let ev_st = std::sync::Arc::new(Event::new(true, false, None));
            let h_st = crate::handles::insert(ev_st.clone());
            let ev_adp = std::sync::Arc::new(Event::new(true, false, None));
            let h_adp = crate::handles::insert(ev_adp.clone());

            let (mut c_occ, mut c_st, mut c_adp) = (0u32, 0u32, 0u32);
            // Invalid event handle rejected.
            assert_eq!(reg_occ_ev(fac, std::ptr::null_mut(), &mut c_occ), E_INVALIDARG);
            assert_eq!(reg_occ_ev(fac, h_occ, &mut c_occ), S_OK);
            assert_eq!(reg_stereo_ev(fac, h_st, &mut c_st), S_OK);
            assert_eq!(reg_adp_ev(fac, h_adp, &mut c_adp), S_OK);

            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h_occ, 0), 0x102);
            notify_occlusion_status_changed();
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h_occ, 0), 0);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h_st, 0), 0x102);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h_adp, 0), 0x102);

            notify_stereo_status_changed();
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h_st, 0), 0);

            notify_adapters_changed();
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h_adp, 0), 0);

            ev_occ.reset();
            ev_st.reset();
            ev_adp.reset();
            unreg_occ(fac, c_occ);
            unreg_stereo(fac, c_st);
            assert_eq!(unreg_adp(fac, c_adp), S_OK);
            assert_eq!(unreg_adp(fac, c_adp), E_INVALIDARG);

            notify_occlusion_status_changed();
            notify_stereo_status_changed();
            notify_adapters_changed();
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h_occ, 0), 0x102);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h_st, 0), 0x102);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h_adp, 0), 0x102);

            crate::handles::close(h_occ);
            crate::handles::close(h_st);
            crate::handles::close(h_adp);
            com_release(fac);
        }
    }

    #[test]
    fn get_shared_resource_adapter_luid_resolves_d3d11_shared_handles() {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        unsafe {
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateDXGIFactory2(0, &IID_IDXGIFactory7, &mut fac), S_OK);
            let get_luid: unsafe extern "win64" fn(*mut c_void, HANDLE, *mut u64) -> HRESULT =
                std::mem::transmute(vtbl_slot(fac, 17));

            // Null/invalid handles -> E_INVALIDARG and LUID zeroed.
            let mut luid = 0xDEADu64;
            assert_eq!(get_luid(fac, std::ptr::null_mut(), &mut luid), E_INVALIDARG);
            assert_eq!(luid, 0);
            luid = 0xDEADu64;
            assert_eq!(get_luid(fac, 0x1234usize as HANDLE, &mut luid), E_INVALIDARG);
            assert_eq!(luid, 0);
            assert_eq!(get_luid(fac, 0x1234usize as HANDLE, std::ptr::null_mut()), E_INVALIDARG);

            // Create a real D3D11 shared texture with SHARED_NTHANDLE and query its adapter LUID.
            let mut dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                crate::d3d11::D3D11CreateDevice(
                    std::ptr::null_mut(),
                    crate::d3d11::types::driver_type::HARDWARE,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                    0,
                    crate::d3d11::types::D3D11_SDK_VERSION,
                    &mut dev,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                S_OK
            );
            let create_tex2d: unsafe extern "win64" fn(
                *mut c_void,
                *const crate::d3d11::types::D3D11_TEXTURE2D_DESC,
                *const crate::d3d11::types::D3D11_SUBRESOURCE_DATA,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 5));
            let td = crate::d3d11::types::D3D11_TEXTURE2D_DESC {
                Width: 4,
                Height: 4,
                MipLevels: 1,
                ArraySize: 1,
                Format: 28,
                SampleDesc: crate::d3d11::types::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: crate::d3d11::types::usage::DEFAULT,
                BindFlags: crate::d3d11::types::bind_flag::SHADER_RESOURCE,
                CPUAccessFlags: 0,
                MiscFlags: crate::d3d11::types::misc_flag::SHARED
                    | crate::d3d11::types::misc_flag::SHARED_NTHANDLE,
            };
            let mut tex: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut tex), S_OK);
            let mut res1: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_query(tex, &crate::d3d11::types::IID_IDXGIResource1, &mut res1), S_OK);
            let create_sh: unsafe extern "win64" fn(
                *mut c_void, *const c_void, u32, LPCWSTR, *mut HANDLE,
            ) -> HRESULT = std::mem::transmute(vtbl_slot(res1, 13));
            let mut nt_handle: HANDLE = std::ptr::null_mut();
            assert_eq!(
                create_sh(
                    res1,
                    std::ptr::null(),
                    crate::d3d11::types::dxgi_shared_resource::READ,
                    std::ptr::null(),
                    &mut nt_handle,
                ),
                S_OK
            );
            assert!(!nt_handle.is_null());

            assert_eq!(get_luid(fac, nt_handle, &mut luid), S_OK);
            assert_eq!(luid, adapter::adapter_luid());
            assert_ne!(luid, 0);

            crate::handles::close(nt_handle);
            com_release(res1);
            com_release(tex);
            com_release(dev);
            com_release(fac);
        }
    }

    #[test]
    fn factory_make_window_association_and_check_feature_support_validation() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut fac_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateDXGIFactory2(0, &IID_IDXGIFactory5, &mut fac_ptr), S_OK);
            let fac = fac_ptr as PF;

            // MakeWindowAssociation accepts valid DXGI_MWA_* flags (0..=0x7) and rejects unknown bits.
            let hwnd = 0x1234usize as HWND;
            assert_eq!(make_window_association(fac, hwnd, DXGI_MWA_VALID), S_OK);
            let mut got_hwnd: HWND = std::ptr::null_mut();
            assert_eq!(get_window_association(fac, &mut got_hwnd), S_OK);
            assert_eq!(got_hwnd, hwnd);

            assert_eq!(make_window_association(fac, 0x5678usize as HWND, 0x8), DXGI_ERROR_INVALID_CALL);
            assert_eq!(make_window_association(fac, 0x5678usize as HWND, 0xFFFF_FFF8), DXGI_ERROR_INVALID_CALL);
            // Rejected call must not overwrite the previously associated window.
            got_hwnd = std::ptr::null_mut();
            assert_eq!(get_window_association(fac, &mut got_hwnd), S_OK);
            assert_eq!(got_hwnd, hwnd);

            // CheckFeatureSupport returns DXGI_ERROR_INVALID_CALL on null data, wrong size, or unknown feature.
            let mut allow_tearing: BOOL = FALSE;
            assert_eq!(
                check_feature_support(
                    fac,
                    DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                    &mut allow_tearing as *mut BOOL as *mut c_void,
                    4,
                ),
                S_OK
            );
            assert_eq!(allow_tearing, TRUE);
            assert_eq!(
                check_feature_support(fac, DXGI_FEATURE_PRESENT_ALLOW_TEARING, std::ptr::null_mut(), 4),
                DXGI_ERROR_INVALID_CALL
            );
            assert_eq!(
                check_feature_support(
                    fac,
                    DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                    &mut allow_tearing as *mut BOOL as *mut c_void,
                    2,
                ),
                DXGI_ERROR_INVALID_CALL
            );
            assert_eq!(
                check_feature_support(
                    fac,
                    99,
                    &mut allow_tearing as *mut BOOL as *mut c_void,
                    4,
                ),
                DXGI_ERROR_INVALID_CALL
            );

            assert_eq!(make_window_association(fac, std::ptr::null_mut(), 0), S_OK);
            com_release(fac_ptr);
        }
    }

    #[test]
    fn make_window_association_validates_mwa_flags_and_controls_alt_enter() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateDXGIFactory2(0, &IID_IDXGIFactory7, &mut fac), S_OK);
            let mwa: unsafe extern "win64" fn(*mut c_void, HWND, u32) -> HRESULT =
                std::mem::transmute(vtbl_slot(fac, 8));
            let gwa: unsafe extern "win64" fn(*mut c_void, *mut HWND) -> HRESULT =
                std::mem::transmute(vtbl_slot(fac, 9));

            let hwnd = 0x1234_5678usize as HWND;
            // Unknown bits and NULL hwnd with non-zero flags are rejected.
            assert_eq!(mwa(fac, hwnd, 0x8), DXGI_ERROR_INVALID_CALL);
            assert_eq!(mwa(fac, std::ptr::null_mut(), DXGI_MWA_NO_ALT_ENTER), DXGI_ERROR_INVALID_CALL);

            // Default allows Alt+Enter; NO_ALT_ENTER and NO_WINDOW_CHANGES block it.
            assert!(alt_enter_allowed(hwnd as usize));
            assert_eq!(mwa(fac, hwnd, DXGI_MWA_NO_ALT_ENTER), S_OK);
            assert_eq!(window_mwa_flags(hwnd as usize), DXGI_MWA_NO_ALT_ENTER);
            assert!(!alt_enter_allowed(hwnd as usize));

            let mut got_hwnd: HWND = std::ptr::null_mut();
            assert_eq!(gwa(fac, &mut got_hwnd), S_OK);
            assert_eq!(got_hwnd, hwnd);

            assert_eq!(mwa(fac, hwnd, DXGI_MWA_NO_WINDOW_CHANGES), S_OK);
            assert!(!alt_enter_allowed(hwnd as usize));

            // NO_PRINT_SCREEN alone does NOT disable Alt+Enter.
            assert_eq!(mwa(fac, hwnd, DXGI_MWA_NO_PRINT_SCREEN), S_OK);
            assert!(alt_enter_allowed(hwnd as usize));

            // NULL hwnd + 0 flags disassociates and clears flags.
            assert_eq!(mwa(fac, std::ptr::null_mut(), 0), S_OK);
            assert_eq!(gwa(fac, &mut got_hwnd), S_OK);
            assert!(got_hwnd.is_null());
            assert_eq!(window_mwa_flags(hwnd as usize), 0);
            assert!(alt_enter_allowed(hwnd as usize));

            // Re-associating a factory to a second HWND clears the previous HWND's flags.
            let hwnd2 = 0x1234_9999usize as HWND;
            assert_eq!(mwa(fac, hwnd, DXGI_MWA_NO_ALT_ENTER), S_OK);
            assert_eq!(window_mwa_flags(hwnd as usize), DXGI_MWA_NO_ALT_ENTER);
            assert_eq!(mwa(fac, hwnd2, DXGI_MWA_NO_WINDOW_CHANGES), S_OK);
            assert_eq!(window_mwa_flags(hwnd as usize), 0);
            assert!(alt_enter_allowed(hwnd as usize));
            assert_eq!(window_mwa_flags(hwnd2 as usize), DXGI_MWA_NO_WINDOW_CHANGES);

            // Releasing the owning factory clears its MWA flags on final release.
            com_release(fac);
            assert_eq!(window_mwa_flags(hwnd2 as usize), 0);
            assert!(alt_enter_allowed(hwnd2 as usize));

            // Releasing an older factory does NOT clobber a newer factory's association on the same HWND.
            let mut fac_a: *mut c_void = std::ptr::null_mut();
            let mut fac_b: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateDXGIFactory2(0, &IID_IDXGIFactory7, &mut fac_a), S_OK);
            assert_eq!(CreateDXGIFactory2(0, &IID_IDXGIFactory7, &mut fac_b), S_OK);
            assert_eq!(mwa(fac_a, hwnd, DXGI_MWA_NO_ALT_ENTER), S_OK);
            assert_eq!(mwa(fac_b, hwnd, DXGI_MWA_NO_WINDOW_CHANGES), S_OK);
            com_release(fac_a);
            assert_eq!(window_mwa_flags(hwnd as usize), DXGI_MWA_NO_WINDOW_CHANGES);
            com_release(fac_b);
            assert_eq!(window_mwa_flags(hwnd as usize), 0);
        }
    }
}
