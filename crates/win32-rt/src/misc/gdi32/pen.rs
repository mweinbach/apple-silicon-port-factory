// Extended and enumerated pens adapted from Wine 12.0-rc2
// dlls/gdi32/objects.c, dlls/win32u/{pen,brush,dibdrv/objects}.c.
// Copyright 1993 Alexandre Julliard, 2011 Huw Davies for CodeWeavers,
// 2021 Jacek Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use pattern::{BS_DIBPATTERN, BS_DIBPATTERNPT, BS_PATTERN, BS_PATTERN8X8};

const PS_GEOMETRIC: u32 = 0x10000;
const PS_INSIDEFRAME: u32 = 6;
const PS_USERSTYLE: u32 = 7;
const PS_ALTERNATE: u32 = 8;

#[derive(Clone, Debug)]
pub(super) struct ExtendedPen {
    pub(super) brush: BrushData,
    client_hatch: usize,
    dashes: Vec<u32>,
}

impl PenData {
    pub(super) fn geometric(&self) -> bool {
        self.extended.is_some() && self.style & PS_GEOMETRIC != 0
    }

    pub(super) fn resolve(&mut self, dc: &DcState, objects: &HashMap<usize, Obj>) {
        self.color = dc.resolve_color(objects, self.color);
        if self.geometric() {
            let m = dc.world_to_vport;
            let scale = (m.eM11 as f64).hypot(m.eM12 as f64);
            self.width = gdi_round(scale * self.width as f64).max(1);
        }
        if let Some(ext) = &mut self.extended {
            ext.brush.color = self.color;
            if let Some(image) = &mut ext.brush.pattern {
                pattern::Pattern::resolve(image, dc, objects);
            }
        }
    }

    pub(super) fn serialize(&self, cb: i32, query: bool) -> Option<Vec<u8>> {
        if !query && cb < 16 {
            return None;
        }
        if let Some(ext) = &self.extended {
            let len = 28 + 4 * ext.dashes.len();
            if !query && (cb as usize) < len {
                return None;
            }
            let mut result = Vec::with_capacity(len);
            result.extend(self.style.to_le_bytes());
            result.extend(self.width.to_le_bytes());
            result.extend(ext.brush.style.to_le_bytes());
            result.extend(self.color.to_le_bytes());
            result.extend(ext.client_hatch.to_le_bytes());
            result.extend((ext.dashes.len() as u32).to_le_bytes());
            for value in &ext.dashes {
                result.extend(value.to_le_bytes());
            }
            return Some(result);
        }
        if self.style == PS_NULL && !query && cb == 32 {
            let mut out = vec![0; 32];
            out[..4].copy_from_slice(&PS_NULL.to_le_bytes());
            return Some(out);
        }
        Some(serialize_pen(self))
    }

    /// Device-space dash lengths for a geometric stroke. Leave room for
    /// projecting caps when applying a predefined dash pattern.
    pub(super) fn geometric_dashes(&self) -> Vec<f64> {
        let width = self.width.max(1) as f64;
        let entries: &[u32] = match self.style & 0xf {
            1 => &[3, 1],
            2 => &[1, 1],
            3 => &[3, 1, 1, 1],
            4 => &[3, 1, 1, 1, 1, 1],
            PS_USERSTYLE => {
                let dashes = &self.extended.as_ref().unwrap().dashes;
                return dashes.iter().map(|&v| v as f64).collect();
            }
            _ => return Vec::new(),
        };
        let trim = self.width > 1 && self.style & 0x300 != 0x200;
        entries
            .iter()
            .enumerate()
            .map(|(i, &n)| {
                let delta = if !trim {
                    0.0
                } else if i % 2 == 0 {
                    -1.0
                } else {
                    1.0
                };
                (n as f64 + delta) * width
            })
            .collect()
    }

