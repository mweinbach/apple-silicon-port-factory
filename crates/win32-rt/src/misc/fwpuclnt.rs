// Ported from Wine 11.23 dlls/fwpuclnt/ (LGPL-2.1-or-later)
//! `fwpuclnt.dll`: Windows Filtering Platform (WFP) management API.
//!
//! Provides a real in-memory WFP engine, transaction management, sublayer /
//! provider / callout / filter / provider-context tables, enumeration handles,
//! `FwpmFreeMemory0` heap memory management, `FwpmGetAppIdFromFileName0`,
//! and documented status codes for kernel-only IPsec/ALE/IKE operations.

use crate::com::Guid;
use crate::strings::{read_wide_z, to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{BOOL, DWORD, FALSE, HANDLE, LPCWSTR, LPVOID, TRUE};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & WFP error codes (winerror.h / fwpstypes.h)
// ---------------------------------------------------------------------------

const ERROR_SUCCESS: DWORD = 0;
const ERROR_NOT_ENOUGH_MEMORY: DWORD = 8;
const ERROR_NOT_SUPPORTED: DWORD = 50;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const RPC_S_CANNOT_SUPPORT: DWORD = 1764;

const FWP_E_CALLOUT_NOT_FOUND: DWORD = 0x8032_0001;
const FWP_E_FILTER_NOT_FOUND: DWORD = 0x8032_0003;
const FWP_E_LAYER_NOT_FOUND: DWORD = 0x8032_0004;
const FWP_E_PROVIDER_NOT_FOUND: DWORD = 0x8032_0005;
const FWP_E_PROVIDER_CONTEXT_NOT_FOUND: DWORD = 0x8032_0006;
const FWP_E_SUBLAYER_NOT_FOUND: DWORD = 0x8032_0007;
const FWP_E_NOT_FOUND: DWORD = 0x8032_0008;
const FWP_E_ALREADY_EXISTS: DWORD = 0x8032_0009;
const FWP_E_NO_TXN_IN_PROGRESS: DWORD = 0x8032_000D;
const FWP_E_TXN_IN_PROGRESS: DWORD = 0x8032_000E;
const FWP_E_SESSION_ABORTED: DWORD = 0x8032_0010;
const FWP_E_NULL_POINTER: DWORD = 0x8032_001C;
const FWP_E_INVALID_ENUMERATOR: DWORD = 0x8032_001D;

const FWP_EMPTY: u32 = 0;
const FWP_UINT8: u32 = 1;
const FWP_UINT16: u32 = 2;
const FWP_UINT32: u32 = 3;
const FWP_UINT64: u32 = 4;
const FWP_INT8: u32 = 5;
const FWP_INT16: u32 = 6;
const FWP_INT32: u32 = 7;
const FWP_INT64: u32 = 8;

const WSAEFAULT: i32 = 10014;
const WSAEMSGSIZE: i32 = 10040;
const SOCKET_ERROR: i32 = -1;

// ---------------------------------------------------------------------------
// ABI structures (fwptypes.h / fwpmtypes.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FwpByteBlob {
    pub size: u32,
    pub data: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FwpmDisplayData0 {
    pub name: *mut u16,
    pub description: *mut u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FwpmSubLayer0 {
    pub sub_layer_key: Guid,
    pub display_data: FwpmDisplayData0,
    pub flags: u32,
    pub provider_key: *mut Guid,
    pub provider_data: FwpByteBlob,
    pub weight: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FwpmProvider0 {
    pub provider_key: Guid,
    pub display_data: FwpmDisplayData0,
    pub flags: u32,
    pub provider_data: FwpByteBlob,
    pub service_name: *mut u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FwpmCallout0 {
    pub callout_key: Guid,
    pub display_data: FwpmDisplayData0,
    pub flags: u32,
    pub provider_key: *mut Guid,
    pub provider_data: FwpByteBlob,
    pub applicable_layer: Guid,
    pub callout_id: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FwpmFilter0Header {
    pub filter_key: Guid,
    pub display_data: FwpmDisplayData0,
    pub flags: u32,
    pub provider_key: *mut Guid,
    pub provider_data: FwpByteBlob,
    pub layer_key: Guid,
    pub sub_layer_key: Guid,
    pub weight_type: u32,
    pub weight_val: u64,
    pub num_filter_conditions: u32,
    pub filter_condition: LPVOID,
    pub action_type: u32,
    pub action_key: Guid,
    // 16-byte `union { UINT64 rawContext; GUID providerContextKey; }` at offset 152..168
    pub raw_context: u64,
    pub raw_context_hi: u64,
    pub reserved: *mut Guid,
    pub filter_id: u64,
    pub effective_weight_type: u32,
    pub effective_weight_val: u64,
}
const _: () = assert!(std::mem::size_of::<FwpmFilter0Header>() == 200);
const _: () = assert!(std::mem::offset_of!(FwpmFilter0Header, filter_id) == 176);
const _: () = assert!(std::mem::offset_of!(FwpmFilter0Header, effective_weight_type) == 184);

// ---------------------------------------------------------------------------
// In-memory WFP engine state
// ---------------------------------------------------------------------------

static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x4657_0001);
static NEXT_FILTER_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_CALLOUT_ID: AtomicU64 = AtomicU64::new(1);

fn alloc_handle() -> HANDLE {
    NEXT_HANDLE.fetch_add(4, Ordering::Relaxed) as HANDLE
}

#[derive(Clone)]
struct StoredSubLayer {
    key: Guid,
    name: String,
    description: String,
    flags: u32,
    weight: u16,
}

#[derive(Clone)]
struct StoredProvider {
    key: Guid,
    name: String,
    description: String,
    flags: u32,
    service_name: String,
}

#[derive(Clone)]
struct StoredCallout {
    key: Guid,
    id: u32,
    name: String,
    description: String,
    flags: u32,
    applicable_layer: Guid,
}

#[derive(Clone)]
struct StoredFilter {
    key: Guid,
    id: u64,
    name: String,
    description: String,
    flags: u32,
    layer_key: Guid,
    sub_layer_key: Guid,
    action_type: u32,
    raw_context: u64,
}

struct EnumCursor<T> {
    engine: usize,
    items: Vec<T>,
    pos: usize,
}

#[derive(Default)]
struct EngineSession {
    in_txn: bool,
    options: BTreeMap<u32, (u32, u64)>,
}

#[derive(Default)]
struct WfpState {
    engines: BTreeMap<usize, EngineSession>,
    sublayers: Vec<StoredSubLayer>,
    providers: Vec<StoredProvider>,
    callouts: Vec<StoredCallout>,
    filters: Vec<StoredFilter>,
    filter_enums: BTreeMap<usize, EnumCursor<StoredFilter>>,
    sublayer_enums: BTreeMap<usize, EnumCursor<StoredSubLayer>>,
    provider_enums: BTreeMap<usize, EnumCursor<StoredProvider>>,
    callout_enums: BTreeMap<usize, EnumCursor<StoredCallout>>,
    empty_enums: BTreeMap<usize, usize>,
    subscriptions: BTreeMap<usize, usize>,
}

fn wfp() -> &'static Mutex<WfpState> {
    static STATE: OnceLock<Mutex<WfpState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(WfpState::default()))
}

fn engine_valid(st: &WfpState, h: HANDLE) -> bool {
    !h.is_null() && st.engines.contains_key(&(h as usize))
}

/// Allocate a `FwpmSubLayer0` + strings in a single `crate::heap::alloc` block so
/// a single `FwpmFreeMemory0` frees everything cleanly.
unsafe fn alloc_sublayer_block(sl: &StoredSubLayer) -> *mut FwpmSubLayer0 {
    let name_w = to_wide_z(&sl.name);
    let desc_w = to_wide_z(&sl.description);
    let hdr_sz = std::mem::size_of::<FwpmSubLayer0>();
    let total = hdr_sz + (name_w.len() + desc_w.len()) * 2;
    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        return std::ptr::null_mut();
    }
    let name_ptr = base.add(hdr_sz) as *mut u16;
    for (i, &u) in name_w.iter().enumerate() {
        std::ptr::write_unaligned(name_ptr.add(i), u);
    }
    let desc_ptr = base.add(hdr_sz + name_w.len() * 2) as *mut u16;
    for (i, &u) in desc_w.iter().enumerate() {
        std::ptr::write_unaligned(desc_ptr.add(i), u);
    }
    let out = FwpmSubLayer0 {
        sub_layer_key: sl.key,
        display_data: FwpmDisplayData0 {
            name: name_ptr,
            description: desc_ptr,
        },
        flags: sl.flags,
        provider_key: std::ptr::null_mut(),
        provider_data: FwpByteBlob {
            size: 0,
            data: std::ptr::null_mut(),
        },
        weight: sl.weight,
    };
    std::ptr::write_unaligned(base as *mut FwpmSubLayer0, out);
    base as *mut FwpmSubLayer0
}

unsafe fn alloc_filter_block(f: &StoredFilter) -> *mut FwpmFilter0Header {
    let name_w = to_wide_z(&f.name);
    let desc_w = to_wide_z(&f.description);
    let hdr_sz = std::mem::size_of::<FwpmFilter0Header>();
    let total = hdr_sz + (name_w.len() + desc_w.len()) * 2;
    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        return std::ptr::null_mut();
    }
    let name_ptr = base.add(hdr_sz) as *mut u16;
    for (i, &u) in name_w.iter().enumerate() {
        std::ptr::write_unaligned(name_ptr.add(i), u);
    }
    let desc_ptr = base.add(hdr_sz + name_w.len() * 2) as *mut u16;
    for (i, &u) in desc_w.iter().enumerate() {
        std::ptr::write_unaligned(desc_ptr.add(i), u);
    }
    let out = FwpmFilter0Header {
        filter_key: f.key,
        display_data: FwpmDisplayData0 {
            name: name_ptr,
            description: desc_ptr,
        },
        flags: f.flags,
        provider_key: std::ptr::null_mut(),
        provider_data: FwpByteBlob {
            size: 0,
            data: std::ptr::null_mut(),
        },
        layer_key: f.layer_key,
        sub_layer_key: f.sub_layer_key,
        weight_type: 0,
        weight_val: 0,
        num_filter_conditions: 0,
        filter_condition: std::ptr::null_mut(),
        action_type: f.action_type,
        action_key: Guid::ZERO,
        raw_context: f.raw_context,
        raw_context_hi: 0,
        reserved: std::ptr::null_mut(),
        filter_id: f.id,
        effective_weight_type: 0,
        effective_weight_val: 0,
    };
    std::ptr::write_unaligned(base as *mut FwpmFilter0Header, out);
    base as *mut FwpmFilter0Header
}

