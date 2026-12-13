// Ported from Wine 11.23 dlls/d3dx9_36/surface.c & dlls/d3dx11_43/texture.c (LGPL-2.1-or-later)
//! Shared image container parsing, metadata extraction, pixel decoding,
//! resampling, mipmap generation, and virtual-FS/resource loading for
//! `d3dx9_43.dll`, `d3dx10_43.dll`, and `d3dx11_43.dll`.

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use crate::strings::{from_ansi, from_wide};
use crate::types::{E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, HRESULT};
use std::ffi::c_void;
use std::path::PathBuf;

pub const D3DERR_INVALIDCALL: HRESULT = 0x8876_086Cu32 as i32;
pub const D3DXERR_INVALIDDATA: HRESULT = 0x8876_0B59u32 as i32;
pub const D3DX_DEFAULT: u32 = 0xFFFF_FFFF;
pub const D3DX11_ERR_FILE_NOT_FOUND: HRESULT = 0x887C_0002u32 as i32;

const MAX_IMAGE_DIM: u32 = 32768;
const MAX_DDS_ARRAY_SIZE: u32 = 2048;
const MAX_DDS_SUBRESOURCES: usize = 32768;
const MAX_DECODE_BYTES: usize = 256 * 1024 * 1024;

// D3D9 D3DFORMAT constants
pub const D3DFMT_UNKNOWN: u32 = 0;
pub const D3DFMT_R8G8B8: u32 = 20;
pub const D3DFMT_A8R8G8B8: u32 = 21;
pub const D3DFMT_X8R8G8B8: u32 = 22;
pub const D3DFMT_R5G6B5: u32 = 23;
pub const D3DFMT_X1R5G5B5: u32 = 24;
pub const D3DFMT_A1R5G5B5: u32 = 25;
pub const D3DFMT_A4R4G4B4: u32 = 26;
pub const D3DFMT_A8: u32 = 28;
pub const D3DFMT_X4R4G4B4: u32 = 30;
pub const D3DFMT_A2B10G10R10: u32 = 31;
pub const D3DFMT_A8B8G8R8: u32 = 32;
pub const D3DFMT_X8B8G8R8: u32 = 33;
pub const D3DFMT_G16R16: u32 = 34;
pub const D3DFMT_A2R10G10B10: u32 = 35;
pub const D3DFMT_A16B16G16R16: u32 = 36;
pub const D3DFMT_A8P8: u32 = 40;
pub const D3DFMT_P8: u32 = 41;
pub const D3DFMT_L8: u32 = 50;
pub const D3DFMT_A8L8: u32 = 51;
pub const D3DFMT_L16: u32 = 81;
pub const D3DFMT_R16F: u32 = 111;
pub const D3DFMT_G16R16F: u32 = 112;
pub const D3DFMT_A16B16G16R16F: u32 = 113;
pub const D3DFMT_R32F: u32 = 114;
pub const D3DFMT_G32R32F: u32 = 115;
pub const D3DFMT_A32B32G32R32F: u32 = 116;
pub const D3DFMT_DXT1: u32 = u32::from_le_bytes(*b"DXT1");
pub const D3DFMT_DXT2: u32 = u32::from_le_bytes(*b"DXT2");
pub const D3DFMT_DXT3: u32 = u32::from_le_bytes(*b"DXT3");
pub const D3DFMT_DXT4: u32 = u32::from_le_bytes(*b"DXT4");
pub const D3DFMT_DXT5: u32 = u32::from_le_bytes(*b"DXT5");

// D3D9 D3DRESOURCETYPE
pub const D3DRTYPE_TEXTURE: u32 = 3;
pub const D3DRTYPE_VOLUMETEXTURE: u32 = 4;
pub const D3DRTYPE_CUBETEXTURE: u32 = 5;

// D3DX9 D3DXIMAGE_FILEFORMAT
pub const D3DXIFF_BMP: u32 = 0;
pub const D3DXIFF_JPG: u32 = 1;
pub const D3DXIFF_TGA: u32 = 2;
pub const D3DXIFF_PNG: u32 = 3;
pub const D3DXIFF_DDS: u32 = 4;
pub const D3DXIFF_PPM: u32 = 5;
pub const D3DXIFF_DIB: u32 = 6;
pub const D3DXIFF_HDR: u32 = 7;
pub const D3DXIFF_PFM: u32 = 8;

// D3DX10/11 D3DX10_IMAGE_FILE_FORMAT / D3DX11_IMAGE_FILE_FORMAT
pub const D3DX10_IFF_BMP: u32 = 0;
pub const D3DX10_IFF_JPG: u32 = 1;
pub const D3DX10_IFF_PNG: u32 = 3;
pub const D3DX10_IFF_DDS: u32 = 4;
pub const D3DX10_IFF_TIFF: u32 = 10;
pub const D3DX10_IFF_GIF: u32 = 11;
pub const D3DX10_IFF_WMP: u32 = 12;

// DXGI_FORMAT constants
pub const DXGI_FORMAT_UNKNOWN: u32 = 0;
pub const DXGI_FORMAT_R32G32B32A32_FLOAT: u32 = 2;
pub const DXGI_FORMAT_R16G16B16A16_FLOAT: u32 = 10;
pub const DXGI_FORMAT_R16G16B16A16_UNORM: u32 = 11;
pub const DXGI_FORMAT_R16G16B16A16_SNORM: u32 = 13;
pub const DXGI_FORMAT_R32G32_FLOAT: u32 = 16;
pub const DXGI_FORMAT_R10G10B10A2_UNORM: u32 = 24;
pub const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
pub const DXGI_FORMAT_R8G8B8A8_UNORM_SRGB: u32 = 29;
pub const DXGI_FORMAT_R16G16_FLOAT: u32 = 34;
pub const DXGI_FORMAT_R16G16_UNORM: u32 = 35;
pub const DXGI_FORMAT_R32_FLOAT: u32 = 41;
pub const DXGI_FORMAT_R8G8_UNORM: u32 = 49;
pub const DXGI_FORMAT_R16_FLOAT: u32 = 54;
pub const DXGI_FORMAT_R16_UNORM: u32 = 56;
pub const DXGI_FORMAT_R8_UNORM: u32 = 61;
pub const DXGI_FORMAT_A8_UNORM: u32 = 65;
pub const DXGI_FORMAT_BC1_UNORM: u32 = 71;
pub const DXGI_FORMAT_BC1_UNORM_SRGB: u32 = 72;
pub const DXGI_FORMAT_BC2_UNORM: u32 = 74;
pub const DXGI_FORMAT_BC2_UNORM_SRGB: u32 = 75;
pub const DXGI_FORMAT_BC3_UNORM: u32 = 77;
pub const DXGI_FORMAT_BC3_UNORM_SRGB: u32 = 78;
pub const DXGI_FORMAT_BC4_UNORM: u32 = 80;
pub const DXGI_FORMAT_BC4_SNORM: u32 = 81;
pub const DXGI_FORMAT_BC5_UNORM: u32 = 83;
pub const DXGI_FORMAT_BC5_SNORM: u32 = 84;
pub const DXGI_FORMAT_B5G6R5_UNORM: u32 = 85;
pub const DXGI_FORMAT_B5G5R5A1_UNORM: u32 = 86;
pub const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
pub const DXGI_FORMAT_B8G8R8X8_UNORM: u32 = 88;
pub const DXGI_FORMAT_B8G8R8A8_UNORM_SRGB: u32 = 91;
pub const DXGI_FORMAT_BC6H_UF16: u32 = 95;
pub const DXGI_FORMAT_BC6H_SF16: u32 = 96;
pub const DXGI_FORMAT_BC7_UNORM: u32 = 98;
pub const DXGI_FORMAT_BC7_UNORM_SRGB: u32 = 99;
pub const DXGI_FORMAT_FROM_FILE: u32 = 0xFFFF_FFFD;

// D3D10/D3D11 resource dimensions & misc flags
pub const D3D11_RESOURCE_DIMENSION_TEXTURE1D: u32 = 2;
pub const D3D11_RESOURCE_DIMENSION_TEXTURE2D: u32 = 3;
pub const D3D11_RESOURCE_DIMENSION_TEXTURE3D: u32 = 4;
pub const D3D11_RESOURCE_MISC_TEXTURECUBE: u32 = 0x4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DXIMAGE_INFO {
    pub Width: u32,
    pub Height: u32,
    pub Depth: u32,
    pub MipLevels: u32,
    pub Format: u32,
    pub ResourceType: u32,
    pub ImageFileFormat: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct D3DX10_IMAGE_INFO {
    pub Width: u32,
    pub Height: u32,
    pub Depth: u32,
    pub ArraySize: u32,
    pub MipLevels: u32,
    pub MiscFlags: u32,
    pub Format: u32,
    pub ResourceDimension: u32,
    pub ImageFileFormat: u32,
}

pub type D3DX11_IMAGE_INFO = D3DX10_IMAGE_INFO;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageContainer {
    Bmp,
    Dib,
    Jpg,
    Tga,
    Png,
    Dds,
    Ppm,
    Hdr,
    Pfm,
    Tiff,
    Gif,
}

#[derive(Clone, Debug)]
pub struct ParsedImageInfo {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub array_size: u32,
    pub mip_levels: u32,
    pub misc_flags: u32,
    pub d3d9_format: u32,
    pub dxgi_format: u32,
    pub d3d9_resource_type: u32,
    pub d3d11_dimension: u32,
    pub container: ImageContainer,
    pub dds_data_offset: usize,
    pub dds_is_bgra_legacy: bool,
    pub dds_bitcount: u32,
    pub dds_rmask: u32,
    pub dds_gmask: u32,
    pub dds_bmask: u32,
    pub dds_amask: u32,
}

impl ParsedImageInfo {
    pub fn to_d3dx9(&self) -> Result<D3DXIMAGE_INFO, HRESULT> {
        let iff = match self.container {
            ImageContainer::Bmp => D3DXIFF_BMP,
            ImageContainer::Jpg => D3DXIFF_JPG,
            ImageContainer::Tga => D3DXIFF_TGA,
            ImageContainer::Png => D3DXIFF_PNG,
            ImageContainer::Dds => D3DXIFF_DDS,
            ImageContainer::Ppm => D3DXIFF_PPM,
            ImageContainer::Dib => D3DXIFF_DIB,
            ImageContainer::Hdr => D3DXIFF_HDR,
            ImageContainer::Pfm => D3DXIFF_PFM,
            ImageContainer::Tiff | ImageContainer::Gif => return Err(D3DXERR_INVALIDDATA),
        };
        Ok(D3DXIMAGE_INFO {
            Width: self.width,
            Height: self.height,
            Depth: self.depth,
            MipLevels: self.mip_levels,
            Format: self.d3d9_format,
            ResourceType: self.d3d9_resource_type,
            ImageFileFormat: iff,
        })
    }

    pub fn to_d3dx10(&self) -> Result<D3DX10_IMAGE_INFO, HRESULT> {
        let iff = match self.container {
            ImageContainer::Bmp => D3DX10_IFF_BMP,
            ImageContainer::Jpg => D3DX10_IFF_JPG,
            ImageContainer::Png => D3DX10_IFF_PNG,
            ImageContainer::Dds => D3DX10_IFF_DDS,
            ImageContainer::Tiff => D3DX10_IFF_TIFF,
            ImageContainer::Gif => D3DX10_IFF_GIF,
            ImageContainer::Dib
            | ImageContainer::Tga
            | ImageContainer::Ppm
            | ImageContainer::Hdr
            | ImageContainer::Pfm => return Err(E_FAIL),
        };
        if self.dxgi_format == DXGI_FORMAT_UNKNOWN {
            return Err(E_FAIL);
        }
        Ok(D3DX10_IMAGE_INFO {
            Width: self.width,
            Height: self.height,
            Depth: self.depth,
            ArraySize: self.array_size,
            MipLevels: self.mip_levels,
            MiscFlags: self.misc_flags,
            Format: self.dxgi_format,
            ResourceDimension: self.d3d11_dimension,
            ImageFileFormat: iff,
        })
    }
}

#[derive(Clone, Debug)]
pub struct DecodedSubresource {
    pub data: Vec<u8>,
    pub row_pitch: u32,
    pub slice_pitch: u32,
}

#[derive(Clone, Debug)]
pub struct DecodedTexture {
    pub info: ParsedImageInfo,
    pub dxgi_format: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub array_size: u32,
    pub mip_levels: u32,
    pub misc_flags: u32,
    pub dimension: u32,
    /// Ordered as `[array_slice * mip_levels + mip_level]`.
    pub subresources: Vec<DecodedSubresource>,
}

// ============================================================================
// Byte readers & File/Resource I/O helpers
// ============================================================================

#[inline]
fn rd_u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn rd_u16_be(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_be_bytes([s[0], s[1]]))
}

