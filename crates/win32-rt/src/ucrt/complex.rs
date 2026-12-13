//! MSVC C complex math shared by UCRT and the Visual C++ 2013 runtime.
//!
//! Export inventory and layouts checked against Wine 12.0-rc2
//! dlls/{ucrtbase,msvcr120}/*.spec and include/msvcrt/complex.h (public domain).
//! Wine lists these functions as stubs. The implementations below use the
//! Microsoft CRT complex.h contracts and Darwin libm, independently of Wine.
//! https://learn.microsoft.com/cpp/c-runtime-library/complex-math-support
//!
//! On Win64, _Dcomplex and _Lcomplex both contain two binary64 components.
//! Inputs arrive indirectly, and a hidden first argument points to the result
//! and is echoed in RAX. _Fcomplex fits in one integer register, real part low.

use super::errno::{self, EDOM, ERANGE};
use super::math;
use std::ptr;

// The existing double-precision entries already use the correct Win64 ABI.
// @exports _LCbuild cargl cexpl cimagl creall
pub use super::math::{
    _Cbuild as _LCbuild, carg as cargl, cexp as cexpl, cimag as cimagl, creal as creall,
};

// Darwin passes C99 double _Complex like this homogeneous pair on arm64
// (macOS and iOS) and x86_64. Never expose the host aggregate ABI to a guest.
#[repr(C)]
#[derive(Clone, Copy)]
struct Complex {
    re: f64,
    im: f64,
}

const _: () = assert!(std::mem::size_of::<Complex>() == 16);

impl Complex {
    // Conjugation and projection must preserve signaling NaN payloads
    // without raising invalid. Even the diagnostic checks use integer bits.
    fn finite(self) -> bool {
        self.abs_bits().iter().all(|&v| v < f64::INFINITY.to_bits())
    }

    fn infinite(self) -> bool {
        self.abs_bits().contains(&f64::INFINITY.to_bits())
    }

    fn abs_bits(self) -> [u64; 2] {
        [self.re, self.im].map(|v| v.to_bits() & !(1 << 63))
    }

    fn nan(self) -> bool {
        self.re.is_nan() || self.im.is_nan()
    }

    fn zero(self) -> bool {
        self.re == 0.0 && self.im == 0.0
    }

    unsafe fn read(z: *const f64, tag: &str) -> Self {
        let value = z.cast::<Self>().read_unaligned();
        if !value.finite() {
            crate::report_boundary_nan(tag, z as usize, 16, "non-finite complex input");
        }
        value
    }

    fn packed_abs_bits(z: u64, tag: &str) -> [u32; 2] {
        let bits = [z as u32, (z >> 32) as u32].map(|v| v & !(1 << 31));
        if bits.iter().any(|&v| v >= f32::INFINITY.to_bits()) {
            crate::report_boundary_nan(tag, 0, 0, "non-finite packed complex input");
        }
        bits
    }

    fn unpack(z: u64, tag: &str) -> Self {
        Self::packed_abs_bits(z, tag);
        Self {
            re: f64::from(math::crealf(z)),
            im: f64::from(math::cimagf(z)),
        }
    }

    fn pack(self) -> u64 {
        math::_FCbuild(self.re as f32, self.im as f32)
    }

    fn scale(self, factor: f64) -> Self {
        Self {
            re: self.re * factor,
            im: self.im * factor,
        }
    }

    // When a complex factor has infinite magnitude, its infinite
    // components determine its direction. Keep the signs of zeroes.
    fn infinity_factor(self) -> Self {
        let infinite = self.infinite();
        let component = |v: f64| {
            if v.is_infinite() {
                1.0_f64.copysign(v)
            } else if infinite || v.is_nan() {
                0.0_f64.copysign(v)
            } else {
                v
            }
        };
        Self {
            re: component(self.re),
            im: component(self.im),
        }
    }