unsafe fn alloc_filter_array_block(items: &[StoredFilter]) -> *mut *mut FwpmFilter0Header {
    let align8 = |n: usize| (n + 7) & !7;
    let ptrs_sz = items.len() * std::mem::size_of::<*mut FwpmFilter0Header>();
    let hdr_sz = std::mem::size_of::<FwpmFilter0Header>();
    let mut total = align8(ptrs_sz);
    let mut wide_pairs = Vec::with_capacity(items.len());
    for f in items {
        let nw = to_wide_z(&f.name);
        let dw = to_wide_z(&f.description);
        total += align8(hdr_sz + (nw.len() + dw.len()) * 2);
        wide_pairs.push((nw, dw));
    }
    let base = crate::heap::alloc(total.max(8), true) as *mut u8;
    if base.is_null() {
        return std::ptr::null_mut();
    }
    let arr = base as *mut *mut FwpmFilter0Header;
    let mut off = align8(ptrs_sz);
    for (idx, (f, (nw, dw))) in items.iter().zip(wide_pairs.iter()).enumerate() {
        let item_ptr = base.add(off) as *mut FwpmFilter0Header;
        let name_ptr = base.add(off + hdr_sz) as *mut u16;
        for (i, &u) in nw.iter().enumerate() {
            std::ptr::write_unaligned(name_ptr.add(i), u);
        }
        let desc_ptr = base.add(off + hdr_sz + nw.len() * 2) as *mut u16;
        for (i, &u) in dw.iter().enumerate() {
            std::ptr::write_unaligned(desc_ptr.add(i), u);
        }
        let out = FwpmFilter0Header {
            filter_key: f.key,
            display_data: FwpmDisplayData0 {
                name: name_ptr,
                description: desc_ptr,
            },
            flags: f.flags,
            provider_key: std::ptr::null_mut(),
            provider_data: FwpByteBlob {
                size: 0,
                data: std::ptr::null_mut(),
            },
            layer_key: f.layer_key,
            sub_layer_key: f.sub_layer_key,
            weight_type: 0,
            weight_val: 0,
            num_filter_conditions: 0,
            filter_condition: std::ptr::null_mut(),
            action_type: f.action_type,
            action_key: Guid::ZERO,
            raw_context: f.raw_context,
            raw_context_hi: 0,
            reserved: std::ptr::null_mut(),
            filter_id: f.id,
            effective_weight_type: 0,
            effective_weight_val: 0,
        };
        std::ptr::write_unaligned(item_ptr, out);
        std::ptr::write_unaligned(arr.add(idx), item_ptr);
        off += align8(hdr_sz + (nw.len() + dw.len()) * 2);
    }
    arr
}

// ---------------------------------------------------------------------------
// Core Engine, Memory, Transactions, AppId
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn FwpmFreeMemory0(p: *mut LPVOID) {
    if p.is_null() {
        return;
    }
    let ptr = std::ptr::read_unaligned(p);
    if !ptr.is_null() {
        crate::heap::free(ptr);
        std::ptr::write_unaligned(p, std::ptr::null_mut());
    }
}

pub unsafe extern "win64" fn FwpsFreeMemory0(p: *mut LPVOID) {
    FwpmFreeMemory0(p);
}

