//! Independently verified Win64 `NtUser*` syscalls for the `ntuser_b` partition
//! (`NtUserHandleDelegatedInput` .. `NtUserZapActiveAndFocus`), replacing
//! `win32u.dll` Wine 12 `-syscall` stubs.
//!
//! # Primary sources
//! - System Informer (`phnt/include/ntuser.h`, MIT/CC0) for Win10/Win11
//!   `win32u.dll` direct syscall signatures, `NtUserCall*` promotions (`SFI_*`),
//!   `USERTHREADINFOCLASS`, `SV_*`, `RST_*`, `THREAD_QUEUE_MERGE_FLAGS`,
//!   `CTX_W32_CONNECT_STATE_*`, and live x64 validation remarks.
//! - ReactOS (`win32ss/include/ntuser.h`, `win32ss/user/ntuser/{scrollbar,menu,
//!   hook,ime,simplecall}.c`, GPL/LGPL) for Win32k syscall contracts
//!   (`NtUserSBGetParms`, `NtUserPaintMenuBar`, `NtUserSetMenuFlagRtoL`,
//!   `NtUserSetWindowsHookAW`, `NtUserSetImeOwnerWindow`, `NtUserRedrawFrame`,
//!   `NtUserRedrawFrameAndHook`, `NtUserRedrawTitle`, `NtUserSwitchToThisWindow`,
//!   `NtUserZapActiveAndFocus`, `NtUserRealInternalGetMessage`,
//!   `NtUserRealWaitMessageEx`, `NtUserYieldTask`).
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_ntuser.c`, BSD) for
//!   empirical x64 syscall arity and return-type cross-checks.
//! - Microsoft Learn Win32 SDK (`IsTopLevelWindow`, `InheritWindowMonitor`,
//!   `SetDialogControlDpiChangeBehavior`, `SetWindowRgn`,
//!   `SetWindowFeedbackSetting`, `InjectKeyboardInput`, `InjectMouseInput`,
//!   `InjectSyntheticPointerInput`, `DestroySyntheticPointerDevice`,
//!   `RegisterTouchWindow`, `UnregisterTouchWindow`, `ShutdownBlockReasonCreate`,
//!   `ShutdownBlockReasonDestroy`, `RegisterForTooltipDismissNotification`).
//! - Wine 12 (`dlls/user32/user32.spec`, LGPL-2.1-or-later) for Win32u
//!   forwarder names and private ordinal mappings.

use super::*;
use crate::user32::{controls, guest, ws};
use std::ptr::{null, null_mut};

const ERROR_ARITHMETIC_OVERFLOW: u32 = 534;
const ERROR_INVALID_MONITOR_HANDLE: u32 = 1461;

const SWP_NOREDRAW: u32 = 0x0008;

const RDW_INVALIDATE: u32 = 0x0001;
const RDW_ALLCHILDREN: u32 = 0x0080;
const RDW_UPDATENOW: u32 = 0x0100;
const RDW_FRAME: u32 = 0x0400;

const DC_NOSENDMSG: u32 = 0x2000;

const SV_SET: u32 = 0x0001;
const SV_ALL: u32 = 0x001f;

const RST_DONTATTACHQUEUE: u32 = 0x0001;
const THREAD_QUEUE_MERGE_DISABLE: u32 = 0x0001;

const SM_MOUSEPRESENT: i32 = 19;
const GA_ROOT: u32 = 2;

const MF_BYCOMMAND: u32 = 0x0000;
const SC_SIZE: u32 = 0xf000;
const SC_MINIMIZE: u32 = 0xf020;
const SC_MAXIMIZE: u32 = 0xf030;
const SC_RESTORE: u32 = 0xf120;
const UOI_NAME: i32 = 2;
const DESKTOP_READ_WRITE_OBJECTS: u32 = 0x0081;

const MWMO_INPUTAVAILABLE: u32 = 0x0004;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT_CODE: u32 = 258;

const MAX_INJECT_COUNT: u32 = 256;
const INPUT_STRIDE: usize = 40;
const KEYBDINPUT_SIZE: usize = 24;
const MOUSEINPUT_SIZE: usize = 32;
const MAX_PROP_CHARS: usize = 255;
const MAX_REASON_CHARS: usize = 32768;

const CTX_W32_CONNECT_STATE_CONSOLE: u32 = 0;

fn fail_bool(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

fn mul_div_round(value: i32, num: u32, den: u32) -> Option<i32> {
    if num == 0 || den == 0 {
        return None;
    }
    let prod = i64::from(value) * i64::from(num);
    let half = i64::from(den / 2);
    let rounded = if prod < 0 { prod - half } else { prod + half };
    i32::try_from(rounded / i64::from(den)).ok()
}

unsafe fn resolve_context_dpi(ctx: isize, mon_dpi: Option<u32>) -> Option<u32> {
    if u32_misc::IsValidDpiAwarenessContext(ctx) == FALSE {
        return None;
    }
    let awareness = u32_misc::GetAwarenessFromDpiAwarenessContext(ctx);
    match awareness {
        0 => Some(96),
        1 => {
            let d = u32_misc::GetDpiFromDpiAwarenessContext(ctx);
            Some(if d != 0 { d } else { window::dpi() })
        }
        2 => Some(mon_dpi.unwrap_or_else(window::dpi)),
        _ => None,
    }
}

unsafe fn resolve_transform_dpis(
    from_ctx: isize,
    to_ctx: isize,
    hmonitor: usize,
) -> Result<(u32, u32), u32> {
    let mon_dpi = if hmonitor != 0 {
        Some(monitor::dpi_for_monitor(hmonitor).ok_or(ERROR_INVALID_MONITOR_HANDLE)?)
    } else {
        None
    };
    let from = resolve_context_dpi(from_ctx, mon_dpi).ok_or(err::ERROR_INVALID_PARAMETER)?;
    let to = resolve_context_dpi(to_ctx, mon_dpi).ok_or(err::ERROR_INVALID_PARAMETER)?;
    Ok((from, to))
}

// ===========================================================================
// Group 1: Window Hierarchy, DPI & Coordinate Transforms
// ===========================================================================

/// Determines whether `hwnd` is a top-level window (non-desktop, non-child,
/// non-message-only). Matches PHNT `NtUserIsTopLevelWindow` and Microsoft Learn
/// `IsTopLevelWindow`.
pub unsafe extern "win64" fn NtUserIsTopLevelWindow(hwnd: HWND) -> BOOL {
    let h = hwnd as usize;
    if h == window::DESKTOP_HWND {
        return FALSE;
    }
    let Some(w) = window::get(h) else {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    let d = w.data();
    (!d.message_only && d.parent == 0 && (d.style & ws::CHILD == 0)) as BOOL
}

/// Reports whether non-client DPI scaling is active for `hwnd`, sharing
/// `user32!#2703` (`WinData::nc_dpi_scaling`) (`phnt/include/ntuser.h`, Wine
/// `user32.spec` #2703).
pub unsafe extern "win64" fn NtUserIsNonClientDpiScalingEnabled(hwnd: HWND) -> BOOL {
    input::is_non_client_dpi_scaling_enabled(hwnd)
}

/// Reports whether DPI changes are broadcast to child windows of `hwnd`,
/// sharing `user32!#2706` (`phnt/include/ntuser.h`, Wine `user32.spec` #2706).
pub unsafe extern "win64" fn NtUserIsWindowBroadcastingDpiToChildren(hwnd: HWND) -> BOOL {
    input::is_window_broadcasting_dpi_to_children(hwnd)
}

/// Reports whether `WM_DPICHANGED` opt-in is enabled on an
/// `UNAWARE_GDISCALED` window, sharing `user32!#2710` (`phnt/include/ntuser.h`,
/// Wine `user32.spec` #2710).
pub unsafe extern "win64" fn NtUserIsWindowGDIScaledDpiMessageEnabled(hwnd: HWND) -> BOOL {
    input::is_window_gdi_scaled_dpi_message_enabled(hwnd)
}

/// Converts a logical point to physical DPI coordinates for `hwnd`, sharing
/// `user32!#2715` (`phnt/include/ntuser.h`, Wine `user32.spec` #2715).
pub unsafe extern "win64" fn NtUserLogicalToPhysicalDpiPointForWindow(
    hwnd: HWND,
    point: *mut POINT,
) -> BOOL {
    window::logical_to_physical_dpi_point_for_window(hwnd, point)
}

/// Converts a physical point to logical DPI coordinates for `hwnd`, sharing
/// `user32!#2716` (`phnt/include/ntuser.h`, Wine `user32.spec` #2716).
pub unsafe extern "win64" fn NtUserPhysicalToLogicalDpiPointForWindow(
    hwnd: HWND,
    point: *mut POINT,
) -> BOOL {
    window::physical_to_logical_dpi_point_for_window(hwnd, point)
}

