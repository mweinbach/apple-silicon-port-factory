//! `DefWindowProc`: the default handling the game falls back to.
//!
//! Default frame, cursor and parent forwarding behavior adapted from
//! Wine 12.0-rc2 dlls/win32u/defwnd.c. Copyright 1993, 1996 Alexandre
//! Julliard, 1995 Alex Korobka, 2022 Jacek Caban for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::message::send_message;
use super::window::{self, WINDOWPOS};
use super::*;
use crate::types::*;

pub(super) mod switcher;
// @exports GetAltTabInfoA GetAltTabInfoW
pub use switcher::{GetAltTabInfoA, GetAltTabInfoW};

pub const SC_SIZE: usize = 0xF000;
pub const SC_MOVE: usize = 0xF010;
pub const SC_MINIMIZE: usize = 0xF020;
pub const SC_MAXIMIZE: usize = 0xF030;
pub const SC_NEXTWINDOW: usize = 0xF040;
pub const SC_PREVWINDOW: usize = 0xF050;
pub const SC_CLOSE: usize = 0xF060;
pub const SC_VSCROLL: usize = 0xF070;
pub const SC_HSCROLL: usize = 0xF080;
pub const SC_MOUSEMENU: usize = 0xF090;
pub const SC_KEYMENU: usize = 0xF100;
pub const SC_ARRANGE: usize = 0xF110;
pub const SC_RESTORE: usize = 0xF120;
pub const SC_TASKLIST: usize = 0xF130;
pub const SC_SCREENSAVE: usize = 0xF140;
pub const SC_HOTKEY: usize = 0xF150;
pub const SC_DEFAULT: usize = 0xF160;
pub const SC_MONITORPOWER: usize = 0xF170;
pub const SC_CONTEXTHELP: usize = 0xF180;

pub const HTCLIENT: isize = 1;
pub const HTCAPTION: isize = 2;
pub const HTNOWHERE: isize = 0;

const SWP_NOSIZE: u32 = window::SWP_NOSIZE;
const SWP_NOMOVE: u32 = window::SWP_NOMOVE;
const SWP_STATECHANGED: u32 = window::SWP_STATECHANGED;

unsafe fn nonclient_create(hwnd: usize, lparam: LPARAM, ansi: bool) -> LRESULT {
    let cs = lparam as *const window::CREATESTRUCT;
    if cs.is_null() {
        return 1;
    }
    if !guest::valid(lparam as usize, std::mem::size_of::<window::CREATESTRUCT>(), false) {
        set_error(e::NOACCESS);
        return 0;
    }
    let name = std::ptr::addr_of!((*cs).name).read_unaligned();
    if name > u16::MAX as usize {
        let Some(text) = window::read_window_text(name as *const u8, ansi) else { return 0 };
        window::set_internal_text(hwnd, text);
    }
    1
}

fn child_parent(hwnd: usize) -> Option<usize> {
    let w = window::get(hwnd)?;
    let d = w.data();
    (d.style & ws::CHILD != 0 && d.parent != 0 && d.parent != hwnd
        && d.parent != window::DESKTOP_HWND).then_some(d.parent)
}

unsafe fn set_hit_cursor(hwnd: usize, target: WPARAM, packed: LPARAM) -> LRESULT {
    let hit = packed as i16 as isize;
    // Sizing borders belong to the resizable child. Give its parent the
    // first opportunity to set cursors for all other hit codes.
    if !(10..=17).contains(&hit) {
        if let Some(parent) = child_parent(hwnd) {
            if send_message(parent, wm::SETCURSOR, target, packed) != 0 {
                return 1;
            }
        }
    }
    if hit == HTCLIENT {
        let Some(w) = window::get(if target == 0 { hwnd } else { target }) else { return 0 };
        let cursor = *w.class.cursor.lock().unwrap();
        if cursor == 0 {
            return 0;
        }
        let dpi = window::GetDpiForWindow(w.hwnd as _);
        super::cursor::set_cursor(super::cursor::dpi_cursor_for(cursor, dpi).unwrap_or(cursor));
        return 1;
    }
    let id = match hit {
        10 | 11 => 32644, // IDC_SIZEWE
        12 | 15 => 32645, // IDC_SIZENS
        13 | 17 => 32642, // IDC_SIZENWSE
        14 | 16 => 32643, // IDC_SIZENESW
        _ => 32512,       // IDC_ARROW
    };
    let cursor = super::cursor::LoadCursorW(std::ptr::null_mut(), id as LPCWSTR);
    if cursor != 0 {
        super::cursor::set_cursor(cursor);
    }
    0
}

