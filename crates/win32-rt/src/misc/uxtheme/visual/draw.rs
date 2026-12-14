//! Visual style background geometry and GDI painting. Adapted from
//! Wine 12.0-rc2 dlls/uxtheme/draw.c and include/uxtheme.h, Copyright
//! 2003 Kevin Koltzau and 2021 Zhiyi Zhang for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

mod fill;
mod image;
mod text;
pub(super) use image::BitmapCache;
pub use image::GetThemeBitmap;
use image::Image;
pub use text::*;

const BT_IMAGEFILE: i32 = 0;
const BT_BORDERFILL: i32 = 1;
const BT_NONE: i32 = 2;
const DTBG_CLIPRECT: u32 = 1;
const DTBG_DRAWSOLID: u32 = 2;
const DTBG_OMITBORDER: u32 = 4;
const DTBG_OMITCONTENT: u32 = 8;
const DTBG_COMPUTINGREGION: u32 = 0x10;
const DTBG_MIRRORDC: u32 = 0x20;
const DTBG_NOMIRROR: u32 = 0x40;
const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as HRESULT;

#[repr(C)]
#[derive(Clone, Copy)]
struct DrawOptions {
    size: u32,
    flags: u32,
    clip: RECT,
}
const _: () = assert!(std::mem::size_of::<DrawOptions>() == 24);

#[derive(Clone, Copy)]
struct Part<'a> {
    class: &'a Class,
    id: i32,
    state: i32,
}

impl Part<'_> {
    fn number(self, id: i32) -> Option<i32> {
        self.class.number(self.id, self.state, id)
    }

    fn value(self, id: i32, default: i32) -> Result<i32, HRESULT> {
        if self.class.lookup(self.id, self.state, id).is_none() {
            return Ok(default);
        }
        self.number(id).ok_or(E_PROP_ID_UNSUPPORTED)
    }

    fn margins(self, id: i32) -> Option<[i32; 4]> {
        self.class.margins(self.id, self.state, id)
    }

    fn background(self) -> Result<i32, HRESULT> {
        self.value(4001, BT_BORDERFILL)
    }

    fn border(self) -> Result<i32, HRESULT> {
        let size = self.value(2403, 1)?;
        if size < 0 {
            return Err(E_PROP_ID_UNSUPPORTED);
        }
        Ok(size)
    }

    fn content(self) -> Result<[i32; 4], HRESULT> {
        if let Some(margins) = self.margins(3602) {
            return Ok(margins);
        }
        match self.background()? {
            BT_BORDERFILL => Ok([self.border()?; 4]),
            BT_IMAGEFILE => Ok(self.margins(3601).unwrap_or_default()),
            _ => Ok([0; 4]),
        }
    }

    fn interior(self, rect: RECT) -> Result<Option<RECT>, HRESULT> {
        let [width, height] = rect_size(rect)?;
        let size = self.border()?;
        if i64::from(size) * 2 >= i64::from(width.min(height)) {
            return Ok(None);
        }
        adjusted(rect, [size; 4], false).map(Some)
    }

    unsafe fn visible_region(self, rect: RECT) -> Result<Object, HRESULT> {
        let outer = self.shape(rect)?;
        if self.value(2203, 0)? != 0 {
            if let Some(inner) = self.interior(rect)? {
                let center = self.shape(inner)?;
                if gdi::CombineRgn(outer.0, outer.0, center.0, 4) == 0 {
                    return Err(E_FAIL);
                }
            }
        }
        Ok(outer)
    }

    unsafe fn shape(self, rect: RECT) -> Result<Object, HRESULT> {
        let RECT {
            left,
            top,
            right,
            bottom,
        } = rect;
        let shape = match self.value(4002, 0)? {
            0 => gdi::CreateRectRgn(left, top, right, bottom),
            1 => gdi::CreateRoundRectRgn(
                left,
                top,
                right,
                bottom,
                self.value(2404, 0)?,
                self.value(2405, 0)?,
            ),
            2 => gdi::CreateEllipticRgn(left, top, right, bottom),
            _ => return Err(E_PROP_ID_UNSUPPORTED),
        };
        Object::new(shape)
    }
}

