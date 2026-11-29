// Ported from Wine 11.23 dlls/capi2032/ (LGPL-2.1-or-later)
//! `capi2032.dll`: COMMON-ISDN-API (CAPI 2.0) 32/64-bit interface.
//!
//! Exports all 11 documented CAPI 2.0 ordinals (`1..=10` and `99`). On Apple
//! platforms without an ISDN/CAPI 2.0 kernel driver, operational calls honestly
//! report CAPI 2.0 "COMMON-ISDN-API not installed" (`0x1109` / `0x1009`) after
//! safely sanitizing output pointers using unaligned writes.

#![allow(non_snake_case)]

use crate::types::{DWORD, LPVOID};
use std::ptr;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "CAPI_REGISTER"),
    (2, "CAPI_RELEASE"),
    (3, "CAPI_PUT_MESSAGE"),
    (4, "CAPI_GET_MESSAGE"),
    (5, "CAPI_WAIT_FOR_SIGNAL"),
    (6, "CAPI_GET_MANUFACTURER"),
    (7, "CAPI_GET_VERSION"),
    (8, "CAPI_GET_SERIAL_NUMBER"),
    (9, "CAPI_GET_PROFILE"),
    (10, "CAPI_INSTALLED"),
    (99, "CAPI_MANUFACTURER"),
];

// CAPI 2.0 Part I error codes.
pub const CAPI_NOERROR: DWORD = 0x0000;
pub const CAPI_ERR_REG_OS_RESOURCE: DWORD = 0x1008;
pub const CAPI_ERR_REG_NOT_INSTALLED: DWORD = 0x1009;
pub const CAPI_ERR_ILLEGAL_APP_ID: DWORD = 0x1101;
pub const CAPI_ERR_OS_RESOURCE: DWORD = 0x1108;
pub const CAPI_ERR_NOT_INSTALLED: DWORD = 0x1109;

/// Register a CAPI 2.0 application.
pub unsafe extern "win64" fn CAPI_REGISTER(
    _message_buffer_size: DWORD,
    _max_logical_connection: DWORD,
    _max_b_data_blocks: DWORD,
    _max_b_data_len: DWORD,
    p_appl_id: *mut DWORD,
) -> DWORD {
    if p_appl_id.is_null() {
        return CAPI_ERR_REG_OS_RESOURCE;
    }
    ptr::write_unaligned(p_appl_id, 0);
    CAPI_ERR_REG_NOT_INSTALLED
}

/// Release a previously registered CAPI 2.0 application.
pub unsafe extern "win64" fn CAPI_RELEASE(appl_id: DWORD) -> DWORD {
    if appl_id == 0 {
        return CAPI_ERR_ILLEGAL_APP_ID;
    }
    CAPI_ERR_NOT_INSTALLED
}

/// Pass a CAPI 2.0 message to COMMON-ISDN-API.
pub unsafe extern "win64" fn CAPI_PUT_MESSAGE(
    appl_id: DWORD,
    p_capi_message: LPVOID,
) -> DWORD {
    if appl_id == 0 {
        return CAPI_ERR_ILLEGAL_APP_ID;
    }
    if p_capi_message.is_null() {
        return CAPI_ERR_OS_RESOURCE;
    }
    CAPI_ERR_NOT_INSTALLED
}

/// Retrieve a pending CAPI 2.0 message from COMMON-ISDN-API.
pub unsafe extern "win64" fn CAPI_GET_MESSAGE(
    appl_id: DWORD,
    pp_capi_message: *mut LPVOID,
) -> DWORD {
    if !pp_capi_message.is_null() {
        ptr::write_unaligned(pp_capi_message, ptr::null_mut());
    }
    if appl_id == 0 {
        return CAPI_ERR_ILLEGAL_APP_ID;
    }
    if pp_capi_message.is_null() {
        return CAPI_ERR_OS_RESOURCE;
    }
    CAPI_ERR_NOT_INSTALLED
}

