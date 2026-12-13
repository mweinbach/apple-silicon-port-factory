//! Known enhanced key usage metadata, adapted from Wine 12.0-rc2
//! dlls/wintrust/{wintrust_main.c,tests/softpub.c,wintrust.spec} and
//! include/wincrypt.h. Copyright 2001 Rein Klazes, 2002 Travis Michielsen,
//! 2004-2005, 2007, 2010 Juan Lang, 2007 Vijay Kiran Kamuju,
//! 2010 Andrey Turkin, 2016 Mark Jansen.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::misc::crypt32::known_usage_oids;
use crate::types::err;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{LazyLock, Mutex};

// The descriptors belong to Crypt32. WinTrust owns only the NULL-terminated
// pointer vectors. Keep their original allocations independent of guest edits
// to any entry or the terminator.
static ARRAYS: LazyLock<Mutex<HashMap<usize, Vec<usize>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

unsafe fn put(slot: *mut u8, pointer: usize) -> Result<(), u32> {
    write_guest_io_bytes(slot, &pointer.to_le_bytes()).map_err(|_| err::ERROR_INVALID_PARAMETER)
}

unsafe fn known_usages(action: u32, slot: *mut u8) -> Result<(), u32> {
    if !matches!(action, 1 | 2) || !guest_io_accessible(slot as usize, 8, true) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if action == 1 {
        put(slot, 0)?;
        let mut list = Vec::new();
        for info in known_usage_oids() {
            list.try_reserve(2).map_err(|_| err::ERROR_OUTOFMEMORY)?;
            list.push(info as usize);
        }
        if list.is_empty() {
            return Ok(());
        }
        list.push(0);
        let address = list.as_mut_ptr() as usize;
        let mut arrays = ARRAYS.lock().unwrap_or_else(|e| e.into_inner());
        arrays.try_reserve(1).map_err(|_| err::ERROR_OUTOFMEMORY)?;
        put(slot, address)?;
        arrays.insert(address, list);
    } else {
        if !guest_io_accessible(slot as usize, 8, false) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let mut bytes = [0; 8];
        read_guest_io_bytes(slot, &mut bytes).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
        let address = usize::from_le_bytes(bytes);
        if address != 0 {
            let mut arrays = ARRAYS.lock().unwrap_or_else(|e| e.into_inner());
            if !arrays.contains_key(&address) {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            put(slot, 0)?;
            arrays.remove(&address);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn WTHelperGetKnownUsages(
    action: u32,
    usages: *mut *mut *const c_void,
) -> i32 {
    match known_usages(action, usages.cast()) {
        Ok(()) => 1,
        Err(error) => {
            crate::teb::set_last_error(error);
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::{last_error, set_last_error};
    use std::ptr::{null_mut, read_unaligned, write_unaligned};

    type Known = unsafe extern "win64" fn(u32, *mut *mut *const c_void) -> i32;

    #[test]
    fn registered_usage_list_matches_crypt32_and_releases_only_the_array() {
        let _: Known = WTHelperGetKnownUsages;
        let entry = crate::lookup("wintrust.dll", "WTHelperGetKnownUsages").unwrap();
        let get: Known = unsafe { std::mem::transmute(entry) };
        let mut guarded = [0x55u8; 10];
        let expected = known_usage_oids().collect::<Vec<_>>();
        assert!(!expected.is_empty());
        unsafe {
            let slot = guarded.as_mut_ptr().add(1).cast();
            set_last_error(0x1234);
            assert_eq!(get(1, slot), 1);
            assert_eq!(last_error(), 0x1234);
            let array = read_unaligned(slot);
            assert!(!array.is_null());
            let mut other = null_mut();
            assert_eq!(get(1, &mut other), 1);
            assert_ne!(other, array);
            for (i, info) in expected.iter().copied().enumerate() {
                assert_eq!(read_unaligned(array.add(i)), info);
                assert_eq!(read_unaligned(other.add(i)), info);
                assert_eq!(read_unaligned(info.cast::<u32>()), 64);
                assert_eq!(read_unaligned(info.cast::<u8>().add(24).cast::<u32>()), 7);
                let oid = read_unaligned(info.cast::<u8>().add(8).cast::<*const c_void>());
                assert_eq!(
                    crate::misc::crypt32::CryptFindOIDInfo(1, oid, 7).cast_const(),
                    info
                );
            }
            assert!(read_unaligned(array.add(expected.len())).is_null());
            // Free by allocation identity, regardless of guest modifications.
            write_unaligned(array.add(expected.len()), expected[0]);
            assert_eq!(get(2, slot), 1);
            assert!(read_unaligned(slot).is_null());
            assert_eq!((guarded[0], guarded[9]), (0x55, 0x55));
            assert_eq!(read_unaligned(other), expected[0]);
            assert_eq!(get(2, &mut other), 1);
            assert!(other.is_null());
            assert_eq!(get(2, &mut other), 1);
        }
    }

    #[test]
    fn known_usages_rejects_unknown_actions_and_foreign_pointers() {
        let get: Known = WTHelperGetKnownUsages;
        let mut foreign = std::ptr::null::<c_void>();
        let mut slot = std::ptr::addr_of_mut!(foreign);
        unsafe {
            for action in [0, 1, 2] {
                set_last_error(0x1234);
                assert_eq!(get(action, null_mut()), 0);
                assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            }
            for action in [0, 3, 2] {
                set_last_error(0x1234);
                assert_eq!(get(action, &mut slot), 0);
                assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(slot, std::ptr::addr_of_mut!(foreign));
            }
        }
    }
}
