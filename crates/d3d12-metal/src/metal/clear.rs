//! `ClearUnorderedAccessViewUint/Float` with utility compute kernels (our
//! own MSL; never a substitute for a game shader).
//!
//! * Buffers: the element value is encoded on the CPU (format rules below)
//!   and a fill kernel repeats it over the view's byte range.
//! * Textures: a write kernel per texture type and component class writes
//!   the value into a view of the UAV's mip/slices, per clear rect.
//!
//! Value rules (D3D12): `Uint` clears are bit-precise (the low n bits of
//! each value go to an n-bit channel); `Float` clears convert (float,
//! UNORM/SNORM with saturation; integer formats get the values cast).

use crate::format::{self, Num};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClearValue {
    Uint([u32; 4]),
    Float([f32; 4]),
}

fn f32_to_f16(f: f32) -> u16 {
    let b = f.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32;
    let man = b & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = (man | 0x80_0000) >> (1 - e);
        return sign | ((m + 0x1000) >> 13) as u16;
    }
    sign | ((e as u32) << 10 | (man + 0x1000) >> 13) as u16
}

fn f16_to_f32(h: u16) -> f32 {
    let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as u32;
    match e {
        0 => s * (m as f32) * 2f32.powi(-24),
        31 => {
            if m == 0 {
                s * f32::INFINITY
            } else {
                let sign = ((h as u32) & 0x8000) << 16;
                f32::from_bits(sign | 0x7f80_0000 | (m << 13))
            }
        }
        _ => s * (1.0 + m as f32 / 1024.0) * 2f32.powi(e - 15),
    }
}

/// Decodes an unsigned 11-bit float (`DXGI_FORMAT_R11G11B10_FLOAT` R/G channel:
/// 5-bit exponent bias 15, 6-bit mantissa) to its exact `f32` value.
fn f11_to_f32(x: u16) -> f32 {
    let e = ((x >> 6) & 0x1f) as i32;
    let m = (x & 0x3f) as u32;
    match e {
        0 => (m as f32) * 2f32.powi(-20),
        31 => {
            if m == 0 {
                f32::INFINITY
            } else {
                f32::from_bits(0x7f80_0000 | (m << 17))
            }
        }
        _ => (1.0 + m as f32 / 64.0) * 2f32.powi(e - 15),
    }
}

/// Decodes an unsigned 10-bit float (`DXGI_FORMAT_R11G11B10_FLOAT` B channel:
/// 5-bit exponent bias 15, 5-bit mantissa) to its exact `f32` value.
fn f10_to_f32(x: u16) -> f32 {
    let e = ((x >> 5) & 0x1f) as i32;
    let m = (x & 0x1f) as u32;
    match e {
        0 => (m as f32) * 2f32.powi(-19),
        31 => {
            if m == 0 {
                f32::INFINITY
            } else {
                f32::from_bits(0x7f80_0000 | (m << 18))
            }
        }
        _ => (1.0 + m as f32 / 32.0) * 2f32.powi(e - 15),
    }
}

/// Returns the exact raw texel byte pattern when a bit-precise `ClearValue::Uint`
/// clear on a floating-point texture contains a NaN channel bit pattern.
///
/// GPU float texture-write instructions canonicalize NaN mantissas during format
/// conversion, so callers must write these patterns via a bit-preserving raw byte
/// path (such as `copyFromBuffer`) instead of a float write kernel.
pub fn raw_texture_uint_clear_element(dxgi: u32, v: ClearValue) -> Option<Vec<u8>> {
    let ClearValue::Uint(u) = v else { return None };
    let has_nan = match dxgi {
        // DXGI_FORMAT_R11G11B10_FLOAT: 11-bit R/G (5e/6m) and 10-bit B (5e/5m).
        26 => {
            let r = u[0] & 0x7ff;
            let g = u[1] & 0x7ff;
            let b = u[2] & 0x3ff;
            ((r & 0x7c0) == 0x7c0 && (r & 0x3f) != 0)
                || ((g & 0x7c0) == 0x7c0 && (g & 0x3f) != 0)
                || ((b & 0x3e0) == 0x3e0 && (b & 0x1f) != 0)
        }
        _ => {
            let fi = format::info(dxgi);
            if fi.num != Num::Float {
                false
            } else {
                let n = (fi.channels as usize).min(4);
                match fi.chan_bits {
                    16 => (0..n).any(|c| {
                        let h = u[c] & 0xffff;
                        (h & 0x7c00) == 0x7c00 && (h & 0x03ff) != 0
                    }),
                    32 => (0..n).any(|c| {
                        let f = u[c];
                        (f & 0x7f80_0000) == 0x7f80_0000 && (f & 0x007f_ffff) != 0
                    }),
                    _ => false,
                }
            }
        }
    };
    if !has_nan {
        return None;
    }
    encode_element(dxgi, v)
}

/// Encodes `f32` to an unsigned float with 5-bit exponent (bias 15) and `mbits` mantissa
/// bits (`mbits == 6` for 11-bit R/G, `mbits == 5` for 10-bit B in `R11G11B10_FLOAT`),
/// using Direct3D's round-toward-zero (truncation) rule for narrowing float conversion.
fn f32_to_ufloat(f: f32, mbits: u32) -> u32 {
    let b = f.to_bits();
    let exp = ((b >> 23) & 0xff) as i32;
    let man = b & 0x7f_ffff;
    if exp == 0xff && man != 0 {
        // NaN -> quiet NaN in target width.
        return (0x1f << mbits) | (1 << (mbits - 1));
    }
    if (b >> 31) != 0 || f <= 0.0 {
        // Unsigned float format clamps negative values (including -Inf / -0.0) to 0.
        return 0;
    }
    if exp == 0xff {
        return 0x1f << mbits; // +Inf
    }
    let e = exp - 127 + 15;
    let shift = 23 - mbits;
    if e >= 0x1f {
        return (0x1f << mbits) - 1; // clamp finite overflow to max finite
    }
    if e <= 0 {
        let total_shift = (1 - e) as u32 + shift;
        if total_shift >= 32 {
            return 0;
        }
        return (man | 0x80_0000) >> total_shift;
    }
    ((e as u32) << mbits) | (man >> shift)
}

fn encode_packed_element(dxgi: u32, v: ClearValue) -> Option<Vec<u8>> {
    match dxgi {
        // DXGI_FORMAT_R11G11B10_FLOAT
        26 => {
            let (r, g, b) = match v {
                ClearValue::Uint(u) => (u[0] & 0x7ff, u[1] & 0x7ff, u[2] & 0x3ff),
                ClearValue::Float(f) => (
                    f32_to_ufloat(f[0], 6),
                    f32_to_ufloat(f[1], 6),
                    f32_to_ufloat(f[2], 5),
                ),
            };
            let packed = r | (g << 11) | (b << 22);
            Some(packed.to_le_bytes().to_vec())
        }
        // DXGI_FORMAT_R10G10B10A2_UNORM
        24 => {
            let (r, g, b, a) = match v {
                ClearValue::Uint(u) => (u[0] & 0x3ff, u[1] & 0x3ff, u[2] & 0x3ff, u[3] & 0x3),
                ClearValue::Float(f) => (
                    (f[0].clamp(0.0, 1.0) * 1023.0).round() as u32,
                    (f[1].clamp(0.0, 1.0) * 1023.0).round() as u32,
                    (f[2].clamp(0.0, 1.0) * 1023.0).round() as u32,
                    (f[3].clamp(0.0, 1.0) * 3.0).round() as u32,
                ),
            };
            let packed = r | (g << 10) | (b << 20) | (a << 30);
            Some(packed.to_le_bytes().to_vec())
        }
        // DXGI_FORMAT_R10G10B10A2_UINT
        25 => {
            let (r, g, b, a) = match v {
                ClearValue::Uint(u) => (u[0] & 0x3ff, u[1] & 0x3ff, u[2] & 0x3ff, u[3] & 0x3),
                ClearValue::Float(f) => (
                    f[0].clamp(0.0, 1023.0) as u32,
                    f[1].clamp(0.0, 1023.0) as u32,
                    f[2].clamp(0.0, 1023.0) as u32,
                    f[3].clamp(0.0, 3.0) as u32,
                ),
            };
            let packed = r | (g << 10) | (b << 20) | (a << 30);
            Some(packed.to_le_bytes().to_vec())
        }
        // DXGI_FORMAT_B5G6R5_UNORM
        85 => {
            let (r, g, b) = match v {
                ClearValue::Uint(u) => (u[0] & 0x1f, u[1] & 0x3f, u[2] & 0x1f),
                ClearValue::Float(f) => (
                    (f[0].clamp(0.0, 1.0) * 31.0).round() as u32,
                    (f[1].clamp(0.0, 1.0) * 63.0).round() as u32,
                    (f[2].clamp(0.0, 1.0) * 31.0).round() as u32,
                ),
            };
            let packed = (b | (g << 5) | (r << 11)) as u16;
            Some(packed.to_le_bytes().to_vec())
        }
        // DXGI_FORMAT_B5G5R5A1_UNORM
        86 => {
            let (r, g, b, a) = match v {
                ClearValue::Uint(u) => (u[0] & 0x1f, u[1] & 0x1f, u[2] & 0x1f, u[3] & 0x1),
                ClearValue::Float(f) => (
                    (f[0].clamp(0.0, 1.0) * 31.0).round() as u32,
                    (f[1].clamp(0.0, 1.0) * 31.0).round() as u32,
                    (f[2].clamp(0.0, 1.0) * 31.0).round() as u32,
                    (f[3].clamp(0.0, 1.0)).round() as u32,
                ),
            };
            let packed = (b | (g << 5) | (r << 10) | (a << 15)) as u16;
            Some(packed.to_le_bytes().to_vec())
        }
        _ => None,
    }
}

/// One element of a typed buffer view (`None` = format not handled).
pub fn encode_element(dxgi: u32, v: ClearValue) -> Option<Vec<u8>> {
    if let Some(packed) = encode_packed_element(dxgi, v) {
        return Some(packed);
    }
    let fi = format::info(dxgi);
    let (n, bits) = (fi.channels as usize, fi.chan_bits);
    if n == 0 || n > 4 || !matches!(bits, 8 | 16 | 32) || fi.bytes as usize != n * bits as usize / 8 {
        return None;
    }
    let mut out = Vec::with_capacity(fi.bytes as usize);
    for c in 0..n {
        let x: u32 = match v {
            ClearValue::Uint(u) => u[c],
            ClearValue::Float(f) => {
                let f = f[c];
                let max = ((1u64 << bits) - 1) as f32;
                match fi.num {
                    Num::Float if bits == 32 => f.to_bits(),
                    Num::Float if bits == 16 => f32_to_f16(f) as u32,
                    Num::Unorm | Num::Srgb => (f.clamp(0.0, 1.0) * max).round() as u32,
                    Num::Snorm => {
                        let m = (max / 2.0).floor();
                        ((f.clamp(-1.0, 1.0) * m).round() as i32) as u32
                    }
                    Num::Uint => f.clamp(0.0, max) as u32,
                    Num::Sint => (f.clamp(-(max / 2.0) - 1.0, max / 2.0) as i32) as u32,
                    _ => return None,
                }
            }
        };
        out.extend_from_slice(&x.to_le_bytes()[..bits as usize / 8]);
    }
    Some(out)
}

/// Repeat `elem` to a whole number of dwords: (pattern dwords, period).
pub fn dword_pattern(elem: &[u8]) -> Option<([u32; 4], u32)> {
    let len = match elem.len() {
        1 | 2 | 4 => 4,
        8 => 8,
        12 => 12,
        16 => 16,
        _ => return None,
    };
    let mut b = [0u8; 16];
    for i in 0..len {
        b[i] = elem[i % elem.len()];
    }
    let mut p = [0u32; 4];
    for (i, w) in p.iter_mut().enumerate() {
        *w = u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
    }
    Some((p, len as u32 / 4))
}

/// Component class a texture kernel writes with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    Float,
    Uint,
    Sint,
}

