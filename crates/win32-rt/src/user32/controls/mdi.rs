//! MDI clients, child creation, activation and menu state.
//!
//! Adapted from Wine 12.0-rc2 dlls/user32/mdi.c and dlls/user32/win.c.
//! Copyright 1993-1994 Alexandre Julliard, 1994 Bob Amstadt,
//! 1995-1996 Alex Korobka. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! HWNDs and menu handles use the regular USER32 tables. Each state
//! transition releases the MDI lock before invoking a window procedure.

use super::*;
use std::ptr::{null, null_mut};

mod chooser;
mod frame_menu;

const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
const WS_EX_MDICHILD: u32 = 0x40;
const MDIS_ALLCHILDSTYLES: u32 = 1;

const WM_CHILDACTIVATE: u32 = 0x22;
const WM_MDICALCCHILDSCROLL: u32 = 0x3f;
const WM_HSCROLL: u32 = 0x114;
const WM_VSCROLL: u32 = 0x115;
const WM_MENUCHAR: u32 = 0x120;
const WM_PARENTNOTIFY: u32 = 0x210;
pub(super) const WM_MDICREATE: u32 = 0x220;
const WM_MDIDESTROY: u32 = 0x221;
const WM_MDIACTIVATE: u32 = 0x222;
const WM_MDIRESTORE: u32 = 0x223;
const WM_MDINEXT: u32 = 0x224;
const WM_MDIMAXIMIZE: u32 = 0x225;
const WM_MDITILE: u32 = 0x226;
const WM_MDICASCADE: u32 = 0x227;
const WM_MDIICONARRANGE: u32 = 0x228;
const WM_MDIGETACTIVE: u32 = 0x229;
const WM_MDISETMENU: u32 = 0x230;
const WM_MDIREFRESHMENU: u32 = 0x234;
const WM_NEXTMENU: u32 = 0x213;

const SC_SIZE: usize = 0xf000;
const SC_MOVE: usize = 0xf010;
const SC_MINIMIZE: usize = 0xf020;
const SC_MAXIMIZE: usize = 0xf030;
const SC_NEXTWINDOW: usize = 0xf040;
const SC_PREVWINDOW: usize = 0xf050;
const SC_CLOSE: usize = 0xf060;
const SC_RESTORE: usize = 0xf120;

#[derive(Clone, Default)]
struct Client {
    frame: usize,
    frame_menu: usize,
    window_menu: usize,
    first_id: u32,
    active: usize,
    zoomed: usize,
    total: u32,
    pending: bool,
    children: Vec<usize>,
    frame_title: Vec<u16>,
    decorations: Option<frame_menu::Decorations>,
    menu_count: usize,
}

fn clients() -> &'static Mutex<HashMap<usize, Client>> {
    static CLIENTS: OnceLock<Mutex<HashMap<usize, Client>>> = OnceLock::new();
    CLIENTS.get_or_init(Default::default)
}

fn change<T>(h: usize, f: impl FnOnce(&mut Client) -> T) -> Option<T> {
    clients().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&h).map(f)
}

fn state(h: usize) -> Option<Client> {
    change(h, |c| c.clone())
}

fn parent(child: usize) -> Option<usize> {
    let w = window::get(child)?;
    let d = w.data();
    (d.exstyle & WS_EX_MDICHILD != 0).then_some(d.parent)
}

fn eligible(child: usize, allow_minimized: bool) -> bool {
    window::get(child).is_some_and(|w| {
        let d = w.data();
        d.enabled && d.visible && (allow_minimized || !d.minimized)
    })
}

fn next(c: &Client, from: usize, previous: bool, allow_minimized: bool) -> usize {
    let count = c.children.len();
    let Some(start) = c.children.iter().position(|&h| h == from) else {
        return c
            .children
            .iter()
            .copied()
            .find(|&h| eligible(h, allow_minimized))
            .unwrap_or(0);
    };
    (1..count)
        .map(|i| c.children[(if previous { start + count - i } else { start + i }) % count])
        .find(|&h| eligible(h, allow_minimized))
        .unwrap_or(0)
}

fn defer_scroll(h: usize) {
    if change(h, |c| !std::mem::replace(&mut c.pending, true)) == Some(true) {
        message::post_message(h, WM_MDICALCCHILDSCROLL, 0, 0);
    }
}

pub(super) unsafe fn prepare(a: &mut window::CreateArgs) -> Option<Box<MdiCreate>> {
    let Some(c) = state(a.parent) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return None;
    };
    let w = window::get(a.parent)?;
    if w.tid != crate::teb::thread_id() {
        set_error(e::WINDOW_OF_OTHER_THREAD);
        return None;
    }
    let original = Box::new(MdiCreate {
        class: a.class_ptr,
        title: a.name_ptr,
        instance: a.instance,
        x: a.x,
        y: a.y,
        width: a.w,
        height: a.h,
        style: a.style,
        padding: 0,
        param: a.param as LPARAM,
    });
    if w.data().style & MDIS_ALLCHILDSTYLES != 0 {
        if a.style & ws::POPUP != 0 {
            set_error(e::INVALID_PARAMETER);
            return None;
        }
        a.style |= ws::CHILD | WS_CLIPSIBLINGS;
    } else {
        a.style &= !ws::POPUP;
        a.style |= ws::CHILD
            | ws::VISIBLE
            | WS_CLIPSIBLINGS
            | ws::CAPTION
            | ws::SYSMENU
            | ws::THICKFRAME
            | ws::MINIMIZEBOX
            | ws::MAXIMIZEBOX;
    }
    if c.zoomed != 0 && a.style & ws::VISIBLE != 0 {
        window::ShowWindow(c.zoomed as HWND, window::SW_SHOWNORMAL);
    }
    let (cx, cy) = window::client_size(a.parent)?;
    let spacing = (misc::GetSystemMetrics(4) + misc::GetSystemMetrics(33) - 1).max(1);
    let steps = cy.max(0) / (spacing * 3);
    let default = |n: i32| n == i32::MIN || n == 0x8000;
    if default(a.x) {
        a.x = (c.total % (steps + 1) as u32) as i32 * spacing;
        a.y = a.x;
    }
    if default(a.w) || a.w == 0 {
        a.w = (cx - steps * spacing).max(1);
    }
    if default(a.h) || a.h == 0 {
        a.h = (cy - steps * spacing).max(1);
    }
    if a.x.checked_add(a.w.max(1)).is_none() || a.y.checked_add(a.h.max(1)).is_none() {
        set_error(e::INVALID_PARAMETER);
        return None;
    }
    a.menu = c.first_id.wrapping_add(c.children.len() as u32) as usize;
    a.param = &*original as *const MdiCreate as usize;
    Some(original)
}

