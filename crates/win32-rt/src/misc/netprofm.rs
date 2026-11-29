// Ported from Wine 11.23 dlls/netprofm/ and include/netlistmgr.idl (LGPL-2.1-or-later)
//! `netprofm.dll`: Network List Manager COM runtime (`CLSID_NetworkListManager`).
//!
//! Provides a real multi-interface `NetworkListManager` (`INetworkListManager`,
//! `INetworkCostManager`, `IConnectionPointContainer`) plus `INetwork`,
//! `IEnumNetworks`, `INetworkConnection`, `INetworkConnectionCost`,
//! `IEnumNetworkConnections`, and `IConnectionPoint` backed by host `getifaddrs()`
//! discovery and reporting connected Internet availability.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, CONNECT_E_CANNOTCONNECT,
    CONNECT_E_NOCONNECTION, IID_IClassFactory, IID_IConnectionPoint,
    IID_IConnectionPointContainer, IID_IDispatch, IID_IUnknown,
};
use crate::misc::oleaut32::SysAllocString;
use crate::strings::{read_wide_z, to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, FILETIME, HRESULT, LCID,
    LPVOID, S_FALSE, S_OK, UINT, ULONG, WORD,
};
use std::ffi::{c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & NLM constants (netlistmgr.idl)
// ---------------------------------------------------------------------------

pub const CLSID_NETWORK_LIST_MANAGER: Guid = guid("dcb00c01-570f-4a9b-8d69-199fdba5723b");

pub const IID_INETWORK_LIST_MANAGER: Guid = guid("dcb00000-570f-4a9b-8d69-199fdba5723b");
pub const IID_INETWORK_LIST_MANAGER_EVENTS: Guid = guid("dcb00001-570f-4a9b-8d69-199fdba5723b");
pub const IID_INETWORK: Guid = guid("dcb00002-570f-4a9b-8d69-199fdba5723b");
pub const IID_IENUM_NETWORKS: Guid = guid("dcb00003-570f-4a9b-8d69-199fdba5723b");
pub const IID_INETWORK_EVENTS: Guid = guid("dcb00004-570f-4a9b-8d69-199fdba5723b");
pub const IID_INETWORK_CONNECTION: Guid = guid("dcb00005-570f-4a9b-8d69-199fdba5723b");
pub const IID_IENUM_NETWORK_CONNECTIONS: Guid = guid("dcb00006-570f-4a9b-8d69-199fdba5723b");
pub const IID_INETWORK_CONNECTION_EVENTS: Guid = guid("dcb00007-570f-4a9b-8d69-199fdba5723b");
pub const IID_INETWORK_COST_MANAGER: Guid = guid("dcb00008-570f-4a9b-8d69-199fdba5723b");
pub const IID_INETWORK_COST_MANAGER_EVENTS: Guid = guid("dcb00009-570f-4a9b-8d69-199fdba5723b");
pub const IID_INETWORK_CONNECTION_COST: Guid = guid("dcb0000a-570f-4a9b-8d69-199fdba5723b");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as HRESULT;

const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

pub const NLM_CONNECTIVITY_IPV4_LOCALNETWORK: DWORD = 0x0020;
pub const NLM_CONNECTIVITY_IPV4_INTERNET: DWORD = 0x0040;
pub const NLM_CONNECTIVITY_IPV6_LOCALNETWORK: DWORD = 0x0200;
pub const NLM_CONNECTIVITY_IPV6_INTERNET: DWORD = 0x0400;

pub const NLM_ENUM_NETWORK_CONNECTED: DWORD = 0x01;
pub const NLM_ENUM_NETWORK_DISCONNECTED: DWORD = 0x02;

pub const NLM_DOMAIN_TYPE_NON_DOMAIN_NETWORK: DWORD = 0x00;
pub const NLM_NETWORK_CATEGORY_PRIVATE: DWORD = 0x01;
pub const NLM_CONNECTION_COST_UNRESTRICTED: DWORD = 0x01;
const NLM_UNKNOWN_DATAPLAN_STATUS: DWORD = 0xFFFF_FFFF;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NlmUsageData {
    pub usage_in_megabytes: DWORD,
    pub last_sync_time: FILETIME,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NlmDataPlanStatus {
    pub interface_guid: Guid,
    pub usage_data: NlmUsageData,
    pub data_limit_in_megabytes: DWORD,
    pub inbound_bandwidth_in_kbps: DWORD,
    pub outbound_bandwidth_in_kbps: DWORD,
    pub next_billing_cycle: FILETIME,
    pub max_transfer_size_in_megabytes: DWORD,
    pub reserved: DWORD,
}

#[derive(Clone)]
struct NetworkRecord {
    id: Guid,
    adapter_id: Guid,
    name: String,
    description: String,
    category: DWORD,
    connectivity: DWORD,
    created_ft: u64,
}

fn deterministic_guid(seed: &str, tag: u32) -> Guid {
    let mut h1: u64 = 0xCBF2_9CE4_8422_2325 ^ (tag as u64);
    let mut h2: u64 = 0xAF63_DC4C_8601_EC8C ^ ((tag as u64) << 32);
    for &b in seed.as_bytes() {
        h1 = (h1 ^ b as u64).wrapping_mul(0x0000_0100_0000_01B3);
        h2 = (h2 ^ (b as u64).wrapping_mul(0x9E37_79B9)).wrapping_mul(0x0000_0100_0000_01B3);
    }
    let b1 = h1.to_le_bytes();
    let b2 = h2.to_le_bytes();
    Guid::from_bytes([
        b1[0], b1[1], b1[2], b1[3],
        b1[4], b1[5],
        b1[6], (b1[7] & 0x0F) | 0x40,
        (b2[0] & 0x3F) | 0x80, b2[1], b2[2], b2[3], b2[4], b2[5], b2[6], b2[7],
    ])
}

fn discover_networks() -> Vec<NetworkRecord> {
    let now = crate::types::now_filetime();
    let mut has_v4 = false;
    let mut has_v6 = false;
    let mut primary_name = String::new();

    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) == 0 && !head.is_null() {
            let mut cur = head;
            while !cur.is_null() {
                let ifa = &*cur;
                if !ifa.ifa_name.is_null()
                    && !ifa.ifa_addr.is_null()
                    && (ifa.ifa_flags & (libc::IFF_UP as u32)) != 0
                    && (ifa.ifa_flags & (libc::IFF_LOOPBACK as u32)) == 0
                {
                    let fam = (*ifa.ifa_addr).sa_family as i32;
                    if fam == libc::AF_INET {
                        has_v4 = true;
                        if primary_name.is_empty() {
                            primary_name = CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                        }
                    } else if fam == libc::AF_INET6 {
                        has_v6 = true;
                        if primary_name.is_empty() {
                            primary_name = CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                        }
                    }
                }
                cur = ifa.ifa_next;
            }
            libc::freeifaddrs(head);
        }
    }

    let iface_name = if primary_name.is_empty() {
        "Network".to_string()
    } else {
        primary_name
    };
    let mut conn = NLM_CONNECTIVITY_IPV4_INTERNET | NLM_CONNECTIVITY_IPV4_LOCALNETWORK;
    if has_v6 {
        conn |= NLM_CONNECTIVITY_IPV6_INTERNET | NLM_CONNECTIVITY_IPV6_LOCALNETWORK;
    }
    let _ = has_v4;

    vec![NetworkRecord {
        id: deterministic_guid(&iface_name, 0x4E45_5431),
        adapter_id: deterministic_guid(&iface_name, 0x4144_5031),
        name: iface_name.clone(),
        description: format!("Connected network ({iface_name})"),
        category: NLM_NETWORK_CATEGORY_PRIVATE,
        connectivity: conn,
        created_ft: now,
    }]
}

