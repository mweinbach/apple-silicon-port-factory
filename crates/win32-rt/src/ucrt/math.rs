//! ucrt math: libm wrappers (host libSystem libm / Rust std) and the MSVC
//! float classification helpers. `long double` == `double` on MSVC x64.

// Win64 aliases, floating-point classification and complex layouts follow
// Wine 12.0-rc2 dlls/ucrtbase/ucrtbase.spec, dlls/msvcrt/math.c and
// include/msvcrt/complex.h. Copyright 2000 Jon Griffiths, LGPL-2.1-or-later.
// Complex edge cases are exercised by Wine dlls/ucrtbase/tests/misc.c.

use super::errno::{self, EDOM, ERANGE};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::LazyLock;

// The UCRT spellings take the same in-place array of 16-bit words
// as the legacy STL _Dnorm and _FDnorm (MSVC xmath.h).
// @exports _dnorm _fdnorm
pub(crate) use crate::misc::msvcp140::{ucrt_dnorm as _dnorm, ucrt_fdnorm as _fdnorm};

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

// The Windows _exception layout and callback policy follow Wine 12.0-rc2
// dlls/msvcrt/math.c (notice above) and the Microsoft CRT _matherr reference.
#[repr(C)]
struct MathError {
    kind: i32,
    _pad: u32,
    name: *const u8,
    arg1: f64,
    arg2: f64,
    retval: f64,
}
const _: () = assert!(size_of::<MathError>() == 40);

static USER_MATHERR: AtomicUsize = AtomicUsize::new(0);

pub(super) fn set_user_matherr(handler: usize) {
    USER_MATHERR.store(handler, Ordering::Release);
}

const DOMAIN: i32 = 1;
const SING: i32 = 2;
const OVERFLOW: i32 = 3;
const UNDERFLOW: i32 = 4;

