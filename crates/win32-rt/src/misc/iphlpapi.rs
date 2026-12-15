//! iphlpapi.dll: IP Helper API backed by POSIX `getifaddrs()` network interface enumeration.
//!
//! Interface conversions, ICMP parsing and table layout adapted from Wine 12.0-rc2,
//! dlls/iphlpapi/iphlpapi_main.c, dlls/iphlpapi/tests/iphlpapi.c and include/ipexport.h.
//! Copyright (C) 2003, 2006 Juan Lang, 2021 Huw Davies and 1999 Francois Gouget.
//! These portions are licensed under LGPL-2.1-or-later.

use crate::kernel32::memory::read_terminated_bytes;
use crate::strings::{write_ansi_z, write_wide_z};
use crate::types::*;
use std::ffi::c_void;

use super::nsi::{
    interfaces::{try_enumerate_host_interfaces, try_enumerate_interface_stats, HostInterface},
    IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IF_TYPE_OTHER, IF_TYPE_PPP, IF_TYPE_SOFTWARE_LOOPBACK,
};

mod adapters;
pub(super) mod admin;
mod changes;
mod echo;
mod estats;
mod icmp;
mod igmp655;
pub use igmp655::GetIgmpList;
// @exports GetIgmpList
mod netio;
mod params;
mod pf;
mod pf207;
pub(super) mod proxy655;
pub use proxy655::SetProxyArpEntryToStack;
// @exports SetProxyArpEntryToStack
mod retail;
mod stack75;
mod set94;
pub use set94::*;
// @exports SetIfEntryToStack SetIpForwardEntryToStack SetIpNetEntryToStack
// @exports SetIpRouteEntryToStack SetIpStatsToStack SetTcpEntryToStack
// @exports SetBlockRoutes SetIpMultihopRouteEntryToStack SetRouteWithRef
pub use stack75::*;
// @exports AllocateAndGetArpEntTableFromStack FlushIpNetTableFromStack GetBestInterfaceFromStack
// @exports GetBestRouteFromStack GetIcmpStatsFromStack GetIfEntryFromStack GetIfTableFromStack
// @exports GetIpAddrTableFromStack GetIpForwardTableFromStack GetIpNetTableFromStack
// @exports GetIpStatsFromStack GetTcpStatsFromStack GetTcpTableFromStack GetUdpStatsFromStack
// @exports GetUdpTableFromStack IsLocalAddress NhpGetInterfaceIndexFromStack
pub use retail::*;
// @exports InternalGetIfTable InternalGetIpAddrTable InternalGetIpForwardTable
// @exports InternalGetIpNetTable InternalGetTcpTable InternalGetUdpTable
mod stats;
pub(super) mod tables;
mod transport;

// @exports GetPerTcpConnectionEStats GetPerTcp6ConnectionEStats SetPerTcpConnectionEStats SetPerTcp6ConnectionEStats SetTcpEntry InternalSetTcpEntry
pub use estats::{
    GetPerTcp6ConnectionEStats, GetPerTcpConnectionEStats, InternalSetTcpEntry,
    SetPerTcp6ConnectionEStats, SetPerTcpConnectionEStats, SetTcpEntry,
};

// @exports CreateIpForwardEntry SetIpForwardEntry DeleteIpForwardEntry
// @exports InternalCreateIpForwardEntry InternalSetIpForwardEntry InternalDeleteIpForwardEntry
// @exports CreateIpNetEntry SetIpNetEntry DeleteIpNetEntry FlushIpNetTable SendARP
// @exports InternalCreateIpNetEntry InternalSetIpNetEntry InternalDeleteIpNetEntry
pub use tables::{
    CreateIpForwardEntry, CreateIpNetEntry, DeleteIpForwardEntry, DeleteIpNetEntry,
    FlushIpNetTable, InternalCreateIpForwardEntry, InternalCreateIpNetEntry,
    InternalDeleteIpForwardEntry, InternalDeleteIpNetEntry, InternalSetIpForwardEntry,
    InternalSetIpNetEntry, SendARP, SetIpForwardEntry, SetIpNetEntry,
};

// @exports IcmpSendEcho IcmpSendEcho2 IcmpSendEcho2Ex Icmp6SendEcho2 GetRTTAndHopCount
pub use echo::{GetRTTAndHopCount, Icmp6SendEcho2, IcmpSendEcho, IcmpSendEcho2, IcmpSendEcho2Ex};
// @exports do_echo_rep do_echo_req register_icmp
pub use icmp::{do_echo_rep, do_echo_req, register_icmp};
// @exports AddIPAddress DeleteIPAddress SetIfEntry InternalSetIfEntry SetCurrentThreadCompartmentId SetIpTTL SetIpStatistics SetIpStatisticsEx InternalSetIpStats SetAdapterIpAddress
// @exports GetUniDirectionalAdapterInfo IpRenewAddress IpReleaseAddress EnableRouter UnenableRouter
// @exports CreateProxyArpEntry DeleteProxyArpEntry
pub use admin::{
    AddIPAddress, CreateProxyArpEntry, DeleteIPAddress, DeleteProxyArpEntry, EnableRouter,
    GetUniDirectionalAdapterInfo, InternalSetIfEntry, InternalSetIpStats, IpReleaseAddress,
    IpRenewAddress, SetAdapterIpAddress, SetCurrentThreadCompartmentId, SetIfEntry,
    SetIpStatistics, SetIpStatisticsEx, SetIpTTL, UnenableRouter,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "_PfAddFiltersToInterface@24",
        ptr: crate::Ptr(pf207::PfAddFiltersToInterface as *const ()),
    },
    crate::Export {
        name: "_PfAddGlobalFilterToInterface@8",
        ptr: crate::Ptr(pf207::PfAddGlobalFilterToInterface as *const ()),
    },
    crate::Export {
        name: "_PfDeleteLog@0",
        ptr: crate::Ptr(pf207::PfDeleteLog as *const ()),
    },
    crate::Export {
        name: "_PfGetInterfaceStatistics@16",
        ptr: crate::Ptr(pf207::PfGetInterfaceStatistics as *const ()),
    },
    crate::Export {
        name: "_PfMakeLog@4",
        ptr: crate::Ptr(pf207::PfMakeLog as *const ()),
    },
    crate::Export {
        name: "_PfRebindFilters@8",
        ptr: crate::Ptr(pf207::PfRebindFilters as *const ()),
    },
    crate::Export {
        name: "_PfRemoveFilterHandles@12",
        ptr: crate::Ptr(pf207::PfRemoveFilterHandles as *const ()),
    },
    crate::Export {
        name: "_PfRemoveFiltersFromInterface@20",
        ptr: crate::Ptr(pf207::PfRemoveFiltersFromInterface as *const ()),
    },
    crate::Export {
        name: "_PfRemoveGlobalFilterFromInterface@8",
        ptr: crate::Ptr(pf207::PfRemoveGlobalFilterFromInterface as *const ()),
    },
    crate::Export {
        name: "_PfSetLogBuffer@28",
        ptr: crate::Ptr(pf207::PfSetLogBuffer as *const ()),
    },
    crate::Export {
        name: "_PfTestPacket@20",
        ptr: crate::Ptr(pf207::PfTestPacket as *const ()),
    },
    crate::Export {
        name: "_PfBindInterfaceToIPAddress@12",
        ptr: crate::Ptr(pf::PfBindInterfaceToIPAddress as *const ()),
    },
    crate::Export {
        name: "_PfBindInterfaceToIndex@16",
        ptr: crate::Ptr(pf::PfBindInterfaceToIndex as *const ()),
    },
    crate::Export {
        name: "_PfCreateInterface@24",
        ptr: crate::Ptr(pf::PfCreateInterface as *const ()),
    },
    crate::Export {
        name: "_PfDeleteInterface@4",
        ptr: crate::Ptr(pf::PfDeleteInterface as *const ()),
    },
    crate::Export {
        name: "_PfUnBindInterface@4",
        ptr: crate::Ptr(pf::PfUnBindInterface as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

const ERROR_SUCCESS: u32 = 0;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_DATA: u32 = 232;

// Windows address families
const WIN_AF_UNSPEC: u16 = 0;
const WIN_AF_INET: u16 = 2;
const WIN_AF_INET6: u16 = 23;

// IF_OPER_STATUS (GetAdaptersAddresses)
const IF_OPER_STATUS_UP: u32 = 1;
const IF_OPER_STATUS_DOWN: u32 = 2;

// INTERNAL_IF_OPER_STATUS (MIB_IFROW.dwOperStatus)
const MIB_IF_OPER_STATUS_NON_OPERATIONAL: u32 = 0;
const MIB_IF_OPER_STATUS_OPERATIONAL: u32 = 5;

// GetAdaptersAddresses flags
const GAA_FLAG_SKIP_UNICAST: u32 = 0x0001;
const GAA_FLAG_SKIP_FRIENDLY_NAME: u32 = 0x0020;
const GAA_FLAG_INCLUDE_ALL_INTERFACES: u32 = 0x0100;

// IP_ADAPTER_ADDRESSES_LH flags
const IP_ADAPTER_NO_MULTICAST: u32 = 0x0010;
const IP_ADAPTER_IPV4_ENABLED: u32 = 0x0080;
const IP_ADAPTER_IPV6_ENABLED: u32 = 0x0100;

// Struct sizes on Windows x64 (LLP64)
const IP_ADAPTER_ADDRESSES_LH_SIZE: usize = 448;
const IP_ADAPTER_UNICAST_ADDRESS_LH_SIZE: usize = 64;
const IP_ADAPTER_INFO_SIZE: usize = 704;
const IP_ADDR_STRING_SIZE: usize = 48;
pub(super) const MIB_IFROW_SIZE: usize = 860;
pub(super) const MIB_IPADDRROW_SIZE: usize = 24;
pub(super) const MIB_IPFORWARDROW_SIZE: usize = 56;
pub(super) const MIB_IPNETROW_SIZE: usize = 24;
pub(super) const MIB_TCPROW_SIZE: usize = 20;
pub(super) const MIB_UDPROW_SIZE: usize = 8;
pub(super) const MIB_IPSTATS_SIZE: usize = 92;
pub(super) const MIB_TCPSTATS_SIZE: usize = 60;
pub(super) const MIB_UDPSTATS_SIZE: usize = 20;
const MIB_IPROUTE_TYPE_DIRECT: u32 = 3;
const MIB_IPROUTE_TYPE_INDIRECT: u32 = 4;
const MIB_IPROUTE_PROTO_LOCAL: u32 = 2;
const MIB_IPROUTE_PROTO_NETMGMT: u32 = 3;

fn align_up(v: usize, align: usize) -> usize {
    (v + align - 1) & !(align - 1)
}

// Only the local resolver has no status channel. Public IP Helper queries
// propagate enumeration failures instead of publishing empty snapshots.
fn enumerate_host_interfaces() -> Vec<HostInterface> {
    try_enumerate_host_interfaces().unwrap_or_default()
}

fn adapter_name(iface: &HostInterface) -> String {
    // AdapterName uses the same uppercase, braced identifier returned by
    // ConvertInterfaceLuidToGuid followed by ConvertGuidToStringA.
    format!("{:?}", iface.guid())
}

fn table_bytes(count: usize, stride: usize, header: usize) -> Option<usize> {
    count.checked_mul(stride)?.checked_add(header).filter(|&size| size <= u32::MAX as usize)
}

/// Adapter view shared by the local Winsock NLA provider and change watches.
/// Use the same names, operational status and speed as GetAdaptersAddresses
/// and MIB_IFROW. Leave subnet masking and grouping to the provider.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct NetworkLocationAdapter {
    pub name: String,
    pub if_type: u32,
    pub speed: u32,
    pub networks: Vec<(std::net::IpAddr, u8)>,
}

fn network_location_adapter(iface: HostInterface) -> Option<NetworkLocationAdapter> {
    if iface.is_loopback() || !iface.connected() {
        return None;
    }
    let name = adapter_name(&iface);
    let mut networks = Vec::new();
    for ip in iface.ipv4 {
        if ip.subnet().is_some() {
            networks.push((std::net::IpAddr::from(ip.addr), ip.prefix_len));
        }
    }
    for ip in iface.ipv6 {
        if ip.subnet().is_some() {
            networks.push((std::net::IpAddr::from(ip.addr), ip.prefix_len));
        }
    }
    networks.retain(|(ip, _)| !ip.is_unspecified() && !ip.is_loopback() && !ip.is_multicast());
    networks.sort_unstable();
    networks.dedup();
    if networks.is_empty() {
        return None;
    }
    Some(NetworkLocationAdapter {
        name,
        if_type: iface.if_type,
        speed: iface.speed.min(u64::from(u32::MAX)) as u32,
        networks,
    })
}

pub(crate) fn network_location_adapters() -> Result<Vec<NetworkLocationAdapter>, u32> {
    let mut adapters: Vec<_> = try_enumerate_host_interfaces()?
        .into_iter()
        .filter_map(network_location_adapter)
        .collect();
    adapters.sort_unstable();
    Ok(adapters)
}

fn format_ipv4(a: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])
}

pub extern "win64" fn GetFriendlyIfIndex(index: u32) -> u32 {
    // Win32 specifies the low 24 bits even for an arbitrary caller-supplied index.
    index & 0x00ff_ffff
}

// NSI exposes one compartment for the guest. Use the same identifier in
// IP_ADAPTER_ADDRESSES so that callers can match a thread to its interfaces.
pub extern "win64" fn GetCurrentThreadCompartmentId() -> u32 {
    1 // NET_IF_COMPARTMENT_ID_PRIMARY
}

const IP_BUF_TOO_SMALL: u32 = 11001;

pub extern "win64" fn IcmpCreateFile() -> HANDLE {
    icmp::create(false)
}

pub extern "win64" fn Icmp6CreateFile() -> HANDLE {
    icmp::create(true)
}

pub extern "win64" fn IcmpCloseHandle(handle: HANDLE) -> BOOL {
    icmp::close(handle)
}

/// Parse an existing Win64 ICMP_ECHO_REPLY. The completion path stores the
/// packet count in Reserved, which is consumed even when the status is nonzero.
pub unsafe extern "win64" fn IcmpParseReplies(reply: *mut c_void, size: u32) -> u32 {
    if reply.is_null() || size < 40 {
        crate::teb::set_last_error(if reply.is_null() { ERROR_INVALID_PARAMETER } else { IP_BUF_TOO_SMALL });
        return 0;
    }
    let reply = reply.cast::<u8>();
    let reserved = reply.add(14).cast::<u16>();
    let count = reserved.read_unaligned();
    reserved.write_unaligned(0);
    if count == 0 {
        crate::teb::set_last_error(reply.add(4).cast::<u32>().read_unaligned());
    }
    count.into()
}

/// ICMPV6_ECHO_REPLY contains a packed 26-byte IPV6_ADDRESS_EX followed
/// by two bytes of padding, Status and RoundTripTime. There is no count.
pub unsafe extern "win64" fn Icmp6ParseReplies(reply: *mut c_void, size: u32) -> u32 {
    if reply.is_null() || size < 36 {
        crate::teb::set_last_error(if reply.is_null() { ERROR_INVALID_PARAMETER } else { IP_BUF_TOO_SMALL });
        return 0;
    }
    let status = reply.cast::<u8>().add(28).cast::<u32>().read_unaligned();
    if status != 0 {
        crate::teb::set_last_error(status);
        return 0;
    }
    1
}

// Resolve the configured Windows computer name locally. Do not submit a
// guest-only name to external DNS or publish the host system's machine name.
pub(super) fn local_addresses() -> Vec<(std::net::IpAddr, u32)> {
    let mut result = Vec::new();
    let mut interfaces = enumerate_host_interfaces();
    interfaces.sort_by_key(HostInterface::is_loopback);
    for interface in interfaces.iter().filter(|iface| iface.is_up()) {
        for addr in &interface.ipv4 {
            let entry = (std::net::IpAddr::from(addr.addr), 0);
            if !result.contains(&entry) { result.push(entry); }
        }
        for addr in &interface.ipv6 {
            let entry = (std::net::IpAddr::from(addr.addr), addr.scope_id);
            if !result.contains(&entry) { result.push(entry); }
        }
    }
    result
}

pub unsafe extern "win64" fn GetNumberOfInterfaces(count: *mut u32) -> u32 {
    if count.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let interfaces = match try_enumerate_host_interfaces() {
        Ok(interfaces) => interfaces,
        Err(error) => return error,
    };
    count.write_unaligned(interfaces.len() as u32);
    if interfaces.is_empty() { ERROR_NO_DATA } else { ERROR_SUCCESS }
}

pub unsafe extern "win64" fn GetNetworkParams(info: *mut u8, size: *mut u32) -> u32 {
    params::query(None, info, size)
}

pub unsafe extern "win64" fn GetPerAdapterInfo(index: u32, info: *mut u8, size: *mut u32) -> u32 {
    params::query(Some(index), info, size)
}

// Preserve the guest's established GetAdaptersInfo binding order, using
// loopback only when there are no other IPv4 interfaces.
fn ipv4_adapter_order(all: &[HostInterface]) -> Vec<&HostInterface> {
    let mut adapters: Vec<_> = all.iter()
        .filter(|i| !i.ipv4.is_empty() && !i.is_loopback())
        .collect();
    if adapters.is_empty() {
        adapters.extend(all.iter().filter(|i| !i.ipv4.is_empty()));
    }
    adapters
}

/// The Windows IP_ADAPTER_ORDER_MAP contract reserves at least one index
/// slot even for zero adapters. The caller releases this array with LocalFree.
pub unsafe extern "win64" fn GetAdapterOrderMap() -> *mut u32 {
    let all = match try_enumerate_host_interfaces() {
        Ok(all) => all,
        Err(error) => {
            crate::teb::set_last_error(error);
            return std::ptr::null_mut();
        }
    };
    let order = ipv4_adapter_order(&all);
    let Ok(count) = u32::try_from(order.len()) else {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return std::ptr::null_mut();
    };
    // The Win64 count is a DWORD, so (count + 1) DWORDs fit in SIZE_T.
    let bytes = (count.max(1) as usize + 1) * 4;
    let map = crate::kernel32::memory::LocalAlloc(0x40, bytes).cast::<u32>();
    if !map.is_null() {
        map.write_unaligned(count);
        for (i, iface) in order.iter().enumerate() {
            map.add(i + 1).write_unaligned(iface.index);
        }
    }
    map
}

