// Brush storage and LOGBRUSH reporting follow Wine 12.0-rc2,
// dlls/win32u/brush.c and dlls/gdi32/objects.c. Copyright 1993, 1994
// Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;

pub(super) const BS_PATTERN: u32 = 3;
pub(super) const BS_DIBPATTERN: u32 = 5;
pub(super) const BS_DIBPATTERNPT: u32 = 6;
pub(super) const BS_PATTERN8X8: u32 = 7;

#[derive(Clone, Debug)]
pub(super) struct Pattern {
    image: BitmapData,
    // Packed DIB_PAL_COLORS indices are relative to the selected logical
    // palette at draw time. A monochrome DDB uses text/background colors.
    indices: Option<Arc<[u16]>>,
    mono: bool,
    // Preserve metadata for NtGdiIcmBrushInfo without retaining pointers
    // into the caller's packed DIB. Indexed PAL entries are held in indices.
    pub(super) usage: u32,
    resolution: [u32; 2],
    important: u32,
}

impl Pattern {
    pub(super) unsafe fn snapshot(bm: &BitmapData) -> Option<Self> {
        if !matches!(bm.bpp, 1 | 4 | 8 | 16 | 24 | 32) || bm.planes != 1 || !bm.valid_pixels(false)
        {
            return None;
        }
        let stride = bm.width.checked_mul(bm.bpp as usize)?.div_ceil(8);
        let len = stride
            .checked_mul(bm.height)
            .filter(|&n| n <= 256 * 1024 * 1024)?;
        let mut data = Vec::new();
        data.try_reserve_exact(len).ok()?;
        data.resize(len, 0u8);
        for y in 0..bm.height {
            let off = bm.row_offset(y)?;
            std::ptr::copy_nonoverlapping(
                (bm.bits_ptr() as *const u8).add(off),
                data.as_mut_ptr().add(y * stride),
                stride,
            );
        }
        let mut image = bm.clone();
        image.backing = BitmapBuffer::external(data.as_ptr() as usize, Some(Arc::new(data)));
        image.stride = stride;
        image.top_down = true;
        image.byte_len = len;
        Some(Self {
            image,
            indices: None,
            mono: bm.bpp == 1 && !bm.is_dib,
            usage: 0,
            resolution: [0; 2],
            important: 0,
        })
    }

    pub(super) unsafe fn packed(ptr: *const u8, usage: u32, max_size: u32) -> Option<Self> {
        let len = dib::packed_dib_size(ptr, usage, max_size)?;
        let mut data = Vec::new();
        data.try_reserve_exact(len).ok()?;
        data.resize(len, 0u8);
        std::ptr::copy_nonoverlapping(ptr, data.as_mut_ptr(), len);
        // Re-parse our private copy. No drawing accesses the guest DIB
        // again, even if the caller immediately frees a movable HGLOBAL.
        let layout = dib::Layout::parse(data.as_ptr(), usage, len)?;
        let rows = layout.stride.checked_mul(layout.height)?;
        if layout.info_len.checked_add(rows)? > len {
            return None;
        }
        let (colors, indices) = if layout.bpp <= 8 && usage == 1 {
            let count = (layout.info_len - layout.header) / 2;
            let values = data.as_ptr().add(layout.header).cast::<u16>();
            let indices: Arc<[u16]> = (0..count).map(|i| values.add(i).read_unaligned()).collect();
            (Arc::default(), Some(indices))
        } else {
            let table =
                palette::read_color_table(0, data.as_ptr(), layout.header, layout.bpp, usage)?;
            (table, None)
        };
        let (resolution, important) = if layout.header >= 40 {
            (
                data.as_ptr().add(24).cast::<[u32; 2]>().read_unaligned(),
                data.as_ptr().add(36).cast::<u32>().read_unaligned(),
            )
        } else {
            ([0; 2], 0)
        };
        let bits = data.as_ptr().add(layout.info_len);
        let mut image = layout.view(bits, layout.height, colors)?;
        image.backing = BitmapBuffer::external(bits as usize, Some(Arc::new(data)));
        Some(Self {
            image,
            indices,
            mono: false,
            usage,
            resolution,
            important,
        })
    }