    fn multiply(self, rhs: Self) -> Self {
        let terms = |a: Self, b: Self| [a.re * b.re, a.im * b.im, a.re * b.im, a.im * b.re];
        let combine = |[rr, ii, ri, ir]: [f64; 4]| Self {
            re: rr - ii,
            im: ri + ir,
        };
        let products = terms(self, rhs);
        let result = combine(products);
        // C Annex G.5.1. A zero times an infinite component can make both
        // parts NaN even if the product has a well-defined infinite part.
        if result.re.is_nan()
            && result.im.is_nan()
            && (self.infinite() || rhs.infinite() || products.iter().any(|p| p.is_infinite()))
        {
            let direction = terms(self.infinity_factor(), rhs.infinity_factor());
            return combine(direction).scale(f64::INFINITY);
        }
        result
    }
}

// Snapshot inputs before any store. This also permits in-place results.
// A null aggregate address cannot be produced by a conforming by-value call.
unsafe fn unary(
    out: *mut f64,
    z: *const f64,
    tag: &str,
    operation: impl FnOnce(Complex) -> Complex,
) -> *mut f64 {
    if out.is_null() || z.is_null() {
        return ptr::null_mut();
    }
    let result = operation(Complex::read(z, tag));
    out.cast::<Complex>().write_unaligned(result);
    out
}

unsafe fn binary(
    out: *mut f64,
    x: *const f64,
    y: *const f64,
    tag: &str,
    operation: impl FnOnce(Complex, Complex) -> Complex,
) -> *mut f64 {
    if y.is_null() {
        return ptr::null_mut();
    }
    unary(out, x, tag, |lhs| operation(lhs, Complex::read(y, tag)))
}

mod host {
    use super::Complex;

    extern "C" {
        pub(super) fn cacos(z: Complex) -> Complex;
        pub(super) fn cacosh(z: Complex) -> Complex;
        pub(super) fn casin(z: Complex) -> Complex;
        pub(super) fn casinh(z: Complex) -> Complex;
        #[link_name = "catan"]
        fn atan(z: Complex) -> Complex;
        #[link_name = "catanh"]
        fn atanh(z: Complex) -> Complex;
        pub(super) fn ccos(z: Complex) -> Complex;
        pub(super) fn ccosh(z: Complex) -> Complex;
        pub(super) fn clog(z: Complex) -> Complex;
        pub(super) fn cpow(x: Complex, y: Complex) -> Complex;
        pub(super) fn csin(z: Complex) -> Complex;
        pub(super) fn csinh(z: Complex) -> Complex;
        pub(super) fn csqrt(z: Complex) -> Complex;
        pub(super) fn ctan(z: Complex) -> Complex;
        pub(super) fn ctanh(z: Complex) -> Complex;
    }

    // C Annex G.6.2.3. Darwin can mistake a large finite component
    // beside a NaN for an infinite one, or lose a signed zero on the axis.
    fn atanh_nan(z: Complex) -> Complex {
        let nan = z.re + z.im;
        let re = if z.re == 0.0 || z.infinite() {
            0.0_f64.copysign(z.re)
        } else {
            nan
        };
        let im = if z.im.is_infinite() {
            std::f64::consts::FRAC_PI_2.copysign(z.im)
        } else {
            nan
        };
        Complex { re, im }
    }

    // Darwin can return ±π/4 in the finite component at the exact poles.
    // Keep the libm exception flags but restore the signed zero (C Annex G).
    pub(super) unsafe fn catan(z: Complex) -> Complex {
        if z.nan() {
            // catan(z) = -i catanh(i z).
            let rotated = atanh_nan(Complex {
                re: -z.im,
                im: z.re,
            });
            return Complex {
                re: rotated.im,
                im: -rotated.re,
            };
        }
        let mut result = atan(z);
        if z.re == 0.0 && z.im.abs() == 1.0 {
            result.re = z.re;
        }
        result
    }

    pub(super) unsafe fn catanh(z: Complex) -> Complex {
        if z.nan() {
            return atanh_nan(z);
        }
        let mut result = atanh(z);
        if z.re.abs() == 1.0 && z.im == 0.0 {
            result.im = z.im;
        }
        result
    }

    pub(super) unsafe fn clog10(z: Complex) -> Complex {
        clog(z).scale(std::f64::consts::LOG10_E)
    }
}

