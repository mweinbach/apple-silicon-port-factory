// Ported from Wine 11.23 dlls/dxcore/ (LGPL-2.1-or-later)
//! dxcore.dll: DXCore adapter enumeration (`DXCoreCreateAdapterFactory`,
//! `IDXCoreAdapterFactory`, `IDXCoreAdapterList`, `IDXCoreAdapter`) backed by
//! safe `d3d12_metal` / `dxgi::adapter` Apple Silicon adapter queries.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, name_iid,
    qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, ComPtr,
    DXGI_ERROR_NOT_FOUND, Guid,
};
use crate::d3d12::mtl;
use crate::dxgi::adapter::{adapter_luid, REVISION_APPLE, SUBSYS_APPLE};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// GUIDs & Constants (<dxcore_interface.h>)
// ---------------------------------------------------------------------------

pub const IID_IDXCoreAdapterFactory: Guid = guid("78ee5945-c36e-4b13-a669-005dd11c0f06");
pub const IID_IDXCoreAdapterList: Guid = guid("526c7776-40e9-459b-b711-f32ad76dfc28");
pub const IID_IDXCoreAdapter: Guid = guid("f0db4c7f-fe5a-42a2-bd62-f2a6cf6fc83e");

pub const DXCORE_ADAPTER_ATTRIBUTE_D3D11_GRAPHICS: Guid =
    guid("8c47866b-7583-450d-f0f0-6bada895af4b");
pub const DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS: Guid =
    guid("0c9ece4d-2f6e-4f01-8c96-e89e331b47b1");
pub const DXCORE_ADAPTER_ATTRIBUTE_D3D12_CORE_COMPUTE: Guid =
    guid("248e2800-a793-4724-abaa-23a6de1be090");

const DXGI_ERROR_INVALID_CALL: HRESULT = 0x887A_0001u32 as i32;
const DXGI_ERROR_UNSUPPORTED: HRESULT = 0x887A_0004u32 as i32;

// DXCoreAdapterProperty
const PROP_INSTANCE_LUID: u32 = 0;
const PROP_DRIVER_VERSION: u32 = 1;
const PROP_DRIVER_DESCRIPTION: u32 = 2;
const PROP_HARDWARE_ID: u32 = 3;
const PROP_KMD_MODEL_VERSION: u32 = 4;
const PROP_COMPUTE_PREEMPTION_GRANULARITY: u32 = 5;
const PROP_GRAPHICS_PREEMPTION_GRANULARITY: u32 = 6;
const PROP_DEDICATED_ADAPTER_MEMORY: u32 = 7;
const PROP_DEDICATED_SYSTEM_MEMORY: u32 = 8;
const PROP_SHARED_SYSTEM_MEMORY: u32 = 9;
const PROP_ACG_COMPATIBLE: u32 = 10;
const PROP_IS_HARDWARE: u32 = 11;
const PROP_IS_INTEGRATED: u32 = 12;
const PROP_IS_DETACHABLE: u32 = 13;
const PROP_HARDWARE_ID_PARTS: u32 = 14;

// DXCoreAdapterState
const STATE_IS_DRIVER_UPDATE_IN_PROGRESS: u32 = 0;
const STATE_ADAPTER_MEMORY_BUDGET: u32 = 1;

// DXCoreSegmentGroup
const SEGMENT_GROUP_LOCAL: u32 = 0;
const SEGMENT_GROUP_NON_LOCAL: u32 = 1;

// DXCoreNotificationType
const NOTIFY_ADAPTER_LIST_STALE: u32 = 0;
const NOTIFY_ADAPTER_NO_LONGER_VALID: u32 = 1;
const NOTIFY_ADAPTER_BUDGET_CHANGE: u32 = 2;
const NOTIFY_ADAPTER_HCP_TEARDOWN: u32 = 3;

// DXCoreAdapterPreference
const PREF_HARDWARE: u32 = 0;
const PREF_MINIMUM_POWER: u32 = 1;
const PREF_HIGH_PERFORMANCE: u32 = 2;

/// WDDM 3.2 (`D3DKMT_DRIVERVERSION_WDDM_3_2 = 3200`).
const WDDM_3_2_KMD_VERSION: u32 = 3200;

/// D3DKMDT_GRAPHICS_PREEMPTION_PRIMITIVE_BOUNDARY (200) / COMPUTE_DISPATCH_BOUNDARY (200).
const PREEMPTION_PRIMITIVE_OR_DISPATCH: u16 = 200;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LUID {
    pub low_part: u32,
    pub high_part: i32,
}
const _: () = assert!(std::mem::size_of::<LUID>() == 8);

impl LUID {
    #[inline]
    fn from_u64(v: u64) -> Self {
        Self { low_part: v as u32, high_part: (v >> 32) as i32 }
    }

