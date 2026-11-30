// Ported from Wine 11.23 dlls/windowscodecs/ (LGPL-2.1-or-later)
//! Pixel format conversion engine (all standard WIC formats) and image scalers
//! (NearestNeighbor, Linear/Bilinear, Cubic, Fant).

#![allow(dead_code)]

use super::abi::*;
use crate::com::Guid;
use crate::types::{E_INVALIDARG, HRESULT};

// ============================================================================
// IEEE 754 Binary16 (f16) Conversion
// ============================================================================

#[inline]
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h >> 15) & 1) as u32;
    let exp = ((h >> 10) & 0x1F) as u32;
    let mant = (h & 0x03FF) as u32;
    let bits = if exp == 0 {
        if mant == 0 {
            sign << 31
        } else {
            let mut m = mant;
            let mut e: i32 = -14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            let fexp = ((e + 127) as u32) << 23;
            (sign << 31) | fexp | (m << 13)
        }
    } else if exp == 0x1F {
        (sign << 31) | (0xFF << 23) | (mant << 13)
    } else {
        let fexp = (exp + (127 - 15)) << 23;
        (sign << 31) | fexp | (mant << 13)
    };
    f32::from_bits(bits)
}

#[inline]
pub fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;
    if exp == 0xFF {
        if mant != 0 {
            return sign | 0x7E00 | ((mant >> 13) as u16).max(1);
        }
        return sign | 0x7C00;
    }
    let half_exp = exp - 127 + 15;
    if half_exp >= 31 {
        return sign | 0x7C00;
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - half_exp + 13);
        return sign | (m as u16);
    }
    sign | ((half_exp as u16) << 10) | ((mant >> 13) as u16)
}

// ============================================================================
// Format Support Classification
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KnownFormat {
    Indexed1,
    Indexed2,
    Indexed4,
    Indexed8,
    BlackWhite,
    Gray2,
    Gray4,
    Gray8,
    Alpha8,
    Gray16,
    Gray16Half,
    Gray32Float,
    Bgr555,
    Bgr565,
    Bgra5551,
    Bgr24,
    Rgb24,
    Bgr32,
    Rgb32,
    Bgra32,
    Rgba32,
    Pbgra32,
    Prgba32,
    Bgr101010,
    Rgba1010102,
    R10G10B10A2,
    Cmyk32,
    Rgb48,
    Bgr48,
    Rgb48Half,
    Rgb64,
    Rgba64,
    Bgra64,
    Prgba64,
    Pbgra64,
    Rgba64Half,
    Cmyk64,
    Rgb96Float,
    Rgba128Float,
    Prgba128Float,
    Rgb128Float,
}

impl KnownFormat {
    pub fn from_guid(g: &Guid) -> Option<Self> {
        Some(if *g == GUID_WICPixelFormat1bppIndexed {
            Self::Indexed1
        } else if *g == GUID_WICPixelFormat2bppIndexed {
            Self::Indexed2
        } else if *g == GUID_WICPixelFormat4bppIndexed {
            Self::Indexed4
        } else if *g == GUID_WICPixelFormat8bppIndexed {
            Self::Indexed8
        } else if *g == GUID_WICPixelFormatBlackWhite {
            Self::BlackWhite
        } else if *g == GUID_WICPixelFormat2bppGray {
            Self::Gray2
        } else if *g == GUID_WICPixelFormat4bppGray {
            Self::Gray4
        } else if *g == GUID_WICPixelFormat8bppGray {
            Self::Gray8
        } else if *g == GUID_WICPixelFormat8bppAlpha {
            Self::Alpha8
        } else if *g == GUID_WICPixelFormat16bppGray {
            Self::Gray16
        } else if *g == GUID_WICPixelFormat16bppGrayHalf {
            Self::Gray16Half
        } else if *g == GUID_WICPixelFormat32bppGrayFloat {
            Self::Gray32Float
        } else if *g == GUID_WICPixelFormat16bppBGR555 {
            Self::Bgr555
        } else if *g == GUID_WICPixelFormat16bppBGR565 {
            Self::Bgr565
        } else if *g == GUID_WICPixelFormat16bppBGRA5551 {
            Self::Bgra5551
        } else if *g == GUID_WICPixelFormat24bppBGR {
            Self::Bgr24
        } else if *g == GUID_WICPixelFormat24bppRGB {
            Self::Rgb24
        } else if *g == GUID_WICPixelFormat32bppBGR {
            Self::Bgr32
        } else if *g == GUID_WICPixelFormat32bppRGB {
            Self::Rgb32
        } else if *g == GUID_WICPixelFormat32bppBGRA {
            Self::Bgra32
        } else if *g == GUID_WICPixelFormat32bppRGBA {
            Self::Rgba32
        } else if *g == GUID_WICPixelFormat32bppPBGRA {
            Self::Pbgra32
        } else if *g == GUID_WICPixelFormat32bppPRGBA {
            Self::Prgba32
        } else if *g == GUID_WICPixelFormat32bppBGR101010 {
            Self::Bgr101010
        } else if *g == GUID_WICPixelFormat32bppRGBA1010102 {
            Self::Rgba1010102
        } else if *g == GUID_WICPixelFormat32bppR10G10B10A2 {
            Self::R10G10B10A2
        } else if *g == GUID_WICPixelFormat32bppCMYK {
            Self::Cmyk32
        } else if *g == GUID_WICPixelFormat48bppRGB {
            Self::Rgb48
        } else if *g == GUID_WICPixelFormat48bppBGR {
            Self::Bgr48
        } else if *g == GUID_WICPixelFormat48bppRGBHalf {
            Self::Rgb48Half
        } else if *g == GUID_WICPixelFormat64bppRGB {
            Self::Rgb64
        } else if *g == GUID_WICPixelFormat64bppRGBA {
            Self::Rgba64
        } else if *g == GUID_WICPixelFormat64bppBGRA {
            Self::Bgra64
        } else if *g == GUID_WICPixelFormat64bppPRGBA {
            Self::Prgba64
        } else if *g == GUID_WICPixelFormat64bppPBGRA {
            Self::Pbgra64
        } else if *g == GUID_WICPixelFormat64bppRGBAHalf {
            Self::Rgba64Half
        } else if *g == GUID_WICPixelFormat64bppCMYK {
            Self::Cmyk64
        } else if *g == GUID_WICPixelFormat96bppRGBFloat {
            Self::Rgb96Float
        } else if *g == GUID_WICPixelFormat128bppRGBAFloat {
            Self::Rgba128Float
        } else if *g == GUID_WICPixelFormat128bppPRGBAFloat {
            Self::Prgba128Float
        } else if *g == GUID_WICPixelFormat128bppRGBFloat {
            Self::Rgb128Float
        } else {
            return None;
        })
    }

    pub fn is_indexed(self) -> bool {
        matches!(self, Self::Indexed1 | Self::Indexed2 | Self::Indexed4 | Self::Indexed8)
    }

    pub fn bpp(self) -> u32 {
        match self {
            Self::Indexed1 | Self::BlackWhite => 1,
            Self::Indexed2 | Self::Gray2 => 2,
            Self::Indexed4 | Self::Gray4 => 4,
            Self::Indexed8 | Self::Gray8 | Self::Alpha8 => 8,
            Self::Gray16 | Self::Gray16Half | Self::Bgr555 | Self::Bgr565 | Self::Bgra5551 => 16,
            Self::Bgr24 | Self::Rgb24 => 24,
            Self::Gray32Float
            | Self::Bgr32
            | Self::Rgb32
            | Self::Bgra32
            | Self::Rgba32
            | Self::Pbgra32
            | Self::Prgba32
            | Self::Bgr101010
            | Self::Rgba1010102
            | Self::R10G10B10A2
            | Self::Cmyk32 => 32,
            Self::Rgb48 | Self::Bgr48 | Self::Rgb48Half => 48,
            Self::Rgb64
            | Self::Rgba64
            | Self::Bgra64
            | Self::Prgba64
            | Self::Pbgra64
            | Self::Rgba64Half
            | Self::Cmyk64 => 64,
            Self::Rgb96Float => 96,
            Self::Rgba128Float | Self::Prgba128Float | Self::Rgb128Float => 128,
        }
    }
}

