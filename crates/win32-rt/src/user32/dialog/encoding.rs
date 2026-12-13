//! ANSI built-in dialog dispatch, adapted from Wine 12.0-rc2
//! dlls/user32/winproc.c and defdlg.c. Copyright 1995 Martin von Loewis,
//! 1993, 1996 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const MAX_UNITS: usize = 16 * 1024 * 1024;
const WM_SETTINGCHANGE: u32 = 0x1a;
const WM_DEVMODECHANGE: u32 = 0x1b;
const WM_ASKCBFORMATNAME: u32 = 0x30c;

pub(super) unsafe fn default_ansi(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == wm::SETTEXT && lp != 0 {
        let Some(text) = guest::text(lp as *const u8, true, MAX_UNITS) else {
            set_error(e::NOACCESS);
            return 0;
        };
        let wide = crate::strings::to_wide_z(&text);
        return DefWindowProcW(hwnd, msg, wp, wide.as_ptr() as LPARAM);
    }
    defproc::DefWindowProcA(hwnd, msg, wp, lp)
}

/// Internally queued window messages carry owned wide text. Marshal only
/// at the receiving built-in ANSI dialog, outside every queue/window lock.
/// A directly called DefDlgProcA receives ANSI text and bypasses this path.
pub(in crate::user32) unsafe fn dispatch_ansi(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == wm::GETTEXTLENGTH {
        return DefDlgProcW(hwnd, msg, wp, lp);
    }
    dispatch_wide_to_ansi(hwnd, msg, wp, lp, |msg, wp, lp| DefDlgProcA(hwnd, msg, wp, lp))
}

/// Common W-to-A text conversion for ANSI dialogs and ordinary ANSI
/// window procedures. The caller is responsible for CREATESTRUCT and
/// MDICREATESTRUCT, which also contain non-string fields.
pub(in crate::user32) unsafe fn dispatch_wide_to_ansi(
    _hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    mut call: impl FnMut(u32, WPARAM, LPARAM) -> LRESULT,
) -> LRESULT {
    match msg {
        wm::SETTEXT | wm::EM_REPLACESEL | WM_SETTINGCHANGE | WM_DEVMODECHANGE
        | 0x145 /* CB_DIR */ | 0x18d /* LB_DIR */ | 0x196 /* LB_ADDFILE */ if lp != 0 => {
            let Some(units) = guest::wide_units(lp as *const u16, MAX_UNITS) else {
                set_error(e::NOACCESS);
                return 0;
            };
            let mut bytes = String::from_utf16_lossy(&units).into_bytes();
            bytes.push(0);
            call(msg, wp, bytes.as_mut_ptr() as LPARAM)
        }
        wm::GETTEXT | WM_ASKCBFORMATNAME if wp != 0 && lp != 0 => {
            if wp > MAX_UNITS || !guest::valid(lp as usize, wp * 2, true) {
                set_error(e::NOACCESS);
                return 0;
            }
            // In the runtime UTF-8 ACP, each UTF-16 unit can need up to
            // three bytes. Pass the expanded size to the ANSI procedure.
            let cap = (wp * 3).min(MAX_UNITS);
            let mut bytes = vec![0u8; cap];
            let n = call(msg, cap, bytes.as_mut_ptr() as LPARAM);
            let limit = if msg == wm::GETTEXT { n.max(0) as usize } else { cap };
            let len = bytes.iter().position(|&b| b == 0).unwrap_or(cap).min(limit);
            let text = String::from_utf8_lossy(&bytes[..len]);
            // Reentrant guest code could unmap the sender's buffer.
            if !guest::valid(lp as usize, wp * 2, true) {
                set_error(e::NOACCESS);
                return 0;
            }
            let dst = lp as *mut u16;
            let mut written = 0;
            for ch in text.chars() {
                if written + ch.len_utf16() >= wp { break; }
                for &unit in ch.encode_utf16(&mut [0; 2]).iter() {
                    dst.add(written).write_unaligned(unit);
                    written += 1;
                }
            }
            dst.add(written).write_unaligned(0);
            if msg == wm::GETTEXT { written as LRESULT } else { n }
        }
        _ => call(msg, wp, lp),
    }
}
