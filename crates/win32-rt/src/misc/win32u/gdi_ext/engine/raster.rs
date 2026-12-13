//! Software raster operations on locked standard-format bitmaps.
//! Pixel values here are device indices. A nontrivial XLATEOBJ table
//! converts them before the ROP, while transparent keys use source indices.
use super::*;
use std::ptr::null;

#[repr(C)]
#[derive(Copy, Clone)]
struct Xlate {
    unique: u32,
    flags: u32,
    src_type: u16,
    dst_type: u16,
    count: u32,
    table: usize,
}

enum Translation {
    Direct,
    Table(Vec<u32>),
}

impl Translation {
    unsafe fn load(p: *const u8) -> Option<Self> {
        const XO_TRIVIAL: u32 = 1;
        const XO_TABLE: u32 = 2;
        const XO_TO_MONO: u32 = 4;
        const XO_HOST_ICM: u32 = 32;
        if p.is_null() {
            return Some(Self::Direct);
        }
        let obj = input::<Xlate>(p)?;
        // With HOST_ICM the supplied table is already corrected by GDI.
        if obj.flags & !(XO_TRIVIAL | XO_TABLE | XO_TO_MONO | XO_HOST_ICM) != 0 {
            return None;
        }
        if obj.flags & XO_TRIVIAL != 0 {
            return Some(Self::Direct);
        }
        if obj.flags & XO_TABLE == 0 || !(1..=65536).contains(&obj.count) {
            return None;
        }
        let table = obj.table as *const u32;
        if !guest_buffer(table, obj.count as usize, false) {
            return None;
        }
        let entries = (0..obj.count as usize)
            .map(|i| table.add(i).read_unaligned())
            .collect();
        Some(Self::Table(entries))
    }
    fn map(&self, value: u32) -> Option<u32> {
        match self {
            Self::Direct => Some(value),
            Self::Table(entries) => entries.get(value as usize).copied(),
        }
    }
}

pub unsafe extern "win64" fn NtGdiXLATEOBJ_iXlate(obj: *const u8, value: u32) -> u32 {
    if obj.is_null() {
        return u32::MAX;
    }
    Translation::load(obj)
        .and_then(|x| x.map(value))
        .unwrap_or(u32::MAX)
}

unsafe fn solid(brush: *const u8) -> Option<u32> {
    // BRUSHOBJ.iSolidColor is a device index, not necessarily an RGB color.
    if !guest_buffer(brush, 24, false) {
        return None;
    }
    let index = brush.cast::<u32>().read_unaligned();
    let flags = brush.add(16).cast::<u32>().read_unaligned();
    (index != u32::MAX && flags & (1 | 4) == 0).then_some(index)
}

fn rop3(code: u8, pattern: u32, source: u32, dest: u32) -> u32 {
    // The three bits of the truth-table index are P, S and D in that order.
    let select = |bit: u8| 0u32.wrapping_sub(u32::from(code >> bit & 1));
    let pair = |bit| (!dest & select(bit)) | (dest & select(bit + 1));
    let plane = |bit| (!source & pair(bit)) | (source & pair(bit + 2));
    (!pattern & plane(0)) | (pattern & plane(4))
}

fn mix_rop(mix: u32) -> Option<u8> {
    // A solid brush has foreground pixels only. Duplicate both D bits
    // for S=0 and S=1 to make the source-independent ternary operation.
    let foreground = (mix & 255) as u8;
    if !(1..=16).contains(&foreground) {
        return None;
    }
    let nibble = foreground - 1;
    let pair = (nibble & 3) | ((nibble & 12) << 2);
    Some(pair | pair << 2)
}

#[derive(Clone, Copy)]
enum Effect {
    Rop(u32),
    Transparent(u32),
    Alpha { constant: u8, per_pixel: bool },
}

fn alpha_over(src: u32, dst: u32, constant: u8, per_pixel: bool) -> u32 {
    // EngAlphaBlend specifies two rounds for premultiplied inputs when
    // the per-pixel and constant alpha factors are both present.
    let scale = |x| (x + 127u32) / 255;
    let constant = u32::from(constant);
    let opacity = if per_pixel {
        scale((src >> 24) * constant)
    } else {
        constant
    };
    let mut out = 0;
    for shift in [0, 8, 16, 24] {
        let x = ((src >> shift) & 255) * constant;
        let y = ((dst >> shift) & 255) * (255 - opacity);
        let channel = if per_pixel {
            scale(x) + scale(y)
        } else {
            scale(x + y)
        };
        out |= channel.min(255) << shift;
    }
    out
}

