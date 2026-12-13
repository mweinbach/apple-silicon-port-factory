//! BUTTON and STATIC GDI rendering for window DCs and WM_PRINTCLIENT.
//! Adapted from Wine 12.0-rc2 dlls/user32/button.c and static.c.
//! Copyright 1993 Johannes Ruscheinski, 1993 David W. Metcalfe,
//! 1994 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! All image and font handles are borrowed. The outer Canvas saves the
//! caller's DC and clips to the control before any parent notification.

use super::*;
use crate::misc::gdi32 as gdi;

const WM_CTLCOLORBTN: u32 = 0x135;
const ODT_BUTTON: u32 = 4;
const ODT_STATIC: u32 = 5;
const SS_OWNERDRAW: u32 = 0x000d;
const BS_OWNERDRAW: u32 = 0x000b;
const BS_LEFTTEXT: u32 = 0x0020;
const BS_ICON: u32 = 0x0040;
const BS_BITMAP: u32 = 0x0080;
const BS_PUSHLIKE: u32 = 0x1000;
const BS_MULTILINE: u32 = 0x2000;
const BS_FLAT: u32 = 0x8000;
const WS_EX_RIGHT: u32 = 0x1000;
const DT_CENTER: u32 = 1;
const DT_RIGHT: u32 = 2;
const DT_VCENTER: u32 = 4;
const DT_BOTTOM: u32 = 8;
const DT_WORDBREAK: u32 = 0x10;
const DT_SINGLELINE: u32 = 0x20;
const DT_EXPANDTABS: u32 = 0x40;
const DT_CALCRECT: u32 = 0x400;
const DT_NOPREFIX: u32 = 0x800;
const COLOR_FACE: i32 = 15;
const COLOR_GRAYTEXT: i32 = 17;

pub(super) fn invalidate(h: usize) {
    if window::exists(h) {
        unsafe {
            window::InvalidateRect(h as HWND, std::ptr::null(), FALSE);
        }
    }
}

fn inset(r: RECT, n: i32) -> RECT {
    let x = n.min(r.width().max(0) / 2);
    let y = n.min(r.height().max(0) / 2);
    RECT::new(r.left + x, r.top + y, r.right - x, r.bottom - y)
}

fn align(area: RECT, width: i32, height: i32, flags: u32) -> RECT {
    let x = if flags & DT_RIGHT != 0 {
        area.right.saturating_sub(width)
    } else if flags & DT_CENTER != 0 {
        area.left.saturating_add(area.width() / 2 - width / 2)
    } else {
        area.left
    };
    let y = if flags & DT_BOTTOM != 0 {
        area.bottom.saturating_sub(height)
    } else if flags & DT_VCENTER != 0 {
        area.top.saturating_add(area.height() / 2 - height / 2)
    } else {
        area.top
    };
    RECT::new(x, y, x.saturating_add(width), y.saturating_add(height))
}

unsafe fn bitmap_size(image: usize) -> Option<(i32, i32)> {
    let mut data = [0i32; 8];
    if gdi::GetObjectType(image) != 7 || gdi::GetObjectW(image, 32, data.as_mut_ptr().cast()) != 32 {
        return None;
    }
    let (width, height) = (data[1], data[2].checked_abs()?);
    (width > 0 && height > 0).then_some((width, height))
}

const IMAGE_CURSOR: u32 = 2;
const IMAGE_ENHMETAFILE: u32 = 3;
const SS_ENHMETAFILE: u32 = 15;
const SS_REALSIZECONTROL: u32 = 0x40;
const SS_REALSIZEIMAGE: u32 = 0x800;

pub(super) fn forget_static(h: usize) {
    let old = static_states().lock().unwrap_or_else(|e| e.into_inner()).remove(&h);
    if let Some(state) = old.filter(|s| s.loaded_bitmap) {
        unsafe {
            gdi::DeleteObject(state.image);
        }
    }
}

fn image_kind(style: u32, requested: u32) -> Option<u32> {
    match (style & SS_TYPEMASK, requested) {
        (SS_ICON, IMAGE_ICON | IMAGE_CURSOR) => Some(IMAGE_ICON),
        (SS_BITMAP, IMAGE_BITMAP) => Some(IMAGE_BITMAP),
        (SS_ENHMETAFILE, IMAGE_ENHMETAFILE) => Some(IMAGE_ENHMETAFILE),
        _ => None,
    }
}

