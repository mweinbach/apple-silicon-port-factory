//! Process-local IP Helper administration. Win64 layouts are from Wine
//! 12.0-rc2 include/{iphlpapi,ipmib,ipexport,ifdef}.h and the contracts
//! in Microsoft Learn for AddIPAddress, SetIfEntry and SetIpStatistics.
//!
//! Guest changes feed the NSI and IP Helper snapshots. The host's interfaces,
//! DHCP leases and router are never modified. The effective guest token must
//! grant administrative access before we change privileged settings.

use super::*;
use crate::misc::mswsock::storage::{read, readable, writable};
use crate::misc::nsi::change137;
use crate::misc::nsi::interfaces::{HostIpv4, HostIpv6};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{LazyLock, Mutex};

const ERROR_DEV_NOT_EXIST: u32 = 55;
const ERROR_DUP_DOMAINNAME: u32 = 1221;
const ERROR_GEN_FAILURE: u32 = 31;
const ERROR_OBJECT_ALREADY_EXISTS: u32 = 5010;

static DEFAULT_TTL: AtomicU8 = AtomicU8::new(0);
static DEFAULT_TTL_V6: AtomicU8 = AtomicU8::new(0);
static GUEST_V4_EPOCH: AtomicU64 = AtomicU64::new(0);

pub(super) fn guest_v4_epoch() -> u64 {
    GUEST_V4_EPOCH.load(Ordering::SeqCst)
}

fn bump_guest_v4_epoch() -> u64 {
    GUEST_V4_EPOCH.fetch_add(1, Ordering::SeqCst).wrapping_add(1)
}