pub fn can_convert(src: &Guid, dst: &Guid) -> bool {
    KnownFormat::from_guid(src).is_some() && KnownFormat::from_guid(dst).is_some()
}

// ============================================================================
// Row Unpack -> Straight RGBA f32 [r, g, b, a] & Pack <- Straight RGBA f32
// ============================================================================

#[inline]
fn u8_to_f(v: u8) -> f32 {
    v as f32 / 255.0
}

#[inline]
fn f_to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

#[inline]
fn f_to_u16(v: f32) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16
}

#[inline]
fn palette_entry_to_rgba(palette: &[u32], idx: usize) -> [f32; 4] {
    let c = palette.get(idx).copied().unwrap_or(0xFF00_0000);
    let a = ((c >> 24) & 0xFF) as u8;
    let r = ((c >> 16) & 0xFF) as u8;
    let g = ((c >> 8) & 0xFF) as u8;
    let b = (c & 0xFF) as u8;
    [u8_to_f(r), u8_to_f(g), u8_to_f(b), u8_to_f(a)]
}

#[inline]
fn unpremul(r: f32, g: f32, b: f32, a: f32) -> [f32; 4] {
    if a <= 0.0 {
        [0.0, 0.0, 0.0, 0.0]
    } else {
        let inv = 1.0 / a;
        [(r * inv).min(1.0), (g * inv).min(1.0), (b * inv).min(1.0), a]
    }
}

