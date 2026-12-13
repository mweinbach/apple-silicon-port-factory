//! Legacy CRT math entry points whose NaN handling or callback registration
//! differs from the UCRT. Adapted from Wine 12.0-rc2 dlls/msvcrt/math.c,
//! dlls/msvcrt/tests/misc.c and dlls/msvcr120/tests/msvcr120.c.
//! Copyright 2000 Jon Griffiths, 2010 Andrew Nguyen, 2014 Yifu Wang for ESRI.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Range behavior checked against Wine libs/musl/src/math/{exp,expf,logb}.c,
//! Copyright 2017-2018 Arm Limited and 2005-2020 Rich Felker et al. (MIT,
//! see libs/musl/COPYRIGHT). The numeric operations here use Darwin libm.

use crate::ucrt::math::{bessel, math_error, Bessel};
use crate::ucrt::runtime::{guest_mxcsr, set_guest_mxcsr};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

const DOMAIN: i32 = 1;
const SING: i32 = 2;
const OVERFLOW: i32 = 3;
const UNDERFLOW: i32 = 4;

// _set_SSE2_enable is present in the Wine Win64 schedules through VC10.
// Only the i386 math backend branches to x87 based on this switch. The
// Win64 ABI still reports the requested state gated by the guest CPUID.
pub(crate) unsafe extern "win64" fn set_sse2<const CRT: usize>(flag: i32) -> i32 {
    use std::sync::atomic::AtomicBool;
    static ENABLED: [AtomicBool; 4] = [
        AtomicBool::new(false),
        AtomicBool::new(true),
        AtomicBool::new(true),
        AtomicBool::new(true),
    ];
    let enable = flag != 0 && crate::kernel32::sysinfo::processor_feature(10);
    ENABLED[CRT].store(enable, Ordering::Release);
    i32::from(enable)
}