// Darwin libm does not use the thread-local Windows errno. Only record a
// new error for a pole, overflow, or domain error, never propagated NaNs.
fn checked(result: Complex, finite_inputs: bool, nan_inputs: bool) -> Complex {
    if finite_inputs && result.infinite() {
        errno::set(ERANGE);
    } else if !nan_inputs && result.nan() {
        errno::set(EDOM);
    }
    result
}

// Evaluate the float functions in binary64. Rounding once at the Win64
// boundary also avoids overflowing intermediate magnitudes in binary32.
fn narrow(result: Complex) -> u64 {
    let re = result.re as f32;
    let im = result.im as f32;
    if result.finite()
        && (re.is_infinite() || im.is_infinite() || (!result.zero() && re == 0.0 && im == 0.0))
    {
        errno::set(ERANGE);
    }
    math::_FCbuild(re, im)
}

macro_rules! complex_unary {
    ($($double:ident, $float:ident, $long:ident;)*) => {$(
        pub unsafe extern "win64" fn $double(out: *mut f64, z: *const f64) -> *mut f64 {
            unary(out, z, stringify!($double), |x| {
                checked(host::$double(x), x.finite(), x.nan())
            })
        }

        pub extern "win64" fn $float(z: u64) -> u64 {
            let x = Complex::unpack(z, stringify!($float));
            narrow(checked(unsafe { host::$double(x) }, x.finite(), x.nan()))
        }

        pub use $double as $long;
    )*};
}

// @exports cacos cacosf cacosl cacosh cacoshf cacoshl casin casinf casinl casinh casinhf casinhl
// @exports catan catanf catanl catanh catanhf catanhl ccos ccosf ccosl ccosh ccoshf ccoshl
// @exports clog clogf clogl clog10 clog10f clog10l csin csinf csinl csinh csinhf csinhl
// @exports csqrt csqrtf csqrtl ctan ctanf ctanl ctanh ctanhf ctanhl
complex_unary! {
    cacos, cacosf, cacosl;
    cacosh, cacoshf, cacoshl;
    casin, casinf, casinl;
    casinh, casinhf, casinhl;
    catan, catanf, catanl;
    catanh, catanhf, catanhl;
    ccos, ccosf, ccosl;
    ccosh, ccoshf, ccoshl;
    clog, clogf, clogl;
    clog10, clog10f, clog10l;
    csin, csinf, csinl;
    csinh, csinhf, csinhl;
    csqrt, csqrtf, csqrtl;
    ctan, ctanf, ctanl;
    ctanh, ctanhf, ctanhl;
}

pub extern "win64" fn cexpf(z: u64) -> u64 {
    // Keep the UCRT-specific infinity, signed-zero and errno behavior of cexp.
    let mut input = Complex::unpack(z, "cexpf");
    let p = ptr::addr_of_mut!(input).cast::<f64>();
    unsafe { math::cexp(p, p) };
    narrow(input)
}

fn power(x: Complex, y: Complex) -> Complex {
    let result = unsafe { host::cpow(x, y) };
    let finite = x.finite() && y.finite();
    if finite && !x.zero() && result.zero() {
        errno::set(ERANGE);
    }
    checked(result, finite, x.nan() || y.nan())
}

pub unsafe extern "win64" fn cpow(out: *mut f64, x: *const f64, y: *const f64) -> *mut f64 {
    binary(out, x, y, "cpow", power)
}

pub extern "win64" fn cpowf(x: u64, y: u64) -> u64 {
    narrow(power(
        Complex::unpack(x, "cpowf"),
        Complex::unpack(y, "cpowf"),
    ))
}

pub unsafe extern "win64" fn cabs(z: *const f64) -> f64 {
    if z.is_null() {
        return f64::NAN;
    }
    let x = Complex::read(z, "cabs");
    let magnitude = x.re.hypot(x.im);
    if x.finite() && magnitude.is_infinite() {
        errno::set(ERANGE);
    }
    magnitude
}

pub extern "win64" fn cabsf(z: u64) -> f32 {
    let x = Complex::unpack(z, "cabsf");
    let magnitude = x.re.hypot(x.im) as f32;
    if x.finite() && magnitude.is_infinite() {
        errno::set(ERANGE);
    }
    magnitude
}

