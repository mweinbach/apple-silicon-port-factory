//! D3DX10/11 texture loading and data processors. Adapted from
//! Wine 12.0-rc2 dlls/d3dx10_43/{texture.c,async.c,tests/d3dx10.c} and
//! dlls/d3dx9_36/d3dx_helpers.c. Copyright 2020 Ziqing Hui, 2016 Andrey
//! Gusev, 2016 Nikolay Sivov, 2025 Connor McAdams. LGPL-2.1-or-later.
//!
//! All source pixels are decoded on the CPU. Only the supplied device
//! creates resources, including the intermediate texture for a default SRV.

mod dds;

use super::{async_io, D3D10_ERROR_FILE_NOT_FOUND};
use crate::com::register_vtable_once;
use crate::d3d11::types::D3D11_ERROR_FILE_NOT_FOUND;
use crate::kernel32::{memory::inaccessible, module::resource_bytes};
use crate::misc::d3d10core::{
    D3D10_SUBRESOURCE_DATA, D3D10_TEXTURE1D_DESC, D3D10_TEXTURE2D_DESC, D3D10_TEXTURE3D_DESC,
    DXGI_SAMPLE_DESC,
};
use crate::misc::d3dx11_43::D3DX11_IMAGE_LOAD_INFO as LoadInfo;
use crate::misc::d3dx9_43::{checked_method, dxt, image::*, math, surface_load, volume_load};
use crate::misc::dbghelp::paths_local::{local_file, local_metadata, Unit};
use crate::strings::le_u32;
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, HRESULT, S_OK};
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::mem::{offset_of, size_of};
use std::os::unix::fs::OpenOptionsExt;
use std::ptr::null_mut;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, OnceLock};

type Object = *mut c_void;
type Result<T> = std::result::Result<T, HRESULT>;

// d3dx10tex.h and d3dx11tex.h have identical Win64 load-info and image-info
// layouts. d3d10.idl and d3d11.idl differ in their device vtable indices.
const _: () = {
    assert!(size_of::<LoadInfo>() == 56);
    assert!(offset_of!(LoadInfo, pSrcInfo) == 48);
    assert!(size_of::<D3DX10_IMAGE_INFO>() == 36);
};
pub(super) const LIMIT: usize = 256 * 1024 * 1024; // shared image decoder's byte budget
const BIND_SHADER_RESOURCE: u32 = 8;
const FROM_FILE: u32 = DXGI_FORMAT_FROM_FILE;
const CUBE: u32 = D3D11_RESOURCE_MISC_TEXTURECUBE;
const DXGI_RGB32F: u32 = 6; // DXGI_FORMAT_R32G32B32_FLOAT
const DXGI_R11G11B10_FLOAT: u32 = 26;
const DXGI_RGBA8_SNORM: u32 = 31;
const DXGI_RG16_SNORM: u32 = 37;
const DXGI_RG8_SNORM: u32 = 51;
const DXGI_R16_SNORM: u32 = 58;
const DXGI_R8_SNORM: u32 = 63;
const DXGI_RGB9E5: u32 = 67; // DXGI_FORMAT_R9G9B9E5_SHAREDEXP
const DXGI_BGRX8_SRGB: u32 = 93;

#[derive(Clone, Copy)]
pub(in crate::misc) enum Api {
    D3D10,
    D3D11,
}

impl Api {
    fn file_not_found(self) -> HRESULT {
        match self {
            Self::D3D10 => D3D10_ERROR_FILE_NOT_FOUND,
            Self::D3D11 => D3D11_ERROR_FILE_NOT_FOUND,
        }
    }

    fn first_texture_slot(self) -> usize {
        match self {
            Self::D3D10 => 72,
            Self::D3D11 => 4,
        }
    }
}

pub(super) fn writable<T>(out: *mut T) -> bool {
    !out.is_null() && inaccessible(out as usize, size_of::<T>(), true).is_none()
}

// The delayed HRESULT write must not overwrite a resource pointer or part
// of the source metadata. Null optional outputs occupy no storage.
pub(super) fn overlap<T, U>(a: *mut T, b: *mut U) -> bool {
    !a.is_null()
        && !b.is_null()
        && (a as usize) < (b as usize).saturating_add(size_of::<U>())
        && (b as usize) < (a as usize).saturating_add(size_of::<T>())
}

fn status(result: Result<()>) -> HRESULT {
    result.err().unwrap_or(S_OK)
}

// Snapshot the options at submission. An asynchronous processor retains only
// the documented output address, never the caller's load-info structure.
#[derive(Clone, Copy)]
struct Options {
    width: u32,
    height: u32,
    depth: u32,
    first: u32,
    levels: u32,
    usage: u32,
    bind: u32,
    cpu: u32,
    misc: u32,
    format: u32,
    filter: u32,
    mip_filter: u32,
    info_out: usize,
}

impl Options {
    unsafe fn read(load: *const LoadInfo) -> Result<Self> {
        let input = if load.is_null() {
            LoadInfo::default()
        } else {
            if inaccessible(load as usize, size_of::<LoadInfo>(), false).is_some() {
                return Err(E_INVALIDARG);
            }
            load.read_unaligned()
        };
        if !input.pSrcInfo.is_null() && !writable(input.pSrcInfo) {
            return Err(E_INVALIDARG);
        }
        let default = |v, fallback| if v == D3DX_DEFAULT { fallback } else { v };
        Ok(Self {
            width: input.Width,
            height: input.Height,
            depth: input.Depth,
            first: input.FirstMipLevel,
            levels: input.MipLevels,
            usage: default(input.Usage, 0),
            bind: default(input.BindFlags, BIND_SHADER_RESOURCE),
            cpu: default(input.CpuAccessFlags, 0),
            misc: default(input.MiscFlags, 0),
            format: input.Format,
            filter: input.Filter,
            mip_filter: input.MipFilter,
            info_out: input.pSrcInfo as usize,
        })
    }
}

fn extent(info: &D3DX10_IMAGE_INFO, level: u32) -> (u32, u32, u32) {
    (
        (info.Width >> level).max(1),
        (info.Height >> level).max(1),
        (info.Depth >> level).max(1),
    )
}

pub(super) fn is_block_compressed(format: u32) -> bool {
    // Includes typeless BC1 through BC7. A known storage layout does
    // not imply that the resource can be sampled or transcoded.
    matches!(format, 70..=84 | 94..=99)
}

pub(super) fn surface_pitch(format: u32, w: u32, h: u32) -> Result<(u32, u32)> {
    if w == 0 || h == 0 {
        return Err(E_INVALIDARG);
    }
    if let Some(pitch) = dxgi_surface_pitch(format, w, h) {
        return Ok(pitch);
    }
    // Additional DXGI_FORMAT layouts in D3DX10/11. Preserve the exact
    // representation of integer, typeless, packed and depth formats on
    // matching transfers. Texel::from_dxgi gates numeric conversions.
    let (columns, rows, stride) = match format {
        1..=4 => (w, h, 16),
        5..=8 => (w, h, 12),
        9..=22 => (w, h, 8),
        23..=47 | 67 | 87..=93 => (w, h, 4),
        48..=59 | 85 | 86 => (w, h, 2),
        60..=65 => (w, h, 1),
        66 => (w.div_ceil(8), h, 1),      // R1_UNORM
        68 | 69 => (w.div_ceil(2), h, 4), // R8G8_B8G8 and G8R8_G8B8
        70..=72 | 79..=81 => (w.div_ceil(4), h.div_ceil(4), 8),
        73..=78 | 82..=84 | 94..=99 => (w.div_ceil(4), h.div_ceil(4), 16),
        _ => {
            if format != 0 {
                log::warn!("D3DX10/11 texture loader has no pitch for DXGI format {format}");
            }
            return Err(E_NOTIMPL);
        }
    };
    let row = columns.checked_mul(stride).ok_or(E_OUTOFMEMORY)?;
    Ok((row, row.checked_mul(rows).ok_or(E_OUTOFMEMORY)?))
}

fn layout(info: &D3DX10_IMAGE_INFO, level: u32) -> Result<(u32, u32, usize)> {
    let (w, h, d) = extent(info, level);
    let (row, slice) = surface_pitch(info.Format, w, h)?;
    let bytes = (slice as usize)
        .checked_mul(d as usize)
        .ok_or(E_OUTOFMEMORY)?;
    Ok((row, slice, bytes))
}

fn check_shape(api: Api, info: &D3DX10_IMAGE_INFO) -> Result<()> {
    let (axis, layers) = match api {
        Api::D3D10 => (8192, 512),
        Api::D3D11 => (16384, 2048),
    };
    let (w, h, d) = (info.Width, info.Height, info.Depth);
    let cube = info.MiscFlags & CUBE != 0;
    if w == 0
        || h == 0
        || d == 0
        || w > axis
        || h > axis
        || info.ArraySize == 0
        || info.ArraySize > layers
        || !(1..=max_mip_levels(w, h, d)).contains(&info.MipLevels)
    {
        return Err(E_FAIL);
    }
    match info.ResourceDimension {
        D3D11_RESOURCE_DIMENSION_TEXTURE1D if h == 1 && d == 1 && !cube => {}
        D3D11_RESOURCE_DIMENSION_TEXTURE2D
            if d == 1 && (!cube || (w == h && info.ArraySize % 6 == 0)) => {}
        D3D11_RESOURCE_DIMENSION_TEXTURE3D
            if !cube && info.ArraySize == 1 && w.max(h).max(d) <= 2048 => {}
        _ => return Err(E_FAIL),
    }
    // Validate the aggregate across array items, volume slices and mips
    // before asking a decoder to allocate even the first subresource.
    let mut remaining = LIMIT;
    for level in 0..info.MipLevels {
        let (_, _, len) = layout(info, level)?;
        let total = len
            .checked_mul(info.ArraySize as usize)
            .ok_or(E_OUTOFMEMORY)?;
        remaining = remaining.checked_sub(total).ok_or(E_OUTOFMEMORY)?;
    }
    Ok(())
}

fn destination(api: Api, source: D3DX10_IMAGE_INFO, opt: Options) -> Result<D3DX10_IMAGE_INFO> {
    let mut dest = source;
    let requested = |n, src| match n {
        0 | D3DX_DEFAULT | FROM_FILE => src,
        n => n,
    };
    dest.Format = match opt.format {
        D3DX_DEFAULT | FROM_FILE => source.Format,
        DXGI_FORMAT_UNKNOWN if matches!(api, Api::D3D11) => source.Format,
        format => format,
    };
    dest.Width = requested(opt.width, source.Width);
    dest.Height = requested(opt.height, source.Height);
    dest.Depth = requested(opt.depth, source.Depth);
    if is_block_compressed(dest.Format) {
        dest.Width = dest.Width.checked_add(3).ok_or(E_FAIL)? & !3;
        dest.Height = dest.Height.checked_add(3).ok_or(E_FAIL)? & !3;
    }
    let limit = max_mip_levels(dest.Width, dest.Height, dest.Depth);
    dest.MipLevels = match opt.levels {
        0 | D3DX_DEFAULT => limit,
        FROM_FILE => source.MipLevels.min(limit),
        levels => levels.min(limit),
    };
    check_shape(api, &dest)?;
    // Device usage, bind, CPU access and additional miscellaneous flags
    // are validated at CreateDeviceObject, not during Process. An explicit
    // cube flag on a 2D file does not add any faces to its source pixels.
    dest.MiscFlags |= opt.misc;
    Ok(dest)
}

pub(super) fn validate_filter(filter: u32) -> Result<u32> {
    // d3dx9_36/d3dx_helpers.c:d3dx_validate_filter
    match filter {
        0 | D3DX_DEFAULT => Ok(3), // D3DX10_FILTER_LINEAR
        n if n & 0xff80_fff8 != 0 || !(1..=5).contains(&(n & 7)) => Err(D3DERR_INVALIDCALL),
        n if n & 0x10_0000 == 0 => Ok(filter), // diffusion dithering unsupported
        _ => {
            log::warn!("D3DX10/11 texture loader does not support filter {filter:#x}");
            Err(E_NOTIMPL)
        }
    }
}

// Windows BMP and RT_BITMAP share the same DIB fields. Account for any
// masks and color table before locating the first actual scanline.
fn bitmap_layout(dib: &[u8]) -> Result<(u16, usize, u32, usize)> {
    let header = le_u32(dib, 0).ok_or(E_FAIL)? as usize;
    if !matches!(header, 12 | 40 | 52 | 56 | 108 | 124) || header > dib.len() {
        return Err(E_FAIL);
    }
    let core = header == 12;
    let fields = le_u32(dib, if core { 8 } else { 12 }).ok_or(E_FAIL)?;
    if fields as u16 != 1 {
        return Err(E_FAIL);
    }
    let bits = (fields >> 16) as u16;
    let compression = if core {
        0
    } else {
        le_u32(dib, 16).ok_or(E_FAIL)?
    };
    let masks = if header == 40 && compression == 3 {
        12
    } else {
        0
    };
    let colors = if core {
        0
    } else {
        le_u32(dib, 32).ok_or(E_FAIL)? as usize
    };
    let colors = if colors == 0 && bits <= 8 {
        1 << bits
    } else {
        colors
    };
    let offset = header + masks + colors * if core { 3 } else { 4 };
    if offset >= dib.len() {
        return Err(E_FAIL);
    }
    Ok((bits, header, compression, offset))
}

fn bitmap_window(bytes: &[u8], parsed: &ParsedImageInfo) -> Result<(u16, usize, u32, usize)> {
    let dib = bytes.get(14..).ok_or(E_FAIL)?;
    let (bits, header, compression, minimum) = bitmap_layout(dib)?;
    let offset = (le_u32(bytes, 10).ok_or(E_FAIL)? as usize)
        .checked_sub(14)
        .ok_or(E_FAIL)?;
    if offset < minimum || offset >= dib.len() {
        return Err(E_FAIL);
    }
    if matches!(compression, 0 | 3) {
        let pitch = (parsed.width as usize * usize::from(bits)).div_ceil(32) * 4;
        if pitch * parsed.height as usize > dib.len() - offset {
            return Err(E_FAIL);
        }
    }
    Ok((bits, header, compression, offset))
}

fn bitmap_pixels(bytes: &[u8], parsed: &ParsedImageInfo) -> Result<DecodedSubresource> {
    let (bits, header, compression, offset) = bitmap_window(bytes, parsed)?;
    let dib = &bytes[14..];
    let (w, h) = (parsed.width as usize, parsed.height as usize);
    let data = if matches!(bits, 1 | 4 | 8) {
        // Shared indexed decoder validates RLE runs and palette bounds.
        surface_load::indexed_bitmap_pixels(bytes, parsed.to_d3dx9()?).map_err(|hr| {
            if hr == E_OUTOFMEMORY {
                hr
            } else {
                E_FAIL
            }
        })?
    } else {
        let masks = match (compression, bits) {
            (0, 16) => [0x7c00, 0x03e0, 0x001f, 0],
            // BI_RGB's high byte is reserved even when nonzero.
            (0, 24 | 32) => [0xff0000, 0xff00, 0xff, 0],
            (3, 16 | 32) => {
                let mut masks = [0u64; 4];
                let mut used = 0;
                for (i, mask) in masks.iter_mut().enumerate() {
                    if i == 3 && header < 56 {
                        break;
                    }
                    let value = u64::from(le_u32(dib, 40 + 4 * i).ok_or(E_FAIL)?);
                    if value == 0 && i == 3 {
                        break;
                    }
                    if value == 0 || value >> bits != 0 || (value & used) != 0 {
                        return Err(E_FAIL);
                    }
                    let field = value >> value.trailing_zeros();
                    if field & (field + 1) != 0 {
                        return Err(E_FAIL);
                    }
                    *mask = value;
                    used |= value;
                }
                masks
            }
            _ => {
                log::warn!("D3DX10/11 cannot decode {bits}-bit BMP compression {compression}");
                return Err(E_NOTIMPL);
            }
        };
        let step = usize::from(bits / 8);
        let pitch = (w * step).next_multiple_of(4);
        let rows = dib.get(offset..offset + pitch * h).ok_or(E_FAIL)?;
        let bottom_up = header == 12 || le_u32(dib, 8).ok_or(E_FAIL)? as i32 > 0;
        let mut data = Vec::with_capacity(w * h * 4);
        let texel = Texel::Unorm(masks);
        for y in 0..h {
            let r = if bottom_up { h - 1 - y } else { y };
            for p in rows[r * pitch..r * pitch + w * step].chunks_exact(step) {
                data.extend_from_slice(&texel.unpack(p).map(|v| (v * 255.).round() as u8));
            }
        }
        data
    };
    if data.len() != w * h * 4 {
        return Err(E_FAIL);
    }
    Ok(DecodedSubresource {
        data,
        row_pitch: parsed.width * 4,
        slice_pitch: parsed.width * parsed.height * 4,
    })
}

