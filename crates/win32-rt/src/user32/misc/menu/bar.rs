//! Layout, hit testing, selection and drawing for attached guest menu bars.
//! Adapted from Wine 12.0-rc2 dlls/user32/menu.c and dlls/win32u/menu.c,
//! Copyright 1993 Martin Ayotte, 1994 Alexandre Julliard, 1997 Morten
//! Welinder, 2005 Maxime Bellengé, 2006 Phil Krylov, 1993 Robert J. Amstadt,
//! 1995, 2009 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later

pub(super) mod popup;

use super::{
    registry, GetMenu, GetSystemMenu, Item, BY_POSITION, CHECKED, DEFAULT, DISABLED,
    INVALID_MENU_HANDLE, MENU_ITEM_NOT_FOUND, OWNERDRAW, RIGHTJUSTIFY, SEPARATOR,
};
use crate::misc::gdi32 as gdi;
use crate::types::{BOOL, FALSE, HWND, TRUE};
use crate::user32::{e, guest, message, misc, set_error, window, RECT};
use std::cell::RefCell;
use std::ptr::null_mut;

const HILITE: u32 = 0x0080;
const BREAKS: u32 = 0x0060;
const DT_SINGLELINE: u32 = 0x0020;
const DT_CALCRECT: u32 = 0x0400;
const OBJID_MENU: i32 = -3;
const OBJID_SYSMENU: i32 = -1;
const BAR_INFO_SIZE: u32 = 48;

const HBMMENU_CALLBACK: usize = usize::MAX;
const HBMMENU_SYSTEM: usize = 1;
const HBMMENU_MBAR_RESTORE: usize = 2;
const HBMMENU_MBAR_MINIMIZE: usize = 3;
const HBMMENU_MBAR_CLOSE: usize = 5;
const HBMMENU_MBAR_CLOSE_D: usize = 6;
const HBMMENU_MBAR_MINIMIZE_D: usize = 7;
const HBMMENU_POPUP_CLOSE: usize = 8;
const HBMMENU_POPUP_RESTORE: usize = 9;
const HBMMENU_POPUP_MAXIMIZE: usize = 10;
const HBMMENU_POPUP_MINIMIZE: usize = 11;

pub unsafe extern "win64" fn SetSystemMenu(hwnd: HWND, menu: usize) -> BOOL {
    let h = hwnd as usize;
    if !window::exists(h) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if menu != 0 && !super::cap384::check_menu_access(menu, super::cap384::MENU_ACCESS_QUERY) {
        return FALSE;
    }
    window::with_live_window(h, |_| set_system_menu(h, menu)).unwrap_or_else(|| {
        set_error(e::INVALID_WINDOW_HANDLE);
        FALSE
    })
}

fn set_system_menu(h: usize, menu: usize) -> BOOL {
    let mut r = registry();
    let old = r.system.get(&h).copied().unwrap_or(0);
    if old == menu {
        return TRUE;
    }
    if menu != 0
        && (!r.menus.contains_key(&menu)
            || r.bars.values().any(|p| p.bar == menu)
            || r.attached.values().any(|&m| m == menu)
            || r.system.values().any(|&m| m == menu)
            || r.menus
                .values()
                .any(|m| m.items.iter().any(|i| i.submenu == menu))
            || (old != 0 && r.descendants(menu).contains(&old)))
    {
        set_error(INVALID_MENU_HANDLE);
        return FALSE;
    }
    if old != 0 {
        r.destroy(old);
    }
    if menu != 0 {
        r.system.insert(h, menu);
    }
    TRUE
}

pub unsafe extern "win64" fn HiliteMenuItem(
    hwnd: HWND,
    menu: usize,
    item: u32,
    flags: u32,
) -> BOOL {
    if !window::exists(hwnd as usize) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if !super::cap384::check_menu_access(menu, super::cap384::MENU_ACCESS_MODIFY) {
        return FALSE;
    }
    let mut r = registry();
    let Some((handle, index)) = r.find(menu, item, flags & BY_POSITION != 0) else {
        set_error(if r.menus.contains_key(&menu) {
            MENU_ITEM_NOT_FOUND
        } else {
            INVALID_MENU_HANDLE
        });
        return FALSE;
    };
    let Some(m) = r.menus.get_mut(&handle) else {
        return FALSE;
    };
    if flags & HILITE != 0 {
        for i in &mut m.items {
            i.state &= !HILITE;
        }
        m.items[index].state |= HILITE;
    } else {
        m.items[index].state &= !HILITE;
    }
    drop(r);
    window::InvalidateRect(hwnd, std::ptr::null(), FALSE);
    TRUE
}

// The menu and window locks must be released before WM_MEASUREITEM or
// WM_DRAWITEM. Reject recursive layout of the same menu only, allowing
// owner callbacks to freely query or change other windows and menus.
thread_local! {
    static MEASURING: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}
struct Measuring;
impl Measuring {
    fn enter(menu: usize) -> Option<Self> {
        MEASURING.with(|list| {
            let mut list = list.borrow_mut();
            if list.contains(&menu) || list.len() >= super::MAX_DEPTH {
                return None;
            }
            list.push(menu);
            Some(Self)
        })
    }
}
impl Drop for Measuring {
    fn drop(&mut self) {
        MEASURING.with(|list| list.borrow_mut().pop());
    }
}

struct MeasurementDc(usize);
impl Drop for MeasurementDc {
    fn drop(&mut self) {
        unsafe {
            gdi::DeleteDC(self.0);
        }
    }
}

struct MenuDc {
    dc: usize,
    saved: i32,
    normal: usize,
    bold: usize,
    own_normal: bool,
    char_width: i32,
    height: i32,
    row: i32,
}

impl Drop for MenuDc {
    fn drop(&mut self) {
        unsafe {
            gdi::RestoreDC(self.dc, self.saved);
            if self.own_normal && self.normal != 0 {
                gdi::DeleteObject(self.normal);
            }
            if self.bold != 0 {
                gdi::DeleteObject(self.bold);
            }
        }
    }
}

unsafe fn menu_bar_metric(owner: usize, index: i32) -> i32 {
    if super::per_monitor_menu_scaling_enabled() && owner != 0 {
        let dpi = window::GetDpiForWindow(owner as HWND);
        if dpi >= 48 {
            return misc::GetSystemMetricsForDpi(index, dpi);
        }
    }
    misc::GetSystemMetrics(index)
}

