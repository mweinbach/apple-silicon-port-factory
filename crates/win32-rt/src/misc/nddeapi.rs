// Ported from Wine 11.23 dlls/nddeapi/ (LGPL-2.1-or-later)
//! `nddeapi.dll`: Windows Network DDE Share Management API (legacy).
//!
//! Microsoft permanently removed Network DDE in Windows Vista; on Windows Vista through
//! Windows 11 all share management functions in `nddeapi.dll` return `NDDE_NOT_IMPLEMENTED`
//! (14) and share/app-topic validators return `FALSE`. All documented ordinals (500–513 and
//! 600–613) are preserved for ordinal-importing legacy binaries.

use std::ffi::c_void;

use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (500, "NDdeShareAddA"),
    (501, "NDdeShareDelA"),
    (502, "NDdeShareEnumA"),
    (503, "NDdeShareGetInfoA"),
    (504, "NDdeShareSetInfoA"),
    (505, "NDdeGetErrorStringA"),
    (506, "NDdeIsValidShareNameA"),
    (507, "NDdeIsValidAppTopicListA"),
    (509, "NDdeGetShareSecurityA"),
    (510, "NDdeSetShareSecurityA"),
    (511, "NDdeGetTrustedShareA"),
    (512, "NDdeSetTrustedShareA"),
    (513, "NDdeTrustedShareEnumA"),
    (600, "NDdeShareAddW"),
    (601, "NDdeShareDelW"),
    (602, "NDdeShareEnumW"),
    (603, "NDdeShareGetInfoW"),
    (604, "NDdeShareSetInfoW"),
    (605, "NDdeGetErrorStringW"),
    (606, "NDdeIsValidShareNameW"),
    (607, "NDdeIsValidAppTopicListW"),
    (609, "NDdeGetShareSecurityW"),
    (610, "NDdeSetShareSecurityW"),
    (611, "NDdeGetTrustedShareW"),
    (612, "NDdeSetTrustedShareW"),
    (613, "NDdeTrustedShareEnumW"),
];

pub const NDDE_NO_ERROR: UINT = 0;
pub const NDDE_NOT_IMPLEMENTED: UINT = 14;

