//! DIB views and bitmap/icon interchange adapted from Wine 12.0-rc2
//! dlls/gdiplus/image.c, dlls/gdiplus/tests/image.c and include/gdiplusflat.h.
//! Embedded bitmap transfers follow dlls/win32u/dib.c.
//! Copyright (C) 1993, 1994 Alexandre Julliard, 2007 Google (Evan Stade),
//! 2012, 2016 Dmitry Timoshkov
//! and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32::{self, guest_buffer};
use crate::user32::cursor;

type Handle = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct InfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    depth: u16,
    compression: u32,
    image_size: u32,
    x_ppm: i32,
    y_ppm: i32,
    colors_used: u32,
    colors_important: u32,
}

const _: () = assert!(std::mem::size_of::<InfoHeader>() == 40);

fn dib_format(h: &InfoHeader, masks: Option<[u32; 3]>) -> Option<PixelFormat> {
    match (h.compression, h.depth) {
        (0, 1) => Some(PIXEL_FORMAT_1BPP_INDEXED),
        (0, 4) => Some(PIXEL_FORMAT_4BPP_INDEXED),
        (0, 8) => Some(PIXEL_FORMAT_8BPP_INDEXED),
        (0, 16) => Some(PIXEL_FORMAT_16BPP_RGB555),
        (0, 24) => Some(PIXEL_FORMAT_24BPP_RGB),
        (0, 32) => Some(PIXEL_FORMAT_32BPP_RGB),
        // BI_BITFIELDS. Only layouts directly representable by our live
        // scan0 views are allowed. No reinterpretation as a different RGB order.
        (3, 16 | 32) => match (h.depth, masks?) {
            (16, [0x7c00, 0x03e0, 0x001f]) => Some(PIXEL_FORMAT_16BPP_RGB555),
            (16, [0xf800, 0x07e0, 0x001f]) => Some(PIXEL_FORMAT_16BPP_RGB565),
            (32, [0xff0000, 0xff00, 0xff]) => Some(PIXEL_FORMAT_32BPP_RGB),
            _ => None,
        },
        _ => None,
    }
}

// EMRs own their pixels. A sparse RLE image uses source-over for the
// unpainted gaps left by a delta, end-of-line or end-of-bitmap escape.
pub(super) struct RecordBitmap {
    pub(super) image: GpImageObj,
    pub(super) bottom_up: bool,
    pub(super) sparse: bool,
}

fn finish_bitmap(h: &InfoHeader, bytes: Vec<u8>, sparse: bool) -> RecordBitmap {
    RecordBitmap {
        image: GpImageObj::new(
            h.width as u32,
            h.height.unsigned_abs(),
            PIXEL_FORMAT_32BPP_ARGB,
            IMAGE_FORMAT_MEMORY_BMP,
            PixelBacking::Owned {
                bytes,
                stride: h.width as usize * 4,
            },
        ),
        bottom_up: h.height > 0,
        sparse,
    }
}

fn blend_argb(color: u32, opacity: u8, key: Option<u32>) -> u32 {
    if Some(color) == key {
        return 0;
    }
    let a = ((color >> 24) * u32::from(opacity) + 127) / 255;
    (color & 0x00ff_ffff) | (a << 24)
}

// BI_BITFIELDS in an EMR is a copy, unlike live Scan0 storage. Permit
// any non-overlapping contiguous RGB masks within a 16- or 32-bit word,
// including reversed channel order and 10-bit fields.
struct Channels([(u32, u32); 3]);

