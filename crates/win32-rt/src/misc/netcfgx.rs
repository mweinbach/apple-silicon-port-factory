// Ported from Wine 11.23 dlls/netcfgx/ and include/netcfgx.idl (LGPL-2.1-or-later)
//! `netcfgx.dll`: Network Configuration Objects (`CLSID_CNetCfg`, `INetCfg`,
//! `INetCfgLock`, `IEnumNetCfgComponent`, `INetCfgComponent`) and installer entry points.

use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::strings::{read_wide_z, to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE,
    HRESULT, HWND, LPCWSTR, LPVOID, LPWSTR, S_FALSE, S_OK, ULONG,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & NETCFG error codes (netcfgx.idl)
// ---------------------------------------------------------------------------

pub const CLSID_CNETCFG: Guid = guid("5b035261-40f9-11d1-aaec-00805fc1270e");
pub const IID_INETCFG: Guid = guid("c0e8ae93-306e-11d1-aacf-00805fc1270e");
pub const IID_INETCFG_LOCK: Guid = guid("c0e8ae9f-306e-11d1-aacf-00805fc1270e");
pub const IID_INETCFG_COMPONENT: Guid = guid("c0e8ae99-306e-11d1-aacf-00805fc1270e");
pub const IID_IENUM_NETCFG_COMPONENT: Guid = guid("c0e8ae92-306e-11d1-aacf-00805fc1270e");

pub const GUID_DEVCLASS_NETTRANS: Guid = guid("4d36e975-e325-11ce-bfc1-08002be10318");
pub const GUID_DEVCLASS_NETCLIENT: Guid = guid("4d36e973-e325-11ce-bfc1-08002be10318");
pub const GUID_DEVCLASS_NETSERVICE: Guid = guid("4d36e974-e325-11ce-bfc1-08002be10318");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

pub const NETCFG_E_ALREADY_INITIALIZED: HRESULT = 0x8004_A020u32 as HRESULT;
pub const NETCFG_E_NOT_INITIALIZED: HRESULT = 0x8004_A021u32 as HRESULT;
pub const NETCFG_E_NO_WRITE_LOCK: HRESULT = 0x8004_A024u32 as HRESULT;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

unsafe fn alloc_cotask_wstr(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    let mem = CoTaskMemAlloc(w.len() * 2) as *mut u16;
    if mem.is_null() {
        return std::ptr::null_mut();
    }
    for (i, &u) in w.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), u);
    }
    mem
}

// ---------------------------------------------------------------------------
// INetCfgComponent & IEnumNetCfgComponent
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ComponentInfo {
    id: String,
    display_name: String,
    help_text: String,
    bind_name: String,
    class_guid: Guid,
    instance_guid: Guid,
    characteristics: DWORD,
}

fn default_components() -> Vec<ComponentInfo> {
    vec![
        ComponentInfo {
            id: "ms_tcpip".to_string(),
            display_name: "Internet Protocol Version 4 (TCP/IPv4)".to_string(),
            help_text: "Transmission Control Protocol/Internet Protocol.".to_string(),
            bind_name: "Tcpip".to_string(),
            class_guid: GUID_DEVCLASS_NETTRANS,
            instance_guid: guid("11111111-2222-3333-4444-555555550001"),
            characteristics: 0x0000_00A0,
        },
        ComponentInfo {
            id: "ms_tcpip6".to_string(),
            display_name: "Internet Protocol Version 6 (TCP/IPv6)".to_string(),
            help_text: "Internet Protocol Version 6.".to_string(),
            bind_name: "Tcpip6".to_string(),
            class_guid: GUID_DEVCLASS_NETTRANS,
            instance_guid: guid("11111111-2222-3333-4444-555555550002"),
            characteristics: 0x0000_00A0,
        },
        ComponentInfo {
            id: "ms_msclient".to_string(),
            display_name: "Client for Microsoft Networks".to_string(),
            help_text: "Allows your computer to access resources on a Microsoft network.".to_string(),
            bind_name: "LanmanWorkstation".to_string(),
            class_guid: GUID_DEVCLASS_NETCLIENT,
            instance_guid: guid("11111111-2222-3333-4444-555555550003"),
            characteristics: 0x0000_0080,
        },
    ]
}

struct NetCfgCompInner {
    info: Mutex<ComponentInfo>,
}
impl Drop for NetCfgCompInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}

