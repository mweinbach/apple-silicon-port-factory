// DIB layout, partial scan mapping and bitmap creation follow Wine 12.0-rc2
// dlls/win32u/dib.c and dlls/gdi32/{objects,dc}.c. Copyright 1993, 1994
// Alexandre Julliard, 1997 Bertho A. Stultiens, 1998, 1999 Huw D M Davies,
// 2021 Jacek Caban for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;

const CBM_INIT: u32 = 4;
const BI_RLE8: u32 = 1;
const BI_RLE4: u32 = 2;
const MAX_IMAGE: usize = 256 * 1024 * 1024;

// BI_BITFIELDS assigns one contiguous, nonoverlapping bit field per
// channel. The fourth byte in a BI_RGB DIB remains accessible as alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Masks(pub(super) [u32; 3]);

impl Masks {
    pub(super) unsafe fn parse(info: *const u8, bpp: u16) -> Option<Self> {
        if !matches!(bpp, 16 | 32) || !guest_buffer(info, 52, false) {
            return None;
        }
        let masks = info.add(40).cast::<[u32; 3]>().read_unaligned();
        let mut used = 0;
        for mask in masks {
            if mask == 0 || used & mask != 0 || (bpp == 16 && mask > 0xffff) {
                return None;
            }
            let bits = mask >> mask.trailing_zeros();
            if bits & bits.wrapping_add(1) != 0 {
                return None;
            }
            used |= mask;
        }
        Some(Self(masks))
    }

    pub(super) fn unpack(self, raw: u32) -> [u8; 4] {
        let [r, g, b] = self.0.map(|mask| {
            let n = mask.trailing_zeros();
            let max = (mask >> n) as u64;
            (((raw & mask) as u64 >> n) * 255 / max) as u8
        });
        [r, g, b, 255]
    }

    pub(super) fn pack(self, color: [u8; 4]) -> u32 {
        let mut raw = 0;
        for (mask, c) in self.0.into_iter().zip(color) {
            let n = mask.trailing_zeros();
            let max = (mask >> n) as u64;
            raw |= (((max * c as u64 + 127) / 255) as u32) << n;
        }
        raw
    }
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) top_down: bool,
    pub(super) bpp: u16,
    pub(super) stride: usize,
    pub(super) header: usize,
    pub(super) info_len: usize,
    pub(super) masks: Option<Masks>,
    // Compressed storage must never escape as an addressable DIB section.
    encoded: Option<Encoded>,
}

#[derive(Clone, Copy)]
struct Encoded {
    bytes: usize,
    palette_len: usize,
}

struct Source {
    image: BitmapData,
    coverage: Option<Coverage>,
}

// RLE escapes can skip areas of the destination. Keep their coverage
// independent of the palette so an explicitly drawn zero still writes.
pub(super) struct Coverage {
    width: usize,
    height: usize,
    bits: Vec<u8>,
}

impl Coverage {
    pub(super) fn contains(&self, x: i32, y: i32) -> bool {
        if x as usize >= self.width || y as usize >= self.height {
            return false;
        }
        let i = y as usize * self.width + x as usize;
        self.bits[i >> 3] & (1 << (i & 7)) != 0
    }
}

unsafe fn header_size(info: *const u8, limit: usize) -> Option<usize> {
    if limit < 4 || !guest_buffer(info, 4, false) {
        return None;
    }
    let size = info.cast::<u32>().read_unaligned() as usize;
    if !matches!(size, 12 | 40 | 52 | 56 | 108 | 124)
        || size > limit
        || !guest_buffer(info, size, false)
    {
        return None;
    }
    Some(size)
}

unsafe fn dimensions(info: *const u8, header: usize) -> (i32, i32, u16, u16) {
    let word = |off| info.add(off).cast::<u16>().read_unaligned();
    let long = |off| info.add(off).cast::<i32>().read_unaligned();
    if header == 12 {
        (word(4) as i32, word(6) as i32, word(8), word(10))
    } else {
        (long(4), long(8), word(12), word(14))
    }
}

impl Layout {
    pub(super) unsafe fn parse(info: *const u8, usage: u32, limit: usize) -> Option<Self> {
        Self::parse_inner(info, usage, limit, false)
    }

    unsafe fn input(info: *const u8, usage: u32, limit: usize) -> Option<Self> {
        Self::parse_inner(info, usage, limit, true)
    }

    unsafe fn parse_inner(
        info: *const u8,
        usage: u32,
        limit: usize,
        transfer: bool,
    ) -> Option<Self> {
        if usage > 1 {
            return None;
        }
        let header = header_size(info, limit)?;
        let (w, h, planes, bpp) = dimensions(info, header);
        if w <= 0
            || h == 0
            || h == i32::MIN
            || planes != 1
            || !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32)
        {
            return None;
        }
        let (compression, declared_colors) = if header == 12 {
            (BI_RGB, 0)
        } else {
            (
                info.add(16).cast::<u32>().read_unaligned(),
                info.add(32).cast::<u32>().read_unaligned() as usize,
            )
        };
        let encoded = if matches!(compression, BI_RLE4 | BI_RLE8) {
            if !transfer
                || h < 0
                || !matches!((compression, bpp), (BI_RLE4, 4) | (BI_RLE8, 8))
                || (w as usize).checked_mul(h as usize)? > 1 << 26
                || declared_colors > 1 << bpp
            {
                return None;
            }
            let bytes = info.add(20).cast::<u32>().read_unaligned() as usize;
            if !(2..=MAX_IMAGE).contains(&bytes) {
                return None;
            }
            Some(Encoded {
                bytes,
                palette_len: if declared_colors == 0 {
                    1 << bpp
                } else {
                    declared_colors
                },
            })
        } else {
            None
        };
        let masks = match compression {
            BI_RGB | BI_RLE4 | BI_RLE8 => None,
            BI_BITFIELDS if limit >= 52 => Some(Masks::parse(info, bpp)?),
            _ => {
                log::debug!("GDI DIB: unsupported compression {compression} for {bpp}bpp");
                return None;
            }
        };
        let colors = if bpp <= 8 {
            let full = 1usize << bpp;
            if declared_colors == 0 {
                full
            } else {
                declared_colors.min(full)
            }
        } else {
            // A true-color DIB may include a suggested palette. It has no
            // effect on packing direct pixels, but precedes packed data.
            declared_colors
        };
        let entry_size = if usage == 1 {
            2
        } else if header == 12 {
            3
        } else {
            4
        };
        let bitfields = usize::from(header == 40 && masks.is_some()) * 12;
        let info_len = (header + bitfields).checked_add(colors.checked_mul(entry_size)?)?;
        if info_len > limit || info_len > MAX_IMAGE || !guest_buffer(info, info_len, false) {
            return None;
        }
        let width = w as usize;
        let height = h.unsigned_abs() as usize;
        let stride = dib_stride(width, bpp);
        if stride.checked_mul(height)? > i32::MAX as usize {
            return None;
        }
        Some(Self {
            width,
            height,
            top_down: h < 0,
            bpp,
            stride,
            header,
            info_len,
            masks,
            encoded,
        })
    }

    fn row_bytes(self, rows: usize) -> Option<usize> {
        if rows == 0 || rows > self.height {
            return None;
        }
        self.stride
            .checked_mul(rows)
            .filter(|&total| total <= MAX_IMAGE)
    }

    // Ephemeral view of a validated buffer. Unlike CreateDIBSection this
    // never enters the object table or outlives the caller's transfer.
    pub(super) fn view(
        self,
        bits: *const u8,
        rows: usize,
        colors: Arc<[u32]>,
    ) -> Option<BitmapData> {
        Some(BitmapData {
            dimension: (0, 0),
            width: self.width,
            height: rows,
            bpp: self.bpp,
            planes: 1,
            top_down: self.top_down,
            is_dib: true,
            colors,
            masks: self.masks,
            backing: BitmapBuffer::external(bits as usize, None),
            stride: self.stride,
            byte_len: self.row_bytes(rows)?,
        })
    }

    fn input_size(self, rows: usize) -> Option<usize> {
        if rows == 0 {
            return None;
        }
        self.encoded
            .map(|encoded| encoded.bytes)
            .or_else(|| self.row_bytes(rows))
    }

    unsafe fn source(
        self,
        hdc: usize,
        bits: *const u8,
        rows: usize,
        info: *const u8,
        usage: u32,
    ) -> Option<Source> {
        if !guest_buffer(bits, self.input_size(rows)?, false) {
            return None;
        }
        let colors = palette::read_color_table(hdc, info, self.header, self.bpp, usage)?;
        let Some(encoded) = self.encoded else {
            return Some(Source {
                image: self.view(bits, rows, colors)?,
                coverage: None,
            });
        };
        let count = self.width.checked_mul(self.height)?;
        if count > 1 << 26 || rows != self.height {
            return None;
        }
        let bytes = self.row_bytes(self.height)?;
        let mut decoded = Vec::new();
        decoded.try_reserve_exact(bytes).ok()?;
        decoded.resize(bytes, 0u8);
        let mut mask = Vec::new();
        mask.try_reserve_exact(count.div_ceil(8)).ok()?;
        mask.resize(count.div_ceil(8), 0u8);
        // Decode all runs privately. A malformed stream cannot leak any
        // partially decoded pixels to a selected surface.
        let painted = crate::user32::cursor::rle::decode_runs(
            std::slice::from_raw_parts(bits, encoded.bytes),
            self.width,
            self.height,
            self.bpp as usize,
            encoded.palette_len,
            |x, y, index| {
                let row = y * self.stride;
                if self.bpp == 8 {
                    decoded[row + x] = index;
                } else {
                    decoded[row + (x >> 1)] |= index << (4 * ((x & 1) ^ 1));
                }
                let at = (self.height - 1 - y) * self.width + x;
                mask[at >> 3] |= 1 << (at & 7);
            },
        )?;
        let ptr = decoded.as_ptr();
        let mut image = self.view(ptr, self.height, colors)?;
        image.backing = BitmapBuffer::external(ptr as usize, Some(Arc::new(decoded)));
        let coverage = (painted < count).then_some(Coverage {
            width: self.width,
            height: self.height,
            bits: mask,
        });
        Some(Source { image, coverage })
    }
}