pub unsafe extern "win64" fn ConvertLengthToIpv4Mask(length: u32, mask: *mut u32) -> u32 {
    if mask.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if length > 32 {
        mask.write_unaligned(u32::MAX);
        return ERROR_INVALID_PARAMETER;
    }
    let bits = u32::MAX.checked_shl(32 - length).unwrap_or(0);
    mask.write_unaligned(bits.to_be());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ConvertIpv4MaskToLength(mask: u32, length: *mut u8) -> u32 {
    let bits = u32::from_be(mask);
    let ones = bits.leading_ones();
    if length.is_null() || ones + bits.trailing_zeros() != 32 {
        return ERROR_INVALID_PARAMETER;
    }
    length.write_unaligned(ones as u8);
    ERROR_SUCCESS
}

enum ParsedHost<'a> {
    Ipv4([u8; 4]),
    Ipv6([u8; 16], u32),
    Named(&'a str),
}

fn parse_network_string(text: &str, types: u32) -> Option<(ParsedHost<'_>, u16, u8)> {
    use super::ws2_32::{parse_wsa_ipv6, parse_wsa_port};
    use std::net::{Ipv4Addr, Ipv6Addr};

    const V4_ADDRESS: u32 = 1;
    const V4_SERVICE: u32 = 2;
    const V4_NETWORK: u32 = 4;
    const V6_ADDRESS: u32 = 8;
    const V6_ADDRESS_NO_SCOPE: u32 = 0x10;
    const V6_SERVICE: u32 = 0x20;
    const V6_SERVICE_NO_SCOPE: u32 = 0x40;
    const V6_NETWORK: u32 = 0x80;
    const NAMED_ADDRESS: u32 = 0x100;
    const NAMED_SERVICE: u32 = 0x200;

    if let Some((host, length)) = text.split_once('/') {
        if !length.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let prefix = length.parse::<u8>().ok()?;
        if types & V6_NETWORK != 0 && prefix <= 128 {
            if let Ok(ip) = host.parse::<Ipv6Addr>() {
                return Some((ParsedHost::Ipv6(ip.octets(), 0), 0, prefix));
            }
        }
        if types & V4_NETWORK == 0 || prefix > 32 {
            return None;
        }
        // The documented abbreviated form 192.168.100/24 omits trailing
        // host octets. It is never the legacy inet_addr three-part form.
        let mut octets = [0u8; 4];
        let mut used = 0;
        for part in host.split('.') {
            if (part.len() > 1 && part.starts_with('0')) || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            *octets.get_mut(used)? = part.parse().ok()?;
            used += 1;
        }
        return (used * 8 >= prefix as usize).then_some((ParsedHost::Ipv4(octets), 0, prefix));
    }
    if let Some((ip, port, scope)) = parse_wsa_ipv6(text) {
        let service = text.contains("]:");
        if service && port == 0 {
            return None;
        }
        let (scoped, plain) = if service {
            (V6_SERVICE, V6_SERVICE_NO_SCOPE)
        } else {
            (V6_ADDRESS, V6_ADDRESS_NO_SCOPE)
        };
        if types & scoped != 0 || (types & plain != 0 && !text.contains('%')) {
            return Some((ParsedHost::Ipv6(ip.octets(), scope), port, 255));
        }
        return None;
    }
    // The SDK also documents an unbracketed, scope-free IPv6 service.
    // Require the complete eight-group address before the ninth field, so
    // no valid compressed IPv6 literal is split into an address and port.
    if types & V6_SERVICE_NO_SCOPE != 0 && text.matches(':').count() == 8 {
        let (host, service) = text.rsplit_once(':')?;
        if host.split(':').any(|part| part.is_empty()) {
            return None;
        }
        let ip = host.parse::<Ipv6Addr>().ok()?;
        let port = parse_wsa_port(service).filter(|&port| port != 0)?;
        return Some((ParsedHost::Ipv6(ip.octets(), 0), port, 255));
    }
    let (host, port) = match text.split_once(':') {
        Some((host, suffix)) => (host, parse_wsa_port(suffix).filter(|&port| port != 0)?),
        None => (text, 0),
    };
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        let mode = if port == 0 { V4_ADDRESS } else { V4_SERVICE };
        return (types & mode != 0).then_some((ParsedHost::Ipv4(ip.octets()), port, 255));
    }
    let mode = if port == 0 { NAMED_ADDRESS } else { NAMED_SERVICE };
    if types & mode == 0 || host.chars().any(char::is_control)
        || host.bytes().all(|ch| ch == b'.' || ch.is_ascii_digit())
    {
        return None;
    }
    // Validate the syntax locally. Parsing an address must never resolve it.
    let name = crate::strings::to_wide_z(host);
    if name.len() > 256 || unsafe {
        super::dnsapi::DnsValidateName_W(name.as_ptr(), super::dnsapi::DNS_NAME_HOSTNAME_FULL)
    } != 0 {
        return None;
    }
    Some((ParsedHost::Named(host), port, 255))
}

// Parse only whole, terminated UTF-16 input. A truncated or inaccessible
// suffix must never turn a malformed name or address into a valid one.
fn wide_input(text: *const u16, limit: usize) -> Option<String> {
    let bytes = read_terminated_bytes::<2>(text as usize, limit).ok()?;
    let units = bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
    char::decode_utf16(units).collect::<Result<String, _>>().ok()
}

