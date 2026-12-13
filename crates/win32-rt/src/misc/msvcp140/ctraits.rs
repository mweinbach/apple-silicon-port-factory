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