pub(super) fn static_image(h: usize, requested: u32) -> LRESULT {
    let Some(w) = window::get(h) else { return 0 };
    let Some(kind) = image_kind(w.data().style, requested) else {
        return 0;
    };
    static_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&h)
        .filter(|s| s.image_type == kind)
        .map_or(0, |s| s.image as LRESULT)
}

pub(super) unsafe fn set_static_image(h: usize, requested: u32, handle: usize, loaded: bool) -> LRESULT {
    let Some(w) = window::get(h) else { return 0 };
    let (style, native) = {
        let data = w.data();
        (data.style, data.native_control)
    };
    let Some(kind) = image_kind(style, requested) else {
        return 0;
    };
    let dimensions = match kind {
        _ if handle == 0 => None,
        IMAGE_BITMAP => bitmap_size(handle),
        IMAGE_ICON => {
            cursor::icon_dimensions(handle).and_then(|(x, y)| Some((i32::try_from(x).ok()?, i32::try_from(y).ok()?)))
        }
        _ => {
            log::warn!("user32!STM_SETIMAGE cannot play enhanced metafiles into a STATIC control");
            set_error(crate::types::err::ERROR_NOT_SUPPORTED);
            return 0;
        }
    };
    if handle != 0 && dimensions.is_none() {
        set_error(crate::types::err::ERROR_INVALID_HANDLE);
        return 0;
    }
    let previous = {
        let mut states = static_states().lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = states.get_mut(&h) else { return 0 };
        state.image_type = kind;
        state.loaded_bitmap = loaded && kind == IMAGE_BITMAP && handle != 0;
        std::mem::replace(&mut state.image, handle)
    };
    if kind == IMAGE_ICON && native {
        crate::macos::control_set_icon(h, cursor::icon_payload(handle));
    }
    if let Some((width, height)) = dimensions.filter(|_| style & (SS_CENTERIMAGE | SS_REALSIZECONTROL) == 0) {
        window::SetWindowPos(
            h as HWND,
            std::ptr::null_mut(),
            0,
            0,
            width,
            height,
            window::SWP_NOACTIVATE | window::SWP_NOMOVE | window::SWP_NOZORDER,
        );
    }
    invalidate(h);
    previous as LRESULT
}

/// Resource titles may be either MAKEINTRESOURCE or the Unicode ordinal
/// marker supplied by the dialog manager. Copy names before invoking loaders.
pub(super) unsafe fn load_static_image(h: usize, lp: LPARAM) {
    let Some(w) = window::get(h) else { return };
    let (style, instance) = {
        let data = w.data();
        (data.style, data.instance)
    };
    let kind = style & SS_TYPEMASK;
    if !matches!(kind, SS_ICON | SS_BITMAP)
        || !guest::valid(lp as usize, std::mem::size_of::<window::CREATESTRUCT>(), false)
    {
        return;
    }
    let name = (lp as *const window::CREATESTRUCT).read_unaligned().name;
    if name == 0 {
        return;
    }
    let mut units;
    let resource = if name <= u16::MAX as usize {
        name as LPCWSTR
    } else {
        let Some(text) = guest::wide_units(name as LPCWSTR, 32768) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        if let [0xffff, id, ..] = text.as_slice() {
            *id as usize as LPCWSTR
        } else {
            units = text;
            units.push(0);
            units.as_ptr()
        }
    };
    let inst = instance as HINSTANCE;
    if kind == SS_BITMAP {
        if instance > u16::MAX as usize {
            let bitmap = cursor::LoadBitmapW(inst, resource);
            if bitmap != 0 {
                set_static_image(h, IMAGE_BITMAP, bitmap, true);
            }
        }
        return;
    }
    let mut icon = 0;
    if instance > u16::MAX as usize {
        if style & SS_REALSIZEIMAGE != 0 {
            icon = cursor::LoadImageW(inst, resource, IMAGE_ICON, 0, 0, 0x8000 /* LR_SHARED */);
        } else {
            icon = cursor::LoadIconW(inst, resource);
            if icon == 0 {
                icon = cursor::LoadCursorW(inst, resource);
            }
        }
    }
    if icon == 0 {
        icon = cursor::LoadIconW(std::ptr::null_mut(), resource);
    }
    if icon != 0 {
        set_static_image(h, IMAGE_ICON, icon, true);
    }
}