#[inline]
fn rd_u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
fn rd_u32_be(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
fn rd_i32_le(b: &[u8], off: usize) -> Option<i32> {
    rd_u32_le(b, off).map(|v| v as i32)
}

fn resolve_host_path(win_path: &str) -> Option<PathBuf> {
    if win_path.is_empty() {
        return None;
    }
    if let Some(p) = crate::path::to_host(win_path) {
        if p.exists() {
            return Some(p);
        }
    }
    let direct = PathBuf::from(win_path);
    if direct.exists() {
        return Some(direct);
    }
    crate::path::to_host(win_path)
}

pub unsafe fn read_win_file_a(filename: *const u8) -> Result<Vec<u8>, HRESULT> {
    if filename.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    let s = from_ansi(filename);
    read_win_file_str(&s)
}

pub unsafe fn read_win_file_w(filename: *const u16) -> Result<Vec<u8>, HRESULT> {
    if filename.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    let s = from_wide(filename);
    read_win_file_str(&s)
}

pub fn read_win_file_str(path_str: &str) -> Result<Vec<u8>, HRESULT> {
    let host = resolve_host_path(path_str).ok_or(D3DXERR_INVALIDDATA)?;
    std::fs::read(&host).map_err(|_| D3DXERR_INVALIDDATA)
}

pub unsafe fn read_resource_a(module: *mut c_void, name: *const u8) -> Result<Vec<u8>, HRESULT> {
    if name.is_null() {
        return Err(D3DXERR_INVALIDDATA);
    }
    let rt_rcdata = 10usize as *const u8;
    let hrsrc = crate::kernel32::module::FindResourceA(module, name, rt_rcdata);
    if hrsrc.is_null() {
        return Err(D3DXERR_INVALIDDATA);
    }
    let size = crate::kernel32::module::SizeofResource(module, hrsrc) as usize;
    if size == 0 {
        return Err(D3DXERR_INVALIDDATA);
    }
    let hglobal = crate::kernel32::module::LoadResource(module, hrsrc);
    if hglobal.is_null() {
        return Err(D3DXERR_INVALIDDATA);
    }
    let ptr = crate::kernel32::module::LockResource(hglobal);
    if ptr.is_null() {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(std::slice::from_raw_parts(ptr as *const u8, size).to_vec())
}

pub unsafe fn read_resource_w(module: *mut c_void, name: *const u16) -> Result<Vec<u8>, HRESULT> {
    if name.is_null() {
        return Err(D3DXERR_INVALIDDATA);
    }
    let rt_rcdata = 10usize as *const u16;
    let hrsrc = crate::kernel32::module::FindResourceW(module, name, rt_rcdata);
    if hrsrc.is_null() {
        return Err(D3DXERR_INVALIDDATA);
    }
    let size = crate::kernel32::module::SizeofResource(module, hrsrc) as usize;
    if size == 0 {
        return Err(D3DXERR_INVALIDDATA);
    }
    let hglobal = crate::kernel32::module::LoadResource(module, hrsrc);
    if hglobal.is_null() {
        return Err(D3DXERR_INVALIDDATA);
    }
    let ptr = crate::kernel32::module::LockResource(hglobal);
    if ptr.is_null() {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(std::slice::from_raw_parts(ptr as *const u8, size).to_vec())
}

// ============================================================================
// Format Sizing Helpers
// ============================================================================

pub fn is_bc_dxgi_format(fmt: u32) -> bool {
    matches!(
        fmt,
        DXGI_FORMAT_BC1_UNORM
            | DXGI_FORMAT_BC1_UNORM_SRGB
            | DXGI_FORMAT_BC2_UNORM
            | DXGI_FORMAT_BC2_UNORM_SRGB
            | DXGI_FORMAT_BC3_UNORM
            | DXGI_FORMAT_BC3_UNORM_SRGB
            | DXGI_FORMAT_BC4_UNORM
            | DXGI_FORMAT_BC4_SNORM
            | DXGI_FORMAT_BC5_UNORM
            | DXGI_FORMAT_BC5_SNORM
            | DXGI_FORMAT_BC6H_UF16
            | DXGI_FORMAT_BC6H_SF16
            | DXGI_FORMAT_BC7_UNORM
            | DXGI_FORMAT_BC7_UNORM_SRGB
    )
}

pub fn dxgi_surface_pitch(fmt: u32, width: u32, height: u32) -> Option<(u32, u32)> {
    let w = width.max(1);
    let h = height.max(1);
    if is_bc_dxgi_format(fmt) {
        let block_bytes: u32 = match fmt {
            DXGI_FORMAT_BC1_UNORM
            | DXGI_FORMAT_BC1_UNORM_SRGB
            | DXGI_FORMAT_BC4_UNORM
            | DXGI_FORMAT_BC4_SNORM => 8,
            _ => 16,
        };
        let bw = w.div_ceil(4);
        let bh = h.div_ceil(4);
        let row = bw.checked_mul(block_bytes)?;
        let slice = row.checked_mul(bh)?;
        Some((row, slice))
    } else {
        let bpp: u32 = match fmt {
            DXGI_FORMAT_R32G32B32A32_FLOAT => 16,
            DXGI_FORMAT_R16G16B16A16_FLOAT
            | DXGI_FORMAT_R16G16B16A16_UNORM
            | DXGI_FORMAT_R16G16B16A16_SNORM
            | DXGI_FORMAT_R32G32_FLOAT => 8,
            DXGI_FORMAT_R10G10B10A2_UNORM
            | DXGI_FORMAT_R8G8B8A8_UNORM
            | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
            | DXGI_FORMAT_R16G16_FLOAT
            | DXGI_FORMAT_R16G16_UNORM
            | DXGI_FORMAT_R32_FLOAT
            | DXGI_FORMAT_B8G8R8A8_UNORM
            | DXGI_FORMAT_B8G8R8X8_UNORM
            | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => 4,
            DXGI_FORMAT_R8G8_UNORM
            | DXGI_FORMAT_R16_FLOAT
            | DXGI_FORMAT_R16_UNORM
            | DXGI_FORMAT_B5G6R5_UNORM
            | DXGI_FORMAT_B5G5R5A1_UNORM => 2,
            DXGI_FORMAT_R8_UNORM | DXGI_FORMAT_A8_UNORM => 1,
            _ => return None,
        };
        let row = w.checked_mul(bpp)?;
        let slice = row.checked_mul(h)?;
        Some((row, slice))
    }
}

pub fn max_mip_levels(w: u32, h: u32, d: u32) -> u32 {
    let m = w.max(h).max(d).max(1);
    32 - m.leading_zeros()
}

// ============================================================================
// Header Parsers
// ============================================================================

fn parse_dds_header(data: &[u8], d3d9: bool) -> Result<ParsedImageInfo, HRESULT> {
    if data.len() < 128 || &data[..4] != b"DDS " {
        return Err(D3DXERR_INVALIDDATA);
    }
    let header_size = rd_u32_le(data, 4).ok_or(D3DXERR_INVALIDDATA)?;
    if header_size != 124 {
        return Err(D3DXERR_INVALIDDATA);
    }
    let flags = rd_u32_le(data, 8).ok_or(D3DXERR_INVALIDDATA)?;
    let height = rd_u32_le(data, 12).ok_or(D3DXERR_INVALIDDATA)?;
    let width = rd_u32_le(data, 16).ok_or(D3DXERR_INVALIDDATA)?;
    let raw_depth = rd_u32_le(data, 24).ok_or(D3DXERR_INVALIDDATA)?;
    let raw_mips = rd_u32_le(data, 28).ok_or(D3DXERR_INVALIDDATA)?;
    let pf_size = rd_u32_le(data, 76).ok_or(D3DXERR_INVALIDDATA)?;
    let pf_flags = rd_u32_le(data, 80).ok_or(D3DXERR_INVALIDDATA)?;
    let pf_fourcc = rd_u32_le(data, 84).ok_or(D3DXERR_INVALIDDATA)?;
    let pf_bitcount = rd_u32_le(data, 88).ok_or(D3DXERR_INVALIDDATA)?;
    let pf_rmask = rd_u32_le(data, 92).ok_or(D3DXERR_INVALIDDATA)?;
    let pf_gmask = rd_u32_le(data, 96).ok_or(D3DXERR_INVALIDDATA)?;
    let pf_bmask = rd_u32_le(data, 100).ok_or(D3DXERR_INVALIDDATA)?;
    let pf_amask = rd_u32_le(data, 104).ok_or(D3DXERR_INVALIDDATA)?;
    let caps2 = rd_u32_le(data, 112).ok_or(D3DXERR_INVALIDDATA)?;

    if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM || pf_size != 32
    {
        return Err(D3DXERR_INVALIDDATA);
    }

    const DDSD_MIPMAPCOUNT: u32 = 0x20000;
    const DDSD_DEPTH: u32 = 0x800000;
    const DDPF_ALPHAPIXELS: u32 = 0x1;
    const DDPF_ALPHA: u32 = 0x2;
    const DDPF_FOURCC: u32 = 0x4;
    const DDPF_RGB: u32 = 0x40;
    const DDPF_LUMINANCE: u32 = 0x20000;
    const DDSCAPS2_CUBEMAP: u32 = 0x200;
    const DDSCAPS2_VOLUME: u32 = 0x200000;
    const FOURCC_DX10: u32 = u32::from_le_bytes(*b"DX10");

    let raw_mip_levels = if (flags & DDSD_MIPMAPCOUNT) != 0 && raw_mips > 0 {
        raw_mips
    } else {
        1
    };

    if (pf_flags & DDPF_FOURCC) != 0 && pf_fourcc == FOURCC_DX10 {
        if data.len() < 148 {
            return Err(D3DXERR_INVALIDDATA);
        }
        let dxgi_fmt = rd_u32_le(data, 128).ok_or(D3DXERR_INVALIDDATA)?;
        let res_dim = rd_u32_le(data, 132).ok_or(D3DXERR_INVALIDDATA)?;
        let misc_flag = rd_u32_le(data, 136).ok_or(D3DXERR_INVALIDDATA)?;
        let mut array_size = rd_u32_le(data, 140).ok_or(D3DXERR_INVALIDDATA)?.max(1);
        let is_cube = (misc_flag & D3D11_RESOURCE_MISC_TEXTURECUBE) != 0;
        if is_cube {
            array_size = array_size.checked_mul(6).ok_or(D3DXERR_INVALIDDATA)?;
        }
        if array_size > MAX_DDS_ARRAY_SIZE {
            return Err(D3DXERR_INVALIDDATA);
        }
        let depth = if res_dim == D3D11_RESOURCE_DIMENSION_TEXTURE3D {
            raw_depth.max(1)
        } else {
            1
        };
        if depth > MAX_IMAGE_DIM {
            return Err(D3DXERR_INVALIDDATA);
        }
        let max_mips = max_mip_levels(width, height, depth);
        if raw_mip_levels > max_mips {
            return Err(D3DXERR_INVALIDDATA);
        }
        let mip_levels = raw_mip_levels;
        let sub_count = (array_size as usize)
            .checked_mul(mip_levels as usize)
            .ok_or(D3DXERR_INVALIDDATA)?;
        if sub_count == 0 || sub_count > MAX_DDS_SUBRESOURCES {
            return Err(D3DXERR_INVALIDDATA);
        }
        let d3d9_rt = if is_cube {
            D3DRTYPE_CUBETEXTURE
        } else if res_dim == D3D11_RESOURCE_DIMENSION_TEXTURE3D {
            D3DRTYPE_VOLUMETEXTURE
        } else {
            D3DRTYPE_TEXTURE
        };
        let d3d9_fmt = match dxgi_fmt {
            DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => D3DFMT_A8B8G8R8,
            DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => D3DFMT_A8R8G8B8,
            DXGI_FORMAT_B8G8R8X8_UNORM => D3DFMT_X8R8G8B8,
            DXGI_FORMAT_BC1_UNORM | DXGI_FORMAT_BC1_UNORM_SRGB => D3DFMT_DXT1,
            DXGI_FORMAT_BC2_UNORM | DXGI_FORMAT_BC2_UNORM_SRGB => D3DFMT_DXT3,
            DXGI_FORMAT_BC3_UNORM | DXGI_FORMAT_BC3_UNORM_SRGB => D3DFMT_DXT5,
            DXGI_FORMAT_R32G32B32A32_FLOAT => D3DFMT_A32B32G32R32F,
            DXGI_FORMAT_R16G16B16A16_FLOAT => D3DFMT_A16B16G16R16F,
            DXGI_FORMAT_R16G16B16A16_UNORM => D3DFMT_A16B16G16R16,
            DXGI_FORMAT_R32_FLOAT => D3DFMT_R32F,
            DXGI_FORMAT_R16_FLOAT => D3DFMT_R16F,
            DXGI_FORMAT_A8_UNORM => D3DFMT_A8,
            DXGI_FORMAT_R8_UNORM => D3DFMT_L8,
            _ => D3DFMT_UNKNOWN,
        };
        return Ok(ParsedImageInfo {
            width,
            height,
            depth,
            array_size,
            mip_levels,
            misc_flags: if is_cube {
                D3D11_RESOURCE_MISC_TEXTURECUBE
            } else {
                0
            },
            d3d9_format: d3d9_fmt,
            dxgi_format: dxgi_fmt,
            d3d9_resource_type: d3d9_rt,
            d3d11_dimension: if res_dim == 0 {
                D3D11_RESOURCE_DIMENSION_TEXTURE2D
            } else {
                res_dim
            },
            container: ImageContainer::Dds,
            dds_data_offset: 148,
            dds_is_bgra_legacy: false,
            dds_bitcount: 0,
            dds_rmask: 0,
            dds_gmask: 0,
            dds_bmask: 0,
            dds_amask: 0,
        });
    }

    let is_cube = (caps2 & DDSCAPS2_CUBEMAP) != 0;
    let is_vol = (caps2 & DDSCAPS2_VOLUME) != 0 || ((flags & DDSD_DEPTH) != 0 && raw_depth > 1);
    let depth = if is_vol { raw_depth.max(1) } else { 1 };
    if depth > MAX_IMAGE_DIM {
        return Err(D3DXERR_INVALIDDATA);
    }
    let max_mips = max_mip_levels(width, height, depth);
    if raw_mip_levels > max_mips {
        return Err(D3DXERR_INVALIDDATA);
    }
    let mip_levels = raw_mip_levels;
    let array_size = if is_cube { 6 } else { 1 };
    let d3d9_rt = if is_cube {
        D3DRTYPE_CUBETEXTURE
    } else if is_vol {
        D3DRTYPE_VOLUMETEXTURE
    } else {
        D3DRTYPE_TEXTURE
    };
    let d3d11_dim = if is_vol {
        D3D11_RESOURCE_DIMENSION_TEXTURE3D
    } else {
        D3D11_RESOURCE_DIMENSION_TEXTURE2D
    };

    let (d3d9_fmt, dxgi_fmt, is_bgra_legacy) = if d3d9 {
        let code = super::surface_load::legacy_dds_format(
            pf_flags,
            pf_fourcc,
            pf_bitcount,
            [pf_rmask, pf_gmask, pf_bmask, pf_amask],
        )?;
        if matches!(code, D3DFMT_P8 | D3DFMT_A8P8) && data.len() < 128 + 256 * 4 {
            return Err(D3DXERR_INVALIDDATA);
        }
        (code, DXGI_FORMAT_UNKNOWN, false)
    } else if (pf_flags & DDPF_FOURCC) != 0 {
        match pf_fourcc {
            x if x == D3DFMT_DXT1 => (D3DFMT_DXT1, DXGI_FORMAT_BC1_UNORM, false),
            x if x == D3DFMT_DXT2 => (D3DFMT_DXT2, DXGI_FORMAT_BC2_UNORM, false),
            x if x == D3DFMT_DXT3 => (D3DFMT_DXT3, DXGI_FORMAT_BC2_UNORM, false),
            x if x == D3DFMT_DXT4 => (D3DFMT_DXT4, DXGI_FORMAT_BC3_UNORM, false),
            x if x == D3DFMT_DXT5 => (D3DFMT_DXT5, DXGI_FORMAT_BC3_UNORM, false),
            x if x == u32::from_le_bytes(*b"ATI1") || x == u32::from_le_bytes(*b"BC4U") => {
                (x, DXGI_FORMAT_BC4_UNORM, false)
            }
            x if x == u32::from_le_bytes(*b"BC4S") => (x, DXGI_FORMAT_BC4_SNORM, false),
            x if x == u32::from_le_bytes(*b"ATI2") || x == u32::from_le_bytes(*b"BC5U") => {
                (x, DXGI_FORMAT_BC5_UNORM, false)
            }
            x if x == u32::from_le_bytes(*b"BC5S") => (x, DXGI_FORMAT_BC5_SNORM, false),
            36 => (D3DFMT_A16B16G16R16, DXGI_FORMAT_R16G16B16A16_UNORM, false),
            110 => (110, DXGI_FORMAT_R16G16B16A16_SNORM, false),
            111 => (D3DFMT_R16F, DXGI_FORMAT_R16_FLOAT, false),
            112 => (D3DFMT_G16R16F, DXGI_FORMAT_R16G16_FLOAT, false),
            113 => (D3DFMT_A16B16G16R16F, DXGI_FORMAT_R16G16B16A16_FLOAT, false),
            114 => (D3DFMT_R32F, DXGI_FORMAT_R32_FLOAT, false),
            115 => (D3DFMT_G32R32F, DXGI_FORMAT_R32G32_FLOAT, false),
            116 => (D3DFMT_A32B32G32R32F, DXGI_FORMAT_R32G32B32A32_FLOAT, false),
            _ => return Err(D3DXERR_INVALIDDATA),
        }
    } else if (pf_flags & DDPF_RGB) != 0 {
        let has_alpha = (pf_flags & DDPF_ALPHAPIXELS) != 0;
        match pf_bitcount {
            32 => {
                if pf_rmask == 0x00FF_0000 && pf_gmask == 0x0000_FF00 && pf_bmask == 0x0000_00FF {
                    if has_alpha && pf_amask == 0xFF00_0000 {
                        (D3DFMT_A8R8G8B8, DXGI_FORMAT_R8G8B8A8_UNORM, true)
                    } else {
                        (D3DFMT_X8R8G8B8, DXGI_FORMAT_R8G8B8A8_UNORM, true)
                    }
                } else if pf_rmask == 0x0000_00FF
                    && pf_gmask == 0x0000_FF00
                    && pf_bmask == 0x00FF_0000
                {
                    if has_alpha && pf_amask == 0xFF00_0000 {
                        (D3DFMT_A8B8G8R8, DXGI_FORMAT_R8G8B8A8_UNORM, false)
                    } else {
                        (D3DFMT_X8B8G8R8, DXGI_FORMAT_R8G8B8A8_UNORM, false)
                    }
                } else if pf_rmask == 0x3FF0_0000 && pf_gmask == 0x000F_FC00 {
                    (D3DFMT_A2R10G10B10, DXGI_FORMAT_R10G10B10A2_UNORM, true)
                } else if pf_rmask == 0x0000_03FF && pf_gmask == 0x000F_FC00 {
                    (D3DFMT_A2B10G10R10, DXGI_FORMAT_R10G10B10A2_UNORM, false)
                } else if pf_rmask == 0x0000_FFFF && pf_gmask == 0xFFFF_0000 {
                    (D3DFMT_G16R16, DXGI_FORMAT_R16G16_UNORM, false)
                } else {
                    (D3DFMT_A8R8G8B8, DXGI_FORMAT_R8G8B8A8_UNORM, true)
                }
            }
            24 => (D3DFMT_R8G8B8, DXGI_FORMAT_R8G8B8A8_UNORM, true),
            16 => {
                if pf_rmask == 0xF800 && pf_gmask == 0x07E0 && pf_bmask == 0x001F {
                    (D3DFMT_R5G6B5, DXGI_FORMAT_R8G8B8A8_UNORM, true)
                } else if pf_rmask == 0x7C00 && pf_gmask == 0x03E0 && pf_bmask == 0x001F {
                    if has_alpha {
                        (D3DFMT_A1R5G5B5, DXGI_FORMAT_R8G8B8A8_UNORM, true)
                    } else {
                        (D3DFMT_X1R5G5B5, DXGI_FORMAT_R8G8B8A8_UNORM, true)
                    }
                } else if pf_rmask == 0x0F00 && pf_gmask == 0x00F0 && pf_bmask == 0x000F {
                    if has_alpha {
                        (D3DFMT_A4R4G4B4, DXGI_FORMAT_R8G8B8A8_UNORM, true)
                    } else {
                        (D3DFMT_X4R4G4B4, DXGI_FORMAT_R8G8B8A8_UNORM, true)
                    }
                } else {
                    (D3DFMT_R5G6B5, DXGI_FORMAT_R8G8B8A8_UNORM, true)
                }
            }
            _ => return Err(D3DXERR_INVALIDDATA),
        }
    } else if (pf_flags & DDPF_LUMINANCE) != 0 {
        match pf_bitcount {
            8 => (D3DFMT_L8, DXGI_FORMAT_R8G8B8A8_UNORM, true),
            16 if (pf_flags & DDPF_ALPHAPIXELS) != 0 => {
                (D3DFMT_A8L8, DXGI_FORMAT_R8G8B8A8_UNORM, true)
            }
            16 => (D3DFMT_L16, DXGI_FORMAT_R16G16B16A16_UNORM, true),
            _ => return Err(D3DXERR_INVALIDDATA),
        }
    } else if (pf_flags & DDPF_ALPHA) != 0 && pf_bitcount == 8 {
        (D3DFMT_A8, DXGI_FORMAT_A8_UNORM, false)
    } else {
        return Err(D3DXERR_INVALIDDATA);
    };

    Ok(ParsedImageInfo {
        width,
        height,
        depth,
        array_size,
        mip_levels,
        misc_flags: if is_cube {
            D3D11_RESOURCE_MISC_TEXTURECUBE
        } else {
            0
        },
        d3d9_format: d3d9_fmt,
        dxgi_format: dxgi_fmt,
        d3d9_resource_type: d3d9_rt,
        d3d11_dimension: d3d11_dim,
        container: ImageContainer::Dds,
        dds_data_offset: if d3d9 && matches!(d3d9_fmt, D3DFMT_P8 | D3DFMT_A8P8) {
            128 + 256 * 4
        } else {
            128
        },
        dds_is_bgra_legacy: is_bgra_legacy,
        dds_bitcount: pf_bitcount,
        dds_rmask: pf_rmask,
        dds_gmask: pf_gmask,
        dds_bmask: pf_bmask,
        dds_amask: pf_amask,
    })
}

fn parse_png_header(data: &[u8]) -> Result<ParsedImageInfo, HRESULT> {
    if data.len() < 29 || &data[..8] != b"\x89PNG\r\n\x1a\n" || &data[12..16] != b"IHDR" {
        return Err(D3DXERR_INVALIDDATA);
    }
    let width = rd_u32_be(data, 16).ok_or(D3DXERR_INVALIDDATA)?;
    let height = rd_u32_be(data, 20).ok_or(D3DXERR_INVALIDDATA)?;
    let bit_depth = data[24];
    let color_type = data[25];
    if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(D3DXERR_INVALIDDATA);
    }
    let (d3d9_fmt, dxgi_fmt) = match (color_type, bit_depth) {
        (6, 16) => (D3DFMT_A16B16G16R16, DXGI_FORMAT_R16G16B16A16_UNORM),
        (2 | 4, 16) => (D3DFMT_A16B16G16R16, DXGI_FORMAT_R8G8B8A8_UNORM),
        (6, _) | (4, _) => (D3DFMT_A8R8G8B8, DXGI_FORMAT_R8G8B8A8_UNORM),
        (0, 16) => (D3DFMT_L16, DXGI_FORMAT_R16_UNORM),
        (0, _) => (D3DFMT_L8, DXGI_FORMAT_R8_UNORM),
        (2, _) => (D3DFMT_X8R8G8B8, DXGI_FORMAT_R8G8B8A8_UNORM),
        (3, _) => (D3DFMT_P8, DXGI_FORMAT_R8G8B8A8_UNORM),
        _ => (D3DFMT_A8R8G8B8, DXGI_FORMAT_R8G8B8A8_UNORM),
    };
    Ok(ParsedImageInfo {
        width,
        height,
        depth: 1,
        array_size: 1,
        mip_levels: 1,
        misc_flags: 0,
        d3d9_format: d3d9_fmt,
        dxgi_format: dxgi_fmt,
        d3d9_resource_type: D3DRTYPE_TEXTURE,
        d3d11_dimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
        container: ImageContainer::Png,
        dds_data_offset: 0,
        dds_is_bgra_legacy: false,
        dds_bitcount: 0,
        dds_rmask: 0,
        dds_gmask: 0,
        dds_bmask: 0,
        dds_amask: 0,
    })
}

// D3DX9 preserves the packed BMP layout. Leave the shared DXGI metadata
// tied to the RGBA conversion used by D3DX10 and D3DX11.
pub(super) fn bitmap_mask_format(dib: &[u8], bits: u16) -> Option<u32> {
    let size = rd_u32_le(dib, 0)?;
    if !matches!(size, 40 | 52 | 56 | 108 | 124) || rd_u32_le(dib, 16)? != 3 {
        return None;
    }
    let r = rd_u32_le(dib, 40)?;
    let g = rd_u32_le(dib, 44)?;
    let b = rd_u32_le(dib, 48)?;
    let a = if size >= 56 { rd_u32_le(dib, 52)? } else { 0 };
    Some(match (bits, r, g, b, a) {
        (16, 0xf800, 0x07e0, 0x001f, 0) => D3DFMT_R5G6B5,
        (16, 0x7c00, 0x03e0, 0x001f, 0) => D3DFMT_X1R5G5B5,
        (16, 0x7c00, 0x03e0, 0x001f, 0x8000) => D3DFMT_A1R5G5B5,
        (16, 0x0f00, 0x00f0, 0x000f, 0) => D3DFMT_X4R4G4B4,
        (16, 0x0f00, 0x00f0, 0x000f, 0xf000) => D3DFMT_A4R4G4B4,
        (16, 0x00e0, 0x001c, 0x0003, 0xff00) => 29, // A8R3G3B2
        (32, 0xff0000, 0xff00, 0xff, 0) => D3DFMT_X8R8G8B8,
        (32, 0xff0000, 0xff00, 0xff, 0xff000000) => D3DFMT_A8R8G8B8,
        (32, 0xff, 0xff00, 0xff0000, 0) => D3DFMT_X8B8G8R8,
        (32, 0xff, 0xff00, 0xff0000, 0xff000000) => D3DFMT_A8B8G8R8,
        (32, 0x3ff00000, 0xffc00, 0x3ff, 0xc0000000) => D3DFMT_A2R10G10B10,
        (32, 0x3ff, 0xffc00, 0x3ff00000, 0xc0000000) => D3DFMT_A2B10G10R10,
        (32, 0xffff, 0xffff0000, 0, 0) => D3DFMT_G16R16,
        _ => return None,
    })
}

fn parse_bmp_or_dib_header(data: &[u8], is_bmp: bool) -> Result<ParsedImageInfo, HRESULT> {
    let off = if is_bmp { 14 } else { 0 };
    if data.len() < off + 12 {
        return Err(D3DXERR_INVALIDDATA);
    }
    let dib_size = rd_u32_le(data, off).ok_or(D3DXERR_INVALIDDATA)?;
    let (width, height, bpp) = if dib_size == 12 {
        let w = rd_u16_le(data, off + 4).ok_or(D3DXERR_INVALIDDATA)? as u32;
        let h = rd_u16_le(data, off + 6).ok_or(D3DXERR_INVALIDDATA)? as u32;
        let b = rd_u16_le(data, off + 10).ok_or(D3DXERR_INVALIDDATA)?;
        (w, h, b)
    } else if dib_size >= 40 && data.len() >= off + 40 {
        let w = rd_i32_le(data, off + 4).ok_or(D3DXERR_INVALIDDATA)?;
        let h = rd_i32_le(data, off + 8).ok_or(D3DXERR_INVALIDDATA)?;
        let b = rd_u16_le(data, off + 14).ok_or(D3DXERR_INVALIDDATA)?;
        if w <= 0 || h == 0 {
            return Err(D3DXERR_INVALIDDATA);
        }
        (w as u32, h.unsigned_abs(), b)
    } else {
        return Err(D3DXERR_INVALIDDATA);
    };
    if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(D3DXERR_INVALIDDATA);
    }
    let d3d9_fmt = match bpp {
        32 => bitmap_mask_format(&data[off..], bpp).unwrap_or(D3DFMT_X8R8G8B8),
        24 => D3DFMT_R8G8B8,
        16 => bitmap_mask_format(&data[off..], bpp).unwrap_or(D3DFMT_X1R5G5B5),
        8 | 4 | 1 => D3DFMT_P8,
        _ => return Err(D3DXERR_INVALIDDATA),
    };
    Ok(ParsedImageInfo {
        width,
        height,
        depth: 1,
        array_size: 1,
        mip_levels: 1,
        misc_flags: 0,
        d3d9_format: d3d9_fmt,
        dxgi_format: DXGI_FORMAT_R8G8B8A8_UNORM,
        d3d9_resource_type: D3DRTYPE_TEXTURE,
        d3d11_dimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
        container: if is_bmp {
            ImageContainer::Bmp
        } else {
            ImageContainer::Dib
        },
        dds_data_offset: 0,
        dds_is_bgra_legacy: false,
        dds_bitcount: 0,
        dds_rmask: 0,
        dds_gmask: 0,
        dds_bmask: 0,
        dds_amask: 0,
    })
}

fn parse_jpeg_header(data: &[u8]) -> Result<ParsedImageInfo, HRESULT> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return Err(D3DXERR_INVALIDDATA);
    }
    let mut i = 2usize;
    while i + 3 < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        let seg_len = rd_u16_be(data, i).ok_or(D3DXERR_INVALIDDATA)? as usize;
        if seg_len < 2 || i + seg_len > data.len() {
            return Err(D3DXERR_INVALIDDATA);
        }
        let is_sof = matches!(
            marker,
            0xC0 | 0xC1 | 0xC2 | 0xC3 | 0xC5 | 0xC6 | 0xC7 | 0xC9 | 0xCA | 0xCB | 0xCD | 0xCE | 0xCF
        );
        if is_sof && seg_len >= 7 {
            let height = rd_u16_be(data, i + 3).ok_or(D3DXERR_INVALIDDATA)? as u32;
            let width = rd_u16_be(data, i + 5).ok_or(D3DXERR_INVALIDDATA)? as u32;
            if width == 0 || height == 0 {
                return Err(D3DXERR_INVALIDDATA);
            }
            return Ok(ParsedImageInfo {
                width,
                height,
                depth: 1,
                array_size: 1,
                mip_levels: 1,
                misc_flags: 0,
                d3d9_format: D3DFMT_X8R8G8B8,
                dxgi_format: DXGI_FORMAT_R8G8B8A8_UNORM,
                d3d9_resource_type: D3DRTYPE_TEXTURE,
                d3d11_dimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
                container: ImageContainer::Jpg,
                dds_data_offset: 0,
                dds_is_bgra_legacy: false,
                dds_bitcount: 0,
                dds_rmask: 0,
                dds_gmask: 0,
                dds_bmask: 0,
                dds_amask: 0,
            });
        }
        i += seg_len;
    }
    Err(D3DXERR_INVALIDDATA)
}

