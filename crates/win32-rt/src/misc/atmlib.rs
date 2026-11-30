// Ported from Wine 11.23 dlls/atmlib/ (LGPL-2.1-or-later)
//! `atmlib.dll`: Adobe Type Manager (ATM) PostScript Type 1 font management API.
//! Reports ATM as not installed/loaded (`ATMProperlyLoaded() == FALSE`) so
//! legacy Windows applications gracefully fall back to standard GDI/TrueType fonts.

#![allow(non_camel_case_types, non_snake_case)]

use crate::types::{BOOL, DWORD, FALSE, LPCSTR, LPCWSTR, LPVOID, LPSTR, LPWSTR};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Documented Adobe Type Manager (ATM) status codes
pub const ATM_NOERR: i32 = 0;
pub const ATM_NOTRUNNING: i32 = -1;
pub const ATM_INVALIDFONT: i32 = -2;
pub const ATM_BADPARAM: i32 = -3;
pub const ATM_NOTSUPPORTED: i32 = -5;

/// `ATMProperlyLoaded`: returns `FALSE` because the Adobe Type Manager Type 1
/// kernel font driver is not installed.
pub unsafe extern "win64" fn ATMProperlyLoaded() -> BOOL {
    FALSE
}

/// `ATMFinish`: shuts down ATM client state; returns `0` (`ATM_NOERR`).
pub unsafe extern "win64" fn ATMFinish() -> i32 {
    ATM_NOERR
}

/// `ATMGetVersion`: returns 0 when ATM is not active.
pub unsafe extern "win64" fn ATMGetVersion() -> DWORD {
    0
}

