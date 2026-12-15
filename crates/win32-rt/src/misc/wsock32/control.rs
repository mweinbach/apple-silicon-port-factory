//! Read-only Winsock 1 TDI queries over the runtime's IP Helper tables.
//!
//! Adapted from Wine 12.0-rc2 dlls/wsock32/{socket.c,wscontrol.h}.
//! Copyright (C) 1993, 1994, 1996, 1997 John Brezak, Erik Bos, Alex Korobka,
//! 2000 James Hatheway, 2003 Juan Lang. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use crate::misc::iphlpapi::{
    proxy655, FreeMibTable, GetIfEntry, GetIpAddrTable, GetIpForwardTable, GetIpNetTable2,
    GetIpStatistics, GetTcpStatistics, GetTcpTable, GetUdpStatistics, MIB_IFROW_SIZE,
    MIB_IPADDRROW_SIZE, MIB_IPFORWARDROW_SIZE, MIB_IPNETROW_SIZE, MIB_IPSTATS_SIZE,
    MIB_TCPROW_SIZE, MIB_TCPSTATS_SIZE, MIB_UDPSTATS_SIZE,
};
use crate::misc::nsi::interfaces::{try_enumerate_host_interfaces, HostInterface};
use crate::types::{err::*, BOOL, FALSE};
use std::collections::BTreeSet;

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
const INFO_CLASS_IMPLEMENTATION: u32 = 0x300;
const ENTITY_LIST_ID: u32 = 0;
const ENTITY_TYPE_ID: u32 = 1;
const IP_MIB_TABLE_ENTRY_ID: u32 = 0x101;
const IP_MIB_ADDRTABLE_ENTRY_ID: u32 = 0x102;

const IF_GENERIC: u32 = 0x200;
const AT_ENTITY: u32 = 0x280;
const AT_ARP: u32 = 0x280;
const CL_NL_ENTITY: u32 = 0x301;
const CO_TL_ENTITY: u32 = 0x400;
const CL_TL_ENTITY: u32 = 0x401;

const IF_INDEX_OFFSET: usize = 0x200;
const IF_DESCR_OFFSET: usize = 0x25c;

const WIN_AF_INET: u16 = 2;
const MIB_IPNET_ROW2_SIZE: usize = 88;
const MIB_IPNET_ROW2_ADDR_OFFSET: usize = 4;
const MIB_IPNET_ROW2_LUID_OFFSET: usize = 32;
const MIB_IPNET_ROW2_PHYS_OFFSET: usize = 40;
const MIB_IPNET_ROW2_PHYS_LEN_OFFSET: usize = 72;
const MIB_IPNET_ROW2_STATE_OFFSET: usize = 76;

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

fn entities(ifaces: &[HostInterface]) -> Vec<u8> {
    // Transport entities on the first interface, one AT_ENTITY per eligible
    // non-loopback IPv4 interface using iface.index as its TDI instance
    // (consistent with proxy655 snapshots and AllocateAndGetArpEntTableFromStack),
    // plus a network entity and an interface entity per interface.
    let mut out = Vec::new();
    let mut seen_at_indices = BTreeSet::new();
    for (i, iface) in ifaces.iter().enumerate() {
        let index = iface.index;
        let mut push = |kind: u32| {
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&index.to_le_bytes());
        };
        if i == 0 {
            push(CO_TL_ENTITY);
            push(CL_TL_ENTITY);
        }
        if proxy655::is_at_interface(iface) && seen_at_indices.insert(index) {
            push(AT_ENTITY);
        }
        push(CL_NL_ENTITY);
        push(IF_GENERIC);
    }
    out
}

fn at_interface_in(ifaces: &[HostInterface], instance: u32) -> Result<&HostInterface, u32> {
    if instance == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    ifaces
        .iter()
        .find(|iface| iface.index == instance && proxy655::is_at_interface(iface))
        .ok_or(ERROR_INVALID_PARAMETER)
}

fn at_interface(instance: u32) -> Result<HostInterface, u32> {
    if instance == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let ifaces = try_enumerate_host_interfaces()?;
    at_interface_in(&ifaces, instance).cloned()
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IpNetRow2 {
    luid: u64,
    addr: [u8; 4],
    physical: [u8; 8],
    physical_len: u32,
    kind: u32,
}

struct MibTableGuard(*mut u8);

impl Drop for MibTableGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { FreeMibTable(self.0.cast()) };
        }
    }
}

