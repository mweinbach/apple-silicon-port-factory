// Ported from Wine 11.23 dlls/winnls32/ and include/winnls32.h, include/ime.h (LGPL-2.1-or-later)
//! `winnls32.dll`: Legacy Windows 3.1/95 IME compatibility layer (`WINNLSEnableIME`,
//! `WINNLSGetEnableStatus`, `WINNLSGetIMEHotkey`, `IMPGetIMEA/W`, `IMPQueryIMEA/W`,
//! `IMPSetIMEA/W`, `SendIMEMessageExA/W`, and Wine 11.23 `winnls32.spec` ordinal
//! entry points `WINNLS32*` / `IMP32*` / `IME32*`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use crate::strings::{read_ansi_len, read_wide_len, write_ansi_z, write_wide_z};
use crate::types::err::{ERROR_CALL_NOT_IMPLEMENTED, ERROR_INVALID_PARAMETER};
use crate::types::{BOOL, FALSE, HWND, TRUE};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

// Wine 11.23 dlls/winnls32/winnls32.spec ordinals
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "WINNLS32EnableIME"),
    (2, "WINNLS32GetEnableStatus"),
    (3, "WINNLS32GetIMEHotKey"),
    (21, "IMP32GetIME"),
    (22, "IMP32QueryIME"),
    (23, "IMP32SetIME"),
    (41, "IME32SendIMEMessageEx"),
];

// IMESTRUCT.fnc command codes (Wine include/ime.h)
pub const IME_GETIMECAPS: u32 = 0x03;
pub const IME_SETOPEN: u32 = 0x04;
pub const IME_GETOPEN: u32 = 0x05;
pub const IME_GETVERSION: u32 = 0x07;
pub const IME_SETCONVERSIONWINDOW: u32 = 0x08;
pub const IME_SETCONVERSIONMODE: u32 = 0x10;
pub const IME_GETCONVERSIONMODE: u32 = 0x11;
pub const IME_SET_MODE: u32 = 0x12;

pub const IME_VERSION_310: usize = 0x0003_000A;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DATETIME {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub min: u16,
    pub sec: u16,
}

const _: () = assert!(std::mem::size_of::<DATETIME>() == 12);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IMEPROA {
    pub hWnd: HWND,
    pub InstDate: DATETIME,
    pub wVersion: u32,
    pub szDescription: [u8; 50],
    pub szName: [u8; 80],
    pub szOptions: [u8; 30],
}

const _: () = assert!(std::mem::size_of::<IMEPROA>() == 184);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IMEPROW {
    pub hWnd: HWND,
    pub InstDate: DATETIME,
    pub wVersion: u32,
    pub szDescription: [u16; 50],
    pub szName: [u16; 80],
    pub szOptions: [u16; 30],
}

const _: () = assert!(std::mem::size_of::<IMEPROW>() == 344);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct IMESTRUCT {
    pub fnc: u32,
    pub _pad0: u32,
    pub wParam: usize,
    pub wCount: u32,
    pub dchSource: u32,
    pub dchDest: u32,
    pub _pad1: u32,
    pub lParam1: isize,
    pub lParam2: isize,
    pub lParam3: isize,
}

const _: () = assert!(std::mem::size_of::<IMESTRUCT>() == 56);

#[derive(Clone, Default)]
struct StoredImeProfile {
    hwnd: usize,
    inst_date: DATETIME,
    version: u32,
    description: String,
    name: String,
    options: String,
}

#[derive(Default)]
struct WinNlsState {
    /// Per-HWND IME enabled flag (key 0 = global/thread default).
    enabled: HashMap<usize, bool>,
    /// Per-HWND conversion mode for SendIMEMessageEx.
    conversion_mode: HashMap<usize, usize>,
    /// Active legacy IME profile set via `IMPSetIMEA/W`.
    profile: Option<StoredImeProfile>,
}

static STATE: LazyLock<Mutex<WinNlsState>> = LazyLock::new(|| Mutex::new(WinNlsState::default()));

fn get_enable_status_impl(hwnd: HWND) -> BOOL {
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let key = hwnd as usize;
    let enabled = st
        .enabled
        .get(&key)
        .copied()
        .or_else(|| st.enabled.get(&0).copied())
        .unwrap_or(false);
    if enabled {
        TRUE
    } else {
        FALSE
    }
}

