//! WDK `FONTOBJ` and `XFORMOBJ` `NtGdi*` syscalls (`winddi.h`, `ntgdi.h`):
//! - `NtGdiFONTOBJ_vGetInfo`
//! - `NtGdiFONTOBJ_pxoGetXform`
//! - `NtGdiXFORMOBJ_iGetXform`
//! - `NtGdiXFORMOBJ_bApplyXform`
//! - `NtGdiFONTOBJ_pvTrueTypeFontFile`
//! - `NtGdiFONTOBJ_cGetAllGlyphHandles`
//! - `NtGdiFONTOBJ_pfdg`
//! - `NtGdiFONTOBJ_pifi`
//! - `NtGdiFONTOBJ_pQueryGlyphAttrs`
//! - `NtGdiFONTOBJ_cGetGlyphs`
//!
//! Win64 signatures and struct layouts follow mingw-w64 `ntgdi.h` (lines 399–408),
//! WDK `winddi.h` (`FONTOBJ`, `FONTINFO`, `XFORMOBJ`, `XFORML`, `FD_GLYPHSET`,
//! `WCRUN`, `IFIMETRICS`, `FD_GLYPHATTR`, `GLYPHDATA`, `GLYPHBITS`), and
//! Microsoft Learn WDK documentation. Every font query resolves a real SFNT
//! realization from `gdi32::realized_font_snapshot` and parses its actual
//! OpenType tables and CoreText glyph outlines/bitmaps.

use crate::misc::gdi32::{self, guest_buffer, RealizedFontSnapshot};
use crate::misc::win32u::gdi_ext;
use crate::types::{err, BOOL, FALSE, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

const DDI_ERROR: u32 = u32::MAX;
const FO_OUTLINE_CAPABLE: u32 = 2;
const FO_VERT_FACE: u32 = 0x0080_0000;
const FO_ATTR_MODE_ROTATE: u32 = 1;
const FO_GLYPHBITS: u32 = 1;
const FO_PATHOBJ: u32 = 2;

const FM_INFO_TECH_TRUETYPE: u32 = 0x0000_0001;
const FM_INFO_ARB_XFORMS: u32 = 0x0000_0010;
const FM_INFO_1BPP: u32 = 0x0000_0020;
const FM_INFO_4BPP: u32 = 0x0000_0040;
const FM_INFO_CONSTANT_WIDTH: u32 = 0x0000_1000;
const FM_INFO_RETURNS_OUTLINES: u32 = 0x0000_8000;
const FM_INFO_RETURNS_BITMAPS: u32 = 0x0002_0000;
const FM_INFO_RIGHT_HANDED: u32 = 0x0008_0000;
const FM_INFO_INTEGRAL_SCALING: u32 = 0x0010_0000;
const FM_INFO_90DEGREE_ROTATIONS: u32 = 0x0020_0000;
const FM_INFO_TECH_CFF: u32 = 0x0400_0000;

const MAX_GLYPHS_PER_BATCH: usize = 64;
const MAX_GLYPH_BATCH_CACHE: usize = 256;

const GX_IDENTITY: u32 = 0;
const GX_OFFSET: u32 = 1;
const GX_SCALE: u32 = 2;
const GX_GENERAL: u32 = 3;

const XF_LTOL: u32 = 0;
const XF_INV_LTOL: u32 = 1;
const XF_LTOFX: u32 = 2;
const XF_INV_FXTOL: u32 = 3;

const MAX_XFORM_POINTS: usize = 65_536;
const MAX_XFORM_CACHE: usize = 1024;

/// WDK `winddi.h:638-649` `_FONTOBJ` (64 bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)]
struct FontObj {
    i_uniq: u32,
    i_face: u32,
    cx_max: u32,
    fl_font_type: u32,
    i_tt_uniq: usize,
    i_file: usize,
    siz_log_res_ppi_cx: i32,
    siz_log_res_ppi_cy: i32,
    ul_style_size: u32,
    _pad: u32,
    pv_consumer: usize,
    pv_producer: usize,
}
const _: () = {
    assert!(std::mem::size_of::<FontObj>() == 64);
    assert!(std::mem::offset_of!(FontObj, i_tt_uniq) == 16);
    assert!(std::mem::offset_of!(FontObj, i_file) == 24);
    assert!(std::mem::offset_of!(FontObj, siz_log_res_ppi_cx) == 32);
    assert!(std::mem::offset_of!(FontObj, ul_style_size) == 40);
    assert!(std::mem::offset_of!(FontObj, pv_consumer) == 48);
    assert!(std::mem::offset_of!(FontObj, pv_producer) == 56);
};

/// WDK `winddi.h:606-614` `_FONTINFO` (28 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FontInfo {
    pub cj_this: u32,
    pub fl_caps: u32,
    pub c_glyphs_supported: u32,
    pub cj_max_glyph1: u32,
    pub cj_max_glyph4: u32,
    pub cj_max_glyph8: u32,
    pub cj_max_glyph32: u32,
}
const _: () = assert!(std::mem::size_of::<FontInfo>() == 28);

/// WDK `winddi.h:1092-1099` `_XFORML` (24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct XFormL {
    pub e_m11: f32,
    pub e_m12: f32,
    pub e_m21: f32,
    pub e_m22: f32,
    pub e_dx: f32,
    pub e_dy: f32,
}
const _: () = assert!(std::mem::size_of::<XFormL>() == 24);

/// WDK `winddi.h:1101-1103` `_XFORMOBJ` opaque public header.
#[repr(C)]
#[allow(dead_code)]
struct XFormObjNode {
    ul_reserved: u32,
}
const _: () = assert!(std::mem::size_of::<XFormObjNode>() == 4);

/// WDK `winddi.h:542-548` `_FD_GLYPHSET` fixed header (16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)]
struct FdGlyphSetHeader {
    cj_this: u32,
    fl_accel: u32,
    c_glyphs_supported: u32,
    c_runs: u32,
}
const _: () = assert!(std::mem::size_of::<FdGlyphSetHeader>() == 16);

/// WDK `winddi.h:536-540` `_WCRUN` (16 bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)]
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

#[derive(Clone, Copy, Debug)]
struct SfntHead {
    units_per_em: u16,
    x_min: i16,
    y_min: i16,
    x_max: i16,
    y_max: i16,
}

fn read_be_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_be_i16(bytes: &[u8], offset: usize) -> Option<i16> {
    read_be_u16(bytes, offset).map(|v| v as i16)
}

fn read_be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn find_sfnt_table<'a>(bytes: &'a [u8], face_offset: usize, tag: &[u8; 4]) -> Option<&'a [u8]> {
    let num_tables = usize::from(read_be_u16(bytes, face_offset.checked_add(4)?)?);
    let table_dir = face_offset.checked_add(12)?;
    for i in 0..num_tables {
        let rec = table_dir.checked_add(i.checked_mul(16)?)?;
        let entry = bytes.get(rec..rec.checked_add(16)?)?;
        if &entry[0..4] == tag {
            let off = u32::from_be_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
            let len = u32::from_be_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
            return bytes.get(off..off.checked_add(len)?);
        }
    }
    None
}

fn parse_sfnt_head(bytes: &[u8], face_offset: usize) -> Option<SfntHead> {
    let head = find_sfnt_table(bytes, face_offset, b"head")?;
    if head.len() < 54 {
        return None;
    }
    let units_per_em = read_be_u16(head, 18)?;
    if units_per_em == 0 {
        return None;
    }
    Some(SfntHead {
        units_per_em,
        x_min: read_be_i16(head, 36)?,
        y_min: read_be_i16(head, 38)?,
        x_max: read_be_i16(head, 40)?,
        y_max: read_be_i16(head, 42)?,
    })
}

fn parse_sfnt_num_glyphs(bytes: &[u8], face_offset: usize) -> Option<u16> {
    let maxp = find_sfnt_table(bytes, face_offset, b"maxp")?;
    let count = read_be_u16(maxp, 4)?;
    (count > 0).then_some(count)
}

