// Ported from Wine 11.23 dlls/pstorec/ and include/pstore.idl (LGPL-2.1-or-later)

//! `pstorec.dll`: Windows Protected Storage COM client & in-memory provider.
//!
//! Exports all 7 functions from `pstorec.spec` (`PStoreCreateInstance`,
//! `PStoreEnumProviders`, `GetPStoreProvider`, `DllGetClassObject`,
//! `DllCanUnloadNow`, `DllRegisterServer`, `DllUnregisterServer`) backed by
//! real COM implementations of `IPStore`, `IEnumPStoreTypes`, `IEnumPStoreItems`,
//! `IEnumPStoreProviders`, and `IClassFactory`.

use crate::com::{
    self, com_add_ref, com_release, guid, qi_helper, read_guid, write_null_out, ComObj, Guid,
    IID_IClassFactory,
};
use crate::strings::{from_wide, from_wide_opt};
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, HWND, LPCWSTR, LPVOID,
    LPWSTR, S_FALSE, S_OK,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// GUIDs, constants, and Win64 ABI structures (pstore.idl / pstore.h)
// ---------------------------------------------------------------------------

pub const CLSID_CPSTORE: Guid = guid("5a6f1ec3-2db1-11d0-8c39-00c04fd9126b");
pub const CLSID_PSTORE_ALT: Guid = guid("5a6f1ebe-2db1-11d0-8c39-00c04fd9126b");
pub const MS_BASE_PSTPROVIDER_ID: Guid = guid("df9d8cd0-1501-11d1-8c7a-00c04fc297eb");

pub const IID_IENUM_PSTORE_PROVIDERS: Guid = guid("5a6f1ebf-2db1-11d0-8c39-00c04fd9126b");
pub const IID_IPSTORE: Guid = guid("5a6f1ec0-2db1-11d0-8c39-00c04fd9126b");
pub const IID_IENUM_PSTORE_ITEMS: Guid = guid("5a6f1ec1-2db1-11d0-8c39-00c04fd9126b");
pub const IID_IENUM_PSTORE_TYPES: Guid = guid("789c1cbf-31ee-11d0-8c39-00c04fd9126b");

pub const PST_KEY_CURRENT_USER: u32 = 0;
pub const PST_KEY_LOCAL_MACHINE: u32 = 1;

pub const PST_NO_OVERWRITE: u32 = 0x0000_0002;
pub const PST_CF_NONE: u32 = 0x0000_0002;

pub const PST_E_OK: HRESULT = 0x0000_0000;
pub const PST_E_FAIL: HRESULT = 0x800C_0001u32 as i32;
pub const PST_E_TYPE_EXISTS: HRESULT = 0x800C_0004u32 as i32;
pub const PST_E_TYPE_NO_EXISTS: HRESULT = 0x800C_0005u32 as i32;
pub const PST_E_ITEM_EXISTS: HRESULT = 0x800C_000Du32 as i32;
pub const PST_E_ITEM_NO_ITEM: HRESULT = 0x800C_000Eu32 as i32;
pub const PST_E_ITEM_NOT_EMPTY: HRESULT = 0x800C_000Fu32 as i32;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const BASE_PROVIDER_NAME: &str = "System Protected Storage";

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PstProviderInfo {
    pub cb_size: u32,
    pub id: Guid,
    pub capabilities: u32,
    pub sz_provider_name: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<PstProviderInfo>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PstTypeInfo {
    pub cb_size: u32,
    pub _pad0: u32,
    pub sz_display_name: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<PstTypeInfo>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PstPromptInfo {
    pub cb_size: u32,
    pub dw_prompt_flags: u32,
    pub hwnd_app: HWND,
    pub sz_prompt: LPCWSTR,
}
const _: () = assert!(std::mem::size_of::<PstPromptInfo>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PstAccessClause {
    pub cb_size: u32,
    pub clause_type: u32,
    pub cb_clause_data: u32,
    pub _pad0: u32,
    pub pb_clause_data: *mut u8,
}
const _: () = assert!(std::mem::size_of::<PstAccessClause>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PstAccessRule {
    pub cb_size: u32,
    pub access_mode_flags: u32,
    pub c_clauses: u32,
    pub _pad0: u32,
    pub rg_clauses: *mut PstAccessClause,
}
const _: () = assert!(std::mem::size_of::<PstAccessRule>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PstAccessRuleset {
    pub cb_size: u32,
    pub c_rules: u32,
    pub rg_rules: *mut PstAccessRule,
}
const _: () = assert!(std::mem::size_of::<PstAccessRuleset>() == 16);

// ---------------------------------------------------------------------------
// In-memory Protected Storage database
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct SubtypeRecord {
    display_name: String,
    items: BTreeMap<String, Vec<u8>>,
    open_items: HashSet<String>,
}

#[derive(Clone, Default)]
struct TypeRecord {
    display_name: String,
    subtypes: BTreeMap<[u8; 16], SubtypeRecord>,
}

#[derive(Default)]
struct ProviderDb {
    params: HashMap<u32, Vec<u8>>,
    /// `(key, type_guid_bytes)` -> `TypeRecord`
    types: BTreeMap<(u32, [u8; 16]), TypeRecord>,
}

fn db_map() -> &'static Mutex<HashMap<[u8; 16], ProviderDb>> {
    static DB: OnceLock<Mutex<HashMap<[u8; 16], ProviderDb>>> = OnceLock::new();
    DB.get_or_init(|| Mutex::new(HashMap::new()))
}

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

fn is_valid_key(key: u32) -> bool {
    key == PST_KEY_CURRENT_USER || key == PST_KEY_LOCAL_MACHINE
}

/// Allocate a `CoTaskMemAlloc` NUL-terminated UTF-16 string.
unsafe fn alloc_cotask_wide(s: &str) -> LPWSTR {
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let ptr = crate::heap::alloc(units.len() * 2, false) as *mut u16;
    if ptr.is_null() {
        return std::ptr::null_mut();
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(ptr.add(i), u);
    }
    ptr
}

/// Allocate a single `CoTaskMemAlloc` block containing `PstProviderInfo` + trailing UTF-16 name.
unsafe fn alloc_provider_info(id: Guid, name: &str) -> *mut PstProviderInfo {
    let hdr_sz = std::mem::size_of::<PstProviderInfo>();
    let units: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let total = hdr_sz + units.len() * 2;
    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        return std::ptr::null_mut();
    }
    let name_ptr = base.add(hdr_sz) as *mut u16;
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(name_ptr.add(i), u);
    }
    let info_ptr = base as *mut PstProviderInfo;
    std::ptr::write_unaligned(
        info_ptr,
        PstProviderInfo {
            cb_size: std::mem::size_of::<PstProviderInfo>() as u32,
            id,
            capabilities: 0,
            sz_provider_name: name_ptr,
        },
    );
    info_ptr
}

/// Allocate a single `CoTaskMemAlloc` block containing `PstTypeInfo` + trailing UTF-16 display name.
unsafe fn alloc_type_info(display_name: &str) -> *mut PstTypeInfo {
    let hdr_sz = std::mem::size_of::<PstTypeInfo>();
    let units: Vec<u16> = display_name.encode_utf16().chain(std::iter::once(0)).collect();
    let total = hdr_sz + units.len() * 2;
    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        return std::ptr::null_mut();
    }
    let name_ptr = base.add(hdr_sz) as *mut u16;
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(name_ptr.add(i), u);
    }
    let info_ptr = base as *mut PstTypeInfo;
    std::ptr::write_unaligned(
        info_ptr,
        PstTypeInfo {
            cb_size: std::mem::size_of::<PstTypeInfo>() as u32,
            _pad0: 0,
            sz_display_name: name_ptr,
        },
    );
    info_ptr
}

