// Ported from Wine 11.23 dlls/mswsock/ and include/{mswsock,nspapi}.h (LGPL-2.1-or-later)
//! `mswsock.dll`: Winsock 2 Microsoft extensions (`AcceptEx`, `GetAcceptExSockaddrs`,
//! `TransmitFile`, `WSARecvEx`), legacy Winsock 1.1 namespace APIs (`EnumProtocolsA/W`,
//! `GetAddressByNameA/W`, `GetTypeByNameA/W`, `GetNameByTypeA/W`, `GetServiceA/W`,
//! `SetServiceA/W`), and BSD/RFC 1035 network utilities (`dn_expand`, `inet_network`,
//! `getnetbyname`, `rresvport`, `s_perror`, `rcmd`, `rexec`, `sethostname`).

use crate::com::{guid, Guid};
use crate::kernel32::file::OVERLAPPED;
use crate::misc::ws2_32::{
    self, WSAGetLastError, WSASetLastError, WsaBuf,
};
use crate::strings::{write_ansi_z, write_wide_z};
use crate::types::{
    BOOL, DWORD, HANDLE, INT, LPCSTR, LPCWSTR, LPSTR, LPVOID, LPWSTR,
};
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::mem::{offset_of, size_of};

pub(super) mod catalog;
pub(super) mod resolver;
mod services;
pub(super) mod storage;

pub(super) use resolver::{numeric_service, pack_addresses};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & Winsock/NSP error codes
// ---------------------------------------------------------------------------

const SOCKET_ERROR: INT = -1;
const INVALID_SOCKET: usize = usize::MAX;

const WSAEACCES: i32 = 10013;
const WSAEFAULT: i32 = 10014;
const WSAEINVAL: i32 = 10022;
const WSAEMSGSIZE: i32 = 10040;
const WSAEAFNOSUPPORT: i32 = 10047;
const WSAECONNREFUSED: i32 = 10061;
const WSAHOST_NOT_FOUND: i32 = 11001;
const WSATYPE_NOT_FOUND: i32 = 10109;
const WSAEPROVIDERFAILEDINIT: i32 = 10106;
const ERROR_INSUFFICIENT_BUFFER: i32 = 122;

const MSG_PARTIAL: INT = 0x8000;

const AF_INET: u16 = 2;
const AF_INET6: u16 = 23;
const SOCK_STREAM: i32 = 1;
const SOCK_DGRAM: i32 = 2;
const IPPROTO_TCP: i32 = 6;
const IPPROTO_UDP: i32 = 17;

const SERVICE_REGISTER: DWORD = 1;
const SERVICE_DEREGISTER: DWORD = 2;
const SERVICE_ADD_TYPE: DWORD = 4;
const SERVICE_DELETE_TYPE: DWORD = 5;

/// `SVCID_INET_HOSTADDRBYNAME`: `{0002A803-0000-0000-C000-000000000046}`.
const SVCID_INET_HOSTADDRBYNAME: Guid = guid("0002a803-0000-0000-c000-000000000046");

/// Construct `SVCID_TCP(port)` (`0x00090000 | port`, standard `svcguid.h` layout).
const fn svcid_tcp(port: u16) -> Guid {
    Guid::new(0x0009_0000 | (port as u32), 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46])
}

/// Construct `SVCID_UDP(port)` (`0x000A0000 | port`, standard `svcguid.h` layout).
const fn svcid_udp(port: u16) -> Guid {
    Guid::new(0x000A_0000 | (port as u32), 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46])
}

fn is_svcid_tail(g: &Guid) -> bool {
    g.d2 == 0 && g.d3 == 0 && g.d4 == [0xC0, 0, 0, 0, 0, 0, 0, 0x46]
}

