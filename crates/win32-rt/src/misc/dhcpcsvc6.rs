// Ported from Wine 11.23 dlls/dhcpcsvc6/ (LGPL-2.1-or-later)
//! `dhcpcsvc6.dll`: Windows DHCPv6 Client API backed by POSIX `getifaddrs()`
//! IPv6 interface discovery, `/etc/resolv.conf` IPv6 DNS server parsing,
//! DUID-LL synthesis, IPv6 lease enumeration, and user-class state tracking.

use crate::strings::{read_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{BOOL, DWORD, FALSE, GUID, LPCWSTR, LPVOID, TRUE};
use std::collections::BTreeMap;
use std::ffi::CStr;
use std::net::Ipv6Addr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & DHCPv6 option codes (dhcpv6csdk.h)
// ---------------------------------------------------------------------------

const ERROR_SUCCESS: DWORD = 0;
const ERROR_FILE_NOT_FOUND: DWORD = 2;
const ERROR_NOT_ENOUGH_MEMORY: DWORD = 8;
const ERROR_NOT_SUPPORTED: DWORD = 50;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_MORE_DATA: DWORD = 234;

pub const DHCPV6_CAPI_VERSION: DWORD = 2;

pub const DHCPV6_OPTION_CLIENTID: DWORD = 1;
pub const DHCPV6_OPTION_SERVERID: DWORD = 2;
pub const DHCPV6_OPTION_IA_NA: DWORD = 3;
pub const DHCPV6_OPTION_DNS_SERVERS: DWORD = 23;
pub const DHCPV6_OPTION_DOMAIN_LIST: DWORD = 24;
pub const DHCPV6_OPTION_SNTP_SERVERS: DWORD = 31;

// ---------------------------------------------------------------------------
// ABI structures (dhcpv6csdk.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Dhcpv6CapiParams {
    pub flags: DWORD,
    pub option_id: DWORD,
    pub is_vendor: BOOL,
    pub data: *mut u8,
    pub n_bytes_data: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Dhcpv6CapiParamsArray {
    pub n_params: DWORD,
    pub params: *mut Dhcpv6CapiParams,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Dhcpv6CapiClassId {
    pub flags: DWORD,
    pub data: *mut u8,
    pub n_bytes_data: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Dhcpv6Prefix {
    pub prefix: [u8; 16],
    pub prefix_length: DWORD,
    pub preferred_life_time: DWORD,
    pub valid_life_time: DWORD,
    pub status: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Dhcpv6PrefixLeaseInformation {
    pub n_prefixes: DWORD,
    pub prefix_array: *mut Dhcpv6Prefix,
    pub iaid: DWORD,
    pub t1: i64,
    pub t2: i64,
    pub max_lease_expiration_time: i64,
    pub last_renewal_time: i64,
    pub status: DWORD,
    pub server_id: *mut u8,
    pub server_id_len: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Dhcpv6LeaseInfo {
    pub adapter_index: DWORD,
    pub ip_address: [u8; 16],
    pub subnet_mask: [u8; 16],
    pub lease_obtained: i64,
    pub lease_expires: i64,
    pub t1: i64,
    pub t2: i64,
}

// ---------------------------------------------------------------------------
// Global state
// ---------------------------------------------------------------------------

static INIT_REFCOUNT: AtomicU32 = AtomicU32::new(0);
static TRACING_ENABLED: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Dhcpv6State {
    user_classes: BTreeMap<String, Vec<u8>>,
    enabled_adapters: BTreeMap<String, bool>,
}

fn state() -> &'static Mutex<Dhcpv6State> {
    static STATE: OnceLock<Mutex<Dhcpv6State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(Dhcpv6State::default()))
}

// ---------------------------------------------------------------------------
// Host IPv6 interface & resolv.conf discovery
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Ipv6InterfaceInfo {
    name: String,
    index: u32,
    guid_str: String,
    is_loopback: bool,
    addr: [u8; 16],
    netmask: [u8; 16],
}

fn deterministic_if_guid(name: &str, index: u32) -> GUID {
    let mut h1: u64 = 0xCBF2_9CE4_8422_2325 ^ 0x4946_4755u64;
    let mut h2: u64 = 0xAF63_DC4C_8601_EC8C ^ ((index as u64) << 32);
    for &b in name.as_bytes() {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x0000_0100_0000_01B3);
        h2 ^= (b as u64).wrapping_mul(0x9E37_79B9);
        h2 = h2.wrapping_mul(0x0000_0100_0000_01B3);
    }
    let b1 = h1.to_le_bytes();
    let b2 = h2.to_le_bytes();
    GUID {
        data1: u32::from_le_bytes([b1[0], b1[1], b1[2], b1[3]]),
        data2: u16::from_le_bytes([b1[4], b1[5]]),
        data3: (u16::from_le_bytes([b1[6], b1[7]]) & 0x0FFF) | 0x4000,
        data4: [
            (b2[0] & 0x3F) | 0x80,
            b2[1],
            b2[2],
            b2[3],
            b2[4],
            b2[5],
            b2[6],
            b2[7],
        ],
    }
}

fn format_guid_braced(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

fn enumerate_ipv6_interfaces() -> Vec<Ipv6InterfaceInfo> {
    let mut out = Vec::new();
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 || head.is_null() {
            return out;
        }
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() && !ifa.ifa_addr.is_null() {
                let sa = &*ifa.ifa_addr;
                if sa.sa_family as i32 == libc::AF_INET6 && (sa.sa_len as usize) >= 24 {
                    let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                    let index = libc::if_nametoindex(ifa.ifa_name);
                    let mut addr = [0u8; 16];
                    std::ptr::copy_nonoverlapping(
                        (ifa.ifa_addr as *const u8).add(8),
                        addr.as_mut_ptr(),
                        16,
                    );
                    let netmask = if !ifa.ifa_netmask.is_null() {
                        let mlen = (*ifa.ifa_netmask).sa_len as usize;
                        let avail = mlen.saturating_sub(8).min(16);
                        let mut mask = [0u8; 16];
                        if avail > 0 {
                            std::ptr::copy_nonoverlapping(
                                (ifa.ifa_netmask as *const u8).add(8),
                                mask.as_mut_ptr(),
                                avail,
                            );
                        }
                        mask
                    } else {
                        [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0]
                    };
                    let guid = deterministic_if_guid(&name, index);
                    out.push(Ipv6InterfaceInfo {
                        name,
                        index,
                        guid_str: format_guid_braced(&guid),
                        is_loopback: (ifa.ifa_flags & (libc::IFF_LOOPBACK as u32)) != 0,
                        addr,
                        netmask,
                    });
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(head);
    }
    out
}

fn find_adapter<'a>(ifaces: &'a [Ipv6InterfaceInfo], adapter_name: &str) -> Option<&'a Ipv6InterfaceInfo> {
    if !adapter_name.is_empty() {
        if let Some(a) = ifaces.iter().find(|i| {
            i.name.eq_ignore_ascii_case(adapter_name)
                || i.guid_str.eq_ignore_ascii_case(adapter_name)
        }) {
            return Some(a);
        }
    }
    ifaces
        .iter()
        .find(|i| !i.is_loopback)
        .or_else(|| ifaces.first())
}

fn parse_resolv_v6() -> (Vec<Ipv6Addr>, Vec<String>) {
    let mut dns = Vec::new();
    let mut domains = Vec::new();
    if let Ok(content) = std::fs::read_to_string("/etc/resolv.conf") {
        for line in content.lines() {
            let trimmed = line.split('#').next().unwrap_or("").trim();
            let mut it = trimmed.split_whitespace();
            match it.next() {
                Some("nameserver") => {
                    if let Some(ip_s) = it.next() {
                        if let Ok(v6) = ip_s.parse::<Ipv6Addr>() {
                            dns.push(v6);
                        }
                    }
                }
                Some("domain") | Some("search") => {
                    for d in it {
                        let d = d.trim_end_matches('.');
                        if !d.is_empty() && !domains.iter().any(|x| x == d) {
                            domains.push(d.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    (dns, domains)
}

fn encode_dns_domain_list(domains: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for dom in domains {
        for label in dom.split('.') {
            if label.is_empty() || label.len() > 63 {
                continue;
            }
            out.push(label.len() as u8);
            out.extend_from_slice(label.as_bytes());
        }
        out.push(0);
    }
    out
}

fn synthesize_duid_ll(adapter_index: u32) -> Vec<u8> {
    // RFC 8415 DUID-LL: type=3 (2 bytes BE), hwtype=1 Ethernet (2 bytes BE), 6-byte MAC
    let mut out = vec![0x00, 0x03, 0x00, 0x01, 0x02, 0x00];
    out.extend_from_slice(&adapter_index.to_be_bytes());
    out
}

// ---------------------------------------------------------------------------
// Exported DHCPv6 Client API functions (dhcpcsvc6.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn Dhcpv6CApiInitialize(version: *mut DWORD) -> DWORD {
    if !version.is_null() {
        std::ptr::write_unaligned(version, DHCPV6_CAPI_VERSION);
    }
    INIT_REFCOUNT.fetch_add(1, Ordering::AcqRel);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6CApiCleanup() {
    let _ = INIT_REFCOUNT.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
        Some(c.saturating_sub(1))
    });
}

pub unsafe extern "win64" fn Dhcpv6RequestParams(
    _force_new_inform: BOOL,
    reserved: LPVOID,
    adapter_name: LPCWSTR,
    _class_id: *const Dhcpv6CapiClassId,
    recd_params: *const Dhcpv6CapiParamsArray,
    buffer: *mut u8,
    p_size: *mut DWORD,
) -> DWORD {
    if !reserved.is_null() || p_size.is_null() || recd_params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let arr = std::ptr::read_unaligned(recd_params);
    const MAX_DHCPV6_PARAMS: usize = 256;
    if (arr.n_params > 0 && arr.params.is_null()) || (arr.n_params as usize) > MAX_DHCPV6_PARAMS {
        return ERROR_INVALID_PARAMETER;
    }
    let adapter_str = read_wide_z(adapter_name, DEFAULT_MAX_STR_LEN);
    let ifaces = enumerate_ipv6_interfaces();
    let adapter = find_adapter(&ifaces, &adapter_str);
    let (dns_v6, domains) = parse_resolv_v6();

    let count = arr.n_params as usize;
    let mut payloads: Vec<Option<Vec<u8>>> = Vec::with_capacity(count);
    let mut total_needed: usize = 0;

    for i in 0..count {
        let param = std::ptr::read_unaligned(arr.params.add(i));
        let data = match param.option_id {
            DHCPV6_OPTION_DNS_SERVERS => {
                if dns_v6.is_empty() {
                    None
                } else {
                    let mut b = Vec::with_capacity(dns_v6.len() * 16);
                    for ip in &dns_v6 {
                        b.extend_from_slice(&ip.octets());
                    }
                    Some(b)
                }
            }
            DHCPV6_OPTION_DOMAIN_LIST => {
                if domains.is_empty() {
                    None
                } else {
                    Some(encode_dns_domain_list(&domains))
                }
            }
            DHCPV6_OPTION_CLIENTID => {
                let idx = adapter.map(|a| a.index).unwrap_or(1);
                Some(synthesize_duid_ll(idx))
            }
            DHCPV6_OPTION_SERVERID => Some(synthesize_duid_ll(0xFFFF_0001)),
            _ => None,
        };
        if let Some(ref v) = data {
            total_needed = match total_needed.checked_add(v.len()) {
                Some(n) if n <= u32::MAX as usize => n,
                _ => return ERROR_INVALID_PARAMETER,
            };
        }
        payloads.push(data);
    }

    let cap = std::ptr::read_unaligned(p_size) as usize;
    if total_needed > 0 && (buffer.is_null() || cap < total_needed) {
        std::ptr::write_unaligned(p_size, total_needed as DWORD);
        return ERROR_MORE_DATA;
    }

    let mut offset = 0usize;
    for (i, payload) in payloads.into_iter().enumerate() {
        let mut param = std::ptr::read_unaligned(arr.params.add(i));
        if let Some(bytes) = payload {
            if !bytes.is_empty() && !buffer.is_null() {
                let dst = buffer.add(offset);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
                param.data = dst;
                param.n_bytes_data = bytes.len() as DWORD;
                offset += bytes.len();
            } else {
                param.data = std::ptr::null_mut();
                param.n_bytes_data = 0;
            }
        } else {
            param.data = std::ptr::null_mut();
            param.n_bytes_data = 0;
        }
        std::ptr::write_unaligned(arr.params.add(i), param);
    }
    std::ptr::write_unaligned(p_size, offset as DWORD);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6IsEnabled(adapter_name: LPCWSTR, enabled: *mut BOOL) -> DWORD {
    if adapter_name.is_null() || enabled.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = read_wide_z(adapter_name, DEFAULT_MAX_STR_LEN);
    if let Some(&flag) = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .enabled_adapters
        .get(&name.to_ascii_lowercase())
    {
        std::ptr::write_unaligned(enabled, if flag { TRUE } else { FALSE });
        return ERROR_SUCCESS;
    }
    let ifaces = enumerate_ipv6_interfaces();
    let has_v6 = find_adapter(&ifaces, &name).is_some();
    std::ptr::write_unaligned(enabled, if has_v6 { TRUE } else { FALSE });
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6EnableDhcp(adapter_name: LPCWSTR, enable: BOOL) -> DWORD {
    if adapter_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = read_wide_z(adapter_name, DEFAULT_MAX_STR_LEN);
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .enabled_adapters
        .insert(name.to_ascii_lowercase(), enable != 0);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6AcquireParameters(adapter_name: LPCWSTR) -> DWORD {
    if adapter_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6ReleaseParameters(adapter_name: LPCWSTR) -> DWORD {
    if adapter_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6CancelOperation() -> DWORD {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6QueryLeaseInfo(
    adapter_name: LPCWSTR,
    lease_info: *mut *mut Dhcpv6LeaseInfo,
) -> DWORD {
    if adapter_name.is_null() || lease_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = read_wide_z(adapter_name, DEFAULT_MAX_STR_LEN);
    let ifaces = enumerate_ipv6_interfaces();
    let Some(iface) = find_adapter(&ifaces, &name) else {
        std::ptr::write_unaligned(lease_info, std::ptr::null_mut());
        return ERROR_FILE_NOT_FOUND;
    };
    let mem = crate::heap::alloc(std::mem::size_of::<Dhcpv6LeaseInfo>(), true) as *mut Dhcpv6LeaseInfo;
    if mem.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    std::ptr::write_unaligned(
        mem,
        Dhcpv6LeaseInfo {
            adapter_index: iface.index,
            ip_address: iface.addr,
            subnet_mask: iface.netmask,
            lease_obtained: now,
            lease_expires: now + 86400,
            t1: now + 43200,
            t2: now + 75600,
        },
    );
    std::ptr::write_unaligned(lease_info, mem);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6FreeLeaseInfo(lease_info: *mut Dhcpv6LeaseInfo) {
    if !lease_info.is_null() {
        crate::heap::free(lease_info as *mut std::ffi::c_void);
    }
}

pub unsafe extern "win64" fn Dhcpv6QueryLeaseInfoArray(
    count: *mut DWORD,
    lease_array: *mut *mut Dhcpv6LeaseInfo,
) -> DWORD {
    if count.is_null() || lease_array.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let ifaces = enumerate_ipv6_interfaces();
    if ifaces.is_empty() {
        std::ptr::write_unaligned(count, 0);
        std::ptr::write_unaligned(lease_array, std::ptr::null_mut());
        return ERROR_SUCCESS;
    }
    let bytes = ifaces.len() * std::mem::size_of::<Dhcpv6LeaseInfo>();
    let mem = crate::heap::alloc(bytes, true) as *mut Dhcpv6LeaseInfo;
    if mem.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    for (i, iface) in ifaces.iter().enumerate() {
        std::ptr::write_unaligned(
            mem.add(i),
            Dhcpv6LeaseInfo {
                adapter_index: iface.index,
                ip_address: iface.addr,
                subnet_mask: iface.netmask,
                lease_obtained: now,
                lease_expires: now + 86400,
                t1: now + 43200,
                t2: now + 75600,
            },
        );
    }
    std::ptr::write_unaligned(count, ifaces.len() as DWORD);
    std::ptr::write_unaligned(lease_array, mem);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6FreeLeaseInfoArray(
    _count: DWORD,
    lease_array: *mut Dhcpv6LeaseInfo,
) {
    if !lease_array.is_null() {
        crate::heap::free(lease_array as *mut std::ffi::c_void);
    }
}

pub unsafe extern "win64" fn Dhcpv6RequestPrefix(
    adapter_name: LPCWSTR,
    _class_id: *const Dhcpv6CapiClassId,
    prefix_lease_info: *mut Dhcpv6PrefixLeaseInformation,
    _pdw_time_to_wait: *mut DWORD,
) -> DWORD {
    if adapter_name.is_null() || prefix_lease_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn Dhcpv6RequestPrefixEx(
    adapter_name: LPCWSTR,
    _class_id: *const Dhcpv6CapiClassId,
    prefix_lease_info: *mut Dhcpv6PrefixLeaseInformation,
    _pdw_time_to_wait: *mut DWORD,
    _flags: DWORD,
) -> DWORD {
    if adapter_name.is_null() || prefix_lease_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn Dhcpv6RenewPrefix(
    adapter_name: LPCWSTR,
    _class_id: *const Dhcpv6CapiClassId,
    prefix_lease_info: *mut Dhcpv6PrefixLeaseInformation,
    _pdw_time_to_wait: *mut DWORD,
    _b_rebind: BOOL,
) -> DWORD {
    if adapter_name.is_null() || prefix_lease_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn Dhcpv6RenewPrefixEx(
    adapter_name: LPCWSTR,
    _class_id: *const Dhcpv6CapiClassId,
    prefix_lease_info: *mut Dhcpv6PrefixLeaseInformation,
    _pdw_time_to_wait: *mut DWORD,
    _b_rebind: BOOL,
    _flags: DWORD,
) -> DWORD {
    if adapter_name.is_null() || prefix_lease_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn Dhcpv6ReleasePrefix(
    adapter_name: LPCWSTR,
    _class_id: *const Dhcpv6CapiClassId,
    prefix_lease_info: *mut Dhcpv6PrefixLeaseInformation,
) -> DWORD {
    if adapter_name.is_null() || prefix_lease_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6ReleasePrefixEx(
    adapter_name: LPCWSTR,
    _class_id: *const Dhcpv6CapiClassId,
    prefix_lease_info: *mut Dhcpv6PrefixLeaseInformation,
    _flags: DWORD,
) -> DWORD {
    if adapter_name.is_null() || prefix_lease_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6EnableTracing(enable: BOOL) -> DWORD {
    TRACING_ENABLED.store(enable != 0, Ordering::Release);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6GetTraceArray(
    count: *mut DWORD,
    traces: *mut LPVOID,
) -> DWORD {
    if count.is_null() || traces.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(count, 0);
    std::ptr::write_unaligned(traces, std::ptr::null_mut());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6SetUserClass(
    adapter_name: LPCWSTR,
    class_id: *const Dhcpv6CapiClassId,
) -> DWORD {
    if adapter_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = read_wide_z(adapter_name, DEFAULT_MAX_STR_LEN).to_ascii_lowercase();
    let mut bytes = Vec::new();
    if !class_id.is_null() {
        let cid = std::ptr::read_unaligned(class_id);
        if cid.n_bytes_data > 0 && !cid.data.is_null() {
            let len = (cid.n_bytes_data as usize).min(4096);
            bytes.resize(len, 0);
            std::ptr::copy_nonoverlapping(cid.data, bytes.as_mut_ptr(), len);
        }
    }
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .user_classes
        .insert(name, bytes);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn Dhcpv6GetUserClasses(
    adapter_name: LPCWSTR,
    count: *mut DWORD,
    classes: *mut LPVOID,
) -> DWORD {
    if adapter_name.is_null() || count.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = read_wide_z(adapter_name, DEFAULT_MAX_STR_LEN).to_ascii_lowercase();
    let stored = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .user_classes
        .get(&name)
        .filter(|v| !v.is_empty())
        .cloned();
    let Some(bytes) = stored else {
        std::ptr::write_unaligned(count, 0);
        if !classes.is_null() {
            std::ptr::write_unaligned(classes, std::ptr::null_mut());
        }
        return ERROR_SUCCESS;
    };
    if classes.is_null() {
        std::ptr::write_unaligned(count, 1);
        return ERROR_MORE_DATA;
    }
    let hdr_sz = std::mem::size_of::<Dhcpv6CapiClassId>();
    let Some(total) = hdr_sz.checked_add(bytes.len()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mem = crate::heap::alloc(total, true) as *mut u8;
    if mem.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let data_ptr = mem.add(hdr_sz);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), data_ptr, bytes.len());
    let rec = Dhcpv6CapiClassId {
        flags: 0,
        data: data_ptr,
        n_bytes_data: bytes.len() as DWORD,
    };
    std::ptr::write_unaligned(mem as *mut Dhcpv6CapiClassId, rec);
    std::ptr::write_unaligned(count, 1);
    std::ptr::write_unaligned(classes, mem as LPVOID);
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn dhcpv6_init_request_params_and_leases() {
        unsafe {
            let mut ver = 0u32;
            assert_eq!(Dhcpv6CApiInitialize(&mut ver), ERROR_SUCCESS);
            assert_eq!(ver, DHCPV6_CAPI_VERSION);

            let mut param = Dhcpv6CapiParams {
                flags: 0,
                option_id: DHCPV6_OPTION_CLIENTID,
                is_vendor: FALSE,
                data: std::ptr::null_mut(),
                n_bytes_data: 0,
            };
            let arr = Dhcpv6CapiParamsArray {
                n_params: 1,
                params: &mut param,
            };
            let mut sz = 0u32;
            assert_eq!(
                Dhcpv6RequestParams(
                    FALSE,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    &arr,
                    std::ptr::null_mut(),
                    &mut sz,
                ),
                ERROR_MORE_DATA
            );
            assert_eq!(sz, 10);

            let mut buf = vec![0u8; sz as usize];
            assert_eq!(
                Dhcpv6RequestParams(
                    FALSE,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    &arr,
                    buf.as_mut_ptr(),
                    &mut sz,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(param.n_bytes_data, 10);
            assert_eq!(buf[0..4], [0x00, 0x03, 0x00, 0x01]);

            // User class & enable toggle.
            let adapter = to_wide_z("en0");
            let mut class_data = b"TestClass".to_vec();
            let cid = Dhcpv6CapiClassId {
                flags: 0,
                data: class_data.as_mut_ptr(),
                n_bytes_data: class_data.len() as DWORD,
            };
            assert_eq!(Dhcpv6SetUserClass(adapter.as_ptr(), &cid), ERROR_SUCCESS);
            let mut n_cls = 0u32;
            assert_eq!(
                Dhcpv6GetUserClasses(adapter.as_ptr(), &mut n_cls, std::ptr::null_mut()),
                ERROR_MORE_DATA
            );
            assert_eq!(n_cls, 1);
            let mut cls_ptr: LPVOID = std::ptr::null_mut();
            assert_eq!(
                Dhcpv6GetUserClasses(adapter.as_ptr(), &mut n_cls, &mut cls_ptr),
                ERROR_SUCCESS
            );
            assert_eq!(n_cls, 1);
            assert!(!cls_ptr.is_null());
            let out_cid = std::ptr::read_unaligned(cls_ptr as *const Dhcpv6CapiClassId);
            assert_eq!(out_cid.n_bytes_data, class_data.len() as DWORD);
            assert_eq!(
                std::slice::from_raw_parts(out_cid.data, out_cid.n_bytes_data as usize),
                b"TestClass"
            );
            crate::heap::free(cls_ptr);

            assert_eq!(Dhcpv6EnableDhcp(adapter.as_ptr(), TRUE), ERROR_SUCCESS);
            let mut enabled = FALSE;
            assert_eq!(Dhcpv6IsEnabled(adapter.as_ptr(), &mut enabled), ERROR_SUCCESS);
            assert_eq!(enabled, TRUE);

            // Lease array enumeration (safe even if 0 IPv6 interfaces).
            let mut n_leases = 0u32;
            let mut leases: *mut Dhcpv6LeaseInfo = std::ptr::null_mut();
            assert_eq!(Dhcpv6QueryLeaseInfoArray(&mut n_leases, &mut leases), ERROR_SUCCESS);
            Dhcpv6FreeLeaseInfoArray(n_leases, leases);

            Dhcpv6CApiCleanup();
        }
    }
}
