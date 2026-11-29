// Ported from Wine 11.23 dlls/windows.networking.connectivity/ (LGPL-2.1-or-later)
//! `windows.networking.connectivity.dll`: WinRT `Windows.Networking.Connectivity` runtime.
//!
//! Exposes `DllCanUnloadNow`, `DllGetActivationFactory`, `DllGetClassObject`,
//! `DllRegisterServer`, `DllUnregisterServer`, and Teredo/streaming exports.
//! Serves `Windows.Networking.Connectivity.NetworkInformation`
//! (`INetworkInformationStatics`), returning live host Internet `IConnectionProfile`
//! / `IConnectionProfile2`, `IConnectionCost`, `INetworkAdapter`, `IIPInformation`,
//! and `GetHostNames()` backed by POSIX `getifaddrs` + `windows_networking_hostname`.

use crate::com::{
    com_call_add_ref, com_call_release, guid, name_iid, read_guid, register_vtable_once,
    write_null_out, Guid, IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::{
    create_completed_async_obj, create_hstring_vector_view, create_obj_vector_view,
    create_reference_u8, write_hstring_out, write_iids_out, write_trust_level, EventTokenTable,
    VectorIids, CLASS_E_CLASSNOTAVAILABLE,
};
use crate::misc::windows_networking_hostname::create_host_name;
use crate::types::*;
use std::ffi::{c_void, CStr};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.networking.connectivity.idl)
// ---------------------------------------------------------------------------

pub const IID_INetworkInformationStatics: Guid = guid("5074f851-950d-4165-9c15-365619481eea");
pub const IID_IConnectionProfile: Guid = guid("71ba143c-598e-49d0-84eb-8febaedcc195");
pub const IID_IConnectionProfile2: Guid = guid("e2045145-4c9f-400c-9150-7ec7d6e2888a");
pub const IID_IConnectionCost: Guid = guid("bad7d829-3416-4b10-a202-bac0b075bdae");
pub const IID_INetworkAdapter: Guid = guid("3b542e03-5388-496c-a8a3-affd39aec2e6");
pub const IID_INetworkItem: Guid = guid("01bc4d39-f5e0-4567-a28c-42080c831b2b");
pub const IID_INetworkSecuritySettings: Guid = guid("7ca07e8d-917b-4b5f-b84d-28f7a5ac5402");
pub const IID_IIPInformation: Guid = guid("d85145e0-138f-47d7-9b3a-36bb488cef33");

pub const IID_IVectorView_HostName: Guid = guid("f4706ab1-55a3-5270-afb2-732988fe8227");
pub const IID_IIterable_HostName: Guid = guid("9e5f3ed0-cf1c-5d38-832c-acea6164bf5c");
pub const IID_IIterator_HostName: Guid = guid("557bf83c-a428-5dbd-a0fe-05f6ee543d45");
pub const IID_IVectorView_ConnectionProfile: Guid = guid("6db1b492-3852-5df8-a29d-6944002f58d4");
pub const IID_IIterable_ConnectionProfile: Guid = guid("34dabef9-87d0-5b1c-a7ac-9d290adeb0c8");
pub const IID_IIterator_ConnectionProfile: Guid = guid("89913732-a08b-5cb2-af16-bbbb2223839e");
pub const IID_IVectorView_LanIdentifier: Guid = guid("41286159-b91d-5736-ad8b-e16fcf8aced0");
pub const IID_IIterable_LanIdentifier: Guid = guid("accef3cd-5d92-5c01-8ac4-79fe74cd733e");
pub const IID_IIterator_LanIdentifier: Guid = guid("2c5d2f7e-ce9c-5253-a0f4-01e5bdc11988");
const IID_IAsyncOperation_ConnectionProfile: Guid =
    guid("5bf519ca-8adb-5ab5-abb8-ff1bbe5d2de8");

const CLASS_NETWORK_INFO: &str = "Windows.Networking.Connectivity.NetworkInformation";

// NetworkConnectivityLevel
const NET_CONN_NONE: i32 = 0;
const NET_CONN_LOCAL_ACCESS: i32 = 1;
const NET_CONN_INTERNET_ACCESS: i32 = 3;

// NetworkCostType
const NET_COST_UNRESTRICTED: i32 = 1;

// IANA interface types
const IANA_ETHERNET: u32 = 6;
const IANA_WIFI: u32 = 71;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static MEDIA_STREAMING_MODE: AtomicBool = AtomicBool::new(false);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_INetworkInformationStatics, "INetworkInformationStatics");
        name_iid(IID_IConnectionProfile, "IConnectionProfile");
        name_iid(IID_IConnectionProfile2, "IConnectionProfile2");
        name_iid(IID_IConnectionCost, "IConnectionCost");
        name_iid(IID_INetworkAdapter, "INetworkAdapter");
        name_iid(IID_INetworkItem, "INetworkItem");
        name_iid(IID_INetworkSecuritySettings, "INetworkSecuritySettings");
        name_iid(IID_IIPInformation, "IIPInformation");
    });
}

// ---------------------------------------------------------------------------
// Live Host Network Interface Enumeration (POSIX `getifaddrs` — macOS & iOS)
// ---------------------------------------------------------------------------

