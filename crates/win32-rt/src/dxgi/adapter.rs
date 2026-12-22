//! IDXGIAdapter4 and IDXGIOutput6.

use super::Factory;
use crate::d3d12::com::*;
use crate::d3d12::mtl;
use crate::types::*;
use std::ffi::c_void;
use std::sync::OnceLock;

pub const IID_IDXGIAdapter: Guid = guid("2411e7e1-12ac-4ccf-bd14-9798e8534dc0");
pub const IID_IDXGIAdapter1: Guid = guid("29038f61-3839-4626-91fd-086879011a05");
pub const IID_IDXGIAdapter2: Guid = guid("0aa1ae0a-fa0e-4b84-8644-e05ff8e5acb5");
pub const IID_IDXGIAdapter3: Guid = guid("645967a4-1392-4310-a798-8053ce3e93fd");
pub const IID_IDXGIAdapter4: Guid = guid("3c8d99d1-4fbf-4181-a82c-af66bf7bd24e");
pub const IID_IDXGIOutput: Guid = guid("ae02eedb-c735-4690-8d52-5a8dc20213aa");
pub const IID_IDXGIOutput1: Guid = guid("00cddea8-939b-4b83-a340-a685226666cc");
pub const IID_IDXGIOutput2: Guid = guid("595e39d1-2724-4663-99b1-da969de28364");
pub const IID_IDXGIOutput3: Guid = guid("8a6bb301-7e7e-41f4-a8e0-5b32f7f99b18");
pub const IID_IDXGIOutput4: Guid = guid("dc7dca35-2196-414d-9f53-617884032a60");
pub const IID_IDXGIOutput5: Guid = guid("80a07424-ab52-42eb-833c-0c42fd282d98");
pub const IID_IDXGIOutput6: Guid = guid("068346e8-aaec-4b84-add7-137f513f77a1");
pub const IID_IDXGIDevice: Guid = guid("54ec77fa-1377-44e6-8c32-88fd5f44c84c");
pub const IID_IDXGIDevice1: Guid = guid("77db970f-6276-48ba-ba28-070143b4392c");
pub const IID_ID3D10Device: Guid = guid("9b7e4c0f-342c-4106-a19f-4f2704f689f0");
pub const IID_ID3D11Device: Guid = guid("db6f6ddb-ac77-4e88-8253-819df9bbf140");

pub fn register_names() {
    for (g, n) in [
        (IID_IDXGIAdapter, "IDXGIAdapter"),
        (IID_IDXGIAdapter1, "IDXGIAdapter1"),
        (IID_IDXGIAdapter2, "IDXGIAdapter2"),
        (IID_IDXGIAdapter3, "IDXGIAdapter3"),
        (IID_IDXGIAdapter4, "IDXGIAdapter4"),
        (IID_IDXGIOutput, "IDXGIOutput"),
        (IID_IDXGIOutput1, "IDXGIOutput1"),
        (IID_IDXGIOutput2, "IDXGIOutput2"),
        (IID_IDXGIOutput3, "IDXGIOutput3"),
        (IID_IDXGIOutput4, "IDXGIOutput4"),
        (IID_IDXGIOutput5, "IDXGIOutput5"),
        (IID_IDXGIOutput6, "IDXGIOutput6"),
        (IID_IDXGIDevice, "IDXGIDevice"),
        (IID_IDXGIDevice1, "IDXGIDevice1"),
        (IID_ID3D10Device, "ID3D10Device"),
        (IID_ID3D11Device, "ID3D11Device"),
    ] {
        name_iid(g, n);
    }
}

pub const VENDOR_APPLE: u32 = 0x106B;
pub const VENDOR_NVIDIA: u32 = 0x10DE;
/// Non-zero Apple PCI subsystem vendor/device identifier (`SubSysId`).
pub const SUBSYS_APPLE: u32 = 0x106B_0001;
/// Non-zero PCI hardware revision (`Revision`).
pub const REVISION_APPLE: u32 = 1;
/// WDDM 3.2 Metal 4 user-mode driver version (`32.0.15.4000`).
pub const UMD_DRIVER_VERSION_STR: &str = "32.0.15.4000";
/// Driver date in Windows Display Class registry format (`MM-DD-YYYY`).
pub const UMD_DRIVER_DATE_STR: &str = "11-01-2026";
/// Packed 64-bit WDDM 3.2 UMD driver version (`32.0.15.4000`) for `CheckInterfaceSupport`.
pub const UMD_DRIVER_VERSION: u64 = (32u64 << 48) | (0u64 << 32) | (15u64 << 16) | 4000u64;
/// NVIDIA-compatible WDDM 3.2 UMD driver version (`572.16`, matching `nvapi64` and `slstub`)
/// used when `PORT_GPU_VENDOR=nvidia` is explicitly enabled.
pub const NVIDIA_UMD_DRIVER_VERSION_STR: &str = "32.0.15.7216";
/// Packed 64-bit form of [`NVIDIA_UMD_DRIVER_VERSION_STR`].
pub const NVIDIA_UMD_DRIVER_VERSION: u64 = (32u64 << 48) | (0u64 << 32) | (15u64 << 16) | 7216u64;

fn parse_nvidia_vendor_override(raw: Option<&str>) -> bool {
    raw.is_some_and(|v| v.trim().eq_ignore_ascii_case("nvidia"))
}

/// True when `PORT_GPU_VENDOR=nvidia` is explicitly set (opt-in for titles that
/// gate DLSS/DLSS-RR behind `VendorId == 0x10DE`).
pub fn nvidia_vendor_override() -> bool {
    let raw = std::env::var("PORT_GPU_VENDOR").ok();
    parse_nvidia_vendor_override(raw.as_deref())
}

/// Effective PCI vendor ID reported to the guest (`0x106B` Apple by default,
/// `0x10DE` NVIDIA when `PORT_GPU_VENDOR=nvidia`).
pub fn reported_vendor_id() -> u32 {
    if nvidia_vendor_override() { VENDOR_NVIDIA } else { VENDOR_APPLE }
}

/// Effective display adapter manufacturer string reported to the guest.
pub fn reported_vendor_name() -> &'static str {
    if nvidia_vendor_override() { "NVIDIA" } else { "Apple Inc." }
}

/// Effective packed WDDM 3.2 UMD driver version reported to the guest.
pub fn reported_driver_version() -> u64 {
    if nvidia_vendor_override() { NVIDIA_UMD_DRIVER_VERSION } else { UMD_DRIVER_VERSION }
}

/// Effective dotted WDDM 3.2 UMD driver version string reported to the guest.
pub fn reported_driver_version_str() -> &'static str {
    if nvidia_vendor_override() { NVIDIA_UMD_DRIVER_VERSION_STR } else { UMD_DRIVER_VERSION_STR }
}

/// `AdapterLuid` as the u64 `LUID` passed by value (LowPart | HighPart << 32).
pub fn adapter_luid() -> u64 {
    mtl::device().map(|d| d.registry_id).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// IDXGIAdapter4
// ---------------------------------------------------------------------------

pub struct Adapter {
    factory: *mut Obj<Factory>,
}
unsafe impl Send for Adapter {}
unsafe impl Sync for Adapter {}

impl Drop for Adapter {
    fn drop(&mut self) {
        unsafe { Obj::release(self.factory) };
    }
}

static ADAPTER_CLASS: OnceLock<Class> = OnceLock::new();

// Raw pointers passed to layered-device creation need allocation identity.
// A guest can copy an adapter vtable without owning an adapter.
static LIVE_ADAPTERS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<usize>>> =
    std::sync::LazyLock::new(Default::default);

pub(crate) fn retain_live_adapter(ptr: *mut c_void) -> bool {
    let live = LIVE_ADAPTERS.lock().unwrap();
    if !live.contains(&(ptr as usize)) {
        return false;
    }
    let adapter = unsafe { &*ptr.cast::<Obj<Adapter>>() };
    use std::sync::atomic::Ordering;
    adapter.vtbl == Adapter::class().vtbl && adapter.refs.fetch_update(
        Ordering::AcqRel, Ordering::Acquire, |n| if n == 0 { None } else { n.checked_add(1) }
    ).is_ok()
}

impl ComClass for Adapter {
    fn final_release(&self) {
        let address = self as *const Self as usize - std::mem::offset_of!(Obj<Self>, inner);
        LIVE_ADAPTERS.lock().unwrap().remove(&address);
    }

    fn class() -> &'static Class {
        class_once(&ADAPTER_CLASS, || {
            let mut s = dxgi_object_slots::<Adapter>();
            s.extend([
                slot!("GetParent" => adapter_get_parent),
                slot!("EnumOutputs" => enum_outputs),
                slot!("GetDesc" => get_desc),
                slot!("CheckInterfaceSupport" => check_interface_support),
                slot!("GetDesc1" => get_desc1),
                slot!("GetDesc2" => get_desc2),
                slot!("RegisterHardwareContentProtectionTeardownStatusEvent" => register_hcp_teardown_event),
                slot!("UnregisterHardwareContentProtectionTeardownStatus" => unregister_hcp_teardown_event),
                slot!("QueryVideoMemoryInfo" => query_video_memory_info),
                slot!("SetVideoMemoryReservation" => set_video_memory_reservation),
                slot!("RegisterVideoMemoryBudgetChangeNotificationEvent" => register_budget_event),
                slot!("UnregisterVideoMemoryBudgetChangeNotification" => unregister_budget_event),
                slot!("GetDesc3" => get_desc3),
            ]);
            Class {
                name: "IDXGIAdapter4",
                vtbl: build_vtable("IDXGIAdapter4", &s),
                iids: &[super::IID_IDXGIObject, IID_IDXGIAdapter, IID_IDXGIAdapter1, IID_IDXGIAdapter2, IID_IDXGIAdapter3, IID_IDXGIAdapter4],
            }
        })
    }
}

