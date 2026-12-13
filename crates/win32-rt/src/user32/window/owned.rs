//! Owned popup visibility, title, and icon state. Adapted from Wine 12.0-rc2
//! dlls/user32/win.c and dlls/win32u/{window,defwnd}.c.
//! Copyright 1993, 1994, 1996 Alexandre Julliard, 1995 Alex Korobka,
//! 2022 Jacek Caban for CodeWeavers. LGPL-2.1-or-later.

use super::*;

const SW_PARENTCLOSING: LPARAM = 1;
const SW_PARENTOPENING: LPARAM = 3;

pub unsafe extern "win64" fn AnyPopup() -> BOOL {
    top_level_windows().into_iter().any(|hwnd| {
        get(hwnd).is_some_and(|w| {
            let d = w.data();
            d.visible && d.owner != 0
        })
    }) as BOOL
}

pub unsafe extern "win64" fn ShowOwnedPopups(owner: HWND, show: BOOL) -> BOOL {
    if require(owner as usize).is_none() {
        return FALSE;
    }
    // Work back to front. The popup's WndProc can consume WM_SHOWWINDOW
    // without calling DefWindowProc, or destroy other windows on this list.
    for hwnd in top_level_windows().into_iter().rev() {
        let Some(w) = get(hwnd) else { continue };
        let notify = {
            let d = w.data();
            d.owner == owner as usize
                && if show != 0 {
                    d.hidden_by_owner
                } else {
                    d.visible
                }
        };
        if notify {
            let reason = if show != 0 {
                SW_PARENTOPENING
            } else {
                SW_PARENTCLOSING
            };
            send_message(hwnd, wm::SHOWWINDOW, usize::from(show != 0), reason);
        }
    }
    TRUE
}

pub(in crate::user32) unsafe fn default_show_window(
    hwnd: usize,
    show: WPARAM,
    reason: LPARAM,
) -> LRESULT {
    if reason == 0 {
        return 0; // ShowWindow already drives this change.
    }
    let Some(w) = get(hwnd) else { return 0 };
    let show = show != 0;
    {
        let mut d = w.data();
        if d.owner == 0 || show == d.visible || (show && !d.hidden_by_owner) {
            return 0;
        }
        d.hidden_by_owner = !show;
    }
    ShowWindow(hwnd as HWND, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
    0
}

pub unsafe extern "win64" fn OpenIcon(hwnd: HWND) -> BOOL {
    if IsIconic(hwnd) == FALSE {
        return FALSE;
    }
    ShowWindow(hwnd, SW_SHOWNORMAL);
    TRUE
}

pub unsafe extern "win64" fn SwitchToThisWindow(hwnd: HWND, _alt_tab: BOOL) {
    if IsIconic(hwnd) != FALSE {
        ShowWindow(hwnd, SW_RESTORE);
    } else {
        BringWindowToTop(hwnd);
    }
}

pub unsafe extern "win64" fn InternalGetWindowText(hwnd: HWND, text: LPWSTR, count: i32) -> i32 {
    if !desktop_handle_allowed(hwnd as usize) { return 0; }
    if count <= 0 {
        return 0;
    }
    // Read the stored UTF-16 code units without messaging even a local
    // subclass. A truncation may split a surrogate pair.
    let stored = if hwnd as usize == DESKTOP_HWND {
        Vec::new()
    } else if let Some(text) = internal_text(hwnd as usize) {
        text
    } else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    };
    let len = stored
        .iter()
        .take(count as usize - 1)
        .take_while(|&&ch| ch != 0)
        .count();
    if !guest_buffer(text, len + 1, true) {
        return 0;
    }
    std::ptr::copy_nonoverlapping(stored.as_ptr().cast::<u8>(), text.cast::<u8>(), len * 2);
    text.add(len).write_unaligned(0);
    len as i32
}

#[derive(Default)]
pub(super) struct WindowIcons {
    // Explicit window and class icons are always borrowed.
    big: usize,
    small: usize,
    // Only this automatically scaled copy belongs to the window.
    derived: usize,
}

impl WindowIcons {
    fn small_or_derived(&self) -> usize {
        if self.small != 0 {
            self.small
        } else if self.derived != 0 {
            self.derived
        } else {
            // If the resize could not allocate a copy, keep a borrowed
            // reference to the original rather than losing it.
            self.big
        }
    }
}

impl Drop for WindowIcons {
    fn drop(&mut self) {
        if self.derived != 0 {
            unsafe { cursor::DestroyIcon(self.derived) };
        }
    }
}

pub(in crate::user32) fn default_get_icon(hwnd: usize, kind: WPARAM) -> LRESULT {
    let Some(w) = get(hwnd) else { return 0 };
    let d = w.data();
    let icon = match kind {
        0 => d.icons.small,
        1 => d.icons.big,
        2 => d.icons.small_or_derived(),
        _ => 0,
    };
    icon as LRESULT
}

pub(in crate::user32) unsafe fn default_set_icon(
    hwnd: usize,
    kind: WPARAM,
    icon: LPARAM,
) -> LRESULT {
    let Some(w) = get(hwnd) else { return 0 };
    let icon = icon as usize;
    let (old, discard, source) = {
        let mut d = w.data();
        let icons = &mut d.icons;
        let old = match kind {
            0 => std::mem::replace(&mut icons.small, icon),
            1 => std::mem::replace(&mut icons.big, icon),
            _ => return 0,
        };
        if kind == 0 && old == 0 && icon == 0 {
            return 0;
        }
        let discard = std::mem::take(&mut icons.derived);
        let source = if icons.small == 0 { icons.big } else { 0 };
        (old, discard, source)
    };
    if source != 0 {
        let copy = cursor::copy_icon_resized(
            source,
            misc::GetSystemMetrics(49),
            misc::GetSystemMetrics(50),
        );
        if copy != 0 {
            // Decode and allocate outside the HWND lock. A concurrent
            // replacement takes precedence over this derived small icon.
            let installed = {
                let mut d = w.data();
                let icons = &mut d.icons;
                if icons.big == source && icons.small == 0 && icons.derived == 0 {
                    icons.derived = copy;
                    true
                } else {
                    false
                }
            };
            if !installed {
                cursor::DestroyIcon(copy);
            }
        }
    }
    if discard != 0 && discard != icon {
        cursor::DestroyIcon(discard);
    }
    if old != icon {
        desktop::redraw(&w);
    }
    old as LRESULT
}

