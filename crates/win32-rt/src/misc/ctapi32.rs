// Ported from Wine 11.23 dlls/ctapi32/ (LGPL-2.1-or-later)
//! `ctapi32.dll`: Card Terminal API (CT-API 1.1) smart-card reader interface.
//!
//! Exports `CT_init`, `CT_data`, and `CT_close`. On platforms without an
//! attached CT-API hardware reader driver, `CT_init` returns `ERR_CT` (-8) and
//! `CT_data`/`CT_close` validate arguments and return `ERR_INVALID` (-1).

#![allow(non_snake_case)]

use std::ptr;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// CT-API 1.1 status codes (`IS8`).
pub const OK: i8 = 0;
pub const ERR_INVALID: i8 = -1;
pub const ERR_CT: i8 = -8;
pub const ERR_TRANS: i8 = -10;
pub const ERR_MEMORY: i8 = -11;
pub const ERR_HOST: i8 = -127;
pub const ERR_HTSI: i8 = -128;

/// Initialize host/card-terminal communication on logical terminal `ctn` and port `pn`.
pub unsafe extern "win64" fn CT_init(_ctn: u16, _pn: u16) -> i8 {
    ERR_CT
}

/// Exchange an APDU command/response with card terminal `ctn`.
pub unsafe extern "win64" fn CT_data(
    _ctn: u16,
    dad: *mut u8,
    sad: *mut u8,
    lenc: u16,
    command: *const u8,
    lenr: *mut u16,
    response: *mut u8,
) -> i8 {
    if !lenr.is_null() {
        ptr::write_unaligned(lenr, 0);
    }
    if dad.is_null()
        || sad.is_null()
        || lenr.is_null()
        || response.is_null()
        || (lenc > 0 && command.is_null())
    {
        return ERR_INVALID;
    }
    ERR_INVALID
}

/// Close host/card-terminal communication for logical terminal `ctn`.
pub unsafe extern "win64" fn CT_close(_ctn: u16) -> i8 {
    ERR_INVALID
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_ctapi32_table() {
        for sym in ["CT_init", "CT_data", "CT_close"] {
            assert!(
                crate::lookup("ctapi32.dll", sym).is_some(),
                "missing ctapi32.dll!{sym}"
            );
        }
    }

    #[test]
    fn ctapi32_returns_documented_error_codes() {
        unsafe {
            assert_eq!(CT_init(1, 1), ERR_CT);
            assert_eq!(CT_close(1), ERR_INVALID);

            let mut dad = 0u8;
            let mut sad = 2u8;
            let cmd = [0x20u8, 0x11, 0x00, 0x00, 0x00];
            let mut lenr_buf = [0xFFu8; 4];
            let unaligned_lenr = lenr_buf.as_mut_ptr().add(1) as *mut u16;
            let mut resp = [0u8; 32];

            assert_eq!(
                CT_data(
                    1,
                    &mut dad,
                    &mut sad,
                    cmd.len() as u16,
                    cmd.as_ptr(),
                    unaligned_lenr,
                    resp.as_mut_ptr(),
                ),
                ERR_INVALID
            );
            assert_eq!(ptr::read_unaligned(unaligned_lenr), 0);

            // Null pointer safety
            assert_eq!(
                CT_data(
                    1,
                    ptr::null_mut(),
                    &mut sad,
                    0,
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                ERR_INVALID
            );
        }
    }
}