impl MenuDc {
    unsafe fn new(dc: usize, font: usize, bold: bool) -> Option<Self> {
        Self::new_for_owner(0, dc, font, bold)
    }

    unsafe fn new_for_owner(owner: usize, dc: usize, font: usize, bold: bool) -> Option<Self> {
        let saved = gdi::SaveDC(dc);
        if saved == 0 {
            return None;
        }
        let mut state = Self {
            dc,
            saved,
            normal: font,
            bold: 0,
            own_normal: font == 0,
            char_width: 0,
            height: 0,
            row: menu_bar_metric(owner, 15).saturating_sub(1).max(1),
        };
        let mut lf = misc::LogFontW::segoe_ui_9pt();
        if font == 0 {
            state.normal = gdi::CreateFontIndirectW(std::ptr::addr_of!(lf).cast());
        } else if gdi::GetObjectType(font) != 6 {
            return None;
        }
        if state.normal == 0 || gdi::SelectObject(dc, state.normal) == 0 {
            return None;
        }
        if bold {
            lf.lf_weight = 700;
            state.bold = gdi::CreateFontIndirectW(std::ptr::addr_of!(lf).cast());
        }
        state.char_width = gdi::GdiGetCharDimensions(dc, null_mut(), &mut state.height);
        (state.char_width > 0).then_some(state)
    }

    unsafe fn select_font(&self, item: &Item) {
        let font = if item.state & DEFAULT != 0 && self.bold != 0 {
            self.bold
        } else {
            self.normal
        };
        gdi::SelectObject(self.dc, font);
    }

    unsafe fn size(
        &self,
        owner: usize,
        item: &Item,
        bitmap: Option<MenuBitmap>,
    ) -> Option<(i32, i32)> {
        let pad = self.char_width.checked_mul(2)?;
        if item.kind & OWNERDRAW != 0 {
            let (width, _) = measure_owner(owner, item, self.height as u32)?;
            return Some((width.checked_add(pad)?, self.row));
        }
        if item.kind & SEPARATOR != 0 {
            return Some((0, self.row / 2));
        }
        let (mut width, mut height) = if let Some(bitmap) = bitmap {
            (
                bitmap
                    .width
                    .checked_add(if item.text.is_some() { 2 } else { 0 })?,
                bitmap.height,
            )
        } else {
            (0, 0)
        };
        if let Some(text) = &item.text {
            let mut bounds = RECT::default();
            self.select_font(item);
            if !text.is_empty() {
                let h = misc::DrawTextW(
                    self.dc,
                    text.as_ptr(),
                    text.len().try_into().ok()?,
                    &mut bounds,
                    DT_SINGLELINE | DT_CALCRECT,
                );
                if h == 0 {
                    return None;
                }
                height = height.max(h);
                width = width.checked_add(bounds.right)?;
            }
            width = width.checked_add(pad)?;
        }
        Some((width, height.max(self.row)))
    }
}

fn callback_owner(owner: usize) -> bool {
    let Some(w) = window::get(owner) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return false;
    };
    if w.tid != crate::teb::thread_id() {
        set_error(e::WINDOW_OF_OTHER_THREAD);
        return false;
    }
    true
}

fn measure_owner(owner: usize, item: &Item, initial_height: u32) -> Option<(i32, i32)> {
    if !callback_owner(owner) {
        return None;
    }
    #[repr(C)]
    struct Measure {
        kind: u32,
        control: u32,
        id: u32,
        width: u32,
        height: u32,
        pad: u32,
        data: usize,
    }
    const _: () = assert!(std::mem::size_of::<Measure>() == 32);
    let mut size = Measure {
        kind: 1,
        control: 0,
        id: item.id,
        width: 0,
        height: initial_height,
        pad: 0,
        data: item.data,
    };
    // Both messages are synchronous. Call without registry or GDI guards
    // and keep the staged structure alive until the reply is consumed.
    let measured = message::send_message(owner, 0x002c, 0, std::ptr::addr_of_mut!(size) as isize);
    if !window::exists(owner) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return None;
    }
    if item.kind & OWNERDRAW != 0 {
        // Bars use only the width and keep their fixed row height. A
        // vertical popup also uses WM_MEASUREITEM's requested height.
        return Some((
            i32::try_from(size.width).ok()?,
            i32::try_from(size.height).unwrap_or(initial_height as i32),
        ));
    }
    // An HBMMENU_CALLBACK bitmap is passed to the renderer at the
    // measured size. Keep it within the GDI bitmap dimension limit.
    if measured == 0 || !(1..=32768).contains(&size.width) || !(1..=32768).contains(&size.height) {
        set_error(e::INVALID_DATA);
        return None;
    }
    Some((size.width as i32, size.height as i32))
}

#[derive(Clone, Copy)]
enum Artwork {
    Bitmap(usize),
    System,
    Caption(u32),
    Popup(u32),
    Callback,
}

#[derive(Clone, Copy)]
struct MenuBitmap {
    width: i32,
    height: i32,
    art: Artwork,
}