unsafe fn alloc_bstr(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    SysAllocString(w.as_ptr())
}

// Generic IDispatch methods
unsafe extern "win64" fn disp_get_type_info_count(_this: LPVOID, pctinfo: *mut UINT) -> HRESULT {
    if pctinfo.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}
unsafe extern "win64" fn disp_get_type_info(_this: LPVOID, _i: UINT, _l: LCID, out: *mut LPVOID) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn disp_get_ids_of_names(_this: LPVOID, _r: *const Guid, _n: *const *const u16, _c: UINT, _l: LCID, _d: *mut i32) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}
unsafe extern "win64" fn disp_invoke(_this: LPVOID, _d: i32, _r: *const Guid, _l: LCID, _f: WORD, _p: LPVOID, _res: LPVOID, _ex: LPVOID, _err: *mut UINT) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

// ---------------------------------------------------------------------------
// INetworkConnection (+ INetworkConnectionCost)
// ---------------------------------------------------------------------------

#[repr(C)]
struct NetworkConnectionObj {
    conn_vtbl: *const usize,
    cost_vtbl: *const usize,
    refs: AtomicU32,
    rec: NetworkRecord,
}

impl NetworkConnectionObj {
    unsafe fn from_cost(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, cost_vtbl)) as *mut Self
    }
}

unsafe extern "win64" fn conn_qi(this: *mut NetworkConnectionObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_INVALIDARG };
    if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_INETWORK_CONNECTION {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_INETWORK_CONNECTION_COST {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).cost_vtbl) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn conn_add_ref(this: *mut NetworkConnectionObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn conn_release(this: *mut NetworkConnectionObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn conn_get_network(this: *mut NetworkConnectionObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_network((*this).rec.clone()));
    S_OK
}
unsafe extern "win64" fn conn_is_internet(this: *mut NetworkConnectionObj, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let ok = ((*this).rec.connectivity & (NLM_CONNECTIVITY_IPV4_INTERNET | NLM_CONNECTIVITY_IPV6_INTERNET)) != 0;
    std::ptr::write_unaligned(out, if ok { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn conn_is_connected(this: *mut NetworkConnectionObj, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, if (*this).rec.connectivity != 0 { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn conn_get_connectivity(this: *mut NetworkConnectionObj, out: *mut DWORD) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).rec.connectivity);
    S_OK
}
unsafe extern "win64" fn conn_get_connection_id(this: *mut NetworkConnectionObj, out: *mut Guid) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).rec.id);
    S_OK
}
unsafe extern "win64" fn conn_get_adapter_id(this: *mut NetworkConnectionObj, out: *mut Guid) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).rec.adapter_id);
    S_OK
}
unsafe extern "win64" fn conn_get_domain_type(_this: *mut NetworkConnectionObj, out: *mut DWORD) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, NLM_DOMAIN_TYPE_NON_DOMAIN_NETWORK);
    S_OK
}