fn parse_cmap_format4(sub: &[u8], num_glyphs: u32, out: &mut Vec<(u16, u32)>) -> bool {
    let Some(length) = read_be_u16(sub, 2).map(usize::from) else {
        return false;
    };
    let Some(sub) = sub.get(..length) else {
        return false;
    };
    let Some(seg_count_x2) = read_be_u16(sub, 6).map(usize::from) else {
        return false;
    };
    if seg_count_x2 == 0 || seg_count_x2 % 2 != 0 {
        return false;
    }
    let seg_count = seg_count_x2 / 2;
    let end_base = 14usize;
    let start_base = 16 + seg_count_x2;
    let delta_base = start_base + seg_count_x2;
    let range_base = delta_base + seg_count_x2;
    if range_base + seg_count_x2 > sub.len() {
        return false;
    }
    let mut previous = None;
    for s in 0..seg_count {
        let off = s * 2;
        let Some(end_c) = read_be_u16(sub, end_base + off) else {
            break;
        };
        let Some(start_c) = read_be_u16(sub, start_base + off) else {
            break;
        };
        if start_c == 0xFFFF && end_c == 0xFFFF {
            break;
        }
        if start_c > end_c || previous.is_some_and(|end| start_c <= end) {
            return false;
        }
        previous = Some(end_c);
        let Some(id_delta) = read_be_i16(sub, delta_base + off) else {
            break;
        };
        let range_pos = range_base + off;
        let Some(id_range_off) = read_be_u16(sub, range_pos).map(usize::from) else {
            break;
        };
        for c in start_c..=end_c {
            let gid = if id_range_off == 0 {
                u32::from(c.wrapping_add(id_delta as u16))
            } else {
                let glyph_pos = range_pos + id_range_off + 2 * usize::from(c - start_c);
                let Some(raw) = read_be_u16(sub, glyph_pos) else {
                    continue;
                };
                if raw == 0 {
                    0
                } else {
                    u32::from(raw.wrapping_add(id_delta as u16))
                }
            };
            if gid != 0 && gid < num_glyphs {
                out.push((c, gid));
            }
        }
    }
    !out.is_empty()
}

fn parse_cmap_format12(sub: &[u8], num_glyphs: u32, out: &mut Vec<(u16, u32)>) -> bool {
    let Some(sub) = read_be_u32(sub, 4).and_then(|n| sub.get(..n as usize)) else {
        return false;
    };
    let Some(num_groups) = read_be_u32(sub, 12).map(|v| v as usize) else {
        return false;
    };
    let Some(end_off) = num_groups.checked_mul(12).and_then(|n| n.checked_add(16)) else {
        return false;
    };
    if end_off > sub.len() {
        return false;
    }
    let mut previous = None;
    for g in 0..num_groups {
        let pos = 16 + g * 12;
        let (Some(start_c), Some(end_c), Some(start_gid)) = (
            read_be_u32(sub, pos),
            read_be_u32(sub, pos + 4),
            read_be_u32(sub, pos + 8),
        ) else {
            break;
        };
        if start_c > 0xFFFF {
            break;
        }
        if start_c > end_c || previous.is_some_and(|end| start_c <= end) {
            return false;
        }
        previous = Some(end_c);
        let clamped_end = end_c.min(0xFFFF);
        for c in start_c..=clamped_end {
            let Some(gid) = start_gid.checked_add(c - start_c) else {
                return false;
            };
            if gid != 0 && gid < num_glyphs {
                out.push((c as u16, gid));
            }
        }
    }
    !out.is_empty()
}

fn parse_sfnt_bmp_cmap(
    bytes: &[u8],
    face_offset: usize,
    num_glyphs: u32,
) -> Option<Vec<(u16, u32)>> {
    let cmap = find_sfnt_table(bytes, face_offset, b"cmap")?;
    let num_subtables = usize::from(read_be_u16(cmap, 2)?);
    let mut candidates: Vec<(u8, usize)> = Vec::new();
    for i in 0..num_subtables {
        let rec = 4 + i * 8;
        let (Some(platform), Some(encoding), Some(sub_off)) = (
            read_be_u16(cmap, rec),
            read_be_u16(cmap, rec + 2),
            read_be_u32(cmap, rec + 4).map(|v| v as usize),
        ) else {
            break;
        };
        let prio = match (platform, encoding) {
            (3, 1) => 0,  // Windows Unicode BMP
            (0, 3) => 1,  // Unicode BMP
            (3, 10) => 2, // Windows Unicode full
            (0, 4) => 3,  // Unicode full
            (0, _) => 4,  // Any other Unicode subtable
            _ => continue,
        };
        if sub_off < cmap.len() {
            candidates.push((prio, sub_off));
        }
    }
    candidates.sort_by_key(|&(prio, _)| prio);
    let mut pairs = Vec::new();
    for &(_, sub_off) in &candidates {
        let sub = &cmap[sub_off..];
        let Some(fmt) = read_be_u16(sub, 0) else {
            continue;
        };
        pairs.clear();
        let ok = match fmt {
            4 => parse_cmap_format4(sub, num_glyphs, &mut pairs),
            12 => parse_cmap_format12(sub, num_glyphs, &mut pairs),
            _ => false,
        };
        if ok {
            pairs.sort_unstable_by_key(|&(cp, _)| cp);
            pairs.dedup_by_key(|pair| pair.0);
            return Some(pairs);
        }
    }
    None
}

unsafe fn resolve_font_obj(pfo: *const u8) -> Option<(FontObj, RealizedFontSnapshot)> {
    if !guest_buffer(pfo, std::mem::size_of::<FontObj>(), false) {
        return None;
    }
    let fo = pfo.cast::<FontObj>().read_unaligned();
    if fo.i_file != 0 {
        if let Some(snap) = gdi32::realized_font_snapshot(fo.i_file) {
            return Some((fo, snap));
        }
    }
    if fo.i_tt_uniq != 0 && fo.i_tt_uniq != fo.i_file {
        if let Some(snap) = gdi32::realized_font_snapshot(fo.i_tt_uniq) {
            return Some((fo, snap));
        }
    }
    None
}

fn compute_notional_xform(fo: &FontObj, snap: &RealizedFontSnapshot, units_per_em: u16) -> XFormL {
    let upem = f32::from(units_per_em.max(1));
    let (em_px_x, em_px_y) =
        if fo.ul_style_size > 0 && fo.siz_log_res_ppi_cx > 0 && fo.siz_log_res_ppi_cy > 0 {
            let pt = fo.ul_style_size as f32;
            (
                pt * (fo.siz_log_res_ppi_cx as f32) / 72.0,
                pt * (fo.siz_log_res_ppi_cy as f32) / 72.0,
            )
        } else if snap.height != 0 {
            let h = (snap.height as f32).abs();
            let w = if snap.width > 0 { snap.width as f32 } else { h };
            (w, h)
        } else {
            let dpi_x = if fo.siz_log_res_ppi_cx > 0 {
                fo.siz_log_res_ppi_cx as f32
            } else {
                96.0
            };
            let dpi_y = if fo.siz_log_res_ppi_cy > 0 {
                fo.siz_log_res_ppi_cy as f32
            } else {
                96.0
            };
            (12.0 * dpi_x / 72.0, 12.0 * dpi_y / 72.0)
        };

    let sx = (em_px_x / upem) as f64;
    let sy = (em_px_y / upem) as f64;
    if snap.escapement != 0 {
        let rad = (snap.escapement as f64) * std::f64::consts::PI / 1800.0;
        let (raw_sin, raw_cos) = rad.sin_cos();
        let sin_a = if raw_sin.abs() < 1e-12 { 0.0 } else { raw_sin };
        let cos_a = if raw_cos.abs() < 1e-12 { 0.0 } else { raw_cos };
        XFormL {
            e_m11: (sx * cos_a) as f32,
            e_m12: (-sx * sin_a) as f32,
            e_m21: (sy * sin_a) as f32,
            e_m22: (sy * cos_a) as f32,
            e_dx: 0.0,
            e_dy: 0.0,
        }
    } else {
        XFormL {
            e_m11: sx as f32,
            e_m12: 0.0,
            e_m21: 0.0,
            e_m22: sy as f32,
            e_dx: 0.0,
            e_dy: 0.0,
        }
    }
}