// ---------------------------------------------------------------------------
// ABI structures (nspapi.h / winsock2.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SocketAddress {
    pub lp_sockaddr: *mut u8,
    pub i_sockaddr_length: INT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CsAddrInfo {
    pub local_addr: SocketAddress,
    pub remote_addr: SocketAddress,
    pub i_socket_type: INT,
    pub i_protocol: INT,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Blob {
    pub cb_size: DWORD,
    pub p_blob_data: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServiceAddress {
    pub dw_address_type: DWORD,
    pub dw_address_flags: DWORD,
    pub dw_address_length: DWORD,
    pub dw_principal_length: DWORD,
    pub lp_address: *mut u8,
    pub lp_principal: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServiceAddresses {
    pub dw_address_count: DWORD,
    pub addresses: [ServiceAddress; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServiceInfoA {
    pub lp_service_type: *mut Guid,
    pub lp_service_name: LPSTR,
    pub lp_comment: LPSTR,
    pub lp_locale: LPSTR,
    pub dw_display_hint: DWORD,
    pub dw_version: DWORD,
    pub dw_time: DWORD,
    pub lp_machine_name: LPSTR,
    pub lp_service_address: *mut ServiceAddresses,
    pub service_specific_info: Blob,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServiceInfoW {
    pub lp_service_type: *mut Guid,
    pub lp_service_name: LPWSTR,
    pub lp_comment: LPWSTR,
    pub lp_locale: LPWSTR,
    pub dw_display_hint: DWORD,
    pub dw_version: DWORD,
    pub dw_time: DWORD,
    pub lp_machine_name: LPWSTR,
    pub lp_service_address: *mut ServiceAddresses,
    pub service_specific_info: Blob,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WinNetent {
    pub n_name: *mut u8,
    pub n_aliases: *mut *mut u8,
    pub n_addrtype: i16,
    pub _pad: u16,
    pub n_net: u32,
}

// ---------------------------------------------------------------------------
// In-memory NSP service & type registry
// ---------------------------------------------------------------------------

const WELL_KNOWN_SERVICES: &[(&str, u16, bool)] = &[
    ("echo", 7, true),
    ("ftp", 21, true),
    ("ssh", 22, true),
    ("telnet", 23, true),
    ("smtp", 25, true),
    ("domain", 53, false),
    ("dns", 53, false),
    ("http", 80, true),
    ("www", 80, true),
    ("pop3", 110, true),
    ("ntp", 123, false),
    ("imap", 143, true),
    ("snmp", 161, false),
    ("ldap", 389, true),
    ("https", 443, true),
    ("smb", 445, true),
    ("smtps", 465, true),
    ("ldaps", 636, true),
    ("imaps", 993, true),
    ("pop3s", 995, true),
    ("rdp", 3389, true),
];

pub(super) fn lookup_service_type(name: &str) -> Option<Guid> {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if let Some(rest) = lower.strip_prefix("tcp/") {
        if let Ok(port) = rest.parse::<u16>() {
            return Some(svcid_tcp(port));
        }
    }
    if let Some(rest) = lower.strip_prefix("udp/") {
        if let Ok(port) = rest.parse::<u16>() {
            return Some(svcid_udp(port));
        }
    }
    if let Some(g) = catalog::class_id(&lower) {
        return Some(g);
    }
    for &(svc, port, is_tcp) in WELL_KNOWN_SERVICES {
        if lower == svc {
            return Some(if is_tcp { svcid_tcp(port) } else { svcid_udp(port) });
        }
    }
    None
}

pub(super) fn lookup_service_name(g: &Guid) -> Option<String> {
    if let Some(class) = catalog::class(*g) {
        return Some(class.name.clone());
    }
    if is_svcid_tail(g) {
        let hi = g.d1 >> 16;
        let port = (g.d1 & 0xFFFF) as u16;
        if hi == 0x0009 || hi == 0x000A {
            let want_tcp = hi == 0x0009;
            for &(svc, p, is_tcp) in WELL_KNOWN_SERVICES {
                if p == port && is_tcp == want_tcp {
                    return Some(svc.to_string());
                }
            }
            return Some(if want_tcp { format!("tcp/{port}") } else { format!("udp/{port}") });
        }
    }
    None
}

fn port_and_proto_from_svcid(g: Option<Guid>) -> (u16, i32, i32) {
    let Some(g) = g else {
        return (0, SOCK_STREAM, IPPROTO_TCP);
    };
    if is_svcid_tail(&g) {
        let hi = g.d1 >> 16;
        let port = (g.d1 & 0xFFFF) as u16;
        if hi == 0x0009 {
            return (port, SOCK_STREAM, IPPROTO_TCP);
        }
        if hi == 0x000A {
            return (port, SOCK_DGRAM, IPPROTO_UDP);
        }
    }
    (0, SOCK_STREAM, IPPROTO_TCP)
}

fn encode_win_sockaddr(ip: IpAddr, port: u16) -> Vec<u8> {
    match ip {
        IpAddr::V4(v4) => {
            let mut b = vec![0u8; 16];
            b[0..2].copy_from_slice(&AF_INET.to_le_bytes());
            b[2..4].copy_from_slice(&port.to_be_bytes());
            b[4..8].copy_from_slice(&v4.octets());
            b
        }
        IpAddr::V6(v6) => {
            let mut b = vec![0u8; 28];
            b[0..2].copy_from_slice(&AF_INET6.to_le_bytes());
            b[2..4].copy_from_slice(&port.to_be_bytes());
            b[8..24].copy_from_slice(&v6.octets());
            b
        }
    }
}

fn encode_unspecified_sockaddr(ip: IpAddr) -> Vec<u8> {
    match ip {
        IpAddr::V4(_) => encode_win_sockaddr(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        IpAddr::V6(_) => encode_win_sockaddr(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED), 0),
    }
}

// ---------------------------------------------------------------------------
// Direct Winsock 2 extension forwards (delegating to ws2_32)
// ---------------------------------------------------------------------------

type AcceptExFn = unsafe extern "win64" fn(
    usize,
    usize,
    *mut u8,
    u32,
    u32,
    u32,
    *mut u32,
    *mut OVERLAPPED,
) -> BOOL;

type GetAcceptExSockaddrsFn = unsafe extern "win64" fn(
    *const u8,
    u32,
    u32,
    u32,
    *mut *mut u8,
    *mut i32,
    *mut *mut u8,
    *mut i32,
);

type TransmitFileFn = unsafe extern "win64" fn(
    usize,
    HANDLE,
    u32,
    u32,
    *mut OVERLAPPED,
    *const c_void,
    u32,
) -> BOOL;

pub unsafe extern "win64" fn AcceptEx(
    s_listen_socket: usize,
    s_accept_socket: usize,
    lp_output_buffer: *mut u8,
    dw_receive_data_length: DWORD,
    dw_local_address_length: DWORD,
    dw_remote_address_length: DWORD,
    lpdw_bytes_received: *mut DWORD,
    lp_overlapped: *mut OVERLAPPED,
) -> BOOL {
    let target = ws2_32::wsa_extension_target(crate::WsaExtension::AcceptEx);
    let func: AcceptExFn = std::mem::transmute(target);
    func(
        s_listen_socket,
        s_accept_socket,
        lp_output_buffer,
        dw_receive_data_length,
        dw_local_address_length,
        dw_remote_address_length,
        lpdw_bytes_received,
        lp_overlapped,
    )
}

pub unsafe extern "win64" fn GetAcceptExSockaddrs(
    lp_output_buffer: *const u8,
    dw_receive_data_length: DWORD,
    dw_local_address_length: DWORD,
    dw_remote_address_length: DWORD,
    local_sockaddr: *mut *mut u8,
    local_sockaddr_length: *mut INT,
    remote_sockaddr: *mut *mut u8,
    remote_sockaddr_length: *mut INT,
) {
    let target = ws2_32::wsa_extension_target(crate::WsaExtension::GetAcceptExSockaddrs);
    let func: GetAcceptExSockaddrsFn = std::mem::transmute(target);
    func(
        lp_output_buffer,
        dw_receive_data_length,
        dw_local_address_length,
        dw_remote_address_length,
        local_sockaddr,
        local_sockaddr_length,
        remote_sockaddr,
        remote_sockaddr_length,
    );
}

pub unsafe extern "win64" fn TransmitFile(
    h_socket: usize,
    h_file: HANDLE,
    n_number_of_bytes_to_write: DWORD,
    n_number_of_bytes_per_send: DWORD,
    lp_overlapped: *mut OVERLAPPED,
    lp_transmit_buffers: *const c_void,
    dw_flags: DWORD,
) -> BOOL {
    let target = ws2_32::wsa_extension_target(crate::WsaExtension::TransmitFile);
    let func: TransmitFileFn = std::mem::transmute(target);
    func(
        h_socket,
        h_file,
        n_number_of_bytes_to_write,
        n_number_of_bytes_per_send,
        lp_overlapped,
        lp_transmit_buffers,
        dw_flags,
    )
}

// Winsock 1.1 PROTOCOL_INFOA/W (40 bytes on Win64; `lpProtocol` at offset +32).
#[repr(C)]
#[derive(Clone, Copy)]
struct ProtocolInfoA {
    dw_service_flags: DWORD,
    i_address_family: INT,
    i_max_sock_addr: INT,
    i_min_sock_addr: INT,
    i_socket_type: INT,
    i_protocol: INT,
    dw_message_size: DWORD,
    lp_protocol: LPSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ProtocolInfoW {
    dw_service_flags: DWORD,
    i_address_family: INT,
    i_max_sock_addr: INT,
    i_min_sock_addr: INT,
    i_socket_type: INT,
    i_protocol: INT,
    dw_message_size: DWORD,
    lp_protocol: LPWSTR,
}

const WSAENOBUFS: i32 = 10055;
const XP_CONNECTIONLESS: DWORD = 0x0000_0001;
const XP_GUARANTEED_DELIVERY: DWORD = 0x0000_0002;
const XP_GUARANTEED_ORDER: DWORD = 0x0000_0004;
const XP_MESSAGE_ORIENTED: DWORD = 0x0000_0008;
const XP_GRACEFUL_CLOSE: DWORD = 0x0000_0020;
const XP_EXPEDITED_DATA: DWORD = 0x0000_0040;
const XP_SUPPORTS_BROADCAST: DWORD = 0x0000_0200;
const XP_SUPPORTS_MULTICAST: DWORD = 0x0000_0400;

const _: () = {
    assert!(size_of::<ProtocolInfoA>() == 40 && size_of::<ProtocolInfoW>() == 40);
    assert!(offset_of!(ProtocolInfoA, lp_protocol) == 32);
};

// Reference: Wine 12.0-rc2 dlls/wsock32/protocol.c (2001 Stefan Leichter,
// 2008 Hans Leidekker), LGPL-2.1-or-later.
// Both versions of Winsock enumerate the same ordered transports. The
// Winsock 1.1 record contains a pointer to a trailing string rather than an
// inline name. Drop XP1_IFS_HANDLES, which has no XP_* equivalent.
unsafe fn enum_protocols(
    protocols: *const INT,
    out: *mut u8,
    length: *mut DWORD,
    wide: bool,
) -> Result<INT, u32> {
    let filter = resolver::protocols(protocols)?;
    let entries: Vec<_> = ws2_32::ordered_protocols()
        .into_iter()
        .filter(|p| filter.as_ref().is_none_or(|list| list.contains(&p.protocol)))
        .collect();
    if entries.is_empty() {
        storage::writable(length, 1)?;
        length.write_unaligned(0);
        return Ok(0);
    }
    let mut buffer = storage::Packed::default();
    buffer.reserve(entries.len() * size_of::<ProtocolInfoA>(), 8)?;
    for (i, p) in entries.iter().enumerate() {
        let ipv4 = p.family == AF_INET as i32;
        let sockaddr_len = if ipv4 { 16 } else { 28 };
        let (flags, message_size) = if p.protocol == IPPROTO_TCP {
            (
                XP_GUARANTEED_DELIVERY | XP_GUARANTEED_ORDER | XP_GRACEFUL_CLOSE | XP_EXPEDITED_DATA,
                0,
            )
        } else {
            (
                XP_CONNECTIONLESS | XP_MESSAGE_ORIENTED | XP_SUPPORTS_MULTICAST | XP_SUPPORTS_BROADCAST,
                0xffbb,
            )
        };
        let at = i * size_of::<ProtocolInfoA>();
        buffer.dword(at + offset_of!(ProtocolInfoA, dw_service_flags), flags);
        buffer.dword(at + offset_of!(ProtocolInfoA, i_address_family), p.family as u32);
        buffer.dword(at + offset_of!(ProtocolInfoA, i_max_sock_addr), sockaddr_len);
        buffer.dword(at + offset_of!(ProtocolInfoA, i_min_sock_addr), sockaddr_len);
        buffer.dword(at + offset_of!(ProtocolInfoA, i_socket_type), p.sock_type as u32);
        buffer.dword(at + offset_of!(ProtocolInfoA, i_protocol), p.protocol as u32);
        buffer.dword(at + offset_of!(ProtocolInfoA, dw_message_size), message_size);
        buffer.text(at + offset_of!(ProtocolInfoA, lp_protocol), p.name, wide)?;
    }
    buffer.publish(out, length, WSAENOBUFS as u32)?;
    Ok(entries.len() as INT)
}

pub unsafe extern "win64" fn EnumProtocolsA(
    lpi_protocols: *const INT,
    lp_protocol_buffer: *mut u8,
    lpdw_buffer_length: *mut DWORD,
) -> INT {
    services::finish(enum_protocols(lpi_protocols, lp_protocol_buffer, lpdw_buffer_length, false))
}

pub unsafe extern "win64" fn EnumProtocolsW(
    lpi_protocols: *const INT,
    lp_protocol_buffer: *mut u8,
    lpdw_buffer_length: *mut DWORD,
) -> INT {
    services::finish(enum_protocols(lpi_protocols, lp_protocol_buffer, lpdw_buffer_length, true))
}

pub unsafe extern "win64" fn WSARecvEx(s: usize, buf: *mut u8, len: INT, flags: *mut INT) -> INT {
    if len < 0 {
        WSASetLastError(WSAEINVAL);
        return SOCKET_ERROR;
    }
    if storage::writable(flags, 1).is_err()
        || (len != 0 && storage::writable(buf, len as usize).is_err())
    {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    if len == 0 {
        // A zero-length receive is valid for datagrams only.
        let mut kind = 0i32;
        let mut size = size_of::<i32>() as i32;
        if ws2_32::getsockopt(
            s,
            0xffff,
            0x1008,
            std::ptr::addr_of_mut!(kind).cast(),
            &mut size,
        ) != 0
        {
            return SOCKET_ERROR;
        }
        if kind == SOCK_STREAM {
            WSASetLastError(WSAEINVAL);
            return SOCKET_ERROR;
        }
    }
    let buffer = WsaBuf {
        len: len as u32,
        buf,
    };
    recv_ex_result(flags, |received, fl| {
        ws2_32::WSARecv(
            s,
            &buffer,
            1,
            received,
            fl,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    })
}

// WSARecvEx has an output-only flags value, unlike WSARecv. Neither
// MSG_PEEK nor MSG_OOB from a caller's old buffer can affect this receive.
// The synchronous provider writes the count even on a truncated datagram.
unsafe fn recv_ex_result(flags: *mut INT, receive: impl FnOnce(&mut u32, &mut u32) -> INT) -> INT {
    let mut bytes = 0;
    let mut provider_flags = 0;
    let partial = if receive(&mut bytes, &mut provider_flags) == 0 {
        0
    } else if WSAGetLastError() == WSAEMSGSIZE {
        MSG_PARTIAL
    } else {
        return SOCKET_ERROR;
    };
    flags.write_unaligned(partial);
    bytes as INT
}

// ---------------------------------------------------------------------------
// Winsock 1.1 NSP APIs (GetAddressByName, GetTypeByName, GetNameByType, Get/SetService)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct NsServiceInfoA {
    dw_name_space: DWORD,
    service_info: ServiceInfoA,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NsServiceInfoW {
    dw_name_space: DWORD,
    service_info: ServiceInfoW,
}

pub unsafe extern "win64" fn GetAddressByNameA(
    dw_name_space: DWORD,
    lp_service_type: *const Guid,
    lp_service_name: LPCSTR,
    lpi_protocols: *const INT,
    dw_resolution: DWORD,
    lp_service_async_info: LPVOID,
    lp_csaddr_buffer: *mut u8,
    lpdw_buffer_length: *mut DWORD,
    lp_alias_buffer: LPSTR,
    lpdw_alias_buffer_length: *mut DWORD,
) -> INT {
    services::finish(resolver::by_name(
        dw_name_space, lp_service_type, lp_service_name.cast(), lpi_protocols,
        dw_resolution, lp_service_async_info, lp_csaddr_buffer, lpdw_buffer_length,
        lp_alias_buffer.cast(), lpdw_alias_buffer_length, false,
    ))
}

pub unsafe extern "win64" fn GetAddressByNameW(
    dw_name_space: DWORD,
    lp_service_type: *const Guid,
    lp_service_name: LPCWSTR,
    lpi_protocols: *const INT,
    dw_resolution: DWORD,
    lp_service_async_info: LPVOID,
    lp_csaddr_buffer: *mut u8,
    lpdw_buffer_length: *mut DWORD,
    lp_alias_buffer: LPWSTR,
    lpdw_alias_buffer_length: *mut DWORD,
) -> INT {
    services::finish(resolver::by_name(
        dw_name_space, lp_service_type, lp_service_name.cast(), lpi_protocols,
        dw_resolution, lp_service_async_info, lp_csaddr_buffer, lpdw_buffer_length,
        lp_alias_buffer.cast(), lpdw_alias_buffer_length, true,
    ))
}

pub unsafe extern "win64" fn GetTypeByNameA(lp_service_name: LPCSTR, lp_service_type: *mut Guid) -> INT {
    services::finish(services::get_type(lp_service_name.cast(), lp_service_type, false))
}

pub unsafe extern "win64" fn GetTypeByNameW(lp_service_name: LPCWSTR, lp_service_type: *mut Guid) -> INT {
    services::finish(services::get_type(lp_service_name.cast(), lp_service_type, true))
}

pub unsafe extern "win64" fn GetNameByTypeA(
    lp_service_type: *const Guid,
    lp_service_name: LPSTR,
    dw_name_length: DWORD,
) -> INT {
    services::finish(services::get_name(
        lp_service_type, lp_service_name.cast(), dw_name_length, false,
    ))
}

pub unsafe extern "win64" fn GetNameByTypeW(
    lp_service_type: *const Guid,
    lp_service_name: LPWSTR,
    dw_name_length: DWORD,
) -> INT {
    services::finish(services::get_name(
        lp_service_type, lp_service_name.cast(), dw_name_length, true,
    ))
}

pub unsafe extern "win64" fn SetServiceA(
    dw_name_space: DWORD,
    dw_operation: DWORD,
    dw_flags: DWORD,
    lp_service_info: *const ServiceInfoA,
    lp_service_async_info: LPVOID,
    lpdw_status_flags: *mut DWORD,
) -> INT {
    services::finish(services::set(
        dw_name_space, dw_operation, dw_flags, lp_service_info.cast(),
        lp_service_async_info, lpdw_status_flags, false,
    ))
}

pub unsafe extern "win64" fn SetServiceW(
    dw_name_space: DWORD,
    dw_operation: DWORD,
    dw_flags: DWORD,
    lp_service_info: *const ServiceInfoW,
    lp_service_async_info: LPVOID,
    lpdw_status_flags: *mut DWORD,
) -> INT {
    services::finish(services::set(
        dw_name_space, dw_operation, dw_flags, lp_service_info.cast(),
        lp_service_async_info, lpdw_status_flags, true,
    ))
}

pub unsafe extern "win64" fn GetServiceA(
    dw_name_space: DWORD,
    lp_guid: *const Guid,
    lp_service_name: LPCSTR,
    dw_properties: DWORD,
    lp_buffer: *mut u8,
    lpdw_buffer_size: *mut DWORD,
    lp_service_async_info: LPVOID,
) -> INT {
    services::finish(services::get(
        dw_name_space, lp_guid, lp_service_name.cast(), dw_properties, lp_buffer,
        lpdw_buffer_size, lp_service_async_info, false,
    ))
}

pub unsafe extern "win64" fn GetServiceW(
    dw_name_space: DWORD,
    lp_guid: *const Guid,
    lp_service_name: LPCWSTR,
    dw_properties: DWORD,
    lp_buffer: *mut u8,
    lpdw_buffer_size: *mut DWORD,
    lp_service_async_info: LPVOID,
) -> INT {
    services::finish(services::get(
        dw_name_space, lp_guid, lp_service_name.cast(), dw_properties, lp_buffer,
        lpdw_buffer_size, lp_service_async_info, true,
    ))
}

// ---------------------------------------------------------------------------
// RFC 1035 DNS decompression & BSD networking utilities
// ---------------------------------------------------------------------------

/// Decompress an RFC 1035 domain name from `comp_dn` within `[msg, eomorig)`
/// into NUL-terminated `exp_dn` (capacity `length`). Returns compressed bytes
/// consumed or `-1` on error.
pub unsafe extern "win64" fn dn_expand(
    msg: *const u8,
    eomorig: *const u8,
    comp_dn: *const u8,
    exp_dn: *mut u8,
    length: INT,
) -> INT {
    if msg.is_null() || eomorig.is_null() || comp_dn.is_null() || exp_dn.is_null() || length <= 0 {
        return -1;
    }
    let Some(packet_len) = (eomorig as usize).checked_sub(msg as usize) else {
        return -1;
    };
    let Some(start) = (comp_dn as usize).checked_sub(msg as usize) else {
        return -1;
    };
    if packet_len > u16::MAX as usize
        || start >= packet_len
        || storage::readable(msg, packet_len as u32).is_err()
    {
        return -1;
    }
    let packet = std::slice::from_raw_parts(msg, packet_len);
    let mut out = Vec::new();
    let end = crate::misc::dnsapi::wire::labels(packet, start, |label| {
        if !out.is_empty() {
            out.push(b'.');
        }
        for &ch in label {
            // BSD resolver presentation form. Delimiters and binary octets
            // must round-trip without terminating or splitting the name.
            match ch {
                b'.' | b'\\' | b';' | b'@' | b'$' | b'"' | b'(' | b')' => {
                    out.extend([b'\\', ch]);
                }
                0x21..=0x7e => out.push(ch),
                _ => out.extend([b'\\', b'0' + ch / 100, b'0' + ch / 10 % 10, b'0' + ch % 10]),
            }
        }
    });
    let Some(end) = end else { return -1 };
    out.push(0);
    if out.len() > length as usize || storage::writable(exp_dn, out.len()).is_err() {
        return -1;
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), exp_dn, out.len());
    (end - start) as INT
}

/// BSD `inet_network`: parse 1..4-part IPv4 network string into host-byte-order `u32`.
pub unsafe extern "win64" fn inet_network(cp: LPCSTR) -> DWORD {
    let Ok(text) = storage::string(cp, false) else {
        return u32::MAX;
    };
    network_number(&text).unwrap_or(u32::MAX)
}

// BSD network numbers consist of one to four octets, unlike inet_addr
// whose final component may span multiple bytes. Whitespace terminates
// the value. A leading sign is never part of an octet.
fn network_number(text: &str) -> Option<u32> {
    let text = text.split(|c: char| c.is_ascii_whitespace()).next()?;
    let mut result = 0;
    for (index, part) in text.split('.').enumerate() {
        if index == 4 || !part.as_bytes().first()?.is_ascii_digit() {
            return None;
        }
        let (digits, radix) =
            if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
                (hex, 16)
            } else if part.starts_with('0') {
                (part, 8)
            } else {
                (part, 10)
            };
        if digits.starts_with('+') {
            return None;
        }
        let value = u8::from_str_radix(digits, radix).ok()?;
        result = result << 8 | u32::from(value);
    }
    Some(result)
}

struct Network {
    name: String,
    aliases: Vec<String>,
    number: u32,
}

fn network_record(database: &str, target: &str) -> Option<Network> {
    for raw in database.lines() {
        let content = raw.split('#').next().unwrap_or("");
        let mut columns = content.split_ascii_whitespace();
        let (Some(name), Some(address)) = (columns.next(), columns.next()) else {
            continue;
        };
        if !name.eq_ignore_ascii_case(target)
            && !columns.clone().any(|v| v.eq_ignore_ascii_case(target))
        {
            continue;
        }
        let Some(mut number) = network_number(address) else {
            continue;
        };
        // Preserve this provider's existing full-address loopback value,
        // including aliases from systems storing that network as just "127".
        if name.eq_ignore_ascii_case("loopback") && number == 127 {
            number = 0x7f00_0000;
        }
        return Some(Network {
            name: name.into(),
            aliases: columns.map(str::to_owned).collect(),
            number,
        });
    }
    None
}

struct ThreadNetent {
    strings: Vec<Vec<u8>>,
    aliases: Vec<*mut u8>,
    ent: WinNetent,
}

thread_local! {
    static TLS_NETENT: std::cell::RefCell<Box<ThreadNetent>> = std::cell::RefCell::new(Box::new(ThreadNetent {
        strings: Vec::new(),
        aliases: Vec::new(),
        ent: WinNetent {
            n_name: std::ptr::null_mut(),
            n_aliases: std::ptr::null_mut(),
            n_addrtype: AF_INET as i16,
            _pad: 0,
            n_net: 0,
        },
    }));
}

// Keep all strings and the terminating null pointer owned by this thread
// until its next successful lookup, including an alias used as the next key.
fn publish_network(network: Network) -> *mut WinNetent {
    TLS_NETENT.with(|cell| {
        let mut state = cell.borrow_mut();
        state.strings = std::iter::once(network.name)
            .chain(network.aliases)
            .map(|s| {
                let mut bytes = s.into_bytes();
                bytes.push(0);
                bytes
            })
            .collect();
        state.aliases = state
            .strings
            .iter_mut()
            .skip(1)
            .map(Vec::as_mut_ptr)
            .collect();
        state.aliases.push(std::ptr::null_mut());
        state.ent = WinNetent {
            n_name: state.strings[0].as_mut_ptr(),
            n_aliases: state.aliases.as_mut_ptr(),
            n_addrtype: AF_INET as i16,
            _pad: 0,
            n_net: network.number,
        };
        &mut state.ent as *mut WinNetent
    })
}

pub unsafe extern "win64" fn getnetbyname(name: LPCSTR) -> *mut WinNetent {
    if name.is_null() {
        WSASetLastError(WSAEFAULT);
        return std::ptr::null_mut();
    }
    let Ok(target) = storage::string(name, false) else {
        WSASetLastError(WSAEFAULT);
        return std::ptr::null_mut();
    };
    let found = std::fs::read_to_string("/etc/networks")
        .ok()
        .and_then(|database| network_record(&database, &target))
        .or_else(|| {
            target.eq_ignore_ascii_case("loopback").then(|| Network {
                name: "loopback".to_owned(),
                aliases: Vec::new(),
                number: 0x7f00_0000,
            })
        });
    if let Some(network) = found {
        return publish_network(network);
    }
    WSASetLastError(WSAHOST_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn s_perror(s: LPCSTR) {
    let err = WSAGetLastError();
    let prefix = if s.is_null() {
        String::new()
    } else {
        let Ok(prefix) = crate::kernel32::memory::read_terminated_text(s as usize, false, 512) else {
            WSASetLastError(WSAEFAULT);
            return;
        };
        prefix
    };
    if prefix.is_empty() {
        log::warn!("mswsock::s_perror: WSA error {err}");
    } else {
        log::warn!("mswsock::s_perror: {prefix}: WSA error {err}");
    }
}

pub unsafe extern "win64" fn sethostname(name: LPCSTR, len: INT) -> INT {
    if name.is_null() || len < 0 {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    WSASetLastError(WSAEACCES);
    SOCKET_ERROR
}

pub unsafe extern "win64" fn rresvport(port: *mut INT) -> usize {
    if port.is_null() {
        WSASetLastError(WSAEFAULT);
        return INVALID_SOCKET;
    }
    let start_port = std::ptr::read_unaligned(port);
    let s = ws2_32::socket(AF_INET as i32, SOCK_STREAM, IPPROTO_TCP);
    if s == INVALID_SOCKET {
        return INVALID_SOCKET;
    }
    let mut try_port = if (512..1024).contains(&start_port) {
        start_port as u16
    } else {
        1023u16
    };
    let last_wsa;
    loop {
        let sa = encode_win_sockaddr(IpAddr::V4(Ipv4Addr::UNSPECIFIED), try_port);
        if ws2_32::bind(s, sa.as_ptr(), sa.len() as i32) == 0 {
            std::ptr::write_unaligned(port, try_port as INT);
            return s;
        }
        let err = WSAGetLastError();
        if err == WSAEACCES || try_port <= 512 {
            last_wsa = err;
            break;
        }
        try_port -= 1;
    }
    ws2_32::closesocket(s);
    WSASetLastError(last_wsa);
    INVALID_SOCKET
}

pub unsafe extern "win64" fn rcmd(
    ahost: *mut LPSTR,
    _inport: u16,
    locuser: LPCSTR,
    remuser: LPCSTR,
    cmd: LPCSTR,
    _fd2p: *mut usize,
) -> usize {
    if ahost.is_null() || locuser.is_null() || remuser.is_null() || cmd.is_null() {
        WSASetLastError(WSAEFAULT);
        return INVALID_SOCKET;
    }
    WSASetLastError(WSAECONNREFUSED);
    INVALID_SOCKET
}

pub unsafe extern "win64" fn rexec(
    ahost: *mut LPSTR,
    _inport: u16,
    user: LPCSTR,
    passwd: LPCSTR,
    cmd: LPCSTR,
    _fd2p: *mut usize,
) -> usize {
    if ahost.is_null() || user.is_null() || passwd.is_null() || cmd.is_null() {
        WSASetLastError(WSAEFAULT);
        return INVALID_SOCKET;
    }
    WSASetLastError(WSAECONNREFUSED);
    INVALID_SOCKET
}

// ---------------------------------------------------------------------------
// Service / provider entry points (mswsock.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MigrateWinsockConfiguration(
    _ctx: LPVOID,
    _reserved1: DWORD,
    _reserved2: DWORD,
) -> DWORD {
    0
}

pub unsafe extern "win64" fn NPLoadNameSpaces(
    _version: *mut DWORD,
    _ns_buf: LPVOID,
    _buf_len: *mut DWORD,
) -> INT {
    WSASetLastError(WSAEPROVIDERFAILEDINIT);
    SOCKET_ERROR
}

pub unsafe extern "win64" fn NSPStartup(
    _provider_id: *const Guid,
    _routine_table: LPVOID,
) -> INT {
    WSASetLastError(WSAEPROVIDERFAILEDINIT);
    SOCKET_ERROR
}

pub unsafe extern "win64" fn WSPStartup(
    _version_requested: u16,
    _wsp_data: LPVOID,
    _protocol_info: LPVOID,
    _upcall_table: LPVOID,
    _proc_table: LPVOID,
) -> INT {
    WSAEPROVIDERFAILEDINIT
}

pub unsafe extern "win64" fn ServiceMain(_argc: DWORD, _argv: *mut LPWSTR) {}

pub unsafe extern "win64" fn StartWsdpService() -> DWORD {
    crate::types::err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn StopWsdpService() -> DWORD {
    0
}

pub unsafe extern "win64" fn SvchostPushServiceGlobals(_globals: LPVOID) {}

#[cfg(test)]
mod tests {
    use crate::strings::{read_ansi_z, read_wide_z};
    use super::*;
    use crate::strings::to_wide_z;
    use crate::types::TRUE;

    #[test]
    fn dn_expand_decompresses_labels_and_pointers() {
        // DNS message with:
        // offset 0: "\x03www\x07example\x03com\x00" (17 bytes)
        // offset 17: "\x03api\xC0\x04" -> "api.example.com"
        let msg: &[u8] = &[
            3, b'w', b'w', b'w',
            7, b'e', b'x', b'a', b'm', b'p', b'l', b'e',
            3, b'c', b'o', b'm', 0,
            3, b'a', b'p', b'i', 0xC0, 4,
        ];
        let mut out = [0u8; 64];
        unsafe {
            let n = dn_expand(
                msg.as_ptr(),
                msg.as_ptr().add(msg.len()),
                msg.as_ptr(),
                out.as_mut_ptr(),
                out.len() as INT,
            );
            assert_eq!(n, 17);
            assert_eq!(read_ansi_z(out.as_ptr(), out.len()), "www.example.com");

            let n2 = dn_expand(
                msg.as_ptr(),
                msg.as_ptr().add(msg.len()),
                msg.as_ptr().add(17),
                out.as_mut_ptr(),
                out.len() as INT,
            );
            assert_eq!(n2, 6);
            assert_eq!(read_ansi_z(out.as_ptr(), out.len()), "api.example.com");

            // Compression pointer loop must fail cleanly.
            let loop_msg: &[u8] = &[0xC0, 0x00];
            assert_eq!(
                dn_expand(
                    loop_msg.as_ptr(),
                    loop_msg.as_ptr().add(2),
                    loop_msg.as_ptr(),
                    out.as_mut_ptr(),
                    out.len() as INT,
                ),
                -1
            );
        }
    }

    #[test]
    fn expanded_names_escape_special_octets_and_publish_only_on_success() {
        let packet = [6, b'.', b'\\', b' ', 0, 0xff, b'A', 0];
        let expected = b"\\.\\\\\\032\\000\\255A\0";
        let mut output = [0xa5; 28];
        unsafe {
            let src = packet.as_ptr();
            let end = src.add(packet.len());
            let dest = output.as_mut_ptr().add(1);
            assert_eq!(
                dn_expand(src, end, src, dest, expected.len() as i32 - 1),
                -1
            );
            assert_eq!(output, [0xa5; 28]);
            assert_eq!(dn_expand(src, end, src, dest, expected.len() as i32), 8);
            assert_eq!(&output[1..=expected.len()], expected);
            assert_eq!(output[expected.len() + 1], 0xa5);
            assert_eq!(dn_expand(src, end, src.add(7), dest, 1), 1);
            assert_eq!(output[1], 0);
            assert_eq!(dn_expand(src, end, src, 1usize as *mut u8, 26), -1);
        }
    }

    #[test]
    fn recv_ex_ignores_caller_flags_and_reports_only_returned_datagram_bytes() {
        unsafe {
            let mut storage = [0xa5u8; 6];
            let flags = storage.as_mut_ptr().add(1).cast::<INT>();
            assert_eq!(
                recv_ex_result(flags, |n, pfl| {
                    assert_eq!(*pfl, 0);
                    *n = 3;
                    *pfl = 1;
                    0
                }),
                3
            );
            assert_eq!(flags.read_unaligned(), 0);
            assert_eq!(
                recv_ex_result(flags, |n, pfl| {
                    assert_eq!(*pfl, 0);
                    *n = 2;
                    WSASetLastError(WSAEMSGSIZE);
                    SOCKET_ERROR
                }),
                2
            );
            assert_eq!(flags.read_unaligned(), MSG_PARTIAL);
            assert_eq!(
                recv_ex_result(flags, |_, _| {
                    WSASetLastError(WSAEINVAL);
                    SOCKET_ERROR
                }),
                SOCKET_ERROR
            );
            assert_eq!(flags.read_unaligned(), MSG_PARTIAL);
            assert_eq!((storage[0], storage[5]), (0xa5, 0xa5));
            assert_eq!(
                WSARecvEx(INVALID_SOCKET, std::ptr::null_mut(), -1, flags),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEINVAL);
            assert_eq!(
                WSARecvEx(INVALID_SOCKET, 1usize as *mut u8, 4, flags),
                SOCKET_ERROR
            );
            assert_eq!(WSAGetLastError(), WSAEFAULT);
        }
    }

    #[test]
    fn inet_network_and_getnetbyname() {
        unsafe {
            assert_eq!(inet_network(c"127".as_ptr() as LPCSTR), 127);
            assert_eq!(inet_network(c"192.168.1".as_ptr() as LPCSTR), 0x00C0_A801);
            assert_eq!(inet_network(c"10.0.0.1".as_ptr() as LPCSTR), 0x0A00_0001);
            assert_eq!(inet_network(c"0x7f.0.0.1".as_ptr() as LPCSTR), 0x7F00_0001);
            assert_eq!(inet_network(c"256.1.1.1".as_ptr() as LPCSTR), u32::MAX);
            assert_eq!(inet_network(std::ptr::null()), u32::MAX);

            let ent = getnetbyname(c"loopback".as_ptr() as LPCSTR);
            assert!(!ent.is_null());
            assert_eq!((*ent).n_net, 0x7F00_0000);
            assert_eq!(read_ansi_z((*ent).n_name, 64), "loopback");
        }
    }

    #[test]
    fn network_database_returns_a_terminated_alias_list_and_canonical_name() {
        let db =
            "unrelated 10.1 # alpha\nbad 10.256 alpha\nexample 0300.0.2 Alpha beta # ignored\n";
        assert!(network_record(db, "ignored").is_none());
        assert_eq!(network_number("0x7f.0.0.01 "), Some(0x7f00_0001));
        for bad in [" 7", "2..3", "+1", "0x+1", "08.0", "1.1.1.1.1"] {
            assert_eq!(network_number(bad), None);
        }
        let selected = network_record(db, "ALPHA").unwrap();
        let p = publish_network(selected);
        unsafe {
            let row = p.read_unaligned();
            assert_eq!(row.n_net, 0x00c0_0002);
            assert_eq!(row.n_addrtype, AF_INET as i16);
            assert_eq!(read_ansi_z(row.n_name, 32), "example");
            assert_eq!(read_ansi_z(row.n_aliases.read_unaligned(), 32), "Alpha");
            assert_eq!(
                read_ansi_z(row.n_aliases.add(1).read_unaligned(), 32),
                "beta"
            );
            assert!(row.n_aliases.add(2).read_unaligned().is_null());
            assert!(getnetbyname(std::ptr::null()).is_null());
            assert_eq!(WSAGetLastError(), WSAEFAULT);
            assert_eq!(read_ansi_z(row.n_name, 32), "example");
        }
    }

    #[test]
    fn nsp_type_and_service_roundtrip() {
        unsafe {
            let mut g = Guid::ZERO;
            assert_eq!(GetTypeByNameA(c"http".as_ptr() as LPCSTR, &mut g), 0);
            assert_eq!(g, svcid_tcp(80));

            let mut buf = [0u8; 32];
            assert_eq!(GetNameByTypeA(&g, buf.as_mut_ptr(), buf.len() as DWORD), 0);
            assert_eq!(read_ansi_z(buf.as_ptr(), buf.len()), "http");

            let wide_https = to_wide_z("https");
            assert_eq!(GetTypeByNameW(wide_https.as_ptr(), &mut g), 0);
            assert_eq!(g, svcid_tcp(443));

            let mut wbuf = [0u16; 32];
            assert_eq!(GetNameByTypeW(&g, wbuf.as_mut_ptr(), (wbuf.len() * 2) as DWORD), 0);
            assert_eq!(read_wide_z(wbuf.as_ptr(), wbuf.len()), "https");

            // Register and query a custom service.
            let mut custom_guid = guid("11223344-5566-7788-99aa-bbccddeeff00");
            let mut name_a = b"TestGameSvc\0".to_vec();
            let mut comment_a = b"Lobby\0".to_vec();
            let info = ServiceInfoA {
                lp_service_type: &mut custom_guid,
                lp_service_name: name_a.as_mut_ptr(),
                lp_comment: comment_a.as_mut_ptr(),
                lp_locale: std::ptr::null_mut(),
                dw_display_hint: 1,
                dw_version: 2,
                dw_time: 3,
                lp_machine_name: std::ptr::null_mut(),
                lp_service_address: std::ptr::null_mut(),
                service_specific_info: Blob {
                    cb_size: 0,
                    p_blob_data: std::ptr::null_mut(),
                },
            };
            let mut status = 0u32;
            assert_eq!(
                SetServiceA(0, SERVICE_REGISTER, 0, &info, std::ptr::null_mut(), &mut status),
                0
            );

            let mut out_buf = [0u8; 512];
            let mut out_len = out_buf.len() as DWORD;
            let count = GetServiceA(
                0,
                &custom_guid,
                name_a.as_ptr(),
                0,
                out_buf.as_mut_ptr(),
                &mut out_len,
                std::ptr::null_mut(),
            );
            assert_eq!(count, 1);
            let ns_info = std::ptr::read_unaligned(out_buf.as_ptr() as *const NsServiceInfoA);
            assert_eq!(read_ansi_z(ns_info.service_info.lp_service_name, 64), "TestGameSvc");
            assert_eq!(read_ansi_z(ns_info.service_info.lp_comment, 64), "Lobby");

            // Deregister cleanly.
            assert_eq!(
                SetServiceA(0, SERVICE_DEREGISTER, 0, &info, std::ptr::null_mut(), &mut status),
                0
            );
        }
    }

    #[test]
    fn get_address_by_name_and_enum_protocols() {
        unsafe {
            let g = svcid_tcp(8080);
            let mut buf = [0u8; 256];
            let mut len = buf.len() as DWORD;
            let mut alias = [0u8; 64];
            let mut alias_len = alias.len() as DWORD;
            let n = GetAddressByNameA(
                0,
                &g,
                c"127.0.0.1".as_ptr() as LPCSTR,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                &mut len,
                alias.as_mut_ptr(),
                &mut alias_len,
            );
            assert_eq!(n, 1);
            let cs = std::ptr::read_unaligned(buf.as_ptr() as *const CsAddrInfo);
            assert_eq!(cs.i_socket_type, SOCK_STREAM);
            assert_eq!(cs.i_protocol, IPPROTO_TCP);
            assert_eq!(cs.remote_addr.i_sockaddr_length, 16);
            let port = u16::from_be_bytes([
                *cs.remote_addr.lp_sockaddr.add(2),
                *cs.remote_addr.lp_sockaddr.add(3),
            ]);
            assert_eq!(port, 8080);

            // EnumProtocolsA/W pack 40-byte Winsock 1.1 PROTOCOL_INFOA/W structs + trailing names.
            assert_eq!(std::mem::size_of::<ProtocolInfoA>(), 40);
            assert_eq!(std::mem::offset_of!(ProtocolInfoA, lp_protocol), 32);
            assert_eq!(std::mem::size_of::<ProtocolInfoW>(), 40);
            assert_eq!(std::mem::offset_of!(ProtocolInfoW, lp_protocol), 32);

            let mut pbuf_len = 0u32;
            let rc = EnumProtocolsA(std::ptr::null(), std::ptr::null_mut(), &mut pbuf_len);
            assert_eq!(rc, SOCKET_ERROR);
            assert_eq!(WSAGetLastError(), WSAENOBUFS);
            assert!(pbuf_len >= 4 * 40);

            let mut pbuf = vec![0u8; pbuf_len as usize];
            let count = EnumProtocolsA(std::ptr::null(), pbuf.as_mut_ptr(), &mut pbuf_len);
            assert_eq!(count, 4);
            let pi0 = std::ptr::read_unaligned(pbuf.as_ptr() as *const ProtocolInfoA);
            assert_eq!(pi0.i_address_family, AF_INET as INT);
            assert_eq!(pi0.i_protocol, IPPROTO_TCP);
            assert_eq!(read_ansi_z(pi0.lp_protocol, 32), "TCP/IP");

            let filter = [IPPROTO_UDP, 0];
            let mut wlen = 0u32;
            assert_eq!(EnumProtocolsW(filter.as_ptr(), std::ptr::null_mut(), &mut wlen), SOCKET_ERROR);
            let mut wbuf = vec![0u8; wlen as usize];
            assert_eq!(EnumProtocolsW(filter.as_ptr(), wbuf.as_mut_ptr(), &mut wlen), 2);
            let piw0 = std::ptr::read_unaligned(wbuf.as_ptr() as *const ProtocolInfoW);
            assert_eq!(piw0.i_protocol, IPPROTO_UDP);
            assert_eq!(read_wide_z(piw0.lp_protocol, 32), "UDP/IP");
        }
    }

    #[test]
    fn accept_ex_and_wsa_recv_ex_loopback() {
        unsafe {
            let mut wsa_data = [0u8; 512];
            assert_eq!(ws2_32::WSAStartup(0x0202, wsa_data.as_mut_ptr()), 0);

            let srv = ws2_32::socket(AF_INET as i32, SOCK_STREAM, IPPROTO_TCP);
            let acc = ws2_32::socket(AF_INET as i32, SOCK_STREAM, IPPROTO_TCP);
            let cli = ws2_32::socket(AF_INET as i32, SOCK_STREAM, IPPROTO_TCP);
            assert_ne!(srv, INVALID_SOCKET);
            assert_ne!(acc, INVALID_SOCKET);
            assert_ne!(cli, INVALID_SOCKET);

            let bind_sa = encode_win_sockaddr(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
            assert_eq!(ws2_32::bind(srv, bind_sa.as_ptr(), bind_sa.len() as i32), 0);
            assert_eq!(ws2_32::listen(srv, 4), 0);

            let mut srv_sa = [0u8; 16];
            let mut srv_len = 16i32;
            assert_eq!(ws2_32::getsockname(srv, srv_sa.as_mut_ptr(), &mut srv_len), 0);

            assert_eq!(ws2_32::connect(cli, srv_sa.as_ptr(), 16), 0);
            let payload = b"hello-mswsock";
            assert_eq!(
                ws2_32::send(cli, payload.as_ptr(), payload.len() as i32, 0),
                payload.len() as i32
            );

            let mut out_buf = [0u8; 128];
            let mut recvd = 0u32;
            let mut ov: OVERLAPPED = std::mem::zeroed();
            let ok = AcceptEx(srv, acc, out_buf.as_mut_ptr(), 0, 32, 32, &mut recvd, &mut ov);
            assert_eq!(ok, TRUE);

            let mut loc_ptr = std::ptr::null_mut();
            let mut loc_len = 0i32;
            let mut rem_ptr = std::ptr::null_mut();
            let mut rem_len = 0i32;
            GetAcceptExSockaddrs(
                out_buf.as_ptr(),
                0,
                32,
                32,
                &mut loc_ptr,
                &mut loc_len,
                &mut rem_ptr,
                &mut rem_len,
            );
            assert_eq!(loc_len, 16);
            assert_eq!(rem_len, 16);

            let mut rx = [0u8; 32];
            let mut flags = 0i32;
            let n = WSARecvEx(acc, rx.as_mut_ptr(), rx.len() as i32, &mut flags);
            assert_eq!(n, payload.len() as i32);
            assert_eq!(&rx[..n as usize], payload);

            ws2_32::closesocket(cli);
            ws2_32::closesocket(acc);
            ws2_32::closesocket(srv);
        }
    }
}