impl MenuBitmap {
    unsafe fn measure(owner: usize, item: &Item) -> Option<Self> {
        let art = match item.bitmap {
            HBMMENU_CALLBACK => Artwork::Callback,
            // MENUITEMINFOW specifies a window icon. Wine additionally
            // accepts an application-owned HBITMAP in dwItemData.
            HBMMENU_SYSTEM if item.data != 0 && gdi::GetObjectType(item.data) == 7 => {
                Artwork::Bitmap(item.data)
            }
            HBMMENU_SYSTEM if item.data == 0 || window::exists(item.data) => Artwork::System,
            HBMMENU_SYSTEM => {
                set_error(e::INVALID_WINDOW_HANDLE);
                return None;
            }
            HBMMENU_MBAR_RESTORE => Artwork::Caption(3),
            HBMMENU_MBAR_MINIMIZE => Artwork::Caption(1),
            HBMMENU_MBAR_MINIMIZE_D => Artwork::Caption(1 | 0x100),
            HBMMENU_MBAR_CLOSE => Artwork::Caption(0),
            HBMMENU_MBAR_CLOSE_D => Artwork::Caption(0x100),
            HBMMENU_POPUP_CLOSE => Artwork::Popup(0),
            HBMMENU_POPUP_RESTORE => Artwork::Popup(3),
            HBMMENU_POPUP_MAXIMIZE => Artwork::Popup(2),
            HBMMENU_POPUP_MINIMIZE => Artwork::Popup(1),
            handle => Artwork::Bitmap(handle),
        };
        let (width, height) = match art {
            Artwork::System | Artwork::Caption(_) => {
                let side = misc::GetSystemMetrics(15).saturating_sub(4).max(1);
                (side, side)
            }
            Artwork::Popup(_) => (misc::GetSystemMetrics(54), misc::GetSystemMetrics(55)),
            Artwork::Callback => measure_owner(owner, item, 0)?,
            Artwork::Bitmap(bitmap) => {
                let mut data = [0i32; 8];
                if gdi::GetObjectType(bitmap) != 7
                    || gdi::GetObjectW(bitmap, 32, data.as_mut_ptr().cast()) != 32
                {
                    set_error(crate::types::err::ERROR_INVALID_HANDLE);
                    return None;
                }
                (data[1], data[2].checked_abs()?)
            }
        };
        (width > 0 && height > 0).then_some(Self { width, height, art })
    }

    unsafe fn draw(self, dc: &MenuDc, owner: usize, menu: usize, item: &Item, rect: RECT) -> bool {
        let selected = item.state & HILITE != 0;
        let disabled = item.state & DISABLED != 0;
        if matches!(self.art, Artwork::Callback) {
            // The menu callback gets an item-relative rectangle and a DC
            // translated to the origin of the item, including on wrapped bars.
            let top = (rect.height() - self.height) / 2;
            let local = RECT::new(3, top, 3 + self.width, top + self.height);
            return draw_owner(dc, owner, menu, item, local, Some(rect));
        }
        let pad = if item.text.is_some() {
            dc.char_width
        } else {
            0
        };
        let left = rect.left.saturating_add(pad).min(rect.right);
        let right = left.saturating_add(self.width).min(rect.right);
        let bottom = rect.top.saturating_add(self.height).min(rect.bottom);
        let (w, h) = (right - left, bottom - rect.top);
        if w <= 0 || h <= 0 {
            return true;
        }
        match self.art {
            Artwork::Bitmap(handle) => {
                let src = MeasurementDc(gdi::CreateCompatibleDC(dc.dc));
                if gdi::SelectObject(src.0, handle) == 0 {
                    return false;
                }
                let invert = selected && item.bitmap != HBMMENU_SYSTEM;
                let rop = if invert { 0x0033_0008 } else { 0x00cc_0020 };
                gdi::BitBlt(dc.dc, left, rect.top, w, h, src.0, 0, 0, rop) != FALSE
            }
            Artwork::System => {
                if item.data != 0 && !window::exists(item.data) {
                    return false;
                }
                let icon = misc::caption::caption_icon(item.data as HWND, 0);
                icon != 0 && gdi::DrawIconEx(dc.dc, left, rect.top, icon, w, h, 0, 0, 3) != FALSE
            }
            Artwork::Caption(mut state) => {
                if w <= 2 || h <= 2 {
                    return true;
                }
                let mut face = RECT::new(left + 1, rect.top + 1, right - 1, bottom - 1);
                if selected {
                    state |= 0x200;
                } // DFCS_PUSHED
                if disabled {
                    state |= 0x100;
                } // DFCS_INACTIVE
                misc::DrawFrameControl(dc.dc, &mut face, 1, state) != FALSE
            }
            Artwork::Popup(glyph) => {
                // Standalone caption glyphs have no raised button border.
                let color = misc::GetSysColor(if disabled {
                    17
                } else if selected {
                    14
                } else {
                    7
                });
                gdi::draw_caption_glyph(dc.dc, left, rect.top, right, bottom, glyph, color).is_ok()
            }
            Artwork::Callback => false,
        }
    }
}

struct Bar {
    rect: RECT,
    boxes: Vec<RECT>,
    bitmaps: Vec<Option<MenuBitmap>>,
    items: Vec<Item>,
}

fn offset(rect: RECT, x: i32, y: i32) -> Option<RECT> {
    Some(RECT::new(
        rect.left.checked_add(x)?,
        rect.top.checked_add(y)?,
        rect.right.checked_add(x)?,
        rect.bottom.checked_add(y)?,
    ))
}

impl Bar {
    unsafe fn calculate(
        owner: usize,
        items: Vec<Item>,
        origin: RECT,
        dc: &MenuDc,
        rtl: bool,
    ) -> Option<Self> {
        let width = origin.right.checked_sub(origin.left)?.max(0);
        let mut boxes: Vec<RECT> = Vec::with_capacity(items.len());
        let mut bitmaps = Vec::with_capacity(items.len());
        let mut x = 0i32;
        let mut top = 1i32; // SM_CYMENU includes the one-pixel top border.
        let mut bottom = top;
        let mut line = 0;
        let mut justify = None;
        for (pos, item) in items.iter().enumerate() {
            let bitmap = if item.bitmap != 0 && item.kind & (OWNERDRAW | SEPARATOR) == 0 {
                Some(MenuBitmap::measure(owner, item)?)
            } else {
                None
            };
            let (w, h) = dc.size(owner, item, bitmap)?;
            bitmaps.push(bitmap);
            if line < pos && (item.kind & BREAKS != 0 || w > width - x) {
                for r in &mut boxes[line..] {
                    r.bottom = bottom;
                }
                line = pos;
                top = bottom;
                x = 0;
            }
            let next = x.saturating_add(w).min(width);
            bottom = bottom.max(top.checked_add(h)?);
            boxes.push(RECT::new(x, top, next, bottom));
            if item.kind & RIGHTJUSTIFY != 0 && justify.is_none() {
                justify = Some(pos);
            }
            x = next;
        }
        for r in &mut boxes[line..] {
            r.bottom = bottom;
        }
        if let Some(start) = justify {
            for r in &mut boxes[start.max(line)..] {
                r.left += width - x;
                r.right += width - x;
            }
        }
        for r in &mut boxes {
            if rtl {
                (r.left, r.right) = (width - r.right, width - r.left);
            }
            *r = offset(*r, origin.left, origin.top)?;
        }
        let height = if items.is_empty() { 0 } else { bottom };
        let rect = offset(RECT::new(0, 0, width, height), origin.left, origin.top)?;
        Some(Self {
            rect,
            boxes,
            items,
            bitmaps,
        })
    }

