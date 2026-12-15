//! Legacy drag loop adapted to Win64 DROPSTRUCT from Wine 12.0-rc2
//! dlls/user.exe16/user.c (DRAG_QueryUpdate16, DragObject16).
//! Copyright 1993, 1996 Alexandre Julliard, 2002 Patrik Stridvall.
//! Wine-derived portions are LGPL-2.1-or-later. See LICENSE-LGPL-2.1.
//!
//! Registration semantics follow Microsoft's RegisterTouchpadCapableWindow,
//! RegisterTouchpadCapableThread and SetAdditionalForegroundBoostProcesses.

use super::*;
use crate::user32::wm;
use std::cell::Cell;
use std::ptr::{null, null_mut};

thread_local! {
    static TOUCHPAD_REGISTRATIONS: Cell<u32> = const { Cell::new(0) };
}

pub(crate) fn touchpad_thread() -> bool {
    TOUCHPAD_REGISTRATIONS.get() != 0
}

fn failed(error: u32) -> BOOL {
    crate::teb::set_last_error(error);
    FALSE
}

// Registration is per thread even when input queues have been attached.
// The counter controls GetCurrentInputMessageSource on the receiving thread.
pub unsafe extern "win64" fn NtUserRegisterTouchPadCapable(capable: BOOL) -> BOOL {
    let old = TOUCHPAD_REGISTRATIONS.get();
    let next = if capable != FALSE {
        let Some(n) = old.checked_add(1) else {
            return failed(err::ERROR_OUTOFMEMORY);
        };
        n
    } else {
        let Some(n) = old.checked_sub(1) else {
            return failed(err::ERROR_NOT_FOUND);
        };
        n
    };
    TOUCHPAD_REGISTRATIONS.set(next);
    TRUE
}

