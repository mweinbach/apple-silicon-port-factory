//! RT_BITMAP selection and state strips adapted from Wine 12.0-rc2
//! dlls/uxtheme/{draw,msstyles}.c and include/vssym32.h.
//! Copyright 2003 Kevin Koltzau, 2011 Piotr Caban and 2021 Zhiyi Zhang
//! for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::user32::cursor::{rle, BitfieldLayout};
use std::borrow::Cow;

// The last two variants are not contiguous with 1..5 in vssym32.h.
const IMAGE_FILE: [i32; 7] = [3002, 3003, 3004, 3005, 3006, 3009, 3010];
const MIN_DPI: [i32; 7] = [2420, 2421, 2422, 2423, 2424, 2433, 2434];
const MIN_SIZE: [i32; 7] = [3404, 3405, 3406, 3407, 3408, 3410, 3411];

struct Bitmap<'a> {
    resource: usize,
    width: i32,
    height: i32,
    top_down: bool,
    bpp: usize,
    stride: usize,
    palette: &'a [u8],
    palette_stride: usize,
    fields: Option<BitfieldLayout>,
    alpha: bool,
    data: Cow<'a, [u8]>,
}

impl<'a> Bitmap<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        // RT_BITMAP starts with a DIB header. BITMAPCOREHEADER uses
        // unsigned WORD dimensions and RGBTRIPLE palette entries.
        let word = |i: usize| Some(u16::from_le_bytes(bytes.get(i..i + 2)?.try_into().ok()?));
        let long = |i: usize| Some(u32::from_le_bytes(bytes.get(i..i + 4)?.try_into().ok()?));
        let header = long(0)? as usize;
        if !matches!(header, 12 | 40 | 52 | 56 | 108 | 124) || header > bytes.len() {
            return None;
        }
        let core = header == 12;
        let (width, height, planes, bpp, compression, used) = if core {
            (
                i32::from(word(4)?),
                i32::from(word(6)?),
                word(8)?,
                word(10)?,
                0,
                0,
            )
        } else {
            (
                long(4)? as i32,
                long(8)? as i32,
                word(12)?,
                word(14)?,
                long(16)?,
                long(32)? as usize,
            )
        };
        if !(1..=65535).contains(&width)
            || !(1..=65535).contains(&height.unsigned_abs())
            || planes != 1
        {
            return None;
        }
        let (w, h) = (width as usize, height.unsigned_abs() as usize);
        let bpp = usize::from(bpp);
        let palette_stride = if core { 3 } else { 4 };
        let entries = match used {
            0 if bpp <= 8 => 1 << bpp,
            count if bpp <= 8 && count > 1 << bpp => return None,
            count => count,
        };
        // V2 and later DIB headers embed the channel masks. In a 40-byte
        // header they are separate DWORDs before the optional color table.
        let mut palette_start = header;
        let mut alpha_mask = 0;
        let mut fields = None;
        match (compression, bpp) {
            (0, 1 | 4 | 8 | 24) => {}
            (0, 16 | 32) if !core => {
                if bpp == 32 {
                    alpha_mask = 0xff00_0000;
                }
            }
            (1, 8) | (2, 4) if height > 0 => {}
            (3 | 6, 16 | 32) => {
                let (r, g, b) = (long(40)?, long(44)?, long(48)?);
                if r == 0 || g == 0 || b == 0 {
                    return None;
                }
                if header >= 56 || compression == 6 {
                    if header == 52 {
                        return None;
                    }
                    alpha_mask = long(52)?;
                    if compression == 6 && alpha_mask == 0 {
                        return None;
                    }
                }
                if header == 40 {
                    palette_start += if compression == 6 { 16 } else { 12 };
                }
                fields = Some(BitfieldLayout::from_masks(r, g, b, alpha_mask, bpp as u16)?);
            }
            _ => return None,
        }
        let offset = palette_start.checked_add(entries.checked_mul(palette_stride)?)?;
        let palette = bytes.get(palette_start..offset)?;
        let (data, bpp, stride) = if matches!(compression, 1 | 2) {
            let length = long(20)? as usize;
            let encoded = bytes.get(offset..offset.checked_add(length)?)?;
            let indices = rle::decode_indices(encoded, w, h, bpp, entries)?;
            (Cow::Owned(indices), 8, w)
        } else {
            let stride = (w * bpp).div_ceil(32) * 4;
            let length = stride.checked_mul(h)?;
            let data = bytes.get(offset..offset.checked_add(length)?)?;
            (Cow::Borrowed(data), bpp, stride)
        };
        // A 32-bit masked RGB bitmap with no alpha mask is opaque even if
        // the unused high byte is zero. Ignore row padding for 16-bit masks.
        let alpha = alpha_mask != 0
            && data.chunks_exact(stride).any(|row| {
                row[..w * (bpp / 8)]
                    .chunks_exact(bpp / 8)
                    .any(|px| Self::packed(px, bpp) & alpha_mask != alpha_mask)
            });
        Some(Self {
            resource: bytes.as_ptr() as usize,
            width,
            height: height.abs(),
            top_down: height < 0,
            bpp,
            stride,
            palette,
            palette_stride,
            fields,
            alpha,
            data,
        })
    }

    fn packed(bytes: &[u8], bpp: usize) -> u32 {
        if bpp == 16 {
            u32::from(u16::from_le_bytes([bytes[0], bytes[1]]))
        } else {
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
        }
    }

    fn pixel(&self, x: i32, y: i32) -> Result<[u8; 4], HRESULT> {
        if !(0..self.width).contains(&x) || !(0..self.height).contains(&y) {
            return Err(BAD_FORMAT);
        }
        let row = if self.top_down {
            y
        } else {
            self.height - 1 - y
        };
        let bit = x as usize * self.bpp;
        let p = &self.data[row as usize * self.stride + bit / 8..];
        if let Some(fields) = self.fields {
            return Ok(fields.decode_bgra(Self::packed(p, self.bpp)));
        }
        Ok(match self.bpp {
            32 => [p[0], p[1], p[2], p[3]],
            24 => [p[0], p[1], p[2], 255],
            16 => {
                let v = u16::from_le_bytes([p[0], p[1]]);
                let channel = |shift: u32| (((v >> shift) & 31) * 255 / 31) as u8;
                [channel(0), channel(5), channel(10), 255]
            }
            _ => {
                let i = ((p[0] as usize >> (8 - self.bpp - bit % 8)) & ((1 << self.bpp) - 1))
                    * self.palette_stride;
                let v = self.palette.get(i..i + 3).ok_or(BAD_FORMAT)?;
                [v[0], v[1], v[2], 255]
            }
        })
    }
}