    unsafe fn measure(owner: usize, menu: usize, origin: RECT, rtl: bool) -> Option<Self> {
        let _active = Measuring::enter(menu)?;
        let (items, menu_rtl) = registry().menus.get(&menu).map(|m| (m.items.clone(), m.rtl))?;
        let dc = MeasurementDc(gdi::CreateCompatibleDC(0));
        let dc = MenuDc::new_for_owner(owner, dc.0, 0, items.iter().any(|i| i.state & DEFAULT != 0))?;
        Self::calculate(owner, items, origin, &dc, rtl || menu_rtl)
    }

    unsafe fn attached(owner: usize, menu: usize) -> Option<Self> {
        let owner = {
            let r = registry();
            if !r.menus.contains_key(&menu) {
                set_error(INVALID_MENU_HANDLE);
                return None;
            }
            if owner == 0 {
                *r.attached.iter().find(|(_, &m)| m == menu)?.0
            } else if r.attached.get(&owner) == Some(&menu) {
                owner
            } else {
                return None;
            }
        };
        let w = window::get(owner)?;
        let (r, style, ex) = {
            let d = w.data();
            (d.rect, d.style, d.exstyle)
        };
        let origin = window::client_from_window(&r, style, ex);
        Self::measure(owner, menu, origin, ex & 0x0040_0000 != 0)
    }
}

pub(crate) fn menu_bar_height(hwnd: usize, width: i32) -> i32 {
    let menu = registry().attached.get(&hwnd).copied();
    let Some(menu) = menu else { return 0 };
    let origin = RECT::new(0, 0, width.max(0), 0);
    unsafe { Bar::measure(hwnd, menu, origin, false) }.map_or(0, |b| b.rect.height())
}

pub unsafe extern "win64" fn GetMenuItemRect(
    hwnd: HWND,
    menu: usize,
    index: u32,
    rect: *mut RECT,
) -> BOOL {
    if !guest::valid(rect as usize, 16, true) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !super::cap384::check_menu_access(menu, super::cap384::MENU_ACCESS_QUERY) {
        return FALSE;
    }
    if let Some(rows) = super::tracking::active_rows(menu) {
        let Some(row) = rows.get(index as usize) else {
            set_error(MENU_ITEM_NOT_FOUND);
            return FALSE;
        };
        rect.write_unaligned(*row);
        return TRUE;
    }
    let Some(bar) = Bar::attached(hwnd as usize, menu) else {
        return FALSE;
    };
    let Some(&item) = bar.boxes.get(index as usize) else {
        set_error(MENU_ITEM_NOT_FOUND);
        return FALSE;
    };
    if !guest::valid(rect as usize, 16, true) {
        return FALSE;
    }
    rect.write_unaligned(item);
    TRUE
}

pub unsafe extern "win64" fn MenuItemFromPoint(hwnd: HWND, menu: usize, point: u64) -> i32 {
    if !super::cap384::check_menu_access(menu, super::cap384::MENU_ACCESS_QUERY) {
        return -1;
    }
    if let Some(rows) = super::tracking::active_rows(menu) {
        let (x, y) = (point as i32, (point >> 32) as i32);
        return rows
            .iter()
            .position(|row| row.contains(x, y))
            .and_then(|pos| i32::try_from(pos).ok())
            .unwrap_or(-1);
    }
    let Some(bar) = Bar::attached(hwnd as usize, menu) else {
        return -1;
    };
    let (x, y) = (point as i32, (point >> 32) as i32);
    bar.boxes
        .iter()
        .position(|r| r.contains(x, y))
        .and_then(|pos| i32::try_from(pos).ok())
        .unwrap_or(-1)
}