pub unsafe extern "win64" fn FwpmEngineOpen0(
    _server_name: LPCWSTR,
    _authn_service: u32,
    _auth_identity: LPVOID,
    _session: LPVOID,
    engine_handle: *mut HANDLE,
) -> DWORD {
    if engine_handle.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let h = alloc_handle();
    wfp()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .engines
        .insert(h as usize, EngineSession::default());
    std::ptr::write_unaligned(engine_handle, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmEngineClose0(engine_handle: HANDLE) -> DWORD {
    if engine_handle.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let key = engine_handle as usize;
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if st.engines.remove(&key).is_none() {
        return FWP_E_SESSION_ABORTED;
    }
    st.filter_enums.retain(|_, v| v.engine != key);
    st.sublayer_enums.retain(|_, v| v.engine != key);
    st.provider_enums.retain(|_, v| v.engine != key);
    st.callout_enums.retain(|_, v| v.engine != key);
    st.empty_enums.retain(|_, &mut eng| eng != key);
    st.subscriptions.retain(|_, &mut eng| eng != key);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmEngineGetOption0(
    engine_handle: HANDLE,
    option: u32,
    value: *mut LPVOID,
) -> DWORD {
    if value.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    let Some(eng) = st.engines.get(&(engine_handle as usize)) else {
        return FWP_E_SESSION_ABORTED;
    };
    let (ty, v) = eng.options.get(&option).copied().unwrap_or((FWP_UINT32, 0));
    let alloc_sz = if ty == FWP_UINT64 || ty == FWP_INT64 { 24 } else { 16 };
    let mem = crate::heap::alloc(alloc_sz, true) as *mut u8;
    if mem.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::write_unaligned(mem as *mut u32, ty);
    match ty {
        FWP_EMPTY => {}
        FWP_UINT8 | FWP_INT8 => std::ptr::write_unaligned(mem.add(8), v as u8),
        FWP_UINT16 | FWP_INT16 => std::ptr::write_unaligned(mem.add(8) as *mut u16, v as u16),
        FWP_UINT32 | FWP_INT32 => std::ptr::write_unaligned(mem.add(8) as *mut u32, v as u32),
        FWP_UINT64 | FWP_INT64 => {
            let val_ptr = mem.add(16) as *mut u64;
            std::ptr::write_unaligned(val_ptr, v);
            std::ptr::write_unaligned(mem.add(8) as *mut *mut u64, val_ptr);
        }
        _ => std::ptr::write_unaligned(mem.add(8) as *mut u32, v as u32),
    }
    std::ptr::write_unaligned(value, mem as LPVOID);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmEngineSetOption0(
    engine_handle: HANDLE,
    option: u32,
    new_value: *const u8,
) -> DWORD {
    if new_value.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let ty = std::ptr::read_unaligned(new_value as *const u32);
    let val = match ty {
        FWP_EMPTY => 0u64,
        FWP_UINT8 | FWP_INT8 => std::ptr::read_unaligned(new_value.add(8)) as u64,
        FWP_UINT16 | FWP_INT16 => std::ptr::read_unaligned(new_value.add(8) as *const u16) as u64,
        FWP_UINT32 | FWP_INT32 => std::ptr::read_unaligned(new_value.add(8) as *const u32) as u64,
        FWP_UINT64 | FWP_INT64 => {
            let ptr = std::ptr::read_unaligned(new_value.add(8) as *const *const u64);
            if ptr.is_null() {
                return FWP_E_NULL_POINTER;
            }
            std::ptr::read_unaligned(ptr)
        }
        _ => return ERROR_INVALID_PARAMETER,
    };
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    let Some(eng) = st.engines.get_mut(&(engine_handle as usize)) else {
        return FWP_E_SESSION_ABORTED;
    };
    eng.options.insert(option, (ty, val));
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmEngineGetSecurityInfo0(
    engine_handle: HANDLE,
    _security_info: DWORD,
    _sid_owner: *mut LPVOID,
    _sid_group: *mut LPVOID,
    _dacl: *mut LPVOID,
    _sacl: *mut LPVOID,
    security_descriptor: *mut LPVOID,
) -> DWORD {
    let st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    if !security_descriptor.is_null() {
        std::ptr::write_unaligned(security_descriptor, std::ptr::null_mut());
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn FwpmEngineSetSecurityInfo0(
    engine_handle: HANDLE,
    _security_info: DWORD,
    _sid_owner: LPVOID,
    _sid_group: LPVOID,
    _dacl: LPVOID,
    _sacl: LPVOID,
) -> DWORD {
    let st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn FwpmTransactionBegin0(engine_handle: HANDLE, _flags: u32) -> DWORD {
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    let Some(eng) = st.engines.get_mut(&(engine_handle as usize)) else {
        return FWP_E_SESSION_ABORTED;
    };
    if eng.in_txn {
        return FWP_E_TXN_IN_PROGRESS;
    }
    eng.in_txn = true;
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmTransactionCommit0(engine_handle: HANDLE) -> DWORD {
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    let Some(eng) = st.engines.get_mut(&(engine_handle as usize)) else {
        return FWP_E_SESSION_ABORTED;
    };
    if !eng.in_txn {
        return FWP_E_NO_TXN_IN_PROGRESS;
    }
    eng.in_txn = false;
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmTransactionAbort0(engine_handle: HANDLE) -> DWORD {
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    let Some(eng) = st.engines.get_mut(&(engine_handle as usize)) else {
        return FWP_E_SESSION_ABORTED;
    };
    if !eng.in_txn {
        return FWP_E_NO_TXN_IN_PROGRESS;
    }
    eng.in_txn = false;
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmGetAppIdFromFileName0(
    file_name: LPCWSTR,
    app_id: *mut *mut FwpByteBlob,
) -> DWORD {
    if file_name.is_null() || app_id.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let raw = read_wide_z(file_name, DEFAULT_MAX_STR_LEN);
    if raw.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let normalized = format!("\\device\\harddiskvolume1\\{}", raw.to_ascii_lowercase());
    let wide = to_wide_z(&normalized);
    let data_bytes = wide.len() * 2;
    let hdr_sz = std::mem::size_of::<FwpByteBlob>();
    let base = crate::heap::alloc(hdr_sz + data_bytes, true) as *mut u8;
    if base.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let data_ptr = base.add(hdr_sz);
    let wdst = data_ptr as *mut u16;
    for (i, &u) in wide.iter().enumerate() {
        std::ptr::write_unaligned(wdst.add(i), u);
    }
    std::ptr::write_unaligned(
        base as *mut FwpByteBlob,
        FwpByteBlob {
            size: data_bytes as u32,
            data: data_ptr,
        },
    );
    std::ptr::write_unaligned(app_id, base as *mut FwpByteBlob);
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// SubLayers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn FwpmSubLayerAdd0(
    engine_handle: HANDLE,
    sub_layer: *const FwpmSubLayer0,
    _sd: LPVOID,
) -> DWORD {
    if sub_layer.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let sl = std::ptr::read_unaligned(sub_layer);
    let key = if sl.sub_layer_key == Guid::ZERO {
        Guid::from_bytes(crate::misc::new_guid())
    } else {
        sl.sub_layer_key
    };
    let name = read_wide_z(sl.display_data.name, DEFAULT_MAX_STR_LEN);
    let description = read_wide_z(sl.display_data.description, DEFAULT_MAX_STR_LEN);
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    if st.sublayers.iter().any(|x| x.key == key) {
        return FWP_E_ALREADY_EXISTS;
    }
    st.sublayers.push(StoredSubLayer {
        key,
        name,
        description,
        flags: sl.flags,
        weight: sl.weight,
    });
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmSubLayerGetByKey0(
    engine_handle: HANDLE,
    key: *const Guid,
    sub_layer: *mut *mut FwpmSubLayer0,
) -> DWORD {
    if key.is_null() || sub_layer.is_null() {
        return FWP_E_NULL_POINTER;
    }
    std::ptr::write_unaligned(sub_layer, std::ptr::null_mut());
    let g = std::ptr::read_unaligned(key);
    let found = {
        let st = wfp().lock().unwrap_or_else(|e| e.into_inner());
        if !engine_valid(&st, engine_handle) {
            return FWP_E_SESSION_ABORTED;
        }
        st.sublayers.iter().find(|x| x.key == g).cloned()
    };
    let Some(sl) = found else {
        return FWP_E_SUBLAYER_NOT_FOUND;
    };
    let ptr = alloc_sublayer_block(&sl);
    if ptr.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::write_unaligned(sub_layer, ptr);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmSubLayerDeleteByKey0(
    engine_handle: HANDLE,
    key: *const Guid,
) -> DWORD {
    if key.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let g = std::ptr::read_unaligned(key);
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    let before = st.sublayers.len();
    st.sublayers.retain(|x| x.key != g);
    if st.sublayers.len() == before {
        FWP_E_SUBLAYER_NOT_FOUND
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn FwpmSubLayerCreateEnumHandle0(
    engine_handle: HANDLE,
    _enum_template: LPVOID,
    enum_handle: *mut HANDLE,
) -> DWORD {
    if enum_handle.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    let h = alloc_handle();
    let items = st.sublayers.clone();
    st.sublayer_enums.insert(
        h as usize,
        EnumCursor {
            engine: engine_handle as usize,
            items,
            pos: 0,
        },
    );
    std::ptr::write_unaligned(enum_handle, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmSubLayerEnum0(
    engine_handle: HANDLE,
    enum_handle: HANDLE,
    num_entries_requested: u32,
    entries: *mut *mut *mut FwpmSubLayer0,
    num_entries_returned: *mut u32,
) -> DWORD {
    if entries.is_null() || num_entries_returned.is_null() {
        return FWP_E_NULL_POINTER;
    }
    std::ptr::write_unaligned(entries, std::ptr::null_mut());
    std::ptr::write_unaligned(num_entries_returned, 0);
    let slice = {
        let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
        if !engine_valid(&st, engine_handle) {
            return FWP_E_SESSION_ABORTED;
        }
        let Some(cur) = st.sublayer_enums.get_mut(&(enum_handle as usize)) else {
            return FWP_E_INVALID_ENUMERATOR;
        };
        let avail = cur.items.len().saturating_sub(cur.pos);
        let take = avail.min(num_entries_requested as usize);
        let out = cur.items[cur.pos..cur.pos + take].to_vec();
        cur.pos += take;
        out
    };
    if slice.is_empty() {
        return ERROR_SUCCESS;
    }
    let align8 = |n: usize| (n + 7) & !7;
    let ptrs_sz = slice.len() * std::mem::size_of::<*mut FwpmSubLayer0>();
    let hdr_sz = std::mem::size_of::<FwpmSubLayer0>();
    let mut total = align8(ptrs_sz);
    let mut wide_pairs = Vec::with_capacity(slice.len());
    for sl in &slice {
        let nw = to_wide_z(&sl.name);
        let dw = to_wide_z(&sl.description);
        total += align8(hdr_sz + (nw.len() + dw.len()) * 2);
        wide_pairs.push((nw, dw));
    }
    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let arr = base as *mut *mut FwpmSubLayer0;
    let mut off = align8(ptrs_sz);
    for (i, (sl, (nw, dw))) in slice.iter().zip(wide_pairs.iter()).enumerate() {
        let slot = base.add(off) as *mut FwpmSubLayer0;
        let name_ptr = base.add(off + hdr_sz) as *mut u16;
        for (j, &u) in nw.iter().enumerate() {
            std::ptr::write_unaligned(name_ptr.add(j), u);
        }
        let desc_ptr = base.add(off + hdr_sz + nw.len() * 2) as *mut u16;
        for (j, &u) in dw.iter().enumerate() {
            std::ptr::write_unaligned(desc_ptr.add(j), u);
        }
        std::ptr::write_unaligned(
            slot,
            FwpmSubLayer0 {
                sub_layer_key: sl.key,
                display_data: FwpmDisplayData0 {
                    name: name_ptr,
                    description: desc_ptr,
                },
                flags: sl.flags,
                provider_key: std::ptr::null_mut(),
                provider_data: FwpByteBlob {
                    size: 0,
                    data: std::ptr::null_mut(),
                },
                weight: sl.weight,
            },
        );
        std::ptr::write_unaligned(arr.add(i), slot);
        off += align8(hdr_sz + (nw.len() + dw.len()) * 2);
    }
    std::ptr::write_unaligned(entries, arr);
    std::ptr::write_unaligned(num_entries_returned, slice.len() as u32);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmSubLayerDestroyEnumHandle0(
    engine_handle: HANDLE,
    enum_handle: HANDLE,
) -> DWORD {
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    if st.sublayer_enums.remove(&(enum_handle as usize)).is_some() {
        ERROR_SUCCESS
    } else {
        FWP_E_INVALID_ENUMERATOR
    }
}

// ---------------------------------------------------------------------------
// Filters
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn FwpmFilterAdd0(
    engine_handle: HANDLE,
    filter: *const FwpmFilter0Header,
    _sd: LPVOID,
    id: *mut u64,
) -> DWORD {
    if filter.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let f = std::ptr::read_unaligned(filter);
    let key = if f.filter_key == Guid::ZERO {
        Guid::from_bytes(crate::misc::new_guid())
    } else {
        f.filter_key
    };
    let name = read_wide_z(f.display_data.name, DEFAULT_MAX_STR_LEN);
    let description = read_wide_z(f.display_data.description, DEFAULT_MAX_STR_LEN);
    let filter_id = NEXT_FILTER_ID.fetch_add(1, Ordering::Relaxed);
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    if st.filters.iter().any(|x| x.key == key) {
        return FWP_E_ALREADY_EXISTS;
    }
    st.filters.push(StoredFilter {
        key,
        id: filter_id,
        name,
        description,
        flags: f.flags,
        layer_key: f.layer_key,
        sub_layer_key: f.sub_layer_key,
        action_type: f.action_type,
        raw_context: f.raw_context,
    });
    if !id.is_null() {
        std::ptr::write_unaligned(id, filter_id);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmFilterGetById0(
    engine_handle: HANDLE,
    id: u64,
    filter: *mut *mut FwpmFilter0Header,
) -> DWORD {
    if filter.is_null() {
        return FWP_E_NULL_POINTER;
    }
    std::ptr::write_unaligned(filter, std::ptr::null_mut());
    let found = {
        let st = wfp().lock().unwrap_or_else(|e| e.into_inner());
        if !engine_valid(&st, engine_handle) {
            return FWP_E_SESSION_ABORTED;
        }
        st.filters.iter().find(|x| x.id == id).cloned()
    };
    let Some(f) = found else {
        return FWP_E_FILTER_NOT_FOUND;
    };
    let ptr = alloc_filter_block(&f);
    if ptr.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::write_unaligned(filter, ptr);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmFilterGetByKey0(
    engine_handle: HANDLE,
    key: *const Guid,
    filter: *mut *mut FwpmFilter0Header,
) -> DWORD {
    if key.is_null() || filter.is_null() {
        return FWP_E_NULL_POINTER;
    }
    std::ptr::write_unaligned(filter, std::ptr::null_mut());
    let g = std::ptr::read_unaligned(key);
    let found = {
        let st = wfp().lock().unwrap_or_else(|e| e.into_inner());
        if !engine_valid(&st, engine_handle) {
            return FWP_E_SESSION_ABORTED;
        }
        st.filters.iter().find(|x| x.key == g).cloned()
    };
    let Some(f) = found else {
        return FWP_E_FILTER_NOT_FOUND;
    };
    let ptr = alloc_filter_block(&f);
    if ptr.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::write_unaligned(filter, ptr);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmFilterDeleteById0(engine_handle: HANDLE, id: u64) -> DWORD {
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    let before = st.filters.len();
    st.filters.retain(|x| x.id != id);
    if st.filters.len() == before {
        FWP_E_FILTER_NOT_FOUND
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn FwpmFilterDeleteByKey0(
    engine_handle: HANDLE,
    key: *const Guid,
) -> DWORD {
    if key.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let g = std::ptr::read_unaligned(key);
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    let before = st.filters.len();
    st.filters.retain(|x| x.key != g);
    if st.filters.len() == before {
        FWP_E_FILTER_NOT_FOUND
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn FwpmFilterCreateEnumHandle0(
    engine_handle: HANDLE,
    _enum_template: LPVOID,
    enum_handle: *mut HANDLE,
) -> DWORD {
    if enum_handle.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    let h = alloc_handle();
    let items = st.filters.clone();
    st.filter_enums.insert(
        h as usize,
        EnumCursor {
            engine: engine_handle as usize,
            items,
            pos: 0,
        },
    );
    std::ptr::write_unaligned(enum_handle, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmFilterEnum0(
    engine_handle: HANDLE,
    enum_handle: HANDLE,
    num_entries_requested: u32,
    entries: *mut *mut *mut FwpmFilter0Header,
    num_entries_returned: *mut u32,
) -> DWORD {
    if entries.is_null() || num_entries_returned.is_null() {
        return FWP_E_NULL_POINTER;
    }
    std::ptr::write_unaligned(entries, std::ptr::null_mut());
    std::ptr::write_unaligned(num_entries_returned, 0);
    let slice = {
        let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
        if !engine_valid(&st, engine_handle) {
            return FWP_E_SESSION_ABORTED;
        }
        let Some(cur) = st.filter_enums.get_mut(&(enum_handle as usize)) else {
            return FWP_E_INVALID_ENUMERATOR;
        };
        let avail = cur.items.len().saturating_sub(cur.pos);
        let take = avail.min(num_entries_requested as usize);
        let out = cur.items[cur.pos..cur.pos + take].to_vec();
        cur.pos += take;
        out
    };
    if slice.is_empty() {
        return ERROR_SUCCESS;
    }
    let arr = alloc_filter_array_block(&slice);
    if arr.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::write_unaligned(entries, arr);
    std::ptr::write_unaligned(num_entries_returned, slice.len() as u32);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmFilterDestroyEnumHandle0(
    engine_handle: HANDLE,
    enum_handle: HANDLE,
) -> DWORD {
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    if st.filter_enums.remove(&(enum_handle as usize)).is_some() {
        ERROR_SUCCESS
    } else {
        FWP_E_INVALID_ENUMERATOR
    }
}

// ---------------------------------------------------------------------------
// Providers & Callouts
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn FwpmProviderAdd0(
    engine_handle: HANDLE,
    provider: *const FwpmProvider0,
    _sd: LPVOID,
) -> DWORD {
    if provider.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let p = std::ptr::read_unaligned(provider);
    let key = if p.provider_key == Guid::ZERO {
        Guid::from_bytes(crate::misc::new_guid())
    } else {
        p.provider_key
    };
    let name = read_wide_z(p.display_data.name, DEFAULT_MAX_STR_LEN);
    let description = read_wide_z(p.display_data.description, DEFAULT_MAX_STR_LEN);
    let service_name = read_wide_z(p.service_name, DEFAULT_MAX_STR_LEN);
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    if st.providers.iter().any(|x| x.key == key) {
        return FWP_E_ALREADY_EXISTS;
    }
    st.providers.push(StoredProvider {
        key,
        name,
        description,
        flags: p.flags,
        service_name,
    });
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmProviderGetByKey0(
    engine_handle: HANDLE,
    key: *const Guid,
    provider: *mut *mut FwpmProvider0,
) -> DWORD {
    if key.is_null() || provider.is_null() {
        return FWP_E_NULL_POINTER;
    }
    std::ptr::write_unaligned(provider, std::ptr::null_mut());
    let g = std::ptr::read_unaligned(key);
    let found = {
        let st = wfp().lock().unwrap_or_else(|e| e.into_inner());
        if !engine_valid(&st, engine_handle) {
            return FWP_E_SESSION_ABORTED;
        }
        st.providers.iter().find(|x| x.key == g).cloned()
    };
    let Some(p) = found else {
        return FWP_E_PROVIDER_NOT_FOUND;
    };
    let nw = to_wide_z(&p.name);
    let dw = to_wide_z(&p.description);
    let sw = to_wide_z(&p.service_name);
    let hdr_sz = std::mem::size_of::<FwpmProvider0>();
    let base = crate::heap::alloc(hdr_sz + (nw.len() + dw.len() + sw.len()) * 2, true) as *mut u8;
    if base.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let n_ptr = base.add(hdr_sz) as *mut u16;
    for (i, &u) in nw.iter().enumerate() {
        std::ptr::write_unaligned(n_ptr.add(i), u);
    }
    let d_ptr = base.add(hdr_sz + nw.len() * 2) as *mut u16;
    for (i, &u) in dw.iter().enumerate() {
        std::ptr::write_unaligned(d_ptr.add(i), u);
    }
    let s_ptr = base.add(hdr_sz + (nw.len() + dw.len()) * 2) as *mut u16;
    for (i, &u) in sw.iter().enumerate() {
        std::ptr::write_unaligned(s_ptr.add(i), u);
    }
    std::ptr::write_unaligned(
        base as *mut FwpmProvider0,
        FwpmProvider0 {
            provider_key: p.key,
            display_data: FwpmDisplayData0 {
                name: n_ptr,
                description: d_ptr,
            },
            flags: p.flags,
            provider_data: FwpByteBlob {
                size: 0,
                data: std::ptr::null_mut(),
            },
            service_name: s_ptr,
        },
    );
    std::ptr::write_unaligned(provider, base as *mut FwpmProvider0);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmProviderDeleteByKey0(
    engine_handle: HANDLE,
    key: *const Guid,
) -> DWORD {
    if key.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let g = std::ptr::read_unaligned(key);
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    let before = st.providers.len();
    st.providers.retain(|x| x.key != g);
    if st.providers.len() == before {
        FWP_E_PROVIDER_NOT_FOUND
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn FwpmProviderCreateEnumHandle0(
    engine_handle: HANDLE,
    _enum_template: LPVOID,
    enum_handle: *mut HANDLE,
) -> DWORD {
    if enum_handle.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    let h = alloc_handle();
    let items = st.providers.clone();
    st.provider_enums.insert(
        h as usize,
        EnumCursor {
            engine: engine_handle as usize,
            items,
            pos: 0,
        },
    );
    std::ptr::write_unaligned(enum_handle, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmProviderEnum0(
    engine_handle: HANDLE,
    enum_handle: HANDLE,
    num_entries_requested: u32,
    entries: *mut *mut *mut FwpmProvider0,
    num_entries_returned: *mut u32,
) -> DWORD {
    if entries.is_null() || num_entries_returned.is_null() {
        return FWP_E_NULL_POINTER;
    }
    std::ptr::write_unaligned(entries, std::ptr::null_mut());
    std::ptr::write_unaligned(num_entries_returned, 0);
    let slice = {
        let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
        if !engine_valid(&st, engine_handle) {
            return FWP_E_SESSION_ABORTED;
        }
        let Some(cur) = st.provider_enums.get_mut(&(enum_handle as usize)) else {
            return FWP_E_INVALID_ENUMERATOR;
        };
        let avail = cur.items.len().saturating_sub(cur.pos);
        let take = avail.min(num_entries_requested as usize);
        let out = cur.items[cur.pos..cur.pos + take].to_vec();
        cur.pos += take;
        out
    };
    if slice.is_empty() {
        return ERROR_SUCCESS;
    }
    let align8 = |n: usize| (n + 7) & !7;
    let ptrs_sz = slice.len() * std::mem::size_of::<*mut FwpmProvider0>();
    let hdr_sz = std::mem::size_of::<FwpmProvider0>();
    let mut total = align8(ptrs_sz);
    let mut wide_triples = Vec::with_capacity(slice.len());
    for p in &slice {
        let nw = to_wide_z(&p.name);
        let dw = to_wide_z(&p.description);
        let sw = if p.service_name.is_empty() { None } else { Some(to_wide_z(&p.service_name)) };
        let sw_len = sw.as_ref().map_or(0, Vec::len);
        total += align8(hdr_sz + (nw.len() + dw.len() + sw_len) * 2);
        wide_triples.push((nw, dw, sw));
    }
    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let arr = base as *mut *mut FwpmProvider0;
    let mut off = align8(ptrs_sz);
    for (i, (p, (nw, dw, sw))) in slice.iter().zip(wide_triples.iter()).enumerate() {
        let slot = base.add(off) as *mut FwpmProvider0;
        let name_ptr = base.add(off + hdr_sz) as *mut u16;
        for (j, &u) in nw.iter().enumerate() {
            std::ptr::write_unaligned(name_ptr.add(j), u);
        }
        let desc_ptr = base.add(off + hdr_sz + nw.len() * 2) as *mut u16;
        for (j, &u) in dw.iter().enumerate() {
            std::ptr::write_unaligned(desc_ptr.add(j), u);
        }
        let (svc_ptr, sw_len) = if let Some(sv) = sw {
            let sp = base.add(off + hdr_sz + (nw.len() + dw.len()) * 2) as *mut u16;
            for (j, &u) in sv.iter().enumerate() {
                std::ptr::write_unaligned(sp.add(j), u);
            }
            (sp, sv.len())
        } else {
            (std::ptr::null_mut(), 0)
        };
        std::ptr::write_unaligned(
            slot,
            FwpmProvider0 {
                provider_key: p.key,
                display_data: FwpmDisplayData0 {
                    name: name_ptr,
                    description: desc_ptr,
                },
                flags: p.flags,
                provider_data: FwpByteBlob {
                    size: 0,
                    data: std::ptr::null_mut(),
                },
                service_name: svc_ptr,
            },
        );
        std::ptr::write_unaligned(arr.add(i), slot);
        off += align8(hdr_sz + (nw.len() + dw.len() + sw_len) * 2);
    }
    std::ptr::write_unaligned(entries, arr);
    std::ptr::write_unaligned(num_entries_returned, slice.len() as u32);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmProviderDestroyEnumHandle0(
    engine_handle: HANDLE,
    enum_handle: HANDLE,
) -> DWORD {
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    if st.provider_enums.remove(&(enum_handle as usize)).is_some() {
        ERROR_SUCCESS
    } else {
        FWP_E_INVALID_ENUMERATOR
    }
}

pub unsafe extern "win64" fn FwpmCalloutAdd0(
    engine_handle: HANDLE,
    callout: *const FwpmCallout0,
    _sd: LPVOID,
    id: *mut u32,
) -> DWORD {
    if callout.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let c = std::ptr::read_unaligned(callout);
    let key = if c.callout_key == Guid::ZERO {
        Guid::from_bytes(crate::misc::new_guid())
    } else {
        c.callout_key
    };
    let cid = NEXT_CALLOUT_ID.fetch_add(1, Ordering::Relaxed) as u32;
    let name = read_wide_z(c.display_data.name, DEFAULT_MAX_STR_LEN);
    let description = read_wide_z(c.display_data.description, DEFAULT_MAX_STR_LEN);
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    if st.callouts.iter().any(|x| x.key == key) {
        return FWP_E_ALREADY_EXISTS;
    }
    st.callouts.push(StoredCallout {
        key,
        id: cid,
        name,
        description,
        flags: c.flags,
        applicable_layer: c.applicable_layer,
    });
    if !id.is_null() {
        std::ptr::write_unaligned(id, cid);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmCalloutDeleteById0(engine_handle: HANDLE, id: u32) -> DWORD {
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    let before = st.callouts.len();
    st.callouts.retain(|x| x.id != id);
    if st.callouts.len() == before {
        FWP_E_CALLOUT_NOT_FOUND
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn FwpmCalloutDeleteByKey0(
    engine_handle: HANDLE,
    key: *const Guid,
) -> DWORD {
    if key.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let g = std::ptr::read_unaligned(key);
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    let before = st.callouts.len();
    st.callouts.retain(|x| x.key != g);
    if st.callouts.len() == before {
        FWP_E_CALLOUT_NOT_FOUND
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn FwpmCalloutGetById0(
    engine_handle: HANDLE,
    id: u32,
    callout: *mut *mut FwpmCallout0,
) -> DWORD {
    if callout.is_null() {
        return FWP_E_NULL_POINTER;
    }
    std::ptr::write_unaligned(callout, std::ptr::null_mut());
    let found = {
        let st = wfp().lock().unwrap_or_else(|e| e.into_inner());
        if !engine_valid(&st, engine_handle) {
            return FWP_E_SESSION_ABORTED;
        }
        st.callouts.iter().find(|x| x.id == id).cloned()
    };
    let Some(c) = found else {
        return FWP_E_CALLOUT_NOT_FOUND;
    };
    let nw = to_wide_z(&c.name);
    let dw = to_wide_z(&c.description);
    let hdr_sz = std::mem::size_of::<FwpmCallout0>();
    let total = hdr_sz + (nw.len() + dw.len()) * 2;
    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let name_ptr = base.add(hdr_sz) as *mut u16;
    for (j, &u) in nw.iter().enumerate() {
        std::ptr::write_unaligned(name_ptr.add(j), u);
    }
    let desc_ptr = base.add(hdr_sz + nw.len() * 2) as *mut u16;
    for (j, &u) in dw.iter().enumerate() {
        std::ptr::write_unaligned(desc_ptr.add(j), u);
    }
    let ptr = base as *mut FwpmCallout0;
    std::ptr::write_unaligned(
        ptr,
        FwpmCallout0 {
            callout_key: c.key,
            display_data: FwpmDisplayData0 {
                name: name_ptr,
                description: desc_ptr,
            },
            flags: c.flags,
            provider_key: std::ptr::null_mut(),
            provider_data: FwpByteBlob {
                size: 0,
                data: std::ptr::null_mut(),
            },
            applicable_layer: c.applicable_layer,
            callout_id: c.id,
        },
    );
    std::ptr::write_unaligned(callout, ptr);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmCalloutGetByKey0(
    engine_handle: HANDLE,
    key: *const Guid,
    callout: *mut *mut FwpmCallout0,
) -> DWORD {
    if key.is_null() || callout.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let g = std::ptr::read_unaligned(key);
    let found_id = {
        let st = wfp().lock().unwrap_or_else(|e| e.into_inner());
        if !engine_valid(&st, engine_handle) {
            return FWP_E_SESSION_ABORTED;
        }
        st.callouts.iter().find(|x| x.key == g).map(|c| c.id)
    };
    match found_id {
        Some(id) => FwpmCalloutGetById0(engine_handle, id, callout),
        None => {
            std::ptr::write_unaligned(callout, std::ptr::null_mut());
            FWP_E_CALLOUT_NOT_FOUND
        }
    }
}

pub unsafe extern "win64" fn FwpmCalloutCreateEnumHandle0(
    engine_handle: HANDLE,
    _enum_template: LPVOID,
    enum_handle: *mut HANDLE,
) -> DWORD {
    if enum_handle.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    let h = alloc_handle();
    let items = st.callouts.clone();
    st.callout_enums.insert(
        h as usize,
        EnumCursor {
            engine: engine_handle as usize,
            items,
            pos: 0,
        },
    );
    std::ptr::write_unaligned(enum_handle, h);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmCalloutEnum0(
    engine_handle: HANDLE,
    enum_handle: HANDLE,
    num_entries_requested: u32,
    entries: *mut *mut *mut FwpmCallout0,
    num_entries_returned: *mut u32,
) -> DWORD {
    if entries.is_null() || num_entries_returned.is_null() {
        return FWP_E_NULL_POINTER;
    }
    std::ptr::write_unaligned(entries, std::ptr::null_mut());
    std::ptr::write_unaligned(num_entries_returned, 0);
    let slice = {
        let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
        if !engine_valid(&st, engine_handle) {
            return FWP_E_SESSION_ABORTED;
        }
        let Some(cur) = st.callout_enums.get_mut(&(enum_handle as usize)) else {
            return FWP_E_INVALID_ENUMERATOR;
        };
        let avail = cur.items.len().saturating_sub(cur.pos);
        let take = avail.min(num_entries_requested as usize);
        let out = cur.items[cur.pos..cur.pos + take].to_vec();
        cur.pos += take;
        out
    };
    if slice.is_empty() {
        return ERROR_SUCCESS;
    }
    let align8 = |n: usize| (n + 7) & !7;
    let ptrs_sz = slice.len() * std::mem::size_of::<*mut FwpmCallout0>();
    let hdr_sz = std::mem::size_of::<FwpmCallout0>();
    let mut total = align8(ptrs_sz);
    let mut wide_pairs = Vec::with_capacity(slice.len());
    for c in &slice {
        let nw = to_wide_z(&c.name);
        let dw = to_wide_z(&c.description);
        total += align8(hdr_sz + (nw.len() + dw.len()) * 2);
        wide_pairs.push((nw, dw));
    }
    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let arr = base as *mut *mut FwpmCallout0;
    let mut off = align8(ptrs_sz);
    for (i, (c, (nw, dw))) in slice.iter().zip(wide_pairs.iter()).enumerate() {
        let slot = base.add(off) as *mut FwpmCallout0;
        let name_ptr = base.add(off + hdr_sz) as *mut u16;
        for (j, &u) in nw.iter().enumerate() {
            std::ptr::write_unaligned(name_ptr.add(j), u);
        }
        let desc_ptr = base.add(off + hdr_sz + nw.len() * 2) as *mut u16;
        for (j, &u) in dw.iter().enumerate() {
            std::ptr::write_unaligned(desc_ptr.add(j), u);
        }
        std::ptr::write_unaligned(
            slot,
            FwpmCallout0 {
                callout_key: c.key,
                display_data: FwpmDisplayData0 {
                    name: name_ptr,
                    description: desc_ptr,
                },
                flags: c.flags,
                provider_key: std::ptr::null_mut(),
                provider_data: FwpByteBlob {
                    size: 0,
                    data: std::ptr::null_mut(),
                },
                applicable_layer: c.applicable_layer,
                callout_id: c.id,
            },
        );
        std::ptr::write_unaligned(arr.add(i), slot);
        off += align8(hdr_sz + (nw.len() + dw.len()) * 2);
    }
    std::ptr::write_unaligned(entries, arr);
    std::ptr::write_unaligned(num_entries_returned, slice.len() as u32);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn FwpmCalloutDestroyEnumHandle0(
    engine_handle: HANDLE,
    enum_handle: HANDLE,
) -> DWORD {
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    if st.callout_enums.remove(&(enum_handle as usize)).is_some() {
        ERROR_SUCCESS
    } else {
        FWP_E_INVALID_ENUMERATOR
    }
}

// ---------------------------------------------------------------------------
// Generic empty enum / subscription helpers for remaining WFP collections
// ---------------------------------------------------------------------------

unsafe fn create_empty_enum(engine_handle: HANDLE, enum_handle: *mut HANDLE) -> DWORD {
    if enum_handle.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    let h = alloc_handle();
    st.empty_enums.insert(h as usize, engine_handle as usize);
    std::ptr::write_unaligned(enum_handle, h);
    ERROR_SUCCESS
}

unsafe fn next_empty_enum(
    engine_handle: HANDLE,
    enum_handle: HANDLE,
    entries: *mut LPVOID,
    num_returned: *mut u32,
) -> DWORD {
    if entries.is_null() || num_returned.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    if !st.empty_enums.contains_key(&(enum_handle as usize)) {
        return FWP_E_INVALID_ENUMERATOR;
    }
    std::ptr::write_unaligned(entries, std::ptr::null_mut());
    std::ptr::write_unaligned(num_returned, 0);
    ERROR_SUCCESS
}

unsafe fn destroy_empty_enum(engine_handle: HANDLE, enum_handle: HANDLE) -> DWORD {
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    if st.empty_enums.remove(&(enum_handle as usize)).is_some() {
        ERROR_SUCCESS
    } else {
        FWP_E_INVALID_ENUMERATOR
    }
}

unsafe fn subscribe_changes(engine_handle: HANDLE, change_handle: *mut HANDLE) -> DWORD {
    if change_handle.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    let h = alloc_handle();
    st.subscriptions.insert(h as usize, engine_handle as usize);
    std::ptr::write_unaligned(change_handle, h);
    ERROR_SUCCESS
}

unsafe fn unsubscribe_changes(engine_handle: HANDLE, change_handle: HANDLE) -> DWORD {
    let mut st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    if st.subscriptions.remove(&(change_handle as usize)).is_some() {
        ERROR_SUCCESS
    } else {
        FWP_E_NOT_FOUND
    }
}

unsafe fn get_empty_subscriptions(
    engine_handle: HANDLE,
    entries: *mut LPVOID,
    num_entries: *mut u32,
) -> DWORD {
    if entries.is_null() || num_entries.is_null() {
        return FWP_E_NULL_POINTER;
    }
    let st = wfp().lock().unwrap_or_else(|e| e.into_inner());
    if !engine_valid(&st, engine_handle) {
        return FWP_E_SESSION_ABORTED;
    }
    std::ptr::write_unaligned(entries, std::ptr::null_mut());
    std::ptr::write_unaligned(num_entries, 0);
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Remaining fwpuclnt.spec exports (subscriptions, layers, contexts, IPsec, IKE, WSA)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn FwpmCalloutGetSecurityInfoByKey0(
    _h: HANDLE, _k: *const Guid, _si: DWORD, _o: *mut LPVOID, _g: *mut LPVOID, _d: *mut LPVOID, _s: *mut LPVOID, sd: *mut LPVOID,
) -> DWORD { if !sd.is_null() { std::ptr::write_unaligned(sd, std::ptr::null_mut()); } ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpmCalloutSetSecurityInfoByKey0(
    _h: HANDLE, _k: *const Guid, _si: DWORD, _o: LPVOID, _g: LPVOID, _d: LPVOID, _s: LPVOID,
) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpmCalloutSubscribeChanges0(
    h: HANDLE, _sub: LPVOID, _cb: LPVOID, _ctx: LPVOID, ch: *mut HANDLE,
) -> DWORD { subscribe_changes(h, ch) }
pub unsafe extern "win64" fn FwpmCalloutSubscriptionsGet0(
    h: HANDLE, entries: *mut LPVOID, num: *mut u32,
) -> DWORD { get_empty_subscriptions(h, entries, num) }
pub unsafe extern "win64" fn FwpmCalloutUnsubscribeChanges0(h: HANDLE, ch: HANDLE) -> DWORD {
    unsubscribe_changes(h, ch)
}

pub unsafe extern "win64" fn FwpmFilterGetSecurityInfoByKey0(
    _h: HANDLE, _k: *const Guid, _si: DWORD, _o: *mut LPVOID, _g: *mut LPVOID, _d: *mut LPVOID, _s: *mut LPVOID, sd: *mut LPVOID,
) -> DWORD { if !sd.is_null() { std::ptr::write_unaligned(sd, std::ptr::null_mut()); } ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpmFilterSetSecurityInfoByKey0(
    _h: HANDLE, _k: *const Guid, _si: DWORD, _o: LPVOID, _g: LPVOID, _d: LPVOID, _s: LPVOID,
) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpmFilterSubscribeChanges0(
    h: HANDLE, _sub: LPVOID, _cb: LPVOID, _ctx: LPVOID, ch: *mut HANDLE,
) -> DWORD { subscribe_changes(h, ch) }
pub unsafe extern "win64" fn FwpmFilterSubscriptionsGet0(
    h: HANDLE, entries: *mut LPVOID, num: *mut u32,
) -> DWORD { get_empty_subscriptions(h, entries, num) }
pub unsafe extern "win64" fn FwpmFilterUnsubscribeChanges0(h: HANDLE, ch: HANDLE) -> DWORD {
    unsubscribe_changes(h, ch)
}

pub unsafe extern "win64" fn FwpmProviderGetSecurityInfoByKey0(
    _h: HANDLE, _k: *const Guid, _si: DWORD, _o: *mut LPVOID, _g: *mut LPVOID, _d: *mut LPVOID, _s: *mut LPVOID, sd: *mut LPVOID,
) -> DWORD { if !sd.is_null() { std::ptr::write_unaligned(sd, std::ptr::null_mut()); } ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpmProviderSetSecurityInfoByKey0(
    _h: HANDLE, _k: *const Guid, _si: DWORD, _o: LPVOID, _g: LPVOID, _d: LPVOID, _s: LPVOID,
) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpmProviderSubscribeChanges0(
    h: HANDLE, _sub: LPVOID, _cb: LPVOID, _ctx: LPVOID, ch: *mut HANDLE,
) -> DWORD { subscribe_changes(h, ch) }
pub unsafe extern "win64" fn FwpmProviderSubscriptionsGet0(
    h: HANDLE, entries: *mut LPVOID, num: *mut u32,
) -> DWORD { get_empty_subscriptions(h, entries, num) }
pub unsafe extern "win64" fn FwpmProviderUnsubscribeChanges0(h: HANDLE, ch: HANDLE) -> DWORD {
    unsubscribe_changes(h, ch)
}

pub unsafe extern "win64" fn FwpmSubLayerGetSecurityInfoByKey0(
    _h: HANDLE, _k: *const Guid, _si: DWORD, _o: *mut LPVOID, _g: *mut LPVOID, _d: *mut LPVOID, _s: *mut LPVOID, sd: *mut LPVOID,
) -> DWORD { if !sd.is_null() { std::ptr::write_unaligned(sd, std::ptr::null_mut()); } ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpmSubLayerSetSecurityInfoByKey0(
    _h: HANDLE, _k: *const Guid, _si: DWORD, _o: LPVOID, _g: LPVOID, _d: LPVOID, _s: LPVOID,
) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpmSubLayerSubscribeChanges0(
    h: HANDLE, _sub: LPVOID, _cb: LPVOID, _ctx: LPVOID, ch: *mut HANDLE,
) -> DWORD { subscribe_changes(h, ch) }
pub unsafe extern "win64" fn FwpmSubLayerSubscriptionsGet0(
    h: HANDLE, entries: *mut LPVOID, num: *mut u32,
) -> DWORD { get_empty_subscriptions(h, entries, num) }
pub unsafe extern "win64" fn FwpmSubLayerUnsubscribeChanges0(h: HANDLE, ch: HANDLE) -> DWORD {
    unsubscribe_changes(h, ch)
}

pub unsafe extern "win64" fn FwpmLayerCreateEnumHandle0(h: HANDLE, _t: LPVOID, eh: *mut HANDLE) -> DWORD {
    create_empty_enum(h, eh)
}
pub unsafe extern "win64" fn FwpmLayerEnum0(h: HANDLE, eh: HANDLE, _n: u32, e: *mut LPVOID, r: *mut u32) -> DWORD {
    next_empty_enum(h, eh, e, r)
}
pub unsafe extern "win64" fn FwpmLayerDestroyEnumHandle0(h: HANDLE, eh: HANDLE) -> DWORD {
    destroy_empty_enum(h, eh)
}
pub unsafe extern "win64" fn FwpmLayerGetById0(_h: HANDLE, _id: u16, out: *mut LPVOID) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    FWP_E_LAYER_NOT_FOUND
}
pub unsafe extern "win64" fn FwpmLayerGetByKey0(_h: HANDLE, _k: *const Guid, out: *mut LPVOID) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    FWP_E_LAYER_NOT_FOUND
}
pub unsafe extern "win64" fn FwpmLayerGetSecurityInfoByKey0(
    _h: HANDLE, _k: *const Guid, _si: DWORD, _o: *mut LPVOID, _g: *mut LPVOID, _d: *mut LPVOID, _s: *mut LPVOID, sd: *mut LPVOID,
) -> DWORD { if !sd.is_null() { std::ptr::write_unaligned(sd, std::ptr::null_mut()); } ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpmLayerSetSecurityInfoByKey0(
    _h: HANDLE, _k: *const Guid, _si: DWORD, _o: LPVOID, _g: LPVOID, _d: LPVOID, _s: LPVOID,
) -> DWORD { ERROR_NOT_SUPPORTED }

pub unsafe extern "win64" fn FwpmNetEventCreateEnumHandle0(h: HANDLE, _t: LPVOID, eh: *mut HANDLE) -> DWORD {
    create_empty_enum(h, eh)
}
pub unsafe extern "win64" fn FwpmNetEventEnum0(h: HANDLE, eh: HANDLE, _n: u32, e: *mut LPVOID, r: *mut u32) -> DWORD {
    next_empty_enum(h, eh, e, r)
}
pub unsafe extern "win64" fn FwpmNetEventDestroyEnumHandle0(h: HANDLE, eh: HANDLE) -> DWORD {
    destroy_empty_enum(h, eh)
}
pub unsafe extern "win64" fn FwpmNetEventsGetSecurityInfo0(
    _h: HANDLE, _si: DWORD, _o: *mut LPVOID, _g: *mut LPVOID, _d: *mut LPVOID, _s: *mut LPVOID, sd: *mut LPVOID,
) -> DWORD { if !sd.is_null() { std::ptr::write_unaligned(sd, std::ptr::null_mut()); } ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpmNetEventsSetSecurityInfo0(
    _h: HANDLE, _si: DWORD, _o: LPVOID, _g: LPVOID, _d: LPVOID, _s: LPVOID,
) -> DWORD { ERROR_NOT_SUPPORTED }

pub unsafe extern "win64" fn FwpmProviderContextAdd0(_h: HANDLE, _pc: LPVOID, _sd: LPVOID, id: *mut u64) -> DWORD {
    if !id.is_null() { std::ptr::write_unaligned(id, 0); }
    RPC_S_CANNOT_SUPPORT
}
pub unsafe extern "win64" fn FwpmProviderContextCreateEnumHandle0(h: HANDLE, _t: LPVOID, eh: *mut HANDLE) -> DWORD {
    create_empty_enum(h, eh)
}
pub unsafe extern "win64" fn FwpmProviderContextEnum0(h: HANDLE, eh: HANDLE, _n: u32, e: *mut LPVOID, r: *mut u32) -> DWORD {
    next_empty_enum(h, eh, e, r)
}
pub unsafe extern "win64" fn FwpmProviderContextDestroyEnumHandle0(h: HANDLE, eh: HANDLE) -> DWORD {
    destroy_empty_enum(h, eh)
}
pub unsafe extern "win64" fn FwpmProviderContextDeleteById0(_h: HANDLE, _id: u64) -> DWORD { FWP_E_PROVIDER_CONTEXT_NOT_FOUND }
pub unsafe extern "win64" fn FwpmProviderContextDeleteByKey0(_h: HANDLE, _k: *const Guid) -> DWORD { FWP_E_PROVIDER_CONTEXT_NOT_FOUND }
pub unsafe extern "win64" fn FwpmProviderContextGetById0(_h: HANDLE, _id: u64, out: *mut LPVOID) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    FWP_E_PROVIDER_CONTEXT_NOT_FOUND
}
pub unsafe extern "win64" fn FwpmProviderContextGetByKey0(_h: HANDLE, _k: *const Guid, out: *mut LPVOID) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    FWP_E_PROVIDER_CONTEXT_NOT_FOUND
}
pub unsafe extern "win64" fn FwpmProviderContextGetSecurityInfoByKey0(
    _h: HANDLE, _k: *const Guid, _si: DWORD, _o: *mut LPVOID, _g: *mut LPVOID, _d: *mut LPVOID, _s: *mut LPVOID, sd: *mut LPVOID,
) -> DWORD { if !sd.is_null() { std::ptr::write_unaligned(sd, std::ptr::null_mut()); } ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpmProviderContextSetSecurityInfoByKey0(
    _h: HANDLE, _k: *const Guid, _si: DWORD, _o: LPVOID, _g: LPVOID, _d: LPVOID, _s: LPVOID,
) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpmProviderContextSubscribeChanges0(
    h: HANDLE, _sub: LPVOID, _cb: LPVOID, _ctx: LPVOID, ch: *mut HANDLE,
) -> DWORD { subscribe_changes(h, ch) }
pub unsafe extern "win64" fn FwpmProviderContextSubscriptionsGet0(
    h: HANDLE, entries: *mut LPVOID, num: *mut u32,
) -> DWORD { get_empty_subscriptions(h, entries, num) }
pub unsafe extern "win64" fn FwpmProviderContextUnsubscribeChanges0(h: HANDLE, ch: HANDLE) -> DWORD {
    unsubscribe_changes(h, ch)
}

pub unsafe extern "win64" fn FwpmSessionCreateEnumHandle0(h: HANDLE, _t: LPVOID, eh: *mut HANDLE) -> DWORD {
    create_empty_enum(h, eh)
}
pub unsafe extern "win64" fn FwpmSessionEnum0(h: HANDLE, eh: HANDLE, _n: u32, e: *mut LPVOID, r: *mut u32) -> DWORD {
    next_empty_enum(h, eh, e, r)
}
pub unsafe extern "win64" fn FwpmSessionDestroyEnumHandle0(h: HANDLE, eh: HANDLE) -> DWORD {
    destroy_empty_enum(h, eh)
}

pub unsafe extern "win64" fn FwpmDiagnoseNetFailure0(_h: HANDLE, _in_data: LPVOID, out: *mut LPVOID) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    RPC_S_CANNOT_SUPPORT
}
pub unsafe extern "win64" fn FwpmEventProviderCreate0(_guid: *const Guid, out: *mut HANDLE) -> DWORD {
    if out.is_null() { return FWP_E_NULL_POINTER; }
    std::ptr::write_unaligned(out, alloc_handle());
    ERROR_SUCCESS
}
pub unsafe extern "win64" fn FwpmEventProviderDestroy0(_h: HANDLE) -> DWORD { ERROR_SUCCESS }
pub unsafe extern "win64" fn FwpmEventProviderFireNetEvent0(_h: HANDLE, _ev: LPVOID) -> DWORD { ERROR_SUCCESS }
pub unsafe extern "win64" fn FwpmEventProviderIsNetEventTypeEnabled0(_h: HANDLE, _ty: u32) -> BOOL { FALSE }
pub unsafe extern "win64" fn FwpmIPsecTunnelAdd0(_h: HANDLE, _f: u32, _m: LPVOID, _q: LPVOID, _n: u32, _c: LPVOID, _sd: LPVOID) -> DWORD { RPC_S_CANNOT_SUPPORT }
pub unsafe extern "win64" fn FwpmIPsecTunnelDeleteByKey0(_h: HANDLE, _k: *const Guid) -> DWORD { FWP_E_NOT_FOUND }
pub unsafe extern "win64" fn FwpmTraceRestoreDefaults0(_h: HANDLE) -> DWORD { ERROR_SUCCESS }

pub unsafe extern "win64" fn FwpsAleExplicitCredentialsQuery0(_a: LPVOID, _b: LPVOID, _c: LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpsClassifyUser0(_h: HANDLE, _id: u16, _t: LPVOID, _n: u32, _in: LPVOID, _out: LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpsGetInProcReplicaOffset0(_a: u16, _b: *mut u32) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpsLayerCreateInProcReplica0(_a: HANDLE, _b: u16, _c: *mut HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpsLayerReleaseInProcReplica0(_a: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn FwpsOpenToken0(_h: HANDLE, _luid: u64, _acc: DWORD, _tok: *mut HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }

pub unsafe extern "win64" fn IPsecGetStatistics0(_h: HANDLE, _s: LPVOID) -> DWORD { RPC_S_CANNOT_SUPPORT }
pub unsafe extern "win64" fn IPsecKeyModuleAdd0(_h: HANDLE, _m: LPVOID) -> DWORD { RPC_S_CANNOT_SUPPORT }
pub unsafe extern "win64" fn IPsecKeyModuleCompleteAcquire0(_h: HANDLE, _id: u64, _a: LPVOID) -> DWORD { RPC_S_CANNOT_SUPPORT }
pub unsafe extern "win64" fn IPsecKeyModuleDelete0(_h: HANDLE, _k: *const Guid) -> DWORD { FWP_E_NOT_FOUND }
pub unsafe extern "win64" fn IPsecSaContextAddInbound0(_h: HANDLE, _id: u64, _b: LPVOID) -> DWORD { RPC_S_CANNOT_SUPPORT }
pub unsafe extern "win64" fn IPsecSaContextAddOutbound0(_h: HANDLE, _id: u64, _b: LPVOID) -> DWORD { RPC_S_CANNOT_SUPPORT }
pub unsafe extern "win64" fn IPsecSaContextCreate0(_h: HANDLE, _t: LPVOID, _id: *mut u64, _l: *mut u64) -> DWORD { RPC_S_CANNOT_SUPPORT }
pub unsafe extern "win64" fn IPsecSaContextCreateEnumHandle0(h: HANDLE, _t: LPVOID, eh: *mut HANDLE) -> DWORD { create_empty_enum(h, eh) }
pub unsafe extern "win64" fn IPsecSaContextDeleteById0(_h: HANDLE, _id: u64) -> DWORD { FWP_E_NOT_FOUND }
pub unsafe extern "win64" fn IPsecSaContextDestroyEnumHandle0(h: HANDLE, eh: HANDLE) -> DWORD { destroy_empty_enum(h, eh) }
pub unsafe extern "win64" fn IPsecSaContextEnum0(h: HANDLE, eh: HANDLE, _n: u32, e: *mut LPVOID, r: *mut u32) -> DWORD { next_empty_enum(h, eh, e, r) }
pub unsafe extern "win64" fn IPsecSaContextExpire0(_h: HANDLE, _id: u64) -> DWORD { FWP_E_NOT_FOUND }
pub unsafe extern "win64" fn IPsecSaContextGetById0(_h: HANDLE, _id: u64, out: *mut LPVOID) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    FWP_E_NOT_FOUND
}
pub unsafe extern "win64" fn IPsecSaContextGetSpi0(_h: HANDLE, _id: u64, _f: LPVOID, _spi: *mut u32) -> DWORD { RPC_S_CANNOT_SUPPORT }
pub unsafe extern "win64" fn IPsecSaCreateEnumHandle0(h: HANDLE, _t: LPVOID, eh: *mut HANDLE) -> DWORD { create_empty_enum(h, eh) }
pub unsafe extern "win64" fn IPsecSaDbGetSecurityInfo0(_h: HANDLE, _si: DWORD, _o: *mut LPVOID, _g: *mut LPVOID, _d: *mut LPVOID, _s: *mut LPVOID, sd: *mut LPVOID) -> DWORD {
    if !sd.is_null() { std::ptr::write_unaligned(sd, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn IPsecSaDbSetSecurityInfo0(_h: HANDLE, _si: DWORD, _o: LPVOID, _g: LPVOID, _d: LPVOID, _s: LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn IPsecSaDestroyEnumHandle0(h: HANDLE, eh: HANDLE) -> DWORD { destroy_empty_enum(h, eh) }
pub unsafe extern "win64" fn IPsecSaEnum0(h: HANDLE, eh: HANDLE, _n: u32, e: *mut LPVOID, r: *mut u32) -> DWORD { next_empty_enum(h, eh, e, r) }
pub unsafe extern "win64" fn IPsecSaInitiateAsync0(_h: HANDLE, _t: LPVOID, _cb: LPVOID, _ctx: LPVOID, ah: *mut HANDLE) -> DWORD {
    if !ah.is_null() { std::ptr::write_unaligned(ah, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn IkeextGetConfigParameters0(_h: HANDLE, _p: *mut LPVOID) -> DWORD { RPC_S_CANNOT_SUPPORT }
pub unsafe extern "win64" fn IkeextGetStatistics0(_h: HANDLE, _s: LPVOID) -> DWORD { RPC_S_CANNOT_SUPPORT }
pub unsafe extern "win64" fn IkeextSaCreateEnumHandle0(h: HANDLE, _t: LPVOID, eh: *mut HANDLE) -> DWORD { create_empty_enum(h, eh) }
pub unsafe extern "win64" fn IkeextSaDbGetSecurityInfo0(_h: HANDLE, _si: DWORD, _o: *mut LPVOID, _g: *mut LPVOID, _d: *mut LPVOID, _s: *mut LPVOID, sd: *mut LPVOID) -> DWORD {
    if !sd.is_null() { std::ptr::write_unaligned(sd, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn IkeextSaDbSetSecurityInfo0(_h: HANDLE, _si: DWORD, _o: LPVOID, _g: LPVOID, _d: LPVOID, _s: LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn IkeextSaDeleteById0(_h: HANDLE, _id: u64) -> DWORD { FWP_E_NOT_FOUND }
pub unsafe extern "win64" fn IkeextSaDestroyEnumHandle0(h: HANDLE, eh: HANDLE) -> DWORD { destroy_empty_enum(h, eh) }
pub unsafe extern "win64" fn IkeextSaEnum0(h: HANDLE, eh: HANDLE, _n: u32, e: *mut LPVOID, r: *mut u32) -> DWORD { next_empty_enum(h, eh, e, r) }
pub unsafe extern "win64" fn IkeextSaGetById0(_h: HANDLE, _id: u64, out: *mut LPVOID) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    FWP_E_NOT_FOUND
}
pub unsafe extern "win64" fn IkeextSetConfigParameters0(_h: HANDLE, _p: LPVOID) -> DWORD { RPC_S_CANNOT_SUPPORT }

// Wine 12.0-rc2 dlls/fwpuclnt/main.c (Copyright 2009 Paul Chitescu)
// and include/mstcpip.h (Copyright 2008 Hans Leidekker for CodeWeavers),
// LGPL-2.1-or-later, supply the ABI. Wine's FIXME returns success without
// applying a policy. Reject unsupported operations here, even for defaults.
unsafe fn socket_security_control(
    s: usize, control: u32, input: *const u8, len: u32, ov: LPVOID, cr: LPVOID,
) -> i32 {
    let mut count = 0;
    super::ws2_32::WSAIoctl(
        s, control, input.cast_mut().cast(), len, std::ptr::null_mut(), 0, &mut count, ov, cr,
    )
}

pub unsafe extern "win64" fn WSADeleteSocketPeerTargetName(
    s: usize, peer_addr: *const u8, len: u32, ov: LPVOID, cr: LPVOID,
) -> i32 {
    socket_security_control(s, super::ws2_32::SIO_DELETE_PEER_TARGET_NAME, peer_addr, len, ov, cr)
}

pub unsafe extern "win64" fn WSAImpersonateSocketPeer(s: usize, peer: *const u8, len: u32) -> i32 {
    super::ws2_32::socket_peer_token(s, peer, len)
}

pub unsafe extern "win64" fn WSAQuerySocketSecurity(
    s: usize, query: LPVOID, qlen: u32, info: LPVOID, info_len: *mut u32, ov: LPVOID, cr: LPVOID,
) -> i32 {
    use super::ws2_32::{WSAGetLastError, WSAIoctl, WSASetLastError, SIO_QUERY_SECURITY};
    if info_len.is_null() {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let capacity = if info.is_null() { 0 } else { info_len.read_unaligned() };
    let mut count = 0;
    let rc = WSAIoctl(s, SIO_QUERY_SECURITY, query, qlen, info, capacity, &mut count, ov, cr);
    if rc == 0 || (count != 0 && WSAGetLastError() == WSAEMSGSIZE) {
        info_len.write_unaligned(count);
    }
    rc
}

pub unsafe extern "win64" fn WSARevertImpersonation() -> i32 {
    // The documented no-op when this thread has no impersonated socket peer.
    0
}

pub unsafe extern "win64" fn WSASetSocketPeerTargetName(
    s: usize, peer_target_name: LPVOID, len: u32, ov: LPVOID, cr: LPVOID,
) -> i32 {
    socket_security_control(s, super::ws2_32::SIO_SET_PEER_TARGET_NAME, peer_target_name.cast(), len, ov, cr)
}

pub unsafe extern "win64" fn WSASetSocketSecurity(
    s: usize, settings: *const u8, len: u32, ov: LPVOID, cr: LPVOID,
) -> i32 {
    socket_security_control(s, super::ws2_32::SIO_SET_SECURITY, settings, len, ov, cr)
}

pub unsafe extern "win64" fn WfpClearIpsecProposal(_p: LPVOID) {}
pub unsafe extern "win64" fn WfpFillIkeProposal(_a: LPVOID, _b: LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn WfpFillIpsecProposal(_a: LPVOID, _b: LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn WfpFilterListDestroy(_l: LPVOID) {}
pub unsafe extern "win64" fn WfpFilterListIpsecTransportV4Create(_a: LPVOID, _b: *mut LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn WfpFilterListIpsecTransportV6Create(_a: LPVOID, _b: *mut LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn WfpGetV4TransportSaSelectors(_a: LPVOID, _b: LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn wfpdiagW(_a: LPVOID, _b: LPVOID, _c: LPCWSTR, _d: i32) -> BOOL { TRUE }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::guid;

    const WSAEINVAL: i32 = 10022;
    const WSAEOPNOTSUPP: i32 = 10045;

    #[test]
    fn socket_security_query_negotiates_unprotected_info_without_tokens() {
        unsafe {
            use super::super::ws2_32::{closesocket, socket, WSAGetLastError};
            let sock = socket(2, libc::SOCK_DGRAM, libc::IPPROTO_UDP);
            assert_ne!(sock, usize::MAX);
            let null = std::ptr::null_mut();
            let mut template = [0u8; 145];
            let query = template.as_mut_ptr().add(1);
            query.add(8).cast::<u16>().write_unaligned(2);
            query.add(10).cast::<u16>().write_unaligned(443u16.to_be());
            query.add(12).cast::<[u8; 4]>().write_unaligned([127, 0, 0, 1]);
            let mut size = [0u8; 5];
            let len = size.as_mut_ptr().add(1).cast::<u32>();
            let mut data = [0xa5u8; 26];
            let info = data.as_mut_ptr().add(1).cast();
            assert_eq!(WSAQuerySocketSecurity(sock, query.cast(), 143, null, len, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEMSGSIZE);
            assert_eq!(len.read_unaligned(), 0);
            assert_eq!(WSAQuerySocketSecurity(sock, query.cast(), 144, null, len, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEMSGSIZE);
            assert_eq!(len.read_unaligned(), 24);
            len.write_unaligned(23);
            assert_eq!(WSAQuerySocketSecurity(sock, query.cast(), 144, info, len, null, null), SOCKET_ERROR);
            assert_eq!(data, [0xa5; 26]);
            assert_eq!(len.read_unaligned(), 24);
            assert_eq!(WSAQuerySocketSecurity(sock, query.cast(), 144, info, len, null, null), 0);
            assert_eq!(&data[1..25], &[0; 24]);
            assert_eq!((data[0], data[25]), (0xa5, 0xa5));
            query.add(136).cast::<u32>().write_unaligned(4);
            assert_eq!(WSAQuerySocketSecurity(sock, query.cast(), 144, info, len, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEOPNOTSUPP);
            assert_eq!(WSAImpersonateSocketPeer(sock, query.add(8), 16), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEOPNOTSUPP);
            assert_eq!(closesocket(sock), 0);
        }
    }

    #[test]
    fn socket_security_validates_unaligned_settings_and_never_claims_ipsec() {
        unsafe {
            use super::super::ws2_32::{closesocket, socket, WSAGetLastError};
            let mut ov = [0xa5u8; 32];
            let null = std::ptr::null_mut();
            let mut buf = [0u8; 9];
            let p = buf.as_mut_ptr().add(1);
            // Create an unbound socket only. No address lookup, binding or I/O.
            let sock = socket(2, libc::SOCK_DGRAM, libc::IPPROTO_UDP);
            assert_ne!(sock, usize::MAX);
            assert_eq!(WSASetSocketSecurity(sock, p, 7, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEMSGSIZE);
            p.cast::<u32>().write_unaligned(3);
            assert_eq!(WSASetSocketSecurity(sock, p, 8, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEINVAL);
            p.cast::<u32>().write_unaligned(0);
            p.add(4).cast::<u32>().write_unaligned(4);
            assert_eq!(WSASetSocketSecurity(sock, p, 8, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEINVAL);
            p.add(4).cast::<u32>().write_unaligned(1);
            assert_eq!(WSASetSocketSecurity(sock, p, 8, ov.as_mut_ptr().cast(), null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEOPNOTSUPP);
            assert_eq!(ov, [0xa5u8; 32]);
            assert_eq!(WSASetSocketSecurity(sock, std::ptr::null(), 0, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEOPNOTSUPP);
            assert_eq!(closesocket(sock), 0);
            assert_eq!(WSASetSocketSecurity(sock, p, 8, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), 10038); // WSAENOTSOCK
        }
    }

    #[test]
    fn socket_peer_names_check_read_boundaries_and_fail_closed() {
        unsafe {
            use super::super::ws2_32::{closesocket, socket, WSAGetLastError};
            let null = std::ptr::null_mut();
            let sock = socket(2, libc::SOCK_DGRAM, libc::IPPROTO_UDP);
            assert_ne!(sock, usize::MAX);
            assert_eq!(WSASetSocketPeerTargetName(sock, null, 0, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT);
            assert_eq!(WSADeleteSocketPeerTargetName(sock, std::ptr::null(), 0, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEFAULT);
            let mut buf = [0u8; 145];
            let p = buf.as_mut_ptr().add(1);
            p.add(8).cast::<u16>().write_unaligned(2);
            p.add(12).cast::<u32>().write_unaligned(0x0100007f);
            p.add(136).cast::<u32>().write_unaligned(4);
            assert_eq!(WSASetSocketPeerTargetName(sock, p.cast(), 143, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEMSGSIZE);
            assert_eq!(WSASetSocketPeerTargetName(sock, p.cast(), 144, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEOPNOTSUPP);
            assert_eq!(WSADeleteSocketPeerTargetName(sock, p.add(8), 15, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEMSGSIZE);
            assert_eq!(WSADeleteSocketPeerTargetName(sock, p.add(8), 16, null, null), SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAEOPNOTSUPP);
            assert_eq!(closesocket(sock), 0);
        }
    }

    #[test]
    fn engine_transactions_sublayers_filters_and_appid() {
        unsafe {
            let mut eng: HANDLE = std::ptr::null_mut();
            assert_eq!(
                FwpmEngineOpen0(std::ptr::null(), 10, std::ptr::null_mut(), std::ptr::null_mut(), &mut eng),
                ERROR_SUCCESS
            );
            assert!(!eng.is_null());

            assert_eq!(FwpmTransactionBegin0(eng, 0), ERROR_SUCCESS);
            assert_eq!(FwpmTransactionBegin0(eng, 0), FWP_E_TXN_IN_PROGRESS);
            assert_eq!(FwpmTransactionCommit0(eng), ERROR_SUCCESS);
            assert_eq!(FwpmTransactionAbort0(eng), FWP_E_NO_TXN_IN_PROGRESS);

            let mut sl_name = to_wide_z("TestSubLayer");
            let sl_key = guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeee0001");
            let sl = FwpmSubLayer0 {
                sub_layer_key: sl_key,
                display_data: FwpmDisplayData0 {
                    name: sl_name.as_mut_ptr(),
                    description: std::ptr::null_mut(),
                },
                flags: 0,
                provider_key: std::ptr::null_mut(),
                provider_data: FwpByteBlob {
                    size: 0,
                    data: std::ptr::null_mut(),
                },
                weight: 100,
            };
            assert_eq!(FwpmSubLayerAdd0(eng, &sl, std::ptr::null_mut()), ERROR_SUCCESS);
            assert_eq!(FwpmSubLayerAdd0(eng, &sl, std::ptr::null_mut()), FWP_E_ALREADY_EXISTS);

            let mut got_sl: *mut FwpmSubLayer0 = std::ptr::null_mut();
            assert_eq!(FwpmSubLayerGetByKey0(eng, &sl_key, &mut got_sl), ERROR_SUCCESS);
            assert!(!got_sl.is_null());
            assert_eq!(read_wide_z((*got_sl).display_data.name, 64), "TestSubLayer");
            assert_eq!((*got_sl).weight, 100);
            let mut raw_sl = got_sl as LPVOID;
            FwpmFreeMemory0(&mut raw_sl);
            assert!(raw_sl.is_null());

            // Add, enumerate, and delete a filter.
            let mut f_name = to_wide_z("AllowGameTraffic");
            let f_key = guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeee0002");
            let flt = FwpmFilter0Header {
                filter_key: f_key,
                display_data: FwpmDisplayData0 {
                    name: f_name.as_mut_ptr(),
                    description: std::ptr::null_mut(),
                },
                flags: 0,
                provider_key: std::ptr::null_mut(),
                provider_data: FwpByteBlob { size: 0, data: std::ptr::null_mut() },
                layer_key: Guid::ZERO,
                sub_layer_key: sl_key,
                weight_type: 0,
                weight_val: 0,
                num_filter_conditions: 0,
                filter_condition: std::ptr::null_mut(),
                action_type: 0x1002,
                action_key: Guid::ZERO,
                raw_context: 42,
                raw_context_hi: 0,
                reserved: std::ptr::null_mut(),
                filter_id: 0,
                effective_weight_type: 0,
                effective_weight_val: 0,
            };
            let mut fid = 0u64;
            assert_eq!(FwpmFilterAdd0(eng, &flt, std::ptr::null_mut(), &mut fid), ERROR_SUCCESS);
            assert!(fid > 0);

            let mut eh: HANDLE = std::ptr::null_mut();
            assert_eq!(FwpmFilterCreateEnumHandle0(eng, std::ptr::null_mut(), &mut eh), ERROR_SUCCESS);
            let mut entries: *mut *mut FwpmFilter0Header = std::ptr::null_mut();
            let mut returned = 0u32;
            assert_eq!(FwpmFilterEnum0(eng, eh, 16, &mut entries, &mut returned), ERROR_SUCCESS);
            assert!(returned >= 1);
            let mut raw_entries = entries as LPVOID;
            FwpmFreeMemory0(&mut raw_entries);
            assert_eq!(FwpmFilterDestroyEnumHandle0(eng, eh), ERROR_SUCCESS);

            assert_eq!(FwpmFilterDeleteById0(eng, fid), ERROR_SUCCESS);
            assert_eq!(FwpmSubLayerDeleteByKey0(eng, &sl_key), ERROR_SUCCESS);

            // FwpmGetAppIdFromFileName0
            let exe = to_wide_z("C:\\Games\\App.exe");
            let mut app_blob: *mut FwpByteBlob = std::ptr::null_mut();
            assert_eq!(FwpmGetAppIdFromFileName0(exe.as_ptr(), &mut app_blob), ERROR_SUCCESS);
            assert!(!app_blob.is_null());
            assert!((*app_blob).size > 0);
            let mut raw_blob = app_blob as LPVOID;
            FwpmFreeMemory0(&mut raw_blob);

            // FwpmEngineSetOption0 / GetOption0 with FWP_UINT32 and FWP_UINT64 (pointed-to u64).
            let mut opt32 = [0u8; 16];
            std::ptr::write_unaligned(opt32.as_mut_ptr() as *mut u32, FWP_UINT32);
            std::ptr::write_unaligned(opt32.as_mut_ptr().add(8) as *mut u32, 0x1234_5678);
            assert_eq!(FwpmEngineSetOption0(eng, 1, opt32.as_ptr()), ERROR_SUCCESS);
            let mut got32: LPVOID = std::ptr::null_mut();
            assert_eq!(FwpmEngineGetOption0(eng, 1, &mut got32), ERROR_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(got32 as *const u32), FWP_UINT32);
            assert_eq!(std::ptr::read_unaligned((got32 as *const u8).add(8) as *const u32), 0x1234_5678);
            FwpmFreeMemory0(&mut got32);

            let val64: u64 = 0xDEAD_BEEF_CAFE_BABEu64;
            let mut opt64 = [0u8; 16];
            std::ptr::write_unaligned(opt64.as_mut_ptr() as *mut u32, FWP_UINT64);
            std::ptr::write_unaligned(opt64.as_mut_ptr().add(8) as *mut *const u64, &val64 as *const u64);
            assert_eq!(FwpmEngineSetOption0(eng, 2, opt64.as_ptr()), ERROR_SUCCESS);
            let mut got64: LPVOID = std::ptr::null_mut();
            assert_eq!(FwpmEngineGetOption0(eng, 2, &mut got64), ERROR_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(got64 as *const u32), FWP_UINT64);
            let got64_ptr = std::ptr::read_unaligned((got64 as *const u8).add(8) as *const *const u64);
            assert!(!got64_ptr.is_null());
            assert_eq!(std::ptr::read_unaligned(got64_ptr), val64);
            FwpmFreeMemory0(&mut got64);

            // IPsecSaInitiateAsync0 must null *ah and return ERROR_NOT_SUPPORTED.
            let mut ah: HANDLE = 0x1234 as HANDLE;
            assert_eq!(
                IPsecSaInitiateAsync0(eng, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), &mut ah),
                ERROR_NOT_SUPPORTED
            );
            assert!(ah.is_null());

            assert_eq!(FwpmEngineClose0(eng), ERROR_SUCCESS);
        }
    }
}