fn enable_ime_impl(hwnd: HWND, enable: BOOL) -> BOOL {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let key = hwnd as usize;
    let prev = st
        .enabled
        .get(&key)
        .copied()
        .or_else(|| st.enabled.get(&0).copied())
        .unwrap_or(false);
    st.enabled.insert(key, enable != 0);
    if prev {
        TRUE
    } else {
        FALSE
    }
}

unsafe fn write_profile_a(dst: *mut IMEPROA, prof: &StoredImeProfile) {
    let mut out = IMEPROA {
        hWnd: prof.hwnd as HWND,
        InstDate: prof.inst_date,
        wVersion: prof.version,
        szDescription: [0u8; 50],
        szName: [0u8; 80],
        szOptions: [0u8; 30],
    };
    write_ansi_z(out.szDescription.as_mut_ptr(), 50, &prof.description);
    write_ansi_z(out.szName.as_mut_ptr(), 80, &prof.name);
    write_ansi_z(out.szOptions.as_mut_ptr(), 30, &prof.options);
    std::ptr::write_unaligned(dst, out);
}

unsafe fn write_profile_w(dst: *mut IMEPROW, prof: &StoredImeProfile) {
    let mut out = IMEPROW {
        hWnd: prof.hwnd as HWND,
        InstDate: prof.inst_date,
        wVersion: prof.version,
        szDescription: [0u16; 50],
        szName: [0u16; 80],
        szOptions: [0u16; 30],
    };
    write_wide_z(out.szDescription.as_mut_ptr(), 50, &prof.description);
    write_wide_z(out.szName.as_mut_ptr(), 80, &prof.name);
    write_wide_z(out.szOptions.as_mut_ptr(), 30, &prof.options);
    std::ptr::write_unaligned(dst, out);
}

unsafe fn send_ime_message_ex_impl(hwnd: HWND, lparam: isize) -> isize {
    let handle = lparam as *mut std::ffi::c_void;
    if handle.is_null() || crate::kernel32::memory::GlobalSize(handle) < std::mem::size_of::<IMESTRUCT>() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let ptr = crate::kernel32::memory::GlobalLock(handle).cast::<IMESTRUCT>();
    if ptr.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut msg = std::ptr::read_unaligned(ptr);
    let key = hwnd as usize;
    let ret: isize = match msg.fnc {
        IME_GETVERSION => {
            msg.wParam = IME_VERSION_310;
            1
        }
        IME_GETOPEN => {
            let open = get_enable_status_impl(hwnd) != 0;
            msg.wParam = if open { 1 } else { 0 };
            1
        }
        IME_SETOPEN => {
            let prev = enable_ime_impl(hwnd, if msg.wParam != 0 { TRUE } else { FALSE });
            prev as isize
        }
        IME_GETIMECAPS => {
            msg.wParam = 0;
            1
        }
        IME_GETCONVERSIONMODE => {
            let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
            let mode = st.conversion_mode.get(&key).copied().unwrap_or(0);
            msg.wParam = mode;
            mode as isize
        }
        IME_SETCONVERSIONMODE | IME_SET_MODE => {
            let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
            let prev = st.conversion_mode.insert(key, msg.wParam).unwrap_or(0);
            prev as isize
        }
        IME_SETCONVERSIONWINDOW => 1,
        _ => {
            crate::kernel32::memory::GlobalUnlock(handle);
            crate::teb::set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
            return 0;
        }
    };
    std::ptr::write_unaligned(ptr, msg);
    crate::kernel32::memory::GlobalUnlock(handle);
    ret
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports (Win32 API + Wine 11.23 winnls32.spec ordinal exports)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WINNLSEnableIME(hwnd: HWND, enable: BOOL) -> BOOL {
    enable_ime_impl(hwnd, enable)
}

pub unsafe extern "win64" fn WINNLS32EnableIME(hwnd: HWND, enable: BOOL) -> BOOL {
    enable_ime_impl(hwnd, enable)
}

pub unsafe extern "win64" fn WINNLSGetEnableStatus(hwnd: HWND) -> BOOL {
    get_enable_status_impl(hwnd)
}

pub unsafe extern "win64" fn WINNLS32GetEnableStatus(hwnd: HWND) -> BOOL {
    get_enable_status_impl(hwnd)
}

pub unsafe extern "win64" fn WINNLSGetIMEHotkey(_hwnd: HWND) -> u32 {
    0
}

pub unsafe extern "win64" fn WINNLS32GetIMEHotKey(_hwnd: HWND) -> u32 {
    0
}

pub unsafe extern "win64" fn IMPGetIMEA(_hwnd: HWND, lpimepro: *mut IMEPROA) -> BOOL {
    if lpimepro.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref prof) = st.profile {
        write_profile_a(lpimepro, prof);
        TRUE
    } else {
        std::ptr::write_bytes(lpimepro as *mut u8, 0, std::mem::size_of::<IMEPROA>());
        FALSE
    }
}

