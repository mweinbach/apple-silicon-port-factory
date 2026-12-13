//! IP Helper's legacy FIXED_INFO and IP_PER_ADAPTER_INFO queries.
//! Layouts and packing adapted from Wine 12.0-rc2 include/iptypes.h and
//! dlls/iphlpapi/iphlpapi_main.c. Copyright (C) 2003, 2006 Juan Lang and
//! 2021 Huw Davies. LGPL-2.1-or-later.

use super::*;
use crate::misc::{dnsapi, nsi};
use std::ptr::null_mut;

// The first IP_ADDR_STRING is embedded in each Win64 header. All remaining
// entries start after the *entire* header, including FIXED_INFO's tail fields.
const FIXED_INFO_SIZE: usize = 600;
const PER_ADAPTER_INFO_SIZE: usize = 64;
const DNS_LIST_FIXED: usize = 272;
const DNS_LIST_ADAPTER: usize = 16;
const HYBRID_NODETYPE: u32 = 8;

unsafe fn write_fixed_fields(info: *mut u8) {
    // Match the guest computer identity and its virtual registry. No host
    // machine name or search domain is exposed through these fields.
    for (fmt, offset) in [(1, 0), (2, 132)] {
        let mut len = 132;
        crate::kernel32::sysinfo::GetComputerNameExA(fmt, info.add(offset), &mut len);
    }
    info.add(320).cast::<u32>().write_unaligned(HYBRID_NODETYPE);
    let hklm = 0xffff_ffff_8000_0002usize as HANDLE;
    for key in [
        c"SYSTEM\\CurrentControlSet\\Services\\VxD\\MSTCP",
        c"SYSTEM\\CurrentControlSet\\Services\\NetBT\\Parameters",
    ] {
        let mut len = 260;
        if crate::advapi32::RegGetValueA(
            hklm,
            key.as_ptr().cast(),
            c"ScopeID".as_ptr().cast(),
            2, // RRF_RT_REG_SZ
            null_mut(),
            info.add(324).cast(),
            &mut len,
        ) == ERROR_SUCCESS
        {
            break;
        }
    }
    let compartment = GetCurrentThreadCompartmentId();
    let mut not_forwarding = 0u32;
    if nsi::NsiGetParameter(
        1,
        &nsi::NPI_MS_IPV4_MODULEID,
        nsi::NSI_IP_COMPARTMENT_TABLE,
        (&compartment as *const u32).cast(),
        4,
        nsi::NSI_PARAM_TYPE_RW,
        (&mut not_forwarding as *mut u32).cast(),
        4,
        std::mem::offset_of!(nsi::NsiIpCmptRw, not_forwarding) as u32,
    ) == ERROR_SUCCESS
    {
        info.add(584)
            .cast::<u32>()
            .write_unaligned(u32::from(not_forwarding == 0));
    }
}

unsafe fn write_info(adapter: bool, info: *mut u8, size: *mut u32, servers: &[[u8; 4]]) -> u32 {
    let (header, first) = if adapter {
        (PER_ADAPTER_INFO_SIZE, DNS_LIST_ADAPTER)
    } else {
        (FIXED_INFO_SIZE, DNS_LIST_FIXED)
    };
    let Some(needed) = servers
        .len()
        .saturating_sub(1)
        .checked_mul(IP_ADDR_STRING_SIZE)
        .and_then(|extra| extra.checked_add(header))
        .and_then(|bytes| u32::try_from(bytes).ok())
    else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    if info.is_null() || size.read_unaligned() < needed {
        size.write_unaligned(needed);
        return ERROR_BUFFER_OVERFLOW;
    }
    info.write_bytes(0, needed as usize);
    if !adapter {
        // Wine's GetPerAdapterInfo only updates size on ERROR_BUFFER_OVERFLOW.
        size.write_unaligned(needed);
        write_fixed_fields(info);
    }
    let mut node = info.add(first);
    info.add(first - 8).cast::<*mut u8>().write_unaligned(node);
    for (i, &ip) in servers.iter().enumerate() {
        write_ansi_z(node.add(8), 16, &format_ipv4(ip));
        if i + 1 < servers.len() {
            let next = info.add(header + i * IP_ADDR_STRING_SIZE);
            node.cast::<*mut u8>().write_unaligned(next);
            node = next;
        }
    }
    ERROR_SUCCESS
}

