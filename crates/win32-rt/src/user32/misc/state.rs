//! DrawState and GrayString adapted from Wine 12.0-rc2
//! dlls/user32/uitools.c and dlls/user32/text.c. Copyright 1997 Dimitrie
//! O. Paun and Bertho A. Stultiens, 1993, 1994 Alexandre Julliard and
//! 2002 Bill Medland.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    caption::{ansi_units, checker},
    measure_u16_width, DrawTextW, FillRect, GetSysColorBrush,
};
use crate::kernel32::memory::read_guest_io_bytes;
use crate::misc::gdi32 as gdi;
use crate::types::{BOOL, FALSE};
use crate::user32::{cursor, guest, RECT};

const DST_COMPLEX: u32 = 0;
const DST_TEXT: u32 = 1;
const DST_PREFIXTEXT: u32 = 2;
const DST_ICON: u32 = 3;
const DST_BITMAP: u32 = 4;
const DSS_UNION: u32 = 0x10;
const DSS_DISABLED: u32 = 0x20;
const DSS_DEFAULT: u32 = 0x40;
const DSS_MONO: u32 = 0x80;
const DSS_HIDEPREFIX: u32 = 0x200;
const DSS_PREFIXONLY: u32 = 0x400;
const DSS_RIGHT: u32 = 0x8000;
const MAX_TEXT: usize = 1 << 20;

struct Text {
    units: Vec<u16>,
    // GrayStringA callbacks receive the number of ANSI bytes, independently
    // of the number of UTF-16 units needed for the local GDI renderer.
    count: i32,
}

impl Text {
    unsafe fn capture(lp: isize, count: i32, ansi: bool) -> Option<Self> {
        let source = lp as *const u8;
        if count == 0 {
            let (units, count) = if ansi {
                let bytes = guest::ansi_bytes(source, MAX_TEXT)?;
                (ansi_units(&bytes)?, bytes.len() as i32)
            } else {
                let units = guest::wide_units(source.cast(), MAX_TEXT)?;
                let count = units.len() as i32;
                (units, count)
            };
            return Some(Self { units, count });
        }
        if !(1..=MAX_TEXT as i32).contains(&count) {
            return None;
        }
        let bytes = count as usize * if ansi { 1 } else { 2 };
        if !guest::valid(source as usize, bytes, false) {
            return None;
        }
        let mut raw = vec![0u8; bytes];
        read_guest_io_bytes(source, &mut raw).ok()?;
        let units = if ansi {
            ansi_units(&raw)?
        } else {
            raw.chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect()
        };
        Some(Self { units, count })
    }

    unsafe fn size(&self, dc: usize) -> Option<(i32, i32)> {
        let mut size = gdi::SIZE { cx: 0, cy: 0 };
        if gdi::GetTextExtentPoint32W(dc, self.units.as_ptr(), self.units.len() as i32, &mut size)
            == FALSE
        {
            return None;
        }
        Some((size.cx, size.cy))
    }