    #[inline]
    fn to_u64(self) -> u64 {
        (self.low_part as u64) | ((self.high_part as u32 as u64) << 32)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DXCoreHardwareID {
    pub vendor_id: u32,
    pub device_id: u32,
    pub sub_sys_id: u32,
    pub revision: u32,
}
const _: () = assert!(std::mem::size_of::<DXCoreHardwareID>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DXCoreHardwareIDParts {
    pub vendor_id: u32,
    pub device_id: u32,
    pub sub_system_id: u32,
    pub sub_vendor_id: u32,
    pub revision_id: u32,
}
const _: () = assert!(std::mem::size_of::<DXCoreHardwareIDParts>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DXCoreAdapterMemoryBudgetNodeSegmentGroup {
    pub node_index: u32,
    pub segment_group: u32,
}
const _: () = assert!(std::mem::size_of::<DXCoreAdapterMemoryBudgetNodeSegmentGroup>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DXCoreAdapterMemoryBudget {
    pub budget: u64,
    pub current_usage: u64,
    pub available_for_reservation: u64,
    pub current_reservation: u64,
}
const _: () = assert!(std::mem::size_of::<DXCoreAdapterMemoryBudget>() == 32);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IDXCoreAdapterFactory, "IDXCoreAdapterFactory");
        name_iid(IID_IDXCoreAdapterList, "IDXCoreAdapterList");
        name_iid(IID_IDXCoreAdapter, "IDXCoreAdapter");
        name_iid(DXCORE_ADAPTER_ATTRIBUTE_D3D11_GRAPHICS, "DXCORE_ADAPTER_ATTRIBUTE_D3D11_GRAPHICS");
        name_iid(DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS, "DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS");
        name_iid(
            DXCORE_ADAPTER_ATTRIBUTE_D3D12_CORE_COMPUTE,
            "DXCORE_ADAPTER_ATTRIBUTE_D3D12_CORE_COMPUTE",
        );
    });
}

// ---------------------------------------------------------------------------
// Adapter Snapshot (backed by safe d3d12::mtl / dxgi::adapter queries)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct AdapterInfo {
    luid: LUID,
    driver_version: u64,
    description: String,
    vendor_id: u32,
    device_id: u32,
    sub_sys_id: u32,
    revision: u32,
    dedicated_adapter_memory: u64,
    dedicated_system_memory: u64,
    shared_system_memory: u64,
    is_hardware: bool,
    is_integrated: bool,
    is_detachable: bool,
    acg_compatible: bool,
    attributes: Vec<Guid>,
}

impl AdapterInfo {
    fn from_system_metal() -> Option<Self> {
        let dev = mtl::device()?;
        let vram = dev.reported_vram();
        let shared = mtl::physical_memory().saturating_sub(vram);
        let luid_u64 = adapter_luid();
        Some(Self {
            luid: LUID::from_u64(luid_u64),
            driver_version: crate::dxgi::adapter::reported_driver_version(),
            description: dev.name.clone(),
            vendor_id: crate::dxgi::adapter::reported_vendor_id(),
            device_id: dev.pci_device_id(),
            sub_sys_id: SUBSYS_APPLE,
            revision: REVISION_APPLE,
            dedicated_adapter_memory: vram,
            dedicated_system_memory: 0,
            shared_system_memory: shared,
            is_hardware: true,
            // Apple Silicon is a unified-memory integrated SoC GPU.
            is_integrated: true,
            is_detachable: false,
            acg_compatible: true,
            attributes: vec![
                DXCORE_ADAPTER_ATTRIBUTE_D3D11_GRAPHICS,
                DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS,
                DXCORE_ADAPTER_ATTRIBUTE_D3D12_CORE_COMPUTE,
            ],
        })
    }

    fn supports_attribute(&self, attr: &Guid) -> bool {
        self.attributes.iter().any(|g| g == attr)
    }

    fn supports_all_attributes(&self, attrs: &[Guid]) -> bool {
        attrs.iter().all(|a| self.supports_attribute(a))
    }
}

fn enumerate_system_adapters() -> Vec<AdapterInfo> {
    AdapterInfo::from_system_metal().into_iter().collect()
}

// ---------------------------------------------------------------------------
// IDXCoreAdapter (13 slots)
// ---------------------------------------------------------------------------

struct AdapterInner {
    factory: ComPtr,
    info: AdapterInfo,
    reservations: Mutex<[u64; 2]>,
}

type PAdapter = *mut ComObj<AdapterInner>;

fn adapter_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            adapter_qi as *const () as usize,
            com_add_ref::<AdapterInner> as *const () as usize,
            com_release::<AdapterInner> as *const () as usize,
            adapter_is_valid as *const () as usize,
            adapter_is_attribute_supported as *const () as usize,
            adapter_is_property_supported as *const () as usize,
            adapter_get_property as *const () as usize,
            adapter_get_property_size as *const () as usize,
            adapter_is_query_state_supported as *const () as usize,
            adapter_query_state as *const () as usize,
            adapter_is_set_state_supported as *const () as usize,
            adapter_set_state as *const () as usize,
            adapter_get_factory as *const () as usize,
        ]
    })
}

fn new_adapter(factory: ComPtr, info: AdapterInfo) -> PAdapter {
    ComObj::new(
        adapter_vtbl(),
        AdapterInner { factory, info, reservations: Mutex::new([0, 0]) },
    )
}

unsafe extern "win64" fn adapter_qi(
    this: PAdapter,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDXCoreAdapter])
}

unsafe extern "win64" fn adapter_is_valid(this: PAdapter) -> BOOL {
    if this.is_null() { FALSE } else { TRUE }
}

unsafe extern "win64" fn adapter_is_attribute_supported(
    this: PAdapter,
    attribute: *const Guid,
) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    let Some(attr) = read_guid(attribute) else {
        return FALSE;
    };
    if ComObj::inner(this).info.supports_attribute(&attr) { TRUE } else { FALSE }
}

fn is_property_supported_impl(property: u32) -> bool {
    matches!(
        property,
        PROP_INSTANCE_LUID
            | PROP_DRIVER_VERSION
            | PROP_DRIVER_DESCRIPTION
            | PROP_HARDWARE_ID
            | PROP_KMD_MODEL_VERSION
            | PROP_COMPUTE_PREEMPTION_GRANULARITY
            | PROP_GRAPHICS_PREEMPTION_GRANULARITY
            | PROP_DEDICATED_ADAPTER_MEMORY
            | PROP_DEDICATED_SYSTEM_MEMORY
            | PROP_SHARED_SYSTEM_MEMORY
            | PROP_ACG_COMPATIBLE
            | PROP_IS_HARDWARE
            | PROP_IS_INTEGRATED
            | PROP_IS_DETACHABLE
            | PROP_HARDWARE_ID_PARTS
    )
}

