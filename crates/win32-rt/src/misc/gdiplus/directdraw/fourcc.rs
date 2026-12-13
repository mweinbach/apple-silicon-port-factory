//! DirectDraw 7 FOURCC snapshots. See Wine 12.0-rc2 include/ddraw.h,
//! dlls/ddraw/utils.c, and Microsoft's Recommended 8-Bit YUV Formats for
//! Video Rendering. Copyright (C) 1997-2000 Marcus Meissner, 1998-2000
//! Lionel Ulmer, 2000-2001 TransGaming Technologies Inc. and Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::d3dx9_43::{
    dxt::dxt_pixel,
    image::{D3DFMT_DXT1, D3DFMT_DXT2, D3DFMT_DXT3, D3DFMT_DXT4, D3DFMT_DXT5},
};
use crate::misc::iyuv_32::yuv_to_rgb_bt601;

const YUY2: u32 = u32::from_le_bytes(*b"YUY2");
const UYVY: u32 = u32::from_le_bytes(*b"UYVY");
const YVYU: u32 = u32::from_le_bytes(*b"YVYU");
const AYUV: u32 = u32::from_le_bytes(*b"AYUV");
const NV12: u32 = u32::from_le_bytes(*b"NV12");
const YV12: u32 = u32::from_le_bytes(*b"YV12");
const I420: u32 = u32::from_le_bytes(*b"I420");
const IYUV: u32 = u32::from_le_bytes(*b"IYUV");
const DDPF_YUV: u32 = 0x200;

fn yuv(y: u8, u: u8, v: u8, a: u8) -> [u8; 4] {
    let (r, g, b) = yuv_to_rgb_bt601(y, u, v);
    [b, g, r, a]
}

fn allocate(n: usize) -> Result<Vec<u8>, GpStatus> {
    if n > MAX_OWNED_BYTES {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let mut data = Vec::new();
    data.try_reserve_exact(n)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    data.resize(n, 0u8);
    Ok(data)
}

// A pitched RGB allocation alone does not prove that chroma planes
// follow the last row. Only accept a declared tightly packed plane span.
fn planar(code: u32, w: usize, h: usize, input: &[u8], out: &mut [u8]) {
    let (luma, chroma) = input.split_at(w * h);
    let plane = w * h / 4;
    for (i, pixel) in out.chunks_exact_mut(4).enumerate() {
        let c = (i / w / 2) * (w / 2) + (i % w) / 2;
        let (u, v) = match code {
            NV12 => (chroma[c * 2], chroma[c * 2 + 1]),
            YV12 => (chroma[plane + c], chroma[c]),
            _ => (chroma[c], chroma[plane + c]),
        };
        pixel.copy_from_slice(&yuv(luma[i], u, v, 255));
    }
}

fn packed(code: u32, input: &[u8], out: &mut [u8]) {
    if code == AYUV {
        for (sample, pixel) in input.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
            // Little-endian AYUV DWORDs are V, U, Y, A bytes.
            pixel.copy_from_slice(&yuv(sample[2], sample[1], sample[0], sample[3]));
        }
        return;
    }
    for (pair, pixels) in input.chunks_exact(4).zip(out.chunks_exact_mut(8)) {
        let (y0, y1, u, v) = match code {
            UYVY => (pair[1], pair[3], pair[0], pair[2]),
            YVYU => (pair[0], pair[2], pair[3], pair[1]),
            _ => (pair[0], pair[2], pair[1], pair[3]),
        };
        pixels[..4].copy_from_slice(&yuv(y0, u, v, 255));
        pixels[4..].copy_from_slice(&yuv(y1, u, v, 255));
    }
}

// The last block column and row may cover only part of a 4x4 tile.
fn blocks(code: u32, w: usize, input: &[u8], out: &mut [u8]) {
    let block_size = if code == D3DFMT_DXT1 { 8 } else { 16 };
    for (by, row) in out.chunks_exact_mut(w * 4).enumerate() {
        for (block, span) in input.chunks_exact(block_size).zip(row.chunks_mut(16)) {
            for (bx, pixel) in span.chunks_exact_mut(4).enumerate() {
                let [r, g, b, a] = dxt_pixel(code, block, by * 4 + bx)
                    .map(|component| (component.clamp(0., 1.) * 255.).round() as u8);
                pixel.copy_from_slice(&[b, g, r, a]);
            }
        }
    }
}