struct Object(usize);

impl Object {
    fn new(handle: usize) -> Result<Self, HRESULT> {
        if handle == 0 {
            Err(E_FAIL)
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        unsafe {
            gdi::DeleteObject(self.0);
        }
    }
}

fn rect_size(rect: RECT) -> Result<[i32; 2], HRESULT> {
    let w = rect.right.checked_sub(rect.left).ok_or(E_INVALIDARG)?;
    let h = rect.bottom.checked_sub(rect.top).ok_or(E_INVALIDARG)?;
    if w < 0 || h < 0 {
        return Err(E_INVALIDARG);
    }
    Ok([w, h])
}

fn adjusted(rect: RECT, [l, r, t, b]: [i32; 4], expand: bool) -> Result<RECT, HRESULT> {
    let offset = |a: i32, b: i32, subtract: bool| {
        if subtract {
            a.checked_sub(b)
        } else {
            a.checked_add(b)
        }
        .ok_or(E_INVALIDARG)
    };
    Ok(RECT::new(
        offset(rect.left, l, expand)?,
        offset(rect.top, t, expand)?,
        offset(rect.right, r, !expand)?,
        offset(rect.bottom, b, !expand)?,
    ))
}

unsafe fn adjust_bounds(
    theme: usize,
    id: i32,
    state: i32,
    rect: *const RECT,
    out: *mut RECT,
    expand: bool,
) -> HRESULT {
    if let Some(hr) = super::super::retail::adjust_bounds(theme, id, state, rect, out, expand) {
        return hr;
    }
    let Ok(c) = class(theme) else { return E_HANDLE };
    let Ok(rect) = buffered::input(rect) else {
        return E_POINTER;
    };
    let part = Part {
        class: &c,
        id,
        state,
    };
    output(
        out,
        part.content()
            .and_then(|margins| adjusted(rect, margins, expand)),
    )
}

pub unsafe extern "win64" fn GetThemeBackgroundContentRect(
    theme: usize,
    _dc: usize,
    id: i32,
    state: i32,
    bounds: *const RECT,
    content: *mut RECT,
) -> HRESULT {
    adjust_bounds(theme, id, state, bounds, content, false)
}

pub unsafe extern "win64" fn GetThemeBackgroundExtent(
    theme: usize,
    _dc: usize,
    id: i32,
    state: i32,
    content: *const RECT,
    extent: *mut RECT,
) -> HRESULT {
    adjust_bounds(theme, id, state, content, extent, true)
}

pub unsafe extern "win64" fn GetThemePartSize(
    theme: usize,
    _dc: usize,
    id: i32,
    state: i32,
    rect: *const RECT,
    size: i32,
    out: *mut [i32; 2],
) -> HRESULT {
    if let Some(hr) = super::super::retail::part_size(theme, id, state, size, out) {
        return hr;
    }
    let Ok(c) = class(theme) else { return E_HANDLE };
    if !(0..=2).contains(&size) {
        return E_INVALIDARG;
    }
    let bounds = if rect.is_null() {
        None
    } else {
        let Ok(rect) = buffered::input(rect) else {
            return E_POINTER;
        };
        Some(rect)
    };
    let part = Part {
        class: &c,
        id,
        state,
    };
    output(
        out,
        part.background().and_then(|kind| match kind {
            BT_NONE => Ok([1, 1]),
            BT_IMAGEFILE => Image::load(part, bounds, false)?.size(part, bounds, size),
            BT_BORDERFILL => {
                let border = part
                    .number(2403)
                    .filter(|&v| v >= 0)
                    .ok_or(E_PROP_ID_UNSUPPORTED)?;
                let side = border
                    .checked_mul(2)
                    .and_then(|n| n.checked_add((size != 0) as i32))
                    .ok_or(E_INVALIDARG)?;
                Ok([side; 2])
            }
            _ => Err(E_PROP_ID_UNSUPPORTED),
        }),
    )
}

pub unsafe extern "win64" fn IsThemeBackgroundPartiallyTransparent(
    theme: usize,
    id: i32,
    state: i32,
) -> BOOL {
    if let Some(value) = super::super::retail::is_partially_transparent(theme, id, state) {
        return value;
    }
    let Ok(c) = class(theme) else { return FALSE };
    let part = Part {
        class: &c,
        id,
        state,
    };
    if part.background() != Ok(BT_IMAGEFILE) {
        return FALSE;
    }
    Image::load(part, None, false).is_ok_and(|image| image.transparent()) as BOOL
}

pub unsafe extern "win64" fn GetThemeBackgroundRegion(
    theme: usize,
    _dc: usize,
    id: i32,
    state: i32,
    rect: *const RECT,
    out: *mut usize,
) -> HRESULT {
    let Ok(c) = class(theme) else { return E_HANDLE };
    let Ok(rect) = buffered::input(rect) else {
        return E_POINTER;
    };
    if out.is_null() {
        return E_POINTER;
    }
    let part = Part {
        class: &c,
        id,
        state,
    };
    let region = match part.background().and_then(|kind| match kind {
        BT_NONE => Err(E_UNEXPECTED),
        BT_BORDERFILL => part.visible_region(rect),
        BT_IMAGEFILE => Image::load(part, Some(rect), false)?.region(part, rect),
        _ => Err(E_PROP_ID_UNSUPPORTED),
    }) {
        Ok(region) => region,
        Err(hr) => return hr,
    };
    if !buffered::output(out, region.0) {
        return E_POINTER;
    }
    std::mem::forget(region); // the caller owns this HRGN
    S_OK
}

unsafe fn fill_region(dc: usize, region: &Object, color: i32) -> Result<(), HRESULT> {
    let brush = Object::new(gdi::CreateSolidBrush(color as u32))?;
    if gdi::FillRgn(dc, region.0, brush.0) == FALSE {
        Err(E_FAIL)
    } else {
        Ok(())
    }
}

unsafe fn gradient(
    dc: usize,
    rect: RECT,
    start: i32,
    end: i32,
    vertical: bool,
) -> Result<(), HRESULT> {
    #[repr(C)]
    struct Vertex {
        x: i32,
        y: i32,
        color: [u16; 4],
    }
    let vertex = |x, y, color: i32| {
        let [r, g, b, _] = color.to_le_bytes();
        Vertex {
            x,
            y,
            color: [r, g, b, 255].map(|c| u16::from(c) << 8),
        }
    };
    let vertices = [
        vertex(rect.left, rect.top, start),
        vertex(rect.right, rect.bottom, end),
    ];
    let mesh = [0u32, 1];
    if gdi::GdiGradientFill(
        dc,
        vertices.as_ptr().cast(),
        2,
        mesh.as_ptr(),
        1,
        vertical as u32,
    ) == FALSE
    {
        return Err(E_FAIL);
    }
    Ok(())
}

unsafe fn draw_border(part: Part<'_>, dc: usize, rect: RECT, flags: u32) -> Result<(), HRESULT> {
    let border = part.border()?;
    let inner = part.interior(rect)?;
    let fill = match inner {
        Some(inner) if flags & DTBG_OMITCONTENT == 0 && part.value(2203, 0)? == 0 => {
            Some(fill::Fill::new(part, inner, flags)?)
        }
        _ => None,
    };
    let shape = inner.map(|r| part.shape(r)).transpose()?;
    if border > 0 && flags & DTBG_OMITBORDER == 0 {
        let frame = part.shape(rect)?;
        if let Some(center) = &shape {
            if gdi::CombineRgn(frame.0, frame.0, center.0, 4) == 0 {
                return Err(E_FAIL);
            }
        }
        fill_region(dc, &frame, part.value(3801, 0)?)?;
    }
    if let (Some(fill), Some(inner), Some(shape)) = (fill, inner, shape) {
        fill.paint(dc, inner, &shape, flags)?;
    }
    Ok(())
}

/// A font glyph is an index into the selected face. Passing it through
/// DrawTextW would reinterpret the index as a Unicode character.
struct FontGlyph {
    font: Object,
    index: u16,
    color: u32,
    align: [i32; 2],
}

impl FontGlyph {
    unsafe fn new(part: Part<'_>, dc: usize, rect: RECT) -> Result<Self, HRESULT> {
        let index = u16::try_from(part.value(2418, -1)?).map_err(|_| E_PROP_ID_UNSUPPORTED)?;
        let mode = part.value(4014, 0)?;
        let mut data = part
            .class
            .font(part.id, part.state, 2601, if mode == 2 { 0 } else { dc })
            .ok_or(E_PROP_ID_UNSUPPORTED)?;
        if mode == 1 {
            let height = rect_size(rect)?[1];
            data[..4].copy_from_slice(&(-height).to_le_bytes());
        }
        Ok(Self {
            font: Object::new(gdi::CreateFontIndirectW(data.as_ptr()))?,
            index,
            color: part.value(3819, 0)? as u32,
            align: [part.value(4005, 1)?, part.value(4007, 1)?],
        })
    }