unsafe extern "win64" fn adapter_is_property_supported(this: PAdapter, property: u32) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    if is_property_supported_impl(property) { TRUE } else { FALSE }
}

fn property_size(info: &AdapterInfo, property: u32) -> Result<usize, HRESULT> {
    match property {
        PROP_INSTANCE_LUID => Ok(std::mem::size_of::<LUID>()),
        PROP_DRIVER_VERSION => Ok(std::mem::size_of::<u64>()),
        PROP_DRIVER_DESCRIPTION => Ok(info.description.len() + 1),
        PROP_HARDWARE_ID => Ok(std::mem::size_of::<DXCoreHardwareID>()),
        PROP_KMD_MODEL_VERSION => Ok(std::mem::size_of::<u32>()),
        PROP_COMPUTE_PREEMPTION_GRANULARITY | PROP_GRAPHICS_PREEMPTION_GRANULARITY => {
            Ok(std::mem::size_of::<u16>())
        }
        PROP_DEDICATED_ADAPTER_MEMORY
        | PROP_DEDICATED_SYSTEM_MEMORY
        | PROP_SHARED_SYSTEM_MEMORY => Ok(std::mem::size_of::<u64>()),
        PROP_ACG_COMPATIBLE
        | PROP_IS_HARDWARE
        | PROP_IS_INTEGRATED
        | PROP_IS_DETACHABLE => Ok(std::mem::size_of::<u8>()),
        PROP_HARDWARE_ID_PARTS => Ok(std::mem::size_of::<DXCoreHardwareIDParts>()),
        _ => Err(DXGI_ERROR_INVALID_CALL),
    }
}

unsafe extern "win64" fn adapter_get_property_size(
    this: PAdapter,
    property: u32,
    buffer_size: *mut usize,
) -> HRESULT {
    if buffer_size.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    match property_size(&ComObj::inner(this).info, property) {
        Ok(sz) => {
            buffer_size.write_unaligned(sz);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn adapter_get_property(
    this: PAdapter,
    property: u32,
    buffer_size: usize,
    buffer: *mut c_void,
) -> HRESULT {
    if buffer.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let info = &ComObj::inner(this).info;
    let needed = match property_size(info, property) {
        Ok(sz) => sz,
        Err(hr) => return hr,
    };
    if property == PROP_DRIVER_DESCRIPTION && buffer_size > 0 {
        (buffer as *mut u8).write_unaligned(0);
    }
    if buffer_size < needed {
        return E_INVALIDARG;
    }
    match property {
        PROP_INSTANCE_LUID => (buffer as *mut LUID).write_unaligned(info.luid),
        PROP_DRIVER_VERSION => (buffer as *mut u64).write_unaligned(info.driver_version),
        PROP_DRIVER_DESCRIPTION => {
            let bytes = info.description.as_bytes();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer as *mut u8, bytes.len());
            (buffer as *mut u8).add(bytes.len()).write_unaligned(0);
        }
        PROP_HARDWARE_ID => (buffer as *mut DXCoreHardwareID).write_unaligned(DXCoreHardwareID {
            vendor_id: info.vendor_id,
            device_id: info.device_id,
            sub_sys_id: info.sub_sys_id,
            revision: info.revision,
        }),
        PROP_KMD_MODEL_VERSION => (buffer as *mut u32).write_unaligned(WDDM_3_2_KMD_VERSION),
        PROP_COMPUTE_PREEMPTION_GRANULARITY | PROP_GRAPHICS_PREEMPTION_GRANULARITY => {
            (buffer as *mut u16).write_unaligned(PREEMPTION_PRIMITIVE_OR_DISPATCH)
        }
        PROP_DEDICATED_ADAPTER_MEMORY => {
            (buffer as *mut u64).write_unaligned(info.dedicated_adapter_memory)
        }
        PROP_DEDICATED_SYSTEM_MEMORY => {
            (buffer as *mut u64).write_unaligned(info.dedicated_system_memory)
        }
        PROP_SHARED_SYSTEM_MEMORY => {
            (buffer as *mut u64).write_unaligned(info.shared_system_memory)
        }
        PROP_ACG_COMPATIBLE => (buffer as *mut u8).write_unaligned(u8::from(info.acg_compatible)),
        PROP_IS_HARDWARE => (buffer as *mut u8).write_unaligned(u8::from(info.is_hardware)),
        PROP_IS_INTEGRATED => (buffer as *mut u8).write_unaligned(u8::from(info.is_integrated)),
        PROP_IS_DETACHABLE => (buffer as *mut u8).write_unaligned(u8::from(info.is_detachable)),
        PROP_HARDWARE_ID_PARTS => {
            (buffer as *mut DXCoreHardwareIDParts).write_unaligned(DXCoreHardwareIDParts {
                vendor_id: info.vendor_id,
                device_id: info.device_id,
                sub_system_id: info.sub_sys_id & 0xFFFF,
                sub_vendor_id: (info.sub_sys_id >> 16) & 0xFFFF,
                revision_id: info.revision,
            })
        }
        _ => return DXGI_ERROR_INVALID_CALL,
    }
    S_OK
}

unsafe extern "win64" fn adapter_is_query_state_supported(this: PAdapter, state: u32) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    if matches!(state, STATE_IS_DRIVER_UPDATE_IN_PROGRESS | STATE_ADAPTER_MEMORY_BUDGET) {
        TRUE
    } else {
        FALSE
    }
}

fn memory_budget_for_segment(info: &AdapterInfo, segment_group: u32, current_res: u64) -> DXCoreAdapterMemoryBudget {
    let (live_budget, live_usage) = mtl::dynamic_vram_budget();
    if segment_group == SEGMENT_GROUP_LOCAL {
        let budget = if live_budget > 0 { live_budget } else { info.dedicated_adapter_memory };
        let usage = if live_usage > 0 { live_usage } else { mtl::current_allocated() };
        DXCoreAdapterMemoryBudget {
            budget,
            current_usage: usage,
            available_for_reservation: budget / 2,
            current_reservation: current_res,
        }
    } else {
        let budget = info.shared_system_memory;
        DXCoreAdapterMemoryBudget {
            budget,
            current_usage: 0,
            available_for_reservation: budget / 2,
            current_reservation: current_res,
        }
    }
}

unsafe extern "win64" fn adapter_query_state(
    this: PAdapter,
    state: u32,
    state_details_size: usize,
    state_details: *const c_void,
    buffer_size: usize,
    buffer: *mut c_void,
) -> HRESULT {
    if buffer.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    match state {
        STATE_IS_DRIVER_UPDATE_IN_PROGRESS => {
            if state_details_size != 0 || !state_details.is_null() || buffer_size < 1 {
                return E_INVALIDARG;
            }
            (buffer as *mut u8).write_unaligned(0);
            S_OK
        }
        STATE_ADAPTER_MEMORY_BUDGET => {
            if state_details.is_null()
                || state_details_size < std::mem::size_of::<DXCoreAdapterMemoryBudgetNodeSegmentGroup>()
                || buffer_size < std::mem::size_of::<DXCoreAdapterMemoryBudget>()
            {
                return E_INVALIDARG;
            }
            let req = (state_details as *const DXCoreAdapterMemoryBudgetNodeSegmentGroup)
                .read_unaligned();
            if req.node_index != 0
                || (req.segment_group != SEGMENT_GROUP_LOCAL
                    && req.segment_group != SEGMENT_GROUP_NON_LOCAL)
            {
                return E_INVALIDARG;
            }
            let res = inner
                .reservations
                .lock()
                .unwrap_or_else(|e| e.into_inner())[req.segment_group as usize];
            let out = memory_budget_for_segment(&inner.info, req.segment_group, res);
            (buffer as *mut DXCoreAdapterMemoryBudget).write_unaligned(out);
            S_OK
        }
        _ => DXGI_ERROR_UNSUPPORTED,
    }
}

unsafe extern "win64" fn adapter_is_set_state_supported(this: PAdapter, state: u32) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    if state == STATE_ADAPTER_MEMORY_BUDGET { TRUE } else { FALSE }
}