pub unsafe extern "win64" fn IMPGetIMEW(_hwnd: HWND, lpimepro: *mut IMEPROW) -> BOOL {
    if lpimepro.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref prof) = st.profile {
        write_profile_w(lpimepro, prof);
        TRUE
    } else {
        std::ptr::write_bytes(lpimepro as *mut u8, 0, std::mem::size_of::<IMEPROW>());
        FALSE
    }
}

pub unsafe extern "win64" fn IMP32GetIME(hwnd: HWND, lpimepro: *mut IMEPROA) -> BOOL {
    IMPGetIMEA(hwnd, lpimepro)
}

pub unsafe extern "win64" fn IMPQueryIMEA(lpimepro: *mut IMEPROA) -> BOOL {
    if lpimepro.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let query = std::ptr::read_unaligned(lpimepro);
    let wanted = read_ansi_len(query.szName.as_ptr(), query.szName.len());
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref prof) = st.profile {
        if wanted.is_empty() || prof.name.eq_ignore_ascii_case(&wanted) {
            write_profile_a(lpimepro, prof);
            return TRUE;
        }
    }
    FALSE
}

pub unsafe extern "win64" fn IMPQueryIMEW(lpimepro: *mut IMEPROW) -> BOOL {
    if lpimepro.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let query = std::ptr::read_unaligned(lpimepro);
    let wanted = read_wide_len(query.szName.as_ptr(), query.szName.len());
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref prof) = st.profile {
        if wanted.is_empty() || prof.name.eq_ignore_ascii_case(&wanted) {
            write_profile_w(lpimepro, prof);
            return TRUE;
        }
    }
    FALSE
}

pub unsafe extern "win64" fn IMP32QueryIME(lpimepro: *mut IMEPROA) -> BOOL {
    IMPQueryIMEA(lpimepro)
}

pub unsafe extern "win64" fn IMPSetIMEA(hwnd: HWND, lpimepro: *mut IMEPROA) -> BOOL {
    if lpimepro.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let raw = std::ptr::read_unaligned(lpimepro);
    let name = read_ansi_len(raw.szName.as_ptr(), raw.szName.len());
    let description = read_ansi_len(raw.szDescription.as_ptr(), raw.szDescription.len());
    let options = read_ansi_len(raw.szOptions.as_ptr(), raw.szOptions.len());
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if name.is_empty() && description.is_empty() {
        st.profile = None;
    } else {
        st.profile = Some(StoredImeProfile {
            hwnd: if raw.hWnd.is_null() {
                hwnd as usize
            } else {
                raw.hWnd as usize
            },
            inst_date: raw.InstDate,
            version: raw.wVersion,
            description,
            name,
            options,
        });
    }
    TRUE
}

pub unsafe extern "win64" fn IMPSetIMEW(hwnd: HWND, lpimepro: *mut IMEPROW) -> BOOL {
    if lpimepro.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let raw = std::ptr::read_unaligned(lpimepro);
    let name = read_wide_len(raw.szName.as_ptr(), raw.szName.len());
    let description = read_wide_len(raw.szDescription.as_ptr(), raw.szDescription.len());
    let options = read_wide_len(raw.szOptions.as_ptr(), raw.szOptions.len());
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if name.is_empty() && description.is_empty() {
        st.profile = None;
    } else {
        st.profile = Some(StoredImeProfile {
            hwnd: if raw.hWnd.is_null() {
                hwnd as usize
            } else {
                raw.hWnd as usize
            },
            inst_date: raw.InstDate,
            version: raw.wVersion,
            description,
            name,
            options,
        });
    }
    TRUE
}