fn xform_complexity(xf: XFormL) -> u32 {
    if xf.e_m12 != 0.0 || xf.e_m21 != 0.0 {
        GX_GENERAL
    } else if xf.e_m11 != 1.0 || xf.e_m22 != 1.0 {
        GX_SCALE
    } else if xf.e_dx != 0.0 || xf.e_dy != 0.0 {
        GX_OFFSET
    } else {
        GX_IDENTITY
    }
}

fn f64_to_i32(v: f64) -> Option<i32> {
    if !v.is_finite() {
        return None;
    }
    let r = v.round();
    if r < f64::from(i32::MIN) || r > f64::from(i32::MAX) {
        return None;
    }
    Some(r as i32)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct XFormKey {
    font_id: u32,
    dpi_x: i32,
    dpi_y: i32,
    style_size: u32,
    height: i32,
    width: i32,
    escapement: i32,
}

struct LiveTransform {
    owner: Weak<gdi32::Realization>,
    key: XFormKey,
    _node: Box<XFormObjNode>,
    transform: XFormL,
}

type XFormCache = HashMap<usize, LiveTransform>;

fn xforms() -> MutexGuard<'static, XFormCache> {
    static ALL: OnceLock<Mutex<XFormCache>> = OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// WDK `FONTOBJ_vGetInfo` (`winddi.h:2568`, `ntgdi.h:401`): populates up to
/// `cj_size` bytes of `FONTINFO` from the resolved SFNT font's `maxp`/`head`
/// metrics and device scale.
pub unsafe extern "win64" fn NtGdiFONTOBJ_vGetInfo(pfo: *const u8, cj_size: u32, pfi: *mut u8) {
    let copy_len = (cj_size as usize).min(std::mem::size_of::<FontInfo>());
    if copy_len == 0 || !guest_buffer(pfi, copy_len, true) {
        return;
    }
    let Some((fo, snap)) = resolve_font_obj(pfo) else {
        return;
    };
    let face_off = snap.face_offset as usize;
    let Some(num_glyphs) = parse_sfnt_num_glyphs(&snap.bytes, face_off) else {
        return;
    };
    let Some(head) = parse_sfnt_head(&snap.bytes, face_off) else {
        return;
    };
    let xf = compute_notional_xform(&fo, &snap, head.units_per_em);
    let scale_x = xf.e_m11.hypot(xf.e_m12);
    let scale_y = xf.e_m21.hypot(xf.e_m22);
    let span_x = (i32::from(head.x_max) - i32::from(head.x_min))
        .max(i32::from(head.units_per_em))
        .max(1) as f32;
    let span_y = (i32::from(head.y_max) - i32::from(head.y_min))
        .max(i32::from(head.units_per_em))
        .max(1) as f32;
    let w_px = (span_x * scale_x).ceil().clamp(1.0, 4096.0) as u32;
    let h_px = (span_y * scale_y).ceil().clamp(1.0, 4096.0) as u32;
    let glyph_bytes = |bpp: u32| -> u32 {
        let row = w_px.saturating_mul(bpp).div_ceil(8);
        let raw = 16u32.saturating_add(row.saturating_mul(h_px));
        (raw.saturating_add(3)) & !3
    };
    let info = FontInfo {
        cj_this: std::mem::size_of::<FontInfo>() as u32,
        fl_caps: FO_OUTLINE_CAPABLE,
        c_glyphs_supported: u32::from(num_glyphs),
        cj_max_glyph1: glyph_bytes(1),
        cj_max_glyph4: glyph_bytes(4),
        cj_max_glyph8: glyph_bytes(8),
        cj_max_glyph32: glyph_bytes(32),
    };
    let raw = std::ptr::from_ref(&info).cast::<u8>();
    std::ptr::copy_nonoverlapping(raw, pfi, copy_len);
}

/// WDK `FONTOBJ_pxoGetXform` (`winddi.h:2562`, `ntgdi.h:403`): returns a
/// pointer-stable `XFORMOBJ*` describing the notional-to-device linear 2D
/// transform for the resolved font realization.
pub unsafe extern "win64" fn NtGdiFONTOBJ_pxoGetXform(pfo: *const u8) -> *mut u8 {
    let Some((fo, snap)) = resolve_font_obj(pfo) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    let Some(head) = parse_sfnt_head(&snap.bytes, snap.face_offset as usize) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    let xf = compute_notional_xform(&fo, &snap, head.units_per_em);
    let key = XFormKey {
        font_id: snap.id,
        dpi_x: fo.siz_log_res_ppi_cx,
        dpi_y: fo.siz_log_res_ppi_cy,
        style_size: fo.ul_style_size,
        height: snap.height,
        width: snap.width,
        escapement: snap.escapement,
    };
    let mut cache = xforms();
    let owner = Arc::downgrade(&snap.owner);
    if let Some((ptr, _)) = cache
        .iter()
        .find(|(_, e)| e.key == key && e.owner.ptr_eq(&owner))
    {
        return *ptr as *mut u8;
    }
    if cache.len() >= MAX_XFORM_CACHE {
        cache.retain(|_, e| e.owner.strong_count() != 0);
        if cache.len() >= MAX_XFORM_CACHE {
            crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return null_mut();
        }
    }
    let node = Box::new(XFormObjNode {
        ul_reserved: snap.id,
    });
    let ptr = std::ptr::from_ref(node.as_ref()) as usize;
    cache.insert(
        ptr,
        LiveTransform {
            owner,
            key,
            _node: node,
            transform: xf,
        },
    );
    ptr as *mut u8
}

/// WDK `XFORMOBJ_iGetXform` (`winddi.h:2787`, `ntgdi.h:400`): copies the
/// 24-byte `XFORML` into `pxform` (when non-null) and returns its complexity
/// hint (`GX_IDENTITY`, `GX_OFFSET`, `GX_SCALE`, or `GX_GENERAL`), or
/// `DDI_ERROR` for an invalid/untracked `XFORMOBJ*`.
pub unsafe extern "win64" fn NtGdiXFORMOBJ_iGetXform(pxo: *const u8, pxform: *mut XFormL) -> u32 {
    if pxo.is_null() {
        return DDI_ERROR;
    }
    let xf = {
        let cache = xforms();
        match cache
            .get(&(pxo as usize))
            .filter(|e| e.owner.strong_count() != 0)
        {
            Some(entry) => entry.transform,
            None => return DDI_ERROR,
        }
    };
    if !pxform.is_null() {
        if !guest_buffer(pxform, 1, true) {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return DDI_ERROR;
        }
        pxform.write_unaligned(xf);
    }
    xform_complexity(xf)
}

/// WDK `XFORMOBJ_bApplyXform` (`winddi.h:2770`, `ntgdi.h:399`): applies the
/// forward or inverse transform of a live `XFORMOBJ` to `c_points` points in
/// `XF_LTOL`, `XF_INV_LTOL`, `XF_LTOFX`, or `XF_INV_FXTOL` mode. Supports
/// in-place (`pv_in == pv_out`) and unaligned buffers.
pub unsafe extern "win64" fn NtGdiXFORMOBJ_bApplyXform(
    pxo: *const u8,
    i_mode: u32,
    c_points: u32,
    pv_in: *const u8,
    pv_out: *mut u8,
) -> BOOL {
    if pxo.is_null() || !matches!(i_mode, XF_LTOL | XF_INV_LTOL | XF_LTOFX | XF_INV_FXTOL) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let xf = {
        let cache = xforms();
        match cache
            .get(&(pxo as usize))
            .filter(|e| e.owner.strong_count() != 0)
        {
            Some(entry) => entry.transform,
            None => {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }
    };
    let count = c_points as usize;
    if count == 0 {
        return TRUE;
    }
    if count > MAX_XFORM_POINTS
        || !guest_buffer(pv_in.cast::<[i32; 2]>(), count, false)
        || !guest_buffer(pv_out.cast::<[i32; 2]>(), count, true)
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let m11 = f64::from(xf.e_m11);
    let m12 = f64::from(xf.e_m12);
    let m21 = f64::from(xf.e_m21);
    let m22 = f64::from(xf.e_m22);
    let dx = f64::from(xf.e_dx);
    let dy = f64::from(xf.e_dy);

    let inverse = matches!(i_mode, XF_INV_LTOL | XF_INV_FXTOL);
    let det = m11 * m22 - m12 * m21;
    if inverse && (!det.is_finite() || det.abs() < 1e-12) {
        return FALSE;
    }

    let mut results = Vec::new();
    if results.try_reserve_exact(count).is_err() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    let src = pv_in.cast::<[i32; 2]>();
    for i in 0..count {
        let [raw_x, raw_y] = src.add(i).read_unaligned();
        let (ix, iy) = if i_mode == XF_INV_FXTOL {
            (f64::from(raw_x) / 16.0, f64::from(raw_y) / 16.0)
        } else {
            (f64::from(raw_x), f64::from(raw_y))
        };
        let (ox, oy) = if inverse {
            let tx = ix - dx;
            let ty = iy - dy;
            ((tx * m22 - ty * m21) / det, (-tx * m12 + ty * m11) / det)
        } else {
            let fx = ix * m11 + iy * m21 + dx;
            let fy = ix * m12 + iy * m22 + dy;
            if i_mode == XF_LTOFX {
                (fx * 16.0, fy * 16.0)
            } else {
                (fx, fy)
            }
        };
        let (Some(qx), Some(qy)) = (f64_to_i32(ox), f64_to_i32(oy)) else {
            return FALSE;
        };
        results.push([qx, qy]);
    }

    let dst = pv_out.cast::<[i32; 2]>();
    for (i, pt) in results.into_iter().enumerate() {
        dst.add(i).write_unaligned(pt);
    }
    TRUE
}

/// WDK `FONTOBJ_pvTrueTypeFontFile` (`winddi.h:2548`, `ntgdi.h:407`): returns a
/// pointer-stable read-only view of the raw SFNT font file backing `pfo` and
/// writes its byte length to `*pcj_file`.
pub unsafe extern "win64" fn NtGdiFONTOBJ_pvTrueTypeFontFile(
    pfo: *const u8,
    pcj_file: *mut u32,
) -> *mut c_void {
    if !guest_buffer(pcj_file, 1, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let Some((_, snap)) = resolve_font_obj(pfo) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    let Ok(len_u32) = u32::try_from(snap.bytes.len()) else {
        return null_mut();
    };
    if len_u32 == 0 {
        return null_mut();
    }
    pcj_file.write_unaligned(len_u32);
    snap.bytes.as_ptr() as *mut c_void
}

/// WDK `FONTOBJ_cGetAllGlyphHandles` (`winddi.h:2504`, `ntgdi.h:406`): returns
/// the font's total `maxp.numGlyphs` count, and when `phg` is non-null copies
/// all `HGLYPH` glyph indices `0..numGlyphs` into `phg`.
pub unsafe extern "win64" fn NtGdiFONTOBJ_cGetAllGlyphHandles(
    pfo: *const u8,
    phg: *mut u32,
) -> u32 {
    let Some((_, snap)) = resolve_font_obj(pfo) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(num_glyphs) = parse_sfnt_num_glyphs(&snap.bytes, snap.face_offset as usize) else {
        return 0;
    };
    let count = u32::from(num_glyphs);
    if phg.is_null() {
        return count;
    }
    if !guest_buffer(phg, count as usize, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    for g in 0..count {
        phg.add(g as usize).write_unaligned(g);
    }
    count
}

/// WDK `FONTOBJ_pfdg` (`winddi.h:2521`, `ntgdi.h:405`): builds and caches a
/// pointer-stable `FD_GLYPHSET` with sorted BMP `WCRUN` runs and real SFNT
/// `cmap`-mapped `HGLYPH` arrays for the resolved font.
pub unsafe extern "win64" fn NtGdiFONTOBJ_pfdg(pfo: *const u8) -> *mut u8 {
    let Some((_, snap)) = resolve_font_obj(pfo) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    if let Some(existing) = snap.owner.glyphset.get() {
        return existing.as_ptr() as *mut u8;
    }
    let face_off = snap.face_offset as usize;
    let Some(num_glyphs) = parse_sfnt_num_glyphs(&snap.bytes, face_off).map(u32::from) else {
        return null_mut();
    };
    let Some(pairs) = parse_sfnt_bmp_cmap(&snap.bytes, face_off, num_glyphs) else {
        return null_mut();
    };
    if pairs.is_empty() {
        return null_mut();
    }

    let mut runs: Vec<(u16, usize, u16)> = Vec::new();
    let mut gids: Vec<u32> = Vec::with_capacity(pairs.len());
    let mut run_start = pairs[0].0;
    let mut run_gid_off = 0usize;
    let mut run_len = 1u16;
    gids.push(pairs[0].1);
    for &(cp, gid) in &pairs[1..] {
        if u32::from(cp) == u32::from(run_start) + u32::from(run_len) && run_len < u16::MAX {
            run_len += 1;
        } else {
            runs.push((run_start, run_gid_off, run_len));
            run_start = cp;
            run_gid_off = gids.len();
            run_len = 1;
        }
        gids.push(gid);
    }
    runs.push((run_start, run_gid_off, run_len));

    let hdr_bytes = std::mem::size_of::<FdGlyphSetHeader>();
    let runs_bytes = runs.len() * std::mem::size_of::<WcRun>();
    let glyphs_off = hdr_bytes + runs_bytes;
    let total_bytes = glyphs_off + gids.len() * std::mem::size_of::<u32>();
    let words = total_bytes.div_ceil(8);
    let mut storage = Vec::<u64>::new();
    if storage.try_reserve_exact(words).is_err() {
        return null_mut();
    }
    storage.resize(words, 0);
    let mut boxed = storage.into_boxed_slice();
    let base = boxed.as_mut_ptr().cast::<u8>();
    base.cast::<FdGlyphSetHeader>()
        .write_unaligned(FdGlyphSetHeader {
            cj_this: total_bytes as u32,
            fl_accel: 0,
            c_glyphs_supported: gids.len() as u32,
            c_runs: runs.len() as u32,
        });
    let run_ptr = base.add(hdr_bytes).cast::<WcRun>();
    for (i, &(wc_low, gid_off, c_glyphs)) in runs.iter().enumerate() {
        let phg = base.add(glyphs_off + gid_off * 4) as usize;
        run_ptr.add(i).write_unaligned(WcRun {
            wc_low,
            c_glyphs,
            _pad: 0,
            phg,
        });
    }
    let gid_ptr = base.add(glyphs_off).cast::<u32>();
    for (i, &gid) in gids.iter().enumerate() {
        gid_ptr.add(i).write_unaligned(gid);
    }

    snap.owner.glyphset.get_or_init(|| boxed).as_ptr() as *mut u8
}

/// WDK `winddi.h:918-981` `_IFIMETRICS` (192 bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct IfiMetrics {
    pub cj_this: u32,
    pub cj_ifi_extra: u32,
    pub dpwsz_family_name: i32,
    pub dpwsz_style_name: i32,
    pub dpwsz_face_name: i32,
    pub dpwsz_unique_name: i32,
    pub dp_font_sim: i32,
    pub l_embed_id: i32,
    pub l_italic_angle: i32,
    pub l_char_bias: i32,
    pub dp_char_sets: i32,
    pub j_win_char_set: u8,
    pub j_win_pitch_and_family: u8,
    pub us_win_weight: u16,
    pub fl_info: u32,
    pub fs_selection: u16,
    pub fs_type: u16,
    pub fwd_units_per_em: i16,
    pub fwd_lowest_ppem: i16,
    pub fwd_win_ascender: i16,
    pub fwd_win_descender: i16,
    pub fwd_mac_ascender: i16,
    pub fwd_mac_descender: i16,
    pub fwd_mac_line_gap: i16,
    pub fwd_typo_ascender: i16,
    pub fwd_typo_descender: i16,
    pub fwd_typo_line_gap: i16,
    pub fwd_ave_char_width: i16,
    pub fwd_max_char_inc: i16,
    pub fwd_cap_height: i16,
    pub fwd_x_height: i16,
    pub fwd_subscript_x_size: i16,
    pub fwd_subscript_y_size: i16,
    pub fwd_subscript_x_offset: i16,
    pub fwd_subscript_y_offset: i16,
    pub fwd_superscript_x_size: i16,
    pub fwd_superscript_y_size: i16,
    pub fwd_superscript_x_offset: i16,
    pub fwd_superscript_y_offset: i16,
    pub fwd_underscore_size: i16,
    pub fwd_underscore_position: i16,
    pub fwd_strikeout_size: i16,
    pub fwd_strikeout_position: i16,
    pub ch_first_char: u8,
    pub ch_last_char: u8,
    pub ch_default_char: u8,
    pub ch_break_char: u8,
    pub wc_first_char: u16,
    pub wc_last_char: u16,
    pub wc_default_char: u16,
    pub wc_break_char: u16,
    pub ptl_baseline: [i32; 2],
    pub ptl_aspect: [i32; 2],
    pub ptl_caret: [i32; 2],
    pub rcl_font_box: [i32; 4],
    pub ach_vend_id: [u8; 4],
    pub c_kerning_pairs: u32,
    pub ul_panose_culture: u32,
    pub panose: [u8; 10],
    pub _pad_align: [u8; 2],
    pub align: usize,
}
const _: () = {
    assert!(std::mem::size_of::<IfiMetrics>() == 192);
    assert!(std::mem::offset_of!(IfiMetrics, dpwsz_family_name) == 8);
    assert!(std::mem::offset_of!(IfiMetrics, l_embed_id) == 28);
    assert!(std::mem::offset_of!(IfiMetrics, j_win_char_set) == 44);
    assert!(std::mem::offset_of!(IfiMetrics, fl_info) == 48);
    assert!(std::mem::offset_of!(IfiMetrics, fwd_units_per_em) == 56);
    assert!(std::mem::offset_of!(IfiMetrics, ch_first_char) == 108);
    assert!(std::mem::offset_of!(IfiMetrics, wc_first_char) == 112);
    assert!(std::mem::offset_of!(IfiMetrics, ptl_baseline) == 120);
    assert!(std::mem::offset_of!(IfiMetrics, rcl_font_box) == 144);
    assert!(std::mem::offset_of!(IfiMetrics, ach_vend_id) == 160);
    assert!(std::mem::offset_of!(IfiMetrics, panose) == 172);
    assert!(std::mem::offset_of!(IfiMetrics, align) == 184);
};

/// WDK `winddi.h:524-529` `_FD_GLYPHATTR` fixed header (12 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct FdGlyphAttrHeader {
    cj_this: u32,
    c_glyphs: u32,
    i_mode: u32,
}
const _: () = assert!(std::mem::size_of::<FdGlyphAttrHeader>() == 12);

/// WDK `winddi.h:831-835` `_GLYPHBITS` fixed header (16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct GlyphBitsHeader {
    origin_x: i32,
    origin_y: i32,
    cx: i32,
    cy: i32,
}
const _: () = assert!(std::mem::size_of::<GlyphBitsHeader>() == 16);

/// WDK `winddi.h:848-858` `_GLYPHDATA` (64 bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GlyphData {
    pub gdf: usize,
    pub hg: u32,
    pub fx_d: i32,
    pub fx_a: i32,
    pub fx_ab: i32,
    pub fx_ink_top: i32,
    pub fx_ink_bottom: i32,
    pub rcl_ink: [i32; 4],
    pub ptq_d: [i64; 2],
}
const _: () = {
    assert!(std::mem::size_of::<GlyphData>() == 64);
    assert!(std::mem::offset_of!(GlyphData, hg) == 8);
    assert!(std::mem::offset_of!(GlyphData, fx_d) == 12);
    assert!(std::mem::offset_of!(GlyphData, rcl_ink) == 32);
    assert!(std::mem::offset_of!(GlyphData, ptq_d) == 48);
};