/// NET_ADDRESS_INFO has a DWORD format and a union of the address forms.
/// The embedded socket port is network order, the separate USHORT is host order.
pub unsafe extern "win64" fn ParseNetworkString(
    text: *const u16, types: u32, info: *mut u8, port: *mut u16, prefix: *mut u8,
) -> u32 {
    if text.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    // NET_ADDRESS_INFO stores up to 255 host characters and five decimal
    // service digits. Reject an unterminated bounded read or invalid UTF-16
    // instead of accepting a truncated suffix or a replacement character.
    const LIMIT: usize = 263;
    let input = wide_input(text, LIMIT);
    let Some((host, service, bits)) = input.as_deref().and_then(|s| parse_network_string(s, types)) else {
        if !info.is_null() {
            info.cast::<u32>().write_unaligned(0);
        }
        return ERROR_INVALID_PARAMETER;
    };
    if !info.is_null() {
        match host {
            ParsedHost::Ipv4(ip) => {
                info.cast::<u32>().write_unaligned(2);
                info.add(4).cast::<u16>().write_unaligned(WIN_AF_INET);
                info.add(6).cast::<u16>().write_unaligned(service.to_be());
                info.add(8).cast::<[u8; 4]>().write_unaligned(ip);
                info.add(12).cast::<[u8; 8]>().write_unaligned([0; 8]);
            }
            ParsedHost::Ipv6(ip, scope) => {
                info.cast::<u32>().write_unaligned(3);
                info.add(4).cast::<u16>().write_unaligned(WIN_AF_INET6);
                info.add(6).cast::<u16>().write_unaligned(service.to_be());
                info.add(8).cast::<u32>().write_unaligned(0);
                info.add(12).cast::<[u8; 16]>().write_unaligned(ip);
                info.add(28).cast::<u32>().write_unaligned(scope);
            }
            ParsedHost::Named(name) => {
                info.cast::<u32>().write_unaligned(1);
                write_wide_z(info.add(4).cast(), 256, name);
                let port_text = if service == 0 { String::new() } else { service.to_string() };
                write_wide_z(info.add(516).cast(), 6, &port_text);
            }
        }
    }
    if !port.is_null() {
        port.write_unaligned(service);
    }
    if !prefix.is_null() {
        prefix.write_unaligned(bits);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ConvertGuidToStringA(guid: *const GUID, out: *mut u8, len: u32) -> u32 {
    if len < 39 {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if guid.is_null() || out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    write_ansi_z(out, len as usize, &format!("{:?}", guid.read_unaligned()));
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ConvertGuidToStringW(guid: *const GUID, out: *mut u16, len: u32) -> u32 {
    if len < 39 {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if guid.is_null() || out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    write_wide_z(out, len as usize, &format!("{:?}", guid.read_unaligned()));
    ERROR_SUCCESS
}

fn parse_interface_guid(text: &str) -> Option<GUID> {
    // RtlGUIDFromString requires the braces and all 32 hexadecimal digits.
    let inner = text.strip_prefix('{')?.strip_suffix('}')?;
    if inner.len() != 36 || !inner.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit()) {
        return None;
    }
    let bytes = super::ole32::parse_guid_str(inner)?;
    Some(crate::com::Guid::from_bytes(bytes).to_win_guid())
}

pub unsafe extern "win64" fn ConvertStringToGuidW(text: *const u16, out: *mut GUID) -> u32 {
    if text.is_null() || out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(guid) = wide_input(text, 39).as_deref().and_then(parse_interface_guid) else {
        return ERROR_INVALID_PARAMETER;
    };
    out.write_unaligned(guid);
    ERROR_SUCCESS
}

const IF_MAX_STRING_SIZE: usize = 256;
const IF_NAME_PREFIXES: &[(u32, &str)] = &[
    (IF_TYPE_OTHER, "other"),
    (IF_TYPE_ETHERNET_CSMACD, "ethernet"),
    (9, "tokenring"),
    (IF_TYPE_PPP, "ppp"),
    (IF_TYPE_SOFTWARE_LOOPBACK, "loopback"),
    (37, "atm"),
    (IF_TYPE_IEEE80211, "wireless"),
    (131, "tunnel"),
    (144, "ieee1394"),
];

// Interface names are derived from the NET_LUID bitfields. They do not
// require a currently attached adapter. Aliases and indices do.
fn interface_name(luid: u64) -> String {
    let ty = (luid >> 48) as u32;
    let index = (luid >> 24) & 0x00ff_ffff;
    match IF_NAME_PREFIXES.iter().find(|(kind, _)| *kind == ty) {
        Some((_, prefix)) => format!("{prefix}_{index}"),
        None => format!("iftype{ty}_{index}"),
    }
}

fn interface_name_luid(name: &str) -> Option<u64> {
    let (prefix, index) = name.split_once('_')?;
    let ty = if let Some(number) = prefix.strip_prefix("iftype") {
        if !number.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        number.parse::<u16>().ok()? as u32
    } else {
        IF_NAME_PREFIXES.iter().find(|(_, label)| *label == prefix)?.0
    };
    if !index.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let index = index.parse::<u32>().ok()?;
    (index <= 0x00ff_ffff).then(|| super::nsi::make_luid(ty, index))
}

pub unsafe extern "win64" fn ConvertInterfaceLuidToNameA(luid: *const u64, name: *mut u8, len: usize) -> u32 {
    if luid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if name.is_null() || len == 0 {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    let text = interface_name(luid.read_unaligned());
    if len <= text.len() {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    write_ansi_z(name, len, &text);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ConvertInterfaceLuidToNameW(luid: *const u64, name: *mut u16, len: usize) -> u32 {
    if luid.is_null() || name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let text = interface_name(luid.read_unaligned());
    if len <= text.len() {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    write_wide_z(name, len, &text);
    ERROR_SUCCESS
}

unsafe fn store_name_luid(name: &str, luid: *mut u64) -> u32 {
    let value = interface_name_luid(name);
    luid.write_unaligned(value.unwrap_or(0));
    if value.is_some() { ERROR_SUCCESS } else { err::ERROR_INVALID_NAME }
}

pub unsafe extern "win64" fn ConvertInterfaceNameToLuidA(name: *const u8, luid: *mut u64) -> u32 {
    if name.is_null() {
        return err::ERROR_INVALID_NAME;
    }
    if luid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let text = match read_terminated_bytes::<1>(name as usize, IF_MAX_STRING_SIZE) {
        Ok(bytes) => bytes,
        Err(ERROR_INSUFFICIENT_BUFFER) => return ERROR_INSUFFICIENT_BUFFER,
        Err(_) => return err::ERROR_INVALID_NAME,
    };
    store_name_luid(std::str::from_utf8(&text).unwrap_or(""), luid)
}

pub unsafe extern "win64" fn ConvertInterfaceNameToLuidW(name: *const u16, luid: *mut u64) -> u32 {
    if luid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let text = wide_input(name, IF_MAX_STRING_SIZE + 1);
    store_name_luid(text.as_deref().unwrap_or(""), luid)
}

unsafe fn find_interface_luid(
    luid: *mut u64, matches: impl Fn(&HostInterface) -> bool, missing: u32,
) -> u32 {
    match find_interface(matches, missing) {
        Ok(iface) => {
            luid.write_unaligned(iface.luid());
            ERROR_SUCCESS
        }
        Err(error) => {
            luid.write_unaligned(0);
            error
        }
    }
}

pub unsafe extern "win64" fn ConvertInterfaceIndexToLuid(index: u32, luid: *mut u64) -> u32 {
    if luid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    find_interface_luid(luid, |iface| iface.index == index, err::ERROR_FILE_NOT_FOUND)
}

pub unsafe extern "win64" fn ConvertInterfaceAliasToLuid(alias: *const u16, luid: *mut u64) -> u32 {
    if alias.is_null() || luid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(text) = wide_input(alias, IF_MAX_STRING_SIZE + 1).filter(|s| !s.is_empty()) else {
        return ERROR_INVALID_PARAMETER;
    };
    find_interface_luid(luid, |iface| iface.name == text, ERROR_INVALID_PARAMETER)
}

pub unsafe extern "win64" fn ConvertInterfaceGuidToLuid(guid: *const GUID, luid: *mut u64) -> u32 {
    if guid.is_null() || luid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let id = guid.read_unaligned();
    find_interface_luid(luid, |iface| iface.guid() == id, ERROR_INVALID_PARAMETER)
}

fn find_interface(matches: impl Fn(&HostInterface) -> bool, missing: u32) -> Result<HostInterface, u32> {
    try_enumerate_host_interfaces()?.into_iter().find(matches).ok_or(missing)
}

fn interface_by_luid(luid: u64) -> Result<HostInterface, u32> {
    find_interface(|iface| iface.luid() == luid, err::ERROR_FILE_NOT_FOUND)
}

pub unsafe extern "win64" fn ConvertInterfaceLuidToIndex(luid: *const u64, index: *mut u32) -> u32 {
    if luid.is_null() || index.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let iface = match interface_by_luid(luid.read_unaligned()) {
        Ok(iface) => iface,
        Err(error) => {
            index.write_unaligned(0);
            return error;
        }
    };
    index.write_unaligned(iface.index);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ConvertInterfaceLuidToAlias(luid: *const u64, alias: *mut u16, len: usize) -> u32 {
    if luid.is_null() || alias.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let iface = match interface_by_luid(luid.read_unaligned()) {
        Ok(iface) => iface,
        Err(error) => return error,
    };
    if len <= iface.name.encode_utf16().count() {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    write_wide_z(alias, len, &iface.name);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ConvertInterfaceLuidToGuid(luid: *const u64, guid: *mut GUID) -> u32 {
    if luid.is_null() || guid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let iface = match interface_by_luid(luid.read_unaligned()) {
        Ok(iface) => iface,
        Err(error) => {
            guid.write_unaligned(crate::com::Guid::ZERO.to_win_guid());
            return error;
        }
    };
    guid.write_unaligned(iface.guid());
    ERROR_SUCCESS
}

// lib32/iphlpapi.def: NhGetInterfaceNameFromGuid@20; ReactOS iphlpapi_main.c.
// `out_buf_len` is measured in bytes including the NUL terminator.
pub unsafe extern "win64" fn NhGetInterfaceNameFromGuid(
    guid: *const GUID,
    name: *mut u16,
    out_buf_len: *mut u32,
    _cache: u32,
    _refresh: u32,
) -> u32 {
    use crate::misc::mswsock::storage::{readable, writable};
    if readable(guid, 1).is_err() || writable(out_buf_len, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let id = guid.read_unaligned();
    let iface = match find_interface(|iface| iface.guid() == id, err::ERROR_NOT_FOUND) {
        Ok(iface) => iface,
        Err(error) => {
            if error == err::ERROR_NOT_FOUND {
                crate::teb::set_last_error(err::ERROR_PATH_NOT_FOUND);
            }
            return error;
        }
    };
    let units = iface.name.encode_utf16().count();
    let needed_bytes = (units + 1) * std::mem::size_of::<u16>();
    let cap_bytes = out_buf_len.read_unaligned() as usize;
    if name.is_null() || cap_bytes < needed_bytes {
        out_buf_len.write_unaligned(needed_bytes as u32);
        return ERROR_INSUFFICIENT_BUFFER;
    }
    let name_start = name as usize;
    let len_start = out_buf_len as usize;
    if name_start < len_start.saturating_add(4)
        && len_start < name_start.saturating_add(needed_bytes)
    {
        return ERROR_INVALID_PARAMETER;
    }
    if writable(name.cast::<u8>(), needed_bytes).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    write_wide_z(name, units + 1, &iface.name);
    out_buf_len.write_unaligned(needed_bytes as u32);
    ERROR_SUCCESS
}

// lib32/iphlpapi.def: NhGetGuidFromInterfaceName@16; ReactOS iphlpapi_main.c.
pub unsafe extern "win64" fn NhGetGuidFromInterfaceName(
    name: *const u16,
    guid: *mut GUID,
    _cache: u32,
    _refresh: u32,
) -> u32 {
    use crate::misc::mswsock::storage::writable;
    if name.is_null() || writable(guid, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(text) = wide_input(name, IF_MAX_STRING_SIZE + 1).filter(|s| !s.is_empty()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let iface = match find_interface(
        |iface| iface.name.eq_ignore_ascii_case(&text),
        err::ERROR_FILE_NOT_FOUND,
    ) {
        Ok(iface) => iface,
        Err(error) => return error,
    };
    guid.write_unaligned(iface.guid());
    ERROR_SUCCESS
}

fn route_match_prefix(dest: [u8; 4], route_dest: [u8; 4], route_mask: [u8; 4]) -> Option<u8> {
    let d = u32::from_be_bytes(dest);
    let rd = u32::from_be_bytes(route_dest);
    let m = u32::from_be_bytes(route_mask);
    if m.leading_ones() == m.count_ones() && (d & m) == (rd & m) {
        Some(m.count_ones() as u8)
    } else {
        None
    }
}

/// Enumerates host network adapters via `libc::getifaddrs()` and packs linked
/// `IP_ADAPTER_ADDRESSES_LH` + `IP_ADAPTER_UNICAST_ADDRESS_LH` + Windows `sockaddr`
/// + name strings directly inside the caller-supplied buffer.
pub unsafe extern "win64" fn GetAdaptersAddresses(
    family: u32,
    flags: u32,
    _res: *mut c_void,
    out: *mut c_void,
    size: *mut u32,
) -> u32 {
    if size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(fam) = u16::try_from(family) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !matches!(fam, WIN_AF_UNSPEC | WIN_AF_INET | WIN_AF_INET6) {
        return ERROR_INVALID_PARAMETER;
    }
    // Both link speeds are 64-bit, as in MIB_IF_ROW2.
    let all = match try_enumerate_interface_stats() {
        Ok(all) => all,
        Err(status) => return status,
    };
    let metadata = match adapters::Metadata::load(&all, fam, flags) {
        Ok(metadata) => metadata,
        Err(status) => return status,
    };
    pack_adapter_addresses(&all, &metadata, fam, flags, out, size)
}

unsafe fn pack_adapter_addresses(
    all: &[HostInterface],
    metadata: &adapters::Metadata,
    fam: u16,
    flags: u32,
    out: *mut c_void,
    size: *mut u32,
) -> u32 {
    let skip_friendly = (flags & GAA_FLAG_SKIP_FRIENDLY_NAME) != 0;

    let mut adapters: Vec<&HostInterface> = all
        .iter()
        .filter(|iface| {
            if flags & GAA_FLAG_INCLUDE_ALL_INTERFACES != 0 {
                true
            } else if fam == WIN_AF_INET {
                !iface.ipv4.is_empty()
            } else if fam == WIN_AF_INET6 {
                !iface.ipv6.is_empty()
            } else {
                true
            }
        })
        .collect();
    // Place non-loopback adapters before loopback, as in Wine.
    adapters.sort_by_key(|iface| iface.is_loopback());

    if adapters.is_empty() {
        size.write_unaligned(0);
        return ERROR_NO_DATA;
    }

    // Pass 1: compute exact packed buffer size.
    struct AdapterLayout {
        node_off: usize,
        name: String,
        name_ascii_off: usize,
        dns_suffix_off: usize,
        friendly_off: usize,
        addresses_off: usize,
        addresses: adapters::AddressList,
    }

    let mut cur = 0usize;
    let mut layouts = Vec::with_capacity(adapters.len());
    for iface in &adapters {
        cur = align_up(cur, 8);
        let node_off = cur;
        cur += IP_ADAPTER_ADDRESSES_LH_SIZE;

        let name = adapter_name(iface);
        let name_ascii_off = cur;
        cur += name.len() + 1;

        cur = align_up(cur, 2);
        let dns_suffix_off = cur;
        cur += 2; // L""

        let friendly_units = iface.name.encode_utf16().count() + 1;
        cur = align_up(cur, 2);
        let friendly_off = cur;
        cur += friendly_units * 2;

        let addresses = metadata.addresses(iface, fam, flags);
        let addresses_off = align_up(cur, 8);
        let Some(end) = addresses.bytes().and_then(|bytes| addresses_off.checked_add(bytes)) else {
            return err::ERROR_NOT_ENOUGH_MEMORY;
        };
        // Bound each pass by the DWORD supplied to the guest. Interface names
        // are limited by IFNAMSIZ and cannot overflow the next 64-bit offset.
        if end > u32::MAX as usize {
            return err::ERROR_NOT_ENOUGH_MEMORY;
        }
        cur = end;

        layouts.push(AdapterLayout {
            node_off,
            name,
            name_ascii_off,
            dns_suffix_off,
            friendly_off,
            addresses_off,
            addresses,
        });
    }
    let needed = align_up(cur, 8);
    if needed > u32::MAX as usize {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    let avail = size.read_unaligned() as usize;
    if out.is_null() || avail < needed {
        size.write_unaligned(needed as u32);
        return ERROR_BUFFER_OVERFLOW;
    }

    // Pass 2: serialize into caller buffer.
    let base = out as *mut u8;
    std::ptr::write_bytes(base, 0, needed);

    for (idx, (iface, lay)) in adapters.iter().zip(layouts.iter()).enumerate() {
        let p = base.add(lay.node_off);
        let next_ptr = layouts
            .get(idx + 1)
            .map_or(0usize, |nl| base.add(nl.node_off) as usize);

        // AdapterName (ASCII)
        let name_ptr = base.add(lay.name_ascii_off);
        std::ptr::copy_nonoverlapping(lay.name.as_ptr(), name_ptr, lay.name.len());
        name_ptr.add(lay.name.len()).write_unaligned(0);

        // DnsSuffix (empty UTF-16)
        let dns_ptr = base.add(lay.dns_suffix_off);
        (dns_ptr as *mut u16).write_unaligned(0);

        // FriendlyName & Description (UTF-16 interface name)
        let friendly_ptr = base.add(lay.friendly_off);
        for (k, u) in iface.name.encode_utf16().chain(std::iter::once(0u16)).enumerate() {
            (friendly_ptr.add(k * 2) as *mut u16).write_unaligned(u);
        }

        // IP_ADAPTER_ADDRESSES_LH header fields
        (p.add(0x000) as *mut u32).write_unaligned(IP_ADAPTER_ADDRESSES_LH_SIZE as u32); // Length
        (p.add(0x004) as *mut u32).write_unaligned(iface.index); // IfIndex
        (p.add(0x008) as *mut usize).write_unaligned(next_ptr); // Next
        (p.add(0x010) as *mut usize).write_unaligned(name_ptr as usize); // AdapterName
        (p.add(0x038) as *mut usize).write_unaligned(dns_ptr as usize); // DnsSuffix
        (p.add(0x040) as *mut usize).write_unaligned(friendly_ptr as usize); // Description
        (p.add(0x048) as *mut usize).write_unaligned(if skip_friendly { 0 } else { friendly_ptr as usize }); // FriendlyName

        let mac_len = iface.mac_len.min(8);
        if mac_len > 0 {
            std::ptr::copy_nonoverlapping(iface.mac.as_ptr(), p.add(0x050), mac_len);
        }
        (p.add(0x058) as *mut u32).write_unaligned(mac_len as u32); // PhysicalAddressLength

        let mut win_flags: u32 = 0;
        if !iface.ipv4.is_empty() {
            win_flags |= IP_ADAPTER_IPV4_ENABLED;
        }
        if !iface.ipv6.is_empty() {
            win_flags |= IP_ADAPTER_IPV6_ENABLED;
        }
        if (iface.flags & (libc::IFF_MULTICAST as u32)) == 0 {
            win_flags |= IP_ADAPTER_NO_MULTICAST;
        }
        (p.add(0x05C) as *mut u32).write_unaligned(win_flags); // Flags
        (p.add(0x060) as *mut u32).write_unaligned(iface.mtu); // Mtu
        (p.add(0x064) as *mut u32).write_unaligned(iface.if_type); // IfType
        (p.add(0x068) as *mut u32).write_unaligned(if iface.connected() {
            IF_OPER_STATUS_UP
        } else {
            IF_OPER_STATUS_DOWN
        }); // OperStatus
        (p.add(0x06C) as *mut u32).write_unaligned(iface.index); // Ipv6IfIndex
        // Match the interface-local and link-local zones in the NSI view.
        for z in 0..3usize {
            (p.add(0x070 + z * 4) as *mut u32).write_unaligned(iface.index);
        }
        // Vista+ link speeds & LUID
        let speed = iface.speed;
        (p.add(0x0B8) as *mut u64).write_unaligned(speed); // TransmitLinkSpeed
        (p.add(0x0C0) as *mut u64).write_unaligned(speed); // ReceiveLinkSpeed
        (p.add(0x0D8) as *mut u32).write_unaligned(iface.metric()); // Ipv4Metric
        (p.add(0x0DC) as *mut u32).write_unaligned(iface.metric()); // Ipv6Metric
        let luid = iface.luid();
        (p.add(0x0E0) as *mut u64).write_unaligned(luid); // Luid
        (p.add(0x0F8) as *mut u32).write_unaligned(GetCurrentThreadCompartmentId());
        p.add(0x0FC).cast::<GUID>().write_unaligned(super::nsi::network_guid(&iface.name, iface.index));
        (p.add(0x10C) as *mut u32).write_unaligned(1); // ConnectionType = NET_IF_CONNECTION_DEDICATED

        lay.addresses.write(p, base.add(lay.addresses_off));
    }

    // As on Windows, a successful call does not shrink a larger input size.
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn if_nametoindex(name: *const libc::c_char) -> u32 {
    if name.is_null() {
        return 0;
    }
    let Ok(bytes) = read_terminated_bytes::<1>(name as usize, IF_MAX_STRING_SIZE) else {
        return 0;
    };
    if bytes.is_empty() {
        return 0;
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return 0;
    };
    // Support the Windows name returned by if_indextoname, the braced
    // adapter GUID and the existing BSD alias. Never pass a guest buffer
    // directly to a host API expecting an unbounded NUL-terminated string.
    if let Some(luid) = interface_name_luid(text) {
        return interface_by_luid(luid).map_or(0, |iface| iface.index);
    }
    let guid = parse_interface_guid(text);
    find_interface(
        |iface| iface.name == text || guid.is_some_and(|id| id == iface.guid()),
        err::ERROR_FILE_NOT_FOUND,
    ).map_or(0, |iface| iface.index)
}

pub unsafe extern "win64" fn if_indextoname(idx: u32, name: *mut libc::c_char) -> *mut libc::c_char {
    if name.is_null() {
        return std::ptr::null_mut();
    }
    let mut luid = 0;
    if ConvertInterfaceIndexToLuid(idx, &mut luid) != ERROR_SUCCESS
        || ConvertInterfaceLuidToNameA(&luid, name.cast(), IF_MAX_STRING_SIZE) != ERROR_SUCCESS
    {
        return std::ptr::null_mut();
    }
    name
}

pub unsafe extern "win64" fn GetAdaptersInfo(adapter_info: *mut c_void, size: *mut u32) -> u32 {
    if size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let all = match try_enumerate_host_interfaces() {
        Ok(interfaces) => interfaces,
        Err(error) => return error,
    };
    let adapters = ipv4_adapter_order(&all);
    if adapters.is_empty() {
        size.write_unaligned(0);
        return ERROR_NO_DATA;
    }

    let extra_nodes = adapters.iter().try_fold(0usize, |total, a| total.checked_add(a.ipv4.len().saturating_sub(1)));
    let Some(needed) = table_bytes(adapters.len(), IP_ADAPTER_INFO_SIZE, 0)
        .and_then(|header| table_bytes(extra_nodes?, IP_ADDR_STRING_SIZE, header))
    else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    let avail = size.read_unaligned() as usize;
    if adapter_info.is_null() || avail < needed {
        size.write_unaligned(needed as u32);
        return ERROR_BUFFER_OVERFLOW;
    }

    let routes = match query_host_ipv4_routes(&all) {
        Ok(rows) => rows,
        Err(error) => return error,
    };
    let base = adapter_info as *mut u8;
    std::ptr::write_bytes(base, 0, needed);

    let mut extra_off = adapters.len() * IP_ADAPTER_INFO_SIZE;
    for (idx, iface) in adapters.iter().enumerate() {
        let p = base.add(idx * IP_ADAPTER_INFO_SIZE);
        let next_ptr = if idx + 1 < adapters.len() {
            base.add((idx + 1) * IP_ADAPTER_INFO_SIZE) as usize
        } else {
            0usize
        };
        (p.add(0x000) as *mut usize).write_unaligned(next_ptr); // Next
        // ComboIndex and CurrentIpAddress are reserved. Keep both zero.
        write_ansi_z(p.add(0x00c), 260, &adapter_name(iface));
        write_ansi_z(p.add(0x110), 132, &iface.name);

        let mac_len = iface.mac_len.min(8);
        (p.add(0x194) as *mut u32).write_unaligned(mac_len as u32); // AddressLength
        if mac_len > 0 {
            std::ptr::copy_nonoverlapping(iface.mac.as_ptr(), p.add(0x198), mac_len);
        }
        (p.add(0x1A0) as *mut u32).write_unaligned(iface.index); // Index
        (p.add(0x1A4) as *mut u32).write_unaligned(iface.if_type); // Type
        (p.add(0x1A8) as *mut u32).write_unaligned(0); // DhcpEnabled

        // Populate IpAddressList @0x1B8 (+ extra linked IP_ADDR_STRING nodes if >1 IPv4)
        let first_ip_node = p.add(0x1B8);

        for (ai, v4) in iface.ipv4.iter().enumerate() {
            let node_p = if ai == 0 {
                first_ip_node
            } else {
                let np = base.add(extra_off);
                extra_off += IP_ADDR_STRING_SIZE;
                np
            };
            let next_ip_ptr = if ai + 1 < iface.ipv4.len() {
                base.add(extra_off) as usize
            } else {
                0usize
            };
            (node_p.add(0x00) as *mut usize).write_unaligned(next_ip_ptr);
            let ip_s = format_ipv4(v4.addr);
            let mask_s = format_ipv4(v4.mask);
            std::ptr::copy_nonoverlapping(ip_s.as_ptr(), node_p.add(0x08), ip_s.len().min(15));
            std::ptr::copy_nonoverlapping(mask_s.as_ptr(), node_p.add(0x18), mask_s.len().min(15));
        }

        // GatewayList @0x1E8: real default gateway from host routing table if present, else "0.0.0.0".
        let gw_opt = routes.iter().find(|r| {
            r.if_index == iface.index
                && r.dest == [0, 0, 0, 0]
                && r.mask == [0, 0, 0, 0]
                && r.route_type == MIB_IPROUTE_TYPE_INDIRECT
        });
        let gateway = gw_opt.map_or([0; 4], |gw| gw.next_hop);
        write_ansi_z(p.add(0x1e8 + 8), 16, &format_ipv4(gateway));
        write_ansi_z(p.add(0x1e8 + 24), 16, "255.255.255.255");
    }

    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetBestInterface(dest_addr: u32, best_if_index: *mut u32) -> u32 {
    let mut destination = [0u8; 16];
    destination[..2].copy_from_slice(&WIN_AF_INET.to_ne_bytes());
    destination[4..8].copy_from_slice(&dest_addr.to_ne_bytes());
    GetBestInterfaceEx(destination.as_ptr(), best_if_index)
}

// As in Wine, choose the interface from the same route and source selection
// as GetBestRoute2. No unrelated adapter can stand in for a missing route.
pub unsafe extern "win64" fn GetBestInterfaceEx(dest_addr: *const u8, best_if_index: *mut u32) -> u32 {
    if dest_addr.is_null() || best_if_index.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match netio::best_interface(dest_addr) {
        Ok(index) => {
            best_if_index.write_unaligned(index);
            ERROR_SUCCESS
        }
        Err(error) => error,
    }
}

// MIB_IF_TABLE2 aligns Table to 8. Offsets below are the Win64 MIB_IF_ROW2
// layout (netioapi.h), including both 257-WCHAR strings and the flag byte.
// Darwin has no NDIS filter stack. Normal and Raw see the same link snapshot.
// The interface identity and observed MAC are shared with NSI. Leave
// counters without Darwin equivalents zero.
const MIB_IF_ROW2_SIZE: usize = 1352;

unsafe fn write_if_row2(row: *mut u8, iface: &HostInterface, statistics: bool) {
    row.write_bytes(0, MIB_IF_ROW2_SIZE);
    let put32 = |offset, value| row.add(offset).cast::<u32>().write_unaligned(value);
    let put64 = |offset, value| row.add(offset).cast::<u64>().write_unaligned(value);
    put64(0, iface.luid());
    put32(8, iface.index);
    row.add(12).cast::<GUID>().write_unaligned(iface.guid());
    for offset in [28, 542] {
        for (i, unit) in iface.name.encode_utf16().take(256).enumerate() {
            row.add(offset + 2 * i).cast::<u16>().write_unaligned(unit);
        }
    }
    let mac_len = iface.mac_len.min(iface.mac.len());
    put32(1056, mac_len as u32);
    for offset in [1060, 1092] {
        // Wine uses the current link address for the permanent address too.
        std::ptr::copy_nonoverlapping(iface.mac.as_ptr(), row.add(offset), mac_len);
    }
    put32(1124, iface.mtu);
    put32(1128, iface.if_type);
    let connected = iface.connected();
    let (medium, physical, access) = iface.media();
    put32(1136, medium);
    put32(1140, physical);
    put32(1144, access);
    // Wine's NDIS provider sets HardwareInterface and ConnectorPresent for
    // non-loopback links. NotMediaConnected is independent of those flags.
    let flags = if iface.is_loopback() { 0 } else { 0x05 };
    row.add(1152).write(flags | if connected { 0 } else { 0x10 });
    put32(1156, if connected { IF_OPER_STATUS_UP } else { IF_OPER_STATUS_DOWN });
    put32(1160, if iface.is_up() { 1 } else { 2 });
    put32(1164, if connected { 1 } else { 2 });
    row.add(1168).cast::<GUID>().write_unaligned(super::nsi::network_guid(&iface.name, iface.index));
    put32(1184, 1); // NET_IF_CONNECTION_DEDICATED
    put64(1192, iface.speed);
    put64(1200, iface.speed);
    if statistics {
        for (i, value) in iface.counters.iter().enumerate() {
            put64(1208 + i * 8, *value);
        }
    }
}

pub unsafe extern "win64" fn GetIfTable2Ex(level: u32, out: *mut *mut u8) -> u32 {
    if out.is_null() || level > 2 {
        return ERROR_INVALID_PARAMETER;
    }
    out.write_unaligned(std::ptr::null_mut());
    let ifaces = match try_enumerate_interface_stats() {
        Ok(interfaces) => interfaces,
        Err(error) => return error,
    };
    if ifaces.is_empty() {
        return ERROR_NO_DATA;
    }
    let Some(needed) = table_bytes(ifaces.len(), MIB_IF_ROW2_SIZE, 8) else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    let table = libc::calloc(1, needed).cast::<u8>();
    if table.is_null() {
        return 8; // ERROR_NOT_ENOUGH_MEMORY
    }
    table.cast::<u32>().write_unaligned(ifaces.len() as u32);
    for (i, iface) in ifaces.iter().enumerate() {
        write_if_row2(table.add(8 + i * MIB_IF_ROW2_SIZE), iface, level != 2);
    }
    out.write_unaligned(table);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetIfTable2(out: *mut *mut u8) -> u32 {
    GetIfTable2Ex(0, out)
}

pub unsafe extern "win64" fn FreeMibTable(table: *mut c_void) {
    libc::free(table);
}

pub unsafe extern "win64" fn GetIfEntry2(row: *mut u8) -> u32 {
    GetIfEntry2Ex(0, row)
}

pub unsafe extern "win64" fn GetIfEntry2Ex(level: u32, row: *mut u8) -> u32 {
    // MIB_IF_ENTRY_LEVEL lacks the raw table level.
    if row.is_null() || !matches!(level, 0 | 2) {
        return ERROR_INVALID_PARAMETER;
    }
    let luid = row.cast::<u64>().read_unaligned();
    // Only one selector needs to be initialized by the caller. LUID wins.
    let index = if luid == 0 { row.add(8).cast::<u32>().read_unaligned() } else { 0 };
    if luid == 0 && index == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let matches = |iface: &HostInterface| {
        if luid != 0 { iface.luid() == luid } else { iface.index == index }
    };
    let ifaces = match try_enumerate_interface_stats() {
        Ok(ifaces) => ifaces,
        Err(error) => return error,
    };
    let Some(iface) = ifaces.into_iter().find(matches) else {
        return err::ERROR_FILE_NOT_FOUND;
    };
    write_if_row2(row, &iface, level != 2);
    ERROR_SUCCESS
}

unsafe fn write_if_row(row: *mut u8, iface: &HostInterface) {
    row.write_bytes(0, MIB_IFROW_SIZE);
    let put32 = |offset, value| row.add(offset).cast::<u32>().write_unaligned(value);
    write_wide_z(row.cast(), 256, &iface.device_name());
    put32(0x200, iface.index);
    put32(0x204, iface.if_type);
    put32(0x208, iface.mtu);
    put32(0x20c, iface.speed.min(u64::from(u32::MAX)) as u32);
    let mac_len = iface.mac_len.min(8);
    put32(0x210, mac_len as u32);
    std::ptr::copy_nonoverlapping(iface.mac.as_ptr(), row.add(0x214), mac_len);
    let up = iface.is_up();
    put32(0x21c, if up { 1 } else { 2 });
    put32(0x220, if iface.connected() { MIB_IF_OPER_STATUS_OPERATIONAL } else { MIB_IF_OPER_STATUS_NON_OPERATIONAL });
    // Legacy MIB_IFROW omits the per-kind octet counts present in MIB_IF_ROW2.
    for (i, index) in [0, 1, 2, 3, 4, 5, 9, 10, 11, 12, 13, 17].into_iter().enumerate() {
        put32(0x228 + i * 4, iface.counters[index] as u32);
    }
    let dlen = iface.name.len().min(255);
    put32(0x258, dlen as u32);
    std::ptr::copy_nonoverlapping(iface.name.as_ptr(), row.add(0x25c), dlen);
}

pub unsafe extern "win64" fn GetIfEntry(row: *mut u8) -> u32 {
    if row.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let index = row.add(0x200).cast::<u32>().read_unaligned();
    let iface = match find_interface(|iface| iface.index == index, err::ERROR_FILE_NOT_FOUND) {
        Ok(iface) => iface,
        Err(error) => return error,
    };
    write_if_row(row, &iface);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetAdapterIndex(name: *const u16, index: *mut u32) -> u32 {
    if name.is_null() || index.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(text) = wide_input(name, 128) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Some((device, id)) = text.split_once('_') else {
        return ERROR_INVALID_PARAMETER;
    };
    if !device.eq_ignore_ascii_case(r"\DEVICE\TCPIP") {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(id) = parse_interface_guid(id) else {
        return ERROR_INVALID_PARAMETER;
    };
    let iface = match find_interface(|iface| iface.guid() == id, ERROR_INVALID_PARAMETER) {
        Ok(iface) => iface,
        Err(error) => return error,
    };
    index.write_unaligned(iface.index);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetInterfaceInfo(table: *mut u8, size: *mut u32) -> u32 {
    if size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    // IP_ADAPTER_INDEX_MAP is an ULONG followed by 128 WCHARs.
    const ROW_BYTES: usize = 4 + 128 * 2;
    let interfaces = match try_enumerate_host_interfaces() {
        Ok(interfaces) => interfaces,
        Err(error) => return error,
    };
    if interfaces.is_empty() {
        return ERROR_NO_DATA;
    }
    let adapters = interfaces.iter().filter(|iface| !iface.is_loopback());
    let count = adapters.clone().count();
    let Some(needed) = table_bytes(count, ROW_BYTES, 4) else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    if table.is_null() || (size.read_unaligned() as usize) < needed {
        size.write_unaligned(needed as u32);
        return ERROR_INSUFFICIENT_BUFFER;
    }
    table.cast::<u32>().write_unaligned(count as u32);
    for (i, iface) in adapters.enumerate() {
        let row = table.add(4 + i * ROW_BYTES);
        row.cast::<u32>().write_unaligned(iface.index);
        write_wide_z(row.add(4).cast(), 128, &iface.device_name());
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetIfTable(if_table: *mut u8, size: *mut u32, order: BOOL) -> u32 {
    if size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut ifaces = match try_enumerate_host_interfaces() {
        Ok(interfaces) => interfaces,
        Err(error) => return error,
    };
    if order != FALSE {
        ifaces.sort_by_key(|i| i.index);
    }

    let Some(needed) = table_bytes(ifaces.len(), MIB_IFROW_SIZE, 4) else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    let avail = size.read_unaligned() as usize;
    if if_table.is_null() || avail < needed {
        size.write_unaligned(needed as u32);
        return ERROR_INSUFFICIENT_BUFFER;
    }

    (if_table as *mut u32).write_unaligned(ifaces.len() as u32);

    for (idx, iface) in ifaces.iter().enumerate() {
        let row = if_table.add(4 + idx * MIB_IFROW_SIZE);
        write_if_row(row, iface);
    }

    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetIpAddrTable(ip_addr_table: *mut u8, size: *mut u32, order: BOOL) -> u32 {
    if size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let ifaces = match try_enumerate_host_interfaces() {
        Ok(interfaces) => interfaces,
        Err(error) => return error,
    };
    let mut rows: Vec<(u32, [u8; 4], [u8; 4])> = Vec::new();
    for iface in &ifaces {
        for v4 in &iface.ipv4 {
            rows.push((iface.index, v4.addr, v4.mask));
        }
    }
    if order != FALSE {
        rows.sort_by_key(|&(_, addr, _)| u32::from_be_bytes(addr));
    } else {
        // Place non-loopback addresses ahead of loopback when unsorted.
        rows.sort_by_key(|&(_, addr, _)| addr[0] == 127);
    }

    let Some(needed) = table_bytes(rows.len(), MIB_IPADDRROW_SIZE, 4) else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    let avail = size.read_unaligned() as usize;
    if ip_addr_table.is_null() || avail < needed {
        size.write_unaligned(needed as u32);
        return ERROR_INSUFFICIENT_BUFFER;
    }

    std::ptr::write_bytes(ip_addr_table, 0, needed);
    (ip_addr_table as *mut u32).write_unaligned(rows.len() as u32);

    for (idx, &(if_index, addr, mask)) in rows.iter().enumerate() {
        let row = ip_addr_table.add(4 + idx * MIB_IPADDRROW_SIZE);
        (row.add(0x00) as *mut u32).write_unaligned(u32::from_ne_bytes(addr)); // dwAddr (net order)
        (row.add(0x04) as *mut u32).write_unaligned(if_index); // dwIndex
        (row.add(0x08) as *mut u32).write_unaligned(u32::from_ne_bytes(mask)); // dwMask (net order)
        (row.add(0x0C) as *mut u32).write_unaligned(1); // dwBCastAddr
        (row.add(0x10) as *mut u32).write_unaligned(65535); // dwReasmSize
        (row.add(0x14) as *mut u16).write_unaligned(0); // unused1
        (row.add(0x16) as *mut u16).write_unaligned(admin::address_type(if_index, addr));
    }

    ERROR_SUCCESS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ForwardRow {
    dest: [u8; 4],
    mask: [u8; 4],
    next_hop: [u8; 4],
    if_index: u32,
    route_type: u32,
    proto: u32,
    metric1: u32,
}

// The legacy route table reports a local IPv4 address for a directly
// connected route. NSI and NetIO use the unspecified next hop instead.
fn legacy_ipv4_routes(
    ifaces: &[HostInterface],
    routes: Vec<super::nsi::routes::HostRoute<4>>,
) -> Vec<ForwardRow> {
    routes.into_iter().map(|route| {
        let mask = u32::MAX.checked_shl(32 - u32::from(route.prefix_len)).unwrap_or(0).to_be_bytes();
        let (next_hop, route_type, proto) = if route.is_gateway {
            (route.next_hop, MIB_IPROUTE_TYPE_INDIRECT, MIB_IPROUTE_PROTO_NETMGMT)
        } else {
            let local = ifaces.iter()
                .find(|iface| iface.index == route.if_index)
                .and_then(|iface| {
                    iface.ipv4.iter()
                        .find(|ip| route_match_prefix(ip.addr, route.prefix, mask).is_some())
                        .or_else(|| iface.ipv4.first())
                })
                .map_or([0; 4], |ip| ip.addr);
            (local, MIB_IPROUTE_TYPE_DIRECT, MIB_IPROUTE_PROTO_LOCAL)
        };
        let manual_metric = tables::manual_metric(&route, ifaces);
        ForwardRow {
            dest: route.prefix,
            mask,
            next_hop,
            if_index: route.if_index,
            route_type,
            proto: if manual_metric.is_some() { MIB_IPROUTE_PROTO_NETMGMT } else { proto },
            metric1: manual_metric.unwrap_or(route.metric),
        }
    }).collect()
}

fn query_host_ipv4_routes(ifaces: &[HostInterface]) -> Result<Vec<ForwardRow>, u32> {
    let routes = super::nsi::routes::read_ipv4_routes(ifaces, false)?;
    Ok(legacy_ipv4_routes(ifaces, routes))
}

/// `GetIpForwardTable`: queries the real kernel IPv4 routing table (`sysctl` `NET_RT_DUMP`)
/// and serializes `MIB_IPFORWARDTABLE` + 56-byte `MIB_IPFORWARDROW` entries.
pub unsafe extern "win64" fn GetIpForwardTable(
    ip_forward_table: *mut u8,
    size: *mut u32,
    order: BOOL,
) -> u32 {
    if size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    let ifaces = match try_enumerate_host_interfaces() {
        Ok(interfaces) => interfaces,
        Err(error) => return error,
    };
    let mut rows = match query_host_ipv4_routes(&ifaces) {
        Ok(rows) => rows,
        Err(error) => return error,
    };

    if order != FALSE {
        rows.sort_by_key(|r| {
            (
                u32::from_be_bytes(r.dest),
                r.proto,
                u32::from_be_bytes(r.next_hop),
            )
        });
    }

    let Some(needed) = table_bytes(rows.len(), MIB_IPFORWARDROW_SIZE, 4) else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    let avail = size.read_unaligned() as usize;
    if ip_forward_table.is_null() || avail < needed {
        size.write_unaligned(needed as u32);
        return ERROR_INSUFFICIENT_BUFFER;
    }

    std::ptr::write_bytes(ip_forward_table, 0, needed);
    (ip_forward_table as *mut u32).write_unaligned(rows.len() as u32);

    for (idx, r) in rows.iter().enumerate() {
        let row = ip_forward_table.add(4 + idx * MIB_IPFORWARDROW_SIZE);
        write_ipv4_route(row, r);
    }

    ERROR_SUCCESS
}


// Keep one Windows MIB_IPFORWARDROW serializer for route lookup and enumeration.
unsafe fn write_ipv4_route(row: *mut u8, r: &ForwardRow) {
    (row.add(0x00) as *mut u32).write_unaligned(u32::from_ne_bytes(r.dest));
    (row.add(0x04) as *mut u32).write_unaligned(u32::from_ne_bytes(r.mask));
    (row.add(0x08) as *mut u32).write_unaligned(0); // dwForwardPolicy
    (row.add(0x0C) as *mut u32).write_unaligned(u32::from_ne_bytes(r.next_hop));
    (row.add(0x10) as *mut u32).write_unaligned(r.if_index);
    (row.add(0x14) as *mut u32).write_unaligned(r.route_type);
    (row.add(0x18) as *mut u32).write_unaligned(r.proto);
    (row.add(0x1C) as *mut u32).write_unaligned(0); // dwForwardAge
    (row.add(0x20) as *mut u32).write_unaligned(0); // dwForwardNextHopAS
    (row.add(0x24) as *mut u32).write_unaligned(r.metric1);
    (row.add(0x28) as *mut u32).write_unaligned(u32::MAX); // dwForwardMetric2
    (row.add(0x2C) as *mut u32).write_unaligned(u32::MAX); // dwForwardMetric3
    (row.add(0x30) as *mut u32).write_unaligned(u32::MAX); // dwForwardMetric4
    (row.add(0x34) as *mut u32).write_unaligned(u32::MAX); // dwForwardMetric5
}

fn best_ipv4_route<'a>(
    ifaces: &[HostInterface], routes: &'a [ForwardRow], dest: [u8; 4], source: Option<[u8; 4]>,
) -> Option<&'a ForwardRow> {
    routes.iter().filter_map(|route| {
        if route.route_type == 2 { // MIB_IPROUTE_TYPE_INVALID
            return None;
        }
        let iface = ifaces.iter().find(|iface| iface.index == route.if_index && iface.is_up())?;
        if source.is_some_and(|ip| !iface.ipv4.iter().any(|addr| addr.addr == ip)) {
            return None;
        }
        let prefix = route_match_prefix(dest, route.dest, route.mask)?;
        Some(((std::cmp::Reverse(prefix), route.metric1), route))
    }).min_by_key(|&(key, _)| key).map(|(_, route)| route)
}

/// GetBestRoute accepts network-order IPv4 addresses. A specified source
/// restricts candidate routes to interfaces that own that address.
pub unsafe extern "win64" fn GetBestRoute(dest: u32, source: u32, out: *mut u8) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let ifaces = match try_enumerate_host_interfaces() {
        Ok(interfaces) => interfaces,
        Err(error) => return error,
    };
    let routes = match query_host_ipv4_routes(&ifaces) {
        Ok(routes) => routes,
        Err(error) => return error,
    };
    let source = (source != 0).then(|| source.to_ne_bytes());
    let Some(row) = best_ipv4_route(&ifaces, &routes, dest.to_ne_bytes(), source) else {
        return 1232; // ERROR_HOST_UNREACHABLE
    };
    write_ipv4_route(out, row);
    ERROR_SUCCESS
}

type LegacyTableFn = unsafe extern "win64" fn(*mut u8, *mut u32, BOOL) -> u32;

// Wine 12.0-rc2 dlls/iphlpapi/iphlpapi_main.c uses up to five attempts
// when interfaces change between size negotiation and enumeration.
unsafe fn allocate_legacy_table(
    table: *mut *mut u8, order: BOOL, heap: HANDLE, flags: u32, query: LegacyTableFn,
) -> u32 {
    use crate::kernel32::memory::{HeapAlloc, HeapFree};
    if table.is_null() || heap.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    table.write_unaligned(std::ptr::null_mut());
    let mut size = 0;
    let mut status = query(std::ptr::null_mut(), &mut size, order);
    for _ in 0..5 {
        if status != ERROR_INSUFFICIENT_BUFFER {
            return status;
        }
        let buffer = HeapAlloc(heap, flags, size as usize);
        if buffer.is_null() {
            return err::ERROR_NOT_ENOUGH_MEMORY;
        }
        status = query(buffer.cast(), &mut size, order);
        if status == ERROR_SUCCESS {
            table.write_unaligned(buffer.cast());
            return status;
        }
        HeapFree(heap, flags & 1, buffer);
    }
    status
}

pub unsafe extern "win64" fn AllocateAndGetIfTableFromStack(
    table: *mut *mut u8, order: BOOL, heap: HANDLE, flags: u32,
) -> u32 {
    allocate_legacy_table(table, order, heap, flags, GetIfTable)
}

// iphlpapi.h, iptypes.h: unlike MIB tables, IP_INTERFACE_NAME_INFO_W2KSP1
// has a separate count and one row per IPv4 interface, not per address.
#[repr(C)]
struct InterfaceNameInfo {
    index: u32,
    media_type: u32,
    connection: u8,
    access: u8,
    reserved: [u8; 2],
    device_guid: GUID,
    interface_guid: GUID,
}
const _: () = assert!(size_of::<InterfaceNameInfo>() == 44);

pub unsafe extern "win64" fn NhpAllocateAndGetInterfaceInfoFromStack(
    table: *mut *mut u8, count: *mut u32, order: BOOL, heap: HANDLE, flags: u32,
) -> u32 {
    if table.is_null() || count.is_null() || heap.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    table.write_unaligned(std::ptr::null_mut());
    count.write_unaligned(0);
    let mut interfaces = match try_enumerate_host_interfaces() {
        Ok(interfaces) => interfaces,
        Err(error) => return error,
    };
    interfaces.retain(|iface| !iface.ipv4.is_empty());
    if interfaces.is_empty() {
        return ERROR_NO_DATA;
    }
    if order != FALSE {
        interfaces.sort_unstable_by_key(|iface| iface.index);
    }
    let Some(bytes) = table_bytes(interfaces.len(), size_of::<InterfaceNameInfo>(), 0) else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    let rows = crate::kernel32::memory::HeapAlloc(heap, flags, bytes).cast::<InterfaceNameInfo>();
    if rows.is_null() {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    for (i, iface) in interfaces.iter().enumerate() {
        rows.add(i).write_unaligned(InterfaceNameInfo {
            index: iface.index,
            media_type: iface.if_type,
            connection: 1, // NET_IF_CONNECTION_DEDICATED, as in write_if_row2
            access: iface.media().2 as u8,
            reserved: [0; 2],
            device_guid: crate::com::Guid::ZERO.to_win_guid(),
            interface_guid: iface.guid(),
        });
    }
    table.write_unaligned(rows.cast());
    count.write_unaligned(interfaces.len() as u32);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn AllocateAndGetIpAddrTableFromStack(
    table: *mut *mut u8, order: BOOL, heap: HANDLE, flags: u32,
) -> u32 {
    allocate_legacy_table(table, order, heap, flags, GetIpAddrTable)
}

pub unsafe extern "win64" fn AllocateAndGetIpForwardTableFromStack(
    table: *mut *mut u8, order: BOOL, heap: HANDLE, flags: u32,
) -> u32 {
    allocate_legacy_table(table, order, heap, flags, GetIpForwardTable)
}

pub unsafe extern "win64" fn GetTcpTable(table: *mut u8, size: *mut u32, order: BOOL) -> u32 {
    transport::tcp(table, size, order, WIN_AF_INET.into(), Some(2))
}

pub unsafe extern "win64" fn GetTcp6Table(table: *mut u8, size: *mut u32, order: BOOL) -> u32 {
    transport::tcp(table, size, order, WIN_AF_INET6.into(), Some(2))
}

pub unsafe extern "win64" fn GetTcpTable2(table: *mut u8, size: *mut u32, order: BOOL) -> u32 {
    transport::tcp(table, size, order, WIN_AF_INET.into(), None)
}

pub unsafe extern "win64" fn GetTcp6Table2(table: *mut u8, size: *mut u32, order: BOOL) -> u32 {
    transport::tcp(table, size, order, WIN_AF_INET6.into(), None)
}

pub unsafe extern "win64" fn GetUdpTable(table: *mut u8, size: *mut u32, order: BOOL) -> u32 {
    transport::udp(table, size, order, WIN_AF_INET.into(), 0)
}

pub unsafe extern "win64" fn GetUdp6Table(table: *mut u8, size: *mut u32, order: BOOL) -> u32 {
    transport::udp(table, size, order, WIN_AF_INET6.into(), 0)
}

pub unsafe extern "win64" fn GetExtendedTcpTable(
    table: *mut u8, size: *mut u32, order: BOOL, family: u32, class: u32, reserved: u32,
) -> u32 {
    if reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    transport::tcp(table, size, order, family, Some(class))
}

pub unsafe extern "win64" fn GetExtendedUdpTable(
    table: *mut u8, size: *mut u32, order: BOOL, family: u32, class: u32, reserved: u32,
) -> u32 {
    if reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    transport::udp(table, size, order, family, class)
}

pub unsafe extern "win64" fn AllocateAndGetTcpTableFromStack(
    table: *mut *mut u8, order: BOOL, heap: HANDLE, flags: u32,
) -> u32 {
    allocate_legacy_table(table, order, heap, flags, GetTcpTable)
}

pub unsafe extern "win64" fn AllocateAndGetUdpTableFromStack(
    table: *mut *mut u8, order: BOOL, heap: HANDLE, flags: u32,
) -> u32 {
    allocate_legacy_table(table, order, heap, flags, GetUdpTable)
}

pub unsafe extern "win64" fn AllocateAndGetTcpExTableFromStack(
    table: *mut *mut u8, order: BOOL, heap: HANDLE, flags: u32, family: u32,
) -> u32 {
    if table.is_null() || (family != WIN_AF_INET as u32 && family != WIN_AF_INET6 as u32) {
        return ERROR_INVALID_PARAMETER;
    }
    if family == WIN_AF_INET6 as u32 {
        log::warn!("iphlpapi: AllocateAndGetTcpExTableFromStack does not support IPv6");
        return err::ERROR_NOT_SUPPORTED;
    }
    allocate_legacy_table(table, order, heap, flags, transport::tcp_owner_pid)
}

pub unsafe extern "win64" fn GetOwnerModuleFromTcpEntry(
    entry: *const u8, class: u32, info: *mut u8, size: *mut u32,
) -> u32 {
    transport::owner_module(entry, WIN_AF_INET, class, info, size)
}

pub unsafe extern "win64" fn GetOwnerModuleFromTcp6Entry(
    entry: *const u8, class: u32, info: *mut u8, size: *mut u32,
) -> u32 {
    transport::owner_module(entry, WIN_AF_INET6, class, info, size)
}

pub unsafe extern "win64" fn GetIpNetTable(table: *mut u8, size: *mut u32, order: BOOL) -> u32 {
    netio::legacy_neighbours(table, size, order)
}

pub unsafe extern "win64" fn GetIpNetTable2(family: u16, table: *mut *mut u8) -> u32 {
    netio::neighbour_table(family, table)
}

pub unsafe extern "win64" fn AllocateAndGetIpNetTableFromStack(
    table: *mut *mut u8, order: BOOL, heap: HANDLE, flags: u32,
) -> u32 {
    allocate_legacy_table(table, order, heap, flags, GetIpNetTable)
}

pub unsafe extern "win64" fn GetIcmpStatistics(stats: *mut u8) -> u32 {
    stats::legacy_icmp(stats)
}

pub unsafe extern "win64" fn GetIcmpStatisticsEx(stats: *mut u8, family: u32) -> u32 {
    stats::write(stats, family, stats::icmp)
}

pub unsafe extern "win64" fn GetIpStatistics(stats: *mut u8) -> u32 {
    GetIpStatisticsEx(stats, WIN_AF_INET as u32)
}

pub unsafe extern "win64" fn GetIpStatisticsEx(stats: *mut u8, family: u32) -> u32 {
    stats::write(stats, family, stats::ip)
}

pub unsafe extern "win64" fn GetTcpStatistics(stats: *mut u8) -> u32 {
    GetTcpStatisticsEx(stats, WIN_AF_INET as u32)
}

pub unsafe extern "win64" fn GetTcpStatisticsEx(stats: *mut u8, family: u32) -> u32 {
    stats::write(stats, family, stats::tcp)
}

pub unsafe extern "win64" fn GetUdpStatistics(stats: *mut u8) -> u32 {
    GetUdpStatisticsEx(stats, WIN_AF_INET as u32)
}

pub unsafe extern "win64" fn GetUdpStatisticsEx(stats: *mut u8, family: u32) -> u32 {
    stats::write(stats, family, stats::udp)
}

pub unsafe extern "win64" fn GetAnycastIpAddressTable(family: u16, out: *mut *mut u8) -> u32 {
    netio::anycast_table(family, out)
}

pub unsafe extern "win64" fn NotifyAddrChange(handle: *mut HANDLE, ov: LPVOID) -> u32 {
    use super::nsi::*;
    NsiRequestChangeNotification(0, &NPI_MS_IPV4_MODULEID, NSI_IP_UNICAST_TABLE, ov, handle)
}

pub unsafe extern "win64" fn NotifyRouteChange(handle: *mut HANDLE, ov: LPVOID) -> u32 {
    use super::nsi::*;
    NsiRequestChangeNotification(0, &NPI_MS_IPV4_MODULEID, NSI_IP_FORWARD_TABLE, ov, handle)
}

/// Server 2003 x64 3790.2706 RVA 13d70. Either missing pointer selects
/// synchronous I/O. Only the guest IPv4 route table produces changes.
pub unsafe extern "win64" fn NotifyRouteChangeEx(
    handle: *mut HANDLE,
    ov: LPVOID,
    subset: BOOL,
) -> u32 {
    super::nsi::legacy_route_change(handle, ov, subset != 0)
}

pub unsafe extern "win64" fn CancelIPChangeNotify(ov: LPVOID) -> BOOL {
    let status = super::nsi::NsiCancelChangeNotification(ov);
    if status == ERROR_SUCCESS {
        TRUE
    } else {
        crate::teb::set_last_error(status);
        FALSE
    }
}

pub unsafe extern "win64" fn NotifyIpInterfaceChange(
    family: u16, callback: usize, context: LPVOID, initial: BOOLEAN, out: *mut HANDLE,
) -> u32 {
    changes::register(super::nsi::ChangeTable::Interfaces, family, callback, context, initial, out)
}

pub unsafe extern "win64" fn NotifyUnicastIpAddressChange(
    family: u16, callback: usize, context: LPVOID, initial: BOOLEAN, out: *mut HANDLE,
) -> u32 {
    changes::register(super::nsi::ChangeTable::Unicast, family, callback, context, initial, out)
}

pub unsafe extern "win64" fn NotifyRouteChange2(
    family: u16, callback: usize, context: LPVOID, initial: BOOLEAN, out: *mut HANDLE,
) -> u32 {
    changes::register(super::nsi::ChangeTable::Routes, family, callback, context, initial, out)
}

pub extern "win64" fn CancelMibChangeNotify2(handle: HANDLE) -> u32 {
    changes::cancel(handle)
}

pub unsafe extern "win64" fn GetUnicastIpAddressTable(family: u16, out: *mut *mut u8) -> u32 {
    netio::unicast_table(family, out)
}

pub unsafe extern "win64" fn GetUnicastIpAddressEntry(row: *mut u8) -> u32 {
    netio::unicast_entry(row).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn InitializeUnicastIpAddressEntry(row: *mut u8) {
    netio::init_unicast(row);
}

pub unsafe extern "win64" fn CreateUnicastIpAddressEntry(row: *const u8) -> u32 {
    netio::create_unicast_entry(row)
}

pub unsafe extern "win64" fn SetUnicastIpAddressEntry(row: *const u8) -> u32 {
    netio::set_unicast_entry(row)
}

pub unsafe extern "win64" fn DeleteUnicastIpAddressEntry(row: *const u8) -> u32 {
    netio::delete_unicast_entry(row)
}

pub unsafe extern "win64" fn GetIpInterfaceTable(family: u16, out: *mut *mut u8) -> u32 {
    netio::interface_table(family, out)
}

pub unsafe extern "win64" fn GetIpInterfaceEntry(row: *mut u8) -> u32 {
    netio::interface_entry(row).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn InitializeIpInterfaceEntry(row: *mut u8) {
    netio::init_interface(row);
}

pub unsafe extern "win64" fn SetIpInterfaceEntry(row: *const u8) -> u32 {
    netio::set_interface_entry(row)
}

pub unsafe extern "win64" fn GetIpForwardTable2(family: u16, out: *mut *mut u8) -> u32 {
    netio::route_table(family, out)
}

pub unsafe extern "win64" fn GetIpForwardEntry2(row: *mut u8) -> u32 {
    netio::route_entry(row).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn InitializeIpForwardEntry(row: *mut u8) {
    netio::init_route(row);
}

pub unsafe extern "win64" fn CreateIpForwardEntry2(row: *const u8) -> u32 {
    netio::create_route_entry2(row)
}

pub unsafe extern "win64" fn SetIpForwardEntry2(row: *const u8) -> u32 {
    netio::set_route_entry2(row)
}

pub unsafe extern "win64" fn DeleteIpForwardEntry2(row: *const u8) -> u32 {
    netio::delete_route_entry2(row)
}

pub unsafe extern "win64" fn GetIpNetEntry2(row: *mut u8) -> u32 {
    netio::neighbour_entry2(row)
}

pub unsafe extern "win64" fn CreateIpNetEntry2(row: *const u8) -> u32 {
    netio::create_neighbour_entry2(row)
}

pub unsafe extern "win64" fn SetIpNetEntry2(row: *const u8) -> u32 {
    netio::set_neighbour_entry2(row)
}

pub unsafe extern "win64" fn DeleteIpNetEntry2(row: *const u8) -> u32 {
    netio::delete_neighbour_entry2(row)
}

pub extern "win64" fn FlushIpNetTable2(family: u16, interface_index: u32) -> u32 {
    netio::flush_neighbour_table2(family, interface_index)
}

pub unsafe extern "win64" fn GetBestRoute2(
    luid: *const u64, index: u32, source: *const u8, destination: *const u8, options: u32,
    best_route: *mut u8, best_source: *mut u8,
) -> u32 {
    netio::best_route(luid, index, source, destination, options, best_route, best_source)
        .err().unwrap_or(ERROR_SUCCESS)
}

pub(super) fn sorted_address_indices(
    destinations: &[([u8; 16], u32)],
) -> Result<Vec<(usize, u32)>, u32> {
    netio::sorted_address_indices(destinations)
}

pub unsafe extern "win64" fn CreateSortedAddressPairs(
    sources: *const u8,
    source_count: u32,
    destinations: *const u8,
    destination_count: u32,
    options: u32,
    pairs: *mut *mut u8,
    pair_count: *mut u32,
) -> u32 {
    if !sources.is_null() || source_count != 0 || destinations.is_null()
        || destination_count > 500 || options != 0 || pairs.is_null() || pair_count.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    netio::sorted_pairs(destinations, destination_count as usize, pairs, pair_count)
        .map_or_else(|status| status, |()| ERROR_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{read_ansi_bytes_z, read_wide_z};
    use crate::misc::nsi::interfaces::{HostIpv4, HostIpv6};

    #[test]
    fn icmp_reply_parsers_check_size_and_consume_only_ipv4_count() {
        unsafe {
            let saved = crate::teb::last_error();
            type Parse = unsafe extern "win64" fn(*mut c_void, u32) -> u32;
            for (parse, size, status_off) in [
                (IcmpParseReplies as Parse, 40, 4),
                (Icmp6ParseReplies as Parse, 36, 28),
            ] {
                let mut buf = [0xa5u8; 42];
                let reply = buf.as_mut_ptr().add(1);
                assert_eq!(parse(std::ptr::null_mut(), size), 0);
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
                assert_eq!(parse(reply.cast(), size - 1), 0);
                assert_eq!(crate::teb::last_error(), IP_BUF_TOO_SMALL);
                assert_eq!(buf, [0xa5; 42]);

                let status = reply.add(status_off).cast::<u32>();
                status.write_unaligned(12345);
                let count = reply.add(14).cast::<u16>();
                count.write_unaligned(3);
                crate::teb::set_last_error(0xdeadbeef);
                if size == 40 {
                    assert_eq!(parse(reply.cast(), size), 3);
                    assert_eq!(count.read_unaligned(), 0);
                    assert_eq!(crate::teb::last_error(), 0xdeadbeef);
                }
                let before = buf;
                assert_eq!(parse(reply.cast(), size), 0);
                assert_eq!(crate::teb::last_error(), 12345);
                assert_eq!(buf, before);
                status.write_unaligned(0);
                crate::teb::set_last_error(0xdeadbeef);
                assert_eq!(parse(reply.cast(), size), u32::from(size == 36));
                assert_eq!(crate::teb::last_error(), if size == 36 { 0xdeadbeef } else { 0 });
                assert_eq!((buf[0], buf[size as usize + 1]), (0xa5, 0xa5));
            }
            crate::teb::set_last_error(saved);
        }
    }

    #[test]
    fn network_location_records_use_link_status_and_contiguous_masks() {
        let v6 = [0x20, 1, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9];
        let mut iface = HostInterface {
            name: "test0".to_owned(),
            index: 7,
            if_type: IF_TYPE_ETHERNET_CSMACD,
            flags: 0,
            mac: [0; 32],
            mac_len: 0,
            mtu: 1500,
            speed: 10_000_000_000,
            counters: [0; 18],
            ipv4: vec![
                HostIpv4 { addr: [192, 0, 2, 1], mask: [255, 255, 255, 0], prefix_len: 24 },
                HostIpv4 { addr: [192, 0, 2, 2], mask: [255, 0, 255, 0], prefix_len: 8 },
            ],
            ipv6: vec![
                HostIpv6 { addr: v6, scope_id: 0, prefix_len: 64, contiguous_mask: true },
                HostIpv6 { addr: v6, scope_id: 0, prefix_len: 48, contiguous_mask: false },
            ],
        };
        assert!(network_location_adapter(iface.clone()).is_none());
        iface.flags = libc::IFF_UP as u32;
        assert!(network_location_adapter(iface.clone()).is_none());
        iface.flags |= libc::IFF_RUNNING as u32;
        let row = network_location_adapter(iface.clone()).unwrap();
        assert_eq!(row.name, format!("{:?}", iface.guid()));
        assert_eq!((row.if_type, row.speed), (6, u32::MAX));
        assert_eq!(row.networks, [(std::net::IpAddr::from([192, 0, 2, 1]), 24), (v6.into(), 64)]);
        iface.flags |= libc::IFF_LOOPBACK as u32;
        assert!(network_location_adapter(iface).is_none());
    }

    #[test]
    fn interface_rows_share_identity_and_limit_each_physical_address_field() {
        let mut iface = HostInterface {
            name: "test0".to_owned(),
            index: 7,
            if_type: IF_TYPE_IEEE80211,
            flags: libc::IFF_UP as u32,
            mac: std::array::from_fn(|i| (i + 1) as u8),
            mac_len: 32,
            mtu: 1492,
            speed: 10_000_000_000,
            counters: std::array::from_fn(|i| (1u64 << 33) + 100 + i as u64),
            ..Default::default()
        };
        unsafe {
            let mut legacy = [0xa5; MIB_IFROW_SIZE + 2];
            let row = legacy.as_mut_ptr().add(1);
            write_if_row(row, &iface);
            let read = |offset| row.add(offset).cast::<u32>().read_unaligned();
            assert_eq!((read(0x20c), read(0x210)), (u32::MAX, 8));
            assert_eq!(std::slice::from_raw_parts(row.add(0x214), 8), &iface.mac[..8]);
            assert_eq!((read(0x21c), read(0x220)), (1, MIB_IF_OPER_STATUS_NON_OPERATIONAL));
            assert_eq!((read(0x228), read(0x240)), (100, 109));
            assert_eq!((legacy[0], legacy[MIB_IFROW_SIZE + 1]), (0xa5, 0xa5));

            iface.flags |= libc::IFF_RUNNING as u32;
            let mut modern = [0xa5; MIB_IF_ROW2_SIZE + 2];
            let row = modern.as_mut_ptr().add(1);
            write_if_row2(row, &iface, true);
            let read = |offset| row.add(offset).cast::<u32>().read_unaligned();
            let read64 = |offset| row.add(offset).cast::<u64>().read_unaligned();
            assert_eq!((read64(0), read(8)), (iface.luid(), iface.index));
            assert_eq!(row.add(12).cast::<GUID>().read_unaligned(), iface.guid());
            assert_eq!(read(1056), 32);
            for offset in [1060, 1092] {
                assert_eq!(std::slice::from_raw_parts(row.add(offset), 32), &iface.mac);
            }
            assert_eq!((read(1124), read(1136), read(1140), read(1144)), (1492, 16, 9, 2));
            assert_eq!(row.add(1152).read(), 0x05);
            assert_eq!((read(1156), read(1160), read(1164)), (1, 1, 1));
            assert_eq!(row.add(1168).cast::<GUID>().read_unaligned(), crate::misc::nsi::network_guid("test0", 7));
            assert_eq!((read64(1192), read64(1200)), (iface.speed, iface.speed));
            assert_eq!((read64(1208), read64(1344)), (iface.counters[0], iface.counters[17]));
            write_if_row2(row, &iface, false);
            assert_eq!(read64(1192), iface.speed);
            assert_eq!((read64(1208), read64(1344)), (0, 0));
            iface.flags &= !(libc::IFF_RUNNING as u32);
            write_if_row2(row, &iface, false);
            assert_eq!(row.add(1152).read(), 0x15);
            iface.flags |= (libc::IFF_LOOPBACK | libc::IFF_RUNNING) as u32;
            write_if_row2(row, &iface, false);
            assert_eq!(row.add(1152).read(), 0);
            assert_eq!((modern[0], modern[MIB_IF_ROW2_SIZE + 1]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn legacy_ipv4_interface_names_use_caller_heap_and_unaligned_outputs() {
        use crate::kernel32::memory::{HeapCreate, HeapDestroy, HeapFree, HeapSize};
        unsafe {
            let heap = HeapCreate(0, 0, 0);
            assert!(!heap.is_null());
            let mut out = [0x55u8; 14];
            let table = out.as_mut_ptr().add(1).cast::<*mut u8>();
            let count = out.as_mut_ptr().add(9).cast::<u32>();
            let query = NhpAllocateAndGetInterfaceInfoFromStack;
            assert_eq!(query(table, std::ptr::null_mut(), TRUE, heap, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(out, [0x55; 14]);
            assert_eq!(query(table, count, TRUE, heap, 8), ERROR_SUCCESS);
            assert_eq!((out[0], out[13]), (0x55, 0x55));
            let base = table.read_unaligned();
            let n = count.read_unaligned() as usize;
            assert!(n > 0 && !base.is_null());
            let bytes = HeapSize(heap, 0, base.cast());
            assert!(bytes != usize::MAX && bytes >= n * 44);
            let mut previous = 0;
            let mut loopback = false;
            for i in 0..n {
                let row = base.cast::<InterfaceNameInfo>().add(i).read_unaligned();
                assert!(row.index > previous);
                previous = row.index;
                if row.media_type == IF_TYPE_SOFTWARE_LOOPBACK {
                    assert_eq!(row.access, 1);
                    let mut luid = 0;
                    assert_eq!(ConvertInterfaceGuidToLuid(&row.interface_guid, &mut luid), ERROR_SUCCESS);
                    assert_eq!(luid, crate::misc::nsi::make_luid(row.media_type, row.index));
                    loopback = true;
                }
            }
            assert!(loopback);
            assert_eq!(HeapFree(heap, 0, base.cast()), TRUE);
            assert_eq!(HeapDestroy(heap), TRUE);
        }
    }

    #[test]
    fn ip_helper_exports_bind_typed_entry_points() {
        let dll = crate::builtin_dlls().iter().find(|dll| dll.name == "iphlpapi.dll").unwrap();
        use std::ptr::{null, null_mut};
        // LLVM can emit distinct addresses for a small function in different
        // codegen units. Verify both entry points by executing typed calls.
        macro_rules! binding {
            ($name:ident, $ty:ty) => {{
                let direct: $ty = $name;
                let symbol = stringify!($name);
                let found = dll.exports.iter().find(|e| e.name == symbol).expect(symbol);
                assert!(!found.ptr.0.is_null(), "{symbol}");
                (direct, std::mem::transmute::<*const (), $ty>(found.ptr.0))
            }};
        }
        macro_rules! check {
            ($name:ident, $ty:ty, ($($arg:expr),*), $expected:expr) => {{
                let (direct, resolved) = binding!($name, $ty);
                let result = direct($($arg),*);
                assert_eq!(result, $expected, stringify!($name));
                assert_eq!(resolved($($arg),*), result, stringify!($name));
            }};
        }
        type Open = extern "win64" fn() -> HANDLE;
        type Parse = unsafe extern "win64" fn(*mut c_void, u32) -> u32;
        type Pairs = unsafe extern "win64" fn(*const u8, u32, *const u8, u32, u32, *mut *mut u8, *mut u32) -> u32;
        type Extended = unsafe extern "win64" fn(*mut u8, *mut u32, BOOL, u32, u32, u32) -> u32;
        type Allocate = unsafe extern "win64" fn(*mut *mut u8, BOOL, HANDLE, u32) -> u32;
        type AllocateEx = unsafe extern "win64" fn(*mut *mut u8, BOOL, HANDLE, u32, u32) -> u32;
        type Owner = unsafe extern "win64" fn(*const u8, u32, *mut u8, *mut u32) -> u32;
        type Statistics = unsafe extern "win64" fn(*mut u8) -> u32;
        type StatisticsEx = unsafe extern "win64" fn(*mut u8, u32) -> u32;
        type FamilyTable = unsafe extern "win64" fn(u16, *mut *mut u8) -> u32;
        type Change = unsafe extern "win64" fn(*mut HANDLE, LPVOID) -> u32;
        type Notify = unsafe extern "win64" fn(u16, usize, LPVOID, BOOLEAN, *mut HANDLE) -> u32;
        const INVALID: u32 = ERROR_INVALID_PARAMETER;
        let saved = crate::teb::last_error();
        unsafe {
            check!(GetCurrentThreadCompartmentId, extern "win64" fn() -> u32, (), 1);
            type NetworkString = unsafe extern "win64" fn(*const u16, u32, *mut u8, *mut u16, *mut u8) -> u32;
            check!(ParseNetworkString, NetworkString, (null(), 1, null_mut(), null_mut(), null_mut()), INVALID);
            check!(GetBestInterface, unsafe extern "win64" fn(u32, *mut u32) -> u32, (0, null_mut()), INVALID);
            check!(GetBestInterfaceEx, unsafe extern "win64" fn(*const u8, *mut u32) -> u32, (null(), null_mut()), INVALID);
            let (direct, resolved) = binding!(GetAdapterOrderMap, unsafe extern "win64" fn() -> *mut u32);
            for order in [direct, resolved] {
                let map = order();
                assert!(!map.is_null());
                let count = map.read_unaligned() as usize;
                assert_ne!(count, 0); // IPv4 loopback exists even on offline hosts.
                assert!((1..=count).all(|index| map.add(index).read_unaligned() != 0));
                assert!(crate::kernel32::memory::LocalFree(map.cast()).is_null());
            }
            let (_, close) = binding!(IcmpCloseHandle, extern "win64" fn(HANDLE) -> BOOL);
            for (direct, resolved) in [binding!(IcmpCreateFile, Open), binding!(Icmp6CreateFile, Open)] {
                for open in [direct, resolved] {
                    let h = open();
                    if h == INVALID_HANDLE_VALUE {
                        assert!(matches!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED | err::ERROR_NOT_SUPPORTED));
                    } else {
                        assert_eq!(close(h), TRUE);
                        assert_eq!(IcmpCloseHandle(h), FALSE);
                    }
                }
            }
            check!(IcmpParseReplies, Parse, (null_mut(), 0), 0);
            check!(Icmp6ParseReplies, Parse, (null_mut(), 0), 0);
            check!(GetNetworkParams, unsafe extern "win64" fn(*mut u8, *mut u32) -> u32, (null_mut(), null_mut()), INVALID);
            check!(GetPerAdapterInfo, unsafe extern "win64" fn(u32, *mut u8, *mut u32) -> u32, (0, null_mut(), null_mut()), INVALID);
            check!(CreateSortedAddressPairs, Pairs, (null(), 0, null(), 0, 0, null_mut(), null_mut()), INVALID);
            check!(GetTcpTable, LegacyTableFn, (null_mut(), null_mut(), FALSE), INVALID);
            check!(GetTcp6Table, LegacyTableFn, (null_mut(), null_mut(), FALSE), INVALID);
            check!(GetTcpTable2, LegacyTableFn, (null_mut(), null_mut(), FALSE), INVALID);
            check!(GetTcp6Table2, LegacyTableFn, (null_mut(), null_mut(), FALSE), INVALID);
            check!(GetUdpTable, LegacyTableFn, (null_mut(), null_mut(), FALSE), INVALID);
            check!(GetUdp6Table, LegacyTableFn, (null_mut(), null_mut(), FALSE), INVALID);
            check!(GetExtendedTcpTable, Extended, (null_mut(), null_mut(), FALSE, 2, 0, 0), INVALID);
            check!(GetExtendedUdpTable, Extended, (null_mut(), null_mut(), FALSE, 2, 0, 0), INVALID);
            check!(AllocateAndGetTcpTableFromStack, Allocate, (null_mut(), FALSE, null_mut(), 0), INVALID);
            check!(AllocateAndGetUdpTableFromStack, Allocate, (null_mut(), FALSE, null_mut(), 0), INVALID);
            check!(AllocateAndGetTcpExTableFromStack, AllocateEx, (null_mut(), FALSE, null_mut(), 0, 2), INVALID);
            check!(GetOwnerModuleFromTcpEntry, Owner, (null(), 0, null_mut(), null_mut()), INVALID);
            check!(GetOwnerModuleFromTcp6Entry, Owner, (null(), 0, null_mut(), null_mut()), INVALID);
            check!(GetIpNetTable, LegacyTableFn, (null_mut(), null_mut(), FALSE), INVALID);
            check!(GetIpNetTable2, FamilyTable, (2, null_mut()), INVALID);
            check!(AllocateAndGetIpNetTableFromStack, Allocate, (null_mut(), FALSE, null_mut(), 0), INVALID);
            check!(GetIcmpStatistics, Statistics, (null_mut()), INVALID);
            check!(GetIcmpStatisticsEx, StatisticsEx, (null_mut(), 2), INVALID);
            check!(GetIpStatistics, Statistics, (null_mut()), INVALID);
            check!(GetIpStatisticsEx, StatisticsEx, (null_mut(), 2), INVALID);
            check!(GetTcpStatistics, Statistics, (null_mut()), INVALID);
            check!(GetTcpStatisticsEx, StatisticsEx, (null_mut(), 2), INVALID);
            check!(GetUdpStatistics, Statistics, (null_mut()), INVALID);
            check!(GetUdpStatisticsEx, StatisticsEx, (null_mut(), 2), INVALID);
            check!(GetAnycastIpAddressTable, FamilyTable, (23, null_mut()), INVALID);
            let mut bad_event: crate::kernel32::file::OVERLAPPED = std::mem::zeroed();
            bad_event.h_event = INVALID_HANDLE_VALUE;
            let ov = std::ptr::addr_of_mut!(bad_event).cast();
            check!(NotifyAddrChange, Change, (null_mut(), ov), err::ERROR_INVALID_HANDLE);
            check!(NotifyRouteChange, Change, (null_mut(), ov), err::ERROR_INVALID_HANDLE);
            check!(CancelIPChangeNotify, unsafe extern "win64" fn(LPVOID) -> BOOL, (null_mut()), FALSE);
            check!(NotifyIpInterfaceChange, Notify, (2, 0, null_mut(), 0, null_mut()), INVALID);
            check!(NotifyUnicastIpAddressChange, Notify, (2, 0, null_mut(), 0, null_mut()), INVALID);
            check!(NotifyRouteChange2, Notify, (2, 0, null_mut(), 0, null_mut()), INVALID);
            check!(CancelMibChangeNotify2, extern "win64" fn(HANDLE) -> u32, (null_mut()), INVALID);
        }
        crate::teb::set_last_error(saved);
    }

    #[test]
    fn legacy_table_allocations_use_the_callers_heap_and_unaligned_output() {
        unsafe {
            use crate::kernel32::memory::{HeapCreate, HeapDestroy, HeapFree, HeapSize};
            let heap = HeapCreate(0, 0, 0);
            assert!(!heap.is_null());
            type Allocate = unsafe extern "win64" fn(*mut *mut u8, BOOL, HANDLE, u32) -> u32;
            for (allocate, stride) in [
                (AllocateAndGetIfTableFromStack as Allocate, MIB_IFROW_SIZE),
                (AllocateAndGetIpAddrTableFromStack as Allocate, MIB_IPADDRROW_SIZE),
                (AllocateAndGetIpForwardTableFromStack as Allocate, MIB_IPFORWARDROW_SIZE),
                (AllocateAndGetTcpTableFromStack as Allocate, MIB_TCPROW_SIZE),
                (AllocateAndGetUdpTableFromStack as Allocate, MIB_UDPROW_SIZE),
            ] {
                assert_eq!(allocate(std::ptr::null_mut(), FALSE, heap, 0), ERROR_INVALID_PARAMETER);
                let mut bytes = [0xa5u8; 10];
                let out = bytes.as_mut_ptr().add(1).cast::<*mut u8>();
                assert_eq!(allocate(out, TRUE, heap, crate::heap::HEAP_ZERO_MEMORY), 0);
                let table = out.read_unaligned();
                let count = table.cast::<u32>().read_unaligned() as usize;
                assert!(HeapSize(heap, 0, table.cast()) >= 4 + count * stride);
                assert_eq!(HeapFree(heap, 0, table.cast()), TRUE);
                assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            }
            let mut table = std::ptr::null_mut();
            assert_eq!(AllocateAndGetTcpExTableFromStack(&mut table, TRUE, heap, 0, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(AllocateAndGetTcpExTableFromStack(&mut table, TRUE, heap, 0, 23), err::ERROR_NOT_SUPPORTED);
            assert_eq!(AllocateAndGetTcpExTableFromStack(&mut table, TRUE, heap, 0, 2), ERROR_SUCCESS);
            let count = table.cast::<u32>().read_unaligned() as usize;
            assert!(HeapSize(heap, 0, table.cast()) >= 4 + count * 24);
            assert_eq!(HeapFree(heap, 0, table.cast()), TRUE);
            assert_eq!(HeapDestroy(heap), TRUE);
        }
    }

    #[test]
    fn legacy_table_sizes_are_checked_and_success_preserves_oversized_capacity() {
        assert_eq!(table_bytes(usize::MAX, 2, 4), None);
        assert_eq!(table_bytes(1, 1, u32::MAX as usize), None);
        assert_eq!(table_bytes(1, 8, 4), Some(12));
        unsafe {
            for (query, stride) in [
                (GetIfTable as LegacyTableFn, MIB_IFROW_SIZE),
                (GetIpAddrTable as LegacyTableFn, MIB_IPADDRROW_SIZE),
                (GetIpForwardTable as LegacyTableFn, MIB_IPFORWARDROW_SIZE),
            ] {
                let mut sizes = [0xa5u8; 6];
                let size = sizes.as_mut_ptr().add(1).cast::<u32>();
                size.write_unaligned(0);
                assert_eq!(query(std::ptr::null_mut(), size, TRUE), ERROR_INSUFFICIENT_BUFFER);
                let capacity = size.read_unaligned() + 4096;
                let mut bytes = vec![0xa5u8; capacity as usize + 2];
                let table = bytes.as_mut_ptr().add(1);
                size.write_unaligned(capacity);
                assert_eq!(query(table, size, TRUE), ERROR_SUCCESS);
                let written = 4 + table.cast::<u32>().read_unaligned() as usize * stride;
                assert!(written <= capacity as usize);
                assert_eq!(size.read_unaligned(), capacity);
                assert_eq!((sizes[0], sizes[5], bytes[0]), (0xa5, 0xa5, 0xa5));
                assert!(bytes[1 + written..].iter().all(|v| *v == 0xa5));
            }
        }
    }

    #[test]
    fn best_interface_ex_uses_netio_route_and_preserves_output_for_invalid_scopes() {
        unsafe {
            let mut bytes = [0xa5u8; 6];
            let out = bytes.as_mut_ptr().add(1).cast::<u32>();
            let mut storage = [0u8; 29];
            let address = storage.as_mut_ptr().add(1);
            address.cast::<u16>().write_unaligned(WIN_AF_INET6);
            address.add(8).cast::<[u8; 16]>().write_unaligned(std::net::Ipv6Addr::LOCALHOST.octets());
            address.add(24).cast::<u32>().write_unaligned(u32::MAX);
            assert_eq!(GetBestInterfaceEx(address, out), ERROR_INVALID_PARAMETER);
            assert_eq!(bytes, [0xa5; 6]);
            address.add(24).cast::<u32>().write_unaligned(0);
            assert_eq!(GetBestInterfaceEx(address, out), ERROR_SUCCESS);
            let index = out.read_unaligned();
            assert!(try_enumerate_host_interfaces().unwrap().iter().any(|iface| iface.is_loopback() && iface.index == index));
            assert_eq!(GetBestInterface(u32::from_ne_bytes([127, 0, 0, 1]), out), ERROR_SUCCESS);
            assert_eq!(out.read_unaligned(), index);
            assert_eq!((bytes[0], bytes[5]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn route_lookup_selects_longest_prefix_then_metric_and_honors_source() {
        unsafe {
            let ifaces = enumerate_host_interfaces();
            let lo = ifaces.iter().find(|iface| iface.is_loopback() && iface.is_up()).unwrap();
            let base = ForwardRow {
                dest: [0; 4], mask: [0; 4], next_hop: [0; 4], if_index: lo.index,
                route_type: MIB_IPROUTE_TYPE_DIRECT, proto: MIB_IPROUTE_PROTO_LOCAL, metric1: 1,
            };
            let subnet = ForwardRow { dest: [127, 0, 0, 0], mask: [255, 0, 0, 0], metric1: 70, ..base };
            let best = ForwardRow { metric1: 30, ..subnet };
            let invalid = ForwardRow { route_type: 2, metric1: 1, ..subnet };
            let rows = [base, subnet, best, invalid];
            let local = [127, 0, 0, 1];
            assert_eq!(best_ipv4_route(&ifaces, &rows, local, Some(local)), Some(&best));
            assert_eq!(best_ipv4_route(&ifaces, &rows, local, Some([192, 0, 2, 8])), None);
            let mut bytes = [0xa5u8; MIB_IPFORWARDROW_SIZE + 2];
            let out = bytes.as_mut_ptr().add(1);
            assert_eq!(GetBestRoute(0, 0, std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(GetBestRoute(u32::from_ne_bytes(local), 0, out), ERROR_SUCCESS);
            assert_eq!(out.add(16).cast::<u32>().read_unaligned(), lo.index);
            assert_eq!((bytes[0], bytes[MIB_IPFORWARDROW_SIZE + 1]), (0xa5, 0xa5));
        }
    }


    #[test]
    fn masks_roundtrip_in_network_order_and_reject_holes() {
        unsafe {
            let mut bytes = [0xa5u8; 6];
            let mask = bytes.as_mut_ptr().add(1).cast::<u32>();
            for bits in 0..=32 {
                assert_eq!(ConvertLengthToIpv4Mask(bits, mask), ERROR_SUCCESS);
                let mut value = 255;
                assert_eq!(ConvertIpv4MaskToLength(mask.read_unaligned(), &mut value), ERROR_SUCCESS);
                assert_eq!(u32::from(value), bits);
                if bits == 17 {
                    assert_eq!(&bytes[1..5], &[255, 255, 128, 0]);
                }
            }
            let mut value = 255;
            assert_eq!(ConvertIpv4MaskToLength(0xff00_ff00u32.to_be(), &mut value), ERROR_INVALID_PARAMETER);
            assert_eq!(value, 255);
            assert_eq!(ConvertLengthToIpv4Mask(33, mask), ERROR_INVALID_PARAMETER);
            assert_eq!(mask.read_unaligned(), u32::MAX);
            assert_eq!((bytes[0], bytes[5]), (0xa5, 0xa5));
            assert_eq!(GetFriendlyIfIndex(0xff12_3456), 0x0012_3456);
        }
    }

    #[test]
    fn unmapped_string_inputs_cannot_become_adapter_identifiers_or_addresses() {
        unsafe {
            let bad = 1usize as *const u16;
            let mut info = [0xa5u8; 528];
            let mut port = 42;
            let mut bits = 7;
            assert_eq!(
                ParseNetworkString(bad, 1, info.as_mut_ptr(), &mut port, &mut bits),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(&info[..4], &[0; 4]);
            assert!(info[4..].iter().all(|&b| b == 0xa5));
            assert_eq!((port, bits), (42, 7));
            let mut id = 42;
            let mut luid = 43;
            assert_eq!(GetAdapterIndex(bad, &mut id), ERROR_INVALID_PARAMETER);
            assert_eq!(id, 42);
            assert_eq!(ConvertInterfaceAliasToLuid(bad, &mut luid), ERROR_INVALID_PARAMETER);
            assert_eq!(luid, 43);
            assert_eq!(ConvertInterfaceNameToLuidW(bad, &mut luid), err::ERROR_INVALID_NAME);
            assert_eq!(luid, 0);
            assert_eq!(ConvertInterfaceNameToLuidA(bad.cast(), &mut luid), err::ERROR_INVALID_NAME);
            assert_eq!(if_nametoindex(bad.cast()), 0);
            let mut guid = [0xa5u8; 16];
            assert_eq!(ConvertStringToGuidW(bad, guid.as_mut_ptr().cast()), ERROR_INVALID_PARAMETER);
            assert_eq!(guid, [0xa5u8; 16]);
        }
    }

    #[test]
    fn network_string_checks_full_ipv6_services_and_bounded_utf16() {
        unsafe {
            let mut bytes = [0xa5u8; 530];
            let info = bytes.as_mut_ptr().add(1);
            let mut port = 0x1234;
            let mut bits = 0x56;
            let long = format!("1.2.3.4:{}1x", "0".repeat(254));
            for (text, mode) in [
                (crate::strings::to_wide_z(&long), 2),
                (vec![b'x' as u16, 0xd800, 0], 0x100),
                (crate::strings::to_wide_z("bad\tname"), 0x100),
                (crate::strings::to_wide_z("2001:db8::1:443"), 0x40),
                (crate::strings::to_wide_z("2001:db8:0:0:0:0:0:1:0"), 0x40),
                (crate::strings::to_wide_z("2001:db8:0:0:0:0:0:1%7:80"), 0x40),
            ] {
                assert_eq!(ParseNetworkString(text.as_ptr(), mode, info, &mut port, &mut bits), ERROR_INVALID_PARAMETER);
                assert_eq!(info.cast::<u32>().read_unaligned(), 0);
                assert!(bytes[5..].iter().all(|&v| v == 0xa5));
                assert_eq!((port, bits), (0x1234, 0x56));
            }
            let text = crate::strings::to_wide_z("2001:0db8:0000:0000:0000:0000:0000:0001:8080");
            #[repr(align(4096))]
            struct Pages([u8; 8192]);
            let mut pages = Pages([0xa5; 8192]);
            // Split the first WCHAR, then the terminator, across guest pages.
            for offset in [4095, 4095 - 2 * (text.len() - 1)] {
                let input = pages.0.as_mut_ptr().add(offset).cast::<u16>();
                for (i, unit) in text.iter().copied().enumerate() {
                    input.add(i).write_unaligned(unit);
                }
                assert_eq!(ParseNetworkString(input, 0x40, info, &mut port, &mut bits), ERROR_SUCCESS);
            }
            assert_eq!(info.cast::<u32>().read_unaligned(), 3);
            assert_eq!(info.add(4).cast::<u16>().read_unaligned(), WIN_AF_INET6);
            assert_eq!(info.add(6).cast::<u16>().read_unaligned(), 8080u16.to_be());
            let address = info.add(12).cast::<[u8; 16]>().read_unaligned();
            assert_eq!(std::net::Ipv6Addr::from(address).to_string(), "2001:db8::1");
            assert_eq!(info.add(28).cast::<u32>().read_unaligned(), 0);
            assert_eq!((port, bits), (8080, 255));
            assert_eq!((bytes[0], bytes[529]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn network_string_supports_numeric_named_and_prefix_forms() {
        unsafe {
            let mut bytes = [0x99u8; 530];
            let info = bytes.as_mut_ptr().add(1);
            let mut port_bytes = [0x99u8; 4];
            let port = port_bytes.as_mut_ptr().add(1).cast::<u16>();
            let mut bits = 0x99;
            for (text, mode) in [
                ("1.2.3", 1), ("1.2.3.4:22", 1), ("1.2.3.4:0", 2), ("1.2.3.4:65536", 2),
                ("1.2.3.4/33", 4), ("example.org:22", 2), ("fe80::1%3", 0x10),
                ("[fe80::1%0]:123", 0x40), ("[::1]:0", 0x20), ("2001:db8::/129", 0x80),
            ] {
                let w = crate::strings::to_wide_z(text);
                assert_eq!(ParseNetworkString(w.as_ptr(), mode, info, port, &mut bits), ERROR_INVALID_PARAMETER, "{text}");
                assert_eq!(info.cast::<u32>().read_unaligned(), 0);
                assert!(bytes[5..].iter().all(|v| *v == 0x99));
                assert_eq!((port.read_unaligned(), bits), (0x9999, 0x99));
            }
            let v4 = crate::strings::to_wide_z("1.2.3.4:22");
            assert_eq!(ParseNetworkString(v4.as_ptr(), u32::MAX, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()), 0);
            assert_eq!(ParseNetworkString(v4.as_ptr(), 2, info, port, &mut bits), 0);
            assert_eq!(info.cast::<u32>().read_unaligned(), 2);
            assert_eq!(&bytes[5..13], &[2, 0, 0, 22, 1, 2, 3, 4]);
            assert_eq!((port.read_unaligned(), bits), (22, 255));
            let v6 = crate::strings::to_wide_z("[fe80::1%42]:65535");
            assert_eq!(ParseNetworkString(v6.as_ptr(), 0x20, info, port, &mut bits), 0);
            assert_eq!(info.cast::<u32>().read_unaligned(), 3);
            assert_eq!(info.add(28).cast::<u32>().read_unaligned(), 42);
            assert_eq!((port.read_unaligned(), bits), (65535, 255));
            let network = crate::strings::to_wide_z("192.168.100/24");
            assert_eq!(ParseNetworkString(network.as_ptr(), 4, info, port, &mut bits), 0);
            assert_eq!(&bytes[9..13], &[192, 168, 100, 0]);
            assert_eq!((port.read_unaligned(), bits), (0, 24));
            let dns = crate::strings::to_wide_z("example.org:443");
            assert_eq!(ParseNetworkString(dns.as_ptr(), 0x200, info, port, &mut bits), 0);
            assert_eq!(info.cast::<u32>().read_unaligned(), 1);
            assert_eq!(read_wide_z(info.add(4).cast(), 256), "example.org");
            assert_eq!(read_wide_z(info.add(516).cast(), 6), "443");
            assert_eq!((port.read_unaligned(), bits), (443, 255));
            assert_eq!((bytes[0], bytes[529]), (0x99, 0x99));
        }
    }

    #[test]
    fn interface_names_and_guids_are_strict_and_unaligned_safe() {
        unsafe {
            let mut slots = [0xa5u8; 26];
            let luid = slots.as_mut_ptr().add(1).cast::<u64>();
            let guid = slots.as_mut_ptr().add(9).cast::<GUID>();
            let mut name = [0u8; 48];
            for (text, kind) in [("iftype321_42", 321), ("ethernet_42", 6), ("loopback_42", 24)] {
                let wide = crate::strings::to_wide_z(text);
                assert_eq!(ConvertInterfaceNameToLuidW(wide.as_ptr(), luid), 0);
                assert_eq!(luid.read_unaligned(), super::super::nsi::make_luid(kind, 42));
                assert_eq!(ConvertInterfaceLuidToNameA(luid, name.as_mut_ptr(), text.len()), ERROR_INSUFFICIENT_BUFFER);
                assert_eq!(ConvertInterfaceLuidToNameA(luid, name.as_mut_ptr(), name.len()), 0);
                assert_eq!(&name[..text.len()], text.as_bytes());
                assert_eq!(ConvertInterfaceNameToLuidA(name.as_ptr(), luid), 0);
            }
            assert_eq!(ConvertInterfaceNameToLuidA(b"iftype6_16777216\0".as_ptr(), luid), err::ERROR_INVALID_NAME);
            assert_eq!(luid.read_unaligned(), 0);
            let text = "{01234567-89AB-CDEF-0123-456789ABCDEF}";
            let wide = crate::strings::to_wide_z(text);
            assert_eq!(ConvertStringToGuidW(wide.as_ptr(), guid), ERROR_SUCCESS);
            assert_eq!(ConvertGuidToStringA(guid, name.as_mut_ptr(), 38), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(ConvertGuidToStringA(guid, name.as_mut_ptr(), 39), 0);
            assert_eq!(&name[..38], text.as_bytes());
            let mut wide_buf = [0u8; 80];
            let out = wide_buf.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(ConvertGuidToStringW(guid, out, 39), 0);
            assert_eq!(read_wide_z(out, 39), text);
            assert_eq!(ConvertStringToGuidW(wide.as_ptr().add(1), guid), ERROR_INVALID_PARAMETER);
            assert_eq!((slots[0], slots[25]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn loopback_alias_index_and_rows_use_the_same_interface_identity() {
        unsafe {
            let lo = enumerate_host_interfaces().into_iter().find(HostInterface::is_loopback).expect("loopback");
            let mut luid = 0;
            let mut index = 0;
            let mut alias = [0u16; 257];
            let mut guid = crate::com::Guid::ZERO.to_win_guid();
            assert_eq!(ConvertInterfaceIndexToLuid(lo.index, &mut luid), 0);
            assert_eq!(ConvertInterfaceLuidToIndex(&luid, &mut index), 0);
            assert_eq!(index, lo.index);
            assert_eq!(ConvertInterfaceLuidToGuid(&luid, &mut guid), 0);
            let mut interface = [0i8; IF_MAX_STRING_SIZE + 1];
            assert_eq!(if_indextoname(index, interface.as_mut_ptr()), interface.as_mut_ptr());
            assert_eq!(if_nametoindex(interface.as_ptr()), lo.index);
            for name in [lo.name.clone(), format!("{guid:?}"), format!("{guid:?}").to_ascii_lowercase()] {
                let cstr = std::ffi::CString::new(name).unwrap();
                assert_eq!(if_nametoindex(cstr.as_ptr()), lo.index);
            }
            assert_eq!(if_nametoindex([1i8; IF_MAX_STRING_SIZE].as_ptr()), 0);
            let mut back = 0;
            assert_eq!(ConvertInterfaceGuidToLuid(&guid, &mut back), 0);
            assert_eq!(back, luid);
            assert_eq!(ConvertInterfaceLuidToAlias(&luid, alias.as_mut_ptr(), alias.len()), 0);
            assert_eq!(read_wide_z(alias.as_ptr(), alias.len()), lo.name);
            assert_eq!(ConvertInterfaceAliasToLuid(alias.as_ptr(), &mut back), 0);
            assert_eq!(back, luid);
            let mut bytes = [0xa5u8; MIB_IF_ROW2_SIZE + 2];
            let row = bytes.as_mut_ptr().add(1);
            row.cast::<u64>().write_unaligned(luid);
            assert_eq!(GetIfEntry2Ex(1, row), ERROR_INVALID_PARAMETER);
            assert_eq!(GetIfEntry2Ex(2, row), ERROR_SUCCESS);
            assert!(bytes[1209..1353].iter().all(|v| *v == 0));
            row.add(0x200).cast::<u32>().write_unaligned(index);
            assert_eq!(GetIfEntry(row), ERROR_SUCCESS);
            index = 0;
            assert_eq!(GetAdapterIndex(row.cast(), &mut index), ERROR_SUCCESS);
            assert_eq!(index, lo.index);
        }
    }

    #[test]
    fn if_table2_and_entry_share_indices_and_accept_unaligned_output() {
        unsafe {
            let mut slot = [0u8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(GetIfTable2Ex(3, out), ERROR_INVALID_PARAMETER);
            assert_eq!(GetIfTable2(std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            for level in 0..=2 {
                assert_eq!(GetIfTable2Ex(level, out), ERROR_SUCCESS);
                let table = out.read_unaligned();
                let count = table.cast::<u32>().read_unaligned() as usize;
                let lo = (0..count)
                    .map(|i| table.add(8 + i * MIB_IF_ROW2_SIZE))
                    .find(|r| r.add(1128).cast::<u32>().read_unaligned() == IF_TYPE_SOFTWARE_LOOPBACK)
                    .expect("loopback row");
                let index = lo.add(8).cast::<u32>().read_unaligned();
                let luid = lo.cast::<u64>().read_unaligned();
                assert_ne!(index, 0);
                assert_ne!(luid, 0);
                if level == 2 {
                    assert!(std::slice::from_raw_parts(lo.add(1208), 144).iter().all(|&b| b == 0));
                }
                FreeMibTable(table.cast());
                let mut bytes = [0u8; MIB_IF_ROW2_SIZE + 2];
                let row = bytes.as_mut_ptr().add(1);
                assert_eq!(GetIfEntry2(row), ERROR_INVALID_PARAMETER);
                row.add(8).cast::<u32>().write_unaligned(u32::MAX);
                assert_eq!(GetIfEntry2(row), 2); // ERROR_FILE_NOT_FOUND
                row.add(8).cast::<u32>().write_unaligned(index);
                assert_eq!(GetIfEntry2(row), ERROR_SUCCESS);
                assert_eq!(row.cast::<u64>().read_unaligned(), luid);
                row.add(8).cast::<u32>().write_unaligned(u32::MAX);
                assert_eq!(GetIfEntry2(row), ERROR_SUCCESS);
                assert_eq!(row.add(8).cast::<u32>().read_unaligned(), index);
                assert_ne!(row.add(28).cast::<u16>().read_unaligned(), 0);
                assert_eq!((bytes[0], bytes[MIB_IF_ROW2_SIZE + 1]), (0, 0));
            }
            assert_eq!((slot[0], slot[9]), (0, 0));
        }
    }

    #[test]
    fn get_adapters_addresses_enumerates_live_interfaces_and_checks_overflow() {
        unsafe {
            let mut sz: u32 = 0;
            let rc = GetAdaptersAddresses(WIN_AF_UNSPEC as u32, 0, std::ptr::null_mut(), std::ptr::null_mut(), &mut sz);
            assert_eq!(rc, ERROR_BUFFER_OVERFLOW);
            assert!(sz >= IP_ADAPTER_ADDRESSES_LH_SIZE as u32);

            // Buffer smaller than required must also report ERROR_BUFFER_OVERFLOW.
            let mut tiny = vec![0u8; 32];
            let mut tiny_sz: u32 = 32;
            let rc2 = GetAdaptersAddresses(
                WIN_AF_UNSPEC as u32,
                0,
                std::ptr::null_mut(),
                tiny.as_mut_ptr() as *mut c_void,
                &mut tiny_sz,
            );
            assert_eq!(rc2, ERROR_BUFFER_OVERFLOW);
            assert!(tiny_sz >= IP_ADAPTER_ADDRESSES_LH_SIZE as u32);

            let mut buf = vec![0u8; tiny_sz as usize + 4096];
            let mut out_sz = buf.len() as u32;
            let rc3 = GetAdaptersAddresses(
                WIN_AF_UNSPEC as u32,
                0,
                std::ptr::null_mut(),
                buf.as_mut_ptr() as *mut c_void,
                &mut out_sz,
            );
            assert_eq!(rc3, ERROR_SUCCESS);

            // Walk linked list and verify at least one adapter (e.g. lo0) has valid index & IPv4 127.0.0.1.
            let mut cur = buf.as_ptr();
            let mut count = 0usize;
            let mut saw_loopback = false;
            while !cur.is_null() {
                count += 1;
                let len = (cur.add(0x000) as *const u32).read_unaligned();
                assert_eq!(len as usize, IP_ADAPTER_ADDRESSES_LH_SIZE);
                let if_index = (cur.add(0x004) as *const u32).read_unaligned();
                assert_ne!(if_index, 0);
                let name_ptr = (cur.add(0x010) as *const *const libc::c_char).read_unaligned();
                assert!(!name_ptr.is_null());
                let adapter_id = read_ansi_bytes_z(name_ptr.cast(), 39);
                assert_eq!(adapter_id.len(), 38);
                let luid = cur.add(0xe0).cast::<u64>().read_unaligned();
                let iface = interface_by_luid(luid).unwrap();
                assert!(adapter_id == adapter_name(&iface).as_bytes());
                let os_idx = if_nametoindex(name_ptr);
                assert_eq!(os_idx, if_index);

                let mut ua = (cur.add(0x018) as *const *const u8).read_unaligned();
                while !ua.is_null() {
                    let sa = (ua.add(0x10) as *const *const u8).read_unaligned();
                    let sa_len = (ua.add(0x18) as *const i32).read_unaligned();
                    assert!(!sa.is_null());
                    let fam = (sa as *const u16).read_unaligned();
                    if fam == WIN_AF_INET {
                        assert_eq!(sa_len, 16);
                        let mut ip = [0u8; 4];
                        std::ptr::copy_nonoverlapping(sa.add(4), ip.as_mut_ptr(), 4);
                        if ip == [127, 0, 0, 1] {
                            saw_loopback = true;
                        }
                    } else if fam == WIN_AF_INET6 {
                        assert_eq!(sa_len, 28);
                    }
                    ua = (ua.add(0x08) as *const *const u8).read_unaligned();
                }

                cur = (cur.add(0x008) as *const *const u8).read_unaligned();
            }
            assert!(count >= 1);
            assert!(saw_loopback, "expected 127.0.0.1 loopback in GetAdaptersAddresses");
        }
    }

    #[test]
    fn get_adapters_info_if_table_ip_addr_table_and_best_interface() {
        unsafe {
            // GetAdaptersInfo
            let mut info_sz = 0u32;
            let rc = GetAdaptersInfo(std::ptr::null_mut(), &mut info_sz);
            assert_eq!(rc, ERROR_BUFFER_OVERFLOW);
            assert!(info_sz >= IP_ADAPTER_INFO_SIZE as u32);
            let mut info_buf = vec![0u8; info_sz as usize];
            assert_eq!(GetAdaptersInfo(info_buf.as_mut_ptr() as *mut c_void, &mut info_sz), ERROR_SUCCESS);
            let idx0 = (info_buf.as_ptr().add(0x1A0) as *const u32).read_unaligned();
            assert_ne!(idx0, 0);
            let info = info_buf.as_ptr();
            assert_eq!(info.add(8).cast::<u32>().read_unaligned(), 0);
            assert_eq!(info.add(0x1b0).cast::<usize>().read_unaligned(), 0);
            let mut luid = 0;
            assert_eq!(ConvertInterfaceIndexToLuid(idx0, &mut luid), ERROR_SUCCESS);
            let iface = interface_by_luid(luid).unwrap();
            assert!(read_ansi_bytes_z(info.add(12), 260) == adapter_name(&iface).as_bytes());
            assert!(read_ansi_bytes_z(info.add(0x110), 132) == iface.name.as_bytes());
            assert_eq!(if_nametoindex(info.add(12).cast()), idx0);

            // GetIfTable
            let mut if_sz = 0u32;
            assert_eq!(GetIfTable(std::ptr::null_mut(), &mut if_sz, TRUE), ERROR_INSUFFICIENT_BUFFER);
            let mut if_buf = vec![0u8; if_sz as usize];
            assert_eq!(GetIfTable(if_buf.as_mut_ptr(), &mut if_sz, TRUE), ERROR_SUCCESS);
            let num_if = (if_buf.as_ptr() as *const u32).read_unaligned();
            assert!(num_if >= 1);

            // GetIpAddrTable
            let mut ip_sz = 0u32;
            assert_eq!(GetIpAddrTable(std::ptr::null_mut(), &mut ip_sz, TRUE), ERROR_INSUFFICIENT_BUFFER);
            let mut ip_buf = vec![0u8; ip_sz as usize];
            assert_eq!(GetIpAddrTable(ip_buf.as_mut_ptr(), &mut ip_sz, TRUE), ERROR_SUCCESS);
            let num_ip = (ip_buf.as_ptr() as *const u32).read_unaligned();
            assert!(num_ip >= 1);

            // GetBestInterface & GetBestInterfaceEx for 127.0.0.1 and ::1
            let lo_v4 = u32::from_ne_bytes([127, 0, 0, 1]);
            let mut best4 = 0u32;
            assert_eq!(GetBestInterface(lo_v4, &mut best4), ERROR_SUCCESS);
            assert_ne!(best4, 0);

            let mut sa4 = [0u8; 16];
            (sa4.as_mut_ptr() as *mut u16).write_unaligned(WIN_AF_INET);
            sa4[4..8].copy_from_slice(&[127, 0, 0, 1]);
            let mut best4_ex = 0u32;
            assert_eq!(GetBestInterfaceEx(sa4.as_ptr(), &mut best4_ex), ERROR_SUCCESS);
            assert_eq!(best4_ex, best4);

            let mut sa6 = [0u8; 28];
            (sa6.as_mut_ptr() as *mut u16).write_unaligned(WIN_AF_INET6);
            sa6[23] = 1; // ::1
            let mut best6_ex = 0u32;
            assert_eq!(GetBestInterfaceEx(sa6.as_ptr(), &mut best6_ex), ERROR_SUCCESS);
            assert_ne!(best6_ex, 0);

            // GetIpForwardTable
            assert_eq!(GetIpForwardTable(std::ptr::null_mut(), std::ptr::null_mut(), TRUE), ERROR_INVALID_PARAMETER);
            let mut fwd_sz = 0u32;
            assert_eq!(GetIpForwardTable(std::ptr::null_mut(), &mut fwd_sz, TRUE), ERROR_INSUFFICIENT_BUFFER);
            assert!(fwd_sz >= (4 + MIB_IPFORWARDROW_SIZE) as u32);
            let mut fwd_buf = vec![0u8; fwd_sz as usize];
            assert_eq!(GetIpForwardTable(fwd_buf.as_mut_ptr(), &mut fwd_sz, TRUE), ERROR_SUCCESS);
            let num_fwd = (fwd_buf.as_ptr() as *const u32).read_unaligned() as usize;
            assert!(num_fwd >= 1);
            let mut saw_lo_route = false;
            let live_ifaces = enumerate_host_interfaces();
            for i in 0..num_fwd {
                let row = fwd_buf.as_ptr().add(4 + i * MIB_IPFORWARDROW_SIZE);
                let dest = (row.add(0x00) as *const u32).read_unaligned().to_ne_bytes();
                let mask = (row.add(0x04) as *const u32).read_unaligned().to_ne_bytes();
                let next_hop = (row.add(0x0C) as *const u32).read_unaligned().to_ne_bytes();
                let if_idx = (row.add(0x10) as *const u32).read_unaligned();
                let route_type = (row.add(0x14) as *const u32).read_unaligned();
                assert_ne!(if_idx, 0);
                if dest == [127, 0, 0, 1] {
                    saw_lo_route = true;
                }
                // Any indirect default route must report a real gateway, never the interface's own IP.
                if dest == [0, 0, 0, 0] && mask == [0, 0, 0, 0] && route_type == MIB_IPROUTE_TYPE_INDIRECT {
                    assert_ne!(next_hop, [0, 0, 0, 0]);
                    if let Some(iface) = live_ifaces.iter().find(|x| x.index == if_idx) {
                        assert!(
                            !iface.ipv4.iter().any(|v| v.addr == next_hop),
                            "default gateway {next_hop:?} must not be the interface's own address"
                        );
                    }
                }
            }
            assert!(saw_lo_route, "expected 127.0.0.1 host route in GetIpForwardTable");
        }
    }

    #[test]
    fn parse_darwin_rt_dump_extracts_real_gateway_vpn_and_no_fictitious_default() {
        use crate::misc::nsi::{
            darwin_sa_step, routes::host_v4_routes, DARWIN_AF_INET, DARWIN_AF_LINK, DARWIN_RTA_DST,
            DARWIN_RTA_GATEWAY, DARWIN_RTA_NETMASK, DARWIN_RTF_GATEWAY, DARWIN_RTF_IFSCOPE,
            DARWIN_RTF_REJECT, DARWIN_RTF_UP, DARWIN_RTM_VERSION, DARWIN_RT_MSGHDR_LEN,
        };
        let make_sa_in = |ip: [u8; 4]| -> Vec<u8> {
            let mut sa = vec![0u8; 16];
            sa[0] = 16;
            sa[1] = DARWIN_AF_INET;
            sa[4..8].copy_from_slice(&ip);
            sa
        };
        let make_sa_link = |idx: u16| -> Vec<u8> {
            let mut sa = vec![0u8; 16];
            sa[0] = 16;
            sa[1] = DARWIN_AF_LINK;
            sa[2..4].copy_from_slice(&idx.to_ne_bytes());
            sa
        };
        let make_rt_msg = |if_index: u16, flags: i32, dst: [u8; 4], gw: Vec<u8>, mask_sa: Option<Vec<u8>>| -> Vec<u8> {
            let mut msg = vec![0u8; DARWIN_RT_MSGHDR_LEN];
            msg[2] = DARWIN_RTM_VERSION;
            msg[3] = 4; // RTM_GET
            msg[4..6].copy_from_slice(&if_index.to_ne_bytes());
            msg[8..12].copy_from_slice(&flags.to_ne_bytes());
            let mut addrs = DARWIN_RTA_DST | DARWIN_RTA_GATEWAY;
            if mask_sa.is_some() {
                addrs |= DARWIN_RTA_NETMASK;
            }
            msg[12..16].copy_from_slice(&addrs.to_ne_bytes());
            msg.extend_from_slice(&make_sa_in(dst));
            msg.extend_from_slice(&gw);
            if let Some(m) = mask_sa {
                let step = darwin_sa_step(m[0]);
                let start = msg.len();
                msg.extend_from_slice(&m);
                while msg.len() < start + step {
                    msg.push(0);
                }
            }
            let total = msg.len() as u16;
            msg[0..2].copy_from_slice(&total.to_ne_bytes());
            msg
        };

        let ifaces = vec![
            HostInterface {
                name: "en0".to_string(),
                index: 5,
                flags: libc::IFF_UP as u32,
                mac: [0; 32],
                mac_len: 6,
                if_type: IF_TYPE_ETHERNET_CSMACD,
                mtu: 1500,
                speed: 0,
                counters: [0; 18],
                ipv4: vec![HostIpv4 { addr: [192, 168, 1, 20], mask: [255, 255, 255, 0], prefix_len: 24 }],
                ipv6: Vec::new(),
            },
            HostInterface {
                name: "utun3".to_string(),
                index: 12,
                flags: (libc::IFF_UP | libc::IFF_POINTOPOINT) as u32,
                mac: [0; 32],
                mac_len: 0,
                if_type: IF_TYPE_PPP,
                mtu: 1400,
                speed: 0,
                counters: [0; 18],
                ipv4: vec![HostIpv4 { addr: [10, 8, 0, 2], mask: [255, 255, 0, 0], prefix_len: 16 }],
                ipv6: Vec::new(),
            },
        ];

        // 1. Disconnected LAN: only on-link 192.168.1.0/24 + scoped/rejected routes -> NO default route invented.
        let mut lan_only = Vec::new();
        lan_only.extend_from_slice(&make_rt_msg(
            5,
            DARWIN_RTF_UP,
            [192, 168, 1, 0],
            make_sa_link(5),
            Some(vec![7, 0, 0, 0, 255, 255, 255]), // compressed /24 netmask (sa_len=7)
        ));
        lan_only.extend_from_slice(&make_rt_msg(
            5,
            DARWIN_RTF_UP | DARWIN_RTF_GATEWAY | DARWIN_RTF_IFSCOPE,
            [0, 0, 0, 0],
            make_sa_in([192, 168, 1, 1]),
            Some(vec![0, 0, 0, 0]),
        ));
        lan_only.extend_from_slice(&make_rt_msg(
            5,
            DARWIN_RTF_UP | DARWIN_RTF_REJECT,
            [10, 0, 0, 0],
            make_sa_in([127, 0, 0, 1]),
            Some(vec![5, 0, 0, 0, 255]),
        ));
        let lan_rows = legacy_ipv4_routes(&ifaces, host_v4_routes(&ifaces, Some(&lan_only)).unwrap());
        assert_eq!(lan_rows.len(), 1);
        assert_eq!(lan_rows[0].dest, [192, 168, 1, 0]);
        assert_eq!(lan_rows[0].mask, [255, 255, 255, 0]);
        assert_eq!(lan_rows[0].next_hop, [192, 168, 1, 20]);
        assert_eq!(lan_rows[0].route_type, MIB_IPROUTE_TYPE_DIRECT);

        // 2. Active default route + VPN route: real gateway 192.168.1.1 preserved (not 192.168.1.20) + utun3 route kept.
        let mut full = Vec::new();
        full.extend_from_slice(&make_rt_msg(
            5,
            DARWIN_RTF_UP | DARWIN_RTF_GATEWAY,
            [0, 0, 0, 0],
            make_sa_in([192, 168, 1, 1]),
            Some(vec![0, 0, 0, 0]), // zero-length /0 netmask
        ));
        full.extend_from_slice(&make_rt_msg(
            12,
            DARWIN_RTF_UP,
            [10, 8, 0, 0],
            make_sa_link(12),
            Some(vec![6, 0, 0, 0, 255, 255]), // compressed /16 netmask
        ));
        let full_rows = legacy_ipv4_routes(&ifaces, host_v4_routes(&ifaces, Some(&full)).unwrap());
        assert_eq!(full_rows.len(), 2);
        assert_eq!(full_rows[0].dest, [0, 0, 0, 0]);
        assert_eq!(full_rows[0].mask, [0, 0, 0, 0]);
        assert_eq!(full_rows[0].next_hop, [192, 168, 1, 1]);
        assert_eq!(full_rows[0].if_index, 5);
        assert_eq!(full_rows[0].route_type, MIB_IPROUTE_TYPE_INDIRECT);
        assert_eq!(full_rows[1].dest, [10, 8, 0, 0]);
        assert_eq!(full_rows[1].mask, [255, 255, 0, 0]);
        assert_eq!(full_rows[1].next_hop, [10, 8, 0, 2]);
        assert_eq!(full_rows[1].if_index, 12);
        assert_eq!(full_rows[1].route_type, MIB_IPROUTE_TYPE_DIRECT);

        // 3. Longest-prefix selection cannot invent a gateway on a disconnected LAN.
        let select = |rows: &[ForwardRow], ip| best_ipv4_route(&ifaces, rows, ip, None).map(|r| r.if_index);
        assert_eq!(select(&full_rows, [10, 8, 5, 9]), Some(12));
        assert_eq!(select(&full_rows, [8, 8, 8, 8]), Some(5));
        assert_eq!(select(&lan_rows, [8, 8, 8, 8]), None);
    }

    #[test]
    fn iphlpapi_gaa_skip_friendly_ipaddr_loopback_order_and_errors() {
        unsafe {
            // GAA_FLAG_SKIP_FRIENDLY_NAME zeroes FriendlyName while keeping Description populated.
            let mut sz = 0u32;
            assert_eq!(
                GetAdaptersAddresses(WIN_AF_UNSPEC as u32, GAA_FLAG_SKIP_FRIENDLY_NAME, std::ptr::null_mut(), std::ptr::null_mut(), &mut sz),
                ERROR_BUFFER_OVERFLOW
            );
            let mut buf = vec![0u8; sz as usize];
            assert_eq!(
                GetAdaptersAddresses(WIN_AF_UNSPEC as u32, GAA_FLAG_SKIP_FRIENDLY_NAME, std::ptr::null_mut(), buf.as_mut_ptr() as *mut c_void, &mut sz),
                ERROR_SUCCESS
            );
            let mut ptr = buf.as_ptr() as usize;
            let mut seen = 0usize;
            while ptr != 0 {
                let p = ptr as *const u8;
                let desc_ptr = (p.add(0x040) as *const usize).read_unaligned();
                let friendly_ptr = (p.add(0x048) as *const usize).read_unaligned();
                assert_ne!(desc_ptr, 0);
                assert_eq!(friendly_ptr, 0, "GAA_FLAG_SKIP_FRIENDLY_NAME must leave FriendlyName null");
                seen += 1;
                ptr = (p.add(0x008) as *const usize).read_unaligned();
            }
            assert!(seen > 0);

            // Unsorted GetIpAddrTable puts non-loopback entries before 127.x.x.x (if any non-loopback exists).
            let mut ip_sz = 0u32;
            assert_eq!(GetIpAddrTable(std::ptr::null_mut(), &mut ip_sz, FALSE), ERROR_INSUFFICIENT_BUFFER);
            let mut ip_buf = vec![0u8; ip_sz as usize];
            assert_eq!(GetIpAddrTable(ip_buf.as_mut_ptr(), &mut ip_sz, FALSE), ERROR_SUCCESS);
            let n = u32::from_le_bytes(ip_buf[0..4].try_into().unwrap()) as usize;
            let mut saw_lo = false;
            for i in 0..n {
                let off = 4 + i * MIB_IPADDRROW_SIZE;
                let first_octet = ip_buf[off];
                if first_octet == 127 {
                    saw_lo = true;
                } else {
                    assert!(!saw_lo, "non-loopback IPv4 row must precede loopback when order == FALSE");
                }
            }

            // Invalid family / null pointer error checks.
            let mut idx = 0u32;
            let bad_sa = [99u16.to_le_bytes()[0], 99u16.to_le_bytes()[1], 0, 0, 0, 0, 0, 0];
            assert_eq!(GetBestInterfaceEx(bad_sa.as_ptr(), &mut idx), ERROR_INVALID_PARAMETER);
            assert_eq!(GetBestInterfaceEx(std::ptr::null(), &mut idx), ERROR_INVALID_PARAMETER);
            assert_eq!(GetBestInterface(0, std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(GetIpAddrTable(std::ptr::null_mut(), std::ptr::null_mut(), FALSE), ERROR_INVALID_PARAMETER);
            assert_eq!(GetIfTable(std::ptr::null_mut(), std::ptr::null_mut(), FALSE), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn nh_interface_name_and_guid_round_trip_with_unaligned_buffers() {
        unsafe {
            let saved = crate::teb::last_error();
            let interfaces = try_enumerate_host_interfaces().unwrap();
            let lo = interfaces.iter().find(|i| i.is_loopback()).unwrap();
            let mut guid_raw = [0x5au8; std::mem::size_of::<GUID>() + 2];
            let guid_ptr = guid_raw.as_mut_ptr().add(1).cast::<GUID>();
            guid_ptr.write_unaligned(lo.guid());

            let mut len_raw = [0xa5u8; 6];
            let len_ptr = len_raw.as_mut_ptr().add(1).cast::<u32>();
            len_ptr.write_unaligned(0);

            assert_eq!(
                NhGetInterfaceNameFromGuid(std::ptr::null(), std::ptr::null_mut(), len_ptr, 0, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NhGetInterfaceNameFromGuid(guid_ptr, std::ptr::null_mut(), std::ptr::null_mut(), 0, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NhGetInterfaceNameFromGuid(guid_ptr, std::ptr::null_mut(), len_ptr, 0, 0),
                ERROR_INSUFFICIENT_BUFFER
            );
            let needed = len_ptr.read_unaligned() as usize;
            assert_eq!(needed, (lo.name.encode_utf16().count() + 1) * 2);
            assert_eq!((len_raw[0], len_raw[5]), (0xa5, 0xa5));

            let mut name_raw = vec![0x5au8; needed + 2];
            let name_ptr = name_raw.as_mut_ptr().add(1).cast::<u16>();
            len_ptr.write_unaligned((needed - 2) as u32);
            assert_eq!(
                NhGetInterfaceNameFromGuid(guid_ptr, name_ptr, len_ptr, 0, 0),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(len_ptr.read_unaligned() as usize, needed);
            assert!(name_raw.iter().all(|&b| b == 0x5a));

            assert_eq!(
                NhGetInterfaceNameFromGuid(guid_ptr, name_ptr, len_ptr, 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!((name_raw[0], name_raw[needed + 1]), (0x5a, 0x5a));
            assert_eq!(read_wide_z(name_ptr, needed / 2), lo.name);

            let mut back_raw = [0x33u8; std::mem::size_of::<GUID>() + 2];
            let back_ptr = back_raw.as_mut_ptr().add(1).cast::<GUID>();
            assert_eq!(
                NhGetGuidFromInterfaceName(name_ptr, back_ptr, 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!((back_raw[0], back_raw[std::mem::size_of::<GUID>() + 1]), (0x33, 0x33));
            assert_eq!(back_ptr.read_unaligned(), lo.guid());

            let upper = crate::strings::to_wide_z(&lo.name.to_ascii_uppercase());
            assert_eq!(
                NhGetGuidFromInterfaceName(upper.as_ptr(), back_ptr, 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(back_ptr.read_unaligned(), lo.guid());

            let missing_name = crate::strings::to_wide_z("definitely_no_such_iface_999");
            assert_eq!(
                NhGetGuidFromInterfaceName(missing_name.as_ptr(), back_ptr, 0, 0),
                err::ERROR_FILE_NOT_FOUND
            );
            assert_eq!(
                NhGetGuidFromInterfaceName(std::ptr::null(), back_ptr, 0, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NhGetGuidFromInterfaceName(upper.as_ptr(), std::ptr::null_mut(), 0, 0),
                ERROR_INVALID_PARAMETER
            );

            let zero_guid = crate::com::Guid::ZERO.to_win_guid();
            crate::teb::set_last_error(0);
            assert_eq!(
                NhGetInterfaceNameFromGuid(&zero_guid, name_ptr, len_ptr, 0, 0),
                err::ERROR_NOT_FOUND
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_PATH_NOT_FOUND);
            crate::teb::set_last_error(saved);
        }
    }
}
