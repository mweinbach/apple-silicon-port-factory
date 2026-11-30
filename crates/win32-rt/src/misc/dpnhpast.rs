// Ported from Wine 11.23 dlls/dpnhpast/ and include/dpnathlp.h (LGPL-2.1-or-later)

//! `dpnhpast.dll`: DirectPlay NAT Helper (PAST) runtime.
//!
//! Exports `DirectPlayNATHelpCreate` (ordinal 1), `DllGetClassObject`,
//! `DllCanUnloadNow`, `DllRegisterServer`, and `DllUnregisterServer`, backed by
//! a full `IDirectPlayNATHelp` COM object (13 vtable slots) and `IClassFactory`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::types::{
    BOOL, DWORD, DWORD_PTR, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HANDLE, HRESULT, INT,
    S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(1, "DirectPlayNATHelpCreate")];

// ============================================================================
// Constants, GUIDs & Structures (dpnathlp.h)
// ============================================================================

pub const CLSID_DIRECTPLAY_NATHELP_PAST: Guid = guid("963ab779-16a1-477c-a36d-cb5e711938f7");
pub const CLSID_DIRECTPLAY_NATHELP_UPNP: Guid = guid("b9c2e9c4-68c1-4d42-a7a1-e76a26982ad6");
pub const IID_IDIRECTPLAY_NATHELP: Guid = guid("154940b6-2278-4a2f-9101-9ba9f431f603");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

const fn make_dpnh_failure(code: u32) -> HRESULT {
    (0x8000_0000u32 | (0x015u32 << 16) | (0xF000u32 + code)) as HRESULT
}

pub const DPNH_OK: HRESULT = S_OK;
pub const DPNHERR_ALREADYINITIALIZED: HRESULT = make_dpnh_failure(0x10);
pub const DPNHERR_BUFFERTOOSMALL: HRESULT = make_dpnh_failure(0x20);
pub const DPNHERR_INVALIDFLAGS: HRESULT = make_dpnh_failure(0x30);
pub const DPNHERR_INVALIDOBJECT: HRESULT = make_dpnh_failure(0x40);
pub const DPNHERR_INVALIDPARAM: HRESULT = E_INVALIDARG;
pub const DPNHERR_INVALIDPOINTER: HRESULT = E_POINTER;
pub const DPNHERR_NOMAPPING: HRESULT = make_dpnh_failure(0x50);
pub const DPNHERR_NOTINITIALIZED: HRESULT = make_dpnh_failure(0x70);
pub const DPNHERR_GENERIC: HRESULT = E_FAIL;

pub const DPNHGETCAPS_UPDATESERVERSTATUS: DWORD = 0x01;
pub const DPNHINITIALIZE_DISABLEGATEWAYSUPPORT: DWORD = 0x01;
pub const DPNHINITIALIZE_DISABLELOCALFIREWALLSUPPORT: DWORD = 0x02;
pub const DPNHREGISTERPORTS_TCP: DWORD = 0x01;
pub const DPNHREGISTERPORTS_FIXEDPORTS: DWORD = 0x02;
pub const DPNHREGISTERPORTS_SHAREDPORTS: DWORD = 0x04;
pub const DPNHADDRESSTYPE_TCP: DWORD = 0x01;
pub const DPNHADDRESSTYPE_FIXEDPORTS: DWORD = 0x02;
pub const DPNHADDRESSTYPE_SHAREDPORTS: DWORD = 0x04;
pub const DPNHQUERYADDRESS_TCP: DWORD = 0x01;
pub const DPNHQUERYADDRESS_CACHEFOUND: DWORD = 0x02;
pub const DPNHQUERYADDRESS_CACHENOTFOUND: DWORD = 0x04;
pub const DPNHQUERYADDRESS_CHECKFORPRIVATEBUTUNMAPPED: DWORD = 0x08;
pub const DPNHGETREGISTEREDADDRESSES_LOCALFIREWALLREMAPONLY: DWORD = 0x01;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct DpnhCaps {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub dw_num_registered_ports: DWORD,
    pub dw_min_lease_time_remaining: DWORD,
    pub dw_recommended_get_caps_interval: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpnhCaps>() == 20);

// ============================================================================
// IDirectPlayNATHelp COM Object (shared with dpnhupnp.rs)
// ============================================================================

static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static NEXT_REG_HANDLE: AtomicUsize = AtomicUsize::new(0x4E48_0001);