unsafe extern "win64" fn adapter_set_state(
    this: PAdapter,
    state: u32,
    state_details_size: usize,
    state_details: *const c_void,
    buffer_size: usize,
    buffer: *const c_void,
) -> HRESULT {
    if buffer.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    if state != STATE_ADAPTER_MEMORY_BUDGET {
        return DXGI_ERROR_UNSUPPORTED;
    }
    if state_details.is_null()
        || state_details_size < std::mem::size_of::<DXCoreAdapterMemoryBudgetNodeSegmentGroup>()
        || buffer_size < std::mem::size_of::<u64>()
    {
        return E_INVALIDARG;
    }
    let req =
        (state_details as *const DXCoreAdapterMemoryBudgetNodeSegmentGroup).read_unaligned();
    if req.node_index != 0
        || (req.segment_group != SEGMENT_GROUP_LOCAL
            && req.segment_group != SEGMENT_GROUP_NON_LOCAL)
    {
        return E_INVALIDARG;
    }
    let requested = (buffer as *const u64).read_unaligned();
    let inner = ComObj::inner(this);
    let max_res = memory_budget_for_segment(&inner.info, req.segment_group, 0)
        .available_for_reservation;
    if requested > max_res {
        return E_INVALIDARG;
    }
    inner.reservations.lock().unwrap_or_else(|e| e.into_inner())[req.segment_group as usize] =
        requested;
    S_OK
}

unsafe extern "win64" fn adapter_get_factory(
    this: PAdapter,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    com_call_qi(ComObj::inner(this).factory.as_ptr(), riid, ppv)
}

// ---------------------------------------------------------------------------
// IDXCoreAdapterList (9 slots)
// ---------------------------------------------------------------------------

struct AdapterListInner {
    factory: ComPtr,
    adapters: Mutex<Vec<ComPtr>>,
}

type PAdapterList = *mut ComObj<AdapterListInner>;

fn adapter_list_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            list_qi as *const () as usize,
            com_add_ref::<AdapterListInner> as *const () as usize,
            com_release::<AdapterListInner> as *const () as usize,
            list_get_adapter as *const () as usize,
            list_get_adapter_count as *const () as usize,
            list_is_stale as *const () as usize,
            list_get_factory as *const () as usize,
            list_sort as *const () as usize,
            list_is_preference_supported as *const () as usize,
        ]
    })
}

unsafe fn new_adapter_list(factory: ComPtr, infos: Vec<AdapterInfo>) -> PAdapterList {
    let mut adapters = Vec::with_capacity(infos.len());
    for info in infos {
        let Some(f_clone) = ComPtr::retain(factory.as_ptr()) else {
            break;
        };
        let ptr = new_adapter(f_clone, info);
        if let Some(cp) = ComPtr::from_raw(ptr as *mut c_void) {
            adapters.push(cp);
        }
    }
    ComObj::new(adapter_list_vtbl(), AdapterListInner { factory, adapters: Mutex::new(adapters) })
}

unsafe extern "win64" fn list_qi(
    this: PAdapterList,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDXCoreAdapterList])
}