struct Transfer {
    dst: *mut u8,
    src: *const u8,
    clip: *const u8,
    xlate: *const u8,
    dst_rect: *const u8,
    src_pos: *const u8,
    stretch: bool,
    mask: *const u8,
    mask_pos: *const u8,
    brush: *const u8,
    effect: Effect,
}

impl Rect {
    fn width(self) -> Option<i32> {
        self.right.checked_sub(self.left).filter(|v| *v > 0)
    }
    fn height(self) -> Option<i32> {
        self.bottom.checked_sub(self.top).filter(|v| *v > 0)
    }

    unsafe fn positioned_at(self, pos: *const u8) -> Option<Self> {
        let [left, top] = input::<[i32; 2]>(pos)?;
        Some(Self {
            left,
            top,
            right: left.checked_add(self.width()?)?,
            bottom: top.checked_add(self.height()?)?,
        })
    }

    fn inside(self, s: Surface) -> bool {
        self.left >= 0
            && self.top >= 0
            && self.right <= s.width
            && self.bottom <= s.height
            && !self.empty()
    }
}

fn nearest(distance: i32, from: i32, to: i32) -> i32 {
    // Sample the centre of a destination pixel. Form the products after
    // widening so even offscreen destination rectangles cannot overflow.
    (((2 * i64::from(distance) + 1) * i64::from(from)) / (2 * i64::from(to))) as i32
}

impl Transfer {
    unsafe fn run(self) -> BOOL {
        BOOL::from(self.apply().is_some())
    }

    unsafe fn apply(self) -> Option<()> {
        let target = input::<Rect>(self.dst_rect)?;
        let (width, height) = (target.width()?, target.height()?);
        let mut all = surfaces();
        let dst = bitmap(&all, self.dst, true)?;
        let area = clipped(self.clip, target.intersect(dst.bounds()))?;
        let (fg, bg) = match self.effect {
            Effect::Rop(code) if code <= 0xffff => (code as u8, (code >> 8) as u8),
            Effect::Rop(_) => return None,
            _ => (0xcc, 0xcc),
        };
        let source_dependent = |rop: u8| (rop ^ (rop >> 2)) & 0x33u8 != 0;
        let pattern_dependent = |rop: u8| (rop ^ (rop >> 4)) & 0x0fu8 != 0;
        let pattern = if pattern_dependent(fg) || pattern_dependent(bg) {
            solid(self.brush)?
        } else {
            0
        };
        let mut translation = Translation::Direct;
        let src = if source_dependent(fg) || source_dependent(bg) {
            let s = bitmap(&all, self.src, false)?;
            let rect = if self.stretch {
                input::<Rect>(self.src_pos)?
            } else {
                target.positioned_at(self.src_pos)?
            };
            if !rect.inside(s) {
                return None;
            }
            translation = Translation::load(self.xlate)?;
            if matches!(translation, Translation::Direct) && s.format != dst.format {
                return None;
            }
            match self.effect {
                Effect::Alpha { .. }
                    if s.format != 6
                        || dst.format != 6
                        || !matches!(translation, Translation::Direct) =>
                {
                    return None
                }
                Effect::Transparent(_) if !matches!(s.format, 2 | 3) => return None,
                _ => {}
            }
            Some((s, rect))
        } else {
            None
        };

        let sampling = src.map_or(target, |(_, rect)| rect);
        let mask = if fg != bg {
            let m = bitmap(&all, self.mask, false)?;
            let rect = sampling.positioned_at(self.mask_pos)?;
            if m.format != 1 || !rect.inside(m) || (self.stretch && src.is_none()) {
                return None;
            }
            Some((m, rect))
        } else {
            None
        };
        if area.empty() {
            return Some(());
        }
        let count = (area.width()? as usize).checked_mul(area.height()? as usize)?;
        if count > MAX_IMAGE / 4 {
            return None;
        }
        // Compute before committing. This handles overlapping buffers even
        // when two handles refer to the same pixels. An invalid color index
        // or allocation failure leaves every destination byte untouched.
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(count).ok()?;
        let (sx, sy) = (sampling.width()?, sampling.height()?);
        for y in area.top..area.bottom {
            let v = nearest(y - target.top, sy, height);
            for x in area.left..area.right {
                let u = nearest(x - target.left, sx, width);
                let d = dst.read(x, y);
                let code = match mask {
                    Some((m, r)) if m.read(r.left + u, r.top + v) == 0 => bg,
                    _ => fg,
                };
                let s = if source_dependent(code) {
                    let (s, r) = src?;
                    s.read(r.left + u, r.top + v)
                } else {
                    0
                };
                let result = match self.effect {
                    Effect::Transparent(key) if key == s => d,
                    Effect::Transparent(_) => translation.map(s)?,
                    Effect::Alpha {
                        constant,
                        per_pixel,
                    } => alpha_over(s, d, constant, per_pixel),
                    Effect::Rop(_) => {
                        let mapped = if source_dependent(code) {
                            translation.map(s)?
                        } else {
                            0
                        };
                        rop3(code, pattern, mapped, d)
                    }
                };
                pixels.push(result);
            }
        }
        for (y, row) in (area.top..area.bottom).zip(pixels.chunks_exact(area.width()? as usize)) {
            for (x, &color) in (area.left..area.right).zip(row) {
                dst.write(x, y, color);
            }
        }
        changed(&mut all, dst);
        Some(())
    }
}