impl Channels {
    fn parse(masks: [u32; 3], depth: u16) -> Result<Self, GpStatus> {
        let mut occupied = 0;
        let mut fields = [(0, 0); 3];
        for (field, mask) in fields.iter_mut().zip(masks) {
            if mask == 0 || mask & occupied != 0 || depth == 16 && mask > 0xffff {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let shift = mask.trailing_zeros();
            let max = mask >> shift;
            if max & max.wrapping_add(1) != 0 {
                return Err(STATUS_INVALID_PARAMETER);
            }
            occupied |= mask;
            *field = (shift, max);
        }
        Ok(Self(fields))
    }
    fn rgb(&self, value: u32) -> u32 {
        let [r, g, b] = self.0.map(|(shift, max)| {
            let v = u64::from((value >> shift) & max);
            ((v * 255 + u64::from(max / 2)) / u64::from(max)) as u32
        });
        0xff00_0000 | (r << 16) | (g << 8) | b
    }
}

// Wine win32u/dib.c build_rle_bitmap tracks the painted runs as a clip.
// Here the zero-initialized gaps stay transparent. Decode the run stream
// directly into the top-down output. Each escape and literal run is bounded
// by both biSizeImage and cbBits. Absolute data is padded to WORD size.
fn rle_bitmap(h: &InfoHeader, input: &[u8], palette: &[u32]) -> Result<RecordBitmap, GpStatus> {
    const INVALID: GpStatus = STATUS_INVALID_PARAMETER;
    if h.height < 0 || h.image_size < 2 {
        return Err(INVALID);
    }
    let data = input.get(..h.image_size as usize).ok_or(INVALID)?;
    let (width, height) = (h.width as usize, h.height as usize);
    let mut output = texture::zero_bytes(width * height * 4)?;
    // Keep this private until all commands and color indices are valid.
    let painted = cursor::rle::decode_runs(
        data,
        width,
        height,
        h.depth as usize,
        palette.len(),
        |x, y, index| {
            let dst = ((height - 1 - y) * width + x) * 4;
            output[dst..dst + 4].copy_from_slice(&palette[index as usize].to_le_bytes());
        },
    )
    .ok_or(INVALID)?;
    Ok(finish_bitmap(h, output, painted != width * height))
}

fn encoded_bitmap(h: &InfoHeader, input: &[u8]) -> Result<RecordBitmap, GpStatus> {
    const INVALID: GpStatus = STATUS_INVALID_PARAMETER;
    if h.depth != 0 || h.height < 0 {
        return Err(INVALID);
    }
    let data = input.get(..h.image_size as usize).ok_or(INVALID)?;
    if !data.starts_with(if h.compression == 4 {
        b"\xff\xd8\xff"
    } else {
        b"\x89PNG\r\n\x1a\n"
    }) {
        return Err(INVALID);
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let mut frame = apple_imageio::decode_frame(data, 0).ok_or(INVALID)?;
        if (frame.width, frame.height) != (h.width as u32, h.height as u32) {
            return Err(INVALID);
        }
        // GDI permits JPEG and PNG in SRCCOPY records. Only AlphaBlend
        // uses an embedded alpha channel and that requires 32bpp PARGB.
        for p in frame.pixels.chunks_exact_mut(4) {
            p[3] = 255;
        }
        Ok(finish_bitmap(h, frame.pixels, false))
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        log::warn!(
            "GdipPlayMetafileRecord requires ImageIO for DIB compression {}",
            h.compression
        );
        Err(STATUS_NOT_IMPLEMENTED)
    }
}

fn record_header(info: &[u8]) -> Result<InfoHeader, GpStatus> {
    if info.len() < 40 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let h = unsafe { info.as_ptr().cast::<InfoHeader>().read_unaligned() };
    if !(40..=info.len()).contains(&(h.size as usize))
        || h.planes != 1
        || h.width <= 0
        || h.height == 0
        || h.height == i32::MIN
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(h)
}

// MaskBlt and PlgBlt test the stored bit, independent of the mask's
// palette. The private GDI bitmap is top-down with WORD-aligned scanlines.
pub(super) fn mask_bitmap(info: &[u8], bits: &[u8], usage: u32) -> Result<usize, GpStatus> {
    let h = record_header(info)?;
    let width = h.width as u32;
    let height = h.height.unsigned_abs();
    if usage > 2 || h.depth != 1 || h.compression != 0 || h.colors_used > 2 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let src = (width as usize).div_ceil(32) * 4;
    let dst = (width as usize).div_ceil(16) * 2;
    let rows = height as usize;
    if bits.len() < rows * src
        || h.image_size != 0 && !(rows * src..=bits.len()).contains(&(h.image_size as usize))
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut data = texture::zero_bytes(rows * dst)?;
    for (y, row) in data.chunks_exact_mut(dst).enumerate() {
        let from = if h.height < 0 { y } else { rows - 1 - y } * src;
        row.copy_from_slice(&bits[from..from + dst]);
    }
    let handle = unsafe { gdi32::CreateBitmap(h.width, height as i32, 1, 1, data.as_ptr()) };
    if handle == 0 {
        Err(STATUS_OUT_OF_MEMORY)
    } else {
        Ok(handle)
    }
}

// A monochrome DDB brush uses the DC text and background colors at
// selection time. A reversed or non-black-and-white DIB retains its own
// table, matching the test in gdi32/enhmetafile.c.
pub(super) fn mono_header(
    info: &[u8],
    usage: u32,
    colors: [u32; 2],
) -> Result<Option<Vec<u8>>, GpStatus> {
    let h = record_header(info)?;
    let offset = h.size as usize;
    if h.depth != 1 || h.compression != 0 {
        return Ok(None);
    }
    if usage != 2
        && (usage != 0 || info.get(offset..offset + 8) != Some(&[0, 0, 0, 0, 255, 255, 255, 0]))
    {
        return Ok(None);
    }
    let mut header = texture::zero_bytes(offset + 8)?;
    header[..offset].copy_from_slice(&info[..offset]);
    header[32..36].copy_from_slice(&2u32.to_le_bytes());
    for (entry, argb) in header[offset..].chunks_exact_mut(4).zip(colors) {
        entry.copy_from_slice(&(argb & 0xffffff).to_le_bytes());
    }
    Ok(Some(header))
}

// DIB_PAL_COLORS carries WORD indices into the selected logical palette
// instead of RGBQUADs. Resolve these now so the image cannot retain the DC's
// HPALETTE or read padding as another index.
pub(super) fn palette_header(
    info: &[u8],
    selected: usize,
    direct: bool,
) -> Result<Vec<u8>, GpStatus> {
    let h = record_header(info)?;
    if !matches!(h.depth, 1 | 4 | 8) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let capacity = 1usize << h.depth;
    let n = if h.colors_used == 0 {
        capacity
    } else {
        h.colors_used as usize
    };
    if n > capacity {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let at = h.size as usize;
    let indices = if direct {
        // DIB_PAL_INDICES directly indexes the selected logical palette.
        None
    } else {
        Some(info.get(at..at + n * 2).ok_or(STATUS_INVALID_PARAMETER)?)
    };
    // Wine 12 win32u/dib.c fill_color_table_from_pal_colors fetches at
    // most biClrUsed entries and wraps each index by that returned count.
    let mut colors = [0u32; 256];
    let count =
        unsafe { gdi32::GetPaletteEntries(selected, 0, n as u32, colors.as_mut_ptr().cast()) }
            as usize;
    if count == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    // The expanded table contains every physical pixel index. Entries
    // after biClrUsed are black, with no reads past the supplied words.
    let mut header = texture::zero_bytes(at + capacity * 4)?;
    header[..at].copy_from_slice(&info[..at]);
    header[32..36].copy_from_slice(&(capacity as u32).to_le_bytes());
    for (slot, entry) in header[at..].chunks_exact_mut(4).take(n).enumerate() {
        let i = indices.map_or(slot, |words| {
            u16::from_le_bytes([words[slot * 2], words[slot * 2 + 1]]) as usize
        });
        let [r, g, b, _] = colors[i % count].to_le_bytes();
        entry.copy_from_slice(&[b, g, r, 0]);
    }
    Ok(header)
}

// SetDIBitsToDevice transmits only cScans rows. Translate the source
// relative to that band and decode only supplied rows. The declared bitmap
// height may exceed the number of accessible rows by design.
pub(super) fn record_scans(
    info: &[u8],
    bits: &[u8],
    start: u32,
    lines: u32,
    src: &mut GpRectF,
) -> Result<RecordBitmap, GpStatus> {
    let mut h = record_header(info)?;
    let height = h.height.unsigned_abs();
    if lines == 0 || src.width <= 0.0 || src.height <= 0.0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if matches!(h.compression, 1 | 2) {
        if h.height < 0 || src.x + src.width <= 0.0 || src.y + src.height <= 0.0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        h.width = (src.x + src.width) as i32;
        h.height = (src.y + src.height) as i32;
        src.y = 0.0;
    } else {
        if start >= height {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let rows = if h.height > 0 {
            lines.min(height - start)
        } else {
            lines
        };
        src.y = (start as f64 + rows as f64 - src.y as f64 - src.height as f64) as f32;
        h.height = if h.height > 0 {
            rows as i32
        } else {
            -(rows.min(height) as i32)
        };
    }
    decode_record(h, info, bits, false, 255, None)
}

// In an EMR, cbBmi and cbBits are the only valid extents. Unlike the live
// GdiDib API the slices end with the record. Decode into independent pixels
// before dropping the callback buffer. AlphaBlend supplies premultiplied
// BGRA only when AC_SRC_ALPHA is set.
pub(super) fn record_bitmap(
    info: &[u8],
    bits: &[u8],
    per_pixel_alpha: bool,
    opacity: u8,
    color_key: Option<u32>,
) -> Result<RecordBitmap, GpStatus> {
    decode_record(
        record_header(info)?,
        info,
        bits,
        per_pixel_alpha,
        opacity,
        color_key,
    )
}

fn decode_record(
    h: InfoHeader,
    info: &[u8],
    bits: &[u8],
    per_pixel_alpha: bool,
    opacity: u8,
    color_key: Option<u32>,
) -> Result<RecordBitmap, GpStatus> {
    const INVALID: GpStatus = STATUS_INVALID_PARAMETER;
    let offset = h.size as usize;
    if per_pixel_alpha && h.depth != 32 {
        return Err(INVALID);
    }
    let width = h.width as u32;
    let height = h.height.unsigned_abs();
    if width > MAX_IMAGE_DIM
        || height > MAX_IMAGE_DIM
        || width as usize * height as usize > MAX_OWNED_BYTES / 4
    {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let mut channels = None;
    let format = match (h.compression, h.depth) {
        (0, _) => dib_format(&h, None).ok_or(INVALID)?,
        (1, 8) => PIXEL_FORMAT_8BPP_INDEXED,
        (2, 4) => PIXEL_FORMAT_4BPP_INDEXED,
        (3, 16 | 32) => {
            if info.len() < 52 || offset != 40 && offset < 52 {
                return Err(INVALID);
            }
            let masks = unsafe { info.as_ptr().add(40).cast::<[u32; 3]>().read_unaligned() };
            if per_pixel_alpha && masks != [0xff0000, 0xff00, 0xff] {
                return Err(INVALID);
            }
            channels = Some(Channels::parse(masks, h.depth)?);
            PIXEL_FORMAT_32BPP_RGB
        }
        (4 | 5, _) if opacity == 255 && color_key.is_none() => return encoded_bitmap(&h, bits),
        (1..=5, _) => return Err(INVALID),
        (compression, bpp) => {
            log::warn!(
                "GdipPlayMetafileRecord cannot decode DIB compression {compression:#010x} at {bpp} bpp"
            );
            return Err(STATUS_NOT_IMPLEMENTED);
        }
    };
    let mut palette = [0u32; 256];
    let mut n = 0;
    if h.depth <= 8 {
        let capacity = 1usize << h.depth;
        n = if h.colors_used == 0 {
            capacity
        } else {
            h.colors_used as usize
        };
        if n > capacity {
            return Err(INVALID);
        }
        let table = info.get(offset..offset + n * 4).ok_or(INVALID)?;
        for (entry, rgb) in palette.iter_mut().zip(table.chunks_exact(4)) {
            let color = u32::from_le_bytes(rgb.try_into().unwrap()) | 0xff00_0000;
            *entry = blend_argb(color, opacity, color_key);
        }
    }
    if matches!(h.compression, 1 | 2) {
        return rle_bitmap(&h, bits, &palette[..n]);
    }
    let input_pitch = aligned_stride(width, h.depth as u32).ok_or(INVALID)?;
    if height as usize > bits.len() / input_pitch {
        return Err(INVALID);
    }
    let stride = width as usize * 4;
    let mut bytes = texture::zero_bytes(stride * height as usize)?;
    for (y, dst) in bytes.chunks_exact_mut(stride).enumerate() {
        let sy = if h.height > 0 {
            height as usize - 1 - y
        } else {
            y
        };
        let src = &bits[sy * input_pitch..(sy + 1) * input_pitch];
        for (x, px) in dst.chunks_exact_mut(4).enumerate() {
            let c = if n != 0 {
                let i = indexed::get(format, src, x).ok_or(INVALID)?;
                *palette[..n].get(i as usize).ok_or(INVALID)?
            } else {
                let rgb = if per_pixel_alpha {
                    decode_pixel_from_row(PIXEL_FORMAT_32BPP_PARGB, src, x).ok_or(INVALID)?
                } else if let Some(fields) = &channels {
                    let value = if h.depth == 16 {
                        u16::from_le_bytes(src[x * 2..x * 2 + 2].try_into().unwrap()) as u32
                    } else {
                        u32::from_le_bytes(src[x * 4..x * 4 + 4].try_into().unwrap())
                    };
                    fields.rgb(value)
                } else {
                    decode_pixel_from_row(format, src, x).ok_or(INVALID)?
                };
                blend_argb(rgb, opacity, color_key)
            };
            px.copy_from_slice(&c.to_le_bytes());
        }
    }
    Ok(finish_bitmap(&h, bytes, false))
}

unsafe fn dib_palette(
    h: &InfoHeader,
    info: *const u8,
    bits: *mut u8,
    allocation: Option<usize>,
) -> Result<Option<palette::Palette>, GpStatus> {
    if !matches!(h.depth, 1 | 4 | 8) {
        return Ok(None);
    }
    let capacity = 1usize << h.depth;
    let count = if h.colors_used == 0 {
        capacity
    } else {
        h.colors_used as usize
    };
    if count > capacity {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let required = h.size as usize + count * 4;
    // A zero biClrUsed is also common on header-only callers (Wine uses
    // Scan0's default palette). Read the implicit full table only when its
    // extent is known from a packed DIB or a tracked guest allocation.
    if h.colors_used == 0
        && info.wrapping_add(required) != bits.cast_const()
        && !allocation.is_some_and(|n| n >= required)
    {
        return Ok(None);
    }
    if allocation.is_some_and(|n| n < required) || !guest_buffer(info, required, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let rgb = info.add(h.size as usize).cast::<u32>();
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        entries.push(rgb.add(i).read_unaligned() | 0xff00_0000); // RGBQUAD's fourth byte is reserved.
    }
    Ok(Some(palette::Palette {
        flags: 0,
        entries: Arc::new(entries),
    }))
}

pub unsafe extern "win64" fn GdipCreateBitmapFromGdiDib(
    info: *const u8,
    bits: *mut u8,
    out: *mut Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) || !guest_buffer(info, 4, false) || bits.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let size = info.cast::<u32>().read_unaligned() as usize;
    let allocation = crate::heap::size(info.cast_mut().cast());
    if size < 40 || allocation.is_some_and(|n| n < size) || !guest_buffer(info, size, false) {
        return STATUS_INVALID_PARAMETER;
    }
    let h = info.cast::<InfoHeader>().read_unaligned();
    if h.size as usize != size
        || h.planes != 1
        || h.width <= 0
        || h.height == 0
        || h.height == i32::MIN
    {
        return STATUS_INVALID_PARAMETER;
    }
    let masks = if h.compression == 3 {
        // A 40-byte BITMAPINFOHEADER stores three additional mandatory
        // DWORDs immediately after the header. V2 and later include them.
        if (size != 40 && size < 52)
            || allocation.is_some_and(|n| n < 52)
            || !guest_buffer(info, 52, false)
        {
            return STATUS_INVALID_PARAMETER;
        }
        Some(info.add(40).cast::<[u32; 3]>().read_unaligned())
    } else {
        None
    };
    let Some(format) = dib_format(&h, masks) else {
        return STATUS_INVALID_PARAMETER;
    };
    let width = h.width as u32;
    let height = h.height.unsigned_abs();
    if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return STATUS_OUT_OF_MEMORY;
    }
    let Some(stride) = aligned_stride(width, h.depth as u32) else {
        return STATUS_OUT_OF_MEMORY;
    };
    let Some(length) = stride.checked_mul(height as usize) else {
        return STATUS_OUT_OF_MEMORY;
    };
    if !guest_buffer(bits, length, false)
        || crate::heap::size(bits.cast()).is_some_and(|n| n < length)
    {
        return STATUS_INVALID_PARAMETER;
    }
    // Positive heights are bottom-up. GDI+ retains the caller's storage and
    // returns the signed stride (and top row address) from a same-format lock.
    let (scan0, step) = if h.height > 0 {
        (bits.add(length - stride), -(stride as i32))
    } else {
        (bits, stride as i32)
    };
    let palette = match dib_palette(&h, info, bits, allocation) {
        Ok(value) => value,
        Err(status) => return status,
    };
    let mut image = std::ptr::null_mut();
    let status = GdipCreateBitmapFromScan0(h.width, height as i32, step, format, scan0, &mut image);
    if status != STATUS_OK {
        return status;
    }
    if let Some(palette) = palette {
        let Some(entry) = get_image(image) else {
            return STATUS_GENERIC_ERROR;
        };
        entry.lock().unwrap_or_else(|e| e.into_inner()).palette = palette;
    }
    out.write_unaligned(image);
    STATUS_OK
}

// LoadImageW checks the UTF-16 name and each PE span it reads, and pins
// tagged datafile handles for the lookup. A mapped PE may legitimately
// contain inaccessible pages outside the RT_BITMAP tree.
pub unsafe extern "win64" fn GdipCreateBitmapFromResource(
    instance: Handle,
    name: LPCWSTR,
    out: *mut Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) || name.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let hbm = cursor::LoadImageW(instance, name, 0, 0, 0, 0x2000); // IMAGE_BITMAP, LR_CREATEDIBSECTION
    if hbm == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let status = GdipCreateBitmapFromHBITMAP(hbm, 0, out);
    gdi32::DeleteObject(hbm);
    status
}

pub unsafe extern "win64" fn GdipCreateBitmapFromHICON(icon: usize, out: *mut Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) || icon == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    // GetIconInfo owns the color and mask representation even for shared
    // IDI_* handles. The native UI's symbolic icon payload need not contain
    // the pixels used by the corresponding USER32 memory DC.
    let mut info: cursor::ICONINFO = std::mem::zeroed();
    if cursor::GetIconInfo(icon, &mut info) == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let result = icon_image(&info);
    // Both handles returned by GetIconInfo belong to this call, including
    // for cursors and mask-only icons that GDI+ refuses to import.
    for hbm in [info.hbm_color, info.hbm_mask] {
        if hbm != 0 {
            gdi32::DeleteObject(hbm);
        }
    }
    match result {
        Ok(image) => {
            out.write_unaligned(insert_image(image) as Handle);
            STATUS_OK
        }
        Err(status) => status,
    }
}

unsafe fn icon_image(info: &cursor::ICONINFO) -> Result<GpImageObj, GpStatus> {
    if info.f_icon == 0 || info.hbm_mask == 0 || info.hbm_color == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let (width, height, _, mut bytes) =
        gdi32::copy_bitmap_bgra_opaque(info.hbm_color).ok_or(STATUS_GENERIC_ERROR)?;
    // GetBitmapBits returns WORD-aligned top-down rows for the 1bpp mask.
    // On import GDI+ uses the AND mask for opacity, ignoring any XOR alpha.
    let row = (width as usize).div_ceil(16) * 2;
    let mut mask = texture::zero_bytes(
        row.checked_mul(height as usize)
            .ok_or(STATUS_OUT_OF_MEMORY)?,
    )?;
    if gdi32::GetBitmapBits(info.hbm_mask, mask.len() as i32, mask.as_mut_ptr())
        != mask.len() as i32
    {
        return Err(STATUS_GENERIC_ERROR);
    }
    for (i, pixel) in bytes.chunks_exact_mut(4).enumerate() {
        let x = i % width as usize;
        let y = i / width as usize;
        if mask[y * row + x / 8] & (0x80 >> (x % 8)) != 0 {
            pixel.fill(0);
        }
    }
    Ok(GpImageObj::new(
        width,
        height,
        PIXEL_FORMAT_32BPP_ARGB,
        IMAGE_FORMAT_MEMORY_BMP,
        PixelBacking::Owned {
            bytes,
            stride: width as usize * 4,
        },
    ))
}

pub unsafe extern "win64" fn GdipCreateHICONFromBitmap(image: Handle, out: *mut usize) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(entry) = get_image(image) else {
        return STATUS_INVALID_PARAMETER;
    };
    let src = entry.lock().unwrap_or_else(|e| e.into_inner());
    if src.lock_state.is_some() {
        return STATUS_OBJECT_BUSY;
    }
    let (w, h) = (src.width as usize, src.height as usize);
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
        return STATUS_INVALID_PARAMETER; // CreateIcon size limit
    }
    let stride = w * 4;
    let mask_stride = w.div_ceil(16) * 2;
    let mut colors = match texture::zero_bytes(stride * h) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let rect = GpRect {
        x: 0,
        y: 0,
        width: w as i32,
        height: h as i32,
    };
    if !copy_image_rect_to_raw_buf(
        &src,
        rect,
        PIXEL_FORMAT_32BPP_PARGB,
        colors.as_mut_ptr() as usize,
        stride as isize,
        false,
    ) {
        return STATUS_GENERIC_ERROR;
    }
    drop(src);
    let mut mask = match texture::zero_bytes(mask_stride * h) {
        Ok(v) => v,
        Err(status) => return status,
    };
    for (y, row) in colors.chunks_exact(stride).enumerate() {
        for (x, pixel) in row.chunks_exact(4).enumerate() {
            if pixel[3] < 128 {
                mask[y * mask_stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    let icon = cursor::CreateIcon(
        std::ptr::null_mut(),
        w as i32,
        h as i32,
        1,
        32,
        mask.as_ptr(),
        colors.as_ptr(),
    );
    if icon == 0 {
        return STATUS_GENERIC_ERROR;
    }
    out.write_unaligned(icon);
    STATUS_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    unsafe fn header(w: i32, h: i32, depth: u16) -> InfoHeader {
        InfoHeader {
            size: 40,
            width: w,
            height: h,
            planes: 1,
            depth,
            ..std::mem::zeroed()
        }
    }

    unsafe fn pixel(image: Handle, x: i32, y: i32) -> u32 {
        let mut color = 0;
        assert_eq!(GdipBitmapGetPixel(image, x, y, &mut color), STATUS_OK);
        color
    }

    #[test]
    fn dib_views_preserve_scan0_stride_and_native_pixel_format() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut info = [0u8; 125];
            let raw = info.as_mut_ptr().add(1);
            let mut data = [0u8; 81];
            let bits = data.as_mut_ptr().add(1);
            let mut out = [0xa5u8; 10];
            let output = out.as_mut_ptr().add(1).cast::<Handle>();
            for (depth, expected_stride, format) in [
                (1, 4, PIXEL_FORMAT_1BPP_INDEXED),
                (4, 8, PIXEL_FORMAT_4BPP_INDEXED),
                (8, 12, PIXEL_FORMAT_8BPP_INDEXED),
                (16, 20, PIXEL_FORMAT_16BPP_RGB555),
                (24, 32, PIXEL_FORMAT_24BPP_RGB),
                (32, 40, PIXEL_FORMAT_32BPP_RGB),
            ] {
                for (size, height) in [(40, 2), (108, -2), (124, 2)] {
                    let h = InfoHeader {
                        size,
                        ..header(10, height, depth)
                    };
                    raw.cast::<InfoHeader>().write_unaligned(h);
                    assert_eq!(GdipCreateBitmapFromGdiDib(raw, bits, output), STATUS_OK);
                    let image = output.read_unaligned();
                    let mut lock: BitmapData = std::mem::zeroed();
                    assert_eq!(
                        GdipBitmapLockBits(image, null(), 0, format, &mut lock),
                        STATUS_OK
                    );
                    let (stride, first) = if height > 0 {
                        (-expected_stride, bits.add(expected_stride as usize))
                    } else {
                        (expected_stride, bits)
                    };
                    assert_eq!((lock.width, lock.height), (10, 2));
                    assert_eq!((lock.stride, lock.scan0), (stride, first));
                    assert_eq!((lock.pixel_format, lock.reserved), (format, 0));
                    assert_eq!(GdipBitmapUnlockBits(image, &mut lock), STATUS_OK);
                    if depth == 32 {
                        first.cast::<u32>().write_unaligned(0x00123456);
                        assert_eq!(pixel(image, 0, 0), 0xff123456);
                        assert_eq!(GdipBitmapSetPixel(image, 1, 0, 0xff00ff00), STATUS_OK);
                        assert_eq!(
                            first.add(4).cast::<u32>().read_unaligned() & 0xffffff,
                            0x00ff00
                        );
                    }
                    assert_eq!(GdipDisposeImage(image), STATUS_OK);
                }
            }
            assert_eq!((out[0], out[9]), (0xa5, 0xa5));
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn bitfields_and_invalid_dib_headers() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut info = [0u8; 109];
            let raw = info.as_mut_ptr().add(1);
            let mut data = [0u8; 4];
            let bits = data.as_mut_ptr();
            let mut out = null_mut();
            for (masks, green, format) in [
                ([0x7c00, 0x3e0, 0x1f], 0x03e0u16, PIXEL_FORMAT_16BPP_RGB555),
                ([0xf800, 0x7e0, 0x1f], 0x07e0u16, PIXEL_FORMAT_16BPP_RGB565),
            ] {
                let h = InfoHeader {
                    size: 108,
                    compression: 3,
                    ..header(2, 1, 16)
                };
                raw.cast::<InfoHeader>().write_unaligned(h);
                raw.add(40).cast::<[u32; 3]>().write_unaligned(masks);
                bits.cast::<u16>().write_unaligned(green);
                assert_eq!(GdipCreateBitmapFromGdiDib(raw, bits, &mut out), STATUS_OK);
                let mut actual = 0;
                assert_eq!(GdipGetImagePixelFormat(out, &mut actual), STATUS_OK);
                assert_eq!(actual, format);
                assert_eq!(pixel(out, 0, 0), 0xff00ff00);
                assert_eq!(GdipDisposeImage(out), STATUS_OK);
            }
            raw.add(40)
                .cast::<[u32; 3]>()
                .write_unaligned([0xff, 0xff, 0xff]);
            for h in [
                header(1, i32::MIN, 32),
                header(0, 1, 32),
                header(1, 0, 32),
                header(1, 1, 48),
                InfoHeader {
                    size: 12,
                    ..header(1, 1, 32)
                },
                InfoHeader {
                    planes: 2,
                    ..header(1, 1, 16)
                },
                InfoHeader {
                    colors_used: 3,
                    ..header(1, 1, 1)
                },
                InfoHeader {
                    compression: 1,
                    ..header(1, 1, 8)
                },
                InfoHeader {
                    size: 108,
                    compression: 3,
                    ..header(1, 1, 16)
                },
            ] {
                raw.cast::<InfoHeader>().write_unaligned(h);
                assert_eq!(
                    GdipCreateBitmapFromGdiDib(raw, bits, &mut out),
                    STATUS_INVALID_PARAMETER
                );
            }
            assert_eq!(
                GdipCreateBitmapFromGdiDib(null(), bits, &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipCreateBitmapFromGdiDib(raw, null_mut(), &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipCreateBitmapFromGdiDib(raw, bits, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            GdiplusShutdown(token);
        }
    }

    fn embedded_info(h: InfoHeader, entries: &[u32]) -> Vec<u8> {
        let mut bytes = vec![0u8; 40];
        unsafe { bytes.as_mut_ptr().cast::<InfoHeader>().write_unaligned(h) };
        for value in entries {
            bytes.extend(value.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn emr_runs_check_literal_padding_palette_delta_and_bitmap_extent() {
        let colors = [0xff000000, 0xffff0000, 0xff00ff00, 0xff0000ff];
        let data = [
            3, 0x12, 0, 4, 0x23, 0x31, 0, 0, 0, 2, 1, 0, 0, 3, 0x32, 0x10, 2, 0x13, 0, 1,
        ];
        let mut h = InfoHeader {
            compression: 2,
            image_size: data.len() as u32,
            colors_used: colors.len() as u32,
            ..unsafe { header(7, 2, 4) }
        };
        let info = embedded_info(h, &colors);
        let record = record_bitmap(&info, &data, false, 255, None).unwrap();
        assert!(record.bottom_up && record.sparse);
        for (y, indices) in [[4, 3, 2, 1, 1, 3, 4], [1, 2, 1, 2, 3, 3, 1]]
            .iter()
            .enumerate()
        {
            for (x, &index) in indices.iter().enumerate() {
                let color = colors.get(index).copied().unwrap_or(0);
                assert_eq!(
                    read_pixel_argb(&record.image, x as u32, y as u32),
                    Some(color)
                );
            }
        }
        for n in 0..data.len() {
            assert!(matches!(
                record_bitmap(&info, &data[..n], false, 255, None),
                Err(STATUS_INVALID_PARAMETER)
            ));
        }
        h.height = -2;
        assert!(record_bitmap(&embedded_info(h, &colors), &data, false, 255, None).is_err());

        let decode = |d: &[u8]| {
            let info = embedded_info(
                InfoHeader {
                    compression: 1,
                    image_size: d.len() as u32,
                    colors_used: colors.len() as u32,
                    ..unsafe { header(3, 1, 8) }
                },
                &colors,
            );
            record_bitmap(&info, d, false, 255, None)
        };
        let full = decode(&[0, 3, 3, 2, 1, 0xcd, 0, 1]).unwrap();
        assert!(!full.sparse);
        assert_eq!(read_pixel_argb(&full.image, 0, 0), Some(colors[3]));
        assert_eq!(read_pixel_argb(&full.image, 2, 0), Some(colors[1]));
        for bad in [
            &[0, 3, 3, 2, 1][..],
            &[4, 1, 0, 1],
            &[0, 2, 0, 1],
            &[0, 2, 4, 0],
            &[3, 4, 0, 1],
            &[0, 2],
        ] {
            assert!(matches!(decode(bad), Err(STATUS_INVALID_PARAMETER)));
        }
    }

    #[test]
    fn emr_nonstandard_bitfields_validate_masks_and_report_unknown_compression() {
        let mut h = InfoHeader {
            compression: 3,
            ..unsafe { header(1, -1, 32) }
        };
        let bits = ((0x3ffu32 << 20) | (512 << 10) | 1).to_le_bytes();
        let info = embedded_info(h, &[0x3ff, 0xffc00, 0x3ff00000]);
        let record = record_bitmap(&info, &bits, false, 255, None).unwrap();
        assert_eq!(read_pixel_argb(&record.image, 0, 0), Some(0xff00_80ff));
        assert!(record_bitmap(&info, &bits, true, 255, None).is_err());
        for masks in [
            [0, 0xff00, 0xff],
            [0xff00, 0xf000, 0xff],
            [0x550000, 0xff00, 0xff],
        ] {
            assert!(matches!(
                record_bitmap(&embedded_info(h, &masks), &bits, false, 255, None),
                Err(STATUS_INVALID_PARAMETER)
            ));
        }
        h.compression = u32::from_le_bytes(*b"YUY2");
        assert!(matches!(
            record_bitmap(&embedded_info(h, &[]), &bits, false, 255, None),
            Err(STATUS_NOT_IMPLEMENTED)
        ));
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn emr_png_and_jpeg_match_declared_size_and_encoding() {
        let frames = [EncodingFrame {
            width: 2,
            height: 1,
            format: PIXEL_FORMAT_32BPP_RGB,
            rgba: vec![255, 0, 0, 255, 255, 0, 0, 255],
            xres: 96.0,
            yres: 96.0,
            properties: Default::default(),
        }];
        for (compression, id) in [(4, CLSID_JPEG_CODEC), (5, CLSID_PNG_CODEC)] {
            let codec = BUILTIN_CODECS.iter().find(|c| c.clsid == id).unwrap();
            let mut data = Vec::new();
            assert!(apple_imageio::encode_frames(
                &mut data, &frames, codec, None
            ));
            let mut h = InfoHeader {
                compression,
                image_size: data.len() as u32,
                ..unsafe { header(2, 1, 0) }
            };
            let decode = |h| record_bitmap(&embedded_info(h, &[]), &data, false, 255, None);
            let record = decode(h).unwrap();
            let pixel = read_pixel_argb(&record.image, 1, 0).unwrap();
            assert_eq!(pixel >> 24, 255);
            assert!((pixel >> 16) & 255 > 245 && pixel & 255 < 10);
            h.width = 3;
            assert!(matches!(decode(h), Err(STATUS_INVALID_PARAMETER)));
            h.width = 2;
            h.compression = 9 - h.compression;
            assert!(matches!(decode(h), Err(STATUS_INVALID_PARAMETER)));
        }
    }

    #[test]
    fn partial_logical_palette_wraps_only_supplied_indices_and_pads_black() {
        unsafe {
            let mut info = [0u8; 44];
            let mut h = header(3, -1, 4);
            h.colors_used = 2;
            info.as_mut_ptr().cast::<InfoHeader>().write_unaligned(h);
            info[40..44].copy_from_slice(&[13, 0, 14, 0]);
            let stock = gdi32::GetStockObject(15);
            assert!(palette_header(&info[..43], stock, false).is_err());
            let resolved = palette_header(&info, stock, false).unwrap();
            assert_eq!(resolved.len(), 40 + 16 * 4);
            assert_eq!(&resolved[32..36], &16u32.to_le_bytes());
            assert_eq!(&resolved[40..44], &[0, 0, 0x80, 0]);
            assert!(resolved[44..].iter().all(|&byte| byte == 0));
            let record = record_bitmap(&resolved, &[0x01, 0xf0, 0, 0], false, 255, None).unwrap();
            assert_eq!(read_pixel_argb(&record.image, 0, 0), Some(0xff80_0000));
            assert_eq!(read_pixel_argb(&record.image, 1, 0), Some(0xff00_0000));
            assert_eq!(read_pixel_argb(&record.image, 2, 0), Some(0xff00_0000));
        }
    }

    #[test]
    fn packed_bitfields_and_indexed_record_byte_boundaries() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut packed = [0u8; 57];
            let info = packed.as_mut_ptr().add(1);
            let h = InfoHeader {
                compression: 3,
                ..header(1, 1, 16)
            };
            info.cast::<InfoHeader>().write_unaligned(h);
            info.add(40)
                .cast::<[u32; 3]>()
                .write_unaligned([0xf800, 0x07e0, 0x001f]);
            let bits = info.add(52);
            bits.cast::<u16>().write_unaligned(0x07e0);
            let mut image = null_mut();
            assert_eq!(
                GdipCreateBitmapFromGdiDib(info, bits, &mut image),
                STATUS_OK
            );
            assert_eq!(pixel(image, 0, 0), 0xff00_ff00);
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            assert!(record_bitmap(&packed[1..52], &packed[53..], false, 255, None).is_err());
            let RecordBitmap {
                image: record,
                bottom_up: up,
                ..
            } = record_bitmap(&packed[1..53], &packed[53..], false, 255, None).unwrap();
            assert!(up);
            assert_eq!(read_pixel_argb(&record, 0, 0), Some(0xff00_ff00));

            info.cast::<InfoHeader>().write_unaligned(header(2, -1, 1));
            info.add(40)
                .cast::<[u32; 2]>()
                .write_unaligned([0x0012_3456, 0x0065_4321]);
            let row = [0x80, 0, 0, 0];
            assert!(record_bitmap(&packed[1..48], &row, false, 255, None).is_err());
            let RecordBitmap {
                image: record,
                bottom_up: up,
                ..
            } = record_bitmap(&packed[1..49], &row, false, 255, None).unwrap();
            assert!(!up);
            assert_eq!(read_pixel_argb(&record, 0, 0), Some(0xff65_4321));
            assert_eq!(read_pixel_argb(&record, 1, 0), Some(0xff12_3456));
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn indexed_dib_and_texture_crop_preserve_duplicate_palette_indices() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut packed = [0u8; 61];
            let raw = packed.as_mut_ptr().add(1);
            let h = InfoHeader {
                colors_used: 4,
                ..header(3, -1, 4)
            };
            raw.cast::<InfoHeader>().write_unaligned(h);
            raw.add(40)
                .cast::<[u32; 4]>()
                .write_unaligned([0, 0x00ff00, 0x00ff00, 0xff0000]);
            raw.add(56).write(0x12);
            raw.add(57).write(0x30);
            let (mut image, mut copy, mut brush) = (null_mut(), null_mut(), null_mut());
            assert_eq!(
                GdipCreateBitmapFromGdiDib(raw, raw.add(56), &mut image),
                STATUS_OK
            );
            assert_eq!(pixel(image, 1, 0), 0xff00ff00);
            assert_eq!(
                GdipCreateTexture2I(image, 0, 1, 0, 2, 1, &mut brush),
                STATUS_OK
            );
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            packed.fill(0);
            assert_eq!(GdipGetTextureImage(brush, &mut copy), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(pixel(copy, 0, 0), 0xff00ff00);
            assert_eq!(pixel(copy, 1, 0), 0xffff0000);
            let mut lock: BitmapData = std::mem::zeroed();
            assert_eq!(
                GdipBitmapLockBits(
                    copy,
                    null(),
                    IMAGE_LOCK_MODE_READ,
                    PIXEL_FORMAT_4BPP_INDEXED,
                    &mut lock
                ),
                STATUS_OK
            );
            assert_eq!(lock.scan0.read(), 0x23);
            assert_eq!(GdipBitmapUnlockBits(copy, &mut lock), STATUS_OK);
            assert_eq!(GdipDisposeImage(copy), STATUS_OK);

            let raw = packed.as_mut_ptr().add(1);
            raw.cast::<InfoHeader>().write_unaligned(header(2, 1, 1));
            raw.add(40)
                .cast::<[u32; 2]>()
                .write_unaligned([0x112233, 0x445566]);
            raw.add(48).write(0x80);
            assert_eq!(
                GdipCreateBitmapFromGdiDib(raw, raw.add(48), &mut image),
                STATUS_OK
            );
            assert_eq!(pixel(image, 0, 0), 0xff445566);
            assert_eq!(pixel(image, 1, 0), 0xff112233);
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn stock_icons_use_shared_user32_pixels_and_reject_cursor_handles() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let sentinel = 0x1234usize as Handle;
            let mut image = sentinel;
            let cursor = cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR);
            assert_ne!(cursor, 0);
            assert_eq!(
                GdipCreateBitmapFromHICON(cursor, &mut image),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(image, sentinel);
            for id in 32512..=32518 {
                let icon = cursor::LoadIconW(null_mut(), id as LPCWSTR);
                assert_ne!(icon, 0);
                let (w, h, colors, mask, _) = cursor::icon_frame(icon).unwrap();
                assert_eq!(GdipCreateBitmapFromHICON(icon, &mut image), STATUS_OK);
                let mut size = [0u32; 2];
                assert_eq!(GdipGetImageWidth(image, &mut size[0]), STATUS_OK);
                assert_eq!(GdipGetImageHeight(image, &mut size[1]), STATUS_OK);
                assert_eq!(size, [w, h]);
                let pitch = (w as usize).div_ceil(16) * 2;
                for (i, color) in colors.chunks_exact(4).enumerate() {
                    let x = i % w as usize;
                    let y = i / w as usize;
                    let expected = if mask[y * pitch + x / 8] & (0x80 >> (x % 8)) == 0 {
                        u32::from_le_bytes(color.try_into().unwrap()) | 0xff00_0000
                    } else {
                        0
                    };
                    assert_eq!(pixel(image, x as i32, y as i32), expected);
                }
                assert_eq!(GdipDisposeImage(image), STATUS_OK);
                assert_eq!(cursor::LoadIconW(null_mut(), id as LPCWSTR), icon);
                assert!(cursor::icon_frame(icon).is_some());
            }
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn icon_conversion_uses_word_stride_mask_and_premultiplied_color_planes() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let mut data = [
                0x00ff0000u32,
                0x7f00ff00,
                0x80ff0000,
                0xffff0000,
                0xff00ff00,
                0xff0000ff,
            ];
            let (mut image, mut restored) = (null_mut(), null_mut());
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    3,
                    2,
                    12,
                    PIXEL_FORMAT_32BPP_ARGB,
                    data.as_mut_ptr().cast(),
                    &mut image
                ),
                STATUS_OK
            );
            let mut output = [0xbbu8; 10];
            let raw = output.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(GdipCreateHICONFromBitmap(image, raw), STATUS_OK);
            let icon = raw.read_unaligned();
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            data.fill(0);
            let mut ii: cursor::ICONINFO = std::mem::zeroed();
            assert_eq!(cursor::GetIconInfo(icon, &mut ii), 1);
            let mut mask = [0u8; 4];
            assert_eq!(gdi32::GetBitmapBits(ii.hbm_mask, 4, mask.as_mut_ptr()), 4);
            assert_eq!((mask[0] & 0xe0, mask[2] & 0xe0), (0xc0, 0x00));
            assert_eq!(
                gdi32::GetBitmapBits(ii.hbm_color, 24, data.as_mut_ptr().cast()),
                24
            );
            assert_eq!(data[2], 0x80800000);
            assert_eq!(gdi32::DeleteObject(ii.hbm_mask), 1);
            assert_eq!(gdi32::DeleteObject(ii.hbm_color), 1);
            assert_eq!(GdipCreateBitmapFromHICON(icon, &mut restored), STATUS_OK);
            assert_eq!(cursor::DestroyIcon(icon), 1);
            assert_eq!(pixel(restored, 0, 0), 0);
            assert_eq!(pixel(restored, 1, 0), 0);
            assert_eq!(pixel(restored, 2, 0), 0xff800000);
            assert_eq!(pixel(restored, 0, 1), 0xffff0000);
            assert_eq!(pixel(restored, 2, 1), 0xff0000ff);
            assert_eq!(GdipDisposeImage(restored), STATUS_OK);
            assert_eq!(
                GdipCreateBitmapFromHICON(icon, &mut restored),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipCreateHICONFromBitmap(image, raw),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!((output[0], output[9]), (0xbb, 0xbb));
            let mono = cursor::CreateIcon(null_mut(), 3, 2, 1, 1, mask.as_ptr(), mask.as_ptr());
            assert_ne!(mono, 0);
            assert_eq!(
                GdipCreateBitmapFromHICON(mono, &mut restored),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(cursor::DestroyIcon(mono), 1);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn resource_bitmap_uses_named_pe_dib_and_oem_lookup() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            // A mapped PE32+ with RT_BITMAP, UTF-16 name "ABC", language 0409.
            let mut image = [0u32; 0x500 / 4];
            let base = image.as_mut_ptr().cast::<u8>();
            let word = |at, value| base.add(at).cast::<u16>().write_unaligned(value);
            let dword = |at, value| base.add(at).cast::<u32>().write_unaligned(value);
            word(0, 0x5a4d);
            dword(0x3c, 0x40);
            dword(0x40, 0x4550);
            word(0x54, 0xf0);
            word(0x58, 0x20b);
            dword(0x90, 0x500);
            dword(0xc4, 16);
            dword(0xd8, 0x200);
            dword(0xdc, 0x200);
            word(0x20e, 1);
            dword(0x210, 2);
            dword(0x214, 0x80000020);
            word(0x22c, 1);
            dword(0x230, 0x80000080);
            dword(0x234, 0x80000040);
            word(0x24e, 1);
            dword(0x250, 0x409);
            dword(0x254, 0x60);
            dword(0x260, 0x300);
            dword(0x264, 44);
            word(0x280, 3);
            word(0x282, 65);
            word(0x284, 66);
            word(0x286, 67);
            base.add(0x300)
                .cast::<InfoHeader>()
                .write_unaligned(header(1, 1, 24));
            dword(0x328, 0x123456);
            let mut guest = [0u8; 9];
            let name = guest.as_mut_ptr().add(1).cast::<u16>();
            name.cast::<[u16; 4]>().write_unaligned([97, 98, 99, 0]);
            let mut bitmap = null_mut();
            assert_eq!(
                GdipCreateBitmapFromResource(base.cast(), name, &mut bitmap),
                STATUS_OK
            );
            // No resource lookup should require access to unrelated pages.
            // Conversely, an inaccessible bitmap payload is rejected.
            use crate::kernel32::memory::{
                VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
                PAGE_NOACCESS, PAGE_READWRITE,
            };
            // Put the guard on a separate ARM64 host page, so the test
            // never depends on mixed 4 KiB subpage protection behavior.
            let mapped = VirtualAlloc(null_mut(), 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
                .cast::<u8>();
            assert!(!mapped.is_null());
            std::ptr::copy_nonoverlapping(base, mapped, 0x500);
            mapped.add(0x90).cast::<u32>().write_unaligned(0x8000);
            let guard = mapped.add(0x4000);
            let mut old = 0;
            assert_ne!(
                VirtualProtect(guard.cast(), 0x4000, PAGE_NOACCESS, &mut old),
                0
            );
            let mut copy = null_mut();
            assert_eq!(
                GdipCreateBitmapFromResource(mapped.cast(), name, &mut copy),
                STATUS_OK
            );
            assert_eq!(pixel(copy, 0, 0), 0xff123456);
            assert_eq!(GdipDisposeImage(copy), STATUS_OK);
            copy = null_mut();
            mapped.add(0x260).cast::<u32>().write_unaligned(0x4000);
            assert_eq!(
                GdipCreateBitmapFromResource(mapped.cast(), name, &mut copy),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipCreateBitmapFromResource(mapped.cast(), guard.cast(), &mut copy),
                STATUS_INVALID_PARAMETER
            );
            assert!(copy.is_null());
            assert_ne!(VirtualFree(mapped.cast(), 0, MEM_RELEASE), 0);
            image.fill(0);
            assert_eq!(pixel(bitmap, 0, 0), 0xff123456);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            assert_eq!(
                GdipCreateBitmapFromResource(base.cast(), name, &mut bitmap),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipCreateBitmapFromResource(null_mut(), 32754 as LPCWSTR, &mut bitmap),
                STATUS_OK
            );
            let mut width = 0;
            assert_eq!(GdipGetImageWidth(bitmap, &mut width), STATUS_OK);
            assert_eq!(width, 16);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            assert_eq!(
                GdipCreateBitmapFromResource(null_mut(), null(), &mut bitmap),
                STATUS_INVALID_PARAMETER
            );
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn dib_and_icon_exports_have_matching_ordinals() {
        let dib: unsafe extern "win64" fn(*const u8, *mut u8, *mut Handle) -> GpStatus =
            GdipCreateBitmapFromGdiDib;
        let resource: unsafe extern "win64" fn(Handle, LPCWSTR, *mut Handle) -> GpStatus =
            GdipCreateBitmapFromResource;
        let from_icon: unsafe extern "win64" fn(usize, *mut Handle) -> GpStatus =
            GdipCreateBitmapFromHICON;
        let to_icon: unsafe extern "win64" fn(Handle, *mut usize) -> GpStatus =
            GdipCreateHICONFromBitmap;
        for (slot, name, entry) in [
            (68, "GdipCreateBitmapFromGdiDib", dib as *const ()),
            (71, "GdipCreateBitmapFromHICON", from_icon as *const ()),
            (72, "GdipCreateBitmapFromResource", resource as *const ()),
            (88, "GdipCreateHICONFromBitmap", to_icon as *const ()),
        ] {
            assert_eq!(crate::lookup("gdiplus.dll", name), Some(entry), "{name}");
            assert_eq!(
                crate::lookup_ordinal("gdiplus.dll", slot),
                Some(entry),
                "{name}"
            );
        }
    }
}