type PA = *mut Obj<Adapter>;

pub unsafe fn new_adapter(factory: *mut Obj<Factory>) -> PA {
    Obj::add_ref(factory);
    let adapter = Obj::new(Adapter { factory });
    LIVE_ADAPTERS.lock().unwrap().insert(adapter as usize);
    adapter
}

unsafe extern "win64" fn adapter_get_parent(this: PA, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    query_out_obj(Obj::get(this).factory, riid, out)
}

/// DXGI_ADAPTER_DESC3 layout (DESC/DESC1/DESC2 are prefixes of it).
#[repr(C)]
struct AdapterDesc3 {
    description: [u16; 128],
    vendor_id: u32,
    device_id: u32,
    sub_sys_id: u32,
    revision: u32,
    dedicated_video_memory: usize,
    dedicated_system_memory: usize,
    shared_system_memory: usize,
    luid: u64,
    flags: u32,
    graphics_preemption: u32,
    compute_preemption: u32,
}
const _: () = assert!(std::mem::size_of::<AdapterDesc3>() == 320);
const _: () = assert!(std::mem::offset_of!(AdapterDesc3, vendor_id) == 0x100);
const _: () = assert!(std::mem::offset_of!(AdapterDesc3, dedicated_video_memory) == 0x110);
const _: () = assert!(std::mem::offset_of!(AdapterDesc3, flags) == 304);

fn desc3() -> AdapterDesc3 {
    let d = mtl::device();
    let vram = d.map(|d| d.reported_vram()).unwrap_or(0);
    let mut desc = AdapterDesc3 {
        description: [0; 128],
        vendor_id: reported_vendor_id(),
        device_id: d.map(|d| d.pci_device_id()).unwrap_or(0),
        sub_sys_id: SUBSYS_APPLE,
        revision: REVISION_APPLE,
        dedicated_video_memory: vram as usize,
        dedicated_system_memory: 0,
        shared_system_memory: mtl::physical_memory().saturating_sub(vram) as usize,
        luid: adapter_luid(),
        flags: 0,
        // DXGI_GRAPHICS_PREEMPTION_PRIMITIVE_BOUNDARY / DXGI_COMPUTE_PREEMPTION_DISPATCH_BOUNDARY
        graphics_preemption: 1,
        compute_preemption: 1,
    };
    unsafe { write_wstr(desc.description.as_mut_ptr(), 128, d.map(|d| d.name.as_str()).unwrap_or("Metal")) };
    desc
}

unsafe fn write_desc(out: *mut c_void, len: usize) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let d = desc3();
    std::ptr::copy_nonoverlapping(&d as *const AdapterDesc3 as *const u8, out as *mut u8, len);
    S_OK
}

unsafe extern "win64" fn get_desc(_this: PA, out: *mut c_void) -> HRESULT {
    write_desc(out, 304)
}
unsafe extern "win64" fn get_desc1(_this: PA, out: *mut c_void) -> HRESULT {
    write_desc(out, 312)
}
unsafe extern "win64" fn get_desc2(_this: PA, out: *mut c_void) -> HRESULT {
    write_desc(out, 320)
}
unsafe extern "win64" fn get_desc3(_this: PA, out: *mut c_void) -> HRESULT {
    write_desc(out, 320)
}

/// Shared `IDXGIAdapter::CheckInterfaceSupport` implementation used by both the
/// D3D12/DXGI adapter and the D3D11 DXGI adapter wrapper.
pub unsafe fn check_interface_support_impl(iid: *const Guid, umd: *mut i64) -> HRESULT {
    let Some(g) = Guid::read(iid) else {
        if !umd.is_null() {
            std::ptr::write_unaligned(umd, 0);
        }
        return E_INVALIDARG;
    };
    if matches!(
        g,
        IID_IDXGIDevice | IID_IDXGIDevice1 | IID_ID3D10Device | IID_ID3D11Device
    ) {
        let drv = reported_driver_version();
        let drv_str = reported_driver_version_str();
        if !umd.is_null() {
            std::ptr::write_unaligned(umd, drv as i64);
        }
        log::debug!(
            target: "d3d",
            "IDXGIAdapter::CheckInterfaceSupport({g:?}) -> S_OK ({drv_str})"
        );
        return S_OK;
    }
    if !umd.is_null() {
        std::ptr::write_unaligned(umd, 0);
    }
    log::debug!(target: "d3d", "IDXGIAdapter::CheckInterfaceSupport({g:?}) -> DXGI_ERROR_UNSUPPORTED");
    DXGI_ERROR_UNSUPPORTED
}

/// Query user-mode driver version for DXGI / D3D10 / D3D11 device interfaces.
unsafe extern "win64" fn check_interface_support(_this: PA, iid: *const Guid, umd: *mut i64) -> HRESULT {
    check_interface_support_impl(iid, umd)
}

static BUDGET_EVENTS: std::sync::Mutex<Vec<(u32, std::sync::Arc<crate::handles::Event>)>> =
    std::sync::Mutex::new(Vec::new());
static NEXT_BUDGET_COOKIE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

unsafe extern "win64" fn register_budget_event(_this: PA, ev: HANDLE, cookie: *mut u32) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    let Some(event) = crate::handles::get_as::<crate::handles::Event>(ev) else {
        return E_INVALIDARG;
    };
    let id = NEXT_BUDGET_COOKIE.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    BUDGET_EVENTS.lock().unwrap().push((id, event));
    std::ptr::write_unaligned(cookie, id);
    log::debug!(target: "d3d", "IDXGIAdapter3::RegisterVideoMemoryBudgetChangeNotificationEvent -> cookie {id}");
    S_OK
}

unsafe extern "win64" fn unregister_budget_event(_this: PA, cookie: u32) {
    BUDGET_EVENTS.lock().unwrap().retain(|&(id, _)| id != cookie);
}

/// Signal all registered `IDXGIAdapter3::RegisterVideoMemoryBudgetChangeNotificationEvent`
/// wait handles (called when iOS memory pressure rises or a memory warning arrives).
pub fn notify_video_memory_budget_change() {
    let events: Vec<std::sync::Arc<crate::handles::Event>> = BUDGET_EVENTS
        .lock()
        .unwrap()
        .iter()
        .map(|(_, e)| e.clone())
        .collect();
    for ev in events {
        ev.set();
    }
}

static HCP_TEARDOWN_EVENTS: std::sync::Mutex<Vec<(u32, std::sync::Arc<crate::handles::Event>)>> =
    std::sync::Mutex::new(Vec::new());
static NEXT_HCP_COOKIE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

unsafe extern "win64" fn register_hcp_teardown_event(_this: PA, ev: HANDLE, cookie: *mut u32) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    let Some(event) = crate::handles::get_as::<crate::handles::Event>(ev) else {
        return E_INVALIDARG;
    };
    let id = NEXT_HCP_COOKIE.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    HCP_TEARDOWN_EVENTS.lock().unwrap().push((id, event));
    std::ptr::write_unaligned(cookie, id);
    log::debug!(target: "d3d", "IDXGIAdapter3::RegisterHardwareContentProtectionTeardownStatusEvent -> cookie {id}");
    S_OK
}

unsafe extern "win64" fn unregister_hcp_teardown_event(_this: PA, cookie: u32) {
    HCP_TEARDOWN_EVENTS.lock().unwrap().retain(|&(id, _)| id != cookie);
}

/// Signal all registered `IDXGIAdapter3::RegisterHardwareContentProtectionTeardownStatusEvent`
/// wait handles when a protected-content session tears down.
pub fn notify_hcp_teardown() {
    let events: Vec<std::sync::Arc<crate::handles::Event>> = HCP_TEARDOWN_EVENTS
        .lock()
        .unwrap()
        .iter()
        .map(|(_, e)| e.clone())
        .collect();
    for ev in events {
        ev.set();
    }
}

#[repr(C)]
struct VideoMemoryInfo {
    budget: u64,
    current_usage: u64,
    available_for_reservation: u64,
    current_reservation: u64,
}

// One UMA adapter and one guest process. Both IDXGIAdapter3 and KMT
// describe this same minimum-working-set hint in bytes. It does not
// allocate physical memory or change the host's memory pressure policy.
static LOCAL_RESERVATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn video_memory_reservation() -> u64 {
    LOCAL_RESERVATION.load(std::sync::atomic::Ordering::Acquire)
}

pub(crate) fn change_video_memory_reservation(node: u32, group: u32, bytes: u64) -> bool {
    if node != 0 || group > 1 {
        return false;
    }
    if group == 1 {
        return bytes == 0;
    }
    if bytes != 0 && bytes > mtl::dynamic_vram_budget().0 / 2 {
        return false;
    }
    LOCAL_RESERVATION.store(bytes, std::sync::atomic::Ordering::Release);
    true
}