pub(super) unsafe fn query(index: Option<u32>, info: *mut u8, size: *mut u32) -> u32 {
    if size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let servers = match index {
        Some(index) => match adapters::adapter_servers(index) {
            Ok(servers) => servers,
            Err(status) => return status,
        },
        None => dnsapi::parse_resolv_conf().servers_v4,
    };
    write_info(index.is_some(), info, size, &servers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn dns_nodes_stay_inside_unaligned_caller_storage_and_skip_fixed_fields() {
        unsafe {
            let servers = [[192, 0, 2, 1], [198, 51, 100, 3], [255, 255, 255, 255]];
            for (adapter, header, first) in [(false, 600, 272), (true, 64, 16)] {
                let mut slot = [0xa5u8; 6];
                let size = slot.as_mut_ptr().add(1).cast::<u32>();
                assert_eq!(
                    write_info(adapter, null_mut(), size, &servers),
                    ERROR_BUFFER_OVERFLOW
                );
                let needed = size.read_unaligned() as usize;
                assert_eq!(needed, header + 96);
                let mut bytes = vec![0xa5; needed + 2];
                let info = bytes.as_mut_ptr().add(1);
                size.write_unaligned((needed - 1) as u32);
                assert_eq!(
                    write_info(adapter, info, size, &servers),
                    ERROR_BUFFER_OVERFLOW
                );
                assert!(bytes.iter().all(|b| *b == 0xa5));
                assert_eq!(write_info(adapter, info, size, &servers), ERROR_SUCCESS);
                assert_eq!(
                    info.add(first - 8).cast::<*mut u8>().read_unaligned(),
                    info.add(first)
                );
                let mut node = info.add(first);
                for (i, off) in [first, header, header + 48].into_iter().enumerate() {
                    assert_eq!(node, info.add(off));
                    assert_eq!(
                        CStr::from_ptr(node.add(8).cast()).to_bytes(),
                        format_ipv4(servers[i]).as_bytes()
                    );
                    assert_eq!(node.add(40).cast::<u32>().read_unaligned(), 0);
                    node = node.cast::<*mut u8>().read_unaligned();
                }
                assert!(node.is_null());
                if !adapter {
                    assert_eq!(
                        info.add(320).cast::<u32>().read_unaligned(),
                        HYBRID_NODETYPE
                    );
                    assert_eq!(*info.add(132), 0);
                }
                assert_eq!(
                    (bytes[0], bytes[needed + 1], slot[0], slot[5]),
                    (0xa5, 0xa5, 0xa5, 0xa5)
                );
            }
        }
    }

    #[test]
    fn network_params_use_guest_identity_and_omit_dns_on_loopback() {
        unsafe {
            assert_eq!(
                GetNetworkParams(null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetPerAdapterInfo(0, null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            let mut size = 0;
            assert_eq!(
                GetPerAdapterInfo(u32::MAX, null_mut(), &mut size),
                ERROR_NO_DATA
            );
            assert_eq!(size, 0);
            assert_eq!(
                GetNetworkParams(null_mut(), &mut size),
                ERROR_BUFFER_OVERFLOW
            );
            assert!(size >= 600 && (size - 600) % 48 == 0);
            let mut bytes = vec![0xa5; size as usize + 1];
            let info = bytes.as_mut_ptr().add(1);
            assert_eq!(GetNetworkParams(info, &mut size), ERROR_SUCCESS);
            assert_eq!(
                CStr::from_ptr(info.cast()).to_bytes(),
                crate::config::app_config().computer_name.as_bytes()
            );
            let loopback = enumerate_host_interfaces()
                .into_iter()
                .find(HostInterface::is_loopback)
                .unwrap();
            assert_eq!(
                GetPerAdapterInfo(loopback.index, null_mut(), &mut size),
                ERROR_BUFFER_OVERFLOW
            );
            assert_eq!(size, 64);
            assert_eq!(
                GetPerAdapterInfo(loopback.index, info, &mut size),
                ERROR_SUCCESS
            );
            assert_eq!(info.add(8).cast::<*mut u8>().read_unaligned(), info.add(16));
            assert_eq!(info.add(16).cast::<*mut u8>().read_unaligned(), null_mut());
            assert_eq!(*info.add(24), 0);
        }
    }
}
