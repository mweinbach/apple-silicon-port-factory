//! Interpret classic Windows Metafile records for GDI+ bounds, enumeration
//! and conversion. Adapted from Wine 12.0-rc2
//! dlls/gdi32/{enhmetafile,metafile,emfdc,metadc,text}.c and
//! dlls/win32u/{emfdrv,mapping}.c. Copyright (C) 1993 Alexandre Julliard,
//! 1994 David W. Metcalfe, 1996 Niels de Carpentier, Albrecht Kleine and
//! Huw Davies, 1998 Douglas Ridgway, 1999 Huw D M Davies, 2016 Alexandre
//! Julliard, 2021 Jacek Caban for CodeWeavers. Text handling copyright
//! 1997 Alex Korobka, 2002, 2003 Shachar Shemesh, 2007 Maarten Lankhorst,
//! 2010 CodeWeavers, Aric Stewart.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    device_dpi, dword, pixel_bounds, word, Arc, Decoded, GpRect, GpRectF, Header, Parsed, EMR_EOF,
    EMR_GDICOMMENT, EMR_HEADER, INVALID_DATA, MAX_OWNED_BYTES, STATUS_INVALID_PARAMETER,
    STATUS_NOT_IMPLEMENTED, STATUS_OUT_OF_MEMORY,
};

use crate::{kernel32::string, misc::gdi32};

mod bitmap;

// Plain WMF has no frame. SetWinMetaFileBits replays it against the display
// reference DC. The metadata pass and the optional EMF writer share this
// interpreter so mapping changes and record geometry cannot drift apart.
#[derive(Clone, Copy)]
struct WmfMap {
    window: [i32; 2],
    viewport: [i32; 2],
    window_size: [i32; 2],
    viewport_size: [i32; 2],
    mode: u16,
    mono_colors: [u32; 2],
    layout: u16,
    rel_abs: u16,
    mapper_flags: u32,
    current: [i32; 2],
    font: Option<LogFont>,
    palette: Option<usize>,
    align: u16,
    extra: i32,
    justify: [i32; 2],
}

struct WmfBounds {
    device: [i32; 2],
    mm: [i32; 2],
    map: WmfMap,
    saved: Vec<WmfMap>,
    bounds: Option<[i32; 4]>,
    writer: Option<WmfConversion>,
    measure: Option<MeasureDc>,
    slots: Vec<Option<WmfObject>>,
    free: std::collections::BinaryHeap<std::cmp::Reverse<usize>>,
    max_objects: usize,
    palette_entries: usize,
    region_bytes: usize,
}

impl WmfBounds {
    fn new(device: [i32; 2], mm: [i32; 2]) -> Self {
        Self {
            device,
            mm,
            map: WmfMap {
                window: [0; 2],
                viewport: [0; 2],
                window_size: device,
                viewport_size: device,
                mode: 8,
                mono_colors: [0, 0xffffff],
                layout: 0,
                rel_abs: 1,
                mapper_flags: 0,
                current: [0; 2],
                font: None,
                palette: None,
                align: 0,
                extra: 0,
                justify: [0; 2],
            },
            saved: Vec::new(),
            bounds: None,
            writer: None,
            measure: None,
            slots: Vec::new(),
            free: std::collections::BinaryHeap::new(),
            max_objects: 0,
            palette_entries: 0,
            region_bytes: 0,
        }
    }

    fn emit(&mut self, kind: u32, fields: &[u32], tail: &[u8]) -> Parsed<()> {
        if let Some(w) = &mut self.writer {
            w.emit(kind, fields, tail)?;
        }
        Ok(())
    }

    fn set_mode(&mut self, mode: u16) -> Parsed<()> {
        if mode == self.map.mode {
            return Ok(());
        }
        match mode {
            1 => {
                self.map.viewport_size = [1; 2];
                self.map.window_size = [1; 2];
            }
            2..=7 => {
                // Low/high metric, low/high English, twips, isotropic.
                // The positive Y axis faces upwards in these modes.
                let units = [254, 2540, 100, 1000, 1440, 254][mode as usize - 2] as i64;
                for axis in 0..2 {
                    let n = i64::from(self.mm[axis]) * 10 * units;
                    self.map.window_size[axis] =
                        i32::try_from((n + 127) / 254).map_err(|_| INVALID_DATA)?;
                }
                self.map.viewport_size = [
                    self.device[0],
                    self.device[1].checked_neg().ok_or(INVALID_DATA)?,
                ];
            }
            8 => {} // MM_ANISOTROPIC preserves both extents.
            _ => return Err(INVALID_DATA),
        }
        // SetMapMode can reset the extents under LAYOUT_RTL but the
        // device remains anisotropic until layout returns to left-to-right.
        if self.map.layout & 1 == 0 {
            self.map.mode = mode;
        }
        Ok(())
    }

    fn fix_isotropic(&mut self) -> Parsed<()> {
        if self.map.mode == 7 {
            let physical = |i: usize| {
                (self.map.viewport_size[i] as f64 * self.mm[i] as f64
                    / (self.device[i] as f64 * self.map.window_size[i] as f64))
                    .abs()
            };
            let scales = [physical(0), physical(1)];
            if scales.iter().any(|s| *s <= 0. || !s.is_finite()) {
                return Err(INVALID_DATA);
            }
            let axis = usize::from(scales[0] <= scales[1]);
            let size = self.map.viewport_size[axis];
            let corrected =
                (size as f64 * scales[1 - axis] / scales[axis]).round_ties_even() as i32;
            self.map.viewport_size[axis] = if corrected == 0 {
                size.signum()
            } else {
                corrected
            };
        }
        Ok(())
    }

    fn include(&mut self, point: [i32; 2]) -> Parsed<()> {
        let mut mapped = [0; 2];
        for axis in 0..2 {
            let distance = point[axis] as f64 - self.map.window[axis] as f64;
            let p = distance * self.map.viewport_size[axis] as f64
                / self.map.window_size[axis] as f64
                + self.map.viewport[axis] as f64;
            if !p.is_finite() || p < i32::MIN as f64 || p > i32::MAX as f64 {
                return Err(INVALID_DATA);
            }
            mapped[axis] = p.round_ties_even() as i32;
        }
        if self.map.layout & 1 != 0 {
            mapped[0] = self.device[0]
                .checked_sub(1)
                .and_then(|v| v.checked_sub(mapped[0]))
                .ok_or(INVALID_DATA)?;
        }
        let [x, y] = mapped;
        let b = self.bounds.get_or_insert([x, y, x, y]);
        b[0] = b[0].min(x);
        b[1] = b[1].min(y);
        b[2] = b[2].max(x);
        b[3] = b[3].max(y);
        Ok(())
    }

    fn polygon(&mut self, function: u16, params: &[u8]) -> Parsed<()> {
        let first = word(params, 0)? as usize;
        let multiple = function == 0x0538;
        let mut fields = Vec::new();
        let (offset, count) = if multiple {
            if first == 0 || first > (params.len() - 2) / 2 {
                return Err(INVALID_DATA);
            }
            fields
                .try_reserve_exact(6 + first)
                .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            fields.resize(6, 0);
            let mut total = 0;
            for i in 0..first {
                let n = word(params, 2 + i * 2)?;
                if n < 2 || n > i16::MAX as u16 {
                    return Err(INVALID_DATA);
                }
                fields.push(u32::from(n));
                total += n as usize;
            }
            fields[4] = first as u32;
            fields[5] = total as u32;
            (2 + first * 2, total)
        } else {
            (2, first)
        };
        if count < 2 || count > (params.len() - offset) / 4 {
            return Err(INVALID_DATA);
        }
        let points = &params[offset..offset + count * 4];
        let mut rect = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        for xy in points.chunks_exact(4) {
            let x = word(xy, 0)? as i16 as i32;
            let y = word(xy, 2)? as i16 as i32;
            rect[0] = rect[0].min(x);
            rect[1] = rect[1].min(y);
            rect[2] = rect[2].max(x);
            rect[3] = rect[3].max(y);
        }
        self.include([rect[0], rect[1]])?;
        self.include([rect[2], rect[3]])?;
        let bounds = rect.map(|v| v as u32);
        if multiple {
            fields[..4].copy_from_slice(&bounds);
            self.emit(91, &fields, points) // POLYPOLYGON16
        } else {
            let kind = if function == 0x0324 { 86 } else { 87 };
            let [l, t, r, b] = bounds;
            self.emit(kind, &[l, t, r, b, count as u32], points)
        }
    }

