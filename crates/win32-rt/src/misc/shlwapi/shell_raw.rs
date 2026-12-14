//! Verified SHLWAPI ordinal-only WinHelp forwarders (`#395` `MLWinHelpA`,
//! `#397` `MLWinHelpW`).
//!
//! Primary sources:
//! - Microsoft Learn `MLWinHelp` (`Deprecated Shell APIs` / `Shlwapi.dll`):
//!   `BOOL MLWinHelp(HWND hWndMain, LPCTSTR lpszHelp, UINT uCommand, DWORD_PTR dwData)`.
//! - Geoff Chappell `SHLWAPI` ordinal tables: `#395` (`MLWinHelpA`) and `#397`
//!   (`MLWinHelpW`), ordinal-only exports introduced in SHLWAPI 5.0 and
//!   forwarded directly to `USER32.WinHelpA` / `USER32.WinHelpW` in SHLWAPI
//!   6.0+ (Windows Vista and later).
//! - Wine 12.0-rc2 `dlls/shlwapi/shlwapi.spec` (`395 stub -noname MLWinHelpA`,
//!   `397 stub -noname MLWinHelpW`) and `dlls/user32/winhelp.c` via
//!   `crate::user32::misc::{WinHelpA, WinHelpW}`.
//!
//! Delegates strictly to the in-process `MS_WINHELP` `WM_COPYDATA` viewer
//! transport without launching external host processes.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::types::{BOOL, HWND, LPCSTR, LPCWSTR};
use crate::user32::misc;

/// `SHLWAPI` ordinal `#395` (`MLWinHelpA`, ordinal-only).
///
/// Mirrors Windows Vista+ SHLWAPI forwarding directly to `USER32.WinHelpA`.
pub(super) unsafe extern "win64" fn MLWinHelpA(
    hwnd: HWND,
    file: LPCSTR,
    command: u32,
    data: usize,
) -> BOOL {
    misc::WinHelpA(hwnd, file, command, data)
}