/// Texture kernel inputs for a view of `dxgi`: (class, uint4, float4).
pub fn texture_value(dxgi: u32, v: ClearValue) -> Result<(Class, [u32; 4], [f32; 4]), String> {
    let fi = format::info(dxgi);
    match (fi.num, v) {
        (Num::Uint, ClearValue::Uint(u)) => Ok((Class::Uint, u, [0.0; 4])),
        (Num::Sint, ClearValue::Uint(u)) => Ok((Class::Sint, u, [0.0; 4])),
        (Num::Uint, ClearValue::Float(f)) => Ok((Class::Uint, f.map(|x| x.max(0.0) as u32), [0.0; 4])),
        (Num::Sint, ClearValue::Float(f)) => Ok((Class::Sint, f.map(|x| (x as i32) as u32), [0.0; 4])),
        (Num::Float | Num::Unorm | Num::Snorm | Num::Srgb, ClearValue::Float(f)) => Ok((Class::Float, [0; 4], f)),
        // Bit-precise uint clear of a float/norm format: decode the bits.
        (Num::Float | Num::Unorm | Num::Snorm | Num::Srgb, ClearValue::Uint(u)) => {
            let f = match dxgi {
                // DXGI_FORMAT_R11G11B10_FLOAT: 11-bit R, 11-bit G, 10-bit B unsigned floats.
                26 => [
                    f11_to_f32((u[0] & 0x7ff) as u16),
                    f11_to_f32((u[1] & 0x7ff) as u16),
                    f10_to_f32((u[2] & 0x3ff) as u16),
                    1.0,
                ],
                // DXGI_FORMAT_R10G10B10A2_UNORM: 10-bit RGB, 2-bit A.
                24 => [
                    (u[0] & 0x3ff) as f32 / 1023.0,
                    (u[1] & 0x3ff) as f32 / 1023.0,
                    (u[2] & 0x3ff) as f32 / 1023.0,
                    (u[3] & 0x3) as f32 / 3.0,
                ],
                // DXGI_FORMAT_B5G6R5_UNORM: 5-bit R, 6-bit G, 5-bit B.
                85 => [
                    (u[0] & 0x1f) as f32 / 31.0,
                    (u[1] & 0x3f) as f32 / 63.0,
                    (u[2] & 0x1f) as f32 / 31.0,
                    1.0,
                ],
                // DXGI_FORMAT_B5G5R5A1_UNORM: 5-bit RGB, 1-bit A.
                86 => [
                    (u[0] & 0x1f) as f32 / 31.0,
                    (u[1] & 0x1f) as f32 / 31.0,
                    (u[2] & 0x1f) as f32 / 31.0,
                    (u[3] & 0x1) as f32,
                ],
                _ => {
                    let bits = fi.chan_bits;
                    let mut out = [0f32; 4];
                    for c in 0..4 {
                        let mask = if bits >= 32 { u32::MAX } else { (1u32 << bits) - 1 };
                        let x = u[c] & mask;
                        out[c] = match (fi.num, bits) {
                            (Num::Float, 32) => f32::from_bits(x),
                            (Num::Float, 16) => f16_to_f32(x as u16),
                            (Num::Unorm | Num::Srgb, 8 | 16) => x as f32 / mask as f32,
                            (Num::Snorm, 8 | 16) => {
                                let sx = ((x << (32 - bits)) as i32) >> (32 - bits);
                                (sx as f32 / ((1u32 << (bits - 1)) - 1) as f32).max(-1.0)
                            }
                            _ => {
                                return Err(format!(
                                    "bit-precise uint clear of {} not implemented",
                                    fi.name
                                ))
                            }
                        };
                    }
                    out
                }
            };
            Ok((Class::Float, [0; 4], f))
        }
        _ => Err(format!("UAV clear of format {}", fi.name)),
    }
}

/// Fill kernel parameters (matches MSL `FillParams`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FillParams {
    pub dst: u64,
    pub words: u32,
    pub period: u32,
    pub pattern: [u32; 4],
}

/// Texture kernel parameters (matches MSL `TexParams`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TexParams {
    pub u: [u32; 4],
    pub f: [f32; 4],
    pub x0: u32,
    pub y0: u32,
    pub z0: u32,
    pub w: u32,
    pub h: u32,
    pub d: u32,
    pub _pad: [u32; 2],
}

/// Parameters for RTV/DSV rect clear draw passes (matches MSL `RectClearParams`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RectClearParams {
    pub color: [f32; 4],
    pub depth: f32,
    pub _pad: [u32; 3],
}

/// Parameters for FidelityFX FSR3 autogen reactive mask pass (matches MSL `FfxReactiveParams`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FfxReactiveParams {
    pub width: u32,
    pub height: u32,
    pub flags: u32,
    pub _pad0: u32,
    pub scale: f32,
    pub cutoff_threshold: f32,
    pub binary_value: f32,
    pub _pad1: f32,
}

/// Parameters for `ResolveQueryData(D3D12_QUERY_TYPE_BINARY_OCCLUSION)` normalization
/// (matches MSL `BinaryOcclResolveParams`): maps each 64-bit visibility slot to strictly `0` or `1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct BinaryOcclResolveParams {
    pub src: u64,
    pub dst: u64,
    pub count: u32,
    pub _pad: u32,
}

pub fn bytes_of<T: Copy>(t: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts(t as *const T as *const u8, std::mem::size_of::<T>()) }
}

const SRC_HEAD: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct BinaryOcclResolveParams { const device ulong* src; device uint* dst; uint count; uint pad; };
kernel void port_resolve_binary_occl(constant BinaryOcclResolveParams& p [[buffer(0)]], uint i [[thread_position_in_grid]]) {
    if (i < p.count) {
        uint v = p.src[i] != 0ul ? 1u : 0u;
        p.dst[i * 2u] = v;
        p.dst[i * 2u + 1u] = 0u;
    }
}

struct FillParams { device uint* dst; uint words; uint period; uint pattern[4]; };
kernel void port_fill(constant FillParams& p [[buffer(0)]], uint i [[thread_position_in_grid]]) {
    if (i < p.words) p.dst[i] = p.pattern[i % p.period];
}
kernel void port_fill_v4(constant FillParams& p [[buffer(0)]], uint i [[thread_position_in_grid]]) {
    uint base = i << 2u;
    if (base >= p.words) return;
    if (base + 4u <= p.words) {
        uint per = p.period;
        uint4 v = per == 1u
            ? uint4(p.pattern[0])
            : uint4(
                p.pattern[base % per],
                p.pattern[(base + 1u) % per],
                p.pattern[(base + 2u) % per],
                p.pattern[(base + 3u) % per]
            );
        *(device uint4*)(p.dst + base) = v;
    } else {
        for (uint k = base; k < p.words; ++k) p.dst[k] = p.pattern[k % p.period];
    }
}

struct TexParams { uint4 u; float4 f; uint x0; uint y0; uint z0; uint w; uint h; uint d; uint pad0; uint pad1; };

struct RectClearParams { float4 color; float depth; uint pad0; uint pad1; uint pad2; };
struct RectClearVsOut { float4 pos [[position]]; };
vertex RectClearVsOut port_rect_clear_vs(uint vid [[vertex_id]], constant RectClearParams& p [[buffer(0)]]) {
    float2 uv = float2((vid << 1) & 2, vid & 2);
    RectClearVsOut o;
    o.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), p.depth, 1.0);
    return o;
}
fragment float4 port_rect_clear_fs_f(constant RectClearParams& p [[buffer(0)]]) { return p.color; }
fragment uint4 port_rect_clear_fs_u(constant RectClearParams& p [[buffer(0)]]) { return uint4(max(p.color, 0.0)); }
fragment int4 port_rect_clear_fs_i(constant RectClearParams& p [[buffer(0)]]) { return int4(p.color); }

kernel void port_upscale_2d_f(texture2d<float, access::sample> src [[texture(0)]], texture2d<float, access::write> dst [[texture(1)]], constant TexParams& p [[buffer(0)]], uint3 g [[thread_position_in_grid]]) {
    if (g.x >= p.w || g.y >= p.h) return;
    constexpr sampler s(coord::pixel, address::clamp_to_edge, filter::linear);
    float2 src_sz = float2(p.x0 > 0 ? p.x0 : src.get_width(), p.y0 > 0 ? p.y0 : src.get_height());
    float2 src_off = float2(p.u.x, p.u.y);
    float2 uv = src_off + (float2(g.xy) + 0.5) * (src_sz / float2(p.w, p.h));
    uv = clamp(uv, src_off + 0.5, src_off + max(src_sz - 0.5, 0.5));
    dst.write(src.sample(s, uv), g.xy + uint2(p.u.z, p.u.w));
}

struct FfxReactiveParams { uint width; uint height; uint flags; uint pad0; float scale; float cutoff_threshold; float binary_value; float pad1; };
inline float3 port_ffx_tonemap(float3 rgb) {
    return rgb / (max(max(0.0f, rgb.r), max(rgb.g, rgb.b)) + 1.0f);
}
inline float3 port_ffx_inv_tonemap(float3 rgb) {
    return rgb / max(1e-6f, 1.0f - max(rgb.r, max(rgb.g, rgb.b)));
}
inline float4 port_ffx_reactive_pixel(float3 c_opaque, float3 c_pre, constant FfxReactiveParams& p) {
    if ((p.flags & 1u) != 0u) {
        c_opaque = port_ffx_tonemap(c_opaque);
        c_pre = port_ffx_tonemap(c_pre);
    }
    if ((p.flags & 2u) != 0u) {
        c_opaque = port_ffx_inv_tonemap(c_opaque);
        c_pre = port_ffx_inv_tonemap(c_pre);
    }
    float3 delta = abs(c_pre - c_opaque);
    float val = ((p.flags & 8u) != 0u)
        ? max(delta.x, max(delta.y, delta.z))
        : length(delta);
    val *= p.scale;
    if ((p.flags & 4u) != 0u) {
        val = (val < p.cutoff_threshold) ? 0.0f : p.binary_value;
    }
    return float4(val, val, val, val);
}
kernel void port_ffx_gen_reactive_2d(
    texture2d<float, access::read> opaque_tex [[texture(0)]],
    texture2d<float, access::read> pre_upscale_tex [[texture(1)]],
    texture2d<float, access::write> out_reactive [[texture(2)]],
    constant FfxReactiveParams& p [[buffer(0)]],
    uint2 g [[thread_position_in_grid]])
{
    if (g.x >= p.width || g.y >= p.height) return;
    out_reactive.write(port_ffx_reactive_pixel(opaque_tex.read(g).rgb, pre_upscale_tex.read(g).rgb, p), g);
}

// Metal 4.1 multipixel block_read<2, 1> variant (2 horizontal pixels/thread).
kernel void port_ffx_gen_reactive_2d_b2(
    texture2d<float, access::read> opaque_tex [[texture(0)]],
    texture2d<float, access::read> pre_upscale_tex [[texture(1)]],
    texture2d<float, access::write> out_reactive [[texture(2)]],
    constant FfxReactiveParams& p [[buffer(0)]],
    uint2 g [[thread_position_in_grid]])
{
    uint bx = g.x << 1u;
    if (bx >= p.width || g.y >= p.height) return;
#if __METAL_VERSION__ >= 410
    if (bx + 1u < p.width) {
        auto bo = opaque_tex.block_read<2, 1>(int2(bx, g.y));
        auto bp = pre_upscale_tex.block_read<2, 1>(int2(bx, g.y));
        out_reactive.write(port_ffx_reactive_pixel(bo.value<0, 0>().rgb, bp.value<0, 0>().rgb, p), uint2(bx, g.y));
        out_reactive.write(port_ffx_reactive_pixel(bo.value<1, 0>().rgb, bp.value<1, 0>().rgb, p), uint2(bx + 1u, g.y));
        return;
    }
#endif
    out_reactive.write(port_ffx_reactive_pixel(opaque_tex.read(uint2(bx, g.y)).rgb, pre_upscale_tex.read(uint2(bx, g.y)).rgb, p), uint2(bx, g.y));
    if (bx + 1u < p.width) {
        out_reactive.write(port_ffx_reactive_pixel(opaque_tex.read(uint2(bx + 1u, g.y)).rgb, pre_upscale_tex.read(uint2(bx + 1u, g.y)).rgb, p), uint2(bx + 1u, g.y));
    }
}

kernel void port_present_copy_2d(texture2d<float, access::read> src [[texture(0)]], texture2d<float, access::write> dst [[texture(1)]], uint2 g [[thread_position_in_grid]]) {
    if (g.x < dst.get_width() && g.y < dst.get_height() && g.x < src.get_width() && g.y < src.get_height()) {
        dst.write(src.read(g), g);
    }
}

