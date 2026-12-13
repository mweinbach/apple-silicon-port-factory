//! iphlpapi.dll: IP Helper API backed by POSIX `getifaddrs()` network interface enumeration.
//!
//! Interface conversions, address parsing and table layout adapted from Wine 12.0-rc2,
//! dlls/iphlpapi/iphlpapi_main.c and dlls/iphlpapi/tests/iphlpapi.c.
//! Copyright (C) 2003, 2006 Juan Lang and Copyright 2021 Huw Davies.
//! These portions are licensed under LGPL-2.1-or-later.

use crate::strings::{read_ansi_bytes_z, read_wide_z, write_ansi_z, write_wide_z};
use crate::types::*;
use std::ffi::{c_void, CStr};

mod netio;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const ERROR_SUCCESS: u32 = 0;
const ERROR_GEN_FAILURE: u32 = 31;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_DATA: u32 = 232;

// Windows address families
const WIN_AF_UNSPEC: u16 = 0;
const WIN_AF_INET: u16 = 2;
const WIN_AF_INET6: u16 = 23;

// Windows MIB interface types (<ipifcons.h>)
const IF_TYPE_OTHER: u32 = 1;
const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
const IF_TYPE_PPP: u32 = 23;
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_IEEE80211: u32 = 71;

// IF_OPER_STATUS (GetAdaptersAddresses)
const IF_OPER_STATUS_UP: u32 = 1;
const IF_OPER_STATUS_DOWN: u32 = 2;

// INTERNAL_IF_OPER_STATUS (MIB_IFROW.dwOperStatus)
const MIB_IF_OPER_STATUS_NON_OPERATIONAL: u32 = 0;
const MIB_IF_OPER_STATUS_OPERATIONAL: u32 = 5;

// GetAdaptersAddresses flags
const GAA_FLAG_SKIP_UNICAST: u32 = 0x0001;
const GAA_FLAG_SKIP_FRIENDLY_NAME: u32 = 0x0020;

// IP_ADAPTER_ADDRESSES_LH flags
const IP_ADAPTER_NO_MULTICAST: u32 = 0x0010;
const IP_ADAPTER_IPV4_ENABLED: u32 = 0x0080;
const IP_ADAPTER_IPV6_ENABLED: u32 = 0x0100;

// Struct sizes on Windows x64 (LLP64)
const IP_ADAPTER_ADDRESSES_LH_SIZE: usize = 448;
const IP_ADAPTER_UNICAST_ADDRESS_LH_SIZE: usize = 64;
const IP_ADAPTER_INFO_SIZE: usize = 704;
const IP_ADDR_STRING_SIZE: usize = 48;
const MIB_IFROW_SIZE: usize = 860;
const MIB_IPADDRROW_SIZE: usize = 24;
const MIB_IPFORWARDROW_SIZE: usize = 56;
const MIB_IPROUTE_TYPE_DIRECT: u32 = 3;
const MIB_IPROUTE_TYPE_INDIRECT: u32 = 4;
const MIB_IPROUTE_PROTO_LOCAL: u32 = 2;
const MIB_IPROUTE_PROTO_NETMGMT: u32 = 3;

#[derive(Clone, Debug)]
struct HostIpv4 {
    addr: [u8; 4],
    mask: [u8; 4],
    prefix_len: u8,
}

#[derive(Clone, Debug)]
struct HostIpv6 {
    addr: [u8; 16],
    scope_id: u32,
    prefix_len: u8,
}

#[derive(Clone, Debug)]
struct HostInterface {
    name: String,
    index: u32,
    flags: u32,
    mac: [u8; 8],
    mac_len: usize,
    if_type: u32,
    mtu: u32,
    speed: u64,
    counters: [u32; 18], // MIB_IF_ROW2 statistics from Darwin if_data
    ipv4: Vec<HostIpv4>,
    ipv6: Vec<HostIpv6>,
}

impl HostInterface {
    fn luid(&self) -> u64 {
        super::nsi::make_luid(self.if_type, self.index)
    }

    fn guid(&self) -> GUID {
        super::nsi::if_guid(&self.name, self.index)
    }

    fn device_name(&self) -> String {
        format!(r"\DEVICE\TCPIP_{:?}", self.guid())
    }

    fn is_up(&self) -> bool {
        (self.flags & (libc::IFF_UP as u32)) != 0
    }

    fn is_loopback(&self) -> bool {
        (self.flags & (libc::IFF_LOOPBACK as u32)) != 0 || self.if_type == IF_TYPE_SOFTWARE_LOOPBACK
    }
}

fn align_up(v: usize, align: usize) -> usize {
    (v + align - 1) & !(align - 1)
}

fn classify_if_type(flags: u32, sdl_type: u8, mac_len: usize) -> u32 {
    if (flags & (libc::IFF_LOOPBACK as u32)) != 0 || sdl_type == 24 {
        IF_TYPE_SOFTWARE_LOOPBACK
    } else if (flags & (libc::IFF_POINTOPOINT as u32)) != 0 || sdl_type == 23 {
        IF_TYPE_PPP
    } else if sdl_type == 71 {
        IF_TYPE_IEEE80211
    } else if sdl_type == 6 || mac_len == 6 {
        IF_TYPE_ETHERNET_CSMACD
    } else {
        IF_TYPE_OTHER
    }
}

