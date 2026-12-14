//! Guest IPv4 records layered over read-only NSI snapshots. MIB_IPFORWARDROW
//! and MIB_IPNETROW layouts from Wine 12.0-rc2 ipmib.h, validation per
//! Microsoft Learn Create/Set/DeleteIpForwardEntry and Create/Set/DeleteIpNetEntry.
//! No changes to the kernel routing table or active ARP requests.

use super::*;
use crate::misc::mswsock::storage::{read, writable};
use crate::misc::nsi::change137;
use crate::misc::nsi::routes::HostRoute;
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

const ERROR_BAD_NET_NAME: u32 = 67;
const ERROR_OBJECT_ALREADY_EXISTS: u32 = 5010;
pub(super) type RouteKey = (u64, [u8; 4], u8, [u8; 4]);
pub(super) type NeighbourKey = (u64, [u8; 4]);

#[derive(Clone)]
pub(in crate::misc) struct Neighbour {
    pub luid: u64,
    pub ip: [u8; 4],
    pub physical: Vec<u8>,
    pub permanent: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::misc) enum Operation {
    Create,
    CreateOrSet,
    Update,
    Delete,
}

#[derive(Default)]
struct GuestTables {
    routes: BTreeMap<RouteKey, HostRoute<4>>,
    adapter_gateways: BTreeMap<u64, RouteKey>,
    neighbours: BTreeMap<NeighbourKey, Neighbour>,
}

static TABLES: LazyLock<Mutex<GuestTables>> = LazyLock::new(|| Mutex::new(GuestTables::default()));

fn mutate_tracked<K: Ord, V>(
    table: &mut BTreeMap<K, V>,
    key: K,
    value: V,
    op: Operation,
) -> Result<u32, u32> {
    use std::collections::btree_map::Entry;
    match (op, table.entry(key)) {
        (Operation::Create, Entry::Vacant(entry)) => {
            entry.insert(value);
            Ok(change137::NSI_ADD_INSTANCE)
        }
        (Operation::Create, Entry::Occupied(_)) => Err(ERROR_OBJECT_ALREADY_EXISTS),
        (Operation::CreateOrSet, Entry::Vacant(entry)) => {
            entry.insert(value);
            Ok(change137::NSI_ADD_INSTANCE)
        }
        (Operation::CreateOrSet, Entry::Occupied(mut entry)) => {
            entry.insert(value);
            Ok(change137::NSI_PARAMETER_NOTIFICATION)
        }
        (Operation::Update, Entry::Occupied(mut entry)) => {
            entry.insert(value);
            Ok(change137::NSI_PARAMETER_NOTIFICATION)
        }
        (Operation::Delete, Entry::Occupied(entry)) => {
            entry.remove();
            Ok(change137::NSI_DELETE_INSTANCE)
        }
        (_, Entry::Vacant(_)) => Err(err::ERROR_NOT_FOUND),
    }
}

pub(super) fn apply_guest_route_raw(row: HostRoute<4>, op: Operation) -> Result<u32, u32> {
    let mut tables = TABLES.lock().unwrap();
    let key = route_key(&row);
    let outcome = mutate_tracked(&mut tables.routes, key, row, op);
    if op == Operation::Delete && outcome.is_ok() && tables.adapter_gateways.get(&row.luid) == Some(&key) {
        tables.adapter_gateways.remove(&row.luid);
    }
    outcome
}

pub(in crate::misc) fn apply_guest_route(row: HostRoute<4>, op: Operation) -> u32 {
    let key = route_key(&row);
    match apply_guest_route_raw(row, op) {
        Ok(notification) => {
            if !admin::notifications_suppressed() {
                change137::notify_ipv4_route(key.0, key.1, key.2, key.3, notification);
            }
            ERROR_SUCCESS
        }
        Err(code) => code,
    }
}

