//! Exact IEEE binary16, OCP E4M3FN, Ada F13/F24 fixed-point dot product,
//! activation, SHA-256, and minimal JSON helpers for the OpenDLSS-NR Metal 4.1
//! neural rendering backend.
//!
//! Ported from `maanHimself/OpenDLSS-NR` (MIT License,
//! `https://github.com/maanHimself/OpenDLSS-NR`, `src/numeric.h` and
//! `src/reference.cpp`). Contains zero NVIDIA software, headers, or weights.

use std::collections::BTreeMap;

/// Round an `f32` to IEEE binary16 bits using round-to-nearest-even (RNE).
#[inline]
pub fn f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = (bits >> 16) & 0x8000;
    let exponent = (bits >> 23) & 0xff;
    let mantissa = bits & 0x7f_ffff;
    if exponent == 0xff {
        return (sign | if mantissa != 0 { 0x7e00 } else { 0x7c00 }) as u16;
    }
    let mut half_exp = exponent as i32 - 112;
    if half_exp >= 31 {
        return (sign | 0x7c00) as u16;
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign as u16;
        }
        let normalized = mantissa | 0x80_0000;
        let shift = (14 - half_exp) as u32;
        let rounded = round_shift_right_even(normalized, shift);
        return (sign | rounded) as u16;
    }
    let mut rounded = round_shift_right_even(mantissa, 13);
    if rounded == 0x400 {
        rounded = 0;
        half_exp += 1;
    }
    if half_exp >= 31 {
        return (sign | 0x7c00) as u16;
    }
    (sign | ((half_exp as u32) << 10) | rounded) as u16
}

/// Convert IEEE binary16 bits to `f32` without altering sign or NaN payload.
#[inline]
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exponent = ((bits >> 10) & 0x1f) as u32;
    let mut mantissa = (bits & 0x03ff) as u32;
    if exponent == 0 {
        if mantissa == 0 {
            return f32::from_bits(sign);
        }
        let mut shift = 0u32;
        while (mantissa & 0x400) == 0 {
            mantissa <<= 1;
            shift += 1;
        }
        mantissa &= 0x03ff;
        return f32::from_bits(sign | ((113 - shift) << 23) | (mantissa << 13));
    }
    if exponent == 31 {
        return f32::from_bits(sign | 0x7f80_0000 | (mantissa << 13));
    }
    f32::from_bits(sign | ((exponent + 112) << 23) | (mantissa << 13))
}

/// One publication to the IEEE binary16 grid (RNE).
#[inline]
pub fn round_f16(value: f32) -> f32 {
    f16_to_f32(f16_bits(value))
}

/// Truncation (round toward zero) to the IEEE binary16 grid, matching the
/// composite pass's neural history publication.
#[inline]
pub fn truncate_half(value: f32) -> f32 {
    let bits = value.to_bits();
    let sign_bit = (bits >> 16) & 0x8000;
    let exponent = (bits >> 23) & 0xff;
    let mantissa = bits & 0x7f_ffff;
    let half_bits = if exponent == 0xff {
        sign_bit | if mantissa != 0 { 0x7e00 } else { 0x7c00 }
    } else {
        let half_exp = exponent as i32 - 112;
        if half_exp >= 31 {
            sign_bit | 0x7c00
        } else if half_exp <= 0 {
            if half_exp < -10 {
                sign_bit
            } else {
                sign_bit | ((mantissa | 0x80_0000) >> (14 - half_exp) as u32)
            }
        } else {
            sign_bit | ((half_exp as u32) << 10) | (mantissa >> 13)
        }
    };
    f16_to_f32(half_bits as u16)
}

#[inline]
pub fn round_shift_right_even(value: u32, shift: u32) -> u32 {
    if shift == 0 {
        return value;
    }
    if shift > 31 {
        return 0;
    }
    let quotient = value >> shift;
    let remainder = value & ((1u32 << shift) - 1);
    let halfway = 1u32 << (shift - 1);
    quotient + u32::from(remainder > halfway || (remainder == halfway && (quotient & 1) != 0))
}