fn parse_gif_header(data: &[u8]) -> Result<ParsedImageInfo, HRESULT> {
    if data.len() < 10 || (&data[..6] != b"GIF87a" && &data[..6] != b"GIF89a") {
        return Err(D3DXERR_INVALIDDATA);
    }
    let width = rd_u16_le(data, 6).ok_or(D3DXERR_INVALIDDATA)? as u32;
    let height = rd_u16_le(data, 8).ok_or(D3DXERR_INVALIDDATA)? as u32;
    if width == 0 || height == 0 {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(ParsedImageInfo {
        width,
        height,
        depth: 1,
        array_size: 1,
        mip_levels: 1,
        misc_flags: 0,
        d3d9_format: D3DFMT_A8R8G8B8,
        dxgi_format: DXGI_FORMAT_R8G8B8A8_UNORM,
        d3d9_resource_type: D3DRTYPE_TEXTURE,
        d3d11_dimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
        container: ImageContainer::Gif,
        dds_data_offset: 0,
        dds_is_bgra_legacy: false,
        dds_bitcount: 0,
        dds_rmask: 0,
        dds_gmask: 0,
        dds_bmask: 0,
        dds_amask: 0,
    })
}

fn parse_tiff_header(data: &[u8]) -> Result<ParsedImageInfo, HRESULT> {
    if data.len() < 8 {
        return Err(D3DXERR_INVALIDDATA);
    }
    let le = if &data[..4] == b"II*\0" {
        true
    } else if &data[..4] == b"MM\0*" {
        false
    } else {
        return Err(D3DXERR_INVALIDDATA);
    };
    let rd16 = |o: usize| if le { rd_u16_le(data, o) } else { rd_u16_be(data, o) };
    let rd32 = |o: usize| if le { rd_u32_le(data, o) } else { rd_u32_be(data, o) };
    let ifd_off = rd32(4).ok_or(D3DXERR_INVALIDDATA)? as usize;
    let count = rd16(ifd_off).ok_or(D3DXERR_INVALIDDATA)? as usize;
    let mut width = 0u32;
    let mut height = 0u32;
    for i in 0..count {
        let e = ifd_off + 2 + i * 12;
        if e + 12 > data.len() {
            break;
        }
        let tag = rd16(e).unwrap_or(0);
        let typ = rd16(e + 2).unwrap_or(0);
        let val = if typ == 3 {
            rd16(e + 8).unwrap_or(0) as u32
        } else {
            rd32(e + 8).unwrap_or(0)
        };
        if tag == 256 {
            width = val;
        } else if tag == 257 {
            height = val;
        }
    }
    if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(ParsedImageInfo {
        width,
        height,
        depth: 1,
        array_size: 1,
        mip_levels: 1,
        misc_flags: 0,
        d3d9_format: D3DFMT_A8R8G8B8,
        dxgi_format: DXGI_FORMAT_R8G8B8A8_UNORM,
        d3d9_resource_type: D3DRTYPE_TEXTURE,
        d3d11_dimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
        container: ImageContainer::Tiff,
        dds_data_offset: 0,
        dds_is_bgra_legacy: false,
        dds_bitcount: 0,
        dds_rmask: 0,
        dds_gmask: 0,
        dds_bmask: 0,
        dds_amask: 0,
    })
}

fn parse_ppm_header(data: &[u8]) -> Result<ParsedImageInfo, HRESULT> {
    if data.len() < 7 || (data[0] != b'P' || (data[1] != b'3' && data[1] != b'6')) {
        return Err(D3DXERR_INVALIDDATA);
    }
    let mut idx = 2usize;
    let mut next_tok = || -> Option<u32> {
        while idx < data.len() {
            if data[idx].is_ascii_whitespace() {
                idx += 1;
            } else if data[idx] == b'#' {
                while idx < data.len() && data[idx] != b'\n' {
                    idx += 1;
                }
            } else {
                break;
            }
        }
        let start = idx;
        while idx < data.len() && !data[idx].is_ascii_whitespace() {
            idx += 1;
        }
        std::str::from_utf8(data.get(start..idx)?).ok()?.parse::<u32>().ok()
    };
    let width = next_tok().ok_or(D3DXERR_INVALIDDATA)?;
    let height = next_tok().ok_or(D3DXERR_INVALIDDATA)?;
    let _maxval = next_tok().ok_or(D3DXERR_INVALIDDATA)?;
    if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(ParsedImageInfo {
        width,
        height,
        depth: 1,
        array_size: 1,
        mip_levels: 1,
        misc_flags: 0,
        d3d9_format: D3DFMT_X8R8G8B8,
        dxgi_format: DXGI_FORMAT_R8G8B8A8_UNORM,
        d3d9_resource_type: D3DRTYPE_TEXTURE,
        d3d11_dimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
        container: ImageContainer::Ppm,
        dds_data_offset: 0,
        dds_is_bgra_legacy: false,
        dds_bitcount: 0,
        dds_rmask: 0,
        dds_gmask: 0,
        dds_bmask: 0,
        dds_amask: 0,
    })
}

fn parse_pfm_header(data: &[u8]) -> Result<ParsedImageInfo, HRESULT> {
    if data.len() < 7 || data[0] != b'P' || (data[1] != b'F' && data[1] != b'f') {
        return Err(D3DXERR_INVALIDDATA);
    }
    // PFM stores raw IEEE samples directly after three ASCII lines.
    // Parsing a fixed-size prefix as UTF-8 rejects valid binary rasters.
    let mut parts = data[2..data.len().min(128)]
        .split(u8::is_ascii_whitespace)
        .filter(|s| !s.is_empty());
    let mut dimension = || {
        let s = std::str::from_utf8(parts.next()?).ok()?;
        s.parse::<u32>().ok()
    };
    let width = dimension().ok_or(D3DXERR_INVALIDDATA)?;
    let height = dimension().ok_or(D3DXERR_INVALIDDATA)?;
    if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(ParsedImageInfo {
        width,
        height,
        depth: 1,
        array_size: 1,
        mip_levels: 1,
        misc_flags: 0,
        d3d9_format: D3DFMT_A32B32G32R32F,
        dxgi_format: DXGI_FORMAT_R32G32B32A32_FLOAT,
        d3d9_resource_type: D3DRTYPE_TEXTURE,
        d3d11_dimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
        container: ImageContainer::Pfm,
        dds_data_offset: 0,
        dds_is_bgra_legacy: false,
        dds_bitcount: 0,
        dds_rmask: 0,
        dds_gmask: 0,
        dds_bmask: 0,
        dds_amask: 0,
    })
}

// Radiance describes the scanline order first and the pixel order
// within each scanline second. Positive Y runs from bottom to top.
pub(super) struct HdrOrientation {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) columns: bool,
    pub(super) reverse_x: bool,
    pub(super) reverse_y: bool,
}