pub(super) struct Image<'a> {
    bitmap: Bitmap<'a>,
    frame: RECT,
    dpi: i32,
    alpha: bool,
    key: Option<u32>,
}

fn scale(n: i32, numerator: i32, denominator: i32) -> Result<i32, HRESULT> {
    if n < 0 || numerator < 0 || denominator <= 0 {
        return Err(E_INVALIDARG);
    }
    let value =
        (i64::from(n) * i64::from(numerator) + i64::from(denominator / 2)) / i64::from(denominator);
    i32::try_from(value).map_err(|_| E_INVALIDARG)
}

impl<'a> Image<'a> {
    fn file(part: Part<'a>, id: i32, dpi: i32, glyph: bool) -> Result<Self, HRESULT> {
        let prop = part
            .class
            .property(part.id, part.state, id, Kind::FileName)
            .ok_or(E_PROP_ID_UNSUPPORTED)?;
        let name = prop.raw.replace(['/', '\\', '.'], "_");
        let raw = part
            .class
            .style
            .resources
            .get(Id(2), Text(&name))
            .ok_or(E_PROP_ID_UNSUPPORTED)?;
        let bitmap = Bitmap::parse(raw).ok_or(BAD_FORMAT)?;
        let count = part.value(2401, 1)?.max(1);
        let index = part.state.clamp(1, count) - 1;
        let frame = if part.value(4011, 1)? == 0 {
            let height = bitmap.height / count;
            RECT::new(0, index * height, bitmap.width, (index + 1) * height)
        } else {
            let width = bitmap.width / count;
            RECT::new(width * index, 0, width * (index + 1), bitmap.height)
        };
        if rect_size(frame)?.contains(&0) {
            return Err(BAD_FORMAT);
        }
        let alpha = bitmap.alpha;
        let key = if !alpha && part.value(if glyph { 2206 } else { 2201 }, 0)? != 0 {
            Some(part.value(if glyph { 3820 } else { 3809 }, 0xff00ff)? as u32)
        } else {
            None
        };
        Ok(Self {
            bitmap,
            frame,
            dpi,
            alpha,
            key,
        })
    }