struct HostIfAddr {
    if_name: String,
    addr_str: String,
    prefix_len: u8,
    is_loopback: bool,
    iana_type: u32,
}

fn deterministic_adapter_guid(name: &str) -> Guid {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for &b in name.as_bytes() {
        h1 = (h1 ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        h2 = (h2 ^ (b ^ 0x5A) as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let a = h1.to_le_bytes();
    let b = h2.to_le_bytes();
    let mut d4 = b;
    d4[0] = (d4[0] & 0x3F) | 0x80;
    Guid::new(
        u32::from_le_bytes([a[0], a[1], a[2], a[3]]),
        u16::from_le_bytes([a[4], a[5]]),
        (u16::from_le_bytes([a[6], a[7]]) & 0x0FFF) | 0x4000,
        d4,
    )
}

const IPV4_ADDR_OFFSET: usize = std::mem::offset_of!(libc::sockaddr_in, sin_addr);
const IPV4_ADDR_LEN: usize = 4;
const IPV6_ADDR_OFFSET: usize = std::mem::offset_of!(libc::sockaddr_in6, sin6_addr);
const IPV6_ADDR_LEN: usize = 16;

/// Count set mask bits from a Darwin BSD `sockaddr` netmask without reading past `sa_len`.
///
/// On Darwin (macOS/iOS), `getifaddrs()` truncates `ifa_netmask` to `sa_len` bytes (e.g., 5..=7
/// bytes for IPv4 or < 24 bytes for IPv6) with trailing zero bytes omitted, and adjacent sockaddrs
/// may immediately follow. Reading a full `sockaddr_in` / `sockaddr_in6` struct is UB.
unsafe fn darwin_netmask_prefix_len(
    netmask: *const libc::sockaddr,
    addr_offset: usize,
    addr_len: usize,
    default_prefix: u8,
) -> u8 {
    if netmask.is_null() {
        return default_prefix;
    }
    let raw = netmask as *const u8;
    let sa_len = std::ptr::read_unaligned(raw) as usize;
    let end = sa_len.min(addr_offset + addr_len);
    if end <= addr_offset {
        return 0;
    }
    let mut bits = 0u8;
    for offset in addr_offset..end {
        bits = bits.saturating_add(std::ptr::read_unaligned(raw.add(offset)).count_ones() as u8);
    }
    bits
}

fn enumerate_host_interfaces() -> Vec<HostIfAddr> {
    let mut out = Vec::new();
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 || head.is_null() {
            return out;
        }
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            let flags = ifa.ifa_flags as i32;
            let is_up = (flags & libc::IFF_UP) != 0;
            let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
            if is_up && !ifa.ifa_addr.is_null() && !ifa.ifa_name.is_null() {
                let addr_raw = ifa.ifa_addr as *const u8;
                let addr_sa_len = std::ptr::read_unaligned(addr_raw) as usize;
                if addr_sa_len >= 2 {
                    let if_name = CStr::from_ptr(ifa.ifa_name)
                        .to_string_lossy()
                        .into_owned();
                    let family = std::ptr::read_unaligned(addr_raw.add(1)) as i32;
                    let iana_type = if if_name.starts_with("en0") {
                        IANA_WIFI
                    } else {
                        IANA_ETHERNET
                    };
                    if family == libc::AF_INET && addr_sa_len >= IPV4_ADDR_OFFSET + IPV4_ADDR_LEN {
                        let octets =
                            std::ptr::read_unaligned(addr_raw.add(IPV4_ADDR_OFFSET) as *const [u8; 4]);
                        let ip = Ipv4Addr::from(octets);
                        let prefix_len = darwin_netmask_prefix_len(
                            ifa.ifa_netmask,
                            IPV4_ADDR_OFFSET,
                            IPV4_ADDR_LEN,
                            24,
                        );
                        out.push(HostIfAddr {
                            if_name,
                            addr_str: ip.to_string(),
                            prefix_len,
                            is_loopback,
                            iana_type,
                        });
                    } else if family == libc::AF_INET6
                        && addr_sa_len >= IPV6_ADDR_OFFSET + IPV6_ADDR_LEN
                    {
                        let octets = std::ptr::read_unaligned(
                            addr_raw.add(IPV6_ADDR_OFFSET) as *const [u8; 16],
                        );
                        let ip = Ipv6Addr::from(octets);
                        let prefix_len = darwin_netmask_prefix_len(
                            ifa.ifa_netmask,
                            IPV6_ADDR_OFFSET,
                            IPV6_ADDR_LEN,
                            64,
                        );
                        out.push(HostIfAddr {
                            if_name,
                            addr_str: ip.to_string(),
                            prefix_len,
                            is_loopback,
                            iana_type,
                        });
                    }
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(head);
    }
    out
}

fn local_machine_hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len() - 1) };
    if rc != 0 {
        return None;
    }
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let s = String::from_utf8_lossy(&buf[..nul]).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

// ---------------------------------------------------------------------------
// `IConnectionCost`, `INetworkSecuritySettings`, `INetworkItem`, `INetworkAdapter`, `IIPInformation`
// ---------------------------------------------------------------------------

#[repr(C)]
struct ConnectionCostObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

static CONN_COST_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

unsafe extern "win64" fn cc_qi(this: *mut ConnectionCostObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IConnectionCost {
        cc_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn cc_add_ref(this: *mut ConnectionCostObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn cc_release(this: *mut ConnectionCostObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn cc_get_iids(_this: *mut ConnectionCostObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IConnectionCost], c, i)
}
unsafe extern "win64" fn cc_get_rcn(_this: *mut ConnectionCostObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Networking.Connectivity.ConnectionCost", out)
}
unsafe extern "win64" fn cc_get_trust(_this: *mut ConnectionCostObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn cc_get_cost_type(_this: *mut ConnectionCostObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, NET_COST_UNRESTRICTED);
    S_OK
}
unsafe extern "win64" fn cc_bool_false(_this: *mut ConnectionCostObj, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

fn conn_cost_vtbl() -> *const usize {
    register_vtable_once(&CONN_COST_VTBL, || {
        let f = cc_bool_false as *const () as usize;
        [
            cc_qi as *const () as usize,
            cc_add_ref as *const () as usize,
            cc_release as *const () as usize,
            cc_get_iids as *const () as usize,
            cc_get_rcn as *const () as usize,
            cc_get_trust as *const () as usize,
            cc_get_cost_type as *const () as usize,
            f, // Roaming
            f, // OverDataLimit
            f, // ApproachingDataLimit
        ]
    })
}

#[repr(C)]
struct SecuritySettingsObj {
    vtbl: *const usize,
    refs: AtomicU32,
}
static SEC_SETTINGS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

unsafe extern "win64" fn ss_qi(this: *mut SecuritySettingsObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_INetworkSecuritySettings {
        ss_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn ss_add_ref(this: *mut SecuritySettingsObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn ss_release(this: *mut SecuritySettingsObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn ss_get_iids(_this: *mut SecuritySettingsObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_INetworkSecuritySettings], c, i)
}
unsafe extern "win64" fn ss_get_rcn(_this: *mut SecuritySettingsObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Networking.Connectivity.NetworkSecuritySettings", out)
}
unsafe extern "win64" fn ss_get_trust(_this: *mut SecuritySettingsObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ss_zero(_this: *mut SecuritySettingsObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
fn sec_settings_vtbl() -> *const usize {
    register_vtable_once(&SEC_SETTINGS_VTBL, || {
        [
            ss_qi as *const () as usize,
            ss_add_ref as *const () as usize,
            ss_release as *const () as usize,
            ss_get_iids as *const () as usize,
            ss_get_rcn as *const () as usize,
            ss_get_trust as *const () as usize,
            ss_zero as *const () as usize,
            ss_zero as *const () as usize,
        ]
    })
}

#[repr(C)]
struct NetworkItemObj {
    vtbl: *const usize,
    refs: AtomicU32,
    network_id: Guid,
    network_types: u32,
}
static NET_ITEM_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

unsafe extern "win64" fn ni_qi(this: *mut NetworkItemObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_INetworkItem {
        ni_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn ni_add_ref(this: *mut NetworkItemObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn ni_release(this: *mut NetworkItemObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn ni_get_iids(_this: *mut NetworkItemObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_INetworkItem], c, i)
}
unsafe extern "win64" fn ni_get_rcn(_this: *mut NetworkItemObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Networking.Connectivity.NetworkItem", out)
}
unsafe extern "win64" fn ni_get_trust(_this: *mut NetworkItemObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ni_get_id(this: *mut NetworkItemObj, out: *mut Guid) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).network_id);
    S_OK
}
unsafe extern "win64" fn ni_get_types(this: *mut NetworkItemObj, out: *mut u32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).network_types);
    S_OK
}
fn net_item_vtbl() -> *const usize {
    register_vtable_once(&NET_ITEM_VTBL, || {
        [
            ni_qi as *const () as usize,
            ni_add_ref as *const () as usize,
            ni_release as *const () as usize,
            ni_get_iids as *const () as usize,
            ni_get_rcn as *const () as usize,
            ni_get_trust as *const () as usize,
            ni_get_id as *const () as usize,
            ni_get_types as *const () as usize,
        ]
    })
}

#[repr(C)]
struct NetworkAdapterObj {
    vtbl: *const usize,
    refs: AtomicU32,
    if_name: String,
    adapter_id: Guid,
    iana_type: u32,
    connectivity: i32,
}
static NET_ADAPTER_VTBL: OnceLock<[usize; 12]> = OnceLock::new();

unsafe extern "win64" fn na_qi(this: *mut NetworkAdapterObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_INetworkAdapter {
        na_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn na_add_ref(this: *mut NetworkAdapterObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn na_release(this: *mut NetworkAdapterObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn na_get_iids(_this: *mut NetworkAdapterObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_INetworkAdapter], c, i)
}
unsafe extern "win64" fn na_get_rcn(_this: *mut NetworkAdapterObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Networking.Connectivity.NetworkAdapter", out)
}
unsafe extern "win64" fn na_get_trust(_this: *mut NetworkAdapterObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn na_get_bps(_this: *mut NetworkAdapterObj, out: *mut u64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 1_000_000_000);
    S_OK
}
unsafe extern "win64" fn na_get_iana(this: *mut NetworkAdapterObj, out: *mut u32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).iana_type);
    S_OK
}
unsafe extern "win64" fn na_get_item(this: *mut NetworkAdapterObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let types = if (*this).connectivity == NET_CONN_INTERNET_ACCESS { 1 } else { 2 };
    let item = Box::into_raw(Box::new(NetworkItemObj {
        vtbl: net_item_vtbl(),
        refs: AtomicU32::new(1),
        network_id: (*this).adapter_id,
        network_types: types,
    }));
    std::ptr::write_unaligned(out, item as *mut c_void);
    S_OK
}
unsafe extern "win64" fn na_get_id(this: *mut NetworkAdapterObj, out: *mut Guid) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).adapter_id);
    S_OK
}
unsafe extern "win64" fn na_get_profile_async(this: *mut NetworkAdapterObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let prof = create_connection_profile(
        (*this).if_name.clone(),
        (*this).iana_type,
        (*this).connectivity,
    );
    let op = create_completed_async_obj(
        IID_IAsyncOperation_ConnectionProfile,
        "Windows.Foundation.IAsyncOperation`1<Windows.Networking.Connectivity.ConnectionProfile>",
        prof,
    );
    std::ptr::write_unaligned(out, op);
    S_OK
}

fn net_adapter_vtbl() -> *const usize {
    register_vtable_once(&NET_ADAPTER_VTBL, || {
        [
            na_qi as *const () as usize,
            na_add_ref as *const () as usize,
            na_release as *const () as usize,
            na_get_iids as *const () as usize,
            na_get_rcn as *const () as usize,
            na_get_trust as *const () as usize,
            na_get_bps as *const () as usize,
            na_get_bps as *const () as usize,
            na_get_iana as *const () as usize,
            na_get_item as *const () as usize,
            na_get_id as *const () as usize,
            na_get_profile_async as *const () as usize,
        ]
    })
}

fn create_network_adapter(if_name: String, iana_type: u32, connectivity: i32) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let adapter_id = deterministic_adapter_guid(&if_name);
    Box::into_raw(Box::new(NetworkAdapterObj {
        vtbl: net_adapter_vtbl(),
        refs: AtomicU32::new(1),
        if_name,
        adapter_id,
        iana_type,
        connectivity,
    })) as *mut c_void
}

#[repr(C)]
struct IpInfoObj {
    vtbl: *const usize,
    refs: AtomicU32,
    adapter: usize,
    prefix_len: u8,
}
static IP_INFO_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

unsafe extern "win64" fn ipi_qi(this: *mut IpInfoObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IIPInformation {
        ipi_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn ipi_add_ref(this: *mut IpInfoObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn ipi_release(this: *mut IpInfoObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        if boxed.adapter != 0 { com_call_release(boxed.adapter as *mut c_void); }
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn ipi_get_iids(_this: *mut IpInfoObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IIPInformation], c, i)
}
unsafe extern "win64" fn ipi_get_rcn(_this: *mut IpInfoObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Networking.Connectivity.IPInformation", out)
}
unsafe extern "win64" fn ipi_get_trust(_this: *mut IpInfoObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ipi_get_adapter(this: *mut IpInfoObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if (*this).adapter != 0 {
        com_call_add_ref((*this).adapter as *mut c_void);
        std::ptr::write_unaligned(out, (*this).adapter as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn ipi_get_prefix(this: *mut IpInfoObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_reference_u8((*this).prefix_len));
    S_OK
}
fn ip_info_vtbl() -> *const usize {
    register_vtable_once(&IP_INFO_VTBL, || {
        [
            ipi_qi as *const () as usize,
            ipi_add_ref as *const () as usize,
            ipi_release as *const () as usize,
            ipi_get_iids as *const () as usize,
            ipi_get_rcn as *const () as usize,
            ipi_get_trust as *const () as usize,
            ipi_get_adapter as *const () as usize,
            ipi_get_prefix as *const () as usize,
        ]
    })
}

fn create_ip_info(adapter: *mut c_void, prefix_len: u8) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(IpInfoObj {
        vtbl: ip_info_vtbl(),
        refs: AtomicU32::new(1),
        adapter: adapter as usize,
        prefix_len,
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// `IConnectionProfile` + `IConnectionProfile2`
// ---------------------------------------------------------------------------

#[repr(C)]
struct ConnectionProfileObj {
    vtbl1: *const usize,
    vtbl2: *const usize,
    refs: AtomicU32,
    profile_name: String,
    iana_type: u32,
    connectivity: i32,
}

static CP_VTBL1: OnceLock<[usize; 15]> = OnceLock::new();
static CP_VTBL2: OnceLock<[usize; 15]> = OnceLock::new();

impl ConnectionProfileObj {
    unsafe fn from_v2(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl2)) as *mut Self
    }
}

unsafe extern "win64" fn cp_qi(this: *mut ConnectionProfileObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IConnectionProfile {
        cp_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IConnectionProfile2 {
        cp_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl2) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn cp_add_ref(this: *mut ConnectionProfileObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn cp_release(this: *mut ConnectionProfileObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn cp_get_iids(_this: *mut ConnectionProfileObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IConnectionProfile, IID_IConnectionProfile2], c, i)
}
unsafe extern "win64" fn cp_get_rcn(_this: *mut ConnectionProfileObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Networking.Connectivity.ConnectionProfile", out)
}
unsafe extern "win64" fn cp_get_trust(_this: *mut ConnectionProfileObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn cp_get_profile_name(this: *mut ConnectionProfileObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).profile_name, out)
}
unsafe extern "win64" fn cp_get_connectivity(this: *mut ConnectionProfileObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).connectivity);
    S_OK
}
unsafe extern "win64" fn cp_get_network_names(this: *mut ConnectionProfileObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_hstring_vector_view(vec![(*this).profile_name.clone()]));
    S_OK
}
unsafe extern "win64" fn cp_get_conn_cost(_this: *mut ConnectionProfileObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(ConnectionCostObj {
        vtbl: conn_cost_vtbl(),
        refs: AtomicU32::new(1),
    }));
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}
unsafe extern "win64" fn cp_get_data_plan(_this: *mut ConnectionProfileObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn cp_get_adapter(this: *mut ConnectionProfileObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let adapter = create_network_adapter(
        (*this).profile_name.clone(),
        (*this).iana_type,
        (*this).connectivity,
    );
    std::ptr::write_unaligned(out, adapter);
    S_OK
}
unsafe extern "win64" fn cp_get_usage(
    _this: *mut ConnectionProfileObj,
    _start: i64,
    _end: i64,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn cp_get_usage_roaming(
    _this: *mut ConnectionProfileObj,
    _start: i64,
    _end: i64,
    _states: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn cp_get_sec_settings(_this: *mut ConnectionProfileObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(SecuritySettingsObj {
        vtbl: sec_settings_vtbl(),
        refs: AtomicU32::new(1),
    }));
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn cp2_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    cp_qi(ConnectionProfileObj::from_v2(p), riid, ppv)
}
unsafe extern "win64" fn cp2_add_ref(p: *mut c_void) -> u32 { cp_add_ref(ConnectionProfileObj::from_v2(p)) }
unsafe extern "win64" fn cp2_release(p: *mut c_void) -> u32 { cp_release(ConnectionProfileObj::from_v2(p)) }
unsafe extern "win64" fn cp2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    cp_get_iids(ConnectionProfileObj::from_v2(p), c, i)
}
unsafe extern "win64" fn cp2_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    cp_get_rcn(ConnectionProfileObj::from_v2(p), out)
}
unsafe extern "win64" fn cp2_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    cp_get_trust(ConnectionProfileObj::from_v2(p), out)
}
unsafe extern "win64" fn cp2_is_wwan(_p: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn cp2_is_wlan(p: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let is_wifi = (*ConnectionProfileObj::from_v2(p)).iana_type == IANA_WIFI;
    std::ptr::write_unaligned(out, is_wifi as u8);
    S_OK
}
unsafe extern "win64" fn cp2_null_ok(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    S_OK
}
unsafe extern "win64" fn cp2_get_signal_bars(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    if (*ConnectionProfileObj::from_v2(p)).iana_type == IANA_WIFI {
        std::ptr::write_unaligned(out, create_reference_u8(5));
    } else {
        write_null_out(out);
    }
    S_OK
}
unsafe extern "win64" fn cp2_get_domain_level(_p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0); // DomainConnectivityLevel::None
    S_OK
}
unsafe extern "win64" fn cp2_usage_async(
    _p: *mut c_void,
    _s: i64,
    _e: i64,
    _g: i32,
    _st: u64,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn cp2_intervals_async(
    _p: *mut c_void,
    _s: i64,
    _e: i64,
    _st: u64,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

fn cp_vtbl1() -> *const usize {
    register_vtable_once(&CP_VTBL1, || {
        [
            cp_qi as *const () as usize,
            cp_add_ref as *const () as usize,
            cp_release as *const () as usize,
            cp_get_iids as *const () as usize,
            cp_get_rcn as *const () as usize,
            cp_get_trust as *const () as usize,
            cp_get_profile_name as *const () as usize,
            cp_get_connectivity as *const () as usize,
            cp_get_network_names as *const () as usize,
            cp_get_conn_cost as *const () as usize,
            cp_get_data_plan as *const () as usize,
            cp_get_adapter as *const () as usize,
            cp_get_usage as *const () as usize,
            cp_get_usage_roaming as *const () as usize,
            cp_get_sec_settings as *const () as usize,
        ]
    })
}
fn cp_vtbl2() -> *const usize {
    register_vtable_once(&CP_VTBL2, || {
        [
            cp2_qi as *const () as usize,
            cp2_add_ref as *const () as usize,
            cp2_release as *const () as usize,
            cp2_get_iids as *const () as usize,
            cp2_get_rcn as *const () as usize,
            cp2_get_trust as *const () as usize,
            cp2_is_wwan as *const () as usize,
            cp2_is_wlan as *const () as usize,
            cp2_null_ok as *const () as usize, // WwanConnectionProfileDetails
            cp2_null_ok as *const () as usize, // WlanConnectionProfileDetails
            cp2_null_ok as *const () as usize, // ServiceProviderGuid
            cp2_get_signal_bars as *const () as usize,
            cp2_get_domain_level as *const () as usize,
            cp2_usage_async as *const () as usize,
            cp2_intervals_async as *const () as usize,
        ]
    })
}

fn create_connection_profile(profile_name: String, iana_type: u32, connectivity: i32) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(ConnectionProfileObj {
        vtbl1: cp_vtbl1(),
        vtbl2: cp_vtbl2(),
        refs: AtomicU32::new(1),
        profile_name,
        iana_type,
        connectivity,
    })) as *mut c_void
}

fn active_internet_profile() -> Option<*mut c_void> {
    let ifaces = enumerate_host_interfaces();
    if let Some(primary) = ifaces.iter().find(|a| !a.is_loopback) {
        return Some(create_connection_profile(
            primary.if_name.clone(),
            primary.iana_type,
            NET_CONN_INTERNET_ACCESS,
        ));
    }
    if ifaces.iter().any(|a| a.is_loopback) {
        return Some(create_connection_profile(
            "Loopback".to_string(),
            IANA_ETHERNET,
            NET_CONN_LOCAL_ACCESS,
        ));
    }
    let _ = NET_CONN_NONE;
    None
}

pub(crate) fn build_host_names_vector_view() -> *mut c_void {
    let mut items = Vec::new();
    let ifaces = enumerate_host_interfaces();
    for iface in &ifaces {
        let conn = if iface.is_loopback {
            NET_CONN_LOCAL_ACCESS
        } else {
            NET_CONN_INTERNET_ACCESS
        };
        let adapter = create_network_adapter(iface.if_name.clone(), iface.iana_type, conn);
        let ip_info = create_ip_info(adapter, iface.prefix_len);
        if let Ok(hn) = create_host_name(&iface.addr_str, Some(ip_info)) {
            items.push(hn);
        } else {
            unsafe { com_call_release(ip_info) };
        }
    }
    if let Some(name) = local_machine_hostname() {
        if let Ok(hn) = create_host_name(&name, None) {
            items.push(hn);
        }
    }
    if items.is_empty() {
        if let Ok(hn) = create_host_name("127.0.0.1", None) {
            items.push(hn);
        }
    }
    create_obj_vector_view(
        VectorIids {
            view: IID_IVectorView_HostName,
            iterable: IID_IIterable_HostName,
            iterator: IID_IIterator_HostName,
            class_name: "Windows.Foundation.Collections.IVectorView`1<Windows.Networking.HostName>",
        },
        items,
    )
}

// ---------------------------------------------------------------------------
// `NetworkInformation` Activation Factory (`INetworkInformationStatics`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct NetInfoFactoryObj {
    vtbl_fac: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
    status_events: EventTokenTable,
}

static NIF_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static NIS_VTBL: OnceLock<[usize; 14]> = OnceLock::new();

impl NetInfoFactoryObj {
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        (p as *mut u8).sub(std::mem::offset_of!(Self, vtbl_statics)) as *mut Self
    }
}

unsafe extern "win64" fn nif_qi(this: *mut NetInfoFactoryObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IActivationFactory {
        nif_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_INetworkInformationStatics {
        nif_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn nif_add_ref(this: *mut NetInfoFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn nif_release(this: *mut NetInfoFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel); drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn nif_get_iids(_this: *mut NetInfoFactoryObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_INetworkInformationStatics], c, i)
}
unsafe extern "win64" fn nif_get_rcn(_this: *mut NetInfoFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_NETWORK_INFO, out)
}
unsafe extern "win64" fn nif_get_trust(_this: *mut NetInfoFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn nif_activate(_this: *mut NetInfoFactoryObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn nis_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    nif_qi(NetInfoFactoryObj::from_statics(p), riid, ppv)
}
unsafe extern "win64" fn nis_add_ref(p: *mut c_void) -> u32 { nif_add_ref(NetInfoFactoryObj::from_statics(p)) }
unsafe extern "win64" fn nis_release(p: *mut c_void) -> u32 { nif_release(NetInfoFactoryObj::from_statics(p)) }
unsafe extern "win64" fn nis_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    nif_get_iids(NetInfoFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn nis_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    nif_get_rcn(NetInfoFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn nis_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    nif_get_trust(NetInfoFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn nis_get_profiles(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let items: Vec<*mut c_void> = active_internet_profile().into_iter().collect();
    let view = create_obj_vector_view(
        VectorIids {
            view: IID_IVectorView_ConnectionProfile,
            iterable: IID_IIterable_ConnectionProfile,
            iterator: IID_IIterator_ConnectionProfile,
            class_name: "Windows.Foundation.Collections.IVectorView`1<Windows.Networking.Connectivity.ConnectionProfile>",
        },
        items,
    );
    std::ptr::write_unaligned(out, view);
    S_OK
}
unsafe extern "win64" fn nis_get_internet_profile(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    match active_internet_profile() {
        Some(prof) => std::ptr::write_unaligned(out, prof),
        None => write_null_out(out),
    }
    S_OK
}
unsafe extern "win64" fn nis_get_lan_ids(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let view = create_obj_vector_view(
        VectorIids {
            view: IID_IVectorView_LanIdentifier,
            iterable: IID_IIterable_LanIdentifier,
            iterator: IID_IIterator_LanIdentifier,
            class_name: "Windows.Foundation.Collections.IVectorView`1<Windows.Networking.Connectivity.LanIdentifier>",
        },
        Vec::new(),
    );
    std::ptr::write_unaligned(out, view);
    S_OK
}
unsafe extern "win64" fn nis_get_host_names(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, build_host_names_vector_view());
    S_OK
}
unsafe extern "win64" fn nis_get_proxy_async(_p: *mut c_void, _uri: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn nis_get_sorted_eps(
    _p: *mut c_void,
    _eps: *mut c_void,
    _opts: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn nis_add_status(p: *mut c_void, h: *mut c_void, tok: *mut i64) -> HRESULT {
    (*NetInfoFactoryObj::from_statics(p)).status_events.add(h, tok)
}
unsafe extern "win64" fn nis_rem_status(p: *mut c_void, tok: i64) -> HRESULT {
    (*NetInfoFactoryObj::from_statics(p)).status_events.remove(tok)
}

fn nif_vtbl() -> *const usize {
    register_vtable_once(&NIF_VTBL, || {
        [
            nif_qi as *const () as usize,
            nif_add_ref as *const () as usize,
            nif_release as *const () as usize,
            nif_get_iids as *const () as usize,
            nif_get_rcn as *const () as usize,
            nif_get_trust as *const () as usize,
            nif_activate as *const () as usize,
        ]
    })
}
fn nis_vtbl() -> *const usize {
    register_vtable_once(&NIS_VTBL, || {
        [
            nis_qi as *const () as usize,
            nis_add_ref as *const () as usize,
            nis_release as *const () as usize,
            nis_get_iids as *const () as usize,
            nis_get_rcn as *const () as usize,
            nis_get_trust as *const () as usize,
            nis_get_profiles as *const () as usize,
            nis_get_internet_profile as *const () as usize,
            nis_get_lan_ids as *const () as usize,
            nis_get_host_names as *const () as usize,
            nis_get_proxy_async as *const () as usize,
            nis_get_sorted_eps as *const () as usize,
            nis_add_status as *const () as usize,
            nis_rem_status as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Internal activation dispatcher + DLL exports (windows.networking.connectivity.spec)
// ---------------------------------------------------------------------------

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    register_iid_names();
    if class_name == CLASS_NETWORK_INFO {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(NetInfoFactoryObj {
            vtbl_fac: nif_vtbl(),
            vtbl_statics: nis_vtbl(),
            refs: AtomicU32::new(1),
            status_events: EventTokenTable::new(),
        }));
        let hr = nif_qi(obj, iid, out);
        nif_release(obj);
        return Some(hr);
    }
    None
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    if let Some(hr) = try_get_activation_factory(&name, &IID_IActivationFactory, factory) {
        return hr;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let _ = (rclsid, riid);
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 { S_OK } else { S_FALSE }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn SetHostNameMediaStreamingMode(value: BOOL) -> HRESULT {
    MEDIA_STREAMING_MODE.store(value != FALSE, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn FixDisabledComponentsForTeredo() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn RefreshTeredoClientState() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn TeredoExtAcquireTeredoConsumerHandle(
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

pub unsafe extern "win64" fn TeredoExtReleaseTeredoConsumerHandle(
    _handle: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_slot_raw};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn network_information_profile_and_host_names() {
        unsafe {
            let cls = rust_to_hstring(CLASS_NETWORK_INFO).unwrap();
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            let mut st: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_INetworkInformationStatics, &mut st), S_OK);

            // InternetConnectionProfile + COM identity law between Profile and Profile2
            let mut prof: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(st, 7, &[(&mut prof as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            assert!(!prof.is_null());
            let mut level: i32 = -1;
            assert_eq!(com_call_slot_raw(prof, 7, &[(&mut level as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert!(level == NET_CONN_INTERNET_ACCESS || level == NET_CONN_LOCAL_ACCESS);

            let mut prof2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(prof, &IID_IConnectionProfile2, &mut prof2), S_OK);
            assert_ne!(prof, prof2);
            let mut unk1: *mut c_void = std::ptr::null_mut();
            let mut unk2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(prof, &IID_IUnknown, &mut unk1), S_OK);
            assert_eq!(com_call_qi(prof2, &IID_IUnknown, &mut unk2), S_OK);
            assert_eq!(unk1, unk2);
            com_call_release(unk2);
            com_call_release(unk1);
            com_call_release(prof2);
            com_call_release(prof);

            // GetHostNames returns >= 1 real HostName
            let mut hosts: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(st, 9, &[(&mut hosts as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut count: u32 = 0;
            assert_eq!(com_call_slot_raw(hosts, 7, &[(&mut count as *mut u32) as u64]).unwrap() as HRESULT, S_OK);
            assert!(count >= 1);
            let mut first: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(hosts, 6, &[0, (&mut first as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            assert!(!first.is_null());
            let mut raw_h: usize = 0;
            assert_eq!(com_call_slot_raw(first, 7, &[(&mut raw_h as *mut usize) as u64]).unwrap() as HRESULT, S_OK);
            assert!(!hstring_to_rust(raw_h).is_empty());
            let _ = WindowsDeleteString(raw_h);
            com_call_release(first);
            com_call_release(hosts);

            com_call_release(st);
            com_call_release(fac);
            let _ = WindowsDeleteString(cls);
        }
    }

    #[test]
    fn truncated_darwin_netmask_prefix_lengths() {
        unsafe {
            assert_eq!(
                darwin_netmask_prefix_len(std::ptr::null(), IPV4_ADDR_OFFSET, IPV4_ADDR_LEN, 24),
                24
            );
            assert_eq!(
                darwin_netmask_prefix_len(std::ptr::null(), IPV6_ADDR_OFFSET, IPV6_ADDR_LEN, 64),
                64
            );

            // Poison trailing bytes past `sa_len` with 0xFF to catch any out-of-bounds reads.
            let mut v4_zero = [0xFFu8; 16];
            v4_zero[0] = 0; // sa_len = 0 -> /0
            assert_eq!(
                darwin_netmask_prefix_len(
                    v4_zero.as_ptr() as *const libc::sockaddr,
                    IPV4_ADDR_OFFSET,
                    IPV4_ADDR_LEN,
                    24,
                ),
                0
            );

            let mut v4_len4 = [0xFFu8; 16];
            v4_len4[0] = 4; // sa_len = 4 -> /0 (must not read bytes 4..8!)
            assert_eq!(
                darwin_netmask_prefix_len(
                    v4_len4.as_ptr() as *const libc::sockaddr,
                    IPV4_ADDR_OFFSET,
                    IPV4_ADDR_LEN,
                    24,
                ),
                0
            );

            // Truncated Darwin /8 mask (sa_len = 5: [5, AF_INET, 0, 0, 0xFF] + poisoned 0xFF tail)
            let mut v4_8 = [0xFFu8; 16];
            v4_8[0] = 5;
            v4_8[1] = libc::AF_INET as u8;
            v4_8[2] = 0;
            v4_8[3] = 0;
            v4_8[4] = 0xFF;
            assert_eq!(
                darwin_netmask_prefix_len(
                    v4_8.as_ptr() as *const libc::sockaddr,
                    IPV4_ADDR_OFFSET,
                    IPV4_ADDR_LEN,
                    24,
                ),
                8
            );

            // Truncated Darwin /24 mask (sa_len = 7: bytes 4..7 = 0xFF, byte 7 poisoned 0xFF)
            let mut v4_24 = [0xFFu8; 16];
            v4_24[0] = 7;
            v4_24[1] = libc::AF_INET as u8;
            v4_24[2] = 0;
            v4_24[3] = 0;
            v4_24[4] = 0xFF;
            v4_24[5] = 0xFF;
            v4_24[6] = 0xFF;
            assert_eq!(
                darwin_netmask_prefix_len(
                    v4_24.as_ptr() as *const libc::sockaddr,
                    IPV4_ADDR_OFFSET,
                    IPV4_ADDR_LEN,
                    24,
                ),
                24
            );

            // Full /32 mask (sa_len = 16)
            let mut v4_32 = [0u8; 16];
            v4_32[0] = 16;
            v4_32[1] = libc::AF_INET as u8;
            v4_32[4..8].fill(0xFF);
            assert_eq!(
                darwin_netmask_prefix_len(
                    v4_32.as_ptr() as *const libc::sockaddr,
                    IPV4_ADDR_OFFSET,
                    IPV4_ADDR_LEN,
                    24,
                ),
                32
            );

            // Truncated Darwin IPv6 /64 mask (sa_len = 16, bytes 16..28 poisoned 0xFF)
            let mut v6_64 = [0xFFu8; 28];
            v6_64[0] = 16;
            v6_64[1] = libc::AF_INET6 as u8;
            v6_64[2..8].fill(0);
            v6_64[8..16].fill(0xFF);
            assert_eq!(
                darwin_netmask_prefix_len(
                    v6_64.as_ptr() as *const libc::sockaddr,
                    IPV6_ADDR_OFFSET,
                    IPV6_ADDR_LEN,
                    64,
                ),
                64
            );

            // Truncated Darwin IPv6 /0 mask (sa_len = 8, bytes 8..28 poisoned 0xFF)
            let mut v6_0 = [0xFFu8; 28];
            v6_0[0] = 8;
            assert_eq!(
                darwin_netmask_prefix_len(
                    v6_0.as_ptr() as *const libc::sockaddr,
                    IPV6_ADDR_OFFSET,
                    IPV6_ADDR_LEN,
                    64,
                ),
                0
            );
        }
    }
}