/// Decode an OCP E4M3FN byte to `f32`. Following the shaders and WebGPU port,
/// NaN codes (`0x7f`/`0xff`) decode to `0.0` (never propagated downstream).
#[inline]
pub fn e4m3_to_f32_zero_nan(byte: u8) -> f32 {
    let negative = (byte & 0x80) != 0;
    let exponent = ((byte >> 3) & 0x0f) as i32;
    let mantissa = (byte & 0x07) as u32;
    let value = if exponent == 0 {
        (mantissa as f32) * (1.0 / 512.0)
    } else if exponent == 0x0f && mantissa == 0x07 {
        0.0
    } else {
        (1.0 + (mantissa as f32) * 0.125) * pow2_f32(exponent - 7)
    };
    if negative && value != 0.0 {
        -value
    } else {
        value
    }
}

/// Decode an OCP E4M3FN byte to `f32` preserving `NaN` for `0x7f`/`0xff`
/// (matches `src/numeric.h` `e4m3ToF32`).
#[inline]
pub fn e4m3_to_f32(byte: u8) -> f32 {
    let sign = if (byte & 0x80) != 0 { -1.0f32 } else { 1.0f32 };
    let exponent = ((byte >> 3) & 0x0f) as i32;
    let mantissa = (byte & 0x07) as u32;
    if exponent == 0 {
        return sign * (mantissa as f32) * (1.0 / 512.0);
    }
    if exponent == 0x0f && mantissa == 0x07 {
        return f32::NAN;
    }
    sign * (1.0 + (mantissa as f32) * 0.125) * pow2_f32(exponent - 7)
}

/// Encode an already-half-rounded bit pattern to E4M3FN: RNE, finite saturation
/// at `±448` (`0x7e`), `NaN -> +0`, preserving signed zero (`-0 -> 0x80`).
#[inline]
pub fn e4m3_from_f16_bits(half: u16) -> u8 {
    let is_nan = (half & 0x7c00) == 0x7c00 && (half & 0x03ff) != 0;
    if is_nan {
        return 0;
    }
    if (half & 0x7fff) == 0 {
        return ((half >> 8) & 0x80) as u8;
    }
    let negative = if (half & 0x8000) != 0 { 0x80u32 } else { 0 };
    let exponent = ((half >> 10) & 0x1f) as u32;
    let mantissa = (half & 0x03ff) as u32;
    let code = if exponent == 31 {
        0x7e
    } else if exponent <= 8 {
        let significand = if exponent == 0 { mantissa } else { 1024 + mantissa };
        let shift = if exponent == 0 { 15 } else { 16 - exponent };
        round_shift_right_even(significand, shift).min(8)
    } else {
        let mut e4_exp = exponent - 8;
        let mut e4_man = round_shift_right_even(mantissa, 7);
        if e4_man == 8 {
            e4_man = 0;
            e4_exp += 1;
        }
        if e4_exp > 15 || (e4_exp == 15 && e4_man > 6) {
            0x7e
        } else {
            (e4_exp << 3) | e4_man
        }
    };
    (negative | code) as u8
}

/// Round `f32` to `f16` (RNE) then to E4M3FN.
#[inline]
pub fn e4m3_from_f32(value: f32) -> u8 {
    e4m3_from_f16_bits(f16_bits(value))
}

#[inline]
fn pow2_f32(e: i32) -> f32 {
    f32::from_bits(((e.clamp(-126, 127) + 127) as u32) << 23)
}

#[inline]
fn pow2_f64(e: i32) -> f64 {
    f64::from_bits(((e + 1023) as u64) << 52)
}

#[inline]
fn normal_exponent(value: f32) -> i32 {
    (((value.abs().to_bits()) >> 23) & 0xff) as i32 - 127
}

#[inline]
fn e4m3_exponent(value: f32) -> i32 {
    normal_exponent(value).max(-6)
}

#[inline]
fn f16_exponent(value: f32) -> i32 {
    normal_exponent(value).max(-14)
}

/// Network cubic SiLU: five IEEE binary16 publications.
#[inline]
pub fn mp_cubic_silu(value: f32) -> f32 {
    let bounded = round_f16(value.clamp(-4.0, 4.0));
    let absolute = round_f16(bounded.abs());
    let inner = round_f16(f16_to_f32(0xab28).mul_add(absolute, f16_to_f32(0x3728)));
    let polynomial = round_f16(bounded.mul_add(inner, f16_to_f32(0x3b28)));
    round_f16(value * polynomial)
}