pub fn unpack_row_to_rgba_f32(
    fmt: KnownFormat,
    src: &[u8],
    palette: &[u32],
    width: usize,
    out: &mut [[f32; 4]],
) {
    match fmt {
        KnownFormat::Indexed1 => {
            for x in 0..width {
                let idx = ((src[x / 8] >> (7 - (x % 8))) & 1) as usize;
                out[x] = palette_entry_to_rgba(palette, idx);
            }
        }
        KnownFormat::Indexed2 => {
            for x in 0..width {
                let idx = ((src[x / 4] >> (6 - (x % 4) * 2)) & 3) as usize;
                out[x] = palette_entry_to_rgba(palette, idx);
            }
        }
        KnownFormat::Indexed4 => {
            for x in 0..width {
                let idx = ((src[x / 2] >> (4 - (x % 2) * 4)) & 0xF) as usize;
                out[x] = palette_entry_to_rgba(palette, idx);
            }
        }
        KnownFormat::Indexed8 => {
            for x in 0..width {
                out[x] = palette_entry_to_rgba(palette, src[x] as usize);
            }
        }
        KnownFormat::BlackWhite => {
            for x in 0..width {
                let v = if ((src[x / 8] >> (7 - (x % 8))) & 1) != 0 { 1.0 } else { 0.0 };
                out[x] = [v, v, v, 1.0];
            }
        }
        KnownFormat::Gray2 => {
            for x in 0..width {
                let v = ((src[x / 4] >> (6 - (x % 4) * 2)) & 3) as f32 / 3.0;
                out[x] = [v, v, v, 1.0];
            }
        }
        KnownFormat::Gray4 => {
            for x in 0..width {
                let v = ((src[x / 2] >> (4 - (x % 2) * 4)) & 0xF) as f32 / 15.0;
                out[x] = [v, v, v, 1.0];
            }
        }
        KnownFormat::Gray8 => {
            for x in 0..width {
                let v = u8_to_f(src[x]);
                out[x] = [v, v, v, 1.0];
            }
        }
        KnownFormat::Alpha8 => {
            for x in 0..width {
                out[x] = [0.0, 0.0, 0.0, u8_to_f(src[x])];
            }
        }
        KnownFormat::Gray16 => {
            for x in 0..width {
                let v = u16::from_le_bytes([src[x * 2], src[x * 2 + 1]]) as f32 / 65535.0;
                out[x] = [v, v, v, 1.0];
            }
        }
        KnownFormat::Gray16Half => {
            for x in 0..width {
                let v = f16_to_f32(u16::from_le_bytes([src[x * 2], src[x * 2 + 1]]));
                out[x] = [v, v, v, 1.0];
            }
        }
        KnownFormat::Gray32Float => {
            for x in 0..width {
                let v = f32::from_le_bytes([src[x * 4], src[x * 4 + 1], src[x * 4 + 2], src[x * 4 + 3]]);
                out[x] = [v, v, v, 1.0];
            }
        }
        KnownFormat::Bgr555 => {
            for x in 0..width {
                let p = u16::from_le_bytes([src[x * 2], src[x * 2 + 1]]);
                let r = ((p >> 10) & 0x1F) as f32 / 31.0;
                let g = ((p >> 5) & 0x1F) as f32 / 31.0;
                let b = (p & 0x1F) as f32 / 31.0;
                out[x] = [r, g, b, 1.0];
            }
        }
        KnownFormat::Bgr565 => {
            for x in 0..width {
                let p = u16::from_le_bytes([src[x * 2], src[x * 2 + 1]]);
                let r = ((p >> 11) & 0x1F) as f32 / 31.0;
                let g = ((p >> 5) & 0x3F) as f32 / 63.0;
                let b = (p & 0x1F) as f32 / 31.0;
                out[x] = [r, g, b, 1.0];
            }
        }
        KnownFormat::Bgra5551 => {
            for x in 0..width {
                let p = u16::from_le_bytes([src[x * 2], src[x * 2 + 1]]);
                let a = if (p & 0x8000) != 0 { 1.0 } else { 0.0 };
                let r = ((p >> 10) & 0x1F) as f32 / 31.0;
                let g = ((p >> 5) & 0x1F) as f32 / 31.0;
                let b = (p & 0x1F) as f32 / 31.0;
                out[x] = [r, g, b, a];
            }
        }
        KnownFormat::Bgr24 => {
            for x in 0..width {
                out[x] = [u8_to_f(src[x * 3 + 2]), u8_to_f(src[x * 3 + 1]), u8_to_f(src[x * 3]), 1.0];
            }
        }
        KnownFormat::Rgb24 => {
            for x in 0..width {
                out[x] = [u8_to_f(src[x * 3]), u8_to_f(src[x * 3 + 1]), u8_to_f(src[x * 3 + 2]), 1.0];
            }
        }
        KnownFormat::Bgr32 => {
            for x in 0..width {
                out[x] = [u8_to_f(src[x * 4 + 2]), u8_to_f(src[x * 4 + 1]), u8_to_f(src[x * 4]), 1.0];
            }
        }
        KnownFormat::Rgb32 => {
            for x in 0..width {
                out[x] = [u8_to_f(src[x * 4]), u8_to_f(src[x * 4 + 1]), u8_to_f(src[x * 4 + 2]), 1.0];
            }
        }
        KnownFormat::Bgra32 => {
            for x in 0..width {
                out[x] = [
                    u8_to_f(src[x * 4 + 2]),
                    u8_to_f(src[x * 4 + 1]),
                    u8_to_f(src[x * 4]),
                    u8_to_f(src[x * 4 + 3]),
                ];
            }
        }
        KnownFormat::Rgba32 => {
            for x in 0..width {
                out[x] = [
                    u8_to_f(src[x * 4]),
                    u8_to_f(src[x * 4 + 1]),
                    u8_to_f(src[x * 4 + 2]),
                    u8_to_f(src[x * 4 + 3]),
                ];
            }
        }
        KnownFormat::Pbgra32 => {
            for x in 0..width {
                let a = u8_to_f(src[x * 4 + 3]);
                out[x] = unpremul(
                    u8_to_f(src[x * 4 + 2]),
                    u8_to_f(src[x * 4 + 1]),
                    u8_to_f(src[x * 4]),
                    a,
                );
            }
        }
        KnownFormat::Prgba32 => {
            for x in 0..width {
                let a = u8_to_f(src[x * 4 + 3]);
                out[x] = unpremul(
                    u8_to_f(src[x * 4]),
                    u8_to_f(src[x * 4 + 1]),
                    u8_to_f(src[x * 4 + 2]),
                    a,
                );
            }
        }
        KnownFormat::Bgr101010 => {
            for x in 0..width {
                let p = u32::from_le_bytes([src[x * 4], src[x * 4 + 1], src[x * 4 + 2], src[x * 4 + 3]]);
                let b = (p & 0x3FF) as f32 / 1023.0;
                let g = ((p >> 10) & 0x3FF) as f32 / 1023.0;
                let r = ((p >> 20) & 0x3FF) as f32 / 1023.0;
                out[x] = [r, g, b, 1.0];
            }
        }
        KnownFormat::Rgba1010102 | KnownFormat::R10G10B10A2 => {
            for x in 0..width {
                let p = u32::from_le_bytes([src[x * 4], src[x * 4 + 1], src[x * 4 + 2], src[x * 4 + 3]]);
                let r = (p & 0x3FF) as f32 / 1023.0;
                let g = ((p >> 10) & 0x3FF) as f32 / 1023.0;
                let b = ((p >> 20) & 0x3FF) as f32 / 1023.0;
                let a = ((p >> 30) & 0x3) as f32 / 3.0;
                out[x] = [r, g, b, a];
            }
        }
        KnownFormat::Cmyk32 => {
            for x in 0..width {
                let c = u8_to_f(src[x * 4]);
                let m = u8_to_f(src[x * 4 + 1]);
                let y = u8_to_f(src[x * 4 + 2]);
                let k = u8_to_f(src[x * 4 + 3]);
                out[x] = [(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k), 1.0];
            }
        }
        KnownFormat::Rgb48 => {
            for x in 0..width {
                let o = x * 6;
                let r = u16::from_le_bytes([src[o], src[o + 1]]) as f32 / 65535.0;
                let g = u16::from_le_bytes([src[o + 2], src[o + 3]]) as f32 / 65535.0;
                let b = u16::from_le_bytes([src[o + 4], src[o + 5]]) as f32 / 65535.0;
                out[x] = [r, g, b, 1.0];
            }
        }
        KnownFormat::Bgr48 => {
            for x in 0..width {
                let o = x * 6;
                let b = u16::from_le_bytes([src[o], src[o + 1]]) as f32 / 65535.0;
                let g = u16::from_le_bytes([src[o + 2], src[o + 3]]) as f32 / 65535.0;
                let r = u16::from_le_bytes([src[o + 4], src[o + 5]]) as f32 / 65535.0;
                out[x] = [r, g, b, 1.0];
            }
        }
        KnownFormat::Rgb48Half => {
            for x in 0..width {
                let o = x * 6;
                let r = f16_to_f32(u16::from_le_bytes([src[o], src[o + 1]]));
                let g = f16_to_f32(u16::from_le_bytes([src[o + 2], src[o + 3]]));
                let b = f16_to_f32(u16::from_le_bytes([src[o + 4], src[o + 5]]));
                out[x] = [r, g, b, 1.0];
            }
        }
        KnownFormat::Rgb64 => {
            for x in 0..width {
                let o = x * 8;
                let r = u16::from_le_bytes([src[o], src[o + 1]]) as f32 / 65535.0;
                let g = u16::from_le_bytes([src[o + 2], src[o + 3]]) as f32 / 65535.0;
                let b = u16::from_le_bytes([src[o + 4], src[o + 5]]) as f32 / 65535.0;
                out[x] = [r, g, b, 1.0];
            }
        }
        KnownFormat::Rgba64 => {
            for x in 0..width {
                let o = x * 8;
                let r = u16::from_le_bytes([src[o], src[o + 1]]) as f32 / 65535.0;
                let g = u16::from_le_bytes([src[o + 2], src[o + 3]]) as f32 / 65535.0;
                let b = u16::from_le_bytes([src[o + 4], src[o + 5]]) as f32 / 65535.0;
                let a = u16::from_le_bytes([src[o + 6], src[o + 7]]) as f32 / 65535.0;
                out[x] = [r, g, b, a];
            }
        }
        KnownFormat::Bgra64 => {
            for x in 0..width {
                let o = x * 8;
                let b = u16::from_le_bytes([src[o], src[o + 1]]) as f32 / 65535.0;
                let g = u16::from_le_bytes([src[o + 2], src[o + 3]]) as f32 / 65535.0;
                let r = u16::from_le_bytes([src[o + 4], src[o + 5]]) as f32 / 65535.0;
                let a = u16::from_le_bytes([src[o + 6], src[o + 7]]) as f32 / 65535.0;
                out[x] = [r, g, b, a];
            }
        }
        KnownFormat::Prgba64 => {
            for x in 0..width {
                let o = x * 8;
                let r = u16::from_le_bytes([src[o], src[o + 1]]) as f32 / 65535.0;
                let g = u16::from_le_bytes([src[o + 2], src[o + 3]]) as f32 / 65535.0;
                let b = u16::from_le_bytes([src[o + 4], src[o + 5]]) as f32 / 65535.0;
                let a = u16::from_le_bytes([src[o + 6], src[o + 7]]) as f32 / 65535.0;
                out[x] = unpremul(r, g, b, a);
            }
        }
        KnownFormat::Pbgra64 => {
            for x in 0..width {
                let o = x * 8;
                let b = u16::from_le_bytes([src[o], src[o + 1]]) as f32 / 65535.0;
                let g = u16::from_le_bytes([src[o + 2], src[o + 3]]) as f32 / 65535.0;
                let r = u16::from_le_bytes([src[o + 4], src[o + 5]]) as f32 / 65535.0;
                let a = u16::from_le_bytes([src[o + 6], src[o + 7]]) as f32 / 65535.0;
                out[x] = unpremul(r, g, b, a);
            }
        }
        KnownFormat::Rgba64Half => {
            for x in 0..width {
                let o = x * 8;
                let r = f16_to_f32(u16::from_le_bytes([src[o], src[o + 1]]));
                let g = f16_to_f32(u16::from_le_bytes([src[o + 2], src[o + 3]]));
                let b = f16_to_f32(u16::from_le_bytes([src[o + 4], src[o + 5]]));
                let a = f16_to_f32(u16::from_le_bytes([src[o + 6], src[o + 7]]));
                out[x] = [r, g, b, a];
            }
        }
        KnownFormat::Cmyk64 => {
            for x in 0..width {
                let o = x * 8;
                let c = u16::from_le_bytes([src[o], src[o + 1]]) as f32 / 65535.0;
                let m = u16::from_le_bytes([src[o + 2], src[o + 3]]) as f32 / 65535.0;
                let y = u16::from_le_bytes([src[o + 4], src[o + 5]]) as f32 / 65535.0;
                let k = u16::from_le_bytes([src[o + 6], src[o + 7]]) as f32 / 65535.0;
                out[x] = [(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k), 1.0];
            }
        }
        KnownFormat::Rgb96Float => {
            for x in 0..width {
                let o = x * 12;
                let r = f32::from_le_bytes([src[o], src[o + 1], src[o + 2], src[o + 3]]);
                let g = f32::from_le_bytes([src[o + 4], src[o + 5], src[o + 6], src[o + 7]]);
                let b = f32::from_le_bytes([src[o + 8], src[o + 9], src[o + 10], src[o + 11]]);
                out[x] = [r, g, b, 1.0];
            }
        }
        KnownFormat::Rgba128Float => {
            for x in 0..width {
                let o = x * 16;
                let r = f32::from_le_bytes([src[o], src[o + 1], src[o + 2], src[o + 3]]);
                let g = f32::from_le_bytes([src[o + 4], src[o + 5], src[o + 6], src[o + 7]]);
                let b = f32::from_le_bytes([src[o + 8], src[o + 9], src[o + 10], src[o + 11]]);
                let a = f32::from_le_bytes([src[o + 12], src[o + 13], src[o + 14], src[o + 15]]);
                out[x] = [r, g, b, a];
            }
        }
        KnownFormat::Prgba128Float => {
            for x in 0..width {
                let o = x * 16;
                let r = f32::from_le_bytes([src[o], src[o + 1], src[o + 2], src[o + 3]]);
                let g = f32::from_le_bytes([src[o + 4], src[o + 5], src[o + 6], src[o + 7]]);
                let b = f32::from_le_bytes([src[o + 8], src[o + 9], src[o + 10], src[o + 11]]);
                let a = f32::from_le_bytes([src[o + 12], src[o + 13], src[o + 14], src[o + 15]]);
                out[x] = unpremul(r, g, b, a);
            }
        }
        KnownFormat::Rgb128Float => {
            for x in 0..width {
                let o = x * 16;
                let r = f32::from_le_bytes([src[o], src[o + 1], src[o + 2], src[o + 3]]);
                let g = f32::from_le_bytes([src[o + 4], src[o + 5], src[o + 6], src[o + 7]]);
                let b = f32::from_le_bytes([src[o + 8], src[o + 9], src[o + 10], src[o + 11]]);
                out[x] = [r, g, b, 1.0];
            }
        }
    }
}