unsafe extern "win64" fn comp_qi(this: *mut ComObj<NetCfgCompInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INETCFG_COMPONENT])
}
unsafe extern "win64" fn comp_get_display_name(this: *mut ComObj<NetCfgCompInner>, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).info.lock().unwrap_or_else(|e| e.into_inner()).display_name.clone();
    let p = alloc_cotask_wstr(&s);
    if p.is_null() { return E_OUTOFMEMORY; }
    std::ptr::write_unaligned(out, p);
    S_OK
}
unsafe extern "win64" fn comp_set_display_name(this: *mut ComObj<NetCfgCompInner>, name: LPCWSTR) -> HRESULT {
    if name.is_null() { return E_INVALIDARG; }
    ComObj::inner(this).info.lock().unwrap_or_else(|e| e.into_inner()).display_name = read_wide_z(name, DEFAULT_MAX_STR_LEN);
    S_OK
}
unsafe extern "win64" fn comp_get_help_text(this: *mut ComObj<NetCfgCompInner>, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).info.lock().unwrap_or_else(|e| e.into_inner()).help_text.clone();
    let p = alloc_cotask_wstr(&s);
    if p.is_null() { return E_OUTOFMEMORY; }
    std::ptr::write_unaligned(out, p);
    S_OK
}
unsafe extern "win64" fn comp_get_id(this: *mut ComObj<NetCfgCompInner>, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).info.lock().unwrap_or_else(|e| e.into_inner()).id.clone();
    let p = alloc_cotask_wstr(&s);
    if p.is_null() { return E_OUTOFMEMORY; }
    std::ptr::write_unaligned(out, p);
    S_OK
}
unsafe extern "win64" fn comp_get_characteristics(this: *mut ComObj<NetCfgCompInner>, out: *mut DWORD) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).info.lock().unwrap_or_else(|e| e.into_inner()).characteristics);
    S_OK
}
unsafe extern "win64" fn comp_get_instance_guid(this: *mut ComObj<NetCfgCompInner>, out: *mut Guid) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).info.lock().unwrap_or_else(|e| e.into_inner()).instance_guid);
    S_OK
}
unsafe extern "win64" fn comp_get_pnp_dev_node_id(_this: *mut ComObj<NetCfgCompInner>, out: *mut LPWSTR) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn comp_get_class_guid(this: *mut ComObj<NetCfgCompInner>, out: *mut Guid) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).info.lock().unwrap_or_else(|e| e.into_inner()).class_guid);
    S_OK
}
unsafe extern "win64" fn comp_get_bind_name(this: *mut ComObj<NetCfgCompInner>, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).info.lock().unwrap_or_else(|e| e.into_inner()).bind_name.clone();
    let p = alloc_cotask_wstr(&s);
    if p.is_null() { return E_OUTOFMEMORY; }
    std::ptr::write_unaligned(out, p);
    S_OK
}
unsafe extern "win64" fn comp_get_device_status(_this: *mut ComObj<NetCfgCompInner>, out: *mut ULONG) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn comp_open_param_key(_this: *mut ComObj<NetCfgCompInner>, out: *mut HANDLE) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn comp_raise_ui(_this: *mut ComObj<NetCfgCompInner>, _hwnd: HWND, _flags: DWORD, _ctx: LPVOID) -> HRESULT {
    E_NOTIMPL
}

fn comp_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        comp_qi as *const () as usize,
        com_add_ref::<NetCfgCompInner> as *const () as usize,
        com_release::<NetCfgCompInner> as *const () as usize,
        comp_get_display_name as *const () as usize,
        comp_set_display_name as *const () as usize,
        comp_get_help_text as *const () as usize,
        comp_get_id as *const () as usize,
        comp_get_characteristics as *const () as usize,
        comp_get_instance_guid as *const () as usize,
        comp_get_pnp_dev_node_id as *const () as usize,
        comp_get_class_guid as *const () as usize,
        comp_get_bind_name as *const () as usize,
        comp_get_device_status as *const () as usize,
        comp_open_param_key as *const () as usize,
        comp_raise_ui as *const () as usize,
    ])
}

fn create_component(info: ComponentInfo) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(comp_vtbl(), NetCfgCompInner { info: Mutex::new(info) }) as *mut c_void
}