/// Wait for an incoming CAPI 2.0 signal (returns immediately when CAPI is not installed).
pub unsafe extern "win64" fn CAPI_WAIT_FOR_SIGNAL(appl_id: DWORD) -> DWORD {
    if appl_id == 0 {
        return CAPI_ERR_ILLEGAL_APP_ID;
    }
    CAPI_ERR_NOT_INSTALLED
}

/// Retrieve the CAPI 2.0 manufacturer string (64-byte ANSI buffer).
pub unsafe extern "win64" fn CAPI_GET_MANUFACTURER(sz_buffer: *mut u8) -> DWORD {
    if sz_buffer.is_null() {
        return CAPI_ERR_OS_RESOURCE;
    }
    ptr::write_unaligned(sz_buffer, 0);
    CAPI_ERR_NOT_INSTALLED
}

/// Retrieve CAPI 2.0 and manufacturer version numbers.
pub unsafe extern "win64" fn CAPI_GET_VERSION(
    p_capi_major: *mut DWORD,
    p_capi_minor: *mut DWORD,
    p_manufacturer_major: *mut DWORD,
    p_manufacturer_minor: *mut DWORD,
) -> DWORD {
    if !p_capi_major.is_null() {
        ptr::write_unaligned(p_capi_major, 0);
    }
    if !p_capi_minor.is_null() {
        ptr::write_unaligned(p_capi_minor, 0);
    }
    if !p_manufacturer_major.is_null() {
        ptr::write_unaligned(p_manufacturer_major, 0);
    }
    if !p_manufacturer_minor.is_null() {
        ptr::write_unaligned(p_manufacturer_minor, 0);
    }
    if p_capi_major.is_null()
        || p_capi_minor.is_null()
        || p_manufacturer_major.is_null()
        || p_manufacturer_minor.is_null()
    {
        return CAPI_ERR_OS_RESOURCE;
    }
    CAPI_ERR_NOT_INSTALLED
}

/// Retrieve the CAPI 2.0 controller serial number (8-byte ANSI buffer).
pub unsafe extern "win64" fn CAPI_GET_SERIAL_NUMBER(sz_buffer: *mut u8) -> DWORD {
    if sz_buffer.is_null() {
        return CAPI_ERR_OS_RESOURCE;
    }
    ptr::write_unaligned(sz_buffer, 0);
    CAPI_ERR_NOT_INSTALLED
}

/// Retrieve the CAPI 2.0 controller profile (64-byte buffer; `ctlr_nr == 0` queries count).
pub unsafe extern "win64" fn CAPI_GET_PROFILE(sz_buffer: LPVOID, ctlr_nr: DWORD) -> DWORD {
    if sz_buffer.is_null() {
        return CAPI_ERR_OS_RESOURCE;
    }
    if ctlr_nr == 0 {
        // Controller count word = 0 controllers installed.
        ptr::write_unaligned(sz_buffer as *mut u16, 0);
    } else {
        ptr::write_bytes(sz_buffer as *mut u8, 0, 64);
    }
    CAPI_ERR_NOT_INSTALLED
}

/// Query whether COMMON-ISDN-API 2.0 is installed (`0x0000` if present, `0x1109` if absent).
pub unsafe extern "win64" fn CAPI_INSTALLED() -> DWORD {
    CAPI_ERR_NOT_INSTALLED
}