#[inline]
fn luminance(c: [f32; 4]) -> f32 {
    (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]).clamp(0.0, 1.0)
}

fn nearest_palette_index(c: [f32; 4], palette: &[u32], alpha_threshold: f64) -> usize {
    if palette.is_empty() {
        return 0;
    }
    let a_pct = (c[3].clamp(0.0, 1.0) as f64) * 100.0;
    if alpha_threshold > 0.0 && a_pct < alpha_threshold {
        if let Some(pos) = palette.iter().position(|&col| (col >> 24) == 0) {
            return pos;
        }
    }
    let r = f_to_u8(c[0]) as i32;
    let g = f_to_u8(c[1]) as i32;
    let b = f_to_u8(c[2]) as i32;
    let mut best_idx = 0usize;
    let mut best_dist = i64::MAX;
    for (i, &col) in palette.iter().enumerate() {
        if (col >> 24) == 0 && alpha_threshold > 0.0 {
            continue;
        }
        let pr = ((col >> 16) & 0xFF) as i32;
        let pg = ((col >> 8) & 0xFF) as i32;
        let pb = (col & 0xFF) as i32;
        let dr = (r - pr) as i64;
        let dg = (g - pg) as i64;
        let db = (b - pb) as i64;
        let dist = dr * dr + dg * dg + db * db;
        if dist < best_dist {
            best_dist = dist;
            best_idx = i;
            if dist == 0 {
                break;
            }
        }
    }
    best_idx
}