// Metal 4.1 multipixel block_read<2, 1> variant (2 horizontal pixels/thread).
kernel void port_present_copy_2d_b2(texture2d<float, access::read> src [[texture(0)]], texture2d<float, access::write> dst [[texture(1)]], uint2 g [[thread_position_in_grid]]) {
    uint bx = g.x << 1u;
    uint cw = min(dst.get_width(), src.get_width());
    uint ch = min(dst.get_height(), src.get_height());
    if (bx >= cw || g.y >= ch) return;
#if __METAL_VERSION__ >= 410
    if (bx + 1u < cw) {
        auto blk = src.block_read<2, 1>(int2(bx, g.y));
        dst.write(blk.value<0, 0>(), uint2(bx, g.y));
        dst.write(blk.value<1, 0>(), uint2(bx + 1u, g.y));
        return;
    }
#endif
    dst.write(src.read(uint2(bx, g.y)), uint2(bx, g.y));
    if (bx + 1u < cw) {
        dst.write(src.read(uint2(bx + 1u, g.y)), uint2(bx + 1u, g.y));
    }
}

kernel void port_present_scale_2d(texture2d<float, access::sample> src [[texture(0)]], texture2d<float, access::write> dst [[texture(1)]], uint2 g [[thread_position_in_grid]]) {
    uint dw = dst.get_width(), dh = dst.get_height();
    if (g.x >= dw || g.y >= dh) return;
    float sw = float(max(src.get_width(), 1u));
    float sh = float(max(src.get_height(), 1u));
    float fw = float(dw), fh = float(dh);
    float scale = min(fw / sw, fh / sh);
    float rw = sw * scale;
    float rh = sh * scale;
    float ox = (fw - rw) * 0.5;
    float oy = (fh - rh) * 0.5;
    float px = (float(g.x) + 0.5) - ox;
    float py = (float(g.y) + 0.5) - oy;
    if (px < 0.0 || py < 0.0 || px >= rw || py >= rh) {
        dst.write(float4(0.0, 0.0, 0.0, 1.0), g);
        return;
    }
    constexpr sampler s(coord::normalized, address::clamp_to_edge, filter::linear);
    dst.write(src.sample(s, float2(px / rw, py / rh)), g);
}

kernel void port_diag_tex_scan_2d(
    texture2d<float, access::read> tex [[texture(0)]],
    device atomic_uint* out [[buffer(0)]],
    uint2 g [[thread_position_in_grid]])
{
    uint w = tex.get_width(), h = tex.get_height();
    if (g.x >= w || g.y >= h) return;
    float4 v = tex.read(g);
    if (g.x == (w >> 1) && g.y == (h >> 1)) {
        atomic_store_explicit(&out[16], as_type<uint>(v.x), memory_order_relaxed);
        atomic_store_explicit(&out[17], as_type<uint>(v.y), memory_order_relaxed);
        atomic_store_explicit(&out[18], as_type<uint>(v.z), memory_order_relaxed);
        atomic_store_explicit(&out[19], as_type<uint>(v.w), memory_order_relaxed);
    }
    if (g.x == ((w * 2u) / 3u) && g.y == ((h * 7u) / 8u)) {
        atomic_store_explicit(&out[20], as_type<uint>(v.x), memory_order_relaxed);
        atomic_store_explicit(&out[21], as_type<uint>(v.y), memory_order_relaxed);
        atomic_store_explicit(&out[22], as_type<uint>(v.z), memory_order_relaxed);
        atomic_store_explicit(&out[23], as_type<uint>(v.w), memory_order_relaxed);
    }
    bool nr = isnan(v.x), ng = isnan(v.y), nb = isnan(v.z), na = isnan(v.w);
    bool ir = isinf(v.x), ig = isinf(v.y), ib = isinf(v.z), ia = isinf(v.w);
    bool hr = !nr && !ir && abs(v.x) > 500.0;
    bool hg = !ng && !ig && abs(v.y) > 500.0;
    bool hb = !nb && !ib && abs(v.z) > 500.0;
    if (nr) atomic_fetch_add_explicit(&out[0], 1u, memory_order_relaxed);
    if (ng) atomic_fetch_add_explicit(&out[1], 1u, memory_order_relaxed);
    if (nb) atomic_fetch_add_explicit(&out[2], 1u, memory_order_relaxed);
    if (na) atomic_fetch_add_explicit(&out[3], 1u, memory_order_relaxed);
    if (ir) atomic_fetch_add_explicit(&out[4], 1u, memory_order_relaxed);
    if (ig) atomic_fetch_add_explicit(&out[5], 1u, memory_order_relaxed);
    if (ib) atomic_fetch_add_explicit(&out[6], 1u, memory_order_relaxed);
    if (ia) atomic_fetch_add_explicit(&out[7], 1u, memory_order_relaxed);
    if (hr) atomic_fetch_add_explicit(&out[8], 1u, memory_order_relaxed);
    if (hg) atomic_fetch_add_explicit(&out[9], 1u, memory_order_relaxed);
    if (hb) atomic_fetch_add_explicit(&out[10], 1u, memory_order_relaxed);
    if (nr || ng || nb || ir || ig || ib || hr || hg || hb) {
        if (atomic_load_explicit(&out[12], memory_order_relaxed) == 0xFFFFFFFFu) {
            uint expected = 0xFFFFFFFFu;
            if (atomic_compare_exchange_weak_explicit(&out[12], &expected, (g.y << 16) | g.x, memory_order_relaxed, memory_order_relaxed)) {
                atomic_store_explicit(&out[13], as_type<uint>(v.x), memory_order_relaxed);
                atomic_store_explicit(&out[14], as_type<uint>(v.y), memory_order_relaxed);
                atomic_store_explicit(&out[15], as_type<uint>(v.z), memory_order_relaxed);
            }
        }
    }
}

kernel void port_clamp_f16_inf_2d(
    texture2d<float, access::read_write> tex [[texture(0)]],
    constant float4& maxv [[buffer(0)]],
    uint2 g [[thread_position_in_grid]])
{
    uint bx = g.x << 1u, by = g.y << 1u;
    uint w = tex.get_width(), h = tex.get_height();
    if (bx >= w || by >= h) return;
    for (uint dy = 0u; dy < 2u; ++dy) {
        uint y = by + dy;
        if (y >= h) break;
        for (uint dx = 0u; dx < 2u; ++dx) {
            uint x = bx + dx;
            if (x >= w) break;
            float4 v = tex.read(uint2(x, y));
            if (isinf(v.x) || isinf(v.y) || isinf(v.z) || isinf(v.w)) {
                v.x = isinf(v.x) ? copysign(maxv.x, v.x) : v.x;
                v.y = isinf(v.y) ? copysign(maxv.y, v.y) : v.y;
                v.z = isinf(v.z) ? copysign(maxv.z, v.z) : v.z;
                v.w = isinf(v.w) ? copysign(maxv.w, v.w) : v.w;
                tex.write(v, uint2(x, y));
            }
        }
    }
}

// Metal 4.1 multipixel block_read<2, 1> variant of port_clamp_f16_inf_2d (same 2x2 grid).
kernel void port_clamp_f16_inf_2d_b2(
    texture2d<float, access::read_write> tex [[texture(0)]],
    constant float4& maxv [[buffer(0)]],
    uint2 g [[thread_position_in_grid]])
{
    uint bx = g.x << 1u, by = g.y << 1u;
    uint w = tex.get_width(), h = tex.get_height();
    if (bx >= w || by >= h) return;
    for (uint dy = 0u; dy < 2u; ++dy) {
        uint y = by + dy;
        if (y >= h) break;
#if __METAL_VERSION__ >= 410
        if (bx + 1u < w) {
            auto blk = tex.block_read<2, 1>(int2(bx, y));
            float4 v0 = blk.value<0, 0>();
            float4 v1 = blk.value<1, 0>();
            if (isinf(v0.x) || isinf(v0.y) || isinf(v0.z) || isinf(v0.w)) {
                v0.x = isinf(v0.x) ? copysign(maxv.x, v0.x) : v0.x;
                v0.y = isinf(v0.y) ? copysign(maxv.y, v0.y) : v0.y;
                v0.z = isinf(v0.z) ? copysign(maxv.z, v0.z) : v0.z;
                v0.w = isinf(v0.w) ? copysign(maxv.w, v0.w) : v0.w;
                tex.write(v0, uint2(bx, y));
            }
            if (isinf(v1.x) || isinf(v1.y) || isinf(v1.z) || isinf(v1.w)) {
                v1.x = isinf(v1.x) ? copysign(maxv.x, v1.x) : v1.x;
                v1.y = isinf(v1.y) ? copysign(maxv.y, v1.y) : v1.y;
                v1.z = isinf(v1.z) ? copysign(maxv.z, v1.z) : v1.z;
                v1.w = isinf(v1.w) ? copysign(maxv.w, v1.w) : v1.w;
                tex.write(v1, uint2(bx + 1u, y));
            }
            continue;
        }
#endif
        for (uint dx = 0u; dx < 2u; ++dx) {
            uint x = bx + dx;
            if (x >= w) break;
            float4 v = tex.read(uint2(x, y));
            if (isinf(v.x) || isinf(v.y) || isinf(v.z) || isinf(v.w)) {
                v.x = isinf(v.x) ? copysign(maxv.x, v.x) : v.x;
                v.y = isinf(v.y) ? copysign(maxv.y, v.y) : v.y;
                v.z = isinf(v.z) ? copysign(maxv.z, v.z) : v.z;
                v.w = isinf(v.w) ? copysign(maxv.w, v.w) : v.w;
                tex.write(v, uint2(x, y));
            }
        }
    }
}

// Metal 4.1 multipixel block_read<2, 1> + SIMD-group reduction + release-ordered atomic
// variant of port_diag_tex_scan_2d (2 horizontal pixels/thread).
inline void port_diag_store_release(device atomic_uint* dst, uint val) {
#if __METAL_VERSION__ >= 410
    atomic_store_explicit(dst, val, memory_order_release, mem_flags::mem_device);
#else
    atomic_store_explicit(dst, val, memory_order_relaxed);
#endif
}

kernel void port_diag_tex_scan_2d_b2(
    texture2d<float, access::read> tex [[texture(0)]],
    device atomic_uint* out [[buffer(0)]],
    uint2 g [[thread_position_in_grid]])
{
    uint w = tex.get_width(), h = tex.get_height();
    uint bx = g.x << 1u;
    uint c0 = 0u, c1 = 0u, c2 = 0u, c3 = 0u;
    uint c4 = 0u, c5 = 0u, c6 = 0u, c7 = 0u;
    uint c8 = 0u, c9 = 0u, c10 = 0u;
    if (bx < w && g.y < h) {
        bool has_p1 = (bx + 1u) < w;
        float4 p0, p1;
#if __METAL_VERSION__ >= 410
        if (has_p1) {
            auto blk = tex.block_read<2, 1>(int2(bx, g.y));
            p0 = blk.value<0, 0>();
            p1 = blk.value<1, 0>();
        } else {
            p0 = tex.read(uint2(bx, g.y));
            p1 = float4(0.0f);
        }
#else
        p0 = tex.read(uint2(bx, g.y));
        p1 = has_p1 ? tex.read(uint2(bx + 1u, g.y)) : float4(0.0f);
#endif
        for (uint lane = 0u; lane < (has_p1 ? 2u : 1u); ++lane) {
            uint px = bx + lane;
            float4 v = (lane == 0u) ? p0 : p1;
            if (px == (w >> 1) && g.y == (h >> 1)) {
                port_diag_store_release(&out[16], as_type<uint>(v.x));
                port_diag_store_release(&out[17], as_type<uint>(v.y));
                port_diag_store_release(&out[18], as_type<uint>(v.z));
                port_diag_store_release(&out[19], as_type<uint>(v.w));
            }
            if (px == ((w * 2u) / 3u) && g.y == ((h * 7u) / 8u)) {
                port_diag_store_release(&out[20], as_type<uint>(v.x));
                port_diag_store_release(&out[21], as_type<uint>(v.y));
                port_diag_store_release(&out[22], as_type<uint>(v.z));
                port_diag_store_release(&out[23], as_type<uint>(v.w));
            }
            bool nr = isnan(v.x), ng = isnan(v.y), nb = isnan(v.z), na = isnan(v.w);
            bool ir = isinf(v.x), ig = isinf(v.y), ib = isinf(v.z), ia = isinf(v.w);
            bool hr = !nr && !ir && abs(v.x) > 500.0;
            bool hg = !ng && !ig && abs(v.y) > 500.0;
            bool hb = !nb && !ib && abs(v.z) > 500.0;
            c0 += uint(nr); c1 += uint(ng); c2 += uint(nb); c3 += uint(na);
            c4 += uint(ir); c5 += uint(ig); c6 += uint(ib); c7 += uint(ia);
            c8 += uint(hr); c9 += uint(hg); c10 += uint(hb);
            if (nr || ng || nb || ir || ig || ib || hr || hg || hb) {
                if (atomic_load_explicit(&out[12], memory_order_relaxed) == 0xFFFFFFFFu) {
                    uint expected = 0xFFFFFFFFu;
                    if (atomic_compare_exchange_weak_explicit(&out[12], &expected, (g.y << 16) | px, memory_order_relaxed, memory_order_relaxed)) {
                        port_diag_store_release(&out[13], as_type<uint>(v.x));
                        port_diag_store_release(&out[14], as_type<uint>(v.y));
                        port_diag_store_release(&out[15], as_type<uint>(v.z));
                    }
                }
            }
        }
    }
    uint s0 = simd_sum(c0), s1 = simd_sum(c1), s2 = simd_sum(c2), s3 = simd_sum(c3);
    uint s4 = simd_sum(c4), s5 = simd_sum(c5), s6 = simd_sum(c6), s7 = simd_sum(c7);
    uint s8 = simd_sum(c8), s9 = simd_sum(c9), s10 = simd_sum(c10);
    if (simd_is_first()) {
        if (s0 != 0u) atomic_fetch_add_explicit(&out[0], s0, memory_order_relaxed);
        if (s1 != 0u) atomic_fetch_add_explicit(&out[1], s1, memory_order_relaxed);
        if (s2 != 0u) atomic_fetch_add_explicit(&out[2], s2, memory_order_relaxed);
        if (s3 != 0u) atomic_fetch_add_explicit(&out[3], s3, memory_order_relaxed);
        if (s4 != 0u) atomic_fetch_add_explicit(&out[4], s4, memory_order_relaxed);
        if (s5 != 0u) atomic_fetch_add_explicit(&out[5], s5, memory_order_relaxed);
        if (s6 != 0u) atomic_fetch_add_explicit(&out[6], s6, memory_order_relaxed);
        if (s7 != 0u) atomic_fetch_add_explicit(&out[7], s7, memory_order_relaxed);
        if (s8 != 0u) atomic_fetch_add_explicit(&out[8], s8, memory_order_relaxed);
        if (s9 != 0u) atomic_fetch_add_explicit(&out[9], s9, memory_order_relaxed);
        if (s10 != 0u) atomic_fetch_add_explicit(&out[10], s10, memory_order_relaxed);
    }
}