fn decode_ip_net_row2(raw: &[u8]) -> IpNetRow2 {
    let addr: [u8; 4] = raw[MIB_IPNET_ROW2_ADDR_OFFSET..MIB_IPNET_ROW2_ADDR_OFFSET + 4]
        .try_into()
        .unwrap();
    let luid = u64::from_le_bytes(
        raw[MIB_IPNET_ROW2_LUID_OFFSET..MIB_IPNET_ROW2_LUID_OFFSET + 8]
            .try_into()
            .unwrap(),
    );
    let raw_len = dword(raw, MIB_IPNET_ROW2_PHYS_LEN_OFFSET);
    let physical_len = if raw_len <= 8 { raw_len } else { 0 };
    let mut physical = [0u8; 8];
    if physical_len > 0 {
        let n = physical_len as usize;
        physical[..n].copy_from_slice(
            &raw[MIB_IPNET_ROW2_PHYS_OFFSET..MIB_IPNET_ROW2_PHYS_OFFSET + n],
        );
    }
    let state = dword(raw, MIB_IPNET_ROW2_STATE_OFFSET);
    let kind = match state {
        0 | 1 => 2, // unreachable or incomplete -> invalid
        2..=5 => 3, // probe, delay, stale or reachable -> dynamic
        6 => 4,     // permanent -> static
        _ => 1,     // other
    };
    IpNetRow2 {
        luid,
        addr,
        physical,
        physical_len,
        kind,
    }
}

fn ip_net_rows() -> Result<Vec<IpNetRow2>, u32> {
    let mut ptr = std::ptr::null_mut();
    let status = unsafe { GetIpNetTable2(WIN_AF_INET, &mut ptr) };
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    let _guard = MibTableGuard(ptr);
    if ptr.is_null() {
        return Err(ERROR_INVALID_DATA);
    }
    let count = unsafe { ptr.cast::<u32>().read_unaligned() } as usize;
    let byte_len = count
        .checked_mul(MIB_IPNET_ROW2_SIZE)
        .ok_or(ERROR_INVALID_DATA)?;
    let raw = if byte_len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(ptr.add(8), byte_len) }
    };
    let mut rows = Vec::with_capacity(count);
    for chunk in raw.chunks_exact(MIB_IPNET_ROW2_SIZE) {
        rows.push(decode_ip_net_row2(chunk));
    }
    Ok(rows)
}

// Per-interface AddrXlatInfo (tcpip.sys ARPQInfo VA 0x15bb5..0x15c10): report
// ARP entry count (matched by full 64-bit interface LUID) and dwIndex even
// when the interface has zero ARP entries.
fn arp_summary(iface: &HostInterface, rows: &[IpNetRow2]) -> Vec<u8> {
    let luid = iface.luid();
    let count = rows.iter().filter(|row| row.luid == luid).count() as u32;
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&iface.index.to_le_bytes());
    out
}

