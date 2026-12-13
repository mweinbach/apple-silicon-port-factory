//! Pointer tracking, list navigation and keyboard owner callbacks.
//! Adapted from Wine 12.0-rc2 dlls/user32/listbox.c.
//! Copyright 1996 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const WANT_KEYBOARD_INPUT: u32 = 0x400;
pub(super) const WM_SYSTIMER: u32 = 0x0118;
pub(super) const WM_CANCELMODE: u32 = 0x001f;
pub(super) const TIMER: usize = 2;
const SHIFT: usize = 4;
const CONTROL: usize = 8;

#[derive(Clone, Copy)]
pub(super) struct Drag {
    point: LPARAM,
    direction: i32,
    select: bool,
    additive: bool,
}

impl List {
    fn move_selection(&mut self, index: i32, width: i32, height: i32, modifiers: usize, click: bool) -> bool {
        if self.style & NOSEL != 0 || !(0..self.count()).contains(&index) {
            return false;
        }
        if !self.multi() {
            self.anchor = index;
            self.choose(index, width, height);
            return true;
        }
        let control = modifiers & CONTROL != 0;
        let extend = modifiers & SHIFT != 0 && self.style & EXTENDED != 0;
        if self.anchor < 0 {
            self.anchor = self.focus;
        }
        if !extend && (!control || click) {
            self.anchor = index;
        }
        self.focus = index;
        self.keep_visible(index, width, height, true);
        if self.style & EXTENDED != 0 && (!control || extend) {
            if !control {
                self.select_range(0, -1, false);
            }
            self.select_range(index.min(self.anchor), index.max(self.anchor), true);
        } else if click {
            self.select_range(index, index, !self.selected(index));
        }
        true
    }

    fn drag_to(&mut self, point: LPARAM, width: i32, height: i32) -> Option<(bool, bool)> {
        let mut drag = self.drag?;
        let old_timer = drag.direction != 0;
        let (x, y) = (point as i16 as i32, (point >> 16) as i16 as i32);
        let page = self.page(height);
        let columns = self.style & MULTICOLUMN != 0;
        let (pos, edge) = if columns { (x, width) } else { (y, height) };
        let direction = if pos < 0 {
            -1
        } else if pos >= edge {
            1
        } else {
            0
        };
        let (mut index, _) = self.hit(x, y, width, height);
        if direction != 0 {
            let stride = if columns { page } else { 1 };
            self.top = self
                .top
                .saturating_add(direction * stride)
                .clamp(0, self.max_top(width, height));
            index = self.hit(x, y, width, height).0;
        }
        drag.point = point;
        drag.direction = match direction {
            -1 if self.top > 0 => -1,
            1 if self.top < self.max_top(width, height) => 1,
            _ => 0,
        };
        self.drag = Some(drag);
        if index >= 0 && index != self.focus {
            if !self.multi() {
                self.choose(index, width, height);
            } else {
                let previous = self.focus;
                self.focus = index;
                self.keep_visible(index, width, height, true);
                if self.style & EXTENDED != 0 && !drag.additive {
                    self.select_range(0, -1, false);
                    self.select_range(index.min(self.anchor), index.max(self.anchor), true);
                } else {
                    self.select_range(index.min(previous), index.max(previous), drag.select);
                }
            }
        }
        Some((old_timer, drag.direction != 0))
    }
}

pub(super) unsafe fn finish(hwnd: HWND, commit: bool) {
    let h = hwnd as usize;
    let Some(Some((drag, notify))) = with_list(h, |l| {
        l.drag.take().map(|d| (d, l.style & NOTIFY != 0 && l.count() != 0))
    }) else {
        return;
    };
    if drag.direction != 0 {
        message::KillSystemTimer(hwnd, TIMER);
    }
    if input::GetCapture() == hwnd {
        input::ReleaseCapture();
    }
    if notify && commit && window::exists(h) {
        notify_parent_command(h, 1 /* LBN_SELCHANGE */);
    }
}