/// `SHLWAPI` ordinal `#397` (`MLWinHelpW`, ordinal-only).
///
/// Mirrors Windows Vista+ SHLWAPI forwarding directly to `USER32.WinHelpW`.
pub(super) unsafe extern "win64" fn MLWinHelpW(
    hwnd: HWND,
    file: LPCWSTR,
    command: u32,
    data: usize,
) -> BOOL {
    misc::WinHelpW(hwnd, file, command, data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{err, FALSE, TRUE};
    use crate::user32::{class, defproc, window, ws, LPARAM, LRESULT, WPARAM};
    use std::ptr::{null, null_mut};
    use std::sync::Mutex;

    const WM_COPYDATA: u32 = 0x004a;
    const HELP_CONTEXT: u32 = 1;
    const HELP_QUIT: u32 = 2;
    const HELP_KEY: u32 = 0x0101;
    const HELP_MULTIKEY: u32 = 0x0201;
    const WINHELP_TAG: usize = 0x0a1d_e505;

    #[repr(C)]
    struct CopyData {
        tag: usize,
        size: u32,
        _padding: u32,
        bytes: *const u8,
    }

    struct Captured {
        sender: usize,
        packets: Vec<Vec<u8>>,
    }

    static CAPTURED: Mutex<Captured> = Mutex::new(Captured {
        sender: 0,
        packets: Vec::new(),
    });

    unsafe extern "win64" fn viewer_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_COPYDATA {
            let cd = (lparam as *const CopyData).read_unaligned();
            if cd.tag != WINHELP_TAG || cd.bytes.is_null() || cd.size < 16 {
                return 0;
            }
            let slice = std::slice::from_raw_parts(cd.bytes, cd.size as usize);
            let mut state = CAPTURED.lock().unwrap_or_else(|e| e.into_inner());
            state.sender = wparam;
            state.packets.push(slice.to_vec());
            return 1;
        }
        defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn read_u16_le(buf: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([buf[off], buf[off + 1]])
    }

    fn read_u32_le(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    #[test]
    fn ml_winhelp_ordinals_stay_ordinal_only() {
        assert_eq!(
            crate::lookup_ordinal("shlwapi.dll", 395),
            Some(MLWinHelpA as *const ())
        );
        assert_eq!(
            crate::lookup_ordinal("shlwapi.dll", 397),
            Some(MLWinHelpW as *const ())
        );
        assert!(crate::lookup("shlwapi.dll", "MLWinHelpA").is_none());
        assert!(crate::lookup("shlwapi.dll", "MLWinHelpW").is_none());
    }

    #[test]
    fn ml_winhelp_delivers_checked_unaligned_packets_to_in_process_viewer() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        {
            let mut state = CAPTURED.lock().unwrap_or_else(|e| e.into_inner());
            state.sender = 0;
            state.packets.clear();
        }
        unsafe {
            // Without an active MS_WINHELP viewer, HELP_QUIT succeeds and other commands fail.
            assert_eq!(MLWinHelpA(null_mut(), null(), HELP_QUIT, 0), TRUE);
            assert_eq!(MLWinHelpW(null_mut(), null(), HELP_QUIT, 0), TRUE);
            assert_eq!(
                MLWinHelpA(null_mut(), b"a.hlp\0".as_ptr(), HELP_CONTEXT, 7),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            let wide_file = crate::strings::to_wide_z("a.hlp");
            assert_eq!(
                MLWinHelpW(null_mut(), wide_file.as_ptr(), HELP_CONTEXT, 7),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);

            // Register a local MS_WINHELP viewer window.
            let cls_name = crate::strings::to_wide_z("MS_WINHELP");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: crate::user32::register_typed_host_wndproc(viewer_proc),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls_name.as_ptr() as usize,
            };
            let _ = class::RegisterClassW(&wc);
            let viewer = window::CreateWindowExW(
                0,
                cls_name.as_ptr(),
                null(),
                ws::POPUP,
                0,
                0,
                120,
                80,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!viewer.is_null());

            // 1. ANSI HELP_KEY packet.
            assert_eq!(
                MLWinHelpA(
                    viewer,
                    b"a.hlp\0".as_ptr(),
                    HELP_KEY,
                    b"topic\0".as_ptr() as usize,
                ),
                TRUE
            );

            // 2. Wide HELP_KEY with odd-aligned UTF-16 file path and keyword.
            let mut raw_file = [0xaau8; 1 + 6 * 2 + 1];
            for (i, unit) in crate::strings::to_wide_z("b.hlp").into_iter().enumerate() {
                raw_file[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&unit.to_le_bytes());
            }
            let mut raw_key = [0xbbu8; 1 + 5 * 2 + 1];
            for (i, unit) in crate::strings::to_wide_z("keyw").into_iter().enumerate() {
                raw_key[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&unit.to_le_bytes());
            }
            assert_eq!(
                MLWinHelpW(
                    viewer,
                    raw_file.as_ptr().add(1).cast(),
                    HELP_KEY,
                    raw_key.as_ptr().add(1) as usize,
                ),
                TRUE
            );

            // 3. Wide HELP_MULTIKEY with an odd-aligned MULTIKEYHELPW payload.
            let mut raw_mk = [0xccu8; 1 + 14 + 1];
            raw_mk[1..5].copy_from_slice(&14u32.to_le_bytes());
            raw_mk[5..7].copy_from_slice(&(b'K' as u16).to_le_bytes());
            for (i, unit) in crate::strings::to_wide_z("abc").into_iter().enumerate() {
                raw_mk[7 + i * 2..7 + i * 2 + 2].copy_from_slice(&unit.to_le_bytes());
            }
            assert_eq!(
                MLWinHelpW(
                    viewer,
                    raw_file.as_ptr().add(1).cast(),
                    HELP_MULTIKEY,
                    raw_mk.as_ptr().add(1) as usize,
                ),
                TRUE
            );

            // 4. Invalid command and malformed MULTIKEYHELPW must fail cleanly.
            assert_eq!(MLWinHelpA(viewer, b"a.hlp\0".as_ptr(), 0x9999, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut bad_mk = [0u8; 8];
            bad_mk[..4].copy_from_slice(&4u32.to_le_bytes());
            assert_eq!(
                MLWinHelpW(
                    viewer,
                    raw_file.as_ptr().add(1).cast(),
                    HELP_MULTIKEY,
                    bad_mk.as_ptr() as usize,
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // 5. HELP_QUIT forwards to the active viewer.
            assert_eq!(MLWinHelpW(viewer, null(), HELP_QUIT, 0), TRUE);

            assert_eq!(window::DestroyWindow(viewer), TRUE);
            let _ = class::UnregisterClassW(cls_name.as_ptr(), null_mut());

            let state = CAPTURED.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(state.sender, viewer as usize);
            assert_eq!(state.packets.len(), 4);

            // Packet 0: ANSI HELP_KEY ("a.hlp", "topic").
            let p0 = &state.packets[0];
            assert_eq!(read_u16_le(p0, 0) as usize, p0.len());
            assert_eq!(read_u16_le(p0, 2), HELP_KEY as u16);
            assert_eq!(read_u16_le(p0, 12), 16);
            assert_eq!(read_u16_le(p0, 14), 22);
            assert_eq!(&p0[16..22], b"a.hlp\0");
            assert_eq!(&p0[22..], b"topic\0");

            // Packet 1: Wide HELP_KEY ("b.hlp", "keyw").
            let p1 = &state.packets[1];
            assert_eq!(read_u16_le(p1, 2), HELP_KEY as u16);
            assert_eq!(&p1[16..22], b"b.hlp\0");
            assert_eq!(&p1[22..], b"keyw\0");

            // Packet 2: Wide HELP_MULTIKEY converted to ANSI MULTIKEYHELPA.
            let p2 = &state.packets[2];
            assert_eq!(read_u16_le(p2, 2), HELP_MULTIKEY as u16);
            assert_eq!(&p2[16..22], b"b.hlp\0");
            assert_eq!(read_u32_le(p2, 22), 9);
            assert_eq!(p2[26], b'K');
            assert_eq!(&p2[27..], b"abc\0");

            // Packet 3: HELP_QUIT with no file or extra payload.
            let p3 = &state.packets[3];
            assert_eq!(p3.len(), 16);
            assert_eq!(read_u16_le(p3, 2), HELP_QUIT as u16);
            assert_eq!(read_u16_le(p3, 12), 0);
            assert_eq!(read_u16_le(p3, 14), 0);
        }
    }
}