pub(super) fn hdr_orientation(line: &str) -> Result<HdrOrientation, HRESULT> {
    let mut fields = line.split_ascii_whitespace();
    let first = fields.next().ok_or(D3DXERR_INVALIDDATA)?;
    let n = fields.next().ok_or(D3DXERR_INVALIDDATA)?;
    let second = fields.next().ok_or(D3DXERR_INVALIDDATA)?;
    let m = fields.next().ok_or(D3DXERR_INVALIDDATA)?;
    if fields.next().is_some() {
        return Err(D3DXERR_INVALIDDATA);
    }
    let dimension = |s: &str| {
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(D3DXERR_INVALIDDATA);
        }
        s.parse::<u32>()
            .ok()
            .filter(|d| (1..=MAX_IMAGE_DIM).contains(d))
            .ok_or(D3DXERR_INVALIDDATA)
    };
    let (x, w, y, h, columns) = match (first, second) {
        ("+X" | "-X", "+Y" | "-Y") => (first, n, second, m, true),
        ("+Y" | "-Y", "+X" | "-X") => (second, m, first, n, false),
        _ => return Err(D3DXERR_INVALIDDATA),
    };
    Ok(HdrOrientation {
        width: dimension(w)?,
        height: dimension(h)?,
        columns,
        reverse_x: x == "-X",
        reverse_y: y == "+Y",
    })
}