pub unsafe extern "win64" fn GetMenuBarInfo(hwnd: HWND, id: i32, item: i32, info: *mut u8) -> BOOL {
    if !window::exists(hwnd as usize) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if item < 0
        || !guest::valid(info as usize, BAR_INFO_SIZE as usize, true)
        || info.cast::<u32>().read_unaligned() != BAR_INFO_SIZE
    {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let (menu, rect, focused) = match id {
        OBJID_MENU => {
            let menu = GetMenu(hwnd);
            if !super::cap384::check_menu_access(menu, super::cap384::MENU_ACCESS_BAR_INFO) {
                return FALSE;
            }
            let Some(bar) = Bar::attached(hwnd as usize, menu) else {
                return FALSE;
            };
            let (rect, focus) = if item == 0 {
                (bar.rect, false)
            } else {
                let i = item as usize - 1;
                let Some(&rect) = bar.boxes.get(i) else {
                    return FALSE;
                };
                (rect, bar.items[i].state & HILITE != 0)
            };
            (menu, rect, focus)
        }
        OBJID_SYSMENU => {
            let menu = GetSystemMenu(hwnd, FALSE);
            if menu == 0
                || !super::cap384::check_menu_access(menu, super::cap384::MENU_ACCESS_BAR_INFO)
            {
                return FALSE;
            }
            let bar = registry().bars.get(&(hwnd as usize)).map_or(menu, |pair| pair.bar);
            if bar != menu && !super::cap384::check_menu_access(bar, super::cap384::MENU_ACCESS_BAR_INFO) {
                return FALSE;
            }
            let r = registry();
            if r.system.get(&(hwnd as usize)) != Some(&menu) { return FALSE; }
            let Some(m) = r.menus.get(&bar) else {
                return FALSE;
            };
            if item as usize > m.items.len() {
                return FALSE;
            }
            let focus = item > 0 && m.items[item as usize - 1].state & HILITE != 0;
            // An untracked system popup has no screen rectangle.
            (bar, RECT::default(), focus)
        }
        _ => {
            set_error(INVALID_MENU_HANDLE);
            return FALSE;
        }
    };
    if !guest::valid(info as usize, BAR_INFO_SIZE as usize, true) {
        return FALSE;
    }
    info.add(4).cast::<RECT>().write_unaligned(rect);
    info.add(24).cast::<usize>().write_unaligned(menu);
    info.add(32).cast::<usize>().write_unaligned(0);
    info.add(40)
        .cast::<u32>()
        .write_unaligned((focused as u32) << 1);
    TRUE
}

unsafe fn draw_owner(
    dc: &MenuDc,
    owner: usize,
    menu: usize,
    item: &Item,
    rect: RECT,
    origin: Option<RECT>,
) -> bool {
    if !callback_owner(owner) {
        return false;
    }
    let selected = item.state & HILITE != 0;
    let disabled = item.state & DISABLED != 0;
    #[repr(C)]
    struct Draw {
        kind: u32,
        control: u32,
        id: u32,
        action: u32,
        state: u32,
        pad: u32,
        menu: usize,
        dc: usize,
        rect: RECT,
        data: usize,
    }
    const _: () = assert!(std::mem::size_of::<Draw>() == 64);
    let mut state = (selected as u32) | ((disabled as u32) << 2) | (item.state & CHECKED);
    if item.state & 1 != 0 {
        state |= 2; // ODS_GRAYED also sets ODS_DISABLED above
    }
    if item.state & DEFAULT != 0 {
        state |= 0x20;
    }
    let mut args = Draw {
        kind: 1,
        control: 0,
        id: item.id,
        action: 1,
        state,
        pad: 0,
        menu,
        dc: dc.dc,
        rect,
        data: item.data,
    };
    let saved = gdi::SaveDC(dc.dc);
    if saved == 0 {
        return false;
    }
    let clipped = if let Some(bounds) = origin {
        gdi::IntersectClipRect(dc.dc, bounds.left, bounds.top, bounds.right, bounds.bottom) != 0
            && gdi::OffsetViewportOrgEx(dc.dc, bounds.left, bounds.top, null_mut()) != FALSE
    } else {
        true
    };
    let drawn = clipped
        && message::send_message(owner, 0x002b, 0, std::ptr::addr_of_mut!(args) as isize) != 0;
    gdi::RestoreDC(dc.dc, saved) != FALSE && drawn
}

unsafe fn draw_item(
    dc: &MenuDc,
    owner: usize,
    menu: usize,
    item: &Item,
    rect: RECT,
    bitmap: Option<MenuBitmap>,
) -> bool {
    if rect.left >= rect.right || rect.top >= rect.bottom {
        return true;
    }
    let selected = item.state & HILITE != 0;
    let disabled = item.state & DISABLED != 0;
    if item.kind & OWNERDRAW != 0 {
        return draw_owner(dc, owner, menu, item, rect, None);
    }
    if selected && misc::FillRect(dc.dc, &rect, misc::GetSysColorBrush(13)) == 0 {
        return false;
    }
    let mut text_rect = rect;
    if let Some(bitmap) = bitmap {
        if !bitmap.draw(dc, owner, menu, item, rect) {
            return false;
        }
        text_rect.left = rect
            .left
            .saturating_add(bitmap.width)
            .saturating_add(2)
            .min(rect.right);
    }
    if let Some(text) = &item.text {
        if !text.is_empty() && text_rect.left < text_rect.right {
            dc.select_font(item);
            let color = if disabled {
                17
            } else if selected {
                14
            } else {
                7
            };
            gdi::SetTextColor(dc.dc, misc::GetSysColor(color));
            gdi::SetBkMode(dc.dc, 1);
            return misc::DrawTextW(
                dc.dc,
                text.as_ptr(),
                text.len() as i32,
                &mut text_rect,
                DT_SINGLELINE | 1 | 4,
            ) > 0;
        }
    }
    true
}

pub unsafe extern "win64" fn DrawMenuBarTemp(
    hwnd: HWND,
    dc: usize,
    rect: *mut RECT,
    menu: usize,
    font: usize,
) -> u32 {
    if !guest::valid(rect as usize, 16, true) {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let origin = rect.read_unaligned();
    let menu = if menu == 0 { GetMenu(hwnd) } else { menu };
    let Some(_active) = Measuring::enter(menu) else {
        return 0;
    };
    let Some((items, menu_rtl)) = registry().menus.get(&menu).map(|m| (m.items.clone(), m.rtl)) else {
        set_error(INVALID_MENU_HANDLE);
        return 0;
    };
    let Some(dc) = MenuDc::new_for_owner(hwnd as usize, dc, font, items.iter().any(|i| i.state & DEFAULT != 0)) else {
        return 0;
    };
    let rtl = menu_rtl || window::get(hwnd as usize).is_some_and(|w| w.data().exstyle & 0x0040_0000 != 0);
    let Some(bar) = Bar::calculate(hwnd as usize, items, origin, &dc, rtl) else {
        return 0;
    };
    if !bar.items.is_empty() {
        if misc::FillRect(dc.dc, &bar.rect, misc::GetSysColorBrush(4)) == 0 {
            return 0;
        }
        for ((r, item), &bitmap) in bar.boxes.iter().zip(&bar.items).zip(&bar.bitmaps) {
            if !draw_item(&dc, hwnd as usize, menu, item, *r, bitmap) {
                return 0;
            }
        }
    }
    if !guest::valid(rect as usize, 16, true) {
        return 0;
    }
    rect.write_unaligned(bar.rect);
    if bar.items.is_empty() {
        menu_bar_metric(hwnd as usize, 15) as u32
    } else {
        bar.rect.height() as u32
    }
}

/// Measure the attached menu with the same owner-draw callbacks, row
/// wrapping and right-to-left layout as DrawMenuBarTemp. The bounds in
/// Wine's private declaration are DWORDs containing signed coordinates.
pub unsafe extern "win64" fn CalcMenuBar(
    hwnd: HWND,
    left: u32,
    right: u32,
    top: u32,
    out: *mut RECT,
) -> u32 {
    let Some(w) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    };
    let origin = RECT::new(left as i32, top as i32, right as i32, top as i32);
    if origin.right.checked_sub(origin.left).is_none_or(|width| width <= 0)
        || !guest::valid(out as usize, 16, true)
    {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let menu = GetMenu(hwnd);
    if menu == 0 {
        return 0;
    }
    let rtl = w.data().exstyle & 0x0040_0000 != 0;
    let Some(bar) = Bar::measure(w.hwnd, menu, origin, rtl) else {
        return 0;
    };
    if GetMenu(hwnd) != menu || !guest::valid(out as usize, 16, true) {
        return 0;
    }
    out.write_unaligned(bar.rect);
    bar.rect.height() as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W};

    #[test]
    fn menu_layout_state_hit_testing_and_system_ownership() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        for (name, address) in [
            ("GetMenuItemRect", GetMenuItemRect as *const ()),
            ("MenuItemFromPoint", MenuItemFromPoint as *const ()),
            ("GetMenuBarInfo", GetMenuBarInfo as *const ()),
            ("SetSystemMenu", SetSystemMenu as *const ()),
            ("HiliteMenuItem", HiliteMenuItem as *const ()),
            ("DrawMenuBarTemp", DrawMenuBarTemp as *const ()),
            ("CalcMenuBar", CalcMenuBar as *const ()),
        ] {
            assert_eq!(crate::lookup("user32.dll", name), Some(address), "{name}");
        }
        unsafe {
            let h = window::create_virtual_dialog_hwnd(
                "MenuBarInfoTest",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let hwnd = h as HWND;
            let menu = misc::CreateMenu();
            assert_eq!(
                misc::AppendMenuA(menu, 0, 101, c"&File".as_ptr().cast()),
                TRUE
            );
            assert_eq!(
                misc::AppendMenuA(menu, RIGHTJUSTIFY, 102, c"&View".as_ptr().cast()),
                TRUE
            );
            assert_eq!(misc::attach_menu(hwnd, menu), TRUE);
            let mut data = [0x55u8; 50];
            let out = data.as_mut_ptr().add(1);
            out.cast::<u32>().write_unaligned(BAR_INFO_SIZE);
            assert_eq!(GetMenuBarInfo(hwnd, OBJID_MENU, 0, out), TRUE);
            assert_eq!(out.add(24).cast::<usize>().read_unaligned(), menu);
            let bar = out.add(4).cast::<RECT>().read_unaligned();
            assert!(bar.width() > 100 && bar.height() > 0);
            assert_eq!(menu_bar_height(h, bar.width()), bar.height());
            assert!(menu_bar_height(h, 10) > bar.height());
            let mut measured = [0x54u8; 18];
            let dst = measured.as_mut_ptr().add(1).cast::<RECT>();
            assert_eq!(CalcMenuBar(hwnd, 20, 18, 10, dst), 0);
            assert_eq!(measured, [0x54; 18]);
            let height = CalcMenuBar(hwnd, 20, 30, 10, dst);
            assert_eq!(height, menu_bar_height(h, 10) as u32);
            assert_eq!(dst.read_unaligned(), RECT::new(20, 10, 30, 10 + height as i32));
            assert_eq!((measured[0], measured[17]), (0x54, 0x54));
            assert_eq!(HiliteMenuItem(hwnd, menu, 101, HILITE), TRUE);
            assert_eq!(HiliteMenuItem(hwnd, menu, 1, BY_POSITION | HILITE), TRUE);
            assert_eq!(misc::GetMenuState(menu, 101, 0) & HILITE, 0);
            assert_eq!(misc::GetMenuState(menu, 102, 0) & HILITE, HILITE);
            assert_eq!(GetMenuBarInfo(hwnd, OBJID_MENU, 2, out), TRUE);
            assert_eq!(out.add(40).cast::<u32>().read_unaligned(), 2);
            let item = out.add(4).cast::<RECT>().read_unaligned();
            assert_eq!(item.right, bar.right);
            assert!(item.left > bar.left);
            let rect = out.cast::<RECT>();
            assert_eq!(GetMenuItemRect(null_mut(), menu, 1, rect), TRUE);
            assert_eq!(rect.read_unaligned(), item);
            let point = ((item.top as u32 as u64) << 32) | item.left as u32 as u64;
            assert_eq!(MenuItemFromPoint(hwnd, menu, point), 1);
            assert_eq!(MenuItemFromPoint(hwnd, menu, u64::MAX), -1);
            assert_eq!(GetMenuItemRect(hwnd, menu, 2, rect), FALSE);
            assert_eq!(rect.read_unaligned(), item);
            assert_eq!((data[0], data[49]), (0x55, 0x55));
            let first = misc::CreatePopupMenu();
            let second = misc::CreatePopupMenu();
            assert_eq!(SetSystemMenu(hwnd, first), TRUE);
            assert_eq!(GetSystemMenu(hwnd, FALSE), first);
            assert_eq!(SetSystemMenu(hwnd, usize::MAX), FALSE);
            assert_eq!(GetSystemMenu(hwnd, FALSE), first);
            assert_eq!(SetSystemMenu(hwnd, second), TRUE);
            assert_eq!(misc::IsMenu(first), FALSE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(misc::IsMenu(second), FALSE);
            assert_eq!(misc::IsMenu(menu), FALSE);
        }
    }

    #[test]
    fn menu_bar_renders_highlight_and_restores_caller_dc() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        unsafe {
            let menu = misc::CreateMenu();
            assert_eq!(
                misc::AppendMenuA(menu, HILITE, 7, c"&Menu".as_ptr().cast()),
                TRUE
            );
            let dc = gdi::CreateCompatibleDC(0);
            let bitmap = gdi::CreateCompatibleBitmap(dc, 160, 48);
            let old = gdi::SelectObject(dc, bitmap);
            gdi::SetTextColor(dc, 0x00332211);
            let mut rect = RECT::new(1, 2, 151, 33);
            let h = DrawMenuBarTemp(null_mut(), dc, &mut rect, menu, 0);
            assert!(h > 0 && h < 40);
            assert_eq!(rect.bottom, rect.top + h as i32);
            assert_eq!(gdi::GetPixel(dc, 2, 4), misc::GetSysColor(13));
            assert_eq!(gdi::GetPixel(dc, 148, 4), misc::GetSysColor(4));
            assert_eq!(gdi::GetTextColor(dc), 0x00332211);
            assert_eq!(gdi::SelectObject(dc, old), bitmap);
            assert_eq!(gdi::DeleteObject(bitmap), TRUE);
            assert_eq!(gdi::DeleteDC(dc), TRUE);
            assert_eq!(misc::DestroyMenu(menu), TRUE);
        }
    }
    unsafe fn memory_bar(width: i32) -> (usize, usize, usize) {
        let dc = gdi::CreateCompatibleDC(0);
        let bitmap = gdi::CreateBitmap(width, 48, 1, 32, std::ptr::null());
        let old = gdi::SelectObject(dc, bitmap);
        assert_ne!(old, 0);
        (dc, bitmap, old)
    }

    unsafe fn close_bar((dc, bitmap, old): (usize, usize, usize)) {
        assert_eq!(gdi::SelectObject(dc, old), bitmap);
        assert_eq!(gdi::DeleteObject(bitmap), TRUE);
        assert_eq!(gdi::DeleteDC(dc), TRUE);
    }

    #[test]
    fn mdi_and_popup_menu_bitmaps_measure_draw_and_hit_test_without_owner_draw() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = window::create_virtual_dialog_hwnd(
                "MdiMenuBar",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            let menu = misc::CreateMenu();
            let child = misc::CreatePopupMenu();
            // As in MDI frame_menu::add, append the right-aligned
            // commands first. Insertion skips trailing system bitmaps,
            // so their visual order is minimize, restore, close.
            let buttons = [
                (0xf060, HBMMENU_MBAR_CLOSE),
                (0xf120, HBMMENU_MBAR_RESTORE),
                (0xf020, HBMMENU_MBAR_MINIMIZE),
            ];
            for (command, id) in buttons {
                assert_eq!(
                    misc::AppendMenuW(menu, RIGHTJUSTIFY | 4, command, id as *const u16),
                    TRUE
                );
            }
            assert_eq!(
                misc::InsertMenuW(
                    menu,
                    0,
                    BY_POSITION | 0x10 | 4,
                    child,
                    HBMMENU_SYSTEM as *const u16
                ),
                TRUE
            );
            assert_eq!(
                registry().menus[&menu]
                    .items
                    .iter()
                    .map(|item| item.bitmap)
                    .collect::<Vec<_>>(),
                [
                    HBMMENU_SYSTEM,
                    HBMMENU_MBAR_MINIMIZE,
                    HBMMENU_MBAR_RESTORE,
                    HBMMENU_MBAR_CLOSE
                ]
            );
            assert_eq!(misc::attach_menu(hwnd, menu), TRUE);
            let side = misc::GetSystemMetrics(15) - 4;
            for i in 0..4 {
                let mut stored = [0xccu8; 18];
                let ptr = stored.as_mut_ptr().add(1).cast::<RECT>();
                assert_eq!(GetMenuItemRect(hwnd, menu, i, ptr), TRUE);
                let r = ptr.read_unaligned();
                assert_eq!((stored[0], stored[17]), (0xcc, 0xcc));
                assert_eq!(r.width(), side);
                let point = ((r.top as u32 as u64) << 32) | r.left as u32 as u64;
                assert_eq!(MenuItemFromPoint(hwnd, menu, point), i as i32);
            }
            let canvas = memory_bar(240);
            let dc = canvas.0;
            let mut raw = [0xccu8; 18];
            let p = raw.as_mut_ptr().add(1).cast::<RECT>();
            p.write_unaligned(RECT::new(1, 2, 221, 36));
            let height = DrawMenuBarTemp(hwnd, dc, p, menu, 0);
            assert_eq!(height, misc::GetSystemMetrics(15) as u32);
            assert_eq!((raw[0], raw[17]), (0xcc, 0xcc));
            let sample = |x: i32, side: i32| {
                (3..3 + side)
                    .flat_map(|y| (x..x + side).map(move |x| gdi::GetPixel(dc, x, y)))
                    .collect::<Vec<_>>()
            };
            let blank = misc::GetSysColor(4);
            assert!(sample(1, side).iter().any(|&pixel| pixel != blank));
            assert_eq!(gdi::GetPixel(dc, 95, 8), blank);
            let first = 221 - 3 * side;
            let close_at = first + 2 * side;
            let close = sample(close_at, side);
            assert_ne!(close, sample(first, side));
            assert_ne!(close, sample(first + side, side));
            assert_eq!(HiliteMenuItem(hwnd, menu, 0xf060, HILITE), TRUE);
            assert_eq!(DrawMenuBarTemp(hwnd, dc, p, menu, 0), height);
            assert_ne!(close, sample(close_at, side));
            assert_eq!(window::DestroyWindow(hwnd), TRUE);

            let menu = misc::CreateMenu();
            // Explicit positions keep the two disabled pairs adjacent
            // independently of the automatic MDI append ordering.
            for id in [5usize, 6, 3, 7, 8, 9, 10, 11].into_iter().rev() {
                assert_eq!(
                    misc::InsertMenuW(menu, 0, BY_POSITION | 4, id, id as *const u16),
                    TRUE
                );
            }
            assert_eq!(DrawMenuBarTemp(null_mut(), dc, p, menu, 0), height);
            assert_ne!(sample(1, side), sample(1 + side, side));
            assert_ne!(sample(1 + 2 * side, side), sample(1 + 3 * side, side));
            let size = misc::GetSystemMetrics(54);
            let mut glyphs = Vec::new();
            for i in 0..4 {
                let glyph = sample(1 + side * 4 + i * size, size);
                assert!(glyph.iter().any(|&v| v == misc::GetSysColor(7)));
                assert!(!glyphs.contains(&glyph));
                glyphs.push(glyph);
            }
            assert_eq!(misc::DestroyMenu(menu), TRUE);
            close_bar(canvas);
        }
    }

    unsafe fn insert_bitmap(menu: usize, bitmap: usize, data: usize, state: u32) {
        let mut storage = [0xa5u8; 82];
        let info = storage.as_mut_ptr().add(1);
        info.cast::<u32>().write_unaligned(80);
        info.add(4).cast::<u32>().write_unaligned(1 | 2 | 32 | 128);
        info.add(12).cast::<u32>().write_unaligned(state);
        info.add(16).cast::<u32>().write_unaligned(77);
        info.add(48).cast::<usize>().write_unaligned(data);
        info.add(72).cast::<usize>().write_unaligned(bitmap);
        assert_eq!(misc::InsertMenuItemW(menu, 0, TRUE, info), TRUE);
        assert_eq!((storage[0], storage[81]), (0xa5, 0xa5));
    }

    #[test]
    fn custom_system_menu_bitmap_preserves_borrowed_handle_and_rejects_bad_data() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let canvas = memory_bar(64);
            let dc = canvas.0;
            let custom =
                gdi::CreateBitmap(2, 1, 1, 32, [0xff112233u32, 0xff557799].as_ptr().cast());
            assert_ne!(custom, 0);
            let mut box_ = RECT::new(7, 4, 60, 40);
            for (bitmap, data) in [(HBMMENU_SYSTEM, custom), (custom, 0)] {
                let menu = misc::CreateMenu();
                insert_bitmap(menu, bitmap, data, HILITE);
                assert_ne!(DrawMenuBarTemp(null_mut(), dc, &mut box_, menu, 0), 0);
                let expected = if bitmap == HBMMENU_SYSTEM {
                    0x332211
                } else {
                    0xccddee
                };
                assert_eq!(gdi::GetPixel(dc, 7, 5), expected);
                assert_eq!(misc::DestroyMenu(menu), TRUE);
                assert_eq!(gdi::GetObjectType(custom), 7);
            }
            assert_eq!(gdi::DeleteObject(custom), TRUE);
            for (bitmap, data) in [(HBMMENU_SYSTEM, usize::MAX - 1), (4, 0), (custom, 0)] {
                let menu = misc::CreateMenu();
                insert_bitmap(menu, bitmap, data, 0);
                let original = box_;
                assert_eq!(DrawMenuBarTemp(null_mut(), dc, &mut box_, menu, 0), 0);
                assert_eq!(box_, original);
                assert_eq!(misc::DestroyMenu(menu), TRUE);
            }
            close_bar(canvas);
        }
    }

    #[test]
    fn bitmap_callback_stages_win64_fields_translates_the_dc_and_allows_reentry() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static MEASURE: AtomicU32 = AtomicU32::new(0);
        static DRAW: AtomicU32 = AtomicU32::new(0);
        const COOKIE: usize = 0x1122_3344_55aa_6655;
        unsafe extern "win64" fn proc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
            if !matches!(msg, 0x002c | 0x002b) || wp != 0 || lp == 0 {
                return 0;
            }
            let p = lp as *mut u8;
            let dword = |offset: usize| p.add(offset).cast::<u32>().read_unaligned();
            let word = |offset: usize| p.add(offset).cast::<usize>().read_unaligned();
            if (dword(0), dword(4), dword(8)) != (1, 0, 77) {
                return 0;
            }
            if msg == 0x002c {
                if word(24) == usize::MAX {
                    p.add(12).cast::<u32>().write_unaligned(u32::MAX);
                    p.add(16).cast::<u32>().write_unaligned(7);
                    return 1;
                }
                if word(24) != COOKIE || (dword(12), dword(16)) != (0, 0) {
                    return 0;
                }
                p.add(12).cast::<u32>().write_unaligned(13);
                p.add(16).cast::<u32>().write_unaligned(7);
                MEASURE.fetch_add(1, Ordering::Relaxed);
                return 1;
            }
            let (menu, dc) = (word(24), word(32));
            let r = p.add(40).cast::<RECT>().read_unaligned();
            if word(56) != COOKIE
                || dword(12) != 1
                || dword(16) != 0x2f
                || misc::GetMenuItemCount(menu) != 1
                || (r.left, r.width(), r.height()) != (3, 13, 7)
            {
                return 0;
            }
            let mut nested = r;
            if DrawMenuBarTemp(hwnd, dc, &mut nested, menu, 0) != 0 {
                return 0;
            }
            let brush = gdi::CreateSolidBrush(0x335577);
            let ok = misc::FillRect(dc, &r, brush) != 0;
            gdi::DeleteObject(brush);
            gdi::SetTextColor(dc, 0x987654);
            DRAW.fetch_add(1, Ordering::Relaxed);
            ok as isize
        }
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            MEASURE.store(0, Ordering::Relaxed);
            DRAW.store(0, Ordering::Relaxed);
            let proc = crate::user32::register_typed_host_wndproc(proc);
            let hwnd = window::create_virtual_dialog_hwnd("BitmapCallback", "", 0, proc) as HWND;
            let owner = hwnd as usize;
            // ReplyMessage can release a foreign sender before WM_DRAWITEM
            // has stopped using its HDC or its staged guest structure.
            let foreign =
                std::thread::spawn(move || (callback_owner(owner), crate::teb::last_error()));
            assert_eq!(foreign.join().unwrap(), (false, e::WINDOW_OF_OTHER_THREAD));
            let malformed = Item {
                id: 77,
                bitmap: HBMMENU_CALLBACK,
                data: usize::MAX,
                ..Item::default()
            };
            assert!(MenuBitmap::measure(owner, &malformed).is_none());
            assert_eq!(crate::teb::last_error(), e::INVALID_DATA);
            let canvas = memory_bar(64);
            let dc = canvas.0;
            let menu = misc::CreateMenu();
            insert_bitmap(
                menu,
                HBMMENU_CALLBACK,
                COOKIE,
                DEFAULT | HILITE | CHECKED | 1,
            );
            let mut rect = RECT::new(8, 9, 58, 40);
            let original = rect;
            assert_eq!(DrawMenuBarTemp(null_mut(), dc, &mut rect, menu, 0), 0);
            assert_eq!(rect, original);
            assert_eq!(MEASURE.load(Ordering::Relaxed), 0);
            gdi::SetTextColor(dc, 0xabcdef);
            assert_ne!(DrawMenuBarTemp(hwnd, dc, &mut rect, menu, 0), 0);
            assert_eq!(MEASURE.load(Ordering::Relaxed), 1);
            assert_eq!(DRAW.load(Ordering::Relaxed), 1);
            assert_eq!(gdi::GetTextColor(dc), 0xabcdef);
            assert_eq!(gdi::GetPixel(dc, 13, 18), 0x335577);
            assert_eq!(gdi::GetPixel(dc, 23, 18), misc::GetSysColor(4));
            assert_eq!(misc::DestroyMenu(menu), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            close_bar(canvas);
        }
    }
}