fn decode_source(
    bytes: &[u8],
    encoded: &Encoded,
    source: &D3DX10_IMAGE_INFO,
) -> Result<Vec<DecodedSubresource>> {
    match encoded {
        Encoded::Dds(header) => return header.decode(bytes),
        Encoded::Raster(parsed) if parsed.container == ImageContainer::Bmp => {
            return Ok(vec![bitmap_pixels(bytes, parsed)?]);
        }
        _ => {}
    }
    let decoded = decode_image_to_texture(
        bytes,
        D3DX_DEFAULT,
        D3DX_DEFAULT,
        D3DX_DEFAULT,
        FROM_FILE,
        false,
    )
    .map_err(|hr| if hr == E_OUTOFMEMORY { hr } else { E_FAIL })?;
    if decoded.width != source.Width
        || decoded.height != source.Height
        || decoded.depth != source.Depth
        || decoded.dxgi_format != source.Format
        || decoded.array_size != source.ArraySize
        || decoded.dimension != source.ResourceDimension
        || decoded.mip_levels != source.MipLevels
        || decoded.subresources.len() != (source.ArraySize * source.MipLevels) as usize
    {
        return Err(E_FAIL);
    }
    for (index, sub) in decoded.subresources.iter().enumerate() {
        let expected = layout(source, index as u32 % source.MipLevels)?;
        if (sub.row_pitch, sub.slice_pitch, sub.data.len()) != expected {
            return Err(E_FAIL);
        }
    }
    Ok(decoded.subresources)
}

// Direct3D 10 block compression uses virtual dimensions even when the
// source slice occupies complete 4 x 4 blocks. BC4/5 UNORM use one/two
// independent BC3 alpha blocks in R, G order.
#[derive(Clone, Copy)]
pub(super) enum Blocks {
    Dxt(u32),
    Channels(usize),
    Signed(usize),
}

// Microsoft Direct3D 10 block compression, BC4_SNORM and BC5_SNORM.
// Preserve signed interpolants as floats until the destination pack.
fn signed_palette(a: i8, b: i8) -> [f32; 8] {
    let n = if a > b { 7 } else { 5 };
    let (a, b) = ((a as f32 / 127.).max(-1.), (b as f32 / 127.).max(-1.));
    let mut values = [a, b, 0., 0., 0., 0., -1., 1.];
    for i in 1..n {
        values[i + 1] = (a * (n - i) as f32 + b * i as f32) / n as f32;
    }
    values
}

fn encode_signed(samples: [f32; 16]) -> [u8; 8] {
    let samples = samples.map(|x| if x.is_nan() { 0. } else { x.clamp(-1., 1.) });
    // Try both interpolation modes. Excluding extrema from the second
    // mode allows +/-1 to use the two special indices without stretching
    // the palette used by the remaining texels.
    let (mut lo, mut hi, mut inner_lo, mut inner_hi) = (127i8, -127i8, 127i8, -127i8);
    for sample in samples {
        let value = (sample * 127.).round() as i8;
        lo = lo.min(value);
        hi = hi.max(value);
        if value.abs() < 127 {
            inner_lo = inner_lo.min(value);
            inner_hi = inner_hi.max(value);
        }
    }
    let mut best = (f32::INFINITY, 0u64);
    for (a, b) in [(hi, lo), (lo, hi), (inner_lo, inner_hi)] {
        let palette = signed_palette(a, b);
        let mut block = a as u8 as u64 | ((b as u8 as u64) << 8);
        let mut error = 0.;
        for (i, sample) in samples.iter().enumerate() {
            let mut nearest = (f32::INFINITY, 0);
            for (j, value) in palette.iter().enumerate() {
                let d = (sample - value).abs();
                if d < nearest.0 {
                    nearest = (d, j);
                }
            }
            error += nearest.0 * nearest.0;
            block |= (nearest.1 as u64) << (16 + 3 * i);
        }
        if error < best.0 {
            best = (error, block);
        }
        if error == 0. {
            break;
        }
    }
    best.1.to_le_bytes()
}

impl Blocks {
    pub(super) fn from_dxgi(format: u32) -> Option<Self> {
        match format {
            DXGI_FORMAT_BC1_UNORM | DXGI_FORMAT_BC1_UNORM_SRGB => Some(Self::Dxt(D3DFMT_DXT1)),
            DXGI_FORMAT_BC2_UNORM | DXGI_FORMAT_BC2_UNORM_SRGB => Some(Self::Dxt(D3DFMT_DXT3)),
            DXGI_FORMAT_BC3_UNORM | DXGI_FORMAT_BC3_UNORM_SRGB => Some(Self::Dxt(D3DFMT_DXT5)),
            DXGI_FORMAT_BC4_UNORM => Some(Self::Channels(1)),
            DXGI_FORMAT_BC5_UNORM => Some(Self::Channels(2)),
            DXGI_FORMAT_BC4_SNORM => Some(Self::Signed(1)),
            DXGI_FORMAT_BC5_SNORM => Some(Self::Signed(2)),
            _ => None,
        }
    }

    pub(super) fn expanded(self) -> (u32, usize) {
        match self {
            Self::Signed(1) => (DXGI_FORMAT_R32_FLOAT, 4),
            Self::Signed(_) => (DXGI_FORMAT_R32G32_FLOAT, 8),
            _ => (DXGI_FORMAT_R8G8B8A8_UNORM, 4),
        }
    }

    pub(super) fn decode(self, data: &[u8], w: usize, h: usize, depth: usize) -> Result<Vec<u8>> {
        let stride = match self {
            Self::Dxt(D3DFMT_DXT1) | Self::Channels(1) | Self::Signed(1) => 8,
            _ => 16,
        };
        let (_, step) = self.expanded();
        let size = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(depth))
            .and_then(|n| n.checked_mul(step))
            .filter(|&n| n <= LIMIT)
            .ok_or(E_OUTOFMEMORY)?;
        if size == 0 {
            return Err(E_INVALIDARG);
        }
        let columns = w.div_ceil(4);
        let per_slice = columns * h.div_ceil(4);
        if data.len() != stride * per_slice * depth {
            return Err(E_FAIL);
        }
        let mut pixels = vec![0; size];
        for (i, block) in data.chunks_exact(stride).enumerate() {
            let z = i / per_slice;
            let x = i % columns * 4;
            let y = (i % per_slice) / columns * 4;
            if let Self::Signed(n) = self {
                for (c, bytes) in block.chunks_exact(8).take(n).enumerate() {
                    let palette = signed_palette(bytes[0] as i8, bytes[1] as i8);
                    let indices = u64::from_le_bytes(bytes.try_into().unwrap()) >> 16;
                    for row in 0..4.min(h - y) {
                        for col in 0..4.min(w - x) {
                            let index = (indices >> (3 * (row * 4 + col))) & 7;
                            let offset = step * ((z * h + y + row) * w + x + col) + c * 4;
                            pixels[offset..offset + 4]
                                .copy_from_slice(&palette[index as usize].to_le_bytes());
                        }
                    }
                }
                continue;
            }
            let mut channels = [[0; 16]; 2];
            if let Self::Channels(n) = self {
                for (dst, src) in channels[..n].iter_mut().zip(block.chunks_exact(8)) {
                    *dst = dxt::decode_alpha_block(src.try_into().unwrap());
                }
            }
            for row in 0..4.min(h - y) {
                for col in 0..4.min(w - x) {
                    let index = row * 4 + col;
                    let rgba = match self {
                        Self::Dxt(code) => {
                            dxt::dxt_pixel(code, block, index).map(|v| (v * 255.0).round() as u8)
                        }
                        Self::Channels(_) => [channels[0][index], channels[1][index], 0, 255],
                        Self::Signed(_) => unreachable!(),
                    };
                    let offset = 4 * ((z * h + y + row) * w + x + col);
                    pixels[offset..offset + 4].copy_from_slice(&rgba);
                }
            }
        }
        Ok(pixels)
    }

    fn encode(self, rgba: &[u8], w: usize, h: usize) -> Result<Vec<u8>> {
        let (_, stride) = self.expanded();
        if w == 0
            || h == 0
            || w.checked_mul(h).and_then(|n| n.checked_mul(stride)) != Some(rgba.len())
        {
            return Err(E_INVALIDARG);
        }
        let channels = match self {
            Self::Dxt(code) => return dxt::encode_dxt(code, w, h, rgba),
            Self::Channels(n) | Self::Signed(n) => n,
        };
        let mut result = Vec::with_capacity(w.div_ceil(4) * h.div_ceil(4) * channels * 8);
        for y in (0..h).step_by(4) {
            for x in (0..w).step_by(4) {
                for c in 0..channels {
                    let offset = |i: usize| {
                        let row = (y + i / 4).min(h - 1);
                        let col = (x + i % 4).min(w - 1);
                        stride * (row * w + col)
                    };
                    let block = if matches!(self, Self::Signed(_)) {
                        encode_signed(std::array::from_fn(|i| {
                            let pos = offset(i) + 4 * c;
                            f32::from_le_bytes(rgba[pos..pos + 4].try_into().unwrap())
                        }))
                    } else {
                        let mut values = std::array::from_fn(|i| rgba[offset(i) + c]);
                        dxt::encode_alpha_block(&mut values)
                    };
                    result.extend_from_slice(&block);
                }
            }
        }
        Ok(result)
    }
}

// D3DX9 uses a finite exponent 31. DXGI half-floats use IEEE binary16
// infinities and NaNs. The remaining range has the same encoding.
fn unpack_half(bits: u16) -> f32 {
    if bits & 0x7c00 == 0x7c00 {
        f32::from_bits(
            (u32::from(bits & 0x8000) << 16) | 0x7f80_0000 | (u32::from(bits & 0x03ff) << 13),
        )
    } else {
        math::float_16_to_32(bits)
    }
}

fn pack_half(value: f32) -> u16 {
    let sign = ((value.to_bits() >> 16) & 0x8000) as u16;
    if value.is_nan() {
        sign | 0x7e00
    } else if value.abs() >= 65520.0 {
        sign | 0x7c00
    } else {
        math::float_32_to_16(value)
    }
}

// R11G11B10_FLOAT has a five-bit exponent biased by 15 and no sign bit.
// Round once, directly at the destination precision. At the smallest
// exponent this also handles subnormals and the transition to normal.
fn pack_unsigned_float(value: f32, fraction_bits: u32) -> u32 {
    let infinity = 31 << fraction_bits;
    if value.is_nan() {
        return (32 << fraction_bits) - 1;
    }
    if value <= 0. {
        return 0;
    }
    if value.is_infinite() {
        return infinity;
    }
    let exponent = (value.to_bits() >> 23).max(113) - 113;
    if exponent >= 30 {
        return infinity - 1;
    }
    let scale = f32::from_bits((127 + 14 + fraction_bits - exponent) << 23);
    let significand = (value * scale).round_ties_even() as u32;
    ((exponent << fraction_bits) + significand).min(infinity - 1)
}

// Only normalized and floating-point formats are converted. Preserve
// unmodified subresources exactly, even for other formats and NaN payloads.
#[derive(Clone, Copy)]
pub(super) enum Texel {
    Unorm([u64; 4]),
    R11G11B10,
    Rgb9e5,
    F32,
    F16,
    Snorm8,
    Snorm16,
}

impl Texel {
    pub(super) fn from_dxgi(format: u32) -> Result<Self> {
        let mask = match format {
            DXGI_R11G11B10_FLOAT => return Ok(Self::R11G11B10),
            DXGI_RGB9E5 => return Ok(Self::Rgb9e5),
            DXGI_FORMAT_R32G32B32A32_FLOAT
            | DXGI_RGB32F
            | DXGI_FORMAT_R32G32_FLOAT
            | DXGI_FORMAT_R32_FLOAT => return Ok(Self::F32),
            DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16_FLOAT | DXGI_FORMAT_R16_FLOAT => {
                return Ok(Self::F16)
            }
            DXGI_RGBA8_SNORM | DXGI_RG8_SNORM | DXGI_R8_SNORM => return Ok(Self::Snorm8),
            DXGI_FORMAT_R16G16B16A16_SNORM | DXGI_RG16_SNORM | DXGI_R16_SNORM => {
                return Ok(Self::Snorm16)
            }
            DXGI_FORMAT_R16G16B16A16_UNORM => {
                [0xffff, 0xffff_0000, 0xffff_0000_0000, 0xffff_0000_0000_0000]
            }
            DXGI_FORMAT_R16G16_UNORM => [0xffff, 0xffff_0000, 0, 0],
            DXGI_FORMAT_R16_UNORM => [0xffff, 0, 0, 0],
            DXGI_FORMAT_R10G10B10A2_UNORM => [0x3ff, 0xffc00, 0x3ff0_0000, 0xc000_0000],
            DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => {
                [0xff, 0xff00, 0xff0000, 0xff000000]
            }
            DXGI_FORMAT_R8G8_UNORM => [0xff, 0xff00, 0, 0],
            DXGI_FORMAT_R8_UNORM => [0xff, 0, 0, 0],
            DXGI_FORMAT_A8_UNORM => [0, 0, 0, 0xff],
            DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => {
                [0xff0000, 0xff00, 0xff, 0xff000000]
            }
            DXGI_FORMAT_B8G8R8X8_UNORM | DXGI_BGRX8_SRGB => [0xff0000, 0xff00, 0xff, 0],
            DXGI_FORMAT_B5G6R5_UNORM => [0xf800, 0x7e0, 0x1f, 0],
            DXGI_FORMAT_B5G5R5A1_UNORM => [0x7c00, 0x3e0, 0x1f, 0x8000],
            _ => {
                log::warn!("D3DX10/11 cannot filter DXGI format {format}");
                return Err(E_NOTIMPL);
            }
        };
        Ok(Self::Unorm(mask))
    }

    /// Decode exactly one pixel of the layout returned by surface_pitch.
    pub(super) fn unpack(self, bytes: &[u8]) -> [f32; 4] {
        let mut out = [0., 0., 0., 1.];
        match self {
            Self::Rgb9e5 => {
                // DXGI R9G9B9E5 has no hidden leading bit. The three
                // unsigned mantissas share an exponent biased by 15.
                let word = u32::from_le_bytes(bytes.try_into().unwrap());
                let scale = 2f32.powi((word >> 27) as i32 - 15 - 9);
                for (channel, shift) in out.iter_mut().zip([0, 9, 18]) {
                    *channel = ((word >> shift) & 511) as f32 * scale;
                }
            }
            Self::R11G11B10 => {
                let word = u32::from_le_bytes(bytes.try_into().unwrap());
                out[0] = unpack_half(((word & 0x7ff) << 4) as u16);
                out[1] = unpack_half((((word >> 11) & 0x7ff) << 4) as u16);
                out[2] = unpack_half(((word >> 22) << 5) as u16);
            }
            Self::Unorm(masks) => {
                let mut buf = [0; 8];
                buf[..bytes.len()].copy_from_slice(bytes);
                let value = u64::from_le_bytes(buf);
                for (c, mask) in out.iter_mut().zip(masks) {
                    if mask != 0 {
                        let shift = mask.trailing_zeros();
                        *c = ((value & mask) >> shift) as f32 / (mask >> shift) as f32;
                    }
                }
            }
            Self::F32 => {
                for (c, src) in out.iter_mut().zip(bytes.chunks_exact(4)) {
                    *c = f32::from_le_bytes(src.try_into().unwrap());
                }
            }
            Self::Snorm8 => {
                for (c, &src) in out.iter_mut().zip(bytes) {
                    *c = (src as i8 as f32 / 127.).max(-1.);
                }
            }
            Self::F16 | Self::Snorm16 => {
                for (c, src) in out.iter_mut().zip(bytes.chunks_exact(2)) {
                    let bits = u16::from_le_bytes(src.try_into().unwrap());
                    *c = if matches!(self, Self::F16) {
                        unpack_half(bits)
                    } else {
                        (bits as i16 as f32 / 32767.).max(-1.)
                    };
                }
            }
        }
        out
    }