unsafe fn draw_image(
    dc: usize,
    area: RECT,
    kind: u32,
    image: usize,
    alignment: Option<u32>,
    use_corner_color: bool,
) -> Option<RECT> {
    if image == 0 || area.width() <= 0 || area.height() <= 0 {
        return None;
    }
    let (width, height) = match kind {
        IMAGE_ICON => {
            let (w, h) = cursor::icon_dimensions(image)?;
            (i32::try_from(w).ok()?, i32::try_from(h).ok()?)
        }
        IMAGE_BITMAP => bitmap_size(image)?,
        _ => return None,
    };
    let r = alignment.map_or(area, |flags| align(area, width, height, flags));
    if kind == IMAGE_ICON {
        return (gdi::DrawIconEx(dc, r.left, r.top, image, r.width(), r.height(), 0, 0, 3) != FALSE).then_some(r);
    }
    let source = gdi::CreateCompatibleDC(dc);
    if source == 0 {
        return None;
    }
    let old = gdi::SelectObject(source, image);
    let mut drawn = false;
    if old != 0 && old != usize::MAX {
        if use_corner_color {
            let color = gdi::GetPixel(source, 0, 0);
            if color != u32::MAX {
                let brush = gdi::CreateSolidBrush(color);
                if brush != 0 {
                    misc::FillRect(dc, &area, brush);
                    gdi::DeleteObject(brush);
                }
            }
        }
        drawn = gdi::StretchBlt(
            dc,
            r.left,
            r.top,
            r.width(),
            r.height(),
            source,
            0,
            0,
            width,
            height,
            0x00cc0020,
        ) != FALSE;
        gdi::SelectObject(source, old);
    }
    gdi::DeleteDC(source);
    drawn.then_some(r)
}

unsafe fn prepare(h: usize, canvas: &paint::Canvas, font: usize, color: u32) -> Option<usize> {
    if font != 0 {
        gdi::SelectObject(canvas.dc, font);
    }
    let brush = canvas.background(h, color, COLOR_FACE);
    // WM_CTLCOLOR can synchronously destroy the control or invalidate the
    // supplied DC. Do not send a stale DRAWITEMSTRUCT to its former owner.
    (window::exists(h) && caret::drawable(canvas.dc)).then_some(brush)
}