    // Report the first unsupported opcode at its point of interpretation.
    // Metadata parsing and conversion share this diagnostic and the status.
    fn apply(&mut self, operation: &str, function: u16, p: &[u8]) -> Parsed<()> {
        let result = self.record(function, p);
        if result == Err(STATUS_NOT_IMPLEMENTED) {
            log::warn!(
                "gdiplus.dll!{operation} cannot process WMF record {function:#06x} ({} bytes)",
                p.len()
            );
        }
        result
    }

    fn record(&mut self, function: u16, p: &[u8]) -> Parsed<()> {
        let signed = |i| word(p, i).map(|v| v as i16 as i32);
        let point = |i| -> Parsed<[i32; 2]> { Ok([signed(i + 2)?, signed(i)?]) };
        match function {
            0x001e => {
                // Match the playback stack's resource limit.
                if self.saved.len() >= 1024 {
                    return Err(STATUS_OUT_OF_MEMORY);
                }
                self.saved
                    .try_reserve(1)
                    .map_err(|_| STATUS_OUT_OF_MEMORY)?;
                self.saved.push(self.map);
                self.emit(33, &[], &[])
            }
            0x0127 => {
                let depth = self.saved.len() as i32;
                let level = signed(0)?;
                let relative = if level > 0 { level - depth - 1 } else { level };
                if relative >= 0 || relative < -depth {
                    return Err(INVALID_DATA);
                }
                self.saved.truncate((depth + relative + 1) as usize);
                self.map = self.saved.pop().ok_or(INVALID_DATA)?;
                self.emit(34, &[relative as u32], &[])
            }
            0x0231 => {
                self.map.mapper_flags = dword(p, 0)?;
                self.emit(16, &[self.map.mapper_flags], &[])
            }
            0x0149 => {
                // MS-WMF META_SETLAYOUT includes a reserved WORD after Layout.
                let layout = dword(p, 0)? as u16;
                if layout & !9 != 0 {
                    return Err(STATUS_NOT_IMPLEMENTED);
                }
                if layout & 1 != 0 {
                    self.map.mode = 8;
                }
                self.map.layout = layout;
                self.emit(115, &[u32::from(layout)], &[])
            }
            0x0201 | 0x0209 => {
                let color = dword(p, 0)?;
                let background = function == 0x0201;
                self.map.mono_colors[usize::from(background)] = color;
                self.emit(if background { 25 } else { 24 }, &[color], &[])
            }
            0x0102 | 0x0103 | 0x0104 | 0x0106 | 0x0107 | 0x012e => {
                let value = word(p, 0)?;
                // gdi32/dc.c rejects these modes before writing an EMR.
                // Do not publish malformed DC state to a callback.
                let kind = match (function, value) {
                    (0x0102, 1 | 2) => 18, // SETBKMODE
                    (0x0103, _) => {
                        self.set_mode(value)?;
                        17
                    }
                    (0x0104, 1..=16) => 20, // SETROP2
                    (0x0106, 1 | 2) => 19,  // SETPOLYFILLMODE
                    (0x0107, 1..=4) => 21,  // SETSTRETCHBLTMODE
                    (0x012e, _) => {
                        self.map.align = value;
                        22
                    } // SETTEXTALIGN
                    _ => return Err(INVALID_DATA),
                };
                self.emit(kind, &[u32::from(value)], &[])
            }
            0x020b | 0x020d | 0x020f | 0x0211 => {
                let mut origin = point(0)?;
                let window = matches!(function, 0x020b | 0x020f);
                let current = if window {
                    &mut self.map.window
                } else {
                    &mut self.map.viewport
                };
                if matches!(function, 0x020f | 0x0211) {
                    for axis in 0..2 {
                        origin[axis] = current[axis]
                            .checked_add(origin[axis])
                            .ok_or(INVALID_DATA)?;
                    }
                }
                *current = origin;
                self.emit(if window { 10 } else { 12 }, &origin.map(|v| v as u32), &[])
            }
            0x020c | 0x020e => {
                let ext = point(0)?;
                let window = function == 0x020c;
                if self.map.mode >= 7 {
                    if ext.contains(&0) {
                        return Err(INVALID_DATA);
                    }
                    if window {
                        self.map.window_size = ext;
                    } else {
                        self.map.viewport_size = ext;
                    }
                    self.fix_isotropic()?;
                }
                self.emit(if window { 9 } else { 11 }, &ext.map(|v| v as u32), &[])
            }
            0x0410 | 0x0412 => {
                let factors = [signed(6)?, signed(4)?, signed(2)?, signed(0)?];
                let window = function == 0x0410;
                if self.map.mode >= 7 {
                    if factors.contains(&0) {
                        return Err(INVALID_DATA);
                    }
                    let ext = if window {
                        &mut self.map.window_size
                    } else {
                        &mut self.map.viewport_size
                    };
                    for axis in 0..2 {
                        let scaled = (i64::from(ext[axis]) * i64::from(factors[2 * axis]))
                            / i64::from(factors[2 * axis + 1]);
                        ext[axis] = i32::try_from(scaled).map_err(|_| INVALID_DATA)?;
                        if ext[axis] == 0 {
                            ext[axis] = 1;
                        }
                    }
                    self.fix_isotropic()?;
                }
                self.emit(
                    if window { 32 } else { 31 },
                    &factors.map(|v| v as u32),
                    &[],
                )
            }
            0x0213 | 0x0214 => {
                let next = point(0)?;
                let line = function == 0x0213;
                if line {
                    self.include(self.map.current)?;
                    self.include(next)?;
                }
                self.map.current = next;
                self.emit(if line { 54 } else { 27 }, &next.map(|v| v as u32), &[])
            }
            0x0220 => self.emit(26, &point(0)?.map(|v| v as u32), &[]),
            0x0415 | 0x0416 => {
                let fields = [signed(6)?, signed(4)?, signed(2)?, signed(0)?];
                self.emit(
                    if function == 0x0415 { 29 } else { 30 },
                    &fields.map(|v| v as u32),
                    &[],
                )
            }
            0x0419 | 0x0548 => {
                let (offset, mode) = if function == 0x0548 {
                    (2, word(p, 0)?)
                } else {
                    (0, 0)
                };
                if mode > 1 {
                    return Err(INVALID_DATA);
                }
                let [x, y] = point(offset + 4)?;
                // A flood depends on neighboring pixels and has no finite
                // geometric extent. EMFDC does not grow bounds for this record.
                self.emit(
                    53,
                    &[x as u32, y as u32, dword(p, offset)?, u32::from(mode)],
                    &[],
                )
            }
            0x041f => {
                let pos = point(4)?;
                self.include(pos)?;
                self.emit(15, &[pos[0] as u32, pos[1] as u32, dword(p, 0)?], &[])
            }
            0x0418 | 0x041b | 0x061c | 0x0817 | 0x081a | 0x0830 => {
                let skip = match function {
                    0x061c => 4,
                    0x0817 | 0x081a | 0x0830 => 8,
                    _ => 0,
                };
                let [x0, y0] = point(skip)?;
                let [x1, y1] = point(skip + 4)?;
                if x0 == x1 || y0 == y1 {
                    // GDI omits degenerate rectangles from the output DC.
                    return Ok(());
                }
                // GM_COMPATIBLE uses inclusive lower-right coordinates.
                let rect = [x0.min(x1), y0.min(y1), x0.max(x1) - 1, y0.max(y1) - 1];
                let [l, t, r, b] = rect.map(|v| v as u32);
                if skip == 8 {
                    let kind = match function {
                        0x0817 => 45,
                        0x0830 => 46,
                        _ => 47,
                    };
                    let start = point(4)?;
                    let end = point(0)?;
                    self.arc_bounds(rect, start, end, kind == 47)?;
                    let [sx, sy] = start.map(|v| v as u32);
                    let [ex, ey] = end.map(|v| v as u32);
                    return self.emit(kind, &[l, t, r, b, sx, sy, ex, ey], &[]);
                }
                self.include([rect[0], rect[1]])?;
                self.include([rect[2], rect[3]])?;
                if skip == 4 {
                    let [w, h] = point(0)?.map(|v| v as u32);
                    self.emit(44, &[l, t, r, b, w, h], &[])
                } else {
                    self.emit(if function == 0x0418 { 42 } else { 43 }, &[l, t, r, b], &[])
                }
            }
            0x06ff | 0x0228 | 0x0429 | 0x012a | 0x012b | 0x012c => self.region(function, p),
            0x00f7 | 0x0234 | 0x0035 | 0x0436 | 0x0037 | 0x0139 => self.palette(function, p),
            0x0142 => self.pattern_brush(p),
            0x01f9 => self.ddb_pattern(p),
            0x061d | 0x0922 | 0x0940 | 0x0b23 | 0x0b41 | 0x0d33 | 0x0f43 => self.blit(function, p),
            0x0324 | 0x0325 | 0x0538 => self.polygon(function, p),
            0x02fa | 0x02fb | 0x02fc | 0x012d | 0x01f0 => self.object(function, p),
            0x0108 => {
                // Character and break spacing are folded into EMRTEXT.offDx.
                self.map.extra = signed(0)?;
                Ok(())
            }
            0x020a => {
                self.map.justify = [signed(2)?, signed(0)?];
                Ok(())
            }
            0x0521 | 0x0a32 => self.text(function, p),
            0x0626 => {
                let data = comment(p)?;
                self.emit(EMR_GDICOMMENT, &[data.len() as u32], data)
            }
            0x0105 => {
                // Wine gdi32/dc.c SetRelAbs is a saved DC attribute.
                // Unlike SetMapMode it emits no enhanced record and does
                // not adjust coordinates already stored in the WMF.
                let mode = word(p, 0)?;
                if !matches!(mode, 1 | 2) {
                    return Err(INVALID_DATA);
                }
                self.map.rel_abs = mode;
                Ok(())
            }
            _ => Err(STATUS_NOT_IMPLEMENTED),
        }
    }

