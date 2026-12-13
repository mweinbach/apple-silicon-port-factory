//! Win64 SOCKET_ADDRESS_LIST handling for address query and sort.
//! Layout from Wine 12.0-rc2 include/winsock2.h and ws2def.h. Sorting
//! follows Microsoft Learn, "Using SIO_ADDRESS_LIST_SORT", using the same
//! local route and source snapshots as IP Helper's CreateSortedAddressPairs.

use super::*;
use crate::misc::mswsock::storage::{read, readable, writable};
use crate::misc::mswsock::SocketAddress;
use std::mem::size_of;

pub(super) const SORT: u32 = 0xc800_0019; // _WSAIORW(IOC_WS2, 25)
const ADDRESSES: usize = 8;
const ENTRY: usize = size_of::<SocketAddress>();
const V6_SIZE: usize = 28;
const _: () = assert!(ENTRY == 16);

fn header_size(count: usize) -> Result<u32, u32> {
    count
        .max(1)
        .checked_mul(ENTRY)
        .and_then(|n| n.checked_add(ADDRESSES))
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(WSAEFAULT)
}

/// Both controls return a self-contained list. Pointers must address the
/// final guest buffer, including when output overlaps the input list.
pub(super) unsafe fn write<T: AsRef<[u8]>>(
    rows: &[T],
    out: *mut c_void,
    capacity: u32,
    transferred: &mut u32,
) -> Result<(), u32> {
    let header = header_size(rows.len())?;
    let size = rows
        .iter()
        .try_fold(header, |n, row| {
            n.checked_add(u32::try_from(row.as_ref().len()).ok()?)
        })
        .ok_or(WSAENOBUFS)?;
    *transferred = size;
    if capacity < size {
        return Err(WSAEFAULT);
    }
    let ptr = out.cast::<u8>();
    writable(ptr, size as usize)?;
    ptr.write_bytes(0, header as usize);
    ptr.cast::<i32>().write_unaligned(rows.len() as i32);
    let mut payload = ptr.add(header as usize);
    for (i, row) in rows.iter().enumerate() {
        let bytes = row.as_ref();
        let entry = ptr.add(ADDRESSES + i * ENTRY);
        entry.cast::<*mut u8>().write_unaligned(payload);
        entry
            .add(8)
            .cast::<i32>()
            .write_unaligned(bytes.len() as i32);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), payload, bytes.len());
        payload = payload.add(bytes.len());
    }
    Ok(())
}

// Match NSI's getifaddrs snapshot. XNU bsd/netinet6/scope6.c may
// encode an interface index in network byte order in s6_addr16[1].
// Only convert host link-local addresses, never caller-provided input.
pub(super) fn normalize_host_scope(row: &mut [u8]) {
    if row.len() == V6_SIZE && row[8] == 0xfe && row[9] & 0xc0 == 0x80 {
        let index = u16::from_be_bytes([row[10], row[11]]) as u32;
        if row[24..] == [0; 4] {
            row[24..].copy_from_slice(&index.to_ne_bytes());
        }
        row[10..12].fill(0);
    }
}

fn resolve_scope(mut row: [u8; V6_SIZE], interface: u32) -> Option<[u8; V6_SIZE]> {
    if row[8] == 0xfe && row[24..] == [0; 4] {
        match row[9] & 0xc0 {
            // FEC0::/10 is site-local. Omit destinations that require a
            // zone when no unambiguous local route supplies one.
            0xc0 if interface == 0 => return None,
            0x80 | 0xc0 => row[24..].copy_from_slice(&interface.to_ne_bytes()),
            _ => {}
        }
    }
    Some(row)
}