// ---------------------------------------------------------------------------
// IEnumPStoreTypes (7 vtable slots: QI, AddRef, Release, Next, Skip, Reset, Clone)
// ---------------------------------------------------------------------------

struct EnumTypesState {
    items: Vec<Guid>,
    pos: Mutex<usize>,
}

fn enum_types_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            et_qi as *const () as usize,
            com_add_ref::<EnumTypesState> as *const () as usize,
            et_release as *const () as usize,
            et_next as *const () as usize,
            et_skip as *const () as usize,
            et_reset as *const () as usize,
            et_clone as *const () as usize,
        ]
    })
}

fn new_enum_types(items: Vec<Guid>, pos: usize) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        enum_types_vtbl(),
        EnumTypesState {
            items,
            pos: Mutex::new(pos),
        },
    ) as *mut c_void
}

unsafe extern "win64" fn et_qi(
    this: *mut ComObj<EnumTypesState>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IENUM_PSTORE_TYPES])
}

unsafe extern "win64" fn et_release(this: *mut ComObj<EnumTypesState>) -> u32 {
    if this.is_null() {
        return 0;
    }
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    rem
}

unsafe extern "win64" fn et_next(
    this: *mut ComObj<EnumTypesState>,
    celt: u32,
    rgelt: *mut Guid,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if celt > 0 && rgelt.is_null() {
        return E_POINTER;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let mut pos = st.pos.lock().unwrap_or_else(|e| e.into_inner());
    let mut fetched = 0u32;
    while fetched < celt && *pos < st.items.len() {
        std::ptr::write_unaligned(rgelt.add(fetched as usize), st.items[*pos]);
        *pos += 1;
        fetched += 1;
    }
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, fetched);
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn et_skip(this: *mut ComObj<EnumTypesState>, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let mut pos = st.pos.lock().unwrap_or_else(|e| e.into_inner());
    let rem = st.items.len().saturating_sub(*pos);
    let step = (celt as usize).min(rem);
    *pos += step;
    if step == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn et_reset(this: *mut ComObj<EnumTypesState>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *(*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn et_clone(
    this: *mut ComObj<EnumTypesState>,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppv_null_check(ppenum) {
        return E_POINTER;
    }
    write_null_out(ppenum);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let pos = *st.pos.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(ppenum, new_enum_types(st.items.clone(), pos));
    S_OK
}

// ---------------------------------------------------------------------------
// IEnumPStoreItems (7 vtable slots: QI, AddRef, Release, Next, Skip, Reset, Clone)
// ---------------------------------------------------------------------------

struct EnumItemsState {
    items: Vec<String>,
    pos: Mutex<usize>,
}

fn enum_items_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            ei_qi as *const () as usize,
            com_add_ref::<EnumItemsState> as *const () as usize,
            ei_release as *const () as usize,
            ei_next as *const () as usize,
            ei_skip as *const () as usize,
            ei_reset as *const () as usize,
            ei_clone as *const () as usize,
        ]
    })
}

fn new_enum_items(items: Vec<String>, pos: usize) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        enum_items_vtbl(),
        EnumItemsState {
            items,
            pos: Mutex::new(pos),
        },
    ) as *mut c_void
}

unsafe extern "win64" fn ei_qi(
    this: *mut ComObj<EnumItemsState>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IENUM_PSTORE_ITEMS])
}

unsafe extern "win64" fn ei_release(this: *mut ComObj<EnumItemsState>) -> u32 {
    if this.is_null() {
        return 0;
    }
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    rem
}

unsafe extern "win64" fn ei_next(
    this: *mut ComObj<EnumItemsState>,
    celt: u32,
    rgelt: *mut LPWSTR,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if celt > 0 && rgelt.is_null() {
        return E_POINTER;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let mut pos = st.pos.lock().unwrap_or_else(|e| e.into_inner());
    let mut fetched = 0u32;
    while fetched < celt && *pos < st.items.len() {
        let w = alloc_cotask_wide(&st.items[*pos]);
        if w.is_null() {
            for k in 0..fetched as usize {
                let p = std::ptr::read_unaligned(rgelt.add(k));
                crate::heap::free(p as *mut c_void);
            }
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(rgelt.add(fetched as usize), w);
        *pos += 1;
        fetched += 1;
    }
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, fetched);
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn ei_skip(this: *mut ComObj<EnumItemsState>, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let mut pos = st.pos.lock().unwrap_or_else(|e| e.into_inner());
    let rem = st.items.len().saturating_sub(*pos);
    let step = (celt as usize).min(rem);
    *pos += step;
    if step == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn ei_reset(this: *mut ComObj<EnumItemsState>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *(*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn ei_clone(
    this: *mut ComObj<EnumItemsState>,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppv_null_check(ppenum) {
        return E_POINTER;
    }
    write_null_out(ppenum);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let pos = *st.pos.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(ppenum, new_enum_items(st.items.clone(), pos));
    S_OK
}

// ---------------------------------------------------------------------------
// IEnumPStoreProviders (7 vtable slots)
// ---------------------------------------------------------------------------

struct EnumProvidersState {
    providers: Vec<(Guid, String)>,
    pos: Mutex<usize>,
}

fn enum_providers_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            ep_qi as *const () as usize,
            com_add_ref::<EnumProvidersState> as *const () as usize,
            ep_release as *const () as usize,
            ep_next as *const () as usize,
            ep_skip as *const () as usize,
            ep_reset as *const () as usize,
            ep_clone as *const () as usize,
        ]
    })
}

fn new_enum_providers(providers: Vec<(Guid, String)>, pos: usize) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        enum_providers_vtbl(),
        EnumProvidersState {
            providers,
            pos: Mutex::new(pos),
        },
    ) as *mut c_void
}