/// Window-attention exponential bit approximation.
#[inline]
pub fn exp_weight(score: f32) -> f32 {
    let fused = round_f16(score.mul_add(0.044_921_875, 1.300_781_25));
    let affine = fused.clamp(1.031_25, f16_to_f32(0x3e47));
    let bits = f16_bits(affine) as u32;
    f16_to_f32((((bits << 5) + 0x8000) & 0xffff) as u16)
}

/// Global-ViT exponential bit approximation (using exact f16 affine constants
/// `0x2DBB` = `0.08953857421875` and `0x3ED6` = `1.708984375`).
#[inline]
pub fn vit_exp_weight(score: f32) -> f32 {
    let fused = round_f16(score.mul_add(f16_to_f32(0x2dbb), f16_to_f32(0x3ed6)));
    let affine = fused.clamp(f16_to_f32(0x3dc2), f16_to_f32(0x3fe9));
    let bits = f16_bits(affine) as u32;
    f16_to_f32((((bits << 4) + 0x4000) & 0xffff) as u16)
}

/// Exact Ada FP8 16-product F13 fixed-point dot product + accumulator -> f16.
pub fn ada_fp8_fdpa16(a: &[f32; 16], b: &[f32; 16], accumulator: f32) -> f32 {
    if !accumulator.is_finite() {
        return accumulator;
    }
    let mut max_exp = if accumulator != 0.0 { f16_exponent(accumulator) } else { -21 };
    for i in 0..16 {
        if a[i] != 0.0 && b[i] != 0.0 {
            max_exp = max_exp.max(e4m3_exponent(a[i]) + e4m3_exponent(b[i]));
        }
    }
    let mut fused = 0.0f64;
    if accumulator != 0.0 {
        let exp = f16_exponent(accumulator);
        let sig = accumulator * pow2_f32(-exp);
        fused += f64::from((sig * pow2_f32(exp - max_exp + 13)).trunc()) * 0.000_122_070_312_5;
    }
    for i in 0..16 {
        if a[i] != 0.0 && b[i] != 0.0 {
            let ea = e4m3_exponent(a[i]);
            let eb = e4m3_exponent(b[i]);
            let sa = a[i] * pow2_f32(-ea);
            let sb = b[i] * pow2_f32(-eb);
            fused +=
                f64::from((sa * sb * pow2_f32(ea + eb - max_exp + 13)).trunc()) * 0.000_122_070_312_5;
        }
    }
    round_f16((fused * pow2_f64(max_exp)) as f32)
}

fn fixed_to_f16(fixed_sum: i64, binary_exponent: i32) -> f32 {
    if fixed_sum == 0 {
        return 0.0;
    }
    let negative = fixed_sum < 0;
    let magnitude = fixed_sum.unsigned_abs() as u32;
    let msb = 31 - magnitude.leading_zeros();
    let mut value_exp = msb as i32 + binary_exponent;
    let mut half_bits = if negative { 0x8000u32 } else { 0 };
    if value_exp >= -14 {
        let mut sig = if msb > 10 {
            round_shift_right_even(magnitude, msb - 10)
        } else {
            magnitude << (10 - msb)
        };
        if sig >= 2048 {
            sig = 1024;
            value_exp += 1;
        }
        if value_exp >= 16 {
            half_bits |= 0x7c00;
        } else {
            half_bits |= ((value_exp + 15) as u32) << 10;
            half_bits |= sig - 1024;
        }
    } else {
        let sub_scale = binary_exponent + 24;
        let mantissa = if sub_scale >= 0 {
            magnitude << (sub_scale as u32)
        } else {
            round_shift_right_even(magnitude, (-sub_scale) as u32)
        };
        half_bits |= mantissa.min(1024);
    }
    f16_to_f32(half_bits as u16)
}

