//! Bitmap16 and packed DIB records for classic WMF. Adapted from Wine
//! 12.0-rc2 dlls/gdi32/{metafile,emfdc,metadc}.c and dlls/win32u/bitmap.c.
//! Copyright (C) 1993 Alexandre Julliard, 1994 David W. Metcalfe,
//! 1996 Niels de Carpentier, Albrecht Kleine and Huw Davies, 1998 Huw D M
//! Davies, 2016 Alexandre Julliard, 2021 Jacek Caban for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::{aligned_stride, MAX_IMAGE_DIM};
use super::{
    dword, word, Parsed, WmfBounds, WmfObject, INVALID_DATA, MAX_OWNED_BYTES,
    STATUS_NOT_IMPLEMENTED, STATUS_OUT_OF_MEMORY,
};
use crate::misc::gdi32;

// MS-WMF 2.2.2.1 uses a ten-byte Bitmap16 header and top-down, WORD
// aligned device rows. META_CREATEPATTERNBRUSH inserts a four-byte
// placeholder and eighteen reserved bytes before its pattern bits.
pub(super) struct Bitmap16<'a> {
    width: u32,
    height: u32,
    depth: u16,
    stride: usize,
    bits: &'a [u8],
}

impl<'a> Bitmap16<'a> {
    pub(super) fn parse(data: &'a [u8], pattern: bool) -> Parsed<Self> {
        let width = word(data, 2)? as i16;
        let height = word(data, 4)? as i16;
        let stride = word(data, 6)? as i16;
        let packed = word(data, 8)?;
        if width <= 0 || height <= 0 || stride <= 0 || packed as u8 != 1 {
            return Err(INVALID_DATA);
        }
        let start = if pattern { 32 } else { 10 };
        Self::rows(
            width as u32,
            height as u32,
            packed >> 8,
            Some(stride as usize),
            data.get(start..).ok_or(INVALID_DATA)?,
        )
    }

    // gdi32/metafile.c also plays an older DDB with individual WORDs for
    // planes and depth. In this layout there is no leading bmType.
    fn word_header(data: &'a [u8]) -> Parsed<Self> {
        if word(data, 6)? != 1 {
            return Err(INVALID_DATA);
        }
        Self::rows(
            u32::from(word(data, 0)?),
            u32::from(word(data, 2)?),
            word(data, 8)?,
            Some(word(data, 4)? as usize),
            &data[10..],
        )
    }