fn parse_hdr_header(data: &[u8]) -> Result<ParsedImageInfo, HRESULT> {
    if !data.starts_with(b"#?RADIANCE") && !data.starts_with(b"#?RGBE") {
        return Err(D3DXERR_INVALIDDATA);
    }
    let limit = data.len().min(2048);
    let text = String::from_utf8_lossy(&data[..limit]);
    let mut lines = text.lines();
    let mut dims_line = None;
    let mut seen_blank = false;
    for line in &mut lines {
        if line.is_empty() {
            seen_blank = true;
            continue;
        }
        if seen_blank {
            dims_line = Some(line);
            break;
        }
    }
    let HdrOrientation { width, height, .. } =
        hdr_orientation(dims_line.ok_or(D3DXERR_INVALIDDATA)?)?;
    Ok(ParsedImageInfo {
        width,
        height,
        depth: 1,
        array_size: 1,
        mip_levels: 1,
        misc_flags: 0,
        d3d9_format: D3DFMT_A32B32G32R32F,
        dxgi_format: DXGI_FORMAT_R32G32B32A32_FLOAT,
        d3d9_resource_type: D3DRTYPE_TEXTURE,
        d3d11_dimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
        container: ImageContainer::Hdr,
        dds_data_offset: 0,
        dds_is_bgra_legacy: false,
        dds_bitcount: 0,
        dds_rmask: 0,
        dds_gmask: 0,
        dds_bmask: 0,
        dds_amask: 0,
    })
}

fn parse_tga_header(data: &[u8]) -> Result<ParsedImageInfo, HRESULT> {
    if data.len() < 18 {
        return Err(D3DXERR_INVALIDDATA);
    }
    let color_map_type = data[1];
    let image_type = data[2];
    let width = rd_u16_le(data, 12).ok_or(D3DXERR_INVALIDDATA)? as u32;
    let height = rd_u16_le(data, 14).ok_or(D3DXERR_INVALIDDATA)? as u32;
    let bpp = data[16];
    let map_start = rd_u16_le(data, 3).ok_or(D3DXERR_INVALIDDATA)? as usize;
    let map_len = rd_u16_le(data, 5).ok_or(D3DXERR_INVALIDDATA)? as usize;
    let header_len = 18 + data[0] as usize + map_len * (data[7] as usize).div_ceil(8);
    if width == 0
        || height == 0
        || color_map_type > 1
        || (color_map_type == 1 && (map_len == 0 || !matches!(data[7], 15 | 16 | 24 | 32)))
        || header_len > data.len()
    {
        return Err(D3DXERR_INVALIDDATA);
    }
    // Wine's d3dx9_36/tests/surface.c distinguishes 15-bit RGB from
    // 16-bit ARGB and reports P8 for all supported color-map depths.
    let d3d9_fmt = match (image_type, bpp) {
        (1 | 9, 8) if color_map_type == 1 && map_start + map_len <= 256 => D3DFMT_P8,
        (3 | 11, 8) => D3DFMT_L8,
        (2 | 10, 32) => D3DFMT_A8R8G8B8,
        (2 | 10, 24) => D3DFMT_R8G8B8,
        (2 | 10, 16) => D3DFMT_A1R5G5B5,
        (2 | 10, 15) => D3DFMT_X1R5G5B5,
        _ => return Err(D3DXERR_INVALIDDATA),
    };
    Ok(ParsedImageInfo {
        width,
        height,
        depth: 1,
        array_size: 1,
        mip_levels: 1,
        misc_flags: 0,
        d3d9_format: d3d9_fmt,
        dxgi_format: DXGI_FORMAT_R8G8B8A8_UNORM,
        d3d9_resource_type: D3DRTYPE_TEXTURE,
        d3d11_dimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
        container: ImageContainer::Tga,
        dds_data_offset: 0,
        dds_is_bgra_legacy: false,
        dds_bitcount: 0,
        dds_rmask: 0,
        dds_gmask: 0,
        dds_bmask: 0,
        dds_amask: 0,
    })
}