// USER32 ordinal 2689 (`win32kfull.sys` 26100 `0x2a3da0` -> `0x21f154`).
// Window registrations require same-thread ownership, are last-writer-wins,
// stay separate from the thread count, and opt the registered window into
// real `PT_TOUCHPAD` `WM_POINTER*` contacts in `ptp298`.
pub unsafe extern "win64" fn NtUserRegisterPrecisionTouchpadWindow(
    hwnd: HWND,
    capable: BOOL,
) -> BOOL {
    let h = hwnd as usize;
    if h == 0 || h == window::DESKTOP_HWND {
        return failed(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    let Some(w) = window::get(h) else {
        return failed(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.data().destroying {
        return failed(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    if w.tid != crate::teb::thread_id() {
        return failed(err::ERROR_ACCESS_DENIED);
    }
    let enable = capable != FALSE;
    {
        let mut d = w.data();
        if d.destroying {
            return failed(err::ERROR_INVALID_WINDOW_HANDLE);
        }
        if enable {
            d.touchpad_registration.get_or_insert_with(|| std::sync::Arc::new(()));
        } else {
            d.touchpad_registration = None;
        }
    }
    if !enable {
        super::ptp298::on_window_touchpad_unregistered(h);
    }
    TRUE
}

/// Resolves the nearest live, enabled window in `hwnd`'s self-or-ancestor chain
/// currently registered via `NtUserRegisterPrecisionTouchpadWindow`.
pub(crate) fn registered_touchpad_window(hwnd: usize) -> Option<std::sync::Arc<window::Window>> {
    let mut cur = hwnd;
    for _ in 0..64 {
        if cur == 0 || cur == window::DESKTOP_HWND {
            break;
        }
        let w = window::get(cur)?;
        let (destroying, message_only, capable, parent) = {
            let d = w.data();
            (d.destroying, d.message_only, d.touchpad_registration.is_some(), d.parent)
        };
        if destroying || message_only {
            break;
        }
        if capable && window::effective_child_enabled(w.hwnd) {
            return Some(w);
        }
        if parent == cur {
            break;
        }
        cur = parent;
    }
    None
}

pub unsafe extern "win64" fn NtUserSetAdditionalForegroundBoostProcesses(
    hwnd: HWND,
    count: u32,
    processes: *const HANDLE,
) -> BOOL {
    if count > 32
        || (count == 0) != processes.is_null()
        || (count != 0
            && !crate::user32::guest::valid(processes as usize, count as usize * 8, false))
    {
        return failed(err::ERROR_INVALID_PARAMETER);
    }
    let Some(w) = window::get(hwnd as usize) else {
        return failed(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if window::GetAncestor(hwnd, 1) != window::GetDesktopWindow() {
        return failed(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    // The pseudo-handle has full access. A guest opened handle does not
    // retain PROCESS_SET_INFORMATION in this runtime. Never grant that
    // right implicitly or adjust a child host process's priority.
    for index in 0..count as usize {
        let h = processes.add(index).read_unaligned();
        if h == crate::handles::CURRENT_PROCESS {
            continue;
        }
        if crate::kernel32::process::is_self(h)
            || crate::handles::get_as::<crate::kernel32::process::ChildProcessObj>(h).is_some()
        {
            log::warn!("SetAdditionalForegroundBoostProcesses: PROCESS_SET_INFORMATION unavailable on opened handles");
            return failed(err::ERROR_ACCESS_DENIED);
        }
        return failed(err::ERROR_INVALID_HANDLE);
    }
    // The caller is already the window's owner. Listing it additional times
    // cannot raise its priority again. Keep only group membership, never a
    // borrowed handle. Replacing or clearing the group is all-or-nothing.
    let mut d = w.data();
    if d.destroying || d.parent != 0 || d.message_only {
        return failed(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    d.foreground_self = count != 0;
    TRUE
}

const WM_DROPOBJECT: u32 = 0x022a;
const WM_QUERYDROPOBJECT: u32 = 0x022b;
const WM_DRAGLOOP: u32 = 0x022d;
const WM_DRAGSELECT: u32 = 0x022e;
const WM_DRAGMOVE: u32 = 0x022f;
const WM_NCLBUTTONUP: u32 = 0x00a2;
const WM_CANCELMODE: u32 = 0x001f;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DropInfo {
    source: usize,
    sink: usize,
    format: u32,
    reserved: u32,
    data: usize,
    point: POINT,
    control: u32,
    reserved2: u32,
}
const _: () = assert!(std::mem::size_of::<DropInfo>() == 48);

fn local(hwnd: usize) -> bool {
    window::get(hwnd).is_some_and(|w| w.tid == crate::teb::thread_id() && !w.data().destroying)
}

// DROPSTRUCT lives for the synchronous callback only. No cross-thread sends,
// where an early ReplyMessage could allow a queued call to outlive it.
fn notify(hwnd: usize, code: u32, value: usize, info: &mut DropInfo) -> LRESULT {
    if !local(hwnd) {
        return 0;
    }
    message::send_message(hwnd, code, value, std::ptr::from_mut(info) as LPARAM)
}

unsafe fn query_target(parent: HWND, screen: POINT, info: &mut DropInfo, depth: u32) -> usize {
    if depth == 64 {
        return 0;
    }
    let desktop = parent as usize == window::DESKTOP_HWND;
    let mut client = screen;
    if !desktop
        && (!local(parent as usize)
            || window::IsWindowEnabled(parent) == FALSE
            || window::ScreenToClient(parent, &mut client) == FALSE)
    {
        return 0;
    }
    let child = window::ChildWindowFromPointEx(parent, client, 1); // CWP_SKIPINVISIBLE
    if !child.is_null() && child != parent {
        let target = query_target(child, screen, info, depth + 1);
        if target != 0 {
            return target;
        }
    }
    if desktop {
        return 0;
    }
    let nonclient = child.is_null();
    if nonclient {
        let mut rect = RECT::default();
        if window::GetWindowRect(parent, &mut rect) == FALSE || !rect.contains(screen.x, screen.y) {
            return 0;
        }
    }
    info.point = client;
    info.sink = parent as usize;
    let accepted = notify(
        parent as usize,
        WM_QUERYDROPOBJECT,
        nonclient as usize,
        info,
    );
    if accepted != 0 && local(parent as usize) {
        return parent as usize;
    }
    0
}

struct Drag {
    source: usize,
    cursor: usize,
}

impl Drop for Drag {
    fn drop(&mut self) {
        unsafe {
            if input::clear_capture_if(|owner, _| owner == self.source) != 0 && local(self.source) {
                message::send_message(self.source, wm::CAPTURECHANGED, 0, 0);
            }
            cursor::ShowCursor(FALSE);
            cursor::SetCursor(self.cursor);
        }
    }
}

impl Drag {
    fn active(&self) -> bool {
        input::capture_window() == self.source && local(self.source)
    }

    unsafe fn next(&self) -> Option<MSG> {
        let mut msg = MSG::default();
        loop {
            if !self.active() || input::async_down(0x1b) {
                return None;
            }
            // Do not swallow the application's unrelated keys or its quit.
            if message::PeekMessageW(&mut msg, null_mut(), wm::KEYDOWN, wm::SYSKEYDOWN, 0) != FALSE
                && (msg.message == wm::QUIT
                    || (matches!(msg.message, wm::KEYDOWN | wm::SYSKEYDOWN) && msg.wparam == 0x1b))
            {
                return None;
            }
            if message::PeekMessageW(
                &mut msg,
                self.source as HWND,
                WM_CANCELMODE,
                WM_CANCELMODE,
                0,
            ) != FALSE
            {
                return None;
            }
            if message::PeekMessageW(
                &mut msg,
                null_mut(),
                wm::MOUSEMOVE,
                wm::LBUTTONUP,
                message::PM_REMOVE,
            ) != FALSE
                || message::PeekMessageW(
                    &mut msg,
                    null_mut(),
                    WM_NCLBUTTONUP,
                    WM_NCLBUTTONUP,
                    message::PM_REMOVE,
                ) != FALSE
            {
                if msg.message == wm::QUIT {
                    message::PostQuitMessage(msg.wparam as i32);
                    return None;
                }
                return self.active().then_some(msg);
            }
            // No drag in progress and no pending button-up or motion packet.
            if !input::async_down(1) || !self.active() {
                return None;
            }
            let mask = message::QS_MOUSE | message::QS_KEY | message::QS_POSTMESSAGE;
            if message::MsgWaitForMultipleObjectsEx(0, null(), 50, mask, 0) == WAIT_FAILED {
                return None;
            }
        }
    }
}

pub unsafe extern "win64" fn NtUserDragObject(
    parent: HWND,
    hwnd: HWND,
    format: u32,
    data: usize,
    cursor: HANDLE,
) -> u32 {
    let source = hwnd as usize;
    let parent = if parent.is_null() {
        window::GetDesktopWindow()
    } else {
        parent
    };
    if !local(source) || (parent as usize != window::DESKTOP_HWND && !local(parent as usize)) {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    }
    let original = cursor::GetCursor();
    let allowed = if cursor.is_null() {
        original
    } else {
        cursor as usize
    };
    let denied = cursor::LoadCursorW(null_mut(), 32648 as LPCWSTR); // IDC_NO
    let mut info = DropInfo {
        source,
        format,
        data,
        ..DropInfo::default()
    };
    input::SetCapture(hwnd);
    if input::capture_window() != source {
        return 0;
    }
    cursor::ShowCursor(TRUE);
    let drag = Drag {
        source,
        cursor: original,
    };
    let mut selected = 0;
    while let Some(msg) = drag.next() {
        let mut previous = info;
        let mut point = POINT {
            x: msg.lparam as i16 as i32,
            y: (msg.lparam >> 16) as i16 as i32,
        };
        if msg.message != WM_NCLBUTTONUP
            && (msg.hwnd == 0 || window::ClientToScreen(msg.hwnd as HWND, &mut point) == FALSE)
        {
            point = msg.pt;
        }
        info.source = source;
        let target = query_target(parent, point, &mut info, 0);
        if !drag.active() {
            return 0;
        }
        info.sink = target;
        if target == 0 {
            info.point = point;
        }
        cursor::SetCursor(if target == 0 { denied } else { allowed });
        notify(source, WM_DRAGLOOP, (target != 0) as usize, &mut info);
        if !drag.active() {
            return 0;
        }
        if selected != target {
            if selected != 0 {
                notify(selected, WM_DRAGSELECT, 0, &mut previous);
            }
            selected = target;
            if target != 0 && drag.active() {
                notify(target, WM_DRAGSELECT, 1, &mut info);
            }
        } else if selected != 0 {
            notify(target, WM_DRAGMOVE, 0, &mut info);
        }
        if matches!(msg.message, wm::LBUTTONUP | WM_NCLBUTTONUP) {
            if !drag.active() || target == 0 {
                return 0;
            }
            drop(drag);
            if !local(source) {
                return 0;
            }
            info.sink = target;
            return notify(target, WM_DROPOBJECT, source, &mut info) as u32;
        }
    }
    if selected != 0 {
        notify(selected, WM_DRAGSELECT, 0, &mut info);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{register_typed_host_wndproc, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W};

    #[test]
    fn registration_is_window_local_and_foreground_group_is_transactional() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        unsafe {
            let h = window::create_virtual_dialog_hwnd(
                "KmtInputGroupTest",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let hwnd = h as HWND;
            let w = window::get(h).unwrap();
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(hwnd, TRUE), TRUE);
            assert!(w.data().touchpad_registration.is_some());
            assert!(!touchpad_thread());
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(hwnd, FALSE), TRUE);
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(hwnd, FALSE), TRUE);
            assert!(w.data().touchpad_registration.is_none());
            let group = NtUserSetAdditionalForegroundBoostProcesses;
            assert_eq!(group(hwnd, 1, null()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut raw = [0xffu8; 32 * 8 + 1];
            let members = raw.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(group(hwnd, 33, members), FALSE);
            assert_eq!(group(hwnd, 32, members), TRUE);
            assert!(w.data().foreground_self);
            members.add(1).write_unaligned(null_mut());
            assert_eq!(group(hwnd, 2, members), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert!(w.data().foreground_self);
            assert_eq!(group(hwnd, 0, null()), TRUE);
            assert!(!w.data().foreground_self);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(group(hwnd, 0, null()), FALSE);
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(hwnd, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
        }
    }

    #[test]
    fn precision_touchpad_window_requires_same_thread_and_resolves_registered_target() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        unsafe {
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(null_mut(), TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
            assert_eq!(
                NtUserRegisterPrecisionTouchpadWindow(window::DESKTOP_HWND as HWND, TRUE),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

            let h = window::create_virtual_dialog_hwnd(
                "PtpSameThreadTest",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let hwnd = h as HWND;
            let w = window::get(h).unwrap();

            assert!(registered_touchpad_window(h).is_none());
            crate::teb::set_last_error(0x2a3d_0001);
            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(hwnd, TRUE), TRUE);
            assert_eq!(crate::teb::last_error(), 0x2a3d_0001);
            assert!(w.data().touchpad_registration.is_some());
            assert_eq!(registered_touchpad_window(h).map(|t| t.hwnd), Some(h));

            // Foreign thread cannot unregister or register another thread's window.
            let foreign = std::thread::spawn(move || {
                let h_foreign = h as HWND;
                let r_off = NtUserRegisterPrecisionTouchpadWindow(h_foreign, FALSE);
                let e_off = crate::teb::last_error();
                let r_on = NtUserRegisterPrecisionTouchpadWindow(h_foreign, TRUE);
                let e_on = crate::teb::last_error();
                (r_off, e_off, r_on, e_on)
            })
            .join()
            .unwrap();
            assert_eq!(
                foreign,
                (
                    FALSE,
                    err::ERROR_ACCESS_DENIED,
                    FALSE,
                    err::ERROR_ACCESS_DENIED,
                )
            );
            assert!(w.data().touchpad_registration.is_some());

            assert_eq!(NtUserRegisterPrecisionTouchpadWindow(hwnd, FALSE), TRUE);
            assert!(w.data().touchpad_registration.is_none());
            assert!(registered_touchpad_window(h).is_none());

            // Foreign thread cannot register an unregistered window either.
            let foreign_on = std::thread::spawn(move || {
                let r = NtUserRegisterPrecisionTouchpadWindow(h as HWND, TRUE);
                (r, crate::teb::last_error())
            })
            .join()
            .unwrap();
            assert_eq!(foreign_on, (FALSE, err::ERROR_ACCESS_DENIED));
            assert!(w.data().touchpad_registration.is_none());

            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
    }

    thread_local! {
        static RECORD: Cell<u32> = const { Cell::new(0) };
    }

    unsafe extern "win64" fn drops(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
        if !matches!(
            msg,
            WM_QUERYDROPOBJECT | WM_DRAGLOOP | WM_DRAGSELECT | WM_DRAGMOVE | WM_DROPOBJECT
        ) {
            return 0;
        }
        let p = lp as *mut DropInfo;
        let mut value = p.read_unaligned();
        if value.source != hwnd as usize
            || value.sink != hwnd as usize
            || value.data != 0xfade_1234_0000_eeee
            || value.format != 0x8002
            || value.point != (POINT { x: 7, y: 10 })
        {
            return 0;
        }
        match msg {
            WM_QUERYDROPOBJECT if wp == 0 => {
                value.control = 0xbaba;
                p.write_unaligned(value);
                RECORD.set(RECORD.get() | 1);
                1
            }
            WM_DRAGLOOP if wp == 1 => {
                RECORD.set(RECORD.get() | 2);
                0
            }
            WM_DRAGSELECT if wp == 1 => {
                RECORD.set(RECORD.get() | 4);
                0
            }
            WM_DRAGMOVE => {
                RECORD.set(RECORD.get() | 8);
                0
            }
            WM_DROPOBJECT
                if wp == hwnd as usize
                    && input::GetCapture().is_null()
                    && value.control == 0xbaba =>
            {
                RECORD.set(RECORD.get() | 16);
                0xface_cafe
            }
            _ => 0,
        }
    }

    #[test]
    fn drag_dispatches_win64_data_and_releases_capture_before_drop() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        unsafe {
            RECORD.set(0);
            let h = window::create_virtual_dialog_hwnd(
                "Win32uLegacyDrop",
                "",
                0,
                register_typed_host_wndproc(drops),
            );
            let hwnd = h as HWND;
            let prior = cursor::GetCursor();
            assert_eq!(message::post_message(h, wm::MOUSEMOVE, 1, 0x000a0007), TRUE);
            assert_eq!(message::post_message(h, wm::LBUTTONUP, 0, 0x000a0007), TRUE);
            assert_eq!(
                NtUserDragObject(hwnd, hwnd, 0x8002, 0xfade_1234_0000_eeee, null_mut()),
                0xface_cafe
            );
            assert_eq!(RECORD.get(), 31);
            assert_eq!(cursor::GetCursor(), prior);
            assert!(input::GetCapture().is_null());
            assert_eq!(message::post_message(h, wm::LBUTTONUP, 0, 0x80008000), TRUE);
            assert_eq!(NtUserDragObject(hwnd, hwnd, 0x8002, 0, null_mut()), 0);
            assert!(input::GetCapture().is_null());
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(NtUserDragObject(hwnd, hwnd, 0, 0, null_mut()), 0);
        }
    }
}
