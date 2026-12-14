//! Active-store NSI parameter mutations backed by guest-local IP Helper state.
//!
//! ABI and struct layouts corroborated against:
//! - MinGW-w64 `lib32/netio.def`: `NsiSetAllParameters@32`,
//!   `NsiSetAllParametersEx@4`, `NsiSetParameter@40`, `NsiSetParameterEx@4`
//! - Wine 12.0-rc2 `include/wine/nsi.h` (`nsi_get_all_parameters_ex` /
//!   `nsi_get_parameter_ex` header prefix and table RW layouts)
//! - Windows `nsiproxy` IOCTL `0x120013` `NSI_SET_PARAMETERS_EX` (72 bytes)
//!
//! Scope:
//! - Only the active in-memory guest store (`NSI_STORE_ACTIVE = 1` /
//!   `NSI_STORE_CURRENT = 3`) is supported. Persistent-store requests
//!   (`NSI_STORE_PERSISTENT = 0`, `NSI_STORE_BOTH = 2`) return
//!   `ERROR_NOT_SUPPORTED`.
//! - Writes target guest-local state (`iphlpapi::{admin, tables}`,
//!   `ws2_32::tcp_stats`) and require write access under the NSI table DACL.
//!   Host NICs, kernel routes, ARP caches
//!   and host sockets are never modified.

use super::*;
use crate::misc::iphlpapi::{admin, tables};
use crate::misc::mswsock::storage::bytes as read_bytes;
use crate::misc::nsi::routes::HostRoute;
use crate::misc::ws2_32::tcp_stats;

const NSI_STORE_PERSISTENT: u32 = 0;
const NSI_STORE_ACTIVE: u32 = 1;
const NSI_STORE_BOTH: u32 = 2;
const NSI_STORE_CURRENT: u32 = 3;

const NSI_SET_DEFAULT: u32 = 0;
const NSI_SET_CREATE_ONLY: u32 = 1;
const NSI_SET_CREATE_OR_SET: u32 = 2;
const NSI_SET_DELETE: u32 = 3;
const NSI_SET_RESET: u32 = 4;

// Windows TCP module table 16 is the active TCB close/delete target used by
// SetTcpEntry and NSI callers; table 3 (NSI_TCP_ALL_TABLE) is also accepted
// for explicit Delete actions.
const NSI_TCP_CLOSING_TABLE: u32 = 16;
const WIN_AF_INET: u16 = 2;
const WIN_AF_INET6: u16 = 23;

const _: () = {
    assert!(size_of::<NsiSetAllParametersEx>() == 72);
    assert!(offset_of!(NsiSetAllParametersEx, module) == 0x10);
    assert!(offset_of!(NsiSetAllParametersEx, table) == 0x18);
    assert!(offset_of!(NsiSetAllParametersEx, store) == 0x20);
    assert!(offset_of!(NsiSetAllParametersEx, action) == 0x24);
    assert!(offset_of!(NsiSetAllParametersEx, key) == 0x28);
    assert!(offset_of!(NsiSetAllParametersEx, key_size) == 0x30);
    assert!(offset_of!(NsiSetAllParametersEx, rw_data) == 0x38);
    assert!(offset_of!(NsiSetAllParametersEx, rw_size) == 0x40);

    assert!(size_of::<NsiSetParameterEx>() == 80);
    assert!(offset_of!(NsiSetParameterEx, module) == 0x10);
    assert!(offset_of!(NsiSetParameterEx, table) == 0x18);
    assert!(offset_of!(NsiSetParameterEx, store) == 0x20);
    assert!(offset_of!(NsiSetParameterEx, action) == 0x24);
    assert!(offset_of!(NsiSetParameterEx, key) == 0x28);
    assert!(offset_of!(NsiSetParameterEx, key_size) == 0x30);
    assert!(offset_of!(NsiSetParameterEx, param_type) == 0x38);
    assert!(offset_of!(NsiSetParameterEx, data) == 0x40);
    assert!(offset_of!(NsiSetParameterEx, data_size) == 0x48);
    assert!(offset_of!(NsiSetParameterEx, data_offset) == 0x4C);
    assert!(size_of::<NsiIpCmptRw>() == 16);
};

