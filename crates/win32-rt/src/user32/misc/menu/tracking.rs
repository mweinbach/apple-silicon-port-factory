//! Synchronous popup tracking on the calling USER32 queue. Selection,
//! notifications and command routing follow Wine 12.0-rc2 dlls/win32u/menu.c
//! and dlls/user32/tests/menu.c. Copyright 1993 Martin Ayotte, 1994 Alexandre
//! Julliard, 1997 Morten Welinder, 2005 Maxime Bellengé, 2006 Phil Krylov,
//! 1993 Robert J. Amstadt, 1995, 2009 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    bar::popup::Layout, registry, Item, DISABLED, INVALID_MENU_HANDLE, MAX_DEPTH, POPUP, SEPARATOR,
};
use crate::types::*;
use crate::user32::{e, guest, input, message, misc, set_error, window, wm, ws, MSG, RECT};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, MutexGuard};

const TPM_RECURSE: u32 = 1;
const TPM_RIGHTBUTTON: u32 = 2;
const TPM_NONOTIFY: u32 = 0x80;
const TPM_RETURNCMD: u32 = 0x100;
const MNS_NOTIFYBYPOS: u32 = 0x0800_0000;
const MNS_DRAGDROP: u32 = 0x2000_0000;
const HILITE: u32 = 0x80;
const POPUP_ALREADY_ACTIVE: u32 = 1446;
const WM_CANCELMODE: u32 = 0x1f;
const WM_INITMENU: u32 = 0x116;
const WM_INITMENUPOPUP: u32 = 0x117;
const WM_MENUSELECT: u32 = 0x11f;
const WM_MENUCHAR: u32 = 0x120;
const WM_ENTERIDLE: u32 = 0x121;
const WM_UNINITMENUPOPUP: u32 = 0x125;
const WM_MENUCOMMAND: u32 = 0x126;
const WM_ENTERMENULOOP: u32 = 0x211;
const WM_EXITMENULOOP: u32 = 0x212;

// Never hold this or the HMENU registry lock across callbacks or window creation.
struct Active {
    tid: u32,
    owner: usize,
    root: usize,
    ended: bool,
    geometry: Vec<PopupGeometry>,
    drag_boundary: Option<(usize, u32, u32)>,
}

struct PopupGeometry {
    menu: usize,
    bounds: RECT,
    rows: Vec<RECT>,
}

fn active() -> MutexGuard<'static, Vec<Active>> {
    static ACTIVE: Mutex<Vec<Active>> = Mutex::new(Vec::new());
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn active_rows(menu: usize) -> Option<Vec<RECT>> {
    active()
        .iter()
        .flat_map(|state| &state.geometry)
        .find(|pane| pane.menu == menu)
        .map(|pane| pane.rows.clone())
}

pub unsafe extern "win64" fn EndMenu() -> BOOL {
    let tid = crate::teb::thread_id();
    let mut all = active();
    if let Some(state) = all.iter_mut().rev().find(|entry| entry.tid == tid) {
        state.ended = true;
        TRUE
    } else {
        FALSE
    }
}

/// Notifies an active popup menu tracking session on the calling thread that
/// a drag operation has left the menu surface (`NtUserMNDragLeave`).
pub(crate) fn mn_drag_leave() -> BOOL {
    let tid = crate::teb::thread_id();
    let mut all = active();
    if let Some(session) = all.iter_mut().rev().find(|entry| entry.tid == tid).filter(|s| !s.ended) {
        session.drag_boundary = None;
        TRUE
    } else {
        FALSE
    }
}

