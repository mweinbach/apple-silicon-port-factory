// Ported from Wine 11.23 dlls/scarddlg/ (LGPL-2.1-or-later)
//! `scarddlg.dll`: Smart Card Common UI Dialogs (`GetOpenCardNameA/W`,
//! `SCardUIDlgSelectCardA/W`, `SCardDlgExtendedError`).

use crate::types::{DWORD, LONG, LPVOID};
use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "GetOpenCardNameA"),
    (2, "GetOpenCardNameW"),
    (3, "SCardDlgExtendedError"),
    (4, "SCardUIDlgSelectCardA"),
    (5, "SCardUIDlgSelectCardW"),
];

const SCARD_E_INVALID_PARAMETER: LONG = 0x8010_0004u32 as i32;
const SCARD_E_NO_READERS_AVAILABLE: LONG = 0x8010_002Eu32 as i32;

static LAST_DLG_ERROR: AtomicI32 = AtomicI32::new(0);

unsafe fn validate_opencard_struct(p: LPVOID) -> LONG {
    if p.is_null() {
        LAST_DLG_ERROR.store(SCARD_E_INVALID_PARAMETER, Ordering::Relaxed);
        return SCARD_E_INVALID_PARAMETER;
    }
    let sz = ptr::read_unaligned(p as *const DWORD);
    if sz < std::mem::size_of::<DWORD>() as DWORD {
        LAST_DLG_ERROR.store(SCARD_E_INVALID_PARAMETER, Ordering::Relaxed);
        return SCARD_E_INVALID_PARAMETER;
    }
    LAST_DLG_ERROR.store(SCARD_E_NO_READERS_AVAILABLE, Ordering::Relaxed);
    SCARD_E_NO_READERS_AVAILABLE
}

pub unsafe extern "win64" fn GetOpenCardNameA(lp_ocn: LPVOID) -> LONG {
    validate_opencard_struct(lp_ocn)
}

pub unsafe extern "win64" fn GetOpenCardNameW(lp_ocn: LPVOID) -> LONG {
    validate_opencard_struct(lp_ocn)
}

pub unsafe extern "win64" fn SCardDlgExtendedError() -> LONG {
    LAST_DLG_ERROR.load(Ordering::Relaxed)
}

pub unsafe extern "win64" fn SCardUIDlgSelectCardA(lp_ocn_ex: LPVOID) -> LONG {
    validate_opencard_struct(lp_ocn_ex)
}

pub unsafe extern "win64" fn SCardUIDlgSelectCardW(lp_ocn_ex: LPVOID) -> LONG {
    validate_opencard_struct(lp_ocn_ex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_and_ordinals_present_in_scarddlg_table() {
        for sym in [
            "GetOpenCardNameA",
            "GetOpenCardNameW",
            "SCardDlgExtendedError",
            "SCardUIDlgSelectCardA",
            "SCardUIDlgSelectCardW",
        ] {
            assert!(
                crate::lookup("scarddlg.dll", sym).is_some(),
                "missing scarddlg.dll!{sym}"
            );
        }
        unsafe {
            assert_eq!(GetOpenCardNameA(ptr::null_mut()), SCARD_E_INVALID_PARAMETER);
            assert_eq!(SCardDlgExtendedError(), SCARD_E_INVALID_PARAMETER);
            let mut fake_struct = [64u32; 16];
            assert_eq!(
                SCardUIDlgSelectCardW(fake_struct.as_mut_ptr() as LPVOID),
                SCARD_E_NO_READERS_AVAILABLE
            );
            assert_eq!(SCardDlgExtendedError(), SCARD_E_NO_READERS_AVAILABLE);
        }
    }
}