pub(super) unsafe fn created(child: usize) {
    let Some(h) = parent(child) else { return };
    if change(h, |c| {
        if c.children.contains(&child) {
            return false;
        }
        c.children.push(child);
        c.total = c.total.wrapping_add(1);
        true
    }) != Some(true)
    {
        return;
    }
    if eligible(child, false) {
        activate(h, child);
        if window::IsZoomed(child as HWND) != FALSE {
            zoom_changed(h, child, true);
        }
    } else {
        refresh(h);
    }
    defer_scroll(h);
}

pub(super) fn forget(h: usize) {
    let client = {
        let mut map = clients().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = map.remove(&h) {
            drop(map);
            unsafe {
                if let Some(d) = c.decorations {
                    frame_menu::remove(d);
                }
                remove_entries(&c);
            }
            return;
        }
        map.iter_mut().find_map(|(&client, c)| {
            let i = c.children.iter().position(|&child| child == h)?;
            c.children.remove(i);
            if c.active == h {
                c.active = 0;
            }
            if c.zoomed == h {
                c.zoomed = 0;
            }
            Some(client)
        })
    };
    let Some(client) = client else { return };
    let Some(c) = state(client) else { return };
    // A direct DestroyWindow may bypass WM_MDIDESTROY, including when a
    // child uses its own procedure instead of DefMDIChildProc.
    unsafe {
        if c.active == 0 {
            let to = next(&c, h, false, false);
            if to != 0 {
                activate(client, to);
            }
        }
        frame_menu::sync(client);
        refresh(client);
        update_title(client);
    }
    defer_scroll(client);
}

unsafe fn update_title(h: usize) {
    let Some(c) = state(h) else { return };
    if c.frame == 0 {
        return;
    }
    let mut text = c.frame_title;
    if c.zoomed != 0 {
        if let Some(child) = window::internal_text(c.zoomed).filter(|s| !s.is_empty()) {
            text.extend(" - [".encode_utf16());
            text.extend(child);
            text.push(b']' as u16);
        }
    }
    window::set_internal_text(c.frame, text);
}

unsafe fn remove_entries(c: &Client) {
    const MF_BYPOSITION: u32 = 0x400;
    if c.window_menu == 0 || c.menu_count == 0 || misc::IsMenu(c.window_menu) == FALSE {
        return;
    }
    let count = misc::GetMenuItemCount(c.window_menu);
    // Verify the ID sequence before unhooking it. An app can edit the same
    // menu between refreshes and its own commands must be preserved.
    for i in 0..count {
        if misc::GetMenuState(c.window_menu, i as u32, MF_BYPOSITION) & 0x800 == 0 {
            continue;
        }
        if misc::GetMenuItemID(c.window_menu, i + 1) != c.first_id {
            continue;
        }
        let mut removed = 0;
        for offset in 0..c.menu_count {
            if misc::GetMenuItemID(c.window_menu, i + 1) != c.first_id.wrapping_add(offset as u32) {
                break;
            }
            if misc::RemoveMenu(c.window_menu, (i + 1) as u32, MF_BYPOSITION) == FALSE {
                break;
            }
            removed += 1;
        }
        if removed != 0 {
            misc::RemoveMenu(c.window_menu, i as u32, MF_BYPOSITION);
        }
        break;
    }
}

unsafe fn refresh(h: usize) -> LRESULT {
    let Some(c) = state(h) else { return 0 };
    if c.window_menu == 0 || misc::IsMenu(c.window_menu) == FALSE {
        return 0;
    }
    remove_entries(&c);
    let mut count = 0usize;
    for child in c.children {
        let Some(w) = window::get(child) else { continue };
        let id = c.first_id.wrapping_add(count as u32);
        let mut text = {
            let mut d = w.data();
            if !d.visible {
                continue;
            }
            if count == chooser::LIMIT {
                drop(d);
                let label = crate::strings::to_wide_z("&More Windows...");
                if misc::AppendMenuW(c.window_menu, 0, id as usize, label.as_ptr()) != FALSE {
                    count += 1;
                }
                break;
            }
            d.id = id as usize;
            let mut title: Vec<u16> = format!("&{} ", count + 1).encode_utf16().collect();
            title.extend(d.text.iter().copied().take(chooser::TITLE_CAP - title.len()));
            title
        };
        text.push(0);
        if count == 0 && misc::AppendMenuW(c.window_menu, 0x800, 0, null()) == FALSE {
            break;
        }
        if misc::AppendMenuW(
            c.window_menu,
            if child == c.active { 8 } else { 0 },
            id as usize,
            text.as_ptr(),
        ) == FALSE
        {
            break;
        }
        count += 1;
    }
    change(h, |st| st.menu_count = count);
    c.frame_menu as LRESULT
}

unsafe fn activate(h: usize, child: usize) {
    let Some(c) = state(h) else { return };
    if child == c.active || child != 0 && (!c.children.contains(&child) || !eligible(child, true)) {
        return;
    }
    let previous = c.active;
    change(h, |st| st.active = child);
    if previous != 0 && window::exists(previous) {
        send_message(previous, wm::NCACTIVATE, 0, 0);
        send_message(previous, WM_MDIACTIVATE, previous, child as LPARAM);
    }
    if change(h, |st| st.active) != Some(child) {
        return;
    }
    if child != 0 {
        if c.zoomed == previous && previous != 0 && window::IsZoomed(previous as HWND) != FALSE {
            window::ShowWindow(previous as HWND, window::SW_RESTORE);
            if window::get(child).is_some_and(|w| w.data().style & ws::MAXIMIZEBOX != 0) {
                window::ShowWindow(child as HWND, window::SW_MAXIMIZE);
                zoom_changed(h, child, true);
            }
        }
        window::SetWindowPos(
            child as HWND,
            null_mut(),
            0,
            0,
            0,
            0,
            window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOACTIVATE,
        );
    }
    if change(h, |st| st.active) != Some(child) {
        return;
    }
    refresh(h);
    if child != 0 {
        if input::active_window() == c.frame && c.frame != 0 {
            send_message(child, wm::NCACTIVATE, 1, 0);
            if input::SetFocus(h as HWND) as usize == h {
                send_message(h, wm::SETFOCUS, h, 0);
            }
        }
        if change(h, |st| st.active) == Some(child) {
            send_message(child, WM_MDIACTIVATE, previous, child as LPARAM);
        }
    }
}