"#;

/// The typed texture clear kernels (1-pixel/thread + 2x2-pixel/thread `*_t4` variants),
/// written out (no MSL macros: template commas break preprocessor argument lists).
pub fn source() -> String {
    let mut s = SRC_HEAD.to_string();
    s.push_str(include_str!("image_handoff.metal"));
    s.push_str(include_str!("image_store.metal"));
    s.push_str(include_str!("taau.metal"));
    s.push_str(include_str!("framegen.metal"));
    s.push_str(
        "constant uint pf_static_sample_mask [[function_constant(0)]];\n\
         struct PFStaticSampleMaskOut { uint coverage [[sample_mask]]; };\n\
         fragment PFStaticSampleMaskOut port_static_sample_mask_fs_v1() {\n\
             return PFStaticSampleMaskOut{ pf_static_sample_mask };\n\
         }\n",
    );
    for (cls, t, val) in [("f", "float", "p.f"), ("u", "uint", "p.u"), ("i", "int", "as_type<int4>(p.u)")] {
        for (name, tex, coord) in [
            ("1d", "texture1d", "x"),
            ("1da", "texture1d_array", "x, z"),
            ("2d", "texture2d", "uint2(x, y)"),
            ("2da", "texture2d_array", "uint2(x, y), z"),
            ("3d", "texture3d", "uint3(x, y, z)"),
        ] {
            s += &format!(
                "kernel void port_clear_{name}_{cls}({tex}<{t}, access::write> tex [[texture(0)]], constant TexParams& p [[buffer(0)]], uint3 g [[thread_position_in_grid]]) {{\n    if (g.x >= p.w || g.y >= p.h || g.z >= p.d) return;\n    uint x = g.x + p.x0, y = g.y + p.y0, z = g.z + p.z0;\n    tex.write({val}, {coord});\n}}\n"
            );
        }
        s += &format!(
            "kernel void port_clear_2d_{cls}_t4(texture2d<{t}, access::write> tex [[texture(0)]], constant TexParams& p [[buffer(0)]], uint3 g [[thread_position_in_grid]]) {{\n    uint bx = g.x << 1u, by = g.y << 1u;\n    if (bx >= p.w || by >= p.h || g.z >= p.d) return;\n    auto v = {val};\n    uint x0 = bx + p.x0, y0 = by + p.y0;\n    tex.write(v, uint2(x0, y0));\n    bool rx = (bx + 1u) < p.w, ry = (by + 1u) < p.h;\n    if (rx) tex.write(v, uint2(x0 + 1u, y0));\n    if (ry) tex.write(v, uint2(x0, y0 + 1u));\n    if (rx && ry) tex.write(v, uint2(x0 + 1u, y0 + 1u));\n}}\n"
        );
        s += &format!(
            "kernel void port_clear_2da_{cls}_t4(texture2d_array<{t}, access::write> tex [[texture(0)]], constant TexParams& p [[buffer(0)]], uint3 g [[thread_position_in_grid]]) {{\n    uint bx = g.x << 1u, by = g.y << 1u;\n    if (bx >= p.w || by >= p.h || g.z >= p.d) return;\n    auto v = {val};\n    uint x0 = bx + p.x0, y0 = by + p.y0, z = g.z + p.z0;\n    tex.write(v, uint2(x0, y0), z);\n    bool rx = (bx + 1u) < p.w, ry = (by + 1u) < p.h;\n    if (rx) tex.write(v, uint2(x0 + 1u, y0), z);\n    if (ry) tex.write(v, uint2(x0, y0 + 1u), z);\n    if (rx && ry) tex.write(v, uint2(x0 + 1u, y0 + 1u), z);\n}}\n"
        );
    }
    s
}

/// Offline utility library shared by the exporter and the cache-only player.
/// Keep on-demand source compilation scoped to the kernels actually in use.
pub fn bundled_source() -> String {
    let mut src = source();
    src.push_str(crate::rt::kernels::SOURCE);
    src.push_str(super::indirect::SRC);
    src.push_str(super::indirect_icb::SRC);
    src.push_str(crate::mesh::MESH_ICB_SRC);
    src
}

pub type MtlComputePso = ProtocolObject<dyn MTLComputePipelineState>;
pub type MtlRenderPso = ProtocolObject<dyn MTLRenderPipelineState>;
pub type MtlDepthStencil = ProtocolObject<dyn MTLDepthStencilState>;

struct Kernels {
    lib: Result<Retained<ProtocolObject<dyn MTLLibrary>>, String>,
    compute: std::sync::Mutex<HashMap<String, Retained<MtlComputePso>>>,
    handoff: OnceLock<Result<Option<[Retained<MtlComputePso>; 2]>, String>>,
    tiles: OnceLock<Result<Option<Retained<MtlComputePso>>, String>>,
    fast_compute: std::sync::Mutex<HashMap<String, Retained<MtlComputePso>>>,
    rtv_pso: std::sync::Mutex<HashMap<(usize, usize), Retained<MtlRenderPso>>>,
    dsv_pso: std::sync::Mutex<HashMap<(usize, usize), Retained<MtlRenderPso>>>,
    dsv_dss: std::sync::Mutex<HashMap<(bool, bool), Retained<MtlDepthStencil>>>,
}
unsafe impl Send for Kernels {}
unsafe impl Sync for Kernels {}

fn default_tg(name: &str) -> [u32; 3] {
    if name == "port_fill" || name == "port_fill_v4" || name == "port_resolve_binary_occl" {
        [64, 1, 1]
    } else if name.ends_with("_t4")
        || name == "port_clamp_f16_inf_2d"
        || name == "port_clamp_f16_inf_2d_b2"
    {
        [16, 8, 1]
    } else {
        [8, 8, 1]
    }
}

fn fast_tg(name: &str) -> [u32; 3] {
    if name == "port_fill" || name == "port_fill_v4" || name == "port_resolve_binary_occl" {
        [256, 1, 1]
    } else if name.ends_with("_t4")
        || name == "port_clamp_f16_inf_2d"
        || name == "port_clamp_f16_inf_2d_b2"
    {
        [16, 8, 1]
    } else if name == "port_upscale_2d_f"
        || name.starts_with("port_clear_2d_")
        || name == "port_present_copy_2d"
        || name == "port_present_copy_2d_b2"
        || name == "port_ffx_gen_reactive_2d"
        || name == "port_ffx_gen_reactive_2d_b2"
    {
        [16, 16, 1]
    } else {
        [8, 8, 1]
    }
}

fn standard_kernel_names() -> Vec<String> {
    let mut names = vec![
        "port_fill".to_string(),
        "port_fill_v4".to_string(),
        "port_resolve_binary_occl".to_string(),
        "port_upscale_2d_f".to_string(),
        "port_ffx_gen_reactive_2d".to_string(),
        "port_ffx_gen_reactive_2d_b2".to_string(),
        "port_present_copy_2d".to_string(),
        "port_present_copy_2d_b2".to_string(),
        "port_present_scale_2d".to_string(),
        "port_diag_tex_scan_2d".to_string(),
        "port_diag_tex_scan_2d_b2".to_string(),
        "port_clamp_f16_inf_2d".to_string(),
        "port_clamp_f16_inf_2d_b2".to_string(),
    ];
    for t in ["1d", "1da", "2d", "2da", "3d"] {
        for c in ["f", "u", "i"] {
            names.push(format!("port_clear_{t}_{c}"));
        }
    }
    for t in ["2d", "2da"] {
        for c in ["f", "u", "i"] {
            names.push(format!("port_clear_{t}_{c}_t4"));
        }
    }
    names.sort_unstable();
    names
}

fn kernels() -> &'static Kernels {
    static K: OnceLock<Kernels> = OnceLock::new();
    K.get_or_init(|| {
        let lib = (|| -> Result<Retained<ProtocolObject<dyn MTLLibrary>>, String> {
            if let Some(file) = dxil_metal::pso_cache::utility_library_path() {
                let d = super::device().ok_or("no device")?;
                dxil_metal::pso_cache::library_from_file(&d.dev, &file)
                    .map_err(|e| e.to_string())
            } else {
                super::pipeline::library_from_source("clear kernels", &source())
            }
        })();
        Kernels {
            lib,
            compute: std::sync::Mutex::new(HashMap::new()),
            handoff: OnceLock::new(),
            tiles: OnceLock::new(),
            fast_compute: std::sync::Mutex::new(HashMap::new()),
            rtv_pso: std::sync::Mutex::new(HashMap::new()),
            dsv_pso: std::sync::Mutex::new(HashMap::new()),
            dsv_dss: std::sync::Mutex::new(HashMap::new()),
        }
    })
}

/// Shared utility `MTLLibrary` (precompiled `utilities*.metallib` when bundled,
/// or compiled once from [`source`]).
pub(super) fn utility_library() -> Result<&'static ProtocolObject<dyn MTLLibrary>, String> {
    kernels().lib.as_deref().map_err(Clone::clone)
}

/// Depth/stencil-only fragment helper applying a static `SampleMask` when a
/// graphics, geometry, tessellation or mesh PSO has no guest pixel shader.
/// Fails closed if an older precompiled utility library omits the entry.
pub(crate) fn static_sample_mask_fragment(
    mask: u32,
) -> Result<Retained<objc2_metal::MTL4FunctionDescriptor>, String> {
    const NAME: &str = "port_static_sample_mask_fs_v1";
    let lib = utility_library()?;
    if dxil_metal::pso_cache::utility_library_path().is_some()
        && !lib
            .functionNames()
            .containsObject(&objc2_foundation::NSString::from_str(NAME))
    {
        return Err(
            "bundled utility library lacks port_static_sample_mask_fs_v1 for null-PS partial sample mask"
                .into(),
        );
    }
    let base = super::pipeline::function_descriptor(lib, NAME);
    let vals = objc2_metal::MTLFunctionConstantValues::new();
    let ptr = std::ptr::NonNull::from(&mask).cast::<std::ffi::c_void>();
    unsafe {
        vals.setConstantValue_type_withName(
            ptr,
            objc2_metal::MTLDataType::UInt,
            &objc2_foundation::NSString::from_str("pf_static_sample_mask"),
        );
    }
    let spec = objc2_metal::MTL4SpecializedFunctionDescriptor::new();
    spec.setFunctionDescriptor(Some(&base));
    spec.setConstantValues(Some(&vals));
    Ok(Retained::into_super(spec))
}