    pub(super) fn resolve(source: &mut Arc<Self>, dc: &DcState, objects: &HashMap<usize, Obj>) {
        let colors: Arc<[u32]> = if source.mono {
            Arc::from([
                dc.resolve_color(objects, dc.text_color),
                dc.resolve_color(objects, dc.bk_color),
            ])
        } else if let Some(indices) = &source.indices {
            let entries = palette::mapped_colors(objects, dc.palette).unwrap_or(&[]);
            let mut colors = vec![0; 1usize << source.image.bpp];
            if !entries.is_empty() {
                for (c, &i) in colors.iter_mut().zip(indices.iter()) {
                    *c = entries[i as usize % entries.len()] & 0x00ff_ffff;
                }
            }
            colors.into()
        } else {
            return;
        };
        Arc::make_mut(source).image.colors = colors;
    }

    pub(super) fn pixel(&self, dc: &DcState, x: i32, y: i32) -> Option<[u8; 4]> {
        let sx = (x as i64 - dc.brush_org.x as i64).rem_euclid(self.image.width as i64);
        let sy = (y as i64 - dc.brush_org.y as i64).rem_euclid(self.image.height as i64);
        // The image and all rows are a private, immutable, checked snapshot.
        unsafe { self.image.get_rgba(sx as i32, sy as i32) }
    }
}

fn insert(pattern: Pattern, style: u32, source: usize) -> usize {
    let handle = NEXT.fetch_add(4, Ordering::Relaxed);
    let brush = BrushData {
        style,
        color: 0,
        hatch: source,
        pattern: Some(Arc::new(pattern)),
    };
    objs().lock().unwrap().insert(handle, Obj::Brush(brush));
    handle
}

pub unsafe extern "win64" fn CreatePatternBrush(bitmap: usize) -> usize {
    let snapshot = {
        let m = objs().lock().unwrap();
        let Some(Obj::Bitmap(bm)) = m.get(&bitmap) else {
            return 0;
        };
        Pattern::snapshot(bm)
    };
    snapshot.map_or(0, |data| insert(data, BS_PATTERN, bitmap))
}

pub(crate) unsafe fn create_dib_brush(info: *const u8, usage: u32, max_size: u32) -> usize {
    let Some(pattern) = Pattern::packed(info, usage, max_size) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    insert(pattern, BS_DIBPATTERN, info as usize)
}

pub unsafe extern "win64" fn CreateDIBPatternBrushPt(info: *const u8, usage: u32) -> usize {
    create_dib_brush(info, usage, 0)
}

pub unsafe extern "win64" fn CreateDIBPatternBrush(handle: HANDLE, usage: u32) -> usize {
    use crate::kernel32::memory::{GlobalLock, GlobalSize, GlobalUnlock};
    let mem = GlobalLock(handle);
    if mem.is_null() {
        return 0;
    }
    let size = GlobalSize(handle);
    let brush = if size == 0 {
        0
    } else {
        create_dib_brush(mem.cast(), usage, size.min(u32::MAX as usize) as u32)
    };
    GlobalUnlock(handle);
    brush
}