pub(super) fn copy(desc: &DDSURFACEDESC2) -> Result<GpImageObj, GpStatus> {
    let p = desc.pixel_format;
    let code = p.four_cc;
    let (w, h) = (desc.width as usize, desc.height as usize);
    // The caller validated nonzero dimensions up to MAX_IMAGE_DIM.
    let pixels = w.checked_mul(h).ok_or(STATUS_OUT_OF_MEMORY)?;
    let size = pixels
        .checked_mul(4)
        .filter(|&n| n <= MAX_OWNED_BYTES)
        .ok_or(STATUS_OUT_OF_MEMORY)?;
    let linear = match desc.flags & (DDSD_LINEARSIZE | DDSD_PITCH) {
        DDSD_LINEARSIZE => true,
        DDSD_PITCH => false,
        _ => return Err(STATUS_INVALID_PARAMETER),
    };
    let dxt = matches!(
        code,
        D3DFMT_DXT1 | D3DFMT_DXT2 | D3DFMT_DXT3 | D3DFMT_DXT4 | D3DFMT_DXT5
    );
    let planes = matches!(code, NV12 | YV12 | I420 | IYUV);
    let (bits, row_bytes, rows, allowed) = match code {
        YUY2 | UYVY | YVYU if w % 2 == 0 => (16, w * 2, h, DDPF_YUV),
        AYUV => (32, w * 4, h, DDPF_YUV | DDPF_ALPHAPIXELS),
        NV12 | YV12 | I420 | IYUV if w % 2 == 0 && h % 2 == 0 && linear => {
            (12, pixels + pixels / 2, 1, DDPF_YUV)
        }
        D3DFMT_DXT1 => (4, w.div_ceil(4) * 8, h.div_ceil(4), DDPF_ALPHAPIXELS),
        D3DFMT_DXT2 | D3DFMT_DXT4 => (
            8,
            w.div_ceil(4) * 16,
            h.div_ceil(4),
            DDPF_ALPHAPIXELS | DDPF_ALPHAPREMULT,
        ),
        D3DFMT_DXT3 | D3DFMT_DXT5 => (8, w.div_ceil(4) * 16, h.div_ceil(4), DDPF_ALPHAPIXELS),
        YUY2 | UYVY | YVYU | NV12 | YV12 | I420 | IYUV => return Err(STATUS_INVALID_PARAMETER),
        _ => {
            log::warn!("gdiplus.dll!GdipCreateBitmapFromDirectDrawSurface unsupported FOURCC {code:#x} (flags={:#x})",p.flags);
            return Err(STATUS_NOT_IMPLEMENTED);
        }
    };
    // For FOURCC data, dwRGBBitCount may be zero. Reject contradictory
    // nonzero declarations instead of guessing which layout the driver used.
    if (p.rgb_bit_count != 0 && p.rgb_bit_count != bits) || p.flags & !(allowed | DDPF_FOURCC) != 0
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let pitch = if linear {
        let total = row_bytes.checked_mul(rows).ok_or(STATUS_OUT_OF_MEMORY)?;
        if desc.pitch_or_linear_size <= 0 || desc.pitch_or_linear_size as usize != total {
            return Err(STATUS_INVALID_PARAMETER);
        }
        row_bytes as isize
    } else {
        desc.pitch_or_linear_size as isize
    };
    let addr = desc.surface as usize;
    let span = pixels::bounds(addr, pitch, rows as u32, row_bytes)
        .ok_or(STATUS_INVALID_PARAMETER)?
        .1;
    if span > MAX_SURFACE_BYTES {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    if !pixels::rows(addr, pitch, rows as u32, row_bytes, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut bytes = allocate(size)?;
    let mut src = allocate(row_bytes)?;
    let stride = w * 4;
    let group = if dxt {
        4
    } else if planes {
        h
    } else {
        1
    };
    for (i, out) in bytes.chunks_mut(group * stride).enumerate() {
        let row = addr
            .checked_add_signed((i as isize) * pitch)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        if !crate::crash::safe_read(row as u64, &mut src) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if dxt {
            blocks(code, w, &src, out);
        } else if planes {
            planar(code, w, h, &src, out);
        } else {
            packed(code, &src, out);
        }
    }
    let format = if dxt || code == AYUV {
        PIXEL_FORMAT_32BPP_ARGB
    } else {
        PIXEL_FORMAT_32BPP_RGB
    };
    Ok(GpImageObj::new(
        desc.width,
        desc.height,
        format,
        IMAGE_FORMAT_MEMORY_BMP,
        PixelBacking::Owned { bytes, stride },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(code: u32, width: u32, height: u32, bytes: &mut [u8]) -> DDSURFACEDESC2 {
        DDSURFACEDESC2 {
            flags: 0x1006 | DDSD_LINEARSIZE,
            width,
            height,
            pitch_or_linear_size: bytes.len() as i32,
            surface: bytes.as_mut_ptr().cast(),
            pixel_format: DDPIXELFORMAT {
                size: 32,
                flags: DDPF_FOURCC,
                four_cc: code,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn packed_video_honors_chroma_order_alpha_and_signed_pitch() {
        for (code, white_black, red) in [
            (YUY2, [235, 128, 16, 128], [81, 90, 81, 240]),
            (UYVY, [128, 235, 128, 16], [90, 81, 240, 81]),
            (YVYU, [235, 128, 16, 128], [81, 240, 81, 90]),
        ] {
            let mut bytes = [0xa5u8; 14];
            bytes[1..5].copy_from_slice(&red);
            bytes[9..13].copy_from_slice(&white_black);
            let mut d = desc(code, 2, 2, &mut bytes[9..]);
            d.flags = 0x1006 | DDSD_PITCH;
            d.pitch_or_linear_size = -8;
            let image = copy_pixels(&d).unwrap();
            assert_eq!(read_pixel_argb(&image, 0, 0), Some(0xffffffff));
            assert_eq!(read_pixel_argb(&image, 1, 0), Some(0xff000000));
            assert_eq!(read_pixel_argb(&image, 0, 1), Some(0xffff0000));
            assert_eq!(read_pixel_argb(&image, 1, 1), Some(0xffff0000));
            d.pitch_or_linear_size = -3;
            assert_eq!(copy_pixels(&d).err(), Some(STATUS_INVALID_PARAMETER));
            d.width = 1;
            assert_eq!(copy_pixels(&d).err(), Some(STATUS_INVALID_PARAMETER));
        }
        let mut bytes = [240, 90, 81, 73, 128, 128, 235, 0];
        let d = desc(AYUV, 2, 1, &mut bytes);
        let image = copy_pixels(&d).unwrap();
        assert_eq!(read_pixel_argb(&image, 0, 0), Some(0x49ff0000));
        assert_eq!(read_pixel_argb(&image, 1, 0), Some(0x00ffffff));
    }

    #[test]
    fn planar_chroma_requires_an_exact_span_and_even_dimensions() {
        for (code, uv) in [
            (NV12, [90, 240, 128, 128]),
            (YV12, [240, 128, 90, 128]),
            (I420, [90, 128, 240, 128]),
            (IYUV, [90, 128, 240, 128]),
        ] {
            let mut bytes = [81, 81, 16, 235, 81, 81, 235, 16, 0, 0, 0, 0];
            bytes[8..].copy_from_slice(&uv);
            let mut d = desc(code, 4, 2, &mut bytes);
            let image = copy_pixels(&d).unwrap();
            for y in 0..2 {
                assert_eq!(read_pixel_argb(&image, 0, y), Some(0xffff0000));
                assert_eq!(read_pixel_argb(&image, 1, y), Some(0xffff0000));
                assert_eq!(read_pixel_argb(&image, 2 + y, y), Some(0xff000000));
                assert_eq!(read_pixel_argb(&image, 3 - y, y), Some(0xffffffff));
            }
            for (flags, width, height, span) in [
                (DDSD_PITCH, 4, 2, 4),
                (DDSD_LINEARSIZE, 4, 2, 11),
                (DDSD_LINEARSIZE, 4, 2, 13),
                (DDSD_LINEARSIZE, 3, 2, 9),
                (DDSD_LINEARSIZE, 4, 1, 6),
            ] {
                d.flags = 0x1006 | flags;
                d.width = width;
                d.height = height;
                d.pitch_or_linear_size = span;
                assert_eq!(copy_pixels(&d).err(), Some(STATUS_INVALID_PARAMETER));
            }
        }
    }

    #[test]
    fn dxt_edges_preserve_transparency_and_check_every_block_row() {
        let mut bytes = [0u8; 32];
        for (block, color) in bytes
            .chunks_exact_mut(8)
            .zip([0xf800u16, 0x07e0, 0x001f, 0])
        {
            block[..2].copy_from_slice(&color.to_le_bytes());
        }
        bytes[28] = 3;
        let mut d = desc(D3DFMT_DXT1, 5, 5, &mut bytes);
        let image = copy_pixels(&d).unwrap();
        for (x, y, argb) in [
            (3, 3, 0xffff0000),
            (4, 3, 0xff00ff00),
            (0, 4, 0xff0000ff),
            (4, 4, 0),
        ] {
            assert_eq!(read_pixel_argb(&image, x, y), Some(argb));
        }
        d.pitch_or_linear_size = 31;
        assert_eq!(copy_pixels(&d).err(), Some(STATUS_INVALID_PARAMETER));
        d.flags = 0x1006 | DDSD_PITCH;
        d.pitch_or_linear_size = 15;
        assert_eq!(copy_pixels(&d).err(), Some(STATUS_INVALID_PARAMETER));
        d.pitch_or_linear_size = 16;
        assert_eq!(
            read_pixel_argb(&copy_pixels(&d).unwrap(), 4, 3),
            Some(0xff00ff00)
        );
        d.flags |= DDSD_LINEARSIZE;
        assert_eq!(copy_pixels(&d).err(), Some(STATUS_INVALID_PARAMETER));
        d.flags = 0x1006 | DDSD_PITCH;
        d.pitch_or_linear_size = i32::MAX;
        assert_eq!(copy_pixels(&d).err(), Some(STATUS_OUT_OF_MEMORY));
    }

    #[test]
    fn explicit_and_interpolated_alpha_unpremultiply_only_dxt2_and_dxt4() {
        for (code, premul) in [
            (D3DFMT_DXT2, true),
            (D3DFMT_DXT3, false),
            (D3DFMT_DXT4, true),
            (D3DFMT_DXT5, false),
        ] {
            let mut bytes = [0u8; 16];
            bytes[0] = 0x88;
            bytes[8..10].copy_from_slice(&0x4000u16.to_le_bytes());
            let d = desc(code, 1, 1, &mut bytes);
            let image = copy_pixels(&d).unwrap();
            let expected = if premul { 0x887b0000 } else { 0x88420000 };
            assert_eq!(read_pixel_argb(&image, 0, 0), Some(expected));
        }
    }
}