    pub(super) fn pack(self, rgba: [f32; 4], bytes: &mut [u8], dither: f32) {
        match self {
            Self::Rgb9e5 => {
                // Choose the smallest common scale whose rounded largest
                // mantissa fits in nine bits. Match DirectXMath's finite
                // range and nearest-even quantization for XMFLOAT3SE.
                let rgb = [rgba[0], rgba[1], rgba[2]].map(|v| v.max(0.).min(65408.));
                let peak = rgb.into_iter().fold(0., f32::max);
                let mut exponent = ((peak.to_bits() >> 23) as i32 - 127 + 16).max(0);
                let mut scale = 2f32.powi(24 - exponent);
                if (peak * scale).round_ties_even() == 512. {
                    exponent += 1;
                    scale *= 0.5;
                }
                let [r, g, b] = rgb.map(|v| (v * scale).round_ties_even() as u32);
                let word = r | (g << 9) | (b << 18) | ((exponent as u32) << 27);
                bytes.copy_from_slice(&word.to_le_bytes());
            }
            Self::R11G11B10 => {
                let word = pack_unsigned_float(rgba[0], 6)
                    | (pack_unsigned_float(rgba[1], 6) << 11)
                    | (pack_unsigned_float(rgba[2], 5) << 22);
                bytes.copy_from_slice(&word.to_le_bytes());
            }
            Self::Unorm(masks) => {
                let mut value = u64::MAX; // unused X8 bits are opaque
                for (c, mask) in rgba.into_iter().zip(masks) {
                    if mask != 0 {
                        let shift = mask.trailing_zeros();
                        let max = (mask >> shift) as f32;
                        let n = (c * max + dither).round().clamp(0., max) as u64;
                        value = (value & !mask) | (n << shift);
                    }
                }
                bytes.copy_from_slice(&value.to_le_bytes()[..bytes.len()]);
            }
            Self::F32 => {
                for (c, dst) in rgba.into_iter().zip(bytes.chunks_exact_mut(4)) {
                    dst.copy_from_slice(&c.to_le_bytes());
                }
            }
            Self::Snorm8 => {
                for (c, dst) in rgba.into_iter().zip(bytes.iter_mut()) {
                    *dst = (c.clamp(-1., 1.) * 127.).round() as i8 as u8;
                }
            }
            Self::F16 | Self::Snorm16 => {
                for (c, dst) in rgba.into_iter().zip(bytes.chunks_exact_mut(2)) {
                    let bits = if matches!(self, Self::F16) {
                        pack_half(c)
                    } else {
                        (c.clamp(-1., 1.) * 32767.).round() as i16 as u16
                    };
                    dst.copy_from_slice(&bits.to_le_bytes());
                }
            }
        }
    }
}

pub(super) const SRGB_IN: u32 = 0x20_0000;
pub(super) const SRGB_OUT: u32 = 0x40_0000;
const DITHER: u32 = 0x8_0000;

pub(super) fn is_srgb(format: u32) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
            | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
            | DXGI_BGRX8_SRGB
            | DXGI_FORMAT_BC1_UNORM_SRGB
            | DXGI_FORMAT_BC2_UNORM_SRGB
            | DXGI_FORMAT_BC3_UNORM_SRGB
    )
}

pub(super) fn resample(
    sub: &DecodedSubresource,
    src: &D3DX10_IMAGE_INFO,
    level: u32,
    dst: &D3DX10_IMAGE_INFO,
    out_level: u32,
    flags: u32,
) -> Result<DecodedSubresource> {
    use std::borrow::Cow;
    use volume_load::{axes, filter_volume};
    let shape = |(w, h, d): (u32, u32, u32)| [w as usize, h as usize, d as usize];
    let from = shape(extent(src, level));
    let to = shape(extent(dst, out_level));
    let [sw, sh, sd] = from;
    let [w, h, d] = to;
    let (row_pitch, slice_pitch, size) = layout(dst, out_level)?;
    let source_blocks = Blocks::from_dxgi(src.Format);
    let dest_blocks = Blocks::from_dxgi(dst.Format);
    let codec = |fmt, blocks: Option<Blocks>, pitch: u32, width| -> Result<(Texel, usize)> {
        if let Some(blocks) = blocks {
            let (format, stride) = blocks.expanded();
            Ok((Texel::from_dxgi(format)?, stride))
        } else {
            Ok((Texel::from_dxgi(fmt)?, pitch as usize / width))
        }
    };
    let (input, src_stride) = codec(src.Format, source_blocks, sub.row_pitch, sw)?;
    let (output, dst_stride) = codec(dst.Format, dest_blocks, row_pitch, w)?;
    let input_size = src_stride * sw * sh * sd;
    let output_size = dst_stride * w * h * d;
    if input_size > LIMIT || output_size > LIMIT {
        return Err(E_OUTOFMEMORY);
    }
    let data = match source_blocks {
        Some(blocks) => Cow::Owned(blocks.decode(&sub.data, sw, sh, sd)?),
        None => Cow::Borrowed(sub.data.as_slice()),
    };
    if data.len() != input_size {
        return Err(E_FAIL);
    }
    let gamma_in = is_srgb(src.Format) || flags & SRGB_IN != 0;
    let gamma_out = is_srgb(dst.Format) || flags & SRGB_OUT != 0;
    let read = |[x, y, z]: [usize; 3]| {
        let offset = ((z * sh + y) * sw + x) * src_stride;
        let mut rgba = input.unpack(&data[offset..offset + src_stride]);
        // D3DX uses simple gamma 2.2, not the piecewise IEC transfer curve.
        if gamma_in {
            for c in &mut rgba[..3] {
                *c = c.powf(2.2);
            }
        }
        rgba
    };
    let mut pixels = vec![0; output_size];
    let mut write = |[x, y, z]: [usize; 3], mut rgba: [f32; 4]| {
        if gamma_out {
            for c in &mut rgba[..3] {
                *c = c.powf(1. / 2.2);
            }
        }
        let offset = ((z * h + y) * w + x) * dst_stride;
        let dither = if flags & DITHER != 0 {
            const BAYER: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
            let phase = (y % 4) * 4 + ((x ^ (z & 1)) % 4);
            (7.5 - BAYER[phase] as f32) / 16.
        } else {
            0.
        };
        output.pack(rgba, &mut pixels[offset..offset + dst_stride], dither);
    };
    let mode = match flags & 7 {
        _ if from == to => 1,
        5 if from.map(|n| (n / 2).max(1)) == to => 3,
        5 => 4,
        mode => mode,
    };
    if mode <= 2 {
        let [u, v, t] = axes(from, to, flags, mode);
        for z in 0..d {
            let sz = t.point(z);
            if sz >= sd {
                break;
            }
            for y in 0..h {
                let sy = v.point(y);
                if sy >= sh {
                    break;
                }
                for x in 0..w {
                    let sx = u.point(x);
                    if sx >= sw {
                        break;
                    }
                    write([x, y, z], read([sx, sy, sz]));
                }
            }
        }
    } else {
        filter_volume(from, to, flags, mode, read, write)?;
    }
    let data = match dest_blocks {
        Some(blocks) => {
            let mut result = Vec::with_capacity(size);
            for slice in pixels.chunks_exact(w * h * dst_stride) {
                result.extend_from_slice(&blocks.encode(slice, w, h)?);
            }
            result
        }
        None => pixels,
    };
    if data.len() != size {
        return Err(E_FAIL);
    }
    Ok(DecodedSubresource {
        data,
        row_pitch,
        slice_pitch,
    })
}

struct Prepared {
    desc: D3DX10_IMAGE_INFO,
    subs: Vec<DecodedSubresource>,
}

// GetImageInfo accepts a header-only DDS. Full texture loads separately
// validate the resource shape and every source subresource's byte range.
enum Encoded {
    Dds(dds::Header),
    Raster(ParsedImageInfo),
}

impl Encoded {
    fn parse(api: Api, bytes: &[u8]) -> Result<Self> {
        if bytes.starts_with(b"DDS ") {
            return dds::parse(api, bytes).map(Self::Dds);
        }
        let parsed = parse_image_info(bytes).map_err(|_| E_FAIL)?;
        if parsed.container == ImageContainer::Bmp {
            bitmap_window(bytes, &parsed)?;
        }
        Ok(Self::Raster(parsed))
    }

    fn info(&self) -> Result<D3DX10_IMAGE_INFO> {
        match self {
            Self::Dds(header) => Ok(header.info),
            Self::Raster(parsed) => {
                let mut info = parsed.to_d3dx10().map_err(|_| E_FAIL)?;
                // WIC containers, including grayscale and high bit-depth PNGs.
                info.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
                Ok(info)
            }
        }
    }
}

unsafe fn prepare(api: Api, opt: Options, bytes: &[u8]) -> Result<Prepared> {
    if bytes.len() > LIMIT {
        return Err(E_OUTOFMEMORY);
    }
    let encoded = Encoded::parse(api, bytes)?;
    // Preserve the existing D3DX11 decoder's TGA and DIB extensions.
    // Neither has a D3DX11_IMAGE_FILE_FORMAT value. Use the decoded RGBA
    // layout internally and leave pSrcInfo alone for these two containers.
    let (source, extension) = match &encoded {
        Encoded::Raster(parsed)
            if matches!(api, Api::D3D11)
                && matches!(parsed.container, ImageContainer::Tga | ImageContainer::Dib) =>
        {
            (
                D3DX10_IMAGE_INFO {
                    Width: parsed.width,
                    Height: parsed.height,
                    Depth: 1,
                    ArraySize: 1,
                    MipLevels: 1,
                    MiscFlags: 0,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    ResourceDimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
                    ImageFileFormat: 0x7fff_ffff, // D3DX11_IFF_FORCE_DWORD
                },
                true,
            )
        }
        _ => (encoded.info()?, false),
    };
    check_shape(api, &source)?;
    let dest = destination(api, source, opt)?;
    let first = if opt.first < source.MipLevels {
        opt.first
    } else {
        0
    };
    let copied = (source.MipLevels - first).min(dest.MipLevels);
    let filter = if extent(&dest, 0) != extent(&source, first)
        || dest.Format != source.Format
        || dest.MipLevels != source.MipLevels
        || matches!(&encoded, Encoded::Dds(header) if header.converted())
    {
        validate_filter(opt.filter)?
    } else {
        1
    };
    let mip_filter = if dest.MipLevels > copied {
        validate_filter(opt.mip_filter)?
    } else {
        1
    };
    let change_gamma = (filter & SRGB_IN != 0) != (filter & SRGB_OUT != 0);

    // Retain real DDS levels per array slice, then generate only the tail
    // that is missing. Never silently return the original compressed texture
    // when a requested conversion or mip-generation step is unsupported.
    let mut input = decode_source(bytes, &encoded, &source)?.into_iter();
    let mut subs = Vec::with_capacity((dest.MipLevels * dest.ArraySize) as usize);
    for _ in 0..source.ArraySize {
        for level in 0..source.MipLevels {
            let sub = input.next().ok_or(E_FAIL)?;
            if level < first || level >= first + copied {
                continue;
            }
            let target = level - first;
            let converted = if source.Format == dest.Format
                && extent(&source, level) == extent(&dest, target)
                && !change_gamma
            {
                sub
            } else {
                resample(&sub, &source, level, &dest, target, filter)?
            };
            subs.push(converted);
        }
        for level in copied..dest.MipLevels {
            let previous = subs.last().ok_or(E_FAIL)?;
            let next = resample(previous, &dest, level - 1, &dest, level, mip_filter)?;
            subs.push(next);
        }
    }
    if !extension && opt.info_out != 0 {
        let ptr = opt.info_out as *mut D3DX10_IMAGE_INFO;
        if !writable(ptr) {
            return Err(E_INVALIDARG);
        }
        ptr.write_unaligned(source);
    }
    Ok(Prepared { desc: dest, subs })
}

#[derive(Clone, Copy)]
struct Target {
    api: Api,
    device: usize,
    view: bool,
    options: Options,
}

// All these COM methods have integer/pointer-only signatures. Use the
// checked method address for this invocation, with no second vtable read.
unsafe fn call(method: usize, this: Object, a: u64, b: u64, c: u64) -> HRESULT {
    crate::call_guest8(method, this as u64, a, b, c, 0, 0, 0, 0) as HRESULT
}

unsafe fn release(object: Object) -> Result<()> {
    let method = checked_method(object, 2)?;
    call(method, object, 0, 0, 0);
    Ok(())
}

impl Target {
    unsafe fn create(self, prepared: &Prepared, out: *mut Object) -> Result<()> {
        if !writable(out) {
            return Err(E_INVALIDARG);
        }
        out.write_unaligned(null_mut());
        let device = self.device as Object;
        let desc = prepared.desc;
        let options = self.options;
        let init: Vec<_> = prepared
            .subs
            .iter()
            .map(|sub| D3D10_SUBRESOURCE_DATA {
                sys_mem: sub.data.as_ptr().cast(),
                sys_mem_pitch: sub.row_pitch,
                sys_mem_slice_pitch: sub.slice_pitch,
            })
            .collect();
        let first = self.api.first_texture_slot();
        if self.view {
            checked_method(device, first + 3)?;
        }
        let create = |slot, ptr: *const c_void| -> Result<Object> {
            let mut object: Object = null_mut();
            let method = checked_method(device, slot)?;
            let hr = call(
                method,
                device,
                ptr as u64,
                init.as_ptr() as u64,
                &mut object as *mut Object as u64,
            );
            if hr < 0 {
                return Err(hr);
            }
            if object.is_null() {
                return Err(E_FAIL);
            }
            Ok(object)
        };
        // ID3D10Device slots 72/73/74 and ID3D11Device slots 4/5/6 use
        // layout-compatible texture descriptors and subresource data.
        let texture = match desc.ResourceDimension {
            D3D11_RESOURCE_DIMENSION_TEXTURE1D => {
                let d = D3D10_TEXTURE1D_DESC {
                    width: desc.Width,
                    mip_levels: desc.MipLevels,
                    array_size: desc.ArraySize,
                    format: desc.Format,
                    usage: options.usage,
                    bind_flags: options.bind,
                    cpu_access_flags: options.cpu,
                    misc_flags: desc.MiscFlags,
                };
                create(first, (&d as *const D3D10_TEXTURE1D_DESC).cast())?
            }
            D3D11_RESOURCE_DIMENSION_TEXTURE2D => {
                let d = D3D10_TEXTURE2D_DESC {
                    width: desc.Width,
                    height: desc.Height,
                    mip_levels: desc.MipLevels,
                    array_size: desc.ArraySize,
                    format: desc.Format,
                    sample_desc: DXGI_SAMPLE_DESC {
                        count: 1,
                        quality: 0,
                    },
                    usage: options.usage,
                    bind_flags: options.bind,
                    cpu_access_flags: options.cpu,
                    misc_flags: desc.MiscFlags,
                };
                create(first + 1, (&d as *const D3D10_TEXTURE2D_DESC).cast())?
            }
            D3D11_RESOURCE_DIMENSION_TEXTURE3D => {
                let d = D3D10_TEXTURE3D_DESC {
                    width: desc.Width,
                    height: desc.Height,
                    depth: desc.Depth,
                    mip_levels: desc.MipLevels,
                    format: desc.Format,
                    usage: options.usage,
                    bind_flags: options.bind,
                    cpu_access_flags: options.cpu,
                    misc_flags: desc.MiscFlags,
                };
                create(first + 2, (&d as *const D3D10_TEXTURE3D_DESC).cast())?
            }
            _ => return Err(E_FAIL),
        };
        let result = if self.view {
            let mut srv: Object = null_mut();
            // A NULL desc selects a default view. Release the temporary
            // texture in both the success and failure paths.
            let release_texture = checked_method(texture, 2)?;
            // CreateTexture is a guest call. Recheck the view slot before
            // invoking it and release the completed texture on failure.
            let method = match checked_method(device, first + 3) {
                Ok(method) => method,
                Err(hr) => {
                    call(release_texture, texture, 0, 0, 0);
                    return Err(hr);
                }
            };
            let hr = call(
                method,
                device,
                texture as u64,
                0,
                &mut srv as *mut Object as u64,
            );
            call(release_texture, texture, 0, 0, 0);
            if hr < 0 {
                return Err(hr);
            }
            if srv.is_null() {
                return Err(E_FAIL);
            }
            srv
        } else {
            texture
        };
        if !writable(out) {
            release(result)?;
            return Err(E_INVALIDARG);
        }
        out.write_unaligned(result);
        Ok(())
    }
}

pub(in crate::misc) enum Input {
    Memory(*const c_void, usize),
    FileA(*const u8),
    FileW(*const u16),
    Resource(Object, usize, bool),
}

pub(super) enum Source {
    Memory(usize, usize),
    File(String, HRESULT, Option<Vec<u8>>),
    Resource(Vec<u8>, bool),
}

unsafe fn input_bytes<'a>(ptr: usize, length: usize) -> Result<&'a [u8]> {
    if length > LIMIT {
        return Err(E_OUTOFMEMORY);
    }
    if ptr == 0 || length == 0 || inaccessible(ptr, length, false).is_some() {
        return Err(E_FAIL);
    }
    Ok(std::slice::from_raw_parts(ptr as *const u8, length))
}

fn read_file(path: &str, missing: HRESULT) -> Result<Vec<u8>> {
    // Never fall back to a direct host path. Bound the read itself as
    // well as the initial length, in case the file grows after opening.
    let host = local_file(path).map_err(|_| missing)?;
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(host)
        .map_err(|_| missing)?;
    let meta = local_metadata(&file, path).map_err(|_| missing)?;
    if meta.len() > LIMIT as u64 {
        return Err(E_OUTOFMEMORY);
    }
    let mut data = Vec::new();
    data.try_reserve_exact(meta.len() as usize)
        .map_err(|_| E_OUTOFMEMORY)?;
    file.take(LIMIT as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| E_FAIL)?;
    if data.len() > LIMIT {
        return Err(E_OUTOFMEMORY);
    }
    Ok(data)
}