unsafe extern "win64" fn query_video_memory_info(_this: PA, node: u32, group: u32, out: *mut VideoMemoryInfo) -> HRESULT {
    if out.is_null() || node != 0 {
        return E_INVALIDARG;
    }
    let (budget, current_usage) = mtl::dynamic_vram_budget();
    let info = match group {
        // DXGI_MEMORY_SEGMENT_GROUP_LOCAL: everything lives here (unified memory).
        0 => VideoMemoryInfo {
            budget,
            current_usage,
            available_for_reservation: budget / 2,
            current_reservation: video_memory_reservation(),
        },
        // NON_LOCAL: Windows reports a sysmem segment for UMA parts; we do not
        // allocate anything there.
        1 => VideoMemoryInfo { budget: 0, current_usage: 0, available_for_reservation: 0, current_reservation: 0 },
        _ => return E_INVALIDARG,
    };
    std::ptr::write_unaligned(out, info);
    S_OK
}

unsafe extern "win64" fn set_video_memory_reservation(_this: PA, node: u32, group: u32, bytes: u64) -> HRESULT {
    if change_video_memory_reservation(node, group, bytes) { S_OK } else { E_INVALIDARG }
}

/// Pure-integer leaf `IDXGIAdapter` / `IDXGIOutput` COM methods (`<= 8` integer args,
/// no XMM args, never re-enter guest code) eligible for `DF_PLAIN`.
pub(crate) fn plain_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        let mut v = vec![
            adapter_get_parent as *const () as usize,
            get_desc as *const () as usize,
            get_desc1 as *const () as usize,
            get_desc2 as *const () as usize,
            get_desc3 as *const () as usize,
            check_interface_support as *const () as usize,
            query_video_memory_info as *const () as usize,
            set_video_memory_reservation as *const () as usize,
            register_budget_event as *const () as usize,
            unregister_budget_event as *const () as usize,
            register_hcp_teardown_event as *const () as usize,
            unregister_hcp_teardown_event as *const () as usize,
            enum_outputs as *const () as usize,
            output_get_parent as *const () as usize,
        ];
        v.extend_from_slice(&iunknown_leaf_fns::<Adapter>());
        v.extend_from_slice(&iunknown_leaf_fns::<Output>());
        v.into_boxed_slice()
    })
}

unsafe extern "win64" fn enum_outputs(this: PA, i: u32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let ms = crate::macos::display::monitors();
    // Primary first, like Windows.
    let mut order: Vec<usize> = (0..ms.len()).collect();
    order.sort_by_key(|&k| !ms[k].primary);
    let Some(&k) = order.get(i as usize) else { return DXGI_ERROR_NOT_FOUND };
    Obj::add_ref(this);
    std::ptr::write_unaligned(
        out,
        Obj::new(Output {
            adapter: this,
            monitor_id: ms[k].id,
            owner_id: next_output_owner_id(),
        }) as *mut c_void,
    );
    S_OK
}

pub unsafe fn primary_output(factory: *mut Obj<Factory>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    let a = new_adapter(factory);
    let hr = enum_outputs(a, 0, out);
    Obj::release(a);
    hr
}

/// Return the `IDXGIOutput` containing `hwnd` (or the primary output when `hwnd == 0`).
pub unsafe fn output_for_hwnd(factory: *mut Obj<Factory>, hwnd: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let idx = if hwnd != 0 {
        let ms = crate::macos::display::monitors();
        let mut order: Vec<usize> = (0..ms.len()).collect();
        order.sort_by_key(|&k| !ms[k].primary);
        let r = crate::user32::monitor::monitor_rect_for_window(hwnd);
        order.iter().position(|&k| ms[k].rect == r).unwrap_or(0) as u32
    } else {
        0
    };
    let a = new_adapter(factory);
    let hr = enum_outputs(a, idx, out);
    Obj::release(a);
    hr
}

/// If `p` is one of our `IDXGIOutput` COM objects, return its monitor snapshot.
pub(crate) unsafe fn output_monitor(p: *mut c_void) -> Option<crate::macos::display::Monitor> {
    let o = Obj::<Output>::from_iface(p)?;
    Some(monitor(Obj::get(o)))
}

/// If `p` is one of our `IDXGIOutput` COM objects, return its monitor rect in Win32 pixels.
pub unsafe fn output_monitor_rect(p: *mut c_void) -> Option<crate::user32::RECT> {
    output_monitor(p).map(|m| m.rect)
}

/// Return the monitor currently containing `hwnd` (or the primary monitor when `hwnd == 0`).
pub(crate) fn monitor_for_hwnd(hwnd: usize) -> crate::macos::display::Monitor {
    let ms = crate::macos::display::monitors();
    if hwnd != 0 {
        let r = crate::user32::monitor::monitor_rect_for_window(hwnd);
        if let Some(m) = ms.iter().find(|m| m.rect == r) {
            return m.clone();
        }
    }
    ms.iter().find(|m| m.primary).cloned().unwrap_or_else(|| ms[0].clone())
}

// ---------------------------------------------------------------------------
// IDXGIOutput6
// ---------------------------------------------------------------------------

pub struct Output {
    adapter: PA,
    monitor_id: u32,
    owner_id: u64,
}
unsafe impl Send for Output {}
unsafe impl Sync for Output {}

impl Drop for Output {
    fn drop(&mut self) {
        release_monitor_ownership(self.monitor_id, self.owner_id);
        unsafe { Obj::release(self.adapter) };
    }
}

static OUTPUT_CLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for Output {
    fn class() -> &'static Class {
        class_once(&OUTPUT_CLASS, || {
            let mut s = dxgi_object_slots::<Output>();
            s.extend([
                slot!("GetParent" => output_get_parent),
                slot!("GetDesc" => output_get_desc),
                slot!("GetDisplayModeList" => get_display_mode_list),
                slot!("FindClosestMatchingMode" => find_closest_matching_mode),
                slot!("WaitForVBlank" => wait_for_vblank),
                slot!("TakeOwnership" => take_ownership),
                slot!("ReleaseOwnership" => release_ownership),
                slot!("GetGammaControlCapabilities"),
                slot!("SetGammaControl"),
                slot!("GetGammaControl"),
                slot!("SetDisplaySurface"),
                slot!("GetDisplaySurfaceData"),
                slot!("GetFrameStatistics" => output_get_frame_statistics),
                slot!("GetDisplayModeList1" => get_display_mode_list1),
                slot!("FindClosestMatchingMode1" => find_closest_matching_mode1),
                slot!("GetDisplaySurfaceData1"),
                slot!("DuplicateOutput"),
                slot!("SupportsOverlays" => supports_overlays),
                slot!("CheckOverlaySupport" => check_overlay_support),
                slot!("CheckOverlayColorSpaceSupport" => check_overlay_color_space_support),
                slot!("DuplicateOutput1"),
                slot!("GetDesc1" => output_get_desc1),
                slot!("CheckHardwareCompositionSupport" => check_hardware_composition_support),
            ]);
            Class {
                name: "IDXGIOutput6",
                vtbl: build_vtable("IDXGIOutput6", &s),
                iids: &[
                    super::IID_IDXGIObject,
                    IID_IDXGIOutput,
                    IID_IDXGIOutput1,
                    IID_IDXGIOutput2,
                    IID_IDXGIOutput3,
                    IID_IDXGIOutput4,
                    IID_IDXGIOutput5,
                    IID_IDXGIOutput6,
                ],
            }
        })
    }
}

type PO = *mut Obj<Output>;

fn monitor(o: &Output) -> crate::macos::display::Monitor {
    let ms = crate::macos::display::monitors();
    ms.iter().find(|m| m.id == o.monitor_id).cloned().unwrap_or_else(|| ms[0].clone())
}

unsafe extern "win64" fn output_get_parent(this: PO, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    query_out_obj(Obj::get(this).adapter, riid, out)
}

#[repr(C)]
struct OutputDesc1 {
    device_name: [u16; 32],
    desktop: crate::user32::RECT,
    attached: BOOL,
    rotation: u32,
    monitor: usize,
    bits_per_color: u32,
    color_space: u32,
    red: [f32; 2],
    green: [f32; 2],
    blue: [f32; 2],
    white: [f32; 2],
    min_lum: f32,
    max_lum: f32,
    max_full_frame_lum: f32,
}
const _: () = assert!(std::mem::offset_of!(OutputDesc1, monitor) == 88);
const _: () = assert!(std::mem::size_of::<OutputDesc1>() == 152);

fn output_desc1(o: &Output) -> OutputDesc1 {
    let m = monitor(o);
    let mut d = OutputDesc1 {
        device_name: [0; 32],
        desktop: m.rect,
        attached: TRUE,
        rotation: 1, // DXGI_MODE_ROTATION_IDENTITY
        monitor: crate::user32::monitor::hmonitor_for_id(m.id),
        bits_per_color: 8,
        // DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709: we present SDR sRGB.
        color_space: 0,
        red: [0.64, 0.33],
        green: [0.30, 0.60],
        blue: [0.15, 0.06],
        white: [0.3127, 0.3290],
        min_lum: 0.5,
        max_lum: 270.0,
        max_full_frame_lum: 270.0,
    };
    let idx = crate::macos::display::monitors().iter().position(|x| x.id == m.id).unwrap_or(0) + 1;
    unsafe { write_wstr(d.device_name.as_mut_ptr(), 32, &format!("\\\\.\\DISPLAY{idx}")) };
    d
}

