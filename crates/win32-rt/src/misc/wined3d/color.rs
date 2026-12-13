//! CPU surface codecs. Bit widths and shifts follow Wine 12
//! dlls/wined3d/utils.c and include/wine/wined3d.h.
use super::*;
use crate::d3d11::sm5::{f16_to_f32, f32_to_f16};

pub(super) type Color = [f32; 4];
#[derive(Clone, Copy)]
enum Encoding {
    Unorm,
    Srgb,
    Snorm,
    Float,
    Integer,
}
#[derive(Clone, Copy)]
pub(super) struct Codec {
    pub size: usize,
    bits: [u8; 4],
    shift: [u8; 4],
    encoding: Encoding,
    pad: u128,
    luma: bool,
}

impl Codec {
    pub fn new(f: u32) -> Option<Self> {
        use Encoding::*;
        let uniform = |n: u8, k: usize, encoding| {
            let mut widths = [0; 4];
            widths[..k].fill(n);
            (widths, [0, n, 2 * n, 3 * n], encoding)
        };
        let (bits, shift, encoding) = match f {
            1 | BGRA | BGRX | 121 | 123 => (
                [8, 8, 8, if matches!(f, BGRA | 121) { 8 } else { 0 }],
                [16, 8, 0, 24],
                if matches!(f, 121 | 123) { Srgb } else { Unorm },
            ),
            2 | 117 => ([5, 5, 5, u8::from(f == 117)], [10, 5, 0, 15], Unorm),
            3 | 6 => ([4, 4, 4, if f == 3 { 4 } else { 0 }], [8, 4, 0, 12], Unorm),
            4 | 5 => ([3, 3, 2, if f == 5 { 8 } else { 0 }], [5, 2, 0, 8], Unorm),
            7 => ([8, 8, 8, 0], [0, 8, 16, 24], Unorm),
            8 => ([10, 10, 10, 2], [20, 10, 0, 30], Unorm),
            P8 => uniform(8, 1, Integer),
            11 | 91 => uniform(8, 1, Unorm),
            12 => ([8, 0, 0, 8], [0, 0, 0, 8], Unorm),
            13 => ([4, 0, 0, 4], [0, 0, 0, 4], Unorm),
            26 | 86 => uniform(16, 1, Unorm),
            30 => uniform(32, 4, Float),
            31 | 32 => uniform(32, 4, Integer),
            34 => uniform(32, 3, Float),
            35 | 36 => uniform(32, 3, Integer),
            38 => uniform(16, 4, Float),
            39 => uniform(16, 4, Unorm),
            40 | 42 => uniform(16, 4, Integer),
            41 => uniform(16, 4, Snorm),
            44 => uniform(32, 2, Float),
            45 | 46 => uniform(32, 2, Integer),
            52 | 53 => (
                [10, 10, 10, 2],
                [0, 10, 20, 30],
                if f == 52 { Unorm } else { Integer },
            ),
            54 => ([10, 10, 10, 2], [0, 10, 20, 30], Snorm),
            56 => ([11, 11, 10, 0], [0, 11, 22, 0], Float),
            RGBA => uniform(8, 4, Unorm),
            59 => uniform(8, 4, Srgb),
            60 | 62 => uniform(8, 4, Integer),
            61 => uniform(8, 4, Snorm),
            64 => uniform(16, 2, Float),
            65 => uniform(16, 2, Unorm),
            66 | 68 => uniform(16, 2, Integer),
            67 => uniform(16, 2, Snorm),
            71 => uniform(32, 1, Float),
            72 | 73 => uniform(32, 1, Integer),
            79 => uniform(8, 2, Unorm),
            80 | 82 => uniform(8, 2, Integer),
            81 => uniform(8, 2, Snorm),
            84 => uniform(16, 1, Float),
            87 | 89 => uniform(16, 1, Integer),
            88 => uniform(16, 1, Snorm),
            92 | 94 => uniform(8, 1, Integer),
            93 => uniform(8, 1, Snorm),
            A8 => ([0, 0, 0, 8], [0; 4], Unorm),
            RGB565 => ([5, 6, 5, 0], [11, 5, 0, 0], Unorm),
            _ => return None,
        };
        let pad = match f {
            2 => 0x8000,
            6 => 0xf000,
            7 | BGRX | 123 => 0xff000000,
            _ => 0,
        };
        Some(Self {
            size: layout(f)?.bytes as usize,
            bits,
            shift,
            encoding,
            pad,
            luma: matches!(f, 11..=13 | 26),
        })
    }
    pub fn normalized(self) -> bool {
        !matches!(self.encoding, Encoding::Integer)
    }
    pub fn signed_int(format: u32) -> bool {
        matches!(format, 32 | 36 | 42 | 46 | 62 | 68 | 73 | 82 | 89 | 94)
    }
    pub fn decode_int(self, raw: u128, signed: bool) -> [u32; 4] {
        let mut out = [0u32, 0, 0, 1];
        for (i, v) in out.iter_mut().enumerate() {
            let n = self.bits[i];
            if n == 0 {
                continue;
            }
            let mask = (1u128 << n) - 1;
            let x = ((raw >> self.shift[i]) & mask) as u32;
            *v = if signed && n < 32 {
                (((x << (32 - n)) as i32) >> (32 - n)) as u32
            } else {
                x
            };
        }
        out
    }
    pub fn encode_int(self, value: [u32; 4], signed: bool) -> u128 {
        let mut raw = self.pad;
        for (i, &v) in value.iter().enumerate() {
            let n = self.bits[i];
            if n == 0 {
                continue;
            }
            let clamped = if n == 32 {
                v
            } else if signed {
                let lo = -(1i32 << (n - 1));
                let hi = (1i32 << (n - 1)) - 1;
                (v as i32).clamp(lo, hi) as u32
            } else {
                v.min((1u32 << n) - 1)
            };
            let mask = (1u128 << n) - 1;
            raw |= (clamped as u128 & mask) << self.shift[i];
        }
        raw
    }
    pub fn rgb_mask(self) -> u128 {
        (0..3)
            .map(|i| ((1u128 << self.bits[i]) - 1) << self.shift[i])
            .sum()
    }
    pub fn channel_mask(self, mask: u32) -> u128 {
        if mask & 15 == 15 {
            return u128::MAX;
        }
        let mut bits = 0;
        for i in 0..4 {
            if mask & (1 << i) != 0 {
                bits |= ((1u128 << self.bits[i]) - 1) << self.shift[i];
            }
        }
        bits
    }
    pub fn encode_uint(self, value: [u32; 4]) -> u128 {
        let mut raw = self.pad;
        for (i, &v) in value.iter().enumerate() {
            let mask = (1u128 << self.bits[i]) - 1;
            raw |= (v as u128 & mask) << self.shift[i];
        }
        raw
    }
    pub fn encode(self, c: Color) -> u128 {
        let mut components = [0u32; 4];
        for i in 0..4 {
            let n = self.bits[i];
            if n == 0 {
                continue;
            }
            let mut x = c[i];
            components[i] = match self.encoding {
                Encoding::Integer => x as u32,
                Encoding::Float if n == 16 => u32::from(f32_to_f16(x)),
                Encoding::Float if n == 11 => f32_to_ufloat(x, 6),
                Encoding::Float if n == 10 => f32_to_ufloat(x, 5),
                Encoding::Float => x.to_bits(),
                Encoding::Snorm => (x.clamp(-1., 1.) * ((1u32 << (n - 1)) - 1) as f32)
                    .round_ties_even() as i32 as u32,
                _ => {
                    x = x.clamp(0., 1.);
                    if i < 3 && matches!(self.encoding, Encoding::Srgb) {
                        x = if x <= 0.0031308 {
                            12.92 * x
                        } else {
                            1.055 * x.powf(1. / 2.4) - 0.055
                        };
                    }
                    (x * ((1u32 << n) - 1) as f32).round_ties_even() as u32
                }
            };
        }
        self.encode_uint(components)
    }
    pub fn decode(self, raw: u128) -> Color {
        let mut color = [0., 0., 0., 1.];
        for (i, v) in color.iter_mut().enumerate() {
            let n = self.bits[i];
            if n == 0 {
                continue;
            }
            let mask = (1u128 << n) - 1;
            let x = ((raw >> self.shift[i]) & mask) as u32;
            *v = match self.encoding {
                Encoding::Float if n == 16 => f16_to_f32(x as u16),
                Encoding::Float if n == 11 => f16_to_f32((x as u16) << 4),
                Encoding::Float if n == 10 => f16_to_f32((x as u16) << 5),
                Encoding::Float => f32::from_bits(x),
                Encoding::Snorm => {
                    let s = ((x << (32 - n)) as i32) >> (32 - n);
                    (s as f32 / ((1u32 << (n - 1)) - 1) as f32).max(-1.)
                }
                Encoding::Integer => x as f32,
                _ => {
                    let x = x as f32 / mask as f32;
                    if i < 3 && matches!(self.encoding, Encoding::Srgb) {
                        if x <= 0.04045 {
                            x / 12.92
                        } else {
                            ((x + 0.055) / 1.055).powf(2.4)
                        }
                    } else {
                        x
                    }
                }
            };
        }
        if self.luma {
            color[1] = color[0];
            color[2] = color[0];
        }
        color
    }
}

