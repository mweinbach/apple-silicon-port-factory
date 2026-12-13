// Adapted from Wine 12.0-rc2 dlls/msvcp90/math.c and the msvcp60,
// msvcp80 and msvcp90 Win64 export specifications.
// Copyright 2011 Alexandre Julliard.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Scalar helpers used in the older std::complex implementations. VC6 calls
//! the class _Ctr, VC8 and VC9 use _Ctraits. Plain unary and binary functions
//! use CRT math directly, including its mixed FP and integer ldexp entry.
//! The scaled _Exp methods have a signed short exponent in both the MSVC
//! manglings and the complex header. The one-argument _Nanv / _Infv methods
//! are distinct from the no-argument functions in later headers.

pub(in crate::misc) unsafe extern "win64" fn float_is_inf(value: f32) -> u8 {
    u8::from(value.is_infinite())
}

pub(in crate::misc) unsafe extern "win64" fn double_is_inf(value: f64) -> u8 {
    u8::from(value.is_infinite())
}

pub(in crate::misc) unsafe extern "win64" fn float_is_nan(value: f32) -> u8 {
    u8::from(value.is_nan())
}

pub(in crate::misc) unsafe extern "win64" fn double_is_nan(value: f64) -> u8 {
    u8::from(value.is_nan())
}

// These constants are addressable static data in the x64 DLLs. The two
// _X terms split 1 + sqrt(2). _Cm is the high term of log(2).
pub(in crate::misc) static CM_F: f32 = f32::from_bits(0x3f31_7200);
pub(in crate::misc) static CM_D: f64 = f64::from_bits(0x3fe6_2e40_0000_0000);
pub(in crate::misc) static R2_F: f32 = std::f32::consts::SQRT_2;
pub(in crate::misc) static R2_D: f64 = std::f64::consts::SQRT_2;
pub(in crate::misc) static XH_F: f32 = f32::from_bits(0x401a_8241);
pub(in crate::misc) static XH_D: f64 = f64::from_bits(0x4003_5048_16f0_068e);
pub(in crate::misc) static XL_F: f32 = f32::from_bits(0x3763_89f3);
pub(in crate::misc) static XL_D: f64 = f64::from_bits(0x3eec_713e_5d62_3e2b);

// VC6 uses the negative indefinite encoding for its quiet NaN constants.
pub(in crate::misc) static QNAN60_F: f32 = f32::from_bits(0xffc0_0000);
pub(in crate::misc) static QNAN60_D: f64 = f64::from_bits(0xfff8_0000_0000_0000);

pub(in crate::misc) extern "win64" fn float_inf(_: f32) -> f32 {
    f32::INFINITY
}

pub(in crate::misc) extern "win64" fn double_inf(_: f64) -> f64 {
    f64::INFINITY
}

pub(in crate::misc) extern "win64" fn float_nan<const V: u32>(_: f32) -> f32 {
    if V == 60 {
        QNAN60_F
    } else {
        f32::NAN
    }
}

pub(in crate::misc) extern "win64" fn double_nan<const V: u32>(_: f64) -> f64 {
    if V == 60 {
        QNAN60_D
    } else {
        f64::NAN
    }
}

#[cfg(test)]
mod tests {
    use std::mem::transmute;

    fn entry(dll: &str, method: &str, ty: &str, signature: &str) -> *const () {
        let class = if dll == "msvcp60.dll" {
            "_Ctr"
        } else {
            "_Ctraits"
        };
        let name = format!("?{method}@?${class}@{ty}@std@@SA{signature}@Z");
        crate::lookup(dll, &name).unwrap_or_else(|| panic!("{dll}!{name}"))
    }