unsafe extern "win64" fn list_get_adapter(
    this: PAdapterList,
    index: u32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ptr = {
        let guard = ComObj::inner(this).adapters.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get(index as usize) else {
            return E_INVALIDARG;
        };
        let raw = entry.as_ptr();
        com_call_add_ref(raw);
        raw
    };
    let hr = com_call_qi(ptr, riid, ppv);
    com_call_release(ptr);
    hr
}

unsafe extern "win64" fn list_get_adapter_count(this: PAdapterList) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this)
        .adapters
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .len() as u32
}

unsafe extern "win64" fn list_is_stale(_this: PAdapterList) -> BOOL {
    FALSE
}

unsafe extern "win64" fn list_get_factory(
    this: PAdapterList,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    com_call_qi(ComObj::inner(this).factory.as_ptr(), riid, ppv)
}

unsafe extern "win64" fn list_sort(
    this: PAdapterList,
    num_preferences: u32,
    preferences: *const u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if num_preferences == 0 {
        return S_OK;
    }
    if preferences.is_null() {
        return E_INVALIDARG;
    }
    let mut prefs = Vec::with_capacity(num_preferences as usize);
    for i in 0..num_preferences as usize {
        let p = preferences.add(i).read_unaligned();
        if !matches!(p, PREF_HARDWARE | PREF_MINIMUM_POWER | PREF_HIGH_PERFORMANCE) {
            return E_INVALIDARG;
        }
        prefs.push(p);
    }
    let mut guard = ComObj::inner(this).adapters.lock().unwrap_or_else(|e| e.into_inner());
    guard.sort_by(|a, b| {
        let ia = &(*(a.as_ptr() as PAdapter)).inner.info;
        let ib = &(*(b.as_ptr() as PAdapter)).inner.info;
        for &pref in &prefs {
            let ord = match pref {
                PREF_HARDWARE => ib.is_hardware.cmp(&ia.is_hardware),
                PREF_MINIMUM_POWER => ib
                    .is_integrated
                    .cmp(&ia.is_integrated)
                    .then_with(|| ia.dedicated_adapter_memory.cmp(&ib.dedicated_adapter_memory)),
                PREF_HIGH_PERFORMANCE => ia
                    .is_integrated
                    .cmp(&ib.is_integrated)
                    .then_with(|| ib.dedicated_adapter_memory.cmp(&ia.dedicated_adapter_memory)),
                _ => std::cmp::Ordering::Equal,
            };
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        std::cmp::Ordering::Equal
    });
    S_OK
}

unsafe extern "win64" fn list_is_preference_supported(
    this: PAdapterList,
    preference: u32,
) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    if matches!(preference, PREF_HARDWARE | PREF_MINIMUM_POWER | PREF_HIGH_PERFORMANCE) {
        TRUE
    } else {
        FALSE
    }
}

// ---------------------------------------------------------------------------
// IDXCoreAdapterFactory (8 slots)
// ---------------------------------------------------------------------------

struct NotificationEntry {
    _object: ComPtr,
    _notification_type: u32,
    _callback: usize,
    _context: usize,
}

struct FactoryInner {
    next_cookie: AtomicU32,
    notifications: Mutex<HashMap<u32, NotificationEntry>>,
}

type PFactory = *mut ComObj<FactoryInner>;

fn factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            factory_qi as *const () as usize,
            com_add_ref::<FactoryInner> as *const () as usize,
            com_release::<FactoryInner> as *const () as usize,
            factory_create_adapter_list as *const () as usize,
            factory_get_adapter_by_luid as *const () as usize,
            factory_is_notification_type_supported as *const () as usize,
            factory_register_event_notification as *const () as usize,
            factory_unregister_event_notification as *const () as usize,
        ]
    })
}

fn new_factory() -> PFactory {
    ComObj::new(
        factory_vtbl(),
        FactoryInner {
            next_cookie: AtomicU32::new(1),
            notifications: Mutex::new(HashMap::new()),
        },
    )
}

unsafe extern "win64" fn factory_qi(
    this: PFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDXCoreAdapterFactory])
}

unsafe extern "win64" fn factory_create_adapter_list(
    this: PFactory,
    num_attributes: u32,
    filter_attributes: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || num_attributes == 0 || filter_attributes.is_null() {
        return E_INVALIDARG;
    }
    let mut attrs = Vec::with_capacity(num_attributes as usize);
    for i in 0..num_attributes as usize {
        attrs.push(filter_attributes.add(i).read_unaligned());
    }
    let matching: Vec<AdapterInfo> = enumerate_system_adapters()
        .into_iter()
        .filter(|a| a.supports_all_attributes(&attrs))
        .collect();
    let Some(f_ptr) = ComPtr::retain(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let list = new_adapter_list(f_ptr, matching);
    let hr = com_call_qi(list as *mut c_void, riid, ppv);
    ComObj::release(list);
    hr
}

unsafe extern "win64" fn factory_get_adapter_by_luid(
    this: PFactory,
    adapter_luid_ptr: *const LUID,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || adapter_luid_ptr.is_null() {
        return E_INVALIDARG;
    }
    let want = adapter_luid_ptr.read_unaligned().to_u64();
    let Some(info) = enumerate_system_adapters()
        .into_iter()
        .find(|a| a.luid.to_u64() == want)
    else {
        return E_INVALIDARG;
    };
    let Some(f_ptr) = ComPtr::retain(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let adapter = new_adapter(f_ptr, info);
    let hr = com_call_qi(adapter as *mut c_void, riid, ppv);
    ComObj::release(adapter);
    hr
}

unsafe extern "win64" fn factory_is_notification_type_supported(
    this: PFactory,
    notification_type: u32,
) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    if matches!(
        notification_type,
        NOTIFY_ADAPTER_LIST_STALE
            | NOTIFY_ADAPTER_NO_LONGER_VALID
            | NOTIFY_ADAPTER_BUDGET_CHANGE
            | NOTIFY_ADAPTER_HCP_TEARDOWN
    ) {
        TRUE
    } else {
        FALSE
    }
}

unsafe extern "win64" fn factory_register_event_notification(
    this: PFactory,
    dxcore_object: *mut c_void,
    notification_type: u32,
    callback: usize,
    callback_context: *mut c_void,
    event_cookie: *mut u32,
) -> HRESULT {
    if event_cookie.is_null() {
        return E_POINTER;
    }
    event_cookie.write_unaligned(0);
    if this.is_null()
        || dxcore_object.is_null()
        || callback == 0
        || factory_is_notification_type_supported(this, notification_type) == FALSE
    {
        return E_INVALIDARG;
    }
    let Some(obj) = ComPtr::retain(dxcore_object) else {
        return E_INVALIDARG;
    };
    let inner = ComObj::inner(this);
    let cookie = inner.next_cookie.fetch_add(1, Ordering::Relaxed);
    inner
        .notifications
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            cookie,
            NotificationEntry {
                _object: obj,
                _notification_type: notification_type,
                _callback: callback,
                _context: callback_context as usize,
            },
        );
    event_cookie.write_unaligned(cookie);
    S_OK
}