unsafe extern "win64" fn ep_qi(
    this: *mut ComObj<EnumProvidersState>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IENUM_PSTORE_PROVIDERS])
}

unsafe extern "win64" fn ep_release(this: *mut ComObj<EnumProvidersState>) -> u32 {
    if this.is_null() {
        return 0;
    }
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    rem
}

unsafe extern "win64" fn ep_next(
    this: *mut ComObj<EnumProvidersState>,
    celt: u32,
    rgelt: *mut *mut PstProviderInfo,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if celt > 0 && rgelt.is_null() {
        return E_POINTER;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let mut pos = st.pos.lock().unwrap_or_else(|e| e.into_inner());
    let mut fetched = 0u32;
    while fetched < celt && *pos < st.providers.len() {
        let (id, ref name) = st.providers[*pos];
        let p = alloc_provider_info(id, name);
        if p.is_null() {
            for k in 0..fetched as usize {
                let q = std::ptr::read_unaligned(rgelt.add(k));
                crate::heap::free(q as *mut c_void);
            }
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(rgelt.add(fetched as usize), p);
        *pos += 1;
        fetched += 1;
    }
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, fetched);
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn ep_skip(this: *mut ComObj<EnumProvidersState>, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let mut pos = st.pos.lock().unwrap_or_else(|e| e.into_inner());
    let rem = st.providers.len().saturating_sub(*pos);
    let step = (celt as usize).min(rem);
    *pos += step;
    if step == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn ep_reset(this: *mut ComObj<EnumProvidersState>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *(*this).inner.pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn ep_clone(
    this: *mut ComObj<EnumProvidersState>,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppv_null_check(ppenum) {
        return E_POINTER;
    }
    write_null_out(ppenum);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = &(*this).inner;
    let pos = *st.pos.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(ppenum, new_enum_providers(st.providers.clone(), pos));
    S_OK
}

// ---------------------------------------------------------------------------
// IPStore COM object (22 vtable slots matching pstore.idl / pstorec.c)
// ---------------------------------------------------------------------------

struct PStoreState {
    provider_id: Guid,
}

fn pstore_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            ps_qi as *const () as usize,
            com_add_ref::<PStoreState> as *const () as usize,
            ps_release as *const () as usize,
            ps_get_info as *const () as usize,
            ps_get_prov_param as *const () as usize,
            ps_set_prov_param as *const () as usize,
            ps_create_type as *const () as usize,
            ps_get_type_info as *const () as usize,
            ps_delete_type as *const () as usize,
            ps_create_subtype as *const () as usize,
            ps_get_subtype_info as *const () as usize,
            ps_delete_subtype as *const () as usize,
            ps_read_access_ruleset as *const () as usize,
            ps_write_access_ruleset as *const () as usize,
            ps_enum_types as *const () as usize,
            ps_enum_subtypes as *const () as usize,
            ps_delete_item as *const () as usize,
            ps_read_item as *const () as usize,
            ps_write_item as *const () as usize,
            ps_open_item as *const () as usize,
            ps_close_item as *const () as usize,
            ps_enum_items as *const () as usize,
        ]
    })
}

fn new_pstore(provider_id: Guid) -> *mut ComObj<PStoreState> {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(pstore_vtbl(), PStoreState { provider_id })
}

#[inline]
fn ppv_null_check<T>(p: *mut T) -> bool {
    p.is_null()
}

unsafe extern "win64" fn ps_qi(
    this: *mut ComObj<PStoreState>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPSTORE])
}

unsafe extern "win64" fn ps_release(this: *mut ComObj<PStoreState>) -> u32 {
    if this.is_null() {
        return 0;
    }
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    rem
}

unsafe extern "win64" fn ps_get_info(
    this: *mut ComObj<PStoreState>,
    pp_properties: *mut *mut PstProviderInfo,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_properties.is_null() {
        return E_POINTER;
    }
    let id = (*this).inner.provider_id;
    let info = alloc_provider_info(id, BASE_PROVIDER_NAME);
    if info.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(pp_properties, info);
    PST_E_OK
}

unsafe extern "win64" fn ps_get_prov_param(
    this: *mut ComObj<PStoreState>,
    dw_param: DWORD,
    pcb_data: *mut DWORD,
    ppb_data: *mut *mut u8,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() || pcb_data.is_null() || ppb_data.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pcb_data, 0);
    std::ptr::write_unaligned(ppb_data, std::ptr::null_mut());
    let prov = (*this).inner.provider_id.to_bytes();
    let val = {
        let dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
        dbs.get(&prov).and_then(|d| d.params.get(&dw_param).cloned())
    };
    let Some(bytes) = val else {
        return PST_E_ITEM_NO_ITEM;
    };
    let buf = crate::heap::alloc(bytes.len().max(1), false) as *mut u8;
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    }
    std::ptr::write_unaligned(pcb_data, bytes.len() as u32);
    std::ptr::write_unaligned(ppb_data, buf);
    PST_E_OK
}

unsafe extern "win64" fn ps_set_prov_param(
    this: *mut ComObj<PStoreState>,
    dw_param: DWORD,
    cb_data: DWORD,
    pb_data: *const u8,
    _pdw_flags: *const DWORD,
) -> HRESULT {
    if this.is_null() || (cb_data > 0 && pb_data.is_null()) {
        return E_INVALIDARG;
    }
    let data = if cb_data == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(pb_data, cb_data as usize).to_vec()
    };
    let prov = (*this).inner.provider_id.to_bytes();
    let mut dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
    dbs.entry(prov).or_default().params.insert(dw_param, data);
    PST_E_OK
}