    unsafe fn paint(&self, dc: usize, rect: RECT) -> Result<(), HRESULT> {
        let [w, h] = rect_size(rect)?;
        let saved = gdi::SaveDC(dc);
        if saved == 0 {
            return Err(E_HANDLE);
        }
        let result = (|| {
            let mut extent = gdi::SIZE { cx: 0, cy: 0 };
            if gdi::SelectObject(dc, self.font.0) == 0
                || gdi::GetTextExtentPointI(dc, &self.index, 1, &mut extent) == FALSE
            {
                return Err(E_FAIL);
            }
            let origin = |at: i32, span: i32, size: i32, align| {
                let offset = match align {
                    0 => 0,
                    1 => i64::from(span / 2) - i64::from(size / 2),
                    _ => i64::from(span) - i64::from(size),
                };
                i32::try_from(i64::from(at) + offset).map_err(|_| E_INVALIDARG)
            };
            let x = origin(rect.left, w, extent.cx, self.align[0])?;
            let y = origin(rect.top, h, extent.cy, self.align[1])?;
            let clip = gdi::GdiRect {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            };
            gdi::SetTextAlign(dc, 0);
            gdi::SetBkMode(dc, 1);
            gdi::SetTextColor(dc, self.color);
            // ETO_GLYPH_INDEX | ETO_CLIPPED
            if gdi::ExtTextOutW(dc, x, y, 0x14, &clip, &self.index, 1, std::ptr::null()) == FALSE {
                return Err(E_FAIL);
            }
            Ok(())
        })();
        if gdi::RestoreDC(dc, saved) == FALSE {
            return Err(E_FAIL);
        }
        result
    }
}

unsafe fn draw(part: Part<'_>, dc: usize, rect: RECT, flags: u32) -> Result<(), HRESULT> {
    let kind = part.background()?;
    let glyph = if flags & DTBG_OMITCONTENT == 0 {
        part.value(4012, 0)?
    } else {
        0
    };
    let glyph_only = part.value(2207, 0)? != 0 || kind == BT_NONE;
    if (glyph_only && glyph == 0) || rect_size(rect)?.contains(&0) {
        return Ok(());
    }
    if gdi::GetCurrentObject(dc, 7) == 0 {
        return Err(E_HANDLE);
    }
    let image = (glyph == 1)
        .then(|| Image::load(part, Some(rect), true))
        .transpose()?;
    let font = (glyph == 2)
        .then(|| FontGlyph::new(part, dc, rect))
        .transpose()?;
    let target = if glyph_only {
        rect
    } else {
        match kind {
            BT_BORDERFILL => {
                draw_border(part, dc, rect, flags)?;
                rect
            }
            BT_IMAGEFILE => {
                Image::load(part, Some(rect), false)?.paint(part, dc, rect, flags, false)?
            }
            _ => return Err(E_PROP_ID_UNSUPPORTED),
        }
    };
    if let Some(image) = image {
        image.paint(part, dc, target, flags, true)?;
    }
    if let Some(font) = font {
        font.paint(dc, target)?;
    }
    Ok(())
}

unsafe fn background(
    c: &Class,
    dc: usize,
    id: i32,
    state: i32,
    rect: *const RECT,
    flags: u32,
    clip: Option<RECT>,
) -> HRESULT {
    let Ok(rect) = buffered::input(rect) else {
        return E_POINTER;
    };
    let part = Part {
        class: c,
        id,
        state,
    };
    let Some(r) = clip else {
        return draw(part, dc, rect, flags).err().unwrap_or(S_OK);
    };
    let saved = gdi::SaveDC(dc);
    if saved == 0 {
        return E_HANDLE;
    }
    let result = if gdi::IntersectClipRect(dc, r.left, r.top, r.right, r.bottom) == 0 {
        E_FAIL
    } else {
        draw(part, dc, rect, flags).err().unwrap_or(S_OK)
    };
    if gdi::RestoreDC(dc, saved) == FALSE {
        E_FAIL
    } else {
        result
    }
}

pub unsafe extern "win64" fn DrawThemeBackgroundEx(
    theme: usize,
    dc: usize,
    id: i32,
    state: i32,
    rect: *const RECT,
    options: *const u8,
) -> HRESULT {
    if let Some(hr) = super::super::retail::draw_background_ex(theme, dc, id, state, rect, options) {
        return hr;
    }
    let Ok(c) = class(theme) else { return E_HANDLE };
    let (flags, clip) = if options.is_null() {
        (0, None)
    } else {
        let Ok(size) = buffered::input(options.cast::<u32>()) else {
            return E_POINTER;
        };
        if size != std::mem::size_of::<DrawOptions>() as u32 {
            return E_INVALIDARG;
        }
        let Ok(opts) = buffered::input(options.cast::<DrawOptions>()) else {
            return E_POINTER;
        };
        if opts.flags & !0x7f != 0 {
            return E_INVALIDARG;
        }
        if opts.flags & DTBG_COMPUTINGREGION != 0 {
            log::warn!(
                "uxtheme!DrawThemeBackgroundEx does not support deprecated DTBG_COMPUTINGREGION"
            );
            return E_NOTIMPL;
        }
        (
            opts.flags,
            (opts.flags & DTBG_CLIPRECT != 0).then_some(opts.clip),
        )
    };
    background(&c, dc, id, state, rect, flags, clip)
}

pub unsafe extern "win64" fn DrawThemeBackground(
    theme: usize,
    dc: usize,
    id: i32,
    state: i32,
    rect: *const u8,
    clip: *const u8,
) -> HRESULT {
    if let Some(hr) = super::super::retail::draw_background(theme, dc, id, state, rect.cast(), clip.cast()) {
        return hr;
    }
    let Ok(c) = class(theme) else { return E_HANDLE };
    let clip = if clip.is_null() {
        None
    } else {
        let Ok(rect) = buffered::input(clip.cast::<RECT>()) else {
            return E_POINTER;
        };
        Some(rect)
    };
    background(&c, dc, id, state, rect.cast(), 0, clip)
}

pub unsafe extern "win64" fn DrawThemeEdge(
    theme: usize,
    dc: usize,
    id: i32,
    state: i32,
    rect: *const RECT,
    edge: u32,
    flags: u32,
    content: *mut RECT,
) -> HRESULT {
    let Ok(c) = class(theme) else { return E_HANDLE };
    let Ok(rect) = buffered::input(rect) else {
        return E_POINTER;
    };
    let adjust = flags & 0x2000 != 0 && !content.is_null();
    if adjust && !guest_io_accessible(content as usize, std::mem::size_of::<RECT>(), true) {
        return E_POINTER;
    }
    // TMT_EDGELIGHTCOLOR through TMT_EDGEFILLCOLOR. Unspecified colors
    // individually fall back to the current USER32 palette.
    let colors = std::array::from_fn(|i| c.number(id, state, 3804 + i as i32).map(|v| v as u32));
    let Some((ok, inner)) = crate::user32::misc::draw_edge(dc, rect, edge, flags, colors) else {
        return E_FAIL;
    };
    if adjust && !buffered::output(content, inner) {
        return E_POINTER;
    }
    if ok != FALSE {
        S_OK
    } else {
        E_FAIL
    }
}

// The hit test options and return codes follow the Microsoft Learn pages
// "Hit Test Options" and "Hit Test Return Values" for HitTestThemeBackground.
unsafe fn hit_test(
    part: Part<'_>,
    options: u32,
    rect: RECT,
    region: usize,
    point: crate::user32::POINT,
) -> Result<u16, HRESULT> {
    const FIXED: u32 = 2;
    const CAPTION: u32 = 4;
    const RESIZING: u32 = 0xf0;
    const TEMPLATE: u32 = 0x100;
    const SYSTEM: u32 = 0x200;
    if options & !(FIXED | CAPTION | RESIZING | TEMPLATE | SYSTEM) != 0 {
        return Err(E_INVALIDARG);
    }
    if options & TEMPLATE != 0 {
        // A resizing template can define arbitrary zones and takes
        // precedence over HTTB_SYSTEMSIZINGMARGINS.
        log::warn!("uxtheme!HitTestThemeBackground does not support HTTB_SIZINGTEMPLATE");
        return Err(E_NOTIMPL);
    }
    let (x, y) = (point.x, point.y);
    if region != 0 && gdi::GetObjectType(region) != 8 {
        return Err(E_HANDLE);
    }
    if !rect.contains(x, y) {
        return Ok(0);
    }
    let inside = if region != 0 {
        gdi::PtInRegion(region, x, y) != FALSE
    } else {
        match part.background()? {
            BT_NONE => false,
            BT_IMAGEFILE => Image::load(part, Some(rect), false)?.hit(part, rect, x, y)?,
            BT_BORDERFILL => {
                let shape = part.visible_region(rect)?;
                gdi::PtInRegion(shape.0, x, y) != FALSE
            }
            _ => return Err(E_PROP_ID_UNSUPPORTED),
        }
    };
    if !inside {
        return Ok(0); // HTNOWHERE
    }

    let margins = if options & SYSTEM != 0 {
        use crate::user32::misc::GetSystemMetricsForDpi;
        let horizontal = GetSystemMetricsForDpi(32, part.class.dpi);
        let vertical = GetSystemMetricsForDpi(33, part.class.dpi);
        [horizontal, horizontal, vertical, vertical]
    } else {
        part.content()?
    };
    let inner = adjusted(rect, margins, false)?;
    let horiz = if x < inner.left {
        0x10
    } else if x >= inner.right {
        0x40
    } else {
        0
    };
    let vert = if y < inner.top {
        0x20
    } else if y >= inner.bottom {
        0x80
    } else {
        0
    };
    if options & CAPTION != 0 && vert == 0x20 {
        return Ok(2); // HTCAPTION
    }
    if horiz | vert == 0 {
        return Ok(1); // HTCLIENT
    }
    let mut sides = horiz | vert;
    if options & RESIZING != 0 {
        sides &= options;
    } else if options & FIXED != 0 {
        return Ok(18); // HTBORDER
    }
    Ok(match sides {
        0x10 => 10, // HTLEFT
        0x40 => 11, // HTRIGHT
        0x20 => 12, // HTTOP
        0x30 => 13, // HTTOPLEFT
        0x60 => 14, // HTTOPRIGHT
        0x80 => 15, // HTBOTTOM
        0x90 => 16, // HTBOTTOMLEFT
        0xc0 => 17, // HTBOTTOMRIGHT
        _ => 18,    // HTBORDER, non-resizable side
    })
}

pub unsafe extern "win64" fn HitTestThemeBackground(
    theme: usize,
    _dc: usize,
    id: i32,
    state: i32,
    options: u32,
    rect: *const RECT,
    region: usize,
    point: crate::user32::POINT,
    code: *mut u16,
) -> HRESULT {
    let Ok(c) = class(theme) else { return E_HANDLE };
    let Ok(rect) = buffered::input(rect) else {
        return E_POINTER;
    };
    if code.is_null() {
        return E_POINTER;
    }
    output(
        code,
        hit_test(
            Part {
                class: &c,
                id,
                state,
            },
            options,
            rect,
            region,
            point,
        ),
    )
}
