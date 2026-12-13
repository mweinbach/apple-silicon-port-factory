//! Read-only Winsock 1 TDI queries over the runtime's IP Helper tables.
//!
//! Adapted from Wine 12.0-rc2 dlls/wsock32/{socket.c,wscontrol.h}.
//! Copyright (C) 1993, 1994, 1996, 1997 John Brezak, Erik Bos, Alex Korobka,
//! 2000 James Hatheway, 2003 Juan Lang. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use crate::misc::iphlpapi::{
    GetIfEntry, GetIfTable, GetIpAddrTable, GetIpForwardTable, GetIpNetTable, GetIpStatistics,
    GetTcpStatistics, GetTcpTable, GetUdpStatistics, MIB_IFROW_SIZE, MIB_IPADDRROW_SIZE,
    MIB_IPFORWARDROW_SIZE, MIB_IPNETROW_SIZE, MIB_IPSTATS_SIZE, MIB_TCPROW_SIZE, MIB_TCPSTATS_SIZE,
    MIB_UDPSTATS_SIZE,
};
use crate::types::{err::*, BOOL, FALSE};

pub(super) const ERROR_BAD_ENVIRONMENT: u32 = 10;
pub(super) const ERROR_INVALID_ACCESS: u32 = 12;
pub(super) const ERROR_LOCK_VIOLATION: u32 = 33;
pub(super) const WSAEOPNOTSUPP: u32 = 10045;
pub(super) const INFO_TYPE_PROVIDER: u32 = 0x100;
const QUERY_INFO: u32 = 0;
const SET_INFO: u32 = 1;
const ICMP_ECHO: u32 = 2;
const TCPIP_TEST: u32 = 3;
const INFO_CLASS_GENERIC: u32 = 0x100;
const INFO_CLASS_PROTOCOL: u32 = 0x200;
const ENTITY_LIST_ID: u32 = 0;
const ENTITY_TYPE_ID: u32 = 1;
const IP_MIB_TABLE_ENTRY_ID: u32 = 0x101;
const IP_MIB_ADDRTABLE_ENTRY_ID: u32 = 0x102;

const IF_GENERIC: u32 = 0x200;
const AT_ENTITY: u32 = 0x280;
const CL_NL_ENTITY: u32 = 0x301;
const CO_TL_ENTITY: u32 = 0x400;
const CL_TL_ENTITY: u32 = 0x401;

const IF_INDEX_OFFSET: usize = 0x200;
const IF_DESCR_OFFSET: usize = 0x25c;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct ObjectId {
    entity: u32,
    instance: u32,
    class: u32,
    pub(super) kind: u32,
    id: u32,
}

const _: () = assert!(std::mem::size_of::<ObjectId>() == 20);

type MibTable = unsafe extern "win64" fn(*mut u8, *mut u32, BOOL) -> u32;

fn dword(row: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(row[offset..offset + 4].try_into().unwrap())
}

// IP Helper table queries have a size probe followed by a snapshot. The set
// may grow in between. Never expose a partial row or an unchecked count.
fn table(fetch: MibTable, stride: usize) -> Result<Vec<u8>, u32> {
    let mut data = Vec::<u8>::new();
    let mut size = 0u32;
    for _ in 0..4 {
        let ptr = if data.is_empty() {
            std::ptr::null_mut()
        } else {
            data.as_mut_ptr()
        };
        match unsafe { fetch(ptr, &mut size, FALSE) } {
            ERROR_INSUFFICIENT_BUFFER if size as usize > data.len() => {
                let more = size as usize - data.len();
                data.try_reserve_exact(more)
                    .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
                data.resize(size as usize, 0);
            }
            ERROR_SUCCESS => {
                if (size as usize) > data.len() || size < 4 {
                    return Err(ERROR_INVALID_DATA);
                }
                let rows = dword(&data, 0) as usize;
                let bytes = rows.checked_mul(stride).ok_or(ERROR_INVALID_DATA)?;
                if bytes > size as usize - 4 {
                    return Err(ERROR_INVALID_DATA);
                }
                data.truncate(4 + bytes);
                return Ok(data);
            }
            error => return Err(error),
        }
    }
    Err(ERROR_INSUFFICIENT_BUFFER)
}

