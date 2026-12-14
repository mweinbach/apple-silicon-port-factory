//! Verified Win64 `NtUser*` IME show-status, keyboard layout, numpad,
//! mouse-in-pointer, cursor, and foreground activation syscalls
//! (`user_more::ime_input`).
//!
//! # Primary sources
//! - System Informer (`phnt/include/ntuser.h`, MIT/CC0) for live-verified
//!   Win10/Win11 x64 signatures (`NtUserGetIMEShowStatus`,
//!   `NtUserBroadcastImeShowStatusChange`, `NtUserCheckImeShowStatusInThread`,
//!   `NtUserNlsKbdSendIMENotification`, `NtUserSetThreadLayoutHandles`,
//!   `NtUserForceEnableNumpadTranslation`, `NtUserAutoPromoteMouseInPointer`,
//!   `NtUserPromoteMouseInPointer`, `NtUserShowSystemCursor`,
//!   `NtUserHideCursorNoCapture`, `NtUserLockCursor`, `NtUserLinkDpiCursor`,
//!   `NtUserAllowForegroundActivation`).
//! - ReactOS (`win32ss/user/ntuser/{ime,simplecall}.c`, GPL/LGPL) for
//!   `gfIMEShowStatus`, `IntBroadcastImeShowStatusChange`,
//!   `IntCheckImeShowStatusInThread`, `IntSendOpenStatusNotify`, and
//!   `NtUserSetThreadLayoutHandles`.
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_ntuser.c`, BSD) for x64
//!   arity cross-checks.

use crate::misc::imm32;
use crate::types::*;
use crate::user32::{cursor, e, guest, input, message, window, RECT};
use std::sync::atomic::{AtomicBool, Ordering};

const WM_IME_NOTIFY: u32 = 0x0282;
const IMN_CLOSESTATUSWINDOW: usize = 0x0001;
const IMN_OPENSTATUSWINDOW: usize = 0x0002;

static IME_SHOW_STATUS: AtomicBool = AtomicBool::new(true);

fn fail_bool(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

// ===========================================================================
// IME Show Status & NLS Keyboard IME Notification
// ===========================================================================

/// Retrieves the guest-local IME status-window visibility flag (`gfIMEShowStatus`).
pub unsafe extern "win64" fn NtUserGetIMEShowStatus() -> BOOL {
    IME_SHOW_STATUS.load(Ordering::Acquire) as BOOL
}

/// Updates the guest-local IME show-status flag and sends `WM_IME_NOTIFY`
/// (`IMN_OPENSTATUSWINDOW` / `IMN_CLOSESTATUSWINDOW`) to `hwnd_ime`.
pub unsafe extern "win64" fn NtUserBroadcastImeShowStatusChange(
    hwnd_ime: HWND,
    show: BOOL,
) -> BOOL {
    let h = hwnd_ime as usize;
    if h == window::DESKTOP_HWND {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    let Some(w) = window::get(h) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    let visible = show != FALSE;
    IME_SHOW_STATUS.store(visible, Ordering::Release);
    let destroying = {
        let mut d = w.data();
        if d.destroying {
            true
        } else {
            d.ime_show_notified = Some(visible);
            false
        }
    };
    if destroying {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    let wp = if visible {
        IMN_OPENSTATUSWINDOW
    } else {
        IMN_CLOSESTATUSWINDOW
    };
    let _ = message::send_message(h, WM_IME_NOTIFY, wp, 0);
    TRUE
}

/// Reconciles `hwnd_ime`'s last-notified IME status visibility against the
/// global `IME_SHOW_STATUS` flag, sending `WM_IME_NOTIFY` if out of sync.
pub unsafe extern "win64" fn NtUserCheckImeShowStatusInThread(hwnd_ime: HWND) -> BOOL {
    let h = hwnd_ime as usize;
    if h == window::DESKTOP_HWND {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    let Some(w) = window::get(h) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    let visible = IME_SHOW_STATUS.load(Ordering::Acquire);
    let need_notify = {
        let mut d = w.data();
        if d.destroying {
            return fail_bool(e::INVALID_WINDOW_HANDLE);
        }
        let changed = d.ime_show_notified != Some(visible);
        if changed {
            d.ime_show_notified = Some(visible);
        }
        changed
    };
    if need_notify {
        let wp = if visible {
            IMN_OPENSTATUSWINDOW
        } else {
            IMN_CLOSESTATUSWINDOW
        };
        let _ = message::send_message(h, WM_IME_NOTIFY, wp, 0);
    }
    TRUE
}

/// Propagates keyboard IME open and conversion state to the calling thread's
/// default input context (`imm32`).
pub unsafe extern "win64" fn NtUserNlsKbdSendIMENotification(
    ime_open: u32,
    ime_conversion: u32,
) -> BOOL {
    let himc = imm32::default_input_context();
    if himc == 0 {
        return fail_bool(err::ERROR_INVALID_HANDLE);
    }
    let mut cur_conv = 0u32;
    let mut cur_sent = 0u32;
    let _ = imm32::ImmGetConversionStatus(himc, &mut cur_conv, &mut cur_sent);
    let open_ok = imm32::ImmSetOpenStatus(himc, (ime_open != 0) as BOOL);
    let conv_ok = imm32::ImmSetConversionStatus(himc, ime_conversion, cur_sent);
    (open_ok != FALSE && conv_ok != FALSE) as BOOL
}

// ===========================================================================
// Keyboard Layout, Numpad Translation & Mouse-in-Pointer
// ===========================================================================

/// Updates the calling thread's active keyboard layout handle (`HKL`),
/// observable via `GetKeyboardLayout(0)`.
pub unsafe extern "win64" fn NtUserSetThreadLayoutHandles(
    keyboard_layout: usize,
    old_layout: usize,
) -> BOOL {
    input::set_thread_layout_handles(keyboard_layout, old_layout)
}

/// Enables or disables forced numeric-keypad translation on the calling thread,
/// returning the previous state (`0` or `1`). Consulted by `ToUnicode`.
pub unsafe extern "win64" fn NtUserForceEnableNumpadTranslation(force: BOOL) -> usize {
    input::force_enable_numpad_translation(force)
}

/// Toggles automatic mouse-to-pointer promotion for the calling thread,
/// observable via `IsMouseInPointerEnabled`.
pub unsafe extern "win64" fn NtUserAutoPromoteMouseInPointer(promote: u32) -> BOOL {
    input::auto_promote_mouse_in_pointer(promote)
}

/// Requests mouse-in-pointer promotion on the calling thread when
/// mouse-in-pointer is active (per System Informer, `promotion_param` is unused).
pub unsafe extern "win64" fn NtUserPromoteMouseInPointer(_promotion_param: u32) -> BOOL {
    input::promote_mouse_in_pointer()
}

// ===========================================================================
// Cursor Visibility, Clipping, DPI Cursor Linking & Foreground Unlock
// ===========================================================================

/// Increments (`show != 0`) or decrements (`show == 0`) the system cursor
/// display counter (`user32::cursor::ShowCursor`).
pub unsafe extern "win64" fn NtUserShowSystemCursor(show: u32) -> BOOL {
    let _ = cursor::ShowCursor((show != 0) as BOOL);
    TRUE
}

/// Hides the cursor without affecting mouse capture; succeeds (`1`) only when
/// no window currently holds mouse capture (`0` when capture is active).
pub unsafe extern "win64" fn NtUserHideCursorNoCapture() -> usize {
    cursor::hide_cursor_no_capture()
}

/// Confines the cursor to `*rect` or releases cursor confinement when `rect`
/// is null (`user32::cursor::ClipCursor` with unaligned guest read).
pub unsafe extern "win64" fn NtUserLockCursor(rect: *const RECT) -> BOOL {
    if rect.is_null() {
        return cursor::ClipCursor(std::ptr::null());
    }
    if !guest::valid(rect as usize, std::mem::size_of::<RECT>(), false) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let copied = rect.read_unaligned();
    cursor::ClipCursor(&copied)
}

/// Associates a DPI-specific cursor/icon handle with a base cursor handle for
/// a given DPI (`48..=960`).
pub unsafe extern "win64" fn NtUserLinkDpiCursor(
    base_cursor: usize,
    dpi_cursor: usize,
    dpi: u32,
) -> BOOL {
    cursor::link_dpi_cursor(base_cursor, dpi_cursor, dpi)
}

/// Clears the guest foreground activation lock (`LockSetForegroundWindow`),
/// allowing subsequent `SetForegroundWindow` calls within the guest session.
pub unsafe extern "win64" fn NtUserAllowForegroundActivation() -> BOOL {
    input::allow_foreground_activation()
}