    pub(super) fn load(part: Part<'a>, bounds: Option<RECT>, glyph: bool) -> Result<Self, HRESULT> {
        let has = |id| {
            part.class
                .property(part.id, part.state, id, Kind::FileName)
                .is_some()
        };
        if !glyph && part.number(4012) == Some(1) && has(3001) {
            return Self::file(part, 3001, 96, false);
        }
        let selection = part.value(4013, 0)?;
        if selection != 0 {
            let available = bounds.map(rect_size).transpose()?.unwrap_or_default();
            for index in (0..7).rev() {
                let file = IMAGE_FILE[index];
                if selection == 2 {
                    let dpi = part.number(MIN_DPI[index]).unwrap_or_default();
                    if dpi > 0 && part.class.dpi >= dpi as u32 {
                        return Self::file(part, file, dpi, glyph);
                    }
                } else if has(file) {
                    let image = Self::file(part, file, 96, glyph)?;
                    let size = part
                        .class
                        .property(part.id, part.state, MIN_SIZE[index], Kind::Position)
                        .and_then(|p| p.coordinates())
                        .unwrap_or(rect_size(image.frame)?);
                    if available[0] >= size[0] && available[1] >= size[1] {
                        return Ok(image);
                    }
                }
            }
            if has(IMAGE_FILE[0]) {
                return Self::file(part, IMAGE_FILE[0], 96, glyph);
            }
        }
        Self::file(part, if glyph { 3008 } else { 3001 }, 96, glyph)
    }

    pub(super) fn transparent(&self) -> bool {
        self.alpha || self.key.is_some()
    }

    pub(super) fn size(
        &self,
        part: Part<'_>,
        bounds: Option<RECT>,
        kind: i32,
    ) -> Result<[i32; 2], HRESULT> {
        let [mut w, mut h] = rect_size(self.frame)?;
        if kind != 2 {
            return Ok([w, h]);
        }
        if part.class.force_rect {
            return bounds.map_or(Ok([w, h]), rect_size);
        }
        let true_size = part.value(4004, 1)? == 0;
        let scaling = part.value(4015, 0)?;
        let threshold = part.value(2419, 0)?.saturating_add(100);
        if true_size && scaling == 2 {
            let dpi = i32::try_from(part.class.dpi).map_err(|_| E_INVALIDARG)?;
            if scale(100, dpi, self.dpi)? >= threshold {
                w = scale(w, dpi, self.dpi)?;
                h = scale(h, dpi, self.dpi)?;
            }
        }
        let Some(rect) = bounds else {
            return Ok([w, h]);
        };
        let [mut dw, mut dh] = rect_size(rect)?;
        if part.value(2210, 0)? != 0 {
            if i64::from(dw) * i64::from(h) < i64::from(dh) * i64::from(w) {
                dh = scale(h, dw, w)?;
            } else {
                dw = scale(w, dh, h)?;
            }
        }
        if !true_size
            || (dw < w && dh < h)
            || (scaling == 1 && scale(100, dw, w)? >= threshold && scale(100, dh, h)? >= threshold)
        {
            Ok([dw, dh])
        } else {
            Ok([w, h])
        }
    }

    fn layout(&self, part: Part<'_>, bounds: RECT, glyph: bool) -> Result<Layout, HRESULT> {
        let [w, h] = rect_size(self.frame)?;
        let [dw, dh] = rect_size(bounds)?;
        let mode = if glyph {
            0
        } else if part.class.force_rect {
            1
        } else {
            part.value(4004, 1)?
        };
        let (rect, margins) = if mode == 0 {
            let [width, height] = if glyph {
                [w, h]
            } else {
                self.size(part, Some(bounds), 2)?
            };
            let align = |start: i32, len: i32, size: i32, prop: i32| {
                let offset = match part.value(prop, 1)? {
                    0 => 0,
                    1 => len / 2 - size / 2,
                    _ => len - size,
                };
                let from = start.checked_add(offset).ok_or(E_INVALIDARG)?;
                Ok::<_, HRESULT>((from, from.checked_add(size).ok_or(E_INVALIDARG)?))
            };
            let (l, r) = align(bounds.left, dw, width, 4005)?;
            let (t, b) = align(bounds.top, dh, height, 4007)?;
            (RECT::new(l, t, r, b), [0; 4])
        } else {
            (bounds, part.margins(3601).unwrap_or_default())
        };
        let [l, r, t, b] = margins;
        let [width, height] = rect_size(rect)?;
        // Bound the work and the temporary DIB even for untrusted guest RECTs.
        if i64::from(width) * i64::from(height) > 16 * 1024 * 1024 {
            return Err(E_OUTOFMEMORY);
        }
        Ok(Layout {
            rect,
            x: Axis::new(w, width, l, r, mode == 2)?,
            y: Axis::new(h, height, t, b, mode == 2)?,
            border_only: !glyph && part.value(2203, 0)? != 0,
        })
    }