fn enumerate_host_interfaces() -> Vec<HostInterface> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    let rc = unsafe { libc::getifaddrs(&mut head) };
    if rc != 0 || head.is_null() {
        return Vec::new();
    }

    let mut ifaces: Vec<HostInterface> = Vec::new();
    let mut cur = head;
    while !cur.is_null() {
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() {
                let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                let flags = ifa.ifa_flags;
                let idx_pos = if let Some(pos) = ifaces.iter().position(|x| x.name == name) {
                    ifaces[pos].flags |= flags;
                    pos
                } else {
                    let os_idx = libc::if_nametoindex(ifa.ifa_name);
                    let if_type = classify_if_type(flags, 0, 0);
                    let mtu = if if_type == IF_TYPE_SOFTWARE_LOOPBACK { 16384 } else { 1500 };
                    ifaces.push(HostInterface {
                        name,
                        index: os_idx,
                        flags,
                        mac: [0u8; 8],
                        mac_len: 0,
                        if_type,
                        mtu,
                        speed: 0,
                        counters: [0; 18],
                        ipv4: Vec::new(),
                        ipv6: Vec::new(),
                    });
                    ifaces.len() - 1
                };

                if !ifa.ifa_addr.is_null() {
                    let sa = ifa.ifa_addr as *const u8;
                    let sa_len = (*ifa.ifa_addr).sa_len as usize;
                    let family = (*ifa.ifa_addr).sa_family as i32;

                    if family == libc::AF_LINK && sa_len >= 8 {
                        // Darwin sockaddr_dl: sdl_len@0, sdl_family@1, sdl_index@2 (u16),
                        // sdl_type@4, sdl_nlen@5, sdl_alen@6, sdl_slen@7, sdl_data@8.
                        let sdl_index = (sa.add(2) as *const u16).read_unaligned() as u32;
                        let sdl_type = sa.add(4).read_unaligned();
                        let sdl_nlen = sa.add(5).read_unaligned() as usize;
                        let sdl_alen = sa.add(6).read_unaligned() as usize;
                        let iface = &mut ifaces[idx_pos];
                        if iface.index == 0 && sdl_index != 0 {
                            iface.index = sdl_index;
                        }
                        if sdl_alen > 0 && 8 + sdl_nlen + sdl_alen <= sa_len {
                            let copy_len = sdl_alen.min(8);
                            std::ptr::copy_nonoverlapping(
                                sa.add(8 + sdl_nlen),
                                iface.mac.as_mut_ptr(),
                                copy_len,
                            );
                            iface.mac_len = copy_len;
                        }
                        iface.if_type = classify_if_type(iface.flags, sdl_type, iface.mac_len);
                        if !ifa.ifa_data.is_null() {
                            let data = ifa.ifa_data.cast::<libc::if_data>().read_unaligned();
                            iface.mtu = data.ifi_mtu;
                            iface.speed = data.ifi_baudrate as u64;
                            // InOctets through OutQLen in MIB_IF_ROW2 order.
                            // Darwin supplies packet counts but no octet breakdown.
                            iface.counters = [
                                data.ifi_ibytes,
                                data.ifi_ipackets.saturating_sub(data.ifi_imcasts),
                                data.ifi_imcasts,
                                data.ifi_iqdrops,
                                data.ifi_ierrors,
                                data.ifi_noproto,
                                0, 0, 0,
                                data.ifi_obytes,
                                data.ifi_opackets.saturating_sub(data.ifi_omcasts),
                                data.ifi_omcasts,
                                0,
                                data.ifi_oerrors,
                                0, 0, 0, 0,
                            ];
                        }
                    } else if family == libc::AF_INET && sa_len >= 8 {
                        let mut addr = [0u8; 4];
                        std::ptr::copy_nonoverlapping(sa.add(4), addr.as_mut_ptr(), 4);
                        let mut mask = [0u8; 4];
                        if !ifa.ifa_netmask.is_null() {
                            let mlen = (*ifa.ifa_netmask).sa_len as usize;
                            let avail = mlen.saturating_sub(4).min(4);
                            if avail > 0 {
                                std::ptr::copy_nonoverlapping(
                                    (ifa.ifa_netmask as *const u8).add(4),
                                    mask.as_mut_ptr(),
                                    avail,
                                );
                            }
                        }
                        let prefix_len = u32::from_be_bytes(mask).leading_ones() as u8;
                        ifaces[idx_pos].ipv4.push(HostIpv4 { addr, mask, prefix_len });
                    } else if family == libc::AF_INET6 && sa_len >= 24 {
                        let mut addr = [0u8; 16];
                        std::ptr::copy_nonoverlapping(sa.add(8), addr.as_mut_ptr(), 16);
                        let mut scope_id = if sa_len >= 28 {
                            (sa.add(24) as *const u32).read_unaligned()
                        } else {
                            0
                        };
                        // Strip KAME embedded interface index in link-local IPv6 (fe80::/10).
                        if addr[0] == 0xFE && (addr[1] & 0xC0) == 0x80 {
                            let embedded = u16::from_be_bytes([addr[2], addr[3]]) as u32;
                            if scope_id == 0 && embedded != 0 {
                                scope_id = embedded;
                            }
                            addr[2] = 0;
                            addr[3] = 0;
                        }
                        let mut mask = [0u8; 16];
                        if !ifa.ifa_netmask.is_null() {
                            let mlen = (*ifa.ifa_netmask).sa_len as usize;
                            let avail = mlen.saturating_sub(8).min(16);
                            if avail > 0 {
                                std::ptr::copy_nonoverlapping(
                                    (ifa.ifa_netmask as *const u8).add(8),
                                    mask.as_mut_ptr(),
                                    avail,
                                );
                            }
                        }
                        let prefix_len: u8 = mask.iter().map(|b| b.count_ones() as u8).sum();
                        ifaces[idx_pos].ipv6.push(HostIpv6 { addr, scope_id, prefix_len });
                    }
                }
            }
            cur = ifa.ifa_next;
        }
    }

    unsafe {
        libc::freeifaddrs(head);
    }

    for (i, iface) in ifaces.iter_mut().enumerate() {
        if iface.index == 0 {
            iface.index = (i + 1) as u32;
        }
    }
    ifaces
}

fn format_ipv4(a: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])
}