unsafe extern "win64" fn ps_create_type(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_type: *const Guid,
    p_info: *const PstTypeInfo,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) {
        return E_INVALIDARG;
    }
    let Some(ty) = read_guid(p_type) else {
        return E_INVALIDARG;
    };
    let display_name = if !p_info.is_null() {
        let info = std::ptr::read_unaligned(p_info);
        from_wide_opt(info.sz_display_name).unwrap_or_default()
    } else {
        String::new()
    };
    let prov = (*this).inner.provider_id.to_bytes();
    let mut dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
    let db = dbs.entry(prov).or_default();
    let k = (key, ty.to_bytes());
    if db.types.contains_key(&k) {
        return PST_E_TYPE_EXISTS;
    }
    db.types.insert(
        k,
        TypeRecord {
            display_name,
            subtypes: BTreeMap::new(),
        },
    );
    PST_E_OK
}

unsafe extern "win64" fn ps_get_type_info(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_type: *const Guid,
    pp_info: *mut *mut PstTypeInfo,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) || pp_info.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_info, std::ptr::null_mut());
    let Some(ty) = read_guid(p_type) else {
        return E_INVALIDARG;
    };
    let prov = (*this).inner.provider_id.to_bytes();
    let name = {
        let dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
        dbs.get(&prov)
            .and_then(|d| d.types.get(&(key, ty.to_bytes())))
            .map(|t| t.display_name.clone())
    };
    let Some(display) = name else {
        return PST_E_TYPE_NO_EXISTS;
    };
    let out = alloc_type_info(&display);
    if out.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(pp_info, out);
    PST_E_OK
}

unsafe extern "win64" fn ps_delete_type(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_type: *const Guid,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) {
        return E_INVALIDARG;
    }
    let Some(ty) = read_guid(p_type) else {
        return E_INVALIDARG;
    };
    let prov = (*this).inner.provider_id.to_bytes();
    let mut dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
    let Some(db) = dbs.get_mut(&prov) else {
        return PST_E_TYPE_NO_EXISTS;
    };
    let k = (key, ty.to_bytes());
    let Some(rec) = db.types.get(&k) else {
        return PST_E_TYPE_NO_EXISTS;
    };
    if !rec.subtypes.is_empty() {
        return PST_E_ITEM_NOT_EMPTY;
    }
    db.types.remove(&k);
    PST_E_OK
}

unsafe extern "win64" fn ps_create_subtype(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_type: *const Guid,
    p_subtype: *const Guid,
    p_info: *const PstTypeInfo,
    _p_rules: *const PstAccessRuleset,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) {
        return E_INVALIDARG;
    }
    let (Some(ty), Some(sub)) = (read_guid(p_type), read_guid(p_subtype)) else {
        return E_INVALIDARG;
    };
    let display_name = if !p_info.is_null() {
        let info = std::ptr::read_unaligned(p_info);
        from_wide_opt(info.sz_display_name).unwrap_or_default()
    } else {
        String::new()
    };
    let prov = (*this).inner.provider_id.to_bytes();
    let mut dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
    let Some(db) = dbs.get_mut(&prov) else {
        return PST_E_TYPE_NO_EXISTS;
    };
    let Some(trec) = db.types.get_mut(&(key, ty.to_bytes())) else {
        return PST_E_TYPE_NO_EXISTS;
    };
    let sk = sub.to_bytes();
    if trec.subtypes.contains_key(&sk) {
        return PST_E_TYPE_EXISTS;
    }
    trec.subtypes.insert(
        sk,
        SubtypeRecord {
            display_name,
            items: BTreeMap::new(),
            open_items: HashSet::new(),
        },
    );
    PST_E_OK
}

unsafe extern "win64" fn ps_get_subtype_info(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_type: *const Guid,
    p_subtype: *const Guid,
    pp_info: *mut *mut PstTypeInfo,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) || pp_info.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_info, std::ptr::null_mut());
    let (Some(ty), Some(sub)) = (read_guid(p_type), read_guid(p_subtype)) else {
        return E_INVALIDARG;
    };
    let prov = (*this).inner.provider_id.to_bytes();
    let name = {
        let dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
        dbs.get(&prov)
            .and_then(|d| d.types.get(&(key, ty.to_bytes())))
            .and_then(|t| t.subtypes.get(&sub.to_bytes()))
            .map(|s| s.display_name.clone())
    };
    let Some(display) = name else {
        return PST_E_TYPE_NO_EXISTS;
    };
    let out = alloc_type_info(&display);
    if out.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(pp_info, out);
    PST_E_OK
}

unsafe extern "win64" fn ps_delete_subtype(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_type: *const Guid,
    p_subtype: *const Guid,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) {
        return E_INVALIDARG;
    }
    let (Some(ty), Some(sub)) = (read_guid(p_type), read_guid(p_subtype)) else {
        return E_INVALIDARG;
    };
    let prov = (*this).inner.provider_id.to_bytes();
    let mut dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
    let Some(db) = dbs.get_mut(&prov) else {
        return PST_E_TYPE_NO_EXISTS;
    };
    let Some(trec) = db.types.get_mut(&(key, ty.to_bytes())) else {
        return PST_E_TYPE_NO_EXISTS;
    };
    let sk = sub.to_bytes();
    let Some(srec) = trec.subtypes.get(&sk) else {
        return PST_E_TYPE_NO_EXISTS;
    };
    if !srec.items.is_empty() {
        return PST_E_ITEM_NOT_EMPTY;
    }
    trec.subtypes.remove(&sk);
    PST_E_OK
}

unsafe extern "win64" fn ps_read_access_ruleset(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_type: *const Guid,
    p_subtype: *const Guid,
    _p_info: *const PstTypeInfo,
    pp_rules: *mut *mut PstAccessRuleset,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) || pp_rules.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_rules, std::ptr::null_mut());
    let (Some(ty), Some(sub)) = (read_guid(p_type), read_guid(p_subtype)) else {
        return E_INVALIDARG;
    };
    let prov = (*this).inner.provider_id.to_bytes();
    let exists = {
        let dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
        dbs.get(&prov)
            .and_then(|d| d.types.get(&(key, ty.to_bytes())))
            .and_then(|t| t.subtypes.get(&sub.to_bytes()))
            .is_some()
    };
    if !exists {
        return PST_E_TYPE_NO_EXISTS;
    }
    let rules = crate::heap::alloc(std::mem::size_of::<PstAccessRuleset>(), true)
        as *mut PstAccessRuleset;
    if rules.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(
        rules,
        PstAccessRuleset {
            cb_size: std::mem::size_of::<PstAccessRuleset>() as u32,
            c_rules: 0,
            rg_rules: std::ptr::null_mut(),
        },
    );
    std::ptr::write_unaligned(pp_rules, rules);
    PST_E_OK
}