// D3DX9 and DXGI differ on several legacy DDS pixel masks. Only
// D3DX9 interprets the palette stored ahead of indexed mip data.
pub(super) fn parse_d3d9_image_info(data: &[u8]) -> Result<ParsedImageInfo, HRESULT> {
    if data.starts_with(b"DDS ") {
        return parse_dds_header(data, true);
    }
    parse_image_info(data)
}

pub fn parse_image_info(data: &[u8]) -> Result<ParsedImageInfo, HRESULT> {
    if data.len() < 4 {
        return Err(D3DXERR_INVALIDDATA);
    }
    if data.starts_with(b"DDS ") {
        return parse_dds_header(data, false);
    }
    if data.len() >= 8 && &data[..8] == b"\x89PNG\r\n\x1a\n" {
        return parse_png_header(data);
    }
    if data[0] == b'B' && data[1] == b'M' {
        return parse_bmp_or_dib_header(data, true);
    }
    if data[0] == 0xFF && data[1] == 0xD8 {
        return parse_jpeg_header(data);
    }
    if data.len() >= 6 && (&data[..6] == b"GIF87a" || &data[..6] == b"GIF89a") {
        return parse_gif_header(data);
    }
    if &data[..4] == b"II*\0" || &data[..4] == b"MM\0*" {
        return parse_tiff_header(data);
    }
    if data.starts_with(b"#?RADIANCE") || data.starts_with(b"#?RGBE") {
        return parse_hdr_header(data);
    }
    if data[0] == b'P' && (data[1] == b'3' || data[1] == b'6') && data[2].is_ascii_whitespace() {
        return parse_ppm_header(data);
    }
    if data[0] == b'P' && (data[1] == b'F' || data[1] == b'f') && data[2].is_ascii_whitespace() {
        return parse_pfm_header(data);
    }
    if let Some(dib_sz) = rd_u32_le(data, 0) {
        if matches!(dib_sz, 12 | 40 | 52 | 56 | 108 | 124) {
            if let Ok(info) = parse_bmp_or_dib_header(data, false) {
                return Ok(info);
            }
        }
    }
    parse_tga_header(data)
}