    fn rows(
        width: u32,
        height: u32,
        depth: u16,
        pitch: Option<usize>,
        bits: &'a [u8],
    ) -> Parsed<Self> {
        if width == 0 || height == 0 {
            return Err(INVALID_DATA);
        }
        if !matches!(depth, 1 | 4 | 8 | 16 | 24 | 32) {
            return Err(STATUS_NOT_IMPLEMENTED);
        }
        if width > MAX_IMAGE_DIM
            || height > MAX_IMAGE_DIM
            || width as usize * height as usize > MAX_OWNED_BYTES / 4
        {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let stride = (width as usize * depth as usize).div_ceil(16) * 2;
        if pitch.is_some_and(|n| n != stride) || bits.len() != stride * height as usize {
            return Err(INVALID_DATA);
        }
        Ok(Self {
            width,
            height,
            depth,
            stride,
            bits,
        })
    }

    // A DDB contains no inline RGB table. Use the same stock and halftone
    // colors as CreateBitmap, with system palette colors reordered for 4bpp.
    fn table(&self, info: &mut Vec<u8>, mono: Option<[u32; 2]>) -> Parsed<()> {
        let push = |out: &mut Vec<u8>, color: u32| {
            let [r, g, b, _] = color.to_le_bytes();
            out.extend_from_slice(&[b, g, r, 0]);
        };
        if self.depth == 1 {
            // A monochrome pattern takes its colors at brush selection.
            if let Some(colors) = mono {
                for c in colors {
                    push(info, c);
                }
            }
        } else if matches!(self.depth, 4 | 8) {
            let mut table = [0u32; 256];
            let small = self.depth == 4;
            let count = if small { 20 } else { 256 };
            unsafe {
                let h = if small {
                    gdi32::GetStockObject(15)
                } else {
                    gdi32::CreateHalftonePalette(0)
                };
                if h == 0 {
                    return Err(STATUS_OUT_OF_MEMORY);
                }
                let n = gdi32::GetPaletteEntries(h, 0, count, table.as_mut_ptr().cast());
                if !small {
                    gdi32::DeleteObject(h);
                }
                if n != count {
                    return Err(INVALID_DATA);
                }
            }
            if small {
                for i in [0, 1, 2, 3, 4, 5, 6, 12, 7, 13, 14, 15, 16, 17, 18, 19] {
                    push(info, table[i]);
                }
            } else {
                for c in table {
                    push(info, c);
                }
            }
        }
        Ok(())
    }

    pub(super) fn dib(
        &self,
        mono: Option<[u32; 2]>,
    ) -> Parsed<(Vec<u8>, std::borrow::Cow<'a, [u8]>)> {
        let pitch = aligned_stride(self.width, u32::from(self.depth)).ok_or(INVALID_DATA)?;
        let size = pitch * self.height as usize;
        if size > MAX_OWNED_BYTES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let mut info = vec![0; 40];
        for (off, value) in [
            (0, 40),
            (4, self.width),
            (8, self.height.wrapping_neg()),
            (12, 1 | u32::from(self.depth) << 16),
            (20, size as u32),
        ] {
            info[off..off + 4].copy_from_slice(&value.to_le_bytes());
        }
        self.table(&mut info, mono)?;
        let bits = if self.stride == pitch {
            std::borrow::Cow::Borrowed(self.bits)
        } else {
            // A DIB uses DWORD alignment. Preserve row order and only pad
            // the extra bytes at the end of each scan.
            let mut padded = Vec::new();
            padded
                .try_reserve_exact(size)
                .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            for row in self.bits.chunks_exact(self.stride) {
                padded.extend_from_slice(row);
                padded.resize(padded.len() + pitch - self.stride, 0);
            }
            std::borrow::Cow::Owned(padded)
        };
        Ok((info, bits))
    }
}

impl WmfBounds {
    pub(super) fn pattern_brush(&mut self, p: &[u8]) -> Parsed<()> {
        let style = word(p, 0)?;
        let usage = if style == 3 { 0 } else { word(p, 2)? }; // BS_PATTERN always uses RGB colors.
        let dib = Dib::parse(p.get(4..).ok_or(INVALID_DATA)?, None, usage)?;
        let id = self.allocate(WmfObject::Brush)?;
        if let Some(out) = &mut self.writer {
            let n = dib.info.len() as u32;
            out.emit_parts(
                94,
                &[id, u32::from(usage), 32, n, 32 + n, dib.bits.len() as u32],
                &dib.info,
                dib.bits,
            )?;
        }
        Ok(())
    }

    pub(super) fn ddb_pattern(&mut self, data: &[u8]) -> Parsed<()> {
        // A style followed by a BITMAPINFOHEADER has a zero high WORD
        // at byte 6, which cannot be a valid Bitmap16 row stride.
        let bitmap = match (word(data, 0)?, dword(data, 4)?) {
            (5, 12 | 40 | 52 | 56 | 108 | 124) => return self.pattern_brush(data),
            (3, 40) => {
                // Wine's BS_PATTERN variant passes the DDB data following
                // the 40-byte header and one reserved DWORD to CreateBitmap.
                if word(data, 16)? != 1 || dword(data, 20)? != 0 {
                    return Err(INVALID_DATA);
                }
                Bitmap16::rows(
                    (dword(data, 8)? as i32).unsigned_abs(),
                    (dword(data, 12)? as i32).unsigned_abs(),
                    word(data, 18)?,
                    None,
                    data.get(48..).ok_or(INVALID_DATA)?,
                )?
            }
            _ => Bitmap16::parse(data, true)?,
        };
        let id = self.allocate(WmfObject::Brush)?;
        if let Some(out) = &mut self.writer {
            let (kind, usage) = if bitmap.depth == 1 { (93, 2) } else { (94, 0) };
            let (info, bits) = bitmap.dib(None)?;
            let n = info.len() as u32;
            out.emit_parts(
                kind,
                &[id, usage, 32, n, 32 + n, bits.len() as u32],
                &info,
                &bits,
            )?;
        }
        Ok(())
    }