/// Query the current popup directly. A recursive menu shadows its parent
/// until it leaves the modal loop, even after EndMenu marks it for closure.
pub(crate) fn mn_drag_hit(
    pt: crate::user32::POINT,
    gap: i32,
) -> Option<(usize, usize, u32, u32)> {
    let tid = crate::teb::thread_id();
    let (root, owner) = {
        let all = active();
        let s = all.iter().rev().find(|s| s.tid == tid)?;
        if s.ended { return None; }
        (s.root, s.owner)
    };
    if !window::exists(owner) || registry().menus.get(&root)?.style & MNS_DRAGDROP == 0 {
        return None;
    }
    let mut all = active();
    let s = all.iter_mut().rev().find(|s| s.tid == tid)?;
    if s.ended || s.root != root { return None; }
    let Some(pane) = s.geometry.iter().rev().find(|p| p.bounds.contains(pt.x, pt.y)) else {
        s.drag_boundary = None;
        return None;
    };
    use crate::misc::win32u::focus301::{
        MNGOF_BOTTOMGAP as BOTTOM, MNGOF_CROSSBOUNDARY as CROSS, MNGOF_TOPGAP as TOP,
    };
    let (index, edge) = pane.rows.iter().enumerate()
        .find(|(_, r)| r.contains(pt.x, pt.y))
        .map_or((u32::MAX, 0), |(i, row)| {
            if pt.y <= row.top.saturating_add(gap) {
                (i as u32, TOP)
            } else if pt.y >= row.bottom.saturating_sub(gap) {
                (i as u32 + 1, BOTTOM)
            } else {
                (i as u32, 0)
            }
        });
    // The bottom of row i and the top of i+1 are the same insertion gap.
    // A hit inside row i+1 is distinct from either edge.
    let boundary = (pane.menu, index, u32::from(edge != 0));
    let changed = s.drag_boundary.replace(boundary) != Some(boundary);
    Some((owner, pane.menu, index, edge | if changed { CROSS } else { 0 }))
}

struct Pane {
    menu: usize,
    hwnd: HWND,
    bounds: RECT,
    layout: Layout,
    focus: Option<usize>,
}

struct Tracker {
    owner: usize,
    root: usize,
    flags: u32,
    native: bool,
    panes: Vec<Pane>,
}

struct Command {
    menu: usize,
    data: usize,
    id: u32,
    message: u32,
    wp: usize,
    lp: isize,
}

impl Tracker {
    unsafe fn begin(owner: HWND, menu: usize, flags: u32) -> Result<Self, u32> {
        if !super::cap384::check_menu_access(menu, super::cap384::MENU_ACCESS_QUERY) {
            return Err(INVALID_MENU_HANDLE);
        }
        if !window::exists(owner as usize) {
            return Err(e::INVALID_WINDOW_HANDLE);
        }
        let root = window::GetAncestor(owner, 2);
        let native = !crate::macos::single_surface_mode()
            && window::IsWindowVisible(owner) != FALSE
            && window::get(root as usize).is_some_and(|w| w.data().native);
        let tid = crate::teb::thread_id();
        let mut all = active();
        if all.iter().any(|s| {
            s.root == menu
                || s.geometry.iter().any(|p| p.menu == menu)
                || (s.tid == tid && flags & TPM_RECURSE == 0)
        }) {
            return Err(POPUP_ALREADY_ACTIVE);
        }
        all.push(Active {
            tid,
            owner: owner as usize,
            root: menu,
            ended: false,
            geometry: Vec::new(),
            drag_boundary: None,
        });
        Ok(Self {
            owner: owner as usize,
            root: menu,
            flags,
            native,
            panes: Vec::new(),
        })
    }

    fn notify(&self, msg: u32, wp: usize, lp: isize) -> isize {
        if self.flags & TPM_NONOTIFY != 0 || !window::exists(self.owner) {
            return 0;
        }
        message::send_message(self.owner, msg, wp, lp)
    }

    fn ended(&self) -> bool {
        active()
            .iter()
            .find(|s| s.root == self.root)
            .is_none_or(|s| s.ended)
    }

    fn system(&self) -> bool {
        registry().system.get(&self.owner) == Some(&self.root)
    }

    unsafe fn open(
        &mut self,
        menu: usize,
        position: usize,
        x: i32,
        y: i32,
        exclude: Option<RECT>,
    ) -> Result<(), u32> {
        if self.panes.len() >= MAX_DEPTH {
            return Err(INVALID_MENU_HANDLE);
        }
        {
            let mut all = active();
            if all.iter().any(|s| {
                (s.root == menu && self.root != menu) || s.geometry.iter().any(|p| p.menu == menu)
            }) {
                return Err(POPUP_ALREADY_ACTIVE);
            }
            let Some(state) = all.iter_mut().find(|s| s.root == self.root) else {
                return Err(INVALID_MENU_HANDLE);
            };
            state.geometry.push(PopupGeometry { menu, bounds: RECT::default(), rows: Vec::new() });
        }
        self.notify(
            WM_INITMENUPOPUP,
            menu,
            (position & 0xffff) as isize | ((self.system() as isize) << 16),
        );
        let result = self.show(menu, x, y, exclude);
        if result.is_err() {
            self.uninit(menu);
        }
        result
    }

