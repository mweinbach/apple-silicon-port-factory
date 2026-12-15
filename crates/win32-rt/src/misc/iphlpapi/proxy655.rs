//! Windows Server 2003 x64 `iphlpapi.dll!SetProxyArpEntryToStack` and shared
//! guest-local Proxy ARP table.
//!
//! # Verified Server 2003 x64 (iphlpapi 3790.2706, tcpip 3790.5440)
//! - `iphlpapi.dll` (ImageBase `0x7ff57250000`, `SetProxyArpEntryToStack` RVA
//!   `0x17e50` / VA `0x7ff57267e50`):
//!   - Signature: `DWORD WINAPI SetProxyArpEntryToStack(DWORD dwAddress,
//!     DWORD dwMask, DWORD dwIfIndex, BOOL bAddEntry, BOOL bForceUpdate)`.
//!   - Maps `dwIfIndex` to an `AT_ENTITY` (`0x280`) ARP interface instance
//!     (refreshing via `AllocateAndGetArpEntTableFromStack` when stale or
//!     `bForceUpdate != 0`); unknown indices and non-AT interfaces (such as
//!     loopback or IPv4-less adapters) fail with `ERROR_INVALID_PARAMETER` (`87`).
//!   - Checks the privileged `\Device\TCP` write handle before dispatching
//!     `IOCTL_TCP_SET_INFORMATION_EX` (`0x128004`) to `tcpip.sys` (guest
//!     convention returns `ERROR_ACCESS_DENIED` (`5`) when the guest token lacks
//!     administrative write access, before `tcpip.sys` add validation).
//!   - Encodes `bAddEntry` as `PAE_STATUS_VALID` (`1`) when nonzero or
//!     `PAE_STATUS_INVALID` (`2`) when zero and submits a 12-byte
//!     `ProxyArpEntry` (`status`, `addr`, `mask`) to `AT_ENTITY` (`0x280`),
//!     `INFO_CLASS_IMPLEMENTATION` (`0x300`), `INFO_TYPE_PROVIDER` (`0x100`),
//!     `AT_MIB_PARP_ENTRY_ID` (`0x101`), converting kernel `NTSTATUS` via
//!     `RtlNtStatusToDosError`.
//! - `tcpip.sys` (ImageBase `0x10000`, `ARPSInfo` RVA `0x443b9..0x44597` / VA
//!   `0x543b9..0x54597`, helper `ARPIsBcastAddr` VA `0x514f0..0x51557`, classful
//!   netmask table `0xb25e0`, and `ARPQInfo` proxy ARP reader VA `0x37a73..0x37b60`):
//!   - Add (`status == 1`): requires contiguous network-order mask
//!     (`~bswap(mask) & (~bswap(mask) + 1) == 0`), `(addr & mask) == addr`,
//!     `addr != 0`, `addr != 0xffffffff`, first octet not `127`, `224..=239`, or
//!     `240..=255`, not a local interface subnet or classful broadcast
//!     (`ARPIsBcastAddr`), and no local IPv4 address on the interface covered by
//!     `(local_addr & mask) == addr`; any violation returns
//!     `STATUS_INVALID_PARAMETER` (`ERROR_INVALID_PARAMETER` = `87`).
//!   - Duplicate `(addr, mask)` or allocation/capacity exhaustion returns
//!     `STATUS_INSUFFICIENT_RESOURCES` (`ERROR_NO_SYSTEM_RESOURCES` = `1450`).
//!   - New nodes are prepended to the interface's singly-linked list (LIFO
//!     kernel order), and `ARPQInfo` enumerates from head to tail.
//!   - Delete (`status == 2`): removes the exact `(addr, mask)` entry from the
//!     interface list, returning `STATUS_SUCCESS` (`0`) or
//!     `STATUS_INVALID_PARAMETER` (`ERROR_INVALID_PARAMETER` = `87`) if absent.
//!
//! Guest mutations stay strictly process-local, keyed by full 64-bit interface
//! LUID with a stable interface signature (`name`, hardware address), reconcile
//! against reliable live observations and guest IPv4 mutations, require an
//! administrative guest token, and never modify host ARP or networking state.

use super::admin;
use crate::misc::nsi::interfaces::{try_enumerate_host_interfaces, HostInterface, HostIpv4};
use crate::misc::nsi::IF_MAX_PHYS_ADDRESS_LENGTH;
use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_SUCCESS};
use crate::types::{BOOL, FALSE};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{LazyLock, Mutex};

// RtlNtStatusToDosError(STATUS_INSUFFICIENT_RESOURCES = 0xC000009A).
const ERROR_NO_SYSTEM_RESOURCES: u32 = 1450;

const MAX_ENTRIES_PER_INTERFACE: usize = 256;
const MAX_TOTAL_ENTRIES: usize = 4096;
const MAX_RECONCILE_RETRIES: usize = 8;