pub fn pack_row_from_rgba_f32(
    fmt: KnownFormat,
    rgba: &[[f32; 4]],
    dst_palette: &[u32],
    alpha_threshold: f64,
    dst: &mut [u8],
) {
    let width = rgba.len();
    match fmt {
        KnownFormat::Indexed1 => {
            let row_bytes = width.div_ceil(8);
            for b in &mut dst[..row_bytes] {
                *b = 0;
            }
            for x in 0..width {
                let idx = (nearest_palette_index(rgba[x], dst_palette, alpha_threshold) & 1) as u8;
                dst[x / 8] |= idx << (7 - (x % 8));
            }
        }
        KnownFormat::Indexed2 => {
            let row_bytes = width.div_ceil(4);
            for b in &mut dst[..row_bytes] {
                *b = 0;
            }
            for x in 0..width {
                let idx = (nearest_palette_index(rgba[x], dst_palette, alpha_threshold) & 3) as u8;
                dst[x / 4] |= idx << (6 - (x % 4) * 2);
            }
        }
        KnownFormat::Indexed4 => {
            let row_bytes = width.div_ceil(2);
            for b in &mut dst[..row_bytes] {
                *b = 0;
            }
            for x in 0..width {
                let idx = (nearest_palette_index(rgba[x], dst_palette, alpha_threshold) & 0xF) as u8;
                dst[x / 2] |= idx << (4 - (x % 2) * 4);
            }
        }
        KnownFormat::Indexed8 => {
            for x in 0..width {
                dst[x] = nearest_palette_index(rgba[x], dst_palette, alpha_threshold).min(255) as u8;
            }
        }
        KnownFormat::BlackWhite => {
            let row_bytes = width.div_ceil(8);
            for b in &mut dst[..row_bytes] {
                *b = 0;
            }
            for x in 0..width {
                if luminance(rgba[x]) >= 0.5 {
                    dst[x / 8] |= 1 << (7 - (x % 8));
                }
            }
        }
        KnownFormat::Gray2 => {
            let row_bytes = width.div_ceil(4);
            for b in &mut dst[..row_bytes] {
                *b = 0;
            }
            for x in 0..width {
                let v = (luminance(rgba[x]) * 3.0 + 0.5) as u8 & 3;
                dst[x / 4] |= v << (6 - (x % 4) * 2);
            }
        }
        KnownFormat::Gray4 => {
            let row_bytes = width.div_ceil(2);
            for b in &mut dst[..row_bytes] {
                *b = 0;
            }
            for x in 0..width {
                let v = (luminance(rgba[x]) * 15.0 + 0.5) as u8 & 0xF;
                dst[x / 2] |= v << (4 - (x % 2) * 4);
            }
        }
        KnownFormat::Gray8 => {
            for x in 0..width {
                dst[x] = f_to_u8(luminance(rgba[x]));
            }
        }
        KnownFormat::Alpha8 => {
            for x in 0..width {
                dst[x] = f_to_u8(rgba[x][3]);
            }
        }
        KnownFormat::Gray16 => {
            for x in 0..width {
                let v = f_to_u16(luminance(rgba[x])).to_le_bytes();
                dst[x * 2] = v[0];
                dst[x * 2 + 1] = v[1];
            }
        }
        KnownFormat::Gray16Half => {
            for x in 0..width {
                let v = f32_to_f16(luminance(rgba[x])).to_le_bytes();
                dst[x * 2] = v[0];
                dst[x * 2 + 1] = v[1];
            }
        }
        KnownFormat::Gray32Float => {
            for x in 0..width {
                let v = luminance(rgba[x]).to_le_bytes();
                dst[x * 4..x * 4 + 4].copy_from_slice(&v);
            }
        }
        KnownFormat::Bgr555 => {
            for x in 0..width {
                let r = (rgba[x][0].clamp(0.0, 1.0) * 31.0 + 0.5) as u16;
                let g = (rgba[x][1].clamp(0.0, 1.0) * 31.0 + 0.5) as u16;
                let b = (rgba[x][2].clamp(0.0, 1.0) * 31.0 + 0.5) as u16;
                let p = ((r & 0x1F) << 10) | ((g & 0x1F) << 5) | (b & 0x1F);
                dst[x * 2..x * 2 + 2].copy_from_slice(&p.to_le_bytes());
            }
        }
        KnownFormat::Bgr565 => {
            for x in 0..width {
                let r = (rgba[x][0].clamp(0.0, 1.0) * 31.0 + 0.5) as u16;
                let g = (rgba[x][1].clamp(0.0, 1.0) * 63.0 + 0.5) as u16;
                let b = (rgba[x][2].clamp(0.0, 1.0) * 31.0 + 0.5) as u16;
                let p = ((r & 0x1F) << 11) | ((g & 0x3F) << 5) | (b & 0x1F);
                dst[x * 2..x * 2 + 2].copy_from_slice(&p.to_le_bytes());
            }
        }
        KnownFormat::Bgra5551 => {
            for x in 0..width {
                let a = if rgba[x][3] >= 0.5 { 0x8000u16 } else { 0 };
                let r = (rgba[x][0].clamp(0.0, 1.0) * 31.0 + 0.5) as u16;
                let g = (rgba[x][1].clamp(0.0, 1.0) * 31.0 + 0.5) as u16;
                let b = (rgba[x][2].clamp(0.0, 1.0) * 31.0 + 0.5) as u16;
                let p = a | ((r & 0x1F) << 10) | ((g & 0x1F) << 5) | (b & 0x1F);
                dst[x * 2..x * 2 + 2].copy_from_slice(&p.to_le_bytes());
            }
        }
        KnownFormat::Bgr24 => {
            for x in 0..width {
                dst[x * 3] = f_to_u8(rgba[x][2]);
                dst[x * 3 + 1] = f_to_u8(rgba[x][1]);
                dst[x * 3 + 2] = f_to_u8(rgba[x][0]);
            }
        }
        KnownFormat::Rgb24 => {
            for x in 0..width {
                dst[x * 3] = f_to_u8(rgba[x][0]);
                dst[x * 3 + 1] = f_to_u8(rgba[x][1]);
                dst[x * 3 + 2] = f_to_u8(rgba[x][2]);
            }
        }
        KnownFormat::Bgr32 => {
            for x in 0..width {
                dst[x * 4] = f_to_u8(rgba[x][2]);
                dst[x * 4 + 1] = f_to_u8(rgba[x][1]);
                dst[x * 4 + 2] = f_to_u8(rgba[x][0]);
                dst[x * 4 + 3] = 0xFF;
            }
        }
        KnownFormat::Rgb32 => {
            for x in 0..width {
                dst[x * 4] = f_to_u8(rgba[x][0]);
                dst[x * 4 + 1] = f_to_u8(rgba[x][1]);
                dst[x * 4 + 2] = f_to_u8(rgba[x][2]);
                dst[x * 4 + 3] = 0xFF;
            }
        }
        KnownFormat::Bgra32 => {
            for x in 0..width {
                dst[x * 4] = f_to_u8(rgba[x][2]);
                dst[x * 4 + 1] = f_to_u8(rgba[x][1]);
                dst[x * 4 + 2] = f_to_u8(rgba[x][0]);
                dst[x * 4 + 3] = f_to_u8(rgba[x][3]);
            }
        }
        KnownFormat::Rgba32 => {
            for x in 0..width {
                dst[x * 4] = f_to_u8(rgba[x][0]);
                dst[x * 4 + 1] = f_to_u8(rgba[x][1]);
                dst[x * 4 + 2] = f_to_u8(rgba[x][2]);
                dst[x * 4 + 3] = f_to_u8(rgba[x][3]);
            }
        }
        KnownFormat::Pbgra32 => {
            for x in 0..width {
                let a = rgba[x][3].clamp(0.0, 1.0);
                dst[x * 4] = f_to_u8(rgba[x][2] * a);
                dst[x * 4 + 1] = f_to_u8(rgba[x][1] * a);
                dst[x * 4 + 2] = f_to_u8(rgba[x][0] * a);
                dst[x * 4 + 3] = f_to_u8(a);
            }
        }
        KnownFormat::Prgba32 => {
            for x in 0..width {
                let a = rgba[x][3].clamp(0.0, 1.0);
                dst[x * 4] = f_to_u8(rgba[x][0] * a);
                dst[x * 4 + 1] = f_to_u8(rgba[x][1] * a);
                dst[x * 4 + 2] = f_to_u8(rgba[x][2] * a);
                dst[x * 4 + 3] = f_to_u8(a);
            }
        }
        KnownFormat::Bgr101010 => {
            for x in 0..width {
                let r = (rgba[x][0].clamp(0.0, 1.0) * 1023.0 + 0.5) as u32;
                let g = (rgba[x][1].clamp(0.0, 1.0) * 1023.0 + 0.5) as u32;
                let b = (rgba[x][2].clamp(0.0, 1.0) * 1023.0 + 0.5) as u32;
                let p = (b & 0x3FF) | ((g & 0x3FF) << 10) | ((r & 0x3FF) << 20);
                dst[x * 4..x * 4 + 4].copy_from_slice(&p.to_le_bytes());
            }
        }
        KnownFormat::Rgba1010102 | KnownFormat::R10G10B10A2 => {
            for x in 0..width {
                let r = (rgba[x][0].clamp(0.0, 1.0) * 1023.0 + 0.5) as u32;
                let g = (rgba[x][1].clamp(0.0, 1.0) * 1023.0 + 0.5) as u32;
                let b = (rgba[x][2].clamp(0.0, 1.0) * 1023.0 + 0.5) as u32;
                let a = (rgba[x][3].clamp(0.0, 1.0) * 3.0 + 0.5) as u32;
                let p = (r & 0x3FF) | ((g & 0x3FF) << 10) | ((b & 0x3FF) << 20) | ((a & 3) << 30);
                dst[x * 4..x * 4 + 4].copy_from_slice(&p.to_le_bytes());
            }
        }
        KnownFormat::Cmyk32 => {
            for x in 0..width {
                let r = rgba[x][0].clamp(0.0, 1.0);
                let g = rgba[x][1].clamp(0.0, 1.0);
                let b = rgba[x][2].clamp(0.0, 1.0);
                let k = 1.0 - r.max(g).max(b);
                let (c, m, y) = if k >= 1.0 {
                    (0.0, 0.0, 0.0)
                } else {
                    ((1.0 - r - k) / (1.0 - k), (1.0 - g - k) / (1.0 - k), (1.0 - b - k) / (1.0 - k))
                };
                dst[x * 4] = f_to_u8(c);
                dst[x * 4 + 1] = f_to_u8(m);
                dst[x * 4 + 2] = f_to_u8(y);
                dst[x * 4 + 3] = f_to_u8(k);
            }
        }
        KnownFormat::Rgb48 => {
            for x in 0..width {
                let o = x * 6;
                dst[o..o + 2].copy_from_slice(&f_to_u16(rgba[x][0]).to_le_bytes());
                dst[o + 2..o + 4].copy_from_slice(&f_to_u16(rgba[x][1]).to_le_bytes());
                dst[o + 4..o + 6].copy_from_slice(&f_to_u16(rgba[x][2]).to_le_bytes());
            }
        }
        KnownFormat::Bgr48 => {
            for x in 0..width {
                let o = x * 6;
                dst[o..o + 2].copy_from_slice(&f_to_u16(rgba[x][2]).to_le_bytes());
                dst[o + 2..o + 4].copy_from_slice(&f_to_u16(rgba[x][1]).to_le_bytes());
                dst[o + 4..o + 6].copy_from_slice(&f_to_u16(rgba[x][0]).to_le_bytes());
            }
        }
        KnownFormat::Rgb48Half => {
            for x in 0..width {
                let o = x * 6;
                dst[o..o + 2].copy_from_slice(&f32_to_f16(rgba[x][0]).to_le_bytes());
                dst[o + 2..o + 4].copy_from_slice(&f32_to_f16(rgba[x][1]).to_le_bytes());
                dst[o + 4..o + 6].copy_from_slice(&f32_to_f16(rgba[x][2]).to_le_bytes());
            }
        }
        KnownFormat::Rgb64 => {
            for x in 0..width {
                let o = x * 8;
                dst[o..o + 2].copy_from_slice(&f_to_u16(rgba[x][0]).to_le_bytes());
                dst[o + 2..o + 4].copy_from_slice(&f_to_u16(rgba[x][1]).to_le_bytes());
                dst[o + 4..o + 6].copy_from_slice(&f_to_u16(rgba[x][2]).to_le_bytes());
                dst[o + 6..o + 8].copy_from_slice(&0xFFFFu16.to_le_bytes());
            }
        }
        KnownFormat::Rgba64 => {
            for x in 0..width {
                let o = x * 8;
                dst[o..o + 2].copy_from_slice(&f_to_u16(rgba[x][0]).to_le_bytes());
                dst[o + 2..o + 4].copy_from_slice(&f_to_u16(rgba[x][1]).to_le_bytes());
                dst[o + 4..o + 6].copy_from_slice(&f_to_u16(rgba[x][2]).to_le_bytes());
                dst[o + 6..o + 8].copy_from_slice(&f_to_u16(rgba[x][3]).to_le_bytes());
            }
        }
        KnownFormat::Bgra64 => {
            for x in 0..width {
                let o = x * 8;
                dst[o..o + 2].copy_from_slice(&f_to_u16(rgba[x][2]).to_le_bytes());
                dst[o + 2..o + 4].copy_from_slice(&f_to_u16(rgba[x][1]).to_le_bytes());
                dst[o + 4..o + 6].copy_from_slice(&f_to_u16(rgba[x][0]).to_le_bytes());
                dst[o + 6..o + 8].copy_from_slice(&f_to_u16(rgba[x][3]).to_le_bytes());
            }
        }
        KnownFormat::Prgba64 => {
            for x in 0..width {
                let o = x * 8;
                let a = rgba[x][3].clamp(0.0, 1.0);
                dst[o..o + 2].copy_from_slice(&f_to_u16(rgba[x][0] * a).to_le_bytes());
                dst[o + 2..o + 4].copy_from_slice(&f_to_u16(rgba[x][1] * a).to_le_bytes());
                dst[o + 4..o + 6].copy_from_slice(&f_to_u16(rgba[x][2] * a).to_le_bytes());
                dst[o + 6..o + 8].copy_from_slice(&f_to_u16(a).to_le_bytes());
            }
        }
        KnownFormat::Pbgra64 => {
            for x in 0..width {
                let o = x * 8;
                let a = rgba[x][3].clamp(0.0, 1.0);
                dst[o..o + 2].copy_from_slice(&f_to_u16(rgba[x][2] * a).to_le_bytes());
                dst[o + 2..o + 4].copy_from_slice(&f_to_u16(rgba[x][1] * a).to_le_bytes());
                dst[o + 4..o + 6].copy_from_slice(&f_to_u16(rgba[x][0] * a).to_le_bytes());
                dst[o + 6..o + 8].copy_from_slice(&f_to_u16(a).to_le_bytes());
            }
        }
        KnownFormat::Rgba64Half => {
            for x in 0..width {
                let o = x * 8;
                dst[o..o + 2].copy_from_slice(&f32_to_f16(rgba[x][0]).to_le_bytes());
                dst[o + 2..o + 4].copy_from_slice(&f32_to_f16(rgba[x][1]).to_le_bytes());
                dst[o + 4..o + 6].copy_from_slice(&f32_to_f16(rgba[x][2]).to_le_bytes());
                dst[o + 6..o + 8].copy_from_slice(&f32_to_f16(rgba[x][3]).to_le_bytes());
            }
        }
        KnownFormat::Cmyk64 => {
            for x in 0..width {
                let o = x * 8;
                let r = rgba[x][0].clamp(0.0, 1.0);
                let g = rgba[x][1].clamp(0.0, 1.0);
                let b = rgba[x][2].clamp(0.0, 1.0);
                let k = 1.0 - r.max(g).max(b);
                let (c, m, y) = if k >= 1.0 {
                    (0.0, 0.0, 0.0)
                } else {
                    ((1.0 - r - k) / (1.0 - k), (1.0 - g - k) / (1.0 - k), (1.0 - b - k) / (1.0 - k))
                };
                dst[o..o + 2].copy_from_slice(&f_to_u16(c).to_le_bytes());
                dst[o + 2..o + 4].copy_from_slice(&f_to_u16(m).to_le_bytes());
                dst[o + 4..o + 6].copy_from_slice(&f_to_u16(y).to_le_bytes());
                dst[o + 6..o + 8].copy_from_slice(&f_to_u16(k).to_le_bytes());
            }
        }
        KnownFormat::Rgb96Float => {
            for x in 0..width {
                let o = x * 12;
                dst[o..o + 4].copy_from_slice(&rgba[x][0].to_le_bytes());
                dst[o + 4..o + 8].copy_from_slice(&rgba[x][1].to_le_bytes());
                dst[o + 8..o + 12].copy_from_slice(&rgba[x][2].to_le_bytes());
            }
        }
        KnownFormat::Rgba128Float => {
            for x in 0..width {
                let o = x * 16;
                dst[o..o + 4].copy_from_slice(&rgba[x][0].to_le_bytes());
                dst[o + 4..o + 8].copy_from_slice(&rgba[x][1].to_le_bytes());
                dst[o + 8..o + 12].copy_from_slice(&rgba[x][2].to_le_bytes());
                dst[o + 12..o + 16].copy_from_slice(&rgba[x][3].to_le_bytes());
            }
        }
        KnownFormat::Prgba128Float => {
            for x in 0..width {
                let o = x * 16;
                let a = rgba[x][3];
                dst[o..o + 4].copy_from_slice(&(rgba[x][0] * a).to_le_bytes());
                dst[o + 4..o + 8].copy_from_slice(&(rgba[x][1] * a).to_le_bytes());
                dst[o + 8..o + 12].copy_from_slice(&(rgba[x][2] * a).to_le_bytes());
                dst[o + 12..o + 16].copy_from_slice(&a.to_le_bytes());
            }
        }
        KnownFormat::Rgb128Float => {
            for x in 0..width {
                let o = x * 16;
                dst[o..o + 4].copy_from_slice(&rgba[x][0].to_le_bytes());
                dst[o + 4..o + 8].copy_from_slice(&rgba[x][1].to_le_bytes());
                dst[o + 8..o + 12].copy_from_slice(&rgba[x][2].to_le_bytes());
                dst[o + 12..o + 16].copy_from_slice(&1.0f32.to_le_bytes());
            }
        }
    }
}

