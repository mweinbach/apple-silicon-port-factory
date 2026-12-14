//! WDK graphics engine (`winddi.h`) and virtual printer banding `NtGdi*`
//! syscalls:
//! - `NtGdiEngTextOut`
//! - `NtGdiEngMarkBandingSurface`
//! - `NtGdiDoBanding`
//! - `NtGdiGetPerBandInfo`
//!
//! Win64 signatures and struct layouts follow mingw-w64 `ntgdi.h`/`winddi.h`
//! and Microsoft Learn WDK documentation (`EngTextOut`,
//! `EngMarkBandingSurface`, `DrvStartBanding`, `DrvNextBand`,
//! `DrvQueryPerBandInfo`, `PERBANDINFO`).

use crate::misc::gdi32::{self, guest_buffer, POINT, SIZE};
use crate::types::{err, BOOL, FALSE, TRUE};

const DDI_ERROR: u32 = u32::MAX;
const MAX_IMAGE_BYTES: usize = 256 * 1024 * 1024;
const MAX_EXTRA_RECTS: usize = 1024;
const MAX_GLYPHS_PER_CALL: usize = 65_536;

const STYPE_BITMAP: u16 = 0;
const DC_TRIVIAL: u8 = 0;
const DC_RECT: u8 = 1;
const FO_GRAY16: u32 = 0x0001_0000;
const NON_SOLID_COLOR: u32 = 0xFFFF_FFFF;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RectL {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
const _: () = assert!(std::mem::size_of::<RectL>() == 16);

impl RectL {
    fn valid(self) -> bool {
        self.left <= self.right && self.top <= self.bottom
    }

    fn empty(self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }

    fn is_zero(self) -> bool {
        self.left == 0 && self.top == 0 && self.right == 0 && self.bottom == 0
    }

    fn intersect(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct SurfObj {
    dhsurf: usize,
    hsurf: usize,
    dhpdev: usize,
    hdev: usize,
    width: i32,
    height: i32,
    bytes: u32,
    bits: usize,
    scan0: usize,
    delta: i32,
    unique: u32,
    format: u32,
    kind: u16,
    flags: u16,
}
const _: () = {
    assert!(std::mem::size_of::<SurfObj>() == 80);
    assert!(std::mem::offset_of!(SurfObj, bits) == 48);
    assert!(std::mem::offset_of!(SurfObj, delta) == 64);
    assert!(std::mem::offset_of!(SurfObj, format) == 72);
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct ClipObj {
    unique: u32,
    bounds: RectL,
    complexity: u8,
    full_complexity: u8,
    mode: u8,
    options: u8,
}
const _: () = assert!(std::mem::size_of::<ClipObj>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct BrushObj {
    solid_color: u32,
    _pad0: u32,
    pv_rbrush: usize,
    color_type: u32,
    _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<BrushObj>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct StrObj {
    c_glyphs: u32,
    fl_accel: u32,
    ul_char_inc: u32,
    rcl_bk_ground: RectL,
    _pad: u32,
    pgp: usize,
    pwsz_org: usize,
}
const _: () = {
    assert!(std::mem::size_of::<StrObj>() == 48);
    assert!(std::mem::offset_of!(StrObj, pgp) == 32);
    assert!(std::mem::offset_of!(StrObj, pwsz_org) == 40);
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct FontObj {
    i_uniq: u32,
    i_face: u32,
    cx_max: u32,
    fl_font_type: u32,
    i_tt_uniq: usize,
    i_file: usize,
    log_res_cx: i32,
    log_res_cy: i32,
    ul_style_size: u32,
    _pad: u32,
    pv_consumer: usize,
    pv_producer: usize,
}
const _: () = {
    assert!(std::mem::size_of::<FontObj>() == 64);
    assert!(std::mem::offset_of!(FontObj, fl_font_type) == 12);
    assert!(std::mem::offset_of!(FontObj, pv_consumer) == 48);
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct GlyphPos {
    hg: u32,
    _pad: u32,
    pgdf: usize,
    x: i32,
    y: i32,
}
const _: () = {
    assert!(std::mem::size_of::<GlyphPos>() == 24);
    assert!(std::mem::offset_of!(GlyphPos, pgdf) == 8);
    assert!(std::mem::offset_of!(GlyphPos, x) == 16);
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct GlyphBitsHeader {
    origin_x: i32,
    origin_y: i32,
    cx: i32,
    cy: i32,
}
const _: () = assert!(std::mem::size_of::<GlyphBitsHeader>() == 16);

/// WDK `winddi.h` `_PERBANDINFO` (20 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PerBandInfo {
    pub b_repeat_this_band: BOOL,
    pub szl_band: SIZE,
    pub ul_horz_res: u32,
    pub ul_vert_res: u32,
}
const _: () = {
    assert!(std::mem::size_of::<PerBandInfo>() == 20);
    assert!(std::mem::offset_of!(PerBandInfo, szl_band) == 4);
    assert!(std::mem::offset_of!(PerBandInfo, ul_horz_res) == 12);
    assert!(std::mem::offset_of!(PerBandInfo, ul_vert_res) == 16);
};

fn bpp_for_format(format: u32) -> Option<usize> {
    [1, 4, 8, 16, 24, 32]
        .get(format.checked_sub(1)? as usize)
        .copied()
}

unsafe fn read_struct<T: Copy>(ptr: *const u8) -> Option<T> {
    let p = ptr.cast::<T>();
    guest_buffer(p, 1, false).then(|| p.read_unaligned())
}

unsafe fn validate_bitmap_surf(ptr: *const u8, write: bool) -> Option<SurfObj> {
    let s = read_struct::<SurfObj>(ptr)?;
    let bpp = bpp_for_format(s.format)?;
    if s.kind != STYPE_BITMAP || s.width <= 0 || s.height <= 0 || s.bits == 0 || s.scan0 == 0 {
        return None;
    }
    let abs_delta = s.delta.unsigned_abs() as usize;
    let min_row = (s.width as usize).checked_mul(bpp)?.div_ceil(8);
    if abs_delta < min_row {
        return None;
    }
    let span = abs_delta
        .checked_mul(s.height as usize)
        .filter(|&n| n > 0 && n <= MAX_IMAGE_BYTES)?;
    if (s.bytes as usize) < span {
        return None;
    }
    let first_row = s.scan0 as isize;
    let last_row = first_row.checked_add((s.height as isize - 1).checked_mul(s.delta as isize)?)?;
    let lo = first_row.min(last_row);
    let hi = first_row.max(last_row).checked_add(min_row as isize)?;
    let base = s.bits as isize;
    let end = base.checked_add(s.bytes as isize)?;
    if lo < base || hi > end {
        return None;
    }
    if !guest_buffer(s.bits as *const u8, s.bytes as usize, write) {
        return None;
    }
    Some(s)
}

impl SurfObj {
    fn bounds(self) -> RectL {
        RectL {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        }
    }

    fn pixel_mask(self) -> u32 {
        match self.format {
            1 => 0x1,
            2 => 0xf,
            3 => 0xff,
            4 => 0xffff,
            5 => 0x00ff_ffff,
            6 => 0xffff_ffff,
            _ => 0,
        }
    }

    unsafe fn pixel_loc(self, x: i32, y: i32) -> (*mut u8, u32) {
        let row = (self.scan0 as *mut u8).offset(y as isize * self.delta as isize);
        let bit = x as usize * bpp_for_format(self.format).unwrap();
        (row.add(bit / 8), (bit % 8) as u32)
    }

    unsafe fn read_pixel(self, x: i32, y: i32) -> u32 {
        let (p, bit) = self.pixel_loc(x, y);
        match self.format {
            1 => u32::from((p.read() >> (7 - bit)) & 1),
            2 => u32::from((p.read() >> (4 - bit)) & 0xf),
            3 => u32::from(p.read()),
            4 => u32::from(p.cast::<u16>().read_unaligned()),
            5 => u32::from_le_bytes([p.read(), p.add(1).read(), p.add(2).read(), 0]),
            6 => p.cast::<u32>().read_unaligned(),
            _ => unreachable!(),
        }
    }

    unsafe fn write_pixel(self, x: i32, y: i32, color: u32) {
        let (p, bit) = self.pixel_loc(x, y);
        match self.format {
            1 | 2 => {
                let (shift, mask) = if self.format == 1 {
                    (7 - bit, 1u8)
                } else {
                    (4 - bit, 0xfu8)
                };
                p.write((p.read() & !(mask << shift)) | ((color as u8 & mask) << shift));
            }
            3 => p.write(color as u8),
            4 => p.cast::<u16>().write_unaligned(color as u16),
            5 => p.cast::<[u8; 3]>().write_unaligned([
                color as u8,
                (color >> 8) as u8,
                (color >> 16) as u8,
            ]),
            6 => p.cast::<u32>().write_unaligned(color),
            _ => unreachable!(),
        }
    }
}

fn apply_rop2(rop2: u8, dst: u32, pen: u32, mask: u32) -> Option<u32> {
    let out = match rop2 {
        1 => 0,                  // R2_BLACK
        2 => !(dst | pen),       // R2_NOTMERGEPEN
        3 => dst & !pen,         // R2_MASKNOTPEN
        4 => !pen,               // R2_NOTCOPYPEN
        5 => pen & !dst,         // R2_MASKPENNOT
        6 => !dst,               // R2_NOT
        7 => dst ^ pen,          // R2_XORPEN
        8 => !(dst & pen),       // R2_NOTMASKPEN
        9 => dst & pen,          // R2_MASKPEN
        10 => !(dst ^ pen),      // R2_NOTXORPEN
        11 => dst,               // R2_NOP
        12 => dst | !pen,        // R2_MERGENOTPEN
        13 => pen,               // R2_COPYPEN
        14 => pen | !dst,        // R2_MERGEPENNOT
        15 => dst | pen,         // R2_MERGEPEN
        16 => mask,              // R2_WHITE
        _ => return None,
    };
    Some(out & mask)
}

fn blend_gray16(format: u32, dst: u32, fg: u32, alpha: u32) -> u32 {
    if alpha == 0 {
        return dst;
    }
    if alpha >= 16 {
        return fg;
    }
    let inv = 16 - alpha;
    match format {
        5 | 6 => {
            let b = (((dst & 0xff) * inv + (fg & 0xff) * alpha + 8) >> 4) & 0xff;
            let g = ((((dst >> 8) & 0xff) * inv + ((fg >> 8) & 0xff) * alpha + 8) >> 4) & 0xff;
            let r = ((((dst >> 16) & 0xff) * inv + ((fg >> 16) & 0xff) * alpha + 8) >> 4) & 0xff;
            let a = if format == 6 { dst & 0xff00_0000 } else { 0 };
            a | (r << 16) | (g << 8) | b
        }
        4 => {
            // 16-bpp RGB565 blend.
            let b = (((dst & 0x1f) * inv + (fg & 0x1f) * alpha + 8) >> 4) & 0x1f;
            let g = ((((dst >> 5) & 0x3f) * inv + ((fg >> 5) & 0x3f) * alpha + 8) >> 4) & 0x3f;
            let r = ((((dst >> 11) & 0x1f) * inv + ((fg >> 11) & 0x1f) * alpha + 8) >> 4) & 0x1f;
            (r << 11) | (g << 5) | b
        }
        _ => {
            if alpha >= 8 {
                fg
            } else {
                dst
            }
        }
    }
}

unsafe fn clip_rect(pco: *const u8, bounds: RectL) -> Option<RectL> {
    if pco.is_null() {
        return Some(bounds);
    }
    let clip = read_struct::<ClipObj>(pco)?;
    match clip.complexity {
        DC_TRIVIAL => Some(bounds),
        DC_RECT if clip.bounds.valid() => Some(bounds.intersect(clip.bounds)),
        _ => None,
    }
}

unsafe fn fill_rect_rop2(dst: SurfObj, area: RectL, color: u32, rop2: u8) -> bool {
    if area.empty() {
        return false;
    }
    let mask = dst.pixel_mask();
    for y in area.top..area.bottom {
        for x in area.left..area.right {
            let prev = dst.read_pixel(x, y);
            let next = apply_rop2(rop2, prev, color, mask).unwrap();
            dst.write_pixel(x, y, next);
        }
    }
    true
}

/// WDK `EngTextOut` (`winddi.h`, `ntgdi.h`): renders opaque background
/// rectangle, glyph bitmaps from `STROBJ.pgp`, and optional null-terminated
/// extra rectangles onto a standard-format `SURFOBJ` bitmap.
pub unsafe extern "win64" fn NtGdiEngTextOut(
    pso: *mut u8,
    pstro: *const u8,
    pfo: *const u8,
    pco: *const u8,
    prcl_extra: *const u8,
    prcl_opaque: *const u8,
    pbo_fore: *const u8,
    pbo_opaque: *const u8,
    pptl_org: *const u8,
    mix: u32,
) -> BOOL {
    let Some(dst) = validate_bitmap_surf(pso, true) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(stro) = read_struct::<StrObj>(pstro) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if stro.c_glyphs as usize > MAX_GLYPHS_PER_CALL {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let fg_rop2 = (mix & 0xff) as u8;
    let bg_rop2_raw = ((mix >> 8) & 0xff) as u8;
    let bg_rop2 = if bg_rop2_raw == 0 {
        fg_rop2
    } else {
        bg_rop2_raw
    };
    if !(1..=16).contains(&fg_rop2) || !(1..=16).contains(&bg_rop2) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !pptl_org.is_null() && read_struct::<POINT>(pptl_org).is_none() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(clip) = clip_rect(pco, dst.bounds()) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let gray16 = if !pfo.is_null() {
        let Some(fo) = read_struct::<FontObj>(pfo) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        (fo.fl_font_type & FO_GRAY16) != 0
    } else {
        false
    };

    // Validate opaque rectangle and brush before mutating destination bits.
    let opaque_op = if !prcl_opaque.is_null() {
        let Some(rect) = read_struct::<RectL>(prcl_opaque) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        if !rect.valid() {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        let Some(bo) = read_struct::<BrushObj>(pbo_opaque) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        if bo.solid_color == NON_SOLID_COLOR {
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        }
        Some((rect.intersect(clip), bo.solid_color))
    } else {
        None
    };

    // Validate null-terminated extra rectangles before mutating destination.
    let mut extra_rects = Vec::new();
    if !prcl_extra.is_null() {
        let mut cursor = prcl_extra;
        loop {
            if extra_rects.len() >= MAX_EXTRA_RECTS {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            let Some(rect) = read_struct::<RectL>(cursor) else {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            };
            if rect.is_zero() {
                break;
            }
            if !rect.valid() {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            extra_rects.push(rect.intersect(clip));
            cursor = cursor.add(std::mem::size_of::<RectL>());
        }
    }

    // Validate foreground brush whenever glyphs or extra rectangles are drawn.
    let need_fore = stro.c_glyphs > 0 || !extra_rects.is_empty();
    let fg_color = if need_fore {
        let Some(bo) = read_struct::<BrushObj>(pbo_fore) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        if bo.solid_color == NON_SOLID_COLOR {
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        }
        bo.solid_color
    } else {
        0
    };

    // Validate all glyph descriptors and bitmaps up front so a bad pointer
    // never leaves half-drawn output.
    struct ValidGlyph {
        x0: i32,
        y0: i32,
        cx: i32,
        cy: i32,
        row_bytes: usize,
        bits_ptr: *const u8,
    }
    let mut glyphs = Vec::new();
    if stro.c_glyphs > 0 {
        if stro.pgp == 0 {
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return FALSE;
        }
        let pgp_base = stro.pgp as *const GlyphPos;
        if !guest_buffer(pgp_base, stro.c_glyphs as usize, false) {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        for i in 0..stro.c_glyphs as usize {
            let gp = pgp_base.add(i).read_unaligned();
            if gp.pgdf == 0 {
                crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
                return FALSE;
            }
            let Some(pgb) = read_struct::<usize>(gp.pgdf as *const u8) else {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            };
            if pgb == 0 {
                continue;
            }
            let Some(hdr) = read_struct::<GlyphBitsHeader>(pgb as *const u8) else {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            };
            if hdr.cx < 0 || hdr.cy < 0 {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            if hdr.cx == 0 || hdr.cy == 0 {
                continue;
            }
            let row_bytes = if gray16 {
                (hdr.cx as usize).div_ceil(2)
            } else {
                (hdr.cx as usize).div_ceil(8)
            };
            let Some(total) = row_bytes
                .checked_mul(hdr.cy as usize)
                .filter(|&n| n <= MAX_IMAGE_BYTES)
            else {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            };
            let bits_ptr = (pgb as *const u8).add(std::mem::size_of::<GlyphBitsHeader>());
            if !guest_buffer(bits_ptr, total, false) {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            let Some(x0) = gp.x.checked_add(hdr.origin_x) else {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            };
            let Some(y0) = gp.y.checked_add(hdr.origin_y) else {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            };
            glyphs.push(ValidGlyph {
                x0,
                y0,
                cx: hdr.cx,
                cy: hdr.cy,
                row_bytes,
                bits_ptr,
            });
        }
    }

    let mut mutated = false;
    let mask = dst.pixel_mask();

    // 1. Opaque background rectangle.
    if let Some((area, bg_color)) = opaque_op {
        if fill_rect_rop2(dst, area, bg_color, bg_rop2) {
            mutated = true;
        }
    }

    // 2. Glyph bitmaps.
    for g in glyphs {
        for gy in 0..g.cy {
            let dy = g.y0.wrapping_add(gy);
            if dy < clip.top || dy >= clip.bottom {
                continue;
            }
            let row = g.bits_ptr.add(gy as usize * g.row_bytes);
            for gx in 0..g.cx {
                let dx = g.x0.wrapping_add(gx);
                if dx < clip.left || dx >= clip.right {
                    continue;
                }
                if gray16 {
                    let byte = row.add(gx as usize / 2).read();
                    let nib = if (gx & 1) == 0 {
                        (byte >> 4) & 0xf
                    } else {
                        byte & 0xf
                    };
                    if nib == 0 {
                        continue;
                    }
                    let alpha = if nib == 15 { 16 } else { u32::from(nib) };
                    let prev = dst.read_pixel(dx, dy);
                    let blended = blend_gray16(dst.format, prev, fg_color, alpha);
                    let out = apply_rop2(fg_rop2, prev, blended, mask).unwrap();
                    dst.write_pixel(dx, dy, out);
                    mutated = true;
                } else {
                    let byte = row.add(gx as usize / 8).read();
                    let bit = (byte >> (7 - (gx as usize & 7))) & 1;
                    if bit != 0 {
                        let prev = dst.read_pixel(dx, dy);
                        let out = apply_rop2(fg_rop2, prev, fg_color, mask).unwrap();
                        dst.write_pixel(dx, dy, out);
                        mutated = true;
                    }
                }
            }
        }
    }

    // 3. Extra rectangles (e.g. underlines / strikeouts).
    for area in extra_rects {
        if fill_rect_rop2(dst, area, fg_color, fg_rop2) {
            mutated = true;
        }
    }

    if mutated {
        if !super::super::gdi_ext::engine::surface_mark_changed(pso) && dst.unique != 0 {
            let next = dst.unique.wrapping_add(1).max(1);
            std::ptr::addr_of_mut!((*pso.cast::<SurfObj>()).unique).write_unaligned(next);
        }
    }
    TRUE
}

/// WDK `EngMarkBandingSurface` (`winddi.h`, `ntgdi.h`): validates that `hsurf`
/// is a live `STYPE_BITMAP` surface created by `NtGdiEngCreateBitmap` and
/// marks it as a banding surface in `gdi_ext::engine`.
pub unsafe extern "win64" fn NtGdiEngMarkBandingSurface(hsurf: usize) -> BOOL {
    super::super::gdi_ext::engine::mark_banding_surface(hsurf)
}

/// `ntgdi.h` `NtGdiDoBanding(HDC, BOOL, POINTL*, PSIZE) -> BOOL`: advances
/// single-band full-page spooling on a live virtual printer DC with an active
/// `StartDoc` job.
pub unsafe extern "win64" fn NtGdiDoBanding(
    hdc: usize,
    b_start: BOOL,
    pptl: *mut POINT,
    psize: *mut SIZE,
) -> BOOL {
    if !guest_buffer(pptl, 1, true) || !guest_buffer(psize, 1, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some((x, y, cx, cy)) = gdi32::do_banding(hdc, b_start != FALSE) else {
        return FALSE;
    };
    pptl.write_unaligned(POINT { x, y });
    psize.write_unaligned(SIZE { cx, cy });
    TRUE
}

/// `ntgdi.h` / WDK `winddi.h` `NtGdiGetPerBandInfo(HDC, PERBANDINFO*) -> ULONG`:
/// queries current band dimensions and pixel resolution for a live virtual
/// printer DC, returning `1` (`> 0` per WDK `DrvQueryPerBandInfo`) or
/// `DDI_ERROR` (`0xFFFF_FFFF`) on failure.
pub unsafe extern "win64" fn NtGdiGetPerBandInfo(hdc: usize, ppbi: *mut PerBandInfo) -> u32 {
    if !guest_buffer(ppbi, 1, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return DDI_ERROR;
    }
    let Some((w, h)) = gdi32::per_band_info(hdc) else {
        return DDI_ERROR;
    };
    ppbi.write_unaligned(PerBandInfo {
        b_repeat_this_band: FALSE,
        szl_band: SIZE { cx: w, cy: h },
        ul_horz_res: w.max(0) as u32,
        ul_vert_res: h.max(0) as u32,
    });
    1
}
