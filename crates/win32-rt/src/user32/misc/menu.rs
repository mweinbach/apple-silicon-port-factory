//! In-process Win32 menu objects, popup tracking and resource templates.
//! No menu lock may be held across a window callback.
//!
//! Adapted from Wine 12.0-rc2 dlls/user32/menu.c and dlls/win32u/menu.c
//! Copyright 1993 Martin Ayotte, 1994 Alexandre Julliard, 1997 Morten Welinder,
//! 2005 Maxime Bellengé, 2006 Phil Krylov, 1993 Robert J. Amstadt,
//! 1995, 2009 Alexandre Julliard. LGPL-2.1-or-later.

use crate::types::*;
use crate::user32::{e, guest, set_error, window, ws};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

pub(super) mod bar;
pub(super) mod cap384;
mod shared521;
pub use shared521::NtUserGetSysMenuOffset;
pub(super) mod tracking;

pub use self::cap384::{NtUserSetUserObjectCapability, SetUserObjectCapability};
pub use self::cap384::{NtUserSetWindowMessageCapability, SetWindowMessageCapability};
pub(in crate::user32) use self::cap384::MessageCapabilities;

static PER_MONITOR_MENU_SCALING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn enable_per_monitor_menu_scaling() -> BOOL {
    PER_MONITOR_MENU_SCALING.store(true, Ordering::Release);
    TRUE
}

pub(super) fn per_monitor_menu_scaling_enabled() -> bool {
    PER_MONITOR_MENU_SCALING.load(Ordering::Acquire)
}

const INVALID_MENU_HANDLE: u32 = 1401;
const MENU_ITEM_NOT_FOUND: u32 = 1456;
const BY_POSITION: u32 = 0x400;
const DISABLED: u32 = 3;
const BITMAP: u32 = 4;
const CHECKED: u32 = 8;
const POPUP: u32 = 0x10;
const OWNERDRAW: u32 = 0x100;
const RADIOCHECK: u32 = 0x200;
const SEPARATOR: u32 = 0x800;
const DEFAULT: u32 = 0x1000;
const RIGHTJUSTIFY: u32 = 0x4000;
const ITEM_TYPES: u32 = BITMAP | OWNERDRAW | SEPARATOR | 0x60 | RADIOCHECK | 0x2000 | RIGHTJUSTIFY;
const ITEM_STATES: u32 = !(ITEM_TYPES | POPUP | BY_POSITION | 0x8000);
const MAX_DEPTH: usize = 30;
const MIIM_STATE: u32 = 1;
const MIIM_ID: u32 = 2;
const MIIM_SUBMENU: u32 = 4;
const MIIM_CHECKMARKS: u32 = 8;
const MIIM_TYPE: u32 = 16;
const MIIM_DATA: u32 = 32;
const MIIM_STRING: u32 = 64;
const MIIM_BITMAP: u32 = 128;
const MIIM_FTYPE: u32 = 256;

#[derive(Default, Clone)]
struct Item {
    kind: u32,
    state: u32,
    id: u32,
    submenu: usize,
    checked: usize,
    unchecked: usize,
    data: usize,
    bitmap: usize,
    // A null caption and an empty caption have different separator semantics.
    text: Option<Vec<u16>>,
}

impl Item {
    fn update(&mut self, mask: u32, item: Item) {
        if mask & MIIM_FTYPE != 0 {
            self.kind = item.kind & ITEM_TYPES;
        }
        if mask & MIIM_STATE != 0 {
            self.state = item.state & ITEM_STATES;
        }
        if mask & MIIM_ID != 0 {
            self.id = item.id;
        }
        if mask & MIIM_SUBMENU != 0 {
            self.submenu = item.submenu;
        }
        if mask & MIIM_CHECKMARKS != 0 {
            self.checked = item.checked;
            self.unchecked = item.unchecked;
        }
        if mask & MIIM_DATA != 0 {
            self.data = item.data;
        }
        if mask & MIIM_BITMAP != 0 {
            self.bitmap = item.bitmap;
        }
        if mask & MIIM_STRING != 0 {
            self.text = item.text;
        }
        if self.text.is_none() && self.kind & OWNERDRAW == 0 && self.bitmap == 0 {
            self.kind |= SEPARATOR;
        }
    }
}

#[derive(Default)]
struct Menu {
    items: Vec<Item>,
    style: u32,
    max_height: u32,
    background: usize,
    help_id: u32,
    data: usize,
    rtl: bool,
    capability: Option<cap384::MenuSecurity>,
}

#[derive(Default)]
struct Registry {
    menus: crate::user32::meter::UserMap<usize, Menu>,
    attached: HashMap<usize, usize>,
    system: HashMap<usize, usize>,
    bars: HashMap<usize, shared521::Pair>,
}

struct MenuGuard {
    registry: MutexGuard<'static, Registry>,
    changed: bool,
}

impl std::ops::Deref for MenuGuard {
    type Target = Registry;
    fn deref(&self) -> &Registry { &self.registry }
}

impl std::ops::DerefMut for MenuGuard {
    fn deref_mut(&mut self) -> &mut Registry {
        self.changed = true;
        &mut self.registry
    }
}

impl Drop for MenuGuard {
    fn drop(&mut self) {
        if self.changed && !self.registry.bars.is_empty() {
            shared521::sync(&mut self.registry);
        }
    }
}

fn registry() -> MenuGuard {
    static MENUS: OnceLock<Mutex<Registry>> = OnceLock::new();
    let registry = MENUS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    MenuGuard { registry, changed: false }
}

impl Registry {
    fn create(&mut self, menu: Menu) -> usize {
        static NEXT_MENU: AtomicUsize = AtomicUsize::new(0x5000_0010);
        let handle = NEXT_MENU.fetch_add(4, Ordering::Relaxed);
        self.menus.insert(handle, menu);
        handle
    }

    fn destroy(&mut self, root: usize) -> bool {
        if !self.menus.contains_key(&root) {
            return false;
        }
        let mut pending = vec![root];
        while let Some(h) = pending.pop() {
            if let Some(menu) = self.menus.remove(&h) {
                pending.extend(
                    menu.items
                        .iter()
                        .filter_map(|i| (i.submenu != 0).then_some(i.submenu)),
                );
                self.attached.retain(|_, value| *value != h);
                self.system.retain(|_, value| *value != h);
            }
        }
        true
    }

    fn descendants(&self, root: usize) -> HashSet<usize> {
        let mut seen = HashSet::new();
        let mut pending = vec![root];
        while let Some(h) = pending.pop() {
            if !seen.insert(h) {
                continue;
            }
            if let Some(menu) = self.menus.get(&h) {
                pending.extend(
                    menu.items
                        .iter()
                        .filter_map(|i| (i.submenu != 0).then_some(i.submenu)),
                );
            }
        }
        seen
    }

    fn find(&self, h: usize, id: u32, by_pos: bool) -> Option<(usize, usize)> {
        if by_pos {
            return self
                .menus
                .get(&h)?
                .items
                .get(id as usize)
                .map(|_| (h, id as usize));
        }
        // A popup's own ID is a fallback. Prefer a command contained within it.
        fn command(
            r: &Registry,
            h: usize,
            id: u32,
            seen: &mut HashSet<usize>,
        ) -> Option<(usize, usize)> {
            if !seen.insert(h) {
                return None;
            }
            let mut fallback = None;
            for (i, item) in r.menus.get(&h)?.items.iter().enumerate() {
                if item.submenu != 0 {
                    if let Some(found) = command(r, item.submenu, id, seen) {
                        return Some(found);
                    }
                    if item.id == id {
                        fallback = Some((h, i));
                    }
                } else if item.id == id {
                    return Some((h, i));
                }
            }
            fallback
        }
        command(self, h, id, &mut HashSet::new())
    }