unsafe extern "win64" fn output_get_desc(this: PO, out: *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let d = output_desc1(Obj::get(this));
    std::ptr::copy_nonoverlapping(&d as *const OutputDesc1 as *const u8, out as *mut u8, 96);
    S_OK
}

unsafe extern "win64" fn output_get_desc1(this: PO, out: *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let d = output_desc1(Obj::get(this));
    std::ptr::copy_nonoverlapping(&d as *const OutputDesc1 as *const u8, out as *mut u8, 152);
    S_OK
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct ModeDesc {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) refresh_num: u32,
    pub(crate) refresh_den: u32,
    pub(crate) format: u32,
    pub(crate) scanline_ordering: u32,
    pub(crate) scaling: u32,
}
const _: () = assert!(std::mem::size_of::<ModeDesc>() == 28);

/// Formats we can scan out (CAMetalLayer pixel formats).
pub(crate) fn mode_format_supported(f: u32) -> bool {
    // R8G8B8A8_UNORM(_SRGB), B8G8R8A8_UNORM(_SRGB), R10G10B10A2_UNORM, R16G16B16A16_FLOAT
    matches!(f, 28 | 29 | 87 | 91 | 24 | 10)
}

/// The modes of a monitor, sourced from `Monitor::effective_modes` (real
/// CoreGraphics modes + fitting desktop/ultrawide sizes at real refresh rates,
/// or locked single-surface resolution on iOS / `PORT_LOCK_DISPLAY_MODE=1`).
fn modes(o: &Output, format: u32) -> Vec<ModeDesc> {
    let m = monitor(o);
    m.effective_modes(crate::macos::single_surface_mode())
        .into_iter()
        .map(|dm| ModeDesc {
            width: dm.width,
            height: dm.height,
            refresh_num: dm.refresh_num,
            refresh_den: dm.refresh_den,
            format,
            scanline_ordering: 1, // DXGI_MODE_SCANLINE_ORDER_PROGRESSIVE
            scaling: 0,           // DXGI_MODE_SCALING_UNSPECIFIED
        })
        .collect()
}

unsafe fn mode_list(this: PO, format: u32, count: *mut u32, out: *mut u8, stride: usize) -> HRESULT {
    if count.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    if !mode_format_supported(format) {
        std::ptr::write_unaligned(count, 0);
        return S_OK;
    }
    let v = modes(Obj::get(this), format);
    if out.is_null() {
        std::ptr::write_unaligned(count, v.len() as u32);
        return S_OK;
    }
    let cap = std::ptr::read_unaligned(count) as usize;
    let n = cap.min(v.len());
    for (i, m) in v.iter().take(n).enumerate() {
        std::ptr::write_bytes(out.add(i * stride), 0, stride);
        std::ptr::copy_nonoverlapping(m as *const ModeDesc as *const u8, out.add(i * stride), 28);
    }
    std::ptr::write_unaligned(count, n as u32);
    if n < v.len() {
        DXGI_ERROR_MORE_DATA
    } else {
        S_OK
    }
}

unsafe extern "win64" fn get_display_mode_list(this: PO, format: u32, _flags: u32, count: *mut u32, out: *mut u8) -> HRESULT {
    mode_list(this, format, count, out, 28)
}

unsafe extern "win64" fn get_display_mode_list1(this: PO, format: u32, _flags: u32, count: *mut u32, out: *mut u8) -> HRESULT {
    mode_list(this, format, count, out, 32)
}

/// Pure DXGI closest-mode matching per Microsoft Learn `IDXGIOutput::FindClosestMatchingMode`:
/// 1. Resolution distance (exact `(width, height)` wins; 0/0 selects native; single-zero preserves native aspect).
/// 2. Refresh rate (unspecified `0/x` or `x/0` picks the **highest** real refresh rate; specified picks closest Hz).
/// 3. Scanline ordering & scaling when specified (non-zero).
pub(crate) fn find_closest_mode(
    candidates: &[ModeDesc],
    want: ModeDesc,
    native_w: u32,
    native_h: u32,
) -> Option<ModeDesc> {
    if candidates.is_empty() {
        return None;
    }
    let want_hz = if want.refresh_num > 0 && want.refresh_den > 0 {
        Some(want.refresh_num as f64 / want.refresh_den as f64)
    } else {
        None
    };
    let res_key = |m: &ModeDesc| -> (i64, i64) {
        match (want.width, want.height) {
            (0, 0) => {
                let is_native = i64::from(!(m.width == native_w && m.height == native_h));
                let dist = (m.width as i64 - native_w as i64).abs()
                    + (m.height as i64 - native_h as i64).abs();
                (is_native, dist)
            }
            (0, h) => {
                let target_w = (h as f64 * native_w.max(1) as f64 / native_h.max(1) as f64).round() as i64;
                ((m.height as i64 - h as i64).abs(), (m.width as i64 - target_w).abs())
            }
            (w, 0) => {
                let target_h = (w as f64 * native_h.max(1) as f64 / native_w.max(1) as f64).round() as i64;
                ((m.width as i64 - w as i64).abs(), (m.height as i64 - target_h).abs())
            }
            (w, h) => {
                let dist = (m.width as i64 - w as i64).abs() + (m.height as i64 - h as i64).abs();
                let aspect_err = ((m.width as i64 * h as i64) - (w as i64 * m.height as i64)).abs();
                (dist, aspect_err)
            }
        }
    };
    let mode_hz = |m: &ModeDesc| -> f64 {
        if m.refresh_den == 0 {
            m.refresh_num as f64
        } else {
            m.refresh_num as f64 / m.refresh_den as f64
        }
    };
    candidates
        .iter()
        .min_by(|a, b| {
            res_key(a)
                .cmp(&res_key(b))
                .then_with(|| match want_hz {
                    Some(target) => (mode_hz(a) - target)
                        .abs()
                        .total_cmp(&(mode_hz(b) - target).abs()),
                    // Unspecified refresh rate: DXGI selects the highest refresh rate for the chosen resolution.
                    None => mode_hz(b).total_cmp(&mode_hz(a)),
                })
                .then_with(|| {
                    let sa = u8::from(want.scanline_ordering != 0 && a.scanline_ordering != want.scanline_ordering);
                    let sb = u8::from(want.scanline_ordering != 0 && b.scanline_ordering != want.scanline_ordering);
                    sa.cmp(&sb)
                })
                .then_with(|| {
                    let ca = u8::from(want.scaling != 0 && a.scaling != want.scaling);
                    let cb = u8::from(want.scaling != 0 && b.scaling != want.scaling);
                    ca.cmp(&cb)
                })
        })
        .copied()
}

unsafe fn closest(
    this: PO,
    want: *const ModeDesc,
    out: *mut u8,
    dev: *mut c_void,
    stride: usize,
) -> HRESULT {
    if want.is_null() || out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    let w = std::ptr::read_unaligned(want);
    if w.format == 0 && dev.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    if (w.width == 0) != (w.height == 0) {
        return DXGI_ERROR_INVALID_CALL;
    }
    std::ptr::write_bytes(out, 0, stride);
    let fmt = if w.format == 0 { 28 } else { w.format };
    if !mode_format_supported(fmt) {
        return DXGI_ERROR_NOT_FOUND;
    }
    let o = Obj::get(this);
    let mon = monitor(o);
    let v = modes(o, fmt);
    let Some(best) = find_closest_mode(&v, w, mon.rect.width().max(1) as u32, mon.rect.height().max(1) as u32) else {
        return DXGI_ERROR_NOT_FOUND;
    };
    std::ptr::copy_nonoverlapping(&best as *const ModeDesc as *const u8, out, 28);
    S_OK
}

unsafe extern "win64" fn find_closest_matching_mode(this: PO, want: *const ModeDesc, out: *mut u8, dev: *mut c_void) -> HRESULT {
    closest(this, want, out, dev, 28)
}

unsafe extern "win64" fn find_closest_matching_mode1(this: PO, want: *const ModeDesc, out: *mut u8, dev: *mut c_void) -> HRESULT {
    closest(this, want, out, dev, 32)
}

const DXGI_ERROR_NOT_CURRENTLY_AVAILABLE: HRESULT = 0x887A_0022u32 as i32;

fn next_output_owner_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Serialize IDXGIOutput::TakeOwnership with KMT source ownership. A KMT
/// device is an integer token in a separate namespace from COM pointers.
#[derive(Default)]
struct OutputOwners {
    dxgi: std::collections::HashMap<u32, Vec<(u64, usize, bool)>>,
    kmt: std::collections::HashMap<u32, (u32, u32)>, // monitor -> (device, owner type)
}

fn output_owners() -> &'static std::sync::Mutex<OutputOwners> {
    static OWNERS: OnceLock<std::sync::Mutex<OutputOwners>> = OnceLock::new();
    OWNERS.get_or_init(Default::default)
}