unsafe fn zoom_changed(h: usize, child: usize, zoomed: bool) {
    let old = change(h, |c| {
        if !c.children.contains(&child) || (!zoomed && child != c.zoomed) {
            return None;
        }
        Some(std::mem::replace(&mut c.zoomed, if zoomed { child } else { 0 }))
    })
    .flatten();
    let Some(previous) = old else { return };
    if zoomed && previous != 0 && previous != child {
        window::ShowWindow(previous as HWND, window::SW_SHOWNOACTIVATE);
    }
    frame_menu::sync(h);
    update_title(h);
    defer_scroll(h);
}

fn max_rect(h: usize, child: usize) -> Option<RECT> {
    let (cx, cy) = window::client_size(h)?;
    let w = window::get(child)?;
    let (style, exstyle) = {
        let d = w.data();
        (d.style, d.exstyle)
    };
    Some(window::window_from_client_for_scale(
        &RECT::new(0, 0, cx, cy),
        style,
        exstyle,
        monitor::scale_for_window(child),
    ))
}

// The guest may have selected a different awareness context since creating
// the window. Restore the caller's context on every early exit.
struct DpiGuard(isize);

impl Drop for DpiGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                misc::SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
}

impl DpiGuard {
    unsafe fn enter(hwnd: HWND) -> Option<Self> {
        let context = misc::GetWindowDpiAwarenessContext(hwnd);
        (context != 0).then(|| Self(misc::SetThreadDpiAwarenessContext(context)))
    }
}

pub(super) unsafe fn calc_scroll(hwnd: HWND, which: i32) {
    let Some(_scope) = DpiGuard::enter(hwnd) else { return };
    let h = hwnd as usize;
    let Some((cx, cy)) = window::client_size(h) else { return };
    let mut bounds = RECT::new(0, 0, cx, cy);
    for child in window::children_of(h) {
        let Some(w) = window::get(child) else { continue };
        let (style, r) = {
            let d = w.data();
            (d.style, d.rect)
        };
        if style & ws::MAXIMIZE != 0 {
            ShowScrollBar(hwnd, 3, FALSE);
            return;
        }
        if style & ws::VISIBLE == 0 || r.right <= r.left || r.bottom <= r.top {
            continue;
        }
        bounds.left = bounds.left.min(r.left);
        bounds.top = bounds.top.min(r.top);
        bounds.right = bounds.right.max(r.right);
        bounds.bottom = bounds.bottom.max(r.bottom);
    }
    let Some(w) = window::get(h) else { return };
    if w.data().style & (ws::HSCROLL | ws::VSCROLL) == 0 {
        return;
    }
    let set = |bar, min: i32, max: i32| {
        let info = [28u32, 1 | 4, min as u32, max as u32, 0, min.saturating_neg() as u32, 0];
        SetScrollInfo(hwnd, bar, info.as_ptr().cast(), TRUE);
    };
    if matches!(which, 0 | 3) {
        set(0, bounds.left, bounds.right.saturating_sub(cx));
    }
    if matches!(which, 1 | 3) {
        set(1, bounds.top, bounds.bottom.saturating_sub(cy));
    }
}

pub(super) unsafe fn scroll_children(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) {
    let Some(_scope) = DpiGuard::enter(hwnd) else { return };
    let Some((cx, cy)) = window::client_size(hwnd as usize) else {
        return;
    };
    let (bar, line, page) = match msg {
        WM_HSCROLL => (0, misc::GetSystemMetrics(3), cx / 2),
        WM_VSCROLL => (1, misc::GetSystemMetrics(2), cy / 2),
        _ => return,
    };
    let (mut min, mut max) = (0, 0);
    if GetScrollRange(hwnd, bar, &mut min, &mut max) == FALSE {
        return;
    }
    let old = GetScrollPos(hwnd, bar);
    let position = match wp as u16 {
        0 => old.saturating_sub(line),
        1 => old.saturating_add(line),
        2 => old.saturating_sub(page),
        3 => old.saturating_add(page),
        // Also accept the usual packed WM_[HV]SCROLL notification. The
        // exported helper's original convention passes LOWORD(lParam).
        4 => scroll::tracked_position(hwnd as usize, bar, wp).unwrap_or_else(|| {
            if wp >> 16 != 0 {
                (wp >> 16) as u16 as i32
            } else {
                lp as u16 as i32
            }
        }),
        5 => return,
        6 => min,
        7 => max,
        8 => {
            calc_scroll(hwnd, bar);
            return;
        }
        _ => return,
    }
    .clamp(min, max);
    SetScrollPos(hwnd, bar, position, TRUE);
    let shift = old.saturating_sub(GetScrollPos(hwnd, bar));
    if shift != 0 && window::exists(hwnd as usize) {
        let (dx, dy) = if bar == 1 { (0, shift) } else { (shift, 0) };
        window::ScrollWindowEx(hwnd, dx, dy, null(), null(), 0, null_mut(), 1 | 2 | 4);
    }
}

/// A send can time out after the receiver has started. Embed both converted
/// strings in the very buffer moved into its queue. Never grow the buffer
/// after installing interior pointers in the MDICREATESTRUCTW.
pub(super) unsafe fn capture_ansi(lp: LPARAM) -> Result<Vec<u16>, ()> {
    if !guest::valid(lp as usize, std::mem::size_of::<MdiCreate>(), false) {
        set_error(e::NOACCESS);
        return Err(());
    }
    let mut create = (lp as *const MdiCreate).read_unaligned();
    let capture = |p: usize| -> Result<Vec<u16>, ()> {
        if p <= u16::MAX as usize {
            return Ok(Vec::new());
        }
        let text = guest::text(p as *const u8, true, 65536).ok_or_else(|| set_error(e::NOACCESS))?;
        Ok(crate::strings::to_wide_z(&text))
    };
    let class = capture(create.class)?;
    let title = capture(create.title)?;
    let header = std::mem::size_of::<MdiCreate>() / 2;
    let title_pos = header.checked_add(class.len()).ok_or_else(|| set_error(8))?;
    let size = title_pos.checked_add(title.len()).ok_or_else(|| set_error(8))?;
    let mut storage = Vec::<u16>::new();
    storage.try_reserve_exact(size).map_err(|_| set_error(8))?;
    storage.resize(header, 0);
    storage.extend_from_slice(&class);
    storage.extend_from_slice(&title);
    let base = storage.as_mut_ptr();
    if !class.is_empty() {
        create.class = base.add(header) as usize;
    }
    if !title.is_empty() {
        create.title = base.add(title_pos) as usize;
    }
    base.cast::<MdiCreate>().write_unaligned(create);
    Ok(storage)
}