    unsafe fn show(
        &mut self,
        menu: usize,
        x: i32,
        y: i32,
        exclude: Option<RECT>,
    ) -> Result<(), u32> {
        if self.ended() {
            return Err(0);
        }
        if !window::exists(self.owner) {
            return Err(e::INVALID_WINDOW_HANDLE);
        }
        let Some(layout) = Layout::measure(self.owner, menu) else {
            return Err(match registry().menus.get(&menu) {
                None => INVALID_MENU_HANDLE,
                Some(m) if m.items.is_empty() => 0,
                _ => e::NOT_SUPPORTED,
            });
        };
        if self.ended() {
            return Err(0);
        }
        let flags = if self.panes.is_empty() { self.flags } else { 0 };
        let mut bounds = place(
            layout.bounds,
            flags,
            x,
            y,
            exclude,
            misc::GetSystemMetrics(0),
            misc::GetSystemMetrics(1),
        );
        // An offscreen owner gets an offscreen popup with a genuine handle
        // for WM_ENTERIDLE, geometry queries and guest-driven selection.
        let parent = if self.native {
            self.owner as HWND
        } else {
            -3isize as HWND
        };
        let class = crate::strings::to_wide_z("Static");
        let hwnd = window::CreateWindowExW(
            ws::EX_TOOLWINDOW | ws::EX_NOACTIVATE | ws::EX_TOPMOST,
            class.as_ptr(),
            null(),
            ws::POPUP,
            bounds.left,
            bounds.top,
            bounds.width(),
            bounds.height(),
            parent,
            0,
            null_mut(),
            null_mut(),
        );
        if hwnd.is_null() {
            return Err(e::NOT_SUPPORTED);
        }
        if self.native {
            self.native = window::get(hwnd as usize).is_some_and(|w| w.data().native);
            window::ShowWindow(hwnd, 4); // SW_SHOWNOACTIVATE
            window::GetWindowRect(hwnd, &mut bounds);
        }
        let rows = layout
            .rows
            .iter()
            .map(|r| r.offset(bounds.left, bounds.top))
            .collect();
        if let Some(state) = active().iter_mut().find(|s| s.root == self.root) {
            if let Some(pane) = state.geometry.last_mut() {
                pane.bounds = bounds;
                pane.rows = rows;
            }
        }
        if !layout.paint(self.owner, menu, hwnd) && self.native {
            window::DestroyWindow(hwnd);
            return Err(e::NOT_SUPPORTED);
        }
        self.panes.push(Pane {
            menu,
            hwnd,
            bounds,
            layout,
            focus: None,
        });
        Ok(())
    }

    fn uninit(&self, menu: usize) {
        if let Some(state) = active().iter_mut().find(|s| s.root == self.root) {
            state.geometry.pop();
            if state.drag_boundary.is_some_and(|(last, _, _)| last == menu) {
                state.drag_boundary = None;
            }
        }
        self.notify(WM_UNINITMENUPOPUP, menu, (self.system() as isize) << 16);
    }

    unsafe fn close_to(&mut self, keep: usize) {
        while self.panes.len() > keep {
            let pane = self.panes.pop().unwrap();
            if let Some(menu) = registry().menus.get_mut(&pane.menu) {
                for item in &mut menu.items {
                    item.state &= !HILITE;
                }
            }
            window::DestroyWindow(pane.hwnd);
            self.uninit(pane.menu);
        }
    }

    unsafe fn focus(&mut self, index: Option<usize>, mouse: bool) {
        let Some(pane) = self.panes.last_mut() else {
            return;
        };
        if pane.focus == index {
            return;
        }
        let menu = pane.menu;
        let selection = {
            let mut r = registry();
            let Some(m) = r.menus.get_mut(&menu) else {
                return;
            };
            for item in &mut m.items {
                item.state &= !HILITE;
            }
            pane.focus = index.filter(|&i| {
                m.items
                    .get(i)
                    .is_some_and(|item| item.kind & SEPARATOR == 0)
            });
            pane.focus.map(|i| {
                let item = &mut m.items[i];
                item.state |= HILITE;
                let mut flags = item.kind | item.state;
                if mouse {
                    flags |= 0x8000;
                }
                let id = if item.submenu != 0 {
                    flags |= POPUP;
                    i as u32
                } else {
                    item.id
                };
                (id & 0xffff) | (flags << 16)
            })
        };
        pane.layout.paint(self.owner, menu, pane.hwnd);
        if let Some(value) = selection {
            self.notify(WM_MENUSELECT, value as usize, menu as isize);
        }
    }

