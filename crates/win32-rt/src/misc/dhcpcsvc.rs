// Ported from Wine 11.23 dlls/dhcpcsvc/ (LGPL-2.1-or-later)
//! `dhcpcsvc.dll`: Windows DHCP Client API backed by real POSIX interface
//! enumeration (`getifaddrs()`), Darwin `PF_ROUTE` default-gateway queries,
//! `/etc/resolv.conf` DNS/domain parsing, persistent option request tracking,
//! and Win32 event-backed configuration change notifications.

use crate::advapi32::{RegisterServiceCtrlHandlerExW, SetServiceStatus, SERVICE_STATUS};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};
use crate::strings::to_wide_z;
use crate::types::{BOOL, DWORD, FALSE, GUID, HANDLE, INFINITE, LPCWSTR, LPVOID, LPWSTR, TRUE};
use std::collections::BTreeMap;
use std::ffi::{c_void, CStr};
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, Once, OnceLock};

mod madcap;
mod retail;
mod notify115;
pub use notify115::*;
// @exports DhcpRegisterConnectionStateNotification DhcpDeRegisterConnectionStateNotification DhcpGetNotificationStatus DhcpEnumClasses DhcpHandlePnPEvent DhcpSetMSFTVendorSpecificOptions DhcpGetDhcpServicedConnctions DhcpGetDhcpServicedConnections
pub use retail::*;
// @exports DhcpOpenGlobalEvent DhcpRegisterOptions DhcpDeRegisterOptions DhcpRequestOptions
// @exports McastApiStartup McastApiCleanup McastGenUID McastEnumerateScopes McastRequestAddress McastRenewAddress McastReleaseAddress
pub use madcap::{
    IpngAddress, McastApiCleanup, McastApiStartup, McastClientUid, McastEnumerateScopes,
    McastGenUID, McastLeaseRequest, McastLeaseResponse, McastReleaseAddress, McastRenewAddress,
    McastRequestAddress, McastScopeCtx, McastScopeEntry, McastUnicodeString,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & DHCP option IDs (dhcpcsdk.h)
// ---------------------------------------------------------------------------

const ERROR_SUCCESS: DWORD = 0;
const ERROR_FILE_NOT_FOUND: DWORD = 2;
const ERROR_NOT_SUPPORTED: DWORD = 50;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_MORE_DATA: DWORD = 234;

pub const OPTION_SUBNET_MASK: DWORD = 1;
pub const OPTION_ROUTER_ADDRESS: DWORD = 3;
pub const OPTION_DOMAIN_NAME_SERVERS: DWORD = 6;
pub const OPTION_HOST_NAME: DWORD = 12;
pub const OPTION_DOMAIN_NAME: DWORD = 15;
pub const OPTION_DEFAULT_TTL: DWORD = 23;
pub const OPTION_MTU: DWORD = 26;
pub const OPTION_BROADCAST_ADDRESS: DWORD = 28;
pub const OPTION_LEASE_TIME: DWORD = 51;
pub const OPTION_RENEWAL_TIME: DWORD = 58;
pub const OPTION_REBIND_TIME: DWORD = 59;

pub const DHCPCAPI_REQUEST_PERSISTENT: DWORD = 0x01;
pub const DHCPCAPI_REQUEST_SYNCHRONOUS: DWORD = 0x02;
pub const DHCPCAPI_REQUEST_ASYNCHRONOUS: DWORD = 0x04;
pub const DHCPCAPI_REQUEST_CANCEL: DWORD = 0x08;
pub const DHCPCAPI_REQUEST_MASK: DWORD = 0x0F;

pub const DHCPCAPI_REGISTER_HANDLE_EVENT: DWORD = 0x01;

const DHCP_CAPI_VERSION: DWORD = 2;

// ---------------------------------------------------------------------------
// ABI structures (dhcpcsdk.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DhcpCapiParams {
    pub flags: DWORD,
    pub option_id: DWORD,
    pub is_vendor: BOOL,
    pub data: *mut u8,
    pub n_bytes_data: DWORD,
}

/// Note on Win64 ABI: `DHCPCAPI_PARAMS_ARRAY` is 16 bytes, so on Windows x64
/// passing it by value passes a pointer to a caller-allocated copy in one
/// argument slot. Exported functions therefore take `*const DhcpCapiParamsArray`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DhcpCapiParamsArray {
    pub n_params: DWORD,
    pub params: *mut DhcpCapiParams,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DhcpCapiClassId {
    pub flags: DWORD,
    pub data: *mut u8,
    pub n_bytes_data: DWORD,
}

// ---------------------------------------------------------------------------
// State: API init refcount, persistent requests, and change-event listeners
// ---------------------------------------------------------------------------

static INIT_REFCOUNT: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Debug)]
struct PersistentRequest {
    adapter: String,
    request_id: String,
}

#[derive(Clone, Debug)]
struct ParamChangeReg {
    adapter: Option<String>,
}

#[derive(Default)]
struct DhcpState {
    persistent: Vec<PersistentRequest>,
    registrations: BTreeMap<usize, ParamChangeReg>,
}

fn dhcp_state() -> &'static Mutex<DhcpState> {
    static STATE: OnceLock<Mutex<DhcpState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(DhcpState::default()))
}

// ---------------------------------------------------------------------------
// Host network discovery helpers (POSIX getifaddrs + Darwin PF_ROUTE + resolv.conf)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct HostAdapterInfo {
    name: String,
    index: u32,
    guid_str: String,
    is_loopback: bool,
    mtu: u16,
    ipv4_addr: Option<[u8; 4]>,
    ipv4_mask: Option<[u8; 4]>,
    ipv4_broadcast: Option<[u8; 4]>,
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