/// Older bundles still support ordinary dispatches and any existing
/// unconditional handoffs. Never compile a replacement for a missing entry.
pub(super) fn store_kernel() -> Result<Option<&'static MtlComputePso>, String> {
    const NAME: &str = "port_check_image_store_v1";
    static PSO: OnceLock<Result<Option<Retained<MtlComputePso>>, String>> = OnceLock::new();
    PSO.get_or_init(|| {
        let lib = kernels().lib.as_ref().map_err(Clone::clone)?;
        if dxil_metal::pso_cache::utility_library_path().is_some()
            && !lib.functionNames().containsObject(&objc2_foundation::NSString::from_str(NAME))
        {
            return Ok(None);
        }
        super::pipeline::compute_pipeline_from_function(lib, NAME).map(Some)
    }).as_ref().map(Option::as_deref).map_err(Clone::clone)
}

/// Legacy sealed libraries can lack both entries. In that case keep all
/// ordinary operations available and decline the optional handoff proof.
pub(super) fn handoff_kernels() -> Result<Option<&'static [Retained<MtlComputePso>; 2]>, String> {
    let k = kernels();
    k.handoff.get_or_init(|| {
        let lib = k.lib.as_ref().map_err(Clone::clone)?;
        let names = lib.functionNames();
        let entries = ["port_check_image_origin_v1", "port_discard_image_2d_v1"];
        if dxil_metal::pso_cache::utility_library_path().is_some()
            && entries.iter().all(|n| !names.containsObject(&objc2_foundation::NSString::from_str(n)))
        {
            return Ok(None);
        }
        let [origin, discard] = entries.map(|n| super::pipeline::compute_pipeline_from_function(lib, n));
        Ok(Some([origin?, discard?]))
    }).as_ref().map(Option::as_ref).map_err(Clone::clone)
}

/// Earlier bundles may have only the direct handoff pair. Keep those
/// usable, and never substitute a locally compiled checker for a missing
/// sealed entry.
pub(super) fn tile_kernel() -> Result<Option<&'static MtlComputePso>, String> {
    optional_tile_kernel("port_check_image_tiles_v1", &kernels().tiles)
}

/// Optional even in a bundle with the original mandatory tile checker.
pub(super) fn pair_kernel() -> Result<Option<&'static MtlComputePso>, String> {
    static PAIR: OnceLock<Result<Option<Retained<MtlComputePso>>, String>> = OnceLock::new();
    optional_tile_kernel("port_check_image_pair_v1", &PAIR)
}

fn optional_tile_kernel(
    name: &'static str,
    slot: &'static OnceLock<Result<Option<Retained<MtlComputePso>>, String>>,
) -> Result<Option<&'static MtlComputePso>, String> {
    slot.get_or_init(|| {
        let lib = kernels().lib.as_ref().map_err(Clone::clone)?;
        if dxil_metal::pso_cache::utility_library_path().is_some()
            && !lib
                .functionNames()
                .containsObject(&objc2_foundation::NSString::from_str(name))
        {
            return Ok(None);
        }
        handoff_kernels()?.ok_or("tile checker requires the image handoff kernels")?;
        super::pipeline::compute_pipeline_from_function(lib, name).map(Some)
    })
    .as_ref()
    .map(Option::as_deref)
    .map_err(Clone::clone)
}

/// Capture or verify the ordinary and pinned clear descriptors, then the
/// dispatch descriptors present in the bundled DXR and indirect utility sets.
pub fn prewarm_compute_variants() -> Result<usize, String> {
    let names = standard_kernel_names();
    for name in &names {
        let _ = kernel(name)?;
        kernel_for_dispatch(name, true)?;
    }
    // DXR and indirect compute each use their normal dispatch descriptors.
    // Indirect render expanders also require the live formats and sample count.
    Ok(names.len() * 2
        + usize::from(store_kernel()?.is_some())
        + handoff_kernels()?.map_or(0, |p| p.len())
        + usize::from(tile_kernel()?.is_some())
        + usize::from(pair_kernel()?.is_some())
        + crate::rt::kernels::prewarm_bundled()?
        + super::indirect::utility::prewarm_compute()?
        + super::taau::prewarm_kernels()?
        + super::framegen::prewarm_kernels()?)
}

/// A clear kernel by name (`port_fill`, `port_clear_<2d|2da|1d|1da|3d>_<f|u|i>`),
/// compiled lazily on first use.
pub fn kernel(name: &str) -> Result<Retained<MtlComputePso>, String> {
    let k = kernels();
    if let Some(p) = k.compute.lock().unwrap().get(name).cloned() {
        return Ok(p);
    }
    let lib = k.lib.as_ref().map_err(Clone::clone)?;
    let p = super::pipeline::compute_pipeline_from_function(lib, name)
        .map_err(|e| format!("no clear kernel {name}: {e}"))?;
    Ok(k.compute.lock().unwrap().entry(name.to_string()).or_insert(p).clone())
}

/// Returns `(pso, threads_per_threadgroup)` for `name`, using threadgroup-pinned
/// SIMD32-multiple PSOs (`[16,16,1]` for 2D clear/upscale/present/reactive, `[256,1,1]` for buffer fill)
/// when `fast` (`AW2_FAST_BIND_PSO=1`) is enabled.
pub fn kernel_for_dispatch(name: &str, fast: bool) -> Result<(Retained<MtlComputePso>, [u32; 3]), String> {
    if !fast {
        return kernel(name).map(|p| (p, default_tg(name)));
    }
    let k = kernels();
    let tg = fast_tg(name);
    if let Some(p) = k.fast_compute.lock().unwrap().get(name).cloned() {
        return Ok((p, tg));
    }
    let lib = k.lib.as_ref().map_err(Clone::clone)?;
    let p = super::pipeline::compute_pipeline_from_function_tg(lib, name, Some(tg))?;
    k.fast_compute.lock().unwrap().insert(name.to_string(), p.clone());
    Ok((p, tg))
}

/// Cached render pipeline for `ClearRenderTargetView` with rects.
pub fn rtv_rect_pipeline(fmt: MTLPixelFormat, samples: usize) -> Result<Retained<MtlRenderPso>, String> {
    let k = kernels();
    let lib = k.lib.as_ref().map_err(|e| e.clone())?;
    let key = (fmt.0, samples.max(1));
    let cached = k.rtv_pso.lock().unwrap().get(&key).cloned();
    if let Some(p) = cached {
        return Ok(p);
    }
    let fs_name = match format::TABLE.iter().find(|f| f.mtl == fmt && f.num != Num::Typeless).map(|f| f.num) {
        Some(Num::Uint) => "port_rect_clear_fs_u",
        Some(Num::Sint) => "port_rect_clear_fs_i",
        _ => "port_rect_clear_fs_f",
    };
    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&super::pipeline::function_descriptor(lib, "port_rect_clear_vs")));
    desc.setFragmentFunctionDescriptor(Some(&super::pipeline::function_descriptor(lib, fs_name)));
    unsafe { desc.setRasterSampleCount(samples.max(1)) };
    desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
    let ca = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    ca.setPixelFormat(fmt);
    let pso = super::pipeline::pso_cache()?.render_pipeline(None, &desc).map_err(|e| format!("rtv rect clear PSO ({fmt:?}): {e}"))?;
    k.rtv_pso.lock().unwrap().insert(key, pso.clone());
    Ok(pso)
}

/// Cached render pipeline and depth-stencil state for `ClearDepthStencilView` with rects.
pub fn dsv_rect_pipeline(fmt: MTLPixelFormat, samples: usize, clear_depth: bool, clear_stencil: bool) -> Result<(Retained<MtlRenderPso>, Retained<MtlDepthStencil>), String> {
    let k = kernels();
    let lib = k.lib.as_ref().map_err(|e| e.clone())?;
    let d = super::device().ok_or("no device")?;
    let pso_key = (fmt.0, samples.max(1));
    let cached_pso = k.dsv_pso.lock().unwrap().get(&pso_key).cloned();
    let pso = if let Some(p) = cached_pso {
        p
    } else {
        let desc = MTL4RenderPipelineDescriptor::new();
        desc.setVertexFunctionDescriptor(Some(&super::pipeline::function_descriptor(lib, "port_rect_clear_vs")));
        unsafe { desc.setRasterSampleCount(samples.max(1)) };
        desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
        let p = super::pipeline::pso_cache()?.render_pipeline(None, &desc).map_err(|e| format!("dsv rect clear PSO ({fmt:?}): {e}"))?;
        k.dsv_pso.lock().unwrap().insert(pso_key, p.clone());
        p
    };
    let dss_key = (clear_depth, clear_stencil);
    let cached_dss = k.dsv_dss.lock().unwrap().get(&dss_key).cloned();
    let dss = if let Some(s) = cached_dss {
        s
    } else {
        let desc = MTLDepthStencilDescriptor::new();
        if clear_depth {
            desc.setDepthCompareFunction(MTLCompareFunction::Always);
            desc.setDepthWriteEnabled(true);
        } else {
            desc.setDepthCompareFunction(MTLCompareFunction::Always);
            desc.setDepthWriteEnabled(false);
        }
        if clear_stencil {
            let st = MTLStencilDescriptor::new();
            st.setStencilCompareFunction(MTLCompareFunction::Always);
            st.setDepthStencilPassOperation(MTLStencilOperation::Replace);
            st.setDepthFailureOperation(MTLStencilOperation::Replace);
            st.setStencilFailureOperation(MTLStencilOperation::Replace);
            st.setReadMask(0xff);
            st.setWriteMask(0xff);
            desc.setFrontFaceStencil(Some(&st));
            desc.setBackFaceStencil(Some(&st));
        }
        let s = d.dev.newDepthStencilStateWithDescriptor(&desc).ok_or("dsv rect clear depth-stencil state")?;
        k.dsv_dss.lock().unwrap().insert(dss_key, s.clone());
        s
    };
    Ok((pso, dss))
}

/// Kernel name suffix for a texture view type.
pub fn texture_kind(ty: MTLTextureType) -> Option<&'static str> {
    Some(match ty {
        MTLTextureType::Type1D => "1d",
        MTLTextureType::Type1DArray => "1da",
        MTLTextureType::Type2D => "2d",
        MTLTextureType::Type2DArray => "2da",
        MTLTextureType::Type3D => "3d",
        _ => return None,
    })
}