pub unsafe extern "win64" fn InternalGetWindowIcon(hwnd: HWND, kind: u32) -> usize {
    if !desktop_handle_allowed(hwnd as usize) { return 0; }
    if hwnd as usize == DESKTOP_HWND {
        return 0;
    }
    let Some(w) = require(hwnd as usize) else {
        return 0;
    };
    let mut icon = {
        let d = w.data();
        match kind {
            1 => d.icons.big,
            0 | 2 => d.icons.small_or_derived(),
            _ => {
                set_error(e::INVALID_PARAMETER);
                return 0;
            }
        }
    };
    if icon == 0 && kind != 1 {
        icon = w.class.icon_sm.load(Ordering::Relaxed);
    }
    if icon == 0 {
        icon = w.class.icon.load(Ordering::Relaxed);
    }
    if icon == 0 {
        icon = cursor::LoadIconW(std::ptr::null_mut(), 32512usize as LPCWSTR); // IDI_APPLICATION
    }
    // The caller owns the returned copy, even for class and stock icons.
    cursor::CopyIcon(icon)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TITLEBARINFO {
    pub size: u32,
    pub rect: RECT,
    pub state: [u32; 6],
}

const _: () = assert!(std::mem::size_of::<TITLEBARINFO>() == 44);

unsafe fn title_rect(mut r: RECT, style: u32, exstyle: u32) -> RECT {
    let mut inset = if style & ws::THICKFRAME != 0 && style & ws::CAPTION != ws::DLGFRAME {
        misc::GetSystemMetrics(32) // SM_CXFRAME
    } else if exstyle & ws::EX_DLGMODALFRAME != 0
        || style & (ws::DLGFRAME | ws::THICKFRAME) == ws::DLGFRAME
    {
        misc::GetSystemMetrics(7) // SM_CXDLGFRAME
    } else if style & ws::BORDER != 0 || style & (ws::CHILD | ws::POPUP) == 0 {
        misc::GetSystemMetrics(5) // SM_CXBORDER
    } else {
        0
    };
    const EX_MDICHILD: u32 = 0x40;
    if style & ws::CHILD != 0 && exstyle & EX_MDICHILD == 0 {
        if exstyle & ws::EX_CLIENTEDGE != 0 {
            inset += misc::GetSystemMetrics(45);
        }
        if exstyle & ws::EX_STATICEDGE != 0 {
            inset += misc::GetSystemMetrics(5);
        }
    }
    r.left = r.left.saturating_add(inset);
    r.top = r.top.saturating_add(inset);
    r.right = r.right.saturating_sub(inset);
    let height = if exstyle & ws::EX_TOOLWINDOW != 0 {
        misc::GetSystemMetrics(51) // SM_CYSMCAPTION
    } else {
        r.left = r.left.saturating_add(misc::GetSystemMetrics(30)); // SM_CXSIZE
        misc::GetSystemMetrics(4) // SM_CYCAPTION
    };
    r.bottom = r.top.saturating_add(height);
    r
}

pub unsafe extern "win64" fn GetTitleBarInfo(hwnd: HWND, out: *mut TITLEBARINFO) -> BOOL {
    const FOCUSABLE: u32 = 0x0010_0000;
    const INVISIBLE: u32 = 0x8000;
    const UNAVAILABLE: u32 = 1;
    const EX_CONTEXTHELP: u32 = 0x400;
    const CS_NOCLOSE: u32 = 0x200;
    let size = std::mem::size_of::<TITLEBARINFO>() as u32;
    if !guest_buffer(out.cast::<u32>(), 1, false) {
        return FALSE;
    }
    if out.cast::<u32>().read_unaligned() != size {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let Some(w) = require(hwnd as usize) else {
        return FALSE;
    };
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    let (style, exstyle) = {
        let d = w.data();
        (d.style, d.exstyle)
    };
    let Some(window) = window_rect_screen(w.hwnd) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let rect = title_rect(window, style, exstyle);
    let mut state = [FOCUSABLE, 0, 0, 0, 0, 0];
    if style & ws::CAPTION == 0 {
        state[0] |= INVISIBLE;
    } else {
        state[1] = INVISIBLE;
        if style & ws::SYSMENU == 0 {
            state[2..].fill(INVISIBLE);
        } else {
            if style & (ws::MINIMIZEBOX | ws::MAXIMIZEBOX) == 0 {
                state[2] = INVISIBLE;
                state[3] = INVISIBLE;
            } else if style & ws::MINIMIZEBOX == 0 {
                state[2] = UNAVAILABLE;
            } else if style & ws::MAXIMIZEBOX == 0 {
                state[3] = UNAVAILABLE;
            }
            if exstyle & EX_CONTEXTHELP == 0 {
                state[4] = INVISIBLE;
            }
            if w.class.style.load(Ordering::Relaxed) & CS_NOCLOSE != 0 {
                state[5] = UNAVAILABLE;
            }
        }
    }
    out.write_unaligned(TITLEBARINFO { size, rect, state });
    TRUE
}