    unsafe fn step(&mut self, backwards: bool, edge: bool) {
        let Some(pane) = self.panes.last() else {
            return;
        };
        let index = {
            let r = registry();
            let Some(menu) = r.menus.get(&pane.menu) else {
                return;
            };
            let n = menu.items.len();
            if n == 0 {
                return;
            }
            let start =
                if edge { None } else { pane.focus }.unwrap_or(if backwards { 0 } else { n - 1 });
            (1..=n)
                .map(|i| {
                    if backwards {
                        (start + n - i) % n
                    } else {
                        (start + i) % n
                    }
                })
                .find(|&i| menu.items[i].kind & SEPARATOR == 0)
        };
        self.focus(index, false);
    }

    unsafe fn activate(
        &mut self,
        submenu_only: bool,
        point: Option<(i32, i32)>,
    ) -> Result<Option<Command>, u32> {
        if self.ended() {
            return Ok(None);
        }
        let Some(pane) = self.panes.last() else {
            return Ok(None);
        };
        let Some(index) = pane.focus else {
            return Ok(None);
        };
        let (item, style, system) = {
            let r = registry();
            let root = r.menus.get(&self.root).ok_or(INVALID_MENU_HANDLE)?;
            let menu = r.menus.get(&pane.menu).ok_or(INVALID_MENU_HANDLE)?;
            let Some(item) = menu.items.get(index) else {
                return Ok(None);
            };
            (
                item.clone(),
                menu.style | root.style,
                r.system.get(&self.owner) == Some(&self.root),
            )
        };
        if item.kind & SEPARATOR != 0 || item.state & DISABLED != 0 {
            return Ok(None);
        }
        if item.submenu != 0 {
            let Some(row) = pane.layout.rows.get(index) else {
                return Ok(None);
            };
            let area = row.offset(pane.bounds.left, pane.bounds.top);
            self.open(item.submenu, index, pane.bounds.right, area.top, Some(area))?;
            if point.is_none() {
                self.step(false, true);
            }
            return Ok(None);
        }
        if submenu_only {
            return Ok(None);
        }
        let (message, wp, lp) = if system {
            let (x, y) = point.unwrap_or((0, 0));
            (
                wm::SYSCOMMAND,
                item.id as usize,
                crate::user32::make_long(x, y),
            )
        } else if style & MNS_NOTIFYBYPOS != 0 {
            (WM_MENUCOMMAND, index, pane.menu as isize)
        } else {
            (wm::COMMAND, item.id as usize, 0)
        };
        Ok(Some(Command {
            menu: pane.menu,
            data: item.data,
            id: item.id,
            message,
            wp,
            lp,
        }))
    }