fn arp_entries(iface: &HostInterface, rows: &[IpNetRow2]) -> Vec<u8> {
    let luid = iface.luid();
    let mut out = Vec::new();
    for row in rows.iter().filter(|row| row.luid == luid) {
        out.reserve(MIB_IPNETROW_SIZE);
        out.extend_from_slice(&iface.index.to_le_bytes());
        out.extend_from_slice(&row.physical_len.to_le_bytes());
        out.extend_from_slice(&row.physical);
        out.extend_from_slice(&row.addr);
        out.extend_from_slice(&row.kind.to_le_bytes());
    }
    out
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
    pub(super) fn proxy_entries(&self) -> bool {
        self.class == INFO_CLASS_IMPLEMENTATION && self.entity == AT_ENTITY
            && self.id == IP_MIB_TABLE_ENTRY_ID
    }

    pub(super) fn query(self, capacity: usize) -> Result<Vec<u8>, u32> {
        match (self.class, self.id, self.entity) {
            // tcpip.sys 3790.5440 ARPQInfo RVAs 27a07 and 27a73. Use
            // the guest's interface index as the TDI instance, as for IF.
            (INFO_CLASS_IMPLEMENTATION, ENTITY_TYPE_ID | IP_MIB_TABLE_ENTRY_ID, AT_ENTITY) => {
                let iface = at_interface(self.instance)?;
                if self.id == ENTITY_TYPE_ID {
                    if capacity < 4 {
                        return Err(ERROR_LOCK_VIOLATION);
                    }
                    let count = proxy655::snapshot(&iface).len() as u32;
                    return Ok(count.to_le_bytes().to_vec());
                }
                let rows = proxy655::snapshot(&iface);
                let mut data = Vec::with_capacity(rows.len() * 12);
                for (address, mask) in rows {
                    data.extend_from_slice(&1u32.to_le_bytes());
                    data.extend_from_slice(&address.to_ne_bytes());
                    data.extend_from_slice(&mask.to_ne_bytes());
                }
                Ok(data)
            }
            (INFO_CLASS_GENERIC, ENTITY_LIST_ID, _) => {
                let ifaces = try_enumerate_host_interfaces()?;
                Ok(entities(&ifaces))
            }
            (INFO_CLASS_GENERIC, ENTITY_TYPE_ID, AT_ENTITY) => {
                let _ = at_interface(self.instance)?;
                if capacity < 4 {
                    return Err(ERROR_LOCK_VIOLATION);
                }
                Ok(AT_ARP.to_le_bytes().to_vec())
            }
            (INFO_CLASS_GENERIC, ENTITY_TYPE_ID, entity) => {
                let kind: u32 = match entity {
                    IF_GENERIC => 0x202,   // IF_MIB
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
                let iface = at_interface(self.instance)?;
                let rows = ip_net_rows()?;
                Ok(arp_summary(&iface, &rows))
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
                let iface = at_interface(self.instance)?;
                let rows = ip_net_rows()?;
                Ok(arp_entries(&iface, &rows))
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
    use crate::misc::iphlpapi::{CreateIpNetEntry, DeleteIpNetEntry};
    use crate::misc::nsi::interfaces::HostIpv4;
    use crate::misc::nsi::{
        IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IF_TYPE_SOFTWARE_LOOPBACK,
    };

    fn make_iface(index: u32, if_type: u32, ipv4: Vec<([u8; 4], [u8; 4], u8)>) -> HostInterface {
        HostInterface {
            index,
            if_type,
            flags: if if_type == IF_TYPE_SOFTWARE_LOOPBACK {
                (libc::IFF_UP | libc::IFF_LOOPBACK) as u32
            } else {
                libc::IFF_UP as u32
            },
            ipv4: ipv4
                .into_iter()
                .map(|(addr, mask, prefix_len)| HostIpv4 {
                    addr,
                    mask,
                    prefix_len,
                })
                .collect(),
            ..Default::default()
        }
    }

    fn make_net_row2(
        luid: u64,
        index: u32,
        addr: [u8; 4],
        mac: &[u8],
        state: u32,
    ) -> [u8; MIB_IPNET_ROW2_SIZE] {
        let mut raw = [0u8; MIB_IPNET_ROW2_SIZE];
        raw[0..2].copy_from_slice(&WIN_AF_INET.to_le_bytes());
        raw[MIB_IPNET_ROW2_ADDR_OFFSET..MIB_IPNET_ROW2_ADDR_OFFSET + 4].copy_from_slice(&addr);
        raw[28..32].copy_from_slice(&index.to_le_bytes());
        raw[MIB_IPNET_ROW2_LUID_OFFSET..MIB_IPNET_ROW2_LUID_OFFSET + 8]
            .copy_from_slice(&luid.to_le_bytes());
        raw[MIB_IPNET_ROW2_PHYS_OFFSET..MIB_IPNET_ROW2_PHYS_OFFSET + mac.len()]
            .copy_from_slice(mac);
        raw[MIB_IPNET_ROW2_PHYS_LEN_OFFSET..MIB_IPNET_ROW2_PHYS_LEN_OFFSET + 4]
            .copy_from_slice(&(mac.len() as u32).to_le_bytes());
        raw[MIB_IPNET_ROW2_STATE_OFFSET..MIB_IPNET_ROW2_STATE_OFFSET + 4]
            .copy_from_slice(&state.to_le_bytes());
        raw
    }

    #[test]
    fn legacy_entity_list_and_route_layout() {
        let ifaces = [
            make_iface(
                1,
                IF_TYPE_SOFTWARE_LOOPBACK,
                vec![([127, 0, 0, 1], [255, 0, 0, 0], 8)],
            ),
            make_iface(19, IF_TYPE_ETHERNET_CSMACD, Vec::new()),
            make_iface(
                23,
                IF_TYPE_ETHERNET_CSMACD,
                vec![([192, 0, 2, 5], [255, 255, 255, 0], 24)],
            ),
            make_iface(
                29,
                IF_TYPE_IEEE80211,
                vec![([198, 51, 100, 7], [255, 255, 255, 0], 24)],
            ),
        ];
        let list = entities(&ifaces);
        let pairs: Vec<_> = list
            .chunks_exact(8)
            .map(|row| (dword(row, 0), dword(row, 4)))
            .collect();
        assert_eq!(
            pairs,
            [
                (CO_TL_ENTITY, 1),
                (CL_TL_ENTITY, 1),
                (CL_NL_ENTITY, 1),
                (IF_GENERIC, 1),
                (CL_NL_ENTITY, 19),
                (IF_GENERIC, 19),
                (AT_ENTITY, 23),
                (CL_NL_ENTITY, 23),
                (IF_GENERIC, 23),
                (AT_ENTITY, 29),
                (CL_NL_ENTITY, 29),
                (IF_GENERIC, 29),
            ]
        );
        assert!(entities(&[]).is_empty());

        assert_eq!(at_interface_in(&ifaces, 0).err(), Some(ERROR_INVALID_PARAMETER));
        assert_eq!(at_interface_in(&ifaces, 1).err(), Some(ERROR_INVALID_PARAMETER));
        assert_eq!(at_interface_in(&ifaces, 19).err(), Some(ERROR_INVALID_PARAMETER));
        assert_eq!(at_interface_in(&ifaces, 99).err(), Some(ERROR_INVALID_PARAMETER));
        assert_eq!(at_interface_in(&ifaces, 23).unwrap().luid(), ifaces[2].luid());
        assert_eq!(at_interface_in(&ifaces, 29).unwrap().luid(), ifaces[3].luid());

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
    fn transport_views_preserve_address_order_and_match_arp_by_full_luid() {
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

        // Two interfaces sharing index 7 with distinct 64-bit LUIDs, plus an empty AT interface.
        let eth = make_iface(
            7,
            IF_TYPE_ETHERNET_CSMACD,
            vec![([10, 1, 2, 5], [255, 255, 255, 0], 24)],
        );
        let wifi = make_iface(
            7,
            IF_TYPE_IEEE80211,
            vec![([10, 1, 3, 5], [255, 255, 255, 0], 24)],
        );
        let empty = make_iface(
            11,
            IF_TYPE_ETHERNET_CSMACD,
            vec![([10, 1, 4, 5], [255, 255, 255, 0], 24)],
        );
        assert_ne!(eth.luid(), wifi.luid());

        let decoded = [
            decode_ip_net_row2(&make_net_row2(
                eth.luid(),
                7,
                [10, 1, 2, 9],
                &[0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
                5, // reachable -> dynamic (3)
            )),
            decode_ip_net_row2(&make_net_row2(
                wifi.luid(),
                7,
                [10, 1, 3, 9],
                &[0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee],
                6, // permanent -> static (4)
            )),
            decode_ip_net_row2(&make_net_row2(
                eth.luid(),
                7,
                [10, 1, 2, 10],
                &[0x02, 0x11, 0x22, 0x33, 0x44, 0x56],
                6, // permanent -> static (4)
            )),
        ];

        let eth_sum = arp_summary(&eth, &decoded);
        assert_eq!((dword(&eth_sum, 0), dword(&eth_sum, 4)), (2, 7));
        let wifi_sum = arp_summary(&wifi, &decoded);
        assert_eq!((dword(&wifi_sum, 0), dword(&wifi_sum, 4)), (1, 7));
        let empty_sum = arp_summary(&empty, &decoded);
        assert_eq!((dword(&empty_sum, 0), dword(&empty_sum, 4)), (0, 11));
        let zero_sum = arp_summary(&eth, &[]);
        assert_eq!((dword(&zero_sum, 0), dword(&zero_sum, 4)), (0, 7));

        let eth_rows = arp_entries(&eth, &decoded);
        assert_eq!(eth_rows.len(), 2 * MIB_IPNETROW_SIZE);
        assert_eq!(dword(&eth_rows, 0), 7);
        assert_eq!(dword(&eth_rows, 4), 6);
        assert_eq!(&eth_rows[8..14], &[0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
        assert_eq!(&eth_rows[16..20], &[10, 1, 2, 9]);
        assert_eq!(dword(&eth_rows, 20), 3);
        assert_eq!(&eth_rows[MIB_IPNETROW_SIZE + 16..MIB_IPNETROW_SIZE + 20], &[10, 1, 2, 10]);
        assert_eq!(dword(&eth_rows, MIB_IPNETROW_SIZE + 20), 4);

        let wifi_rows = arp_entries(&wifi, &decoded);
        assert_eq!(wifi_rows.len(), MIB_IPNETROW_SIZE);
        assert_eq!(&wifi_rows[16..20], &[10, 1, 3, 9]);
        assert_eq!(dword(&wifi_rows, 20), 4);

        assert!(arp_entries(&empty, &decoded).is_empty());
    }

    #[test]
    fn at_discovery_type_summary_and_validation_match_live_interfaces() {
        let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
        let list_req = ObjectId {
            entity: 0,
            instance: 0,
            class: INFO_CLASS_GENERIC,
            kind: INFO_TYPE_PROVIDER,
            id: ENTITY_LIST_ID,
        };
        let list_bytes = list_req.query(65536).expect("ENTITY_LIST_ID");
        assert_eq!(list_bytes.len() % 8, 0);
        let at_instances: Vec<u32> = list_bytes
            .chunks_exact(8)
            .filter_map(|pair| (dword(pair, 0) == AT_ENTITY).then_some(dword(pair, 4)))
            .collect();
        let mut expected_seen = BTreeSet::new();
        let expected_at: Vec<u32> = ifaces
            .iter()
            .filter(|i| proxy655::is_at_interface(i) && expected_seen.insert(i.index))
            .map(|i| i.index)
            .collect();
        assert_eq!(at_instances, expected_at);

        // Non-AT ENTITY_TYPE_ID preserves legacy instance-0 behavior.
        let tcp_type = ObjectId {
            entity: CO_TL_ENTITY,
            instance: 0,
            class: INFO_CLASS_GENERIC,
            kind: INFO_TYPE_PROVIDER,
            id: ENTITY_TYPE_ID,
        };
        assert_eq!(dword(&tcp_type.query(4).unwrap(), 0), 0x404);

        // Invalid / loopback / IPv4-less instances are rejected across all AT queries.
        let mut bad_instances = vec![0u32, 0x00ff_fffe];
        for iface in &ifaces {
            if !proxy655::is_at_interface(iface) {
                bad_instances.push(iface.index);
            }
        }
        for bad in bad_instances {
            for (class, id, cap) in [
                (INFO_CLASS_GENERIC, ENTITY_TYPE_ID, 4),
                (INFO_CLASS_PROTOCOL, ENTITY_TYPE_ID, 8),
                (INFO_CLASS_PROTOCOL, IP_MIB_TABLE_ENTRY_ID, 65536),
                (INFO_CLASS_IMPLEMENTATION, ENTITY_TYPE_ID, 4),
                (INFO_CLASS_IMPLEMENTATION, IP_MIB_TABLE_ENTRY_ID, 65536),
            ] {
                let req = ObjectId {
                    entity: AT_ENTITY,
                    instance: bad,
                    class,
                    kind: INFO_TYPE_PROVIDER,
                    id,
                };
                assert_eq!(req.query(cap), Err(ERROR_INVALID_PARAMETER));
            }
        }

        for &inst in &at_instances {
            let type_req = ObjectId {
                entity: AT_ENTITY,
                instance: inst,
                class: INFO_CLASS_GENERIC,
                kind: INFO_TYPE_PROVIDER,
                id: ENTITY_TYPE_ID,
            };
            assert_eq!(type_req.query(3), Err(ERROR_LOCK_VIOLATION));
            assert_eq!(dword(&type_req.query(4).unwrap(), 0), AT_ARP);

            let info_req = ObjectId {
                entity: AT_ENTITY,
                instance: inst,
                class: INFO_CLASS_PROTOCOL,
                kind: INFO_TYPE_PROVIDER,
                id: ENTITY_TYPE_ID,
            };
            let info = info_req.query(8).unwrap();
            assert_eq!(info.len(), 8);
            assert_eq!(dword(&info, 4), inst);

            let entries_req = ObjectId {
                entity: AT_ENTITY,
                instance: inst,
                class: INFO_CLASS_PROTOCOL,
                kind: INFO_TYPE_PROVIDER,
                id: IP_MIB_TABLE_ENTRY_ID,
            };
            let rows = entries_req.query(65536).unwrap();
            assert_eq!(rows.len() % MIB_IPNETROW_SIZE, 0);
            for row in rows.chunks_exact(MIB_IPNETROW_SIZE) {
                assert_eq!(dword(row, 0), inst);
            }

            let proxy_cnt_req = ObjectId {
                entity: AT_ENTITY,
                instance: inst,
                class: INFO_CLASS_IMPLEMENTATION,
                kind: INFO_TYPE_PROVIDER,
                id: ENTITY_TYPE_ID,
            };
            assert_eq!(proxy_cnt_req.query(3), Err(ERROR_LOCK_VIOLATION));
            assert_eq!(proxy_cnt_req.query(4).unwrap().len(), 4);
        }

        // Verify live per-interface ARP isolation between a non-loopback AT NIC and loopback.
        if let (Some(&nic_idx), Some(lo)) = (
            at_instances.first(),
            ifaces.iter().find(|i| i.is_loopback()),
        ) {
            let make_mib_row = |idx: u32, ip: [u8; 4], mac_last: u8| {
                let mut row = [0u8; MIB_IPNETROW_SIZE];
                row[0..4].copy_from_slice(&idx.to_le_bytes());
                row[4..8].copy_from_slice(&6u32.to_le_bytes());
                row[8..14].copy_from_slice(&[0x02, 0x00, 0x00, 0x00, 0x65, mac_last]);
                row[16..20].copy_from_slice(&ip);
                row[20..24].copy_from_slice(&4u32.to_le_bytes());
                row
            };
            let nic_row = make_mib_row(nic_idx, [198, 51, 100, 178], 0xb2);
            let lo_row = make_mib_row(lo.index, [198, 51, 100, 179], 0xb3);

            struct Cleanup(Vec<[u8; MIB_IPNETROW_SIZE]>);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _admin = crate::advapi32::test_admin_token();
                    for row in &self.0 {
                        unsafe {
                            let _ = DeleteIpNetEntry(row.as_ptr());
                        }
                    }
                }
            }

            let _admin = crate::advapi32::test_admin_token();
            let mut cleanup = Cleanup(Vec::new());
            let info_req = ObjectId {
                entity: AT_ENTITY,
                instance: nic_idx,
                class: INFO_CLASS_PROTOCOL,
                kind: INFO_TYPE_PROVIDER,
                id: ENTITY_TYPE_ID,
            };
            if unsafe { CreateIpNetEntry(nic_row.as_ptr()) } == ERROR_SUCCESS {
                cleanup.0.push(nic_row);
            }
            if unsafe { CreateIpNetEntry(lo_row.as_ptr()) } == ERROR_SUCCESS {
                cleanup.0.push(lo_row);
            }
            if cleanup.0.len() == 2 {
                let after = info_req.query(8).unwrap();
                assert!(dword(&after, 0) >= 1);
                assert_eq!(dword(&after, 4), nic_idx);
                let entries_req = ObjectId {
                    entity: AT_ENTITY,
                    instance: nic_idx,
                    class: INFO_CLASS_PROTOCOL,
                    kind: INFO_TYPE_PROVIDER,
                    id: IP_MIB_TABLE_ENTRY_ID,
                };
                let rows = entries_req.query(65536).unwrap();
                assert!(rows
                    .chunks_exact(MIB_IPNETROW_SIZE)
                    .any(|r| &r[16..20] == &[198, 51, 100, 178]));
                assert!(!rows
                    .chunks_exact(MIB_IPNETROW_SIZE)
                    .any(|r| &r[16..20] == &[198, 51, 100, 179]));

                // Loopback remains rejected for AT queries even with a live guest ARP entry.
                let lo_req = ObjectId {
                    entity: AT_ENTITY,
                    instance: lo.index,
                    class: INFO_CLASS_PROTOCOL,
                    kind: INFO_TYPE_PROVIDER,
                    id: ENTITY_TYPE_ID,
                };
                assert_eq!(lo_req.query(8), Err(ERROR_INVALID_PARAMETER));
            }
        }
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