pub unsafe extern "win64" fn NtGdiEngCopyBits(
    dst: *mut u8,
    src: *const u8,
    clip: *const u8,
    xlate: *const u8,
    dst_rect: *const u8,
    src_pos: *const u8,
) -> BOOL {
    Transfer {
        dst,
        src,
        clip,
        xlate,
        dst_rect,
        src_pos,
        stretch: false,
        mask: null(),
        mask_pos: null(),
        brush: null(),
        effect: Effect::Rop(0xcccc),
    }
    .run()
}

pub unsafe extern "win64" fn NtGdiEngBitBlt(
    dst: *mut u8,
    src: *const u8,
    mask: *const u8,
    clip: *const u8,
    xlate: *const u8,
    dst_rect: *const u8,
    src_pos: *const u8,
    mask_pos: *const u8,
    brush: *const u8,
    _brush_origin: *const u8,
    rop4: u32,
) -> BOOL {
    Transfer {
        dst,
        src,
        clip,
        xlate,
        dst_rect,
        src_pos,
        stretch: false,
        mask,
        mask_pos,
        brush,
        effect: Effect::Rop(rop4),
    }
    .run()
}

pub unsafe extern "win64" fn NtGdiEngStretchBlt(
    dst: *mut u8,
    src: *const u8,
    mask: *const u8,
    clip: *const u8,
    xlate: *const u8,
    adjustment: *const u8,
    origin: *const u8,
    dst_rect: *const u8,
    src_rect: *const u8,
    mask_pos: *const u8,
    mode: u32,
) -> BOOL {
    let rop4 = if mask.is_null() { 0xcccc } else { 0xaacc };
    NtGdiEngStretchBltROP(
        dst,
        src,
        mask,
        clip,
        xlate,
        adjustment,
        origin,
        dst_rect,
        src_rect,
        mask_pos,
        mode,
        null(),
        rop4,
    )
}

pub unsafe extern "win64" fn NtGdiEngStretchBltROP(
    dst: *mut u8,
    src: *const u8,
    mask: *const u8,
    clip: *const u8,
    xlate: *const u8,
    adjustment: *const u8,
    _origin: *const u8,
    dst_rect: *const u8,
    src_rect: *const u8,
    mask_pos: *const u8,
    mode: u32,
    brush: *const u8,
    rop4: u32,
) -> BOOL {
    const COLORONCOLOR: u32 = 3;
    if mode != COLORONCOLOR || !adjustment.is_null() {
        return FALSE;
    }
    Transfer {
        dst,
        src,
        clip,
        xlate,
        dst_rect,
        src_pos: src_rect,
        stretch: true,
        mask,
        mask_pos,
        brush,
        effect: Effect::Rop(rop4),
    }
    .run()
}