pub(super) unsafe fn load_texel(addr: usize, size: usize) -> u128 {
    let mut bytes = [0u8; 16];
    std::ptr::copy_nonoverlapping(addr as *const u8, bytes.as_mut_ptr(), size);
    u128::from_le_bytes(bytes)
}
pub(super) unsafe fn store_texel(addr: usize, size: usize, value: u128) {
    std::ptr::copy_nonoverlapping(value.to_le_bytes().as_ptr(), addr as *mut u8, size);
}
pub(super) fn texel(s: &Sub, n: usize, x: u32, y: u32, z: u32) -> usize {
    s.addr() + (y * s.row + z * s.slice) as usize + x as usize * n
}
pub(super) fn mix(a: Color, b: Color, t: f32) -> Color {
    std::array::from_fn(|i| {
        if t == 0. {
            a[i]
        } else if t == 1. {
            b[i]
        } else {
            a[i] + (b[i] - a[i]) * t
        }
    })
}

fn f32_to_ufloat(x: f32, mantissa_bits: u32) -> u32 {
    if x.is_nan() {
        return (0x1f << mantissa_bits) | (1 << (mantissa_bits - 1));
    }
    if x <= 0.0 {
        return 0;
    }
    if x.is_infinite() {
        return 0x1f << mantissa_bits;
    }
    let max_finite = (30 << mantissa_bits) | ((1 << mantissa_bits) - 1);
    let bits = x.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127;
    let frac = bits & 0x7f_ffff;
    let drop = 23 - mantissa_bits;
    if exp > 15 {
        return max_finite;
    }
    if exp >= -14 {
        let e = (exp + 15) as u32;
        let mant = frac >> drop;
        let rem = frac & ((1u32 << drop) - 1);
        let half = 1u32 << (drop - 1);
        let packed = (e << mantissa_bits) | mant;
        let rounded = if rem > half || (rem == half && (mant & 1) != 0) {
            packed + 1
        } else {
            packed
        };
        rounded.min(max_finite)
    } else {
        let shift = (-14 - exp) as u32 + drop;
        if shift >= 32 {
            return 0;
        }
        let sig = 0x80_0000 | frac;
        let mant = sig >> shift;
        let rem = sig & ((1u32 << shift) - 1);
        let half = 1u32 << (shift - 1);
        if rem > half || (rem == half && (mant & 1) != 0) {
            mant + 1
        } else {
            mant
        }
    }
}
