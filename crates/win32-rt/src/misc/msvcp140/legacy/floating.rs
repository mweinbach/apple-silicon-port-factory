//! Scalar binary32/binary64 helpers in pre-UCRT C++ libraries.
//!
//! Win64 signatures are also present in the paired Wine 12.0-rc2
//! dlls/msvcm80/msvcm80.spec decorations and Microsoft STL vs-2019-16.5
//! stl/src/xmath.h. The classifications and scaling rules follow xdint,
//! xfdint, xdnorm, xfdnorm and xfdunsca. Work on integer encodings so a
//! signaling NaN, negative zero or subnormal never goes through host FP.

const FINITE: i16 = -1;
const INFINITE: i16 = 1;
const NAN: i16 = 2;

struct Binary {
    fraction: u32,
    bias: i16,
    sign: u64,
}

const SINGLE: Binary = Binary {
    fraction: 23,
    bias: 127,
    sign: 1 << 31,
};
const DOUBLE: Binary = Binary {
    fraction: 52,
    bias: 1023,
    sign: 1 << 63,
};

impl Binary {
    fn mask(&self) -> u64 {
        (1 << self.fraction) - 1
    }

    fn exponent(&self, bits: u64) -> i16 {
        ((bits & (self.sign - 1)) >> self.fraction) as i16
    }

    fn special(&self, bits: u64) -> Option<i16> {
        if bits & (self.sign - 1) == 0 {
            Some(0)
        } else if self.exponent(bits) == 2 * self.bias + 1 {
            Some(if bits & self.mask() == 0 {
                INFINITE
            } else {
                NAN
            })
        } else {
            None
        }
    }

    // Discard the existing exponent, shift the leading fraction bit into
    // the implicit position, and return its adjusted biased exponent.
    fn normalize(&self, bits: u64) -> (u64, i16) {
        let sign = bits & self.sign;
        let mantissa = bits & self.mask();
        if mantissa == 0 {
            return (sign, 1);
        }
        let shift = self.fraction - mantissa.ilog2();
        (sign | ((mantissa << shift) & self.mask()), 1 - shift as i16)
    }

    fn unscale(&self, bits: u64) -> (u64, i16, i16) {
        if let Some(class) = self.special(bits) {
            return (bits, 0, class);
        }
        let field = self.exponent(bits);
        let (fraction, exponent) = if field == 0 {
            self.normalize(bits)
        } else {
            (bits & (self.sign | self.mask()), field)
        };
        let half = self.bias - 1;
        (
            fraction | ((half as u64) << self.fraction),
            exponent - half,
            FINITE,
        )
    }

    // Test the discarded bits, not the resulting value. The STL stores its
    // computed bit count in a short even at the extremes of the scale input.
    fn drop_fraction(&self, bits: u64, scale: i16) -> (u64, i16) {
        if let Some(class) = self.special(bits) {
            return (bits, class);
        }
        let count = (self.bias + self.fraction as i16 - self.exponent(bits)).wrapping_sub(scale);
        if count <= 0 {
            return (bits, 0);
        }
        let kept = if count > self.fraction as i16 {
            bits & self.sign
        } else {
            bits & (u64::MAX << count)
        };
        (kept, if kept == bits { 0 } else { FINITE })
    }
}

pub(crate) unsafe extern "win64" fn dnorm(words: *mut u16) -> i16 {
    let value = words.cast::<u64>();
    let (result, exponent) = DOUBLE.normalize(value.read_unaligned());
    value.write_unaligned(result);
    exponent
}

pub(crate) unsafe extern "win64" fn fdnorm(words: *mut u16) -> i16 {
    let value = words.cast::<u32>();
    let (result, exponent) = SINGLE.normalize(value.read_unaligned() as u64);
    value.write_unaligned(result as u32);
    exponent
}

pub(in crate::misc) unsafe extern "win64" fn dunscale(power: *mut i16, value: *mut f64) -> i16 {
    let words = value.cast::<u64>();
    let (result, exponent, class) = DOUBLE.unscale(words.read_unaligned());
    if class == FINITE {
        words.write_unaligned(result);
    }
    power.write_unaligned(exponent);
    class
}

pub(in crate::misc) unsafe extern "win64" fn fdunscale(power: *mut i16, value: *mut f32) -> i16 {
    let words = value.cast::<u32>();
    let (result, exponent, class) = SINGLE.unscale(words.read_unaligned() as u64);
    if class == FINITE {
        words.write_unaligned(result as u32);
    }
    power.write_unaligned(exponent);
    class
}

