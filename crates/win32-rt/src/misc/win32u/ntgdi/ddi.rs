//! Graphics engine DDI (`winddi.h`) `NtGdi*` syscalls:
//! - `BRUSHOBJ`: `NtGdiBRUSHOBJ_{pvAllocRbrush,pvGetRbrush,ulGetBrushColor,DeleteRbrush}`
//! - `XLATEOBJ`: `NtGdiXLATEOBJ_cGetPalette`
//! - `Eng`: `NtGdiEngComputeGlyphSet`, `NtGdiEngGradientFill`, `NtGdiEngPlgBlt`
//! - `PATHOBJ`: `NtGdiPATHOBJ_{vEnumStartClipLines,bEnumClipLines}`
//! - `STROBJ`: `NtGdiSTROBJ_{vEnumStart,bEnum,bEnumPositionsOnly,dwGetCodePage,bGetAdvanceWidths}`
//!
//! Win64 signatures and struct layouts follow mingw-w64 `ntgdi.h`/`winddi.h`
//! and Microsoft Learn WDK documentation.

use crate::kernel32::string::{GetACP, MultiByteToWideChar};
use crate::misc::gdi32::guest_buffer;
use crate::misc::win32u::{NtGdiPATHOBJ_bEnum, NtGdiPATHOBJ_vEnumStart};
use crate::types::{err, BOOL, FALSE, TRUE};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Mutex, MutexGuard, OnceLock};

const DDI_ERROR: i32 = -1; // 0xFFFF_FFFF
const MAX_RBRUSH_BYTES: usize = 16 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 256 * 1024 * 1024;
const MAX_GLYPHSETS: usize = 1024;
const MAX_CLIP_LINE_ENUMS: usize = 1024;
const MAX_STR_ENUMS: usize = 1024;
const MAX_SYNTH_GLYPH_BUFFERS: usize = 256;

const STYPE_BITMAP: u16 = 0;
const DC_TRIVIAL: u8 = 0;
const DC_RECT: u8 = 1;

const XO_TRIVIAL: u32 = 1;
const XO_TABLE: u32 = 2;
const XO_TO_MONO: u32 = 4;
const XO_HOST_ICM: u32 = 32;

const XO_SRCPALETTE: u32 = 1;
const XO_DESTPALETTE: u32 = 2;
const XO_SRCBITFIELDS: u32 = 4;
const XO_DESTBITFIELDS: u32 = 5;

const PAL_INDEXED: u16 = 1;
const PAL_RGB: u16 = 4;
const PAL_BGR: u16 = 8;

const GRADIENT_FILL_RECT_H: u32 = 0;
const GRADIENT_FILL_RECT_V: u32 = 1;
const GRADIENT_FILL_TRIANGLE: u32 = 2;