// A Windows RT_BITMAP is the DIB part of a BMP, without its 14-byte
// BITMAPFILEHEADER. Reconstruct that header for the shared BMP decoder.
fn bitmap_resource(dib: Vec<u8>) -> Result<Vec<u8>> {
    if dib.len() > LIMIT - 14 {
        return Err(D3DXERR_INVALIDDATA);
    }
    let (_, _, _, pixels) = bitmap_layout(&dib).map_err(|_| D3DXERR_INVALIDDATA)?;
    let offset = 14 + pixels;
    let mut bmp = Vec::with_capacity(dib.len() + 14);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(dib.len() as u32 + 14).to_le_bytes());
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(&(offset as u32).to_le_bytes());
    bmp.extend_from_slice(&dib);
    Ok(bmp)
}

impl Source {
    // Shader processors consume the original RCDATA bytes. A memory
    // snapshot keeps temporary caller buffers alive through deferred work.
    pub(super) unsafe fn shader(api: Api, input: Input) -> Result<Self> {
        match input {
            Input::Resource(module, name, wide) => {
                if name == 0 { return Err(D3DXERR_INVALIDDATA); }
                Self::resource(module, name, wide, false, false)
            }
            Input::Memory(ptr, len) => {
                let bytes = input_bytes(ptr as usize, len)?;
                Ok(Self::Resource(bytes.to_vec(), false))
            }
            other => Self::new(api, other),
        }
    }

    unsafe fn resource(
        module: Object,
        name: usize,
        wide: bool,
        bitmap: bool,
        image: bool,
    ) -> Result<Self> {
        // Resource loaders expose the original bytes. Only image decoding
        // needs a synthetic BMP file header for a raw RT_BITMAP DIB.
        let bytes = if let Some(bytes) = resource_bytes(module, 10, name, wide, LIMIT) {
            bytes
        } else if bitmap {
            let dib = resource_bytes(module, 2, name, wide, LIMIT).ok_or(D3DXERR_INVALIDDATA)?;
            if image {
                bitmap_resource(dib)?
            } else {
                dib
            }
        } else {
            return Err(D3DXERR_INVALIDDATA);
        };
        if bytes.is_empty() {
            return Err(D3DXERR_INVALIDDATA);
        }
        Ok(Self::Resource(bytes, false))
    }

    unsafe fn new(api: Api, input: Input) -> Result<Self> {
        match input {
            Input::Memory(ptr, len) => {
                if ptr.is_null() {
                    return Err(E_FAIL);
                }
                Ok(Self::Memory(ptr as usize, len))
            }
            Input::FileA(name) => {
                if name.is_null() {
                    return Err(E_FAIL);
                }
                Ok(Self::File(
                    u8::read(name, 261).map_err(|_| E_FAIL)?,
                    api.file_not_found(),
                    None,
                ))
            }
            Input::FileW(name) => {
                if name.is_null() {
                    return Err(E_FAIL);
                }
                Ok(Self::File(
                    u16::read(name, 261).map_err(|_| E_FAIL)?,
                    api.file_not_found(),
                    None,
                ))
            }
            Input::Resource(module, name, wide) => Self::resource(module, name, wide, true, true),
        }
    }

    pub(super) fn load(&mut self) -> Result<()> {
        match self {
            // Every Load retries the file. A failed reload leaves the
            // previous successful Decompress data intact.
            Self::File(name, missing, bytes) => *bytes = Some(read_file(name, *missing)?),
            Self::Resource(_, loaded) => *loaded = true,
            Self::Memory(..) => {}
        }
        Ok(())
    }

    pub(super) fn data(&self) -> Result<(usize, usize)> {
        match self {
            Self::Memory(ptr, size) => Ok((*ptr, *size)),
            Self::File(_, _, Some(bytes)) | Self::Resource(bytes, true) => {
                Ok((bytes.as_ptr() as usize, bytes.len()))
            }
            Self::File(_, _, None) | Self::Resource(_, false) => Err(E_FAIL),
        }
    }
}

// These are three-method ID3DXDataLoader/Processor interfaces, without
// IUnknown slots. Keep all Rust ownership outside the guest-writable token.
// A callback may destroy an object, so pin the state by Arc for a call
// and release the registry lock before any I/O or guest dispatch.
struct Processor {
    target: Target,
    release_device: usize,
    prepared: Mutex<Option<Arc<Prepared>>>,
}

impl Drop for Processor {
    fn drop(&mut self) {
        unsafe {
            call(self.release_device, self.target.device as Object, 0, 0, 0);
        }
    }
}

#[derive(Clone)]
enum Native {
    Loader(Arc<Mutex<Source>>),
    Processor(Arc<Processor>),
    Shader(Arc<super::shader::Processor>),
    Info(Api, usize),
}

struct Interface {
    token: Arc<AtomicUsize>,
    state: Native,
}

fn interfaces() -> &'static Mutex<HashMap<usize, Interface>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Interface>>> = OnceLock::new();
    TABLE.get_or_init(Mutex::default)
}

pub(super) fn register_shader(processor: super::shader::Processor) -> Object {
    register(Native::Shader(Arc::new(processor)))
}

fn register(state: Native) -> Object {
    static PROCESSOR: OnceLock<[usize; 3]> = OnceLock::new();
    static LOADER: OnceLock<[usize; 3]> = OnceLock::new();
    let table = match state {
        Native::Processor(_) | Native::Shader(_) | Native::Info(..) => register_vtable_once(&PROCESSOR, || {
            [
                processor_process as *const () as usize,
                processor_create as *const () as usize,
                processor_destroy as *const () as usize,
            ]
        }),
        Native::Loader(_) => register_vtable_once(&LOADER, || {
            [
                loader_load as *const () as usize,
                loader_decompress as *const () as usize,
                loader_destroy as *const () as usize,
            ]
        }),
    };
    let token = Arc::new(AtomicUsize::new(table as usize));
    let address = Arc::as_ptr(&token) as usize;
    interfaces()
        .lock()
        .unwrap()
        .insert(address, Interface { token, state });
    address as Object
}

fn native(this: Object) -> Option<Native> {
    interfaces()
        .lock()
        .unwrap()
        .get(&(this as usize))
        .map(|entry| entry.state.clone())
}

fn destroy(this: Object, processor: bool) -> Option<HRESULT> {
    let mut table = interfaces().lock().unwrap();
    let entry = table.get(&(this as usize))?;
    if matches!(entry.state, Native::Loader(_)) == processor {
        return None;
    }
    let object = table.remove(&(this as usize));
    drop(table);
    drop(object);
    Some(S_OK)
}

fn new_info_processor(api: Api, info: *mut D3DX10_IMAGE_INFO) -> Object {
    register(Native::Info(api, info as usize))
}

pub(super) unsafe fn make_loader(api: Api, input: Input, out: *mut Object) -> HRESULT {
    if !writable(out) {
        return E_FAIL;
    }
    let source = match input {
        Input::Resource(module, name, wide) => {
            Source::resource(module, name, wide, matches!(api, Api::D3D10), false)
        }
        other => Source::new(api, other),
    };
    status(source.and_then(|src| {
        if let Source::Memory(ptr, len) = src {
            if len != 0 {
                input_bytes(ptr, len)?;
            }
        }
        out.write_unaligned(register(Native::Loader(Arc::new(Mutex::new(src)))));
        Ok(())
    }))
}

pub(in crate::misc) unsafe fn make_info_processor(
    api: Api,
    info: *mut D3DX10_IMAGE_INFO,
    out: *mut Object,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(new_info_processor(api, info));
    S_OK
}

// The info processor accepts a null destination at construction. Check
// non-null storage at Process time, when the caller actually uses it.
unsafe fn inspect(api: Api, data: usize, size: usize, out: *mut D3DX10_IMAGE_INFO) -> Result<()> {
    if size > isize::MAX as usize {
        return Err(E_FAIL);
    }
    let bytes = input_bytes(data, size)?;
    let info = Encoded::parse(api, bytes)?.info()?;
    if !out.is_null() {
        if !writable(out) {
            return Err(E_INVALIDARG);
        }
        out.write_unaligned(info);
    }
    Ok(())
}

unsafe fn new_processor(target: Target) -> Result<Object> {
    let device = target.device as Object;
    let add_ref = checked_method(device, 1)?;
    let release_device = checked_method(device, 2)?;
    call(add_ref, device, 0, 0, 0);
    Ok(register(Native::Processor(Arc::new(Processor {
        target,
        release_device,
        prepared: Mutex::new(None),
    }))))
}

pub(super) unsafe fn invoke_loader_load(loader: Object) -> Option<HRESULT> {
    let Native::Loader(src) = native(loader)? else {
        return None;
    };
    let hr = status(src.lock().unwrap().load());
    Some(hr)
}

pub(super) unsafe fn invoke_loader_decompress(
    loader: Object,
    out: *mut Object,
    size: *mut usize,
) -> Option<HRESULT> {
    let Native::Loader(src) = native(loader)? else {
        return None;
    };
    if !writable(out)
        || !writable(size)
        || overlap(out, size)
        || overlap(out, loader.cast::<usize>())
        || overlap(size, loader.cast::<usize>())
    {
        return Some(E_INVALIDARG);
    }
    let source = src.lock().unwrap();
    Some(status(source.data().and_then(|(addr, len)| {
        // Memory loaders return the original pointer even for size zero.
        if len != 0 {
            input_bytes(addr, len)?;
        }
        out.write_unaligned(addr as Object);
        size.write_unaligned(len);
        Ok(())
    })))
}

pub(super) unsafe fn invoke_loader_destroy(loader: Object) -> Option<HRESULT> {
    destroy(loader, false)
}

pub(super) unsafe fn invoke_proc_process(
    processor: Object,
    data: Object,
    size: usize,
) -> Option<HRESULT> {
    let p = match native(processor)? {
        Native::Loader(_) => return None,
        Native::Info(api, addr) => {
            return Some(status(inspect(api, data as usize, size, addr as *mut _)))
        }
        Native::Shader(p) => return Some(p.process(data, size)),
        Native::Processor(p) => p,
    };
    let mut staged = p.prepared.lock().unwrap();
    *staged = None;
    let prepared = input_bytes(data as usize, size)
        .and_then(|bytes| prepare(p.target.api, p.target.options, bytes));
    Some(status(
        prepared.map(|image| *staged = Some(Arc::new(image))),
    ))
}

pub(super) unsafe fn invoke_proc_create_device_object(
    processor: Object,
    out: *mut Object,
) -> Option<HRESULT> {
    let p = match native(processor)? {
        Native::Loader(_) => return None,
        Native::Info(..) => return Some(S_OK), // Metadata was produced by Process.
        Native::Shader(p) => return Some(p.create(out)),
        Native::Processor(p) => p,
    };
    let image = p.prepared.lock().unwrap().clone();
    Some(match image {
        None => E_FAIL,
        Some(image) => status(p.target.create(&image, out)),
    })
}

pub(super) unsafe fn invoke_proc_destroy(processor: Object) -> Option<HRESULT> {
    destroy(processor, true)
}

unsafe extern "win64" fn loader_load(this: Object) -> HRESULT {
    invoke_loader_load(this).unwrap_or(E_INVALIDARG)
}

unsafe extern "win64" fn loader_decompress(
    this: Object,
    out: *mut Object,
    size: *mut usize,
) -> HRESULT {
    invoke_loader_decompress(this, out, size).unwrap_or(E_INVALIDARG)
}

unsafe extern "win64" fn loader_destroy(this: Object) -> HRESULT {
    invoke_loader_destroy(this).unwrap_or(E_INVALIDARG)
}

unsafe extern "win64" fn processor_process(this: Object, data: Object, size: usize) -> HRESULT {
    invoke_proc_process(this, data, size).unwrap_or(E_INVALIDARG)
}

unsafe extern "win64" fn processor_create(this: Object, out: *mut Object) -> HRESULT {
    invoke_proc_create_device_object(this, out).unwrap_or(E_INVALIDARG)
}

unsafe extern "win64" fn processor_destroy(this: Object) -> HRESULT {
    invoke_proc_destroy(this).unwrap_or(E_INVALIDARG)
}

unsafe fn make_processor(
    api: Api,
    view: bool,
    device: Object,
    load: *const LoadInfo,
    out: *mut Object,
) -> HRESULT {
    if device.is_null() || !writable(out) {
        return E_INVALIDARG;
    }
    let result = Options::read(load).and_then(|options| {
        new_processor(Target {
            api,
            device: device as usize,
            view,
            options,
        })
    });
    status(result.and_then(|p| {
        if !writable(out) {
            let _ = invoke_proc_destroy(p);
            return Err(E_INVALIDARG);
        }
        out.write_unaligned(p);
        Ok(())
    }))
}

// A guest pump may synchronously run and destroy the loader and processor
// inside AddWorkItem, even when it rejects the submission. Pin both token
// addresses until it returns so rejection cleanup can never remove an
// unrelated object that reused the address. No lock crosses the callback.
pub(super) unsafe fn submit(
    source: Source,
    processor: Object,
    pump: Object,
    out: *mut Object,
    result: *mut HRESULT,
) -> HRESULT {
    let loader = register(Native::Loader(Arc::new(Mutex::new(source))));
    let tokens = {
        let table = interfaces().lock().unwrap();
        [loader, processor].map(|ptr| table.get(&(ptr as usize)).map(|i| Arc::clone(&i.token)))
    };
    let hr = if tokens.iter().all(Option::is_some) {
        async_io::submit_to_pump(pump, loader, processor, result, out)
    } else {
        E_INVALIDARG
    };
    if hr < 0 {
        let _ = invoke_loader_destroy(loader);
        let _ = invoke_proc_destroy(processor);
    }
    hr
}

pub(in crate::misc) unsafe fn get_info(
    api: Api,
    input: Input,
    pump: Object,
    info: *mut D3DX10_IMAGE_INFO,
    result: *mut HRESULT,
) -> HRESULT {
    if (!info.is_null() && !writable(info))
        || (!result.is_null() && !writable(result))
        || overlap(info, result)
    {
        return E_INVALIDARG;
    }
    let mut source = match Source::new(api, input) {
        Ok(source) => source,
        Err(hr) => return hr,
    };
    if !pump.is_null() {
        if let Err(hr) = checked_method(pump, 3) {
            return hr;
        }
        return submit(
            source,
            new_info_processor(api, info),
            pump,
            null_mut(),
            result,
        );
    }
    let hr = status(source.load().and_then(|_| {
        let (ptr, size) = source.data()?;
        inspect(api, ptr, size, info)
    }));
    if writable(result) {
        result.write_unaligned(hr);
    }
    hr
}

#[allow(clippy::too_many_arguments)]
pub(in crate::misc) unsafe fn create(
    api: Api,
    device: Object,
    input: Input,
    load: *const LoadInfo,
    pump: Object,
    view: bool,
    out: *mut Object,
    result: *mut HRESULT,
) -> HRESULT {
    if device.is_null()
        || !writable(out)
        || (!result.is_null() && !writable(result))
        || overlap(out, result)
    {
        return E_INVALIDARG;
    }
    let mut source = match Source::new(api, input) {
        Ok(src) => src,
        Err(hr) => return hr,
    };
    let options = match Options::read(load) {
        Ok(opt) => opt,
        Err(hr) => return hr,
    };
    let info = options.info_out as *mut D3DX10_IMAGE_INFO;
    if overlap(info, out) || overlap(info, result) {
        return E_INVALIDARG;
    }
    let target = Target {
        api,
        device: device as usize,
        view,
        options,
    };
    if !pump.is_null() {
        if let Err(hr) = checked_method(pump, 3) {
            return hr;
        }
        let processor = match new_processor(target) {
            Ok(proc) => proc,
            Err(hr) => return hr,
        };
        // AddRef may reenter the guest. Avoid submitting a stale pump or
        // allowing native queue callbacks to write to invalidated outputs.
        let valid = if !writable(out) || (!result.is_null() && !writable(result)) {
            Err(E_INVALIDARG)
        } else {
            checked_method(pump, 3)
        };
        if let Err(hr) = valid {
            let _ = invoke_proc_destroy(processor);
            return hr;
        }
        return submit(source, processor, pump, out, result);
    }
    let hr = status(source.load().and_then(|_| {
        let (ptr, len) = source.data()?;
        let prepared = prepare(target.api, options, input_bytes(ptr, len)?)?;
        target.create(&prepared, out)
    }));
    if !result.is_null() && writable(result) {
        result.write_unaligned(hr);
    }
    hr
}

pub unsafe extern "win64" fn D3DX10CreateTextureFromMemory(
    device: Object,
    data: *const c_void,
    size: usize,
    load: *const LoadInfo,
    pump: Object,
    out: *mut Object,
    result: *mut HRESULT,
) -> HRESULT {
    create(
        Api::D3D10,
        device,
        Input::Memory(data, size),
        load,
        pump,
        false,
        out,
        result,
    )
}

