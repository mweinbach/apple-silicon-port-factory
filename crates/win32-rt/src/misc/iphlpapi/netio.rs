//! IP Helper NetIO views of the same IPv4 and IPv6 snapshots exposed by nsi.dll.
//! Layouts and field mapping adapted from Wine 12.0-rc2 include/netioapi.h
//! and dlls/iphlpapi/iphlpapi_main.c. Copyright (C) 2003, 2006 Juan Lang
//! and 2021 Huw Davies. LGPL-2.1-or-later.

use super::*;
use crate::misc::nsi::*;
use std::mem::{offset_of, size_of};

const ERROR_NETWORK_UNREACHABLE: u32 = 1231;

// SOCKADDR_INET is a 28-byte union, including the 16-byte IPv4 layout.
// Only address fields are part of a row key, never the port or flow label.
#[repr(C, align(4))]
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct Address {
    family: u16,
    port: u16,
    body: [u8; 24],
}

impl Address {
    fn v4(ip: [u8; 4]) -> Self {
        let mut addr = Self {
            family: WIN_AF_INET,
            ..Default::default()
        };
        addr.body[..4].copy_from_slice(&ip);
        addr
    }

    fn v6(ip: [u8; 16], scope_id: u32) -> Self {
        let mut addr = Self {
            family: WIN_AF_INET6,
            ..Default::default()
        };
        addr.body[4..20].copy_from_slice(&ip);
        addr.body[20..].copy_from_slice(&scope_id.to_ne_bytes());
        addr
    }

    unsafe fn read(addr: *const u8) -> Result<Self, u32> {
        if addr.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        match addr.cast::<u16>().read_unaligned() {
            WIN_AF_INET => Ok(Self::v4(addr.add(4).cast::<[u8; 4]>().read_unaligned())),
            WIN_AF_INET6 => Ok(Self::v6(
                addr.add(8).cast::<[u8; 16]>().read_unaligned(),
                addr.add(24).cast::<u32>().read_unaligned(),
            )),
            _ => Err(ERROR_INVALID_PARAMETER),
        }
    }

    fn ip(&self) -> &[u8] {
        if self.family == WIN_AF_INET {
            &self.body[..4]
        } else {
            &self.body[4..20]
        }
    }

    fn scope(&self) -> u32 {
        u32::from_ne_bytes(self.body[20..].try_into().unwrap())
    }

    fn link_local(&self) -> bool {
        self.family == WIN_AF_INET6 && self.ip()[0] == 0xfe && self.ip()[1] & 0xc0 == 0x80
    }

    fn unspecified(&self) -> bool {
        self.ip().iter().all(|&b| b == 0)
    }