unsafe extern "win64" fn conncost_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    conn_qi(NetworkConnectionObj::from_cost(this), riid, ppv)
}
unsafe extern "win64" fn conncost_add_ref(this: *mut c_void) -> u32 {
    conn_add_ref(NetworkConnectionObj::from_cost(this))
}
unsafe extern "win64" fn conncost_release(this: *mut c_void) -> u32 {
    conn_release(NetworkConnectionObj::from_cost(this))
}
unsafe extern "win64" fn conncost_get_cost(_this: *mut c_void, out: *mut DWORD) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, NLM_CONNECTION_COST_UNRESTRICTED);
    S_OK
}
unsafe extern "win64" fn conncost_get_dataplan(this: *mut c_void, out: *mut NlmDataPlanStatus) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let parent = NetworkConnectionObj::from_cost(this);
    std::ptr::write_unaligned(
        out,
        NlmDataPlanStatus {
            interface_guid: (*parent).rec.adapter_id,
            usage_data: NlmUsageData {
                usage_in_megabytes: NLM_UNKNOWN_DATAPLAN_STATUS,
                last_sync_time: FILETIME::default(),
            },
            data_limit_in_megabytes: NLM_UNKNOWN_DATAPLAN_STATUS,
            inbound_bandwidth_in_kbps: NLM_UNKNOWN_DATAPLAN_STATUS,
            outbound_bandwidth_in_kbps: NLM_UNKNOWN_DATAPLAN_STATUS,
            next_billing_cycle: FILETIME::default(),
            max_transfer_size_in_megabytes: NLM_UNKNOWN_DATAPLAN_STATUS,
            reserved: 0,
        },
    );
    S_OK
}

fn conn_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        conn_qi as *const () as usize,
        conn_add_ref as *const () as usize,
        conn_release as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        conn_get_network as *const () as usize,
        conn_is_internet as *const () as usize,
        conn_is_connected as *const () as usize,
        conn_get_connectivity as *const () as usize,
        conn_get_connection_id as *const () as usize,
        conn_get_adapter_id as *const () as usize,
        conn_get_domain_type as *const () as usize,
    ])
}

fn conncost_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        conncost_qi as *const () as usize,
        conncost_add_ref as *const () as usize,
        conncost_release as *const () as usize,
        conncost_get_cost as *const () as usize,
        conncost_get_dataplan as *const () as usize,
    ])
}

fn create_connection(rec: NetworkRecord) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(NetworkConnectionObj {
        conn_vtbl: conn_vtbl(),
        cost_vtbl: conncost_vtbl(),
        refs: AtomicU32::new(1),
        rec,
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// IEnumNetworkConnections & IEnumNetworks
// ---------------------------------------------------------------------------

struct EnumConnsInner {
    state: Mutex<(Vec<NetworkRecord>, usize)>,
}
impl Drop for EnumConnsInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn enum_conns_qi(this: *mut ComObj<EnumConnsInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IENUM_NETWORK_CONNECTIONS, IID_IDispatch])
}
unsafe extern "win64" fn enum_conns_new_enum(_this: *mut ComObj<EnumConnsInner>, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn enum_conns_next(this: *mut ComObj<EnumConnsInner>, celt: ULONG, rgelt: *mut *mut c_void, fetched: *mut ULONG) -> HRESULT {
    if rgelt.is_null() && celt > 0 { return E_POINTER; }
    let recs: Vec<NetworkRecord> = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let n = st.0.len().saturating_sub(st.1).min(celt as usize);
        let out = st.0[st.1..st.1 + n].to_vec();
        st.1 += n;
        out
    };
    for (i, rec) in recs.iter().enumerate() {
        std::ptr::write_unaligned(rgelt.add(i), create_connection(rec.clone()));
    }
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, recs.len() as ULONG);
    }
    if recs.len() == celt as usize { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn enum_conns_skip(this: *mut ComObj<EnumConnsInner>, celt: ULONG) -> HRESULT {
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let n = st.0.len().saturating_sub(st.1).min(celt as usize);
    st.1 += n;
    if n == celt as usize { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn enum_conns_reset(this: *mut ComObj<EnumConnsInner>) -> HRESULT {
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).1 = 0;
    S_OK
}
unsafe extern "win64" fn enum_conns_clone(this: *mut ComObj<EnumConnsInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let (v, pos) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.0.clone(), st.1)
    };
    std::ptr::write_unaligned(out, create_enum_conns(v, pos));
    S_OK
}
fn enum_conns_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        enum_conns_qi as *const () as usize,
        com_add_ref::<EnumConnsInner> as *const () as usize,
        com_release::<EnumConnsInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        enum_conns_new_enum as *const () as usize,
        enum_conns_next as *const () as usize,
        enum_conns_skip as *const () as usize,
        enum_conns_reset as *const () as usize,
        enum_conns_clone as *const () as usize,
    ])
}
fn create_enum_conns(items: Vec<NetworkRecord>, pos: usize) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(enum_conns_vtbl(), EnumConnsInner { state: Mutex::new((items, pos)) }) as *mut c_void
}