    // The bounding rectangle of a partial sweep includes both endpoints,
    // each axis extremum it crosses, and the center only for pie sectors.
    fn arc_bounds(
        &mut self,
        rect: [i32; 4],
        start: [i32; 2],
        end: [i32; 2],
        pie: bool,
    ) -> Parsed<()> {
        use std::f64::consts::{FRAC_PI_2, TAU};
        let [l, t, r, b] = rect;
        // Arc and Chord draw a full ellipse when the endpoints coincide.
        // Like the GDI drawing path, also recognize two points identifying
        // the same ray. Doubled coordinates preserve half-pixel centers.
        let direction =
            |[x, y]: [i32; 2]| (i64::from(2 * x - l - r - 1), i64::from(2 * y - t - b - 1));
        let (ax, ay) = direction(start);
        let (bx, by) = direction(end);
        if start == end || ax * by == ay * bx && ax * bx + ay * by > 0 {
            self.include([l, t])?;
            return self.include([r, b]);
        }
        let cx = (l + r + 1) / 2;
        let cy = (t + b + 1) / 2;
        let rx = ((r - l + 1) / 2) as f64;
        let ry = ((b - t + 1) / 2) as f64;
        let angle = |[x, y]: [i32; 2]| ((cy - y) as f64).atan2((x - cx) as f64);
        let a = angle(start);
        let z = angle(end);
        let intercept = |theta: f64| {
            [
                (cx as f64 + rx * theta.cos()) as i32,
                (cy as f64 - ry * theta.sin()) as i32,
            ]
        };
        let [x0, y0] = intercept(a);
        let [x1, y1] = intercept(z);
        let mut bounds = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
        let a = a.rem_euclid(TAU);
        let mut z = z.rem_euclid(TAU);
        if z < a {
            z += TAU;
        }
        for q in 0..=8 {
            if (a..=z).contains(&(q as f64 * FRAC_PI_2)) {
                let axis = [2, 1, 0, 3][q % 4];
                bounds[axis] = rect[axis];
            }
        }
        self.include([bounds[0], bounds[1]])?;
        self.include([bounds[2], bounds[3]])?;
        if pie {
            self.include([cx, cy])?;
        }
        Ok(())
    }

    fn device_frame(&self) -> Parsed<[i32; 4]> {
        if self.device.into_iter().any(|v| v <= 0) || self.mm.into_iter().any(|v| v <= 0) {
            return Err(INVALID_DATA);
        }
        let mut frame = [0; 4];
        for (i, v) in self
            .bounds
            .unwrap_or([0, 0, -1, -1])
            .into_iter()
            .enumerate()
        {
            // rclFrame stores signed LONGs. Validate them in the metadata
            // pass too, before returning an image that cannot be enumerated.
            let coordinate = i64::from(v)
                .checked_mul(100 * i64::from(self.mm[i % 2]))
                .ok_or(INVALID_DATA)?
                / i64::from(self.device[i % 2]);
            frame[i] = i32::try_from(coordinate).map_err(|_| INVALID_DATA)?;
        }
        Ok(frame)
    }

    fn frame(&self) -> Parsed<(f32, f32, GpRect, GpRectF)> {
        let dx = device_dpi(self.device[0], self.mm[0])?;
        let dy = device_dpi(self.device[1], self.mm[1])?;
        let (bounds, image_bounds) = pixel_bounds(self.device_frame()?.map(i64::from), dx, dy)?;
        Ok((dx, dy, bounds, image_bounds))
    }
}

// LOGFONT16 packs five SHORTs, eight single-byte fields and an ANSI name.
// The EMF object carries the complete 320-byte EXTLOGFONTW.
type LogFont = [u8; 92];

enum WmfObject {
    Palette(WmfPalette),
    Brush,
    Pen,
    Region(Arc<WmfRegion>),
    Font(LogFont),
}

fn font_record(data: &[u8]) -> Parsed<LogFont> {
    let mut font = [0; 92];
    for i in 0..5 {
        let value = word(data, 2 * i)? as i16 as i32;
        font[4 * i..4 * i + 4].copy_from_slice(&value.to_le_bytes());
    }
    font[20..28].copy_from_slice(data.get(10..18).ok_or(INVALID_DATA)?);
    let name = data.get(18..).ok_or(INVALID_DATA)?;
    if name.is_empty() {
        return Err(INVALID_DATA);
    }
    let n = name.iter().take(32).position(|b| *b == 0).unwrap_or(32);
    let bytes = name.get(..n).ok_or(INVALID_DATA)?;
    let units =
        unsafe { string::mb_to_wide(string::GetACP(), 0, bytes) }.map_err(|_| INVALID_DATA)?;
    for (dst, unit) in font[28..]
        .chunks_exact_mut(2)
        .zip(units.into_iter().take(31))
    {
        dst.copy_from_slice(&unit.to_le_bytes());
    }
    Ok(font)
}