/// Apply a validated, duplicate-free list atomically. Owner transitions
/// follow the single- and two-device cases in Wine 12.0-rc2
/// dlls/win32u/tests/d3dkmt.c (Henri Verbeet, Zhiyi Zhang, Rémi Bernon,
/// LGPL-2.1-or-later). An emulated owner excludes other devices without
/// occluding the guest compositor. An empty list releases every source.
pub(crate) fn update_kmt_owners(device: u32, updates: &[(u32, u32)]) -> Result<(), NTSTATUS> {
    const INVALID: NTSTATUS = 0xc000_000du32 as i32;
    const BUSY: NTSTATUS = 0xc01e_0342u32 as i32;
    let mut map = output_owners().lock().unwrap_or_else(|e| e.into_inner());
    if updates.is_empty() {
        map.kmt.retain(|_, (owner, _)| *owner != device);
        return Ok(());
    }
    for &(monitor, mode) in updates {
        if !matches!(mode, 0 | 1 | 2 | 4) {
            return Err(INVALID);
        }
        if let Some(&(owner, current)) = map.kmt.get(&monitor) {
            if owner == device && matches!((current, mode), (2, 1 | 4) | (4, 2)) {
                return Err(INVALID);
            }
            if owner != device && mode != 0 {
                return Err(BUSY);
            }
        }
        if mode == 1 || (mode != 0 && map.dxgi.contains_key(&monitor)) {
            return Err(BUSY);
        }
    }
    map.kmt.try_reserve(updates.len()).map_err(|_| 0xc000_0017u32 as i32)?;
    for &(monitor, mode) in updates {
        if mode != 0 {
            map.kmt.insert(monitor, (device, mode));
        } else if map.kmt.get(&monitor).is_some_and(|&(owner, _)| owner == device) {
            map.kmt.remove(&monitor);
        }
    }
    Ok(())
}

/// Read the same guest ownership state used by IDXGIOutput::TakeOwnership.
/// KMT callers receive the ownership bit, never an owner's device pointer.
pub(crate) fn monitor_exclusively_owned(monitor_id: u32) -> bool {
    let map = output_owners().lock().unwrap_or_else(|e| e.into_inner());
    map.kmt.get(&monitor_id).is_some_and(|&(_, mode)| mode == 2) || map.dxgi
        .get(&monitor_id)
        .is_some_and(|entries| entries.iter().any(|&(_, _, exclusive)| exclusive))
}

pub(crate) fn kmt_exclusive_owner(monitor_id: u32, device: u32) -> bool {
    let map = output_owners().lock().unwrap_or_else(|e| e.into_inner());
    map.kmt.get(&monitor_id) == Some(&(device, 2))
}

pub(crate) fn vidpn_owner_type(monitor_id: u32) -> u32 {
    let map = output_owners().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, mode)) = map.kmt.get(&monitor_id) {
        return mode;
    }
    match map.dxgi.get(&monitor_id) {
        Some(entries) if entries.iter().any(|&(_, _, exclusive)| exclusive) => 2,
        Some(entries) if !entries.is_empty() => 1,
        _ => 0,
    }
}

fn release_monitor_ownership(monitor_id: u32, owner_id: u64) {
    if let Ok(mut map) = output_owners().lock() {
        if let Some(entries) = map.dxgi.get_mut(&monitor_id) {
            entries.retain(|&(oid, _, _)| oid != owner_id);
            if entries.is_empty() {
                map.dxgi.remove(&monitor_id);
            }
        }
    }
}

/// Hardware VBlank synchronization via CoreVideo `CVDisplayLink` on macOS, with
/// monotonic refresh-phase pacing when no physical display is attached (headless/CI/iOS).
pub(crate) mod vblank {
    #[cfg(target_os = "macos")]
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    #[cfg(target_os = "macos")]
    use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
    use std::time::Duration;

    fn pace_monotonic(hz: u32) {
        let period_ns = (1_000_000_000u64 / hz.max(1) as u64).max(1_000_000);
        let now_ns = crate::kernel32::time::interrupt_time_100ns().saturating_mul(100);
        let rem_ns = period_ns - (now_ns % period_ns);
        std::thread::sleep(Duration::from_nanos(rem_ns));
    }

    #[cfg(target_os = "macos")]
    mod mac {
        use super::*;
        use std::collections::HashMap;
        use std::ffi::c_void;

        #[link(name = "CoreVideo", kind = "framework")]
        extern "C" {
            fn CVDisplayLinkCreateWithCGDisplay(
                display_id: u32,
                display_link_out: *mut *mut c_void,
            ) -> i32;
            fn CVDisplayLinkSetOutputCallback(
                display_link: *mut c_void,
                callback: unsafe extern "C" fn(
                    *mut c_void,
                    *const c_void,
                    *const c_void,
                    u64,
                    *mut u64,
                    *mut c_void,
                ) -> i32,
                user_info: *mut c_void,
            ) -> i32;
            fn CVDisplayLinkStart(display_link: *mut c_void) -> i32;
            fn CVDisplayLinkRelease(display_link: *mut c_void);
        }

        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGMainDisplayID() -> u32;
        }

        struct VBlankState {
            gen: AtomicU64,
            waiters: AtomicUsize,
            consecutive_timeouts: std::sync::atomic::AtomicU32,
            mu: Mutex<u64>,
            cv: Condvar,
        }

        struct DisplayLinkEntry {
            _link: usize,
            state: Arc<VBlankState>,
        }

        unsafe extern "C" fn display_link_cb(
            _link: *mut c_void,
            _in_now: *const c_void,
            _in_output_time: *const c_void,
            _flags_in: u64,
            _flags_out: *mut u64,
            ctx: *mut c_void,
        ) -> i32 {
            let st = &*(ctx as *const VBlankState);
            st.consecutive_timeouts.store(0, Ordering::Relaxed);
            let next = st.gen.fetch_add(1, Ordering::Release) + 1;
            if st.waiters.load(Ordering::Acquire) > 0 {
                if let Ok(mut g) = st.mu.lock() {
                    *g = next;
                    st.cv.notify_all();
                }
            }
            0 // kCVReturnSuccess
        }

        fn link_for_display(display_id: u32) -> Option<Arc<VBlankState>> {
            static LINKS: OnceLock<RwLock<HashMap<u32, Option<DisplayLinkEntry>>>> = OnceLock::new();
            let cache = LINKS.get_or_init(|| RwLock::new(HashMap::new()));
            let cg_id = if display_id > 1 {
                display_id
            } else {
                unsafe { CGMainDisplayID() }
            };
            if cg_id == 0 {
                return None;
            }
            if let Some(entry) = cache.read().unwrap().get(&cg_id) {
                return entry.as_ref().map(|e| e.state.clone());
            }
            let mut map = cache.write().unwrap();
            if let Some(entry) = map.get(&cg_id) {
                return entry.as_ref().map(|e| e.state.clone());
            }

            let mut link: *mut c_void = std::ptr::null_mut();
            let mut rc = unsafe { CVDisplayLinkCreateWithCGDisplay(cg_id, &mut link) };
            if rc != 0 || link.is_null() {
                let main_id = unsafe { CGMainDisplayID() };
                if main_id != 0 && main_id != cg_id {
                    rc = unsafe { CVDisplayLinkCreateWithCGDisplay(main_id, &mut link) };
                }
            }
            if rc != 0 || link.is_null() {
                map.insert(cg_id, None);
                return None;
            }

            let state = Arc::new(VBlankState {
                gen: AtomicU64::new(0),
                waiters: AtomicUsize::new(0),
                consecutive_timeouts: std::sync::atomic::AtomicU32::new(0),
                mu: Mutex::new(0),
                cv: Condvar::new(),
            });
            // Keep a process-lifetime Arc clone for the CoreVideo callback pointer.
            let raw_ctx = Arc::into_raw(state.clone()) as *mut c_void;
            let cb_rc = unsafe { CVDisplayLinkSetOutputCallback(link, display_link_cb, raw_ctx) };
            let start_rc = if cb_rc == 0 { unsafe { CVDisplayLinkStart(link) } } else { cb_rc };
            if start_rc != 0 {
                unsafe {
                    CVDisplayLinkRelease(link);
                    drop(Arc::from_raw(raw_ctx as *const VBlankState));
                }
                map.insert(cg_id, None);
                return None;
            }
            map.insert(cg_id, Some(DisplayLinkEntry { _link: link as usize, state: state.clone() }));
            Some(state)
        }

        pub fn wait(display_id: u32, fallback_hz: u32) -> bool {
            let Some(st) = link_for_display(display_id) else {
                pace_monotonic(fallback_hz);
                return false;
            };
            // If the display link stopped ticking (e.g. headless/asleep panel), fall back
            // to monotonic refresh-phase pacing instead of stalling on repeated timeouts.
            if st.consecutive_timeouts.load(Ordering::Relaxed) >= 2 {
                pace_monotonic(fallback_hz);
                return false;
            }
            st.waiters.fetch_add(1, Ordering::AcqRel);
            let start = st.gen.load(Ordering::Acquire);
            let mut guard = st.mu.lock().unwrap();
            // Ensure guard reflects at least `start` before waiting.
            if *guard < start {
                *guard = start;
            }
            let max_wait = Duration::from_micros(
                (2_500_000u64 / fallback_hz.max(1) as u64).clamp(25_000, 100_000),
            );
            let (guard, timeout) = st
                .cv
                .wait_timeout_while(guard, max_wait, |g| *g <= start)
                .unwrap_or_else(|e| e.into_inner());
            let ticked = *guard > start && !timeout.timed_out();
            drop(guard);
            st.waiters.fetch_sub(1, Ordering::AcqRel);
            if !ticked {
                st.consecutive_timeouts.fetch_add(1, Ordering::Relaxed);
            }
            ticked
        }
    }

    pub fn wait(display_id: u32, fallback_hz: u32) -> bool {
        // A headless output is not the host's CGMainDisplayID. Wait for
        // its own mode's next refresh, just as the KMT scanline query does.
        if let Some((_, phase, period)) = crate::user32::monitor::headless_raster(display_id) {
            std::thread::sleep(Duration::from_nanos((period - phase) * 100));
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            mac::wait(display_id, fallback_hz)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = display_id;
            pace_monotonic(fallback_hz);
            false
        }
    }
}