    unsafe fn draw(&self, dc: usize, mut rect: RECT, flags: u32) -> bool {
        let prefix = flags & 15 == DST_PREFIXTEXT;
        let right = flags & DSS_RIGHT != 0;
        // DrawText handles escaped && and removes the accelerator marker.
        // The actual underline is a separate pass, also used for PREFIXONLY.
        let format = 0x100 | if right { 2 } else { 0 } | if prefix { 0 } else { 0x800 };
        if flags & DSS_PREFIXONLY == 0
            && DrawTextW(
                dc,
                self.units.as_ptr(),
                self.units.len() as i32,
                &mut rect,
                format,
            ) == 0
        {
            return false;
        }
        if !prefix || flags & DSS_HIDEPREFIX != 0 {
            return true;
        }
        let mut metrics = gdi::TEXTMETRICW::default();
        if gdi::GetTextMetricsW(dc, &mut metrics) == FALSE {
            return false;
        }
        let mut y = rect.top.saturating_add(
            metrics
                .tmAscent
                .saturating_add(1)
                .min(metrics.tmHeight.saturating_sub(1)),
        );
        let mut units = self.units.iter().copied().peekable();
        while units.peek().is_some() {
            let mut line = Vec::new();
            let mut mark = None;
            while let Some(unit) = units.next() {
                match unit {
                    0 => break,
                    10 => break,
                    13 => {
                        if units.peek() == Some(&10) {
                            units.next();
                        }
                        break;
                    }
                    38 if units.peek() == Some(&38) => {
                        units.next();
                        line.push(38);
                    }
                    38 => mark = Some(line.len()),
                    _ => line.push(unit),
                }
            }
            if let Some(i) = mark.filter(|i| *i < line.len()) {
                let x = if right {
                    let Some(width) = measure_u16_width(dc, &line) else {
                        return false;
                    };
                    rect.right.saturating_sub(width)
                } else {
                    rect.left
                };
                let end = if (0xd800..=0xdbff).contains(&line[i])
                    && line
                        .get(i + 1)
                        .is_some_and(|u| (0xdc00..=0xdfff).contains(u))
                {
                    i + 2
                } else {
                    i + 1
                };
                let Some(left) = (if i == 0 {
                    Some(0)
                } else {
                    measure_u16_width(dc, &line[..i])
                }) else {
                    return false;
                };
                let Some(width) = measure_u16_width(dc, &line[i..end]) else {
                    return false;
                };
                let x = x.saturating_add(left);
                let underline = RECT::new(x, y, x.saturating_add(width), y.saturating_add(1));
                let brush = gdi::CreateSolidBrush(gdi::GetTextColor(dc));
                if brush == 0 {
                    return false;
                }
                let ok = FillRect(dc, &underline, brush) != FALSE;
                gdi::DeleteObject(brush);
                if !ok {
                    return false;
                }
            }
            y = y.saturating_add(metrics.tmHeight);
        }
        true
    }
}

/// Hold no USER or GDI mutex across an arbitrary application callback.
unsafe fn with_saved_dc(dc: usize, draw: impl FnOnce() -> bool) -> bool {
    let saved = gdi::SaveDC(dc);
    if saved == 0 {
        return false;
    }
    let result = draw();
    gdi::RestoreDC(dc, saved) != FALSE && result
}

fn bounds(
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    natural: impl FnOnce() -> Option<(i32, i32)>,
) -> Option<RECT> {
    let (mut width, mut height) = (cx, cy);
    if width == 0 || height == 0 {
        let (w, h) = natural()?;
        if width == 0 {
            width = w;
        }
        if height == 0 {
            height = h;
        }
    }
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(RECT::new(
        x,
        y,
        x.checked_add(width)?,
        y.checked_add(height)?,
    ))
}

enum Image {
    Text(Text),
    Icon(usize),
    Bitmap(usize),
    Complex {
        callback: usize,
        lp: isize,
        wp: usize,
    },
}

impl Image {
    unsafe fn size(&self, dc: usize) -> Option<(i32, i32)> {
        match self {
            Self::Text(text) => text.size(dc),
            Self::Icon(icon) => {
                let (w, h) = cursor::icon_dimensions(*icon)?;
                Some((w.try_into().ok()?, h.try_into().ok()?))
            }
            Self::Bitmap(bitmap) => {
                let mut info = [0i32; 8];
                if gdi::GetObjectW(*bitmap, 32, info.as_mut_ptr().cast()) != 32 {
                    return None;
                }
                Some((info[1], info[2]))
            }
            Self::Complex { .. } => None,
        }
    }