fn entities(rows: &[u8]) -> Vec<u8> {
    // Three transport/translation entities on the first interface, plus
    // a network entity and an interface entity per MIB_IFROW.
    let mut out = Vec::new();
    for (i, row) in rows.chunks_exact(MIB_IFROW_SIZE).enumerate() {
        let index = dword(row, IF_INDEX_OFFSET);
        let mut push = |kind: u32| {
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&index.to_le_bytes());
        };
        if i == 0 {
            push(CO_TL_ENTITY);
            push(CL_TL_ENTITY);
            push(AT_ENTITY);
        }
        push(CL_NL_ENTITY);
        push(IF_GENERIC);
    }
    out
}

fn interface(index: u32) -> Result<Vec<u8>, u32> {
    let mut row = [0u8; MIB_IFROW_SIZE];
    row[IF_INDEX_OFFSET..IF_INDEX_OFFSET + 4].copy_from_slice(&index.to_le_bytes());
    let status = unsafe { GetIfEntry(row.as_mut_ptr()) };
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    // TDI starts at dwIndex and ends at the active bytes of bDescr.
    let len = dword(&row, IF_DESCR_OFFSET - 4) as usize;
    if len > row.len() - IF_DESCR_OFFSET {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(row[IF_INDEX_OFFSET..IF_DESCR_OFFSET + len].to_vec())
}

fn routes(rows: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for row in rows.chunks_exact(MIB_IPFORWARDROW_SIZE) {
        // IPRouteEntry exposes destination, interface, metric, gateway and mask.
        // All address fields stay in network byte order.
        let mut entry = [0u8; 48];
        for (old, mib) in [(0, 0), (4, 16), (8, 36), (24, 12), (40, 4)] {
            entry[old..old + 4].copy_from_slice(&row[mib..mib + 4]);
        }
        out.extend_from_slice(&entry);
    }
    out
}

// AT_ENTITY represents the single address-translation table emitted in
// the entity list. Wine reports its count and the first interface index.
// Do not index an empty table.
fn arp_summary(rows: &[u8]) -> Result<Vec<u8>, u32> {
    let mut records = rows.chunks_exact(MIB_IPNETROW_SIZE);
    let count = records.len();
    let first = records.next().ok_or(ERROR_NOT_FOUND)?;
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&(count as u32).to_le_bytes());
    out.extend_from_slice(&first[..4]);
    Ok(out)
}

fn tcp_rows(rows: &mut [u8]) {
    for row in rows.chunks_exact_mut(MIB_TCPROW_SIZE) {
        // TDI exposes ports as host-order DWORDs. The addresses remain in
        // network order and the high two bytes of each port are unused.
        for offset in [8, 16] {
            let port = u16::from_be_bytes([row[offset], row[offset + 1]]);
            row[offset..offset + 4].copy_from_slice(&u32::from(port).to_le_bytes());
        }
    }
}

fn statistics(
    capacity: usize,
    size: usize,
    fetch: unsafe extern "win64" fn(*mut u8) -> u32,
) -> Result<Vec<u8>, u32> {
    if capacity < size {
        return Err(ERROR_LOCK_VIOLATION);
    }
    let mut data = vec![0; size];
    let status = unsafe { fetch(data.as_mut_ptr()) };
    if status == ERROR_SUCCESS {
        Ok(data)
    } else {
        Err(status)
    }
}

// WsControl has one passive action. Neither an adapter configuration
// mutation nor a live ICMP operation can be satisfied by an IP Helper
// snapshot. Do not log the request bytes, which may contain an address.
pub(super) fn check_action(action: u32) -> Result<(), u32> {
    let mode = match action {
        QUERY_INFO => return Ok(()),
        SET_INFO => "TCP/IP SET_INFO",
        ICMP_ECHO => "ICMP_ECHO",
        TCPIP_TEST => "TCP/IP TEST",
        _ => "unknown",
    };
    log::warn!("wsock32!WsControl does not support action {action:#x} ({mode})");
    Err(WSAEOPNOTSUPP)
}