pub unsafe extern "win64" fn NtGdiEngTransparentBlt(
    dst: *mut u8,
    src: *const u8,
    clip: *const u8,
    xlate: *const u8,
    dst_rect: *const u8,
    src_rect: *const u8,
    key: u32,
    reserved: u32,
) -> BOOL {
    if reserved != 0 {
        return FALSE;
    }
    Transfer {
        dst,
        src,
        clip,
        xlate,
        dst_rect,
        src_pos: src_rect,
        stretch: true,
        mask: null(),
        mask_pos: null(),
        brush: null(),
        effect: Effect::Transparent(key),
    }
    .run()
}

pub unsafe extern "win64" fn NtGdiEngAlphaBlend(
    dst: *mut u8,
    src: *const u8,
    clip: *const u8,
    xlate: *const u8,
    dst_rect: *const u8,
    src_rect: *const u8,
    blend: *const u8,
) -> BOOL {
    let Some([0, 0, constant, flags @ 0..=1]) = input::<[u8; 4]>(blend) else {
        return FALSE;
    };
    Transfer {
        dst,
        src,
        clip,
        xlate,
        dst_rect,
        src_pos: src_rect,
        stretch: true,
        mask: null(),
        mask_pos: null(),
        brush: null(),
        effect: Effect::Alpha {
            constant,
            per_pixel: flags == 1,
        },
    }
    .run()
}

pub unsafe extern "win64" fn NtGdiEngPaint(
    dst: *mut u8,
    clip: *const u8,
    brush: *const u8,
    _origin: *const u8,
    mix: u32,
) -> BOOL {
    let Some(code) = mix_rop(mix) else {
        return FALSE;
    };
    let Some(c) = input::<Clip>(clip) else {
        return FALSE;
    };
    if c.complexity != DC_RECT {
        return FALSE;
    }
    let rect = c.bounds;
    Transfer {
        dst,
        src: null(),
        clip: null(),
        xlate: null(),
        dst_rect: std::ptr::from_ref(&rect).cast(),
        src_pos: null(),
        stretch: false,
        mask: null(),
        mask_pos: null(),
        brush,
        effect: Effect::Rop(u32::from(code) * 0x101),
    }
    .run()
}

// Match the tie breaks in Wine 12 dlls/win32u/dibdrv/objects.c,
// get_bias (Copyright 2011 Huw Davies, LGPL-2.1-or-later). Evaluate the
// minor coordinate directly so a clipped line can start inside the bitmap
// without walking billions of preceding pixels. Exact halves round toward
// the smaller coordinate. The start pixel belongs to the line, the end
// pixel belongs to the next segment.
unsafe fn line(
    dst: Surface,
    clip: Rect,
    from: [i32; 2],
    to: [i32; 2],
    color: u32,
    code: u8,
) -> bool {
    if clip.empty() || from == to {
        return false;
    }
    let dx = from[0].abs_diff(to[0]);
    let dy = from[1].abs_diff(to[1]);
    let major = usize::from(dy > dx);
    let minor = major ^ 1;
    let low = [clip.left, clip.top];
    let high = [clip.right, clip.bottom];
    let a = from[major];
    let b = to[major];
    let (first, last) = if a < b {
        (a, b)
    } else {
        (b + 1, a.saturating_add(1))
    };
    let length = i128::from(a.abs_diff(b));
    let slope = i128::from(to[minor]) - i128::from(from[minor]);
    let mut drawn = false;
    for m in first.max(low[major])..last.min(high[major]) {
        let distance = i128::from(m.abs_diff(a));
        let delta = (2 * distance * slope + length - 1).div_euclid(2 * length);
        let n = (i128::from(from[minor]) + delta) as i32;
        if (low[minor]..high[minor]).contains(&n) {
            let (x, y) = if major == 0 { (m, n) } else { (n, m) };
            dst.write(x, y, rop3(code, color, 0, dst.read(x, y)));
            drawn = true;
        }
    }
    drawn
}

