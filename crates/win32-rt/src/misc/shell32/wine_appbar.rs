//! Guest appbar arbitration adapted from Wine 12.0-rc2 dlls/shell32/appbar.c
//! and programs/explorer/appbar.c, Copyright 2008 Vincent Povirk for
//! CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! There is no external Explorer broker. Preserve the order of registration,
//! reserve edges per virtual monitor and deliver callbacks through USER32.
//! Taskbar queries require a guest Shell_TrayWnd, never an invented rectangle.
use super::wine_paths::{readable, writable};
use crate::strings::to_wide_z;
use crate::types::*;
use crate::user32::{message, monitor, window, RECT};
use std::collections::BTreeMap;
use std::ptr::null;
use std::sync::Mutex;

const NEW: u32 = 0;
const REMOVE: u32 = 1;
const QUERY: u32 = 2;
const SET_POS: u32 = 3;
const GET_STATE: u32 = 4;
const TASKBAR: u32 = 5;
const ACTIVATE: u32 = 6;
const GET_AUTO: u32 = 7;
const SET_AUTO: u32 = 8;
const POS_CHANGED: u32 = 9;
const SET_STATE: u32 = 10;
const GET_AUTO_EX: u32 = 11;
const SET_AUTO_EX: u32 = 12;
const ABN_STATECHANGE: usize = 0;
const ABN_POSCHANGED: usize = 1;
const TOPMOST: u32 = 8;
const SIZE: usize = 48;

#[derive(Clone, Copy, Eq, PartialEq)]
struct Position {
    monitor: usize,
    edge: u32,
    rect: RECT,
}

struct Bar {
    hwnd: usize,
    callback: UINT,
    position: Option<Position>,
}

struct Desktop {
    bars: Vec<Bar>,
    auto: BTreeMap<(usize, u32), usize>,
    active: Option<usize>,
}

static DESKTOP: Mutex<Desktop> = Mutex::new(Desktop {
    bars: Vec::new(),
    auto: BTreeMap::new(),
    active: None,
});

fn desktop() -> std::sync::MutexGuard<'static, Desktop> {
    DESKTOP.lock().unwrap_or_else(|e| e.into_inner())
}

impl Desktop {
    fn clip(&self, hwnd: usize, monitor: usize, mut rect: RECT) -> RECT {
        for bar in &self.bars {
            if bar.hwnd == hwnd {
                break;
            }
            let Some(pos) = bar.position.filter(|p| p.monitor == monitor) else {
                continue;
            };
            match pos.edge {
                0 => rect.left = rect.left.max(pos.rect.right),
                1 => rect.top = rect.top.max(pos.rect.bottom),
                2 => rect.right = rect.right.min(pos.rect.left),
                3 => rect.bottom = rect.bottom.min(pos.rect.top),
                _ => {}
            }
        }
        rect
    }

    fn callbacks(&self, except: usize) -> Vec<(usize, UINT)> {
        self.bars
            .iter()
            .filter(|b| b.hwnd != except && b.callback != 0)
            .map(|b| (b.hwnd, b.callback))
            .collect()
    }

    fn auto(&mut self, hwnd: usize, key: (usize, u32), register: bool) -> bool {
        use std::collections::btree_map::Entry;
        match self.auto.entry(key) {
            Entry::Vacant(slot) if register => {
                slot.insert(hwnd);
                true
            }
            Entry::Occupied(slot) if *slot.get() == hwnd => {
                if !register {
                    slot.remove();
                }
                true
            }
            _ => false,
        }
    }
}

fn post(recipients: Vec<(usize, UINT)>, event: usize) {
    // Neither USER32 nor a guest callback may run under the appbar lock.
    for (hwnd, msg) in recipients {
        unsafe {
            message::PostMessageW(hwnd as HWND, msg, event, 0);
        }
    }
}

pub(super) fn forget(hwnd: usize) {
    let callbacks = {
        let mut state = desktop();
        if state.active == Some(hwnd) {
            state.active = None;
        }
        state.auto.retain(|_, v| *v != hwnd);
        let old = state.bars.len();
        state.bars.retain(|bar| bar.hwnd != hwnd);
        if state.bars.len() == old {
            return;
        }
        state.callbacks(hwnd)
    };
    post(callbacks, ABN_POSCHANGED);
}