    unsafe fn render(&self, dc: usize, rect: RECT, flags: u32) -> bool {
        let (x, y, w, h) = (rect.left, rect.top, rect.width(), rect.height());
        match self {
            Self::Text(text) => text.draw(dc, rect, flags),
            Self::Icon(icon) => gdi::DrawIconEx(dc, x, y, *icon, 0, 0, 0, 0, 3) != FALSE,
            Self::Bitmap(bitmap) => {
                let src = gdi::CreateCompatibleDC(dc);
                if src == 0 {
                    return false;
                }
                let ok = gdi::SelectObject(src, *bitmap) != 0
                    && gdi::BitBlt(dc, x, y, w, h, src, 0, 0, 0x00cc0020) != FALSE;
                gdi::DeleteDC(src);
                ok
            }
            Self::Complex { callback, lp, wp } => with_saved_dc(dc, || {
                gdi::OffsetViewportOrgEx(dc, x, y, std::ptr::null_mut()) != FALSE
                    && crate::call_guest8(
                        *callback, dc as u64, *lp as u64, *wp as u64, w as u64, h as u64, 0, 0, 0,
                    ) as BOOL
                        != FALSE
            }),
        }
    }
}

/// A real monochrome DDB, also observable by application callbacks through
/// GetCurrentObject and GetObject. Drop the DC before deleting its bitmap.
struct Mask {
    dc: usize,
    bitmap: usize,
    rect: RECT,
}

impl Drop for Mask {
    fn drop(&mut self) {
        unsafe {
            if self.dc != 0 {
                gdi::DeleteDC(self.dc);
            }
            if self.bitmap != 0 {
                gdi::DeleteObject(self.bitmap);
            }
        }
    }
}

impl Mask {
    unsafe fn new(target: usize, bounds: RECT, gray: bool) -> Option<Self> {
        let (cx, cy) = (bounds.width(), bounds.height());
        if i64::from(cx) * i64::from(cy) > 1 << 24 {
            return None;
        }
        let mask = Self {
            dc: gdi::CreateCompatibleDC(target),
            bitmap: gdi::CreateBitmap(cx, cy, 1, 1, std::ptr::null()),
            rect: RECT::new(0, 0, cx, cy),
        };
        let dc = mask.dc;
        if dc == 0
            || mask.bitmap == 0
            || gdi::SelectObject(dc, mask.bitmap) == 0
            || gdi::SelectObject(dc, gdi::GetCurrentObject(target, 6)) == 0
            || FillRect(
                dc,
                &mask.rect,
                gdi::GetStockObject(if gray { 4 } else { 0 }),
            ) == FALSE
        {
            return None;
        }
        gdi::SetTextColor(dc, if gray { 0xffffff } else { 0 });
        gdi::SetBkColor(dc, if gray { 0 } else { 0xffffff });
        Some(mask)
    }

    unsafe fn transfer(&self, target: usize, x: i32, y: i32, brush: usize, rop: u32) -> bool {
        if brush != 0 && (gdi::GetObjectType(brush) != 2 || gdi::SelectObject(target, brush) == 0) {
            return false;
        }
        gdi::BitBlt(
            target,
            x,
            y,
            self.rect.width(),
            self.rect.height(),
            self.dc,
            0,
            0,
            rop,
        ) != FALSE
    }

    unsafe fn emboss(&self, target: usize, bounds: RECT, brush: usize, flags: u32) -> bool {
        let disabled = flags & DSS_DISABLED != 0;
        let foreground = if disabled {
            GetSysColorBrush(16)
        } else if flags & DSS_MONO != 0 && brush != 0 {
            brush
        } else {
            gdi::GetStockObject(4)
        };
        if foreground == 0 || gdi::GetObjectType(foreground) != 2 {
            return false;
        }
        if flags & DSS_UNION != 0 && !checker(self.dc, self.rect, 0x00fa0089) {
            return false;
        }
        // B8 selects the brush for black mask pixels and preserves the
        // destination for white. The shadow is offset one pixel down/right.
        let (x, y) = (bounds.left, bounds.top);
        with_saved_dc(target, || {
            gdi::SetTextColor(target, 0);
            gdi::SetBkColor(target, 0xffffff);
            if flags & (DSS_DISABLED | DSS_DEFAULT) != 0 {
                let shadow = GetSysColorBrush(if disabled { 20 } else { 16 });
                if shadow == 0 || !self.transfer(target, x + 1, y + 1, shadow, 0x00b8074a) {
                    return false;
                }
            }
            self.transfer(target, x, y, foreground, 0x00b8074a)
        })
    }
}