fn parse_sfnt_name(bytes: &[u8], face_offset: usize, target_id: u16) -> Option<String> {
    let name = find_sfnt_table(bytes, face_offset, b"name")?;
    let count = usize::from(read_be_u16(name, 2)?);
    let storage_off = usize::from(read_be_u16(name, 4)?);
    let mut best: Option<(u8, String)> = None;
    for i in 0..count {
        let rec = 6 + i * 12;
        if rec + 12 > name.len() {
            break;
        }
        let platform = read_be_u16(name, rec)?;
        let encoding = read_be_u16(name, rec + 2)?;
        let lang = read_be_u16(name, rec + 4)?;
        let name_id = read_be_u16(name, rec + 6)?;
        if name_id != target_id {
            continue;
        }
        let len = usize::from(read_be_u16(name, rec + 8)?);
        let off = storage_off.checked_add(usize::from(read_be_u16(name, rec + 10)?))?;
        let Some(slice) = name.get(off..off.checked_add(len)?) else {
            continue;
        };
        let (prio, decoded) = match (platform, encoding) {
            (3, 1 | 10) | (0, _) => {
                if slice.len() % 2 != 0 {
                    continue;
                }
                let units: Vec<u16> = slice
                    .chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                let s = String::from_utf16_lossy(&units);
                let p = if platform == 3 && lang == 0x0409 {
                    0
                } else if platform == 3 {
                    1
                } else {
                    2
                };
                (p, s)
            }
            (1, 0) => {
                let s: String = slice.iter().map(|&b| char::from(b)).collect();
                (3, s)
            }
            _ => continue,
        };
        let trimmed = decoded.trim_end_matches('\0').to_string();
        if trimmed.is_empty() {
            continue;
        }
        if best.as_ref().is_none_or(|(bp, _)| prio < *bp) {
            best = Some((prio, trimmed));
            if prio == 0 {
                break;
            }
        }
    }
    best.map(|(_, s)| s)
}