    fn sample(&self, layout: &Layout, x: i32, y: i32, flags: u32) -> Result<[u8; 4], HRESULT> {
        let (sx, x_border) = layout.x.sample(x);
        let (sy, y_border) = layout.y.sample(y);
        if if x_border || y_border {
            flags & DTBG_OMITBORDER != 0
        } else {
            layout.border_only || flags & DTBG_OMITCONTENT != 0
        } {
            return Ok([0; 4]);
        }

        self.source(sx, sy, flags)
    }

    pub(super) fn tile(&self, x: i32, y: i32, flags: u32) -> Result<[u8; 4], HRESULT> {
        self.source(x % self.frame.width(), y % self.frame.height(), flags)
    }

    fn source(&self, sx: i32, sy: i32, flags: u32) -> Result<[u8; 4], HRESULT> {
        let (x, y) = (self.frame.left + sx, self.frame.top + sy);
        if flags & DTBG_DRAWSOLID != 0 {
            let [b, g, r, _] = self.bitmap.pixel(x, y)?;
            return Ok([b, g, r, 255]);
        }
        self.pixel(x, y, self.key)
    }

    fn pixel(&self, x: i32, y: i32, key: Option<u32>) -> Result<[u8; 4], HRESULT> {
        let mut px = self.bitmap.pixel(x, y)?;
        if key == Some(u32::from_le_bytes([px[2], px[1], px[0], 0])) {
            return Ok([0; 4]);
        }
        if self.alpha {
            let alpha = u16::from(px[3]) + 1;
            for channel in &mut px[..3] {
                *channel = ((u16::from(*channel) * alpha) >> 8) as u8;
            }
        }
        Ok(px)
    }

    unsafe fn strip(&self) -> Result<Object, HRESULT> {
        // The color key is a drawing property, not an alpha channel in
        // the source bitmap. Return the entire premultiplied state strip.
        dib(0, self.bitmap.width, self.bitmap.height, |x, y| {
            self.pixel(x, y, None)
        })
    }

    pub(super) unsafe fn paint(
        &self,
        part: Part<'_>,
        dc: usize,
        bounds: RECT,
        flags: u32,
        glyph: bool,
    ) -> Result<RECT, HRESULT> {
        let layout = self.layout(part, bounds, glyph)?;
        let rect = layout.rect;
        let [width, height] = rect_size(rect)?;
        if width == 0 || height == 0 {
            return Ok(rect);
        }
        // TMT_MIRRORIMAGE controls image orientation in RTL layouts.
        // DTBG_MIRRORDC simulates that layout on a regular DC, while
        // DTBG_NOMIRROR overrides both. GDI transforms the destination
        // coordinates and, unless LAYOUT_BITMAPORIENTATIONPRESERVED is
        // set, the pixels as well. Compensate each exactly once.
        let dc_layout = gdi::GetLayout(dc);
        if dc_layout == u32::MAX {
            return Err(E_HANDLE);
        }
        let rtl = dc_layout & 1 != 0;
        let requested = flags & DTBG_NOMIRROR == 0
            && (rtl || flags & DTBG_MIRRORDC != 0)
            && part.value(2209, 0)? != 0;
        let mirror_pixels = requested != (rtl && dc_layout & 8 == 0);
        let rect = if requested != rtl {
            let flip = |x| {
                i32::try_from(i64::from(bounds.left) + i64::from(bounds.right) - i64::from(x))
                    .map_err(|_| E_INVALIDARG)
            };
            RECT::new(flip(rect.right)?, rect.top, flip(rect.left)?, rect.bottom)
        } else {
            rect
        };
        overlay(dc, rect, |x, y| {
            self.sample(
                &layout,
                if mirror_pixels { width - x - 1 } else { x },
                y,
                flags,
            )
        })?;
        Ok(rect)
    }