/// Exact Ada FP16 8-product F24 fixed-point dot product + accumulator -> f16.
pub fn ada_f16_fdpa8(a: &[f32; 8], b: &[f32; 8], accumulator: f32) -> f32 {
    let mut max_exp = if accumulator != 0.0 { f16_exponent(accumulator) } else { -21 };
    for i in 0..8 {
        if a[i] != 0.0 && b[i] != 0.0 {
            max_exp = max_exp.max(f16_exponent(a[i]) + f16_exponent(b[i]));
        }
    }
    let mut fixed_sum = 0i64;
    if accumulator != 0.0 {
        let exp = f16_exponent(accumulator);
        let sig = accumulator * pow2_f32(-exp);
        fixed_sum += (sig * pow2_f32(exp - max_exp + 24)).trunc() as i64;
    }
    for i in 0..8 {
        if a[i] != 0.0 && b[i] != 0.0 {
            let ea = f16_exponent(a[i]);
            let eb = f16_exponent(b[i]);
            let sa = a[i] * pow2_f32(-ea);
            let sb = b[i] * pow2_f32(-eb);
            fixed_sum += (sa * sb * pow2_f32(ea + eb - max_exp + 24)).trunc() as i64;
        }
    }
    fixed_to_f16(fixed_sum, max_exp - 24)
}

/// Single-frame (no history) composed channel matching `OpenDLSS-NR/src/main.cpp`.
#[inline]
pub fn composed_no_history(head: f32, centred_proxy: f32) -> f32 {
    let inner = head.mul_add(0.03125, centred_proxy);
    truncate_half((inner * 8.0 + 0.5).clamp(0.0, 1.0))
}

/// Native within-32 chained activation index permutation used by every FP8 GEMM A operand.
#[inline]
pub const fn packed_input_index(k: u32) -> u32 {
    let base = k & !31;
    let within = k & 31;
    let half = within & 16;
    let quarter = within & 15;
    base + half + (quarter >> 2) * 2 + (quarter & 1) + if (quarter & 2) != 0 { 8 } else { 0 }
}

/// Inverse of [`packed_input_index`].
#[inline]
pub const fn inverse_packed_input_index(k: u32) -> u32 {
    let base = k & !31;
    let within = k & 31;
    base + (within & 17) + ((within & 2) << 1) + ((within & 4) << 1) + ((within & 8) >> 2)
}

/// Byte offset of weight `(k, n)` inside a packed `m16n8k32` FP8 matrix.
#[inline]
pub const fn packed_weight_index(k: u32, n: u32, output_channels: u32) -> u32 {
    let k_tile = k >> 5;
    let k_in = k & 31;
    let n_tile = n >> 7;
    let n_in = n & 127;
    let n_half = n_in >> 6;
    let n_group = (n_in & 63) >> 4;
    let n_in_group = n_in & 15;
    let lane = ((n_in_group & 7) << 2) | ((k_in & 15) >> 2);
    let byte_in_lane = ((n_in_group >> 3) << 3) | ((k_in >> 4) << 2) | (k_in & 3);
    k_tile * output_channels * 32
        + n_tile * 4096
        + n_half * 2048
        + n_group * 512
        + lane * 16
        + byte_in_lane
}

/// Half index of weight `(k, n)` inside a packed `m16n8k16` FP16 matrix.
#[inline]
pub const fn packed_f16_weight_index(k_in: u32, n_in: u32, output_channels: u32) -> u32 {
    let n_tiles = output_channels.div_ceil(16);
    let tile = (k_in >> 4) * n_tiles + (n_in >> 4);
    let k = k_in & 15;
    let n = n_in & 15;
    let lane = ((n & 7) << 2) | ((k & 7) >> 1);
    let fragment = if k >= 8 { 2 } else { 0 } + (k & 1);
    tile * 256 + lane * 8 + ((n >> 3) & 1) * 4 + fragment
}

/// Natural 8×8 window token -> physical 4×4-tiled token.
#[inline]
pub const fn tiled_token(token: u32) -> u32 {
    let x = token & 7;
    let y = token >> 3;
    (y >> 2) * 32 + (x >> 2) * 16 + (y & 3) * 4 + (x & 3)
}

/// Physical 4×4-tiled token -> natural 8×8 window token.
#[inline]
pub const fn inverse_tiled_token(token: u32) -> u32 {
    let tile = token >> 4;
    let within = token & 15;
    let x = (tile & 1) * 4 + (within & 3);
    let y = (tile >> 1) * 4 + (within >> 2);
    y * 8 + x
}