// ============================================================================
// Pixel Decoders (DDS, BMP/DIB, TGA, PPM, Apple ImageIO for PNG/JPG/GIF/TIFF)
// ============================================================================

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod platform_imageio {
    use super::*;

    #[repr(C)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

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

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFDataCreate(alloc: *const c_void, bytes: *const u8, len: isize) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceRelease(cs: *mut c_void);
        fn CGImageGetWidth(img: *mut c_void) -> usize;
        fn CGImageGetHeight(img: *mut c_void) -> usize;
        fn CGImageGetAlphaInfo(img: *mut c_void) -> u32;
        fn CGImageRelease(img: *mut c_void);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bpc: usize,
            bpr: usize,
            cs: *mut c_void,
            bitmap_info: u32,
        ) -> *mut c_void;
        fn CGContextDrawImage(ctx: *mut c_void, rect: CGRect, img: *mut c_void);
        fn CGContextRelease(ctx: *mut c_void);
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
    }

    const K_CG_IMAGE_ALPHA_NONE: u32 = 0;
    const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;
    const K_CG_IMAGE_ALPHA_NONE_SKIP_LAST: u32 = 5;
    const K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST: u32 = 6;
    const K_CG_BITMAP_BYTE_ORDER_32_BIG: u32 = 4 << 12;

    pub fn decode_rgba8(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), HRESULT> {
        if bytes.is_empty() {
            return Err(D3DXERR_INVALIDDATA);
        }
        unsafe {
            let cf = CfGuard(CFDataCreate(
                std::ptr::null(),
                bytes.as_ptr(),
                bytes.len() as isize,
            ));
            if cf.0.is_null() {
                return Err(E_OUTOFMEMORY);
            }
            let src = CfGuard(CGImageSourceCreateWithData(cf.0, std::ptr::null()) as *const c_void);
            if src.0.is_null() || CGImageSourceGetCount(src.0 as *mut c_void) == 0 {
                return Err(D3DXERR_INVALIDDATA);
            }
            let img = CgImageGuard(CGImageSourceCreateImageAtIndex(
                src.0 as *mut c_void,
                0,
                std::ptr::null(),
            ));
            if img.0.is_null() {
                return Err(D3DXERR_INVALIDDATA);
            }
            let w = CGImageGetWidth(img.0);
            let h = CGImageGetHeight(img.0);
            if w == 0 || h == 0 || w > MAX_IMAGE_DIM as usize || h > MAX_IMAGE_DIM as usize {
                return Err(D3DXERR_INVALIDDATA);
            }
            let stride = w.checked_mul(4).ok_or(E_OUTOFMEMORY)?;
            let total = stride.checked_mul(h).ok_or(E_OUTOFMEMORY)?;
            if total > MAX_DECODE_BYTES {
                return Err(E_OUTOFMEMORY);
            }
            let cs = CgColorSpaceGuard(CGColorSpaceCreateDeviceRGB());
            if cs.0.is_null() {
                return Err(E_FAIL);
            }
            let mut rgba = vec![0u8; total];
            let ctx = CgContextGuard(CGBitmapContextCreate(
                rgba.as_mut_ptr() as *mut c_void,
                w,
                h,
                8,
                stride,
                cs.0,
                K_CG_BITMAP_BYTE_ORDER_32_BIG | K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST,
            ));
            if ctx.0.is_null() {
                return Err(E_FAIL);
            }
            CGContextDrawImage(
                ctx.0,
                CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: CGSize {
                        width: w as f64,
                        height: h as f64,
                    },
                },
                img.0,
            );
            drop(ctx);
            let alpha_info = CGImageGetAlphaInfo(img.0);
            let has_alpha = !matches!(
                alpha_info,
                K_CG_IMAGE_ALPHA_NONE
                    | K_CG_IMAGE_ALPHA_NONE_SKIP_LAST
                    | K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST
            );
            if has_alpha {
                for px in rgba.chunks_exact_mut(4) {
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
                for px in rgba.chunks_exact_mut(4) {
                    px[3] = 0xFF;
                }
            }
            Ok((w as u32, h as u32, rgba))
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod platform_imageio {
    use super::*;
    pub fn decode_rgba8(_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), HRESULT> {
        Err(E_FAIL)
    }
}

fn decode_bmp_rgba8(data: &[u8], is_bmp: bool) -> Result<(u32, u32, Vec<u8>), HRESULT> {
    let off = if is_bmp { 14 } else { 0 };
    if data.len() < off + 40 {
        return Err(D3DXERR_INVALIDDATA);
    }
    let dib_size = rd_u32_le(data, off).ok_or(D3DXERR_INVALIDDATA)? as usize;
    let w = rd_i32_le(data, off + 4).ok_or(D3DXERR_INVALIDDATA)?;
    let h_signed = rd_i32_le(data, off + 8).ok_or(D3DXERR_INVALIDDATA)?;
    let bpp = rd_u16_le(data, off + 14).ok_or(D3DXERR_INVALIDDATA)?;
    let comp = rd_u32_le(data, off + 16).ok_or(D3DXERR_INVALIDDATA)?;
    if w <= 0 || h_signed == 0 || (comp != 0 && comp != 3) {
        return Err(D3DXERR_INVALIDDATA);
    }
    let width = w as u32;
    let height = h_signed.unsigned_abs();
    let top_down = h_signed < 0;
    let pixel_off = if is_bmp {
        rd_u32_le(data, 10).ok_or(D3DXERR_INVALIDDATA)? as usize
    } else {
        let pal_entries = if bpp <= 8 {
            let clr_used = rd_u32_le(data, off + 32).unwrap_or(0);
            if clr_used > 0 { clr_used as usize } else { 1usize << bpp }
        } else {
            0
        };
        off + dib_size + pal_entries * 4
    };
    let row_bytes = ((width as usize * bpp as usize).div_ceil(32)) * 4;
    let total = (width as usize)
        .checked_mul(height as usize)
        .and_then(|v| v.checked_mul(4))
        .ok_or(E_OUTOFMEMORY)?;
    if total > MAX_DECODE_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    let mut out = vec![0u8; total];
    let pal_off = off + dib_size;
    for y in 0..height as usize {
        let src_row = if top_down {
            y
        } else {
            (height as usize - 1) - y
        };
        let row_start = pixel_off + src_row * row_bytes;
        if row_start + row_bytes > data.len() {
            return Err(D3DXERR_INVALIDDATA);
        }
        let row = &data[row_start..row_start + row_bytes];
        for x in 0..width as usize {
            let dst = (y * width as usize + x) * 4;
            match bpp {
                32 => {
                    let s = x * 4;
                    out[dst] = row[s + 2];
                    out[dst + 1] = row[s + 1];
                    out[dst + 2] = row[s];
                    out[dst + 3] = if row[s + 3] == 0 { 0xFF } else { row[s + 3] };
                }
                24 => {
                    let s = x * 3;
                    out[dst] = row[s + 2];
                    out[dst + 1] = row[s + 1];
                    out[dst + 2] = row[s];
                    out[dst + 3] = 0xFF;
                }
                16 => {
                    let v = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
                    let r = ((v >> 10) & 0x1F) as u8;
                    let g = ((v >> 5) & 0x1F) as u8;
                    let b = (v & 0x1F) as u8;
                    out[dst] = (r << 3) | (r >> 2);
                    out[dst + 1] = (g << 3) | (g >> 2);
                    out[dst + 2] = (b << 3) | (b >> 2);
                    out[dst + 3] = 0xFF;
                }
                8 => {
                    let idx = row[x] as usize;
                    let p = pal_off + idx * 4;
                    if p + 3 < data.len() {
                        out[dst] = data[p + 2];
                        out[dst + 1] = data[p + 1];
                        out[dst + 2] = data[p];
                        out[dst + 3] = 0xFF;
                    }
                }
                _ => return Err(D3DXERR_INVALIDDATA),
            }
        }
    }
    Ok((width, height, out))
}

fn decode_tga_rgba8(data: &[u8]) -> Result<(u32, u32, Vec<u8>), HRESULT> {
    let info = parse_tga_header(data)?;
    let id_len = data[0] as usize;
    let cm_type = data[1];
    let img_type = data[2];
    let cm_len = rd_u16_le(data, 5).unwrap_or(0) as usize;
    let cm_bits = data[7] as usize;
    let bpp = data[16] as usize;
    let desc = data[17];
    let top_origin = (desc & 0x20) != 0;
    let bytes_per_px = bpp.div_ceil(8);
    let cm_bytes = if cm_type == 1 {
        cm_len * cm_bits.div_ceil(8)
    } else {
        0
    };
    let mut src = 18 + id_len + cm_bytes;
    if src > data.len() {
        return Err(D3DXERR_INVALIDDATA);
    }
    let npix = (info.width as usize)
        .checked_mul(info.height as usize)
        .ok_or(E_OUTOFMEMORY)?;
    let mut raw = Vec::with_capacity(npix * bytes_per_px);
    if img_type >= 9 {
        while raw.len() < npix * bytes_per_px {
            if src >= data.len() {
                return Err(D3DXERR_INVALIDDATA);
            }
            let hdr = data[src];
            src += 1;
            let count = (hdr & 0x7F) as usize + 1;
            if (hdr & 0x80) != 0 {
                if src + bytes_per_px > data.len() {
                    return Err(D3DXERR_INVALIDDATA);
                }
                let px = &data[src..src + bytes_per_px];
                src += bytes_per_px;
                for _ in 0..count {
                    raw.extend_from_slice(px);
                }
            } else {
                let nbytes = count * bytes_per_px;
                if src + nbytes > data.len() {
                    return Err(D3DXERR_INVALIDDATA);
                }
                raw.extend_from_slice(&data[src..src + nbytes]);
                src += nbytes;
            }
        }
    } else {
        let nbytes = npix * bytes_per_px;
        if src + nbytes > data.len() {
            return Err(D3DXERR_INVALIDDATA);
        }
        raw.extend_from_slice(&data[src..src + nbytes]);
    }
    let mut out = vec![0u8; npix * 4];
    for y in 0..info.height as usize {
        let dy = if top_origin {
            y
        } else {
            (info.height as usize - 1) - y
        };
        for x in 0..info.width as usize {
            let si = (y * info.width as usize + x) * bytes_per_px;
            let di = (dy * info.width as usize + x) * 4;
            match bpp {
                32 => {
                    out[di] = raw[si + 2];
                    out[di + 1] = raw[si + 1];
                    out[di + 2] = raw[si];
                    out[di + 3] = raw[si + 3];
                }
                24 => {
                    out[di] = raw[si + 2];
                    out[di + 1] = raw[si + 1];
                    out[di + 2] = raw[si];
                    out[di + 3] = 0xFF;
                }
                15 | 16 => {
                    let v = u16::from_le_bytes([raw[si], raw[si + 1]]);
                    let r = ((v >> 10) & 0x1F) as u8;
                    let g = ((v >> 5) & 0x1F) as u8;
                    let b = (v & 0x1F) as u8;
                    out[di] = (r << 3) | (r >> 2);
                    out[di + 1] = (g << 3) | (g >> 2);
                    out[di + 2] = (b << 3) | (b >> 2);
                    out[di + 3] = if bpp == 16 && (v & 0x8000) == 0 { 0 } else { 0xFF };
                }
                8 => {
                    let l = raw[si];
                    out[di] = l;
                    out[di + 1] = l;
                    out[di + 2] = l;
                    out[di + 3] = 0xFF;
                }
                _ => return Err(D3DXERR_INVALIDDATA),
            }
        }
    }
    Ok((info.width, info.height, out))
}

fn decode_dds_subresources(data: &[u8], info: &ParsedImageInfo) -> Result<DecodedTexture, HRESULT> {
    let max_mips = max_mip_levels(info.width, info.height, info.depth);
    if info.mip_levels == 0 || info.mip_levels > max_mips || info.mip_levels > 31 {
        return Err(D3DXERR_INVALIDDATA);
    }
    if info.array_size == 0 || info.array_size > MAX_DDS_ARRAY_SIZE {
        return Err(D3DXERR_INVALIDDATA);
    }
    let total_subs = (info.array_size as usize)
        .checked_mul(info.mip_levels as usize)
        .filter(|&n| n <= MAX_DDS_SUBRESOURCES)
        .ok_or(D3DXERR_INVALIDDATA)?;

    let mut off = info.dds_data_offset;
    let mut subs = Vec::with_capacity(total_subs);
    let legacy_needs_rgba = info.dds_is_bgra_legacy && info.dxgi_format == DXGI_FORMAT_R8G8B8A8_UNORM;

    for _slice in 0..info.array_size {
        for mip in 0..info.mip_levels {
            let mw = info.width.checked_shr(mip).unwrap_or(0).max(1);
            let mh = info.height.checked_shr(mip).unwrap_or(0).max(1);
            let md = info.depth.checked_shr(mip).unwrap_or(0).max(1);
            if legacy_needs_rgba {
                let src_bpp = info.dds_bitcount.max(8) as usize / 8;
                let src_row = (mw as usize).checked_mul(src_bpp).ok_or(E_OUTOFMEMORY)?;
                let src_slice = src_row.checked_mul(mh as usize).ok_or(E_OUTOFMEMORY)?;
                let src_total = src_slice.checked_mul(md as usize).ok_or(E_OUTOFMEMORY)?;
                let end = off.checked_add(src_total).ok_or(D3DXERR_INVALIDDATA)?;
                if end > data.len() {
                    return Err(D3DXERR_INVALIDDATA);
                }
                let src = &data[off..end];
                off = end;
                let npix = (mw as usize)
                    .checked_mul(mh as usize)
                    .and_then(|v| v.checked_mul(md as usize))
                    .ok_or(E_OUTOFMEMORY)?;
                let rgba_len = npix.checked_mul(4).ok_or(E_OUTOFMEMORY)?;
                if rgba_len > MAX_DECODE_BYTES {
                    return Err(E_OUTOFMEMORY);
                }
                let mut rgba = vec![0u8; rgba_len];
                for p in 0..npix {
                    let si = p * src_bpp;
                    let di = p * 4;
                    match src_bpp {
                        4 => {
                            rgba[di] = src[si + 2];
                            rgba[di + 1] = src[si + 1];
                            rgba[di + 2] = src[si];
                            rgba[di + 3] = if info.dds_amask != 0 { src[si + 3] } else { 0xFF };
                        }
                        3 => {
                            rgba[di] = src[si + 2];
                            rgba[di + 1] = src[si + 1];
                            rgba[di + 2] = src[si];
                            rgba[di + 3] = 0xFF;
                        }
                        2 => {
                            let v = u16::from_le_bytes([src[si], src[si + 1]]);
                            if info.d3d9_format == D3DFMT_R5G6B5 {
                                let r = ((v >> 11) & 0x1F) as u8;
                                let g = ((v >> 5) & 0x3F) as u8;
                                let b = (v & 0x1F) as u8;
                                rgba[di] = (r << 3) | (r >> 2);
                                rgba[di + 1] = (g << 2) | (g >> 4);
                                rgba[di + 2] = (b << 3) | (b >> 2);
                                rgba[di + 3] = 0xFF;
                            } else if info.d3d9_format == D3DFMT_A8L8 {
                                let l = src[si];
                                rgba[di] = l;
                                rgba[di + 1] = l;
                                rgba[di + 2] = l;
                                rgba[di + 3] = src[si + 1];
                            } else {
                                let r = ((v >> 10) & 0x1F) as u8;
                                let g = ((v >> 5) & 0x1F) as u8;
                                let b = (v & 0x1F) as u8;
                                rgba[di] = (r << 3) | (r >> 2);
                                rgba[di + 1] = (g << 3) | (g >> 2);
                                rgba[di + 2] = (b << 3) | (b >> 2);
                                rgba[di + 3] = if info.dds_amask != 0 && (v & 0x8000) == 0 {
                                    0
                                } else {
                                    0xFF
                                };
                            }
                        }
                        1 => {
                            let l = src[si];
                            rgba[di] = l;
                            rgba[di + 1] = l;
                            rgba[di + 2] = l;
                            rgba[di + 3] = 0xFF;
                        }
                        _ => return Err(D3DXERR_INVALIDDATA),
                    }
                }
                let row_pitch = mw * 4;
                let slice_pitch = row_pitch * mh;
                subs.push(DecodedSubresource {
                    data: rgba,
                    row_pitch,
                    slice_pitch,
                });
            } else {
                let (row_pitch, slice_pitch) =
                    dxgi_surface_pitch(info.dxgi_format, mw, mh).ok_or(D3DXERR_INVALIDDATA)?;
                let total = (slice_pitch as usize)
                    .checked_mul(md as usize)
                    .ok_or(E_OUTOFMEMORY)?;
                let end = off.checked_add(total).ok_or(D3DXERR_INVALIDDATA)?;
                if end > data.len() {
                    return Err(D3DXERR_INVALIDDATA);
                }
                subs.push(DecodedSubresource {
                    data: data[off..end].to_vec(),
                    row_pitch,
                    slice_pitch,
                });
                off = end;
            }
        }
    }

    Ok(DecodedTexture {
        info: info.clone(),
        dxgi_format: info.dxgi_format,
        width: info.width,
        height: info.height,
        depth: info.depth,
        array_size: info.array_size,
        mip_levels: info.mip_levels,
        misc_flags: info.misc_flags,
        dimension: info.d3d11_dimension,
        subresources: subs,
    })
}

pub fn resize_rgba8(
    src: &[u8],
    sw: u32,
    sh: u32,
    dw: u32,
    dh: u32,
    point: bool,
) -> Vec<u8> {
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let mut dst = vec![0u8; (dw as usize) * (dh as usize) * 4];
    for y in 0..dh as usize {
        for x in 0..dw as usize {
            let di = (y * dw as usize + x) * 4;
            if point || sw == 1 || sh == 1 {
                let sx = ((x as u64 * sw as u64) / dw as u64).min(sw as u64 - 1) as usize;
                let sy = ((y as u64 * sh as u64) / dh as u64).min(sh as u64 - 1) as usize;
                let si = (sy * sw as usize + sx) * 4;
                dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
            } else {
                let u = ((x as f32 + 0.5) * (sw as f32 / dw as f32) - 0.5)
                    .clamp(0.0, (sw - 1) as f32);
                let v = ((y as f32 + 0.5) * (sh as f32 / dh as f32) - 0.5)
                    .clamp(0.0, (sh - 1) as f32);
                let x0 = u.floor() as usize;
                let y0 = v.floor() as usize;
                let x1 = (x0 + 1).min(sw as usize - 1);
                let y1 = (y0 + 1).min(sh as usize - 1);
                let fx = u - x0 as f32;
                let fy = v - y0 as f32;
                let i00 = (y0 * sw as usize + x0) * 4;
                let i10 = (y0 * sw as usize + x1) * 4;
                let i01 = (y1 * sw as usize + x0) * 4;
                let i11 = (y1 * sw as usize + x1) * 4;
                for c in 0..4 {
                    let top = src[i00 + c] as f32 * (1.0 - fx) + src[i10 + c] as f32 * fx;
                    let bot = src[i01 + c] as f32 * (1.0 - fx) + src[i11 + c] as f32 * fx;
                    dst[di + c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    dst
}

pub fn convert_rgba8_to_dxgi(
    rgba: &[u8],
    w: u32,
    h: u32,
    dxgi_fmt: u32,
) -> Result<DecodedSubresource, HRESULT> {
    let npix = (w as usize) * (h as usize);
    match dxgi_fmt {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => Ok(DecodedSubresource {
            data: rgba.to_vec(),
            row_pitch: w * 4,
            slice_pitch: w * h * 4,
        }),
        DXGI_FORMAT_B8G8R8A8_UNORM
        | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
        | DXGI_FORMAT_B8G8R8X8_UNORM => {
            let mut out = vec![0u8; npix * 4];
            let force_opaque = dxgi_fmt == DXGI_FORMAT_B8G8R8X8_UNORM;
            for i in 0..npix {
                out[i * 4] = rgba[i * 4 + 2];
                out[i * 4 + 1] = rgba[i * 4 + 1];
                out[i * 4 + 2] = rgba[i * 4];
                out[i * 4 + 3] = if force_opaque { 0xFF } else { rgba[i * 4 + 3] };
            }
            Ok(DecodedSubresource {
                data: out,
                row_pitch: w * 4,
                slice_pitch: w * h * 4,
            })
        }
        DXGI_FORMAT_R8_UNORM => {
            let mut out = Vec::with_capacity(npix);
            for px in rgba.chunks_exact(4) {
                out.push(px[0]);
            }
            Ok(DecodedSubresource {
                data: out,
                row_pitch: w,
                slice_pitch: w * h,
            })
        }
        DXGI_FORMAT_A8_UNORM => {
            let mut out = Vec::with_capacity(npix);
            for px in rgba.chunks_exact(4) {
                out.push(px[3]);
            }
            Ok(DecodedSubresource {
                data: out,
                row_pitch: w,
                slice_pitch: w * h,
            })
        }
        DXGI_FORMAT_R8G8_UNORM => {
            let mut out = Vec::with_capacity(npix * 2);
            for px in rgba.chunks_exact(4) {
                out.push(px[0]);
                out.push(px[1]);
            }
            Ok(DecodedSubresource {
                data: out,
                row_pitch: w * 2,
                slice_pitch: w * h * 2,
            })
        }
        DXGI_FORMAT_R16G16B16A16_FLOAT => {
            let mut out = Vec::with_capacity(npix * 8);
            for px in rgba.chunks_exact(4) {
                for &c in px {
                    let h16 = super::math::float_32_to_16(c as f32 / 255.0);
                    out.extend_from_slice(&h16.to_le_bytes());
                }
            }
            Ok(DecodedSubresource {
                data: out,
                row_pitch: w * 8,
                slice_pitch: w * h * 8,
            })
        }
        DXGI_FORMAT_R32G32B32A32_FLOAT => {
            let mut out = Vec::with_capacity(npix * 16);
            for px in rgba.chunks_exact(4) {
                for &c in px {
                    out.extend_from_slice(&(c as f32 / 255.0).to_le_bytes());
                }
            }
            Ok(DecodedSubresource {
                data: out,
                row_pitch: w * 16,
                slice_pitch: w * h * 16,
            })
        }
        _ => Err(E_INVALIDARG),
    }
}

pub fn decode_image_to_texture(
    data: &[u8],
    req_width: u32,
    req_height: u32,
    req_mip_levels: u32,
    req_format: u32,
    point_filter: bool,
) -> Result<DecodedTexture, HRESULT> {
    let info = parse_image_info(data)?;

    if info.container == ImageContainer::Dds {
        let tex = decode_dds_subresources(data, &info)?;
        let want_fmt = if req_format == 0 || req_format == D3DX_DEFAULT || req_format == DXGI_FORMAT_FROM_FILE {
            tex.dxgi_format
        } else {
            req_format
        };
        let want_w = if req_width == 0 || req_width == D3DX_DEFAULT {
            tex.width
        } else {
            req_width
        };
        let want_h = if req_height == 0 || req_height == D3DX_DEFAULT {
            tex.height
        } else {
            req_height
        };
        let want_mips = if req_mip_levels == 0 {
            if is_bc_dxgi_format(tex.dxgi_format) {
                tex.mip_levels
            } else {
                max_mip_levels(want_w, want_h, tex.depth)
            }
        } else if req_mip_levels == D3DX_DEFAULT {
            tex.mip_levels
        } else {
            req_mip_levels.min(max_mip_levels(want_w, want_h, tex.depth))
        };

        if want_fmt == tex.dxgi_format
            && want_w == tex.width
            && want_h == tex.height
            && want_mips <= tex.mip_levels
        {
            let mut subs = Vec::with_capacity((tex.array_size * want_mips) as usize);
            for s in 0..tex.array_size as usize {
                for m in 0..want_mips as usize {
                    subs.push(tex.subresources[s * tex.mip_levels as usize + m].clone());
                }
            }
            return Ok(DecodedTexture {
                mip_levels: want_mips,
                subresources: subs,
                ..tex
            });
        }
        if tex.dxgi_format == DXGI_FORMAT_R8G8B8A8_UNORM && tex.array_size == 1 && tex.depth == 1 {
            return build_2d_texture_from_rgba8(
                info,
                &tex.subresources[0].data,
                tex.width,
                tex.height,
                want_w,
                want_h,
                want_mips,
                want_fmt,
                point_filter,
            );
        }
        return Ok(tex);
    }

    let (w, h, rgba) = match info.container {
        ImageContainer::Bmp => decode_bmp_rgba8(data, true)?,
        ImageContainer::Dib => decode_bmp_rgba8(data, false)?,
        ImageContainer::Tga => decode_tga_rgba8(data)?,
        ImageContainer::Png | ImageContainer::Jpg | ImageContainer::Gif | ImageContainer::Tiff => {
            platform_imageio::decode_rgba8(data)?
        }
        _ => return Err(E_FAIL),
    };

    let want_w = if req_width == 0 || req_width == D3DX_DEFAULT {
        w
    } else {
        req_width
    };
    let want_h = if req_height == 0 || req_height == D3DX_DEFAULT {
        h
    } else {
        req_height
    };
    let want_mips = if req_mip_levels == 0 || req_mip_levels == D3DX_DEFAULT {
        1
    } else {
        req_mip_levels.min(max_mip_levels(want_w, want_h, 1))
    };
    let want_fmt = if req_format == 0 || req_format == D3DX_DEFAULT || req_format == DXGI_FORMAT_FROM_FILE {
        DXGI_FORMAT_R8G8B8A8_UNORM
    } else {
        req_format
    };

    build_2d_texture_from_rgba8(
        info,
        &rgba,
        w,
        h,
        want_w,
        want_h,
        want_mips,
        want_fmt,
        point_filter,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_2d_texture_from_rgba8(
    info: ParsedImageInfo,
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    mip_levels: u32,
    dst_fmt: u32,
    point_filter: bool,
) -> Result<DecodedTexture, HRESULT> {
    let mut cur_w = dst_w.max(1);
    let mut cur_h = dst_h.max(1);
    let mut cur_rgba = resize_rgba8(rgba, src_w, src_h, cur_w, cur_h, point_filter);
    let levels = mip_levels.max(1).min(max_mip_levels(cur_w, cur_h, 1));
    let mut subs = Vec::with_capacity(levels as usize);
    for m in 0..levels {
        subs.push(convert_rgba8_to_dxgi(&cur_rgba, cur_w, cur_h, dst_fmt)?);
        if m + 1 < levels {
            let next_w = (cur_w / 2).max(1);
            let next_h = (cur_h / 2).max(1);
            cur_rgba = resize_rgba8(&cur_rgba, cur_w, cur_h, next_w, next_h, false);
            cur_w = next_w;
            cur_h = next_h;
        }
    }
    Ok(DecodedTexture {
        info,
        dxgi_format: dst_fmt,
        width: dst_w,
        height: dst_h,
        depth: 1,
        array_size: 1,
        mip_levels: levels,
        misc_flags: 0,
        dimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
        subresources: subs,
    })
}

#[cfg(test)]
mod d3d9_metadata_tests {
    use super::*;

    #[test]
    fn tga_header_checks_color_map_bounds_and_distinguishes_15_bit_rgb() {
        let mut tga = [0u8; 24];
        tga[2] = 2;
        tga[12] = 2;
        tga[14] = 3;
        tga[16] = 15;
        assert_eq!(parse_image_info(&tga).unwrap().d3d9_format, D3DFMT_X1R5G5B5);
        tga[16] = 16;
        assert_eq!(parse_image_info(&tga).unwrap().d3d9_format, D3DFMT_A1R5G5B5);
        tga[2] = 3;
        assert!(parse_image_info(&tga).is_err());
        tga[2] = 9;
        tga[16] = 8;
        assert!(parse_image_info(&tga).is_err());
        tga[1] = 1;
        tga[5] = 2;
        tga[7] = 24;
        assert_eq!(parse_image_info(&tga).unwrap().d3d9_format, D3DFMT_P8);
        assert!(parse_image_info(&tga[..23]).is_err());
        tga[3] = 255;
        assert!(parse_image_info(&tga).is_err());
    }

    #[test]
    fn hdr_dimensions_follow_axis_names_in_both_scan_orders() {
        let read = |dims: &str| {
            let file = format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n{dims}\n");
            parse_image_info(file.as_bytes())
        };
        for dims in ["-Y 9 +X 8", "-X 8 +Y 9"] {
            let image = read(dims).unwrap();
            assert_eq!((image.width, image.height), (8, 9));
            assert_eq!(image.to_d3dx9().unwrap().ImageFileFormat, D3DXIFF_HDR);
            assert_eq!(image.dxgi_format, DXGI_FORMAT_R32G32B32A32_FLOAT);
        }
        for dims in [
            "+X 1 -X 1",
            "+Y 2 +Y 2",
            "+X 1 Z 2",
            "X 1 Y 3",
            "-Y 0 +X 2",
            "-Y 2 +X 32769",
            "-X 2 -Y",
            "-Y 2 -X 2 +Z 1",
        ] {
            assert!(matches!(read(dims), Err(D3DXERR_INVALIDDATA)), "{dims}");
        }
    }

    #[test]
    fn pfm_dimensions_do_not_require_utf8_float_samples() {
        let image = parse_image_info(b"Pf\n1 1\n-1.0\n\x00\x00\x80\x3f").unwrap();
        assert_eq!((image.width, image.height), (1, 1));
        assert_eq!(image.to_d3dx9().unwrap().Format, D3DFMT_A32B32G32R32F);
        assert_eq!(image.dxgi_format, DXGI_FORMAT_R32G32B32A32_FLOAT);
        assert!(parse_image_info(b"PF\n1 \xff\n1.0\n").is_err());
    }

    #[test]
    fn masked_dib_and_png16_keep_d3d9_channel_widths_and_shared_dxgi_defaults() {
        let mut dib = [0u8; 56];
        for (off, value) in [
            (0, 40u32),
            (4, 2),
            (8, 2),
            (12, 0x00100001),
            (16, 3),
            (40, 0xf800),
            (44, 0x07e0),
            (48, 0x001f),
        ] {
            dib[off..off + 4].copy_from_slice(&value.to_le_bytes());
        }
        let image = parse_image_info(&dib[..52]).unwrap();
        assert_eq!(image.to_d3dx9().unwrap().Format, D3DFMT_R5G6B5);
        assert_eq!(image.dxgi_format, DXGI_FORMAT_R8G8B8A8_UNORM);
        assert_eq!(bitmap_mask_format(&dib[..51], 16), None);

        dib[0] = 56;
        dib[40..44].copy_from_slice(&0x7c00u32.to_le_bytes());
        dib[44..48].copy_from_slice(&0x03e0u32.to_le_bytes());
        dib[52..56].copy_from_slice(&0x8000u32.to_le_bytes());
        assert_eq!(parse_image_info(&dib).unwrap().d3d9_format, D3DFMT_A1R5G5B5);
        assert_eq!(bitmap_mask_format(&dib[..55], 16), None);
        dib[16] = 0;
        assert_eq!(parse_image_info(&dib).unwrap().d3d9_format, D3DFMT_X1R5G5B5);

        let mut png = [0u8; 29];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[11] = 13;
        png[12..16].copy_from_slice(b"IHDR");
        png[19] = 1;
        png[23] = 1;
        png[24] = 16;
        for color in [2, 4] {
            png[25] = color;
            let image = parse_image_info(&png).unwrap();
            assert_eq!(image.d3d9_format, D3DFMT_A16B16G16R16);
            assert_eq!(image.dxgi_format, DXGI_FORMAT_R8G8B8A8_UNORM);
        }
    }
}
