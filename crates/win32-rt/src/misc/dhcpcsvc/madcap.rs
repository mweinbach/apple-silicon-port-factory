//! MADCAP client initialization and local request identifiers. Wine 12.0-rc2
//! dlls/dhcpcsvc/dhcpcsvc.spec lists only the names. Signatures and constants
//! follow madcapcl.h and Microsoft Learn's McastApiStartup, McastApiCleanup,
//! McastGenUID and MCAST_CLIENT_UID contracts. No address is requested here.

use super::{DWORD, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ERROR_SUCCESS};
use crate::kernel32::memory::inaccessible;
use std::sync::atomic::{AtomicU32, Ordering};

const MCAST_API_CURRENT_VERSION: DWORD = 1;
const MCAST_CLIENT_ID_LEN: usize = 17;
const ERROR_NOT_READY: DWORD = 21;
const ERROR_NO_SYSTEM_RESOURCES: DWORD = 1450;

// DHCP has a separate client lifetime. Pair each successful MADCAP startup
// with a cleanup, including when multiple components share the same process.
static USERS: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
pub struct McastClientUid {
    pub client_uid: *mut u8,
    pub client_uid_length: DWORD,
}

pub unsafe extern "win64" fn McastApiStartup(version: *mut DWORD) -> DWORD {
    if version.is_null() || inaccessible(version as usize, 4, true).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    let requested = version.read_unaligned();
    version.write_unaligned(MCAST_API_CURRENT_VERSION);
    if requested != 0 && requested != MCAST_API_CURRENT_VERSION {
        return ERROR_NOT_SUPPORTED;
    }
    match USERS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1)) {
        Ok(_) => ERROR_SUCCESS,
        Err(_) => ERROR_NO_SYSTEM_RESOURCES,
    }
}

pub extern "win64" fn McastApiCleanup() {
    let _ = USERS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
}

pub unsafe extern "win64" fn McastGenUID(request: *mut McastClientUid) -> DWORD {
    if USERS.load(Ordering::Acquire) == 0 {
        return ERROR_NOT_READY;
    }
    if request.is_null() || inaccessible(request as usize, 12, true).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    let destination = std::ptr::addr_of!((*request).client_uid).read_unaligned();
    let length = std::ptr::addr_of_mut!((*request).client_uid_length);
    // The SDK requires preallocated storage. There is no size-query mode.
    if length.read_unaligned() < MCAST_CLIENT_ID_LEN as DWORD
        || destination.is_null()
        || inaccessible(destination as usize, MCAST_CLIENT_ID_LEN, true).is_some()
    {
        return ERROR_INVALID_PARAMETER;
    }
    // RFC 2730 §2.4.1 random lease ID. Its initial type octet is zero, the
    // remaining 16 octets are fresh random bytes for this specific request.
    let mut id = [0; MCAST_CLIENT_ID_LEN];
    libc::arc4random_buf(id.as_mut_ptr().add(1).cast(), id.len() - 1);
    std::ptr::copy_nonoverlapping(id.as_ptr(), destination, id.len());
    length.write_unaligned(id.len() as DWORD);
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiate_version_and_generate_request_ids_through_registered_exports() {
        const DLL: &str = "dhcpcsvc.dll";
        assert_eq!(std::mem::size_of::<McastClientUid>(), 16);
        assert_eq!(std::mem::offset_of!(McastClientUid, client_uid_length), 8);
        unsafe {
            let startup: unsafe extern "win64" fn(*mut DWORD) -> DWORD =
                std::mem::transmute(crate::lookup(DLL, "McastApiStartup").unwrap());
            let cleanup: extern "win64" fn() =
                std::mem::transmute(crate::lookup(DLL, "McastApiCleanup").unwrap());
            let generate: unsafe extern "win64" fn(*mut McastClientUid) -> DWORD =
                std::mem::transmute(crate::lookup(DLL, "McastGenUID").unwrap());

            let mut raw = [0xa5u8; 18];
            let request: *mut McastClientUid = raw.as_mut_ptr().add(1).cast();
            let mut data = [0xccu8; 21];
            let target = data.as_mut_ptr().add(1);
            let output = std::ptr::addr_of_mut!((*request).client_uid);
            let size = std::ptr::addr_of_mut!((*request).client_uid_length);
            let mut word = [0xf1u8; 6];
            let version: *mut DWORD = word.as_mut_ptr().add(1).cast();

            cleanup();
            assert_eq!(startup(std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(startup(version), ERROR_NOT_SUPPORTED);
            assert_eq!(word, [0xf1, 1, 0, 0, 0, 0xf1]);
            assert_eq!(generate(request), ERROR_NOT_READY);
            assert_eq!(startup(version), ERROR_SUCCESS);
            version.write_unaligned(0);
            assert_eq!(startup(version), ERROR_SUCCESS);
            assert_eq!(version.read_unaligned(), 1);
            cleanup();
            assert_eq!(generate(std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            output.write_unaligned(std::ptr::null_mut());
            size.write_unaligned(17);
            assert_eq!(generate(request), ERROR_INVALID_PARAMETER);
            output.write_unaligned(target);
            size.write_unaligned(16);
            assert_eq!(generate(request), ERROR_INVALID_PARAMETER);
            assert_eq!(size.read_unaligned(), 16);
            assert_eq!(data, [0xccu8; 21]);
            size.write_unaligned(19);
            assert_eq!(generate(request), ERROR_SUCCESS);
            assert_eq!(size.read_unaligned(), 17);
            assert_eq!(output.read_unaligned(), target);
            assert_eq!(raw[0], 0xa5);
            assert_eq!(raw[13..], [0xa5; 5]);
            assert_eq!(&data[..2], &[0xcc, 0]);
            assert_eq!(&data[18..], &[0xcc; 3]);
            let first = data;
            assert_eq!(generate(request), ERROR_SUCCESS);
            assert_eq!(data[1], 0);
            assert_ne!(data, first);
            cleanup();
            assert_eq!(generate(request), ERROR_NOT_READY);
        }
    }
}