    fn item(&self, h: usize, id: u32, by_pos: bool) -> Option<&Item> {
        let (owner, i) = self.find(h, id, by_pos)?;
        Some(&self.menus.get(&owner)?.items[i])
    }

    fn item_mut(&mut self, h: usize, id: u32, by_pos: bool) -> Option<&mut Item> {
        let (owner, i) = self.find(h, id, by_pos)?;
        Some(&mut self.menus.get_mut(&owner)?.items[i])
    }

    // Verify the entire path including existing parents. A caller may build a
    // nested tree either bottom-up or top-down and may reuse a popup.
    fn can_link(&self, parent: usize, sub: usize) -> bool {
        if !self.menus.contains_key(&sub) || self.bars.values().any(|p| p.bar == sub) {
            return false;
        }
        let mut down = HashSet::from([sub]);
        let mut depth = 1;
        while !down.is_empty() {
            if down.contains(&parent) || depth >= MAX_DEPTH {
                return false;
            }
            down = down
                .iter()
                .filter_map(|h| self.menus.get(h))
                .flat_map(|m| {
                    m.items
                        .iter()
                        .filter_map(|i| (i.submenu != 0).then_some(i.submenu))
                })
                .collect();
            depth += 1;
        }
        let mut up = HashSet::from([parent]);
        while !up.is_empty() {
            if depth > MAX_DEPTH {
                return false;
            }
            up = self
                .menus
                .iter()
                .filter_map(|(&h, m)| m.items.iter().any(|i| up.contains(&i.submenu)).then_some(h))
                .collect();
            depth += 1;
        }
        true
    }