unsafe extern "win64" fn ps_write_access_ruleset(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_type: *const Guid,
    p_subtype: *const Guid,
    _p_info: *const PstTypeInfo,
    _p_rules: *const PstAccessRuleset,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) {
        return E_INVALIDARG;
    }
    let (Some(ty), Some(sub)) = (read_guid(p_type), read_guid(p_subtype)) else {
        return E_INVALIDARG;
    };
    let prov = (*this).inner.provider_id.to_bytes();
    let exists = {
        let dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
        dbs.get(&prov)
            .and_then(|d| d.types.get(&(key, ty.to_bytes())))
            .and_then(|t| t.subtypes.get(&sub.to_bytes()))
            .is_some()
    };
    if exists { PST_E_OK } else { PST_E_TYPE_NO_EXISTS }
}

unsafe extern "win64" fn ps_enum_types(
    this: *mut ComObj<PStoreState>,
    key: u32,
    _dw_flags: DWORD,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) {
        return E_INVALIDARG;
    }
    if ppenum.is_null() {
        return E_POINTER;
    }
    let prov = (*this).inner.provider_id.to_bytes();
    let list: Vec<Guid> = {
        let dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
        dbs.get(&prov)
            .map(|d| {
                d.types
                    .keys()
                    .filter(|(k, _)| *k == key)
                    .map(|(_, g)| Guid::from_bytes(*g))
                    .collect()
            })
            .unwrap_or_default()
    };
    std::ptr::write_unaligned(ppenum, new_enum_types(list, 0));
    PST_E_OK
}

unsafe extern "win64" fn ps_enum_subtypes(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_type: *const Guid,
    _dw_flags: DWORD,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) {
        return E_INVALIDARG;
    }
    if ppenum.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppenum, std::ptr::null_mut());
    let Some(ty) = read_guid(p_type) else {
        return E_INVALIDARG;
    };
    let prov = (*this).inner.provider_id.to_bytes();
    let list: Option<Vec<Guid>> = {
        let dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
        dbs.get(&prov)
            .and_then(|d| d.types.get(&(key, ty.to_bytes())))
            .map(|t| t.subtypes.keys().map(|g| Guid::from_bytes(*g)).collect())
    };
    let Some(subtypes) = list else {
        return PST_E_TYPE_NO_EXISTS;
    };
    std::ptr::write_unaligned(ppenum, new_enum_types(subtypes, 0));
    PST_E_OK
}

unsafe extern "win64" fn ps_delete_item(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_item_type: *const Guid,
    p_item_subtype: *const Guid,
    sz_item_name: LPCWSTR,
    _p_prompt_info: *const PstPromptInfo,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) || sz_item_name.is_null() {
        return E_INVALIDARG;
    }
    let (Some(ty), Some(sub)) = (read_guid(p_item_type), read_guid(p_item_subtype)) else {
        return E_INVALIDARG;
    };
    let item_name = from_wide(sz_item_name);
    let prov = (*this).inner.provider_id.to_bytes();
    let mut dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
    let Some(srec) = dbs
        .get_mut(&prov)
        .and_then(|d| d.types.get_mut(&(key, ty.to_bytes())))
        .and_then(|t| t.subtypes.get_mut(&sub.to_bytes()))
    else {
        return PST_E_TYPE_NO_EXISTS;
    };
    srec.open_items.remove(&item_name);
    if srec.items.remove(&item_name).is_some() {
        PST_E_OK
    } else {
        PST_E_ITEM_NO_ITEM
    }
}

unsafe extern "win64" fn ps_read_item(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_item_type: *const Guid,
    p_item_subtype: *const Guid,
    sz_item_name: LPCWSTR,
    pcb_data: *mut DWORD,
    ppb_data: *mut *mut u8,
    _p_prompt_info: *const PstPromptInfo,
    _dw_flags: usize,
) -> HRESULT {
    if this.is_null()
        || !is_valid_key(key)
        || sz_item_name.is_null()
        || pcb_data.is_null()
        || ppb_data.is_null()
    {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pcb_data, 0);
    std::ptr::write_unaligned(ppb_data, std::ptr::null_mut());
    let (Some(ty), Some(sub)) = (read_guid(p_item_type), read_guid(p_item_subtype)) else {
        return E_INVALIDARG;
    };
    let item_name = from_wide(sz_item_name);
    let prov = (*this).inner.provider_id.to_bytes();
    let found = {
        let dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
        let Some(srec) = dbs
            .get(&prov)
            .and_then(|d| d.types.get(&(key, ty.to_bytes())))
            .and_then(|t| t.subtypes.get(&sub.to_bytes()))
        else {
            return PST_E_TYPE_NO_EXISTS;
        };
        srec.items.get(&item_name).cloned()
    };
    let Some(data) = found else {
        return PST_E_ITEM_NO_ITEM;
    };
    let buf = crate::heap::alloc(data.len().max(1), false) as *mut u8;
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    if !data.is_empty() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), buf, data.len());
    }
    std::ptr::write_unaligned(pcb_data, data.len() as u32);
    std::ptr::write_unaligned(ppb_data, buf);
    PST_E_OK
}

