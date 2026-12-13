//! ucrt math: libm wrappers (host libSystem libm / Rust std) and the MSVC
//! float classification helpers. `long double` == `double` on MSVC x64.

// Win64 aliases, floating-point classification and complex layouts follow
// Wine 12.0-rc2 dlls/ucrtbase/ucrtbase.spec, dlls/msvcrt/math.c and
// include/msvcrt/complex.h. Copyright 2000 Jon Griffiths, LGPL-2.1-or-later.
// Complex edge cases are exercised by Wine dlls/ucrtbase/tests/misc.c.

use super::errno::{self, EDOM, ERANGE};

/// Host libm (names re-bound so they don't clash with our exports).
mod m {
    extern "C" {
        pub fn erff(x: f32) -> f32;
        pub fn erfcf(x: f32) -> f32;
        pub fn tgammaf(x: f32) -> f32;
        pub fn lgammaf(x: f32) -> f32;
        pub fn logbf(x: f32) -> f32;
        pub fn j0(x: f64) -> f64;
        pub fn j1(x: f64) -> f64;
        pub fn jn(n: i32, x: f64) -> f64;
        pub fn y0(x: f64) -> f64;
        pub fn y1(x: f64) -> f64;
        pub fn yn(n: i32, x: f64) -> f64;
        #[link_name = "frexp"]
        pub fn frexp(x: f64, e: *mut i32) -> f64;
        #[link_name = "frexpf"]
        pub fn frexpf(x: f32, e: *mut i32) -> f32;
        #[link_name = "ldexp"]
        pub fn ldexp(x: f64, e: i32) -> f64;
        #[link_name = "ldexpf"]
        pub fn ldexpf(x: f32, e: i32) -> f32;
        #[link_name = "modf"]
        pub fn modf(x: f64, i: *mut f64) -> f64;
        #[link_name = "modff"]
        pub fn modff(x: f32, i: *mut f32) -> f32;
        #[link_name = "nearbyint"]
        pub fn nearbyint(x: f64) -> f64;
        #[link_name = "nearbyintf"]
        pub fn nearbyintf(x: f32) -> f32;
        #[link_name = "rint"]
        pub fn rint(x: f64) -> f64;
        #[link_name = "rintf"]
        pub fn rintf(x: f32) -> f32;
        #[link_name = "ilogb"]
        pub fn ilogb(x: f64) -> i32;
        #[link_name = "ilogbf"]
        pub fn ilogbf(x: f32) -> i32;
        #[link_name = "logb"]
        pub fn logb(x: f64) -> f64;
        #[link_name = "remainder"]
        pub fn remainder(x: f64, y: f64) -> f64;
        #[link_name = "remainderf"]
        pub fn remainderf(x: f32, y: f32) -> f32;
        #[link_name = "erf"]
        pub fn erf(x: f64) -> f64;
        #[link_name = "erfc"]
        pub fn erfc(x: f64) -> f64;
        #[link_name = "tgamma"]
        pub fn tgamma(x: f64) -> f64;
        #[link_name = "lgamma"]
        pub fn lgamma(x: f64) -> f64;
        #[link_name = "nextafter"]
        pub fn nextafter(x: f64, y: f64) -> f64;
        #[link_name = "nextafterf"]
        pub fn nextafterf(x: f32, y: f32) -> f32;
    }
}

