// Based on Wine 11.23 and 12.0-rc2 dlls/msvcp_win/msvcp_win.spec (LGPL-2.1-or-later).
//! `msvcp_win.dll` — Windows 10+ system inbox C++ standard library runtime.
//!
//! The inbox forwarders use the exact Win64 handlers declared by msvcp140.
//! Direct entries preserve hidden result pointers, stack arguments, narrow
//! return values and mixed integer/FP bridge slots. The remaining CRT and
//! threading helpers are shared by the provider tables below.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use std::ffi::c_void;
use std::ptr;

use super::msvcp140::{
    self, CndInternal, Collvec, Cvtvec, MtxInternal, ThrdT, Xtime,
    fexp_impl, ostream_shl_f32, ostream_shl_f64,
};
pub(super) use msvcp140::standard::{STD_CIN, STD_CLOG, STD_WCERR, STD_WCIN, STD_WCLOG, STD_WCOUT};
use crate::kernel32::string::{
    CompareStringA, CompareStringW, LCMapStringW, MultiByteToWideChar,
    WideCharToMultiByte,
};
use crate::kernel32::threads::{GetCurrentThread, GetCurrentThreadId};
use crate::{Export, Ptr};

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IEEE 754 floating-point constant data exports (`_Denorm` .. `_LSnan`)
// ---------------------------------------------------------------------------

#[repr(C)]
pub(super) struct FpConst64(u64);
#[repr(C)]
pub(super) struct FpConst32(u32);

pub(super) static CONST_DENORM: FpConst64 = FpConst64(0x0000_0000_0000_0001);
pub(super) static CONST_HUGEVAL: FpConst64 = FpConst64(0x7ff0_0000_0000_0000);
pub(super) static CONST_INF: FpConst64 = FpConst64(0x7ff0_0000_0000_0000);
pub(super) static CONST_NAN: FpConst64 = FpConst64(0x7ff8_0000_0000_0000);
pub(super) static CONST_SNAN: FpConst64 = FpConst64(0x7ff0_0000_0000_0001);

pub(super) static CONST_FDENORM: FpConst32 = FpConst32(0x0000_0001);
pub(super) static CONST_FINF: FpConst32 = FpConst32(0x7f80_0000);
pub(super) static CONST_FNAN: FpConst32 = FpConst32(0x7fc0_0000);
pub(super) static CONST_FSNAN: FpConst32 = FpConst32(0x7f80_0001);

// ---------------------------------------------------------------------------
// Threading & synchronization extensions (`_Mtx_*`, `_Cnd_*`, `_Thrd_*`, `xtime`)
// ---------------------------------------------------------------------------

pub(super) unsafe extern "win64" fn mpw_mtx_init(out: *mut *mut MtxInternal, ty: i32) -> i32 {
    if out.is_null() {
        return 4; // _Thrd_error
    }
    let mem = crate::ucrt::heap::calloc(1, std::mem::size_of::<MtxInternal>()) as *mut MtxInternal;
    if mem.is_null() {
        return 1; // _Thrd_nomem
    }
    msvcp140::_Mtx_init_in_situ(mem, ty);
    ptr::write_unaligned(out, mem);
    0 // _Thrd_success
}

pub(super) unsafe extern "win64" fn mpw_mtx_destroy(mtx: *mut MtxInternal) {
    if mtx.is_null() {
        return;
    }
    msvcp140::_Mtx_destroy_in_situ(mtx);
    crate::ucrt::heap::free(mtx.cast());
}

pub(super) unsafe extern "win64" fn mpw_mtx_getconcrtcs(mtx: *mut MtxInternal) -> *mut c_void {
    if mtx.is_null() {
        ptr::null_mut()
    } else {
        ptr::addr_of_mut!((*mtx).srwlock).cast()
    }
}

pub(super) unsafe extern "win64" fn mpw_cnd_init(out: *mut *mut CndInternal) -> i32 {
    if out.is_null() {
        return 4;
    }
    let mem = crate::ucrt::heap::calloc(1, std::mem::size_of::<CndInternal>()) as *mut CndInternal;
    if mem.is_null() {
        return 1;
    }
    msvcp140::_Cnd_init_in_situ(mem);
    ptr::write_unaligned(out, mem);
    0
}

pub(super) unsafe extern "win64" fn mpw_cnd_destroy(cnd: *mut CndInternal) {
    if cnd.is_null() {
        return;
    }
    msvcp140::_Cnd_destroy_in_situ(cnd);
    crate::ucrt::heap::free(cnd.cast());
}

pub(super) unsafe extern "win64" fn mpw_thrd_current(out: *mut ThrdT) -> *mut ThrdT {
    if !out.is_null() {
        ptr::write_unaligned(
            out,
            ThrdT {
                hnd: GetCurrentThread(),
                id: GetCurrentThreadId(),
            },
        );
    }
    out
}

pub(super) unsafe extern "win64" fn mpw_thrd_equal(a: *const ThrdT, b: *const ThrdT) -> i32 {
    if a.is_null() || b.is_null() {
        return 0;
    }
    let ta = ptr::read_unaligned(a);
    let tb = ptr::read_unaligned(b);
    i32::from(ta.id == tb.id)
}

pub(super) unsafe extern "win64" fn mpw_thrd_start(
    thr: *mut ThrdT,
    entry: *mut c_void,
    arg: *mut c_void,
) -> i32 {
    if thr.is_null() || entry.is_null() {
        return 4;
    }
    let mut tid: u32 = 0;
    let h = crate::ucrt::runtime::_beginthreadex(
        ptr::null_mut(),
        0,
        Some(std::mem::transmute::<*mut c_void, crate::thread::ThreadProc>(entry)),
        arg,
        0,
        &mut tid,
    ) as *mut c_void;
    if h.is_null() {
        return 4;
    }
    ptr::write_unaligned(thr, ThrdT { hnd: h, id: tid });
    0
}

pub(super) unsafe extern "win64" fn mpw_thrd_create(
    thr: *mut ThrdT,
    entry: *mut c_void,
    arg: *mut c_void,
) -> i32 {
    mpw_thrd_start(thr, entry, arg)
}

const TICKS_PER_SEC: i64 = 10_000_000;
const NANOS_PER_SEC: i64 = 1_000_000_000;

pub(super) unsafe extern "win64" fn mpw_xtime_get(t: *mut Xtime, base: i32) -> i32 {
    if t.is_null() || base != 1 {
        return 0;
    }
    let ticks = msvcp140::_Xtime_get_ticks();
    ptr::write_unaligned(
        t,
        Xtime {
            sec: ticks / TICKS_PER_SEC,
            nsec: ((ticks % TICKS_PER_SEC) * 100) as i32,
        },
    );
    1
}

pub(super) unsafe extern "win64" fn mpw_xtime_diff_to_millis2(t1: *const Xtime, t2: *const Xtime) -> i32 {
    if t1.is_null() || t2.is_null() {
        return 0;
    }
    let a = ptr::read_unaligned(t1);
    let b = ptr::read_unaligned(t2);
    // The public result is a Windows LONG. Preserve its low 32 bits on
    // overflow (Wine 12.0-rc2 dlls/msvcp120/tests/msvcp120.c).
    let ns = (i128::from(a.sec) - i128::from(b.sec)) * i128::from(NANOS_PER_SEC)
        + i128::from(a.nsec) - i128::from(b.nsec);
    ((ns.max(0) + 999_999) / 1_000_000) as i32
}

pub(super) unsafe extern "win64" fn mpw_xtime_diff_to_millis(t: *const Xtime) -> i32 {
    if t.is_null() {
        return 0;
    }
    let mut now = Xtime { sec: 0, nsec: 0 };
    mpw_xtime_get(&mut now, 1);
    mpw_xtime_diff_to_millis2(t, &now)
}

// ---------------------------------------------------------------------------
// Locale & character helpers (`_Getctype`, `_Getcvt`, `_Getcoll`, `_To*`, ...)
// ---------------------------------------------------------------------------

#[repr(C)]
pub(super) struct Ctypevec {
    pub(super) page: u32,
    pub(super) _pad0: u32,
    pub(super) table: *const i16,
    pub(super) delfl: i32,
    pub(super) _pad1: u32,
    pub(super) locale_name: *mut u16,
}

// Wine 12.0-rc2 dlls/msvcp90/locale.c. Copyright 2010 Piotr Caban
// for CodeWeavers, LGPL-2.1-or-later. _Getctype returns an owned snapshot,
// unlike the borrowed, interned name in _Getcoll.
const _: () = assert!(std::mem::size_of::<Ctypevec>() == 32);

unsafe fn crt_name(category: usize) -> *const u16 {
    crate::ucrt::locale::___lc_locale_name_func().add(category).read_unaligned()
}

pub(super) unsafe extern "win64" fn mpw_getctype(out: *mut Ctypevec) -> *mut Ctypevec {
    if out.is_null() {
        return out;
    }
    let table = crate::ucrt::heap::malloc(256 * 2).cast::<i16>();
    if table.is_null() {
        return ptr::null_mut();
    }
    let name = crt_name(1);
    let locale_name = crate::ucrt::string::_wcsdup(name);
    if !name.is_null() && locale_name.is_null() {
        crate::ucrt::heap::free(table.cast());
        return ptr::null_mut();
    }
    ptr::copy_nonoverlapping(crate::ucrt::string::__pctype_func().cast::<u8>(), table.cast(), 512);
    out.write_unaligned(Ctypevec {
        page: crate::ucrt::locale::___lc_codepage_func(),
        _pad0: 0,
        table,
        delfl: 1,
        _pad1: 0,
        locale_name,
    });
    out
}

pub(super) unsafe extern "win64" fn mpw_getcvt(out: *mut Cvtvec) -> *mut Cvtvec {
    msvcp140::codecvt::getcvt(out)
}

pub(super) unsafe extern "win64" fn mpw_getcoll(out: *mut Collvec) -> *mut Collvec {
    if !out.is_null() {
        out.write_unaligned(Collvec {
            page: crate::ucrt::locale::___lc_collate_cp_func(),
            _pad: 0,
            locale_name: crt_name(1).cast_mut(),
        });
    }
    out
}

pub(super) unsafe extern "win64" fn mpw_getdateorder() -> i32 {
    let mut value = [0u16; 2];
    let count = crate::kernel32::string::GetLocaleInfoEx(crt_name(5), 0x22, value.as_mut_ptr(), 2);
    match (count, value[0]) {
        (2, 0x30) => 2, // mdy
        (2, 0x31) => 1, // dmy
        (2, 0x32) => 3, // ymd
        _ => 0,
    }
}

pub(super) unsafe extern "win64" fn mpw_getwctype(ch: u16, _cvt: *const c_void) -> i16 {
    crate::kernel32::string::ctype1(ch) as i16
}

pub(super) unsafe extern "win64" fn mpw_getwctypes(
    first: *const u16,
    last: *const u16,
    dest: *mut i16,
    _cvt: *const c_void,
) -> *const u16 {
    if first.is_null() || last.is_null() || dest.is_null() || (last as usize ^ first as usize) & 1 != 0 {
        return last;
    }
    let mut cur = first;
    let mut out = dest;
    while (cur as usize) < (last as usize) {
        let ch = ptr::read_unaligned(cur);
        ptr::write_unaligned(out, crate::kernel32::string::ctype1(ch) as i16);
        cur = cur.add(1);
        out = out.add(1);
    }
    last
}

// The C locale converts only ASCII. Other locales may supply a packed DBCS
// character. Decode it under the snapshot's code page, then map and encode.
unsafe fn narrow_case(ch: i32, cvt: *const c_void, upper: bool) -> i32 {
    let page = if cvt.is_null() {
        crate::ucrt::locale::___lc_codepage_func()
    } else {
        cvt.cast::<u32>().read_unaligned()
    };
    if page == 0 {
        if !(0..=127).contains(&ch) {
            return ch;
        }
        let b = ch as u8;
        return i32::from(if upper { b.to_ascii_uppercase() } else { b.to_ascii_lowercase() });
    }
    if !(0..=0xffff).contains(&ch) {
        return ch;
    }
    let input = (ch as u16).to_be_bytes();
    let input = &input[usize::from(ch <= 255)..];
    let mut wide = 0u16;
    if MultiByteToWideChar(page, 8, input.as_ptr(), input.len() as i32, &mut wide, 1) != 1 {
        return ch;
    }
    let mapped = if upper { crate::ucrt::string::towupper(wide) } else { crate::ucrt::string::towlower(wide) };
    if mapped == wide {
        return ch;
    }
    let mut output = [0u8; 2];
    let mut replaced = 0;
    match WideCharToMultiByte(page, 0, &mapped, 1, output.as_mut_ptr(), 2, ptr::null(), &mut replaced) {
        1 if replaced == 0 => i32::from(output[0]),
        2 if replaced == 0 => i32::from(u16::from_be_bytes(output)),
        _ => ch,
    }
}

pub(super) unsafe extern "win64" fn mpw_tolower(ch: i32, cvt: *const c_void) -> i32 {
    narrow_case(ch, cvt, false)
}

pub(super) unsafe extern "win64" fn mpw_toupper(ch: i32, cvt: *const c_void) -> i32 {
    narrow_case(ch, cvt, true)
}

pub(super) unsafe extern "win64" fn mpw_towlower(ch: u16, _cvt: *const c_void) -> u16 {
    crate::ucrt::string::towlower(ch)
}

pub(super) unsafe extern "win64" fn mpw_towupper(ch: u16, _cvt: *const c_void) -> u16 {
    crate::ucrt::string::towupper(ch)
}

pub(super) unsafe extern "win64" fn mpw_wcrtomb(
    dst: *mut u8,
    wc: u16,
    ps: *mut u64,
    _cvt: *const c_void,
) -> i32 {
    msvcp140::codecvt::wcrtomb(dst, wc, ps, _cvt.cast())
}

pub(super) unsafe extern "win64" fn mpw_wcscoll(
    a_beg: *const u16,
    a_end: *const u16,
    b_beg: *const u16,
    b_end: *const u16,
    coll: *const c_void,
) -> i32 {
    let name = if coll.is_null() {
        crt_name(1)
    } else {
        coll.cast::<Collvec>().read_unaligned().locale_name
    };
    if !name.is_null() {
        let len_a = (a_end as usize).saturating_sub(a_beg as usize) / 2;
        let len_b = (b_end as usize).saturating_sub(b_beg as usize) / 2;
        let (Ok(na), Ok(nb)) = (i32::try_from(len_a), i32::try_from(len_b)) else {
            return -2;
        };
        return crate::kernel32::string::CompareStringEx(
            name, 0, a_beg, na, b_beg, nb, ptr::null_mut(), ptr::null_mut(), 0,
        ) - 2;
    }
    if a_beg.is_null() || b_beg.is_null() {
        return -2;
    }
    let mut pa = a_beg;
    let mut pb = b_beg;
    while (pa as usize) < (a_end as usize) && (pb as usize) < (b_end as usize) {
        let ca = ptr::read_unaligned(pa);
        let cb = ptr::read_unaligned(pb);
        if ca != cb {
            return if ca < cb { -1 } else { 1 };
        }
        pa = pa.add(1);
        pb = pb.add(1);
    }
    let a_rem = (pa as usize) < (a_end as usize);
    let b_rem = (pb as usize) < (b_end as usize);
    match (a_rem, b_rem) {
        (true, false) => 1,
        (false, true) => -1,
        _ => 0,
    }
}

pub(super) unsafe extern "win64" fn mpw_wcsxfrm(
    dst_beg: *mut u16,
    dst_end: *mut u16,
    src_beg: *const u16,
    src_end: *const u16,
    coll: *const c_void,
) -> usize {
    let src_len = if src_beg.is_null() || src_end.is_null() || (src_end as usize) < (src_beg as usize) {
        0
    } else {
        (src_end as usize - src_beg as usize) / 2
    };
    let dst_len = if dst_beg.is_null() || dst_end.is_null() || (dst_end as usize) < (dst_beg as usize) {
        0
    } else {
        (dst_end as usize - dst_beg as usize) / 2
    };
    let name = if coll.is_null() {
        crt_name(1)
    } else {
        coll.cast::<Collvec>().read_unaligned().locale_name
    };
    if name.is_null() {
        // No partial key may be returned when the caller is sizing a buffer.
        if src_len != 0 && src_len <= dst_len {
            ptr::copy(src_beg.cast::<u8>(), dst_beg.cast(), src_len * 2);
        }
        return src_len;
    }
    let Ok(n) = i32::try_from(src_len) else { return i32::MAX as usize };
    let key = |out, cap| crate::kernel32::string::LCMapStringEx(
        name, 0x400, src_beg, n, out, cap, ptr::null_mut(), ptr::null_mut(), 0,
    );
    let size = key(ptr::null_mut(), 0);
    if size <= 0 {
        return i32::MAX as usize;
    }
    if size as usize <= dst_len {
        if key(dst_beg, size) != size {
            return i32::MAX as usize;
        }
        // LCMAP_SORTKEY returns bytes. Expand in reverse so a widening
        // write never overwrites a byte that has yet to be read.
        for i in (0..size as usize).rev() {
            dst_beg.add(i).write_unaligned(u16::from(*dst_beg.cast::<u8>().add(i)));
        }
    }
    size as usize
}

// Wine 12.0-rc2 dlls/msvcrt/locale.c. Copyright 2000 Jon Griffiths,
// LGPL-2.1-or-later. The eight-argument ANSI adapter receives its own
// conversion page, independently of the machine's ACP.
pub(super) unsafe extern "win64" fn mpw_crt_compare_string_a(
    lcid: u32,
    flags: u32,
    s1: *const u8,
    n1: i32,
    s2: *const u8,
    n2: i32,
) -> i32 {
    CompareStringA(lcid, flags, s1, n1, s2, n2)
}

pub(super) unsafe extern "win64" fn mpw_crt_compare_string_w(
    lcid: u32,
    flags: u32,
    s1: *const u16,
    n1: i32,
    s2: *const u16,
    n2: i32,
) -> i32 {
    CompareStringW(lcid, flags, s1, n1, s2, n2)
}

pub(super) unsafe extern "win64" fn mpw_crt_lcmap_string_a(
    lcid: u32,
    flags: u32,
    src: *const u8,
    src_len: i32,
    dst: *mut u8,
    dst_len: i32,
    cp: u32,
    _b_error: i32,
) -> i32 {
    let count = MultiByteToWideChar(cp, 8, src, src_len, ptr::null_mut(), 0);
    if count <= 0 {
        return 0;
    }
    let mut input = vec![0u16; count as usize];
    if MultiByteToWideChar(cp, 8, src, src_len, input.as_mut_ptr(), count) != count {
        return 0;
    }
    if flags & 0x400 != 0 {
        return LCMapStringW(lcid, flags, input.as_ptr(), count, dst.cast(), dst_len);
    }
    let needed = LCMapStringW(lcid, flags, input.as_ptr(), count, ptr::null_mut(), 0);
    if needed <= 0 {
        return 0;
    }
    let mut output = vec![0u16; needed as usize];
    if LCMapStringW(lcid, flags, input.as_ptr(), count, output.as_mut_ptr(), needed) != needed {
        return 0;
    }
    WideCharToMultiByte(cp, 0, output.as_ptr(), needed, dst, dst_len, ptr::null(), ptr::null_mut())
}

pub(super) unsafe extern "win64" fn mpw_crt_lcmap_string_w(
    lcid: u32,
    flags: u32,
    src: *const u16,
    src_len: i32,
    dst: *mut u16,
    dst_len: i32,
    _cp: u32,
    _b_error: i32,
) -> i32 {
    LCMapStringW(lcid, flags, src, src_len, dst, dst_len)
}

// ---------------------------------------------------------------------------
// Math & string-to-number helpers (`_Exp`, `_Cosh`, `_Sinh`, `_Dtest`, `_Sto*`)
// ---------------------------------------------------------------------------

mod host_libm {
    extern "C" {
        pub fn ldexp(x: f64, exp: i32) -> f64;
        pub fn frexp(x: f64, exp: *mut i32) -> f64;
    }
}

/// The MSVC ymath.h declaration and the mangled _Ctr / _Ctraits methods use a
/// short exponent even though Wine 12 dlls/msvcp90/math.c uses int for _Exp.
/// MSVC Dinkumware `short _Exp(double *px, double y, short eoff)`
/// computes `*px = y * exp(*px) * 2^eoff` without spurious intermediate overflow/NaN
/// and returns the MSVC FP class code (`0` = zero, `-1` = finite, `1` = inf, `2` = NaN).
pub(super) unsafe extern "win64" fn mpw_exp(px: *mut f64, y: f64, eoff: i16) -> i16 {
    if px.is_null() {
        return 0;
    }
    let x = ptr::read_unaligned(px);
    if x.is_nan() || y.is_nan() {
        ptr::write_unaligned(px, f64::NAN);
        return 2;
    }
    if y == 0.0 {
        ptr::write_unaligned(px, 0.0f64.copysign(y));
        return 0;
    }
    if x.is_infinite() {
        let v = if x.is_sign_negative() {
            0.0f64.copysign(y)
        } else {
            f64::INFINITY.copysign(y)
        };
        ptr::write_unaligned(px, v);
        return if v == 0.0 { 0 } else { 1 };
    }
    // Split x / ln(2) into integer k + fractional remainder so frac.exp() stays in [1, 2).
    let scaled_log2 = x / std::f64::consts::LN_2;
    let v = if scaled_log2 > 1e6 {
        f64::INFINITY.copysign(y)
    } else if scaled_log2 < -1e6 {
        0.0f64.copysign(y)
    } else {
        let k = scaled_log2.floor();
        let frac = x - k * std::f64::consts::LN_2;
        // Normalize the multiplier first. A large y can overflow the
        // fractional product even when the final exponent is negative.
        let mut extra = 0;
        let mantissa = host_libm::frexp(y, &mut extra);
        host_libm::ldexp(mantissa * frac.exp(), k as i32 + i32::from(eoff) + extra)
    };
    ptr::write_unaligned(px, v);
    if v.is_nan() {
        2
    } else if v.is_infinite() {
        1
    } else if v == 0.0 {
        0
    } else if v.is_subnormal() {
        -2
    } else {
        -1
    }
}
crate::win64_bridge!(fn mpw_exp(*mut f64, f64, i16) -> i16);

pub(super) unsafe extern "win64" fn mpw_cosh(x: f64, y: f64) -> f64 {
    y * x.cosh()
}
crate::win64_bridge!(fn mpw_cosh(f64, f64) -> f64);

pub(super) unsafe extern "win64" fn mpw_sinh(x: f64, y: f64) -> f64 {
    y * x.sinh()
}
crate::win64_bridge!(fn mpw_sinh(f64, f64) -> f64);

pub(super) unsafe extern "win64" fn mpw_fcosh(x: f32, y: f32) -> f32 {
    y * x.cosh()
}
crate::win64_bridge!(fn mpw_fcosh(f32, f32) -> f32);

pub(super) unsafe extern "win64" fn mpw_fsinh(x: f32, y: f32) -> f32 {
    y * x.sinh()
}
crate::win64_bridge!(fn mpw_fsinh(f32, f32) -> f32);

pub(super) unsafe extern "win64" fn mpw_dtest(px: *const f64) -> i16 {
    if px.is_null() {
        return 0;
    }
    let x = ptr::read_unaligned(px);
    if x.is_nan() {
        2
    } else if x.is_infinite() {
        1
    } else if x == 0.0 {
        0
    } else if x.is_subnormal() {
        -2
    } else {
        -1
    }
}

pub(super) unsafe extern "win64" fn mpw_fdtest(px: *const f32) -> i16 {
    if px.is_null() {
        return 0;
    }
    let x = ptr::read_unaligned(px);
    if x.is_nan() {
        2
    } else if x.is_infinite() {
        1
    } else if x == 0.0 {
        0
    } else if x.is_subnormal() {
        -2
    } else {
        -1
    }
}

// Win32 long stays 32 bits even on x64. The x variants report conversion
// errors separately and restore the caller's errno on success. Based on Wine
// 12.0-rc2 dlls/msvcp90/locale.c, Copyright 2010 Piotr Caban for CodeWeavers,
// LGPL-2.1-or-later.
unsafe fn sto_result<T>(perr: *mut i32, parse: impl FnOnce() -> T) -> T {
    use crate::ucrt::errno;
    let old = errno::get();
    errno::set(0);
    let value = parse();
    let status = errno::get();
    if status == 0 {
        errno::set(old);
    }
    if !perr.is_null() {
        perr.write_unaligned(status);
    }
    value
}

pub(super) unsafe extern "win64" fn mpw_stodx(s: *const u8, endp: *mut *mut u8, pten: i32, perr: *mut i32) -> f64 {
    sto_result(perr, || mpw_stod(s, endp, pten))
}
crate::win64_bridge!(fn mpw_stodx(*const u8, *mut *mut u8, i32, *mut i32) -> f64);

pub(super) unsafe extern "win64" fn mpw_stod(s: *const u8, endp: *mut *mut u8, pten: i32) -> f64 {
    use crate::ucrt::errno;
    let value = crate::ucrt::convert::strtod(s, endp.cast());
    if pten == 0 {
        return value;
    }
    let scale = 10.0f64.powf(f64::from(pten));
    if scale.is_infinite() || scale == 0.0 {
        errno::set(errno::ERANGE);
    }
    value * scale
}
crate::win64_bridge!(fn mpw_stod(*const u8, *mut *mut u8, i32) -> f64);

pub(super) unsafe extern "win64" fn mpw_stofx(s: *const u8, endp: *mut *mut u8, pten: i32, perr: *mut i32) -> f32 {
    mpw_stodx(s, endp, pten, perr) as f32
}
crate::win64_bridge!(fn mpw_stofx(*const u8, *mut *mut u8, i32, *mut i32) -> f32);

pub(super) unsafe extern "win64" fn mpw_stof(s: *const u8, endp: *mut *mut u8, pten: i32) -> f32 {
    mpw_stod(s, endp, pten) as f32
}
crate::win64_bridge!(fn mpw_stof(*const u8, *mut *mut u8, i32) -> f32);

pub(super) unsafe extern "win64" fn mpw_stolx(s: *const u8, endp: *mut *mut u8, base: i32, perr: *mut i32) -> i32 {
    let mut err = 0;
    let value = mpw_stollx(s, endp, base, &mut err);
    if err == 0 && i32::try_from(value).is_err() {
        err = crate::ucrt::errno::ERANGE;
    }
    if !perr.is_null() {
        perr.write_unaligned(err);
    }
    value as i32
}

pub(super) unsafe extern "win64" fn mpw_stoulx(s: *const u8, endp: *mut *mut u8, base: i32, perr: *mut i32) -> u32 {
    let mut err = 0;
    let negative = !s.is_null() && s.read() == b'-';
    let value = mpw_stoullx(if negative { s.add(1) } else { s }, endp, base, &mut err);
    if err == 0 && u32::try_from(value).is_err() {
        err = crate::ucrt::errno::ERANGE;
    }
    if !perr.is_null() {
        perr.write_unaligned(err);
    }
    if negative { (value as u32).wrapping_neg() } else { value as u32 }
}

pub(super) unsafe extern "win64" fn mpw_stoul(s: *const u8, endp: *mut *mut u8, base: i32) -> u32 {
    let mut err = 0;
    let value = mpw_stoulx(s, endp, base, &mut err);
    if err != 0 {
        crate::ucrt::errno::set(err);
    }
    value
}

pub(super) unsafe extern "win64" fn mpw_stollx(s: *const u8, endp: *mut *mut u8, base: i32, perr: *mut i32) -> i64 {
    sto_result(perr, || mpw_stoll(s, endp, base))
}

pub(super) unsafe extern "win64" fn mpw_stoll(s: *const u8, endp: *mut *mut u8, base: i32) -> i64 {
    crate::ucrt::convert::_strtoi64(s, endp.cast(), base)
}

pub(super) unsafe extern "win64" fn mpw_stoullx(s: *const u8, endp: *mut *mut u8, base: i32, perr: *mut i32) -> u64 {
    sto_result(perr, || mpw_stoull(s, endp, base))
}

pub(super) unsafe extern "win64" fn mpw_stoull(s: *const u8, endp: *mut *mut u8, base: i32) -> u64 {
    crate::ucrt::convert::_strtoui64(s, endp.cast(), base)
}

pub(super) unsafe extern "win64" fn mpw_to_byte(src: *const u16, dst: *mut u8) -> i32 {
    if src.is_null() || dst.is_null() {
        return 0;
    }
    WideCharToMultiByte(0, 0, src, -1, dst, 260, ptr::null(), ptr::null_mut())
}