pub(super) unsafe fn taskbar() -> Option<(HWND, u32, RECT)> {
    let hwnd = window::FindWindowW(to_wide_z("Shell_TrayWnd").as_ptr(), null());
    let mut rect = RECT::default();
    if hwnd.is_null()
        || window::GetWindowRect(hwnd, &mut rect) == FALSE
        || rect.right <= rect.left
        || rect.bottom <= rect.top
    {
        return None;
    }
    let screen = monitor::monitor_rect_for_window(hwnd as usize);
    let edge = if rect.right.abs_diff(rect.left) >= rect.bottom.abs_diff(rect.top) {
        if rect.top.abs_diff(screen.top) < rect.bottom.abs_diff(screen.bottom) {
            1
        } else {
            3
        }
    } else if rect.left.abs_diff(screen.left) < rect.right.abs_diff(screen.right) {
        0
    } else {
        2
    };
    Some((hwnd, edge, rect))
}

unsafe fn taskbar_message(msg: u32, data: *mut u8) -> usize {
    let Some((hwnd, edge, rect)) = taskbar() else {
        return 0;
    };
    if msg == TASKBAR {
        if !writable(data.add(20), 20) {
            return 0;
        }
        data.add(20).cast::<u32>().write_unaligned(edge);
        data.add(24).cast::<RECT>().write_unaligned(rect);
        return 1;
    }
    let key = (monitor::MonitorFromRect(&rect, 2), edge);
    let top = (window::GetWindowLongW(hwnd, window::GWL_EXSTYLE) as u32 & TOPMOST) != 0;
    let hide = desktop().auto.get(&key).copied() == Some(hwnd as usize);
    if msg == GET_STATE {
        return (hide as usize) | ((top as usize) << 1);
    }
    let flags = data.add(40).cast::<usize>().read_unaligned();
    if flags & !3 != 0 {
        return 0;
    }
    let new_hide = flags & 1 != 0;
    let new_top = flags & 2 != 0;
    if hide != new_hide && !desktop().auto(hwnd as usize, key, new_hide) {
        return 0;
    }
    if top != new_top
        && window::SetWindowPos(
            hwnd,
            (if new_top { -1isize } else { -2isize }) as HWND,
            0,
            0,
            0,
            0,
            window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOACTIVATE,
        ) == FALSE
    {
        if new_hide != hide {
            desktop().auto(hwnd as usize, key, hide);
        }
        return 0;
    }
    if hide != new_hide || top != new_top {
        let callbacks = desktop().callbacks(0);
        post(callbacks, ABN_STATECHANGE);
    }
    1
}

