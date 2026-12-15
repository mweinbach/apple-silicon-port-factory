//! Virtual desktop shell state adapted from Wine 12.0-rc2
//! dlls/win32u/window.c, server/window.c and dlls/user32/desktop.c.
//! Copyright 1993, 1994, 2001 Alexandre Julliard. LGPL-2.1-or-later.

use super::*;
use crate::misc::gdi32 as gdi;

const ACCESS_DENIED: u32 = 5;
const HSHELL_WINDOWCREATED: WPARAM = 1;
const HSHELL_WINDOWDESTROYED: WPARAM = 2;
const HSHELL_WINDOWACTIVATED: WPARAM = 4;
const HSHELL_REDRAW: WPARAM = 6;
const HSHELL_FLASH: WPARAM = 0x8006;

// GetThreadDesktop currently exposes a single virtual desktop. These slots
// refer exclusively to runtime window handles, never to the host desktop.
#[derive(Default)]
pub(super) struct Shell {
    shell: usize,
    boosted_at: Option<std::time::Instant>,
    list_view: usize,
    progman: usize,
    taskman: usize,
    change_notify: usize,
    setting_shell: bool,
    listeners: Vec<usize>,
    hook_message: u32,
    ghost_to_hung: HashMap<usize, usize>,
    hung_to_ghost: HashMap<usize, usize>,
}

impl Shell {
    pub(super) fn forget(&mut self, hwnd: usize) {
        if self.shell == hwnd {
            self.boosted_at = None;
            crate::user32::cursor::set_shell_clip(1, Vec::new());
        }
        self.listeners.retain(|&h| h != hwnd);
        if self.change_notify == hwnd {
            crate::misc::windows_storage::globals::publish_notify_window(0);
        }
        for slot in [
            &mut self.shell,
            &mut self.list_view,
            &mut self.progman,
            &mut self.taskman,
            &mut self.change_notify,
        ] {
            if *slot == hwnd {
                *slot = 0;
            }
        }
        if let Some(hung) = self.ghost_to_hung.remove(&hwnd) {
            self.hung_to_ghost.remove(&hung);
        }
        if let Some(ghost) = self.hung_to_ghost.remove(&hwnd) {
            self.ghost_to_hung.remove(&ghost);
        }
    }
}

