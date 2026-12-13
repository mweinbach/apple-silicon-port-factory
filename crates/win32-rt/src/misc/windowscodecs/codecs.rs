// Ported from Wine 11.23 dlls/windowscodecs/ (LGPL-2.1-or-later)
//! Image container codecs: pure-Rust BMP, PNG (via system libz), ICO, and DDS
//! decoders/encoders, plus Apple ImageIO JPEG/GIF/TIFF bridge (macOS & iOS).

#![allow(non_camel_case_types, dead_code)]

use super::abi::*;
use crate::com::Guid;
use crate::types::{E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, HRESULT};

const MAX_IMAGE_DIM: u32 = 32768;

// ============================================================================
// Decoded Image Structures
// ============================================================================

#[derive(Clone)]
pub struct DdsFrameMeta {
    pub format_info: WICDdsFormatInfo,
    pub width_in_blocks: u32,
    pub height_in_blocks: u32,
    pub block_data: Vec<u8>,
}

#[derive(Clone)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub pixel_format: Guid,
    pub bpp: u32,
    pub stride: u32,
    pub dpi_x: f64,
    pub dpi_y: f64,
    pub pixels: Vec<u8>,
    pub palette: Vec<u32>,
    pub icc_profile: Option<Vec<u8>>,
    pub dds_meta: Option<DdsFrameMeta>,
}

#[derive(Clone)]
pub struct DecodedImage {
    pub container_format: Guid,
    pub decoder_clsid: Guid,
    pub frames: Vec<DecodedFrame>,
    pub dds_params: Option<WICDdsParameters>,
}

// ============================================================================
// Container Signature Detection
// ============================================================================

pub const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

pub fn detect_container_format(data: &[u8]) -> Option<Guid> {
    if data.len() >= 8 && data[..8] == PNG_SIGNATURE {
        return Some(GUID_ContainerFormatPng);
    }
    if data.len() >= 2 && data[0] == b'B' && data[1] == b'M' {
        return Some(GUID_ContainerFormatBmp);
    }
    if data.len() >= 4 && &data[..4] == b"DDS " {
        return Some(GUID_ContainerFormatDds);
    }
    if data.len() >= 3 && data[0] == 0xFF && data[1] == 0xD8 && data[2] == 0xFF {
        return Some(GUID_ContainerFormatJpeg);
    }
    if data.len() >= 6 && (&data[..6] == b"GIF87a" || &data[..6] == b"GIF89a") {
        return Some(GUID_ContainerFormatGif);
    }
    if data.len() >= 4
        && ((data[0] == b'I' && data[1] == b'I' && data[2] == 42 && data[3] == 0)
            || (data[0] == b'M' && data[1] == b'M' && data[2] == 0 && data[3] == 42))
    {
        return Some(GUID_ContainerFormatTiff);
    }
    if data.len() >= 6
        && data[0] == 0
        && data[1] == 0
        && (data[2] == 1 || data[2] == 2)
        && data[3] == 0
        && (data[4] != 0 || data[5] != 0)
    {
        return Some(GUID_ContainerFormatIco);
    }
    None
}

pub fn decode_by_container(container: &Guid, data: &[u8]) -> Result<DecodedImage, HRESULT> {
    if *container == GUID_ContainerFormatBmp {
        decode_bmp(data)
    } else if *container == GUID_ContainerFormatPng {
        decode_png(data)
    } else if *container == GUID_ContainerFormatIco {
        decode_ico(data)
    } else if *container == GUID_ContainerFormatDds {
        decode_dds(data)
    } else if *container == GUID_ContainerFormatJpeg
        || *container == GUID_ContainerFormatGif
        || *container == GUID_ContainerFormatTiff
    {
        decode_via_platform_imageio(container, data)
    } else {
        Err(WINCODEC_ERR_COMPONENTNOTFOUND)
    }
}

pub fn decode_auto(data: &[u8]) -> Result<DecodedImage, HRESULT> {
    let container = detect_container_format(data).ok_or(WINCODEC_ERR_COMPONENTNOTFOUND)?;
    decode_by_container(&container, data)
}

#[inline]
fn rd_u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn rd_u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
fn rd_i32_le(b: &[u8], off: usize) -> Option<i32> {
    rd_u32_le(b, off).map(|v| v as i32)
}

#[inline]
fn rd_u32_be(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

// ============================================================================
// Pure-Rust BMP Decoder & Encoder
// ============================================================================

const BI_RGB: u32 = 0;
const BI_RLE8: u32 = 1;
const BI_RLE4: u32 = 2;
const BI_BITFIELDS: u32 = 3;

pub fn decode_bmp(data: &[u8]) -> Result<DecodedImage, HRESULT> {
    if data.len() < 14 || data[0] != b'B' || data[1] != b'M' {
        return Err(WINCODEC_ERR_BADHEADER);
    }
    let pixel_offset = rd_u32_le(data, 10).ok_or(WINCODEC_ERR_BADHEADER)? as usize;
    let dib = &data[14..];
    let rel_pixel_offset = if pixel_offset >= 14 && pixel_offset <= data.len() {
        Some(pixel_offset - 14)
    } else {
        None
    };
    let (frame, _) = decode_dib_internal(dib, rel_pixel_offset, false)?;
    Ok(DecodedImage {
        container_format: GUID_ContainerFormatBmp,
        decoder_clsid: CLSID_WICBmpDecoder,
        frames: vec![frame],
        dds_params: None,
    })
}

struct DibMaskInfo {
    and_mask_offset: usize,
    top_down: bool,
}

fn mask_shift_and_bits(mask: u32) -> (u32, u32) {
    if mask == 0 {
        return (0, 0);
    }
    let shift = mask.trailing_zeros();
    let shifted = mask >> shift;
    let bits = shifted.count_ones();
    (shift, bits)
}

fn extract_channel_u8(px: u32, mask: u32, shift: u32, bits: u32) -> u8 {
    if mask == 0 || bits == 0 {
        return 0;
    }
    let v = (px & mask) >> shift;
    let max_v = (1u64 << bits) - 1;
    ((v as u64 * 255 + max_v / 2) / max_v).min(255) as u8
}

fn decode_dib_internal(
    dib: &[u8],
    explicit_pixel_offset: Option<usize>,
    ico_mode: bool,
) -> Result<(DecodedFrame, DibMaskInfo), HRESULT> {
    let header_size = rd_u32_le(dib, 0).ok_or(WINCODEC_ERR_BADHEADER)? as usize;
    if header_size < 12 || header_size > dib.len() {
        return Err(WINCODEC_ERR_BADHEADER);
    }

    let (width, raw_height, bpp, compression, x_ppm, y_ppm, clr_used, is_core) =
        if header_size == 12 {
            let w = rd_u16_le(dib, 4).ok_or(WINCODEC_ERR_BADHEADER)? as u32;
            let h = rd_u16_le(dib, 6).ok_or(WINCODEC_ERR_BADHEADER)? as i32;
            let bpp = rd_u16_le(dib, 10).ok_or(WINCODEC_ERR_BADHEADER)? as u32;
            (w, h, bpp, BI_RGB, 0i32, 0i32, 0u32, true)
        } else {
            if header_size < 40 {
                return Err(WINCODEC_ERR_BADHEADER);
            }
            let w = rd_i32_le(dib, 4).ok_or(WINCODEC_ERR_BADHEADER)?;
            let h = rd_i32_le(dib, 8).ok_or(WINCODEC_ERR_BADHEADER)?;
            if w <= 0 {
                return Err(WINCODEC_ERR_BADHEADER);
            }
            let bpp = rd_u16_le(dib, 14).ok_or(WINCODEC_ERR_BADHEADER)? as u32;
            let comp = rd_u32_le(dib, 16).ok_or(WINCODEC_ERR_BADHEADER)?;
            let x_ppm = rd_i32_le(dib, 24).unwrap_or(0);
            let y_ppm = rd_i32_le(dib, 28).unwrap_or(0);
            let clr_used = rd_u32_le(dib, 32).unwrap_or(0);
            (w as u32, h, bpp, comp, x_ppm, y_ppm, clr_used, false)
        };

    let top_down = raw_height < 0;
    let abs_height = raw_height.unsigned_abs();
    let height = if ico_mode { abs_height / 2 } else { abs_height };
    if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(WINCODEC_ERR_BADHEADER);
    }

    // Parse bitfield masks (V2/V3/V4/V5 or trailing 3 DWORDs for BI_BITFIELDS with 40B header).
    let mut r_mask = 0u32;
    let mut g_mask = 0u32;
    let mut b_mask = 0u32;
    let mut a_mask = 0u32;
    let mut palette_offset = header_size;

    if compression == BI_BITFIELDS {
        if header_size >= 52 {
            r_mask = rd_u32_le(dib, 40).unwrap_or(0);
            g_mask = rd_u32_le(dib, 44).unwrap_or(0);
            b_mask = rd_u32_le(dib, 48).unwrap_or(0);
            if header_size >= 56 {
                a_mask = rd_u32_le(dib, 52).unwrap_or(0);
            }
        } else {
            r_mask = rd_u32_le(dib, header_size).ok_or(WINCODEC_ERR_BADHEADER)?;
            g_mask = rd_u32_le(dib, header_size + 4).ok_or(WINCODEC_ERR_BADHEADER)?;
            b_mask = rd_u32_le(dib, header_size + 8).ok_or(WINCODEC_ERR_BADHEADER)?;
            palette_offset = header_size + 12;
        }
    } else if header_size >= 108 {
        r_mask = rd_u32_le(dib, 40).unwrap_or(0);
        g_mask = rd_u32_le(dib, 44).unwrap_or(0);
        b_mask = rd_u32_le(dib, 48).unwrap_or(0);
        a_mask = rd_u32_le(dib, 52).unwrap_or(0);
    }

    // Parse palette for indexed formats (<= 8 bpp).
    let entry_size = if is_core { 3usize } else { 4usize };
    let max_colors = if bpp <= 8 { 1usize << bpp } else { 0 };
    let num_colors = if bpp <= 8 {
        if clr_used == 0 || clr_used as usize > max_colors {
            max_colors
        } else {
            clr_used as usize
        }
    } else {
        clr_used as usize
    };

    let mut palette = Vec::new();
    if bpp <= 8 {
        palette.reserve(num_colors);
        for i in 0..num_colors {
            let off = palette_offset + i * entry_size;
            if off + entry_size <= dib.len() {
                let b = dib[off] as u32;
                let g = dib[off + 1] as u32;
                let r = dib[off + 2] as u32;
                palette.push(0xFF00_0000 | (r << 16) | (g << 8) | b);
            } else {
                palette.push(0xFF00_0000);
            }
        }
    }

    let computed_pixel_offset = palette_offset.saturating_add(num_colors * entry_size);
    let pixel_offset = explicit_pixel_offset.unwrap_or(computed_pixel_offset);
    if pixel_offset > dib.len() {
        return Err(WINCODEC_ERR_BADSTREAMDATA);
    }

    let dpi_x = if x_ppm > 0 { x_ppm as f64 * 0.0254 } else { 96.0 };
    let dpi_y = if y_ppm > 0 { y_ppm as f64 * 0.0254 } else { 96.0 };

    let src_stride = aligned_stride(width, bpp).ok_or(WINCODEC_ERR_BADHEADER)? as usize;
    let raw_image_bytes = src_stride.checked_mul(height as usize).ok_or(WINCODEC_ERR_BADHEADER)?;
    if raw_image_bytes > MAX_IMAGE_BYTES {
        return Err(WINCODEC_ERR_IMAGESIZEOUTOFRANGE);
    }

    // Decode RLE8 / RLE4 if compressed.
    if compression == BI_RLE8 || compression == BI_RLE4 {
        let (out_fmt, out_bpp) = if compression == BI_RLE8 {
            (GUID_WICPixelFormat8bppIndexed, 8u32)
        } else {
            (GUID_WICPixelFormat4bppIndexed, 4u32)
        };
        let dst_stride = aligned_stride(width, out_bpp).ok_or(WINCODEC_ERR_BADHEADER)? as usize;
        let mut pixels = vec![0u8; dst_stride * height as usize];
        let rle = &dib[pixel_offset..];
        let mut idx = 0usize;
        let mut x = 0usize;
        let mut y = 0usize; // RLE starts at bottom row (y = 0 -> bottom)
        let w = width as usize;
        let h = height as usize;
        while idx + 1 < rle.len() && y < h {
            let count = rle[idx];
            let val = rle[idx + 1];
            idx += 2;
            if count > 0 {
                let dst_row = if top_down { y } else { h - 1 - y };
                if compression == BI_RLE8 {
                    for _ in 0..count {
                        if x < w {
                            pixels[dst_row * dst_stride + x] = val;
                            x += 1;
                        }
                    }
                } else {
                    let hi = (val >> 4) & 0x0F;
                    let lo = val & 0x0F;
                    for i in 0..(count as usize) {
                        if x < w {
                            let nib = if (i & 1) == 0 { hi } else { lo };
                            let byte_off = dst_row * dst_stride + (x / 2);
                            if (x & 1) == 0 {
                                pixels[byte_off] = (pixels[byte_off] & 0x0F) | (nib << 4);
                            } else {
                                pixels[byte_off] = (pixels[byte_off] & 0xF0) | nib;
                            }
                            x += 1;
                        }
                    }
                }
            } else {
                match val {
                    0 => {
                        x = 0;
                        y += 1;
                    }
                    1 => break,
                    2 => {
                        if idx + 1 >= rle.len() {
                            break;
                        }
                        x += rle[idx] as usize;
                        y += rle[idx + 1] as usize;
                        idx += 2;
                    }
                    n => {
                        let n = n as usize;
                        let dst_row = if top_down { y } else { h - 1 - y };
                        if compression == BI_RLE8 {
                            for _ in 0..n {
                                if idx >= rle.len() {
                                    break;
                                }
                                if x < w {
                                    pixels[dst_row * dst_stride + x] = rle[idx];
                                    x += 1;
                                }
                                idx += 1;
                            }
                            if (n & 1) != 0 && idx < rle.len() {
                                idx += 1;
                            }
                        } else {
                            let bytes = n.div_ceil(2);
                            for i in 0..n {
                                let b = rle.get(idx + i / 2).copied().unwrap_or(0);
                                let nib = if (i & 1) == 0 { (b >> 4) & 0x0F } else { b & 0x0F };
                                if x < w {
                                    let byte_off = dst_row * dst_stride + (x / 2);
                                    if (x & 1) == 0 {
                                        pixels[byte_off] = (pixels[byte_off] & 0x0F) | (nib << 4);
                                    } else {
                                        pixels[byte_off] = (pixels[byte_off] & 0xF0) | nib;
                                    }
                                    x += 1;
                                }
                            }
                            idx = idx.saturating_add((bytes + 1) & !1);
                        }
                    }
                }
            }
        }
        return Ok((
            DecodedFrame {
                width,
                height,
                pixel_format: out_fmt,
                bpp: out_bpp,
                stride: dst_stride as u32,
                dpi_x,
                dpi_y,
                pixels,
                palette,
                icc_profile: None,
                dds_meta: None,
            },
            DibMaskInfo {
                and_mask_offset: pixel_offset.saturating_add(idx),
                top_down,
            },
        ));
    }

    if compression != BI_RGB && compression != BI_BITFIELDS {
        return Err(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT);
    }

    let pixel_src = &dib[pixel_offset..];
    let and_mask_offset = pixel_offset.saturating_add(raw_image_bytes);

    // Determine output pixel format & whether custom bitfield unpacking is needed.
    let (out_fmt, out_bpp, custom_bitfields) = match bpp {
        1 => (GUID_WICPixelFormat1bppIndexed, 1u32, false),
        4 => (GUID_WICPixelFormat4bppIndexed, 4u32, false),
        8 => (GUID_WICPixelFormat8bppIndexed, 8u32, false),
        16 => {
            if compression == BI_RGB {
                (GUID_WICPixelFormat16bppBGR555, 16u32, false)
            } else if r_mask == 0xF800 && g_mask == 0x07E0 && b_mask == 0x001F && a_mask == 0 {
                (GUID_WICPixelFormat16bppBGR565, 16u32, false)
            } else if r_mask == 0x7C00 && g_mask == 0x03E0 && b_mask == 0x001F && a_mask == 0 {
                (GUID_WICPixelFormat16bppBGR555, 16u32, false)
            } else if r_mask == 0x7C00 && g_mask == 0x03E0 && b_mask == 0x001F && a_mask == 0x8000 {
                (GUID_WICPixelFormat16bppBGRA5551, 16u32, false)
            } else {
                (GUID_WICPixelFormat32bppBGRA, 32u32, true)
            }
        }
        24 => (GUID_WICPixelFormat24bppBGR, 24u32, false),
        32 => {
            if compression == BI_RGB {
                if ico_mode {
                    (GUID_WICPixelFormat32bppBGRA, 32u32, false)
                } else if a_mask == 0xFF00_0000
                    && r_mask == 0x00FF_0000
                    && g_mask == 0x0000_FF00
                    && b_mask == 0x0000_00FF
                {
                    (GUID_WICPixelFormat32bppBGRA, 32u32, false)
                } else {
                    (GUID_WICPixelFormat32bppBGR, 32u32, false)
                }
            } else if r_mask == 0x00FF_0000
                && g_mask == 0x0000_FF00
                && b_mask == 0x0000_00FF
                && a_mask == 0xFF00_0000
            {
                (GUID_WICPixelFormat32bppBGRA, 32u32, false)
            } else if r_mask == 0x00FF_0000
                && g_mask == 0x0000_FF00
                && b_mask == 0x0000_00FF
                && a_mask == 0
            {
                (GUID_WICPixelFormat32bppBGR, 32u32, false)
            } else {
                (GUID_WICPixelFormat32bppBGRA, 32u32, true)
            }
        }
        _ => return Err(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT),
    };

    let dst_stride = aligned_stride(width, out_bpp).ok_or(WINCODEC_ERR_BADHEADER)? as usize;
    let dst_total = dst_stride.checked_mul(height as usize).ok_or(WINCODEC_ERR_BADHEADER)?;
    if dst_total > MAX_IMAGE_BYTES {
        return Err(WINCODEC_ERR_IMAGESIZEOUTOFRANGE);
    }
    let mut pixels = vec![0u8; dst_total];

    if !custom_bitfields {
        let copy_row_len = packed_row_bytes(width, out_bpp).unwrap_or(0) as usize;
        for y in 0..(height as usize) {
            let src_y = if top_down { y } else { height as usize - 1 - y };
            let src_off = src_y * src_stride;
            if src_off >= pixel_src.len() {
                continue;
            }
            let avail = (pixel_src.len() - src_off).min(copy_row_len);
            let dst_off = y * dst_stride;
            pixels[dst_off..dst_off + avail].copy_from_slice(&pixel_src[src_off..src_off + avail]);
        }
    } else {
        let (rs, rb) = mask_shift_and_bits(r_mask);
        let (gs, gb) = mask_shift_and_bits(g_mask);
        let (bs, bb) = mask_shift_and_bits(b_mask);
        let (as_, ab) = mask_shift_and_bits(a_mask);
        let bytes_per_src = (bpp / 8) as usize;
        for y in 0..(height as usize) {
            let src_y = if top_down { y } else { height as usize - 1 - y };
            let src_off = src_y * src_stride;
            let dst_off = y * dst_stride;
            for x in 0..(width as usize) {
                let p_off = src_off + x * bytes_per_src;
                let raw = if bytes_per_src == 2 {
                    rd_u16_le(pixel_src, p_off).unwrap_or(0) as u32
                } else {
                    rd_u32_le(pixel_src, p_off).unwrap_or(0)
                };
                let o = dst_off + x * 4;
                pixels[o] = extract_channel_u8(raw, b_mask, bs, bb);
                pixels[o + 1] = extract_channel_u8(raw, g_mask, gs, gb);
                pixels[o + 2] = extract_channel_u8(raw, r_mask, rs, rb);
                pixels[o + 3] = if a_mask != 0 {
                    extract_channel_u8(raw, a_mask, as_, ab)
                } else {
                    0xFF
                };
            }
        }
    }

    Ok((
        DecodedFrame {
            width,
            height,
            pixel_format: out_fmt,
            bpp: out_bpp,
            stride: dst_stride as u32,
            dpi_x,
            dpi_y,
            pixels,
            palette,
            icc_profile: None,
            dds_meta: None,
        },
        DibMaskInfo {
            and_mask_offset,
            top_down,
        },
    ))
}