struct EnumNetworksInner {
    state: Mutex<(Vec<NetworkRecord>, usize)>,
}
impl Drop for EnumNetworksInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn enum_nets_qi(this: *mut ComObj<EnumNetworksInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IENUM_NETWORKS, IID_IDispatch])
}
unsafe extern "win64" fn enum_nets_new_enum(_this: *mut ComObj<EnumNetworksInner>, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn enum_nets_next(this: *mut ComObj<EnumNetworksInner>, celt: ULONG, rgelt: *mut *mut c_void, fetched: *mut ULONG) -> HRESULT {
    if rgelt.is_null() && celt > 0 { return E_POINTER; }
    let recs: Vec<NetworkRecord> = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let n = st.0.len().saturating_sub(st.1).min(celt as usize);
        let out = st.0[st.1..st.1 + n].to_vec();
        st.1 += n;
        out
    };
    for (i, rec) in recs.iter().enumerate() {
        std::ptr::write_unaligned(rgelt.add(i), create_network(rec.clone()));
    }
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, recs.len() as ULONG);
    }
    if recs.len() == celt as usize { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn enum_nets_skip(this: *mut ComObj<EnumNetworksInner>, celt: ULONG) -> HRESULT {
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let n = st.0.len().saturating_sub(st.1).min(celt as usize);
    st.1 += n;
    if n == celt as usize { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn enum_nets_reset(this: *mut ComObj<EnumNetworksInner>) -> HRESULT {
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).1 = 0;
    S_OK
}
unsafe extern "win64" fn enum_nets_clone(this: *mut ComObj<EnumNetworksInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let (v, pos) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.0.clone(), st.1)
    };
    std::ptr::write_unaligned(out, create_enum_networks(v, pos));
    S_OK
}
fn enum_nets_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        enum_nets_qi as *const () as usize,
        com_add_ref::<EnumNetworksInner> as *const () as usize,
        com_release::<EnumNetworksInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        enum_nets_new_enum as *const () as usize,
        enum_nets_next as *const () as usize,
        enum_nets_skip as *const () as usize,
        enum_nets_reset as *const () as usize,
        enum_nets_clone as *const () as usize,
    ])
}
fn create_enum_networks(items: Vec<NetworkRecord>, pos: usize) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(enum_nets_vtbl(), EnumNetworksInner { state: Mutex::new((items, pos)) }) as *mut c_void
}

// ---------------------------------------------------------------------------
// INetwork
// ---------------------------------------------------------------------------

