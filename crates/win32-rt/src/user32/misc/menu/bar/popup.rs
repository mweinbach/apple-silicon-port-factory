//! The vertical counterpart of menu bar measurement and drawing. Keep the
//! screen geometry used by USER32 queries separate from the local DC origin.

use super::{
    draw_item, gdi, measure_owner, misc, registry, window, Item, MeasurementDc, Measuring,
    MenuBitmap, MenuDc, CHECKED, DEFAULT, DISABLED, HILITE, OWNERDRAW, RECT, SEPARATOR,
};
use crate::types::HWND;

pub(in crate::user32::misc::menu) struct Layout {
    pub bounds: RECT,
    pub rows: Vec<RECT>,
    bitmaps: Vec<Option<MenuBitmap>>,
    gutter: i32,
}

impl Layout {
    pub(in crate::user32::misc::menu) unsafe fn measure(owner: usize, menu: usize) -> Option<Self> {
        let _measure = Measuring::enter(menu)?;
        let items = registry().menus.get(&menu)?.items.clone();
        if items.is_empty() {
            return None;
        }
        let dc = MeasurementDc(gdi::CreateCompatibleDC(0));
        let dc = MenuDc::new(dc.0, 0, items.iter().any(|item| item.state & DEFAULT != 0))?;
        let gutter = misc::GetSystemMetrics(71).max(dc.char_width).max(1) + 4;
        let mut width = 0;
        let mut top = 2i32;
        let mut rows = Vec::with_capacity(items.len());
        let mut bitmaps = Vec::with_capacity(items.len());
        for item in &items {
            let bitmap = if item.bitmap != 0 && item.kind & (OWNERDRAW | SEPARATOR) == 0 {
                Some(MenuBitmap::measure(owner, item)?)
            } else {
                None
            };
            let (w, h) = if item.kind & OWNERDRAW != 0 {
                measure_owner(owner, item, dc.row as u32)?
            } else {
                dc.size(owner, item, bitmap)?
            };
            bitmaps.push(bitmap);
            width = width.max(w);
            let bottom = top.checked_add(h.max(1))?;
            rows.push(RECT::new(2, top, 0, bottom));
            top = bottom;
        }
        let width = width.checked_add(gutter * 2 + 4)?;
        let height = top.checked_add(2)?;
        // This layout is a single column. Never present unreachable rows.
        if width > misc::GetSystemMetrics(0) || height > misc::GetSystemMetrics(1) {
            log::warn!("TrackPopupMenu: scrolling or multi-column layout is required");
            return None;
        }
        for row in &mut rows {
            row.right = width - 2;
        }
        Some(Self {
            bounds: RECT::new(0, 0, width, height),
            rows,
            bitmaps,
            gutter,
        })
    }

    pub(in crate::user32::misc::menu) unsafe fn paint(
        &self,
        owner: usize,
        menu: usize,
        hwnd: HWND,
    ) -> bool {
        let Some(items) = registry().menus.get(&menu).map(|m| m.items.clone()) else {
            return false;
        };
        if items.len() != self.rows.len() {
            return false;
        }
        let hdc = window::GetDC(hwnd);
        if hdc == 0 {
            return false;
        }
        let result = self.draw(owner, menu, &items, hdc);
        window::ReleaseDC(hwnd, hdc);
        window::ValidateRect(hwnd, std::ptr::null());
        result
    }

    unsafe fn draw(&self, owner: usize, menu: usize, items: &[Item], hdc: usize) -> bool {
        let Some(dc) = MenuDc::new(hdc, 0, items.iter().any(|item| item.state & DEFAULT != 0))
        else {
            return false;
        };
        if misc::FillRect(hdc, &self.bounds, misc::GetSysColorBrush(4)) == 0 {
            return false;
        }
        misc::FrameRect(hdc, &self.bounds, misc::GetSysColorBrush(16));
        for ((item, &rect), &bitmap) in items.iter().zip(&self.rows).zip(&self.bitmaps) {
            if item.kind & SEPARATOR != 0 {
                let y = rect.top + rect.height() / 2;
                let line = RECT::new(rect.left + self.gutter, y, rect.right - 2, y + 1);
                misc::FillRect(hdc, &line, misc::GetSysColorBrush(16));
                continue;
            }
            if item.kind & OWNERDRAW != 0 {
                if !draw_item(&dc, owner, menu, item, rect, None) {
                    return false;
                }
                continue;
            }
            let selected = item.state & HILITE != 0;
            if selected {
                misc::FillRect(hdc, &rect, misc::GetSysColorBrush(13));
            }
            let color = if item.state & DISABLED != 0 {
                17
            } else if selected {
                14
            } else {
                7
            };
            dc.select_font(item);
            gdi::SetTextColor(hdc, misc::GetSysColor(color));
            gdi::SetBkMode(hdc, 1);
            let text = |units: &[u16], mut area: RECT, alignment: u32| {
                if !units.is_empty() {
                    misc::DrawTextW(
                        hdc,
                        units.as_ptr(),
                        units.len() as i32,
                        &mut area,
                        super::DT_SINGLELINE | 4 | alignment,
                    );
                }
            };
            let mut label = RECT::new(
                rect.left + self.gutter,
                rect.top,
                rect.right - self.gutter,
                rect.bottom,
            );
            if let Some(bitmap) = bitmap {
                if !bitmap.draw(&dc, owner, menu, item, label) {
                    return false;
                }
                label.left = label.left.saturating_add(bitmap.width + 2).min(label.right);
            }
            if let Some(units) = &item.text {
                let mut parts = units.splitn(2, |&u| u == b'\t' as u16);
                text(parts.next().unwrap_or_default(), label, 0);
                if let Some(shortcut) = parts.next() {
                    text(shortcut, label, 2);
                }
            }
            if item.state & CHECKED != 0 {
                text(
                    &[0x2713],
                    RECT::new(rect.left, rect.top, rect.left + self.gutter, rect.bottom),
                    1,
                );
            }
            if item.submenu != 0 {
                text(
                    &[0x25b6],
                    RECT::new(rect.right - self.gutter, rect.top, rect.right, rect.bottom),
                    1,
                );
            }
        }
        true
    }
}