// ============================================================================
// Buffer-to-Buffer Format Conversion (Fast Paths + Canonical f32 Fallback)
// ============================================================================

#[allow(clippy::too_many_arguments)]
pub fn convert_buffer(
    src_guid: &Guid,
    src: &[u8],
    src_stride: u32,
    src_palette: &[u32],
    dst_guid: &Guid,
    dst: &mut [u8],
    dst_stride: u32,
    dst_palette: &[u32],
    width: u32,
    height: u32,
    alpha_threshold: f64,
) -> Result<(), HRESULT> {
    let src_fmt = KnownFormat::from_guid(src_guid).ok_or(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT)?;
    let dst_fmt = KnownFormat::from_guid(dst_guid).ok_or(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT)?;
    if width == 0 || height == 0 {
        return Ok(());
    }
    let w = width as usize;
    let h = height as usize;
    let s_stride = src_stride as usize;
    let d_stride = dst_stride as usize;
    let src_row_bytes = packed_row_bytes(width, src_fmt.bpp()).ok_or(E_INVALIDARG)? as usize;
    let dst_row_bytes = packed_row_bytes(width, dst_fmt.bpp()).ok_or(E_INVALIDARG)? as usize;

    // Fast path: identical format (when not re-palettizing)
    if src_fmt == dst_fmt && !dst_fmt.is_indexed() {
        for y in 0..h {
            let sr = &src[y * s_stride..y * s_stride + src_row_bytes];
            let dr = &mut dst[y * d_stride..y * d_stride + dst_row_bytes];
            dr.copy_from_slice(sr);
        }
        return Ok(());
    }

    // Fast paths for hottest 8-bit conversions
    match (src_fmt, dst_fmt) {
        (KnownFormat::Bgra32, KnownFormat::Rgba32) | (KnownFormat::Rgba32, KnownFormat::Bgra32) => {
            for y in 0..h {
                let sr = &src[y * s_stride..y * s_stride + w * 4];
                let dr = &mut dst[y * d_stride..y * d_stride + w * 4];
                for x in 0..w {
                    dr[x * 4] = sr[x * 4 + 2];
                    dr[x * 4 + 1] = sr[x * 4 + 1];
                    dr[x * 4 + 2] = sr[x * 4];
                    dr[x * 4 + 3] = sr[x * 4 + 3];
                }
            }
            return Ok(());
        }
        (KnownFormat::Bgra32, KnownFormat::Pbgra32)
        | (KnownFormat::Rgba32, KnownFormat::Prgba32) => {
            for y in 0..h {
                let sr = &src[y * s_stride..y * s_stride + w * 4];
                let dr = &mut dst[y * d_stride..y * d_stride + w * 4];
                for x in 0..w {
                    let a = sr[x * 4 + 3] as u32;
                    dr[x * 4] = ((sr[x * 4] as u32 * a + 127) / 255) as u8;
                    dr[x * 4 + 1] = ((sr[x * 4 + 1] as u32 * a + 127) / 255) as u8;
                    dr[x * 4 + 2] = ((sr[x * 4 + 2] as u32 * a + 127) / 255) as u8;
                    dr[x * 4 + 3] = a as u8;
                }
            }
            return Ok(());
        }
        (KnownFormat::Bgra32, KnownFormat::Prgba32)
        | (KnownFormat::Rgba32, KnownFormat::Pbgra32) => {
            for y in 0..h {
                let sr = &src[y * s_stride..y * s_stride + w * 4];
                let dr = &mut dst[y * d_stride..y * d_stride + w * 4];
                for x in 0..w {
                    let a = sr[x * 4 + 3] as u32;
                    dr[x * 4] = ((sr[x * 4 + 2] as u32 * a + 127) / 255) as u8;
                    dr[x * 4 + 1] = ((sr[x * 4 + 1] as u32 * a + 127) / 255) as u8;
                    dr[x * 4 + 2] = ((sr[x * 4] as u32 * a + 127) / 255) as u8;
                    dr[x * 4 + 3] = a as u8;
                }
            }
            return Ok(());
        }
        (KnownFormat::Bgr24, KnownFormat::Bgra32) => {
            for y in 0..h {
                let sr = &src[y * s_stride..y * s_stride + w * 3];
                let dr = &mut dst[y * d_stride..y * d_stride + w * 4];
                for x in 0..w {
                    dr[x * 4] = sr[x * 3];
                    dr[x * 4 + 1] = sr[x * 3 + 1];
                    dr[x * 4 + 2] = sr[x * 3 + 2];
                    dr[x * 4 + 3] = 0xFF;
                }
            }
            return Ok(());
        }
        (KnownFormat::Bgr24, KnownFormat::Rgba32) | (KnownFormat::Rgb24, KnownFormat::Bgra32) => {
            for y in 0..h {
                let sr = &src[y * s_stride..y * s_stride + w * 3];
                let dr = &mut dst[y * d_stride..y * d_stride + w * 4];
                for x in 0..w {
                    dr[x * 4] = sr[x * 3 + 2];
                    dr[x * 4 + 1] = sr[x * 3 + 1];
                    dr[x * 4 + 2] = sr[x * 3];
                    dr[x * 4 + 3] = 0xFF;
                }
            }
            return Ok(());
        }
        (KnownFormat::Bgra32, KnownFormat::Bgr24) | (KnownFormat::Bgr32, KnownFormat::Bgr24) => {
            for y in 0..h {
                let sr = &src[y * s_stride..y * s_stride + w * 4];
                let dr = &mut dst[y * d_stride..y * d_stride + w * 3];
                for x in 0..w {
                    dr[x * 3] = sr[x * 4];
                    dr[x * 3 + 1] = sr[x * 4 + 1];
                    dr[x * 3 + 2] = sr[x * 4 + 2];
                }
            }
            return Ok(());
        }
        _ => {}
    }

    // General row-by-row canonical RGBA f32 conversion
    let mut tmp = vec![[0.0f32; 4]; w];
    for y in 0..h {
        let sr = &src[y * s_stride..y * s_stride + src_row_bytes];
        let dr = &mut dst[y * d_stride..y * d_stride + dst_row_bytes];
        unpack_row_to_rgba_f32(src_fmt, sr, src_palette, w, &mut tmp);
        pack_row_from_rgba_f32(dst_fmt, &tmp, dst_palette, alpha_threshold, dr);
    }
    Ok(())
}

