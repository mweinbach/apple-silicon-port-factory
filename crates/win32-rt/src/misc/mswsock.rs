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
use crate::strings::{
    read_ansi_z, read_wide_z, write_ansi_z, write_wide_z, DEFAULT_MAX_STR_LEN,
};
use crate::types::{
    BOOL, DWORD, HANDLE, INT, LPCSTR, LPCWSTR, LPSTR, LPVOID, LPWSTR,
};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::sync::{Mutex, OnceLock};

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
const WSASERVICE_NOT_FOUND: i32 = 10108;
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

#[derive(Clone)]
struct RegisteredService {
    namespace: DWORD,
    service_type: Guid,
    name: String,
    comment: String,
    locale: String,
    machine_name: String,
    display_hint: DWORD,
    version: DWORD,
    time: DWORD,
    addresses: Vec<(DWORD, DWORD, Vec<u8>)>,
}

#[derive(Default)]
struct NspState {
    custom_types: BTreeMap<String, Guid>,
    services: Vec<RegisteredService>,
}

fn nsp_state() -> &'static Mutex<NspState> {
    static STATE: OnceLock<Mutex<NspState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(NspState::default()))
}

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

fn lookup_service_type(name: &str) -> Option<Guid> {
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
    if let Some(g) = nsp_state().lock().unwrap_or_else(|e| e.into_inner()).custom_types.get(&lower).copied() {
        return Some(g);
    }
    for &(svc, port, is_tcp) in WELL_KNOWN_SERVICES {
        if lower == svc {
            return Some(if is_tcp { svcid_tcp(port) } else { svcid_udp(port) });
        }
    }
    None
}