/// Manufacturer-specific CAPI extension (unsupported).
pub unsafe extern "win64" fn CAPI_MANUFACTURER(
    _class: DWORD,
    _function: DWORD,
    _ctlr: DWORD,
    _p_params: LPVOID,
    _params_len: DWORD,
) -> DWORD {
    CAPI_ERR_NOT_INSTALLED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_and_ordinals_present_in_capi2032_table() {
        for &(ord, name) in ORDINALS {
            assert!(
                crate::lookup("capi2032.dll", name).is_some(),
                "missing capi2032.dll!{name}"
            );
            assert_eq!(
                crate::lookup_ordinal("capi2032.dll", ord),
                crate::lookup("capi2032.dll", name),
                "ordinal {ord} mismatch for {name}"
            );
        }
        assert_eq!(ORDINALS.len(), 11);
    }

    #[test]
    fn capi2032_honest_not_installed_and_unaligned_safety() {
        unsafe {
            assert_eq!(CAPI_INSTALLED(), CAPI_ERR_NOT_INSTALLED);

            // Unaligned pApplID buffer
            let mut raw = [0xFFu8; 8];
            let unaligned_id = raw.as_mut_ptr().add(1) as *mut DWORD;
            assert_eq!(
                CAPI_REGISTER(2048, 1, 2, 128, unaligned_id),
                CAPI_ERR_REG_NOT_INSTALLED
            );
            assert_eq!(ptr::read_unaligned(unaligned_id), 0);
            assert_eq!(
                CAPI_REGISTER(2048, 1, 2, 128, ptr::null_mut()),
                CAPI_ERR_REG_OS_RESOURCE
            );

            assert_eq!(CAPI_RELEASE(0), CAPI_ERR_ILLEGAL_APP_ID);
            assert_eq!(CAPI_RELEASE(1), CAPI_ERR_NOT_INSTALLED);

            let mut msg_byte = 0u8;
            assert_eq!(CAPI_PUT_MESSAGE(0, &mut msg_byte as *mut u8 as LPVOID), CAPI_ERR_ILLEGAL_APP_ID);
            assert_eq!(CAPI_PUT_MESSAGE(1, ptr::null_mut()), CAPI_ERR_OS_RESOURCE);
            assert_eq!(CAPI_PUT_MESSAGE(1, &mut msg_byte as *mut u8 as LPVOID), CAPI_ERR_NOT_INSTALLED);

            let mut msg_out: LPVOID = 0x1234usize as LPVOID;
            assert_eq!(CAPI_GET_MESSAGE(1, &mut msg_out), CAPI_ERR_NOT_INSTALLED);
            assert!(msg_out.is_null());
            assert_eq!(CAPI_GET_MESSAGE(1, ptr::null_mut()), CAPI_ERR_OS_RESOURCE);

            assert_eq!(CAPI_WAIT_FOR_SIGNAL(0), CAPI_ERR_ILLEGAL_APP_ID);
            assert_eq!(CAPI_WAIT_FOR_SIGNAL(1), CAPI_ERR_NOT_INSTALLED);

            let mut mfr = [0xAAu8; 64];
            assert_eq!(CAPI_GET_MANUFACTURER(mfr.as_mut_ptr()), CAPI_ERR_NOT_INSTALLED);
            assert_eq!(mfr[0], 0);
            assert_eq!(CAPI_GET_MANUFACTURER(ptr::null_mut()), CAPI_ERR_OS_RESOURCE);

            let (mut ma, mut mi, mut mma, mut mmi) = (9u32, 9u32, 9u32, 9u32);
            assert_eq!(
                CAPI_GET_VERSION(&mut ma, &mut mi, &mut mma, &mut mmi),
                CAPI_ERR_NOT_INSTALLED
            );
            assert_eq!((ma, mi, mma, mmi), (0, 0, 0, 0));

            let mut ser = [0xBBu8; 8];
            assert_eq!(CAPI_GET_SERIAL_NUMBER(ser.as_mut_ptr()), CAPI_ERR_NOT_INSTALLED);
            assert_eq!(ser[0], 0);

            let mut prof = [0xCCu8; 66];
            let unaligned_prof = prof.as_mut_ptr().add(1) as LPVOID;
            assert_eq!(CAPI_GET_PROFILE(unaligned_prof, 0), CAPI_ERR_NOT_INSTALLED);
            assert_eq!(ptr::read_unaligned(unaligned_prof as *const u16), 0);
            assert_eq!(CAPI_GET_PROFILE(unaligned_prof, 1), CAPI_ERR_NOT_INSTALLED);
            assert!(prof[1..65].iter().all(|&b| b == 0));

            assert_eq!(CAPI_MANUFACTURER(0, 0, 0, ptr::null_mut(), 0), CAPI_ERR_NOT_INSTALLED);
        }
    }
}
