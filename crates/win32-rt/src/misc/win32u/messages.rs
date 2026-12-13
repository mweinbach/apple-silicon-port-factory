//! Native NtUserMessageCall selectors from Wine 12.0-rc2 include/ntuser.h,
//! dlls/win32u/message.c and dlls/win32u/tests/win32u.c.
//! Copyright 2001 Alexandre Julliard, 2008 Maarten Lankhorst.
//! Wine-derived portions are LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::*;
use crate::user32::defproc;

const DEF_WINDOW_PROC: u32 = 0x029e;
const SEND_MESSAGE: u32 = 0x02b1;
const SEND_MESSAGE_TIMEOUT: u32 = 0x02b3;
const SEND_NOTIFY_MESSAGE: u32 = 0x02b7;

unsafe fn timeout_params(info: *mut c_void) -> bool {
    // UINT flags, UINT timeout, DWORD_PTR result. The last field is
    // write-only, so never read it as part of a Rust struct.
    gdi32::guest_buffer(info.cast::<u8>(), 8, false)
        && gdi32::guest_buffer(info.cast::<u8>().wrapping_add(8), 8, true)
        && crate::heap::size(info.cast()).is_none_or(|n| n >= 16)
}

pub unsafe extern "win64" fn NtUserMessageCall(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    info: *mut c_void,
    kind: u32,
    ansi: BOOL,
) -> LRESULT {
    match kind {
        DEF_WINDOW_PROC => {
            if ansi != FALSE {
                defproc::DefWindowProcA(hwnd, msg, wp, lp)
            } else {
                defproc::DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        SEND_MESSAGE if info.is_null() => {
            if ansi != FALSE {
                message::SendMessageA(hwnd, msg, wp, lp)
            } else {
                message::SendMessageW(hwnd, msg, wp, lp)
            }
        }
        SEND_MESSAGE_TIMEOUT => {
            if !timeout_params(info) {
                crate::teb::set_last_error(err::ERROR_NOACCESS);
                return 0;
            }
            let [flags, timeout] = info.cast::<[u32; 2]>().read_unaligned();
            let mut result = 0usize;
            let delivered = if ansi != FALSE {
                message::SendMessageTimeoutA(hwnd, msg, wp, lp, flags, timeout, &mut result)
            } else {
                message::SendMessageTimeoutW(hwnd, msg, wp, lp, flags, timeout, &mut result)
            };
            // Re-entry may have replaced or released the caller's memory.
            // USER32 returns success and writes the message result. NT
            // reverses these two outputs, preserving the full LRESULT.
            if !timeout_params(info) {
                crate::teb::set_last_error(err::ERROR_NOACCESS);
                return 0;
            }
            info.cast::<usize>()
                .add(1)
                .write_unaligned(delivered as usize);
            result as LRESULT
        }
        SEND_NOTIFY_MESSAGE => {
            let delivered = if ansi != FALSE {
                message::SendNotifyMessageA(hwnd, msg, wp, lp)
            } else {
                message::SendNotifyMessageW(hwnd, msg, wp, lp)
            };
            delivered as LRESULT
        }
        _ => {
            // In particular a non-null client parameter block for SendMessage
            // requests a client-side dispatch, not an immediate callback.
            log::warn!(
                "NtUserMessageCall: unsupported client dispatch mode {kind:#x}, message {msg:#x}"
            );
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            0
        }
    }
}