/// Half index inside one head's packed 64×64 attention prior tensor.
#[inline]
pub const fn packed_prior_half_index(query_natural: u32, key_physical: u32) -> u32 {
    let q = tiled_token(query_natural);
    let k = key_physical;
    let m = q & 15;
    let n = k & 15;
    let lane = ((m & 7) << 2) | ((n & 7) >> 1);
    let fragment = if m >= 8 { 2 } else { 0 } + (n & 1);
    let tile_offset = (q >> 4) * 1024 + (k >> 4) * 256;
    let lane_offset = lane * 8 + (n >> 3) * 4;
    tile_offset + lane_offset + fragment
}

/// Lowercase hex SHA-256 digest (no external crate dependencies).
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut compress = |block: &[u8; 64]| {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (dst, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *dst = dst.wrapping_add(add);
        }
    };
    let mut chunks = data.chunks_exact(64);
    for chunk in &mut chunks {
        compress(chunk.try_into().unwrap());
    }
    let rem = chunks.remainder();
    let mut tail = [0u8; 64];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    if rem.len() >= 56 {
        compress(&tail);
        tail = [0u8; 64];
    }
    tail[56..64].copy_from_slice(&bit_len.to_be_bytes());
    compress(&tail);
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

/// Minimal dependency-free JSON DOM for parsing model and fixture `manifest.json`.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Number(n) if n.is_finite() => Some(*n as i64),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(n) if n.is_finite() && *n >= 0.0 => Some(*n as u64),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        self.as_object()?.get(key)
    }

    pub fn parse(input: &str) -> Result<Self, String> {
        let mut p = JsonParser { bytes: input.as_bytes(), pos: 0 };
        let val = p.parse_value()?;
        p.skip_ws();
        if p.pos != p.bytes.len() {
            return Err(format!("trailing bytes in JSON at offset {}", p.pos));
        }
        Ok(val)
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(JsonValue::String),
            Some(b't') if self.bytes[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(JsonValue::Bool(true))
            }
            Some(b'f') if self.bytes[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(JsonValue::Bool(false))
            }
            Some(b'n') if self.bytes[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(JsonValue::Null)
            }
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(c) => Err(format!("unexpected JSON byte 0x{c:02x} at offset {}", self.pos)),
            None => Err("unexpected end of JSON".into()),
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, String> {
        self.pos += 1; // '{'
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(format!("expected JSON key string at offset {}", self.pos));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' after key {key:?} at offset {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(map));
                }
                _ => return Err(format!("expected ',' or '}}' at offset {}", self.pos)),
            }
        }
    }

    fn parse_array(&mut self) -> Result<JsonValue, String> {
        self.pos += 1; // '['
        let mut arr = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(arr));
        }
        loop {
            arr.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(arr));
                }
                _ => return Err(format!("expected ',' or ']' at offset {}", self.pos)),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1; // '"'
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                if self.pos >= self.bytes.len() {
                    return Err("unterminated JSON string escape".into());
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        if self.pos + 4 > self.bytes.len() {
                            return Err("truncated \\u escape".into());
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                            .map_err(|e| format!("invalid \\u escape: {e}"))?;
                        let code = u32::from_str_radix(hex, 16)
                            .map_err(|e| format!("invalid \\u hex {hex:?}: {e}"))?;
                        self.pos += 4;
                        out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                    }
                    other => return Err(format!("invalid JSON escape \\0x{other:02x}")),
                }
            } else if b < 0x80 {
                out.push(b as char);
            } else {
                let start = self.pos - 1;
                while self.pos < self.bytes.len() && (self.bytes[self.pos] & 0xc0) == 0x80 {
                    self.pos += 1;
                }
                let s = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|e| format!("invalid UTF-8 in JSON string: {e}"))?;
                out.push_str(s);
            }
        }
        Err("unterminated JSON string".into())
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if self.peek().is_some_and(|b| b == b'e' || b == b'E') {
            self.pos += 1;
            if self.peek().is_some_and(|b| b == b'+' || b == b'-') {
                self.pos += 1;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|e| format!("invalid JSON number: {e}"))?;
        let n = s.parse::<f64>().map_err(|e| format!("invalid JSON number {s:?}: {e}"))?;
        Ok(JsonValue::Number(n))
    }
}