pub unsafe extern "win64" fn D3DX10CreateTextureFromFileA(
    device: Object,
    name: *const u8,
    load: *const LoadInfo,
    pump: Object,
    out: *mut Object,
    result: *mut HRESULT,
) -> HRESULT {
    create(
        Api::D3D10,
        device,
        Input::FileA(name),
        load,
        pump,
        false,
        out,
        result,
    )
}

pub unsafe extern "win64" fn D3DX10CreateTextureFromFileW(
    device: Object,
    name: *const u16,
    load: *const LoadInfo,
    pump: Object,
    out: *mut Object,
    result: *mut HRESULT,
) -> HRESULT {
    create(
        Api::D3D10,
        device,
        Input::FileW(name),
        load,
        pump,
        false,
        out,
        result,
    )
}

pub unsafe extern "win64" fn D3DX10CreateTextureFromResourceA(
    device: Object,
    module: Object,
    name: *const u8,
    load: *const LoadInfo,
    pump: Object,
    out: *mut Object,
    result: *mut HRESULT,
) -> HRESULT {
    create(
        Api::D3D10,
        device,
        Input::Resource(module, name as usize, false),
        load,
        pump,
        false,
        out,
        result,
    )
}

pub unsafe extern "win64" fn D3DX10CreateTextureFromResourceW(
    device: Object,
    module: Object,
    name: *const u16,
    load: *const LoadInfo,
    pump: Object,
    out: *mut Object,
    result: *mut HRESULT,
) -> HRESULT {
    create(
        Api::D3D10,
        device,
        Input::Resource(module, name as usize, true),
        load,
        pump,
        false,
        out,
        result,
    )
}

pub unsafe extern "win64" fn D3DX10CreateShaderResourceViewFromMemory(
    device: Object,
    data: *const c_void,
    size: usize,
    load: *const LoadInfo,
    pump: Object,
    out: *mut Object,
    result: *mut HRESULT,
) -> HRESULT {
    create(
        Api::D3D10,
        device,
        Input::Memory(data, size),
        load,
        pump,
        true,
        out,
        result,
    )
}

pub unsafe extern "win64" fn D3DX10CreateShaderResourceViewFromFileA(
    device: Object,
    name: *const u8,
    load: *const LoadInfo,
    pump: Object,
    out: *mut Object,
    result: *mut HRESULT,
) -> HRESULT {
    create(
        Api::D3D10,
        device,
        Input::FileA(name),
        load,
        pump,
        true,
        out,
        result,
    )
}

pub unsafe extern "win64" fn D3DX10CreateShaderResourceViewFromFileW(
    device: Object,
    name: *const u16,
    load: *const LoadInfo,
    pump: Object,
    out: *mut Object,
    result: *mut HRESULT,
) -> HRESULT {
    create(
        Api::D3D10,
        device,
        Input::FileW(name),
        load,
        pump,
        true,
        out,
        result,
    )
}

pub unsafe extern "win64" fn D3DX10CreateShaderResourceViewFromResourceA(
    device: Object,
    module: Object,
    name: *const u8,
    load: *const LoadInfo,
    pump: Object,
    out: *mut Object,
    result: *mut HRESULT,
) -> HRESULT {
    create(
        Api::D3D10,
        device,
        Input::Resource(module, name as usize, false),
        load,
        pump,
        true,
        out,
        result,
    )
}

pub unsafe extern "win64" fn D3DX10CreateShaderResourceViewFromResourceW(
    device: Object,
    module: Object,
    name: *const u16,
    load: *const LoadInfo,
    pump: Object,
    out: *mut Object,
    result: *mut HRESULT,
) -> HRESULT {
    create(
        Api::D3D10,
        device,
        Input::Resource(module, name as usize, true),
        load,
        pump,
        true,
        out,
        result,
    )
}

pub unsafe extern "win64" fn D3DX10CreateAsyncTextureProcessor(
    device: Object,
    load: *const LoadInfo,
    out: *mut Object,
) -> HRESULT {
    make_processor(Api::D3D10, false, device, load, out)
}

pub unsafe extern "win64" fn D3DX10CreateAsyncShaderResourceViewProcessor(
    device: Object,
    load: *const LoadInfo,
    out: *mut Object,
) -> HRESULT {
    make_processor(Api::D3D10, true, device, load, out)
}

pub unsafe extern "win64" fn D3DX11CreateAsyncTextureProcessor(
    device: Object,
    load: *const LoadInfo,
    out: *mut Object,
) -> HRESULT {
    make_processor(Api::D3D11, false, device, load, out)
}