fn supplied_size(limit: u32) -> usize {
    if limit == 0 {
        usize::MAX
    } else {
        limit as usize
    }
}

// Win32u callers can provide byte limits. The public APIs pass zero when
// lengths are implicit. Do not fetch a mask or palette past an explicit end.
pub(crate) unsafe fn dib_transfer_range(
    info: *const u8,
    usage: u32,
    max_info: u32,
    max_bits: u32,
    scans: Option<u32>,
) -> bool {
    let Some(layout) = Layout::input(info, usage, supplied_size(max_info)) else {
        return false;
    };
    let rows = layout.height.min(scans.map_or(usize::MAX, |n| n as usize));
    layout
        .input_size(rows)
        .is_some_and(|n| n <= supplied_size(max_bits))
}

pub(crate) unsafe fn packed_dib_size(info: *const u8, usage: u32, max_size: u32) -> Option<usize> {
    let limit = supplied_size(max_size);
    let layout = Layout::parse(info, usage, limit)?;
    let total = layout
        .info_len
        .checked_add(layout.row_bytes(layout.height)?)?;
    (total <= limit && guest_buffer(info, total, false)).then_some(total)
}

// Wine gdi32/objects.c handles zero dimensions with the stock bitmap.
// win32u/bitmap.c then normalizes signed dimensions and depth, and copies
// DIB masks or indexed tables only when a section is explicitly selected.
pub(super) unsafe fn create_bitmap(
    cx: i32,
    cy: i32,
    planes: u32,
    depth: u32,
    bits: *const u8,
    dib: Option<(Arc<[u32]>, Option<Masks>)>,
) -> usize {
    if cx == 0 || cy == 0 {
        return stock_handle(DEFAULT_STOCK_BITMAP);
    }
    if planes != 1
        || depth > 32
        || cx.unsigned_abs() > 0x07ff_ffff
        || cy.unsigned_abs() > 0x07ff_ffff
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let bpp = match depth {
        1 => 1,
        0 | 2..=4 => 4,
        5..=8 => 8,
        9..=16 => 16,
        17..=24 => 24,
        _ => 32,
    };
    let width = cx.unsigned_abs() as usize;
    let height = cy.unsigned_abs() as usize;
    let is_dib = dib.is_some();
    let stride = if is_dib {
        dib_stride(width, bpp)
    } else {
        (width * bpp as usize).div_ceil(16) * 2
    };
    let Some(total) = stride.checked_mul(height).filter(|&n| n <= MAX_IMAGE) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    if !bits.is_null() && !guest_buffer(bits, total, false) {
        return 0;
    }
    let ptr = crate::heap::alloc(total, true);
    if ptr.is_null() {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    if !bits.is_null() {
        std::ptr::copy_nonoverlapping(bits, ptr.cast::<u8>(), total);
    }
    let (colors, masks) = dib.unwrap_or_else(|| (palette::default_table(bpp), None));
    let bitmap = BitmapData {
        dimension: (0, 0),
        width,
        height,
        bpp,
        planes: 1,
        top_down: !is_dib,
        is_dib,
        colors,
        masks,
        backing: BitmapBuffer::owned(ptr as usize),
        stride,
        byte_len: total,
    };
    let handle = NEXT.fetch_add(4, Ordering::Relaxed);
    objs().lock().unwrap().insert(handle, Obj::Bitmap(bitmap));
    handle
}

pub(super) unsafe fn create_compatible_bitmap(hdc: usize, cx: i32, cy: i32) -> usize {
    if cx == 0 || cy == 0 {
        return stock_handle(DEFAULT_STOCK_BITMAP);
    }
    let (depth, format) = if hdc == 0 {
        // The runtime's display-compatible scratch surfaces use the
        // default 32-bit display when there is no source device.
        (32, None)
    } else {
        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = m.get(&hdc) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return 0;
        };
        if let Some(printer) = &dc.printer {
            (printer.caps(12) as u32, None)
        } else if dc.window != 0
            || hdc == WINDOW_DC_BASE
            || dc.display_source.is_some()
            || dc.bitmap == stock_handle(DEFAULT_STOCK_BITMAP)
        {
            (32, None)
        } else {
            let Some(Obj::Bitmap(selected)) = m.get(&dc.bitmap) else {
                crate::teb::set_last_error(ERROR_INVALID_HANDLE);
                return 0;
            };
            let format = selected
                .is_dib
                .then(|| (Arc::clone(&selected.colors), selected.masks));
            (selected.bpp as u32, format)
        }
    };
    create_bitmap(cx, cy, 1, depth, std::ptr::null(), format)
}

pub unsafe extern "win64" fn CreateDIBitmap(
    hdc: usize,
    header: *const u8,
    init: u32,
    bits: *const u8,
    info: *const u8,
    usage: u32,
) -> usize {
    let Some(size) = header_size(header, usize::MAX) else {
        return 0;
    };
    let (width, height, _, _) = dimensions(header, size);
    if size != 12 && matches!(header.add(16).cast::<u32>().read_unaligned(), 4 | 5) {
        return 0;
    }
    if width == 0 || height == 0 {
        return stock_handle(DEFAULT_STOCK_BITMAP);
    }
    create_dibitmap_internal(hdc, width, height, init, bits, info, usage)
}

