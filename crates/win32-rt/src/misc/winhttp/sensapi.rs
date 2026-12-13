//! SENSAPI reachability from the same local interface snapshot as IP Helper.
//! Win64 declarations from Wine 12.0-rc2 include/sensapi.h (Copyright 2005
//! Steven Edwards, LGPL-2.1-or-later). QOCINFO units follow Microsoft Learn.
//! External probes and DNS are deliberately outside this local provider.

use super::{state, url, ERROR_INVALID_PARAMETER, NETWORK_ALIVE_LAN};
use crate::kernel32::memory::read_terminated_text;
use crate::misc::mswsock::storage::{read, writable};
use crate::misc::nsi::{
    interfaces::{try_enumerate_host_interfaces, HostInterface},
    IF_TYPE_PPP,
};
use crate::types::{err, BOOL, FALSE, TRUE};
use std::net::IpAddr;

const ERROR_NETWORK_UNREACHABLE: u32 = 1231;
const NETWORK_ALIVE_WAN: u32 = 2;

fn parse_host(name: &str) -> Result<&str, u32> {
    let host = if let Some(unc) = name.strip_prefix(r"\\") {
        unc.split(['\\', '/']).next().unwrap_or_default()
    } else if name.contains("://") {
        let parsed = url::parse_url_parts(name).map_err(|_| ERROR_INVALID_PARAMETER)?;
        &name[parsed.host_start..parsed.host_end]
    } else {
        name
    };
    if let Some(v6) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        v6.parse::<std::net::Ipv6Addr>()
            .map_err(|_| ERROR_INVALID_PARAMETER)?;
        return Ok(v6);
    }
    if host.is_empty()
        || host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | '[' | ']'))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(host.strip_suffix('.').unwrap_or(host))
}

fn quality(host: &str, interfaces: &[HostInterface]) -> Result<[u32; 4], u32> {
    let local_name = host.eq_ignore_ascii_case("localhost")
        || host.eq_ignore_ascii_case(&crate::config::app_config().computer_name);
    let numeric = host.parse::<IpAddr>().ok();
    if !local_name && numeric.is_none() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let interface = interfaces
        .iter()
        .filter(|i| i.is_up())
        .find(|i| match numeric {
            Some(IpAddr::V4(ip)) => i.ipv4.iter().any(|addr| addr.addr == ip.octets()),
            Some(IpAddr::V6(ip)) => i.ipv6.iter().any(|addr| addr.addr == ip.octets()),
            None => i.is_loopback() && (!i.ipv4.is_empty() || !i.ipv6.is_empty()),
        })
        .ok_or(ERROR_NETWORK_UNREACHABLE)?;
    if !interface.is_loopback() && state::is_offline_mode() {
        return Err(ERROR_NETWORK_UNREACHABLE);
    }
    let flags = if interface.is_loopback() {
        0
    } else if interface.if_type == IF_TYPE_PPP {
        NETWORK_ALIVE_WAN
    } else {
        NETWORK_ALIVE_LAN
    };
    // Darwin's baud rate is bits per second. An unavailable link speed stays zero.
    let speed = (interface.speed / 8).min(u32::MAX as u64) as u32;
    Ok([16, flags, speed, speed])
}

unsafe fn reachable(address: *const u8, wide: bool, qoc: *mut u32) -> Result<(), u32> {
    if address.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !qoc.is_null() && (read(qoc) != Ok(16) || writable(qoc, 4).is_err()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = read_terminated_text(address as usize, wide, 32_768)
        .map_err(|_| ERROR_INVALID_PARAMETER)?;
    let host = parse_host(&name)?;
    let result = quality(host, &try_enumerate_host_interfaces()?)?;
    if !qoc.is_null() {
        qoc.cast::<[u32; 4]>().write_unaligned(result);
    }
    Ok(())
}

fn finish(result: Result<(), u32>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(code) => {
            crate::teb::set_last_error(code);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn IsDestinationReachableA(name: *const u8, qoc: *mut u32) -> BOOL {
    finish(reachable(name, false, qoc))
}

pub unsafe extern "win64" fn IsDestinationReachableW(name: *const u16, qoc: *mut u32) -> BOOL {
    finish(reachable(name.cast(), true, qoc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn local_addresses_require_an_up_matching_interface() {
        use crate::misc::nsi::interfaces::HostIpv4;
        let mut iface = HostInterface {
            flags: libc::IFF_LOOPBACK as u32,
            speed: 8000,
            ipv4: vec![HostIpv4 {
                addr: [127, 0, 0, 1],
                mask: [255, 0, 0, 0],
                prefix_len: 8,
            }],
            ..HostInterface::default()
        };
        assert_eq!(
            quality("localhost", &[iface.clone()]),
            Err(ERROR_NETWORK_UNREACHABLE)
        );
        iface.flags |= libc::IFF_UP as u32;
        assert_eq!(
            quality("localhost", &[iface.clone()]),
            Ok([16, 0, 1000, 1000])
        );
        assert_eq!(
            quality("127.0.0.1", &[iface.clone()]),
            Ok([16, 0, 1000, 1000])
        );
        assert_eq!(
            quality("192.0.2.3", &[iface]),
            Err(ERROR_NETWORK_UNREACHABLE)
        );
    }

    #[test]
    fn destinations_support_unc_urls_and_odd_sized_guest_storage() {
        unsafe {
            for name in ["IsDestinationReachableA", "IsDestinationReachableW"] {
                assert!(crate::lookup("sensapi.dll", name).is_some());
            }
            assert_eq!(parse_host(r"\\localhost\share").unwrap(), "localhost");
            assert_eq!(parse_host("https://[::1]:99/x").unwrap(), "::1");
            let mut bytes = [0xa5u8; 18];
            let info = bytes.as_mut_ptr().add(1).cast::<u32>();
            let before = bytes;
            assert_eq!(
                IsDestinationReachableA(c"localhost".as_ptr().cast(), info),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(bytes, before);
            info.write_unaligned(16);
            let before = bytes;
            assert_eq!(IsDestinationReachableW(null(), info), FALSE);
            assert_eq!(
                IsDestinationReachableA(c"not-a-local-host.invalid".as_ptr().cast(), info),
                FALSE
            );
            assert_eq!(bytes, before);
            let wide = crate::strings::to_wide_z(r"\\localhost\resource");
            assert_eq!(IsDestinationReachableW(wide.as_ptr(), info), TRUE);
            assert_eq!(info.read_unaligned(), 16);
            assert_eq!(info.add(1).read_unaligned(), 0);
            assert_eq!((bytes[0], bytes[17]), (0xa5, 0xa5));
            assert_eq!(
                IsDestinationReachableA(c"http://127.0.0.1".as_ptr().cast(), null_mut()),
                TRUE
            );
        }
    }
}