struct EnumCompInner {
    state: Mutex<(Vec<ComponentInfo>, usize)>,
}
impl Drop for EnumCompInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn enum_comp_qi(this: *mut ComObj<EnumCompInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IENUM_NETCFG_COMPONENT])
}
unsafe extern "win64" fn enum_comp_next(this: *mut ComObj<EnumCompInner>, celt: ULONG, rgelt: *mut *mut c_void, fetched: *mut ULONG) -> HRESULT {
    if rgelt.is_null() && celt > 0 { return E_POINTER; }
    let items: Vec<ComponentInfo> = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let n = st.0.len().saturating_sub(st.1).min(celt as usize);
        let out = st.0[st.1..st.1 + n].to_vec();
        st.1 += n;
        out
    };
    for (i, c) in items.iter().enumerate() {
        std::ptr::write_unaligned(rgelt.add(i), create_component(c.clone()));
    }
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, items.len() as ULONG);
    }
    if items.len() == celt as usize { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn enum_comp_skip(this: *mut ComObj<EnumCompInner>, celt: ULONG) -> HRESULT {
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let n = st.0.len().saturating_sub(st.1).min(celt as usize);
    st.1 += n;
    if n == celt as usize { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn enum_comp_reset(this: *mut ComObj<EnumCompInner>) -> HRESULT {
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).1 = 0;
    S_OK
}
unsafe extern "win64" fn enum_comp_clone(this: *mut ComObj<EnumCompInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let (v, pos) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.0.clone(), st.1)
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(out, ComObj::new(enum_comp_vtbl(), EnumCompInner { state: Mutex::new((v, pos)) }) as *mut c_void);
    S_OK
}
fn enum_comp_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        enum_comp_qi as *const () as usize,
        com_add_ref::<EnumCompInner> as *const () as usize,
        com_release::<EnumCompInner> as *const () as usize,
        enum_comp_next as *const () as usize,
        enum_comp_skip as *const () as usize,
        enum_comp_reset as *const () as usize,
        enum_comp_clone as *const () as usize,
    ])
}

// ---------------------------------------------------------------------------
// CNetCfg (INetCfg + INetCfgLock)
// ---------------------------------------------------------------------------

struct NetCfgState {
    initialized: bool,
    write_lock_client: Option<String>,
    components: Vec<ComponentInfo>,
}

#[repr(C)]
struct NetCfgObj {
    cfg_vtbl: *const usize,
    lock_vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<NetCfgState>,
}

impl NetCfgObj {
    unsafe fn from_lock(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, lock_vtbl)) as *mut Self
    }
}

