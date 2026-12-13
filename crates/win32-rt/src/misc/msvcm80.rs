// Ported from Wine 11.23 dlls/msvcm80/ (LGPL-2.1-or-later)
//! `msvcm80.dll` — Visual C++ 2005 Mixed-Mode (C++/CLI) CRT support library.
//!
//! Provides `<CrtImplementationDetails>` lifecycle helpers, `__setusermatherr_m`,
//! CRT mutex/once/atexit/lockit primitives, C++ stream/locale/string/ctype/math
//! support exports matching Wine 11.23 `msvcm80.spec`, and `wctype`/`wctrans`/`towctrans`.

use crate::com::{com_call_release, write_null_out};
use super::msvcp140::{self, fexp_impl};
use super::msvcp_win::mpw_exp;
use crate::misc::vcruntime140::{
    _CxxThrowException, __uncaught_exception, _set_purecall_handler,
};
use crate::sync::{
    CriticalSection, DeleteCriticalSection, EnterCriticalSection, InitializeCriticalSection,
    LeaveCriticalSection,
};
use crate::types::*;
use super::msvcp140::legacy::floating::poly;
use super::msvcp140::legacy::tentox::{dtentox, fdtentox, stoflt, stopfx, stoxflt};
use crate::{Export, Ptr};
use std::ffi::{c_char, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// 1. <CrtImplementationDetails> & Mixed-Mode CRT State
// ---------------------------------------------------------------------------

static MODULE_UNINITIALIZERS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static USER_MATHERR_M: AtomicUsize = AtomicUsize::new(0);
static NEW_HANDLER_M: AtomicUsize = AtomicUsize::new(0);
static INVALID_PARAM_HANDLER_M: AtomicUsize = AtomicUsize::new(0);
static TERMINATE_HANDLER_M: AtomicUsize = AtomicUsize::new(0);
static UNEXPECTED_HANDLER_M: AtomicUsize = AtomicUsize::new(0);

static LOCKIT_CS: [crate::ucrt::stdio::RecLock; 4] =
    [const { crate::ucrt::stdio::RecLock::new() }; 4];

pub(crate) unsafe extern "win64" fn crt_do_dll_language_support_validation() {}

pub(crate) unsafe extern "win64" fn crt_do_callback_in_default_domain(
    func: usize,
    cookie: *mut c_void,
) {
    if func != 0 {
        let _ = crate::call_guest8(func, cookie as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

pub(crate) unsafe extern "win64" fn crt_register_module_uninitializer(handler: *mut c_void) {
    if !handler.is_null() {
        MODULE_UNINITIALIZERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(handler as usize);
    }
}

pub(crate) unsafe extern "win64" fn crt_throw_module_load_exception(message: *mut c_void) {
    log::error!("msvcm: ThrowModuleLoadException({message:p})");
    _CxxThrowException(std::ptr::null_mut(), std::ptr::null());
}

pub(crate) unsafe extern "win64" fn crt_throw_module_load_exception_inner(
    message: *mut c_void,
    inner: *mut c_void,
) {
    log::error!("msvcm: ThrowModuleLoadException({message:p}, {inner:p})");
    _CxxThrowException(std::ptr::null_mut(), std::ptr::null());
}

pub(crate) unsafe extern "win64" fn crt_throw_nested_module_load_exception(
    inner: *mut c_void,
    nested: *mut c_void,
) {
    log::error!("msvcm: ThrowNestedModuleLoadException({inner:p}, {nested:p})");
    _CxxThrowException(std::ptr::null_mut(), std::ptr::null());
}

/// `void __cdecl __setusermatherr_m(void *handler)`
pub unsafe extern "win64" fn __setusermatherr_m(handler: *mut c_void) {
    USER_MATHERR_M.store(handler as usize, Ordering::Release);
}

// ---------------------------------------------------------------------------
// 2. CRT Synchronization, Atexit, Once & Stream/Locale Helpers
// ---------------------------------------------------------------------------

pub(crate) unsafe extern "win64" fn msvcm_mtxinit(cs: *mut CriticalSection) {
    if !cs.is_null() {
        InitializeCriticalSection(cs);
    }
}

pub(crate) unsafe extern "win64" fn msvcm_mtxdst(cs: *mut CriticalSection) {
    if !cs.is_null() {
        DeleteCriticalSection(cs);
    }
}

pub(crate) unsafe extern "win64" fn msvcm_mtxlock(cs: *mut CriticalSection) {
    if !cs.is_null() {
        EnterCriticalSection(cs);
    }
}

pub(crate) unsafe extern "win64" fn msvcm_mtxunlock(cs: *mut CriticalSection) {
    if !cs.is_null() {
        LeaveCriticalSection(cs);
    }
}

pub(crate) unsafe extern "win64" fn msvcm_mutex_ctor(this: *mut *mut CriticalSection) {
    if this.is_null() {
        return;
    }
    let cs = crate::ucrt::heap::calloc(1, std::mem::size_of::<CriticalSection>())
        as *mut CriticalSection;
    if !cs.is_null() {
        InitializeCriticalSection(cs);
    }
    std::ptr::write_unaligned(this, cs);
}

pub(crate) unsafe extern "win64" fn msvcm_mutex_dtor(this: *mut *mut CriticalSection) {
    if this.is_null() {
        return;
    }
    let cs = std::ptr::read_unaligned(this);
    if !cs.is_null() {
        DeleteCriticalSection(cs);
        crate::ucrt::heap::free(cs as *mut c_void);
        std::ptr::write_unaligned(this, std::ptr::null_mut());
    }
}

pub(crate) unsafe extern "win64" fn msvcm_mutex_lock(this: *mut *mut CriticalSection) {
    if !this.is_null() {
        let cs = std::ptr::read_unaligned(this);
        if !cs.is_null() {
            EnterCriticalSection(cs);
        }
    }
}

pub(crate) unsafe extern "win64" fn msvcm_mutex_unlock(this: *mut *mut CriticalSection) {
    if !this.is_null() {
        let cs = std::ptr::read_unaligned(this);
        if !cs.is_null() {
            LeaveCriticalSection(cs);
        }
    }
}

pub(crate) unsafe extern "win64" fn msvcm_lockit_ctor_default(this: *mut i32) {
    if !this.is_null() {
        std::ptr::write_unaligned(this, 0);
    }
    LOCKIT_CS[0].acquire();
}

pub(crate) unsafe extern "win64" fn msvcm_lockit_ctor_kind(this: *mut i32, kind: i32) {
    let idx = (kind as usize) % LOCKIT_CS.len();
    if !this.is_null() {
        std::ptr::write_unaligned(this, idx as i32);
    }
    LOCKIT_CS[idx].acquire();
}

pub(crate) unsafe extern "win64" fn msvcm_lockit_ctor_static(kind: i32) {
    LOCKIT_CS[(kind as usize) % LOCKIT_CS.len()].acquire();
}

pub(crate) unsafe extern "win64" fn msvcm_lockit_dtor(this: *mut i32) {
    let idx = if this.is_null() {
        0
    } else {
        (std::ptr::read_unaligned(this) as usize) % LOCKIT_CS.len()
    };
    LOCKIT_CS[idx].release();
}

pub(crate) unsafe extern "win64" fn msvcm_lockit_dtor_static(kind: i32) {
    LOCKIT_CS[(kind as usize) % LOCKIT_CS.len()].release();
}

pub(crate) unsafe extern "win64" fn msvcm_init_locks_nop(_this: *mut c_void) {}

pub(crate) unsafe extern "win64" fn msvcm_once(flag: *mut AtomicI32, func: usize) {
    if flag.is_null() {
        return;
    }
    // 0 = uninit, 1 = in-progress, 2 = done
    loop {
        match (*flag).compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                if func != 0 {
                    let _ = crate::call_guest8(func, 0, 0, 0, 0, 0, 0, 0, 0);
                }
                (*flag).store(2, Ordering::Release);
                return;
            }
            Err(2) => return,
            Err(_) => std::thread::yield_now(),
        }
    }
}

pub(crate) unsafe extern "win64" fn msvcm_atexit(func: usize) {
    if func != 0 {
        crate::ucrt::runtime::atexit(func);
    }
}

pub(crate) unsafe extern "win64" fn msvcm_throw_nomemory() {
    _CxxThrowException(std::ptr::null_mut(), std::ptr::null());
}

pub(crate) unsafe extern "win64" fn msvcm_fiopen_a(
    filename: *const c_char,
    mode: i32,
    prot: i32,
) -> *mut c_void {
    if filename.is_null() {
        return std::ptr::null_mut();
    }
    let m = openmode_to_cstr(mode);
    crate::ucrt::stdio::_fsopen(filename as *const u8, m.as_ptr(), prot) as *mut c_void
}

pub(crate) unsafe extern "win64" fn msvcm_fiopen_w(
    filename: *const u16,
    mode: i32,
    prot: i32,
) -> *mut c_void {
    if filename.is_null() {
        return std::ptr::null_mut();
    }
    let m = openmode_to_wstr(mode);
    crate::ucrt::stdio::_wfsopen(filename, m.as_ptr(), prot) as *mut c_void
}

fn openmode_to_cstr(mode: i32) -> &'static [u8] {
    let bin = (mode & 0x20) != 0;
    let is_in = (mode & 0x01) != 0;
    let is_out = (mode & 0x02) != 0;
    let app = (mode & 0x08) != 0;
    let trunc = (mode & 0x10) != 0;
    match (is_in, is_out, app, trunc, bin) {
        (true, false, false, false, false) => b"r\0",
        (true, false, false, false, true) => b"rb\0",
        (false, true, false, _, false) => b"w\0",
        (false, true, false, _, true) => b"wb\0",
        (false, _, true, _, false) => b"a\0",
        (false, _, true, _, true) => b"ab\0",
        (true, true, false, false, false) => b"r+\0",
        (true, true, false, false, true) => b"r+b\0",
        (true, true, false, true, false) => b"w+\0",
        (true, true, false, true, true) => b"w+b\0",
        (true, _, true, _, false) => b"a+\0",
        (true, _, true, _, true) => b"a+b\0",
        _ => b"r\0",
    }
}

fn openmode_to_wstr(mode: i32) -> Vec<u16> {
    openmode_to_cstr(mode).iter().map(|&b| b as u16).collect()
}

pub(crate) unsafe extern "win64" fn msvcm_xfsopen(
    filename: *const u16,
    mode: *const u16,
    shflag: i32,
) -> *mut c_void {
    crate::ucrt::stdio::_wfsopen(filename, mode, shflag) as *mut c_void
}

pub(crate) unsafe extern "win64" fn msvcm_get_default_appdomain(
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    E_NOTIMPL
}

pub(crate) unsafe extern "win64" fn msvcm_release_appdomain(p_unk: *mut c_void) {
    if !p_unk.is_null() {
        com_call_release(p_unk);
    }
}

pub(crate) unsafe extern "win64" fn msvcm_query_new_handler_m() -> usize {
    NEW_HANDLER_M.load(Ordering::Acquire)
}

pub(crate) unsafe extern "win64" fn msvcm_set_new_handler(h: usize) -> usize {
    NEW_HANDLER_M.swap(h, Ordering::AcqRel)
}

pub(crate) unsafe extern "win64" fn msvcm_set_invalid_param_handler_int(_: i32) -> usize {
    INVALID_PARAM_HANDLER_M.swap(0, Ordering::AcqRel)
}

pub(crate) unsafe extern "win64" fn msvcm_set_invalid_param_handler(h: usize) -> usize {
    INVALID_PARAM_HANDLER_M.swap(h, Ordering::AcqRel)
}

pub(crate) unsafe extern "win64" fn msvcm_set_purecall_handler_int(_: i32) -> usize {
    _set_purecall_handler(0)
}

pub(crate) unsafe extern "win64" fn msvcm_set_terminate(h: usize) -> usize {
    TERMINATE_HANDLER_M.swap(h, Ordering::AcqRel)
}

pub(crate) unsafe extern "win64" fn msvcm_set_unexpected(h: usize) -> usize {
    UNEXPECTED_HANDLER_M.swap(h, Ordering::AcqRel)
}

// Use the legacy signal validation path. The integer overload is
// restricted to dispositions and must never install an arbitrary small
// integer as a callable address.
pub(super) unsafe extern "win64" fn mixed_signal(sig: i32, handler: usize) -> usize {
    crate::ucrt::runtime::signal_impl(sig, handler, true)
}

pub(super) unsafe extern "win64" fn mixed_signal_int(sig: i32, disposition: i32) -> usize {
    let handler = match disposition {
        0..=2 => disposition as usize,
        _ => usize::MAX,
    };
    mixed_signal(sig, handler)
}

// Wine 12.0-rc2 msvcm80.spec and msvcm90.spec decorate both char
// conversion overloads with int* state and const _Cvtvec*. The VC8/9
// native helpers understand this version's two-DWORD locale snapshot.
pub(crate) unsafe extern "win64" fn msvcm_mbrtowc(
    pwc: *mut u16,
    s: *const u8,
    n: usize,
    pst: *mut i32,
    cvt: *const u64,
) -> i32 {
    super::msvcp140::codecvt::legacy::mbrtowc_100(pwc, s, n, pst.cast(), cvt)
}

pub(crate) unsafe extern "win64" fn msvcm_wcrtomb(
    s: *mut u8,
    wc: u16,
    pst: *mut i32,
    cvt: *const u64,
) -> i32 {
    super::msvcp140::codecvt::legacy::wcrtomb_100(s, wc, pst.cast(), cvt)
}

pub(crate) unsafe extern "win64" fn msvcm_stolx(
    s: *const u8,
    endptr: *mut *mut u8,
    base: i32,
    perr: *mut i32,
) -> i32 {
    if !perr.is_null() {
        std::ptr::write_unaligned(perr, 0);
    }
    crate::ucrt::convert::strtol(s, endptr.cast(), base)
}

pub(crate) unsafe extern "win64" fn msvcm_stoul(
    s: *const u8,
    endptr: *mut *mut u8,
    base: i32,
) -> u32 {
    crate::ucrt::convert::strtoul(s, endptr.cast(), base)
}

pub(crate) unsafe extern "win64" fn msvcm_stoulx(
    s: *const u8,
    endptr: *mut *mut u8,
    base: i32,
    perr: *mut i32,
) -> u32 {
    if !perr.is_null() {
        std::ptr::write_unaligned(perr, 0);
    }
    crate::ucrt::convert::strtoul(s, endptr.cast(), base)
}

// Float-returning/taking helpers wrapped with `win64_bridge!` per ABI rules.

unsafe extern "win64" fn msvcm_stod(s: *const u8, endptr: *mut *mut u8, pten: i32) -> f64 {
    let base = crate::ucrt::convert::strtod(s, endptr.cast());
    if pten != 0 { base * 10.0f64.powi(pten) } else { base }
}
crate::win64_bridge!(fn msvcm_stod(*const u8, *mut *mut u8, i32) -> f64);

unsafe extern "win64" fn msvcm_stodx(
    s: *const u8,
    endptr: *mut *mut u8,
    pten: i32,
    perr: *mut i32,
) -> f64 {
    if !perr.is_null() {
        std::ptr::write_unaligned(perr, 0);
    }
    msvcm_stod(s, endptr, pten)
}
crate::win64_bridge!(fn msvcm_stodx(*const u8, *mut *mut u8, i32, *mut i32) -> f64);

unsafe extern "win64" fn msvcm_stofx(
    s: *const u8,
    endptr: *mut *mut u8,
    pten: i32,
    perr: *mut i32,
) -> f32 {
    msvcm_stodx(s, endptr, pten, perr) as f32
}
crate::win64_bridge!(fn msvcm_stofx(*const u8, *mut *mut u8, i32, *mut i32) -> f32);

unsafe extern "win64" fn msvcm_cosh(x: f64, y: f64) -> f64 {
    x.cosh() * y
}
crate::win64_bridge!(fn msvcm_cosh(f64, f64) -> f64);

unsafe extern "win64" fn msvcm_sinh(x: f64, y: f64) -> f64 {
    x.sinh() * y
}
crate::win64_bridge!(fn msvcm_sinh(f64, f64) -> f64);

unsafe extern "win64" fn msvcm_fcosh(x: f32, y: f32) -> f32 {
    x.cosh() * y
}
crate::win64_bridge!(fn msvcm_fcosh(f32, f32) -> f32);

unsafe extern "win64" fn msvcm_fsinh(x: f32, y: f32) -> f32 {
    x.sinh() * y
}
crate::win64_bridge!(fn msvcm_fsinh(f32, f32) -> f32);

unsafe extern "win64" fn msvcm_dtest(px: *const f64) -> i16 {
    if px.is_null() {
        return 0;
    }
    let x = std::ptr::read_unaligned(px);
    if x.is_nan() {
        2 // _NANCODE
    } else if x.is_infinite() {
        1 // _INFCODE
    } else if x == 0.0 {
        0
    } else {
        -1 // _FINITE
    }
}

unsafe extern "win64" fn msvcm_fdtest(px: *const f32) -> i16 {
    if px.is_null() {
        return 0;
    }
    let x = std::ptr::read_unaligned(px);
    if x.is_nan() {
        2
    } else if x.is_infinite() {
        1
    } else if x == 0.0 {
        0
    } else {
        -1
    }
}

// ---------------------------------------------------------------------------
// 3. C99 Wide Character Classification (`wctype`, `wctrans`, `towctrans`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn wctype(property: *const u8) -> u16 {
    if property.is_null() {
        return 0;
    }
    let mut len = 0usize;
    while len < 32 && std::ptr::read_unaligned(property.add(len)) != 0 {
        len += 1;
    }
    let mut buf = [0u8; 32];
    std::ptr::copy_nonoverlapping(property, buf.as_mut_ptr(), len);
    match &buf[..len] {
        b"alnum" => 0x0107,
        b"alpha" => 0x0103,
        b"cntrl" => 0x0020,
        b"digit" => 0x0004,
        b"graph" => 0x0117,
        b"lower" => 0x0002,
        b"print" => 0x0157,
        b"punct" => 0x0010,
        b"space" => 0x0008,
        b"upper" => 0x0001,
        b"xdigit" => 0x0080,
        _ => 0,
    }
}