pub fn class_suffix(c: Class) -> &'static str {
    match c {
        Class::Float => "f",
        Class::Uint => "u",
        Class::Sint => "i",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn element_encoding() {
        // R32_UINT (42), R32_FLOAT (41), R16G16_UNORM (35), R8G8B8A8_UNORM (28).
        assert_eq!(encode_element(42, ClearValue::Uint([7, 0, 0, 0])), Some(7u32.to_le_bytes().to_vec()));
        assert_eq!(encode_element(41, ClearValue::Float([1.5, 0.0, 0.0, 0.0])), Some(1.5f32.to_bits().to_le_bytes().to_vec()));
        assert_eq!(encode_element(35, ClearValue::Float([1.0, 0.0, 0.0, 0.0])), Some(vec![0xff, 0xff, 0, 0]));
        assert_eq!(encode_element(28, ClearValue::Uint([0x1ff, 2, 3, 4])), Some(vec![0xff, 2, 3, 4]));
        assert_eq!(dword_pattern(&[1, 2]), Some(([0x0201_0201, 0, 0, 0], 1)));
        assert_eq!(dword_pattern(&[1, 0, 0, 0, 2, 0, 0, 0]), Some(([1, 2, 0, 0], 2)));
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f16_to_f32(0x3c00), 1.0);

        // Packed R11G11B10_FLOAT (26): 1.0 = 0x3c0 (f11) / 0x1e0 (f10), 2.0 = 0x400 / 0x200.
        assert_eq!(f11_to_f32(0), 0.0);
        assert_eq!(f11_to_f32(0x3c0), 1.0);
        assert_eq!(f11_to_f32(0x7bf), 65024.0);
        assert!(f11_to_f32(0x7c0).is_infinite());
        assert!(f11_to_f32(0x7e0).is_nan());
        assert_ne!(f11_to_f32(0x7e1).to_bits(), f11_to_f32(0x7e2).to_bits());
        assert_eq!(f10_to_f32(0), 0.0);
        assert_eq!(f10_to_f32(0x1e0), 1.0);
        assert_eq!(f10_to_f32(0x3df), 64512.0);
        assert!(f10_to_f32(0x3e0).is_infinite());
        assert_ne!(f10_to_f32(0x3f1).to_bits(), f10_to_f32(0x3f2).to_bits());
        assert_ne!(f16_to_f32(0x7e01).to_bits(), f16_to_f32(0x7e02).to_bits());
        // Distinct NaN payloads select the raw bit-preserving texture clear path.
        assert_eq!(raw_texture_uint_clear_element(26, ClearValue::Uint([0x3c0, 0x400, 0x1e0, 0])), None);
        assert_eq!(raw_texture_uint_clear_element(26, ClearValue::Uint([0x7c0, 0x7c0, 0x3e0, 0])), None);
        let nan_a = raw_texture_uint_clear_element(26, ClearValue::Uint([0x7e1, 0x7c1, 0x3e1, 0])).unwrap();
        let nan_b = raw_texture_uint_clear_element(26, ClearValue::Uint([0x7e2, 0x7ff, 0x3f2, 0])).unwrap();
        assert_eq!(nan_a, (0x7e1u32 | (0x7c1 << 11) | (0x3e1 << 22)).to_le_bytes().to_vec());
        assert_eq!(nan_b, (0x7e2u32 | (0x7ff << 11) | (0x3f2 << 22)).to_le_bytes().to_vec());
        assert_ne!(nan_a, nan_b);
        assert!(raw_texture_uint_clear_element(10, ClearValue::Uint([0x7e01, 0, 0, 0])).is_some()); // RGBA16_FLOAT
        assert!(raw_texture_uint_clear_element(41, ClearValue::Uint([0x7fc0_0001, 0, 0, 0])).is_some()); // R32_FLOAT
        assert!(raw_texture_uint_clear_element(26, ClearValue::Float([f32::NAN; 4])).is_none());
        assert_eq!(f32_to_ufloat(1.0, 6), 0x3c0);
        assert_eq!(f32_to_ufloat(1.0, 5), 0x1e0);
        // Non-exact normal and subnormal values must truncate toward zero per D3D float conversion rules.
        assert_eq!(f32_to_ufloat(1.01, 6), 0x3c0);
        assert_eq!(f32_to_ufloat(1.9999, 6), 0x3ff);
        assert_eq!(f32_to_ufloat(1.02, 5), 0x1e0);
        assert_eq!(f32_to_ufloat(1.9999, 5), 0x1ff);
        assert_eq!(f32_to_ufloat(0.9 * 2f32.powi(-20), 6), 0);
        assert_eq!(f32_to_ufloat(1.9 * 2f32.powi(-20), 6), 1);
        assert_eq!(f32_to_ufloat(0.9 * 2f32.powi(-19), 5), 0);
        assert_eq!(f32_to_ufloat(1.9 * 2f32.powi(-19), 5), 1);
        assert_eq!(f32_to_ufloat(-5.0, 6), 0);
        assert_eq!(f32_to_ufloat(65024.0, 6), 0x7bf);
        assert_eq!(f32_to_ufloat(70000.0, 6), 0x7bf);
        assert_eq!(f32_to_ufloat(64512.0, 5), 0x3df);
        assert_eq!(f32_to_ufloat(f32::INFINITY, 6), 0x7c0);
        assert_eq!(
            encode_element(26, ClearValue::Uint([0x3c0 | 0x8000, 0x400, 0x1e0 | 0x400, 99])),
            Some((0x3c0u32 | (0x400 << 11) | (0x1e0 << 22)).to_le_bytes().to_vec())
        );
        assert_eq!(
            encode_element(26, ClearValue::Float([1.0, 2.0, 1.0, 0.0])),
            Some((0x3c0u32 | (0x400 << 11) | (0x1e0 << 22)).to_le_bytes().to_vec())
        );
        // Packed R10G10B10A2_UNORM (24): A uses low 2 bits.
        assert_eq!(
            encode_element(24, ClearValue::Uint([0x3ff, 0x200, 0x100, 0x7])),
            Some((0x3ffu32 | (0x200 << 10) | (0x100 << 20) | (0x3 << 30)).to_le_bytes().to_vec())
        );
        assert_eq!(
            encode_element(24, ClearValue::Float([1.0, 0.0, 0.0, 1.0])),
            Some((0x3ffu32 | (0x3 << 30)).to_le_bytes().to_vec())
        );
        // Packed R10G10B10A2_UINT (25).
        assert_eq!(
            encode_element(25, ClearValue::Uint([5, 10, 20, 2])),
            Some((5u32 | (10 << 10) | (20 << 20) | (2 << 30)).to_le_bytes().to_vec())
        );
    }

    #[test]
    fn texture_values() {
        // R8G8B8A8_UNORM uint clear: bit-precise 0xff -> 1.0.
        let (c, _, f) = texture_value(28, ClearValue::Uint([0xff, 0, 0x80, 0])).unwrap();
        assert_eq!(c, Class::Float);
        assert_eq!(f[0], 1.0);
        assert!((f[2] - 128.0 / 255.0).abs() < 1e-6);
        assert_eq!(texture_value(42, ClearValue::Float([3.7, 0.0, 0.0, 0.0])).unwrap().1[0], 3);

        // R11G11B10_FLOAT (26) bit-precise uint clear: zero, 1.0/2.0/0.5, subnormal, +Inf.
        let (c, _, f) = texture_value(26, ClearValue::Uint([0, 0, 0, 0])).unwrap();
        assert_eq!((c, f), (Class::Float, [0.0, 0.0, 0.0, 1.0]));
        let (c, _, f) = texture_value(26, ClearValue::Uint([0x3c0 | 0x800, 0x400, 0x1c0 | 0x400, 0])).unwrap();
        assert_eq!((c, f), (Class::Float, [1.0, 2.0, 0.5, 1.0]));
        let (_, _, f_sub) = texture_value(26, ClearValue::Uint([1, 2, 1, 0])).unwrap();
        assert_eq!(f_sub[0], 2f32.powi(-20));
        assert_eq!(f_sub[1], 2f32.powi(-19));
        assert_eq!(f_sub[2], 2f32.powi(-19));

        // R10G10B10A2_UNORM (24) bit-precise uint clear: alpha uses 2-bit divisor 3.0.
        let (_, _, f10) = texture_value(24, ClearValue::Uint([0x3ff, 0, 0x1ff, 3])).unwrap();
        assert_eq!(f10[0], 1.0);
        assert_eq!(f10[1], 0.0);
        assert!((f10[2] - 511.0 / 1023.0).abs() < 1e-6);
        assert_eq!(f10[3], 1.0);
        let (_, _, f10_a1) = texture_value(24, ClearValue::Uint([0, 0, 0, 1])).unwrap();
        assert!((f10_a1[3] - 1.0 / 3.0).abs() < 1e-6);

        // B5G6R5_UNORM (85) and B5G5R5A1_UNORM (86).
        let (_, _, f565) = texture_value(85, ClearValue::Uint([31, 63, 0, 0])).unwrap();
        assert_eq!(f565, [1.0, 1.0, 0.0, 1.0]);
        let (_, _, f5551) = texture_value(86, ClearValue::Uint([31, 0, 31, 1])).unwrap();
        assert_eq!(f5551, [1.0, 0.0, 1.0, 1.0]);
    }

    /// Runs `port_clear_2d_f` on `RG11B10Float` and `RGB10A2Unorm` textures with bit-precise
    /// `ClearValue::Uint` patterns and verifies exact packed 32-bit texel bits on GPU readback.
    #[test]
    fn packed_uint_clear_roundtrips_bits_on_gpu() {
        let Some(d) = super::super::device() else { return };
        let opts = MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked;
        let mk_tex = |pf: MTLPixelFormat| {
            let td = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    pf, 4, 4, false,
                )
            };
            td.setUsage(MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderRead);
            td.setStorageMode(MTLStorageMode::Shared);
            td.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
            d.dev.newTextureWithDescriptor(&td).unwrap()
        };
        let tex_11 = mk_tex(MTLPixelFormat::RG11B10Float);
        let tex_10 = mk_tex(MTLPixelFormat::RGB10A2Unorm);

        // R=0x3d0 (1.25), G=0x408 (2.25), B=0x1c8 (0.625) in R11G11B10_FLOAT.
        let r11 = 0x3d0u32;
        let g11 = 0x408u32;
        let b10 = 0x1c8u32;
        let (c11, _, f11) = texture_value(26, ClearValue::Uint([r11, g11, b10, 0])).unwrap();
        assert_eq!(c11, Class::Float);
        let tp11 = TexParams { f: f11, x0: 0, y0: 0, z0: 0, w: 4, h: 4, d: 1, ..Default::default() };
        let pb11 = unsafe {
            d.dev.newBufferWithBytes_length_options(
                std::ptr::NonNull::new(&tp11 as *const _ as *mut _).unwrap(),
                64,
                opts,
            )
        }
        .unwrap();

        // R=1023, G=512, B=256, A=2 in R10G10B10A2_UNORM.
        let (c10, _, f10) = texture_value(24, ClearValue::Uint([1023, 512, 256, 2])).unwrap();
        assert_eq!(c10, Class::Float);
        let tp10 = TexParams { f: f10, x0: 0, y0: 0, z0: 0, w: 4, h: 4, d: 1, ..Default::default() };
        let pb10 = unsafe {
            d.dev.newBufferWithBytes_length_options(
                std::ptr::NonNull::new(&tp10 as *const _ as *mut _).unwrap(),
                64,
                opts,
            )
        }
        .unwrap();

        let rsd = MTLResidencySetDescriptor::new();
        let rs = d.dev.newResidencySetWithDescriptor_error(&rsd).unwrap();
        for a in [
            ProtocolObject::from_ref(&*tex_11),
            ProtocolObject::from_ref(&*tex_10),
            ProtocolObject::from_ref(&*pb11),
            ProtocolObject::from_ref(&*pb10),
        ] {
            rs.addAllocation(a);
        }
        rs.commit();

        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setMaxBufferBindCount(1);
        atd.setMaxTextureBindCount(1);
        let table = d.dev.newArgumentTableWithDescriptor_error(&atd).unwrap();

        let q = d.dev.newMTL4CommandQueue().unwrap();
        q.addResidencySet(&rs);
        let alloc = d.dev.newCommandAllocator().unwrap();
        let cmd = d.dev.newCommandBuffer().unwrap();
        cmd.beginCommandBufferWithAllocator(&alloc);
        let e = cmd.computeCommandEncoder().unwrap();
        unsafe {
            let p_c2f = kernel("port_clear_2d_f").unwrap();
            e.setComputePipelineState(&p_c2f);
            table.setAddress_atIndex(pb11.gpuAddress(), 0);
            table.setTexture_atIndex(tex_11.gpuResourceID(), 0);
            e.setArgumentTable(Some(&table));
            e.dispatchThreads_threadsPerThreadgroup(
                MTLSize { width: 4, height: 4, depth: 1 },
                MTLSize { width: 4, height: 4, depth: 1 },
            );
            table.setAddress_atIndex(pb10.gpuAddress(), 0);
            table.setTexture_atIndex(tex_10.gpuResourceID(), 0);
            e.setArgumentTable(Some(&table));
            e.dispatchThreads_threadsPerThreadgroup(
                MTLSize { width: 4, height: 4, depth: 1 },
                MTLSize { width: 4, height: 4, depth: 1 },
            );
        }
        e.endEncoding();
        cmd.endCommandBuffer();
        let ev = d.dev.newSharedEvent().unwrap();
        let mut cbs = [std::ptr::NonNull::from(&*cmd)];
        unsafe { q.commit_count(std::ptr::NonNull::new(cbs.as_mut_ptr()).unwrap(), 1) };
        q.signalEvent_value(ProtocolObject::from_ref(&*ev), 1);
        assert!(ev.waitUntilSignaledValue_timeoutMS(1, 5000));

        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize { width: 4, height: 4, depth: 1 },
        };
        let mut px11 = [0u32; 16];
        let mut px10 = [0u32; 16];
        unsafe {
            tex_11.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::new(px11.as_mut_ptr() as *mut _).unwrap(),
                16,
                region,
                0,
            );
            tex_10.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::new(px10.as_mut_ptr() as *mut _).unwrap(),
                16,
                region,
                0,
            );
        }
        let expected_11 = r11 | (g11 << 11) | (b10 << 22);
        let expected_10 = 1023u32 | (512 << 10) | (256 << 20) | (2 << 30);
        assert!(px11.iter().all(|&p| p == expected_11), "RG11B10Float bits: got {:#x}, want {:#x}", px11[0], expected_11);
        assert!(px10.iter().all(|&p| p == expected_10), "RGB10A2Unorm bits: got {:#x}, want {:#x}", px10[0], expected_10);

        // End-to-end CommandList::clear_uav test for distinct NaN payloads on R11G11B10_FLOAT
        // (2D with rects, 1D, and 3D) and R16G16_FLOAT on StorageModePrivate UAV textures.
        use crate::layout::PlacedFootprint;
        use crate::metal::cmdlist::{CommandAllocator, CommandList, CopyLoc};
        use crate::metal::fence::Fence;
        use crate::metal::queue::{ListType, Queue};
        use crate::metal::resource::Resource;
        use crate::types::{dim, resource_flags, HeapProperties, Rect, ResourceDesc};

        let default_heap = HeapProperties { Type: 1, ..Default::default() };
        let readback_heap = HeapProperties { Type: 3, ..Default::default() };
        let tex2d = Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: 4,
                Height: 4,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: 26, // DXGI_FORMAT_R11G11B10_FLOAT
                SampleCount: 1,
                Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            &default_heap,
            "r11g11b10_nan_2d",
        )
        .unwrap();
        let tex1d = Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::TEXTURE1D,
                Width: 4,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: 26,
                SampleCount: 1,
                Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            &default_heap,
            "r11g11b10_nan_1d",
        )
        .unwrap();
        let tex3d = Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::TEXTURE3D,
                Width: 4,
                Height: 2,
                DepthOrArraySize: 2,
                MipLevels: 1,
                Format: 26,
                SampleCount: 1,
                Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            &default_heap,
            "r11g11b10_nan_3d",
        )
        .unwrap();
        let tex_f16 = Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: 2,
                Height: 2,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: 34, // DXGI_FORMAT_R16G16_FLOAT
                SampleCount: 1,
                Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            &default_heap,
            "r16g16_nan_2d",
        )
        .unwrap();
        let rb = Resource::new_committed_default(
            &ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 4096,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            },
            &readback_heap,
            "nan_clear_rb",
        )
        .unwrap();

        let nan_a = [0x7e1u32, 0x7c1, 0x3e1, 0];
        let nan_b = [0x7e2u32, 0x7ff, 0x3f2, 0];
        let nan_1d = [0x7c5u32, 0x7d3, 0x3e9, 0];
        let nan_3d = [0x7e7u32, 0x7f1, 0x3fb, 0];
        let nan_f16 = [0x7e05u32, 0xfe19, 0, 0];

        let queue = Queue::new(ListType::Direct, "nan_clear_q").unwrap();
        let cmd_alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut cl = CommandList::new(ListType::Direct).unwrap();
        cl.begin(&cmd_alloc).unwrap();
        // Distinct NaN payloads on left vs right halves of the same R11G11B10_FLOAT texture.
        cl.clear_uav(&tex2d, None, ClearValue::Uint(nan_a), &[Rect { left: 0, top: 0, right: 2, bottom: 4 }]).unwrap();
        cl.clear_uav(&tex2d, None, ClearValue::Uint(nan_b), &[Rect { left: 2, top: 0, right: 4, bottom: 4 }]).unwrap();
        cl.clear_uav(&tex1d, None, ClearValue::Uint(nan_1d), &[]).unwrap();
        cl.clear_uav(&tex3d, None, ClearValue::Uint(nan_3d), &[]).unwrap();
        cl.clear_uav(&tex_f16, None, ClearValue::Uint(nan_f16), &[]).unwrap();

        let fp2d = PlacedFootprint { offset: 0, format: 26, width: 4, height: 4, depth: 1, row_pitch: 256, _pad: 0 };
        let fp1d = PlacedFootprint { offset: 1024, format: 26, width: 4, height: 1, depth: 1, row_pitch: 256, _pad: 0 };
        let fp3d = PlacedFootprint { offset: 1536, format: 26, width: 4, height: 2, depth: 2, row_pitch: 256, _pad: 0 };
        let fpf16 = PlacedFootprint { offset: 3072, format: 34, width: 2, height: 2, depth: 1, row_pitch: 256, _pad: 0 };
        cl.copy_texture_region(CopyLoc::Footprint(&rb, fp2d), [0, 0, 0], CopyLoc::Subresource(&tex2d, 0), None).unwrap();
        cl.copy_texture_region(CopyLoc::Footprint(&rb, fp1d), [0, 0, 0], CopyLoc::Subresource(&tex1d, 0), None).unwrap();
        cl.copy_texture_region(CopyLoc::Footprint(&rb, fp3d), [0, 0, 0], CopyLoc::Subresource(&tex3d, 0), None).unwrap();
        cl.copy_texture_region(CopyLoc::Footprint(&rb, fpf16), [0, 0, 0], CopyLoc::Subresource(&tex_f16, 0), None).unwrap();
        cl.close().unwrap();

        let fence = Fence::new(0).unwrap();
        queue.execute_command_lists(&mut [&mut cl]);
        queue.signal(&fence, 1);
        assert!(fence.wait_cpu(1, 5000));

        let rb_ptr = rb.cpu_ptr().unwrap() as *const u8;
        let pack11 = |u: [u32; 4]| (u[0] & 0x7ff) | ((u[1] & 0x7ff) << 11) | ((u[2] & 0x3ff) << 22);
        let want_a = pack11(nan_a);
        let want_b = pack11(nan_b);
        assert_ne!(want_a, want_b);
        for y in 0..4usize {
            for x in 0..4usize {
                let got = unsafe { std::ptr::read_unaligned(rb_ptr.add(y * 256 + x * 4) as *const u32) };
                let want = if x < 2 { want_a } else { want_b };
                assert_eq!(got, want, "2D R11G11B10_FLOAT NaN payload at ({x},{y}): got {got:#x}, want {want:#x}");
            }
        }
        let want_1d = pack11(nan_1d);
        for x in 0..4usize {
            let got = unsafe { std::ptr::read_unaligned(rb_ptr.add(1024 + x * 4) as *const u32) };
            assert_eq!(got, want_1d, "1D R11G11B10_FLOAT NaN payload at ({x}): got {got:#x}, want {want_1d:#x}");
        }
        let want_3d = pack11(nan_3d);
        for z in 0..2usize {
            for y in 0..2usize {
                for x in 0..4usize {
                    let got = unsafe { std::ptr::read_unaligned(rb_ptr.add(1536 + (z * 2 + y) * 256 + x * 4) as *const u32) };
                    assert_eq!(got, want_3d, "3D R11G11B10_FLOAT NaN payload at ({x},{y},{z}): got {got:#x}, want {want_3d:#x}");
                }
            }
        }
        let want_f16 = (nan_f16[0] & 0xffff) | ((nan_f16[1] & 0xffff) << 16);
        for y in 0..2usize {
            for x in 0..2usize {
                let got = unsafe { std::ptr::read_unaligned(rb_ptr.add(3072 + y * 256 + x * 4) as *const u32) };
                assert_eq!(got, want_f16, "2D R16G16_FLOAT NaN payload at ({x},{y}): got {got:#x}, want {want_f16:#x}");
            }
        }
    }

    #[test]
    fn params_layout() {
        assert_eq!(std::mem::size_of::<FillParams>(), 32);
        assert_eq!(std::mem::size_of::<TexParams>(), 64);
        assert_eq!(std::mem::size_of::<BinaryOcclResolveParams>(), 24);
    }

    #[test]
    fn kernels_compile() {
        if super::super::device().is_none() {
            return;
        }
        kernel("port_fill").unwrap();
        kernel("port_resolve_binary_occl").unwrap();
        kernel("port_clear_3d_i").unwrap();
        if dxil_metal::pso_cache::utility_library_path().is_none() {
            assert!(store_kernel().unwrap().is_some());
            assert!(tile_kernel().unwrap().is_some());
            assert!(pair_kernel().unwrap().is_some());
        }
    }

    /// Runs the fill and a 2D uint clear kernel on the GPU via Metal 4.
    #[test]
    fn kernels_run() {
        let Some(d) = super::super::device() else { return };
        let opts = MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked;
        // Fill: words 1..7 of a 8-word buffer with a period-2 pattern.
        let buf = d.dev.newBufferWithLength_options(32, opts).unwrap();
        let fp = FillParams { dst: buf.gpuAddress() + 4, words: 6, period: 2, pattern: [0xA, 0xB, 0, 0] };
        let fpb = unsafe {
            d.dev.newBufferWithBytes_length_options(std::ptr::NonNull::new(&fp as *const _ as *mut _).unwrap(), 32, opts)
        }
        .unwrap();
        // 2D R32_UINT texture 8x8: clear [2,2)-(6,4) to 9.
        let td = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::R32Uint, 8, 8, false) };
        td.setUsage(MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderRead);
        td.setStorageMode(MTLStorageMode::Shared);
        td.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
        let tex = d.dev.newTextureWithDescriptor(&td).unwrap();
        let tp = TexParams { u: [9, 0, 0, 0], x0: 2, y0: 2, z0: 0, w: 4, h: 2, d: 1, ..Default::default() };
        let tpb = unsafe {
            d.dev.newBufferWithBytes_length_options(std::ptr::NonNull::new(&tp as *const _ as *mut _).unwrap(), 64, opts)
        }
        .unwrap();

        let rsd = MTLResidencySetDescriptor::new();
        let rs = d.dev.newResidencySetWithDescriptor_error(&rsd).unwrap();
        for a in [
            ProtocolObject::from_ref(&*buf),
            ProtocolObject::from_ref(&*fpb),
            ProtocolObject::from_ref(&*tpb),
            ProtocolObject::from_ref(&*tex),
        ] {
            rs.addAllocation(a);
        }
        rs.commit();

        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setMaxBufferBindCount(1);
        atd.setMaxTextureBindCount(1);
        let table = d.dev.newArgumentTableWithDescriptor_error(&atd).unwrap();

        let q = d.dev.newMTL4CommandQueue().unwrap();
        q.addResidencySet(&rs);
        let alloc = d.dev.newCommandAllocator().unwrap();
        let cmd = d.dev.newCommandBuffer().unwrap();
        cmd.beginCommandBufferWithAllocator(&alloc);
        let e = cmd.computeCommandEncoder().unwrap();
        unsafe {
            let p_fill = kernel("port_fill").unwrap();
            e.setComputePipelineState(&p_fill);
            table.setAddress_atIndex(fpb.gpuAddress(), 0);
            e.setArgumentTable(Some(&table));
            e.dispatchThreads_threadsPerThreadgroup(MTLSize { width: 6, height: 1, depth: 1 }, MTLSize { width: 64, height: 1, depth: 1 });
            let p_c2u = kernel("port_clear_2d_u").unwrap();
            e.setComputePipelineState(&p_c2u);
            table.setAddress_atIndex(tpb.gpuAddress(), 0);
            table.setTexture_atIndex(tex.gpuResourceID(), 0);
            e.setArgumentTable(Some(&table));
            e.dispatchThreads_threadsPerThreadgroup(MTLSize { width: 4, height: 2, depth: 1 }, MTLSize { width: 8, height: 8, depth: 1 });
        }
        e.endEncoding();
        cmd.endCommandBuffer();
        let ev = d.dev.newSharedEvent().unwrap();
        let mut cbs = [std::ptr::NonNull::from(&*cmd)];
        unsafe { q.commit_count(std::ptr::NonNull::new(cbs.as_mut_ptr()).unwrap(), 1) };
        q.signalEvent_value(ProtocolObject::from_ref(&*ev), 1);
        assert!(ev.waitUntilSignaledValue_timeoutMS(1, 5000));

        let o = unsafe { std::slice::from_raw_parts(buf.contents().as_ptr() as *const u32, 8) };
        assert_eq!(o, &[0, 0xA, 0xB, 0xA, 0xB, 0xA, 0xB, 0]);
        let mut px = [0u32; 64];
        unsafe {
            tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::new(px.as_mut_ptr() as *mut _).unwrap(),
                32,
                MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 8, height: 8, depth: 1 } },
                0,
            )
        };
        for y in 0..8 {
            for x in 0..8 {
                let want = if (2..6).contains(&x) && (2..4).contains(&y) { 9 } else { 0 };
                assert_eq!(px[y * 8 + x], want, "({x},{y})");
            }
        }
    }

    #[test]
    fn metal41_block_read_kernels_match_baseline_on_odd_dimensions() {
        let Some(d) = super::super::device() else { return };
        let opts = MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked;
        let (w, h) = (17usize, 9usize);

        let make_tex_f16 = |usage: MTLTextureUsage| {
            let td = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::RGBA16Float,
                    w,
                    h,
                    false,
                )
            };
            td.setUsage(usage);
            td.setStorageMode(MTLStorageMode::Shared);
            td.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
            d.dev.newTextureWithDescriptor(&td).unwrap()
        };
        let make_tex_r8 = || {
            let td = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::R8Unorm,
                    w,
                    h,
                    false,
                )
            };
            td.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
            td.setStorageMode(MTLStorageMode::Shared);
            td.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
            d.dev.newTextureWithDescriptor(&td).unwrap()
        };

        let rw = MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite;
        let src = make_tex_f16(MTLTextureUsage::ShaderRead);
        let opa = make_tex_f16(MTLTextureUsage::ShaderRead);
        let dst_copy_ref = make_tex_f16(rw);
        let dst_copy_b2 = make_tex_f16(rw);
        let dst_react_ref = make_tex_r8();
        let dst_react_b2 = make_tex_r8();
        let clamp_ref = make_tex_f16(rw);
        let clamp_b2 = make_tex_f16(rw);

        let mut src_px = vec![0u16; w * h * 4];
        let mut opa_px = vec![0u16; w * h * 4];
        let mut clp_px = vec![0u16; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let r = (x as f32) / (w as f32);
                let g = (y as f32) / (h as f32);
                src_px[i] = f32_to_f16(r);
                src_px[i + 1] = f32_to_f16(g);
                src_px[i + 2] = f32_to_f16(0.25);
                src_px[i + 3] = f32_to_f16(1.0);

                let diff = if (x + y) % 3 == 0 { 0.6 } else { 0.0 };
                opa_px[i] = f32_to_f16((r - diff).max(0.0));
                opa_px[i + 1] = f32_to_f16(g);
                opa_px[i + 2] = f32_to_f16(0.25);
                opa_px[i + 3] = f32_to_f16(1.0);

                // Inject +Inf, -Inf, NaN, and >500.0 pixels for clamp & diag scan tests.
                clp_px[i] = if x == 16 && y == 8 { 0x7c00 } else if x == 3 && y == 4 { 0x7e00 } else { src_px[i] };
                clp_px[i + 1] = if x == 5 && y == 2 { 0xfc00 } else if x == 7 && y == 6 { f32_to_f16(600.0) } else { src_px[i + 1] };
                clp_px[i + 2] = src_px[i + 2];
                clp_px[i + 3] = src_px[i + 3];
            }
        }
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize { width: w, height: h, depth: 1 },
        };
        let upload_f16 = |tex: &crate::metal::resource::MtlTexture, data: &[u16]| unsafe {
            tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region,
                0,
                std::ptr::NonNull::new(data.as_ptr() as *mut _).unwrap(),
                w * 8,
            );
        };
        upload_f16(&src, &src_px);
        upload_f16(&opa, &opa_px);
        upload_f16(&clamp_ref, &clp_px);
        upload_f16(&clamp_b2, &clp_px);

        let react_p = FfxReactiveParams {
            width: w as u32,
            height: h as u32,
            flags: 2, // apply threshold
            _pad0: 0,
            scale: 1.0,
            cutoff_threshold: 0.2,
            binary_value: 0.9,
            _pad1: 0.0,
        };
        let maxv = [65504.0f32; 4];
        let react_pb = unsafe {
            d.dev.newBufferWithBytes_length_options(
                std::ptr::NonNull::new(&react_p as *const _ as *mut _).unwrap(),
                std::mem::size_of::<FfxReactiveParams>(),
                opts,
            )
        }
        .unwrap();
        let maxv_b = unsafe {
            d.dev.newBufferWithBytes_length_options(
                std::ptr::NonNull::new(&maxv as *const _ as *mut _).unwrap(),
                16,
                opts,
            )
        }
        .unwrap();
        let scan_ref_b = d.dev.newBufferWithLength_options(96, opts).unwrap();
        let scan_b2_b = d.dev.newBufferWithLength_options(96, opts).unwrap();
        unsafe {
            let init_scan = |b: &ProtocolObject<dyn MTLBuffer>| {
                let s = std::slice::from_raw_parts_mut(b.contents().as_ptr() as *mut u32, 24);
                s.fill(0);
                s[12] = 0xFFFF_FFFF;
            };
            init_scan(&scan_ref_b);
            init_scan(&scan_b2_b);
        }

        let rsd = MTLResidencySetDescriptor::new();
        let rs = d.dev.newResidencySetWithDescriptor_error(&rsd).unwrap();
        for a in [
            ProtocolObject::from_ref(&*src),
            ProtocolObject::from_ref(&*opa),
            ProtocolObject::from_ref(&*dst_copy_ref),
            ProtocolObject::from_ref(&*dst_copy_b2),
            ProtocolObject::from_ref(&*dst_react_ref),
            ProtocolObject::from_ref(&*dst_react_b2),
            ProtocolObject::from_ref(&*clamp_ref),
            ProtocolObject::from_ref(&*clamp_b2),
            ProtocolObject::from_ref(&*react_pb),
            ProtocolObject::from_ref(&*maxv_b),
            ProtocolObject::from_ref(&*scan_ref_b),
            ProtocolObject::from_ref(&*scan_b2_b),
        ] {
            rs.addAllocation(a);
        }
        rs.commit();

        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setMaxBufferBindCount(2);
        atd.setMaxTextureBindCount(4);
        let table = d.dev.newArgumentTableWithDescriptor_error(&atd).unwrap();

        let q = d.dev.newMTL4CommandQueue().unwrap();
        q.addResidencySet(&rs);
        let alloc = d.dev.newCommandAllocator().unwrap();
        let cmd = d.dev.newCommandBuffer().unwrap();
        cmd.beginCommandBufferWithAllocator(&alloc);
        let e = cmd.computeCommandEncoder().unwrap();
        let tg = MTLSize { width: 8, height: 8, depth: 1 };
        unsafe {
            // 1) present_copy vs _b2
            let p_copy = kernel("port_present_copy_2d").unwrap();
            e.setComputePipelineState(&p_copy);
            table.setTexture_atIndex(src.gpuResourceID(), 0);
            table.setTexture_atIndex(dst_copy_ref.gpuResourceID(), 1);
            e.setArgumentTable(Some(&table));
            e.dispatchThreads_threadsPerThreadgroup(MTLSize { width: w, height: h, depth: 1 }, tg);

            let p_copy_b2 = kernel("port_present_copy_2d_b2").unwrap();
            e.setComputePipelineState(&p_copy_b2);
            table.setTexture_atIndex(src.gpuResourceID(), 0);
            table.setTexture_atIndex(dst_copy_b2.gpuResourceID(), 1);
            e.setArgumentTable(Some(&table));
            e.dispatchThreads_threadsPerThreadgroup(MTLSize { width: w.div_ceil(2), height: h, depth: 1 }, tg);

            // 2) ffx_gen_reactive vs _b2
            let p_react = kernel("port_ffx_gen_reactive_2d").unwrap();
            e.setComputePipelineState(&p_react);
            table.setTexture_atIndex(opa.gpuResourceID(), 0);
            table.setTexture_atIndex(src.gpuResourceID(), 1);
            table.setTexture_atIndex(dst_react_ref.gpuResourceID(), 2);
            table.setAddress_atIndex(react_pb.gpuAddress(), 0);
            e.setArgumentTable(Some(&table));
            e.dispatchThreads_threadsPerThreadgroup(MTLSize { width: w, height: h, depth: 1 }, tg);

            let p_react_b2 = kernel("port_ffx_gen_reactive_2d_b2").unwrap();
            e.setComputePipelineState(&p_react_b2);
            table.setTexture_atIndex(opa.gpuResourceID(), 0);
            table.setTexture_atIndex(src.gpuResourceID(), 1);
            table.setTexture_atIndex(dst_react_b2.gpuResourceID(), 2);
            table.setAddress_atIndex(react_pb.gpuAddress(), 0);
            e.setArgumentTable(Some(&table));
            e.dispatchThreads_threadsPerThreadgroup(MTLSize { width: w.div_ceil(2), height: h, depth: 1 }, tg);

            // 3) diag_tex_scan vs _b2 (run BEFORE clamping!)
            let p_scan = kernel("port_diag_tex_scan_2d").unwrap();
            e.setComputePipelineState(&p_scan);
            table.setTexture_atIndex(clamp_ref.gpuResourceID(), 0);
            table.setAddress_atIndex(scan_ref_b.gpuAddress(), 0);
            e.setArgumentTable(Some(&table));
            e.dispatchThreads_threadsPerThreadgroup(MTLSize { width: w, height: h, depth: 1 }, tg);

            let p_scan_b2 = kernel("port_diag_tex_scan_2d_b2").unwrap();
            e.setComputePipelineState(&p_scan_b2);
            table.setTexture_atIndex(clamp_ref.gpuResourceID(), 0);
            table.setAddress_atIndex(scan_b2_b.gpuAddress(), 0);
            e.setArgumentTable(Some(&table));
            e.dispatchThreadgroups_threadsPerThreadgroup(
                MTLSize { width: w.div_ceil(16), height: h.div_ceil(8), depth: 1 },
                tg,
            );

            // 4) clamp_f16_inf vs _b2
            e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                MTLStages::Dispatch,
                MTLStages::Dispatch,
                MTL4VisibilityOptions::Device,
            );
            let clp_grid = MTLSize { width: w.div_ceil(2), height: h.div_ceil(2), depth: 1 };
            let p_clp = kernel("port_clamp_f16_inf_2d").unwrap();
            e.setComputePipelineState(&p_clp);
            table.setTexture_atIndex(clamp_ref.gpuResourceID(), 0);
            table.setAddress_atIndex(maxv_b.gpuAddress(), 0);
            e.setArgumentTable(Some(&table));
            e.dispatchThreads_threadsPerThreadgroup(clp_grid, tg);

            let p_clp_b2 = kernel("port_clamp_f16_inf_2d_b2").unwrap();
            e.setComputePipelineState(&p_clp_b2);
            table.setTexture_atIndex(clamp_b2.gpuResourceID(), 0);
            table.setAddress_atIndex(maxv_b.gpuAddress(), 0);
            e.setArgumentTable(Some(&table));
            e.dispatchThreads_threadsPerThreadgroup(clp_grid, tg);
        }
        e.endEncoding();
        cmd.endCommandBuffer();
        let ev = d.dev.newSharedEvent().unwrap();
        let mut cbs = [std::ptr::NonNull::from(&*cmd)];
        unsafe { q.commit_count(std::ptr::NonNull::new(cbs.as_mut_ptr()).unwrap(), 1) };
        q.signalEvent_value(ProtocolObject::from_ref(&*ev), 1);
        assert!(ev.waitUntilSignaledValue_timeoutMS(1, 5000));

        let read_f16 = |tex: &crate::metal::resource::MtlTexture| {
            let mut out = vec![0u16; w * h * 4];
            unsafe {
                tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    std::ptr::NonNull::new(out.as_mut_ptr() as *mut _).unwrap(),
                    w * 8,
                    region,
                    0,
                );
            }
            out
        };
        let read_r8 = |tex: &crate::metal::resource::MtlTexture| {
            let mut out = vec![0u8; w * h];
            unsafe {
                tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    std::ptr::NonNull::new(out.as_mut_ptr() as *mut _).unwrap(),
                    w,
                    region,
                    0,
                );
            }
            out
        };

        assert_eq!(read_f16(&dst_copy_b2), read_f16(&dst_copy_ref), "present_copy_b2 parity");
        assert_eq!(read_r8(&dst_react_b2), read_r8(&dst_react_ref), "ffx_gen_reactive_b2 parity");
        assert_eq!(read_f16(&clamp_b2), read_f16(&clamp_ref), "clamp_f16_inf_b2 parity");

        let s_ref = unsafe { std::slice::from_raw_parts(scan_ref_b.contents().as_ptr() as *const u32, 24) };
        let s_b2 = unsafe { std::slice::from_raw_parts(scan_b2_b.contents().as_ptr() as *const u32, 24) };
        // Counters [0..11] (NaN/Inf/high counts) and sample probes [16..24] must match exactly.
        assert_eq!(&s_b2[0..11], &s_ref[0..11], "diag_tex_scan_b2 counts parity");
        assert_eq!(&s_b2[16..24], &s_ref[16..24], "diag_tex_scan_b2 sample probes parity");
        assert_ne!(s_b2[12], 0xFFFF_FFFF, "diag_tex_scan_b2 must record a bad pixel location");
    }
}