pub unsafe extern "win64" fn D3DX11CreateAsyncShaderResourceViewProcessor(
    device: Object,
    load: *const LoadInfo,
    out: *mut Object,
) -> HRESULT {
    make_processor(Api::D3D11, true, device, load, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    const DENIED: HRESULT = 0x8007_0005u32 as i32;
    const PENDING: HRESULT = 0x8000_000au32 as i32;

    // Three separate COM identities. Capture what the device sees so that
    // tests assert all descriptor fields, slice order and bytes of every mip.
    #[repr(C)]
    struct Counted {
        table: *const usize,
        refs: u32,
    }

    #[repr(C)]
    struct Mock {
        owner: Counted,
        texture: Counted,
        srv: Counted,
        tex_result: HRESULT,
        srv_result: HRESULT,
        desc: Vec<u32>,
        pixels: Vec<DecodedSubresource>,
    }

    impl Mock {
        fn new(api: Api) -> Self {
            static D10: OnceLock<[usize; 76]> = OnceLock::new();
            static D11: OnceLock<[usize; 76]> = OnceLock::new();
            static UNKNOWN: OnceLock<[usize; 3]> = OnceLock::new();
            let unknown = register_vtable_once(&UNKNOWN, || {
                [
                    0,
                    add_ref as *const () as usize,
                    release_ref as *const () as usize,
                ]
            });
            let methods = register_vtable_once(
                match api {
                    Api::D3D10 => &D10,
                    Api::D3D11 => &D11,
                },
                || {
                    let mut v = [0; 76];
                    v[1] = add_ref as *const () as usize;
                    v[2] = release_ref as *const () as usize;
                    let first = match api {
                        Api::D3D10 => 72,
                        Api::D3D11 => 4,
                    };
                    v[first] = tex1 as *const () as usize;
                    v[first + 1] = tex2 as *const () as usize;
                    v[first + 2] = tex3 as *const () as usize;
                    v[first + 3] = srv as *const () as usize;
                    v
                },
            );
            Self {
                owner: Counted {
                    table: methods,
                    refs: 1,
                },
                texture: Counted {
                    table: unknown,
                    refs: 0,
                },
                srv: Counted {
                    table: unknown,
                    refs: 0,
                },
                tex_result: S_OK,
                srv_result: S_OK,
                desc: Vec::new(),
                pixels: Vec::new(),
            }
        }
        fn ptr(&mut self) -> Object {
            std::ptr::from_mut(self).cast()
        }
        fn counts(&self) -> (u32, u32, u32) {
            (self.owner.refs, self.texture.refs, self.srv.refs)
        }
        unsafe fn load(
            &mut self,
            bytes: &[u8],
            load: *const LoadInfo,
            out: *mut Object,
        ) -> HRESULT {
            D3DX10CreateTextureFromMemory(
                self.ptr(),
                bytes.as_ptr().cast(),
                bytes.len(),
                load,
                null_mut(),
                out,
                null_mut(),
            )
        }
    }

    unsafe extern "win64" fn add_ref(this: Object) -> u32 {
        let r = &mut (*this.cast::<Counted>()).refs;
        *r += 1;
        *r
    }
    unsafe extern "win64" fn release_ref(this: Object) -> u32 {
        let r = &mut (*this.cast::<Counted>()).refs;
        *r -= 1;
        *r
    }
    unsafe extern "win64" fn srv(
        this: Object,
        texture: Object,
        desc: Object,
        out: *mut Object,
    ) -> HRESULT {
        let device = &mut *this.cast::<Mock>();
        if !desc.is_null()
            || texture != std::ptr::from_mut(&mut device.texture).cast()
            || device.texture.refs == 0
        {
            return E_FAIL;
        }
        if device.srv_result < 0 {
            return device.srv_result;
        }
        device.srv.refs += 1;
        out.write_unaligned(std::ptr::from_mut(&mut device.srv).cast());
        S_OK
    }
    unsafe fn upload<const N: usize>(
        this: Object,
        desc: *const [u32; N],
        data: *const D3D10_SUBRESOURCE_DATA,
        out: *mut Object,
    ) -> HRESULT {
        let device = &mut *this.cast::<Mock>();
        if device.tex_result < 0 {
            return device.tex_result;
        }
        let fields = desc.read_unaligned();
        let (depth, mips, layers) = match N {
            8 => (1, fields[1], fields[2]),
            11 => (1, fields[2], fields[3]),
            _ => (fields[2], fields[3], 1),
        };
        device.desc = fields.to_vec();
        device.pixels.clear();
        for i in 0..mips * layers {
            let init = data.add(i as usize).read_unaligned();
            let length = init.sys_mem_slice_pitch as usize * (depth >> (i % mips)).max(1) as usize;
            device.pixels.push(DecodedSubresource {
                data: std::slice::from_raw_parts(init.sys_mem.cast::<u8>(), length).to_vec(),
                row_pitch: init.sys_mem_pitch,
                slice_pitch: init.sys_mem_slice_pitch,
            });
        }
        device.texture.refs += 1;
        out.write_unaligned(std::ptr::from_mut(&mut device.texture).cast());
        S_OK
    }
    unsafe extern "win64" fn tex1(
        this: Object,
        desc: *const [u32; 8],
        data: *const D3D10_SUBRESOURCE_DATA,
        out: *mut Object,
    ) -> HRESULT {
        upload(this, desc, data, out)
    }
    unsafe extern "win64" fn tex2(
        this: Object,
        desc: *const [u32; 11],
        data: *const D3D10_SUBRESOURCE_DATA,
        out: *mut Object,
    ) -> HRESULT {
        upload(this, desc, data, out)
    }
    unsafe extern "win64" fn tex3(
        this: Object,
        desc: *const [u32; 9],
        data: *const D3D10_SUBRESOURCE_DATA,
        out: *mut Object,
    ) -> HRESULT {
        upload(this, desc, data, out)
    }

    fn put(data: &mut [u8], at: usize, value: u32) {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn bmp() -> Vec<u8> {
        let mut b = vec![0; 54];
        b[..2].copy_from_slice(b"BM");
        for (at, value) in [
            (2, 70),
            (10, 54),
            (14, 40),
            (18, 2),
            (22, 2),
            (26, 0x0018_0001),
            (34, 16),
        ] {
            put(&mut b, at, value);
        }
        // Two bottom-up BGR rows with nonzero DWORD padding.
        b.extend_from_slice(&[
            255, 0, 0, 255, 255, 255, 99, 99, 0, 0, 255, 0, 255, 0, 99, 99,
        ]);
        b
    }

    fn dds(
        dimension: u32,
        size: [u32; 3],
        mips: u32,
        layers: u32,
        format: u32,
        cube: bool,
    ) -> Vec<u8> {
        let mut b = vec![0; 148];
        b[..4].copy_from_slice(b"DDS ");
        for (at, value) in [
            (4, 124),
            (8, 0x82_1007),
            (12, size[1]),
            (16, size[0]),
            (24, size[2]),
            (28, mips),
            (76, 32),
            (80, 4),
            (84, u32::from_le_bytes(*b"DX10")),
            (108, 0x1000),
            (128, format),
            (132, dimension),
            (136, if cube { 4 } else { 0 }),
            (140, layers),
        ] {
            put(&mut b, at, value);
        }
        let mut marker = 1;
        for _ in 0..layers * if cube { 6 } else { 1 } {
            for m in 0..mips {
                let (_, pitch) =
                    surface_pitch(format, (size[0] >> m).max(1), (size[1] >> m).max(1)).unwrap();
                for _ in 0..(size[2] >> m).max(1) {
                    b.resize(b.len() + pitch as usize, marker);
                    marker += 1;
                }
            }
        }
        b
    }

    #[test]
    fn unaligned_bmp_and_actual_mip_pixels_reach_the_device() {
        let mut device = Mock::new(Api::D3D10);
        let mut input = vec![0x55];
        input.extend_from_slice(&bmp());
        let mut source = [0xa5u8; 38];
        let mut options = [0xa5u8; 58];
        let mut object = [0xa5u8; 10];
        let mut completion = [0xa5u8; 6];
        unsafe {
            let load = LoadInfo {
                pSrcInfo: source.as_mut_ptr().add(1).cast(),
                ..LoadInfo::default()
            };
            let req = options.as_mut_ptr().add(1).cast::<LoadInfo>();
            req.write_unaligned(load);
            let original = options;
            let out = object.as_mut_ptr().add(1).cast();
            let hr = completion.as_mut_ptr().add(1).cast();
            assert_eq!(
                D3DX10CreateTextureFromMemory(
                    device.ptr(),
                    input.as_ptr().add(1).cast(),
                    input.len() - 1,
                    req,
                    null_mut(),
                    out,
                    hr
                ),
                S_OK
            );
            assert_eq!(hr.read_unaligned(), S_OK);
            assert_eq!(options, original);
            let info = load.pSrcInfo.read_unaligned();
            assert_eq!(
                (
                    info.Width,
                    info.Height,
                    info.MipLevels,
                    info.Format,
                    info.ImageFileFormat
                ),
                (2, 2, 1, 28, 0)
            );
            assert_eq!(device.desc, [2, 2, 2, 1, 28, 1, 0, 0, 8, 0, 0]);
            assert_eq!(device.pixels.len(), 2);
            let first = &device.pixels[0];
            assert_eq!((first.row_pitch, first.slice_pitch), (8, 16));
            assert_eq!(
                first.data,
                [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255]
            );
            assert_eq!(device.pixels[1].data, [128, 128, 128, 255]);
            assert_eq!(device.counts(), (1, 1, 0));
            release(out.read_unaligned()).unwrap();
            assert_eq!(device.counts(), (1, 0, 0));
        }
        for buf in [&source[..], &options[..], &object[..], &completion[..]] {
            assert_eq!((buf[0], buf[buf.len() - 1]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn dds_mips_arrays_cube_faces_and_volumes_preserve_subresource_order() {
        let mut device = Mock::new(Api::D3D10);
        let mut out = null_mut();
        let from_file = LoadInfo {
            MipLevels: FROM_FILE,
            ..LoadInfo::default()
        };
        unsafe {
            let mut array = dds(2, [2, 1, 1], 2, 2, 28, false);
            put(&mut array, 8, 0x1007); // valid mip count, no DDSD_MIPMAPCOUNT flag
            assert_eq!(device.load(&array, &from_file, &mut out), S_OK);
            assert_eq!(device.desc, [2, 2, 2, 28, 0, 8, 0, 0]);
            assert_eq!(
                device.pixels.iter().map(|p| p.data[0]).collect::<Vec<_>>(),
                [1, 2, 3, 4]
            );
            release(out).unwrap();
            let last = LoadInfo {
                FirstMipLevel: 1,
                Width: 1,
                MipLevels: 1,
                ..LoadInfo::default()
            };
            assert_eq!(device.load(&array, &last, &mut out), S_OK);
            assert_eq!(device.desc, [1, 1, 2, 28, 0, 8, 0, 0]);
            assert_eq!(
                device.pixels.iter().map(|p| p.data[0]).collect::<Vec<_>>(),
                [2, 4]
            );
            release(out).unwrap();
            let cube = dds(3, [4, 4, 1], 1, 1, 71, true);
            assert_eq!(device.load(&cube, &from_file, &mut out), S_OK);
            assert_eq!(device.desc, [4, 4, 1, 6, 71, 1, 0, 0, 8, 0, 4]);
            for (i, p) in device.pixels.iter().enumerate() {
                assert_eq!((p.row_pitch, p.slice_pitch), (8, 8));
                assert_eq!(p.data, [i as u8 + 1; 8]);
            }
            release(out).unwrap();
            let volume = dds(4, [2, 2, 2], 1, 1, 28, false);
            assert_eq!(device.load(&volume, null(), &mut out), S_OK);
            assert_eq!(device.desc, [2, 2, 2, 2, 28, 0, 8, 0, 0]);
            assert_eq!(device.pixels[0].data[..16], [1; 16]);
            assert_eq!(device.pixels[0].data[16..], [2; 16]);
            assert_eq!(device.pixels[1].data, [2; 4]);
            release(out).unwrap();
            assert_eq!(device.load(&cube, null(), &mut out), S_OK);
            assert_eq!(device.pixels.len(), 18);
            for i in 0..6 {
                assert_eq!(device.pixels[3 * i].data, [i as u8 + 1; 8]);
            }
            release(out).unwrap();
            // No BC7 mip synthesis. An explicit request for that conversion
            // cannot silently hand back just the six source faces.
            let bc7 = dds(3, [4, 4, 1], 1, 1, DXGI_FORMAT_BC7_UNORM, true);
            let old = out;
            assert_eq!(device.load(&bc7, null(), &mut out), E_FAIL);
            let options = Options::read(null()).unwrap();
            assert!(matches!(prepare(Api::D3D11, options, &bc7), Err(E_NOTIMPL)));
            assert_eq!(old, out);
            assert_eq!(device.counts(), (1, 0, 0));
        }
    }

    #[test]
    fn header_only_dds_info_uses_the_actual_mip_count_without_loading_pixels() {
        let mut header = dds(3, [4, 4, 1], 2, 2, DXGI_FORMAT_R8G8B8A8_UNORM, false);
        header.truncate(148);
        put(&mut header, 8, 0x1007);
        let info = Encoded::parse(Api::D3D10, &header).unwrap().info().unwrap();
        assert_eq!((info.ArraySize, info.MipLevels), (2, 2));
        unsafe {
            let mut device = Mock::new(Api::D3D10);
            let mut out = null_mut();
            assert_eq!(device.load(&header, null(), &mut out), E_FAIL);
            assert!(device.desc.is_empty());
        }
        put(&mut header, 28, 32);
        assert!(Encoded::parse(Api::D3D10, &header).is_err());
    }

    #[test]
    fn compressed_mips_preserve_color_alpha_and_channel_order() {
        let mut device = Mock::new(Api::D3D10);
        let mut out = null_mut();
        let rgba = LoadInfo {
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            ..LoadInfo::default()
        };
        for (fmt, pixel) in [
            (DXGI_FORMAT_BC1_UNORM, [255, 0, 0, 255]),
            (DXGI_FORMAT_BC2_UNORM, [255, 0, 0, 136]),
            (DXGI_FORMAT_BC3_UNORM, [255, 0, 0, 200]),
            (DXGI_FORMAT_BC4_UNORM, [127, 0, 0, 255]),
            (DXGI_FORMAT_BC5_UNORM, [127, 222, 0, 255]),
        ] {
            let mut image = dds(3, [4, 4, 1], 1, 1, fmt, false);
            let block = &mut image[148..];
            block.fill(0);
            // Constant color blocks use selector zero at every texel.
            if fmt <= DXGI_FORMAT_BC3_UNORM {
                let color = block.len() - 8;
                block[color + 1] = 0xf8; // red RGB565 endpoint
                if fmt == DXGI_FORMAT_BC2_UNORM {
                    block[..8].fill(0x88);
                } else if fmt == DXGI_FORMAT_BC3_UNORM {
                    block[0] = 200;
                }
            } else {
                block[0] = 127;
                if fmt == DXGI_FORMAT_BC5_UNORM {
                    block[8] = 222;
                }
            }
            unsafe {
                assert_eq!(device.load(&image, &rgba, &mut out), S_OK);
                for (level, sub) in device.pixels.iter().enumerate() {
                    assert_eq!(sub.data, pixel.repeat(16 >> (2 * level)));
                }
                release(out).unwrap();
                assert_eq!(device.load(&image, null(), &mut out), S_OK);
                assert_eq!(device.pixels.len(), 3);
                assert_eq!(device.pixels[0].data, &image[148..]);
                for (level, sub) in device.pixels.iter().enumerate().skip(1) {
                    let side = 4 >> level;
                    let decoded = Blocks::from_dxgi(fmt)
                        .unwrap()
                        .decode(&sub.data, side, side, 1)
                        .unwrap();
                    assert_eq!(decoded, pixel.repeat(side * side));
                }
                release(out).unwrap();
            }
        }
        assert_eq!(device.counts(), (1, 0, 0));
    }

    #[test]
    fn dxgi_pitches_and_native_dds_bytes_cover_packed_typeless_and_integer_storage() {
        for format in 1..=99 {
            let (row, rows) = match format {
                1..=4 => (144, 7),
                5..=8 => (108, 7),
                9..=22 => (72, 7),
                23..=47 | 67 | 87..=93 => (36, 7),
                48..=59 | 85 | 86 => (18, 7),
                60..=65 => (9, 7),
                66 => (2, 7),
                68 | 69 => (20, 7),
                70..=72 | 79..=81 => (24, 2),
                _ => (48, 2),
            };
            assert_eq!(
                surface_pitch(format, 9, 7),
                Ok((row, row * rows)),
                "{format}"
            );
            if matches!(format, 85 | 86) {
                continue; // Only legacy DDS headers represent these D3DX layouts.
            }
            let bytes = dds(3, [8, 8, 1], 2, 2, format, false);
            let options = LoadInfo {
                MipLevels: FROM_FILE,
                ..Default::default()
            };
            let options = unsafe { Options::read(&options).unwrap() };
            let api = if format >= 94 { Api::D3D11 } else { Api::D3D10 };
            let data = unsafe { prepare(api, options, &bytes) }.unwrap();
            assert_eq!((data.desc.Format, data.subs.len()), (format, 4));
            let pixels: Vec<_> = data.subs.into_iter().flat_map(|sub| sub.data).collect();
            assert_eq!(pixels, &bytes[148..], "{format}");
        }
        assert_eq!(surface_pitch(1, u32::MAX, 1), Err(E_OUTOFMEMORY));
        assert_eq!(surface_pitch(70, u32::MAX, 1), Err(E_OUTOFMEMORY));
        assert_eq!(surface_pitch(66, 9, 0), Err(E_INVALIDARG));
    }

    #[test]
    fn signed_blocks_decode_both_palettes_and_retain_negative_mips() {
        let codec = Blocks::from_dxgi(DXGI_FORMAT_BC5_SNORM).unwrap();
        assert_eq!(codec.expanded(), (DXGI_FORMAT_R32G32_FLOAT, 8));
        // Indices 0 through 7 twice. Red uses six interpolants, green
        // uses four interpolants and the two fixed SNORM extremes.
        let block = [
            127, 129, 0x88, 0xc6, 0xfa, 0x88, 0xc6, 0xfa, 128, 127, 0x88, 0xc6, 0xfa, 0x88, 0xc6,
            0xfa,
        ];
        let rgba = codec.decode(&block, 4, 4, 1).unwrap();
        let red = [
            1.,
            -1.,
            5. / 7.,
            3. / 7.,
            1. / 7.,
            -1. / 7.,
            -3. / 7.,
            -5. / 7.,
        ];
        let green = [-1., 1., -0.6, -0.2, 0.2, 0.6, -1., 1.];
        for (i, bytes) in rgba.chunks_exact(8).enumerate() {
            assert_eq!(Texel::F32.unpack(bytes), [red[i % 8], green[i % 8], 0., 1.]);
        }
        assert_eq!(codec.decode(&block[..15], 4, 4, 1), Err(E_FAIL));
        assert_eq!(codec.decode(&block, 0, 4, 1), Err(E_INVALIDARG));
        assert_eq!(codec.decode(&block, usize::MAX, 4, 1), Err(E_OUTOFMEMORY));
        let mut data = dds(3, [4, 4, 1], 1, 1, DXGI_FORMAT_BC5_SNORM, false);
        data[148..].fill(0);
        data[148] = 128;
        data[156] = 64;
        let options = unsafe { Options::read(null()).unwrap() };
        let mips = unsafe { prepare(Api::D3D10, options, &data).unwrap() };
        assert_eq!(mips.subs.len(), 3);
        for (level, sub) in mips.subs.iter().enumerate() {
            let w = 4 >> level;
            let expanded = codec.decode(&sub.data, w, w, 1).unwrap();
            assert!(expanded
                .chunks_exact(8)
                .all(|p| Texel::F32.unpack(p) == [-1., 64. / 127., 0., 1.]));
        }
        let mut options = options;
        options.format = DXGI_RG8_SNORM;
        options.levels = 1;
        let converted = unsafe { prepare(Api::D3D10, options, &data).unwrap() };
        assert_eq!(converted.subs[0].data, [129, 64].repeat(16));
    }

    #[test]
    fn signed_normalized_conversion_and_edge_replication() {
        for (format, step) in [
            (DXGI_R8_SNORM, 1),
            (DXGI_RG8_SNORM, 2),
            (DXGI_RGBA8_SNORM, 4),
        ] {
            let texel = Texel::from_dxgi(format).unwrap();
            for raw in 0..=255u8 {
                let bytes = [raw; 4];
                let value = texel.unpack(&bytes[..step]);
                let mut result = [0; 4];
                texel.pack(value, &mut result[..step], 0.);
                assert_eq!(&result[..step], &[(raw as i8).max(-127) as u8; 4][..step]);
            }
        }
        let codec = Blocks::from_dxgi(DXGI_FORMAT_BC4_SNORM).unwrap();
        let samples = [-1.0f32, 0., 1., 0., -1., 1.];
        let input: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let packed = codec.encode(&input, 3, 2).unwrap();
        assert_eq!(packed.len(), 8);
        assert_eq!(codec.decode(&packed, 3, 2, 1).unwrap(), input);
        let full = codec.decode(&packed, 4, 4, 1).unwrap();
        for (i, pixel) in full.chunks_exact(4).enumerate() {
            assert_eq!(
                Texel::F32.unpack(pixel)[0],
                samples[(i / 4).min(1) * 3 + (i % 4).min(2)]
            );
        }
    }

    #[test]
    fn filter_edges_gamma_and_unorm_quantization() {
        let mut device = Mock::new(Api::D3D10);
        let mut out = null_mut();
        let mut strip = dds(3, [2, 1, 1], 1, 1, DXGI_FORMAT_R8_UNORM, false);
        strip[148..].copy_from_slice(&[0, 255]);
        for (filter, expected) in [
            (1, [0, 255, 0, 0]), // NONE pads uncovered coordinates
            (2, [0, 0, 255, 255]),
            (3, [64, 64, 191, 191]), // default linear addressing wraps
            (3 | 0x1_0000, [0, 64, 191, 255]), // MIRROR_U
            (4, [64, 64, 191, 191]),
            (5, [64, 64, 191, 191]), // non-half BOX falls back to triangle
        ] {
            let load = LoadInfo {
                Width: 4,
                Filter: filter,
                MipLevels: 1,
                ..LoadInfo::default()
            };
            unsafe {
                assert_eq!(device.load(&strip, &load, &mut out), S_OK);
                assert_eq!(device.pixels[0].data, expected);
                release(out).unwrap();
            }
        }
        let mut color = dds(3, [1, 2, 1], 1, 1, 28, false);
        color[148..152].copy_from_slice(&[48, 32, 16, 128]);
        for (flags, format, expected) in [
            (SRGB_IN, 28, [6, 3, 1, 128]),
            (SRGB_OUT, 28, [119, 99, 72, 128]),
            (0, 29, [119, 99, 72, 128]),
            (SRGB_IN | SRGB_OUT, 28, [48, 32, 16, 128]),
        ] {
            let load = LoadInfo {
                Height: 1,
                Filter: 1 | flags,
                Format: format,
                MipLevels: 1,
                ..LoadInfo::default()
            };
            unsafe {
                assert_eq!(device.load(&color, &load, &mut out), S_OK);
                assert_eq!(device.pixels[0].data, expected);
                release(out).unwrap();
            }
        }
        let load = LoadInfo {
            Format: DXGI_FORMAT_B5G6R5_UNORM,
            MipLevels: 1,
            ..LoadInfo::default()
        };
        unsafe {
            assert_eq!(device.load(&bmp(), &load, &mut out), S_OK);
            assert_eq!(
                device.pixels[0].data,
                [0, 0xf8, 0xe0, 0x07, 0x1f, 0, 0xff, 0xff]
            );
            release(out).unwrap();
        }
    }

    #[test]
    fn packed_unsigned_float_channels_preserve_subnormals_range_and_tie_rounding() {
        let texel = Texel::from_dxgi(DXGI_R11G11B10_FLOAT).unwrap();
        let rgb = |r: u32, g: u32, b: u32| (r | (g << 11) | (b << 22)).to_le_bytes();
        assert_eq!(surface_pitch(DXGI_R11G11B10_FLOAT, 5, 2), Ok((20, 40)));
        assert_eq!(
            texel.unpack(&rgb(1, 0x7bf, 1)),
            [2f32.powi(-20), 65024., 2f32.powi(-19), 1.]
        );
        let special = texel.unpack(&rgb(0x7c0, 0x7c1, 0x3df));
        assert_eq!(special[0], f32::INFINITY);
        assert!(special[1].is_nan());
        assert_eq!(special[2], 64512.);
        let mut pixel = [0; 4];
        texel.pack(
            [1. + 1. / 128., 1. + 3. / 128., 1. + 3. / 64., 0.],
            &mut pixel,
            0.,
        );
        assert_eq!(pixel, rgb(0x3c0, 0x3c2, 0x1e2));
        texel.pack([f32::NEG_INFINITY, f32::MAX, f32::NAN, 0.], &mut pixel, 0.);
        assert_eq!(pixel, rgb(0, 0x7bf, 0x3ff));
        for code in 0..=0x7c0 {
            let word = rgb(code, 0x7c0 - code, code >> 1);
            texel.pack(texel.unpack(&word), &mut pixel, 0.);
            assert_eq!(pixel, word);
        }

        let mut image = dds(3, [1, 1, 1], 1, 1, DXGI_R11G11B10_FLOAT, false);
        image[148..].copy_from_slice(&rgb(0x3c0, 0x400, 0x1c0));
        let load = LoadInfo {
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            ..LoadInfo::default()
        };
        let mut device = Mock::new(Api::D3D10);
        let mut out = null_mut();
        unsafe {
            assert_eq!(device.load(&image, &load, &mut out), S_OK);
            assert_eq!(
                device.pixels[0].data,
                [1f32, 2., 0.5, 1.].map(f32::to_le_bytes).concat()
            );
            release(out).unwrap();
        }
    }

    #[test]
    fn shared_exponent_keeps_hdr_range_and_renormalizes_rounded_mantissas() {
        let texel = Texel::from_dxgi(DXGI_RGB9E5).unwrap();
        let mut bytes = [0; 4];
        let epsilon = 2f32.powi(-24);
        for (rgb, word, decoded) in [
            ([0., -1., f32::NAN], 0u32, [0.; 3]),
            (
                [epsilon, 2. * epsilon, 3. * epsilon],
                1 | (2 << 9) | (3 << 18),
                [epsilon, 2. * epsilon, 3. * epsilon],
            ),
            (
                [1., 0.5, 0.25],
                (16 << 27) | 256 | (128 << 9) | (64 << 18),
                [1., 0.5, 0.25],
            ),
            ([511.5 / 512., 0., 0.], (16 << 27) | 256, [1., 0., 0.]),
            ([f32::INFINITY, 1e20, 65408.], u32::MAX, [65408.; 3]),
        ] {
            texel.pack([rgb[0], rgb[1], rgb[2], 0.], &mut bytes, 0.);
            assert_eq!(u32::from_le_bytes(bytes), word);
            assert_eq!(
                texel.unpack(&bytes),
                [decoded[0], decoded[1], decoded[2], 1.]
            );
        }
    }

    #[test]
    fn floating_point_filter_preserves_hdr_and_ieee_special_values() {
        let mut image = dds(3, [2, 1, 1], 1, 1, DXGI_FORMAT_R32G32B32A32_FLOAT, false);
        for (dst, v) in image[148..]
            .chunks_exact_mut(4)
            .zip([-4.0f32, 0.25, 2., 8., 2., 0.5, 6., 4.])
        {
            dst.copy_from_slice(&v.to_le_bytes());
        }
        let load = LoadInfo {
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            ..LoadInfo::default()
        };
        let mut device = Mock::new(Api::D3D10);
        let mut out = null_mut();
        unsafe {
            assert_eq!(device.load(&image, &load, &mut out), S_OK);
            assert_eq!(device.pixels[1].data, [0, 0xbc, 0, 0x36, 0, 0x44, 0, 0x46]);
            release(out).unwrap();
        }
        for bits in [0, 1, 0x8000, 0xbc00, 0x7bff, 0x7c00, 0xfc00] {
            assert_eq!(pack_half(unpack_half(bits)), bits);
        }
        assert!(unpack_half(0x7e00).is_nan());
        assert_eq!(pack_half(f32::NAN), 0x7e00);
    }

    #[test]
    fn reserved_bmp_alpha_grayscale_png_and_native_rgb32f_dds() {
        let mut device = Mock::new(Api::D3D10);
        let mut out = null_mut();
        let mut image = bmp();
        put(&mut image, 26, 0x0020_0001);
        image[54..].copy_from_slice(&[1, 2, 3, 0, 4, 5, 6, 1, 7, 8, 9, 63, 10, 11, 12, 255]);
        // A one-pixel white grayscale PNG with a single deflated scanline.
        let png = [
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 0, 0, 0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 248, 15, 0,
            1, 1, 1, 0, 177, 56, 246, 20, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];
        let mut info = D3DX10_IMAGE_INFO::default();
        let load = LoadInfo {
            pSrcInfo: &mut info,
            ..LoadInfo::default()
        };
        let mut floats = dds(3, [1, 1, 1], 1, 1, 28, false);
        put(&mut floats, 128, DXGI_RGB32F);
        floats.truncate(148);
        for channel in [-3.0f32, 1.5, 0.25] {
            floats.extend_from_slice(&channel.to_le_bytes());
        }
        unsafe {
            assert_eq!(device.load(&image, &load, &mut out), S_OK);
            assert_eq!(
                device.pixels[0].data,
                [9, 8, 7, 255, 12, 11, 10, 255, 3, 2, 1, 255, 6, 5, 4, 255]
            );
            release(out).unwrap();
            assert_eq!(device.load(&png, &load, &mut out), S_OK);
            assert_eq!((info.Format, info.Width, info.Height), (28, 1, 1));
            assert_eq!(device.pixels[0].data, [255; 4]);
            release(out).unwrap();
            assert_eq!(device.load(&floats, &load, &mut out), S_OK);
            assert_eq!((info.Format, device.pixels[0].row_pitch), (DXGI_RGB32F, 12));
            assert_eq!(device.pixels[0].data, &floats[148..]);
            release(out).unwrap();
            floats.pop();
            assert_eq!(device.load(&floats, &load, &mut out), E_FAIL);
            assert_eq!(device.counts(), (1, 0, 0));
        }
    }

    #[test]
    fn indexed_palette_rows_resize_and_format_conversion() {
        let mut device = Mock::new(Api::D3D10);
        let mut indexed = bmp();
        put(&mut indexed, 10, 62);
        put(&mut indexed, 26, 0x0001_0001);
        put(&mut indexed, 34, 8);
        indexed[54..]
            .copy_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0, 0x80, 0, 0, 0, 0x40, 0, 0, 0]);
        let opts = LoadInfo {
            Width: 4,
            Height: 2,
            MipLevels: 1,
            Usage: 3,
            BindFlags: 0,
            CpuAccessFlags: 0x20000,
            Format: 87,
            Filter: 2,
            ..LoadInfo::default()
        };
        let mut out = null_mut();
        unsafe {
            assert_eq!(device.load(&indexed, &opts, &mut out), S_OK);
            assert_eq!(device.desc, [4, 2, 1, 1, 87, 1, 0, 3, 0, 0x20000, 0]);
            assert_eq!(
                device.pixels[0].data[..16],
                [10, 20, 30, 255, 10, 20, 30, 255, 40, 50, 60, 255, 40, 50, 60, 255]
            );
            release(out).unwrap();
            put(&mut indexed, 46, 1);
            assert_eq!(device.load(&indexed, &opts, &mut out), E_FAIL);
        }
    }

    #[test]
    fn bitfields_and_run_length_bitmaps_validate_source_ranges() {
        let mut device = Mock::new(Api::D3D10);
        let mut out = null_mut();
        let mut masked = bmp();
        masked.resize(74, 0);
        put(&mut masked, 2, 74);
        put(&mut masked, 10, 66);
        put(&mut masked, 26, 0x0010_0001);
        put(&mut masked, 30, 3); // BI_BITFIELDS after BITMAPINFOHEADER
        put(&mut masked, 34, 8);
        put(&mut masked, 54, 0xf800);
        put(&mut masked, 58, 0x07e0);
        put(&mut masked, 62, 0x001f);
        masked[66..].copy_from_slice(&[0x1f, 0, 255, 255, 0, 0xf8, 0xe0, 7]);
        let mut indexed = bmp();
        put(&mut indexed, 10, 62);
        put(&mut indexed, 26, 0x0008_0001);
        put(&mut indexed, 30, 1); // BI_RLE8
        put(&mut indexed, 34, 8);
        put(&mut indexed, 46, 2);
        indexed[54..].copy_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0, 2, 1, 0, 0, 2, 0, 0, 1]);
        unsafe {
            let dib = bitmap_resource(masked[14..].to_vec()).unwrap();
            assert_eq!(le_u32(&dib, 10), Some(66));
            assert_eq!(device.load(&dib, null(), &mut out), S_OK);
            assert_eq!(
                device.pixels[0].data,
                [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255]
            );
            release(out).unwrap();
            put(&mut masked, 58, 0xffff); // overlaps both other channels
            assert_eq!(device.load(&masked, null(), &mut out), E_FAIL);
            put(&mut masked, 58, 0x07a0); // discontiguous
            assert_eq!(device.load(&masked, null(), &mut out), E_FAIL);
            assert_eq!(device.load(&indexed, null(), &mut out), S_OK);
            assert_eq!(
                device.pixels[0].data,
                [255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 255]
            );
            release(out).unwrap();
            indexed.pop();
            assert_eq!(device.load(&indexed, null(), &mut out), E_FAIL);
            assert_eq!(device.counts(), (1, 0, 0));
        }
    }

    #[test]
    fn guest_files_and_rcdata_bitmap_resources_use_the_same_decoder() {
        let root = std::env::temp_dir().join(format!(
            "d3dx10_texture_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\TextureSource", &root);
        let image = bmp();
        std::fs::write(root.join("test.bmp"), &image).unwrap();
        std::os::unix::fs::symlink(root.join("test.bmp"), root.join("alias.bmp")).unwrap();
        let mut device = Mock::new(Api::D3D10);
        let mut out = null_mut();
        let mut hr = PENDING;
        let path = c"Q:\\TextureSource\\test.bmp".as_ptr().cast();
        let wide = to_wide_z(r"Q:\TextureSource\test.bmp");
        let name = c"PIXELS".as_ptr().cast();
        let name_w = to_wide_z("PIXELS");
        let mut module = super::super::tests::make_synthetic_pe_with_rcdata("PIXELS", &image);
        let mut bitmap = super::super::tests::make_synthetic_pe_with_rcdata("PIXELS", &image[14..]);
        put(&mut bitmap, 0x110, 2); // RT_BITMAP, an integer name instead of a string.
        put(&mut bitmap, 0x124, 1 << 16);
        put(&mut bitmap, 0x128, 92);
        let pe = module.as_mut_ptr().cast();
        let dib = bitmap.as_mut_ptr().cast();
        unsafe {
            assert_eq!(
                D3DX10CreateTextureFromFileA(
                    device.ptr(),
                    path,
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                S_OK
            );
            assert_eq!(hr, S_OK);
            let first = device.pixels[0].data.clone();
            release(out).unwrap();
            assert_eq!(
                D3DX10CreateShaderResourceViewFromFileW(
                    device.ptr(),
                    wide.as_ptr(),
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                S_OK
            );
            assert_eq!(device.counts(), (1, 0, 1));
            release(out).unwrap();
            assert_eq!(
                D3DX10CreateTextureFromResourceA(
                    device.ptr(),
                    pe,
                    name,
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                S_OK
            );
            assert_eq!(device.pixels[0].data, first);
            release(out).unwrap();
            assert_eq!(
                D3DX10CreateShaderResourceViewFromResourceW(
                    device.ptr(),
                    pe,
                    name_w.as_ptr(),
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                S_OK
            );
            assert_eq!(device.counts(), (1, 0, 1));
            release(out).unwrap();
            assert_eq!(
                D3DX10CreateTextureFromResourceW(
                    device.ptr(),
                    dib,
                    92usize as *const u16,
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                S_OK
            );
            assert_eq!(device.pixels[0].data, first);
            release(out).unwrap();
            let before = out;
            hr = PENDING;
            assert_eq!(
                D3DX10CreateShaderResourceViewFromResourceA(
                    device.ptr(),
                    pe,
                    c"absent".as_ptr().cast(),
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                D3DXERR_INVALIDDATA
            );
            assert_eq!((out, hr), (before, PENDING));
            assert_eq!(
                D3DX10CreateTextureFromFileW(
                    device.ptr(),
                    to_wide_z(r"Q:\TextureSource\alias.bmp").as_ptr(),
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                D3D10_ERROR_FILE_NOT_FOUND
            );
            assert_eq!((out, hr), (before, D3D10_ERROR_FILE_NOT_FOUND));
            assert_eq!(device.counts(), (1, 0, 0));

            let mut pump = null_mut();
            assert_eq!(async_io::create_thread_pump(1, 1, &mut pump), S_OK);
            let mut results = [PENDING; 3];
            let mut objects = [null_mut(); 3];
            assert_eq!(
                D3DX10CreateTextureFromFileW(
                    device.ptr(),
                    wide.as_ptr(),
                    null(),
                    pump,
                    &mut objects[0],
                    &mut results[0]
                ),
                S_OK
            );
            assert_eq!(
                D3DX10CreateShaderResourceViewFromFileA(
                    device.ptr(),
                    path,
                    null(),
                    pump,
                    &mut objects[1],
                    &mut results[1]
                ),
                S_OK
            );
            assert_eq!(
                D3DX10CreateShaderResourceViewFromResourceA(
                    device.ptr(),
                    pe,
                    name,
                    null(),
                    pump,
                    &mut objects[2],
                    &mut results[2]
                ),
                S_OK
            );
            assert_eq!(results, [PENDING; 3]);
            assert_eq!(device.counts(), (4, 0, 0));
            // The native thread pump stages file and resource bytes at submission.
            // The device stage must not consult either source again.
            std::fs::remove_file(root.join("test.bmp")).unwrap();
            module.fill(0);
            assert_eq!(call(checked_method(pump, 5).unwrap(), pump, 0, 0, 0), S_OK);
            assert_eq!(results, [S_OK; 3]);
            assert_eq!(device.counts(), (1, 1, 2));
            assert_eq!(device.pixels[0].data, first);
            for object in objects {
                release(object).unwrap();
            }
            release(pump).unwrap();
            assert_eq!(device.counts(), (1, 0, 0));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn partial_output_aliases_are_rejected_before_device_or_decoder_side_effects() {
        let bytes = bmp();
        let mut device = Mock::new(Api::D3D10);
        let mut guard = [0xcdu8; 56];
        unsafe {
            let start = guard.as_mut_ptr().add(1);
            let info = start.cast::<D3DX10_IMAGE_INFO>();
            let output = start.add(34).cast::<Object>();
            let status = start.add(41).cast::<HRESULT>();
            let input = || Input::Memory(bytes.as_ptr().cast(), bytes.len());
            assert_eq!(
                get_info(Api::D3D10, input(), null_mut(), info, start.add(35).cast()),
                E_INVALIDARG
            );
            assert_eq!(
                create(
                    Api::D3D10,
                    device.ptr(),
                    input(),
                    null(),
                    null_mut(),
                    false,
                    output,
                    status
                ),
                E_INVALIDARG
            );
            let load = LoadInfo {
                pSrcInfo: info,
                ..Default::default()
            };
            assert_eq!(
                create(
                    Api::D3D10,
                    device.ptr(),
                    input(),
                    &load,
                    null_mut(),
                    false,
                    output,
                    null_mut()
                ),
                E_INVALIDARG
            );
            assert_eq!(guard, [0xcd; 56]);
            assert_eq!(device.counts(), (1, 0, 0));
            assert!(device.desc.is_empty());
            // Unaligned adjacent, non-overlapping slots are permitted.
            let output = start.add(36).cast::<Object>();
            let status = start.add(44).cast::<HRESULT>();
            assert_eq!(
                create(
                    Api::D3D10,
                    device.ptr(),
                    input(),
                    &load,
                    null_mut(),
                    false,
                    output,
                    status
                ),
                S_OK
            );
            assert_eq!(info.read_unaligned().Width, 2);
            assert_eq!(status.read_unaligned(), S_OK);
            assert_eq!((guard[0], guard[49]), (0xcd, 0xcd));
            release(output.read_unaligned()).unwrap();
            assert_eq!(device.counts(), (1, 0, 0));
        }
    }

    #[test]
    fn pump_without_object_storage_does_not_leak_a_completed_texture() {
        let bytes = bmp();
        let mut device = Mock::new(Api::D3D10);
        let mut pump = null_mut();
        let mut proc = null_mut();
        let mut loader = null_mut();
        let mut hr = PENDING;
        unsafe {
            assert_eq!(async_io::create_thread_pump(1, 1, &mut pump), S_OK);
            assert_eq!(
                async_io::create_async_memory_loader(
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    &mut loader
                ),
                S_OK
            );
            assert_eq!(
                D3DX10CreateAsyncTextureProcessor(device.ptr(), null(), &mut proc),
                S_OK
            );
            assert_eq!(
                async_io::submit_to_pump(pump, loader, proc, &mut hr, null_mut()),
                S_OK
            );
            assert_eq!(device.counts(), (2, 0, 0));
            assert_eq!(call(checked_method(pump, 5).unwrap(), pump, 0, 0, 0), S_OK);
            assert_eq!(hr, E_INVALIDARG);
            assert!(device.desc.is_empty());
            assert_eq!(device.counts(), (1, 0, 0));
            release(pump).unwrap();
        }
    }

    #[test]
    fn decode_failures_leave_resource_alone_and_device_failures_clear_it() {
        let mut device = Mock::new(Api::D3D10);
        let bytes = bmp();
        let ptr = bytes.as_ptr().cast();
        let sentinel = std::ptr::dangling_mut::<u8>().cast();
        let mut out = sentinel;
        let mut hr = PENDING;
        unsafe {
            assert_eq!(
                D3DX10CreateTextureFromMemory(
                    null_mut(),
                    ptr,
                    bytes.len(),
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                E_INVALIDARG
            );
            assert_eq!((out, hr), (sentinel, PENDING));
            assert_eq!(
                D3DX10CreateTextureFromMemory(
                    device.ptr(),
                    null(),
                    0,
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                E_FAIL
            );
            assert_eq!((out, hr), (sentinel, PENDING));
            assert_eq!(
                D3DX10CreateTextureFromFileA(
                    device.ptr(),
                    null(),
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                E_FAIL
            );
            assert_eq!((out, hr), (sentinel, PENDING));
            for (len, error) in [
                (0, E_FAIL),
                (bytes.len() - 1, E_FAIL),
                (usize::MAX, E_OUTOFMEMORY),
            ] {
                assert_eq!(
                    D3DX10CreateTextureFromMemory(
                        device.ptr(),
                        ptr,
                        len,
                        null(),
                        null_mut(),
                        &mut out,
                        &mut hr
                    ),
                    error
                );
                assert_eq!((out, hr), (sentinel, error));
            }
            for (opt, error) in [
                (
                    LoadInfo {
                        Width: 0x80000000,
                        ..LoadInfo::default()
                    },
                    E_FAIL,
                ),
                (
                    LoadInfo {
                        Width: 8192,
                        Height: 8192,
                        Format: 2,
                        ..LoadInfo::default()
                    },
                    E_OUTOFMEMORY,
                ),
                (
                    LoadInfo {
                        Depth: 2,
                        ..LoadInfo::default()
                    },
                    E_FAIL,
                ),
                (
                    LoadInfo {
                        MipFilter: 0x8000,
                        ..LoadInfo::default()
                    },
                    D3DERR_INVALIDCALL,
                ),
                (
                    LoadInfo {
                        Width: 4,
                        Filter: 0x0010_0003,
                        ..LoadInfo::default()
                    },
                    E_NOTIMPL,
                ),
                (
                    LoadInfo {
                        Format: 0,
                        ..LoadInfo::default()
                    },
                    E_NOTIMPL,
                ),
            ] {
                assert_eq!(device.load(&bytes, &opt, &mut out), error);
                assert_eq!(out, sentinel);
            }
            assert!(device.desc.is_empty());
            assert_eq!(
                device.load(&bytes, usize::MAX as *const LoadInfo, &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                device.load(&bytes, null(), usize::MAX as *mut Object),
                E_INVALIDARG
            );
            assert_eq!(
                D3DX10CreateTextureFromMemory(
                    usize::MAX as Object,
                    ptr,
                    bytes.len(),
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                D3DERR_INVALIDCALL
            );
            assert!(out.is_null());
            out = sentinel;
            device.tex_result = DENIED;
            assert_eq!(
                D3DX10CreateTextureFromMemory(
                    device.ptr(),
                    ptr,
                    bytes.len(),
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                DENIED
            );
            assert_eq!((out, hr), (null_mut(), DENIED));
            device.tex_result = S_OK;
            device.srv_result = DENIED;
            assert_eq!(
                D3DX10CreateShaderResourceViewFromMemory(
                    device.ptr(),
                    ptr,
                    bytes.len(),
                    null(),
                    null_mut(),
                    &mut out,
                    &mut hr
                ),
                DENIED
            );
            assert_eq!((out, hr), (null_mut(), DENIED));
            assert_eq!(device.counts(), (1, 0, 0));
        }
    }

    #[test]
    fn conversion_and_device_flags_are_validated_at_their_own_stage() {
        let mut device = Mock::new(Api::D3D10);
        let mut data = dds(3, [1, 1, 1], 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, false);
        let mut load = LoadInfo {
            Filter: 7,
            MipFilter: 7,
            ..LoadInfo::default()
        };
        let mut p = null_mut();
        let mut out = null_mut();
        unsafe {
            // Exact DX10 data needs neither source conversion nor a new mip.
            assert_eq!(device.load(&data, &load, &mut out), S_OK);
            release(out).unwrap();
            // Legacy BGRA has the same published DXGI format but converting
            // it to RGBA now requires a valid input filter.
            data.truncate(128);
            for (offset, value) in [
                (80, 0x41),
                (84, 0),
                (88, 32),
                (92, 0xff0000),
                (96, 0xff00),
                (100, 0xff),
                (104, 0xff000000),
            ] {
                put(&mut data, offset, value);
            }
            data.extend_from_slice(&[1, 2, 3, 255]);
            assert_eq!(device.load(&data, &load, &mut out), D3DERR_INVALIDCALL);
            load.Filter = D3DX_DEFAULT;
            assert_eq!(device.load(&data, &load, &mut out), S_OK);
            assert_eq!(device.pixels[0].data, [3, 2, 1, 255]);
            release(out).unwrap();

            // An illegal cube request on a single-layer image reaches
            // the device. No source-array expansion occurs in Process.
            load.MiscFlags = CUBE;
            assert_eq!(
                D3DX10CreateAsyncTextureProcessor(device.ptr(), &load, &mut p),
                S_OK
            );
            assert_eq!(
                processor_process(p, data.as_mut_ptr().cast(), data.len()),
                S_OK
            );
            device.tex_result = E_INVALIDARG;
            assert_eq!(processor_create(p, &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(processor_destroy(p), S_OK);
            assert_eq!(device.counts(), (1, 0, 0));
        }
    }

    #[test]
    fn processors_snapshot_options_replace_staging_and_hold_device_until_destroy() {
        type Make = unsafe extern "win64" fn(Object, *const LoadInfo, *mut Object) -> HRESULT;
        let constructors: [(Make, Api, bool); 4] = [
            (D3DX10CreateAsyncTextureProcessor, Api::D3D10, false),
            (
                D3DX10CreateAsyncShaderResourceViewProcessor,
                Api::D3D10,
                true,
            ),
            (D3DX11CreateAsyncTextureProcessor, Api::D3D11, false),
            (
                D3DX11CreateAsyncShaderResourceViewProcessor,
                Api::D3D11,
                true,
            ),
        ];
        for (make, api, view) in constructors {
            let mut device = Mock::new(api);
            let mut data = bmp();
            let mut p = null_mut();
            let mut out = null_mut();
            let mut info = D3DX10_IMAGE_INFO::default();
            let mut load = LoadInfo {
                pSrcInfo: &mut info,
                MipLevels: 1,
                ..LoadInfo::default()
            };
            unsafe {
                assert_eq!(make(null_mut(), null(), &mut p), E_INVALIDARG);
                assert_eq!(make(device.ptr(), null(), null_mut()), E_INVALIDARG);
                assert_eq!(make(device.ptr(), &load, &mut p), S_OK);
                assert_eq!(device.counts(), (2, 0, 0));
                load.MipLevels = 2;
                assert_eq!(processor_create(p, &mut out), E_FAIL);
                assert_eq!(
                    processor_process(p, data.as_mut_ptr().cast(), data.len()),
                    S_OK
                );
                assert_eq!((info.Width, info.Height, info.MipLevels), (2, 2, 1));
                data.fill(0);
                assert_eq!(processor_create(p, &mut out), S_OK);
                assert_ne!(device.desc[2], load.MipLevels);
                assert_eq!(device.desc[2], 1);
                assert_eq!(device.pixels[0].data[..4], [255, 0, 0, 255]);
                assert_eq!(device.counts(), if view { (2, 0, 1) } else { (2, 1, 0) });
                release(out).unwrap();
                assert_eq!(processor_process(p, null_mut(), 7), E_FAIL);
                assert_eq!(processor_create(p, &mut out), E_FAIL);
                assert_eq!(processor_destroy(p), S_OK);
                assert_eq!(processor_destroy(p), E_INVALIDARG);
                assert_eq!(device.counts(), (1, 0, 0));
            }
        }
    }

    unsafe extern "win64" fn reject_work(
        _pump: Object,
        loader: Object,
        processor: Object,
        _result: *mut HRESULT,
        _out: *mut Object,
    ) -> HRESULT {
        if native(loader).is_some() && native(processor).is_some() {
            DENIED
        } else {
            E_FAIL
        }
    }

    // An external pump can synchronously invoke the public loader and
    // processor interfaces inside AddWorkItem. Exercise the three-slot
    // vtables independently of the built-in pump's native fast paths.
    unsafe extern "win64" fn immediate_work(
        _pump: Object,
        loader: Object,
        processor: Object,
        result: *mut HRESULT,
        out: *mut Object,
    ) -> HRESULT {
        let invoke = |this, slot, a, b| match checked_method(this, slot) {
            Ok(method) => call(method, this, a, b, 0),
            Err(hr) => hr,
        };
        let mut data: Object = null_mut();
        let mut size = 0usize;
        let mut hr = invoke(loader, 0, 0, 0);
        if hr >= 0 {
            hr = invoke(
                loader,
                1,
                std::ptr::from_mut(&mut data) as u64,
                std::ptr::from_mut(&mut size) as u64,
            );
        }
        if hr >= 0 {
            hr = invoke(processor, 0, data as u64, size as u64);
        }
        if hr >= 0 {
            hr = invoke(processor, 1, out as u64, 0);
        }
        if !result.is_null() {
            result.write_unaligned(hr);
        }
        let first = invoke(loader, 2, 0, 0);
        let second = invoke(processor, 2, 0, 0);
        if first != S_OK || second != S_OK {
            E_FAIL
        } else {
            S_OK
        }
    }

    #[test]
    fn supplied_pump_can_finish_synchronously_through_both_vtables() {
        let mut device = Mock::new(Api::D3D10);
        let bytes = bmp();
        let mut out = null_mut();
        let mut complete = PENDING;
        static PUMP: OnceLock<[usize; 4]> = OnceLock::new();
        let mut table =
            register_vtable_once(&PUMP, || [0, 0, 0, immediate_work as *const () as usize]);
        let pump = std::ptr::from_mut(&mut table).cast();
        unsafe {
            for (size, expected) in [
                (bytes.len(), S_OK),
                (1, E_FAIL),
                (usize::MAX, E_OUTOFMEMORY),
            ] {
                assert_eq!(
                    D3DX10CreateTextureFromMemory(
                        device.ptr(),
                        bytes.as_ptr().cast(),
                        size,
                        null(),
                        pump,
                        &mut out,
                        &mut complete
                    ),
                    S_OK
                );
                assert_eq!(complete, expected);
                if complete == S_OK {
                    assert_eq!(device.pixels[1].data, [128, 128, 128, 255]);
                    release(out).unwrap();
                    out = null_mut();
                }
                assert!(out.is_null());
                assert_eq!(device.counts(), (1, 0, 0));
            }
        }
    }

    #[test]
    fn pump_wait_purge_decode_failure_and_rejected_submission_balance_refs() {
        let mut device = Mock::new(Api::D3D10);
        let mut pump = null_mut();
        let mut out = null_mut();
        let mut hr = PENDING;
        let bytes = bmp();
        let ptr = bytes.as_ptr().cast();
        unsafe {
            assert_eq!(async_io::create_thread_pump(1, 1, &mut pump), S_OK);
            let action = |slot| call(checked_method(pump, slot).unwrap(), pump, 0, 0, 0);
            assert_eq!(
                D3DX10CreateShaderResourceViewFromMemory(
                    device.ptr(),
                    ptr,
                    bytes.len(),
                    null(),
                    pump,
                    &mut out,
                    &mut hr
                ),
                S_OK
            );
            assert_eq!((hr, out, action(4)), (PENDING, null_mut(), 1));
            assert_eq!(device.counts(), (2, 0, 0));
            assert_eq!(action(5), S_OK);
            assert_eq!((hr, action(4)), (S_OK, 0));
            assert_eq!(device.counts(), (1, 0, 1));
            release(out).unwrap();
            hr = PENDING;
            out = null_mut();
            assert_eq!(
                D3DX10CreateTextureFromMemory(
                    device.ptr(),
                    ptr,
                    bytes.len(),
                    null(),
                    pump,
                    &mut out,
                    &mut hr
                ),
                S_OK
            );
            assert_eq!(device.counts(), (2, 0, 0));
            assert_eq!(action(7), S_OK);
            assert_eq!((hr, out), (PENDING, null_mut()));
            assert_eq!(device.counts(), (1, 0, 0));
            assert_eq!(
                D3DX10CreateTextureFromMemory(
                    device.ptr(),
                    ptr,
                    1,
                    null(),
                    pump,
                    &mut out,
                    &mut hr
                ),
                S_OK
            );
            assert_eq!((hr, out, action(4)), (E_FAIL, null_mut(), 0));
            assert_eq!(device.counts(), (1, 0, 0));
            assert_eq!(action(2), 0);
            static REJECT: OnceLock<[usize; 4]> = OnceLock::new();
            let mut reject =
                register_vtable_once(&REJECT, || [0, 0, 0, reject_work as *const () as usize]);
            let fake = std::ptr::from_mut(&mut reject).cast();
            hr = PENDING;
            assert_eq!(
                D3DX10CreateTextureFromMemory(
                    device.ptr(),
                    ptr,
                    bytes.len(),
                    null(),
                    fake,
                    &mut out,
                    &mut hr
                ),
                DENIED
            );
            assert_eq!((hr, out), (PENDING, null_mut()));
            assert_eq!(device.counts(), (1, 0, 0));
        }
    }

    #[test]
    fn info_and_texture_rejection_after_synchronous_destroy_are_idempotent() {
        #[repr(C)]
        struct Reject {
            table: *const usize,
            replacement: Object,
        }
        unsafe extern "win64" fn destroy_then_reject(
            pump: Object,
            loader: Object,
            processor: Object,
            _result: *mut HRESULT,
            _out: *mut Object,
        ) -> HRESULT {
            if loader_destroy(loader) != S_OK || processor_destroy(processor) != S_OK {
                return E_FAIL;
            }
            let replacement = new_info_processor(Api::D3D11, null_mut());
            std::ptr::addr_of_mut!((*pump.cast::<Reject>()).replacement)
                .write_unaligned(replacement);
            if replacement == loader || replacement == processor {
                E_FAIL
            } else {
                DENIED
            }
        }
        static REJECT: OnceLock<[usize; 4]> = OnceLock::new();
        let mut reject = Reject {
            table: register_vtable_once(&REJECT, || {
                [0, 0, 0, destroy_then_reject as *const () as usize]
            }),
            replacement: null_mut(),
        };
        let pump = std::ptr::from_mut(&mut reject).cast();
        let mut device = Mock::new(Api::D3D11);
        let bytes = bmp();
        let input = || Input::Memory(bytes.as_ptr().cast(), bytes.len());
        let mut info = D3DX10_IMAGE_INFO::default();
        let mut out = null_mut();
        let mut hr = PENDING;
        unsafe {
            assert_eq!(
                get_info(Api::D3D11, input(), pump, &mut info, &mut hr),
                DENIED
            );
            assert_eq!((info.Width, hr), (0, PENDING));
            assert_eq!(processor_destroy(reject.replacement), S_OK);
            assert_eq!(
                create(
                    Api::D3D11,
                    device.ptr(),
                    input(),
                    null(),
                    pump,
                    true,
                    &mut out,
                    &mut hr
                ),
                DENIED
            );
            assert_eq!(processor_destroy(reject.replacement), S_OK);
            assert_eq!(device.counts(), (1, 0, 0));
            assert_eq!((hr, out), (PENDING, null_mut()));
        }
    }

    #[test]
    fn d3d11_native_pump_defers_srv_creation_and_balances_all_refs() {
        let mut device = Mock::new(Api::D3D11);
        let mut pump = null_mut();
        let bytes = bmp();
        let input = || Input::Memory(bytes.as_ptr().cast(), bytes.len());
        let mut out = 0x1234usize as Object;
        let mut hr = PENDING;
        let mut info = D3DX10_IMAGE_INFO::default();
        let load = LoadInfo {
            pSrcInfo: &mut info,
            ..LoadInfo::default()
        };
        unsafe {
            assert_eq!(async_io::create_thread_pump(1, 1, &mut pump), S_OK);
            assert_eq!(
                create(
                    Api::D3D11,
                    device.ptr(),
                    input(),
                    &load,
                    pump,
                    true,
                    &mut out,
                    &mut hr
                ),
                S_OK
            );
            assert_eq!((hr, out), (PENDING, null_mut()));
            assert_eq!((info.Width, info.Height), (2, 2));
            assert_eq!(device.counts(), (2, 0, 0));
            assert!(device.desc.is_empty());
            assert_eq!(call(checked_method(pump, 6).unwrap(), pump, 1, 0, 0), S_OK);
            assert_eq!(hr, S_OK);
            assert_eq!(device.counts(), (1, 0, 1));
            release(out).unwrap();
            release(pump).unwrap();
            assert_eq!(device.counts(), (1, 0, 0));
        }
    }

    #[test]
    fn d3d11_dib_and_tga_extensions_do_not_invent_a_file_format() {
        let mut device = Mock::new(Api::D3D11);
        let mut tga = vec![0u8; 18];
        tga[2] = 2;
        tga[12] = 1;
        tga[14] = 1;
        tga[16] = 24;
        tga.extend_from_slice(&[0, 0, 255]);
        let bmp = bmp();
        for bytes in [&bmp[14..], &tga[..]] {
            let mut info = D3DX10_IMAGE_INFO {
                ImageFileFormat: 123,
                ..D3DX10_IMAGE_INFO::default()
            };
            let load = LoadInfo {
                pSrcInfo: &mut info,
                Format: DXGI_FORMAT_UNKNOWN,
                ..LoadInfo::default()
            };
            let mut out = null_mut();
            let mut hr = PENDING;
            let input = || Input::Memory(bytes.as_ptr().cast(), bytes.len());
            unsafe {
                assert_eq!(
                    create(
                        Api::D3D11,
                        device.ptr(),
                        input(),
                        &load,
                        null_mut(),
                        false,
                        &mut out,
                        &mut hr
                    ),
                    S_OK
                );
                assert_eq!(hr, S_OK);
                assert_eq!(device.pixels[0].data[..4], [255, 0, 0, 255]);
                assert_eq!(info.ImageFileFormat, 123);
                release(out).unwrap();
                assert_eq!(
                    get_info(Api::D3D11, input(), null_mut(), &mut info, &mut hr),
                    E_FAIL
                );
                assert_eq!(info.ImageFileFormat, 123);
            }
        }
    }

    #[test]
    fn registered_texture_exports_have_win64_signatures() {
        type FromMemory = unsafe extern "win64" fn(
            Object,
            *const c_void,
            usize,
            *const LoadInfo,
            Object,
            *mut Object,
            *mut HRESULT,
        ) -> HRESULT;
        type FromFile<C> = unsafe extern "win64" fn(
            Object,
            *const C,
            *const LoadInfo,
            Object,
            *mut Object,
            *mut HRESULT,
        ) -> HRESULT;
        type FromResource<C> = unsafe extern "win64" fn(
            Object,
            Object,
            *const C,
            *const LoadInfo,
            Object,
            *mut Object,
            *mut HRESULT,
        ) -> HRESULT;
        type Make = unsafe extern "win64" fn(Object, *const LoadInfo, *mut Object) -> HRESULT;
        macro_rules! check {
            ($module:literal, $ty:ty, $($name:ident),+) => {$({
                let f:$ty = $name;
                assert_eq!(crate::lookup($module,stringify!($name)), Some(f as *const ()));
            })+};
        }
        check!(
            "d3dx10_43.dll",
            FromMemory,
            D3DX10CreateTextureFromMemory,
            D3DX10CreateShaderResourceViewFromMemory
        );
        check!(
            "d3dx10_43.dll",
            FromFile<u8>,
            D3DX10CreateTextureFromFileA,
            D3DX10CreateShaderResourceViewFromFileA
        );
        check!(
            "d3dx10_43.dll",
            FromFile<u16>,
            D3DX10CreateTextureFromFileW,
            D3DX10CreateShaderResourceViewFromFileW
        );
        check!(
            "d3dx10_43.dll",
            FromResource<u8>,
            D3DX10CreateTextureFromResourceA,
            D3DX10CreateShaderResourceViewFromResourceA
        );
        check!(
            "d3dx10_43.dll",
            FromResource<u16>,
            D3DX10CreateTextureFromResourceW,
            D3DX10CreateShaderResourceViewFromResourceW
        );
        check!(
            "d3dx10_43.dll",
            Make,
            D3DX10CreateAsyncTextureProcessor,
            D3DX10CreateAsyncShaderResourceViewProcessor
        );
        check!(
            "d3dx11_43.dll",
            Make,
            D3DX11CreateAsyncTextureProcessor,
            D3DX11CreateAsyncShaderResourceViewProcessor
        );
    }
}