pub unsafe extern "win64" fn NtGdiEngLineTo(
    object: *mut u8,
    clip: *const u8,
    brush: *const u8,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    _bounds: *const u8,
    mix: u32,
) -> BOOL {
    let (Some(code), Some(color)) = (mix_rop(mix), solid(brush)) else {
        return FALSE;
    };
    let mut all = surfaces();
    let Some(dst) = bitmap(&all, object, true) else {
        return FALSE;
    };
    let Some(bounds) = clipped(clip, dst.bounds()) else {
        return FALSE;
    };
    if line(dst, bounds, [x1, y1], [x2, y2], color, code) {
        changed(&mut all, dst);
    }
    TRUE
}

unsafe fn cosmetic(attrs: *const u8) -> bool {
    // LINEATTRS for an unstyled one-device-pixel cosmetic stroke.
    guest_buffer(attrs, 40, false)
        && attrs.cast::<u32>().read_unaligned() == 0
        && attrs.add(12).cast::<i32>().read_unaligned() == 1
        && attrs.add(20).cast::<u32>().read_unaligned() == 0
        && attrs.add(24).cast::<usize>().read_unaligned() == 0
}

unsafe fn draw_path(
    object: *mut u8,
    path: *const u8,
    clip: *const u8,
    stroke: Option<(*const u8, *const u8)>,
    fill: Option<(*const u8, u32)>,
    mix: u32,
) -> Option<()> {
    let code = mix_rop(mix)?;
    let rect = super::clip::path_rect(path)?;
    let outline = match stroke {
        Some((brush, attrs)) if cosmetic(attrs) => Some(solid(brush)?),
        Some(_) => return None,
        None => None,
    };
    let interior = match fill {
        Some((brush, flags)) if matches!(flags & 3, 1 | 2) => Some(solid(brush)?),
        Some(_) => return None,
        None => None,
    };
    // The combined call specifies a fill mix. Support copy for the
    // shared outline and fill, avoiding ambiguous double application.
    if interior.is_some() && outline.is_some() && code != 0xf0 {
        return None;
    }
    let mut all = surfaces();
    let dst = bitmap(&all, object, true)?;
    let bounds = clipped(clip, dst.bounds())?;
    let mut drew = false;
    if let Some(color) = interior {
        let area = bounds.intersect(rect);
        if !area.empty() {
            for y in area.top..area.bottom {
                for x in area.left..area.right {
                    dst.write(x, y, rop3(code, color, 0, dst.read(x, y)));
                }
            }
            drew = true;
        }
    }

    if let Some(color) = outline {
        let corners = [
            [rect.left, rect.top],
            [rect.right, rect.top],
            [rect.right, rect.bottom],
            [rect.left, rect.bottom],
        ];
        for i in 0..4 {
            drew |= line(dst, bounds, corners[i], corners[(i + 1) % 4], color, code);
        }
    }
    if drew {
        changed(&mut all, dst);
    }
    Some(())
}

pub unsafe extern "win64" fn NtGdiEngFillPath(
    object: *mut u8,
    path: *const u8,
    clip: *const u8,
    brush: *const u8,
    _origin: *const u8,
    mix: u32,
    flags: u32,
) -> BOOL {
    BOOL::from(draw_path(object, path, clip, None, Some((brush, flags)), mix).is_some())
}

pub unsafe extern "win64" fn NtGdiEngStrokePath(
    object: *mut u8,
    path: *const u8,
    clip: *const u8,
    _transform: *const u8,
    brush: *const u8,
    _origin: *const u8,
    attrs: *const u8,
    mix: u32,
) -> BOOL {
    BOOL::from(draw_path(object, path, clip, Some((brush, attrs)), None, mix).is_some())
}

pub unsafe extern "win64" fn NtGdiEngStrokeAndFillPath(
    object: *mut u8,
    path: *const u8,
    clip: *const u8,
    _transform: *const u8,
    stroke: *const u8,
    attrs: *const u8,
    fill: *const u8,
    _origin: *const u8,
    mix: u32,
    flags: u32,
) -> BOOL {
    BOOL::from(
        draw_path(
            object,
            path,
            clip,
            Some((stroke, attrs)),
            Some((fill, flags)),
            mix,
        )
        .is_some(),
    )
}