fn parse_sfnt_kern_pair_count(bytes: &[u8], face_offset: usize) -> u32 {
    let Some(kern) = find_sfnt_table(bytes, face_offset, b"kern") else {
        return 0;
    };
    let Some(version) = read_be_u16(kern, 0) else {
        return 0;
    };
    if version != 0 {
        return 0;
    }
    let Some(n_tables) = read_be_u16(kern, 2).map(usize::from) else {
        return 0;
    };
    let mut off = 4usize;
    let mut total = 0u32;
    for _ in 0..n_tables {
        let Some(sub_len) = read_be_u16(kern, off + 2).map(usize::from) else {
            break;
        };
        let Some(coverage) = read_be_u16(kern, off + 4) else {
            break;
        };
        if sub_len < 6 || off + sub_len > kern.len() {
            break;
        }
        let format = coverage >> 8;
        if format == 0 {
            if let Some(n_pairs) = read_be_u16(kern, off + 6) {
                total = total.saturating_add(u32::from(n_pairs));
            }
        }
        off += sub_len;
    }
    total
}

/// WDK `FONTOBJ_pifi` (`winddi.h:2527`, `ntgdi.h:404`): builds and caches a
/// pointer-stable 192-byte Win64 `IFIMETRICS` structure plus trailing UTF-16LE
/// family, style, face, and unique names from the resolved font's real SFNT
/// `head`, `hhea`, `OS/2`, `name`, `post`, and `kern` tables.
pub unsafe extern "win64" fn NtGdiFONTOBJ_pifi(pfo: *const u8) -> *mut u8 {
    let Some((_, snap)) = resolve_font_obj(pfo) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    if let Some(existing) = snap.owner.ifimetrics.get() {
        return existing.as_ptr() as *mut u8;
    }
    let face_off = snap.face_offset as usize;
    let Some(head) = parse_sfnt_head(&snap.bytes, face_off) else {
        return null_mut();
    };
    let head_raw = find_sfnt_table(&snap.bytes, face_off, b"head");
    let hhea = find_sfnt_table(&snap.bytes, face_off, b"hhea");
    let os2 = find_sfnt_table(&snap.bytes, face_off, b"OS/2");
    let post = find_sfnt_table(&snap.bytes, face_off, b"post");
    let is_cff = find_sfnt_table(&snap.bytes, face_off, b"CFF ").is_some()
        || find_sfnt_table(&snap.bytes, face_off, b"CFF2").is_some();

    let lowest_ppem = head_raw
        .and_then(|t| read_be_u16(t, 46))
        .unwrap_or(8)
        .min(i16::MAX as u16) as i16;
    let mac_asc = hhea.and_then(|t| read_be_i16(t, 4)).unwrap_or(head.y_max);
    let mac_desc = hhea.and_then(|t| read_be_i16(t, 6)).unwrap_or(head.y_min);
    let mac_gap = hhea.and_then(|t| read_be_i16(t, 8)).unwrap_or(0);
    let max_inc = hhea
        .and_then(|t| read_be_u16(t, 10))
        .unwrap_or(head.units_per_em)
        .min(i16::MAX as u16) as i16;
    let caret_rise = hhea.and_then(|t| read_be_i16(t, 18)).unwrap_or(1);
    let caret_run = hhea.and_then(|t| read_be_i16(t, 20)).unwrap_or(0);

    let os2_version = os2.and_then(|t| read_be_u16(t, 0)).unwrap_or(0);
    let ave_width = os2
        .and_then(|t| read_be_i16(t, 2))
        .filter(|&w| w > 0)
        .unwrap_or((head.units_per_em / 2).max(1) as i16);
    let win_weight = os2
        .and_then(|t| read_be_u16(t, 4))
        .filter(|&w| w > 0)
        .unwrap_or(if snap.weight > 0 {
            snap.weight.clamp(100, 1000) as u16
        } else {
            400
        });
    let fs_type = os2.and_then(|t| read_be_u16(t, 8)).unwrap_or(0);
    let sub_x_sz = os2.and_then(|t| read_be_i16(t, 10)).unwrap_or(0);
    let sub_y_sz = os2.and_then(|t| read_be_i16(t, 12)).unwrap_or(0);
    let sub_x_off = os2.and_then(|t| read_be_i16(t, 14)).unwrap_or(0);
    let sub_y_off = os2.and_then(|t| read_be_i16(t, 16)).unwrap_or(0);
    let sup_x_sz = os2.and_then(|t| read_be_i16(t, 18)).unwrap_or(0);
    let sup_y_sz = os2.and_then(|t| read_be_i16(t, 20)).unwrap_or(0);
    let sup_x_off = os2.and_then(|t| read_be_i16(t, 22)).unwrap_or(0);
    let sup_y_off = os2.and_then(|t| read_be_i16(t, 24)).unwrap_or(0);
    let strike_sz = os2.and_then(|t| read_be_i16(t, 26)).unwrap_or(0);
    let strike_pos = os2.and_then(|t| read_be_i16(t, 28)).unwrap_or(0);
    let mut panose = [0u8; 10];
    if let Some(slice) = os2.and_then(|t| t.get(32..42)) {
        panose.copy_from_slice(slice);
    }
    let mut ach_vend_id = [0u8; 4];
    if let Some(slice) = os2.and_then(|t| t.get(58..62)) {
        ach_vend_id.copy_from_slice(slice);
    }
    let fs_selection = os2
        .and_then(|t| read_be_u16(t, 62))
        .unwrap_or_else(|| {
            let mut s = 0u16;
            if snap.italic != 0 {
                s |= 0x0001;
            }
            if win_weight >= 700 {
                s |= 0x0020;
            }
            if s == 0 {
                s = 0x0040; // FM_SEL_REGULAR
            }
            s
        });
    let wc_first = os2.and_then(|t| read_be_u16(t, 64)).unwrap_or(0x0020);
    let wc_last = os2.and_then(|t| read_be_u16(t, 66)).unwrap_or(0x00FF);
    let typo_asc = os2.and_then(|t| read_be_i16(t, 68)).unwrap_or(mac_asc);
    let typo_desc = os2.and_then(|t| read_be_i16(t, 70)).unwrap_or(mac_desc);
    let typo_gap = os2.and_then(|t| read_be_i16(t, 72)).unwrap_or(mac_gap);
    let win_asc = os2
        .and_then(|t| read_be_u16(t, 74))
        .map(|v| v.min(i16::MAX as u16) as i16)
        .unwrap_or(mac_asc.max(0));
    let win_desc = os2
        .and_then(|t| read_be_u16(t, 76))
        .map(|v| v.min(i16::MAX as u16) as i16)
        .unwrap_or(mac_desc.saturating_neg().max(0));
    let x_height = if os2_version >= 2 {
        os2.and_then(|t| read_be_i16(t, 86))
            .unwrap_or((win_asc / 2).max(1))
    } else {
        (win_asc / 2).max(1)
    };
    let cap_height = if os2_version >= 2 {
        os2.and_then(|t| read_be_i16(t, 88))
            .unwrap_or((win_asc * 3 / 4).max(1))
    } else {
        (win_asc * 3 / 4).max(1)
    };
    let wc_default = if os2_version >= 2 {
        os2.and_then(|t| read_be_u16(t, 90)).unwrap_or(0x0020)
    } else {
        0x0020
    };
    let wc_break = if os2_version >= 2 {
        os2.and_then(|t| read_be_u16(t, 92)).unwrap_or(0x0020)
    } else {
        0x0020
    };

    let italic_angle = post
        .and_then(|t| read_be_u32(t, 4))
        .map(|raw| ((raw as i32 as f64) / 65536.0 * 10.0).round() as i32)
        .unwrap_or(0);
    let underscore_pos = post.and_then(|t| read_be_i16(t, 8)).unwrap_or(-100);
    let underscore_sz = post.and_then(|t| read_be_i16(t, 10)).unwrap_or(50);
    let is_fixed_pitch = post.and_then(|t| read_be_u32(t, 12)).unwrap_or(0) != 0;

    let mut fl_info = FM_INFO_ARB_XFORMS
        | FM_INFO_1BPP
        | FM_INFO_4BPP
        | FM_INFO_RETURNS_OUTLINES
        | FM_INFO_RETURNS_BITMAPS
        | FM_INFO_RIGHT_HANDED
        | FM_INFO_INTEGRAL_SCALING
        | FM_INFO_90DEGREE_ROTATIONS;
    fl_info |= if is_cff {
        FM_INFO_TECH_CFF
    } else {
        FM_INFO_TECH_TRUETYPE
    };
    if is_fixed_pitch {
        fl_info |= FM_INFO_CONSTANT_WIDTH;
    }

    let family = parse_sfnt_name(&snap.bytes, face_off, 1)
        .or_else(|| parse_sfnt_name(&snap.bytes, face_off, 16))
        .unwrap_or_else(|| {
            if snap.face.is_empty() {
                "System".to_string()
            } else {
                snap.face.clone()
            }
        });
    let style = parse_sfnt_name(&snap.bytes, face_off, 2)
        .or_else(|| parse_sfnt_name(&snap.bytes, face_off, 17))
        .unwrap_or_else(|| "Regular".to_string());
    let full_face = parse_sfnt_name(&snap.bytes, face_off, 4).unwrap_or_else(|| {
        if style.eq_ignore_ascii_case("Regular") {
            family.clone()
        } else {
            format!("{family} {style}")
        }
    });
    let unique = parse_sfnt_name(&snap.bytes, face_off, 3).unwrap_or_else(|| full_face.clone());

    let encode_z = |s: &str| -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    };
    let w_family = encode_z(&family);
    let w_style = encode_z(&style);
    let w_face = encode_z(&full_face);
    let w_unique = encode_z(&unique);

    let align4 = |n: usize| (n + 3) & !3;
    let off_family = std::mem::size_of::<IfiMetrics>();
    let off_style = align4(off_family + w_family.len() * 2);
    let off_face = align4(off_style + w_style.len() * 2);
    let off_unique = align4(off_face + w_face.len() * 2);
    let total_bytes = align4(off_unique + w_unique.len() * 2);

    let words = total_bytes.div_ceil(8);
    let mut storage = Vec::<u64>::new();
    if storage.try_reserve_exact(words).is_err() {
        return null_mut();
    }
    storage.resize(words, 0);
    let mut boxed = storage.into_boxed_slice();
    let base = boxed.as_mut_ptr().cast::<u8>();

    let ifi = IfiMetrics {
        cj_this: total_bytes as u32,
        cj_ifi_extra: 0,
        dpwsz_family_name: off_family as i32,
        dpwsz_style_name: off_style as i32,
        dpwsz_face_name: off_face as i32,
        dpwsz_unique_name: off_unique as i32,
        dp_font_sim: 0,
        l_embed_id: 0,
        l_italic_angle: italic_angle,
        l_char_bias: 0,
        dp_char_sets: 0,
        j_win_char_set: snap.charset,
        j_win_pitch_and_family: if is_fixed_pitch {
            (snap.pitch_and_family & 0xfc) | 1
        } else {
            snap.pitch_and_family
        },
        us_win_weight: win_weight,
        fl_info,
        fs_selection,
        fs_type,
        fwd_units_per_em: head.units_per_em.min(i16::MAX as u16) as i16,
        fwd_lowest_ppem: lowest_ppem,
        fwd_win_ascender: win_asc,
        fwd_win_descender: win_desc,
        fwd_mac_ascender: mac_asc,
        fwd_mac_descender: mac_desc,
        fwd_mac_line_gap: mac_gap,
        fwd_typo_ascender: typo_asc,
        fwd_typo_descender: typo_desc,
        fwd_typo_line_gap: typo_gap,
        fwd_ave_char_width: ave_width,
        fwd_max_char_inc: max_inc,
        fwd_cap_height: cap_height,
        fwd_x_height: x_height,
        fwd_subscript_x_size: sub_x_sz,
        fwd_subscript_y_size: sub_y_sz,
        fwd_subscript_x_offset: sub_x_off,
        fwd_subscript_y_offset: sub_y_off,
        fwd_superscript_x_size: sup_x_sz,
        fwd_superscript_y_size: sup_y_sz,
        fwd_superscript_x_offset: sup_x_off,
        fwd_superscript_y_offset: sup_y_off,
        fwd_underscore_size: underscore_sz,
        fwd_underscore_position: underscore_pos,
        fwd_strikeout_size: strike_sz,
        fwd_strikeout_position: strike_pos,
        ch_first_char: wc_first.min(0xFF) as u8,
        ch_last_char: wc_last.min(0xFF) as u8,
        ch_default_char: wc_default.min(0xFF) as u8,
        ch_break_char: wc_break.min(0xFF) as u8,
        wc_first_char: wc_first,
        wc_last_char: wc_last,
        wc_default_char: wc_default,
        wc_break_char: wc_break,
        ptl_baseline: [1, 0],
        ptl_aspect: [1, 1],
        ptl_caret: [i32::from(caret_run), i32::from(caret_rise)],
        rcl_font_box: [
            i32::from(head.x_min),
            i32::from(head.y_max),
            i32::from(head.x_max),
            i32::from(head.y_min),
        ],
        ach_vend_id,
        c_kerning_pairs: parse_sfnt_kern_pair_count(&snap.bytes, face_off),
        ul_panose_culture: 0, // FM_PANOSE_CULTURE_LATIN
        panose,
        _pad_align: [0; 2],
        align: 0,
    };
    base.cast::<IfiMetrics>().write_unaligned(ifi);
    for (off, units) in [
        (off_family, &w_family),
        (off_style, &w_style),
        (off_face, &w_face),
        (off_unique, &w_unique),
    ] {
        let dst = base.add(off).cast::<u16>();
        for (i, &u) in units.iter().enumerate() {
            dst.add(i).write_unaligned(u);
        }
    }

    snap.owner.ifimetrics.get_or_init(|| boxed).as_ptr() as *mut u8
}