fn enumerate_host_adapters() -> Vec<HostAdapterInfo> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    let rc = unsafe { libc::getifaddrs(&mut head) };
    if rc != 0 || head.is_null() {
        return Vec::new();
    }

    let mut adapters: Vec<HostAdapterInfo> = Vec::new();
    let mut cur = head;
    while !cur.is_null() {
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() {
                let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                let flags = ifa.ifa_flags;
                let is_loopback = (flags & (libc::IFF_LOOPBACK as u32)) != 0;
                let pos = if let Some(p) = adapters.iter().position(|a| a.name == name) {
                    p
                } else {
                    let index = libc::if_nametoindex(ifa.ifa_name);
                    adapters.push(HostAdapterInfo {
                        name: name.clone(),
                        index,
                        guid_str: String::new(),
                        is_loopback,
                        mtu: if is_loopback { 16384 } else { 1500 },
                        ipv4_addr: None,
                        ipv4_mask: None,
                        ipv4_broadcast: None,
                    });
                    adapters.len() - 1
                };

                if !ifa.ifa_addr.is_null() {
                    let sa = ifa.ifa_addr as *const u8;
                    let sa_len = (*ifa.ifa_addr).sa_len as usize;
                    let family = (*ifa.ifa_addr).sa_family as i32;
                    if family == libc::AF_INET && sa_len >= 8 && adapters[pos].ipv4_addr.is_none() {
                        let mut addr = [0u8; 4];
                        std::ptr::copy_nonoverlapping(sa.add(4), addr.as_mut_ptr(), 4);
                        adapters[pos].ipv4_addr = Some(addr);

                        if !ifa.ifa_netmask.is_null() {
                            let mlen = (*ifa.ifa_netmask).sa_len as usize;
                            let avail = mlen.saturating_sub(4).min(4);
                            let mut mask = [0u8; 4];
                            if avail > 0 {
                                std::ptr::copy_nonoverlapping(
                                    (ifa.ifa_netmask as *const u8).add(4),
                                    mask.as_mut_ptr(),
                                    avail,
                                );
                            }
                            adapters[pos].ipv4_mask = Some(mask);
                            let bcast =
                                u32::from_be_bytes(addr) | !u32::from_be_bytes(mask);
                            adapters[pos].ipv4_broadcast = Some(bcast.to_be_bytes());
                        }
                        if (flags & (libc::IFF_BROADCAST as u32)) != 0
                            && !ifa.ifa_dstaddr.is_null()
                            && (*ifa.ifa_dstaddr).sa_family as i32 == libc::AF_INET
                            && (*ifa.ifa_dstaddr).sa_len as usize >= 8
                        {
                            let mut bcast = [0u8; 4];
                            std::ptr::copy_nonoverlapping(
                                (ifa.ifa_dstaddr as *const u8).add(4),
                                bcast.as_mut_ptr(),
                                4,
                            );
                            adapters[pos].ipv4_broadcast = Some(bcast);
                        }
                    }
                }
            }
            cur = ifa.ifa_next;
        }
    }
    unsafe {
        libc::freeifaddrs(head);
    }

    for (i, a) in adapters.iter_mut().enumerate() {
        if a.index == 0 {
            a.index = (i + 1) as u32;
        }
        let g = deterministic_if_guid(&a.name, a.index);
        a.guid_str = format_guid_braced(&g);
    }
    adapters
}