    pub(super) fn ddb_color(&self, color: u32) -> Parsed<u32> {
        if color >> 24 != 1 {
            return Ok(color);
        }
        let i = color & 0xffff; // PALETTEINDEX
        if let Some(slot) = self.map.palette {
            let Some(Some(WmfObject::Palette(pal))) = self.slots.get(slot) else {
                return Err(INVALID_DATA);
            };
            let entry = *pal.colors.get(i as usize).ok_or(INVALID_DATA)?;
            if entry[3] & 2 != 0 {
                return Err(STATUS_NOT_IMPLEMENTED); // PC_EXPLICIT requires a hardware palette.
            }
            return Ok(u32::from_le_bytes(entry));
        }
        let mut result = 0u32;
        unsafe {
            let h = gdi32::GetStockObject(15);
            if gdi32::GetPaletteEntries(h, i, 1, (&mut result as *mut u32).cast()) != 1 {
                return Err(INVALID_DATA);
            }
        }
        Ok(result)
    }
}

// Legacy packed DIBs may use a 12-byte core header (RGBTRIPLE palette),
// 40-byte BITMAPINFOHEADER, or an extended header with inline channel masks.
// EMFDC_StretchDIBits canonicalizes all of these to BITMAPINFOHEADER plus
// RGBQUADs or three masks. Borrow the pixels instead of copying an entire
// image during metadata-only parsing.
pub(super) struct Dib<'a> {
    pub(super) info: Vec<u8>,
    pub(super) bits: &'a [u8],
}