    fn common_bits(&self, other: &Self) -> u8 {
        let mut count = 0;
        for (&a, &b) in self.ip().iter().zip(other.ip()) {
            count += (a ^ b).leading_zeros() as u8;
            if a != b {
                break;
            }
        }
        count
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Unicast {
    address: Address,
    pad: u32,
    luid: u64,
    index: u32,
    prefix_origin: u32,
    suffix_origin: u32,
    valid: u32,
    preferred: u32,
    prefix_length: u8,
    skip_source: u8,
    reserved: [u8; 2],
    dad_state: u32,
    scope_id: u32,
    created: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Route {
    luid: u64,
    index: u32,
    prefix: Address,
    prefix_length: u8,
    pad: [u8; 3],
    next_hop: Address,
    site_prefix_length: u8,
    reserved: [u8; 3],
    valid: u32,
    preferred: u32,
    metric: u32,
    protocol: u32,
    loopback: u8,
    autoconfigure: u8,
    publish: u8,
    immortal: u8,
    age: u32,
    origin: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Interface {
    family: u16,
    pad: [u8; 6],
    luid: u64,
    index: u32,
    max_reassembly: u32,
    identifier: u64,
    min_advertisement: u32,
    max_advertisement: u32,
    advertising: u8,
    forwarding: u8,
    weak_host_send: u8,
    weak_host_receive: u8,
    auto_metric: u8,
    neighbor_detection: u8,
    managed: u8,
    stateful: u8,
    advertise_default: u8,
    pad2: [u8; 3],
    discovery: u32,
    dad_transmits: u32,
    base_reachable: u32,
    retransmit: u32,
    path_mtu_timeout: u32,
    link_local: u32,
    link_timeout: u32,
    zones: [u32; 16],
    site_prefix_length: u32,
    metric: u32,
    mtu: u32,
    connected: u8,
    wake_patterns: u8,
    neighbor_discovery: u8,
    router_discovery: u8,
    reachable: u32,
    transmit_offload: u8,
    receive_offload: u8,
    disable_default: u8,
    reserved: u8,
}

const _: () = {
    assert!(size_of::<Address>() == 28);
    assert!(size_of::<Unicast>() == 80);
    assert!(offset_of!(Unicast, luid) == 32);
    assert!(offset_of!(Unicast, dad_state) == 64);
    assert!(size_of::<Route>() == 104);
    assert!(offset_of!(Route, next_hop) == 44);
    assert!(offset_of!(Route, metric) == 84);
    assert!(size_of::<Interface>() == 168);
    assert!(offset_of!(Interface, zones) == 80);
    assert!(offset_of!(Interface, mtu) == 152);
};

// The K/R/D/S types in each call must match NSI's key, read-write, dynamic,
// and static integer records for the given module and table. Keep the four
// NSI allocations local. No pointers into them escape into a returned MIB.
unsafe fn snapshot<K: Copy, R: Copy, D: Copy, S: Copy, T>(
    module: &NpiModuleId,
    table: u32,
    rows: &mut Vec<T>,
    convert: impl Fn(K, R, D, S) -> T,
) -> Result<(), u32> {
    let mut key = std::ptr::null_mut();
    let mut rw = std::ptr::null_mut();
    let mut dynamic = std::ptr::null_mut();
    let mut fixed = std::ptr::null_mut();
    let mut count = 0;
    let status = NsiAllocateAndGetTable(
        1,
        module,
        table,
        &mut key,
        size_of::<K>() as u32,
        &mut rw,
        size_of::<R>() as u32,
        &mut dynamic,
        size_of::<D>() as u32,
        &mut fixed,
        size_of::<S>() as u32,
        &mut count,
        0,
    );
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    let result = rows
        .try_reserve(count as usize)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY);
    if result.is_ok() {
        for i in 0..count as usize {
            rows.push(convert(
                key.cast::<K>().add(i).read_unaligned(),
                rw.cast::<R>().add(i).read_unaligned(),
                dynamic.cast::<D>().add(i).read_unaligned(),
                fixed.cast::<S>().add(i).read_unaligned(),
            ));
        }
    }
    NsiFreeTable(key, rw, dynamic, fixed);
    result
}

fn check_family(family: u16) -> Result<(), u32> {
    if matches!(family, WIN_AF_UNSPEC | WIN_AF_INET | WIN_AF_INET6) {
        Ok(())
    } else {
        Err(ERROR_INVALID_PARAMETER)
    }
}

fn unicast(family: u16) -> Result<Vec<Unicast>, u32> {
    check_family(family)?;
    let mut rows = Vec::new();
    let convert =
        |luid: u64, address, rw: NsiIpUnicastRw, d: NsiIpUnicastDynamic, s: NsiIpUnicastStatic| {
            Unicast {
                address,
                luid,
                index: ((luid >> 24) & 0xff_ffff) as u32,
                prefix_origin: rw.prefix_origin,
                suffix_origin: rw.suffix_origin,
                valid: rw.valid_lifetime,
                preferred: rw.preferred_lifetime,
                prefix_length: rw.on_link_prefix as u8,
                dad_state: d.dad_state,
                scope_id: d.scope_id,
                created: s.creation_time,
                ..Default::default()
            }
        };
    unsafe {
        if family != WIN_AF_INET6 {
            snapshot(
                &NPI_MS_IPV4_MODULEID,
                NSI_IP_UNICAST_TABLE,
                &mut rows,
                |key: NsiIpv4UnicastKey, rw, d, s| {
                    convert(key.luid, Address::v4(key.addr), rw, d, s)
                },
            )?;
        }
        if family != WIN_AF_INET {
            snapshot(
                &NPI_MS_IPV6_MODULEID,
                NSI_IP_UNICAST_TABLE,
                &mut rows,
                |key: NsiIpv6UnicastKey, rw, d: NsiIpUnicastDynamic, s| {
                    convert(key.luid, Address::v6(key.addr, d.scope_id), rw, d, s)
                },
            )?;
        }
    }
    Ok(rows)
}

fn routes(family: u16) -> Result<Vec<Route>, u32> {
    check_family(family)?;
    let mut rows = Vec::new();
    let convert =
        |luid, prefix, prefix_length, next_hop, rw: NsiIpForwardRw, age, s: NsiIpForwardStatic| {
            Route {
                luid,
                index: s.if_index,
                prefix,
                prefix_length,
                next_hop,
                site_prefix_length: rw.site_prefix_len as u8,
                valid: rw.valid_lifetime,
                preferred: rw.preferred_lifetime,
                metric: rw.metric,
                protocol: rw.protocol,
                loopback: rw.loopback,
                autoconfigure: rw.autoconf,
                publish: rw.publish,
                immortal: rw.immortal,
                age,
                origin: s.origin,
                ..Default::default()
            }
        };
    unsafe {
        if family != WIN_AF_INET6 {
            snapshot(
                &NPI_MS_IPV4_MODULEID,
                NSI_IP_FORWARD_TABLE,
                &mut rows,
                |key: NsiIpv4ForwardKey, rw, d: NsiIpv4ForwardDynamic, s| {
                    convert(
                        key.luid,
                        Address::v4(key.prefix),
                        key.prefix_len,
                        Address::v4(key.next_hop),
                        rw,
                        d.age,
                        s,
                    )
                },
            )?;
        }
        if family != WIN_AF_INET {
            snapshot(
                &NPI_MS_IPV6_MODULEID,
                NSI_IP_FORWARD_TABLE,
                &mut rows,
                |key: NsiIpv6ForwardKey, rw, d: NsiIpv6ForwardDynamic, s| {
                    convert(
                        key.luid,
                        Address::v6(key.prefix, 0),
                        key.prefix_len,
                        Address::v6(key.next_hop, 0),
                        rw,
                        d.age,
                        s,
                    )
                },
            )?;
        }
    }
    Ok(rows)
}

fn interfaces(family: u16) -> Result<Vec<Interface>, u32> {
    check_family(family)?;
    let mut rows = Vec::new();
    for (fam, module) in [
        (WIN_AF_INET, &NPI_MS_IPV4_MODULEID),
        (WIN_AF_INET6, &NPI_MS_IPV6_MODULEID),
    ] {
        if family != WIN_AF_UNSPEC && family != fam {
            continue;
        }
        unsafe {
            snapshot(
                module,
                NSI_IP_INTERFACE_TABLE,
                &mut rows,
                |luid: u64,
                 rw: NsiIpInterfaceRw,
                 d: NsiIpInterfaceDynamic,
                 _: NsiIpInterfaceStatic| {
                    Interface {
                        family: fam,
                        luid,
                        index: d.if_index,
                        discovery: rw.router_discovery_behaviour,
                        dad_transmits: rw.dad_transmits,
                        base_reachable: rw.base_reachable_time,
                        retransmit: rw.retransmit_time,
                        path_mtu_timeout: rw.path_mtu_discovery_timeout,
                        link_local: rw.link_local_address_behavior,
                        link_timeout: rw.link_local_address_timeout,
                        zones: rw.zone_indices,
                        site_prefix_length: rw.site_prefix_len,
                        metric: rw.metric,
                        mtu: rw.mtu,
                        connected: d.connected as u8,
                        wake_patterns: d.supports_wakeup_patterns as u8,
                        reachable: d.reachable_time,
                        transmit_offload: d.transmit_offload,
                        // Win32 compatibility defaults from fill_ip_interface_table_row.
                        min_advertisement: 200,
                        max_advertisement: 600,
                        auto_metric: 1,
                        neighbor_detection: 1,
                        neighbor_discovery: 1,
                        router_discovery: 1,
                        ..Default::default()
                    }
                },
            )?;
        }
    }
    Ok(rows)
}

// All three TABLE structures have a DWORD count and four bytes of
// alignment padding before the first row. FreeMibTable uses libc::free.
unsafe fn publish<T: Copy>(
    out: *mut *mut u8,
    family: u16,
    build: fn(u16) -> Result<Vec<T>, u32>,
) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let rows = match build(family) {
        Ok(rows) => rows,
        Err(status) => return status,
    };
    let Ok(count) = u32::try_from(rows.len()) else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    let Some(bytes) = rows
        .len()
        .checked_mul(size_of::<T>())
        .and_then(|size| size.checked_add(8))
    else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    let table = libc::calloc(1, bytes).cast::<u8>();
    if table.is_null() {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    table.cast::<u32>().write_unaligned(count);
    std::ptr::copy_nonoverlapping(rows.as_ptr().cast::<u8>(), table.add(8), bytes - 8);
    out.write_unaligned(table);
    ERROR_SUCCESS
}

pub(super) unsafe fn unicast_table(family: u16, out: *mut *mut u8) -> u32 {
    publish(out, family, unicast)
}
pub(super) unsafe fn interface_table(family: u16, out: *mut *mut u8) -> u32 {
    publish(out, family, interfaces)
}
pub(super) unsafe fn route_table(family: u16, out: *mut *mut u8) -> u32 {
    publish(out, family, routes)
}

unsafe fn read_selector(row: *const u8, luid_offset: usize) -> Result<u64, u32> {
    let mut luid = row.add(luid_offset).cast::<u64>().read_unaligned();
    if luid == 0 {
        let index = row.add(luid_offset + 8).cast::<u32>().read_unaligned();
        let status = ConvertInterfaceIndexToLuid(index, &mut luid);
        if status != ERROR_SUCCESS {
            return Err(status);
        }
    }
    Ok(luid)
}

pub(super) unsafe fn unicast_entry(row: *mut u8) -> Result<(), u32> {
    let address = Address::read(row)?;
    let luid = read_selector(row, offset_of!(Unicast, luid))?;
    let result = unicast(address.family)?
        .into_iter()
        .find(|item| item.luid == luid && item.address.ip() == address.ip())
        .ok_or(err::ERROR_NOT_FOUND)?;
    row.cast::<Unicast>().write_unaligned(result);
    Ok(())
}

pub(super) unsafe fn interface_entry(row: *mut u8) -> Result<(), u32> {
    if row.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let family = row.cast::<u16>().read_unaligned();
    if !matches!(family, WIN_AF_INET | WIN_AF_INET6) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let luid = read_selector(row, offset_of!(Interface, luid)).map_err(|_| err::ERROR_NOT_FOUND)?;
    let result = interfaces(family)?
        .into_iter()
        .find(|item| item.luid == luid)
        .ok_or(err::ERROR_NOT_FOUND)?;
    row.cast::<Interface>().write_unaligned(result);
    Ok(())
}

pub(super) unsafe fn route_entry(row: *mut u8) -> Result<(), u32> {
    if row.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let prefix = Address::read(row.add(offset_of!(Route, prefix)))?;
    let length = row.add(offset_of!(Route, prefix_length)).read_unaligned();
    let hop = Address::read(row.add(offset_of!(Route, next_hop)))?;
    if prefix.family != hop.family || length as usize > prefix.ip().len() * 8 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if row.cast::<u64>().read_unaligned() == 0 && row.add(8).cast::<u32>().read_unaligned() == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let luid = read_selector(row, 0).map_err(|_| err::ERROR_NOT_FOUND)?;
    let result = routes(prefix.family)?
        .into_iter()
        .find(|item| {
            item.luid == luid
                && item.prefix_length == length
                && item.prefix.ip() == prefix.ip()
                && item.next_hop.ip() == hop.ip()
        })
        .ok_or(err::ERROR_NOT_FOUND)?;
    row.cast::<Route>().write_unaligned(result);
    Ok(())
}

pub(super) unsafe fn init_unicast(row: *mut u8) {
    if !row.is_null() {
        row.cast::<Unicast>().write_unaligned(Unicast {
            prefix_origin: 16,
            suffix_origin: 16,
            valid: u32::MAX,
            preferred: u32::MAX,
            prefix_length: u8::MAX,
            ..Default::default()
        });
    }
}

pub(super) unsafe fn init_interface(row: *mut u8) {
    if !row.is_null() {
        row.cast::<Interface>()
            .write_unaligned(Interface::default());
    }
}

pub(super) unsafe fn init_route(row: *mut u8) {
    if !row.is_null() {
        row.cast::<Route>().write_unaligned(Route {
            site_prefix_length: u8::MAX,
            valid: u32::MAX,
            preferred: u32::MAX,
            metric: u32::MAX,
            protocol: u32::MAX,
            loopback: 1,
            autoconfigure: 1,
            publish: 1,
            immortal: 1,
            ..Default::default()
        });
    }
}

// Select from a snapshot without opening a socket or sending traffic. Prefer
// the longest matching prefix, then the smaller route metric. Source choices
// must belong to the selected interface and have compatible IPv6 scope.
fn select_route(
    rows: &[Route],
    addresses: &[Unicast],
    luid: u64,
    mut index: u32,
    source: Option<Address>,
    dst: Address,
) -> Result<(Route, Address), u32> {
    if luid != 0 {
        index = addresses
            .iter()
            .find(|row| row.luid == luid)
            .ok_or(err::ERROR_NOT_FOUND)?
            .index;
    } else if index != 0 && !addresses.iter().any(|row| row.index == index) {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    if dst.scope() != 0 {
        if index != 0 && index != dst.scope() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        index = dst.scope();
    }
    if let Some(src) = source {
        let row = addresses
            .iter()
            .find(|row| {
                (index == 0 || index == row.index)
                    && (src.scope() == 0 || src.scope() == row.index)
                    && row.address.ip() == src.ip()
            })
            .ok_or(err::ERROR_NOT_FOUND)?;
        index = row.index;
    }
    let route = rows
        .iter()
        .filter(|row| {
            (index == 0 || index == row.index)
                && dst.family == row.prefix.family
                && dst.common_bits(&row.prefix) >= row.prefix_length
        })
        .min_by_key(|row| (std::cmp::Reverse(row.prefix_length), row.metric))
        .ok_or(ERROR_NETWORK_UNREACHABLE)?;
    let loopback = if dst.family == WIN_AF_INET {
        dst.ip()[0] == 127
    } else {
        dst.ip() == std::net::Ipv6Addr::LOCALHOST.octets()
    };
    if loopback && route.loopback == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let selected = addresses
        .iter()
        .filter(|row| {
            row.index == route.index
                && row.address.family == dst.family
                && row.skip_source == 0
                && source.is_none_or(|src| src.ip() == row.address.ip())
                && (source.is_some() || dst.link_local() == row.address.link_local())
        })
        .max_by_key(|row| row.address.common_bits(&dst))
        .ok_or(err::ERROR_NOT_FOUND)?;
    Ok((*route, selected.address))
}

pub(super) unsafe fn best_route(
    luid: *const u64,
    index: u32,
    source: *const u8,
    destination: *const u8,
    options: u32,
    out_route: *mut u8,
    out_address: *mut u8,
) -> Result<(), u32> {
    if destination.is_null() || out_route.is_null() || out_address.is_null() || options != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let dst = Address::read(destination);
    let src = if !source.is_null()
        && source.cast::<u16>().read_unaligned() == destination.cast::<u16>().read_unaligned()
    {
        Some(Address::read(source))
    } else {
        None
    };
    let luid = if luid.is_null() {
        0
    } else {
        luid.read_unaligned()
    };
    out_route.cast::<Route>().write_unaligned(Route::default());
    out_address
        .cast::<Address>()
        .write_unaligned(Address::default());
    let dst = dst?;
    let src = src.transpose()?.filter(|value| !value.unspecified());
    if (dst.scope() != 0 && !dst.link_local())
        || src.is_some_and(|a| a.scope() != 0 && !a.link_local())
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let addresses = unicast(dst.family)?;
    let rows = routes(dst.family)?;
    let (route, address) = select_route(&rows, &addresses, luid, index, src, dst)?;
    out_route.cast::<Route>().write_unaligned(route);
    out_address.cast::<Address>().write_unaligned(address);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn tables_validate_family_and_each_entry_can_be_queried_by_luid_or_index() {
        unsafe {
            type Table = unsafe extern "win64" fn(u16, *mut *mut u8) -> u32;
            type Entry = unsafe extern "win64" fn(*mut u8) -> u32;
            for (table, entry, stride, luid_offset, family_offset) in [
                (
                    GetUnicastIpAddressTable as Table,
                    GetUnicastIpAddressEntry as Entry,
                    80,
                    32,
                    0,
                ),
                (
                    GetIpInterfaceTable as Table,
                    GetIpInterfaceEntry as Entry,
                    168,
                    8,
                    0,
                ),
                (
                    GetIpForwardTable2 as Table,
                    GetIpForwardEntry2 as Entry,
                    104,
                    0,
                    12,
                ),
            ] {
                assert_eq!(table(0, null_mut()), ERROR_INVALID_PARAMETER);
                assert_eq!(entry(null_mut()), ERROR_INVALID_PARAMETER);
                let mut slot = [0xa5u8; 10];
                let out = slot.as_mut_ptr().add(1).cast::<*mut u8>();
                assert_eq!(table(0xffff, out), ERROR_INVALID_PARAMETER);
                for family in [WIN_AF_INET, WIN_AF_INET6, WIN_AF_UNSPEC] {
                    assert_eq!(table(family, out), ERROR_SUCCESS);
                    assert_eq!((slot[0], slot[9]), (0xa5, 0xa5));
                    let data = out.read_unaligned();
                    let count = data.cast::<u32>().read_unaligned() as usize;
                    if family != WIN_AF_INET6 {
                        assert!(count > 0);
                    }
                    for i in 0..count {
                        let original = data.add(8 + i * stride);
                        let af = original.add(family_offset).cast::<u16>().read_unaligned();
                        assert!(matches!(af, WIN_AF_INET | WIN_AF_INET6));
                        assert!(family == WIN_AF_UNSPEC || family == af);
                        let luid = original.add(luid_offset).cast::<u64>().read_unaligned();
                        let index = original.add(luid_offset + 8).cast::<u32>().read_unaligned();
                        assert_eq!((luid >> 24) & 0xff_ffff, index as u64);
                    }
                    // Exercise both selectors on the same snapshot row.
                    // Limit point lookups to one row per view as an interface
                    // can have hundreds of transient IPv6 routes.
                    if count > 0 {
                        let original = data.add(8);
                        let mut storage = vec![0xa5u8; stride + 2];
                        let row = storage.as_mut_ptr().add(1);
                        std::ptr::copy_nonoverlapping(original, row, stride);
                        let luid = row.add(luid_offset).cast::<u64>();
                        let index = row.add(luid_offset + 8).cast::<u32>();
                        let expected = (luid.read_unaligned(), index.read_unaligned());
                        index.write_unaligned(u32::MAX);
                        assert_eq!(entry(row), ERROR_SUCCESS);
                        assert_eq!(index.read_unaligned(), expected.1);
                        luid.write_unaligned(0);
                        assert_eq!(entry(row), ERROR_SUCCESS);
                        assert_eq!(luid.read_unaligned(), expected.0);
                        assert_eq!((storage[0], storage[stride + 1]), (0xa5, 0xa5));
                    }
                    FreeMibTable(data.cast());
                }
            }
        }
    }

    #[test]
    fn row_initializers_and_failure_paths_preserve_canaries() {
        unsafe {
            let mut data = [0xa5u8; 170];
            let row = data.as_mut_ptr().add(1);
            InitializeUnicastIpAddressEntry(row);
            let uni = row.cast::<Unicast>().read_unaligned();
            assert_eq!(
                (uni.prefix_origin, uni.suffix_origin, uni.prefix_length),
                (16, 16, 255)
            );
            assert_eq!((uni.valid, uni.preferred), (u32::MAX, u32::MAX));
            assert_eq!(uni.skip_source, 0);
            assert_eq!(data[81], 0xa5);
            assert_eq!(GetUnicastIpAddressEntry(row), ERROR_INVALID_PARAMETER);
            row.cast::<Address>()
                .write_unaligned(Address::v4([192, 0, 2, 123]));
            assert_eq!(GetUnicastIpAddressEntry(row), err::ERROR_FILE_NOT_FOUND);
            InitializeIpForwardEntry(row);
            let route = row.cast::<Route>().read_unaligned();
            assert_eq!(
                (route.valid, route.preferred, route.metric),
                (u32::MAX, u32::MAX, u32::MAX)
            );
            assert_eq!(
                (
                    route.loopback,
                    route.autoconfigure,
                    route.publish,
                    route.immortal
                ),
                (1, 1, 1, 1)
            );
            assert_eq!(data[105], 0xa5);
            assert_eq!(GetIpForwardEntry2(row), ERROR_INVALID_PARAMETER);
            InitializeIpInterfaceEntry(row);
            assert!(data[1..169].iter().all(|&byte| byte == 0));
            assert_eq!(GetIpInterfaceEntry(row), ERROR_INVALID_PARAMETER);
            assert_eq!((data[0], data[169]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn best_route_uses_prefix_metric_and_ipv6_scope_without_network_io() {
        let v4 = Address::v4;
        let dst = v4([192, 0, 2, 11]);
        let route = Route {
            index: 3,
            luid: 33,
            prefix: v4([192, 0, 2, 0]),
            prefix_length: 24,
            metric: 10,
            ..Default::default()
        };
        let fallback = Route {
            prefix: v4([0; 4]),
            prefix_length: 0,
            metric: 1,
            index: 4,
            luid: 44,
            ..route
        };
        let addresses = [
            Unicast {
                address: v4([192, 0, 2, 19]),
                index: 3,
                luid: 33,
                ..Default::default()
            },
            Unicast {
                address: v4([198, 51, 100, 7]),
                index: 4,
                luid: 44,
                ..Default::default()
            },
        ];
        let routes = [
            fallback,
            Route {
                metric: 55,
                ..route
            },
            route,
        ];
        let (selected, source) = select_route(&routes, &addresses, 0, 0, None, dst).unwrap();
        assert_eq!(
            (selected.index, selected.metric, source),
            (3, 10, addresses[0].address)
        );
        let (selected, source) = select_route(&routes, &addresses, 44, 3, None, dst).unwrap();
        assert_eq!((selected.index, source), (4, addresses[1].address));
        assert!(matches!(
            select_route(&routes, &addresses, 0, 3, Some(addresses[1].address), dst),
            Err(err::ERROR_NOT_FOUND)
        ));
        assert!(matches!(
            select_route(&[], &addresses, 0, 0, None, dst),
            Err(ERROR_NETWORK_UNREACHABLE)
        ));

        let mut prefix = [0u8; 16];
        prefix[..2].copy_from_slice(&[0xfe, 0x80]);
        let local = Address::v6(prefix, 0);
        prefix[15] = 1;
        let src = Address::v6(prefix, 7);
        prefix[15] = 2;
        let dst = Address::v6(prefix, 7);
        let route = Route {
            prefix: local,
            prefix_length: 64,
            index: 7,
            ..Default::default()
        };
        let rows = [Unicast {
            address: src,
            index: 7,
            ..Default::default()
        }];
        assert_eq!(
            select_route(&[route], &rows, 0, 0, None, dst).unwrap().1,
            src
        );
        assert!(matches!(
            select_route(&[route], &rows, 0, 8, None, dst),
            Err(err::ERROR_FILE_NOT_FOUND)
        ));
    }

    #[test]
    fn best_route2_reports_real_loopback_and_rejects_bad_inputs() {
        unsafe {
            let mut row = [0xa5u8; 106];
            let mut source = [0xadu8; 30];
            let out = row.as_mut_ptr().add(1);
            let addr = source.as_mut_ptr().add(1);
            let mut dest = [0u8; 16];
            dest[..2].copy_from_slice(&WIN_AF_INET.to_ne_bytes());
            dest[4..8].copy_from_slice(&[127, 0, 0, 1]);
            assert_eq!(
                GetBestRoute2(null(), 0, null(), null(), 0, out, addr),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetBestRoute2(null(), 0, null(), dest.as_ptr(), 1, out, addr),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetBestRoute2(null(), 0, null(), dest.as_ptr(), 0, out, addr),
                ERROR_SUCCESS
            );
            let result = out.cast::<Route>().read_unaligned();
            assert_ne!(result.index, 0);
            assert_eq!(result.prefix.family, WIN_AF_INET);
            assert_eq!(
                addr.cast::<Address>().read_unaligned(),
                Address::v4([127, 0, 0, 1])
            );
            assert_eq!((row[0], row[105]), (0xa5, 0xa5));
            assert_eq!((source[0], source[29]), (0xad, 0xad));
        }
    }
}
