//! GDI drawing common to the list, combo and scrollbar controls.
//! Owner notifications and paint states adapted from Wine 12.0-rc2
//! dlls/user32/listbox.c, combo.c and scroll.c.
//! Copyright 1996 Alexandre Julliard, 1997 Alex Korobka, 1993 Martin Ayotte.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32;

pub(super) const PRINTCLIENT: u32 = 0x0318;
pub(super) const CTLCOLORLISTBOX: u32 = 0x0134;
pub(super) const CTLCOLORSCROLLBAR: u32 = 0x0137;
pub(super) const SELECTED: u32 = 1;
pub(super) const DISABLED: u32 = 4;
pub(super) const FOCUS: u32 = 0x10;
pub(super) const COMBOBOXEDIT: u32 = 0x1000;

/// Both EM_SETTABSTOPS and LB_SETTABSTOPS copy a caller-owned INT array.
/// The caller may release the array as soon as SendMessage returns.
pub(super) unsafe fn read_tab_stops(count: usize, pointer: LPARAM) -> Option<Vec<i32>> {
    if count > i32::MAX as usize {
        set_error(e::INVALID_PARAMETER);
        return None;
    }
    if count != 0 && !guest::valid(pointer as usize, count * 4, false) {
        set_error(e::NOACCESS);
        return None;
    }
    let mut stops = Vec::new();
    if stops.try_reserve_exact(count).is_err() {
        set_error(8 /* ERROR_NOT_ENOUGH_MEMORY */);
        return None;
    }
    for i in 0..count {
        stops.push((pointer as *const i32).add(i).read_unaligned());
    }
    Some(stops)
}

/// A horizontal dialog unit is one quarter of the average character width.
pub(super) fn tab_pixel(stop: i32, width: i32) -> i32 {
    let n = i64::from(stop) * i64::from(width);
    ((n + n.signum() * 2) / 4).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

pub(super) struct Canvas {
    pub(super) dc: usize,
    pub(super) client: RECT,
    pub(super) clip: RECT,
}

pub(super) unsafe fn dispatch(h: usize, wp: WPARAM, draw: impl FnOnce(Canvas)) -> LRESULT {
    let hwnd = h as HWND;
    let mut ps = std::mem::zeroed();
    let dc = if wp == 0 { window::BeginPaint(hwnd, &mut ps) } else { wp };
    if dc == 0 {
        return 0;
    }
    if caret::drawable(dc) {
        let saved = gdi32::SaveDC(dc);
        if saved != 0 {
            let (width, height) = window::client_size(h).unwrap_or_default();
            let client = RECT::new(0, 0, width, height);
            gdi32::IntersectClipRect(dc, 0, 0, width, height);
            let mut rc = gdi32::GdiRect::default();
            if gdi32::GetClipBox(dc, &mut rc) > 1 {
                if let Some(clip) = client.intersect(&RECT::new(rc.left, rc.top, rc.right, rc.bottom)) {
                    draw(Canvas { dc, client, clip });
                }
            }
            gdi32::RestoreDC(dc, saved);
        }
    }
    if wp == 0 {
        window::EndPaint(hwnd, &ps);
    }
    0
}

impl Canvas {
    pub(super) unsafe fn background(&self, h: usize, msg: u32, fallback: i32) -> usize {
        let parent = window::get(h).map_or(0, |w| w.data().parent);
        let brush = if parent == 0 {
            0
        } else {
            send_message(parent, msg, self.dc, h as LPARAM) as usize
        };
        if brush != 0 {
            return brush;
        }
        gdi32::SetTextColor(self.dc, misc::GetSysColor(8));
        gdi32::SetBkColor(self.dc, misc::GetSysColor(fallback));
        misc::GetSysColorBrush(fallback)
    }

    pub(super) unsafe fn item(&self, h: usize, kind: u32, row: &Item) {
        let dc = self.dc;
        let r = row.rect;
        let saved = gdi32::SaveDC(dc);
        if saved == 0 {
            return;
        }
        gdi32::IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
        if let Some(text) = &row.text {
            if row.state & SELECTED != 0 {
                misc::FillRect(dc, &r, misc::GetSysColorBrush(13));
                gdi32::SetTextColor(dc, misc::GetSysColor(14));
            }
            if row.state & DISABLED != 0 {
                gdi32::SetTextColor(dc, misc::GetSysColor(17));
            }
            if !text.is_empty() {
                gdi32::SetBkMode(dc, 1);
                let mut content = r;
                content.left = content.left.saturating_add(2);
                if let Some(tabs) = &row.tabs {
                    misc::TabbedTextOutW(
                        dc,
                        content.left,
                        content.top,
                        text.as_ptr(),
                        text.len() as i32,
                        tabs.len() as i32,
                        tabs.as_ptr(),
                        r.left,
                    );
                } else {
                    let flags = 0x800 | 0x20 | if kind == owner::COMBOBOX { 4 } else { 0 };
                    misc::DrawTextW(dc, text.as_ptr(), text.len() as i32, &mut content, flags);
                }
            }
            if row.state & FOCUS != 0 {
                misc::DrawFocusRect(dc, &r);
            }
        } else {
            owner::draw(h, kind, row.index as u32, row.state, dc, r, row.data);
        }
        gdi32::RestoreDC(dc, saved);
    }
}

pub(super) struct Item {
    pub(super) rect: RECT,
    pub(super) index: i32,
    pub(super) state: u32,
    pub(super) data: usize,
    pub(super) text: Option<Vec<u16>>,
    pub(super) tabs: Option<std::sync::Arc<[i32]>>,
}
