//! Process-local IPv4 packet-filter interface lifetime and shared engine state.
//!
//! # ABI and behavioral evidence
//! - Win64 LLP64 signatures and constants from SDK `fltdefs.h` (`INTERFACE_HANDLE`,
//!   `FILTER_HANDLE`, `PFFORWARD_ACTION`, `PFADDRESSTYPE`, `PFERROR_*`).
//! - Verified read-only against historical Microsoft Server 2003 SP2
//!   `iphlpapi.dll` (`5.2.3790.3959`, MSDL `45D70A6C1a000`, SHA-256
//!   `b06bd927f69fb96f0e75387999a66e4ddccbdf52c0bd4240f89b80275d067afb`) with
//!   matched `iphlpapi.pdb` (`0866A81A177C468996BF120F8C3E1FCE2`):
//!   - `_PfCreateInterface@24` -> `InterfaceContainer::AddInterface` (`0x114dc`)
//!   - `_PfDeleteInterface@4` -> `InterfaceContainer::DeleteInterface` (`0x10f8d`)
//!   - `_PfBindInterfaceToIPAddress@12` -> `PacketFilterInterface::BindByAddress` (`0x0ff26`)
//!   - `_PfBindInterfaceToIndex@16` -> `PacketFilterInterface::_CommonBind` (`0x10883`)
//!   - `_PfUnBindInterface@4` -> `PacketFilterInterface::UnBindInterface` (`0x10908`)
//! - Strictly process-local offline state: binding only performs read-only host
//!   interface queries via `try_enumerate_host_interfaces()` / `admin::interface()`
//!   and never modifies host networking or generates host traffic.

use super::*;
use crate::misc::mswsock::storage::{read, writable};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

pub(super) const ERROR_ALREADY_ASSIGNED: u32 = 85;
pub(super) const ERROR_MAPPED_ALIGNMENT: u32 = 1132;
pub(super) const PFERROR_NO_PF_INTERFACE: u32 = 23000;
pub(super) const PFERROR_NO_FILTERS_GIVEN: u32 = 23001;
pub(super) const PFERROR_BUFFER_TOO_SMALL: u32 = 23002;
pub(super) const ERROR_IPV6_NOT_IMPLEMENTED: u32 = 23003;

pub(super) const PF_ACTION_FORWARD: u32 = 0;
pub(super) const PF_ACTION_DROP: u32 = 1;

pub(super) const PF_IPV4: u32 = 0;
pub(super) const PF_IPV6: u32 = 1;

const MAX_INTERFACES: usize = 512;
pub(super) const MAX_FILTERS_PER_IFACE: usize = 1024;
pub(super) const MAX_FRAG_CACHE_ENTRIES: usize = 64;