thread_local! {
    static NESTED_PRODUCER_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// RAII safeguard for composite/nested producers (e.g., `netio` mutating
/// `admin`/`tables` before publishing metadata, or `SetAdapterIpAddress`
/// committing both address and gateway updates). While active on the current
/// thread, inner mutation helpers suppress premature NSI callbacks so the
/// outer producer emits once after all state, metadata, and outputs are
/// published and all internal locks are released.
pub(super) struct NestedProducerGuard {
    prev: usize,
}

impl NestedProducerGuard {
    pub(super) fn enter() -> Self {
        let prev = NESTED_PRODUCER_DEPTH.with(|d| {
            let cur = d.get();
            d.set(cur.saturating_add(1));
            cur
        });
        Self { prev }
    }
}

impl Drop for NestedProducerGuard {
    fn drop(&mut self) {
        NESTED_PRODUCER_DEPTH.with(|d| d.set(self.prev));
    }
}

pub(super) fn notifications_suppressed() -> bool {
    NESTED_PRODUCER_DEPTH.with(|d| d.get() > 0)
}

pub(in crate::misc) fn ipv4_default_ttl() -> Option<u8> {
    let value = DEFAULT_TTL.load(Ordering::Acquire);
    (value != 0).then_some(value)
}

pub(super) fn ipv6_default_ttl() -> Option<u8> {
    let value = DEFAULT_TTL_V6.load(Ordering::Acquire);
    (value != 0).then_some(value)
}

pub(in crate::misc) fn set_ipv4_default_ttl_local(ttl: u8) {
    DEFAULT_TTL.store(ttl, Ordering::Release);
    if ttl != 0 && !notifications_suppressed() {
        change137::notify_ip_compartment(
            false,
            1,
            u32::from(ttl),
            change137::NSI_PARAMETER_NOTIFICATION,
        );
    }
}

fn set_ipv6_default_ttl_local(ttl: u8) {
    DEFAULT_TTL_V6.store(ttl, Ordering::Release);
    if ttl != 0 && !notifications_suppressed() {
        change137::notify_ip_compartment(
            true,
            1,
            u32::from(ttl),
            change137::NSI_PARAMETER_NOTIFICATION,
        );
    }
}

/// S-1-5-32-544, shared with Winsock provider configuration.
pub(in crate::misc) fn can_write() -> bool {
    let administrators = [1u8, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];
    let mut member = FALSE;
    unsafe {
        crate::advapi32::CheckTokenMembership(
            std::ptr::null_mut(),
            administrators.as_ptr().cast(),
            &mut member,
        ) != FALSE
            && member != FALSE
    }
}

pub(super) fn mask_length(mask: u32) -> Result<u8, u32> {
    let mask = u32::from_be(mask);
    let len = mask.leading_ones();
    if len + mask.trailing_zeros() != 32 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(len as u8)
}

pub(in crate::misc) fn interface(index: u32) -> Result<HostInterface, u32> {
    if index == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    find_interface(|iface| iface.index == index, err::ERROR_FILE_NOT_FOUND)
}

#[derive(Default)]
struct Settings {
    last_id: u32,
    addresses: BTreeMap<u32, (u64, HostIpv4)>,
    unicast_v4: BTreeMap<(u64, [u8; 4]), HostIpv4>,
    unicast_v6: BTreeMap<(u64, [u8; 16]), HostIpv6>,
    static_ipv4: BTreeMap<u64, HostIpv4>,
    status: BTreeMap<u64, bool>,
}

impl Settings {
    fn add(&mut self, luid: u64, ip: HostIpv4) -> Result<u32, u32> {
        if self
            .addresses
            .values()
            .any(|(_, address)| address.addr == ip.addr)
        {
            return Err(ERROR_DUP_DOMAINNAME);
        }
        if self.addresses.len() >= u32::MAX as usize {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        loop {
            self.last_id = self.last_id.wrapping_add(1).max(1);
            if !self.addresses.contains_key(&self.last_id) {
                break;
            }
        }
        self.addresses.insert(self.last_id, (luid, ip));
        Ok(self.last_id)
    }

    fn apply(&self, interfaces: &mut [HostInterface]) {
        if self.addresses.is_empty()
            && self.unicast_v4.is_empty()
            && self.unicast_v6.is_empty()
            && self.static_ipv4.is_empty()
            && self.status.is_empty()
        {
            return;
        }
        for interface in interfaces {
            let luid = interface.luid();
            if let Some(&up) = self.status.get(&luid) {
                if up {
                    interface.flags |= libc::IFF_UP as u32;
                } else {
                    interface.flags &= !(libc::IFF_UP as u32);
                }
            }
            if let Some(ip) = self.static_ipv4.get(&luid) {
                if !interface.ipv4.iter().any(|a| a.addr == ip.addr) {
                    interface.ipv4.insert(0, ip.clone());
                }
            }
            for (owner, ip) in self.addresses.values() {
                if *owner == luid && !interface.ipv4.iter().any(|a| a.addr == ip.addr) {
                    interface.ipv4.push(ip.clone());
                }
            }
            for (&(owner, _), ip) in &self.unicast_v4 {
                if owner == luid && !interface.ipv4.iter().any(|a| a.addr == ip.addr) {
                    interface.ipv4.push(ip.clone());
                }
            }
            for (&(owner, _), ip) in &self.unicast_v6 {
                if owner == luid && !interface.ipv6.iter().any(|a| a.addr == ip.addr) {
                    interface.ipv6.push(ip.clone());
                }
            }
        }
    }
}

static SETTINGS: LazyLock<Mutex<Settings>> = LazyLock::new(|| Mutex::new(Settings::default()));

pub(in crate::misc) fn apply_interfaces(interfaces: &mut [HostInterface]) {
    SETTINGS.lock().unwrap().apply(interfaces);
}

pub(in crate::misc) fn set_interface_status_local(luid: u64, up: bool) {
    {
        SETTINGS.lock().unwrap().status.insert(luid, up);
    }
    if !notifications_suppressed() {
        change137::notify_ndis_interface(
            luid,
            if up { 1 } else { 2 },
            change137::NSI_PARAMETER_NOTIFICATION,
        );
    }
}

fn set_adapter_static_ipv4_raw(
    luid: u64,
    ip: Option<HostIpv4>,
) -> ([Option<([u8; 4], u32)>; 2], Option<u64>) {
    let mut settings = SETTINGS.lock().unwrap();
    match ip {
        Some(next) => {
            let addr = next.addr;
            let events = match settings.static_ipv4.insert(luid, next) {
                Some(prev) if prev.addr == addr => [
                    Some((addr, change137::NSI_PARAMETER_NOTIFICATION)),
                    None,
                ],
                Some(prev) => [
                    Some((prev.addr, change137::NSI_DELETE_INSTANCE)),
                    Some((addr, change137::NSI_ADD_INSTANCE)),
                ],
                None => [Some((addr, change137::NSI_ADD_INSTANCE)), None],
            };
            (events, Some(bump_guest_v4_epoch()))
        }
        None => match settings.static_ipv4.remove(&luid) {
            Some(prev) => (
                [Some((prev.addr, change137::NSI_DELETE_INSTANCE)), None],
                Some(bump_guest_v4_epoch()),
            ),
            None => ([None, None], None),
        },
    }
}

fn emit_ipv4_unicast_events(luid: u64, events: [Option<([u8; 4], u32)>; 2]) {
    if notifications_suppressed() {
        return;
    }
    for (addr, notification) in events.into_iter().flatten() {
        change137::notify_ipv4_unicast(luid, addr, notification);
    }
}

pub(super) fn create_guest_unicast_v4(luid: u64, ip: HostIpv4) -> u32 {
    let addr = ip.addr;
    let (status, epoch) = {
        let mut settings = SETTINGS.lock().unwrap();
        let key = (luid, addr);
        if settings.unicast_v4.contains_key(&key) {
            (ERROR_OBJECT_ALREADY_EXISTS, None)
        } else {
            settings.unicast_v4.insert(key, ip.clone());
            (ERROR_SUCCESS, Some(bump_guest_v4_epoch()))
        }
    };
    if let Some(epoch) = epoch {
        super::proxy655::reconcile_guest_ipv4_added(luid, &ip, epoch);
    }
    if status == ERROR_SUCCESS && !notifications_suppressed() {
        change137::notify_ipv4_unicast(luid, addr, change137::NSI_ADD_INSTANCE);
    }
    status
}

pub(super) fn update_guest_unicast_v4(luid: u64, ip: HostIpv4) {
    let addr = ip.addr;
    let epoch = {
        let mut settings = SETTINGS.lock().unwrap();
        if let Some(existing) = settings.unicast_v4.get_mut(&(luid, addr)) {
            *existing = ip.clone();
            Some(bump_guest_v4_epoch())
        } else {
            None
        }
    };
    if let Some(epoch) = epoch {
        super::proxy655::reconcile_guest_ipv4_added(luid, &ip, epoch);
        if !notifications_suppressed() {
            change137::notify_ipv4_unicast(luid, addr, change137::NSI_PARAMETER_NOTIFICATION);
        }
    }
}

pub(super) fn delete_guest_unicast_v4(luid: u64, addr: [u8; 4]) -> u32 {
    let removed = {
        let mut settings = SETTINGS.lock().unwrap();
        if settings.unicast_v4.remove(&(luid, addr)).is_some() {
            bump_guest_v4_epoch();
            true
        } else {
            false
        }
    };
    if removed {
        super::proxy655::reconcile_after_guest_ipv4_remove(luid);
        if !notifications_suppressed() {
            change137::notify_ipv4_unicast(luid, addr, change137::NSI_DELETE_INSTANCE);
        }
        ERROR_SUCCESS
    } else {
        err::ERROR_NOT_FOUND
    }
}

pub(super) fn create_guest_unicast_v6(luid: u64, ip: HostIpv6) -> u32 {
    let addr = ip.addr;
    let status = {
        let mut settings = SETTINGS.lock().unwrap();
        let key = (luid, addr);
        if settings.unicast_v6.contains_key(&key) {
            ERROR_OBJECT_ALREADY_EXISTS
        } else {
            settings.unicast_v6.insert(key, ip);
            ERROR_SUCCESS
        }
    };
    if status == ERROR_SUCCESS && !notifications_suppressed() {
        change137::notify_ipv6_unicast(luid, addr, change137::NSI_ADD_INSTANCE);
    }
    status
}

pub(super) fn update_guest_unicast_v6(luid: u64, ip: HostIpv6) {
    let addr = ip.addr;
    let updated = {
        let mut settings = SETTINGS.lock().unwrap();
        if let Some(existing) = settings.unicast_v6.get_mut(&(luid, addr)) {
            *existing = ip;
            true
        } else {
            false
        }
    };
    if updated && !notifications_suppressed() {
        change137::notify_ipv6_unicast(luid, addr, change137::NSI_PARAMETER_NOTIFICATION);
    }
}

pub(super) fn delete_guest_unicast_v6(luid: u64, addr: [u8; 16]) -> u32 {
    let removed = {
        SETTINGS
            .lock()
            .unwrap()
            .unicast_v6
            .remove(&(luid, addr))
            .is_some()
    };
    if removed {
        if !notifications_suppressed() {
            change137::notify_ipv6_unicast(luid, addr, change137::NSI_DELETE_INSTANCE);
        }
        ERROR_SUCCESS
    } else {
        err::ERROR_NOT_FOUND
    }
}

pub(super) fn address_type(index: u32, address: [u8; 4]) -> u16 {
    let secondary = SETTINGS
        .lock()
        .unwrap()
        .addresses
        .values()
        .any(|(luid, ip)| ((luid >> 24) & 0xff_ffff) as u32 == index && ip.addr == address);
    if secondary {
        0x80
    } else {
        1
    } // MIB_IPADDR_TRANSIENT / MIB_IPADDR_PRIMARY
}

pub unsafe extern "win64" fn AddIPAddress(
    address: u32,
    mask: u32,
    index: u32,
    context: *mut u32,
    instance: *mut u32,
) -> u32 {
    if writable(context, 1).is_err() || writable(instance, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(prefix_len) = mask_length(mask) else {
        return ERROR_INVALID_PARAMETER;
    };
    let addr = address.to_ne_bytes();
    if addr[0] == 0 || addr[0] >= 224 || (prefix_len <= 30 && address | mask == u32::MAX) {
        return ERROR_GEN_FAILURE;
    }
    let interfaces = match try_enumerate_host_interfaces() {
        Ok(rows) => rows,
        Err(code) => return code,
    };
    let Some(iface) = interfaces.iter().find(|i| i.index == index) else {
        return ERROR_DEV_NOT_EXIST;
    };
    if iface.is_loopback() != (addr[0] == 127) {
        return ERROR_INVALID_PARAMETER;
    }
    if interfaces
        .iter()
        .any(|i| i.ipv4.iter().any(|a| a.addr == addr))
    {
        return ERROR_DUP_DOMAINNAME;
    }
    if !can_write() {
        return err::ERROR_INVALID_HANDLE;
    }
    let ip = HostIpv4 {
        addr,
        mask: mask.to_ne_bytes(),
        prefix_len,
    };
    let luid = iface.luid();
    let (id, epoch) = {
        let mut settings = SETTINGS.lock().unwrap();
        match settings.add(luid, ip.clone()) {
            Ok(id) => (id, bump_guest_v4_epoch()),
            Err(code) => return code,
        }
    };
    super::proxy655::reconcile_guest_ipv4_added(luid, &ip, epoch);
    context.write_unaligned(id);
    instance.write_unaligned(0); // reserved on modern Windows
    if !notifications_suppressed() {
        change137::notify_ipv4_unicast(luid, addr, change137::NSI_ADD_INSTANCE);
    }
    ERROR_SUCCESS
}

pub extern "win64" fn DeleteIPAddress(context: u32) -> u32 {
    if context == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if !can_write() {
        return err::ERROR_ACCESS_DENIED;
    }
    let removed = {
        let mut settings = SETTINGS.lock().unwrap();
        let removed = settings.addresses.remove(&context);
        if removed.is_some() {
            bump_guest_v4_epoch();
        }
        removed
    };
    let Some((luid, ip)) = removed else {
        return ERROR_INVALID_PARAMETER;
    };
    super::proxy655::reconcile_after_guest_ipv4_remove(luid);
    if !notifications_suppressed() {
        change137::notify_ipv4_unicast(luid, ip.addr, change137::NSI_DELETE_INSTANCE);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SetIfEntry(row: *const u8) -> u32 {
    // Only dwIndex and dwAdminStatus are input. Do not read the tail.
    if readable(row, 0x220).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let index = row.add(0x200).cast::<u32>().read_unaligned();
    let status = row.add(0x21c).cast::<u32>().read_unaligned();
    if !matches!(status, 1 | 2) {
        return ERROR_INVALID_PARAMETER;
    }
    let iface = match interface(index) {
        Ok(i) => i,
        Err(code) => return code,
    };
    if iface.is_loopback() {
        return err::ERROR_NOT_SUPPORTED;
    }
    if !can_write() {
        return err::ERROR_ACCESS_DENIED;
    }
    set_interface_status_local(iface.luid(), status == 1);
    ERROR_SUCCESS
}

// lib32/iphlpapi.def (@4): single PMIB_IFROW internal entry point.
pub unsafe extern "win64" fn InternalSetIfEntry(row: *const u8) -> u32 {
    SetIfEntry(row)
}

pub extern "win64" fn SetCurrentThreadCompartmentId(id: u32) -> u32 {
    // The guest has only the primary compartment. UNSPECIFIED removes any
    // override and therefore selects the primary compartment too.
    if id == 0 || id == GetCurrentThreadCompartmentId() {
        ERROR_SUCCESS
    } else {
        err::ERROR_NOT_FOUND
    }
}

pub extern "win64" fn SetIpTTL(ttl: u32) -> u32 {
    if !(1..=255).contains(&ttl) {
        return ERROR_INVALID_PARAMETER;
    }
    if !can_write() {
        return err::ERROR_ACCESS_DENIED;
    }
    set_ipv4_default_ttl_local(ttl as u8);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SetIpStatistics(stats: *const u8) -> u32 {
    SetIpStatisticsEx(stats, WIN_AF_INET as u32)
}

// Windows SDK iphlpapi.h / lib32/iphlpapi.def: SetIpStatisticsEx@8.
pub unsafe extern "win64" fn SetIpStatisticsEx(stats: *const u8, family: u32) -> u32 {
    if family != WIN_AF_INET as u32 && family != WIN_AF_INET6 as u32 {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok([forwarding, ttl]) = read(stats.cast::<[u32; 2]>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !matches!(forwarding, 1 | 2 | u32::MAX) || !matches!(ttl, 1..=255 | u32::MAX) {
        return ERROR_INVALID_PARAMETER;
    }
    if !can_write() {
        return err::ERROR_ACCESS_DENIED;
    }
    if forwarding == 1 {
        // No router backend. Do not partially update TTL on failure.
        return err::ERROR_NOT_SUPPORTED;
    }
    if ttl != u32::MAX {
        if family == WIN_AF_INET as u32 {
            set_ipv4_default_ttl_local(ttl as u8);
        } else {
            set_ipv6_default_ttl_local(ttl as u8);
        }
    }
    ERROR_SUCCESS
}

// lib32/iphlpapi.def (@4): single PMIB_IPSTATS internal entry point.
pub unsafe extern "win64" fn InternalSetIpStats(stats: *const u8) -> u32 {
    SetIpStatistics(stats)
}

fn parse_adapter_guid_ansi(text: &str) -> Option<GUID> {
    if let Some(id) = parse_interface_guid(text) {
        return Some(id);
    }
    if text.len() == 36 && text.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit()) {
        let bytes = super::super::ole32::parse_guid_str(text)?;
        return Some(crate::com::Guid::from_bytes(bytes).to_win_guid());
    }
    None
}

// lib32/iphlpapi.def: SetAdapterIpAddress@20 (ANSI adapter GUID string, DHCP flag,
// network-order IPv4 address, subnet mask, optional default gateway).
// Updates only guest-local NSI/IP Helper state without touching host NICs or DHCP.
pub unsafe extern "win64" fn SetAdapterIpAddress(
    adapter_guid: *const u8,
    dhcp: u32,
    address: u32,
    mask: u32,
    gateway: u32,
) -> u32 {
    if adapter_guid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(raw) = read_terminated_bytes::<1>(adapter_guid as usize, 128) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(text) = std::str::from_utf8(&raw) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Some(id) = parse_adapter_guid_ansi(text) else {
        return ERROR_INVALID_PARAMETER;
    };
    let interfaces = match try_enumerate_host_interfaces() {
        Ok(rows) => rows,
        Err(code) => return code,
    };
    let Some(iface) = interfaces.iter().find(|i| i.guid() == id) else {
        return ERROR_DEV_NOT_EXIST;
    };
    let luid = iface.luid();
    let (unicast_events, route_events) = if dhcp == 0 {
        let Ok(prefix_len) = mask_length(mask) else {
            return ERROR_INVALID_PARAMETER;
        };
        let addr = address.to_ne_bytes();
        if addr[0] == 0
            || addr[0] >= 224
            || iface.is_loopback() != (addr[0] == 127)
            || (prefix_len <= 30 && address | mask == u32::MAX)
        {
            return ERROR_INVALID_PARAMETER;
        }
        let gw_bytes = gateway.to_ne_bytes();
        if gateway != 0 && (gw_bytes[0] == 0 || gw_bytes[0] >= 224) {
            return ERROR_INVALID_PARAMETER;
        }
        if !can_write() {
            return err::ERROR_ACCESS_DENIED;
        }
        let ip = HostIpv4 {
            addr,
            mask: mask.to_ne_bytes(),
            prefix_len,
        };
        let gw_route = (gateway != 0).then_some(crate::misc::nsi::routes::HostRoute {
            prefix: [0; 4],
            prefix_len: 0,
            next_hop: gw_bytes,
            if_index: iface.index,
            luid,
            is_gateway: true,
            is_loopback: iface.is_loopback(),
            metric: 0,
        });
        let _nested = NestedProducerGuard::enter();
        let (u, epoch) = set_adapter_static_ipv4_raw(luid, Some(ip.clone()));
        if let Some(epoch) = epoch {
            super::proxy655::reconcile_guest_ipv4_added(luid, &ip, epoch);
        }
        let r = tables::set_adapter_gateway_route_raw(luid, gw_route);
        (u, r)
    } else {
        if !can_write() {
            return err::ERROR_ACCESS_DENIED;
        }
        let _nested = NestedProducerGuard::enter();
        let (u, epoch) = set_adapter_static_ipv4_raw(luid, None);
        if epoch.is_some() {
            super::proxy655::reconcile_after_guest_ipv4_remove(luid);
        }
        let r = tables::set_adapter_gateway_route_raw(luid, None);
        (u, r)
    };
    emit_ipv4_unicast_events(luid, unicast_events);
    tables::emit_ipv4_route_events(route_events);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetUniDirectionalAdapterInfo(info: *mut u32, length: *mut u32) -> u32 {
    if writable(length, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    // The guest exposes no receive-only adapters. The variable-length
    // address array is therefore empty, leaving just NumAdapters.
    let cap = length.read_unaligned();
    if info.is_null() || cap < 4 {
        length.write_unaligned(4);
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if writable(info, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    info.write_unaligned(0);
    length.write_unaligned(4);
    ERROR_SUCCESS
}

unsafe fn lease(adapter: *const u8, renew: bool) -> u32 {
    // Only Name, not Index, identifies the lease in IP_ADAPTER_INDEX_MAP.
    if readable(adapter, 260).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut index = 0;
    let status = GetAdapterIndex(adapter.add(4).cast(), &mut index);
    if status != ERROR_SUCCESS {
        return status;
    }
    let operation = if renew {
        crate::misc::dhcpcsvc::DhcpRenewIpAddressLease
    } else {
        crate::misc::dhcpcsvc::DhcpReleaseIpAddressLease
    };
    let null = std::ptr::null_mut();
    operation(index, null, null, null)
}

pub unsafe extern "win64" fn IpRenewAddress(adapter: *const u8) -> u32 {
    lease(adapter, true)
}

pub unsafe extern "win64" fn IpReleaseAddress(adapter: *const u8) -> u32 {
    lease(adapter, false)
}

pub unsafe extern "win64" fn EnableRouter(_reserved: *mut HANDLE, overlapped: *mut u8) -> u32 {
    if writable(overlapped, 32).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    // Nothing is queued: never advertise ERROR_IO_PENDING without a worker.
    log::warn!("EnableRouter requires IPv4 packet forwarding unavailable to this guest");
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn UnenableRouter(overlapped: *mut u8, count: *mut u32) -> u32 {
    // No EnableRouter reference can exist for a process without a router.
    if writable(overlapped, 32).is_err() || (!count.is_null() && writable(count, 1).is_err()) {
        return ERROR_INVALID_PARAMETER;
    }
    err::ERROR_NOT_SUPPORTED
}

fn validate_proxy_arp_input(address: u32, mask: u32) -> bool {
    let first = address.to_ne_bytes()[0];
    if first == 127 || address == 0 || first >= 224 || (address & mask) != address {
        return false;
    }
    let class_mask = if first < 128 {
        u32::from_ne_bytes([255, 0, 0, 0])
    } else if first < 192 {
        u32::from_ne_bytes([255, 255, 0, 0])
    } else {
        u32::from_ne_bytes([255, 255, 255, 0])
    };
    address != (address | !class_mask)
}

pub extern "win64" fn CreateProxyArpEntry(address: u32, mask: u32, index: u32) -> u32 {
    if !validate_proxy_arp_input(address, mask) {
        return ERROR_INVALID_PARAMETER;
    }
    super::proxy655::SetProxyArpEntryToStack(address, mask, index, TRUE, FALSE)
}

pub extern "win64" fn DeleteProxyArpEntry(address: u32, mask: u32, index: u32) -> u32 {
    if !validate_proxy_arp_input(address, mask) {
        return ERROR_INVALID_PARAMETER;
    }
    super::proxy655::SetProxyArpEntryToStack(address, mask, index, FALSE, FALSE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn interface_settings_use_the_full_luid_and_reject_duplicates() {
        let interface = HostInterface {
            index: 1,
            if_type: IF_TYPE_ETHERNET_CSMACD,
            flags: libc::IFF_UP as u32,
            ..Default::default()
        };
        let other = HostInterface {
            if_type: IF_TYPE_PPP,
            ..interface.clone()
        };
        let ip = HostIpv4 {
            addr: [192, 0, 2, 7],
            mask: [255, 255, 255, 0],
            prefix_len: 24,
        };
        let mut state = Settings::default();
        let context = state.add(interface.luid(), ip.clone()).unwrap();
        assert_eq!(
            state.add(interface.luid(), ip.clone()),
            Err(ERROR_DUP_DOMAINNAME)
        );
        state.status.insert(interface.luid(), false);
        let mut snapshot = [interface.clone(), other];
        state.apply(&mut snapshot);
        assert!(!snapshot[0].is_up() && snapshot[1].is_up());
        assert_eq!(snapshot[0].ipv4[0].addr, ip.addr);
        assert!(snapshot[1].ipv4.is_empty());
        assert!(state.addresses.remove(&context).is_some());
        let mut fresh = [interface];
        state.apply(&mut fresh);
        assert!(fresh[0].ipv4.is_empty());
    }

    #[test]
    fn unidirectional_adapter_header_and_validation_do_not_clobber_sentinels() {
        unsafe {
            let mut slots = [0xa5u8; 10];
            let count = slots.as_mut_ptr().add(1).cast::<u32>();
            let size = count.add(1);
            size.write_unaligned(3);
            assert_eq!(
                GetUniDirectionalAdapterInfo(count, size),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(size.read_unaligned(), 4);
            assert_eq!(count.read_unaligned(), 0xa5a5a5a5);
            assert_eq!(GetUniDirectionalAdapterInfo(count, size), 0);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!((slots[0], slots[9]), (0xa5, 0xa5));
            let before = slots;
            assert_eq!(
                GetUniDirectionalAdapterInfo(count, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                AddIPAddress(0, 0, 1, count, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                AddIPAddress(1, 0xff00ff00, 1, count, size),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                AddIPAddress(0xff_ff_ff_ff, 0, 1, count, size),
                ERROR_GEN_FAILURE
            );
            assert_eq!(DeleteIPAddress(0), ERROR_INVALID_PARAMETER);
            assert_eq!(
                CreateProxyArpEntry(1, 0xf0f0f0f0, 1),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(DeleteProxyArpEntry(0, 0, 1), ERROR_INVALID_PARAMETER);
            assert_eq!(SetIfEntry(null()), ERROR_INVALID_PARAMETER);
            assert_eq!(InternalSetIfEntry(null()), ERROR_INVALID_PARAMETER);
            assert_eq!(InternalSetIpStats(null()), ERROR_INVALID_PARAMETER);
            assert_eq!(SetAdapterIpAddress(null(), 0, 0, 0, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetAdapterIpAddress(b"not-a-guid\0".as_ptr(), 0, 0, 0, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SetAdapterIpAddress(
                    b"{00000000-0000-0000-0000-000000000000}\0".as_ptr(),
                    1,
                    0,
                    0,
                    0
                ),
                ERROR_DEV_NOT_EXIST
            );
            assert_eq!(
                EnableRouter(null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(UnenableRouter(null_mut(), size), ERROR_INVALID_PARAMETER);
            assert_eq!(IpRenewAddress(null()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                IpReleaseAddress([0u8; 260].as_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(before, slots);
        }
    }

    #[test]
    fn ipv4_ttl_is_local_and_applies_to_new_sockets_only() {
        use crate::misc::ws2_32;
        struct Restore(u8);
        impl Drop for Restore {
            fn drop(&mut self) {
                DEFAULT_TTL.store(self.0, Ordering::Release);
            }
        }
        let _restore = Restore(DEFAULT_TTL.load(Ordering::Acquire));
        assert_eq!(SetCurrentThreadCompartmentId(1), ERROR_SUCCESS);
        assert_eq!(SetCurrentThreadCompartmentId(0), ERROR_SUCCESS);
        assert_eq!(SetCurrentThreadCompartmentId(7), err::ERROR_NOT_FOUND);
        assert_eq!(GetCurrentThreadCompartmentId(), 1);
        for invalid in [0, 256, u32::MAX] {
            assert_eq!(SetIpTTL(invalid), ERROR_INVALID_PARAMETER);
        }
        unsafe {
            for pair in [[0u32, 32], [1, 256], [2, 0]] {
                assert_eq!(
                    SetIpStatistics(pair.as_ptr().cast()),
                    ERROR_INVALID_PARAMETER
                );
            }
            if !can_write() {
                assert_eq!(SetIpTTL(51), err::ERROR_ACCESS_DENIED);
                assert_eq!(ipv4_default_ttl(), (_restore.0 != 0).then_some(_restore.0));
            }
            DEFAULT_TTL.store(51, Ordering::Release);
            let socket = ws2_32::socket(2, libc::SOCK_DGRAM, libc::IPPROTO_UDP);
            assert_ne!(socket, usize::MAX);
            DEFAULT_TTL.store(52, Ordering::Release);
            let mut ttl = 0u32;
            let mut len = 4;
            let rc = ws2_32::getsockopt(socket, 0, 4, (&mut ttl as *mut u32).cast(), &mut len);
            assert_eq!(ws2_32::closesocket(socket), 0);
            assert_eq!((rc, ttl, len), (0, 51, 4));
        }
    }

    #[test]
    fn set_adapter_ip_address_validates_guid_mask_and_updates_guest_settings() {
        let iface = HostInterface {
            index: 88,
            if_type: IF_TYPE_ETHERNET_CSMACD,
            flags: libc::IFF_UP as u32,
            ..Default::default()
        };
        let ip = HostIpv4 {
            addr: [198, 51, 100, 42],
            mask: [255, 255, 255, 0],
            prefix_len: 24,
        };
        let mut state = Settings::default();
        state.static_ipv4.insert(iface.luid(), ip.clone());
        let mut snapshot = [iface.clone()];
        state.apply(&mut snapshot);
        assert_eq!(snapshot[0].ipv4.len(), 1);
        assert_eq!(snapshot[0].ipv4[0].addr, ip.addr);
        state.static_ipv4.remove(&iface.luid());
        let mut reset = [iface];
        state.apply(&mut reset);
        assert!(reset[0].ipv4.is_empty());

        unsafe {
            let interfaces = try_enumerate_host_interfaces().unwrap();
            let lo = interfaces.iter().find(|i| i.is_loopback()).unwrap();
            let braced = format!("{:?}\0", lo.guid());
            let bare = format!("{}\0", &braced[1..37]);
            assert_eq!(
                SetAdapterIpAddress(
                    braced.as_ptr(),
                    0,
                    u32::from_ne_bytes([127, 0, 0, 2]),
                    0xff00ff00,
                    0
                ),
                ERROR_INVALID_PARAMETER
            );
            // Non-loopback IP on loopback adapter is rejected before ACL check.
            assert_eq!(
                SetAdapterIpAddress(
                    bare.as_ptr(),
                    0,
                    u32::from_ne_bytes([192, 0, 2, 10]),
                    u32::from_ne_bytes([255, 255, 255, 0]),
                    0
                ),
                ERROR_INVALID_PARAMETER
            );
            // Valid request reaches ACL check (ACCESS_DENIED for standard user).
            let rc = SetAdapterIpAddress(
                braced.as_ptr(),
                0,
                u32::from_ne_bytes([127, 0, 0, 2]),
                u32::from_ne_bytes([255, 0, 0, 0]),
                0,
            );
            assert_eq!(rc, err::ERROR_ACCESS_DENIED);
            let _token = crate::advapi32::test_admin_token();
            assert_eq!(SetAdapterIpAddress(
                braced.as_ptr(), 0, u32::from_ne_bytes([127, 0, 0, 2]),
                u32::from_ne_bytes([255, 0, 0, 0]), 0
            ), ERROR_SUCCESS);
            let changed = interface(lo.index).unwrap();
            assert_eq!(SetAdapterIpAddress(braced.as_ptr(), 1, 0, 0, 0), ERROR_SUCCESS);
            assert_eq!(changed.ipv4[0].addr, [127, 0, 0, 2]);
        }
    }

    #[test]
    fn set_ip_statistics_ex_validates_and_round_trips_ipv4_and_ipv6_ttl() {
        struct Restore(u8, u8);
        impl Drop for Restore {
            fn drop(&mut self) {
                DEFAULT_TTL.store(self.0, Ordering::Release);
                DEFAULT_TTL_V6.store(self.1, Ordering::Release);
            }
        }
        let _restore = Restore(
            DEFAULT_TTL.load(Ordering::Acquire),
            DEFAULT_TTL_V6.load(Ordering::Acquire),
        );
        unsafe {
            let mut raw = [0x5au8; 10];
            let pair = raw.as_mut_ptr().add(1);
            pair.cast::<[u32; 2]>().write_unaligned([2, 77]);
            assert_eq!(SetIpStatisticsEx(null(), WIN_AF_INET as u32), ERROR_INVALID_PARAMETER);
            assert_eq!(SetIpStatisticsEx(pair, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(SetIpStatisticsEx(pair, 99), ERROR_INVALID_PARAMETER);
            assert_eq!(SetIpStatisticsEx(pair, WIN_AF_INET6 as u32), err::ERROR_ACCESS_DENIED);

            let _token = crate::advapi32::test_admin_token();
            // Forwarding enabled is unsupported and must not update TTL.
            pair.cast::<[u32; 2]>().write_unaligned([1, 77]);
            assert_eq!(SetIpStatisticsEx(pair, WIN_AF_INET6 as u32), err::ERROR_NOT_SUPPORTED);
            assert_eq!(ipv6_default_ttl(), (_restore.1 != 0).then_some(_restore.1));

            // IPv4 positive round trip via GetIpStatisticsEx.
            pair.cast::<[u32; 2]>().write_unaligned([2, 73]);
            assert_eq!(SetIpStatisticsEx(pair, WIN_AF_INET as u32), ERROR_SUCCESS);
            let mut stats4 = [0u32; MIB_IPSTATS_SIZE / 4];
            assert_eq!(
                GetIpStatisticsEx(stats4.as_mut_ptr().cast(), WIN_AF_INET as u32),
                ERROR_SUCCESS
            );
            assert_eq!(stats4[1], 73);

            // IPv6 positive round trip via GetIpStatisticsEx.
            pair.cast::<[u32; 2]>().write_unaligned([u32::MAX, 81]);
            assert_eq!(SetIpStatisticsEx(pair, WIN_AF_INET6 as u32), ERROR_SUCCESS);
            let mut stats6 = [0u32; MIB_IPSTATS_SIZE / 4];
            assert_eq!(
                GetIpStatisticsEx(stats6.as_mut_ptr().cast(), WIN_AF_INET6 as u32),
                ERROR_SUCCESS
            );
            assert_eq!(stats6[1], 81);
            assert_eq!((raw[0], raw[9]), (0x5a, 0x5a));
        }
    }
}
