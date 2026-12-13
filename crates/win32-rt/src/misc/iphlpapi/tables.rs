//! Guest IPv4 records layered over read-only NSI snapshots. MIB_IPFORWARDROW
//! and MIB_IPNETROW layouts from Wine 12.0-rc2 ipmib.h, validation per
//! Microsoft Learn Create/Set/DeleteIpForwardEntry and Create/Set/DeleteIpNetEntry.
//! No changes to the kernel routing table or active ARP requests.

use super::*;
use crate::misc::mswsock::storage::{read, writable};
use crate::misc::nsi::routes::HostRoute;
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

const ERROR_BAD_NET_NAME: u32 = 67;
const ERROR_OBJECT_ALREADY_EXISTS: u32 = 5010;
type RouteKey = (u64, [u8; 4], u8, [u8; 4]);
type NeighbourKey = (u64, [u8; 4]);

#[derive(Clone)]
pub(in crate::misc) struct Neighbour {
    pub luid: u64,
    pub ip: [u8; 4],
    pub physical: Vec<u8>,
    pub permanent: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Create,
    Update,
    Delete,
}

#[derive(Default)]
struct GuestTables {
    routes: BTreeMap<RouteKey, HostRoute<4>>,
    neighbours: BTreeMap<NeighbourKey, Neighbour>,
}

static TABLES: LazyLock<Mutex<GuestTables>> = LazyLock::new(|| Mutex::new(GuestTables::default()));

fn mutate<K: Ord, V>(table: &mut BTreeMap<K, V>, key: K, value: V, op: Operation) -> u32 {
    use std::collections::btree_map::Entry;
    match (op, table.entry(key)) {
        (Operation::Create, Entry::Vacant(entry)) => {
            entry.insert(value);
        }
        (Operation::Create, Entry::Occupied(_)) => return ERROR_OBJECT_ALREADY_EXISTS,
        (Operation::Update, Entry::Occupied(mut entry)) => {
            entry.insert(value);
        }
        (Operation::Delete, Entry::Occupied(entry)) => {
            entry.remove();
        }
        (_, Entry::Vacant(_)) => return err::ERROR_NOT_FOUND,
    }
    ERROR_SUCCESS
}

fn route_key(row: &HostRoute<4>) -> RouteKey {
    (row.luid, row.prefix, row.prefix_len, row.next_hop)
}

pub(in crate::misc) fn apply_routes(rows: &mut Vec<HostRoute<4>>, interfaces: &[HostInterface]) {
    let tables = TABLES.lock().unwrap();
    if tables.routes.is_empty() {
        return;
    }
    rows.retain(|r| !tables.routes.contains_key(&route_key(r)));
    rows.extend(
        tables
            .routes
            .values()
            .filter(|r| interfaces.iter().any(|i| i.luid() == r.luid))
            .copied(),
    );
}

pub(in crate::misc) fn neighbours() -> Vec<Neighbour> {
    TABLES
        .lock()
        .unwrap()
        .neighbours
        .values()
        .cloned()
        .collect()
}

fn parse_route(fields: [u32; 14], delete: bool) -> Result<HostRoute<4>, u32> {
    let [destination, mask, policy, next, index, kind, proto, _, _, metric, ..] = fields;
    let prefix_len = admin::mask_length(mask)?;
    if index == 0
        || destination & !mask != 0
        || policy != 0
        || destination.to_ne_bytes()[0] >= 224
        || next.to_ne_bytes()[0] >= 224
        || (!delete && proto != MIB_IPROUTE_PROTO_NETMGMT)
        || (!delete && !matches!(kind, MIB_IPROUTE_TYPE_DIRECT | MIB_IPROUTE_TYPE_INDIRECT))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let iface = admin::interface(index)?;
    let direct = next == 0 || iface.ipv4.iter().any(|ip| ip.addr == next.to_ne_bytes());
    if !delete && direct != (kind == MIB_IPROUTE_TYPE_DIRECT) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !delete && metric < iface.metric() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(HostRoute {
        prefix: destination.to_ne_bytes(),
        prefix_len,
        next_hop: if direct { [0; 4] } else { next.to_ne_bytes() },
        if_index: index,
        luid: iface.luid(),
        is_gateway: !direct,
        is_loopback: iface.is_loopback(),
        metric: metric.saturating_sub(iface.metric()),
    })
}

pub(super) fn manual_metric(route: &HostRoute<4>, interfaces: &[HostInterface]) -> Option<u32> {
    if !TABLES
        .lock()
        .unwrap()
        .routes
        .contains_key(&route_key(route))
    {
        return None;
    }
    let interface = interfaces.iter().find(|i| i.luid() == route.luid)?;
    Some(route.metric.saturating_add(interface.metric()))
}