    #[test]
    fn static_complex_values_and_special_value_signs_follow_the_dll() {
        unsafe {
            for dll in ["msvcp60.dll", "msvcp80.dll", "msvcp90.dll"] {
                let nan_f: extern "win64" fn(f32) -> f32 =
                    transmute(entry(dll, "_Nanv", "M", "MM"));
                let nan: extern "win64" fn(f64) -> f64 = transmute(entry(dll, "_Nanv", "N", "NN"));
                let inf: extern "win64" fn(f64) -> f64 = transmute(entry(dll, "_Infv", "O", "OO"));
                assert_eq!(
                    nan(-1.0).to_bits(),
                    crate::lookup(dll, "_Nan")
                        .unwrap()
                        .cast::<u64>()
                        .read_unaligned()
                );
                assert_eq!(
                    nan_f(-1.0).to_bits(),
                    crate::lookup(dll, "_FNan")
                        .unwrap()
                        .cast::<u32>()
                        .read_unaligned()
                );
                assert_eq!(nan(0.0).is_sign_negative(), dll == "msvcp60.dll");
                assert_eq!(inf(f64::NEG_INFINITY), f64::INFINITY);
                let cm = crate::lookup(
                    dll,
                    "?_Cm@?5???$log@N@std@@YA?AV?$complex@N@1@AEBV21@@Z@4NB",
                )
                .unwrap()
                .cast::<f64>();
                assert_eq!(cm.read_unaligned(), 0.693145751953125);
            }
            assert_eq!((super::XH_D + super::XL_D).to_bits(), 0x4003_504f_333f_9de7);
            assert_eq!(super::XH_F + super::XL_F, 1.0 + super::R2_F);
        }
    }

    #[test]
    fn fp_classification_exports_distinguish_special_and_finite_inputs() {
        unsafe {
            for dll in ["msvcp60.dll", "msvcp80.dll", "msvcp90.dll"] {
                let is_nan: unsafe extern "win64" fn(f32) -> u8 =
                    transmute(entry(dll, "_Isnan", "M", "_NM"));
                let is_inf: unsafe extern "win64" fn(f32) -> u8 =
                    transmute(entry(dll, "_Isinf", "M", "_NM"));
                for x in [0.0, -0.0, f32::MIN, f32::from_bits(1)] {
                    assert_eq!((is_nan(x), is_inf(x)), (0, 0));
                }
                assert_eq!(
                    (is_nan(f32::NEG_INFINITY), is_inf(f32::NEG_INFINITY)),
                    (0, 1)
                );
                let nan = f32::from_bits(0xff80_0123);
                assert_eq!((is_nan(nan), is_inf(nan)), (1, 0));
                for tag in ["N", "O"] {
                    let sig = format!("_N{tag}");
                    let is_nan: unsafe extern "win64" fn(f64) -> u8 =
                        transmute(entry(dll, "_Isnan", tag, &sig));
                    let is_inf: unsafe extern "win64" fn(f64) -> u8 =
                        transmute(entry(dll, "_Isinf", tag, &sig));
                    for x in [0.0, -0.0, f64::MAX, f64::from_bits(1)] {
                        assert_eq!((is_nan(x), is_inf(x)), (0, 0));
                    }
                    let nan = f64::from_bits(0x7ff0_0000_0001_2345);
                    assert_eq!((is_nan(nan), is_inf(nan)), (1, 0));
                    assert_eq!((is_nan(f64::INFINITY), is_inf(f64::INFINITY)), (0, 1));
                }
            }
        }
    }

    #[test]
    fn real_valued_functions_preserve_argument_order_and_binary64_long_double() {
        unsafe {
            for dll in ["msvcp60.dll", "msvcp80.dll", "msvcp90.dll"] {
                let angle: extern "win64" fn(f32, f32) -> f32 =
                    transmute(entry(dll, "atan2", "M", "MMM"));
                assert_eq!(angle(-0.0, 1.0).to_bits(), (-0.0f32).to_bits());
                assert_eq!(angle(1.0, 0.0), std::f32::consts::FRAC_PI_2);
                let power: extern "win64" fn(f64, f64) -> f64 =
                    transmute(entry(dll, "pow", "O", "OOO"));
                let sqrt: extern "win64" fn(f64) -> f64 = transmute(entry(dll, "sqrt", "N", "NN"));
                assert_eq!(power(3.0, 2.0), 9.0);
                assert_eq!(sqrt(16.0), 4.0);
                assert!(sqrt(-1.0).is_nan());
            }
        }
    }

    #[test]
    fn empty_traits_assignment_returns_lhs_without_clobbering_adjacent_bytes() {
        unsafe {
            for dll in ["msvcp80.dll", "msvcp90.dll"] {
                let name = "??4?$_Ctraits@N@std@@QEAAAEAV01@AEBV01@@Z";
                let assign: unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8 =
                    transmute(crate::lookup(dll, name).unwrap());
                let mut data = [1u8, 2, 3];
                let dst = data.as_mut_ptr().add(1);
                assert_eq!(assign(dst, data.as_ptr()), dst);
                assert_eq!(data, [1, 2, 3]);
            }
        }
    }
}