struct NetworkInner {
    rec: Mutex<NetworkRecord>,
}
impl Drop for NetworkInner {
    fn drop(&mut self) { ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); }
}
unsafe extern "win64" fn net_qi(this: *mut ComObj<NetworkInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_INETWORK, IID_IDispatch])
}
unsafe extern "win64" fn net_get_name(this: *mut ComObj<NetworkInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).rec.lock().unwrap_or_else(|e| e.into_inner()).name.clone();
    std::ptr::write_unaligned(out, alloc_bstr(&s));
    S_OK
}
unsafe extern "win64" fn net_set_name(this: *mut ComObj<NetworkInner>, v: *const u16) -> HRESULT {
    ComObj::inner(this).rec.lock().unwrap_or_else(|e| e.into_inner()).name = read_wide_z(v, DEFAULT_MAX_STR_LEN);
    S_OK
}
unsafe extern "win64" fn net_get_desc(this: *mut ComObj<NetworkInner>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = ComObj::inner(this).rec.lock().unwrap_or_else(|e| e.into_inner()).description.clone();
    std::ptr::write_unaligned(out, alloc_bstr(&s));
    S_OK
}
unsafe extern "win64" fn net_set_desc(this: *mut ComObj<NetworkInner>, v: *const u16) -> HRESULT {
    ComObj::inner(this).rec.lock().unwrap_or_else(|e| e.into_inner()).description = read_wide_z(v, DEFAULT_MAX_STR_LEN);
    S_OK
}
unsafe extern "win64" fn net_get_id(this: *mut ComObj<NetworkInner>, out: *mut Guid) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).rec.lock().unwrap_or_else(|e| e.into_inner()).id);
    S_OK
}
unsafe extern "win64" fn net_get_domain_type(_this: *mut ComObj<NetworkInner>, out: *mut DWORD) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, NLM_DOMAIN_TYPE_NON_DOMAIN_NETWORK);
    S_OK
}
unsafe extern "win64" fn net_get_connections(this: *mut ComObj<NetworkInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let rec = ComObj::inner(this).rec.lock().unwrap_or_else(|e| e.into_inner()).clone();
    std::ptr::write_unaligned(out, create_enum_conns(vec![rec], 0));
    S_OK
}
unsafe extern "win64" fn net_get_times(
    this: *mut ComObj<NetworkInner>,
    lo_c: *mut DWORD,
    hi_c: *mut DWORD,
    lo_conn: *mut DWORD,
    hi_conn: *mut DWORD,
) -> HRESULT {
    let ft = ComObj::inner(this).rec.lock().unwrap_or_else(|e| e.into_inner()).created_ft;
    if !lo_c.is_null() { std::ptr::write_unaligned(lo_c, ft as DWORD); }
    if !hi_c.is_null() { std::ptr::write_unaligned(hi_c, (ft >> 32) as DWORD); }
    if !lo_conn.is_null() { std::ptr::write_unaligned(lo_conn, ft as DWORD); }
    if !hi_conn.is_null() { std::ptr::write_unaligned(hi_conn, (ft >> 32) as DWORD); }
    S_OK
}
unsafe extern "win64" fn net_is_internet(this: *mut ComObj<NetworkInner>, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let c = ComObj::inner(this).rec.lock().unwrap_or_else(|e| e.into_inner()).connectivity;
    let ok = (c & (NLM_CONNECTIVITY_IPV4_INTERNET | NLM_CONNECTIVITY_IPV6_INTERNET)) != 0;
    std::ptr::write_unaligned(out, if ok { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn net_is_connected(this: *mut ComObj<NetworkInner>, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let c = ComObj::inner(this).rec.lock().unwrap_or_else(|e| e.into_inner()).connectivity;
    std::ptr::write_unaligned(out, if c != 0 { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn net_get_connectivity(this: *mut ComObj<NetworkInner>, out: *mut DWORD) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).rec.lock().unwrap_or_else(|e| e.into_inner()).connectivity);
    S_OK
}
unsafe extern "win64" fn net_get_category(this: *mut ComObj<NetworkInner>, out: *mut DWORD) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).rec.lock().unwrap_or_else(|e| e.into_inner()).category);
    S_OK
}
unsafe extern "win64" fn net_set_category(this: *mut ComObj<NetworkInner>, cat: DWORD) -> HRESULT {
    ComObj::inner(this).rec.lock().unwrap_or_else(|e| e.into_inner()).category = cat;
    S_OK
}
fn net_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 20]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        net_qi as *const () as usize,
        com_add_ref::<NetworkInner> as *const () as usize,
        com_release::<NetworkInner> as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        net_get_name as *const () as usize,
        net_set_name as *const () as usize,
        net_get_desc as *const () as usize,
        net_set_desc as *const () as usize,
        net_get_id as *const () as usize,
        net_get_domain_type as *const () as usize,
        net_get_connections as *const () as usize,
        net_get_times as *const () as usize,
        net_is_internet as *const () as usize,
        net_is_connected as *const () as usize,
        net_get_connectivity as *const () as usize,
        net_get_category as *const () as usize,
        net_set_category as *const () as usize,
    ])
}
fn create_network(rec: NetworkRecord) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(net_vtbl(), NetworkInner { rec: Mutex::new(rec) }) as *mut c_void
}

// ---------------------------------------------------------------------------
// IConnectionPoint for NetworkListManager events
// ---------------------------------------------------------------------------

struct ConnPointInner {
    iid: Guid,
    container: usize, // AddRef'd IConnectionPointContainer*
    sinks: Mutex<(u32, Vec<(u32, usize)>)>,
}