pub(super) fn set_adapter_gateway_route_raw(
    luid: u64,
    route: Option<HostRoute<4>>,
) -> [Option<(RouteKey, u32)>; 2] {
    let mut tables = TABLES.lock().unwrap();
    let prev = tables.adapter_gateways.remove(&luid);
    match (prev, route) {
        (Some(prev_key), Some(row)) => {
            let key = route_key(&row);
            if prev_key == key {
                let replaced = tables.routes.insert(key, row).is_some();
                tables.adapter_gateways.insert(luid, key);
                let notif = if replaced {
                    change137::NSI_PARAMETER_NOTIFICATION
                } else {
                    change137::NSI_ADD_INSTANCE
                };
                [Some((key, notif)), None]
            } else {
                let removed_prev = tables.routes.remove(&prev_key).is_some();
                let replaced_new = tables.routes.insert(key, row).is_some();
                tables.adapter_gateways.insert(luid, key);
                let new_notif = if replaced_new {
                    change137::NSI_PARAMETER_NOTIFICATION
                } else {
                    change137::NSI_ADD_INSTANCE
                };
                [
                    removed_prev.then_some((prev_key, change137::NSI_DELETE_INSTANCE)),
                    Some((key, new_notif)),
                ]
            }
        }
        (None, Some(row)) => {
            let key = route_key(&row);
            let replaced = tables.routes.insert(key, row).is_some();
            tables.adapter_gateways.insert(luid, key);
            let notif = if replaced {
                change137::NSI_PARAMETER_NOTIFICATION
            } else {
                change137::NSI_ADD_INSTANCE
            };
            [Some((key, notif)), None]
        }
        (Some(prev_key), None) => {
            let removed_prev = tables.routes.remove(&prev_key).is_some();
            [
                removed_prev.then_some((prev_key, change137::NSI_DELETE_INSTANCE)),
                None,
            ]
        }
        (None, None) => [None, None],
    }
}

pub(super) fn emit_ipv4_route_events(events: [Option<(RouteKey, u32)>; 2]) {
    if admin::notifications_suppressed() {
        return;
    }
    for (key, notification) in events.into_iter().flatten() {
        change137::notify_ipv4_route(key.0, key.1, key.2, key.3, notification);
    }
}

pub(super) fn apply_guest_neighbour_raw(item: Neighbour, op: Operation) -> Result<u32, u32> {
    let mut tables = TABLES.lock().unwrap();
    let key = (item.luid, item.ip);
    mutate_tracked(&mut tables.neighbours, key, item, op)
}