fn codepoint_rotates_in_vertical_mode(cp: u16) -> bool {
    match cp {
        // CJK, Kana, Hangul, Bopomofo, Fullwidth, Vertical presentation forms stay upright.
        0x1100..=0x11FF
        | 0x2E80..=0x30FF
        | 0x3100..=0x31BF
        | 0x31F0..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA960..=0xA97F
        | 0xAC00..=0xD7FF
        | 0xF900..=0xFAFF
        | 0xFE10..=0xFE1F
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6 => false,
        // Printable non-CJK scripts (Latin, Greek, Cyrillic, Halfwidth) rotate 90 degrees.
        0x0021..=0x007E | 0x00A1..=0x05FF | 0xFF61..=0xFFDF => true,
        _ => false,
    }
}

fn collect_gsub_vertical_glyphs(bytes: &[u8], face_offset: usize, num_glyphs: u32) -> Vec<u32> {
    let Some(gsub) = find_sfnt_table(bytes, face_offset, b"GSUB") else {
        return Vec::new();
    };
    let (Some(feat_off), Some(lookup_off)) = (
        read_be_u16(gsub, 6).map(usize::from),
        read_be_u16(gsub, 8).map(usize::from),
    ) else {
        return Vec::new();
    };
    let Some(feat_count) = read_be_u16(gsub, feat_off).map(usize::from) else {
        return Vec::new();
    };
    let mut lookup_indices = Vec::new();
    for i in 0..feat_count {
        let rec = feat_off + 2 + i * 6;
        let Some(tag) = gsub.get(rec..rec + 4) else {
            break;
        };
        if tag != b"vert" && tag != b"vrt2" {
            continue;
        }
        let Some(rel) = read_be_u16(gsub, rec + 4).map(usize::from) else {
            continue;
        };
        let ft = feat_off + rel;
        let Some(lcount) = read_be_u16(gsub, ft + 2).map(usize::from) else {
            continue;
        };
        for j in 0..lcount {
            if let Some(li) = read_be_u16(gsub, ft + 4 + j * 2) {
                lookup_indices.push(usize::from(li));
            }
        }
    }
    if lookup_indices.is_empty() {
        return Vec::new();
    }
    let Some(total_lookups) = read_be_u16(gsub, lookup_off).map(usize::from) else {
        return Vec::new();
    };
    let mut upright = Vec::new();
    for li in lookup_indices {
        if li >= total_lookups {
            continue;
        }
        let Some(lrel) = read_be_u16(gsub, lookup_off + 2 + li * 2).map(usize::from) else {
            continue;
        };
        let lpos = lookup_off + lrel;
        let (Some(ltype), Some(scount)) = (
            read_be_u16(gsub, lpos),
            read_be_u16(gsub, lpos + 4).map(usize::from),
        ) else {
            continue;
        };
        if ltype != 1 {
            // Single substitution lookups map horizontal GID -> vertical alternate GID.
            continue;
        }
        for s in 0..scount {
            let Some(srel) = read_be_u16(gsub, lpos + 6 + s * 2).map(usize::from) else {
                continue;
            };
            let spos = lpos + srel;
            let Some(cov_rel) = read_be_u16(gsub, spos + 2).map(usize::from) else {
                continue;
            };
            let cpos = spos + cov_rel;
            let Some(cfmt) = read_be_u16(gsub, cpos) else {
                continue;
            };
            match cfmt {
                1 => {
                    let count = read_be_u16(gsub, cpos + 2).unwrap_or(0) as usize;
                    for k in 0..count {
                        if let Some(g) = read_be_u16(gsub, cpos + 4 + k * 2) {
                            let gid = u32::from(g);
                            if gid < num_glyphs {
                                upright.push(gid);
                            }
                        }
                    }
                }
                2 => {
                    let rcount = read_be_u16(gsub, cpos + 2).unwrap_or(0) as usize;
                    for r in 0..rcount {
                        let rp = cpos + 4 + r * 6;
                        if let (Some(lo), Some(hi)) = (read_be_u16(gsub, rp), read_be_u16(gsub, rp + 2)) {
                            for g in lo..=hi {
                                let gid = u32::from(g);
                                if gid < num_glyphs {
                                    upright.push(gid);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    upright
}

/// WDK `FONTOBJ_pQueryGlyphAttrs` (`winddi.h:2541`, `ntgdi.h:408`): returns a
/// pointer-stable `FD_GLYPHATTR` bit array for vertical fonts (`FO_VERT_FACE`
/// or `@`-prefixed face name) when `i_mode == FO_ATTR_MODE_ROTATE (1)`.
/// Returns `NULL` for non-vertical fonts or unsupported modes per WDK docs.
pub unsafe extern "win64" fn NtGdiFONTOBJ_pQueryGlyphAttrs(
    pfo: *const u8,
    i_mode: u32,
) -> *mut u8 {
    if i_mode != FO_ATTR_MODE_ROTATE {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let Some((fo, snap)) = resolve_font_obj(pfo) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    let is_vertical = (fo.fl_font_type & FO_VERT_FACE != 0) || snap.face.starts_with('@');
    if !is_vertical {
        return null_mut();
    }
    if let Some(existing) = snap.owner.glyph_attrs.get() {
        return existing.as_ptr() as *mut u8;
    }
    let face_off = snap.face_offset as usize;
    let Some(num_glyphs) = parse_sfnt_num_glyphs(&snap.bytes, face_off).map(u32::from) else {
        return null_mut();
    };
    let mask_len = (num_glyphs as usize).div_ceil(8);
    let mut mask = vec![0u8; mask_len];
    if let Some(pairs) = parse_sfnt_bmp_cmap(&snap.bytes, face_off, num_glyphs) {
        for (cp, gid) in pairs {
            if codepoint_rotates_in_vertical_mode(cp) {
                let idx = gid as usize;
                mask[idx / 8] |= 0x80 >> (idx % 8);
            }
        }
    }
    for gid in collect_gsub_vertical_glyphs(&snap.bytes, face_off, num_glyphs) {
        let idx = gid as usize;
        mask[idx / 8] &= !(0x80 >> (idx % 8));
    }

    let hdr_bytes = std::mem::size_of::<FdGlyphAttrHeader>();
    let total_bytes = hdr_bytes + mask.len();
    let words = total_bytes.div_ceil(8);
    let mut storage = Vec::<u64>::new();
    if storage.try_reserve_exact(words).is_err() {
        return null_mut();
    }
    storage.resize(words, 0);
    let mut boxed = storage.into_boxed_slice();
    let base = boxed.as_mut_ptr().cast::<u8>();
    base.cast::<FdGlyphAttrHeader>()
        .write_unaligned(FdGlyphAttrHeader {
            cj_this: total_bytes as u32,
            c_glyphs: num_glyphs,
            i_mode: FO_ATTR_MODE_ROTATE,
        });
    std::ptr::copy_nonoverlapping(mask.as_ptr(), base.add(hdr_bytes), mask.len());

    snap.owner.glyph_attrs.get_or_init(|| boxed).as_ptr() as *mut u8
}

struct LiveGlyphBatch {
    owner: Weak<gdi32::Realization>,
    _glyphs: Box<[GlyphData]>,
    _bitmaps: Vec<Box<[u8]>>,
    paths: Vec<usize>,
}

impl Drop for LiveGlyphBatch {
    fn drop(&mut self) {
        for &p in &self.paths {
            if p != 0 {
                unsafe { gdi_ext::NtGdiEngDeletePath(p as *mut u8) };
            }
        }
    }
}

fn glyph_batches() -> MutexGuard<'static, HashMap<u32, LiveGlyphBatch>> {
    static ALL: OnceLock<Mutex<HashMap<u32, LiveGlyphBatch>>> = OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// WDK `FONTOBJ_cGetGlyphs` (`winddi.h:2511`, `ntgdi.h:402`): translates up to
/// `c_glyph` `HGLYPH` handles into pointer-stable `GLYPHDATA` entries backed by
/// real CoreText-rendered 1bpp `GLYPHBITS` (`FO_GLYPHBITS`) or live vector
/// `PATHOBJ` outlines (`FO_PATHOBJ`) compatible with `NtGdiPATHOBJ_*`.
/// Returned pointers remain valid until the next `NtGdiFONTOBJ_cGetGlyphs` call
/// on the same font realization or font deletion.
pub unsafe extern "win64" fn NtGdiFONTOBJ_cGetGlyphs(
    pfo: *const u8,
    i_mode: u32,
    c_glyph: u32,
    phg: *const u32,
    ppv_glyph: *mut *mut c_void,
) -> u32 {
    if !matches!(i_mode, FO_GLYPHBITS | FO_PATHOBJ)
        || c_glyph == 0
        || !guest_buffer(ppv_glyph, 1, true)
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let batch_len = (c_glyph as usize).min(MAX_GLYPHS_PER_BATCH);
    if !guest_buffer(phg, batch_len, false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some((_, snap)) = resolve_font_obj(pfo) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(num_glyphs) = parse_sfnt_num_glyphs(&snap.bytes, snap.face_offset as usize).map(u32::from)
    else {
        return 0;
    };

    let mut handles = Vec::with_capacity(batch_len);
    for i in 0..batch_len {
        let hg = phg.add(i).read_unaligned();
        if hg >= num_glyphs {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return 0;
        }
        handles.push(hg);
    }

    let want_bits = i_mode == FO_GLYPHBITS;
    let want_path = i_mode == FO_PATHOBJ;
    let mut glyph_data = Vec::with_capacity(batch_len);
    let mut bitmaps: Vec<Box<[u8]>> = Vec::new();
    let mut paths: Vec<usize> = Vec::new();

    for &hg in &handles {
        let Some(rendered) =
            gdi32::realized_glyph_render(snap.id as usize, hg as u16, want_bits, want_path)
        else {
            for p in paths {
                if p != 0 {
                    gdi_ext::NtGdiEngDeletePath(p as *mut u8);
                }
            }
            return 0;
        };
        let gdf = if want_bits {
            let hdr_len = std::mem::size_of::<GlyphBitsHeader>();
            let body_len = rendered.bits.len().max(1);
            let mut buf = vec![0u8; hdr_len + body_len].into_boxed_slice();
            buf.as_mut_ptr()
                .cast::<GlyphBitsHeader>()
                .write_unaligned(GlyphBitsHeader {
                    origin_x: rendered.origin_x,
                    origin_y: rendered.origin_y,
                    cx: rendered.width,
                    cy: rendered.height,
                });
            if !rendered.bits.is_empty() {
                buf[hdr_len..hdr_len + rendered.bits.len()].copy_from_slice(&rendered.bits);
            }
            let ptr = buf.as_ptr() as usize;
            bitmaps.push(buf);
            ptr
        } else {
            let bounds_fx = [
                rendered.rcl_ink[0].saturating_mul(16),
                rendered.rcl_ink[1].saturating_mul(16),
                rendered.rcl_ink[2].saturating_mul(16),
                rendered.rcl_ink[3].saturating_mul(16),
            ];
            let ppo = gdi_ext::create_outline_path(bounds_fx, rendered.subpaths);
            if ppo.is_null() {
                for p in paths {
                    if p != 0 {
                        gdi_ext::NtGdiEngDeletePath(p as *mut u8);
                    }
                }
                return 0;
            }
            paths.push(ppo as usize);
            ppo as usize
        };
        glyph_data.push(GlyphData {
            gdf,
            hg,
            fx_d: rendered.advance_fx,
            fx_a: rendered.lsb_fx,
            fx_ab: rendered.ab_fx,
            fx_ink_top: rendered.ink_top_fx,
            fx_ink_bottom: rendered.ink_bottom_fx,
            rcl_ink: rendered.rcl_ink,
            ptq_d: rendered.ptq_d,
        });
    }

    let boxed_glyphs = glyph_data.into_boxed_slice();
    let out_ptr = boxed_glyphs.as_ptr() as *mut c_void;
    let new_batch = LiveGlyphBatch {
        owner: Arc::downgrade(&snap.owner),
        _glyphs: boxed_glyphs,
        _bitmaps: bitmaps,
        paths,
    };

    // Swap outside drop so evicted PATHOBJs are deleted without holding glyph_batches().
    let mut dropped: Vec<LiveGlyphBatch> = Vec::new();
    {
        let mut cache = glyph_batches();
        if cache.len() >= MAX_GLYPH_BATCH_CACHE {
            let dead: Vec<u32> = cache
                .iter()
                .filter(|(_, b)| b.owner.strong_count() == 0)
                .map(|(&k, _)| k)
                .collect();
            for k in dead {
                if let Some(old) = cache.remove(&k) {
                    dropped.push(old);
                }
            }
        }
        if let Some(old) = cache.insert(snap.id, new_batch) {
            dropped.push(old);
        }
    }
    drop(dropped);

    ppv_glyph.write_unaligned(out_ptr);
    batch_len as u32
}