#[derive(Clone)]
struct RegisteredPortEntry {
    addresses: Vec<u8>,
    addr_count: u32,
    flags: u32,
    lease_ms: u32,
}

#[derive(Default)]
struct NatHelpState {
    initialized: bool,
    init_flags: u32,
    alert_event: usize,
    alert_iocp: usize,
    alert_completion_key: u32,
    alert_max_threads: u32,
    registered: HashMap<usize, RegisteredPortEntry>,
}

pub(crate) struct NatHelpInner {
    state: Mutex<NatHelpState>,
}

impl Drop for NatHelpInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PNatHelp = *mut ComObj<NatHelpInner>;

unsafe extern "win64" fn nathelp_qi(
    this: PNatHelp,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDIRECTPLAY_NATHELP])
}

unsafe extern "win64" fn nathelp_initialize(this: PNatHelp, dw_flags: DWORD) -> HRESULT {
    if this.is_null() {
        return DPNHERR_INVALIDOBJECT;
    }
    let allowed = DPNHINITIALIZE_DISABLEGATEWAYSUPPORT | DPNHINITIALIZE_DISABLELOCALFIREWALLSUPPORT;
    if (dw_flags & !allowed) != 0 {
        return DPNHERR_INVALIDFLAGS;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.initialized {
        return DPNHERR_ALREADYINITIALIZED;
    }
    st.initialized = true;
    st.init_flags = dw_flags;
    DPNH_OK
}

unsafe extern "win64" fn nathelp_close(this: PNatHelp, dw_flags: DWORD) -> HRESULT {
    if this.is_null() {
        return DPNHERR_INVALIDOBJECT;
    }
    if dw_flags != 0 {
        return DPNHERR_INVALIDFLAGS;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DPNHERR_NOTINITIALIZED;
    }
    st.initialized = false;
    st.registered.clear();
    st.alert_event = 0;
    st.alert_iocp = 0;
    DPNH_OK
}

unsafe extern "win64" fn nathelp_get_caps(
    this: PNatHelp,
    p_caps: *mut DpnhCaps,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DPNHERR_INVALIDOBJECT;
    }
    if p_caps.is_null() {
        return DPNHERR_INVALIDPOINTER;
    }
    if (dw_flags & !DPNHGETCAPS_UPDATESERVERSTATUS) != 0 {
        return DPNHERR_INVALIDFLAGS;
    }
    let cap_in = std::ptr::read_unaligned(p_caps);
    if cap_in.dw_size != std::mem::size_of::<DpnhCaps>() as u32 {
        return DPNHERR_INVALIDPARAM;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DPNHERR_NOTINITIALIZED;
    }
    let num_ports: u32 = st.registered.values().map(|e| e.addr_count).sum();
    let min_lease = st.registered.values().map(|e| e.lease_ms).min().unwrap_or(0);
    std::ptr::write_unaligned(
        p_caps,
        DpnhCaps {
            dw_size: std::mem::size_of::<DpnhCaps>() as u32,
            dw_flags: 0,
            dw_num_registered_ports: num_ports,
            dw_min_lease_time_remaining: min_lease,
            dw_recommended_get_caps_interval: 60_000,
        },
    );
    DPNH_OK
}

unsafe extern "win64" fn nathelp_register_ports(
    this: PNatHelp,
    local_addrs: *const u8,
    addr_size: DWORD,
    num_addrs: DWORD,
    lease_time: DWORD,
    ph_registered: *mut DWORD_PTR,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DPNHERR_INVALIDOBJECT;
    }
    if local_addrs.is_null() || ph_registered.is_null() {
        return DPNHERR_INVALIDPOINTER;
    }
    let allowed =
        DPNHREGISTERPORTS_TCP | DPNHREGISTERPORTS_FIXEDPORTS | DPNHREGISTERPORTS_SHAREDPORTS;
    if (dw_flags & !allowed) != 0 {
        return DPNHERR_INVALIDFLAGS;
    }
    if addr_size == 0 || num_addrs == 0 || addr_size > 1024 * 64 {
        return DPNHERR_INVALIDPARAM;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DPNHERR_NOTINITIALIZED;
    }
    let mut buf = vec![0u8; addr_size as usize];
    std::ptr::copy_nonoverlapping(local_addrs, buf.as_mut_ptr(), addr_size as usize);
    let handle = NEXT_REG_HANDLE.fetch_add(1, Ordering::Relaxed);
    let mut addr_flags = 0u32;
    if (dw_flags & DPNHREGISTERPORTS_TCP) != 0 {
        addr_flags |= DPNHADDRESSTYPE_TCP;
    }
    if (dw_flags & DPNHREGISTERPORTS_FIXEDPORTS) != 0 {
        addr_flags |= DPNHADDRESSTYPE_FIXEDPORTS;
    }
    if (dw_flags & DPNHREGISTERPORTS_SHAREDPORTS) != 0 {
        addr_flags |= DPNHADDRESSTYPE_SHAREDPORTS;
    }
    st.registered.insert(
        handle,
        RegisteredPortEntry {
            addresses: buf,
            addr_count: num_addrs,
            flags: addr_flags,
            lease_ms: if lease_time == 0 { 1_800_000 } else { lease_time },
        },
    );
    std::ptr::write_unaligned(ph_registered, handle);
    DPNH_OK
}