impl Drop for ConnPointInner {
    fn drop(&mut self) {
        let sinks: Vec<usize> = {
            let mut st = self.sinks.lock().unwrap_or_else(|e| e.into_inner());
            st.1.drain(..).map(|(_, p)| p).collect()
        };
        for p in sinks {
            unsafe { com_call_release(p as *mut c_void); }
        }
        if self.container != 0 {
            unsafe { com_call_release(self.container as *mut c_void); }
        }
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn cp_qi(this: *mut ComObj<ConnPointInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IConnectionPoint])
}
unsafe extern "win64" fn cp_get_interface(this: *mut ComObj<ConnPointInner>, out: *mut Guid) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, ComObj::inner(this).iid);
    S_OK
}
unsafe extern "win64" fn cp_get_container(this: *mut ComObj<ConnPointInner>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let c = ComObj::inner(this).container as *mut c_void;
    com_call_add_ref(c);
    std::ptr::write_unaligned(out, c);
    S_OK
}
unsafe extern "win64" fn cp_advise(this: *mut ComObj<ConnPointInner>, sink: *mut c_void, cookie: *mut DWORD) -> HRESULT {
    if sink.is_null() || cookie.is_null() { return E_POINTER; }
    let iid = ComObj::inner(this).iid;
    // QueryInterface on guest sink OUTSIDE mutex!
    let mut queried: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(sink, &iid, &mut queried);
    if hr < 0 || queried.is_null() {
        return CONNECT_E_CANNOTCONNECT;
    }
    let mut st = ComObj::inner(this).sinks.lock().unwrap_or_else(|e| e.into_inner());
    st.0 += 1;
    let ck = st.0;
    st.1.push((ck, queried as usize));
    std::ptr::write_unaligned(cookie, ck);
    S_OK
}
unsafe extern "win64" fn cp_unadvise(this: *mut ComObj<ConnPointInner>, cookie: DWORD) -> HRESULT {
    let removed: Option<usize> = {
        let mut st = ComObj::inner(this).sinks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.1.iter().position(|(c, _)| *c == cookie) {
            Some(st.1.remove(idx).1)
        } else {
            None
        }
    };
    if let Some(ptr) = removed {
        // Release guest sink OUTSIDE mutex!
        com_call_release(ptr as *mut c_void);
        S_OK
    } else {
        CONNECT_E_NOCONNECTION
    }
}
unsafe extern "win64" fn cp_enum_connections(_this: *mut ComObj<ConnPointInner>, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
fn cp_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        cp_qi as *const () as usize,
        com_add_ref::<ConnPointInner> as *const () as usize,
        com_release::<ConnPointInner> as *const () as usize,
        cp_get_interface as *const () as usize,
        cp_get_container as *const () as usize,
        cp_advise as *const () as usize,
        cp_unadvise as *const () as usize,
        cp_enum_connections as *const () as usize,
    ])
}

// ---------------------------------------------------------------------------
// NetworkListManager (INetworkListManager + INetworkCostManager + IConnectionPointContainer)
// ---------------------------------------------------------------------------

#[repr(C)]
struct ListManagerObj {
    nlm_vtbl: *const usize,
    cost_vtbl: *const usize,
    cpc_vtbl: *const usize,
    refs: AtomicU32,
    networks: Mutex<Vec<NetworkRecord>>,
}

impl ListManagerObj {
    unsafe fn from_cost(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, cost_vtbl)) as *mut Self
    }
    unsafe fn from_cpc(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, cpc_vtbl)) as *mut Self
    }
}

unsafe extern "win64" fn nlm_qi(this: *mut ListManagerObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_INVALIDARG };
    if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_INETWORK_LIST_MANAGER {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_INETWORK_COST_MANAGER {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).cost_vtbl) as *mut c_void);
        S_OK
    } else if iid == IID_IConnectionPointContainer {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).cpc_vtbl) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn nlm_add_ref(this: *mut ListManagerObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn nlm_release(this: *mut ListManagerObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn nlm_get_networks(this: *mut ListManagerObj, flags: DWORD, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let nets = (*this).networks.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let filtered: Vec<NetworkRecord> = if flags == NLM_ENUM_NETWORK_DISCONNECTED {
        Vec::new()
    } else if (flags & NLM_ENUM_NETWORK_CONNECTED) != 0 {
        nets
    } else {
        Vec::new()
    };
    std::ptr::write_unaligned(out, create_enum_networks(filtered, 0));
    S_OK
}
/// Note Win64 ABI: 16-byte `GUID` passed by value is passed via hidden pointer in `rdx`.
unsafe extern "win64" fn nlm_get_network(this: *mut ListManagerObj, gd_network_id: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let Some(target) = read_guid(gd_network_id) else { return E_INVALIDARG };
    let found = (*this).networks.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|n| n.id == target).cloned();
    match found {
        Some(rec) => { std::ptr::write_unaligned(out, create_network(rec)); S_OK }
        None => S_FALSE,
    }
}
unsafe extern "win64" fn nlm_get_network_connections(this: *mut ListManagerObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let nets = (*this).networks.lock().unwrap_or_else(|e| e.into_inner()).clone();
    std::ptr::write_unaligned(out, create_enum_conns(nets, 0));
    S_OK
}
unsafe extern "win64" fn nlm_get_network_connection(this: *mut ListManagerObj, gd_conn_id: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let Some(target) = read_guid(gd_conn_id) else { return E_INVALIDARG };
    let found = (*this).networks.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|n| n.id == target || n.adapter_id == target).cloned();
    match found {
        Some(rec) => { std::ptr::write_unaligned(out, create_connection(rec)); S_OK }
        None => S_FALSE,
    }
}
unsafe extern "win64" fn nlm_is_connected_to_internet(_this: *mut ListManagerObj, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, VARIANT_TRUE);
    S_OK
}
unsafe extern "win64" fn nlm_is_connected(_this: *mut ListManagerObj, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, VARIANT_TRUE);
    S_OK
}
unsafe extern "win64" fn nlm_get_connectivity(this: *mut ListManagerObj, out: *mut DWORD) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let conn = (*this)
        .networks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .fold(0u32, |acc, n| acc | n.connectivity);
    std::ptr::write_unaligned(
        out,
        if conn != 0 {
            conn
        } else {
            NLM_CONNECTIVITY_IPV4_INTERNET | NLM_CONNECTIVITY_IPV4_LOCALNETWORK
        },
    );
    S_OK
}