const ETO_PDY: u32 = 0x2000;

struct TextRun<'a> {
    point: [i32; 2],
    options: u32,
    rect: [i32; 4],
    bytes: &'a [u8],
    widths: &'a [u8],
}

impl<'a> TextRun<'a> {
    fn parse(function: u16, data: &'a [u8]) -> Parsed<Self> {
        let short = |i| word(data, i).map(|v| v as i16 as i32);
        let mut rect = [0, 0, -1, -1];
        if function == 0x0521 {
            let count = word(data, 0)? as usize;
            let end = 2 + ((count + 1) & !1);
            if data.len() != end + 4 {
                return Err(INVALID_DATA);
            }
            return Ok(Self {
                point: [short(end + 2)?, short(end)?],
                options: 0,
                rect,
                bytes: &data[2..2 + count],
                widths: &[],
            });
        }
        let point = [short(2)?, short(0)?];
        let count = word(data, 4)? as usize;
        let options = u32::from(word(data, 6)?);
        if options & !(6 | ETO_PDY) != 0 {
            return Err(STATUS_NOT_IMPLEMENTED);
        }
        let start = if options & 6 != 0 {
            rect = [short(8)?, short(10)?, short(12)?, short(14)?];
            16
        } else {
            8
        };
        let end = start + ((count + 1) & !1);
        let widths = data.get(end..).ok_or(INVALID_DATA)?;
        if options & ETO_PDY != 0 {
            // ETO_PDY needs a signed (x, y) displacement per input byte.
            if widths.len() != count * 4 {
                return Err(INVALID_DATA);
            }
        } else if !widths.is_empty() && widths.len() != count * 2 {
            return Err(INVALID_DATA);
        }
        Ok(Self {
            point,
            options,
            rect,
            bytes: &data[start..start + count],
            widths,
        })
    }

    // ExtTextOutA accepts an advance per byte. A double-byte code page
    // consumes both advances for its corresponding Unicode character.
    fn advances(&self, cp: u32, count: usize) -> Parsed<Vec<i32>> {
        let stride = if self.options & ETO_PDY != 0 { 2 } else { 1 };
        let mut widths = Vec::new();
        widths
            .try_reserve_exact(count * stride)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        let mut pos = 0;
        while pos < self.bytes.len() {
            let paired = self.bytes.get(pos + 1).is_some_and(|&trail| trail != 0)
                && unsafe { string::IsDBCSLeadByteEx(cp, self.bytes[pos]) } != 0;
            for axis in 0..stride {
                let at = 2 * (pos * stride + axis);
                let mut advance = word(self.widths, at)? as i16 as i32;
                if paired {
                    advance += word(self.widths, at + 2 * stride)? as i16 as i32;
                }
                widths.push(advance);
            }
            pos += 1 + usize::from(paired);
        }
        if widths.len() != count * stride {
            return Err(STATUS_NOT_IMPLEMENTED);
        }
        Ok(widths)
    }
}

// One measurement DC per interpreter, refreshed only after selecting a
// different logical font. All handles are private and closed before any
// guest enumeration callback receives a record.
struct MeasureDc {
    hdc: usize,
    hfont: usize,
    selected: Option<LogFont>,
    mapper_flags: u32,
}

impl Drop for MeasureDc {
    fn drop(&mut self) {
        unsafe {
            gdi32::DeleteDC(self.hdc);
            if self.hfont != 0 {
                gdi32::DeleteObject(self.hfont);
            }
        }
    }
}

impl MeasureDc {
    fn new(selected: Option<LogFont>, mapper_flags: u32) -> Parsed<Self> {
        unsafe {
            let hdc = gdi32::CreateCompatibleDC(0);
            if hdc == 0 {
                return Err(STATUS_OUT_OF_MEMORY);
            }
            let mut dc = Self {
                hdc,
                hfont: 0,
                selected,
                mapper_flags,
            };
            if gdi32::SetMapperFlags(hdc, mapper_flags) == u32::MAX {
                return Err(INVALID_DATA);
            }
            if let Some(font) = &dc.selected {
                dc.hfont = gdi32::CreateFontIndirectW(font.as_ptr());
                if dc.hfont == 0 || gdi32::SelectObject(hdc, dc.hfont) == 0 {
                    return Err(INVALID_DATA);
                }
            }
            Ok(dc)
        }
    }

    fn measure(&self, map: &WmfMap, run: &TextRun<'_>) -> Parsed<MeasuredText> {
        let hdc = self.hdc;
        let cp = unsafe { gdi32::GdiGetCodePage(hdc) };
        if cp == 0 {
            return Err(STATUS_NOT_IMPLEMENTED);
        }
        let units = unsafe { string::mb_to_wide(cp, 0, run.bytes) }.map_err(|_| INVALID_DATA)?;
        let mut widths = Vec::new();
        let mut size = gdi32::SIZE { cx: 0, cy: 0 };
        let mut metrics = gdi32::TEXTMETRICW::default();
        if !units.is_empty() {
            let implicit = run.widths.is_empty();
            if implicit {
                widths
                    .try_reserve_exact(units.len())
                    .map_err(|_| STATUS_OUT_OF_MEMORY)?;
                widths.resize(units.len(), 0i32);
            }
            let target = if implicit {
                widths.as_mut_ptr()
            } else {
                std::ptr::null_mut()
            };
            unsafe {
                let [extra, breaks] = map.justify;
                if gdi32::SetRelAbs(hdc, i32::from(map.rel_abs)) == 0
                    || gdi32::SetTextCharacterExtra(hdc, map.extra) == i32::MIN
                    || gdi32::SetTextJustification(hdc, extra, breaks) == 0
                    || gdi32::GetTextExtentExPointW(
                        hdc,
                        units.as_ptr(),
                        units.len() as i32,
                        -1,
                        std::ptr::null_mut(),
                        target,
                        &mut size,
                    ) == 0
                    || map.align & 24 == 24 && gdi32::GetTextMetricsW(hdc, &mut metrics) == 0
                {
                    return Err(INVALID_DATA);
                }
            }
            if implicit {
                let mut prev = 0;
                for cur in &mut widths {
                    let end = *cur;
                    *cur = end.checked_sub(prev).ok_or(INVALID_DATA)?;
                    prev = end;
                }
            } else {
                widths = run.advances(cp, units.len())?;
                size.cx = widths
                    .iter()
                    .step_by(if run.options & ETO_PDY != 0 { 2 } else { 1 })
                    .try_fold(0i32, |width, v| width.checked_add(*v))
                    .ok_or(INVALID_DATA)?;
            }
        }
        Ok(MeasuredText {
            units,
            widths,
            width: size.cx,
            height: size.cy,
            descent: metrics.tmDescent,
        })
    }
}

struct MeasuredText {
    units: Vec<u16>,
    widths: Vec<i32>,
    width: i32,
    height: i32,
    descent: i32,
}

impl MeasuredText {
    // Positive ETO_PDY values raise the next glyph. Only positions used
    // by glyphs expand ink bounds. The final advance affects TA_UPDATECP.
    fn vertical(&self) -> (i64, i64, i64) {
        let (mut top, mut bottom, mut advance) = (0, 0, 0i64);
        if self.widths.len() == self.units.len() * 2 {
            for pair in self.widths.chunks_exact(2) {
                top = top.min(advance);
                bottom = bottom.max(advance);
                advance -= i64::from(pair[1]);
            }
        }
        (top, bottom, advance)
    }