// Wine 12.0-rc2 dlls/win32u/{brush,dib}.c. Copyright 1993, 1994
// Alexandre Julliard. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
// Serialize the captured pattern in canonical BITMAPINFOHEADER form.
// The optional size is an output, independent of the optional bits buffer.
pub(crate) unsafe fn icm_brush_info(
    brush: usize,
    info: *mut u8,
    bits: *mut u8,
    bits_size: *mut u32,
    usage: *mut u32,
) -> BOOL {
    let pattern = {
        let objects = objs().lock().unwrap();
        let Some(Obj::Brush(brush)) = objects.get(&brush) else {
            return FALSE;
        };
        let Some(pattern) = &brush.pattern else {
            return FALSE;
        };
        Arc::clone(pattern)
    };
    let image = &pattern.image;
    let stride = dib_stride(image.width, image.bpp);
    let Some(total) = stride
        .checked_mul(image.height)
        .and_then(|n| u32::try_from(n).ok())
    else {
        return FALSE;
    };
    let entries = pattern
        .indices
        .as_ref()
        .map_or(image.colors.len(), |table| table.len());
    let table_bytes = if image.masks.is_some() {
        12
    } else {
        entries * if pattern.indices.is_some() { 2 } else { 4 }
    };
    let row_data = stride.min(image.stride);
    let valid = |p: *mut u8, size| {
        p.is_null()
            || (crate::user32::guest::valid(p as usize, size, true) && !image.overlaps(p, size))
    };
    if !valid(info, 40 + table_bytes)
        || !valid(bits, total as usize)
        || !valid(bits_size.cast(), 4)
        || !valid(usage.cast(), 4)
        || !image.valid_storage(row_data, false)
    {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    if !info.is_null() {
        info.cast::<[u32; 10]>().write_unaligned([
            40,
            image.width as u32,
            image.height as u32,
            1 | ((image.bpp as u32) << 16),
            if image.masks.is_some() {
                BI_BITFIELDS
            } else {
                BI_RGB
            },
            total,
            pattern.resolution[0],
            pattern.resolution[1],
            entries as u32,
            pattern.important,
        ]);
        let table = info.add(40);
        if let Some(masks) = image.masks {
            table.cast::<[u32; 3]>().write_unaligned(masks.0);
        } else if let Some(indices) = &pattern.indices {
            std::ptr::copy_nonoverlapping(indices.as_ptr().cast::<u8>(), table, table_bytes);
        } else {
            for (i, color) in image.colors.iter().enumerate() {
                let [r, g, b, _] = color.to_le_bytes();
                table
                    .add(4 * i)
                    .cast::<[u8; 4]>()
                    .write_unaligned([b, g, r, 0]);
            }
        }
    }
    if !bits.is_null() {
        // DDB snapshots omit scanline padding. Packed DIBs already have
        // DWORD-aligned rows. Preserve packed padding and fill only the
        // alignment gap when expanding a tight DDB row.
        for y in 0..image.height {
            let row = if image.top_down {
                image.height - 1 - y
            } else {
                y
            };
            let source = (image.bits_ptr() as *const u8).add(row * image.stride);
            let target = bits.add(y * stride);
            std::ptr::copy_nonoverlapping(source, target, row_data);
            std::ptr::write_bytes(target.add(row_data), 0, stride - row_data);
        }
    }
    if !bits_size.is_null() {
        bits_size.write_unaligned(total);
    }
    if !usage.is_null() {
        usage.write_unaligned(pattern.usage);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn movable_dib_is_unlocked_and_copied() {
        use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock};
        unsafe {
            let block = GlobalAlloc(0x42, 44);
            assert!(!block.is_null());
            let ptr = GlobalLock(block).cast::<u8>();
            assert!(!ptr.is_null());
            ptr.cast::<[u32; 4]>()
                .write_unaligned([40, 1, 1, 0x20_0001]);
            ptr.add(40).cast::<u32>().write_unaligned(0x99123456);
            assert_eq!(GlobalUnlock(block), FALSE);
            let brush = CreateDIBPatternBrush(block, 0);
            assert_ne!(brush, 0);
            assert!(GlobalFree(block).is_null());
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 2, 2);
            let old = SelectObject(dc, bm);
            let prev = SelectObject(dc, brush);
            assert_eq!(PatBlt(dc, 0, 0, 2, 2, PATCOPY), TRUE);
            assert_eq!(GetPixel(dc, 1, 1), 0x563412);
            assert_eq!(SelectObject(dc, prev), brush);
            assert_eq!(DeleteObject(brush), TRUE);
            assert_eq!(SelectObject(dc, old), bm);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn monochrome_brush_outlives_bitmap_and_obeys_origin_and_colors() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let dest = CreateCompatibleBitmap(dc, 8, 8);
            let old = SelectObject(dc, dest);
            let pixels = [0x80u8, 0, 0x40, 0];
            let source = CreateBitmap(2, 2, 1, 1, pixels.as_ptr());
            let brush = CreatePatternBrush(source);
            assert_ne!(brush, 0);
            assert_eq!(dc_for_bitmap(dest), Some(dc));
            assert_eq!(dc_for_bitmap(source), None);
            assert_eq!(brush_bitmap(brush), Some((source, 0)));
            assert_eq!(font_charset_and_codepage(dc), Some((GetTextCharset(dc) as u8, GdiGetCodePage(dc))));
            assert_eq!(DeleteObject(source), TRUE);
            assert_eq!(brush_bitmap(brush), Some((0, 0)));
            let mut out = [0xccu8; 18];
            let desc = out.as_mut_ptr().add(1);
            assert_eq!(GetObjectW(brush, 16, desc), 16);
            assert_eq!(desc.cast::<u32>().read_unaligned(), BS_PATTERN);
            assert_eq!(desc.add(4).cast::<u32>().read_unaligned(), 0);
            assert_eq!(desc.add(8).cast::<usize>().read_unaligned(), source);
            assert_eq!(CreateBrushIndirect(desc), 0);
            let prior = SelectObject(dc, brush);
            SetTextColor(dc, 0x102030);
            SetBkColor(dc, 0xaabbcc);
            assert_eq!(SetBrushOrgEx(dc, 1, 0, null_mut()), TRUE);
            assert_eq!(PatBlt(dc, 0, 0, 8, 8, PATCOPY), TRUE);
            assert_eq!(GetPixel(dc, 0, 0), 0x102030);
            assert_eq!(GetPixel(dc, 1, 0), 0xaabbcc);
            assert_eq!(GetPixel(dc, 3, 1), 0x102030);
            assert_eq!(GetPixel(dc, 6, 7), 0xaabbcc);
            SetBkColor(dc, 0xff0000);
            assert_eq!(PatBlt(dc, 0, 0, 2, 1, PATCOPY), TRUE);
            assert_eq!(GetPixel(dc, 1, 0), 0xff0000);
            assert_eq!(SelectObject(dc, prior), brush);
            assert_eq!(SelectObject(dc, old), dest);
            assert_eq!(DeleteObject(dest), TRUE);
            assert_eq!(DeleteObject(brush), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn packed_top_down_dib_is_copied_and_brush_style_normalized() {
        unsafe {
            let mut packed = [0u8; 57];
            let data = packed.as_mut_ptr().add(1);
            data.cast::<[u32; 4]>()
                .write_unaligned([40, 2, (-2i32) as u32, 0x18_0001]);
            let pixels = [1u8, 2, 3, 4, 5, 6, 0, 0, 7, 8, 9, 10, 11, 12, 0, 0];
            data.add(40).cast::<[u8; 16]>().write_unaligned(pixels);
            let mut brush_info = [0u8; 16];
            brush_info[..4].copy_from_slice(&BS_DIBPATTERNPT.to_le_bytes());
            brush_info[8..].copy_from_slice(&(data as usize).to_le_bytes());
            assert_eq!(create_dib_brush(data, 0, 55), 0);
            let brush = CreateBrushIndirect(brush_info.as_ptr());
            assert_ne!(brush, 0);
            assert_eq!(GetObjectA(brush, 16, brush_info.as_mut_ptr()), 16);
            assert_eq!(&brush_info[..4], &BS_DIBPATTERN.to_le_bytes());
            assert_eq!(&brush_info[8..], &(data as usize).to_le_bytes());
            packed.fill(0);
            let dc = CreateCompatibleDC(0);
            let dest = CreateCompatibleBitmap(dc, 8, 8);
            let old = SelectObject(dc, dest);
            let region = CreateRectRgn(0, 0, 6, 6);
            assert_eq!(FillRgn(dc, region, brush), TRUE);
            assert_eq!(GetPixel(dc, 2, 2), 0x010203);
            assert_eq!(GetPixel(dc, 3, 2), 0x040506);
            assert_eq!(GetPixel(dc, 2, 3), 0x070809);
            assert_eq!(GetPixel(dc, 5, 5), 0x0a0b0c);
            assert_eq!(GetPixel(dc, 6, 3), 0);
            assert_eq!(DeleteObject(region), TRUE);
            assert_eq!(DeleteObject(brush), TRUE);
            assert_eq!(SelectObject(dc, old), dest);
            assert_eq!(DeleteObject(dest), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn indexed_patterns_resolve_the_selected_palette_at_draw_time() {
        unsafe {
            let mut packed = [0u8; 48];
            packed
                .as_mut_ptr()
                .cast::<[u32; 4]>()
                .write_unaligned([40, 2, 1, 0x1_0001]);
            packed[40..48].copy_from_slice(&[1, 0, 0, 0, 0x40, 0, 0, 0]);
            let brush = CreateDIBPatternBrushPt(packed.as_ptr(), 1);
            assert_ne!(brush, 0);
            let logical = [0u8, 3, 2, 0, 0x10, 0x20, 0x30, 0, 0x40, 0x50, 0x60, 0];
            let palette = CreatePalette(logical.as_ptr());
            let dc = CreateCompatibleDC(0);
            let dest = CreateCompatibleBitmap(dc, 4, 2);
            let old = SelectObject(dc, dest);
            let prior = SelectObject(dc, brush);
            let orig = SelectPalette(dc, palette, FALSE);
            assert_eq!(PatBlt(dc, 0, 0, 4, 1, PATCOPY), TRUE);
            assert_eq!(GetPixel(dc, 0, 0), 0x605040);
            assert_eq!(GetPixel(dc, 1, 0), 0x302010);
            let change = [11u8, 22, 33, 0];
            assert_eq!(SetPaletteEntries(palette, 1, 1, change.as_ptr()), 1);
            assert_eq!(PatBlt(dc, 0, 1, 4, 1, PATCOPY), TRUE);
            assert_eq!(GetPixel(dc, 0, 1), 0x21160b);
            assert_eq!(GetPixel(dc, 1, 1), 0x302010);
            assert_eq!(SelectPalette(dc, orig, FALSE), palette);
            assert_eq!(SelectObject(dc, prior), brush);
            assert_eq!(SelectObject(dc, old), dest);
            assert_eq!(DeleteObject(palette), TRUE);
            assert_eq!(DeleteObject(brush), TRUE);
            assert_eq!(DeleteObject(dest), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn icm_recovers_packed_palette_indices_and_bottom_up_rows_after_source_release() {
        unsafe {
            let mut packed = [0u8; 52];
            packed.as_mut_ptr().cast::<[u32; 10]>().write_unaligned([
                40,
                2,
                (-2i32) as u32,
                0x80001,
                BI_RGB,
                8,
                800,
                1100,
                2,
                1,
            ]);
            packed[40..].copy_from_slice(&[2, 0, 7, 0, 1, 0, 3, 4, 0, 1, 5, 6]);
            let brush = CreateDIBPatternBrushPt(packed.as_ptr(), 1);
            assert_ne!(brush, 0);
            packed.fill(0);
            let mut info = [0x37u8; 46];
            let mut data = [0x29u8; 10];
            let header = info.as_mut_ptr().add(1);
            let pixels = data.as_mut_ptr().add(1);
            let mut size = 0;
            let mut usage = 0;
            assert_eq!(
                icm_brush_info(brush, header, 1usize as *mut u8, &mut size, &mut usage),
                FALSE
            );
            assert_eq!(info, [0x37; 46]);
            assert_eq!((size, usage), (0, 0));
            assert_eq!(
                icm_brush_info(brush, header, pixels, &mut size, &mut usage),
                TRUE
            );
            assert_eq!((size, usage), (8, 1));
            assert_eq!(
                header.cast::<[u32; 10]>().read_unaligned(),
                [40, 2, 2, 0x80001, 0, 8, 800, 1100, 2, 1]
            );
            assert_eq!(&info[41..45], &[2, 0, 7, 0]);
            assert_eq!((info[0], info[45]), (0x37, 0x37));
            assert_eq!(data, [0x29, 0, 1, 5, 6, 1, 0, 3, 4, 0x29]);
            assert_eq!(DeleteObject(brush), TRUE);
            assert_eq!(
                icm_brush_info(brush, null_mut(), null_mut(), &mut size, &mut usage),
                FALSE
            );
        }
    }
}