impl<'a> Dib<'a> {
    pub(super) fn parse(data: &'a [u8], scans: Option<[u32; 2]>, usage: u16) -> Parsed<Self> {
        let size = dword(data, 0)? as usize;
        let core = size == 12;
        let mut info = vec![0; 40];
        if core {
            for (dst, src) in [(4, 4), (8, 6)] {
                info[dst..dst + 4].copy_from_slice(&u32::from(word(data, src)?).to_le_bytes());
            }
            info[12..16].copy_from_slice(data.get(8..12).ok_or(INVALID_DATA)?);
        } else {
            if !(40..=data.len()).contains(&size) {
                return Err(INVALID_DATA);
            }
            info.copy_from_slice(&data[..40]);
        }
        info[..4].copy_from_slice(&40u32.to_le_bytes());
        let width = dword(&info, 4)? as i32;
        let height = dword(&info, 8)? as i32;
        let depth = word(&info, 14)?;
        let compression = dword(&info, 16)?;
        if width <= 0 || height == 0 || height == i32::MIN || word(&info, 12)? != 1 {
            return Err(INVALID_DATA);
        }
        let rows = height.unsigned_abs();
        if width as u32 > MAX_IMAGE_DIM
            || rows > MAX_IMAGE_DIM
            || width as usize * rows as usize > MAX_OWNED_BYTES / 4
        {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let mut start = size;
        let mut colors = dword(&info, 32)? as usize;
        let bytes = match (compression, depth) {
            (0, 1 | 4 | 8 | 16 | 24 | 32) | (3, 16 | 32) => {
                if compression == 3 {
                    info.extend_from_slice(data.get(40..52).ok_or(INVALID_DATA)?);
                    start = start.max(52);
                }
                let lines = if let Some([first, lines]) = scans {
                    if first >= rows || lines == 0 || lines > rows - first {
                        return Err(INVALID_DATA);
                    }
                    lines
                } else {
                    rows
                };
                aligned_stride(width as u32, u32::from(depth))
                    .and_then(|stride| stride.checked_mul(lines as usize))
                    .ok_or(INVALID_DATA)?
            }
            (1, 8) | (2, 4) | (4 | 5, 0) => {
                // Compressed images carry their own byte count. Decoding
                // and validation of the actual codec payload belongs to
                // dib::record_bitmap when the record is played.
                if height < 0 {
                    return Err(INVALID_DATA);
                }
                if scans.is_some_and(|s| s != [0, rows]) {
                    return Err(STATUS_NOT_IMPLEMENTED);
                }
                let n = dword(&info, 20)? as usize;
                if n == 0 {
                    return Err(INVALID_DATA);
                }
                n
            }
            (0..=5, _) => return Err(INVALID_DATA),
            _ => return Err(STATUS_NOT_IMPLEMENTED),
        };
        if matches!(depth, 1 | 4 | 8) {
            let cap = 1usize << depth;
            if colors == 0 {
                colors = cap;
            }
            if colors > cap {
                return Err(INVALID_DATA);
            }
        }
        if colors > 256 {
            return Err(INVALID_DATA);
        }
        let element = match (usage, depth) {
            (0, _) if core => 3,
            (0, _) => 4,
            (1, 1 | 4 | 8) => 2, // DIB_PAL_COLORS holds WORD indices.
            (2, 1 | 4 | 8) => 0, // DIB_PAL_INDICES has no inline color table.
            _ => return Err(INVALID_DATA),
        };
        let end = start + colors * element;
        let palette = data.get(start..end).ok_or(INVALID_DATA)?;
        if matches!(depth, 1 | 4 | 8) {
            info.try_reserve_exact(colors * 4)
                .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            if core && usage == 0 {
                for rgb in palette.chunks_exact(3) {
                    info.extend_from_slice(rgb);
                    info.push(0);
                }
            } else {
                info.extend_from_slice(palette);
                // Odd WORD tables in WMF are not DWORD aligned. EMR bitmap
                // offsets are aligned separately from the raw input layout.
                info.resize((info.len() + 3) & !3, 0);
            }
        }
        if bytes > MAX_OWNED_BYTES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let bits = data.get(end..end + bytes).ok_or(INVALID_DATA)?;
        Ok(Self { info, bits })
    }
}

impl WmfBounds {
    pub(super) fn blit(&mut self, function: u16, p: &[u8]) -> Parsed<()> {
        const SRCCOPY: u32 = 0x00cc_0020;
        let signed = |i| word(p, i).map(|v| v as i16 as i32);
        // WMF stores each coordinate pair in reverse API argument order.
        let pair = |i| -> Parsed<[i32; 2]> { Ok([signed(i + 2)?, signed(i)?]) };
        let pattern = function == 0x061d
            || matches!(function, 0x0922 | 0x0940) && p.len() == 18
            || matches!(function, 0x0b23 | 0x0b41) && p.len() == 22;
        // The old META_BITBLT stores only HIWORD(rop), then six
        // coordinates and a WORD-field bitmap. Prefer any complete
        // standard Bitmap16, including one with a nonzero ignored type.
        let short_rop = function == 0x0922
            && p.len() >= 26
            && word(p, 0)? <= 0xff
            && word(p, 16)? != 0
            && word(p, 20)? == 1
            && Bitmap16::parse(&p[16..], false).is_err();
        let mut scans = None;
        let mut usage = 0;
        let (rop, src, src_size, dst, dst_size, offset) = match function {
            0x0922 if short_rop => (
                u32::from(word(p, 0)?) << 16,
                pair(2)?,
                pair(6)?,
                pair(10)?,
                pair(6)?,
                14,
            ),
            0x061d => (dword(p, 0)?, [0; 2], [0; 2], pair(8)?, pair(4)?, 12),
            0x0922 | 0x0940 if pattern => (dword(p, 0)?, [0; 2], [0; 2], pair(14)?, pair(10)?, 18),
            0x0b23 | 0x0b41 if pattern => (dword(p, 0)?, [0; 2], [0; 2], pair(18)?, pair(14)?, 22),
            0x0922 | 0x0940 => (dword(p, 0)?, pair(4)?, pair(8)?, pair(12)?, pair(8)?, 16),
            0x0b23 | 0x0b41 => (dword(p, 0)?, pair(8)?, pair(4)?, pair(16)?, pair(12)?, 20),
            0x0f43 => {
                usage = word(p, 4)?;
                (dword(p, 0)?, pair(10)?, pair(6)?, pair(18)?, pair(14)?, 22)
            }
            0x0d33 => {
                usage = word(p, 0)?;
                scans = Some([u32::from(word(p, 4)?), u32::from(word(p, 2)?)]);
                (SRCCOPY, pair(6)?, pair(10)?, pair(14)?, pair(10)?, 18)
            }
            _ => return Err(INVALID_DATA),
        };
        let [x, y] = dst;
        let [w, h] = dst_size;
        let right = x + w - 1;
        let bottom = y + h - 1;
        self.include(dst)?;
        self.include([right, bottom])?;
        let [l, t, r, b, dw, dh] = [x, y, right, bottom, w, h].map(|v| v as u32);
        if pattern {
            // PatBlt has no source bitmap. A ROP whose truth table depends on
            // source values is not a valid pattern operation.
            if ((rop >> 2) ^ rop) & 0x0033_0000 != 0 {
                return Err(INVALID_DATA);
            }
            let one = 1f32.to_bits();
            return self.emit(
                76,
                &[
                    l, t, r, b, l, t, dw, dh, rop, 0, 0, one, 0, 0, one, 0, 0, 0, 0, 0, 0, 0, 0,
                ],
                &[],
            );
        }
        let [sx, sy] = src.map(|v| v as u32);
        let [sw, sh] = src_size.map(|v| v as u32);
        let data = p.get(offset..).ok_or(INVALID_DATA)?;
        if matches!(function, 0x0922 | 0x0b23) {
            let bitmap = if short_rop || function == 0x0b23 && word(data, 6)? == 1 {
                // The same field is an even byte stride for Bitmap16.
                Bitmap16::word_header(data)?
            } else {
                Bitmap16::parse(data, false)?
            };
            let colors = if bitmap.depth == 1 {
                let [text, background] = self.map.mono_colors;
                Some([self.ddb_color(text)?, self.ddb_color(background)?])
            } else {
                None
            };
            if let Some(out) = &mut self.writer {
                let (info, bits) = bitmap.dib(colors)?;
                let (kind, size) = if function == 0x0922 {
                    (76, 100)
                } else {
                    (77, 108)
                };
                let n = info.len() as u32;
                let one = 1f32.to_bits();
                let fields = [
                    l,
                    t,
                    r,
                    b,
                    l,
                    t,
                    dw,
                    dh,
                    rop,
                    sx,
                    sy,
                    one,
                    0,
                    0,
                    one,
                    0,
                    0,
                    0xffffff,
                    0,
                    size,
                    n,
                    size + n,
                    bits.len() as u32,
                    sw,
                    sh,
                ];
                let count = (size as usize - 8) / 4;
                out.emit_parts(kind, &fields[..count], &info, &bits)?;
            }
            return Ok(());
        }
        let dib = Dib::parse(data, scans, usage)?;
        if matches!(dword(&dib.info, 16)?, 4 | 5) && rop != SRCCOPY {
            return Err(INVALID_DATA);
        }
        let Some(out) = &mut self.writer else {
            return Ok(());
        };
        let bmi = dib.info.len() as u32;
        let bits = dib.bits.len() as u32;
        if let Some([first, lines]) = scans {
            out.emit_parts(
                80,
                &[
                    l,
                    t,
                    r,
                    b,
                    l,
                    t,
                    sx,
                    sy,
                    sw,
                    sh,
                    76,
                    bmi,
                    76 + bmi,
                    bits,
                    u32::from(usage),
                    first,
                    lines,
                ],
                &dib.info,
                dib.bits,
            )
        } else {
            out.emit_parts(
                81,
                &[
                    l,
                    t,
                    r,
                    b,
                    l,
                    t,
                    sx,
                    sy,
                    sw,
                    sh,
                    80,
                    bmi,
                    80 + bmi,
                    bits,
                    u32::from(usage),
                    rop,
                    dw,
                    dh,
                ],
                &dib.info,
                dib.bits,
            )
        }
    }
}