    // The cosmetic dash unit on a raster device is three pixels. An odd
    // length array swaps foreground/background on every pass.
    pub(super) fn ink(&self, phase: i64) -> bool {
        let geometric = self.geometric();
        let kind = self.style & 0xf;
        let units: &[u32] = match (kind, geometric) {
            (1, true) => &[3, 1],
            (2, true) | (PS_ALTERNATE, _) => &[1, 1],
            (3, true) => &[3, 1, 1, 1],
            (4, true) => &[3, 1, 1, 1, 1, 1],
            (1..=4, false) if self.width > 1 => return true,
            (1, false) => &[18, 6],
            (2, false) => &[3, 3],
            (3, false) => &[9, 6, 3, 6],
            (4, false) => &[9, 3, 3, 3, 3, 3],
            (PS_USERSTYLE, _) => &self.extended.as_ref().unwrap().dashes,
            _ => return true,
        };
        let scale = match (kind, geometric) {
            (PS_USERSTYLE, false) => 3,
            (1..=4, true) => self.width.max(1) as i64,
            _ => 1,
        };
        let total = units.iter().map(|&v| v as i64).sum::<i64>();
        if total == 0 {
            return false;
        }
        let at = phase / scale;
        let mut rem = at.rem_euclid(total);
        let mut on = units.len() % 2 == 0 || at.div_euclid(total) & 1 == 0;
        for &length in units {
            rem -= length as i64;
            if rem < 0 {
                return on;
            }
            on = !on;
        }
        false
    }

    pub(super) fn sample(&self, dc: &DcState, x: i32, y: i32, on: bool) -> Option<[u8; 4]> {
        if !on {
            return (self.extended.is_none() && dc.bk_mode != 1)
                .then(|| colorref_to_rgba(dc.icm_color(dc.bk_color)));
        }
        if let Some(ext) = &self.extended {
            return paint::brush_at(dc, &ext.brush, x, y);
        }
        Some(colorref_to_rgba(self.color))
    }
}