/// Invoke a CRT's registered _matherr callback. A caller using another
/// CRT passes its own registration. The function name has static storage.
///
/// # Safety
/// A nonzero handler must be a valid Win64 callback accepting _exception*.
pub(crate) unsafe fn math_error(
    handler: usize, kind: i32, name: &'static [u8], arg1: f64, arg2: f64, retval: f64,
) -> f64 {
    debug_assert_eq!(name.last(), Some(&0));
    let mut error = MathError { kind, _pad: 0, name: name.as_ptr(), arg1, arg2, retval };
    let handled = if handler == 0 {
        false
    } else {
        let argument = &raw mut error as u64;
        // A nested call_guest8 may forward the guest callback's volatile
        // XMM0 through TLS as the enclosing function's floating result.
        // Capture both registers directly and consume only the handler's
        // EAX. The CRT return value comes from _exception.retval below.
        let action = if crate::has_guest_xmm_dispatcher() {
            crate::call_guest8_xmm(handler, argument, 0, 0, 0, 0, 0, 0, 0, [0; 4]).0
        } else {
            crate::call_guest8(handler, argument, 0, 0, 0, 0, 0, 0, 0)
        };
        action as i32 != 0
    };
    if !handled {
        match kind {
            DOMAIN => errno::set(EDOM),
            SING | OVERFLOW => errno::set(ERANGE),
            UNDERFLOW | 0 => {} // Wine leaves errno alone for underflow.
            _ => log::warn!("unrecognized CRT math error {kind}"),
        }
    }
    // A zero callback result still allows overriding the numerical result.
    error.retval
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

// This CRT switch controls dispatch inside the math library. It never
// changes guest CPUID or the required single rounding of C99 fma/fmaf.
// See Microsoft Learn, _get_FMA3_enable / _set_FMA3_enable. Wine 12.0-rc2
// dlls/msvcrt/math.c has only stubs for these two Win64 entry points.
static FMA3_AVAILABLE: LazyLock<bool> = LazyLock::new(|| {
    #[cfg(target_arch = "x86_64")]
    {
        std::is_x86_feature_detected!("fma")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        use crate::kernel32::sysinfo::{processor_feature, synthetic_cpuid};
        synthetic_cpuid(1, 0).2 & (1 << 12) != 0 && processor_feature(39) // FMA + OS AVX state
    }
});
static FMA3_ENABLED: AtomicBool = AtomicBool::new(true);

// Older CRTs can share the guest capability while keeping their own switch.
pub(crate) fn fma3_available() -> bool {
    *FMA3_AVAILABLE
}

pub extern "win64" fn _get_FMA3_enable() -> i32 {
    i32::from(FMA3_ENABLED.load(Ordering::Relaxed) && fma3_available())
}

pub extern "win64" fn _set_FMA3_enable(flag: i32) -> i32 {
    let enabled = flag != 0 && fma3_available();
    FMA3_ENABLED.store(enabled, Ordering::Relaxed);
    i32::from(enabled)
}

// _except1 exception priority, mask combinations and result substitution
// adapted from Wine 12.0-rc2 dlls/msvcrt/math.c (notice above). The CRT
// reason bits are neither FE_* nor MXCSR status bits.
const FLT_DIVIDE_BY_ZERO: u32 = 0xc000_008e;
const FLT_INEXACT_RESULT: u32 = 0xc000_008f;
const FLT_INVALID_OPERATION: u32 = 0xc000_0090;
const FLT_OVERFLOW: u32 = 0xc000_0091;
const FLT_UNDERFLOW: u32 = 0xc000_0093;

fn math_exception(fpe: u32, cw: u32, result: f64) -> Result<(f64, u32), u32> {
    let (reason, status, exception) = match fpe.trailing_zeros() {
        0 => (1, 8, FLT_OVERFLOW),
        1 => (2, 16, FLT_UNDERFLOW),
        2 => (4, 4, FLT_DIVIDE_BY_ZERO),
        3 => (8, 1, FLT_INVALID_OPERATION),
        4 => (16, 32, FLT_INEXACT_RESULT),
        _ => return Ok((result, 0)),
    };
    let flags = if fpe == reason {
        status
    } else if reason <= 4 && fpe == (reason | 16) {
        status | 32
    } else {
        return Err(exception);
    };
    if (cw >> 7) & flags == 0 {
        return Err(exception);
    }
    let adjusted = match exception {
        FLT_OVERFLOW => f64::INFINITY.copysign(result),
        FLT_UNDERFLOW => 0.0f64.copysign(result),
        _ => result,
    };
    Ok((adjusted, flags))
}

// Only the exception masks and rounding mode come from the saved word.
// As in _control87, a control change clears status and leaves FTZ/DAZ alone.
fn exception_mxcsr(old: u32, cw: u32, flags: u32) -> u32 {
    if (old ^ cw) & 0x7f80 == 0 {
        old | flags
    } else {
        (old & 0x8040) | (cw & 0x7f80)
    }
}

// Keep Wine's operation WORD next to this exception's record for its
// synchronous lifetime. The filter can recognize our software exception
// without interpreting arbitrary hardware exception arguments as pointers.
#[repr(C)]
struct SoftwareMathException {
    record: crate::unwind::ExceptionRecord,
    operation: u16,
}

// Win64 uses ECX, EDX, XMM2, XMM3 and two stack slots. On Apple Silicon
// reserve x2/x3 as well as d0/d1 to put the stack slots in x4/x5.
#[inline(never)]
pub unsafe extern "win64" fn _except1(
    fpe: u32,
    op: u32,
    #[cfg(target_arch = "aarch64")] _r8: u64,
    #[cfg(target_arch = "aarch64")] _r9: u64,
    #[cfg(target_arch = "aarch64")] _xmm0: f64,
    #[cfg(target_arch = "aarch64")] _xmm1: f64,
    arg: f64,
    result: f64,
    cw: u32,
    _reserved: *mut std::ffi::c_void,
) -> f64 {
    use super::runtime::{guest_mxcsr, set_guest_mxcsr};
    use crate::unwind;
    let code = match math_exception(fpe, cw, result) {
        Ok((value, flags)) => {
            set_guest_mxcsr(exception_mxcsr(guest_mxcsr(), cw, flags));
            return value;
        }
        Err(code) => code,
    };
    let operation = (op << 5) as u16;
    let mut caller = unwind::Context::zeroed();
    if let Some(cursor) = unwind::guest_caller_context(_except1 as *const () as usize, &mut caller) {
        // Resuming a guest exception jumps directly to the instruction after
        // the call. Set up the return state before dispatch so a guest filter
        // can inspect or replace XMM0 and MXCSR in the continuation context.
        caller.xmm_mut(0)[..8].copy_from_slice(&result.to_le_bytes());
        caller.xmm_mut(2)[..8].copy_from_slice(&arg.to_le_bytes());
        caller.mx_csr = exception_mxcsr(caller.mx_csr, cw, 0);
        caller.flt_save[24..28].copy_from_slice(&caller.mx_csr.to_le_bytes());
        let mut exception = SoftwareMathException {
            record: unwind::guest_exception_record(code, caller.rip, &[]),
            operation,
        };
        exception.record.number_parameters = 1;
        exception.record.information[0] = &raw mut exception.operation as u64;
        unwind::dispatch_exception_at(&mut exception.record, &mut caller, cursor);
    } else {
        #[cfg(target_arch = "x86_64")]
        {
            // Expose the same writable WORD to native exception handlers.
            let mut native_operation = operation;
            let arg = &raw mut native_operation as u64;
            unwind::raise_exception_raw(code as u64, 0, 1, &raw const arg as u64);
        }
        #[cfg(not(target_arch = "x86_64"))]
        log::warn!("_except1: no guest callout for floating-point exception {code:#x}");
    }
    set_guest_mxcsr(exception_mxcsr(guest_mxcsr(), cw, 0));
    result
}

// MSVC x64 fpieee.h: the union contains a 16-byte aligned _FP128. Its
// trailing bitfields occupy another DWORD, so each _FPIEEE_VALUE is 32
// bytes. The public-domain Wine 12.0-rc2 include/msvcrt/fpieee.h describes
// the bitfields. Do not use the smaller GNU pack(8) layout here.
#[repr(C, align(16))]
#[derive(Default)]
struct IeeeValue {
    bits: [u8; 16],
    kind: u32,
    _pad: [u8; 12],
}

impl IeeeValue {
    fn double(xmm: [u8; 16]) -> Self {
        let mut value = Self::default();
        value.bits[..8].copy_from_slice(&xmm[..8]);
        value.kind = 3; // OperandValid and _FpFormatFp64
        value
    }
}

#[repr(C)]
struct IeeeRecord {
    control: u32,
    cause: u32,
    enable: u32,
    status: u32,
    operand1: IeeeValue,
    operand2: IeeeValue,
    result: IeeeValue,
}
const _: () = assert!(size_of::<IeeeRecord>() == 112 && std::mem::offset_of!(IeeeRecord, result) == 80);

// Filter list follows Wine 12.0-rc2 dlls/msvcrt/except.c, Copyright 2000
// Jon Griffiths, 2005 Juan Lang, LGPL-2.1-or-later. Microsoft documents the
// record and continuation contract in the CRT reference for _fpieee_flt.
// Only our _except1 has a known software operand and destination. Hardware
// traps need instruction decoding and must continue the exception search.
pub unsafe extern "win64" fn _fpieee_flt(code: u32, ptrs: *const [usize; 2], handler: usize) -> i32 {
    use super::runtime::status_from_mxcsr;
    use crate::kernel32::memory::inaccessible;
    use crate::unwind::{Context, ExceptionRecord, CONTEXT_FLOATING_POINT};
    const SEARCH: i32 = 0;
    const CONTINUE: i32 = -1;
    let cause = match code {
        FLT_INEXACT_RESULT => 1,
        FLT_UNDERFLOW => 2,
        FLT_OVERFLOW => 4,
        FLT_DIVIDE_BY_ZERO => 8,
        FLT_INVALID_OPERATION => 16,
        _ => return SEARCH,
    };
    if ptrs.is_null()
        || handler == 0
        || inaccessible(ptrs as usize, size_of::<[usize; 2]>(), false).is_some()
        || inaccessible(handler, 1, false).is_some()
    {
        return SEARCH;
    }
    let [rec, ctx] = ptrs.read_unaligned();
    if inaccessible(rec, size_of::<ExceptionRecord>(), false).is_some() {
        return SEARCH;
    }
    let record = (rec as *const ExceptionRecord).read_unaligned();
    let operation = rec + std::mem::offset_of!(SoftwareMathException, operation);
    if record.code != code || record.number_parameters != 1 || record.information[0] != operation as u64 {
        log::warn!("_fpieee_flt: unsupported hardware or foreign exception {code:#x}");
        return SEARCH;
    }
    if inaccessible(operation, 2, false).is_some() || inaccessible(ctx, size_of::<Context>(), false).is_some() {
        return SEARCH;
    }
    let context = (ctx as *const Context).read_unaligned();
    let destination = ctx + std::mem::offset_of!(Context, flt_save) + 0xa0; // XMM0
    if context.context_flags & CONTEXT_FLOATING_POINT != CONTEXT_FLOATING_POINT
        || inaccessible(destination, 8, true).is_some()
    {
        return SEARCH;
    }
    let op = u32::from((operation as *const u16).read_unaligned());
    let mxcsr = context.mx_csr;
    let mut ieee = IeeeRecord {
        control: (op & !31) | (1 << 2) | ((mxcsr >> 13) & 3), // _FpPrecision53
        cause,
        enable: !status_from_mxcsr(mxcsr >> 7) & 31,
        status: status_from_mxcsr(mxcsr) & 31,
        operand1: IeeeValue::double(context.xmm(2)),
        operand2: IeeeValue::default(),
        result: IeeeValue::double(context.xmm(0)),
    };
    let action = crate::call_guest8(handler, &raw mut ieee as u64, 0, 0, 0, 0, 0, 0, 0) as i32;
    if action == CONTINUE {
        // The callback can change unrelated registers and memory protections.
        // Recheck and touch just the low double of the destination register.
        if inaccessible(destination, 8, true).is_some() {
            return SEARCH;
        }
        std::ptr::copy_nonoverlapping(ieee.result.bits.as_ptr(), destination as *mut u8, 8);
    }
    action
}

// Mixed float/integer signatures. On aarch64 the interpreter's host bridge
// passes Win64 argument slot k in x(k-1) and xmm0..3 in v0..v3, ignoring the
// callee's types (`aw2_game::emu::call_host_with_xmm`). AAPCS64 numbers integer
// and float parameters separately, so `f(x: f64, e: i32)` would read `e` from
// x0 = rcx (an unused slot-1 register) instead of x1 = rdx. The aarch64 exports
// therefore declare slot 1 as a dummy integer before the real integer argument;
// `x` is still the first float, v0 = xmm0.
// Nonfinite frexp inputs leave the exponent untouched. See Wine 12.0-rc2
// libs/musl/src/math/frexp{,f}.c and nextafter{,f}.c for these edge cases
// (musl, Copyright 2005-2020 Rich Felker et al., MIT, libs/musl/COPYRIGHT).
unsafe fn frexp_impl(x: f64, e: *mut i32) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let mut slot = 0;
    let result = m::frexp(x, &mut slot);
    if !e.is_null() {
        e.write_unaligned(slot);
    }
    result
}
#[cfg(not(target_arch = "aarch64"))]
pub unsafe extern "win64" fn frexp(x: f64, e: *mut i32) -> f64 {
    frexp_impl(x, e)
}
#[cfg(target_arch = "aarch64")]
pub unsafe extern "win64" fn frexp(_rcx: u64, e: *mut i32, x: f64) -> f64 {
    frexp_impl(x, e)
}
unsafe fn frexpf_impl(x: f32, e: *mut i32) -> f32 {
    if !x.is_finite() {
        return x;
    }
    let mut slot = 0;
    let result = m::frexpf(x, &mut slot);
    if !e.is_null() {
        e.write_unaligned(slot);
    }
    result
}
#[cfg(not(target_arch = "aarch64"))]
pub unsafe extern "win64" fn frexpf(x: f32, e: *mut i32) -> f32 {
    frexpf_impl(x, e)
}
#[cfg(target_arch = "aarch64")]
pub unsafe extern "win64" fn frexpf(_rcx: u64, e: *mut i32, x: f32) -> f32 {
    frexpf_impl(x, e)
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
// A host call runs with the embedding thread's FPCR. Round directly from
// guest MXCSR instead, preserving signed zero and existing sticky flags.
// Like x86 ROUNDSD/ROUNDSS with RC from MXCSR, quiet signaling NaNs and
// suppress the precision flag only for nearbyint. F and E are the numbers
// of explicit fraction and exponent bits in the source format.
fn integral_bits<const F: u32, const E: u32>(bits: u64, inexact: bool) -> u64 {
    use super::runtime::{guest_mxcsr, set_guest_mxcsr};
    let sign = bits & (1 << (F + E));
    let magnitude = bits ^ sign;
    let exponent = (magnitude >> F) as u32;
    let max_exponent = (1 << E) - 1;
    let bias = max_exponent >> 1;
    if exponent == max_exponent {
        let quiet = 1 << (F - 1);
        if magnitude & quiet == 0 && magnitude & (quiet - 1) != 0 {
            set_guest_mxcsr(guest_mxcsr() | 1); // invalid
            return bits | quiet;
        }
        return bits;
    }
    if magnitude == 0 || exponent >= bias + F {
        return bits;
    }
    let mxcsr = guest_mxcsr();
    if exponent == 0 && mxcsr & 0x40 != 0 {
        return sign; // denormals are zero
    }
    let (truncated, step, nearest_up) = if exponent < bias {
        let half = u64::from(bias - 1) << F;
        (0, u64::from(bias) << F, magnitude > half)
    } else {
        let step = 1 << (bias + F - exponent);
        let tail = magnitude & (step - 1);
        if tail == 0 {
            return bits;
        }
        let odd = exponent == bias || magnitude & step != 0;
        (magnitude - tail, step, tail > step / 2 || (tail == step / 2 && odd))
    };
    let increase_magnitude = match (mxcsr >> 13) & 3 {
        0 => nearest_up,
        1 => sign != 0, // downward
        2 => sign == 0, // upward
        _ => false,     // truncate
    };
    if inexact {
        set_guest_mxcsr(mxcsr | 0x20);
    }
    sign | (truncated + if increase_magnitude { step } else { 0 })
}

pub extern "win64" fn nearbyint(x: f64) -> f64 {
    f64::from_bits(integral_bits::<52, 11>(x.to_bits(), false))
}
pub extern "win64" fn nearbyintf(x: f32) -> f32 {
    f32::from_bits(integral_bits::<23, 8>(x.to_bits().into(), false) as u32)
}
pub extern "win64" fn rint(x: f64) -> f64 {
    f64::from_bits(integral_bits::<52, 11>(x.to_bits(), true))
}
pub extern "win64" fn rintf(x: f32) -> f32 {
    f32::from_bits(integral_bits::<23, 8>(x.to_bits().into(), true) as u32)
}

// Both signed lower bounds and their negations are exactly representable.
// An inclusive upper comparison against i64::MAX as f64 would admit 2^63.
fn rounded_integer(value: f64, minimum: f64) -> Option<i64> {
    if value >= minimum && value < -minimum {
        Some(value as i64)
    } else {
        errno::set(EDOM);
        None
    }
}

fn checked_rint(value: f64, minimum: f64) -> i64 {
    use super::runtime::{guest_mxcsr, set_guest_mxcsr};
    rounded_integer(value, minimum).unwrap_or_else(|| {
        set_guest_mxcsr(guest_mxcsr() | 1);
        0
    })
}

/// `long lrint(double)` — Windows `long` is 32 bit.
pub extern "win64" fn lrint(x: f64) -> i32 {
    checked_rint(rint(x), i32::MIN as f64) as i32
}
pub extern "win64" fn lrintf(x: f32) -> i32 {
    checked_rint(rintf(x).into(), i32::MIN as f64) as i32
}
pub extern "win64" fn llrint(x: f64) -> i64 {
    checked_rint(rint(x), i64::MIN as f64)
}
pub extern "win64" fn llrintf(x: f32) -> i64 {
    checked_rint(rintf(x).into(), i64::MIN as f64)
}
// Wine msvcrt/math.c returns zero and sets EDOM for unrepresentable
// results. Rust float-to-integer casts on their own would saturate.
pub extern "win64" fn lround(x: f64) -> i32 {
    rounded_integer(x.round(), i32::MIN as f64).unwrap_or(0) as i32
}
pub extern "win64" fn lroundf(x: f32) -> i32 {
    rounded_integer(x.round().into(), i32::MIN as f64).unwrap_or(0) as i32
}
pub extern "win64" fn llround(x: f64) -> i64 {
    rounded_integer(x.round(), i64::MIN as f64).unwrap_or(0)
}
pub extern "win64" fn llroundf(x: f32) -> i64 {
    rounded_integer(x.round().into(), i64::MIN as f64).unwrap_or(0)
}

// MSVC math.h defines FP_ILOGBNAN as INT_MAX, Darwin uses INT_MIN.
// Decode the bits so signaling NaNs and subnormals never pass through a
// host floating-point conversion or inherit its denormal mode.
fn integer_exponent(bits: u64, fraction_bits: u32, exponent_mask: u64) -> i32 {
    let exponent = (bits >> fraction_bits) & exponent_mask;
    let bias = (exponent_mask >> 1) as i32;
    if exponent == exponent_mask {
        return i32::MAX;
    }
    if exponent != 0 {
        return exponent as i32 - bias;
    }
    let fraction = bits & ((1 << fraction_bits) - 1);
    if fraction == 0 {
        return i32::MIN;
    }
    1 - bias - fraction_bits as i32 + fraction.ilog2() as i32
}
pub extern "win64" fn ilogb(x: f64) -> i32 {
    integer_exponent(x.to_bits(), 52, 0x7ff)
}
pub extern "win64" fn ilogbf(x: f32) -> i32 {
    integer_exponent(x.to_bits().into(), 23, 0xff)
}
pub extern "win64" fn logb(x: f64) -> f64 {
    if x == 0.0 { errno::set(ERANGE); }
    unsafe { m::logb(x) }
}
pub extern "win64" fn remainder(x: f64, y: f64) -> f64 {
    if y.to_bits() << 1 == 0 || x.is_infinite() { errno::set(EDOM); }
    unsafe { m::remainder(x, y) }
}
pub extern "win64" fn remainderf(x: f32, y: f32) -> f32 {
    if y.to_bits() << 1 == 0 || x.is_infinite() { errno::set(EDOM); }
    unsafe { m::remainderf(x, y) }
}
#[inline(never)]
pub extern "win64" fn nextafter(x: f64, y: f64) -> f64 {
    // An exact bit match at zero or in the subnormal range reports
    // ERANGE. Opposite signed zeroes compare equal but return y cleanly.
    if x.to_bits() == y.to_bits() && (x == 0.0 || x.is_subnormal()) {
        errno::set(ERANGE);
        return y;
    }
    let result = unsafe { m::nextafter(x, y) };
    if x != y && (result.is_infinite() || result.is_subnormal() || result == 0.0) {
        errno::set(ERANGE);
    }
    result
}
#[inline(never)]
pub extern "win64" fn nextafterf(x: f32, y: f32) -> f32 {
    if x.to_bits() == y.to_bits() && (x == 0.0 || x.is_subnormal()) {
        errno::set(ERANGE);
        return y;
    }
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

// These CRT primitives are stubs in Wine 12.0-rc2 dlls/ucrtbase/ucrtbase.spec.
// Contracts, including short results, long exponents and coefficient order:
// https://learn.microsoft.com/en-us/cpp/c-runtime-library/reference/floating-point-primitives
// `long double` has the same representation as `double` on MSVC x64.

fn invalid_primitive_argument() -> i16 {
    errno::set(errno::EINVAL);
    FP_NAN
}

// Discard bits whose weight is less than 2^exp. Work on the encoding so
// neither an extreme cutoff nor an intermediate rescaling loses the sign
// of a zero or rounds a subnormal input.
fn truncate_below(x: f64, exp: i16) -> f64 {
    let bits = x.to_bits();
    let top = ((bits >> 52) & 0x7ff).max(1) as i32 - 1023;
    let shift = i32::from(exp) - top + 52;
    if shift > 52 {
        0.0_f64.copysign(x)
    } else {
        f64::from_bits(bits & (u64::MAX << shift.max(0)))
    }
}

pub unsafe extern "win64" fn _d_int(px: *mut f64, exp: i16) -> i16 {
    if px.is_null() {
        return invalid_primitive_argument();
    }
    let x = px.read_unaligned();
    if !x.is_finite() {
        crate::report_boundary_nan("_d_int", px as usize, size_of::<f64>(), "nonfinite input");
        return class64(x);
    }
    let result = truncate_below(x, exp);
    px.write_unaligned(result);
    class64(result)
}

pub unsafe extern "win64" fn _fd_int(px: *mut f32, exp: i16) -> i16 {
    if px.is_null() {
        return invalid_primitive_argument();
    }
    let x = px.read_unaligned();
    if !x.is_finite() {
        crate::report_boundary_nan("_fd_int", px as usize, size_of::<f32>(), "nonfinite input");
        return class32(x);
    }
    // Every finite float, including the result after clearing low bits, is
    // exactly representable in binary64.
    let result = truncate_below(f64::from(x), exp) as f32;
    px.write_unaligned(result);
    class32(result)
}

// Within 1/8 radian, the first omitted terms of the Taylor series below
// are smaller than 3e-22. Outside this interval delegate argument reduction
// to libm. Only the explicit multiply-adds are governed by the CRT switch.
fn quadrant_sine(x: f64, quadrant: u32) -> f64 {
    let cosine = quadrant & 1 != 0;
    let result = if x.abs() < 1.0 / 134217728.0 {
        // Preserve signed zero and avoid squaring very small inputs.
        if cosine { 1.0 } else { x }
    } else if x.abs() <= 0.125 {
        let fused = _get_FMA3_enable() != 0;
        let madd = |a: f64, b: f64, c: f64| if fused { a.mul_add(b, c) } else { a * b + c };
        let z = x * x;
        if cosine {
            let p = madd(z, 1.0 / 479001600.0, -1.0 / 3628800.0);
            let p = madd(z, p, 1.0 / 40320.0);
            let p = madd(z, p, -1.0 / 720.0);
            let p = madd(z, p, 1.0 / 24.0);
            madd(z, madd(z, p, -0.5), 1.0)
        } else {
            let p = madd(z, -1.0 / 39916800.0, 1.0 / 362880.0);
            let p = madd(z, p, -1.0 / 5040.0);
            let p = madd(z, p, 1.0 / 120.0);
            madd(x * z, madd(z, p, -1.0 / 6.0), x)
        }
    } else if cosine {
        x.cos()
    } else {
        x.sin()
    };
    if quadrant & 2 != 0 { -result } else { result }
}

// @exports _dscale _dunscale _dexp _dpoly _dlog _dsin _fdscale _fdunscale _fdexp _fdpoly _fdlog _fdsin
macro_rules! float_primitives {
    ($ty:ty, $class:ident, $ldexp:ident, $frexp:ident,
     $scale:ident, $unscale:ident, $construct:ident, $poly:ident, $log:ident, $sin:ident) => {
        pub unsafe extern "win64" fn $scale(px: *mut $ty, exp: i32) -> i16 {
            if px.is_null() {
                return invalid_primitive_argument();
            }
            let x = px.read_unaligned();
            if !x.is_finite() {
                crate::report_boundary_nan(stringify!($scale), px as usize, size_of::<$ty>(), "nonfinite input");
                return $class(x);
            }
            let result = m::$ldexp(x, exp);
            px.write_unaligned(result);
            $class(result)
        }

        pub unsafe extern "win64" fn $unscale(pexp: *mut i16, px: *mut $ty) -> i16 {
            if px.is_null() || pexp.is_null() {
                return invalid_primitive_argument();
            }
            let x = px.read_unaligned();
            let mut exp = 0;
            let mantissa = if x.is_finite() {
                m::$frexp(x, &mut exp)
            } else {
                crate::report_boundary_nan(stringify!($unscale), px as usize, size_of::<$ty>(), "nonfinite input");
                x // preserve a signaling NaN's bits
            };
            px.write_unaligned(mantissa);
            pexp.write_unaligned(exp as i16);
            $class(mantissa)
        }

        // UCRT _dexp constructs y * 2^exp, per Microsoft Learn. The MSVCP
        // _Exp entry point has a different contract and a short exponent.
        // Win64 passes px in RCX, y in XMM1 and the 32-bit long in R8D.
        pub unsafe extern "win64" fn $construct(
            px: *mut $ty,
            #[cfg(target_arch = "aarch64")] _rdx: u64,
            #[cfg(target_arch = "aarch64")] _xmm0: $ty,
            y: $ty, exp: i32,
        ) -> i16 {
            if px.is_null() {
                return invalid_primitive_argument();
            }
            let value = if y.is_finite() {
                m::$ldexp(y, exp)
            } else {
                crate::report_boundary_nan(stringify!($construct), 0, 0, "nonfinite input");
                y
            };
            px.write_unaligned(value);
            $class(value)
        }

        // The dummy RCX accounts for the Win64 XMM0 argument so the table
        // and order arrive in RDX/R8, in AAPCS64 registers x1/x2.
        pub unsafe extern "win64" fn $poly(
            #[cfg(target_arch = "aarch64")] _rcx: u64,
            x: $ty, table: *const $ty, n: i32,
        ) -> $ty {
            // The largest i32 order plus one, in bytes, fits in a Win64
            // usize. The guest range check also rejects a wrapped address.
            if n < 0 || table.is_null() || crate::kernel32::memory::inaccessible(
                table as usize, (n as usize + 1) * size_of::<$ty>(), false,
            ).is_some() {
                errno::set(errno::EINVAL);
                return <$ty>::NAN;
            }
            if !x.is_finite() {
                crate::report_boundary_nan(stringify!($poly), 0, 0, "nonfinite input");
            }
            let fused = _get_FMA3_enable() != 0;
            let mut value = table.add(n as usize).read_unaligned();
            for i in (0..n as usize).rev() {
                let coefficient = table.add(i).read_unaligned();
                value = if fused { value.mul_add(x, coefficient) } else { value * x + coefficient };
            }
            value
        }

        pub extern "win64" fn $log(
            #[cfg(target_arch = "aarch64")] _rcx: u64,
            x: $ty, base: i32,
        ) -> $ty {
            if !x.is_finite() {
                crate::report_boundary_nan(stringify!($log), 0, 0, "nonfinite input");
            }
            if x < 0.0 {
                errno::set(EDOM);
            } else if x == 0.0 {
                errno::set(ERANGE);
            }
            if base == 0 { x.ln() } else { x.log10() }
        }

        pub extern "win64" fn $sin(
            #[cfg(target_arch = "aarch64")] _rcx: u64,
            x: $ty, quadrant: u32,
        ) -> $ty {
            if !x.is_finite() {
                crate::report_boundary_nan(stringify!($sin), 0, 0, "nonfinite input");
                if x.is_infinite() {
                    errno::set(EDOM);
                }
            }
            quadrant_sine(x as f64, quadrant) as $ty
        }
    };
}

float_primitives!(f64, class64, ldexp, frexp, _dscale, _dunscale, _dexp, _dpoly, _dlog, _dsin);
float_primitives!(f32, class32, ldexpf, frexpf, _fdscale, _fdunscale, _fdexp, _fdpoly, _fdlog, _fdsin);

// @exports _ld_int _ldscale _ldunscale _ldexp _ldpoly _ldlog _ldsin
pub use self::{
    _d_int as _ld_int, _dexp as _ldexp, _dlog as _ldlog, _dpoly as _ldpoly, _dscale as _ldscale,
    _dsin as _ldsin, _dunscale as _ldunscale,
};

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

#[derive(Clone, Copy)]
pub(crate) enum Bessel {
    J0,
    J1,
    Jn(i32),
    Y0,
    Y1,
    Yn(i32),
}

// Microsoft CRT Bessel-function contracts, including _SING for zero and
// HUGE_VAL for a negative Y argument. These differ from the special cases
// in Wine 12.0-rc2 libs/musl/src/math/j{0,1,n}.c. Normal input stays with
// libm. Callback-capable functions must take the full Win64 call bridge.
/// # Safety
/// The handler must meet the same requirements as [`math_error`].
pub(crate) unsafe fn bessel(handler: usize, function: Bessel, x: f64) -> f64 {
    use super::runtime::{guest_mxcsr, set_guest_mxcsr};
    use Bessel::*;
    let (name, order, second_kind) = match function {
        J0 => (b"_j0\0", None, false),
        J1 => (b"_j1\0", None, false),
        Jn(n) => (b"_jn\0", Some(n), false),
        Y0 => (b"_y0\0", None, true),
        Y1 => (b"_y1\0", None, true),
        Yn(n) => (b"_yn\0", Some(n), true),
    };
    let (kind, status, proposed) = if x.is_nan() {
        (DOMAIN, 1, f64::from_bits(x.to_bits() | (1 << 51)))
    } else if second_kind && x < 0.0 {
        (DOMAIN, 1, f64::INFINITY)
    } else if second_kind && x == 0.0 {
        // Y(-n, x) = (-1)^n Y(n, x).
        let flip = order.is_some_and(|n| n < 0 && n & 1 != 0);
        (SING, 4, if flip { f64::INFINITY } else { f64::NEG_INFINITY })
    } else {
        return match function {
            J0 => m::j0(x),
            J1 => m::j1(x),
            Jn(n) => m::jn(n, x),
            Y0 => m::y0(x),
            Y1 => m::y1(x),
            Yn(n) => m::yn(n, x),
        };
    };
    set_guest_mxcsr(guest_mxcsr() | status);
    let (first, second) = order.map_or((x, 0.0), |n| (f64::from(n), x));
    math_error(handler, kind, name, first, second, proposed)
}

fn ucrt_bessel(function: Bessel, x: f64) -> f64 {
    unsafe { bessel(USER_MATHERR.load(Ordering::Acquire), function, x) }
}

pub extern "win64" fn _j0(x: f64) -> f64 {
    ucrt_bessel(Bessel::J0, x)
}
pub extern "win64" fn _j1(x: f64) -> f64 {
    ucrt_bessel(Bessel::J1, x)
}
pub extern "win64" fn _y0(x: f64) -> f64 {
    ucrt_bessel(Bessel::Y0, x)
}
pub extern "win64" fn _y1(x: f64) -> f64 {
    ucrt_bessel(Bessel::Y1, x)
}

// n occupies RCX and the second argument is XMM1 on Win64.
#[cfg(not(target_arch = "aarch64"))]
pub extern "win64" fn _jn(n: i32, x: f64) -> f64 {
    ucrt_bessel(Bessel::Jn(n), x)
}
#[cfg(target_arch = "aarch64")]
pub extern "win64" fn _jn(n: i32, _xmm0: f64, x: f64) -> f64 {
    ucrt_bessel(Bessel::Jn(n), x)
}
#[cfg(not(target_arch = "aarch64"))]
pub extern "win64" fn _yn(n: i32, x: f64) -> f64 {
    ucrt_bessel(Bessel::Yn(n), x)
}
#[cfg(target_arch = "aarch64")]
pub extern "win64" fn _yn(n: i32, _xmm0: f64, x: f64) -> f64 {
    ucrt_bessel(Bessel::Yn(n), x)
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
    let r = remainder(x, y);
    if !out.is_null() {
        out.write_unaligned(quotient_bits(x, y, r));
    }
    r
}

pub(crate) unsafe fn remquof_impl(x: f32, y: f32, out: *mut i32) -> f32 {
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
    #[test]
    fn normalize_subnormal_word_arrays_and_keep_the_sign() {
        unsafe {
            let mut raw = [0xa5u8; 10];
            let p = raw.as_mut_ptr().add(1);
            p.cast::<u64>().write_unaligned((1u64 << 63) | 3);
            assert_eq!(super::_dnorm(p.cast()), -50);
            assert_eq!(p.cast::<u64>().read_unaligned(), (1u64 << 63) | (1 << 51));
            assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));
            raw.fill(0xa5);
            p.cast::<u32>().write_unaligned(1);
            assert_eq!(super::_fdnorm(p.cast()), -22);
            assert_eq!(p.cast::<u32>().read_unaligned(), 0);
            assert_eq!((raw[0], &raw[5..]), (0xa5, &[0xa5; 5][..]));
            assert_eq!(crate::lookup("ucrtbase.dll", "_o__dnorm"), Some(super::_dnorm as *const ()));
            assert!(crate::lookup("ucrtbase.dll", "_o__fdnorm").is_none());
        }
    }

    use super::*;
    use crate::ucrt::runtime as rt;

    struct SavedMathState {
        mxcsr: u32,
        errno: i32,
    }

    fn reset_math_state() -> SavedMathState {
        let saved = SavedMathState { mxcsr: rt::guest_mxcsr(), errno: errno::get() };
        rt::set_guest_mxcsr(0x1f80);
        errno::set(0);
        saved
    }

    impl Drop for SavedMathState {
        fn drop(&mut self) {
            errno::set(self.errno);
            rt::set_guest_mxcsr(self.mxcsr);
        }
    }

    #[test]
    fn matherr_isolates_callback_xmm0_and_uses_low_eax() {
        unsafe extern "win64" fn fallback(
            _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            1
        }
        unsafe fn dispatch(
            target: u64, p: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
            xmm: [u128; 4],
        ) -> (u64, u128) {
            assert_eq!(target, fallback as *const () as u64);
            assert_eq!(xmm, [0; 4]);
            (p as *mut u8).add(32).cast::<f64>().write_unaligned(19.125);
            // Decline via EAX despite a nonzero upper half. XMM0 is volatile.
            (0xaaaa_bbbb_0000_0000, (-777.875f64).to_bits().into())
        }
        let _state = reset_math_state();
        let _xmm = crate::tests::install_test_guest_xmm_dispatcher(Some(dispatch));
        errno::set(72);
        let result = unsafe { bessel(fallback as *const () as usize, Bessel::Yn(7), -3.25) };
        let after = errno::get();
        assert_eq!((result, after), (19.125, EDOM));
    }

    #[test]
    fn bessel_matherr_callback_can_override_decline_and_replace_itself() {
        struct Save(usize);
        impl Drop for Save {
            fn drop(&mut self) {
                set_user_matherr(self.0);
            }
        }
        unsafe extern "win64" fn decline(
            p: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            let bytes = p as *mut u8;
            let name = bytes.add(8).cast::<*const u8>().read_unaligned();
            if bytes.cast::<i32>().read_unaligned() == SING
                && name.cast::<[u8; 4]>().read_unaligned() == *b"_y1\0"
                && bytes.add(16).cast::<u64>().read_unaligned() == (-0.0f64).to_bits()
                && bytes.add(32).cast::<f64>().read_unaligned() == f64::NEG_INFINITY
            {
                bytes.add(32).cast::<f64>().write_unaligned(-13.5);
            }
            rt::__setusermatherr(std::ptr::null());
            0
        }
        unsafe extern "win64" fn replace(
            p: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            let bytes = p as *mut u8;
            let name = bytes.add(8).cast::<*const u8>().read_unaligned();
            if bytes.cast::<i32>().read_unaligned() == DOMAIN
                && name.cast::<[u8; 4]>().read_unaligned() == *b"_yn\0"
                && bytes.add(16).cast::<f64>().read_unaligned() == 7.0
                && bytes.add(24).cast::<f64>().read_unaligned() == -3.25
                && bytes.add(32).cast::<f64>().read_unaligned() == f64::INFINITY
            {
                bytes.add(32).cast::<f64>().write_unaligned(19.125);
            }
            rt::__setusermatherr(decline as *const std::ffi::c_void);
            1
        }
        let _state = reset_math_state();
        let _registration = Save(USER_MATHERR.load(Ordering::Acquire));
        unsafe {
            let register: unsafe extern "win64" fn(*const std::ffi::c_void) =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "__setusermatherr").unwrap());
            let yn: extern "win64" fn(i32, #[cfg(target_arch = "aarch64")] f64, f64) -> f64 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_yn").unwrap());
            rt::_fpreset();
            errno::set(72);
            register(replace as *const std::ffi::c_void);
            assert_eq!(_j0(0.0), 1.0);
            assert_eq!(yn(7, #[cfg(target_arch = "aarch64")] 100.0, -3.25), 19.125);
            assert_eq!((errno::get(), rt::fetestexcept(16)), (72, 16));
            assert_eq!(_y1(-0.0), -13.5);
            assert_eq!((errno::get(), rt::fetestexcept(8)), (ERANGE, 8));
            assert_eq!(USER_MATHERR.load(Ordering::Acquire), 0);
            assert_eq!(_y0(-1.0), f64::INFINITY);
            assert_eq!(errno::get(), EDOM);
            assert_eq!(yn(-3, #[cfg(target_arch = "aarch64")] 100.0, 0.0), f64::INFINITY);
            assert_eq!(errno::get(), ERANGE);
            let payload = f64::from_bits(0xfff8_0000_0000_0012);
            assert_eq!(_j1(payload).to_bits(), payload.to_bits());
            assert_eq!(errno::get(), EDOM);
            errno::set(72);
            assert_eq!(math_error(0, UNDERFLOW, b"exp\0", -1e100, 0.0, 0.0), 0.0);
            assert_eq!(errno::get(), 72);
            assert_eq!(math_error(0, OVERFLOW, b"exp\0", 1e100, 0.0, f64::INFINITY), f64::INFINITY);
            assert_eq!(errno::get(), ERANGE);
        }
    }

    #[test]
    fn except1_masks_return_signed_results_and_merge_sticky_flags() {
        let _state = reset_math_state();
        unsafe {
            let address = crate::lookup("ucrtbase.dll", "_except1").unwrap();
            #[cfg(target_arch = "aarch64")]
            let call = {
                let f: unsafe extern "win64" fn(
                    u32, u32, u64, u64, f64, f64, f64, f64, u32, *mut std::ffi::c_void,
                ) -> f64 = std::mem::transmute(address);
                move |reason, value, cw| {
                    f(reason, 5, 99, 98, 1.25, 1.5, 37.75, value, cw, std::ptr::null_mut())
                }
            };
            #[cfg(not(target_arch = "aarch64"))]
            let call = {
                let f: unsafe extern "win64" fn(u32, u32, f64, f64, u32, *mut std::ffi::c_void) -> f64 =
                    std::mem::transmute(address);
                move |reason, value, cw| f(reason, 5, 37.75, value, cw, std::ptr::null_mut())
            };
            rt::_fpreset();
            assert_eq!(call(1, -0.125, 0x1f80), f64::NEG_INFINITY);
            assert_eq!(rt::_statusfp(), 4);
            assert_eq!(call(0x12, -123.0, 0x1f80).to_bits(), (-0.0f64).to_bits());
            assert_eq!(rt::_statusfp(), 7);
            assert_eq!(call(4, -6.125, 0x1f80), -6.125);
            assert_eq!(rt::_statusfp(), 15);
            assert_eq!(call(8, 2.75, 0x1f80), 2.75);
            assert_eq!(rt::_statusfp(), 31);
            assert_eq!(call(0, 3.125, 0x5fc0), 3.125);
            assert_eq!(rt::guest_mxcsr(), 0x5f80);
            assert_eq!(call(16, -2.5, 0x5f80), -2.5);
            assert_eq!(rt::_statusfp(), 1);
        }
    }

    #[test]
    fn except1_maps_unmasked_and_combined_reasons_in_priority_order() {
        for (reason, mxcsr_bit, code) in [
            (1, 8, FLT_OVERFLOW),
            (2, 16, FLT_UNDERFLOW),
            (4, 4, FLT_DIVIDE_BY_ZERO),
            (8, 1, FLT_INVALID_OPERATION),
            (16, 32, FLT_INEXACT_RESULT),
        ] {
            assert_eq!(math_exception(reason, 0x1f80 & !(mxcsr_bit << 7), 2.5), Err(code));
            if reason <= 4 {
                assert_eq!(math_exception(reason | 16, 0, 2.5), Err(code));
                for mask in [mxcsr_bit, 32, mxcsr_bit | 32] {
                    assert_eq!(math_exception(reason | 16, mask << 7, 2.5).unwrap().1, mxcsr_bit | 32);
                }
            }
        }
        assert_eq!(math_exception(3, 0x1f80, 2.5), Err(FLT_OVERFLOW));
        assert_eq!(math_exception(0x18, 0x1f80, 2.5), Err(FLT_INVALID_OPERATION));
        assert_eq!(exception_mxcsr(0x9fe1, 0x1f80, 4), 0x9fe5);
        assert_eq!(exception_mxcsr(0x9fe1, 0x5f80, 4), 0xdfc0);
    }

    #[test]
    fn ieee_software_filter_uses_msvc_layout_and_replaces_only_the_low_result() {
        use crate::unwind::{guest_exception_record, Context, ExceptionRecord, CONTEXT_FULL};
        unsafe extern "win64" fn handler(
            record: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            let p = record as *mut u8;
            let word = |offset| p.add(offset).cast::<u32>().read_unaligned();
            if record & 15 != 0
                || word(0) != ((5 << 5) | (1 << 2) | 2)
                || (word(4), word(8), word(12)) != (16, 16, 4)
                || (word(32), word(64), word(96)) != (3, 0, 3)
                || p.add(16).cast::<f64>().read_unaligned() != 37.75
                || p.add(80).cast::<f64>().read_unaligned() != -6.125
            {
                return 42;
            }
            p.add(80).cast::<f64>().write_unaligned(9.25);
            u32::MAX as u64 // EXCEPTION_CONTINUE_EXECUTION
        }
        unsafe extern "win64" fn decline(
            record: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            (record as *mut u8).add(80).cast::<f64>().write_unaligned(99.0);
            0
        }
        unsafe extern "win64" fn execute_handler(
            record: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            (record as *mut u8).add(80).cast::<f64>().write_unaligned(12.0);
            1
        }
        unsafe {
            let filter: unsafe extern "win64" fn(u32, *const [usize; 2], usize) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_fpieee_flt").unwrap());
            let mut ex_bytes = [0xabu8; size_of::<SoftwareMathException>() + 2];
            let mut ctx_bytes = [0xcdu8; size_of::<Context>() + 2];
            let mut ptr_bytes = [0xefu8; 18];
            let exc = ex_bytes.as_mut_ptr().add(1).cast::<ExceptionRecord>();
            let ctx = ctx_bytes.as_mut_ptr().add(1).cast::<Context>();
            let ptrs = ptr_bytes.as_mut_ptr().add(1).cast::<[usize; 2]>();
            let op = exc.add(1).cast::<u16>();
            ptrs.write_unaligned([exc as usize, ctx as usize]);
            let ok = handler as *const () as usize;
            let code = FLT_INVALID_OPERATION;
            let mut context = Context::zeroed();
            context.context_flags = CONTEXT_FULL;
            context.mx_csr = 0x5f08; // upward, invalid unmasked, overflow pending
            *context.xmm_mut(0) = [0xaa; 16];
            context.xmm_mut(0)[..8].copy_from_slice(&(-6.125f64).to_le_bytes());
            context.xmm_mut(2)[..8].copy_from_slice(&37.75f64.to_le_bytes());
            ctx.write_unaligned(context);
            assert_eq!(filter(code, std::ptr::null(), ok), 0);
            assert_eq!(filter(0xc000_0005, ptrs, ok), 0);
            exc.write_unaligned(guest_exception_record(code, 0, &[])); // hardware trap
            assert_eq!(filter(code, ptrs, ok), 0);
            exc.write_unaligned(guest_exception_record(code, 0, &[u64::MAX]));
            assert_eq!(filter(code, ptrs, ok), 0);
            exc.write_unaligned(guest_exception_record(code, 0, &[op as u64]));
            op.write_unaligned(5 << 5);
            assert_eq!(filter(code, ptrs, 0), 0);
            assert_eq!(filter(code, ptrs, usize::MAX), 0);
            assert_eq!(filter(code, &[usize::MAX, ctx as usize], ok), 0);
            assert_eq!(filter(code, &[exc as usize, usize::MAX], ok), 0);
            ctx.write_unaligned(Context::zeroed()); // no floating-point context
            assert_eq!(filter(code, ptrs, ok), 0);
            ctx.write_unaligned(context);
            assert_eq!(filter(code, ptrs, decline as *const () as usize), 0);
            assert_eq!(ctx.read_unaligned().xmm(0), context.xmm(0));
            assert_eq!(filter(code, ptrs, execute_handler as *const () as usize), 1);
            assert_eq!(ctx.read_unaligned().xmm(0), context.xmm(0));
            assert_eq!(filter(code, ptrs, ok), -1);
            context.xmm_mut(0)[..8].copy_from_slice(&9.25f64.to_le_bytes());
            assert_eq!(ctx.read_unaligned().flt_save, context.flt_save);
            assert_eq!((ctx_bytes[0], ctx_bytes[ctx_bytes.len() - 1]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn integral_rounding_uses_guest_direction_and_preserves_prior_status() {
        let _state = reset_math_state();
        unsafe {
            let nearby: extern "win64" fn(f64) -> f64 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "nearbyintl").unwrap());
            let round: extern "win64" fn(f32) -> f32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "rintf").unwrap());
            for (mode, positive, negative) in [
                (0, 3.0, -3.0),
                (0x100, 3.0, -4.0),
                (0x200, 4.0, -3.0),
                (0x300, 3.0, -3.0),
            ] {
                rt::_fpreset();
                assert_eq!(rt::fesetround(mode), 0);
                assert_eq!(rt::fesetexceptflag(&0x0200_0002, 2), 0);
                assert_eq!(nearby(3.25), positive);
                assert_eq!(nearbyintf(-3.25), negative as f32);
                assert_eq!(rt::_statusfp(), 2);
                assert_eq!(rint(-3.25), negative);
                assert_eq!(round(3.25), positive as f32);
                assert_eq!(rt::_statusfp(), 3);
                assert_eq!(nearby(0.125), if mode == 0x200 { 1.0 } else { 0.0 });
                assert_eq!(rt::_statusfp(), 3);
                assert_eq!(lrint(3.25), positive as i32);
                assert_eq!(lrintf(-3.25), negative as i32);
                assert_eq!(llrint(3.25), positive as i64);
                assert_eq!(llrintf(-3.25), negative as i64);
                assert_eq!(rt::fegetround(), mode);
            }
            rt::_fpreset();
            assert_eq!(nearby(-0.5).to_bits(), (-0.0f64).to_bits());
            assert_eq!(nearbyintf(-0.0).to_bits(), (-0.0f32).to_bits());
            assert_eq!(nearby(1.5), 2.0);
            assert_eq!(nearby(2.5), 2.0);
            assert_eq!(nearby(-3.5), -4.0);
            assert_eq!(nearbyintf(8_388_607.5), 8_388_608.0);
            assert_eq!(nearby(4_503_599_627_370_495.5), 4_503_599_627_370_496.0);
            assert_eq!(rint(f64::INFINITY), f64::INFINITY);
            assert_eq!(rt::_statusfp(), 0);
            let snan = f32::from_bits(0xff80_0042);
            assert_eq!(nearbyintf(snan).to_bits(), 0xffc0_0042);
            assert_eq!(rt::_clearfp(), 0x10);
            rt::set_guest_mxcsr(0x5f80); // up
            assert_eq!(rint(f64::from_bits(1)), 1.0);
            assert_eq!(rt::_clearfp(), 1);
            rt::set_guest_mxcsr(0x5fc0); // up with DAZ
            assert_eq!(rintf(f32::from_bits(1)), 0.0);
            assert_eq!(rt::_statusfp(), 0);
        }
    }

    #[test]
    fn lrint_checks_windows_integer_widths_before_converting() {
        let _state = reset_math_state();
        unsafe {
            errno::set(0);
            rt::_fpreset();
            assert_eq!(lrint(i32::MIN as f64), i32::MIN);
            assert_eq!(lrint(i32::MAX as f64), i32::MAX);
            assert_eq!(llrint(i64::MIN as f64), i64::MIN);
            assert_eq!(llrint(9_223_372_036_854_774_784.0), i64::MAX - 1023);
            assert_eq!((rt::_statusfp(), errno::get()), (0, 0));
            for x in [-(i32::MIN as f64), -2_147_483_649.0, f64::INFINITY, f64::NAN] {
                assert_eq!(lrint(x), 0);
                assert_eq!((rt::_clearfp(), errno::get()), (0x10, EDOM));
                errno::set(0);
            }
            assert_eq!(llrint(-(i64::MIN as f64)), 0);
            assert_eq!(rt::_clearfp(), 0x10);
            assert_eq!(llrintf(f32::NEG_INFINITY), 0);
            assert_eq!(rt::_clearfp(), 0x10);
        }
    }

    #[test]
    fn win64_exception_flags_select_only_requested_mxcsr_bits() {
        let _state = reset_math_state();
        unsafe {
            let get: unsafe extern "win64" fn(*mut u32, i32) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "fegetexceptflag").unwrap());
            let set: unsafe extern "win64" fn(*const u32, i32) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "fesetexceptflag").unwrap());
            let mut raw = [0xcdu8; 6];
            let flags = raw.as_mut_ptr().add(1).cast::<u32>();
            rt::set_guest_mxcsr(0x5f82); // round up, all masked, denormal pending
            assert_eq!(set(std::ptr::null(), 0), 0);
            assert_ne!(set(std::ptr::null(), 1), 0);
            assert_ne!(get(std::ptr::null_mut(), 1), 0);
            assert_eq!(get(flags, !0), 0);
            assert_eq!(flags.read_unaligned(), 0x2000_0020);
            for (bit, mxcsr) in [(1, 32), (2, 16), (4, 8), (8, 4), (16, 1)] {
                flags.write_unaligned(0x1f00_001f);
                assert_eq!(set(flags, bit), 0);
                assert_eq!(rt::guest_mxcsr(), 0x5f82 | mxcsr);
                assert_eq!(get(flags, bit), 0);
                assert_eq!(flags.read_unaligned(), bit as u32 * 0x0100_0001);
                assert_eq!(rt::feclearexcept(!bit), 0);
                assert_eq!(rt::fetestexcept(0x1f), bit);
                assert_eq!(rt::feclearexcept(bit), 0);
            }
            assert_eq!(rt::guest_mxcsr(), 0x5f82);
            flags.write_unaligned(0x0100_0003); // unmatched selected pair
            assert_ne!(set(flags, 3), 0);
            assert_eq!(rt::guest_mxcsr(), 0x5f82);
            assert_eq!(set(flags, 1), 0); // ignore malformed bits outside the mask
            assert_eq!(rt::_clearfp(), 0x80001);
            assert_eq!((raw[0], raw[5]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn win64_fenv_roundtrip_preserves_control_modes_and_validates_both_words() {
        let _state = reset_math_state();
        unsafe {
            let set_control: unsafe extern "win64" fn(u32, u32) =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_set_controlfp").unwrap());
            let mut raw = [0xccu8; 10];
            let env = raw.as_mut_ptr().add(1).cast::<u32>();
            rt::set_guest_mxcsr(0x1fa1);
            set_control(0, 0x80000); // _controlfp leaves the denormal mask alone
            assert_eq!(rt::guest_mxcsr(), 0x1fa1);
            set_control(0x0100_0200, 0x0300_0300); // FTZ + DAZ and upward rounding
            assert_eq!(rt::guest_mxcsr(), 0xdfc0);
            assert_eq!(rt::_controlfp_s(env, 0, 0x80000), 0);
            assert_eq!(env.read_unaligned(), 0x0108_021f);
            rt::set_guest_mxcsr(0xdfc5);
            assert_eq!(rt::feholdexcept(env), 0);
            assert_eq!(rt::guest_mxcsr(), 0xdfc0);
            assert_eq!(env.read_unaligned(), 0xbf00_063f);
            assert_eq!(env.add(1).read_unaligned(), 0x1800_0018);
            rt::_fpreset();
            assert_eq!(rt::fesetenv(env), 0);
            assert_eq!(rt::guest_mxcsr(), 0xdfc5);
            env.add(1).write_unaligned(0x1000_0001);
            assert_ne!(rt::fesetenv(env), 0);
            assert_eq!(rt::guest_mxcsr(), 0xdfc5);
            env.write_unaligned(0x3f);
            env.add(1).write_unaligned(0);
            assert_ne!(rt::fesetenv(env), 0);
            assert_eq!(rt::guest_mxcsr(), 0xdfc5);
            env.write_unaligned(0);
            assert_eq!(rt::fesetenv(env), 0);
            assert_eq!(rt::guest_mxcsr(), 0x1f80);
            assert_ne!(rt::fegetenv(std::ptr::null_mut()), 0);
            assert_ne!(rt::fesetenv(std::ptr::null()), 0);
            assert_ne!(rt::feholdexcept(std::ptr::null_mut()), 0);
            assert_eq!((raw[0], raw[9]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn controlfp_validation_uses_the_thread_handler_and_keeps_the_old_word() {
        static CALLED: AtomicBool = AtomicBool::new(false);
        unsafe extern "win64" fn handler(
            _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            CALLED.store(true, Ordering::Relaxed);
            0
        }
        let _state = reset_math_state();
        unsafe {
            let mut raw = [0xabu8; 6];
            let out = raw.as_mut_ptr().add(1).cast::<u32>();
            rt::set_guest_mxcsr(0x5f80);
            CALLED.store(false, Ordering::Relaxed);
            let old = rt::_set_thread_local_invalid_parameter_handler(handler as *const () as usize);
            let error = rt::_controlfp_s(out, 0x20000, 0x30000);
            rt::_set_thread_local_invalid_parameter_handler(old);
            let saved_error = errno::get();
            assert!(CALLED.load(Ordering::Relaxed));
            assert_eq!((error, saved_error), (errno::EINVAL, errno::EINVAL));
            assert_eq!(out.read_unaligned(), 0x8021f);
            assert_eq!(rt::guest_mxcsr(), 0x5f80);
            assert_eq!((raw[0], raw[5]), (0xab, 0xab));
        }
    }

    #[test]
    fn controls_and_status_are_thread_local_across_crts() {
        let _state = reset_math_state();
        unsafe {
            rt::set_guest_mxcsr(0x5f84); // upward with divide-by-zero pending
            let worker = std::thread::spawn(|| {
                let _state = reset_math_state();
                rt::_fpreset();
                rt::_set_controlfp(0x100, 0x300);
                assert_eq!(rt::msvcr120_feraiseexcept(0x10), 0);
                assert_eq!(rt::fegetround(), 0x100);
                assert_eq!(rt::fetestexcept(0x18), 0x10);
                assert_eq!(rt::_control87(0, 0x80000) & 0x80000, 0);
                // Rosetta's native stmxcsr always reports all six masks set.
                // The translated guest maintains the actual requested word.
                let before = rt::_controlfp(0, 0) & 0x80000;
                #[cfg(not(target_arch = "x86_64"))]
                assert_eq!(before, 0);
                rt::_set_controlfp(before ^ 0x80000, 0x80000);
                assert_eq!(rt::_controlfp(0, 0) & 0x80000, before);
                assert_eq!(rt::_control87(0x80000, 0x80000) & 0x80000, 0x80000);
            });
            worker.join().unwrap();
            assert_eq!(rt::fegetround(), 0x200);
            assert_eq!(rt::fetestexcept(0x18), 8);
        }
    }

    #[test]
    fn msvcr120_unmirrored_flags_and_ucrt_share_the_guest_mxcsr() {
        let _state = reset_math_state();
        unsafe {
            let mut raw = [0xcdu8; 10];
            let env = raw.as_mut_ptr().add(1).cast::<u32>();
            rt::_fpreset();
            assert_eq!(rt::msvcr120_fesetexceptflag(&8, 0x1f), 0);
            assert_eq!(rt::msvcr120_feholdexcept(env), 0);
            assert_eq!(env.read_unaligned(), 0x1f);
            assert_eq!(env.add(1).read_unaligned(), 8);
            assert_eq!(rt::_statusfp(), 0);
            assert_eq!(rt::msvcr120_feraiseexcept(0x10), 0);
            assert_eq!(rt::msvcr120_feupdateenv(env), 0);
            assert_eq!(rt::msvcr120_fegetexceptflag(env, 0x1f), 0);
            assert_eq!(env.read_unaligned(), 0x18);
            assert_eq!(rt::fegetexceptflag(env, 0x1f), 0);
            assert_eq!(env.read_unaligned(), 0x1800_0018);
            assert_ne!(rt::msvcr120_feupdateenv(std::ptr::null()), 0);
            assert_eq!(rt::_statusfp(), 0x18);
            assert_eq!((raw[0], raw[9]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn primitive_scale_and_unscale_preserve_sign_class_and_unaligned_outputs() {
        let _state = reset_math_state();
        unsafe {
            let scale: unsafe extern "win64" fn(*mut f64, i32) -> i16 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_ldscale").unwrap());
            let unscale: unsafe extern "win64" fn(*mut i16, *mut f64) -> i16 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_dunscale").unwrap());
            let mut raw = [0xcdu8; 13];
            let px = raw.as_mut_ptr().add(1).cast::<f64>();
            let exp = raw.as_mut_ptr().add(10).cast::<i16>();
            for (value, mantissa, exponent) in [
                (-6.0, -0.75, 3),
                (f64::MIN_POSITIVE, 0.5, -1021),
                (f64::from_bits(1), 0.5, -1073),
            ] {
                px.write_unaligned(value);
                assert_eq!(unscale(exp, px), FP_NORMAL);
                assert_eq!((px.read_unaligned(), exp.read_unaligned()), (mantissa, exponent));
                assert_eq!(scale(px, i32::from(exponent)), class64(value));
                assert_eq!(px.read_unaligned(), value);
            }
            px.write_unaligned(-1.0);
            assert_eq!(scale(px, i32::MIN), FP_ZERO);
            assert_eq!(px.read_unaligned().to_bits(), (-0.0f64).to_bits());
            px.write_unaligned(-1.0);
            assert_eq!(scale(px, i32::MAX), FP_INFINITE);
            assert_eq!(px.read_unaligned(), f64::NEG_INFINITY);
            let snan = f64::from_bits(0x7ff0_0000_0000_0012);
            px.write_unaligned(snan);
            assert_eq!(scale(px, 20), FP_NAN);
            assert_eq!(unscale(exp, px), FP_NAN);
            assert_eq!(px.read_unaligned().to_bits(), snan.to_bits());
            assert_eq!(exp.read_unaligned(), 0);
            let pf = px.cast::<f32>();
            pf.write_unaligned(-f32::from_bits(1));
            assert_eq!(_fdunscale(exp, pf), FP_NORMAL);
            assert_eq!((pf.read_unaligned(), exp.read_unaligned()), (-0.5, -148));
            assert_eq!(_fdscale(pf, -148), FP_SUBNORMAL);
            assert_eq!(pf.read_unaligned().to_bits(), 0x8000_0001);
            assert_eq!(_fdunscale(std::ptr::null_mut(), pf), FP_NAN);
            assert_eq!(pf.read_unaligned().to_bits(), 0x8000_0001);
            assert_eq!(scale(std::ptr::null_mut(), 1), FP_NAN);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!((raw[0], raw[9], raw[12]), (0xcd, 0xcd, 0xcd));
        }
    }

    #[test]
    fn mixed_exponent_arguments_and_signed_short_cutoffs() {
        let _state = reset_math_state();
        unsafe {
            let build: unsafe extern "win64" fn(
                *mut f64,
                #[cfg(target_arch = "aarch64")] u64,
                #[cfg(target_arch = "aarch64")] f64,
                f64, i32,
            ) -> i16 = std::mem::transmute(crate::lookup("ucrtbase.dll", "_ldexp").unwrap());
            let construct = |px, y, exp| build(
                px,
                #[cfg(target_arch = "aarch64")] 0x1234,
                #[cfg(target_arch = "aarch64")] 18.25,
                y, exp,
            );
            let cut: unsafe extern "win64" fn(*mut f64, i16) -> i16 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_ld_int").unwrap());
            let mut raw = [0xcdu8; 10];
            let px = raw.as_mut_ptr().add(1).cast::<f64>();
            assert_eq!(construct(px, -23.5, -2), FP_NORMAL);
            assert_eq!(px.read_unaligned(), -5.875);
            assert_eq!(cut(px, -1), FP_NORMAL);
            assert_eq!(px.read_unaligned(), -5.5);
            assert_eq!(cut(px, 1), FP_NORMAL);
            assert_eq!(px.read_unaligned(), -4.0);
            assert_eq!(cut(px, i16::MAX), FP_ZERO);
            assert_eq!(px.read_unaligned().to_bits(), (-0.0f64).to_bits());
            assert_eq!(construct(px, 3.0, -1074), FP_SUBNORMAL);
            assert_eq!(cut(px, i16::MIN), FP_SUBNORMAL);
            assert_eq!(px.read_unaligned().to_bits(), 3);
            assert_eq!(cut(px, -1073), FP_SUBNORMAL);
            assert_eq!(px.read_unaligned().to_bits(), 2);
            assert_eq!(construct(px, 1.0, 65536), FP_INFINITE);
            assert_eq!(cut(px, 0), FP_INFINITE);
            assert_eq!(px.read_unaligned(), f64::INFINITY);
            assert_eq!(construct(std::ptr::null_mut(), 1.0, 1), FP_NAN);
            let pf = px.cast::<f32>();
            let result = _fdexp(
                pf,
                #[cfg(target_arch = "aarch64")] 0x5678,
                #[cfg(target_arch = "aarch64")] -12.5,
                3.25, 1,
            );
            assert_eq!((result, pf.read_unaligned()), (FP_NORMAL, 6.5));
            assert_eq!(_fd_int(pf, 0), FP_NORMAL);
            assert_eq!(pf.read_unaligned(), 6.0);
            assert_eq!((raw[0], raw[9]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn polynomial_uses_positional_abi_and_crt_fma_switch() {
        let _state = reset_math_state();
        struct RestoreFma(i32);
        impl Drop for RestoreFma {
            fn drop(&mut self) {
                _set_FMA3_enable(self.0);
            }
        }
        unsafe {
            let get: extern "win64" fn() -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_get_FMA3_enable").unwrap());
            let set: extern "win64" fn(i32) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_set_FMA3_enable").unwrap());
            let _restore = RestoreFma(get());
            let poly: unsafe extern "win64" fn(
                #[cfg(target_arch = "aarch64")] u64, f64, *const f64, i32,
            ) -> f64 = std::mem::transmute(crate::lookup("ucrtbase.dll", "_dpoly").unwrap());
            let evaluate = |x, table, n| poly(#[cfg(target_arch = "aarch64")] 0xbaad, x, table, n);
            let mut raw = [0x99u8; 26];
            let table = raw.as_mut_ptr().add(1).cast::<f64>();
            for (i, value) in [3.0, 4.0, 5.0].into_iter().enumerate() {
                table.add(i).write_unaligned(value);
            }
            assert_eq!(evaluate(2.0, table, 2), 31.0);
            assert_eq!(evaluate(2.0, table, 0), 3.0);
            assert!(evaluate(2.0, table, -1).is_nan());
            assert!(evaluate(2.0, std::ptr::null(), 1).is_nan());
            assert!(evaluate(2.0, (usize::MAX - 7) as *const f64, 2).is_nan());
            assert_eq!(errno::get(), errno::EINVAL);
            let delta = 1.0 / 134217728.0;
            // A binary-exact argument for which the last sin multiply-add
            // changes the final bit. The nearest result is ...a09.
            let angle = 130801.0 / 1048576.0;
            table.write_unaligned(-1.0);
            table.add(1).write_unaligned(1.0 + delta);
            assert_eq!((set(0), get()), (0, 0));
            assert_eq!(std::thread::spawn(|| _get_FMA3_enable()).join().unwrap(), 0);
            assert_eq!(evaluate(1.0 - delta, table, 1), 0.0);
            assert_eq!(quadrant_sine(angle, 0).to_bits(), 0x3fbf_d9e0_b15e_ca08);
            assert_eq!(fma(1.0 + delta, 1.0 - delta, -1.0), -delta * delta);
            let enabled = i32::from(*FMA3_AVAILABLE);
            assert_eq!((set(1), get()), (enabled, enabled));
            let expected = if enabled != 0 { -delta * delta } else { 0.0 };
            assert_eq!(evaluate(1.0 - delta, table, 1), expected);
            assert_eq!(quadrant_sine(angle, 0).to_bits(), 0x3fbf_d9e0_b15e_ca08 + enabled as u64);
            assert_eq!((raw[0], raw[25]), (0x99, 0x99));
        }
    }

    #[test]
    fn primitive_trig_quadrants_and_log_bases() {
        let _state = reset_math_state();
        let sine = |x, q| _dsin(#[cfg(target_arch = "aarch64")] 0xbaad, x, q);
        let logarithm = |x, base| _fdlog(#[cfg(target_arch = "aarch64")] 0xbaad, x, base);
        for x in [-3.0f64, -0.125, -0.01, -0.0, f64::from_bits(1), 0.1, 0.25, 100.0] {
            for (q, expected) in [x.sin(), x.cos(), -x.sin(), -x.cos()].into_iter().enumerate() {
                let result = sine(x, q as u32 + 4);
                assert!(result.to_bits().abs_diff(expected.to_bits()) <= 1);
                let result = _fdsin(#[cfg(target_arch = "aarch64")] 0xbaad, x as f32, q as u32);
                assert_eq!(result, sine(x as f32 as f64, q as u32) as f32);
            }
        }
        assert_eq!(sine(-0.0, 0).to_bits(), (-0.0f64).to_bits());
        assert_eq!(sine(-0.0, u32::MAX), -1.0);
        assert!(sine(f64::INFINITY, 1).is_nan());
        assert_eq!(errno::get(), EDOM);
        assert_eq!(logarithm(100.0, -1), 2.0);
        assert_eq!(logarithm(1.0, 0), 0.0);
        assert_eq!(logarithm(-0.0, 0), f32::NEG_INFINITY);
        assert_eq!(errno::get(), ERANGE);
        assert!(logarithm(-1.0, 1).is_nan());
        assert_eq!(errno::get(), EDOM);
    }

    #[test]
    fn win64_complex_layout_signed_zeros_and_scaled_exponential() {
        let _state = reset_math_state();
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
    fn rounded_integer_range_checks_precede_saturating_casts() {
        let _state = reset_math_state();
        for (x, expected) in [(0.5, 1), (-0.5, -1), (2.5, 3), (-3.5, -4)] {
            assert_eq!(lround(x), expected);
            assert_eq!(lroundf(x as f32), expected);
            assert_eq!(llround(x), i64::from(expected));
            assert_eq!(llroundf(x as f32), i64::from(expected));
        }
        let lo32 = i32::MIN as f64;
        let lo64 = i64::MIN as f64;
        assert_eq!(lround(lo32 - 0.25), i32::MIN);
        assert_eq!(lround(-lo32 - 0.75), i32::MAX);
        assert_eq!(lroundf(lo32 as f32), i32::MIN);
        assert_eq!(llround(lo64), i64::MIN);
        assert_eq!(llroundf(lo64 as f32), i64::MIN);
        assert_eq!(llround(f64::from_bits((-lo64).to_bits() - 1)), i64::MAX - 1023);
        assert_eq!(errno::get(), 0);
        for bad in [lo32 - 0.5, -lo32 - 0.5, -lo32, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            errno::set(0);
            assert_eq!((lround(bad), errno::get()), (0, EDOM));
        }
        for bad in [-lo64, lo64 * 2.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            errno::set(0);
            assert_eq!((llround(bad), errno::get()), (0, EDOM));
            errno::set(0);
            assert_eq!((llroundf(bad as f32), errno::get()), (0, EDOM));
            errno::set(0);
            assert_eq!((lroundf(bad as f32), errno::get()), (0, EDOM));
        }
    }

    #[test]
    fn integer_exponents_use_the_windows_nan_code_and_exact_subnormal_bits() {
        let _state = reset_math_state();
        for negative in [false, true] {
            let sign = u64::from(negative) << 63;
            assert_eq!(ilogb(f64::from_bits(sign)), i32::MIN);
            assert_eq!(ilogb(f64::from_bits(sign | 0x7ff0_0000_0000_0001)), i32::MAX);
            for bit in 0..52 {
                assert_eq!(ilogb(f64::from_bits(sign | 1 << bit)), bit - 1074);
            }
            for e in 1..2047 {
                assert_eq!(ilogb(f64::from_bits(sign | (e as u64) << 52 | 3)), e - 1023);
            }
            let sign = u32::from(negative) << 31;
            assert_eq!(ilogbf(f32::from_bits(sign)), i32::MIN);
            assert_eq!(ilogbf(f32::from_bits(sign | 0x7f80_0001)), i32::MAX);
            for bit in 0..23 {
                assert_eq!(ilogbf(f32::from_bits(sign | 1 << bit)), bit - 149);
            }
            for e in 1..255 {
                assert_eq!(ilogbf(f32::from_bits(sign | (e as u32) << 23 | 3)), e - 127);
            }
        }
        assert_eq!((ilogb(f64::INFINITY), ilogbf(f32::NAN)), (i32::MAX, i32::MAX));
        assert_eq!(errno::get(), 0);
    }

    #[test]
    fn remainder_reports_zero_divisor_and_infinite_dividend_only() {
        let _state = reset_math_state();
        for (x, y, expected) in [
            (1.0, -0.0, EDOM), (f64::INFINITY, 1.0, EDOM),
            (f64::NEG_INFINITY, f64::NAN, EDOM), (f64::NAN, 1.0, 7), (1.0, f64::NAN, 7),
        ] {
            errno::set(7);
            assert!(remainder(x, y).is_nan());
            assert_eq!(errno::get(), expected);
            errno::set(7);
            assert!(remainderf(x as f32, y as f32).is_nan());
            assert_eq!(errno::get(), expected);
        }
        assert_eq!(remainder(-0.0, 1.0).to_bits(), (-0.0f64).to_bits());
        assert_eq!(remainderf(7.0, 2.0), -1.0);
        assert_eq!(errno::get(), 7);
    }

    #[test]
    fn quotient_bits_follow_ties_even_sign_and_win64_odd_output() {
        let _state = reset_math_state();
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
    fn frexp_preserves_nonfinite_payloads_and_exponent_bytes() {
        let _state = reset_math_state();
        unsafe {
            let mut raw = [0xcdu8; 6];
            let exp = raw.as_mut_ptr().add(1).cast::<i32>();
            let split = |x| {
                #[cfg(target_arch = "aarch64")]
                return frexp(17, exp, x);
                #[cfg(not(target_arch = "aarch64"))]
                return frexp(x, exp);
            };
            let splitf = |x| {
                #[cfg(target_arch = "aarch64")]
                return frexpf(19, exp, x);
                #[cfg(not(target_arch = "aarch64"))]
                return frexpf(x, exp);
            };
            for value in [f64::INFINITY, f64::NEG_INFINITY, f64::from_bits(0xfff0_0000_0000_1234)] {
                assert_eq!(split(value).to_bits(), value.to_bits());
            }
            for value in [f32::INFINITY, f32::NEG_INFINITY, f32::from_bits(0xff80_0012)] {
                assert_eq!(splitf(value).to_bits(), value.to_bits());
            }
            assert_eq!(raw, [0xcd; 6]);
            assert_eq!((split(f64::from_bits(1)), exp.read_unaligned()), (0.5, -1073));
            assert_eq!((splitf(-f32::from_bits(1)), exp.read_unaligned()), (-0.5, -148));
            assert_eq!(split(-0.0).to_bits(), (-0.0f64).to_bits());
            assert_eq!(exp.read_unaligned(), 0);
            assert_eq!((raw[0], raw[5]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn nextafter_equal_subnormals_and_signed_zero_set_distinct_errors() {
        let _state = reset_math_state();
        for x in [0.0, -0.0, f64::from_bits(1), -f64::from_bits(511)] {
            errno::set(74);
            assert_eq!(nextafter(x, x).to_bits(), x.to_bits());
            assert_eq!(errno::get(), ERANGE);
        }
        for x in [0.0, -0.0, f32::from_bits(1), -f32::from_bits(511)] {
            errno::set(74);
            assert_eq!(nextafterf(x, x).to_bits(), x.to_bits());
            assert_eq!(errno::get(), ERANGE);
        }
        errno::set(74);
        assert_eq!(nextafter(0.0, -0.0).to_bits(), (-0.0f64).to_bits());
        assert_eq!(nextafterf(-0.0, 0.0).to_bits(), 0);
        assert_eq!(nextafter(f64::INFINITY, f64::INFINITY), f64::INFINITY);
        assert_eq!(nextafterf(1.0, 1.0), 1.0);
        assert_eq!(errno::get(), 74);
    }

    #[test]
    fn float_classification_and_direction_retain_source_precision() {
        let _state = reset_math_state();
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
        let _state = reset_math_state();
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