    fn bounds(&self, point: [i32; 2], align: u16) -> Parsed<[i32; 4]> {
        let [x, y] = point.map(i64::from);
        let w = i64::from(self.width);
        let h = i64::from(self.height);
        let (l, r) = match align & 6 {
            0 => (x, x + w + 1),
            2 => (x - w - 1, x),
            6 => (x - w / 2 - 1, x + w / 2 + 1),
            _ => return Err(INVALID_DATA),
        };
        let (above, below, _) = self.vertical();
        let (top, bottom) = (y + above, y + below);
        let (t, b) = match align & 24 {
            0 => (top, bottom + h + 1),
            8 => (top - h - 1, bottom),
            24 => (top - h - 1, bottom + i64::from(self.descent) + 1),
            _ => return Err(INVALID_DATA),
        };
        let mut rect = [0; 4];
        for (dst, v) in rect.iter_mut().zip([l, t, r, b]) {
            *dst = i32::try_from(v).map_err(|_| INVALID_DATA)?;
        }
        Ok(rect)
    }
}

impl WmfBounds {
    fn text(&mut self, function: u16, data: &[u8]) -> Parsed<()> {
        let run = TextRun::parse(function, data)?;
        let align = self.map.align;
        if align & !31 != 0 || self.map.layout & 1 != 0 && !run.bytes.is_empty() {
            return Err(STATUS_NOT_IMPLEMENTED);
        }
        if self.measure.as_ref().is_none_or(|dc| {
            dc.selected != self.map.font || dc.mapper_flags != self.map.mapper_flags
        }) {
            self.measure = Some(MeasureDc::new(self.map.font, self.map.mapper_flags)?);
        }
        let measured = self
            .measure
            .as_ref()
            .ok_or(INVALID_DATA)?
            .measure(&self.map, &run)?;
        let point = if align & 1 != 0 {
            self.map.current
        } else {
            run.point
        };
        let bounds = measured.bounds(point, align)?;
        self.include([bounds[0], bounds[1]])?;
        self.include([bounds[2], bounds[3]])?;
        if align & 1 != 0 {
            let angle = match &self.map.font {
                Some(font) => -(dword(font, 8)? as i32 as f64) * std::f64::consts::PI / 1800.,
                None => 0.,
            };
            let (sin, cos) = angle.sin_cos();
            let (dx, dy) = (measured.width as f64, measured.vertical().2 as f64);
            let direction = match align & 6 {
                0 => 1.,  // TA_LEFT advances past the text.
                2 => -1., // TA_RIGHT starts one advance before the anchor.
                _ => 0.,  // TA_CENTER does not change the current position.
            };
            let offset = [dx * cos - dy * sin, dx * sin + dy * cos];
            for (current, delta) in self.map.current.iter_mut().zip(offset) {
                let next = i64::from(*current) + (direction * delta).round_ties_even() as i64;
                *current = i32::try_from(next).map_err(|_| INVALID_DATA)?;
            }
        }
        if self.writer.is_none() {
            return Ok(());
        }
        let scale = |axis: usize| {
            (100.0 * self.mm[axis] as f32 / self.device[axis] as f32
                * self.map.viewport_size[axis] as f32
                / self.map.window_size[axis] as f32)
                .to_bits()
        };
        let [x, y] = run.point.map(|v| v as u32);
        let [l, t, r, b] = bounds.map(|v| v as u32);
        let [cl, ct, cr, cb] = run.rect.map(|v| v as u32);
        let n = measured.units.len();
        let chars = (n * 2 + 3) & !3;
        let mut tail = Vec::new();
        tail.try_reserve_exact(chars + measured.widths.len() * 4)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        for c in measured.units {
            tail.extend_from_slice(&c.to_le_bytes());
        }
        tail.resize(chars, 0);
        for w in measured.widths {
            tail.extend_from_slice(&w.to_le_bytes());
        }
        self.emit(
            84,
            &[
                l,
                t,
                r,
                b,
                1,
                scale(0),
                scale(1),
                x,
                y,
                n as u32,
                76,
                run.options,
                cl,
                ct,
                cr,
                cb,
                76 + chars as u32,
            ],
            &tail,
        )
    }
}

// Classic regions are horizontal bands with repeated point-count trailers.
// EMF has no corresponding region object handle. Inline canonical RGNDATA
// in each drawing or clipping record while still occupying the WMF slot.
struct WmfRegion {
    bounds: [i32; 4],
    data: Vec<u8>,
}

impl WmfRegion {
    fn parse(p: &[u8], serialize: bool) -> Parsed<Self> {
        if word(p, 2)? != 6 {
            return Err(INVALID_DATA);
        }
        let size = word(p, 8)? as usize;
        // Wine's metadc includes rdFunction in RegionSize. Some files
        // count only the bytes in the Region object itself.
        if size != p.len() && size != p.len() + 2 {
            return Err(INVALID_DATA);
        }
        let count = word(p, 10)?;
        let maximum = word(p, 12)?;
        let mut input = p.get(22..).ok_or(INVALID_DATA)?;
        let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        let mut prev_y = i32::MIN;
        let mut data = if serialize { vec![0; 32] } else { Vec::new() };
        let mut rects = 0u32;
        for _ in 0..count {
            let n = word(input, 0)?;
            if n & 1 != 0 || n > maximum {
                return Err(INVALID_DATA);
            }
            let end = 6 + 2 * n as usize;
            if word(input, end)? != n {
                return Err(INVALID_DATA);
            }
            let top = word(input, 2)? as i16 as i32;
            let bottom = word(input, 4)? as i16 as i32;
            if top < prev_y || top >= bottom {
                return Err(INVALID_DATA);
            }
            prev_y = bottom;
            let mut prev_x = i32::MIN;
            if serialize {
                data.try_reserve(n as usize * 8)
                    .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            }
            for span in input[6..end].chunks_exact(4) {
                let left = word(span, 0)? as i16 as i32;
                let right = word(span, 2)? as i16 as i32;
                if left < prev_x || left >= right {
                    return Err(INVALID_DATA);
                }
                prev_x = right;
                bounds[0] = bounds[0].min(left);
                bounds[1] = bounds[1].min(top);
                bounds[2] = bounds[2].max(right);
                bounds[3] = bounds[3].max(bottom);
                if serialize {
                    for value in [left, top, right, bottom] {
                        data.extend_from_slice(&value.to_le_bytes());
                    }
                }
                rects += 1;
            }
            input = &input[end + 2..];
        }
        if !input.is_empty() {
            return Err(INVALID_DATA);
        }
        if rects == 0 {
            bounds = [0; 4];
        }
        if serialize {
            let [l, t, r, b] = bounds.map(|v| v as u32);
            for (dst, value) in
                data[..32]
                    .chunks_exact_mut(4)
                    .zip([32, 1, rects, rects * 16, l, t, r, b])
            {
                dst.copy_from_slice(&value.to_le_bytes());
            }
        }
        Ok(Self { bounds, data })
    }
}