    unsafe fn mnemonic(&mut self, key: u16) -> Result<Option<Command>, u32> {
        let Some(pane) = self.panes.last() else {
            return Ok(None);
        };
        let menu = pane.menu;
        let matches: Vec<usize> = {
            let r = registry();
            let current = r.menus.get(&menu).ok_or(INVALID_MENU_HANDLE)?;
            current
                .items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| mnemonic(item, key).then_some(i))
                .collect()
        };
        let (index, execute) = if matches.is_empty() {
            let result = self.notify(
                WM_MENUCHAR,
                usize::from(key) | (POPUP as usize) << 16,
                menu as isize,
            );
            match (result >> 16) as u16 {
                1 => {
                    EndMenu();
                    return Ok(None);
                }
                action @ (2 | 3) => ((result as u16) as usize, action == 2),
                _ => return Ok(None),
            }
        } else {
            let index = matches
                .iter()
                .copied()
                .find(|&i| pane.focus.is_none_or(|f| i > f))
                .unwrap_or(matches[0]);
            (index, matches.len() == 1)
        };
        self.focus(Some(index), false);
        if execute {
            self.activate(false, None)
        } else {
            Ok(None)
        }
    }

    unsafe fn mouse(&mut self, msg: &MSG) -> Result<Option<Command>, u32> {
        let right = self.flags & TPM_RIGHTBUTTON != 0;
        let down = msg.message == wm::LBUTTONDOWN || (right && msg.message == wm::RBUTTONDOWN);
        let up = msg.message == wm::LBUTTONUP || (right && msg.message == wm::RBUTTONUP);
        if !up && !down && msg.message != wm::MOUSEMOVE {
            return Ok(None);
        }
        let (x, y) = mouse_point(msg);
        let Some(pos) = self.panes.iter().rposition(|p| p.bounds.contains(x, y)) else {
            if down {
                EndMenu();
            }
            return Ok(None);
        };
        let pane = &self.panes[pos];
        let index = pane
            .layout
            .rows
            .iter()
            .position(|r| r.contains(x - pane.bounds.left, y - pane.bounds.top));
        if pane.focus == index && self.panes.len() > pos + 1 {
            return Ok(None);
        }
        self.close_to(pos + 1);
        self.focus(index, true);
        self.activate(!up, Some((x, y)))
    }

    unsafe fn pump(&mut self) -> Result<Option<Command>, u32> {
        let mut idle = false;
        loop {
            if self.ended() {
                return Ok(None);
            }
            let Some(top) = self.panes.last() else {
                return Ok(None);
            };
            if !window::exists(self.owner) || !window::exists(top.hwnd as usize) {
                return Err(e::INVALID_WINDOW_HANDLE);
            }
            if !registry().menus.contains_key(&top.menu) {
                return Err(INVALID_MENU_HANDLE);
            }
            let mut msg = MSG::default();
            if message::PeekMessageW(&mut msg, null_mut(), 0, 0, message::PM_NOREMOVE) == FALSE {
                if self.ended() {
                    return Ok(None);
                }
                if !idle {
                    idle = true;
                    self.notify(WM_ENTERIDLE, 2, top.hwnd as isize);
                } else if self.native {
                    message::WaitMessage();
                } else {
                    // There is no further source of interactive input. Do
                    // not synthesize a selection or block headless threads.
                    log::warn!("TrackPopupMenu: no interactive surface or pending selection");
                    return Err(e::REQUIRES_INTERACTIVE_WINDOWSTATION);
                }
                continue;
            }
            // Leave WM_QUIT and outside clicks for the application's loop.
            if self.ended() || msg.message == wm::QUIT {
                return Ok(None);
            }
            if msg.message == wm::LBUTTONDOWN
                || (self.flags & TPM_RIGHTBUTTON != 0 && msg.message == wm::RBUTTONDOWN)
            {
                let (x, y) = mouse_point(&msg);
                if !self.panes.iter().any(|p| p.bounds.contains(x, y)) {
                    return Ok(None);
                }
            }
            if message::PeekMessageW(&mut msg, null_mut(), 0, 0, message::PM_REMOVE) == FALSE {
                continue;
            }
            if msg.message != wm::TIMER {
                idle = false;
            }
            let selected = match msg.message {
                wm::QUIT => {
                    message::PostQuitMessage(msg.wparam as i32);
                    return Ok(None);
                }
                WM_CANCELMODE => return Ok(None),
                wm::KEYDOWN | wm::SYSKEYDOWN => match msg.wparam {
                    0x1b | 0x25 if self.panes.len() > 1 => {
                        self.close_to(self.panes.len() - 1);
                        None
                    }
                    0x1b | 0x12 | 0x79 => return Ok(None),
                    0x26 | 0x28 | 0x24 | 0x23 => {
                        self.step(
                            matches!(msg.wparam, 0x26 | 0x23),
                            matches!(msg.wparam, 0x23 | 0x24),
                        );
                        None
                    }
                    0x27 => self.activate(true, None)?,
                    0x0d | 0x20 => self.activate(false, None)?,
                    _ => {
                        message::TranslateMessage(&msg);
                        None
                    }
                },
                wm::CHAR | wm::SYSCHAR if matches!(msg.wparam, 0x0d | 0x20) => {
                    self.activate(false, None)?
                }
                wm::CHAR | wm::SYSCHAR => self.mnemonic(msg.wparam as u16)?,
                wm::KEYUP | wm::SYSKEYUP => None,
                wm::MOUSEFIRST..=wm::MOUSELAST => self.mouse(&msg)?,
                wm::PAINT if self.panes.iter().any(|p| p.hwnd as usize == msg.hwnd) => {
                    if let Some(pane) = self.panes.iter().find(|p| p.hwnd as usize == msg.hwnd) {
                        pane.layout.paint(self.owner, pane.menu, pane.hwnd);
                    }
                    None
                }
                _ => {
                    message::DispatchMessageW(&msg);
                    None
                }
            };
            if selected.is_some() {
                return Ok(selected);
            }
        }
    }

    unsafe fn run(
        mut self,
        x: i32,
        y: i32,
        exclude: Option<RECT>,
        observer: &mut dyn FnMut(usize, usize),
    ) -> BOOL {
        self.notify(WM_ENTERMENULOOP, 1, 0);
        self.notify(wm::SETCURSOR, self.owner, 2);
        self.notify(WM_INITMENU, self.root, 0);
        let result = match self.open(self.root, 0, x, y, exclude) {
            Ok(()) => {
                let popup = self.panes[0].hwnd;
                let previous = if self.native {
                    input::SetCapture(popup)
                } else {
                    null_mut()
                };
                let selected = self.pump();
                // Take ownership before restoring capture or closing any
                // pane. WM_UNINITMENUPOPUP may replace rows and reuse the
                // prior dwItemData addresses.
                if let Ok(Some(item)) = &selected {
                    observer(item.menu, item.data);
                }
                if input::GetCapture() == popup {
                    if !previous.is_null() && window::exists(previous as usize) {
                        input::SetCapture(previous);
                    } else {
                        input::ReleaseCapture();
                    }
                }
                selected
            }
            Err(0) if self.ended() => Ok(None),
            Err(error) => Err(error),
        };
        self.close_to(0);
        self.notify(WM_MENUSELECT, 0xffff0000, 0);
        self.notify(WM_EXITMENULOOP, 1, 0);
        active().retain(|s| s.root != self.root);
        let selection = match result {
            Ok(item) => item,
            Err(code) => {
                set_error(code);
                return FALSE;
            }
        };
        set_error(0);
        if self.flags & TPM_RETURNCMD != 0 {
            return selection.map_or(0, |item| item.id as i32);
        }
        if let Some(command) = selection {
            if self.flags & TPM_NONOTIFY == 0 {
                return message::PostMessageW(
                    self.owner as HWND,
                    command.message,
                    command.wp,
                    command.lp,
                );
            }
        }
        TRUE
    }
}