// APPBARDATA on Win64 is 48 bytes. Read only fields required by the
// message. In particular do not interpret the unused padding as input.
pub unsafe extern "win64" fn SHAppBarMessage(msg: DWORD, data: *mut u8) -> usize {
    if !readable(data, SIZE) || data.cast::<u32>().read_unaligned() < SIZE as u32 {
        return 0;
    }
    if matches!(msg, TASKBAR | GET_STATE | SET_STATE) {
        return taskbar_message(msg, data);
    }
    if !matches!(
        msg,
        NEW | REMOVE
            | QUERY
            | SET_POS
            | GET_AUTO
            | SET_AUTO
            | GET_AUTO_EX
            | SET_AUTO_EX
            | ACTIVATE
            | POS_CHANGED
    ) {
        return 0;
    }
    let hwnd = if matches!(msg, GET_AUTO | GET_AUTO_EX) {
        0
    } else {
        data.add(8).cast::<usize>().read_unaligned()
    };
    if msg == REMOVE {
        forget(hwnd);
        return 1;
    }
    if !matches!(msg, GET_AUTO | GET_AUTO_EX | QUERY) && !window::exists(hwnd) {
        return 0;
    }
    if msg == NEW {
        let mut state = desktop();
        if state.bars.iter().any(|b| b.hwnd == hwnd) || state.bars.try_reserve(1).is_err() {
            return 0;
        }
        state.bars.push(Bar {
            hwnd,
            callback: data.add(16).cast::<u32>().read_unaligned(),
            position: None,
        });
        return 1;
    }
    if matches!(msg, ACTIVATE | POS_CHANGED) {
        let mut state = desktop();
        if !state.bars.iter().any(|b| b.hwnd == hwnd) {
            return 0;
        }
        if msg == ACTIVATE {
            let active = data.add(40).cast::<isize>().read_unaligned() != 0;
            if active {
                state.active = Some(hwnd);
            } else if state.active == Some(hwnd) {
                state.active = None;
            }
        }
        return 1;
    }
    let edge = data.add(20).cast::<u32>().read_unaligned();
    if edge > 3 {
        return 0;
    }
    let field = data.add(24).cast::<RECT>();
    if matches!(msg, GET_AUTO | SET_AUTO | GET_AUTO_EX | SET_AUTO_EX) {
        let mon = if matches!(msg, GET_AUTO_EX | SET_AUTO_EX) {
            let rect = field.read_unaligned();
            monitor::MonitorFromRect(&rect, 0)
        } else {
            monitor::MonitorFromRect(&monitor::primary_rect(), 1)
        };
        if mon == 0 {
            return 0;
        }
        let key = (mon, edge);
        if matches!(msg, GET_AUTO | GET_AUTO_EX) {
            return desktop().auto.get(&key).copied().unwrap_or(0);
        }
        let register = data.add(40).cast::<isize>().read_unaligned() != 0;
        return desktop().auto(hwnd, key, register) as usize;
    }
    if !writable(field, 1) {
        return 0;
    }
    let input = field.read_unaligned();
    let mon = monitor::MonitorFromRect(&input, 2);
    let (rect, callbacks) = {
        let mut state = desktop();
        let rect = state.clip(hwnd, mon, input);
        let mut callbacks = Vec::new();
        if msg == SET_POS {
            let Some(bar) = state.bars.iter_mut().find(|b| b.hwnd == hwnd) else {
                return 0;
            };
            let pos = Position {
                monitor: mon,
                edge,
                rect,
            };
            if bar.position.replace(pos) != Some(pos) {
                callbacks = state.callbacks(hwnd);
            }
        }
        (rect, callbacks)
    };
    field.write_unaligned(rect);
    post(callbacks, ABN_POSCHANGED);
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{MSG, TEST_SERIAL};

    unsafe fn hidden() -> HWND {
        window::CreateWindowExW(
            0,
            to_wide_z("Static").as_ptr(),
            null(),
            0,
            0,
            0,
            100,
            100,
            (-3isize) as HWND,
            0,
            NULL,
            NULL,
        )
    }

    #[test]
    fn appbars_clip_in_order_notify_peers_and_release_on_destruction() {
        let _lock = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let a = hidden();
            let b = hidden();
            assert!(!a.is_null() && !b.is_null());
            const CALLBACK: u32 = 0x837a;
            let mut buf = [0xabu8; SIZE + 2];
            let data = buf.as_mut_ptr().add(1);
            let size = data.cast::<u32>();
            let owner = data.add(8).cast::<HWND>();
            let rc = data.add(24).cast::<RECT>();
            size.write_unaligned(47);
            assert_eq!(SHAppBarMessage(NEW, data), 0);
            size.write_unaligned(48);
            data.add(16).cast::<u32>().write_unaligned(CALLBACK);
            data.add(20).cast::<u32>().write_unaligned(3);
            for hwnd in [a, b] {
                owner.write_unaligned(hwnd);
                assert_eq!(SHAppBarMessage(NEW, data), 1);
                assert_eq!(SHAppBarMessage(NEW, data), 0);
            }
            owner.write_unaligned(a);
            rc.write_unaligned(RECT::new(0, 580, 800, 600));
            assert_eq!(SHAppBarMessage(SET_POS, data), 1);
            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, b, CALLBACK, CALLBACK, 1),
                TRUE
            );
            assert_eq!((msg.message, msg.wparam), (CALLBACK, ABN_POSCHANGED));
            data.add(40).cast::<usize>().write_unaligned(1);
            assert_eq!(SHAppBarMessage(SET_AUTO, data), 1);
            owner.write_unaligned(b);
            assert_eq!(SHAppBarMessage(SET_AUTO, data), 0);
            assert_eq!(SHAppBarMessage(GET_AUTO, data), a as usize);
            rc.write_unaligned(RECT::new(0, 550, 800, 600));
            assert_eq!(SHAppBarMessage(QUERY, data), 1);
            assert_eq!(rc.read_unaligned(), RECT::new(0, 550, 800, 580));
            assert_eq!(SHAppBarMessage(SET_POS, data), 1);
            assert_eq!(window::DestroyWindow(a), TRUE);
            assert_eq!(SHAppBarMessage(GET_AUTO, data), 0);
            rc.write_unaligned(RECT::new(0, 550, 800, 600));
            assert_eq!(SHAppBarMessage(QUERY, data), 1);
            assert_eq!(rc.read_unaligned().bottom, 600);
            assert_eq!(SHAppBarMessage(REMOVE, data), 1);
            assert_eq!(window::DestroyWindow(b), TRUE);
            assert_eq!((buf[0], buf[SIZE + 1]), (0xab, 0xab));
            assert!(desktop().bars.is_empty());
        }
    }
}