pub unsafe extern "win64" fn norm(z: *const f64) -> f64 {
    if z.is_null() {
        return f64::NAN;
    }
    let x = Complex::read(z, "norm");
    x.re * x.re + x.im * x.im
}

pub extern "win64" fn normf(z: u64) -> f32 {
    let x = Complex::unpack(z, "normf");
    (x.re * x.re + x.im * x.im) as f32
}

pub unsafe extern "win64" fn conj(out: *mut f64, z: *const f64) -> *mut f64 {
    unary(out, z, "conj", |x| Complex {
        re: x.re,
        im: -x.im,
    })
}

pub extern "win64" fn conjf(z: u64) -> u64 {
    // Toggle the imaginary sign directly, preserving even signaling NaN bits.
    Complex::packed_abs_bits(z, "conjf");
    z ^ (1 << 63)
}

pub unsafe extern "win64" fn cproj(out: *mut f64, z: *const f64) -> *mut f64 {
    unary(out, z, "cproj", |x| {
        if x.infinite() {
            Complex {
                re: f64::INFINITY,
                im: 0.0_f64.copysign(x.im),
            }
        } else {
            x
        }
    })
}

pub extern "win64" fn cprojf(z: u64) -> u64 {
    if Complex::packed_abs_bits(z, "cprojf").contains(&f32::INFINITY.to_bits()) {
        u64::from(f32::INFINITY.to_bits()) | (z & (1 << 63))
    } else {
        z
    }
}

pub unsafe extern "win64" fn _Cmulcc(out: *mut f64, x: *const f64, y: *const f64) -> *mut f64 {
    binary(out, x, y, "_Cmulcc", Complex::multiply)
}

pub extern "win64" fn _FCmulcc(x: u64, y: u64) -> u64 {
    Complex::unpack(x, "_FCmulcc")
        .multiply(Complex::unpack(y, "_FCmulcc"))
        .pack()
}

// The scalar is in XMM2 after the two pointers, or XMM1 after the packed
// float pair. Reserve the earlier FP slots when lowered to AAPCS64.
pub unsafe extern "win64" fn _Cmulcr(
    out: *mut f64,
    x: *const f64,
    #[cfg(target_arch = "aarch64")] _xmm0: f64,
    #[cfg(target_arch = "aarch64")] _xmm1: f64,
    y: f64,
) -> *mut f64 {
    if !y.is_finite() {
        crate::report_boundary_nan("_Cmulcr", 0, 0, "non-finite scalar");
    }
    unary(out, x, "_Cmulcr", |lhs| lhs.scale(y))
}

pub extern "win64" fn _FCmulcr(x: u64, #[cfg(target_arch = "aarch64")] _xmm0: f32, y: f32) -> u64 {
    if !y.is_finite() {
        crate::report_boundary_nan("_FCmulcr", 0, 0, "non-finite scalar");
    }
    Complex::unpack(x, "_FCmulcr").scale(f64::from(y)).pack()
}

// @exports cabsl conjl cpowl cprojl norml _LCmulcc _LCmulcr
pub use self::{
    _Cmulcc as _LCmulcc, _Cmulcr as _LCmulcr, cabs as cabsl, conj as conjl, cpow as cpowl,
    cproj as cprojl, norm as norml,
};

#[cfg(test)]
mod tests {
    use super::*;
    use math::{_FCbuild, cimagf, crealf};

    type Unary = unsafe extern "win64" fn(*mut f64, *const f64) -> *mut f64;
    type Packed = extern "win64" fn(u64) -> u64;

    fn run(operation: Unary, z: [f64; 2]) -> [f64; 2] {
        let mut result = [f64::NAN; 2];
        let out = result.as_mut_ptr();
        assert_eq!(unsafe { operation(out, z.as_ptr()) }, out);
        result
    }