fn mnemonic(item: &Item, key: u16) -> bool {
    let Some(label) = &item.text else {
        return false;
    };
    let mut text = label.iter().copied();
    while let Some(ch) = text.next() {
        if ch == b'&' as u16 {
            if let Some(next) = text.next() {
                if next != ch {
                    return char::from_u32(next.into())
                        .zip(char::from_u32(key.into()))
                        .is_some_and(|(a, b)| a.to_lowercase().eq(b.to_lowercase()));
                }
            }
        }
    }
    false
}

unsafe fn mouse_point(msg: &MSG) -> (i32, i32) {
    // Posted synthetic menu input uses screen coordinates in lParam.
    // Native queued input carries its screen position in MSG.pt.
    let mut src = [0u32; 2];
    message::GetCurrentInputMessageSource(src.as_mut_ptr());
    if src[0] == 0 {
        (msg.lparam as i16 as i32, (msg.lparam >> 16) as i16 as i32)
    } else {
        (msg.pt.x, msg.pt.y)
    }
}

fn place(
    local: RECT,
    flags: u32,
    x: i32,
    y: i32,
    exclude: Option<RECT>,
    screen_width: i32,
    screen_height: i32,
) -> RECT {
    let w = local.width();
    let h = local.height();
    let align_x = if flags & 8 != 0 {
        w
    } else if flags & 4 != 0 {
        w / 2
    } else {
        0
    };
    let align_y = if flags & 0x20 != 0 {
        h
    } else if flags & 0x10 != 0 {
        h / 2
    } else {
        0
    };
    let clamp = |left: i32, top: i32| {
        local.offset(
            left.clamp(0, screen_width.saturating_sub(w).max(0)),
            top.clamp(0, screen_height.saturating_sub(h).max(0)),
        )
    };
    let first = clamp(x.saturating_sub(align_x), y.saturating_sub(align_y));
    let Some(ex) = exclude.filter(|ex| first.intersect(ex).is_some()) else {
        return first;
    };
    let side = [
        clamp(ex.right, first.top),
        clamp(ex.left.saturating_sub(w), first.top),
    ];
    let vertical = [
        clamp(first.left, ex.bottom),
        clamp(first.left, ex.top.saturating_sub(h)),
    ];
    let order = if flags & 0x40 == 0 {
        [side, vertical]
    } else {
        [vertical, side]
    };
    order
        .into_iter()
        .flatten()
        .find(|r| r.intersect(&ex).is_none())
        .unwrap_or(first)
}