unsafe extern "win64" fn nathelp_get_registered_addresses(
    this: PNatHelp,
    h_registered: *const DWORD_PTR,
    public_addrs: *mut u8,
    addr_size: *mut DWORD,
    addr_flags: *mut DWORD,
    remaining: *mut DWORD,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DPNHERR_INVALIDOBJECT;
    }
    if h_registered.is_null() || addr_size.is_null() {
        return DPNHERR_INVALIDPOINTER;
    }
    if (dw_flags & !DPNHGETREGISTEREDADDRESSES_LOCALFIREWALLREMAPONLY) != 0 {
        return DPNHERR_INVALIDFLAGS;
    }
    let handle = std::ptr::read_unaligned(h_registered);
    let cap = std::ptr::read_unaligned(addr_size) as usize;
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DPNHERR_NOTINITIALIZED;
    }
    let Some(entry) = st.registered.get(&handle) else {
        return DPNHERR_INVALIDPARAM;
    };
    let needed = entry.addresses.len();
    std::ptr::write_unaligned(addr_size, needed as DWORD);
    if !addr_flags.is_null() {
        std::ptr::write_unaligned(addr_flags, entry.flags);
    }
    if !remaining.is_null() {
        std::ptr::write_unaligned(remaining, entry.lease_ms);
    }
    if public_addrs.is_null() || cap < needed {
        return DPNHERR_BUFFERTOOSMALL;
    }
    std::ptr::copy_nonoverlapping(entry.addresses.as_ptr(), public_addrs, needed);
    DPNH_OK
}

unsafe extern "win64" fn nathelp_deregister_ports(
    this: PNatHelp,
    h_registered: DWORD_PTR,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DPNHERR_INVALIDOBJECT;
    }
    if dw_flags != 0 {
        return DPNHERR_INVALIDFLAGS;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DPNHERR_NOTINITIALIZED;
    }
    if st.registered.remove(&h_registered).is_some() {
        DPNH_OK
    } else {
        DPNHERR_INVALIDPARAM
    }
}

unsafe extern "win64" fn nathelp_query_address(
    this: PNatHelp,
    p_source: *const u8,
    p_query: *const u8,
    p_response: *mut u8,
    i_address_size: INT,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DPNHERR_INVALIDOBJECT;
    }
    if p_source.is_null() || p_query.is_null() || p_response.is_null() {
        return DPNHERR_INVALIDPOINTER;
    }
    if i_address_size <= 0 {
        return DPNHERR_INVALIDPARAM;
    }
    let allowed = DPNHQUERYADDRESS_TCP
        | DPNHQUERYADDRESS_CACHEFOUND
        | DPNHQUERYADDRESS_CACHENOTFOUND
        | DPNHQUERYADDRESS_CHECKFORPRIVATEBUTUNMAPPED;
    if (dw_flags & !allowed) != 0 {
        return DPNHERR_INVALIDFLAGS;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DPNHERR_NOTINITIALIZED;
    }
    // No external NAT gateway mapping is present on the host by default.
    DPNHERR_NOMAPPING
}

unsafe extern "win64" fn nathelp_set_alert_event(
    this: PNatHelp,
    h_event: HANDLE,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DPNHERR_INVALIDOBJECT;
    }
    if dw_flags != 0 {
        return DPNHERR_INVALIDFLAGS;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DPNHERR_NOTINITIALIZED;
    }
    st.alert_event = h_event as usize;
    DPNH_OK
}