unsafe extern "win64" fn netcfg_qi(this: *mut NetCfgObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_INVALIDARG };
    if iid == IID_IUnknown || iid == IID_INETCFG {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_INETCFG_LOCK {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).lock_vtbl) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn netcfg_add_ref(this: *mut NetCfgObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn netcfg_release(this: *mut NetCfgObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn netcfg_initialize(this: *mut NetCfgObj, _reserved: LPVOID) -> HRESULT {
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.initialized {
        return NETCFG_E_ALREADY_INITIALIZED;
    }
    st.initialized = true;
    S_OK
}
unsafe extern "win64" fn netcfg_uninitialize(this: *mut NetCfgObj) -> HRESULT {
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return NETCFG_E_NOT_INITIALIZED;
    }
    st.initialized = false;
    S_OK
}
unsafe extern "win64" fn netcfg_apply(this: *mut NetCfgObj) -> HRESULT {
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized { return NETCFG_E_NOT_INITIALIZED; }
    if st.write_lock_client.is_none() { return NETCFG_E_NO_WRITE_LOCK; }
    S_OK
}
unsafe extern "win64" fn netcfg_cancel(this: *mut NetCfgObj) -> HRESULT {
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized { return NETCFG_E_NOT_INITIALIZED; }
    if st.write_lock_client.is_none() { return NETCFG_E_NO_WRITE_LOCK; }
    S_OK
}
unsafe extern "win64" fn netcfg_enum_components(this: *mut NetCfgObj, pguid_class: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let filter_class = read_guid(pguid_class);
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized { return NETCFG_E_NOT_INITIALIZED; }
    let list: Vec<ComponentInfo> = st
        .components
        .iter()
        .filter(|c| filter_class.is_none_or(|g| g == c.class_guid))
        .cloned()
        .collect();
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(
        out,
        ComObj::new(enum_comp_vtbl(), EnumCompInner { state: Mutex::new((list, 0)) }) as *mut c_void,
    );
    S_OK
}
unsafe extern "win64" fn netcfg_find_component(this: *mut NetCfgObj, inf_id: LPCWSTR, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if inf_id.is_null() { return E_INVALIDARG; }
    let target = read_wide_z(inf_id, DEFAULT_MAX_STR_LEN);
    let found = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.initialized { return NETCFG_E_NOT_INITIALIZED; }
        st.components.iter().find(|c| c.id.eq_ignore_ascii_case(&target)).cloned()
    };
    match found {
        Some(info) => { std::ptr::write_unaligned(out, create_component(info)); S_OK }
        None => S_FALSE,
    }
}
unsafe extern "win64" fn netcfg_query_class(_this: *mut NetCfgObj, _pguid_class: *const Guid, _riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

// INetCfgLock
unsafe extern "win64" fn lock_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    netcfg_qi(NetCfgObj::from_lock(this), riid, ppv)
}
unsafe extern "win64" fn lock_add_ref(this: *mut c_void) -> u32 {
    netcfg_add_ref(NetCfgObj::from_lock(this))
}
unsafe extern "win64" fn lock_release(this: *mut c_void) -> u32 {
    netcfg_release(NetCfgObj::from_lock(this))
}
unsafe extern "win64" fn lock_acquire(
    this: *mut c_void,
    _timeout: DWORD,
    client_desc: LPCWSTR,
    out_holder: *mut LPWSTR,
) -> HRESULT {
    write_null_out(out_holder);
    let parent = NetCfgObj::from_lock(this);
    let desc = read_wide_z(client_desc, DEFAULT_MAX_STR_LEN);
    let mut st = (*parent).state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref existing) = st.write_lock_client {
        if !out_holder.is_null() {
            std::ptr::write_unaligned(out_holder, alloc_cotask_wstr(existing));
        }
        return S_FALSE;
    }
    st.write_lock_client = Some(if desc.is_empty() { "Client".to_string() } else { desc });
    S_OK
}
unsafe extern "win64" fn lock_release_write(this: *mut c_void) -> HRESULT {
    let parent = NetCfgObj::from_lock(this);
    let mut st = (*parent).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.write_lock_client.take().is_some() {
        S_OK
    } else {
        NETCFG_E_NO_WRITE_LOCK
    }
}
unsafe extern "win64" fn lock_is_locked(this: *mut c_void, out_holder: *mut LPWSTR) -> HRESULT {
    write_null_out(out_holder);
    let parent = NetCfgObj::from_lock(this);
    let st = (*parent).state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref holder) = st.write_lock_client {
        if !out_holder.is_null() {
            std::ptr::write_unaligned(out_holder, alloc_cotask_wstr(holder));
        }
        S_OK
    } else {
        S_FALSE
    }
}

fn netcfg_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        netcfg_qi as *const () as usize,
        netcfg_add_ref as *const () as usize,
        netcfg_release as *const () as usize,
        netcfg_initialize as *const () as usize,
        netcfg_uninitialize as *const () as usize,
        netcfg_apply as *const () as usize,
        netcfg_cancel as *const () as usize,
        netcfg_enum_components as *const () as usize,
        netcfg_find_component as *const () as usize,
        netcfg_query_class as *const () as usize,
    ])
}

fn netcfg_lock_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        lock_qi as *const () as usize,
        lock_add_ref as *const () as usize,
        lock_release as *const () as usize,
        lock_acquire as *const () as usize,
        lock_release_write as *const () as usize,
        lock_is_locked as *const () as usize,
    ])
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL exports (netcfgx.spec)
// ---------------------------------------------------------------------------

struct NetCfgFactoryInner;
unsafe extern "win64" fn cf_qi(this: *mut ComObj<NetCfgFactoryInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}
unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<NetCfgFactoryInner>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if !outer.is_null() { return CLASS_E_NOAGGREGATION; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(NetCfgObj {
        cfg_vtbl: netcfg_vtbl(),
        lock_vtbl: netcfg_lock_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(NetCfgState {
            initialized: false,
            write_lock_client: None,
            components: default_components(),
        }),
    })) as *mut c_void;
    let hr = com_call_qi(obj, riid, ppv);
    com_call_release(obj);
    hr
}
unsafe extern "win64" fn cf_lock_server(_this: *mut ComObj<NetCfgFactoryInner>, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| Some(c.saturating_sub(1)));
    }
    S_OK
}
fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        cf_qi as *const () as usize,
        com_add_ref::<NetCfgFactoryInner> as *const () as usize,
        com_release::<NetCfgFactoryInner> as *const () as usize,
        cf_create_instance as *const () as usize,
        cf_lock_server as *const () as usize,
    ])
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else { return E_INVALIDARG };
    if clsid != CLSID_CNETCFG {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtbl(), NetCfgFactoryInner) as *mut c_void;
    let hr = com_call_qi(cf, riid, ppv);
    com_call_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT { S_OK }
pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT { S_OK }

pub unsafe extern "win64" fn HrDiAddComponentToINetCfg(_a: LPVOID, _b: LPVOID, _c: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn LanaCfgFromCommandArgs(_a: LPVOID) -> DWORD { crate::types::err::ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn ModemClassCoInstaller(_a: DWORD, _b: LPVOID, _c: LPVOID, _d: LPVOID) -> DWORD { 0 }
pub unsafe extern "win64" fn NetCfgDiagFromCommandArgs(_a: LPVOID) -> DWORD { crate::types::err::ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn NetCfgDiagRepairRegistryBindings(_a: LPVOID) -> DWORD { crate::types::err::ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn NetClassInstaller(_a: DWORD, _b: LPVOID, _c: LPVOID) -> DWORD { crate::types::err::ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn NetPropPageProvider(_a: LPVOID, _b: LPVOID, _c: LPVOID) -> BOOL { 0 }
pub unsafe extern "win64" fn RasAddBindings(_a: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn RasCountBindings(_a: LPVOID, out: *mut DWORD) -> HRESULT {
    if !out.is_null() { std::ptr::write_unaligned(out, 0); }
    S_OK
}
pub unsafe extern "win64" fn RasRemoveBindings(_a: LPVOID) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn SvchostChangeSvchostGroup(_a: LPCWSTR, _b: LPCWSTR) -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn UpdateLanaConfigUsingAnswerfile(_a: LPCWSTR) -> HRESULT { E_NOTIMPL }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::misc::ole32::CoTaskMemFree;

    #[test]
    fn netcfg_lock_and_component_lookup() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_CNETCFG, &IID_IClassFactory, &mut cf), S_OK);
            let mut cfg: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, (&IID_INETCFG as *const Guid) as u64, (&mut cfg as *mut *mut c_void) as u64),
                S_OK
            );
            com_call_release(cf);

            let mut lock: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(cfg, &IID_INETCFG_LOCK, &mut lock), S_OK);
            let desc = to_wide_z("Installer");
            assert_eq!(com_call_slot(lock, 3, 5000, desc.as_ptr() as u64, 0), S_OK);
            let mut holder: LPWSTR = std::ptr::null_mut();
            assert_eq!(com_call_slot(lock, 5, (&mut holder as *mut LPWSTR) as u64, 0, 0), S_OK);
            assert_eq!(read_wide_z(holder, 64), "Installer");
            CoTaskMemFree(holder as LPVOID);

            assert_eq!(com_call_slot(cfg, 3, 0, 0, 0), S_OK); // Initialize
            assert_eq!(com_call_slot(cfg, 3, 0, 0, 0), NETCFG_E_ALREADY_INITIALIZED);

            let tcpip = to_wide_z("ms_tcpip");
            let mut comp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cfg, 8, tcpip.as_ptr() as u64, (&mut comp as *mut *mut c_void) as u64, 0),
                S_OK
            );
            assert!(!comp.is_null());
            let mut dname: LPWSTR = std::ptr::null_mut();
            assert_eq!(com_call_slot(comp, 3, (&mut dname as *mut LPWSTR) as u64, 0, 0), S_OK);
            assert!(read_wide_z(dname, 128).contains("TCP/IPv4"));
            CoTaskMemFree(dname as LPVOID);
            com_call_release(comp);

            assert_eq!(com_call_slot(cfg, 5, 0, 0, 0), S_OK); // Apply with write lock held
            assert_eq!(com_call_slot(cfg, 4, 0, 0, 0), S_OK); // Uninitialize
            assert_eq!(com_call_slot(lock, 4, 0, 0, 0), S_OK); // ReleaseWriteLock

            com_call_release(lock);
            com_call_release(cfg);
        }
    }
}