// Args 9+ use `usize` so Darwin ARM64 stack arguments occupy full 8-byte Win64
// qword slots (matching `host_call_asm`) instead of packing 4-byte DWORDs.
unsafe extern "win64" fn ps_write_item(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_item_type: *const Guid,
    p_item_subtype: *const Guid,
    sz_item_name: LPCWSTR,
    cb_data: DWORD,
    pb_data: *const u8,
    _p_prompt_info: *const PstPromptInfo,
    _dw_default_confirmation_style: usize,
    dw_flags: usize,
) -> HRESULT {
    let dw_flags = dw_flags as DWORD;
    if this.is_null()
        || !is_valid_key(key)
        || sz_item_name.is_null()
        || (cb_data > 0 && pb_data.is_null())
    {
        return E_INVALIDARG;
    }
    let (Some(ty), Some(sub)) = (read_guid(p_item_type), read_guid(p_item_subtype)) else {
        return E_INVALIDARG;
    };
    let item_name = from_wide(sz_item_name);
    let bytes = if cb_data == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(pb_data, cb_data as usize).to_vec()
    };
    let prov = (*this).inner.provider_id.to_bytes();
    let mut dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
    let Some(srec) = dbs
        .get_mut(&prov)
        .and_then(|d| d.types.get_mut(&(key, ty.to_bytes())))
        .and_then(|t| t.subtypes.get_mut(&sub.to_bytes()))
    else {
        return PST_E_TYPE_NO_EXISTS;
    };
    if (dw_flags & PST_NO_OVERWRITE) != 0 && srec.items.contains_key(&item_name) {
        return PST_E_ITEM_EXISTS;
    }
    srec.items.insert(item_name, bytes);
    PST_E_OK
}

unsafe extern "win64" fn ps_open_item(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_item_type: *const Guid,
    p_item_subtype: *const Guid,
    sz_item_name: LPCWSTR,
    _mode_flags: DWORD,
    _p_prompt_info: *const PstPromptInfo,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) || sz_item_name.is_null() {
        return E_INVALIDARG;
    }
    let (Some(ty), Some(sub)) = (read_guid(p_item_type), read_guid(p_item_subtype)) else {
        return E_INVALIDARG;
    };
    let item_name = from_wide(sz_item_name);
    let prov = (*this).inner.provider_id.to_bytes();
    let mut dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
    let Some(srec) = dbs
        .get_mut(&prov)
        .and_then(|d| d.types.get_mut(&(key, ty.to_bytes())))
        .and_then(|t| t.subtypes.get_mut(&sub.to_bytes()))
    else {
        return PST_E_TYPE_NO_EXISTS;
    };
    if !srec.items.contains_key(&item_name) {
        return PST_E_ITEM_NO_ITEM;
    }
    srec.open_items.insert(item_name);
    PST_E_OK
}

unsafe extern "win64" fn ps_close_item(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_item_type: *const Guid,
    p_item_subtype: *const Guid,
    sz_item_name: LPCWSTR,
    _dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) || sz_item_name.is_null() {
        return E_INVALIDARG;
    }
    let (Some(ty), Some(sub)) = (read_guid(p_item_type), read_guid(p_item_subtype)) else {
        return E_INVALIDARG;
    };
    let item_name = from_wide(sz_item_name);
    let prov = (*this).inner.provider_id.to_bytes();
    let mut dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
    let Some(srec) = dbs
        .get_mut(&prov)
        .and_then(|d| d.types.get_mut(&(key, ty.to_bytes())))
        .and_then(|t| t.subtypes.get_mut(&sub.to_bytes()))
    else {
        return PST_E_TYPE_NO_EXISTS;
    };
    srec.open_items.remove(&item_name);
    PST_E_OK
}

unsafe extern "win64" fn ps_enum_items(
    this: *mut ComObj<PStoreState>,
    key: u32,
    p_item_type: *const Guid,
    p_item_subtype: *const Guid,
    _dw_flags: DWORD,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || !is_valid_key(key) {
        return E_INVALIDARG;
    }
    if ppenum.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppenum, std::ptr::null_mut());
    let (Some(ty), Some(sub)) = (read_guid(p_item_type), read_guid(p_item_subtype)) else {
        return E_INVALIDARG;
    };
    let prov = (*this).inner.provider_id.to_bytes();
    let names: Option<Vec<String>> = {
        let dbs = db_map().lock().unwrap_or_else(|e| e.into_inner());
        dbs.get(&prov)
            .and_then(|d| d.types.get(&(key, ty.to_bytes())))
            .and_then(|t| t.subtypes.get(&sub.to_bytes()))
            .map(|s| s.items.keys().cloned().collect())
    };
    let Some(list) = names else {
        return PST_E_TYPE_NO_EXISTS;
    };
    std::ptr::write_unaligned(ppenum, new_enum_items(list, 0));
    PST_E_OK
}

// ---------------------------------------------------------------------------
// IClassFactory for PStore (5 vtable slots)
// ---------------------------------------------------------------------------