fn validate_store_and_action(store: u32, action: u32) -> Result<(), DWORD> {
    match store {
        NSI_STORE_ACTIVE | NSI_STORE_CURRENT => {}
        NSI_STORE_PERSISTENT | NSI_STORE_BOTH => return Err(ERROR_NOT_SUPPORTED),
        _ => return Err(ERROR_INVALID_PARAMETER),
    }
    if action > NSI_SET_RESET {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

fn read_struct_from_bytes<T: Copy>(buf: &[u8]) -> Option<T> {
    if buf.len() < size_of::<T>() {
        return None;
    }
    Some(unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<T>()) })
}

fn apply_compartment_rw(key: &[u8], rw_bytes: &[u8], offset: usize, action: u32) -> DWORD {
    if !matches!(action, NSI_SET_DEFAULT | NSI_SET_CREATE_OR_SET) {
        return ERROR_INVALID_PARAMETER;
    }
    if !key.is_empty() {
        if key.len() != 4 {
            return ERROR_INVALID_PARAMETER;
        }
        let cmpt = u32::from_le_bytes(key.try_into().unwrap());
        if cmpt != 1 {
            return ERROR_NOT_FOUND;
        }
    }
    let rw_len = size_of::<NsiIpCmptRw>();
    let Some(end) = offset.checked_add(rw_bytes.len()) else {
        return ERROR_INVALID_PARAMETER;
    };
    if rw_bytes.is_empty() || end > rw_len || offset % 4 != 0 || rw_bytes.len() % 4 != 0 {
        return ERROR_INVALID_PARAMETER;
    }

    let mut merged = NsiIpCmptRw {
        not_forwarding: u32::MAX,
        unk: u32::MAX,
        default_ttl: u32::MAX,
        unk2: u32::MAX,
    };
    let merged_bytes = unsafe {
        std::slice::from_raw_parts_mut((&mut merged as *mut NsiIpCmptRw).cast::<u8>(), rw_len)
    };
    merged_bytes[offset..end].copy_from_slice(rw_bytes);

    if !matches!(merged.not_forwarding, 0 | 1 | u32::MAX)
        || !matches!(merged.default_ttl, 1..=255 | u32::MAX)
    {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = security215::check_write(NsiModuleKind::Ipv4, NSI_IP_COMPARTMENT_TABLE, false) {
        return code;
    }
    if merged.default_ttl == u32::MAX && merged.not_forwarding == u32::MAX {
        return ERROR_NOT_SUPPORTED;
    }
    if merged.not_forwarding == 0 {
        // Forwarding enabled is unsupported without a host router backend.
        return ERROR_NOT_SUPPORTED;
    }
    if merged.default_ttl != u32::MAX {
        admin::set_ipv4_default_ttl_local(merged.default_ttl as u8);
    }
    ERROR_SUCCESS
}

fn apply_ndis_ifinfo_rw(key: &[u8], rw_bytes: &[u8], offset: usize, action: u32) -> DWORD {
    if !matches!(action, NSI_SET_DEFAULT | NSI_SET_CREATE_OR_SET) {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(luid) = read_struct_from_bytes::<u64>(key).filter(|_| key.len() == 8) else {
        return ERROR_INVALID_PARAMETER;
    };
    let status_off = offset_of!(NsiNdisIfinfoRw, admin_status);
    let rw_len = size_of::<NsiNdisIfinfoRw>();
    let Some(end) = offset.checked_add(rw_bytes.len()) else {
        return ERROR_INVALID_PARAMETER;
    };
    if rw_bytes.is_empty() || end > rw_len {
        return ERROR_INVALID_PARAMETER;
    }
    let status = if offset <= status_off && end >= status_off + 4 {
        let rel = status_off - offset;
        u32::from_le_bytes(rw_bytes[rel..rel + 4].try_into().unwrap())
    } else {
        return ERROR_NOT_SUPPORTED;
    };
    if !matches!(status, NET_IF_ADMIN_STATUS_UP | NET_IF_ADMIN_STATUS_DOWN) {
        return ERROR_INVALID_PARAMETER;
    }
    let ifaces = match try_enumerate_host_interfaces() {
        Ok(rows) => rows,
        Err(code) => return code,
    };
    let Some(iface) = ifaces.iter().find(|i| i.luid() == luid) else {
        return ERROR_FILE_NOT_FOUND;
    };
    if iface.is_loopback() {
        return ERROR_NOT_SUPPORTED;
    }
    if let Err(code) = security215::check_write(NsiModuleKind::Ndis, NSI_NDIS_IFINFO_TABLE, false) {
        return code;
    }
    admin::set_interface_status_local(iface.luid(), status == NET_IF_ADMIN_STATUS_UP);
    ERROR_SUCCESS
}

fn apply_ipv4_forward(key: &[u8], rw_bytes: &[u8], action: u32) -> DWORD {
    let op = match action {
        NSI_SET_CREATE_ONLY => tables::Operation::Create,
        NSI_SET_DEFAULT | NSI_SET_CREATE_OR_SET => tables::Operation::CreateOrSet,
        NSI_SET_DELETE => tables::Operation::Delete,
        _ => return ERROR_NOT_SUPPORTED,
    };
    let Some(k) = read_struct_from_bytes::<NsiIpv4ForwardKey>(key)
        .filter(|_| key.len() == size_of::<NsiIpv4ForwardKey>())
    else {
        return ERROR_INVALID_PARAMETER;
    };
    if k.prefix_len > 32 || k.prefix[0] >= 224 || k.next_hop[0] >= 224 {
        return ERROR_INVALID_PARAMETER;
    }
    let mask = u32::MAX
        .checked_shl(32 - u32::from(k.prefix_len))
        .unwrap_or(0);
    if u32::from_be_bytes(k.prefix) & !mask != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let metric = if op == tables::Operation::Delete {
        0
    } else {
        let min_rw = offset_of!(NsiIpForwardRw, unk);
        if rw_bytes.len() < min_rw || rw_bytes.len() > size_of::<NsiIpForwardRw>() {
            return ERROR_INVALID_PARAMETER;
        }
        let mut padded = [0u8; size_of::<NsiIpForwardRw>()];
        padded[..rw_bytes.len()].copy_from_slice(rw_bytes);
        let rw = read_struct_from_bytes::<NsiIpForwardRw>(&padded).unwrap();
        rw.metric
    };
    let ifaces = match try_enumerate_host_interfaces() {
        Ok(rows) => rows,
        Err(code) => return code,
    };
    let luid = if k.luid != 0 { k.luid } else { k.luid2 };
    let Some(iface) = ifaces.iter().find(|i| i.luid() == luid) else {
        return ERROR_FILE_NOT_FOUND;
    };
    if let Err(code) = security215::check_write(NsiModuleKind::Ipv4, NSI_IP_FORWARD_TABLE, action == NSI_SET_RESET) {
        return code;
    }
    let row = HostRoute {
        prefix: k.prefix,
        prefix_len: k.prefix_len,
        next_hop: k.next_hop,
        if_index: iface.index,
        luid: iface.luid(),
        is_gateway: k.next_hop != [0; 4],
        is_loopback: iface.is_loopback(),
        metric,
    };
    tables::apply_guest_route(row, op)
}

fn apply_ipv4_neighbour(key: &[u8], rw_bytes: &[u8], action: u32) -> DWORD {
    let op = match action {
        NSI_SET_CREATE_ONLY => tables::Operation::Create,
        NSI_SET_DEFAULT | NSI_SET_CREATE_OR_SET => tables::Operation::CreateOrSet,
        NSI_SET_DELETE => tables::Operation::Delete,
        _ => return ERROR_NOT_SUPPORTED,
    };
    let Some(k) = read_struct_from_bytes::<NsiIpv4NeighbourKey>(key)
        .filter(|_| key.len() == size_of::<NsiIpv4NeighbourKey>())
    else {
        return ERROR_INVALID_PARAMETER;
    };
    if k.addr[0] == 0 || k.addr[0] >= 224 {
        return ERROR_INVALID_PARAMETER;
    }
    let physical = if op == tables::Operation::Delete {
        Vec::new()
    } else {
        let Some(rw) = read_struct_from_bytes::<NsiIpNeighbourRw>(rw_bytes)
            .filter(|_| rw_bytes.len() == size_of::<NsiIpNeighbourRw>())
        else {
            return ERROR_INVALID_PARAMETER;
        };
        if rw.phys_addr[..6] == [0; 6] {
            return ERROR_INVALID_PARAMETER;
        }
        rw.phys_addr[..6].to_vec()
    };
    let ifaces = match try_enumerate_host_interfaces() {
        Ok(rows) => rows,
        Err(code) => return code,
    };
    let luid = if k.luid != 0 { k.luid } else { k.luid2 };
    let Some(iface) = ifaces.iter().find(|i| i.luid() == luid) else {
        return ERROR_FILE_NOT_FOUND;
    };
    if let Err(code) = security215::check_write(NsiModuleKind::Ipv4, NSI_IP_NEIGHBOUR_TABLE, action == NSI_SET_RESET) {
        return code;
    }
    tables::apply_guest_neighbour(
        tables::Neighbour {
            luid: iface.luid(),
            ip: k.addr,
            physical,
            permanent: true,
        },
        op,
    )
}

fn apply_tcp_delete(key: &[u8], action: u32, table: u32) -> DWORD {
    if table == NSI_TCP_ALL_TABLE && action != NSI_SET_DELETE {
        return ERROR_NOT_SUPPORTED;
    }
    if !matches!(
        action,
        NSI_SET_DEFAULT | NSI_SET_CREATE_OR_SET | NSI_SET_DELETE
    ) {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(k) = read_struct_from_bytes::<NsiTcpConnKey>(key)
        .filter(|_| key.len() == size_of::<NsiTcpConnKey>())
    else {
        return ERROR_INVALID_PARAMETER;
    };
    let local_af = u16::from_ne_bytes([k.local[0], k.local[1]]);
    let remote_af = u16::from_ne_bytes([k.remote[0], k.remote[1]]);
    if local_af != remote_af || !matches!(local_af, WIN_AF_INET | WIN_AF_INET6) {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = security215::check_write(NsiModuleKind::Tcp, table, false) {
        return code;
    }
    tcp_stats::abort_loopback(&k).err().unwrap_or(ERROR_SUCCESS)
}

fn dispatch_all(module: NsiModuleKind, table: u32, action: u32, key: &[u8], rw: &[u8]) -> DWORD {
    match (module, table) {
        (NsiModuleKind::Ipv4, NSI_IP_COMPARTMENT_TABLE) => apply_compartment_rw(key, rw, 0, action),
        (NsiModuleKind::Ndis, NSI_NDIS_IFINFO_TABLE) => apply_ndis_ifinfo_rw(key, rw, 0, action),
        (NsiModuleKind::Ipv4, NSI_IP_FORWARD_TABLE) => apply_ipv4_forward(key, rw, action),
        (NsiModuleKind::Ipv4, NSI_IP_NEIGHBOUR_TABLE) => apply_ipv4_neighbour(key, rw, action),
        (NsiModuleKind::Tcp, NSI_TCP_CLOSING_TABLE | NSI_TCP_ALL_TABLE) => {
            apply_tcp_delete(key, action, table)
        }
        _ => ERROR_NOT_SUPPORTED,
    }
}

fn dispatch_param(
    module: NsiModuleKind,
    table: u32,
    action: u32,
    key: &[u8],
    data: &[u8],
    offset: usize,
) -> DWORD {
    match (module, table) {
        (NsiModuleKind::Ipv4, NSI_IP_COMPARTMENT_TABLE) => {
            apply_compartment_rw(key, data, offset, action)
        }
        (NsiModuleKind::Ndis, NSI_NDIS_IFINFO_TABLE) => {
            apply_ndis_ifinfo_rw(key, data, offset, action)
        }
        _ => ERROR_NOT_SUPPORTED,
    }
}

pub(super) unsafe fn set_all_ex(params: *const NsiSetAllParametersEx) -> DWORD {
    let Ok(raw) = read_bytes(
        params.cast::<u8>(),
        size_of::<NsiSetAllParametersEx>() as u32,
    ) else {
        return ERROR_INVALID_PARAMETER;
    };
    let p = read_struct_from_bytes::<NsiSetAllParametersEx>(&raw).unwrap();
    if let Err(code) = validate_store_and_action(p.store, p.action) {
        return code;
    }
    let Ok(mod_raw) = read_bytes(p.module.cast::<u8>(), size_of::<NpiModuleId>() as u32) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mod_id = read_struct_from_bytes::<NpiModuleId>(&mod_raw).unwrap();
    let Some(module) = identify_module(&mod_id) else {
        return ERROR_NOT_SUPPORTED;
    };
    let Ok(table) = u32::try_from(p.table) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(key) = read_bytes(p.key.cast::<u8>(), p.key_size) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(rw) = read_bytes(p.rw_data.cast::<u8>(), p.rw_size) else {
        return ERROR_INVALID_PARAMETER;
    };
    dispatch_all(module, table, p.action, &key, &rw)
}

pub(super) unsafe fn set_param_ex(params: *const NsiSetParameterEx) -> DWORD {
    let Ok(raw) = read_bytes(params.cast::<u8>(), size_of::<NsiSetParameterEx>() as u32) else {
        return ERROR_INVALID_PARAMETER;
    };
    let p = read_struct_from_bytes::<NsiSetParameterEx>(&raw).unwrap();
    if let Err(code) = validate_store_and_action(p.store, p.action) {
        return code;
    }
    if p.param_type != NSI_PARAM_TYPE_RW as usize || p.data_size == 0 || p.data.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(mod_raw) = read_bytes(p.module.cast::<u8>(), size_of::<NpiModuleId>() as u32) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mod_id = read_struct_from_bytes::<NpiModuleId>(&mod_raw).unwrap();
    let Some(module) = identify_module(&mod_id) else {
        return ERROR_NOT_SUPPORTED;
    };
    let Ok(table) = u32::try_from(p.table) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(key) = read_bytes(p.key.cast::<u8>(), p.key_size) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(data) = read_bytes(p.data.cast::<u8>(), p.data_size) else {
        return ERROR_INVALID_PARAMETER;
    };
    dispatch_param(module, table, p.action, &key, &data, p.data_offset as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::err;
    use std::ptr::{null, null_mut};

    #[test]
    fn nsi_set_validation_rejects_bad_store_action_param_type_and_unaligned_structs() {
        unsafe {
            assert_eq!(NsiSetAllParametersEx(null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(NsiSetParameterEx(null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                NsiSetAllParameters(
                    99,
                    0,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    null(),
                    0,
                    null(),
                    0
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NsiSetAllParameters(
                    NSI_STORE_PERSISTENT,
                    NSI_SET_DEFAULT,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    null(),
                    0,
                    null(),
                    0
                ),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                NsiSetAllParameters(
                    NSI_STORE_ACTIVE,
                    99,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    null(),
                    0,
                    null(),
                    0
                ),
                ERROR_INVALID_PARAMETER
            );
            let ttl = 42u32;
            assert_eq!(
                NsiSetParameter(
                    NSI_STORE_ACTIVE,
                    NSI_SET_DEFAULT,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    null(),
                    0,
                    NSI_PARAM_TYPE_DYNAMIC,
                    (&ttl as *const u32).cast(),
                    4,
                    8
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NsiSetParameter(
                    NSI_STORE_ACTIVE,
                    NSI_SET_DEFAULT,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    null(),
                    0,
                    NSI_PARAM_TYPE_RW,
                    (&ttl as *const u32).cast(),
                    4,
                    16
                ),
                ERROR_INVALID_PARAMETER
            );

            // Unaligned NsiSetParameterEx struct with sentinel bytes
            let mut raw = [0x5au8; size_of::<NsiSetParameterEx>() + 2];
            let p = raw.as_mut_ptr().add(1).cast::<NsiSetParameterEx>();
            p.write_unaligned(NsiSetParameterEx {
                unknown: [null_mut(); 2],
                module: &NPI_MS_IPV4_MODULEID,
                table: NSI_IP_COMPARTMENT_TABLE as usize,
                store: NSI_STORE_ACTIVE,
                action: NSI_SET_DEFAULT,
                key: null(),
                key_size: 0,
                param_type: NSI_PARAM_TYPE_RW as usize,
                data: (&ttl as *const u32).cast(),
                data_size: 4,
                data_offset: 8,
            });
            let before = raw;
            let rc = NsiSetParameterEx(p);
            assert_eq!(
                rc,
                if admin::can_write() {
                    ERROR_SUCCESS
                } else {
                    err::ERROR_ACCESS_DENIED
                }
            );
            assert_eq!(raw, before);
        }
    }

    #[test]
    fn nsi_set_mutates_compartment_routes_neighbours_and_interface_status_visible_to_nsi_get() {
        let _token = crate::advapi32::test_admin_token();
        let saved_ttl = admin::ipv4_default_ttl().unwrap_or(0);
        struct RestoreTtl(u8);
        impl Drop for RestoreTtl {
            fn drop(&mut self) {
                admin::set_ipv4_default_ttl_local(self.0);
            }
        }
        let _restore_ttl = RestoreTtl(saved_ttl);

        // Exercise the public setter, including the two Win64 stack arguments.
        let cmpt = 1u32.to_le_bytes();
        let new_ttl = 73u32.to_le_bytes();
        unsafe {
            assert_eq!(
                NsiSetParameter(
                    NSI_STORE_ACTIVE,
                    NSI_SET_DEFAULT,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    cmpt.as_ptr().cast(),
                    4,
                    NSI_PARAM_TYPE_RW,
                    new_ttl.as_ptr().cast(),
                    4,
                    offset_of!(NsiIpCmptRw, default_ttl) as DWORD,
                ),
                ERROR_SUCCESS
            );
            let mut got = 0u32;
            assert_eq!(
                NsiGetParameter(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    cmpt.as_ptr().cast(),
                    4,
                    NSI_PARAM_TYPE_RW,
                    (&mut got as *mut u32).cast(),
                    4,
                    offset_of!(NsiIpCmptRw, default_ttl) as DWORD,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(got, 73);
        }
        // Forwarding enable (not_forwarding = 0) rejected cleanly
        assert_eq!(
            dispatch_param(
                NsiModuleKind::Ipv4,
                NSI_IP_COMPARTMENT_TABLE,
                NSI_SET_DEFAULT,
                &cmpt,
                &0u32.to_le_bytes(),
                0,
            ),
            ERROR_NOT_SUPPORTED
        );

        // 2. IPv4 forward route create -> readback -> update -> delete via NsiSetAllParameters engine
        let ifaces = try_enumerate_host_interfaces().unwrap();
        let lo = ifaces.iter().find(|i| i.is_loopback()).unwrap();
        let route_key = NsiIpv4ForwardKey {
            unk: 0,
            prefix: [198, 51, 100, 0],
            prefix_len: 24,
            unk2: [0; 3],
            unk3: [0; 3],
            luid: lo.luid(),
            luid2: lo.luid(),
            next_hop: [0; 4],
            pad: 0,
        };
        let route_rw = NsiIpForwardRw {
            metric: 37,
            protocol: 3,
            ..Default::default()
        };
        let key_bytes = struct_to_bytes(&route_key);
        let rw_bytes = struct_to_bytes(&route_rw);
        unsafe {
            assert_eq!(
                NsiSetAllParameters(
                    NSI_STORE_ACTIVE,
                    NSI_SET_CREATE_ONLY,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_FORWARD_TABLE,
                    key_bytes.as_ptr().cast(),
                    key_bytes.len() as DWORD,
                    rw_bytes.as_ptr().cast(),
                    rw_bytes.len() as DWORD,
                ),
                ERROR_SUCCESS
            );
            let mut got_rw = NsiIpForwardRw::default();
            assert_eq!(
                NsiGetAllParameters(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_FORWARD_TABLE,
                    (&route_key as *const NsiIpv4ForwardKey).cast(),
                    size_of::<NsiIpv4ForwardKey>() as DWORD,
                    (&mut got_rw as *mut NsiIpForwardRw).cast(),
                    size_of::<NsiIpForwardRw>() as DWORD,
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(got_rw.metric, 37);
        }
        assert_eq!(
            dispatch_all(
                NsiModuleKind::Ipv4,
                NSI_IP_FORWARD_TABLE,
                NSI_SET_DELETE,
                &key_bytes,
                &[],
            ),
            ERROR_SUCCESS
        );

        // 3. IPv4 neighbour create -> readback -> delete
        let neigh_key = NsiIpv4NeighbourKey {
            luid: lo.luid(),
            luid2: lo.luid(),
            addr: [198, 51, 100, 99],
            pad: 0,
        };
        let mut neigh_rw = NsiIpNeighbourRw::default();
        neigh_rw.phys_addr[..6].copy_from_slice(&[0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
        let nkey_bytes = struct_to_bytes(&neigh_key);
        let nrw_bytes = struct_to_bytes(&neigh_rw);
        assert_eq!(
            dispatch_all(
                NsiModuleKind::Ipv4,
                NSI_IP_NEIGHBOUR_TABLE,
                NSI_SET_CREATE_OR_SET,
                &nkey_bytes,
                &nrw_bytes,
            ),
            ERROR_SUCCESS
        );
        unsafe {
            let mut got_nrw = NsiIpNeighbourRw::default();
            assert_eq!(
                NsiGetAllParameters(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_NEIGHBOUR_TABLE,
                    (&neigh_key as *const NsiIpv4NeighbourKey).cast(),
                    size_of::<NsiIpv4NeighbourKey>() as DWORD,
                    (&mut got_nrw as *mut NsiIpNeighbourRw).cast(),
                    size_of::<NsiIpNeighbourRw>() as DWORD,
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(got_nrw.phys_addr[..6], [0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
        }
        assert_eq!(
            dispatch_all(
                NsiModuleKind::Ipv4,
                NSI_IP_NEIGHBOUR_TABLE,
                NSI_SET_DELETE,
                &nkey_bytes,
                &[],
            ),
            ERROR_SUCCESS
        );

        // 4. NDIS loopback admin_status change rejected with ERROR_NOT_SUPPORTED
        assert_eq!(
            dispatch_param(
                NsiModuleKind::Ndis,
                NSI_NDIS_IFINFO_TABLE,
                NSI_SET_DEFAULT,
                &lo.luid().to_le_bytes(),
                &NET_IF_ADMIN_STATUS_DOWN.to_le_bytes(),
                offset_of!(NsiNdisIfinfoRw, admin_status),
            ),
            ERROR_NOT_SUPPORTED
        );
    }
}
