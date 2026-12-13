//! Address pairs shared by the Winsock 1.1 and 2 name-space APIs. The
//! Winsock 2 service path handles numeric addresses and localhost only.
//! The older GetAddressByName resolver falls through to its existing host
//! resolver only for Internet service classes and a full DNS search.

use super::catalog::{self, Address, Instance, NS_TCPIP_LOCAL};
use super::storage::{read, string, writable, Packed};
use super::*;
use std::mem::{offset_of, size_of};
use std::net::Ipv6Addr;

const NS_TCPIP_HOSTS: u32 = 11;
const NS_DNS: u32 = 12;
const RES_SOFT_SEARCH: u32 = 1;
const RES_FIND_MULTIPLE: u32 = 2;
const RES_SERVICE: u32 = 4;
const ERROR_INVALID_PARAMETER: u32 = 87;

const _: () = {
    assert!(size_of::<CsAddrInfo>() == 40 && offset_of!(CsAddrInfo, remote_addr) == 16);
    assert!(size_of::<SocketAddress>() == 16 && offset_of!(SocketAddress, i_sockaddr_length) == 8);
};

pub(in crate::misc) fn pack_addresses(
    buffer: &mut Packed,
    addresses: &[Address],
) -> Result<usize, u32> {
    let start = buffer.reserve(addresses.len() * size_of::<CsAddrInfo>(), 8)?;
    for (i, address) in addresses.iter().enumerate() {
        let at = start + i * size_of::<CsAddrInfo>();
        for (slot, bytes) in [
            (offset_of!(CsAddrInfo, local_addr), &address.local),
            (offset_of!(CsAddrInfo, remote_addr), &address.remote),
        ] {
            buffer.payload(at + slot + offset_of!(SocketAddress, lp_sockaddr), bytes, 4)?;
            buffer.dword(
                at + slot + offset_of!(SocketAddress, i_sockaddr_length),
                bytes.len() as u32,
            );
        }
        buffer.dword(
            at + offset_of!(CsAddrInfo, i_socket_type),
            address.socket_type as u32,
        );
        buffer.dword(
            at + offset_of!(CsAddrInfo, i_protocol),
            address.protocol as u32,
        );
    }
    Ok(start)
}

fn internet_id(id: Guid) -> bool {
    id == SVCID_INET_HOSTADDRBYNAME || (is_svcid_tail(&id) && matches!(id.d1 >> 16, 9 | 10))
}

pub(super) fn transports(id: Guid) -> Vec<(u16, i32, i32)> {
    if id == SVCID_INET_HOSTADDRBYNAME {
        return vec![(0, SOCK_STREAM, IPPROTO_TCP), (0, SOCK_DGRAM, IPPROTO_UDP)];
    }
    if internet_id(id) {
        return vec![port_and_proto_from_svcid(Some(id))];
    }
    let mut result = Vec::new();
    if let Some(class) = catalog::class(id) {
        for value in &class.values {
            // TCP and UDP class port attributes are REG_DWORD values in
            // host byte order, not a sockaddr's network-order port.
            if value.kind != 4 || value.data.len() != 4 {
                continue;
            }
            let port = u32::from_le_bytes(value.data[..4].try_into().unwrap());
            let Ok(port) = u16::try_from(port) else {
                continue;
            };
            if value.name.eq_ignore_ascii_case("TcpPort") {
                result.push((port, SOCK_STREAM, IPPROTO_TCP));
            } else if value.name.eq_ignore_ascii_case("UdpPort") {
                result.push((port, SOCK_DGRAM, IPPROTO_UDP));
            }
        }
    }
    result
}

fn address_for(ip: IpAddr, transport: (u16, i32, i32), bind: bool) -> Address {
    let (port, socket_type, protocol) = transport;
    let mut remote = encode_win_sockaddr(ip, port);
    let mut local = encode_unspecified_sockaddr(ip);
    if bind {
        std::mem::swap(&mut local, &mut remote);
    }
    Address {
        local,
        remote,
        socket_type,
        protocol,
        kind: u32::from(if ip.is_ipv4() { AF_INET } else { AF_INET6 }),
        ..Address::default()
    }
}

pub(in crate::misc) fn numeric_service(
    namespace: u32,
    id: Option<Guid>,
    name: &str,
) -> Option<Instance> {
    let id = id.unwrap_or(SVCID_INET_HOSTADDRBYNAME);
    if !matches!(namespace, 0 | NS_TCPIP_LOCAL | NS_TCPIP_HOSTS | NS_DNS) {
        return None;
    }
    let ips = if name.eq_ignore_ascii_case("localhost") || name.eq_ignore_ascii_case("localhost.") {
        vec![
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ]
    } else {
        vec![name.parse().ok()?]
    };
    let transports = transports(id);
    if transports.is_empty() {
        return None;
    }
    let mut addresses = Vec::new();
    for ip in ips {
        for transport in &transports {
            addresses.push(address_for(ip, *transport, false));
        }
    }
    Some(Instance {
        namespace: if namespace == 0 {
            NS_TCPIP_LOCAL
        } else {
            namespace
        },
        id,
        name: name.to_owned(),
        addresses,
        ..Instance::default()
    })
}