pub(super) unsafe fn pointer(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, width: i32, height: i32) {
    let h = hwnd as usize;
    if matches!(msg, wm::MOUSEMOVE | WM_SYSTIMER) {
        if input::GetCapture() != hwnd {
            return;
        }
        let update = with_list(h, |l| {
            let point = if msg == WM_SYSTIMER { l.drag?.point } else { lp };
            l.drag_to(point, width, height)
        })
        .flatten();
        match update {
            Some((false, true)) => {
                message::SetSystemTimer(hwnd, TIMER, 50, 0);
            }
            Some((true, false)) => {
                message::KillSystemTimer(hwnd, TIMER);
            }
            _ => {}
        }
        return;
    }
    let focus = if with_list(h, |l| l.style & COMBO_LIST != 0) == Some(true) {
        window::get(h).map_or(h, |w| w.data().parent)
    } else {
        h
    };
    if input::focus_window() != focus {
        input::SetFocus(focus as HWND);
    }
    let Some(Some((index, notify))) = with_list(h, |l| {
        let (index, inside) = l.hit(lp as i16 as i32, (lp >> 16) as i16 as i32, width, height);
        if !inside || !l.move_selection(index, width, height, wp, true) {
            return None;
        }
        if msg == wm::LBUTTONDOWN {
            l.drag = Some(Drag {
                point: lp,
                direction: 0,
                select: l.selected(index),
                additive: wp & CONTROL != 0,
            });
        }
        Some((index, l.style & NOTIFY != 0))
    }) else {
        return;
    };
    if msg == wm::LBUTTONDOWN {
        input::SetCapture(hwnd);
        if input::GetCapture() != hwnd {
            finish(hwnd, false);
        }
    }
    if window::exists(h) {
        misc::NotifyWinEvent(0x8005, hwnd, -4, index + 1);
        misc::NotifyWinEvent(0x8006, hwnd, -4, index + 1);
    }
    if notify && msg == wm::LBUTTONDBLCLK {
        notify_parent_command(h, 2 /* LBN_DBLCLK */);
    }
}

pub(super) unsafe fn keyboard(h: usize, msg: u32, wp: WPARAM, width: i32, height: i32) {
    let Some((style, focus)) = with_list(h, |l| (l.style, l.focus)) else {
        return;
    };
    let custom = if style & WANT_KEYBOARD_INPUT != 0 {
        let parent = window::get(h).map_or(0, |w| w.data().parent);
        if parent == 0 {
            -1
        } else {
            let query = if msg == wm::KEYDOWN {
                wm::VKEYTOITEM
            } else {
                wm::CHARTOITEM
            };
            send_message(parent, query, make_long(wp as i32, focus) as u32 as WPARAM, h as LPARAM) as i32
        }
    } else {
        -1
    };
    if custom == -2 {
        return;
    }
    let mut modifiers = 0;
    if input::GetKeyState(0x10) < 0 {
        modifiers |= SHIFT;
    }
    if input::GetKeyState(0x11) < 0 {
        modifiers |= CONTROL;
    }
    let result = with_list(h, |l| {
        let page = l.visible_page(height);
        let columns = l.style & MULTICOLUMN != 0;
        let step = (page.saturating_mul(l.columns(width)) - 1).max(1);
        let last = l.count() - 1;
        let target = if custom != -1 {
            custom
        } else if msg == wm::CHAR {
            if wp < 0x20 || !l.has_strings() {
                return false;
            }
            l.find(l.focus, &[wp as u16], 0, false) as i32
        } else {
            let index = match wp {
                0x25 if columns => (l.focus - page).max(0),
                0x27 if columns => l.focus.saturating_add(page).min(last),
                0x26 | 0x25 => (l.focus - 1).max(0),
                0x28 | 0x27 => l.focus.saturating_add(1).min(last),
                0x21 => (l.focus - step).max(0),
                0x22 => l.focus.saturating_add(step).min(last),
                0x24 => 0,
                0x23 => last,
                0x20 if l.multi() => l.focus,
                _ => return false,
            };
            if !l.multi() && l.current < 0 && !columns {
                l.focus
            } else {
                index
            }
        };
        let toggle = msg == wm::KEYDOWN && wp == 0x20;
        l.move_selection(target, width, height, modifiers, toggle) && l.style & NOTIFY != 0
    });
    if result == Some(true) {
        notify_parent_command(h, 1 /* LBN_SELCHANGE */);
    }
}

pub(super) unsafe fn wheel(h: usize, wp: WPARAM, width: i32, height: i32) {
    let mut lines = 0u32;
    if misc::SystemParametersInfoW(
        0x68, /* SPI_GETWHEELSCROLLLINES */
        0,
        (&mut lines as *mut u32).cast(),
        0,
    ) == FALSE
        || lines == 0
    {
        return;
    }
    let delta = i32::from((wp >> 16) as i16);
    with_list(h, |l| {
        let page = l.visible_page(height);
        let columns = l.style & MULTICOLUMN != 0;
        let max_lines = if columns { l.columns(width) } else { page };
        let lines = i64::from(lines.min(max_lines as u32));
        if l.wheel_remainder.signum() != delta.signum() {
            l.wheel_remainder = 0;
        }
        l.wheel_remainder += delta;
        let steps = i64::from(l.wheel_remainder) * lines / 120;
        l.wheel_remainder -= (steps * 120 / lines) as i32;
        let rows = steps.saturating_mul(if columns { i64::from(page) } else { 1 });
        l.top = i64::from(l.top)
            .saturating_sub(rows)
            .clamp(0, i64::from(l.max_top(width, height))) as i32;
    });
}