fn find_adapter(adapter_name: &str) -> Option<HostAdapterInfo> {
    let adapters = enumerate_host_adapters();
    let trimmed = adapter_name.trim();
    adapters.into_iter().find(|a| {
        a.name.eq_ignore_ascii_case(trimmed) || a.guid_str.eq_ignore_ascii_case(trimmed)
    })
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn query_default_ipv4_gateways(if_index: u32) -> Vec<[u8; 4]> {
    const CTL_NET: libc::c_int = 4;
    const PF_ROUTE: libc::c_int = 17;
    const AF_INET: libc::c_int = 2;
    const NET_RT_DUMP: libc::c_int = 1;
    const RT_MSGHDR_LEN: usize = 92;
    const RTM_VERSION: u8 = 5;
    const RTF_UP: i32 = 0x1;
    const RTF_GATEWAY: i32 = 0x2;
    const RTA_DST: i32 = 0x1;
    const RTA_GATEWAY: i32 = 0x2;
    const RTA_NETMASK: i32 = 0x4;

    let mut mib: [libc::c_int; 6] = [CTL_NET, PF_ROUTE, 0, AF_INET, NET_RT_DUMP, 0];
    let mut needed: libc::size_t = 0;
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            std::ptr::null_mut(),
            &mut needed,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || needed == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; needed.saturating_add(needed / 4).max(1024)];
    let mut actual = buf.len();
    let rc2 = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            buf.as_mut_ptr().cast(),
            &mut actual,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc2 != 0 {
        return Vec::new();
    }
    buf.truncate(actual);

    let mut matching = Vec::new();
    let mut fallback = Vec::new();
    let mut off = 0usize;
    while off + RT_MSGHDR_LEN <= buf.len() {
        let msglen = u16::from_ne_bytes([buf[off], buf[off + 1]]) as usize;
        if msglen < RT_MSGHDR_LEN || off + msglen > buf.len() {
            break;
        }
        let version = buf[off + 2];
        let r_if_index = u16::from_ne_bytes([buf[off + 4], buf[off + 5]]) as u32;
        let flags = i32::from_ne_bytes([buf[off + 8], buf[off + 9], buf[off + 10], buf[off + 11]]);
        let addrs = i32::from_ne_bytes([buf[off + 12], buf[off + 13], buf[off + 14], buf[off + 15]]);
        let rec_start = off;
        let rec_end = off + msglen;
        off = rec_end;

        if version != RTM_VERSION || (flags & (RTF_UP | RTF_GATEWAY)) != (RTF_UP | RTF_GATEWAY) {
            continue;
        }
        let mut p = rec_start + RT_MSGHDR_LEN;
        let mut sa: [Option<&[u8]>; 4] = [None; 4];
        for (i, slot) in sa.iter_mut().enumerate() {
            if (addrs & (1 << i)) != 0 {
                if p >= rec_end {
                    break;
                }
                let sa_len = buf[p];
                let step = if sa_len == 0 {
                    4
                } else {
                    ((sa_len as usize) + 3) & !3
                };
                let avail_end = (p + (sa_len as usize).max(1)).min(rec_end);
                *slot = Some(&buf[p..avail_end]);
                p = p.saturating_add(step);
            }
        }
        if (addrs & (RTA_DST | RTA_GATEWAY)) != (RTA_DST | RTA_GATEWAY) {
            continue;
        }
        let (Some(dst), Some(gw)) = (sa[0], sa[1]) else {
            continue;
        };
        if dst.len() < 8 || dst[1] != 2 || gw.len() < 8 || gw[1] != 2 {
            continue;
        }
        let dst_ip = [dst[4], dst[5], dst[6], dst[7]];
        if dst_ip != [0, 0, 0, 0] {
            continue;
        }
        let is_default_mask = if (addrs & RTA_NETMASK) != 0 {
            sa[2].is_none_or(|m| {
                m[0] <= 4 || m.len() <= 4 || m[4..m.len().min(8)].iter().all(|&b| b == 0)
            })
        } else {
            true
        };
        if !is_default_mask {
            continue;
        }
        let gw_ip = [gw[4], gw[5], gw[6], gw[7]];
        if r_if_index == if_index {
            if !matching.contains(&gw_ip) {
                matching.push(gw_ip);
            }
        } else if !fallback.contains(&gw_ip) {
            fallback.push(gw_ip);
        }
    }
    if !matching.is_empty() {
        matching
    } else {
        fallback
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn query_default_ipv4_gateways(_if_index: u32) -> Vec<[u8; 4]> {
    Vec::new()
}

fn parse_resolv_conf() -> (Vec<[u8; 4]>, Option<String>) {
    let mut dns_v4 = Vec::new();
    let mut domain = None;
    let Ok(contents) = std::fs::read_to_string("/etc/resolv.conf") else {
        return (dns_v4, domain);
    };
    for raw_line in contents.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else { continue };
        match key {
            "nameserver" => {
                if let Some(ip_str) = parts.next() {
                    if let Ok(ip) = ip_str.parse::<Ipv4Addr>() {
                        let octets = ip.octets();
                        if !dns_v4.contains(&octets) {
                            dns_v4.push(octets);
                        }
                    }
                }
            }
            "domain" | "search" => {
                if domain.is_none() {
                    if let Some(d) = parts.next() {
                        if !d.is_empty() {
                            domain = Some(d.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (dns_v4, domain)
}

fn current_hostname_bytes() -> Vec<u8> {
    crate::config::app_config().computer_name.into_bytes()
}

fn resolve_dhcp_option(adapter: &HostAdapterInfo, option_id: DWORD) -> Option<Vec<u8>> {
    match option_id {
        OPTION_SUBNET_MASK => adapter.ipv4_mask.map(|m| m.to_vec()),
        OPTION_ROUTER_ADDRESS => {
            if adapter.is_loopback {
                return None;
            }
            let gws = query_default_ipv4_gateways(adapter.index);
            if gws.is_empty() {
                None
            } else {
                let mut bytes = Vec::with_capacity(gws.len() * 4);
                for g in gws {
                    bytes.extend_from_slice(&g);
                }
                Some(bytes)
            }
        }
        OPTION_DOMAIN_NAME_SERVERS => {
            let (servers, _) = parse_resolv_conf();
            if servers.is_empty() {
                None
            } else {
                let mut bytes = Vec::with_capacity(servers.len() * 4);
                for s in servers {
                    bytes.extend_from_slice(&s);
                }
                Some(bytes)
            }
        }
        OPTION_HOST_NAME => Some(current_hostname_bytes()),
        OPTION_DOMAIN_NAME => {
            let (_, dom) = parse_resolv_conf();
            dom.map(|d| d.into_bytes())
        }
        OPTION_DEFAULT_TTL => Some(vec![64]),
        OPTION_MTU => Some(adapter.mtu.to_be_bytes().to_vec()),
        OPTION_BROADCAST_ADDRESS => adapter.ipv4_broadcast.map(|b| b.to_vec()),
        OPTION_LEASE_TIME => {
            if adapter.ipv4_addr.is_some() && !adapter.is_loopback {
                Some(86_400u32.to_be_bytes().to_vec())
            } else {
                None
            }
        }
        OPTION_RENEWAL_TIME => {
            if adapter.ipv4_addr.is_some() && !adapter.is_loopback {
                Some(43_200u32.to_be_bytes().to_vec())
            } else {
                None
            }
        }
        OPTION_REBIND_TIME => {
            if adapter.ipv4_addr.is_some() && !adapter.is_loopback {
                Some(75_600u32.to_be_bytes().to_vec())
            } else {
                None
            }
        }
        _ => None,
    }
}

unsafe fn read_wide_opt(p: LPCWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    notify115::read_wide_checked(p).ok()
}

// ---------------------------------------------------------------------------
// Exported DHCP Client Service APIs (dhcpcsvc.spec / dhcpcsdk.h)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DhcpCApiInitialize(version: *mut DWORD) -> DWORD {
    if version.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(version, DHCP_CAPI_VERSION);
    INIT_REFCOUNT.fetch_add(1, Ordering::Relaxed);
    ERROR_SUCCESS
}

pub extern "win64" fn DhcpCApiCleanup() {
    let _ = INIT_REFCOUNT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
        Some(v.saturating_sub(1))
    });
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn DhcpRequestParams(
    flags: DWORD,
    reserved: LPVOID,
    adapter_name: LPCWSTR,
    class_id: *const DhcpCapiClassId,
    _send_params: *const DhcpCapiParamsArray,
    recv_params: *const DhcpCapiParamsArray,
    buffer: *mut u8,
    p_size: *mut DWORD,
    request_id_str: LPCWSTR,
) -> DWORD {
    use crate::kernel32::memory::guest_io_accessible;
    if !reserved.is_null() || !guest_io_accessible(p_size as usize, 4, true) {
        return ERROR_INVALID_PARAMETER;
    }
    if (flags & !DHCPCAPI_REQUEST_MASK) != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let persistent = (flags & DHCPCAPI_REQUEST_PERSISTENT) != 0;
    let req_id = if request_id_str.is_null() {
        None
    } else {
        let Ok(name) = notify115::read_wide_checked(request_id_str) else {
            return ERROR_INVALID_PARAMETER;
        };
        if name.len() > 4096 {
            return ERROR_INVALID_PARAMETER;
        }
        (!name.is_empty()).then_some(name)
    };
    if persistent && req_id.is_none() {
        return ERROR_INVALID_PARAMETER;
    }

    let Ok(adapter_str) = notify115::read_wide_checked(adapter_name) else {
        return ERROR_INVALID_PARAMETER;
    };
    if adapter_str.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(adapter) = find_adapter(&adapter_str) else {
        return ERROR_FILE_NOT_FOUND;
    };

    let recv = if recv_params.is_null() {
        DhcpCapiParamsArray {
            n_params: 0,
            params: std::ptr::null_mut(),
        }
    } else {
        match notify115::read_struct_checked(recv_params) {
            Ok(params) => params,
            Err(rc) => return rc,
        }
    };
    let count = recv.n_params as usize;
    if count > 256 || (count != 0 && !guest_io_accessible(
        recv.params as usize, count * std::mem::size_of::<DhcpCapiParams>(), true,
    )) {
        return ERROR_INVALID_PARAMETER;
    }
    let class = match notify115::read_class_id(class_id) {
        Ok(value) => value,
        Err(rc) => return rc,
    };
    let (effective_class, options) =
        notify115::collect_effective_adapter_options(&adapter_str, &adapter, class.as_deref());
    let mut resolved: Vec<Option<Vec<u8>>> = Vec::with_capacity(count);
    let mut total_needed: usize = 0;

    for i in 0..count {
        let param = std::ptr::read_unaligned(recv.params.add(i));
        let vendor = param.is_vendor != FALSE;
        let data = if !vendor && param.option_id == 77 && !effective_class.is_empty() {
            Some(effective_class.clone())
        } else if let Some((_, _, bytes)) = options.iter().find(|(id, v, _)| *id == param.option_id && *v == vendor) {
            Some(bytes.clone())
        } else if vendor {
            None
        } else {
            resolve_dhcp_option(&adapter, param.option_id)
        };
        if let Some(ref bytes) = data {
            total_needed = total_needed.saturating_add(bytes.len());
        }
        resolved.push(data);
    }

    let avail = std::ptr::read_unaligned(p_size) as usize;
    if total_needed > avail || (total_needed > 0 && buffer.is_null()) {
        std::ptr::write_unaligned(p_size, total_needed as DWORD);
        return ERROR_MORE_DATA;
    }

    if total_needed != 0 && !guest_io_accessible(buffer as usize, total_needed, true) {
        return ERROR_INVALID_PARAMETER;
    }
    // All three outputs are live on return. Writing a payload into the
    // descriptor array would overwrite the next element before publication.
    let outputs = [
        (buffer as usize, total_needed),
        (recv.params as usize, count * std::mem::size_of::<DhcpCapiParams>()),
        (p_size as usize, 4),
    ];
    for (i, &(start, len)) in outputs.iter().enumerate() {
        if len != 0 && outputs[..i].iter().any(|&(prev, size)| {
            size != 0 && start < prev.saturating_add(size) && prev < start.saturating_add(len)
        }) {
            return ERROR_INVALID_PARAMETER;
        }
    }
    if let Some(id) = req_id.filter(|_| persistent) {
        let mut state = dhcp_state().lock().unwrap_or_else(|e| e.into_inner());
        if !state.persistent.iter().any(|r| {
            r.request_id.eq_ignore_ascii_case(&id) && r.adapter.eq_ignore_ascii_case(&adapter.name)
        }) {
            if state.persistent.len() >= 4096 {
                return crate::types::err::ERROR_NOT_ENOUGH_MEMORY;
            }
            state.persistent.push(PersistentRequest { adapter: adapter.name, request_id: id });
        }
    }
    let mut off = 0usize;
    for (i, item) in resolved.into_iter().enumerate() {
        let mut param = std::ptr::read_unaligned(recv.params.add(i));
        if let Some(bytes) = item {
            if !bytes.is_empty() && !buffer.is_null() {
                let dst = buffer.add(off);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
                param.data = dst;
                param.n_bytes_data = bytes.len() as DWORD;
                off += bytes.len();
            } else {
                param.data = std::ptr::null_mut();
                param.n_bytes_data = 0;
            }
        } else {
            param.data = std::ptr::null_mut();
            param.n_bytes_data = 0;
        }
        std::ptr::write_unaligned(recv.params.add(i), param);
    }

    std::ptr::write_unaligned(p_size, off as DWORD);

    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn DhcpRequestCachedParams(
    flags: DWORD,
    reserved: LPVOID,
    adapter_name: LPCWSTR,
    class_id: *const DhcpCapiClassId,
    send_params: *const DhcpCapiParamsArray,
    recv_params: *const DhcpCapiParamsArray,
    buffer: *mut u8,
    p_size: *mut DWORD,
    request_id_str: LPCWSTR,
) -> DWORD {
    DhcpRequestParams(
        flags,
        reserved,
        adapter_name,
        class_id,
        send_params,
        recv_params,
        buffer,
        p_size,
        request_id_str,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn DhcpPersistentRequestParams(
    flags: DWORD,
    reserved: LPVOID,
    adapter_name: LPCWSTR,
    class_id: *const DhcpCapiClassId,
    send_params: *const DhcpCapiParamsArray,
    recv_params: *const DhcpCapiParamsArray,
    buffer: *mut u8,
    p_size: *mut DWORD,
    request_id_str: LPCWSTR,
) -> DWORD {
    DhcpRequestParams(
        flags | DHCPCAPI_REQUEST_PERSISTENT,
        reserved,
        adapter_name,
        class_id,
        send_params,
        recv_params,
        buffer,
        p_size,
        request_id_str,
    )
}

pub unsafe extern "win64" fn DhcpUndoRequestParams(
    flags: DWORD,
    reserved: LPVOID,
    adapter_name: LPCWSTR,
    request_id_str: LPCWSTR,
) -> DWORD {
    if flags != 0 || !reserved.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(req_id) = read_wide_opt(request_id_str).filter(|s| !s.is_empty()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let adapter_filter = match read_wide_opt(adapter_name) {
        None if !adapter_name.is_null() => return ERROR_INVALID_PARAMETER,
        Some(s) if !s.is_empty() => Some(find_adapter(&s).map(|a| a.name).unwrap_or(s)),
        _ => None,
    };

    let mut state = dhcp_state().lock().unwrap();
    state.persistent.retain(|r| {
        let id_match = r.request_id.eq_ignore_ascii_case(&req_id);
        let adapter_match = match &adapter_filter {
            Some(a) => r.adapter.eq_ignore_ascii_case(a),
            None => true,
        };
        !(id_match && adapter_match)
    });
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DhcpDelPersistentRequestParams(
    adapter_name: LPCWSTR,
    request_id_str: LPCWSTR,
) -> DWORD {
    DhcpUndoRequestParams(0, std::ptr::null_mut(), adapter_name, request_id_str)
}

pub unsafe extern "win64" fn DhcpRegisterParamChange(
    flags: DWORD,
    reserved: LPVOID,
    adapter_name: LPCWSTR,
    _class_id: *const DhcpCapiClassId,
    params: *const DhcpCapiParamsArray,
    handle: *mut HANDLE,
) -> DWORD {
    if flags != DHCPCAPI_REGISTER_HANDLE_EVENT || !reserved.is_null()
        || !crate::kernel32::memory::guest_io_accessible(handle as usize, size_of::<HANDLE>(), true)
    {
        return ERROR_INVALID_PARAMETER;
    }

    if !params.is_null() {
        let Ok(arr) = notify115::read_struct_checked(params) else {
            return ERROR_INVALID_PARAMETER;
        };
        if arr.n_params > 256 || (arr.n_params != 0 && !crate::kernel32::memory::guest_io_accessible(
            arr.params as usize, arr.n_params as usize * size_of::<DhcpCapiParams>(), false,
        )) {
            return ERROR_INVALID_PARAMETER;
        }
    }

    let adapter = match read_wide_opt(adapter_name) {
        None if !adapter_name.is_null() => return ERROR_INVALID_PARAMETER,
        Some(s) if !s.is_empty() => match find_adapter(&s) {
            Some(adapter) => Some(adapter.name),
            None => return ERROR_FILE_NOT_FOUND,
        },
        _ => None,
    };

    let ev = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
    if ev.is_null() {
        return ERROR_NOT_SUPPORTED;
    }

    let mut state = dhcp_state().lock().unwrap_or_else(|e| e.into_inner());
    if !state.has_registration_capacity() {
        drop(state);
        CloseHandle(ev);
        return crate::types::err::ERROR_NOT_ENOUGH_MEMORY;
    }
    state.registrations.insert(ev as usize, ParamChangeReg { adapter });
    std::ptr::write_unaligned(handle, ev);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DhcpDeRegisterParamChange(
    flags: DWORD,
    reserved: LPVOID,
    event: HANDLE,
) -> DWORD {
    if flags != 0 || !reserved.is_null() || event.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut state = dhcp_state().lock().unwrap_or_else(|e| e.into_inner());
    if !state.registrations.contains_key(&(event as usize)) {
        return ERROR_INVALID_PARAMETER;
    }
    if !crate::handles::close(event) {
        return ERROR_INVALID_PARAMETER;
    }
    state.registrations.remove(&(event as usize));
    ERROR_SUCCESS
}

impl DhcpState {
    fn has_registration_capacity(&mut self) -> bool {
        if self.registrations.len() >= 4096 {
            // Handle numbers are monotonic. Discard events that a guest
            // closed without withdrawing its subscription.
            self.registrations.retain(|&h, _| crate::handles::get(h as HANDLE).is_some());
        }
        self.registrations.len() < 4096
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn DhcpNotifyConfigChange(
    _server_name: LPCWSTR,
    adapter_name: LPCWSTR,
    _is_new_ip_address: BOOL,
    _ip_index: DWORD,
    _ip_address: DWORD,
    _subnet_mask: DWORD,
    _dhcp_service_enabled: i32,
) -> DWORD {
    let Some(adapter_str) = notify115::read_wide_checked(adapter_name).ok().filter(|s| !s.is_empty()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let adapter = find_adapter(&adapter_str);
    let canonical_adapter = adapter.as_ref().map_or(&adapter_str, |a| &a.name);

    let to_signal: Vec<_> = {
        let state = dhcp_state().lock().unwrap();
        state
            .registrations
            .iter()
            .filter_map(|(&h, reg)| {
                let matches = match &reg.adapter {
                    None => true,
                    Some(a) => a.eq_ignore_ascii_case(canonical_adapter),
                };
                if !matches { return None; }
                crate::handles::get_as::<crate::handles::Event>(h as HANDLE)
            })
            .collect()
    };
    for event in to_signal {
        event.set();
    }
    if adapter.is_some() {
        notify115::post_connection_state_event(DHCP_NOTIFICATION_TYPE_LEASE_CHANGED, canonical_adapter);
    }
    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn DhcpNotifyConfigChangeEx(
    server_name: LPCWSTR,
    adapter_name: LPCWSTR,
    is_new_ip_address: BOOL,
    ip_index: DWORD,
    ip_address: DWORD,
    subnet_mask: DWORD,
    dhcp_service_enabled: i32,
    _flags: DWORD,
) -> DWORD {
    DhcpNotifyConfigChange(
        server_name,
        adapter_name,
        is_new_ip_address,
        ip_index,
        ip_address,
        subnet_mask,
        dhcp_service_enabled,
    )
}

pub unsafe extern "win64" fn DhcpFreeMem(ptr: LPVOID) {
    if !ptr.is_null() {
        crate::heap::free(ptr);
    }
}

pub extern "win64" fn DhcpRemoveDNSRegistration() -> DWORD {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DhcpFallbackRefreshParams(adapter_name: LPCWSTR) -> DWORD {
    if read_wide_opt(adapter_name).is_none_or(|s| s.is_empty()) {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DhcpStaticRefreshParams(adapter_name: LPCWSTR) -> DWORD {
    if read_wide_opt(adapter_name).is_none_or(|s| s.is_empty()) {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_SUCCESS
}

pub extern "win64" fn DhcpRenewIpAddressLease(
    _adapter_index: DWORD,
    _lease_info: LPVOID,
    _server_info: LPVOID,
    _reserved: LPVOID,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub extern "win64" fn DhcpReleaseIpAddressLease(
    _adapter_index: DWORD,
    _lease_info: LPVOID,
    _server_info: LPVOID,
    _reserved: LPVOID,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

// ---------------------------------------------------------------------------
// Guest SCM ServiceMain (`Dhcp` service entry point, winsvc.h)
// ---------------------------------------------------------------------------

const SERVICE_WIN32_SHARE_PROCESS: DWORD = 0x0000_0020;
const SERVICE_STOPPED: DWORD = 0x0000_0001;
const SERVICE_STOP_PENDING: DWORD = 0x0000_0003;
const SERVICE_RUNNING: DWORD = 0x0000_0004;
const SERVICE_ACCEPT_STOP: DWORD = 0x0000_0001;
const SERVICE_ACCEPT_SHUTDOWN: DWORD = 0x0000_0004;
const SERVICE_CONTROL_STOP: DWORD = 0x0000_0001;
const SERVICE_CONTROL_INTERROGATE: DWORD = 0x0000_0004;
const SERVICE_CONTROL_SHUTDOWN: DWORD = 0x0000_0005;
const ERROR_CALL_NOT_IMPLEMENTED: DWORD = 120;

static NEXT_SVC_TOKEN: AtomicUsize = AtomicUsize::new(1);

fn svc_instances() -> &'static Mutex<BTreeMap<usize, (usize, usize)>> {
    static MAP: OnceLock<Mutex<BTreeMap<usize, (usize, usize)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

unsafe fn set_dhcp_svc_status(svc_handle: HANDLE, state: DWORD) {
    if svc_handle.is_null() {
        return;
    }
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_SHARE_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: ERROR_SUCCESS,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
    };
    SetServiceStatus(svc_handle, &status);
}

unsafe extern "win64" fn dhcp_service_handler(
    control: DWORD,
    _event_type: DWORD,
    _event_data: *mut c_void,
    context: *mut c_void,
) -> DWORD {
    let token = context as usize;
    let entry = {
        let map = svc_instances().lock().unwrap_or_else(|e| e.into_inner());
        map.get(&token).copied()
    };
    let Some((svc_raw, ev_raw)) = entry else {
        return ERROR_SUCCESS;
    };
    let svc_handle = svc_raw as HANDLE;
    let done_event = ev_raw as HANDLE;
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            set_dhcp_svc_status(svc_handle, SERVICE_STOP_PENDING);
            if !done_event.is_null() {
                SetEvent(done_event);
            }
            ERROR_SUCCESS
        }
        SERVICE_CONTROL_INTERROGATE => {
            set_dhcp_svc_status(svc_handle, SERVICE_RUNNING);
            ERROR_SUCCESS
        }
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

fn ensure_dhcp_service_handler_registered() {
    static REG: Once = Once::new();
    REG.call_once(|| {
        let va = dhcp_service_handler as *const () as usize;
        crate::register_native_va(va as u64, va);
    });
}

unsafe fn read_service_name_from_argv(argc: DWORD, argv: *mut LPWSTR) -> String {
    if argc == 0
        || argv.is_null()
        || inaccessible(argv as usize, std::mem::size_of::<LPWSTR>(), false).is_some()
    {
        return "Dhcp".to_string();
    }
    let first = argv.read_unaligned();
    if first.is_null() {
        return "Dhcp".to_string();
    }
    let mut units = Vec::new();
    for i in 0..256usize {
        let ptr = first.add(i);
        if inaccessible(ptr as usize, 2, false).is_some() {
            return "Dhcp".to_string();
        }
        let u = ptr.read_unaligned();
        if u == 0 {
            break;
        }
        units.push(u);
    }
    if units.is_empty() {
        return "Dhcp".to_string();
    }
    String::from_utf16(&units)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Dhcp".to_string())
}

pub unsafe extern "win64" fn ServiceMain(argc: DWORD, argv: *mut LPWSTR) {
    ensure_dhcp_service_handler_registered();

    let done_event = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
    if done_event.is_null() {
        return;
    }

    let svc_name = read_service_name_from_argv(argc, argv);
    let svc_name_w = to_wide_z(&svc_name);
    let token = NEXT_SVC_TOKEN.fetch_add(1, Ordering::Relaxed).max(1);
    let svc_handle = RegisterServiceCtrlHandlerExW(
        svc_name_w.as_ptr(),
        dhcp_service_handler as *const c_void,
        token as *mut c_void,
    );
    if svc_handle.is_null() {
        CloseHandle(done_event);
        return;
    }

    {
        let mut map = svc_instances().lock().unwrap_or_else(|e| e.into_inner());
        map.insert(token, (svc_handle as usize, done_event as usize));
    }

    set_dhcp_svc_status(svc_handle, SERVICE_RUNNING);
    WaitForSingleObject(done_event, INFINITE);

    {
        let mut map = svc_instances().lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&token);
    }

    CloseHandle(done_event);
    set_dhcp_svc_status(svc_handle, SERVICE_STOPPED);
}

// ---------------------------------------------------------------------------
// Unit tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[test]
    fn dhcp_struct_layouts_match_win64() {
        assert_eq!(size_of::<DhcpCapiParams>(), 32);
        assert_eq!(size_of::<DhcpCapiParamsArray>(), 16);
        assert_eq!(size_of::<DhcpCapiClassId>(), 24);
    }

    #[test]
    fn init_cleanup_and_request_real_adapter_params() {
        unsafe {
            assert_eq!(DhcpCApiInitialize(std::ptr::null_mut()), ERROR_INVALID_PARAMETER);

            let mut ver: DWORD = 0;
            assert_eq!(DhcpCApiInitialize(&mut ver), ERROR_SUCCESS);
            assert_eq!(ver, 2);

            let adapters = enumerate_host_adapters();
            let adapter = adapters
                .iter()
                .find(|a| a.ipv4_addr.is_some())
                .expect("expected at least one IPv4 interface on host");
            let adapter_w = to_wide(&adapter.name);

            let mut recv_items = [
                DhcpCapiParams {
                    flags: 0,
                    option_id: OPTION_SUBNET_MASK,
                    is_vendor: FALSE,
                    data: std::ptr::null_mut(),
                    n_bytes_data: 0,
                },
                DhcpCapiParams {
                    flags: 0,
                    option_id: OPTION_HOST_NAME,
                    is_vendor: FALSE,
                    data: std::ptr::null_mut(),
                    n_bytes_data: 0,
                },
                DhcpCapiParams {
                    flags: 0,
                    option_id: OPTION_MTU,
                    is_vendor: FALSE,
                    data: std::ptr::null_mut(),
                    n_bytes_data: 0,
                },
            ];
            let send_arr = DhcpCapiParamsArray {
                n_params: 0,
                params: std::ptr::null_mut(),
            };
            let recv_arr = DhcpCapiParamsArray {
                n_params: recv_items.len() as DWORD,
                params: recv_items.as_mut_ptr(),
            };

            // Size probe -> ERROR_MORE_DATA with exact required size
            let mut size: DWORD = 0;
            assert_eq!(
                DhcpRequestParams(
                    DHCPCAPI_REQUEST_SYNCHRONOUS,
                    std::ptr::null_mut(),
                    adapter_w.as_ptr(),
                    std::ptr::null(),
                    &send_arr,
                    &recv_arr,
                    std::ptr::null_mut(),
                    &mut size,
                    std::ptr::null(),
                ),
                ERROR_MORE_DATA
            );
            assert!(size >= 6);

            let mut buf = vec![0u8; size as usize];
            let req_id_w = to_wide("unit-test-req");
            assert_eq!(
                DhcpRequestParams(
                    DHCPCAPI_REQUEST_SYNCHRONOUS | DHCPCAPI_REQUEST_PERSISTENT,
                    std::ptr::null_mut(),
                    adapter_w.as_ptr(),
                    std::ptr::null(),
                    &send_arr,
                    &recv_arr,
                    buf.as_mut_ptr(),
                    &mut size,
                    req_id_w.as_ptr(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(recv_items[0].n_bytes_data, 4);
            assert!(!recv_items[0].data.is_null());
            assert!(recv_items[1].n_bytes_data > 0);
            assert_eq!(recv_items[2].n_bytes_data, 2);

            // Persistent request recorded, then undone via DhcpUndoRequestParams
            assert!(
                dhcp_state()
                    .lock()
                    .unwrap()
                    .persistent
                    .iter()
                    .any(|r| r.request_id == "unit-test-req")
            );
            assert_eq!(
                DhcpUndoRequestParams(0, std::ptr::null_mut(), adapter_w.as_ptr(), req_id_w.as_ptr()),
                ERROR_SUCCESS
            );
            assert!(
                !dhcp_state()
                    .lock()
                    .unwrap()
                    .persistent
                    .iter()
                    .any(|r| r.request_id == "unit-test-req")
            );

            // Unknown adapter returns ERROR_FILE_NOT_FOUND
            let bad_w = to_wide("nonexistent_if99");
            assert_eq!(
                DhcpRequestParams(
                    DHCPCAPI_REQUEST_SYNCHRONOUS,
                    std::ptr::null_mut(),
                    bad_w.as_ptr(),
                    std::ptr::null(),
                    &send_arr,
                    &recv_arr,
                    buf.as_mut_ptr(),
                    &mut size,
                    std::ptr::null(),
                ),
                ERROR_FILE_NOT_FOUND
            );

            DhcpCApiCleanup();
        }
    }

    #[test]
    fn register_notify_and_deregister_param_change() {
        unsafe {
            let adapters = enumerate_host_adapters();
            let adapter_name = adapters
                .first()
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "lo0".to_string());
            let adapter_w = to_wide(&adapter_name);

            let mut param = DhcpCapiParams {
                flags: 0,
                option_id: OPTION_DOMAIN_NAME_SERVERS,
                is_vendor: FALSE,
                data: std::ptr::null_mut(),
                n_bytes_data: 0,
            };
            let arr = DhcpCapiParamsArray {
                n_params: 1,
                params: &mut param,
            };

            // Invalid flags rejected
            let mut ev: HANDLE = std::ptr::null_mut();
            assert_eq!(
                DhcpRegisterParamChange(
                    0,
                    std::ptr::null_mut(),
                    adapter_w.as_ptr(),
                    std::ptr::null(),
                    &arr,
                    &mut ev,
                ),
                ERROR_INVALID_PARAMETER
            );

            // Register event
            assert_eq!(
                DhcpRegisterParamChange(
                    DHCPCAPI_REGISTER_HANDLE_EVENT,
                    std::ptr::null_mut(),
                    adapter_w.as_ptr(),
                    std::ptr::null(),
                    &arr,
                    &mut ev,
                ),
                ERROR_SUCCESS
            );
            assert!(!ev.is_null());

            // Initially unsignaled (WAIT_TIMEOUT = 258)
            assert_eq!(WaitForSingleObject(ev, 0), 258);

            // DhcpNotifyConfigChange signals the registered event!
            assert_eq!(
                DhcpNotifyConfigChange(
                    std::ptr::null(),
                    adapter_w.as_ptr(),
                    FALSE,
                    0,
                    0,
                    0,
                    1,
                ),
                ERROR_SUCCESS
            );
            // WAIT_OBJECT_0 = 0
            assert_eq!(WaitForSingleObject(ev, 0), 0);

            // Deregister closes and removes registration
            assert_eq!(
                DhcpDeRegisterParamChange(0, std::ptr::null_mut(), ev),
                ERROR_SUCCESS
            );
            assert_eq!(
                DhcpDeRegisterParamChange(0, std::ptr::null_mut(), ev),
                ERROR_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn service_main_lifecycle_start_and_stop() {
        assert!(
            crate::lookup("dhcpcsvc.dll", "ServiceMain").is_some(),
            "missing dhcpcsvc.dll!ServiceMain"
        );
        unsafe {
            let worker = std::thread::spawn(|| {
                ServiceMain(0, std::ptr::null_mut());
            });

            let scm =
                crate::advapi32::OpenSCManagerW(std::ptr::null(), std::ptr::null(), 0xF003F);
            assert!(!scm.is_null());
            let name = to_wide("Dhcp");

            let mut running = false;
            let mut svc: HANDLE = std::ptr::null_mut();
            for _ in 0..200 {
                if svc.is_null() {
                    svc = crate::advapi32::OpenServiceW(scm, name.as_ptr(), 0xF01FF);
                }
                if !svc.is_null() {
                    let mut st: SERVICE_STATUS = std::mem::zeroed();
                    if crate::advapi32::QueryServiceStatus(svc, &mut st) != FALSE
                        && st.dwCurrentState == SERVICE_RUNNING
                    {
                        running = true;
                        break;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(running, "dhcpcsvc ServiceMain did not reach SERVICE_RUNNING");

            let mut ctrl_st: SERVICE_STATUS = std::mem::zeroed();
            assert_eq!(
                crate::advapi32::ControlService(svc, SERVICE_CONTROL_INTERROGATE, &mut ctrl_st),
                TRUE
            );
            assert_eq!(ctrl_st.dwCurrentState, SERVICE_RUNNING);

            assert_eq!(
                crate::advapi32::ControlService(svc, SERVICE_CONTROL_STOP, &mut ctrl_st),
                TRUE
            );

            worker.join().expect("ServiceMain thread exited cleanly");

            let mut final_st: SERVICE_STATUS = std::mem::zeroed();
            assert_eq!(crate::advapi32::QueryServiceStatus(svc, &mut final_st), TRUE);
            assert_eq!(final_st.dwCurrentState, SERVICE_STOPPED);

            crate::advapi32::CloseServiceHandle(svc);
            crate::advapi32::CloseServiceHandle(scm);
        }
    }
}