unsafe fn label(h: usize, canvas: paint::Canvas) {
    let Some(w) = window::get(h) else { return };
    let (style, exstyle, enabled) = {
        let d = w.data();
        (d.style, d.exstyle, d.enabled)
    };
    let Some(state) = static_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&h)
        .cloned()
    else {
        return;
    };
    let Some(brush) = prepare(h, &canvas, state.font, wm::CTLCOLORSTATIC) else {
        return;
    };
    let dc = canvas.dc;
    let mut r = canvas.client;
    let kind = style & SS_TYPEMASK;
    match kind {
        SS_OWNERDRAW => owner::draw(h, ODT_STATIC, 0, if enabled { 0 } else { paint::DISABLED }, dc, r, 0),
        SS_BLACKRECT..=SS_WHITEFRAME => {
            let index = [21, 16, 20][((kind - SS_BLACKRECT) % 3) as usize];
            let color = misc::GetSysColorBrush(index);
            if kind >= SS_BLACKFRAME {
                misc::FrameRect(dc, &r, color);
            } else {
                misc::FillRect(dc, &r, color);
            }
        }
        SS_ETCHEDHORZ | SS_ETCHEDVERT | SS_ETCHEDFRAME => {
            let sides = match kind {
                SS_ETCHEDHORZ => 2,
                SS_ETCHEDVERT => 1,
                _ => 15,
            };
            misc::DrawEdge(dc, &mut r, 6 /* EDGE_ETCHED */, sides);
        }
        SS_ICON | SS_BITMAP => {
            misc::FillRect(dc, &r, brush);
            let center = (style & SS_CENTERIMAGE != 0).then_some(DT_CENTER | DT_VCENTER);
            let expected = if kind == SS_ICON { IMAGE_ICON } else { IMAGE_BITMAP };
            if state.image_type == expected {
                draw_image(dc, r, expected, state.image, center, center.is_some());
            }
        }
        SS_LEFT | SS_CENTER | SS_RIGHT | SS_SIMPLE | SS_LEFTNOWORDWRAP => {
            let mut flags = match kind {
                SS_SIMPLE => DT_SINGLELINE,
                SS_LEFTNOWORDWRAP => DT_EXPANDTABS,
                _ => kind | DT_EXPANDTABS | DT_WORDBREAK,
            };
            if exstyle & WS_EX_RIGHT != 0 {
                flags = (flags & !DT_CENTER) | DT_RIGHT;
            }
            if style & SS_NOPREFIX != 0 {
                flags |= DT_NOPREFIX;
            }
            if kind != SS_SIMPLE {
                misc::FillRect(dc, &r, brush);
                gdi::SetBkMode(dc, 1);
                if !enabled {
                    gdi::SetTextColor(dc, misc::GetSysColor(COLOR_GRAYTEXT));
                }
                if style & SS_CENTERIMAGE != 0 {
                    flags |= DT_SINGLELINE | DT_VCENTER;
                }
                flags |= match style & 0xc000 {
                    0x4000 => DT_SINGLELINE | 0x8000,  // DT_END_ELLIPSIS
                    0x8000 => DT_SINGLELINE | 0x4000,  // DT_PATH_ELLIPSIS
                    0xc000 => DT_SINGLELINE | 0x40000, // DT_WORD_ELLIPSIS
                    _ => 0,
                };
            }
            let Some(text) = window::internal_text(h).filter(|s| !s.is_empty()) else {
                return;
            };
            if kind == SS_SIMPLE && style & SS_NOPREFIX != 0 {
                gdi::ExtTextOutW(
                    dc,
                    0,
                    0,
                    6,
                    (&r as *const RECT).cast(),
                    text.as_ptr(),
                    text.len() as u32,
                    std::ptr::null(),
                );
            } else {
                misc::DrawTextW(dc, text.as_ptr(), text.len() as i32, &mut r, flags);
            }
        }
        SS_ENHMETAFILE => {
            // Until a valid image can be associated, paint the empty background.
            misc::FillRect(dc, &r, brush);
        }
        _ => set_error(e::INVALID_PARAMETER),
    }
}

fn button_format(style: u32, push: bool, right: bool) -> u32 {
    let horizontal = if right {
        DT_RIGHT
    } else {
        match style & 0x300 {
            0x100 => 0,
            0x200 => DT_RIGHT,
            0x300 => DT_CENTER,
            _ if push => DT_CENTER,
            _ => 0,
        }
    };
    let vertical = match style & 0xc00 {
        0x400 => 0,
        0x800 => DT_BOTTOM,
        _ => DT_VCENTER,
    };
    horizontal
        | vertical
        | if style & BS_MULTILINE != 0 {
            DT_WORDBREAK
        } else {
            DT_SINGLELINE
        }
}

unsafe fn text_rect(dc: usize, text: &[u16], area: RECT, flags: u32) -> Option<RECT> {
    if text.is_empty() || area.width() <= 0 || area.height() <= 0 {
        return None;
    }
    let mut bounds = RECT::new(0, 0, area.width(), area.height());
    if misc::DrawTextW(dc, text.as_ptr(), text.len() as i32, &mut bounds, flags | DT_CALCRECT) <= 0 {
        return None;
    }
    Some(align(
        area,
        bounds.width().min(area.width()),
        bounds.height().min(area.height()),
        flags,
    ))
}