// INetworkCostManager slots
unsafe extern "win64" fn cost_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    nlm_qi(ListManagerObj::from_cost(this), riid, ppv)
}
unsafe extern "win64" fn cost_add_ref(this: *mut c_void) -> u32 {
    nlm_add_ref(ListManagerObj::from_cost(this))
}
unsafe extern "win64" fn cost_release(this: *mut c_void) -> u32 {
    nlm_release(ListManagerObj::from_cost(this))
}
unsafe extern "win64" fn cost_get_cost(_this: *mut c_void, out: *mut DWORD, _dest: LPVOID) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, NLM_CONNECTION_COST_UNRESTRICTED);
    S_OK
}
unsafe extern "win64" fn cost_get_dataplan(this: *mut c_void, out: *mut NlmDataPlanStatus, _dest: LPVOID) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let parent = ListManagerObj::from_cost(this);
    let gid = (*parent)
        .networks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .first()
        .map(|n| n.adapter_id)
        .unwrap_or(Guid::ZERO);
    std::ptr::write_unaligned(
        out,
        NlmDataPlanStatus {
            interface_guid: gid,
            usage_data: NlmUsageData {
                usage_in_megabytes: NLM_UNKNOWN_DATAPLAN_STATUS,
                last_sync_time: FILETIME::default(),
            },
            data_limit_in_megabytes: NLM_UNKNOWN_DATAPLAN_STATUS,
            inbound_bandwidth_in_kbps: NLM_UNKNOWN_DATAPLAN_STATUS,
            outbound_bandwidth_in_kbps: NLM_UNKNOWN_DATAPLAN_STATUS,
            next_billing_cycle: FILETIME::default(),
            max_transfer_size_in_megabytes: NLM_UNKNOWN_DATAPLAN_STATUS,
            reserved: 0,
        },
    );
    S_OK
}
unsafe extern "win64" fn cost_set_dest_addrs(_this: *mut c_void, _len: u32, _list: LPVOID, _append: i16) -> HRESULT {
    S_OK
}

// IConnectionPointContainer slots
unsafe extern "win64" fn cpc_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    nlm_qi(ListManagerObj::from_cpc(this), riid, ppv)
}
unsafe extern "win64" fn cpc_add_ref(this: *mut c_void) -> u32 {
    nlm_add_ref(ListManagerObj::from_cpc(this))
}
unsafe extern "win64" fn cpc_release(this: *mut c_void) -> u32 {
    nlm_release(ListManagerObj::from_cpc(this))
}
unsafe extern "win64" fn cpc_enum_cps(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn cpc_find_cp(this: *mut c_void, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let Some(iid) = read_guid(riid) else { return E_INVALIDARG };
    if iid == IID_INETWORK_LIST_MANAGER_EVENTS
        || iid == IID_INETWORK_COST_MANAGER_EVENTS
        || iid == IID_INETWORK_CONNECTION_EVENTS
        || iid == IID_INETWORK_EVENTS
    {
        cpc_add_ref(this);
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let cp = ComObj::new(
            cp_vtbl(),
            ConnPointInner {
                iid,
                container: this as usize,
                sinks: Mutex::new((0, Vec::new())),
            },
        ) as *mut c_void;
        std::ptr::write_unaligned(out, cp);
        S_OK
    } else {
        CONNECT_E_NOCONNECTION
    }
}

unsafe extern "win64" fn nlm_set_simulated_profile_info(
    _this: *mut ListManagerObj,
    p_simulated_info: *const c_void,
) -> HRESULT {
    if p_simulated_info.is_null() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn nlm_clear_simulated_profile_info(
    _this: *mut ListManagerObj,
) -> HRESULT {
    S_OK
}

fn nlm_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        nlm_qi as *const () as usize,
        nlm_add_ref as *const () as usize,
        nlm_release as *const () as usize,
        disp_get_type_info_count as *const () as usize,
        disp_get_type_info as *const () as usize,
        disp_get_ids_of_names as *const () as usize,
        disp_invoke as *const () as usize,
        nlm_get_networks as *const () as usize,
        nlm_get_network as *const () as usize,
        nlm_get_network_connections as *const () as usize,
        nlm_get_network_connection as *const () as usize,
        nlm_is_connected_to_internet as *const () as usize,
        nlm_is_connected as *const () as usize,
        nlm_get_connectivity as *const () as usize,
        nlm_set_simulated_profile_info as *const () as usize,
        nlm_clear_simulated_profile_info as *const () as usize,
    ])
}