const IFACE_HANDLE_BASE: usize = 0x5046_0001_0000_0010;
const FILTER_HANDLE_BASE: usize = 0x5046_0002_0000_0010;
const HANDLE_STRIDE: usize = 0x10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PfBinding {
    pub(super) if_index: u32,
    pub(super) ip: [u8; 4],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PfFilter {
    pub(super) handle: usize,
    pub(super) flags: u32,
    pub(super) rule: u32,
    pub(super) src_addr: [u8; 4],
    pub(super) src_mask: [u8; 4],
    pub(super) dst_addr: [u8; 4],
    pub(super) dst_mask: [u8; 4],
    pub(super) protocol: u32,
    pub(super) late_bound: u32,
    pub(super) src_port: u16,
    pub(super) dst_port: u16,
    pub(super) src_port_high: u16,
    pub(super) dst_port_high: u16,
    pub(super) packets_filtered: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FragCacheKey {
    pub(super) src_ip: [u8; 4],
    pub(super) dst_ip: [u8; 4],
    pub(super) ip_id: u16,
    pub(super) protocol: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CachedTransport {
    pub(super) src_port_wire: u16,
    pub(super) dst_port_wire: u16,
    pub(super) tcp_established: bool,
    pub(super) tcp_pure_syn: bool,
    pub(super) icmp_type: u8,
    pub(super) icmp_code: u8,
    pub(super) has_ports: bool,
    pub(super) has_icmp: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct FragCacheEntry {
    pub(super) key: FragCacheKey,
    pub(super) transport: CachedTransport,
}

pub(super) struct PfInterface {
    pub(super) handle: usize,
    pub(super) name: u32,
    pub(super) in_action: u32,
    pub(super) out_action: u32,
    pub(super) use_log: bool,
    pub(super) log_id: Option<u64>,
    pub(super) binding: Option<PfBinding>,
    pub(super) in_filters: Vec<PfFilter>,
    pub(super) out_filters: Vec<PfFilter>,
    pub(super) gf_fragments: u32,
    pub(super) gf_stronghost: u32,
    pub(super) gf_fragcache: u32,
    pub(super) in_drops: u32,
    pub(super) out_drops: u32,
    pub(super) frag_drops: u32,
    pub(super) spoof_drops: u32,
    pub(super) syn_drops: i64,
    pub(super) total_logged: i64,
    pub(super) lost_log_entries: u32,
    pub(super) frag_cache: Vec<FragCacheEntry>,
}

pub(super) struct PfLogBuffer {
    pub(super) owner: crate::kernel32::memory::GuestReservation,
    pub(super) ptr: usize,
    pub(super) size: u32,
    pub(super) threshold: u32,
    pub(super) max_entries: u32,
    pub(super) logged_entries: u32,
    pub(super) lost_entries: u32,
    pub(super) size_used: u32,
}

pub(super) struct PfLog {
    pub(super) id: u64,
    pub(super) event: Option<Arc<crate::handles::Event>>,
    pub(super) buffer: Option<PfLogBuffer>,
}

pub(super) struct PfEngine {
    next_iface_handle: usize,
    next_filter_handle: usize,
    next_log_id: u64,
    pub(super) interfaces: HashMap<usize, PfInterface>,
    pub(super) log: Option<PfLog>,
}

impl PfEngine {
    fn new() -> Self {
        Self {
            next_iface_handle: IFACE_HANDLE_BASE,
            next_filter_handle: FILTER_HANDLE_BASE,
            next_log_id: 1,
            interfaces: HashMap::new(),
            log: None,
        }
    }

    fn alloc_iface_handle(&mut self) -> Option<usize> {
        let handle = self.next_iface_handle;
        self.next_iface_handle = handle.checked_add(HANDLE_STRIDE)?;
        Some(handle)
    }

    pub(super) fn alloc_filter_handle(&mut self) -> Option<usize> {
        let handle = self.next_filter_handle;
        self.next_filter_handle = handle.checked_add(HANDLE_STRIDE)?;
        Some(handle)
    }

    pub(super) fn alloc_log_id(&mut self) -> u64 {
        let id = self.next_log_id;
        self.next_log_id = self.next_log_id.wrapping_add(1).max(1);
        id
    }
}

static PF_ENGINE: LazyLock<Mutex<PfEngine>> = LazyLock::new(|| Mutex::new(PfEngine::new()));

pub(super) fn with_engine<R>(f: impl FnOnce(&mut PfEngine) -> R) -> R {
    let mut guard = PF_ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard)
}

pub(super) unsafe extern "win64" fn PfCreateInterface(
    name: u32,
    inbound: u32,
    outbound: u32,
    use_log: BOOL,
    must_be_unique: BOOL,
    output: *mut usize,
) -> u32 {
    if inbound > PF_ACTION_DROP || outbound > PF_ACTION_DROP || writable(output, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let result = with_engine(|engine| {
        if engine.interfaces.len() >= MAX_INTERFACES {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        if must_be_unique != FALSE && engine.interfaces.values().any(|i| i.name == name) {
            return Err(err::ERROR_ALREADY_EXISTS);
        }
        let Some(handle) = engine.alloc_iface_handle() else {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        };
        let log_enabled = use_log != FALSE;
        let log_id = if log_enabled {
            engine.log.as_ref().map(|l| l.id)
        } else {
            None
        };
        engine.interfaces.insert(
            handle,
            PfInterface {
                handle,
                name,
                in_action: inbound,
                out_action: outbound,
                use_log: log_enabled,
                log_id,
                binding: None,
                in_filters: Vec::new(),
                out_filters: Vec::new(),
                gf_fragments: 0,
                gf_stronghost: 0,
                gf_fragcache: 0,
                in_drops: 0,
                out_drops: 0,
                frag_drops: 0,
                spoof_drops: 0,
                syn_drops: 0,
                total_logged: 0,
                lost_log_entries: 0,
                frag_cache: Vec::new(),
            },
        );
        Ok(handle)
    });
    match result {
        Ok(handle) => {
            output.write_unaligned(handle);
            ERROR_SUCCESS
        }
        Err(code) => code,
    }
}

pub(super) extern "win64" fn PfDeleteInterface(handle: usize) -> u32 {
    if handle == 0 || handle == usize::MAX {
        return PFERROR_NO_PF_INTERFACE;
    }
    with_engine(|engine| {
        if engine.interfaces.remove(&handle).is_some() {
            ERROR_SUCCESS
        } else {
            PFERROR_NO_PF_INTERFACE
        }
    })
}

pub(super) extern "win64" fn PfUnBindInterface(handle: usize) -> u32 {
    if handle == 0 || handle == usize::MAX {
        return PFERROR_NO_PF_INTERFACE;
    }
    with_engine(|engine| {
        let Some(iface) = engine.interfaces.get_mut(&handle) else {
            return PFERROR_NO_PF_INTERFACE;
        };
        if iface.binding.is_none() {
            return ERROR_INVALID_PARAMETER;
        }
        iface.binding = None;
        ERROR_SUCCESS
    })
}

pub(super) unsafe extern "win64" fn PfBindInterfaceToIPAddress(
    handle: usize,
    family: u32,
    address: *const u8,
) -> u32 {
    match family {
        PF_IPV4 => {}
        PF_IPV6 => return ERROR_IPV6_NOT_IMPLEMENTED,
        _ => return ERROR_INVALID_PARAMETER,
    }
    let Ok(ip) = read(address.cast::<[u8; 4]>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let host_ifaces = match try_enumerate_host_interfaces() {
        Ok(list) => list,
        Err(code) => return code,
    };
    let Some(matched_index) = host_ifaces
        .iter()
        .find(|row| row.ipv4.iter().any(|a| a.addr == ip))
        .map(|row| row.index)
    else {
        return err::ERROR_NOT_FOUND;
    };
    with_engine(|engine| {
        let Some(iface) = engine.interfaces.get_mut(&handle) else {
            return PFERROR_NO_PF_INTERFACE;
        };
        if iface.binding.is_some() {
            return ERROR_INVALID_PARAMETER;
        }
        iface.binding = Some(PfBinding {
            if_index: matched_index,
            ip,
        });
        ERROR_SUCCESS
    })
}

pub(super) unsafe extern "win64" fn PfBindInterfaceToIndex(
    handle: usize,
    index: u32,
    family: u32,
    link_address: *const u8,
) -> u32 {
    let link_ip = if link_address.is_null() {
        None
    } else {
        match family {
            PF_IPV4 => {}
            PF_IPV6 => return ERROR_IPV6_NOT_IMPLEMENTED,
            _ => return ERROR_INVALID_PARAMETER,
        }
        let Ok(ip) = read(link_address.cast::<[u8; 4]>()) else {
            return ERROR_INVALID_PARAMETER;
        };
        Some(ip)
    };
    if family == PF_IPV6 {
        return ERROR_IPV6_NOT_IMPLEMENTED;
    }
    if family != PF_IPV4 {
        return ERROR_INVALID_PARAMETER;
    }
    let host_iface = match admin::interface(index) {
        Ok(row) => row,
        Err(code) => return code,
    };
    let bound_ip = host_iface
        .ipv4
        .first()
        .map(|a| a.addr)
        .or(link_ip)
        .unwrap_or([0; 4]);
    with_engine(|engine| {
        let Some(iface) = engine.interfaces.get_mut(&handle) else {
            return PFERROR_NO_PF_INTERFACE;
        };
        if iface.binding.is_some() {
            return ERROR_INVALID_PARAMETER;
        }
        iface.binding = Some(PfBinding {
            if_index: host_iface.index,
            ip: bound_ip,
        });
        ERROR_SUCCESS
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_interface_lifecycle_and_binding() {
        unsafe {
            let mut bytes = [0x5au8; 16];
            let output = bytes.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(
                PfCreateInterface(0x9001, 0, 2, FALSE, TRUE, output),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(bytes, [0x5a; 16]);

            assert_eq!(
                PfCreateInterface(0x9001, PF_ACTION_FORWARD, PF_ACTION_DROP, FALSE, TRUE, output),
                ERROR_SUCCESS
            );
            assert_eq!(bytes[0], 0x5a);
            let h1 = output.read_unaligned();
            assert!(h1 >= IFACE_HANDLE_BASE);

            // Unique name conflict when bMustBeUnique == TRUE.
            let mut h_dup = 0xdead_beefusize;
            assert_eq!(
                PfCreateInterface(0x9001, PF_ACTION_FORWARD, PF_ACTION_DROP, FALSE, TRUE, &mut h_dup),
                err::ERROR_ALREADY_EXISTS
            );
            assert_eq!(h_dup, 0xdead_beef);

            // Non-unique name succeeds when bMustBeUnique == FALSE.
            let mut h2 = 0usize;
            assert_eq!(
                PfCreateInterface(0x9001, PF_ACTION_FORWARD, PF_ACTION_FORWARD, FALSE, FALSE, &mut h2),
                ERROR_SUCCESS
            );
            assert_ne!(h1, h2);

            // IPv6 bind rejected with ERROR_IPV6_NOT_IMPLEMENTED.
            let ip_lo = [127, 0, 0, 1u8];
            assert_eq!(
                PfBindInterfaceToIPAddress(h1, PF_IPV6, ip_lo.as_ptr()),
                ERROR_IPV6_NOT_IMPLEMENTED
            );

            // Unbound unbind rejected with ERROR_INVALID_PARAMETER.
            assert_eq!(PfUnBindInterface(h1), ERROR_INVALID_PARAMETER);

            // Non-local IP rejected with ERROR_NOT_FOUND.
            let ip_bogus = [203, 0, 113, 254u8];
            assert_eq!(
                PfBindInterfaceToIPAddress(h1, PF_IPV4, ip_bogus.as_ptr()),
                err::ERROR_NOT_FOUND
            );

            // Local loopback IPv4 bind succeeds; double-bind rejected; unbind succeeds.
            assert_eq!(
                PfBindInterfaceToIPAddress(h1, PF_IPV4, ip_lo.as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                PfBindInterfaceToIPAddress(h1, PF_IPV4, ip_lo.as_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(PfUnBindInterface(h1), ERROR_SUCCESS);
            assert_eq!(PfUnBindInterface(h1), ERROR_INVALID_PARAMETER);

            // Invalid index 0 rejected; valid loopback index with NULL LinkIPAddress succeeds.
            assert_eq!(
                PfBindInterfaceToIndex(h1, 0, PF_IPV4, ip_lo.as_ptr()),
                ERROR_INVALID_PARAMETER
            );
            let lo_idx = try_enumerate_host_interfaces()
                .unwrap()
                .into_iter()
                .find(|i| i.ipv4.iter().any(|a| a.addr == ip_lo))
                .expect("loopback interface")
                .index;
            assert_eq!(
                PfBindInterfaceToIndex(h1, lo_idx, PF_IPV4, std::ptr::null()),
                ERROR_SUCCESS
            );
            assert_eq!(PfUnBindInterface(h1), ERROR_SUCCESS);

            // Invalid, NULL, usize::MAX, and unrelated kernel Event handles are rejected.
            assert_eq!(PfDeleteInterface(0), PFERROR_NO_PF_INTERFACE);
            assert_eq!(PfUnBindInterface(usize::MAX), PFERROR_NO_PF_INTERFACE);
            let event = crate::handles::insert(std::sync::Arc::new(crate::handles::Event::new(
                false, false, None,
            )));
            assert_eq!(PfDeleteInterface(event as usize), PFERROR_NO_PF_INTERFACE);
            assert_eq!(PfUnBindInterface(event as usize), PFERROR_NO_PF_INTERFACE);
            assert!(crate::handles::close(event));

            // Clean delete and use-after-delete rejection.
            assert_eq!(PfDeleteInterface(h1), ERROR_SUCCESS);
            assert_eq!(PfDeleteInterface(h1), PFERROR_NO_PF_INTERFACE);
            assert_eq!(PfDeleteInterface(h2), ERROR_SUCCESS);
        }
    }
}