// The callbacks are process-wide within each CRT, and may replace themselves.
// Keep these addresses off the callback-free pure_float_math_fns fast path.
macro_rules! legacy_math {
    ($version:ident) => {
        pub(crate) mod $version {
            use super::{bessel, c_void, exp_impl, expf_impl, logb_impl, math_error, scale_impl, AtomicUsize, Bessel, Ordering, DOMAIN};

            legacy_math!(@api false);
        }
    };
    (@api $pre80:literal) => {
        pub(super) static USER_MATHERR: AtomicUsize = AtomicUsize::new(0);

        pub(crate) unsafe extern "win64" fn __setusermatherr(handler: *const c_void) {
            USER_MATHERR.store(handler as usize, Ordering::Release);
        }

        #[cold]
        fn error(kind: i32, name: &'static [u8], x: f64, y: f64, proposed: f64) -> f64 {
            let handler = USER_MATHERR.load(Ordering::Acquire);
            unsafe { math_error(handler, kind, name, x, y, proposed) }
        }

        pub(crate) extern "win64" fn exp(x: f64) -> f64 {
            exp_impl(x, $pre80, error)
        }

        pub(crate) extern "win64" fn expf(x: f32) -> f32 {
            expf_impl(x, error)
        }

        pub(crate) extern "win64" fn _logb(x: f64) -> f64 {
            logb_impl(x, error)
        }

        // x occupies XMM0 and the signed 32-bit power occupies EDX.
        #[cfg(not(target_arch = "aarch64"))]
        pub(crate) extern "win64" fn _scalb(x: f64, power: i32) -> f64 {
            scale_impl(x, power, error)
        }
        #[cfg(target_arch = "aarch64")]
        pub(crate) extern "win64" fn _scalb(_rcx: u64, power: i32, x: f64) -> f64 {
            scale_impl(x, power, error)
        }
        #[cfg(not(target_arch = "aarch64"))]
        pub(crate) extern "win64" fn _scalbf(x: f32, power: i32) -> f32 {
            scale_impl(f64::from(x), power, error) as f32
        }
        #[cfg(target_arch = "aarch64")]
        pub(crate) extern "win64" fn _scalbf(_rcx: u64, power: i32, x: f32) -> f32 {
            scale_impl(f64::from(x), power, error) as f32
        }

        pub(crate) extern "win64" fn tanh(x: f64) -> f64 {
            if x.is_nan() {
                let quiet = f64::from_bits(x.to_bits() | (1 << 51));
                return error(DOMAIN, b"tanh\0", quiet, 0.0, quiet);
            }
            x.tanh()
        }

        pub(crate) extern "win64" fn tanhf(x: f32) -> f32 {
            if x.is_nan() {
                let quiet = f64::from(f32::from_bits(x.to_bits() | (1 << 22)));
                return error(DOMAIN, b"tanhf\0", quiet, 0.0, quiet) as f32;
            }
            x.tanh()
        }

        fn evaluate(function: Bessel, x: f64) -> f64 {
            unsafe { bessel(USER_MATHERR.load(Ordering::Acquire), function, x) }
        }

        pub(crate) extern "win64" fn _j0(x: f64) -> f64 {
            evaluate(Bessel::J0, x)
        }
        pub(crate) extern "win64" fn _j1(x: f64) -> f64 {
            evaluate(Bessel::J1, x)
        }
        pub(crate) extern "win64" fn _y0(x: f64) -> f64 {
            evaluate(Bessel::Y0, x)
        }
        pub(crate) extern "win64" fn _y1(x: f64) -> f64 {
            evaluate(Bessel::Y1, x)
        }
        // n is in ECX. On ARM64 occupy d0 so x comes from Win64 XMM1.
        pub(crate) extern "win64" fn _jn(
            n: i32,
            #[cfg(target_arch = "aarch64")] _xmm0: f64,
            x: f64,
        ) -> f64 {
            evaluate(Bessel::Jn(n), x)
        }
        pub(crate) extern "win64" fn _yn(
            n: i32,
            #[cfg(target_arch = "aarch64")] _xmm0: f64,
            x: f64,
        ) -> f64 {
            evaluate(Bessel::Yn(n), x)
        }
    };
}

legacy_math!(@api true);
legacy_math!(vc80);
legacy_math!(vc90);
legacy_math!(vc100);
legacy_math!(vc110);
legacy_math!(vc120);

// Only the original MSVCRT wraps atan and atanf this way.
pub(crate) extern "win64" fn atan(x: f64) -> f64 {
    if x.is_nan() {
        return error(DOMAIN, b"atan\0", x, 0.0, x);
    }
    x.atan()
}

pub(crate) extern "win64" fn atanf(x: f32) -> f32 {
    if x.is_nan() {
        return error(DOMAIN, b"atanf\0", x.into(), 0.0, x.into()) as f32;
    }
    x.atan()
}

// On x64, VC120 extends the traditional remainder domain error (infinite
// dividend or zero divisor) to either NaN operand. remquo retains the
// ordinary rules. See Wine dlls/msvcrt/math.c, MSVCRT_remainder[f].
pub(crate) extern "win64" fn vc120_remainder(x: f64, y: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        crate::ucrt::errno::set(crate::ucrt::errno::EDOM);
    }
    crate::ucrt::math::remainder(x, y)
}

pub(crate) extern "win64" fn vc120_remainderf(x: f32, y: f32) -> f32 {
    if x.is_nan() || y.is_nan() {
        crate::ucrt::errno::set(crate::ucrt::errno::EDOM);
    }
    crate::ucrt::math::remainderf(x, y)
}