unsafe extern "win64" fn nathelp_set_alert_iocp(
    this: PNatHelp,
    h_iocp: HANDLE,
    dw_completion: DWORD,
    dw_max_threads: DWORD,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DPNHERR_INVALIDOBJECT;
    }
    if dw_flags != 0 {
        return DPNHERR_INVALIDFLAGS;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DPNHERR_NOTINITIALIZED;
    }
    st.alert_iocp = h_iocp as usize;
    st.alert_completion_key = dw_completion;
    st.alert_max_threads = dw_max_threads;
    DPNH_OK
}

unsafe extern "win64" fn nathelp_extend_lease(
    this: PNatHelp,
    h_registered: DWORD_PTR,
    dw_lease_time: DWORD,
    dw_flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return DPNHERR_INVALIDOBJECT;
    }
    if dw_flags != 0 {
        return DPNHERR_INVALIDFLAGS;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.initialized {
        return DPNHERR_NOTINITIALIZED;
    }
    let Some(entry) = st.registered.get_mut(&h_registered) else {
        return DPNHERR_INVALIDPARAM;
    };
    entry.lease_ms = if dw_lease_time == 0 { 1_800_000 } else { dw_lease_time };
    DPNH_OK
}

fn nathelp_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            nathelp_qi as *const () as usize,
            com_add_ref::<NatHelpInner> as *const () as usize,
            com_release::<NatHelpInner> as *const () as usize,
            nathelp_initialize as *const () as usize,
            nathelp_close as *const () as usize,
            nathelp_get_caps as *const () as usize,
            nathelp_register_ports as *const () as usize,
            nathelp_get_registered_addresses as *const () as usize,
            nathelp_deregister_ports as *const () as usize,
            nathelp_query_address as *const () as usize,
            nathelp_set_alert_event as *const () as usize,
            nathelp_set_alert_iocp as *const () as usize,
            nathelp_extend_lease as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_nathelp_instance(
    p_iid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return DPNHERR_INVALIDPOINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(p_iid) else {
        return DPNHERR_INVALIDPOINTER;
    };
    if iid != IID_IDIRECTPLAY_NATHELP && iid != IID_IUnknown {
        return E_NOINTERFACE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        nathelp_vtbl(),
        NatHelpInner { state: Mutex::new(NatHelpState::default()) },
    );
    std::ptr::write_unaligned(ppv, obj as *mut c_void);
    DPNH_OK
}

// ============================================================================
// IClassFactory
// ============================================================================

struct ClassFactoryInner;
type PCF = *mut ComObj<ClassFactoryInner>;

unsafe extern "win64" fn cf_qi(this: PCF, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: PCF,
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_nathelp_instance(riid, ppv)
}