unsafe fn button(h: usize, canvas: paint::Canvas) {
    let Some(w) = window::get(h) else { return };
    let (style, right, enabled) = {
        let d = w.data();
        (d.style, d.exstyle & WS_EX_RIGHT != 0, d.enabled)
    };
    let Some(state) = button_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&h)
        .cloned()
    else {
        return;
    };
    let kind = style & BS_TYPEMASK;
    let check = matches!(
        kind,
        BS_CHECKBOX | BS_AUTOCHECKBOX | BS_3STATE | BS_AUTO3STATE | BS_RADIOBUTTON | BS_AUTORADIOBUTTON
    );
    let group = kind == BS_GROUPBOX;
    let push = !group && (!check || style & BS_PUSHLIKE != 0);
    let color = if push { WM_CTLCOLORBTN } else { wm::CTLCOLORSTATIC };
    let Some(brush) = prepare(h, &canvas, state.font, color) else {
        return;
    };
    let dc = canvas.dc;
    let client = canvas.client;
    let focused = state.other_bits & BST_FOCUS as u16 != 0;
    if kind == BS_OWNERDRAW {
        let flags = (if focused { paint::FOCUS } else { 0 })
            | (if state.pushed { paint::SELECTED } else { 0 })
            | (if enabled { 0 } else { paint::DISABLED });
        owner::draw(h, ODT_BUTTON, 0, flags, dc, client, 0);
        return;
    }

    let mut flags = button_format(style, push, right);
    let mut frame = if enabled {
        0
    } else {
        0x100 /* DFCS_INACTIVE */
    };
    if state.pushed {
        frame |= 0x200;
    }
    if check && state.check != 0 {
        frame |= 0x400;
    }
    if style & BS_FLAT != 0 {
        frame |= 0x4000;
    }
    let mut content = client;
    let text = window::internal_text(h).unwrap_or_default();
    gdi::SetBkMode(dc, 1);
    if !enabled || (push && state.check == 2) {
        gdi::SetTextColor(dc, misc::GetSysColor(COLOR_GRAYTEXT));
    }

    if group {
        flags = (flags & !(DT_VCENTER | DT_BOTTOM | DT_WORDBREAK)) | DT_SINGLELINE;
        let mut title = inset(client, 7);
        title.top = 0;
        title.bottom = client.bottom;
        let title = text_rect(dc, &text, title, flags);
        let mut border = client;
        border.top = title.map_or(0, |r| r.height() / 2);
        misc::DrawEdge(dc, &mut border, 6, 15);
        if let Some(mut r) = title {
            let background = RECT::new(r.left - 1, r.top, r.right.saturating_add(1), r.bottom);
            misc::FillRect(dc, &background, brush);
            misc::DrawTextW(dc, text.as_ptr(), text.len() as i32, &mut r, flags);
        }
        return;
    }
    if push {
        if matches!(kind, BS_DEFPUSHBUTTON | BS_DEFSPLITBUTTON | BS_DEFCOMMANDLINK) {
            misc::FrameRect(dc, &content, misc::GetSysColorBrush(6));
            content = inset(content, 1);
        }
        misc::DrawFrameControl(dc, &mut content, 4, frame | 0x2010 /* BUTTONPUSH | ADJUSTRECT */);
        content = inset(content, 1);
        if matches!(kind, BS_SPLITBUTTON | BS_DEFSPLITBUTTON) && content.width() >= 18 {
            let mut arrow = content;
            arrow.left = arrow.right - 16;
            content.right = arrow.left;
            misc::DrawFrameControl(dc, &mut arrow, 3, frame | 5 /* DFCS_SCROLLCOMBOBOX */);
        }
    } else {
        misc::FillRect(dc, &client, brush);
        let dpi = window::GetDpiForWindow(h as HWND);
        let side = ((13 * dpi as i64 + 48) / 96).clamp(1, i64::from(client.width().min(client.height()))) as i32;
        let to_right = style & BS_LEFTTEXT != 0 || right;
        let mut mark = align(
            client,
            side,
            side,
            (flags & (DT_VCENTER | DT_BOTTOM)) | if to_right { DT_RIGHT } else { 0 },
        );
        if to_right {
            content.right = mark.left.saturating_sub(4).max(content.left);
        } else {
            content.left = mark.right.saturating_add(4).min(content.right);
        }
        frame |= if matches!(kind, BS_RADIOBUTTON | BS_AUTORADIOBUTTON) {
            4
        } else if state.check == 2 {
            8
        } else {
            0
        };
        misc::DrawFrameControl(dc, &mut mark, 4, frame);
    }
    if content.width() <= 0 || content.height() <= 0 {
        return;
    }
    let focus = content;
    if push && state.pushed {
        content = content.offset(1, 1);
    }
    let size = match style & (BS_BITMAP | BS_ICON) {
        BS_ICON if state.image_type == IMAGE_ICON => {
            draw_image(dc, content, IMAGE_ICON, state.image, Some(flags), false)
        }
        BS_BITMAP if state.image_type == IMAGE_BITMAP => {
            draw_image(dc, content, IMAGE_BITMAP, state.image, Some(flags), false)
        }
        0 => text_rect(dc, &text, content, flags).map(|mut r| {
            misc::DrawTextW(dc, text.as_ptr(), text.len() as i32, &mut r, flags);
            r
        }),
        _ => None,
    };
    if focused {
        let r = if push { focus } else { size.unwrap_or(focus) };
        misc::DrawFocusRect(dc, &r);
    }
}