/// Scales a `POINT` between two pointer-sized `DPI_AWARENESS_CONTEXT` handles
/// using optional `hmonitor` DPI (`phnt/include/ntuser.h` `NtUserTransformPoint`).
pub unsafe extern "win64" fn NtUserTransformPoint(
    point: *mut POINT,
    from_ctx: isize,
    to_ctx: isize,
    hmonitor: usize,
) -> BOOL {
    if point.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(point as usize, std::mem::size_of::<POINT>(), false)
        || !guest::valid(point as usize, std::mem::size_of::<POINT>(), true)
    {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let (from_dpi, to_dpi) = match resolve_transform_dpis(from_ctx, to_ctx, hmonitor) {
        Ok(pair) => pair,
        Err(code) => return fail_bool(code),
    };
    let pt = point.read_unaligned();
    if from_dpi == to_dpi {
        return TRUE;
    }
    let (Some(x), Some(y)) = (
        mul_div_round(pt.x, to_dpi, from_dpi),
        mul_div_round(pt.y, to_dpi, from_dpi),
    ) else {
        return fail_bool(ERROR_ARITHMETIC_OVERFLOW);
    };
    point.write_unaligned(POINT { x, y });
    TRUE
}

/// Scales a `RECT` between two pointer-sized `DPI_AWARENESS_CONTEXT` handles
/// using optional `hmonitor` DPI (`phnt/include/ntuser.h` `NtUserTransformRect`).
pub unsafe extern "win64" fn NtUserTransformRect(
    rect: *mut RECT,
    from_ctx: isize,
    to_ctx: isize,
    hmonitor: usize,
) -> BOOL {
    if rect.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(rect as usize, std::mem::size_of::<RECT>(), false)
        || !guest::valid(rect as usize, std::mem::size_of::<RECT>(), true)
    {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let (from_dpi, to_dpi) = match resolve_transform_dpis(from_ctx, to_ctx, hmonitor) {
        Ok(pair) => pair,
        Err(code) => return fail_bool(code),
    };
    let r = rect.read_unaligned();
    if from_dpi == to_dpi {
        return TRUE;
    }
    let (Some(left), Some(top), Some(right), Some(bottom)) = (
        mul_div_round(r.left, to_dpi, from_dpi),
        mul_div_round(r.top, to_dpi, from_dpi),
        mul_div_round(r.right, to_dpi, from_dpi),
        mul_div_round(r.bottom, to_dpi, from_dpi),
    ) else {
        return fail_bool(ERROR_ARITHMETIC_OVERFLOW);
    };
    rect.write_unaligned(RECT {
        left,
        top,
        right,
        bottom,
    });
    TRUE
}

/// Associates `hwnd` with the monitor of `hwnd_inherit` (or resets to owner/
/// geometric resolution when `hwnd_inherit` is null), backed by `WinData` and
/// observed by `MonitorFromWindow` (`phnt/include/ntuser.h`, Microsoft Learn
/// `InheritWindowMonitor`).
pub unsafe extern "win64" fn NtUserInheritWindowMonitor(hwnd: HWND, hwnd_inherit: HWND) -> BOOL {
    monitor::inherit_window_monitor(hwnd, hwnd_inherit)
}

// ===========================================================================
// Group 2: Window State, Redraw, Region, Activation, Properties & Suppression
// ===========================================================================

/// Sets a window clipping region with full 32-bit flag validation. Supports the
/// standard redraw bit (`flags == 0` or `flags == 1`) with full `HRGN`
/// ownership transfer; rejects extended bits (`flags & !1 != 0`) with
/// `ERROR_NOT_SUPPORTED` (`phnt/include/ntuser.h` `NtUserSetWindowRgnEx`).
pub unsafe extern "win64" fn NtUserSetWindowRgnEx(hwnd: HWND, hrgn: usize, flags: u32) -> BOOL {
    if (flags & !1) != 0 {
        return fail_bool(err::ERROR_NOT_SUPPORTED);
    }
    window::SetWindowRgn(hwnd, hrgn, (flags & 1 != 0) as BOOL)
}

/// Recalculates and invalidates the non-client frame of `hwnd`
/// (`phnt/include/ntuser.h` `SFI_REDRAWFRAME`, ReactOS `simplecall.c`).
pub unsafe extern "win64" fn NtUserRedrawFrame(hwnd: HWND) -> BOOL {
    if !window::exists(hwnd as usize) {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    window::SetWindowPos(
        hwnd,
        null_mut(),
        0,
        0,
        0,
        0,
        window::SWP_NOSIZE
            | window::SWP_NOMOVE
            | window::SWP_NOZORDER
            | window::SWP_NOACTIVATE
            | window::SWP_FRAMECHANGED,
    )
}

/// Recalculates and invalidates the non-client frame of `hwnd`
/// (`phnt/include/ntuser.h` `SFI_REDRAWFRAMEANDHOOK`, ReactOS `simplecall.c`).
pub unsafe extern "win64" fn NtUserRedrawFrameAndHook(hwnd: HWND) -> BOOL {
    NtUserRedrawFrame(hwnd)
}

/// Invalidates the window title bar/frame, honoring `DC_NOSENDMSG`
/// (`phnt/include/ntuser.h` `SFI_REDRAWTITLE`).
pub unsafe extern "win64" fn NtUserRedrawTitle(hwnd: HWND, flags: u32) -> BOOL {
    let h = hwnd as usize;
    if !window::exists(h) {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    window::invalidate_frame(h);
    if (flags & DC_NOSENDMSG) == 0 {
        let _ = window::RedrawWindow(hwnd, null(), 0, RDW_FRAME | RDW_INVALIDATE);
    }
    TRUE
}

/// Triggers `WM_NCCALCSIZE` to recompute `hwnd`'s client rectangle without
/// redrawing (`phnt/include/ntuser.h` `SFI_UPDATECLIENTRECT`).
pub unsafe extern "win64" fn NtUserUpdateClientRect(hwnd: HWND) -> BOOL {
    if !window::exists(hwnd as usize) {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    window::SetWindowPos(
        hwnd,
        null_mut(),
        0,
        0,
        0,
        0,
        window::SWP_NOSIZE
            | window::SWP_NOMOVE
            | window::SWP_NOZORDER
            | window::SWP_NOACTIVATE
            | window::SWP_FRAMECHANGED
            | SWP_NOREDRAW,
    )
}

/// Synchronously repaints `hwnd` (or desktop when null) and its children for
/// optional `hrgn` (`phnt/include/ntuser.h` `SFI_UPDATEWINDOWS`).
pub unsafe extern "win64" fn NtUserUpdateWindows(hwnd: HWND, hrgn: usize) -> BOOL {
    let h = hwnd as usize;
    if h != 0 && h != window::DESKTOP_HWND && !window::exists(h) {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    window::RedrawWindow(hwnd, null(), hrgn, RDW_UPDATENOW | RDW_ALLCHILDREN)
}

/// Brings `hwnd` to the foreground, branching on `alt_tab`: when `alt_tab == 0`
/// demotes a non-topmost active window to `HWND_BOTTOM` before activating; when
/// `alt_tab != 0` brings `hwnd` forward and restores if minimized
/// (`phnt/include/ntuser.h` `NtUserSwitchToThisWindow`, ReactOS `simplecall.c`).
pub unsafe extern "win64" fn NtUserSwitchToThisWindow(hwnd: HWND, alt_tab: BOOL) -> BOOL {
    let h = hwnd as usize;
    if !window::exists(h) {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    if alt_tab == FALSE {
        let fg = input::GetForegroundWindow();
        if !fg.is_null() && fg != hwnd {
            let demote = window::get(fg as usize).is_some_and(|w| !w.data().topmost);
            if demote {
                window::SetWindowPos(
                    fg,
                    window::HWND_BOTTOM as HWND,
                    0,
                    0,
                    0,
                    0,
                    window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOACTIVATE,
                );
            }
        }
        let _ = input::SetActiveWindow(hwnd);
        let _ = input::SetForegroundWindow(hwnd);
    } else {
        let _ = input::SetForegroundWindow(hwnd);
        let _ = window::BringWindowToTop(hwnd);
        if window::IsIconic(hwnd) != FALSE {
            let _ = window::ShowWindow(hwnd, window::SW_RESTORE);
        }
    }
    TRUE
}

/// Directly updates the `WS_VISIBLE` and visibility flags on `hwnd` per `SV_*`
/// (`phnt/include/ntuser.h` `NtUserSetVisible` / `SFI_SETVISIBLE`).
pub unsafe extern "win64" fn NtUserSetVisible(hwnd: HWND, flags: u32) -> BOOL {
    if (flags & !SV_ALL) != 0 {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    let Some(w) = window::get(hwnd as usize) else {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    let visible = (flags & SV_SET) != 0;
    let mut d = w.data();
    d.visible = visible;
    if visible {
        d.style |= ws::VISIBLE;
    } else {
        d.style &= !ws::VISIBLE;
    }
    d.style_dirty = true;
    TRUE
}

/// Marks a `WS_CHILD` window so guest `WM_MOUSEACTIVATE` returns
/// `MA_NOACTIVATE` without altering `GWL_EXSTYLE`, sharing `user32!#2005`
/// (`phnt/include/ntuser.h` `NtUserSetChildWindowNoActivate`, Wine
/// `user32.spec` #2005).
pub unsafe extern "win64" fn NtUserSetChildWindowNoActivate(hwnd: HWND) -> BOOL {
    window::set_child_window_no_activate(hwnd)
}

/// Sets a named window property from a guest `UNICODE_STRING`, sharing
/// `user32`'s property table with `GetPropW` / `NtUserGetProp`
/// (`phnt/include/ntuser.h` `NtUserSetProp2`).
pub unsafe extern "win64" fn NtUserSetProp2(
    hwnd: HWND,
    prop_name: *const UnicodeString,
    data: HANDLE,
) -> BOOL {
    if !window::exists(hwnd as usize) {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    if prop_name.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(prop_name as usize, std::mem::size_of::<UnicodeString>(), false) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let us = prop_name.read_unaligned();
    let byte_len = us.length as usize;
    if byte_len == 0
        || (byte_len & 1) != 0
        || us.length > us.maximum_length
        || byte_len / 2 > MAX_PROP_CHARS
        || us.buffer.is_null()
    {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(us.buffer as usize, byte_len, false) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let count = byte_len / 2;
    let mut wide = Vec::with_capacity(count + 1);
    for i in 0..count {
        let ch = us.buffer.add(i).read_unaligned();
        if ch == 0 {
            break;
        }
        wide.push(ch);
    }
    if wide.is_empty() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    wide.push(0);
    window::SetPropW(hwnd, wide.as_ptr(), data as usize)
}

/// Enables or disables `WM_DISPLAYCHANGE` delivery suppression on `hwnd`
/// (`phnt/include/ntuser.h`, Wine `user32.spec` #2684).
pub unsafe extern "win64" fn NtUserSuppressWindowDisplayChange(hwnd: HWND, suppress: i32) -> BOOL {
    window::suppress_display_change(hwnd, suppress)
}

/// Queries whether `WM_DISPLAYCHANGE` delivery suppression is enabled on `hwnd`
/// (`phnt/include/ntuser.h`, Wine `user32.spec` #2685).
pub unsafe extern "win64" fn NtUserIsWindowDisplayChangeSuppressed(hwnd: HWND) -> BOOL {
    window::is_display_change_suppressed(hwnd)
}

// ===========================================================================
// Group 3: Scrollbar, Menu, Ghost & IME Syscalls
// ===========================================================================

/// Queries scrollbar parameters for `hwnd`/`bar` per ReactOS `scrollbar.c`
/// `NtUserSBGetParms`: populates `SBDATA` for `SB_HORZ`/`SB_VERT`, consumes
/// `SBDATA` for `SB_CTL`, or routes `SBM_GETSCROLLINFO` when `sb_data` is null.
pub unsafe extern "win64" fn NtUserSBGetParms(
    hwnd: HWND,
    bar: i32,
    sb_data: *mut u8,
    scroll_info: *mut u8,
) -> BOOL {
    controls::sb_get_parms(hwnd, bar, sb_data, scroll_info)
}

/// Paints the window menu bar of `hwnd` into `hdc` and returns its height in
/// pixels (`phnt/include/ntuser.h`, ReactOS `menu.c` `NtUserPaintMenuBar`,
/// Dr. Memory).
pub unsafe extern "win64" fn NtUserPaintMenuBar(
    hwnd: HWND,
    hdc: usize,
    left: i32,
    right: i32,
    top: i32,
    _flags: i32,
) -> u32 {
    let Some(w) = window::get(hwnd as usize) else {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    };
    if hdc == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    let menu = u32_misc::GetMenu(hwnd);
    if menu == 0 {
        return 0;
    }
    let outer = w.data().rect;
    let width = outer.right.saturating_sub(outer.left);
    let mut rect = RECT {
        left,
        top,
        right: width.saturating_sub(right),
        bottom: 0,
    };
    if rect.right <= rect.left {
        return 0;
    }
    u32_misc::DrawMenuBarTemp(hwnd, hdc, &mut rect, menu, 0)
}

/// Ensures the default system menu is initialized for `hwnd`
/// (`phnt/include/ntuser.h` `SFI_SETSYSMENU`).
pub unsafe extern "win64" fn NtUserSetSysMenu(hwnd: HWND) -> BOOL {
    if !window::exists(hwnd as usize) {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    (u32_misc::GetSystemMenu(hwnd, FALSE) != 0) as BOOL
}

/// Initializes a dialog-style system menu on `hwnd`, removing resize/minimize/
/// maximize/restore commands (`phnt/include/ntuser.h` `SFI_SETDIALOGSYSTEMMENU`).
pub unsafe extern "win64" fn NtUserSetDialogSystemMenu(hwnd: HWND) -> BOOL {
    if !window::exists(hwnd as usize) {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    let menu = u32_misc::GetSystemMenu(hwnd, FALSE);
    if menu == 0 {
        return FALSE;
    }
    for cmd in [SC_SIZE, SC_MINIMIZE, SC_MAXIMIZE, SC_RESTORE] {
        let _ = u32_misc::DeleteMenu(menu, cmd, MF_BYCOMMAND);
    }
    TRUE
}

/// Marks `hmenu` right-to-left (`MNF_RTOL`) in `user32::misc::menu`, observed
/// by menu bar layout/painting and cleaned up on `DestroyMenu`
/// (`phnt/include/ntuser.h`, ReactOS `menu.c` `NtUserSetMenuFlagRtoL`).
pub unsafe extern "win64" fn NtUserSetMenuFlagRtoL(hmenu: usize) -> BOOL {
    u32_misc::set_menu_flag_rtl(hmenu)
}

/// Associates a ghost window with a hung window in shared `user32::window`
/// state (`phnt/include/ntuser.h` `SFI_REGISTERGHOSTWINDOW`).
pub unsafe extern "win64" fn NtUserRegisterGhostWindow(ghost: HWND, hung: HWND) -> BOOL {
    window::register_ghost_window(ghost, hung)
}

/// Returns the hung window associated with ghost window `hwnd`, or null if
/// none (`phnt/include/ntuser.h` `NtUserHungWindowFromGhostWindow`).
pub unsafe extern "win64" fn NtUserHungWindowFromGhostWindow(hwnd: HWND) -> HWND {
    window::hung_window_from_ghost(hwnd)
}

/// Sets or clears the owner top-level window of an IME window (`ime_hwnd`),
/// rejecting non-IME targets and IME owner cycles (`phnt/include/ntuser.h`,
/// ReactOS `ime.c` `NtUserSetImeOwnerWindow`, Dr. Memory).
pub unsafe extern "win64" fn NtUserSetImeOwnerWindow(ime_hwnd: HWND, focus_hwnd: HWND) -> BOOL {
    let Some(ime_w) = window::get(ime_hwnd as usize) else {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if !super::imm463::require_imm() {
        return FALSE;
    }
    let is_ime = ime_w.class.name.eq_ignore_ascii_case("IME")
        || ime_hwnd == crate::misc::imm32::ImmGetDefaultIMEWnd(null_mut());
    if !is_ime {
        return FALSE;
    }
    if focus_hwnd.is_null() {
        ime_w.data().owner = 0;
        return TRUE;
    }
    let Some(focus_w) = window::get(focus_hwnd as usize) else {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if focus_w.class.name.eq_ignore_ascii_case("IME") {
        return FALSE;
    }
    let root = window::GetAncestor(focus_hwnd, GA_ROOT);
    let mut target = if root.is_null() {
        focus_hwnd as usize
    } else {
        root as usize
    };
    let mut cur = target;
    for _ in 0..64 {
        let Some(node) = window::get(cur) else {
            break;
        };
        if node.class.name.eq_ignore_ascii_case("IME") || cur == ime_hwnd as usize {
            target = 0;
            break;
        }
        let next = node.data().owner;
        if next == 0 {
            break;
        }
        cur = next;
    }
    ime_w.data().owner = target;
    TRUE
}

// ===========================================================================
// Group 4: Input Injection, Pointer, Touch, Mouse & Hooks
// ===========================================================================

/// Injects an array of Win64 `KEYBDINPUT` records (24 bytes each) into the
/// guest desktop input stream (`phnt/include/ntuser.h`, Dr. Memory, Microsoft
/// Learn `InjectKeyboardInput`).
pub unsafe extern "win64" fn NtUserInjectKeyboardInput(inputs: *const u8, count: u32) -> BOOL {
    if count == 0 || count > MAX_INJECT_COUNT || inputs.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    let bytes = count as usize * KEYBDINPUT_SIZE;
    if !guest::valid(inputs as usize, bytes, false) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let mut packed = vec![0u8; count as usize * INPUT_STRIDE];
    for i in 0..count as usize {
        let dst = packed.as_mut_ptr().add(i * INPUT_STRIDE);
        let src = inputs.add(i * KEYBDINPUT_SIZE);
        dst.cast::<u32>().write_unaligned(1); // INPUT_KEYBOARD
        std::ptr::copy_nonoverlapping(src, dst.add(8), KEYBDINPUT_SIZE);
    }
    let sent = u32_misc::SendInput(count, packed.as_ptr(), INPUT_STRIDE as i32);
    (sent == count) as BOOL
}

/// Injects an array of Win64 `MOUSEINPUT` records (32 bytes each) into the
/// guest desktop input stream (`phnt/include/ntuser.h`, Dr. Memory, Microsoft
/// Learn `InjectMouseInput`).
pub unsafe extern "win64" fn NtUserInjectMouseInput(inputs: *const u8, count: u32) -> BOOL {
    if count == 0 || count > MAX_INJECT_COUNT || inputs.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    let bytes = count as usize * MOUSEINPUT_SIZE;
    if !guest::valid(inputs as usize, bytes, false) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let mut packed = vec![0u8; count as usize * INPUT_STRIDE];
    for i in 0..count as usize {
        let dst = packed.as_mut_ptr().add(i * INPUT_STRIDE);
        let src = inputs.add(i * MOUSEINPUT_SIZE);
        dst.cast::<u32>().write_unaligned(0); // INPUT_MOUSE
        std::ptr::copy_nonoverlapping(src, dst.add(8), MOUSEINPUT_SIZE);
    }
    let sent = u32_misc::SendInput(count, packed.as_ptr(), INPUT_STRIDE as i32);
    (sent == count) as BOOL
}

/// Injects synthetic pointer frames into a device created by
/// `CreateSyntheticPointerDevice` (`phnt/include/ntuser.h`, Dr. Memory,
/// Microsoft Learn `InjectSyntheticPointerInput`).
pub unsafe extern "win64" fn NtUserInjectPointerInput(
    device: HANDLE,
    pointer_info: *const u8,
    count: u32,
) -> BOOL {
    input::InjectSyntheticPointerInput(device as usize, pointer_info, count)
}

/// Destroys a synthetic pointer injection device and reports whether the handle
/// was valid (`phnt/include/ntuser.h` `NtUserRemoveInjectionDevice`, Dr. Memory).
pub unsafe extern "win64" fn NtUserRemoveInjectionDevice(device: HANDLE) -> BOOL {
    let saved = crate::teb::last_error();
    crate::teb::set_last_error(0);
    input::DestroySyntheticPointerDevice(device as usize);
    if crate::teb::last_error() == err::ERROR_INVALID_HANDLE {
        return FALSE;
    }
    crate::teb::set_last_error(saved);
    TRUE
}

/// Registers (`enable != 0`) or unregisters (`enable == 0`) a window for
/// `WM_TOUCH` delivery (`phnt/include/ntuser.h`
/// `NtUserModifyWindowTouchCapability`, Microsoft Learn `RegisterTouchWindow`).
pub unsafe extern "win64" fn NtUserModifyWindowTouchCapability(
    hwnd: HWND,
    flags: u32,
    enable: BOOL,
) -> BOOL {
    if enable != FALSE {
        input::RegisterTouchWindow(hwnd, flags)
    } else {
        input::UnregisterTouchWindow(hwnd)
    }
}

/// Reports whether mouse input is enabled on the guest desktop
/// (`phnt/include/ntuser.h` `NtUserIsMouseInputEnabled`, Wine `user32.spec`
/// #2520).
pub unsafe extern "win64" fn NtUserIsMouseInputEnabled() -> BOOL {
    (u32_misc::GetSystemMetrics(SM_MOUSEPRESENT) != 0 && super::suppress293::is_mouse_input_enabled()) as BOOL
}

/// Installs a thread-local ANSI or Unicode hook (`phnt/include/ntuser.h`,
/// ReactOS `hook.c` `NtUserSetWindowsHookAW`, Dr. Memory).
pub unsafe extern "win64" fn NtUserSetWindowsHookAW(
    hook_id: i32,
    hook_proc: usize,
    ansi: BOOL,
) -> usize {
    if ansi != FALSE {
        u32_misc::SetWindowsHookA(hook_id, hook_proc)
    } else {
        u32_misc::SetWindowsHookW(hook_id, hook_proc)
    }
}

// ===========================================================================
// Group 5: Message Queue, Wait, Thread, Shutdown, Desktop & Tooltip Syscalls
// ===========================================================================

/// Low-level message retrieval backing `GetMessage` (`is_get_msg != 0`) and
/// `PeekMessage` (`is_get_msg == 0`), honoring `PM_REMOVE`/`PM_NOREMOVE` and
/// `PM_QS_*` filters on both paths (`phnt/include/ntuser.h`, ReactOS
/// `win32ss/include/ntuser.h`, Dr. Memory).
pub unsafe extern "win64" fn NtUserRealInternalGetMessage(
    msg: *mut MSG,
    hwnd: HWND,
    min: u32,
    max: u32,
    flags: u32,
    is_get_msg: BOOL,
) -> BOOL {
    message::real_internal_get_message(msg, hwnd, min, max, flags, is_get_msg)
}

/// Waits for new message-queue events matching `wake_mask` up to `timeout` ms
/// (`phnt/include/ntuser.h`, ReactOS `win32ss/include/ntuser.h`, Dr. Memory).
pub unsafe extern "win64" fn NtUserRealWaitMessageEx(wake_mask: u32, timeout: u32) -> BOOL {
    match message::MsgWaitForMultipleObjectsEx(0, null(), timeout, wake_mask, 0) {
        WAIT_OBJECT_0 => TRUE,
        WAIT_TIMEOUT_CODE => fail_bool(err::ERROR_TIMEOUT),
        _ => FALSE,
    }
}

/// Waits for available or newly arriving queue content matching `wake_mask`;
/// `timeout == 0` specifies an indefinite wait (`phnt/include/ntuser.h`
/// `NtUserWaitAvailableMessageEx`, Dr. Memory).
pub unsafe extern "win64" fn NtUserWaitAvailableMessageEx(wake_mask: u32, timeout: u32) -> BOOL {
    let effective = if timeout == 0 { INFINITE } else { timeout };
    match message::MsgWaitForMultipleObjectsEx(0, null(), effective, wake_mask, MWMO_INPUTAVAILABLE)
    {
        WAIT_OBJECT_0 => TRUE,
        WAIT_TIMEOUT_CODE => fail_bool(err::ERROR_TIMEOUT),
        _ => FALSE,
    }
}

/// Yields the calling thread's remaining time slice (`ReactOS`
/// `win32ss/include/ntuser.h` `NtUserYieldTask`, Dr. Memory).
pub unsafe extern "win64" fn NtUserYieldTask() -> u32 {
    std::thread::yield_now();
    TRUE as u32
}

/// Clears the active and keyboard-focus windows on the calling thread's
/// message queue (`phnt/include/ntuser.h` `SFI_ZAPACTIVEANDFOCUS`, ReactOS
/// `simplecall.c`).
pub unsafe extern "win64" fn NtUserZapActiveAndFocus() -> BOOL {
    input::zap_active_and_focus();
    TRUE
}

/// Registers a bounded UTF-16 shutdown-block reason string on an owned window,
/// sharing storage with `NtUserShutdownBlockReasonQuery` and
/// `NtUserShutdownReasonDestroy` (`phnt/include/ntuser.h`
/// `NtUserShutdownBlockReasonCreate`).
pub unsafe extern "win64" fn NtUserShutdownBlockReasonCreate(
    hwnd: HWND,
    reason: LPWSTR,
    reason_len: u32,
) -> BOOL {
    let Some(w) = window::get(hwnd as usize) else {
        return fail_bool(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.tid != crate::teb::thread_id() {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }
    let count = reason_len as usize;
    if reason.is_null() || count > MAX_REASON_CHARS {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if count != 0 && !guest::valid(reason as usize, count * 2, false) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let mut wide = Vec::with_capacity(count + 1);
    for i in 0..count {
        let ch = reason.add(i).read_unaligned();
        if ch == 0 {
            break;
        }
        wide.push(ch);
    }
    wide.push(0);
    u32_misc::ShutdownBlockReasonCreate(hwnd, wide.as_ptr())
}

/// Destroys a previously registered shutdown-block reason on an owned window
/// (`phnt/include/ntuser.h` `NtUserShutdownReasonDestroy`).
pub unsafe extern "win64" fn NtUserShutdownReasonDestroy(hwnd: HWND) -> BOOL {
    u32_misc::ShutdownBlockReasonDestroy(hwnd)
}

/// Opens a new caller-owned `HDESK` handle for the desktop of `tid`, adding
/// `DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS` (`0x81`) as documented in
/// `phnt/include/ntuser.h` `NtUserOpenThreadDesktop`.
pub unsafe extern "win64" fn NtUserOpenThreadDesktop(
    tid: u32,
    flags: u32,
    inherit: BOOL,
    desired_access: u32,
) -> usize {
    let hdesk = u32_misc::GetThreadDesktop(tid);
    if hdesk == 0 {
        return 0;
    }
    let mut name_buf = [0u16; 260];
    let mut needed = 0u32;
    if u32_misc::GetUserObjectInformationW(
        hdesk,
        UOI_NAME,
        name_buf.as_mut_ptr().cast(),
        (name_buf.len() * 2) as u32,
        &mut needed,
    ) == FALSE
    {
        return 0;
    }
    u32_misc::OpenDesktopW(
        name_buf.as_ptr(),
        flags,
        inherit,
        desired_access | DESKTOP_READ_WRITE_OBJECTS,
    )
}

/// Marks the calling thread's queue-merge prohibition in `user32::input::groups`
/// when `RST_DONTATTACHQUEUE` (`1`) is set; other bits are ignored and never
/// clear the prohibition (`phnt/include/ntuser.h` `NtUserRegisterSystemThread`).
pub unsafe extern "win64" fn NtUserRegisterSystemThread(flags: u32) -> BOOL {
    if (flags & RST_DONTATTACHQUEUE) != 0 {
        input::register_system_thread_no_merge(crate::teb::thread_id());
    }
    TRUE
}

/// Configures a thread's `THREAD_QUEUE_MERGE_FLAGS` (`0` = default, `1` =
/// disable merge) in `user32::input::groups`, enforced by `AttachThreadInput`
/// (`phnt/include/ntuser.h` `NtUserSetThreadQueueMergeSetting`).
pub unsafe extern "win64" fn NtUserSetThreadQueueMergeSetting(tid: u32, flags: u32) -> BOOL {
    if (flags & !THREAD_QUEUE_MERGE_DISABLE) != 0 {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    let current = crate::teb::thread_id();
    let target = if tid == 0 { current } else { tid };
    if target != current && u32_misc::GetThreadDesktop(target) == 0 {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    input::set_thread_queue_merge(target, (flags & THREAD_QUEUE_MERGE_DISABLE) != 0);
    TRUE
}

/// Registers or unregisters `hwnd` for `WM_TOOLTIPDISMISS` (`0x0345`)
/// notifications in `user32::input` (`TDF_REGISTER = 1`, `TDF_UNREGISTER = 2`).
/// Matches Microsoft Learn `RegisterForTooltipDismissNotification` and PHNT.
pub unsafe extern "win64" fn NtUserRegisterForTooltipDismissNotification(
    hwnd: HWND,
    td_flags: u32,
) -> BOOL {
    input::register_tooltip_dismiss(hwnd, td_flags)
}

/// Returns the local console session state (`CTX_W32_CONNECT_STATE_CONSOLE = 0`,
/// consistent with `GetSystemMetrics(SM_REMOTESESSION) == 0`)
/// (`phnt/include/ntuser.h` `NtUserRemoteConnectState`).
pub unsafe extern "win64" fn NtUserRemoteConnectState() -> u32 {
    CTX_W32_CONNECT_STATE_CONSOLE
}

/// Reports whether `tid` (or the calling thread when `tid == 0`) is attached
/// to another thread's input queue via `AttachThreadInput`
/// (`phnt/include/ntuser.h` `NtUserThreadMessageQueueAttached`, Wine
/// `user32.spec` #2528).
pub unsafe extern "win64" fn NtUserThreadMessageQueueAttached(tid: u32) -> BOOL {
    input::IsThreadMessageQueueAttached(tid)
}

/// Queries the active inter-thread `SendMessage` `MSG` on the calling thread,
/// validating the writable output buffer (`ReactOS` `win32ss/include/ntuser.h`
/// `NtUserQuerySendMessage`, Dr. Memory, `user32::message::QuerySendMessage`).
pub unsafe extern "win64" fn NtUserQuerySendMessage(out: *mut MSG) -> BOOL {
    message::QuerySendMessage(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{wm, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::sync::atomic::{AtomicU32, Ordering};

    const ERROR_INVALID_MENU_HANDLE: u32 = 1401;
    const TDF_REGISTER: u32 = 1;
    const TDF_UNREGISTER: u32 = 2;

    unsafe fn make_top_level(class_name: &str, title: &str) -> HWND {
        window::create_virtual_dialog_hwnd(class_name, title, 0, WNDPROC_HANDLE_DEF_WINDOW_W)
            as HWND
    }

    unsafe fn make_child(parent: HWND) -> HWND {
        let cls = crate::strings::to_wide_z("STATIC");
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::CHILD | ws::VISIBLE,
            4,
            4,
            40,
            20,
            parent,
            0,
            null_mut(),
            null_mut(),
        )
    }

    static DISP_CHANGE_COUNT: AtomicU32 = AtomicU32::new(0);
    unsafe extern "win64" fn disp_watch_proc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == wm::DISPLAYCHANGE {
            DISP_CHANGE_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        crate::user32::defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    #[test]
    fn dpi_hierarchy_and_coordinate_transforms() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let old_ctx = u32_misc::SetThreadDpiAwarenessContext(-4); // PMv2
            let top = make_top_level("NtUserBTopPm2", "Top");
            let child = make_child(top);
            assert!(!top.is_null() && !child.is_null());

            assert_eq!(NtUserIsTopLevelWindow(top), TRUE);
            assert_eq!(NtUserIsTopLevelWindow(child), FALSE);
            assert_eq!(NtUserIsTopLevelWindow(window::DESKTOP_HWND as HWND), FALSE);
            assert_eq!(NtUserIsTopLevelWindow(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // Parity with user32!#2703: PMv2 top-level TRUE, PMv2 child FALSE, PMv1 opt-in.
            assert_eq!(NtUserIsNonClientDpiScalingEnabled(top), TRUE);
            assert_eq!(NtUserIsNonClientDpiScalingEnabled(child), FALSE);
            assert_eq!(u32_misc::EnableNonClientDpiScaling(child), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(NtUserIsWindowBroadcastingDpiToChildren(top), TRUE);
            assert_eq!(NtUserIsWindowGDIScaledDpiMessageEnabled(top), FALSE);

            let _ = u32_misc::SetThreadDpiAwarenessContext(-3); // PMv1
            let pm1 = make_top_level("NtUserBPm1", "PM1");
            assert_eq!(NtUserIsNonClientDpiScalingEnabled(pm1), FALSE);
            assert_eq!(u32_misc::EnableNonClientDpiScaling(pm1), TRUE);
            assert_eq!(NtUserIsNonClientDpiScalingEnabled(pm1), TRUE);

            // Unaware and GDI-scaled contexts
            let _ = u32_misc::SetThreadDpiAwarenessContext(-1);
            let unaware = make_top_level("NtUserBUnaware", "U");
            assert_eq!(NtUserIsNonClientDpiScalingEnabled(unaware), FALSE);
            assert_eq!(NtUserIsWindowBroadcastingDpiToChildren(unaware), FALSE);
            assert_eq!(NtUserIsWindowGDIScaledDpiMessageEnabled(unaware), FALSE);

            // Opt-in child DPI broadcast on unaware window
            assert_eq!(input::enable_child_window_dpi_message(unaware, TRUE), 1);
            assert_eq!(NtUserIsWindowBroadcastingDpiToChildren(unaware), TRUE);

            // Parity with user32!#2709/#2710 on UNAWARE_GDISCALED windows
            let _ = u32_misc::SetThreadDpiAwarenessContext(-5);
            let gdi_scaled = make_top_level("NtUserBGdiScaled", "G");
            assert_eq!(NtUserIsWindowGDIScaledDpiMessageEnabled(gdi_scaled), FALSE);
            assert_eq!(input::enable_window_gdi_scaled_dpi_message(gdi_scaled, TRUE), TRUE);
            assert_eq!(NtUserIsWindowGDIScaledDpiMessageEnabled(gdi_scaled), TRUE);
            assert_eq!(input::enable_window_gdi_scaled_dpi_message(gdi_scaled, FALSE), TRUE);
            assert_eq!(NtUserIsWindowGDIScaledDpiMessageEnabled(gdi_scaled), FALSE);
            let _ = u32_misc::SetThreadDpiAwarenessContext(old_ctx);

            // InheritWindowMonitor validation
            assert_eq!(NtUserInheritWindowMonitor(top, null_mut()), TRUE);
            assert_eq!(NtUserInheritWindowMonitor(top, unaware), TRUE);
            assert_eq!(NtUserInheritWindowMonitor(null_mut(), top), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserInheritWindowMonitor(top, 0xdeadusize as HWND), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // TransformPoint / TransformRect with 64-bit contexts & unaligned buffers (96 -> 192 DPI)
            let from_96: isize = -1;
            let to_192: isize = ((192usize << 8) | 0x11) as isize;
            let bad_hi: isize = 0x1_ffff_ffffusize as isize;
            let mut raw_pt = [0x5au8; 10];
            let upt = raw_pt.as_mut_ptr().add(1).cast::<POINT>();
            upt.write_unaligned(POINT { x: -15, y: 25 });
            assert_eq!(NtUserTransformPoint(upt, from_96, to_192, 0), TRUE);
            assert_eq!(upt.read_unaligned(), POINT { x: -30, y: 50 });
            assert_eq!((raw_pt[0], raw_pt[9]), (0x5a, 0x5a));
            assert_eq!(NtUserTransformPoint(null_mut(), from_96, to_192, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserTransformPoint(upt, bad_hi, to_192, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserTransformPoint(upt, 0x12345, to_192, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserTransformPoint(upt, from_96, to_192, 0xdead), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_MONITOR_HANDLE);

            let mut raw_rc = [0x3cu8; 18];
            let urc = raw_rc.as_mut_ptr().add(1).cast::<RECT>();
            urc.write_unaligned(RECT::new(10, 20, 50, 80));
            assert_eq!(NtUserTransformRect(urc, from_96, to_192, 0), TRUE);
            assert_eq!(urc.read_unaligned(), RECT::new(20, 40, 100, 160));
            assert_eq!((raw_rc[0], raw_rc[17]), (0x3c, 0x3c));
            assert_eq!(NtUserTransformRect(urc, from_96, bad_hi, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Logical <-> Physical DPI point for window matches #2715/#2716 (out-of-rect + desktop)
            let mut far_pt = POINT { x: -5000, y: 9000 };
            assert_eq!(NtUserLogicalToPhysicalDpiPointForWindow(top, &mut far_pt), TRUE);
            assert_eq!(NtUserPhysicalToLogicalDpiPointForWindow(top, &mut far_pt), TRUE);
            assert_eq!(far_pt, POINT { x: -5000, y: 9000 });
            let mut desk_pt = POINT { x: 120, y: -60 };
            assert_eq!(
                NtUserLogicalToPhysicalDpiPointForWindow(window::DESKTOP_HWND as HWND, &mut desk_pt),
                TRUE
            );
            assert_eq!(
                NtUserPhysicalToLogicalDpiPointForWindow(window::DESKTOP_HWND as HWND, &mut desk_pt),
                TRUE
            );
            assert_eq!(NtUserLogicalToPhysicalDpiPointForWindow(top, null_mut()), FALSE);

            assert_eq!(window::DestroyWindow(gdi_scaled), TRUE);
            assert_eq!(window::DestroyWindow(unaware), TRUE);
            assert_eq!(window::DestroyWindow(pm1), TRUE);
            assert_eq!(window::DestroyWindow(child), TRUE);
            assert_eq!(window::DestroyWindow(top), TRUE);
        }
    }

    #[test]
    fn window_state_region_redraw_props_and_display_suppression() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let cls = crate::strings::to_wide_z("STATIC");
            let handler = crate::user32::register_typed_host_wndproc(disp_watch_proc);
            let hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                null(),
                ws::POPUP | ws::VISIBLE,
                10,
                10,
                120,
                80,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());
            window::SetWindowLongPtrW(hwnd, window::GWLP_WNDPROC, handler as isize);
            let child = make_child(hwnd);
            let msg_only = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                null(),
                ws::POPUP,
                0,
                0,
                20,
                20,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!child.is_null() && !msg_only.is_null());

            // Region with full 32-bit flag validation (bits 8..31 must NOT truncate!)
            let rgn = gdi32::CreateRectRgn(0, 0, 20, 20);
            assert_ne!(rgn, 0);
            assert_eq!(NtUserSetWindowRgnEx(hwnd, rgn, 0x02), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(NtUserSetWindowRgnEx(hwnd, rgn, 0x0100), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(NtUserSetWindowRgnEx(hwnd, rgn, 1), TRUE);
            let mut rbox = RECT::default();
            assert_ne!(window::GetWindowRgnBox(hwnd, &mut rbox), 0);
            assert_eq!(NtUserSetWindowRgnEx(hwnd, 0, 0), TRUE);

            // Redraw & update helpers
            assert_eq!(NtUserRedrawFrame(hwnd), TRUE);
            assert_eq!(NtUserRedrawFrameAndHook(hwnd), TRUE);
            assert_eq!(NtUserRedrawTitle(hwnd, 0), TRUE);
            assert_eq!(NtUserRedrawTitle(hwnd, DC_NOSENDMSG), TRUE);
            assert_eq!(NtUserUpdateClientRect(hwnd), TRUE);
            assert_eq!(NtUserUpdateWindows(hwnd, 0), TRUE);
            assert_eq!(NtUserRedrawFrame(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // SetVisible & SwitchToThisWindow
            assert_eq!(NtUserSetVisible(hwnd, 0), TRUE);
            assert_eq!(window::IsWindowVisible(hwnd), FALSE);
            assert_eq!(NtUserSetVisible(hwnd, SV_SET), TRUE);
            assert_eq!(window::IsWindowVisible(hwnd), TRUE);
            assert_eq!(NtUserSetVisible(hwnd, 0x80), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(window::ShowWindow(hwnd, window::SW_MINIMIZE), TRUE);
            assert_eq!(window::IsIconic(hwnd), TRUE);
            assert_eq!(NtUserSwitchToThisWindow(hwnd, TRUE), TRUE);
            assert_eq!(window::IsIconic(hwnd), FALSE);
            assert_eq!(NtUserSwitchToThisWindow(hwnd, FALSE), TRUE);
            assert_eq!(NtUserSwitchToThisWindow(null_mut(), TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            // SetChildWindowNoActivate matches user32!#2005: rejects non-WS_CHILD,
            // preserves GWL_EXSTYLE, makes WM_MOUSEACTIVATE return MA_NOACTIVATE (3).
            assert_eq!(NtUserSetChildWindowNoActivate(hwnd), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserSetChildWindowNoActivate(msg_only), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let ex_before = window::get(child as usize).unwrap().data().exstyle;
            assert_eq!(
                message::send_message(child as usize, wm::MOUSEACTIVATE, hwnd as usize, 1),
                1
            );
            assert_eq!(NtUserSetChildWindowNoActivate(child), TRUE);
            assert_eq!(window::get(child as usize).unwrap().data().exstyle, ex_before);
            assert_eq!(
                message::send_message(child as usize, wm::MOUSEACTIVATE, hwnd as usize, 1),
                3
            );

            // SetProp2 unaligned UNICODE_STRING -> visible via GetPropW
            let mut name_units = crate::strings::to_wide_z("NtUserBProp");
            let mut us_raw = [0u8; 24];
            let uus = us_raw.as_mut_ptr().add(1).cast::<UnicodeString>();
            uus.write_unaligned(UnicodeString {
                length: ((name_units.len() - 1) * 2) as u16,
                maximum_length: (name_units.len() * 2) as u16,
                _pad: 0,
                buffer: name_units.as_mut_ptr(),
            });
            assert_eq!(NtUserSetProp2(hwnd, uus, 0x1234usize as HANDLE), TRUE);
            assert_eq!(window::GetPropW(hwnd, name_units.as_ptr()), 0x1234);
            assert_eq!(window::RemovePropW(hwnd, name_units.as_ptr()), 0x1234);
            assert_eq!(NtUserSetProp2(hwnd, null(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Display-change suppression actually filters WM_DISPLAYCHANGE delivery
            DISP_CHANGE_COUNT.store(0, Ordering::Relaxed);
            assert_eq!(NtUserIsWindowDisplayChangeSuppressed(hwnd), FALSE);
            window::broadcast_display_change(32, 1920, 1080);
            assert_eq!(DISP_CHANGE_COUNT.load(Ordering::Relaxed), 1);
            assert_eq!(NtUserSuppressWindowDisplayChange(hwnd, 1), TRUE);
            assert_eq!(NtUserIsWindowDisplayChangeSuppressed(hwnd), TRUE);
            window::broadcast_display_change(32, 1920, 1080);
            assert_eq!(DISP_CHANGE_COUNT.load(Ordering::Relaxed), 1);
            assert_eq!(NtUserSuppressWindowDisplayChange(hwnd, 0), TRUE);
            assert_eq!(NtUserIsWindowDisplayChangeSuppressed(hwnd), FALSE);
            window::broadcast_display_change(32, 1920, 1080);
            assert_eq!(DISP_CHANGE_COUNT.load(Ordering::Relaxed), 2);

            assert_eq!(window::DestroyWindow(msg_only), TRUE);
            assert_eq!(window::DestroyWindow(child), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
    }

    #[test]
    fn scrollbar_menu_ghost_and_ime_owner() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = make_top_level("NtUserBMenuWnd", "Menu");
            let hwnd2 = make_top_level("NtUserBGhostWnd", "Ghost");
            assert!(!hwnd.is_null() && !hwnd2.is_null());

            // SBGetParms: SB_VERT populates unaligned SBDATA + SCROLLINFO, allows null pSBData,
            // and SB_CTL consumes caller SBDATA or routes SBM_GETSCROLLINFO when null.
            let mut set_si = [0u8; 28];
            set_si[0..4].copy_from_slice(&28u32.to_le_bytes());
            set_si[4..8].copy_from_slice(&0x7u32.to_le_bytes()); // SIF_RANGE | SIF_PAGE | SIF_POS
            set_si[8..12].copy_from_slice(&5i32.to_le_bytes());
            set_si[12..16].copy_from_slice(&100i32.to_le_bytes());
            set_si[16..20].copy_from_slice(&20u32.to_le_bytes());
            set_si[20..24].copy_from_slice(&35i32.to_le_bytes());
            let _ = controls::SetScrollInfo(hwnd, 1, set_si.as_ptr(), FALSE);

            let mut sb_raw = [0x99u8; 18];
            let mut si_raw = [0x66u8; 30];
            let usb = sb_raw.as_mut_ptr().add(1);
            let usi = si_raw.as_mut_ptr().add(1);
            usi.cast::<u32>().write_unaligned(28);
            usi.add(4).cast::<u32>().write_unaligned(0x17); // SIF_ALL
            assert_eq!(NtUserSBGetParms(hwnd, 1, usb, usi), TRUE);
            assert_eq!(usb.cast::<[i32; 4]>().read_unaligned(), [5, 100, 20, 35]);
            assert_eq!((sb_raw[0], sb_raw[17]), (0x99, 0x99));
            assert_eq!(usi.add(8).cast::<i32>().read_unaligned(), 5);
            assert_eq!(usi.add(12).cast::<i32>().read_unaligned(), 100);
            assert_eq!(usi.add(20).cast::<i32>().read_unaligned(), 35);
            assert_eq!(NtUserSBGetParms(hwnd, 1, null_mut(), usi), TRUE);

            // SB_CTL with caller SBDATA + with null pSBData (SBM_GETSCROLLINFO)
            let sb_cls = crate::strings::to_wide_z("SCROLLBAR");
            let sb_ctl = window::CreateWindowExW(
                0,
                sb_cls.as_ptr(),
                null(),
                ws::CHILD | ws::VISIBLE,
                0,
                0,
                100,
                16,
                hwnd,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!sb_ctl.is_null());
            let _ = controls::SetScrollInfo(sb_ctl, 2 /* SB_CTL */, set_si.as_ptr(), FALSE);
            assert_eq!(NtUserSBGetParms(sb_ctl, 2, null_mut(), usi), TRUE);
            assert_eq!(usi.add(20).cast::<i32>().read_unaligned(), 35);
            usb.cast::<[i32; 4]>().write_unaligned([10, 200, 15, 77]);
            assert_eq!(NtUserSBGetParms(sb_ctl, 2, usb, usi), TRUE);
            assert_eq!(usi.add(8).cast::<i32>().read_unaligned(), 10);
            assert_eq!(usi.add(12).cast::<i32>().read_unaligned(), 200);
            assert_eq!(usi.add(16).cast::<i32>().read_unaligned(), 15);
            assert_eq!(usi.add(20).cast::<i32>().read_unaligned(), 77);
            assert_eq!(window::DestroyWindow(sb_ctl), TRUE);

            // Menu bar painting, system menu, dialog system menu, RTL flag observable via GetMenuItemRect
            let menu = u32_misc::CreateMenu();
            let item1 = crate::strings::to_wide_z("&File");
            let item2 = crate::strings::to_wide_z("&Edit");
            assert_eq!(u32_misc::AppendMenuW(menu, 0, 10, item1.as_ptr()), TRUE);
            assert_eq!(u32_misc::AppendMenuW(menu, 0, 11, item2.as_ptr()), TRUE);
            assert_eq!(u32_misc::SetMenu(hwnd, menu), TRUE);
            let mut r0_ltr = RECT::default();
            let mut r1_ltr = RECT::default();
            assert_eq!(u32_misc::GetMenuItemRect(hwnd, menu, 0, &mut r0_ltr), TRUE);
            assert_eq!(u32_misc::GetMenuItemRect(hwnd, menu, 1, &mut r1_ltr), TRUE);
            assert!(r0_ltr.left < r1_ltr.left);

            let dc = gdi32::CreateCompatibleDC(0);
            let bmp = gdi32::CreateCompatibleBitmap(dc, 120, 40);
            let old = gdi32::SelectObject(dc, bmp);
            assert!(NtUserPaintMenuBar(hwnd, dc, 0, 0, 0, 1) > 0);
            assert_eq!(NtUserPaintMenuBar(null_mut(), dc, 0, 0, 0, 1), 0);
            assert_eq!(gdi32::SelectObject(dc, old), bmp);
            assert_eq!(gdi32::DeleteObject(bmp), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);

            assert_eq!(NtUserSetMenuFlagRtoL(menu), TRUE);
            let mut r0_rtl = RECT::default();
            let mut r1_rtl = RECT::default();
            assert_eq!(u32_misc::GetMenuItemRect(hwnd, menu, 0, &mut r0_rtl), TRUE);
            assert_eq!(u32_misc::GetMenuItemRect(hwnd, menu, 1, &mut r1_rtl), TRUE);
            assert!(r0_rtl.left > r1_rtl.left);
            assert_eq!(NtUserSetMenuFlagRtoL(0), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_MENU_HANDLE);

            // SysMenu / DialogSystemMenu (needs WS_SYSMENU)
            window::get(hwnd as usize).unwrap().data().style |= ws::SYSMENU;
            assert_eq!(NtUserSetSysMenu(hwnd), TRUE);
            assert_eq!(NtUserSetDialogSystemMenu(hwnd), TRUE);

            // Ghost window registration, bidirectional query + cleanup on destroy
            assert_eq!(NtUserHungWindowFromGhostWindow(hwnd2), null_mut());
            assert_eq!(NtUserRegisterGhostWindow(hwnd2, hwnd2), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserRegisterGhostWindow(hwnd2, hwnd), TRUE);
            assert_eq!(NtUserHungWindowFromGhostWindow(hwnd2), hwnd);
            assert_eq!(crate::misc::win32u::NtUserGhostWindowFromHungWindow(hwnd), hwnd2);

            // IME owner window
            let ime_wnd = crate::misc::imm32::ImmGetDefaultIMEWnd(hwnd);
            if !ime_wnd.is_null() {
                assert_eq!(NtUserSetImeOwnerWindow(ime_wnd, hwnd), TRUE);
                assert_eq!(window::GetWindow(ime_wnd, 4 /* GW_OWNER */), hwnd);
                assert_eq!(NtUserSetImeOwnerWindow(ime_wnd, null_mut()), TRUE);
                assert_eq!(window::GetWindow(ime_wnd, 4 /* GW_OWNER */), null_mut());
            }
            assert_eq!(NtUserSetImeOwnerWindow(hwnd, hwnd2), FALSE);

            assert_eq!(u32_misc::SetMenu(hwnd, 0), TRUE);
            assert_eq!(u32_misc::DestroyMenu(menu), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(NtUserHungWindowFromGhostWindow(hwnd2), null_mut());
            assert_eq!(window::DestroyWindow(hwnd2), TRUE);
        }
    }

    #[test]
    fn input_injection_touch_hooks_queue_wait_shutdown_and_desktop() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = make_top_level("NtUserBInputWnd", "Input");
            assert!(!hwnd.is_null());

            // Mouse & keyboard injection (verify real queued key delivery)
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);
            assert_eq!(NtUserInjectKeyboardInput(null(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserInjectMouseInput(null(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let _ = input::SetFocus(hwnd);
            let mut kbd_raw = [0u8; 26];
            let uk = kbd_raw.as_mut_ptr().add(1);
            uk.cast::<u16>().write_unaligned(0x41); // 'A' down
            assert_eq!(NtUserInjectKeyboardInput(uk, 1), TRUE);
            uk.add(4).cast::<u32>().write_unaligned(2); // KEYEVENTF_KEYUP
            assert_eq!(NtUserInjectKeyboardInput(uk, 1), TRUE);
            let mut key_msg = MSG::default();
            assert_eq!(
                NtUserRealInternalGetMessage(
                    &mut key_msg,
                    hwnd,
                    0x0100,
                    0x0101,
                    message::PM_REMOVE,
                    FALSE,
                ),
                TRUE
            );
            assert_eq!((key_msg.message, key_msg.wparam), (0x0100, 0x41));
            assert_eq!(
                NtUserRealInternalGetMessage(
                    &mut key_msg,
                    hwnd,
                    0x0100,
                    0x0101,
                    message::PM_REMOVE,
                    FALSE,
                ),
                TRUE
            );
            assert_eq!((key_msg.message, key_msg.wparam), (0x0101, 0x41));

            let mut mse_raw = [0u8; 34];
            let um = mse_raw.as_mut_ptr().add(1);
            um.add(12).cast::<u32>().write_unaligned(1); // MOUSEEVENTF_MOVE
            assert_eq!(NtUserInjectMouseInput(um, 1), TRUE);

            // Synthetic pointer device remove + inject validation
            let dev = input::CreateSyntheticPointerDevice(2 /* PT_TOUCH */, 2, 1);
            assert_ne!(dev, 0);
            assert_eq!(NtUserInjectPointerInput(dev as HANDLE, null(), 1), FALSE);
            assert_eq!(NtUserRemoveInjectionDevice(dev as HANDLE), TRUE);
            assert_eq!(NtUserRemoveInjectionDevice(dev as HANDLE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            // Touch capability <-> NtUserIsTouchWindow
            let mut tflags = 0u32;
            assert_eq!(NtUserModifyWindowTouchCapability(hwnd, 2, TRUE), TRUE);
            assert_eq!(input::IsTouchWindow(hwnd, &mut tflags), TRUE);
            assert_eq!(tflags, 2);
            assert_eq!(NtUserModifyWindowTouchCapability(hwnd, 0, FALSE), TRUE);
            assert_eq!(input::IsTouchWindow(hwnd, &mut tflags), FALSE);

            // SetWindowsHookAW
            let hhk = NtUserSetWindowsHookAW(3 /* WH_GETMESSAGE */, 0x1000, FALSE);
            assert_ne!(hhk, 0);
            assert_eq!(u32_misc::UnhookWindowsHookEx(hhk), TRUE);

            // RealInternalGetMessage honors PM_NOREMOVE on is_get_msg=TRUE path too
            assert_eq!(message::PostMessageW(hwnd, 0x0401, 7, 9), TRUE);
            assert_eq!(NtUserWaitAvailableMessageEx(0x04ff, 5), TRUE);
            let mut msg_raw = [0u8; 56];
            let umsg = msg_raw.as_mut_ptr().add(1).cast::<MSG>();
            assert_eq!(
                NtUserRealInternalGetMessage(umsg, hwnd, 0x0401, 0x0401, message::PM_NOREMOVE, TRUE),
                TRUE
            );
            assert_eq!(umsg.read_unaligned().wparam, 7);
            assert_eq!(
                NtUserRealInternalGetMessage(umsg, hwnd, 0x0401, 0x0401, message::PM_REMOVE, TRUE),
                TRUE
            );
            assert_eq!(umsg.read_unaligned().lparam, 9);
            assert_eq!(
                NtUserRealInternalGetMessage(umsg, hwnd, 0x0401, 0x0401, message::PM_REMOVE, FALSE),
                FALSE
            );
            assert_eq!(NtUserRealWaitMessageEx(0x0080 /* QS_HOTKEY */, 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_TIMEOUT);
            assert_eq!(NtUserWaitAvailableMessageEx(0x0080 /* QS_HOTKEY */, 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_TIMEOUT);
            assert_eq!(NtUserYieldTask(), 1);

            // ZapActiveAndFocus
            let _ = input::SetActiveWindow(hwnd);
            let _ = input::SetFocus(hwnd);
            assert_eq!(NtUserZapActiveAndFocus(), TRUE);
            assert_eq!(input::GetFocus(), null_mut());
            assert_eq!(input::GetActiveWindow(), null_mut());

            // ShutdownBlockReasonCreate (3-arg bounded) + Query + Destroy + cross-thread ownership
            let reason = [b'O' as u16, b'K' as u16, b'!' as u16]; // intentionally non-NUL-terminated
            assert_eq!(
                NtUserShutdownBlockReasonCreate(hwnd, reason.as_ptr().cast_mut(), 3),
                TRUE
            );
            let hwnd_val = hwnd as usize;
            let foreign = std::thread::spawn(move || {
                let r = NtUserShutdownReasonDestroy(hwnd_val as HWND);
                (r, crate::teb::last_error())
            })
            .join()
            .unwrap();
            assert_eq!(foreign, (FALSE, err::ERROR_ACCESS_DENIED));
            let mut qlen = 8u32;
            let mut qbuf = [0u16; 8];
            assert_eq!(u32_misc::ShutdownBlockReasonQuery(hwnd, qbuf.as_mut_ptr(), &mut qlen), TRUE);
            assert_eq!(crate::strings::from_wide(qbuf.as_ptr()), "OK!");
            assert_eq!(NtUserShutdownReasonDestroy(hwnd), TRUE);
            assert_eq!(NtUserShutdownBlockReasonCreate(hwnd, null_mut(), 1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // OpenThreadDesktop
            let hdesk = NtUserOpenThreadDesktop(crate::teb::thread_id(), 0, FALSE, 0);
            assert_ne!(hdesk, 0);
            assert_eq!(u32_misc::CloseDesktop(hdesk), TRUE);
            assert_eq!(NtUserOpenThreadDesktop(u32::MAX, 0, FALSE, 0), 0);

            // RegisterSystemThread & SetThreadQueueMergeSetting actually enforce AttachThreadInput
            let caller = message::current_queue().tid;
            let (tx, rx) = std::sync::mpsc::channel();
            let (stop, stopped) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                tx.send(message::current_queue().tid).unwrap();
                stopped.recv().unwrap();
            });
            let other = rx.recv().unwrap();
            assert_eq!(NtUserRegisterSystemThread(RST_DONTATTACHQUEUE), TRUE);
            assert_eq!(input::AttachThreadInput(caller, other, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(NtUserSetThreadQueueMergeSetting(0, 0), TRUE);
            assert_eq!(input::AttachThreadInput(caller, other, TRUE), TRUE);
            assert_eq!(input::AttachThreadInput(caller, other, FALSE), TRUE);
            assert_eq!(NtUserSetThreadQueueMergeSetting(0, 2), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            stop.send(()).unwrap();
            worker.join().unwrap();

            // RegisterForTooltipDismissNotification posts WM_TOOLTIPDISMISS on solo Ctrl up and auto-unregisters
            assert_eq!(NtUserRegisterForTooltipDismissNotification(hwnd, 9), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserRegisterForTooltipDismissNotification(hwnd, TDF_REGISTER), TRUE);
            // Ctrl+A must NOT fire WM_TOOLTIPDISMISS
            let mut k = [0u8; KEYBDINPUT_SIZE];
            k[0..2].copy_from_slice(&(0x11u16).to_le_bytes()); // VK_CONTROL down
            assert_eq!(NtUserInjectKeyboardInput(k.as_ptr(), 1), TRUE);
            k[0..2].copy_from_slice(&(0x41u16).to_le_bytes()); // 'A' down
            assert_eq!(NtUserInjectKeyboardInput(k.as_ptr(), 1), TRUE);
            k[4..8].copy_from_slice(&2u32.to_le_bytes()); // 'A' up
            assert_eq!(NtUserInjectKeyboardInput(k.as_ptr(), 1), TRUE);
            k[0..2].copy_from_slice(&(0x11u16).to_le_bytes()); // VK_CONTROL up
            assert_eq!(NtUserInjectKeyboardInput(k.as_ptr(), 1), TRUE);
            let mut td_msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut td_msg, hwnd, wm::TOOLTIPDISMISS, wm::TOOLTIPDISMISS, message::PM_REMOVE),
                FALSE
            );
            // Solo Ctrl down+up posts WM_TOOLTIPDISMISS and auto-unregisters
            k[4..8].copy_from_slice(&0u32.to_le_bytes()); // VK_CONTROL down
            assert_eq!(NtUserInjectKeyboardInput(k.as_ptr(), 1), TRUE);
            k[4..8].copy_from_slice(&2u32.to_le_bytes()); // VK_CONTROL up
            assert_eq!(NtUserInjectKeyboardInput(k.as_ptr(), 1), TRUE);
            assert_eq!(
                message::PeekMessageW(&mut td_msg, hwnd, wm::TOOLTIPDISMISS, wm::TOOLTIPDISMISS, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(td_msg.message, wm::TOOLTIPDISMISS);
            // Second solo Ctrl posts nothing (auto-unregistered)
            k[4..8].copy_from_slice(&0u32.to_le_bytes());
            assert_eq!(NtUserInjectKeyboardInput(k.as_ptr(), 1), TRUE);
            k[4..8].copy_from_slice(&2u32.to_le_bytes());
            assert_eq!(NtUserInjectKeyboardInput(k.as_ptr(), 1), TRUE);
            assert_eq!(
                message::PeekMessageW(&mut td_msg, hwnd, wm::TOOLTIPDISMISS, wm::TOOLTIPDISMISS, message::PM_REMOVE),
                FALSE
            );
            assert_eq!(NtUserRegisterForTooltipDismissNotification(hwnd, TDF_UNREGISTER), TRUE);
            assert_eq!(NtUserRemoteConnectState(), CTX_W32_CONNECT_STATE_CONSOLE);

            // ThreadMessageQueueAttached & QuerySendMessage
            assert_eq!(NtUserThreadMessageQueueAttached(0), FALSE);
            assert_eq!(NtUserQuerySendMessage(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut qmsg = MSG::default();
            assert_eq!(NtUserQuerySendMessage(&mut qmsg), FALSE);

            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
    }
}