pub(in crate::misc) unsafe extern "win64" fn dint(value: *mut f64, scale: i16) -> i16 {
    let words = value.cast::<u64>();
    let (result, class) = DOUBLE.drop_fraction(words.read_unaligned(), scale);
    if class == FINITE {
        words.write_unaligned(result);
    }
    class
}

pub(in crate::misc) unsafe extern "win64" fn fdint(value: *mut f32, scale: i16) -> i16 {
    let words = value.cast::<u32>();
    let (result, class) = SINGLE.drop_fraction(words.read_unaligned() as u64, scale);
    if class == FINITE {
        words.write_unaligned(result as u32);
    }
    class
}

pub(in crate::misc) unsafe extern "win64" fn plsw(value: *mut f64) -> *mut u16 {
    value.cast()
}

pub(in crate::misc) unsafe extern "win64" fn pmsw(value: *mut f64) -> *mut u16 {
    value.cast::<u16>().wrapping_add(3)
}

pub(in crate::misc) unsafe extern "win64" fn fplsw(value: *mut f32) -> *mut u16 {
    value.cast()
}

pub(in crate::misc) unsafe extern "win64" fn fpmsw(value: *mut f32) -> *mut u16 {
    value.cast::<u16>().wrapping_add(1)
}

// Microsoft STL xpoly.cpp and xlpoly.cpp accept a degree, so even degree
// zero reads one coefficient. _LPoly uses Win64's binary64 long double.
pub(in crate::misc) unsafe extern "win64" fn poly(
    x: f64,
    coefficients: *const f64,
    degree: i32,
) -> f64 {
    let mut value = coefficients.read_unaligned();
    for i in 1..=degree {
        value = value * x + coefficients.add(i as usize).read_unaligned();
    }
    value
}
crate::win64_bridge!(fn poly(f64, *const f64, i32) -> f64);

// The VC8 double-underscore entry points are the internal decimal
// conversions. The single-underscore variants go through strtod and
// report a CRT errno. These instead accumulate base-10^9 words and
// merge a range flag into an initially clear status word.
macro_rules! decimal80 {
    ($name:ident, $ty:ty, $count:literal, $scale:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $name(
            source: *const u8,
            end: *mut *mut u8,
            power: i32,
            error: *mut i32,
        ) -> $ty {
            let mut cursor = source;
            let kind = super::tentox::stopfx::<false>(&mut cursor, end);
            if !error.is_null() {
                error.write_unaligned(0);
            }
            if !end.is_null() {
                end.write_unaligned(std::ptr::null_mut());
            }
            let result = match kind & !8 {
                1 => {
                    let mut words = [0i32; $count + 1];
                    let count =
                        super::tentox::stoflt(source, cursor, end, words.as_mut_ptr(), $count);
                    let mut value: $ty = 0.0;
                    for &word in &words[1..][..count as usize] {
                        value = value * 1e9 + word as $ty;
                    }
                    super::tentox::$scale(value, words[0].wrapping_add(power), error)
                }
                3 => <$ty>::INFINITY,
                4 => <$ty>::NAN,
                _ => 0.0,
            };
            if kind & 8 != 0 {
                -result
            } else {
                result
            }
        }
    };
}

