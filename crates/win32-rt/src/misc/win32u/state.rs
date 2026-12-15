//! Window, cursor and input state adapters for Wine 12.0-rc2.
//! Derived from include/ntuser.h, dlls/win32u/{input,window,dce,cursoricon,sysparams}.c.
//! Copyright 1993 Bob Amstadt and David Metcalfe, 1993-2008 Alexandre Julliard,
//! 1996 Albrecht Kleine, Frans van Dorsselaer and Martin Von Loewis,
//! 1996-1999 Alex Korobka, 1997 David Faure, 1998 Morten Welinder, Ulrich Weigand
//! and Turchanov Sergey, 2001 Eric Pouech, 2007 Henri Verbeet, 2009 Vincent Povirk,
//! 2016 Dmitry Timoshkov, 2019 Zhiyi Zhang and 2021 Jacek Caban for CodeWeavers.
//! Wine-derived portions are LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::*;
use std::ptr::null_mut;

pub unsafe extern "win64" fn NtUserGetWindowDC(hwnd: HWND) -> usize {
    if !hwnd.is_null() && hwnd as usize != window::DESKTOP_HWND && !window::exists(hwnd as usize) {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    window::GetWindowDC(hwnd)
}

pub unsafe extern "win64" fn NtUserGetSystemDpiForProcess(process: HANDLE) -> u32 {
    // Wine returns the physical system DPI here. USER32 applies any
    // awareness-dependent virtualization above the syscall.
    if !process.is_null() && u32_misc::GetDpiAwarenessContextForProcess(process) == 0 {
        return 0;
    }
    window::dpi()
}

unsafe fn gui_thread(tid: u32) -> Option<GUITHREADINFO> {
    let mut info = std::mem::zeroed::<GUITHREADINFO>();
    info.cb_size = std::mem::size_of::<GUITHREADINFO>() as u32;
    (input::GetGUIThreadInfo(tid, &mut info) != FALSE).then_some(info)
}

pub unsafe extern "win64" fn NtUserGetThreadState(class: u32) -> usize {
    // USERTHREADSTATECLASS. Unlike GetFocus etc., these queries must filter
    // the process-wide focus and capture state by the calling Windows thread.
    match class {
        0..=2 => {
            let Some(info) = gui_thread(crate::teb::thread_id()) else {
                return 0;
            };
            match class {
                0 => info.focus,
                1 => info.active,
                _ => info.capture,
            }
        }
        3 => crate::misc::imm32::ImmGetDefaultIMEWnd(null_mut()) as usize,
        4 => crate::misc::imm32::default_input_context(),
        5 => message::GetInputState() as usize,
        6 => cursor::GetCursor(),
        7 => message::GetMessageExtraInfo() as usize,
        8 => message::InSendMessageEx(null_mut()) as usize,
        9 => message::GetMessageTime() as u32 as usize,
        _ => 0,
    }
}

pub unsafe extern "win64" fn NtUserQueryWindow(hwnd: HWND, class: u32) -> HANDLE {
    let mut pid = 0;
    let tid = window::GetWindowThreadProcessId(hwnd, &mut pid);
    if tid == 0 {
        return null_mut();
    }
    // WINDOWINFOCLASS values are not the USERTHREADSTATECLASS selectors.
    let result = match class {
        0 => pid as usize,
        1 => libc::getpid() as usize,
        2 => tid as usize,
        3 | 4 => {
            gui_thread(tid).map_or(0, |info| if class == 3 { info.active } else { info.focus })
        }
        5 => message::IsHungAppWindow(hwnd) as usize,
        7 => window::get(input::GetForegroundWindow() as usize).is_some_and(|w| w.tid == tid)
            as usize,
        8 => crate::misc::imm32::ImmGetDefaultIMEWnd(hwnd) as usize,
        9 => crate::misc::imm32::window_input_context(hwnd),
        _ => 0,
    };
    result as HANDLE
}

pub unsafe extern "win64" fn NtUserGetCursorFrameInfo(
    cursor_handle: usize,
    step: u32,
    rate: *mut u32,
    steps: *mut u32,
) -> usize {
    cursor::GetCursorFrameInfo(cursor_handle, 0, step, rate, steps)
}

pub unsafe extern "win64" fn NtUserGetIconSize(
    handle: usize,
    step: u32,
    width: *mut i32,
    height: *mut i32,
) -> BOOL {
    // Any step selects a static frame. Animated cursors index the sequence.
    // Height includes both mask planes.
    let Some((w, h)) = super::icon_step(handle, step).and_then(cursor::icon_dimensions) else {
        crate::teb::set_last_error(crate::user32::e::INVALID_CURSOR_HANDLE);
        return FALSE;
    };
    if !gdi32::guest_buffer(width, 1, true) || !gdi32::guest_buffer(height, 1, true) {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    if w > i32::MAX as u32 || h > i32::MAX as u32 / 2 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    width.write_unaligned(w as i32);
    height.write_unaligned((h * 2) as i32);
    TRUE
}

pub unsafe extern "win64" fn NtUserChildWindowFromPointEx(
    parent: HWND,
    x: i32,
    y: i32,
    flags: u32,
) -> HWND {
    window::ChildWindowFromPointEx(parent, POINT { x, y }, flags)
}

pub unsafe extern "win64" fn NtUserRealChildWindowFromPoint(parent: HWND, x: i32, y: i32) -> HWND {
    window::RealChildWindowFromPoint(parent, POINT { x, y })
}

pub unsafe extern "win64" fn NtUserDeferWindowPosAndBand(
    batch: HANDLE,
    hwnd: HWND,
    after: HWND,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    flags: u32,
    band: u32,
    band_flags: u32,
) -> HANDLE {
    if band != 0 || band_flags != 0 {
        log::warn!("NtUserDeferWindowPosAndBand: unsupported band {band}, flags {band_flags:#x}");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return null_mut();
    }
    window::DeferWindowPos(batch, hwnd, after, x, y, cx, cy, flags)
}

pub unsafe extern "win64" fn NtUserEndDeferWindowPosEx(batch: HANDLE, asynchronous: BOOL) -> BOOL {
    if asynchronous != FALSE {
        log::warn!("NtUserEndDeferWindowPosEx: asynchronous commit is unavailable");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    window::EndDeferWindowPos(batch)
}

pub unsafe extern "win64" fn NtUserAlterWindowStyle(hwnd: HWND, mask: u32, style: u32) -> u32 {
    use crate::user32::ws;
    // This internal operation permits only control, scroll and tab-stop
    // bits. Unlike SetWindowLong it sends no WM_STYLECHANGING callbacks.
    const ALLOWED: u32 = ws::TABSTOP | ws::VSCROLL | ws::HSCROLL | 0x023f;
    let Some(w) = window::get(hwnd as usize) else {
        return 0;
    };
    let mut data = w.data();
    let old = data.style;
    let mask = mask & ALLOWED;
    data.style = (old & !mask) | (style & mask);
    if (old ^ data.style) & (ws::VSCROLL | ws::HSCROLL) != 0 {
        data.style_dirty = true;
    }
    // win32u/window.c returns !!set_window_style_bits, which tests the
    // previous style even on a successful transition from style zero.
    (old != 0) as u32
}