    pub(super) fn hit(&self, part: Part<'_>, rect: RECT, x: i32, y: i32) -> Result<bool, HRESULT> {
        let layout = self.layout(part, rect, false)?;
        let r = layout.rect;
        Ok(r.contains(x, y) && self.sample(&layout, x - r.left, y - r.top, 0)?[3] != 0)
    }

    pub(super) unsafe fn region(&self, part: Part<'_>, rect: RECT) -> Result<Object, HRESULT> {
        let layout = self.layout(part, rect, false)?;
        let area = layout.rect;
        if area.left == area.right
            || area.top == area.bottom
            || (!self.transparent() && !layout.border_only)
        {
            return Object::new(gdi::CreateRectRgn(
                area.left,
                area.top,
                area.right,
                area.bottom,
            ));
        }
        let [width, height] = rect_size(area)?;
        let mut data = vec![32, 1, 0, 0, area.left, area.top, area.right, area.bottom];
        for y in 0..height {
            let mut start = None;
            for x in 0..=width {
                if x < width && self.sample(&layout, x, y, 0)?[3] != 0 {
                    start.get_or_insert(x);
                } else if let Some(left) = start.take() {
                    if data[2] >= 1 << 20 {
                        return Err(E_OUTOFMEMORY);
                    }
                    let row = area.top + y;
                    data.extend([area.left + left, row, area.left + x, row + 1]);
                    data[2] += 1;
                }
            }
        }
        data[3] = data[2] * 16;
        Object::new(gdi::ExtCreateRegion(
            std::ptr::null(),
            (data.len() * 4) as u32,
            data.as_ptr().cast(),
        ))
    }
}

struct Layout {
    rect: RECT,
    x: Axis,
    y: Axis,
    border_only: bool,
}

// Nine-slice layout preserves corner pixels and stretches or repeats the
// middle strip. Tiny destinations proportionally trim the two margins.
struct Axis {
    source: i32,
    target: i32,
    leading: i32,
    trailing: i32,
    tile: bool,
}

impl Axis {
    fn new(
        source: i32,
        target: i32,
        mut leading: i32,
        mut trailing: i32,
        tile: bool,
    ) -> Result<Self, HRESULT> {
        if leading < 0
            || trailing < 0
            || i64::from(leading) + i64::from(trailing) > i64::from(source)
        {
            return Err(BAD_FORMAT);
        }
        if leading + trailing > target {
            leading = scale(leading, target, leading + trailing)?;
            trailing = target - leading;
        }
        if source == leading + trailing && target > source {
            return Err(BAD_FORMAT);
        }
        Ok(Self {
            source,
            target,
            leading,
            trailing,
            tile,
        })
    }

    fn sample(&self, position: i32) -> (i32, bool) {
        if position < self.leading {
            return (position, true);
        }
        if position >= self.target - self.trailing {
            return (self.source - (self.target - position), true);
        }
        let offset = position - self.leading;
        let source = self.source - self.leading - self.trailing;
        let target = self.target - self.leading - self.trailing;
        let sample = if self.tile {
            offset % source
        } else {
            (i64::from(offset) * i64::from(source) / i64::from(target)) as i32
        };
        (self.leading + sample, false)
    }
}

/// Blend a bounded top-down premultiplied BGRA surface into a destination DC.
pub(super) unsafe fn overlay(
    dc: usize,
    rect: RECT,
    sample: impl Fn(i32, i32) -> Result<[u8; 4], HRESULT>,
) -> Result<(), HRESULT> {
    let [width, height] = rect_size(rect)?;
    let bitmap = dib(dc, width, height, sample)?;
    let source = gdi::CreateCompatibleDC(dc);
    if source == 0 {
        return Err(E_FAIL);
    }
    gdi::SelectObject(source, bitmap.0);
    let ok = gdi::GetCurrentObject(source, 7) == bitmap.0
        && gdi::GdiAlphaBlend(
            dc,
            rect.left,
            rect.top,
            width,
            height,
            source,
            0,
            0,
            width,
            height,
            0x01ff_0000,
        ) != FALSE;
    gdi::DeleteDC(source);
    if !ok {
        return Err(E_FAIL);
    }
    Ok(())
}