decimal80!(stod80, f64, 2, dtentox);
decimal80!(stof80, f32, 1, fdtentox);
crate::win64_bridge!(fn stod80(*const u8, *mut *mut u8, i32, *mut i32) -> f64);
crate::win64_bridge!(fn stof80(*const u8, *mut *mut u8, i32, *mut i32) -> f32);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_vc8_decimal_uses_legacy_prefixes_and_a_range_bit() {
        unsafe {
            let source = b" -123456789.875e+2x\0";
            let mut end = std::ptr::null_mut();
            let mut guarded = [0x73u8; 6];
            let error = guarded.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(stod80(source.as_ptr(), &mut end, -2, error), -123456789.875);
            assert_eq!(end.cast_const(), source.as_ptr().add(18));
            assert_eq!(error.read_unaligned(), 0);
            let hex = b"0x12\0";
            assert_eq!(stof80(hex.as_ptr(), &mut end, 0, error), 0.0);
            assert_eq!(end.cast_const(), hex.as_ptr().add(1));
            let old = crate::ucrt::errno::get();
            assert_eq!(
                stof80(b"1e99\0".as_ptr(), &mut end, 0, error),
                f32::INFINITY
            );
            assert_eq!(error.read_unaligned(), 1);
            assert_eq!(crate::ucrt::errno::get(), crate::ucrt::errno::ERANGE);
            crate::ucrt::errno::set(old);
            assert_eq!((guarded[0], guarded[5]), (0x73, 0x73));
        }
    }

    #[test]
    fn normalize_and_unscale_each_subnormal_power_of_two() {
        for format in [&SINGLE, &DOUBLE] {
            for sign in [0, format.sign] {
                for i in 0..format.fraction {
                    let bits = sign | 1 << i;
                    let expected = 1 + i as i16 - format.fraction as i16;
                    assert_eq!(format.normalize(bits), (sign, expected));
                    let half = format.bias - 1;
                    assert_eq!(
                        format.unscale(bits),
                        (
                            sign | ((half as u64) << format.fraction),
                            expected - half,
                            FINITE
                        )
                    );
                }
                assert_eq!(format.normalize(sign), (sign, 1));
                let max_subnormal = sign | format.mask();
                assert_eq!(format.normalize(max_subnormal), (max_subnormal - 1, 0));
                let infinity = sign | ((format.sign - 1) & !format.mask());
                for (bits, kind) in [(sign, 0), (infinity, INFINITE), (infinity + 7, NAN)] {
                    assert_eq!(format.unscale(bits), (bits, 0, kind));
                    assert_eq!(format.drop_fraction(bits, -4), (bits, kind));
                }
            }
        }
    }

    #[test]
    fn scaled_fractions_report_lost_bits_including_signed_zero() {
        for (input, scale, result, class) in [
            (-3.75, 0, -3.0, FINITE),
            (-3.75, 1, -3.5, FINITE),
            (-3.75, 2, -3.75, 0),
            (-3.75, -2, -0.0, FINITE),
            (7.0, -1, 6.0, FINITE),
            (3.0, 0, 3.0, 0),
            (1.0, i16::MAX, 1.0, 0),
            (1.0, i16::MIN, 1.0, 0),
        ] {
            assert_eq!(
                DOUBLE.drop_fraction(f64::to_bits(input), scale),
                (f64::to_bits(result), class)
            );
            assert_eq!(
                SINGLE.drop_fraction((input as f32).to_bits() as u64, scale),
                ((result as f32).to_bits() as u64, class)
            );
        }
    }

    #[test]
    fn odd_word_views_and_degree_counted_polynomial() {
        let mut bytes = [0xe5u8; 26];
        let mut exponents = [0xacu8; 4];
        unsafe {
            let table = bytes.as_mut_ptr().add(1).cast::<f64>();
            for (i, coefficient) in [2.0, -3.0, 4.0].into_iter().enumerate() {
                table.add(i).write_unaligned(coefficient);
            }
            assert_eq!(poly(3.5, table, 2), 18.0);
            assert_eq!(poly(f64::NAN, table, 0), 2.0);
            assert_eq!(poly(2.0, table, -1), 2.0);
            assert_eq!(pmsw(table).read_unaligned(), 0x4000);
            assert_eq!(plsw(table).read_unaligned(), 0);
            let power = exponents.as_mut_ptr().add(1).cast::<i16>();
            assert_eq!(dunscale(power, table.add(1)), FINITE);
            assert_eq!(power.read_unaligned(), 2);
            assert_eq!(table.add(1).read_unaligned(), -0.75);
            assert_eq!(dint(table.add(1), 0), FINITE);
            assert_eq!(table.add(1).read_unaligned().to_bits(), (-0.0f64).to_bits());
            assert_eq!(dnorm(table.add(1).cast()), 1);
            let single = table.cast::<f32>();
            single.write_unaligned(-6.0);
            assert_eq!(fpmsw(single).read_unaligned(), 0xc0c0);
            assert_eq!(fplsw(single).read_unaligned(), 0);
            assert_eq!(fdunscale(power, single), FINITE);
            assert_eq!(power.read_unaligned(), 3);
            assert_eq!(single.read_unaligned(), -0.75);
            assert_eq!(fdint(single, 1), FINITE);
            assert_eq!(single.read_unaligned(), -0.5);
            assert_eq!(fdnorm(single.cast()), 1);
            assert_eq!(single.read_unaligned().to_bits(), (-0.0f32).to_bits());
        }
        assert_eq!([bytes[0], bytes[25]], [0xe5; 2]);
        assert_eq!([exponents[0], exponents[3]], [0xac; 2]);
    }
}