    fn change(
        &mut self,
        h: usize,
        id: u32,
        by_pos: bool,
        insert: bool,
        mask: u32,
        value: Item,
    ) -> BOOL {
        let Some(menu) = self.menus.get(&h) else {
            set_error(INVALID_MENU_HANDLE);
            return FALSE;
        };
        let (owner, mut pos) = match self.find(h, id, by_pos) {
            Some(location) => location,
            None if insert => (h, menu.items.len()),
            None => {
                set_error(MENU_ITEM_NOT_FOUND);
                return FALSE;
            }
        };
        if mask & MIIM_SUBMENU != 0 && value.submenu != 0 && !self.can_link(owner, value.submenu) {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
        let list = &mut self.menus.get_mut(&owner).unwrap().items;
        if insert {
            // MDI system buttons stay at the right edge of the bar.
            while pos > 0 && (1..=6).contains(&list[pos - 1].bitmap) {
                pos -= 1;
            }
            if list.try_reserve(1).is_err() {
                set_error(err::ERROR_NOT_ENOUGH_MEMORY);
                return FALSE;
            }
            list.insert(pos, Item::default());
        }
        list[pos].update(mask, value);
        TRUE
    }
}

pub unsafe extern "win64" fn CreateMenu() -> usize {
    registry().create(Menu::default())
}
pub unsafe extern "win64" fn CreatePopupMenu() -> usize {
    CreateMenu()
}
pub unsafe extern "win64" fn IsMenu(h: usize) -> BOOL {
    if registry().menus.contains_key(&h) {
        TRUE
    } else {
        set_error(INVALID_MENU_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn DestroyMenu(h: usize) -> BOOL {
    if !cap384::check_menu_access(h, cap384::MENU_ACCESS_DELETE) {
        return FALSE;
    }
    if !registry().destroy(h) {
        set_error(INVALID_MENU_HANDLE);
        return FALSE;
    }
    TRUE
}

pub(crate) fn forget_window_menus(hwnd: usize) {
    let mut r = registry();
    if let Some(menu) = r.attached.remove(&hwnd) {
        r.destroy(menu);
    }
    if let Some(menu) = r.system.remove(&hwnd) {
        r.destroy(menu);
    }
}

pub unsafe extern "win64" fn GetMenu(hwnd: HWND) -> usize {
    registry()
        .attached
        .get(&(hwnd as usize))
        .copied()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn SetMenu(hwnd: HWND, h: usize) -> BOOL {
    if attach_menu_with_access(hwnd, h, cap384::MENU_ACCESS_MODIFY) == FALSE {
        return FALSE;
    }
    DrawMenuBar(hwnd)
}

/// Creation attaches the menu before WM_NCCREATE. Recalculate the frame on
/// subsequent SetMenu calls only, outside the menu registry lock.
pub(crate) fn attach_menu(hwnd: HWND, h: usize) -> BOOL {
    attach_menu_with_access(hwnd, h, cap384::MENU_ACCESS_QUERY)
}

fn attach_menu_with_access(hwnd: HWND, h: usize, desired: u32) -> BOOL {
    let Some(win) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if win.data().style & (ws::CHILD | ws::POPUP) == ws::CHILD {
        return FALSE;
    }
    if h != 0 && !cap384::check_menu_access(h, desired) {
        return FALSE;
    }
    let mut r = registry();
    if h == 0 {
        r.attached.remove(&(hwnd as usize));
    } else if r.menus.contains_key(&h) && !r.bars.values().any(|p| p.bar == h) {
        r.attached.insert(hwnd as usize, h);
    } else {
        set_error(INVALID_MENU_HANDLE);
        return FALSE;
    }
    TRUE
}

// Wine's NtUserCallHwnd_GetWindowSysSubMenu only queries the existing
// popup. The public GetSystemMenu entry point also creates it on demand.
pub(crate) fn existing_system_menu(hwnd: HWND) -> usize {
    registry().system.get(&(hwnd as usize)).copied().unwrap_or(0)
}

pub unsafe extern "win64" fn GetSystemMenu(hwnd: HWND, revert: BOOL) -> usize {
    window::with_live_window(hwnd as usize, |win| {
        let style = win.data().style;
        get_system_menu(hwnd, revert, style)
    }).unwrap_or_else(|| {
        set_error(e::INVALID_WINDOW_HANDLE);
        0
    })
}

fn get_system_menu(hwnd: HWND, revert: BOOL, style: u32) -> usize {
    let mut r = registry();
    if revert != 0 {
        if let Some(old) = r.system.remove(&(hwnd as usize)) {
            r.destroy(old);
        }
        return 0;
    }
    if let Some(&existing) = r.system.get(&(hwnd as usize)) {
        return existing;
    }
    if style & ws::SYSMENU == 0 {
        return 0;
    }
    // The standard system commands from Wine's dlls/user32/user32.rc.
    // xxxLoadSysMenu (26100.863, e57e2..e5904) applies MNS_CHECKORBMP
    // to both menus and uses the predefined HBMMENU_POPUP_* bitmaps.
    let mut menu = Menu { style: 0x0400_0000, ..Menu::default() };
    for (id, label) in [
        (0xf120, "&Restore"),
        (0xf010, "&Move"),
        (0xf000, "&Size"),
        (0xf020, "Mi&nimize"),
        (0xf030, "Ma&ximize"),
        (0, ""),
        (0xf060, "&Close\tAlt+F4"),
    ] {
        menu.items.push(Item {
            id,
            kind: if id == 0 { SEPARATOR } else { 0 },
            state: match id {
                0 => DISABLED,
                0xf060 => DEFAULT,
                _ => 0,
            },
            text: (id != 0).then(|| label.encode_utf16().collect()),
            bitmap: match id {
                0xf060 => 8,
                0xf120 => 9,
                0xf030 => 10,
                0xf020 => 11,
                _ => 0,
            },
            ..Item::default()
        });
    }
    let h = r.create(menu);
    r.system.insert(hwnd as usize, h);
    let pair = shared521::Pair::create(&mut r, h);
    r.bars.insert(hwnd as usize, pair);
    h
}

pub unsafe extern "win64" fn DrawMenuBar(hwnd: HWND) -> BOOL {
    if hwnd.is_null() {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let flags = window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOZORDER
        | window::SWP_NOACTIVATE | window::SWP_FRAMECHANGED;
    if window::SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, flags) == FALSE {
        return FALSE;
    }
    window::InvalidateRect(hwnd, std::ptr::null(), TRUE)
}

pub unsafe extern "win64" fn GetSubMenu(h: usize, pos: i32) -> usize {
    registry()
        .item(h, pos as u32, true)
        .map_or(0, |i| i.submenu)
}

// ReactOS win32ss/user/ntuser/menu.c NtUserGetMenuIndex: returns the
// zero-based position of `submenu` inside `h`, or u32::MAX if absent.
pub unsafe extern "win64" fn GetMenuIndex(h: usize, submenu: usize) -> u32 {
    if !cap384::check_menu_access(h, cap384::MENU_ACCESS_QUERY) {
        return u32::MAX;
    }
    if submenu == 0 {
        return u32::MAX;
    }
    if !cap384::check_menu_access(submenu, cap384::MENU_ACCESS_QUERY) {
        return u32::MAX;
    }
    let r = registry();
    let Some(menu) = r.menus.get(&h) else {
        set_error(INVALID_MENU_HANDLE);
        return u32::MAX;
    };
    if !r.menus.contains_key(&submenu) {
        return u32::MAX;
    }
    menu.items
        .iter()
        .position(|i| i.submenu == submenu)
        .map_or(u32::MAX, |idx| idx as u32)
}

// ReactOS win32ss/user/ntuser/menu.c NtUserSetMenuFlagRtoL: marks `h` as
// right-to-left (MNF_RTOL), consumed by menu bar layout and automatically
// reclaimed when DestroyMenu removes the menu entry.
pub(crate) unsafe fn set_menu_flag_rtl(h: usize) -> BOOL {
    if !cap384::check_menu_access(h, cap384::MENU_ACCESS_MODIFY) {
        return FALSE;
    }
    let mut r = registry();
    let Some(menu) = r.menus.get_mut(&h) else {
        set_error(INVALID_MENU_HANDLE);
        return FALSE;
    };
    menu.rtl = true;
    TRUE
}

pub unsafe extern "win64" fn GetMenuItemCount(h: usize) -> i32 {
    registry().menus.get(&h).map_or_else(
        || {
            set_error(INVALID_MENU_HANDLE);
            -1
        },
        |m| m.items.len() as i32,
    )
}

pub unsafe extern "win64" fn GetMenuItemID(h: usize, pos: i32) -> u32 {
    registry()
        .item(h, pos as u32, true)
        .filter(|i| i.submenu == 0)
        .map_or(u32::MAX, |i| i.id)
}

pub unsafe extern "win64" fn GetMenuState(h: usize, id: u32, flags: u32) -> u32 {
    let r = registry();
    let Some(item) = r.item(h, id, flags & BY_POSITION != 0) else {
        return u32::MAX;
    };
    let state = item.state | item.kind;
    if item.submenu == 0 {
        return state;
    }
    r.menus.get(&item.submenu).map_or(u32::MAX, |sub| {
        ((sub.items.len() as u32) << 8) | ((state | POPUP) & 0xff)
    })
}

/// A null pointer requests a separator, but an unreadable caption must
/// leave the menu unchanged. Capture strings before taking the menu lock.
unsafe fn caption(text: *const u8, wide: bool) -> Result<Option<Vec<u16>>, ()> {
    if text.is_null() {
        return Ok(None);
    }
    const MAX_UNITS: usize = 1 << 20;
    let captured = if wide {
        guest::wide_units(text.cast(), MAX_UNITS)
    } else {
        guest::text(text, true, MAX_UNITS).map(|s| s.encode_utf16().collect())
    };
    captured.map(Some).ok_or_else(|| set_error(e::NOACCESS))
}

unsafe fn legacy(
    h: usize,
    pos: u32,
    mut flags: u32,
    id: usize,
    text: *const u8,
    wide: bool,
    insert: bool,
) -> BOOL {
    let mut mask = MIIM_STATE | MIIM_ID | MIIM_FTYPE;
    let mut item = Item {
        id: id as u32,
        ..Item::default()
    };
    if flags & (BITMAP | OWNERDRAW | SEPARATOR) == 0 {
        mask |= MIIM_STRING | MIIM_BITMAP;
        let Ok(label) = caption(text, wide) else {
            return FALSE;
        };
        item.text = label;
        if let Some(s) = &mut item.text {
            if s.first() == Some(&8) {
                flags |= RIGHTJUSTIFY;
                s.remove(0);
            }
        } else {
            flags |= SEPARATOR;
        }
    } else if flags & BITMAP != 0 {
        mask |= MIIM_BITMAP | MIIM_STRING;
        item.bitmap = text as usize;
    }
    if flags & OWNERDRAW != 0 {
        mask |= MIIM_DATA;
        item.data = text as usize;
    }
    if insert {
        mask |= MIIM_CHECKMARKS;
    }
    if flags & SEPARATOR != 0 {
        flags |= DISABLED;
    }
    item.kind = flags;
    item.state = flags & !DEFAULT;
    if flags & POPUP != 0 && registry().menus.contains_key(&id) {
        mask |= MIIM_SUBMENU;
        item.submenu = id;
    }
    let required = if insert {
        cap384::MENU_ACCESS_INSERT
    } else {
        cap384::menu_item_info_access_mask(mask, item.state)
    };
    if !cap384::check_menu_access(h, required) {
        return FALSE;
    }
    if mask & MIIM_SUBMENU != 0
        && item.submenu != 0
        && !cap384::check_menu_access(item.submenu, cap384::MENU_ACCESS_INSERT)
    {
        return FALSE;
    }
    registry().change(h, pos, flags & BY_POSITION != 0, insert, mask, item)
}

pub unsafe extern "win64" fn AppendMenuW(h: usize, flags: u32, id: usize, text: LPCWSTR) -> BOOL {
    InsertMenuW(h, u32::MAX, flags | BY_POSITION, id, text)
}
pub unsafe extern "win64" fn AppendMenuA(h: usize, flags: u32, id: usize, text: LPCSTR) -> BOOL {
    InsertMenuA(h, u32::MAX, flags | BY_POSITION, id, text)
}
pub unsafe extern "win64" fn InsertMenuW(
    h: usize,
    pos: u32,
    flags: u32,
    id: usize,
    text: LPCWSTR,
) -> BOOL {
    legacy(h, pos, flags, id, text.cast(), true, true)
}
pub unsafe extern "win64" fn InsertMenuA(
    h: usize,
    pos: u32,
    flags: u32,
    id: usize,
    text: LPCSTR,
) -> BOOL {
    legacy(h, pos, flags, id, text, false, true)
}
pub unsafe extern "win64" fn ModifyMenuW(
    h: usize,
    pos: u32,
    flags: u32,
    id: usize,
    text: LPCWSTR,
) -> BOOL {
    legacy(h, pos, flags, id, text.cast(), true, false)
}
pub unsafe extern "win64" fn ModifyMenuA(
    h: usize,
    pos: u32,
    flags: u32,
    id: usize,
    text: LPCSTR,
) -> BOOL {
    legacy(h, pos, flags, id, text, false, false)
}
unsafe fn change_menu(
    h: usize,
    pos: u32,
    data: *const u8,
    id: u32,
    flags: u32,
    wide: bool,
) -> BOOL {
    if flags & 0x100 != 0 {
        legacy(
            h,
            u32::MAX,
            (flags & !0x100) | BY_POSITION,
            id as usize,
            data,
            wide,
            true,
        )
    } else if flags & 0x200 != 0 {
        DeleteMenu(h, pos, flags & !0x200)
    } else if flags & 0x80 != 0 {
        legacy(h, pos, flags & !0x80, id as usize, data, wide, false)
    } else if flags & 0x1000 != 0 {
        RemoveMenu(
            h,
            if flags & BY_POSITION != 0 { pos } else { id },
            flags & !0x1000,
        )
    } else {
        legacy(h, pos, flags, id as usize, data, wide, true)
    }
}
pub unsafe extern "win64" fn ChangeMenuA(
    h: usize,
    pos: u32,
    data: LPCSTR,
    id: u32,
    flags: u32,
) -> BOOL {
    change_menu(h, pos, data, id, flags, false)
}
pub unsafe extern "win64" fn ChangeMenuW(
    h: usize,
    pos: u32,
    data: LPCWSTR,
    id: u32,
    flags: u32,
) -> BOOL {
    change_menu(h, pos, data.cast(), id, flags, true)
}

fn remove(h: usize, id: u32, flags: u32, destroy: bool) -> BOOL {
    if !cap384::check_menu_access(h, cap384::MENU_ACCESS_DELETE) {
        return FALSE;
    }
    let mut r = registry();
    let Some((owner, pos)) = r.find(h, id, flags & BY_POSITION != 0) else {
        return FALSE;
    };
    let item = r.menus.get_mut(&owner).unwrap().items.remove(pos);
    if destroy && item.submenu != 0 {
        r.destroy(item.submenu);
    }
    TRUE
}

pub unsafe extern "win64" fn RemoveMenu(h: usize, id: u32, flags: u32) -> BOOL {
    remove(h, id, flags, false)
}
pub unsafe extern "win64" fn DeleteMenu(h: usize, id: u32, flags: u32) -> BOOL {
    remove(h, id, flags, true)
}

fn update_state(h: usize, id: u32, flags: u32, mask: u32, access: u32) -> u32 {
    if !cap384::check_menu_access(h, access) {
        return u32::MAX;
    }
    let mut r = registry();
    let Some(item) = r.item_mut(h, id, flags & BY_POSITION != 0) else {
        return u32::MAX;
    };
    let old = item.state & mask;
    item.state = (item.state & !mask) | (flags & mask);
    old
}

pub unsafe extern "win64" fn EnableMenuItem(h: usize, id: u32, flags: u32) -> BOOL {
    update_state(h, id, flags, DISABLED, cap384::MENU_ACCESS_ENABLE) as BOOL
}
pub unsafe extern "win64" fn CheckMenuItem(h: usize, id: u32, flags: u32) -> u32 {
    update_state(h, id, flags, CHECKED, cap384::MENU_ACCESS_CHECK)
}

pub unsafe extern "win64" fn CheckMenuRadioItem(
    h: usize,
    first: u32,
    last: u32,
    check: u32,
    flags: u32,
) -> BOOL {
    if !cap384::check_menu_access(h, cap384::MENU_ACCESS_MODIFY | cap384::MENU_ACCESS_CHECK) {
        return FALSE;
    }
    let mut r = registry();
    let by_pos = flags & BY_POSITION != 0;
    // An ID range can span all 2^32 commands. Only visit IDs that are present.
    let candidates: BTreeSet<_> = if by_pos {
        let Some(menu) = r.menus.get(&h) else {
            return FALSE;
        };
        (0..menu.items.len() as u32)
            .filter(|id| (first..=last).contains(id))
            .collect()
    } else {
        r.descendants(h)
            .iter()
            .filter_map(|k| r.menus.get(k))
            .flat_map(|m| m.items.iter().map(|i| i.id))
            .filter(|id| (first..=last).contains(id))
            .collect()
    };
    let mut group = None;
    let mut done = FALSE;
    for id in candidates {
        let Some((owner, index)) = r.find(h, id, by_pos) else {
            continue;
        };
        if *group.get_or_insert(owner) != owner {
            continue;
        }
        let item = &mut r.menus.get_mut(&owner).unwrap().items[index];
        if item.kind == SEPARATOR {
            continue;
        }
        if id == check {
            item.kind |= RADIOCHECK;
            item.state |= CHECKED;
            done = TRUE;
        } else {
            item.state &= !CHECKED;
        }
    }
    done
}

pub unsafe extern "win64" fn SetMenuDefaultItem(h: usize, id: u32, by_pos: u32) -> BOOL {
    if !cap384::check_menu_access(h, cap384::MENU_ACCESS_DEFAULT) {
        return FALSE;
    }
    let mut r = registry();
    let Some(menu) = r.menus.get_mut(&h) else {
        return FALSE;
    };
    let mut found = id == u32::MAX;
    for (i, item) in menu.items.iter_mut().enumerate() {
        item.state &= !DEFAULT;
        if id != u32::MAX && id == (if by_pos != 0 { i as u32 } else { item.id }) {
            item.state |= DEFAULT;
            found = true;
        }
    }
    found as BOOL
}

pub unsafe extern "win64" fn GetMenuDefaultItem(h: usize, by_pos: u32, flags: u32) -> u32 {
    let r = registry();
    let mut current = h;
    let mut result = u32::MAX;
    while let Some(menu) = r.menus.get(&current) {
        let Some((i, item)) = menu
            .items
            .iter()
            .enumerate()
            .find(|(_, i)| i.state & DEFAULT != 0)
        else {
            break;
        };
        if flags & 1 == 0 && item.state & DISABLED != 0 {
            break;
        }
        result = if by_pos != 0 { i as u32 } else { item.id };
        if flags & 2 == 0 || item.submenu == 0 {
            break;
        }
        current = item.submenu;
    }
    result
}

pub unsafe extern "win64" fn GetMenuCheckMarkDimensions() -> u32 {
    (super::GetSystemMetrics(71) as u32 & 0xffff) | ((super::GetSystemMetrics(72) as u32) << 16)
}

unsafe fn valid_bitmap(h: usize) -> bool {
    h == 0 || crate::misc::gdi32::GetObjectType(h) == 7
}

pub unsafe extern "win64" fn SetMenuItemBitmaps(
    h: usize,
    pos: u32,
    flags: u32,
    unchecked: usize,
    checked: usize,
) -> BOOL {
    if !valid_bitmap(unchecked) || !valid_bitmap(checked) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !cap384::check_menu_access(h, cap384::MENU_ACCESS_MODIFY) {
        return FALSE;
    }
    let mut r = registry();
    let Some(item) = r.item_mut(h, pos, flags & BY_POSITION != 0) else {
        return FALSE;
    };
    item.unchecked = unchecked;
    item.checked = checked;
    TRUE
}

// Win64 MENUITEMINFO (80 bytes, or 72 before hbmpItem). Only access
// requested fields. Padding and unselected fields may be uninitialized.
unsafe fn read<T: Copy>(p: *const u8, offset: usize) -> T {
    p.add(offset).cast::<T>().read_unaligned()
}

unsafe fn write<T>(p: *mut u8, offset: usize, v: T) {
    p.add(offset).cast::<T>().write_unaligned(v);
}

unsafe fn menu_struct_size(info: *const u8, sizes: &[u32], output: bool) -> Option<u32> {
    if info.is_null() {
        set_error(e::INVALID_PARAMETER);
        return None;
    }
    if !guest::valid(info as usize, 4, false) {
        set_error(e::NOACCESS);
        return None;
    }
    let size = read::<u32>(info, 0);
    if !sizes.contains(&size) {
        set_error(e::INVALID_PARAMETER);
        return None;
    }
    if !guest::valid(info as usize, size as usize, output) {
        set_error(e::NOACCESS);
        return None;
    }
    Some(size)
}

unsafe fn item_header(info: *const u8, output: bool) -> Option<(u32, u32)> {
    let size = menu_struct_size(info, &[72, 80], output)?;
    let mask = read::<u32>(info, 4);
    if mask & MIIM_TYPE != 0 && mask & (MIIM_FTYPE | MIIM_BITMAP | MIIM_STRING) != 0 {
        set_error(e::INVALID_PARAMETER);
        return None;
    }
    Some((size, mask))
}

unsafe fn set_item(
    h: usize,
    id: u32,
    by_pos: BOOL,
    info: *const u8,
    wide: bool,
    insert: bool,
) -> BOOL {
    let Some((size, mut mask)) = item_header(info, false) else {
        return FALSE;
    };
    let mut item = Item::default();
    if mask & (MIIM_FTYPE | MIIM_TYPE) != 0 {
        item.kind = read(info, 8);
        if mask & MIIM_FTYPE != 0 && item.kind & BITMAP != 0 {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
    }
    if mask & MIIM_STATE != 0 {
        item.state = read(info, 12);
    }
    if mask & MIIM_ID != 0 {
        item.id = read(info, 16);
    }
    if mask & MIIM_SUBMENU != 0 {
        item.submenu = read(info, 24);
    }
    if mask & MIIM_CHECKMARKS != 0 {
        item.checked = read(info, 32);
        item.unchecked = read(info, 40);
        if !insert && (!valid_bitmap(item.checked) || !valid_bitmap(item.unchecked)) {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        }
    }
    if mask & MIIM_DATA != 0 {
        item.data = read(info, 48);
    }
    if mask & MIIM_BITMAP != 0 && size >= 80 {
        item.bitmap = read(info, 72);
    }
    if mask & MIIM_TYPE != 0 {
        mask |= MIIM_FTYPE;
        if item.kind & (BITMAP | OWNERDRAW | SEPARATOR) == 0 {
            mask |= MIIM_STRING;
        } else if item.kind & BITMAP != 0 {
            mask |= MIIM_BITMAP;
            item.bitmap = read::<usize>(info, 56) & 0xffff;
        }
    }
    if mask & MIIM_STRING != 0 {
        let Ok(label) = caption(read(info, 56), wide) else {
            return FALSE;
        };
        item.text = label;
    }
    let required = if insert {
        cap384::MENU_ACCESS_INSERT
    } else {
        cap384::menu_item_info_access_mask(mask, item.state)
    };
    if !cap384::check_menu_access(h, required) {
        return FALSE;
    }
    if mask & MIIM_SUBMENU != 0
        && item.submenu != 0
        && !cap384::check_menu_access(item.submenu, cap384::MENU_ACCESS_INSERT)
    {
        return FALSE;
    }
    registry().change(h, id, by_pos != 0, insert, mask, item)
}

pub unsafe extern "win64" fn InsertMenuItemW(
    h: usize,
    id: u32,
    by_pos: BOOL,
    info: *const u8,
) -> BOOL {
    set_item(h, id, by_pos, info, true, true)
}
pub unsafe extern "win64" fn InsertMenuItemA(
    h: usize,
    id: u32,
    by_pos: BOOL,
    info: *const u8,
) -> BOOL {
    set_item(h, id, by_pos, info, false, true)
}
pub unsafe extern "win64" fn SetMenuItemInfoW(
    h: usize,
    id: u32,
    by_pos: BOOL,
    info: *const u8,
) -> BOOL {
    set_item(h, id, by_pos, info, true, false)
}
pub unsafe extern "win64" fn SetMenuItemInfoA(
    h: usize,
    id: u32,
    by_pos: BOOL,
    info: *const u8,
) -> BOOL {
    set_item(h, id, by_pos, info, false, false)
}

/// Respect the caller's capacity but probe only the bytes actually written,
/// including the terminator. A null buffer or zero capacity is a size query.
unsafe fn copy_caption(text: &[u16], out: *mut u8, count: usize, wide: bool) -> Option<u32> {
    if !wide {
        return copy_ansi_caption(&String::from_utf16_lossy(text), out, count);
    }
    if out.is_null() || count == 0 {
        return Some(text.len() as u32);
    }
    let n = text.len().min(count - 1);
    if !guest::valid(out as usize, (n + 1) * 2, true) {
        set_error(e::NOACCESS);
        return None;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr().cast::<u8>(), out, n * 2);
    write(out, n * 2, 0u16);
    Some(n as u32)
}

unsafe fn copy_ansi_caption(utf8: &str, out: *mut u8, count: usize) -> Option<u32> {
    if out.is_null() || count == 0 {
        return Some(utf8.len() as u32);
    }
    let mut n = utf8.len().min(count - 1);
    while !utf8.is_char_boundary(n) {
        n -= 1;
    }
    if !guest::valid(out as usize, n + 1, true) {
        set_error(e::NOACCESS);
        return None;
    }
    std::ptr::copy_nonoverlapping(utf8.as_ptr(), out, n);
    write(out, n, 0u8);
    Some(n as u32)
}

unsafe fn get_item(h: usize, id: u32, by_pos: BOOL, info: *mut u8, wide: bool) -> BOOL {
    let Some((size, mask)) = item_header(info, true) else {
        return FALSE;
    };
    let Some(item) = registry().item(h, id, by_pos != 0).cloned() else {
        set_error(MENU_ITEM_NOT_FOUND);
        return FALSE;
    };
    let mut kind = item.kind;
    if item.bitmap != 0 && !(-1..12).contains(&(item.bitmap as isize)) {
        kind |= BITMAP;
    }
    // Delay all descriptor writes until a nested output buffer is validated.
    let special = kind & (BITMAP | OWNERDRAW | SEPARATOR) != 0;
    if mask & MIIM_STRING != 0 || (mask & MIIM_TYPE != 0 && !special) {
        let out = read::<*mut u8>(info, 56);
        let count = if out.is_null() {
            0
        } else {
            read::<u32>(info, 64) as usize
        };
        let Some(n) = copy_caption(item.text.as_deref().unwrap_or_default(), out, count, wide)
        else {
            return FALSE;
        };
        write(info, 64, n);
    }
    if mask & MIIM_TYPE != 0 {
        write(info, 8, kind);
        if special {
            write(
                info,
                56,
                if kind & BITMAP != 0 {
                    item.bitmap
                } else {
                    0usize
                },
            );
            write(info, 64, 0u32);
        }
    }
    if mask & MIIM_FTYPE != 0 {
        write(info, 8, item.kind);
    }
    if mask & MIIM_STATE != 0 {
        write(info, 12, item.state);
    }
    if mask & MIIM_ID != 0 {
        write(info, 16, item.id);
    }
    write(
        info,
        24,
        if mask & MIIM_SUBMENU != 0 {
            item.submenu
        } else {
            0usize
        },
    );
    if mask & MIIM_CHECKMARKS != 0 {
        write(info, 32, item.checked);
        write(info, 40, item.unchecked);
    }
    if mask & MIIM_DATA != 0 {
        write(info, 48, item.data);
    }
    if (mask & (MIIM_BITMAP | MIIM_TYPE)) != 0 && size >= 80 {
        write(info, 72, item.bitmap);
    }
    TRUE
}

pub unsafe extern "win64" fn GetMenuItemInfoW(
    h: usize,
    id: u32,
    by_pos: BOOL,
    info: *mut u8,
) -> BOOL {
    get_item(h, id, by_pos, info, true)
}
pub unsafe extern "win64" fn GetMenuItemInfoA(
    h: usize,
    id: u32,
    by_pos: BOOL,
    info: *mut u8,
) -> BOOL {
    get_item(h, id, by_pos, info, false)
}

unsafe fn get_string(h: usize, id: u32, out: *mut u8, count: i32, flags: u32, wide: bool) -> i32 {
    let Some(item) = registry().item(h, id, flags & BY_POSITION != 0).cloned() else {
        set_error(MENU_ITEM_NOT_FOUND);
        return 0;
    };
    copy_caption(
        item.text.as_deref().unwrap_or_default(),
        out,
        count.max(0) as usize,
        wide,
    )
    .unwrap_or(0) as i32
}

pub unsafe extern "win64" fn GetMenuStringW(
    h: usize,
    id: u32,
    out: LPWSTR,
    count: i32,
    flags: u32,
) -> i32 {
    get_string(h, id, out.cast(), count, flags, true)
}
pub unsafe extern "win64" fn GetMenuStringA(
    h: usize,
    id: u32,
    out: LPSTR,
    count: i32,
    flags: u32,
) -> i32 {
    get_string(h, id, out, count, flags, false)
}

// MENUINFO has a four-byte hole between dwContextHelpID and dwMenuData.
pub unsafe extern "win64" fn GetMenuInfo(h: usize, p: *mut u8) -> BOOL {
    if menu_struct_size(p, &[40], true).is_none() {
        return FALSE;
    }
    let r = registry();
    let Some(menu) = r.menus.get(&h) else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    let mask = read::<u32>(p, 4);
    if mask & 1 != 0 {
        write(p, 12, menu.max_height);
    }
    if mask & 2 != 0 {
        write(p, 16, menu.background);
    }
    if mask & 4 != 0 {
        write(p, 24, menu.help_id);
    }
    if mask & 8 != 0 {
        write(p, 32, menu.data);
    }
    if mask & 16 != 0 {
        write(p, 8, menu.style);
    }
    TRUE
}

pub unsafe extern "win64" fn SetMenuInfo(h: usize, p: *const u8) -> BOOL {
    if menu_struct_size(p, &[40], false).is_none() {
        return FALSE;
    }
    let mask = read::<u32>(p, 4);
    let required = if mask & 8 != 0 {
        cap384::MENU_ACCESS_DATA
    } else {
        cap384::MENU_ACCESS_MODIFY
    };
    if !cap384::check_menu_access(h, required) {
        return FALSE;
    }
    let mut r = registry();
    if !r.menus.contains_key(&h) {
        set_error(INVALID_MENU_HANDLE);
        return FALSE;
    }
    let targets = if mask & 0x8000_0000 != 0 {
        r.descendants(h)
    } else {
        HashSet::from([h])
    };
    for target in targets {
        let Some(menu) = r.menus.get_mut(&target) else {
            continue;
        };
        if mask & 1 != 0 {
            menu.max_height = read(p, 12);
        }
        if mask & 2 != 0 {
            menu.background = read(p, 16);
        }
        if mask & 4 != 0 {
            menu.help_id = read(p, 24);
        }
        if mask & 8 != 0 {
            menu.data = read(p, 32);
        }
        if mask & 16 != 0 {
            menu.style = read(p, 8);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn GetMenuContextHelpId(h: usize) -> u32 {
    registry().menus.get(&h).map_or_else(
        || {
            set_error(e::INVALID_PARAMETER);
            0
        },
        |m| m.help_id,
    )
}
pub unsafe extern "win64" fn SetMenuContextHelpId(h: usize, help: u32) -> BOOL {
    if !cap384::check_menu_access(h, cap384::MENU_ACCESS_MODIFY) {
        return FALSE;
    }
    let mut r = registry();
    let Some(menu) = r.menus.get_mut(&h) else {
        set_error(INVALID_MENU_HANDLE);
        return FALSE;
    };
    menu.help_id = help;
    TRUE
}

struct Template {
    help: u32,
    entries: Vec<(Item, Option<Template>)>,
}

impl Template {
    // RT_MENU and MENUEX are both UTF-16, even through the ANSI loader.
    // Parse completely before allocating handles so a truncated child cannot
    // leave part of the tree visible in the registry.
    unsafe fn parse(
        cur: &mut crate::user32::dialog::TemplateCursor,
        extended: bool,
        help: u32,
        depth: usize,
    ) -> Result<Self, ()> {
        if depth > MAX_DEPTH {
            return Err(());
        }
        let mut entries = Vec::new();
        loop {
            let (mut kind, mut state, id, popup, end) = if extended {
                let kind = cur.read_u32()?;
                let state = cur.read_u32()?;
                let id = cur.read_u32()?;
                let flags = cur.read_u16()?;
                (kind, state, id, flags & 1 != 0, flags & 0x80 != 0)
            } else {
                let flags = cur.read_u16()? as u32;
                let popup = flags & POPUP != 0;
                let id = if popup { 0 } else { cur.read_u16()? as u32 };
                (
                    flags,
                    flags & !(0x80 | DEFAULT),
                    id,
                    popup,
                    flags & 0x80 != 0,
                )
            };
            let mut label = cur.read_wide_z()?;
            if extended {
                cur.align_dword()?;
            }
            let child = if popup {
                let child_help = if extended { cur.read_u32()? } else { 0 };
                Some(Self::parse(cur, extended, child_help, depth + 1)?)
            } else {
                None
            };
            if !popup && label.is_empty() {
                kind |= SEPARATOR;
            }
            if !extended {
                if kind & SEPARATOR != 0 {
                    state |= DISABLED;
                }
                if label.first() == Some(&8) {
                    label.remove(0);
                    kind |= RIGHTJUSTIFY;
                }
            }
            let item = Item {
                kind: kind & ITEM_TYPES,
                state: state & ITEM_STATES,
                id,
                text: (kind & SEPARATOR == 0).then_some(label),
                ..Item::default()
            };
            entries.push((item, child));
            if end {
                return Ok(Self { help, entries });
            }
        }
    }

    fn install(self, r: &mut Registry, extended: bool) -> usize {
        let mut menu = Menu {
            help_id: self.help,
            ..Menu::default()
        };
        for (mut item, child) in self.entries {
            if let Some(child) = child {
                item.submenu = child.install(r, extended);
                if !extended {
                    item.id = item.submenu as u32;
                }
            }
            menu.items.push(item);
        }
        r.create(menu)
    }
}

unsafe fn from_template(data: *const u8, size: Option<usize>) -> usize {
    let parse = || -> Result<_, ()> {
        if data.is_null() {
            return Err(());
        }
        let mut cur = crate::user32::dialog::TemplateCursor::new(data, size);
        let version = cur.read_u16()?;
        if version > 1 {
            return Err(());
        }
        let offset = cur.read_u16()? as usize;
        let help = if version == 1 {
            if offset < 4 {
                return Err(());
            }
            let value = cur.read_u32()?;
            cur.skip(offset - 4)?;
            value
        } else {
            cur.skip(offset)?;
            0
        };
        let tree = Template::parse(&mut cur, version == 1, help, 1)?;
        Ok((tree, version == 1))
    };
    match parse() {
        Ok((tree, extended)) => tree.install(&mut registry(), extended),
        Err(()) => {
            set_error(e::INVALID_DATA);
            0
        }
    }
}

pub unsafe extern "win64" fn LoadMenuIndirectW(template: *const u8) -> usize {
    from_template(template, None)
}
pub unsafe extern "win64" fn LoadMenuIndirectA(template: *const u8) -> usize {
    from_template(template, None)
}

pub unsafe extern "win64" fn LoadMenuW(instance: HINSTANCE, name: LPCWSTR) -> usize {
    let Some((ptr, size)) = super::ui_resource(instance, name.cast(), true, 4) else {
        return 0;
    };
    from_template(ptr, Some(size))
}

pub unsafe extern "win64" fn LoadMenuA(instance: HINSTANCE, name: LPCSTR) -> usize {
    let Some((ptr, size)) = super::ui_resource(instance, name, false, 4) else {
        return 0;
    };
    from_template(ptr, Some(size))
}

// Resolve a command before sending WM_INITMENU. A caller must reacquire
// menu state after dispatch because the application may rebuild its tree.
pub(super) fn accelerator_target(h: usize, cmd: u32) -> Option<(usize, usize)> {
    let r = registry();
    let (owner, _) = r.find(h, cmd, false)?;
    if owner == h {
        return Some((owner, 0));
    }
    for parent in r.descendants(h) {
        if let Some(pos) = r
            .menus
            .get(&parent)
            .and_then(|m| m.items.iter().position(|i| i.submenu == owner))
        {
            return Some((owner, pos));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captions_validate_nested_spans_before_changing_menu_or_info() {
        use crate::misc::win32u::NtUserThunkedMenuItemInfo;

        unsafe {
            let menu = CreateMenu();
            let bad = 1usize as *mut u8;
            assert_eq!(AppendMenuA(menu, 0, 1, bad), FALSE);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(AppendMenuW(menu, 0, 2, bad.cast()), FALSE);
            assert_eq!(GetMenuItemCount(menu), 0);
            assert_eq!(AppendMenuA(menu, OWNERDRAW, 3, bad), TRUE);
            assert_eq!(AppendMenuA(menu, 0, 4, b"Open\0".as_ptr()), TRUE);
            assert_eq!(ModifyMenuW(menu, 4, 0, 5, bad.cast()), FALSE);
            assert_eq!(GetMenuItemID(menu, 1), 4);
            assert_eq!(GetMenuInfo(menu, bad), FALSE);
            assert_eq!(SetMenuInfo(menu, bad), FALSE);
            assert_eq!(InsertMenuItemA(menu, 0, TRUE, bad), FALSE);
            assert_eq!(GetMenuItemInfoW(menu, 0, TRUE, bad), FALSE);
            assert_eq!(GetMenuStringA(menu, 4, bad, 5, 0), 0);
            assert_eq!(GetMenuStringA(menu, 4, bad, 0, 0), 4);
            assert_eq!(GetMenuStringW(menu, 4, bad.cast(), 5, 0), 0);

            let mut raw = [0x5au8; 82];
            let info = raw.as_mut_ptr().add(1);
            write(info, 0, 80u32);
            write(info, 4, MIIM_TYPE | MIIM_ID);
            write(info, 8, 0u32);
            write(info, 56, bad);
            write(info, 64, 5u32);
            let expected = raw;
            for method in [0, 1, 5, 6] {
                assert_eq!(
                    NtUserThunkedMenuItemInfo(menu, 4, 0, method, info, std::ptr::null()),
                    0
                );
                assert_eq!(crate::teb::last_error(), e::NOACCESS);
                assert_eq!(raw, expected);
                assert_eq!(
                    NtUserThunkedMenuItemInfo(menu, 4, 0, method, bad, std::ptr::null()),
                    0
                );
            }
            assert_eq!(
                NtUserThunkedMenuItemInfo(menu, 4, 0, 2, bad, std::ptr::null()),
                0
            );

            // Even a mapped allocation cannot supply missing terminators.
            let short = crate::heap::alloc(4, false).cast::<u8>();
            assert!(!short.is_null());
            short.cast::<u32>().write_unaligned(0x0042_0041);
            assert_eq!(AppendMenuW(menu, 0, 7, short.cast()), FALSE);
            assert_eq!(GetMenuStringW(menu, 4, short.cast(), 5, 0), 0);
            assert_eq!(short.cast::<u32>().read_unaligned(), 0x0042_0041);
            assert_eq!(GetMenuStringW(menu, 4, short.cast(), 2, 0), 1);
            assert_eq!(short.cast::<u32>().read_unaligned(), b'O' as u32);
            short.cast::<u32>().write_unaligned(80);
            assert_eq!(GetMenuItemInfoW(menu, 4, FALSE, short), FALSE);
            assert!(crate::heap::free(short.cast()));
            assert_eq!(GetMenuItemCount(menu), 2);
            assert_eq!(DestroyMenu(menu), TRUE);
        }
    }

    #[test]
    fn menu_ownership_lookup_state_and_defaults() {
        unsafe {
            let root = CreateMenu();
            let submenu = CreatePopupMenu();
            assert_eq!(AppendMenuA(root, POPUP, submenu, b"File\0".as_ptr()), TRUE);
            assert_eq!(AppendMenuA(submenu, POPUP, root, b"loop\0".as_ptr()), FALSE);
            assert_eq!(GetMenuItemCount(submenu), 0);
            assert_eq!(AppendMenuA(submenu, 0, 27, b"Load\0".as_ptr()), TRUE);
            assert_eq!(InsertMenuA(submenu, 27, 0, 24, b"New\0".as_ptr()), TRUE);
            assert_eq!(GetMenuItemID(root, 0), u32::MAX);
            assert_eq!(GetSubMenu(root, 0), submenu);
            assert_eq!(GetMenuItemID(submenu, 0), 24);
            assert_eq!(GetMenuState(root, 0, BY_POSITION), 0x210);
            assert_eq!(EnableMenuItem(root, 27, 2), 0);
            assert_eq!(EnableMenuItem(root, 27, 1), 2);
            assert_eq!(CheckMenuItem(root, 27, CHECKED), 0);
            assert_eq!(CheckMenuItem(root, 27, CHECKED), CHECKED);
            assert_eq!(GetMenuState(root, 27, 0), 9);
            assert_eq!(CheckMenuRadioItem(root, 24, u32::MAX, 24, 0), TRUE);
            assert_eq!(GetMenuState(root, 24, 0), RADIOCHECK | CHECKED);
            assert_eq!(GetMenuState(root, 27, 0), 1);
            assert_eq!(SetMenuDefaultItem(root, 0, 1), TRUE);
            assert_eq!(SetMenuDefaultItem(submenu, 27, 0), TRUE);
            assert_eq!(GetMenuDefaultItem(submenu, 0, 0), u32::MAX);
            assert_eq!(GetMenuDefaultItem(root, 0, 3), 27);
            assert_eq!(RemoveMenu(root, 0, BY_POSITION), TRUE);
            assert_eq!(IsMenu(submenu), TRUE);
            assert_eq!(CheckMenuItem(root, 24, 0), u32::MAX);
            assert_eq!(AppendMenuA(root, POPUP, submenu, b"File\0".as_ptr()), TRUE);
            assert_eq!(DeleteMenu(root, 0, BY_POSITION), TRUE);
            assert_eq!(IsMenu(submenu), FALSE);
            assert_eq!(DestroyMenu(root), TRUE);
            assert_eq!(DestroyMenu(root), FALSE);
            assert_eq!(GetMenuItemCount(root), -1);
        }
    }

    #[test]
    fn menu_unaligned_info_size_masks_and_text_capacity() {
        unsafe {
            let h = CreateMenu();
            let mut raw = [0xa5u8; 82];
            let info = raw.as_mut_ptr().add(1);
            let name = "écran\0";
            write(info, 0, 72u32);
            write(info, 4, MIIM_ID | MIIM_STRING | MIIM_DATA);
            write(info, 16, 123u32);
            write(info, 48, 0x9876_5432_1234_5678usize);
            write(info, 56, name.as_ptr());
            assert_eq!(InsertMenuItemA(h, 0, TRUE, info), TRUE);
            assert_eq!(GetMenuStringA(h, 123, std::ptr::null_mut(), 0, 0), 6);
            assert_eq!(GetMenuStringW(h, 123, std::ptr::null_mut(), 0, 0), 5);
            let mut out = [0xccu8; 8];
            let buf = out.as_mut_ptr().add(1);
            write(info, 56, buf);
            write(info, 64, 3u32);
            write(info, 48, 0usize);
            assert_eq!(GetMenuItemInfoW(h, 123, FALSE, info), TRUE);
            assert_eq!(read::<u32>(info, 64), 2);
            assert_eq!(read::<usize>(info, 48), 0x9876_5432_1234_5678usize);
            assert_eq!(read::<usize>(info, 24), 0);
            assert_eq!(out, [0xcc, 0xe9, 0, b'c', 0, 0, 0, 0xcc]);
            assert_eq!(&raw[73..], &[0xa5; 9]);
            write(info, 4, MIIM_TYPE | MIIM_STRING);
            assert_eq!(SetMenuItemInfoW(h, 0, TRUE, info), FALSE);
            write(info, 0, 71u32);
            assert_eq!(InsertMenuItemA(h, 0, TRUE, info), FALSE);
            assert_eq!(GetMenuItemCount(h), 1);
            assert_eq!(
                ModifyMenuA(h, 123, OWNERDRAW, 44, 0x1234usize as LPCSTR),
                TRUE
            );
            write(info, 0, 80u32);
            write(info, 4, MIIM_DATA | MIIM_FTYPE);
            assert_eq!(GetMenuItemInfoW(h, 44, FALSE, info), TRUE);
            assert_eq!(read::<usize>(info, 48), 0x1234);
            assert_eq!(read::<u32>(info, 8), OWNERDRAW);
            assert_eq!(DestroyMenu(h), TRUE);
        }
    }

    #[test]
    fn standard_and_extended_resources_are_bounded_and_recursive() {
        unsafe {
            let words = [0u16, 0, 0x90, b'F' as u16, 0, 0x80, 31, b'A' as u16, 0];
            let bytes = words.as_ptr().cast::<u8>();
            for n in 0..std::mem::size_of_val(&words) {
                assert_eq!(from_template(bytes, Some(n)), 0);
            }
            let h = LoadMenuIndirectA(bytes);
            assert_ne!(h, 0);
            let sub = GetSubMenu(h, 0);
            assert_eq!(GetMenuItemID(sub, 0), 31);
            let mut b = [0xccu8; 42];
            let info = b.as_mut_ptr().add(1);
            write(info, 0, 40u32);
            write(info, 4, 0x8000_000cu32);
            write(info, 24, 77u32);
            write(info, 32, 0x1234_5678_0123_4567usize);
            assert_eq!(SetMenuInfo(h, info), TRUE);
            assert_eq!(GetMenuContextHelpId(sub), 77);
            write(info, 32, 0usize);
            assert_eq!(GetMenuInfo(sub, info), TRUE);
            assert_eq!(read::<usize>(info, 32), 0x1234_5678_0123_4567usize);
            assert_eq!(b[41], 0xcc);
            assert_eq!(DestroyMenu(h), TRUE);
            assert_eq!(IsMenu(sub), FALSE);
            let extended = [
                1u16,
                4,
                11,
                0,
                0,
                0,
                8,
                0,
                0x4567,
                0x123,
                0x80,
                b'K' as u16,
                0,
                0,
            ];
            let h = from_template(
                extended.as_ptr().cast(),
                Some(std::mem::size_of_val(&extended)),
            );
            assert_eq!(GetMenuContextHelpId(h), 11);
            assert_eq!(GetMenuItemID(h, 0), 0x0123_4567);
            assert_eq!(GetMenuState(h, 0, BY_POSITION), CHECKED);
            assert_eq!(DestroyMenu(h), TRUE);

            // GetMenuIndex finds direct submenus and returns u32::MAX otherwise.
            let root = CreateMenu();
            let first = CreatePopupMenu();
            let second = CreatePopupMenu();
            let detached = CreatePopupMenu();
            assert_eq!(AppendMenuW(root, 0, 100, std::ptr::null()), TRUE);
            assert_eq!(AppendMenuW(root, POPUP, first, std::ptr::null()), TRUE);
            assert_eq!(AppendMenuW(root, POPUP, second, std::ptr::null()), TRUE);
            assert_eq!(GetMenuIndex(root, first), 1);
            assert_eq!(GetMenuIndex(root, second), 2);
            assert_eq!(GetMenuIndex(root, detached), u32::MAX);
            assert_eq!(GetMenuIndex(root, 0), u32::MAX);
            assert_eq!(GetMenuIndex(0, first), u32::MAX);
            assert_eq!(crate::teb::last_error(), INVALID_MENU_HANDLE);
            assert_eq!(DestroyMenu(detached), TRUE);
            assert_eq!(DestroyMenu(root), TRUE);
        }
    }
}