// `#[inline(never)]`: exactly one copy of each builtin, so its address in other crates (the
// emulator's inline-callable tables) equals the export-table pointer (tiny functions are
// otherwise inlinable cross-crate and get a separate copy per crate).
macro_rules! unary {
    ($t:ty; $($name:ident => $f:expr),* $(,)?) => {
        $(#[inline(never)] pub extern "win64" fn $name(x: $t) -> $t { let f: fn($t) -> $t = $f; f(x) })*
    };
}
macro_rules! binary {
    ($t:ty; $($name:ident => $f:expr),* $(,)?) => {
        $(#[inline(never)] pub extern "win64" fn $name(x: $t, y: $t) -> $t { let f: fn($t, $t) -> $t = $f; f(x, y) })*
    };
}

// @exports acos asin atan cos sin tan cosh sinh tanh acosh asinh atanh exp exp2 expm1 log log10 log2 log1p sqrt cbrt ceil floor round trunc fabs
unary!(f64;
    acos => f64::acos, asin => f64::asin, atan => f64::atan,
    cos => f64::cos, sin => f64::sin, tan => f64::tan,
    cosh => f64::cosh, sinh => f64::sinh, tanh => f64::tanh,
    acosh => f64::acosh, asinh => f64::asinh, atanh => f64::atanh,
    exp => f64::exp, exp2 => f64::exp2, expm1 => f64::exp_m1,
    log => f64::ln, log10 => f64::log10, log2 => f64::log2, log1p => f64::ln_1p,
    sqrt => f64::sqrt, cbrt => f64::cbrt,
    ceil => f64::ceil, floor => f64::floor, round => f64::round, trunc => f64::trunc, fabs => f64::abs,
);
// @exports acosf asinf atanf cosf sinf tanf coshf sinhf tanhf expf exp2f expm1f logf log10f log2f log1pf sqrtf cbrtf ceilf floorf roundf truncf fabsf
unary!(f32;
    acosf => f32::acos, asinf => f32::asin, atanf => f32::atan,
    cosf => f32::cos, sinf => f32::sin, tanf => f32::tan,
    coshf => f32::cosh, sinhf => f32::sinh, tanhf => f32::tanh,
    expf => f32::exp, exp2f => f32::exp2, expm1f => f32::exp_m1,
    logf => f32::ln, log10f => f32::log10, log2f => f32::log2, log1pf => f32::ln_1p,
    sqrtf => f32::sqrt, cbrtf => f32::cbrt,
    ceilf => f32::ceil, floorf => f32::floor, roundf => f32::round, truncf => f32::trunc, fabsf => f32::abs,
);
// @exports atan2 pow fmod copysign hypot fmax fmin fdim _hypot _copysign
binary!(f64;
    atan2 => f64::atan2, pow => f64::powf, fmod => |a, b| a % b, copysign => f64::copysign,
    hypot => f64::hypot, fmax => f64::max, fmin => f64::min, fdim => |a, b| if a.is_nan() { a } else if b.is_nan() { b } else if a > b { a - b } else { 0.0 },
    _hypot => f64::hypot, _copysign => f64::copysign,
);
// @exports atan2f powf fmodf copysignf hypotf fmaxf fminf _hypotf _copysignf
binary!(f32;
    atan2f => f32::atan2, powf => f32::powf, fmodf => |a, b| a % b, copysignf => f32::copysign,
    hypotf => f32::hypot, fmaxf => f32::max, fminf => f32::min, _hypotf => f32::hypot, _copysignf => f32::copysign,
);

pub extern "win64" fn fma(x: f64, y: f64, z: f64) -> f64 {
    x.mul_add(y, z)
}
pub extern "win64" fn fmaf(x: f32, y: f32, z: f32) -> f32 {
    x.mul_add(y, z)
}
// Mixed float/integer signatures. On aarch64 the interpreter's host bridge
// passes Win64 argument slot k in x(k-1) and xmm0..3 in v0..v3, ignoring the
// callee's types (`aw2_game::emu::call_host_with_xmm`). AAPCS64 numbers integer
// and float parameters separately, so `f(x: f64, e: i32)` would read `e` from
// x0 = rcx (an unused slot-1 register) instead of x1 = rdx. The aarch64 exports
// therefore declare slot 1 as a dummy integer before the real integer argument;
// `x` is still the first float, v0 = xmm0.
#[cfg(not(target_arch = "aarch64"))]
pub unsafe extern "win64" fn frexp(x: f64, e: *mut i32) -> f64 {
    let mut slot = 0;
    let result = m::frexp(x, &mut slot);
    if !e.is_null() {
        e.write_unaligned(slot);
    }
    result
}
#[cfg(target_arch = "aarch64")]
pub unsafe extern "win64" fn frexp(_rcx: u64, e: *mut i32, x: f64) -> f64 {
    let mut slot = 0;
    let result = m::frexp(x, &mut slot);
    if !e.is_null() {
        e.write_unaligned(slot);
    }
    result
}
#[cfg(not(target_arch = "aarch64"))]
pub unsafe extern "win64" fn frexpf(x: f32, e: *mut i32) -> f32 {
    let mut slot = 0;
    let result = m::frexpf(x, &mut slot);
    if !e.is_null() {
        e.write_unaligned(slot);
    }
    result
}
#[cfg(target_arch = "aarch64")]
pub unsafe extern "win64" fn frexpf(_rcx: u64, e: *mut i32, x: f32) -> f32 {
    let mut slot = 0;
    let result = m::frexpf(x, &mut slot);
    if !e.is_null() {
        e.write_unaligned(slot);
    }
    result
}
#[cfg(not(target_arch = "aarch64"))]
pub extern "win64" fn ldexp(x: f64, e: i32) -> f64 {
    unsafe { m::ldexp(x, e) }
}
#[cfg(target_arch = "aarch64")]
pub extern "win64" fn ldexp(_rcx: u64, e: i32, x: f64) -> f64 {
    unsafe { m::ldexp(x, e) }
}
#[cfg(not(target_arch = "aarch64"))]
pub extern "win64" fn ldexpf(x: f32, e: i32) -> f32 {
    unsafe { m::ldexpf(x, e) }
}
#[cfg(target_arch = "aarch64")]
pub extern "win64" fn ldexpf(_rcx: u64, e: i32, x: f32) -> f32 {
    unsafe { m::ldexpf(x, e) }
}
#[cfg(not(target_arch = "aarch64"))]
pub extern "win64" fn scalbn(x: f64, e: i32) -> f64 {
    unsafe { m::ldexp(x, e) }
}
#[cfg(target_arch = "aarch64")]
pub extern "win64" fn scalbn(_rcx: u64, e: i32, x: f64) -> f64 {
    unsafe { m::ldexp(x, e) }
}
#[cfg(not(target_arch = "aarch64"))]
pub extern "win64" fn scalbnf(x: f32, e: i32) -> f32 {
    unsafe { m::ldexpf(x, e) }
}
#[cfg(target_arch = "aarch64")]
pub extern "win64" fn scalbnf(_rcx: u64, e: i32, x: f32) -> f32 {
    unsafe { m::ldexpf(x, e) }
}
#[cfg(not(target_arch = "aarch64"))]
pub unsafe extern "win64" fn modf(x: f64, i: *mut f64) -> f64 {
    let mut slot = 0.0;
    let result = m::modf(x, &mut slot);
    if !i.is_null() {
        i.write_unaligned(slot);
    }
    result
}
#[cfg(target_arch = "aarch64")]
pub unsafe extern "win64" fn modf(_rcx: u64, i: *mut f64, x: f64) -> f64 {
    let mut slot = 0.0;
    let result = m::modf(x, &mut slot);
    if !i.is_null() {
        i.write_unaligned(slot);
    }
    result
}
#[cfg(not(target_arch = "aarch64"))]
pub unsafe extern "win64" fn modff(x: f32, i: *mut f32) -> f32 {
    let mut slot = 0.0;
    let result = m::modff(x, &mut slot);
    if !i.is_null() {
        i.write_unaligned(slot);
    }
    result
}
#[cfg(target_arch = "aarch64")]
pub unsafe extern "win64" fn modff(_rcx: u64, i: *mut f32, x: f32) -> f32 {
    let mut slot = 0.0;
    let result = m::modff(x, &mut slot);
    if !i.is_null() {
        i.write_unaligned(slot);
    }
    result
}
pub extern "win64" fn nearbyint(x: f64) -> f64 {
    unsafe { m::nearbyint(x) }
}
pub extern "win64" fn nearbyintf(x: f32) -> f32 {
    unsafe { m::nearbyintf(x) }
}
pub extern "win64" fn rint(x: f64) -> f64 {
    unsafe { m::rint(x) }
}
pub extern "win64" fn rintf(x: f32) -> f32 {
    unsafe { m::rintf(x) }
}
/// `long lrint(double)` — Windows `long` is 32 bit.
pub extern "win64" fn lrint(x: f64) -> i32 {
    unsafe { m::rint(x) as i32 }
}
pub extern "win64" fn lrintf(x: f32) -> i32 {
    unsafe { m::rintf(x) as i32 }
}
pub extern "win64" fn llrint(x: f64) -> i64 {
    unsafe { m::rint(x) as i64 }
}
pub extern "win64" fn llrintf(x: f32) -> i64 {
    unsafe { m::rintf(x) as i64 }
}
pub extern "win64" fn lround(x: f64) -> i32 {
    x.round() as i32
}
pub extern "win64" fn lroundf(x: f32) -> i32 {
    x.round() as i32
}
pub extern "win64" fn llround(x: f64) -> i64 {
    x.round() as i64
}
pub extern "win64" fn llroundf(x: f32) -> i64 {
    x.round() as i64
}
pub extern "win64" fn ilogb(x: f64) -> i32 {
    unsafe { m::ilogb(x) }
}
pub extern "win64" fn ilogbf(x: f32) -> i32 {
    unsafe { m::ilogbf(x) }
}
pub extern "win64" fn logb(x: f64) -> f64 {
    if x == 0.0 { errno::set(ERANGE); }
    unsafe { m::logb(x) }
}
pub extern "win64" fn remainder(x: f64, y: f64) -> f64 {
    unsafe { m::remainder(x, y) }
}
pub extern "win64" fn remainderf(x: f32, y: f32) -> f32 {
    unsafe { m::remainderf(x, y) }
}
#[inline(never)]
pub extern "win64" fn nextafter(x: f64, y: f64) -> f64 {
    let result = unsafe { m::nextafter(x, y) };
    if x != y && (result.is_infinite() || result.is_subnormal() || result == 0.0) {
        errno::set(ERANGE);
    }
    result
}
#[inline(never)]
pub extern "win64" fn nextafterf(x: f32, y: f32) -> f32 {
    let result = unsafe { m::nextafterf(x, y) };
    if x != y && (result.is_infinite() || result.is_subnormal() || result == 0.0) {
        errno::set(ERANGE);
    }
    result
}
pub extern "win64" fn erf(x: f64) -> f64 {
    unsafe { m::erf(x) }
}
pub extern "win64" fn erfc(x: f64) -> f64 {
    unsafe { m::erfc(x) }
}
pub extern "win64" fn tgamma(x: f64) -> f64 {
    unsafe { m::tgamma(x) }
}
pub extern "win64" fn lgamma(x: f64) -> f64 {
    unsafe { m::lgamma(x) }
}
pub unsafe extern "win64" fn nan(_tag: *const u8) -> f64 {
    f64::NAN
}
pub unsafe extern "win64" fn nanf(_tag: *const u8) -> f32 {
    f32::NAN
}

// ---------------------------------------------------------------------------
// MSVC classification helpers
// ---------------------------------------------------------------------------

const FP_INFINITE: i16 = 1;
const FP_NAN: i16 = 2;
const FP_NORMAL: i16 = -1;
const FP_SUBNORMAL: i16 = -2;
const FP_ZERO: i16 = 0;

fn class64(x: f64) -> i16 {
    use std::num::FpCategory::*;
    match x.classify() {
        Nan => FP_NAN,
        Infinite => FP_INFINITE,
        Zero => FP_ZERO,
        Subnormal => FP_SUBNORMAL,
        Normal => FP_NORMAL,
    }
}
fn class32(x: f32) -> i16 {
    match x.classify() {
        std::num::FpCategory::Nan => FP_NAN,
        std::num::FpCategory::Infinite => FP_INFINITE,
        std::num::FpCategory::Zero => FP_ZERO,
        std::num::FpCategory::Subnormal => FP_SUBNORMAL,
        std::num::FpCategory::Normal => FP_NORMAL,
    }
}

pub extern "win64" fn _dclass(x: f64) -> i16 {
    class64(x)
}
pub extern "win64" fn _ldclass(x: f64) -> i16 {
    class64(x)
}
pub extern "win64" fn _fdclass(x: f32) -> i16 {
    class32(x)
}
pub unsafe extern "win64" fn _dtest(x: *const f64) -> i16 {
    class64(x.read_unaligned())
}
pub unsafe extern "win64" fn _ldtest(x: *const f64) -> i16 {
    class64(x.read_unaligned())
}
pub unsafe extern "win64" fn _fdtest(x: *const f32) -> i16 {
    _fdclass(x.read_unaligned())
}
pub extern "win64" fn _dsign(x: f64) -> i32 {
    if x.is_sign_negative() {
        0x8000
    } else {
        0
    }
}
pub extern "win64" fn _ldsign(x: f64) -> i32 {
    _dsign(x)
}
pub extern "win64" fn _fdsign(x: f32) -> i32 {
    if x.is_sign_negative() {
        0x8000
    } else {
        0
    }
}
fn pcomp(x: f64, y: f64) -> i32 {
    // _FP_LT 1, _FP_EQ 2, _FP_GT 4; 0 = unordered.
    if x < y {
        1
    } else if x == y {
        2
    } else if x > y {
        4
    } else {
        0
    }
}
pub extern "win64" fn _dpcomp(x: f64, y: f64) -> i32 {
    pcomp(x, y)
}
pub extern "win64" fn _ldpcomp(x: f64, y: f64) -> i32 {
    pcomp(x, y)
}
pub extern "win64" fn _fdpcomp(x: f32, y: f32) -> i32 {
    pcomp(x as f64, y as f64)
}
pub extern "win64" fn _finite(x: f64) -> i32 {
    x.is_finite() as i32
}
pub extern "win64" fn _finitef(x: f32) -> i32 {
    x.is_finite() as i32
}
#[inline(never)]
pub extern "win64" fn _isnan(x: f64) -> i32 {
    x.is_nan() as i32
}
#[inline(never)]
pub extern "win64" fn isnan(x: f64) -> i32 {
    x.is_nan() as i32
}
#[inline(never)]
pub extern "win64" fn _isnanf(x: f32) -> i32 {
    x.is_nan() as i32
}
pub extern "win64" fn _fpclass(x: f64) -> i32 {
    use std::num::FpCategory::*;
    let neg = x.is_sign_negative();
    match x.classify() {
        Nan => {
            if x.to_bits() & (1 << 51) != 0 {
                2
            } else {
                1
            }
        }
        Infinite => {
            if neg {
                4
            } else {
                0x200
            }
        }
        Normal => {
            if neg {
                8
            } else {
                0x100
            }
        }
        Subnormal => {
            if neg {
                0x10
            } else {
                0x80
            }
        }
        Zero => {
            if neg {
                0x20
            } else {
                0x40
            }
        }
    }
}
pub extern "win64" fn _fpclassf(x: f32) -> i32 {
    // Widening would normalize subnormals and quiet signaling NaNs.
    let bits = x.to_bits();
    let negative = bits >> 31 != 0;
    match x.classify() {
        std::num::FpCategory::Nan => if bits & (1 << 22) != 0 { 2 } else { 1 },
        std::num::FpCategory::Infinite => if negative { 4 } else { 0x200 },
        std::num::FpCategory::Normal => if negative { 8 } else { 0x100 },
        std::num::FpCategory::Subnormal => if negative { 0x10 } else { 0x80 },
        std::num::FpCategory::Zero => if negative { 0x20 } else { 0x40 },
    }
}
pub extern "win64" fn _chgsign(x: f64) -> f64 {
    -x
}
pub extern "win64" fn _logb(x: f64) -> f64 {
    logb(x)
}
#[cfg(not(target_arch = "aarch64"))]
pub extern "win64" fn _scalb(x: f64, e: i32) -> f64 {
    scalbn(x, e)
}
/// aarch64 bridge layout; see the note above `frexp`.
#[cfg(target_arch = "aarch64")]
pub extern "win64" fn _scalb(_rcx: u64, e: i32, x: f64) -> f64 {
    scalbn(0, e, x)
}

// C99 single precision entry points. Keep the float operations in their
// original precision, including the sign and payload bits of NaNs.
pub extern "win64" fn _chgsignf(x: f32) -> f32 {
    f32::from_bits(x.to_bits() ^ 0x8000_0000)
}
pub extern "win64" fn acoshf(x: f32) -> f32 {
    if x < 1.0 { errno::set(EDOM); }
    x.acosh()
}
pub extern "win64" fn asinhf(x: f32) -> f32 {
    x.asinh()
}
pub extern "win64" fn atanhf(x: f32) -> f32 {
    if x.abs() > 1.0 {
        errno::set(EDOM);
    } else if x.abs() == 1.0 {
        errno::set(ERANGE);
    }
    x.atanh()
}
pub extern "win64" fn fdimf(x: f32, y: f32) -> f32 {
    if x.is_nan() { x } else if y.is_nan() { y } else if x > y { x - y } else { 0.0 }
}
pub extern "win64" fn erff(x: f32) -> f32 {
    unsafe { m::erff(x) }
}
pub extern "win64" fn erfcf(x: f32) -> f32 {
    unsafe { m::erfcf(x) }
}
pub extern "win64" fn tgammaf(x: f32) -> f32 {
    let r = unsafe { m::tgammaf(x) };
    if x < 0.0 && (x.is_infinite() || x.fract() == 0.0) {
        errno::set(EDOM);
    } else if x.is_finite() && (r.is_infinite() || r == 0.0) {
        errno::set(ERANGE);
    }
    r
}
pub extern "win64" fn lgammaf(x: f32) -> f32 {
    let r = unsafe { m::lgammaf(x) };
    if x.is_finite() && r.is_infinite() { errno::set(ERANGE); }
    r
}
pub extern "win64" fn logbf(x: f32) -> f32 {
    if x == 0.0 { errno::set(ERANGE); }
    unsafe { m::logbf(x) }
}

pub extern "win64" fn nexttowardf(x: f32, toward: f64) -> f32 {
    if x.is_nan() || toward.is_nan() {
        return (f64::from(x) + toward) as f32;
    }
    // Comparing before narrowing matters when the target lies between two
    // consecutive f32s. The equality case includes opposite signed zeroes.
    let x64 = f64::from(x);
    if x64 == toward {
        return toward as f32;
    }
    nextafterf(x, if toward > x64 { f32::INFINITY } else { f32::NEG_INFINITY })
}

pub extern "win64" fn _j0(x: f64) -> f64 {
    unsafe { m::j0(x) }
}
pub extern "win64" fn _j1(x: f64) -> f64 {
    unsafe { m::j1(x) }
}
pub extern "win64" fn _y0(x: f64) -> f64 {
    unsafe { m::y0(x) }
}
pub extern "win64" fn _y1(x: f64) -> f64 {
    unsafe { m::y1(x) }
}

// n occupies RCX and the second argument is XMM1 on Win64.
#[cfg(not(target_arch = "aarch64"))]
pub extern "win64" fn _jn(n: i32, x: f64) -> f64 {
    unsafe { m::jn(n, x) }
}
#[cfg(target_arch = "aarch64")]
pub extern "win64" fn _jn(n: i32, _xmm0: f64, x: f64) -> f64 {
    unsafe { m::jn(n, x) }
}
#[cfg(not(target_arch = "aarch64"))]
pub extern "win64" fn _yn(n: i32, x: f64) -> f64 {
    unsafe { m::yn(n, x) }
}
#[cfg(target_arch = "aarch64")]
pub extern "win64" fn _yn(n: i32, _xmm0: f64, x: f64) -> f64 {
    unsafe { m::yn(n, x) }
}

// Host remquo need only return three quotient bits. Wine preserves 31. Compute
// floor(abs(x / y)) modulo 2^31 by dividing integer significands and shifting
// the remainder. This remains exact for quotients too large to fit in a double.
fn quotient_bits(x: f64, y: f64, remainder: f64) -> i32 {
    if !x.is_finite() || !y.is_finite() || x == 0.0 || y == 0.0 {
        return 0;
    }
    let parts = |v: f64| {
        let bits = v.abs().to_bits();
        let exp = (bits >> 52) as i32;
        let fraction = bits & ((1u64 << 52) - 1);
        if exp == 0 { (fraction, 1) } else { (fraction | (1u64 << 52), exp) }
    };
    let (a, ea) = parts(x);
    let (b, eb) = parts(y);
    let mut q = 0u32;
    if ea >= eb {
        q = (a / b) as u32;
        let mut residual = a % b;
        for _ in 0..ea - eb {
            residual <<= 1;
            q = q.wrapping_shl(1);
            if residual >= b {
                residual -= b;
                q |= 1;
            }
        }
    }
    // IEEE remainder uses ties-to-even. A sign reversal means rounding up.
    if remainder != 0.0 && remainder.is_sign_negative() != x.is_sign_negative() {
        q = q.wrapping_add(1);
    }
    let q = (q & 0x7fff_ffff) as i32;
    if x.is_sign_negative() != y.is_sign_negative() { -q } else { q }
}

pub(crate) unsafe fn remquo_impl(x: f64, y: f64, out: *mut i32) -> f64 {
    if y == 0.0 || x.is_infinite() { errno::set(EDOM); }
    let r = remainder(x, y);
    if !out.is_null() {
        out.write_unaligned(quotient_bits(x, y, r));
    }
    r
}

pub(crate) unsafe fn remquof_impl(x: f32, y: f32, out: *mut i32) -> f32 {
    if y == 0.0 || x.is_infinite() { errno::set(EDOM); }
    let r = remainderf(x, y);
    if !out.is_null() {
        out.write_unaligned(quotient_bits(x.into(), y.into(), r.into()));
    }
    r
}

#[cfg(not(target_arch = "aarch64"))]
pub unsafe extern "win64" fn remquo(x: f64, y: f64, out: *mut i32) -> f64 {
    remquo_impl(x, y, out)
}
#[cfg(target_arch = "aarch64")]
pub unsafe extern "win64" fn remquo(_rcx: u64, _rdx: u64, out: *mut i32, x: f64, y: f64) -> f64 {
    remquo_impl(x, y, out)
}
#[cfg(not(target_arch = "aarch64"))]
pub unsafe extern "win64" fn remquof(x: f32, y: f32, out: *mut i32) -> f32 {
    remquof_impl(x, y, out)
}
#[cfg(target_arch = "aarch64")]
pub unsafe extern "win64" fn remquof(_rcx: u64, _rdx: u64, out: *mut i32, x: f32, y: f32) -> f32 {
    remquof_impl(x, y, out)
}

// Win64 returns an eight-byte _Fcomplex in RAX. A sixteen-byte _Dcomplex
// result uses a hidden first pointer in RCX, shifting the inputs to XMM1/2.
// Input _Dcomplex structures are likewise passed by address.
pub extern "win64" fn _FCbuild(real: f32, imag: f32) -> u64 {
    u64::from(real.to_bits()) | (u64::from(imag.to_bits()) << 32)
}

pub extern "win64" fn crealf(value: u64) -> f32 {
    f32::from_bits(value as u32)
}

pub extern "win64" fn cimagf(value: u64) -> f32 {
    f32::from_bits((value >> 32) as u32)
}

pub extern "win64" fn cargf(value: u64) -> f32 {
    cimagf(value).atan2(crealf(value))
}

unsafe fn complex_out(out: *mut f64, real: f64, imag: f64) -> *mut f64 {
    if !out.is_null() {
        out.write_unaligned(real);
        out.add(1).write_unaligned(imag);
    }
    out
}

#[cfg(not(target_arch = "aarch64"))]
pub unsafe extern "win64" fn _Cbuild(out: *mut f64, real: f64, imag: f64) -> *mut f64 {
    complex_out(out, real, imag)
}
#[cfg(target_arch = "aarch64")]
pub unsafe extern "win64" fn _Cbuild(out: *mut f64, _xmm0: f64, real: f64, imag: f64) -> *mut f64 {
    complex_out(out, real, imag)
}

pub unsafe extern "win64" fn creal(z: *const f64) -> f64 {
    z.read_unaligned()
}

pub unsafe extern "win64" fn cimag(z: *const f64) -> f64 {
    z.add(1).read_unaligned()
}

pub unsafe extern "win64" fn carg(z: *const f64) -> f64 {
    cimag(z).atan2(creal(z))
}

pub unsafe extern "win64" fn _cabs(z: *const f64) -> f64 {
    creal(z).hypot(cimag(z))
}

pub unsafe extern "win64" fn cexp(out: *mut f64, z: *const f64) -> *mut f64 {
    if out.is_null() || z.is_null() {
        return std::ptr::null_mut();
    }
    let (x, y) = (creal(z), cimag(z));
    if !y.is_finite() {
        if x == f64::NEG_INFINITY {
            return complex_out(out, 0.0, 0.0f64.copysign(y));
        }
        if y.is_infinite() && !x.is_nan() {
            errno::set(EDOM);
        }
        let real = if x == f64::INFINITY { x } else { f64::NAN };
        return complex_out(out, real, f64::NAN);
    }
    let (real, imag) = if y == 0.0 {
        (x.exp(), y)
    } else {
        let (sin, cos) = y.sin_cos();
        if x.is_finite() && x > 709.0 && x < 1455.0 {
            // exp(x) may overflow while its product with a tiny sine or
            // cosine remains finite. Scale each component in stages.
            let factor = (x * 0.25).exp();
            let component = |v: f64| (((v * factor) * factor) * factor) * factor;
            (component(cos), component(sin))
        } else {
            let factor = x.exp();
            (factor * cos, factor * sin)
        }
    };
    if x.is_finite() && (real.is_infinite() || imag.is_infinite() || (real == 0.0 && imag == 0.0)) {
        errno::set(ERANGE);
    }
    complex_out(out, real, imag)
}

// Win64 long is 32 bits and long double is binary64. These are the exact
// ABI-compatible aliases in Wine's UCRT specification, including mixed args.
// @exports _logbf _nextafter _nextafterf _scalbf acoshl asinhl atanhl cbrtl copysignl erfcl erfl
// @exports exp2l expm1l fdiml fmal fmaxl fminl ilogbl lgammal llrintl llroundl log1pl log2l logbl
// @exports lrintl lroundl nanl nearbyintl nextafterl nexttoward nexttowardl remainderl remquol
// @exports rintl roundl scalbln scalblnf scalblnl scalbnl tgammal truncl
pub use self::{
    _scalb as scalbln, _scalb as scalblnl, _scalb as scalbnl, acosh as acoshl, asinh as asinhl,
    atanh as atanhl, cbrt as cbrtl, copysign as copysignl, erf as erfl, erfc as erfcl,
    exp2 as exp2l, expm1 as expm1l, fdim as fdiml, fma as fmal, fmax as fmaxl, fmin as fminl,
    ilogb as ilogbl, lgamma as lgammal, llrint as llrintl, llround as llroundl, log1p as log1pl,
    log2 as log2l, logb as logbl, logbf as _logbf, lrint as lrintl, lround as lroundl, nan as nanl,
    nearbyint as nearbyintl, nextafter as _nextafter, nextafter as nextafterl, nextafter as nexttoward,
    nextafter as nexttowardl, nextafterf as _nextafterf, remainder as remainderl, remquo as remquol,
    rint as rintl, round as roundl, scalbnf as _scalbf, scalbnf as scalblnf, tgamma as tgammal,
    trunc as truncl,
};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn win64_complex_layout_signed_zeros_and_scaled_exponential() {
        let packed = _FCbuild(-0.0, 1.5);
        assert_eq!(crealf(packed).to_bits(), (-0.0f32).to_bits());
        assert_eq!(cimagf(packed), 1.5);
        assert_eq!(cargf(packed), std::f32::consts::FRAC_PI_2);
        unsafe {
            let mut bytes = [0xccu8; 18];
            let z = bytes.as_mut_ptr().add(1).cast::<f64>();
            #[cfg(target_arch = "aarch64")]
            assert_eq!(_Cbuild(z, -19.0, 3.0, 4.0), z);
            #[cfg(not(target_arch = "aarch64"))]
            assert_eq!(_Cbuild(z, 3.0, 4.0), z);
            assert_eq!((creal(z), cimag(z), _cabs(z)), (3.0, 4.0, 5.0));
            complex_out(z, f64::INFINITY, -0.0);
            assert_eq!(cexp(z, z), z);
            assert_eq!(creal(z), f64::INFINITY);
            assert_eq!(cimag(z).to_bits(), (-0.0f64).to_bits());
            complex_out(z, 709.8, std::f64::consts::PI);
            cexp(z, z);
            assert_eq!(creal(z), f64::NEG_INFINITY);
            assert!((cimag(z) / 2.2399282475936458e292 - 1.0).abs() < 2.0e-15);
            assert_eq!(errno::get(), ERANGE);
            complex_out(z, 1.0, f64::INFINITY);
            cexp(z, z);
            assert!(creal(z).is_nan() && cimag(z).is_nan());
            assert_eq!(errno::get(), EDOM);
            assert_eq!((bytes[0], bytes[17]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn quotient_bits_follow_ties_even_sign_and_win64_odd_output() {
        let mut bytes = [0x55u8; 6];
        unsafe {
            let out = bytes.as_mut_ptr().add(1).cast::<i32>();
            for (x, y, r, q) in [
                (5.0, 2.0, 1.0, 2), (7.0, 2.0, -1.0, 4), (-7.0, 2.0, 1.0, -4),
                (7.0, -2.0, -1.0, -4), (0.75, 1.0, -0.25, 1), (0.5, 1.0, 0.5, 0),
                (2147483771.0, 1.0, 0.0, 123), (123456789.0, 1.0, 0.0, 123456789),
            ] {
                #[cfg(target_arch = "aarch64")]
                let value = remquo(0, 0, out, x, y);
                #[cfg(not(target_arch = "aarch64"))]
                let value = remquo(x, y, out);
                assert_eq!((value, out.read_unaligned()), (r, q));
            }
            assert_eq!(remquof_impl(f32::from_bits(9), f32::from_bits(2), out), f32::from_bits(1));
            assert_eq!(out.read_unaligned(), 4);
            assert!(remquo_impl(1.0, 0.0, out).is_nan());
            assert_eq!((out.read_unaligned(), errno::get()), (0, EDOM));
            assert_eq!((bytes[0], bytes[5]), (0x55, 0x55));
        }
    }

    #[test]
    fn float_classification_and_direction_retain_source_precision() {
        assert_eq!(_fpclassf(f32::from_bits(1)), 0x80);
        assert_eq!(_fpclassf(-f32::from_bits(1)), 0x10);
        assert_eq!(_fpclassf(f32::from_bits(0x7f80_0001)), 1);
        assert_eq!(_fpclassf(f32::from_bits(0x7fc0_0001)), 2);
        assert_eq!(_chgsignf(f32::from_bits(0x7f80_0001)).to_bits(), 0xff80_0001);
        assert!(fdim(f64::NAN, 1.0).is_nan() && fdimf(1.0, f32::NAN).is_nan());
        assert_eq!(nexttowardf(1.0, 1.0 + f64::EPSILON), 1.0f32.next_up());
        assert_eq!(nexttowardf(1.0, 1.0 - f64::EPSILON), 1.0f32.next_down());
        assert_eq!(nexttowardf(0.0, -0.0).to_bits(), (-0.0f32).to_bits());
        errno::set(0);
        assert_eq!(nexttowardf(0.0, 1.0).to_bits(), 1);
        assert_eq!(errno::get(), ERANGE);
        let mut raw = [0xccu8; 10];
        unsafe {
            let out = raw.as_mut_ptr().add(1).cast::<f64>();
            #[cfg(target_arch = "aarch64")]
            let result = modf(0, out, -3.75);
            #[cfg(not(target_arch = "aarch64"))]
            let result = modf(-3.75, out);
            assert_eq!((out.read_unaligned(), result), (-3.0, -0.75));
            assert_eq!(_dtest(out), FP_NORMAL);
            out.cast::<f32>().write_unaligned(f32::from_bits(1));
            assert_eq!(_fdtest(out.cast()), FP_SUBNORMAL);
            assert_eq!((raw[0], raw[9]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn classes() {
        assert_eq!(_dclass(0.0), FP_ZERO);
        assert_eq!(_dclass(f64::NAN), FP_NAN);
        assert_eq!(_dclass(1.0), FP_NORMAL);
        assert_eq!(_dclass(f64::MIN_POSITIVE / 2.0), FP_SUBNORMAL);
        assert_eq!(_fdclass(f32::INFINITY), FP_INFINITE);
        assert_eq!(_dpcomp(1.0, 2.0), 1);
        assert_eq!(_dpcomp(f64::NAN, 2.0), 0);
        assert_eq!(_fpclass(-0.0), 0x20);
        assert_eq!(fmod(7.5, 2.0), 1.5);
        let mut e = 0;
        #[cfg(target_arch = "x86_64")]
        assert_eq!(unsafe { frexp(8.0, &mut e) }, 0.5);
        #[cfg(not(target_arch = "x86_64"))]
        assert_eq!(unsafe { frexp(0, &mut e, 8.0) }, 0.5);
        assert_eq!(e, 4);
        assert_eq!(lrint(2.5), 2);
        assert_eq!(nextafterf(1.0f32, 2.0f32), f32::from_bits(1.0f32.to_bits() + 1));
        assert_eq!(nextafterf(1.0f32, 0.0f32), f32::from_bits(1.0f32.to_bits() - 1));
        assert_eq!(nextafter(1.0f64, 2.0f64), f64::from_bits(1.0f64.to_bits() + 1));
    }
}