pub(super) unsafe fn create(mut args: MdiCreate, h: HWND, ansi: bool) -> HWND {
    if state(h as usize).is_none() {
        set_error(e::INVALID_WINDOW_HANDLE);
        return null_mut();
    }
    let read = |p: usize| {
        if p <= u16::MAX as usize {
            return Some(Vec::new());
        }
        guest::text(p as *const u8, ansi, 65536).map(|s| crate::strings::to_wide_z(&s))
    };
    let (Some(class), Some(title)) = (read(args.class), read(args.title)) else {
        set_error(e::NOACCESS);
        return null_mut();
    };
    if !class.is_empty() {
        args.class = class.as_ptr() as usize;
    }
    if !title.is_empty() {
        args.title = title.as_ptr() as usize;
    }
    window::CreateWindowExW(
        WS_EX_MDICHILD,
        args.class as LPCWSTR,
        args.title as LPCWSTR,
        args.style,
        args.x,
        args.y,
        args.width,
        args.height,
        h,
        0,
        args.instance as HINSTANCE,
        args.param as LPVOID,
    )
}

unsafe fn init(h: usize, lp: LPARAM) -> LRESULT {
    if !guest::valid(lp as usize, std::mem::size_of::<window::CREATESTRUCT>(), false) {
        set_error(e::NOACCESS);
        return -1;
    }
    let cs = (lp as *const window::CREATESTRUCT).read_unaligned();
    // CLIENTCREATESTRUCT: HMENU hWindowMenu, UINT idFirstChild.
    if !guest::valid(cs.create_params, 12, false) {
        set_error(e::INVALID_PARAMETER);
        return -1;
    }
    let p = cs.create_params as *const u8;
    let frame = cs.parent;
    let window_menu = p.cast::<usize>().read_unaligned();
    let first_id = p.add(8).cast::<u32>().read_unaligned();
    let client = Client {
        frame,
        window_menu,
        first_id,
        frame_menu: misc::GetMenu(frame as HWND),
        frame_title: window::internal_text(frame).unwrap_or_default(),
        ..Client::default()
    };
    clients().lock().unwrap_or_else(|e| e.into_inner()).insert(h, client);
    0
}

unsafe fn set_menu(h: usize, c: &Client, frame_menu: usize, window_menu: usize) -> LRESULT {
    if (frame_menu != 0 && misc::IsMenu(frame_menu) == FALSE)
        || (window_menu != 0 && misc::IsMenu(window_menu) == FALSE)
    {
        set_error(1401); // ERROR_INVALID_MENU_HANDLE
        return 0;
    }
    if frame_menu != 0 && frame_menu != c.frame_menu && misc::SetMenu(c.frame as HWND, frame_menu) == FALSE {
        return 0;
    }
    if window_menu != 0 && c.window_menu != window_menu {
        remove_entries(c);
        change(h, |c| {
            c.window_menu = window_menu;
            c.menu_count = 0;
        });
    }
    if frame_menu != 0 {
        change(h, |c| c.frame_menu = frame_menu);
    }
    frame_menu::sync(h);
    refresh(h);
    if frame_menu != 0 && c.frame_menu != frame_menu {
        c.frame_menu as LRESULT
    } else {
        0
    }
}