type ErrorFn = fn(i32, &'static [u8], f64, f64, f64) -> f64;

// Only finite inputs can overflow or underflow. An ordinary infinity or
// NaN passed through libm does not signal a range error.
fn range_result(
    x: f64,
    y: f64,
    name: &'static [u8],
    result: f64,
    underflow: bool,
    error: ErrorFn,
) -> f64 {
    if x.is_finite() {
        if result.is_infinite() {
            set_guest_mxcsr(guest_mxcsr() | 0x28); // overflow + inexact
            return error(OVERFLOW, name, x, y, result);
        }
        if underflow {
            set_guest_mxcsr(guest_mxcsr() | 0x30); // underflow + inexact
            return error(UNDERFLOW, name, x, y, result);
        }
    }
    result
}

// Wine libs/musl/src/math/exp.c and the VC120 exp tests distinguish NaN
// domain errors in legacy DLLs from the UCRT's plain NaN propagation.
fn exp_impl(x: f64, pre80: bool, error: ErrorFn) -> f64 {
    if x.is_nan() {
        if !pre80 {
            return error(DOMAIN, b"exp\0", x, 0.0, x);
        }
        // MSVCRT passes the original argument and the result of 1.0 + x.
        let quiet = f64::from_bits(x.to_bits() | (1 << 51));
        if x.to_bits() != quiet.to_bits() {
            set_guest_mxcsr(guest_mxcsr() | 1);
        }
        return error(DOMAIN, b"exp\0", x, 0.0, quiet);
    }
    let result = x.exp();
    range_result(x, 0.0, b"exp\0", result, result < f64::MIN_POSITIVE, error)
}

fn expf_impl(x: f32, error: ErrorFn) -> f32 {
    // As in Wine libs/musl/src/math/expf.c, a nonzero subnormal is valid.
    let result = x.exp();
    range_result(
        x.into(),
        0.0,
        b"expf\0",
        result.into(),
        result == 0.0,
        error,
    ) as f32
}

fn logb_impl(x: f64, error: ErrorFn) -> f64 {
    // See Wine libs/musl/src/math/logb.c and Microsoft's _logb reference
    // (the latter also specifies a domain callback on quiet NaNs).
    if x == 0.0 {
        set_guest_mxcsr(guest_mxcsr() | 4);
        return error(SING, b"_logb\0", x, 0.0, f64::NEG_INFINITY);
    }
    if x.is_nan() {
        let quiet = f64::from_bits(x.to_bits() | (1 << 51));
        return error(DOMAIN, b"_logb\0", x, 0.0, quiet);
    }
    crate::ucrt::math::logb(x)
}

// Wine's _scalb and _scalbf both call double-precision ldexp. Narrow
// _scalbf only after the handler has seen the proposed double result.
fn scale_impl(x: f64, power: i32, error: ErrorFn) -> f64 {
    #[cfg(not(target_arch = "aarch64"))]
    let result = crate::ucrt::math::scalbn(x, power);
    #[cfg(target_arch = "aarch64")]
    let result = crate::ucrt::math::scalbn(0, power, x);
    range_result(
        x,
        power.into(),
        b"ldexp\0",
        result,
        x != 0.0 && result == 0.0,
        error,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::{errno, runtime::__fpecode};
    use std::ffi::CStr;

    type Setter = unsafe extern "win64" fn(*const c_void);
    type Unary = unsafe extern "win64" fn(f64) -> f64;
    #[cfg(target_arch = "aarch64")]
    type BesselFn = unsafe extern "win64" fn(i32, f64, f64) -> f64;
    #[cfg(target_arch = "x86_64")]
    type BesselFn = unsafe extern "win64" fn(i32, f64) -> f64;

    const CRTS: [(&str, &AtomicUsize); 6] = [
        ("msvcrt.dll", &USER_MATHERR),
        ("msvcr80.dll", &vc80::USER_MATHERR),
        ("msvcr90.dll", &vc90::USER_MATHERR),
        ("msvcr100.dll", &vc100::USER_MATHERR),
        ("msvcr110.dll", &vc110::USER_MATHERR),
        ("msvcr120.dll", &vc120::USER_MATHERR),
    ];

    struct Restore {
        callbacks: [usize; 6],
        errno: i32,
        mxcsr: u32,
        fpecode: i32,
    }

    impl Restore {
        fn reset() -> Self {
            Self {
                callbacks: CRTS.map(|(_, slot)| slot.swap(0, Ordering::AcqRel)),
                errno: errno::get(),
                mxcsr: guest_mxcsr(),
                fpecode: unsafe { __fpecode().read_unaligned() },
            }
        }
    }

    impl Drop for Restore {
        fn drop(&mut self) {
            for ((_, slot), saved) in CRTS.into_iter().zip(self.callbacks) {
                slot.store(saved, Ordering::Release);
            }
            errno::set(self.errno);
            set_guest_mxcsr(self.mxcsr);
            unsafe { __fpecode().write_unaligned(self.fpecode) };
        }
    }

    #[test]
    fn sse2_switch_is_scoped_through_vc10_and_reports_the_guest_feature() {
        let supported = i32::from(crate::kernel32::sysinfo::processor_feature(10));
        for (dll, _) in CRTS {
            let entry = crate::lookup(dll, "_set_SSE2_enable");
            if matches!(dll, "msvcr110.dll" | "msvcr120.dll") {
                assert!(entry.is_none());
                continue;
            }
            unsafe {
                let set: unsafe extern "win64" fn(i32) -> i32 = std::mem::transmute(entry.unwrap());
                assert_eq!(set(0), 0);
                assert_eq!(set(-1), supported);
                assert_eq!(set(i32::from(dll != "msvcrt.dll")), if dll == "msvcrt.dll" { 0 } else { supported });
            }
        }
    }

    #[test]
    fn legacy_nan_results_and_range_fallback_preserve_signal_state() {
        let _restore = Restore::reset();
        let snan = f64::from_bits(0xfff0_0001_2345_6780);
        let quiet = snan.to_bits() | (1 << 51);
        for (f, expected) in [
            (atan as Unary, snan.to_bits()),
            (tanh as Unary, quiet),
            (exp as Unary, quiet),
        ] {
            errno::set(71);
            assert_eq!(unsafe { f(snan) }.to_bits(), expected);
            assert_eq!(errno::get(), errno::EDOM);
        }
        errno::set(72);
        assert_eq!(tanhf(f32::from_bits(0xff80_1234)).to_bits(), 0xffc0_1234);
        assert_eq!(errno::get(), errno::EDOM);
        errno::set(73);
        assert!(atanf(f32::NAN).is_nan());
        assert_eq!(errno::get(), errno::EDOM);

        errno::set(74);
        assert_eq!(atan(f64::INFINITY), std::f64::consts::FRAC_PI_2);
        assert_eq!(tanh(f64::NEG_INFINITY), -1.0);
        assert_eq!(tanhf(-0.0).to_bits(), (-0.0f32).to_bits());
        assert_eq!(exp(f64::NEG_INFINITY), 0.0);
        assert_eq!(exp(f64::INFINITY), f64::INFINITY);
        assert_eq!(exp(0.0), 1.0);
        assert_eq!(errno::get(), 74);

        unsafe { __fpecode().write_unaligned(0x42) };
        set_guest_mxcsr(0x1f80);
        assert_eq!(exp(-1000.0), 0.0);
        assert_eq!(guest_mxcsr(), 0x1fb0);
        assert_eq!(errno::get(), 74);
        assert_eq!(exp(1000.0), f64::INFINITY);
        assert_eq!(guest_mxcsr(), 0x1fb8);
        assert_eq!(errno::get(), errno::ERANGE);
        assert_eq!(unsafe { __fpecode().read_unaligned() }, 0x42);
    }

    #[test]
    fn legacy_exp_propagates_sign_and_reports_only_real_overflow() {
        let _restore = Restore::reset();
        for (dll, _) in CRTS {
            let exp_fn: Unary = unsafe { std::mem::transmute(crate::lookup(dll, "exp").unwrap()) };
            for x in [f64::NAN, -f64::NAN] {
                errno::set(63);
                let result = unsafe { exp_fn(x) };
                assert!(
                    result.is_nan() && result.is_sign_negative() == x.is_sign_negative(),
                    "{dll}"
                );
                assert_eq!(errno::get(), errno::EDOM);
            }
            errno::set(64);
            let result = unsafe { exp_fn(709.782712893384) };
            let expected = 1.7976931348622732e308f64;
            assert!(
                result.to_bits().abs_diff(expected.to_bits()) <= 16,
                "{dll}: {result}"
            );
            assert_eq!(errno::get(), 64);
            assert_eq!(unsafe { exp_fn(709.782712893385) }, f64::INFINITY, "{dll}");
            assert_eq!(errno::get(), errno::ERANGE);
        }
    }

    #[test]
    fn vc120_remainder_has_distinct_win64_domain_errors() {
        let _restore = Restore::reset();
        type Double = unsafe extern "win64" fn(f64, f64) -> f64;
        type Float = unsafe extern "win64" fn(f32, f32) -> f32;
        for dll in ["msvcr120.dll", "msvcr120_app.dll"] {
            let single: Float =
                unsafe { std::mem::transmute(crate::lookup(dll, "remainderf").unwrap()) };
            for name in ["remainder", "remainderl"] {
                let double: Double =
                    unsafe { std::mem::transmute(crate::lookup(dll, name).unwrap()) };
                for (x, y, expected) in [
                    (3.0, 2.0, -1.0_f64),
                    (5.0, 2.0, 1.0),
                    (-4.0, 2.0, -0.0),
                    (42.0, f64::INFINITY, 42.0),
                    (-0.0, f64::NEG_INFINITY, -0.0),
                ] {
                    errno::set(71);
                    assert_eq!(unsafe { double(x, y) }.to_bits(), expected.to_bits());
                    assert_eq!(
                        unsafe { single(x as f32, y as f32) }.to_bits(),
                        (expected as f32).to_bits()
                    );
                    assert_eq!(errno::get(), 71, "{dll}!{name}({x}, {y})");
                }
                for (x, y) in [
                    (f64::NAN, 42.0),
                    (-42.0, f64::NAN),
                    (0.0, f64::NAN),
                    (f64::NAN, 0.0),
                    (1.0, -0.0),
                    (f64::INFINITY, 0.0),
                    (f64::NEG_INFINITY, 42.0),
                    (f64::INFINITY, f64::INFINITY),
                ] {
                    errno::set(72);
                    assert!(unsafe { double(x, y) }.is_nan());
                    assert_eq!(errno::get(), errno::EDOM, "{dll}!{name}({x}, {y})");
                    errno::set(73);
                    assert!(unsafe { single(x as f32, y as f32) }.is_nan());
                    assert_eq!(errno::get(), errno::EDOM, "{dll}!remainderf({x}, {y})");
                }
            }
        }
    }

    unsafe fn scale(dll: &str, x: f32, power: i32) -> (f64, f32) {
        #[cfg(target_arch = "aarch64")]
        type Scale<T> = unsafe extern "win64" fn(u64, i32, T) -> T;
        #[cfg(target_arch = "x86_64")]
        type Scale<T> = unsafe extern "win64" fn(T, i32) -> T;
        let d: Scale<f64> = std::mem::transmute(crate::lookup(dll, "_scalb").unwrap());
        let f: Scale<f32> = std::mem::transmute(crate::lookup(dll, "_scalbf").unwrap());
        #[cfg(target_arch = "aarch64")]
        let values = (d(0x55aa, power, x.into()), f(0x55aa, power, x));
        #[cfg(target_arch = "x86_64")]
        let values = (d(x.into(), power), f(x, power));
        values
    }

    #[test]
    fn exponent_edge_cases_and_default_errno() {
        let _restore = Restore::reset();
        errno::set(62);
        assert_eq!(_logb(f64::from_bits(1)), -1074.0);
        assert_eq!(_logb(f64::NEG_INFINITY), f64::INFINITY);
        assert_eq!(expf(-103.97).to_bits(), 1);
        assert_eq!(expf(-103.98).to_bits(), 0);
        assert!(expf(88.72).is_finite());
        assert!(expf(f32::NAN).is_nan());
        assert_eq!(errno::get(), 62);
        assert_eq!(expf(88.73), f32::INFINITY);
        assert_eq!(errno::get(), errno::ERANGE);
        assert!(_logb(f64::NAN).is_nan());
        assert_eq!(errno::get(), errno::EDOM);
        assert_eq!(_logb(-0.0), f64::NEG_INFINITY);
        assert_eq!(errno::get(), errno::ERANGE);
        assert_ne!(guest_mxcsr() & 4, 0);
        errno::set(63);
        unsafe {
            assert_eq!(scale("msvcrt.dll", -3.0, -2), (-0.75, -0.75));
            let (d, f) = scale("msvcrt.dll", -2.0, i32::MIN);
            assert_eq!(d.to_bits(), (-0.0_f64).to_bits());
            assert_eq!(f.to_bits(), (-0.0_f32).to_bits());
            assert_eq!(errno::get(), 63);
            assert_eq!(
                scale("msvcrt.dll", -2.0, i32::MAX),
                (f64::NEG_INFINITY, f32::NEG_INFINITY)
            );
            assert_eq!(errno::get(), errno::ERANGE);
        }
    }

    // Read the guest's 40-byte _exception by Windows offsets, independent
    // of the Rust definition. The result encodes the callback identity.
    unsafe extern "win64" fn handle<const ID: usize>(
        ptr: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let p = ptr as *mut u8;
        let kind = p.cast::<i32>().read_unaligned();
        let name = CStr::from_ptr(p.add(8).cast::<*const i8>().read_unaligned()).to_bytes();
        let x = p.add(16).cast::<f64>().read_unaligned();
        let y = p.add(24).cast::<f64>().read_unaligned();
        let result = p.add(32).cast::<f64>();
        let proposed = result.read_unaligned();
        match (kind, name) {
            (1, b"tanh") if x.is_nan() && y == 0.0 && proposed.to_bits() == x.to_bits() => {
                result.write_unaligned(ID as f64);
            }
            (2, b"_yn") if x == 3.0 && y == 0.0 && proposed == f64::NEG_INFINITY => {
                result.write_unaligned(-(ID as f64));
            }
            (3, b"exp") if x == 1000.0 && y == 0.0 && proposed == f64::INFINITY => {
                result.write_unaligned(ID as f64 + 0.5);
            }
            (2, b"_logb")
                if x.to_bits() == (-0.0_f64).to_bits()
                    && y == 0.0
                    && proposed == f64::NEG_INFINITY =>
            {
                result.write_unaligned(ID as f64 + 1.5);
            }
            (3, b"ldexp") if x == -2.0 && y == 2048.0 && proposed == f64::NEG_INFINITY => {
                result.write_unaligned(ID as f64 + 2.5);
            }
            (4, b"ldexp")
                if x == -2.0 && y == -2048.0 && proposed.to_bits() == (-0.0_f64).to_bits() =>
            {
                result.write_unaligned(ID as f64 + 3.5);
            }
            (3, b"expf") if x == 100.0 && y == 0.0 && proposed == f64::INFINITY => {
                result.write_unaligned(ID as f64 + 4.5);
            }
            (4, b"expf") if x == -150.0 && y == 0.0 && proposed == 0.0 => {
                result.write_unaligned(ID as f64 + 5.5);
            }
            (1, b"atan") if ID == 1 && x.is_nan() => {
                __setusermatherr(std::ptr::null());
                result.write_unaligned(15.5);
                // A zero low dword requests default errno handling.
                return 1 << 32;
            }
            _ => return 0,
        }
        1
    }

    #[test]
    fn each_crt_owns_its_callback_and_keeps_bessel_x_in_xmm1() {
        let _restore = Restore::reset();
        let _native = crate::tests::install_test_guest_dispatcher(None);
        let _xmm = crate::tests::install_test_guest_xmm_dispatcher(None);
        let handlers = [
            handle::<1> as *const (),
            handle::<2> as *const (),
            handle::<3> as *const (),
            handle::<4> as *const (),
            handle::<5> as *const (),
            handle::<6> as *const (),
        ];
        unsafe {
            for ((dll, slot), handler) in CRTS.into_iter().zip(handlers) {
                let set: Setter =
                    std::mem::transmute(crate::lookup(dll, "__setusermatherr").unwrap());
                set(handler.cast());
                assert_eq!(slot.load(Ordering::Acquire), handler as usize, "{dll}");
            }
            for (i, (dll, _)) in CRTS.into_iter().enumerate() {
                let id = (i + 1) as f64;
                let tanh_fn: Unary = std::mem::transmute(crate::lookup(dll, "tanh").unwrap());
                let exp_fn: Unary = std::mem::transmute(crate::lookup(dll, "exp").unwrap());
                let expf_fn: unsafe extern "win64" fn(f32) -> f32 =
                    std::mem::transmute(crate::lookup(dll, "expf").unwrap());
                let logb_fn: Unary = std::mem::transmute(crate::lookup(dll, "_logb").unwrap());
                let jn: BesselFn = std::mem::transmute(crate::lookup(dll, "_jn").unwrap());
                let yn: BesselFn = std::mem::transmute(crate::lookup(dll, "_yn").unwrap());
                errno::set(66);
                assert_eq!(tanh_fn(f64::NAN), id, "{dll}");
                assert_eq!(exp_fn(1000.0), id + 0.5, "{dll}");
                assert_eq!(logb_fn(-0.0), id + 1.5, "{dll}");
                assert_eq!(scale(dll, -2.0, 2048), (id + 2.5, id as f32 + 2.5), "{dll}");
                assert_eq!(
                    scale(dll, -2.0, -2048),
                    (id + 3.5, id as f32 + 3.5),
                    "{dll}"
                );
                assert_eq!(expf_fn(100.0), id as f32 + 4.5, "{dll}");
                assert_eq!(expf_fn(-150.0), id as f32 + 5.5, "{dll}");
                #[cfg(target_arch = "aarch64")]
                let pair = (jn(0, 2.0, 0.0), yn(3, 2.0, 0.0));
                #[cfg(target_arch = "x86_64")]
                let pair = (jn(0, 0.0), yn(3, 0.0));
                assert_eq!(pair, (1.0, -id), "{dll}");
                assert_eq!(errno::get(), 66);
                for sym in [
                    "exp", "expf", "_logb", "_scalb", "_scalbf", "tanh", "tanhf", "_j0", "_j1",
                    "_jn", "_y0", "_y1", "_yn",
                ] {
                    let ptr = crate::lookup(dll, sym).unwrap() as usize;
                    assert!(!crate::pure_float_math_fns().contains(&ptr), "{dll}!{sym}");
                }
            }
            for sym in ["atan", "atanf"] {
                let ptr = crate::lookup("msvcrt.dll", sym).unwrap() as usize;
                assert!(!crate::pure_float_math_fns().contains(&ptr), "{sym}");
            }
            // Allow the callback to unregister itself, change the answer
            // and decline the error. None of this should affect VC120.
            errno::set(67);
            assert_eq!(atan(f64::NAN), 15.5);
            assert_eq!(errno::get(), errno::EDOM);
            assert!(atan(f64::NAN).is_nan());
            assert_eq!(vc120::tanh(f64::NAN), 6.0);
        }
    }
}