fn lookup_service_name(g: &Guid) -> Option<String> {
    {
        let st = nsp_state().lock().unwrap_or_else(|e| e.into_inner());
        for (name, cg) in &st.custom_types {
            if cg == g {
                return Some(name.clone());
            }
        }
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

struct ProtoSpec {
    flags: DWORD,
    af: INT,
    sockaddr_len: INT,
    sock_type: INT,
    protocol: INT,
    msg_size: DWORD,
    name: &'static str,
}

const STANDARD_PROTOCOLS: &[ProtoSpec] = &[
    ProtoSpec {
        flags: XP_GUARANTEED_DELIVERY | XP_GUARANTEED_ORDER | XP_GRACEFUL_CLOSE | XP_EXPEDITED_DATA,
        af: AF_INET as INT,
        sockaddr_len: 16,
        sock_type: SOCK_STREAM,
        protocol: IPPROTO_TCP,
        msg_size: 0,
        name: "TCP/IP",
    },
    ProtoSpec {
        flags: XP_CONNECTIONLESS | XP_MESSAGE_ORIENTED | XP_SUPPORTS_BROADCAST | XP_SUPPORTS_MULTICAST,
        af: AF_INET as INT,
        sockaddr_len: 16,
        sock_type: SOCK_DGRAM,
        protocol: IPPROTO_UDP,
        msg_size: 65467,
        name: "UDP/IP",
    },
    ProtoSpec {
        flags: XP_GUARANTEED_DELIVERY | XP_GUARANTEED_ORDER | XP_GRACEFUL_CLOSE | XP_EXPEDITED_DATA,
        af: AF_INET6 as INT,
        sockaddr_len: 28,
        sock_type: SOCK_STREAM,
        protocol: IPPROTO_TCP,
        msg_size: 0,
        name: "TCP/IPv6",
    },
    ProtoSpec {
        flags: XP_CONNECTIONLESS | XP_MESSAGE_ORIENTED | XP_SUPPORTS_MULTICAST,
        af: AF_INET6 as INT,
        sockaddr_len: 28,
        sock_type: SOCK_DGRAM,
        protocol: IPPROTO_UDP,
        msg_size: 65527,
        name: "UDP/IPv6",
    },
];

unsafe fn filter_protocols(lpi_protocols: *const INT) -> Vec<&'static ProtoSpec> {
    if lpi_protocols.is_null() {
        return STANDARD_PROTOCOLS.iter().collect();
    }
    let mut filter = Vec::new();
    for i in 0..64usize {
        let p = std::ptr::read_unaligned(lpi_protocols.add(i));
        if p == 0 {
            break;
        }
        filter.push(p);
    }
    STANDARD_PROTOCOLS
        .iter()
        .filter(|spec| filter.contains(&spec.protocol))
        .collect()
}

pub unsafe extern "win64" fn EnumProtocolsA(
    lpi_protocols: *const INT,
    lp_protocol_buffer: *mut u8,
    lpdw_buffer_length: *mut DWORD,
) -> INT {
    if lpdw_buffer_length.is_null() {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let protos = filter_protocols(lpi_protocols);
    let rec_size = std::mem::size_of::<ProtocolInfoA>();
    let mut needed = protos.len() * rec_size;
    for p in &protos {
        needed += p.name.len() + 1;
    }
    let avail = std::ptr::read_unaligned(lpdw_buffer_length) as usize;
    if lp_protocol_buffer.is_null() || avail < needed {
        std::ptr::write_unaligned(lpdw_buffer_length, needed as DWORD);
        WSASetLastError(WSAENOBUFS);
        return SOCKET_ERROR;
    }
    let mut str_off = protos.len() * rec_size;
    for (idx, p) in protos.iter().enumerate() {
        let name_ptr = lp_protocol_buffer.add(str_off);
        write_ansi_z(name_ptr, p.name.len() + 1, p.name);
        str_off += p.name.len() + 1;
        let rec = ProtocolInfoA {
            dw_service_flags: p.flags,
            i_address_family: p.af,
            i_max_sock_addr: p.sockaddr_len,
            i_min_sock_addr: p.sockaddr_len,
            i_socket_type: p.sock_type,
            i_protocol: p.protocol,
            dw_message_size: p.msg_size,
            lp_protocol: name_ptr,
        };
        std::ptr::write_unaligned(
            lp_protocol_buffer.add(idx * rec_size) as *mut ProtocolInfoA,
            rec,
        );
    }
    std::ptr::write_unaligned(lpdw_buffer_length, needed as DWORD);
    protos.len() as INT
}

pub unsafe extern "win64" fn EnumProtocolsW(
    lpi_protocols: *const INT,
    lp_protocol_buffer: *mut u8,
    lpdw_buffer_length: *mut DWORD,
) -> INT {
    if lpdw_buffer_length.is_null() {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let protos = filter_protocols(lpi_protocols);
    let rec_size = std::mem::size_of::<ProtocolInfoW>();
    let mut needed = protos.len() * rec_size;
    for p in &protos {
        needed += (p.name.encode_utf16().count() + 1) * 2;
    }
    let avail = std::ptr::read_unaligned(lpdw_buffer_length) as usize;
    if lp_protocol_buffer.is_null() || avail < needed {
        std::ptr::write_unaligned(lpdw_buffer_length, needed as DWORD);
        WSASetLastError(WSAENOBUFS);
        return SOCKET_ERROR;
    }
    let mut str_off = protos.len() * rec_size;
    for (idx, p) in protos.iter().enumerate() {
        let units = p.name.encode_utf16().count() + 1;
        let name_ptr = lp_protocol_buffer.add(str_off) as *mut u16;
        write_wide_z(name_ptr, units, p.name);
        str_off += units * 2;
        let rec = ProtocolInfoW {
            dw_service_flags: p.flags,
            i_address_family: p.af,
            i_max_sock_addr: p.sockaddr_len,
            i_min_sock_addr: p.sockaddr_len,
            i_socket_type: p.sock_type,
            i_protocol: p.protocol,
            dw_message_size: p.msg_size,
            lp_protocol: name_ptr,
        };
        std::ptr::write_unaligned(
            lp_protocol_buffer.add(idx * rec_size) as *mut ProtocolInfoW,
            rec,
        );
    }
    std::ptr::write_unaligned(lpdw_buffer_length, needed as DWORD);
    protos.len() as INT
}

pub unsafe extern "win64" fn WSARecvEx(
    s: usize,
    buf: *mut u8,
    len: INT,
    flags: *mut INT,
) -> INT {
    if flags.is_null() || (len > 0 && buf.is_null()) || len < 0 {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let mut wsa_buf = WsaBuf {
        len: len as u32,
        buf,
    };
    let mut bytes_recvd: u32 = 0;
    let mut wsa_flags: u32 = (std::ptr::read_unaligned(flags) as u32) & !(MSG_PARTIAL as u32);
    let rc = ws2_32::WSARecv(
        s,
        &mut wsa_buf,
        1,
        &mut bytes_recvd,
        &mut wsa_flags,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    );
    if rc == 0 {
        std::ptr::write_unaligned(flags, wsa_flags as INT);
        return bytes_recvd as INT;
    }
    let last_err = WSAGetLastError();
    if last_err == WSAEMSGSIZE {
        std::ptr::write_unaligned(flags, (wsa_flags as INT) | MSG_PARTIAL);
        return len;
    }
    SOCKET_ERROR
}

// ---------------------------------------------------------------------------
// Winsock 1.1 NSP APIs (GetAddressByName, GetTypeByName, GetNameByType, Get/SetService)
// ---------------------------------------------------------------------------

unsafe fn get_address_by_name_impl(
    service_type: *const Guid,
    service_name: Option<String>,
    protocols: *const INT,
    csaddr_buf: *mut u8,
    buf_len: *mut DWORD,
    write_alias: impl FnOnce(&str),
) -> INT {
    if buf_len.is_null() {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let svc_guid = if service_type.is_null() {
        None
    } else {
        Some(std::ptr::read_unaligned(service_type))
    };
    let (port, default_sock_type, default_proto) = port_and_proto_from_svcid(svc_guid);

    let mut allowed_protos: Vec<i32> = Vec::new();
    if !protocols.is_null() {
        let mut idx = 0usize;
        while idx < 64 {
            let p = std::ptr::read_unaligned(protocols.add(idx));
            if p == 0 {
                break;
            }
            allowed_protos.push(p);
            idx += 1;
        }
    }

    let host = match service_name {
        Some(s) if !s.is_empty() => s,
        _ => {
            if svc_guid == Some(SVCID_INET_HOSTADDRBYNAME) || svc_guid.is_none() {
                "localhost".to_string()
            } else {
                String::new()
            }
        }
    };

    let mut ips: Vec<IpAddr> = Vec::new();
    if let Ok(ip) = host.parse::<IpAddr>() {
        ips.push(ip);
    } else if !host.is_empty() {
        if let Ok(iter) = (host.as_str(), port).to_socket_addrs() {
            for sa in iter {
                let ip = sa.ip();
                if !ips.contains(&ip) {
                    ips.push(ip);
                }
            }
        }
    }

    // Check custom registered services when DNS did not yield an IP.
    if ips.is_empty() {
        if let Some(g) = svc_guid {
            let st = nsp_state().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(reg) = st
                .services
                .iter()
                .find(|s| s.service_type == g && (host.is_empty() || s.name.eq_ignore_ascii_case(&host)))
            {
                if reg.addresses.is_empty() {
                    ips.push(IpAddr::V4(Ipv4Addr::LOCALHOST));
                } else {
                    for (_, _, raw) in &reg.addresses {
                        if raw.len() >= 8 && u16::from_le_bytes([raw[0], raw[1]]) == AF_INET {
                            ips.push(IpAddr::V4(Ipv4Addr::new(raw[4], raw[5], raw[6], raw[7])));
                        }
                    }
                }
            }
        }
    }

    if ips.is_empty() {
        WSASetLastError(WSAHOST_NOT_FOUND);
        return 0;
    }

    // Filter protocol if requested.
    let (sock_type, proto) = if allowed_protos.is_empty() {
        (default_sock_type, default_proto)
    } else if allowed_protos.contains(&default_proto) {
        (default_sock_type, default_proto)
    } else if allowed_protos.contains(&IPPROTO_TCP) {
        (SOCK_STREAM, IPPROTO_TCP)
    } else if allowed_protos.contains(&IPPROTO_UDP) {
        (SOCK_DGRAM, IPPROTO_UDP)
    } else {
        WSASetLastError(WSAEAFNOSUPPORT);
        return 0;
    };

    let entries: Vec<(Vec<u8>, Vec<u8>)> = ips
        .iter()
        .map(|&ip| (encode_unspecified_sockaddr(ip), encode_win_sockaddr(ip, port)))
        .collect();
    let header_bytes = entries.len() * std::mem::size_of::<CsAddrInfo>();
    let addr_bytes: usize = entries.iter().map(|(l, r)| l.len() + r.len()).sum();
    let total_needed = header_bytes + addr_bytes;

    let cap = std::ptr::read_unaligned(buf_len) as usize;
    if csaddr_buf.is_null() || cap < total_needed {
        std::ptr::write_unaligned(buf_len, total_needed as DWORD);
        WSASetLastError(ERROR_INSUFFICIENT_BUFFER);
        return SOCKET_ERROR;
    }

    let mut data_off = header_bytes;
    for (i, (local, remote)) in entries.iter().enumerate() {
        let local_ptr = csaddr_buf.add(data_off);
        std::ptr::copy_nonoverlapping(local.as_ptr(), local_ptr, local.len());
        data_off += local.len();
        let remote_ptr = csaddr_buf.add(data_off);
        std::ptr::copy_nonoverlapping(remote.as_ptr(), remote_ptr, remote.len());
        data_off += remote.len();

        let info = CsAddrInfo {
            local_addr: SocketAddress {
                lp_sockaddr: local_ptr,
                i_sockaddr_length: local.len() as INT,
            },
            remote_addr: SocketAddress {
                lp_sockaddr: remote_ptr,
                i_sockaddr_length: remote.len() as INT,
            },
            i_socket_type: sock_type,
            i_protocol: proto,
        };
        let slot = (csaddr_buf as *mut CsAddrInfo).add(i);
        std::ptr::write_unaligned(slot, info);
    }

    std::ptr::write_unaligned(buf_len, total_needed as DWORD);
    write_alias(&host);
    entries.len() as INT
}

pub unsafe extern "win64" fn GetAddressByNameA(
    _dw_name_space: DWORD,
    lp_service_type: *const Guid,
    lp_service_name: LPCSTR,
    lpi_protocols: *const INT,
    _dw_resolution: DWORD,
    _lp_service_async_info: LPVOID,
    lp_csaddr_buffer: *mut u8,
    lpdw_buffer_length: *mut DWORD,
    lp_alias_buffer: LPSTR,
    lpdw_alias_buffer_length: *mut DWORD,
) -> INT {
    let name = if lp_service_name.is_null() {
        None
    } else {
        Some(read_ansi_z(lp_service_name, DEFAULT_MAX_STR_LEN))
    };
    get_address_by_name_impl(
        lp_service_type,
        name,
        lpi_protocols,
        lp_csaddr_buffer,
        lpdw_buffer_length,
        |alias| {
            if !lp_alias_buffer.is_null() && !lpdw_alias_buffer_length.is_null() {
                let cap = std::ptr::read_unaligned(lpdw_alias_buffer_length) as usize;
                let needed = alias.len() + 2;
                if cap >= needed {
                    let n = write_ansi_z(lp_alias_buffer, cap - 1, alias);
                    std::ptr::write_unaligned(lp_alias_buffer.add(n + 1), 0u8);
                    std::ptr::write_unaligned(lpdw_alias_buffer_length, (n + 2) as DWORD);
                } else {
                    std::ptr::write_unaligned(lpdw_alias_buffer_length, needed as DWORD);
                }
            }
        },
    )
}

pub unsafe extern "win64" fn GetAddressByNameW(
    _dw_name_space: DWORD,
    lp_service_type: *const Guid,
    lp_service_name: LPCWSTR,
    lpi_protocols: *const INT,
    _dw_resolution: DWORD,
    _lp_service_async_info: LPVOID,
    lp_csaddr_buffer: *mut u8,
    lpdw_buffer_length: *mut DWORD,
    lp_alias_buffer: LPWSTR,
    lpdw_alias_buffer_length: *mut DWORD,
) -> INT {
    let name = if lp_service_name.is_null() {
        None
    } else {
        Some(read_wide_z(lp_service_name, DEFAULT_MAX_STR_LEN))
    };
    get_address_by_name_impl(
        lp_service_type,
        name,
        lpi_protocols,
        lp_csaddr_buffer,
        lpdw_buffer_length,
        |alias| {
            if !lp_alias_buffer.is_null() && !lpdw_alias_buffer_length.is_null() {
                let cap_bytes = std::ptr::read_unaligned(lpdw_alias_buffer_length) as usize;
                let cap_chars = cap_bytes / 2;
                let needed_chars = alias.encode_utf16().count() + 2;
                if cap_chars >= needed_chars {
                    let n = write_wide_z(lp_alias_buffer, cap_chars - 1, alias);
                    std::ptr::write_unaligned(lp_alias_buffer.add(n + 1), 0u16);
                    std::ptr::write_unaligned(lpdw_alias_buffer_length, ((n + 2) * 2) as DWORD);
                } else {
                    std::ptr::write_unaligned(lpdw_alias_buffer_length, (needed_chars * 2) as DWORD);
                }
            }
        },
    )
}

pub unsafe extern "win64" fn GetTypeByNameA(lp_service_name: LPCSTR, lp_service_type: *mut Guid) -> INT {
    if lp_service_name.is_null() || lp_service_type.is_null() {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let name = read_ansi_z(lp_service_name, DEFAULT_MAX_STR_LEN);
    match lookup_service_type(&name) {
        Some(g) => {
            std::ptr::write_unaligned(lp_service_type, g);
            0
        }
        None => {
            WSASetLastError(WSATYPE_NOT_FOUND);
            SOCKET_ERROR
        }
    }
}

pub unsafe extern "win64" fn GetTypeByNameW(lp_service_name: LPCWSTR, lp_service_type: *mut Guid) -> INT {
    if lp_service_name.is_null() || lp_service_type.is_null() {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let name = read_wide_z(lp_service_name, DEFAULT_MAX_STR_LEN);
    match lookup_service_type(&name) {
        Some(g) => {
            std::ptr::write_unaligned(lp_service_type, g);
            0
        }
        None => {
            WSASetLastError(WSATYPE_NOT_FOUND);
            SOCKET_ERROR
        }
    }
}

pub unsafe extern "win64" fn GetNameByTypeA(
    lp_service_type: *const Guid,
    lp_service_name: LPSTR,
    dw_name_length: DWORD,
) -> INT {
    if lp_service_type.is_null() || lp_service_name.is_null() {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let g = std::ptr::read_unaligned(lp_service_type);
    let Some(name) = lookup_service_name(&g) else {
        WSASetLastError(WSATYPE_NOT_FOUND);
        return SOCKET_ERROR;
    };
    if (dw_name_length as usize) < name.len() + 1 {
        WSASetLastError(ERROR_INSUFFICIENT_BUFFER);
        return SOCKET_ERROR;
    }
    write_ansi_z(lp_service_name, dw_name_length as usize, &name);
    0
}

pub unsafe extern "win64" fn GetNameByTypeW(
    lp_service_type: *const Guid,
    lp_service_name: LPWSTR,
    dw_name_length: DWORD,
) -> INT {
    if lp_service_type.is_null() || lp_service_name.is_null() {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let g = std::ptr::read_unaligned(lp_service_type);
    let Some(name) = lookup_service_name(&g) else {
        WSASetLastError(WSATYPE_NOT_FOUND);
        return SOCKET_ERROR;
    };
    let needed_bytes = (name.encode_utf16().count() + 1) * 2;
    if (dw_name_length as usize) < needed_bytes {
        WSASetLastError(ERROR_INSUFFICIENT_BUFFER);
        return SOCKET_ERROR;
    }
    write_wide_z(lp_service_name, (dw_name_length as usize) / 2, &name);
    0
}

unsafe fn set_service_impl(
    dw_name_space: DWORD,
    dw_operation: DWORD,
    service_type: Guid,
    name: String,
    comment: String,
    locale: String,
    machine_name: String,
    display_hint: DWORD,
    version: DWORD,
    time: DWORD,
    addresses: Vec<(DWORD, DWORD, Vec<u8>)>,
    lpdw_status_flags: *mut DWORD,
) -> INT {
    if !lpdw_status_flags.is_null() {
        std::ptr::write_unaligned(lpdw_status_flags, 0);
    }
    let mut st = nsp_state().lock().unwrap_or_else(|e| e.into_inner());
    match dw_operation {
        SERVICE_ADD_TYPE => {
            if !name.is_empty() {
                st.custom_types.insert(name.to_ascii_lowercase(), service_type);
            }
            0
        }
        SERVICE_DELETE_TYPE => {
            if !name.is_empty() {
                st.custom_types.remove(&name.to_ascii_lowercase());
            } else {
                st.custom_types.retain(|_, v| *v != service_type);
            }
            0
        }
        SERVICE_REGISTER => {
            st.services.retain(|s| {
                !(s.service_type == service_type && s.name.eq_ignore_ascii_case(&name))
            });
            st.services.push(RegisteredService {
                namespace: dw_name_space,
                service_type,
                name,
                comment,
                locale,
                machine_name,
                display_hint,
                version,
                time,
                addresses,
            });
            0
        }
        SERVICE_DEREGISTER => {
            st.services.retain(|s| {
                !(s.service_type == service_type && s.name.eq_ignore_ascii_case(&name))
            });
            0
        }
        _ => {
            WSASetLastError(WSAEINVAL);
            SOCKET_ERROR
        }
    }
}

unsafe fn read_service_addresses(p: *const ServiceAddresses) -> Vec<(DWORD, DWORD, Vec<u8>)> {
    if p.is_null() {
        return Vec::new();
    }
    let count = std::ptr::read_unaligned(std::ptr::addr_of!((*p).dw_address_count)).min(64) as usize;
    let base = std::ptr::addr_of!((*p).addresses) as *const ServiceAddress;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let sa = std::ptr::read_unaligned(base.add(i));
        let mut bytes = Vec::new();
        if !sa.lp_address.is_null() && sa.dw_address_length > 0 {
            let len = (sa.dw_address_length as usize).min(256);
            bytes.resize(len, 0);
            std::ptr::copy_nonoverlapping(sa.lp_address, bytes.as_mut_ptr(), len);
        }
        out.push((sa.dw_address_type, sa.dw_address_flags, bytes));
    }
    out
}

pub unsafe extern "win64" fn SetServiceA(
    dw_name_space: DWORD,
    dw_operation: DWORD,
    _dw_flags: DWORD,
    lp_service_info: *const ServiceInfoA,
    _lp_service_async_info: LPVOID,
    lpdw_status_flags: *mut DWORD,
) -> INT {
    if lp_service_info.is_null() {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let info = std::ptr::read_unaligned(lp_service_info);
    if info.lp_service_type.is_null() {
        WSASetLastError(WSAEINVAL);
        return SOCKET_ERROR;
    }
    let g = std::ptr::read_unaligned(info.lp_service_type);
    let name = read_ansi_z(info.lp_service_name, DEFAULT_MAX_STR_LEN);
    let comment = read_ansi_z(info.lp_comment, DEFAULT_MAX_STR_LEN);
    let locale = read_ansi_z(info.lp_locale, DEFAULT_MAX_STR_LEN);
    let machine = read_ansi_z(info.lp_machine_name, DEFAULT_MAX_STR_LEN);
    let addrs = read_service_addresses(info.lp_service_address);
    set_service_impl(
        dw_name_space,
        dw_operation,
        g,
        name,
        comment,
        locale,
        machine,
        info.dw_display_hint,
        info.dw_version,
        info.dw_time,
        addrs,
        lpdw_status_flags,
    )
}

pub unsafe extern "win64" fn SetServiceW(
    dw_name_space: DWORD,
    dw_operation: DWORD,
    _dw_flags: DWORD,
    lp_service_info: *const ServiceInfoW,
    _lp_service_async_info: LPVOID,
    lpdw_status_flags: *mut DWORD,
) -> INT {
    if lp_service_info.is_null() {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let info = std::ptr::read_unaligned(lp_service_info);
    if info.lp_service_type.is_null() {
        WSASetLastError(WSAEINVAL);
        return SOCKET_ERROR;
    }
    let g = std::ptr::read_unaligned(info.lp_service_type);
    let name = read_wide_z(info.lp_service_name, DEFAULT_MAX_STR_LEN);
    let comment = read_wide_z(info.lp_comment, DEFAULT_MAX_STR_LEN);
    let locale = read_wide_z(info.lp_locale, DEFAULT_MAX_STR_LEN);
    let machine = read_wide_z(info.lp_machine_name, DEFAULT_MAX_STR_LEN);
    let addrs = read_service_addresses(info.lp_service_address);
    set_service_impl(
        dw_name_space,
        dw_operation,
        g,
        name,
        comment,
        locale,
        machine,
        info.dw_display_hint,
        info.dw_version,
        info.dw_time,
        addrs,
        lpdw_status_flags,
    )
}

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

pub unsafe extern "win64" fn GetServiceA(
    dw_name_space: DWORD,
    lp_guid: *const Guid,
    lp_service_name: LPCSTR,
    _dw_properties: DWORD,
    lp_buffer: *mut u8,
    lpdw_buffer_size: *mut DWORD,
    _lp_service_async_info: LPVOID,
) -> INT {
    if lp_guid.is_null() || lpdw_buffer_size.is_null() {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let target_guid = std::ptr::read_unaligned(lp_guid);
    let target_name = read_ansi_z(lp_service_name, DEFAULT_MAX_STR_LEN);
    let found = {
        let st = nsp_state().lock().unwrap_or_else(|e| e.into_inner());
        st.services
            .iter()
            .find(|s| {
                (dw_name_space == 0 || s.namespace == dw_name_space)
                    && s.service_type == target_guid
                    && (target_name.is_empty() || s.name.eq_ignore_ascii_case(&target_name))
            })
            .cloned()
    };
    let Some(svc) = found else {
        WSASetLastError(WSASERVICE_NOT_FOUND);
        return 0;
    };

    let hdr_size = std::mem::size_of::<NsServiceInfoA>();
    let guid_size = std::mem::size_of::<Guid>();
    let total = hdr_size
        + guid_size
        + (svc.name.len() + 1)
        + (svc.comment.len() + 1)
        + (svc.locale.len() + 1)
        + (svc.machine_name.len() + 1);
    let cap = std::ptr::read_unaligned(lpdw_buffer_size) as usize;
    if lp_buffer.is_null() || cap < total {
        std::ptr::write_unaligned(lpdw_buffer_size, total as DWORD);
        WSASetLastError(ERROR_INSUFFICIENT_BUFFER);
        return SOCKET_ERROR;
    }

    let mut off = hdr_size;
    let guid_ptr = lp_buffer.add(off) as *mut Guid;
    std::ptr::write_unaligned(guid_ptr, svc.service_type);
    off += guid_size;

    let name_ptr = lp_buffer.add(off);
    write_ansi_z(name_ptr, svc.name.len() + 1, &svc.name);
    off += svc.name.len() + 1;

    let comment_ptr = lp_buffer.add(off);
    write_ansi_z(comment_ptr, svc.comment.len() + 1, &svc.comment);
    off += svc.comment.len() + 1;

    let locale_ptr = lp_buffer.add(off);
    write_ansi_z(locale_ptr, svc.locale.len() + 1, &svc.locale);
    off += svc.locale.len() + 1;

    let machine_ptr = lp_buffer.add(off);
    write_ansi_z(machine_ptr, svc.machine_name.len() + 1, &svc.machine_name);

    let out = NsServiceInfoA {
        dw_name_space: svc.namespace,
        service_info: ServiceInfoA {
            lp_service_type: guid_ptr,
            lp_service_name: name_ptr,
            lp_comment: comment_ptr,
            lp_locale: locale_ptr,
            dw_display_hint: svc.display_hint,
            dw_version: svc.version,
            dw_time: svc.time,
            lp_machine_name: machine_ptr,
            lp_service_address: std::ptr::null_mut(),
            service_specific_info: Blob {
                cb_size: 0,
                p_blob_data: std::ptr::null_mut(),
            },
        },
    };
    std::ptr::write_unaligned(lp_buffer as *mut NsServiceInfoA, out);
    std::ptr::write_unaligned(lpdw_buffer_size, total as DWORD);
    1
}

pub unsafe extern "win64" fn GetServiceW(
    dw_name_space: DWORD,
    lp_guid: *const Guid,
    lp_service_name: LPCWSTR,
    _dw_properties: DWORD,
    lp_buffer: *mut u8,
    lpdw_buffer_size: *mut DWORD,
    _lp_service_async_info: LPVOID,
) -> INT {
    if lp_guid.is_null() || lpdw_buffer_size.is_null() {
        WSASetLastError(WSAEFAULT);
        return SOCKET_ERROR;
    }
    let target_guid = std::ptr::read_unaligned(lp_guid);
    let target_name = read_wide_z(lp_service_name, DEFAULT_MAX_STR_LEN);
    let found = {
        let st = nsp_state().lock().unwrap_or_else(|e| e.into_inner());
        st.services
            .iter()
            .find(|s| {
                (dw_name_space == 0 || s.namespace == dw_name_space)
                    && s.service_type == target_guid
                    && (target_name.is_empty() || s.name.eq_ignore_ascii_case(&target_name))
            })
            .cloned()
    };
    let Some(svc) = found else {
        WSASetLastError(WSASERVICE_NOT_FOUND);
        return 0;
    };

    let name_u16_len = svc.name.encode_utf16().count() + 1;
    let comment_u16_len = svc.comment.encode_utf16().count() + 1;
    let locale_u16_len = svc.locale.encode_utf16().count() + 1;
    let machine_u16_len = svc.machine_name.encode_utf16().count() + 1;

    let hdr_size = std::mem::size_of::<NsServiceInfoW>();
    let guid_size = std::mem::size_of::<Guid>();
    let total = hdr_size
        + guid_size
        + (name_u16_len + comment_u16_len + locale_u16_len + machine_u16_len) * 2;
    let cap = std::ptr::read_unaligned(lpdw_buffer_size) as usize;
    if lp_buffer.is_null() || cap < total {
        std::ptr::write_unaligned(lpdw_buffer_size, total as DWORD);
        WSASetLastError(ERROR_INSUFFICIENT_BUFFER);
        return SOCKET_ERROR;
    }

    let mut off = hdr_size;
    let guid_ptr = lp_buffer.add(off) as *mut Guid;
    std::ptr::write_unaligned(guid_ptr, svc.service_type);
    off += guid_size;

    let name_ptr = lp_buffer.add(off) as *mut u16;
    write_wide_z(name_ptr, name_u16_len, &svc.name);
    off += name_u16_len * 2;

    let comment_ptr = lp_buffer.add(off) as *mut u16;
    write_wide_z(comment_ptr, comment_u16_len, &svc.comment);
    off += comment_u16_len * 2;

    let locale_ptr = lp_buffer.add(off) as *mut u16;
    write_wide_z(locale_ptr, locale_u16_len, &svc.locale);
    off += locale_u16_len * 2;

    let machine_ptr = lp_buffer.add(off) as *mut u16;
    write_wide_z(machine_ptr, machine_u16_len, &svc.machine_name);

    let out = NsServiceInfoW {
        dw_name_space: svc.namespace,
        service_info: ServiceInfoW {
            lp_service_type: guid_ptr,
            lp_service_name: name_ptr,
            lp_comment: comment_ptr,
            lp_locale: locale_ptr,
            dw_display_hint: svc.display_hint,
            dw_version: svc.version,
            dw_time: svc.time,
            lp_machine_name: machine_ptr,
            lp_service_address: std::ptr::null_mut(),
            service_specific_info: Blob {
                cb_size: 0,
                p_blob_data: std::ptr::null_mut(),
            },
        },
    };
    std::ptr::write_unaligned(lp_buffer as *mut NsServiceInfoW, out);
    std::ptr::write_unaligned(lpdw_buffer_size, total as DWORD);
    1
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
    let msg_addr = msg as usize;
    let end_addr = eomorig as usize;
    let start_addr = comp_dn as usize;
    if end_addr <= msg_addr || start_addr < msg_addr || start_addr >= end_addr {
        return -1;
    }
    let msg_len = end_addr - msg_addr;
    let mut pos = start_addr - msg_addr;
    let mut consumed: Option<usize> = None;
    let mut out = Vec::<u8>::new();
    let max_out = (length as usize) - 1;
    let mut jumps = 0usize;

    loop {
        if pos >= msg_len {
            return -1;
        }
        let b = std::ptr::read_unaligned(msg.add(pos));
        if b == 0 {
            if consumed.is_none() {
                consumed = Some((pos + 1) - (start_addr - msg_addr));
            }
            break;
        }
        let kind = b & 0xC0;
        if kind == 0xC0 {
            if pos + 1 >= msg_len {
                return -1;
            }
            let b2 = std::ptr::read_unaligned(msg.add(pos + 1));
            if consumed.is_none() {
                consumed = Some((pos + 2) - (start_addr - msg_addr));
            }
            let ptr_off = (((b & 0x3F) as usize) << 8) | (b2 as usize);
            if ptr_off >= msg_len {
                return -1;
            }
            jumps += 1;
            if jumps > 128 {
                return -1;
            }
            pos = ptr_off;
        } else if kind == 0 {
            let label_len = b as usize;
            pos += 1;
            if pos + label_len > msg_len {
                return -1;
            }
            if !out.is_empty() {
                if out.len() >= max_out {
                    return -1;
                }
                out.push(b'.');
            }
            if out.len() + label_len > max_out {
                return -1;
            }
            for i in 0..label_len {
                out.push(std::ptr::read_unaligned(msg.add(pos + i)));
            }
            pos += label_len;
        } else {
            return -1;
        }
    }

    if !out.is_empty() {
        std::ptr::copy_nonoverlapping(out.as_ptr(), exp_dn, out.len());
    }
    std::ptr::write_unaligned(exp_dn.add(out.len()), 0u8);
    consumed.unwrap_or(0) as INT
}

/// BSD `inet_network`: parse 1..4-part IPv4 network string into host-byte-order `u32`.
pub unsafe extern "win64" fn inet_network(cp: LPCSTR) -> DWORD {
    if cp.is_null() {
        return u32::MAX;
    }
    let s = read_ansi_z(cp, 256);
    if s.is_empty() {
        return u32::MAX;
    }
    let mut parts = Vec::with_capacity(4);
    for tok in s.split('.') {
        if tok.is_empty() || parts.len() >= 4 {
            return u32::MAX;
        }
        let val = if let Some(hex) = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")) {
            u32::from_str_radix(hex, 16).ok()
        } else if tok.len() > 1 && tok.starts_with('0') {
            u32::from_str_radix(&tok[1..], 8).ok()
        } else {
            tok.parse::<u32>().ok()
        };
        let Some(v) = val else {
            return u32::MAX;
        };
        if v > 0xFF {
            return u32::MAX;
        }
        parts.push(v);
    }
    let mut out = 0u32;
    for p in parts {
        out = (out << 8) | p;
    }
    out
}

struct ThreadNetent {
    name: Vec<u8>,
    aliases: [*mut u8; 1],
    ent: WinNetent,
}

thread_local! {
    static TLS_NETENT: std::cell::RefCell<Box<ThreadNetent>> = std::cell::RefCell::new(Box::new(ThreadNetent {
        name: Vec::new(),
        aliases: [std::ptr::null_mut()],
        ent: WinNetent {
            n_name: std::ptr::null_mut(),
            n_aliases: std::ptr::null_mut(),
            n_addrtype: AF_INET as i16,
            _pad: 0,
            n_net: 0,
        },
    }));
}

pub unsafe extern "win64" fn getnetbyname(name: LPCSTR) -> *mut WinNetent {
    if name.is_null() {
        WSASetLastError(WSAEFAULT);
        return std::ptr::null_mut();
    }
    let target = read_ansi_z(name, 256);
    let lower = target.to_ascii_lowercase();
    let net_val: Option<(String, u32)> = match lower.as_str() {
        "loopback" => Some(("loopback".to_string(), 0x7F00_0000)),
        "localnet" => Some(("localnet".to_string(), 0x0000_0000)),
        _ => std::fs::read_to_string("/etc/networks").ok().and_then(|txt| {
            for line in txt.lines() {
                let line = line.split('#').next().unwrap_or("").trim();
                let mut it = line.split_whitespace();
                let Some(cname) = it.next() else { continue };
                let Some(addr_str) = it.next() else { continue };
                let matches = cname.eq_ignore_ascii_case(&target)
                    || it.any(|a| a.eq_ignore_ascii_case(&target));
                if matches {
                    let mut c = addr_str.as_bytes().to_vec();
                    c.push(0);
                    let n = inet_network(c.as_ptr());
                    if n != u32::MAX {
                        return Some((cname.to_string(), n));
                    }
                }
            }
            None
        }),
    };
    let Some((canon, net)) = net_val else {
        WSASetLastError(WSAHOST_NOT_FOUND);
        return std::ptr::null_mut();
    };
    TLS_NETENT.with(|cell| {
        let mut st = cell.borrow_mut();
        st.name = canon.into_bytes();
        st.name.push(0);
        st.aliases[0] = std::ptr::null_mut();
        let name_ptr = st.name.as_mut_ptr();
        let alias_ptr = st.aliases.as_mut_ptr();
        st.ent = WinNetent {
            n_name: name_ptr,
            n_aliases: alias_ptr,
            n_addrtype: AF_INET as i16,
            _pad: 0,
            n_net: net,
        };
        &mut st.ent as *mut WinNetent
    })
}

pub unsafe extern "win64" fn s_perror(s: LPCSTR) {
    let prefix = if s.is_null() {
        String::new()
    } else {
        read_ansi_z(s, 512)
    };
    let err = WSAGetLastError();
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
