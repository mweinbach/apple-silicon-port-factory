// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{surface.c,volume.c,texture.c,
// d3dx_helpers.c,d3dx_helpers.h,util.c,tests/surface.c,tests/texture.c}.
// Copyright (C) 2009-2010 Tony Wasserka, 2010 Christian Costa, Owen Rudge
// and Matteo Bruni for CodeWeavers, 2012 Józef Kucia, 2025 Connor McAdams
// for CodeWeavers. See LICENSE-LGPL-2.1.
//! In-memory D3DX9 image saves. CPU locks are released before encoding
//! or publishing the ID3DXBuffer. DDS retains every face, mip and slice.
//! Other containers store the top level of +X and the first volume slice.

use super::filter;
use super::image::*;
use super::requirements::{Channel, Format, Kind};
use super::surface_load::{
    check, color_masks, dds_format, encode_pairs, read_surface, read_surface_checked, run, storage,
    Hr, Layout, Palette, Pixels, Region, Transfer, MAX_BYTES, NONE,
};
use super::volume_load::read_volume;
use crate::misc::windowscodecs as wic;
use crate::types::{E_NOTIMPL, E_OUTOFMEMORY, HRESULT};
use crate::user32::RECT;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};

type Colors = [[u8; 4]; 256];

pub(super) fn validate_file_format(format: u32) -> Hr<()> {
    match format {
        D3DXIFF_BMP | D3DXIFF_DIB | D3DXIFF_JPG | D3DXIFF_PNG | D3DXIFF_DDS | D3DXIFF_TGA
        | D3DXIFF_PPM | D3DXIFF_HDR | D3DXIFF_PFM => Ok(()),
        _ => Err(D3DERR_INVALIDCALL),
    }
}

// Run format checks before a potentially expensive surface lock. A
// texture or volume snapshot also passes through here in save_pixels.
fn validate_source(file: u32, format: Format, palette: Palette) -> Hr<()> {
    if format.rgb == Channel::Index && palette.is_null() {
        // Wine's d3dx9_36/surface.c has no verifiable default palette.
        // An index alone cannot determine RGB, including for DDS saves.
        log::warn!("D3DXSaveToFileInMemory requires a palette for indexed D3DFORMAT {:#x}, file format {file}",format.code);
        return Err(E_NOTIMPL);
    }
    if file == D3DXIFF_DDS {
        return Ok(());
    }
    if matches!(format.rgb, Channel::Snorm | Channel::Hilo)
        || (format.code == D3DFMT_A8 && matches!(file, D3DXIFF_JPG | D3DXIFF_PPM))
    {
        return Err(D3DERR_INVALIDCALL);
    }
    if matches!(file, D3DXIFF_BMP | D3DXIFF_DIB) && matches!(format.code, D3DFMT_A8L8 | D3DFMT_L16)
    {
        // Native D3DX retains these 16-bit luminance layouts. A normal
        // RGB BITMAPV4HEADER cannot express their channel replication.
        log::warn!(
            "D3DXSaveToFileInMemory lacks a 16-bit luminance bitmap encoding for D3DFORMAT {:#x}",
            format.code
        );
        return Err(E_NOTIMPL);
    }
    Ok(())
}

unsafe fn read_colors(format: Format, palette: Palette) -> Hr<Colors> {
    if format.rgb != Channel::Index {
        return Ok([[0; 4]; 256]);
    }
    check(palette, size_of::<Colors>(), false)?;
    Ok(palette.cast::<Colors>().read_unaligned())
}

unsafe fn publish(out: *mut *mut c_void, bytes: Vec<u8>) -> Hr<()> {
    if bytes.len() > MAX_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    // A caller-owned callback may have changed the mapping during a lock
    // or release. Validate the output again before allocating a COM object.
    check(out, size_of::<*mut c_void>(), true)?;
    out.write_unaligned(crate::d3d12::blob::new(bytes));
    Ok(())
}

fn put(bytes: &mut [u8], offset: usize, n: u32) {
    bytes[offset..offset + 4].copy_from_slice(&n.to_le_bytes());
}

struct Dds {
    layout: Layout,
    dims: [u32; 3],
    bytes: Vec<u8>,
}