unsafe fn state(
    dc: usize,
    brush: usize,
    callback: usize,
    lp: isize,
    wp: usize,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    flags: u32,
    ansi: bool,
) -> BOOL {
    if gdi::GetCurrentObject(dc, 7) == 0
        || flags & !0x86ff != 0
        || (flags & (DSS_PREFIXONLY | DSS_HIDEPREFIX) != 0 && flags & 15 != DST_PREFIXTEXT)
        || flags & (DSS_PREFIXONLY | DSS_HIDEPREFIX) == DSS_PREFIXONLY | DSS_HIDEPREFIX
    {
        return FALSE;
    }
    let image = match flags & 15 {
        DST_COMPLEX
            if callback > 0xffff && crate::audit_guest_callable(callback, "DrawState").is_ok() =>
        {
            Image::Complex { callback, lp, wp }
        }
        DST_TEXT | DST_PREFIXTEXT => {
            let Some(text) = Text::capture(lp, wp as i32, ansi) else {
                return FALSE;
            };
            Image::Text(text)
        }
        DST_ICON => Image::Icon(lp as usize),
        DST_BITMAP if gdi::GetObjectType(lp as usize) == 7 => Image::Bitmap(lp as usize),
        _ => return FALSE,
    };
    let Some(rect) = bounds(x, y, cx, cy, || image.size(dc)) else {
        return FALSE;
    };
    if flags & (DSS_UNION | DSS_DISABLED | DSS_DEFAULT | DSS_MONO | DSS_HIDEPREFIX | DSS_PREFIXONLY)
        == 0
    {
        return image.render(dc, rect, flags) as BOOL;
    }
    let Some(mask) = Mask::new(dc, rect, false) else {
        return FALSE;
    };
    (image.render(mask.dc, mask.rect, flags) && mask.emboss(dc, rect, brush, flags)) as BOOL
}

// Darwin packs adjacent 32-bit stack arguments. Consume the entire ninth
// Win64 slot, then narrow the signed height so flags stay at SP+8.
pub unsafe extern "win64" fn DrawStateA(
    dc: usize,
    brush: usize,
    callback: usize,
    lp: isize,
    wp: usize,
    x: i32,
    y: i32,
    cx: i32,
    cy: usize,
    flags: u32,
) -> BOOL {
    state(
        dc, brush, callback, lp, wp, x, y, cx, cy as i32, flags, true,
    )
}

pub unsafe extern "win64" fn DrawStateW(
    dc: usize,
    brush: usize,
    callback: usize,
    lp: isize,
    wp: usize,
    x: i32,
    y: i32,
    cx: i32,
    cy: usize,
    flags: u32,
) -> BOOL {
    state(
        dc, brush, callback, lp, wp, x, y, cx, cy as i32, flags, false,
    )
}