#[cfg(test)]
pub(crate) fn ref_gemm_fp8_element(
    a_row: &[u8],
    b_col: &[u8],
    k: usize,
    partition: usize,
    initial: f32,
) -> f32 {
    let mut sums = round_f16(initial);
    let mut part_sums = 0.0f32;
    let mut a = [0.0f32; 32];
    let mut b = [0.0f32; 32];
    let mut kb = 0;
    while kb < k {
        for i in 0..32 {
            a[i] = e4m3_to_f32_zero_nan(a_row[kb + i]);
            b[i] = e4m3_to_f32_zero_nan(b_col[kb + i]);
        }
        let a0: &[f32; 16] = a[0..16].try_into().unwrap();
        let b0: &[f32; 16] = b[0..16].try_into().unwrap();
        let a1: &[f32; 16] = a[16..32].try_into().unwrap();
        let b1: &[f32; 16] = b[16..32].try_into().unwrap();
        sums = ada_fp8_fdpa16(a0, b0, sums);
        sums = ada_fp8_fdpa16(a1, b1, sums);
        if partition != 0 && ((kb + 32) % partition == 0 || kb + 32 >= k) {
            part_sums = if kb < partition { sums } else { round_f16(part_sums + sums) };
            sums = 0.0;
        }
        kb += 32;
    }
    if partition != 0 { part_sums } else { sums }
}

#[cfg(test)]
pub(crate) fn ref_gemm_f16_element(
    a_row: &[u16],
    b_mat: &[u16],
    k: usize,
    padded_n: usize,
    col: usize,
) -> f32 {
    let mut value = 0.0f32;
    let mut a = [0.0f32; 8];
    let mut b = [0.0f32; 8];
    let mut base = 0;
    while base < k {
        for i in 0..8 {
            a[i] = f16_to_f32(a_row[base + i]);
            b[i] = f16_to_f32(b_mat[(base + i) * padded_n + col]);
        }
        value = ada_f16_fdpa8(&a, &b, value);
        base += 8;
    }
    value
}