pub(crate) unsafe fn create_dibitmap_internal(
    hdc: usize,
    width: i32,
    height: i32,
    init: u32,
    bits: *const u8,
    info: *const u8,
    usage: u32,
) -> usize {
    if width <= 0 || height == 0 || height == i32::MIN || usage > 1 || init & !CBM_INIT != 0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let height = height.abs();
    let bpp = if hdc == 0 {
        1
    } else {
        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = m.get(&hdc) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return 0;
        };
        match m.get(&dc.bitmap) {
            Some(Obj::Bitmap(bm)) => bm.bpp,
            _ if dc.window == 0
                && hdc != WINDOW_DC_BASE
                && dc.bitmap == stock_handle(DEFAULT_STOCK_BITMAP) =>
            {
                1
            }
            _ => 32,
        }
    };
    if !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32)
        || dib_stride(width as usize, bpp)
            .checked_mul(height as usize)
            .is_none_or(|n| n > MAX_IMAGE)
    {
        return 0;
    }
    if init == CBM_INIT
        && (bits.is_null() || !dib_transfer_range(info, usage, 0, 0, Some(height as u32)))
    {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let handle = CreateBitmap(width, height, 1, bpp as u32, std::ptr::null());
    if handle != 0
        && init == CBM_INIT
        && SetDIBits(hdc, handle, 0, height as u32, bits, info, usage) == 0
    {
        DeleteObject(handle);
        return 0;
    }
    handle
}