unsafe extern "win64" fn cf_lock_server(_this: PCF, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ClassFactoryInner> as *const () as usize,
            com_release::<ClassFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn nathelp_get_class_object(
    expected_clsid: Guid,
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != expected_clsid {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtbl(), ClassFactoryInner);
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub(crate) fn nathelp_can_unload() -> HRESULT {
    if SERVER_LOCKS.load(Ordering::Acquire) == 0 && ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

// ============================================================================
// DLL Exports (dpnhpast.dll)
// ============================================================================

pub unsafe extern "win64" fn DirectPlayNATHelpCreate(
    p_iid: *const Guid,
    ppv_interface: *mut *mut c_void,
) -> HRESULT {
    create_nathelp_instance(p_iid, ppv_interface)
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    nathelp_get_class_object(CLSID_DIRECTPLAY_NATHELP_PAST, rclsid, riid, ppv)
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    nathelp_can_unload()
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
    use crate::com::{com_call_release, com_call_slot};

    unsafe fn vtbl_fn<F: Copy>(obj: *mut c_void, slot: usize) -> F {
        let vt = std::ptr::read_unaligned(obj as *const *const usize);
        let addr = std::ptr::read_unaligned(vt.add(slot));
        std::mem::transmute_copy(&addr)
    }

    #[test]
    fn nathelp_past_lifecycle_and_ports() {
        unsafe {
            assert_eq!(DirectPlayNATHelpCreate(std::ptr::null(), std::ptr::null_mut()), DPNHERR_INVALIDPOINTER);
            let mut obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DirectPlayNATHelpCreate(&IID_IDIRECTPLAY_NATHELP, &mut obj),
                DPNH_OK
            );
            assert!(!obj.is_null());

            let init: unsafe extern "win64" fn(*mut c_void, DWORD) -> HRESULT = vtbl_fn(obj, 3);
            let close: unsafe extern "win64" fn(*mut c_void, DWORD) -> HRESULT = vtbl_fn(obj, 4);
            let get_caps: unsafe extern "win64" fn(*mut c_void, *mut DpnhCaps, DWORD) -> HRESULT =
                vtbl_fn(obj, 5);
            let reg_ports: unsafe extern "win64" fn(
                *mut c_void,
                *const u8,
                DWORD,
                DWORD,
                DWORD,
                *mut DWORD_PTR,
                DWORD,
            ) -> HRESULT = vtbl_fn(obj, 6);
            let get_reg: unsafe extern "win64" fn(
                *mut c_void,
                *const DWORD_PTR,
                *mut u8,
                *mut DWORD,
                *mut DWORD,
                *mut DWORD,
                DWORD,
            ) -> HRESULT = vtbl_fn(obj, 7);
            let dereg: unsafe extern "win64" fn(*mut c_void, DWORD_PTR, DWORD) -> HRESULT =
                vtbl_fn(obj, 8);
            let extend: unsafe extern "win64" fn(*mut c_void, DWORD_PTR, DWORD, DWORD) -> HRESULT =
                vtbl_fn(obj, 12);

            // Uninitialized calls return DPNHERR_NOTINITIALIZED.
            let mut caps = DpnhCaps { dw_size: 20, ..Default::default() };
            assert_eq!(get_caps(obj, &mut caps, 0), DPNHERR_NOTINITIALIZED);

            assert_eq!(init(obj, 0), DPNH_OK);
            assert_eq!(init(obj, 0), DPNHERR_ALREADYINITIALIZED);

            // Register a 16-byte sockaddr_in entry.
            let mut sockaddr = [0u8; 16];
            sockaddr[0] = 2; // AF_INET
            sockaddr[2] = 0x1F;
            sockaddr[3] = 0x90; // port 8080
            let mut handle: DWORD_PTR = 0;
            assert_eq!(
                reg_ports(obj, sockaddr.as_ptr(), 16, 1, 60_000, &mut handle, DPNHREGISTERPORTS_TCP),
                DPNH_OK
            );
            assert_ne!(handle, 0);

            assert_eq!(get_caps(obj, &mut caps, 0), DPNH_OK);
            assert_eq!(caps.dw_num_registered_ports, 1);
            assert_eq!(caps.dw_min_lease_time_remaining, 60_000);

            assert_eq!(extend(obj, handle, 120_000, 0), DPNH_OK);
            let mut out_buf = [0u8; 16];
            let mut out_sz = 4u32;
            let mut out_flags = 0u32;
            let mut rem = 0u32;
            assert_eq!(
                get_reg(obj, &handle, out_buf.as_mut_ptr(), &mut out_sz, &mut out_flags, &mut rem, 0),
                DPNHERR_BUFFERTOOSMALL
            );
            assert_eq!(out_sz, 16);
            assert_eq!(
                get_reg(obj, &handle, out_buf.as_mut_ptr(), &mut out_sz, &mut out_flags, &mut rem, 0),
                DPNH_OK
            );
            assert_eq!(out_buf, sockaddr);
            assert_eq!(out_flags, DPNHADDRESSTYPE_TCP);
            assert_eq!(rem, 120_000);

            assert_eq!(dereg(obj, handle, 0), DPNH_OK);
            assert_eq!(dereg(obj, handle, 0), DPNHERR_INVALIDPARAM);
            assert_eq!(close(obj, 0), DPNH_OK);
            com_call_release(obj);
        }
    }

    #[test]
    fn nathelp_past_class_factory() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_DIRECTPLAY_NATHELP_PAST, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IDIRECTPLAY_NATHELP as *const Guid) as u64,
                    (&mut obj as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert!(!obj.is_null());
            com_call_release(obj);
            com_call_release(cf);

            assert_eq!(
                DllGetClassObject(&CLSID_DIRECTPLAY_NATHELP_UPNP, &IID_IClassFactory, &mut cf),
                CLASS_E_CLASSNOTAVAILABLE
            );
        }
    }
}