const PO_ENUM_AS_INTEGERS: u32 = 8;
const PD_CLOSEFIGURE: u32 = 8;
const GS_UNICODE_HANDLES: u32 = 1;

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
    fn intersect(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }
    fn width(self) -> Option<i32> {
        self.right.checked_sub(self.left).filter(|&v| v > 0)
    }
    fn height(self) -> Option<i32> {
        self.bottom.checked_sub(self.top).filter(|&v| v > 0)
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
const _: () = {
    assert!(std::mem::size_of::<BrushObj>() == 24);
    assert!(std::mem::offset_of!(BrushObj, pv_rbrush) == 8);
    assert!(std::mem::offset_of!(BrushObj, color_type) == 16);
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct XlateObj {
    unique: u32,
    flags: u32,
    src_type: u16,
    dst_type: u16,
    count: u32,
    table: usize,
}
const _: () = {
    assert!(std::mem::size_of::<XlateObj>() == 24);
    assert!(std::mem::offset_of!(XlateObj, table) == 16);
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct TriVertex {
    x: i32,
    y: i32,
    red: u16,
    green: u16,
    blue: u16,
    alpha: u16,
}
const _: () = assert!(std::mem::size_of::<TriVertex>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct GradientRect {
    upper_left: u32,
    lower_right: u32,
}
const _: () = assert!(std::mem::size_of::<GradientRect>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct GradientTriangle {
    v1: u32,
    v2: u32,
    v3: u32,
}
const _: () = assert!(std::mem::size_of::<GradientTriangle>() == 12);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct WcRun {
    wc_low: u16,
    c_glyphs: u16,
    _pad: u32,
    phg: usize,
}
const _: () = {
    assert!(std::mem::size_of::<WcRun>() == 16);
    assert!(std::mem::offset_of!(WcRun, phg) == 8);
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct FdGlyphSetHeader {
    cj_this: u32,
    fl_accel: u32,
    c_glyphs_supported: u32,
    c_runs: u32,
}
const _: () = assert!(std::mem::size_of::<FdGlyphSetHeader>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct PathData {
    flags: u32,
    count: u32,
    points: usize,
}
const _: () = assert!(std::mem::size_of::<PathData>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PointFix {
    x: i32,
    y: i32,
}
const _: () = assert!(std::mem::size_of::<PointFix>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Run {
    start: i32,
    stop: i32,
}
const _: () = assert!(std::mem::size_of::<Run>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ClipLine {
    ptfx_a: PointFix,
    ptfx_b: PointFix,
    style_state: i32,
    count: u32,
    run0: Run,
}
const _: () = {
    assert!(std::mem::size_of::<ClipLine>() == 32);
    assert!(std::mem::offset_of!(ClipLine, count) == 20);
    assert!(std::mem::offset_of!(ClipLine, run0) == 24);
};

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
    assert!(std::mem::offset_of!(StrObj, rcl_bk_ground) == 12);
    assert!(std::mem::offset_of!(StrObj, pgp) == 32);
    assert!(std::mem::offset_of!(StrObj, pwsz_org) == 40);
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PointQf {
    x: i64,
    y: i64,
}
const _: () = assert!(std::mem::size_of::<PointQf>() == 16);

fn bpp_for_format(format: u32) -> Option<usize> {
    [1, 4, 8, 16, 24, 32]
        .get(format.checked_sub(1)? as usize)
        .copied()
}

unsafe fn read_struct<T: Copy>(ptr: *const u8) -> Option<T> {
    let p = ptr.cast::<T>();
    guest_buffer(p, 1, false).then(|| p.read_unaligned())
}

/// Validate a caller-provided locked standard-format bitmap `SURFOBJ`.
unsafe fn validate_bitmap_surf(ptr: *const u8, write: bool) -> Option<SurfObj> {
    let s = read_struct::<SurfObj>(ptr)?;
    let bpp = bpp_for_format(s.format)?;
    if s.kind != STYPE_BITMAP || s.width <= 0 || s.height <= 0 || s.bits == 0 || s.scan0 == 0 {
        return None;
    }
    let abs_delta = s.delta.checked_abs()? as usize;
    let min_stride = (s.width as usize).checked_mul(bpp)?.div_ceil(8);
    if abs_delta < min_stride {
        return None;
    }
    let needed = abs_delta.checked_mul(s.height as usize)?;
    if needed > MAX_IMAGE_BYTES || (s.bytes as usize) < needed {
        return None;
    }
    // Verify scan0 sits within [bits, bits + bytes) for both top-down and bottom-up layouts.
    let expected_scan0 = if s.delta > 0 {
        s.bits
    } else {
        s.bits.checked_add(needed - abs_delta)?
    };
    if s.scan0 != expected_scan0 {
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

    unsafe fn pixel_addr(self, x: i32, y: i32) -> (*mut u8, u32) {
        debug_assert!((0..self.width).contains(&x) && (0..self.height).contains(&y));
        let row = (self.scan0 as *mut u8).offset(y as isize * self.delta as isize);
        let bit = x as usize * bpp_for_format(self.format).unwrap();
        (row.add(bit / 8), (bit % 8) as u32)
    }

    unsafe fn read_pixel(self, x: i32, y: i32) -> u32 {
        let (p, bit) = self.pixel_addr(x, y);
        match self.format {
            1 => u32::from((p.read() >> (7 - bit)) & 1),
            2 => u32::from((p.read() >> (4 - bit)) & 15),
            3 => u32::from(p.read()),
            4 => u32::from(p.cast::<u16>().read_unaligned()),
            5 => u32::from_le_bytes([p.read(), p.add(1).read(), p.add(2).read(), 0]),
            6 => p.cast::<u32>().read_unaligned(),
            _ => unreachable!(),
        }
    }

    unsafe fn write_pixel(self, x: i32, y: i32, color: u32) {
        let (p, bit) = self.pixel_addr(x, y);
        match self.format {
            1 | 2 => {
                let (shift, mask) = if self.format == 1 {
                    (7 - bit, 1u8)
                } else {
                    (4 - bit, 15u8)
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

    unsafe fn write_rgb(self, x: i32, y: i32, r: u8, g: u8, b: u8) {
        let encoded = match self.format {
            4 => {
                let r5 = u32::from(r >> 3);
                let g5 = u32::from(g >> 3);
                let b5 = u32::from(b >> 3);
                (r5 << 10) | (g5 << 5) | b5
            }
            5 | 6 => u32::from(b) | (u32::from(g) << 8) | (u32::from(r) << 16),
            _ => return,
        };
        self.write_pixel(x, y, encoded);
    }
}

unsafe fn bump_surface_uniq(ptr: *mut u8, s: SurfObj) {
    if s.unique != 0 && guest_buffer(ptr, std::mem::size_of::<SurfObj>(), true) {
        let next = s.unique.wrapping_add(1).max(1);
        ptr.add(std::mem::offset_of!(SurfObj, unique))
            .cast::<u32>()
            .write_unaligned(next);
    }
}

unsafe fn clip_rect(pco: *const u8, rect: RectL) -> Option<RectL> {
    if pco.is_null() {
        return Some(rect);
    }
    let c = read_struct::<ClipObj>(pco)?;
    match c.complexity {
        DC_TRIVIAL => Some(rect),
        DC_RECT if c.bounds.valid() => Some(rect.intersect(c.bounds)),
        _ => None,
    }
}

enum XlateTable {
    Direct,
    Indexed(Vec<u32>),
}

impl XlateTable {
    unsafe fn load(pxlo: *const u8) -> Option<Self> {
        if pxlo.is_null() {
            return Some(Self::Direct);
        }
        let obj = read_struct::<XlateObj>(pxlo)?;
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
        let mut entries = Vec::new();
        entries.try_reserve_exact(obj.count as usize).ok()?;
        for i in 0..obj.count as usize {
            entries.push(table.add(i).read_unaligned());
        }
        Some(Self::Indexed(entries))
    }

    fn map(&self, val: u32) -> Option<u32> {
        match self {
            Self::Direct => Some(val),
            Self::Indexed(entries) => entries.get(val as usize).copied(),
        }
    }
}

// ---------------------------------------------------------------------------
// BRUSHOBJ
// ---------------------------------------------------------------------------

fn rbrushes() -> MutexGuard<'static, HashMap<usize, Box<[u8]>>> {
    static ALL: OnceLock<Mutex<HashMap<usize, Box<[u8]>>>> = OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub unsafe extern "win64" fn NtGdiBRUSHOBJ_pvAllocRbrush(pbo: *mut u8, cj: u32) -> *mut c_void {
    if cj == 0
        || (cj as usize) > MAX_RBRUSH_BYTES
        || !guest_buffer(pbo, std::mem::size_of::<BrushObj>(), true)
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let mut vec = Vec::<u8>::new();
    if vec.try_reserve_exact(cj as usize).is_err() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    }
    vec.resize(cj as usize, 0);
    let mut boxed = vec.into_boxed_slice();
    let ptr = boxed.as_mut_ptr().cast::<c_void>();
    {
        let mut map = rbrushes();
        if map.try_reserve(1).is_err() {
            crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return null_mut();
        }
        map.insert(pbo as usize, boxed);
    }
    pbo.add(std::mem::offset_of!(BrushObj, pv_rbrush))
        .cast::<usize>()
        .write_unaligned(ptr as usize);
    ptr
}

pub unsafe extern "win64" fn NtGdiBRUSHOBJ_pvGetRbrush(pbo: *mut u8) -> *mut c_void {
    let Some(obj) = read_struct::<BrushObj>(pbo) else {
        return null_mut();
    };
    obj.pv_rbrush as *mut c_void
}

pub unsafe extern "win64" fn NtGdiBRUSHOBJ_ulGetBrushColor(pbo: *const u8) -> u32 {
    let Some(obj) = read_struct::<BrushObj>(pbo) else {
        return u32::MAX;
    };
    obj.solid_color
}

pub unsafe extern "win64" fn NtGdiBRUSHOBJ_DeleteRbrush(pbo: *mut u8, pbo_b: *mut u8) -> BOOL {
    if pbo.is_null() && pbo_b.is_null() {
        return FALSE;
    }
    let mut map = rbrushes();
    let mut freed = false;
    for target in [pbo, pbo_b] {
        if target.is_null() {
            continue;
        }
        if map.remove(&(target as usize)).is_some() {
            freed = true;
            if guest_buffer(target, std::mem::size_of::<BrushObj>(), true) {
                target
                    .add(std::mem::offset_of!(BrushObj, pv_rbrush))
                    .cast::<usize>()
                    .write_unaligned(0);
            }
        } else if let Some(obj) = read_struct::<BrushObj>(target) {
            if obj.pv_rbrush != 0 {
                if let Some(&key) = map
                    .iter()
                    .find(|(_, v)| v.as_ptr() as usize == obj.pv_rbrush)
                    .map(|(k, _)| k)
                {
                    map.remove(&key);
                    freed = true;
                    if guest_buffer(target, std::mem::size_of::<BrushObj>(), true) {
                        target
                            .add(std::mem::offset_of!(BrushObj, pv_rbrush))
                            .cast::<usize>()
                            .write_unaligned(0);
                    }
                }
            }
        }
    }
    BOOL::from(freed)
}

// ---------------------------------------------------------------------------
// XLATEOBJ
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NtGdiXLATEOBJ_cGetPalette(
    pxlo: *const u8,
    i_pal: u32,
    c_pal: u32,
    p_pal: *mut u32,
) -> u32 {
    let Some(obj) = read_struct::<XlateObj>(pxlo) else {
        return 0;
    };
    match i_pal {
        XO_SRCPALETTE | XO_DESTPALETTE => {
            let ty = if i_pal == XO_SRCPALETTE {
                obj.src_type
            } else {
                obj.dst_type
            };
            if ty != PAL_INDEXED
                && (obj.flags & XO_TABLE == 0 || obj.count == 0 || obj.table == 0)
            {
                return 0;
            }
            if obj.count == 0 || obj.count > 65536 || obj.table == 0 {
                return 0;
            }
            let src = obj.table as *const u32;
            if !guest_buffer(src, obj.count as usize, false) {
                return 0;
            }
            if p_pal.is_null() {
                return obj.count;
            }
            let n = (c_pal.min(obj.count)) as usize;
            if n == 0 || !guest_buffer(p_pal, n, true) {
                return 0;
            }
            for i in 0..n {
                p_pal.add(i).write_unaligned(src.add(i).read_unaligned());
            }
            n as u32
        }
        XO_SRCBITFIELDS | XO_DESTBITFIELDS => {
            let ty = if i_pal == XO_SRCBITFIELDS {
                obj.src_type
            } else {
                obj.dst_type
            };
            let masks = match ty {
                PAL_RGB => [0x0000_00ffu32, 0x0000_ff00, 0x00ff_0000],
                PAL_BGR => [0x00ff_0000u32, 0x0000_ff00, 0x0000_00ff],
                _ => return 0,
            };
            if p_pal.is_null() {
                return 3;
            }
            if c_pal < 3 || !guest_buffer(p_pal, 3, true) {
                return 0;
            }
            for (i, &m) in masks.iter().enumerate() {
                p_pal.add(i).write_unaligned(m);
            }
            3
        }
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// EngComputeGlyphSet
// ---------------------------------------------------------------------------

#[derive(Default)]
struct GlyphSetCache {
    seq: u64,
    entries: HashMap<(u32, i32, i32), (u64, Box<[u64]>)>,
}

fn glyphsets() -> MutexGuard<'static, GlyphSetCache> {
    static ALL: OnceLock<Mutex<GlyphSetCache>> = OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub unsafe extern "win64" fn NtGdiEngComputeGlyphSet(
    code_page: i32,
    first_char: i32,
    c_chars: i32,
) -> *mut u8 {
    if first_char < 0 || c_chars <= 0 || first_char.saturating_add(c_chars) > 256 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let cp = if code_page <= 0 {
        GetACP()
    } else {
        code_page as u32
    };
    let key = (cp, first_char, c_chars);
    {
        let mut cache = glyphsets();
        let next = cache.seq.wrapping_add(1);
        let hit = cache.entries.get_mut(&key).map(|(last_used, existing)| {
            *last_used = next;
            existing.as_mut_ptr().cast::<u8>()
        });
        if let Some(ptr) = hit {
            cache.seq = next;
            return ptr;
        }
    }
    let mut unicodes = Vec::with_capacity(c_chars as usize);
    for ch in first_char..(first_char + c_chars) {
        let byte = ch as u8;
        let mut out = [0u16; 2];
        let written = MultiByteToWideChar(cp, 0, &byte, 1, out.as_mut_ptr(), 2);
        if written == 1 {
            unicodes.push(out[0]);
        }
    }
    if unicodes.is_empty() {
        return null_mut();
    }
    unicodes.sort_unstable();
    unicodes.dedup();

    let mut runs: Vec<(u16, u16)> = Vec::new();
    let mut start = unicodes[0];
    let mut len = 1u16;
    for &u in &unicodes[1..] {
        if u32::from(u) == u32::from(start) + u32::from(len) && len < u16::MAX {
            len += 1;
        } else {
            runs.push((start, len));
            start = u;
            len = 1;
        }
    }
    runs.push((start, len));

    let total_bytes = std::mem::size_of::<FdGlyphSetHeader>()
        + runs.len() * std::mem::size_of::<WcRun>();
    let words = total_bytes.div_ceil(8);
    let mut storage = Vec::<u64>::new();
    if storage.try_reserve_exact(words).is_err() {
        return null_mut();
    }
    storage.resize(words, 0);
    let mut boxed = storage.into_boxed_slice();
    let base = boxed.as_mut_ptr().cast::<u8>();
    base.cast::<FdGlyphSetHeader>().write_unaligned(FdGlyphSetHeader {
        cj_this: total_bytes as u32,
        fl_accel: GS_UNICODE_HANDLES,
        c_glyphs_supported: unicodes.len() as u32,
        c_runs: runs.len() as u32,
    });
    let run_ptr = base
        .add(std::mem::size_of::<FdGlyphSetHeader>())
        .cast::<WcRun>();
    for (i, &(wc_low, c_glyphs)) in runs.iter().enumerate() {
        run_ptr.add(i).write_unaligned(WcRun {
            wc_low,
            c_glyphs,
            _pad: 0,
            phg: 0,
        });
    }
    let mut cache = glyphsets();
    cache.seq = cache.seq.wrapping_add(1);
    let now = cache.seq;
    if let Some((last_used, existing)) = cache.entries.get_mut(&key) {
        *last_used = now;
        return existing.as_mut_ptr().cast::<u8>();
    }
    if cache.entries.len() >= MAX_GLYPHSETS {
        if let Some(evict_key) = cache
            .entries
            .iter()
            .min_by_key(|(_, (used, _))| *used)
            .map(|(&k, _)| k)
        {
            cache.entries.remove(&evict_key);
        }
    }
    cache.entries.insert(key, (now, boxed));
    base
}

// ---------------------------------------------------------------------------
// EngGradientFill
// ---------------------------------------------------------------------------

fn lerp_channel(c0: u16, c1: u16, num: i64, den: i64) -> u8 {
    let v0 = i64::from(c0 >> 8);
    let v1 = i64::from(c1 >> 8);
    let val = v0 + ((v1 - v0) * num) / den;
    val.clamp(0, 255) as u8
}

fn edge_fn(ax: i64, ay: i64, bx: i64, by: i64, px: i64, py: i64) -> i64 {
    (px - ax) * (by - ay) - (py - ay) * (bx - ax)
}

pub unsafe extern "win64" fn NtGdiEngGradientFill(
    pso_dest: *mut u8,
    pco: *const u8,
    pxlo: *const u8,
    p_vertex: *const u8,
    n_vertex: u32,
    p_mesh: *const u8,
    n_mesh: u32,
    prcl_extents: *const u8,
    _pptl_dither_org: *const u8,
    ul_mode: u32,
) -> BOOL {
    if !matches!(
        ul_mode,
        GRADIENT_FILL_RECT_H | GRADIENT_FILL_RECT_V | GRADIENT_FILL_TRIANGLE
    ) {
        return FALSE;
    }
    let Some(dst) = validate_bitmap_surf(pso_dest, true) else {
        return FALSE;
    };
    if !matches!(dst.format, 4 | 5 | 6) {
        return FALSE;
    }
    let Some(extents) = read_struct::<RectL>(prcl_extents) else {
        return FALSE;
    };
    if !extents.valid() {
        return FALSE;
    }
    let Some(clip) = clip_rect(pco, dst.bounds().intersect(extents)) else {
        return FALSE;
    };
    if !pxlo.is_null() {
        let Some(xlate) = read_struct::<XlateObj>(pxlo) else {
            return FALSE;
        };
        if xlate.flags & XO_TRIVIAL == 0 {
            return FALSE;
        }
    }
    if n_vertex == 0 || n_mesh == 0 {
        return TRUE;
    }
    if n_vertex > 65536 || n_mesh > 65536 {
        return FALSE;
    }
    let verts_ptr = p_vertex.cast::<TriVertex>();
    if !guest_buffer(verts_ptr, n_vertex as usize, false) {
        return FALSE;
    }
    let mut verts = Vec::with_capacity(n_vertex as usize);
    for i in 0..n_vertex as usize {
        verts.push(verts_ptr.add(i).read_unaligned());
    }
    let mut drew = false;
    match ul_mode {
        GRADIENT_FILL_RECT_H | GRADIENT_FILL_RECT_V => {
            let mesh_ptr = p_mesh.cast::<GradientRect>();
            if !guest_buffer(mesh_ptr, n_mesh as usize, false) {
                return FALSE;
            }
            let mut rects = Vec::with_capacity(n_mesh as usize);
            for i in 0..n_mesh as usize {
                let r = mesh_ptr.add(i).read_unaligned();
                if r.upper_left >= n_vertex || r.lower_right >= n_vertex {
                    return FALSE;
                }
                rects.push(r);
            }
            if clip.empty() {
                return TRUE;
            }
            for r in rects {
                let mut v0 = verts[r.upper_left as usize];
                let mut v1 = verts[r.lower_right as usize];
                if v0.x == v1.x || v0.y == v1.y {
                    continue;
                }
                if v0.x > v1.x {
                    std::mem::swap(&mut v0.x, &mut v1.x);
                    if ul_mode == GRADIENT_FILL_RECT_H {
                        std::mem::swap(&mut v0.red, &mut v1.red);
                        std::mem::swap(&mut v0.green, &mut v1.green);
                        std::mem::swap(&mut v0.blue, &mut v1.blue);
                    }
                }
                if v0.y > v1.y {
                    std::mem::swap(&mut v0.y, &mut v1.y);
                    if ul_mode == GRADIENT_FILL_RECT_V {
                        std::mem::swap(&mut v0.red, &mut v1.red);
                        std::mem::swap(&mut v0.green, &mut v1.green);
                        std::mem::swap(&mut v0.blue, &mut v1.blue);
                    }
                }
                let area = clip.intersect(RectL {
                    left: v0.x,
                    top: v0.y,
                    right: v1.x,
                    bottom: v1.y,
                });
                if area.empty() {
                    continue;
                }
                let span_x = i64::from(v1.x) - i64::from(v0.x);
                let span_y = i64::from(v1.y) - i64::from(v0.y);
                for y in area.top..area.bottom {
                    for x in area.left..area.right {
                        let (num, den) = if ul_mode == GRADIENT_FILL_RECT_H {
                            (i64::from(x) - i64::from(v0.x), span_x)
                        } else {
                            (i64::from(y) - i64::from(v0.y), span_y)
                        };
                        let cr = lerp_channel(v0.red, v1.red, num, den);
                        let cg = lerp_channel(v0.green, v1.green, num, den);
                        let cb = lerp_channel(v0.blue, v1.blue, num, den);
                        dst.write_rgb(x, y, cr, cg, cb);
                    }
                }
                drew = true;
            }
        }
        GRADIENT_FILL_TRIANGLE => {
            let mesh_ptr = p_mesh.cast::<GradientTriangle>();
            if !guest_buffer(mesh_ptr, n_mesh as usize, false) {
                return FALSE;
            }
            let mut tris = Vec::with_capacity(n_mesh as usize);
            for i in 0..n_mesh as usize {
                let t = mesh_ptr.add(i).read_unaligned();
                if t.v1 >= n_vertex || t.v2 >= n_vertex || t.v3 >= n_vertex {
                    return FALSE;
                }
                tris.push(t);
            }
            if clip.empty() {
                return TRUE;
            }
            for t in tris {
                let a = verts[t.v1 as usize];
                let b = verts[t.v2 as usize];
                let c = verts[t.v3 as usize];
                let area2 = edge_fn(
                    i64::from(a.x),
                    i64::from(a.y),
                    i64::from(b.x),
                    i64::from(b.y),
                    i64::from(c.x),
                    i64::from(c.y),
                );
                if area2 == 0 {
                    continue;
                }
                let bbox = clip.intersect(RectL {
                    left: a.x.min(b.x).min(c.x),
                    top: a.y.min(b.y).min(c.y),
                    right: a.x.max(b.x).max(c.x),
                    bottom: a.y.max(b.y).max(c.y),
                });
                if bbox.empty() {
                    continue;
                }
                let (v0, v1, v2, denom) = if area2 > 0 {
                    (a, b, c, area2)
                } else {
                    (a, c, b, -area2)
                };
                for y in bbox.top..bbox.bottom {
                    for x in bbox.left..bbox.right {
                        let px = i64::from(x);
                        let py = i64::from(y);
                        let w0 = edge_fn(
                            i64::from(v1.x),
                            i64::from(v1.y),
                            i64::from(v2.x),
                            i64::from(v2.y),
                            px,
                            py,
                        );
                        let w1 = edge_fn(
                            i64::from(v2.x),
                            i64::from(v2.y),
                            i64::from(v0.x),
                            i64::from(v0.y),
                            px,
                            py,
                        );
                        let w2 = edge_fn(
                            i64::from(v0.x),
                            i64::from(v0.y),
                            i64::from(v1.x),
                            i64::from(v1.y),
                            px,
                            py,
                        );
                        if w0 >= 0 && w1 >= 0 && w2 >= 0 {
                            let mix = |c0: u16, c1: u16, c2: u16| -> u8 {
                                let num = i64::from(c0 >> 8) * w0
                                    + i64::from(c1 >> 8) * w1
                                    + i64::from(c2 >> 8) * w2;
                                (num / denom).clamp(0, 255) as u8
                            };
                            dst.write_rgb(
                                x,
                                y,
                                mix(v0.red, v1.red, v2.red),
                                mix(v0.green, v1.green, v2.green),
                                mix(v0.blue, v1.blue, v2.blue),
                            );
                            drew = true;
                        }
                    }
                }
            }
        }
        _ => unreachable!(),
    }
    if drew {
        bump_surface_uniq(pso_dest, dst);
    }
    TRUE
}

// ---------------------------------------------------------------------------
// EngPlgBlt
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NtGdiEngPlgBlt(
    pso_trg: *mut u8,
    pso_src: *const u8,
    pso_msk: *const u8,
    pco: *const u8,
    pxlo: *const u8,
    pca: *const u8,
    _pptl_brush_org: *const u8,
    pptfx_dest: *const u8,
    prcl_src: *const u8,
    pptl_mask: *const u8,
    i_mode: u32,
) -> BOOL {
    if !pca.is_null() || !matches!(i_mode, 1..=3) {
        return FALSE;
    }
    let Some(dst) = validate_bitmap_surf(pso_trg, true) else {
        return FALSE;
    };
    let Some(src) = validate_bitmap_surf(pso_src, false) else {
        return FALSE;
    };
    let Some(src_rect) = read_struct::<RectL>(prcl_src) else {
        return FALSE;
    };
    let (Some(sw), Some(sh)) = (src_rect.width(), src_rect.height()) else {
        return FALSE;
    };
    if src_rect.left < 0
        || src_rect.top < 0
        || src_rect.right > src.width
        || src_rect.bottom > src.height
    {
        return FALSE;
    }
    let Some(xlate) = XlateTable::load(pxlo) else {
        return FALSE;
    };
    if matches!(xlate, XlateTable::Direct) && src.format != dst.format {
        return FALSE;
    }
    let mask = if !pso_msk.is_null() {
        let Some(m) = validate_bitmap_surf(pso_msk, false) else {
            return FALSE;
        };
        let Some([mx, my]) = read_struct::<[i32; 2]>(pptl_mask) else {
            return FALSE;
        };
        if m.format != 1
            || mx < 0
            || my < 0
            || mx.checked_add(sw).is_none_or(|r| r > m.width)
            || my.checked_add(sh).is_none_or(|b| b > m.height)
        {
            return FALSE;
        }
        Some((m, mx, my))
    } else {
        None
    };
    let Some([a, b, c]) = read_struct::<[PointFix; 3]>(pptfx_dest) else {
        return FALSE;
    };
    let Some(clip) = clip_rect(pco, dst.bounds()) else {
        return FALSE;
    };
    // Parallelogram vertices in floating-point device pixels (28.4 fixed-point / 16).
    let (ax, ay) = (f64::from(a.x) / 16.0, f64::from(a.y) / 16.0);
    let (ux, uy) = (f64::from(b.x) / 16.0 - ax, f64::from(b.y) / 16.0 - ay);
    let (vx, vy) = (f64::from(c.x) / 16.0 - ax, f64::from(c.y) / 16.0 - ay);
    let det = ux * vy - uy * vx;
    if det.abs() < 1e-9 {
        // Degenerate zero-area parallelogram writes zero pixels.
        return TRUE;
    }
    let dx_d = ax + ux + vx;
    let dy_d = ay + uy + vy;
    let min_x = ax.min(ax + ux).min(ax + vx).min(dx_d).floor() as i32;
    let min_y = ay.min(ay + uy).min(ay + vy).min(dy_d).floor() as i32;
    let max_x = ax.max(ax + ux).max(ax + vx).max(dx_d).ceil() as i32;
    let max_y = ay.max(ay + uy).max(ay + vy).max(dy_d).ceil() as i32;
    let area = clip.intersect(RectL {
        left: min_x,
        top: min_y,
        right: max_x,
        bottom: max_y,
    });
    if area.empty() {
        return TRUE;
    }
    let (Some(aw), Some(ah)) = (area.width(), area.height()) else {
        return TRUE;
    };
    let total = match (aw as usize).checked_mul(ah as usize) {
        Some(n) if n <= MAX_IMAGE_BYTES / 4 => n,
        _ => return FALSE,
    };
    let mut staged: Vec<Option<u32>> = Vec::new();
    if staged.try_reserve_exact(total).is_err() {
        return FALSE;
    }
    let mut drew = false;
    for y in area.top..area.bottom {
        let py = f64::from(y) + 0.5 - ay;
        for x in area.left..area.right {
            let px = f64::from(x) + 0.5 - ax;
            let u = (px * vy - py * vx) / det;
            let v = (ux * py - uy * px) / det;
            if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                let sx = ((u * f64::from(sw)).floor() as i32).clamp(0, sw - 1);
                let sy = ((v * f64::from(sh)).floor() as i32).clamp(0, sh - 1);
                if let Some((m, mx, my)) = mask {
                    if m.read_pixel(mx + sx, my + sy) == 0 {
                        staged.push(None);
                        continue;
                    }
                }
                let raw = src.read_pixel(src_rect.left + sx, src_rect.top + sy);
                let Some(mapped) = xlate.map(raw) else {
                    return FALSE;
                };
                staged.push(Some(mapped));
                drew = true;
            } else {
                staged.push(None);
            }
        }
    }
    if drew {
        for (y, row) in (area.top..area.bottom).zip(staged.chunks_exact(aw as usize)) {
            for (x, &pixel) in (area.left..area.right).zip(row) {
                if let Some(color) = pixel {
                    dst.write_pixel(x, y, color);
                }
            }
        }
        bump_surface_uniq(pso_trg, dst);
    }
    TRUE
}

// ---------------------------------------------------------------------------
// PATHOBJ clip-line enumeration (integrates with gdi_ext::NtGdiPATHOBJ_bEnum)
// ---------------------------------------------------------------------------

struct ClipLineEnum {
    lines: Vec<ClipLine>,
    index: usize,
}

#[derive(Default)]
struct ClipLineTable {
    seq: u64,
    entries: HashMap<usize, (u64, ClipLineEnum)>,
}

fn clip_line_enums() -> MutexGuard<'static, ClipLineTable> {
    static ALL: OnceLock<Mutex<ClipLineTable>> = OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn clip_segment_to_rect(a: PointFix, b: PointFix, clip: RectL) -> Option<ClipLine> {
    if clip.empty() || a == b {
        return None;
    }
    let ax = f64::from(a.x) / 16.0;
    let ay = f64::from(a.y) / 16.0;
    let bx = f64::from(b.x) / 16.0;
    let by = f64::from(b.y) / 16.0;
    let dx = bx - ax;
    let dy = by - ay;
    // Liang-Barsky against [clip.left, clip.right] x [clip.top, clip.bottom].
    let mut t0 = 0.0f64;
    let mut t1 = 1.0f64;
    let tests = [
        (-dx, ax - f64::from(clip.left)),
        (dx, f64::from(clip.right) - ax),
        (-dy, ay - f64::from(clip.top)),
        (dy, f64::from(clip.bottom) - ay),
    ];
    for (p, q) in tests {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                t0 = t0.max(r);
            } else {
                if r < t0 {
                    return None;
                }
                t1 = t1.min(r);
            }
        }
    }
    if t0 >= t1 {
        return None;
    }
    let major_len = dx.abs().max(dy.abs());
    let start = (t0 * major_len).floor() as i32;
    let stop = (t1 * major_len).ceil() as i32;
    if start >= stop {
        return None;
    }
    Some(ClipLine {
        ptfx_a: a,
        ptfx_b: b,
        style_state: 0,
        count: 1,
        run0: Run { start, stop },
    })
}

pub unsafe extern "win64" fn NtGdiPATHOBJ_vEnumStartClipLines(
    ppo: *mut u8,
    pco: *const u8,
    pso: *const u8,
    _pla: *const u8,
) {
    if ppo.is_null() || !guest_buffer(ppo, 8, false) {
        return;
    }
    let surf_bounds = if !pso.is_null() {
        read_struct::<SurfObj>(pso)
            .filter(|s| s.width > 0 && s.height > 0)
            .map(SurfObj::bounds)
    } else {
        None
    };
    let clip_bounds = if let Some(sb) = surf_bounds {
        clip_rect(pco, sb)
    } else if !pco.is_null() {
        read_struct::<ClipObj>(pco).and_then(|c| match c.complexity {
            DC_RECT if c.bounds.valid() => Some(c.bounds),
            DC_TRIVIAL => Some(RectL {
                left: i32::MIN / 32,
                top: i32::MIN / 32,
                right: i32::MAX / 32,
                bottom: i32::MAX / 32,
            }),
            _ => None,
        })
    } else {
        Some(RectL {
            left: i32::MIN / 32,
            top: i32::MIN / 32,
            right: i32::MAX / 32,
            bottom: i32::MAX / 32,
        })
    };
    let Some(bounds) = clip_bounds else {
        clip_line_enums().entries.remove(&(ppo as usize));
        return;
    };
    let path_flags = ppo.cast::<u32>().read_unaligned();
    let scale = if path_flags & PO_ENUM_AS_INTEGERS != 0 {
        16
    } else {
        1
    };
    NtGdiPATHOBJ_vEnumStart(ppo);
    let mut lines = Vec::new();
    loop {
        let mut pd = PathData::default();
        let more = NtGdiPATHOBJ_bEnum(ppo, std::ptr::from_mut(&mut pd).cast());
        if pd.count >= 2 && pd.points != 0 {
            let pts_ptr = pd.points as *const [i32; 2];
            if guest_buffer(pts_ptr, pd.count as usize, false) {
                let n = pd.count as usize;
                let closed = pd.flags & PD_CLOSEFIGURE != 0;
                let edges = if closed { n } else { n - 1 };
                for i in 0..edges {
                    let p0 = pts_ptr.add(i).read_unaligned();
                    let p1 = pts_ptr.add((i + 1) % n).read_unaligned();
                    let a = PointFix {
                        x: p0[0].saturating_mul(scale),
                        y: p0[1].saturating_mul(scale),
                    };
                    let b = PointFix {
                        x: p1[0].saturating_mul(scale),
                        y: p1[1].saturating_mul(scale),
                    };
                    if let Some(cl) = clip_segment_to_rect(a, b, bounds) {
                        lines.push(cl);
                    }
                }
            }
        }
        if more == FALSE {
            break;
        }
    }
    let mut table = clip_line_enums();
    let key = ppo as usize;
    if lines.is_empty() {
        table.entries.remove(&key);
        return;
    }
    table.seq = table.seq.wrapping_add(1);
    let now = table.seq;
    if !table.entries.contains_key(&key) && table.entries.len() >= MAX_CLIP_LINE_ENUMS {
        if let Some(evict_key) = table
            .entries
            .iter()
            .min_by_key(|(_, (used, _))| *used)
            .map(|(&k, _)| k)
        {
            table.entries.remove(&evict_key);
        }
    }
    table.entries.insert(key, (now, ClipLineEnum { lines, index: 0 }));
}

pub unsafe extern "win64" fn NtGdiPATHOBJ_bEnumClipLines(
    ppo: *mut u8,
    cb: u32,
    pcl: *mut u8,
) -> BOOL {
    if (cb as usize) < std::mem::size_of::<ClipLine>()
        || !guest_buffer(pcl, std::mem::size_of::<ClipLine>(), true)
    {
        return FALSE;
    }
    let mut table = clip_line_enums();
    let key = ppo as usize;
    let next_line = if let Some((_, state)) = table.entries.get_mut(&key) {
        if state.index < state.lines.len() {
            let line = state.lines[state.index];
            state.index += 1;
            Some((line, state.index < state.lines.len()))
        } else {
            None
        }
    } else {
        None
    };
    let Some((line, more)) = next_line else {
        table.entries.remove(&key);
        pcl.cast::<ClipLine>().write_unaligned(ClipLine::default());
        return FALSE;
    };
    if !more {
        table.entries.remove(&key);
    }
    pcl.cast::<ClipLine>().write_unaligned(line);
    BOOL::from(more)
}

// ---------------------------------------------------------------------------
// STROBJ
// ---------------------------------------------------------------------------

#[derive(Default)]
struct StrEnumTable {
    seq: u64,
    cursors: HashMap<usize, (u64, bool)>,
    /// Pointer-stable immutable buffers returned by `NtGdiSTROBJ_bEnumPositionsOnly`
    /// when synthesizing positions from `pwszOrg`. Bounded so old buffers are
    /// reclaimed without mutating or reallocating active caller pointers.
    synth_ring: VecDeque<Box<[GlyphPos]>>,
}

impl StrEnumTable {
    fn set_cursor(&mut self, key: usize, exhausted: bool) {
        self.seq = self.seq.wrapping_add(1);
        let now = self.seq;
        if let Some(entry) = self.cursors.get_mut(&key) {
            *entry = (now, exhausted);
            return;
        }
        if self.cursors.len() >= MAX_STR_ENUMS {
            if let Some(evict_key) = self
                .cursors
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(&k, _)| k)
            {
                self.cursors.remove(&evict_key);
            }
        }
        self.cursors.insert(key, (now, exhausted));
    }

    fn is_exhausted(&self, key: usize) -> bool {
        self.cursors.get(&key).is_some_and(|&(_, exhausted)| exhausted)
    }

    fn push_synth(&mut self, buf: Box<[GlyphPos]>) -> *mut u8 {
        let ptr = buf.as_ptr() as *mut u8;
        if self.synth_ring.len() >= MAX_SYNTH_GLYPH_BUFFERS {
            self.synth_ring.pop_front();
        }
        self.synth_ring.push_back(buf);
        ptr
    }
}

fn str_enums() -> MutexGuard<'static, StrEnumTable> {
    static ALL: OnceLock<Mutex<StrEnumTable>> = OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub unsafe extern "win64" fn NtGdiSTROBJ_vEnumStart(pstro: *mut u8) {
    if pstro.is_null() {
        return;
    }
    str_enums().set_cursor(pstro as usize, false);
}

unsafe fn strobj_enum_impl(
    pstro: *mut u8,
    pc: *mut u32,
    ppgpos: *mut *mut u8,
    positions_only: bool,
) -> BOOL {
    let Some(obj) = read_struct::<StrObj>(pstro) else {
        return DDI_ERROR;
    };
    if !guest_buffer(pc, 1, true) || !guest_buffer(ppgpos, 1, true) {
        return DDI_ERROR;
    }
    let key = pstro as usize;
    let mut table = str_enums();
    if table.is_exhausted(key) || obj.c_glyphs == 0 {
        pc.write_unaligned(0);
        ppgpos.write_unaligned(null_mut());
        table.set_cursor(key, true);
        return FALSE;
    }
    if obj.c_glyphs > 65536 {
        return DDI_ERROR;
    }
    if obj.pgp != 0 {
        let gp = obj.pgp as *const GlyphPos;
        if !guest_buffer(gp, obj.c_glyphs as usize, false) {
            return DDI_ERROR;
        }
        if !positions_only {
            // WDK STROBJ_bEnum callers dereference GLYPHPOS::pgdf (GLYPHDEF*);
            // never return entries with a NULL pgdf.
            for i in 0..obj.c_glyphs as usize {
                if gp.add(i).read_unaligned().pgdf == 0 {
                    return DDI_ERROR;
                }
            }
        }
        pc.write_unaligned(obj.c_glyphs);
        ppgpos.write_unaligned(obj.pgp as *mut u8);
        table.set_cursor(key, true);
        return FALSE;
    }
    if !positions_only {
        // Without a pre-populated pgp containing realized GLYPHDEF pointers,
        // NtGdiSTROBJ_bEnum cannot fabricate valid glyph definitions.
        return DDI_ERROR;
    }
    if obj.pwsz_org == 0 {
        return DDI_ERROR;
    }
    let wide = obj.pwsz_org as *const u16;
    if !guest_buffer(wide, obj.c_glyphs as usize, false) {
        return DDI_ERROR;
    }
    let mut synth = Vec::<GlyphPos>::new();
    if synth.try_reserve_exact(obj.c_glyphs as usize).is_err() {
        return DDI_ERROR;
    }
    let step = obj.ul_char_inc as i32;
    for i in 0..obj.c_glyphs as usize {
        let ch = wide.add(i).read_unaligned();
        synth.push(GlyphPos {
            hg: u32::from(ch),
            _pad: 0,
            pgdf: 0,
            x: obj
                .rcl_bk_ground
                .left
                .saturating_add((i as i32).saturating_mul(step)),
            y: obj.rcl_bk_ground.top,
        });
    }
    let ptr = table.push_synth(synth.into_boxed_slice());
    pc.write_unaligned(obj.c_glyphs);
    ppgpos.write_unaligned(ptr);
    table.set_cursor(key, true);
    FALSE
}

pub unsafe extern "win64" fn NtGdiSTROBJ_bEnum(
    pstro: *mut u8,
    pc: *mut u32,
    ppgpos: *mut *mut u8,
) -> BOOL {
    strobj_enum_impl(pstro, pc, ppgpos, false)
}

pub unsafe extern "win64" fn NtGdiSTROBJ_bEnumPositionsOnly(
    pstro: *mut u8,
    pc: *mut u32,
    ppgpos: *mut *mut u8,
) -> BOOL {
    strobj_enum_impl(pstro, pc, ppgpos, true)
}

pub unsafe extern "win64" fn NtGdiSTROBJ_dwGetCodePage(pstro: *const u8) -> u32 {
    if read_struct::<StrObj>(pstro).is_none() {
        return 0;
    }
    GetACP()
}

pub unsafe extern "win64" fn NtGdiSTROBJ_bGetAdvanceWidths(
    pstro: *mut u8,
    i_first: u32,
    c: u32,
    pptq_d: *mut u8,
) -> BOOL {
    let Some(obj) = read_struct::<StrObj>(pstro) else {
        return FALSE;
    };
    let Some(end) = i_first.checked_add(c) else {
        return FALSE;
    };
    if end > obj.c_glyphs {
        return FALSE;
    }
    if c == 0 {
        return TRUE;
    }
    let out = pptq_d.cast::<PointQf>();
    if !guest_buffer(out, c as usize, true) {
        return FALSE;
    }
    if obj.ul_char_inc != 0 {
        let adv = PointQf {
            x: i64::from(obj.ul_char_inc) << 28,
            y: 0,
        };
        for i in 0..c as usize {
            out.add(i).write_unaligned(adv);
        }
        return TRUE;
    }
    if obj.pgp == 0 || !guest_buffer(obj.pgp as *const GlyphPos, obj.c_glyphs as usize, false) {
        return FALSE;
    }
    let gp = obj.pgp as *const GlyphPos;
    for idx in 0..c as usize {
        let gi = i_first as usize + idx;
        let cur = gp.add(gi).read_unaligned();
        let (dx, dy) = if gi + 1 < obj.c_glyphs as usize {
            let next = gp.add(gi + 1).read_unaligned();
            (
                i64::from(next.x) - i64::from(cur.x),
                i64::from(next.y) - i64::from(cur.y),
            )
        } else {
            (
                (i64::from(obj.rcl_bk_ground.right) - i64::from(cur.x)).max(0),
                0,
            )
        };
        out.add(idx).write_unaligned(PointQf {
            x: dx << 28,
            y: dy << 28,
        });
    }
    TRUE
}