fn resolve(namespace: u32, id: Guid, name: &str, flags: u32, bind: bool) -> Vec<Address> {
    if !matches!(namespace, 0 | NS_TCPIP_LOCAL | NS_TCPIP_HOSTS | NS_DNS) {
        return Vec::new();
    }
    if bind {
        return transports(id)
            .into_iter()
            .flat_map(|transport| {
                [
                    IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                    IpAddr::V6(Ipv6Addr::UNSPECIFIED),
                ]
                .map(|ip| address_for(ip, transport, true))
            })
            .collect();
    }
    let mut addresses = Vec::new();
    for entry in catalog::snapshot(namespace, Some(id), name, "") {
        addresses.extend(entry.addresses.iter().cloned());
        if flags & RES_FIND_MULTIPLE == 0 && !addresses.is_empty() {
            return addresses;
        }
    }
    if let Some(service) = numeric_service(namespace, Some(id), name) {
        addresses.extend(service.addresses);
    } else if addresses.is_empty()
        && flags & RES_SOFT_SEARCH == 0
        && matches!(namespace, 0 | NS_DNS)
        && !name.is_empty()
        && internet_id(id)
    {
        let transport = port_and_proto_from_svcid(Some(id));
        if let Ok(iter) = (name, transport.0).to_socket_addrs() {
            for sa in iter {
                let entry = address_for(sa.ip(), transport, false);
                if !addresses.contains(&entry) {
                    addresses.push(entry);
                }
            }
        }
    }
    addresses
}

pub(in crate::misc) unsafe fn protocols(p: *const i32) -> Result<Option<Vec<i32>>, u32> {
    if p.is_null() {
        return Ok(None);
    }
    // This API supplies no count. Stage a bounded, zero-terminated list
    // before any output write, even when an INT crosses a guest page.
    use crate::kernel32::memory::read_terminated_bytes;
    use crate::types::err;
    let bytes = read_terminated_bytes::<4>(p as usize, crate::strings::DEFAULT_MAX_STR_LEN / 4)
        .map_err(|hr| match hr {
            err::ERROR_NOT_ENOUGH_MEMORY => WSAENOBUFS as u32,
            err::ERROR_INSUFFICIENT_BUFFER => WSAEINVAL as u32,
            _ => WSAEFAULT as u32,
        })?;
    let mut filter = Vec::new();
    filter
        .try_reserve_exact(bytes.len() / 4)
        .map_err(|_| WSAENOBUFS as u32)?;
    for bytes in bytes.chunks_exact(4) {
        filter.push(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
    }
    Ok(Some(filter))
}

pub(super) unsafe fn by_name(
    namespace: u32,
    id: *const Guid,
    name: *const u8,
    filter: *const i32,
    flags: u32,
    reserved: LPVOID,
    out: *mut u8,
    len: *mut u32,
    aliases: *mut u8,
    alias_len: *mut u32,
    wide: bool,
) -> Result<i32, u32> {
    if !reserved.is_null() || flags & !(RES_SERVICE | RES_SOFT_SEARCH | RES_FIND_MULTIPLE) != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    writable(len, 1)?;
    let id = if id.is_null() {
        SVCID_INET_HOSTADDRBYNAME
    } else {
        read(id)?
    };
    let bind = flags & RES_SERVICE != 0 || name.is_null();
    let name = if bind {
        String::new()
    } else {
        string(name, wide)?
    };
    let filter = protocols(filter)?;
    let mut addresses = resolve(namespace, id, &name, flags, bind);
    if addresses.is_empty() {
        WSASetLastError(WSAHOST_NOT_FOUND);
        return Ok(0);
    }
    if let Some(filter) = filter {
        addresses.retain(|s| filter.contains(&s.protocol));
        if addresses.is_empty() {
            WSASetLastError(WSAEAFNOSUPPORT);
            return Ok(0);
        }
    }
    let mut buffer = Packed::default();
    pack_addresses(&mut buffer, &addresses)?;
    // Unlike the primary size, the optional alias length is in characters
    // for both entry points. A name list always includes a second NUL.
    let alias_size = if wide {
        name.encode_utf16().count() + 2
    } else {
        name.len() + 2
    };
    let mut alias_short = false;
    if !aliases.is_null() {
        let cap = read(alias_len)? as usize;
        writable(alias_len, 1)?;
        if cap < alias_size {
            alias_short = true;
        } else {
            writable(aliases, if wide { alias_size * 2 } else { alias_size })?;
        }
    }
    if alias_short {
        alias_len.write_unaligned(alias_size as u32);
        len.write_unaligned(buffer.len() as u32);
        return Err(ERROR_INSUFFICIENT_BUFFER as u32);
    }
    buffer.publish(out, len, ERROR_INSUFFICIENT_BUFFER as u32)?;
    if !aliases.is_null() {
        if wide {
            write_wide_z(aliases.cast(), alias_size - 1, &name);
            aliases.cast::<u16>().add(alias_size - 1).write_unaligned(0);
        } else {
            write_ansi_z(aliases, alias_size - 1, &name);
            aliases.add(alias_size - 1).write(0);
        }
        alias_len.write_unaligned(alias_size as u32);
    }
    Ok(addresses.len() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_list_crosses_a_page_at_an_odd_address_and_stops_at_zero() {
        unsafe {
            let mut bytes = vec![0xffu8; 8192];
            let split = 4095 - (bytes.as_ptr() as usize & 4095);
            let list = bytes.as_mut_ptr().add(split).cast::<i32>();
            for i in 0..129 {
                list.add(i).write_unaligned(i as i32 + 1);
            }
            list.add(129).write_unaligned(0);
            let values = protocols(list).unwrap().unwrap();
            assert_eq!(values, (1..=129).collect::<Vec<_>>());
            assert_eq!(protocols(list.add(129)), Ok(Some(Vec::new())));
            assert_eq!(protocols(std::ptr::null()), Ok(None));
            assert_eq!(protocols(1usize as *const i32), Err(WSAEFAULT as u32));
            let unterminated = vec![1i32; crate::strings::DEFAULT_MAX_STR_LEN / 4];
            assert_eq!(protocols(unterminated.as_ptr()), Err(WSAEINVAL as u32));
        }
    }
}