// Classful netmasks indexed by top nibble of the first IPv4 octet, matching
// tcpip.sys 0xb25e0 (network byte order in native u32 layout).
const NET_MASK_BY_NIBBLE: [u32; 16] = [
    u32::from_ne_bytes([255, 0, 0, 0]),
    u32::from_ne_bytes([255, 0, 0, 0]),
    u32::from_ne_bytes([255, 0, 0, 0]),
    u32::from_ne_bytes([255, 0, 0, 0]),
    u32::from_ne_bytes([255, 0, 0, 0]),
    u32::from_ne_bytes([255, 0, 0, 0]),
    u32::from_ne_bytes([255, 0, 0, 0]),
    u32::from_ne_bytes([255, 0, 0, 0]),
    u32::from_ne_bytes([255, 255, 0, 0]),
    u32::from_ne_bytes([255, 255, 0, 0]),
    u32::from_ne_bytes([255, 255, 0, 0]),
    u32::from_ne_bytes([255, 255, 0, 0]),
    u32::from_ne_bytes([255, 255, 255, 0]),
    u32::from_ne_bytes([255, 255, 255, 0]),
    u32::from_ne_bytes([240, 0, 0, 0]),
    u32::from_ne_bytes([255, 255, 255, 255]),
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct IfaceSignature {
    luid: u64,
    name: String,
    mac: [u8; IF_MAX_PHYS_ADDRESS_LENGTH],
    mac_len: usize,
}

impl IfaceSignature {
    fn from_iface(iface: &HostInterface) -> Self {
        let mac_len = iface.mac_len.min(IF_MAX_PHYS_ADDRESS_LENGTH);
        let mut mac = [0u8; IF_MAX_PHYS_ADDRESS_LENGTH];
        mac[..mac_len].copy_from_slice(&iface.mac[..mac_len]);
        Self {
            luid: iface.luid(),
            name: iface.name.clone(),
            mac,
            mac_len,
        }
    }

    fn matches(&self, iface: &HostInterface) -> bool {
        let mac_len = iface.mac_len.min(IF_MAX_PHYS_ADDRESS_LENGTH);
        self.luid == iface.luid()
            && self.name == iface.name
            && self.mac_len == mac_len
            && self.mac[..mac_len] == iface.mac[..mac_len]
    }
}

struct InterfaceBucket {
    sig: IfaceSignature,
    entries: VecDeque<(u32, u32)>,
    last_mutated_epoch: u64,
}

#[derive(Default)]
struct ProxyArpState {
    by_luid: BTreeMap<u64, InterfaceBucket>,
    total: usize,
    epoch: u64,
}

impl ProxyArpState {
    fn snapshot_iface(&self, iface: &HostInterface) -> Vec<(u32, u32)> {
        let Some(bucket) = self.by_luid.get(&iface.luid()) else {
            return Vec::new();
        };
        if !bucket.sig.matches(iface) {
            return Vec::new();
        }
        bucket
            .entries
            .iter()
            .copied()
            .filter(|&(addr, mask)| !conflicts_with_iface(iface, addr, mask))
            .collect()
    }

    fn prune_live_interfaces(&mut self, ifaces: &[HostInterface], obs_epoch: u64) {
        if ifaces.is_empty() || self.by_luid.is_empty() {
            return;
        }
        let mut removed_total = 0usize;
        self.by_luid.retain(|&luid, bucket| {
            // Never prune a bucket created or mutated after this observation began.
            if bucket.last_mutated_epoch > obs_epoch {
                return true;
            }
            let Some(iface) = ifaces.iter().find(|i| i.luid() == luid) else {
                removed_total += bucket.entries.len();
                return false;
            };
            if !is_at_interface(iface) || !bucket.sig.matches(iface) {
                removed_total += bucket.entries.len();
                return false;
            }
            let before = bucket.entries.len();
            bucket
                .entries
                .retain(|&(addr, mask)| !conflicts_with_iface(iface, addr, mask));
            removed_total += before - bucket.entries.len();
            !bucket.entries.is_empty()
        });
        self.total = self.total.saturating_sub(removed_total);
    }

    fn prune_luid_local_ipv4(&mut self, luid: u64, local: &HostIpv4) {
        let drop_bucket = match self.by_luid.get_mut(&luid) {
            None => return,
            Some(bucket) => {
                let before = bucket.entries.len();
                bucket
                    .entries
                    .retain(|&(addr, mask)| !conflicts_with_local_ipv4(local, addr, mask));
                self.total = self.total.saturating_sub(before - bucket.entries.len());
                bucket.entries.is_empty()
            }
        };
        if drop_bucket {
            self.by_luid.remove(&luid);
        }
    }

    fn add_iface(&mut self, iface: &HostInterface, address: u32, mask: u32) -> u32 {
        let luid = iface.luid();
        if let Some(bucket) = self.by_luid.get(&luid) {
            if !bucket.sig.matches(iface) {
                if let Some(removed) = self.by_luid.remove(&luid) {
                    self.total = self.total.saturating_sub(removed.entries.len());
                }
            }
        }
        if let Some(bucket) = self.by_luid.get(&luid) {
            if bucket.entries.iter().any(|&entry| entry == (address, mask)) {
                return ERROR_NO_SYSTEM_RESOURCES;
            }
            if bucket.entries.len() >= MAX_ENTRIES_PER_INTERFACE {
                return ERROR_NO_SYSTEM_RESOURCES;
            }
        }
        if self.total >= MAX_TOTAL_ENTRIES {
            return ERROR_NO_SYSTEM_RESOURCES;
        }
        self.epoch = self.epoch.wrapping_add(1);
        let epoch = self.epoch;
        let bucket = self
            .by_luid
            .entry(luid)
            .or_insert_with(|| InterfaceBucket {
                sig: IfaceSignature::from_iface(iface),
                entries: VecDeque::new(),
                last_mutated_epoch: epoch,
            });
        bucket.entries.push_front((address, mask));
        bucket.last_mutated_epoch = epoch;
        self.total += 1;
        ERROR_SUCCESS
    }

    fn delete_iface(&mut self, iface: &HostInterface, address: u32, mask: u32) -> u32 {
        let luid = iface.luid();
        let (status, drop_bucket) = match self.by_luid.get_mut(&luid) {
            None => return ERROR_INVALID_PARAMETER,
            Some(bucket) if !bucket.sig.matches(iface) => (ERROR_INVALID_PARAMETER, true),
            Some(bucket) => {
                let Some(pos) = bucket
                    .entries
                    .iter()
                    .position(|&entry| entry == (address, mask))
                else {
                    return ERROR_INVALID_PARAMETER;
                };
                bucket.entries.remove(pos);
                self.total = self.total.saturating_sub(1);
                self.epoch = self.epoch.wrapping_add(1);
                bucket.last_mutated_epoch = self.epoch;
                (ERROR_SUCCESS, bucket.entries.is_empty())
            }
        };
        if drop_bucket {
            if let Some(removed) = self.by_luid.remove(&luid) {
                self.total = self.total.saturating_sub(removed.entries.len());
            }
        }
        status
    }
}

static STATE: LazyLock<Mutex<ProxyArpState>> =
    LazyLock::new(|| Mutex::new(ProxyArpState::default()));

pub(in crate::misc) fn is_at_interface(iface: &HostInterface) -> bool {
    iface.index != 0 && !iface.is_loopback() && !iface.ipv4.is_empty()
}

fn is_contiguous_mask(mask: u32) -> bool {
    let host_inv = !u32::from_be(mask);
    host_inv & host_inv.wrapping_add(1) == 0
}

fn conflicts_with_local_ipv4(local: &HostIpv4, address: u32, mask: u32) -> bool {
    let local_addr = u32::from_ne_bytes(local.addr);
    if local_addr == 0 {
        return false;
    }
    if (local_addr & mask) == address {
        return true;
    }
    let local_mask = u32::from_ne_bytes(local.mask);
    let subnet_bcast = (local_addr & local_mask) | !local_mask;
    if address == subnet_bcast {
        return true;
    }
    let class_mask = NET_MASK_BY_NIBBLE[(local.addr[0] >> 4) as usize];
    let class_bcast = (local_addr & class_mask) | !class_mask;
    address == class_bcast
}

fn conflicts_with_iface(iface: &HostInterface, address: u32, mask: u32) -> bool {
    let first = address.to_ne_bytes()[0];
    if address == u32::MAX || (first & 0xf0) == 0xe0 {
        return true;
    }
    iface
        .ipv4
        .iter()
        .any(|local| conflicts_with_local_ipv4(local, address, mask))
}

fn validate_add_entry(iface: &HostInterface, address: u32, mask: u32) -> Result<(), u32> {
    if !is_contiguous_mask(mask) || (address & mask) != address {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let first = address.to_ne_bytes()[0];
    if address == 0
        || address == u32::MAX
        || first == 127
        || (first & 0xf0) == 0xe0
        || (first & 0xf0) == 0xf0
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if conflicts_with_iface(iface, address, mask) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

fn apply_live_to_state(
    state: &Mutex<ProxyArpState>,
    index: u32,
    address: u32,
    mask: u32,
    add: bool,
    mut enumerate: impl FnMut() -> Result<Vec<HostInterface>, u32>,
    mut v4_epoch: impl FnMut() -> u64,
    mut can_write: impl FnMut() -> bool,
) -> u32 {
    if index == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    for attempt in 0..MAX_RECONCILE_RETRIES {
        let obs_epoch = state.lock().unwrap_or_else(|e| e.into_inner()).epoch;
        let v4_before = v4_epoch();
        let ifaces = match enumerate() {
            Ok(ifaces) => ifaces,
            Err(code) => return code,
        };
        let Some(iface) = ifaces.iter().find(|i| i.index == index) else {
            if v4_epoch() != v4_before && attempt + 1 < MAX_RECONCILE_RETRIES {
                continue;
            }
            if !ifaces.is_empty() && v4_epoch() == v4_before {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                if v4_epoch() == v4_before {
                    guard.prune_live_interfaces(&ifaces, obs_epoch);
                }
            }
            return ERROR_INVALID_PARAMETER;
        };
        if !is_at_interface(iface) {
            if v4_epoch() != v4_before && attempt + 1 < MAX_RECONCILE_RETRIES {
                continue;
            }
            if !ifaces.is_empty() && v4_epoch() == v4_before {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                if v4_epoch() == v4_before {
                    guard.prune_live_interfaces(&ifaces, obs_epoch);
                }
            }
            return ERROR_INVALID_PARAMETER;
        }
        // Match iphlpapi!SetProxyArpEntryToStack: resolve the AT instance first,
        // then check write grant before tcpip!ARPSInfo add validation or delete.
        if !can_write() {
            return ERROR_ACCESS_DENIED;
        }
        if add {
            if let Err(code) = validate_add_entry(iface, address, mask) {
                if v4_epoch() != v4_before && attempt + 1 < MAX_RECONCILE_RETRIES {
                    continue;
                }
                if !ifaces.is_empty() && v4_epoch() == v4_before {
                    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    if v4_epoch() == v4_before {
                        guard.prune_live_interfaces(&ifaces, obs_epoch);
                    }
                }
                return code;
            }
        }
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        if v4_epoch() != v4_before {
            if attempt + 1 < MAX_RECONCILE_RETRIES {
                continue;
            }
            return ERROR_NO_SYSTEM_RESOURCES;
        }
        if guard.epoch != obs_epoch && attempt + 1 < MAX_RECONCILE_RETRIES {
            continue;
        }
        guard.prune_live_interfaces(&ifaces, obs_epoch);
        let luid = iface.luid();
        if let Some(existing) = guard.by_luid.get(&luid) {
            if existing.last_mutated_epoch > obs_epoch && !existing.sig.matches(iface) {
                return ERROR_NO_SYSTEM_RESOURCES;
            }
        }
        return if add {
            guard.add_iface(iface, address, mask)
        } else {
            guard.delete_iface(iface, address, mask)
        };
    }
    ERROR_NO_SYSTEM_RESOURCES
}

fn reconcile_live_in_state(
    state: &Mutex<ProxyArpState>,
    mut enumerate: impl FnMut() -> Result<Vec<HostInterface>, u32>,
    mut v4_epoch: impl FnMut() -> u64,
) {
    for _ in 0..MAX_RECONCILE_RETRIES {
        let obs_epoch = state.lock().unwrap_or_else(|e| e.into_inner()).epoch;
        let v4_before = v4_epoch();
        let Ok(ifaces) = enumerate() else {
            return;
        };
        if ifaces.is_empty() {
            return;
        }
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        if v4_epoch() != v4_before {
            continue;
        }
        guard.prune_live_interfaces(&ifaces, obs_epoch);
        return;
    }
}

fn reconcile_guest_ipv4_added_in_state(
    state: &Mutex<ProxyArpState>,
    luid: u64,
    ip: &HostIpv4,
    expected_v4_epoch: u64,
    mut v4_epoch: impl FnMut() -> u64,
    enumerate: impl FnMut() -> Result<Vec<HostInterface>, u32>,
) {
    let need_live_fallback = {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.by_luid.contains_key(&luid) {
            return;
        }
        if v4_epoch() == expected_v4_epoch {
            guard.prune_luid_local_ipv4(luid, ip);
            false
        } else {
            true
        }
    };
    if need_live_fallback {
        reconcile_live_in_state(state, enumerate, v4_epoch);
    }
}

fn reconcile_after_guest_ipv4_remove_in_state(
    state: &Mutex<ProxyArpState>,
    luid: u64,
    v4_epoch: impl FnMut() -> u64,
    enumerate: impl FnMut() -> Result<Vec<HostInterface>, u32>,
) {
    let has_bucket = {
        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.by_luid.contains_key(&luid)
    };
    if !has_bucket {
        return;
    }
    reconcile_live_in_state(state, enumerate, v4_epoch);
}

fn snapshot_from_state(state: &Mutex<ProxyArpState>, iface: &HostInterface) -> Vec<(u32, u32)> {
    if !is_at_interface(iface) {
        return Vec::new();
    }
    state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snapshot_iface(iface)
}

/// Returns the guest-local Proxy ARP `(address, mask)` entries for `iface`
/// in native `u32` network-byte layout and kernel (head-insertion) order.
pub(in crate::misc) fn snapshot(iface: &HostInterface) -> Vec<(u32, u32)> {
    snapshot_from_state(&STATE, iface)
}

/// Reconciles guest-local Proxy ARP entries on `luid` after a guest IPv4
/// address was added or its prefix mask was updated. Must be called without
/// holding `admin::SETTINGS`.
pub(super) fn reconcile_guest_ipv4_added(luid: u64, ip: &HostIpv4, expected_v4_epoch: u64) {
    reconcile_guest_ipv4_added_in_state(
        &STATE,
        luid,
        ip,
        expected_v4_epoch,
        admin::guest_v4_epoch,
        try_enumerate_host_interfaces,
    );
}

/// Reconciles guest-local Proxy ARP state after a guest IPv4 address was
/// removed from `luid` (for example, if the adapter lost its last IPv4 and
/// ceased to be an `AT_ENTITY`). Must be called without holding `admin::SETTINGS`.
pub(super) fn reconcile_after_guest_ipv4_remove(luid: u64) {
    reconcile_after_guest_ipv4_remove_in_state(
        &STATE,
        luid,
        admin::guest_v4_epoch,
        try_enumerate_host_interfaces,
    );
}

pub extern "win64" fn SetProxyArpEntryToStack(
    address: u32,
    mask: u32,
    index: u32,
    add: BOOL,
    _force: BOOL,
) -> u32 {
    apply_live_to_state(
        &STATE,
        index,
        address,
        mask,
        add != FALSE,
        try_enumerate_host_interfaces,
        admin::guest_v4_epoch,
        admin::can_write,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::iphlpapi::{
        AddIPAddress, CreateProxyArpEntry, DeleteIPAddress, DeleteProxyArpEntry,
    };
    use crate::misc::nsi::{
        IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IF_TYPE_SOFTWARE_LOOPBACK,
    };
    use crate::types::TRUE;

    fn ip(octets: [u8; 4]) -> u32 {
        u32::from_ne_bytes(octets)
    }

    fn apply_to_state(
        state: &Mutex<ProxyArpState>,
        iface: &HostInterface,
        address: u32,
        mask: u32,
        add: bool,
        can_write: impl FnOnce() -> bool,
    ) -> u32 {
        if !is_at_interface(iface) {
            return ERROR_INVALID_PARAMETER;
        }
        if !can_write() {
            return ERROR_ACCESS_DENIED;
        }
        if add {
            if let Err(code) = validate_add_entry(iface, address, mask) {
                return code;
            }
        }
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        if add {
            guard.add_iface(iface, address, mask)
        } else {
            guard.delete_iface(iface, address, mask)
        }
    }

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

    fn make_named_iface(
        name: &str,
        index: u32,
        if_type: u32,
        mac_bytes: &[u8],
        ipv4: Vec<([u8; 4], [u8; 4], u8)>,
    ) -> HostInterface {
        let mut mac = [0u8; IF_MAX_PHYS_ADDRESS_LENGTH];
        let mac_len = mac_bytes.len().min(IF_MAX_PHYS_ADDRESS_LENGTH);
        mac[..mac_len].copy_from_slice(&mac_bytes[..mac_len]);
        HostInterface {
            name: name.to_owned(),
            mac,
            mac_len,
            ..make_iface(index, if_type, ipv4)
        }
    }

    #[test]
    fn enforces_at_interface_luid_identity_and_admin_token() {
        let state = Mutex::new(ProxyArpState::default());
        let eth = make_iface(
            7,
            IF_TYPE_ETHERNET_CSMACD,
            vec![([10, 1, 2, 5], [255, 255, 255, 0], 24)],
        );
        // Same interface index, different if_type -> distinct 64-bit LUID.
        let wifi = make_iface(
            7,
            IF_TYPE_IEEE80211,
            vec![([10, 1, 3, 5], [255, 255, 255, 0], 24)],
        );
        assert_ne!(eth.luid(), wifi.luid());

        let lo = make_iface(
            1,
            IF_TYPE_SOFTWARE_LOOPBACK,
            vec![([127, 0, 0, 1], [255, 0, 0, 0], 8)],
        );
        let ipv6_only = make_iface(8, IF_TYPE_ETHERNET_CSMACD, Vec::new());
        let zero_idx = make_iface(
            0,
            IF_TYPE_ETHERNET_CSMACD,
            vec![([10, 1, 4, 5], [255, 255, 255, 0], 24)],
        );

        let a = ip([198, 51, 100, 10]);
        let m32 = ip([255, 255, 255, 255]);

        // Non-AT interfaces fail with ERROR_INVALID_PARAMETER even without admin.
        for bad in [&lo, &ipv6_only, &zero_idx] {
            assert_eq!(
                apply_to_state(&state, bad, a, m32, true, || false),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                apply_to_state(&state, bad, a, m32, false, || false),
                ERROR_INVALID_PARAMETER
            );
            assert!(snapshot_from_state(&state, bad).is_empty());
        }

        // Standard user rejected on both add and delete without mutating or leaking state.
        assert_eq!(
            apply_to_state(&state, &eth, a, m32, true, || false),
            ERROR_ACCESS_DENIED
        );
        assert_eq!(
            apply_to_state(&state, &eth, a, m32, false, || false),
            ERROR_ACCESS_DENIED
        );
        assert!(snapshot_from_state(&state, &eth).is_empty());

        // Same (addr, mask) added on two LUIDs sharing index 7 stays isolated.
        assert_eq!(
            apply_to_state(&state, &eth, a, m32, true, || true),
            ERROR_SUCCESS
        );
        assert_eq!(snapshot_from_state(&state, &eth), vec![(a, m32)]);
        assert!(snapshot_from_state(&state, &wifi).is_empty());

        assert_eq!(
            apply_to_state(&state, &wifi, a, m32, true, || true),
            ERROR_SUCCESS
        );
        assert_eq!(snapshot_from_state(&state, &wifi), vec![(a, m32)]);

        // Deleting from eth does not affect wifi.
        assert_eq!(
            apply_to_state(&state, &eth, a, m32, false, || true),
            ERROR_SUCCESS
        );
        assert!(snapshot_from_state(&state, &eth).is_empty());
        assert_eq!(snapshot_from_state(&state, &wifi), vec![(a, m32)]);
    }

    #[test]
    fn enforces_mask_address_broadcast_and_local_subnet_checks() {
        let state = Mutex::new(ProxyArpState::default());
        let eth = make_iface(
            3,
            IF_TYPE_ETHERNET_CSMACD,
            vec![
                ([10, 1, 2, 5], [255, 255, 255, 0], 24),
                ([172, 16, 4, 9], [255, 255, 255, 192], 26),
            ],
        );
        let m32 = ip([255, 255, 255, 255]);
        let m24 = ip([255, 255, 255, 0]);
        let m8 = ip([255, 0, 0, 0]);

        let invalid_cases = [
            // Non-contiguous masks and zero mask.
            (ip([198, 51, 100, 0]), ip([255, 0, 255, 0])),
            (ip([198, 51, 100, 0]), 0xf0f0_f0f0),
            (ip([0, 0, 0, 0]), ip([0, 0, 0, 0])),
            // Host bits set outside mask.
            (ip([198, 51, 100, 1]), m24),
            (ip([198, 51, 100, 65]), ip([255, 255, 255, 192])),
            // Reserved / loopback / multicast / Class E addresses.
            (ip([0, 0, 0, 0]), m32),
            (ip([255, 255, 255, 255]), m32),
            (ip([127, 0, 0, 1]), m32),
            (ip([127, 1, 2, 0]), m24),
            (ip([224, 0, 0, 1]), m32),
            (ip([239, 255, 255, 0]), m24),
            (ip([240, 0, 0, 1]), m32),
            // Local interface subnet and classful broadcasts (ARPIsBcastAddr).
            (ip([10, 1, 2, 255]), m32),
            (ip([10, 255, 255, 255]), m32),
            (ip([172, 16, 4, 63]), m32),
            (ip([172, 16, 255, 255]), m32),
            // Entries covering any local IPv4 on the target interface.
            (ip([10, 1, 2, 5]), m32),
            (ip([10, 1, 2, 0]), m24),
            (ip([10, 0, 0, 0]), m8),
            (ip([172, 16, 4, 9]), m32),
            (ip([172, 16, 4, 0]), ip([255, 255, 255, 192])),
        ];

        for (addr, mask) in invalid_cases {
            assert_eq!(
                apply_to_state(&state, &eth, addr, mask, true, || true),
                ERROR_INVALID_PARAMETER,
                "expected reject for addr={:?} mask={:?}",
                addr.to_ne_bytes(),
                mask.to_ne_bytes()
            );
        }
        assert!(snapshot_from_state(&state, &eth).is_empty());

        // Disjoint sibling host and sibling subnet on same interface are valid.
        let sibling_host = ip([10, 1, 2, 6]);
        let sibling_net = ip([10, 1, 3, 0]);
        assert_eq!(
            apply_to_state(&state, &eth, sibling_host, m32, true, || true),
            ERROR_SUCCESS
        );
        assert_eq!(
            apply_to_state(&state, &eth, sibling_net, m24, true, || true),
            ERROR_SUCCESS
        );
        assert_eq!(
            snapshot_from_state(&state, &eth),
            vec![(sibling_net, m24), (sibling_host, m32)]
        );
    }

    #[test]
    fn preserves_kernel_lifo_order_duplicates_missing_and_bounds() {
        let state = Mutex::new(ProxyArpState::default());
        let eth = make_iface(
            5,
            IF_TYPE_ETHERNET_CSMACD,
            vec![([10, 0, 0, 1], [255, 255, 255, 0], 24)],
        );
        let m32 = ip([255, 255, 255, 255]);
        let m24 = ip([255, 255, 255, 0]);
        let m25 = ip([255, 255, 255, 128]);
        let a = (ip([198, 51, 100, 10]), m32);
        let b = (ip([198, 51, 100, 0]), m24);
        let c = (ip([198, 51, 100, 0]), m25); // same address, distinct mask

        assert_eq!(
            apply_to_state(&state, &eth, a.0, a.1, true, || true),
            ERROR_SUCCESS
        );
        assert_eq!(
            apply_to_state(&state, &eth, b.0, b.1, true, || true),
            ERROR_SUCCESS
        );
        assert_eq!(
            apply_to_state(&state, &eth, c.0, c.1, true, || true),
            ERROR_SUCCESS
        );
        // Kernel head-insertion order: most recently added first.
        assert_eq!(snapshot_from_state(&state, &eth), vec![c, b, a]);

        // Exact duplicate returns ERROR_NO_SYSTEM_RESOURCES without reordering.
        assert_eq!(
            apply_to_state(&state, &eth, b.0, b.1, true, || true),
            ERROR_NO_SYSTEM_RESOURCES
        );
        assert_eq!(snapshot_from_state(&state, &eth), vec![c, b, a]);

        // Deleting wrong mask fails with ERROR_INVALID_PARAMETER and preserves entries.
        assert_eq!(
            apply_to_state(&state, &eth, a.0, m24, false, || true),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(snapshot_from_state(&state, &eth), vec![c, b, a]);

        // Deleting middle entry preserves relative order; second delete returns ERROR_INVALID_PARAMETER.
        assert_eq!(
            apply_to_state(&state, &eth, b.0, b.1, false, || true),
            ERROR_SUCCESS
        );
        assert_eq!(snapshot_from_state(&state, &eth), vec![c, a]);
        assert_eq!(
            apply_to_state(&state, &eth, b.0, b.1, false, || true),
            ERROR_INVALID_PARAMETER
        );

        // Re-adding b places it at the head.
        assert_eq!(
            apply_to_state(&state, &eth, b.0, b.1, true, || true),
            ERROR_SUCCESS
        );
        assert_eq!(snapshot_from_state(&state, &eth), vec![b, c, a]);

        // Clean out and verify per-interface and global bounds.
        for (addr, mask) in [a, b, c] {
            assert_eq!(
                apply_to_state(&state, &eth, addr, mask, false, || true),
                ERROR_SUCCESS
            );
        }
        assert!(state.lock().unwrap().by_luid.is_empty());
        assert_eq!(state.lock().unwrap().total, 0);

        let per_if_count = MAX_ENTRIES_PER_INTERFACE;
        for j in 0..per_if_count {
            let addr = ip([198, 51, (j / 256) as u8, (j % 256) as u8]);
            assert_eq!(
                apply_to_state(&state, &eth, addr, m32, true, || true),
                ERROR_SUCCESS
            );
        }
        assert_eq!(
            apply_to_state(&state, &eth, ip([198, 51, 99, 1]), m32, true, || true),
            ERROR_NO_SYSTEM_RESOURCES
        );

        // Fill up to global cap across additional interfaces.
        let extra_ifaces = (MAX_TOTAL_ENTRIES / MAX_ENTRIES_PER_INTERFACE) - 1;
        for k in 0..extra_ifaces {
            let nic = make_iface(
                100 + k as u32,
                IF_TYPE_ETHERNET_CSMACD,
                vec![([10, 0, (k + 1) as u8, 1], [255, 255, 255, 0], 24)],
            );
            for j in 0..MAX_ENTRIES_PER_INTERFACE {
                let addr = ip([198, 51, (k + 1) as u8, j as u8]);
                assert_eq!(
                    apply_to_state(&state, &nic, addr, m32, true, || true),
                    ERROR_SUCCESS
                );
            }
        }
        assert_eq!(state.lock().unwrap().total, MAX_TOTAL_ENTRIES);

        let overflow_nic = make_iface(
            999,
            IF_TYPE_ETHERNET_CSMACD,
            vec![([10, 99, 0, 1], [255, 255, 255, 0], 24)],
        );
        assert_eq!(
            apply_to_state(&state, &overflow_nic, ip([203, 0, 113, 1]), m32, true, || true),
            ERROR_NO_SYSTEM_RESOURCES
        );

        // Free one entry and verify global capacity becomes available again.
        assert_eq!(
            apply_to_state(&state, &eth, ip([198, 51, 0, 0]), m32, false, || true),
            ERROR_SUCCESS
        );
        assert_eq!(
            apply_to_state(&state, &overflow_nic, ip([203, 0, 113, 1]), m32, true, || true),
            ERROR_SUCCESS
        );
    }

    #[test]
    fn live_exports_round_trip_and_interoperate_with_admin_wrappers() {
        let m32 = ip([255, 255, 255, 255]);
        let m25 = ip([255, 255, 255, 128]);
        let sample = ip([198, 51, 100, 41]);

        // Unknown / zero interface indices fail with ERROR_INVALID_PARAMETER.
        assert_eq!(
            SetProxyArpEntryToStack(sample, m32, 0, TRUE, FALSE),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            SetProxyArpEntryToStack(sample, m32, 0x00ff_fffe, TRUE, TRUE),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            CreateProxyArpEntry(ip([198, 51, 100, 255]), m32, 1),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            DeleteProxyArpEntry(ip([198, 51, 100, 255]), m32, 1),
            ERROR_INVALID_PARAMETER
        );

        let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
        if let Some(lo) = ifaces.iter().find(|i| i.is_loopback()) {
            assert_eq!(
                SetProxyArpEntryToStack(sample, m32, lo.index, TRUE, FALSE),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                CreateProxyArpEntry(sample, m32, lo.index),
                ERROR_INVALID_PARAMETER
            );
            assert!(snapshot(lo).is_empty());
        }

        let Some(nic) = ifaces.iter().find(|i| is_at_interface(i)) else {
            return;
        };
        let Some((a, b)) = [
            (ip([198, 51, 100, 41]), ip([198, 51, 100, 128])),
            (ip([203, 0, 113, 41]), ip([203, 0, 113, 128])),
            (ip([192, 0, 2, 41]), ip([192, 0, 2, 128])),
        ]
        .into_iter()
        .find(|&(x, y)| {
            validate_add_entry(nic, x, m32).is_ok() && validate_add_entry(nic, y, m25).is_ok()
        }) else {
            return;
        };

        struct Cleanup {
            index: u32,
            entries: Vec<(u32, u32)>,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _admin = crate::advapi32::test_admin_token();
                for &(addr, mask) in &self.entries {
                    let _ = SetProxyArpEntryToStack(addr, mask, self.index, FALSE, FALSE);
                }
            }
        }
        let _cleanup = Cleanup {
            index: nic.index,
            entries: vec![(a, m32), (b, m25)],
        };

        let before = snapshot(nic);
        if !admin::can_write() {
            assert_eq!(
                SetProxyArpEntryToStack(a, m32, nic.index, TRUE, FALSE),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                SetProxyArpEntryToStack(a, m32, nic.index, FALSE, FALSE),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(CreateProxyArpEntry(a, m32, nic.index), ERROR_ACCESS_DENIED);
            assert_eq!(DeleteProxyArpEntry(a, m32, nic.index), ERROR_ACCESS_DENIED);
            assert_eq!(snapshot(nic), before);
        }

        let _admin = crate::advapi32::test_admin_token();
        assert_eq!(CreateProxyArpEntry(a, m32, nic.index), ERROR_SUCCESS);
        assert_eq!(
            SetProxyArpEntryToStack(b, m25, nic.index, TRUE, TRUE),
            ERROR_SUCCESS
        );
        let snap = snapshot(nic);
        assert_eq!(&snap[..2], &[(b, m25), (a, m32)]);
        let mut request = [0x280u32, nic.index, 0x300, 0x100, 1];
        let mut result = [0u32; MAX_ENTRIES_PER_INTERFACE * 3];
        let mut size = 4;
        let query = |req: &[u32; 5], buf: &mut [u32], size: &mut u32| unsafe {
            crate::misc::wsock32::WsControl(
                6, 0, req.as_ptr().cast(), &20, buf.as_mut_ptr().cast(), size,
            )
        };
        assert_eq!(query(&request, &mut result, &mut size), 0);
        assert_eq!(result[0] as usize, snap.len());
        request[4] = 0x101;
        size = 12 * result[0];
        assert_eq!(query(&request, &mut result, &mut size), 0);
        assert_eq!(&result[..6], &[1, b, m25, 1, a, m32]);

        assert_eq!(
            CreateProxyArpEntry(a, m32, nic.index),
            ERROR_NO_SYSTEM_RESOURCES
        );
        assert_eq!(DeleteProxyArpEntry(a, m32, nic.index), ERROR_SUCCESS);
        assert_eq!(
            DeleteProxyArpEntry(a, m32, nic.index),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            SetProxyArpEntryToStack(b, m25, nic.index, FALSE, FALSE),
            ERROR_SUCCESS
        );
        assert_eq!(snapshot(nic), before);
    }

    #[test]
    fn precedence_resolves_at_then_write_grant_before_tcpip_validation_and_keeps_delete_exact() {
        let state = Mutex::new(ProxyArpState::default());
        let eth = make_named_iface(
            "en4",
            4,
            IF_TYPE_ETHERNET_CSMACD,
            &[0x02, 0x00, 0x00, 0x00, 0x00, 0x04],
            vec![([10, 1, 2, 5], [255, 255, 255, 0], 24)],
        );
        let lo = make_named_iface(
            "lo0",
            1,
            IF_TYPE_SOFTWARE_LOOPBACK,
            &[],
            vec![([127, 0, 0, 1], [255, 0, 0, 0], 8)],
        );
        let m32 = ip([255, 255, 255, 255]);
        let m24 = ip([255, 255, 255, 0]);
        let bad_mask = ip([255, 0, 255, 0]);

        // Non-AT / unknown interface fails with ERROR_INVALID_PARAMETER before write check.
        assert_eq!(
            apply_live_to_state(
                &state,
                lo.index,
                ip([198, 51, 100, 1]),
                m24,
                true,
                || Ok(vec![lo.clone(), eth.clone()]),
                || 0,
                || false,
            ),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(
            apply_live_to_state(
                &state,
                99,
                ip([198, 51, 100, 1]),
                m24,
                true,
                || Ok(vec![lo.clone(), eth.clone()]),
                || 0,
                || false,
            ),
            ERROR_INVALID_PARAMETER
        );

        // On a valid AT interface, write grant (ERROR_ACCESS_DENIED) precedes tcpip add validation.
        for (addr, mask) in [
            (ip([198, 51, 100, 0]), bad_mask),
            (ip([198, 51, 100, 1]), m24),
            (ip([127, 0, 0, 1]), m32),
            (ip([224, 0, 0, 1]), m32),
            (ip([10, 1, 2, 5]), m32),
            (ip([10, 1, 2, 255]), m32),
        ] {
            assert_eq!(
                apply_live_to_state(
                    &state,
                    eth.index,
                    addr,
                    mask,
                    true,
                    || Ok(vec![lo.clone(), eth.clone()]),
                    || 0,
                    || false,
                ),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                apply_live_to_state(
                    &state,
                    eth.index,
                    addr,
                    mask,
                    false,
                    || Ok(vec![lo.clone(), eth.clone()]),
                    || 0,
                    || false,
                ),
                ERROR_ACCESS_DENIED
            );
        }

        // Exact-match delete after write grant: arbitrary invalid masks/addrs never mutate entries.
        let valid = (ip([198, 51, 100, 10]), m32);
        assert_eq!(
            apply_live_to_state(
                &state,
                eth.index,
                valid.0,
                valid.1,
                true,
                || Ok(vec![lo.clone(), eth.clone()]),
                || 0,
                || true,
            ),
            ERROR_SUCCESS
        );
        for (addr, mask) in [
            (valid.0, m24),
            (valid.0, bad_mask),
            (ip([127, 0, 0, 1]), m32),
            (ip([0, 0, 0, 0]), 0),
        ] {
            assert_eq!(
                apply_live_to_state(
                    &state,
                    eth.index,
                    addr,
                    mask,
                    false,
                    || Ok(vec![lo.clone(), eth.clone()]),
                    || 0,
                    || true,
                ),
                ERROR_INVALID_PARAMETER
            );
        }
        assert_eq!(snapshot_from_state(&state, &eth), vec![valid]);
        assert_eq!(
            apply_live_to_state(
                &state,
                eth.index,
                valid.0,
                valid.1,
                false,
                || Ok(vec![lo.clone(), eth.clone()]),
                || 0,
                || true,
            ),
            ERROR_SUCCESS
        );
        assert!(snapshot_from_state(&state, &eth).is_empty());

        // Live public wrapper precedence vs direct stack entry point for standard user.
        if !admin::can_write() {
            let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
            if let Some(nic) = ifaces.iter().find(|i| is_at_interface(i)) {
                // Public wrappers reject invalid wrapper inputs before reaching write check.
                assert_eq!(
                    CreateProxyArpEntry(ip([198, 51, 100, 1]), m24, nic.index),
                    ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    DeleteProxyArpEntry(ip([198, 51, 100, 1]), m24, nic.index),
                    ERROR_INVALID_PARAMETER
                );
                // Input passing public wrapper validation reaches SetProxyArpEntryToStack's write check.
                assert_eq!(
                    CreateProxyArpEntry(ip([198, 0, 100, 0]), bad_mask, nic.index),
                    ERROR_ACCESS_DENIED
                );
                // Direct SetProxyArpEntryToStack checks write grant before tcpip add validation.
                assert_eq!(
                    SetProxyArpEntryToStack(ip([198, 51, 100, 1]), m24, nic.index, TRUE, FALSE),
                    ERROR_ACCESS_DENIED
                );
                assert_eq!(
                    SetProxyArpEntryToStack(ip([198, 51, 100, 1]), m24, nic.index, FALSE, FALSE),
                    ERROR_ACCESS_DENIED
                );
            }
        }
    }

    #[test]
    fn prunes_departed_and_non_at_nics_to_reclaim_quota() {
        let state = Mutex::new(ProxyArpState::default());
        let m32 = ip([255, 255, 255, 255]);
        let nic_count = MAX_TOTAL_ENTRIES / MAX_ENTRIES_PER_INTERFACE;
        let mut live: Vec<HostInterface> = (0..nic_count)
            .map(|k| {
                make_named_iface(
                    &format!("en{}", 100 + k),
                    100 + k as u32,
                    IF_TYPE_ETHERNET_CSMACD,
                    &[0x02, 0x00, 0x00, 0x00, 0x01, k as u8],
                    vec![([10, 10, (k + 1) as u8, 1], [255, 255, 255, 0], 24)],
                )
            })
            .collect();
        for (k, nic) in live.iter().enumerate() {
            for j in 0..MAX_ENTRIES_PER_INTERFACE {
                let addr = ip([198, 51, k as u8, j as u8]);
                assert_eq!(
                    apply_to_state(&state, nic, addr, m32, true, || true),
                    ERROR_SUCCESS
                );
            }
        }
        assert_eq!(state.lock().unwrap().total, MAX_TOTAL_ENTRIES);

        // Degenerate empty live observation must not wipe entries.
        let obs = state.lock().unwrap().epoch;
        state.lock().unwrap().prune_live_interfaces(&[], obs);
        assert_eq!(state.lock().unwrap().total, MAX_TOTAL_ENTRIES);

        let extra_a = make_named_iface(
            "en200",
            200,
            IF_TYPE_ETHERNET_CSMACD,
            &[0x02, 0x00, 0x00, 0x00, 0x02, 0x00],
            vec![([10, 20, 0, 1], [255, 255, 255, 0], 24)],
        );
        let extra_b = make_named_iface(
            "en201",
            201,
            IF_TYPE_ETHERNET_CSMACD,
            &[0x02, 0x00, 0x00, 0x00, 0x02, 0x01],
            vec![([10, 21, 0, 1], [255, 255, 255, 0], 24)],
        );

        // Full quota blocks adding on extra_a while all 16 NICs are live.
        let mut with_extra_a = live.clone();
        with_extra_a.push(extra_a.clone());
        assert_eq!(
            apply_live_to_state(
                &state,
                extra_a.index,
                ip([203, 0, 113, 1]),
                m32,
                true,
                || Ok(with_extra_a.clone()),
                || 0,
                || true,
            ),
            ERROR_NO_SYSTEM_RESOURCES
        );

        // 1. NIC 0 departs -> its 256 entries are reclaimed and extra_a succeeds.
        live.remove(0);
        let mut after_depart = live.clone();
        after_depart.push(extra_a.clone());
        assert_eq!(
            apply_live_to_state(
                &state,
                extra_a.index,
                ip([203, 0, 113, 1]),
                m32,
                true,
                || Ok(after_depart.clone()),
                || 0,
                || true,
            ),
            ERROR_SUCCESS
        );
        assert_eq!(
            state.lock().unwrap().total,
            MAX_TOTAL_ENTRIES - MAX_ENTRIES_PER_INTERFACE + 1
        );

        // 2. Remaining NIC 0 loses IPv4 (becomes non-AT) -> its 256 entries are reclaimed
        // and do not resurrect if it later regains IPv4.
        let lost_v4_orig = live[0].clone();
        live[0].ipv4.clear();
        assert!(!is_at_interface(&live[0]));
        let mut after_non_at = live.clone();
        after_non_at.push(extra_a.clone());
        after_non_at.push(extra_b.clone());
        assert_eq!(
            apply_live_to_state(
                &state,
                extra_b.index,
                ip([203, 0, 113, 2]),
                m32,
                true,
                || Ok(after_non_at.clone()),
                || 0,
                || true,
            ),
            ERROR_SUCCESS
        );
        assert_eq!(
            state.lock().unwrap().total,
            MAX_TOTAL_ENTRIES - 2 * MAX_ENTRIES_PER_INTERFACE + 2
        );
        assert!(snapshot_from_state(&state, &lost_v4_orig).is_empty());
    }

    #[test]
    fn isolates_and_reclaims_reused_luids_by_stable_signature() {
        let state = Mutex::new(ProxyArpState::default());
        let m32 = ip([255, 255, 255, 255]);
        let a = ip([198, 51, 100, 10]);

        let nic_a = make_named_iface(
            "en5",
            12,
            IF_TYPE_ETHERNET_CSMACD,
            &[0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0x01],
            vec![([10, 5, 0, 1], [255, 255, 255, 0], 24)],
        );
        assert_eq!(
            apply_live_to_state(
                &state,
                nic_a.index,
                a,
                m32,
                true,
                || Ok(vec![nic_a.clone()]),
                || 0,
                || true,
            ),
            ERROR_SUCCESS
        );

        // Dynamic changes on the same NIC (flags/mtu/speed/counters/extra non-conflicting IPv4)
        // preserve the stable signature and entries.
        let mut nic_a_dynamic = nic_a.clone();
        nic_a_dynamic.flags = 0;
        nic_a_dynamic.mtu = 9000;
        nic_a_dynamic.speed = 1_000_000_000;
        nic_a_dynamic.counters[0] = 42;
        nic_a_dynamic.ipv4.push(HostIpv4 {
            addr: [10, 6, 0, 1],
            mask: [255, 255, 255, 0],
            prefix_len: 24,
        });
        assert_eq!(snapshot_from_state(&state, &nic_a_dynamic), vec![(a, m32)]);

        // Reused LUID with different name: isolated from snapshot and pruned on delete.
        let nic_diff_name = make_named_iface(
            "en6",
            12,
            IF_TYPE_ETHERNET_CSMACD,
            &[0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0x01],
            vec![([10, 5, 0, 1], [255, 255, 255, 0], 24)],
        );
        assert_eq!(nic_a.luid(), nic_diff_name.luid());
        assert!(snapshot_from_state(&state, &nic_diff_name).is_empty());
        assert_eq!(
            apply_live_to_state(
                &state,
                nic_diff_name.index,
                a,
                m32,
                false,
                || Ok(vec![nic_diff_name.clone()]),
                || 0,
                || true,
            ),
            ERROR_INVALID_PARAMETER
        );
        assert_eq!(state.lock().unwrap().total, 0);
        assert!(state.lock().unwrap().by_luid.is_empty());

        // Fill nic_a to per-interface cap, then replace with same name+LUID but different MAC.
        for j in 0..MAX_ENTRIES_PER_INTERFACE {
            let addr = ip([198, 51, 100, j as u8]);
            assert_eq!(
                apply_to_state(&state, &nic_a, addr, m32, true, || true),
                ERROR_SUCCESS
            );
        }
        assert_eq!(state.lock().unwrap().total, MAX_ENTRIES_PER_INTERFACE);

        let nic_diff_mac = make_named_iface(
            "en5",
            12,
            IF_TYPE_ETHERNET_CSMACD,
            &[0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0x02],
            vec![([10, 5, 0, 1], [255, 255, 255, 0], 24)],
        );
        assert_eq!(nic_a.luid(), nic_diff_mac.luid());
        assert!(snapshot_from_state(&state, &nic_diff_mac).is_empty());

        // Adding the same address on nic_diff_mac reclaims nic_a's full bucket and succeeds.
        assert_eq!(
            apply_live_to_state(
                &state,
                nic_diff_mac.index,
                a,
                m32,
                true,
                || Ok(vec![nic_diff_mac.clone()]),
                || 0,
                || true,
            ),
            ERROR_SUCCESS
        );
        assert_eq!(snapshot_from_state(&state, &nic_diff_mac), vec![(a, m32)]);
        assert_eq!(state.lock().unwrap().total, 1);
    }

    #[test]
    fn reconciles_stale_local_ip_conflicts_and_concurrent_stale_snapshots() {
        use std::cell::Cell;

        let state = Mutex::new(ProxyArpState::default());
        let m32 = ip([255, 255, 255, 255]);
        let m24 = ip([255, 255, 255, 0]);
        let eth = make_named_iface(
            "en2",
            2,
            IF_TYPE_ETHERNET_CSMACD,
            &[0x02, 0x00, 0x00, 0x00, 0x00, 0x02],
            vec![([10, 1, 2, 5], [255, 255, 255, 0], 24)],
        );

        let cover_host = (ip([198, 51, 100, 10]), m32);
        let cover_net = (ip([198, 51, 100, 0]), m24);
        let subnet_bcast = (ip([172, 16, 4, 63]), m32);
        let class_bcast = (ip([172, 16, 255, 255]), m32);
        let keep = (ip([203, 0, 113, 7]), m32);

        for &(addr, mask) in &[cover_host, cover_net, subnet_bcast, class_bcast, keep] {
            assert_eq!(
                apply_to_state(&state, &eth, addr, mask, true, || true),
                ERROR_SUCCESS
            );
        }
        assert_eq!(state.lock().unwrap().total, 5);

        // Local IPv4 changes make 4 entries conflict (covered host/net, subnet bcast, class bcast).
        let mut eth_updated = eth.clone();
        eth_updated.ipv4.push(HostIpv4 {
            addr: [198, 51, 100, 10],
            mask: [255, 255, 255, 0],
            prefix_len: 24,
        });
        eth_updated.ipv4.push(HostIpv4 {
            addr: [172, 16, 4, 9],
            mask: [255, 255, 255, 192],
            prefix_len: 26,
        });

        // Read-only snapshot immediately hides conflicts without mutating state.
        assert_eq!(snapshot_from_state(&state, &eth_updated), vec![keep]);
        assert_eq!(state.lock().unwrap().total, 5);

        // Reliable live prune physically removes conflicts and updates quota.
        let fresh_obs = state.lock().unwrap().epoch;
        state
            .lock()
            .unwrap()
            .prune_live_interfaces(&[eth_updated.clone()], fresh_obs);
        assert_eq!(snapshot_from_state(&state, &eth_updated), vec![keep]);
        assert_eq!(state.lock().unwrap().total, 1);

        // Concurrent stale observation captured before `new_nic` was added must NOT prune `new_nic`.
        let stale_obs = state.lock().unwrap().epoch;
        let new_nic = make_named_iface(
            "en9",
            9,
            IF_TYPE_ETHERNET_CSMACD,
            &[0x02, 0x00, 0x00, 0x00, 0x00, 0x09],
            vec![([10, 9, 0, 1], [255, 255, 255, 0], 24)],
        );
        let new_entry = (ip([203, 0, 113, 9]), m32);
        assert_eq!(
            apply_to_state(&state, &new_nic, new_entry.0, new_entry.1, true, || true),
            ERROR_SUCCESS
        );
        assert_eq!(state.lock().unwrap().total, 2);

        state
            .lock()
            .unwrap()
            .prune_live_interfaces(&[eth_updated.clone()], stale_obs);
        assert_eq!(snapshot_from_state(&state, &new_nic), vec![new_entry]);
        assert_eq!(state.lock().unwrap().total, 2);

        // Observation captured strictly after `new_nic` was added DOES prune departed `new_nic`.
        let after_obs = state.lock().unwrap().epoch;
        state
            .lock()
            .unwrap()
            .prune_live_interfaces(&[eth_updated.clone()], after_obs);
        assert!(snapshot_from_state(&state, &new_nic).is_empty());
        assert_eq!(state.lock().unwrap().total, 1);

        // Concurrent guest v4 epoch bump mid-enumeration forces retry instead of committing stale add.
        let calls = Cell::new(0u32);
        let v4_ver = Cell::new(10u64);
        let conflict_ip = ip([198, 51, 100, 50]);
        let mut eth_with_conflict = eth.clone();
        eth_with_conflict.ipv4.push(HostIpv4 {
            addr: [198, 51, 100, 50],
            mask: [255, 255, 255, 0],
            prefix_len: 24,
        });
        let rc = apply_live_to_state(
            &state,
            eth.index,
            conflict_ip,
            m32,
            true,
            || {
                let n = calls.get();
                calls.set(n + 1);
                if n == 0 {
                    // Simulate AddIPAddress landing after stale enumeration began.
                    v4_ver.set(11);
                    Ok(vec![eth.clone()])
                } else {
                    Ok(vec![eth_with_conflict.clone()])
                }
            },
            || v4_ver.get(),
            || true,
        );
        assert_eq!(rc, ERROR_INVALID_PARAMETER);
        assert_eq!(calls.get(), 2);
        assert_eq!(snapshot_from_state(&state, &eth), vec![keep]);

        // Stale guest v4 add reconciliation (when epoch already moved on after a delete)
        // falls back to live state instead of deleting a newer valid entry.
        let resurrected_ok = (ip([203, 0, 113, 50]), m32);
        assert_eq!(
            apply_to_state(&state, &eth, resurrected_ok.0, resurrected_ok.1, true, || true),
            ERROR_SUCCESS
        );
        reconcile_guest_ipv4_added_in_state(
            &state,
            eth.luid(),
            &HostIpv4 {
                addr: [203, 0, 113, 50],
                mask: [255, 255, 255, 0],
                prefix_len: 24,
            },
            1,       // stale expected epoch
            || 2,    // current epoch moved past delete
            || Ok(vec![eth.clone()]),
        );
        assert_eq!(snapshot_from_state(&state, &eth), vec![resurrected_ok, keep]);

        // Removing the last guest IPv4 (making the adapter non-AT) prunes its bucket via live reconcile.
        let mut eth_no_v4 = eth.clone();
        eth_no_v4.ipv4.clear();
        reconcile_after_guest_ipv4_remove_in_state(
            &state,
            eth.luid(),
            || 3,
            || Ok(vec![eth_no_v4.clone()]),
        );
        assert!(snapshot_from_state(&state, &eth).is_empty());
        assert_eq!(state.lock().unwrap().total, 0);
    }

    #[test]
    fn live_guest_v4_mutations_reconcile_proxy_arp_entries() {
        let ifaces = try_enumerate_host_interfaces().expect("host interfaces");
        let Some(nic) = ifaces.iter().find(|i| is_at_interface(i)) else {
            return;
        };
        let m32 = ip([255, 255, 255, 255]);
        let m24 = ip([255, 255, 255, 0]);
        let candidates = [
            ([198, 51, 100, 41], [198, 51, 100, 127], [203, 0, 113, 42]),
            ([203, 0, 113, 41], [203, 0, 113, 127], [192, 0, 2, 42]),
            ([192, 0, 2, 41], [192, 0, 2, 127], [198, 51, 100, 42]),
        ];
        let Some((a_octets, bcast25_octets, keep_octets)) =
            candidates.into_iter().find(|&(a, bc, k)| {
                let unused =
                    |oct: [u8; 4]| !ifaces.iter().any(|i| i.ipv4.iter().any(|v| v.addr == oct));
                unused(a)
                    && unused(bc)
                    && unused(k)
                    && validate_add_entry(nic, ip(a), m32).is_ok()
                    && validate_add_entry(nic, ip(bc), m32).is_ok()
                    && validate_add_entry(nic, ip(k), m32).is_ok()
            })
        else {
            return;
        };
        let a = ip(a_octets);
        let bcast25 = ip(bcast25_octets);
        let keep = ip(keep_octets);

        struct Cleanup {
            index: u32,
            luid: u64,
            nte_ctx: u32,
            unicast_addr: Option<[u8; 4]>,
            entries: Vec<(u32, u32)>,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _admin = crate::advapi32::test_admin_token();
                if self.nte_ctx != 0 {
                    let _ = DeleteIPAddress(self.nte_ctx);
                }
                if let Some(addr) = self.unicast_addr {
                    let _ = admin::delete_guest_unicast_v4(self.luid, addr);
                }
                for &(addr, mask) in &self.entries {
                    let _ = SetProxyArpEntryToStack(addr, mask, self.index, FALSE, FALSE);
                }
            }
        }

        let before = snapshot(nic);
        let _admin = crate::advapi32::test_admin_token();
        let mut cleanup = Cleanup {
            index: nic.index,
            luid: nic.luid(),
            nte_ctx: 0,
            unicast_addr: None,
            entries: vec![(a, m32), (bcast25, m32), (keep, m32)],
        };

        // 1. AddIPAddress prunes conflicting entries and DeleteIPAddress does not resurrect them.
        assert_eq!(CreateProxyArpEntry(keep, m32, nic.index), ERROR_SUCCESS);
        assert_eq!(CreateProxyArpEntry(a, m32, nic.index), ERROR_SUCCESS);
        assert!(snapshot(nic).contains(&(a, m32)));
        assert!(snapshot(nic).contains(&(keep, m32)));

        let mut ctx = 0u32;
        let mut inst = 0u32;
        assert_eq!(
            unsafe { AddIPAddress(a, m24, nic.index, &mut ctx, &mut inst) },
            ERROR_SUCCESS
        );
        cleanup.nte_ctx = ctx;
        assert!(!snapshot(nic).contains(&(a, m32)));
        assert!(snapshot(nic).contains(&(keep, m32)));

        assert_eq!(DeleteIPAddress(ctx), ERROR_SUCCESS);
        cleanup.nte_ctx = 0;
        assert!(!snapshot(nic).contains(&(a, m32)));
        assert!(snapshot(nic).contains(&(keep, m32)));

        // 2. create_guest_unicast_v4 / update_guest_unicast_v4 reconcile local IP and mask broadcast.
        assert_eq!(CreateProxyArpEntry(a, m32, nic.index), ERROR_SUCCESS);
        assert_eq!(CreateProxyArpEntry(bcast25, m32, nic.index), ERROR_SUCCESS);
        assert_eq!(
            admin::create_guest_unicast_v4(
                nic.luid(),
                HostIpv4 {
                    addr: a_octets,
                    mask: [255, 255, 255, 192],
                    prefix_len: 26,
                }
            ),
            ERROR_SUCCESS
        );
        cleanup.unicast_addr = Some(a_octets);
        assert!(!snapshot(nic).contains(&(a, m32)));
        assert!(snapshot(nic).contains(&(bcast25, m32)));
        assert!(snapshot(nic).contains(&(keep, m32)));

        admin::update_guest_unicast_v4(
            nic.luid(),
            HostIpv4 {
                addr: a_octets,
                mask: [255, 255, 255, 128],
                prefix_len: 25,
            },
        );
        assert!(!snapshot(nic).contains(&(bcast25, m32)));
        assert!(snapshot(nic).contains(&(keep, m32)));

        assert_eq!(
            admin::delete_guest_unicast_v4(nic.luid(), a_octets),
            ERROR_SUCCESS
        );
        cleanup.unicast_addr = None;
        assert!(!snapshot(nic).contains(&(bcast25, m32)));
        assert_eq!(DeleteProxyArpEntry(keep, m32, nic.index), ERROR_SUCCESS);
        assert_eq!(snapshot(nic), before);
    }
}