pub unsafe extern "win64" fn IMP32SetIME(hwnd: HWND, lpimepro: *mut IMEPROA) -> BOOL {
    IMPSetIMEA(hwnd, lpimepro)
}

pub unsafe extern "win64" fn SendIMEMessageExA(hwnd: HWND, lparam: isize) -> isize {
    send_ime_message_ex_impl(hwnd, lparam)
}

pub unsafe extern "win64" fn SendIMEMessageExW(hwnd: HWND, lparam: isize) -> isize {
    send_ime_message_ex_impl(hwnd, lparam)
}

pub unsafe extern "win64" fn IME32SendIMEMessageEx(hwnd: HWND, lparam: isize) -> isize {
    send_ime_message_ex_impl(hwnd, lparam)
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_and_ordinals_present_in_winnls32_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "winnls32.dll")
            .expect("winnls32.dll registered");
        for sym in [
            "WINNLSGetEnableStatus",
            "WINNLSEnableIME",
            "WINNLSGetIMEHotkey",
            "IMPGetIMEA",
            "IMPGetIMEW",
            "IMPQueryIMEA",
            "IMPQueryIMEW",
            "IMPSetIMEA",
            "IMPSetIMEW",
            "SendIMEMessageExA",
            "SendIMEMessageExW",
            "WINNLS32EnableIME",
            "WINNLS32GetEnableStatus",
            "WINNLS32GetIMEHotKey",
            "IMP32GetIME",
            "IMP32QueryIME",
            "IMP32SetIME",
            "IME32SendIMEMessageEx",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == sym),
                "missing export {sym}"
            );
        }
        assert!(dll.ordinals.contains(&(1, "WINNLS32EnableIME")));
        assert!(dll.ordinals.contains(&(2, "WINNLS32GetEnableStatus")));
        assert!(dll.ordinals.contains(&(41, "IME32SendIMEMessageEx")));
    }

    #[test]
    fn enable_status_toggling_and_hotkey() {
        unsafe {
            let hwnd = 0x00AA_1001usize as HWND;
            assert_eq!(WINNLSGetEnableStatus(hwnd), FALSE);
            assert_eq!(WINNLS32GetEnableStatus(hwnd), FALSE);
            assert_eq!(WINNLSGetIMEHotkey(hwnd), 0);
            assert_eq!(WINNLS32GetIMEHotKey(hwnd), 0);

            // Enabling returns previous (FALSE); status becomes TRUE.
            assert_eq!(WINNLSEnableIME(hwnd, TRUE), FALSE);
            assert_eq!(WINNLSGetEnableStatus(hwnd), TRUE);

            // Disabling returns previous (TRUE); status becomes FALSE.
            assert_eq!(WINNLS32EnableIME(hwnd, FALSE), TRUE);
            assert_eq!(WINNLSGetEnableStatus(hwnd), FALSE);
        }
    }

    #[test]
    fn imp_profile_a_w_roundtrip_and_unaligned_access() {
        unsafe {
            let hwnd = 0x00BB_2002usize as HWND;
            assert_eq!(IMPGetIMEA(hwnd, std::ptr::null_mut()), FALSE);
            assert_eq!(IMPGetIMEW(hwnd, std::ptr::null_mut()), FALSE);
            assert_eq!(IMPQueryIMEA(std::ptr::null_mut()), FALSE);
            assert_eq!(IMPQueryIMEW(std::ptr::null_mut()), FALSE);
            assert_eq!(IMPSetIMEA(hwnd, std::ptr::null_mut()), FALSE);
            assert_eq!(IMPSetIMEW(hwnd, std::ptr::null_mut()), FALSE);

            // Set profile via wide API at an unaligned address.
            let mut raw_w = [0u8; std::mem::size_of::<IMEPROW>() + 4];
            let p_w = raw_w.as_mut_ptr().add(1) as *mut IMEPROW;
            let mut prof_w = IMEPROW {
                hWnd: hwnd,
                InstDate: DATETIME {
                    year: 2026,
                    month: 11,
                    day: 29,
                    hour: 12,
                    min: 0,
                    sec: 0,
                },
                wVersion: 0x0003_000A,
                szDescription: [0u16; 50],
                szName: [0u16; 80],
                szOptions: [0u16; 30],
            };
            write_wide_z(prof_w.szDescription.as_mut_ptr(), 50, "Test Legacy IME");
            write_wide_z(prof_w.szName.as_mut_ptr(), 80, "testime.ime");
            write_wide_z(prof_w.szOptions.as_mut_ptr(), 30, "opt=1");
            std::ptr::write_unaligned(p_w, prof_w);

            assert_eq!(IMPSetIMEW(hwnd, p_w), TRUE);

            // Read back via ANSI API at an unaligned address.
            let mut raw_a = [0u8; std::mem::size_of::<IMEPROA>() + 4];
            let p_a = raw_a.as_mut_ptr().add(3) as *mut IMEPROA;
            assert_eq!(IMPGetIMEA(hwnd, p_a), TRUE);
            let got_a = std::ptr::read_unaligned(p_a);
            assert_eq!(got_a.wVersion, 0x0003_000A);
            assert_eq!(read_ansi_len(got_a.szName.as_ptr(), 80), "testime.ime");
            assert_eq!(
                read_ansi_len(got_a.szDescription.as_ptr(), 50),
                "Test Legacy IME"
            );

            // Query matching and non-matching name.
            assert_eq!(IMPQueryIMEA(p_a), TRUE);
            let mut miss = got_a;
            write_ansi_z(miss.szName.as_mut_ptr(), 80, "other.ime");
            std::ptr::write_unaligned(p_a, miss);
            assert_eq!(IMPQueryIMEA(p_a), FALSE);

            // Clear profile via empty struct.
            let empty_a = IMEPROA {
                hWnd: std::ptr::null_mut(),
                InstDate: DATETIME::default(),
                wVersion: 0,
                szDescription: [0u8; 50],
                szName: [0u8; 80],
                szOptions: [0u8; 30],
            };
            std::ptr::write_unaligned(p_a, empty_a);
            assert_eq!(IMPSetIMEA(hwnd, p_a), TRUE);
            assert_eq!(IMPGetIMEW(hwnd, p_w), FALSE);
        }
    }

    #[test]
    fn send_ime_message_ex_commands() {
        unsafe {
            let hwnd = 0x00CC_3003usize as HWND;
            assert_eq!(SendIMEMessageExA(hwnd, 0), 0);

            use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock};
            let short = GlobalAlloc(0x42, 8);
            assert!(!short.is_null());
            assert_eq!(SendIMEMessageExW(hwnd, short as isize), 0);
            assert!(GlobalFree(short).is_null());

            let handle = GlobalAlloc(0x42, std::mem::size_of::<IMESTRUCT>());
            assert!(!handle.is_null());
            let invoke = |call: unsafe extern "win64" fn(HWND, isize) -> isize, fnc: u32, value: usize| {
                let ptr = GlobalLock(handle).cast::<IMESTRUCT>();
                assert!(!ptr.is_null());
                ptr.write_unaligned(IMESTRUCT { fnc, wParam: value, ..Default::default() });
                assert_eq!(GlobalUnlock(handle), FALSE);
                let ret = call(hwnd, handle as isize);
                let ptr = GlobalLock(handle).cast::<IMESTRUCT>();
                assert!(!ptr.is_null());
                let msg = ptr.read_unaligned();
                // A leaked lock in the message path would leave a nonzero count here.
                assert_eq!(GlobalUnlock(handle), FALSE);
                (ret, msg.wParam)
            };
            assert_eq!(invoke(SendIMEMessageExW, IME_GETVERSION, 0), (1, IME_VERSION_310));
            assert_eq!(invoke(SendIMEMessageExA, IME_SETOPEN, 1).0, 0);
            assert_eq!(invoke(IME32SendIMEMessageEx, IME_GETOPEN, 0), (1, 1));
            assert_eq!(invoke(SendIMEMessageExW, IME_SETCONVERSIONMODE, 0x19).0, 0);
            assert_eq!(invoke(SendIMEMessageExW, IME_GETCONVERSIONMODE, 0), (0x19, 0x19));
            assert_eq!(invoke(SendIMEMessageExA, 0xffff, 0x55), (0, 0x55));
            assert!(GlobalFree(handle).is_null());
        }
    }
}
