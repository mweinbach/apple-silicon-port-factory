// Adapted from Wine 12.0-rc2 dlls/msvcp90/math.c.
// Copyright 2011 Alexandre Julliard.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! The exported VC6 through VC10 numeric_limits specializations use Win64
//! scalar widths. In particular, long has 32 bits and long double is binary64.
//! Later libraries implement these operations in the caller's headers.

use std::ffi::c_void;

// _Num_base and its subclasses are empty. Assignment returns the left-hand
// reference. Copying even one byte could overwrite a derived data member.
pub(in crate::misc) unsafe extern "win64" fn assign(
    this: *mut c_void,
    _other: *const c_void,
) -> *mut c_void {
    this
}

// Integer specializations have no NaN, infinity, subnormal or rounding
// error. All six queries return the integer value zero in the destination
// type. For integers, lowest() and min() denote the same limit.
macro_rules! integer {
    ($name:ident, $ty:ty, $min:expr, $max:expr) => {
        pub(in crate::misc) mod $name {
            pub(in crate::misc) unsafe extern "win64" fn min() -> $ty {
                $min
            }

            pub(in crate::misc) unsafe extern "win64" fn max() -> $ty {
                $max
            }

            pub(in crate::misc) unsafe extern "win64" fn zero() -> $ty {
                0
            }
        }
    };
}

integer!(signed8, i8, i8::MIN, i8::MAX);
integer!(unsigned8, u8, 0, u8::MAX);
integer!(signed16, i16, i16::MIN, i16::MAX);
integer!(unsigned16, u16, 0, u16::MAX);
integer!(signed32, i32, i32::MIN, i32::MAX);
integer!(unsigned32, u32, 0, u32::MAX);
integer!(signed64, i64, i64::MIN, i64::MAX);
integer!(unsigned64, u64, 0, u64::MAX);
integer!(boolean, u8, 0, 1);

macro_rules! real {
    ($name:ident, $ty:ty, $qnan:expr, $snan:expr) => {
        // A bridge with no arguments uses none of its incoming slots.
        #[allow(unused_variables, unused_mut)]
        pub(in crate::misc) mod $name {
            macro_rules! query {
                ($func:ident, $entry:ident, $value:expr) => {
                    pub(in crate::misc) unsafe extern "win64" fn $func() -> $ty {
                        $value
                    }
                    crate::win64_bridge!(fn $func() -> $ty);
                    pub(in crate::misc) const $entry: *const () = crate::bridge_entry!($func);
                };
            }

            query!(denorm_min, DENORM_MIN, <$ty>::from_bits(1));
            query!(epsilon, EPSILON, <$ty>::EPSILON);
            query!(infinity, INFINITY, <$ty>::INFINITY);
            query!(lowest, LOWEST, <$ty>::MIN);
            query!(max, MAX, <$ty>::MAX);
            query!(min, MIN, <$ty>::MIN_POSITIVE);
            query!(quiet_nan, QUIET_NAN, <$ty>::from_bits($qnan));
            query!(round_error, ROUND_ERROR, 0.5);
            query!(signaling_nan, SIGNALING_NAN, <$ty>::from_bits($snan));
        }
    };
}

real!(binary32, f32, 0x7fc0_0000, 0x7f80_0001);
real!(binary64, f64, 0x7ff8_0000_0000_0000, 0x7ff0_0000_0000_0001);

// Each data export addresses a separate, read-only C++ static member.
// These are individual scalar imports, not a guest-facing object layout.
// _Num_int_base and _Num_float_base used different flags in these releases
// than later headers, including is_modulo, tinyness_before, and traps.
#[derive(Clone, Copy)]
pub(in crate::misc) struct Properties {
    pub digits: i32,
    pub digits10: i32,
    pub min_exponent: i32,
    pub max_exponent: i32,
    pub min_exponent10: i32,
    pub max_exponent10: i32,
    pub radix: i32,
    pub has_denorm: i32,
    pub round_style: i32,
    pub has_denorm_loss: u8,
    pub has_infinity: u8,
    pub has_quiet_nan: u8,
    pub has_signaling_nan: u8,
    pub is_bounded: u8,
    pub is_exact: u8,
    pub is_iec559: u8,
    pub is_integer: u8,
    pub is_modulo: u8,
    pub is_signed: u8,
    pub is_specialized: u8,
    pub tinyness_before: u8,
    pub traps: u8,
}

pub(in crate::misc) static BASE: Properties = Properties {
    digits: 0,
    digits10: 0,
    min_exponent: 0,
    max_exponent: 0,
    min_exponent10: 0,
    max_exponent10: 0,
    radix: 0,
    has_denorm: 0,
    round_style: 0,
    has_denorm_loss: 0,
    has_infinity: 0,
    has_quiet_nan: 0,
    has_signaling_nan: 0,
    is_bounded: 0,
    is_exact: 0,
    is_iec559: 0,
    is_integer: 0,
    is_modulo: 0,
    is_signed: 0,
    is_specialized: 0,
    tinyness_before: 0,
    traps: 0,
};