#[cfg(test)]
pub(crate) fn ref_window_attend(
    normalized: &[u8],
    width: usize,
    height: usize,
    heads: usize,
    head: usize,
    win_x: i32,
    win_y: i32,
    prior_head: &[u16],
) -> Vec<u8> {
    let channels = heads * 32;
    let stride3 = channels * 3;
    let head_base = head * 96;
    let mut out = vec![0u8; 64 * 32];
    for q_local in 0..64usize {
        let qx = win_x + (q_local & 7) as i32;
        let qy = win_y + (q_local >> 3) as i32;
        if qx < 0 || qy < 0 || qx >= width as i32 || qy >= height as i32 {
            continue;
        }
        let q_off = (qy as usize * width + qx as usize) * stride3 + head_base;
        let mut q = [0.0f32; 32];
        for c in 0..32 {
            q[c] = e4m3_to_f32_zero_nan(normalized[q_off + c]);
        }
        let mut scores_phys = [0.0f32; 64];
        let mut v_phys = [[0.0f32; 32]; 64];
        for p_key in 0..64usize {
            let k_local = inverse_tiled_token(p_key as u32) as usize;
            let kx = win_x + (k_local & 7) as i32;
            let ky = win_y + (k_local >> 3) as i32;
            let mut k_vec = [0.0f32; 32];
            if kx >= 0 && ky >= 0 && kx < width as i32 && ky < height as i32 {
                let k_off = (ky as usize * width + kx as usize) * stride3 + head_base;
                for c in 0..32 {
                    k_vec[c] = e4m3_to_f32_zero_nan(normalized[k_off + 32 + c]);
                    v_phys[p_key][c] = e4m3_to_f32_zero_nan(normalized[k_off + 64 + c]);
                }
            }
            let prior = f16_to_f32(prior_head[q_local * 64 + p_key]);
            let s = ada_fp8_fdpa16(q[0..16].try_into().unwrap(), k_vec[0..16].try_into().unwrap(), prior);
            let s = ada_fp8_fdpa16(q[16..32].try_into().unwrap(), k_vec[16..32].try_into().unwrap(), s);
            scores_phys[p_key] = exp_weight(round_f16(s));
        }
        let add16 = |x: f32, y: f32| round_f16((f64::from(x) + f64::from(y)) as f32);
        let pair = |pi: usize, par: usize| {
            let k = pi * 2 + par;
            let b01 = add16(scores_phys[k], scores_phys[k + 8]);
            let b23 = add16(scores_phys[k + 16], scores_phys[k + 24]);
            let b45 = add16(scores_phys[k + 32], scores_phys[k + 40]);
            let b67 = add16(scores_phys[k + 48], scores_phys[k + 56]);
            add16(add16(add16(b01, b23), b45), b67)
        };
        let even = add16(add16(add16(pair(0, 0), pair(1, 0)), pair(2, 0)), pair(3, 0));
        let odd = add16(add16(add16(pair(0, 1), pair(1, 1)), pair(2, 1)), pair(3, 1));
        let total = add16(even, odd);
        let rcp = round_f16(1.0 / total);
        let mut w_phys = [0.0f32; 64];
        for p_key in 0..64 {
            let code = e4m3_from_f16_bits(f16_bits(round_f16(scores_phys[p_key] * rcp)));
            w_phys[p_key] = e4m3_to_f32_zero_nan(code);
        }
        for c in 0..32 {
            let mut val = 0.0f32;
            for g in 0..4 {
                let mut w = [0.0f32; 16];
                let mut v = [0.0f32; 16];
                for i in 0..16 {
                    w[i] = w_phys[g * 16 + i];
                    v[i] = v_phys[g * 16 + i][c];
                }
                val = ada_fp8_fdpa16(&w, &v, val);
            }
            out[q_local * 32 + c] = e4m3_from_f32(val);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_standard_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn permutations_are_bijections() {
        for k in 0..128 {
            assert_eq!(inverse_packed_input_index(packed_input_index(k)), k);
            assert_eq!(packed_input_index(inverse_packed_input_index(k)), k);
        }
        for t in 0..64 {
            assert_eq!(inverse_tiled_token(tiled_token(t)), t);
            assert_eq!(tiled_token(inverse_tiled_token(t)), t);
        }
        let mut seen = vec![false; 128 * 256];
        for k in 0..128 {
            for n in 0..256 {
                let idx = packed_weight_index(k, n, 256) as usize;
                assert!(!seen[idx]);
                seen[idx] = true;
            }
        }
        assert!(seen.into_iter().all(|v| v));
    }

    #[test]
    fn e4m3_encoding_edge_cases() {
        assert_eq!(e4m3_from_f16_bits(0x3c00), 0x38); // 1.0
        assert_eq!(e4m3_from_f16_bits(0x0000), 0x00); // +0.0
        assert_eq!(e4m3_from_f16_bits(0x8000), 0x80); // -0.0 survives
        assert_eq!(e4m3_from_f16_bits(f16_bits(448.0)), 0x7e);
        assert_eq!(e4m3_from_f16_bits(f16_bits(1000.0)), 0x7e);
        assert_eq!(e4m3_from_f16_bits(f16_bits(-1000.0)), 0xfe);
        assert_eq!(e4m3_from_f16_bits(0x7c00), 0x7e); // +inf saturates
        assert_eq!(e4m3_from_f16_bits(0xfc00), 0xfe); // -inf saturates
        assert_eq!(e4m3_from_f16_bits(0x7e00), 0x00); // NaN -> +0
        assert_eq!(e4m3_from_f16_bits(0xfe00), 0x00); // -NaN -> +0
    }

    #[test]
    fn json_roundtrip_basics() {
        let v = JsonValue::parse(r#"{"a":1,"b":-2.5,"c":[true,false,null,"hi\n"]}"#).unwrap();
        assert_eq!(v.get("a").and_then(JsonValue::as_i64), Some(1));
        assert_eq!(v.get("b").and_then(JsonValue::as_f64), Some(-2.5));
        assert_eq!(v.get("c").unwrap().as_array().unwrap().len(), 4);
    }
}