    #[test]
    fn transcendental_pairs_and_win64_aliases() {
        // Independent principal values at z = 1/2 - i/4.
        let cases: &[(Unary, Packed, [f64; 2])] = &[
            (cacos, cacosf, [1.069187473519396, 0.28139605624529274]),
            (cacosh, cacoshf, [0.28139605624529274, -1.069187473519396]),
            (casin, casinf, [0.5016088532755008, -0.28139605624529274]),
            (casinh, casinhf, [0.49267568342077056, -0.2243284526346675]),
            (catan, catanf, [0.4842544903299662, -0.20058661813123432]),
            (catanh, catanhf, [0.5003700000525311, -0.3143981432077165]),
            (ccos, ccosf, [0.9051501505596068, 0.12110879604381165]),
            (ccosh, ccoshf, [1.0925708047319176, -0.12892104172809826]),
            (clog, clogf, [-0.5815754049028404, -0.4636476090008061]),
            (
                clog10,
                clog10f,
                [-0.25257498915995297, -0.20135959813668655],
            ),
            (csin, csinf, [0.494485780933195, -0.22168816414957482]),
            (csinh, csinhf, [0.504895714387995, -0.2789791283502615]),
            (csqrt, csqrtf, [0.7276733451126774, -0.17178037486125622]),
            (ctan, ctanf, [0.504500702698564, -0.31242069250258875]),
            (ctanh, ctanhf, [0.4854872810241353, -0.19805544995134958]),
        ];
        for &(func, packed, expected) in cases {
            let pair = run(func, [0.5, -0.25]);
            let result = packed(_FCbuild(0.5, -0.25));
            for i in 0..2 {
                assert!(
                    (pair[i] - expected[i]).abs() <= 2e-15,
                    "{pair:?} != {expected:?}"
                );
            }
            assert_eq!(result, _FCbuild(expected[0] as f32, expected[1] as f32));
        }
    }

    #[test]
    fn unaligned_sret_aliases_and_failed_inputs() {
        let mut bytes = [0xa5u8; 36];
        unsafe {
            let a = bytes.as_mut_ptr().add(1).cast::<f64>();
            let b = bytes.as_mut_ptr().add(19).cast::<f64>();
            a.cast::<[f64; 2]>().write_unaligned([3.0, 4.0]);
            b.cast::<[f64; 2]>().write_unaligned([2.0, 0.0]);
            assert_eq!((cabsl(a), norml(a)), (5.0, 25.0));
            assert_eq!(cpowl(b, a, b), b);
            let [re, im] = b.cast::<[f64; 2]>().read_unaligned();
            assert!((re + 7.0).abs() < 1e-13 && (im - 24.0).abs() < 1e-13);
            assert_eq!(csqrtl(a, a), a);
            assert_eq!(a.cast::<[f64; 2]>().read_unaligned(), [2.0, 1.0]);
            assert!(cpow(a, b, ptr::null()).is_null());
            assert!(conj(a, ptr::null()).is_null());
            assert!(csin(ptr::null_mut(), a).is_null());
            assert!(cabs(ptr::null()).is_nan());
            assert!(norm(ptr::null()).is_nan());
            assert_eq!(a.cast::<[f64; 2]>().read_unaligned(), [2.0, 1.0]);
        }
        assert_eq!([bytes[0], bytes[17], bytes[18], bytes[35]], [0xa5; 4]);
    }

    #[test]
    fn products_use_the_hidden_pointer_and_positional_xmm_arguments() {
        let mut a = [3.0, 4.0];
        let b = [2.0, -1.0];
        let p = a.as_mut_ptr();
        let f = _FCbuild(3.0, 4.0);
        assert_eq!((cabsf(f), normf(f)), (5.0, 25.0));
        assert_eq!(cpowf(f, _FCbuild(2.0, 0.0)), _FCbuild(-7.0, 24.0));
        assert_eq!(_FCmulcc(f, _FCbuild(2.0, -1.0)), _FCbuild(10.0, 5.0));
        unsafe {
            assert_eq!(_LCmulcc(p, p, b.as_ptr()), p);
            assert_eq!(a, [10.0, 5.0]);
            #[cfg(target_arch = "aarch64")]
            assert_eq!(_LCmulcr(p, p, -11.0, 91.0, 0.5), p);
            #[cfg(not(target_arch = "aarch64"))]
            assert_eq!(_LCmulcr(p, p, 0.5), p);
            assert_eq!(a, [5.0, 2.5]);
        }
        #[cfg(target_arch = "aarch64")]
        let result = _FCmulcr(f, -11.0, 0.5);
        #[cfg(not(target_arch = "aarch64"))]
        let result = _FCmulcr(f, 0.5);
        assert_eq!(result, _FCbuild(1.5, 2.0));
    }