unsafe extern "win64" fn factory_unregister_event_notification(
    this: PFactory,
    event_cookie: u32,
) -> HRESULT {
    if this.is_null() || event_cookie == 0 {
        return E_INVALIDARG;
    }
    let removed = ComObj::inner(this)
        .notifications
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&event_cookie);
    if removed.is_some() { S_OK } else { DXGI_ERROR_NOT_FOUND }
}

// ---------------------------------------------------------------------------
// Exported Win64 Entry Points (`dxcore.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DXCoreCreateAdapterFactory(
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let f = new_factory();
    let hr = com_call_qi(f as *mut c_void, riid, ppv);
    ComObj::release(f);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxgi::adapter::{UMD_DRIVER_VERSION, VENDOR_APPLE};

    unsafe fn vtbl_fn<F: Copy>(obj: *mut c_void, slot: usize) -> F {
        let vtbl = *(obj as *const *const usize);
        let addr = *vtbl.add(slot);
        std::mem::transmute_copy(&addr)
    }

    #[test]
    fn dxcore_factory_and_error_paths() {
        assert!(
            crate::lookup("ext-ms-win-dxcore-l1-1-0.dll", "DXCoreCreateAdapterFactory").is_some(),
            "missing ext-ms-win-dxcore-l1-1-0.dll!DXCoreCreateAdapterFactory"
        );
        unsafe {
            // Null ppv returns E_POINTER.
            assert_eq!(DXCoreCreateAdapterFactory(&IID_IDXCoreAdapterFactory, std::ptr::null_mut()), E_POINTER);

            // Unsupported IID returns E_NOINTERFACE and zeros out pointer.
            let mut out: *mut c_void = 0x1234 as *mut c_void;
            assert_eq!(DXCoreCreateAdapterFactory(&IID_IDXCoreAdapter, &mut out), E_NOINTERFACE);
            assert!(out.is_null());

            // Valid factory creation.
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DXCoreCreateAdapterFactory(&IID_IDXCoreAdapterFactory, &mut fac), S_OK);
            assert!(!fac.is_null());

            // Invalid CreateAdapterList arguments.
            let create_list: unsafe extern "win64" fn(*mut c_void, u32, *const Guid, *const Guid, *mut *mut c_void) -> HRESULT =
                vtbl_fn(fac, 3);
            let mut list: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_list(fac, 0, &DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS, &IID_IDXCoreAdapterList, &mut list),
                E_INVALIDARG
            );
            assert_eq!(
                create_list(fac, 1, std::ptr::null(), &IID_IDXCoreAdapterList, &mut list),
                E_INVALIDARG
            );

            // Filter by D3D12_GRAPHICS + D3D12_CORE_COMPUTE.
            let attrs = [
                DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS,
                DXCORE_ADAPTER_ATTRIBUTE_D3D12_CORE_COMPUTE,
            ];
            assert_eq!(
                create_list(fac, 2, attrs.as_ptr(), &IID_IDXCoreAdapterList, &mut list),
                S_OK
            );
            assert!(!list.is_null());

            let get_count: unsafe extern "win64" fn(*mut c_void) -> u32 = vtbl_fn(list, 4);
            let is_stale: unsafe extern "win64" fn(*mut c_void) -> BOOL = vtbl_fn(list, 5);
            let is_pref: unsafe extern "win64" fn(*mut c_void, u32) -> BOOL = vtbl_fn(list, 8);
            assert_eq!(is_stale(list), FALSE);
            assert_eq!(is_pref(list, PREF_HIGH_PERFORMANCE), TRUE);
            assert_eq!(is_pref(list, 99), FALSE);

            if mtl::device().is_some() {
                assert_eq!(get_count(list), 1);
                let get_adapter: unsafe extern "win64" fn(*mut c_void, u32, *const Guid, *mut *mut c_void) -> HRESULT =
                    vtbl_fn(list, 3);
                let mut adapter: *mut c_void = std::ptr::null_mut();
                assert_eq!(get_adapter(list, 0, &IID_IDXCoreAdapter, &mut adapter), S_OK);
                assert!(!adapter.is_null());

                // Query LUID and look it up back via GetAdapterByLuid.
                let get_prop: unsafe extern "win64" fn(*mut c_void, u32, usize, *mut c_void) -> HRESULT =
                    vtbl_fn(adapter, 6);
                let mut luid = LUID::default();
                assert_eq!(get_prop(adapter, PROP_INSTANCE_LUID, 8, &mut luid as *mut _ as *mut c_void), S_OK);
                assert_eq!(luid.to_u64(), adapter_luid());

                let get_by_luid: unsafe extern "win64" fn(*mut c_void, *const LUID, *const Guid, *mut *mut c_void) -> HRESULT =
                    vtbl_fn(fac, 4);
                let mut by_luid: *mut c_void = std::ptr::null_mut();
                assert_eq!(get_by_luid(fac, &luid, &IID_IDXCoreAdapter, &mut by_luid), S_OK);
                assert!(!by_luid.is_null());
                com_call_release(by_luid);
                com_call_release(adapter);
            }

            // Unknown attribute yields 0 matching adapters.
            let fake_attr = guid("11111111-2222-3333-4444-555555555555");
            let mut empty_list: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_list(fac, 1, &fake_attr, &IID_IDXCoreAdapterList, &mut empty_list), S_OK);
            assert_eq!(get_count(empty_list), 0);
            com_call_release(empty_list);

            // Notification registration & unregistration.
            let is_notif: unsafe extern "win64" fn(*mut c_void, u32) -> BOOL = vtbl_fn(fac, 5);
            let reg: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, usize, *mut c_void, *mut u32) -> HRESULT =
                vtbl_fn(fac, 6);
            let unreg: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vtbl_fn(fac, 7);
            assert_eq!(is_notif(fac, NOTIFY_ADAPTER_BUDGET_CHANGE), TRUE);
            assert_eq!(is_notif(fac, 99), FALSE);
            let mut cookie = 0u32;
            assert_eq!(reg(fac, list, NOTIFY_ADAPTER_LIST_STALE, 0x1000, std::ptr::null_mut(), &mut cookie), S_OK);
            assert_ne!(cookie, 0);
            assert_eq!(unreg(fac, cookie), S_OK);
            assert_eq!(unreg(fac, cookie), DXGI_ERROR_NOT_FOUND);

            com_call_release(list);
            com_call_release(fac);
        }
    }

    #[test]
    fn dxcore_adapter_properties_states_and_sort() {
        unsafe {
            let fac = new_factory();
            let f_ptr = ComPtr::retain(fac as *mut c_void).unwrap();

            let integrated = AdapterInfo {
                luid: LUID::from_u64(0x1001),
                driver_version: UMD_DRIVER_VERSION,
                description: "Apple M-Series Integrated".into(),
                vendor_id: VENDOR_APPLE,
                device_id: 0x0A01,
                sub_sys_id: SUBSYS_APPLE,
                revision: REVISION_APPLE,
                dedicated_adapter_memory: 8 * (1 << 30),
                dedicated_system_memory: 0,
                shared_system_memory: 8 * (1 << 30),
                is_hardware: true,
                is_integrated: true,
                is_detachable: false,
                acg_compatible: true,
                attributes: vec![
                    DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS,
                    DXCORE_ADAPTER_ATTRIBUTE_D3D12_CORE_COMPUTE,
                ],
            };
            let discrete = AdapterInfo {
                luid: LUID::from_u64(0x2002),
                driver_version: UMD_DRIVER_VERSION,
                description: "HighPerf Discrete GPU".into(),
                vendor_id: VENDOR_APPLE,
                device_id: 0x0A02,
                sub_sys_id: SUBSYS_APPLE,
                revision: REVISION_APPLE,
                dedicated_adapter_memory: 24 * (1 << 30),
                dedicated_system_memory: 0,
                shared_system_memory: 8 * (1 << 30),
                is_hardware: true,
                is_integrated: false,
                is_detachable: false,
                acg_compatible: true,
                attributes: vec![DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS],
            };

            let list = new_adapter_list(f_ptr, vec![integrated, discrete]) as *mut c_void;
            let sort: unsafe extern "win64" fn(*mut c_void, u32, *const u32) -> HRESULT =
                vtbl_fn(list, 7);
            let get_adapter: unsafe extern "win64" fn(*mut c_void, u32, *const Guid, *mut *mut c_void) -> HRESULT =
                vtbl_fn(list, 3);

            // Sort HighPerformance puts discrete first.
            let hp = [PREF_HIGH_PERFORMANCE];
            assert_eq!(sort(list, 1, hp.as_ptr()), S_OK);
            let mut a0: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_adapter(list, 0, &IID_IDXCoreAdapter, &mut a0), S_OK);
            let get_prop: unsafe extern "win64" fn(*mut c_void, u32, usize, *mut c_void) -> HRESULT =
                vtbl_fn(a0, 6);
            let get_prop_size: unsafe extern "win64" fn(*mut c_void, u32, *mut usize) -> HRESULT =
                vtbl_fn(a0, 7);
            let mut luid = LUID::default();
            assert_eq!(get_prop(a0, PROP_INSTANCE_LUID, 8, &mut luid as *mut _ as *mut c_void), S_OK);
            assert_eq!(luid.to_u64(), 0x2002);
            com_call_release(a0);

            // Sort MinimumPower puts integrated first.
            let mp = [PREF_MINIMUM_POWER];
            assert_eq!(sort(list, 1, mp.as_ptr()), S_OK);
            let mut a1: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_adapter(list, 0, &IID_IDXCoreAdapter, &mut a1), S_OK);

            // Check properties on integrated adapter.
            let is_valid: unsafe extern "win64" fn(*mut c_void) -> BOOL = vtbl_fn(a1, 3);
            let is_attr: unsafe extern "win64" fn(*mut c_void, *const Guid) -> BOOL = vtbl_fn(a1, 4);
            let is_prop: unsafe extern "win64" fn(*mut c_void, u32) -> BOOL = vtbl_fn(a1, 5);
            let is_qstate: unsafe extern "win64" fn(*mut c_void, u32) -> BOOL = vtbl_fn(a1, 8);
            let qstate: unsafe extern "win64" fn(*mut c_void, u32, usize, *const c_void, usize, *mut c_void) -> HRESULT =
                vtbl_fn(a1, 9);
            let is_sstate: unsafe extern "win64" fn(*mut c_void, u32) -> BOOL = vtbl_fn(a1, 10);
            let sstate: unsafe extern "win64" fn(*mut c_void, u32, usize, *const c_void, usize, *const c_void) -> HRESULT =
                vtbl_fn(a1, 11);
            let get_fac: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
                vtbl_fn(a1, 12);

            assert_eq!(is_valid(a1), TRUE);
            assert_eq!(is_attr(a1, &DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS), TRUE);
            assert_eq!(is_attr(a1, &DXCORE_ADAPTER_ATTRIBUTE_D3D12_CORE_COMPUTE), TRUE);
            assert_eq!(is_attr(a1, &DXCORE_ADAPTER_ATTRIBUTE_D3D11_GRAPHICS), FALSE);
            assert_eq!(is_prop(a1, PROP_DRIVER_DESCRIPTION), TRUE);
            assert_eq!(is_prop(a1, 999), FALSE);

            let mut desc_len = 0usize;
            assert_eq!(get_prop_size(a1, PROP_DRIVER_DESCRIPTION, &mut desc_len), S_OK);
            let mut desc_buf = vec![0xAAu8; desc_len];
            // Too-small buffer zeros first byte and returns E_INVALIDARG.
            assert_eq!(get_prop(a1, PROP_DRIVER_DESCRIPTION, 2, desc_buf.as_mut_ptr() as *mut c_void), E_INVALIDARG);
            assert_eq!(desc_buf[0], 0);
            assert_eq!(get_prop(a1, PROP_DRIVER_DESCRIPTION, desc_len, desc_buf.as_mut_ptr() as *mut c_void), S_OK);
            assert_eq!(&desc_buf[..desc_len - 1], b"Apple M-Series Integrated");
            assert_eq!(desc_buf[desc_len - 1], 0);

            let mut hw = DXCoreHardwareID::default();
            assert_eq!(get_prop(a1, PROP_HARDWARE_ID, 16, &mut hw as *mut _ as *mut c_void), S_OK);
            assert_eq!(hw.vendor_id, VENDOR_APPLE);
            assert_eq!(hw.device_id, 0x0A01);

            let mut is_hw = 0u8;
            let mut is_int = 0u8;
            assert_eq!(get_prop(a1, PROP_IS_HARDWARE, 1, &mut is_hw as *mut _ as *mut c_void), S_OK);
            assert_eq!(get_prop(a1, PROP_IS_INTEGRATED, 1, &mut is_int as *mut _ as *mut c_void), S_OK);
            assert_eq!(is_hw, 1);
            assert_eq!(is_int, 1);

            // QueryState / SetState for memory budget and driver update.
            assert_eq!(is_qstate(a1, STATE_ADAPTER_MEMORY_BUDGET), TRUE);
            assert_eq!(is_sstate(a1, STATE_ADAPTER_MEMORY_BUDGET), TRUE);
            let mut upd = 1u8;
            assert_eq!(qstate(a1, STATE_IS_DRIVER_UPDATE_IN_PROGRESS, 0, std::ptr::null(), 1, &mut upd as *mut _ as *mut c_void), S_OK);
            assert_eq!(upd, 0);

            let seg = DXCoreAdapterMemoryBudgetNodeSegmentGroup {
                node_index: 0,
                segment_group: SEGMENT_GROUP_LOCAL,
            };
            let mut budget = DXCoreAdapterMemoryBudget::default();
            assert_eq!(
                qstate(
                    a1,
                    STATE_ADAPTER_MEMORY_BUDGET,
                    std::mem::size_of::<DXCoreAdapterMemoryBudgetNodeSegmentGroup>(),
                    &seg as *const _ as *const c_void,
                    std::mem::size_of::<DXCoreAdapterMemoryBudget>(),
                    &mut budget as *mut _ as *mut c_void,
                ),
                S_OK
            );
            assert!(budget.budget > 0);

            let want_res = (budget.available_for_reservation / 2).max(1);
            assert_eq!(
                sstate(
                    a1,
                    STATE_ADAPTER_MEMORY_BUDGET,
                    std::mem::size_of::<DXCoreAdapterMemoryBudgetNodeSegmentGroup>(),
                    &seg as *const _ as *const c_void,
                    8,
                    &want_res as *const _ as *const c_void,
                ),
                S_OK
            );
            assert_eq!(
                qstate(
                    a1,
                    STATE_ADAPTER_MEMORY_BUDGET,
                    std::mem::size_of::<DXCoreAdapterMemoryBudgetNodeSegmentGroup>(),
                    &seg as *const _ as *const c_void,
                    std::mem::size_of::<DXCoreAdapterMemoryBudget>(),
                    &mut budget as *mut _ as *mut c_void,
                ),
                S_OK
            );
            assert_eq!(budget.current_reservation, want_res);

            // GetFactory returns canonical parent factory.
            let mut parent_fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_fac(a1, &IID_IDXCoreAdapterFactory, &mut parent_fac), S_OK);
            assert_eq!(parent_fac, fac as *mut c_void);
            com_call_release(parent_fac);

            com_call_release(a1);
            com_call_release(list);
            ComObj::release(fac);
        }
    }
}