// Offsets are in visual top-to-bottom coordinates. Snapshot aliased rows
// before copying so a DIB's own storage may safely serve as the input.
unsafe fn transfer_rows(
    src: &BitmapData,
    first: usize,
    dst: &BitmapData,
    to: usize,
    rows: usize,
    coverage: Option<&Coverage>,
    color_dc: Option<&DcState>,
) -> bool {
    if rows == 0
        || first.checked_add(rows).is_none_or(|end| end > src.height)
        || to.checked_add(rows).is_none_or(|end| end > dst.height)
        || !src.valid_pixels(false)
        || !dst.valid_pixels(true)
        || !matches!(src.bpp, 1 | 4 | 8 | 16 | 24 | 32)
        || !matches!(dst.bpp, 1 | 4 | 8 | 16 | 24 | 32)
    {
        return false;
    }
    let mut snapshot = Vec::new();
    let mut captured = src.clone();
    if src.overlaps(dst.bits_ptr() as *const u8, dst.byte_len) {
        let Some(len) = rows.checked_mul(src.stride).filter(|&n| n <= MAX_IMAGE) else {
            return false;
        };
        if snapshot.try_reserve_exact(len).is_err() {
            return false;
        }
        snapshot.resize(len, 0);
        let live = (src.width * src.bpp as usize).div_ceil(8);
        for y in 0..rows {
            let Some(off) = src.row_offset(first + y) else {
                return false;
            };
            std::ptr::copy_nonoverlapping(
                (src.bits_ptr() as *const u8).add(off),
                snapshot.as_mut_ptr().add(y * src.stride),
                live,
            );
        }
        captured.height = rows;
        captured.byte_len = len;
        captured.top_down = true;
        captured.backing = BitmapBuffer::external(snapshot.as_ptr() as usize, None);
    }
    let first = if snapshot.is_empty() { first } else { 0 };
    let src = &captured;
    let width = src.width.min(dst.width);
    let same = color_dc.is_none()
        && src.bpp == dst.bpp
        && src.masks == dst.masks
        && src.colors == dst.colors;
    let row_bits = width * src.bpp as usize;
    for row in 0..rows {
        let sy = first + row;
        let dy = to + row;
        if coverage.is_none() && same && (row_bits % 8 == 0 || src.width == dst.width) {
            let (Some(src_off), Some(dst_off)) = (src.row_offset(sy), dst.row_offset(dy)) else {
                return false;
            };
            std::ptr::copy_nonoverlapping(
                (src.bits_ptr() as *const u8).add(src_off),
                (dst.bits_ptr() as *mut u8).add(dst_off),
                row_bits.div_ceil(8),
            );
        } else {
            for x in 0..width {
                if coverage.is_some_and(|c| !c.contains(x as i32, sy as i32)) {
                    continue;
                }
                if same && src.bpp <= 8 {
                    let Some(index) = src.index_at(x, sy) else {
                        return false;
                    };
                    if !dst.set_index(x, dy, index) {
                        return false;
                    }
                } else {
                    let Some(rgba) = src.get_rgba(x as i32, sy as i32) else {
                        return false;
                    };
                    let rgba = color_dc.map_or(rgba, |dc| dc.icm_pixel(rgba));
                    if !dst.set_rgba(x as i32, dy as i32, rgba) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

pub(super) unsafe fn set_dibits(
    hdc: usize,
    hbm: usize,
    start: u32,
    lines: u32,
    bits: *const u8,
    info: *const u8,
    usage: u32,
) -> i32 {
    let Some(layout) = Layout::input(info, usage, usize::MAX) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    // RLE describes a whole image. A nonempty request consumes the entire
    // stream independently of startscan and the supplied nonzero count.
    let (start, lines) = if layout.encoded.is_some() && lines != 0 {
        (0, layout.height as u32)
    } else {
        (start, lines)
    };
    if lines == 0 || start as usize >= layout.height || lines > i32::MAX as u32 {
        return 0;
    }
    let rows = if layout.top_down {
        lines as usize
    } else {
        (lines as usize).min(layout.height - start as usize)
    };
    let available = rows.min(layout.height);
    let Some(source) = layout.source(hdc, bits, available, info, usage) else {
        return 0;
    };
    let m = objs().lock().unwrap();
    let Some(Obj::Bitmap(dest)) = m.get(&hbm) else {
        return 0;
    };
    // startscan is measured from the bottom of the full source image for
    // both orientations. The passed buffer contains only the requested rows.
    let y = layout.height as i64 - rows as i64 - start as i64;
    let first = (-y).max(0) as usize;
    let to = y.max(0) as usize;
    let remaining = available
        .saturating_sub(first)
        .min(dest.height.saturating_sub(to));
    let color_dc = match m.get(&hdc) {
        Some(Obj::Dc(dc)) if dc.icm_enabled() => Some(&dc.state),
        _ => None,
    };
    if remaining > 0
        && !transfer_rows(
            &source.image,
            first,
            dest,
            to,
            remaining,
            source.coverage.as_ref(),
            color_dc,
        )
    {
        return 0;
    }
    rows as i32
}

unsafe fn query_bitmap(bm: &BitmapData, info: *mut u8, header: usize) -> i32 {
    if header == 12 {
        if bm.width > u16::MAX as usize || bm.height > u16::MAX as usize {
            return 0;
        }
        info.add(4).cast::<[u16; 4]>().write_unaligned([
            bm.width as u16,
            bm.height as u16,
            1,
            bm.bpp,
        ]);
    } else {
        let Some(bytes) = dib_stride(bm.width, bm.bpp)
            .checked_mul(bm.height)
            .and_then(|n| u32::try_from(n).ok())
        else {
            return 0;
        };
        let comp = if matches!(bm.bpp, 16 | 32) {
            BI_BITFIELDS
        } else {
            BI_RGB
        };
        info.add(4).cast::<[u32; 9]>().write_unaligned([
            bm.width as u32,
            bm.height as u32,
            1 | ((bm.bpp as u32) << 16),
            comp,
            bytes,
            0,
            0,
            0,
            0,
        ]);
    }
    bm.height as i32
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn get_dibits_internal(
    hdc: usize,
    hbm: usize,
    start: u32,
    lines: u32,
    bits: *mut u8,
    info: *mut u8,
    usage: u32,
    max_bits: u32,
    max_info: u32,
) -> i32 {
    let limit = supplied_size(max_info);
    let Some(header) = header_size(info, limit) else {
        return 0;
    };
    if usage > 1 || !guest_buffer(info, header, true) {
        return 0;
    }
    let (width, height, planes, bpp) = dimensions(info, header);
    let m = objs().lock().unwrap();
    let Some(Obj::Bitmap(bm)) = m.get(&hbm) else {
        return 0;
    };
    if hdc != 0 && !matches!(m.get(&hdc), Some(Obj::Dc(_))) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let query = bits.is_null() || lines == 0 || start >= height.unsigned_abs();
    if query && bpp == 0 {
        return query_bitmap(bm, info, header);
    }
    if width <= 0
        || height == 0
        || height == i32::MIN
        || (planes != 1 && !query)
        || !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32)
    {
        return 0;
    }
    let width = width as usize;
    let top_down = height < 0;
    let height = height.unsigned_abs() as usize;
    let stride = dib_stride(width, bpp);
    let Some(image) = stride
        .checked_mul(height)
        .and_then(|n| u32::try_from(n).ok())
    else {
        return 0;
    };
    let compression = if header == 12 {
        BI_RGB
    } else {
        info.add(16).cast::<u32>().read_unaligned()
    };
    let masks = match compression {
        BI_RGB => None,
        BI_BITFIELDS if matches!(bpp, 16 | 32) => {
            let defaults = if bpp == 16 {
                Masks([0x7c00, 0x3e0, 0x1f])
            } else {
                Masks([0xff0000, 0xff00, 0xff])
            };
            Some(if bpp == bm.bpp {
                bm.masks.unwrap_or(defaults)
            } else {
                defaults
            })
        }
        _ => return 0,
    };
    let table_count = if bpp <= 8 { 1usize << bpp } else { 0 };
    let entry_size = if usage == 1 {
        2
    } else if header == 12 {
        3
    } else {
        4
    };
    let info_len = (header + table_count * entry_size).max(if masks.is_some() { 52 } else { 0 });
    if info_len > limit || !guest_buffer(info, info_len, true) {
        return 0;
    }
    let colors: Arc<[u32]> = if table_count == 0 {
        Arc::default()
    } else if usage == 1 {
        let Some(Obj::Dc(dc)) = m.get(&hdc) else {
            return 0;
        };
        let Some(pal) = palette::mapped_colors(&m, dc.palette).filter(|p| !p.is_empty()) else {
            return 0;
        };
        (0..table_count)
            .map(|i| pal[i % pal.len()] & 0x00ff_ffff)
            .collect()
    } else if bm.bpp == bpp && bm.colors.len() == table_count {
        bm.colors.clone()
    } else {
        palette::default_table(bpp)
    };
    let mut result = 1;
    if !query {
        let rows = (lines as usize).min(height - start as usize);
        let layout = Layout {
            width,
            height,
            top_down,
            bpp,
            stride,
            header,
            info_len,
            masks,
            encoded: None,
        };
        let Some(len) = layout.row_bytes(rows) else {
            return 0;
        };
        if len > supplied_size(max_bits) || !guest_buffer(bits, len, true) {
            return 0;
        }
        let mut out = Vec::new();
        if out.try_reserve_exact(len).is_err() {
            return 0;
        }
        out.resize(len, 0u8);
        let Some(dst) = layout.view(out.as_mut_ptr(), rows, colors.clone()) else {
            return 0;
        };
        let first = height - start as usize - rows;
        let copied = rows.min(bm.height.saturating_sub(first));
        if copied == 0 || !transfer_rows(bm, first, &dst, 0, copied, None, None) {
            return 0;
        }
        std::ptr::copy_nonoverlapping(out.as_ptr(), bits, len);
        result = rows as i32;
    }
    if header != 12 {
        info.add(20).cast::<u32>().write_unaligned(image);
        info.add(32).cast::<u32>().write_unaligned(0);
    }
    if let Some(masks) = masks {
        info.add(40).cast::<[u32; 3]>().write_unaligned(masks.0);
    }
    for (i, &color) in colors.iter().enumerate() {
        let [r, g, b, _] = color.to_le_bytes();
        let p = info.add(header + i * entry_size);
        match entry_size {
            2 => p.cast::<u16>().write_unaligned(i as u16),
            3 => p.cast::<[u8; 3]>().write_unaligned([b, g, r]),
            _ => p.cast::<[u8; 4]>().write_unaligned([b, g, r, 0]),
        }
    }
    result
}

// The source of SetDIBitsToDevice is in DIB pixels and the destination
// point alone is transformed. The requested interval is relative to the
// bottom of the full DIB, even for a top-down subset of scan lines.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn SetDIBitsToDevice(
    hdc: usize,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    x_src: i32,
    y_src: i32,
    start: u32,
    lines: u32,
    bits: *const u8,
    info: *const u8,
    usage: u32,
) -> i32 {
    let Some(layout) = Layout::input(info, usage, usize::MAX) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let (start, lines) = if layout.encoded.is_some() && lines != 0 {
        (0, layout.height as u32)
    } else {
        (start, lines)
    };
    if lines == 0
        || lines > i32::MAX as u32
        || start as usize >= layout.height
        || width == 0
        || height == 0
        || width > i32::MAX as u32
        || height > i32::MAX as u32
    {
        return 0;
    }
    let mut rows = if layout.top_down {
        lines as usize
    } else {
        (lines as usize).min(layout.height - start as usize)
    };
    let mut sy = start as i64 + rows as i64 - (y_src as i64 + height as i64);
    if sy > 0 && !layout.top_down && layout.encoded.is_none() {
        if sy as usize >= rows {
            return 0;
        }
        rows -= sy as usize;
        sy = 0;
    }
    let Some(source) = layout.source(hdc, bits, rows.min(layout.height), info, usage) else {
        return 0;
    };
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return 0;
    };

    if layout.top_down && sy >= rows as i64 {
        return rows as i32;
    }
    if x_src as i64 + width as i64 <= 0
        || x_src as i64 >= source.image.width as i64
        || sy + height as i64 <= 0
        || sy >= source.image.height as i64
    {
        return 0;
    }
    if let Some(rec) = &dc.meta {
        let Some(length) = layout.input_size(rows.min(layout.height)) else { return 0; };
        if rec.kind == 4 && layout.encoded.is_some() {
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return 0;
        }
        let ok = rec.dib(
            dc,
            [x, y, width as i32, height as i32],
            [x_src, y_src, width as i32, height as i32],
            Some((start, rows as u32)), usage, SRCCOPY,
            std::slice::from_raw_parts(info, layout.info_len),
            std::slice::from_raw_parts(bits, length),
        );
        return if ok { rows as i32 } else { 0 };
    }
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return 0;
    };
    let p = dc.device_point(POINT { x, y });
    let dst = (p.x, p.y, width as i32, height as i32);
    let src = (x_src, sy as i32, width as i32, height as i32);
    let brush = dc.brush(&m, dc.brush);
    if blit::copy_pixels(
        dc,
        bm,
        dst,
        &source.image,
        src,
        SRCCOPY,
        None,
        &brush,
        blit::CopyMode::Dib(source.coverage.as_ref()),
    ) == FALSE
    {
        0
    } else {
        rows as i32
    }
}

fn source_origin(origin: i32, extent: i32, limit: usize) -> Option<i32> {
    let first = origin.checked_add(i32::from(extent < 0))?;
    let end = first as i64 + extent as i64;
    let a = (first as i64).min(end);
    let b = (first as i64).max(end);
    (extent != 0 && a < limit as i64 && b > 0).then_some(first)
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn StretchDIBits(
    hdc: usize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    x_src: i32,
    y_src: i32,
    width_src: i32,
    height_src: i32,
    bits: *const u8,
    info: *const u8,
    usage: u32,
    rop: u32,
) -> i32 {
    let Some(layout) = Layout::input(info, usage, usize::MAX) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(source) = layout.source(hdc, bits, layout.height, info, usage) else {
        return 0;
    };
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return 0;
    };
    if let Some(rec) = &dc.meta {
        let Some(length) = layout.input_size(layout.height) else { return 0; };
        if rec.kind == 4 && layout.encoded.is_some() {
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return 0;
        }
        let ok = rec.dib(
            dc, [x, y, width, height], [x_src, y_src, width_src, height_src],
            None, usage, rop,
            std::slice::from_raw_parts(info, layout.info_len),
            std::slice::from_raw_parts(bits, length),
        );
        return if ok { layout.height as i32 } else { 0 };
    }
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        return 0;
    };
    let Some((dx, dy, dw, dh)) = dc.device_transfer_rop(x, y, width, height, rop) else {
        return 0;
    };
    let rop = rop & !0x8000_0000; // NOMIRRORBITMAP
    let native_origin = x_src == 0 && y_src == 0 && dw == width_src && dh == height_src;
    let mut sx = x_src;
    let mut sy = y_src;
    let (mut sw, mut sh) = (width_src, height_src);
    let (mut dx, mut dy, mut dw, mut dh) = (dx, dy, dw, dh);
    if rop != SRCCOPY || native_origin {
        if dw == 1 && sw > 1 {
            sw -= 1;
        }
        if dh == 1 && sh > 1 {
            sh -= 1;
        }
    }
    // Matching negative extents follow the GDI non-SRCCOPY edge convention.
    if rop != SRCCOPY && dw < 0 && dw == sw {
        let (Some(a), Some(b), Some(n)) =
            (dx.checked_add(dw), sx.checked_add(sw), dw.checked_neg())
        else {
            return 0;
        };
        (dx, sx, dw, sw) = (a, b, n, n);
    }
    if rop != SRCCOPY && dh < 0 && dh == sh {
        let (Some(a), Some(b), Some(n)) =
            (dy.checked_add(dh), sy.checked_add(sh), dh.checked_neg())
        else {
            return 0;
        };
        (dy, sy, dh, sh) = (a, b, n, n);
    }
    if !layout.top_down || (rop == SRCCOPY && !native_origin) {
        let Ok(y) = i32::try_from(layout.height as i64 - sy as i64 - sh as i64) else {
            return 0;
        };
        sy = y;
    }
    if sy as i64 >= layout.height as i64 && (sy as i64 + sh as i64 + 1) < layout.height as i64 {
        sy = layout.height as i32 - 1;
    } else if sy > 0 && sy as i64 + sh as i64 + 1 < 0 {
        sy = -1 - sh;
    }
    let (Some(sx), Some(sy)) = (
        source_origin(sx, sw, layout.width),
        source_origin(sy, sh, layout.height),
    ) else {
        return 0;
    };
    let (Some(dx), Some(dy)) = (
        dx.checked_add(i32::from(dw < 0)),
        dy.checked_add(i32::from(dh < 0)),
    ) else {
        return 0;
    };
    let brush = dc.brush(&m, dc.brush);
    if blit::copy_pixels(
        dc,
        bm,
        (dx, dy, dw, dh),
        &source.image,
        (sx, sy, sw, sh),
        rop,
        None,
        &brush,
        // Wine clips sparse runs only for a direct SRCCOPY from the
        // origin. Scaling and other ROPs sample zero-index gap pixels.
        blit::CopyMode::StretchDib(if native_origin && rop == SRCCOPY {
            source.coverage.as_ref()
        } else {
            None
        }),
    ) == FALSE
    {
        return 0;
    }
    if rop != SRCCOPY && layout.top_down {
        -(layout.height as i32)
    } else {
        layout.height as i32
    }
}

// The file-mapping handle remains caller owned. Keep the mapped view
// alive for the bitmap and all in-flight clones, just like a DXGI owner.
struct MappedDib {
    base: usize,
    handle: usize,
    offset: u32,
}

impl Drop for MappedDib {
    fn drop(&mut self) {
        unsafe {
            crate::kernel32::file::UnmapViewOfFile(self.base as *const std::ffi::c_void);
        }
    }
}

pub(super) fn section_info(bm: &BitmapData) -> Option<(usize, u32)> {
    let mapping = bm
        .backing
        .external_owner
        .as_deref()?
        .downcast_ref::<MappedDib>()?;
    Some((mapping.handle, mapping.offset))
}

pub(super) unsafe fn create_section(
    hdc: usize,
    info: *const u8,
    usage: u32,
    out: *mut *mut std::ffi::c_void,
    section: HANDLE,
    offset: u32,
) -> usize {
    if !out.is_null() {
        if !guest_buffer(out, 1, true) {
            return 0;
        }
        out.write_unaligned(std::ptr::null_mut());
    }
    let Some(layout) = Layout::parse(info, usage, usize::MAX) else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(colors) = palette::read_color_table(hdc, info, layout.header, layout.bpp, usage)
    else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(length) = layout.row_bytes(layout.height) else {
        crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    };
    let backing = if section.is_null() {
        let bits = crate::heap::alloc(length, true);
        if bits.is_null() {
            return 0;
        }
        BitmapBuffer::owned(bits as usize)
    } else {
        if offset & 3 != 0 {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        // MapViewOfFile may map padding at the end of the last page. The
        // DIB itself must fit in the section's reported size.
        if crate::kernel32::file::mapping_info(section)
            .map(|entry| entry.0)
            .is_none_or(|n| offset as u64 + length as u64 > n)
        {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
            return 0;
        }
        const FILE_MAP_WRITE: u32 = 2;
        let aligned = offset & !0xffff;
        let prefix = (offset - aligned) as usize;
        let view = crate::kernel32::file::MapViewOfFile(
            section,
            FILE_MAP_WRITE,
            0,
            aligned,
            prefix + length,
        );
        if view.is_null() {
            return 0;
        }
        let owner = MappedDib {
            base: view as usize,
            handle: section as usize,
            offset,
        };
        BitmapBuffer::external(
            view.cast::<u8>().add(prefix) as usize,
            Some(Arc::new(owner)),
        )
    };
    let bits = backing.bits_ptr;
    let bm = BitmapData {
        dimension: (0, 0),
        width: layout.width,
        height: layout.height,
        bpp: layout.bpp,
        planes: 1,
        top_down: layout.top_down,
        is_dib: true,
        colors,
        masks: layout.masks,
        backing,
        stride: layout.stride,
        byte_len: length,
    };
    let h = NEXT.fetch_add(4, Ordering::Relaxed);
    objs().lock().unwrap().insert(h, Obj::Bitmap(bm));
    if !out.is_null() {
        out.write_unaligned(bits as *mut std::ffi::c_void);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn header(w: i32, h: i32, bpp: u16) -> [u8; 40] {
        let mut out = [0u8; 40];
        out[..4].copy_from_slice(&40u32.to_le_bytes());
        out[4..8].copy_from_slice(&w.to_le_bytes());
        out[8..12].copy_from_slice(&h.to_le_bytes());
        out[12..14].copy_from_slice(&1u16.to_le_bytes());
        out[14..16].copy_from_slice(&bpp.to_le_bytes());
        out
    }

    #[test]
    fn compatible_bitmap_copies_selected_dib_format_without_sharing_storage() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let info = rle_header(4, 0);
            let mut header = info;
            header[16..20].copy_from_slice(&BI_RGB.to_le_bytes());
            let mut ptr = null_mut();
            let src = CreateDIBSection(dc, header.as_ptr(), 0, &mut ptr, null_mut(), 0);
            assert_ne!(src, 0);
            let old = SelectObject(dc, src);
            assert_eq!(SetPixel(dc, 0, 0, 0xff), 0xff);
            let dest = CreateCompatibleBitmap(dc, 6, 2);
            assert_ne!(dest, 0);
            let mut desc = [0u8; 104];
            assert_eq!(GetObjectW(dest, 104, desc.as_mut_ptr()), 104);
            assert_eq!(&desc[18..20], &4u16.to_le_bytes());
            assert_eq!(&desc[12..16], &4i32.to_le_bytes());
            let clone = desc.as_ptr().add(24).cast::<usize>().read_unaligned();
            assert_ne!(clone, 0);
            assert_ne!(clone, ptr as usize);
            assert_eq!(SelectObject(dc, dest), src);
            assert_eq!(GetPixel(dc, 0, 0), 0);
            assert_eq!(SetPixel(dc, 1, 0, 0xff00), 0xff00);
            let mut rgb = [0u8; 16];
            assert_eq!(GetDIBColorTable(dc, 0, 4, rgb.as_mut_ptr()), 4);
            assert_eq!(rgb, &header[40..56]);
            assert_eq!(SetDIBColorTable(dc, 1, 1, [0u8; 4].as_ptr()), 1);
            assert_eq!(SelectObject(dc, src), dest);
            assert_eq!(GetPixel(dc, 0, 0), 0xff);
            assert_eq!(SelectObject(dc, old), src);
            assert_eq!(DeleteObject(src), TRUE);
            assert_eq!(DeleteObject(dest), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn bitmap_creation_normalizes_depth_checks_indirect_type_and_bounds_dimensions() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let stock = GetCurrentObject(dc, OBJ_BITMAP);
            assert_eq!(CreateCompatibleBitmap(dc, 0, 5), stock);
            assert_eq!(CreateBitmap(0, 5, 0, 0, null()), stock);
            assert_eq!(CreateDiscardableBitmap(dc, 3, 0), stock);
            assert_eq!(CreateCompatibleBitmap(usize::MAX, 1, 1), 0);
            assert_eq!(CreateCompatibleDC(usize::MAX), 0);
            assert_eq!(CreateBitmap(i32::MIN, 1, 1, 1, null()), 0);
            assert_eq!(CreateBitmap(1, 1, 2, 8, null()), 0);
            assert_eq!(CreateBitmap(1, 1, 1, 33, null()), 0);
            assert_eq!(CreateCompatibleBitmap(dc, 1 << 24, 1000), 0);
            let mut bytes = [0u8; 33];
            let p = bytes.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(1);
            p.add(4).cast::<i32>().write_unaligned(-3);
            p.add(8).cast::<i32>().write_unaligned(-2);
            p.add(16).cast::<u16>().write_unaligned(1);
            p.add(18).cast::<u16>().write_unaligned(15);
            assert_eq!(CreateBitmapIndirect(p), 0);
            p.cast::<u32>().write_unaligned(0);
            let h = CreateBitmapIndirect(p);
            assert_ne!(h, 0);
            assert_eq!(GetObjectW(h, 32, p), 32);
            assert_eq!(p.add(4).cast::<[u32; 3]>().read_unaligned(), [3, 2, 6]);
            assert_eq!(p.add(18).cast::<u16>().read_unaligned(), 16);
            assert_eq!(DeleteObject(h), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn mapped_dib_shares_pixels_and_owns_exactly_one_view() {
        use crate::kernel32::file::{
            mapping_info, mapping_size, CreateFileMappingW, MapViewOfFile, UnmapViewOfFile,
        };
        use crate::kernel32::threads::CloseHandle;
        unsafe {
            let section =
                CreateFileMappingW(INVALID_HANDLE_VALUE, null_mut(), 4, 0, 0x10100, null());
            assert!(!section.is_null());
            // Anonymous sections have rounded capacity. Only the structured
            // payload length retains the exact caller-requested byte count.
            assert_eq!(mapping_size(section), Some(0x10100));
            assert_eq!(mapping_info(section).unwrap().0, 0x11000);
            let outer = MapViewOfFile(section, 2, 0, 0, 0x10100);
            assert!(!outer.is_null());
            let info = header(2, -2, 32);
            let mut pixels = null_mut();
            let dc = CreateCompatibleDC(0);
            assert_eq!(
                CreateDIBSection(dc, info.as_ptr(), 0, &mut pixels, section, 3),
                0
            );
            assert!(pixels.is_null());
            assert_eq!(
                CreateDIBSection(dc, info.as_ptr(), 0, &mut pixels, section, 0x10ffc),
                0
            );
            assert!(pixels.is_null());
            // The same image fits in the rounded tail of the section.
            let tail = CreateDIBSection(dc, info.as_ptr(), 0, &mut pixels, section, 0x100fc);
            assert_ne!(tail, 0);
            assert!(!pixels.is_null());
            assert_eq!(DeleteObject(tail), TRUE);

            // A read-only grant cannot create a writable bitmap or leave
            // any GDI mapping attached to the denied section.
            let read_only =
                CreateFileMappingW(INVALID_HANDLE_VALUE, null_mut(), 2, 0, 4096, null());
            assert!(!read_only.is_null());
            pixels = outer;
            assert_eq!(
                CreateDIBSection(dc, info.as_ptr(), 0, &mut pixels, read_only, 0),
                0
            );
            assert!(pixels.is_null());
            assert!(!objs().lock().unwrap().values().any(|obj| {
                matches!(obj, Obj::Bitmap(bm) if section_info(bm).is_some_and(|entry| entry.0 == read_only as usize))
            }));
            assert_eq!(CloseHandle(read_only), TRUE);
            assert!(mapping_info(read_only).is_none());

            let bm = CreateDIBSection(dc, info.as_ptr(), 0, &mut pixels, section, 0x1000c);
            assert_ne!(bm, 0);
            assert!(!pixels.is_null());
            let old = SelectObject(dc, bm);
            let backing = outer.cast::<u8>().add(0x1000c);
            backing.cast::<u32>().write_unaligned(0x78123456);
            assert_eq!(GetPixel(dc, 0, 0), 0x563412);
            assert_eq!(SetPixel(dc, 1, 1, 0x123456), 0x123456);
            assert_eq!(
                backing.add(12).cast::<u32>().read_unaligned() & 0xffffff,
                0x563412
            );
            let mut desc = [0u8; 104];
            assert_eq!(GetObjectW(bm, 104, desc.as_mut_ptr()), 104);
            assert_eq!(&desc[88..96], &(section as usize).to_le_bytes());
            assert_eq!(&desc[96..100], &0x1000cu32.to_le_bytes());
            assert_eq!(CloseHandle(section), TRUE);
            assert_eq!(GetPixel(dc, 0, 0), 0x563412);
            assert_eq!(SelectObject(dc, old), bm);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(backing.cast::<u32>().read_unaligned(), 0x78123456);
            assert_eq!(UnmapViewOfFile(outer), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    fn rle_header(depth: u16, count: usize) -> [u8; 56] {
        let mut info = [0u8; 56];
        info[..40].copy_from_slice(&header(4, 2, depth));
        info[16..20].copy_from_slice(&if depth == 4 { BI_RLE4 } else { BI_RLE8 }.to_le_bytes());
        info[20..24].copy_from_slice(&(count as u32).to_le_bytes());
        info[32..36].copy_from_slice(&4u32.to_le_bytes());
        // Black, red, green, blue.
        info[46] = 255;
        info[49] = 255;
        info[52] = 255;
        info
    }

    #[test]
    fn sparse_rle_runs_preserve_holes_and_explicit_zero_indices_overwrite_them() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 12, 2);
            let prior = SelectObject(dc, bm);
            assert_eq!(PatBlt(dc, 0, 0, 12, 2, WHITENESS), TRUE);
            // Each stream paints the bottom row [red, hole, hole, black]
            // and the top row [blue, green, red, black].
            let rle8 = [1u8, 1, 0, 2, 2, 0, 1, 0, 0, 0, 0, 4, 3, 2, 1, 0, 0, 1];
            let rle4 = [1u8, 0x10, 0, 2, 2, 0, 1, 0, 0, 0, 0, 4, 0x32, 0x10, 0, 1];
            let info8 = rle_header(8, rle8.len());
            let info4 = rle_header(4, rle4.len());
            // Nonempty SetDIBits requests ignore the scan interval for RLE.
            assert_eq!(SetDIBits(dc, bm, 1, 1, rle8.as_ptr(), info8.as_ptr(), 0), 2);
            assert_eq!(
                SetDIBitsToDevice(dc, 4, 0, 4, 2, 0, 0, 1, 1, rle4.as_ptr(), info4.as_ptr(), 0),
                2
            );
            assert_eq!(
                StretchDIBits(
                    dc,
                    8,
                    0,
                    4,
                    2,
                    0,
                    0,
                    4,
                    2,
                    rle8.as_ptr(),
                    info8.as_ptr(),
                    0,
                    SRCCOPY
                ),
                2
            );
            for i in [0, 4, 8] {
                assert_eq!(
                    [0, 1, 2, 3].map(|x| GetPixel(dc, i + x, 0)),
                    [0xff0000, 0x00ff00, 0xff, 0]
                );
                assert_eq!(
                    [0, 1, 2, 3].map(|x| GetPixel(dc, i + x, 1)),
                    [0xff, 0xffffff, 0xffffff, 0]
                );
            }
            assert_eq!(SetStretchBltMode(dc, COLORONCOLOR), BLACKONWHITE);
            assert_eq!(
                StretchDIBits(
                    dc,
                    0,
                    0,
                    8,
                    2,
                    0,
                    0,
                    4,
                    2,
                    rle4.as_ptr(),
                    info4.as_ptr(),
                    0,
                    SRCCOPY
                ),
                2
            );
            assert_eq!(GetPixel(dc, 1, 1), 0xff);
            assert_eq!(GetPixel(dc, 2, 1), 0); // Stretch uses zero-index padding.
            assert_eq!(GetPixel(dc, 3, 0), 0xff00);
            let copy = CreateDIBitmap(
                dc,
                info8.as_ptr(),
                CBM_INIT,
                rle8.as_ptr(),
                info8.as_ptr(),
                0,
            );
            assert_ne!(copy, 0);
            assert_eq!(SelectObject(dc, copy), bm);
            assert_eq!(GetPixel(dc, 0, 0), 0xff0000);
            assert_eq!(GetPixel(dc, 0, 1), 0xff);
            assert_eq!(SelectObject(dc, prior), copy);
            assert_eq!(DeleteObject(copy), TRUE);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn malformed_compressed_transfers_do_not_modify_the_destination() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 4, 2);
            let prior = SelectObject(dc, bm);
            let bytes = [4u8, 1, 0, 0, 4, 9, 0, 1];
            let mut info = rle_header(8, bytes.len());
            assert_eq!(SetPixel(dc, 0, 1, 0x785634), 0x785634);
            assert!(!dib_transfer_range(info.as_ptr(), 0, 56, 7, None));
            assert!(!dib_transfer_range(info.as_ptr(), 0, 55, 8, None));
            assert!(dib_transfer_range(info.as_ptr(), 0, 56, 8, Some(1)));
            assert_eq!(SetDIBits(dc, bm, 0, 2, bytes.as_ptr(), info.as_ptr(), 0), 0);
            assert_eq!(
                SetDIBitsToDevice(dc, 0, 0, 4, 2, 0, 0, 0, 2, bytes.as_ptr(), info.as_ptr(), 0),
                0
            );
            assert_eq!(
                CreateDIBitmap(
                    dc,
                    info.as_ptr(),
                    CBM_INIT,
                    bytes.as_ptr(),
                    info.as_ptr(),
                    0
                ),
                0
            );
            let mut out = std::ptr::dangling_mut();
            assert_eq!(
                CreateDIBSection(dc, info.as_ptr(), 0, &mut out, null_mut(), 0),
                0
            );
            assert!(out.is_null());
            assert!(packed_dib_size(info.as_ptr(), 0, 56).is_none());
            info[20..24].copy_from_slice(&3u32.to_le_bytes()); // incomplete escape
            assert_eq!(
                StretchDIBits(
                    dc,
                    0,
                    0,
                    4,
                    2,
                    0,
                    0,
                    4,
                    2,
                    bytes.as_ptr(),
                    info.as_ptr(),
                    0,
                    SRCCOPY
                ),
                0
            );
            assert_eq!(GetPixel(dc, 0, 1), 0x785634);
            info[8..12].copy_from_slice(&(-2i32).to_le_bytes());
            assert!(!dib_transfer_range(info.as_ptr(), 0, 56, 8, None));
            info[8..12].copy_from_slice(&2i32.to_le_bytes());
            info[16..20].copy_from_slice(&BI_RLE4.to_le_bytes());
            assert!(!dib_transfer_range(info.as_ptr(), 0, 56, 8, None));
            assert_eq!(SelectObject(dc, prior), bm);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn bitfields_and_unaligned_limits_are_checked_before_output() {
        unsafe {
            let mut packed = [0u8; 57];
            packed[1..41].copy_from_slice(&header(2, -1, 16));
            let info = packed.as_mut_ptr().add(1);
            info.add(16).cast::<u32>().write_unaligned(BI_BITFIELDS);
            info.add(40)
                .cast::<[u32; 3]>()
                .write_unaligned([0xf800, 0x07e0, 0x001f]);
            info.add(52)
                .cast::<[u16; 2]>()
                .write_unaligned([0x07e0, 0xf800]);
            assert!(dib_transfer_range(info, 0, 52, 4, None));
            assert!(!dib_transfer_range(info, 0, 51, 4, None));
            assert!(!dib_transfer_range(info, 0, 52, 3, None));
            assert_eq!(packed_dib_size(info, 0, 56), Some(56));
            assert_eq!(packed_dib_size(info, 0, 55), None);
            let dc = CreateCompatibleDC(0);
            let mut ptr = null_mut();
            let bm = CreateDIBSection(dc, info, 0, &mut ptr, null_mut(), 0);
            assert_ne!(bm, 0);
            let old = SelectObject(dc, bm);
            assert_eq!(SetDIBits(dc, bm, 0, 1, info.add(52), info, 0), 1);
            assert_eq!(GetPixel(dc, 0, 0), 0x00ff00);
            assert_eq!(GetPixel(dc, 1, 0), 0x0000ff);
            assert_eq!(SetPixel(dc, 1, 0, 0xff0000), 0xff0000);
            assert_eq!(ptr.cast::<u16>().add(1).read_unaligned(), 0x1f);
            let mut section = [0u8; 104];
            assert_eq!(GetObjectW(bm, 104, section.as_mut_ptr()), 104);
            assert_eq!(&section[72..84], &packed[41..53]);
            let mut out = [0xaa; 6];
            assert_eq!(
                get_dibits_internal(dc, bm, 0, 1, out.as_mut_ptr().add(1), info, 0, 3, 52),
                0
            );
            assert_eq!(out, [0xaa; 6]);
            assert_eq!(
                get_dibits_internal(dc, bm, 0, 1, out.as_mut_ptr().add(1), info, 0, 4, 52),
                1
            );
            assert_eq!(out, [0xaa, 0xe0, 0x07, 0x1f, 0, 0xaa]);
            info.add(44).cast::<u32>().write_unaligned(0x07ff); // overlaps the blue channel
            assert!(!dib_transfer_range(info, 0, 52, 4, None));
            assert_eq!(SetDIBits(dc, bm, 0, 1, info.add(52), info, 0), 0);
            assert_eq!(GetPixel(dc, 1, 0), 0xff0000);
            assert_eq!(SelectObject(dc, old), bm);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn create_dibitmap_copies_palette_and_actual_rows() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let compatible = CreateCompatibleBitmap(dc, 4, 4);
            let old = SelectObject(dc, compatible);
            let mut info = [0u8; 48];
            info[..40].copy_from_slice(&header(3, 2, 1));
            info[40..48].copy_from_slice(&[4, 5, 6, 0, 7, 8, 9, 0]);
            let mut bits = [0xa0, 0, 0, 0, 0x40, 0, 0, 0];
            let bm = CreateDIBitmap(dc, info.as_ptr(), CBM_INIT, bits.as_ptr(), info.as_ptr(), 0);
            assert_ne!(bm, 0);
            bits.fill(0);
            assert_eq!(SelectObject(dc, bm), compatible);
            assert_eq!(GetPixel(dc, 0, 0), 0x040506);
            assert_eq!(GetPixel(dc, 1, 0), 0x070809);
            assert_eq!(GetPixel(dc, 0, 1), 0x070809);
            let mut query = header(0, 0, 0);
            assert_eq!(
                GetDIBits(dc, bm, 0, 0, null_mut(), query.as_mut_ptr(), 0),
                2
            );
            assert_eq!(&query[4..16], &header(3, 2, 32)[4..16]);
            assert_eq!(
                CreateDIBitmap(dc, info.as_ptr(), CBM_INIT, null(), info.as_ptr(), 0),
                0
            );
            assert_eq!(
                CreateDIBitmap(dc, info.as_ptr(), CBM_INIT, bits.as_ptr(), null(), 0),
                0
            );
            let pattern = CreateDIBitmap(0, info.as_ptr(), 0, null(), null(), 0);
            let mut object = [0u8; 32];
            assert_eq!(GetObjectW(pattern, 32, object.as_mut_ptr()), 32);
            assert_eq!(&object[18..20], &[1, 0]);
            assert_eq!(DeleteObject(pattern), TRUE);
            assert_eq!(SelectObject(dc, old), bm);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteObject(compatible), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn partial_scans_clip_and_preserve_indexed_pixels_on_alias() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut info = [0u8; 48];
            info[..40].copy_from_slice(&header(2, 3, 1));
            info[40..48].copy_from_slice(&[4, 5, 6, 0, 4, 5, 6, 0]);
            let mut ptr = null_mut();
            let bm = CreateDIBSection(dc, info.as_ptr(), 0, &mut ptr, null_mut(), 0);
            let bits = ptr.cast::<u8>();
            assert!(!bits.is_null());
            bits.write(0x80);
            bits.add(4).write(0x40);
            assert_eq!(SetDIBits(dc, bm, 1, 2, bits, info.as_ptr(), 0), 2);
            assert_eq!(bits.add(4).read(), 0x80);
            assert_eq!(bits.add(8).read(), 0x40);
            assert_eq!(GetDIBits(dc, bm, 1, 2, bits, info.as_mut_ptr(), 0), 2);
            assert_eq!(bits.read(), 0x80);
            assert_eq!(bits.add(4).read(), 0x40);
            assert_eq!(DeleteObject(bm), TRUE);
            let bm = CreateCompatibleBitmap(dc, 8, 8);
            let old = SelectObject(dc, bm);
            let data = [0xff, 0, 0, 0, 0, 0x80, 0, 0];
            let bmp = header(1, 4, 24);
            assert_eq!(GetDeviceCaps(dc, 38) & 0x3200, 0x3200);
            assert_eq!(SetViewportOrgEx(dc, 1, 1, null_mut()), TRUE);
            assert_eq!(
                SetDIBitsToDevice(dc, 0, 0, 1, 4, 0, 0, 1, 2, data.as_ptr(), bmp.as_ptr(), 0),
                2
            );
            assert_eq!(GetPixel(dc, 0, 0), 0);
            assert_eq!(GetPixel(dc, 0, 1), 0x008000);
            assert_eq!(GetPixel(dc, 0, 2), 0xff0000);
            assert_eq!(GetPixel(dc, 0, 3), 0);
            assert_eq!(
                SetDIBitsToDevice(dc, 0, 0, 1, 4, 0, 0, 4, 1, data.as_ptr(), bmp.as_ptr(), 0),
                0
            );
            assert_ne!(IntersectClipRect(dc, 1, 1, 3, 3), RGN_ERROR);
            let top = header(1, -2, 24);
            assert_eq!(
                StretchDIBits(
                    dc,
                    1,
                    1,
                    4,
                    4,
                    0,
                    0,
                    1,
                    2,
                    data.as_ptr(),
                    top.as_ptr(),
                    0,
                    SRCCOPY
                ),
                2
            );
            assert_ne!(SelectClipRgn(dc, 0), RGN_ERROR);
            assert_eq!(GetPixel(dc, 1, 1), 0xff0000);
            assert_eq!(GetPixel(dc, 3, 1), 0);
            assert_eq!(GetPixel(dc, 1, 3), 0);
            assert_eq!(SelectObject(dc, old), bm);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn registered_bridges_take_scan_count_pointer_and_rop_from_full_slots() {
        type Entry = unsafe extern "C" fn(
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            f64,
            f64,
            f64,
            f64,
        ) -> i32;
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 5, 5);
            let old = SelectObject(dc, bm);
            let info = header(1, 1, 24);
            let data = [0x12u8, 0x34, 0x56, 0];
            let put: Entry =
                std::mem::transmute(crate::lookup("gdi32.dll", "SetDIBitsToDevice").unwrap());
            let scale: Entry =
                std::mem::transmute(crate::lookup("gdi32.dll", "StretchDIBits").unwrap());
            let bits = data.as_ptr() as u64;
            let bmi = info.as_ptr() as u64;
            assert_eq!(
                put(
                    dc as u64,
                    1,
                    2,
                    1,
                    1,
                    0,
                    0,
                    0,
                    0xbad0_0000_0000_0001,
                    bits,
                    bmi,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0.,
                    0.,
                    0.,
                    0.
                ),
                1
            );
            assert_eq!(GetPixel(dc, 1, 2), 0x123456);
            assert_eq!(
                scale(
                    dc as u64,
                    0,
                    0,
                    5,
                    5,
                    0,
                    0,
                    1,
                    1,
                    bits,
                    bmi,
                    0,
                    0xbad0_0000_0000_0000 | SRCCOPY as u64,
                    0,
                    0,
                    0,
                    0.,
                    0.,
                    0.,
                    0.
                ),
                1
            );
            assert_eq!(GetPixel(dc, 4, 4), 0x123456);
            assert_eq!(SelectObject(dc, old), bm);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }
}