pub(super) unsafe fn paint_control(h: usize, msg: u32, wp: WPARAM, is_button: bool) -> LRESULT {
    if msg == wm::ERASEBKGND {
        // Static labels and ordinary buttons paint their own backgrounds
        // with the foreground. Owner-drawn buttons erase before WM_DRAWITEM.
        if is_button && window::get(h).is_some_and(|w| w.data().style & BS_TYPEMASK == BS_OWNERDRAW) {
            if !caret::drawable(wp) {
                return 0;
            }
            let mut erased = 0;
            paint::dispatch(h, wp, |canvas| {
                if let Some(brush) = prepare(h, &canvas, 0, WM_CTLCOLORBTN) {
                    erased = misc::FillRect(canvas.dc, &canvas.client, brush);
                }
            });
            return erased as LRESULT;
        }
        return 1;
    }
    if wp == 0 && msg == paint::PRINTCLIENT {
        return 0;
    }
    paint::dispatch(h, wp, |canvas| {
        if is_button {
            button(h, canvas);
        } else {
            label(h, canvas);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::user32::window::{CreateWindowExW, DestroyWindow, SetWindowLongPtrW, GWLP_WNDPROC};
    use crate::user32::{register_typed_host_wndproc, TEST_SERIAL};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Surface {
        dc: usize,
        image: usize,
        old: usize,
    }

    impl Surface {
        unsafe fn new(width: i32, height: i32) -> Self {
            let dc = gdi::CreateCompatibleDC(0);
            let image = gdi::CreateBitmap(width, height, 1, 32, null());
            assert_ne!(dc, 0);
            assert_ne!(image, 0);
            let old = gdi::SelectObject(dc, image);
            assert_ne!(old, 0);
            Self { dc, image, old }
        }

        unsafe fn pixels(&self, width: i32, height: i32) -> Vec<u32> {
            let mut result = Vec::new();
            for y in 0..height {
                for x in 0..width {
                    result.push(gdi::GetPixel(self.dc, x, y));
                }
            }
            result
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            unsafe {
                gdi::SelectObject(self.dc, self.old);
                gdi::DeleteDC(self.dc);
                gdi::DeleteObject(self.image);
            }
        }
    }

    unsafe fn create(parent: HWND, class: &str, name: &str, style: u32, id: usize) -> HWND {
        let h = CreateWindowExW(
            0,
            to_wide_z(class).as_ptr(),
            to_wide_z(name).as_ptr(),
            if parent.is_null() { ws::POPUP } else { ws::CHILD | style },
            0,
            0,
            96,
            28,
            parent,
            id,
            null_mut(),
            null_mut(),
        );
        assert!(!h.is_null());
        h
    }

    #[test]
    fn button_and_static_print_use_clipped_pixels_and_borrowed_images() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let parent = create(null_mut(), "Static", "", 0, 0);
            let _owner = super::super::tests::WindowGuard(parent);
            let surface = Surface::new(100, 32);
            let dc = surface.dc;
            let render = |h: HWND| send_message(h as usize, paint::PRINTCLIENT, dc, 4);
            let gray = create(parent, "Static", "", SS_GRAYRECT, 1);
            gdi::SetPixel(dc, 0, 0, 0x123456);
            gdi::SetPixel(dc, 80, 16, 0x102030);
            let saved = gdi::SaveDC(dc);
            assert!(saved > 0);
            assert_eq!(gdi::IntersectClipRect(dc, 3, 2, 60, 20), 2); // SIMPLEREGION
            render(gray);
            let mut clip = gdi::GdiRect::default();
            assert_eq!(gdi::GetClipBox(dc, &mut clip), 2);
            assert_eq!((clip.left, clip.top, clip.right, clip.bottom), (3, 2, 60, 20));
            // GetPixel obeys the clip too. Restore the caller's DC before
            // checking that both excluded sentinel pixels survived the paint.
            assert_eq!(gdi::GetPixel(dc, 0, 0), u32::MAX); // CLR_INVALID
            assert_eq!(gdi::GetPixel(dc, 80, 16), u32::MAX);
            assert_eq!(gdi::RestoreDC(dc, saved), TRUE);
            assert_eq!(gdi::GetPixel(dc, 0, 0), 0x123456);
            assert_eq!(gdi::GetPixel(dc, 3, 2), misc::GetSysColor(16));
            assert_eq!(gdi::GetPixel(dc, 80, 16), 0x102030);
            let frame = create(parent, "Static", "", SS_BLACKFRAME, 2);
            render(frame);
            assert_eq!(gdi::GetPixel(dc, 0, 0), misc::GetSysColor(21));
            assert_eq!(gdi::GetPixel(dc, 80, 16), 0x102030);
            let image = create(parent, "Static", "", SS_BITMAP | SS_CENTERIMAGE, 3);
            let picture = Surface::new(2, 2);
            gdi::SetPixel(picture.dc, 0, 0, 0x501040);
            gdi::SetPixel(picture.dc, 1, 1, 0x607080);
            assert_eq!(gdi::SelectObject(picture.dc, picture.old), picture.image);
            assert_eq!(
                send_message(
                    image as usize,
                    wm::STM_SETIMAGE,
                    IMAGE_BITMAP as usize,
                    picture.image as LPARAM
                ),
                0
            );
            render(image);
            assert_eq!(gdi::GetPixel(dc, 1, 1), 0x501040);
            assert_eq!(gdi::GetPixel(dc, 48, 14), 0x607080);
            let check = create(parent, "Button", "", BS_CHECKBOX, 4);
            render(check);
            let off = surface.pixels(16, 28);
            send_message(check as usize, wm::BM_SETCHECK, 1, 0);
            render(check);
            assert_ne!(surface.pixels(16, 28), off);
            let button = create(parent, "Button", "Save", BS_DEFPUSHBUTTON, 5);
            let color = gdi::GetTextColor(dc);
            let mode = gdi::GetBkMode(dc);
            render(button);
            let up = surface.pixels(96, 28);
            send_message(button as usize, wm::BM_SETSTATE, 1, 0);
            render(button);
            assert_ne!(surface.pixels(96, 28), up);
            assert_eq!(gdi::GetTextColor(dc), color);
            assert_eq!(gdi::GetBkMode(dc), mode);
            assert_eq!(gdi::GetCurrentObject(dc, 7), surface.image);
            assert_eq!(DestroyWindow(parent), TRUE);
            assert_eq!(gdi::GetObjectType(picture.image), 7);
            assert_eq!(gdi::SelectObject(picture.dc, picture.image), picture.old);
            assert_eq!(gdi::GetPixel(picture.dc, 1, 1), 0x607080);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn static_image_type_resize_and_borrowed_handle_validation() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let parent = create(null_mut(), "Static", "", 0, 0);
            let _owner = super::super::tests::WindowGuard(parent);
            let h = create(parent, "Static", "", SS_BITMAP, 21) as usize;
            let bitmap = gdi::CreateBitmap(12, 7, 1, 32, null());
            assert_ne!(bitmap, 0);
            let send = |msg, wp, lp| send_message(h, msg, wp, lp);
            assert_eq!(send(wm::STM_SETIMAGE, IMAGE_BITMAP as usize, bitmap as LPARAM), 0);
            assert_eq!(window::client_size(h), Some((12, 7)));
            assert_eq!(send(wm::STM_SETICON, 42, 0), 0);
            assert_eq!(send(wm::STM_GETICON, 0, 0), 0);
            assert_eq!(send(wm::STM_SETIMAGE, IMAGE_BITMAP as usize, 42), 0);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_HANDLE);
            assert_eq!(send(wm::STM_GETIMAGE, IMAGE_BITMAP as usize, 0) as usize, bitmap);
            assert_eq!(send(wm::STM_SETIMAGE, IMAGE_BITMAP as usize, 0) as usize, bitmap);
            assert_eq!(gdi::DeleteObject(bitmap), TRUE);
            let h = create(parent, "Static", "", SS_ENHMETAFILE, 22) as usize;
            assert_eq!(send_message(h, wm::STM_SETIMAGE, IMAGE_ENHMETAFILE as usize, 42), 0);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_NOT_SUPPORTED);
            assert_eq!(send_message(h, wm::STM_GETIMAGE, IMAGE_ENHMETAFILE as usize, 0), 0);
            assert_eq!(DestroyWindow(parent), TRUE);
        })
        .join()
        .unwrap();
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct Draw {
        kind: u32,
        id: u32,
        item: u32,
        action: u32,
        state: u32,
        reserved: u32,
        hwnd: usize,
        dc: usize,
        bounds: RECT,
        data: usize,
    }
    static EVENTS: Mutex<Vec<(WPARAM, Draw)>> = Mutex::new(Vec::new());
    static DESTROY_ON_COLOR: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn parent_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_CTLCOLORBTN | wm::CTLCOLORSTATIC => {
                if lp as usize == DESTROY_ON_COLOR.load(Ordering::SeqCst) {
                    DestroyWindow(lp as HWND);
                }
                gdi::SetTextColor(wp, 0x772200);
                misc::GetSysColorBrush(COLOR_FACE) as LRESULT
            }
            owner::DRAW => {
                let item = (lp as *const Draw).read_unaligned();
                send_message(item.hwnd, wm::GETFONT, 0, 0);
                gdi::SetPixel(item.dc, 4, 4, 0x654321);
                EVENTS.lock().unwrap_or_else(|e| e.into_inner()).push((wp, item));
                1
            }
            _ => static_wndproc(hwnd, msg, wp, lp),
        }
    }

    #[test]
    fn owner_draw_checks_state_reentry_invalid_dcs_and_control_teardown() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            EVENTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
            let parent = create(null_mut(), "Static", "", 0, 0);
            let _owner = super::super::tests::WindowGuard(parent);
            let proc = register_typed_host_wndproc(parent_proc);
            SetWindowLongPtrW(parent, GWLP_WNDPROC, proc as isize);
            let surface = Surface::new(100, 32);
            let dc = surface.dc;
            let color = gdi::GetTextColor(dc);
            let button = create(parent, "Button", "", BS_OWNERDRAW, 8) as usize;
            let label = create(parent, "Static", "", SS_OWNERDRAW | ws::DISABLED, 9) as usize;
            send_message(button, wm::BM_SETSTATE, 1, 0);
            send_message(button, paint::PRINTCLIENT, 1, 4);
            send_message(label, paint::PRINTCLIENT, 0, 4);
            assert!(EVENTS.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
            for (h, kind, id, state) in [
                (button, ODT_BUTTON, 8, paint::SELECTED),
                (label, ODT_STATIC, 9, paint::DISABLED),
            ] {
                send_message(h, paint::PRINTCLIENT, dc, 4);
                let seen = std::mem::take(&mut *EVENTS.lock().unwrap_or_else(|e| e.into_inner()));
                assert_eq!(
                    seen,
                    [(
                        id as usize,
                        Draw {
                            kind,
                            id,
                            item: 0,
                            action: 1,
                            state,
                            reserved: 0,
                            hwnd: h,
                            dc,
                            bounds: RECT::new(0, 0, 96, 28),
                            data: 0,
                        }
                    )]
                );
                assert_eq!(gdi::GetPixel(dc, 4, 4), 0x654321);
                assert_eq!(gdi::GetTextColor(dc), color);
            }
            DESTROY_ON_COLOR.store(label, Ordering::SeqCst);
            send_message(label, paint::PRINTCLIENT, dc, 4);
            DESTROY_ON_COLOR.store(0, Ordering::SeqCst);
            assert!(!window::exists(label));
            assert!(EVENTS.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
            assert_eq!(gdi::GetTextColor(dc), color);
            assert_eq!(DestroyWindow(parent), TRUE);
        })
        .join()
        .unwrap();
    }
}