pub fn encode_bmp(
    width: u32,
    height: u32,
    pixel_format: &Guid,
    stride: u32,
    pixels: &[u8],
    palette: &[u32],
    dpi_x: f64,
    dpi_y: f64,
) -> Result<Vec<u8>, HRESULT> {
    if width == 0 || height == 0 {
        return Err(E_INVALIDARG);
    }
    let (bpp, use_v4_alpha, has_palette) = if *pixel_format == GUID_WICPixelFormat24bppBGR {
        (24u16, false, false)
    } else if *pixel_format == GUID_WICPixelFormat32bppBGR {
        (32u16, false, false)
    } else if *pixel_format == GUID_WICPixelFormat32bppBGRA {
        (32u16, true, false)
    } else if *pixel_format == GUID_WICPixelFormat16bppBGR555 {
        (16u16, false, false)
    } else if *pixel_format == GUID_WICPixelFormat8bppIndexed {
        (8u16, false, true)
    } else if *pixel_format == GUID_WICPixelFormat4bppIndexed {
        (4u16, false, true)
    } else if *pixel_format == GUID_WICPixelFormat1bppIndexed
        || *pixel_format == GUID_WICPixelFormatBlackWhite
    {
        (1u16, false, true)
    } else {
        return Err(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT);
    };

    let dst_stride = aligned_stride(width, bpp as u32).ok_or(E_INVALIDARG)? as usize;
    let row_bytes = packed_row_bytes(width, bpp as u32).ok_or(E_INVALIDARG)? as usize;
    let img_bytes = dst_stride.checked_mul(height as usize).ok_or(E_INVALIDARG)?;
    let info_size: u32 = if use_v4_alpha { 108 } else { 40 };
    let pal_entries = if has_palette {
        let max_c = 1usize << bpp;
        if palette.is_empty() {
            max_c
        } else {
            palette.len().min(max_c)
        }
    } else {
        0
    };
    let pal_bytes = pal_entries * 4;
    let off_bits = 14u32 + info_size + pal_bytes as u32;
    let file_size = off_bits.checked_add(img_bytes as u32).ok_or(E_INVALIDARG)?;

    let mut out = Vec::with_capacity(file_size as usize);
    // BITMAPFILEHEADER (14 bytes)
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&off_bits.to_le_bytes());

    // BITMAPINFOHEADER / BITMAPV4HEADER
    out.extend_from_slice(&info_size.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes()); // bottom-up
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&bpp.to_le_bytes());
    let comp = if use_v4_alpha { BI_BITFIELDS } else { BI_RGB };
    out.extend_from_slice(&comp.to_le_bytes());
    out.extend_from_slice(&(img_bytes as u32).to_le_bytes());
    let x_ppm = if dpi_x > 0.0 { (dpi_x / 0.0254).round() as i32 } else { 3780 };
    let y_ppm = if dpi_y > 0.0 { (dpi_y / 0.0254).round() as i32 } else { 3780 };
    out.extend_from_slice(&x_ppm.to_le_bytes());
    out.extend_from_slice(&y_ppm.to_le_bytes());
    out.extend_from_slice(&(pal_entries as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    if use_v4_alpha {
        out.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // R
        out.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // G
        out.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // B
        out.extend_from_slice(&0xFF00_0000u32.to_le_bytes()); // A
        out.extend_from_slice(&0x7352_4742u32.to_le_bytes()); // LCS_sRGB ("BGRs")
        out.resize(14 + info_size as usize, 0);
    }

    // Palette
    for i in 0..pal_entries {
        let c = palette.get(i).copied().unwrap_or_else(|| {
            let v = if pal_entries > 1 {
                ((i * 255) / (pal_entries - 1)) as u32
            } else {
                0
            };
            0xFF00_0000 | (v << 16) | (v << 8) | v
        });
        out.push((c & 0xFF) as u8); // B
        out.push(((c >> 8) & 0xFF) as u8); // G
        out.push(((c >> 16) & 0xFF) as u8); // R
        out.push(0);
    }

    // Bottom-up scanlines
    let src_stride = stride as usize;
    for dst_row in 0..(height as usize) {
        let src_row = height as usize - 1 - dst_row;
        let src_off = src_row * src_stride;
        if src_off + row_bytes > pixels.len() {
            return Err(E_INVALIDARG);
        }
        out.extend_from_slice(&pixels[src_off..src_off + row_bytes]);
        for _ in row_bytes..dst_stride {
            out.push(0);
        }
    }

    Ok(out)
}

// ============================================================================
// Pure-Rust PNG Decoder & Encoder (backed by system libz via zlib1)
// ============================================================================

fn zlib_inflate(input: &[u8], max_out: usize) -> Result<Vec<u8>, HRESULT> {
    use crate::misc::zlib1::{
        host_inflate, host_inflateEnd, host_inflateInit2_, host_zlibVersion, MacZStream,
        Z_NO_FLUSH, Z_OK, Z_STREAM_END,
    };
    if input.is_empty() {
        return Err(WINCODEC_ERR_BADSTREAMDATA);
    }
    let mut strm = MacZStream {
        next_in: std::ptr::null(),
        avail_in: 0,
        _pad0: 0,
        total_in: 0,
        next_out: std::ptr::null_mut(),
        avail_out: 0,
        _pad1: 0,
        total_out: 0,
        msg: std::ptr::null(),
        state: std::ptr::null_mut(),
        zalloc: 0,
        zfree: 0,
        opaque: 0,
        data_type: 0,
        _pad2: 0,
        adler: 0,
        reserved: 0,
    };
    let rc = unsafe {
        host_inflateInit2_(
            &mut strm,
            15,
            host_zlibVersion(),
            std::mem::size_of::<MacZStream>() as i32,
        )
    };
    if rc != Z_OK {
        return Err(WINCODEC_ERR_BADSTREAMDATA);
    }

    let mut out = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut in_offset = 0usize;
    let res = loop {
        if strm.avail_in == 0 && in_offset < input.len() {
            let rem = input.len() - in_offset;
            let take = rem.min(u32::MAX as usize);
            strm.next_in = unsafe { input.as_ptr().add(in_offset) };
            strm.avail_in = take as u32;
            in_offset += take;
        }
        strm.next_out = chunk.as_mut_ptr();
        strm.avail_out = chunk.len() as u32;
        let ret = unsafe { host_inflate(&mut strm, Z_NO_FLUSH) };
        let produced = chunk.len() - strm.avail_out as usize;
        if produced > 0 {
            if out.len().saturating_add(produced) > max_out {
                break Err(WINCODEC_ERR_IMAGESIZEOUTOFRANGE);
            }
            out.extend_from_slice(&chunk[..produced]);
        }
        if ret == Z_STREAM_END {
            break Ok(());
        }
        if ret != Z_OK {
            break Err(WINCODEC_ERR_BADSTREAMDATA);
        }
        if produced == 0 && strm.avail_in == 0 && in_offset >= input.len() {
            break Err(WINCODEC_ERR_BADSTREAMDATA);
        }
    };
    unsafe { host_inflateEnd(&mut strm) };
    res?;
    Ok(out)
}

pub fn zlib_deflate(input: &[u8]) -> Result<Vec<u8>, HRESULT> {
    use crate::misc::zlib1::{
        host_deflate, host_deflateEnd, host_deflateInit2_, host_zlibVersion, MacZStream,
        Z_DEFAULT_STRATEGY, Z_DEFLATED, Z_FINISH, Z_NO_FLUSH, Z_OK, Z_STREAM_END,
    };
    let mut strm = MacZStream {
        next_in: std::ptr::null(),
        avail_in: 0,
        _pad0: 0,
        total_in: 0,
        next_out: std::ptr::null_mut(),
        avail_out: 0,
        _pad1: 0,
        total_out: 0,
        msg: std::ptr::null(),
        state: std::ptr::null_mut(),
        zalloc: 0,
        zfree: 0,
        opaque: 0,
        data_type: 0,
        _pad2: 0,
        adler: 0,
        reserved: 0,
    };
    let rc = unsafe {
        host_deflateInit2_(
            &mut strm,
            6,
            Z_DEFLATED,
            15,
            8,
            Z_DEFAULT_STRATEGY,
            host_zlibVersion(),
            std::mem::size_of::<MacZStream>() as i32,
        )
    };
    if rc != Z_OK {
        return Err(E_FAIL);
    }

    let mut out = Vec::with_capacity(input.len() / 2 + 64);
    let mut chunk = vec![0u8; 32 * 1024];
    let mut in_offset = 0usize;
    let res = loop {
        if strm.avail_in == 0 && in_offset < input.len() {
            let rem = input.len() - in_offset;
            let take = rem.min(u32::MAX as usize);
            strm.next_in = unsafe { input.as_ptr().add(in_offset) };
            strm.avail_in = take as u32;
            in_offset += take;
        }
        let flush = if in_offset < input.len() { Z_NO_FLUSH } else { Z_FINISH };
        strm.next_out = chunk.as_mut_ptr();
        strm.avail_out = chunk.len() as u32;
        let ret = unsafe { host_deflate(&mut strm, flush) };
        let produced = chunk.len() - strm.avail_out as usize;
        if produced > 0 {
            out.extend_from_slice(&chunk[..produced]);
        }
        if ret == Z_STREAM_END {
            break Ok(());
        }
        if ret != Z_OK {
            break Err(E_FAIL);
        }
    };
    unsafe { host_deflateEnd(&mut strm) };
    res?;
    Ok(out)
}

fn png_crc32(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in chunk_type.iter().chain(data.iter()) {
        crc ^= b as u32;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

#[inline]
fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let ai = a as i32;
    let bi = b as i32;
    let ci = c as i32;
    let p = ai + bi - ci;
    let pa = (p - ai).abs();
    let pb = (p - bi).abs();
    let pc = (p - ci).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn unfilter_png_pass(
    raw: &[u8],
    pos: &mut usize,
    pass_w: usize,
    pass_h: usize,
    bits_per_pixel: usize,
) -> Result<Vec<u8>, HRESULT> {
    let row_bytes = pass_w
        .checked_mul(bits_per_pixel)
        .ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?
        .div_ceil(8);
    let filter_bpp = bits_per_pixel.div_ceil(8).max(1);
    let expected_in = row_bytes
        .checked_add(1)
        .and_then(|v| v.checked_mul(pass_h))
        .ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
    if raw.len().saturating_sub(*pos) < expected_in {
        return Err(WINCODEC_ERR_BADSTREAMDATA);
    }
    let out_len = checked_image_buf_len(row_bytes, pass_h)?;
    let mut out = vec![0u8; out_len];
    for y in 0..pass_h {
        let filter = raw[*pos];
        *pos += 1;
        let src = &raw[*pos..*pos + row_bytes];
        *pos += row_bytes;
        let row_start = y * row_bytes;
        for i in 0..row_bytes {
            let x = src[i];
            let a = if i >= filter_bpp {
                out[row_start + i - filter_bpp]
            } else {
                0
            };
            let b = if y > 0 {
                out[(y - 1) * row_bytes + i]
            } else {
                0
            };
            let c = if y > 0 && i >= filter_bpp {
                out[(y - 1) * row_bytes + i - filter_bpp]
            } else {
                0
            };
            out[row_start + i] = match filter {
                0 => x,
                1 => x.wrapping_add(a),
                2 => x.wrapping_add(b),
                3 => x.wrapping_add(((a as u16 + b as u16) >> 1) as u8),
                4 => x.wrapping_add(paeth_predictor(a, b, c)),
                _ => return Err(WINCODEC_ERR_BADSTREAMDATA),
            };
        }
    }
    Ok(out)
}

pub fn decode_png(data: &[u8]) -> Result<DecodedImage, HRESULT> {
    if data.len() < 33 || data[..8] != PNG_SIGNATURE {
        return Err(WINCODEC_ERR_BADHEADER);
    }

    let mut pos = 8usize;
    let mut saw_ihdr = false;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut bit_depth = 0u8;
    let mut color_type = 0u8;
    let mut interlace = 0u8;
    let mut plte: Vec<[u8; 3]> = Vec::new();
    let mut trns: Option<Vec<u8>> = None;
    let mut idat = Vec::new();
    let mut dpi_x = 96.0f64;
    let mut dpi_y = 96.0f64;
    let mut icc_profile: Option<Vec<u8>> = None;

    while pos + 12 <= data.len() {
        let len = rd_u32_be(data, pos).ok_or(WINCODEC_ERR_BADHEADER)? as usize;
        let ctype = &data[pos + 4..pos + 8];
        let payload_start = pos + 8;
        let payload_end = payload_start.checked_add(len).ok_or(WINCODEC_ERR_BADSTREAMDATA)?;
        if payload_end + 4 > data.len() {
            return Err(WINCODEC_ERR_BADSTREAMDATA);
        }
        let payload = &data[payload_start..payload_end];
        pos = payload_end + 4;

        match ctype {
            b"IHDR" => {
                if len < 13 {
                    return Err(WINCODEC_ERR_BADHEADER);
                }
                width = rd_u32_be(payload, 0).unwrap_or(0);
                height = rd_u32_be(payload, 4).unwrap_or(0);
                bit_depth = payload[8];
                color_type = payload[9];
                let compression = payload[10];
                let filter = payload[11];
                interlace = payload[12];
                if width == 0
                    || height == 0
                    || width > MAX_IMAGE_DIM
                    || height > MAX_IMAGE_DIM
                    || compression != 0
                    || filter != 0
                    || interlace > 1
                {
                    return Err(WINCODEC_ERR_BADHEADER);
                }
                saw_ihdr = true;
            }
            b"PLTE" => {
                if len % 3 != 0 || len > 256 * 3 {
                    return Err(WINCODEC_ERR_BADHEADER);
                }
                plte.clear();
                for chunk in payload.chunks_exact(3) {
                    plte.push([chunk[0], chunk[1], chunk[2]]);
                }
            }
            b"tRNS" => {
                trns = Some(payload.to_vec());
            }
            b"pHYs" => {
                if len >= 9 && payload[8] == 1 {
                    let px = rd_u32_be(payload, 0).unwrap_or(0);
                    let py = rd_u32_be(payload, 4).unwrap_or(0);
                    if px > 0 && py > 0 {
                        dpi_x = px as f64 * 0.0254;
                        dpi_y = py as f64 * 0.0254;
                    }
                }
            }
            b"iCCP" => {
                if let Some(nul) = payload.iter().position(|&b| b == 0) {
                    if nul + 2 <= payload.len() && payload[nul + 1] == 0 {
                        if let Ok(prof) = zlib_inflate(&payload[nul + 2..], 16 * 1024 * 1024) {
                            icc_profile = Some(prof);
                        }
                    }
                }
            }
            b"IDAT" => {
                if idat
                    .len()
                    .checked_add(payload.len())
                    .is_none_or(|n| n > MAX_STREAM_BYTES)
                {
                    return Err(WINCODEC_ERR_IMAGESIZEOUTOFRANGE);
                }
                idat.extend_from_slice(payload);
            }
            b"IEND" => break,
            _ => {}
        }
    }

    if !saw_ihdr || idat.is_empty() {
        return Err(WINCODEC_ERR_BADHEADER);
    }

    // Validate (color_type, bit_depth) per PNG spec.
    let channels: usize = match (color_type, bit_depth) {
        (0, 1 | 2 | 4 | 8 | 16) => 1,
        (2, 8 | 16) => 3,
        (3, 1 | 2 | 4 | 8) => 1,
        (4, 8 | 16) => 2,
        (6, 8 | 16) => 4,
        _ => return Err(WINCODEC_ERR_BADHEADER),
    };
    let w = width as usize;
    let h = height as usize;
    let raw_bpp = channels * (bit_depth as usize);
    let raw_row_bytes = w
        .checked_mul(raw_bpp)
        .ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?
        .div_ceil(8);
    let raw_row_bytes_u32 =
        u32::try_from(raw_row_bytes).map_err(|_| WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
    let raw_total_bytes = checked_image_buf_len(raw_row_bytes, h)?;

    // Also pre-validate final output pixel buffer size for expanding color types before inflating.
    let expanded_bpp_bytes: Option<usize> = match (color_type, bit_depth) {
        (0, 16) if trns.as_ref().is_some_and(|t| t.len() >= 2) => Some(8),
        (2, 8) if trns.as_ref().is_some_and(|t| t.len() >= 6) => Some(4),
        (2, 16) if trns.as_ref().is_some_and(|t| t.len() >= 6) => Some(8),
        (4, 8) => Some(4),
        (4, 16) => Some(8),
        _ => None,
    };
    if let Some(exp_b) = expanded_bpp_bytes {
        let exp_stride = w.checked_mul(exp_b).ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
        let _ = u32::try_from(exp_stride).map_err(|_| WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
        let _ = checked_image_buf_len(exp_stride, h)?;
    }

    const ADAM7: [(usize, usize, usize, usize); 7] = [
        (0, 0, 8, 8),
        (4, 0, 8, 8),
        (0, 4, 4, 8),
        (2, 0, 4, 4),
        (0, 2, 2, 4),
        (1, 0, 2, 2),
        (0, 1, 1, 2),
    ];
    let expected_inflated: usize = if interlace == 0 {
        raw_row_bytes
            .checked_add(1)
            .and_then(|v| v.checked_mul(h))
            .ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?
    } else {
        let mut sum = 0usize;
        for &(x0, y0, dx, dy) in &ADAM7 {
            if x0 >= w || y0 >= h {
                continue;
            }
            let pw = (w - x0).div_ceil(dx);
            let ph = (h - y0).div_ceil(dy);
            let prb = pw
                .checked_mul(raw_bpp)
                .ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?
                .div_ceil(8);
            let pass_in = prb
                .checked_add(1)
                .and_then(|v| v.checked_mul(ph))
                .ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
            sum = sum.checked_add(pass_in).ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
        }
        sum
    };
    if expected_inflated > MAX_IMAGE_BYTES {
        return Err(WINCODEC_ERR_IMAGESIZEOUTOFRANGE);
    }
    let max_inflated = expected_inflated
        .saturating_add(64 * 1024)
        .min(MAX_IMAGE_BYTES);
    let inflated = zlib_inflate(&idat, max_inflated)?;
    if inflated.len() < expected_inflated {
        return Err(WINCODEC_ERR_BADSTREAMDATA);
    }

    // Reconstruct raw unfiltered image buffer (handling Adam7 if interlaced).
    let raw_pixels = if interlace == 0 {
        let mut cur = 0usize;
        unfilter_png_pass(&inflated, &mut cur, w, h, raw_bpp)?
    } else {
        let mut full = vec![0u8; raw_total_bytes];
        let mut cur = 0usize;
        for &(x0, y0, dx, dy) in &ADAM7 {
            if x0 >= w || y0 >= h {
                continue;
            }
            let pw = (w - x0).div_ceil(dx);
            let ph = (h - y0).div_ceil(dy);
            let pass_buf = unfilter_png_pass(&inflated, &mut cur, pw, ph, raw_bpp)?;
            let pass_row_bytes = (pw * raw_bpp).div_ceil(8);
            if raw_bpp >= 8 {
                let bpp_bytes = raw_bpp / 8;
                for py in 0..ph {
                    let dy_idx = y0 + py * dy;
                    for px in 0..pw {
                        let dx_idx = x0 + px * dx;
                        let s = py * pass_row_bytes + px * bpp_bytes;
                        let d = dy_idx * raw_row_bytes + dx_idx * bpp_bytes;
                        full[d..d + bpp_bytes].copy_from_slice(&pass_buf[s..s + bpp_bytes]);
                    }
                }
            } else {
                let mask = (1u8 << raw_bpp) - 1;
                let ppb = 8 / raw_bpp;
                for py in 0..ph {
                    let dy_idx = y0 + py * dy;
                    for px in 0..pw {
                        let dx_idx = x0 + px * dx;
                        let sb = pass_buf[py * pass_row_bytes + px / ppb];
                        let sshift = 8 - raw_bpp * ((px % ppb) + 1);
                        let val = (sb >> sshift) & mask;
                        let d_off = dy_idx * raw_row_bytes + dx_idx / ppb;
                        let dshift = 8 - raw_bpp * ((dx_idx % ppb) + 1);
                        full[d_off] = (full[d_off] & !(mask << dshift)) | (val << dshift);
                    }
                }
            }
        }
        full
    };

    let mut palette = Vec::new();

    // Map PNG color_type + bit_depth + tRNS to exact Windows/Wine WIC pixel format.
    let (pixel_format, out_bpp, out_stride, pixels) = match (color_type, bit_depth) {
        (3, 1 | 2 | 4 | 8) => {
            if plte.is_empty() {
                return Err(WINCODEC_ERR_BADHEADER);
            }
            let alpha_tbl = trns.as_deref().unwrap_or(&[]);
            for (i, rgb) in plte.iter().enumerate() {
                let a = alpha_tbl.get(i).copied().unwrap_or(0xFF) as u32;
                palette.push((a << 24) | ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[2] as u32));
            }
            let fmt = match bit_depth {
                1 => GUID_WICPixelFormat1bppIndexed,
                2 => GUID_WICPixelFormat2bppIndexed,
                4 => GUID_WICPixelFormat4bppIndexed,
                _ => GUID_WICPixelFormat8bppIndexed,
            };
            (fmt, bit_depth as u32, raw_row_bytes_u32, raw_pixels)
        }
        (0, 1 | 2 | 4 | 8) => {
            if let Some(ref t) = trns {
                if t.len() >= 2 {
                    let trans_gray = u16::from_be_bytes([t[0], t[1]]) as usize;
                    let n = 1usize << bit_depth;
                    for i in 0..n {
                        let a = if i == trans_gray { 0u32 } else { 0xFFu32 };
                        let v = ((i * 255) / (n - 1)) as u32;
                        palette.push((a << 24) | (v << 16) | (v << 8) | v);
                    }
                    let fmt = match bit_depth {
                        1 => GUID_WICPixelFormat1bppIndexed,
                        2 => GUID_WICPixelFormat2bppIndexed,
                        4 => GUID_WICPixelFormat4bppIndexed,
                        _ => GUID_WICPixelFormat8bppIndexed,
                    };
                    (fmt, bit_depth as u32, raw_row_bytes_u32, raw_pixels)
                } else {
                    let fmt = match bit_depth {
                        1 => GUID_WICPixelFormatBlackWhite,
                        2 => GUID_WICPixelFormat2bppGray,
                        4 => GUID_WICPixelFormat4bppGray,
                        _ => GUID_WICPixelFormat8bppGray,
                    };
                    (fmt, bit_depth as u32, raw_row_bytes_u32, raw_pixels)
                }
            } else {
                let fmt = match bit_depth {
                    1 => GUID_WICPixelFormatBlackWhite,
                    2 => GUID_WICPixelFormat2bppGray,
                    4 => GUID_WICPixelFormat4bppGray,
                    _ => GUID_WICPixelFormat8bppGray,
                };
                (fmt, bit_depth as u32, raw_row_bytes_u32, raw_pixels)
            }
        }
        (0, 16) => {
            if let Some(ref t) = trns {
                if t.len() >= 2 {
                    let trans_gray = u16::from_be_bytes([t[0], t[1]]);
                    let stride = w.checked_mul(8).ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
                    let stride_u32 = u32::try_from(stride).map_err(|_| WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
                    let out_len = checked_image_buf_len(stride, h)?;
                    let mut out = vec![0u8; out_len];
                    for y in 0..h {
                        for x in 0..w {
                            let s = y * raw_row_bytes + x * 2;
                            let g = u16::from_be_bytes([raw_pixels[s], raw_pixels[s + 1]]);
                            let a = if g == trans_gray { 0u16 } else { 0xFFFFu16 };
                            let d = y * stride + x * 8;
                            out[d..d + 2].copy_from_slice(&g.to_le_bytes());
                            out[d + 2..d + 4].copy_from_slice(&g.to_le_bytes());
                            out[d + 4..d + 6].copy_from_slice(&g.to_le_bytes());
                            out[d + 6..d + 8].copy_from_slice(&a.to_le_bytes());
                        }
                    }
                    (GUID_WICPixelFormat64bppRGBA, 64, stride_u32, out)
                } else {
                    let mut out = raw_pixels;
                    for pair in out.chunks_exact_mut(2) {
                        pair.swap(0, 1);
                    }
                    (GUID_WICPixelFormat16bppGray, 16, raw_row_bytes_u32, out)
                }
            } else {
                let mut out = raw_pixels;
                for pair in out.chunks_exact_mut(2) {
                    pair.swap(0, 1);
                }
                (GUID_WICPixelFormat16bppGray, 16, raw_row_bytes_u32, out)
            }
        }
        (2, 8) => {
            if let Some(ref t) = trns {
                if t.len() >= 6 {
                    let tr = u16::from_be_bytes([t[0], t[1]]) as u8;
                    let tg = u16::from_be_bytes([t[2], t[3]]) as u8;
                    let tb = u16::from_be_bytes([t[4], t[5]]) as u8;
                    let stride = w.checked_mul(4).ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
                    let stride_u32 = u32::try_from(stride).map_err(|_| WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
                    let out_len = checked_image_buf_len(stride, h)?;
                    let mut out = vec![0u8; out_len];
                    for y in 0..h {
                        for x in 0..w {
                            let s = y * raw_row_bytes + x * 3;
                            let (r, g, b) = (raw_pixels[s], raw_pixels[s + 1], raw_pixels[s + 2]);
                            let a = if r == tr && g == tg && b == tb { 0 } else { 0xFF };
                            let d = y * stride + x * 4;
                            out[d] = b;
                            out[d + 1] = g;
                            out[d + 2] = r;
                            out[d + 3] = a;
                        }
                    }
                    (GUID_WICPixelFormat32bppBGRA, 32, stride_u32, out)
                } else {
                    let mut out = raw_pixels;
                    for y in 0..h {
                        let row = &mut out[y * raw_row_bytes..y * raw_row_bytes + w * 3];
                        for px in row.chunks_exact_mut(3) {
                            px.swap(0, 2);
                        }
                    }
                    (GUID_WICPixelFormat24bppBGR, 24, raw_row_bytes_u32, out)
                }
            } else {
                let mut out = raw_pixels;
                for y in 0..h {
                    let row = &mut out[y * raw_row_bytes..y * raw_row_bytes + w * 3];
                    for px in row.chunks_exact_mut(3) {
                        px.swap(0, 2);
                    }
                }
                (GUID_WICPixelFormat24bppBGR, 24, raw_row_bytes_u32, out)
            }
        }
        (2, 16) => {
            if let Some(ref t) = trns {
                if t.len() >= 6 {
                    let tr = u16::from_be_bytes([t[0], t[1]]);
                    let tg = u16::from_be_bytes([t[2], t[3]]);
                    let tb = u16::from_be_bytes([t[4], t[5]]);
                    let stride = w.checked_mul(8).ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
                    let stride_u32 = u32::try_from(stride).map_err(|_| WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
                    let out_len = checked_image_buf_len(stride, h)?;
                    let mut out = vec![0u8; out_len];
                    for y in 0..h {
                        for x in 0..w {
                            let s = y * raw_row_bytes + x * 6;
                            let r = u16::from_be_bytes([raw_pixels[s], raw_pixels[s + 1]]);
                            let g = u16::from_be_bytes([raw_pixels[s + 2], raw_pixels[s + 3]]);
                            let b = u16::from_be_bytes([raw_pixels[s + 4], raw_pixels[s + 5]]);
                            let a = if r == tr && g == tg && b == tb { 0u16 } else { 0xFFFFu16 };
                            let d = y * stride + x * 8;
                            out[d..d + 2].copy_from_slice(&r.to_le_bytes());
                            out[d + 2..d + 4].copy_from_slice(&g.to_le_bytes());
                            out[d + 4..d + 6].copy_from_slice(&b.to_le_bytes());
                            out[d + 6..d + 8].copy_from_slice(&a.to_le_bytes());
                        }
                    }
                    (GUID_WICPixelFormat64bppRGBA, 64, stride_u32, out)
                } else {
                    let mut out = raw_pixels;
                    for pair in out.chunks_exact_mut(2) {
                        pair.swap(0, 1);
                    }
                    (GUID_WICPixelFormat48bppRGB, 48, raw_row_bytes_u32, out)
                }
            } else {
                let mut out = raw_pixels;
                for pair in out.chunks_exact_mut(2) {
                    pair.swap(0, 1);
                }
                (GUID_WICPixelFormat48bppRGB, 48, raw_row_bytes_u32, out)
            }
        }
        (4, 8) => {
            let stride = w.checked_mul(4).ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
            let stride_u32 = u32::try_from(stride).map_err(|_| WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
            let out_len = checked_image_buf_len(stride, h)?;
            let mut out = vec![0u8; out_len];
            for y in 0..h {
                for x in 0..w {
                    let s = y * raw_row_bytes + x * 2;
                    let g = raw_pixels[s];
                    let a = raw_pixels[s + 1];
                    let d = y * stride + x * 4;
                    out[d] = g;
                    out[d + 1] = g;
                    out[d + 2] = g;
                    out[d + 3] = a;
                }
            }
            (GUID_WICPixelFormat32bppBGRA, 32, stride_u32, out)
        }
        (4, 16) => {
            let stride = w.checked_mul(8).ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
            let stride_u32 = u32::try_from(stride).map_err(|_| WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
            let out_len = checked_image_buf_len(stride, h)?;
            let mut out = vec![0u8; out_len];
            for y in 0..h {
                for x in 0..w {
                    let s = y * raw_row_bytes + x * 4;
                    let g = u16::from_be_bytes([raw_pixels[s], raw_pixels[s + 1]]);
                    let a = u16::from_be_bytes([raw_pixels[s + 2], raw_pixels[s + 3]]);
                    let d = y * stride + x * 8;
                    out[d..d + 2].copy_from_slice(&g.to_le_bytes());
                    out[d + 2..d + 4].copy_from_slice(&g.to_le_bytes());
                    out[d + 4..d + 6].copy_from_slice(&g.to_le_bytes());
                    out[d + 6..d + 8].copy_from_slice(&a.to_le_bytes());
                }
            }
            (GUID_WICPixelFormat64bppRGBA, 64, stride_u32, out)
        }
        (6, 8) => {
            let mut out = raw_pixels;
            for y in 0..h {
                let row = &mut out[y * raw_row_bytes..y * raw_row_bytes + w * 4];
                for px in row.chunks_exact_mut(4) {
                    px.swap(0, 2); // RGBA -> BGRA
                }
            }
            (GUID_WICPixelFormat32bppBGRA, 32, raw_row_bytes_u32, out)
        }
        (6, 16) => {
            let mut out = raw_pixels;
            for pair in out.chunks_exact_mut(2) {
                pair.swap(0, 1);
            }
            (GUID_WICPixelFormat64bppRGBA, 64, raw_row_bytes_u32, out)
        }
        _ => return Err(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT),
    };

    Ok(DecodedImage {
        container_format: GUID_ContainerFormatPng,
        decoder_clsid: CLSID_WICPngDecoder,
        frames: vec![DecodedFrame {
            width,
            height,
            pixel_format,
            bpp: out_bpp,
            stride: out_stride,
            dpi_x,
            dpi_y,
            pixels,
            palette,
            icc_profile,
            dds_meta: None,
        }],
        dds_params: None,
    })
}

fn push_png_chunk(out: &mut Vec<u8>, ctype: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(ctype);
    out.extend_from_slice(payload);
    let crc = png_crc32(ctype, payload);
    out.extend_from_slice(&crc.to_be_bytes());
}

pub fn encode_png(
    width: u32,
    height: u32,
    pixel_format: &Guid,
    stride: u32,
    pixels: &[u8],
    palette: &[u32],
    dpi_x: f64,
    dpi_y: f64,
) -> Result<Vec<u8>, HRESULT> {
    if width == 0 || height == 0 {
        return Err(E_INVALIDARG);
    }
    let w = width as usize;
    let h = height as usize;
    let src_stride = stride as usize;

    let (bit_depth, color_type, raw_scanlines, emit_plte) =
        if *pixel_format == GUID_WICPixelFormat32bppBGRA {
            let mut buf = Vec::with_capacity(h * (1 + w * 4));
            for y in 0..h {
                buf.push(0);
                let row = pixels.get(y * src_stride..y * src_stride + w * 4).ok_or(E_INVALIDARG)?;
                for px in row.chunks_exact(4) {
                    buf.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
            }
            (8u8, 6u8, buf, false)
        } else if *pixel_format == GUID_WICPixelFormat32bppRGBA {
            let mut buf = Vec::with_capacity(h * (1 + w * 4));
            for y in 0..h {
                buf.push(0);
                let row = pixels.get(y * src_stride..y * src_stride + w * 4).ok_or(E_INVALIDARG)?;
                buf.extend_from_slice(row);
            }
            (8u8, 6u8, buf, false)
        } else if *pixel_format == GUID_WICPixelFormat24bppBGR {
            let mut buf = Vec::with_capacity(h * (1 + w * 3));
            for y in 0..h {
                buf.push(0);
                let row = pixels.get(y * src_stride..y * src_stride + w * 3).ok_or(E_INVALIDARG)?;
                for px in row.chunks_exact(3) {
                    buf.extend_from_slice(&[px[2], px[1], px[0]]);
                }
            }
            (8u8, 2u8, buf, false)
        } else if *pixel_format == GUID_WICPixelFormat24bppRGB {
            let mut buf = Vec::with_capacity(h * (1 + w * 3));
            for y in 0..h {
                buf.push(0);
                let row = pixels.get(y * src_stride..y * src_stride + w * 3).ok_or(E_INVALIDARG)?;
                buf.extend_from_slice(row);
            }
            (8u8, 2u8, buf, false)
        } else if *pixel_format == GUID_WICPixelFormat8bppGray {
            let mut buf = Vec::with_capacity(h * (1 + w));
            for y in 0..h {
                buf.push(0);
                let row = pixels.get(y * src_stride..y * src_stride + w).ok_or(E_INVALIDARG)?;
                buf.extend_from_slice(row);
            }
            (8u8, 0u8, buf, false)
        } else if let Some(desc) =
            pixel_format_desc(pixel_format).filter(|d| d.is_indexed && matches!(d.bpp, 1 | 2 | 4 | 8))
        {
            // Wine 12.0-rc2 dlls/windowscodecs/libpng.c, copyright (C)
            // 2016 Dmitry Timoshkov, 2020 Esme Povirk (LGPL-2.1-or-later).
            // WIC and PNG both pack the leftmost index into the high bits.
            if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
                return Err(WINCODEC_ERR_IMAGESIZEOUTOFRANGE);
            }
            let depth = desc.bpp as usize;
            let packed = packed_row_bytes(width, desc.bpp).ok_or(E_INVALIDARG)? as usize;
            let required = (h - 1)
                .checked_mul(src_stride)
                .and_then(|n| n.checked_add(packed))
                .ok_or(E_INVALIDARG)?;
            if src_stride < packed || required > pixels.len() {
                return Err(E_INVALIDARG);
            }
            if palette.is_empty() {
                return Err(WINCODEC_ERR_PALETTEUNAVAILABLE);
            }
            let mut buf = Vec::new();
            buf.try_reserve_exact(checked_image_buf_len(packed + 1, h)?)
                .map_err(|_| E_OUTOFMEMORY)?;
            let mask = (1usize << depth) - 1;
            for y in 0..h {
                let start = y * src_stride;
                let row = &pixels[start..start + packed];
                if palette.len() <= mask && (0..w).any(|x| {
                    let bit = x * depth;
                    let index = usize::from(row[bit / 8] >> (8 - depth - bit % 8)) & mask;
                    index >= palette.len()
                }) {
                    return Err(WINCODEC_ERR_BADIMAGE);
                }
                buf.push(0); // no PNG filter
                buf.extend_from_slice(row);
            }
            (depth as u8, 3u8, buf, true)
        } else if *pixel_format == GUID_WICPixelFormat48bppRGB
            || *pixel_format == GUID_WICPixelFormat64bppRGBA
        {
            // Wine 12.0-rc2 dlls/windowscodecs/libpng.c, copyright 2016
            // Dmitry Timoshkov, 2020 Esme Povirk (LGPL-2.1-or-later).
            // WIC channels are little-endian WORDs. PNG stores the same
            // samples in network order, without final-row padding.
            if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
                return Err(WINCODEC_ERR_IMAGESIZEOUTOFRANGE);
            }
            let alpha = *pixel_format == GUID_WICPixelFormat64bppRGBA;
            let packed = w * if alpha { 8 } else { 6 };
            let required = (h - 1)
                .checked_mul(src_stride)
                .and_then(|n| n.checked_add(packed))
                .ok_or(E_INVALIDARG)?;
            if src_stride < packed || pixels.len() < required {
                return Err(E_INVALIDARG);
            }
            let mut buf = Vec::new();
            buf.try_reserve_exact(checked_image_buf_len(packed + 1, h)?)
                .map_err(|_| E_OUTOFMEMORY)?;
            for y in 0..h {
                buf.push(0);
                let start = y * src_stride;
                for pair in pixels[start..start + packed].chunks_exact(2) {
                    buf.extend_from_slice(&[pair[1], pair[0]]);
                }
            }
            (16u8, if alpha { 6u8 } else { 2u8 }, buf, false)
        } else {
            return Err(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT);
        };

    let compressed = zlib_deflate(&raw_scanlines)?;
    let mut out = Vec::with_capacity(compressed.len() + 128);
    out.extend_from_slice(&PNG_SIGNATURE);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = bit_depth;
    ihdr[9] = color_type;
    ihdr[10] = 0;
    ihdr[11] = 0;
    ihdr[12] = 0;
    push_png_chunk(&mut out, b"IHDR", &ihdr);

    if emit_plte {
        // PLTE may contain at most 2^depth entries. Trailing opaque entries
        // are implicit in tRNS, including when every entry is opaque.
        let colors = &palette[..palette.len().min(1 << bit_depth)];
        let mut plte = Vec::with_capacity(colors.len() * 3);
        let mut alpha = Vec::with_capacity(colors.len());
        for &color in colors {
            let [a, r, g, b] = color.to_be_bytes();
            plte.extend_from_slice(&[r, g, b]);
            alpha.push(a);
        }
        push_png_chunk(&mut out, b"PLTE", &plte);
        if let Some(last) = alpha.iter().rposition(|a| *a != 0xff) {
            push_png_chunk(&mut out, b"tRNS", &alpha[..=last]);
        }
    }

    if dpi_x > 0.0 && dpi_y > 0.0 && ((dpi_x - 96.0).abs() > 0.1 || (dpi_y - 96.0).abs() > 0.1) {
        let mut phys = [0u8; 9];
        phys[0..4].copy_from_slice(&((dpi_x / 0.0254).round() as u32).to_be_bytes());
        phys[4..8].copy_from_slice(&((dpi_y / 0.0254).round() as u32).to_be_bytes());
        phys[8] = 1;
        push_png_chunk(&mut out, b"pHYs", &phys);
    }

    push_png_chunk(&mut out, b"IDAT", &compressed);
    push_png_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

// ============================================================================
// Pure-Rust ICO Decoder (Multi-Frame DIB + Embedded PNG)
// ============================================================================

// The ICO directory is shared by WIC and the lazy GDI+ frame selector.
// Alpha and AND mask handling follows Wine 12.0-rc2 dlls/windowscodecs/icoformat.c,
// copyright 2009 Vincent Povirk for CodeWeavers, LGPL-2.1-or-later.
fn icon_directory(data: &[u8]) -> Result<&[u8], HRESULT> {
    let count = rd_u16_le(data, 4).ok_or(WINCODEC_ERR_BADHEADER)? as usize;
    if rd_u16_le(data, 0) != Some(0) || !matches!(rd_u16_le(data, 2), Some(1 | 2)) || count == 0 {
        return Err(WINCODEC_ERR_BADHEADER);
    }
    data.get(6..6 + count * 16).ok_or(WINCODEC_ERR_BADHEADER)
}

fn icon_payload<'a>(data: &'a [u8], directory: &[u8], index: usize) -> Result<&'a [u8], HRESULT> {
    let entry = directory.chunks_exact(16).nth(index).ok_or(WINCODEC_ERR_FRAMEMISSING)?;
    let len = rd_u32_le(entry, 8).ok_or(WINCODEC_ERR_BADHEADER)? as usize;
    let start = rd_u32_le(entry, 12).ok_or(WINCODEC_ERR_BADHEADER)? as usize;
    if start < 6 + directory.len() || len == 0 || len > MAX_STREAM_BYTES {
        return Err(WINCODEC_ERR_BADSTREAMDATA);
    }
    let end = start.checked_add(len).ok_or(WINCODEC_ERR_BADSTREAMDATA)?;
    data.get(start..end).ok_or(WINCODEC_ERR_BADSTREAMDATA)
}

/// GDI+ loads a selected resolution on demand. Never expand all ICO frames
/// or retain references into the caller's stream for this operation.
pub fn decode_ico_frame(data: &[u8], index: u32) -> Result<(DecodedFrame, u32), HRESULT> {
    let dir = icon_directory(data)?;
    let frame = decode_icon_payload(icon_payload(data, dir, index as usize)?)?;
    Ok((frame, (dir.len() / 16) as u32))
}

pub fn decode_ico(data: &[u8]) -> Result<DecodedImage, HRESULT> {
    let dir = icon_directory(data)?;
    let count = dir.len() / 16;
    let mut frames = Vec::new();
    frames.try_reserve_exact(count).map_err(|_| E_OUTOFMEMORY)?;
    // An ICO can reference the same compressed payload many times. Bound
    // the sum of retained frames as well as each decoder's working buffer.
    let mut remaining = MAX_IMAGE_BYTES;
    for i in 0..count {
        let frame = decode_icon_payload(icon_payload(data, dir, i)?)?;
        remaining = remaining
            .checked_sub(frame.pixels.len())
            .and_then(|n| n.checked_sub(frame.icc_profile.as_ref().map_or(0, Vec::len)))
            .ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
        frames.push(frame);
    }
    Ok(DecodedImage {
        container_format: GUID_ContainerFormatIco,
        decoder_clsid: CLSID_WICIcoDecoder,
        frames,
        dds_params: None,
    })
}

fn decode_icon_payload(data: &[u8]) -> Result<DecodedFrame, HRESULT> {
    if data.starts_with(&PNG_SIGNATURE) {
        let frame = decode_png(data)?.frames.into_iter().next().ok_or(WINCODEC_ERR_BADIMAGE)?;
        return frame_to_bgra32(frame);
    }
    let (dib, mask) = decode_dib_internal(data, None, true)?;
    let alpha_plane = dib.bpp == 32;
    let mut bgra = frame_to_bgra32(dib)?;
    if alpha_plane && bgra.pixels.chunks_exact(4).any(|px| px[3] != 0) {
        return Ok(bgra);
    }
    if alpha_plane {
        // A zero alpha plane means unused high bytes in a legacy color DIB.
        for px in bgra.pixels.chunks_exact_mut(4) {
            px[3] = 0xff;
        }
    }

    let row = aligned_stride(bgra.width, 1).ok_or(WINCODEC_ERR_BADIMAGE)? as usize;
    let height = bgra.height as usize;
    let len = checked_image_buf_len(row, height)?;
    let Some(bits) = data.get(mask.and_mask_offset..).and_then(|rest| rest.get(..len)) else {
        // Windows also accepts icons without a separate, complete AND mask.
        return Ok(bgra);
    };
    for (y, pixels) in bgra.pixels.chunks_exact_mut(bgra.stride as usize).enumerate() {
        let mask_y = if mask.top_down { y } else { height - 1 - y };
        let mask_row = &bits[mask_y * row..(mask_y + 1) * row];
        for (x, color) in pixels.chunks_exact_mut(4).take(bgra.width as usize).enumerate() {
            if mask_row[x / 8] & (0x80 >> (x % 8)) != 0 {
                color.fill(0);
            } else {
                color[3] = 0xff;
            }
        }
    }
    Ok(bgra)
}

fn frame_to_bgra32(frame: DecodedFrame) -> Result<DecodedFrame, HRESULT> {
    if frame.pixel_format == GUID_WICPixelFormat32bppBGRA {
        return Ok(frame);
    }
    let w = frame.width;
    let h = frame.height;
    let dst_stride = w.checked_mul(4).ok_or(E_INVALIDARG)?;
    let mut dst = vec![0u8; checked_image_buf_len(dst_stride as usize, h as usize)?];
    super::convert::convert_buffer(
        &frame.pixel_format,
        &frame.pixels,
        frame.stride,
        &frame.palette,
        &GUID_WICPixelFormat32bppBGRA,
        &mut dst,
        dst_stride,
        &[],
        w,
        h,
        0.0,
    )?;
    Ok(DecodedFrame {
        width: w,
        height: h,
        pixel_format: GUID_WICPixelFormat32bppBGRA,
        bpp: 32,
        stride: dst_stride,
        dpi_x: frame.dpi_x,
        dpi_y: frame.dpi_y,
        pixels: dst,
        palette: Vec::new(),
        icc_profile: frame.icc_profile,
        dds_meta: None,
    })
}

// ============================================================================
// Pure-Rust DDS Decoder (Uncompressed + BC1/BC2/BC3/BC4/BC5 + DX10 + Mips)
// ============================================================================

const DDPF_ALPHAPIXELS: u32 = 0x0000_0001;
const DDPF_ALPHA: u32 = 0x0000_0002;
const DDPF_FOURCC: u32 = 0x0000_0004;
const DDPF_RGB: u32 = 0x0000_0040;
const DDPF_LUMINANCE: u32 = 0x0002_0000;

const DDSCAPS2_CUBEMAP: u32 = 0x0000_0200;
const DDSCAPS2_VOLUME: u32 = 0x0020_0000;
const DDS_RESOURCE_MISC_TEXTURECUBE: u32 = 0x0000_0004;

// DXGI_FORMAT constants used by DDS
pub const DXGI_FORMAT_UNKNOWN: u32 = 0;
pub const DXGI_FORMAT_R32G32B32A32_FLOAT: u32 = 2;
pub const DXGI_FORMAT_R32G32B32_FLOAT: u32 = 6;
pub const DXGI_FORMAT_R16G16B16A16_FLOAT: u32 = 10;
pub const DXGI_FORMAT_R16G16B16A16_UNORM: u32 = 11;
pub const DXGI_FORMAT_R10G10B10A2_UNORM: u32 = 24;
pub const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
pub const DXGI_FORMAT_R8G8B8A8_UNORM_SRGB: u32 = 29;
pub const DXGI_FORMAT_R32_FLOAT: u32 = 41;
pub const DXGI_FORMAT_R16_FLOAT: u32 = 54;
pub const DXGI_FORMAT_R16_UNORM: u32 = 56;
pub const DXGI_FORMAT_R8_UNORM: u32 = 61;
pub const DXGI_FORMAT_A8_UNORM: u32 = 65;
pub const DXGI_FORMAT_BC1_TYPELESS: u32 = 70;
pub const DXGI_FORMAT_BC1_UNORM: u32 = 71;
pub const DXGI_FORMAT_BC1_UNORM_SRGB: u32 = 72;
pub const DXGI_FORMAT_BC2_TYPELESS: u32 = 73;
pub const DXGI_FORMAT_BC2_UNORM: u32 = 74;
pub const DXGI_FORMAT_BC2_UNORM_SRGB: u32 = 75;
pub const DXGI_FORMAT_BC3_TYPELESS: u32 = 76;
pub const DXGI_FORMAT_BC3_UNORM: u32 = 77;
pub const DXGI_FORMAT_BC3_UNORM_SRGB: u32 = 78;
pub const DXGI_FORMAT_BC4_TYPELESS: u32 = 79;
pub const DXGI_FORMAT_BC4_UNORM: u32 = 80;
pub const DXGI_FORMAT_BC4_SNORM: u32 = 81;
pub const DXGI_FORMAT_BC5_TYPELESS: u32 = 82;
pub const DXGI_FORMAT_BC5_UNORM: u32 = 83;
pub const DXGI_FORMAT_BC5_SNORM: u32 = 84;
pub const DXGI_FORMAT_B5G6R5_UNORM: u32 = 85;
pub const DXGI_FORMAT_B5G5R5A1_UNORM: u32 = 86;
pub const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
pub const DXGI_FORMAT_B8G8R8X8_UNORM: u32 = 88;
pub const DXGI_FORMAT_B8G8R8A8_UNORM_SRGB: u32 = 91;
pub const DXGI_FORMAT_B8G8R8X8_UNORM_SRGB: u32 = 93;

const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BcKind {
    None,
    Bc1,
    Bc2,
    Bc3,
    Bc4U,
    Bc4S,
    Bc5U,
    Bc5S,
}

fn bc_kind_of(dxgi_fmt: u32) -> BcKind {
    match dxgi_fmt {
        DXGI_FORMAT_BC1_TYPELESS | DXGI_FORMAT_BC1_UNORM | DXGI_FORMAT_BC1_UNORM_SRGB => BcKind::Bc1,
        DXGI_FORMAT_BC2_TYPELESS | DXGI_FORMAT_BC2_UNORM | DXGI_FORMAT_BC2_UNORM_SRGB => BcKind::Bc2,
        DXGI_FORMAT_BC3_TYPELESS | DXGI_FORMAT_BC3_UNORM | DXGI_FORMAT_BC3_UNORM_SRGB => BcKind::Bc3,
        DXGI_FORMAT_BC4_TYPELESS | DXGI_FORMAT_BC4_UNORM => BcKind::Bc4U,
        DXGI_FORMAT_BC4_SNORM => BcKind::Bc4S,
        DXGI_FORMAT_BC5_TYPELESS | DXGI_FORMAT_BC5_UNORM => BcKind::Bc5U,
        DXGI_FORMAT_BC5_SNORM => BcKind::Bc5S,
        _ => BcKind::None,
    }
}

#[inline]
fn expand_rgb565(c: u16) -> (u8, u8, u8) {
    let r = (((c >> 11) & 0x1F) as u32 * 255 + 15) / 31;
    let g = (((c >> 5) & 0x3F) as u32 * 255 + 31) / 63;
    let b = ((c & 0x1F) as u32 * 255 + 15) / 31;
    (r as u8, g as u8, b as u8)
}

fn decode_bc_channel_unorm(block: &[u8]) -> [u8; 16] {
    let e0 = block[0];
    let e1 = block[1];
    let mut table = [0u8; 8];
    table[0] = e0;
    table[1] = e1;
    if e0 > e1 {
        for j in 2..8 {
            table[j] = ((e0 as u32 * (8 - j as u32) + e1 as u32 * (j as u32 - 1) + 3) / 7) as u8;
        }
    } else {
        for j in 2..6 {
            table[j] = ((e0 as u32 * (6 - j as u32) + e1 as u32 * (j as u32 - 1) + 2) / 5) as u8;
        }
        table[6] = 0;
        table[7] = 255;
    }
    let bits: u64 = (block[2] as u64)
        | ((block[3] as u64) << 8)
        | ((block[4] as u64) << 16)
        | ((block[5] as u64) << 24)
        | ((block[6] as u64) << 32)
        | ((block[7] as u64) << 40);
    let mut out = [0u8; 16];
    for j in 0..16 {
        let idx = ((bits >> (j * 3)) & 0x7) as usize;
        out[j] = table[idx];
    }
    out
}

fn decode_bc_channel_snorm(block: &[u8]) -> [u8; 16] {
    let e0 = block[0] as i8 as i32;
    let e1 = block[1] as i8 as i32;
    let mut table = [0i32; 8];
    table[0] = e0;
    table[1] = e1;
    if e0 > e1 {
        for j in 2..8 {
            table[j] = (e0 * (8 - j as i32) + e1 * (j as i32 - 1)) / 7;
        }
    } else {
        for j in 2..6 {
            table[j] = (e0 * (6 - j as i32) + e1 * (j as i32 - 1)) / 5;
        }
        table[6] = -127;
        table[7] = 127;
    }
    let bits: u64 = (block[2] as u64)
        | ((block[3] as u64) << 8)
        | ((block[4] as u64) << 16)
        | ((block[5] as u64) << 24)
        | ((block[6] as u64) << 32)
        | ((block[7] as u64) << 40);
    let mut out = [0u8; 16];
    for j in 0..16 {
        let idx = ((bits >> (j * 3)) & 0x7) as usize;
        // Map [-127..127] -> [0..255]
        let v = ((table[idx].clamp(-127, 127) + 127) * 255 / 254).clamp(0, 255);
        out[j] = v as u8;
    }
    out
}

fn decode_bc_blocks(
    kind: BcKind,
    blocks: &[u8],
    width: u32,
    height: u32,
) -> Vec<u8> {
    let bw = width.div_ceil(4) as usize;
    let bh = height.div_ceil(4) as usize;
    let block_size = match kind {
        BcKind::Bc1 | BcKind::Bc4U | BcKind::Bc4S => 8usize,
        _ => 16usize,
    };
    let w = width as usize;
    let h = height as usize;
    let mut bgra = vec![0u8; w * h * 4];

    for by in 0..bh {
        for bx in 0..bw {
            let b_off = (by * bw + bx) * block_size;
            if b_off + block_size > blocks.len() {
                continue;
            }
            let blk = &blocks[b_off..b_off + block_size];
            match kind {
                BcKind::Bc1 | BcKind::Bc2 | BcKind::Bc3 => {
                    let c_off = if kind == BcKind::Bc1 { 0 } else { 8 };
                    let c0 = u16::from_le_bytes([blk[c_off], blk[c_off + 1]]);
                    let c1 = u16::from_le_bytes([blk[c_off + 2], blk[c_off + 3]]);
                    let (r0, g0, b0) = expand_rgb565(c0);
                    let (r1, g1, b1) = expand_rgb565(c1);
                    let mut pal = [(0u8, 0u8, 0u8, 255u8); 4];
                    pal[0] = (r0, g0, b0, 255);
                    pal[1] = (r1, g1, b1, 255);
                    if kind != BcKind::Bc1 || c0 > c1 {
                        pal[2] = (
                            ((r0 as u32 * 2 + r1 as u32 + 1) / 3) as u8,
                            ((g0 as u32 * 2 + g1 as u32 + 1) / 3) as u8,
                            ((b0 as u32 * 2 + b1 as u32 + 1) / 3) as u8,
                            255,
                        );
                        pal[3] = (
                            ((r0 as u32 + r1 as u32 * 2 + 1) / 3) as u8,
                            ((g0 as u32 + g1 as u32 * 2 + 1) / 3) as u8,
                            ((b0 as u32 + b1 as u32 * 2 + 1) / 3) as u8,
                            255,
                        );
                    } else {
                        pal[2] = (
                            ((r0 as u32 + r1 as u32) / 2) as u8,
                            ((g0 as u32 + g1 as u32) / 2) as u8,
                            ((b0 as u32 + b1 as u32) / 2) as u8,
                            255,
                        );
                        pal[3] = (0, 0, 0, 0);
                    }
                    let bc3_alphas = if kind == BcKind::Bc3 {
                        decode_bc_channel_unorm(&blk[0..8])
                    } else {
                        [255u8; 16]
                    };
                    let idx_bytes = &blk[c_off + 4..c_off + 8];
                    for j in 0..16usize {
                        let px = bx * 4 + (j % 4);
                        let py = by * 4 + (j / 4);
                        if px >= w || py >= h {
                            continue;
                        }
                        let ci = ((idx_bytes[j / 4] >> ((j % 4) * 2)) & 0x3) as usize;
                        let (r, g, b, mut a) = pal[ci];
                        if kind == BcKind::Bc2 {
                            let nib = (blk[j / 2] >> ((j % 2) * 4)) & 0xF;
                            a = ((nib as u32 * 255 + 7) / 15) as u8;
                        } else if kind == BcKind::Bc3 {
                            a = bc3_alphas[j];
                        }
                        let o = (py * w + px) * 4;
                        bgra[o] = b;
                        bgra[o + 1] = g;
                        bgra[o + 2] = r;
                        bgra[o + 3] = a;
                    }
                }
                BcKind::Bc4U | BcKind::Bc4S => {
                    let reds = if kind == BcKind::Bc4U {
                        decode_bc_channel_unorm(blk)
                    } else {
                        decode_bc_channel_snorm(blk)
                    };
                    for j in 0..16usize {
                        let px = bx * 4 + (j % 4);
                        let py = by * 4 + (j / 4);
                        if px >= w || py >= h {
                            continue;
                        }
                        let r = reds[j];
                        let o = (py * w + px) * 4;
                        bgra[o] = r;
                        bgra[o + 1] = r;
                        bgra[o + 2] = r;
                        bgra[o + 3] = 255;
                    }
                }
                BcKind::Bc5U | BcKind::Bc5S => {
                    let (reds, greens) = if kind == BcKind::Bc5U {
                        (decode_bc_channel_unorm(&blk[0..8]), decode_bc_channel_unorm(&blk[8..16]))
                    } else {
                        (decode_bc_channel_snorm(&blk[0..8]), decode_bc_channel_snorm(&blk[8..16]))
                    };
                    for j in 0..16usize {
                        let px = bx * 4 + (j % 4);
                        let py = by * 4 + (j / 4);
                        if px >= w || py >= h {
                            continue;
                        }
                        let o = (py * w + px) * 4;
                        bgra[o] = 0;
                        bgra[o + 1] = greens[j];
                        bgra[o + 2] = reds[j];
                        bgra[o + 3] = 255;
                    }
                }
                BcKind::None => {}
            }
        }
    }
    bgra
}

pub fn decode_dds(data: &[u8]) -> Result<DecodedImage, HRESULT> {
    if data.len() < 128 || &data[..4] != b"DDS " {
        return Err(WINCODEC_ERR_BADHEADER);
    }
    let hdr_size = rd_u32_le(data, 4).unwrap_or(0);
    if hdr_size != 124 {
        return Err(WINCODEC_ERR_BADHEADER);
    }
    let height = rd_u32_le(data, 12).unwrap_or(0);
    let width = rd_u32_le(data, 16).unwrap_or(0);
    let depth = rd_u32_le(data, 24).unwrap_or(0).max(1);
    let mip_levels = rd_u32_le(data, 28).unwrap_or(0).max(1);
    if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(WINCODEC_ERR_BADHEADER);
    }

    // DDS_PIXELFORMAT at offset 4 + 72 = 76
    let pf_size = rd_u32_le(data, 76).unwrap_or(0);
    if pf_size != 32 {
        return Err(WINCODEC_ERR_BADHEADER);
    }
    let pf_flags = rd_u32_le(data, 80).unwrap_or(0);
    let pf_fourcc = rd_u32_le(data, 84).unwrap_or(0);
    let pf_bits = rd_u32_le(data, 88).unwrap_or(0);
    let pf_r = rd_u32_le(data, 92).unwrap_or(0);
    let pf_g = rd_u32_le(data, 96).unwrap_or(0);
    let pf_b = rd_u32_le(data, 100).unwrap_or(0);
    let pf_a = rd_u32_le(data, 104).unwrap_or(0);
    let caps2 = rd_u32_le(data, 112).unwrap_or(0);

    let has_dx10 = (pf_flags & DDPF_FOURCC) != 0 && pf_fourcc == fourcc(b'D', b'X', b'1', b'0');
    let (dxgi_format, dimension, array_size, alpha_mode, data_offset, pixel_format, bpp) = if has_dx10 {
        if data.len() < 148 {
            return Err(WINCODEC_ERR_BADHEADER);
        }
        let dxgi = rd_u32_le(data, 128).unwrap_or(0);
        let res_dim = rd_u32_le(data, 132).unwrap_or(3);
        let misc = rd_u32_le(data, 136).unwrap_or(0);
        let arr = rd_u32_le(data, 140).unwrap_or(1).max(1);
        let misc2 = rd_u32_le(data, 144).unwrap_or(0);
        let dim = if (misc & DDS_RESOURCE_MISC_TEXTURECUBE) != 0 {
            WICDdsTextureCube
        } else {
            match res_dim {
                2 => WICDdsTexture1D,
                4 => WICDdsTexture3D,
                _ => WICDdsTexture2D,
            }
        };
        let amode = misc2 & 0x7;
        let (wic_fmt, bpp) = dxgi_to_wic(dxgi, amode)?;
        (dxgi, dim, arr, amode, 148usize, wic_fmt, bpp)
    } else {
        let dim = if (caps2 & DDSCAPS2_CUBEMAP) != 0 {
            WICDdsTextureCube
        } else if (caps2 & DDSCAPS2_VOLUME) != 0 {
            WICDdsTexture3D
        } else {
            WICDdsTexture2D
        };
        let (dxgi, wic_fmt, bpp, amode) =
            legacy_ddspf_to_format(pf_flags, pf_fourcc, pf_bits, pf_r, pf_g, pf_b, pf_a)?;
        (dxgi, dim, 1u32, amode, 128usize, wic_fmt, bpp)
    };

    let bc_kind = bc_kind_of(dxgi_format);
    let (block_w, block_h, bytes_per_block) = match bc_kind {
        BcKind::Bc1 | BcKind::Bc4U | BcKind::Bc4S => (4u32, 4u32, 8u32),
        BcKind::Bc2 | BcKind::Bc3 | BcKind::Bc5U | BcKind::Bc5S => (4u32, 4u32, 16u32),
        BcKind::None => (1u32, 1u32, (bpp / 8).max(1)),
    };

    let face_mult = if dimension == WICDdsTextureCube { 6u32 } else { 1u32 };
    let total_array = array_size.saturating_mul(face_mult);
    let mut frames = Vec::new();
    let mut cur = data_offset;

    for _arr in 0..total_array {
        let mut mw = width;
        let mut mh = height;
        let mut md = if dimension == WICDdsTexture3D { depth } else { 1 };
        for _mip in 0..mip_levels {
            let w_blocks = mw.div_ceil(block_w);
            let h_blocks = mh.div_ceil(block_h);
            let slice_bytes = (w_blocks as usize)
                .checked_mul(h_blocks as usize)
                .and_then(|v| v.checked_mul(bytes_per_block as usize))
                .ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
            for _slice in 0..md {
                let end = cur.checked_add(slice_bytes).ok_or(WINCODEC_ERR_BADSTREAMDATA)?;
                if end > data.len() {
                    return Err(WINCODEC_ERR_BADSTREAMDATA);
                }
                let raw_slice = &data[cur..end];
                cur = end;

                let (pixels, stride) = if bc_kind != BcKind::None {
                    let dec = decode_bc_blocks(bc_kind, raw_slice, mw, mh);
                    (dec, mw * 4)
                } else {
                    (raw_slice.to_vec(), mw * (bpp / 8))
                };

                frames.push(DecodedFrame {
                    width: mw,
                    height: mh,
                    pixel_format,
                    bpp,
                    stride,
                    dpi_x: 96.0,
                    dpi_y: 96.0,
                    pixels,
                    palette: Vec::new(),
                    icc_profile: None,
                    dds_meta: Some(DdsFrameMeta {
                        format_info: WICDdsFormatInfo {
                            DxgiFormat: dxgi_format,
                            BytesPerBlock: bytes_per_block,
                            BlockWidth: block_w,
                            BlockHeight: block_h,
                        },
                        width_in_blocks: w_blocks,
                        height_in_blocks: h_blocks,
                        block_data: raw_slice.to_vec(),
                    }),
                });
            }
            mw = (mw / 2).max(1);
            mh = (mh / 2).max(1);
            md = (md / 2).max(1);
        }
    }

    if frames.is_empty() {
        return Err(WINCODEC_ERR_BADIMAGE);
    }

    Ok(DecodedImage {
        container_format: GUID_ContainerFormatDds,
        decoder_clsid: CLSID_WICDdsDecoder,
        frames,
        dds_params: Some(WICDdsParameters {
            Width: width,
            Height: height,
            Depth: depth,
            MipLevels: mip_levels,
            ArraySize: array_size,
            DxgiFormat: dxgi_format,
            Dimension: dimension,
            AlphaMode: alpha_mode,
        }),
    })
}

fn dxgi_to_wic(dxgi: u32, alpha_mode: u32) -> Result<(Guid, u32), HRESULT> {
    let bc_fmt = if alpha_mode == WICDdsAlphaModePremultiplied {
        GUID_WICPixelFormat32bppPBGRA
    } else {
        GUID_WICPixelFormat32bppBGRA
    };
    Ok(match dxgi {
        DXGI_FORMAT_BC1_TYPELESS
        | DXGI_FORMAT_BC1_UNORM
        | DXGI_FORMAT_BC1_UNORM_SRGB
        | DXGI_FORMAT_BC2_TYPELESS
        | DXGI_FORMAT_BC2_UNORM
        | DXGI_FORMAT_BC2_UNORM_SRGB
        | DXGI_FORMAT_BC3_TYPELESS
        | DXGI_FORMAT_BC3_UNORM
        | DXGI_FORMAT_BC3_UNORM_SRGB
        | DXGI_FORMAT_BC4_TYPELESS
        | DXGI_FORMAT_BC4_UNORM
        | DXGI_FORMAT_BC4_SNORM
        | DXGI_FORMAT_BC5_TYPELESS
        | DXGI_FORMAT_BC5_UNORM
        | DXGI_FORMAT_BC5_SNORM => (bc_fmt, 32),
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => {
            (GUID_WICPixelFormat32bppRGBA, 32)
        }
        DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => {
            (GUID_WICPixelFormat32bppBGRA, 32)
        }
        DXGI_FORMAT_B8G8R8X8_UNORM | DXGI_FORMAT_B8G8R8X8_UNORM_SRGB => {
            (GUID_WICPixelFormat32bppBGR, 32)
        }
        DXGI_FORMAT_R10G10B10A2_UNORM => (GUID_WICPixelFormat32bppR10G10B10A2, 32),
        DXGI_FORMAT_B5G6R5_UNORM => (GUID_WICPixelFormat16bppBGR565, 16),
        DXGI_FORMAT_B5G5R5A1_UNORM => (GUID_WICPixelFormat16bppBGRA5551, 16),
        DXGI_FORMAT_R8_UNORM => (GUID_WICPixelFormat8bppGray, 8),
        DXGI_FORMAT_A8_UNORM => (GUID_WICPixelFormat8bppAlpha, 8),
        DXGI_FORMAT_R16_UNORM => (GUID_WICPixelFormat16bppGray, 16),
        DXGI_FORMAT_R16_FLOAT => (GUID_WICPixelFormat16bppGrayHalf, 16),
        DXGI_FORMAT_R32_FLOAT => (GUID_WICPixelFormat32bppGrayFloat, 32),
        DXGI_FORMAT_R16G16B16A16_UNORM => (GUID_WICPixelFormat64bppRGBA, 64),
        DXGI_FORMAT_R16G16B16A16_FLOAT => (GUID_WICPixelFormat64bppRGBAHalf, 64),
        DXGI_FORMAT_R32G32B32_FLOAT => (GUID_WICPixelFormat96bppRGBFloat, 96),
        DXGI_FORMAT_R32G32B32A32_FLOAT => (GUID_WICPixelFormat128bppRGBAFloat, 128),
        _ => return Err(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT),
    })
}

fn legacy_ddspf_to_format(
    flags: u32,
    fcc: u32,
    bits: u32,
    r: u32,
    g: u32,
    b: u32,
    a: u32,
) -> Result<(u32, Guid, u32, u32), HRESULT> {
    if (flags & DDPF_FOURCC) != 0 {
        return Ok(match fcc {
            x if x == fourcc(b'D', b'X', b'T', b'1') => (
                DXGI_FORMAT_BC1_UNORM,
                GUID_WICPixelFormat32bppPBGRA,
                32,
                WICDdsAlphaModePremultiplied,
            ),
            x if x == fourcc(b'D', b'X', b'T', b'2') => (
                DXGI_FORMAT_BC2_UNORM,
                GUID_WICPixelFormat32bppPBGRA,
                32,
                WICDdsAlphaModePremultiplied,
            ),
            x if x == fourcc(b'D', b'X', b'T', b'3') => (
                DXGI_FORMAT_BC2_UNORM,
                GUID_WICPixelFormat32bppBGRA,
                32,
                WICDdsAlphaModeUnknown,
            ),
            x if x == fourcc(b'D', b'X', b'T', b'4') => (
                DXGI_FORMAT_BC3_UNORM,
                GUID_WICPixelFormat32bppPBGRA,
                32,
                WICDdsAlphaModePremultiplied,
            ),
            x if x == fourcc(b'D', b'X', b'T', b'5') => (
                DXGI_FORMAT_BC3_UNORM,
                GUID_WICPixelFormat32bppBGRA,
                32,
                WICDdsAlphaModeUnknown,
            ),
            x if x == fourcc(b'B', b'C', b'4', b'U') || x == fourcc(b'A', b'T', b'I', b'1') => (
                DXGI_FORMAT_BC4_UNORM,
                GUID_WICPixelFormat32bppBGRA,
                32,
                WICDdsAlphaModeUnknown,
            ),
            x if x == fourcc(b'B', b'C', b'4', b'S') => (
                DXGI_FORMAT_BC4_SNORM,
                GUID_WICPixelFormat32bppBGRA,
                32,
                WICDdsAlphaModeUnknown,
            ),
            x if x == fourcc(b'B', b'C', b'5', b'U') || x == fourcc(b'A', b'T', b'I', b'2') => (
                DXGI_FORMAT_BC5_UNORM,
                GUID_WICPixelFormat32bppBGRA,
                32,
                WICDdsAlphaModeUnknown,
            ),
            x if x == fourcc(b'B', b'C', b'5', b'S') => (
                DXGI_FORMAT_BC5_SNORM,
                GUID_WICPixelFormat32bppBGRA,
                32,
                WICDdsAlphaModeUnknown,
            ),
            0x24 => (
                DXGI_FORMAT_R16G16B16A16_UNORM,
                GUID_WICPixelFormat64bppRGBA,
                64,
                WICDdsAlphaModeUnknown,
            ),
            0x6F => (
                DXGI_FORMAT_R16_FLOAT,
                GUID_WICPixelFormat16bppGrayHalf,
                16,
                WICDdsAlphaModeUnknown,
            ),
            0x71 => (
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                GUID_WICPixelFormat64bppRGBAHalf,
                64,
                WICDdsAlphaModeUnknown,
            ),
            0x72 => (
                DXGI_FORMAT_R32_FLOAT,
                GUID_WICPixelFormat32bppGrayFloat,
                32,
                WICDdsAlphaModeUnknown,
            ),
            0x74 => (
                DXGI_FORMAT_R32G32B32A32_FLOAT,
                GUID_WICPixelFormat128bppRGBAFloat,
                128,
                WICDdsAlphaModeUnknown,
            ),
            _ => return Err(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT),
        });
    }

    if (flags & DDPF_RGB) != 0 {
        let has_a = (flags & DDPF_ALPHAPIXELS) != 0 && a != 0;
        return Ok(match (bits, r, g, b, if has_a { a } else { 0 }) {
            (32, 0x0000_00FF, 0x0000_FF00, 0x00FF_0000, 0xFF00_0000) => {
                (DXGI_FORMAT_R8G8B8A8_UNORM, GUID_WICPixelFormat32bppRGBA, 32, WICDdsAlphaModeUnknown)
            }
            (32, 0x0000_00FF, 0x0000_FF00, 0x00FF_0000, 0) => {
                (DXGI_FORMAT_UNKNOWN, GUID_WICPixelFormat32bppRGB, 32, WICDdsAlphaModeUnknown)
            }
            (32, 0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000) => {
                (DXGI_FORMAT_B8G8R8A8_UNORM, GUID_WICPixelFormat32bppBGRA, 32, WICDdsAlphaModeUnknown)
            }
            (32, 0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0) => {
                (DXGI_FORMAT_B8G8R8X8_UNORM, GUID_WICPixelFormat32bppBGR, 32, WICDdsAlphaModeUnknown)
            }
            (24, 0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0) => {
                (DXGI_FORMAT_UNKNOWN, GUID_WICPixelFormat24bppBGR, 24, WICDdsAlphaModeUnknown)
            }
            (24, 0x0000_00FF, 0x0000_FF00, 0x00FF_0000, 0) => {
                (DXGI_FORMAT_UNKNOWN, GUID_WICPixelFormat24bppRGB, 24, WICDdsAlphaModeUnknown)
            }
            (16, 0xF800, 0x07E0, 0x001F, 0) => {
                (DXGI_FORMAT_B5G6R5_UNORM, GUID_WICPixelFormat16bppBGR565, 16, WICDdsAlphaModeUnknown)
            }
            (16, 0x7C00, 0x03E0, 0x001F, 0) => {
                (DXGI_FORMAT_UNKNOWN, GUID_WICPixelFormat16bppBGR555, 16, WICDdsAlphaModeUnknown)
            }
            (16, 0x7C00, 0x03E0, 0x001F, 0x8000) => {
                (DXGI_FORMAT_B5G5R5A1_UNORM, GUID_WICPixelFormat16bppBGRA5551, 16, WICDdsAlphaModeUnknown)
            }
            _ => return Err(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT),
        });
    }

    if (flags & DDPF_LUMINANCE) != 0 {
        return Ok(match bits {
            8 => (DXGI_FORMAT_R8_UNORM, GUID_WICPixelFormat8bppGray, 8, WICDdsAlphaModeUnknown),
            16 => (DXGI_FORMAT_R16_UNORM, GUID_WICPixelFormat16bppGray, 16, WICDdsAlphaModeUnknown),
            _ => return Err(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT),
        });
    }

    if (flags & DDPF_ALPHA) != 0 && bits == 8 {
        return Ok((DXGI_FORMAT_A8_UNORM, GUID_WICPixelFormat8bppAlpha, 8, WICDdsAlphaModeUnknown));
    }

    Err(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT)
}

// ============================================================================
// JPEG / GIF / TIFF Platform Codec (Apple ImageIO on macOS & iOS + Fallback)
// ============================================================================

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod platform_imageio {
    use super::*;
    use std::ffi::c_void;

    struct CfGuard(*const c_void);
    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }
    struct CgColorSpaceGuard(*mut c_void);
    impl Drop for CgColorSpaceGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGColorSpaceRelease(self.0) };
            }
        }
    }
    struct CgDataProviderGuard(*mut c_void);
    impl Drop for CgDataProviderGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGDataProviderRelease(self.0) };
            }
        }
    }
    struct CgImageGuard(*mut c_void);
    impl Drop for CgImageGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGImageRelease(self.0) };
            }
        }
    }
    struct CgContextGuard(*mut c_void);
    impl Drop for CgContextGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CGContextRelease(self.0) };
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const c_void);
        fn CFDataCreate(alloc: *const c_void, bytes: *const u8, len: isize) -> *const c_void;
        fn CFDataCreateMutable(alloc: *const c_void, cap: isize) -> *mut c_void;
        fn CFDataGetLength(data: *const c_void) -> isize;
        fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            s: *const std::ffi::c_char,
            enc: u32,
        ) -> *const c_void;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceRelease(cs: *mut c_void);
        fn CGDataProviderCreateWithCFData(data: *const c_void) -> *mut c_void;
        fn CGDataProviderRelease(p: *mut c_void);
        fn CGImageCreate(
            width: usize,
            height: usize,
            bits_per_component: usize,
            bits_per_pixel: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
            provider: *mut c_void,
            decode: *const f64,
            should_interpolate: bool,
            intent: i32,
        ) -> *mut c_void;
        fn CGImageRelease(img: *mut c_void);
        fn CGImageGetWidth(img: *mut c_void) -> usize;
        fn CGImageGetHeight(img: *mut c_void) -> usize;
        fn CGImageGetAlphaInfo(img: *mut c_void) -> u32;
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
        ) -> *mut c_void;
        fn CGContextDrawImage(c: *mut c_void, rect: CGRect, image: *mut c_void);
        fn CGContextRelease(c: *mut c_void);
    }

    #[link(name = "ImageIO", kind = "framework")]
    extern "C" {
        fn CGImageSourceCreateWithData(data: *const c_void, opts: *const c_void) -> *mut c_void;
        fn CGImageSourceGetCount(isrc: *mut c_void) -> usize;
        fn CGImageSourceCreateImageAtIndex(
            isrc: *mut c_void,
            index: usize,
            opts: *const c_void,
        ) -> *mut c_void;
        fn CGImageDestinationCreateWithData(
            data: *mut c_void,
            ty: *const c_void,
            count: usize,
            opts: *const c_void,
        ) -> *mut c_void;
        fn CGImageDestinationAddImage(dest: *mut c_void, img: *mut c_void, props: *const c_void);
        fn CGImageDestinationFinalize(dest: *mut c_void) -> bool;
    }

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CG_IMAGE_ALPHA_NONE: u32 = 0;
    const K_CG_IMAGE_ALPHA_PREMULTIPLIED_FIRST: u32 = 2;
    const K_CG_IMAGE_ALPHA_NONE_SKIP_LAST: u32 = 5;
    const K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST: u32 = 6;
    const K_CG_BITMAP_BYTE_ORDER_32_LITTLE: u32 = 2 << 12;

    pub fn decode(container: &Guid, bytes: &[u8]) -> Result<DecodedImage, HRESULT> {
        if bytes.is_empty() {
            return Err(WINCODEC_ERR_BADSTREAMDATA);
        }
        unsafe {
            let cf_data = CfGuard(CFDataCreate(
                std::ptr::null(),
                bytes.as_ptr(),
                bytes.len() as isize,
            ));
            if cf_data.0.is_null() {
                return Err(E_OUTOFMEMORY);
            }
            let src = CfGuard(CGImageSourceCreateWithData(cf_data.0, std::ptr::null()) as *const c_void);
            if src.0.is_null() {
                return Err(WINCODEC_ERR_BADIMAGE);
            }
            let count = CGImageSourceGetCount(src.0 as *mut c_void);
            if count == 0 {
                return Err(WINCODEC_ERR_BADIMAGE);
            }
            let cs = CgColorSpaceGuard(CGColorSpaceCreateDeviceRGB());
            if cs.0.is_null() {
                return Err(E_FAIL);
            }

            let mut frames = Vec::with_capacity(count);
            for i in 0..count {
                let cg_img = CgImageGuard(CGImageSourceCreateImageAtIndex(
                    src.0 as *mut c_void,
                    i,
                    std::ptr::null(),
                ));
                if cg_img.0.is_null() {
                    return Err(WINCODEC_ERR_BADIMAGE);
                }
                let w_sz = CGImageGetWidth(cg_img.0);
                let h_sz = CGImageGetHeight(cg_img.0);
                if w_sz == 0
                    || h_sz == 0
                    || w_sz > MAX_IMAGE_DIM as usize
                    || h_sz > MAX_IMAGE_DIM as usize
                {
                    return Err(WINCODEC_ERR_IMAGESIZEOUTOFRANGE);
                }
                let stride = w_sz.checked_mul(4).ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
                let total = stride.checked_mul(h_sz).ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?;
                if total > MAX_IMAGE_BYTES {
                    return Err(WINCODEC_ERR_IMAGESIZEOUTOFRANGE);
                }

                let mut bgra = vec![0u8; total];
                let ctx = CgContextGuard(CGBitmapContextCreate(
                    bgra.as_mut_ptr() as *mut c_void,
                    w_sz,
                    h_sz,
                    8,
                    stride,
                    cs.0,
                    K_CG_BITMAP_BYTE_ORDER_32_LITTLE | K_CG_IMAGE_ALPHA_PREMULTIPLIED_FIRST,
                ));
                if ctx.0.is_null() {
                    return Err(E_FAIL);
                }
                let rect = CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: CGSize {
                        width: w_sz as f64,
                        height: h_sz as f64,
                    },
                };
                CGContextDrawImage(ctx.0, rect, cg_img.0);
                drop(ctx);

                let alpha_info = CGImageGetAlphaInfo(cg_img.0);
                let has_alpha = !matches!(
                    alpha_info,
                    K_CG_IMAGE_ALPHA_NONE
                        | K_CG_IMAGE_ALPHA_NONE_SKIP_LAST
                        | K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST
                );

                if *container == GUID_ContainerFormatJpeg {
                    // Windows WIC JPEG decoder outputs 24bppBGR.
                    let bgr_stride = w_sz * 3;
                    let mut bgr = Vec::with_capacity(bgr_stride * h_sz);
                    for px in bgra.chunks_exact(4) {
                        bgr.push(px[0]);
                        bgr.push(px[1]);
                        bgr.push(px[2]);
                    }
                    frames.push(DecodedFrame {
                        width: w_sz as u32,
                        height: h_sz as u32,
                        pixel_format: GUID_WICPixelFormat24bppBGR,
                        bpp: 24,
                        stride: bgr_stride as u32,
                        dpi_x: 96.0,
                        dpi_y: 96.0,
                        pixels: bgr,
                        palette: Vec::new(),
                        icc_profile: None,
                        dds_meta: None,
                    });
                } else {
                    if has_alpha {
                        // Unpremultiply BGRA for straight 32bppBGRA.
                        for px in bgra.chunks_exact_mut(4) {
                            let a = px[3] as u32;
                            if a == 0 {
                                px[0] = 0;
                                px[1] = 0;
                                px[2] = 0;
                            } else if a < 255 {
                                px[0] = ((px[0] as u32 * 255 + a / 2) / a).min(255) as u8;
                                px[1] = ((px[1] as u32 * 255 + a / 2) / a).min(255) as u8;
                                px[2] = ((px[2] as u32 * 255 + a / 2) / a).min(255) as u8;
                            }
                        }
                    } else {
                        for px in bgra.chunks_exact_mut(4) {
                            px[3] = 0xFF;
                        }
                    }
                    frames.push(DecodedFrame {
                        width: w_sz as u32,
                        height: h_sz as u32,
                        pixel_format: GUID_WICPixelFormat32bppBGRA,
                        bpp: 32,
                        stride: stride as u32,
                        dpi_x: 96.0,
                        dpi_y: 96.0,
                        pixels: bgra,
                        palette: Vec::new(),
                        icc_profile: None,
                        dds_meta: None,
                    });
                }
            }

            let decoder_clsid = if *container == GUID_ContainerFormatJpeg {
                CLSID_WICJpegDecoder
            } else if *container == GUID_ContainerFormatGif {
                CLSID_WICGifDecoder
            } else {
                CLSID_WICTiffDecoder
            };

            Ok(DecodedImage {
                container_format: *container,
                decoder_clsid,
                frames,
                dds_params: None,
            })
        }
    }

    pub fn encode_jpeg(
        width: u32,
        height: u32,
        pixel_format: &Guid,
        stride: u32,
        pixels: &[u8],
    ) -> Result<Vec<u8>, HRESULT> {
        if width == 0 || height == 0 {
            return Err(E_INVALIDARG);
        }
        let w = width as usize;
        let h = height as usize;
        let rgba_stride = w * 4;
        let mut rgba = vec![0u8; rgba_stride * h];
        super::super::convert::convert_buffer(
            pixel_format,
            pixels,
            stride,
            &[],
            &GUID_WICPixelFormat32bppRGBA,
            &mut rgba,
            rgba_stride as u32,
            &[],
            width,
            height,
            0.0,
        )?;

        unsafe {
            let cf_in = CfGuard(CFDataCreate(
                std::ptr::null(),
                rgba.as_ptr(),
                rgba.len() as isize,
            ));
            if cf_in.0.is_null() {
                return Err(E_OUTOFMEMORY);
            }
            let provider = CgDataProviderGuard(CGDataProviderCreateWithCFData(cf_in.0));
            if provider.0.is_null() {
                return Err(E_FAIL);
            }
            let cs = CgColorSpaceGuard(CGColorSpaceCreateDeviceRGB());
            if cs.0.is_null() {
                return Err(E_FAIL);
            }
            let cg_img = CgImageGuard(CGImageCreate(
                w,
                h,
                8,
                32,
                rgba_stride,
                cs.0,
                K_CG_IMAGE_ALPHA_NONE_SKIP_LAST,
                provider.0,
                std::ptr::null(),
                false,
                0,
            ));
            if cg_img.0.is_null() {
                return Err(E_FAIL);
            }
            let out_data = CfGuard(CFDataCreateMutable(std::ptr::null(), 0) as *const c_void);
            if out_data.0.is_null() {
                return Err(E_OUTOFMEMORY);
            }
            let uti = CfGuard(CFStringCreateWithCString(
                std::ptr::null(),
                b"public.jpeg\0".as_ptr() as *const std::ffi::c_char,
                K_CF_STRING_ENCODING_UTF8,
            ));
            if uti.0.is_null() {
                return Err(E_FAIL);
            }
            let dest = CfGuard(CGImageDestinationCreateWithData(
                out_data.0 as *mut c_void,
                uti.0,
                1,
                std::ptr::null(),
            ) as *const c_void);
            if dest.0.is_null() {
                return Err(E_FAIL);
            }
            CGImageDestinationAddImage(dest.0 as *mut c_void, cg_img.0, std::ptr::null());
            if !CGImageDestinationFinalize(dest.0 as *mut c_void) {
                return Err(E_FAIL);
            }
            let len = CFDataGetLength(out_data.0) as usize;
            let ptr = CFDataGetBytePtr(out_data.0);
            if ptr.is_null() || len == 0 {
                return Err(E_FAIL);
            }
            Ok(std::slice::from_raw_parts(ptr, len).to_vec())
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod platform_imageio {
    use super::*;

    pub fn decode(_container: &Guid, _bytes: &[u8]) -> Result<DecodedImage, HRESULT> {
        Err(WINCODEC_ERR_COMPONENTNOTFOUND)
    }

    pub fn encode_jpeg(
        _width: u32,
        _height: u32,
        _pixel_format: &Guid,
        _stride: u32,
        _pixels: &[u8],
    ) -> Result<Vec<u8>, HRESULT> {
        Err(E_NOTIMPL)
    }
}

pub fn decode_via_platform_imageio(
    container: &Guid,
    data: &[u8],
) -> Result<DecodedImage, HRESULT> {
    platform_imageio::decode(container, data)
}

pub fn encode_jpeg(
    width: u32,
    height: u32,
    pixel_format: &Guid,
    stride: u32,
    pixels: &[u8],
) -> Result<Vec<u8>, HRESULT> {
    platform_imageio::encode_jpeg(width, height, pixel_format, stride, pixels)
}

#[cfg(test)]
mod indexed_png_tests {
    use super::*;

    #[test]
    fn png_word_samples_survive_padding_and_reject_incomplete_rows() {
        for (format, packed, kind) in [
            (GUID_WICPixelFormat48bppRGB, 6usize, 2),
            (GUID_WICPixelFormat64bppRGBA, 8, 6),
        ] {
            let stride = packed + 2;
            let source = [
                0xabu8, 0x12, 0xcd, 0x34, 0xef, 0x56, 0x78, 0x90,
                0xfe, 0xed, 0x89, 0xab, 0x67, 0x45, 0x01, 0x23, 0x40, 0x30,
            ];
            let bytes = &source[..packed + stride];
            let encode = |step, src: &[u8]| encode_png(1, 2, &format, step, src, &[], 72., 120.);
            assert_eq!(encode((packed - 1) as u32, bytes), Err(E_INVALIDARG));
            assert_eq!(encode(stride as u32, &bytes[..bytes.len() - 1]), Err(E_INVALIDARG));
            let data = encode(stride as u32, bytes).unwrap();
            assert_eq!(&data[24..26], &[16, kind]);
            let frame = decode_png(&data).unwrap().frames.pop().unwrap();
            assert_eq!(frame.pixel_format, format);
            assert_eq!(frame.stride as usize, packed);
            assert_eq!(&frame.pixels[..packed], &bytes[..packed]);
            assert_eq!(&frame.pixels[packed..], &bytes[stride..]);
        }
    }

    #[test]
    fn packed_png_keeps_row_order_palette_and_partial_byte() {
        for (format, depth, width) in [
            (GUID_WICPixelFormat1bppIndexed, 1u32, 9),
            (GUID_WICPixelFormat2bppIndexed, 2, 5),
            (GUID_WICPixelFormat4bppIndexed, 4, 3),
            (GUID_WICPixelFormat8bppIndexed, 8, 2),
        ] {
            let mut colors = vec![0xff12_3456; 256];
            colors[1] = 0x8065_4321;
            // Two packed bytes per row. Neither the intervening two bytes of
            // padding nor the missing final padding are part of the PNG.
            let pixels = [0x01, 0x80, 0xde, 0xad, 0xff, 0];
            let data = encode_png(width, 2, &format, 4, &pixels, &colors, 144.0, 120.0).unwrap();
            assert_eq!(&data[24..26], &[depth as u8, 3]);
            let trns = data.windows(4).position(|s| s == b"tRNS").unwrap();
            assert_eq!(&data[trns - 4..trns], &2u32.to_be_bytes());
            let image = decode_png(&data).unwrap();
            let frame = &image.frames[0];
            assert_eq!(frame.pixel_format, format);
            assert_eq!((frame.bpp, frame.stride), (depth, 2));
            assert_eq!(frame.pixels, [0x01, 0x80, 0xff, 0]);
            assert_eq!(frame.palette, &colors[..1 << depth]);
            assert!((frame.dpi_x - 144.0).abs() < 0.02);
            assert!((frame.dpi_y - 120.0).abs() < 0.02);
        }
    }

    #[test]
    fn packed_png_rejects_short_rows_truncated_buffers_and_missing_colors() {
        let format = GUID_WICPixelFormat4bppIndexed;
        let colors = [0xff00_0000, 0xffff_ffff];
        let encode = |stride, pixels: &[u8], palette: &[u32]| {
            encode_png(3, 2, &format, stride, pixels, palette, 96.0, 96.0)
        };
        assert_eq!(encode(1, &[0; 4], &colors), Err(E_INVALIDARG));
        assert_eq!(encode(4, &[0; 5], &colors), Err(E_INVALIDARG));
        assert_eq!(
            encode(2, &[0; 4], &[]),
            Err(WINCODEC_ERR_PALETTEUNAVAILABLE)
        );
        assert_eq!(
            encode(2, &[0, 0, 0x10, 0x20], &colors),
            Err(WINCODEC_ERR_BADIMAGE)
        );
        // The unused low nibble is outside the declared width.
        assert!(encode(2, &[0, 0x0f, 0x10, 0x1f], &colors).is_ok());
    }
}