pub(super) unsafe fn sort(
    input: *const c_void,
    length: u32,
    out: *mut c_void,
    capacity: u32,
    transferred: &mut u32,
) -> Result<(), u32> {
    if length < ADDRESSES as u32 {
        return Err(WSAEFAULT);
    }
    let count = read(input.cast::<i32>())?;
    if count <= 0 {
        return Err(WSAEINVAL);
    }
    let count = count as usize;
    let header = header_size(count)?;
    if length < header {
        return Err(WSAEFAULT);
    }
    let base = input.cast::<u8>();
    readable(base, header)?;
    let mut rows = Vec::new();
    let mut destinations = Vec::new();
    rows.try_reserve_exact(count).map_err(|_| WSAENOBUFS)?;
    destinations
        .try_reserve_exact(count)
        .map_err(|_| WSAENOBUFS)?;
    for i in 0..count {
        let entry = base
            .add(ADDRESSES + i * ENTRY)
            .cast::<SocketAddress>()
            .read_unaligned();
        if entry.i_sockaddr_length < V6_SIZE as i32 {
            return Err(WSAEINVAL);
        }
        let row = read(entry.lp_sockaddr.cast::<[u8; V6_SIZE]>())?;
        if row[..2] != AF_INET6.to_ne_bytes() {
            return Err(WSAEINVAL);
        }
        // Native IPv4 addresses must be supplied as IPv4-mapped IPv6.
        let ip = row[8..24].try_into().unwrap();
        let scope = u32::from_ne_bytes(row[24..].try_into().unwrap());
        rows.push(row);
        destinations.push((ip, scope));
    }
    let order =
        crate::misc::iphlpapi::sorted_address_indices(&destinations).map_err(
            |code| match code {
                err::ERROR_NOT_ENOUGH_MEMORY | err::ERROR_OUTOFMEMORY => WSAENOBUFS,
                err::ERROR_INVALID_PARAMETER => WSAEINVAL,
                _ => WSAENETDOWN,
            },
        )?;
    let mut sorted = Vec::new();
    sorted
        .try_reserve_exact(order.len())
        .map_err(|_| WSAENOBUFS)?;
    for (index, interface) in order {
        if let Some(row) = resolve_scope(rows[index], interface) {
            sorted.push(row);
        }
    }
    write(&sorted, out, capacity, transferred)
}

