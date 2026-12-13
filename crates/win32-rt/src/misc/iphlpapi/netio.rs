//! IP Helper NetIO views of the same IPv4 and IPv6 snapshots exposed by nsi.dll.
//! Layouts and field mapping adapted from Wine 12.0-rc2 include/netioapi.h,
//! include/ws2ipdef.h and dlls/iphlpapi/iphlpapi_main.c. Copyright (C) 2003,
//! 2006 Juan Lang, 2009 Robert Shearman and 2021 Huw Davies. LGPL-2.1-or-later.

use super::*;
use crate::misc::nsi::*;
#[cfg(target_os = "macos")]
use crate::misc::nsi::interfaces::HostIpv6;
use std::mem::{offset_of, size_of};
#[cfg(target_os = "macos")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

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
struct Anycast {
    address: Address,
    pad: u32,
    luid: u64,
    index: u32,
    scope_id: u32,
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
struct Neighbour {
    address: Address,
    index: u32,
    luid: u64,
    physical: [u8; IF_MAX_PHYS_ADDRESS_LENGTH],
    physical_len: u32,
    state: u32,
    flags: u8,
    pad: [u8; 3],
    time: u32,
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
    assert!(size_of::<Anycast>() == 48);
    assert!(offset_of!(Anycast, luid) == 32);
    assert!(offset_of!(Anycast, scope_id) == 44);
    assert!(size_of::<Unicast>() == 80);
    assert!(offset_of!(Unicast, luid) == 32);
    assert!(offset_of!(Unicast, dad_state) == 64);
    assert!(size_of::<Neighbour>() == 88);
    assert!(offset_of!(Neighbour, index) == 28);
    assert!(offset_of!(Neighbour, luid) == 32);
    assert!(offset_of!(Neighbour, flags) == 80);
    assert!(offset_of!(Neighbour, time) == 84);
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
pub(super) unsafe fn snapshot<K: Copy, R: Copy + Default, D: Copy + Default, S: Copy + Default, T>(
    module: &NpiModuleId,
    table: u32,
    rows: &mut Vec<T>,
    convert: impl Fn(K, R, D, S) -> T,
) -> Result<(), u32> {
    // Tables without a given column use () as the type. NSI leaves that
    // pointer null. Even a zero-sized read from a null pointer is invalid.
    unsafe fn column<T: Copy + Default>(data: *mut c_void, index: usize) -> T {
        if size_of::<T>() == 0 {
            T::default()
        } else {
            data.cast::<T>().add(index).read_unaligned()
        }
    }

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
                column::<R>(rw, i),
                column::<D>(dynamic, i),
                column::<S>(fixed, i),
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

// Darwin netinet6/in6_var.h: _IOWR('i', 73, struct in6_ifreq).
// Query each assigned IPv6 address on one unbound datagram control socket.
// No packets are sent and an access error must never become an empty table.
#[cfg(target_os = "macos")]
fn ipv6_address_flags(fd: &OwnedFd, name: &str, ip: &HostIpv6) -> Result<i32, u32> {
    const SIOCGIFAFLAG_IN6: libc::c_ulong = 0xc120_6949;
    const _: () = assert!(size_of::<libc::in6_ifreq>() == 288);
    let mut req = unsafe { std::mem::zeroed::<libc::in6_ifreq>() };
    if name.len() >= req.ifr_name.len() {
        return Err(err::ERROR_INVALID_DATA);
    }
    for (out, ch) in req.ifr_name.iter_mut().zip(name.bytes()) {
        *out = ch as libc::c_char;
    }
    req.ifr_ifru.ifru_addr = libc::sockaddr_in6 {
        sin6_len: size_of::<libc::sockaddr_in6>() as u8,
        sin6_family: libc::AF_INET6 as u8,
        sin6_port: 0,
        sin6_flowinfo: 0,
        sin6_addr: libc::in6_addr { s6_addr: ip.addr },
        sin6_scope_id: ip.scope_id,
    };
    if unsafe { libc::ioctl(fd.as_raw_fd(), SIOCGIFAFLAG_IN6, &mut req) } != 0 {
        let error = match last_errno() {
            libc::EADDRNOTAVAIL | libc::ENXIO | libc::ENODEV => err::ERROR_NOT_FOUND,
            libc::ENOTTY | libc::EOPNOTSUPP => err::ERROR_NOT_SUPPORTED,
            e => errno_to_win32(e),
        };
        return Err(error);
    }
    Ok(unsafe { req.ifr_ifru.ifru_flags6 })
}

#[cfg(target_os = "macos")]
fn anycast_rows(
    interfaces: &[HostInterface],
    flags: impl Fn(&str, &HostIpv6) -> Result<i32, u32>,
) -> Result<Vec<Anycast>, u32> {
    const IN6_IFF_ANYCAST: i32 = 1;
    let mut rows = Vec::new();
    for iface in interfaces {
        for ip in &iface.ipv6 {
            match flags(&iface.name, ip) {
                Err(err::ERROR_NOT_FOUND) => continue, // Removed since getifaddrs.
                Err(e) => return Err(e),
                Ok(value) if value & IN6_IFF_ANYCAST == 0 => continue,
                Ok(_) => rows.push(Anycast {
                    address: Address::v6(ip.addr, ip.scope_id),
                    pad: 0,
                    luid: iface.luid(),
                    index: iface.index,
                    scope_id: ip.scope_id,
                }),
            }
        }
    }
    Ok(rows)
}

#[cfg(target_os = "macos")]
fn anycast(family: u16) -> Result<Vec<Anycast>, u32> {
    check_family(family)?;
    // Darwin defines an anycast flag only for IPv6.
    if family == WIN_AF_INET {
        log::warn!("iphlpapi: GetAnycastIpAddressTable cannot classify IPv4 anycast addresses");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let interfaces = try_enumerate_host_interfaces()?;
    read_anycast(&interfaces)
}

#[cfg(target_os = "macos")]
fn read_anycast(interfaces: &[HostInterface]) -> Result<Vec<Anycast>, u32> {
    let raw = unsafe { libc::socket(libc::AF_INET6, libc::SOCK_DGRAM, 0) };
    if raw < 0 {
        return Err(errno_to_win32(last_errno()));
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    anycast_rows(interfaces, |name, ip| ipv6_address_flags(&fd, name, ip))
}

#[cfg(target_os = "macos")]
pub(super) fn adapter_anycast(interfaces: &[HostInterface]) -> Result<Vec<(u64, [u8; 16])>, u32> {
    Ok(read_anycast(interfaces)?.into_iter().map(|row| {
        (row.luid, row.address.ip().try_into().unwrap())
    }).collect())
}

#[cfg(not(target_os = "macos"))]
fn anycast(family: u16) -> Result<Vec<Anycast>, u32> {
    check_family(family)?;
    log::warn!("iphlpapi: GetAnycastIpAddressTable needs macOS IPv6 address flags");
    Err(err::ERROR_NOT_SUPPORTED)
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

fn neighbour(
    luid: u64,
    address: Address,
    rw: NsiIpNeighbourRw,
    dynamic: NsiIpNeighbourDynamic,
) -> Neighbour {
    let mut row = Neighbour {
        address,
        index: ((luid >> 24) & 0xff_ffff) as u32,
        luid,
        state: dynamic.state,
        flags: u8::from(dynamic.is_router != 0) | (u8::from(dynamic.is_unreachable != 0) << 1),
        time: dynamic.time,
        ..Default::default()
    };
    let len = dynamic.phys_addr_len as usize;
    if len <= row.physical.len() {
        row.physical[..len].copy_from_slice(&rw.phys_addr[..len]);
        row.physical_len = len as u32;
    }
    row
}

fn neighbours(family: u16) -> Result<Vec<Neighbour>, u32> {
    check_family(family)?;
    let mut rows = Vec::new();
    unsafe {
        if family != WIN_AF_INET6 {
            snapshot(
                &NPI_MS_IPV4_MODULEID,
                NSI_IP_NEIGHBOUR_TABLE,
                &mut rows,
                |key: NsiIpv4NeighbourKey, rw, d, _: ()| {
                    neighbour(key.luid, Address::v4(key.addr), rw, d)
                },
            )?;
        }
        if family != WIN_AF_INET {
            snapshot(
                &NPI_MS_IPV6_MODULEID,
                NSI_IP_NEIGHBOUR_TABLE,
                &mut rows,
                |key: NsiIpv6NeighbourKey, rw, d, _: ()| {
                    neighbour(key.luid, Address::v6(key.addr, 0), rw, d)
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

// The change callback contract supplies a partial row containing the keys
// for GetIpInterfaceEntry, GetUnicastIpAddressEntry or GetIpForwardEntry2.
// The guest can modify this temporary copy without mutating the watch.
pub(super) fn with_change_row(key: ChangeKey, callback: impl FnOnce(*mut u8)) {
    fn address(ip: std::net::IpAddr, scope: u32) -> Address {
        match ip {
            std::net::IpAddr::V4(v4) => Address::v4(v4.octets()),
            std::net::IpAddr::V6(v6) => Address::v6(v6.octets(), scope),
        }
    }
    let ChangeKey { luid, index, target } = key;
    match target {
        ChangeTarget::Interface(family) => {
            let mut row = Interface { family, luid, index, ..Default::default() };
            callback(std::ptr::addr_of_mut!(row).cast());
        }
        ChangeTarget::Address(ip, scope_id) => {
            let mut row = Unicast {
                address: address(ip, scope_id),
                luid,
                index,
                scope_id,
                ..Default::default()
            };
            callback(std::ptr::addr_of_mut!(row).cast());
        }
        ChangeTarget::Route(prefix, prefix_length, next_hop) => {
            let mut row = Route {
                luid,
                index,
                prefix: address(prefix, 0),
                prefix_length,
                next_hop: address(next_hop, 0),
                ..Default::default()
            };
            callback(std::ptr::addr_of_mut!(row).cast());
        }
    }
}

// NetIO TABLE structures have a DWORD count and four bytes of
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

pub(super) unsafe fn anycast_table(family: u16, out: *mut *mut u8) -> u32 {
    publish(out, family, anycast)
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

pub(super) unsafe fn neighbour_table(family: u16, out: *mut *mut u8) -> u32 {
    publish(out, family, neighbours)
}

pub(super) unsafe fn legacy_neighbours(table: *mut u8, size: *mut u32, order: BOOL) -> u32 {
    if size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match neighbours(WIN_AF_INET) {
        Ok(rows) => write_legacy_neighbours(table, size, order, rows),
        Err(status) => status,
    }
}

unsafe fn write_legacy_neighbours(
    table: *mut u8,
    size: *mut u32,
    order: BOOL,
    mut rows: Vec<Neighbour>,
) -> u32 {
    let Some(required) = rows.len().checked_mul(MIB_IPNETROW_SIZE)
        .and_then(|v| v.checked_add(4))
        .and_then(|v| u32::try_from(v).ok())
    else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    if table.is_null() || size.read_unaligned() < required {
        size.write_unaligned(required);
        return ERROR_INSUFFICIENT_BUFFER;
    }
    table.cast::<u32>().write_unaligned(rows.len() as u32);
    if rows.is_empty() {
        return ERROR_NO_DATA;
    }
    if order != FALSE {
        rows.sort_by(|a, b| a.index.cmp(&b.index).then_with(|| a.address.ip().cmp(b.address.ip())));
    }
    for (i, row) in rows.iter().enumerate() {
        let dst = table.add(4 + i * MIB_IPNETROW_SIZE);
        let length = if row.physical_len <= 8 { row.physical_len } else { 0 };
        let kind = match row.state {
            0 | 1 => 2, // unreachable or incomplete -> invalid
            2..=5 => 3, // probe, delay, stale or reachable -> dynamic
            6 => 4, // permanent -> static
            _ => 1, // other
        };
        dst.cast::<u32>().write_unaligned(row.index);
        dst.add(4).cast::<u32>().write_unaligned(length);
        dst.add(8).write_bytes(0, 8);
        std::ptr::copy_nonoverlapping(row.physical.as_ptr(), dst.add(8), length as usize);
        std::ptr::copy_nonoverlapping(row.address.ip().as_ptr(), dst.add(16), 4);
        dst.add(20).cast::<u32>().write_unaligned(kind);
    }
    ERROR_SUCCESS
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
    index: u32,
    source: Option<Address>,
    dst: Address,
) -> Result<(Route, Address), u32> {
    select_source(rows, addresses, luid, index, source, dst)
        .map(|(route, row)| (route, row.address))
}

fn select_source(
    rows: &[Route],
    addresses: &[Unicast],
    luid: u64,
    mut index: u32,
    source: Option<Address>,
    dst: Address,
) -> Result<(Route, Unicast), u32> {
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
    // A generic default route cannot identify a missing IPv6 zone.
    // Leave the destination unresolved if equally specific routes on
    // different links would give it two possible meanings.
    if dst.family == WIN_AF_INET6 && index == 0
        && (dst.link_local() || (dst.ip()[0] == 0xfe && dst.scope_class() == 5))
        && (route.prefix_length < 10 || rows.iter().any(|other| {
            other.index != route.index
                && other.metric == route.metric
                && other.prefix_length == route.prefix_length
                && other.prefix.family == dst.family
                && dst.common_bits(&other.prefix) >= other.prefix_length
        }))
    {
        return Err(ERROR_NETWORK_UNREACHABLE);
    }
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
                && !row.address.unspecified()
                && !matches!(row.dad_state, 1 | 2) // tentative or duplicate
                && source.is_none_or(|src| src.ip() == row.address.ip())
                && (source.is_some() || dst.link_local() == row.address.link_local())
        })
        .min_by_key(|row| {
            // Same address, matching scope, preferred state, matching label
            // and then longest common network prefix (RFC 6724 section 5).
            (
                row.address.ip() != dst.ip(),
                row.address.scope_class() != dst.scope_class(),
                row.dad_state == 3,
                row.address.policy().1 != dst.policy().1,
                std::cmp::Reverse(row.matching_bits(&dst)),
            )
        })
        .ok_or(err::ERROR_NOT_FOUND)?;
    Ok((*route, *selected))
}

fn matching_route(
    luid: u64, index: u32, src: Option<Address>, dst: Address,
) -> Result<(Route, Address), u32> {
    if (dst.scope() != 0 && !dst.link_local())
        || src.is_some_and(|a| a.scope() != 0 && !a.link_local())
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let addresses = unicast(dst.family)?;
    let rows = routes(dst.family)?;
    select_route(&rows, &addresses, luid, index, src, dst)
}

pub(super) unsafe fn best_interface(destination: *const u8) -> Result<u32, u32> {
    matching_route(0, 0, None, Address::read(destination)?).map(|(route, _)| route.index)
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
    let (route, address) = matching_route(luid, index, src, dst)?;
    out_route.cast::<Route>().write_unaligned(route);
    out_address.cast::<Address>().write_unaligned(address);
    Ok(())
}

fn mapped_v4(ip: [u8; 4]) -> Address {
    Address::v6(std::net::Ipv4Addr::from(ip).to_ipv6_mapped().octets(), 0)
}

// Longest-prefix policy labels and precedence from RFC 6724 section 2.1.
// The guest has no configurable prefix-policy table. Classify mapped
// addresses as IPv4 for route and scope checks, keeping the public
// SOCKADDR_IN6 exactly as supplied (port, flow, and scope included).
impl Address {
    fn route_address(self) -> Self {
        if self.family == WIN_AF_INET6
            && self
                .ip()
                .starts_with(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff])
        {
            Self::v4(self.ip()[12..].try_into().unwrap())
        } else {
            self
        }
    }

    fn policy(&self) -> (u8, u8) {
        if self.family == WIN_AF_INET {
            return (35, 4);
        }
        let ip = self.ip();
        if ip == std::net::Ipv6Addr::LOCALHOST.octets() {
            (50, 0)
        } else if ip.starts_with(&[0x20, 0x02]) {
            (30, 2)
        } else if ip.starts_with(&[0x20, 0x01, 0, 0]) {
            (5, 5)
        } else if ip[0] & 0xfe == 0xfc {
            (3, 13)
        } else if ip.starts_with(&[0; 12]) {
            (1, 3)
        } else if ip[0] == 0xfe && ip[1] & 0xc0 == 0xc0 {
            (1, 11)
        } else if ip.starts_with(&[0x3f, 0xfe]) {
            (1, 12)
        } else {
            (40, 1)
        }
    }

    fn scope_class(&self) -> u8 {
        let ip = self.ip();
        if self.family == WIN_AF_INET {
            if ip[0] == 127 || ip.starts_with(&[169, 254]) {
                2
            } else {
                14
            }
        } else if ip[0] == 0xff {
            ip[1] & 0x0f
        } else if self.link_local() || ip == std::net::Ipv6Addr::LOCALHOST.octets() {
            2
        } else if ip[0] == 0xfe && ip[1] & 0xc0 == 0xc0 {
            5
        } else {
            14
        }
    }
}

impl Unicast {
    fn matching_bits(&self, dest: &Address) -> u8 {
        self.address.common_bits(dest).min(self.prefix_length)
    }
}

// The routing snapshot determines usability without traffic. Compare the
// properties observable here in the destination-rule order in RFC 6724
// section 6. The guest exposes no Mobile IP or tunnel preference settings.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct DestinationRank {
    matching_scope: bool,
    preferred: bool,
    matching_label: bool,
    precedence: u8,
    smaller_scope: std::cmp::Reverse<u8>,
    matching_bits: u8,
}

struct Candidate {
    index: usize,
    interface: u32,
    destination: Address,
    source: Address,
    rank: Option<DestinationRank>,
}

impl Candidate {
    fn new(index: usize, destination: Address) -> Self {
        Self {
            index,
            interface: 0,
            destination,
            source: Address::v6([0; 16], 0),
            rank: None,
        }
    }
}

fn pair_sources(destinations: &mut [Candidate], routes: &[Route], addresses: &[Unicast]) {
    for candidate in destinations.iter_mut() {
        let dst = candidate.destination.route_address();
        if dst.unspecified() {
            continue;
        }
        let Ok((route, row)) = select_source(routes, addresses, 0, 0, None, dst) else {
            continue;
        };
        candidate.interface = route.index;
        let src = row.address;
        let (precedence, label) = dst.policy();
        candidate.rank = Some(DestinationRank {
            matching_scope: src.scope_class() == dst.scope_class(),
            preferred: row.dad_state != 3, // IpDadStateDeprecated
            matching_label: src.policy().1 == label,
            precedence,
            smaller_scope: std::cmp::Reverse(dst.scope_class()),
            matching_bits: row.matching_bits(&dst),
        });
        candidate.source = if src.family == WIN_AF_INET {
            mapped_v4(src.ip().try_into().unwrap())
        } else {
            src
        };
    }
    // Equal and unreachable candidates retain caller order, duplicates included.
    destinations.sort_unstable_by_key(|record| (std::cmp::Reverse(record.rank), record.index));
}

fn sort_candidates(candidates: &mut [Candidate]) -> Result<(), u32> {
    let Some(first) = candidates.first() else {
        return Ok(());
    };
    let family = first.destination.route_address().family;
    let family = if candidates
        .iter()
        .all(|p| p.destination.route_address().family == family)
    {
        family
    } else {
        WIN_AF_UNSPEC
    };
    pair_sources(candidates, &routes(family)?, &unicast(family)?);
    Ok(())
}

// Winsock's SIO_ADDRESS_LIST_SORT reorders pointers in the caller's list,
// so return the permutation and selected interfaces for scope inference.
pub(super) fn sorted_address_indices(
    destinations: &[([u8; 16], u32)],
) -> Result<Vec<(usize, u32)>, u32> {
    let mut candidates = Vec::new();
    candidates
        .try_reserve_exact(destinations.len())
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    for (index, &(ip, scope)) in destinations.iter().enumerate() {
        candidates.push(Candidate::new(index, Address::v6(ip, scope)));
    }
    sort_candidates(&mut candidates)?;
    let mut result = Vec::new();
    result
        .try_reserve_exact(candidates.len())
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    result.extend(candidates.into_iter().map(|candidate| (candidate.index, candidate.interface)));
    Ok(result)
}

pub(super) unsafe fn sorted_pairs(
    destinations: *const u8,
    count: usize,
    out: *mut *mut u8,
    out_count: *mut u32,
) -> Result<(), u32> {
    // The caller enforces the 500-destination limit, so both arrays and
    // the full return allocation are bounded even on hostile input.
    let mut pairs = Vec::with_capacity(count);
    for i in 0..count {
        let dest = destinations.cast::<Address>().add(i).read_unaligned();
        if dest.family != WIN_AF_INET6 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        pairs.push(Candidate::new(i, dest));
    }
    sort_candidates(&mut pairs)?;

    // One FreeMibTable-owned block: SOCKADDR_IN6_PAIR pointers first,
    // followed by the complete source and destination SOCKADDR_IN6 records.
    type Pair = [*mut Address; 2];
    let bytes = count * (size_of::<Pair>() + 2 * size_of::<Address>());
    let list = libc::calloc(1, bytes.max(1)).cast::<Pair>();
    if list.is_null() {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let records = list.add(count).cast::<Address>();
    for (i, candidate) in pairs.into_iter().enumerate() {
        let first = records.add(2 * i);
        first.write_unaligned(candidate.source);
        first.add(1).write_unaligned(candidate.destination);
        list.add(i).write_unaligned([first, first.add(1)]);
    }
    out.write_unaligned(list.cast());
    out_count.write_unaligned(count as u32);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn anycast_validation_does_not_publish_partial_output() {
        unsafe {
            let mut out = null_mut();
            assert_eq!(GetAnycastIpAddressTable(9, &mut out), ERROR_INVALID_PARAMETER);
            assert_eq!(GetAnycastIpAddressTable(WIN_AF_INET6, null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(GetAnycastIpAddressTable(WIN_AF_INET, &mut out), err::ERROR_NOT_SUPPORTED);
            assert!(out.is_null());
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn anycast_filters_darwin_flags_and_propagates_access_errors() {
        let ip = |id: u8| HostIpv6 {
            addr: [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, id],
            scope_id: 7,
            prefix_len: 64,
            contiguous_mask: true,
        };
        let interfaces = [HostInterface {
            name: "test0".to_owned(),
            index: 7,
            flags: 0,
            mac: [0; 32],
            mac_len: 0,
            if_type: 6,
            mtu: 1500,
            speed: 0,
            counters: [0; 18],
            ipv4: Vec::new(),
            ipv6: vec![ip(1), ip(2), ip(3)],
        }];
        let rows = anycast_rows(&interfaces, |_, addr| match addr.addr[15] {
            1 => Ok(2),
            2 => Err(err::ERROR_NOT_FOUND),
            _ => Ok(0x11),
        }).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].address, Address::v6(ip(3).addr, 7));
        assert_eq!((rows[0].scope_id, rows[0].index, rows[0].luid), (7, 7, make_luid(6, 7)));
        let denied = anycast_rows(&interfaces, |_, _| Err(err::ERROR_ACCESS_DENIED));
        assert_eq!(denied.err(), Some(err::ERROR_ACCESS_DENIED));
    }

    #[test]
    fn neighbour_views_validate_before_snapshot_and_pack_physical_addresses() {
        unsafe {
            assert_eq!(GetIpNetTable(null_mut(), null_mut(), FALSE), ERROR_INVALID_PARAMETER);
            assert_eq!(GetIpNetTable2(WIN_AF_INET, null_mut()), ERROR_INVALID_PARAMETER);
            let mut out = null_mut();
            assert_eq!(GetIpNetTable2(9, &mut out), ERROR_INVALID_PARAMETER);
            assert!(out.is_null());
            assert_eq!(
                AllocateAndGetIpNetTableFromStack(&mut out, FALSE, null_mut(), 0),
                ERROR_INVALID_PARAMETER
            );
            let mut rw = NsiIpNeighbourRw::default();
            rw.phys_addr[..6].copy_from_slice(&[2, 3, 4, 5, 6, 7]);
            let make = |index: u64, ip, state, len| neighbour(
                make_luid(6, index as u32),
                Address::v4(ip),
                rw,
                NsiIpNeighbourDynamic {
                    state,
                    phys_addr_len: len,
                    is_router: 1,
                    is_unreachable: u8::from(state == 0),
                    time: 700,
                    ..Default::default()
                },
            );
            let rows = vec![
                make(7, [192, 0, 2, 9], 0, 33),
                make(7, [192, 0, 2, 1], 6, 16),
                make(3, [198, 51, 100, 7], 5, 6),
            ];
            assert_eq!((rows[0].flags, rows[0].physical_len), (3, 0));
            assert_eq!((rows[1].flags, rows[1].physical_len), (1, 16));
            assert_eq!((rows[2].index, rows[2].time), (3, 700));
            let mut bytes = [0xa5u8; 78];
            let table = bytes.as_mut_ptr().add(1);
            let mut len = [0xa5u8; 6];
            let size = len.as_mut_ptr().add(1).cast::<u32>();
            size.write_unaligned(75);
            assert_eq!(write_legacy_neighbours(table, size, TRUE, rows.clone()), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size.read_unaligned(), 76);
            assert_eq!(bytes, [0xa5; 78]);
            assert_eq!(write_legacy_neighbours(table, size, TRUE, rows), ERROR_SUCCESS);
            let word = |off: usize| table.add(off).cast::<u32>().read_unaligned();
            assert_eq!((word(0), word(4), word(8), word(24)), (3, 3, 6, 3));
            assert_eq!(&bytes[13..21], &[2, 3, 4, 5, 6, 7, 0, 0]);
            assert_eq!((word(28), word(32), word(48)), (7, 0, 4));
            assert_eq!(word(44).to_ne_bytes(), [192, 0, 2, 1]);
            assert_eq!((word(52), word(56), word(72)), (7, 0, 2));
            assert_eq!(word(68).to_ne_bytes(), [192, 0, 2, 9]);
            assert_eq!(write_legacy_neighbours(table, size, FALSE, Vec::new()), ERROR_NO_DATA);
            assert_eq!(word(0), 0);
            assert_eq!((bytes[0], bytes[77], len[0], len[5]), (0xa5, 0xa5, 0xa5, 0xa5));
        }
    }

    #[test]
    fn pairs_use_routes_preserve_ties_and_return_unspecified_for_unreachable() {
        let source = [192, 0, 2, 42];
        let mut first = mapped_v4([192, 0, 2, 10]);
        first.port = 53u16.to_be();
        let second = mapped_v4([192, 0, 2, 9]);
        let absent = mapped_v4([198, 51, 100, 7]);
        let mut pairs = [Candidate::new(0, absent), Candidate::new(1, first), Candidate::new(2, second)];
        let route = Route {
            index: 7,
            prefix: Address::v4([192, 0, 2, 0]),
            prefix_length: 24,
            ..Default::default()
        };
        let row = Unicast { address: Address::v4(source), index: 7, ..Default::default() };
        pair_sources(&mut pairs, &[route], &[row]);
        assert_eq!((pairs[0].source, pairs[0].destination), (mapped_v4(source), first));
        assert_eq!((pairs[1].source, pairs[1].destination), (mapped_v4(source), second));
        assert_eq!((pairs[2].source, pairs[2].destination), (Address::v6([0; 16], 0), absent));
    }

    #[test]
    fn address_pairs_order_native_and_mapped_routes_by_state_policy_scope_and_prefix() {
        let v6 = |text: &str, scope| {
            Address::v6(text.parse::<std::net::Ipv6Addr>().unwrap().octets(), scope)
        };
        let route = |index, prefix, prefix_length| Route {
            index,
            prefix,
            prefix_length,
            ..Default::default()
        };
        let row = |index, address, prefix_length| Unicast {
            index,
            address,
            prefix_length,
            dad_state: 4,
            ..Default::default()
        };
        let v4 = mapped_v4([192, 0, 2, 3]);
        let near = v6("2001:db8:4::1", 0);
        let far = v6("2001:db8:6::1", 0);
        let local = v6("fe80::5", 7);
        let off_scope = v6("fe80::5", 8);
        let ula = v6("fd01::11", 0);
        let deprecated = v6("2001:db8:9::1", 0);
        let destinations = [off_scope, ula, far, v4, near, local, deprecated, near];
        let routes = [
            route(7, v6("fe80::", 0), 64),
            route(7, v6("2001:db8::", 0), 32),
            route(7, Address::v4([192, 0, 2, 0]), 24),
            route(7, v6("fd01::", 0), 64),
            route(8, v6("2001:db8:9::", 0), 64),
        ];
        let addresses = [
            row(7, v6("fe80::2", 7), 64),
            row(7, v6("2001:db8:4::42", 0), 64),
            row(7, Address::v4([192, 0, 2, 17]), 24),
            row(7, v6("fd01::12", 0), 64),
            Unicast {
                dad_state: 3,
                ..row(8, v6("2001:db8:9::2", 0), 64)
            },
        ];
        let mut pairs = std::array::from_fn::<_, 8, _>(|i| Candidate::new(i, destinations[i]));
        pair_sources(&mut pairs, &routes, &addresses);
        assert_eq!(pairs.each_ref().map(|p| p.index), [5, 4, 7, 2, 3, 1, 6, 0]);
        assert_eq!(pairs[0].source, addresses[0].address);
        assert_eq!(pairs[1].source, addresses[1].address);
        assert_eq!(pairs[4].source, mapped_v4([192, 0, 2, 17]));
        assert_eq!(pairs[5].source, addresses[3].address);
        assert!(pairs[7].source.unspecified());
    }

    #[test]
    fn scope_inference_rejects_ambiguous_links_and_generic_default_routes() {
        let v6 = |text: &str, scope| {
            Address::v6(text.parse::<std::net::Ipv6Addr>().unwrap().octets(), scope)
        };
        for (network, src, dst) in [
            ("fe80::", "fe80::aa", "fe80::33"),
            ("fec0::", "fec0::aa", "fec0::33"),
        ] {
            let routes = [8, 9].map(|index| Route {
                index,
                prefix: v6(network, 0),
                prefix_length: 64,
                ..Default::default()
            });
            let addresses = [8, 9].map(|index| Unicast {
                index,
                address: v6(src, index),
                prefix_length: 64,
                ..Default::default()
            });
            let resolve = |rows: &[Route], scope| {
                let mut pairs = [Candidate::new(0, v6(dst, scope))];
                pair_sources(&mut pairs, rows, &addresses);
                pairs[0].interface
            };
            assert_eq!(resolve(&routes[..1], 0), 8);
            assert_eq!(resolve(&routes, 0), 0);
            assert_eq!(resolve(&routes, 9), 9);
            assert_eq!(resolve(&routes, 10), 0);
            let fallback = Route { prefix: v6("::", 0), prefix_length: 0, ..routes[0] };
            assert_eq!(resolve(&[fallback], 0), 0);
        }
    }

    #[test]
    fn sort_indices_and_guest_pairs_agree_on_loopback_and_preserve_ports() {
        let loopback6 = std::net::Ipv6Addr::LOCALHOST.octets();
        let loopback4 = std::net::Ipv4Addr::LOCALHOST.to_ipv6_mapped().octets();
        let items = [(loopback4, 0), ([0; 16], 0), (loopback6, 0), (loopback6, 0)];
        let order = super::super::sorted_address_indices(&items).unwrap();
        assert_eq!(order.iter().map(|item| item.0).collect::<Vec<_>>(), [2, 3, 0, 1]);
        assert!(order[..3].iter().all(|item| item.1 != 0));
        assert_eq!(order[3].1, 0);
        assert!(super::super::sorted_address_indices(&[])
            .unwrap()
            .is_empty());
        let mut input = items.map(|(ip, scope)| Address::v6(ip, scope));
        for (i, record) in input.iter_mut().enumerate() {
            record.port = (12000 + i as u16).to_be();
            record.body[..4].copy_from_slice(&(100 + i as u32).to_be_bytes());
        }
        unsafe {
            let mut results = null_mut();
            let mut count = 0;
            assert_eq!(
                CreateSortedAddressPairs(
                    null(),
                    0,
                    input.as_ptr().cast(),
                    4,
                    0,
                    &mut results,
                    &mut count
                ),
                ERROR_SUCCESS,
            );
            assert_eq!(count, 4);
            for (slot, (original, _)) in order.into_iter().enumerate() {
                let [source, destination] = results
                    .cast::<[*mut Address; 2]>()
                    .add(slot)
                    .read_unaligned();
                assert_eq!(destination.read_unaligned(), input[original]);
                assert_eq!(source.read_unaligned(), Address::v6(items[original].0, 0));
            }
            FreeMibTable(results.cast());
            let mut output = null_mut();
            assert_eq!(
                CreateSortedAddressPairs(
                    null(),
                    0,
                    input.as_ptr().cast(),
                    0,
                    0,
                    &mut output,
                    &mut count
                ),
                ERROR_SUCCESS,
            );
            assert_eq!(count, 0);
            FreeMibTable(output.cast());
        }
    }

    #[test]
    fn create_pairs_validates_before_publishing_and_owns_destination_copies() {
        unsafe {
            let mut data = [0xa5u8; 58];
            let dest = data.as_mut_ptr().add(1);
            let mut slot = [0xa5u8; 10];
            let mut len = [0xa5u8; 6];
            let out = slot.as_mut_ptr().add(1).cast::<*mut u8>();
            let count = len.as_mut_ptr().add(1).cast::<u32>();
            for (sources, n, dst, num, flags) in [
                (null(), 0, null(), 1, 0),
                (null(), 0, dest.cast_const(), 501, 0),
                (null(), 0, dest.cast_const(), 1, 1),
                (null(), 1, dest.cast_const(), 1, 0),
                (dest.cast_const(), 0, dest.cast_const(), 1, 0),
            ] {
                assert_eq!(
                    CreateSortedAddressPairs(sources, n, dst, num, flags, out, count),
                    ERROR_INVALID_PARAMETER
                );
            }
            dest.cast::<Address>().write_unaligned(Address::v4([127, 0, 0, 1]));
            assert_eq!(
                CreateSortedAddressPairs(null(), 0, dest, 1, 0, out, count),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!((slot, len), ([0xa5; 10], [0xa5; 6]));

            let loopback = mapped_v4([127, 0, 0, 1]);
            let mut second = loopback;
            second.port = 80u16.to_be();
            second.body[..4].copy_from_slice(&123u32.to_be_bytes());
            dest.cast::<Address>().write_unaligned(loopback);
            dest.add(28).cast::<Address>().write_unaligned(second);
            assert_eq!(CreateSortedAddressPairs(null(), 0, dest, 2, 0, out, count), ERROR_SUCCESS);
            assert_eq!(count.read_unaligned(), 2);
            dest.write_bytes(0, 56);
            let list = out.read_unaligned();
            for (i, expected) in [loopback, second].into_iter().enumerate() {
                let [src, dst] = list.cast::<[*mut Address; 2]>().add(i).read_unaligned();
                assert_eq!(src.read_unaligned(), loopback);
                assert_eq!(dst.read_unaligned(), expected);
            }
            FreeMibTable(list.cast());
            assert_eq!((slot[0], slot[9], len[0], len[5]), (0xa5, 0xa5, 0xa5, 0xa5));
        }
    }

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