pub(super) unsafe fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let h = hwnd as usize;
    if msg == wm::CREATE {
        return init(h, lp);
    }
    let Some(c) = state(h) else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    match msg {
        wm::DESTROY => {
            clients().lock().unwrap_or_else(|e| e.into_inner()).remove(&h);
            if let Some(d) = c.decorations {
                frame_menu::remove(d);
            }
            remove_entries(&c);
            if c.zoomed != 0 {
                window::set_internal_text(c.frame, c.frame_title);
            }
            0
        }
        WM_MDICREATE => {
            if !guest::valid(lp as usize, std::mem::size_of::<MdiCreate>(), false) {
                set_error(e::NOACCESS);
                return 0;
            }
            create((lp as *const MdiCreate).read_unaligned(), hwnd, false) as LRESULT
        }
        WM_MDIDESTROY => {
            if c.children.contains(&wp) {
                if c.active == wp {
                    activate(h, next(&c, wp, false, true));
                }
                window::DestroyWindow(wp as HWND);
            }
            0
        }
        WM_MDIGETACTIVE => {
            if lp != 0 {
                if !guest::valid(lp as usize, 4, true) {
                    set_error(e::NOACCESS);
                    return 0;
                }
                (lp as *mut BOOL)
                    .write_unaligned((c.active != 0 && window::IsZoomed(c.active as HWND) != FALSE) as BOOL);
            }
            c.active as LRESULT
        }
        WM_MDIACTIVATE => {
            if c.children.contains(&wp) {
                activate(h, wp);
            }
            0
        }
        WM_MDINEXT => {
            let from = if wp != 0 { wp } else { c.active };
            let target = next(&c, from, lp != 0, true);
            if target != 0 {
                activate(h, target);
            }
            if lp == 0 && from != 0 && c.children.contains(&from) {
                window::SetWindowPos(
                    from as HWND,
                    window::HWND_BOTTOM as HWND,
                    0,
                    0,
                    0,
                    0,
                    window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOACTIVATE,
                );
            }
            0
        }
        WM_MDIMAXIMIZE | WM_MDIRESTORE => {
            if c.children.contains(&wp) {
                let maximize = msg == WM_MDIMAXIMIZE;
                window::ShowWindow(
                    wp as HWND,
                    if maximize {
                        window::SW_MAXIMIZE
                    } else {
                        window::SW_SHOWNORMAL
                    },
                );
                activate(h, wp);
                zoom_changed(h, wp, maximize);
            }
            0
        }
        WM_MDIICONARRANGE => {
            window::ArrangeIconicWindows(hwnd);
            calc_scroll(hwnd, 3);
            0
        }
        WM_MDITILE | WM_MDICASCADE => {
            if c.zoomed != 0 {
                send_message(h, WM_MDIRESTORE, c.zoomed, 0);
            }
            if msg == WM_MDITILE {
                ShowScrollBar(hwnd, 3, FALSE);
                window::TileChildWindows(hwnd, wp as u32);
            } else {
                window::CascadeChildWindows(hwnd, wp as u32);
            }
            defer_scroll(h);
            0
        }
        WM_MDIREFRESHMENU => refresh(h),
        WM_MDISETMENU => set_menu(h, &c, wp, lp as usize),
        WM_HSCROLL | WM_VSCROLL => {
            scroll_children(hwnd, msg, wp, lp);
            0
        }
        WM_MDICALCCHILDSCROLL => {
            if change(h, |c| std::mem::take(&mut c.pending)) == Some(true) {
                calc_scroll(hwnd, 3);
            }
            0
        }
        WM_PARENTNOTIFY => {
            if wp as u16 == wm::CREATE as u16 && parent(lp as usize) == Some(h) {
                created(lp as usize);
            }
            0
        }
        wm::SETFOCUS => {
            if c.active != 0 && eligible(c.active, false) {
                input::SetFocus(c.active as HWND);
            }
            0
        }
        wm::NCACTIVATE => {
            if c.active != 0 {
                send_message(c.active, msg, wp, lp);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        wm::SIZE => {
            if c.zoomed != 0 {
                if let Some(r) = max_rect(h, c.zoomed) {
                    window::MoveWindow(c.zoomed as HWND, r.left, r.top, r.width(), r.height(), TRUE);
                }
            } else {
                defer_scroll(h);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn close_enabled(h: usize) -> bool {
    let Some(w) = window::get(h) else { return false };
    if w.class.style.load(std::sync::atomic::Ordering::Relaxed) & 0x200 != 0 {
        return false;
    }
    let menu = misc::GetSystemMenu(h as HWND, FALSE);
    menu == 0 || misc::GetMenuState(menu, SC_CLOSE as u32, 0) & 3 == 0
}

pub(super) unsafe fn translate(hwnd: HWND, ptr: *const MSG) -> BOOL {
    if !guest::valid(ptr as usize, std::mem::size_of::<MSG>(), false) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let m = ptr.read_unaligned();
    if !matches!(m.message, wm::KEYDOWN | wm::SYSKEYDOWN) {
        return FALSE;
    }
    let Some(c) = state(hwnd as usize) else { return FALSE };
    if c.active == 0
        || window::IsWindowEnabled(c.active as HWND) == FALSE
        || input::GetKeyState(0x11) >= 0
        || input::GetKeyState(0x12) < 0
    {
        return FALSE;
    }
    let command = match m.wparam {
        0x75 | 9 => {
            if input::GetKeyState(0x10) < 0 {
                SC_NEXTWINDOW
            } else {
                SC_PREVWINDOW
            }
        }
        0x73 | 2 if close_enabled(c.active) => SC_CLOSE,
        _ => return FALSE,
    };
    send_message(c.active, wm::SYSCOMMAND, command, m.wparam as LPARAM);
    TRUE
}

unsafe fn next_menu(lp: LPARAM, menu: usize, target: usize) {
    let p = lp as *mut usize;
    p.add(1).write_unaligned(menu);
    p.add(2).write_unaligned(target);
}

unsafe fn default_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, ansi: bool) -> LRESULT {
    if !ansi {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    match msg {
        wm::GETTEXT | wm::GETTEXTLENGTH => {
            let text = window::internal_text(hwnd as usize).unwrap_or_default();
            if msg == wm::GETTEXTLENGTH {
                String::from_utf16_lossy(&text).len() as LRESULT
            } else {
                edit::ansi_out(&text, lp, wp as u32 as usize, false)
            }
        }
        _ => defproc::DefWindowProcA(hwnd, msg, wp, lp),
    }
}

pub(super) unsafe fn frame(hwnd: HWND, client: HWND, msg: u32, wp: WPARAM, lp: LPARAM, ansi: bool) -> LRESULT {
    let h = client as usize;
    let Some(c) = state(h).filter(|c| c.frame == hwnd as usize) else {
        return default_proc(hwnd, msg, wp, lp, ansi);
    };
    match msg {
        wm::COMMAND => {
            let id = wp & 0xffff;
            if lp == 0 && c.menu_count > chooser::LIMIT && id == c.first_id.wrapping_add(chooser::LIMIT as u32) as usize
            {
                if let Some(child) = chooser::select(h, hwnd) {
                    send_message(h, WM_MDIACTIVATE, child, 0);
                }
                return 0;
            }
            let target = c
                .children
                .iter()
                .copied()
                .find(|&child| window::get(child).is_some_and(|w| w.data().id == id));
            if let Some(child) = target {
                send_message(h, WM_MDIACTIVATE, child, 0);
            } else if c.zoomed != 0
                && matches!(
                    id,
                    SC_SIZE
                        | SC_MOVE
                        | SC_MINIMIZE
                        | SC_MAXIMIZE
                        | SC_NEXTWINDOW
                        | SC_PREVWINDOW
                        | SC_CLOSE
                        | SC_RESTORE
                )
                && (id != SC_CLOSE || close_enabled(c.zoomed))
            {
                return send_message(c.zoomed, wm::SYSCOMMAND, wp, lp);
            }
        }
        wm::NCACTIVATE => {
            send_message(h, msg, wp, lp);
        }
        wm::SETTEXT => {
            let text = if lp == 0 {
                String::new()
            } else {
                let Some(text) = guest::text(lp as *const u8, ansi, 65536) else {
                    set_error(e::NOACCESS);
                    return 0;
                };
                text
            };
            change(h, |c| c.frame_title = crate::strings::to_wide(&text));
            update_title(h);
            return 1;
        }
        wm::SETFOCUS => {
            input::SetFocus(client);
        }
        wm::SIZE => {
            window::MoveWindow(client, 0, 0, lp as u16 as i32, (lp >> 16) as u16 as i32, TRUE);
        }
        WM_NEXTMENU if guest::valid(lp as usize, 24, true) => {
            let current = (lp as *const usize).read_unaligned();
            if window::IsIconic(hwnd) == FALSE
                && c.active != 0
                && window::IsZoomed(c.active as HWND) == FALSE
                && ((wp == 0x25 && misc::GetMenu(hwnd) == current)
                    || (wp == 0x27 && misc::GetSystemMenu(hwnd, FALSE) == current))
            {
                next_menu(lp, misc::GetSystemMenu(c.active as HWND, FALSE), c.active);
            }
            return 0;
        }
        _ => {}
    }
    default_proc(hwnd, msg, wp, lp, ansi)
}

pub(super) unsafe fn child(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, ansi: bool) -> LRESULT {
    let child = hwnd as usize;
    let Some((client, c)) = parent(child).and_then(|h| state(h).map(|c| (h, c))) else {
        return default_proc(hwnd, msg, wp, lp, ansi);
    };
    match msg {
        wm::SETTEXT => {
            let result = default_proc(hwnd, msg, wp, lp, ansi);
            if child == c.zoomed {
                update_title(client);
            }
            refresh(client);
            return result;
        }
        wm::GETMINMAXINFO => {
            if !guest::valid(lp as usize, std::mem::size_of::<window::MINMAXINFO>(), true) {
                set_error(e::NOACCESS);
                return 0;
            }
            if let Some(r) = max_rect(client, child) {
                let p = lp as *mut window::MINMAXINFO;
                std::ptr::addr_of_mut!((*p).max_size).write_unaligned(POINT {
                    x: r.width(),
                    y: r.height(),
                });
                std::ptr::addr_of_mut!((*p).max_position).write_unaligned(POINT { x: r.left, y: r.top });
            }
            return 0;
        }
        WM_MENUCHAR => return make_long(0, 1),
        wm::CLOSE => {
            send_message(client, WM_MDIDESTROY, child, 0);
            return 0;
        }
        wm::SETFOCUS | WM_CHILDACTIVATE => {
            activate(client, child);
        }
        wm::SYSCOMMAND => match wp & 0xfff0 {
            SC_NEXTWINDOW | SC_PREVWINDOW => {
                send_message(client, WM_MDINEXT, c.active, ((wp & 0xfff0) == SC_PREVWINDOW) as LPARAM);
                return 0;
            }
            SC_MOVE if c.zoomed == child => return 0,
            SC_MAXIMIZE if c.zoomed == child => return send_message(c.frame, msg, wp, lp),
            _ => {}
        },
        wm::SHOWWINDOW | wm::MOVE => defer_scroll(client),
        wm::SIZE => {
            zoom_changed(client, child, wp == window::SIZE_MAXIMIZED);
            if wp == window::SIZE_MINIMIZED {
                let target = next(&c, child, false, false);
                if target != 0 {
                    activate(client, target);
                }
            }
            defer_scroll(client);
        }
        WM_NEXTMENU if guest::valid(lp as usize, 24, true) => {
            if wp == 0x25 {
                next_menu(lp, misc::GetSystemMenu(c.frame as HWND, FALSE), c.frame);
            }
            if wp == 0x27 {
                next_menu(lp, misc::GetMenu(c.frame as HWND), c.frame);
            }
            return 0;
        }
        wm::SYSCHAR if wp == b'-' as usize => {
            send_message(child, wm::SYSCOMMAND, 0xf100, 0x20);
            return 0;
        }
        _ => {}
    }
    default_proc(hwnd, msg, wp, lp, ansi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::user32::{class, register_typed_host_wndproc, EXPORTS, TEST_SERIAL};
    use std::sync::atomic::{AtomicIsize, Ordering};

    static ORIGINAL_PARAM: AtomicIsize = AtomicIsize::new(0);

    unsafe extern "win64" fn document(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == wm::NCCREATE && lp != 0 {
            let cs = (lp as *const window::CREATESTRUCT).read_unaligned();
            if cs.exstyle & WS_EX_MDICHILD != 0 && cs.create_params != 0 {
                let args = (cs.create_params as *const MdiCreate).read_unaligned();
                ORIGINAL_PARAM.store(args.param, Ordering::Relaxed);
            }
        }
        DefMDIChildProcW(hwnd, msg, wp, lp)
    }

    unsafe fn frame_window(style: u32) -> HWND {
        let frame = window::CreateWindowExW(
            0,
            to_wide_z("Static").as_ptr(),
            to_wide_z("Workspace").as_ptr(),
            ws::POPUP | style,
            10,
            10,
            320,
            240,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!frame.is_null());
        frame
    }

    unsafe fn client_window(frame: HWND, menu: usize, style: u32) -> HWND {
        let mut raw = [0u8; 17];
        let p = raw.as_mut_ptr().add(1);
        p.cast::<usize>().write_unaligned(menu);
        p.add(8).cast::<u32>().write_unaligned(500);
        let hwnd = window::CreateWindowExW(
            0,
            to_wide_z("MDICLIENT").as_ptr(),
            null(),
            ws::CHILD | ws::VISIBLE | style,
            0,
            0,
            320,
            240,
            frame,
            42,
            null_mut(),
            p.cast(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    #[test]
    fn maximize_switch_and_restore_preserve_frame_and_child_menu_entries() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let frame = frame_window(0);
            let _frame_guard = super::super::tests::WindowGuard(frame);
            let old = misc::CreateMenu();
            let new = misc::CreateMenu();
            // A caller-owned entry may even have a system command ID.
            assert_eq!(
                misc::AppendMenuW(old, 0, SC_CLOSE, to_wide_z("Application").as_ptr()),
                TRUE
            );
            assert_eq!(misc::SetMenu(frame, old), TRUE);
            let client = client_window(frame, 0, 0) as usize;
            let child = CreateMDIWindowW(
                to_wide_z("Static").as_ptr(),
                to_wide_z("Document").as_ptr(),
                0,
                0,
                0,
                120,
                80,
                client as HWND,
                null_mut(),
                0,
            );
            let system = misc::GetSystemMenu(child, FALSE);
            assert_ne!(system, 0);
            assert_eq!(misc::SetMenuDefaultItem(system, SC_MOVE as u32, 0), TRUE);
            misc::EnableMenuItem(system, SC_SIZE as u32, 2);
            let send = |msg, wp| send_message(client, msg, wp, 0);
            send(WM_MDIMAXIMIZE, child as usize);
            assert_eq!(misc::GetSubMenu(old, 0), system);
            assert_eq!(misc::GetMenuItemCount(old), 5);
            assert_eq!(misc::GetMenuItemID(old, 1), SC_CLOSE as u32);
            assert_eq!(misc::GetMenuItemID(old, 2), SC_MINIMIZE as u32);
            assert_eq!(misc::GetMenuItemID(old, 3), SC_RESTORE as u32);
            assert_eq!(misc::GetMenuItemID(old, 4), SC_CLOSE as u32);
            assert_eq!(misc::GetMenuState(system, SC_SIZE as u32, 0) & 3, 1);
            assert_eq!(misc::GetMenuDefaultItem(system, 0, 1), SC_CLOSE as u32);
            send(WM_MDIMAXIMIZE, child as usize);
            assert_eq!(misc::GetMenuItemCount(old), 5);
            assert_eq!(send(WM_MDISETMENU, new), old as LRESULT);
            assert_eq!(misc::GetMenuItemCount(old), 1);
            assert_eq!(misc::GetMenuItemID(old, 0), SC_CLOSE as u32);
            assert_eq!(misc::GetSubMenu(new, 0), system);
            assert_eq!(misc::GetMenuItemCount(new), 4);
            assert_eq!(misc::DestroyMenu(old), TRUE);
            send(WM_MDIRESTORE, child as usize);
            assert_eq!(misc::GetMenuItemCount(new), 0);
            assert_eq!(misc::GetMenuState(system, SC_SIZE as u32, 0) & 3, 2);
            assert_eq!(misc::GetMenuDefaultItem(system, 0, 1), SC_MOVE as u32);
            send(WM_MDIMAXIMIZE, child as usize);
            assert_eq!(window::DestroyWindow(child), TRUE);
            assert_eq!(misc::GetMenuItemCount(new), 0);
            assert_eq!(misc::IsMenu(system), FALSE);
            assert_eq!(window::DestroyWindow(frame), TRUE);
            assert_eq!(misc::IsMenu(new), FALSE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn overflow_menu_invokes_real_modal_chooser_and_revalidates_selection() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let frame = frame_window(0);
            let _frame_guard = super::super::tests::WindowGuard(frame);
            let menu = misc::CreatePopupMenu();
            let client = client_window(frame, menu, 0);
            let children = (0..11)
                .map(|n| {
                    let title = to_wide_z(&format!("Document {n}"));
                    let child = CreateMDIWindowW(
                        to_wide_z("Static").as_ptr(),
                        title.as_ptr(),
                        0,
                        0,
                        0,
                        110,
                        80,
                        client,
                        null_mut(),
                        0,
                    );
                    assert!(!child.is_null());
                    child as usize
                })
                .collect::<Vec<_>>();
            assert_eq!(misc::GetMenuItemCount(menu), 11); // Separator + 9 child commands + More Windows
            assert_eq!(misc::GetMenuItemID(menu, 10), 509);
            let mut title = [0u16; 64];
            let n = misc::GetMenuStringW(menu, 509, title.as_mut_ptr(), 64, 0);
            assert_eq!(String::from_utf16_lossy(&title[..n as usize]), "&More Windows...");
            let q = message::queue_of(crate::teb::thread_id()).unwrap();
            let post_choice = |id: usize, row: usize| {
                q.call(move || {
                    let dialog = window::FindWindowW(null(), to_wide_z("Select Window").as_ptr());
                    if dialog.is_null() {
                        // A missing dialog is a failed test, never wait on an empty queue.
                        message::PostQuitMessage(1);
                        return;
                    }
                    let list = dialog::GetDlgItem(dialog, 100) as usize;
                    assert_eq!(send_message(list, list::LB_GETCOUNT, 0, 0), 11);
                    assert_eq!(send_message(list, list::LB_GETCURSEL, 0, 0), 9);
                    assert_eq!(send_message(list, list::LB_SETCURSEL, row, 0), row as LRESULT);
                    assert_eq!(message::PostMessageW(dialog, wm::COMMAND, id, list as LPARAM), TRUE);
                });
                DefFrameProcW(frame, client, wm::COMMAND, 509, 0);
                assert_ne!(window::IsWindowEnabled(frame), FALSE);
                send_message(client as usize, WM_MDIGETACTIVE, 0, 0) as usize
            };
            assert_eq!(post_choice(1, 9), children[9]);
            assert_eq!(post_choice(2, 1), children[9]);
            assert_eq!(post_choice((2 << 16) | 100, 10), children[10]);
            send_message(client as usize, WM_MDIDESTROY, children[10], 0);
            send_message(client as usize, WM_MDIDESTROY, children[9], 0);
            assert_eq!(misc::GetMenuItemCount(menu), 10);
            assert_eq!(misc::GetMenuItemID(menu, 9), 508);
            assert_eq!(window::DestroyWindow(frame), TRUE);
            assert_eq!(misc::DestroyMenu(menu), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn mdi_create_ansi_and_wide_share_lifetime_ids_menu_and_accelerators() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let cls = to_wide_z("MdiTestDocument");
            let mut wc: class::WNDCLASSEX = std::mem::zeroed();
            wc.cb_size = std::mem::size_of_val(&wc) as u32;
            wc.class_name = cls.as_ptr() as usize;
            wc.wndproc = register_typed_host_wndproc(document);
            assert_ne!(class::RegisterClassExW(&wc), 0);
            let frame = frame_window(0);
            let _frame_guard = super::super::tests::WindowGuard(frame);
            let menu = misc::CreatePopupMenu();
            let client = client_window(frame, menu, 0);
            let original = 0x1234_5678_9abc_def0isize;
            let first = CreateMDIWindowW(
                cls.as_ptr(),
                to_wide_z("One").as_ptr(),
                0,
                i32::MIN,
                i32::MIN,
                i32::MIN,
                i32::MIN,
                client,
                null_mut(),
                original,
            );
            assert!(!first.is_null());
            assert_eq!(ORIGINAL_PARAM.load(Ordering::Relaxed), original);
            assert_eq!(dialog::GetDlgCtrlID(first), 500);
            assert_eq!(window::GetParent(first), client);
            assert_eq!(message::SendMessageW(client, WM_MDIGETACTIVE, 0, 0), first as LRESULT);
            let args = MdiCreate {
                class: c"MdiTestDocument".as_ptr() as usize,
                title: c"Two".as_ptr() as usize,
                instance: 0,
                x: 3,
                y: 4,
                width: 140,
                height: 80,
                style: 0,
                padding: 0,
                param: original + 1,
            };
            let mut bytes = [0xaau8; 58];
            let p = bytes.as_mut_ptr().add(1);
            p.cast::<MdiCreate>().write_unaligned(args);
            let second = message::SendMessageA(client, WM_MDICREATE, 0, p as LPARAM) as HWND;
            assert!(!second.is_null());
            assert_eq!(ORIGINAL_PARAM.load(Ordering::Relaxed), original + 1);
            assert_eq!((bytes[0], bytes[57]), (0xaa, 0xaa));
            assert_eq!(dialog::GetDlgCtrlID(second), 501);
            assert_eq!(misc::GetMenuItemCount(menu), 3);
            assert_eq!(misc::GetMenuItemID(menu, 2), 501);
            assert_eq!(misc::GetMenuState(menu, 501, 0) & 8, 8);
            assert_eq!(message::SendMessageW(client, WM_MDIGETACTIVE, 0, 0), second as LRESULT);
            DefFrameProcA(frame, client, wm::COMMAND, 500, 0);
            assert_eq!(message::SendMessageA(client, WM_MDIGETACTIVE, 0, 0), first as LRESULT);
            let mut saved = [0u8; 256];
            assert_eq!(input::GetKeyboardState(saved.as_mut_ptr()), TRUE);
            let mut keys = [0u8; 256];
            let key = MSG {
                hwnd: first as usize,
                message: wm::KEYDOWN,
                wparam: 0x75,
                ..MSG::default()
            };
            input::SetKeyboardState(keys.as_ptr());
            assert_eq!(TranslateMDISysAccel(client, &key), FALSE);
            keys[0x11] = 0x80;
            input::SetKeyboardState(keys.as_ptr());
            let translated = TranslateMDISysAccel(client, &key);
            input::SetKeyboardState(saved.as_ptr());
            assert_eq!(translated, TRUE);
            assert_eq!(message::SendMessageW(client, WM_MDIGETACTIVE, 0, 0), second as LRESULT);
            message::SendMessageW(client, WM_MDIMAXIMIZE, second as usize, 0);
            let mut result = [0u8; 6];
            let zoom = result.as_mut_ptr().add(1).cast::<BOOL>();
            assert_eq!(
                message::SendMessageW(client, WM_MDIGETACTIVE, 0, zoom as LPARAM),
                second as LRESULT
            );
            assert_eq!(zoom.read_unaligned(), TRUE);
            assert_eq!(
                window::client_size(second as usize),
                window::client_size(client as usize)
            );
            let title = to_wide_z("Editor");
            DefFrameProcW(frame, client, wm::SETTEXT, 0, title.as_ptr() as LPARAM);
            assert_eq!(
                window::internal_text(frame as usize).unwrap(),
                crate::strings::to_wide("Editor - [Two]")
            );
            DefMDIChildProcA(second, wm::SETTEXT, 0, c"Other".as_ptr() as LPARAM);
            assert_eq!(
                window::internal_text(frame as usize).unwrap(),
                crate::strings::to_wide("Editor - [Other]")
            );
            message::SendMessageW(client, WM_MDIRESTORE, second as usize, 0);
            assert_eq!(
                window::internal_text(frame as usize).unwrap(),
                crate::strings::to_wide("Editor")
            );
            message::SendMessageW(client, WM_MDIDESTROY, first as usize, 0);
            assert_eq!(window::IsWindow(first), FALSE);
            assert_eq!(misc::GetMenuItemCount(menu), 2);
            assert_eq!(dialog::GetDlgCtrlID(second), 500);
            message::SendMessageW(second, wm::CLOSE, 0, 0);
            assert_eq!(window::IsWindow(second), FALSE);
            assert_eq!(misc::GetMenuItemCount(menu), 0);
            assert_eq!(window::DestroyWindow(frame), TRUE);
            assert!(state(client as usize).is_none());
            assert_eq!(misc::DestroyMenu(menu), TRUE);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn mdi_styles_reject_invalid_parents_and_preserve_invisible_children() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let frame = frame_window(0);
            let _frame_guard = super::super::tests::WindowGuard(frame);
            let client = client_window(frame, 0, MDIS_ALLCHILDSTYLES);
            let create = |p, style| {
                CreateMDIWindowA(
                    c"Static".as_ptr().cast(),
                    c"child".as_ptr().cast(),
                    style,
                    3,
                    4,
                    50,
                    40,
                    p,
                    null_mut(),
                    0,
                )
            };
            assert!(create(frame, 0).is_null());
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert!(create(client, ws::POPUP).is_null());
            let child = create(client, 0);
            assert!(!child.is_null());
            assert_eq!(window::GetParent(child), client);
            assert_eq!(message::SendMessageA(client, WM_MDIGETACTIVE, 0, 0), 0);
            assert_eq!(message::SendMessageA(client, WM_MDICREATE, 0, 1), 0);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(window::DestroyWindow(frame), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn mdi_scroll_helpers_move_visible_children_and_preserve_dpi_context() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let frame = frame_window(ws::VISIBLE | ws::HSCROLL | ws::VSCROLL);
            let _frame_guard = super::super::tests::WindowGuard(frame);
            let child = window::CreateWindowExW(
                0,
                to_wide_z("Static").as_ptr(),
                null(),
                ws::VISIBLE | ws::CHILD,
                0,
                0,
                480,
                330,
                frame,
                41,
                null_mut(),
                null_mut(),
            );
            let (cx, cy) = window::client_size(frame as usize).unwrap();
            let dpi = misc::GetThreadDpiAwarenessContext();
            CalcChildScroll(frame, 3);
            let (mut lo, mut hi) = (0, 0);
            assert_eq!(GetScrollRange(frame, 0, &mut lo, &mut hi), TRUE);
            assert_eq!((lo, hi), (0, 480 - cx));
            assert_eq!(GetScrollRange(frame, 1, &mut lo, &mut hi), TRUE);
            assert_eq!((lo, hi), (0, 330 - cy));
            ScrollChildren(frame, WM_HSCROLL, 1, 0);
            ScrollChildren(frame, WM_VSCROLL, 4, 20);
            let rect = window::get(child as usize).unwrap().data().rect;
            assert_eq!((rect.left, rect.top), (-17, -20));
            assert_eq!(GetScrollPos(frame, 0), 17);
            assert_eq!(GetScrollPos(frame, 1), 20);
            assert_eq!(misc::GetThreadDpiAwarenessContext(), dpi);
            assert_eq!(window::DestroyWindow(frame), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn mdi_exports_match_the_typed_procedures() {
        let _: unsafe extern "win64" fn(LPCWSTR, LPCWSTR, u32, i32, i32, i32, i32, HWND, HINSTANCE, LPARAM) -> HWND =
            CreateMDIWindowW;
        let _: unsafe extern "win64" fn(HWND, HWND, u32, WPARAM, LPARAM) -> LRESULT = DefFrameProcA;
        for (name, func) in [
            ("CalcChildScroll", CalcChildScroll as *const ()),
            ("ScrollChildren", ScrollChildren as *const ()),
            ("CreateMDIWindowA", CreateMDIWindowA as *const ()),
            ("CreateMDIWindowW", CreateMDIWindowW as *const ()),
            ("DefFrameProcA", DefFrameProcA as *const ()),
            ("DefFrameProcW", DefFrameProcW as *const ()),
            ("DefMDIChildProcA", DefMDIChildProcA as *const ()),
            ("DefMDIChildProcW", DefMDIChildProcW as *const ()),
            ("TranslateMDISysAccel", TranslateMDISysAccel as *const ()),
        ] {
            assert!(EXPORTS.iter().any(|e| e.name == name && e.ptr.0 == func), "{name}");
        }
    }
}