pub unsafe extern "win64" fn TrackPopupMenu(
    menu: usize,
    flags: u32,
    x: i32,
    y: i32,
    reserved: i32,
    owner: HWND,
    _obsolete: *const RECT,
) -> BOOL {
    if reserved != 0 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    TrackPopupMenuEx(menu, flags, x, y, owner, null())
}

pub unsafe extern "win64" fn TrackPopupMenuEx(
    menu: usize,
    flags: u32,
    x: i32,
    y: i32,
    owner: HWND,
    params: *const u8,
) -> BOOL {
    track_popup_with_selection(menu, flags, x, y, owner, params, &mut None)
}

unsafe fn track_popup_with_selection(
    menu: usize,
    flags: u32,
    x: i32,
    y: i32,
    owner: HWND,
    params: *const u8,
    selected: &mut Option<(usize, usize)>,
) -> BOOL {
    *selected = None;
    track_popup_observed(menu, flags, x, y, owner, params, &mut |handle, data| {
        *selected = Some((handle, data));
    })
}

/// Observe the selected item while its menu is still active.
pub(crate) unsafe fn track_popup_observed(
    menu: usize,
    flags: u32,
    x: i32,
    y: i32,
    owner: HWND,
    params: *const u8,
    observer: &mut dyn FnMut(usize, usize),
) -> BOOL {
    let exclude = if params.is_null() {
        None
    } else if guest::valid(params as usize, 20, false)
        && params.cast::<u32>().read_unaligned() == 20
    {
        Some(params.add(4).cast::<RECT>().read_unaligned())
    } else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    match Tracker::begin(owner, menu, flags) {
        Ok(tracker) => tracker.run(x, y, exclude, observer),
        Err(code) => {
            set_error(code);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::TEST_SERIAL;
    use std::cell::Cell;
    thread_local! {
        static MODE: Cell<u8> = const {Cell::new(0)};
        static SEEN: Cell<u32> = const {Cell::new(0)};
        static MENU: Cell<usize> = const {Cell::new(0)};
    }

    unsafe extern "win64" fn callback(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
        let bit = match msg {
            WM_ENTERMENULOOP if wp == 1 => 1,
            WM_INITMENU => {
                MENU.set(wp);
                2
            }
            WM_INITMENUPOPUP => {
                if MODE.get() == 1 {
                    let ret = TrackPopupMenuEx(wp, TPM_RETURNCMD, 0, 0, hwnd, null());
                    if ret == FALSE && crate::teb::last_error() == POPUP_ALREADY_ACTIVE {
                        SEEN.set(SEEN.get() | 64);
                    }
                }
                4
            }
            WM_ENTERIDLE if wp == 2 && lp != 0 => {
                if MODE.get() == 1 && EndMenu() != FALSE {
                    SEEN.set(SEEN.get() | 128);
                }
                if MODE.get() == 2 {
                    let mut r = RECT::default();
                    let menu = MENU.get();
                    if misc::GetMenuItemRect(null_mut(), menu, 0, &mut r) != FALSE {
                        let x = r.left + 1;
                        let y = r.top + 1;
                        let point = (y as u64) << 32 | x as u64;
                        if misc::MenuItemFromPoint(null_mut(), menu, point) == 0 {
                            message::PostMessageW(
                                hwnd,
                                wm::LBUTTONUP,
                                0,
                                crate::user32::make_long(x, y),
                            );
                        }
                    }
                }
                8
            }
            WM_UNINITMENUPOPUP => 16,
            WM_EXITMENULOOP => 32,
            _ => 0,
        };
        SEEN.set(SEEN.get() | bit);
        0
    }

    unsafe fn fixture(mode: u8) -> (HWND, usize) {
        MODE.set(mode);
        SEEN.set(0);
        let proc = crate::user32::register_typed_host_wndproc(callback);
        let hwnd = window::create_virtual_dialog_hwnd("PopupOwner", "", 0, proc) as HWND;
        let menu = misc::CreatePopupMenu();
        assert!(!hwnd.is_null() && menu != 0);
        assert_eq!(
            misc::AppendMenuA(menu, 0, 57, c"&One".as_ptr().cast()),
            TRUE
        );
        (hwnd, menu)
    }

    #[test]
    fn popup_cancellation_reentry_and_geometry() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let (hwnd, menu) = fixture(1);
            assert_eq!(EndMenu(), FALSE);
            assert_eq!(TrackPopupMenuEx(0, 0, 0, 0, hwnd, null()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(TrackPopupMenuEx(menu, 0, 0, 0, null_mut(), null()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            let mut params = [0u8; 21];
            let p = params.as_mut_ptr().add(1);
            assert_eq!(TrackPopupMenuEx(menu, 0, 0, 0, hwnd, p), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(SEEN.get(), 0);
            p.cast::<u32>().write_unaligned(20);
            assert_eq!(TrackPopupMenuEx(menu, TPM_RETURNCMD, 80, 65, hwnd, p), 0);
            assert_eq!(SEEN.get(), 255);
            assert_eq!(EndMenu(), FALSE);
            MODE.set(2);
            assert_eq!(
                TrackPopupMenu(menu, TPM_RETURNCMD, 80, 65, 0, hwnd, null()),
                57
            );
            assert!(active_rows(menu).is_none());
            assert_eq!(misc::DestroyMenu(menu), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
    }

    #[test]
    fn popup_selection_and_submenu_post_or_return_exactly_once() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let (hwnd, menu) = fixture(0);
            let child = misc::CreatePopupMenu();
            assert_eq!(misc::AppendMenuA(menu, SEPARATOR, 0, null()), TRUE);
            assert_eq!(
                misc::AppendMenuA(menu, POPUP, child, c"More".as_ptr().cast()),
                TRUE
            );
            assert_eq!(
                misc::AppendMenuA(child, DISABLED, 78, c"Disabled".as_ptr().cast()),
                TRUE
            );
            assert_eq!(
                misc::AppendMenuA(child, 0, 0x18888, c"&& &Run".as_ptr().cast()),
                TRUE
            );
            for key in [0x23, 0x27, 0x0d, 0x28, 0x0d] {
                assert_ne!(message::PostMessageW(hwnd, wm::KEYDOWN, key, 0), FALSE);
            }
            let flags = TPM_RETURNCMD | TPM_NONOTIFY;
            let mut selected = None;
            assert_eq!(
                track_popup_with_selection(menu, flags, 0, 0, hwnd, null(), &mut selected),
                0x18888
            );
            assert_eq!(selected, Some((child, 0)));
            assert_eq!(SEEN.get(), 0);
            assert_eq!(misc::GetMenuState(child, 1, 0x400) & HILITE, 0);
            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, wm::COMMAND, wm::COMMAND, message::PM_REMOVE),
                FALSE
            );
            message::PostMessageW(hwnd, wm::CHAR, b'o' as usize, 0);
            let mut observed = None;
            let result = track_popup_observed(menu, 0, 10, 10, hwnd, null(), &mut |popup, data| {
                observed = Some((popup, data, SEEN.get()))
            });
            assert_eq!(result, TRUE);
            let Some((observed_menu, _, before_close)) = observed else {
                panic!("missing selection")
            };
            assert_eq!(observed_menu, menu);
            assert_ne!(before_close & 4, 0);
            assert_eq!(before_close & (16 | 32), 0);
            assert_eq!(SEEN.get() & (16 | 32), 16 | 32);
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, wm::COMMAND, wm::COMMAND, message::PM_REMOVE),
                TRUE
            );
            assert_eq!((msg.wparam, msg.lparam), (57, 0));
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, wm::COMMAND, wm::COMMAND, message::PM_REMOVE),
                FALSE
            );
            message::PostQuitMessage(42);
            assert_eq!(TrackPopupMenuEx(menu, flags, 0, 0, hwnd, null()), 0);
            assert_eq!(
                message::PeekMessageW(&mut msg, null_mut(), wm::QUIT, wm::QUIT, message::PM_REMOVE),
                TRUE
            );
            assert_eq!((msg.message, msg.wparam), (wm::QUIT, 42));
            assert_eq!(misc::DestroyMenu(menu), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
    }

    #[test]
    fn popup_alignment_handles_extreme_coordinates_and_exclusions() {
        let size = RECT::new(0, 0, 80, 40);
        assert_eq!(
            place(size, 8 | 0x20, 100, 80, None, 200, 200),
            RECT::new(20, 40, 100, 80)
        );
        assert_eq!(
            place(size, 8, i32::MIN, i32::MAX, None, 200, 200),
            RECT::new(0, 160, 80, 200)
        );
        let excluded = RECT::new(2, 5, 82, 45);
        let placed = place(size, 0x40, 4, 8, Some(excluded), 200, 200);
        assert_eq!(placed, RECT::new(4, 45, 84, 85));
    }
}