impl ObjectId {
    pub(super) fn query(self, capacity: usize) -> Result<Vec<u8>, u32> {
        match (self.class, self.id, self.entity) {
            (INFO_CLASS_GENERIC, ENTITY_LIST_ID, _) => {
                let data = table(GetIfTable, MIB_IFROW_SIZE)?;
                Ok(entities(&data[4..]))
            }
            (INFO_CLASS_GENERIC, ENTITY_TYPE_ID, entity) => {
                let kind: u32 = match entity {
                    IF_GENERIC => 0x202,   // IF_MIB
                    AT_ENTITY => 0x280,    // AT_ARP
                    CL_NL_ENTITY => 0x303, // CL_NL_IP
                    CO_TL_ENTITY => 0x404, // CO_TL_TCP
                    CL_TL_ENTITY => 0x403, // CL_TL_UDP
                    _ => return Err(ERROR_BAD_ENVIRONMENT),
                };
                Ok(kind.to_le_bytes().to_vec())
            }
            (INFO_CLASS_PROTOCOL, ENTITY_TYPE_ID, IF_GENERIC) => {
                if capacity < IF_DESCR_OFFSET - IF_INDEX_OFFSET {
                    return Err(ERROR_LOCK_VIOLATION);
                }
                interface(self.instance)
            }
            (INFO_CLASS_PROTOCOL, ENTITY_TYPE_ID, CL_NL_ENTITY) => {
                statistics(capacity, MIB_IPSTATS_SIZE, GetIpStatistics)
            }
            (INFO_CLASS_PROTOCOL, ENTITY_TYPE_ID, CO_TL_ENTITY) => {
                statistics(capacity, MIB_TCPSTATS_SIZE, GetTcpStatistics)
            }
            (INFO_CLASS_PROTOCOL, ENTITY_TYPE_ID, CL_TL_ENTITY) => {
                statistics(capacity, MIB_UDPSTATS_SIZE, GetUdpStatistics)
            }
            (INFO_CLASS_PROTOCOL, ENTITY_TYPE_ID, AT_ENTITY) => {
                if capacity < 8 {
                    return Err(ERROR_LOCK_VIOLATION);
                }
                let data = table(GetIpNetTable, MIB_IPNETROW_SIZE)?;
                arp_summary(&data[4..])
            }
            (INFO_CLASS_GENERIC | INFO_CLASS_PROTOCOL, IP_MIB_ADDRTABLE_ENTRY_ID, CL_NL_ENTITY) => {
                if capacity < MIB_IPADDRROW_SIZE {
                    return Err(ERROR_LOCK_VIOLATION);
                }
                let data = table(GetIpAddrTable, MIB_IPADDRROW_SIZE)?;
                data[4..]
                    .chunks_exact(MIB_IPADDRROW_SIZE)
                    .find(|row| dword(row, 4) == self.instance)
                    .map(<[u8]>::to_vec)
                    .ok_or(ERROR_NOT_FOUND)
            }
            (INFO_CLASS_GENERIC | INFO_CLASS_PROTOCOL, IP_MIB_TABLE_ENTRY_ID, CO_TL_ENTITY) => {
                let mut data = table(GetTcpTable, MIB_TCPROW_SIZE)?;
                tcp_rows(&mut data[4..]);
                Ok(data.split_off(4))
            }
            (INFO_CLASS_GENERIC | INFO_CLASS_PROTOCOL, IP_MIB_TABLE_ENTRY_ID, AT_ENTITY) => {
                let mut data = table(GetIpNetTable, MIB_IPNETROW_SIZE)?;
                Ok(data.split_off(4))
            }
            (INFO_CLASS_GENERIC | INFO_CLASS_PROTOCOL, IP_MIB_TABLE_ENTRY_ID, CL_NL_ENTITY) => {
                let data = table(GetIpForwardTable, MIB_IPFORWARDROW_SIZE)?;
                Ok(routes(&data[4..]))
            }
            // QUERY_INFO was understood, but this class/entity has no such
            // table. Wine uses ERROR_BAD_ENVIRONMENT for unrecognized table
            // IDs, distinct from an unsupported top-level action.
            _ => {
                log::warn!(
                    "wsock32!WsControl invalid query class={:#x} entity={:#x} id={:#x}",
                    self.class,
                    self.entity,
                    self.id
                );
                Err(ERROR_BAD_ENVIRONMENT)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_entity_list_and_route_layout() {
        let mut rows = [0u8; 2 * MIB_IFROW_SIZE];
        for (i, index) in [19u32, 23].into_iter().enumerate() {
            let start = i * MIB_IFROW_SIZE + IF_INDEX_OFFSET;
            rows[start..start + 4].copy_from_slice(&index.to_le_bytes());
        }
        let list = entities(&rows);
        assert_eq!(list.len(), 7 * 8);
        let pairs: Vec<_> = list
            .chunks_exact(8)
            .map(|row| (dword(row, 0), dword(row, 4)))
            .collect();
        assert_eq!(
            pairs,
            [
                (0x400, 19),
                (0x401, 19),
                (0x280, 19),
                (0x301, 19),
                (0x200, 19),
                (0x301, 23),
                (0x200, 23)
            ]
        );
        assert!(entities(&[]).is_empty());

        let mut row = [0u8; MIB_IPFORWARDROW_SIZE];
        row[0..4].copy_from_slice(&[192, 0, 2, 0]);
        row[4..8].copy_from_slice(&[255, 255, 255, 0]);
        row[12..16].copy_from_slice(&[192, 0, 2, 1]);
        row[16..20].copy_from_slice(&23u32.to_le_bytes());
        row[36..40].copy_from_slice(&7u32.to_le_bytes());
        let view = routes(&row);
        assert_eq!(view.len(), 48);
        assert_eq!(view[..4], [192, 0, 2, 0]);
        assert_eq!((dword(&view, 4), dword(&view, 8)), (23, 7));
        assert_eq!(view[24..28], [192, 0, 2, 1]);
        assert_eq!(view[40..44], [255, 255, 255, 0]);
    }

    #[test]
    fn transport_views_preserve_address_order_and_bound_empty_tables() {
        let mut rows = [0u8; 2 * MIB_TCPROW_SIZE];
        rows[4..8].copy_from_slice(&[192, 0, 2, 9]);
        rows[8..12].copy_from_slice(&[0x1f, 0x90, 0xaa, 0xbb]);
        rows[12..16].copy_from_slice(&[198, 51, 100, 7]);
        rows[16..20].copy_from_slice(&[1, 0xbb, 0xcc, 0xdd]);
        rows[28..32].copy_from_slice(&[0xff, 0xff, 0, 0]);
        tcp_rows(&mut rows);
        assert_eq!(&rows[4..8], &[192, 0, 2, 9]);
        assert_eq!(dword(&rows, 8), 8080);
        assert_eq!(&rows[12..16], &[198, 51, 100, 7]);
        assert_eq!(dword(&rows, 16), 443);
        assert_eq!(dword(&rows, 28), 65535);

        let mut neighbors = [0u8; 2 * MIB_IPNETROW_SIZE];
        neighbors[..4].copy_from_slice(&19u32.to_le_bytes());
        neighbors[MIB_IPNETROW_SIZE..MIB_IPNETROW_SIZE + 4].copy_from_slice(&23u32.to_le_bytes());
        let summary = arp_summary(&neighbors).unwrap();
        assert_eq!((dword(&summary, 0), dword(&summary, 4)), (2, 19));
        assert_eq!(arp_summary(&[]), Err(ERROR_NOT_FOUND));
    }

    #[test]
    fn fixed_protocol_sizes_are_checked_before_provider_access() {
        for (entity, size) in [
            (CL_NL_ENTITY, 92),
            (CO_TL_ENTITY, 60),
            (CL_TL_ENTITY, 20),
            (AT_ENTITY, 8),
            (IF_GENERIC, 92),
        ] {
            let request = ObjectId {
                entity,
                instance: 0,
                class: INFO_CLASS_PROTOCOL,
                kind: INFO_TYPE_PROVIDER,
                id: ENTITY_TYPE_ID,
            };
            assert_eq!(request.query(size - 1), Err(ERROR_LOCK_VIOLATION));
        }
        unsafe extern "win64" fn denied(data: *mut u8) -> u32 {
            data.write(0xfb);
            ERROR_ACCESS_DENIED
        }
        unsafe extern "win64" fn counters(data: *mut u8) -> u32 {
            data.cast::<[u32; 5]>().write_unaligned([32, 1, 0, 15, 3]);
            ERROR_SUCCESS
        }
        assert_eq!(statistics(20, 20, denied), Err(ERROR_ACCESS_DENIED));
        let view = statistics(24, 20, counters).unwrap();
        assert_eq!((view.len(), dword(&view, 0), dword(&view, 16)), (20, 32, 3));
    }

    #[test]
    fn growing_and_inconsistent_mib_tables() {
        unsafe extern "win64" fn growing(data: *mut u8, size: *mut u32, _order: BOOL) -> u32 {
            let cap = size.read_unaligned();
            if cap < 12 {
                size.write_unaligned(if cap == 0 { 8 } else { 12 });
                return ERROR_INSUFFICIENT_BUFFER;
            }
            data.cast::<u32>().write_unaligned(2);
            data.add(4).cast::<u32>().write_unaligned(19);
            data.add(8).cast::<u32>().write_unaligned(23);
            ERROR_SUCCESS
        }
        assert_eq!(table(growing, 4).unwrap().len(), 12);
        assert_eq!(table(growing, 8), Err(ERROR_INVALID_DATA));
    }
}
