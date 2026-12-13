//! Legacy packet-filter interface lifetime. Signatures from fltdefs.h.
//! Microsoft Learn aa376644, aa376645, aa376646 and aa376670 describe
//! the retired Server 2000/2003 interface. Wine 12.0-rc2 iphlpapi_main.c
//! returns ERROR_CALL_NOT_IMPLEMENTED for this unavailable driver. The
//! guest is a Windows 10 workstation, outside that service's lifetime.

use super::*;
use crate::misc::mswsock::storage::{read, writable};

const PFERROR_NO_PF_INTERFACE: u32 = 23000;
const ERROR_IPV6_NOT_IMPLEMENTED: u32 = 23003;

// A version change to a Server 2000/2003 guest would require a real
// driver and interface registry. In this guest no pointer, including a
// HANDLE from another provider, can be a live INTERFACE_HANDLE.
const _: () = assert!(crate::teb::OS_MAJOR >= 6);

fn check_interface(handle: usize) -> u32 {
    if handle == 0 || handle == usize::MAX || crate::handles::get(handle as HANDLE).is_some() {
        PFERROR_NO_PF_INTERFACE
    } else {
        // Preserve the retired driver result for opaque legacy values.
        err::ERROR_CALL_NOT_IMPLEMENTED
    }
}

pub(super) unsafe extern "win64" fn PfCreateInterface(
    _name: u32,
    inbound: u32,
    outbound: u32,
    _log: BOOL,
    _unique: BOOL,
    output: *mut usize,
) -> u32 {
    if inbound > 1 || outbound > 1 || writable(output, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    // Report the retired entry point result without issuing a handle or
    // allowing the caller to infer that any packet policy was applied.
    err::ERROR_CALL_NOT_IMPLEMENTED
}

pub(super) extern "win64" fn PfDeleteInterface(handle: usize) -> u32 {
    check_interface(handle)
}

pub(super) extern "win64" fn PfUnBindInterface(handle: usize) -> u32 {
    check_interface(handle)
}

unsafe fn bind(handle: usize, family: u32, address: *const u8, index: Option<u32>) -> u32 {
    match family {
        0 => {}
        1 => return ERROR_IPV6_NOT_IMPLEMENTED,
        _ => return ERROR_INVALID_PARAMETER,
    }
    let Ok(ip) = read(address.cast::<[u8; 4]>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    if let Some(index) = index {
        let iface = match admin::interface(index) {
            Ok(row) => row,
            Err(code) => return code,
        };
        if !iface.ipv4.iter().any(|a| a.addr == ip) {
            return err::ERROR_NOT_FOUND;
        }
    } else if !local_addresses()
        .into_iter()
        .any(|(addr, _)| addr == std::net::IpAddr::from(ip))
    {
        return err::ERROR_NOT_FOUND;
    }
    check_interface(handle)
}

pub(super) unsafe extern "win64" fn PfBindInterfaceToIPAddress(
    handle: usize,
    family: u32,
    address: *const u8,
) -> u32 {
    bind(handle, family, address, None)
}

pub(super) unsafe extern "win64" fn PfBindInterfaceToIndex(
    handle: usize,
    index: u32,
    family: u32,
    address: *const u8,
) -> u32 {
    bind(handle, family, address, Some(index))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_driver_never_publishes_a_handle_or_claims_binding() {
        unsafe {
            let mut bytes = [0x5au8; 10];
            let output = bytes.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(
                PfCreateInterface(0, 0, 2, FALSE, TRUE, output),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                PfCreateInterface(0, 0, 1, FALSE, TRUE, output),
                err::ERROR_CALL_NOT_IMPLEMENTED
            );
            assert_eq!(bytes, [0x5a; 10]);
            let ip = [127, 0, 0, 1u8];
            assert_eq!(
                PfBindInterfaceToIPAddress(1, 1, ip.as_ptr()),
                ERROR_IPV6_NOT_IMPLEMENTED
            );
            assert_eq!(
                PfBindInterfaceToIPAddress(1, 0, ip.as_ptr()),
                err::ERROR_CALL_NOT_IMPLEMENTED
            );
            assert_eq!(
                PfBindInterfaceToIndex(1, 0, 0, ip.as_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(PfDeleteInterface(0), PFERROR_NO_PF_INTERFACE);
            assert_eq!(PfUnBindInterface(usize::MAX), PFERROR_NO_PF_INTERFACE);
            let event = crate::handles::insert(std::sync::Arc::new(crate::handles::Event::new(
                false, false, None,
            )));
            assert_eq!(PfDeleteInterface(event as usize), PFERROR_NO_PF_INTERFACE);
            assert_eq!(PfUnBindInterface(event as usize), PFERROR_NO_PF_INTERFACE);
            assert!(crate::handles::close(event));
        }
    }
}