impl WmfBounds {
    fn region(&mut self, function: u16, p: &[u8]) -> Parsed<()> {
        const RGN_COPY: u32 = 5;
        if function == 0x06ff {
            let region = WmfRegion::parse(p, self.writer.is_some())?;
            if region.data.len() > MAX_OWNED_BYTES - self.region_bytes {
                return Err(STATUS_OUT_OF_MEMORY);
            }
            self.region_bytes += region.data.len();
            self.allocate(WmfObject::Region(Arc::new(region)))?;
            return Ok(());
        }
        let (kind, index) = match function {
            0x0228 => (71, word(p, 2)?),
            0x0429 => (72, word(p, 6)?),
            0x012a => (73, word(p, 0)?),
            0x012b => (74, word(p, 0)?),
            0x012c | 0x012d => (75, word(p, 0)?),
            _ => return Err(INVALID_DATA),
        };
        if function == 0x012c && index == 0 {
            return self.emit(75, &[0, RGN_COPY], &[]);
        }
        let Some(Some(WmfObject::Region(r))) = self.slots.get(index as usize) else {
            return Err(INVALID_DATA);
        };
        let n = r.data.len() as u32;
        let r = Arc::clone(r);
        if kind == 75 {
            return self.emit(75, &[n, RGN_COPY], &r.data);
        }
        let [left, top, right, bottom] = r.bounds;
        if left < right && top < bottom {
            self.include([left, top])?;
            self.include([right - 1, bottom - 1])?;
        }
        let [l, t, rr, b] = [left, top, right - 1, bottom - 1].map(|v| v as u32);
        if matches!(kind, 71 | 72) {
            let brush = word(p, if kind == 71 { 0 } else { 4 })? as usize;
            if !matches!(self.slots.get(brush), Some(Some(WmfObject::Brush))) {
                return Err(INVALID_DATA);
            }
            let id = brush as u32 + 1;
            if kind == 71 {
                self.emit(71, &[l, t, rr, b, n, id], &r.data)
            } else {
                let w = word(p, 2)? as i16 as i32 as u32;
                let h = word(p, 0)? as i16 as i32 as u32;
                self.emit(72, &[l, t, rr, b, n, id, w, h], &r.data)
            }
        } else {
            self.emit(kind, &[l, t, rr, b, n], &r.data)
        }
    }
}

// MS-WMF 2.2.1.3, 2.3.4.3, 2.3.4.11 and 2.3.5.1/9/19. Palette
// references survive SaveDC. Preserve RGB for monochrome DDB blits and
// flags for AnimatePalette, which affects only PC_RESERVED entries.
#[derive(Default)]
struct WmfPalette {
    colors: Vec<[u8; 4]>,
    charged: usize,
}

impl WmfPalette {
    fn resize(&mut self, count: usize, allocated: &mut usize) -> Parsed<()> {
        if count == 0 {
            return Err(INVALID_DATA);
        }
        let extra = count.saturating_sub(self.charged);
        // The player charges eight bytes per logical palette entry.
        if extra > MAX_OWNED_BYTES / 8 - *allocated {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        self.colors
            .try_reserve_exact(count.saturating_sub(self.colors.len()))
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        self.colors.resize(count, [0; 4]);
        *allocated += extra;
        self.charged += extra;
        Ok(())
    }

    fn entries(data: &[u8]) -> Parsed<(usize, &[u8])> {
        let start = word(data, 0)? as usize;
        let count = word(data, 2)? as usize;
        if count == 0 || data.len() != 4 + count * 4 {
            return Err(INVALID_DATA);
        }
        let entries = &data[4..];
        if entries.chunks_exact(4).any(|e| e[3] & !7 != 0) {
            return Err(INVALID_DATA);
        }
        Ok((start, entries))
    }
}

impl WmfBounds {
    fn palette(&mut self, function: u16, p: &[u8]) -> Parsed<()> {
        match function {
            0x00f7 => {
                let (version, data) = WmfPalette::entries(p)?;
                if version != 0x300 {
                    return Err(INVALID_DATA);
                }
                let mut pal = WmfPalette::default();
                pal.resize(data.len() / 4, &mut self.palette_entries)?;
                for (dst, entry) in pal.colors.iter_mut().zip(data.chunks_exact(4)) {
                    dst.copy_from_slice(entry);
                }
                let id = self.allocate(WmfObject::Palette(pal))?;
                if let Some(out) = &mut self.writer {
                    out.note_palette(data)?;
                    out.emit(49, &[id], p)?;
                }
                return Ok(());
            }
            0x0234 => {
                // MS-WMF uses one WORD. The older two-WORD variant has a
                // foreground/background selector before the object index.
                let i = match p.len() {
                    2 => word(p, 0)?,
                    4 => word(p, 2)?,
                    _ => return Err(INVALID_DATA),
                } as usize;
                if !matches!(self.slots.get(i), Some(Some(WmfObject::Palette(_)))) {
                    return Err(INVALID_DATA);
                }
                self.map.palette = Some(i);
                return self.emit(48, &[i as u32 + 1], &[]);
            }
            0x0035 => {
                if !p.is_empty() {
                    return Err(INVALID_DATA);
                }
                return self.emit(52, &[], &[]);
            }
            _ => {}
        }
        let i = self.map.palette.ok_or(INVALID_DATA)?;
        let Some(Some(WmfObject::Palette(pal))) = self.slots.get_mut(i) else {
            return Err(INVALID_DATA);
        };
        let id = i as u32 + 1;
        if function == 0x0139 {
            let n = word(p, 0)? as usize;
            pal.resize(n, &mut self.palette_entries)?;
            return self.emit(51, &[id, n as u32], &[]);
        }
        let (start, data) = WmfPalette::entries(p)?;
        let entries = pal
            .colors
            .get_mut(start..start + data.len() / 4)
            .ok_or(INVALID_DATA)?;
        let animate = function == 0x0436;
        let mut cursor = 0;
        while cursor < entries.len() {
            if animate && entries[cursor][3] & 1 == 0 {
                cursor += 1;
                continue;
            }
            let first = cursor;
            while cursor < entries.len() && (!animate || entries[cursor][3] & 1 != 0) {
                entries[cursor].copy_from_slice(&data[4 * cursor..4 * cursor + 4]);
                cursor += 1;
            }
            if let Some(out) = &mut self.writer {
                out.emit(
                    50,
                    &[id, (start + first) as u32, (cursor - first) as u32],
                    &data[4 * first..4 * cursor],
                )?;
            }
        }
        Ok(())
    }
}

impl WmfConversion {
    // Like emfdc_add_palette_entry, build a first-seen RGB palette for
    // EMR_EOF. Preserve per-entry flags in the logical palette records only.
    fn note_palette(&mut self, entries: &[u8]) -> Parsed<()> {
        for entry in entries.chunks_exact(4) {
            let rgb = dword(entry, 0)? & 0xff_ffff;
            if self.colors.contains(&rgb) {
                continue;
            }
            self.colors
                .try_reserve(1)
                .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            self.palette
                .try_reserve(1)
                .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            self.colors.insert(rgb);
            self.palette.push(rgb);
        }
        Ok(())
    }