fn invalid() -> usize {
    crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
    0
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn ext_create_pen(
    style: u32,
    width: u32,
    brush_style: u32,
    color: u32,
    client_hatch: usize,
    hatch: usize,
    style_count: u32,
    style_bits: *const u32,
    dib_size: u32,
) -> usize {
    let kind = style & 0xf;
    let geometric = style & PS_GEOMETRIC != 0;
    if kind != PS_USERSTYLE && (style_count != 0 || !style_bits.is_null()) {
        return invalid();
    }
    if kind == PS_NULL {
        return CreatePen(PS_NULL as i32, 0, 0);
    }
    if style & !0x1330f != 0
        || style & 0x300 == 0x300
        || style & 0x3000 == 0x3000
        || kind > PS_ALTERNATE
        || (kind == PS_INSIDEFRAME && !geometric)
        || (kind == PS_ALTERNATE && geometric)
        || (!geometric && (width != 1 || brush_style != BS_SOLID))
    {
        return invalid();
    }
    let Some(width) = (width as i32).checked_abs() else {
        return invalid();
    };
    let mut dashes = Vec::new();
    if kind == PS_USERSTYLE {
        if style_count as i32 <= 0 {
            return 0;
        }
        if style_count > 16 || !guest_buffer(style_bits, style_count as usize, false) {
            return invalid();
        }
        for i in 0..style_count as usize {
            dashes.push(style_bits.add(i).read_unaligned());
        }
        if geometric
            && (dashes.iter().any(|&v| v > i32::MAX as u32) || dashes.iter().all(|&v| v == 0))
        {
            return invalid();
        }
    }
    let mut brush = BrushData {
        style: brush_style,
        color,
        hatch,
        pattern: None,
    };
    match brush_style {
        BS_SOLID => (),
        BS_NULL => return CreatePen(PS_NULL as i32, 0, 0),
        BS_HATCHED if hatch <= HS_DIAGCROSS => (),
        BS_PATTERN | BS_PATTERN8X8 => {
            let m = objs().lock().unwrap();
            let Some(Obj::Bitmap(bitmap)) = m.get(&hatch) else {
                return invalid();
            };
            let Some(image) = pattern::Pattern::snapshot(bitmap) else {
                return invalid();
            };
            brush.style = BS_PATTERN;
            brush.color = 0;
            brush.pattern = Some(Arc::new(image));
        }
        BS_DIBPATTERNPT => {
            let Some(image) = pattern::Pattern::packed(hatch as *const u8, color, dib_size) else {
                return invalid();
            };
            brush.color = 0;
            brush.pattern = Some(Arc::new(image));
        }
        _ => return invalid(),
    }
    let pen = PenData {
        style,
        width,
        color: brush.color,
        extended: Some(ExtendedPen {
            brush,
            client_hatch,
            dashes,
        }),
    };
    let h = NEXT.fetch_add(4, Ordering::Relaxed);
    objs().lock().unwrap().insert(h, Obj::Pen(pen));
    h
}

pub unsafe extern "win64" fn ExtCreatePen(
    style: u32,
    width: u32,
    brush: *const u8,
    style_count: u32,
    style_bits: *const u32,
) -> usize {
    if !guest_buffer(brush, 16, false) {
        return invalid();
    }
    let kind = brush.cast::<u32>().read_unaligned();
    let color = brush.add(4).cast::<u32>().read_unaligned();
    let hatch = brush.add(8).cast::<usize>().read_unaligned();
    if kind != BS_DIBPATTERN {
        return ext_create_pen(
            style,
            width,
            kind,
            color,
            hatch,
            hatch,
            style_count,
            style_bits,
            0,
        );
    }
    use crate::kernel32::memory::{GlobalLock, GlobalSize, GlobalUnlock};
    let handle = hatch as HANDLE;
    let bits = GlobalLock(handle);
    if bits.is_null() {
        return 0;
    }
    let len = GlobalSize(handle);
    let pen = if len == 0 {
        invalid()
    } else {
        ext_create_pen(
            style,
            width,
            BS_DIBPATTERNPT,
            color,
            hatch,
            bits as usize,
            style_count,
            style_bits,
            len.min(u32::MAX as usize) as u32,
        )
    };
    GlobalUnlock(handle);
    pen
}

const SOLID_COLORS: [u32; 16] = [
    0x000000, 0xffffff, 0x0000ff, 0x00ff00, 0xff0000, 0x00ffff, 0xff00ff, 0xffff00, 0x000080,
    0x008000, 0x008080, 0x800000, 0x800080, 0x808000, 0x808080, 0xc0c0c0,
];

fn enumerate(kind: u32, mut callback: impl FnMut([u32; 4]) -> i32) -> i32 {
    let mut result = 0;
    for color in SOLID_COLORS {
        result = match kind {
            OBJ_PEN => callback([PS_SOLID, 1, 0, color]),
            OBJ_BRUSH => callback([BS_SOLID, color, 0, 0]),
            _ => return 0,
        };
        if result == 0 {
            return 0;
        }
    }
    if kind == OBJ_BRUSH {
        for hatch in 0..=HS_DIAGCROSS {
            result = callback([BS_HATCHED, 0, hatch as u32, 0]);
            if result == 0 {
                break;
            }
        }
    }
    result
}

pub unsafe extern "win64" fn EnumObjects(
    _hdc: usize,
    kind: i32,
    callback: usize,
    param: isize,
) -> i32 {
    if callback == 0 {
        return 0;
    }
    // No GDI locks cross the guest callback. Each invocation receives its
    // own mutable, pointer-aligned LOGPEN/LOGBRUSH in the Win64 layout.
    enumerate(kind as u32, |words| {
        let mut object = [
            (words[0] as u64) | ((words[1] as u64) << 32),
            (words[2] as u64) | ((words[3] as u64) << 32),
        ];
        crate::call_guest8(
            callback,
            object.as_mut_ptr() as u64,
            param as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as i32
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn unaligned_extlogpen_size_hatch_and_user_style_ownership() {
        unsafe {
            let mut descriptor = [0u8; 17];
            let brush = descriptor.as_mut_ptr().add(1);
            brush
                .cast::<[u32; 2]>()
                .write_unaligned([BS_HATCHED, 0x123456]);
            brush.add(8).cast::<usize>().write_unaligned(4);
            let mut input = [0u8; 13];
            let lengths = input.as_mut_ptr().add(1).cast::<u32>();
            lengths.cast::<[u32; 3]>().write_unaligned([2, 1, 4]);
            let style = PS_GEOMETRIC | 0x2200 | PS_USERSTYLE;
            let pen = ExtCreatePen(style, (-3i32) as u32, brush, 3, lengths);
            assert_ne!(pen, 0);
            descriptor.fill(0xff);
            input.fill(0xff);
            assert_eq!(GetObjectType(pen), OBJ_EXTPEN);
            assert_eq!(GetObjectW(pen, 0, null_mut()), 40);
            let mut storage = [0xcc; 42];
            let dest = storage.as_mut_ptr().add(1);
            assert_eq!(GetObjectA(pen, 39, dest), 0);
            assert_eq!(storage, [0xcc; 42]);
            assert_eq!(GetObjectW(pen, 40, dest), 40);
            assert_eq!(
                dest.cast::<[u32; 10]>().read_unaligned(),
                [style, 3, BS_HATCHED, 0x123456, 4, 0, 3, 2, 1, 4]
            );
            assert_eq!((storage[0], storage[41]), (0xcc, 0xcc));
            let dc = CreateCompatibleDC(0);
            let prev = SelectObject(dc, pen);
            assert_eq!(GetCurrentObject(dc, OBJ_PEN), pen);
            assert_eq!(SelectObject(dc, prev), pen);
            assert_eq!(DeleteObject(pen), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn invalid_extended_pen_inputs_and_null_normalization() {
        unsafe {
            let solid = [BS_SOLID, 0x193438, 0, 0];
            let brush = solid.as_ptr().cast();
            let bad = [0u32; 16];
            let negative = [1u32, u32::MAX];
            for (kind, width, count, dashes) in [
                (PS_SOLID, 2, 0, null()),
                (PS_INSIDEFRAME, 1, 0, null()),
                (PS_GEOMETRIC | PS_ALTERNATE, 2, 0, null()),
                (PS_GEOMETRIC, 1, 1, bad.as_ptr()),
                (PS_USERSTYLE, 1, 1, null()),
                (PS_USERSTYLE, 1, 17, bad.as_ptr()),
                (PS_GEOMETRIC | PS_USERSTYLE, 5, 2, bad.as_ptr()),
                (PS_GEOMETRIC | PS_USERSTYLE, 5, 2, negative.as_ptr()),
            ] {
                crate::teb::set_last_error(123);
                assert_eq!(ExtCreatePen(kind, width, brush, count, dashes), 0);
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            }
            let empty = [BS_NULL, 0, 0, 0];
            let p = ExtCreatePen(PS_GEOMETRIC, 4, empty.as_ptr().cast(), 0, null());
            assert_eq!(GetObjectType(p), OBJ_PEN);
            assert_eq!(GetObjectA(p, 32, null_mut()), 16);
            let mut info = [0xccu32; 8];
            assert_eq!(GetObjectW(p, 32, info.as_mut_ptr().cast()), 32);
            assert_eq!(info, [PS_NULL, 0, 0, 0, 0, 0, 0, 0]);
            assert_eq!(DeleteObject(p), TRUE);
        }
    }

    #[test]
    fn alternate_and_odd_cosmetic_dash_array_follow_the_raster_phase() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 24, 4);
            let old = SelectObject(dc, bm);
            let brush = [BS_SOLID, 0xabcdef, 0, 0];
            let a = ExtCreatePen(PS_ALTERNATE, 1, brush.as_ptr().cast(), 0, null());
            let pattern = [2u32, 1, 1];
            let b = ExtCreatePen(PS_USERSTYLE, 1, brush.as_ptr().cast(), 3, pattern.as_ptr());
            assert_ne!(a, 0);
            assert_ne!(b, 0);
            let saved = SelectObject(dc, a);
            assert_eq!(LineTo(dc, 24, 0), TRUE);
            assert_eq!(SelectObject(dc, b), a);
            MoveToEx(dc, 0, 1, null_mut());
            assert_eq!(LineTo(dc, 24, 1), TRUE);
            for x in 0..24 {
                assert_eq!(GetPixel(dc, x, 0), if x % 2 == 0 { 0xabcdef } else { 0 });
                assert_eq!(
                    GetPixel(dc, x, 1),
                    if matches!(x,0..=5|9..=11|18..=20) {
                        0xabcdef
                    } else {
                        0
                    }
                );
            }
            SelectObject(dc, saved);
            SelectObject(dc, old);
            DeleteObject(a);
            DeleteObject(b);
            DeleteObject(bm);
            DeleteDC(dc);
        }
    }

    #[test]
    fn brush_enumeration_returns_last_callback_value_and_stops_immediately() {
        let mut seen = vec![];
        assert_eq!(
            enumerate(OBJ_BRUSH, |object| {
                seen.push(object);
                -43
            }),
            -43
        );
        assert_eq!(seen.len(), 22);
        assert_eq!(seen[2], [BS_SOLID, 0xff, 0, 0]);
        assert_eq!(seen[21], [BS_HATCHED, 0, 5, 0]);
        seen.clear();
        assert_eq!(
            enumerate(OBJ_PEN, |object| {
                seen.push(object);
                (seen.len() < 4) as i32
            }),
            0
        );
        assert_eq!(seen.len(), 4);
        assert_eq!(seen[3], [PS_SOLID, 1, 0, 0xff00]);
        assert_eq!(enumerate(OBJ_FONT, |_| panic!()), 0);
    }
}