unsafe extern "win64" fn wait_for_vblank(this: PO) -> HRESULT {
    let m = monitor(Obj::get(this));
    let hz = m.refresh_hz.max(1);
    let _hw_vsync = vblank::wait(m.id, hz);
    S_OK
}

unsafe extern "win64" fn take_ownership(this: PO, dev: *mut c_void, excl: BOOL) -> HRESULT {
    if dev.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    let out = Obj::get(this);
    let dev_key = dev as usize;
    let exclusive = excl != 0;
    let mut map = output_owners().lock().unwrap();
    if map.kmt.contains_key(&out.monitor_id) || map.dxgi.get(&out.monitor_id).is_some_and(|entries| {
        entries.iter().any(|&(oid, owner_dev, owner_excl)| {
            oid != out.owner_id && owner_dev != dev_key && (owner_excl || exclusive)
        })
    }) {
        return DXGI_ERROR_NOT_CURRENTLY_AVAILABLE;
    }
    let entries = map.dxgi.entry(out.monitor_id).or_default();
    if let Some(existing) = entries.iter_mut().find(|(oid, _, _)| *oid == out.owner_id) {
        *existing = (out.owner_id, dev_key, exclusive);
    } else {
        entries.push((out.owner_id, dev_key, exclusive));
    }
    drop(map);
    if exclusive {
        crate::misc::win32u::kmt::dupl384::teardown_monitor(out.monitor_id);
    }
    S_OK
}

unsafe extern "win64" fn release_ownership(this: PO) {
    let out = Obj::get(this);
    release_monitor_ownership(out.monitor_id, out.owner_id);
}

unsafe extern "win64" fn supports_overlays(_this: PO) -> BOOL {
    FALSE
}

unsafe extern "win64" fn check_overlay_support(_this: PO, _fmt: u32, _dev: *mut c_void, flags: *mut u32) -> HRESULT {
    if !flags.is_null() {
        std::ptr::write_unaligned(flags, 0);
    }
    S_OK
}

unsafe extern "win64" fn check_overlay_color_space_support(_this: PO, _fmt: u32, _cs: u32, _dev: *mut c_void, flags: *mut u32) -> HRESULT {
    if !flags.is_null() {
        std::ptr::write_unaligned(flags, 0);
    }
    S_OK
}

unsafe extern "win64" fn check_hardware_composition_support(_this: PO, flags: *mut u32) -> HRESULT {
    if !flags.is_null() {
        std::ptr::write_unaligned(flags, 0);
    }
    S_OK
}

/// `DXGI_FRAME_STATISTICS` (32 bytes on x86_64).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStatistics {
    pub present_count: u32,
    pub present_refresh_count: u32,
    pub sync_refresh_count: u32,
    pub sync_qpc_time: i64,
    pub sync_gpu_time: i64,
}
const _: () = assert!(std::mem::size_of::<FrameStatistics>() == 32);

static GLOBAL_PRESENTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static LAST_PRESENT_REFRESH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Total DXGI `Present` calls recorded across all swapchains in this process.
#[inline]
pub fn global_present_count() -> u32 {
    GLOBAL_PRESENTS.load(std::sync::atomic::Ordering::Acquire)
}

fn current_vblank_count() -> (u32, i64) {
    let qpc = crate::kernel32::time::interrupt_time_100ns();
    let hz = crate::macos::display::monitors()
        .first()
        .map(|m| m.refresh_hz.max(1) as u64)
        .unwrap_or(60);
    // Monotonic refresh ticks scaled to the active display refresh rate in the QPC (10 MHz) timebase.
    let vblanks = (qpc * hz / 10_000_000) as u32;
    (vblanks, qpc as i64)
}

/// Called by `IDXGISwapChain::Present` to advance monotonic present and refresh counters.
pub fn record_present() -> u32 {
    use std::sync::atomic::Ordering;
    GLOBAL_PRESENTS.fetch_add(1, Ordering::AcqRel);
    let (vblanks, _) = current_vblank_count();
    let mut prev = LAST_PRESENT_REFRESH.load(Ordering::Acquire);
    loop {
        let next = prev.max(vblanks).wrapping_add(1);
        match LAST_PRESENT_REFRESH.compare_exchange_weak(prev, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return next,
            Err(cur) => prev = cur,
        }
    }
}

pub fn frame_statistics(present_count: u32, present_refresh: u32) -> FrameStatistics {
    let (vblanks, qpc) = current_vblank_count();
    let present_refresh_count = if present_refresh != 0 { present_refresh } else { vblanks };
    let sync_refresh_count = vblanks.max(present_refresh_count);
    FrameStatistics {
        present_count,
        present_refresh_count,
        sync_refresh_count,
        sync_qpc_time: qpc,
        sync_gpu_time: qpc,
    }
}