// ============================================================================
// Image Scaling (NearestNeighbor, Linear/Bilinear, Cubic, Fant)
// ============================================================================

#[inline]
fn cubic_weight(t: f32) -> f32 {
    // Catmull-Rom spline (a = -0.5)
    let x = t.abs();
    if x < 1.0 {
        1.5 * x * x * x - 2.5 * x * x + 1.0
    } else if x < 2.0 {
        -0.5 * x * x * x + 2.5 * x * x - 4.0 * x + 2.0
    } else {
        0.0
    }
}

#[allow(clippy::too_many_arguments)]
pub fn scale_image(
    fmt_guid: &Guid,
    src_pixels: &[u8],
    src_w: u32,
    src_h: u32,
    src_stride: u32,
    src_palette: &[u32],
    dst_w: u32,
    dst_h: u32,
    dst_rect: WICRect,
    dst_stride: u32,
    dst_pixels: &mut [u8],
    mode: u32,
) -> Result<(), HRESULT> {
    let fmt = KnownFormat::from_guid(fmt_guid).ok_or(WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT)?;
    let bpp = fmt.bpp();
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let rx = dst_rect.X as usize;
    let ry = dst_rect.Y as usize;
    let rw = dst_rect.Width as usize;
    let rh = dst_rect.Height as usize;
    if rw == 0 || rh == 0 || sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return Ok(());
    }

    // NearestNeighbor on byte-aligned formats copies exact pixel bytes without rounding loss.
    if mode == WICBitmapInterpolationModeNearestNeighbor && (bpp % 8) == 0 {
        let bpp_bytes = (bpp / 8) as usize;
        let s_stride = src_stride as usize;
        let d_stride = dst_stride as usize;
        for y in 0..rh {
            let dy = ry + y;
            let sy = ((dy as u64 * sh as u64) / dh as u64).min((sh - 1) as u64) as usize;
            let src_row = &src_pixels[sy * s_stride..];
            let dst_row = &mut dst_pixels[y * d_stride..];
            for x in 0..rw {
                let dx = rx + x;
                let sx = ((dx as u64 * sw as u64) / dw as u64).min((sw - 1) as u64) as usize;
                let s = sx * bpp_bytes;
                let d = x * bpp_bytes;
                dst_row[d..d + bpp_bytes].copy_from_slice(&src_row[s..s + bpp_bytes]);
            }
        }
        return Ok(());
    }

    // Unpack full source image to straight RGBA f32 for smooth resampling.
    let s_stride = src_stride as usize;
    let src_row_bytes = packed_row_bytes(src_w, bpp).ok_or(E_INVALIDARG)? as usize;
    let mut src_f = vec![[0.0f32; 4]; sw * sh];
    for y in 0..sh {
        let sr = &src_pixels[y * s_stride..y * s_stride + src_row_bytes];
        unpack_row_to_rgba_f32(fmt, sr, src_palette, sw, &mut src_f[y * sw..(y + 1) * sw]);
    }

    let d_stride = dst_stride as usize;
    let dst_row_bytes = packed_row_bytes(rw as u32, bpp).ok_or(E_INVALIDARG)? as usize;
    let mut out_row = vec![[0.0f32; 4]; rw];
    let scale_x = sw as f32 / dw as f32;
    let scale_y = sh as f32 / dh as f32;

    for y in 0..rh {
        let dy = ry + y;
        match mode {
            WICBitmapInterpolationModeNearestNeighbor => {
                let sy = ((dy as u64 * sh as u64) / dh as u64).min((sh - 1) as u64) as usize;
                for x in 0..rw {
                    let dx = rx + x;
                    let sx = ((dx as u64 * sw as u64) / dw as u64).min((sw - 1) as u64) as usize;
                    out_row[x] = src_f[sy * sw + sx];
                }
            }
            WICBitmapInterpolationModeLinear => {
                let fy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, (sh - 1) as f32);
                let y0 = fy.floor() as usize;
                let y1 = (y0 + 1).min(sh - 1);
                let ty = fy - y0 as f32;
                for x in 0..rw {
                    let dx = rx + x;
                    let fx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, (sw - 1) as f32);
                    let x0 = fx.floor() as usize;
                    let x1 = (x0 + 1).min(sw - 1);
                    let tx = fx - x0 as f32;
                    let p00 = src_f[y0 * sw + x0];
                    let p10 = src_f[y0 * sw + x1];
                    let p01 = src_f[y1 * sw + x0];
                    let p11 = src_f[y1 * sw + x1];
                    let mut c = [0.0f32; 4];
                    for k in 0..4 {
                        let top = p00[k] + (p10[k] - p00[k]) * tx;
                        let bot = p01[k] + (p11[k] - p01[k]) * tx;
                        c[k] = top + (bot - top) * ty;
                    }
                    out_row[x] = c;
                }
            }
            WICBitmapInterpolationModeCubic => {
                let fy = (dy as f32 + 0.5) * scale_y - 0.5;
                let iy = fy.floor() as isize;
                for x in 0..rw {
                    let dx = rx + x;
                    let fx = (dx as f32 + 0.5) * scale_x - 0.5;
                    let ix = fx.floor() as isize;
                    let mut acc = [0.0f32; 4];
                    let mut wsum = 0.0f32;
                    for ky in -1..=2 {
                        let wy = cubic_weight(fy - (iy + ky) as f32);
                        let sy = (iy + ky).clamp(0, (sh - 1) as isize) as usize;
                        for kx in -1..=2 {
                            let wx = cubic_weight(fx - (ix + kx) as f32);
                            let sx = (ix + kx).clamp(0, (sw - 1) as isize) as usize;
                            let wgt = wx * wy;
                            let p = src_f[sy * sw + sx];
                            for k in 0..4 {
                                acc[k] += p[k] * wgt;
                            }
                            wsum += wgt;
                        }
                    }
                    if wsum.abs() > 1e-6 {
                        for k in 0..4 {
                            acc[k] = (acc[k] / wsum).clamp(0.0, 1.0);
                        }
                    }
                    out_row[x] = acc;
                }
            }
            _ => {
                // WICBitmapInterpolationModeFant: area-box averaging when downscaling, bilinear when upscaling.
                if scale_x > 1.0 || scale_y > 1.0 {
                    let y_start = dy as f32 * scale_y;
                    let y_end = ((dy + 1) as f32 * scale_y).min(sh as f32);
                    let iy0 = (y_start.floor() as usize).min(sh - 1);
                    let iy1 = (y_end.ceil() as usize).clamp(iy0 + 1, sh);
                    for x in 0..rw {
                        let dx = rx + x;
                        let x_start = dx as f32 * scale_x;
                        let x_end = ((dx + 1) as f32 * scale_x).min(sw as f32);
                        let ix0 = (x_start.floor() as usize).min(sw - 1);
                        let ix1 = (x_end.ceil() as usize).clamp(ix0 + 1, sw);
                        let mut acc = [0.0f32; 4];
                        let mut area = 0.0f32;
                        for sy in iy0..iy1 {
                            let ov_y = ((sy + 1) as f32).min(y_end) - (sy as f32).max(y_start);
                            if ov_y <= 0.0 {
                                continue;
                            }
                            for sx in ix0..ix1 {
                                let ov_x = ((sx + 1) as f32).min(x_end) - (sx as f32).max(x_start);
                                if ov_x <= 0.0 {
                                    continue;
                                }
                                let a = ov_x * ov_y;
                                let p = src_f[sy * sw + sx];
                                for k in 0..4 {
                                    acc[k] += p[k] * a;
                                }
                                area += a;
                            }
                        }
                        if area > 0.0 {
                            for k in 0..4 {
                                acc[k] /= area;
                            }
                        }
                        out_row[x] = acc;
                    }
                } else {
                    let fy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, (sh - 1) as f32);
                    let y0 = fy.floor() as usize;
                    let y1 = (y0 + 1).min(sh - 1);
                    let ty = fy - y0 as f32;
                    for x in 0..rw {
                        let dx = rx + x;
                        let fx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, (sw - 1) as f32);
                        let x0 = fx.floor() as usize;
                        let x1 = (x0 + 1).min(sw - 1);
                        let tx = fx - x0 as f32;
                        let p00 = src_f[y0 * sw + x0];
                        let p10 = src_f[y0 * sw + x1];
                        let p01 = src_f[y1 * sw + x0];
                        let p11 = src_f[y1 * sw + x1];
                        let mut c = [0.0f32; 4];
                        for k in 0..4 {
                            let top = p00[k] + (p10[k] - p00[k]) * tx;
                            let bot = p01[k] + (p11[k] - p01[k]) * tx;
                            c[k] = top + (bot - top) * ty;
                        }
                        out_row[x] = c;
                    }
                }
            }
        }
        pack_row_from_rgba_f32(
            fmt,
            &out_row,
            src_palette,
            0.0,
            &mut dst_pixels[y * d_stride..y * d_stride + dst_row_bytes],
        );
    }

    Ok(())
}