pub extern "win64" fn GetFriendlyIfIndex(index: u32) -> u32 {
    // Win32 specifies the low 24 bits even for an arbitrary caller-supplied index.
    index & 0x00ff_ffff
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
    let interfaces = enumerate_host_interfaces();
    count.write_unaligned(interfaces.len() as u32);
    if interfaces.is_empty() { ERROR_NO_DATA } else { ERROR_SUCCESS }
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
    let (host, port) = match text.split_once(':') {
        Some((host, suffix)) => (host, parse_wsa_port(suffix).filter(|&port| port != 0)?),
        None => (text, 0),
    };
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        let mode = if port == 0 { V4_ADDRESS } else { V4_SERVICE };
        return (types & mode != 0).then_some((ParsedHost::Ipv4(ip.octets()), port, 255));
    }
    let mode = if port == 0 { NAMED_ADDRESS } else { NAMED_SERVICE };
    if types & mode == 0 || host.bytes().all(|ch| ch == b'.' || ch.is_ascii_digit()) {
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

/// NET_ADDRESS_INFO has a DWORD format and a union of the address forms.
/// The embedded socket port is network order, the separate USHORT is host order.
pub unsafe extern "win64" fn ParseNetworkString(
    text: *const u16, types: u32, info: *mut u8, port: *mut u16, prefix: *mut u8,
) -> u32 {
    if text.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let input = read_wide_z(text, 263);
    let Some((host, service, bits)) = parse_network_string(&input, types) else {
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
    let Some(guid) = parse_interface_guid(&read_wide_z(text, 39)) else {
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
    let text = read_ansi_bytes_z(name, IF_MAX_STRING_SIZE);
    if text.len() == IF_MAX_STRING_SIZE {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    store_name_luid(std::str::from_utf8(&text).unwrap_or(""), luid)
}

pub unsafe extern "win64" fn ConvertInterfaceNameToLuidW(name: *const u16, luid: *mut u64) -> u32 {
    if luid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let text = read_wide_z(name, IF_MAX_STRING_SIZE + 1);
    store_name_luid(if text.len() <= IF_MAX_STRING_SIZE { &text } else { "" }, luid)
}

unsafe fn find_interface_luid(
    luid: *mut u64, matches: impl Fn(&HostInterface) -> bool, missing: u32,
) -> u32 {
    if let Some(iface) = enumerate_host_interfaces().iter().find(|iface| matches(iface)) {
        luid.write_unaligned(iface.luid());
        ERROR_SUCCESS
    } else {
        luid.write_unaligned(0);
        missing
    }
}

pub unsafe extern "win64" fn ConvertInterfaceIndexToLuid(index: u32, luid: *mut u64) -> u32 {
    if luid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    find_interface_luid(luid, |iface| iface.index == index, err::ERROR_FILE_NOT_FOUND)
}

pub unsafe extern "win64" fn ConvertInterfaceAliasToLuid(alias: *const u16, luid: *mut u64) -> u32 {
    if alias.is_null() || luid.is_null() || alias.read_unaligned() == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let text = read_wide_z(alias, IF_MAX_STRING_SIZE + 1);
    find_interface_luid(luid, |iface| iface.name == text, ERROR_INVALID_PARAMETER)
}

pub unsafe extern "win64" fn ConvertInterfaceGuidToLuid(guid: *const GUID, luid: *mut u64) -> u32 {
    if guid.is_null() || luid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let id = guid.read_unaligned();
    find_interface_luid(luid, |iface| iface.guid() == id, ERROR_INVALID_PARAMETER)
}

fn find_interface(luid: u64) -> Option<HostInterface> {
    enumerate_host_interfaces().into_iter().find(|iface| iface.luid() == luid)
}

pub unsafe extern "win64" fn ConvertInterfaceLuidToIndex(luid: *const u64, index: *mut u32) -> u32 {
    if luid.is_null() || index.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(iface) = find_interface(luid.read_unaligned()) else {
        index.write_unaligned(0);
        return err::ERROR_FILE_NOT_FOUND;
    };
    index.write_unaligned(iface.index);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ConvertInterfaceLuidToAlias(luid: *const u64, alias: *mut u16, len: usize) -> u32 {
    if luid.is_null() || alias.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(iface) = find_interface(luid.read_unaligned()) else {
        return err::ERROR_FILE_NOT_FOUND;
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
    let Some(iface) = find_interface(luid.read_unaligned()) else {
        guid.write_unaligned(crate::com::Guid::ZERO.to_win_guid());
        return err::ERROR_FILE_NOT_FOUND;
    };
    guid.write_unaligned(iface.guid());
    ERROR_SUCCESS
}

fn ipv4_match_prefix(dest: [u8; 4], ip: &HostIpv4) -> Option<u8> {
    let d = u32::from_be_bytes(dest);
    let a = u32::from_be_bytes(ip.addr);
    let m = u32::from_be_bytes(ip.mask);
    if m != 0 && (d & m) == (a & m) {
        Some(ip.prefix_len)
    } else {
        None
    }
}

fn ipv6_match_prefix(dest: [u8; 16], ip: &HostIpv6) -> Option<u8> {
    let plen = ip.prefix_len.min(128) as usize;
    if plen == 0 {
        return None;
    }
    let full_bytes = plen / 8;
    if dest[..full_bytes] != ip.addr[..full_bytes] {
        return None;
    }
    let rem_bits = plen % 8;
    if rem_bits > 0 {
        let bitmask = !((1u8 << (8 - rem_bits)) - 1);
        if (dest[full_bytes] & bitmask) != (ip.addr[full_bytes] & bitmask) {
            return None;
        }
    }
    Some(ip.prefix_len)
}

fn route_match_prefix(dest: [u8; 4], route_dest: [u8; 4], route_mask: [u8; 4]) -> Option<u8> {
    let d = u32::from_be_bytes(dest);
    let rd = u32::from_be_bytes(route_dest);
    let m = u32::from_be_bytes(route_mask);
    if (d & m) == (rd & m) {
        Some(m.count_ones() as u8)
    } else {
        None
    }
}

/// Choose the best IPv4 interface consulting host routes (longest-prefix match, lowest metric)
/// before interface-subnet and default-adapter heuristics.
/// Based on Wine 11.23 dlls/iphlpapi/iphlpapi_main.c `GetBestInterfaceEx` (LGPL-2.1-or-later).
fn best_interface_v4_with_routes(ifaces: &[HostInterface], routes: &[ForwardRow], dest: [u8; 4]) -> Option<u32> {
    if ifaces.is_empty() {
        return None;
    }
    // Loopback destination 127.0.0.0/8 prefers an up loopback interface.
    if dest[0] == 127 {
        if let Some(lo) = ifaces.iter().find(|i| i.is_up() && i.is_loopback()) {
            return Some(lo.index);
        }
    }
    if let Some(row) = best_ipv4_route(ifaces, routes, dest, None) {
        return Some(row.if_index);
    }
    best_interface_v4(ifaces, dest)
}

fn best_interface_v4(ifaces: &[HostInterface], dest: [u8; 4]) -> Option<u32> {
    if ifaces.is_empty() {
        return None;
    }
    // Loopback destination 127.0.0.0/8 prefers an up loopback interface.
    if dest[0] == 127 {
        if let Some(lo) = ifaces.iter().find(|i| i.is_up() && i.is_loopback()) {
            return Some(lo.index);
        }
    }
    // Longest matching subnet prefix on an UP interface.
    let mut best_match: Option<(u8, u32)> = None;
    for iface in ifaces.iter().filter(|i| i.is_up()) {
        for v4 in &iface.ipv4 {
            if let Some(plen) = ipv4_match_prefix(dest, v4) {
                if best_match.map_or(true, |(bp, _)| plen > bp) {
                    best_match = Some((plen, iface.index));
                }
            }
        }
    }
    if let Some((_, idx)) = best_match {
        return Some(idx);
    }
    // Default route heuristic: first UP non-loopback interface with a non-APIPA IPv4 address.
    if let Some(iface) = ifaces.iter().find(|i| {
        i.is_up()
            && !i.is_loopback()
            && i.ipv4.iter().any(|v| !(v.addr[0] == 169 && v.addr[1] == 254))
    }) {
        return Some(iface.index);
    }
    if let Some(iface) = ifaces.iter().find(|i| i.is_up() && !i.is_loopback() && !i.ipv4.is_empty()) {
        return Some(iface.index);
    }
    if let Some(iface) = ifaces.iter().find(|i| i.is_up() && !i.ipv4.is_empty()) {
        return Some(iface.index);
    }
    ifaces.iter().find(|i| i.is_up()).or_else(|| ifaces.first()).map(|i| i.index)
}

fn best_interface_v6(ifaces: &[HostInterface], dest: [u8; 16], scope_id: u32) -> Option<u32> {
    if ifaces.is_empty() {
        return None;
    }
    if scope_id != 0 {
        if let Some(iface) = ifaces.iter().find(|i| i.index == scope_id) {
            return Some(iface.index);
        }
    }
    // ::1 loopback
    if dest == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1] {
        if let Some(lo) = ifaces.iter().find(|i| i.is_up() && i.is_loopback()) {
            return Some(lo.index);
        }
    }
    let mut best_match: Option<(u8, u32)> = None;
    for iface in ifaces.iter().filter(|i| i.is_up()) {
        for v6 in &iface.ipv6 {
            if let Some(plen) = ipv6_match_prefix(dest, v6) {
                if best_match.map_or(true, |(bp, _)| plen > bp) {
                    best_match = Some((plen, iface.index));
                }
            }
        }
    }
    if let Some((_, idx)) = best_match {
        return Some(idx);
    }
    if let Some(iface) = ifaces.iter().find(|i| i.is_up() && !i.is_loopback() && !i.ipv6.is_empty()) {
        return Some(iface.index);
    }
    if let Some(iface) = ifaces.iter().find(|i| i.is_up() && !i.ipv6.is_empty()) {
        return Some(iface.index);
    }
    ifaces.iter().find(|i| i.is_up()).or_else(|| ifaces.first()).map(|i| i.index)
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
    let fam = family as u16;
    if fam != WIN_AF_UNSPEC && fam != WIN_AF_INET && fam != WIN_AF_INET6 {
        return ERROR_INVALID_PARAMETER;
    }

    let all = enumerate_host_interfaces();
    let include_v4 = fam == WIN_AF_UNSPEC || fam == WIN_AF_INET;
    let include_v6 = fam == WIN_AF_UNSPEC || fam == WIN_AF_INET6;
    let skip_unicast = (flags & GAA_FLAG_SKIP_UNICAST) != 0;
    let skip_friendly = (flags & GAA_FLAG_SKIP_FRIENDLY_NAME) != 0;

    let mut adapters: Vec<&HostInterface> = all
        .iter()
        .filter(|iface| {
            if fam == WIN_AF_INET {
                !iface.ipv4.is_empty()
            } else if fam == WIN_AF_INET6 {
                !iface.ipv6.is_empty()
            } else {
                true
            }
        })
        .collect();
    // Place non-loopback adapters before loopback (matching Windows / Wine 11.23).
    adapters.sort_by_key(|iface| iface.is_loopback());

    if adapters.is_empty() {
        size.write_unaligned(0);
        return ERROR_NO_DATA;
    }

    // Pass 1: compute exact packed buffer size.
    struct AdapterLayout {
        node_off: usize,
        name_ascii_off: usize,
        dns_suffix_off: usize,
        friendly_off: usize,
        unicast_entries: Vec<(usize, usize, bool)>, // (unicast_off, sockaddr_off, is_v6)
    }

    let mut cur = 0usize;
    let mut layouts = Vec::with_capacity(adapters.len());
    for iface in &adapters {
        cur = align_up(cur, 8);
        let node_off = cur;
        cur += IP_ADAPTER_ADDRESSES_LH_SIZE;

        let name_ascii_off = cur;
        cur += iface.name.len() + 1;

        cur = align_up(cur, 2);
        let dns_suffix_off = cur;
        cur += 2; // L""

        let friendly_units = iface.name.encode_utf16().count() + 1;
        cur = align_up(cur, 2);
        let friendly_off = cur;
        cur += friendly_units * 2;

        let mut unicast_entries = Vec::new();
        if !skip_unicast {
            if include_v4 {
                for _ in &iface.ipv4 {
                    cur = align_up(cur, 8);
                    let u_off = cur;
                    cur += IP_ADAPTER_UNICAST_ADDRESS_LH_SIZE;
                    cur = align_up(cur, 8);
                    let sa_off = cur;
                    cur += 16; // sizeof(sockaddr_in)
                    unicast_entries.push((u_off, sa_off, false));
                }
            }
            if include_v6 {
                for _ in &iface.ipv6 {
                    cur = align_up(cur, 8);
                    let u_off = cur;
                    cur += IP_ADAPTER_UNICAST_ADDRESS_LH_SIZE;
                    cur = align_up(cur, 8);
                    let sa_off = cur;
                    cur += 28; // sizeof(sockaddr_in6)
                    unicast_entries.push((u_off, sa_off, true));
                }
            }
        }

        layouts.push(AdapterLayout {
            node_off,
            name_ascii_off,
            dns_suffix_off,
            friendly_off,
            unicast_entries,
        });
    }
    let needed = align_up(cur, 8);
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
        std::ptr::copy_nonoverlapping(iface.name.as_ptr(), name_ptr, iface.name.len());
        name_ptr.add(iface.name.len()).write_unaligned(0);

        // DnsSuffix (empty UTF-16)
        let dns_ptr = base.add(lay.dns_suffix_off);
        (dns_ptr as *mut u16).write_unaligned(0);

        // FriendlyName & Description (UTF-16 interface name)
        let friendly_ptr = base.add(lay.friendly_off);
        for (k, u) in iface.name.encode_utf16().chain(std::iter::once(0u16)).enumerate() {
            (friendly_ptr.add(k * 2) as *mut u16).write_unaligned(u);
        }

        let first_unicast = lay
            .unicast_entries
            .first()
            .map_or(0usize, |&(u_off, _, _)| base.add(u_off) as usize);

        // IP_ADAPTER_ADDRESSES_LH header fields
        (p.add(0x000) as *mut u32).write_unaligned(IP_ADAPTER_ADDRESSES_LH_SIZE as u32); // Length
        (p.add(0x004) as *mut u32).write_unaligned(iface.index); // IfIndex
        (p.add(0x008) as *mut usize).write_unaligned(next_ptr); // Next
        (p.add(0x010) as *mut usize).write_unaligned(name_ptr as usize); // AdapterName
        (p.add(0x018) as *mut usize).write_unaligned(first_unicast); // FirstUnicastAddress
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
        (p.add(0x068) as *mut u32).write_unaligned(if iface.is_up() {
            IF_OPER_STATUS_UP
        } else {
            IF_OPER_STATUS_DOWN
        }); // OperStatus
        (p.add(0x06C) as *mut u32).write_unaligned(iface.index); // Ipv6IfIndex
        // ZoneIndices[0..16]
        for z in 0..16usize {
            (p.add(0x070 + z * 4) as *mut u32).write_unaligned(iface.index);
        }
        // Vista+ link speeds & LUID
        let speed = iface.speed;
        (p.add(0x0B8) as *mut u64).write_unaligned(speed); // TransmitLinkSpeed
        (p.add(0x0C0) as *mut u64).write_unaligned(speed); // ReceiveLinkSpeed
        (p.add(0x0D8) as *mut u32).write_unaligned(if iface.is_loopback() { 75 } else { 25 }); // Ipv4Metric
        (p.add(0x0DC) as *mut u32).write_unaligned(if iface.is_loopback() { 75 } else { 25 }); // Ipv6Metric
        let luid = iface.luid();
        (p.add(0x0E0) as *mut u64).write_unaligned(luid); // Luid
        (p.add(0x0F8) as *mut u32).write_unaligned(1); // CompartmentId
        (p.add(0x10C) as *mut u32).write_unaligned(1); // ConnectionType = NET_IF_CONNECTION_DEDICATED

        // Unicast entries
        let mut v4_i = 0usize;
        let mut v6_i = 0usize;
        for (ui, &(u_off, sa_off, is_v6)) in lay.unicast_entries.iter().enumerate() {
            let up = base.add(u_off);
            let sap = base.add(sa_off);
            let u_next = lay
                .unicast_entries
                .get(ui + 1)
                .map_or(0usize, |&(nu_off, _, _)| base.add(nu_off) as usize);

            let (sa_len, prefix_len) = if !is_v6 {
                let v4 = &iface.ipv4[v4_i];
                v4_i += 1;
                (sap as *mut u16).write_unaligned(WIN_AF_INET);
                std::ptr::copy_nonoverlapping(v4.addr.as_ptr(), sap.add(4), 4);
                (16i32, v4.prefix_len)
            } else {
                let v6 = &iface.ipv6[v6_i];
                v6_i += 1;
                (sap as *mut u16).write_unaligned(WIN_AF_INET6);
                std::ptr::copy_nonoverlapping(v6.addr.as_ptr(), sap.add(8), 16);
                (sap.add(24) as *mut u32).write_unaligned(v6.scope_id);
                (28i32, v6.prefix_len)
            };

            (up.add(0x00) as *mut u32).write_unaligned(IP_ADAPTER_UNICAST_ADDRESS_LH_SIZE as u32);
            (up.add(0x04) as *mut u32).write_unaligned(0x01); // IP_ADAPTER_ADDRESS_DNS_ELIGIBLE
            (up.add(0x08) as *mut usize).write_unaligned(u_next);
            (up.add(0x10) as *mut usize).write_unaligned(sap as usize); // SOCKET_ADDRESS.lpSockaddr
            (up.add(0x18) as *mut i32).write_unaligned(sa_len); // SOCKET_ADDRESS.iSockaddrLength
            (up.add(0x20) as *mut u32).write_unaligned(1); // PrefixOrigin = Manual
            (up.add(0x24) as *mut u32).write_unaligned(1); // SuffixOrigin = Manual
            (up.add(0x28) as *mut u32).write_unaligned(4); // DadState = IpDadStatePreferred
            (up.add(0x2C) as *mut u32).write_unaligned(u32::MAX); // ValidLifetime
            (up.add(0x30) as *mut u32).write_unaligned(u32::MAX); // PreferredLifetime
            (up.add(0x34) as *mut u32).write_unaligned(u32::MAX); // LeaseLifetime
            up.add(0x38).write_unaligned(prefix_len); // OnLinkPrefixLength
        }
    }

    size.write_unaligned(needed as u32);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn if_nametoindex(name: *const libc::c_char) -> u32 {
    if name.is_null() {
        return 0;
    }
    // GetAdaptersAddresses also exposes the native BSD name as AdapterName.
    // Keep accepting it alongside the NET_LUID-based Windows name.
    let mut luid = 0;
    if ConvertInterfaceNameToLuidA(name.cast(), &mut luid) == ERROR_SUCCESS {
        return find_interface(luid).map_or(0, |iface| iface.index);
    }
    libc::if_nametoindex(name)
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
    let all = enumerate_host_interfaces();
    // On Windows GetAdaptersInfo returns IPv4-capable adapters (preferring non-loopback;
    // fall back to loopback if no non-loopback IPv4 adapter is present).
    let mut adapters: Vec<&HostInterface> = all
        .iter()
        .filter(|i| !i.ipv4.is_empty() && !i.is_loopback())
        .collect();
    if adapters.is_empty() {
        adapters = all.iter().filter(|i| !i.ipv4.is_empty()).collect();
    }
    if adapters.is_empty() {
        size.write_unaligned(0);
        return ERROR_NO_DATA;
    }

    let extra_addr_nodes: usize = adapters.iter().map(|a| a.ipv4.len().saturating_sub(1)).sum();
    let needed = adapters.len() * IP_ADAPTER_INFO_SIZE + extra_addr_nodes * IP_ADDR_STRING_SIZE;
    let avail = size.read_unaligned() as usize;
    if adapter_info.is_null() || avail < needed {
        size.write_unaligned(needed as u32);
        return ERROR_BUFFER_OVERFLOW;
    }

    let routes = query_host_ipv4_routes(&all).unwrap_or_default();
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
        (p.add(0x008) as *mut u32).write_unaligned(iface.index); // ComboIndex

        let name_bytes = iface.name.as_bytes();
        let copy_name = name_bytes.len().min(259);
        std::ptr::copy_nonoverlapping(name_bytes.as_ptr(), p.add(0x00C), copy_name);
        let copy_desc = name_bytes.len().min(131);
        std::ptr::copy_nonoverlapping(name_bytes.as_ptr(), p.add(0x110), copy_desc);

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
        (p.add(0x1B0) as *mut usize).write_unaligned(first_ip_node as usize); // CurrentIpAddress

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
            (node_p.add(0x28) as *mut u32).write_unaligned(iface.index);
        }

        // GatewayList @0x1E8: real default gateway from host routing table if present, else "0.0.0.0".
        let gw_opt = routes.iter().find(|r| {
            r.if_index == iface.index
                && r.dest == [0, 0, 0, 0]
                && r.mask == [0, 0, 0, 0]
                && r.route_type == MIB_IPROUTE_TYPE_INDIRECT
        });
        if let Some(gw) = gw_opt {
            let gw_s = format_ipv4(gw.next_hop);
            let mask_s = b"255.255.255.255";
            std::ptr::copy_nonoverlapping(gw_s.as_ptr(), p.add(0x1E8 + 0x08), gw_s.len().min(15));
            std::ptr::copy_nonoverlapping(mask_s.as_ptr(), p.add(0x1E8 + 0x18), mask_s.len());
        } else {
            let zero_ip = b"0.0.0.0";
            std::ptr::copy_nonoverlapping(zero_ip.as_ptr(), p.add(0x1E8 + 0x08), zero_ip.len());
            std::ptr::copy_nonoverlapping(zero_ip.as_ptr(), p.add(0x1E8 + 0x18), zero_ip.len());
        }
    }

    size.write_unaligned(needed as u32);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetBestInterface(dest_addr: u32, best_if_index: *mut u32) -> u32 {
    if best_if_index.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let ifaces = enumerate_host_interfaces();
    let routes = query_host_ipv4_routes(&ifaces).unwrap_or_default();
    let dest = dest_addr.to_ne_bytes();
    match best_interface_v4_with_routes(&ifaces, &routes, dest) {
        Some(idx) => {
            best_if_index.write_unaligned(idx);
            ERROR_SUCCESS
        }
        None => ERROR_NO_DATA,
    }
}

pub unsafe extern "win64" fn GetBestInterfaceEx(dest_addr: *const u8, best_if_index: *mut u32) -> u32 {
    if dest_addr.is_null() || best_if_index.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let family = (dest_addr as *const u16).read_unaligned();
    let ifaces = enumerate_host_interfaces();
    let chosen = match family {
        WIN_AF_INET => {
            let mut addr = [0u8; 4];
            std::ptr::copy_nonoverlapping(dest_addr.add(4), addr.as_mut_ptr(), 4);
            let routes = query_host_ipv4_routes(&ifaces).unwrap_or_default();
            best_interface_v4_with_routes(&ifaces, &routes, addr)
        }
        WIN_AF_INET6 => {
            let mut addr = [0u8; 16];
            std::ptr::copy_nonoverlapping(dest_addr.add(8), addr.as_mut_ptr(), 16);
            let scope_id = (dest_addr.add(24) as *const u32).read_unaligned();
            best_interface_v6(&ifaces, addr, scope_id)
        }
        _ => return ERROR_INVALID_PARAMETER,
    };
    match chosen {
        Some(idx) => {
            best_if_index.write_unaligned(idx);
            ERROR_SUCCESS
        }
        None => ERROR_NO_DATA,
    }
}

// MIB_IF_TABLE2 aligns Table to 8. Offsets below are the Win64 MIB_IF_ROW2
// layout (netioapi.h), including both 257-WCHAR strings and the flag byte.
// Darwin has no NDIS filter stack. Normal and Raw see the same link snapshot.
// The interface identity is shared with NSI. Leave unavailable permanent
// MAC and counters without Darwin equivalents zero.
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
    put32(1056, iface.mac_len as u32);
    std::ptr::copy_nonoverlapping(iface.mac.as_ptr(), row.add(1060), iface.mac_len);
    put32(1124, iface.mtu);
    put32(1128, iface.if_type);
    let connected = iface.is_up() && iface.flags & libc::IFF_RUNNING as u32 != 0;
    let (medium, access) = match iface.if_type {
        IF_TYPE_SOFTWARE_LOOPBACK => (17, 1), // NdisMediumLoopback, loopback
        IF_TYPE_PPP => (3, 3),               // WAN, point-to-point
        IF_TYPE_IEEE80211 => (16, 2),         // Native802_11, broadcast
        _ => (0, 2),                         // 802.3, broadcast
    };
    put32(1136, medium);
    put32(1144, access);
    row.add(1152).write(if connected { 0 } else { 0x10 }); // NotMediaConnected
    put32(1156, if connected { IF_OPER_STATUS_UP } else { IF_OPER_STATUS_DOWN });
    put32(1160, if iface.is_up() { 1 } else { 2 });
    put32(1164, if connected { 1 } else { 2 });
    put32(1184, 1); // NET_IF_CONNECTION_DEDICATED
    put64(1192, iface.speed);
    put64(1200, iface.speed);
    if statistics {
        for (i, value) in iface.counters.iter().enumerate() {
            put64(1208 + i * 8, u64::from(*value));
        }
    }
}

pub unsafe extern "win64" fn GetIfTable2Ex(level: u32, out: *mut *mut u8) -> u32 {
    if out.is_null() || level > 2 {
        return ERROR_INVALID_PARAMETER;
    }
    out.write_unaligned(std::ptr::null_mut());
    let ifaces = enumerate_host_interfaces();
    if ifaces.is_empty() {
        return ERROR_NO_DATA;
    }
    let table = libc::calloc(1, 8 + ifaces.len() * MIB_IF_ROW2_SIZE).cast::<u8>();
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
    for iface in enumerate_host_interfaces() {
        let matches = if luid != 0 { iface.luid() == luid } else { iface.index == index };
        if matches {
            write_if_row2(row, &iface, level != 2);
            return ERROR_SUCCESS;
        }
    }
    2 // ERROR_FILE_NOT_FOUND
}

unsafe fn write_if_row(row: *mut u8, iface: &HostInterface) {
    row.write_bytes(0, MIB_IFROW_SIZE);
    let put32 = |offset, value| row.add(offset).cast::<u32>().write_unaligned(value);
    write_wide_z(row.cast(), 256, &iface.device_name());
    put32(0x200, iface.index);
    put32(0x204, iface.if_type);
    put32(0x208, iface.mtu);
    put32(0x20c, iface.speed.min(u64::from(u32::MAX)) as u32);
    put32(0x210, iface.mac_len as u32);
    std::ptr::copy_nonoverlapping(iface.mac.as_ptr(), row.add(0x214), iface.mac_len);
    let up = iface.is_up();
    put32(0x21c, if up { 1 } else { 2 });
    put32(0x220, if up { MIB_IF_OPER_STATUS_OPERATIONAL } else { MIB_IF_OPER_STATUS_NON_OPERATIONAL });
    // Legacy MIB_IFROW omits the per-kind octet counts present in MIB_IF_ROW2.
    for (i, index) in [0, 1, 2, 3, 4, 5, 9, 10, 11, 12, 13, 17].into_iter().enumerate() {
        put32(0x228 + i * 4, iface.counters[index]);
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
    let Some(iface) = enumerate_host_interfaces().into_iter().find(|iface| iface.index == index) else {
        return err::ERROR_FILE_NOT_FOUND;
    };
    write_if_row(row, &iface);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetAdapterIndex(name: *const u16, index: *mut u32) -> u32 {
    if name.is_null() || index.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let text = read_wide_z(name, 128);
    let Some((device, id)) = text.split_once('_') else {
        return ERROR_INVALID_PARAMETER;
    };
    if !device.eq_ignore_ascii_case(r"\DEVICE\TCPIP") {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(id) = parse_interface_guid(id) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Some(iface) = enumerate_host_interfaces().into_iter().find(|iface| iface.guid() == id) else {
        return ERROR_INVALID_PARAMETER;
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
    let interfaces = enumerate_host_interfaces();
    if interfaces.is_empty() {
        return ERROR_NO_DATA;
    }
    let adapters = interfaces.iter().filter(|iface| !iface.is_loopback());
    let count = adapters.clone().count();
    let needed = 4 + count * ROW_BYTES;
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
    let mut ifaces = enumerate_host_interfaces();
    if order != FALSE {
        ifaces.sort_by_key(|i| i.index);
    }

    let needed = 4 + ifaces.len() * MIB_IFROW_SIZE;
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

    size.write_unaligned(needed as u32);
    ERROR_SUCCESS
}

/// Based on Wine 11.23 dlls/iphlpapi/iphlpapi_main.c `GetIpAddrTable` (LGPL-2.1-or-later).
pub unsafe extern "win64" fn GetIpAddrTable(ip_addr_table: *mut u8, size: *mut u32, order: BOOL) -> u32 {
    if size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let ifaces = enumerate_host_interfaces();
    let mut rows: Vec<(u32, [u8; 4], [u8; 4])> = Vec::new();
    for iface in &ifaces {
        for v4 in &iface.ipv4 {
            rows.push((iface.index, v4.addr, v4.mask));
        }
    }
    if order != FALSE {
        rows.sort_by_key(|&(_, addr, _)| u32::from_be_bytes(addr));
    } else {
        // Place non-loopback addresses ahead of loopback when unsorted (matching Wine 11.23).
        rows.sort_by_key(|&(_, addr, _)| addr[0] == 127);
    }

    let needed = 4 + rows.len() * MIB_IPADDRROW_SIZE;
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
        (row.add(0x16) as *mut u16).write_unaligned(0x0001); // wType = MIB_IPADDR_PRIMARY
    }

    size.write_unaligned(needed as u32);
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

// Darwin `<net/route.h>` constants (verified on arm64 Darwin / iOS).
const DARWIN_RT_MSGHDR_LEN: usize = 92;
const DARWIN_RTM_VERSION: u8 = 5;
const DARWIN_RTF_UP: i32 = 0x1;
const DARWIN_RTF_GATEWAY: i32 = 0x2;
const DARWIN_RTF_HOST: i32 = 0x4;
const DARWIN_RTF_REJECT: i32 = 0x8;
const DARWIN_RTF_BLACKHOLE: i32 = 0x1000;
const DARWIN_RTF_WASCLONED: i32 = 0x2_0000;
const DARWIN_RTF_IFSCOPE: i32 = 0x100_0000;
const DARWIN_RTA_DST: i32 = 0x1;
const DARWIN_RTA_GATEWAY: i32 = 0x2;
const DARWIN_RTA_NETMASK: i32 = 0x4;
const DARWIN_AF_INET: u8 = 2;
const DARWIN_AF_LINK: u8 = 18;

fn darwin_sa_step(sa_len: u8) -> usize {
    let n = sa_len as usize;
    if n == 0 { 4 } else { (n + 3) & !3 }
}

/// Parses a raw Darwin `sysctl([CTL_NET, PF_ROUTE, 0, AF_INET, NET_RT_DUMP, 0])` buffer
/// into Windows IPv4 `ForwardRow` entries without fabricating gateways or default routes.
fn parse_darwin_rt_dump(buf: &[u8], ifaces: &[HostInterface]) -> Vec<ForwardRow> {
    let mut rows: Vec<ForwardRow> = Vec::new();
    let mut off = 0usize;

    while off + DARWIN_RT_MSGHDR_LEN <= buf.len() {
        let msglen = u16::from_ne_bytes([buf[off], buf[off + 1]]) as usize;
        if msglen < DARWIN_RT_MSGHDR_LEN || off + msglen > buf.len() {
            break;
        }
        let version = buf[off + 2];
        let if_index = u16::from_ne_bytes([buf[off + 4], buf[off + 5]]) as u32;
        let flags = i32::from_ne_bytes([buf[off + 8], buf[off + 9], buf[off + 10], buf[off + 11]]);
        let addrs = i32::from_ne_bytes([buf[off + 12], buf[off + 13], buf[off + 14], buf[off + 15]]);

        let rec_end = off + msglen;
        off = rec_end;

        if version != DARWIN_RTM_VERSION
            || if_index == 0
            || (flags & DARWIN_RTF_UP) == 0
            || (flags & (DARWIN_RTF_REJECT | DARWIN_RTF_BLACKHOLE | DARWIN_RTF_WASCLONED | DARWIN_RTF_IFSCOPE)) != 0
        {
            continue;
        }

        let mut p = (rec_end - msglen) + DARWIN_RT_MSGHDR_LEN;
        let mut sa_slices: [Option<&[u8]>; 8] = [None; 8];
        for (i, slot) in sa_slices.iter_mut().enumerate() {
            if (addrs & (1 << i)) != 0 {
                if p >= rec_end {
                    break;
                }
                let sa_len = buf[p];
                let step = darwin_sa_step(sa_len);
                let avail_end = (p + (sa_len as usize).max(1)).min(rec_end);
                *slot = Some(&buf[p..avail_end]);
                p = p.saturating_add(step);
            }
        }

        let Some(dst_sa) = sa_slices[0] else {
            continue;
        };
        if (addrs & DARWIN_RTA_DST) == 0 || dst_sa.len() < 8 || dst_sa[1] != DARWIN_AF_INET {
            continue;
        }
        let dest = [dst_sa[4], dst_sa[5], dst_sa[6], dst_sa[7]];

        let mask = if (addrs & DARWIN_RTA_NETMASK) != 0 {
            if let Some(m_sa) = sa_slices[2] {
                let raw_len = m_sa[0] as usize;
                let mut m = [0u8; 4];
                if raw_len > 4 {
                    let avail = (raw_len - 4).min(4).min(m_sa.len().saturating_sub(4));
                    m[..avail].copy_from_slice(&m_sa[4..4 + avail]);
                }
                m
            } else {
                continue;
            }
        } else if (flags & DARWIN_RTF_HOST) != 0 {
            [255, 255, 255, 255]
        } else if dest == [0, 0, 0, 0] {
            [0, 0, 0, 0]
        } else {
            continue;
        };

        let Some(gw_sa) = sa_slices[1] else {
            continue;
        };
        if (addrs & DARWIN_RTA_GATEWAY) == 0 || gw_sa.len() < 2 {
            continue;
        }

        let is_gateway_flag = (flags & DARWIN_RTF_GATEWAY) != 0;
        let (next_hop, route_type, proto) = if gw_sa[1] == DARWIN_AF_INET && gw_sa.len() >= 8 {
            let gw_ip = [gw_sa[4], gw_sa[5], gw_sa[6], gw_sa[7]];
            if is_gateway_flag {
                (gw_ip, MIB_IPROUTE_TYPE_INDIRECT, MIB_IPROUTE_PROTO_NETMGMT)
            } else {
                (gw_ip, MIB_IPROUTE_TYPE_DIRECT, MIB_IPROUTE_PROTO_LOCAL)
            }
        } else if gw_sa[1] == DARWIN_AF_LINK && !is_gateway_flag {
            // Direct on-link subnet or point-to-point/VPN interface route.
            let local_ip = ifaces
                .iter()
                .find(|i| i.index == if_index)
                .and_then(|iface| {
                    iface
                        .ipv4
                        .iter()
                        .find(|v| {
                            (u32::from_be_bytes(v.addr) & u32::from_be_bytes(mask))
                                == (u32::from_be_bytes(dest) & u32::from_be_bytes(mask))
                        })
                        .or_else(|| iface.ipv4.first())
                        .map(|v| v.addr)
                })
                .unwrap_or([0, 0, 0, 0]);
            (local_ip, MIB_IPROUTE_TYPE_DIRECT, MIB_IPROUTE_PROTO_LOCAL)
        } else {
            continue;
        };

        let metric1 = ifaces
            .iter()
            .find(|i| i.index == if_index)
            .map_or(25, |i| if i.is_loopback() { 75 } else { 25 });

        if !rows.iter().any(|r| {
            r.dest == dest && r.mask == mask && r.next_hop == next_hop && r.if_index == if_index
        }) {
            rows.push(ForwardRow {
                dest,
                mask,
                next_hop,
                if_index,
                route_type,
                proto,
                metric1,
            });
        }
    }

    rows
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn query_host_ipv4_routes(ifaces: &[HostInterface]) -> Result<Vec<ForwardRow>, i32> {
    const CTL_NET: libc::c_int = 4;
    const PF_ROUTE: libc::c_int = 17;
    const AF_INET: libc::c_int = 2;
    const NET_RT_DUMP: libc::c_int = 1;

    let mut mib: [libc::c_int; 6] = [CTL_NET, PF_ROUTE, 0, AF_INET, NET_RT_DUMP, 0];
    for _ in 0..3 {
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
        if rc != 0 {
            return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO));
        }
        if needed == 0 {
            return Ok(Vec::new());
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
        if rc2 == 0 {
            buf.truncate(actual);
            return Ok(parse_darwin_rt_dump(&buf, ifaces));
        }
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO);
        if errno != libc::ENOMEM {
            return Err(errno);
        }
    }
    Err(libc::ENOMEM)
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn query_host_ipv4_routes(_ifaces: &[HostInterface]) -> Result<Vec<ForwardRow>, i32> {
    Err(libc::ENOSYS)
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

    let ifaces = enumerate_host_interfaces();
    let mut rows = match query_host_ipv4_routes(&ifaces) {
        Ok(r) => r,
        Err(errno) => {
            log::warn!("iphlpapi: GetIpForwardTable failed to query host routing table (errno={errno})");
            return ERROR_GEN_FAILURE;
        }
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

    let needed = 4 + rows.len() * MIB_IPFORWARDROW_SIZE;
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

    size.write_unaligned(needed as u32);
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
    let ifaces = enumerate_host_interfaces();
    let Ok(routes) = query_host_ipv4_routes(&ifaces) else {
        return ERROR_GEN_FAILURE;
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

pub unsafe extern "win64" fn GetUnicastIpAddressTable(family: u16, out: *mut *mut u8) -> u32 {
    netio::unicast_table(family, out)
}

pub unsafe extern "win64" fn GetUnicastIpAddressEntry(row: *mut u8) -> u32 {
    netio::unicast_entry(row).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn InitializeUnicastIpAddressEntry(row: *mut u8) {
    netio::init_unicast(row);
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

pub unsafe extern "win64" fn GetIpForwardTable2(family: u16, out: *mut *mut u8) -> u32 {
    netio::route_table(family, out)
}

pub unsafe extern "win64" fn GetIpForwardEntry2(row: *mut u8) -> u32 {
    netio::route_entry(row).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn InitializeIpForwardEntry(row: *mut u8) {
    netio::init_route(row);
}

pub unsafe extern "win64" fn GetBestRoute2(
    luid: *const u64, index: u32, source: *const u8, destination: *const u8, options: u32,
    best_route: *mut u8, best_source: *mut u8,
) -> u32 {
    netio::best_route(luid, index, source, destination, options, best_route, best_source)
        .err().unwrap_or(ERROR_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert_eq!(HeapDestroy(heap), TRUE);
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
                mac: [0; 8],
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
                mac: [0; 8],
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
        let lan_rows = parse_darwin_rt_dump(&lan_only, &ifaces);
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
        let full_rows = parse_darwin_rt_dump(&full, &ifaces);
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

        // 3. best_interface_v4_with_routes picks longest-prefix route (10.8/16 -> utun3, internet -> default en0).
        assert_eq!(best_interface_v4_with_routes(&ifaces, &full_rows, [10, 8, 5, 9]), Some(12));
        assert_eq!(best_interface_v4_with_routes(&ifaces, &full_rows, [8, 8, 8, 8]), Some(5));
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
}