// ---------------------------------------------------------------------------
// ANSI exports (ordinals 500..513)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NDdeShareAddA(
    _lpsz_server: LPSTR,
    _n_level: UINT,
    _p_sd: *mut c_void,
    _lp_buffer: *mut u8,
    _c_buf_size: DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeShareAddA -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeShareDelA(
    _lpsz_server: LPSTR,
    _lpsz_share_name: LPSTR,
    _w_reserved: UINT,
) -> UINT {
    log::trace!("nddeapi!NDdeShareDelA -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeShareEnumA(
    _lpsz_server: LPSTR,
    _n_level: UINT,
    _lp_buffer: *mut u8,
    _c_buf_size: DWORD,
    _lpn_entries_read: *mut DWORD,
    _lpcb_total_available: *mut DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeShareEnumA -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeShareGetInfoA(
    _lpsz_server: LPSTR,
    _lpsz_share_name: LPSTR,
    _n_level: UINT,
    _lp_buffer: *mut u8,
    _c_buf_size: DWORD,
    _lpn_total_available: *mut DWORD,
    _lpn_items: *mut WORD,
) -> UINT {
    log::trace!("nddeapi!NDdeShareGetInfoA -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeShareSetInfoA(
    _lpsz_server: LPSTR,
    _lpsz_share_name: LPSTR,
    _n_level: UINT,
    _lp_buffer: *mut u8,
    _c_buf_size: DWORD,
    _s_parm_num: WORD,
) -> UINT {
    log::trace!("nddeapi!NDdeShareSetInfoA -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeGetErrorStringA(
    _u_error_code: UINT,
    _lpsz_error_string: LPSTR,
    _c_buf_size: DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeGetErrorStringA -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeIsValidShareNameA(_share_name: LPSTR) -> BOOL {
    log::trace!("nddeapi!NDdeIsValidShareNameA -> FALSE");
    FALSE
}

pub unsafe extern "win64" fn NDdeIsValidAppTopicListA(_target_topic: LPSTR) -> BOOL {
    log::trace!("nddeapi!NDdeIsValidAppTopicListA -> FALSE");
    FALSE
}

pub unsafe extern "win64" fn NDdeGetShareSecurityA(
    _lpsz_server: LPSTR,
    _lpsz_share_name: LPSTR,
    _si: DWORD,
    _p_sd: *mut c_void,
    _cb_sd: DWORD,
    _lpcbsd_required: *mut DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeGetShareSecurityA -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeSetShareSecurityA(
    _lpsz_server: LPSTR,
    _lpsz_share_name: LPSTR,
    _si: DWORD,
    _p_sd: *mut c_void,
) -> UINT {
    log::trace!("nddeapi!NDdeSetShareSecurityA -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeGetTrustedShareA(
    _lpsz_server: LPSTR,
    _lpsz_share_name: LPSTR,
    _lpdw_trust_options: *mut DWORD,
    _lpdw_share_mod_id0: *mut DWORD,
    _lpdw_share_mod_id1: *mut DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeGetTrustedShareA -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeSetTrustedShareA(
    _lpsz_server: LPSTR,
    _lpsz_share_name: LPSTR,
    _dw_trust_options: DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeSetTrustedShareA -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeTrustedShareEnumA(
    _lpsz_server: LPSTR,
    _n_level: UINT,
    _lp_buffer: *mut u8,
    _c_buf_size: DWORD,
    _lpn_entries_read: *mut DWORD,
    _lpcb_total_available: *mut DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeTrustedShareEnumA -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeSpecialCommandA(
    _lpsz_server: LPSTR,
    _n_command: UINT,
    _lp_data_in: *mut u8,
    _n_bytes_data_in: DWORD,
    _lp_data_out: *mut u8,
    _n_bytes_data_out: *mut DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeSpecialCommandA -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

// ---------------------------------------------------------------------------
// Wide exports (ordinals 600..613)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NDdeShareAddW(
    _lpsz_server: LPWSTR,
    _n_level: UINT,
    _p_sd: *mut c_void,
    _lp_buffer: *mut u8,
    _c_buf_size: DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeShareAddW -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeShareDelW(
    _lpsz_server: LPWSTR,
    _lpsz_share_name: LPWSTR,
    _w_reserved: UINT,
) -> UINT {
    log::trace!("nddeapi!NDdeShareDelW -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeShareEnumW(
    _lpsz_server: LPWSTR,
    _n_level: UINT,
    _lp_buffer: *mut u8,
    _c_buf_size: DWORD,
    _lpn_entries_read: *mut DWORD,
    _lpcb_total_available: *mut DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeShareEnumW -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeShareGetInfoW(
    _lpsz_server: LPWSTR,
    _lpsz_share_name: LPWSTR,
    _n_level: UINT,
    _lp_buffer: *mut u8,
    _c_buf_size: DWORD,
    _lpn_total_available: *mut DWORD,
    _lpn_items: *mut WORD,
) -> UINT {
    log::trace!("nddeapi!NDdeShareGetInfoW -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeShareSetInfoW(
    _lpsz_server: LPWSTR,
    _lpsz_share_name: LPWSTR,
    _n_level: UINT,
    _lp_buffer: *mut u8,
    _c_buf_size: DWORD,
    _s_parm_num: WORD,
) -> UINT {
    log::trace!("nddeapi!NDdeShareSetInfoW -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeGetErrorStringW(
    _u_error_code: UINT,
    _lpsz_error_string: LPWSTR,
    _c_buf_size: DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeGetErrorStringW -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeIsValidShareNameW(_share_name: LPWSTR) -> BOOL {
    log::trace!("nddeapi!NDdeIsValidShareNameW -> FALSE");
    FALSE
}

pub unsafe extern "win64" fn NDdeIsValidAppTopicListW(_target_topic: LPWSTR) -> BOOL {
    log::trace!("nddeapi!NDdeIsValidAppTopicListW -> FALSE");
    FALSE
}

pub unsafe extern "win64" fn NDdeGetShareSecurityW(
    _lpsz_server: LPWSTR,
    _lpsz_share_name: LPWSTR,
    _si: DWORD,
    _p_sd: *mut c_void,
    _cb_sd: DWORD,
    _lpcbsd_required: *mut DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeGetShareSecurityW -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeSetShareSecurityW(
    _lpsz_server: LPWSTR,
    _lpsz_share_name: LPWSTR,
    _si: DWORD,
    _p_sd: *mut c_void,
) -> UINT {
    log::trace!("nddeapi!NDdeSetShareSecurityW -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeGetTrustedShareW(
    _lpsz_server: LPWSTR,
    _lpsz_share_name: LPWSTR,
    _lpdw_trust_options: *mut DWORD,
    _lpdw_share_mod_id0: *mut DWORD,
    _lpdw_share_mod_id1: *mut DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeGetTrustedShareW -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeSetTrustedShareW(
    _lpsz_server: LPWSTR,
    _lpsz_share_name: LPWSTR,
    _dw_trust_options: DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeSetTrustedShareW -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeTrustedShareEnumW(
    _lpsz_server: LPWSTR,
    _n_level: UINT,
    _lp_buffer: *mut u8,
    _c_buf_size: DWORD,
    _lpn_entries_read: *mut DWORD,
    _lpcb_total_available: *mut DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeTrustedShareEnumW -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn NDdeSpecialCommandW(
    _lpsz_server: LPWSTR,
    _n_command: UINT,
    _lp_data_in: *mut u8,
    _n_bytes_data_in: DWORD,
    _lp_data_out: *mut u8,
    _n_bytes_data_out: *mut DWORD,
) -> UINT {
    log::trace!("nddeapi!NDdeSpecialCommandW -> NDDE_NOT_IMPLEMENTED");
    NDDE_NOT_IMPLEMENTED
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn exports_present_in_nddeapi_table() {
        for sym in [
            "NDdeShareAddA",
            "NDdeShareAddW",
            "NDdeShareDelA",
            "NDdeShareDelW",
            "NDdeShareEnumA",
            "NDdeShareEnumW",
            "NDdeShareGetInfoA",
            "NDdeShareGetInfoW",
            "NDdeShareSetInfoA",
            "NDdeShareSetInfoW",
            "NDdeGetErrorStringA",
            "NDdeGetErrorStringW",
            "NDdeIsValidShareNameA",
            "NDdeIsValidShareNameW",
            "NDdeIsValidAppTopicListA",
            "NDdeIsValidAppTopicListW",
        ] {
            assert!(crate::lookup("nddeapi.dll", sym).is_some(), "missing nddeapi.dll!{sym}");
        }
        for &(ord, sym) in ORDINALS {
            assert!(
                crate::lookup_ordinal("nddeapi.dll", ord).is_some(),
                "missing nddeapi.dll ordinal {ord} ({sym})"
            );
        }
    }

    #[test]
    fn vista_plus_ndde_returns_not_implemented_and_false() {
        unsafe {
            assert_eq!(NDdeShareAddA(null_mut(), 2, null_mut(), null_mut(), 0), NDDE_NOT_IMPLEMENTED);
            assert_eq!(NDdeShareDelA(null_mut(), null_mut(), 0), NDDE_NOT_IMPLEMENTED);
            assert_eq!(NDdeShareEnumA(null_mut(), 0, null_mut(), 0, null_mut(), null_mut()), NDDE_NOT_IMPLEMENTED);
            assert_eq!(
                NDdeShareGetInfoA(null_mut(), null_mut(), 2, null_mut(), 0, null_mut(), null_mut()),
                NDDE_NOT_IMPLEMENTED
            );
            assert_eq!(NDdeShareSetInfoA(null_mut(), null_mut(), 2, null_mut(), 0, 0), NDDE_NOT_IMPLEMENTED);
            assert_eq!(NDdeGetErrorStringA(NDDE_NOT_IMPLEMENTED, null_mut(), 0), NDDE_NOT_IMPLEMENTED);
            assert_eq!(NDdeIsValidShareNameA(b"TestShare$\0".as_ptr() as LPSTR), FALSE);
            assert_eq!(NDdeIsValidAppTopicListA(b"App|Topic\0\0".as_ptr() as LPSTR), FALSE);

            assert_eq!(NDdeShareAddW(null_mut(), 2, null_mut(), null_mut(), 0), NDDE_NOT_IMPLEMENTED);
            assert_eq!(NDdeShareDelW(null_mut(), null_mut(), 0), NDDE_NOT_IMPLEMENTED);
            assert_eq!(NDdeShareEnumW(null_mut(), 0, null_mut(), 0, null_mut(), null_mut()), NDDE_NOT_IMPLEMENTED);
            assert_eq!(
                NDdeShareGetInfoW(null_mut(), null_mut(), 2, null_mut(), 0, null_mut(), null_mut()),
                NDDE_NOT_IMPLEMENTED
            );
            assert_eq!(NDdeShareSetInfoW(null_mut(), null_mut(), 2, null_mut(), 0, 0), NDDE_NOT_IMPLEMENTED);
            assert_eq!(NDdeGetErrorStringW(NDDE_NOT_IMPLEMENTED, null_mut(), 0), NDDE_NOT_IMPLEMENTED);
            assert_eq!(NDdeIsValidShareNameW(null_mut()), FALSE);
            assert_eq!(NDdeIsValidAppTopicListW(null_mut()), FALSE);
            assert_eq!(NDdeGetTrustedShareW(null_mut(), null_mut(), null_mut(), null_mut(), null_mut()), NDDE_NOT_IMPLEMENTED);
            assert_eq!(NDdeSetTrustedShareW(null_mut(), null_mut(), 0), NDDE_NOT_IMPLEMENTED);
            assert_eq!(NDdeTrustedShareEnumW(null_mut(), 0, null_mut(), 0, null_mut(), null_mut()), NDDE_NOT_IMPLEMENTED);
            assert_eq!(NDdeSpecialCommandA(null_mut(), 0, null_mut(), 0, null_mut(), null_mut()), NDDE_NOT_IMPLEMENTED);
            assert_eq!(NDdeSpecialCommandW(null_mut(), 0, null_mut(), 0, null_mut(), null_mut()), NDDE_NOT_IMPLEMENTED);
        }
    }

    #[test]
    fn ordinals_table_matches_spec() {
        assert_eq!(ORDINALS.len(), 26);
        assert!(ORDINALS.contains(&(500, "NDdeShareAddA")));
        assert!(ORDINALS.contains(&(507, "NDdeIsValidAppTopicListA")));
        assert!(ORDINALS.contains(&(513, "NDdeTrustedShareEnumA")));
        assert!(ORDINALS.contains(&(600, "NDdeShareAddW")));
        assert!(ORDINALS.contains(&(607, "NDdeIsValidAppTopicListW")));
        assert!(ORDINALS.contains(&(613, "NDdeTrustedShareEnumW")));
    }
}