pub(super) unsafe fn dib(
    dc: usize,
    width: i32,
    height: i32,
    sample: impl Fn(i32, i32) -> Result<[u8; 4], HRESULT>,
) -> Result<Object, HRESULT> {
    if width <= 0 || height <= 0 {
        return Err(BAD_FORMAT);
    }
    if i64::from(width) * i64::from(height) > 16 * 1024 * 1024 {
        return Err(E_OUTOFMEMORY);
    }
    let mut bmi = [0u8; 40];
    bmi[..4].copy_from_slice(&40u32.to_le_bytes());
    bmi[4..8].copy_from_slice(&width.to_le_bytes());
    bmi[8..12].copy_from_slice(&(-height).to_le_bytes());
    bmi[12..16].copy_from_slice(&[1, 0, 32, 0]);
    let mut bits = null_mut();
    let bitmap = Object::new(gdi::CreateDIBSection(
        dc,
        bmi.as_ptr(),
        0,
        &mut bits,
        null_mut(),
        0,
    ))?;
    if bits.is_null() {
        return Err(E_FAIL);
    }
    for y in 0..height {
        for x in 0..width {
            let pixel = sample(x, y)?;
            bits.cast::<[u8; 4]>()
                .add((y * width + x) as usize)
                .write_unaligned(pixel);
        }
    }

    Ok(bitmap)
}

#[derive(Default)]
pub(in crate::misc::uxtheme::visual) struct BitmapCache {
    // The backing PE resources are immutable and outlive these entries.
    // A selected state changes the frame, not the identity of the strip.
    entries: HashMap<usize, Object>,
    bytes: usize,
}

impl Drop for BitmapCache {
    fn drop(&mut self) {
        // The Object wrappers delete each handle after the ownership
        // protection has been removed.
        for bitmap in self.entries.values() {
            gdi::set_system_object(bitmap.0, false);
        }
    }
}

impl BitmapCache {
    unsafe fn borrow(&mut self, image: &Image<'_>) -> Result<usize, HRESULT> {
        // RLE decoding owns a temporary buffer. The PE resource address
        // remains stable across all draws and repeated direct queries.
        let key = image.bitmap.resource;
        if let Some(bitmap) = self.entries.get(&key) {
            return Ok(bitmap.0);
        }
        let pixels = (image.bitmap.width as usize) * (image.bitmap.height as usize);
        if pixels > 16 * 1024 * 1024 || self.bytes + pixels * 4 > 128 * 1024 * 1024 {
            return Err(E_OUTOFMEMORY);
        }
        let bitmap = image.strip()?;
        let handle = bitmap.0;
        gdi::set_system_object(handle, true);
        self.entries.insert(key, bitmap);
        self.bytes += pixels * 4;
        Ok(handle)
    }
}