pub unsafe extern "win64" fn ATMGetVersionEx(
    lp_ver: LPVOID,
    _lp_reserved: LPVOID,
) -> i32 {
    if lp_ver.is_null() {
        return ATM_BADPARAM;
    }
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMGetVersionExA(
    lp_ver: LPVOID,
    _lp_reserved: LPVOID,
) -> i32 {
    if lp_ver.is_null() {
        return ATM_BADPARAM;
    }
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMGetVersionExW(
    lp_ver: LPVOID,
    _lp_reserved: LPVOID,
) -> i32 {
    if lp_ver.is_null() {
        return ATM_BADPARAM;
    }
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMGetBuildStr(buf: LPSTR, size: i32) -> i32 {
    if !buf.is_null() && size > 0 {
        (buf as *mut u8).write_unaligned(0);
    }
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMGetBuildStrA(buf: LPSTR, size: i32) -> i32 {
    ATMGetBuildStr(buf, size)
}

pub unsafe extern "win64" fn ATMGetBuildStrW(buf: LPWSTR, size: i32) -> i32 {
    if !buf.is_null() && size > 0 {
        buf.write_unaligned(0);
    }
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMAddFont(_pfm: LPCSTR, _pfb: LPCSTR, _flags: i32) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMAddFontA(_pfm: LPCSTR, _pfb: LPCSTR, _flags: i32) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMAddFontW(_pfm: LPCWSTR, _pfb: LPCWSTR, _flags: i32) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMAddFontEx(
    _pfm: LPCSTR,
    _pfb: LPCSTR,
    _flags: i32,
    _info: LPVOID,
) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMAddFontExA(
    _pfm: LPCSTR,
    _pfb: LPCSTR,
    _flags: i32,
    _info: LPVOID,
) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMAddFontExW(
    _pfm: LPCWSTR,
    _pfb: LPCWSTR,
    _flags: i32,
    _info: LPVOID,
) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMBBoxBaseXYShowText(
    _hdc: usize,
    _x: i32,
    _y: i32,
    _text: LPCSTR,
    _len: i32,
    _flags: DWORD,
    _bbox: LPVOID,
) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMBBoxBaseXYShowTextA(
    _hdc: usize,
    _x: i32,
    _y: i32,
    _text: LPCSTR,
    _len: i32,
    _flags: DWORD,
    _bbox: LPVOID,
) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMBBoxBaseXYShowTextW(
    _hdc: usize,
    _x: i32,
    _y: i32,
    _text: LPCWSTR,
    _len: i32,
    _flags: DWORD,
    _bbox: LPVOID,
) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMBeginFontChange() -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMClient(_cmd: DWORD, _data: LPVOID) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMEndFontChange() -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMEnumFonts(_cb: LPVOID, _ctx: LPVOID) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMEnumFontsA(_cb: LPVOID, _ctx: LPVOID) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMEnumFontsW(_cb: LPVOID, _ctx: LPVOID) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMEnumMMFonts(_cb: LPVOID, _ctx: LPVOID) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMEnumMMFontsA(_cb: LPVOID, _ctx: LPVOID) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMEnumMMFontsW(_cb: LPVOID, _ctx: LPVOID) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMFontAvailable(
    _face: LPCSTR,
    _weight: i32,
    _italic: BOOL,
    _underline: BOOL,
    _strikeout: BOOL,
    _charset: i32,
) -> BOOL {
    FALSE
}
pub unsafe extern "win64" fn ATMFontAvailableA(
    _face: LPCSTR,
    _weight: i32,
    _italic: BOOL,
    _underline: BOOL,
    _strikeout: BOOL,
    _charset: i32,
) -> BOOL {
    FALSE
}
pub unsafe extern "win64" fn ATMFontAvailableW(
    _face: LPCWSTR,
    _weight: i32,
    _italic: BOOL,
    _underline: BOOL,
    _strikeout: BOOL,
    _charset: i32,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn ATMFontSelected(_hdc: usize) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn ATMFontStatus(_face: LPCSTR, _weight: i32, _italic: BOOL) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMFontStatusA(_face: LPCSTR, _weight: i32, _italic: BOOL) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMFontStatusW(_face: LPCWSTR, _weight: i32, _italic: BOOL) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMForceFontChange() -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMGetFontBBox(_hdc: usize, _bbox: LPVOID) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMGetFontInfo(_hdc: usize, _info: LPVOID) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetFontInfoA(_hdc: usize, _info: LPVOID) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetFontInfoW(_hdc: usize, _info: LPVOID) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMGetFontPaths(_hdc: usize, _pfm: LPSTR, _pfb: LPSTR) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetFontPathsA(_hdc: usize, _pfm: LPSTR, _pfb: LPSTR) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetFontPathsW(_hdc: usize, _pfm: LPWSTR, _pfb: LPWSTR) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMGetGlyphList(_hdc: usize, _buf: LPVOID, _size: *mut DWORD) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetGlyphListA(_hdc: usize, _buf: LPVOID, _size: *mut DWORD) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetGlyphListW(_hdc: usize, _buf: LPVOID, _size: *mut DWORD) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMGetMenuName(_hdc: usize, _buf: LPSTR, _size: i32) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetMenuNameA(_hdc: usize, _buf: LPSTR, _size: i32) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetMenuNameW(_hdc: usize, _buf: LPWSTR, _size: i32) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMGetNtmFields(_hdc: usize, _ntm: LPVOID) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetNtmFieldsA(_hdc: usize, _ntm: LPVOID) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetNtmFieldsW(_hdc: usize, _ntm: LPVOID) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMGetOutline(
    _hdc: usize,
    _ch: u32,
    _matrix: LPVOID,
    _move_to: LPVOID,
    _line_to: LPVOID,
    _curve_to: LPVOID,
    _close_path: LPVOID,
    _ctx: LPVOID,
) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetOutlineA(
    _hdc: usize,
    _ch: u32,
    _matrix: LPVOID,
    _move_to: LPVOID,
    _line_to: LPVOID,
    _curve_to: LPVOID,
    _close_path: LPVOID,
    _ctx: LPVOID,
) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetOutlineW(
    _hdc: usize,
    _ch: u32,
    _matrix: LPVOID,
    _move_to: LPVOID,
    _line_to: LPVOID,
    _curve_to: LPVOID,
    _close_path: LPVOID,
    _ctx: LPVOID,
) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMGetPostScriptName(_hdc: usize, _buf: LPSTR, _size: i32) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetPostScriptNameA(_hdc: usize, _buf: LPSTR, _size: i32) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMGetPostScriptNameW(_hdc: usize, _buf: LPWSTR, _size: i32) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMInstallSubstFontA(_name: LPCSTR, _info: LPVOID) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMInstallSubstFontW(_name: LPCWSTR, _info: LPVOID) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMMakePFM(_afm: LPCSTR, _pfm: LPCSTR) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMMakePFMA(_afm: LPCSTR, _pfm: LPCSTR) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMMakePFMW(_afm: LPCWSTR, _pfm: LPCWSTR) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMMakePSS(_name: LPCSTR, _out: LPCSTR) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMMakePSSA(_name: LPCSTR, _out: LPCSTR) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMMakePSSW(_name: LPCWSTR, _out: LPCWSTR) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMRemoveFont(_pfm: LPCSTR, _flags: i32) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMRemoveFontA(_pfm: LPCSTR, _flags: i32) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMRemoveFontW(_pfm: LPCWSTR, _flags: i32) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMRemoveSubstFontA(_name: LPCSTR) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMRemoveSubstFontW(_name: LPCWSTR) -> i32 {
    ATM_NOTRUNNING
}

pub unsafe extern "win64" fn ATMSelectEncoding(_hdc: usize, _encoding: i32) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMSelectObject(_hdc: usize, _hobj: usize, _flags: DWORD) -> usize {
    0
}
pub unsafe extern "win64" fn ATMSetFlags(_flags: DWORD) -> DWORD {
    0
}

pub unsafe extern "win64" fn ATMXYShowText(
    _hdc: usize,
    _x: i32,
    _y: i32,
    _text: LPCSTR,
    _len: i32,
    _flags: DWORD,
) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMXYShowTextA(
    _hdc: usize,
    _x: i32,
    _y: i32,
    _text: LPCSTR,
    _len: i32,
    _flags: DWORD,
) -> i32 {
    ATM_NOTRUNNING
}
pub unsafe extern "win64" fn ATMXYShowTextW(
    _hdc: usize,
    _x: i32,
    _y: i32,
    _text: LPCWSTR,
    _len: i32,
    _flags: DWORD,
) -> i32 {
    ATM_NOTRUNNING
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_atmlib_table() {
        for sym in [
            "ATMAddFont",
            "ATMAddFontA",
            "ATMAddFontEx",
            "ATMAddFontExA",
            "ATMAddFontExW",
            "ATMAddFontW",
            "ATMBBoxBaseXYShowText",
            "ATMBBoxBaseXYShowTextA",
            "ATMBBoxBaseXYShowTextW",
            "ATMBeginFontChange",
            "ATMClient",
            "ATMEndFontChange",
            "ATMEnumFonts",
            "ATMEnumFontsA",
            "ATMEnumFontsW",
            "ATMEnumMMFonts",
            "ATMEnumMMFontsA",
            "ATMEnumMMFontsW",
            "ATMFinish",
            "ATMFontAvailable",
            "ATMFontAvailableA",
            "ATMFontAvailableW",
            "ATMFontSelected",
            "ATMFontStatus",
            "ATMFontStatusA",
            "ATMFontStatusW",
            "ATMForceFontChange",
            "ATMGetBuildStr",
            "ATMGetBuildStrA",
            "ATMGetBuildStrW",
            "ATMGetFontBBox",
            "ATMGetFontInfo",
            "ATMGetFontInfoA",
            "ATMGetFontInfoW",
            "ATMGetFontPaths",
            "ATMGetFontPathsA",
            "ATMGetFontPathsW",
            "ATMGetGlyphList",
            "ATMGetGlyphListA",
            "ATMGetGlyphListW",
            "ATMGetMenuName",
            "ATMGetMenuNameA",
            "ATMGetMenuNameW",
            "ATMGetNtmFields",
            "ATMGetNtmFieldsA",
            "ATMGetNtmFieldsW",
            "ATMGetOutline",
            "ATMGetOutlineA",
            "ATMGetOutlineW",
            "ATMGetPostScriptName",
            "ATMGetPostScriptNameA",
            "ATMGetPostScriptNameW",
            "ATMGetVersion",
            "ATMGetVersionEx",
            "ATMGetVersionExA",
            "ATMGetVersionExW",
            "ATMInstallSubstFontA",
            "ATMInstallSubstFontW",
            "ATMMakePFM",
            "ATMMakePFMA",
            "ATMMakePFMW",
            "ATMMakePSS",
            "ATMMakePSSA",
            "ATMMakePSSW",
            "ATMProperlyLoaded",
            "ATMRemoveFont",
            "ATMRemoveFontA",
            "ATMRemoveFontW",
            "ATMRemoveSubstFontA",
            "ATMRemoveSubstFontW",
            "ATMSelectEncoding",
            "ATMSelectObject",
            "ATMSetFlags",
            "ATMXYShowText",
            "ATMXYShowTextA",
            "ATMXYShowTextW",
        ] {
            assert!(
                crate::lookup("atmlib.dll", sym).is_some(),
                "missing atmlib.dll!{sym}"
            );
        }
    }

    #[test]
    fn basic_atm_queries() {
        unsafe {
            assert_eq!(ATMProperlyLoaded(), FALSE);
            assert_eq!(ATMFinish(), ATM_NOERR);
            assert_eq!(ATMGetVersion(), 0);
            assert_eq!(ATMGetVersionEx(std::ptr::null_mut(), std::ptr::null_mut()), ATM_BADPARAM);
            let mut dummy = [0u8; 32];
            assert_eq!(ATMGetVersionEx(dummy.as_mut_ptr().cast(), std::ptr::null_mut()), ATM_NOTRUNNING);
            let mut s = [b'X'; 8];
            assert_eq!(ATMGetBuildStrA(s.as_mut_ptr() as LPSTR, 8), ATM_NOTRUNNING);
            assert_eq!(s[0], 0);
            let mut ws = [0x0041u16; 8];
            assert_eq!(ATMGetBuildStrW(ws.as_mut_ptr(), 8), ATM_NOTRUNNING);
            assert_eq!(ws[0], 0);
            assert_eq!(ATMFontSelected(0), FALSE);
        }
    }
}