// Microsoft Learn, RegisterShellHookWindow: the receiver uses the
// registered SHELLHOOK message, not a WH_SHELL callback. Dispatch applies
// exclusively to the runtime's own desktop and its guest window queues.
pub unsafe extern "win64" fn RegisterShellHookWindow(hwnd: HWND) -> BOOL {
    let h = hwnd as usize;
    let Some(w) = require(h) else { return FALSE };
    if w.data().destroying {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let mut message = table().read().unwrap().desktop.hook_message;
    if message == 0 {
        let name = crate::strings::to_wide_z("SHELLHOOK");
        message = misc::RegisterWindowMessageW(name.as_ptr());
        if message == 0 {
            return FALSE;
        }
    }
    let mut t = table().write().unwrap();
    if !t.map.contains_key(&h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let shell = &mut t.desktop;
    shell.hook_message = message;
    if !shell.listeners.contains(&h) {
        if shell.listeners.try_reserve(1).is_err() {
            set_error(8); // ERROR_NOT_ENOUGH_MEMORY
            return FALSE;
        }
        shell.listeners.push(h);
    }
    TRUE
}

pub unsafe extern "win64" fn DeregisterShellHookWindow(hwnd: HWND) -> BOOL {
    let h = hwnd as usize;
    let mut t = table().write().unwrap();
    if !t.map.contains_key(&h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let Some(index) = t.desktop.listeners.iter().position(|&v| v == h) else {
        return FALSE;
    };
    t.desktop.listeners.remove(index);
    TRUE
}

fn publish(event: WPARAM, hwnd: usize) {
    let (message, listeners) = {
        let t = table().read().unwrap();
        if t.desktop.listeners.is_empty() {
            return;
        }
        (t.desktop.hook_message, t.desktop.listeners.clone())
    };
    let saved = crate::teb::last_error();
    for listener in listeners {
        message::post_message(listener, message, event, hwnd as LPARAM);
    }
    set_error(saved);
}

pub(super) fn created(w: &Window) {
    {
        let mut d = w.data();
        if !is_top_level(&d) || d.owner != 0 || d.destroying || d.shell_announced {
            return;
        }
        d.shell_announced = true;
    }
    publish(HSHELL_WINDOWCREATED, w.hwnd);
    // ShowWindow can already have activated this window during creation.
    if super::super::input::active_window() == w.hwnd {
        publish(HSHELL_WINDOWACTIVATED, w.hwnd);
    }
}

pub(super) fn destroyed(w: &Window) {
    let announced = std::mem::take(&mut w.data().shell_announced);
    if announced {
        publish(HSHELL_WINDOWDESTROYED, w.hwnd);
    }
}

pub(super) fn redraw(w: &Window) {
    let (announced, caption) = {
        let d = w.data();
        (
            d.shell_announced,
            d.style & ws::CAPTION == ws::CAPTION && !d.destroying,
        )
    };
    if caption {
        invalidate_frame(w.hwnd);
    }
    if announced {
        publish(HSHELL_REDRAW, w.hwnd);
    }
}

pub(super) fn flash(w: &Window, flags: u32) {
    let event = {
        let mut d = w.data();
        if !d.shell_announced {
            return;
        }
        if flags & FLASHW_TRAY != 0 {
            d.shell_flashing = true;
            HSHELL_FLASH
        } else if flags == FLASHW_STOP && std::mem::take(&mut d.shell_flashing) {
            HSHELL_REDRAW
        } else {
            return;
        }
    };
    publish(event, w.hwnd);
}

// Keep popup history independent of shell hook subscriptions. Wine's
// make_window_active records the deepest active popup for every owner.
// Never leave our process table or hold two window locks at once.
pub(in crate::user32) fn remember_active_popup(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    let t = table().read().unwrap();
    let mut current = hwnd;
    // A corrupt owner cycle cannot exceed the number of live windows.
    for _ in 0..t.map.len() {
        let Some(w) = t.map.get(&current) else { break };
        let mut data = w.data();
        if !is_top_level(&data) || data.destroying {
            break;
        }
        data.last_active_popup = hwnd;
        current = data.owner;
        if current == 0 || current == hwnd {
            break;
        }
    }
}

pub(in crate::user32) fn last_active_popup(hwnd: HWND) -> HWND {
    if !desktop_handle_allowed(hwnd as usize) { return std::ptr::null_mut(); }
    if hwnd as usize == DESKTOP_HWND {
        return hwnd;
    }
    let Some(w) = require(hwnd as usize) else {
        return hwnd;
    };
    let popup = w.data().last_active_popup;
    // HWND allocation is monotonic. Destruction invalidates the remembered
    // handle without requiring a scan over every other window on teardown.
    if popup != hwnd as usize && exists(popup) {
        popup as HWND
    } else {
        hwnd
    }
}

pub(in crate::user32) fn notify_shell_activation(hwnd: usize) {
    if get(hwnd).is_some_and(|w| w.data().shell_announced)
        && super::super::input::active_window() == hwnd
    {
        publish(HSHELL_WINDOWACTIVATED, hwnd);
    }
}

pub unsafe extern "win64" fn GetShellWindow() -> HWND {
    table().read().unwrap().desktop.shell as HWND
}

pub(crate) fn publish_shell_clip(owner: &Window, rotation: u32, regions: Vec<RECT>) -> bool {
    let t = table().read().unwrap();
    let Some(live) = t.map.get(&t.desktop.shell) else { return false };
    if !std::ptr::eq(&**live, owner) || live.data().destroying {
        return false;
    }
    crate::user32::cursor::set_shell_clip(rotation, regions);
    true
}

/// Under the registration lock, apply the shell boost source for this guest.
/// win32kfull 26100.863 OnDaemonTimer (0x1f37d0) expires it after 5 seconds.
/// Expiry is lazy: deboost never clears the last foreground PID.
pub(crate) fn set_shell_boost(enable: bool, console: bool) -> bool {
    let mut t = table().write().unwrap();
    let Some(w) = t.map.get(&t.desktop.shell) else { return false };
    if w.data().destroying {
        return false;
    }
    let now = std::time::Instant::now();
    let was_active = t.desktop.boosted_at.is_some_and(|start| {
        now.duration_since(start) < std::time::Duration::from_secs(5)
    });
    t.desktop.boosted_at = enable.then_some(now);
    if console && enable && !was_active {
        crate::teb::publish_console_foreground(std::process::id());
    }
    true
}

// PHNT ntuser.h: SetShellChangeNotifyWindow forwards to
// NtUserSetShellChangeNotifyHWND. GetShellChangeNotifyWindow reads the
// same desktop slot. This is distinct from subscription IDs in shell32.
pub unsafe extern "win64" fn GetShellChangeNotifyWindow() -> HWND {
    table().read().unwrap().desktop.change_notify as HWND
}

/// Repair the writable Storage cache only if this worker still owns
/// the desktop slot. Hold the window table through publication so that
/// destruction cannot leave a stale HWND in the cache.
pub(crate) fn refresh_notify_worker(hwnd: usize, tid: u32, proc: usize) -> bool {
    let t = table().read().unwrap();
    let Some(w) = t.map.get(&hwnd) else { return false };
    let data = w.data();
    if t.desktop.change_notify != hwnd || w.tid != tid || data.destroying || data.wndproc != proc {
        return false;
    }
    crate::misc::windows_storage::globals::publish_notify_window(hwnd);
    true
}

pub unsafe extern "win64" fn SetShellChangeNotifyWindow(hwnd: HWND) -> BOOL {
    let mut t = table().write().unwrap();
    let Some(window) = t.map.get(&(hwnd as usize)) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let tid = crate::teb::thread_id();
    if window.tid != tid
        || t.map.get(&t.desktop.change_notify).is_some_and(|prev| prev.tid != tid)
    {
        set_error(ACCESS_DENIED);
        return FALSE;
    }
    t.desktop.change_notify = hwnd as usize;
    crate::misc::windows_storage::globals::publish_notify_window(hwnd as usize);
    TRUE
}

pub unsafe extern "win64" fn GetProgmanWindow() -> HWND {
    table().read().unwrap().desktop.progman as HWND
}

pub unsafe extern "win64" fn GetTaskmanWindow() -> HWND {
    table().read().unwrap().desktop.taskman as HWND
}

fn set_manager(hwnd: HWND, slot: fn(&mut Shell) -> &mut usize) -> HWND {
    let mut t = table().write().unwrap();
    if !hwnd.is_null() {
        if *slot(&mut t.desktop) != 0 {
            set_error(ACCESS_DENIED);
            return std::ptr::null_mut();
        }
        if !t.map.contains_key(&(hwnd as usize)) {
            set_error(e::INVALID_WINDOW_HANDLE);
            return std::ptr::null_mut();
        }
    }
    *slot(&mut t.desktop) = hwnd as usize;
    hwnd
}

pub unsafe extern "win64" fn SetProgmanWindow(hwnd: HWND) -> HWND {
    set_manager(hwnd, |d| &mut d.progman)
}

pub unsafe extern "win64" fn SetTaskmanWindow(hwnd: HWND) -> HWND {
    set_manager(hwnd, |d| &mut d.taskman)
}

pub unsafe extern "win64" fn SetShellWindow(hwnd: HWND) -> BOOL {
    SetShellWindowEx(hwnd, hwnd)
}

pub unsafe extern "win64" fn SetShellWindowEx(shell: HWND, list_view: HWND) -> BOOL {
    let Some(window) = require(shell as usize) else {
        return FALSE;
    };
    if window.data().topmost {
        return FALSE;
    }
    let separate = !list_view.is_null() && list_view != shell;
    if separate {
        let Some(view) = require(list_view as usize) else {
            return FALSE;
        };
        if view.data().topmost {
            return FALSE;
        }
    }
    {
        let mut t = table().write().unwrap();
        if t.desktop.setting_shell
            || t.desktop.shell != 0
            || (!list_view.is_null() && t.desktop.list_view != 0)
        {
            return FALSE;
        }
        t.desktop.setting_shell = true;
    }
    // SetWindowPos can synchronously reenter this function or destroy the
    // requested HWND. Reserve the operation and publish both slots together
    // only after the last callback returns.
    let lower = |h| {
        SetWindowPos(
            h,
            HWND_BOTTOM as HWND,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        ) != FALSE
    };
    let ok = (!separate || lower(list_view)) && lower(shell);
    let mut t = table().write().unwrap();
    t.desktop.setting_shell = false;
    if !ok
        || !t.map.contains_key(&(shell as usize))
        || (separate && !t.map.contains_key(&(list_view as usize)))
    {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    t.desktop.shell = shell as usize;
    t.desktop.list_view = list_view as usize;
    // Publish the shell and its single-use key under the same table lock.
    crate::misc::win32u::on_shell_window_set(&window);
    TRUE
}

pub unsafe extern "win64" fn PaintDesktop(hdc: usize) -> BOOL {
    if let Some(w) = get(gdi::dc_window_handle(hdc)) {
        if !drawing::ensure_target(&w, hdc) {
            return FALSE;
        }
    } else if !matches!(
        gdi::dc_present_target(hdc),
        Some(gdi::DcPresentTarget::MemoryBitmap { .. })
    ) {
        set_error(6); // ERROR_INVALID_HANDLE
        return FALSE;
    }
    // The guest desktop uses a solid color behind its optional centered bitmap.
    let mut client = RECT::default();
    if GetClientRect(GetDesktopWindow(), &mut client) == FALSE {
        return FALSE;
    }
    let brush = misc::GetSysColorBrush(1);
    if brush == 0 {
        return FALSE;
    }
    if misc::FillRect(hdc, &client, brush) == FALSE {
        return FALSE;
    }
    misc::paint_wallpaper(hdc, client)
}

// user32.spec #2005 (NONAME), NtUserSetChildWindowNoActivate.
// Marks a WS_CHILD window so guest WM_MOUSEACTIVATE returns MA_NOACTIVATE
// instead of activating the parent/top-level window.
pub(crate) unsafe extern "win64" fn set_child_window_no_activate(hwnd: HWND) -> BOOL {
    let Some(w) = require(hwnd as usize) else {
        return FALSE;
    };
    let mut d = w.data();
    if d.style & ws::CHILD == 0 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    d.child_no_activate = true;
    TRUE
}

// Shared ghost <-> hung window pairing (NtUserRegisterGhostWindow,
// NtUserHungWindowFromGhostWindow, NtUserGhostWindowFromHungWindow).
// Cleaned up automatically in Shell::forget when either window is destroyed.
pub(crate) unsafe fn register_ghost_window(ghost: HWND, hung: HWND) -> BOOL {
    let (g, h) = (ghost as usize, hung as usize);
    let mut t = table().write().unwrap();
    if !t.map.contains_key(&g) || !t.map.contains_key(&h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if g == h {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if misc::is_process_windows_ghosting_disabled() {
        set_error(ACCESS_DENIED);
        return FALSE;
    }
    if let Some(prev_h) = t.desktop.ghost_to_hung.remove(&g) {
        t.desktop.hung_to_ghost.remove(&prev_h);
    }
    if let Some(prev_g) = t.desktop.hung_to_ghost.remove(&h) {
        t.desktop.ghost_to_hung.remove(&prev_g);
    }
    t.desktop.ghost_to_hung.insert(g, h);
    t.desktop.hung_to_ghost.insert(h, g);
    TRUE
}

pub(crate) unsafe fn hung_window_from_ghost(ghost: HWND) -> HWND {
    let g = ghost as usize;
    let t = table().read().unwrap();
    if !t.map.contains_key(&g) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return std::ptr::null_mut();
    }
    t.desktop.ghost_to_hung.get(&g).copied().unwrap_or(0) as HWND
}

pub(crate) unsafe fn ghost_window_from_hung(hung: HWND) -> HWND {
    let h = hung as usize;
    let t = table().read().unwrap();
    if !t.map.contains_key(&h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return std::ptr::null_mut();
    }
    t.desktop.hung_to_ghost.get(&h).copied().unwrap_or(0) as HWND
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn child_window_no_activate_validates_child_and_suppresses_mouseactivate() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(set_child_window_no_activate(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            let class = [83u16, 84, 65, 84, 73, 67, 0];
            let parent = CreateWindowExW(
                0,
                class.as_ptr(),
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
            let child = CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                ws::CHILD,
                4,
                4,
                40,
                20,
                parent,
                0,
                null_mut(),
                null_mut(),
            );
            let grandchild = CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                ws::CHILD,
                2,
                2,
                10,
                10,
                child,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!parent.is_null() && !child.is_null() && !grandchild.is_null());

            // Top-level windows are rejected.
            assert_eq!(set_child_window_no_activate(parent), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(send_message(child as usize, wm::MOUSEACTIVATE, parent as usize, 1), 1);

            assert_eq!(set_child_window_no_activate(child), TRUE);
            assert!(is_child_no_activate(child as usize));
            assert!(is_child_no_activate(grandchild as usize));
            assert!(!is_child_no_activate(parent as usize));
            assert_eq!(send_message(child as usize, wm::MOUSEACTIVATE, parent as usize, 1), 3);
            assert_eq!(send_message(grandchild as usize, wm::MOUSEACTIVATE, parent as usize, 1), 3);

            assert_eq!(DestroyWindow(parent), TRUE);
            assert_eq!(set_child_window_no_activate(child), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        }
    }
}