unsafe fn route(ptr: *const u8, op: Operation) -> u32 {
    let Ok(fields) = read(ptr.cast::<[u32; 14]>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let row = match parse_route(fields, op == Operation::Delete) {
        Ok(row) => row,
        Err(code) => return code,
    };
    if !admin::can_write() {
        return err::ERROR_ACCESS_DENIED;
    }
    mutate(&mut TABLES.lock().unwrap().routes, route_key(&row), row, op)
}

pub unsafe extern "win64" fn CreateIpForwardEntry(row: *const u8) -> u32 {
    route(row, Operation::Create)
}
pub unsafe extern "win64" fn SetIpForwardEntry(row: *const u8) -> u32 {
    route(row, Operation::Update)
}
pub unsafe extern "win64" fn DeleteIpForwardEntry(row: *const u8) -> u32 {
    route(row, Operation::Delete)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LegacyNeighbour {
    index: u32,
    length: u32,
    physical: [u8; 8],
    ip: [u8; 4],
    kind: u32,
}
const _: () = assert!(std::mem::size_of::<LegacyNeighbour>() == MIB_IPNETROW_SIZE);

unsafe fn neighbour(ptr: *const u8, op: Operation) -> u32 {
    let Ok(row) = read(ptr.cast::<LegacyNeighbour>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    if row.index == 0
        || row.ip[0] == 0
        || row.ip[0] >= 224
        || (op != Operation::Delete
            && (!(1..=8).contains(&row.length) || !matches!(row.kind, 3 | 4)))
    {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(iface) = admin::interface(row.index) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !admin::can_write() {
        return err::ERROR_ACCESS_DENIED;
    }
    let item = Neighbour {
        luid: iface.luid(),
        ip: row.ip,
        permanent: row.kind == 4,
        physical: if op == Operation::Delete {
            Vec::new()
        } else {
            row.physical[..row.length as usize].to_vec()
        },
    };
    mutate(
        &mut TABLES.lock().unwrap().neighbours,
        (item.luid, item.ip),
        item,
        op,
    )
}

pub unsafe extern "win64" fn CreateIpNetEntry(row: *const u8) -> u32 {
    neighbour(row, Operation::Create)
}
pub unsafe extern "win64" fn SetIpNetEntry(row: *const u8) -> u32 {
    neighbour(row, Operation::Update)
}
pub unsafe extern "win64" fn DeleteIpNetEntry(row: *const u8) -> u32 {
    neighbour(row, Operation::Delete)
}

pub extern "win64" fn FlushIpNetTable(index: u32) -> u32 {
    let Ok(iface) = admin::interface(index) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !admin::can_write() {
        return err::ERROR_ACCESS_DENIED;
    }
    TABLES
        .lock()
        .unwrap()
        .neighbours
        .retain(|_, n| n.luid != iface.luid() || n.permanent);
    ERROR_SUCCESS
}

fn resolve_local(
    destination: [u8; 4],
    source: [u8; 4],
    interfaces: &[HostInterface],
    configured: &[Neighbour],
) -> Result<Vec<u8>, u32> {
    let source_luid = if source == [0; 4] {
        None
    } else {
        Some(
            interfaces
                .iter()
                .find(|i| i.ipv4.iter().any(|ip| ip.addr == source))
                .ok_or(err::ERROR_NOT_FOUND)?
                .luid(),
        )
    };
    let eligible =
        |i: &&HostInterface| i.is_up() && source_luid.is_none_or(|luid| i.luid() == luid);
    for iface in interfaces.iter().filter(eligible) {
        if iface.ipv4.iter().any(|a| a.addr == destination) && (1..=8).contains(&iface.mac_len) {
            return Ok(iface.mac[..iface.mac_len].to_vec());
        }
        if let Some(n) = configured
            .iter()
            .find(|n| n.luid == iface.luid() && n.ip == destination)
        {
            return Ok(n.physical.clone());
        }
    }
    Err(ERROR_BAD_NET_NAME)
}

pub unsafe extern "win64" fn SendARP(
    destination: u32,
    source: u32,
    mac: *mut u8,
    length: *mut u32,
) -> u32 {
    if mac.is_null() || writable(length, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = length.read_unaligned();
    if cap < 6 {
        return ERROR_BUFFER_OVERFLOW;
    }
    let interfaces = match try_enumerate_host_interfaces() {
        Ok(rows) => rows,
        Err(code) => return code,
    };
    let bytes = match resolve_local(
        destination.to_ne_bytes(),
        source.to_ne_bytes(),
        &interfaces,
        &neighbours(),
    ) {
        Ok(bytes) => bytes,
        Err(code) => {
            length.write_unaligned(0);
            return code;
        }
    };
    if bytes.len() > cap as usize {
        return ERROR_BUFFER_OVERFLOW;
    }
    if writable(mac, bytes.len()).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), mac, bytes.len());
    length.write_unaligned(bytes.len() as u32);
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::nsi::interfaces::HostIpv4;

    #[test]
    fn changes_are_keyed_and_do_not_update_on_duplicate_or_missing() {
        let mut table = BTreeMap::new();
        let key = (1u64, [192, 0, 2, 5]);
        assert_eq!(
            mutate(&mut table, key, 11, Operation::Update),
            err::ERROR_NOT_FOUND
        );
        assert_eq!(
            mutate(&mut table, key, 11, Operation::Create),
            ERROR_SUCCESS
        );
        assert_eq!(
            mutate(&mut table, key, 22, Operation::Create),
            ERROR_OBJECT_ALREADY_EXISTS
        );
        assert_eq!(table[&key], 11);
        assert_eq!(
            mutate(&mut table, key, 33, Operation::Update),
            ERROR_SUCCESS
        );
        assert_eq!(table[&key], 33);
        assert_eq!(mutate(&mut table, key, 0, Operation::Delete), ERROR_SUCCESS);
        assert!(table.is_empty());
        assert_eq!(
            mutate(&mut table, key, 0, Operation::Delete),
            err::ERROR_NOT_FOUND
        );
    }

    #[test]
    fn local_resolution_honours_source_interface_and_link_state() {
        let local = [192, 0, 2, 5];
        let other = [192, 0, 2, 6];
        let mut iface = HostInterface {
            index: 7,
            if_type: IF_TYPE_ETHERNET_CSMACD,
            flags: libc::IFF_UP as u32,
            mac_len: 6,
            ipv4: vec![HostIpv4 {
                addr: local,
                mask: [255, 255, 255, 0],
                prefix_len: 24,
            }],
            ..Default::default()
        };
        iface.mac[..6].copy_from_slice(&[2, 3, 4, 5, 6, 7]);
        let mut neighbours = [Neighbour {
            luid: iface.luid(),
            ip: other,
            physical: vec![2, 4, 6, 8, 10, 12],
            permanent: false,
        }];
        let mut interfaces = [iface];
        assert_eq!(
            resolve_local(local, [0; 4], &interfaces, &neighbours),
            Ok(vec![2, 3, 4, 5, 6, 7])
        );
        assert_eq!(
            resolve_local(other, local, &interfaces, &neighbours),
            Ok(vec![2, 4, 6, 8, 10, 12])
        );
        assert_eq!(
            resolve_local(other, other, &interfaces, &neighbours),
            Err(err::ERROR_NOT_FOUND)
        );
        neighbours[0].luid += 1;
        assert_eq!(
            resolve_local(other, local, &interfaces, &neighbours),
            Err(ERROR_BAD_NET_NAME)
        );
        interfaces[0].flags = 0;
        assert_eq!(
            resolve_local(local, [0; 4], &interfaces, &neighbours),
            Err(ERROR_BAD_NET_NAME)
        );
    }

    #[test]
    fn malformed_rows_and_short_mac_leave_storage_untouched() {
        unsafe {
            let mut bytes = [0x55u8; 58];
            let row = bytes.as_mut_ptr().add(1);
            row.cast::<[u32; 14]>()
                .write_unaligned([1, 0xff00ff00, 0, 0, 1, 3, 3, 0, 0, 1, 0, 0, 0, 0]);
            let mut length = 5;
            let before = bytes;
            for op in [
                CreateIpForwardEntry,
                SetIpForwardEntry,
                DeleteIpForwardEntry,
                CreateIpNetEntry,
                SetIpNetEntry,
            ] {
                assert_eq!(op(row), ERROR_INVALID_PARAMETER);
                assert_eq!(op(std::ptr::null()), ERROR_INVALID_PARAMETER);
            }
            assert_eq!(DeleteIpNetEntry(std::ptr::null()), ERROR_INVALID_PARAMETER);
            assert_eq!(FlushIpNetTable(0), ERROR_INVALID_PARAMETER);
            assert_eq!(SendARP(1, 0, row, &mut length), ERROR_BUFFER_OVERFLOW);
            assert_eq!(length, 5);
            assert_eq!(
                SendARP(1, 0, row, std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(bytes, before);
        }
    }
}