pub unsafe extern "win64" fn wctrans(property: *const u8) -> u16 {
    if property.is_null() {
        return 0;
    }
    let mut len = 0usize;
    while len < 16 && std::ptr::read_unaligned(property.add(len)) != 0 {
        len += 1;
    }
    let mut buf = [0u8; 16];
    std::ptr::copy_nonoverlapping(property, buf.as_mut_ptr(), len);
    match &buf[..len] {
        b"tolower" => 1,
        b"toupper" => 2,
        _ => 0,
    }
}

pub unsafe extern "win64" fn towctrans(wc: u16, desc: u16) -> u16 {
    match desc {
        1 => super::msvcp_win::mpw_towlower(wc, std::ptr::null()),
        2 => super::msvcp_win::mpw_towupper(wc, std::ptr::null()),
        _ => wc,
    }
}

// ---------------------------------------------------------------------------
// 4. Export Table (`EXTRA_EXPORTS`)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[Export] = &[
    // The VC8 stdext throw path emits the virtual what() diagnostic and aborts.
    Export { name: "?_Debug_message@std@@YAXPEBD0@Z", ptr: Ptr(msvcp140::support::debug_message::<80> as *const ()) },
    Export { name: "?_Throw@std@@YAXAEBVexception@stdext@@@Z", ptr: Ptr(msvcp140::support::throw_stdext::<80> as *const ()) },
    // Wine 12.0-rc2 dlls/msvcm80/msvcm80.spec. Use exactly the VC8
    // implementations from msvcp80 for stream storage, locale objects,
    // packed conversion vectors, and the hidden-return manipulators.
    Export { name: "?_Addstd@ios_base@std@@SAXPEAV12@@Z", ptr: Ptr(msvcp140::ios::legacy::add_std::<80> as *const ()) },
    Export { name: "?_Cin_func@std@@YAAEAV?$basic_istream@DU?$char_traits@D@std@@@1@XZ", ptr: Ptr(msvcp140::ios::legacy::standard_stream::<80, b'D', 0> as *const ()) },
    Export { name: "?_Clocptr_func@_Locimp@locale@std@@CAAEAPEAV123@XZ", ptr: Ptr(msvcp140::locale::legacy::old::classic_pointer::<80> as *const ()) },
    Export { name: "?_Dtentox@@YANNJPEAH@Z", ptr: Ptr(crate::bridge_entry!(dtentox)) },
    Export { name: "?_FDtentox@@YAMMJPEAH@Z", ptr: Ptr(crate::bridge_entry!(fdtentox)) },
    Export { name: "?_LDtentox@@YAOOJPEAH@Z", ptr: Ptr(crate::bridge_entry!(dtentox)) },
    Export { name: "?_Stoflt@@YAHPEBD0PEAPEADQEAJH@Z", ptr: Ptr(stoflt as *const ()) },
    Export { name: "?_Stoxflt@@YAHPEBD0PEAPEADQEAJH@Z", ptr: Ptr(stoxflt as *const ()) },
    Export { name: "?_Stopfx@@YAHPEAPEBDPEAPEAD@Z", ptr: Ptr(stopfx::<false> as *const ()) },
    Export { name: "?_Dscale@@YAFPEANJ@Z", ptr: Ptr(msvcp140::legacy::dscale as *const ()) },
    Export { name: "?_Exp@@YAFPEANNF@Z", ptr: Ptr(crate::bridge_entry!(mpw_exp)) },
    Export { name: "?_FDscale@@YAFPEAMJ@Z", ptr: Ptr(msvcp140::legacy::fdscale as *const ()) },
    Export { name: "?_FExp@@YAFPEAMMF@Z", ptr: Ptr(crate::bridge_entry!(fexp_impl)) },
    Export { name: "?_Getcoll@@YA?AU_Collvec@@XZ", ptr: Ptr(msvcp140::locale::legacy::getcoll100 as *const ()) },
    Export { name: "?_Getctype@@YA?AU_Ctypevec@@XZ", ptr: Ptr(msvcp140::locale::legacy::getctype100 as *const ()) },
    Export { name: "?_Getcvt@@YA?AU_Cvtvec@@XZ", ptr: Ptr(msvcp140::locale::legacy::cvtvec as *const ()) },
    Export { name: "?_Getgloballocale@locale@std@@CAPEAV_Locimp@12@XZ", ptr: Ptr(msvcp140::locale::legacy::old::get_global::<80> as *const ()) },
    Export { name: "?_Getwctype@@YAFGPEBU_Ctypevec@@@Z", ptr: Ptr(super::msvcp_win::mpw_getwctype as *const ()) },
    Export { name: "?_Getwctype@@YAF_WPEBU_Ctypevec@@@Z", ptr: Ptr(super::msvcp_win::mpw_getwctype as *const ()) },
    Export { name: "?_Getwctypes@@YAPEBGPEBG0PEAFPEBU_Ctypevec@@@Z", ptr: Ptr(super::msvcp_win::mpw_getwctypes as *const ()) },
    Export { name: "?_Getwctypes@@YAPEB_WPEB_W0PEAFPEBU_Ctypevec@@@Z", ptr: Ptr(super::msvcp_win::mpw_getwctypes as *const ()) },
    Export { name: "?_Id_func@?$codecvt@GDH@std@@SAAEAVid@locale@2@XZ", ptr: Ptr(msvcp140::codecvt::legacy_facets::wide_id::<80, true> as *const ()) },
    Export { name: "?_Id_func@?$codecvt@_WDH@std@@SAAEAVid@locale@2@XZ", ptr: Ptr(msvcp140::codecvt::legacy_facets::wide_id::<80, false> as *const ()) },
    Export { name: "?_Id_func@?$ctype@D@std@@SAAEAVid@locale@2@XZ", ptr: Ptr(msvcp140::ctype::legacy::char_id_func as *const ()) },
    Export { name: "?_Id_func@?$ctype@G@std@@SAAEAVid@locale@2@XZ", ptr: Ptr(msvcp140::ctype::legacy::short_id_func as *const ()) },
    Export { name: "?_Id_func@?$ctype@_W@std@@SAAEAVid@locale@2@XZ", ptr: Ptr(msvcp140::ctype::legacy::wide_id_func as *const ()) },
    Export { name: "?_Init@locale@std@@CAPEAV_Locimp@12@XZ", ptr: Ptr(msvcp140::locale::legacy::old::init::<80> as *const ()) },
    Export { name: "?_Init_ctor@Init@ios_base@std@@CAXPEAV123@@Z", ptr: Ptr(msvcp140::ios::legacy::init_acquire::<80> as *const ()) },
    Export { name: "?_Init_dtor@Init@ios_base@std@@CAXPEAV123@@Z", ptr: Ptr(msvcp140::ios::legacy::init_dtor::<80,false> as *const ()) },
    Export { name: "?_Ios_base_dtor@ios_base@std@@CAXPEAV12@@Z", ptr: Ptr(msvcp140::ios::legacy::dtor::<80> as *const ()) },
    Export { name: "?_LDscale@@YAFPEAOJ@Z", ptr: Ptr(msvcp140::legacy::dscale as *const ()) },
    Export { name: "?_LExp@@YAFPEAOOF@Z", ptr: Ptr(crate::bridge_entry!(mpw_exp)) },
    Export { name: "?_Locimp_Addfac@_Locimp@locale@std@@CAXPEAV123@PEAVfacet@23@_K@Z", ptr: Ptr(msvcp140::locale::legacy::old::imp_add as *const ()) },
    Export { name: "?_Locimp_ctor@_Locimp@locale@std@@CAXPEAV123@AEBV123@@Z", ptr: Ptr(msvcp140::locale::legacy::old::imp_copy::<80> as *const ()) },
    Export { name: "?_Locimp_dtor@_Locimp@locale@std@@CAXPEAV123@@Z", ptr: Ptr(msvcp140::locale::legacy::old::imp_dtor::<80> as *const ()) },
    Export { name: "?_Locinfo_Addcats@_Locinfo@std@@SAAEAV12@PEAV12@HPEBD@Z", ptr: Ptr(msvcp140::locale::legacy::info::addcats::<80> as *const ()) },
    Export { name: "?_Locinfo_ctor@_Locinfo@std@@SAXPEAV12@HPEBD@Z", ptr: Ptr(msvcp140::locale::legacy::info::from_category::<80> as *const ()) },
    Export { name: "?_Locinfo_ctor@_Locinfo@std@@SAXPEAV12@PEBD@Z", ptr: Ptr(msvcp140::locale::legacy::info::from_name::<80> as *const ()) },
    Export { name: "?_Locinfo_dtor@_Locinfo@std@@SAXPEAV12@@Z", ptr: Ptr(msvcp140::locale::legacy::info::destroy::<80> as *const ()) },
    Export { name: "?_Makeloc@_Locimp@locale@std@@CAPEAV123@AEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(msvcp140::locale::make::make_all::<80> as *const ()) },
    Export { name: "?_Makeushloc@_Locimp@locale@std@@CAXAEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(msvcp140::locale::make::make_one::<80, b'G'> as *const ()) },
    Export { name: "?_Makewloc@_Locimp@locale@std@@CAXAEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(msvcp140::locale::make::make_one::<80, b'W'> as *const ()) },
    Export { name: "?_Makexloc@_Locimp@locale@std@@CAXAEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(msvcp140::locale::make::make_one::<80, b'D'> as *const ()) },
    Export { name: "?_Setgloballocale@locale@std@@CAXPEAX@Z", ptr: Ptr(msvcp140::locale::legacy::old::set_global::<80> as *const ()) },
    Export { name: "?_Wcerr_func@std@@YAAEAV?$basic_ostream@GU?$char_traits@G@std@@@1@XZ", ptr: Ptr(msvcp140::ios::legacy::standard_stream::<80, b'G', 2> as *const ()) },
    Export { name: "?_Wcerr_func@std@@YAAEAV?$basic_ostream@_WU?$char_traits@_W@std@@@1@XZ", ptr: Ptr(msvcp140::ios::legacy::standard_stream::<80, b'W', 2> as *const ()) },
    Export { name: "?_Wcin_func@std@@YAAEAV?$basic_istream@GU?$char_traits@G@std@@@1@XZ", ptr: Ptr(msvcp140::ios::legacy::standard_stream::<80, b'G', 0> as *const ()) },
    Export { name: "?_Wcin_func@std@@YAAEAV?$basic_istream@_WU?$char_traits@_W@std@@@1@XZ", ptr: Ptr(msvcp140::ios::legacy::standard_stream::<80, b'W', 0> as *const ()) },
    Export { name: "?_Wclog_func@std@@YAAEAV?$basic_ostream@GU?$char_traits@G@std@@@1@XZ", ptr: Ptr(msvcp140::ios::legacy::standard_stream::<80, b'G', 3> as *const ()) },
    Export { name: "?_Wclog_func@std@@YAAEAV?$basic_ostream@_WU?$char_traits@_W@std@@@1@XZ", ptr: Ptr(msvcp140::ios::legacy::standard_stream::<80, b'W', 3> as *const ()) },
    Export { name: "?_Wcout_func@std@@YAAEAV?$basic_ostream@GU?$char_traits@G@std@@@1@XZ", ptr: Ptr(msvcp140::ios::legacy::standard_stream::<80, b'G', 1> as *const ()) },
    Export { name: "?_Wcout_func@std@@YAAEAV?$basic_ostream@_WU?$char_traits@_W@std@@@1@XZ", ptr: Ptr(msvcp140::ios::legacy::standard_stream::<80, b'W', 1> as *const ()) },
    Export { name: "?_Wcscoll@@YAHPEBG000PEBU_Collvec@@@Z", ptr: Ptr(msvcp140::legacy::wcscoll as *const ()) },
    Export { name: "?_Wcscoll@@YAHPEB_W000PEBU_Collvec@@@Z", ptr: Ptr(msvcp140::legacy::wcscoll as *const ()) },
    Export { name: "?_Wcsxfrm@@YA_KPEAG0PEBG1PEBU_Collvec@@@Z", ptr: Ptr(msvcp140::legacy::wcsxfrm as *const ()) },
    Export { name: "?_Wcsxfrm@@YA_KPEA_W0PEB_W1PEBU_Collvec@@@Z", ptr: Ptr(msvcp140::legacy::wcsxfrm as *const ()) },
    Export { name: "?_fpieee_flt@@YAHKPEAU_EXCEPTION_POINTERS@@P6MHPEAU_FPIEEE_RECORD@@@Z@Z", ptr: Ptr(crate::ucrt::math::_fpieee_flt as *const ()) },
    Export { name: "?classic@locale@std@@SAAEBV12@XZ", ptr: Ptr(msvcp140::locale::legacy::old::classic::<80> as *const ()) },
    Export { name: "?empty@locale@std@@SA?AV12@XZ", ptr: Ptr(msvcp140::locale::legacy::old::empty::<80> as *const ()) },
    Export { name: "?facet_Register@facet@locale@std@@CAXPEAV123@@Z", ptr: Ptr(msvcp140::locale::legacy::register80 as *const ()) },
    Export { name: "?global@locale@std@@SA?AV12@AEBV12@@Z", ptr: Ptr(msvcp140::locale::legacy::old::global::<80> as *const ()) },
    Export { name: "?resetiosflags@std@@YA?AU?$_Smanip@H@1@H@Z", ptr: Ptr(msvcp140::ios::resetiosflags as *const ()) },
    Export { name: "?setbase@std@@YA?AU?$_Smanip@H@1@H@Z", ptr: Ptr(msvcp140::ios::setbase as *const ()) },
    Export { name: "?setiosflags@std@@YA?AU?$_Smanip@H@1@H@Z", ptr: Ptr(msvcp140::ios::setiosflags as *const ()) },
    Export { name: "?setprecision@std@@YA?AU?$_Smanip@_J@1@_J@Z", ptr: Ptr(msvcp140::ios::legacy::SETPRECISION as *const ()) },
    Export { name: "?setw@std@@YA?AU?$_Smanip@_J@1@_J@Z", ptr: Ptr(msvcp140::ios::legacy::SETW as *const ()) },
    Export { name: "?signal@@YAP6MXH@ZHH@Z", ptr: Ptr(mixed_signal_int as *const ()) },
    Export { name: "?signal@@YAP6MXH@ZHP6MXH@Z@Z", ptr: Ptr(mixed_signal as *const ()) },

    Export { name: "?DoCallBackInDefaultDomain@<CrtImplementationDetails>@@YAXP6AJPEAX@Z0@Z", ptr: Ptr(crt_do_callback_in_default_domain as *const ()) },
    Export { name: "?DoDllLanguageSupportValidation@<CrtImplementationDetails>@@YAXXZ", ptr: Ptr(crt_do_dll_language_support_validation as *const ()) },
    Export { name: "?RegisterModuleUninitializer@<CrtImplementationDetails>@@YAXPE$AAVEventHandler@System@@@Z", ptr: Ptr(crt_register_module_uninitializer as *const ()) },
    Export { name: "?ThrowModuleLoadException@<CrtImplementationDetails>@@YAXPE$AAVString@System@@@Z", ptr: Ptr(crt_throw_module_load_exception as *const ()) },
    Export { name: "?ThrowModuleLoadException@<CrtImplementationDetails>@@YAXPE$AAVString@System@@PE$AAVException@3@@Z", ptr: Ptr(crt_throw_module_load_exception_inner as *const ()) },
    Export { name: "?ThrowNestedModuleLoadException@<CrtImplementationDetails>@@YAXPE$AAVException@System@@0@Z", ptr: Ptr(crt_throw_nested_module_load_exception as *const ()) },

    Export { name: "?_Atexit@@YAXP6AXXZ@Z", ptr: Ptr(msvcm_atexit as *const ()) },
    Export { name: "?_BADOFF_func@std@@YAAEB_JXZ", ptr: Ptr(msvcp140::legacy::badoff as *const ()) },
    Export { name: "?_Cerr_func@std@@YAAEAV?$basic_ostream@DU?$char_traits@D@std@@@1@XZ", ptr: Ptr(msvcp140::ios::legacy::standard_stream::<80, b'D', 2> as *const ()) },
    Export { name: "?_Clog_func@std@@YAAEAV?$basic_ostream@DU?$char_traits@D@std@@@1@XZ", ptr: Ptr(msvcp140::ios::legacy::standard_stream::<80, b'D', 3> as *const ()) },
    Export { name: "?_Cout_func@std@@YAAEAV?$basic_ostream@DU?$char_traits@D@std@@@1@XZ", ptr: Ptr(msvcp140::ios::legacy::standard_stream::<80, b'D', 1> as *const ()) },
    Export { name: "?_Fpz_func@std@@YAAEA_JXZ", ptr: Ptr(msvcp140::support::fpz::<80> as *const ()) },
    Export { name: "?_Id_cnt_func@id@locale@std@@CAAEAHXZ", ptr: Ptr(msvcp140::locale::legacy::old::id_counter as *const ()) },
    Export { name: "?_Index_func@ios_base@std@@CAAEAHXZ", ptr: Ptr(msvcp140::ios::legacy::index_ptr::<80> as *const ()) },
    Export { name: "?_Init_cnt_func@Init@ios_base@std@@CAAEAHXZ", ptr: Ptr(msvcp140::ios::legacy::init_ptr::<80> as *const ()) },
    Export { name: "?_Sync_func@ios_base@std@@CAAEA_NXZ", ptr: Ptr(msvcp140::ios::legacy::sync_ptr::<80> as *const ()) },
    Export { name: "?_Init_locks_ctor@_Init_locks@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_init_locks_nop as *const ()) },
    Export { name: "?_Init_locks_dtor@_Init_locks@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_init_locks_nop as *const ()) },
    Export { name: "?_Lockit_ctor@_Lockit@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_lockit_ctor_default as *const ()) },
    Export { name: "?_Lockit_ctor@_Lockit@std@@CAXPEAV12@H@Z", ptr: Ptr(msvcm_lockit_ctor_kind as *const ()) },
    Export { name: "?_Lockit_ctor@_Lockit@std@@SAXH@Z", ptr: Ptr(msvcm_lockit_ctor_static as *const ()) },
    Export { name: "?_Lockit_dtor@_Lockit@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_lockit_dtor as *const ()) },
    Export { name: "?_Lockit_dtor@_Lockit@std@@SAXH@Z", ptr: Ptr(msvcm_lockit_dtor_static as *const ()) },
    Export { name: "?_Mtxdst@@YAXPEAU_RTL_CRITICAL_SECTION@@@Z", ptr: Ptr(msvcm_mtxdst as *const ()) },
    Export { name: "?_Mtxinit@@YAXPEAU_RTL_CRITICAL_SECTION@@@Z", ptr: Ptr(msvcm_mtxinit as *const ()) },
    Export { name: "?_Mtxlock@@YAXPEAU_RTL_CRITICAL_SECTION@@@Z", ptr: Ptr(msvcm_mtxlock as *const ()) },
    Export { name: "?_Mtxunlock@@YAXPEAU_RTL_CRITICAL_SECTION@@@Z", ptr: Ptr(msvcm_mtxunlock as *const ()) },
    Export { name: "?_Mutex_Lock@_Mutex@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_mutex_lock as *const ()) },
    Export { name: "?_Mutex_Unlock@_Mutex@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_mutex_unlock as *const ()) },
    Export { name: "?_Mutex_ctor@_Mutex@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_mutex_ctor as *const ()) },
    Export { name: "?_Mutex_dtor@_Mutex@std@@CAXPEAV12@@Z", ptr: Ptr(msvcm_mutex_dtor as *const ()) },
    Export { name: "?_Once@@YAXPEAJP6AXXZ@Z", ptr: Ptr(msvcm_once as *const ()) },
    Export { name: "?_Nomemory@std@@YAXXZ", ptr: Ptr(msvcm_throw_nomemory as *const ()) },
    Export { name: "?_Xinvarg@_String_base@std@@SAXXZ", ptr: Ptr(msvcm_throw_nomemory as *const ()) },
    Export { name: "?_Xlen@_String_base@std@@SAXXZ", ptr: Ptr(msvcm_throw_nomemory as *const ()) },
    Export { name: "?_Xran@_String_base@std@@SAXXZ", ptr: Ptr(msvcm_throw_nomemory as *const ()) },
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEBDHH@Z", ptr: Ptr(msvcm_fiopen_a as *const ()) },
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEBGHH@Z", ptr: Ptr(msvcm_fiopen_w as *const ()) },
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEB_WHH@Z", ptr: Ptr(msvcm_fiopen_w as *const ()) },
    Export { name: "?_Xfsopen@std@@YAPEAU_iobuf@@PEB_W0H@Z", ptr: Ptr(msvcm_xfsopen as *const ()) },
    Export { name: "?_Getdateorder@@YAHXZ", ptr: Ptr(super::msvcp_win::mpw_getdateorder as *const ()) },
    Export { name: "?_Mbrtowc@@YAHPEAGPEBD_KPEAHPEBU_Cvtvec@@@Z", ptr: Ptr(msvcm_mbrtowc as *const ()) },
    Export { name: "?_Mbrtowc@@YAHPEA_WPEBD_KPEAHPEBU_Cvtvec@@@Z", ptr: Ptr(msvcm_mbrtowc as *const ()) },
    Export { name: "?_Wcrtomb@@YAHPEADGPEAHPEBU_Cvtvec@@@Z", ptr: Ptr(msvcm_wcrtomb as *const ()) },
    Export { name: "?_Wcrtomb@@YAHPEAD_WPEAHPEBU_Cvtvec@@@Z", ptr: Ptr(msvcm_wcrtomb as *const ()) },
    Export { name: "?__Wcrtomb_lk@@YAHPEAD_WPEAHPEBU_Cvtvec@@@Z", ptr: Ptr(msvcm_wcrtomb as *const ()) },
    Export { name: "?_Strcoll@@YAHPEBD000PEBU_Collvec@@@Z", ptr: Ptr(msvcp140::legacy::strcoll as *const ()) },
    Export { name: "?_Strxfrm@@YA_KPEAD0PEBD1PEBU_Collvec@@@Z", ptr: Ptr(msvcp140::legacy::strxfrm as *const ()) },
    Export { name: "?_Tolower@@YAHHPEBU_Ctypevec@@@Z", ptr: Ptr(msvcp140::legacy::tolower as *const ()) },
    Export { name: "?_Toupper@@YAHHPEBU_Ctypevec@@@Z", ptr: Ptr(msvcp140::legacy::toupper as *const ()) },
    Export { name: "?_Towlower@@YAGGPEBU_Ctypevec@@@Z", ptr: Ptr(super::msvcp_win::mpw_towlower as *const ()) },
    Export { name: "?_Towlower@@YA_W_WPEBU_Ctypevec@@@Z", ptr: Ptr(super::msvcp_win::mpw_towlower as *const ()) },
    Export { name: "?_Towupper@@YAGGPEBU_Ctypevec@@@Z", ptr: Ptr(super::msvcp_win::mpw_towupper as *const ()) },
    Export { name: "?_Towupper@@YA_W_WPEBU_Ctypevec@@@Z", ptr: Ptr(super::msvcp_win::mpw_towupper as *const ()) },
    Export { name: "?_Stolx@@YAJPEBDPEAPEADHPEAH@Z", ptr: Ptr(msvcm_stolx as *const ()) },
    Export { name: "?_Stoul@@YAKPEBDPEAPEADH@Z", ptr: Ptr(msvcm_stoul as *const ()) },
    Export { name: "?_Stoulx@@YAKPEBDPEAPEADHPEAH@Z", ptr: Ptr(msvcm_stoulx as *const ()) },
    Export { name: "?_Stod@@YANPEBDPEAPEADJ@Z", ptr: Ptr(crate::bridge_entry!(msvcm_stod)) },
    Export { name: "?_Stodx@@YANPEBDPEAPEADJPEAH@Z", ptr: Ptr(crate::bridge_entry!(msvcm_stodx)) },
    Export { name: "?__Stodx@@YANPEBDPEAPEADJPEAH@Z", ptr: Ptr(crate::bridge_entry!(msvcm_stodx)) },
    Export { name: "?_Stof@@YAMPEBDPEAPEADJPEAH@Z", ptr: Ptr(crate::bridge_entry!(msvcm_stofx)) },
    Export { name: "?_Stofx@@YAMPEBDPEAPEADJPEAH@Z", ptr: Ptr(crate::bridge_entry!(msvcm_stofx)) },
    Export { name: "?__Stofx@@YAMPEBDPEAPEADJPEAH@Z", ptr: Ptr(crate::bridge_entry!(msvcm_stofx)) },
    Export { name: "?_Stold@@YAOPEBDPEAPEADJPEAH@Z", ptr: Ptr(crate::bridge_entry!(msvcm_stodx)) },
    Export { name: "?_Stoldx@@YAOPEBDPEAPEADJPEAH@Z", ptr: Ptr(crate::bridge_entry!(msvcm_stodx)) },
    Export { name: "?__Stoldx@@YAOPEBDPEAPEADJPEAH@Z", ptr: Ptr(crate::bridge_entry!(msvcm_stodx)) },
    Export { name: "?_Cosh@@YANNN@Z", ptr: Ptr(crate::bridge_entry!(msvcm_cosh)) },
    Export { name: "?_LCosh@@YAOOO@Z", ptr: Ptr(crate::bridge_entry!(msvcm_cosh)) },
    Export { name: "?_Sinh@@YANNN@Z", ptr: Ptr(crate::bridge_entry!(msvcm_sinh)) },
    Export { name: "?_LSinh@@YAOOO@Z", ptr: Ptr(crate::bridge_entry!(msvcm_sinh)) },
    Export { name: "?_FCosh@@YAMMM@Z", ptr: Ptr(crate::bridge_entry!(msvcm_fcosh)) },
    Export { name: "?_FSinh@@YAMMM@Z", ptr: Ptr(crate::bridge_entry!(msvcm_fsinh)) },
    Export { name: "?_Dtest@@YAFPEAN@Z", ptr: Ptr(msvcm_dtest as *const ()) },
    Export { name: "?_LDtest@@YAFPEAO@Z", ptr: Ptr(msvcm_dtest as *const ()) },
    Export { name: "?_FDtest@@YAFPEAM@Z", ptr: Ptr(msvcm_fdtest as *const ()) },
    Export { name: "?__get_default_appdomain@@YAJPEAPEAUIUnknown@@@Z", ptr: Ptr(msvcm_get_default_appdomain as *const ()) },
    Export { name: "?__release_appdomain@@YAXPEAUIUnknown@@@Z", ptr: Ptr(msvcm_release_appdomain as *const ()) },
    Export { name: "?__query_new_handler_m@@YAP6MH_K@ZXZ", ptr: Ptr(msvcm_query_new_handler_m as *const ()) },
    Export { name: "?_set_new_handler@@YAP6MH_K@ZP6MH0@Z@Z", ptr: Ptr(msvcm_set_new_handler as *const ()) },
    Export { name: "?set_new_handler@std@@YAP6MXXZP6MXXZ@Z", ptr: Ptr(msvcm_set_new_handler as *const ()) },
    Export { name: "?_set_invalid_parameter_handler@@YAP6AXPEB_W00I_K@ZH@Z", ptr: Ptr(msvcm_set_invalid_param_handler_int as *const ()) },
    Export { name: "?_set_invalid_parameter_handler@@YAP6MXPEB_W00I_K@ZP6MX000I1@Z@Z", ptr: Ptr(msvcm_set_invalid_param_handler as *const ()) },
    Export { name: "?_set_purecall_handler@@YAP6AXXZH@Z", ptr: Ptr(msvcm_set_purecall_handler_int as *const ()) },
    Export { name: "?_set_purecall_handler@@YAP6MXXZP6MXXZ@Z", ptr: Ptr(_set_purecall_handler as *const ()) },
    Export { name: "?set_terminate@@YAP6MXXZP6MXXZ@Z", ptr: Ptr(msvcm_set_terminate as *const ()) },
    Export { name: "?set_unexpected@@YAP6MXXZP6MXXZ@Z", ptr: Ptr(msvcm_set_unexpected as *const ()) },
    Export { name: "?_uncaught_exception_m@std@@YA_NXZ", ptr: Ptr(__uncaught_exception as *const ()) },
    Export { name: "?_beginthread@@YA_KP6MXPEAX@ZI0@Z", ptr: Ptr(crate::ucrt::runtime::_beginthread as *const ()) },
    Export { name: "?_beginthreadex@@YA_KPEAXIP6MI0@Z0IPEAI@Z", ptr: Ptr(crate::ucrt::runtime::_beginthreadex as *const ()) },

    // Binary floating-point decomposition and polynomial evaluation
    Export { name: "?_Dnorm@@YAFPEAG@Z", ptr: Ptr(super::msvcp140::legacy::floating::dnorm as *const ()) },
    Export { name: "?_FDnorm@@YAFPEAG@Z", ptr: Ptr(super::msvcp140::legacy::floating::fdnorm as *const ()) },
    Export { name: "?_Dunscale@@YAFPEAFPEAN@Z", ptr: Ptr(super::msvcp140::legacy::floating::dunscale as *const ()) },
    Export { name: "?_FDunscale@@YAFPEAFPEAM@Z", ptr: Ptr(super::msvcp140::legacy::floating::fdunscale as *const ()) },
    Export { name: "?_LDunscale@@YAFPEAFPEAO@Z", ptr: Ptr(super::msvcp140::legacy::floating::dunscale as *const ()) },
    Export { name: "?_Poly@@YANNPEBNH@Z", ptr: Ptr(crate::bridge_entry!(poly)) },
    Export { name: "?_LPoly@@YAOOPEBOH@Z", ptr: Ptr(crate::bridge_entry!(poly)) },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_crt_matches_its_cpp_version_and_hidden_return_abi() {
        for (mixed, cpp) in [("msvcm80.dll", "msvcp80.dll"), ("msvcm90.dll", "msvcp90.dll")] {
            for name in [
                "?_Cin_func@std@@YAAEAV?$basic_istream@DU?$char_traits@D@std@@@1@XZ",
                "?_Wcout_func@std@@YAAEAV?$basic_ostream@_WU?$char_traits@_W@std@@@1@XZ",
                "?_Clocptr_func@_Locimp@locale@std@@CAAEAPEAV123@XZ",
                "?_Id_func@?$codecvt@GDH@std@@SAAEAVid@locale@2@XZ",
                "?_Id_func@?$ctype@_W@std@@SAAEAVid@locale@2@XZ",
                "?_Index_func@ios_base@std@@CAAEAHXZ",
                "?_Init_cnt_func@Init@ios_base@std@@CAAEAHXZ",
                "?classic@locale@std@@SAAEBV12@XZ",
            ] {
                // Compare the stream, facet or storage itself. The loader can
                // install a distinct thunk for the corresponding CRT export.
                let value = |dll| unsafe {
                    let get: unsafe extern "win64" fn() -> *const c_void =
                        std::mem::transmute(crate::lookup(dll, name).unwrap());
                    get()
                };
                let target = value(cpp);
                assert!(!target.is_null(), "{cpp} {name}");
                assert_eq!(value(mixed), target, "{mixed} {name}");
            }
            for name in [
                "?_Locinfo_ctor@_Locinfo@std@@SAXPEAV12@HPEBD@Z",
                "?_Init_ctor@Init@ios_base@std@@CAXPEAV123@@Z",
                "?global@locale@std@@SA?AV12@AEBV12@@Z",
                "?resetiosflags@std@@YA?AU?$_Smanip@H@1@H@Z",
                "?setbase@std@@YA?AU?$_Smanip@H@1@H@Z",
                "?setw@std@@YA?AU?$_Smanip@_J@1@_J@Z",
            ] {
                for dll in [mixed, cpp] {
                    assert!(crate::lookup(dll, name).is_some(), "{dll} {name}");
                }
            }
            unsafe {
                let native: unsafe extern "win64" fn() -> u64 =
                    std::mem::transmute(crate::lookup(cpp, "_Getcvt").unwrap());
                let managed: unsafe extern "win64" fn() -> u64 =
                    std::mem::transmute(crate::lookup(mixed, "?_Getcvt@@YA?AU_Cvtvec@@XZ").unwrap());
                assert_eq!(managed(), native());
                let p = crate::lookup(mixed, "?setw@std@@YA?AU?$_Smanip@_J@1@_J@Z").unwrap();
                let set: unsafe extern "win64" fn(*mut [usize; 2], i64) -> *mut [usize; 2] =
                    std::mem::transmute(p);
                let mut bytes = [0x77u8; 18];
                let out = bytes.as_mut_ptr().add(1).cast::<[usize; 2]>();
                assert_eq!(set(out, -0x1234_5678_9abc), out);
                let [op,arg] = out.read_unaligned();
                assert_ne!(op,0);
                assert_eq!(arg as i64, -0x1234_5678_9abc);
                assert_eq!([bytes[0],bytes[17]],[0x77;2]);
            }
        }
        let key = "?_Init_cnt_func@Init@ios_base@std@@CAAEAHXZ";
        let current = |dll| unsafe {
            let get: unsafe extern "win64" fn() -> *mut i32 =
                std::mem::transmute(crate::lookup(dll,key).unwrap());
            get()
        };
        assert_ne!(current("msvcm80.dll"),current("msvcm90.dll"));
        assert!(crate::lookup("msvcm90.dll","?_Dscale@@YAFPEANJ@Z").is_none());
    }

    #[test]
    fn managed_numeric_aliases_and_signal_dispositions() {
        unsafe {
            let scale: unsafe extern "win64" fn(*mut f64,i32) -> i16 =
                std::mem::transmute(crate::lookup("msvcm80.dll","?_Dscale@@YAFPEANJ@Z").unwrap());
            let mut value = 0.75;
            assert_eq!(scale(&mut value,3),-1);
            assert_eq!(value,6.0);
            let saved = crate::ucrt::errno::get();
            let before = mixed_signal_int(8,2);
            assert_eq!(mixed_signal_int(8,1),before);
            assert_eq!(mixed_signal(8,2),1);
            assert_eq!(mixed_signal_int(8,10),usize::MAX);
            assert_eq!(mixed_signal(8,before),1);
            crate::ucrt::errno::set(saved);
        }
    }

    static ONCE_HITS: AtomicI32 = AtomicI32::new(0);

    unsafe extern "win64" fn test_once_fn() {
        ONCE_HITS.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn mixed_mode_converters_use_vc8_vc9_page_and_integer_state() {
        type Decode = unsafe extern "win64" fn(*mut u16, *const u8, usize, *mut i32, *const u64) -> i32;
        type Encode = unsafe extern "win64" fn(*mut u8, u16, *mut i32, *const u64) -> i32;
        use crate::ucrt::errno;

        unsafe {
            let saved = errno::get();
            for dll in ["msvcm80.dll", "msvcm90.dll"] {
                let mut words = [u64::MAX; 3];
                let buf = words.as_mut_ptr().cast::<u8>();
                let cvt = buf.add(1).cast::<u64>();
                let state = buf.add(11).cast::<i32>();
                let wide = buf.add(17).cast::<u16>();
                cvt.write_unaligned((932u64 << 32) | 0x0411);
                for name in [
                    "?_Mbrtowc@@YAHPEAGPEBD_KPEAHPEBU_Cvtvec@@@Z",
                    "?_Mbrtowc@@YAHPEA_WPEBD_KPEAHPEBU_Cvtvec@@@Z",
                ] {
                    let decode: Decode = std::mem::transmute(crate::lookup(dll, name).unwrap());
                    let src = [0x82, 0xa0, 0x81, 0x20];
                    state.write_unaligned(0);
                    wide.write_unaligned(0xffff);
                    assert_eq!(decode(wide, src.as_ptr(), 1, state, cvt), -2);
                    assert_eq!(state.read_unaligned(), 0x82);
                    assert_eq!(wide.read_unaligned(), 0xffff);
                    assert_eq!(decode(wide, src.as_ptr().add(1), 1, state, cvt), 2);
                    assert_eq!(state.read_unaligned(), 0);
                    assert_eq!(wide.read_unaligned(), 0x3042);
                    assert_eq!(decode(wide, src.as_ptr().add(2), 2, state, cvt), -1);
                    assert_eq!(errno::get(), errno::EILSEQ);
                    assert_eq!(wide.read_unaligned(), 0x3042);
                }
                for name in [
                    "?_Wcrtomb@@YAHPEADGPEAHPEBU_Cvtvec@@@Z",
                    "?_Wcrtomb@@YAHPEAD_WPEAHPEBU_Cvtvec@@@Z",
                    "?__Wcrtomb_lk@@YAHPEAD_WPEAHPEBU_Cvtvec@@@Z",
                ] {
                    let encode: Encode = std::mem::transmute(crate::lookup(dll, name).unwrap());
                    let mut output = [0xcc; 5];
                    state.write_unaligned(0x33445566);
                    cvt.write_unaligned((932u64 << 32) | 0x0411);
                    assert_eq!(encode(output.as_mut_ptr(), 0x3042, state, cvt), 2);
                    assert_eq!(output, [0x82, 0xa0, 0xcc, 0xcc, 0xcc]);
                    cvt.write_unaligned(0);
                    assert_eq!(encode(output.as_mut_ptr(), 0x3042, state, cvt), -1);
                    assert_eq!(errno::get(), errno::EILSEQ);
                    assert_eq!(output, [0x82, 0xa0, 0xcc, 0xcc, 0xcc]);
                    assert_eq!(state.read_unaligned(), 0x33445566);
                }
                for i in [0, 9, 10, 15, 16, 19] {
                    assert_eq!(buf.add(i).read(), 0xff);
                }
            }
            errno::set(saved);
        }
    }

    #[test]
    fn msvcm80_crt_helpers_and_wctype() {
        unsafe {
            crt_do_dll_language_support_validation();
            __setusermatherr_m(0x1234usize as *mut c_void);
            assert_eq!(USER_MATHERR_M.load(Ordering::Acquire), 0x1234);

            let mut flag = AtomicI32::new(0);
            ONCE_HITS.store(0, Ordering::SeqCst);
            msvcm_once(&mut flag, test_once_fn as *const () as usize);
            msvcm_once(&mut flag, test_once_fn as *const () as usize);
            assert_eq!(ONCE_HITS.load(Ordering::SeqCst), 1);

            let mut cs: CriticalSection = std::mem::zeroed();
            msvcm_mtxinit(&mut cs);
            msvcm_mtxlock(&mut cs);
            msvcm_mtxunlock(&mut cs);
            msvcm_mtxdst(&mut cs);

            assert_ne!(wctype(b"digit\0".as_ptr()), 0);
            assert_eq!(wctype(b"nonexistent\0".as_ptr()), 0);
            let tl = wctrans(b"tolower\0".as_ptr());
            let tu = wctrans(b"toupper\0".as_ptr());
            assert_eq!(towctrans(b'A' as u16, tl), b'a' as u16);
            assert_eq!(towctrans(b'z' as u16, tu), b'Z' as u16);

            assert_eq!(msvcm_stod(b"3.5\0".as_ptr(), std::ptr::null_mut(), 1), 35.0);
        }
    }
}