    #[test]
    fn products_keep_the_direction_of_infinite_factors() {
        let inf = f64::INFINITY;
        let multiply = |x: [f64; 2], y: [f64; 2]| {
            let mut result = [0.0; 2];
            unsafe { _Cmulcc(result.as_mut_ptr(), x.as_ptr(), y.as_ptr()) };
            result
        };
        assert_eq!(multiply([0.0, 1.0], [inf, inf]), [-inf, inf]);
        assert_eq!(multiply([inf, f64::NAN], [1.0, -1.0]), [inf, -inf]);
        assert_eq!(multiply([f64::MAX, f64::NAN], [2.0, 3.0]), [inf, inf]);
        assert!(multiply([0.0, 0.0], [inf, inf])
            .into_iter()
            .all(f64::is_nan));
        assert!(multiply([f64::NAN, 0.0], [1.0, 2.0])
            .into_iter()
            .all(f64::is_nan));
        let inf = f32::INFINITY;
        assert_eq!(
            _FCmulcc(_FCbuild(0.0, 1.0), _FCbuild(inf, -inf)),
            _FCbuild(inf, inf)
        );
    }

    #[test]
    fn signed_branch_cuts_projection_and_nan_payloads() {
        for side in [0.0_f64, -0.0] {
            let root = run(csqrt, [-4.0, side]);
            assert_eq!(root[0].to_bits(), 0);
            assert_eq!(root[1], 2.0_f64.copysign(side));
            assert_eq!(
                run(clog, [-1.0, side])[1],
                std::f64::consts::PI.copysign(side)
            );
            assert_eq!(run(conj, [1.0, side])[1].to_bits(), (-side).to_bits());
            let proj = run(cproj, [f64::NEG_INFINITY, side]);
            assert_eq!(proj[0], f64::INFINITY);
            assert_eq!(proj[1].to_bits(), side.to_bits());
        }
        let signaling = 0xff80_5678_7f80_1234;
        assert_eq!(conjf(signaling), 0x7f80_5678_7f80_1234);
        assert_eq!(cprojf(signaling), signaling);
        let pair = [0x7ff0_0000_0000_0111, 0xfff0_0000_0000_0222].map(f64::from_bits);
        assert_eq!(run(cproj, pair).map(f64::to_bits), pair.map(f64::to_bits));
        assert_eq!(run(conj, pair)[1].to_bits(), 0x7ff0_0000_0000_0222);
        let nan = 0xffc0_5678_7fc0_1234;
        assert_eq!(conjf(nan), 0x7fc0_5678_7fc0_1234);
        assert_eq!(cprojf(nan), nan);
        assert_eq!(
            cprojf(_FCbuild(f32::NAN, f32::NEG_INFINITY)),
            _FCbuild(f32::INFINITY, -0.0)
        );
        let small = [3.0e-280, 4.0e-280];
        assert!((unsafe { cabs(small.as_ptr()) } / 5.0e-280 - 1.0).abs() < 1e-15);
    }

    #[test]
    fn inverse_tangent_nan_axes_distinguish_large_finite_inputs() {
        let saved = errno::get();
        errno::set(123);
        for sign in [1.0_f64, -1.0] {
            let zero = sign * 0.0;
            let infinity = sign * f64::INFINITY;
            let half_pi = sign * std::f64::consts::FRAC_PI_2;
            for x in [zero, infinity] {
                let a = run(catan, [f64::NAN, x]);
                assert!(a[0].is_nan());
                assert_eq!(a[1].to_bits(), zero.to_bits());
                let h = run(catanh, [x, f64::NAN]);
                assert_eq!(h[0].to_bits(), zero.to_bits());
                assert!(h[1].is_nan());
            }
            assert_eq!(run(catan, [infinity, f64::NAN])[0], half_pi);
            assert_eq!(run(catanh, [f64::NAN, infinity])[1], half_pi);
            let packed = catanhf(_FCbuild(zero as f32, f32::NAN));
            assert_eq!(crealf(packed).to_bits(), (zero as f32).to_bits());
            assert!(cimagf(packed).is_nan());
        }
        for z in [[f64::MAX, f64::NAN], [f64::NAN, -f64::MAX]] {
            assert!(run(catan, z).into_iter().all(f64::is_nan));
            assert!(run(catanh, z).into_iter().all(f64::is_nan));
        }
        assert_eq!(errno::get(), 123);
        errno::set(saved);
    }