struct PStoreClassFactory {
    provider_id: Guid,
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<PStoreClassFactory> as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<PStoreClassFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_release(this: *mut ComObj<PStoreClassFactory>) -> u32 {
    if this.is_null() {
        return 0;
    }
    let rem = com_release(this);
    if rem == 0 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
    rem
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<PStoreClassFactory>,
    p_unk_outer: *mut c_void,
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
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let prov = (*this).inner.provider_id;
    let obj = new_pstore(prov);
    let hr = ps_qi(obj, riid, ppv);
    ps_release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<PStoreClassFactory>,
    f_lock: BOOL,
) -> HRESULT {
    if f_lock != FALSE {
        SERVER_LOCKS.fetch_add(1, Ordering::Relaxed);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

// ============================================================================
// Exported Win64 APIs (pstorec.spec — all 7 exports)
// ============================================================================

pub unsafe extern "win64" fn PStoreCreateInstance(
    pp_provider: *mut *mut c_void,
    p_provider_id: *const Guid,
    _p_reserved: LPVOID,
    _dw_flags: DWORD,
) -> HRESULT {
    if pp_provider.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_provider);
    let id = read_guid(p_provider_id).unwrap_or(MS_BASE_PSTPROVIDER_ID);
    let obj = new_pstore(id);
    std::ptr::write_unaligned(pp_provider, obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn GetPStoreProvider(
    p_provider_id: *const Guid,
    pp_provider: *mut *mut c_void,
) -> HRESULT {
    PStoreCreateInstance(pp_provider, p_provider_id, std::ptr::null_mut(), 0)
}

pub unsafe extern "win64" fn PStoreEnumProviders(
    _dw_flags: DWORD,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppenum.is_null() {
        return E_POINTER;
    }
    write_null_out(ppenum);
    let providers = vec![(MS_BASE_PSTPROVIDER_ID, BASE_PROVIDER_NAME.to_string())];
    std::ptr::write_unaligned(ppenum, new_enum_providers(providers, 0));
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    if clsid != CLSID_CPSTORE
        && clsid != CLSID_PSTORE_ALT
        && clsid != MS_BASE_PSTPROVIDER_ID
        && clsid != IID_IPSTORE
    {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(
        cf_vtbl(),
        PStoreClassFactory {
            provider_id: MS_BASE_PSTPROVIDER_ID,
        },
    );
    let hr = cf_qi(cf, riid, ppv);
    cf_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, IID_IUnknown};
    use crate::strings::to_wide_z;

    #[test]
    fn exports_present_in_pstorec_table() {
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "GetPStoreProvider",
            "PStoreCreateInstance",
            "PStoreEnumProviders",
        ] {
            assert!(
                crate::lookup("pstorec.dll", sym).is_some(),
                "missing pstorec.dll!{sym}"
            );
        }
    }

    #[test]
    fn pstore_com_full_crud_and_enumerators() {
        unsafe {
            // Create via DllGetClassObject -> IClassFactory -> IPStore
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_CPSTORE, &IID_IClassFactory, &mut cf), S_OK);
            assert!(!cf.is_null());

            let mut store: *mut c_void = std::ptr::null_mut();
            let cf_obj = cf as *mut ComObj<PStoreClassFactory>;
            assert_eq!(
                cf_create_instance(cf_obj, std::ptr::null_mut(), &IID_IPSTORE, &mut store),
                S_OK
            );
            assert!(!store.is_null());
            com_call_release(cf);

            // QI for IUnknown & IPStore
            let mut unk: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(store, &IID_IUnknown, &mut unk), S_OK);
            com_call_release(unk);

            // Provider info
            let ps = store as *mut ComObj<PStoreState>;
            let mut info_ptr: *mut PstProviderInfo = std::ptr::null_mut();
            assert_eq!(ps_get_info(ps, &mut info_ptr), PST_E_OK);
            let info = std::ptr::read_unaligned(info_ptr);
            assert_eq!(info.id, MS_BASE_PSTPROVIDER_ID);
            assert_eq!(from_wide(info.sz_provider_name), BASE_PROVIDER_NAME);
            crate::heap::free(info_ptr as *mut c_void);

            // Create type + subtype + write/read/enum/delete item
            let ty_guid = guid("11111111-2222-3333-4444-555555555555");
            let sub_guid = guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
            let mut ty_name = to_wide_z("Test Type");
            let mut sub_name = to_wide_z("Test Subtype");
            let tinfo = PstTypeInfo {
                cb_size: std::mem::size_of::<PstTypeInfo>() as u32,
                _pad0: 0,
                sz_display_name: ty_name.as_mut_ptr(),
            };
            let sinfo = PstTypeInfo {
                cb_size: std::mem::size_of::<PstTypeInfo>() as u32,
                _pad0: 0,
                sz_display_name: sub_name.as_mut_ptr(),
            };
            assert_eq!(ps_create_type(ps, PST_KEY_CURRENT_USER, &ty_guid, &tinfo, 0), PST_E_OK);
            assert_eq!(
                ps_create_type(ps, PST_KEY_CURRENT_USER, &ty_guid, &tinfo, 0),
                PST_E_TYPE_EXISTS
            );
            assert_eq!(
                ps_create_subtype(
                    ps,
                    PST_KEY_CURRENT_USER,
                    &ty_guid,
                    &sub_guid,
                    &sinfo,
                    std::ptr::null(),
                    0
                ),
                PST_E_OK
            );

            // Write and read back secret item
            let item_name = to_wide_z("CredKey1");
            let secret = b"super-secret-value";
            assert_eq!(
                ps_write_item(
                    ps,
                    PST_KEY_CURRENT_USER,
                    &ty_guid,
                    &sub_guid,
                    item_name.as_ptr(),
                    secret.len() as u32,
                    secret.as_ptr(),
                    std::ptr::null(),
                    PST_CF_NONE as usize,
                    0
                ),
                PST_E_OK
            );
            assert_eq!(
                ps_write_item(
                    ps,
                    PST_KEY_CURRENT_USER,
                    &ty_guid,
                    &sub_guid,
                    item_name.as_ptr(),
                    secret.len() as u32,
                    secret.as_ptr(),
                    std::ptr::null(),
                    PST_CF_NONE as usize,
                    PST_NO_OVERWRITE as usize
                ),
                PST_E_ITEM_EXISTS
            );

            let mut out_len = 0u32;
            let mut out_ptr: *mut u8 = std::ptr::null_mut();
            assert_eq!(
                ps_read_item(
                    ps,
                    PST_KEY_CURRENT_USER,
                    &ty_guid,
                    &sub_guid,
                    item_name.as_ptr(),
                    &mut out_len,
                    &mut out_ptr,
                    std::ptr::null(),
                    0
                ),
                PST_E_OK
            );
            assert_eq!(out_len as usize, secret.len());
            assert_eq!(std::slice::from_raw_parts(out_ptr, out_len as usize), secret);
            crate::heap::free(out_ptr as *mut c_void);

            // EnumItems
            let mut enum_items: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                ps_enum_items(ps, PST_KEY_CURRENT_USER, &ty_guid, &sub_guid, 0, &mut enum_items),
                PST_E_OK
            );
            let ei = enum_items as *mut ComObj<EnumItemsState>;
            let mut got_name: LPWSTR = std::ptr::null_mut();
            let mut fetched = 0u32;
            assert_eq!(ei_next(ei, 1, &mut got_name, &mut fetched), S_OK);
            assert_eq!(fetched, 1);
            assert_eq!(from_wide(got_name), "CredKey1");
            crate::heap::free(got_name as *mut c_void);
            com_call_release(enum_items);

            // EnumTypes
            let mut enum_types: *mut c_void = std::ptr::null_mut();
            assert_eq!(ps_enum_types(ps, PST_KEY_CURRENT_USER, 0, &mut enum_types), PST_E_OK);
            let et = enum_types as *mut ComObj<EnumTypesState>;
            let mut got_guid = Guid::ZERO;
            assert_eq!(et_next(et, 1, &mut got_guid, &mut fetched), S_OK);
            assert_eq!(fetched, 1);
            com_call_release(enum_types);

            // Delete item, subtype, type cleanly
            assert_eq!(
                ps_delete_item(
                    ps,
                    PST_KEY_CURRENT_USER,
                    &ty_guid,
                    &sub_guid,
                    item_name.as_ptr(),
                    std::ptr::null(),
                    0
                ),
                PST_E_OK
            );
            assert_eq!(
                ps_delete_subtype(ps, PST_KEY_CURRENT_USER, &ty_guid, &sub_guid, 0),
                PST_E_OK
            );
            assert_eq!(ps_delete_type(ps, PST_KEY_CURRENT_USER, &ty_guid, 0), PST_E_OK);
            com_call_release(store);

            // PStoreEnumProviders
            let mut enum_prov: *mut c_void = std::ptr::null_mut();
            assert_eq!(PStoreEnumProviders(0, &mut enum_prov), S_OK);
            let ep = enum_prov as *mut ComObj<EnumProvidersState>;
            let mut prov_info: *mut PstProviderInfo = std::ptr::null_mut();
            assert_eq!(ep_next(ep, 1, &mut prov_info, &mut fetched), S_OK);
            assert_eq!(fetched, 1);
            assert_eq!(std::ptr::read_unaligned(prov_info).id, MS_BASE_PSTPROVIDER_ID);
            crate::heap::free(prov_info as *mut c_void);
            com_call_release(enum_prov);
        }
    }

    #[test]
    fn pstore_write_item_raw_10_arg_qword_stack_abi() {
        unsafe {
            let mut store: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                PStoreCreateInstance(&mut store, std::ptr::null(), std::ptr::null_mut(), 0),
                S_OK
            );
            let ps = store as *mut ComObj<PStoreState>;
            let ty_guid = guid("22222222-3333-4444-5555-666666666666");
            let sub_guid = guid("bbbbbbbb-cccc-dddd-eeee-ffffffffffff");
            assert_eq!(ps_create_type(ps, PST_KEY_CURRENT_USER, &ty_guid, std::ptr::null(), 0), PST_E_OK);
            assert_eq!(
                ps_create_subtype(
                    ps,
                    PST_KEY_CURRENT_USER,
                    &ty_guid,
                    &sub_guid,
                    std::ptr::null(),
                    std::ptr::null(),
                    0
                ),
                PST_E_OK
            );

            // Invoke vtable slot 18 (IPStore::WriteItem) using 10 raw 64-bit qword slots,
            // matching host_call_asm / Win64 stack layout on aarch64-apple-darwin.
            type RawWriteItemFn = unsafe extern "win64" fn(
                u64, u64, u64, u64, u64, u64, u64, u64, u64, u64,
            ) -> HRESULT;
            let vtbl = std::ptr::read_unaligned(store as *const *const usize);
            let write_fn: RawWriteItemFn = std::mem::transmute(std::ptr::read_unaligned(vtbl.add(18)));

            let item_name = to_wide_z("AbiKey10");
            let v1 = b"first";
            let v2 = b"second";

            // Initial write
            assert_eq!(
                write_fn(
                    store as u64,
                    PST_KEY_CURRENT_USER as u64,
                    &ty_guid as *const Guid as u64,
                    &sub_guid as *const Guid as u64,
                    item_name.as_ptr() as u64,
                    v1.len() as u64,
                    v1.as_ptr() as u64,
                    0,
                    PST_CF_NONE as u64,
                    0,
                ),
                PST_E_OK
            );

            // Case 1: arg 9 has zero upper 32 bits, arg 10 has PST_NO_OVERWRITE at [sp+8] -> must reject
            assert_eq!(
                write_fn(
                    store as u64,
                    PST_KEY_CURRENT_USER as u64,
                    &ty_guid as *const Guid as u64,
                    &sub_guid as *const Guid as u64,
                    item_name.as_ptr() as u64,
                    v2.len() as u64,
                    v2.as_ptr() as u64,
                    0,
                    PST_CF_NONE as u64,
                    PST_NO_OVERWRITE as u64,
                ),
                PST_E_ITEM_EXISTS
            );

            // Case 2: arg 9 has poisoned upper 32 bits (all 1s, including PST_NO_OVERWRITE bit),
            // arg 10 is 0 at [sp+8] -> must overwrite cleanly
            assert_eq!(
                write_fn(
                    store as u64,
                    PST_KEY_CURRENT_USER as u64,
                    &ty_guid as *const Guid as u64,
                    &sub_guid as *const Guid as u64,
                    item_name.as_ptr() as u64,
                    v2.len() as u64,
                    v2.as_ptr() as u64,
                    0,
                    0xFFFF_FFFF_0000_0000u64 | (PST_CF_NONE as u64),
                    0,
                ),
                PST_E_OK
            );

            let mut out_len = 0u32;
            let mut out_ptr: *mut u8 = std::ptr::null_mut();
            assert_eq!(
                ps_read_item(
                    ps,
                    PST_KEY_CURRENT_USER,
                    &ty_guid,
                    &sub_guid,
                    item_name.as_ptr(),
                    &mut out_len,
                    &mut out_ptr,
                    std::ptr::null(),
                    0
                ),
                PST_E_OK
            );
            assert_eq!(std::slice::from_raw_parts(out_ptr, out_len as usize), v2);
            crate::heap::free(out_ptr as *mut c_void);

            assert_eq!(
                ps_delete_item(ps, PST_KEY_CURRENT_USER, &ty_guid, &sub_guid, item_name.as_ptr(), std::ptr::null(), 0),
                PST_E_OK
            );
            assert_eq!(ps_delete_subtype(ps, PST_KEY_CURRENT_USER, &ty_guid, &sub_guid, 0), PST_E_OK);
            assert_eq!(ps_delete_type(ps, PST_KEY_CURRENT_USER, &ty_guid, 0), PST_E_OK);
            com_call_release(store);
        }
    }

    #[test]
    fn pstore_null_release_does_not_underflow_live_objects() {
        unsafe {
            let before = LIVE_OBJECTS.load(Ordering::Acquire);
            assert_eq!(et_release(std::ptr::null_mut()), 0);
            assert_eq!(ei_release(std::ptr::null_mut()), 0);
            assert_eq!(ep_release(std::ptr::null_mut()), 0);
            assert_eq!(ps_release(std::ptr::null_mut()), 0);
            assert_eq!(cf_release(std::ptr::null_mut()), 0);
            assert_eq!(LIVE_OBJECTS.load(Ordering::Acquire), before);
            if before == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
                assert_eq!(DllCanUnloadNow(), S_OK);
            }
        }
    }
}