    fn eof(&mut self) -> Parsed<u32> {
        let mut fields = std::mem::take(&mut self.palette);
        let n = (fields.len() - 2) as u32;
        fields[0] = n;
        fields.try_reserve(1).map_err(|_| STATUS_OUT_OF_MEMORY)?;
        fields.push(20 + 4 * n);
        self.emit(EMR_EOF, &fields, &[])?;
        Ok(n)
    }
}

fn visit_wmf(data: &[u8], mut visit: impl FnMut(u16, &[u8]) -> Parsed<()>) -> Parsed<(u16, usize)> {
    if !matches!(word(data, 0)?, 1 | 2) || word(data, 2)? != 9 {
        return Err(INVALID_DATA);
    }
    let version = word(data, 4)?;
    let bytes = (dword(data, 6)? as usize)
        .checked_mul(2)
        .ok_or(INVALID_DATA)?;
    let max_words = dword(data, 12)?;
    let mut body = data.get(18..bytes).ok_or(INVALID_DATA)?;
    loop {
        let words = dword(body, 0)?;
        let function = word(body, 4)?;
        if words < 3 || (max_words != 0 && words > max_words) {
            return Err(INVALID_DATA);
        }
        let len = (words as usize).checked_mul(2).ok_or(INVALID_DATA)?;
        let (record, rest) = body.split_at_checked(len).ok_or(INVALID_DATA)?;
        if function == 0 {
            if !rest.is_empty() || words != 3 {
                return Err(INVALID_DATA);
            }
            break;
        }
        visit(function, &record[6..])?;
        body = rest;
    }
    Ok((version, bytes))
}

pub(crate) fn validated_wmf_len(data: &[u8]) -> Option<usize> {
    visit_wmf(data, |_, _| Ok(())).ok().map(|(_, bytes)| bytes)
}

// ESCAPE(MFCOMMENT) carries a WORD length followed by uninterpreted bytes.
// No printer driver or guest procedure receives escape data.
fn comment(p: &[u8]) -> Parsed<&[u8]> {
    let escape = word(p, 0)?;
    let n = word(p, 2)? as usize;
    if p.len() != 4 + ((n + 1) & !1) {
        return Err(INVALID_DATA);
    }
    if escape != 15 {
        return Err(STATUS_NOT_IMPLEMENTED);
    }
    let bytes = &p[4..4 + n];
    // An ordinary WMF annotation cannot be reclassified as EMF+ commands.
    if bytes.starts_with(b"EMF+") {
        return Err(STATUS_NOT_IMPLEMENTED);
    }
    Ok(bytes)
}

struct Embedded {
    data: Vec<u8>,
    header: Header,
    bounds: GpRectF,
}

// Wine's SetWinMetaFileBits first attempts to restore the original enhanced
// metafile from a checksummed WMFC sequence. All lengths are relative to the
// declared record and the 2-byte-packed chunk prefix. Invalid alternate data
// falls back to the ordinary WMF commands, never a partially restored EMF.
fn embedded(input: &[u8]) -> Parsed<Option<Embedded>> {
    if input.get(22..26) != Some(&[0x26, 0x06, 15, 0]) || input.get(28..32) != Some(b"WMFC") {
        return Ok(None);
    }
    let Some(len) = validated_wmf_len(input) else {
        return Err(INVALID_DATA);
    };
    let file = &input[..len];
    let checksum = file.chunks_exact(2).fold(0u16, |acc, w| {
        acc.wrapping_add(u16::from_le_bytes([w[0], w[1]]))
    });
    if checksum != 0 {
        return Ok(None);
    }
    let Some(total) = dword(file, 58).ok().map(|v| v as usize) else {
        return Ok(None);
    };
    let Some(chunks) = dword(file, 46).ok() else {
        return Ok(None);
    };
    if total < 108
        || total > len
        || total > MAX_OWNED_BYTES
        || chunks == 0
        || chunks as usize > len / 44
    {
        return Ok(None);
    }
    let mut data = Vec::new();
    data.try_reserve_exact(total)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    let mut left = chunks;
    let parsed = visit_wmf(file, |function, p| {
        if left == 0 {
            return Ok(());
        }
        if function != 0x0626 {
            return Err(INVALID_DATA);
        }
        let c = comment(p)?;
        if !c.starts_with(b"WMFC")
            || dword(c, 4)? != 1
            || dword(c, 8)? != 0x10000
            || dword(c, 14)? != 0
            || dword(c, 18)? != chunks
            || dword(c, 30)? as usize != total
        {
            return Err(INVALID_DATA);
        }
        let size = dword(c, 22)? as usize;
        if size == 0
            || size != c.len() - 34
            || size > total - data.len()
            || dword(c, 26)? as usize != total - data.len() - size
        {
            return Err(INVALID_DATA);
        }
        data.extend_from_slice(&c[34..]);
        left -= 1;
        Ok(())
    });
    if parsed.is_err() || left != 0 || data.len() != total || dword(&data, 48) != Ok(total as u32) {
        return Ok(None);
    }
    let Ok((header, bounds)) = super::emf(&data) else {
        return Ok(None);
    };
    Ok(Some(Embedded {
        data,
        header,
        bounds,
    }))
}

pub(super) fn raw(data: &[u8], operation: &str) -> Parsed<Decoded> {
    wmf_parts(data, &[], Some(display_bounds()), operation)
}

pub(super) fn placeable(data: &[u8], file: &[u8]) -> Parsed<Decoded> {
    wmf_parts(data, file, None, "")
}

fn wmf_parts(
    data: &[u8],
    file: &[u8],
    mut playback: Option<WmfBounds>,
    operation: &str,
) -> Parsed<Decoded> {
    let nested = embedded(data)?;
    if let Some(state) = &mut playback {
        state.max_objects = word(data, 10)? as usize;
    }
    let (version, bytes) = if nested.is_some() {
        // embedded() already validated framing up to the declared EOF.
        (word(data, 4)?, dword(data, 6)? as usize * 2)
    } else {
        visit_wmf(data, |function, params| {
            if let Some(state) = &mut playback {
                state.apply(operation, function, params)?;
            }
            Ok(())
        })?
    };
    let kind = if playback.is_some() { 1 } else { 2 };
    let (dpi_x, dpi_y, bounds, image_bounds) = if let Some(state) = playback {
        if let Some(ref source) = nested {
            (
                source.header.dpi_x,
                source.header.dpi_y,
                source.header.bounds,
                source.bounds,
            )
        } else {
            state.frame()?
        }
    } else {
        let inch = word(file, 14)? as i16;
        let x = word(file, 6)? as i16 as i32;
        let y = word(file, 8)? as i16 as i32;
        let width = word(file, 10)? as i16 as i32 - x;
        let height = word(file, 12)? as i16 as i32 - y;
        if inch <= 0 {
            return Err(INVALID_DATA);
        }
        (
            inch as f32,
            inch as f32,
            GpRect {
                x,
                y,
                width,
                height,
            },
            GpRectF {
                x: x as f32 / inch as f32,
                y: y as f32 / inch as f32,
                width: width as f32,
                height: height as f32,
            },
        )
    };
    let mut raw = [0; 88];
    raw[..18].copy_from_slice(&data[..18]);
    Ok(Decoded {
        header: Header {
            kind,
            size: bytes as u32,
            version: version as u32,
            flags: nested.as_ref().map_or(0, |m| m.header.flags),
            dpi_x,
            dpi_y,
            bounds,
            raw,
            plus_size: nested.as_ref().map_or(0, |m| m.header.plus_size),
            logical_x: nested.as_ref().map_or(0, |m| m.header.logical_x),
            logical_y: nested.as_ref().map_or(0, |m| m.header.logical_y),
        },
        bounds: image_bounds,
        embedded: nested.map(|m| m.data),
    })
}

fn display_bounds() -> WmfBounds {
    use crate::misc::gdi32::GetDeviceCaps;
    unsafe {
        WmfBounds::new(
            [GetDeviceCaps(0, 8), GetDeviceCaps(0, 10)],
            [GetDeviceCaps(0, 4), GetDeviceCaps(0, 6)],
        )
    }
}

// SetWinMetaFileBits replays a WMF into an anisotropic, display-referenced
// enhanced metafile. Enumerate only fully converted records. In particular,
// no synthetic GDIP_WMF_RECORD_BASE values reach an EMF playback callback.
struct WmfConversion {
    output: Vec<u8>,
    count: u32,
    colors: std::collections::HashSet<u32>,
    palette: Vec<u32>,
}

impl WmfConversion {
    fn emit(&mut self, kind: u32, fields: &[u32], tail: &[u8]) -> Parsed<()> {
        self.emit_parts(kind, fields, tail, &[])
    }