pub(in crate::misc) static INTEGER: Properties = Properties {
    radix: 2,
    is_bounded: 1,
    is_exact: 1,
    is_integer: 1,
    is_modulo: 1,
    is_specialized: 1,
    ..BASE
};

pub(in crate::misc) static FLOATING: Properties = Properties {
    radix: 2,
    has_denorm: 1,  // denorm_present
    round_style: 1, // round_to_nearest
    has_denorm_loss: 1,
    has_infinity: 1,
    has_quiet_nan: 1,
    has_signaling_nan: 1,
    is_bounded: 1,
    is_iec559: 1,
    is_signed: 1,
    is_specialized: 1,
    tinyness_before: 1,
    traps: 1,
    ..BASE
};

const fn integral(digits: i32, digits10: i32, signed: bool) -> Properties {
    Properties {
        digits,
        digits10,
        is_signed: signed as u8,
        is_modulo: (digits != 1) as u8,
        ..INTEGER
    }
}

pub(in crate::misc) static BOOL: Properties = integral(1, 0, false);
pub(in crate::misc) static SIGNED_CHAR: Properties = integral(7, 2, true);
pub(in crate::misc) static CHAR: Properties = integral(7, 2, true);
pub(in crate::misc) static UCHAR: Properties = integral(8, 2, false);
pub(in crate::misc) static SHORT: Properties = integral(15, 4, true);
pub(in crate::misc) static USHORT: Properties = integral(16, 4, false);
pub(in crate::misc) static WCHAR: Properties = integral(16, 4, false);
pub(in crate::misc) static INT: Properties = integral(31, 9, true);
pub(in crate::misc) static UINT: Properties = integral(32, 9, false);
pub(in crate::misc) static LONG: Properties = integral(31, 9, true);
pub(in crate::misc) static ULONG: Properties = integral(32, 9, false);
pub(in crate::misc) static INT64: Properties = integral(63, 18, true);
pub(in crate::misc) static UINT64: Properties = integral(64, 18, false);

macro_rules! fp_properties {
    ($name:ident, $ty:ty) => {
        pub(in crate::misc) static $name: Properties = Properties {
            digits: <$ty>::MANTISSA_DIGITS as i32,
            digits10: <$ty>::DIGITS as i32,
            min_exponent: <$ty>::MIN_EXP,
            max_exponent: <$ty>::MAX_EXP,
            min_exponent10: <$ty>::MIN_10_EXP,
            max_exponent10: <$ty>::MAX_10_EXP,
            ..FLOATING
        };
    };
}

fp_properties!(FLOAT, f32);
fp_properties!(DOUBLE, f64);
fp_properties!(LONG_DOUBLE, f64);

#[cfg(test)]
mod tests {
    use super::*;

    fn address(dll: &str, name: &str) -> *const () {
        crate::lookup(dll, name).unwrap_or_else(|| panic!("{dll}!{name}"))
    }

    fn query(dll: &str, method: &str, tag: &str) -> *const () {
        address(
            dll,
            &format!("?{method}@?$numeric_limits@{tag}@std@@SA{tag}XZ"),
        )
    }

    #[test]
    fn typed_integer_queries_preserve_signed_widths_and_empty_assignment() {
        unsafe {
            for version in [60, 80, 90, 100] {
                let dll = &format!("msvcp{version}.dll");
                macro_rules! check {
                    ($tag:literal, $ty:ty, $min:expr, $max:expr) => {{
                        let call = |name: &str| {
                            let function: unsafe extern "win64" fn() -> $ty =
                                std::mem::transmute(query(dll, name, $tag));
                            function()
                        };
                        assert_eq!(call("min"), $min);
                        assert_eq!(call("max"), $max);
                        for method in [
                            "infinity",
                            "denorm_min",
                            "epsilon",
                            "round_error",
                            "quiet_NaN",
                            "signaling_NaN",
                        ] {
                            assert_eq!(call(method), 0);
                        }
                        if version == 100 {
                            assert_eq!(call("lowest"), $min);
                        }
                    }};
                }
                check!("C", i8, i8::MIN, i8::MAX);
                check!("D", i8, i8::MIN, i8::MAX);
                check!("E", u8, 0, u8::MAX);
                check!("F", i16, i16::MIN, i16::MAX);
                check!("G", u16, 0, u16::MAX);
                check!("H", i32, i32::MIN, i32::MAX);
                check!("I", u32, 0, u32::MAX);
                check!("J", i32, i32::MIN, i32::MAX);
                check!("K", u32, 0, u32::MAX);
                check!("_N", u8, 0, 1);
                if version >= 80 {
                    check!("_J", i64, i64::MIN, i64::MAX);
                    check!("_K", u64, 0, u64::MAX);
                    check!("_W", u16, 0, u16::MAX);
                }
                let p = address(dll, "??4_Num_int_base@std@@QEAAAEAU01@AEBU01@@Z");
                let op: unsafe extern "win64" fn(*mut c_void, *const c_void) -> *mut c_void =
                    std::mem::transmute(p);
                let mut bytes = [0xac, 0x33, 0x44, 0x55];
                let dst = bytes.as_mut_ptr().add(1).cast::<c_void>();
                assert_eq!(op(dst, bytes.as_ptr().add(2).cast()), dst);
                assert_eq!(bytes, [0xac, 0x33, 0x44, 0x55]);
            }
        }
    }