    #[test]
    fn poles_range_and_unchanged_errno_on_success() {
        let saved = errno::get();
        errno::set(123);
        assert_eq!(cexpf(_FCbuild(0.0, -0.0)), _FCbuild(1.0, -0.0));
        assert_eq!(errno::get(), 123);
        let pole = run(catanh, [-1.0, -0.0]);
        assert_eq!(pole[0], f64::NEG_INFINITY);
        assert_eq!(pole[1].to_bits(), (-0.0_f64).to_bits());
        assert_eq!(errno::get(), ERANGE);
        errno::set(123);
        let pole = catanf(_FCbuild(-0.0, 1.0));
        assert_eq!(pole, _FCbuild(-0.0, f32::INFINITY));
        assert_eq!(errno::get(), ERANGE);
        errno::set(123);
        assert_eq!(run(clog10, [0.0, 0.0])[0], f64::NEG_INFINITY);
        assert_eq!(errno::get(), ERANGE);
        let invalid = cexpf(_FCbuild(1.0, f32::INFINITY));
        assert!(crealf(invalid).is_nan() && cimagf(invalid).is_nan());
        assert_eq!(errno::get(), EDOM);
        assert_eq!(cexpf(_FCbuild(90.0, -0.0)), _FCbuild(f32::INFINITY, -0.0));
        assert_eq!(errno::get(), ERANGE);
        errno::set(saved);
    }

    #[test]
    fn generated_ucrt_table_has_correct_types_and_long_double_aliases() {
        let lookup =
            |name: &str| crate::lookup("ucrtbase.dll", name).unwrap_or_else(|| panic!("{name}"));
        // Invoke the registered entries. An optimized build may have more
        // than one codegen copy of the same inlinable Rust function.
        let square_root: Unary = unsafe { std::mem::transmute(lookup("csqrt")) };
        let packed_log: Packed = unsafe { std::mem::transmute(lookup("clogf")) };
        assert_eq!(run(square_root, [3.0, 4.0]), [2.0, 1.0]);
        assert_eq!(packed_log(_FCbuild(1.0, -0.0)), _FCbuild(0.0, -0.0));
        let input = _FCbuild(3.0, 4.0);
        #[cfg(target_arch = "aarch64")]
        let result = {
            let scale: extern "win64" fn(u64, f32, f32) -> u64 =
                unsafe { std::mem::transmute(lookup("_FCmulcr")) };
            scale(input, -17.0, 2.0)
        };
        #[cfg(not(target_arch = "aarch64"))]
        let result = {
            let scale: extern "win64" fn(u64, f32) -> u64 =
                unsafe { std::mem::transmute(lookup("_FCmulcr")) };
            scale(input, 2.0)
        };
        assert_eq!(result, _FCbuild(6.0, 8.0));
        for stem in [
            "cabs", "cacos", "cacosh", "carg", "casin", "casinh", "catan", "catanh", "ccos",
            "ccosh", "cexp", "cimag", "clog", "clog10", "conj", "cpow", "cproj", "creal", "csin",
            "csinh", "csqrt", "ctan", "ctanh", "norm",
        ] {
            assert_eq!(lookup(stem), lookup(&format!("{stem}l")), "{stem}");
            lookup(&format!("{stem}f"));
        }
        for stem in ["build", "mulcc", "mulcr"] {
            assert_eq!(lookup(&format!("_C{stem}")), lookup(&format!("_LC{stem}")));
            lookup(&format!("_FC{stem}"));
        }
    }
}