pub unsafe fn def_window_proc(hwnd: usize, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if let Some(result) = super::controls::scroll_window_message(hwnd, msg, wparam, lparam) {
        return result;
    }
    if let Some(result) = window::nonclient_message(hwnd, msg, wparam, lparam) {
        return result;
    }
    if let Some(result) = super::natural410::dispatch(hwnd, msg, wparam, lparam) {
        return result;
    }
    match msg {
        wm::NCCREATE => nonclient_create(hwnd, lparam, false),
        0x000b => { // WM_SETREDRAW
            window::set_redraw(hwnd, wparam != 0);
            0
        }
        0x0011 | 0x0013 => 1, // WM_QUERYENDSESSION, WM_QUERYOPEN
        0x0035 => window::get(hwnd).is_some_and(|w| w.data().nc_activated) as LRESULT,
        0x0053 => { // WM_HELP
            let parent = window::GetParent(hwnd as HWND) as usize;
            if parent != 0 && parent != hwnd {
                send_message(parent, msg, wparam, lparam);
            }
            0
        }
        0x0055 => { // WM_NOTIFYFORMAT
            if window::IsWindowUnicode(hwnd as HWND) != FALSE { 2 } else { 1 }
        }
        0x0088 => { // WM_SYNCPAINT
            window::sync_paint(hwnd);
            0
        }
        0x001f => { // WM_CANCELMODE
            if hwnd != 0 && super::input::capture_window() == hwnd
                && window::get(hwnd).is_some_and(|w| w.tid == crate::teb::thread_id())
            {
                super::input::ReleaseCapture();
            }
            0
        }
        0x0301 => { // WM_COPY (WFMSGBOX message-box text copy)
            if let Some(w) = window::get(hwnd) {
                let text_opt = {
                    let d = w.data();
                    d.is_msgbox.then(|| String::from_utf16_lossy(&d.text))
                };
                if let Some(text) = text_opt {
                    super::misc::clipboard_set_text(&text);
                }
            }
            0
        }
        wm::NCCALCSIZE => {
            // lParam: RECT* (wParam FALSE) or NCCALCSIZE_PARAMS* (rgrc[0] first).
            if lparam != 0 {
                if let Some(w) = window::get(hwnd) {
                    let (style, exstyle) = {
                        let d = w.data();
                        (d.style, d.exstyle)
                    };
                    let r = lparam as *mut RECT;
                    if !guest::valid(lparam as usize, std::mem::size_of::<RECT>(), true) {
                        set_error(e::NOACCESS);
                        return 0;
                    }
                    let cur = r.read_unaligned();
                    let s = crate::macos::display::scale_for_rect(&cur);
                    let mut client = window::client_from_window_for_scale(&cur, style, exstyle, s);
                    if style & ws::CHILD == 0 {
                        // Menu measurement may dispatch WM_MEASUREITEM. No
                        // window or menu guard may cross the callback.
                        let Some(width) = client.right.checked_sub(client.left) else {
                            set_error(e::INVALID_PARAMETER);
                            return 0;
                        };
                        let height = super::misc::menu_bar_height(hwnd, width);
                        // The guest may release the target during an owner-draw
                        // callback. Revalidate before copying out the result.
                        if !guest::valid(lparam as usize, std::mem::size_of::<RECT>(), true) {
                            set_error(e::NOACCESS);
                            return 0;
                        }
                        client.top = client.top.saturating_add(height).min(client.bottom);
                    }
                    r.write_unaligned(client);
                }
            }
            0
        }
        wm::NCHITTEST => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            window::default_hit_test(hwnd, POINT { x, y })
        }
        0x0240 => super::input::touch::def_message(hwnd, msg, lparam), // WM_TOUCH
        wm::NCACTIVATE => {
            if let Some(w) = window::get(hwnd) {
                w.data().nc_activated = wparam != 0;
                if lparam != -1 {
                    window::default_nc_paint(hwnd, 1);
                }
            }
            1
        }
        wm::NCPAINT => {
            window::default_nc_paint(hwnd, wparam);
            0
        }
        0x0317 => window::default_print(hwnd, wparam, lparam), // WM_PRINT
        wm::NCDESTROY | wm::DESTROY => 0,
        wm::CLOSE => {
            super::window::DestroyWindow(hwnd as HWND);
            0
        }
        wm::PAINT | 0x0026 /* WM_PAINTICON */ => {
            let mut ps = std::mem::zeroed::<window::PAINTSTRUCT>();
            let dc = window::BeginPaint(hwnd as HWND, &mut ps);
            if dc != 0 {
                window::paint_minimized(hwnd);
                window::EndPaint(hwnd as HWND, &ps);
            }
            0
        }
        wm::ERASEBKGND | 0x0027 /* WM_ICONERASEBKGND */ => {
            let Some(w) = window::get(hwnd) else { return 0 };
            let brush = w.class.background.load(std::sync::atomic::Ordering::Relaxed);
            if brush == 0 || wparam == 0 {
                return 0;
            }
            let mut r = RECT::default();
            if window::GetClientRect(hwnd as HWND, &mut r) == FALSE {
                return 0;
            }
            super::misc::FillRect(wparam, &r, brush) as LRESULT
        }
        wm::SETTEXT => {
            let Some(text) = window::read_window_text(lparam as *const u8, false) else { return 0 };
            window::set_internal_text(hwnd, text);
            1
        }
        wm::GETTEXT => {
            if wparam == 0 || lparam == 0 {
                return 0;
            }
            window::InternalGetWindowText(hwnd as HWND, lparam as LPWSTR, wparam.min(i32::MAX as usize) as i32) as LRESULT
        }
        wm::GETTEXTLENGTH => window::internal_text(hwnd).map(|t| t.len() as LRESULT).unwrap_or(0),
        wm::WINDOWPOSCHANGED => {
            if lparam == 0 {
                return 0;
            }
            if !guest::valid(lparam as usize, std::mem::size_of::<WINDOWPOS>(), false) {
                set_error(e::NOACCESS);
                return 0;
            }
            let wp = std::ptr::read_unaligned(lparam as *const WINDOWPOS);
            let Some(w) = window::get(hwnd) else { return 0 };
            let (c, minimized, maximized) = {
                let d = w.data();
                (d.client, d.minimized, d.maximized)
            };
            if wp.flags & SWP_NOMOVE == 0 || wp.flags & SWP_STATECHANGED != 0 {
                send_message(hwnd, wm::MOVE, 0, make_long(c.left, c.top));
            }
            if wp.flags & SWP_NOSIZE == 0 || wp.flags & (SWP_STATECHANGED | window::SWP_FRAMECHANGED) != 0 {
                let (kind, cw, ch) = if minimized {
                    (window::SIZE_MINIMIZED, 0, 0)
                } else if maximized {
                    (window::SIZE_MAXIMIZED, c.width(), c.height())
                } else {
                    (window::SIZE_RESTORED, c.width(), c.height())
                };
                send_message(hwnd, wm::SIZE, kind, make_long(cw, ch));
            }
            0
        }
        wm::SHOWWINDOW => window::default_show_window(hwnd, wparam, lparam),
        // Keep normal list-box handling when the owner has no override.
        wm::VKEYTOITEM | wm::CHARTOITEM => -1,
        wm::WINDOWPOSCHANGING | wm::GETMINMAXINFO | wm::MOVE | wm::SIZE => 0,
        wm::ACTIVATE => {
            // WA_ACTIVE / WA_CLICKACTIVE give the window the keyboard focus.
            if wparam & 0xFFFF != 0 && (wparam >> 16) & 0xFFFF == 0 {
                super::input::set_focus(hwnd);
            }
            0
        }
        wm::MOUSEACTIVATE => {
            if window::is_child_no_activate(hwnd) {
                return 3; // MA_NOACTIVATE
            }
            if let Some(parent) = child_parent(hwnd) {
                let result = send_message(parent, msg, wparam, lparam);
                if result != 0 { return result; }
            }
            // Caption clicks are activated by the subsequent NC press.
            if (lparam >> 16) as u16 as u32 == wm::LBUTTONDOWN
                && lparam as i16 as isize == HTCAPTION
            {
                3 // MA_NOACTIVATE
            } else {
                1 // MA_ACTIVATE
            }
        }
        wm::MOUSEWHEEL | wm::MOUSEHWHEEL => child_parent(hwnd)
            .map_or(0, |parent| send_message(parent, msg, wparam, lparam)),
        wm::SETCURSOR => set_hit_cursor(hwnd, wparam, lparam),
        wm::SYSCOMMAND => {
            match wparam & 0xFFF0 {
                SC_CLOSE => {
                    send_message(hwnd, wm::CLOSE, 0, 0);
                }
                SC_MINIMIZE => {
                    window::ShowWindow(hwnd as HWND, window::SW_MINIMIZE);
                }
                SC_MAXIMIZE => {
                    window::ShowWindow(hwnd as HWND, window::SW_MAXIMIZE);
                }
                SC_RESTORE => {
                    window::ShowWindow(hwnd as HWND, window::SW_RESTORE);
                }
                SC_NEXTWINDOW | SC_PREVWINDOW => {
                    let wins = window::top_level_windows();
                    if wins.len() > 1 {
                        let pos = wins.iter().position(|&h| h == hwnd).unwrap_or(0);
                        let next_idx = if (wparam & 0xFFF0) == SC_NEXTWINDOW {
                            (pos + 1) % wins.len()
                        } else {
                            (pos + wins.len() - 1) % wins.len()
                        };
                        let target = wins[next_idx];
                        if target != hwnd {
                            super::input::SetForegroundWindow(target as HWND);
                        }
                    }
                }
                SC_HOTKEY => {
                    if lparam != 0 && window::exists(lparam as usize) {
                        super::input::SetForegroundWindow(lparam as usize as HWND);
                    }
                }
                // Guest mouse-driven frame and scrollbar commands are handled
                // above. Native drags and system display power belong to the host.
                SC_SIZE
                | SC_MOVE
                | SC_VSCROLL
                | SC_HSCROLL
                | SC_MOUSEMENU
                | SC_KEYMENU
                | SC_ARRANGE
                | SC_TASKLIST
                | SC_SCREENSAVE
                | SC_DEFAULT
                | SC_MONITORPOWER
                | SC_CONTEXTHELP => {}
                // Application-defined or unknown SC_* values: Windows DefWindowProc ignores
                // them and returns 0.
                _ => {}
            }
            0
        }
        wm::SYSKEYDOWN => {
            let alt_down = (lparam >> 29) & 1 != 0;
            let prev_down = (lparam >> 30) & 1 != 0;
            if wparam == 9 && alt_down {
                switcher::advance(hwnd, input::shift_down());
                return 0;
            }
            if wparam == 0x1b {
                switcher::finish(false);
                return 0;
            }
            // Alt+F4 closes the window.
            if wparam == 0x73 && alt_down {
                send_message(hwnd, wm::SYSCOMMAND, SC_CLOSE, 0);
            } else if wparam == 0x0D && alt_down && !prev_down {
                // Alt+Enter toggles DXGI fullscreen unless suppressed by DXGI_MWA_NO_ALT_ENTER / NO_WINDOW_CHANGES.
                crate::dxgi::handle_alt_enter(hwnd);
            }
            0
        }
        wm::SYSKEYUP | wm::KEYUP if wparam == 0x12 => {
            switcher::finish(true);
            0
        }
        wm::KEYDOWN if wparam == 0x1b => {
            switcher::finish(false);
            0
        }
        wm::KEYDOWN | wm::KEYUP | wm::SYSKEYUP | wm::CHAR | wm::SYSCHAR | wm::DEADCHAR => 0,
        wm::GETICON => window::default_get_icon(hwnd, wparam),
        wm::SETICON => window::default_set_icon(hwnd, wparam, lparam),
        wm::INPUT => 0,
        _ => 0,
    }
}