    // Call the registered bridge itself to observe the XMM result without
    // accidentally quieting a signaling NaN in a numeric comparison.
    macro_rules! fp_result {
        ($ptr:expr, $ty:ty) => {{
            #[cfg(target_arch = "aarch64")]
            {
                let f: unsafe extern "C" fn(
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    u64,
                    f64,
                    f64,
                    f64,
                    f64,
                ) -> $ty = std::mem::transmute($ptr);
                f(
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1.0, 2.0, 3.0, 4.0,
                )
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                let f: unsafe extern "win64" fn() -> $ty = std::mem::transmute($ptr);
                f()
            }
        }};
    }

    #[test]
    fn floating_queries_and_data_preserve_windows_encodings() {
        unsafe {
            for version in [60, 80, 90, 100] {
                let dll = &format!("msvcp{version}.dll");
                let single = |name: &str| fp_result!(query(dll, name, "M"), f32).to_bits();
                assert_eq!(single("denorm_min"), 1);
                assert_eq!(single("epsilon"), 0x3400_0000);
                assert_eq!(single("min"), 0x0080_0000);
                assert_eq!(single("max"), 0x7f7f_ffff);
                assert_eq!(single("infinity"), 0x7f80_0000);
                assert_eq!(single("quiet_NaN"), 0x7fc0_0000);
                assert_eq!(single("signaling_NaN"), 0x7f80_0001);
                assert_eq!(single("round_error"), 0x3f00_0000);
                if version == 100 {
                    assert_eq!(single("lowest"), 0xff7f_ffff);
                }
                for tag in ["N", "O"] {
                    let double = |name: &str| fp_result!(query(dll, name, tag), f64).to_bits();
                    assert_eq!(double("denorm_min"), 1);
                    assert_eq!(double("epsilon"), 0x3cb0_0000_0000_0000);
                    assert_eq!(double("min"), 0x0010_0000_0000_0000);
                    assert_eq!(double("max"), 0x7fef_ffff_ffff_ffff);
                    assert_eq!(double("infinity"), 0x7ff0_0000_0000_0000);
                    assert_eq!(double("quiet_NaN"), 0x7ff8_0000_0000_0000);
                    assert_eq!(double("signaling_NaN"), 0x7ff0_0000_0000_0001);
                    assert_eq!(double("round_error"), 0x3fe0_0000_0000_0000);
                    if version == 100 {
                        assert_eq!(double("lowest"), 0xffef_ffff_ffff_ffff);
                    }
                }
                if version == 60 {
                    continue;
                }
                for (tag, bits, digits) in [
                    ("D", 7, 2),
                    ("_W", 16, 4),
                    ("J", 31, 9),
                    ("_K", 64, 18),
                    ("_N", 1, 0),
                    ("M", 24, 6),
                    ("N", 53, 15),
                    ("O", 53, 15),
                ] {
                    for (field, expected) in [("digits", bits), ("digits10", digits)] {
                        let symbol = format!("?{field}@?$numeric_limits@{tag}@std@@2HB");
                        assert_eq!(
                            address(dll, &symbol).cast::<i32>().read_unaligned(),
                            expected
                        );
                    }
                }
                for (symbol, value) in [
                    ("?min_exponent@?$numeric_limits@M@std@@2HB", -125),
                    ("?min_exponent10@?$numeric_limits@O@std@@2HB", -307),
                    ("?max_exponent@?$numeric_limits@N@std@@2HB", 1024),
                    ("?max_exponent10@?$numeric_limits@M@std@@2HB", 38),
                    (
                        "?has_denorm@_Num_float_base@std@@2W4float_denorm_style@2@B",
                        1,
                    ),
                    ("?round_style@_Num_base@std@@2W4float_round_style@2@B", 0),
                ] {
                    assert_eq!(address(dll, symbol).cast::<i32>().read_unaligned(), value);
                }
                for (symbol, value) in [
                    ("?is_signed@?$numeric_limits@D@std@@2_NB", 1),
                    ("?is_signed@?$numeric_limits@_W@std@@2_NB", 0),
                    ("?is_modulo@_Num_int_base@std@@2_NB", 1),
                    ("?is_modulo@?$numeric_limits@_N@std@@2_NB", 0),
                    ("?has_denorm_loss@_Num_float_base@std@@2_NB", 1),
                    ("?tinyness_before@_Num_float_base@std@@2_NB", 1),
                ] {
                    assert_eq!(address(dll, symbol).cast::<u8>().read_unaligned(), value);
                }
            }
        }
    }
}