impl Dds {
    fn new(layout: Layout, dims: [u32; 3], levels: u32, cube: bool, colors: Colors) -> Hr<Self> {
        let [width, height, depth] = dims;
        if depth == 0
            || levels == 0
            || levels > max_mip_levels(width, height, depth)
            || (cube && (width != height || depth != 1))
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let pf = dds_format(layout.format);
        let indexed = pf[1] & 0x20 != 0;
        let mut bytes = storage(128 + if indexed { size_of::<Colors>() } else { 0 })?;
        bytes[..4].copy_from_slice(b"DDS ");
        put(&mut bytes, 4, 124);
        let mut flags = 0x1007; // CAPS | HEIGHT | WIDTH | PIXELFORMAT
        let mut caps = 0x1000; // TEXTURE
        let mut caps2 = 0;
        put(&mut bytes, 12, height);
        put(&mut bytes, 16, width);
        if depth > 1 {
            flags |= 0x800000;
            caps2 |= 0x200000;
            put(&mut bytes, 24, depth);
        }
        if levels > 1 {
            flags |= 0x20000;
            caps |= 0x400008;
            put(&mut bytes, 28, levels);
        }
        if cube {
            caps |= 8;
            caps2 |= 0xfe00;
        }
        if pf[1] & 3 != 0 {
            caps |= 2;
        }
        if indexed {
            caps |= 0x100;
            for (dest, rgba) in bytes[128..].chunks_exact_mut(4).zip(colors) {
                dest.copy_from_slice(&rgba);
            }
        }
        put(&mut bytes, 8, flags);
        for (i, word) in pf.into_iter().enumerate() {
            put(&mut bytes, 76 + i * 4, word);
        }
        put(&mut bytes, 108, caps);
        put(&mut bytes, 112, caps2);
        let dds = Self {
            layout,
            dims,
            bytes,
        };
        let mut size = dds.bytes.len();
        for index in 0..levels {
            let level = dds.level_size(index)?;
            size = size
                .checked_add(
                    level
                        .checked_mul(if cube { 6 } else { 1 })
                        .ok_or(E_OUTOFMEMORY)?,
                )
                .filter(|&n| n <= MAX_BYTES)
                .ok_or(E_OUTOFMEMORY)?;
        }
        let mut dds = dds;
        dds.bytes
            .try_reserve_exact(size - dds.bytes.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        Ok(dds)
    }

    fn dimensions(&self, index: u32) -> [usize; 3] {
        self.dims.map(|v| {
            if index == 0 {
                v as usize
            } else {
                (v >> index).max(1) as usize
            }
        })
    }

    fn level_size(&self, index: u32) -> Hr<usize> {
        let [w, h, d] = self.dimensions(index);
        self.layout
            .row(w)
            .checked_mul(h.div_ceil(self.layout.block_h))
            .and_then(|n| n.checked_mul(d))
            .ok_or(E_OUTOFMEMORY)
    }

    fn push(&mut self, index: u32, pixels: Pixels, depth: usize) -> Hr<()> {
        let layout = self.layout;
        let r = pixels.rect;
        if pixels.layout.format.code != layout.format.code
            || [r.width, r.height, depth] != self.dimensions(index)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let size = self.level_size(index)?;
        if r.empty() || layout.aligned(r) {
            if pixels.pitch != layout.row(r.width) || pixels.data.len() != size {
                return Err(D3DERR_INVALIDCALL);
            }
            self.bytes.extend_from_slice(&pixels.data);
            return Ok(());
        }
        // The compact snapshot includes all blocks that touch the crop.
        // For a non-block-aligned origin, decode and rebase the selected
        // texels into complete new DDS rows. Work one strip at a time to
        // avoid an intermediate RGBA image for an entire volume.
        let rows = (r.y % layout.block_h + r.height).div_ceil(layout.block_h);
        if pixels.pitch != layout.row(r.x % layout.block_w + r.width)
            || pixels
                .pitch
                .checked_mul(rows)
                .and_then(|n| n.checked_mul(depth))
                != Some(pixels.data.len())
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let transfer = Transfer::new(
            &pixels,
            Layout::get(D3DFMT_A8B8G8R8)?.format,
            [[0; 4]; 256],
            NONE,
            0,
        )?;
        let start = self.bytes.len();
        const STRIP_WIDTH: usize = 4096;
        let mut rgba = storage(r.width.min(STRIP_WIDTH) * r.height.min(layout.block_h) * 4)?;
        for slice in 0..depth {
            for y in (0..r.height).step_by(layout.block_h) {
                let height = (r.height - y).min(layout.block_h);
                for x in (0..r.width).step_by(STRIP_WIDTH) {
                    let width = (r.width - x).min(STRIP_WIDTH);
                    let strip = &mut rgba[..width * height * 4];
                    for (i, pixel) in strip.chunks_exact_mut(4).enumerate() {
                        let sy = slice * rows * layout.block_h + y + i / width;
                        pixel.copy_from_slice(&transfer.point_pixel(x + i % width, sy, 0, 0)[..4]);
                    }
                    let blocks = if layout.block_w == 4 {
                        super::dxt::encode_dxt(layout.format.code, width, height, strip)?
                    } else {
                        let rect = Region {
                            x: 0,
                            y: 0,
                            width,
                            height,
                        };
                        encode_pairs(layout, rect, [width, height], strip, None)?
                    };
                    self.bytes.extend_from_slice(&blocks);
                }
            }
        }
        if self.bytes.len() - start != size {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(())
    }
}

// Native D3DX can retain 16- and 32-bit masked colors that the WIC BMP
// encoder does not offer. Use a BITMAPV4HEADER, little-endian packed
// texels, DWORD-aligned bottom-up rows and the source's channel masks.
fn bitfields(width: u32, height: u32, f: Format, data: &[u8]) -> Hr<Vec<u8>> {
    let row = width as usize * f.bytes;
    if width == 0
        || height == 0
        || !matches!(f.bytes, 2 | 4)
        || f.rgb != Channel::Unorm
        || row.checked_mul(height as usize) != Some(data.len())
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let stride = (row + 3) & !3;
    let payload = stride.checked_mul(height as usize).ok_or(E_OUTOFMEMORY)?;
    let size = payload.checked_add(122).ok_or(E_OUTOFMEMORY)?;
    let mut bmp = storage(size)?;
    bmp[..2].copy_from_slice(b"BM");
    put(&mut bmp, 2, size as u32);
    put(&mut bmp, 10, 122);
    put(&mut bmp, 14, 108);
    put(&mut bmp, 18, width);
    put(&mut bmp, 22, height);
    put(&mut bmp, 26, 1 | ((f.bytes as u32 * 8) << 16));
    put(&mut bmp, 30, 3); // BI_BITFIELDS
    put(&mut bmp, 34, payload as u32);
    put(&mut bmp, 38, 3780);
    put(&mut bmp, 42, 3780);
    for (i, mask) in color_masks(f).into_iter().enumerate() {
        put(&mut bmp, 54 + i * 4, mask);
    }
    put(&mut bmp, 70, 0x73524742); // LCS_sRGB
    for (output, input) in bmp[122..]
        .chunks_exact_mut(stride)
        .zip(data.chunks_exact(row).rev())
    {
        output[..row].copy_from_slice(input);
    }
    Ok(bmp)
}

fn indexed_bmp(pixels: &Pixels, colors: Colors) -> Hr<Vec<u8>> {
    let source = pixels.layout.format.code;
    let width = pixels.rect.width as u32;
    let height = pixels.rect.height as u32;
    let table: [u32; 256] = match source {
        27 => std::array::from_fn(|i| {
            // Expand each R3G3B2 index into the corresponding RGBQUAD.
            let x = i as u32;
            let expand = |v: u32| v << 5 | v << 2 | v >> 1;
            expand(x >> 5) << 16 | expand((x >> 2) & 7) << 8 | ((x & 3) * 85)
        }),
        D3DFMT_L8 => std::array::from_fn(|v| v as u32 * 0x010101),
        _ => colors.map(|[r, g, b, _]| u32::from_le_bytes([b, g, r, 0])),
    };
    let mut indices;
    let data = if source == D3DFMT_A8P8 {
        // BMP has no per-texel alpha for an indexed image.
        indices = storage(width as usize * height as usize)?;
        for (i, pixel) in indices.iter_mut().zip(pixels.data.chunks_exact(2)) {
            *i = pixel[0];
        }
        &indices[..]
    } else {
        &pixels.data[..]
    };
    wic::encode_bmp(
        width,
        height,
        &wic::GUID_WICPixelFormat8bppIndexed,
        width,
        data,
        &table,
        96.,
        96.,
    )
}

fn encode_image(file: u32, pixels: Pixels, colors: Colors) -> Hr<Vec<u8>> {
    let input = pixels.layout.format;
    let width = pixels.rect.width as u32;
    let height = pixels.rect.height as u32;
    if pixels.rect.empty() && file != D3DXIFF_TGA {
        return Err(D3DERR_INVALIDCALL);
    }
    if matches!(file, D3DXIFF_PPM | D3DXIFF_HDR | D3DXIFF_PFM) {
        return super::radiance::encode(file, &pixels, colors);
    }
    if file == D3DXIFF_TGA && (width > u16::MAX as u32 || height > u16::MAX as u32) {
        return Err(D3DERR_INVALIDCALL);
    }
    let color = if input.alpha == Channel::Empty {
        D3DFMT_R8G8B8
    } else {
        D3DFMT_A8R8G8B8
    };
    let code = match file {
        D3DXIFF_BMP | D3DXIFF_DIB => match input.code {
            27 | D3DFMT_A8P8 | D3DFMT_P8 | D3DFMT_L8 => return indexed_bmp(&pixels, colors),
            D3DFMT_A8 => 29, // A8R3G3B2
            52 => D3DFMT_A4R4G4B4,
            D3DFMT_R16F | D3DFMT_G16R16F | D3DFMT_R32F | D3DFMT_G32R32F => D3DFMT_G16R16,
            D3DFMT_A16B16G16R16 | D3DFMT_A16B16G16R16F | D3DFMT_A32B32G32R32F => D3DFMT_A8R8G8B8,
            _ if pixels.layout.block_w == 4 => D3DFMT_A8R8G8B8,
            _ if pixels.layout.block_w == 2 => D3DFMT_R8G8B8,
            code => code,
        },
        D3DXIFF_JPG => D3DFMT_R8G8B8,
        D3DXIFF_PNG if input.bits.iter().any(|&n| n > 8) => D3DFMT_A16B16G16R16,
        D3DXIFF_PNG | D3DXIFF_TGA => color,
        _ => return Err(D3DERR_INVALIDCALL),
    };
    let output = Layout::get(code)?.format;
    let row = width as usize * output.bytes;
    // Include row alignment and encoder bookkeeping in the work limit.
    if (row + 3)
        .checked_mul(height as usize)
        .is_none_or(|n| n > MAX_BYTES)
    {
        return Err(E_OUTOFMEMORY);
    }
    let data = if code == input.code {
        pixels.data
    } else {
        let transfer = Transfer::new(&pixels, output, colors, NONE, 0)?;
        transfer.convert(pixels.rect)?
    };
    if file == D3DXIFF_TGA {
        let mut bytes = storage(18 + data.len())?;
        bytes[2] = 2; // uncompressed true color
        bytes[12..14].copy_from_slice(&(width as u16).to_le_bytes());
        bytes[14..16].copy_from_slice(&(height as u16).to_le_bytes());
        bytes[16] = (output.bytes * 8) as u8;
        bytes[17] = 0x20 | output.bits[0]; // top-left origin
        bytes[18..].copy_from_slice(&data);
        return Ok(bytes);
    }
    let guid = match code {
        D3DFMT_R8G8B8 => &wic::GUID_WICPixelFormat24bppBGR,
        D3DFMT_A8R8G8B8 => &wic::GUID_WICPixelFormat32bppBGRA,
        D3DFMT_X8R8G8B8 => &wic::GUID_WICPixelFormat32bppBGR,
        D3DFMT_X1R5G5B5 => &wic::GUID_WICPixelFormat16bppBGR555,
        D3DFMT_A16B16G16R16 => &wic::GUID_WICPixelFormat64bppRGBA,
        _ => return bitfields(width, height, output, &data),
    };
    match file {
        D3DXIFF_BMP | D3DXIFF_DIB => {
            wic::encode_bmp(width, height, guid, row as u32, &data, &[], 96., 96.)
        }
        D3DXIFF_PNG => wic::encode_png(width, height, guid, row as u32, &data, &[], 96., 96.),
        D3DXIFF_JPG => wic::encode_jpeg(width, height, guid, row as u32, &data),
        _ => Err(D3DERR_INVALIDCALL),
    }
}

pub(super) unsafe fn save_pixels(
    out: *mut *mut c_void,
    file: u32,
    mut pixels: Pixels,
    depth: usize,
    palette: Palette,
) -> Hr<()> {
    validate_source(file, pixels.layout.format, palette)?;
    let colors = read_colors(pixels.layout.format, palette)?;
    let dims = [
        pixels.rect.width as u32,
        pixels.rect.height as u32,
        depth as u32,
    ];
    let bytes = if file == D3DXIFF_DDS {
        let mut dds = Dds::new(pixels.layout, dims, 1, false, colors)?;
        dds.push(0, pixels, depth)?;
        dds.bytes
    } else {
        // read_volume stores complete slices contiguously, without padding.
        if depth == 0 || !pixels.data.len().is_multiple_of(depth) {
            return Err(D3DERR_INVALIDCALL);
        }
        pixels.data.truncate(pixels.data.len() / depth);
        encode_image(file, pixels, colors)?
    };
    publish(out, bytes)
}

pub unsafe extern "win64" fn D3DXSaveSurfaceToFileInMemory(
    out: *mut *mut c_void,
    file: u32,
    surface: *mut c_void,
    palette: Palette,
    rect: *const RECT,
) -> HRESULT {
    run(|| {
        if surface.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        check(out, size_of::<*mut c_void>(), true)?;
        validate_file_format(file)?;
        let pixels = read_surface_checked(surface, rect, |format| {
            validate_source(file, format, palette)
        })?;
        save_pixels(out, file, pixels, 1, palette)
    })
}

unsafe fn read_level(
    texture: *mut c_void,
    kind: Kind,
    face: u32,
    index: u32,
) -> Hr<(Pixels, usize)> {
    let level = filter::level(texture, kind, face, index)?;
    if kind == Kind::Volume {
        read_volume(level.object(), null())
    } else {
        Ok((read_surface(level.object(), null())?, 1))
    }
}

pub unsafe extern "win64" fn D3DXSaveTextureToFileInMemory(
    out: *mut *mut c_void,
    file: u32,
    texture: *mut c_void,
    palette: Palette,
) -> HRESULT {
    run(|| {
        if texture.is_null() || file > D3DXIFF_PFM {
            return Err(D3DERR_INVALIDCALL);
        }
        check(out, size_of::<*mut c_void>(), true)?;
        out.write_unaligned(null_mut());
        let kind = filter::kind(texture)?;
        validate_file_format(file)?;
        if file != D3DXIFF_DDS {
            let (pixels, depth) = read_level(texture, kind, 0, 0)?;
            return save_pixels(out, file, pixels, depth, palette);
        }
        let levels = filter::level_count(texture)?;
        let (dims, code) = filter::describe_level(texture, kind, 0)?;
        let layout = Layout::get(code)?;
        validate_source(file, layout.format, palette)?;
        let colors = read_colors(layout.format, palette)?;
        let cube = kind == Kind::Cube;
        let mut dds = Dds::new(layout, dims, levels, cube, colors)?;
        for face in 0..if cube { 6 } else { 1 } {
            for index in 0..levels {
                let (pixels, depth) = read_level(texture, kind, face, index)?;
                dds.push(index, pixels, depth)?;
            }
        }
        publish(out, dds.bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::super::filter::tests::{fixture, Texture};
    use super::super::surface_load::tests::Fake;
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw, guid};
    use crate::types::{E_FAIL, S_OK};

    unsafe fn take(buffer: *mut c_void) -> Vec<u8> {
        assert!(!buffer.is_null());
        let mut same = null_mut();
        let iid = guid("8ba5fb08-5195-40e2-ac58-0d989c3a0102"); // IID_ID3DXBuffer
        assert_eq!(com_call_qi(buffer, &iid, &mut same), S_OK);
        assert_eq!(same, buffer);
        assert_eq!(com_call_release(same), 1);
        let ptr = com_call_slot_raw(buffer, 3, &[]).unwrap() as *const u8;
        let len = com_call_slot_raw(buffer, 4, &[]).unwrap() as usize;
        let bytes = std::slice::from_raw_parts(ptr, len).to_vec();
        assert_eq!(com_call_release(buffer), 0);
        bytes
    }

    fn word(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    unsafe fn save(surface: &Fake, file: u32, palette: Palette, rect: *const RECT) -> Vec<u8> {
        let mut unaligned = [0xcc; 10];
        let out = unaligned.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(
            D3DXSaveSurfaceToFileInMemory(out, file, surface.object(), palette, rect),
            S_OK
        );
        assert_eq!((unaligned[0], unaligned[9]), (0xcc, 0xcc));
        take(out.read_unaligned())
    }

    #[test]
    fn d3d9_legacy_dds_preserves_every_supported_layout_and_palette_alpha() {
        use super::super::requirements::FORMATS;
        use super::super::surface_load::decode_file_with_palette;
        let colors: Colors = std::array::from_fn(|i| [i as u8, 0x28, 0x63, 0x7a]);
        for &format in FORMATS {
            let layout = Layout::get(format.code).unwrap();
            let pitch = layout.row(3);
            let len = pitch * 5_usize.div_ceil(layout.block_h);
            let mut data = (0..len).map(|n| n as u8).collect::<Vec<_>>();
            let surface = Fake::new(3, 5, format.code, &mut data, pitch as i32);
            let bytes = unsafe { save(&surface, D3DXIFF_DDS, colors.as_ptr(), null()) };
            let (decoded, palette) = decode_file_with_palette(&bytes).unwrap();
            assert_eq!(decoded.info.Format, format.code);
            if format.rgb == Channel::Index {
                assert_eq!(palette, colors);
                assert_eq!(decoded.format, D3DFMT_A8B8G8R8);
                for (pixel, index) in decoded
                    .bytes
                    .chunks_exact(4)
                    .zip(data.chunks_exact(layout.unit))
                {
                    let alpha = if layout.unit == 2 { index[1] } else { 0x7a };
                    assert_eq!(pixel, [index[0], 0x28, 0x63, alpha]);
                }
                assert!(parse_d3d9_image_info(&bytes[..1151]).is_err());
                assert!(decode_file_with_palette(&bytes[..1151]).is_err());
            } else {
                assert!(palette.is_empty());
                assert_eq!(decoded.bytes, data);
            }
            assert!(decode_file_with_palette(&bytes[..bytes.len() - 1]).is_err());
        }
    }

    #[test]
    fn dds_palette_expansion_obeys_depth_and_pitch_and_d3d9_masks_stay_separate() {
        use super::super::surface_load::decode_file;
        let colors: Colors = std::array::from_fn(|i| [i as u8, 20, 40, 60]);
        let mut dds = Dds::new(
            Layout::get(D3DFMT_A8P8).unwrap(),
            [1, 2, 2],
            1,
            false,
            colors,
        )
        .unwrap()
        .bytes;
        put(&mut dds, 8, 0x80000f);
        put(&mut dds, 20, 3);
        dds.extend_from_slice(&[1, 2, 99, 3, 4, 99, 5, 6, 99, 7, 8, 99]);
        let image = decode_file(&dds).unwrap();
        assert_eq!(
            (image.info.Depth, image.pitch, image.slice_pitch),
            (2, 4, 8)
        );
        assert_eq!(
            image.bytes,
            [1, 20, 40, 2, 3, 20, 40, 4, 5, 20, 40, 6, 7, 20, 40, 8]
        );
        put(&mut dds, 20, 1);
        assert!(decode_file(&dds).is_err());

        let mut packed = Dds::new(
            Layout::get(D3DFMT_A2B10G10R10).unwrap(),
            [1, 1, 1],
            1,
            false,
            colors,
        )
        .unwrap()
        .bytes;
        assert_eq!(
            parse_d3d9_image_info(&packed).unwrap().d3d9_format,
            D3DFMT_A2B10G10R10
        );
        assert_eq!(
            parse_image_info(&packed).unwrap().d3d9_format,
            D3DFMT_A2R10G10B10
        );
        put(&mut packed, 92, 0xffff);
        assert!(parse_d3d9_image_info(&packed).is_err());
        put(&mut packed, 80, 4);
        for code in [*b"ATI1", *b"ATI2"] {
            put(&mut packed, 84, u32::from_le_bytes(code));
            assert!(parse_d3d9_image_info(&packed).is_err());
            assert!(parse_image_info(&packed).is_ok());
        }

        let mut alias = Dds::new(
            Layout::get(D3DFMT_A8L8).unwrap(),
            [1, 1, 1],
            1,
            false,
            colors,
        )
        .unwrap()
        .bytes;
        put(&mut alias, 88, 8);
        alias.extend_from_slice(&[7, 9]);
        let image = decode_file(&alias).unwrap();
        assert_eq!((image.info.Format, image.pitch), (D3DFMT_A8L8, 2));
        assert_eq!(image.bytes, [7, 9]);
    }

    #[test]
    fn dds_surface_crops_padded_rows_and_retains_original_masked_texels() {
        for v in 24..=43 {
            let dll = format!("d3dx9_{v}.dll");
            assert_eq!(
                crate::lookup(&dll, "D3DXSaveSurfaceToFileInMemory"),
                Some(D3DXSaveSurfaceToFileInMemory as *const ())
            );
            assert_eq!(
                crate::lookup(&dll, "D3DXSaveTextureToFileInMemory"),
                Some(D3DXSaveTextureToFileInMemory as *const ())
            );
        }
        unsafe {
            let mut data: [u8; 32] = std::array::from_fn(|i| i as u8);
            let src = Fake::new(3, 2, D3DFMT_A2B10G10R10, &mut data, 16);
            let bytes = save(&src, D3DXIFF_DDS, null(), &RECT::new(1, 0, 3, 2));
            assert_eq!(&bytes[..4], b"DDS ");
            assert_eq!(word(&bytes, 4), 124);
            assert_eq!(word(&bytes, 8), 0x1007);
            assert_eq!((word(&bytes, 12), word(&bytes, 16)), (2, 2));
            assert_eq!(&bytes[20..76], &[0; 56]);
            let header: [u32; 10] = std::array::from_fn(|i| word(&bytes, 76 + i * 4));
            assert_eq!(
                header,
                [32, 0x41, 0, 32, 0x3ff00000, 0xffc00, 0x3ff, 0xc0000000, 0x1002, 0]
            );
            assert_eq!(&bytes[128..], &[&data[4..12], &data[20..28]].concat());
            assert_eq!(
                (src.reads.get(), src.unlocks.get(), src.writes.get()),
                (1, 1, 0)
            );
            let empty = save(&src, D3DXIFF_DDS, null(), &RECT::new(1, 0, 1, 2));
            assert_eq!((empty.len(), word(&empty, 16)), (128, 0));
        }
    }

    #[test]
    fn dds_keeps_raw_palette_and_partial_edge_blocks() {
        unsafe {
            let palette: Colors = std::array::from_fn(|i| [i as u8, 9, 7, 3]);
            let mut indices = [0, 1, 2, 3, 4, 5];
            let p = Fake::new(3, 2, 41, &mut indices, 3);
            let dds = save(&p, D3DXIFF_DDS, palette.as_ptr(), null());
            assert_eq!((word(&dds, 80), word(&dds, 108)), (0x20, 0x1100));
            for (i, entry) in dds[128..1152].chunks_exact(4).enumerate() {
                assert_eq!(entry, &palette[i]);
            }
            assert_eq!(&dds[1152..], &indices);
            let bmp = save(&p, D3DXIFF_BMP, palette.as_ptr(), null());
            assert_eq!(word(&bmp, 10), 1078);
            assert_eq!(&bmp[54..62], &[7, 9, 0, 0, 7, 9, 1, 0]);
            assert_eq!(&bmp[1078..], &[3, 4, 5, 0, 0, 1, 2, 0]);
            let mut data: [u8; 40] = std::array::from_fn(|i| i as u8);
            let dxt = Fake::new(7, 5, D3DFMT_DXT1, &mut data, 20);
            let dds = save(&dxt, D3DXIFF_DDS, null(), &RECT::new(4, 0, 7, 5));
            assert_eq!((word(&dds, 80), word(&dds, 84)), (4, D3DFMT_DXT1));
            assert_eq!(&dds[128..], &[&data[8..16], &data[28..36]].concat());
            // Cropping through a seam at an unaligned origin requires
            // repacking the 3 black columns and the final white column.
            data[..8].fill(0);
            data[8..16].copy_from_slice(&[255, 255, 0, 0, 0, 0, 0, 0]);
            let cropped = save(&dxt, D3DXIFF_DDS, null(), &RECT::new(1, 0, 5, 4));
            assert_eq!(cropped.len(), 136);
            for i in 0..16 {
                let c = if i % 4 == 3 { 1. } else { 0. };
                assert_eq!(
                    super::super::dxt::dxt_pixel(D3DFMT_DXT1, &cropped[128..], i),
                    [c, c, c, 1.]
                );
            }
            assert_eq!(dxt.reads.get(), dxt.unlocks.get());
        }
    }

    #[test]
    fn dds_rebases_paired_rows_and_preserves_stacked_slice_offsets() {
        let layout = Layout::get(u32::from_le_bytes(*b"RGBG")).unwrap();
        let r = Region {
            x: 1,
            y: 0,
            width: 2,
            height: 1,
        };
        let mut dds = Dds::new(layout, [2, 1, 2], 1, false, [[0; 4]; 256]).unwrap();
        let pixels = Pixels {
            layout,
            rect: r,
            pitch: 8,
            data: vec![
                10, 20, 11, 22, 12, 30, 13, 32, 30, 60, 31, 62, 32, 80, 33, 82,
            ],
        };
        dds.push(0, pixels, 2).unwrap();
        assert_eq!(&dds.bytes[128..], &[11, 25, 12, 27, 31, 70, 32, 72]);
        for (pitch, len) in [(8, 15), (4, 8), (8, 17)] {
            let bad = Pixels {
                layout,
                rect: r,
                pitch,
                data: vec![42; len],
            };
            assert_eq!(dds.push(0, bad, 2), Err(D3DERR_INVALIDCALL));
        }
        assert_eq!(dds.bytes.len(), 136);
    }

    #[test]
    fn raster_encoders_keep_orientation_colors_and_alpha() {
        use super::super::surface_load::decode_file;
        unsafe {
            let mut data = [
                1, 2, 3, 4, 5, 6, 7, 8, 0xee, 9, 10, 11, 12, 13, 14, 15, 16, 0xee,
            ];
            let src = Fake::new(2, 2, D3DFMT_A8R8G8B8, &mut data, 9);
            let tga = save(&src, D3DXIFF_TGA, null(), null());
            assert_eq!(&tga[12..18], &[2, 0, 2, 0, 32, 0x28]);
            assert_eq!(&tga[18..], &[&data[..8], &data[9..17]].concat());
            let bmp = save(&src, D3DXIFF_BMP, null(), null());
            let dib = save(&src, D3DXIFF_DIB, null(), null());
            assert_eq!(bmp, dib);
            assert_eq!(&bmp[..2], b"BM");
            assert_eq!(word(&bmp, 66), 0xff000000);
            assert_eq!(
                &bmp[word(&bmp, 10) as usize..],
                &[&data[9..17], &data[..8]].concat()
            );
            let png = save(&src, D3DXIFF_PNG, null(), null());
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            assert_eq!(&png[16..26], &[0, 0, 0, 2, 0, 0, 0, 2, 8, 6]);
            for encoded in [&png, &bmp] {
                let image = decode_file(encoded).unwrap();
                assert_eq!(image.format, D3DFMT_A8R8G8B8);
                assert_eq!(image.bytes, [&data[..8], &data[9..17]].concat());
            }
            let mut hi = [0x34, 0x12, 0x78, 0x56, 0xbc, 0x9a, 0xf0, 0xde];
            let src16 = Fake::new(1, 1, D3DFMT_A16B16G16R16, &mut hi, 8);
            let png16 = save(&src16, D3DXIFF_PNG, null(), null());
            assert_eq!(&png16[24..26], &[16, 6]);
            let image = decode_file(&png16).unwrap();
            assert_eq!(image.info.Format, D3DFMT_A16B16G16R16);
            assert_eq!(image.bytes, hi);
            let mut rgb565 = [0x00, 0xf8, 0xe0, 0x07];
            let rgb = Fake::new(1, 2, D3DFMT_R5G6B5, &mut rgb565, 2);
            let bmp16 = save(&rgb, D3DXIFF_BMP, null(), null());
            assert_eq!(
                (word(&bmp16, 54), word(&bmp16, 58), word(&bmp16, 62)),
                (0xf800, 0x07e0, 0x001f)
            );
            assert_eq!(&bmp16[122..], &[0xe0, 0x07, 0, 0, 0x00, 0xf8, 0, 0]);
            let image = decode_file(&bmp16).unwrap();
            assert_eq!(image.format, D3DFMT_R5G6B5);
            assert_eq!(image.bytes, rgb565);
            let mut invalid = bmp16.clone();
            invalid[58..62].copy_from_slice(&0xf800u32.to_le_bytes());
            assert!(decode_file(&invalid).is_err());
            let tga24 = save(&rgb, D3DXIFF_TGA, null(), null());
            assert_eq!(&tga24[16..], &[24, 0x20, 0, 0, 255, 0, 255, 0]);
            let jpeg = save(&src, D3DXIFF_JPG, null(), null());
            assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
            assert_eq!(&jpeg[jpeg.len() - 2..], &[0xff, 0xd9]);
        }
    }

    #[test]
    fn portable_encoders_keep_float_range_and_orientations() {
        use super::super::surface_load::decode_file;
        unsafe {
            let mut rgb = [1u8, 2, 3, 4, 5, 6, 0xff];
            let a = Fake::new(2, 1, D3DFMT_R8G8B8, &mut rgb, 7);
            let ppm = save(&a, D3DXIFF_PPM, null(), null());
            assert_eq!(ppm, b"P6\n2 1\n255\n\x03\x02\x01\x06\x05\x04");
            let mut rgba = [0.25f32, 2., -3., 0.2, 1., 4., 5.5, 0.9]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>();
            let src = Fake::new(1, 2, D3DFMT_A32B32G32R32F, &mut rgba, 16);
            let pfm = save(&src, D3DXIFF_PFM, null(), null());
            assert_eq!(&pfm[..12], b"PF\n1 2\n-1.0\n");
            assert_eq!(&pfm[12..], &[&rgba[16..28], &rgba[..12]].concat());
            let img = decode_file(&pfm).unwrap();
            assert_eq!(&img.bytes[..12], &rgba[..12]);
            assert_eq!(&img.bytes[16..28], &rgba[16..28]);
            assert_eq!(&img.bytes[12..16], &1_f32.to_le_bytes());
            let mut color = [1.0f32, 0.5, 0.25, 1.]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>()
                .repeat(8);
            let src = Fake::new(8, 1, D3DFMT_A32B32G32R32F, &mut color, 128);
            let hdr = save(&src, D3DXIFF_HDR, null(), null());
            assert!(hdr.ends_with(&[2, 2, 0, 8, 136, 128, 136, 64, 136, 32, 136, 129]));
            let img = decode_file(&hdr).unwrap();
            assert_eq!(img.info.Format, D3DFMT_A32B32G32R32F);
            for p in img.bytes.chunks_exact(16) {
                assert_eq!(&p[..4], &1.00390625_f32.to_le_bytes());
            }
            color[..4].copy_from_slice(&f32::NAN.to_le_bytes());
            let mut out = null_mut();
            assert_eq!(
                D3DXSaveSurfaceToFileInMemory(&mut out, D3DXIFF_HDR, src.object(), null(), null()),
                D3DERR_INVALIDCALL
            );
            assert!(out.is_null());
            assert_eq!(src.reads.get(), src.unlocks.get());
            let alpha = Fake::new(1, 1, D3DFMT_A8, &mut rgb, 1);
            assert_eq!(
                D3DXSaveSurfaceToFileInMemory(
                    &mut out,
                    D3DXIFF_PPM,
                    alpha.object(),
                    null(),
                    null()
                ),
                D3DERR_INVALIDCALL
            );
            assert!(out.is_null());
        }
    }

    #[test]
    fn unsupported_saves_fail_before_readback_or_publication() {
        unsafe {
            let mut data = [0x47; 8];
            let sentinel = data.as_mut_ptr().cast::<c_void>();
            let mut out = sentinel;
            for (format, file, expected) in [
                (D3DFMT_P8, D3DXIFF_DDS, E_NOTIMPL),
                (40, D3DXIFF_PNG, E_NOTIMPL),
                (D3DFMT_A8L8, D3DXIFF_BMP, E_NOTIMPL),
                (D3DFMT_L16, D3DXIFF_DIB, E_NOTIMPL),
                (60, D3DXIFF_BMP, D3DERR_INVALIDCALL),
                (117, D3DXIFF_HDR, D3DERR_INVALIDCALL),
                (75, D3DXIFF_DDS, E_NOTIMPL),
            ] {
                let src = Fake::new(2, 1, format, &mut data, 8);
                assert_eq!(
                    D3DXSaveSurfaceToFileInMemory(&mut out, file, src.object(), null(), null()),
                    expected
                );
                assert_eq!(out, sentinel);
                assert_eq!((src.reads.get(), src.unlocks.get()), (0, 0));
                assert_eq!(data, [0x47; 8]);
            }
            let f = Layout::get(D3DFMT_R5G6B5).unwrap().format;
            assert_eq!(bitfields(0, 1, f, &[]), Err(D3DERR_INVALIDCALL));
            assert_eq!(bitfields(2, 1, f, &[0; 3]), Err(D3DERR_INVALIDCALL));
        }
    }

    #[test]
    fn invalid_surface_requests_publish_nothing_and_release_every_lock() {
        unsafe {
            let mut data = [0; 8];
            let mut src = Fake::new(2, 1, D3DFMT_A8R8G8B8, &mut data, 8);
            let sentinel = src.object();
            let mut out = sentinel;
            for (file, expected) in [(9, D3DERR_INVALIDCALL), (u32::MAX, D3DERR_INVALIDCALL)] {
                assert_eq!(
                    D3DXSaveSurfaceToFileInMemory(&mut out, file, src.object(), null(), null()),
                    expected
                );
            }
            assert_eq!(
                D3DXSaveSurfaceToFileInMemory(
                    &mut out,
                    D3DXIFF_BMP,
                    src.object(),
                    null(),
                    &RECT::new(-1, 0, 1, 1)
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXSaveSurfaceToFileInMemory(
                    null_mut(),
                    D3DXIFF_DDS,
                    src.object(),
                    null(),
                    null()
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(src.reads.get(), 0);
            src.lock_hr = E_FAIL;
            assert_eq!(
                D3DXSaveSurfaceToFileInMemory(&mut out, D3DXIFF_DDS, src.object(), null(), null()),
                E_FAIL
            );
            assert_eq!(src.unlocks.get(), 0);
            src.lock_hr = S_OK;
            src.unlock_hr = E_FAIL;
            assert_eq!(
                D3DXSaveSurfaceToFileInMemory(&mut out, D3DXIFF_DDS, src.object(), null(), null()),
                E_FAIL
            );
            assert_eq!(src.unlocks.get(), 1);
            assert_eq!(out, sentinel);
        }
    }

    #[test]
    fn texture_dds_orders_faces_mips_and_slices_and_releases_all_references() {
        unsafe {
            for kind in [Kind::Texture, Kind::Cube, Kind::Volume] {
                let (mut texture, mut levels) = fixture(kind, 4);
                let count = if kind == Kind::Cube { 18 } else { 3 };
                let mut expected = Vec::new();
                for (i, level) in levels.iter_mut().take(count).enumerate() {
                    level.bytes.fill((i + 1) as u8);
                    let size = level.dims.iter().product::<u32>() as usize;
                    expected.extend_from_slice(&level.bytes[..size]);
                }
                let mut out = null_mut();
                let object = (&mut texture as *mut Texture).cast();
                assert_eq!(
                    D3DXSaveTextureToFileInMemory(&mut out, D3DXIFF_DDS, object, null()),
                    S_OK
                );
                let dds = take(out);
                let (depth, caps2) = match kind {
                    Kind::Cube => (0, 0xfe00),
                    Kind::Volume => (4, 0x200000),
                    Kind::Texture => (0, 0),
                };
                assert_eq!(
                    (word(&dds, 24), word(&dds, 28), word(&dds, 112)),
                    (depth, 3, caps2)
                );
                assert_eq!(word(&dds, 108), 0x40100a);
                assert_eq!(&dds[128..], &expected);
                for m in levels.iter().take(count) {
                    assert_eq!(
                        (m.refs, m.releases, m.reads, m.unlocks, m.writes),
                        (0, 1, 1, 1, 0)
                    );
                }
                assert_eq!(
                    D3DXSaveTextureToFileInMemory(&mut out, D3DXIFF_TGA, object, null()),
                    S_OK
                );
                let tga = take(out);
                assert_eq!((tga.len(), tga[16]), (18 + 4 * 4 * 4, 32));
                assert!(tga[18..].chunks_exact(4).all(|p| p[3] == 1));
                assert_eq!((levels[0].releases, levels[1].releases), (2, 1));
                texture.fail_get = 2;
                let object = (&mut texture as *mut Texture).cast();
                assert_eq!(
                    D3DXSaveTextureToFileInMemory(&mut out, D3DXIFF_DDS, object, null()),
                    E_FAIL
                );
                assert!(out.is_null());
                assert!(levels.iter().all(|m| m.refs == 0 && m.reads == m.unlocks));
            }
        }
    }
}