pub(super) unsafe extern "win64" fn mpw_to_wide(src: *const u8, dst: *mut u16) -> i32 {
    if src.is_null() || dst.is_null() {
        return 0;
    }
    MultiByteToWideChar(0, 0, src, -1, dst, 260)
}

// ---------------------------------------------------------------------------
// Export table (all exports in `EXTRA_EXPORTS` — zero duplicates with build.rs)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[Export] = &[
    // 29 direct `msvcp140` pub function forwards
    Export { name: "_Mtx_init_in_situ", ptr: Ptr(msvcp140::_Mtx_init_in_situ as *const ()) },
    Export { name: "_Mtx_destroy_in_situ", ptr: Ptr(msvcp140::_Mtx_destroy_in_situ as *const ()) },
    Export { name: "_Mtx_current_owns", ptr: Ptr(msvcp140::_Mtx_current_owns as *const ()) },
    Export { name: "_Mtx_lock", ptr: Ptr(msvcp140::_Mtx_lock as *const ()) },
    Export { name: "_Mtx_trylock", ptr: Ptr(msvcp140::_Mtx_trylock as *const ()) },
    Export { name: "_Mtx_unlock", ptr: Ptr(msvcp140::_Mtx_unlock as *const ()) },
    Export { name: "_Cnd_init_in_situ", ptr: Ptr(msvcp140::_Cnd_init_in_situ as *const ()) },
    Export { name: "_Cnd_destroy_in_situ", ptr: Ptr(msvcp140::_Cnd_destroy_in_situ as *const ()) },
    Export { name: "_Cnd_signal", ptr: Ptr(msvcp140::_Cnd_signal as *const ()) },
    Export { name: "_Cnd_broadcast", ptr: Ptr(msvcp140::_Cnd_broadcast as *const ()) },
    Export { name: "_Cnd_wait", ptr: Ptr(msvcp140::_Cnd_wait as *const ()) },
    Export { name: "_Cnd_timedwait", ptr: Ptr(msvcp140::_Cnd_timedwait as *const ()) },
    Export { name: "_Cnd_register_at_thread_exit", ptr: Ptr(msvcp140::_Cnd_register_at_thread_exit as *const ()) },
    Export { name: "_Cnd_unregister_at_thread_exit", ptr: Ptr(msvcp140::_Cnd_unregister_at_thread_exit as *const ()) },
    Export { name: "_Cnd_do_broadcast_at_thread_exit", ptr: Ptr(msvcp140::_Cnd_do_broadcast_at_thread_exit as *const ()) },
    Export { name: "_Thrd_id", ptr: Ptr(msvcp140::_Thrd_id as *const ()) },
    Export { name: "_Thrd_join", ptr: Ptr(msvcp140::_Thrd_join as *const ()) },
    Export { name: "_Thrd_detach", ptr: Ptr(msvcp140::_Thrd_detach as *const ()) },
    Export { name: "_Thrd_yield", ptr: Ptr(msvcp140::_Thrd_yield as *const ()) },
    Export { name: "_Thrd_hardware_concurrency", ptr: Ptr(msvcp140::_Thrd_hardware_concurrency as *const ()) },
    Export { name: "_Lock_shared_ptr_spin_lock", ptr: Ptr(msvcp140::_Lock_shared_ptr_spin_lock as *const ()) },
    Export { name: "_Unlock_shared_ptr_spin_lock", ptr: Ptr(msvcp140::_Unlock_shared_ptr_spin_lock as *const ()) },
    Export { name: "_Thrd_sleep", ptr: Ptr(msvcp140::_Thrd_sleep as *const ()) },
    Export { name: "_Mbrtowc", ptr: Ptr(msvcp140::_Mbrtowc as *const ()) },
    Export { name: "_Query_perf_counter", ptr: Ptr(msvcp140::_Query_perf_counter as *const ()) },
    Export { name: "_Query_perf_frequency", ptr: Ptr(msvcp140::_Query_perf_frequency as *const ()) },
    Export { name: "_Xtime_get_ticks", ptr: Ptr(msvcp140::_Xtime_get_ticks as *const ()) },
    Export { name: "_Strcoll", ptr: Ptr(msvcp140::_Strcoll as *const ()) },
    Export { name: "_Strxfrm", ptr: Ptr(msvcp140::_Strxfrm as *const ()) },

    // 12 direct `msvcp140` pub static data exports + 10 standard streams
    Export { name: "?_Id_cnt@id@locale@std@@0HA", ptr: Ptr(&msvcp140::LOCALE_ID_CNT as *const _ as *const ()) },
    Export { name: "?_Raise_handler@std@@3P6AXAEBVexception@stdext@@@ZEA", ptr: Ptr(&msvcp140::RAISE_HANDLER as *const _ as *const ()) },
    Export { name: "?cerr@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A", ptr: Ptr(msvcp140::CERR.get().cast()) },
    Export { name: "?cout@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A", ptr: Ptr(msvcp140::COUT.get().cast()) },
    Export { name: "?cin@std@@3V?$basic_istream@DU?$char_traits@D@std@@@1@A", ptr: Ptr(STD_CIN.get().cast()) },
    Export { name: "?clog@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A", ptr: Ptr(STD_CLOG.get().cast()) },
    Export { name: "?wcin@std@@3V?$basic_istream@_WU?$char_traits@_W@std@@@1@A", ptr: Ptr(STD_WCIN.get().cast()) },
    Export { name: "?wcin@std@@3V?$basic_istream@GU?$char_traits@G@std@@@1@A", ptr: Ptr(msvcp140::standard::object(140, msvcp140::locale::Kind::Short, 0).cast()) },
    Export { name: "?wcout@std@@3V?$basic_ostream@_WU?$char_traits@_W@std@@@1@A", ptr: Ptr(STD_WCOUT.get().cast()) },
    Export { name: "?wcout@std@@3V?$basic_ostream@GU?$char_traits@G@std@@@1@A", ptr: Ptr(msvcp140::standard::object(140, msvcp140::locale::Kind::Short, 1).cast()) },
    Export { name: "?wcerr@std@@3V?$basic_ostream@_WU?$char_traits@_W@std@@@1@A", ptr: Ptr(STD_WCERR.get().cast()) },
    Export { name: "?wcerr@std@@3V?$basic_ostream@GU?$char_traits@G@std@@@1@A", ptr: Ptr(msvcp140::standard::object(140, msvcp140::locale::Kind::Short, 2).cast()) },
    Export { name: "?wclog@std@@3V?$basic_ostream@_WU?$char_traits@_W@std@@@1@A", ptr: Ptr(STD_WCLOG.get().cast()) },
    Export { name: "?wclog@std@@3V?$basic_ostream@GU?$char_traits@G@std@@@1@A", ptr: Ptr(msvcp140::standard::object(140, msvcp140::locale::Kind::Short, 3).cast()) },
    Export { name: "?id@?$codecvt@DDU_Mbstatet@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_CODECVT_D as *const _ as *const ()) },
    Export { name: "?id@?$codecvt@_WDU_Mbstatet@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_CODECVT_W as *const _ as *const ()) },
    Export { name: "?id@?$collate@D@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_COLLATE_D as *const _ as *const ()) },
    Export { name: "?id@?$ctype@D@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_CTYPE_D as *const _ as *const ()) },
    Export { name: "?id@?$ctype@_W@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_CTYPE_W as *const _ as *const ()) },
    Export { name: "?id@?$numpunct@D@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_NUMPUNCT_D as *const _ as *const ()) },
    Export { name: "?id@?$numpunct@_W@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_NUMPUNCT_W as *const _ as *const ()) },
    Export { name: "?id@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_TIME_PUT_D as *const _ as *const ()) },

    // The MSVCP140 bridges own both the Win64 slot order and FP widths.
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@M@Z", ptr: Ptr(crate::bridge_entry!(ostream_shl_f32)) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@N@Z", ptr: Ptr(crate::bridge_entry!(ostream_shl_f64)) },
    Export { name: "_FExp", ptr: Ptr(crate::bridge_entry!(fexp_impl)) },

    // 89 additional `msvcp_win` unmangled C/math/locale/threading/filesystem exports
    Export { name: "_Mtx_init", ptr: Ptr(mpw_mtx_init as *const ()) },
    Export { name: "_Mtx_destroy", ptr: Ptr(mpw_mtx_destroy as *const ()) },
    Export { name: "_Mtx_clear_owner", ptr: Ptr(msvcp140::mtx_clear_owner as *const ()) },
    Export { name: "_Mtx_reset_owner", ptr: Ptr(msvcp140::mtx_reset_owner as *const ()) },
    Export { name: "_Mtx_getconcrtcs", ptr: Ptr(mpw_mtx_getconcrtcs as *const ()) },
    Export { name: "_Cnd_init", ptr: Ptr(mpw_cnd_init as *const ()) },
    Export { name: "_Cnd_destroy", ptr: Ptr(mpw_cnd_destroy as *const ()) },
    Export { name: "_Thrd_current", ptr: Ptr(mpw_thrd_current as *const ()) },
    Export { name: "_Thrd_equal", ptr: Ptr(mpw_thrd_equal as *const ()) },
    Export { name: "_Thrd_create", ptr: Ptr(mpw_thrd_create as *const ()) },
    Export { name: "_Thrd_start", ptr: Ptr(mpw_thrd_start as *const ()) },
    Export { name: "xtime_get", ptr: Ptr(mpw_xtime_get as *const ()) },
    Export { name: "_Xtime_diff_to_millis", ptr: Ptr(mpw_xtime_diff_to_millis as *const ()) },
    Export { name: "_Xtime_diff_to_millis2", ptr: Ptr(mpw_xtime_diff_to_millis2 as *const ()) },
    Export { name: "_Getctype", ptr: Ptr(mpw_getctype as *const ()) },
    Export { name: "_Getcvt", ptr: Ptr(mpw_getcvt as *const ()) },
    Export { name: "_Getcoll", ptr: Ptr(mpw_getcoll as *const ()) },
    Export { name: "_Getdateorder", ptr: Ptr(mpw_getdateorder as *const ()) },
    Export { name: "_Getwctype", ptr: Ptr(mpw_getwctype as *const ()) },
    Export { name: "_Getwctypes", ptr: Ptr(mpw_getwctypes as *const ()) },
    Export { name: "_Tolower", ptr: Ptr(mpw_tolower as *const ()) },
    Export { name: "_Toupper", ptr: Ptr(mpw_toupper as *const ()) },
    Export { name: "_Towlower", ptr: Ptr(mpw_towlower as *const ()) },
    Export { name: "_Towupper", ptr: Ptr(mpw_towupper as *const ()) },
    Export { name: "_Wcrtomb", ptr: Ptr(mpw_wcrtomb as *const ()) },
    Export { name: "_Wcscoll", ptr: Ptr(mpw_wcscoll as *const ()) },
    Export { name: "_Wcsxfrm", ptr: Ptr(mpw_wcsxfrm as *const ()) },
    Export { name: "__crtCompareStringA", ptr: Ptr(mpw_crt_compare_string_a as *const ()) },
    Export { name: "__crtCompareStringW", ptr: Ptr(mpw_crt_compare_string_w as *const ()) },
    Export { name: "__crtLCMapStringA", ptr: Ptr(mpw_crt_lcmap_string_a as *const ()) },
    Export { name: "__crtLCMapStringW", ptr: Ptr(mpw_crt_lcmap_string_w as *const ()) },
    Export { name: "_Denorm", ptr: Ptr(&CONST_DENORM as *const _ as *const ()) },
    Export { name: "_Hugeval", ptr: Ptr(&CONST_HUGEVAL as *const _ as *const ()) },
    Export { name: "_Inf", ptr: Ptr(&CONST_INF as *const _ as *const ()) },
    Export { name: "_Nan", ptr: Ptr(&CONST_NAN as *const _ as *const ()) },
    Export { name: "_Snan", ptr: Ptr(&CONST_SNAN as *const _ as *const ()) },
    Export { name: "_FDenorm", ptr: Ptr(&CONST_FDENORM as *const _ as *const ()) },
    Export { name: "_FInf", ptr: Ptr(&CONST_FINF as *const _ as *const ()) },
    Export { name: "_FNan", ptr: Ptr(&CONST_FNAN as *const _ as *const ()) },
    Export { name: "_FSnan", ptr: Ptr(&CONST_FSNAN as *const _ as *const ()) },
    Export { name: "_LDenorm", ptr: Ptr(&CONST_DENORM as *const _ as *const ()) },
    Export { name: "_LInf", ptr: Ptr(&CONST_INF as *const _ as *const ()) },
    Export { name: "_LNan", ptr: Ptr(&CONST_NAN as *const _ as *const ()) },
    Export { name: "_LSnan", ptr: Ptr(&CONST_SNAN as *const _ as *const ()) },
    Export { name: "_Exp", ptr: Ptr(crate::bridge_entry!(mpw_exp)) },
    Export { name: "_Cosh", ptr: Ptr(crate::bridge_entry!(mpw_cosh)) },
    Export { name: "_Sinh", ptr: Ptr(crate::bridge_entry!(mpw_sinh)) },
    Export { name: "_FCosh", ptr: Ptr(crate::bridge_entry!(mpw_fcosh)) },
    Export { name: "_FSinh", ptr: Ptr(crate::bridge_entry!(mpw_fsinh)) },
    Export { name: "_LCosh", ptr: Ptr(crate::bridge_entry!(mpw_cosh)) },
    Export { name: "_LSinh", ptr: Ptr(crate::bridge_entry!(mpw_sinh)) },
    Export { name: "_Dtest", ptr: Ptr(mpw_dtest as *const ()) },
    Export { name: "_FDtest", ptr: Ptr(mpw_fdtest as *const ()) },
    Export { name: "_LDtest", ptr: Ptr(mpw_dtest as *const ()) },
    Export { name: "_Stod", ptr: Ptr(crate::bridge_entry!(mpw_stod)) },
    Export { name: "_Stodx", ptr: Ptr(crate::bridge_entry!(mpw_stodx)) },
    Export { name: "_Stof", ptr: Ptr(crate::bridge_entry!(mpw_stof)) },
    Export { name: "_Stofx", ptr: Ptr(crate::bridge_entry!(mpw_stofx)) },
    Export { name: "_Stold", ptr: Ptr(crate::bridge_entry!(mpw_stod)) },
    Export { name: "_Stoldx", ptr: Ptr(crate::bridge_entry!(mpw_stodx)) },
    Export { name: "_Stolx", ptr: Ptr(mpw_stolx as *const ()) },
    Export { name: "_Stoul", ptr: Ptr(mpw_stoul as *const ()) },
    Export { name: "_Stoulx", ptr: Ptr(mpw_stoulx as *const ()) },
    Export { name: "_Stoll", ptr: Ptr(mpw_stoll as *const ()) },
    Export { name: "_Stollx", ptr: Ptr(mpw_stollx as *const ()) },
    Export { name: "_Stoull", ptr: Ptr(mpw_stoull as *const ()) },
    Export { name: "_Stoullx", ptr: Ptr(mpw_stoullx as *const ()) },
    Export { name: "_Stat", ptr: Ptr(msvcp140::filesystem::stat::<u16, false> as *const ()) },
    Export { name: "_Lstat", ptr: Ptr(msvcp140::filesystem::stat::<u16, false> as *const ()) },
    Export { name: "_Current_get", ptr: Ptr(msvcp140::filesystem::current_get as *const ()) },
    Export { name: "_Current_set", ptr: Ptr(msvcp140::filesystem::current_set::<u16> as *const ()) },
    Export { name: "_Temp_get", ptr: Ptr(msvcp140::filesystem::temp_get as *const ()) },
    Export { name: "_File_size", ptr: Ptr(msvcp140::filesystem::file_size::<u16, false> as *const ()) },
    Export { name: "_Make_dir", ptr: Ptr(msvcp140::filesystem::make_dir::<u16> as *const ()) },
    Export { name: "_Remove_dir", ptr: Ptr(msvcp140::filesystem::remove_dir::<u16> as *const ()) },
    Export { name: "_Unlink", ptr: Ptr(msvcp140::filesystem::unlink::<u16> as *const ()) },
    Export { name: "_Rename", ptr: Ptr(msvcp140::filesystem::rename::<u16> as *const ()) },
    Export { name: "_Copy_file", ptr: Ptr(msvcp140::filesystem::copy_file as *const ()) },
    Export { name: "_Resize", ptr: Ptr(msvcp140::filesystem::resize as *const ()) },
    Export { name: "_Last_write_time", ptr: Ptr(msvcp140::filesystem::last_write_time::<u16, false> as *const ()) },
    Export { name: "_Set_last_write_time", ptr: Ptr(msvcp140::filesystem::set_last_write_time as *const ()) },
    Export { name: "_Equivalent", ptr: Ptr(msvcp140::filesystem::equivalent::<u16, false> as *const ()) },
    Export { name: "_Link", ptr: Ptr(msvcp140::filesystem::link::<u16> as *const ()) },
    Export { name: "_Symlink", ptr: Ptr(msvcp140::filesystem::symlink::<u16> as *const ()) },
    Export { name: "_Open_dir", ptr: Ptr(msvcp140::filesystem::open_dir::<u16, false> as *const ()) },
    Export { name: "_Read_dir", ptr: Ptr(msvcp140::filesystem::read_dir::<u16, false> as *const ()) },
    Export { name: "_Close_dir", ptr: Ptr(msvcp140::filesystem::close_dir as *const ()) },
    Export { name: "_To_byte", ptr: Ptr(mpw_to_byte as *const ()) },
    Export { name: "_To_wide", ptr: Ptr(mpw_to_wide as *const ()) },

    // Direct C++ method forwards from Wine 12 dlls/msvcp_win/msvcp_win.spec
    Export { name: "??0?$basic_ios@DU?$char_traits@D@std@@@std@@IEAA@XZ", ptr: Ptr(msvcp140::ios_ctor as *const ()) },
    Export { name: "??0?$basic_ios@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z", ptr: Ptr(msvcp140::ios_ctor_sb as *const ()) },
    Export { name: "??0?$basic_ios@_WU?$char_traits@_W@std@@@std@@IEAA@XZ", ptr: Ptr(msvcp140::ios_w_ctor as *const ()) },
    Export { name: "??0?$basic_iostream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z", ptr: Ptr(msvcp140::iostream_ctor as *const ()) },
    Export { name: "??0?$basic_iostream@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@@Z", ptr: Ptr(msvcp140::iostream_w_ctor as *const ()) },
    Export { name: "??0?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N@Z", ptr: Ptr(msvcp140::istream_ctor as *const ()) },
    Export { name: "??0?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N@Z", ptr: Ptr(msvcp140::ostream_ctor as *const ()) },
    Export { name: "??0?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAA@XZ", ptr: Ptr(msvcp140::streambuf_ctor as *const ()) },
    Export { name: "??0?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAA@XZ", ptr: Ptr(msvcp140::streambuf_w_ctor as *const ()) },
    Export { name: "??0?$codecvt@_UDU_Mbstatet@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::codecvt::codecvt_u32_ctor as *const ()) },
    Export { name: "??0?$codecvt@_WDU_Mbstatet@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::codecvt::codecvt_w_ctor as *const ()) },
    Export { name: "??0_Locinfo@std@@QEAA@HPEBD@Z", ptr: Ptr(msvcp140::locinfo_ctor_cat as *const ()) },
    Export { name: "??0_Locinfo@std@@QEAA@PEBD@Z", ptr: Ptr(msvcp140::locinfo_ctor as *const ()) },
    Export { name: "??0_Lockit@std@@QEAA@H@Z", ptr: Ptr(msvcp140::locks::ctor as *const ()) },
    Export { name: "??0facet@locale@std@@IEAA@_K@Z", ptr: Ptr(msvcp140::facet_ctor as *const ()) },
    Export { name: "??0task_continuation_context@Concurrency@@AEAA@XZ", ptr: Ptr(msvcp140::task_continuation_context_ctor as *const ()) },
    Export { name: "??1?$basic_ios@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::ios_dtor as *const ()) },
    Export { name: "??1?$basic_ios@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::ios_w_dtor as *const ()) },
    Export { name: "??1?$basic_iostream@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::iostream_dtor as *const ()) },
    Export { name: "??1?$basic_iostream@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::iostream_dtor as *const ()) },
    Export { name: "??1?$basic_istream@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::istream_dtor as *const ()) },
    Export { name: "??1?$basic_ostream@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::ostream_dtor as *const ()) },
    Export { name: "??1?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::streambuf_dtor as *const ()) },
    Export { name: "??1?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::streambuf_w_dtor as *const ()) },
    Export { name: "??1?$codecvt@_UDU_Mbstatet@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::facet_dtor as *const ()) },
    Export { name: "??1?$codecvt@_WDU_Mbstatet@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::facet_dtor as *const ()) },
    Export { name: "??1_Locinfo@std@@QEAA@XZ", ptr: Ptr(msvcp140::locinfo_dtor as *const ()) },
    Export { name: "??1_Lockit@std@@QEAA@XZ", ptr: Ptr(msvcp140::locks::dtor as *const ()) },
    Export { name: "??1facet@locale@std@@MEAA@XZ", ptr: Ptr(msvcp140::facet_dtor as *const ()) },
    Export { name: "??4?$_Yarn@D@std@@QEAAAEAV01@PEBD@Z", ptr: Ptr(msvcp140::yarn_assign as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@F@Z", ptr: Ptr(msvcp140::ostream_shl_i16 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@G@Z", ptr: Ptr(msvcp140::ostream_shl_u16 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@H@Z", ptr: Ptr(msvcp140::ostream_shl_i32 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@I@Z", ptr: Ptr(msvcp140::ostream_shl_u32 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@J@Z", ptr: Ptr(msvcp140::ostream_shl_i32 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@K@Z", ptr: Ptr(msvcp140::ostream_shl_u32 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(msvcp140::ostream_shl_manip as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(msvcp140::ostream_shl_ios_base_manip as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@PEBX@Z", ptr: Ptr(msvcp140::ostream_shl_ptr as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@_J@Z", ptr: Ptr(msvcp140::ostream_shl_i64 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@_K@Z", ptr: Ptr(msvcp140::ostream_shl_u64 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@_N@Z", ptr: Ptr(msvcp140::ostream_shl_bool as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@I@Z", ptr: Ptr(msvcp140::ostream_w_shl_u32 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(msvcp140::ostream_shl_ios_base_manip as *const ()) },
    Export { name: "??Bid@locale@std@@QEAA_KXZ", ptr: Ptr(msvcp140::locale_id_operator_usize as *const ()) },
    Export { name: "??Bios_base@std@@QEBA_NXZ", ptr: Ptr(msvcp140::ios_base_bool as *const ()) },
    Export { name: "?GetCurrentThreadId@platform@details@Concurrency@@YAJXZ", ptr: Ptr(msvcp140::concurrency_get_current_thread_id as *const ()) },
    Export { name: "?ReportUnhandledError@_ExceptionHolder@details@Concurrency@@AEAAXXZ", ptr: Ptr(msvcp140::report_unhandled_error as *const ()) },
    Export { name: "?_Addfac@_Locimp@locale@std@@AEAAXPEAVfacet@23@_K@Z", ptr: Ptr(msvcp140::locimp_addfac as *const ()) },
    Export { name: "?_CallInContext@_ContextCallback@details@Concurrency@@QEBAXV?$function@$$A6AXXZ@std@@_N@Z", ptr: Ptr(msvcp140::call_in_context as *const ()) },
    Export { name: "?_Capture@_ContextCallback@details@Concurrency@@AEAAXXZ", ptr: Ptr(msvcp140::desktop_context as *const ()) },
    Export { name: "?_Decref@facet@locale@std@@UEAAPEAV_Facet_base@3@XZ", ptr: Ptr(msvcp140::facet_decref as *const ()) },
    Export { name: "?_Execute_once@std@@YAHAEAUonce_flag@1@P6AHPEAX1PEAPEAX@Z1@Z", ptr: Ptr(msvcp140::execute_once as *const ()) },
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEBDHH@Z", ptr: Ptr(msvcp140::fiopen::narrow as *const ()) },
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEB_WHH@Z", ptr: Ptr(msvcp140::fiopen::wide as *const ()) },
    Export { name: "?_Getcat@?$codecvt@DDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::codecvt::codecvt_d_getcat as *const ()) },
    Export { name: "?_Getcat@?$codecvt@_WDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::codecvt::codecvt_w_getcat as *const ()) },
    Export { name: "?_Getcat@?$ctype@D@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::ctype::char_getcat as *const ()) },
    Export { name: "?_Getcat@?$ctype@_W@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::ctype::wide_getcat as *const ()) },
    Export { name: "?_Getcat@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::locale::time_put::char_getcat as *const ()) },
    Export { name: "?_Getcoll@_Locinfo@std@@QEBA?AU_Collvec@@XZ", ptr: Ptr(msvcp140::locinfo_getcoll as *const ()) },
    Export { name: "?_Getcvt@_Locinfo@std@@QEBA?AU_Cvtvec@@XZ", ptr: Ptr(msvcp140::locinfo_getcvt as *const ()) },
    Export { name: "?_Getfalse@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(msvcp140::locinfo_getfalse as *const ()) },
    Export { name: "?_Getgloballocale@locale@std@@CAPEAV_Locimp@12@XZ", ptr: Ptr(msvcp140::locale_getgloballocale as *const ()) },
    Export { name: "?_Getlconv@_Locinfo@std@@QEBAPEBUlconv@@XZ", ptr: Ptr(msvcp140::locinfo_getlconv as *const ()) },
    Export { name: "?_Getname@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(msvcp140::locinfo_getname as *const ()) },
    Export { name: "?_Gettrue@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(msvcp140::locinfo_gettrue as *const ()) },
    Export { name: "?_Gnavail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBA_JXZ", ptr: Ptr(msvcp140::streambuf_gnavail as *const ()) },
    Export { name: "?_Gndec@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", ptr: Ptr(msvcp140::streambuf_gndec as *const ()) },
    Export { name: "?_Gninc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", ptr: Ptr(msvcp140::streambuf_gninc as *const ()) },
    Export { name: "?_Incref@facet@locale@std@@UEAAXXZ", ptr: Ptr(msvcp140::facet_incref as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAPEAD0PEAH001@Z", ptr: Ptr(msvcp140::streambuf_init_ptrs as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXXZ", ptr: Ptr(msvcp140::streambuf_init_empty as *const ()) },
    Export { name: "?_Init@locale@std@@CAPEAV_Locimp@12@_N@Z", ptr: Ptr(msvcp140::locale_init as *const ()) },
    Export { name: "?_Ipfx@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA_N_N@Z", ptr: Ptr(msvcp140::istream_ipfx as *const ()) },
    Export { name: "?_IsCurrentOriginSTA@_ContextCallback@details@Concurrency@@CA_NXZ", ptr: Ptr(msvcp140::is_current_origin_sta as *const ()) },
    Export { name: "?_Locimp_Addfac@_Locimp@locale@std@@CAXPEAV123@PEAVfacet@23@_K@Z", ptr: Ptr(msvcp140::locimp_addfac as *const ()) },
    Export { name: "?_Lock@?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAAXXZ", ptr: Ptr(msvcp140::streambuf_lock as *const ()) },
    Export { name: "?_Lock@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@UEAAXXZ", ptr: Ptr(msvcp140::streambuf_w_lock as *const ()) },
    Export { name: "?_LogCancelTask@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(msvcp140::desktop_task_event as *const ()) },
    Export { name: "?_LogScheduleTask@_TaskEventLogger@details@Concurrency@@QEAAX_N@Z", ptr: Ptr(msvcp140::desktop_task_schedule as *const ()) },
    Export { name: "?_LogTaskCompleted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(msvcp140::desktop_task_event as *const ()) },
    Export { name: "?_LogTaskExecutionCompleted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(msvcp140::desktop_task_event as *const ()) },
    Export { name: "?_LogWorkItemCompleted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(msvcp140::desktop_task_event as *const ()) },
    Export { name: "?_LogWorkItemStarted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(msvcp140::desktop_task_event as *const ()) },
    Export { name: "?_Makeloc@_Locimp@locale@std@@CAPEAV123@AEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(msvcp140::locimp_makeloc as *const ()) },
    Export { name: "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@AEBV123@@Z", ptr: Ptr(msvcp140::locimp_new as *const ()) },
    Export { name: "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@_N@Z", ptr: Ptr(msvcp140::locimp_new_bool as *const ()) },
    Export { name: "?_Osfx@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::ostream_osfx as *const ()) },
    Export { name: "?_Osfx@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::ostream_w_osfx as *const ()) },
    Export { name: "?_Pnavail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBA_JXZ", ptr: Ptr(msvcp140::streambuf_pnavail as *const ()) },
    Export { name: "?_Pninc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", ptr: Ptr(msvcp140::streambuf_pninc as *const ()) },
    Export { name: "?_Pninc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAPEA_WXZ", ptr: Ptr(msvcp140::streambuf_w_pninc as *const ()) },
    Export { name: "?_Random_device@std@@YAIXZ", ptr: Ptr(msvcp140::std_random_device as *const ()) },
    Export { name: "?_Release_chore@details@Concurrency@@YAXPEAU_Threadpool_chore@12@@Z", ptr: Ptr(msvcp140::release_chore as *const ()) },
    Export { name: "?_Reset@_ContextCallback@details@Concurrency@@AEAAXXZ", ptr: Ptr(msvcp140::desktop_context as *const ()) },
    Export { name: "?_Rethrow_future_exception@std@@YAXVexception_ptr@1@@Z", ptr: Ptr(msvcp140::exception_ptr_rethrow as *const ()) },
    Export { name: "?_Schedule_chore@details@Concurrency@@YAHPEAU_Threadpool_chore@12@@Z", ptr: Ptr(msvcp140::schedule_chore as *const ()) },
    Export { name: "?_Syserror_map@std@@YAPEBDH@Z", ptr: Ptr(msvcp140::syserror_map as *const ()) },
    Export { name: "?_Throw_C_error@std@@YAXH@Z", ptr: Ptr(msvcp140::throw_c_error as *const ()) },
    Export { name: "?_Throw_future_error@std@@YAXAEBVerror_code@1@@Z", ptr: Ptr(msvcp140::throw_future_error as *const ()) },
    Export { name: "?_Unlock@?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAAXXZ", ptr: Ptr(msvcp140::streambuf_unlock as *const ()) },
    Export { name: "?_Unlock@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@UEAAXXZ", ptr: Ptr(msvcp140::streambuf_w_unlock as *const ()) },
    Export { name: "?_W_Getdays@_Locinfo@std@@QEBAPEBGXZ", ptr: Ptr(msvcp140::locinfo_w_getdays as *const ()) },
    Export { name: "?_W_Getmonths@_Locinfo@std@@QEBAPEBGXZ", ptr: Ptr(msvcp140::locinfo_w_getmonths as *const ()) },
    Export { name: "?_Winerror_map@std@@YAHH@Z", ptr: Ptr(msvcp140::winerror_map as *const ()) },
    Export { name: "?_XGetLastError@std@@YAXXZ", ptr: Ptr(msvcp140::xget_last_error as *const ()) },
    Export { name: "?_Xbad_alloc@std@@YAXXZ", ptr: Ptr(msvcp140::xbad_alloc as *const ()) },
    Export { name: "?_Xbad_function_call@std@@YAXXZ", ptr: Ptr(msvcp140::xbad_function_call as *const ()) },
    Export { name: "?_Xinvalid_argument@std@@YAXPEBD@Z", ptr: Ptr(msvcp140::xinvalid_argument as *const ()) },
    Export { name: "?_Xlength_error@std@@YAXPEBD@Z", ptr: Ptr(msvcp140::xlength_error as *const ()) },
    Export { name: "?_Xout_of_range@std@@YAXPEBD@Z", ptr: Ptr(msvcp140::xout_of_range as *const ()) },
    Export { name: "?_Xregex_error@std@@YAXW4error_type@regex_constants@1@@Z", ptr: Ptr(msvcp140::xregex_error as *const ()) },
    Export { name: "?_Xruntime_error@std@@YAXPEBD@Z", ptr: Ptr(msvcp140::xruntime_error as *const ()) },
    Export { name: "?__ExceptionPtrAssign@@YAXPEAXPEBX@Z", ptr: Ptr(msvcp140::exception_ptr_assign as *const ()) },
    Export { name: "?__ExceptionPtrCopy@@YAXPEAXPEBX@Z", ptr: Ptr(msvcp140::exception_ptr_copy as *const ()) },
    Export { name: "?__ExceptionPtrCopyException@@YAXPEAXPEBX1@Z", ptr: Ptr(msvcp140::exception_ptr_copy_exception as *const ()) },
    Export { name: "?__ExceptionPtrCreate@@YAXPEAX@Z", ptr: Ptr(msvcp140::exception_ptr_create as *const ()) },
    Export { name: "?__ExceptionPtrCurrentException@@YAXPEAX@Z", ptr: Ptr(msvcp140::exception_ptr_current_exception as *const ()) },
    Export { name: "?__ExceptionPtrDestroy@@YAXPEAX@Z", ptr: Ptr(msvcp140::exception_ptr_destroy as *const ()) },
    Export { name: "?__ExceptionPtrRethrow@@YAXPEBX@Z", ptr: Ptr(msvcp140::exception_ptr_rethrow as *const ()) },
    Export { name: "?__ExceptionPtrToBool@@YA_NPEBX@Z", ptr: Ptr(msvcp140::exception_ptr_to_bool as *const ()) },
    Export { name: "?always_noconv@codecvt_base@std@@QEBA_NXZ", ptr: Ptr(msvcp140::codecvt::codecvt_always_noconv as *const ()) },
    Export { name: "?c_str@?$_Yarn@D@std@@QEBAPEBDXZ", ptr: Ptr(msvcp140::yarn_c_str as *const ()) },
    Export { name: "?clear@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXH_N@Z", ptr: Ptr(msvcp140::ios_clear as *const ()) },
    Export { name: "?copyfmt@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAAEAV12@AEBV12@@Z", ptr: Ptr(msvcp140::ios_copyfmt as *const ()) },
    Export { name: "?eback@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(msvcp140::streambuf_eback as *const ()) },
    Export { name: "?eback@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(msvcp140::streambuf_w_eback as *const ()) },
    Export { name: "?egptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(msvcp140::streambuf_egptr as *const ()) },
    Export { name: "?egptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(msvcp140::streambuf_w_egptr as *const ()) },
    Export { name: "?epptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(msvcp140::streambuf_epptr as *const ()) },
    Export { name: "?epptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(msvcp140::streambuf_w_epptr as *const ()) },
    Export { name: "?fill@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAADD@Z", ptr: Ptr(msvcp140::ios_fill_set as *const ()) },
    Export { name: "?fill@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADXZ", ptr: Ptr(msvcp140::ios_fill_get as *const ()) },
    Export { name: "?fill@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAA_W_W@Z", ptr: Ptr(msvcp140::ios_w_fill_set as *const ()) },
    Export { name: "?fill@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBA_WXZ", ptr: Ptr(msvcp140::ios_w_fill_get as *const ()) },
    Export { name: "?flags@ios_base@std@@QEBAHXZ", ptr: Ptr(msvcp140::ios_base_flags as *const ()) },
    Export { name: "?flush@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(msvcp140::ostream_flush as *const ()) },
    Export { name: "?flush@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(msvcp140::ostream_w_flush as *const ()) },
    Export { name: "?gbump@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXH@Z", ptr: Ptr(msvcp140::streambuf_gbump as *const ()) },
    Export { name: "?gbump@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXH@Z", ptr: Ptr(msvcp140::streambuf_w_gbump as *const ()) },
    Export { name: "?getloc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEBA?AVlocale@2@XZ", ptr: Ptr(msvcp140::streambuf::getloc as *const ()) },
    Export { name: "?getloc@ios_base@std@@QEBA?AVlocale@2@XZ", ptr: Ptr(msvcp140::ios::base_getloc as *const ()) },
    Export { name: "?good@ios_base@std@@QEBA_NXZ", ptr: Ptr(msvcp140::ios_good as *const ()) },
    Export { name: "?gptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(msvcp140::streambuf_gptr as *const ()) },
    Export { name: "?gptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(msvcp140::streambuf_w_gptr as *const ()) },
    Export { name: "?imbue@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAXAEBVlocale@2@@Z", ptr: Ptr(msvcp140::streambuf_imbue as *const ()) },
    Export { name: "?imbue@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAXAEBVlocale@2@@Z", ptr: Ptr(msvcp140::streambuf_w_imbue as *const ()) },
    Export { name: "?in@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::codecvt_d_in as *const ()) },
    Export { name: "?in@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_U3AEAPEA_U@Z", ptr: Ptr(msvcp140::codecvt::codecvt_u32_in as *const ()) },
    Export { name: "?in@?$codecvt@_WDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_W3AEAPEA_W@Z", ptr: Ptr(msvcp140::codecvt::codecvt_w_in as *const ()) },
    Export { name: "?init@?$basic_ios@DU?$char_traits@D@std@@@std@@IEAAXPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@_N@Z", ptr: Ptr(msvcp140::ios_init_export as *const ()) },
    Export { name: "?out@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::codecvt_d_out as *const ()) },
    Export { name: "?out@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEB_U1AEAPEB_UPEAD3AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::codecvt_u32_out as *const ()) },
    Export { name: "?out@?$codecvt@_WDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEB_W1AEAPEB_WPEAD3AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::codecvt_w_out as *const ()) },
    Export { name: "?pbackfail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHH@Z", ptr: Ptr(msvcp140::streambuf_pbackfail as *const ()) },
    Export { name: "?pbase@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(msvcp140::streambuf_pbase as *const ()) },
    Export { name: "?pbase@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(msvcp140::streambuf_w_pbase as *const ()) },
    Export { name: "?pbump@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXH@Z", ptr: Ptr(msvcp140::streambuf_pbump as *const ()) },
    Export { name: "?pptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(msvcp140::streambuf_pptr as *const ()) },
    Export { name: "?pptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(msvcp140::streambuf_w_pptr as *const ()) },
    Export { name: "?put@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@D@Z", ptr: Ptr(msvcp140::ostream_put as *const ()) },
    Export { name: "?put@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBUtm@@PEBD3@Z", ptr: Ptr(msvcp140::locale::time_put::char_range as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@PEAV32@@Z", ptr: Ptr(msvcp140::ios_rdbuf_set as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBAPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@XZ", ptr: Ptr(msvcp140::ios_rdbuf_get as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBAPEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@XZ", ptr: Ptr(msvcp140::ios_w_rdbuf_get as *const ()) },
    Export { name: "?read@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_J@Z", ptr: Ptr(msvcp140::istream_read as *const ()) },
    Export { name: "?sbumpc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(msvcp140::streambuf_sbumpc as *const ()) },
    Export { name: "?seekg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(msvcp140::istream_seekg_pos as *const ()) },
    Export { name: "?seekg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(msvcp140::istream_seekg as *const ()) },
    Export { name: "?seekoff@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(msvcp140::streambuf_seekoff as *const ()) },
    Export { name: "?seekpos@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(msvcp140::streambuf_seekpos as *const ()) },
    Export { name: "?setbuf@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAPEAV12@PEAD_J@Z", ptr: Ptr(msvcp140::streambuf_setbuf as *const ()) },
    Export { name: "?setbuf@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAPEAV12@PEA_W_J@Z", ptr: Ptr(msvcp140::streambuf_w_setbuf as *const ()) },
    Export { name: "?setf@ios_base@std@@QEAAHH@Z", ptr: Ptr(msvcp140::ios_base_setf1 as *const ()) },
    Export { name: "?setf@ios_base@std@@QEAAHHH@Z", ptr: Ptr(msvcp140::ios_base_setf2 as *const ()) },
    Export { name: "?setg@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD00@Z", ptr: Ptr(msvcp140::streambuf_setg as *const ()) },
    Export { name: "?setg@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEA_W00@Z", ptr: Ptr(msvcp140::streambuf_w_setg as *const ()) },
    Export { name: "?setp@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD00@Z", ptr: Ptr(msvcp140::streambuf_setp3 as *const ()) },
    Export { name: "?setp@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD0@Z", ptr: Ptr(msvcp140::streambuf_setp2 as *const ()) },
    Export { name: "?setp@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEA_W00@Z", ptr: Ptr(msvcp140::streambuf_w_setp3 as *const ()) },
    Export { name: "?setp@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEA_W0@Z", ptr: Ptr(msvcp140::streambuf_w_setp2 as *const ()) },
    Export { name: "?setprecision@std@@YA?AU?$_Smanip@_J@1@_J@Z", ptr: Ptr(msvcp140::smanip_setprecision as *const ()) },
    Export { name: "?setstate@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXH_N@Z", ptr: Ptr(msvcp140::ios_setstate as *const ()) },
    Export { name: "?setstate@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXH_N@Z", ptr: Ptr(msvcp140::ios_w_setstate as *const ()) },
    Export { name: "?setw@std@@YA?AU?$_Smanip@_J@1@_J@Z", ptr: Ptr(msvcp140::smanip_setw as *const ()) },
    Export { name: "?sgetc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(msvcp140::streambuf_sgetc as *const ()) },
    Export { name: "?showmanyc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA_JXZ", ptr: Ptr(msvcp140::streambuf_showmanyc as *const ()) },
    Export { name: "?showmanyc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA_JXZ", ptr: Ptr(msvcp140::streambuf_w_showmanyc as *const ()) },
    Export { name: "?snextc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(msvcp140::streambuf_snextc as *const ()) },
    Export { name: "?sputc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHD@Z", ptr: Ptr(msvcp140::streambuf_sputc as *const ()) },
    Export { name: "?sputc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAG_W@Z", ptr: Ptr(msvcp140::streambuf_w_sputc as *const ()) },
    Export { name: "?sputn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA_JPEBD_J@Z", ptr: Ptr(msvcp140::streambuf_sputn as *const ()) },
    Export { name: "?sputn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA_JPEB_W_J@Z", ptr: Ptr(msvcp140::streambuf_w_sputn as *const ()) },
    Export { name: "?swap@?$basic_iostream@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(msvcp140::istream::io_char_swap as *const ()) },
    Export { name: "?swap@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(msvcp140::streambuf::swap as *const ()) },
    Export { name: "?sync@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHXZ", ptr: Ptr(msvcp140::streambuf_sync as *const ()) },
    Export { name: "?sync@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAHXZ", ptr: Ptr(msvcp140::streambuf_w_sync as *const ()) },
    Export { name: "?tellg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(msvcp140::istream_tellg as *const ()) },
    Export { name: "?tellp@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(msvcp140::ostream_tellp as *const ()) },
    Export { name: "?tie@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBAPEAV?$basic_ostream@DU?$char_traits@D@std@@@2@XZ", ptr: Ptr(msvcp140::ios_tie_get as *const ()) },
    Export { name: "?tie@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBAPEAV?$basic_ostream@_WU?$char_traits@_W@std@@@2@XZ", ptr: Ptr(msvcp140::ios_w_tie_get as *const ()) },
    Export { name: "?tolower@?$ctype@D@std@@QEBADD@Z", ptr: Ptr(msvcp140::ctype::char_tolower_ch as *const ()) },
    Export { name: "?tolower@?$ctype@D@std@@QEBAPEBDPEADPEBD@Z", ptr: Ptr(msvcp140::ctype::char_tolower as *const ()) },
    Export { name: "?toupper@?$ctype@_W@std@@QEBAPEB_WPEA_WPEB_W@Z", ptr: Ptr(msvcp140::ctype::wide_toupper as *const ()) },
    Export { name: "?uflow@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHXZ", ptr: Ptr(msvcp140::streambuf_uflow as *const ()) },
    Export { name: "?uflow@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAGXZ", ptr: Ptr(msvcp140::streambuf_w_uflow as *const ()) },
    Export { name: "?uncaught_exception@std@@YA_NXZ", ptr: Ptr(msvcp140::std_uncaught_exception as *const ()) },
    Export { name: "?uncaught_exceptions@std@@YAHXZ", ptr: Ptr(msvcp140::std_uncaught_exceptions as *const ()) },
    Export { name: "?underflow@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHXZ", ptr: Ptr(msvcp140::streambuf_underflow as *const ()) },
    Export { name: "?unshift@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::codecvt_unshift as *const ()) },
    Export { name: "?widen@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADD@Z", ptr: Ptr(msvcp140::ios_widen as *const ()) },
    Export { name: "?widen@?$ctype@_W@std@@QEBA_WD@Z", ptr: Ptr(msvcp140::ctype::wide_widen_ch as *const ()) },
    Export { name: "?width@ios_base@std@@QEAA_J_J@Z", ptr: Ptr(msvcp140::ios_base_width_set as *const ()) },
    Export { name: "?width@ios_base@std@@QEBA_JXZ", ptr: Ptr(msvcp140::ios_base_width_get as *const ()) },
    Export { name: "?write@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEBD_J@Z", ptr: Ptr(msvcp140::ostream_write as *const ()) },
    Export { name: "?xsgetn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA_JPEAD_J@Z", ptr: Ptr(msvcp140::streambuf_xsgetn as *const ()) },
    Export { name: "?xsgetn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA_JPEA_W_J@Z", ptr: Ptr(msvcp140::streambuf_w_xsgetn as *const ()) },
    Export { name: "?xsputn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA_JPEBD_J@Z", ptr: Ptr(msvcp140::streambuf_xsputn as *const ()) },
    Export { name: "?xsputn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA_JPEB_W_J@Z", ptr: Ptr(msvcp140::streambuf_w_xsputn as *const ()) },

    // Recursive locks and stdext::threads
    Export { name: "??0_Init_locks@std@@QEAA@XZ", ptr: Ptr(msvcp140::locks::init_ctor as *const ()) },
    Export { name: "??1_Init_locks@std@@QEAA@XZ", ptr: Ptr(msvcp140::locks::init_release as *const ()) },
    Export { name: "??0_Lockit@std@@QEAA@XZ", ptr: Ptr(msvcp140::locks::default_ctor as *const ()) },
    Export { name: "?_Init_locks_ctor@_Init_locks@std@@CAXPEAV12@@Z", ptr: Ptr(msvcp140::locks::init_acquire as *const ()) },
    Export { name: "?_Init_locks_dtor@_Init_locks@std@@CAXPEAV12@@Z", ptr: Ptr(msvcp140::locks::init_release as *const ()) },
    Export { name: "?_Lockit_ctor@_Lockit@std@@CAXPEAV12@@Z", ptr: Ptr(msvcp140::locks::init_default as *const ()) },
    Export { name: "?_Lockit_ctor@_Lockit@std@@CAXPEAV12@H@Z", ptr: Ptr(msvcp140::locks::init_kind as *const ()) },
    Export { name: "?_Lockit_ctor@_Lockit@std@@SAXH@Z", ptr: Ptr(msvcp140::locks::lock as *const ()) },
    Export { name: "?_Lockit_dtor@_Lockit@std@@CAXPEAV12@@Z", ptr: Ptr(msvcp140::locks::dtor as *const ()) },
    Export { name: "?_Lockit_dtor@_Lockit@std@@SAXH@Z", ptr: Ptr(msvcp140::locks::unlock as *const ()) },
    Export { name: "?_Mtx_delete@threads@stdext@@YAXPEAX@Z", ptr: Ptr(msvcp140::locks::threads_delete as *const ()) },
    Export { name: "?_Mtx_lock@threads@stdext@@YAXPEAX@Z", ptr: Ptr(msvcp140::locks::threads_lock as *const ()) },
    Export { name: "?_Mtx_new@threads@stdext@@YAXAEAPEAX@Z", ptr: Ptr(msvcp140::locks::threads_new as *const ()) },
    Export { name: "?_Mtx_unlock@threads@stdext@@YAXPEAX@Z", ptr: Ptr(msvcp140::locks::threads_unlock as *const ()) },

    // Concurrency and exception pointer helpers
    Export { name: "?GetNextAsyncId@platform@details@Concurrency@@YAIXZ", ptr: Ptr(msvcp140::next_async_id as *const ()) },
    Export { name: "?_Reschedule_chore@details@Concurrency@@YAHPEBU_Threadpool_chore@12@@Z", ptr: Ptr(msvcp140::reschedule_chore as *const ()) },
    Export { name: "?__ExceptionPtrCompare@@YA_NPEBX0@Z", ptr: Ptr(msvcp140::exception_ptr_compare as *const ()) },
    Export { name: "?__ExceptionPtrSwap@@YAXPEAX0@Z", ptr: Ptr(msvcp140::exception_ptr_swap as *const ()) },

    // Basic stream buffers
    Export { name: "??0?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAA@AEBV01@@Z", ptr: Ptr(msvcp140::streambuf::COPY_CTOR as *const ()) },
    Export { name: "??0?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAA@W4_Uninitialized@1@@Z", ptr: Ptr(msvcp140::streambuf::uninitialized as *const ()) },
    Export { name: "??0?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAA@AEBV01@@Z", ptr: Ptr(msvcp140::streambuf::short_copy_ctor as *const ()) },
    Export { name: "??0?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAA@W4_Uninitialized@1@@Z", ptr: Ptr(msvcp140::streambuf::short_uninitialized as *const ()) },
    Export { name: "??0?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAA@XZ", ptr: Ptr(msvcp140::streambuf::short_ctor as *const ()) },
    Export { name: "??0?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAA@AEBV01@@Z", ptr: Ptr(msvcp140::streambuf::w_copy_ctor as *const ()) },
    Export { name: "??0?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAA@W4_Uninitialized@1@@Z", ptr: Ptr(msvcp140::streambuf::w_uninitialized as *const ()) },
    Export { name: "??1?$basic_streambuf@GU?$char_traits@G@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::streambuf::W_DTOR as *const ()) },
    Export { name: "??4?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAAEAV01@AEBV01@@Z", ptr: Ptr(msvcp140::streambuf::COPY_ASSIGN as *const ()) },
    Export { name: "??4?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAAEAV01@AEBV01@@Z", ptr: Ptr(msvcp140::streambuf::w_copy_assign as *const ()) },
    Export { name: "??4?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAAEAV01@AEBV01@@Z", ptr: Ptr(msvcp140::streambuf::w_copy_assign as *const ()) },
    Export { name: "??_7?$basic_streambuf@DU?$char_traits@D@std@@@std@@6B@", ptr: Ptr(msvcp140::streambuf::CHAR_VTABLE as *const ()) },
    Export { name: "??_7?$basic_streambuf@GU?$char_traits@G@std@@@std@@6B@", ptr: Ptr(msvcp140::streambuf::SHORT_VTABLE as *const ()) },
    Export { name: "??_7?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@6B@", ptr: Ptr(msvcp140::streambuf::WCHAR_VTABLE as *const ()) },
    Export { name: "?_Gnavail@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBA_JXZ", ptr: Ptr(msvcp140::streambuf::w_gnavail as *const ()) },
    Export { name: "?_Gnavail@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBA_JXZ", ptr: Ptr(msvcp140::streambuf::w_gnavail as *const ()) },
    Export { name: "?_Gndec@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAPEAGXZ", ptr: Ptr(msvcp140::streambuf::w_gndec as *const ()) },
    Export { name: "?_Gndec@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAPEA_WXZ", ptr: Ptr(msvcp140::streambuf::w_gndec as *const ()) },
    Export { name: "?_Gninc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAPEAGXZ", ptr: Ptr(msvcp140::streambuf::w_gninc as *const ()) },
    Export { name: "?_Gninc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAPEA_WXZ", ptr: Ptr(msvcp140::streambuf::w_gninc as *const ()) },
    Export { name: "?_Gnpreinc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", ptr: Ptr(msvcp140::streambuf::gnpreinc as *const ()) },
    Export { name: "?_Gnpreinc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAPEAGXZ", ptr: Ptr(msvcp140::streambuf::w_gnpreinc as *const ()) },
    Export { name: "?_Gnpreinc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAPEA_WXZ", ptr: Ptr(msvcp140::streambuf::w_gnpreinc as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXPEAPEAG0PEAH001@Z", ptr: Ptr(msvcp140::streambuf::w_init as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXXZ", ptr: Ptr(msvcp140::streambuf::w_init_empty as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEAPEA_W0PEAH001@Z", ptr: Ptr(msvcp140::streambuf::w_init as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXXZ", ptr: Ptr(msvcp140::streambuf::w_init_empty as *const ()) },
    Export { name: "?_Lock@?$basic_streambuf@GU?$char_traits@G@std@@@std@@UEAAXXZ", ptr: Ptr(msvcp140::streambuf::W_LOCK as *const ()) },
    Export { name: "?_Pnavail@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBA_JXZ", ptr: Ptr(msvcp140::streambuf::w_pnavail as *const ()) },
    Export { name: "?_Pnavail@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBA_JXZ", ptr: Ptr(msvcp140::streambuf::w_pnavail as *const ()) },
    Export { name: "?_Pninc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAPEAGXZ", ptr: Ptr(msvcp140::streambuf::W_PNINC as *const ()) },
    Export { name: "?_Unlock@?$basic_streambuf@GU?$char_traits@G@std@@@std@@UEAAXXZ", ptr: Ptr(msvcp140::streambuf::W_UNLOCK as *const ()) },
    Export { name: "?eback@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBAPEAGXZ", ptr: Ptr(msvcp140::streambuf::W_EBACK as *const ()) },
    Export { name: "?egptr@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBAPEAGXZ", ptr: Ptr(msvcp140::streambuf::W_EGPTR as *const ()) },
    Export { name: "?epptr@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBAPEAGXZ", ptr: Ptr(msvcp140::streambuf::W_EPPTR as *const ()) },
    Export { name: "?gbump@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXH@Z", ptr: Ptr(msvcp140::streambuf::W_GBUMP as *const ()) },
    Export { name: "?getloc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEBA?AVlocale@2@XZ", ptr: Ptr(msvcp140::streambuf::w_getloc as *const ()) },
    Export { name: "?getloc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEBA?AVlocale@2@XZ", ptr: Ptr(msvcp140::streambuf::w_getloc as *const ()) },
    Export { name: "?gptr@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBAPEAGXZ", ptr: Ptr(msvcp140::streambuf::W_GPTR as *const ()) },
    Export { name: "?imbue@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAXAEBVlocale@2@@Z", ptr: Ptr(msvcp140::streambuf::W_IMBUE as *const ()) },
    Export { name: "?in_avail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA_JXZ", ptr: Ptr(msvcp140::streambuf::in_avail as *const ()) },
    Export { name: "?in_avail@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA_JXZ", ptr: Ptr(msvcp140::streambuf::w_in_avail as *const ()) },
    Export { name: "?in_avail@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA_JXZ", ptr: Ptr(msvcp140::streambuf::w_in_avail as *const ()) },
    Export { name: "?overflow@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHH@Z", ptr: Ptr(msvcp140::streambuf::OVERFLOW as *const ()) },
    Export { name: "?overflow@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAGG@Z", ptr: Ptr(msvcp140::streambuf::W_OVERFLOW as *const ()) },
    Export { name: "?overflow@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAGG@Z", ptr: Ptr(msvcp140::streambuf::W_OVERFLOW as *const ()) },
    Export { name: "?pbackfail@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAGG@Z", ptr: Ptr(msvcp140::streambuf::W_PBACKFAIL as *const ()) },
    Export { name: "?pbackfail@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAGG@Z", ptr: Ptr(msvcp140::streambuf::W_PBACKFAIL as *const ()) },
    Export { name: "?pbase@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBAPEAGXZ", ptr: Ptr(msvcp140::streambuf::W_PBASE as *const ()) },
    Export { name: "?pbump@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXH@Z", ptr: Ptr(msvcp140::streambuf::w_pbump as *const ()) },
    Export { name: "?pbump@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXH@Z", ptr: Ptr(msvcp140::streambuf::w_pbump as *const ()) },
    Export { name: "?pptr@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBAPEAGXZ", ptr: Ptr(msvcp140::streambuf::W_PPTR as *const ()) },
    Export { name: "?pubimbue@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(msvcp140::streambuf::pubimbue as *const ()) },
    Export { name: "?pubimbue@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(msvcp140::streambuf::w_pubimbue as *const ()) },
    Export { name: "?pubimbue@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(msvcp140::streambuf::w_pubimbue as *const ()) },
    Export { name: "?pubseekoff@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(msvcp140::streambuf::pubseekoff as *const ()) },
    Export { name: "?pubseekoff@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JII@Z", ptr: Ptr(msvcp140::streambuf::pubseekoff_old as *const ()) },
    Export { name: "?pubseekoff@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(msvcp140::streambuf::w_pubseekoff as *const ()) },
    Export { name: "?pubseekoff@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JII@Z", ptr: Ptr(msvcp140::streambuf::w_pubseekoff_old as *const ()) },
    Export { name: "?pubseekoff@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(msvcp140::streambuf::w_pubseekoff as *const ()) },
    Export { name: "?pubseekoff@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JII@Z", ptr: Ptr(msvcp140::streambuf::w_pubseekoff_old as *const ()) },
    Export { name: "?pubseekpos@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(msvcp140::streambuf::pubseekpos as *const ()) },
    Export { name: "?pubseekpos@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@I@Z", ptr: Ptr(msvcp140::streambuf::pubseekpos_old as *const ()) },
    Export { name: "?pubseekpos@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(msvcp140::streambuf::w_pubseekpos as *const ()) },
    Export { name: "?pubseekpos@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@I@Z", ptr: Ptr(msvcp140::streambuf::w_pubseekpos_old as *const ()) },
    Export { name: "?pubseekpos@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(msvcp140::streambuf::w_pubseekpos as *const ()) },
    Export { name: "?pubseekpos@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@I@Z", ptr: Ptr(msvcp140::streambuf::w_pubseekpos_old as *const ()) },
    Export { name: "?pubsetbuf@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAPEAV12@PEAD_J@Z", ptr: Ptr(msvcp140::streambuf::pubsetbuf as *const ()) },
    Export { name: "?pubsetbuf@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAPEAV12@PEAG_J@Z", ptr: Ptr(msvcp140::streambuf::w_pubsetbuf as *const ()) },
    Export { name: "?pubsetbuf@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAPEAV12@PEA_W_J@Z", ptr: Ptr(msvcp140::streambuf::w_pubsetbuf as *const ()) },
    Export { name: "?pubsync@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(msvcp140::streambuf::pubsync as *const ()) },
    Export { name: "?pubsync@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAHXZ", ptr: Ptr(msvcp140::streambuf::w_pubsync as *const ()) },
    Export { name: "?pubsync@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAHXZ", ptr: Ptr(msvcp140::streambuf::w_pubsync as *const ()) },
    Export { name: "?sbumpc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAGXZ", ptr: Ptr(msvcp140::streambuf::w_sbumpc as *const ()) },
    Export { name: "?sbumpc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAGXZ", ptr: Ptr(msvcp140::streambuf::w_sbumpc as *const ()) },
    Export { name: "?seekoff@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(msvcp140::streambuf::W_SEEKOFF as *const ()) },
    Export { name: "?seekoff@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(msvcp140::streambuf::W_SEEKOFF as *const ()) },
    Export { name: "?seekpos@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(msvcp140::streambuf::W_SEEKPOS as *const ()) },
    Export { name: "?seekpos@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(msvcp140::streambuf::W_SEEKPOS as *const ()) },
    Export { name: "?setbuf@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAPEAV12@PEAG_J@Z", ptr: Ptr(msvcp140::streambuf::W_SETBUF as *const ()) },
    Export { name: "?setg@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXPEAG00@Z", ptr: Ptr(msvcp140::streambuf::W_SETG as *const ()) },
    Export { name: "?setp@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXPEAG00@Z", ptr: Ptr(msvcp140::streambuf::W_SETP3 as *const ()) },
    Export { name: "?setp@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXPEAG0@Z", ptr: Ptr(msvcp140::streambuf::W_SETP2 as *const ()) },
    Export { name: "?sgetc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAGXZ", ptr: Ptr(msvcp140::streambuf::w_sgetc as *const ()) },
    Export { name: "?sgetc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAGXZ", ptr: Ptr(msvcp140::streambuf::w_sgetc as *const ()) },
    Export { name: "?sgetn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA_JPEAD_J@Z", ptr: Ptr(msvcp140::streambuf::sgetn as *const ()) },
    Export { name: "?sgetn@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA_JPEAG_J@Z", ptr: Ptr(msvcp140::streambuf::w_sgetn as *const ()) },
    Export { name: "?sgetn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA_JPEA_W_J@Z", ptr: Ptr(msvcp140::streambuf::w_sgetn as *const ()) },
    Export { name: "?showmanyc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAA_JXZ", ptr: Ptr(msvcp140::streambuf::W_SHOWMANYC as *const ()) },
    Export { name: "?snextc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAGXZ", ptr: Ptr(msvcp140::streambuf::w_snextc as *const ()) },
    Export { name: "?snextc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAGXZ", ptr: Ptr(msvcp140::streambuf::w_snextc as *const ()) },
    Export { name: "?sputbackc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHD@Z", ptr: Ptr(msvcp140::streambuf::sputbackc as *const ()) },
    Export { name: "?sputbackc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAGG@Z", ptr: Ptr(msvcp140::streambuf::w_sputbackc as *const ()) },
    Export { name: "?sputbackc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAG_W@Z", ptr: Ptr(msvcp140::streambuf::w_sputbackc as *const ()) },
    Export { name: "?sputc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAGG@Z", ptr: Ptr(msvcp140::streambuf::W_SPUTC as *const ()) },
    Export { name: "?sputn@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA_JPEBG_J@Z", ptr: Ptr(msvcp140::streambuf::W_SPUTN as *const ()) },
    Export { name: "?stossc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::streambuf::stossc as *const ()) },
    Export { name: "?stossc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::streambuf::w_stossc as *const ()) },
    Export { name: "?stossc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::streambuf::w_stossc as *const ()) },
    Export { name: "?sungetc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(msvcp140::streambuf::sungetc as *const ()) },
    Export { name: "?sungetc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAGXZ", ptr: Ptr(msvcp140::streambuf::w_sungetc as *const ()) },
    Export { name: "?sungetc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAGXZ", ptr: Ptr(msvcp140::streambuf::w_sungetc as *const ()) },
    Export { name: "?swap@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(msvcp140::streambuf::w_swap as *const ()) },
    Export { name: "?swap@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(msvcp140::streambuf::w_swap as *const ()) },
    Export { name: "?sync@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAHXZ", ptr: Ptr(msvcp140::streambuf::W_SYNC as *const ()) },
    Export { name: "?uflow@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAGXZ", ptr: Ptr(msvcp140::streambuf::W_UFLOW as *const ()) },
    Export { name: "?underflow@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAGXZ", ptr: Ptr(msvcp140::streambuf::W_UNDERFLOW as *const ()) },
    Export { name: "?underflow@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAGXZ", ptr: Ptr(msvcp140::streambuf::W_UNDERFLOW as *const ()) },
    Export { name: "?xsgetn@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAA_JPEAG_J@Z", ptr: Ptr(msvcp140::streambuf::W_XSGETN as *const ()) },
    Export { name: "?xsputn@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAA_JPEBG_J@Z", ptr: Ptr(msvcp140::streambuf::W_XSPUTN as *const ()) },

    // Character classification facets
    Export { name: "??0?$ctype@D@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::ctype::char_ctor_locinfo as *const ()) },
    Export { name: "??0?$ctype@D@std@@QEAA@PEBF_N_K@Z", ptr: Ptr(msvcp140::ctype::char_ctor_table as *const ()) },
    Export { name: "??0?$ctype@G@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::ctype::short_ctor_locinfo as *const ()) },
    Export { name: "??0?$ctype@G@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::ctype::short_ctor_refs as *const ()) },
    Export { name: "??0?$ctype@_W@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::ctype::wide_ctor_locinfo as *const ()) },
    Export { name: "??0?$ctype@_W@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::ctype::wide_ctor_refs as *const ()) },
    Export { name: "??0ctype_base@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::ctype::base_ctor_refs as *const ()) },
    Export { name: "??1?$ctype@D@std@@MEAA@XZ", ptr: Ptr(msvcp140::ctype::char_dtor as *const ()) },
    Export { name: "??1?$ctype@G@std@@MEAA@XZ", ptr: Ptr(msvcp140::ctype::wide_dtor as *const ()) },
    Export { name: "??1?$ctype@_W@std@@MEAA@XZ", ptr: Ptr(msvcp140::ctype::wide_dtor as *const ()) },
    Export { name: "??1ctype_base@std@@UEAA@XZ", ptr: Ptr(msvcp140::ctype::base_dtor as *const ()) },
    Export { name: "??_7?$ctype@D@std@@6B@", ptr: Ptr(msvcp140::ctype::CHAR_VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$ctype@G@std@@6B@", ptr: Ptr(msvcp140::ctype::SHORT_VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$ctype@_W@std@@6B@", ptr: Ptr(msvcp140::ctype::WIDE_VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7ctype_base@std@@6B@", ptr: Ptr(msvcp140::ctype::BASE_VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$ctype@D@std@@QEAAXXZ", ptr: Ptr(msvcp140::ctype::char_ctor as *const ()) },
    Export { name: "??_F?$ctype@G@std@@QEAAXXZ", ptr: Ptr(msvcp140::ctype::short_ctor as *const ()) },
    Export { name: "??_F?$ctype@_W@std@@QEAAXXZ", ptr: Ptr(msvcp140::ctype::wide_ctor as *const ()) },
    Export { name: "??_Fctype_base@std@@QEAAXXZ", ptr: Ptr(msvcp140::ctype::base_ctor as *const ()) },
    Export { name: "?_Donarrow@?$ctype@G@std@@IEBADGD@Z", ptr: Ptr(msvcp140::ctype::wide_do_narrow_ch as *const ()) },
    Export { name: "?_Donarrow@?$ctype@_W@std@@IEBAD_WD@Z", ptr: Ptr(msvcp140::ctype::wide_do_narrow_ch as *const ()) },
    Export { name: "?_Dowiden@?$ctype@G@std@@IEBAGD@Z", ptr: Ptr(msvcp140::ctype::wide_do_widen_ch as *const ()) },
    Export { name: "?_Dowiden@?$ctype@_W@std@@IEBA_WD@Z", ptr: Ptr(msvcp140::ctype::wide_do_widen_ch as *const ()) },
    Export { name: "?_Getcat@?$ctype@G@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::ctype::short_getcat as *const ()) },
    Export { name: "?_Init@?$ctype@D@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::ctype::char_init as *const ()) },
    Export { name: "?_Init@?$ctype@G@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::ctype::wide_init as *const ()) },
    Export { name: "?_Init@?$ctype@_W@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::ctype::wide_init as *const ()) },
    Export { name: "?_Tidy@?$ctype@D@std@@IEAAXXZ", ptr: Ptr(msvcp140::ctype::char_tidy as *const ()) },
    Export { name: "?classic_table@?$ctype@D@std@@SAPEBFXZ", ptr: Ptr(msvcp140::ctype::classic_table as *const ()) },
    Export { name: "?do_is@?$ctype@G@std@@MEBAPEBGPEBG0PEAF@Z", ptr: Ptr(msvcp140::ctype::wide_do_is as *const ()) },
    Export { name: "?do_is@?$ctype@G@std@@MEBA_NFG@Z", ptr: Ptr(msvcp140::ctype::wide_do_is_ch as *const ()) },
    Export { name: "?do_is@?$ctype@_W@std@@MEBAPEB_WPEB_W0PEAF@Z", ptr: Ptr(msvcp140::ctype::wide_do_is as *const ()) },
    Export { name: "?do_is@?$ctype@_W@std@@MEBA_NF_W@Z", ptr: Ptr(msvcp140::ctype::wide_do_is_ch as *const ()) },
    Export { name: "?do_narrow@?$ctype@D@std@@MEBADDD@Z", ptr: Ptr(msvcp140::ctype::char_do_narrow_ch as *const ()) },
    Export { name: "?do_narrow@?$ctype@D@std@@MEBAPEBDPEBD0DPEAD@Z", ptr: Ptr(msvcp140::ctype::char_do_narrow as *const ()) },
    Export { name: "?do_narrow@?$ctype@G@std@@MEBADGD@Z", ptr: Ptr(msvcp140::ctype::wide_do_narrow_ch as *const ()) },
    Export { name: "?do_narrow@?$ctype@G@std@@MEBAPEBGPEBG0DPEAD@Z", ptr: Ptr(msvcp140::ctype::wide_do_narrow as *const ()) },
    Export { name: "?do_narrow@?$ctype@_W@std@@MEBAD_WD@Z", ptr: Ptr(msvcp140::ctype::wide_do_narrow_ch as *const ()) },
    Export { name: "?do_narrow@?$ctype@_W@std@@MEBAPEB_WPEB_W0DPEAD@Z", ptr: Ptr(msvcp140::ctype::wide_do_narrow as *const ()) },
    Export { name: "?do_scan_is@?$ctype@G@std@@MEBAPEBGFPEBG0@Z", ptr: Ptr(msvcp140::ctype::wide_do_scan_is as *const ()) },
    Export { name: "?do_scan_is@?$ctype@_W@std@@MEBAPEB_WFPEB_W0@Z", ptr: Ptr(msvcp140::ctype::wide_do_scan_is as *const ()) },
    Export { name: "?do_scan_not@?$ctype@G@std@@MEBAPEBGFPEBG0@Z", ptr: Ptr(msvcp140::ctype::wide_do_scan_not as *const ()) },
    Export { name: "?do_scan_not@?$ctype@_W@std@@MEBAPEB_WFPEB_W0@Z", ptr: Ptr(msvcp140::ctype::wide_do_scan_not as *const ()) },
    Export { name: "?do_tolower@?$ctype@D@std@@MEBADD@Z", ptr: Ptr(msvcp140::ctype::char_do_tolower_ch as *const ()) },
    Export { name: "?do_tolower@?$ctype@D@std@@MEBAPEBDPEADPEBD@Z", ptr: Ptr(msvcp140::ctype::char_do_tolower as *const ()) },
    Export { name: "?do_tolower@?$ctype@G@std@@MEBAGG@Z", ptr: Ptr(msvcp140::ctype::wide_do_tolower_ch as *const ()) },
    Export { name: "?do_tolower@?$ctype@G@std@@MEBAPEBGPEAGPEBG@Z", ptr: Ptr(msvcp140::ctype::wide_do_tolower as *const ()) },
    Export { name: "?do_tolower@?$ctype@_W@std@@MEBAPEB_WPEA_WPEB_W@Z", ptr: Ptr(msvcp140::ctype::wide_do_tolower as *const ()) },
    Export { name: "?do_tolower@?$ctype@_W@std@@MEBA_W_W@Z", ptr: Ptr(msvcp140::ctype::wide_do_tolower_ch as *const ()) },
    Export { name: "?do_toupper@?$ctype@D@std@@MEBADD@Z", ptr: Ptr(msvcp140::ctype::char_do_toupper_ch as *const ()) },
    Export { name: "?do_toupper@?$ctype@D@std@@MEBAPEBDPEADPEBD@Z", ptr: Ptr(msvcp140::ctype::char_do_toupper as *const ()) },
    Export { name: "?do_toupper@?$ctype@G@std@@MEBAGG@Z", ptr: Ptr(msvcp140::ctype::wide_do_toupper_ch as *const ()) },
    Export { name: "?do_toupper@?$ctype@G@std@@MEBAPEBGPEAGPEBG@Z", ptr: Ptr(msvcp140::ctype::wide_do_toupper as *const ()) },
    Export { name: "?do_toupper@?$ctype@_W@std@@MEBAPEB_WPEA_WPEB_W@Z", ptr: Ptr(msvcp140::ctype::wide_do_toupper as *const ()) },
    Export { name: "?do_toupper@?$ctype@_W@std@@MEBA_W_W@Z", ptr: Ptr(msvcp140::ctype::wide_do_toupper_ch as *const ()) },
    Export { name: "?do_widen@?$ctype@D@std@@MEBADD@Z", ptr: Ptr(msvcp140::ctype::char_do_widen_ch as *const ()) },
    Export { name: "?do_widen@?$ctype@D@std@@MEBAPEBDPEBD0PEAD@Z", ptr: Ptr(msvcp140::ctype::char_do_widen as *const ()) },
    Export { name: "?do_widen@?$ctype@G@std@@MEBAGD@Z", ptr: Ptr(msvcp140::ctype::wide_do_widen_ch as *const ()) },
    Export { name: "?do_widen@?$ctype@G@std@@MEBAPEBDPEBD0PEAG@Z", ptr: Ptr(msvcp140::ctype::wide_do_widen as *const ()) },
    Export { name: "?do_widen@?$ctype@_W@std@@MEBAPEBDPEBD0PEA_W@Z", ptr: Ptr(msvcp140::ctype::wide_do_widen as *const ()) },
    Export { name: "?do_widen@?$ctype@_W@std@@MEBA_WD@Z", ptr: Ptr(msvcp140::ctype::wide_do_widen_ch as *const ()) },
    Export { name: "?is@?$ctype@D@std@@QEBAPEBDPEBD0PEAF@Z", ptr: Ptr(msvcp140::ctype::char_is as *const ()) },
    Export { name: "?is@?$ctype@D@std@@QEBA_NFD@Z", ptr: Ptr(msvcp140::ctype::char_is_ch as *const ()) },
    Export { name: "?is@?$ctype@G@std@@QEBAPEBGPEBG0PEAF@Z", ptr: Ptr(msvcp140::ctype::wide_is as *const ()) },
    Export { name: "?is@?$ctype@G@std@@QEBA_NFG@Z", ptr: Ptr(msvcp140::ctype::wide_is_ch as *const ()) },
    Export { name: "?is@?$ctype@_W@std@@QEBAPEB_WPEB_W0PEAF@Z", ptr: Ptr(msvcp140::ctype::wide_is as *const ()) },
    Export { name: "?is@?$ctype@_W@std@@QEBA_NF_W@Z", ptr: Ptr(msvcp140::ctype::wide_is_ch as *const ()) },
    Export { name: "?narrow@?$ctype@D@std@@QEBADDD@Z", ptr: Ptr(msvcp140::ctype::char_narrow_ch as *const ()) },
    Export { name: "?narrow@?$ctype@D@std@@QEBAPEBDPEBD0DPEAD@Z", ptr: Ptr(msvcp140::ctype::char_narrow as *const ()) },
    Export { name: "?narrow@?$ctype@G@std@@QEBADGD@Z", ptr: Ptr(msvcp140::ctype::wide_narrow_ch as *const ()) },
    Export { name: "?narrow@?$ctype@G@std@@QEBAPEBGPEBG0DPEAD@Z", ptr: Ptr(msvcp140::ctype::wide_narrow as *const ()) },
    Export { name: "?narrow@?$ctype@_W@std@@QEBAD_WD@Z", ptr: Ptr(msvcp140::ctype::wide_narrow_ch as *const ()) },
    Export { name: "?narrow@?$ctype@_W@std@@QEBAPEB_WPEB_W0DPEAD@Z", ptr: Ptr(msvcp140::ctype::wide_narrow as *const ()) },
    Export { name: "?scan_is@?$ctype@D@std@@QEBAPEBDFPEBD0@Z", ptr: Ptr(msvcp140::ctype::char_scan_is as *const ()) },
    Export { name: "?scan_is@?$ctype@G@std@@QEBAPEBGFPEBG0@Z", ptr: Ptr(msvcp140::ctype::wide_scan_is as *const ()) },
    Export { name: "?scan_is@?$ctype@_W@std@@QEBAPEB_WFPEB_W0@Z", ptr: Ptr(msvcp140::ctype::wide_scan_is as *const ()) },
    Export { name: "?scan_not@?$ctype@D@std@@QEBAPEBDFPEBD0@Z", ptr: Ptr(msvcp140::ctype::char_scan_not as *const ()) },
    Export { name: "?scan_not@?$ctype@G@std@@QEBAPEBGFPEBG0@Z", ptr: Ptr(msvcp140::ctype::wide_scan_not as *const ()) },
    Export { name: "?scan_not@?$ctype@_W@std@@QEBAPEB_WFPEB_W0@Z", ptr: Ptr(msvcp140::ctype::wide_scan_not as *const ()) },
    Export { name: "?table@?$ctype@D@std@@QEBAPEBFXZ", ptr: Ptr(msvcp140::ctype::char_table as *const ()) },
    Export { name: "?table_size@?$ctype@D@std@@2_KB", ptr: Ptr(&msvcp140::ctype::CHAR_TABLE_SIZE as *const _ as *const ()) },
    Export { name: "?tolower@?$ctype@G@std@@QEBAGG@Z", ptr: Ptr(msvcp140::ctype::wide_tolower_ch as *const ()) },
    Export { name: "?tolower@?$ctype@G@std@@QEBAPEBGPEAGPEBG@Z", ptr: Ptr(msvcp140::ctype::wide_tolower as *const ()) },
    Export { name: "?tolower@?$ctype@_W@std@@QEBAPEB_WPEA_WPEB_W@Z", ptr: Ptr(msvcp140::ctype::wide_tolower as *const ()) },
    Export { name: "?tolower@?$ctype@_W@std@@QEBA_W_W@Z", ptr: Ptr(msvcp140::ctype::wide_tolower_ch as *const ()) },
    Export { name: "?toupper@?$ctype@D@std@@QEBADD@Z", ptr: Ptr(msvcp140::ctype::char_toupper_ch as *const ()) },
    Export { name: "?toupper@?$ctype@D@std@@QEBAPEBDPEADPEBD@Z", ptr: Ptr(msvcp140::ctype::char_toupper as *const ()) },
    Export { name: "?toupper@?$ctype@G@std@@QEBAGG@Z", ptr: Ptr(msvcp140::ctype::wide_toupper_ch as *const ()) },
    Export { name: "?toupper@?$ctype@G@std@@QEBAPEBGPEAGPEBG@Z", ptr: Ptr(msvcp140::ctype::wide_toupper as *const ()) },
    Export { name: "?toupper@?$ctype@_W@std@@QEBA_W_W@Z", ptr: Ptr(msvcp140::ctype::wide_toupper_ch as *const ()) },
    Export { name: "?widen@?$ctype@D@std@@QEBADD@Z", ptr: Ptr(msvcp140::ctype::char_widen_ch as *const ()) },
    Export { name: "?widen@?$ctype@D@std@@QEBAPEBDPEBD0PEAD@Z", ptr: Ptr(msvcp140::ctype::char_widen as *const ()) },
    Export { name: "?widen@?$ctype@G@std@@QEBAGD@Z", ptr: Ptr(msvcp140::ctype::wide_widen_ch as *const ()) },
    Export { name: "?widen@?$ctype@G@std@@QEBAPEBDPEBD0PEAG@Z", ptr: Ptr(msvcp140::ctype::wide_widen as *const ()) },
    Export { name: "?widen@?$ctype@_W@std@@QEBAPEBDPEBD0PEA_W@Z", ptr: Ptr(msvcp140::ctype::wide_widen as *const ()) },

    // Stream state and formatting
    Export { name: "??0?$basic_ios@GU?$char_traits@G@std@@@std@@IEAA@XZ", ptr: Ptr(msvcp140::ios::short_ctor as *const ()) },
    Export { name: "??0?$basic_ios@GU?$char_traits@G@std@@@std@@QEAA@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@@Z", ptr: Ptr(msvcp140::ios::short_ctor_buf as *const ()) },
    Export { name: "??0?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@@Z", ptr: Ptr(msvcp140::ios::wide_ctor_buf as *const ()) },
    Export { name: "??0Init@ios_base@std@@QEAA@XZ", ptr: Ptr(msvcp140::ios::init_ctor as *const ()) },
    Export { name: "??0_Winit@std@@QEAA@XZ", ptr: Ptr(msvcp140::ios::wide_init_ctor as *const ()) },
    Export { name: "??0ios_base@std@@IEAA@XZ", ptr: Ptr(msvcp140::ios::base_ctor as *const ()) },
    Export { name: "??1?$basic_ios@GU?$char_traits@G@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::ios::short_dtor as *const ()) },
    Export { name: "??1Init@ios_base@std@@QEAA@XZ", ptr: Ptr(msvcp140::ios::init_dtor as *const ()) },
    Export { name: "??1_Winit@std@@QEAA@XZ", ptr: Ptr(msvcp140::ios::wide_init_dtor as *const ()) },
    Export { name: "??1ios_base@std@@UEAA@XZ", ptr: Ptr(msvcp140::ios::base_dtor as *const ()) },
    Export { name: "??4Init@ios_base@std@@QEAAAEAV012@AEBV012@@Z", ptr: Ptr(msvcp140::ios::init_assign as *const ()) },
    Export { name: "??4_Winit@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(msvcp140::ios::init_assign as *const ()) },
    Export { name: "??7ios_base@std@@QEBA_NXZ", ptr: Ptr(msvcp140::ios::fail as *const ()) },
    Export { name: "??_7?$basic_ios@DU?$char_traits@D@std@@@std@@6B@", ptr: Ptr(msvcp140::ios::CHAR_TABLE.slots.as_ptr().cast()) },
    Export { name: "??_7?$basic_ios@GU?$char_traits@G@std@@@std@@6B@", ptr: Ptr(msvcp140::ios::SHORT_TABLE.slots.as_ptr().cast()) },
    Export { name: "??_7?$basic_ios@_WU?$char_traits@_W@std@@@std@@6B@", ptr: Ptr(msvcp140::ios::WIDE_TABLE.slots.as_ptr().cast()) },
    Export { name: "??_7ios_base@std@@6B@", ptr: Ptr(msvcp140::ios::BASE_TABLE.slots.as_ptr().cast()) },
    Export { name: "?_Callfns@ios_base@std@@AEAAXW4event@12@@Z", ptr: Ptr(msvcp140::ios::call_callbacks as *const ()) },
    Export { name: "?_Findarr@ios_base@std@@AEAAAEAU_Iosarray@12@H@Z", ptr: Ptr(msvcp140::ios::find_word as *const ()) },
    Export { name: "?_Index@ios_base@std@@0HA", ptr: Ptr(msvcp140::ios::INDEX.as_ptr().cast()) },
    Export { name: "?_Init@ios_base@std@@IEAAXXZ", ptr: Ptr(msvcp140::ios::base_init as *const ()) },
    Export { name: "?_Init_cnt@Init@ios_base@std@@0HA", ptr: Ptr(msvcp140::ios::INIT_COUNT.as_ptr().cast()) },
    Export { name: "?_Init_cnt@_Winit@std@@0HA", ptr: Ptr(msvcp140::ios::WIDE_INIT_COUNT.as_ptr().cast()) },
    Export { name: "?_Init_cnt_func@Init@ios_base@std@@CAAEAHXZ", ptr: Ptr(msvcp140::ios::init_count as *const ()) },
    Export { name: "?_Init_ctor@Init@ios_base@std@@CAXPEAV123@@Z", ptr: Ptr(msvcp140::ios::init_acquire as *const ()) },
    Export { name: "?_Init_dtor@Init@ios_base@std@@CAXPEAV123@@Z", ptr: Ptr(msvcp140::ios::init_dtor as *const ()) },
    Export { name: "?_Ios_base_dtor@ios_base@std@@CAXPEAV12@@Z", ptr: Ptr(msvcp140::ios::base_dtor as *const ()) },
    Export { name: "?_Sync@ios_base@std@@0_NA", ptr: Ptr(msvcp140::ios::SYNC.as_ptr().cast()) },
    Export { name: "?_Tidy@ios_base@std@@AEAAXXZ", ptr: Ptr(msvcp140::ios::tidy as *const ()) },
    Export { name: "?bad@ios_base@std@@QEBA_NXZ", ptr: Ptr(msvcp140::ios::bad as *const ()) },
    Export { name: "?clear@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXI@Z", ptr: Ptr(msvcp140::ios::basic_clear as *const ()) },
    Export { name: "?clear@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXH_N@Z", ptr: Ptr(msvcp140::ios::basic_clear_reraise as *const ()) },
    Export { name: "?clear@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXI@Z", ptr: Ptr(msvcp140::ios::basic_clear as *const ()) },
    Export { name: "?clear@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXH_N@Z", ptr: Ptr(msvcp140::ios::basic_clear_reraise as *const ()) },
    Export { name: "?clear@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXI@Z", ptr: Ptr(msvcp140::ios::basic_clear as *const ()) },
    Export { name: "?clear@ios_base@std@@QEAAXH@Z", ptr: Ptr(msvcp140::ios::clear as *const ()) },
    Export { name: "?clear@ios_base@std@@QEAAXH_N@Z", ptr: Ptr(msvcp140::ios::clear_reraise as *const ()) },
    Export { name: "?clear@ios_base@std@@QEAAXI@Z", ptr: Ptr(msvcp140::ios::clear as *const ()) },
    Export { name: "?copyfmt@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAAEAV12@AEBV12@@Z", ptr: Ptr(msvcp140::ios::wide_copyfmt as *const ()) },
    Export { name: "?copyfmt@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@AEBV12@@Z", ptr: Ptr(msvcp140::ios::wide_copyfmt as *const ()) },
    Export { name: "?copyfmt@ios_base@std@@QEAAAEAV12@AEBV12@@Z", ptr: Ptr(msvcp140::ios::base_copyfmt as *const ()) },
    Export { name: "?eof@ios_base@std@@QEBA_NXZ", ptr: Ptr(msvcp140::ios::eof as *const ()) },
    Export { name: "?exceptions@ios_base@std@@QEAAXH@Z", ptr: Ptr(msvcp140::ios::set_exceptions as *const ()) },
    Export { name: "?exceptions@ios_base@std@@QEAAXI@Z", ptr: Ptr(msvcp140::ios::set_exceptions as *const ()) },
    Export { name: "?exceptions@ios_base@std@@QEBAHXZ", ptr: Ptr(msvcp140::ios::exceptions as *const ()) },
    Export { name: "?fail@ios_base@std@@QEBA_NXZ", ptr: Ptr(msvcp140::ios::fail as *const ()) },
    Export { name: "?fill@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAGG@Z", ptr: Ptr(msvcp140::ios::short_set_fill as *const ()) },
    Export { name: "?fill@?$basic_ios@GU?$char_traits@G@std@@@std@@QEBAGXZ", ptr: Ptr(msvcp140::ios::short_fill as *const ()) },
    Export { name: "?flags@ios_base@std@@QEAAHH@Z", ptr: Ptr(msvcp140::ios::set_flags as *const ()) },
    Export { name: "?imbue@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(msvcp140::ios::char_imbue as *const ()) },
    Export { name: "?imbue@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(msvcp140::ios::wide_imbue as *const ()) },
    Export { name: "?imbue@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(msvcp140::ios::wide_imbue as *const ()) },
    Export { name: "?imbue@ios_base@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(msvcp140::ios::base_imbue as *const ()) },
    Export { name: "?init@?$basic_ios@GU?$char_traits@G@std@@@std@@IEAAXPEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@_N@Z", ptr: Ptr(msvcp140::ios::short_init as *const ()) },
    Export { name: "?init@?$basic_ios@_WU?$char_traits@_W@std@@@std@@IEAAXPEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@_N@Z", ptr: Ptr(msvcp140::ios::wide_init as *const ()) },
    Export { name: "?iword@ios_base@std@@QEAAAEAJH@Z", ptr: Ptr(msvcp140::ios::iword as *const ()) },
    Export { name: "?narrow@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADDD@Z", ptr: Ptr(msvcp140::ios::char_narrow as *const ()) },
    Export { name: "?narrow@?$basic_ios@GU?$char_traits@G@std@@@std@@QEBADGD@Z", ptr: Ptr(msvcp140::ios::short_narrow as *const ()) },
    Export { name: "?narrow@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBAD_WD@Z", ptr: Ptr(msvcp140::ios::wide_narrow as *const ()) },
    Export { name: "?precision@ios_base@std@@QEAA_J_J@Z", ptr: Ptr(msvcp140::ios::set_precision as *const ()) },
    Export { name: "?precision@ios_base@std@@QEBA_JXZ", ptr: Ptr(msvcp140::ios::precision as *const ()) },
    Export { name: "?pword@ios_base@std@@QEAAAEAPEAXH@Z", ptr: Ptr(msvcp140::ios::pword as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAPEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@PEAV32@@Z", ptr: Ptr(msvcp140::ios::wide_set_rdbuf as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@GU?$char_traits@G@std@@@std@@QEBAPEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@XZ", ptr: Ptr(msvcp140::ios::short_rdbuf as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAPEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@PEAV32@@Z", ptr: Ptr(msvcp140::ios::wide_set_rdbuf as *const ()) },
    Export { name: "?rdstate@ios_base@std@@QEBAHXZ", ptr: Ptr(msvcp140::ios::rdstate as *const ()) },
    Export { name: "?register_callback@ios_base@std@@QEAAXP6AXW4event@12@AEAV12@H@ZH@Z", ptr: Ptr(msvcp140::ios::register_callback as *const ()) },
    Export { name: "?resetiosflags@std@@YA?AU?$_Smanip@H@1@H@Z", ptr: Ptr(msvcp140::ios::resetiosflags as *const ()) },
    Export { name: "?set_rdbuf@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@@Z", ptr: Ptr(msvcp140::ios::replace_buffer as *const ()) },
    Export { name: "?set_rdbuf@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXPEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@@Z", ptr: Ptr(msvcp140::ios::replace_buffer as *const ()) },
    Export { name: "?set_rdbuf@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXPEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@@Z", ptr: Ptr(msvcp140::ios::replace_buffer as *const ()) },
    Export { name: "?setbase@std@@YA?AU?$_Smanip@H@1@H@Z", ptr: Ptr(msvcp140::ios::setbase as *const ()) },
    Export { name: "?setiosflags@std@@YA?AU?$_Smanip@H@1@H@Z", ptr: Ptr(msvcp140::ios::setiosflags as *const ()) },
    Export { name: "?setstate@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXI@Z", ptr: Ptr(msvcp140::ios::basic_setstate as *const ()) },
    Export { name: "?setstate@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXH_N@Z", ptr: Ptr(msvcp140::ios::basic_setstate_reraise as *const ()) },
    Export { name: "?setstate@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXI@Z", ptr: Ptr(msvcp140::ios::basic_setstate as *const ()) },
    Export { name: "?setstate@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXI@Z", ptr: Ptr(msvcp140::ios::basic_setstate as *const ()) },
    Export { name: "?setstate@ios_base@std@@QEAAXH@Z", ptr: Ptr(msvcp140::ios::setstate as *const ()) },
    Export { name: "?setstate@ios_base@std@@QEAAXH_N@Z", ptr: Ptr(msvcp140::ios::setstate_reraise as *const ()) },
    Export { name: "?setstate@ios_base@std@@QEAAXI@Z", ptr: Ptr(msvcp140::ios::setstate as *const ()) },
    Export { name: "?swap@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXAEAV12@@Z", ptr: Ptr(msvcp140::ios::char_swap as *const ()) },
    Export { name: "?swap@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXAEAV12@@Z", ptr: Ptr(msvcp140::ios::wide_swap as *const ()) },
    Export { name: "?swap@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXAEAV12@@Z", ptr: Ptr(msvcp140::ios::wide_swap as *const ()) },
    Export { name: "?swap@ios_base@std@@QEAAXAEAV12@@Z", ptr: Ptr(msvcp140::ios::swap as *const ()) },
    Export { name: "?sync_with_stdio@ios_base@std@@SA_N_N@Z", ptr: Ptr(msvcp140::ios::sync_with_stdio as *const ()) },
    Export { name: "?tie@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAPEAV?$basic_ostream@DU?$char_traits@D@std@@@2@PEAV32@@Z", ptr: Ptr(msvcp140::ios::set_tie as *const ()) },
    Export { name: "?tie@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAPEAV?$basic_ostream@GU?$char_traits@G@std@@@2@PEAV32@@Z", ptr: Ptr(msvcp140::ios::set_tie as *const ()) },
    Export { name: "?tie@?$basic_ios@GU?$char_traits@G@std@@@std@@QEBAPEAV?$basic_ostream@GU?$char_traits@G@std@@@2@XZ", ptr: Ptr(msvcp140::ios::short_tie as *const ()) },
    Export { name: "?tie@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAPEAV?$basic_ostream@_WU?$char_traits@_W@std@@@2@PEAV32@@Z", ptr: Ptr(msvcp140::ios::set_tie as *const ()) },
    Export { name: "?unsetf@ios_base@std@@QEAAXH@Z", ptr: Ptr(msvcp140::ios::unsetf as *const ()) },
    Export { name: "?widen@?$basic_ios@GU?$char_traits@G@std@@@std@@QEBAGD@Z", ptr: Ptr(msvcp140::ios::short_widen as *const ()) },
    Export { name: "?widen@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBA_WD@Z", ptr: Ptr(msvcp140::ios::wide_widen as *const ()) },
    Export { name: "?xalloc@ios_base@std@@SAHXZ", ptr: Ptr(msvcp140::ios::xalloc as *const ()) },

    // Gamma and stream offset sentinel
    Export { name: "?_XLgamma@std@@YAMM@Z", ptr: Ptr(msvcp140::xlgamma_f as *const ()) },
    Export { name: "?_XLgamma@std@@YANN@Z", ptr: Ptr(msvcp140::xlgamma as *const ()) },
    Export { name: "?_XLgamma@std@@YAOO@Z", ptr: Ptr(msvcp140::xlgamma as *const ()) },
    Export { name: "?_BADOFF@std@@3_JB", ptr: Ptr(&msvcp140::BADOFF as *const _ as *const ()) },

    // Basic stream state transfer
    Export { name: "?move@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAX$$QEAV12@@Z", ptr: Ptr(msvcp140::ios::char_move as *const ()) },
    Export { name: "?move@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXAEAV12@@Z", ptr: Ptr(msvcp140::ios::char_move as *const ()) },
    Export { name: "?move@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAX$$QEAV12@@Z", ptr: Ptr(msvcp140::ios::wide_move as *const ()) },
    Export { name: "?move@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXAEAV12@@Z", ptr: Ptr(msvcp140::ios::wide_move as *const ()) },
    Export { name: "?move@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAX$$QEAV12@@Z", ptr: Ptr(msvcp140::ios::wide_move as *const ()) },
    Export { name: "?move@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXAEAV12@@Z", ptr: Ptr(msvcp140::ios::wide_move as *const ()) },

    // Time formatting facets
    Export { name: "??0?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::locale::time_put::char_locinfo as *const ()) },
    Export { name: "??0?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::locale::time_put::char_refs as *const ()) },
    Export { name: "??0?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAA@PEBD_K@Z", ptr: Ptr(msvcp140::locale::time_put::short_name as *const ()) },
    Export { name: "??0?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::locale::time_put::short_locinfo as *const ()) },
    Export { name: "??0?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::locale::time_put::short_refs as *const ()) },
    Export { name: "??0?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAA@PEBD_K@Z", ptr: Ptr(msvcp140::locale::time_put::wide_name as *const ()) },
    Export { name: "??0?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::locale::time_put::wide_locinfo as *const ()) },
    Export { name: "??0?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::locale::time_put::wide_refs as *const ()) },
    Export { name: "??1?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::locale::time_put::dtor as *const ()) },
    Export { name: "??1?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::locale::time_put::dtor as *const ()) },
    Export { name: "??1?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::locale::time_put::dtor as *const ()) },
    Export { name: "??_7?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@6B@", ptr: Ptr(msvcp140::locale::time_put::CHAR_TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@6B@", ptr: Ptr(msvcp140::locale::time_put::SHORT_TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@6B@", ptr: Ptr(msvcp140::locale::time_put::WIDE_TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::locale::time_put::char_default as *const ()) },
    Export { name: "??_F?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::locale::time_put::short_default as *const ()) },
    Export { name: "??_F?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::locale::time_put::wide_default as *const ()) },
    Export { name: "?_Getcat@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::locale::time_put::short_getcat as *const ()) },
    Export { name: "?_Getcat@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::locale::time_put::wide_getcat as *const ()) },
    Export { name: "?_Init@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::locale::time_put::init as *const ()) },
    Export { name: "?_Init@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::locale::time_put::init as *const ()) },
    Export { name: "?_Init@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::locale::time_put::init as *const ()) },
    Export { name: "?do_put@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBUtm@@DD@Z", ptr: Ptr(msvcp140::locale::time_put::char_do_put as *const ()) },
    Export { name: "?do_put@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBUtm@@DD@Z", ptr: Ptr(msvcp140::locale::time_put::wide_do_put as *const ()) },
    Export { name: "?do_put@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEBUtm@@DD@Z", ptr: Ptr(msvcp140::locale::time_put::wide_do_put as *const ()) },
    Export { name: "?put@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBUtm@@DD@Z", ptr: Ptr(msvcp140::locale::time_put::char_put as *const ()) },
    Export { name: "?put@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBUtm@@DD@Z", ptr: Ptr(msvcp140::locale::time_put::wide_put as *const ()) },
    Export { name: "?put@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBUtm@@PEBG3@Z", ptr: Ptr(msvcp140::locale::time_put::short_range as *const ()) },
    Export { name: "?put@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEBUtm@@DD@Z", ptr: Ptr(msvcp140::locale::time_put::wide_put as *const ()) },
    Export { name: "?put@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEBUtm@@PEB_W4@Z", ptr: Ptr(msvcp140::locale::time_put::wide_range as *const ()) },

    // Character conversion facets
    Export { name: "??0?$codecvt@DDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::codecvt::char_loc as *const ()) },
    Export { name: "??0?$codecvt@DDU_Mbstatet@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::codecvt::char_refs as *const ()) },
    Export { name: "??0?$codecvt@GDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::codecvt::short_loc as *const ()) },
    Export { name: "??0?$codecvt@GDU_Mbstatet@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::codecvt::short_refs as *const ()) },
    Export { name: "??0?$codecvt@_SDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::codecvt::utf16_loc as *const ()) },
    Export { name: "??0?$codecvt@_SDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@KW4_Codecvt_mode@1@_K@Z", ptr: Ptr(msvcp140::codecvt::utf16_mode as *const ()) },
    Export { name: "??0?$codecvt@_SDU_Mbstatet@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::codecvt::utf16_refs as *const ()) },
    Export { name: "??0?$codecvt@_UDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@KW4_Codecvt_mode@1@_K@Z", ptr: Ptr(msvcp140::codecvt::utf32_mode as *const ()) },
    Export { name: "??0?$codecvt@_UDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::codecvt::utf32_loc as *const ()) },
    Export { name: "??0?$codecvt@_WDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::codecvt::wide_loc as *const ()) },
    Export { name: "??0codecvt_base@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::codecvt::base_refs as *const ()) },
    Export { name: "??1?$codecvt@DDU_Mbstatet@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::codecvt::destroy as *const ()) },
    Export { name: "??1?$codecvt@GDU_Mbstatet@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::codecvt::destroy as *const ()) },
    Export { name: "??1?$codecvt@_SDU_Mbstatet@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::codecvt::destroy as *const ()) },
    Export { name: "??1codecvt_base@std@@UEAA@XZ", ptr: Ptr(msvcp140::codecvt::destroy as *const ()) },
    Export { name: "??_7?$codecvt@DDU_Mbstatet@@@std@@6B@", ptr: Ptr(msvcp140::codecvt::CHAR.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$codecvt@GDU_Mbstatet@@@std@@6B@", ptr: Ptr(msvcp140::codecvt::SHORT.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$codecvt@_SDU_Mbstatet@@@std@@6B@", ptr: Ptr(msvcp140::codecvt::UTF16.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$codecvt@_UDU_Mbstatet@@@std@@6B@", ptr: Ptr(msvcp140::codecvt::UTF32.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$codecvt@_WDU_Mbstatet@@@std@@6B@", ptr: Ptr(msvcp140::codecvt::WIDE.slots.as_ptr() as *const ()) },
    Export { name: "??_7codecvt_base@std@@6B@", ptr: Ptr(msvcp140::codecvt::BASE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$codecvt@DDU_Mbstatet@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::codecvt::char_default as *const ()) },
    Export { name: "??_F?$codecvt@GDU_Mbstatet@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::codecvt::short_default as *const ()) },
    Export { name: "??_F?$codecvt@_SDU_Mbstatet@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::codecvt::utf16_default as *const ()) },
    Export { name: "??_F?$codecvt@_UDU_Mbstatet@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::codecvt::utf32_default as *const ()) },
    Export { name: "??_F?$codecvt@_WDU_Mbstatet@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::codecvt::wide_default as *const ()) },
    Export { name: "??_Fcodecvt_base@std@@QEAAXXZ", ptr: Ptr(msvcp140::codecvt::base_default as *const ()) },
    Export { name: "?_Getcat@?$codecvt@GDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::codecvt::short_getcat as *const ()) },
    Export { name: "?_Getcat@?$codecvt@_SDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::codecvt::utf16_getcat as *const ()) },
    Export { name: "?_Getcat@?$codecvt@_UDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::codecvt::utf32_getcat as *const ()) },
    Export { name: "?_Init@?$codecvt@DDU_Mbstatet@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::codecvt::invariant_init as *const ()) },
    Export { name: "?_Init@?$codecvt@GDU_Mbstatet@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::codecvt::wide_init as *const ()) },
    Export { name: "?_Init@?$codecvt@_SDU_Mbstatet@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::codecvt::invariant_init as *const ()) },
    Export { name: "?_Init@?$codecvt@_UDU_Mbstatet@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::codecvt::invariant_init as *const ()) },
    Export { name: "?_Init@?$codecvt@_WDU_Mbstatet@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::codecvt::wide_init as *const ()) },
    Export { name: "?do_always_noconv@?$codecvt@DDU_Mbstatet@@@std@@MEBA_NXZ", ptr: Ptr(msvcp140::codecvt::do_true as *const ()) },
    Export { name: "?do_always_noconv@?$codecvt@GDU_Mbstatet@@@std@@MEBA_NXZ", ptr: Ptr(msvcp140::codecvt::do_false as *const ()) },
    Export { name: "?do_always_noconv@?$codecvt@_SDU_Mbstatet@@@std@@MEBA_NXZ", ptr: Ptr(msvcp140::codecvt::do_false as *const ()) },
    Export { name: "?do_always_noconv@?$codecvt@_UDU_Mbstatet@@@std@@MEBA_NXZ", ptr: Ptr(msvcp140::codecvt::do_false as *const ()) },
    Export { name: "?do_always_noconv@?$codecvt@_WDU_Mbstatet@@@std@@MEBA_NXZ", ptr: Ptr(msvcp140::codecvt::do_false as *const ()) },
    Export { name: "?do_always_noconv@codecvt_base@std@@MEBA_NXZ", ptr: Ptr(msvcp140::codecvt::do_false as *const ()) },
    Export { name: "?do_encoding@?$codecvt@GDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(msvcp140::codecvt::wide_encoding as *const ()) },
    Export { name: "?do_encoding@?$codecvt@_SDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(msvcp140::codecvt::do_variable as *const ()) },
    Export { name: "?do_encoding@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(msvcp140::codecvt::utf32_encoding as *const ()) },
    Export { name: "?do_encoding@?$codecvt@_WDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(msvcp140::codecvt::wide_encoding as *const ()) },
    Export { name: "?do_encoding@codecvt_base@std@@MEBAHXZ", ptr: Ptr(msvcp140::codecvt::do_one as *const ()) },
    Export { name: "?do_in@?$codecvt@DDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::char_copy as *const ()) },
    Export { name: "?do_in@?$codecvt@GDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAG3AEAPEAG@Z", ptr: Ptr(msvcp140::codecvt::wide_in as *const ()) },
    Export { name: "?do_in@?$codecvt@_SDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_S3AEAPEA_S@Z", ptr: Ptr(msvcp140::codecvt::utf16_in as *const ()) },
    Export { name: "?do_in@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_U3AEAPEA_U@Z", ptr: Ptr(msvcp140::codecvt::utf32_in as *const ()) },
    Export { name: "?do_in@?$codecvt@_WDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_W3AEAPEA_W@Z", ptr: Ptr(msvcp140::codecvt::wide_in as *const ()) },
    Export { name: "?do_length@?$codecvt@DDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(msvcp140::codecvt::char_length as *const ()) },
    Export { name: "?do_length@?$codecvt@GDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(msvcp140::codecvt::wide_length as *const ()) },
    Export { name: "?do_length@?$codecvt@_SDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(msvcp140::codecvt::utf16_length as *const ()) },
    Export { name: "?do_length@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(msvcp140::codecvt::utf32_length as *const ()) },
    Export { name: "?do_length@?$codecvt@_WDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(msvcp140::codecvt::wide_length as *const ()) },
    Export { name: "?do_max_length@?$codecvt@GDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(msvcp140::codecvt::wide_max as *const ()) },
    Export { name: "?do_max_length@?$codecvt@_SDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(msvcp140::codecvt::utf_max as *const ()) },
    Export { name: "?do_max_length@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(msvcp140::codecvt::utf32_max as *const ()) },
    Export { name: "?do_max_length@?$codecvt@_WDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(msvcp140::codecvt::wide_max as *const ()) },
    Export { name: "?do_max_length@codecvt_base@std@@MEBAHXZ", ptr: Ptr(msvcp140::codecvt::do_one as *const ()) },
    Export { name: "?do_out@?$codecvt@DDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::char_copy as *const ()) },
    Export { name: "?do_out@?$codecvt@GDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBG1AEAPEBGPEAD3AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::wide_out as *const ()) },
    Export { name: "?do_out@?$codecvt@_SDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEB_S1AEAPEB_SPEAD3AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::utf16_out as *const ()) },
    Export { name: "?do_out@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEB_U1AEAPEB_UPEAD3AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::utf32_out as *const ()) },
    Export { name: "?do_out@?$codecvt@_WDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEB_W1AEAPEB_WPEAD3AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::wide_out as *const ()) },
    Export { name: "?do_unshift@?$codecvt@DDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::do_noconv as *const ()) },
    Export { name: "?do_unshift@?$codecvt@GDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::wide_unshift as *const ()) },
    Export { name: "?do_unshift@?$codecvt@_SDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::utf16_unshift as *const ()) },
    Export { name: "?do_unshift@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::do_noconv as *const ()) },
    Export { name: "?do_unshift@?$codecvt@_WDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::wide_unshift as *const ()) },
    Export { name: "?encoding@codecvt_base@std@@QEBAHXZ", ptr: Ptr(msvcp140::codecvt::encoding as *const ()) },
    Export { name: "?id@?$codecvt@GDU_Mbstatet@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::codecvt::ID_SHORT as *const _ as *const ()) },
    Export { name: "?in@?$codecvt@GDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAG3AEAPEAG@Z", ptr: Ptr(msvcp140::codecvt::codecvt_w_in as *const ()) },
    Export { name: "?in@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_S3AEAPEA_S@Z", ptr: Ptr(msvcp140::codecvt::utf16_input as *const ()) },
    Export { name: "?length@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(msvcp140::codecvt::length as *const ()) },
    Export { name: "?length@?$codecvt@GDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(msvcp140::codecvt::length as *const ()) },
    Export { name: "?length@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(msvcp140::codecvt::length as *const ()) },
    Export { name: "?length@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(msvcp140::codecvt::length as *const ()) },
    Export { name: "?length@?$codecvt@_WDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(msvcp140::codecvt::length as *const ()) },
    Export { name: "?max_length@codecvt_base@std@@QEBAHXZ", ptr: Ptr(msvcp140::codecvt::max_length as *const ()) },
    Export { name: "?out@?$codecvt@GDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBG1AEAPEBGPEAD3AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::codecvt_w_out as *const ()) },
    Export { name: "?out@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEB_S1AEAPEB_SPEAD3AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::utf16_output as *const ()) },
    Export { name: "?unshift@?$codecvt@GDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::codecvt_unshift as *const ()) },
    Export { name: "?unshift@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::codecvt_unshift as *const ()) },
    Export { name: "?unshift@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::codecvt_unshift as *const ()) },
    Export { name: "?unshift@?$codecvt@_WDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(msvcp140::codecvt::codecvt_unshift as *const ()) },
    Export { name: "__Wcrtomb_lk", ptr: Ptr(msvcp140::codecvt::wcrtomb as *const ()) },

    // Time parsing facets
    Export { name: "??0?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEAA@PEBD_K@Z", ptr: Ptr(msvcp140::time_get::narrow::ctor_name as *const ()) },
    Export { name: "??0?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::time_get::narrow::ctor_locinfo as *const ()) },
    Export { name: "??0?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::time_get::narrow::ctor_refs as *const ()) },
    Export { name: "??0?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAA@PEBD_K@Z", ptr: Ptr(msvcp140::time_get::wide::ctor_name as *const ()) },
    Export { name: "??0?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::time_get::wide::ctor_locinfo as *const ()) },
    Export { name: "??0?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::time_get::wide::ctor_refs as *const ()) },
    Export { name: "??1?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::time_get::dtor as *const ()) },
    Export { name: "??1?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::time_get::dtor as *const ()) },
    Export { name: "??_7?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@6B@", ptr: Ptr(msvcp140::time_get::narrow::VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@6B@", ptr: Ptr(msvcp140::time_get::wide::VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::time_get::narrow::ctor as *const ()) },
    Export { name: "??_F?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::time_get::wide::ctor as *const ()) },
    Export { name: "?_Getcat@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::time_get::char_getcat as *const ()) },
    Export { name: "?_Getcat@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::time_get::wide_getcat as *const ()) },
    Export { name: "?_Getfmt@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@PEBD@Z", ptr: Ptr(msvcp140::time_get::narrow::getfmt as *const ()) },
    Export { name: "?_Getfmt@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@PEBD@Z", ptr: Ptr(msvcp140::time_get::wide::getfmt as *const ()) },
    Export { name: "?_Init@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::time_get::narrow::init as *const ()) },
    Export { name: "?_Init@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::time_get::wide::init as *const ()) },
    Export { name: "?_Tidy@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEAAXXZ", ptr: Ptr(msvcp140::time_get::tidy as *const ()) },
    Export { name: "?_Tidy@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEAAXXZ", ptr: Ptr(msvcp140::time_get::tidy as *const ()) },
    Export { name: "?date_order@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AW4dateorder@time_base@2@XZ", ptr: Ptr(msvcp140::time_get::date_order as *const ()) },
    Export { name: "?date_order@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AW4dateorder@time_base@2@XZ", ptr: Ptr(msvcp140::time_get::date_order as *const ()) },
    Export { name: "?do_date_order@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AW4dateorder@time_base@2@XZ", ptr: Ptr(msvcp140::time_get::do_date_order as *const ()) },
    Export { name: "?do_date_order@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AW4dateorder@time_base@2@XZ", ptr: Ptr(msvcp140::time_get::do_date_order as *const ()) },
    Export { name: "?do_get@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z", ptr: Ptr(msvcp140::time_get::narrow::do_get as *const ()) },
    Export { name: "?do_get@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z", ptr: Ptr(msvcp140::time_get::wide::do_get as *const ()) },
    Export { name: "?do_get_date@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::narrow::do_get_date as *const ()) },
    Export { name: "?do_get_date@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::wide::do_get_date as *const ()) },
    Export { name: "?do_get_monthname@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::narrow::do_get_monthname as *const ()) },
    Export { name: "?do_get_monthname@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::wide::do_get_monthname as *const ()) },
    Export { name: "?do_get_time@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::narrow::do_get_time as *const ()) },
    Export { name: "?do_get_time@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::wide::do_get_time as *const ()) },
    Export { name: "?do_get_weekday@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::narrow::do_get_weekday as *const ()) },
    Export { name: "?do_get_weekday@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::wide::do_get_weekday as *const ()) },
    Export { name: "?do_get_year@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::narrow::do_get_year as *const ()) },
    Export { name: "?do_get_year@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::wide::do_get_year as *const ()) },
    Export { name: "?get@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z", ptr: Ptr(msvcp140::time_get::narrow::get as *const ()) },
    Export { name: "?get@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@PEBD4@Z", ptr: Ptr(msvcp140::time_get::narrow::get_fmt as *const ()) },
    Export { name: "?get@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z", ptr: Ptr(msvcp140::time_get::wide::get as *const ()) },
    Export { name: "?get@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@PEB_W4@Z", ptr: Ptr(msvcp140::time_get::wide::get_fmt as *const ()) },
    Export { name: "?get_date@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::narrow::get_date as *const ()) },
    Export { name: "?get_date@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::wide::get_date as *const ()) },
    Export { name: "?get_monthname@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::narrow::get_monthname as *const ()) },
    Export { name: "?get_monthname@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::wide::get_monthname as *const ()) },
    Export { name: "?get_time@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::narrow::get_time as *const ()) },
    Export { name: "?get_time@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::wide::get_time as *const ()) },
    Export { name: "?get_weekday@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::narrow::get_weekday as *const ()) },
    Export { name: "?get_weekday@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::wide::get_weekday as *const ()) },
    Export { name: "?get_year@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::narrow::get_year as *const ()) },
    Export { name: "?get_year@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::wide::get_year as *const ()) },

    // Numeric extraction facets
    Export { name: "??0?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::num_get::narrow::ctor_locinfo as *const ()) },
    Export { name: "??0?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::num_get::narrow::ctor_refs as *const ()) },
    Export { name: "??0?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::num_get::short::ctor_locinfo as *const ()) },
    Export { name: "??0?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::num_get::short::ctor_refs as *const ()) },
    Export { name: "??0?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::num_get::wide::ctor_locinfo as *const ()) },
    Export { name: "??0?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::num_get::wide::ctor_refs as *const ()) },
    Export { name: "??1?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::facet_dtor as *const ()) },
    Export { name: "??1?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::facet_dtor as *const ()) },
    Export { name: "??1?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::facet_dtor as *const ()) },
    Export { name: "??_7?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@6B@", ptr: Ptr(msvcp140::num_get::narrow::TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@6B@", ptr: Ptr(msvcp140::num_get::short::TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@6B@", ptr: Ptr(msvcp140::num_get::wide::TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::num_get::narrow::ctor as *const ()) },
    Export { name: "??_F?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::num_get::short::ctor as *const ()) },
    Export { name: "??_F?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::num_get::wide::ctor as *const ()) },
    Export { name: "?_Getcat@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::num_get::char_getcat as *const ()) },
    Export { name: "?_Getcat@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::num_get::short_getcat as *const ()) },
    Export { name: "?_Getcat@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::num_get::wide_getcat as *const ()) },
    Export { name: "?_Getffld@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@1AEAVios_base@2@PEAH@Z", ptr: Ptr(msvcp140::num_get::narrow::getffldx as *const ()) },
    Export { name: "?_Getffld@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@1AEAVios_base@2@PEAH@Z", ptr: Ptr(msvcp140::num_get::short::getffldx as *const ()) },
    Export { name: "?_Getffld@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@1AEAVios_base@2@PEAH@Z", ptr: Ptr(msvcp140::num_get::wide::getffldx as *const ()) },
    Export { name: "?_Getffldx@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@1AEAVios_base@2@PEAH@Z", ptr: Ptr(msvcp140::num_get::narrow::getffldx as *const ()) },
    Export { name: "?_Getffldx@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@1AEAVios_base@2@PEAH@Z", ptr: Ptr(msvcp140::num_get::short::getffldx as *const ()) },
    Export { name: "?_Getffldx@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@1AEAVios_base@2@PEAH@Z", ptr: Ptr(msvcp140::num_get::wide::getffldx as *const ()) },
    Export { name: "?_Getifld@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@1HAEBVlocale@2@@Z", ptr: Ptr(msvcp140::num_get::narrow::getifld as *const ()) },
    Export { name: "?_Getifld@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@1HAEBVlocale@2@@Z", ptr: Ptr(msvcp140::num_get::short::getifld as *const ()) },
    Export { name: "?_Getifld@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@1HAEBVlocale@2@@Z", ptr: Ptr(msvcp140::num_get::wide::getifld as *const ()) },
    Export { name: "?_Init@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::numeric::init as *const ()) },
    Export { name: "?_Init@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::numeric::init as *const ()) },
    Export { name: "?_Init@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::numeric::init as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAG@Z", ptr: Ptr(msvcp140::num_get::narrow::do_get::<12> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAI@Z", ptr: Ptr(msvcp140::num_get::narrow::do_get::<11> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z", ptr: Ptr(msvcp140::num_get::narrow::do_get::<10> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAK@Z", ptr: Ptr(msvcp140::num_get::narrow::do_get::<9> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAM@Z", ptr: Ptr(msvcp140::num_get::narrow::do_get::<6> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAN@Z", ptr: Ptr(msvcp140::num_get::narrow::do_get::<5> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAO@Z", ptr: Ptr(msvcp140::num_get::narrow::do_get::<4> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAPEAX@Z", ptr: Ptr(msvcp140::num_get::narrow::do_get::<3> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEA_J@Z", ptr: Ptr(msvcp140::num_get::narrow::do_get::<8> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEA_K@Z", ptr: Ptr(msvcp140::num_get::narrow::do_get::<7> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEA_N@Z", ptr: Ptr(msvcp140::num_get::narrow::do_get::<13> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAG@Z", ptr: Ptr(msvcp140::num_get::short::do_get::<12> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAI@Z", ptr: Ptr(msvcp140::num_get::short::do_get::<11> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z", ptr: Ptr(msvcp140::num_get::short::do_get::<10> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAK@Z", ptr: Ptr(msvcp140::num_get::short::do_get::<9> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAM@Z", ptr: Ptr(msvcp140::num_get::short::do_get::<6> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAN@Z", ptr: Ptr(msvcp140::num_get::short::do_get::<5> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAO@Z", ptr: Ptr(msvcp140::num_get::short::do_get::<4> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAPEAX@Z", ptr: Ptr(msvcp140::num_get::short::do_get::<3> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEA_J@Z", ptr: Ptr(msvcp140::num_get::short::do_get::<8> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEA_K@Z", ptr: Ptr(msvcp140::num_get::short::do_get::<7> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEA_N@Z", ptr: Ptr(msvcp140::num_get::short::do_get::<13> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAG@Z", ptr: Ptr(msvcp140::num_get::wide::do_get::<12> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAI@Z", ptr: Ptr(msvcp140::num_get::wide::do_get::<11> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z", ptr: Ptr(msvcp140::num_get::wide::do_get::<10> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAK@Z", ptr: Ptr(msvcp140::num_get::wide::do_get::<9> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAM@Z", ptr: Ptr(msvcp140::num_get::wide::do_get::<6> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAN@Z", ptr: Ptr(msvcp140::num_get::wide::do_get::<5> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAO@Z", ptr: Ptr(msvcp140::num_get::wide::do_get::<4> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAPEAX@Z", ptr: Ptr(msvcp140::num_get::wide::do_get::<3> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEA_J@Z", ptr: Ptr(msvcp140::num_get::wide::do_get::<8> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEA_K@Z", ptr: Ptr(msvcp140::num_get::wide::do_get::<7> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEA_N@Z", ptr: Ptr(msvcp140::num_get::wide::do_get::<13> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAG@Z", ptr: Ptr(msvcp140::num_get::get::<12> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAI@Z", ptr: Ptr(msvcp140::num_get::get::<11> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z", ptr: Ptr(msvcp140::num_get::get::<10> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAK@Z", ptr: Ptr(msvcp140::num_get::get::<9> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAM@Z", ptr: Ptr(msvcp140::num_get::get::<6> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAN@Z", ptr: Ptr(msvcp140::num_get::get::<5> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAO@Z", ptr: Ptr(msvcp140::num_get::get::<4> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAPEAX@Z", ptr: Ptr(msvcp140::num_get::get::<3> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEA_J@Z", ptr: Ptr(msvcp140::num_get::get::<8> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEA_K@Z", ptr: Ptr(msvcp140::num_get::get::<7> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEA_N@Z", ptr: Ptr(msvcp140::num_get::get::<13> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAG@Z", ptr: Ptr(msvcp140::num_get::get::<12> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAI@Z", ptr: Ptr(msvcp140::num_get::get::<11> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z", ptr: Ptr(msvcp140::num_get::get::<10> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAK@Z", ptr: Ptr(msvcp140::num_get::get::<9> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAM@Z", ptr: Ptr(msvcp140::num_get::get::<6> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAN@Z", ptr: Ptr(msvcp140::num_get::get::<5> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAO@Z", ptr: Ptr(msvcp140::num_get::get::<4> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAPEAX@Z", ptr: Ptr(msvcp140::num_get::get::<3> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEA_J@Z", ptr: Ptr(msvcp140::num_get::get::<8> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEA_K@Z", ptr: Ptr(msvcp140::num_get::get::<7> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEA_N@Z", ptr: Ptr(msvcp140::num_get::get::<13> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAG@Z", ptr: Ptr(msvcp140::num_get::get::<12> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAI@Z", ptr: Ptr(msvcp140::num_get::get::<11> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z", ptr: Ptr(msvcp140::num_get::get::<10> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAK@Z", ptr: Ptr(msvcp140::num_get::get::<9> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAM@Z", ptr: Ptr(msvcp140::num_get::get::<6> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAN@Z", ptr: Ptr(msvcp140::num_get::get::<5> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAO@Z", ptr: Ptr(msvcp140::num_get::get::<4> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAPEAX@Z", ptr: Ptr(msvcp140::num_get::get::<3> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEA_J@Z", ptr: Ptr(msvcp140::num_get::get::<8> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEA_K@Z", ptr: Ptr(msvcp140::num_get::get::<7> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEA_N@Z", ptr: Ptr(msvcp140::num_get::get::<13> as *const ()) },

    // Input stream operations
    Export { name: "??0?$basic_iostream@DU?$char_traits@D@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(msvcp140::istream::io_char_move as *const ()) },
    Export { name: "??0?$basic_iostream@GU?$char_traits@G@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(msvcp140::istream::io_short_move as *const ()) },
    Export { name: "??0?$basic_iostream@GU?$char_traits@G@std@@@std@@QEAA@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@@Z", ptr: Ptr(msvcp140::istream::io_short_ctor as *const ()) },
    Export { name: "??0?$basic_iostream@_WU?$char_traits@_W@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(msvcp140::istream::io_wide_move as *const ()) },
    Export { name: "??0?$basic_istream@DU?$char_traits@D@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(msvcp140::istream::char_move as *const ()) },
    Export { name: "??0?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N1@Z", ptr: Ptr(msvcp140::istream::char_ctor_init as *const ()) },
    Export { name: "??0?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA@W4_Uninitialized@1@@Z", ptr: Ptr(msvcp140::istream::char_uninitialized as *const ()) },
    Export { name: "??0?$basic_istream@GU?$char_traits@G@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(msvcp140::istream::short_move as *const ()) },
    Export { name: "??0?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@_N1@Z", ptr: Ptr(msvcp140::istream::short_ctor_init as *const ()) },
    Export { name: "??0?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@_N@Z", ptr: Ptr(msvcp140::istream::short_ctor as *const ()) },
    Export { name: "??0?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA@W4_Uninitialized@1@@Z", ptr: Ptr(msvcp140::istream::short_uninitialized as *const ()) },
    Export { name: "??0?$basic_istream@_WU?$char_traits@_W@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(msvcp140::istream::wide_move as *const ()) },
    Export { name: "??0?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@_N1@Z", ptr: Ptr(msvcp140::istream::wide_ctor_init as *const ()) },
    Export { name: "??0?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@_N@Z", ptr: Ptr(msvcp140::istream::wide_ctor as *const ()) },
    Export { name: "??0?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA@W4_Uninitialized@1@@Z", ptr: Ptr(msvcp140::istream::wide_uninitialized as *const ()) },
    Export { name: "??1?$basic_iostream@GU?$char_traits@G@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::istream::IO_DTOR as *const ()) },
    Export { name: "??1?$basic_istream@GU?$char_traits@G@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::istream::DTOR as *const ()) },
    Export { name: "??1?$basic_istream@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::istream::DTOR as *const ()) },
    Export { name: "??4?$basic_iostream@DU?$char_traits@D@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(msvcp140::istream::io_char_assign as *const ()) },
    Export { name: "??4?$basic_iostream@GU?$char_traits@G@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(msvcp140::istream::io_short_assign as *const ()) },
    Export { name: "??4?$basic_iostream@_WU?$char_traits@_W@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(msvcp140::istream::io_wide_assign as *const ()) },
    Export { name: "??4?$basic_istream@DU?$char_traits@D@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(msvcp140::istream::char_assign as *const ()) },
    Export { name: "??4?$basic_istream@GU?$char_traits@G@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(msvcp140::istream::short_assign as *const ()) },
    Export { name: "??4?$basic_istream@_WU?$char_traits@_W@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(msvcp140::istream::wide_assign as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAF@Z", ptr: Ptr(msvcp140::istream::char_read_short as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAG@Z", ptr: Ptr(msvcp140::istream::char_read_ushort as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAH@Z", ptr: Ptr(msvcp140::istream::char_read_long as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAI@Z", ptr: Ptr(msvcp140::istream::char_read_uint as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAJ@Z", ptr: Ptr(msvcp140::istream::char_read_long as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAK@Z", ptr: Ptr(msvcp140::istream::char_read_ulong as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAM@Z", ptr: Ptr(msvcp140::istream::char_read_float as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAN@Z", ptr: Ptr(msvcp140::istream::char_read_double as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAO@Z", ptr: Ptr(msvcp140::istream::char_read_ldouble as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAPEAX@Z", ptr: Ptr(msvcp140::istream::char_read_ptr as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEA_J@Z", ptr: Ptr(msvcp140::istream::char_read_int64 as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEA_K@Z", ptr: Ptr(msvcp140::istream::char_read_uint64 as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEA_N@Z", ptr: Ptr(msvcp140::istream::char_read_bool as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(msvcp140::istream::read_func as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAV?$basic_ios@DU?$char_traits@D@std@@@1@AEAV21@@Z@Z", ptr: Ptr(msvcp140::istream::read_func_base as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(msvcp140::istream::read_func_base as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z", ptr: Ptr(msvcp140::istream::char_read_streambuf as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAF@Z", ptr: Ptr(msvcp140::istream::short_read_short as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAG@Z", ptr: Ptr(msvcp140::istream::short_read_ushort as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAH@Z", ptr: Ptr(msvcp140::istream::short_read_long as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAI@Z", ptr: Ptr(msvcp140::istream::short_read_uint as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAJ@Z", ptr: Ptr(msvcp140::istream::short_read_long as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAK@Z", ptr: Ptr(msvcp140::istream::short_read_ulong as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAM@Z", ptr: Ptr(msvcp140::istream::short_read_float as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAN@Z", ptr: Ptr(msvcp140::istream::short_read_double as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAO@Z", ptr: Ptr(msvcp140::istream::short_read_ldouble as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAPEAX@Z", ptr: Ptr(msvcp140::istream::short_read_ptr as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEA_J@Z", ptr: Ptr(msvcp140::istream::short_read_int64 as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEA_K@Z", ptr: Ptr(msvcp140::istream::short_read_uint64 as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEA_N@Z", ptr: Ptr(msvcp140::istream::short_read_bool as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(msvcp140::istream::read_func as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@P6AAEAV?$basic_ios@GU?$char_traits@G@std@@@1@AEAV21@@Z@Z", ptr: Ptr(msvcp140::istream::read_func_base as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(msvcp140::istream::read_func_base as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@@Z", ptr: Ptr(msvcp140::istream::wide_read_streambuf as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAF@Z", ptr: Ptr(msvcp140::istream::wide_read_short as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAG@Z", ptr: Ptr(msvcp140::istream::wide_read_ushort as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAH@Z", ptr: Ptr(msvcp140::istream::wide_read_long as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAI@Z", ptr: Ptr(msvcp140::istream::wide_read_uint as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAJ@Z", ptr: Ptr(msvcp140::istream::wide_read_long as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAK@Z", ptr: Ptr(msvcp140::istream::wide_read_ulong as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAM@Z", ptr: Ptr(msvcp140::istream::wide_read_float as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAN@Z", ptr: Ptr(msvcp140::istream::wide_read_double as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAO@Z", ptr: Ptr(msvcp140::istream::wide_read_ldouble as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAPEAX@Z", ptr: Ptr(msvcp140::istream::wide_read_ptr as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEA_J@Z", ptr: Ptr(msvcp140::istream::wide_read_int64 as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEA_K@Z", ptr: Ptr(msvcp140::istream::wide_read_uint64 as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEA_N@Z", ptr: Ptr(msvcp140::istream::wide_read_bool as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(msvcp140::istream::read_func as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAV?$basic_ios@_WU?$char_traits@_W@std@@@1@AEAV21@@Z@Z", ptr: Ptr(msvcp140::istream::read_func_base as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(msvcp140::istream::read_func_base as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@@Z", ptr: Ptr(msvcp140::istream::wide_read_streambuf as *const ()) },
    Export { name: "??_7?$basic_iostream@DU?$char_traits@D@std@@@std@@6B@", ptr: Ptr(msvcp140::istream::IO_CHAR_VTABLE as *const ()) },
    Export { name: "??_7?$basic_iostream@GU?$char_traits@G@std@@@std@@6B@", ptr: Ptr(msvcp140::istream::IO_SHORT_VTABLE as *const ()) },
    Export { name: "??_7?$basic_iostream@_WU?$char_traits@_W@std@@@std@@6B@", ptr: Ptr(msvcp140::istream::IO_WIDE_VTABLE as *const ()) },
    Export { name: "??_7?$basic_istream@DU?$char_traits@D@std@@@std@@6B@", ptr: Ptr(msvcp140::istream::CHAR_VTABLE as *const ()) },
    Export { name: "??_7?$basic_istream@GU?$char_traits@G@std@@@std@@6B@", ptr: Ptr(msvcp140::istream::SHORT_VTABLE as *const ()) },
    Export { name: "??_7?$basic_istream@_WU?$char_traits@_W@std@@@std@@6B@", ptr: Ptr(msvcp140::istream::WIDE_VTABLE as *const ()) },
    Export { name: "??_8?$basic_iostream@DU?$char_traits@D@std@@@std@@7B?$basic_istream@DU?$char_traits@D@std@@@1@@", ptr: Ptr(msvcp140::istream::IO_CHAR_VB1 as *const ()) },
    Export { name: "??_8?$basic_iostream@DU?$char_traits@D@std@@@std@@7B?$basic_ostream@DU?$char_traits@D@std@@@1@@", ptr: Ptr(msvcp140::istream::IO_CHAR_VB2 as *const ()) },
    Export { name: "??_8?$basic_iostream@GU?$char_traits@G@std@@@std@@7B?$basic_istream@GU?$char_traits@G@std@@@1@@", ptr: Ptr(msvcp140::istream::IO_WIDE_VB1 as *const ()) },
    Export { name: "??_8?$basic_iostream@GU?$char_traits@G@std@@@std@@7B?$basic_ostream@GU?$char_traits@G@std@@@1@@", ptr: Ptr(msvcp140::istream::IO_WIDE_VB2 as *const ()) },
    Export { name: "??_8?$basic_iostream@_WU?$char_traits@_W@std@@@std@@7B?$basic_istream@_WU?$char_traits@_W@std@@@1@@", ptr: Ptr(msvcp140::istream::IO_WIDE_VB1 as *const ()) },
    Export { name: "??_8?$basic_iostream@_WU?$char_traits@_W@std@@@std@@7B?$basic_ostream@_WU?$char_traits@_W@std@@@1@@", ptr: Ptr(msvcp140::istream::IO_WIDE_VB2 as *const ()) },
    Export { name: "??_8?$basic_istream@DU?$char_traits@D@std@@@std@@7B@", ptr: Ptr(msvcp140::istream::CHAR_VB as *const ()) },
    Export { name: "??_8?$basic_istream@GU?$char_traits@G@std@@@std@@7B@", ptr: Ptr(msvcp140::istream::SHORT_VB as *const ()) },
    Export { name: "??_8?$basic_istream@_WU?$char_traits@_W@std@@@std@@7B@", ptr: Ptr(msvcp140::istream::WIDE_VB as *const ()) },
    Export { name: "??_D?$basic_iostream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::istream::io_vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_iostream@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::istream::io_vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_iostream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::istream::io_vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::istream::vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::istream::vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::istream::vbase_dtor as *const ()) },
    Export { name: "?_Ipfx@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA_N_N@Z", ptr: Ptr(msvcp140::istream::wide_ipfx as *const ()) },
    Export { name: "?_Ipfx@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA_N_N@Z", ptr: Ptr(msvcp140::istream::wide_ipfx as *const ()) },
    Export { name: "?gcount@?$basic_istream@DU?$char_traits@D@std@@@std@@QEBA_JXZ", ptr: Ptr(msvcp140::istream::gcount as *const ()) },
    Export { name: "?gcount@?$basic_istream@GU?$char_traits@G@std@@@std@@QEBA_JXZ", ptr: Ptr(msvcp140::istream::gcount as *const ()) },
    Export { name: "?gcount@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEBA_JXZ", ptr: Ptr(msvcp140::istream::gcount as *const ()) },
    Export { name: "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@AEAD@Z", ptr: Ptr(msvcp140::istream::char_get_ch as *const ()) },
    Export { name: "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@AEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@@Z", ptr: Ptr(msvcp140::istream::char_get_streambuf as *const ()) },
    Export { name: "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@AEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@D@Z", ptr: Ptr(msvcp140::istream::char_get_streambuf_delim as *const ()) },
    Export { name: "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_J@Z", ptr: Ptr(msvcp140::istream::char_get_str as *const ()) },
    Export { name: "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_JD@Z", ptr: Ptr(msvcp140::istream::char_get_str_delim as *const ()) },
    Export { name: "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(msvcp140::istream::char_get as *const ()) },
    Export { name: "?get@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@AEAG@Z", ptr: Ptr(msvcp140::istream::wide_get_ch as *const ()) },
    Export { name: "?get@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@AEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@@Z", ptr: Ptr(msvcp140::istream::wide_get_streambuf as *const ()) },
    Export { name: "?get@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@AEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@G@Z", ptr: Ptr(msvcp140::istream::wide_get_streambuf_delim as *const ()) },
    Export { name: "?get@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@PEAG_J@Z", ptr: Ptr(msvcp140::istream::wide_get_str as *const ()) },
    Export { name: "?get@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@PEAG_JG@Z", ptr: Ptr(msvcp140::istream::wide_get_str_delim as *const ()) },
    Export { name: "?get@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAGXZ", ptr: Ptr(msvcp140::istream::wide_get as *const ()) },
    Export { name: "?get@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@AEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@@Z", ptr: Ptr(msvcp140::istream::wide_get_streambuf as *const ()) },
    Export { name: "?get@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@AEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@_W@Z", ptr: Ptr(msvcp140::istream::wide_get_streambuf_delim as *const ()) },
    Export { name: "?get@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@AEA_W@Z", ptr: Ptr(msvcp140::istream::wide_get_ch as *const ()) },
    Export { name: "?get@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@PEA_W_J@Z", ptr: Ptr(msvcp140::istream::wide_get_str as *const ()) },
    Export { name: "?get@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@PEA_W_J_W@Z", ptr: Ptr(msvcp140::istream::wide_get_str_delim as *const ()) },
    Export { name: "?get@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAGXZ", ptr: Ptr(msvcp140::istream::wide_get as *const ()) },
    Export { name: "?getline@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_J@Z", ptr: Ptr(msvcp140::istream::char_getline as *const ()) },
    Export { name: "?getline@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_JD@Z", ptr: Ptr(msvcp140::istream::char_getline_delim as *const ()) },
    Export { name: "?getline@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@PEAG_J@Z", ptr: Ptr(msvcp140::istream::wide_getline as *const ()) },
    Export { name: "?getline@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@PEAG_JG@Z", ptr: Ptr(msvcp140::istream::wide_getline_delim as *const ()) },
    Export { name: "?getline@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@PEA_W_J@Z", ptr: Ptr(msvcp140::istream::wide_getline as *const ()) },
    Export { name: "?getline@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@PEA_W_J_W@Z", ptr: Ptr(msvcp140::istream::wide_getline_delim as *const ()) },
    Export { name: "?ignore@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(msvcp140::istream::char_ignore as *const ()) },
    Export { name: "?ignore@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@_JG@Z", ptr: Ptr(msvcp140::istream::wide_ignore as *const ()) },
    Export { name: "?ignore@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@_JG@Z", ptr: Ptr(msvcp140::istream::wide_ignore as *const ()) },
    Export { name: "?ipfx@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA_N_N@Z", ptr: Ptr(msvcp140::istream::char_ipfx as *const ()) },
    Export { name: "?ipfx@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA_N_N@Z", ptr: Ptr(msvcp140::istream::wide_ipfx as *const ()) },
    Export { name: "?ipfx@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA_N_N@Z", ptr: Ptr(msvcp140::istream::wide_ipfx as *const ()) },
    Export { name: "?isfx@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::istream::isfx as *const ()) },
    Export { name: "?isfx@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::istream::isfx as *const ()) },
    Export { name: "?isfx@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::istream::isfx as *const ()) },
    Export { name: "?peek@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(msvcp140::istream::char_peek as *const ()) },
    Export { name: "?peek@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAGXZ", ptr: Ptr(msvcp140::istream::wide_peek as *const ()) },
    Export { name: "?peek@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAGXZ", ptr: Ptr(msvcp140::istream::wide_peek as *const ()) },
    Export { name: "?putback@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@D@Z", ptr: Ptr(msvcp140::istream::char_putback as *const ()) },
    Export { name: "?putback@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@G@Z", ptr: Ptr(msvcp140::istream::wide_putback as *const ()) },
    Export { name: "?putback@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@_W@Z", ptr: Ptr(msvcp140::istream::wide_putback as *const ()) },
    Export { name: "?read@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@PEAG_J@Z", ptr: Ptr(msvcp140::istream::wide_read as *const ()) },
    Export { name: "?read@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@PEA_W_J@Z", ptr: Ptr(msvcp140::istream::wide_read as *const ()) },
    Export { name: "?readsome@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA_JPEAD_J@Z", ptr: Ptr(msvcp140::istream::char_readsome as *const ()) },
    Export { name: "?readsome@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA_JPEAG_J@Z", ptr: Ptr(msvcp140::istream::wide_readsome as *const ()) },
    Export { name: "?readsome@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA_JPEA_W_J@Z", ptr: Ptr(msvcp140::istream::wide_readsome as *const ()) },
    Export { name: "?seekg@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(msvcp140::istream::wide_seekg_pos as *const ()) },
    Export { name: "?seekg@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(msvcp140::istream::wide_seekg as *const ()) },
    Export { name: "?seekg@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(msvcp140::istream::wide_seekg_pos as *const ()) },
    Export { name: "?seekg@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(msvcp140::istream::wide_seekg as *const ()) },
    Export { name: "?swap@?$basic_iostream@GU?$char_traits@G@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(msvcp140::istream::io_wide_swap as *const ()) },
    Export { name: "?swap@?$basic_iostream@_WU?$char_traits@_W@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(msvcp140::istream::io_wide_swap as *const ()) },
    Export { name: "?swap@?$basic_istream@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(msvcp140::istream::char_swap as *const ()) },
    Export { name: "?swap@?$basic_istream@GU?$char_traits@G@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(msvcp140::istream::wide_swap as *const ()) },
    Export { name: "?swap@?$basic_istream@_WU?$char_traits@_W@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(msvcp140::istream::wide_swap as *const ()) },
    Export { name: "?sync@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(msvcp140::istream::char_sync as *const ()) },
    Export { name: "?sync@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAHXZ", ptr: Ptr(msvcp140::istream::wide_sync as *const ()) },
    Export { name: "?sync@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAHXZ", ptr: Ptr(msvcp140::istream::wide_sync as *const ()) },
    Export { name: "?tellg@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(msvcp140::istream::wide_tellg as *const ()) },
    Export { name: "?tellg@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(msvcp140::istream::wide_tellg as *const ()) },
    Export { name: "?unget@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(msvcp140::istream::char_unget as *const ()) },
    Export { name: "?unget@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(msvcp140::istream::wide_unget as *const ()) },
    Export { name: "?unget@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(msvcp140::istream::wide_unget as *const ()) },

    // Output stream operations
    Export { name: "??0?$basic_ostream@DU?$char_traits@D@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(msvcp140::ostream::char_move as *const ()) },
    Export { name: "??0?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA@W4_Uninitialized@1@_N@Z", ptr: Ptr(msvcp140::ostream::char_uninitialized as *const ()) },
    Export { name: "??0?$basic_ostream@GU?$char_traits@G@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(msvcp140::ostream::short_move as *const ()) },
    Export { name: "??0?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAA@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@_N@Z", ptr: Ptr(msvcp140::ostream::short_ctor as *const ()) },
    Export { name: "??0?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAA@W4_Uninitialized@1@_N@Z", ptr: Ptr(msvcp140::ostream::short_uninitialized as *const ()) },
    Export { name: "??0?$basic_ostream@_WU?$char_traits@_W@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(msvcp140::ostream::wide_move as *const ()) },
    Export { name: "??0?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@_N@Z", ptr: Ptr(msvcp140::ostream::wide_ctor as *const ()) },
    Export { name: "??0?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAA@W4_Uninitialized@1@_N@Z", ptr: Ptr(msvcp140::ostream::wide_uninitialized as *const ()) },
    Export { name: "??1?$basic_ostream@GU?$char_traits@G@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::ostream::NON_DELETING_DTOR as *const ()) },
    Export { name: "??1?$basic_ostream@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(msvcp140::ostream::NON_DELETING_DTOR as *const ()) },
    Export { name: "??4?$basic_ostream@DU?$char_traits@D@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(msvcp140::ostream::char_assign as *const ()) },
    Export { name: "??4?$basic_ostream@GU?$char_traits@G@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(msvcp140::ostream::wide_assign as *const ()) },
    Export { name: "??4?$basic_ostream@_WU?$char_traits@_W@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(msvcp140::ostream::wide_assign as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@O@Z", ptr: Ptr(msvcp140::ostream::CHAR_LONG_DOUBLE) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAV?$basic_ios@DU?$char_traits@D@std@@@1@AEAV21@@Z@Z", ptr: Ptr(msvcp140::ostream::IOS_MANIP as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z", ptr: Ptr(msvcp140::ostream::char_transfer as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@F@Z", ptr: Ptr(msvcp140::ostream::short_i16 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@G@Z", ptr: Ptr(msvcp140::ostream::short_u16 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@H@Z", ptr: Ptr(msvcp140::ostream::short_i32 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@I@Z", ptr: Ptr(msvcp140::ostream::short_u32 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@J@Z", ptr: Ptr(msvcp140::ostream::short_i32 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@K@Z", ptr: Ptr(msvcp140::ostream::short_u32 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@M@Z", ptr: Ptr(msvcp140::ostream::SHORT_F32) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@N@Z", ptr: Ptr(msvcp140::ostream::SHORT_F64) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@O@Z", ptr: Ptr(msvcp140::ostream::SHORT_LONG_DOUBLE) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(msvcp140::ostream::stream_manip as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@P6AAEAV?$basic_ios@GU?$char_traits@G@std@@@1@AEAV21@@Z@Z", ptr: Ptr(msvcp140::ostream::IOS_MANIP as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(msvcp140::ostream::IOS_MANIP as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@@Z", ptr: Ptr(msvcp140::ostream::wide_transfer as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@PEBX@Z", ptr: Ptr(msvcp140::ostream::short_ptr as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@_J@Z", ptr: Ptr(msvcp140::ostream::short_i64 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@_K@Z", ptr: Ptr(msvcp140::ostream::short_u64 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@_N@Z", ptr: Ptr(msvcp140::ostream::short_bool as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@F@Z", ptr: Ptr(msvcp140::ostream::wide_i16 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@G@Z", ptr: Ptr(msvcp140::ostream::wide_u16 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@H@Z", ptr: Ptr(msvcp140::ostream::wide_i32 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@J@Z", ptr: Ptr(msvcp140::ostream::wide_i32 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@K@Z", ptr: Ptr(msvcp140::ostream::wide_u32 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@M@Z", ptr: Ptr(msvcp140::ostream::WIDE_F32) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@N@Z", ptr: Ptr(msvcp140::ostream::WIDE_F64) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@O@Z", ptr: Ptr(msvcp140::ostream::WIDE_LONG_DOUBLE) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(msvcp140::ostream::stream_manip as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAV?$basic_ios@_WU?$char_traits@_W@std@@@1@AEAV21@@Z@Z", ptr: Ptr(msvcp140::ostream::IOS_MANIP as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@@Z", ptr: Ptr(msvcp140::ostream::wide_transfer as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@PEBX@Z", ptr: Ptr(msvcp140::ostream::wide_ptr as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@_J@Z", ptr: Ptr(msvcp140::ostream::wide_i64 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@_K@Z", ptr: Ptr(msvcp140::ostream::wide_u64 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@_N@Z", ptr: Ptr(msvcp140::ostream::wide_bool as *const ()) },
    Export { name: "??_7?$basic_ostream@DU?$char_traits@D@std@@@std@@6B@", ptr: Ptr(msvcp140::ostream::CHAR_VTABLE.cast()) },
    Export { name: "??_7?$basic_ostream@GU?$char_traits@G@std@@@std@@6B@", ptr: Ptr(msvcp140::ostream::SHORT_VTABLE.cast()) },
    Export { name: "??_7?$basic_ostream@_WU?$char_traits@_W@std@@@std@@6B@", ptr: Ptr(msvcp140::ostream::WIDE_VTABLE.cast()) },
    Export { name: "??_8?$basic_ostream@DU?$char_traits@D@std@@@std@@7B@", ptr: Ptr(msvcp140::ostream::CHAR_VBTABLE.as_ptr().cast()) },
    Export { name: "??_8?$basic_ostream@GU?$char_traits@G@std@@@std@@7B@", ptr: Ptr(msvcp140::ostream::SHORT_VBTABLE.as_ptr().cast()) },
    Export { name: "??_8?$basic_ostream@_WU?$char_traits@_W@std@@@std@@7B@", ptr: Ptr(msvcp140::ostream::WIDE_VBTABLE.as_ptr().cast()) },
    Export { name: "??_D?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::ostream::vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::ostream::vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::ostream::vbase_dtor as *const ()) },
    Export { name: "?_Osfx@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::ostream::osfx as *const ()) },
    Export { name: "?flush@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(msvcp140::ostream::flush as *const ()) },
    Export { name: "?opfx@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA_NXZ", ptr: Ptr(msvcp140::ostream::opfx as *const ()) },
    Export { name: "?opfx@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAA_NXZ", ptr: Ptr(msvcp140::ostream::opfx as *const ()) },
    Export { name: "?opfx@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAA_NXZ", ptr: Ptr(msvcp140::ostream::opfx as *const ()) },
    Export { name: "?osfx@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::ostream::osfx as *const ()) },
    Export { name: "?osfx@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::ostream::osfx as *const ()) },
    Export { name: "?osfx@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::ostream::osfx as *const ()) },
    Export { name: "?put@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@G@Z", ptr: Ptr(msvcp140::ostream::wide_put as *const ()) },
    Export { name: "?put@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@_W@Z", ptr: Ptr(msvcp140::ostream::wide_put as *const ()) },
    Export { name: "?seekp@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(msvcp140::ostream::seekpos as *const ()) },
    Export { name: "?seekp@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(msvcp140::ostream::seekoff as *const ()) },
    Export { name: "?seekp@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(msvcp140::ostream::seekpos as *const ()) },
    Export { name: "?seekp@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(msvcp140::ostream::seekoff as *const ()) },
    Export { name: "?seekp@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(msvcp140::ostream::seekpos as *const ()) },
    Export { name: "?seekp@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(msvcp140::ostream::seekoff as *const ()) },
    Export { name: "?swap@?$basic_ostream@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(msvcp140::ostream::char_swap as *const ()) },
    Export { name: "?swap@?$basic_ostream@GU?$char_traits@G@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(msvcp140::ostream::wide_swap as *const ()) },
    Export { name: "?swap@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(msvcp140::ostream::wide_swap as *const ()) },
    Export { name: "?tellp@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(msvcp140::ostream::tellp as *const ()) },
    Export { name: "?tellp@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(msvcp140::ostream::tellp as *const ()) },
    Export { name: "?write@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@PEBG_J@Z", ptr: Ptr(msvcp140::ostream::wide_write as *const ()) },
    Export { name: "?write@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@PEB_W_J@Z", ptr: Ptr(msvcp140::ostream::wide_write as *const ()) },

    // Numeric output facets
    Export { name: "??0?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::num_put::narrow::ctor_locinfo as *const ()) },
    Export { name: "??0?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::num_put::narrow::ctor_refs as *const ()) },
    Export { name: "??0?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::num_put::short::ctor_locinfo as *const ()) },
    Export { name: "??0?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::num_put::short::ctor_refs as *const ()) },
    Export { name: "??0?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::num_put::wide::ctor_locinfo as *const ()) },
    Export { name: "??0?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::num_put::wide::ctor_refs as *const ()) },
    Export { name: "??1?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::facet_dtor as *const ()) },
    Export { name: "??1?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::facet_dtor as *const ()) },
    Export { name: "??1?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::facet_dtor as *const ()) },
    Export { name: "??_7?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@6B@", ptr: Ptr(msvcp140::num_put::narrow::TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@6B@", ptr: Ptr(msvcp140::num_put::short::TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@6B@", ptr: Ptr(msvcp140::num_put::wide::TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::num_put::narrow::ctor as *const ()) },
    Export { name: "??_F?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::num_put::short::ctor as *const ()) },
    Export { name: "??_F?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::num_put::wide::ctor as *const ()) },
    Export { name: "?_Ffmt@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAPEADPEADDH@Z", ptr: Ptr(msvcp140::num_put::ffmt::<false> as *const ()) },
    Export { name: "?_Ffmt@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAPEADPEADDH@Z", ptr: Ptr(msvcp140::num_put::ffmt::<false> as *const ()) },
    Export { name: "?_Ffmt@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAPEADPEADDH@Z", ptr: Ptr(msvcp140::num_put::ffmt::<false> as *const ()) },
    Export { name: "?_Fput@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBD_K@Z", ptr: Ptr(msvcp140::num_put::fput::<0> as *const ()) },
    Export { name: "?_Fput@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBD_K@Z", ptr: Ptr(msvcp140::num_put::fput::<2> as *const ()) },
    Export { name: "?_Fput@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEBD_K@Z", ptr: Ptr(msvcp140::num_put::fput::<1> as *const ()) },
    Export { name: "?_Getcat@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::num_put::char_getcat as *const ()) },
    Export { name: "?_Getcat@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::num_put::short_getcat as *const ()) },
    Export { name: "?_Getcat@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::num_put::wide_getcat as *const ()) },
    Export { name: "?_Ifmt@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAPEADPEADPEBDH@Z", ptr: Ptr(msvcp140::num_put::ifmt as *const ()) },
    Export { name: "?_Ifmt@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAPEADPEADPEBDH@Z", ptr: Ptr(msvcp140::num_put::ifmt as *const ()) },
    Export { name: "?_Ifmt@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAPEADPEADPEBDH@Z", ptr: Ptr(msvcp140::num_put::ifmt as *const ()) },
    Export { name: "?_Init@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::numeric::init as *const ()) },
    Export { name: "?_Init@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::numeric::init as *const ()) },
    Export { name: "?_Init@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::numeric::init as *const ()) },
    Export { name: "?_Iput@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEAD_K@Z", ptr: Ptr(msvcp140::num_put::narrow::iput as *const ()) },
    Export { name: "?_Iput@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEAD_K@Z", ptr: Ptr(msvcp140::num_put::short::iput as *const ()) },
    Export { name: "?_Iput@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEAD_K@Z", ptr: Ptr(msvcp140::num_put::wide::iput as *const ()) },
    Export { name: "?_Put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@PEBD_K@Z", ptr: Ptr(msvcp140::num_put::put_text::<false> as *const ()) },
    Export { name: "?_Put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@PEBG_K@Z", ptr: Ptr(msvcp140::num_put::put_text::<true> as *const ()) },
    Export { name: "?_Put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@PEB_W_K@Z", ptr: Ptr(msvcp140::num_put::put_text::<true> as *const ()) },
    Export { name: "?_Rep@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@D_K@Z", ptr: Ptr(msvcp140::num_put::rep::<false> as *const ()) },
    Export { name: "?_Rep@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@G_K@Z", ptr: Ptr(msvcp140::num_put::rep::<true> as *const ()) },
    Export { name: "?_Rep@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@_W_K@Z", ptr: Ptr(msvcp140::num_put::rep::<true> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DJ@Z", ptr: Ptr(msvcp140::num_put::narrow::do_put::<9> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DK@Z", ptr: Ptr(msvcp140::num_put::narrow::do_put::<8> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DN@Z", ptr: Ptr(msvcp140::num_put::narrow::do_put::<5> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DO@Z", ptr: Ptr(msvcp140::num_put::narrow::do_put::<4> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBX@Z", ptr: Ptr(msvcp140::num_put::narrow::do_put::<3> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@D_J@Z", ptr: Ptr(msvcp140::num_put::narrow::do_put::<7> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@D_K@Z", ptr: Ptr(msvcp140::num_put::narrow::do_put::<6> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@D_N@Z", ptr: Ptr(msvcp140::num_put::narrow::do_put::<10> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GJ@Z", ptr: Ptr(msvcp140::num_put::short::do_put::<9> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GK@Z", ptr: Ptr(msvcp140::num_put::short::do_put::<8> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GN@Z", ptr: Ptr(msvcp140::num_put::short::do_put::<5> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GO@Z", ptr: Ptr(msvcp140::num_put::short::do_put::<4> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBX@Z", ptr: Ptr(msvcp140::num_put::short::do_put::<3> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@G_J@Z", ptr: Ptr(msvcp140::num_put::short::do_put::<7> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@G_K@Z", ptr: Ptr(msvcp140::num_put::short::do_put::<6> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@G_N@Z", ptr: Ptr(msvcp140::num_put::short::do_put::<10> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WJ@Z", ptr: Ptr(msvcp140::num_put::wide::do_put::<9> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WK@Z", ptr: Ptr(msvcp140::num_put::wide::do_put::<8> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WN@Z", ptr: Ptr(msvcp140::num_put::wide::do_put::<5> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WO@Z", ptr: Ptr(msvcp140::num_put::wide::do_put::<4> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEBX@Z", ptr: Ptr(msvcp140::num_put::wide::do_put::<3> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_W_J@Z", ptr: Ptr(msvcp140::num_put::wide::do_put::<7> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_W_K@Z", ptr: Ptr(msvcp140::num_put::wide::do_put::<6> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_W_N@Z", ptr: Ptr(msvcp140::num_put::wide::do_put::<10> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DJ@Z", ptr: Ptr(msvcp140::num_put::put::<9> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DK@Z", ptr: Ptr(msvcp140::num_put::put::<8> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DN@Z", ptr: Ptr(msvcp140::num_put::put::<5> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DO@Z", ptr: Ptr(msvcp140::num_put::put::<4> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBX@Z", ptr: Ptr(msvcp140::num_put::put::<3> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@D_J@Z", ptr: Ptr(msvcp140::num_put::put::<7> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@D_K@Z", ptr: Ptr(msvcp140::num_put::put::<6> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@D_N@Z", ptr: Ptr(msvcp140::num_put::put::<10> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GJ@Z", ptr: Ptr(msvcp140::num_put::put::<9> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GK@Z", ptr: Ptr(msvcp140::num_put::put::<8> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GN@Z", ptr: Ptr(msvcp140::num_put::put::<5> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GO@Z", ptr: Ptr(msvcp140::num_put::put::<4> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBX@Z", ptr: Ptr(msvcp140::num_put::put::<3> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@G_J@Z", ptr: Ptr(msvcp140::num_put::put::<7> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@G_K@Z", ptr: Ptr(msvcp140::num_put::put::<6> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@G_N@Z", ptr: Ptr(msvcp140::num_put::put::<10> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WJ@Z", ptr: Ptr(msvcp140::num_put::put::<9> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WK@Z", ptr: Ptr(msvcp140::num_put::put::<8> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WN@Z", ptr: Ptr(msvcp140::num_put::put::<5> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WO@Z", ptr: Ptr(msvcp140::num_put::put::<4> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEBX@Z", ptr: Ptr(msvcp140::num_put::put::<3> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_W_J@Z", ptr: Ptr(msvcp140::num_put::put::<7> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_W_K@Z", ptr: Ptr(msvcp140::num_put::put::<6> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_W_N@Z", ptr: Ptr(msvcp140::num_put::put::<10> as *const ()) },

    // File stream opening
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEBGHH@Z", ptr: Ptr(msvcp140::fiopen::wide as *const ()) },

    // Standard stream registration
    Export { name: "?_Addstd@ios_base@std@@SAXPEAV12@@Z", ptr: Ptr(msvcp140::ios::add_std as *const ()) },

    // Additional time parsing and ctype overloads
    Export { name: "??$_Getvals@_W@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEAAX_WAEBV_Locinfo@1@@Z", ptr: Ptr(msvcp140::time_get::getvals_wide as *const ()) },
    Export { name: "??$_Getvals@_W@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAAX_WAEBV_Locinfo@1@@Z", ptr: Ptr(msvcp140::time_get::getvals_wide as *const ()) },
    Export { name: "??$_Getvals@_W@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAAX_WAEBV_Locinfo@1@@Z", ptr: Ptr(msvcp140::time_get::getvals_wide as *const ()) },
    Export { name: "??0?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAA@PEBD_K@Z", ptr: Ptr(msvcp140::time_get::short::ctor_name as *const ()) },
    Export { name: "??0?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(msvcp140::time_get::short::ctor_locinfo as *const ()) },
    Export { name: "??0?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::time_get::short::ctor_refs as *const ()) },
    Export { name: "??1?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(msvcp140::time_get::dtor as *const ()) },
    Export { name: "??_7?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@6B@", ptr: Ptr(msvcp140::time_get::short::VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(msvcp140::time_get::short::ctor as *const ()) },
    Export { name: "?_Getcat@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(msvcp140::time_get::short_getcat as *const ()) },
    Export { name: "?_Getfmt@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@PEBD@Z", ptr: Ptr(msvcp140::time_get::short::getfmt as *const ()) },
    Export { name: "?_Getint@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@0HHAEAHAEBV?$ctype@D@2@@Z", ptr: Ptr(msvcp140::time_get::narrow::getint as *const ()) },
    Export { name: "?_Getint@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@0HHAEAHAEBV?$ctype@G@2@@Z", ptr: Ptr(msvcp140::time_get::short::getint as *const ()) },
    Export { name: "?_Getint@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@0HHAEAHAEBV?$ctype@_W@2@@Z", ptr: Ptr(msvcp140::time_get::wide::getint as *const ()) },
    Export { name: "?_Init@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(msvcp140::time_get::short::init as *const ()) },
    Export { name: "?_Tidy@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEAAXXZ", ptr: Ptr(msvcp140::time_get::tidy as *const ()) },
    Export { name: "?date_order@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AW4dateorder@time_base@2@XZ", ptr: Ptr(msvcp140::time_get::date_order as *const ()) },
    Export { name: "?do_date_order@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AW4dateorder@time_base@2@XZ", ptr: Ptr(msvcp140::time_get::do_date_order as *const ()) },
    Export { name: "?do_get@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z", ptr: Ptr(msvcp140::time_get::short::do_get as *const ()) },
    Export { name: "?do_get_date@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::short::do_get_date as *const ()) },
    Export { name: "?do_get_monthname@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::short::do_get_monthname as *const ()) },
    Export { name: "?do_get_time@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::short::do_get_time as *const ()) },
    Export { name: "?do_get_weekday@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::short::do_get_weekday as *const ()) },
    Export { name: "?do_get_year@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::short::do_get_year as *const ()) },
    Export { name: "?get@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z", ptr: Ptr(msvcp140::time_get::short::get as *const ()) },
    Export { name: "?get@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@PEBG4@Z", ptr: Ptr(msvcp140::time_get::short::get_fmt as *const ()) },
    Export { name: "?get_date@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::short::get_date as *const ()) },
    Export { name: "?get_monthname@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::short::get_monthname as *const ()) },
    Export { name: "?get_time@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::short::get_time as *const ()) },
    Export { name: "?get_weekday@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::short::get_weekday as *const ()) },
    Export { name: "?get_year@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(msvcp140::time_get::short::get_year as *const ()) },
    Export { name: "?id@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_TIME_GET_G as *const _ as *const ()) },

    // Locale family builders
    Export { name: "?_Makeushloc@_Locimp@locale@std@@CAXAEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(msvcp140::locale::make::make_one::<140, b'G'> as *const ()) },
    Export { name: "?_Makewloc@_Locimp@locale@std@@CAXAEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(msvcp140::locale::make::make_one::<140, b'W'> as *const ()) },
    Export { name: "?_Makexloc@_Locimp@locale@std@@CAXAEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(msvcp140::locale::make::make_one::<140, b'D'> as *const ()) },

    // Standard stream objects and pointer cells
    Export { name: "?_Ptr_cerr@std@@3PEAV?$basic_ostream@DU?$char_traits@D@std@@@1@EA", ptr: Ptr(msvcp140::standard::pointer(140, msvcp140::locale::Kind::Char, 2).cast()) },
    Export { name: "?_Ptr_cin@std@@3PEAV?$basic_istream@DU?$char_traits@D@std@@@1@EA", ptr: Ptr(msvcp140::standard::pointer(140, msvcp140::locale::Kind::Char, 0).cast()) },
    Export { name: "?_Ptr_clog@std@@3PEAV?$basic_ostream@DU?$char_traits@D@std@@@1@EA", ptr: Ptr(msvcp140::standard::pointer(140, msvcp140::locale::Kind::Char, 3).cast()) },
    Export { name: "?_Ptr_cout@std@@3PEAV?$basic_ostream@DU?$char_traits@D@std@@@1@EA", ptr: Ptr(msvcp140::standard::pointer(140, msvcp140::locale::Kind::Char, 1).cast()) },
    Export { name: "?_Ptr_wcerr@std@@3PEAV?$basic_ostream@GU?$char_traits@G@std@@@1@EA", ptr: Ptr(msvcp140::standard::pointer(140, msvcp140::locale::Kind::Short, 2).cast()) },
    Export { name: "?_Ptr_wcerr@std@@3PEAV?$basic_ostream@_WU?$char_traits@_W@std@@@1@EA", ptr: Ptr(msvcp140::standard::pointer(140, msvcp140::locale::Kind::Wide, 2).cast()) },
    Export { name: "?_Ptr_wcin@std@@3PEAV?$basic_istream@GU?$char_traits@G@std@@@1@EA", ptr: Ptr(msvcp140::standard::pointer(140, msvcp140::locale::Kind::Short, 0).cast()) },
    Export { name: "?_Ptr_wcin@std@@3PEAV?$basic_istream@_WU?$char_traits@_W@std@@@1@EA", ptr: Ptr(msvcp140::standard::pointer(140, msvcp140::locale::Kind::Wide, 0).cast()) },
    Export { name: "?_Ptr_wclog@std@@3PEAV?$basic_ostream@GU?$char_traits@G@std@@@1@EA", ptr: Ptr(msvcp140::standard::pointer(140, msvcp140::locale::Kind::Short, 3).cast()) },
    Export { name: "?_Ptr_wclog@std@@3PEAV?$basic_ostream@_WU?$char_traits@_W@std@@@1@EA", ptr: Ptr(msvcp140::standard::pointer(140, msvcp140::locale::Kind::Wide, 3).cast()) },
    Export { name: "?_Ptr_wcout@std@@3PEAV?$basic_ostream@GU?$char_traits@G@std@@@1@EA", ptr: Ptr(msvcp140::standard::pointer(140, msvcp140::locale::Kind::Short, 1).cast()) },
    Export { name: "?_Ptr_wcout@std@@3PEAV?$basic_ostream@_WU?$char_traits@_W@std@@@1@EA", ptr: Ptr(msvcp140::standard::pointer(140, msvcp140::locale::Kind::Wide, 1).cast()) },

    // PPL guest stack capture
    Export { name: "?CaptureCallstack@platform@details@Concurrency@@YA_KPEAPEAX_K1@Z", ptr: Ptr(crate::msvcrt::capture::capture_callstack as *const ()) },

    // Message catalog facets
    Export { name: "?id@?$messages@D@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MESSAGES_D as *const _ as *const ()) },
    Export { name: "?id@?$messages@G@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MESSAGES_G as *const _ as *const ()) },
    Export { name: "?id@?$messages@_W@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MESSAGES_W as *const _ as *const ()) },

    // Unhandled task exception reporting
    Export { name: "?_ReportUnobservedException@details@Concurrency@@YAXXZ", ptr: Ptr(msvcp140::report_unobserved_exception as *const ()) },

    // Locales and facets
    Export { name: "??0?$_Yarn@D@std@@QEAA@AEBV01@@Z", ptr: Ptr(msvcp140::locale::yarn_char_copy as *const ()) },
    Export { name: "??0?$_Yarn@D@std@@QEAA@PEBD@Z", ptr: Ptr(msvcp140::locale::yarn_char_from as *const ()) },
    Export { name: "??0?$_Yarn@D@std@@QEAA@XZ", ptr: Ptr(msvcp140::locale::yarn_char_ctor as *const ()) },
    Export { name: "??0?$_Yarn@G@std@@QEAA@AEBV01@@Z", ptr: Ptr(msvcp140::locale::yarn_wide_copy as *const ()) },
    Export { name: "??0?$_Yarn@G@std@@QEAA@PEBG@Z", ptr: Ptr(msvcp140::locale::yarn_wide_from as *const ()) },
    Export { name: "??0?$_Yarn@G@std@@QEAA@XZ", ptr: Ptr(msvcp140::locale::yarn_wide_ctor as *const ()) },
    Export { name: "??0?$_Yarn@_W@std@@QEAA@AEBV01@@Z", ptr: Ptr(msvcp140::locale::yarn_wide_copy as *const ()) },
    Export { name: "??0?$_Yarn@_W@std@@QEAA@PEB_W@Z", ptr: Ptr(msvcp140::locale::yarn_wide_from as *const ()) },
    Export { name: "??0?$_Yarn@_W@std@@QEAA@XZ", ptr: Ptr(msvcp140::locale::yarn_wide_ctor as *const ()) },
    Export { name: "??0_Facet_base@std@@QEAA@AEBV01@@Z", ptr: Ptr(msvcp140::locale::facet_base::copy::<true> as *const ()) },
    Export { name: "??0_Facet_base@std@@QEAA@XZ", ptr: Ptr(msvcp140::locale::facet_base::ctor::<true> as *const ()) },
    Export { name: "??0_Locimp@locale@std@@AEAA@AEBV012@@Z", ptr: Ptr(msvcp140::locale::locimp_copy as *const ()) },
    Export { name: "??0_Locimp@locale@std@@AEAA@_N@Z", ptr: Ptr(msvcp140::locale::locimp_ctor as *const ()) },
    Export { name: "??0_Timevec@std@@QEAA@AEBV01@@Z", ptr: Ptr(msvcp140::locale::timevec_copy as *const ()) },
    Export { name: "??0_Timevec@std@@QEAA@PEAX@Z", ptr: Ptr(msvcp140::locale::timevec_from as *const ()) },
    Export { name: "??0id@locale@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::locale::id_from as *const ()) },
    Export { name: "??1?$_Yarn@D@std@@QEAA@XZ", ptr: Ptr(msvcp140::locale::yarn_tidy as *const ()) },
    Export { name: "??1?$_Yarn@G@std@@QEAA@XZ", ptr: Ptr(msvcp140::locale::yarn_tidy as *const ()) },
    Export { name: "??1?$_Yarn@_W@std@@QEAA@XZ", ptr: Ptr(msvcp140::locale::yarn_tidy as *const ()) },
    Export { name: "??1_Facet_base@std@@UEAA@XZ", ptr: Ptr(msvcp140::locale::facet_base::destroy as *const ()) },
    Export { name: "??1_Locimp@locale@std@@MEAA@XZ", ptr: Ptr(msvcp140::locale::locimp_destroy as *const ()) },
    Export { name: "??1_Timevec@std@@QEAA@XZ", ptr: Ptr(msvcp140::locale::timevec_dtor as *const ()) },
    Export { name: "??4?$_Yarn@D@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(msvcp140::locale::yarn_char_assign as *const ()) },
    Export { name: "??4?$_Yarn@G@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(msvcp140::locale::yarn_wide_assign as *const ()) },
    Export { name: "??4?$_Yarn@G@std@@QEAAAEAV01@PEBG@Z", ptr: Ptr(msvcp140::locale::yarn_wide_set as *const ()) },
    Export { name: "??4?$_Yarn@_W@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(msvcp140::locale::yarn_wide_assign as *const ()) },
    Export { name: "??4?$_Yarn@_W@std@@QEAAAEAV01@PEB_W@Z", ptr: Ptr(msvcp140::locale::yarn_wide_set as *const ()) },
    Export { name: "??4_Facet_base@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(msvcp140::locale::facet_base::assign as *const ()) },
    Export { name: "??4_Timevec@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(msvcp140::locale::timevec_assign as *const ()) },
    Export { name: "??_7_Facet_base@std@@6B@", ptr: Ptr(msvcp140::locale::facet_base::VC14.slots.as_ptr() as *const ()) },
    Export { name: "??_7_Locimp@locale@std@@6B@", ptr: Ptr(msvcp140::locale::LOCIMP_TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7facet@locale@std@@6B@", ptr: Ptr(msvcp140::locale::FACET_TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F_Locinfo@std@@QEAAXXZ", ptr: Ptr(msvcp140::locale::locinfo_default as *const ()) },
    Export { name: "??_F_Timevec@std@@QEAAXXZ", ptr: Ptr(msvcp140::locale::timevec_ctor as *const ()) },
    Export { name: "??_Ffacet@locale@std@@QEAAXXZ", ptr: Ptr(msvcp140::locale::facet_default as *const ()) },
    Export { name: "??_Fid@locale@std@@QEAAXXZ", ptr: Ptr(msvcp140::locale::id_default as *const ()) },
    Export { name: "?_Addcats@_Locinfo@std@@QEAAAEAV12@HPEBD@Z", ptr: Ptr(msvcp140::locale::locinfo_addcats as *const ()) },
    Export { name: "?_C_str@?$_Yarn@D@std@@QEBAPEBDXZ", ptr: Ptr(msvcp140::locale::yarn_char_str as *const ()) },
    Export { name: "?_C_str@?$_Yarn@G@std@@QEBAPEBGXZ", ptr: Ptr(msvcp140::locale::yarn_wide_str as *const ()) },
    Export { name: "?_C_str@?$_Yarn@_W@std@@QEBAPEB_WXZ", ptr: Ptr(msvcp140::locale::yarn_wide_str as *const ()) },
    Export { name: "?_Clocptr@_Locimp@locale@std@@0PEAV123@EA", ptr: Ptr(&msvcp140::locale::CLASSIC.imp as *const _ as *const ()) },
    Export { name: "?_Empty@?$_Yarn@D@std@@QEBA_NXZ", ptr: Ptr(msvcp140::locale::yarn_empty as *const ()) },
    Export { name: "?_Empty@?$_Yarn@G@std@@QEBA_NXZ", ptr: Ptr(msvcp140::locale::yarn_empty as *const ()) },
    Export { name: "?_Empty@?$_Yarn@_W@std@@QEBA_NXZ", ptr: Ptr(msvcp140::locale::yarn_empty as *const ()) },
    Export { name: "?_Getcat@facet@locale@std@@SA_KPEAPEBV123@PEBV23@@Z", ptr: Ptr(msvcp140::locale::facet_getcat as *const ()) },
    Export { name: "?_Getctype@_Locinfo@std@@QEBA?AU_Ctypevec@@XZ", ptr: Ptr(msvcp140::locale::locinfo_getctype as *const ()) },
    Export { name: "?_Getdateorder@_Locinfo@std@@QEBAHXZ", ptr: Ptr(msvcp140::locale::locinfo_dateorder as *const ()) },
    Export { name: "?_Getdays@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(msvcp140::locale::locinfo_days as *const ()) },
    Export { name: "?_Getmonths@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(msvcp140::locale::locinfo_months as *const ()) },
    Export { name: "?_Getptr@_Timevec@std@@QEBAPEAXXZ", ptr: Ptr(msvcp140::locale::timevec_get as *const ()) },
    Export { name: "?_Gettnames@_Locinfo@std@@QEBA?AV_Timevec@2@XZ", ptr: Ptr(msvcp140::locale::locinfo_tnames as *const ()) },
    Export { name: "?_Locimp_ctor@_Locimp@locale@std@@CAXPEAV123@AEBV123@@Z", ptr: Ptr(msvcp140::locale::locimp_copy as *const ()) },
    Export { name: "?_Locimp_dtor@_Locimp@locale@std@@CAXPEAV123@@Z", ptr: Ptr(msvcp140::locale::locimp_destroy as *const ()) },
    Export { name: "?_Locinfo_Addcats@_Locinfo@std@@SAAEAV12@PEAV12@HPEBD@Z", ptr: Ptr(msvcp140::locale::locinfo_addcats as *const ()) },
    Export { name: "?_Locinfo_ctor@_Locinfo@std@@SAXPEAV12@HPEBD@Z", ptr: Ptr(msvcp140::locale::locinfo_from_category as *const ()) },
    Export { name: "?_Locinfo_ctor@_Locinfo@std@@SAXPEAV12@PEBD@Z", ptr: Ptr(msvcp140::locale::locinfo_from as *const ()) },
    Export { name: "?_Locinfo_dtor@_Locinfo@std@@SAXPEAV12@@Z", ptr: Ptr(msvcp140::locale::locinfo_destroy as *const ()) },
    Export { name: "?_Setgloballocale@locale@std@@CAXPEAX@Z", ptr: Ptr(msvcp140::locale::set_global as *const ()) },
    Export { name: "?_Tidy@?$_Yarn@D@std@@AEAAXXZ", ptr: Ptr(msvcp140::locale::yarn_tidy as *const ()) },
    Export { name: "?_Tidy@?$_Yarn@G@std@@AEAAXXZ", ptr: Ptr(msvcp140::locale::yarn_tidy as *const ()) },
    Export { name: "?_Tidy@?$_Yarn@_W@std@@AEAAXXZ", ptr: Ptr(msvcp140::locale::yarn_tidy as *const ()) },
    Export { name: "?_W_Gettnames@_Locinfo@std@@QEBA?AV_Timevec@2@XZ", ptr: Ptr(msvcp140::locale::locinfo_wtnames as *const ()) },
    Export { name: "?c_str@?$_Yarn@G@std@@QEBAPEBGXZ", ptr: Ptr(msvcp140::locale::yarn_wide_str as *const ()) },
    Export { name: "?c_str@?$_Yarn@_W@std@@QEBAPEB_WXZ", ptr: Ptr(msvcp140::locale::yarn_wide_str as *const ()) },
    Export { name: "?classic@locale@std@@SAAEBV12@XZ", ptr: Ptr(msvcp140::locale::locale_classic as *const ()) },
    Export { name: "?empty@?$_Yarn@D@std@@QEBA_NXZ", ptr: Ptr(msvcp140::locale::yarn_empty as *const ()) },
    Export { name: "?empty@?$_Yarn@G@std@@QEBA_NXZ", ptr: Ptr(msvcp140::locale::yarn_empty as *const ()) },
    Export { name: "?empty@?$_Yarn@_W@std@@QEBA_NXZ", ptr: Ptr(msvcp140::locale::yarn_empty as *const ()) },
    Export { name: "?empty@locale@std@@SA?AV12@XZ", ptr: Ptr(msvcp140::locale::locale_empty as *const ()) },
    Export { name: "?global@locale@std@@SA?AV12@AEBV12@@Z", ptr: Ptr(msvcp140::locale::locale_global as *const ()) },
    Export { name: "?id@?$collate@G@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_COLLATE_G as *const _ as *const ()) },
    Export { name: "?id@?$collate@_W@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_COLLATE_W as *const _ as *const ()) },
    Export { name: "?id@?$ctype@G@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_CTYPE_G as *const _ as *const ()) },
    Export { name: "?id@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_NUM_GET_D as *const _ as *const ()) },
    Export { name: "?id@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_NUM_GET_G as *const _ as *const ()) },
    Export { name: "?id@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_NUM_GET_W as *const _ as *const ()) },
    Export { name: "?id@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_NUM_PUT_D as *const _ as *const ()) },
    Export { name: "?id@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_NUM_PUT_G as *const _ as *const ()) },
    Export { name: "?id@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_NUM_PUT_W as *const _ as *const ()) },
    Export { name: "?id@?$numpunct@G@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_NUMPUNCT_G as *const _ as *const ()) },
    Export { name: "?id@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_TIME_GET_D as *const _ as *const ()) },
    Export { name: "?id@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_TIME_GET_W as *const _ as *const ()) },
    Export { name: "?id@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_TIME_PUT_G as *const _ as *const ()) },
    Export { name: "?id@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_TIME_PUT_W as *const _ as *const ()) },

    // Currency punctuation facets
    Export { name: "?id@?$moneypunct@D$00@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MONEYPUNCT_INTL_D as *const _ as *const ()) },
    Export { name: "?id@?$moneypunct@D$0A@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MONEYPUNCT_D as *const _ as *const ()) },
    Export { name: "?id@?$moneypunct@G$00@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MONEYPUNCT_INTL_G as *const _ as *const ()) },
    Export { name: "?id@?$moneypunct@G$0A@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MONEYPUNCT_G as *const _ as *const ()) },
    Export { name: "?id@?$moneypunct@_W$00@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MONEYPUNCT_INTL_W as *const _ as *const ()) },
    Export { name: "?id@?$moneypunct@_W$0A@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MONEYPUNCT_W as *const _ as *const ()) },
    Export { name: "?intl@?$moneypunct@D$00@std@@2_NB", ptr: Ptr(&msvcp140::money::INTL_D as *const _ as *const ()) },
    Export { name: "?intl@?$moneypunct@D$0A@@std@@2_NB", ptr: Ptr(&msvcp140::money::LOCAL_D as *const _ as *const ()) },
    Export { name: "?intl@?$moneypunct@G$00@std@@2_NB", ptr: Ptr(&msvcp140::money::INTL_G as *const _ as *const ()) },
    Export { name: "?intl@?$moneypunct@G$0A@@std@@2_NB", ptr: Ptr(&msvcp140::money::LOCAL_G as *const _ as *const ()) },
    Export { name: "?intl@?$moneypunct@_W$00@std@@2_NB", ptr: Ptr(&msvcp140::money::INTL_W as *const _ as *const ()) },
    Export { name: "?intl@?$moneypunct@_W$0A@@std@@2_NB", ptr: Ptr(&msvcp140::money::LOCAL_W as *const _ as *const ()) },

    // Allocation, iterator and runtime support
    Export { name: "?_Winerror_message@std@@YAKKPEADK@Z", ptr: Ptr(msvcp140::support::winerror_message as *const ()) },
    Export { name: "?get_new_handler@std@@YAP6AXXZXZ", ptr: Ptr(msvcp140::support::get_new_handler::<140> as *const ()) },
    Export { name: "?set_new_handler@std@@YAP6AXXZP6AXXZ@Z", ptr: Ptr(msvcp140::support::set_new_handler::<140> as *const ()) },

    // Monetary input and output facet identifiers
    Export { name: "?id@?$money_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MONEY_GET_D as *const _ as *const ()) },
    Export { name: "?id@?$money_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MONEY_GET_G as *const _ as *const ()) },
    Export { name: "?id@?$money_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MONEY_GET_W as *const _ as *const ()) },
    Export { name: "?id@?$money_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MONEY_PUT_D as *const _ as *const ()) },
    Export { name: "?id@?$money_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MONEY_PUT_G as *const _ as *const ()) },
    Export { name: "?id@?$money_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::locale::ID_MONEY_PUT_W as *const _ as *const ()) },

    // Desktop task context operations
    Export { name: "?_Assign@_ContextCallback@details@Concurrency@@AEAAXPEAX@Z", ptr: Ptr(msvcp140::desktop_assign_context as *const ()) },
    Export { name: "?_IsNonBlockingThread@_Task_impl_base@details@Concurrency@@SA_NXZ", ptr: Ptr(msvcp140::is_current_origin_sta as *const ()) },

    // Linear congruential arithmetic
    Export { name: "?_MP_Add@std@@YAXQEA_K_K@Z", ptr: Ptr(msvcp140::multprec::add as *const ()) },
    Export { name: "?_MP_Get@std@@YA_KQEA_K@Z", ptr: Ptr(msvcp140::multprec::get as *const ()) },
    Export { name: "?_MP_Mul@std@@YAXQEA_K_K1@Z", ptr: Ptr(msvcp140::multprec::mul as *const ()) },
    Export { name: "?_MP_Rem@std@@YAXQEA_K_K@Z", ptr: Ptr(msvcp140::multprec::rem::<0> as *const ()) },

    // MSVC binary64 long double and scaled conversions
    Export { name: "_LExp", ptr: Ptr(crate::bridge_entry!(mpw_exp)) },
    Export { name: "_WStod", ptr: Ptr(msvcp140::wide_parse::wstod as *const ()) },
    Export { name: "_WStodx", ptr: Ptr(msvcp140::wide_parse::wstodx as *const ()) },
    Export { name: "_WStof", ptr: Ptr(msvcp140::wide_parse::wstof as *const ()) },
    Export { name: "_WStofx", ptr: Ptr(msvcp140::wide_parse::wstofx as *const ()) },
    Export { name: "_WStold", ptr: Ptr(msvcp140::wide_parse::wstod as *const ()) },
    Export { name: "_WStoldx", ptr: Ptr(msvcp140::wide_parse::wstodx as *const ()) },

    // SRW desktop compatibility and recursive critical sections
    Export { name: "_Mtx_timedlock", ptr: Ptr(msvcp140::desktop::timed_lock as *const ()) },
    Export { name: "_Mtxinit", ptr: Ptr(msvcp140::desktop::init_recursive as *const ()) },
    Export { name: "_Mtxdst", ptr: Ptr(crate::sync::DeleteCriticalSection as *const ()) },
    Export { name: "_Mtxlock", ptr: Ptr(crate::sync::EnterCriticalSection as *const ()) },
    Export { name: "_Mtxunlock", ptr: Ptr(crate::sync::LeaveCriticalSection as *const ()) },
    Export { name: "__set_stl_sync_api_mode", ptr: Ptr(msvcp140::desktop::set_sync_api_mode as *const ()) },
    Export { name: "_Thrd_exit", ptr: Ptr(msvcp140::desktop::thread_exit as *const ()) },
    Export { name: "_Thrd_abort", ptr: Ptr(msvcp140::desktop::thread_abort as *const ()) },

    // C++ exception helpers with the VC14 throw descriptors
    Export { name: "?_Xoverflow_error@std@@YAXPEBD@Z", ptr: Ptr(msvcp140::xoverflow_error as *const ()) },
    Export { name: "?_Throw_Cpp_error@std@@YAXH@Z", ptr: Ptr(msvcp140::throw_cpp_error as *const ()) },

    // STL initialization, private wrapup and critical sections
    Export { name: "?_Atexit@@YAXP6AXXZ@Z", ptr: Ptr(msvcp140::legacy::startup::atexit::<0> as *const ()) },

    // Numeric alphabets, stream initialization and time facets
    Export { name: "??0_UShinit@std@@QEAA@XZ", ptr: Ptr(msvcp140::ios::ushort_ctor::<140> as *const ()) },
    Export { name: "??0time_base@std@@QEAA@_K@Z", ptr: Ptr(msvcp140::time_get::base::ctor::<140> as *const ()) },
    Export { name: "??1_UShinit@std@@QEAA@XZ", ptr: Ptr(msvcp140::ios::ushort_dtor::<140> as *const ()) },
    Export { name: "??1time_base@std@@UEAA@XZ", ptr: Ptr(msvcp140::time_get::base::dtor::<140> as *const ()) },
    Export { name: "??4?$_Iosb@H@std@@QEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(msvcp140::ios::init_assign as *const ()) },
    Export { name: "??4?$_Iosb@H@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(msvcp140::ios::init_assign as *const ()) },
    Export { name: "??4_Crt_new_delete@std@@QEAAAEAU01@$$QEAU01@@Z", ptr: Ptr(msvcp140::ios::init_assign as *const ()) },
    Export { name: "??4_Crt_new_delete@std@@QEAAAEAU01@AEBU01@@Z", ptr: Ptr(msvcp140::ios::init_assign as *const ()) },
    Export { name: "??4_Init_locks@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(msvcp140::ios::init_assign as *const ()) },
    Export { name: "??4_UShinit@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(msvcp140::ios::init_assign as *const ()) },
    Export { name: "??_7time_base@std@@6B@", ptr: Ptr(msvcp140::time_get::base::VC14.slots.as_ptr() as *const ()) },
    Export { name: "??_Ftime_base@std@@QEAAXXZ", ptr: Ptr(msvcp140::time_get::base::init::<140> as *const ()) },
    Export { name: "?_Init_cnt@_UShinit@std@@0HA", ptr: Ptr(msvcp140::ios::short_count(140).as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getffld@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@3@1AEAVios_base@3@PEAH@Z@4QBDB", ptr: Ptr(msvcp140::num_get::DEC_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getffld@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@3@1AEAVios_base@3@PEAH@Z@4QBDB", ptr: Ptr(msvcp140::num_get::DEC_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getffld@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@3@1AEAVios_base@3@PEAH@Z@4QBDB", ptr: Ptr(msvcp140::num_get::DEC_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getffldx@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@3@1AEAVios_base@3@PEAH@Z@4QBDB", ptr: Ptr(msvcp140::num_get::HEX_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getffldx@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@3@1AEAVios_base@3@PEAH@Z@4QBDB", ptr: Ptr(msvcp140::num_get::HEX_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getffldx@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@3@1AEAVios_base@3@PEAH@Z@4QBDB", ptr: Ptr(msvcp140::num_get::HEX_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getifld@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@3@1HAEBVlocale@3@@Z@4QBDB", ptr: Ptr(msvcp140::num_get::INT_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getifld@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@3@1HAEBVlocale@3@@Z@4QBDB", ptr: Ptr(msvcp140::num_get::INT_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getifld@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@3@1HAEBVlocale@3@@Z@4QBDB", ptr: Ptr(msvcp140::num_get::INT_SOURCE.as_ptr() as *const ()) },

    // CRT conversions, diagnostics and experimental filesystem
    Export { name: "?_Rng_abort@std@@YAXPEBD@Z", ptr: Ptr(msvcp140::support::diagnostic_abort::<140> as *const ()) },
    Export { name: "_Chmod", ptr: Ptr(msvcp140::filesystem::chmod as *const ()) },
    Export { name: "_Hard_links", ptr: Ptr(msvcp140::filesystem::hard_links as *const ()) },
    Export { name: "_Statvfs", ptr: Ptr(msvcp140::filesystem::space as *const ()) },
    Export { name: "_Symlink_get", ptr: Ptr(msvcp140::filesystem::symlink_get as *const ()) },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_exports_unique_and_non_null() {
        let mut seen = std::collections::HashSet::new();
        for e in EXTRA_EXPORTS {
            assert!(seen.insert(e.name), "duplicate export: {}", e.name);
            assert!(!e.ptr.0.is_null(), "null export: {}", e.name);
        }
        assert!(EXTRA_EXPORTS.len() >= 350);
    }

    #[test]
    fn forwarded_msvcp140_entries_resolve() {
        unsafe {
            for dll in ["msvcp140.dll", "msvcp_win.dll"] {
                let get_error: unsafe extern "win64" fn(i32) -> *const std::ffi::c_char =
                    std::mem::transmute(crate::lookup(dll, "?_Syserror_map@std@@YAPEBDH@Z").unwrap());
                assert_eq!(std::ffi::CStr::from_ptr(get_error(2)), c"no such file or directory");
                assert_eq!(std::ffi::CStr::from_ptr(get_error(-1)), c"unknown error");
                assert!(crate::lookup(dll, "_FExp").is_some());
            }
        }
    }

    #[test]
    fn streambuf_swap_forwards_both_guest_objects_and_preserves_indirection() {
        use msvcp140::BasicStreambuf as Buf;
        use std::mem::{size_of, transmute};

        unsafe {
            let entry = |symbol: &str| {
                crate::lookup("msvcp_win.dll", symbol).unwrap_or_else(|| panic!("{symbol}"))
            };
            let ctor: unsafe extern "win64" fn(*mut Buf) -> *mut Buf =
                transmute(entry("??0?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAA@XZ"));
            let set: unsafe extern "win64" fn(*mut Buf, *mut u8, *mut u8, *mut u8) =
                transmute(entry("?setg@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD00@Z"));
            let get: unsafe extern "win64" fn(*const Buf) -> *mut u8 =
                transmute(entry("?gptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ"));
            let available: unsafe extern "win64" fn(*const Buf) -> i64 =
                transmute(entry("?_Gnavail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBA_JXZ"));
            let swap: unsafe extern "win64" fn(*mut Buf, *mut Buf) =
                transmute(entry("?swap@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z"));
            let dtor: unsafe extern "win64" fn(*mut Buf) =
                transmute(entry("??1?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAA@XZ"));

            let mut left = [0xabu8; size_of::<Buf>() + 2];
            let mut right = [0xcdu8; size_of::<Buf>() + 2];
            let a = left.as_mut_ptr().add(1).cast::<Buf>();
            let b = right.as_mut_ptr().add(1).cast::<Buf>();
            let mut bytes = *b"abcd123";
            let p = bytes.as_mut_ptr();
            assert_eq!(ctor(a), a);
            assert_eq!(ctor(b), b);
            set(a, p, p.add(1), p.add(4));
            set(b, p.add(4), p.add(5), p.add(7));
            swap(a, b);
            assert_eq!((get(a), available(a)), (p.add(5), 2));
            assert_eq!((get(b), available(b)), (p.add(1), 3));
            set(a, p, p, p.add(4));
            swap(b, b);
            assert_eq!((get(a), available(a)), (p, 4));
            assert_eq!((get(b), available(b)), (p.add(1), 3));
            dtor(a);
            dtor(b);
            assert_eq!([left[0], left[left.len() - 1]], [0xab; 2]);
            assert_eq!([right[0], right[right.len() - 1]], [0xcd; 2]);
        }
    }

    #[test]
    fn desktop_ppl_preserves_context_storage_and_task_flags() {
        use std::mem::transmute;

        unsafe {
            for dll in ["msvcp140.dll", "msvcp_win.dll"] {
                let entry = |name: &str| crate::lookup(dll, name).unwrap_or_else(|| panic!("{dll}!{name}"));
                let ctor: unsafe extern "win64" fn(*mut u8) -> *mut u8 =
                    transmute(entry("??0task_continuation_context@Concurrency@@AEAA@XZ"));
                let mut storage = [0x5du8; 18];
                let obj = storage.as_mut_ptr().add(1);
                assert_eq!(ctor(obj), obj);
                assert_eq!(&storage[1..10], &[0; 9]);
                assert_eq!([storage[0], storage[17]], [0x5d; 2]);
                let original = storage;
                for method in [
                    "?_Capture@_ContextCallback@details@Concurrency@@AEAAXXZ",
                    "?_Reset@_ContextCallback@details@Concurrency@@AEAAXXZ",
                ] {
                    let operation: unsafe extern "win64" fn(*mut c_void) = transmute(entry(method));
                    operation(obj.cast());
                    assert_eq!(storage, original);
                }
                let sta: unsafe extern "win64" fn() -> u8 =
                    transmute(entry("?_IsCurrentOriginSTA@_ContextCallback@details@Concurrency@@CA_NXZ"));
                assert_eq!(sta(), 0);
                let nonblocking: unsafe extern "win64" fn() -> u8 = transmute(entry(
                    "?_IsNonBlockingThread@_Task_impl_base@details@Concurrency@@SA_NXZ",
                ));
                let assign: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
                    transmute(entry("?_Assign@_ContextCallback@details@Concurrency@@AEAAXPEAX@Z"));
                assert_eq!(nonblocking(), 0);
                let mut callback = [0x55u8; 16];
                assign(obj.cast(), callback.as_mut_ptr().cast());
                assign(obj.cast(), ptr::null_mut());
                assert_eq!(storage, original);
                assert_eq!(callback, [0x55; 16]);

                let mut logger = [0xafu8; 34];
                let log = logger.as_mut_ptr().add(1).cast::<c_void>();
                let schedule: unsafe extern "win64" fn(*mut c_void, u8) = transmute(entry(
                    "?_LogScheduleTask@_TaskEventLogger@details@Concurrency@@QEAAX_N@Z",
                ));
                schedule(log, 1);
                schedule(log, 0);
                for method in [
                    "_LogCancelTask", "_LogTaskCompleted", "_LogTaskExecutionCompleted",
                    "_LogWorkItemStarted", "_LogWorkItemCompleted",
                ] {
                    let name = format!("?{method}@_TaskEventLogger@details@Concurrency@@QEAAXXZ");
                    let event: unsafe extern "win64" fn(*mut c_void) = transmute(entry(&name));
                    event(log);
                }
                assert_eq!(logger, [0xaf; 34]);
            }
        }
    }

    #[test]
    fn mtx_cnd_and_xtime_work() {
        unsafe {
            let mut mtx: *mut MtxInternal = ptr::null_mut();
            assert_eq!(mpw_mtx_init(&mut mtx, 0), 0);
            assert!(!mtx.is_null());
            assert_eq!(msvcp140::_Mtx_lock(mtx), 0);
            assert_eq!(msvcp140::_Mtx_current_owns(mtx), 1);
            assert_eq!(msvcp140::_Mtx_unlock(mtx), 0);
            mpw_mtx_destroy(mtx);

            let mut cnd: *mut CndInternal = ptr::null_mut();
            assert_eq!(mpw_cnd_init(&mut cnd), 0);
            assert!(!cnd.is_null());
            mpw_cnd_destroy(cnd);

            let mut t1 = Xtime { sec: 0, nsec: 0 };
            assert_eq!(mpw_xtime_get(&mut t1, 1), 1);
            assert!(t1.sec > 1_000_000_000);
            let t2 = Xtime { sec: t1.sec + 2, nsec: t1.nsec + 500_000_000 };
            assert_eq!(mpw_xtime_diff_to_millis2(&t2, &t1), 2500);
        }
    }

    #[test]
    fn math_locale_and_string_helpers() {
        unsafe {
            let mut x = 0.0f64;
            assert_eq!(mpw_exp(&mut x, 2.0, 3), -1);
            assert!((x - 16.0).abs() < 1e-12);
            // Negative i16 eoff and large cancelling scale (no spurious overflow/NaN)
            let mut x_neg = 0.0f64;
            assert_eq!(mpw_exp(&mut x_neg, 1.0, -1i16), -1);
            assert!((x_neg - 0.5).abs() < 1e-12);
            let mut x_cancel = -1000.0 * std::f64::consts::LN_2;
            assert_eq!(mpw_exp(&mut x_cancel, 1.0, 1024i16), -1);
            assert!((x_cancel - 16_777_216.0).abs() < 1e-6);
            let mut x_tiny = 0.0f64;
            assert_eq!(mpw_exp(&mut x_tiny, 1e-300, 1024i16), -1);
            assert!(x_tiny.is_finite() && x_tiny > 0.0);

            msvcp140::standard::initialize();
            // Standard streams have valid non-null vbtables pointing to BasicIos / BasicIosW
            assert!(!(*STD_CIN.get()).vbtable.is_null());
            assert_eq!(*(*STD_CIN.get()).vbtable.add(1), 0x18);
            assert!(!(*STD_CLOG.get()).vbtable.is_null());
            assert_eq!(*(*STD_CLOG.get()).vbtable.add(1), 0x10);
            assert!(!(*STD_WCIN.get()).vbtable.is_null());
            assert_eq!(*(*STD_WCIN.get()).vbtable.add(1), 0x18);
            assert!(!(*STD_WCOUT.get()).vbtable.is_null());
            assert_eq!(*(*STD_WCOUT.get()).vbtable.add(1), 0x10);
            assert!(!(*STD_WCERR.get()).vbtable.is_null());
            assert!(!(*STD_WCLOG.get()).vbtable.is_null());

            // Exercise slots 10/11 of both live vtables on a detached
            // filebuf. Invalid seeks return the caller's 24-byte result.
            type Buf = msvcp140::BasicStreambuf;
            type SeekOff = unsafe extern "win64" fn(*mut Buf, *mut [i64; 3], i64, i32, i32) -> *mut [i64; 3];
            type SeekPos = unsafe extern "win64" fn(*mut Buf, *mut [i64; 3], *const [i64; 3], i32) -> *mut [i64; 3];
            for (stream, off, pos) in [
                (STD_CLOG.get(), msvcp140::filebuf::io::seekoff::<140, b'D'> as SeekOff,
                    msvcp140::filebuf::io::seekpos::<140, b'D'> as SeekPos),
                (STD_WCOUT.get(), msvcp140::filebuf::io::seekoff::<140, b'W'> as SeekOff,
                    msvcp140::filebuf::io::seekpos::<140, b'W'> as SeekPos),
            ] {
                let slots = (*(*stream).ios.mystrbuf).vtable;
                assert_eq!(slots.add(10).read_unaligned().0, off as *const ());
                assert_eq!(slots.add(11).read_unaligned().0, pos as *const ());
                let mut detached = [0u8; 138];
                let buf = detached.as_mut_ptr().add(1).cast::<Buf>();
                let mut out = [0x1234i64; 3];
                let ret = off(buf, &mut out, 0, 1, 1);
                assert_eq!(ret, &mut out as *mut [i64; 3]);
                assert_eq!(out, [-1, 0, 0]);
                let mut other = [0x5678i64; 3];
                let ret = pos(buf, &mut other, &out, 2);
                assert_eq!(ret, &mut other as *mut [i64; 3]);
                assert_eq!(other, [-1, 0, 0]);
            }
            assert_eq!(mpw_dtest(&x), -1);
            let inf = f64::INFINITY;
            assert_eq!(mpw_dtest(&inf), 1);
            let nan = f64::NAN;
            assert_eq!(mpw_dtest(&nan), 2);
            assert!((mpw_cosh(0.0, 3.0) - 3.0).abs() < 1e-12);
            assert!((mpw_sinh(0.0, 3.0)).abs() < 1e-12);

            let mut end: *mut u8 = ptr::null_mut();
            let mut err: i32 = -1;
            let v = mpw_stodx(b"3.5\0".as_ptr(), &mut end, 1, &mut err);
            assert_eq!(err, 0);
            assert!((v - 35.0).abs() < 1e-9);
            assert_eq!(mpw_stollx(b"-12345\0".as_ptr(), &mut end, 10, &mut err), -12345);

            assert_eq!(mpw_tolower(b'Z' as i32, ptr::null()), b'z' as i32);
            assert_eq!(mpw_toupper(b'a' as i32, ptr::null()), b'A' as i32);
            assert_eq!(mpw_towlower(b'B' as u16, ptr::null()), b'b' as u16);
            assert_eq!(mpw_towupper(b'q' as u16, ptr::null()), b'Q' as u16);

            let a: [u16; 3] = [b'a' as u16, b'b' as u16, b'c' as u16];
            let b: [u16; 3] = [b'a' as u16, b'b' as u16, b'd' as u16];
            assert_eq!(mpw_wcscoll(a.as_ptr(), a.as_ptr().add(3), b.as_ptr(), b.as_ptr().add(3), ptr::null()), -1);
            let mut dst = [0u16; 4];
            assert_eq!(mpw_wcsxfrm(dst.as_mut_ptr(), dst.as_mut_ptr().add(4), a.as_ptr(), a.as_ptr().add(3), ptr::null()), 3);
            assert_eq!(&dst[..3], &a);
        }
    }
}