pub unsafe extern "win64" fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    def_window_proc(hwnd as usize, msg, wparam, lparam)
}

pub unsafe extern "win64" fn DefWindowProcA(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        wm::NCCREATE => nonclient_create(hwnd as usize, lparam, true),
        wm::GETTEXT => window::internal_text_ansi(hwnd, lparam as LPSTR, wparam, false) as LRESULT,
        wm::GETTEXTLENGTH => window::internal_text_ansi(hwnd, std::ptr::null_mut(), 0, true) as LRESULT,
        wm::SETTEXT => {
            let Some(text) = window::read_window_text(lparam as *const u8, true) else { return 0 };
            window::set_internal_text(hwnd as usize, text);
            1
        }
        _ => def_window_proc(hwnd as usize, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defproc_syscommand_handles_all_standard_and_unknown_codes() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = crate::strings::to_wide_z("DefProcSysCmdTest");
            let wc = super::super::class::WNDCLASSEX {
                cb_size: std::mem::size_of::<super::super::class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: super::super::WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
                icon_sm: 0,
            };
            let _ = super::super::class::RegisterClassExW(&wc);
            let h1 = window::CreateWindowExW(
                0, cls.as_ptr(), std::ptr::null(), ws::POPUP | ws::VISIBLE,
                0, 0, 100, 100, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(),
            );
            let h2 = window::CreateWindowExW(
                0, cls.as_ptr(), std::ptr::null(), ws::POPUP | ws::VISIBLE,
                10, 10, 100, 100, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(),
            );
            assert!(!h1.is_null() && !h2.is_null());

            // Documented no-op commands return 0 cleanly.
            for cmd in [SC_SIZE, SC_MOVE, SC_SCREENSAVE, SC_MONITORPOWER, SC_CONTEXTHELP, SC_VSCROLL, SC_HSCROLL, 0x1230] {
                assert_eq!(DefWindowProcW(h1, wm::SYSCOMMAND, cmd, 0), 0);
            }
            // SC_HOTKEY activates target HWND in lParam.
            assert_eq!(DefWindowProcW(h1, wm::SYSCOMMAND, SC_HOTKEY, h2 as usize as LPARAM), 0);
            // SC_NEXTWINDOW / SC_PREVWINDOW return 0 without panicking.
            assert_eq!(DefWindowProcW(h1, wm::SYSCOMMAND, SC_NEXTWINDOW, 0), 0);
            assert_eq!(DefWindowProcW(h1, wm::SYSCOMMAND, SC_PREVWINDOW, 0), 0);

            let _ = window::DestroyWindow(h1);
            let _ = window::DestroyWindow(h2);
        })
        .join()
        .unwrap();
    }
}