pub(in crate::misc) fn apply_guest_neighbour(item: Neighbour, op: Operation) -> u32 {
    let (luid, ip) = (item.luid, item.ip);
    match apply_guest_neighbour_raw(item, op) {
        Ok(notification) => {
            if !admin::notifications_suppressed() {
                change137::notify_ipv4_neighbour(luid, ip, notification);
            }
            ERROR_SUCCESS
        }
        Err(code) => code,
    }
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
    apply_guest_route(row, op)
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
// lib32/iphlpapi.def (@4): single PMIB_IPFORWARDROW internal entry points.
pub unsafe extern "win64" fn InternalCreateIpForwardEntry(row: *const u8) -> u32 {
    CreateIpForwardEntry(row)
}
pub unsafe extern "win64" fn InternalSetIpForwardEntry(row: *const u8) -> u32 {
    SetIpForwardEntry(row)
}
pub unsafe extern "win64" fn InternalDeleteIpForwardEntry(row: *const u8) -> u32 {
    DeleteIpForwardEntry(row)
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
    apply_guest_neighbour(item, op)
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
// lib32/iphlpapi.def (@4): single PMIB_IPNETROW internal entry points.
pub unsafe extern "win64" fn InternalCreateIpNetEntry(row: *const u8) -> u32 {
    CreateIpNetEntry(row)
}
pub unsafe extern "win64" fn InternalSetIpNetEntry(row: *const u8) -> u32 {
    SetIpNetEntry(row)
}
pub unsafe extern "win64" fn InternalDeleteIpNetEntry(row: *const u8) -> u32 {
    DeleteIpNetEntry(row)
}

pub(super) fn flush_guest_neighbours_raw(target_luid: Option<u64>) -> Vec<NeighbourKey> {
    let mut tables = TABLES.lock().unwrap();
    let mut removed = Vec::new();
    tables.neighbours.retain(|&key, n| {
        let keep = n.permanent || target_luid.is_some_and(|luid| n.luid != luid);
        if !keep {
            removed.push(key);
        }
        keep
    });
    removed
}

pub(super) fn flush_guest_neighbours(target_luid: Option<u64>) {
    let removed = flush_guest_neighbours_raw(target_luid);
    if !admin::notifications_suppressed() {
        for (luid, ip) in removed {
            change137::notify_ipv4_neighbour(luid, ip, change137::NSI_DELETE_INSTANCE);
        }
    }
}

pub extern "win64" fn FlushIpNetTable(index: u32) -> u32 {
    let Ok(iface) = admin::interface(index) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !admin::can_write() {
        return err::ERROR_ACCESS_DENIED;
    }
    flush_guest_neighbours(Some(iface.luid()));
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

    fn set_adapter_gateway_route(luid: u64, route: Option<HostRoute<4>>) {
        emit_ipv4_route_events(set_adapter_gateway_route_raw(luid, route));
    }

    fn mutate<K: Ord, V>(table: &mut BTreeMap<K, V>, key: K, value: V, op: Operation) -> u32 {
        mutate_tracked(table, key, value, op).map_or_else(|code| code, |_| ERROR_SUCCESS)
    }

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
                InternalCreateIpForwardEntry,
                InternalSetIpForwardEntry,
                InternalDeleteIpForwardEntry,
                InternalCreateIpNetEntry,
                InternalSetIpNetEntry,
            ] {
                assert_eq!(op(row), ERROR_INVALID_PARAMETER);
                assert_eq!(op(std::ptr::null()), ERROR_INVALID_PARAMETER);
            }
            assert_eq!(DeleteIpNetEntry(std::ptr::null()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternalDeleteIpNetEntry(std::ptr::null()),
                ERROR_INVALID_PARAMETER
            );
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

    #[test]
    fn create_or_set_and_adapter_gateway_helpers_update_and_clean_up() {
        let mut table = BTreeMap::new();
        let key = (9u64, [198, 51, 100, 10]);
        assert_eq!(mutate(&mut table, key, 1, Operation::CreateOrSet), ERROR_SUCCESS);
        assert_eq!(table[&key], 1);
        assert_eq!(mutate(&mut table, key, 2, Operation::CreateOrSet), ERROR_SUCCESS);
        assert_eq!(table[&key], 2);

        let luid = crate::misc::nsi::make_luid(IF_TYPE_ETHERNET_CSMACD, 999_001);
        let iface = HostInterface {
            index: 999_001,
            if_type: IF_TYPE_ETHERNET_CSMACD,
            flags: libc::IFF_UP as u32,
            ..Default::default()
        };
        let gw1 = HostRoute {
            prefix: [0; 4],
            prefix_len: 0,
            next_hop: [192, 0, 2, 1],
            if_index: iface.index,
            luid,
            is_gateway: true,
            is_loopback: false,
            metric: 10,
        };
        let gw2 = HostRoute {
            next_hop: [192, 0, 2, 254],
            ..gw1
        };
        set_adapter_gateway_route(luid, Some(gw1));
        let mut snap = Vec::new();
        apply_routes(&mut snap, &[iface.clone()]);
        assert_eq!(snap, [gw1]);

        set_adapter_gateway_route(luid, Some(gw2));
        snap.clear();
        apply_routes(&mut snap, &[iface.clone()]);
        assert_eq!(snap, [gw2]);

        set_adapter_gateway_route(luid, None);
        snap.clear();
        apply_routes(&mut snap, &[iface]);
        assert!(snap.is_empty());
    }
}