/// Microsoft Learn GetThemeBitmap: property 0 selects the first available
/// image. GBF_COPY transfers ownership, GBF_DIRECT borrows from this HTHEME.
pub unsafe extern "win64" fn GetThemeBitmap(
    theme: usize,
    id: i32,
    state: i32,
    prop: i32,
    flags: u32,
    out: *mut usize,
) -> HRESULT {
    const GBF_DIRECT: u32 = 1;
    const GBF_COPY: u32 = 2;
    let Ok(c) = class(theme) else { return E_HANDLE };
    if !guest_io_accessible(out as usize, std::mem::size_of::<usize>(), true) {
        return E_POINTER;
    }
    if !matches!(flags, GBF_DIRECT | GBF_COPY) {
        return E_INVALIDARG;
    }
    let part = Part {
        class: &c,
        id,
        state,
    };
    let glyph = || {
        if part.number(4012) != Some(1) && c.property(id, state, 3008, Kind::FileName).is_none() {
            return Err(E_PROP_ID_UNSUPPORTED);
        }
        Image::load(part, None, true)
    };
    let selected = match prop {
        0 => match Image::load(part, None, false) {
            Err(E_PROP_ID_UNSUPPORTED) => glyph(),
            other => other,
        },
        2 => Image::load(part, None, false), // TMT_DIBDATA
        8 => glyph(),                        // TMT_GLYPHDIBDATA
        _ => return E_PROP_ID_UNSUPPORTED,
    };
    let image = match selected {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if flags == GBF_DIRECT {
        let handle = c
            .bitmaps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .borrow(&image);
        return output(out, handle);
    }
    match image.strip() {
        Ok(object) if buffered::output(out, object.0) => {
            std::mem::forget(object);
            S_OK
        }
        Ok(_) => E_POINTER,
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dib_header(size: u32, depth: u32, compression: u32) -> Vec<u8> {
        let mut info = vec![0; size as usize];
        let words = [size, 1, 1, 1 | depth << 16, compression, 4];
        for (i, word) in words.into_iter().enumerate() {
            info[4 * i..4 * i + 4].copy_from_slice(&word.to_le_bytes());
        }
        info
    }

    #[test]
    fn bitmap_bitfields_distinguish_padding_from_an_explicit_alpha_channel() {
        for (depth, compression, header, masks, pixel, expected) in [
            (
                16,
                3,
                40,
                [0xf800, 0x07e0, 0x1f, 0],
                0x07e0,
                [0, 255, 0, 255],
            ),
            (
                32,
                3,
                52,
                [0x0000ff, 0x00ff00, 0xff0000, 0],
                0x00112233,
                [0x11, 0x22, 0x33, 255],
            ),
            (
                16,
                6,
                40,
                [0x0f00, 0x00f0, 0x000f, 0xf000],
                0x8f00,
                [0, 0, 255, 136],
            ),
            (
                32,
                3,
                108,
                [0xff0000, 0x00ff00, 0x0000ff, 0xff000000],
                0x44112233,
                [0x33, 0x22, 0x11, 0x44],
            ),
        ] {
            let mut bytes = dib_header(header, depth, compression);
            let count = if masks[3] == 0 { 3 } else { 4 };
            if header == 40 {
                bytes.resize(40 + count * 4, 0);
            }
            for (i, mask) in masks[..count].iter().enumerate() {
                bytes[40 + i * 4..44 + i * 4].copy_from_slice(&u32::to_le_bytes(*mask));
            }
            bytes.extend(u32::to_le_bytes(pixel));
            let image = Bitmap::parse(&bytes).unwrap();
            assert_eq!(image.pixel(0, 0), Ok(expected));
            assert_eq!(image.alpha, expected[3] != 255);
            assert!(Bitmap::parse(&bytes[..bytes.len() - 1]).is_none());
            bytes[44..48].copy_from_slice(&u32::to_le_bytes(masks[0]));
            assert!(Bitmap::parse(&bytes).is_none());
        }
    }

    #[test]
    fn core_header_reads_rgbtriples_and_rejects_short_dib_rows() {
        let mut bytes = vec![
            12, 0, 0, 0, 2, 0, 1, 0, 1, 0, 1, 0, 3, 2, 1, 6, 5, 4, 0x40, 0, 0, 0,
        ];
        let image = Bitmap::parse(&bytes).unwrap();
        assert_eq!(image.pixel(0, 0), Ok([3, 2, 1, 255]));
        assert_eq!(image.pixel(1, 0), Ok([6, 5, 4, 255]));
        assert_eq!(image.pixel(2, 0), Err(BAD_FORMAT));
        bytes.pop();
        assert!(Bitmap::parse(&bytes).is_none());
    }

    #[test]
    fn rle_bitmap_bounds_cover_stream_size_orientation_and_palette() {
        for (depth, compression, paint) in [(4, 2, 0x10), (8, 1, 1)] {
            let mut bytes = dib_header(40, depth, compression);
            bytes[32..36].copy_from_slice(&2u32.to_le_bytes());
            bytes.extend([3, 2, 1, 0, 6, 5, 4, 0, 1, paint, 0, 1]);
            let image = Bitmap::parse(&bytes).unwrap();
            assert_eq!(image.pixel(0, 0), Ok([6, 5, 4, 255]));
            let key = image.resource;
            assert_eq!(Bitmap::parse(&bytes).unwrap().resource, key);
            bytes[20..24].copy_from_slice(&3u32.to_le_bytes());
            assert!(Bitmap::parse(&bytes).is_none());
            bytes[20..24].copy_from_slice(&4u32.to_le_bytes());
            bytes[8..12].copy_from_slice(&(-1i32).to_le_bytes());
            assert!(Bitmap::parse(&bytes).is_none());
            bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
            bytes[49] = 0xff;
            assert!(Bitmap::parse(&bytes).is_none());
        }
    }
}