    fn emit_parts(&mut self, kind: u32, fields: &[u32], info: &[u8], tail: &[u8]) -> Parsed<()> {
        let len = 8 + fields.len() * 4 + ((info.len() + tail.len() + 3) & !3);
        if len > MAX_OWNED_BYTES - self.output.len() {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        self.output
            .try_reserve(len)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        let end = self.output.len() + len;
        self.output.extend_from_slice(&kind.to_le_bytes());
        self.output.extend_from_slice(&(len as u32).to_le_bytes());
        for value in fields {
            self.output.extend_from_slice(&value.to_le_bytes());
        }
        self.output.extend_from_slice(info);
        self.output.extend_from_slice(tail);
        self.output.resize(end, 0);
        self.count += 1;
        Ok(())
    }
}
impl WmfBounds {
    // A WMF allocate operation takes the first vacant table slot. EMF slot
    // zero is reserved for the metafile itself.
    fn allocate(&mut self, object: WmfObject) -> Parsed<u32> {
        if let Some(std::cmp::Reverse(i)) = self.free.pop() {
            self.slots[i] = Some(object);
            return Ok(i as u32 + 1);
        }
        if self.slots.len() >= self.max_objects || self.slots.len() >= u16::MAX as usize - 1 {
            return Err(INVALID_DATA);
        }
        self.slots
            .try_reserve(1)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        self.slots.push(Some(object));
        Ok(self.slots.len() as u32)
    }

    fn object(&mut self, function: u16, p: &[u8]) -> Parsed<()> {
        let signed = |i| word(p, i).map(|v| v as i16 as i32);
        match function {
            0x02fa => {
                let object = self.allocate(WmfObject::Pen)?;
                self.emit(
                    38,
                    &[
                        object,
                        u32::from(word(p, 0)?),
                        signed(2)? as u32,
                        signed(4)? as u32,
                        dword(p, 6)?,
                    ],
                    &[],
                )
            }
            0x02fb => {
                let font = font_record(p)?;
                let object = self.allocate(WmfObject::Font(font))?;
                let mut ext = [0; 320];
                ext[..92].copy_from_slice(&font);
                ext[308..318].fill(1); // PANOSE.PAN_NO_FIT
                self.emit(82, &[object], &ext)
            }
            0x02fc => {
                let object = self.allocate(WmfObject::Brush)?;
                self.emit(
                    39,
                    &[
                        object,
                        u32::from(word(p, 0)?),
                        dword(p, 2)?,
                        u32::from(word(p, 6)?),
                    ],
                    &[],
                )
            }
            0x012d | 0x01f0 => {
                let i = word(p, 0)? as usize;
                let object = self
                    .slots
                    .get(i)
                    .and_then(Option::as_ref)
                    .ok_or(INVALID_DATA)?;
                let region = matches!(object, WmfObject::Region(_));
                let kind = if function == 0x01f0 {
                    if let WmfObject::Region(r) = object {
                        self.region_bytes -= r.data.len();
                    }
                    if let WmfObject::Palette(pal) = object {
                        self.palette_entries -= pal.charged;
                        for dc in self.saved.iter_mut().chain(std::iter::once(&mut self.map)) {
                            if dc.palette == Some(i) {
                                dc.palette = None;
                            }
                        }
                    }
                    self.slots[i] = None;
                    self.free.try_reserve(1).map_err(|_| STATUS_OUT_OF_MEMORY)?;
                    self.free.push(std::cmp::Reverse(i));
                    if region {
                        return Ok(());
                    }
                    40 // DELETEOBJECT
                } else {
                    match object {
                        WmfObject::Font(font) => self.map.font = Some(*font),
                        WmfObject::Palette(_) => return Err(INVALID_DATA),
                        WmfObject::Region(_) => return self.region(function, p),
                        WmfObject::Brush | WmfObject::Pen => {}
                    }
                    37 // SELECTOBJECT
                };
                self.emit(kind, &[i as u32 + 1], &[])
            }
            _ => Err(STATUS_NOT_IMPLEMENTED),
        }
    }
}

// Only ordinary records reach this path. A verified embedded EMF is
// retained directly by the image at load time.
pub(super) fn convert(data: &[u8], operation: &str) -> Parsed<Arc<Vec<u8>>> {
    convert_with_device(data, operation, display_bounds(), 8, None)
}

// SetWinMetaFileBits first restores a checksummed WMFC sequence verbatim.
// Otherwise METAFILEPICT supplies the initial map mode and HIMETRIC frame.
pub(crate) fn win_metafile_to_emf(
    data: &[u8],
    device: [i32; 2],
    mm: [i32; 2],
    picture: [i32; 3],
) -> Parsed<Arc<Vec<u8>>> {
    if let Some(emf) = embedded(data)? {
        return Ok(Arc::new(emf.data));
    }
    let [mode, x, y] = picture;
    if !(1..=8).contains(&mode) || device.iter().chain(&mm).any(|&v| v <= 0) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let frame = (mode >= 7 && x > 0 && y > 0).then_some([0, 0, x, y]);
    convert_with_device(
        data,
        "SetWinMetaFileBits",
        WmfBounds::new(device, mm),
        mode as u16,
        frame,
    )
}

fn convert_with_device(
    data: &[u8],
    operation: &str,
    mut state: WmfBounds,
    mode: u16,
    frame: Option<[i32; 4]>,
) -> Parsed<Arc<Vec<u8>>> {
    let mut w = WmfConversion {
        output: vec![0; 108],
        count: 1,
        colors: std::collections::HashSet::new(),
        palette: vec![0, 16], // nPalEntries and offPalEntries
    };
    state.max_objects = word(data, 10)? as usize;
    // Preserve the original WMF inside GDICOMMENT_WINDOWS_METAFILE.
    let len = data.len() as u32;
    if mode != 1 {
        w.emit(
            EMR_GDICOMMENT,
            &[len + 24, 0x43494447, 0x80000001, 0x300, 0, 0, len],
            data,
        )?;
    }
    state.set_mode(mode)?;
    let mut size = state.device.map(|v| v as u32);
    if let Some(rect) = frame {
        for i in 0..2 {
            let denominator = i64::from(state.mm[i]) * 100;
            let n = (i64::from(rect[2 + i]) * i64::from(state.device[i]) + denominator / 2)
                / denominator;
            let extent = i32::try_from(n.max(1)).map_err(|_| INVALID_DATA)?;
            size[i] = extent as u32;
            state.map.window_size[i] = extent;
            state.map.viewport_size[i] = extent;
        }
        state.fix_isotropic()?;
    }
    w.emit(17, &[mode as u32], &[])?;
    w.emit(11, &size, &[])?;
    w.emit(9, &size, &[])?;
    state.writer = Some(w);
    visit_wmf(data, |function, p| state.apply(operation, function, p))?;
    let mut w = state.writer.take().ok_or(INVALID_DATA)?;
    let palette_count = w.eof()?;
    let bytes = w.output.len() as u32;
    let mut put = |off: usize, v: u32| w.output[off..off + 4].copy_from_slice(&v.to_le_bytes());
    for (offset, value) in [
        (0, EMR_HEADER),
        (4, 108),
        (40, 0x464d4520),
        (44, 0x10000),
        (48, bytes),
        (52, w.count),
        (56, state.slots.len() as u32 + 1),
        (68, palette_count),
    ] {
        put(offset, value);
    }
    for (i, value) in state
        .bounds
        .unwrap_or([0, 0, -1, -1])
        .into_iter()
        .enumerate()
    {
        put(8 + 4 * i, value as u32);
    }
    for (i, value) in frame
        .unwrap_or(state.device_frame()?)
        .into_iter()
        .enumerate()
    {
        put(24 + 4 * i, value as u32);
    }
    for i in 0..2 {
        put(72 + 4 * i, state.device[i] as u32);
        put(80 + 4 * i, state.mm[i] as u32);
        put(
            100 + 4 * i,
            state.mm[i].checked_mul(1000).ok_or(INVALID_DATA)? as u32,
        );
    }
    Ok(Arc::new(w.output))
}

#[cfg(test)]
mod tests;