/// Wine socket.c consults IP Helper for the routing interface. Use the
/// runtime's dual-stack route snapshot instead of probing a UDP connection.
pub(super) unsafe fn route(
    input: *const c_void,
    length: u32,
    out: *mut c_void,
    capacity: u32,
    transferred: &mut u32,
) -> Result<(), u32> {
    if input.is_null() || length < 16 {
        return Err(WSAEINVAL);
    }
    let family = read(input.cast::<u16>())?;
    let bytes = match family {
        AF_INET => 16,
        AF_INET6 => V6_SIZE,
        _ => return Err(WSAEAFNOSUPPORT),
    };
    if (length as usize) < bytes {
        return Err(WSAEINVAL);
    }
    let mut dst = [0u8; V6_SIZE];
    readable(input.cast::<u8>(), bytes as u32)?;
    std::ptr::copy_nonoverlapping(input.cast::<u8>(), dst.as_mut_ptr(), bytes);
    let mapped = family == AF_INET6 && dst[8..18] == [0; 10] && dst[18..20] == [0xff; 2];
    if mapped {
        dst[..2].copy_from_slice(&AF_INET.to_ne_bytes());
        dst.copy_within(20..24, 4);
    }
    if (family == AF_INET || mapped) && dst[4..8] == [0; 4]
        || family == AF_INET6 && dst[8..24] == [0; 16]
    {
        return Err(WSAEINVAL);
    }
    if out.is_null() {
        return Err(WSAEFAULT);
    }
    if (capacity as usize) < bytes {
        *transferred = bytes as u32;
        return Err(WSAEFAULT);
    }
    writable(out.cast::<u8>(), bytes)?;
    let mut route = [0u8; 104]; // MIB_IPFORWARD_ROW2
    let mut src = [0u8; V6_SIZE];
    let status = crate::misc::iphlpapi::GetBestRoute2(
        std::ptr::null(),
        0,
        std::ptr::null(),
        dst.as_ptr(),
        0,
        route.as_mut_ptr(),
        src.as_mut_ptr(),
    );
    match status {
        0 => {}
        err::ERROR_NOT_FOUND | 1231 /* ERROR_NETWORK_UNREACHABLE */ => return Err(WSAENETUNREACH),
        1232 /* ERROR_HOST_UNREACHABLE */ => return Err(WSAEHOSTUNREACH),
        err::ERROR_INVALID_PARAMETER => return Err(WSAEINVAL),
        err::ERROR_NOT_ENOUGH_MEMORY | err::ERROR_OUTOFMEMORY => return Err(WSAENOBUFS),
        _ => return Err(WSAENETDOWN),
    }
    if mapped {
        let ip = Ipv4Addr::from(<[u8; 4]>::try_from(&src[4..8]).unwrap());
        src.fill(0);
        src[..2].copy_from_slice(&AF_INET6.to_ne_bytes());
        src[8..24].copy_from_slice(&ip.to_ipv6_mapped().octets());
    }
    // The source address describes an interface, not a bound endpoint.
    src[2..4].fill(0);
    std::ptr::copy_nonoverlapping(src.as_ptr(), out.cast::<u8>(), bytes);
    *transferred = bytes as u32;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v6(ip: [u8; 16], port: u16) -> [u8; V6_SIZE] {
        let mut bytes = [0u8; V6_SIZE];
        bytes[..2].copy_from_slice(&AF_INET6.to_ne_bytes());
        bytes[2..4].copy_from_slice(&port.to_be_bytes());
        bytes[4..8].copy_from_slice(&0x1234u32.to_be_bytes());
        bytes[8..24].copy_from_slice(&ip);
        bytes
    }

    #[test]
    fn sorted_list_is_self_contained_preserves_duplicates_and_supports_in_place() {
        unsafe {
            let local = Ipv4Addr::LOCALHOST.to_ipv6_mapped().octets();
            let rows = [v6([0; 16], 1111), v6(local, 2222), v6(local, 3333)];
            let mut bytes = [0xa5u8; 142];
            let ptr = bytes.as_mut_ptr().add(1);
            let mut needed = 0;
            assert_eq!(write(&rows, ptr.cast(), 140, &mut needed), Ok(()));
            assert_eq!(needed, 140);
            let before = bytes;
            let mut size = 0;
            assert_eq!(
                sort(ptr.cast(), needed, ptr.cast(), 139, &mut size),
                Err(WSAEFAULT)
            );
            assert_eq!((size, bytes), (140, before));
            assert_eq!(sort(ptr.cast(), needed, ptr.cast(), 140, &mut size), Ok(()));
            assert_eq!(ptr.cast::<i32>().read_unaligned(), 3);
            for (i, input) in [1, 2, 0].into_iter().enumerate() {
                let entry = ptr.add(8 + i * 16).cast::<SocketAddress>().read_unaligned();
                assert_eq!(entry.lp_sockaddr, ptr.add(56 + i * V6_SIZE));
                assert_eq!(entry.i_sockaddr_length, 28);
                assert_eq!(
                    entry.lp_sockaddr.cast::<[u8; V6_SIZE]>().read_unaligned(),
                    rows[input]
                );
            }
            assert_eq!((bytes[0], bytes[141]), (0xa5, 0xa5));
            let mut separate = [0xa5u8; 142];
            let out = separate.as_mut_ptr().add(1);
            assert_eq!(sort(ptr.cast(), needed, out.cast(), 140, &mut size), Ok(()));
            assert_eq!(out.add(8).cast::<*mut u8>().read_unaligned(), out.add(56));
            assert_eq!(&separate[57..141], &bytes[57..141]);
            assert_eq!((separate[0], separate[141]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn address_list_refuses_bogus_counts_and_non_v6_inputs() {
        unsafe {
            let mut input = [0u8; 24];
            let ptr = input.as_mut_ptr();
            let mut out = [0xa5u8; 52];
            let mut size = 0;
            let mut call = || sort(ptr.cast(), 24, out.as_mut_ptr().cast(), 52, &mut size);
            assert_eq!(call(), Err(WSAEINVAL));
            ptr.cast::<i32>().write_unaligned(i32::MAX);
            assert_eq!(call(), Err(WSAEFAULT));
            ptr.cast::<i32>().write_unaligned(1);
            let mut sa = [0u8; 28];
            sa[..2].copy_from_slice(&AF_INET.to_ne_bytes());
            ptr.add(8)
                .cast::<*mut u8>()
                .write_unaligned(sa.as_mut_ptr());
            ptr.add(16).cast::<i32>().write_unaligned(16);
            assert_eq!(call(), Err(WSAEINVAL));
            ptr.add(16).cast::<i32>().write_unaligned(28);
            assert_eq!(call(), Err(WSAEINVAL));
            ptr.add(8).cast::<usize>().write_unaligned(1);
            assert_eq!(call(), Err(WSAEFAULT));
            assert_eq!(out, [0xa5; 52]);
        }
    }

    #[test]
    fn host_link_local_scope_uses_win32_scope_field() {
        let mut embedded = v6("fe80:1234::7".parse::<Ipv6Addr>().unwrap().octets(), 80);
        let mut explicit = embedded;
        explicit[24..].copy_from_slice(&11u32.to_ne_bytes());
        let mut global = v6("2001:db8::1".parse::<Ipv6Addr>().unwrap().octets(), 80);
        let original = global;
        normalize_host_scope(&mut embedded);
        normalize_host_scope(&mut explicit);
        normalize_host_scope(&mut global);
        assert_eq!(embedded[10..12], [0, 0]);
        assert_eq!(embedded[24..], 0x1234u32.to_ne_bytes());
        assert_eq!(&embedded[..24], &explicit[..24]);
        assert_eq!(explicit[24..], 11u32.to_ne_bytes());
        assert_eq!(global, original);
    }

    #[test]
    fn scope_inference_drops_unresolved_site_local_only() {
        let mut site = v6("fec0::1".parse::<Ipv6Addr>().unwrap().octets(), 9);
        assert_eq!(resolve_scope(site, 0), None);
        let resolved = resolve_scope(site, 7).unwrap();
        assert_eq!(resolved[24..], 7u32.to_ne_bytes());
        site[24..].copy_from_slice(&13u32.to_ne_bytes());
        assert_eq!(resolve_scope(site, 7), Some(site));
        let link = v6("fe80::1".parse::<Ipv6Addr>().unwrap().octets(), 0);
        assert_eq!(resolve_scope(link, 0), Some(link));
        assert_eq!(resolve_scope(link, 11).unwrap()[24..], 11u32.to_ne_bytes());
        let global = v6("2001:db8::1".parse::<Ipv6Addr>().unwrap().octets(), 0);
        assert_eq!(resolve_scope(global, 9), Some(global));
    }

    #[test]
    fn routing_snapshot_preserves_family_and_never_returns_a_port() {
        unsafe {
            let mapped = Ipv4Addr::LOCALHOST.to_ipv6_mapped().octets();
            let mut ipv4 = [0u8; 28];
            ipv4[..2].copy_from_slice(&AF_INET.to_ne_bytes());
            ipv4[2..4].copy_from_slice(&443u16.to_be_bytes());
            ipv4[4..8].copy_from_slice(&Ipv4Addr::LOCALHOST.octets());
            for (dst, n) in [(ipv4, 16usize), (v6(mapped, 443), 28)] {
                let mut bytes = [0xa5u8; 30];
                let out = bytes.as_mut_ptr().add(1);
                let mut transferred = 0;
                assert_eq!(
                    route(
                        dst.as_ptr().cast(),
                        n as u32,
                        out.cast(),
                        n as u32 - 1,
                        &mut transferred
                    ),
                    Err(WSAEFAULT)
                );
                assert_eq!(transferred, n as u32);
                assert_eq!(bytes, [0xa5; 30]);
                assert_eq!(
                    route(
                        dst.as_ptr().cast(),
                        n as u32,
                        out.cast(),
                        n as u32,
                        &mut transferred
                    ),
                    Ok(())
                );
                assert_eq!(&bytes[1..3], &dst[..2]);
                assert_eq!(&bytes[3..5], &[0; 2]);
                assert_eq!(
                    &bytes[5..9],
                    if n == 16 { &[127, 0, 0, 1] } else { &[0; 4] }
                );
                if n == 28 {
                    assert_eq!(&bytes[9..25], &mapped);
                }
                assert_eq!(transferred, n as u32);
                assert_eq!((bytes[0], bytes[n + 1]), (0xa5, 0xa5));
            }
        }
    }
}