unsafe fn gray(
    dc: usize,
    brush: usize,
    callback: usize,
    lp: isize,
    mut count: i32,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    ansi: bool,
) -> BOOL {
    if gdi::GetCurrentObject(dc, 7) == 0
        || count < -1
        || (callback != 0
            && (callback <= 0xffff || crate::audit_guest_callable(callback, "GrayString").is_err()))
        || (count == -1 && (callback == 0 || cx == 0 || cy == 0))
        || (brush != 0 && gdi::GetObjectType(brush) != 2)
    {
        return FALSE;
    }
    // A callback with explicit count and dimensions may carry opaque data
    // in LPARAM. Do not inspect it as a string in that case.
    let text = if callback == 0 || count == 0 || cx == 0 || cy == 0 {
        let Some(text) = Text::capture(lp, count, ansi) else {
            return FALSE;
        };
        count = text.count;
        Some(text)
    } else {
        None
    };
    let Some(rect) = bounds(x, y, cx, cy, || text.as_ref()?.size(dc)) else {
        return FALSE;
    };
    let Some(mask) = Mask::new(dc, rect, true) else {
        return FALSE;
    };
    let mut result = FALSE;
    if !with_saved_dc(mask.dc, || {
        if callback != 0 {
            result = crate::call_guest8(
                callback,
                mask.dc as u64,
                lp as u64,
                count as u32 as u64,
                0,
                0,
                0,
                0,
                0,
            ) as BOOL;
            true
        } else if let Some(text) = text {
            result = gdi::TextOutW(mask.dc, 0, 0, text.units.as_ptr(), text.units.len() as i32);
            result != FALSE
        } else {
            false
        }
    }) {
        return FALSE;
    }
    if (result != FALSE || count != -1) && !checker(mask.dc, mask.rect, 0x000a0329) {
        return FALSE;
    }
    // E2 preserves the destination for black and paints the brush for white.
    if with_saved_dc(dc, || {
        gdi::SetTextColor(dc, 0);
        gdi::SetBkColor(dc, 0xffffff);
        mask.transfer(dc, x, y, brush, 0x00e20746)
    }) {
        result
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn GrayStringA(
    dc: usize,
    brush: usize,
    callback: usize,
    lp: isize,
    count: i32,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
) -> BOOL {
    gray(dc, brush, callback, lp, count, x, y, cx, cy, true)
}

pub unsafe extern "win64" fn GrayStringW(
    dc: usize,
    brush: usize,
    callback: usize,
    lp: isize,
    count: i32,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
) -> BOOL {
    gray(dc, brush, callback, lp, count, x, y, cx, cy, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TRUE;
    use crate::user32::misc::GetSysColor;

    const COOKIE: u64 = 0x20ab_cdef_9876_aa55;
    const DATA: u64 = 0xdeaf_4137_3124_9675;

    unsafe extern "win64" fn stamp(
        dc: u64,
        lp: u64,
        wp: u64,
        w: u64,
        h: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        if lp != COOKIE || wp != DATA || w != 4 || h != 3 {
            return 0;
        }
        let dc = dc as usize;
        gdi::SetTextColor(dc, 0xff);
        gdi::PatBlt(dc, 0, 0, w as i32, h as i32, 0x00000042) as u64
    }

    unsafe extern "win64" fn gray_stamp(
        dc: u64,
        lp: u64,
        count: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let dc = dc as usize;
        let mut bitmap = [0u8; 32];
        if lp != COOKIE
            || gdi::GetObjectW(gdi::GetCurrentObject(dc, 7), 32, bitmap.as_mut_ptr()) != 32
            || bitmap[18..20] != [1, 0]
        {
            return 0;
        }
        let ok = gdi::PatBlt(dc, 0, 0, 4, 4, 0x00ff0062);
        (ok != FALSE && count == 9) as u64
    }

    unsafe fn surface() -> (usize, usize) {
        let dc = gdi::CreateCompatibleDC(0);
        let bm = gdi::CreateCompatibleBitmap(dc, 96, 32);
        assert_ne!(gdi::SelectObject(dc, bm), 0);
        assert_eq!(gdi::PatBlt(dc, 0, 0, 96, 32, 0x00ff0062), TRUE);
        (dc, bm)
    }

    #[test]
    fn gray_string_counts_source_bytes_and_keeps_unpaired_wide_units() {
        unsafe extern "win64" fn length(
            _: u64,
            lp: u64,
            count: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            (count == 4 && (lp as *const u8).read() == b'X') as u64
        }

        unsafe {
            // The trailing invalid UTF-8 byte needs a replacement character
            // under the default guest ACP. Re-encoding would change the count.
            let bytes = [0x7e, b'X', 0xc3, 0xa9, 0xff, 0, 0x7e];
            let p = bytes.as_ptr().add(1) as isize;
            let detected = Text::capture(p, 0, true).unwrap();
            assert_eq!(detected.count, 4);
            assert_eq!(detected.units, Text::capture(p, 4, true).unwrap().units);
            let dc = gdi::CreateCompatibleDC(0);
            let bitmap = gdi::CreateCompatibleBitmap(dc, 8, 8);
            assert_ne!(gdi::SelectObject(dc, bitmap), 0);
            assert_eq!(
                GrayStringA(dc, 0, length as *const () as usize, p, 0, 0, 0, 4, 4),
                TRUE
            );
            assert_eq!(gdi::DeleteDC(dc), TRUE);
            assert_eq!(gdi::DeleteObject(bitmap), TRUE);
            let raw = [0x7eu8, 0x00, 0xd8, 0x41, 0, 0, 0, 0x7e];
            let p = raw.as_ptr().add(1) as isize;
            let wide = Text::capture(p, 0, false).unwrap();
            assert_eq!(wide.count, 2);
            assert_eq!(wide.units, [0xd800, 0x41]);
            assert_eq!(Text::capture(p, 1, false).unwrap().units, [0xd800]);
            assert!(Text::capture(1, 0, false).is_none());
        }
    }

    #[test]
    fn state_callbacks_receive_slots_and_render_masks_without_mutating_target_dc() {
        type Painter = unsafe extern "win64" fn(
            usize,
            usize,
            usize,
            isize,
            usize,
            i32,
            i32,
            i32,
            usize,
            u32,
        ) -> BOOL;
        type Gray =
            unsafe extern "win64" fn(usize, usize, usize, isize, i32, i32, i32, i32, i32) -> BOOL;
        for (name, ptr) in [
            ("DrawStateA", DrawStateA as Painter as *const ()),
            ("DrawStateW", DrawStateW as Painter as *const ()),
            ("GrayStringA", GrayStringA as Gray as *const ()),
            ("GrayStringW", GrayStringW as Gray as *const ()),
        ] {
            assert_eq!(crate::lookup("user32.dll", name), Some(ptr));
        }
        unsafe {
            let (dc, bitmap) = surface();
            let brush = gdi::CreateSolidBrush(0x123456);
            gdi::SetTextColor(dc, 0x355465);
            gdi::SetBkColor(dc, 0x112233);
            let snapshot = || {
                let mut org = gdi::POINT { x: 0, y: 0 };
                assert_eq!(gdi::GetViewportOrgEx(dc, &mut org), TRUE);
                (
                    org.x,
                    org.y,
                    gdi::GetTextColor(dc),
                    gdi::GetBkColor(dc),
                    gdi::GetCurrentObject(dc, 2),
                )
            };
            let before = snapshot();
            let cb = stamp as *const () as usize;
            let draw = |x, y, flags| {
                DrawStateW(
                    dc,
                    brush,
                    cb,
                    COOKIE as isize,
                    DATA as usize,
                    x,
                    y,
                    4,
                    0xffff_ffff_0000_0003,
                    flags,
                )
            };
            assert_eq!(draw(2, 3, DST_COMPLEX), TRUE);
            assert_eq!(gdi::GetPixel(dc, 2, 3), 0);
            assert_eq!(gdi::GetPixel(dc, 5, 5), 0);
            assert_eq!(gdi::GetPixel(dc, 1, 3), 0xffffff);
            assert_eq!(draw(7, 4, DSS_MONO), TRUE);
            assert_eq!(gdi::GetPixel(dc, 8, 5), 0x123456);
            assert_eq!(draw(12, 4, DSS_DISABLED), TRUE);
            assert_eq!(gdi::GetPixel(dc, 13, 4), GetSysColor(16));
            assert_eq!(gdi::GetPixel(dc, 16, 7), GetSysColor(20));
            assert_eq!(draw(20, 4, DSS_MONO | DSS_UNION), TRUE);
            let colors = [gdi::GetPixel(dc, 20, 4), gdi::GetPixel(dc, 21, 4)];
            assert!(colors.contains(&0x123456) && colors.contains(&0xffffff));
            assert_eq!(draw(i32::MAX, 0, 0), FALSE);
            assert_eq!(DrawStateW(dc, 0, cb, 0, 0, 1, 2, 0, 3, DST_COMPLEX), FALSE);
            assert_eq!(DrawStateW(dc, 0, 0, 0, 0, 1, 2, 4, 3, DST_COMPLEX), FALSE);
            let gray = gray_stamp as *const () as usize;
            assert_eq!(
                GrayStringA(dc, brush, gray, COOKIE as isize, 9, 1, 10, 4, 4),
                TRUE
            );
            let mut count = 0;
            for y in 10..14 {
                for x in 1..5 {
                    if gdi::GetPixel(dc, x, y) == 0x123456 {
                        count += 1;
                    }
                }
            }
            assert_eq!(count, 8);
            assert_eq!(
                GrayStringW(dc, brush, gray, COOKIE as isize, -1, 8, 10, 4, 4),
                FALSE
            );
            assert!((10..14).all(|y| (8..12).all(|x| gdi::GetPixel(dc, x, y) == 0x123456)));
            assert_eq!(snapshot(), before);
            assert_eq!(gdi::DeleteObject(brush), TRUE);
            assert_eq!(gdi::DeleteDC(dc), TRUE);
            assert_eq!(gdi::DeleteObject(bitmap), TRUE);
        }
    }

    #[test]
    fn state_bitmap_text_and_prefix_only_check_real_raster_and_invalid_sources() {
        unsafe {
            let (dc, bitmap) = surface();
            let source = gdi::CreateBitmap(1, 1, 1, 32, [0x33, 0x22, 0x11, 0xff].as_ptr());
            assert_eq!(
                DrawStateA(dc, 0, 0, source as isize, 0, 2, 3, 0, 0, DST_BITMAP),
                TRUE
            );
            assert_eq!(gdi::GetPixel(dc, 2, 3), 0x332211);
            assert_eq!(
                DrawStateA(dc, 0, 0, bitmap as isize, 0, 1, 1, 1, 1, DST_BITMAP),
                FALSE
            );
            assert_eq!(gdi::DeleteObject(source), TRUE);
            assert_eq!(DrawStateW(dc, 0, 0, 1, 0, 0, 0, 0, 0, DST_TEXT), FALSE);
            assert_eq!(GrayStringW(dc, 0, 0, 1, 1, 0, 0, 0, 0), FALSE);
            let bytes = [0xacu8, b'H', 0, b'i', 0, 0, 0, 0xac];
            let text = bytes.as_ptr().add(1) as isize;
            assert_eq!(DrawStateW(dc, 0, 0, text, 2, 10, 1, 0, 0, DST_TEXT), TRUE);
            assert!((1..25).any(|y| (10..30).any(|x| gdi::GetPixel(dc, x, y) != 0xffffff)));
            let prefix = b"&W\0".as_ptr() as isize;
            assert_eq!(
                DrawStateA(
                    dc,
                    0,
                    0,
                    prefix,
                    0,
                    34,
                    1,
                    20,
                    26,
                    DST_PREFIXTEXT | DSS_PREFIXONLY
                ),
                TRUE
            );
            let rows = (1..27)
                .filter(|&y| (34..54).any(|x| gdi::GetPixel(dc, x, y) == 0))
                .count();
            assert_eq!(rows, 1);
            let black = gdi::GetStockObject(4);
            assert_eq!(GrayStringW(dc, black, 0, text, 0, 58, 1, 0, 0), TRUE);
            assert!((1..25).any(|y| (58..86).any(|x| gdi::GetPixel(dc, x, y) == 0)));
            assert_eq!(gdi::DeleteDC(dc), TRUE);
            assert_eq!(gdi::DeleteObject(bitmap), TRUE);
        }
    }
}