unsafe extern "win64" fn output_get_frame_statistics(_this: PO, out: *mut FrameStatistics) -> HRESULT {
    if out.is_null() {
        return DXGI_ERROR_INVALID_CALL;
    }
    use std::sync::atomic::Ordering;
    std::ptr::write_unaligned(
        out,
        frame_statistics(GLOBAL_PRESENTS.load(Ordering::Acquire), LAST_PRESENT_REFRESH.load(Ordering::Acquire)),
    );
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::Event;

    #[test]
    fn budget_change_notification_registers_signals_and_unregisters() {
        let ev = std::sync::Arc::new(Event::new(true, false, None));
        let h = crate::handles::insert(ev.clone());
        let mut cookie = 0u32;
        unsafe {
            assert_eq!(register_budget_event(std::ptr::null_mut(), h, &mut cookie), S_OK);
            assert!(cookie > 0);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h, 0), 0x102); // WAIT_TIMEOUT

            notify_video_memory_budget_change();
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h, 0), 0); // WAIT_OBJECT_0

            ev.reset();
            unregister_budget_event(std::ptr::null_mut(), cookie);
            notify_video_memory_budget_change();
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h, 0), 0x102); // WAIT_TIMEOUT
        }
        crate::handles::close(h);
    }

    #[test]
    fn single_surface_mode_locks_display_mode_list_to_one_resolution() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = crate::macos::display::build_displays(
            &[crate::macos::display::ScreenDesc {
                id: 777,
                frame_pt: (0.0, 0.0, 956.0, 440.0),
                visible_pt: (0.0, 0.0, 956.0, 440.0),
                backing_scale: 1600.0 / 956.0,
                refresh_hz: 120,
                name: "iOS Locked".into(),
            }],
            0.0,
            true,
        );
        crate::macos::display::with_test_displays(d, || {
            crate::macos::with_single_surface_mode(true, || {
                let mut f_ptr: *mut c_void = std::ptr::null_mut();
                let mut o_ptr: *mut c_void = std::ptr::null_mut();
                unsafe {
                    assert_eq!(crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut f_ptr), S_OK);
                    assert_eq!(primary_output(f_ptr as *mut Obj<Factory>, &mut o_ptr), S_OK);
                    let o = Obj::get(o_ptr as PO);
                    let list = modes(o, 28);
                    assert_eq!(list.len(), 2); // 60 Hz and 120 Hz at the single locked 1600x736 resolution
                    for m in &list {
                        assert_eq!((m.width, m.height), (1600, 736));
                    }
                    assert_eq!(list[0].refresh_num, 60);
                    assert_eq!(list[1].refresh_num, 120);
                    com_release(o_ptr);
                    com_release(f_ptr);
                }
            });
        });
    }

    #[test]
    fn gpu_vendor_override_defaults_to_apple_and_accepts_nvidia() {
        struct RestoreEnv(Option<std::ffi::OsString>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("PORT_GPU_VENDOR", v),
                    None => std::env::remove_var("PORT_GPU_VENDOR"),
                }
            }
        }

        assert!(!parse_nvidia_vendor_override(None));
        assert!(!parse_nvidia_vendor_override(Some("")));
        assert!(!parse_nvidia_vendor_override(Some("apple")));
        assert!(!parse_nvidia_vendor_override(Some("amd")));
        assert!(parse_nvidia_vendor_override(Some("nvidia")));
        assert!(parse_nvidia_vendor_override(Some(" NVIDIA ")));

        let _guard = RestoreEnv(std::env::var_os("PORT_GPU_VENDOR"));
        std::env::set_var("PORT_GPU_VENDOR", "nvidia");
        assert_eq!(reported_vendor_id(), VENDOR_NVIDIA);
        assert_eq!(reported_vendor_name(), "NVIDIA");
        assert_eq!(reported_driver_version(), NVIDIA_UMD_DRIVER_VERSION);
        assert_eq!(reported_driver_version_str(), NVIDIA_UMD_DRIVER_VERSION_STR);
        assert_eq!(desc3().vendor_id, VENDOR_NVIDIA);
    }

    #[test]
    fn check_interface_support_and_adapter_pci_ids() {
        let d = desc3();
        assert_eq!(d.vendor_id, VENDOR_APPLE);
        assert_eq!(d.sub_sys_id, SUBSYS_APPLE);
        assert_ne!(d.sub_sys_id & 0xFFFF, 0);
        assert_ne!(d.sub_sys_id >> 16, 0);
        assert_eq!(d.revision, REVISION_APPLE);
        assert_ne!(d.revision, 0);

        unsafe {
            // Supported DXGI/D3D10/D3D11 device IIDs return packed WDDM 3.2 UMD driver version 32.0.15.4000.
            for iid in [IID_IDXGIDevice, IID_IDXGIDevice1, IID_ID3D10Device, IID_ID3D11Device] {
                let mut raw = [0xAAu8; 16];
                let unaligned_umd = raw.as_mut_ptr().add(1) as *mut i64;
                assert_eq!(check_interface_support(std::ptr::null_mut(), &iid, unaligned_umd), S_OK);
                let umd = std::ptr::read_unaligned(unaligned_umd) as u64;
                assert_eq!(umd, UMD_DRIVER_VERSION);
                assert_eq!(
                    (
                        (umd >> 48) & 0xFFFF,
                        (umd >> 32) & 0xFFFF,
                        (umd >> 16) & 0xFFFF,
                        umd & 0xFFFF,
                    ),
                    (32, 0, 15, 4000)
                );
                // Null UMD out-pointer is also valid.
                assert_eq!(check_interface_support(std::ptr::null_mut(), &iid, std::ptr::null_mut()), S_OK);
            }

            // Unsupported IID returns DXGI_ERROR_UNSUPPORTED and zeroes umd.
            let mut umd = -1i64;
            assert_eq!(
                check_interface_support(std::ptr::null_mut(), &IID_IDXGIAdapter, &mut umd),
                DXGI_ERROR_UNSUPPORTED
            );
            assert_eq!(umd, 0);

            // Null IID returns E_INVALIDARG and zeroes umd.
            let mut umd2 = -1i64;
            assert_eq!(
                check_interface_support(std::ptr::null_mut(), std::ptr::null(), &mut umd2),
                E_INVALIDARG
            );
            assert_eq!(umd2, 0);
        }
    }

    #[test]
    fn hcp_teardown_notification_registers_signals_and_unregisters() {
        let ev = std::sync::Arc::new(Event::new(true, false, None));
        let h = crate::handles::insert(ev.clone());
        let mut cookie = 0u32;
        unsafe {
            assert_eq!(register_hcp_teardown_event(std::ptr::null_mut(), std::ptr::null_mut(), &mut cookie), E_INVALIDARG);
            assert_eq!(register_hcp_teardown_event(std::ptr::null_mut(), h, std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(register_hcp_teardown_event(std::ptr::null_mut(), h, &mut cookie), S_OK);
            assert!(cookie > 0);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h, 0), 0x102);

            notify_hcp_teardown();
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h, 0), 0);

            ev.reset();
            unregister_hcp_teardown_event(std::ptr::null_mut(), cookie);
            notify_hcp_teardown();
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h, 0), 0x102);
        }
        crate::handles::close(h);
    }

    #[test]
    fn output_take_ownership_and_wait_for_vblank() {
        unsafe {
            let mut f_ptr: *mut c_void = std::ptr::null_mut();
            let mut o1_ptr: *mut c_void = std::ptr::null_mut();
            let mut o2_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut f_ptr), S_OK);
            assert_eq!(primary_output(f_ptr as *mut Obj<Factory>, &mut o1_ptr), S_OK);
            assert_eq!(primary_output(f_ptr as *mut Obj<Factory>, &mut o2_ptr), S_OK);

            let dev_a = 0xA000usize as *mut c_void;
            let dev_b = 0xB000usize as *mut c_void;
            let dev_c = 0xC000usize as *mut c_void;
            let mut o3_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(primary_output(f_ptr as *mut Obj<Factory>, &mut o3_ptr), S_OK);
            assert_eq!(take_ownership(o1_ptr as PO, std::ptr::null_mut(), TRUE), DXGI_ERROR_INVALID_CALL);
            assert_eq!(take_ownership(o1_ptr as PO, dev_a, TRUE), S_OK);
            // Same device re-acquiring succeeds; another device fails with NOT_CURRENTLY_AVAILABLE.
            assert_eq!(take_ownership(o1_ptr as PO, dev_a, TRUE), S_OK);
            assert_eq!(take_ownership(o2_ptr as PO, dev_b, FALSE), DXGI_ERROR_NOT_CURRENTLY_AVAILABLE);
            release_ownership(o1_ptr as PO);
            assert_eq!(take_ownership(o2_ptr as PO, dev_b, TRUE), S_OK);
            release_ownership(o2_ptr as PO);

            // Nonexclusive owners on separate output objects must all be preserved:
            // releasing B must not drop A's nonexclusive acquisition or allow C to take exclusive.
            assert_eq!(take_ownership(o1_ptr as PO, dev_a, FALSE), S_OK);
            assert_eq!(take_ownership(o2_ptr as PO, dev_b, FALSE), S_OK);
            release_ownership(o2_ptr as PO);
            assert_eq!(take_ownership(o3_ptr as PO, dev_c, TRUE), DXGI_ERROR_NOT_CURRENTLY_AVAILABLE);
            release_ownership(o1_ptr as PO);
            assert_eq!(take_ownership(o3_ptr as PO, dev_c, TRUE), S_OK);
            release_ownership(o3_ptr as PO);
            com_release(o3_ptr);

            // WaitForVBlank returns S_OK synchronized to display VBlank (CVDisplayLink on macOS).
            assert_eq!(wait_for_vblank(o1_ptr as PO), S_OK);

            // Concurrent TakeOwnership / ReleaseOwnership on the same output must never deadlock.
            let o1_raw = o1_ptr as usize;
            let dev_a_raw = dev_a as usize;
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
            let mut threads = Vec::new();
            for tid in 0..4usize {
                let b = barrier.clone();
                threads.push(std::thread::spawn(move || {
                    let o = o1_raw as PO;
                    let dev = dev_a_raw as *mut c_void;
                    b.wait();
                    for _ in 0..500 {
                        if tid % 2 == 0 {
                            let _ = take_ownership(o, dev, TRUE);
                        } else {
                            release_ownership(o);
                        }
                    }
                }));
            }
            for t in threads {
                t.join().expect("concurrent TakeOwnership/ReleaseOwnership thread panicked");
            }
            release_ownership(o1_ptr as PO);
            // After all threads finish and ownership is released, another device can take ownership.
            assert_eq!(take_ownership(o2_ptr as PO, dev_b, TRUE), S_OK);
            release_ownership(o2_ptr as PO);

            com_release(o2_ptr);
            com_release(o1_ptr);
            com_release(f_ptr);
        }
    }

    #[test]
    fn output_display_mode_list_and_closest_matching_mode_conformance() {
        unsafe {
            let mut f_ptr: *mut c_void = std::ptr::null_mut();
            let mut o_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut f_ptr), S_OK);
            assert_eq!(primary_output(f_ptr as *mut Obj<Factory>, &mut o_ptr), S_OK);
            let out = o_ptr as PO;

            // GetDisplayModeList(1) returns DXGI_ERROR_INVALID_CALL when count is null.
            assert_eq!(get_display_mode_list(out, 28, 0, std::ptr::null_mut(), std::ptr::null_mut()), DXGI_ERROR_INVALID_CALL);
            assert_eq!(get_display_mode_list1(out, 28, 0, std::ptr::null_mut(), std::ptr::null_mut()), DXGI_ERROR_INVALID_CALL);

            // Unaligned count pointer works cleanly.
            let mut count_buf = [0u8; 8];
            let unaligned_count = count_buf.as_mut_ptr().add(1) as *mut u32;
            assert_eq!(get_display_mode_list(out, 28, 0, unaligned_count, std::ptr::null_mut()), S_OK);
            let mode_count = std::ptr::read_unaligned(unaligned_count);
            assert!(mode_count >= 2);

            // FindClosestMatchingMode validates null args, unknown format without device, and half-specified size.
            let mut matched = ModeDesc::default();
            assert_eq!(
                find_closest_matching_mode(out, std::ptr::null(), &mut matched as *mut ModeDesc as *mut u8, std::ptr::null_mut()),
                DXGI_ERROR_INVALID_CALL
            );
            assert_eq!(
                find_closest_matching_mode(out, &matched, std::ptr::null_mut(), std::ptr::null_mut()),
                DXGI_ERROR_INVALID_CALL
            );
            // Format == 0 without concerned device -> DXGI_ERROR_INVALID_CALL.
            let unknown_fmt = ModeDesc { width: 1280, height: 720, format: 0, ..Default::default() };
            assert_eq!(
                find_closest_matching_mode(out, &unknown_fmt, &mut matched as *mut ModeDesc as *mut u8, std::ptr::null_mut()),
                DXGI_ERROR_INVALID_CALL
            );
            // Format == 0 with non-null concerned device succeeds and defaults to RGBA8.
            let dummy_dev = 0x1000usize as *mut c_void;
            assert_eq!(
                find_closest_matching_mode(out, &unknown_fmt, &mut matched as *mut ModeDesc as *mut u8, dummy_dev),
                S_OK
            );
            assert_eq!(matched.format, 28);

            // Width != 0 with Height == 0 (and vice versa) -> DXGI_ERROR_INVALID_CALL.
            let half_w = ModeDesc { width: 1280, height: 0, format: 28, ..Default::default() };
            let half_h = ModeDesc { width: 0, height: 720, format: 28, ..Default::default() };
            assert_eq!(
                find_closest_matching_mode(out, &half_w, &mut matched as *mut ModeDesc as *mut u8, std::ptr::null_mut()),
                DXGI_ERROR_INVALID_CALL
            );
            assert_eq!(
                find_closest_matching_mode(out, &half_h, &mut matched as *mut ModeDesc as *mut u8, std::ptr::null_mut()),
                DXGI_ERROR_INVALID_CALL
            );

            // Refresh rate must be honored when selecting the closest mode (not always 60 Hz).
            let list = modes(Obj::get(out), 28);
            let target_mode = list.iter().copied().max_by_key(|m| m.refresh_num).unwrap();
            let want_unaligned_src = [0u8; std::mem::size_of::<ModeDesc>() + 1];
            let mut want_unaligned = want_unaligned_src;
            let want_ptr = want_unaligned.as_mut_ptr().add(1) as *mut ModeDesc;
            std::ptr::write_unaligned(
                want_ptr,
                ModeDesc {
                    width: target_mode.width,
                    height: target_mode.height,
                    refresh_num: target_mode.refresh_num,
                    refresh_den: target_mode.refresh_den,
                    format: 28,
                    scanline_ordering: 0,
                    scaling: 0,
                },
            );
            assert_eq!(
                find_closest_matching_mode(out, want_ptr, &mut matched as *mut ModeDesc as *mut u8, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!((matched.width, matched.height), (target_mode.width, target_mode.height));
            assert_eq!(matched.refresh_num, target_mode.refresh_num);

            // Both Width == 0 && Height == 0 picks largest resolution while still matching refresh rate.
            let any_size_60 = ModeDesc { width: 0, height: 0, refresh_num: 60, refresh_den: 1, format: 28, ..Default::default() };
            assert_eq!(
                find_closest_matching_mode(out, &any_size_60, &mut matched as *mut ModeDesc as *mut u8, std::ptr::null_mut()),
                S_OK
            );
            assert!(matched.width > 0 && matched.height > 0);
            assert_eq!(matched.refresh_num, 60);

            com_release(o_ptr);
            com_release(f_ptr);
        }
    }

    #[test]
    fn ultrawide_mode_list_and_find_closest_matching_mode_refresh_rates() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = crate::macos::display::build_displays_with_modes(
            &[crate::macos::display::ScreenDesc {
                id: 888,
                frame_pt: (0.0, 0.0, 3440.0, 1440.0),
                visible_pt: (0.0, 0.0, 3440.0, 1400.0),
                backing_scale: 1.0,
                refresh_hz: 175,
                name: "Ultrawide OLED".into(),
            }],
            &[crate::macos::display::ScreenModes {
                refresh_rational: Some((175, 1)),
                native_modes: vec![
                    crate::macos::display::DisplayMode { width: 1920, height: 1080, refresh_num: 175, refresh_den: 1 },
                    crate::macos::display::DisplayMode { width: 2560, height: 1080, refresh_num: 175, refresh_den: 1 },
                    crate::macos::display::DisplayMode { width: 3440, height: 1440, refresh_num: 60_000, refresh_den: 1001 },
                    crate::macos::display::DisplayMode { width: 3440, height: 1440, refresh_num: 60, refresh_den: 1 },
                    crate::macos::display::DisplayMode { width: 3440, height: 1440, refresh_num: 120, refresh_den: 1 },
                    crate::macos::display::DisplayMode { width: 3440, height: 1440, refresh_num: 175, refresh_den: 1 },
                ],
            }],
            28.0,
            true,
        );
        crate::macos::display::with_test_displays(d, || {
            crate::macos::with_single_surface_mode(false, || unsafe {
                let mut f_ptr: *mut c_void = std::ptr::null_mut();
                let mut o_ptr: *mut c_void = std::ptr::null_mut();
                assert_eq!(crate::dxgi::CreateDXGIFactory1(&crate::dxgi::IID_IDXGIFactory1, &mut f_ptr), S_OK);
                assert_eq!(primary_output(f_ptr as *mut Obj<Factory>, &mut o_ptr), S_OK);
                let out_obj = o_ptr as PO;

                // Query count into an unaligned buffer.
                let mut count_raw = [0u8; 8];
                let unaligned_count = count_raw.as_mut_ptr().add(1) as *mut u32;
                assert_eq!(get_display_mode_list(out_obj, 28, 0, unaligned_count, std::ptr::null_mut()), S_OK);
                let n = std::ptr::read_unaligned(unaligned_count) as usize;
                assert_eq!(n, 6);

                // Short buffer returns DXGI_ERROR_MORE_DATA.
                let mut short_cnt = 2u32;
                let mut short_buf = vec![0u8; 2 * 28];
                assert_eq!(
                    get_display_mode_list(out_obj, 28, 0, &mut short_cnt, short_buf.as_mut_ptr()),
                    DXGI_ERROR_MORE_DATA
                );
                assert_eq!(short_cnt, 2);

                // Full list contains native 3440x1440 @ 175 Hz, 59.94 Hz, 2560x1080 @ 175 Hz, and NO fake 240 Hz.
                let mut cnt = n as u32;
                let mut buf = vec![0u8; n * 32];
                assert_eq!(get_display_mode_list1(out_obj, 28, 0, &mut cnt, buf.as_mut_ptr()), S_OK);
                assert_eq!(cnt as usize, n);
                let got: Vec<ModeDesc> = (0..n)
                    .map(|i| std::ptr::read_unaligned(buf.as_ptr().add(i * 32) as *const ModeDesc))
                    .collect();
                assert!(got.iter().any(|m| (m.width, m.height, m.refresh_num, m.refresh_den) == (3440, 1440, 175, 1)));
                assert!(got.iter().any(|m| (m.width, m.height, m.refresh_num, m.refresh_den) == (3440, 1440, 60_000, 1001)));
                assert!(got.iter().any(|m| (m.width, m.height, m.refresh_num, m.refresh_den) == (2560, 1080, 175, 1)));
                assert!(!got.iter().any(|m| m.refresh_num / m.refresh_den.max(1) == 240));

                // FindClosestMatchingMode with unspecified refresh (0/0) selects HIGHEST real refresh (175 Hz).
                let want_unspec = ModeDesc { width: 3440, height: 1440, format: 28, ..Default::default() };
                let mut raw_want = [0u8; 36];
                let unaligned_want = raw_want.as_mut_ptr().add(1) as *mut ModeDesc;
                std::ptr::write_unaligned(unaligned_want, want_unspec);
                let mut matched_buf = [0u8; 32];
                assert_eq!(
                    find_closest_matching_mode1(out_obj, unaligned_want, matched_buf.as_mut_ptr(), std::ptr::null_mut()),
                    S_OK
                );
                let matched = std::ptr::read_unaligned(matched_buf.as_ptr() as *const ModeDesc);
                assert_eq!((matched.width, matched.height, matched.refresh_num, matched.refresh_den), (3440, 1440, 175, 1));

                // Explicit 120 Hz selects 120/1; explicit 59.94 Hz selects 60000/1001.
                let want_120 = ModeDesc { width: 3440, height: 1440, refresh_num: 120, refresh_den: 1, format: 28, ..Default::default() };
                assert_eq!(find_closest_matching_mode(out_obj, &want_120, matched_buf.as_mut_ptr(), std::ptr::null_mut()), S_OK);
                let m120 = std::ptr::read_unaligned(matched_buf.as_ptr() as *const ModeDesc);
                assert_eq!((m120.refresh_num, m120.refresh_den), (120, 1));

                let want_ntsc = ModeDesc { width: 3440, height: 1440, refresh_num: 60_000, refresh_den: 1001, format: 28, ..Default::default() };
                assert_eq!(find_closest_matching_mode(out_obj, &want_ntsc, matched_buf.as_mut_ptr(), std::ptr::null_mut()), S_OK);
                let mntsc = std::ptr::read_unaligned(matched_buf.as_ptr() as *const ModeDesc);
                assert_eq!((mntsc.refresh_num, mntsc.refresh_den), (60_000, 1001));

                // (0, 0) with explicit format selects native 3440x1440 @ highest real refresh rate.
                let want_zero = ModeDesc { format: 28, ..Default::default() };
                assert_eq!(find_closest_matching_mode(out_obj, &want_zero, matched_buf.as_mut_ptr(), std::ptr::null_mut()), S_OK);
                let mzero = std::ptr::read_unaligned(matched_buf.as_ptr() as *const ModeDesc);
                assert_eq!((mzero.width, mzero.height, mzero.refresh_num, mzero.refresh_den), (3440, 1440, 175, 1));

                // Unsupported format returns DXGI_ERROR_NOT_FOUND and zeroes output.
                let want_bad = ModeDesc { width: 3440, height: 1440, format: 999, ..Default::default() };
                matched_buf.fill(0xAA);
                assert_eq!(
                    find_closest_matching_mode(out_obj, &want_bad, matched_buf.as_mut_ptr(), std::ptr::null_mut()),
                    DXGI_ERROR_NOT_FOUND
                );
                assert!(matched_buf[..28].iter().all(|&b| b == 0));

                com_release(o_ptr);
                com_release(f_ptr);
            });
        });
    }
}
