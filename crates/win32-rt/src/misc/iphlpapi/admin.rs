//! Process-local IP Helper administration. Win64 layouts are from Wine
//! 12.0-rc2 include/{iphlpapi,ipmib,ipexport,ifdef}.h and the contracts
//! in Microsoft Learn for AddIPAddress, SetIfEntry and SetIpStatistics.
//!
//! Guest changes feed the NSI and IP Helper snapshots. The host's interfaces,
//! DHCP leases and router are never modified. The effective guest token must
//! grant administrative access before we change privileged settings.

use super::*;
use crate::misc::mswsock::storage::{read, readable, writable};
use crate::misc::nsi::interfaces::HostIpv4;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{LazyLock, Mutex};

const ERROR_DEV_NOT_EXIST: u32 = 55;
const ERROR_DUP_DOMAINNAME: u32 = 1221;
const ERROR_GEN_FAILURE: u32 = 31;

static DEFAULT_TTL: AtomicU8 = AtomicU8::new(0);

pub(in crate::misc) fn ipv4_default_ttl() -> Option<u8> {
    let value = DEFAULT_TTL.load(Ordering::Acquire);
    (value != 0).then_some(value)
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

pub(super) fn interface(index: u32) -> Result<HostInterface, u32> {
    if index == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    find_interface(|iface| iface.index == index, err::ERROR_FILE_NOT_FOUND)
}

#[derive(Default)]
struct Settings {
    last_id: u32,
    addresses: BTreeMap<u32, (u64, HostIpv4)>,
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
        if self.addresses.is_empty() && self.status.is_empty() {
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
            for (owner, ip) in self.addresses.values() {
                if *owner == luid && !interface.ipv4.iter().any(|a| a.addr == ip.addr) {
                    interface.ipv4.push(ip.clone());
                }
            }
        }
    }
}

static SETTINGS: LazyLock<Mutex<Settings>> = LazyLock::new(|| Mutex::new(Settings::default()));

pub(in crate::misc) fn apply_interfaces(interfaces: &mut [HostInterface]) {
    SETTINGS.lock().unwrap().apply(interfaces);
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
    match SETTINGS.lock().unwrap().add(iface.luid(), ip) {
        Ok(id) => {
            context.write_unaligned(id);
            instance.write_unaligned(0); // reserved on modern Windows
            ERROR_SUCCESS
        }
        Err(code) => code,
    }
}

pub extern "win64" fn DeleteIPAddress(context: u32) -> u32 {
    if context == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if !can_write() {
        return err::ERROR_ACCESS_DENIED;
    }
    if SETTINGS
        .lock()
        .unwrap()
        .addresses
        .remove(&context)
        .is_none()
    {
        return ERROR_INVALID_PARAMETER;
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
    SETTINGS
        .lock()
        .unwrap()
        .status
        .insert(iface.luid(), status == 1);
    ERROR_SUCCESS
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
    DEFAULT_TTL.store(ttl as u8, Ordering::Release);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SetIpStatistics(stats: *const u8) -> u32 {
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
        DEFAULT_TTL.store(ttl as u8, Ordering::Release);
    }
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

fn proxy_arp(address: u32, mask: u32, index: u32) -> u32 {
    if mask_length(mask).is_err() || address == 0 || address.to_ne_bytes()[0] >= 224 {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = interface(index) {
        return code;
    }
    if !can_write() {
        return err::ERROR_ACCESS_DENIED;
    }
    log::warn!("Proxy ARP requires a link-layer provider unavailable to this guest");
    err::ERROR_NOT_SUPPORTED
}

pub extern "win64" fn CreateProxyArpEntry(address: u32, mask: u32, index: u32) -> u32 {
    proxy_arp(address, mask, index)
}

pub extern "win64" fn DeleteProxyArpEntry(address: u32, mask: u32, index: u32) -> u32 {
    proxy_arp(address, mask, index)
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
}