fn cost_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        cost_qi as *const () as usize,
        cost_add_ref as *const () as usize,
        cost_release as *const () as usize,
        cost_get_cost as *const () as usize,
        cost_get_dataplan as *const () as usize,
        cost_set_dest_addrs as *const () as usize,
    ])
}

fn cpc_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || [
        cpc_qi as *const () as usize,
        cpc_add_ref as *const () as usize,
        cpc_release as *const () as usize,
        cpc_enum_cps as *const () as usize,
        cpc_find_cp as *const () as usize,
    ])
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL exports
// ---------------------------------------------------------------------------

struct NlmFactoryInner;

unsafe extern "win64" fn cf_qi(this: *mut ComObj<NlmFactoryInner>, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}
unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<NlmFactoryInner>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if !outer.is_null() { return CLASS_E_NOAGGREGATION; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(ListManagerObj {
        nlm_vtbl: nlm_vtbl(),
        cost_vtbl: cost_vtbl(),
        cpc_vtbl: cpc_vtbl(),
        refs: AtomicU32::new(1),
        networks: Mutex::new(discover_networks()),
    })) as *mut c_void;
    let hr = com_call_qi(obj, riid, ppv);
    com_call_release(obj);
    hr
}
unsafe extern "win64" fn cf_lock_server(_this: *mut ComObj<NlmFactoryInner>, lock: BOOL) -> HRESULT {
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
        com_add_ref::<NlmFactoryInner> as *const () as usize,
        com_release::<NlmFactoryInner> as *const () as usize,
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
    if clsid != CLSID_NETWORK_LIST_MANAGER {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtbl(), NlmFactoryInner) as *mut c_void;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;

    #[test]
    fn network_list_manager_reports_connected_internet_and_enumerates() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_NETWORK_LIST_MANAGER, &IID_IClassFactory, &mut cf), S_OK);
            let mut nlm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_INETWORK_LIST_MANAGER as *const Guid) as u64,
                    (&mut nlm as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            com_call_release(cf);

            let mut inet: i16 = 0;
            let mut conn: i16 = 0;
            let mut mask: DWORD = 0;
            assert_eq!(com_call_slot(nlm, 11, (&mut inet as *mut i16) as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(nlm, 12, (&mut conn as *mut i16) as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(nlm, 13, (&mut mask as *mut DWORD) as u64, 0, 0), S_OK);
            assert_eq!(inet, VARIANT_TRUE);
            assert_eq!(conn, VARIANT_TRUE);
            assert_ne!(mask & NLM_CONNECTIVITY_IPV4_INTERNET, 0);

            // Enumerate connected networks
            let mut en: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(nlm, 7, NLM_ENUM_NETWORK_CONNECTED as u64, (&mut en as *mut *mut c_void) as u64, 0),
                S_OK
            );
            let mut net: *mut c_void = std::ptr::null_mut();
            let mut fetched: ULONG = 0;
            assert_eq!(
                com_call_slot(en, 8, 1, (&mut net as *mut *mut c_void) as u64, (&mut fetched as *mut ULONG) as u64),
                S_OK
            );
            assert_eq!(fetched, 1);
            let mut net_id = Guid::ZERO;
            assert_eq!(com_call_slot(net, 11, (&mut net_id as *mut Guid) as u64, 0, 0), S_OK);
            assert_ne!(net_id, Guid::ZERO);
            com_call_release(net);
            com_call_release(en);

            // QI INetworkCostManager & IConnectionPointContainer
            let mut cost_mgr: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(nlm, &IID_INETWORK_COST_MANAGER, &mut cost_mgr), S_OK);
            let mut cost: DWORD = 0;
            assert_eq!(com_call_slot(cost_mgr, 3, (&mut cost as *mut DWORD) as u64, 0, 0), S_OK);
            assert_eq!(cost, NLM_CONNECTION_COST_UNRESTRICTED);
            com_call_release(cost_mgr);

            let mut cpc: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(nlm, &IID_IConnectionPointContainer, &mut cpc), S_OK);
            let mut cp: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cpc,
                    4,
                    (&IID_INETWORK_LIST_MANAGER_EVENTS as *const Guid) as u64,
                    (&mut cp as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            assert!(!cp.is_null());
            com_call_release(cp);
            com_call_release(cpc);

            // Windows 8.1+ INetworkListManager slots 14 (SetSimulatedProfileInfo) & 15 (ClearSimulatedProfileInfo).
            assert_eq!(com_call_slot(nlm, 14, 0, 0, 0), E_POINTER);
            let dummy_sim = [0u8; 64];
            assert_eq!(com_call_slot(nlm, 14, dummy_sim.as_ptr() as u64, 0, 0), E_NOTIMPL);
            assert_eq!(com_call_slot(nlm, 15, 0, 0, 0), S_OK);

            com_call_release(nlm);
        }
    }
}
