//! `msvcp140.dll` — Microsoft C++ Standard Library runtime (`std::*`, `Concurrency::*`).
//!
//! Implements all 133 symbols imported by `AlanWake2.exe` from `msvcp140.dll`:
//! - C11/C++11 threads, mutexes (`_Mtx_*` over `SRWLOCK`), condition variables (`_Cnd_*` over `CONDITION_VARIABLE`),
//!   timers (`_Query_perf_*`, `_Xtime_get_ticks`), and `std::_Random_device`.
//! - Error category tables (`_Syserror_map`, `_Winerror_map`) and `std::_X*` / `_Throw_*` helpers.
//! - `std::exception_ptr` (`__ExceptionPtr*`) and `std::uncaught_exception(s)`.
//! - `Concurrency::details` (`_ContextCallback`, `_TaskEventLogger`, `_Threadpool_chore`, `task_continuation_context`).
//! - `std::_Lockit`, `std::locale` (`_Locinfo`, `_Locimp`, `facet`, `id`, `_Yarn<char>`, `ctype<char>`,
//!   `codecvt<char32_t, char, mbstate_t>`, `codecvt<wchar_t, char, mbstate_t>`, `_Strcoll`, `_Strxfrm`).
//! - `std::basic_streambuf<char>`, `std::basic_ios<char>`, `std::basic_istream<char>`,
//!   `std::basic_ostream<char>`, `std::basic_iostream<char>`, `std::cout`, and `std::cerr`.

// @exports: _Cnd_broadcast, _Cnd_destroy_in_situ
// @exports: _Cnd_do_broadcast_at_thread_exit, _Cnd_init_in_situ
// @exports: _Cnd_register_at_thread_exit, _Cnd_signal, _Cnd_timedwait
// @exports: _Cnd_unregister_at_thread_exit, _Cnd_wait, _Mtx_current_owns
// @exports: _Mtx_destroy_in_situ, _Mtx_init_in_situ, _Mtx_lock, _Mtx_trylock
// @exports: _Mtx_unlock, _Query_perf_counter, _Query_perf_frequency, _Strcoll
// @exports: _Strxfrm, _Thrd_detach, _Thrd_id, _Thrd_join, _Thrd_yield
// @exports: _Xtime_get_ticks

use crate::{Export, Ptr};
use crate::kernel32::threadpool::{
    create_host_work, CloseThreadpoolWork, SubmitThreadpoolWork, TpWork,
};
use crate::kernel32::threads::{
    CloseHandle, GetCurrentThreadId, GetExitCodeThread, WaitForSingleObjectEx,
};
use crate::sync::{
    AcquireSRWLockExclusive, ReleaseSRWLockExclusive, SleepConditionVariableSRW,
    TryAcquireSRWLockExclusive, WakeAllConditionVariable, WakeConditionVariable,
};
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Mutex;

use super::msvcp_win::{
    mpw_cosh, mpw_exp, mpw_fcosh, mpw_fsinh, mpw_sinh, mpw_stod, mpw_stodx, mpw_stof, mpw_stofx,
};

pub(super) mod basic_string;
pub(super) mod complex;
pub(super) mod ctraits;
pub(super) mod ctype;
pub(super) mod desktop;
pub(super) mod exception_storage;
pub(super) mod fiopen;
pub(super) mod filebuf;
pub(super) mod filesystem;
pub(super) mod standard;
pub(super) mod input_iterator;
pub(super) mod ios;
pub(super) mod ostream;
pub(super) mod istream;
pub(super) mod legacy;
pub(crate) use legacy::floating::{dnorm as ucrt_dnorm, fdnorm as ucrt_fdnorm};
pub(super) mod limits;
pub(super) mod locale;
pub(super) mod messages;
pub(super) mod money;
pub(super) mod multprec;
pub(super) mod support;
pub(super) mod num_get;
pub(super) mod num_put;
pub(super) mod numeric;
pub(crate) mod rtti;
pub(super) mod streambuf;
pub(super) mod stringbuf;
pub(super) mod stringstream;
pub(super) mod strstream;
pub(super) mod time_get;
pub(super) mod wide_parse;

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// 1. Mutexes (`_Mtx_*`), Condition Variables (`_Cnd_*`), Threads (`_Thrd_*`),
//    Timers (`_Query_perf_*`, `_Xtime_get_ticks`), and `_Random_device`
// ---------------------------------------------------------------------------

/// `msvcp140` `_Mtx_internal_imp_t` (`0x50` bytes, `0x1800125a0`).
#[repr(C)]
pub struct MtxInternal {
    pub ty: u32,
    pub _pad0: u32,
    pub cs_pad0: u64,
    pub srwlock: usize,
    pub cs_pad1: [u64; 6],
    pub thread_id: u32,
    pub count: i32,
}
const _: () = assert!(std::mem::size_of::<MtxInternal>() == 0x50);

/// `msvcp140` `_Cnd_internal_imp_t` (`0x10` bytes, `0x180012090`).
#[repr(C)]
pub struct CndInternal {
    pub pad: u64,
    pub cv: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Xtime {
    pub sec: i64,
    pub nsec: i32,
}

#[repr(C)]
pub struct ThrdT {
    pub hnd: *mut c_void,
    pub id: u32,
}

// Wine 12.0-rc2 dlls/msvcp90/misc.c, Copyright 2010 Piotr Caban for
// CodeWeavers, LGPL-2.1-or-later. In v140 the SRW word is at offset 16;
// the pointer-sized word at offset 8 is reserved by the C++ wrapper.
const _: () = {
    assert!(std::mem::offset_of!(MtxInternal, srwlock) == 16);
    assert!(std::mem::offset_of!(MtxInternal, thread_id) == 72);
    assert!(std::mem::offset_of!(CndInternal, cv) == 8);
};

// The owning thread ID is tested before entering the SRW lock, so plain
// loads/stores would race with another thread. The recursion count is only
// touched by the current owner while holding the SRW lock.
unsafe fn mtx_owner(mtx: *const MtxInternal, replacement: Option<u32>) -> u32 {
    let id = std::ptr::addr_of!((*mtx).thread_id).cast_mut();
    if id.is_aligned() {
        let owner = AtomicU32::from_ptr(id);
        if let Some(value) = replacement {
            owner.store(value, Ordering::Relaxed);
            value
        } else {
            owner.load(Ordering::Relaxed)
        }
    } else {
        static UNALIGNED: Mutex<()> = Mutex::new(());
        let _guard = UNALIGNED.lock().unwrap();
        if let Some(value) = replacement {
            id.write_unaligned(value);
            value
        } else {
            id.read_unaligned()
        }
    }
}

unsafe fn mtx_adjust(mtx: *mut MtxInternal, delta: i32) -> i32 {
    let count = std::ptr::addr_of_mut!((*mtx).count);
    let next = count.read_unaligned().wrapping_add(delta);
    count.write_unaligned(next);
    next
}

pub unsafe extern "win64" fn _Mtx_init_in_situ(mtx: *mut MtxInternal, ty: i32) {
    if !mtx.is_null() {
        std::ptr::addr_of_mut!((*mtx).ty).write_unaligned(ty as u32);
        std::ptr::addr_of_mut!((*mtx).cs_pad0).write_unaligned(0);
        std::ptr::addr_of_mut!((*mtx).srwlock).write_unaligned(0);
        std::ptr::addr_of_mut!((*mtx).thread_id).write_unaligned(u32::MAX);
        std::ptr::addr_of_mut!((*mtx).count).write_unaligned(0);
    }
}

// Windows SRW locks and condition variables own no out-of-line resources.
pub unsafe extern "win64" fn _Mtx_destroy_in_situ(_mtx: *mut MtxInternal) {}

pub unsafe extern "win64" fn _Mtx_current_owns(mtx: *const MtxInternal) -> i32 {
    i32::from(!mtx.is_null() && mtx_owner(mtx, None) == GetCurrentThreadId())
}

unsafe fn mtx_acquire(mtx: *mut MtxInternal, try_only: bool) -> i32 {
    if mtx.is_null() {
        return 4; // _Thrd_error
    }
    let tid = GetCurrentThreadId();
    if mtx_owner(mtx, None) == tid {
        let ty = std::ptr::addr_of!((*mtx).ty).read_unaligned();
        if ty != 1 && ty & 0x100 == 0 {
            return 3; // _Thrd_busy
        }
    } else {
        let srw = std::ptr::addr_of_mut!((*mtx).srwlock).cast();
        if try_only {
            if TryAcquireSRWLockExclusive(srw) == 0 {
                return 3;
            }
        } else {
            AcquireSRWLockExclusive(srw);
        }
        mtx_owner(mtx, Some(tid));
    }
    mtx_adjust(mtx, 1);
    0
}

pub unsafe extern "win64" fn _Mtx_lock(mtx: *mut MtxInternal) -> i32 {
    mtx_acquire(mtx, false)
}

pub unsafe extern "win64" fn _Mtx_trylock(mtx: *mut MtxInternal) -> i32 {
    mtx_acquire(mtx, true)
}

pub unsafe extern "win64" fn _Mtx_unlock(mtx: *mut MtxInternal) -> i32 {
    if mtx.is_null() {
        return 4;
    }
    if mtx_adjust(mtx, -1) == 0 {
        mtx_owner(mtx, Some(u32::MAX));
        ReleaseSRWLockExclusive(std::ptr::addr_of_mut!((*mtx).srwlock).cast());
    }
    0
}

pub(super) unsafe extern "win64" fn mtx_clear_owner(mtx: *mut MtxInternal) {
    if !mtx.is_null() {
        mtx_owner(mtx, Some(u32::MAX));
        mtx_adjust(mtx, -1);
    }
}

pub(super) unsafe extern "win64" fn mtx_reset_owner(mtx: *mut MtxInternal) {
    if !mtx.is_null() {
        mtx_owner(mtx, Some(GetCurrentThreadId()));
        mtx_adjust(mtx, 1);
    }
}

pub unsafe extern "win64" fn _Cnd_init_in_situ(cnd: *mut CndInternal) {
    if !cnd.is_null() {
        std::ptr::addr_of_mut!((*cnd).pad).write_unaligned(0);
        std::ptr::addr_of_mut!((*cnd).cv).write_unaligned(0);
    }
}

pub unsafe extern "win64" fn _Cnd_destroy_in_situ(_cnd: *mut CndInternal) {}

pub unsafe extern "win64" fn _Cnd_signal(cnd: *mut CndInternal) -> i32 {
    if !cnd.is_null() {
        WakeConditionVariable(std::ptr::addr_of_mut!((*cnd).cv).cast());
    }
    0
}

pub unsafe extern "win64" fn _Cnd_broadcast(cnd: *mut CndInternal) -> i32 {
    if !cnd.is_null() {
        WakeAllConditionVariable(std::ptr::addr_of_mut!((*cnd).cv).cast());
    }
    0
}

unsafe fn cnd_wait(cnd: *mut CndInternal, mtx: *mut MtxInternal, timeout_ms: u32) -> i32 {
    if cnd.is_null() || mtx.is_null() {
        return 4;
    }
    mtx_clear_owner(mtx);
    let ok = SleepConditionVariableSRW(
        std::ptr::addr_of_mut!((*cnd).cv).cast(),
        std::ptr::addr_of_mut!((*mtx).srwlock).cast(),
        timeout_ms,
        0,
    );
    mtx_reset_owner(mtx);
    if ok != 0 { 0 } else { 2 } // _Thrd_success or _Thrd_timedout
}

pub unsafe extern "win64" fn _Cnd_wait(cnd: *mut CndInternal, mtx: *mut MtxInternal) -> i32 {
    cnd_wait(cnd, mtx, u32::MAX)
}

pub unsafe extern "win64" fn _Cnd_timedwait(
    cnd: *mut CndInternal,
    mtx: *mut MtxInternal,
    target: *const Xtime,
) -> i32 {
    if target.is_null() {
        return _Cnd_wait(cnd, mtx);
    }
    let now_ns = i128::from(_Xtime_get_ticks()) * 100;
    let t = target.read_unaligned();
    let target_ns = i128::from(t.sec) * 1_000_000_000 + i128::from(t.nsec);
    let diff_ms = ((target_ns - now_ns).max(0) + 999_999) / 1_000_000;
    cnd_wait(cnd, mtx, diff_ms.min(i128::from(u32::MAX - 1)) as u32)
}

struct AtThreadExitEntry {
    tid: u32,
    mtx: usize,
    cnd: usize,
    res: usize,
}

static AT_THREAD_EXIT: Mutex<Vec<AtThreadExitEntry>> = Mutex::new(Vec::new());

pub unsafe extern "win64" fn _Cnd_register_at_thread_exit(
    cnd: *mut CndInternal,
    mtx: *mut MtxInternal,
    p: *mut i32,
) {
    let tid = GetCurrentThreadId();
    AT_THREAD_EXIT.lock().unwrap().push(AtThreadExitEntry {
        tid,
        mtx: mtx as usize,
        cnd: cnd as usize,
        res: p as usize,
    });
}

pub unsafe extern "win64" fn _Cnd_unregister_at_thread_exit(mtx: *mut MtxInternal) {
    let target = mtx as usize;
    AT_THREAD_EXIT.lock().unwrap().retain(|e| e.mtx != target);
}

pub unsafe extern "win64" fn _Cnd_do_broadcast_at_thread_exit() {
    let tid = GetCurrentThreadId();
    let mut entries = Vec::new();
    {
        let mut g = AT_THREAD_EXIT.lock().unwrap();
        let mut i = 0;
        while i < g.len() {
            if g[i].tid == tid {
                entries.push(g.remove(i));
            } else {
                i += 1;
            }
        }
    }
    for e in entries {
        if e.res != 0 {
            (e.res as *mut i32).write_unaligned(1);
        }
        if e.mtx != 0 {
            _Mtx_unlock(e.mtx as *mut MtxInternal);
        }
        if e.cnd != 0 {
            _Cnd_broadcast(e.cnd as *mut CndInternal);
        }
    }
}

pub unsafe extern "win64" fn _Thrd_id() -> u32 {
    GetCurrentThreadId()
}

pub unsafe extern "win64" fn _Thrd_join(thr: *const ThrdT, res: *mut i32) -> i32 {
    if thr.is_null() {
        return 4;
    }
    let hnd = std::ptr::addr_of!((*thr).hnd).read_unaligned();
    if WaitForSingleObjectEx(hnd, u32::MAX, 0) != 0 {
        return 4;
    }
    if !res.is_null() {
        let mut code = 0u32;
        if GetExitCodeThread(hnd, &mut code) == 0 {
            return 4;
        }
        res.write_unaligned(code as i32);
    }
    if CloseHandle(hnd) != 0 { 0 } else { 4 }
}

pub unsafe extern "win64" fn _Thrd_detach(thr: *const ThrdT) -> i32 {
    if thr.is_null() {
        return 4;
    }
    if CloseHandle(std::ptr::addr_of!((*thr).hnd).read_unaligned()) != 0 { 0 } else { 4 }
}

#[inline(never)]
pub unsafe extern "win64" fn _Thrd_yield() {
    let _ = crate::kernel32::time::SwitchToThread();
}

pub unsafe extern "win64" fn _Thrd_hardware_concurrency() -> u32 {
    crate::process::num_cpus().max(1) as u32
}

static SHARED_PTR_SPIN: AtomicBool = AtomicBool::new(false);

pub unsafe extern "win64" fn _Lock_shared_ptr_spin_lock() {
    let mut spins = 0u32;
    while SHARED_PTR_SPIN
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        spins = spins.wrapping_add(1);
        if spins < 64 {
            std::hint::spin_loop();
        } else {
            std::thread::yield_now();
            spins = 0;
        }
    }
}

pub unsafe extern "win64" fn _Unlock_shared_ptr_spin_lock() {
    SHARED_PTR_SPIN.store(false, Ordering::Release);
}

/// MSVC Dinkumware `short _FExp(float *px, float y, short eoff)`:
/// computes `*px = exp(*px) * y * 2^eoff` and returns the MSVC floating-point
/// class code (`0` = zero, `-1` = finite, `1` = inf, `2` = NaN).
pub(super) unsafe extern "win64" fn fexp_impl(px: *mut f32, y: f32, eoff: i16) -> i16 {
    if px.is_null() {
        return 0;
    }
    let x = std::ptr::read_unaligned(px);
    if x.is_nan() || y.is_nan() {
        std::ptr::write_unaligned(px, f32::NAN);
        return 2; // _NANCODE
    }
    if y == 0.0 {
        std::ptr::write_unaligned(px, 0.0f32.copysign(y));
        return 0; // FP_ZERO
    }
    let scaled_x = (x as f64) + (eoff as f64) * std::f64::consts::LN_2;
    let r = (scaled_x.exp() * (y as f64)) as f32;
    std::ptr::write_unaligned(px, r);
    if r.is_nan() {
        2
    } else if r.is_infinite() {
        1 // _INFCODE
    } else if r == 0.0 {
        0 // FP_ZERO
    } else if r.is_subnormal() {
        -2 // FP_SUBNORMAL
    } else {
        -1 // FP_NORMAL
    }
}
crate::win64_bridge!(fn fexp_impl(*mut f32, f32, i16) -> i16);

// Wine 12.0-rc2 dlls/msvcp90/math.c, Copyright 2011 Alexandre Julliard,
// LGPL-2.1-or-later. Match the signed reflection formula in _XLgamma
// (the C lgamma helper alone would return the log of the absolute value).
pub(super) unsafe extern "win64" fn xlgamma(z: f64) -> f64 {
    if z < 0.5 {
        let pi = std::f64::consts::PI;
        (pi / (pi * z).sin()).ln() - crate::ucrt::math::lgamma(1.0 - z)
    } else {
        crate::ucrt::math::lgamma(z)
    }
}

pub(super) unsafe extern "win64" fn xlgamma_f(z: f32) -> f32 {
    xlgamma(f64::from(z)) as f32
}

// Sentinel used by std::streamoff and fpos (Wine msvcp90/msvcp_main.c).
pub(super) static BADOFF: i64 = -1;

pub unsafe extern "win64" fn _Thrd_sleep(target: *const Xtime) {
    if target.is_null() {
        return;
    }
    // Wine 12.0-rc2 dlls/msvcp90/misc.c and dlls/msvcp120/tests/msvcp120.c.
    // The argument is an absolute deadline. Sleep uses milliseconds for
    // the full interval, including the yield for an elapsed deadline.
    let millis = super::msvcp_win::mpw_xtime_diff_to_millis(target);
    crate::kernel32::time::Sleep(millis as u32);
}

pub unsafe extern "win64" fn _Mbrtowc(
    pwc: *mut u16,
    s: *const u8,
    n: usize,
    _ps: *mut u64,
    _cvt: *const c_void,
) -> i32 {
    codecvt::mbrtowc(pwc, s, n, _ps, _cvt.cast())
}

pub unsafe extern "win64" fn _Query_perf_counter() -> i64 {
    let mut c = 0i64;
    crate::kernel32::time::QueryPerformanceCounter(&mut c);
    c
}

pub unsafe extern "win64" fn _Query_perf_frequency() -> i64 {
    let mut f = 0i64;
    crate::kernel32::time::QueryPerformanceFrequency(&mut f);
    f
}

pub unsafe extern "win64" fn _Xtime_get_ticks() -> i64 {
    let mut ft = 0u64;
    crate::kernel32::time::GetSystemTimePreciseAsFileTime((&mut ft as *mut u64).cast());
    // Subtract 116444736000000000 (100-ns ticks from 1601-01-01 to 1970-01-01).
    (ft as i64).wrapping_add(-116_444_736_000_000_000i64)
}

pub(super) unsafe extern "win64" fn std_random_device() -> u32 {
    let mut v = 0u32;
    libc::arc4random_buf(&mut v as *mut u32 as *mut c_void, 4);
    v
}

// ---------------------------------------------------------------------------
// 2. `_Lockit` (`0x180035e20`, `0x180035ec0`)
// ---------------------------------------------------------------------------

pub(super) mod locks;
use locks::{ctor as lockit_ctor, dtor as lockit_dtor};

// ---------------------------------------------------------------------------
// 3. Error maps (`_Syserror_map`, `_Winerror_map`) and `std::_X*` throw helpers
// ---------------------------------------------------------------------------

static SYSERROR_MAP: &[(i32, &CStr)] = &[
    (0, c"success"),
    (102, c"address family not supported"),
    (100, c"address in use"),
    (101, c"address not available"),
    (113, c"already connected"),
    (7, c"argument list too long"),
    (33, c"argument out of domain"),
    (14, c"bad address"),
    (9, c"bad file descriptor"),
    (104, c"bad message"),
    (32, c"broken pipe"),
    (106, c"connection aborted"),
    (103, c"connection already in progress"),
    (107, c"connection refused"),
    (108, c"connection reset"),
    (18, c"cross device link"),
    (109, c"destination address required"),
    (16, c"device or resource busy"),
    (41, c"directory not empty"),
    (8, c"executable format error"),
    (17, c"file exists"),
    (27, c"file too large"),
    (38, c"filename too long"),
    (40, c"function not supported"),
    (110, c"host unreachable"),
    (111, c"identifier removed"),
    (42, c"illegal byte sequence"),
    (25, c"inappropriate io control operation"),
    (4, c"interrupted"),
    (22, c"invalid argument"),
    (29, c"invalid seek"),
    (5, c"io error"),
    (21, c"is a directory"),
    (115, c"message size"),
    (116, c"network down"),
    (117, c"network reset"),
    (118, c"network unreachable"),
    (119, c"no buffer space"),
    (10, c"no child process"),
    (121, c"no link"),
    (39, c"no lock available"),
    (120, c"no message available"),
    (122, c"no message"),
    (123, c"no protocol option"),
    (28, c"no space on device"),
    (124, c"no stream resources"),
    (6, c"no such device or address"),
    (19, c"no such device"),
    (2, c"no such file or directory"),
    (3, c"no such process"),
    (20, c"not a directory"),
    (128, c"not a socket"),
    (125, c"not a stream"),
    (126, c"not connected"),
    (12, c"not enough memory"),
    (129, c"not supported"),
    (105, c"operation canceled"),
    (112, c"operation in progress"),
    (1, c"operation not permitted"),
    (130, c"operation not supported"),
    (140, c"operation would block"),
    (133, c"owner dead"),
    (13, c"permission denied"),
    (134, c"protocol error"),
    (135, c"protocol not supported"),
    (30, c"read only file system"),
    (36, c"resource deadlock would occur"),
    (11, c"resource unavailable try again"),
    (34, c"result out of range"),
    (127, c"state not recoverable"),
    (137, c"stream timeout"),
    (139, c"text file busy"),
    (138, c"timed out"),
    (23, c"too many files open in system"),
    (24, c"too many files open"),
    (31, c"too many links"),
    (114, c"too many symbolic link levels"),
    (132, c"value too large"),
    (136, c"wrong protocol type"),
];

static WINERROR_MAP: &[(i32, i32)] = &[
    (1, 40), (2, 2), (3, 2), (4, 24), (5, 13), (6, 22), (8, 12), (12, 13),
    (14, 12), (15, 19), (16, 13), (17, 18), (19, 13), (20, 19), (21, 11),
    (25, 5), (29, 5), (30, 5), (32, 13), (33, 39), (39, 28), (50, 129),
    (53, 2), (55, 19), (67, 2), (80, 17), (82, 13), (87, 22), (109, 32),
    (110, 5), (111, 38), (112, 28), (121, 138), (123, 2), (131, 22),
    (142, 16), (145, 41), (170, 16), (183, 17), (206, 38), (212, 39),
    (258, 138), (267, 22), (995, 105), (998, 13), (1011, 5), (1012, 5),
    (1013, 5), (1237, 11), (1460, 138), (2401, 16), (2404, 16), (4393, 22),
    (10004, 4), (10009, 9), (10013, 13), (10014, 14), (10022, 22),
    (10024, 24), (10035, 140), (10036, 112), (10037, 103), (10038, 128),
    (10039, 109), (10040, 115), (10041, 136), (10042, 123), (10043, 135),
    (10045, 130), (10047, 102), (10048, 100), (10049, 101), (10050, 116),
    (10051, 118), (10052, 117), (10053, 106), (10054, 108), (10055, 119),
    (10056, 113), (10057, 126), (10060, 138), (10061, 107), (10063, 38),
    (10065, 110),
];

pub(super) unsafe extern "win64" fn syserror_map(err: i32) -> *const c_char {
    for &(code, msg) in SYSERROR_MAP {
        if code == err {
            return msg.as_ptr();
        }
    }
    c"unknown error".as_ptr()
}

pub(super) unsafe extern "win64" fn winerror_map(werr: i32) -> i32 {
    for &(w, pos) in WINERROR_MAP {
        if w == werr {
            return pos;
        }
    }
    0
}

// MSVC thread0.cpp maps the C thread result through the same seven
// errc values as _Throw_Cpp_error. std::_System_error combines the
// supplied diagnostic with generic_category().message(error).
pub(super) unsafe extern "win64" fn throw_c_error(code: i32) {
    match code {
        1 | 2 => throw_cpp_error(6),
        3 => throw_cpp_error(0),
        4 => throw_cpp_error(1),
        _ => crate::ucrt::runtime::abort(),
    }
}

unsafe fn init_thread_error(dst: *mut StdSystemError, value: i32) {
    let msg = CStr::from_ptr(syserror_map(value)).to_string_lossy();
    init_category_error(dst, value, &GENERIC_CATEGORY, &format!("{msg}: {msg}"));
}

const THREAD_ERRORS: [i32; 7] = [16, 22, 3, 12, 1, 36, 11];

pub(super) unsafe extern "win64" fn throw_cpp_error(code: i32) {
    let Some(&value) = THREAD_ERRORS.get(code as usize) else {
        crate::ucrt::runtime::abort();
    };
    ensure_vtables_registered();
    let Some((info, base)) = system_error_metadata() else {
        crate::ucrt::runtime::terminate();
    };
    let obj = crate::ucrt::heap::malloc(std::mem::size_of::<StdSystemError>()).cast::<StdSystemError>();
    if obj.is_null() {
        crate::ucrt::cxx::throw_bad_alloc();
    }
    init_thread_error(obj, value);
    super::vcruntime140::throw_cxx_exception_with_base(obj.cast(), info, base);
}

/// MSVC x64 `std::exception` / `std::runtime_error` (`0x18` bytes).
#[repr(C)]
struct StdException {
    vtable: *const Ptr,
    data: super::vcruntime140::StdExceptionData,
}
const _: () = assert!(std::mem::size_of::<StdException>() == 0x18);

/// MSVC x64 `std::error_category` (`0x10` bytes).
#[repr(C)]
struct StdErrorCategory {
    vtable: *const Ptr,
    addr: usize,
}
const _: () = assert!(std::mem::size_of::<StdErrorCategory>() == 0x10);
unsafe impl Sync for StdErrorCategory {}

/// MSVC x64 `std::error_code` / `std::error_condition` (`0x10` bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct StdErrorCode {
    val: i32,
    _pad: u32,
    cat: *const StdErrorCategory,
}
const _: () = assert!(std::mem::size_of::<StdErrorCode>() == 0x10);

/// MSVC x64 `std::system_error` (`0x28` bytes, inherits `std::runtime_error`).
#[repr(C)]
struct StdSystemError {
    base: StdException,
    code: StdErrorCode,
}
const _: () = assert!(std::mem::size_of::<StdSystemError>() == 0x28);

unsafe fn write_msvc_string(out: *mut [u8; 32], text: &str) {
    if out.is_null() {
        return;
    }
    let bytes = text.as_bytes();
    let mut raw = [0u8; 32];
    if bytes.len() < 16 {
        raw[..bytes.len()].copy_from_slice(bytes);
        raw[bytes.len()] = 0;
        raw[16..24].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
        raw[24..32].copy_from_slice(&15u64.to_le_bytes());
    } else {
        let cap = bytes.len();
        let buf = crate::ucrt::heap::malloc(cap + 1) as *mut u8;
        if !buf.is_null() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
            *buf.add(bytes.len()) = 0;
            raw[0..8].copy_from_slice(&(buf as usize as u64).to_le_bytes());
            raw[16..24].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
            raw[24..32].copy_from_slice(&(cap as u64).to_le_bytes());
        } else {
            raw[24..32].copy_from_slice(&15u64.to_le_bytes());
        }
    }
    std::ptr::write_unaligned(out, raw);
}

fn system_error_message(win_err: i32) -> String {
    let posix = unsafe { winerror_map(win_err) };
    if posix != 0 {
        let msg = unsafe { CStr::from_ptr(syserror_map(posix)) }.to_string_lossy();
        if msg != "unknown error" {
            return msg.into_owned();
        }
    }
    format!("system error {win_err}")
}

unsafe extern "win64" fn error_category_deleting_dtor(
    this: *mut StdErrorCategory,
    _flags: u32,
) -> *mut StdErrorCategory {
    this
}

unsafe extern "win64" fn system_category_name(_this: *const StdErrorCategory) -> *const c_char {
    c"system".as_ptr()
}

unsafe extern "win64" fn generic_category_name(_this: *const StdErrorCategory) -> *const c_char {
    c"generic".as_ptr()
}

unsafe extern "win64" fn system_category_message(
    _this: *const StdErrorCategory,
    out: *mut [u8; 32],
    errval: i32,
) -> *mut [u8; 32] {
    let msg = system_error_message(errval);
    write_msvc_string(out, &msg);
    out
}

unsafe extern "win64" fn generic_category_message(
    _this: *const StdErrorCategory,
    out: *mut [u8; 32],
    errval: i32,
) -> *mut [u8; 32] {
    let msg = CStr::from_ptr(syserror_map(errval)).to_string_lossy();
    write_msvc_string(out, &msg);
    out
}

unsafe extern "win64" fn system_category_default_error_condition(
    this: *const StdErrorCategory,
    out: *mut StdErrorCode,
    errval: i32,
) -> *mut StdErrorCode {
    if !out.is_null() {
        let posix = winerror_map(errval);
        let cond = if posix != 0 {
            StdErrorCode { val: posix, _pad: 0, cat: &GENERIC_CATEGORY }
        } else {
            StdErrorCode { val: errval, _pad: 0, cat: this }
        };
        std::ptr::write_unaligned(out, cond);
    }
    out
}

unsafe extern "win64" fn generic_category_default_error_condition(
    this: *const StdErrorCategory,
    out: *mut StdErrorCode,
    errval: i32,
) -> *mut StdErrorCode {
    if !out.is_null() {
        std::ptr::write_unaligned(out, StdErrorCode { val: errval, _pad: 0, cat: this });
    }
    out
}

unsafe extern "win64" fn error_category_equiv_code_int(
    this: *const StdErrorCategory,
    code: *const StdErrorCode,
    errval: i32,
) -> u8 {
    if this.is_null() || code.is_null() {
        return 0;
    }
    let c = std::ptr::read_unaligned(code);
    if c.val != errval || c.cat.is_null() {
        return 0;
    }
    let this_addr: usize = read_field(this, std::mem::offset_of!(StdErrorCategory, addr));
    let other_addr: usize = read_field(c.cat, std::mem::offset_of!(StdErrorCategory, addr));
    (this_addr == other_addr) as u8
}

unsafe extern "win64" fn error_category_equiv_int_cond(
    this: *const StdErrorCategory,
    errval: i32,
    cond: *const StdErrorCode,
) -> u8 {
    if this.is_null() || cond.is_null() {
        return 0;
    }
    let mut def = StdErrorCode { val: 0, _pad: 0, cat: std::ptr::null() };
    let vtable: *const Ptr = read_field(this, std::mem::offset_of!(StdErrorCategory, vtable));
    if !vtable.is_null() {
        let f = std::ptr::read_unaligned(vtable.add(3)).0 as usize;
        if f != 0 {
            let _ = crate::call_guest8(
                f,
                this as u64,
                &mut def as *mut StdErrorCode as u64,
                errval as u32 as u64,
                0,
                0,
                0,
                0,
                0,
            );
        }
    }
    let rhs = std::ptr::read_unaligned(cond);
    if def.val != rhs.val || def.cat.is_null() || rhs.cat.is_null() {
        return 0;
    }
    let a: usize = read_field(def.cat, std::mem::offset_of!(StdErrorCategory, addr));
    let b: usize = read_field(rhs.cat, std::mem::offset_of!(StdErrorCategory, addr));
    (a == b) as u8
}

// MSVC reverses overloaded virtuals of the same name: slot 4 = equivalent(error_code, int),
// slot 5 = equivalent(int, error_condition).
static SYSTEM_CATEGORY_VTABLE: [Ptr; 6] = [
    Ptr(error_category_deleting_dtor as *const ()),
    Ptr(system_category_name as *const ()),
    Ptr(system_category_message as *const ()),
    Ptr(system_category_default_error_condition as *const ()),
    Ptr(error_category_equiv_code_int as *const ()),
    Ptr(error_category_equiv_int_cond as *const ()),
];

static GENERIC_CATEGORY_VTABLE: [Ptr; 6] = [
    Ptr(error_category_deleting_dtor as *const ()),
    Ptr(generic_category_name as *const ()),
    Ptr(generic_category_message as *const ()),
    Ptr(generic_category_default_error_condition as *const ()),
    Ptr(error_category_equiv_code_int as *const ()),
    Ptr(error_category_equiv_int_cond as *const ()),
];

static SYSTEM_CATEGORY: StdErrorCategory = StdErrorCategory {
    vtable: SYSTEM_CATEGORY_VTABLE.as_ptr(),
    addr: 0x1fc7_0001,
};

static GENERIC_CATEGORY: StdErrorCategory = StdErrorCategory {
    vtable: GENERIC_CATEGORY_VTABLE.as_ptr(),
    addr: 0x1fc7_0002,
};

unsafe extern "win64" fn exception_deleting_dtor(
    this: *mut StdException,
    flags: u32,
) -> *mut StdException {
    rtti::deleting_dtor(this, flags, |item| {
        super::vcruntime140::__std_exception_destroy(std::ptr::addr_of_mut!((*item).data));
    })
}

unsafe extern "win64" fn exception_what(this: *const StdException) -> *const c_char {
    if !this.is_null() {
        let data: super::vcruntime140::StdExceptionData =
            read_field(this, std::mem::offset_of!(StdException, data));
        if !data.what.is_null() {
            return data.what;
        }
    }
    c"Unknown exception".as_ptr()
}

// A catch by value changes the dynamic type. Keep a complete object
// locator immediately before each vptr, including the sliced base classes.
// Wine 12.0-rc2 dlls/msvcp90/exception.c (MSVCP_VER > 110),
// Copyright 2010 Piotr Caban for CodeWeavers, LGPL-2.1-or-later.
const EXCEPTION_SLOTS: [Ptr; 2] = [
    Ptr(exception_deleting_dtor as *const ()),
    Ptr(exception_what as *const ()),
];
static EXCEPTION_TABLE: rtti::Table<2, 1> = rtti::Table::new(
    &raw const EXCEPTION_TABLE,
    [b".?AVexception@std@@"],
    EXCEPTION_SLOTS,
);
static RUNTIME_ERROR_TABLE: rtti::Table<2, 2> = rtti::Table::new(
    &raw const RUNTIME_ERROR_TABLE,
    [b".?AVruntime_error@std@@", b".?AVexception@std@@"],
    EXCEPTION_SLOTS,
);
static SYSTEM_ERROR_TABLE: rtti::Table<2, 4> = rtti::Table::new(
    &raw const SYSTEM_ERROR_TABLE,
    [
        b".?AVsystem_error@std@@",
        b".?AV_System_error@std@@",
        b".?AVruntime_error@std@@",
        b".?AVexception@std@@",
    ],
    [
        Ptr(ios::system_deleting_dtor as *const ()),
        Ptr(exception_what as *const ()),
    ],
);
static EXCEPTION_VTABLE: &[Ptr; 2] = &EXCEPTION_TABLE.slots;
static RUNTIME_ERROR_VTABLE: &[Ptr; 2] = &RUNTIME_ERROR_TABLE.slots;
static SYSTEM_ERROR_VTABLE: &[Ptr; 2] = &SYSTEM_ERROR_TABLE.slots;

unsafe extern "win64" fn exception_copy_ctor(
    dst: *mut StdException,
    src: *const StdException,
) -> *mut StdException {
    if !dst.is_null() && !src.is_null() {
        write_field(dst, std::mem::offset_of!(StdException, vtable), EXCEPTION_VTABLE.as_ptr());
        let src_data: super::vcruntime140::StdExceptionData =
            read_field(src, std::mem::offset_of!(StdException, data));
        let mut dst_data = super::vcruntime140::StdExceptionData {
            what: std::ptr::null(),
            do_free: 0,
        };
        super::vcruntime140::__std_exception_copy(&src_data, &mut dst_data);
        write_field(dst, std::mem::offset_of!(StdException, data), dst_data);
    }
    dst
}

unsafe extern "win64" fn runtime_error_copy_ctor(
    dst: *mut StdException,
    src: *const StdException,
) -> *mut StdException {
    if !dst.is_null() && !src.is_null() {
        write_field(dst, std::mem::offset_of!(StdException, vtable), RUNTIME_ERROR_VTABLE.as_ptr());
        let src_data: super::vcruntime140::StdExceptionData =
            read_field(src, std::mem::offset_of!(StdException, data));
        let mut dst_data = super::vcruntime140::StdExceptionData {
            what: std::ptr::null(),
            do_free: 0,
        };
        super::vcruntime140::__std_exception_copy(&src_data, &mut dst_data);
        write_field(dst, std::mem::offset_of!(StdException, data), dst_data);
    }
    dst
}

unsafe extern "win64" fn system_error_copy_ctor(
    dst: *mut StdSystemError,
    src: *const StdSystemError,
) -> *mut StdSystemError {
    if !dst.is_null() && !src.is_null() {
        write_field(
            dst,
            std::mem::offset_of!(StdSystemError, base) + std::mem::offset_of!(StdException, vtable),
            SYSTEM_ERROR_VTABLE.as_ptr(),
        );
        let src_data: super::vcruntime140::StdExceptionData = read_field(
            src,
            std::mem::offset_of!(StdSystemError, base) + std::mem::offset_of!(StdException, data),
        );
        let mut dst_data = super::vcruntime140::StdExceptionData {
            what: std::ptr::null(),
            do_free: 0,
        };
        super::vcruntime140::__std_exception_copy(&src_data, &mut dst_data);
        write_field(
            dst,
            std::mem::offset_of!(StdSystemError, base) + std::mem::offset_of!(StdException, data),
            dst_data,
        );
        let code: StdErrorCode = read_field(src, std::mem::offset_of!(StdSystemError, code));
        write_field(dst, std::mem::offset_of!(StdSystemError, code), code);
    }
    dst
}

/// Invoked solely via `ThrowInfo::pmfn_unwind` when `destruct_exception_object` tears down
/// the heap-allocated thrown `StdSystemError` after its catch block completes.
unsafe extern "win64" fn system_error_unwind_dtor(this: *mut StdSystemError) {
    if !this.is_null() {
        let mut data: super::vcruntime140::StdExceptionData = read_field(
            this,
            std::mem::offset_of!(StdSystemError, base) + std::mem::offset_of!(StdException, data),
        );
        super::vcruntime140::__std_exception_destroy(&mut data);
        write_field(
            this,
            std::mem::offset_of!(StdSystemError, base) + std::mem::offset_of!(StdException, data),
            data,
        );
        crate::ucrt::heap::free(this.cast());
    }
}

fn system_error_metadata() -> Option<(*const u8, usize)> {
    use crate::ucrt::cxx::ThrowSlab;
    static SLAB: ThrowSlab<4> = ThrowSlab::new();
    const SYSTEM_SIZE: usize = std::mem::size_of::<StdSystemError>();
    const BASE_SIZE: usize = std::mem::size_of::<StdException>();
    SLAB.metadata(
        [
            (SYSTEM_ERROR_TABLE.descriptor(0), SYSTEM_SIZE, system_error_copy_ctor as *const ()),
            (SYSTEM_ERROR_TABLE.descriptor(1), SYSTEM_SIZE, ios::system_base_copy_ctor as *const ()),
            (SYSTEM_ERROR_TABLE.descriptor(2), BASE_SIZE, runtime_error_copy_ctor as *const ()),
            (SYSTEM_ERROR_TABLE.descriptor(3), BASE_SIZE, exception_copy_ctor as *const ()),
        ],
        system_error_unwind_dtor as *const (),
    )
}

unsafe fn init_system_error(dst: *mut StdSystemError, win_err: i32) {
    init_category_error(dst, win_err, &SYSTEM_CATEGORY, &system_error_message(win_err));
}

unsafe fn init_category_error(
    dst: *mut StdSystemError,
    value: i32,
    category: *const StdErrorCategory,
    msg: &str,
) {
    let len = msg.len() + 1;
    let buf = crate::ucrt::heap::malloc(len) as *mut c_char;
    let data = if !buf.is_null() {
        std::ptr::copy_nonoverlapping(msg.as_ptr(), buf as *mut u8, msg.len());
        *(buf as *mut u8).add(msg.len()) = 0;
        super::vcruntime140::StdExceptionData { what: buf, do_free: 1 }
    } else {
        super::vcruntime140::StdExceptionData {
            what: c"system error".as_ptr(),
            do_free: 0,
        }
    };
    write_field(
        dst,
        std::mem::offset_of!(StdSystemError, base) + std::mem::offset_of!(StdException, vtable),
        SYSTEM_ERROR_VTABLE.as_ptr(),
    );
    write_field(
        dst,
        std::mem::offset_of!(StdSystemError, base) + std::mem::offset_of!(StdException, data),
        data,
    );
    write_field(
        dst,
        std::mem::offset_of!(StdSystemError, code),
        StdErrorCode { val: value, _pad: 0, cat: category },
    );
}

pub(super) unsafe extern "win64" fn xbad_alloc() {
    crate::ucrt::cxx::throw_bad_alloc()
}

pub(super) unsafe extern "win64" fn xget_last_error() {
    ensure_vtables_registered();
    let err = crate::teb::last_error() as i32;
    let Some((info, base)) = system_error_metadata() else {
        crate::ucrt::runtime::terminate();
    };
    let obj = crate::ucrt::heap::calloc(1, std::mem::size_of::<StdSystemError>())
        as *mut StdSystemError;
    if obj.is_null() {
        // Catch records can outlive this frame. Never throw a stack address.
        crate::ucrt::cxx::throw_bad_alloc();
    }
    init_system_error(obj, err);
    super::vcruntime140::throw_cxx_exception_with_base(obj.cast(), info, base);
}

pub(super) unsafe extern "win64" fn execute_once(
    flag: *mut c_void,
    callback: Option<crate::sync::InitOnceFn>,
    pv: *mut c_void,
) -> i32 {
    let Some(cb) = callback else {
        crate::teb::set_last_error(crate::types::err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    if flag.is_null() {
        crate::teb::set_last_error(crate::types::err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    crate::sync::InitOnceExecuteOnce(flag, cb, pv, std::ptr::null_mut())
}

pub(super) unsafe extern "win64" fn xbad_function_call() {
    crate::ucrt::cxx::throw_bad_function_call()
}

pub(super) unsafe extern "win64" fn xinvalid_argument(msg: *const c_char) {
    crate::ucrt::cxx::throw_std_failure(crate::ucrt::cxx::StdFailure::InvalidArgument, msg)
}

pub(super) unsafe extern "win64" fn xlength_error(msg: *const c_char) {
    crate::ucrt::cxx::throw_std_failure(crate::ucrt::cxx::StdFailure::LengthError, msg)
}

pub(super) unsafe extern "win64" fn xout_of_range(msg: *const c_char) {
    crate::ucrt::cxx::throw_std_failure(crate::ucrt::cxx::StdFailure::OutOfRange, msg)
}

pub(super) unsafe extern "win64" fn xoverflow_error(msg: *const c_char) {
    crate::ucrt::cxx::throw_std_failure(crate::ucrt::cxx::StdFailure::OverflowError, msg)
}

pub(super) unsafe extern "win64" fn xruntime_error(msg: *const c_char) {
    crate::ucrt::cxx::throw_std_failure(crate::ucrt::cxx::StdFailure::RuntimeError, msg)
}

pub static RAISE_HANDLER: AtomicUsize = AtomicUsize::new(0);

pub(super) unsafe extern "win64" fn xregex_error(err: i32) {
    crate::ucrt::cxx::throw_regex_error(err)
}

pub(super) unsafe extern "win64" fn std_uncaught_exception() -> u8 {
    super::vcruntime140::__uncaught_exception()
}

pub(super) unsafe extern "win64" fn std_uncaught_exceptions() -> i32 {
    super::vcruntime140::__uncaught_exceptions()
}

// ---------------------------------------------------------------------------
// 4. `std::exception_ptr` (`__ExceptionPtr*`, `0x180002440..0x180002710`)
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/msvcp90/exception.c, Copyright 2010 Piotr Caban
// for CodeWeavers, LGPL-2.1-or-later. Compare tests record identity, while
// swap moves the entire pair without adjusting either reference count.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct ExceptionPtr {
    ptr: *mut c_void,
    ctrl: *mut AtomicU32,
}

pub(super) unsafe extern "win64" fn exception_ptr_create(dst: *mut ExceptionPtr) {
    if !dst.is_null() {
        dst.write_unaligned(ExceptionPtr {
            ptr: std::ptr::null_mut(),
            ctrl: std::ptr::null_mut(),
        });
    }
}

pub(super) unsafe extern "win64" fn exception_ptr_destroy(dst: *mut ExceptionPtr) {
    if dst.is_null() {
        return;
    }
    let ctrl = dst.read_unaligned().ctrl;
    exception_ptr_create(dst);
    exception_storage::release(ctrl);
}

pub(super) unsafe extern "win64" fn exception_ptr_copy(dst: *mut ExceptionPtr, src: *const ExceptionPtr) {
    if dst.is_null() {
        return;
    }
    if src.is_null() {
        return exception_ptr_create(dst);
    }
    let ep = src.read_unaligned();
    if !ep.ctrl.is_null() {
        (*ep.ctrl).fetch_add(1, Ordering::Relaxed);
    }
    dst.write_unaligned(ep);
}

pub(super) unsafe extern "win64" fn exception_ptr_assign(dst: *mut ExceptionPtr, src: *const ExceptionPtr) {
    if !dst.is_null() && !std::ptr::eq(dst, src) {
        exception_ptr_destroy(dst);
        exception_ptr_copy(dst, src);
    }
}

pub(super) unsafe extern "win64" fn exception_ptr_to_bool(ep: *const ExceptionPtr) -> u8 {
    (!ep.is_null() && !ep.read_unaligned().ptr.is_null()) as u8
}

pub(super) unsafe extern "win64" fn exception_ptr_compare(a: *const ExceptionPtr, b: *const ExceptionPtr) -> u8 {
    u8::from(!a.is_null() && !b.is_null() && a.read_unaligned().ptr == b.read_unaligned().ptr)
}

pub(super) unsafe extern "win64" fn exception_ptr_swap(a: *mut ExceptionPtr, b: *mut ExceptionPtr) {
    if !a.is_null() && !b.is_null() && a != b {
        let tmp = a.read_unaligned();
        a.write_unaligned(b.read_unaligned());
        b.write_unaligned(tmp);
    }
}

pub(super) unsafe extern "win64" fn exception_ptr_current_exception(dst: *mut ExceptionPtr) {
    exception_storage::current(dst);
}

pub(super) unsafe extern "win64" fn exception_ptr_copy_exception(
    dst: *mut ExceptionPtr,
    exc_obj: *const c_void,
    throw_info: *const c_void,
) {
    exception_storage::copy_exception(dst, exc_obj, throw_info);
}

pub(super) unsafe extern "win64" fn exception_ptr_rethrow(ep: *const ExceptionPtr) {
    exception_storage::rethrow::<140>(ep);
}

// ---------------------------------------------------------------------------
// 5. `Concurrency::details` (`0x180003b90`, `0x180012830..0x180012960`)
// ---------------------------------------------------------------------------

#[repr(C)]
pub(super) struct ThreadpoolChore {
    work: *mut TpWork,
    callback: usize,
    context: *mut c_void,
}

pub(super) unsafe extern "win64" fn task_continuation_context_ctor(this: *mut u8) -> *mut u8 {
    if !this.is_null() {
        // MSVC 14.16 ppltasks.cpp initializes the desktop context with
        // capture disabled and _M_RunInline false. Preserve tail padding.
        this.cast::<u64>().write_unaligned(0);
        this.add(8).write(0);
    }
    this
}

pub(super) unsafe extern "win64" fn concurrency_get_current_thread_id() -> u32 {
    GetCurrentThreadId()
}

// Desktop MSVC 14.16, crt/src/stl/ppltasks.cpp. The fast-fail reason
// is FAST_FAIL_INVALID_ARG, distinct from the stack-cookie failure path.
pub(super) unsafe extern "win64" fn report_unobserved_exception() -> ! {
    const PF_FASTFAIL_AVAILABLE: u32 = 23;
    if crate::kernel32::sysinfo::IsProcessorFeaturePresent(PF_FASTFAIL_AVAILABLE) != 0 {
        crate::msvcrt::startup::fast_fail_invalid_arg(report_unobserved_exception as *const ());
    }
    crate::ucrt::runtime::terminate()
}

// Desktop MSVC 14.16, crt/src/stl/ppltasks.cpp. Only the app/WinRT
// branch owns a COM context or sends asynchronous causality events.
// The desktop methods preserve object storage. _LogScheduleTask also
// consumes a one-byte continuation flag in RDX.
pub(super) unsafe extern "win64" fn desktop_context(_this: *mut c_void) {}
pub(super) unsafe extern "win64" fn desktop_assign_context(
    _this: *mut c_void,
    _context: *mut c_void,
) {
    // Desktop _ContextCallback has no IContextCallback reference to own.
}
pub(super) unsafe extern "win64" fn desktop_task_event(_this: *mut c_void) {}
pub(super) unsafe extern "win64" fn desktop_task_schedule(_this: *mut c_void, _continuation: u8) {}

// MSVC 14.16 include/ppltasks.h keeps this empty compatibility export.
// The holder's destructor separately calls _ReportUnobservedException.
pub(super) unsafe extern "win64" fn report_unhandled_error(_this: *mut c_void) {}

// The desktop _ContextCallback and _Task_impl_base both answer false.
// Only the WinRT branch checks apartment type or disallows blocking.
pub(super) unsafe extern "win64" fn is_current_origin_sta() -> u8 {
    0
}

pub(super) unsafe extern "win64" fn call_in_context(
    _this: *const c_void,
    func: *mut usize,
    _ignore_disconnect: u8,
) {
    // MSVC 14.16 ppltasks.cpp invokes std::function<void()>::operator().
    // Win64 passes the 64-byte object indirectly. The final pointer refers
    // to its small-object buffer or a separately allocated implementation.
    if func.is_null() {
        return;
    }
    let callable = func.add(7).read_unaligned();
    if callable == 0 {
        crate::ucrt::cxx::throw_bad_function_call();
    }
    let vtable = (callable as *const *const usize).read_unaligned();
    let do_call_va = vtable.add(2).read_unaligned();
    let _ = crate::call_guest8(do_call_va, callable as u64, 0, 0, 0, 0, 0, 0, 0);
    // Reload the pointer because a callback can replace or empty itself.
    let callable_after = func.add(7).read_unaligned();
    if callable_after != 0 {
        let vtable = std::ptr::read_unaligned(callable_after as *const *const usize);
        let delete_this_va = vtable.add(4).read_unaligned();
        let _ = crate::call_guest8(
            delete_this_va,
            callable_after as u64,
            (callable_after != func as usize) as u64,
            0, 0, 0, 0, 0, 0,
        );
        std::ptr::write_unaligned(func.add(7), 0);
    }
}

// Wine 12.0-rc2 dlls/msvcp90/{details.c,msvcp_main.c}. Copyright
// 2010 Piotr Caban for CodeWeavers, LGPL-2.1-or-later.
pub(super) unsafe extern "win64" fn next_async_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::SeqCst)
}

unsafe extern "win64" fn chore_work_callback(
    _instance: *mut c_void,
    context: *mut c_void,
    _work: *mut c_void,
) {
    let chore = context.cast::<ThreadpoolChore>();
    if !chore.is_null() {
        let cb = std::ptr::addr_of!((*chore).callback).read_unaligned();
        if cb != 0 {
            let arg = std::ptr::addr_of!((*chore).context).read_unaligned();
            let _ = crate::call_guest8(cb, arg as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

pub(super) unsafe extern "win64" fn reschedule_chore(chore: *const ThreadpoolChore) -> i32 {
    if chore.is_null() {
        return -1;
    }
    let work = std::ptr::addr_of!((*chore).work).read_unaligned();
    if work.is_null() {
        return -1;
    }
    SubmitThreadpoolWork(work);
    0
}

pub(super) unsafe extern "win64" fn schedule_chore(chore: *mut ThreadpoolChore) -> i32 {
    ensure_vtables_registered();
    if chore.is_null() {
        return -1;
    }
    // The caller initializes only the callback and context. Do not read a
    // potentially indeterminate work pointer until it has been constructed.
    // Only chore.callback is a guest address. Keep the native adapter out
    // of the guest callback registry and its executable-address validator.
    let work = create_host_work(chore_work_callback, chore.cast());
    std::ptr::addr_of_mut!((*chore).work).write_unaligned(work);
    reschedule_chore(chore)
}

pub(super) unsafe extern "win64" fn release_chore(chore: *mut ThreadpoolChore) {
    if !chore.is_null() {
        let slot = std::ptr::addr_of_mut!((*chore).work);
        let work = slot.read_unaligned();
        if !work.is_null() {
            slot.write_unaligned(std::ptr::null_mut());
            CloseThreadpoolWork(work);
        }
    }
}

// ---------------------------------------------------------------------------
// 6. Locale & Facets (`_Locinfo`, `locale`, `_Locimp`, `facet`, `_Yarn<char>`,
//    `ctype<char>`, `codecvt`, `_Strcoll`, `_Strxfrm`)
// ---------------------------------------------------------------------------

#[repr(C, align(16))]
pub struct LocaleId(UnsafeCell<[u64; 2]>);
unsafe impl Sync for LocaleId {}

pub static ID_CODECVT_W: LocaleId = LocaleId(UnsafeCell::new([1, 0]));
pub static ID_COLLATE_D: LocaleId = LocaleId(UnsafeCell::new([2, 0]));
pub static ID_CTYPE_D: LocaleId = LocaleId(UnsafeCell::new([3, 0]));
pub static ID_NUMPUNCT_D: LocaleId = LocaleId(UnsafeCell::new([4, 0]));
pub static ID_CTYPE_W: LocaleId = LocaleId(UnsafeCell::new([8, 0]));

pub(super) unsafe extern "win64" fn locale_id_operator_usize(this: *mut usize) -> usize {
    locale::id_value(this)
}

pub(super) unsafe extern "win64" fn yarn_assign(this: *mut *mut u8, s: *const c_char) -> *mut *mut u8 {
    locale::yarn_char_set(this.cast(), s.cast()).cast()
}

/// `_Locinfo` (`0x68` bytes, `0x1800044f0`).
#[repr(C)]
pub struct Locinfo {
    pub lock: i32,
    pub _pad0: i32,
    pub days: [*mut u8; 2],
    pub months: [*mut u8; 2],
    pub ampm: [*mut u8; 2],
    pub time_names: [*mut u8; 2],
    pub old_locname: [*mut u8; 2],
    pub new_locname: [*mut u8; 2],
}

pub(super) unsafe extern "win64" fn locinfo_ctor(this: *mut u8, name: *const c_char) -> *mut u8 {
    locale::locinfo_from(this, name)
}

pub(super) unsafe extern "win64" fn locinfo_ctor_cat(this: *mut u8, _cat: i32, name: *const c_char) -> *mut u8 {
    locale::locinfo_from_category(this, _cat, name)
}

pub(super) unsafe extern "win64" fn locinfo_getname(this: *const u8) -> *const c_char {
    if this.is_null() {
        return c"C".as_ptr();
    }
    let p = std::ptr::read_unaligned(this.add(0x58) as *const *const c_char);
    if p.is_null() || *p == 0 { c"C".as_ptr() } else { p }
}

pub(super) unsafe extern "win64" fn locinfo_dtor(this: *mut u8) {
    locale::locinfo_destroy(this)
}

#[repr(C)]
pub struct Collvec {
    pub page: u32,
    pub _pad: u32,
    pub locale_name: *mut u16,
}

#[repr(C)]
pub struct Cvtvec {
    pub page: u32,
    pub mb_cur_max: u32,
    pub is_clocale: i32,
    pub is_lead_byte: [u8; 32],
}

pub(super) unsafe extern "win64" fn locinfo_getcoll(_this: *const u8, out: *mut Collvec) -> *mut Collvec {
    super::msvcp_win::mpw_getcoll(out)
}

pub(super) unsafe extern "win64" fn locinfo_getcvt(_this: *const u8, out: *mut Cvtvec) -> *mut Cvtvec {
    codecvt::getcvt(out)
}

pub(super) unsafe extern "win64" fn locinfo_getfalse(_this: *const u8) -> *const c_char {
    c"false".as_ptr()
}

pub(super) unsafe extern "win64" fn locinfo_gettrue(_this: *const u8) -> *const c_char {
    c"true".as_ptr()
}

pub(super) unsafe extern "win64" fn locinfo_getlconv(_this: *const u8) -> *const crate::ucrt::locale::Lconv {
    crate::ucrt::locale::localeconv()
}

pub unsafe extern "win64" fn _Strcoll(
    s1: *const u8,
    e1: *const u8,
    s2: *const u8,
    e2: *const u8,
    coll: *const Collvec,
) -> i32 {
    locale::collate::compare_bytes(s1, e1, s2, e2, coll)
}

pub unsafe extern "win64" fn _Strxfrm(
    dst: *mut u8,
    dst_end: *mut u8,
    src: *const u8,
    src_end: *const u8,
    coll: *const Collvec,
) -> usize {
    locale::collate::transform_bytes(dst, dst_end, src, src_end, coll)
}

/// `std::locale::facet` (`0x10` bytes, `0x180004810`).
#[repr(C)]
pub struct Facet {
    pub vtable: *const Ptr,
    pub refs: AtomicU32,
    pub _pad: u32,
}

static FACET_VTABLE: &[Ptr; 3] = &locale::FACET_TABLE.slots;

unsafe fn unaligned_atomic_u32_fetch_add(ptr: *mut u8, delta: u32) -> u32 {
    // The STL _Decref leaves an unreferenced facet at zero.
    let update = |prev: u32| {
        if delta == u32::MAX { prev.saturating_sub(1) } else { prev.wrapping_add(delta) }
    };
    if (ptr as usize).is_multiple_of(std::mem::align_of::<AtomicU32>()) {
        (*(ptr as *const AtomicU32))
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |prev| Some(update(prev)))
            .unwrap()
    } else {
        static UNALIGNED_REF_LOCK: Mutex<()> = Mutex::new(());
        let _g = UNALIGNED_REF_LOCK.lock().unwrap();
        let prev = std::ptr::read_unaligned(ptr as *const u32);
        std::ptr::write_unaligned(ptr as *mut u32, update(prev));
        prev
    }
}

unsafe extern "win64" fn facet_deleting_dtor(this: *mut Facet, flags: u32) -> *mut Facet {
    rtti::deleting_dtor(this, flags, |p| facet_dtor(p))
}

pub(super) unsafe extern "win64" fn facet_ctor(this: *mut Facet, refs: usize) -> *mut Facet {
    ensure_vtables_registered();
    if !this.is_null() {
        write_field(this, std::mem::offset_of!(Facet, vtable), FACET_VTABLE.as_ptr());
        write_field(this, std::mem::offset_of!(Facet, refs), refs as u32);
        write_field(this, std::mem::offset_of!(Facet, _pad), 0u32);
    }
    this
}

pub(super) unsafe extern "win64" fn facet_dtor(this: *mut Facet) {
    if !this.is_null() {
        write_field(this, std::mem::offset_of!(Facet, vtable), FACET_VTABLE.as_ptr());
    }
}

pub(super) unsafe extern "win64" fn facet_incref(this: *mut Facet) {
    if !this.is_null() {
        let refs_ptr = field_ptr::<_, u8>(this, std::mem::offset_of!(Facet, refs));
        unaligned_atomic_u32_fetch_add(refs_ptr, 1);
    }
}

pub(super) unsafe extern "win64" fn facet_decref(this: *mut Facet) -> *mut Facet {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let refs_ptr = field_ptr::<_, u8>(this, std::mem::offset_of!(Facet, refs));
    if unaligned_atomic_u32_fetch_add(refs_ptr, u32::MAX) <= 1 {
        this
    } else {
        std::ptr::null_mut()
    }
}

/// `std::locale::_Locimp` (`0x38` bytes, `0x180011840`).
#[repr(C)]
pub struct Locimp {
    pub vtable: *const Ptr,
    pub refs: AtomicU32,
    pub _pad0: u32,
    pub facetvec: *mut *mut Facet,
    pub facetcount: usize,
    pub catmask: i32,
    pub transparent: u8,
    pub _pad1: [u8; 3],
    pub name: *mut c_char,
    pub cloc_inline_name: [u8; 8],
}
const _: () = assert!(std::mem::size_of::<Locimp>() == 0x38);

pub(super) unsafe extern "win64" fn locale_getgloballocale() -> *mut Locimp {
    locale::current_global()
}

pub(super) unsafe extern "win64" fn locale_init(do_incref: u8) -> *mut Locimp {
    locale::init_global(do_incref != 0)
}

pub(super) unsafe extern "win64" fn locimp_new_bool(transparent: u8) -> *mut Locimp {
    locale::new_locimp(transparent)
}

pub(super) unsafe extern "win64" fn locimp_makeloc(
    lobj: *const u8,
    cat: i32,
    ptrimp: *mut Locimp,
    ptrloc: *const c_void,
) -> *mut Locimp {
    locale::make::make_all::<140>(lobj, cat, ptrimp, ptrloc)
}

pub(super) unsafe extern "win64" fn locimp_new(src: *const Locimp) -> *mut Locimp {
    locale::clone_locimp(src)
}

pub(super) unsafe extern "win64" fn locimp_addfac(this: *mut Locimp, fac: *mut Facet, id: usize) {
    if !locale::add_facet(this, fac, id) {
        log::error!("std::locale::_Locimp::_Addfac failed for id {id}");
    }
}

/// `std::ctype<char>` (`0x30` bytes, `0x180006010`).
#[repr(C)]
pub struct CtypeChar {
    pub vtable: *const Ptr,
    pub refs: AtomicU32,
    pub _pad0: u32,
    pub page: u32,
    pub _pad1: u32,
    pub table: *const u16,
    pub delfl: i32,
    pub _pad2: i32,
    pub locale_name: *mut u16,
}
const _: () = assert!(std::mem::size_of::<CtypeChar>() == 0x30);

/// `std::ctype<wchar_t>` (`0x60` bytes on MSVC x64: `facet` + `_Ctypevec` + `_Cvtvec`).
#[repr(C)]
pub struct CtypeW {
    pub vtable: *const Ptr,
    pub refs: AtomicU32,
    pub _pad0: u32,
    pub page: u32,
    pub _pad1: u32,
    pub table: *const u16,
    pub delfl: i32,
    pub _pad2: u32,
    pub locale_name: *mut u16,
    pub cvt: Cvtvec,
}
const _: () = assert!(std::mem::size_of::<CtypeW>() == 0x60);

use self::ctype::{
    char_getcat as ctype_getcat, char_tolower_ch as ctype_tolower_char,
    char_tolower as ctype_tolower_range, wide_getcat as ctype_w_getcat,
    wide_toupper as ctype_w_toupper_range, wide_widen_ch as ctype_w_widen_char,
};

/// `std::codecvt<char32_t, char, mbstate_t>` (`0x18` bytes) & `std::codecvt<wchar_t, char, mbstate_t>` (`0x40` bytes).
#[repr(C)]
pub struct CodecvtU32 {
    pub vtable: *const Ptr,
    pub refs: AtomicU32,
    pub _pad: u32,
    pub maxcode: u32,
    pub mode: u32,
}

#[repr(C)]
pub struct CodecvtW {
    pub vtable: *const Ptr,
    pub refs: AtomicU32,
    pub _pad: u32,
    pub cvt: Cvtvec,
}

pub(super) mod codecvt;
use self::codecvt::{
    codecvt_always_noconv, codecvt_d_getcat, codecvt_d_in, codecvt_d_out,
    codecvt_u32_ctor, codecvt_u32_in, codecvt_u32_out, codecvt_unshift,
    codecvt_w_ctor, codecvt_w_getcat, codecvt_w_in, codecvt_w_out,
};

// ---------------------------------------------------------------------------
// 7. Streams (`basic_streambuf`, `basic_ios`, `basic_istream`, `basic_ostream`,
//    `basic_iostream`, `std::cout`, `std::cerr`)
// ---------------------------------------------------------------------------

/// `std::basic_streambuf<char>` (`0x68` bytes, `0x180003c90`).
#[repr(C)]
pub struct BasicStreambuf {
    pub vtable: *const Ptr,
    pub gfirst: *mut u8,
    pub pfirst: *mut u8,
    pub igfirst: *mut *mut u8,
    pub ipfirst: *mut *mut u8,
    pub gnext: *mut u8,
    pub pnext: *mut u8,
    pub ignext: *mut *mut u8,
    pub ipnext: *mut *mut u8,
    pub gcount: i32,
    pub pcount: i32,
    pub igcount: *mut i32,
    pub ipcount: *mut i32,
    pub plocale: *mut [usize; 2],
}
const _: () = assert!(std::mem::size_of::<BasicStreambuf>() == 0x68);

const BASIC_STREAMBUF_VTABLE: [Ptr; 15] = [
    Ptr(streambuf_deleting_dtor as *const ()),
    Ptr(streambuf_lock as *const ()),
    Ptr(streambuf_unlock as *const ()),
    Ptr(streambuf_overflow as *const ()),
    Ptr(streambuf_pbackfail as *const ()),
    Ptr(streambuf_showmanyc as *const ()),
    Ptr(streambuf_underflow as *const ()),
    Ptr(streambuf_uflow as *const ()),
    Ptr(streambuf_xsgetn as *const ()),
    Ptr(streambuf_xsputn as *const ()),
    Ptr(streambuf_seekoff as *const ()),
    Ptr(streambuf_seekpos as *const ()),
    Ptr(streambuf_setbuf as *const ()),
    Ptr(streambuf_sync as *const ()),
    Ptr(streambuf_imbue as *const ()),
];

#[inline]
unsafe fn read_field<S, T>(base: *const S, offset: usize) -> T {
    std::ptr::read_unaligned((base as *const u8).add(offset) as *const T)
}

#[inline]
unsafe fn write_field<S, T>(base: *mut S, offset: usize, val: T) {
    std::ptr::write_unaligned((base as *mut u8).add(offset) as *mut T, val)
}

#[inline]
unsafe fn field_ptr<S, T>(base: *mut S, offset: usize) -> *mut T {
    (base as *mut u8).add(offset) as *mut T
}

// A constructed basic_streambuf owns a separate locale. Allocate the
// wrapper before taking the global reference. If locale construction
// fails, there is no constructed object whose destructor can release it.
unsafe fn try_streambuf_locale() -> *mut [usize; 2] {
    // C++ new retries the new-handler even when C malloc's _newmode is
    // disabled. Defer the throw until callers release any pending result.
    let loc = crate::msvcrt::alloc::operator_new(16).cast::<[usize; 2]>();
    if !loc.is_null() && locale::locale_ctor(loc).is_null() {
        crate::ucrt::heap::free(loc.cast());
        return std::ptr::null_mut();
    }
    loc
}

unsafe fn streambuf_locale() -> *mut [usize; 2] {
    let loc = try_streambuf_locale();
    if loc.is_null() {
        crate::ucrt::cxx::throw_bad_alloc();
    }
    loc
}

pub(super) unsafe extern "win64" fn streambuf_ctor(this: *mut BasicStreambuf) -> *mut BasicStreambuf {
    ensure_vtables_registered();
    if !this.is_null() {
        write_field(this, std::mem::offset_of!(BasicStreambuf, vtable), streambuf::CHAR_VTABLE);
        write_field(this, std::mem::offset_of!(BasicStreambuf, gfirst), std::ptr::null_mut::<u8>());
        write_field(this, std::mem::offset_of!(BasicStreambuf, pfirst), std::ptr::null_mut::<u8>());
        write_field(
            this,
            std::mem::offset_of!(BasicStreambuf, igfirst),
            field_ptr::<_, *mut u8>(this, std::mem::offset_of!(BasicStreambuf, gfirst)),
        );
        write_field(
            this,
            std::mem::offset_of!(BasicStreambuf, ipfirst),
            field_ptr::<_, *mut u8>(this, std::mem::offset_of!(BasicStreambuf, pfirst)),
        );
        write_field(this, std::mem::offset_of!(BasicStreambuf, gnext), std::ptr::null_mut::<u8>());
        write_field(this, std::mem::offset_of!(BasicStreambuf, pnext), std::ptr::null_mut::<u8>());
        write_field(
            this,
            std::mem::offset_of!(BasicStreambuf, ignext),
            field_ptr::<_, *mut u8>(this, std::mem::offset_of!(BasicStreambuf, gnext)),
        );
        write_field(
            this,
            std::mem::offset_of!(BasicStreambuf, ipnext),
            field_ptr::<_, *mut u8>(this, std::mem::offset_of!(BasicStreambuf, pnext)),
        );
        write_field(this, std::mem::offset_of!(BasicStreambuf, gcount), 0i32);
        write_field(this, std::mem::offset_of!(BasicStreambuf, pcount), 0i32);
        write_field(
            this,
            std::mem::offset_of!(BasicStreambuf, igcount),
            field_ptr::<_, i32>(this, std::mem::offset_of!(BasicStreambuf, gcount)),
        );
        write_field(
            this,
            std::mem::offset_of!(BasicStreambuf, ipcount),
            field_ptr::<_, i32>(this, std::mem::offset_of!(BasicStreambuf, pcount)),
        );
        let slot = std::mem::offset_of!(BasicStreambuf, plocale);
        write_field(this, slot, std::ptr::null_mut::<[usize; 2]>());
        write_field(this, slot, streambuf_locale());
    }
    this
}

pub(super) unsafe extern "win64" fn streambuf_dtor(this: *mut BasicStreambuf) {
    if !this.is_null() {
        write_field(this, std::mem::offset_of!(BasicStreambuf, vtable), streambuf::CHAR_VTABLE);
        let plocale: *mut [usize; 2] = read_field(this, std::mem::offset_of!(BasicStreambuf, plocale));
        if !plocale.is_null() {
            locale::locale_dtor(plocale);
            crate::ucrt::heap::free(plocale.cast());
            write_field(this, std::mem::offset_of!(BasicStreambuf, plocale), std::ptr::null_mut::<[usize; 2]>());
        }
    }
}

unsafe extern "win64" fn streambuf_deleting_dtor(
    this: *mut BasicStreambuf,
    flags: u32,
) -> *mut BasicStreambuf {
    rtti::deleting_dtor(this, flags, |p| streambuf_dtor(p))
}

pub(super) unsafe extern "win64" fn streambuf_lock(_this: *mut BasicStreambuf) {}
pub(super) unsafe extern "win64" fn streambuf_unlock(_this: *mut BasicStreambuf) {}
unsafe extern "win64" fn streambuf_overflow(_this: *mut BasicStreambuf, _ch: i32) -> i32 {
    -1
}
pub(super) unsafe extern "win64" fn streambuf_pbackfail(_this: *mut BasicStreambuf, _ch: i32) -> i32 {
    -1
}
pub(super) unsafe extern "win64" fn streambuf_showmanyc(_this: *mut BasicStreambuf) -> i64 {
    0
}
pub(super) unsafe extern "win64" fn streambuf_underflow(_this: *mut BasicStreambuf) -> i32 {
    -1
}

pub(super) unsafe extern "win64" fn streambuf_uflow(this: *mut BasicStreambuf) -> i32 {
    if this.is_null() {
        return -1;
    }
    let vtable: *const Ptr = read_field(this, std::mem::offset_of!(BasicStreambuf, vtable));
    if vtable.is_null() {
        return -1;
    }
    let underflow = std::ptr::read_unaligned(vtable.add(6)).0 as usize;
    if crate::call_guest8(underflow, this as u64, 0, 0, 0, 0, 0, 0, 0) as i32 == -1 {
        return -1;
    }
    let cnt: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, igcount));
    let nxt: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ignext));
    if cnt.is_null() || nxt.is_null() {
        return -1;
    }
    let p = std::ptr::read_unaligned(nxt);
    if p.is_null() {
        return -1;
    }
    let cur_cnt = std::ptr::read_unaligned(cnt);
    std::ptr::write_unaligned(cnt, cur_cnt.wrapping_sub(1));
    std::ptr::write_unaligned(nxt, p.add(1));
    std::ptr::read_unaligned(p) as i32
}

pub(super) unsafe extern "win64" fn streambuf_xsgetn(
    this: *mut BasicStreambuf,
    mut dst: *mut u8,
    count: i64,
) -> i64 {
    if this.is_null() || dst.is_null() || count <= 0 {
        return 0;
    }
    let mut rem = count;
    while rem > 0 {
        let ignext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ignext));
        let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, igcount));
        let src = if !ignext.is_null() { std::ptr::read_unaligned(ignext) } else { std::ptr::null_mut() };
        let cur_cnt = if !igcount.is_null() { std::ptr::read_unaligned(igcount) } else { 0 };
        let avail = if !src.is_null() { cur_cnt.max(0) as i64 } else { 0 };
        if avail > 0 {
            let n = rem.min(avail) as usize;
            std::ptr::copy_nonoverlapping(src, dst, n);
            std::ptr::write_unaligned(ignext, src.add(n));
            std::ptr::write_unaligned(igcount, cur_cnt.wrapping_sub(n as i32));
            dst = dst.add(n);
            rem -= n as i64;
        } else {
            let vtable: *const Ptr = read_field(this, std::mem::offset_of!(BasicStreambuf, vtable));
            if vtable.is_null() {
                break;
            }
            let uflow = std::ptr::read_unaligned(vtable.add(7)).0 as usize;
            let c = crate::call_guest8(uflow, this as u64, 0, 0, 0, 0, 0, 0, 0) as i32;
            if c == -1 {
                break;
            }
            std::ptr::write_unaligned(dst, c as u8);
            dst = dst.add(1);
            rem -= 1;
        }
    }
    count - rem
}

pub(super) unsafe extern "win64" fn streambuf_xsputn(
    this: *mut BasicStreambuf,
    mut src: *const u8,
    count: i64,
) -> i64 {
    if this.is_null() || src.is_null() || count <= 0 {
        return 0;
    }
    let mut rem = count;
    while rem > 0 {
        let ipnext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipnext));
        let ipcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipcount));
        let dst = if !ipnext.is_null() { std::ptr::read_unaligned(ipnext) } else { std::ptr::null_mut() };
        let cur_cnt = if !ipcount.is_null() { std::ptr::read_unaligned(ipcount) } else { 0 };
        let avail = if !dst.is_null() { cur_cnt.max(0) as i64 } else { 0 };
        if avail > 0 {
            let n = rem.min(avail) as usize;
            std::ptr::copy_nonoverlapping(src, dst, n);
            std::ptr::write_unaligned(ipnext, dst.add(n));
            std::ptr::write_unaligned(ipcount, cur_cnt.wrapping_sub(n as i32));
            src = src.add(n);
            rem -= n as i64;
        } else {
            let vtable: *const Ptr = read_field(this, std::mem::offset_of!(BasicStreambuf, vtable));
            if vtable.is_null() {
                break;
            }
            let overflow = std::ptr::read_unaligned(vtable.add(3)).0 as usize;
            let ch = std::ptr::read_unaligned(src);
            if crate::call_guest8(overflow, this as u64, ch as u64, 0, 0, 0, 0, 0, 0) as i32 == -1 {
                break;
            }
            src = src.add(1);
            rem -= 1;
        }
    }
    count - rem
}

pub(super) unsafe extern "win64" fn streambuf_seekoff(
    _this: *mut BasicStreambuf,
    out: *mut [i64; 3],
    _off: i64,
    _way: i32,
    _mode: i32,
) -> *mut [i64; 3] {
    if !out.is_null() {
        std::ptr::write_unaligned(out, [-1, 0, 0]);
    }
    out
}

pub(super) unsafe extern "win64" fn streambuf_seekpos(
    _this: *mut BasicStreambuf,
    out: *mut [i64; 3],
    _pos: *const [i64; 3],
    _mode: i32,
) -> *mut [i64; 3] {
    if !out.is_null() {
        std::ptr::write_unaligned(out, [-1, 0, 0]);
    }
    out
}

unsafe extern "win64" fn streambuf_copy_ctor(
    this: *mut BasicStreambuf,
    rhs: *const BasicStreambuf,
) -> *mut BasicStreambuf {
    streambuf::copy_constructed(streambuf_ctor(this), rhs)
}

unsafe extern "win64" fn streambuf_copy_assign(
    this: *mut BasicStreambuf,
    rhs: *const BasicStreambuf,
) -> *mut BasicStreambuf {
    streambuf::copy_assign(this, rhs)
}

pub(super) unsafe extern "win64" fn streambuf_init_ptrs(
    this: *mut BasicStreambuf,
    gf: *mut *mut u8,
    gn: *mut *mut u8,
    gc: *mut i32,
    pf: *mut *mut u8,
    pn: *mut *mut u8,
    pc: *mut i32,
) {
    if !this.is_null() {
        write_field(this, std::mem::offset_of!(BasicStreambuf, igfirst), gf);
        write_field(this, std::mem::offset_of!(BasicStreambuf, ignext), gn);
        write_field(this, std::mem::offset_of!(BasicStreambuf, igcount), gc);
        write_field(this, std::mem::offset_of!(BasicStreambuf, ipfirst), pf);
        write_field(this, std::mem::offset_of!(BasicStreambuf, ipnext), pn);
        write_field(this, std::mem::offset_of!(BasicStreambuf, ipcount), pc);
    }
}

pub(super) unsafe extern "win64" fn streambuf_gnavail(this: *const BasicStreambuf) -> i64 {
    if this.is_null() {
        return 0;
    }
    let ignext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ignext));
    let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, igcount));
    if ignext.is_null() || igcount.is_null() || std::ptr::read_unaligned(ignext).is_null() {
        0
    } else {
        std::ptr::read_unaligned(igcount) as i64
    }
}

pub(super) unsafe extern "win64" fn streambuf_pnavail(this: *const BasicStreambuf) -> i64 {
    if this.is_null() {
        return 0;
    }
    let ipnext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipnext));
    let ipcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipcount));
    if ipnext.is_null() || ipcount.is_null() || std::ptr::read_unaligned(ipnext).is_null() {
        0
    } else {
        std::ptr::read_unaligned(ipcount) as i64
    }
}

pub(super) unsafe extern "win64" fn streambuf_gndec(this: *mut BasicStreambuf) -> *mut u8 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ignext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ignext));
    if ignext.is_null() {
        return std::ptr::null_mut();
    }
    let cur = std::ptr::read_unaligned(ignext);
    if cur.is_null() {
        return std::ptr::null_mut();
    }
    let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, igcount));
    if !igcount.is_null() {
        let cnt = std::ptr::read_unaligned(igcount);
        std::ptr::write_unaligned(igcount, cnt.wrapping_add(1));
    }
    let p = cur.wrapping_sub(1);
    std::ptr::write_unaligned(ignext, p);
    p
}

pub(super) unsafe extern "win64" fn streambuf_gninc(this: *mut BasicStreambuf) -> *mut u8 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ignext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ignext));
    if ignext.is_null() {
        return std::ptr::null_mut();
    }
    let p = std::ptr::read_unaligned(ignext);
    if p.is_null() {
        return std::ptr::null_mut();
    }
    let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, igcount));
    if !igcount.is_null() {
        let cnt = std::ptr::read_unaligned(igcount);
        std::ptr::write_unaligned(igcount, cnt.wrapping_sub(1));
    }
    std::ptr::write_unaligned(ignext, p.wrapping_add(1));
    p
}

pub(super) unsafe extern "win64" fn streambuf_gbump(this: *mut BasicStreambuf, off: i32) {
    if this.is_null() {
        return;
    }
    let ignext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ignext));
    let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, igcount));
    if ignext.is_null() || igcount.is_null() {
        return;
    }
    let cur = std::ptr::read_unaligned(igcount);
    std::ptr::write_unaligned(igcount, cur.wrapping_sub(off));
    let p = std::ptr::read_unaligned(ignext);
    if !p.is_null() {
        std::ptr::write_unaligned(ignext, p.wrapping_offset(off as isize));
    }
}

pub(super) unsafe extern "win64" fn streambuf_pbump(this: *mut BasicStreambuf, off: i32) {
    if this.is_null() {
        return;
    }
    let ipnext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipnext));
    let ipcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipcount));
    if ipnext.is_null() || ipcount.is_null() {
        return;
    }
    let cur = std::ptr::read_unaligned(ipcount);
    std::ptr::write_unaligned(ipcount, cur.wrapping_sub(off));
    let p = std::ptr::read_unaligned(ipnext);
    if !p.is_null() {
        std::ptr::write_unaligned(ipnext, p.wrapping_offset(off as isize));
    }
}

pub(super) unsafe extern "win64" fn streambuf_setg(
    this: *mut BasicStreambuf,
    first: *mut u8,
    next: *mut u8,
    last: *mut u8,
) {
    if this.is_null() {
        return;
    }
    let igfirst: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, igfirst));
    let ignext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ignext));
    let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, igcount));
    if !igfirst.is_null() {
        std::ptr::write_unaligned(igfirst, first);
    }
    if !ignext.is_null() {
        std::ptr::write_unaligned(ignext, next);
    }
    if !igcount.is_null() {
        let cnt = if next.is_null() || last.is_null() {
            0
        } else {
            (last as isize).wrapping_sub(next as isize) as i32
        };
        std::ptr::write_unaligned(igcount, cnt);
    }
}

pub(super) unsafe extern "win64" fn streambuf_setp3(
    this: *mut BasicStreambuf,
    first: *mut u8,
    next: *mut u8,
    last: *mut u8,
) {
    if this.is_null() {
        return;
    }
    let ipfirst: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipfirst));
    let ipnext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipnext));
    let ipcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipcount));
    if !ipfirst.is_null() {
        std::ptr::write_unaligned(ipfirst, first);
    }
    if !ipnext.is_null() {
        std::ptr::write_unaligned(ipnext, next);
    }
    if !ipcount.is_null() {
        let cnt = if next.is_null() || last.is_null() {
            0
        } else {
            (last as isize).wrapping_sub(next as isize) as i32
        };
        std::ptr::write_unaligned(ipcount, cnt);
    }
}

pub(super) unsafe extern "win64" fn streambuf_setp2(
    this: *mut BasicStreambuf,
    first: *mut u8,
    last: *mut u8,
) {
    streambuf_setp3(this, first, first, last);
}

pub(super) unsafe extern "win64" fn streambuf_setbuf(
    this: *mut BasicStreambuf,
    _buf: *mut u8,
    _count: i64,
) -> *mut BasicStreambuf {
    this
}

pub(super) unsafe extern "win64" fn streambuf_sync(_this: *mut BasicStreambuf) -> i32 {
    0
}

pub(super) unsafe extern "win64" fn streambuf_imbue(_this: *mut BasicStreambuf, _loc: *const c_void) {}

pub(super) unsafe extern "win64" fn streambuf_sbumpc(this: *mut BasicStreambuf) -> i32 {
    if this.is_null() {
        return -1;
    }
    let ignext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ignext));
    let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, igcount));
    let p = if !ignext.is_null() { std::ptr::read_unaligned(ignext) } else { std::ptr::null_mut() };
    let cur_cnt = if !igcount.is_null() { std::ptr::read_unaligned(igcount) } else { 0 };
    if !p.is_null() && cur_cnt > 0 {
        std::ptr::write_unaligned(igcount, cur_cnt.wrapping_sub(1));
        std::ptr::write_unaligned(ignext, p.add(1));
        std::ptr::read_unaligned(p) as i32
    } else {
        let vtable: *const Ptr = read_field(this, std::mem::offset_of!(BasicStreambuf, vtable));
        if vtable.is_null() {
            return -1;
        }
        let uflow = std::ptr::read_unaligned(vtable.add(7)).0 as usize;
        crate::call_guest8(uflow, this as u64, 0, 0, 0, 0, 0, 0, 0) as i32
    }
}

pub(super) unsafe extern "win64" fn streambuf_sgetc(this: *mut BasicStreambuf) -> i32 {
    if this.is_null() {
        return -1;
    }
    let ignext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ignext));
    let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, igcount));
    let p = if !ignext.is_null() { std::ptr::read_unaligned(ignext) } else { std::ptr::null_mut() };
    let cur_cnt = if !igcount.is_null() { std::ptr::read_unaligned(igcount) } else { 0 };
    if !p.is_null() && cur_cnt > 0 {
        std::ptr::read_unaligned(p) as i32
    } else {
        let vtable: *const Ptr = read_field(this, std::mem::offset_of!(BasicStreambuf, vtable));
        if vtable.is_null() {
            return -1;
        }
        let underflow = std::ptr::read_unaligned(vtable.add(6)).0 as usize;
        crate::call_guest8(underflow, this as u64, 0, 0, 0, 0, 0, 0, 0) as i32
    }
}

pub(super) unsafe extern "win64" fn streambuf_snextc(this: *mut BasicStreambuf) -> i32 {
    if streambuf_sbumpc(this) == -1 {
        -1
    } else {
        streambuf_sgetc(this)
    }
}

pub(super) unsafe extern "win64" fn streambuf_sputc(this: *mut BasicStreambuf, ch: u8) -> i32 {
    if this.is_null() {
        return -1;
    }
    let ipnext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipnext));
    let ipcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipcount));
    let p = if !ipnext.is_null() { std::ptr::read_unaligned(ipnext) } else { std::ptr::null_mut() };
    let cur_cnt = if !ipcount.is_null() { std::ptr::read_unaligned(ipcount) } else { 0 };
    if !p.is_null() && cur_cnt > 0 {
        std::ptr::write_unaligned(ipcount, cur_cnt.wrapping_sub(1));
        std::ptr::write_unaligned(ipnext, p.add(1));
        std::ptr::write_unaligned(p, ch);
        ch as i32
    } else {
        let vtable: *const Ptr = read_field(this, std::mem::offset_of!(BasicStreambuf, vtable));
        if vtable.is_null() {
            return -1;
        }
        let overflow = std::ptr::read_unaligned(vtable.add(3)).0 as usize;
        crate::call_guest8(overflow, this as u64, ch as u64, 0, 0, 0, 0, 0, 0) as i32
    }
}

pub(super) unsafe extern "win64" fn streambuf_sputn(
    this: *mut BasicStreambuf,
    s: *const u8,
    count: i64,
) -> i64 {
    if this.is_null() {
        return 0;
    }
    let vtable: *const Ptr = read_field(this, std::mem::offset_of!(BasicStreambuf, vtable));
    if vtable.is_null() {
        return 0;
    }
    let xsputn = std::ptr::read_unaligned(vtable.add(9)).0 as usize;
    crate::call_guest8(xsputn, this as u64, s as u64, count as u64, 0, 0, 0, 0, 0) as i64
}

/// `std::basic_ios<char>` (`0x60` bytes, `0x180003bb0`).
#[repr(C)]
pub struct BasicIos {
    pub vtable: *const Ptr,
    pub stdstr: usize,
    pub mystate: i32,
    pub except: i32,
    pub fmtfl: i32,
    pub _pad0: i32,
    pub prec: i64,
    pub wide: i64,
    pub arr: *mut c_void,
    pub calls: *mut c_void,
    pub ploc: *mut [usize; 2],
    pub mystrbuf: *mut BasicStreambuf,
    pub tiestr: *mut c_void,
    pub fillch: u8,
    pub _pad1: [u8; 7],
}
const _: () = assert!(std::mem::size_of::<BasicIos>() == 0x60);

static BASIC_IOS_VTABLE: &[Ptr; 1] = &ios::CHAR_TABLE.slots;

static ISTREAM_VBTABLE: [i32; 2] = [0, 0x18];
static IOSTREAM_IN_VBTABLE: [i32; 2] = [0, 0x20];
static IOSTREAM_OUT_VBTABLE: [i32; 2] = [0, 0x10];

pub(super) unsafe extern "win64" fn ios_ctor(this: *mut BasicIos) -> *mut BasicIos {
    ensure_vtables_registered();
    if !this.is_null() {
        std::ptr::write_bytes(this as *mut u8, 0, std::mem::size_of::<BasicIos>());
        write_field(this, std::mem::offset_of!(BasicIos, vtable), BASIC_IOS_VTABLE.as_ptr());
    }
    this
}

pub(super) unsafe extern "win64" fn ios_ctor_sb(
    this: *mut BasicIos,
    sb: *mut BasicStreambuf,
) -> *mut BasicIos {
    ios_ctor(this);
    ios_init(this, sb);
    this
}

pub(super) unsafe extern "win64" fn ios_init_export(
    this: *mut BasicIos,
    sb: *mut BasicStreambuf,
    isstd: u8,
) {
    ios::char_init(this, sb, isstd);
}

pub(super) unsafe extern "win64" fn ios_base_bool(this: *const BasicIos) -> u8 {
    (!this.is_null() && (read_field::<BasicIos, i32>(this, std::mem::offset_of!(BasicIos, mystate)) & 6) == 0) as u8
}

pub(super) unsafe extern "win64" fn ios_base_flags(this: *const BasicIos) -> i32 {
    if this.is_null() { 0 } else { read_field(this, std::mem::offset_of!(BasicIos, fmtfl)) }
}

pub(super) unsafe extern "win64" fn ios_base_setf1(this: *mut BasicIos, newfmt: i32) -> i32 {
    if this.is_null() {
        return 0;
    }
    let old: i32 = read_field(this, std::mem::offset_of!(BasicIos, fmtfl));
    write_field(this, std::mem::offset_of!(BasicIos, fmtfl), (old | newfmt) & 0xFFFF);
    old
}

pub(super) unsafe extern "win64" fn ios_base_setf2(this: *mut BasicIos, newfmt: i32, mask: i32) -> i32 {
    if this.is_null() {
        return 0;
    }
    let old: i32 = read_field(this, std::mem::offset_of!(BasicIos, fmtfl));
    write_field(
        this,
        std::mem::offset_of!(BasicIos, fmtfl),
        ((old & !mask) | (newfmt & mask)) & 0xFFFF,
    );
    old
}

pub(super) unsafe extern "win64" fn ios_base_width_get(this: *const BasicIos) -> i64 {
    if this.is_null() { 0 } else { read_field(this, std::mem::offset_of!(BasicIos, wide)) }
}

pub(super) unsafe extern "win64" fn ios_base_width_set(this: *mut BasicIos, newwidth: i64) -> i64 {
    if this.is_null() {
        return 0;
    }
    let old: i64 = read_field(this, std::mem::offset_of!(BasicIos, wide));
    write_field(this, std::mem::offset_of!(BasicIos, wide), newwidth);
    old
}

pub(super) unsafe extern "win64" fn ios_fill_get(this: *const BasicIos) -> u8 {
    if this.is_null() { b' ' } else { read_field(this, std::mem::offset_of!(BasicIos, fillch)) }
}

pub(super) unsafe extern "win64" fn ios_fill_set(this: *mut BasicIos, ch: u8) -> u8 {
    if this.is_null() {
        return b' ';
    }
    let old: u8 = read_field(this, std::mem::offset_of!(BasicIos, fillch));
    write_field(this, std::mem::offset_of!(BasicIos, fillch), ch);
    old
}

pub(super) unsafe extern "win64" fn ios_rdbuf_get(this: *const BasicIos) -> *mut BasicStreambuf {
    if this.is_null() {
        std::ptr::null_mut()
    } else {
        read_field(this, std::mem::offset_of!(BasicIos, mystrbuf))
    }
}

pub(super) unsafe extern "win64" fn ios_rdbuf_set(
    this: *mut BasicIos,
    sb: *mut BasicStreambuf,
) -> *mut BasicStreambuf {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let old: *mut BasicStreambuf = read_field(this, std::mem::offset_of!(BasicIos, mystrbuf));
    write_field(this, std::mem::offset_of!(BasicIos, mystrbuf), sb);
    ios::basic_clear(this, 0);
    old
}

pub(super) unsafe extern "win64" fn ios_tie_get(this: *const BasicIos) -> *mut c_void {
    if this.is_null() {
        std::ptr::null_mut()
    } else {
        read_field(this, std::mem::offset_of!(BasicIos, tiestr))
    }
}

pub(super) unsafe extern "win64" fn ios_copyfmt(
    this: *mut BasicIos,
    rhs: *const BasicIos,
) -> *mut BasicIos {
    ios::char_copyfmt(this, rhs)
}

pub(super) unsafe extern "win64" fn ios_dtor(this: *mut BasicIos) {
    ios::base_dtor(this.cast());
}

unsafe extern "win64" fn ios_deleting_dtor(this: *mut BasicIos, flags: u32) -> *mut BasicIos {
    rtti::deleting_dtor(this, flags, |obj| ios_dtor(obj))
}

unsafe fn ios_init(ios: *mut BasicIos, sb: *mut BasicStreambuf) {
    if !ios.is_null() {
        write_field(ios, std::mem::offset_of!(BasicIos, vtable), BASIC_IOS_VTABLE.as_ptr());
        ios::char_init(ios, sb, 0);
    }
}

pub(super) unsafe extern "win64" fn ios_good(this: *const BasicIos) -> u8 {
    (!this.is_null() && read_field::<BasicIos, i32>(this, std::mem::offset_of!(BasicIos, mystate)) == 0) as u8
}

pub(super) unsafe extern "win64" fn ios_setstate(this: *mut BasicIos, state: i32, reraise: u8) {
    ios::basic_setstate_reraise(this.cast(), state, reraise);
}

pub(super) unsafe extern "win64" fn ios_widen(this: *const BasicIos, ch: u8) -> u8 {
    ios::char_widen(this, ch)
}

#[inline]
unsafe fn stream_ios(stream: *mut u8) -> *mut BasicIos {
    let vbtable = std::ptr::read_unaligned(stream as *const *const i32);
    if vbtable.is_null() {
        return std::ptr::null_mut();
    }
    let off = std::ptr::read_unaligned(vbtable.add(1)) as isize;
    stream.wrapping_offset(off) as *mut BasicIos
}

pub(super) unsafe extern "win64" fn istream_ctor(
    this: *mut u8,
    sb: *mut BasicStreambuf,
    isstd: u8,
    most_derived: i32,
) -> *mut u8 {
    istream::char_ctor_init(this, sb, isstd, 0, most_derived)
}

pub(super) unsafe extern "win64" fn istream_dtor(_this_ios: *mut u8) {}

pub(super) unsafe extern "win64" fn istream_ipfx(this: *mut u8, noskip: u8) -> u8 {
    istream::char_ipfx(this, noskip)
}

pub(super) unsafe extern "win64" fn iostream_ctor(
    this: *mut u8,
    sb: *mut BasicStreambuf,
    most_derived: i32,
) -> *mut u8 {
    istream::io_char_ctor(this, sb, most_derived)
}

pub(super) unsafe extern "win64" fn iostream_dtor(_this_ios: *mut u8) {}

pub(super) unsafe extern "win64" fn ostream_osfx(this: *mut u8) {
    ostream::osfx(this)
}

pub(super) unsafe extern "win64" fn ostream_flush(this: *mut u8) -> *mut u8 {
    ostream::flush(this)
}

pub(super) unsafe extern "win64" fn ostream_put(this: *mut u8, ch: u8) -> *mut u8 {
    ostream::char_put(this, ch)
}

pub(super) unsafe extern "win64" fn ostream_write(this: *mut u8, s: *const u8, count: i64) -> *mut u8 {
    ostream::char_write(this, s, count)
}

pub(super) unsafe extern "win64" fn ostream_shl_manip(
    this: *mut u8,
    manip: usize,
) -> *mut u8 {
    ostream::stream_manip(this, manip)
}

pub(super) unsafe extern "win64" fn ostream_shl_ios_base_manip(
    this: *mut u8,
    manip: usize,
) -> *mut u8 {
    if this.is_null() || manip == 0 {
        return this;
    }
    let ios = stream_ios(this);
    if !ios.is_null() {
        let _ = crate::call_guest8(manip, ios as u64, 0, 0, 0, 0, 0, 0, 0);
    }
    this
}

pub(super) unsafe extern "win64" fn ostream_shl_i16(this: *mut u8, v: i16) -> *mut u8 {
    ostream::signed_short(this, locale::Kind::Char, v)
}

pub(super) unsafe extern "win64" fn ostream_shl_u16(this: *mut u8, v: u16) -> *mut u8 {
    ostream::number(this, locale::Kind::Char, num_put::Number::Ulong(u32::from(v)))
}

pub(super) unsafe extern "win64" fn ostream_shl_i32(this: *mut u8, v: i32) -> *mut u8 {
    ostream::number(this, locale::Kind::Char, num_put::Number::Long(v))
}

pub(super) unsafe extern "win64" fn ostream_shl_ptr(this: *mut u8, p: *const c_void) -> *mut u8 {
    ostream::number(this, locale::Kind::Char, num_put::Number::Pointer(p))
}

pub(super) unsafe extern "win64" fn ostream_tellp(
    this: *mut u8,
    out: *mut [i64; 3],
) -> *mut [i64; 3] {
    ostream::tellp(this, out)
}

pub(super) unsafe extern "win64" fn ostream_shl_f64(this: *mut u8, v: f64) -> *mut u8 {
    ostream::number(this, locale::Kind::Char, num_put::Number::Double(v))
}
crate::win64_bridge!(fn ostream_shl_f64(*mut u8, f64) -> *mut u8);

pub(super) unsafe extern "win64" fn ostream_shl_i64(this: *mut u8, v: i64) -> *mut u8 {
    ostream::number(this, locale::Kind::Char, num_put::Number::I64(v))
}

pub(super) unsafe extern "win64" fn ostream_shl_u64(this: *mut u8, v: u64) -> *mut u8 {
    ostream::number(this, locale::Kind::Char, num_put::Number::U64(v))
}

#[repr(C, align(16))]
pub struct StaticOstream {
    pub vbtable: *const i32,
    pub vtordisp: u64,
    pub ios: BasicIos,
}
unsafe impl Sync for BasicStreambuf {}

// MSVC inlines writes to basic_ios (including width(0) after insertion).
// Keep the exported object in writable storage and expose only a raw pointer.
// As for the stream buffer, the guest owns synchronization of stream mutations.
pub struct SharedStream<T>(UnsafeCell<T>);
unsafe impl<T> Sync for SharedStream<T> {}

impl<T> SharedStream<T> {
    pub(super) const fn new(stream: T) -> Self {
        Self(UnsafeCell::new(stream))
    }

    pub const fn get(&self) -> *mut T {
        self.0.get()
    }
}

pub use standard::{COUT, CERR};

// ---------------------------------------------------------------------------
// 7b. Wide Streams (`basic_streambuf<wchar_t>`, `basic_ios<wchar_t>`,
//     `basic_ostream<wchar_t>`, `basic_iostream<wchar_t>`)
// ---------------------------------------------------------------------------

const WEOF_U16: u16 = 0xFFFF;

/// `std::basic_streambuf<wchar_t>` (`0x68` bytes on MSVC x64; `gcount`/`pcount` count `wchar_t`s).
#[repr(C)]
pub struct BasicStreambufW {
    pub vtable: *const Ptr,
    pub gfirst: *mut u16,
    pub pfirst: *mut u16,
    pub igfirst: *mut *mut u16,
    pub ipfirst: *mut *mut u16,
    pub gnext: *mut u16,
    pub pnext: *mut u16,
    pub ignext: *mut *mut u16,
    pub ipnext: *mut *mut u16,
    pub gcount: i32,
    pub pcount: i32,
    pub igcount: *mut i32,
    pub ipcount: *mut i32,
    pub plocale: *mut [usize; 2],
}
const _: () = assert!(std::mem::size_of::<BasicStreambufW>() == 0x68);

const BASIC_STREAMBUF_W_VTABLE: [Ptr; 15] = [
    Ptr(streambuf_w_deleting_dtor as *const ()),
    Ptr(streambuf_w_lock as *const ()),
    Ptr(streambuf_w_unlock as *const ()),
    Ptr(streambuf_w_overflow as *const ()),
    Ptr(streambuf_w_pbackfail as *const ()),
    Ptr(streambuf_w_showmanyc as *const ()),
    Ptr(streambuf_w_underflow as *const ()),
    Ptr(streambuf_w_uflow as *const ()),
    Ptr(streambuf_w_xsgetn as *const ()),
    Ptr(streambuf_w_xsputn as *const ()),
    Ptr(streambuf_w_seekoff as *const ()),
    Ptr(streambuf_w_seekpos as *const ()),
    Ptr(streambuf_w_setbuf as *const ()),
    Ptr(streambuf_w_sync as *const ()),
    Ptr(streambuf_w_imbue as *const ()),
];

pub(super) unsafe extern "win64" fn streambuf_w_ctor(this: *mut BasicStreambufW) -> *mut BasicStreambufW {
    ensure_vtables_registered();
    if !this.is_null() {
        write_field(this, std::mem::offset_of!(BasicStreambufW, vtable), streambuf::WCHAR_VTABLE);
        write_field(this, std::mem::offset_of!(BasicStreambufW, gfirst), std::ptr::null_mut::<u16>());
        write_field(this, std::mem::offset_of!(BasicStreambufW, pfirst), std::ptr::null_mut::<u16>());
        write_field(
            this,
            std::mem::offset_of!(BasicStreambufW, igfirst),
            field_ptr::<_, *mut u16>(this, std::mem::offset_of!(BasicStreambufW, gfirst)),
        );
        write_field(
            this,
            std::mem::offset_of!(BasicStreambufW, ipfirst),
            field_ptr::<_, *mut u16>(this, std::mem::offset_of!(BasicStreambufW, pfirst)),
        );
        write_field(this, std::mem::offset_of!(BasicStreambufW, gnext), std::ptr::null_mut::<u16>());
        write_field(this, std::mem::offset_of!(BasicStreambufW, pnext), std::ptr::null_mut::<u16>());
        write_field(
            this,
            std::mem::offset_of!(BasicStreambufW, ignext),
            field_ptr::<_, *mut u16>(this, std::mem::offset_of!(BasicStreambufW, gnext)),
        );
        write_field(
            this,
            std::mem::offset_of!(BasicStreambufW, ipnext),
            field_ptr::<_, *mut u16>(this, std::mem::offset_of!(BasicStreambufW, pnext)),
        );
        write_field(this, std::mem::offset_of!(BasicStreambufW, gcount), 0i32);
        write_field(this, std::mem::offset_of!(BasicStreambufW, pcount), 0i32);
        write_field(
            this,
            std::mem::offset_of!(BasicStreambufW, igcount),
            field_ptr::<_, i32>(this, std::mem::offset_of!(BasicStreambufW, gcount)),
        );
        write_field(
            this,
            std::mem::offset_of!(BasicStreambufW, ipcount),
            field_ptr::<_, i32>(this, std::mem::offset_of!(BasicStreambufW, pcount)),
        );
        let slot = std::mem::offset_of!(BasicStreambufW, plocale);
        write_field(this, slot, std::ptr::null_mut::<[usize; 2]>());
        write_field(this, slot, streambuf_locale());
    }
    this
}

pub(super) unsafe extern "win64" fn streambuf_w_dtor(this: *mut BasicStreambufW) {
    if !this.is_null() {
        write_field(this, std::mem::offset_of!(BasicStreambufW, vtable), streambuf::WCHAR_VTABLE);
        let plocale: *mut [usize; 2] = read_field(this, std::mem::offset_of!(BasicStreambufW, plocale));
        if !plocale.is_null() {
            locale::locale_dtor(plocale);
            crate::ucrt::heap::free(plocale.cast());
            write_field(this, std::mem::offset_of!(BasicStreambufW, plocale), std::ptr::null_mut::<[usize; 2]>());
        }
    }
}

unsafe extern "win64" fn streambuf_w_deleting_dtor(
    this: *mut BasicStreambufW,
    flags: u32,
) -> *mut BasicStreambufW {
    rtti::deleting_dtor(this, flags, |p| streambuf_w_dtor(p))
}

pub(super) unsafe extern "win64" fn streambuf_w_lock(_this: *mut BasicStreambufW) {}
pub(super) unsafe extern "win64" fn streambuf_w_unlock(_this: *mut BasicStreambufW) {}
unsafe extern "win64" fn streambuf_w_overflow(_this: *mut BasicStreambufW, _ch: u16) -> u16 {
    WEOF_U16
}
unsafe extern "win64" fn streambuf_w_pbackfail(_this: *mut BasicStreambufW, _ch: u16) -> u16 {
    WEOF_U16
}
pub(super) unsafe extern "win64" fn streambuf_w_showmanyc(_this: *mut BasicStreambufW) -> i64 {
    0
}
unsafe extern "win64" fn streambuf_w_underflow(_this: *mut BasicStreambufW) -> u16 {
    WEOF_U16
}

pub(super) unsafe extern "win64" fn streambuf_w_uflow(this: *mut BasicStreambufW) -> u16 {
    if this.is_null() {
        return WEOF_U16;
    }
    let vtable: *const Ptr = read_field(this, std::mem::offset_of!(BasicStreambufW, vtable));
    if vtable.is_null() {
        return WEOF_U16;
    }
    let underflow = std::ptr::read_unaligned(vtable.add(6)).0 as usize;
    if crate::call_guest8(underflow, this as u64, 0, 0, 0, 0, 0, 0, 0) as u16 == WEOF_U16 {
        return WEOF_U16;
    }
    let cnt: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambufW, igcount));
    let nxt: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ignext));
    if cnt.is_null() || nxt.is_null() {
        return WEOF_U16;
    }
    let p = std::ptr::read_unaligned(nxt);
    if p.is_null() {
        return WEOF_U16;
    }
    let cur_cnt = std::ptr::read_unaligned(cnt);
    std::ptr::write_unaligned(cnt, cur_cnt.wrapping_sub(1));
    std::ptr::write_unaligned(nxt, p.add(1));
    std::ptr::read_unaligned(p)
}

pub(super) unsafe extern "win64" fn streambuf_w_xsgetn(
    this: *mut BasicStreambufW,
    mut dst: *mut u16,
    count: i64,
) -> i64 {
    if this.is_null() || dst.is_null() || count <= 0 {
        return 0;
    }
    let mut rem = count;
    while rem > 0 {
        let ignext: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ignext));
        let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambufW, igcount));
        let src = if !ignext.is_null() { std::ptr::read_unaligned(ignext) } else { std::ptr::null_mut() };
        let cur_cnt = if !igcount.is_null() { std::ptr::read_unaligned(igcount) } else { 0 };
        let avail = if !src.is_null() { cur_cnt.max(0) as i64 } else { 0 };
        if avail > 0 {
            let n = rem.min(avail) as usize;
            std::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, n * 2);
            std::ptr::write_unaligned(ignext, src.add(n));
            std::ptr::write_unaligned(igcount, cur_cnt.wrapping_sub(n as i32));
            dst = dst.add(n);
            rem -= n as i64;
        } else {
            let vtable: *const Ptr = read_field(this, std::mem::offset_of!(BasicStreambufW, vtable));
            if vtable.is_null() {
                break;
            }
            let uflow = std::ptr::read_unaligned(vtable.add(7)).0 as usize;
            let c = crate::call_guest8(uflow, this as u64, 0, 0, 0, 0, 0, 0, 0) as u16;
            if c == WEOF_U16 {
                break;
            }
            std::ptr::write_unaligned(dst, c);
            dst = dst.add(1);
            rem -= 1;
        }
    }
    count - rem
}

pub(super) unsafe extern "win64" fn streambuf_w_xsputn(
    this: *mut BasicStreambufW,
    mut src: *const u16,
    count: i64,
) -> i64 {
    if this.is_null() || src.is_null() || count <= 0 {
        return 0;
    }
    let mut rem = count;
    while rem > 0 {
        let ipnext: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipnext));
        let ipcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipcount));
        let dst = if !ipnext.is_null() { std::ptr::read_unaligned(ipnext) } else { std::ptr::null_mut() };
        let cur_cnt = if !ipcount.is_null() { std::ptr::read_unaligned(ipcount) } else { 0 };
        let avail = if !dst.is_null() { cur_cnt.max(0) as i64 } else { 0 };
        if avail > 0 {
            let n = rem.min(avail) as usize;
            std::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, n * 2);
            std::ptr::write_unaligned(ipnext, dst.add(n));
            std::ptr::write_unaligned(ipcount, cur_cnt.wrapping_sub(n as i32));
            src = src.add(n);
            rem -= n as i64;
        } else {
            let vtable: *const Ptr = read_field(this, std::mem::offset_of!(BasicStreambufW, vtable));
            if vtable.is_null() {
                break;
            }
            let overflow = std::ptr::read_unaligned(vtable.add(3)).0 as usize;
            let ch = std::ptr::read_unaligned(src);
            if crate::call_guest8(overflow, this as u64, ch as u64, 0, 0, 0, 0, 0, 0) as u16
                == WEOF_U16
            {
                break;
            }
            src = src.add(1);
            rem -= 1;
        }
    }
    count - rem
}

unsafe extern "win64" fn streambuf_w_seekoff(
    _this: *mut BasicStreambufW,
    out: *mut [i64; 3],
    _off: i64,
    _way: i32,
    _mode: i32,
) -> *mut [i64; 3] {
    if !out.is_null() {
        std::ptr::write_unaligned(out, [-1, 0, 0]);
    }
    out
}

unsafe extern "win64" fn streambuf_w_seekpos(
    _this: *mut BasicStreambufW,
    out: *mut [i64; 3],
    _pos: *const [i64; 3],
    _mode: i32,
) -> *mut [i64; 3] {
    if !out.is_null() {
        std::ptr::write_unaligned(out, [-1, 0, 0]);
    }
    out
}

pub(super) unsafe extern "win64" fn streambuf_w_setbuf(
    this: *mut BasicStreambufW,
    _buf: *mut u16,
    _count: i64,
) -> *mut BasicStreambufW {
    this
}

pub(super) unsafe extern "win64" fn streambuf_w_sync(_this: *mut BasicStreambufW) -> i32 {
    0
}

pub(super) unsafe extern "win64" fn streambuf_w_imbue(_this: *mut BasicStreambufW, _loc: *const c_void) {}

pub(super) unsafe extern "win64" fn streambuf_w_sputc(this: *mut BasicStreambufW, ch: u16) -> u16 {
    if this.is_null() {
        return WEOF_U16;
    }
    let ipnext: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipnext));
    let ipcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipcount));
    let p = if !ipnext.is_null() { std::ptr::read_unaligned(ipnext) } else { std::ptr::null_mut() };
    let cur_cnt = if !ipcount.is_null() { std::ptr::read_unaligned(ipcount) } else { 0 };
    if !p.is_null() && cur_cnt > 0 {
        std::ptr::write_unaligned(ipcount, cur_cnt.wrapping_sub(1));
        std::ptr::write_unaligned(ipnext, p.add(1));
        std::ptr::write_unaligned(p, ch);
        ch
    } else {
        let vtable: *const Ptr = read_field(this, std::mem::offset_of!(BasicStreambufW, vtable));
        if vtable.is_null() {
            return WEOF_U16;
        }
        let overflow = std::ptr::read_unaligned(vtable.add(3)).0 as usize;
        crate::call_guest8(overflow, this as u64, ch as u64, 0, 0, 0, 0, 0, 0) as u16
    }
}

pub(super) unsafe extern "win64" fn streambuf_w_sputn(
    this: *mut BasicStreambufW,
    s: *const u16,
    count: i64,
) -> i64 {
    if this.is_null() {
        return 0;
    }
    let vtable: *const Ptr = read_field(this, std::mem::offset_of!(BasicStreambufW, vtable));
    if vtable.is_null() {
        return 0;
    }
    let xsputn = std::ptr::read_unaligned(vtable.add(9)).0 as usize;
    crate::call_guest8(xsputn, this as u64, s as u64, count as u64, 0, 0, 0, 0, 0) as i64
}

pub(super) unsafe extern "win64" fn streambuf_w_pninc(this: *mut BasicStreambufW) -> *mut u16 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ipnext: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipnext));
    if ipnext.is_null() {
        return std::ptr::null_mut();
    }
    let p = std::ptr::read_unaligned(ipnext);
    if p.is_null() {
        return std::ptr::null_mut();
    }
    let ipcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipcount));
    if !ipcount.is_null() {
        let cur = std::ptr::read_unaligned(ipcount);
        std::ptr::write_unaligned(ipcount, cur.wrapping_sub(1));
    }
    std::ptr::write_unaligned(ipnext, p.add(1));
    p
}

pub(super) unsafe extern "win64" fn streambuf_w_eback(this: *const BasicStreambufW) -> *mut u16 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let igfirst: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, igfirst));
    if igfirst.is_null() { std::ptr::null_mut() } else { std::ptr::read_unaligned(igfirst) }
}

pub(super) unsafe extern "win64" fn streambuf_w_gptr(this: *const BasicStreambufW) -> *mut u16 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ignext: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ignext));
    if ignext.is_null() { std::ptr::null_mut() } else { std::ptr::read_unaligned(ignext) }
}

pub(super) unsafe extern "win64" fn streambuf_w_egptr(this: *const BasicStreambufW) -> *mut u16 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ignext: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ignext));
    let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambufW, igcount));
    if ignext.is_null() || igcount.is_null() {
        return std::ptr::null_mut();
    }
    let p = std::ptr::read_unaligned(ignext);
    if p.is_null() {
        std::ptr::null_mut()
    } else {
        p.wrapping_offset(std::ptr::read_unaligned(igcount) as isize)
    }
}

pub(super) unsafe extern "win64" fn streambuf_w_pbase(this: *const BasicStreambufW) -> *mut u16 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ipfirst: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipfirst));
    if ipfirst.is_null() { std::ptr::null_mut() } else { std::ptr::read_unaligned(ipfirst) }
}

pub(super) unsafe extern "win64" fn streambuf_w_pptr(this: *const BasicStreambufW) -> *mut u16 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ipnext: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipnext));
    if ipnext.is_null() { std::ptr::null_mut() } else { std::ptr::read_unaligned(ipnext) }
}

pub(super) unsafe extern "win64" fn streambuf_w_epptr(this: *const BasicStreambufW) -> *mut u16 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ipnext: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipnext));
    let ipcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipcount));
    if ipnext.is_null() || ipcount.is_null() {
        return std::ptr::null_mut();
    }
    let p = std::ptr::read_unaligned(ipnext);
    if p.is_null() {
        std::ptr::null_mut()
    } else {
        p.wrapping_offset(std::ptr::read_unaligned(ipcount) as isize)
    }
}

pub(super) unsafe extern "win64" fn streambuf_w_gbump(this: *mut BasicStreambufW, off: i32) {
    if this.is_null() {
        return;
    }
    let ignext: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ignext));
    let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambufW, igcount));
    if ignext.is_null() || igcount.is_null() {
        return;
    }
    let cur = std::ptr::read_unaligned(igcount);
    std::ptr::write_unaligned(igcount, cur.wrapping_sub(off));
    let p = std::ptr::read_unaligned(ignext);
    if !p.is_null() {
        std::ptr::write_unaligned(ignext, p.wrapping_offset(off as isize));
    }
}

pub(super) unsafe extern "win64" fn streambuf_w_setg(
    this: *mut BasicStreambufW,
    first: *mut u16,
    next: *mut u16,
    last: *mut u16,
) {
    if this.is_null() {
        return;
    }
    let igfirst: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, igfirst));
    let ignext: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ignext));
    let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambufW, igcount));
    if !igfirst.is_null() {
        std::ptr::write_unaligned(igfirst, first);
    }
    if !ignext.is_null() {
        std::ptr::write_unaligned(ignext, next);
    }
    if !igcount.is_null() {
        let cnt = if next.is_null() || last.is_null() {
            0
        } else {
            ((last as isize).wrapping_sub(next as isize) / 2) as i32
        };
        std::ptr::write_unaligned(igcount, cnt);
    }
}

pub(super) unsafe extern "win64" fn streambuf_w_setp3(
    this: *mut BasicStreambufW,
    first: *mut u16,
    next: *mut u16,
    last: *mut u16,
) {
    if this.is_null() {
        return;
    }
    let ipfirst: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipfirst));
    let ipnext: *mut *mut u16 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipnext));
    let ipcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambufW, ipcount));
    if !ipfirst.is_null() {
        std::ptr::write_unaligned(ipfirst, first);
    }
    if !ipnext.is_null() {
        std::ptr::write_unaligned(ipnext, next);
    }
    if !ipcount.is_null() {
        let cnt = if next.is_null() || last.is_null() {
            0
        } else {
            ((last as isize).wrapping_sub(next as isize) / 2) as i32
        };
        std::ptr::write_unaligned(ipcount, cnt);
    }
}

pub(super) unsafe extern "win64" fn streambuf_w_setp2(
    this: *mut BasicStreambufW,
    first: *mut u16,
    last: *mut u16,
) {
    streambuf_w_setp3(this, first, first, last);
}

/// `std::basic_ios<wchar_t>` (`0x60` bytes on MSVC x64).
#[repr(C)]
pub struct BasicIosW {
    pub vtable: *const Ptr,
    pub stdstr: usize,
    pub mystate: i32,
    pub except: i32,
    pub fmtfl: i32,
    pub _pad0: i32,
    pub prec: i64,
    pub wide: i64,
    pub arr: *mut c_void,
    pub calls: *mut c_void,
    pub ploc: *mut [usize; 2],
    pub mystrbuf: *mut BasicStreambufW,
    pub tiestr: *mut c_void,
    pub fillch: u16,
    pub _pad1: [u8; 6],
}
const _: () = assert!(std::mem::size_of::<BasicIosW>() == 0x60);
const _: () = assert!(std::mem::offset_of!(BasicIos, prec) == std::mem::offset_of!(BasicIosW, prec));
const _: () = assert!(std::mem::offset_of!(BasicIos, wide) == std::mem::offset_of!(BasicIosW, wide));

static BASIC_IOS_W_VTABLE: &[Ptr; 1] = &ios::WIDE_TABLE.slots;

pub(super) unsafe extern "win64" fn ios_w_ctor(this: *mut BasicIosW) -> *mut BasicIosW {
    ensure_vtables_registered();
    if !this.is_null() {
        std::ptr::write_bytes(this as *mut u8, 0, std::mem::size_of::<BasicIosW>());
        write_field(this, std::mem::offset_of!(BasicIosW, vtable), BASIC_IOS_W_VTABLE.as_ptr());
    }
    this
}

pub(super) unsafe extern "win64" fn ios_w_dtor(this: *mut BasicIosW) {
    ios::base_dtor(this.cast());
}

unsafe extern "win64" fn ios_w_deleting_dtor(this: *mut BasicIosW, flags: u32) -> *mut BasicIosW {
    rtti::deleting_dtor(this, flags, |obj| ios_w_dtor(obj))
}

pub(super) unsafe extern "win64" fn ios_w_setstate(this: *mut BasicIosW, state: i32, reraise: u8) {
    ios::basic_setstate_reraise(this.cast(), state, reraise);
}

pub(super) unsafe extern "win64" fn ios_w_fill_get(this: *const BasicIosW) -> u16 {
    if this.is_null() { b' ' as u16 } else { read_field(this, std::mem::offset_of!(BasicIosW, fillch)) }
}

pub(super) unsafe extern "win64" fn ios_w_fill_set(this: *mut BasicIosW, ch: u16) -> u16 {
    if this.is_null() {
        return b' ' as u16;
    }
    let old: u16 = read_field(this, std::mem::offset_of!(BasicIosW, fillch));
    write_field(this, std::mem::offset_of!(BasicIosW, fillch), ch);
    old
}

pub(super) unsafe extern "win64" fn ios_w_rdbuf_get(this: *const BasicIosW) -> *mut BasicStreambufW {
    if this.is_null() {
        std::ptr::null_mut()
    } else {
        read_field(this, std::mem::offset_of!(BasicIosW, mystrbuf))
    }
}

pub(super) unsafe extern "win64" fn ios_w_tie_get(this: *const BasicIosW) -> *mut c_void {
    if this.is_null() {
        std::ptr::null_mut()
    } else {
        read_field(this, std::mem::offset_of!(BasicIosW, tiestr))
    }
}

pub(super) unsafe extern "win64" fn iostream_w_ctor(
    this: *mut u8,
    sb: *mut BasicStreambufW,
    most_derived: i32,
) -> *mut u8 {
    istream::io_wide_ctor(this, sb, most_derived)
}

pub(super) unsafe extern "win64" fn ostream_w_osfx(this: *mut u8) {
    ostream::osfx(this)
}

pub(super) unsafe extern "win64" fn ostream_w_flush(this: *mut u8) -> *mut u8 {
    ostream::flush(this)
}

pub(super) unsafe extern "win64" fn ostream_w_shl_u32(this: *mut u8, v: u32) -> *mut u8 {
    ostream::wide_u32(this, v)
}

pub(crate) fn register_static_vtables() {
    codecvt::register_static_vtables();
    filebuf::register_static_vtables();
    ctype::legacy::register_static_vtables();
    rtti::register_static_vtables();
    locale::register_vtables();
    ios::register_static_vtables();
    legacy::exceptions::register_static_vtables();
    ostream::register_static_vtables();
    streambuf::register_static_vtables();
    stringbuf::register_static_vtables();
    stringstream::register_static_vtables();
    strstream::register_static_vtables();
    istream::register_static_vtables();
    messages::register_static_vtables();
    money::register_static_vtables();
    num_get::register_static_vtables();
    num_put::register_static_vtables();
    time_get::register_static_vtables();
    crate::register_native_va(
        smanip_setw_fn as *const () as usize as u64,
        smanip_setw_fn as *const () as usize,
    );
    crate::register_native_va(
        smanip_setprecision_fn as *const () as usize as u64,
        smanip_setprecision_fn as *const () as usize,
    );
    for fn_addr in [
        system_error_unwind_dtor as *const () as usize,
        system_error_copy_ctor as *const () as usize,
        runtime_error_copy_ctor as *const () as usize,
        exception_copy_ctor as *const () as usize,
    ] {
        crate::register_native_va(fn_addr as u64, fn_addr);
    }
    for slots in [
        &ctype::BASE_VTABLE.slots[..],
        &ctype::CHAR_VTABLE.slots,
        &ctype::WIDE_VTABLE.slots,
        &ctype::SHORT_VTABLE.slots,
    ] {
        rtti::register_slots(slots);
    }
    for slots in [
        &FACET_VTABLE[..],
        EXCEPTION_VTABLE,
        RUNTIME_ERROR_VTABLE,
        SYSTEM_ERROR_VTABLE,
        &SYSTEM_CATEGORY_VTABLE,
        &GENERIC_CATEGORY_VTABLE,
        BASIC_IOS_VTABLE,
        BASIC_IOS_W_VTABLE,
    ] {
        rtti::register_slots(slots);
    }
    // The stream constructors also request registration. Publish the
    // populated vtables first so constructing the statics cannot recurse.
    if crate::has_native_va_registrar() {
        VTABLES_REGISTERED.store(true, std::sync::atomic::Ordering::Release);
    }
    standard::initialize();
}

static VTABLES_REGISTERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(super) fn ensure_vtables_registered() {
    if !VTABLES_REGISTERED.load(std::sync::atomic::Ordering::Acquire)
        && crate::has_native_va_registrar()
    {
        register_static_vtables();
    }
}

pub static ID_CODECVT_D: LocaleId = LocaleId(UnsafeCell::new([5, 0]));
pub static ID_NUMPUNCT_W: LocaleId = LocaleId(UnsafeCell::new([6, 0]));
pub static ID_TIME_PUT_D: LocaleId = LocaleId(UnsafeCell::new([7, 0]));
// Keys 1..=8 above are already allocated. The first lazy ID is 9.
pub static LOCALE_ID_CNT: AtomicU32 = AtomicU32::new(8);

pub(super) unsafe extern "win64" fn locinfo_w_getdays(_this: *const u8) -> *const u16 {
    locale::locinfo_wdays(_this)
}
pub(super) unsafe extern "win64" fn locinfo_w_getmonths(_this: *const u8) -> *const u16 {
    locale::locinfo_wmonths(_this)
}
pub(super) unsafe extern "win64" fn yarn_c_str(this: *const *const c_char) -> *const c_char {
    locale::yarn_char_str(this.cast()).cast()
}

pub(super) unsafe extern "win64" fn ostream_ctor(
    this: *mut u8,
    sb: *mut BasicStreambuf,
    isstd: u8,
    most_derived: i32,
) -> *mut u8 {
    ostream::char_ctor(this, sb, isstd, most_derived)
}
pub(super) unsafe extern "win64" fn ostream_dtor(_this_ios: *mut u8) {}

pub(super) unsafe extern "win64" fn ostream_shl_u32(this: *mut u8, v: u32) -> *mut u8 {
    ostream::number(this, locale::Kind::Char, num_put::Number::Ulong(v))
}
pub(super) unsafe extern "win64" fn ostream_shl_bool(this: *mut u8, v: u8) -> *mut u8 {
    ostream::number(this, locale::Kind::Char, num_put::Number::Bool(v != 0))
}
pub(super) unsafe extern "win64" fn ostream_shl_f32(this: *mut u8, v: f32) -> *mut u8 {
    ostream::number(this, locale::Kind::Char, num_put::Number::Double(f64::from(v)))
}
crate::win64_bridge!(fn ostream_shl_f32(*mut u8, f32) -> *mut u8);

pub(super) unsafe extern "win64" fn streambuf_init_empty(this: *mut BasicStreambuf) {
    if !this.is_null() {
        write_field(this, std::mem::offset_of!(BasicStreambuf, gfirst), std::ptr::null_mut::<u8>());
        write_field(this, std::mem::offset_of!(BasicStreambuf, pfirst), std::ptr::null_mut::<u8>());
        write_field(
            this,
            std::mem::offset_of!(BasicStreambuf, igfirst),
            field_ptr::<_, *mut u8>(this, std::mem::offset_of!(BasicStreambuf, gfirst)),
        );
        write_field(
            this,
            std::mem::offset_of!(BasicStreambuf, ipfirst),
            field_ptr::<_, *mut u8>(this, std::mem::offset_of!(BasicStreambuf, pfirst)),
        );
        write_field(this, std::mem::offset_of!(BasicStreambuf, gnext), std::ptr::null_mut::<u8>());
        write_field(this, std::mem::offset_of!(BasicStreambuf, pnext), std::ptr::null_mut::<u8>());
        write_field(
            this,
            std::mem::offset_of!(BasicStreambuf, ignext),
            field_ptr::<_, *mut u8>(this, std::mem::offset_of!(BasicStreambuf, gnext)),
        );
        write_field(
            this,
            std::mem::offset_of!(BasicStreambuf, ipnext),
            field_ptr::<_, *mut u8>(this, std::mem::offset_of!(BasicStreambuf, pnext)),
        );
        write_field(this, std::mem::offset_of!(BasicStreambuf, gcount), 0i32);
        write_field(this, std::mem::offset_of!(BasicStreambuf, pcount), 0i32);
        write_field(
            this,
            std::mem::offset_of!(BasicStreambuf, igcount),
            field_ptr::<_, i32>(this, std::mem::offset_of!(BasicStreambuf, gcount)),
        );
        write_field(
            this,
            std::mem::offset_of!(BasicStreambuf, ipcount),
            field_ptr::<_, i32>(this, std::mem::offset_of!(BasicStreambuf, pcount)),
        );
    }
}
pub(super) unsafe extern "win64" fn streambuf_pninc(this: *mut BasicStreambuf) -> *mut u8 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ipnext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipnext));
    if ipnext.is_null() {
        return std::ptr::null_mut();
    }
    let p = std::ptr::read_unaligned(ipnext);
    if p.is_null() {
        return std::ptr::null_mut();
    }
    let ipcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipcount));
    if !ipcount.is_null() {
        let cur = std::ptr::read_unaligned(ipcount);
        std::ptr::write_unaligned(ipcount, cur.wrapping_sub(1));
    }
    std::ptr::write_unaligned(ipnext, p.add(1));
    p
}
pub(super) unsafe extern "win64" fn streambuf_eback(this: *const BasicStreambuf) -> *mut u8 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let igfirst: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, igfirst));
    if igfirst.is_null() { std::ptr::null_mut() } else { std::ptr::read_unaligned(igfirst) }
}
pub(super) unsafe extern "win64" fn streambuf_gptr(this: *const BasicStreambuf) -> *mut u8 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ignext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ignext));
    if ignext.is_null() { std::ptr::null_mut() } else { std::ptr::read_unaligned(ignext) }
}
pub(super) unsafe extern "win64" fn streambuf_egptr(this: *const BasicStreambuf) -> *mut u8 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ignext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ignext));
    let igcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, igcount));
    if ignext.is_null() || igcount.is_null() {
        return std::ptr::null_mut();
    }
    let p = std::ptr::read_unaligned(ignext);
    if p.is_null() {
        std::ptr::null_mut()
    } else {
        p.wrapping_offset(std::ptr::read_unaligned(igcount) as isize)
    }
}
pub(super) unsafe extern "win64" fn streambuf_pbase(this: *const BasicStreambuf) -> *mut u8 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ipfirst: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipfirst));
    if ipfirst.is_null() { std::ptr::null_mut() } else { std::ptr::read_unaligned(ipfirst) }
}
pub(super) unsafe extern "win64" fn streambuf_pptr(this: *const BasicStreambuf) -> *mut u8 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ipnext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipnext));
    if ipnext.is_null() { std::ptr::null_mut() } else { std::ptr::read_unaligned(ipnext) }
}
pub(super) unsafe extern "win64" fn streambuf_epptr(this: *const BasicStreambuf) -> *mut u8 {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let ipnext: *mut *mut u8 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipnext));
    let ipcount: *mut i32 = read_field(this, std::mem::offset_of!(BasicStreambuf, ipcount));
    if ipnext.is_null() || ipcount.is_null() {
        return std::ptr::null_mut();
    }
    let p = std::ptr::read_unaligned(ipnext);
    if p.is_null() {
        std::ptr::null_mut()
    } else {
        p.wrapping_offset(std::ptr::read_unaligned(ipcount) as isize)
    }
}
pub(super) unsafe extern "win64" fn ios_clear(this: *mut BasicIos, state: i32, reraise: u8) {
    ios::basic_clear_reraise(this, state, reraise);
}
pub(super) unsafe extern "win64" fn istream_read(this: *mut u8, dst: *mut u8, count: i64) -> *mut u8 {
    istream::char_read(this, dst, count)
}
pub(super) unsafe extern "win64" fn istream_seekg_pos(this: *mut u8, pos: *const [i64; 3]) -> *mut u8 {
    istream::char_seekg_pos(this, pos)
}

pub(super) unsafe extern "win64" fn istream_seekg(this: *mut u8, off: i64, way: i32) -> *mut u8 {
    istream::char_seekg(this, off, way)
}

pub(super) unsafe extern "win64" fn istream_tellg(this: *mut u8, out: *mut [i64; 3]) -> *mut [i64; 3] {
    istream::char_tellg(this, out)
}
unsafe extern "win64" fn smanip_setw_fn(ios: *mut BasicIos, width: i64) {
    if !ios.is_null() {
        write_field(ios, std::mem::offset_of!(BasicIos, wide), width);
    }
}

pub(super) unsafe extern "win64" fn smanip_setw(out: *mut [usize; 2], val: i64) -> *mut [usize; 2] {
    ensure_vtables_registered();
    if !out.is_null() {
        std::ptr::write_unaligned(out, [smanip_setw_fn as *const () as usize, val as usize]);
    }
    out
}

unsafe extern "win64" fn smanip_setprecision_fn(ios: *mut BasicIos, prec: i64) {
    if !ios.is_null() {
        write_field(ios, std::mem::offset_of!(BasicIos, prec), prec);
    }
}

pub(super) unsafe extern "win64" fn smanip_setprecision(out: *mut [usize; 2], val: i64) -> *mut [usize; 2] {
    ensure_vtables_registered();
    if !out.is_null() {
        std::ptr::write_unaligned(out, [smanip_setprecision_fn as *const () as usize, val as usize]);
    }
    out
}
pub(super) unsafe extern "win64" fn throw_future_error(ec: *const c_void) {
    legacy::exceptions::throw_future_error::<140>(ec)
}

// ---------------------------------------------------------------------------
// 8. Export Table (`EXTRA_EXPORTS`)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "??0?$basic_ios@DU?$char_traits@D@std@@@std@@IEAA@XZ", ptr: Ptr(ios_ctor as *const ()) },
    Export { name: "??0?$basic_ios@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z", ptr: Ptr(ios_ctor_sb as *const ()) },
    Export { name: "??0?$basic_ios@_WU?$char_traits@_W@std@@@std@@IEAA@XZ", ptr: Ptr(ios_w_ctor as *const ()) },
    Export { name: "??0?$basic_iostream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z", ptr: Ptr(iostream_ctor as *const ()) },
    Export { name: "??0?$basic_iostream@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@@Z", ptr: Ptr(iostream_w_ctor as *const ()) },
    Export { name: "??0?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N@Z", ptr: Ptr(istream_ctor as *const ()) },
    Export { name: "??0?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N@Z", ptr: Ptr(ostream_ctor as *const ()) },
    Export { name: "??0?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAA@AEBV01@@Z", ptr: Ptr(streambuf_copy_ctor as *const ()) },
    Export { name: "??0?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAA@XZ", ptr: Ptr(streambuf_ctor as *const ()) },
    Export { name: "??0?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAA@XZ", ptr: Ptr(streambuf_w_ctor as *const ()) },
    Export { name: "??0?$codecvt@_UDU_Mbstatet@@@std@@QEAA@_K@Z", ptr: Ptr(codecvt_u32_ctor as *const ()) },
    Export { name: "??0?$codecvt@_WDU_Mbstatet@@@std@@QEAA@_K@Z", ptr: Ptr(codecvt_w_ctor as *const ()) },
    Export { name: "??0_Locinfo@std@@QEAA@HPEBD@Z", ptr: Ptr(locinfo_ctor_cat as *const ()) },
    Export { name: "??0_Locinfo@std@@QEAA@PEBD@Z", ptr: Ptr(locinfo_ctor as *const ()) },
    Export { name: "??0_Lockit@std@@QEAA@H@Z", ptr: Ptr(lockit_ctor as *const ()) },
    Export { name: "??0facet@locale@std@@IEAA@_K@Z", ptr: Ptr(facet_ctor as *const ()) },
    Export { name: "??0task_continuation_context@Concurrency@@AEAA@XZ", ptr: Ptr(task_continuation_context_ctor as *const ()) },
    Export { name: "??1?$basic_ios@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(ios_dtor as *const ()) },
    Export { name: "??1?$basic_ios@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(ios_w_dtor as *const ()) },
    Export { name: "??1?$basic_iostream@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(iostream_dtor as *const ()) },
    Export { name: "??1?$basic_iostream@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(iostream_dtor as *const ()) },
    Export { name: "??1?$basic_istream@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(istream_dtor as *const ()) },
    Export { name: "??1?$basic_ostream@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(ostream_dtor as *const ()) },
    Export { name: "??1?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(streambuf_dtor as *const ()) },
    Export { name: "??1?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(streambuf_w_dtor as *const ()) },
    Export { name: "??1?$codecvt@_UDU_Mbstatet@@@std@@MEAA@XZ", ptr: Ptr(facet_dtor as *const ()) },
    Export { name: "??1?$codecvt@_WDU_Mbstatet@@@std@@MEAA@XZ", ptr: Ptr(facet_dtor as *const ()) },
    Export { name: "??1_Locinfo@std@@QEAA@XZ", ptr: Ptr(locinfo_dtor as *const ()) },
    Export { name: "??1_Lockit@std@@QEAA@XZ", ptr: Ptr(lockit_dtor as *const ()) },
    Export { name: "??1facet@locale@std@@MEAA@XZ", ptr: Ptr(facet_dtor as *const ()) },
    Export { name: "??4?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAAEAV01@AEBV01@@Z", ptr: Ptr(streambuf_copy_assign as *const ()) },
    Export { name: "??4?$_Yarn@D@std@@QEAAAEAV01@PEBD@Z", ptr: Ptr(yarn_assign as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@F@Z", ptr: Ptr(ostream_shl_i16 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@G@Z", ptr: Ptr(ostream_shl_u16 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@H@Z", ptr: Ptr(ostream_shl_i32 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@I@Z", ptr: Ptr(ostream_shl_u32 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@J@Z", ptr: Ptr(ostream_shl_i32 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@K@Z", ptr: Ptr(ostream_shl_u32 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@M@Z", ptr: Ptr(crate::bridge_entry!(ostream_shl_f32)) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@N@Z", ptr: Ptr(crate::bridge_entry!(ostream_shl_f64)) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(ostream_shl_manip as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(ostream_shl_ios_base_manip as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@PEBX@Z", ptr: Ptr(ostream_shl_ptr as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@_J@Z", ptr: Ptr(ostream_shl_i64 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@_K@Z", ptr: Ptr(ostream_shl_u64 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@_N@Z", ptr: Ptr(ostream_shl_bool as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@I@Z", ptr: Ptr(ostream_w_shl_u32 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(ostream_shl_ios_base_manip as *const ()) },
    Export { name: "??Bid@locale@std@@QEAA_KXZ", ptr: Ptr(locale_id_operator_usize as *const ()) },
    Export { name: "??Bios_base@std@@QEBA_NXZ", ptr: Ptr(ios_base_bool as *const ()) },
    Export { name: "?GetCurrentThreadId@platform@details@Concurrency@@YAJXZ", ptr: Ptr(concurrency_get_current_thread_id as *const ()) },
    Export { name: "?ReportUnhandledError@_ExceptionHolder@details@Concurrency@@AEAAXXZ", ptr: Ptr(report_unhandled_error as *const ()) },
    Export { name: "?_Addfac@_Locimp@locale@std@@AEAAXPEAVfacet@23@_K@Z", ptr: Ptr(locimp_addfac as *const ()) },
    Export { name: "?_CallInContext@_ContextCallback@details@Concurrency@@QEBAXV?$function@$$A6AXXZ@std@@_N@Z", ptr: Ptr(call_in_context as *const ()) },
    Export { name: "?_Capture@_ContextCallback@details@Concurrency@@AEAAXXZ", ptr: Ptr(desktop_context as *const ()) },
    Export { name: "?_Decref@facet@locale@std@@UEAAPEAV_Facet_base@3@XZ", ptr: Ptr(facet_decref as *const ()) },
    Export { name: "?_Execute_once@std@@YAHAEAUonce_flag@1@P6AHPEAX1PEAPEAX@Z1@Z", ptr: Ptr(execute_once as *const ()) },
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEBDHH@Z", ptr: Ptr(fiopen::narrow as *const ()) },
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEB_WHH@Z", ptr: Ptr(fiopen::wide as *const ()) },
    Export { name: "?_Getcat@?$codecvt@DDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(codecvt_d_getcat as *const ()) },
    Export { name: "?_Getcat@?$codecvt@_WDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(codecvt_w_getcat as *const ()) },
    Export { name: "?_Getcat@?$ctype@D@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(ctype_getcat as *const ()) },
    Export { name: "?_Getcat@?$ctype@_W@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(ctype_w_getcat as *const ()) },
    Export { name: "?_Getcat@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(locale::time_put::char_getcat as *const ()) },
    Export { name: "?_Getcoll@_Locinfo@std@@QEBA?AU_Collvec@@XZ", ptr: Ptr(locinfo_getcoll as *const ()) },
    Export { name: "?_Getcvt@_Locinfo@std@@QEBA?AU_Cvtvec@@XZ", ptr: Ptr(locinfo_getcvt as *const ()) },
    Export { name: "?_Getfalse@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(locinfo_getfalse as *const ()) },
    Export { name: "?_Getgloballocale@locale@std@@CAPEAV_Locimp@12@XZ", ptr: Ptr(locale_getgloballocale as *const ()) },
    Export { name: "?_Getlconv@_Locinfo@std@@QEBAPEBUlconv@@XZ", ptr: Ptr(locinfo_getlconv as *const ()) },
    Export { name: "?_Getname@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(locinfo_getname as *const ()) },
    Export { name: "?_Gettrue@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(locinfo_gettrue as *const ()) },
    Export { name: "?_Gnavail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBA_JXZ", ptr: Ptr(streambuf_gnavail as *const ()) },
    Export { name: "?_Gndec@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", ptr: Ptr(streambuf_gndec as *const ()) },
    Export { name: "?_Gninc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", ptr: Ptr(streambuf_gninc as *const ()) },
    Export { name: "?_Id_cnt@id@locale@std@@0HA", ptr: Ptr(&LOCALE_ID_CNT as *const AtomicU32 as *const ()) },
    Export { name: "?_Incref@facet@locale@std@@UEAAXXZ", ptr: Ptr(facet_incref as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAPEAD0PEAH001@Z", ptr: Ptr(streambuf_init_ptrs as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXXZ", ptr: Ptr(streambuf_init_empty as *const ()) },
    Export { name: "?_Init@locale@std@@CAPEAV_Locimp@12@_N@Z", ptr: Ptr(locale_init as *const ()) },
    Export { name: "?_Ipfx@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA_N_N@Z", ptr: Ptr(istream_ipfx as *const ()) },
    Export { name: "?_IsCurrentOriginSTA@_ContextCallback@details@Concurrency@@CA_NXZ", ptr: Ptr(is_current_origin_sta as *const ()) },
    Export { name: "?_Locimp_Addfac@_Locimp@locale@std@@CAXPEAV123@PEAVfacet@23@_K@Z", ptr: Ptr(locimp_addfac as *const ()) },
    Export { name: "?_Lock@?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAAXXZ", ptr: Ptr(streambuf_lock as *const ()) },
    Export { name: "?_Lock@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@UEAAXXZ", ptr: Ptr(streambuf_w_lock as *const ()) },
    Export { name: "?_LogCancelTask@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(desktop_task_event as *const ()) },
    Export { name: "?_LogScheduleTask@_TaskEventLogger@details@Concurrency@@QEAAX_N@Z", ptr: Ptr(desktop_task_schedule as *const ()) },
    Export { name: "?_LogTaskCompleted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(desktop_task_event as *const ()) },
    Export { name: "?_LogTaskExecutionCompleted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(desktop_task_event as *const ()) },
    Export { name: "?_LogWorkItemCompleted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(desktop_task_event as *const ()) },
    Export { name: "?_LogWorkItemStarted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(desktop_task_event as *const ()) },
    Export { name: "?_Makeloc@_Locimp@locale@std@@CAPEAV123@AEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(locimp_makeloc as *const ()) },
    Export { name: "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@AEBV123@@Z", ptr: Ptr(locimp_new as *const ()) },
    Export { name: "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@_N@Z", ptr: Ptr(locimp_new_bool as *const ()) },
    Export { name: "?_Osfx@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(ostream_osfx as *const ()) },
    Export { name: "?_Osfx@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(ostream_w_osfx as *const ()) },
    Export { name: "?_Pnavail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBA_JXZ", ptr: Ptr(streambuf_pnavail as *const ()) },
    Export { name: "?_Pninc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", ptr: Ptr(streambuf_pninc as *const ()) },
    Export { name: "?_Pninc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAPEA_WXZ", ptr: Ptr(streambuf_w_pninc as *const ()) },
    Export { name: "?_Raise_handler@std@@3P6AXAEBVexception@stdext@@@ZEA", ptr: Ptr(&RAISE_HANDLER as *const AtomicUsize as *const ()) },
    Export { name: "?_Random_device@std@@YAIXZ", ptr: Ptr(std_random_device as *const ()) },
    Export { name: "?_Release_chore@details@Concurrency@@YAXPEAU_Threadpool_chore@12@@Z", ptr: Ptr(release_chore as *const ()) },
    Export { name: "?_ReportUnobservedException@details@Concurrency@@YAXXZ", ptr: Ptr(report_unobserved_exception as *const ()) },
    Export { name: "?_Reset@_ContextCallback@details@Concurrency@@AEAAXXZ", ptr: Ptr(desktop_context as *const ()) },
    Export { name: "?_Rethrow_future_exception@std@@YAXVexception_ptr@1@@Z", ptr: Ptr(exception_ptr_rethrow as *const ()) },
    Export { name: "?_Schedule_chore@details@Concurrency@@YAHPEAU_Threadpool_chore@12@@Z", ptr: Ptr(schedule_chore as *const ()) },
    Export { name: "?_Syserror_map@std@@YAPEBDH@Z", ptr: Ptr(syserror_map as *const ()) },
    Export { name: "?_Throw_C_error@std@@YAXH@Z", ptr: Ptr(throw_c_error as *const ()) },
    Export { name: "?_Throw_Cpp_error@std@@YAXH@Z", ptr: Ptr(throw_cpp_error as *const ()) },
    Export { name: "?_Throw_future_error@std@@YAXAEBVerror_code@1@@Z", ptr: Ptr(throw_future_error as *const ()) },
    Export { name: "?_Unlock@?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAAXXZ", ptr: Ptr(streambuf_unlock as *const ()) },
    Export { name: "?_Unlock@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@UEAAXXZ", ptr: Ptr(streambuf_w_unlock as *const ()) },
    Export { name: "?_W_Getdays@_Locinfo@std@@QEBAPEBGXZ", ptr: Ptr(locinfo_w_getdays as *const ()) },
    Export { name: "?_W_Getmonths@_Locinfo@std@@QEBAPEBGXZ", ptr: Ptr(locinfo_w_getmonths as *const ()) },
    Export { name: "?_Winerror_map@std@@YAHH@Z", ptr: Ptr(winerror_map as *const ()) },
    Export { name: "?_XGetLastError@std@@YAXXZ", ptr: Ptr(xget_last_error as *const ()) },
    Export { name: "?_Xbad_alloc@std@@YAXXZ", ptr: Ptr(xbad_alloc as *const ()) },
    Export { name: "?_Xbad_function_call@std@@YAXXZ", ptr: Ptr(xbad_function_call as *const ()) },
    Export { name: "?_Xinvalid_argument@std@@YAXPEBD@Z", ptr: Ptr(xinvalid_argument as *const ()) },
    Export { name: "?_Xlength_error@std@@YAXPEBD@Z", ptr: Ptr(xlength_error as *const ()) },
    Export { name: "?_Xout_of_range@std@@YAXPEBD@Z", ptr: Ptr(xout_of_range as *const ()) },
    Export { name: "?_Xoverflow_error@std@@YAXPEBD@Z", ptr: Ptr(xoverflow_error as *const ()) },
    Export { name: "?_Xregex_error@std@@YAXW4error_type@regex_constants@1@@Z", ptr: Ptr(xregex_error as *const ()) },
    Export { name: "?_Xruntime_error@std@@YAXPEBD@Z", ptr: Ptr(xruntime_error as *const ()) },
    Export { name: "?__ExceptionPtrAssign@@YAXPEAXPEBX@Z", ptr: Ptr(exception_ptr_assign as *const ()) },
    Export { name: "?__ExceptionPtrCopy@@YAXPEAXPEBX@Z", ptr: Ptr(exception_ptr_copy as *const ()) },
    Export { name: "?__ExceptionPtrCopyException@@YAXPEAXPEBX1@Z", ptr: Ptr(exception_ptr_copy_exception as *const ()) },
    Export { name: "?__ExceptionPtrCreate@@YAXPEAX@Z", ptr: Ptr(exception_ptr_create as *const ()) },
    Export { name: "?__ExceptionPtrCurrentException@@YAXPEAX@Z", ptr: Ptr(exception_ptr_current_exception as *const ()) },
    Export { name: "?__ExceptionPtrDestroy@@YAXPEAX@Z", ptr: Ptr(exception_ptr_destroy as *const ()) },
    Export { name: "?__ExceptionPtrRethrow@@YAXPEBX@Z", ptr: Ptr(exception_ptr_rethrow as *const ()) },
    Export { name: "?__ExceptionPtrToBool@@YA_NPEBX@Z", ptr: Ptr(exception_ptr_to_bool as *const ()) },
    Export { name: "?always_noconv@codecvt_base@std@@QEBA_NXZ", ptr: Ptr(codecvt_always_noconv as *const ()) },
    Export { name: "?c_str@?$_Yarn@D@std@@QEBAPEBDXZ", ptr: Ptr(yarn_c_str as *const ()) },
    Export { name: "?cerr@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A", ptr: Ptr(CERR.get().cast()) },
    Export { name: "?clear@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXH_N@Z", ptr: Ptr(ios_clear as *const ()) },
    Export { name: "?copyfmt@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAAEAV12@AEBV12@@Z", ptr: Ptr(ios_copyfmt as *const ()) },
    Export { name: "?cout@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A", ptr: Ptr(COUT.get().cast()) },
    Export { name: "?eback@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(streambuf_eback as *const ()) },
    Export { name: "?eback@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(streambuf_w_eback as *const ()) },
    Export { name: "?egptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(streambuf_egptr as *const ()) },
    Export { name: "?egptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(streambuf_w_egptr as *const ()) },
    Export { name: "?epptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(streambuf_epptr as *const ()) },
    Export { name: "?epptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(streambuf_w_epptr as *const ()) },
    Export { name: "?fill@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAADD@Z", ptr: Ptr(ios_fill_set as *const ()) },
    Export { name: "?fill@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADXZ", ptr: Ptr(ios_fill_get as *const ()) },
    Export { name: "?fill@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAA_W_W@Z", ptr: Ptr(ios_w_fill_set as *const ()) },
    Export { name: "?fill@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBA_WXZ", ptr: Ptr(ios_w_fill_get as *const ()) },
    Export { name: "?flags@ios_base@std@@QEBAHXZ", ptr: Ptr(ios_base_flags as *const ()) },
    Export { name: "?flush@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(ostream_flush as *const ()) },
    Export { name: "?flush@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(ostream_w_flush as *const ()) },
    Export { name: "?gbump@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXH@Z", ptr: Ptr(streambuf_gbump as *const ()) },
    Export { name: "?gbump@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXH@Z", ptr: Ptr(streambuf_w_gbump as *const ()) },
    Export { name: "?getloc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEBA?AVlocale@2@XZ", ptr: Ptr(streambuf::getloc as *const ()) },
    Export { name: "?getloc@ios_base@std@@QEBA?AVlocale@2@XZ", ptr: Ptr(ios::base_getloc as *const ()) },
    Export { name: "?good@ios_base@std@@QEBA_NXZ", ptr: Ptr(ios_good as *const ()) },
    Export { name: "?gptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(streambuf_gptr as *const ()) },
    Export { name: "?gptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(streambuf_w_gptr as *const ()) },
    Export { name: "?id@?$codecvt@DDU_Mbstatet@@@std@@2V0locale@2@A", ptr: Ptr(&ID_CODECVT_D as *const LocaleId as *const ()) },
    Export { name: "?id@?$codecvt@_WDU_Mbstatet@@@std@@2V0locale@2@A", ptr: Ptr(&ID_CODECVT_W as *const LocaleId as *const ()) },
    Export { name: "?id@?$collate@D@std@@2V0locale@2@A", ptr: Ptr(&ID_COLLATE_D as *const LocaleId as *const ()) },
    Export { name: "?id@?$ctype@D@std@@2V0locale@2@A", ptr: Ptr(&ID_CTYPE_D as *const LocaleId as *const ()) },
    Export { name: "?id@?$ctype@_W@std@@2V0locale@2@A", ptr: Ptr(&ID_CTYPE_W as *const LocaleId as *const ()) },
    Export { name: "?id@?$numpunct@D@std@@2V0locale@2@A", ptr: Ptr(&ID_NUMPUNCT_D as *const LocaleId as *const ()) },
    Export { name: "?id@?$numpunct@_W@std@@2V0locale@2@A", ptr: Ptr(&ID_NUMPUNCT_W as *const LocaleId as *const ()) },
    Export { name: "?id@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&ID_TIME_PUT_D as *const LocaleId as *const ()) },
    Export { name: "?imbue@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAXAEBVlocale@2@@Z", ptr: Ptr(streambuf_imbue as *const ()) },
    Export { name: "?imbue@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAXAEBVlocale@2@@Z", ptr: Ptr(streambuf_w_imbue as *const ()) },
    Export { name: "?in@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z", ptr: Ptr(codecvt_d_in as *const ()) },
    Export { name: "?in@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_U3AEAPEA_U@Z", ptr: Ptr(codecvt_u32_in as *const ()) },
    Export { name: "?in@?$codecvt@_WDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_W3AEAPEA_W@Z", ptr: Ptr(codecvt_w_in as *const ()) },
    Export { name: "?init@?$basic_ios@DU?$char_traits@D@std@@@std@@IEAAXPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@_N@Z", ptr: Ptr(ios_init_export as *const ()) },
    Export { name: "?out@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z", ptr: Ptr(codecvt_d_out as *const ()) },
    Export { name: "?out@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEB_U1AEAPEB_UPEAD3AEAPEAD@Z", ptr: Ptr(codecvt_u32_out as *const ()) },
    Export { name: "?out@?$codecvt@_WDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEB_W1AEAPEB_WPEAD3AEAPEAD@Z", ptr: Ptr(codecvt_w_out as *const ()) },
    Export { name: "?pbackfail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHH@Z", ptr: Ptr(streambuf_pbackfail as *const ()) },
    Export { name: "?pbase@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(streambuf_pbase as *const ()) },
    Export { name: "?pbase@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(streambuf_w_pbase as *const ()) },
    Export { name: "?pbump@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXH@Z", ptr: Ptr(streambuf_pbump as *const ()) },
    Export { name: "?pptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(streambuf_pptr as *const ()) },
    Export { name: "?pptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(streambuf_w_pptr as *const ()) },
    Export { name: "?put@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@D@Z", ptr: Ptr(ostream_put as *const ()) },
    Export { name: "?put@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBUtm@@PEBD3@Z", ptr: Ptr(locale::time_put::char_range as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@PEAV32@@Z", ptr: Ptr(ios_rdbuf_set as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBAPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@XZ", ptr: Ptr(ios_rdbuf_get as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBAPEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@XZ", ptr: Ptr(ios_w_rdbuf_get as *const ()) },
    Export { name: "?read@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_J@Z", ptr: Ptr(istream_read as *const ()) },
    Export { name: "?sbumpc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(streambuf_sbumpc as *const ()) },
    Export { name: "?seekg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(istream_seekg_pos as *const ()) },
    Export { name: "?seekg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(istream_seekg as *const ()) },
    Export { name: "?seekoff@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(streambuf_seekoff as *const ()) },
    Export { name: "?seekpos@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(streambuf_seekpos as *const ()) },
    Export { name: "?setbuf@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAPEAV12@PEAD_J@Z", ptr: Ptr(streambuf_setbuf as *const ()) },
    Export { name: "?setbuf@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAPEAV12@PEA_W_J@Z", ptr: Ptr(streambuf_w_setbuf as *const ()) },
    Export { name: "?setf@ios_base@std@@QEAAHH@Z", ptr: Ptr(ios_base_setf1 as *const ()) },
    Export { name: "?setf@ios_base@std@@QEAAHHH@Z", ptr: Ptr(ios_base_setf2 as *const ()) },
    Export { name: "?setg@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD00@Z", ptr: Ptr(streambuf_setg as *const ()) },
    Export { name: "?setg@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEA_W00@Z", ptr: Ptr(streambuf_w_setg as *const ()) },
    Export { name: "?setp@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD00@Z", ptr: Ptr(streambuf_setp3 as *const ()) },
    Export { name: "?setp@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD0@Z", ptr: Ptr(streambuf_setp2 as *const ()) },
    Export { name: "?setp@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEA_W00@Z", ptr: Ptr(streambuf_w_setp3 as *const ()) },
    Export { name: "?setp@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEA_W0@Z", ptr: Ptr(streambuf_w_setp2 as *const ()) },
    Export { name: "?setprecision@std@@YA?AU?$_Smanip@_J@1@_J@Z", ptr: Ptr(smanip_setprecision as *const ()) },
    Export { name: "?setstate@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXH_N@Z", ptr: Ptr(ios_setstate as *const ()) },
    Export { name: "?setstate@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXH_N@Z", ptr: Ptr(ios_w_setstate as *const ()) },
    Export { name: "?setw@std@@YA?AU?$_Smanip@_J@1@_J@Z", ptr: Ptr(smanip_setw as *const ()) },
    Export { name: "?sgetc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(streambuf_sgetc as *const ()) },
    Export { name: "?showmanyc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA_JXZ", ptr: Ptr(streambuf_showmanyc as *const ()) },
    Export { name: "?showmanyc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA_JXZ", ptr: Ptr(streambuf_w_showmanyc as *const ()) },
    Export { name: "?snextc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(streambuf_snextc as *const ()) },
    Export { name: "?sputc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHD@Z", ptr: Ptr(streambuf_sputc as *const ()) },
    Export { name: "?sputc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAG_W@Z", ptr: Ptr(streambuf_w_sputc as *const ()) },
    Export { name: "?sputn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA_JPEBD_J@Z", ptr: Ptr(streambuf_sputn as *const ()) },
    Export { name: "?sputn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA_JPEB_W_J@Z", ptr: Ptr(streambuf_w_sputn as *const ()) },
    Export { name: "?swap@?$basic_iostream@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(istream::io_char_swap as *const ()) },
    Export { name: "?swap@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(streambuf::swap as *const ()) },
    Export { name: "?sync@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHXZ", ptr: Ptr(streambuf_sync as *const ()) },
    Export { name: "?sync@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAHXZ", ptr: Ptr(streambuf_w_sync as *const ()) },
    Export { name: "?tellg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(istream_tellg as *const ()) },
    Export { name: "?tellp@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(ostream_tellp as *const ()) },
    Export { name: "?tie@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBAPEAV?$basic_ostream@DU?$char_traits@D@std@@@2@XZ", ptr: Ptr(ios_tie_get as *const ()) },
    Export { name: "?tie@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBAPEAV?$basic_ostream@_WU?$char_traits@_W@std@@@2@XZ", ptr: Ptr(ios_w_tie_get as *const ()) },
    Export { name: "?tolower@?$ctype@D@std@@QEBADD@Z", ptr: Ptr(ctype_tolower_char as *const ()) },
    Export { name: "?tolower@?$ctype@D@std@@QEBAPEBDPEADPEBD@Z", ptr: Ptr(ctype_tolower_range as *const ()) },
    Export { name: "?toupper@?$ctype@_W@std@@QEBAPEB_WPEA_WPEB_W@Z", ptr: Ptr(ctype_w_toupper_range as *const ()) },
    Export { name: "?uflow@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHXZ", ptr: Ptr(streambuf_uflow as *const ()) },
    Export { name: "?uflow@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAGXZ", ptr: Ptr(streambuf_w_uflow as *const ()) },
    Export { name: "?uncaught_exception@std@@YA_NXZ", ptr: Ptr(std_uncaught_exception as *const ()) },
    Export { name: "?uncaught_exceptions@std@@YAHXZ", ptr: Ptr(std_uncaught_exceptions as *const ()) },
    Export { name: "?underflow@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHXZ", ptr: Ptr(streambuf_underflow as *const ()) },
    Export { name: "?unshift@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(codecvt_unshift as *const ()) },
    Export { name: "?widen@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADD@Z", ptr: Ptr(ios_widen as *const ()) },
    Export { name: "?widen@?$ctype@_W@std@@QEBA_WD@Z", ptr: Ptr(ctype_w_widen_char as *const ()) },
    Export { name: "?width@ios_base@std@@QEAA_J_J@Z", ptr: Ptr(ios_base_width_set as *const ()) },
    Export { name: "?width@ios_base@std@@QEBA_JXZ", ptr: Ptr(ios_base_width_get as *const ()) },
    Export { name: "?write@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEBD_J@Z", ptr: Ptr(ostream_write as *const ()) },
    Export { name: "?xsgetn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA_JPEAD_J@Z", ptr: Ptr(streambuf_xsgetn as *const ()) },
    Export { name: "?xsgetn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA_JPEA_W_J@Z", ptr: Ptr(streambuf_w_xsgetn as *const ()) },
    Export { name: "?xsputn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA_JPEBD_J@Z", ptr: Ptr(streambuf_xsputn as *const ()) },
    Export { name: "?xsputn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA_JPEB_W_J@Z", ptr: Ptr(streambuf_w_xsputn as *const ()) },
    Export { name: "_FExp", ptr: Ptr(crate::bridge_entry!(fexp_impl)) },

    // Recursive locks and stdext::threads
    Export { name: "??0_Init_locks@std@@QEAA@XZ", ptr: Ptr(locks::init_ctor as *const ()) },
    Export { name: "??1_Init_locks@std@@QEAA@XZ", ptr: Ptr(locks::init_release as *const ()) },
    Export { name: "??0_Lockit@std@@QEAA@XZ", ptr: Ptr(locks::default_ctor as *const ()) },
    Export { name: "?_Init_locks_ctor@_Init_locks@std@@CAXPEAV12@@Z", ptr: Ptr(locks::init_acquire as *const ()) },
    Export { name: "?_Init_locks_dtor@_Init_locks@std@@CAXPEAV12@@Z", ptr: Ptr(locks::init_release as *const ()) },
    Export { name: "?_Lockit_ctor@_Lockit@std@@CAXPEAV12@@Z", ptr: Ptr(locks::init_default as *const ()) },
    Export { name: "?_Lockit_ctor@_Lockit@std@@CAXPEAV12@H@Z", ptr: Ptr(locks::init_kind as *const ()) },
    Export { name: "?_Lockit_ctor@_Lockit@std@@SAXH@Z", ptr: Ptr(locks::lock as *const ()) },
    Export { name: "?_Lockit_dtor@_Lockit@std@@CAXPEAV12@@Z", ptr: Ptr(locks::dtor as *const ()) },
    Export { name: "?_Lockit_dtor@_Lockit@std@@SAXH@Z", ptr: Ptr(locks::unlock as *const ()) },
    Export { name: "?_Mtx_delete@threads@stdext@@YAXPEAX@Z", ptr: Ptr(locks::threads_delete as *const ()) },
    Export { name: "?_Mtx_lock@threads@stdext@@YAXPEAX@Z", ptr: Ptr(locks::threads_lock as *const ()) },
    Export { name: "?_Mtx_new@threads@stdext@@YAXAEAPEAX@Z", ptr: Ptr(locks::threads_new as *const ()) },
    Export { name: "?_Mtx_unlock@threads@stdext@@YAXPEAX@Z", ptr: Ptr(locks::threads_unlock as *const ()) },

    // C++ thread, condition variable and time helpers
    Export { name: "_Mtx_init", ptr: Ptr(super::msvcp_win::mpw_mtx_init as *const ()) },
    Export { name: "_Mtx_destroy", ptr: Ptr(super::msvcp_win::mpw_mtx_destroy as *const ()) },
    Export { name: "_Mtx_getconcrtcs", ptr: Ptr(super::msvcp_win::mpw_mtx_getconcrtcs as *const ()) },
    Export { name: "_Cnd_init", ptr: Ptr(super::msvcp_win::mpw_cnd_init as *const ()) },
    Export { name: "_Cnd_destroy", ptr: Ptr(super::msvcp_win::mpw_cnd_destroy as *const ()) },
    Export { name: "_Thrd_current", ptr: Ptr(super::msvcp_win::mpw_thrd_current as *const ()) },
    Export { name: "_Thrd_equal", ptr: Ptr(super::msvcp_win::mpw_thrd_equal as *const ()) },
    Export { name: "_Thrd_start", ptr: Ptr(super::msvcp_win::mpw_thrd_start as *const ()) },
    Export { name: "_Thrd_create", ptr: Ptr(super::msvcp_win::mpw_thrd_create as *const ()) },
    Export { name: "xtime_get", ptr: Ptr(super::msvcp_win::mpw_xtime_get as *const ()) },
    Export { name: "_Xtime_diff_to_millis", ptr: Ptr(super::msvcp_win::mpw_xtime_diff_to_millis as *const ()) },
    Export { name: "_Xtime_diff_to_millis2", ptr: Ptr(super::msvcp_win::mpw_xtime_diff_to_millis2 as *const ()) },
    Export { name: "_Mtx_clear_owner", ptr: Ptr(mtx_clear_owner as *const ()) },
    Export { name: "_Mtx_reset_owner", ptr: Ptr(mtx_reset_owner as *const ()) },

    // Concurrency and exception pointer helpers
    Export { name: "?GetNextAsyncId@platform@details@Concurrency@@YAIXZ", ptr: Ptr(next_async_id as *const ()) },
    Export { name: "?_Reschedule_chore@details@Concurrency@@YAHPEBU_Threadpool_chore@12@@Z", ptr: Ptr(reschedule_chore as *const ()) },
    Export { name: "?__ExceptionPtrCompare@@YA_NPEBX0@Z", ptr: Ptr(exception_ptr_compare as *const ()) },
    Export { name: "?__ExceptionPtrSwap@@YAXPEAX0@Z", ptr: Ptr(exception_ptr_swap as *const ()) },

    // Locale queries, conversion and CRT collation
    Export { name: "_Getctype", ptr: Ptr(super::msvcp_win::mpw_getctype as *const ()) },
    Export { name: "_Getcvt", ptr: Ptr(super::msvcp_win::mpw_getcvt as *const ()) },
    Export { name: "_Getcoll", ptr: Ptr(super::msvcp_win::mpw_getcoll as *const ()) },
    Export { name: "_Getdateorder", ptr: Ptr(super::msvcp_win::mpw_getdateorder as *const ()) },
    Export { name: "_Getwctype", ptr: Ptr(super::msvcp_win::mpw_getwctype as *const ()) },
    Export { name: "_Getwctypes", ptr: Ptr(super::msvcp_win::mpw_getwctypes as *const ()) },
    Export { name: "_Tolower", ptr: Ptr(super::msvcp_win::mpw_tolower as *const ()) },
    Export { name: "_Toupper", ptr: Ptr(super::msvcp_win::mpw_toupper as *const ()) },
    Export { name: "_Towlower", ptr: Ptr(super::msvcp_win::mpw_towlower as *const ()) },
    Export { name: "_Towupper", ptr: Ptr(super::msvcp_win::mpw_towupper as *const ()) },
    Export { name: "_Wcrtomb", ptr: Ptr(super::msvcp_win::mpw_wcrtomb as *const ()) },
    Export { name: "_Wcscoll", ptr: Ptr(super::msvcp_win::mpw_wcscoll as *const ()) },
    Export { name: "_Wcsxfrm", ptr: Ptr(super::msvcp_win::mpw_wcsxfrm as *const ()) },
    Export { name: "_To_byte", ptr: Ptr(super::msvcp_win::mpw_to_byte as *const ()) },
    Export { name: "_To_wide", ptr: Ptr(super::msvcp_win::mpw_to_wide as *const ()) },
    Export { name: "__crtCompareStringA", ptr: Ptr(super::msvcp_win::mpw_crt_compare_string_a as *const ()) },
    Export { name: "__crtCompareStringW", ptr: Ptr(super::msvcp_win::mpw_crt_compare_string_w as *const ()) },
    Export { name: "__crtLCMapStringA", ptr: Ptr(super::msvcp_win::mpw_crt_lcmap_string_a as *const ()) },
    Export { name: "__crtLCMapStringW", ptr: Ptr(super::msvcp_win::mpw_crt_lcmap_string_w as *const ()) },

    // Basic stream buffers
    Export { name: "??0?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAA@W4_Uninitialized@1@@Z", ptr: Ptr(streambuf::uninitialized as *const ()) },
    Export { name: "??0?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAA@AEBV01@@Z", ptr: Ptr(streambuf::short_copy_ctor as *const ()) },
    Export { name: "??0?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAA@W4_Uninitialized@1@@Z", ptr: Ptr(streambuf::short_uninitialized as *const ()) },
    Export { name: "??0?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAA@XZ", ptr: Ptr(streambuf::short_ctor as *const ()) },
    Export { name: "??0?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAA@AEBV01@@Z", ptr: Ptr(streambuf::w_copy_ctor as *const ()) },
    Export { name: "??0?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAA@W4_Uninitialized@1@@Z", ptr: Ptr(streambuf::w_uninitialized as *const ()) },
    Export { name: "??1?$basic_streambuf@GU?$char_traits@G@std@@@std@@UEAA@XZ", ptr: Ptr(streambuf::W_DTOR as *const ()) },
    Export { name: "??4?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAAEAV01@AEBV01@@Z", ptr: Ptr(streambuf::w_copy_assign as *const ()) },
    Export { name: "??4?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAAEAV01@AEBV01@@Z", ptr: Ptr(streambuf::w_copy_assign as *const ()) },
    Export { name: "??_7?$basic_streambuf@DU?$char_traits@D@std@@@std@@6B@", ptr: Ptr(streambuf::CHAR_VTABLE as *const ()) },
    Export { name: "??_7?$basic_streambuf@GU?$char_traits@G@std@@@std@@6B@", ptr: Ptr(streambuf::SHORT_VTABLE as *const ()) },
    Export { name: "??_7?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@6B@", ptr: Ptr(streambuf::WCHAR_VTABLE as *const ()) },
    Export { name: "?_Gnavail@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBA_JXZ", ptr: Ptr(streambuf::w_gnavail as *const ()) },
    Export { name: "?_Gnavail@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBA_JXZ", ptr: Ptr(streambuf::w_gnavail as *const ()) },
    Export { name: "?_Gndec@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAPEAGXZ", ptr: Ptr(streambuf::w_gndec as *const ()) },
    Export { name: "?_Gndec@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAPEA_WXZ", ptr: Ptr(streambuf::w_gndec as *const ()) },
    Export { name: "?_Gninc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAPEAGXZ", ptr: Ptr(streambuf::w_gninc as *const ()) },
    Export { name: "?_Gninc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAPEA_WXZ", ptr: Ptr(streambuf::w_gninc as *const ()) },
    Export { name: "?_Gnpreinc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", ptr: Ptr(streambuf::gnpreinc as *const ()) },
    Export { name: "?_Gnpreinc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAPEAGXZ", ptr: Ptr(streambuf::w_gnpreinc as *const ()) },
    Export { name: "?_Gnpreinc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAPEA_WXZ", ptr: Ptr(streambuf::w_gnpreinc as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXPEAPEAG0PEAH001@Z", ptr: Ptr(streambuf::w_init as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXXZ", ptr: Ptr(streambuf::w_init_empty as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEAPEA_W0PEAH001@Z", ptr: Ptr(streambuf::w_init as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXXZ", ptr: Ptr(streambuf::w_init_empty as *const ()) },
    Export { name: "?_Lock@?$basic_streambuf@GU?$char_traits@G@std@@@std@@UEAAXXZ", ptr: Ptr(streambuf::W_LOCK as *const ()) },
    Export { name: "?_Pnavail@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBA_JXZ", ptr: Ptr(streambuf::w_pnavail as *const ()) },
    Export { name: "?_Pnavail@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBA_JXZ", ptr: Ptr(streambuf::w_pnavail as *const ()) },
    Export { name: "?_Pninc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAPEAGXZ", ptr: Ptr(streambuf::W_PNINC as *const ()) },
    Export { name: "?_Unlock@?$basic_streambuf@GU?$char_traits@G@std@@@std@@UEAAXXZ", ptr: Ptr(streambuf::W_UNLOCK as *const ()) },
    Export { name: "?eback@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBAPEAGXZ", ptr: Ptr(streambuf::W_EBACK as *const ()) },
    Export { name: "?egptr@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBAPEAGXZ", ptr: Ptr(streambuf::W_EGPTR as *const ()) },
    Export { name: "?epptr@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBAPEAGXZ", ptr: Ptr(streambuf::W_EPPTR as *const ()) },
    Export { name: "?gbump@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXH@Z", ptr: Ptr(streambuf::W_GBUMP as *const ()) },
    Export { name: "?getloc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEBA?AVlocale@2@XZ", ptr: Ptr(streambuf::w_getloc as *const ()) },
    Export { name: "?getloc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEBA?AVlocale@2@XZ", ptr: Ptr(streambuf::w_getloc as *const ()) },
    Export { name: "?gptr@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBAPEAGXZ", ptr: Ptr(streambuf::W_GPTR as *const ()) },
    Export { name: "?imbue@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAXAEBVlocale@2@@Z", ptr: Ptr(streambuf::W_IMBUE as *const ()) },
    Export { name: "?in_avail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA_JXZ", ptr: Ptr(streambuf::in_avail as *const ()) },
    Export { name: "?in_avail@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA_JXZ", ptr: Ptr(streambuf::w_in_avail as *const ()) },
    Export { name: "?in_avail@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA_JXZ", ptr: Ptr(streambuf::w_in_avail as *const ()) },
    Export { name: "?overflow@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHH@Z", ptr: Ptr(streambuf::OVERFLOW as *const ()) },
    Export { name: "?overflow@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAGG@Z", ptr: Ptr(streambuf::W_OVERFLOW as *const ()) },
    Export { name: "?overflow@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAGG@Z", ptr: Ptr(streambuf::W_OVERFLOW as *const ()) },
    Export { name: "?pbackfail@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAGG@Z", ptr: Ptr(streambuf::W_PBACKFAIL as *const ()) },
    Export { name: "?pbackfail@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAGG@Z", ptr: Ptr(streambuf::W_PBACKFAIL as *const ()) },
    Export { name: "?pbase@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBAPEAGXZ", ptr: Ptr(streambuf::W_PBASE as *const ()) },
    Export { name: "?pbump@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXH@Z", ptr: Ptr(streambuf::w_pbump as *const ()) },
    Export { name: "?pbump@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXH@Z", ptr: Ptr(streambuf::w_pbump as *const ()) },
    Export { name: "?pptr@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEBAPEAGXZ", ptr: Ptr(streambuf::W_PPTR as *const ()) },
    Export { name: "?pubimbue@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(streambuf::pubimbue as *const ()) },
    Export { name: "?pubimbue@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(streambuf::w_pubimbue as *const ()) },
    Export { name: "?pubimbue@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(streambuf::w_pubimbue as *const ()) },
    Export { name: "?pubseekoff@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(streambuf::pubseekoff as *const ()) },
    Export { name: "?pubseekoff@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JII@Z", ptr: Ptr(streambuf::pubseekoff_old as *const ()) },
    Export { name: "?pubseekoff@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(streambuf::w_pubseekoff as *const ()) },
    Export { name: "?pubseekoff@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JII@Z", ptr: Ptr(streambuf::w_pubseekoff_old as *const ()) },
    Export { name: "?pubseekoff@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(streambuf::w_pubseekoff as *const ()) },
    Export { name: "?pubseekoff@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@_JII@Z", ptr: Ptr(streambuf::w_pubseekoff_old as *const ()) },
    Export { name: "?pubseekpos@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(streambuf::pubseekpos as *const ()) },
    Export { name: "?pubseekpos@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@I@Z", ptr: Ptr(streambuf::pubseekpos_old as *const ()) },
    Export { name: "?pubseekpos@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(streambuf::w_pubseekpos as *const ()) },
    Export { name: "?pubseekpos@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@I@Z", ptr: Ptr(streambuf::w_pubseekpos_old as *const ()) },
    Export { name: "?pubseekpos@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(streambuf::w_pubseekpos as *const ()) },
    Export { name: "?pubseekpos@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@V32@I@Z", ptr: Ptr(streambuf::w_pubseekpos_old as *const ()) },
    Export { name: "?pubsetbuf@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAPEAV12@PEAD_J@Z", ptr: Ptr(streambuf::pubsetbuf as *const ()) },
    Export { name: "?pubsetbuf@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAPEAV12@PEAG_J@Z", ptr: Ptr(streambuf::w_pubsetbuf as *const ()) },
    Export { name: "?pubsetbuf@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAPEAV12@PEA_W_J@Z", ptr: Ptr(streambuf::w_pubsetbuf as *const ()) },
    Export { name: "?pubsync@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(streambuf::pubsync as *const ()) },
    Export { name: "?pubsync@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAHXZ", ptr: Ptr(streambuf::w_pubsync as *const ()) },
    Export { name: "?pubsync@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAHXZ", ptr: Ptr(streambuf::w_pubsync as *const ()) },
    Export { name: "?sbumpc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAGXZ", ptr: Ptr(streambuf::w_sbumpc as *const ()) },
    Export { name: "?sbumpc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAGXZ", ptr: Ptr(streambuf::w_sbumpc as *const ()) },
    Export { name: "?seekoff@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(streambuf::W_SEEKOFF as *const ()) },
    Export { name: "?seekoff@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(streambuf::W_SEEKOFF as *const ()) },
    Export { name: "?seekpos@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(streambuf::W_SEEKPOS as *const ()) },
    Export { name: "?seekpos@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(streambuf::W_SEEKPOS as *const ()) },
    Export { name: "?setbuf@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAPEAV12@PEAG_J@Z", ptr: Ptr(streambuf::W_SETBUF as *const ()) },
    Export { name: "?setg@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXPEAG00@Z", ptr: Ptr(streambuf::W_SETG as *const ()) },
    Export { name: "?setp@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXPEAG00@Z", ptr: Ptr(streambuf::W_SETP3 as *const ()) },
    Export { name: "?setp@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXPEAG0@Z", ptr: Ptr(streambuf::W_SETP2 as *const ()) },
    Export { name: "?sgetc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAGXZ", ptr: Ptr(streambuf::w_sgetc as *const ()) },
    Export { name: "?sgetc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAGXZ", ptr: Ptr(streambuf::w_sgetc as *const ()) },
    Export { name: "?sgetn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA_JPEAD_J@Z", ptr: Ptr(streambuf::sgetn as *const ()) },
    Export { name: "?sgetn@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA_JPEAG_J@Z", ptr: Ptr(streambuf::w_sgetn as *const ()) },
    Export { name: "?sgetn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA_JPEA_W_J@Z", ptr: Ptr(streambuf::w_sgetn as *const ()) },
    Export { name: "?showmanyc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAA_JXZ", ptr: Ptr(streambuf::W_SHOWMANYC as *const ()) },
    Export { name: "?snextc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAGXZ", ptr: Ptr(streambuf::w_snextc as *const ()) },
    Export { name: "?snextc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAGXZ", ptr: Ptr(streambuf::w_snextc as *const ()) },
    Export { name: "?sputbackc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHD@Z", ptr: Ptr(streambuf::sputbackc as *const ()) },
    Export { name: "?sputbackc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAGG@Z", ptr: Ptr(streambuf::w_sputbackc as *const ()) },
    Export { name: "?sputbackc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAG_W@Z", ptr: Ptr(streambuf::w_sputbackc as *const ()) },
    Export { name: "?sputc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAGG@Z", ptr: Ptr(streambuf::W_SPUTC as *const ()) },
    Export { name: "?sputn@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAA_JPEBG_J@Z", ptr: Ptr(streambuf::W_SPUTN as *const ()) },
    Export { name: "?stossc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(streambuf::stossc as *const ()) },
    Export { name: "?stossc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(streambuf::w_stossc as *const ()) },
    Export { name: "?stossc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(streambuf::w_stossc as *const ()) },
    Export { name: "?sungetc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(streambuf::sungetc as *const ()) },
    Export { name: "?sungetc@?$basic_streambuf@GU?$char_traits@G@std@@@std@@QEAAGXZ", ptr: Ptr(streambuf::w_sungetc as *const ()) },
    Export { name: "?sungetc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAGXZ", ptr: Ptr(streambuf::w_sungetc as *const ()) },
    Export { name: "?swap@?$basic_streambuf@GU?$char_traits@G@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(streambuf::w_swap as *const ()) },
    Export { name: "?swap@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(streambuf::w_swap as *const ()) },
    Export { name: "?sync@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAHXZ", ptr: Ptr(streambuf::W_SYNC as *const ()) },
    Export { name: "?uflow@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAGXZ", ptr: Ptr(streambuf::W_UFLOW as *const ()) },
    Export { name: "?underflow@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAAGXZ", ptr: Ptr(streambuf::W_UNDERFLOW as *const ()) },
    Export { name: "?underflow@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAGXZ", ptr: Ptr(streambuf::W_UNDERFLOW as *const ()) },
    Export { name: "?xsgetn@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAA_JPEAG_J@Z", ptr: Ptr(streambuf::W_XSGETN as *const ()) },
    Export { name: "?xsputn@?$basic_streambuf@GU?$char_traits@G@std@@@std@@MEAA_JPEBG_J@Z", ptr: Ptr(streambuf::W_XSPUTN as *const ()) },

    // Character classification facets
    Export { name: "??0?$ctype@D@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(ctype::char_ctor_locinfo as *const ()) },
    Export { name: "??0?$ctype@D@std@@QEAA@PEBF_N_K@Z", ptr: Ptr(ctype::char_ctor_table as *const ()) },
    Export { name: "??0?$ctype@G@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(ctype::short_ctor_locinfo as *const ()) },
    Export { name: "??0?$ctype@G@std@@QEAA@_K@Z", ptr: Ptr(ctype::short_ctor_refs as *const ()) },
    Export { name: "??0?$ctype@_W@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(ctype::wide_ctor_locinfo as *const ()) },
    Export { name: "??0?$ctype@_W@std@@QEAA@_K@Z", ptr: Ptr(ctype::wide_ctor_refs as *const ()) },
    Export { name: "??0ctype_base@std@@QEAA@_K@Z", ptr: Ptr(ctype::base_ctor_refs as *const ()) },
    Export { name: "??1?$ctype@D@std@@MEAA@XZ", ptr: Ptr(ctype::char_dtor as *const ()) },
    Export { name: "??1?$ctype@G@std@@MEAA@XZ", ptr: Ptr(ctype::wide_dtor as *const ()) },
    Export { name: "??1?$ctype@_W@std@@MEAA@XZ", ptr: Ptr(ctype::wide_dtor as *const ()) },
    Export { name: "??1ctype_base@std@@UEAA@XZ", ptr: Ptr(ctype::base_dtor as *const ()) },
    Export { name: "??_7?$ctype@D@std@@6B@", ptr: Ptr(ctype::CHAR_VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$ctype@G@std@@6B@", ptr: Ptr(ctype::SHORT_VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$ctype@_W@std@@6B@", ptr: Ptr(ctype::WIDE_VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7ctype_base@std@@6B@", ptr: Ptr(ctype::BASE_VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$ctype@D@std@@QEAAXXZ", ptr: Ptr(ctype::char_ctor as *const ()) },
    Export { name: "??_F?$ctype@G@std@@QEAAXXZ", ptr: Ptr(ctype::short_ctor as *const ()) },
    Export { name: "??_F?$ctype@_W@std@@QEAAXXZ", ptr: Ptr(ctype::wide_ctor as *const ()) },
    Export { name: "??_Fctype_base@std@@QEAAXXZ", ptr: Ptr(ctype::base_ctor as *const ()) },
    Export { name: "?_Donarrow@?$ctype@G@std@@IEBADGD@Z", ptr: Ptr(ctype::wide_do_narrow_ch as *const ()) },
    Export { name: "?_Donarrow@?$ctype@_W@std@@IEBAD_WD@Z", ptr: Ptr(ctype::wide_do_narrow_ch as *const ()) },
    Export { name: "?_Dowiden@?$ctype@G@std@@IEBAGD@Z", ptr: Ptr(ctype::wide_do_widen_ch as *const ()) },
    Export { name: "?_Dowiden@?$ctype@_W@std@@IEBA_WD@Z", ptr: Ptr(ctype::wide_do_widen_ch as *const ()) },
    Export { name: "?_Getcat@?$ctype@G@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(ctype::short_getcat as *const ()) },
    Export { name: "?_Init@?$ctype@D@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(ctype::char_init as *const ()) },
    Export { name: "?_Init@?$ctype@G@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(ctype::wide_init as *const ()) },
    Export { name: "?_Init@?$ctype@_W@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(ctype::wide_init as *const ()) },
    Export { name: "?_Tidy@?$ctype@D@std@@IEAAXXZ", ptr: Ptr(ctype::char_tidy as *const ()) },
    Export { name: "?classic_table@?$ctype@D@std@@SAPEBFXZ", ptr: Ptr(ctype::classic_table as *const ()) },
    Export { name: "?do_is@?$ctype@G@std@@MEBAPEBGPEBG0PEAF@Z", ptr: Ptr(ctype::wide_do_is as *const ()) },
    Export { name: "?do_is@?$ctype@G@std@@MEBA_NFG@Z", ptr: Ptr(ctype::wide_do_is_ch as *const ()) },
    Export { name: "?do_is@?$ctype@_W@std@@MEBAPEB_WPEB_W0PEAF@Z", ptr: Ptr(ctype::wide_do_is as *const ()) },
    Export { name: "?do_is@?$ctype@_W@std@@MEBA_NF_W@Z", ptr: Ptr(ctype::wide_do_is_ch as *const ()) },
    Export { name: "?do_narrow@?$ctype@D@std@@MEBADDD@Z", ptr: Ptr(ctype::char_do_narrow_ch as *const ()) },
    Export { name: "?do_narrow@?$ctype@D@std@@MEBAPEBDPEBD0DPEAD@Z", ptr: Ptr(ctype::char_do_narrow as *const ()) },
    Export { name: "?do_narrow@?$ctype@G@std@@MEBADGD@Z", ptr: Ptr(ctype::wide_do_narrow_ch as *const ()) },
    Export { name: "?do_narrow@?$ctype@G@std@@MEBAPEBGPEBG0DPEAD@Z", ptr: Ptr(ctype::wide_do_narrow as *const ()) },
    Export { name: "?do_narrow@?$ctype@_W@std@@MEBAD_WD@Z", ptr: Ptr(ctype::wide_do_narrow_ch as *const ()) },
    Export { name: "?do_narrow@?$ctype@_W@std@@MEBAPEB_WPEB_W0DPEAD@Z", ptr: Ptr(ctype::wide_do_narrow as *const ()) },
    Export { name: "?do_scan_is@?$ctype@G@std@@MEBAPEBGFPEBG0@Z", ptr: Ptr(ctype::wide_do_scan_is as *const ()) },
    Export { name: "?do_scan_is@?$ctype@_W@std@@MEBAPEB_WFPEB_W0@Z", ptr: Ptr(ctype::wide_do_scan_is as *const ()) },
    Export { name: "?do_scan_not@?$ctype@G@std@@MEBAPEBGFPEBG0@Z", ptr: Ptr(ctype::wide_do_scan_not as *const ()) },
    Export { name: "?do_scan_not@?$ctype@_W@std@@MEBAPEB_WFPEB_W0@Z", ptr: Ptr(ctype::wide_do_scan_not as *const ()) },
    Export { name: "?do_tolower@?$ctype@D@std@@MEBADD@Z", ptr: Ptr(ctype::char_do_tolower_ch as *const ()) },
    Export { name: "?do_tolower@?$ctype@D@std@@MEBAPEBDPEADPEBD@Z", ptr: Ptr(ctype::char_do_tolower as *const ()) },
    Export { name: "?do_tolower@?$ctype@G@std@@MEBAGG@Z", ptr: Ptr(ctype::wide_do_tolower_ch as *const ()) },
    Export { name: "?do_tolower@?$ctype@G@std@@MEBAPEBGPEAGPEBG@Z", ptr: Ptr(ctype::wide_do_tolower as *const ()) },
    Export { name: "?do_tolower@?$ctype@_W@std@@MEBAPEB_WPEA_WPEB_W@Z", ptr: Ptr(ctype::wide_do_tolower as *const ()) },
    Export { name: "?do_tolower@?$ctype@_W@std@@MEBA_W_W@Z", ptr: Ptr(ctype::wide_do_tolower_ch as *const ()) },
    Export { name: "?do_toupper@?$ctype@D@std@@MEBADD@Z", ptr: Ptr(ctype::char_do_toupper_ch as *const ()) },
    Export { name: "?do_toupper@?$ctype@D@std@@MEBAPEBDPEADPEBD@Z", ptr: Ptr(ctype::char_do_toupper as *const ()) },
    Export { name: "?do_toupper@?$ctype@G@std@@MEBAGG@Z", ptr: Ptr(ctype::wide_do_toupper_ch as *const ()) },
    Export { name: "?do_toupper@?$ctype@G@std@@MEBAPEBGPEAGPEBG@Z", ptr: Ptr(ctype::wide_do_toupper as *const ()) },
    Export { name: "?do_toupper@?$ctype@_W@std@@MEBAPEB_WPEA_WPEB_W@Z", ptr: Ptr(ctype::wide_do_toupper as *const ()) },
    Export { name: "?do_toupper@?$ctype@_W@std@@MEBA_W_W@Z", ptr: Ptr(ctype::wide_do_toupper_ch as *const ()) },
    Export { name: "?do_widen@?$ctype@D@std@@MEBADD@Z", ptr: Ptr(ctype::char_do_widen_ch as *const ()) },
    Export { name: "?do_widen@?$ctype@D@std@@MEBAPEBDPEBD0PEAD@Z", ptr: Ptr(ctype::char_do_widen as *const ()) },
    Export { name: "?do_widen@?$ctype@G@std@@MEBAGD@Z", ptr: Ptr(ctype::wide_do_widen_ch as *const ()) },
    Export { name: "?do_widen@?$ctype@G@std@@MEBAPEBDPEBD0PEAG@Z", ptr: Ptr(ctype::wide_do_widen as *const ()) },
    Export { name: "?do_widen@?$ctype@_W@std@@MEBAPEBDPEBD0PEA_W@Z", ptr: Ptr(ctype::wide_do_widen as *const ()) },
    Export { name: "?do_widen@?$ctype@_W@std@@MEBA_WD@Z", ptr: Ptr(ctype::wide_do_widen_ch as *const ()) },
    Export { name: "?is@?$ctype@D@std@@QEBAPEBDPEBD0PEAF@Z", ptr: Ptr(ctype::char_is as *const ()) },
    Export { name: "?is@?$ctype@D@std@@QEBA_NFD@Z", ptr: Ptr(ctype::char_is_ch as *const ()) },
    Export { name: "?is@?$ctype@G@std@@QEBAPEBGPEBG0PEAF@Z", ptr: Ptr(ctype::wide_is as *const ()) },
    Export { name: "?is@?$ctype@G@std@@QEBA_NFG@Z", ptr: Ptr(ctype::wide_is_ch as *const ()) },
    Export { name: "?is@?$ctype@_W@std@@QEBAPEB_WPEB_W0PEAF@Z", ptr: Ptr(ctype::wide_is as *const ()) },
    Export { name: "?is@?$ctype@_W@std@@QEBA_NF_W@Z", ptr: Ptr(ctype::wide_is_ch as *const ()) },
    Export { name: "?narrow@?$ctype@D@std@@QEBADDD@Z", ptr: Ptr(ctype::char_narrow_ch as *const ()) },
    Export { name: "?narrow@?$ctype@D@std@@QEBAPEBDPEBD0DPEAD@Z", ptr: Ptr(ctype::char_narrow as *const ()) },
    Export { name: "?narrow@?$ctype@G@std@@QEBADGD@Z", ptr: Ptr(ctype::wide_narrow_ch as *const ()) },
    Export { name: "?narrow@?$ctype@G@std@@QEBAPEBGPEBG0DPEAD@Z", ptr: Ptr(ctype::wide_narrow as *const ()) },
    Export { name: "?narrow@?$ctype@_W@std@@QEBAD_WD@Z", ptr: Ptr(ctype::wide_narrow_ch as *const ()) },
    Export { name: "?narrow@?$ctype@_W@std@@QEBAPEB_WPEB_W0DPEAD@Z", ptr: Ptr(ctype::wide_narrow as *const ()) },
    Export { name: "?scan_is@?$ctype@D@std@@QEBAPEBDFPEBD0@Z", ptr: Ptr(ctype::char_scan_is as *const ()) },
    Export { name: "?scan_is@?$ctype@G@std@@QEBAPEBGFPEBG0@Z", ptr: Ptr(ctype::wide_scan_is as *const ()) },
    Export { name: "?scan_is@?$ctype@_W@std@@QEBAPEB_WFPEB_W0@Z", ptr: Ptr(ctype::wide_scan_is as *const ()) },
    Export { name: "?scan_not@?$ctype@D@std@@QEBAPEBDFPEBD0@Z", ptr: Ptr(ctype::char_scan_not as *const ()) },
    Export { name: "?scan_not@?$ctype@G@std@@QEBAPEBGFPEBG0@Z", ptr: Ptr(ctype::wide_scan_not as *const ()) },
    Export { name: "?scan_not@?$ctype@_W@std@@QEBAPEB_WFPEB_W0@Z", ptr: Ptr(ctype::wide_scan_not as *const ()) },
    Export { name: "?table@?$ctype@D@std@@QEBAPEBFXZ", ptr: Ptr(ctype::char_table as *const ()) },
    Export { name: "?table_size@?$ctype@D@std@@2_KB", ptr: Ptr(&ctype::CHAR_TABLE_SIZE as *const _ as *const ()) },
    Export { name: "?tolower@?$ctype@G@std@@QEBAGG@Z", ptr: Ptr(ctype::wide_tolower_ch as *const ()) },
    Export { name: "?tolower@?$ctype@G@std@@QEBAPEBGPEAGPEBG@Z", ptr: Ptr(ctype::wide_tolower as *const ()) },
    Export { name: "?tolower@?$ctype@_W@std@@QEBAPEB_WPEA_WPEB_W@Z", ptr: Ptr(ctype::wide_tolower as *const ()) },
    Export { name: "?tolower@?$ctype@_W@std@@QEBA_W_W@Z", ptr: Ptr(ctype::wide_tolower_ch as *const ()) },
    Export { name: "?toupper@?$ctype@D@std@@QEBADD@Z", ptr: Ptr(ctype::char_toupper_ch as *const ()) },
    Export { name: "?toupper@?$ctype@D@std@@QEBAPEBDPEADPEBD@Z", ptr: Ptr(ctype::char_toupper as *const ()) },
    Export { name: "?toupper@?$ctype@G@std@@QEBAGG@Z", ptr: Ptr(ctype::wide_toupper_ch as *const ()) },
    Export { name: "?toupper@?$ctype@G@std@@QEBAPEBGPEAGPEBG@Z", ptr: Ptr(ctype::wide_toupper as *const ()) },
    Export { name: "?toupper@?$ctype@_W@std@@QEBA_W_W@Z", ptr: Ptr(ctype::wide_toupper_ch as *const ()) },
    Export { name: "?widen@?$ctype@D@std@@QEBADD@Z", ptr: Ptr(ctype::char_widen_ch as *const ()) },
    Export { name: "?widen@?$ctype@D@std@@QEBAPEBDPEBD0PEAD@Z", ptr: Ptr(ctype::char_widen as *const ()) },
    Export { name: "?widen@?$ctype@G@std@@QEBAGD@Z", ptr: Ptr(ctype::wide_widen_ch as *const ()) },
    Export { name: "?widen@?$ctype@G@std@@QEBAPEBDPEBD0PEAG@Z", ptr: Ptr(ctype::wide_widen as *const ()) },
    Export { name: "?widen@?$ctype@_W@std@@QEBAPEBDPEBD0PEA_W@Z", ptr: Ptr(ctype::wide_widen as *const ()) },

    // Stream state and formatting
    Export { name: "??0?$basic_ios@GU?$char_traits@G@std@@@std@@IEAA@XZ", ptr: Ptr(ios::short_ctor as *const ()) },
    Export { name: "??0?$basic_ios@GU?$char_traits@G@std@@@std@@QEAA@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@@Z", ptr: Ptr(ios::short_ctor_buf as *const ()) },
    Export { name: "??0?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@@Z", ptr: Ptr(ios::wide_ctor_buf as *const ()) },
    Export { name: "??0Init@ios_base@std@@QEAA@XZ", ptr: Ptr(ios::init_ctor as *const ()) },
    Export { name: "??0_Winit@std@@QEAA@XZ", ptr: Ptr(ios::wide_init_ctor as *const ()) },
    Export { name: "??0ios_base@std@@IEAA@XZ", ptr: Ptr(ios::base_ctor as *const ()) },
    Export { name: "??1?$basic_ios@GU?$char_traits@G@std@@@std@@UEAA@XZ", ptr: Ptr(ios::short_dtor as *const ()) },
    Export { name: "??1Init@ios_base@std@@QEAA@XZ", ptr: Ptr(ios::init_dtor as *const ()) },
    Export { name: "??1_Winit@std@@QEAA@XZ", ptr: Ptr(ios::wide_init_dtor as *const ()) },
    Export { name: "??1ios_base@std@@UEAA@XZ", ptr: Ptr(ios::base_dtor as *const ()) },
    Export { name: "??4Init@ios_base@std@@QEAAAEAV012@AEBV012@@Z", ptr: Ptr(ios::init_assign as *const ()) },
    Export { name: "??4_Winit@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(ios::init_assign as *const ()) },
    Export { name: "??7ios_base@std@@QEBA_NXZ", ptr: Ptr(ios::fail as *const ()) },
    Export { name: "??_7?$basic_ios@DU?$char_traits@D@std@@@std@@6B@", ptr: Ptr(ios::CHAR_TABLE.slots.as_ptr().cast()) },
    Export { name: "??_7?$basic_ios@GU?$char_traits@G@std@@@std@@6B@", ptr: Ptr(ios::SHORT_TABLE.slots.as_ptr().cast()) },
    Export { name: "??_7?$basic_ios@_WU?$char_traits@_W@std@@@std@@6B@", ptr: Ptr(ios::WIDE_TABLE.slots.as_ptr().cast()) },
    Export { name: "??_7ios_base@std@@6B@", ptr: Ptr(ios::BASE_TABLE.slots.as_ptr().cast()) },
    Export { name: "?_Callfns@ios_base@std@@AEAAXW4event@12@@Z", ptr: Ptr(ios::call_callbacks as *const ()) },
    Export { name: "?_Findarr@ios_base@std@@AEAAAEAU_Iosarray@12@H@Z", ptr: Ptr(ios::find_word as *const ()) },
    Export { name: "?_Index@ios_base@std@@0HA", ptr: Ptr(ios::INDEX.as_ptr().cast()) },
    Export { name: "?_Init@ios_base@std@@IEAAXXZ", ptr: Ptr(ios::base_init as *const ()) },
    Export { name: "?_Init_cnt@Init@ios_base@std@@0HA", ptr: Ptr(ios::INIT_COUNT.as_ptr().cast()) },
    Export { name: "?_Init_cnt@_Winit@std@@0HA", ptr: Ptr(ios::WIDE_INIT_COUNT.as_ptr().cast()) },
    Export { name: "?_Init_cnt_func@Init@ios_base@std@@CAAEAHXZ", ptr: Ptr(ios::init_count as *const ()) },
    Export { name: "?_Init_ctor@Init@ios_base@std@@CAXPEAV123@@Z", ptr: Ptr(ios::init_acquire as *const ()) },
    Export { name: "?_Init_dtor@Init@ios_base@std@@CAXPEAV123@@Z", ptr: Ptr(ios::init_dtor as *const ()) },
    Export { name: "?_Ios_base_dtor@ios_base@std@@CAXPEAV12@@Z", ptr: Ptr(ios::base_dtor as *const ()) },
    Export { name: "?_Sync@ios_base@std@@0_NA", ptr: Ptr(ios::SYNC.as_ptr().cast()) },
    Export { name: "?_Tidy@ios_base@std@@AEAAXXZ", ptr: Ptr(ios::tidy as *const ()) },
    Export { name: "?bad@ios_base@std@@QEBA_NXZ", ptr: Ptr(ios::bad as *const ()) },
    Export { name: "?clear@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXI@Z", ptr: Ptr(ios::basic_clear as *const ()) },
    Export { name: "?clear@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXH_N@Z", ptr: Ptr(ios::basic_clear_reraise as *const ()) },
    Export { name: "?clear@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXI@Z", ptr: Ptr(ios::basic_clear as *const ()) },
    Export { name: "?clear@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXH_N@Z", ptr: Ptr(ios::basic_clear_reraise as *const ()) },
    Export { name: "?clear@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXI@Z", ptr: Ptr(ios::basic_clear as *const ()) },
    Export { name: "?clear@ios_base@std@@QEAAXH@Z", ptr: Ptr(ios::clear as *const ()) },
    Export { name: "?clear@ios_base@std@@QEAAXH_N@Z", ptr: Ptr(ios::clear_reraise as *const ()) },
    Export { name: "?clear@ios_base@std@@QEAAXI@Z", ptr: Ptr(ios::clear as *const ()) },
    Export { name: "?copyfmt@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAAEAV12@AEBV12@@Z", ptr: Ptr(ios::wide_copyfmt as *const ()) },
    Export { name: "?copyfmt@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@AEBV12@@Z", ptr: Ptr(ios::wide_copyfmt as *const ()) },
    Export { name: "?copyfmt@ios_base@std@@QEAAAEAV12@AEBV12@@Z", ptr: Ptr(ios::base_copyfmt as *const ()) },
    Export { name: "?eof@ios_base@std@@QEBA_NXZ", ptr: Ptr(ios::eof as *const ()) },
    Export { name: "?exceptions@ios_base@std@@QEAAXH@Z", ptr: Ptr(ios::set_exceptions as *const ()) },
    Export { name: "?exceptions@ios_base@std@@QEAAXI@Z", ptr: Ptr(ios::set_exceptions as *const ()) },
    Export { name: "?exceptions@ios_base@std@@QEBAHXZ", ptr: Ptr(ios::exceptions as *const ()) },
    Export { name: "?fail@ios_base@std@@QEBA_NXZ", ptr: Ptr(ios::fail as *const ()) },
    Export { name: "?fill@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAGG@Z", ptr: Ptr(ios::short_set_fill as *const ()) },
    Export { name: "?fill@?$basic_ios@GU?$char_traits@G@std@@@std@@QEBAGXZ", ptr: Ptr(ios::short_fill as *const ()) },
    Export { name: "?flags@ios_base@std@@QEAAHH@Z", ptr: Ptr(ios::set_flags as *const ()) },
    Export { name: "?imbue@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(ios::char_imbue as *const ()) },
    Export { name: "?imbue@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(ios::wide_imbue as *const ()) },
    Export { name: "?imbue@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(ios::wide_imbue as *const ()) },
    Export { name: "?imbue@ios_base@std@@QEAA?AVlocale@2@AEBV32@@Z", ptr: Ptr(ios::base_imbue as *const ()) },
    Export { name: "?init@?$basic_ios@GU?$char_traits@G@std@@@std@@IEAAXPEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@_N@Z", ptr: Ptr(ios::short_init as *const ()) },
    Export { name: "?init@?$basic_ios@_WU?$char_traits@_W@std@@@std@@IEAAXPEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@_N@Z", ptr: Ptr(ios::wide_init as *const ()) },
    Export { name: "?iword@ios_base@std@@QEAAAEAJH@Z", ptr: Ptr(ios::iword as *const ()) },
    Export { name: "?narrow@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADDD@Z", ptr: Ptr(ios::char_narrow as *const ()) },
    Export { name: "?narrow@?$basic_ios@GU?$char_traits@G@std@@@std@@QEBADGD@Z", ptr: Ptr(ios::short_narrow as *const ()) },
    Export { name: "?narrow@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBAD_WD@Z", ptr: Ptr(ios::wide_narrow as *const ()) },
    Export { name: "?precision@ios_base@std@@QEAA_J_J@Z", ptr: Ptr(ios::set_precision as *const ()) },
    Export { name: "?precision@ios_base@std@@QEBA_JXZ", ptr: Ptr(ios::precision as *const ()) },
    Export { name: "?pword@ios_base@std@@QEAAAEAPEAXH@Z", ptr: Ptr(ios::pword as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAPEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@PEAV32@@Z", ptr: Ptr(ios::wide_set_rdbuf as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@GU?$char_traits@G@std@@@std@@QEBAPEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@XZ", ptr: Ptr(ios::short_rdbuf as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAPEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@PEAV32@@Z", ptr: Ptr(ios::wide_set_rdbuf as *const ()) },
    Export { name: "?rdstate@ios_base@std@@QEBAHXZ", ptr: Ptr(ios::rdstate as *const ()) },
    Export { name: "?register_callback@ios_base@std@@QEAAXP6AXW4event@12@AEAV12@H@ZH@Z", ptr: Ptr(ios::register_callback as *const ()) },
    Export { name: "?resetiosflags@std@@YA?AU?$_Smanip@H@1@H@Z", ptr: Ptr(ios::resetiosflags as *const ()) },
    Export { name: "?set_rdbuf@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@@Z", ptr: Ptr(ios::replace_buffer as *const ()) },
    Export { name: "?set_rdbuf@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXPEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@@Z", ptr: Ptr(ios::replace_buffer as *const ()) },
    Export { name: "?set_rdbuf@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXPEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@@Z", ptr: Ptr(ios::replace_buffer as *const ()) },
    Export { name: "?setbase@std@@YA?AU?$_Smanip@H@1@H@Z", ptr: Ptr(ios::setbase as *const ()) },
    Export { name: "?setiosflags@std@@YA?AU?$_Smanip@H@1@H@Z", ptr: Ptr(ios::setiosflags as *const ()) },
    Export { name: "?setstate@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXI@Z", ptr: Ptr(ios::basic_setstate as *const ()) },
    Export { name: "?setstate@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXH_N@Z", ptr: Ptr(ios::basic_setstate_reraise as *const ()) },
    Export { name: "?setstate@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXI@Z", ptr: Ptr(ios::basic_setstate as *const ()) },
    Export { name: "?setstate@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXI@Z", ptr: Ptr(ios::basic_setstate as *const ()) },
    Export { name: "?setstate@ios_base@std@@QEAAXH@Z", ptr: Ptr(ios::setstate as *const ()) },
    Export { name: "?setstate@ios_base@std@@QEAAXH_N@Z", ptr: Ptr(ios::setstate_reraise as *const ()) },
    Export { name: "?setstate@ios_base@std@@QEAAXI@Z", ptr: Ptr(ios::setstate as *const ()) },
    Export { name: "?swap@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXAEAV12@@Z", ptr: Ptr(ios::char_swap as *const ()) },
    Export { name: "?swap@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXAEAV12@@Z", ptr: Ptr(ios::wide_swap as *const ()) },
    Export { name: "?swap@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXAEAV12@@Z", ptr: Ptr(ios::wide_swap as *const ()) },
    Export { name: "?swap@ios_base@std@@QEAAXAEAV12@@Z", ptr: Ptr(ios::swap as *const ()) },
    Export { name: "?sync_with_stdio@ios_base@std@@SA_N_N@Z", ptr: Ptr(ios::sync_with_stdio as *const ()) },
    Export { name: "?tie@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAPEAV?$basic_ostream@DU?$char_traits@D@std@@@2@PEAV32@@Z", ptr: Ptr(ios::set_tie as *const ()) },
    Export { name: "?tie@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAPEAV?$basic_ostream@GU?$char_traits@G@std@@@2@PEAV32@@Z", ptr: Ptr(ios::set_tie as *const ()) },
    Export { name: "?tie@?$basic_ios@GU?$char_traits@G@std@@@std@@QEBAPEAV?$basic_ostream@GU?$char_traits@G@std@@@2@XZ", ptr: Ptr(ios::short_tie as *const ()) },
    Export { name: "?tie@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAPEAV?$basic_ostream@_WU?$char_traits@_W@std@@@2@PEAV32@@Z", ptr: Ptr(ios::set_tie as *const ()) },
    Export { name: "?unsetf@ios_base@std@@QEAAXH@Z", ptr: Ptr(ios::unsetf as *const ()) },
    Export { name: "?widen@?$basic_ios@GU?$char_traits@G@std@@@std@@QEBAGD@Z", ptr: Ptr(ios::short_widen as *const ()) },
    Export { name: "?widen@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBA_WD@Z", ptr: Ptr(ios::wide_widen as *const ()) },
    Export { name: "?xalloc@ios_base@std@@SAHXZ", ptr: Ptr(ios::xalloc as *const ()) },

    // Numeric limits, floating-point and string conversions
    Export { name: "_Denorm", ptr: Ptr(&super::msvcp_win::CONST_DENORM as *const _ as *const ()) },
    Export { name: "_Hugeval", ptr: Ptr(&super::msvcp_win::CONST_HUGEVAL as *const _ as *const ()) },
    Export { name: "_Inf", ptr: Ptr(&super::msvcp_win::CONST_INF as *const _ as *const ()) },
    Export { name: "_Nan", ptr: Ptr(&super::msvcp_win::CONST_NAN as *const _ as *const ()) },
    Export { name: "_Snan", ptr: Ptr(&super::msvcp_win::CONST_SNAN as *const _ as *const ()) },
    Export { name: "_FDenorm", ptr: Ptr(&super::msvcp_win::CONST_FDENORM as *const _ as *const ()) },
    Export { name: "_FInf", ptr: Ptr(&super::msvcp_win::CONST_FINF as *const _ as *const ()) },
    Export { name: "_FNan", ptr: Ptr(&super::msvcp_win::CONST_FNAN as *const _ as *const ()) },
    Export { name: "_FSnan", ptr: Ptr(&super::msvcp_win::CONST_FSNAN as *const _ as *const ()) },
    Export { name: "_LDenorm", ptr: Ptr(&super::msvcp_win::CONST_DENORM as *const _ as *const ()) },
    Export { name: "_LInf", ptr: Ptr(&super::msvcp_win::CONST_INF as *const _ as *const ()) },
    Export { name: "_LNan", ptr: Ptr(&super::msvcp_win::CONST_NAN as *const _ as *const ()) },
    Export { name: "_LSnan", ptr: Ptr(&super::msvcp_win::CONST_SNAN as *const _ as *const ()) },
    Export { name: "_Exp", ptr: Ptr(crate::bridge_entry!(mpw_exp)) },
    Export { name: "_Cosh", ptr: Ptr(crate::bridge_entry!(mpw_cosh)) },
    Export { name: "_Sinh", ptr: Ptr(crate::bridge_entry!(mpw_sinh)) },
    Export { name: "_FCosh", ptr: Ptr(crate::bridge_entry!(mpw_fcosh)) },
    Export { name: "_FSinh", ptr: Ptr(crate::bridge_entry!(mpw_fsinh)) },
    Export { name: "_LCosh", ptr: Ptr(crate::bridge_entry!(mpw_cosh)) },
    Export { name: "_LSinh", ptr: Ptr(crate::bridge_entry!(mpw_sinh)) },
    Export { name: "_Dtest", ptr: Ptr(super::msvcp_win::mpw_dtest as *const ()) },
    Export { name: "_FDtest", ptr: Ptr(super::msvcp_win::mpw_fdtest as *const ()) },
    Export { name: "_LDtest", ptr: Ptr(super::msvcp_win::mpw_dtest as *const ()) },
    Export { name: "_Stod", ptr: Ptr(crate::bridge_entry!(mpw_stod)) },
    Export { name: "_Stodx", ptr: Ptr(crate::bridge_entry!(mpw_stodx)) },
    Export { name: "_Stof", ptr: Ptr(crate::bridge_entry!(mpw_stof)) },
    Export { name: "_Stofx", ptr: Ptr(crate::bridge_entry!(mpw_stofx)) },
    Export { name: "_Stold", ptr: Ptr(crate::bridge_entry!(mpw_stod)) },
    Export { name: "_Stoldx", ptr: Ptr(crate::bridge_entry!(mpw_stodx)) },
    Export { name: "_Stolx", ptr: Ptr(super::msvcp_win::mpw_stolx as *const ()) },
    Export { name: "_Stoul", ptr: Ptr(super::msvcp_win::mpw_stoul as *const ()) },
    Export { name: "_Stoulx", ptr: Ptr(super::msvcp_win::mpw_stoulx as *const ()) },
    Export { name: "_Stoll", ptr: Ptr(super::msvcp_win::mpw_stoll as *const ()) },
    Export { name: "_Stollx", ptr: Ptr(super::msvcp_win::mpw_stollx as *const ()) },
    Export { name: "_Stoull", ptr: Ptr(super::msvcp_win::mpw_stoull as *const ()) },
    Export { name: "_Stoullx", ptr: Ptr(super::msvcp_win::mpw_stoullx as *const ()) },

    // Gamma and stream offset sentinel
    Export { name: "?_XLgamma@std@@YAMM@Z", ptr: Ptr(xlgamma_f as *const ()) },
    Export { name: "?_XLgamma@std@@YANN@Z", ptr: Ptr(xlgamma as *const ()) },
    Export { name: "?_XLgamma@std@@YAOO@Z", ptr: Ptr(xlgamma as *const ()) },
    Export { name: "?_BADOFF@std@@3_JB", ptr: Ptr(&BADOFF as *const _ as *const ()) },

    // Win32 CRT wrappers (Wine 12.0-rc2 dlls/msvcp90/misc.c)
    Export { name: "__crtInitializeCriticalSectionEx", ptr: Ptr(crate::sync::InitializeCriticalSectionEx as *const ()) },
    Export { name: "__crtCreateEventExW", ptr: Ptr(crate::kernel32::threads::CreateEventExW as *const ()) },
    Export { name: "__crtCreateSemaphoreExW", ptr: Ptr(crate::kernel32::threads::CreateSemaphoreExW as *const ()) },
    Export { name: "__crtGetCurrentProcessorNumber", ptr: Ptr(crate::kernel32::threads::GetCurrentProcessorNumber as *const ()) },
    Export { name: "__crtFlushProcessWriteBuffers", ptr: Ptr(crate::kernel32::memory::FlushProcessWriteBuffers as *const ()) },
    Export { name: "__crtGetTickCount64", ptr: Ptr(crate::kernel32::time::GetTickCount64 as *const ()) },
    Export { name: "__crtCreateThreadpoolTimer", ptr: Ptr(crate::kernel32::threadpool::CreateThreadpoolTimer as *const ()) },
    Export { name: "__crtCloseThreadpoolTimer", ptr: Ptr(crate::kernel32::threadpool::CloseThreadpoolTimer as *const ()) },
    Export { name: "__crtSetThreadpoolTimer", ptr: Ptr(crate::kernel32::threadpool::SetThreadpoolTimer as *const ()) },
    Export { name: "__crtWaitForThreadpoolTimerCallbacks", ptr: Ptr(crate::kernel32::threadpool::WaitForThreadpoolTimerCallbacks as *const ()) },
    Export { name: "__crtCreateThreadpoolWait", ptr: Ptr(crate::kernel32::threadpool::CreateThreadpoolWait as *const ()) },
    Export { name: "__crtCloseThreadpoolWait", ptr: Ptr(crate::kernel32::threadpool::CloseThreadpoolWait as *const ()) },
    Export { name: "__crtSetThreadpoolWait", ptr: Ptr(crate::kernel32::threadpool::SetThreadpoolWait as *const ()) },
    Export { name: "__crtFreeLibraryWhenCallbackReturns", ptr: Ptr(crate::kernel32::module::FreeLibraryWhenCallbackReturns as *const ()) },

    // Basic stream state transfer
    Export { name: "?move@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAX$$QEAV12@@Z", ptr: Ptr(ios::char_move as *const ()) },
    Export { name: "?move@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXAEAV12@@Z", ptr: Ptr(ios::char_move as *const ()) },
    Export { name: "?move@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAX$$QEAV12@@Z", ptr: Ptr(ios::wide_move as *const ()) },
    Export { name: "?move@?$basic_ios@GU?$char_traits@G@std@@@std@@QEAAXAEAV12@@Z", ptr: Ptr(ios::wide_move as *const ()) },
    Export { name: "?move@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAX$$QEAV12@@Z", ptr: Ptr(ios::wide_move as *const ()) },
    Export { name: "?move@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXAEAV12@@Z", ptr: Ptr(ios::wide_move as *const ()) },

    // Time formatting facets
    Export { name: "??0?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(locale::time_put::char_locinfo as *const ()) },
    Export { name: "??0?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(locale::time_put::char_refs as *const ()) },
    Export { name: "??0?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAA@PEBD_K@Z", ptr: Ptr(locale::time_put::short_name as *const ()) },
    Export { name: "??0?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(locale::time_put::short_locinfo as *const ()) },
    Export { name: "??0?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(locale::time_put::short_refs as *const ()) },
    Export { name: "??0?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAA@PEBD_K@Z", ptr: Ptr(locale::time_put::wide_name as *const ()) },
    Export { name: "??0?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(locale::time_put::wide_locinfo as *const ()) },
    Export { name: "??0?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(locale::time_put::wide_refs as *const ()) },
    Export { name: "??1?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(locale::time_put::dtor as *const ()) },
    Export { name: "??1?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(locale::time_put::dtor as *const ()) },
    Export { name: "??1?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(locale::time_put::dtor as *const ()) },
    Export { name: "??_7?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@6B@", ptr: Ptr(locale::time_put::CHAR_TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@6B@", ptr: Ptr(locale::time_put::SHORT_TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@6B@", ptr: Ptr(locale::time_put::WIDE_TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(locale::time_put::char_default as *const ()) },
    Export { name: "??_F?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(locale::time_put::short_default as *const ()) },
    Export { name: "??_F?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(locale::time_put::wide_default as *const ()) },
    Export { name: "?_Getcat@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(locale::time_put::short_getcat as *const ()) },
    Export { name: "?_Getcat@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(locale::time_put::wide_getcat as *const ()) },
    Export { name: "?_Init@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(locale::time_put::init as *const ()) },
    Export { name: "?_Init@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(locale::time_put::init as *const ()) },
    Export { name: "?_Init@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(locale::time_put::init as *const ()) },
    Export { name: "?do_put@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBUtm@@DD@Z", ptr: Ptr(locale::time_put::char_do_put as *const ()) },
    Export { name: "?do_put@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBUtm@@DD@Z", ptr: Ptr(locale::time_put::wide_do_put as *const ()) },
    Export { name: "?do_put@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEBUtm@@DD@Z", ptr: Ptr(locale::time_put::wide_do_put as *const ()) },
    Export { name: "?put@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBUtm@@DD@Z", ptr: Ptr(locale::time_put::char_put as *const ()) },
    Export { name: "?put@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBUtm@@DD@Z", ptr: Ptr(locale::time_put::wide_put as *const ()) },
    Export { name: "?put@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBUtm@@PEBG3@Z", ptr: Ptr(locale::time_put::short_range as *const ()) },
    Export { name: "?put@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEBUtm@@DD@Z", ptr: Ptr(locale::time_put::wide_put as *const ()) },
    Export { name: "?put@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEBUtm@@PEB_W4@Z", ptr: Ptr(locale::time_put::wide_range as *const ()) },

    // Character conversion facets
    Export { name: "??0?$codecvt@DDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(codecvt::char_loc as *const ()) },
    Export { name: "??0?$codecvt@DDU_Mbstatet@@@std@@QEAA@_K@Z", ptr: Ptr(codecvt::char_refs as *const ()) },
    Export { name: "??0?$codecvt@GDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(codecvt::short_loc as *const ()) },
    Export { name: "??0?$codecvt@GDU_Mbstatet@@@std@@QEAA@_K@Z", ptr: Ptr(codecvt::short_refs as *const ()) },
    Export { name: "??0?$codecvt@_SDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(codecvt::utf16_loc as *const ()) },
    Export { name: "??0?$codecvt@_SDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@KW4_Codecvt_mode@1@_K@Z", ptr: Ptr(codecvt::utf16_mode as *const ()) },
    Export { name: "??0?$codecvt@_SDU_Mbstatet@@@std@@QEAA@_K@Z", ptr: Ptr(codecvt::utf16_refs as *const ()) },
    Export { name: "??0?$codecvt@_UDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@KW4_Codecvt_mode@1@_K@Z", ptr: Ptr(codecvt::utf32_mode as *const ()) },
    Export { name: "??0?$codecvt@_UDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(codecvt::utf32_loc as *const ()) },
    Export { name: "??0?$codecvt@_WDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(codecvt::wide_loc as *const ()) },
    Export { name: "??0codecvt_base@std@@QEAA@_K@Z", ptr: Ptr(codecvt::base_refs as *const ()) },
    Export { name: "??1?$codecvt@DDU_Mbstatet@@@std@@MEAA@XZ", ptr: Ptr(codecvt::destroy as *const ()) },
    Export { name: "??1?$codecvt@GDU_Mbstatet@@@std@@MEAA@XZ", ptr: Ptr(codecvt::destroy as *const ()) },
    Export { name: "??1?$codecvt@_SDU_Mbstatet@@@std@@MEAA@XZ", ptr: Ptr(codecvt::destroy as *const ()) },
    Export { name: "??1codecvt_base@std@@UEAA@XZ", ptr: Ptr(codecvt::destroy as *const ()) },
    Export { name: "??_7?$codecvt@DDU_Mbstatet@@@std@@6B@", ptr: Ptr(codecvt::CHAR.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$codecvt@GDU_Mbstatet@@@std@@6B@", ptr: Ptr(codecvt::SHORT.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$codecvt@_SDU_Mbstatet@@@std@@6B@", ptr: Ptr(codecvt::UTF16.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$codecvt@_UDU_Mbstatet@@@std@@6B@", ptr: Ptr(codecvt::UTF32.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$codecvt@_WDU_Mbstatet@@@std@@6B@", ptr: Ptr(codecvt::WIDE.slots.as_ptr() as *const ()) },
    Export { name: "??_7codecvt_base@std@@6B@", ptr: Ptr(codecvt::BASE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$codecvt@DDU_Mbstatet@@@std@@QEAAXXZ", ptr: Ptr(codecvt::char_default as *const ()) },
    Export { name: "??_F?$codecvt@GDU_Mbstatet@@@std@@QEAAXXZ", ptr: Ptr(codecvt::short_default as *const ()) },
    Export { name: "??_F?$codecvt@_SDU_Mbstatet@@@std@@QEAAXXZ", ptr: Ptr(codecvt::utf16_default as *const ()) },
    Export { name: "??_F?$codecvt@_UDU_Mbstatet@@@std@@QEAAXXZ", ptr: Ptr(codecvt::utf32_default as *const ()) },
    Export { name: "??_F?$codecvt@_WDU_Mbstatet@@@std@@QEAAXXZ", ptr: Ptr(codecvt::wide_default as *const ()) },
    Export { name: "??_Fcodecvt_base@std@@QEAAXXZ", ptr: Ptr(codecvt::base_default as *const ()) },
    Export { name: "?_Getcat@?$codecvt@GDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(codecvt::short_getcat as *const ()) },
    Export { name: "?_Getcat@?$codecvt@_SDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(codecvt::utf16_getcat as *const ()) },
    Export { name: "?_Getcat@?$codecvt@_UDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(codecvt::utf32_getcat as *const ()) },
    Export { name: "?_Init@?$codecvt@DDU_Mbstatet@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(codecvt::invariant_init as *const ()) },
    Export { name: "?_Init@?$codecvt@GDU_Mbstatet@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(codecvt::wide_init as *const ()) },
    Export { name: "?_Init@?$codecvt@_SDU_Mbstatet@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(codecvt::invariant_init as *const ()) },
    Export { name: "?_Init@?$codecvt@_UDU_Mbstatet@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(codecvt::invariant_init as *const ()) },
    Export { name: "?_Init@?$codecvt@_WDU_Mbstatet@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(codecvt::wide_init as *const ()) },
    Export { name: "?do_always_noconv@?$codecvt@DDU_Mbstatet@@@std@@MEBA_NXZ", ptr: Ptr(codecvt::do_true as *const ()) },
    Export { name: "?do_always_noconv@?$codecvt@GDU_Mbstatet@@@std@@MEBA_NXZ", ptr: Ptr(codecvt::do_false as *const ()) },
    Export { name: "?do_always_noconv@?$codecvt@_SDU_Mbstatet@@@std@@MEBA_NXZ", ptr: Ptr(codecvt::do_false as *const ()) },
    Export { name: "?do_always_noconv@?$codecvt@_UDU_Mbstatet@@@std@@MEBA_NXZ", ptr: Ptr(codecvt::do_false as *const ()) },
    Export { name: "?do_always_noconv@?$codecvt@_WDU_Mbstatet@@@std@@MEBA_NXZ", ptr: Ptr(codecvt::do_false as *const ()) },
    Export { name: "?do_always_noconv@codecvt_base@std@@MEBA_NXZ", ptr: Ptr(codecvt::do_false as *const ()) },
    Export { name: "?do_encoding@?$codecvt@GDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(codecvt::wide_encoding as *const ()) },
    Export { name: "?do_encoding@?$codecvt@_SDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(codecvt::do_variable as *const ()) },
    Export { name: "?do_encoding@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(codecvt::utf32_encoding as *const ()) },
    Export { name: "?do_encoding@?$codecvt@_WDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(codecvt::wide_encoding as *const ()) },
    Export { name: "?do_encoding@codecvt_base@std@@MEBAHXZ", ptr: Ptr(codecvt::do_one as *const ()) },
    Export { name: "?do_in@?$codecvt@DDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z", ptr: Ptr(codecvt::char_copy as *const ()) },
    Export { name: "?do_in@?$codecvt@GDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAG3AEAPEAG@Z", ptr: Ptr(codecvt::wide_in as *const ()) },
    Export { name: "?do_in@?$codecvt@_SDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_S3AEAPEA_S@Z", ptr: Ptr(codecvt::utf16_in as *const ()) },
    Export { name: "?do_in@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_U3AEAPEA_U@Z", ptr: Ptr(codecvt::utf32_in as *const ()) },
    Export { name: "?do_in@?$codecvt@_WDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_W3AEAPEA_W@Z", ptr: Ptr(codecvt::wide_in as *const ()) },
    Export { name: "?do_length@?$codecvt@DDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(codecvt::char_length as *const ()) },
    Export { name: "?do_length@?$codecvt@GDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(codecvt::wide_length as *const ()) },
    Export { name: "?do_length@?$codecvt@_SDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(codecvt::utf16_length as *const ()) },
    Export { name: "?do_length@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(codecvt::utf32_length as *const ()) },
    Export { name: "?do_length@?$codecvt@_WDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(codecvt::wide_length as *const ()) },
    Export { name: "?do_max_length@?$codecvt@GDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(codecvt::wide_max as *const ()) },
    Export { name: "?do_max_length@?$codecvt@_SDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(codecvt::utf_max as *const ()) },
    Export { name: "?do_max_length@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(codecvt::utf32_max as *const ()) },
    Export { name: "?do_max_length@?$codecvt@_WDU_Mbstatet@@@std@@MEBAHXZ", ptr: Ptr(codecvt::wide_max as *const ()) },
    Export { name: "?do_max_length@codecvt_base@std@@MEBAHXZ", ptr: Ptr(codecvt::do_one as *const ()) },
    Export { name: "?do_out@?$codecvt@DDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z", ptr: Ptr(codecvt::char_copy as *const ()) },
    Export { name: "?do_out@?$codecvt@GDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEBG1AEAPEBGPEAD3AEAPEAD@Z", ptr: Ptr(codecvt::wide_out as *const ()) },
    Export { name: "?do_out@?$codecvt@_SDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEB_S1AEAPEB_SPEAD3AEAPEAD@Z", ptr: Ptr(codecvt::utf16_out as *const ()) },
    Export { name: "?do_out@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEB_U1AEAPEB_UPEAD3AEAPEAD@Z", ptr: Ptr(codecvt::utf32_out as *const ()) },
    Export { name: "?do_out@?$codecvt@_WDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEB_W1AEAPEB_WPEAD3AEAPEAD@Z", ptr: Ptr(codecvt::wide_out as *const ()) },
    Export { name: "?do_unshift@?$codecvt@DDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(codecvt::do_noconv as *const ()) },
    Export { name: "?do_unshift@?$codecvt@GDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(codecvt::wide_unshift as *const ()) },
    Export { name: "?do_unshift@?$codecvt@_SDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(codecvt::utf16_unshift as *const ()) },
    Export { name: "?do_unshift@?$codecvt@_UDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(codecvt::do_noconv as *const ()) },
    Export { name: "?do_unshift@?$codecvt@_WDU_Mbstatet@@@std@@MEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(codecvt::wide_unshift as *const ()) },
    Export { name: "?encoding@codecvt_base@std@@QEBAHXZ", ptr: Ptr(codecvt::encoding as *const ()) },
    Export { name: "?id@?$codecvt@GDU_Mbstatet@@@std@@2V0locale@2@A", ptr: Ptr(&codecvt::ID_SHORT as *const _ as *const ()) },
    Export { name: "?in@?$codecvt@GDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAG3AEAPEAG@Z", ptr: Ptr(codecvt::codecvt_w_in as *const ()) },
    Export { name: "?in@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_S3AEAPEA_S@Z", ptr: Ptr(codecvt::utf16_input as *const ()) },
    Export { name: "?length@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(codecvt::length as *const ()) },
    Export { name: "?length@?$codecvt@GDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(codecvt::length as *const ()) },
    Export { name: "?length@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(codecvt::length as *const ()) },
    Export { name: "?length@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(codecvt::length as *const ()) },
    Export { name: "?length@?$codecvt@_WDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1_K@Z", ptr: Ptr(codecvt::length as *const ()) },
    Export { name: "?max_length@codecvt_base@std@@QEBAHXZ", ptr: Ptr(codecvt::max_length as *const ()) },
    Export { name: "?out@?$codecvt@GDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBG1AEAPEBGPEAD3AEAPEAD@Z", ptr: Ptr(codecvt::codecvt_w_out as *const ()) },
    Export { name: "?out@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEB_S1AEAPEB_SPEAD3AEAPEAD@Z", ptr: Ptr(codecvt::utf16_output as *const ()) },
    Export { name: "?unshift@?$codecvt@GDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(codecvt::codecvt_unshift as *const ()) },
    Export { name: "?unshift@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(codecvt::codecvt_unshift as *const ()) },
    Export { name: "?unshift@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(codecvt::codecvt_unshift as *const ()) },
    Export { name: "?unshift@?$codecvt@_WDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(codecvt::codecvt_unshift as *const ()) },
    Export { name: "__Wcrtomb_lk", ptr: Ptr(codecvt::wcrtomb as *const ()) },

    // Time parsing facets
    Export { name: "??0?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEAA@PEBD_K@Z", ptr: Ptr(time_get::narrow::ctor_name as *const ()) },
    Export { name: "??0?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(time_get::narrow::ctor_locinfo as *const ()) },
    Export { name: "??0?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(time_get::narrow::ctor_refs as *const ()) },
    Export { name: "??0?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAA@PEBD_K@Z", ptr: Ptr(time_get::wide::ctor_name as *const ()) },
    Export { name: "??0?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(time_get::wide::ctor_locinfo as *const ()) },
    Export { name: "??0?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(time_get::wide::ctor_refs as *const ()) },
    Export { name: "??1?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(time_get::dtor as *const ()) },
    Export { name: "??1?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(time_get::dtor as *const ()) },
    Export { name: "??_7?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@6B@", ptr: Ptr(time_get::narrow::VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@6B@", ptr: Ptr(time_get::wide::VTABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(time_get::narrow::ctor as *const ()) },
    Export { name: "??_F?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(time_get::wide::ctor as *const ()) },
    Export { name: "?_Getcat@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(time_get::char_getcat as *const ()) },
    Export { name: "?_Getcat@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(time_get::wide_getcat as *const ()) },
    Export { name: "?_Getfmt@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@PEBD@Z", ptr: Ptr(time_get::narrow::getfmt as *const ()) },
    Export { name: "?_Getfmt@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@PEBD@Z", ptr: Ptr(time_get::wide::getfmt as *const ()) },
    Export { name: "?_Init@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(time_get::narrow::init as *const ()) },
    Export { name: "?_Init@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(time_get::wide::init as *const ()) },
    Export { name: "?_Tidy@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEAAXXZ", ptr: Ptr(time_get::tidy as *const ()) },
    Export { name: "?_Tidy@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEAAXXZ", ptr: Ptr(time_get::tidy as *const ()) },
    Export { name: "?date_order@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AW4dateorder@time_base@2@XZ", ptr: Ptr(time_get::date_order as *const ()) },
    Export { name: "?date_order@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AW4dateorder@time_base@2@XZ", ptr: Ptr(time_get::date_order as *const ()) },
    Export { name: "?do_date_order@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AW4dateorder@time_base@2@XZ", ptr: Ptr(time_get::do_date_order as *const ()) },
    Export { name: "?do_date_order@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AW4dateorder@time_base@2@XZ", ptr: Ptr(time_get::do_date_order as *const ()) },
    Export { name: "?do_get@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z", ptr: Ptr(time_get::narrow::do_get as *const ()) },
    Export { name: "?do_get@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z", ptr: Ptr(time_get::wide::do_get as *const ()) },
    Export { name: "?do_get_date@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::narrow::do_get_date as *const ()) },
    Export { name: "?do_get_date@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::wide::do_get_date as *const ()) },
    Export { name: "?do_get_monthname@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::narrow::do_get_monthname as *const ()) },
    Export { name: "?do_get_monthname@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::wide::do_get_monthname as *const ()) },
    Export { name: "?do_get_time@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::narrow::do_get_time as *const ()) },
    Export { name: "?do_get_time@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::wide::do_get_time as *const ()) },
    Export { name: "?do_get_weekday@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::narrow::do_get_weekday as *const ()) },
    Export { name: "?do_get_weekday@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::wide::do_get_weekday as *const ()) },
    Export { name: "?do_get_year@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::narrow::do_get_year as *const ()) },
    Export { name: "?do_get_year@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::wide::do_get_year as *const ()) },
    Export { name: "?get@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z", ptr: Ptr(time_get::narrow::get as *const ()) },
    Export { name: "?get@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@PEBD4@Z", ptr: Ptr(time_get::narrow::get_fmt as *const ()) },
    Export { name: "?get@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z", ptr: Ptr(time_get::wide::get as *const ()) },
    Export { name: "?get@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@PEB_W4@Z", ptr: Ptr(time_get::wide::get_fmt as *const ()) },
    Export { name: "?get_date@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::narrow::get_date as *const ()) },
    Export { name: "?get_date@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::wide::get_date as *const ()) },
    Export { name: "?get_monthname@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::narrow::get_monthname as *const ()) },
    Export { name: "?get_monthname@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::wide::get_monthname as *const ()) },
    Export { name: "?get_time@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::narrow::get_time as *const ()) },
    Export { name: "?get_time@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::wide::get_time as *const ()) },
    Export { name: "?get_weekday@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::narrow::get_weekday as *const ()) },
    Export { name: "?get_weekday@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::wide::get_weekday as *const ()) },
    Export { name: "?get_year@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::narrow::get_year as *const ()) },
    Export { name: "?get_year@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::wide::get_year as *const ()) },

    // Numeric extraction facets
    Export { name: "??0?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(num_get::narrow::ctor_locinfo as *const ()) },
    Export { name: "??0?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(num_get::narrow::ctor_refs as *const ()) },
    Export { name: "??0?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(num_get::short::ctor_locinfo as *const ()) },
    Export { name: "??0?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(num_get::short::ctor_refs as *const ()) },
    Export { name: "??0?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(num_get::wide::ctor_locinfo as *const ()) },
    Export { name: "??0?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(num_get::wide::ctor_refs as *const ()) },
    Export { name: "??1?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(facet_dtor as *const ()) },
    Export { name: "??1?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(facet_dtor as *const ()) },
    Export { name: "??1?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(facet_dtor as *const ()) },
    Export { name: "??_7?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@6B@", ptr: Ptr(num_get::narrow::TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@6B@", ptr: Ptr(num_get::short::TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@6B@", ptr: Ptr(num_get::wide::TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(num_get::narrow::ctor as *const ()) },
    Export { name: "??_F?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(num_get::short::ctor as *const ()) },
    Export { name: "??_F?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(num_get::wide::ctor as *const ()) },
    Export { name: "?_Getcat@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(num_get::char_getcat as *const ()) },
    Export { name: "?_Getcat@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(num_get::short_getcat as *const ()) },
    Export { name: "?_Getcat@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(num_get::wide_getcat as *const ()) },
    Export { name: "?_Getffld@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@1AEAVios_base@2@PEAH@Z", ptr: Ptr(num_get::narrow::getffldx as *const ()) },
    Export { name: "?_Getffld@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@1AEAVios_base@2@PEAH@Z", ptr: Ptr(num_get::short::getffldx as *const ()) },
    Export { name: "?_Getffld@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@1AEAVios_base@2@PEAH@Z", ptr: Ptr(num_get::wide::getffldx as *const ()) },
    Export { name: "?_Getffldx@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@1AEAVios_base@2@PEAH@Z", ptr: Ptr(num_get::narrow::getffldx as *const ()) },
    Export { name: "?_Getffldx@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@1AEAVios_base@2@PEAH@Z", ptr: Ptr(num_get::short::getffldx as *const ()) },
    Export { name: "?_Getffldx@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@1AEAVios_base@2@PEAH@Z", ptr: Ptr(num_get::wide::getffldx as *const ()) },
    Export { name: "?_Getifld@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@1HAEBVlocale@2@@Z", ptr: Ptr(num_get::narrow::getifld as *const ()) },
    Export { name: "?_Getifld@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@1HAEBVlocale@2@@Z", ptr: Ptr(num_get::short::getifld as *const ()) },
    Export { name: "?_Getifld@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@1HAEBVlocale@2@@Z", ptr: Ptr(num_get::wide::getifld as *const ()) },
    Export { name: "?_Init@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(numeric::init as *const ()) },
    Export { name: "?_Init@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(numeric::init as *const ()) },
    Export { name: "?_Init@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(numeric::init as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAG@Z", ptr: Ptr(num_get::narrow::do_get::<12> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAI@Z", ptr: Ptr(num_get::narrow::do_get::<11> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z", ptr: Ptr(num_get::narrow::do_get::<10> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAK@Z", ptr: Ptr(num_get::narrow::do_get::<9> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAM@Z", ptr: Ptr(num_get::narrow::do_get::<6> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAN@Z", ptr: Ptr(num_get::narrow::do_get::<5> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAO@Z", ptr: Ptr(num_get::narrow::do_get::<4> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAPEAX@Z", ptr: Ptr(num_get::narrow::do_get::<3> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEA_J@Z", ptr: Ptr(num_get::narrow::do_get::<8> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEA_K@Z", ptr: Ptr(num_get::narrow::do_get::<7> as *const ()) },
    Export { name: "?do_get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEA_N@Z", ptr: Ptr(num_get::narrow::do_get::<13> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAG@Z", ptr: Ptr(num_get::short::do_get::<12> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAI@Z", ptr: Ptr(num_get::short::do_get::<11> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z", ptr: Ptr(num_get::short::do_get::<10> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAK@Z", ptr: Ptr(num_get::short::do_get::<9> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAM@Z", ptr: Ptr(num_get::short::do_get::<6> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAN@Z", ptr: Ptr(num_get::short::do_get::<5> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAO@Z", ptr: Ptr(num_get::short::do_get::<4> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAPEAX@Z", ptr: Ptr(num_get::short::do_get::<3> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEA_J@Z", ptr: Ptr(num_get::short::do_get::<8> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEA_K@Z", ptr: Ptr(num_get::short::do_get::<7> as *const ()) },
    Export { name: "?do_get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEA_N@Z", ptr: Ptr(num_get::short::do_get::<13> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAG@Z", ptr: Ptr(num_get::wide::do_get::<12> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAI@Z", ptr: Ptr(num_get::wide::do_get::<11> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z", ptr: Ptr(num_get::wide::do_get::<10> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAK@Z", ptr: Ptr(num_get::wide::do_get::<9> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAM@Z", ptr: Ptr(num_get::wide::do_get::<6> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAN@Z", ptr: Ptr(num_get::wide::do_get::<5> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAO@Z", ptr: Ptr(num_get::wide::do_get::<4> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAPEAX@Z", ptr: Ptr(num_get::wide::do_get::<3> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEA_J@Z", ptr: Ptr(num_get::wide::do_get::<8> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEA_K@Z", ptr: Ptr(num_get::wide::do_get::<7> as *const ()) },
    Export { name: "?do_get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEA_N@Z", ptr: Ptr(num_get::wide::do_get::<13> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAG@Z", ptr: Ptr(num_get::get::<12> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAI@Z", ptr: Ptr(num_get::get::<11> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z", ptr: Ptr(num_get::get::<10> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAK@Z", ptr: Ptr(num_get::get::<9> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAM@Z", ptr: Ptr(num_get::get::<6> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAN@Z", ptr: Ptr(num_get::get::<5> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAO@Z", ptr: Ptr(num_get::get::<4> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAPEAX@Z", ptr: Ptr(num_get::get::<3> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEA_J@Z", ptr: Ptr(num_get::get::<8> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEA_K@Z", ptr: Ptr(num_get::get::<7> as *const ()) },
    Export { name: "?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEA_N@Z", ptr: Ptr(num_get::get::<13> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAG@Z", ptr: Ptr(num_get::get::<12> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAI@Z", ptr: Ptr(num_get::get::<11> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z", ptr: Ptr(num_get::get::<10> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAK@Z", ptr: Ptr(num_get::get::<9> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAM@Z", ptr: Ptr(num_get::get::<6> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAN@Z", ptr: Ptr(num_get::get::<5> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAO@Z", ptr: Ptr(num_get::get::<4> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEAPEAX@Z", ptr: Ptr(num_get::get::<3> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEA_J@Z", ptr: Ptr(num_get::get::<8> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEA_K@Z", ptr: Ptr(num_get::get::<7> as *const ()) },
    Export { name: "?get@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHAEA_N@Z", ptr: Ptr(num_get::get::<13> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAG@Z", ptr: Ptr(num_get::get::<12> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAI@Z", ptr: Ptr(num_get::get::<11> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z", ptr: Ptr(num_get::get::<10> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAK@Z", ptr: Ptr(num_get::get::<9> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAM@Z", ptr: Ptr(num_get::get::<6> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAN@Z", ptr: Ptr(num_get::get::<5> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAO@Z", ptr: Ptr(num_get::get::<4> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEAPEAX@Z", ptr: Ptr(num_get::get::<3> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEA_J@Z", ptr: Ptr(num_get::get::<8> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEA_K@Z", ptr: Ptr(num_get::get::<7> as *const ()) },
    Export { name: "?get@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@0AEAVios_base@2@AEAHAEA_N@Z", ptr: Ptr(num_get::get::<13> as *const ()) },

    // Input stream operations
    Export { name: "??0?$basic_iostream@DU?$char_traits@D@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(istream::io_char_move as *const ()) },
    Export { name: "??0?$basic_iostream@GU?$char_traits@G@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(istream::io_short_move as *const ()) },
    Export { name: "??0?$basic_iostream@GU?$char_traits@G@std@@@std@@QEAA@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@@Z", ptr: Ptr(istream::io_short_ctor as *const ()) },
    Export { name: "??0?$basic_iostream@_WU?$char_traits@_W@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(istream::io_wide_move as *const ()) },
    Export { name: "??0?$basic_istream@DU?$char_traits@D@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(istream::char_move as *const ()) },
    Export { name: "??0?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N1@Z", ptr: Ptr(istream::char_ctor_init as *const ()) },
    Export { name: "??0?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA@W4_Uninitialized@1@@Z", ptr: Ptr(istream::char_uninitialized as *const ()) },
    Export { name: "??0?$basic_istream@GU?$char_traits@G@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(istream::short_move as *const ()) },
    Export { name: "??0?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@_N1@Z", ptr: Ptr(istream::short_ctor_init as *const ()) },
    Export { name: "??0?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@_N@Z", ptr: Ptr(istream::short_ctor as *const ()) },
    Export { name: "??0?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA@W4_Uninitialized@1@@Z", ptr: Ptr(istream::short_uninitialized as *const ()) },
    Export { name: "??0?$basic_istream@_WU?$char_traits@_W@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(istream::wide_move as *const ()) },
    Export { name: "??0?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@_N1@Z", ptr: Ptr(istream::wide_ctor_init as *const ()) },
    Export { name: "??0?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@_N@Z", ptr: Ptr(istream::wide_ctor as *const ()) },
    Export { name: "??0?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA@W4_Uninitialized@1@@Z", ptr: Ptr(istream::wide_uninitialized as *const ()) },
    Export { name: "??1?$basic_iostream@GU?$char_traits@G@std@@@std@@UEAA@XZ", ptr: Ptr(istream::IO_DTOR as *const ()) },
    Export { name: "??1?$basic_istream@GU?$char_traits@G@std@@@std@@UEAA@XZ", ptr: Ptr(istream::DTOR as *const ()) },
    Export { name: "??1?$basic_istream@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(istream::DTOR as *const ()) },
    Export { name: "??4?$basic_iostream@DU?$char_traits@D@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(istream::io_char_assign as *const ()) },
    Export { name: "??4?$basic_iostream@GU?$char_traits@G@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(istream::io_short_assign as *const ()) },
    Export { name: "??4?$basic_iostream@_WU?$char_traits@_W@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(istream::io_wide_assign as *const ()) },
    Export { name: "??4?$basic_istream@DU?$char_traits@D@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(istream::char_assign as *const ()) },
    Export { name: "??4?$basic_istream@GU?$char_traits@G@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(istream::short_assign as *const ()) },
    Export { name: "??4?$basic_istream@_WU?$char_traits@_W@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(istream::wide_assign as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAF@Z", ptr: Ptr(istream::char_read_short as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAG@Z", ptr: Ptr(istream::char_read_ushort as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAH@Z", ptr: Ptr(istream::char_read_long as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAI@Z", ptr: Ptr(istream::char_read_uint as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAJ@Z", ptr: Ptr(istream::char_read_long as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAK@Z", ptr: Ptr(istream::char_read_ulong as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAM@Z", ptr: Ptr(istream::char_read_float as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAN@Z", ptr: Ptr(istream::char_read_double as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAO@Z", ptr: Ptr(istream::char_read_ldouble as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEAPEAX@Z", ptr: Ptr(istream::char_read_ptr as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEA_J@Z", ptr: Ptr(istream::char_read_int64 as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEA_K@Z", ptr: Ptr(istream::char_read_uint64 as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@AEA_N@Z", ptr: Ptr(istream::char_read_bool as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(istream::read_func as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAV?$basic_ios@DU?$char_traits@D@std@@@1@AEAV21@@Z@Z", ptr: Ptr(istream::read_func_base as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(istream::read_func_base as *const ()) },
    Export { name: "??5?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z", ptr: Ptr(istream::char_read_streambuf as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAF@Z", ptr: Ptr(istream::short_read_short as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAG@Z", ptr: Ptr(istream::short_read_ushort as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAH@Z", ptr: Ptr(istream::short_read_long as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAI@Z", ptr: Ptr(istream::short_read_uint as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAJ@Z", ptr: Ptr(istream::short_read_long as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAK@Z", ptr: Ptr(istream::short_read_ulong as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAM@Z", ptr: Ptr(istream::short_read_float as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAN@Z", ptr: Ptr(istream::short_read_double as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAO@Z", ptr: Ptr(istream::short_read_ldouble as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEAPEAX@Z", ptr: Ptr(istream::short_read_ptr as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEA_J@Z", ptr: Ptr(istream::short_read_int64 as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEA_K@Z", ptr: Ptr(istream::short_read_uint64 as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@AEA_N@Z", ptr: Ptr(istream::short_read_bool as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(istream::read_func as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@P6AAEAV?$basic_ios@GU?$char_traits@G@std@@@1@AEAV21@@Z@Z", ptr: Ptr(istream::read_func_base as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(istream::read_func_base as *const ()) },
    Export { name: "??5?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@@Z", ptr: Ptr(istream::wide_read_streambuf as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAF@Z", ptr: Ptr(istream::wide_read_short as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAG@Z", ptr: Ptr(istream::wide_read_ushort as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAH@Z", ptr: Ptr(istream::wide_read_long as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAI@Z", ptr: Ptr(istream::wide_read_uint as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAJ@Z", ptr: Ptr(istream::wide_read_long as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAK@Z", ptr: Ptr(istream::wide_read_ulong as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAM@Z", ptr: Ptr(istream::wide_read_float as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAN@Z", ptr: Ptr(istream::wide_read_double as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAO@Z", ptr: Ptr(istream::wide_read_ldouble as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEAPEAX@Z", ptr: Ptr(istream::wide_read_ptr as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEA_J@Z", ptr: Ptr(istream::wide_read_int64 as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEA_K@Z", ptr: Ptr(istream::wide_read_uint64 as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@AEA_N@Z", ptr: Ptr(istream::wide_read_bool as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(istream::read_func as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAV?$basic_ios@_WU?$char_traits@_W@std@@@1@AEAV21@@Z@Z", ptr: Ptr(istream::read_func_base as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(istream::read_func_base as *const ()) },
    Export { name: "??5?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@@Z", ptr: Ptr(istream::wide_read_streambuf as *const ()) },
    Export { name: "??_7?$basic_iostream@DU?$char_traits@D@std@@@std@@6B@", ptr: Ptr(istream::IO_CHAR_VTABLE as *const ()) },
    Export { name: "??_7?$basic_iostream@GU?$char_traits@G@std@@@std@@6B@", ptr: Ptr(istream::IO_SHORT_VTABLE as *const ()) },
    Export { name: "??_7?$basic_iostream@_WU?$char_traits@_W@std@@@std@@6B@", ptr: Ptr(istream::IO_WIDE_VTABLE as *const ()) },
    Export { name: "??_7?$basic_istream@DU?$char_traits@D@std@@@std@@6B@", ptr: Ptr(istream::CHAR_VTABLE as *const ()) },
    Export { name: "??_7?$basic_istream@GU?$char_traits@G@std@@@std@@6B@", ptr: Ptr(istream::SHORT_VTABLE as *const ()) },
    Export { name: "??_7?$basic_istream@_WU?$char_traits@_W@std@@@std@@6B@", ptr: Ptr(istream::WIDE_VTABLE as *const ()) },
    Export { name: "??_8?$basic_iostream@DU?$char_traits@D@std@@@std@@7B?$basic_istream@DU?$char_traits@D@std@@@1@@", ptr: Ptr(istream::IO_CHAR_VB1 as *const ()) },
    Export { name: "??_8?$basic_iostream@DU?$char_traits@D@std@@@std@@7B?$basic_ostream@DU?$char_traits@D@std@@@1@@", ptr: Ptr(istream::IO_CHAR_VB2 as *const ()) },
    Export { name: "??_8?$basic_iostream@GU?$char_traits@G@std@@@std@@7B?$basic_istream@GU?$char_traits@G@std@@@1@@", ptr: Ptr(istream::IO_WIDE_VB1 as *const ()) },
    Export { name: "??_8?$basic_iostream@GU?$char_traits@G@std@@@std@@7B?$basic_ostream@GU?$char_traits@G@std@@@1@@", ptr: Ptr(istream::IO_WIDE_VB2 as *const ()) },
    Export { name: "??_8?$basic_iostream@_WU?$char_traits@_W@std@@@std@@7B?$basic_istream@_WU?$char_traits@_W@std@@@1@@", ptr: Ptr(istream::IO_WIDE_VB1 as *const ()) },
    Export { name: "??_8?$basic_iostream@_WU?$char_traits@_W@std@@@std@@7B?$basic_ostream@_WU?$char_traits@_W@std@@@1@@", ptr: Ptr(istream::IO_WIDE_VB2 as *const ()) },
    Export { name: "??_8?$basic_istream@DU?$char_traits@D@std@@@std@@7B@", ptr: Ptr(istream::CHAR_VB as *const ()) },
    Export { name: "??_8?$basic_istream@GU?$char_traits@G@std@@@std@@7B@", ptr: Ptr(istream::SHORT_VB as *const ()) },
    Export { name: "??_8?$basic_istream@_WU?$char_traits@_W@std@@@std@@7B@", ptr: Ptr(istream::WIDE_VB as *const ()) },
    Export { name: "??_D?$basic_iostream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(istream::io_vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_iostream@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(istream::io_vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_iostream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(istream::io_vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(istream::vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(istream::vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(istream::vbase_dtor as *const ()) },
    Export { name: "?_Ipfx@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA_N_N@Z", ptr: Ptr(istream::wide_ipfx as *const ()) },
    Export { name: "?_Ipfx@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA_N_N@Z", ptr: Ptr(istream::wide_ipfx as *const ()) },
    Export { name: "?gcount@?$basic_istream@DU?$char_traits@D@std@@@std@@QEBA_JXZ", ptr: Ptr(istream::gcount as *const ()) },
    Export { name: "?gcount@?$basic_istream@GU?$char_traits@G@std@@@std@@QEBA_JXZ", ptr: Ptr(istream::gcount as *const ()) },
    Export { name: "?gcount@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEBA_JXZ", ptr: Ptr(istream::gcount as *const ()) },
    Export { name: "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@AEAD@Z", ptr: Ptr(istream::char_get_ch as *const ()) },
    Export { name: "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@AEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@@Z", ptr: Ptr(istream::char_get_streambuf as *const ()) },
    Export { name: "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@AEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@D@Z", ptr: Ptr(istream::char_get_streambuf_delim as *const ()) },
    Export { name: "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_J@Z", ptr: Ptr(istream::char_get_str as *const ()) },
    Export { name: "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_JD@Z", ptr: Ptr(istream::char_get_str_delim as *const ()) },
    Export { name: "?get@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(istream::char_get as *const ()) },
    Export { name: "?get@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@AEAG@Z", ptr: Ptr(istream::wide_get_ch as *const ()) },
    Export { name: "?get@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@AEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@@Z", ptr: Ptr(istream::wide_get_streambuf as *const ()) },
    Export { name: "?get@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@AEAV?$basic_streambuf@GU?$char_traits@G@std@@@2@G@Z", ptr: Ptr(istream::wide_get_streambuf_delim as *const ()) },
    Export { name: "?get@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@PEAG_J@Z", ptr: Ptr(istream::wide_get_str as *const ()) },
    Export { name: "?get@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@PEAG_JG@Z", ptr: Ptr(istream::wide_get_str_delim as *const ()) },
    Export { name: "?get@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAGXZ", ptr: Ptr(istream::wide_get as *const ()) },
    Export { name: "?get@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@AEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@@Z", ptr: Ptr(istream::wide_get_streambuf as *const ()) },
    Export { name: "?get@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@AEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@_W@Z", ptr: Ptr(istream::wide_get_streambuf_delim as *const ()) },
    Export { name: "?get@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@AEA_W@Z", ptr: Ptr(istream::wide_get_ch as *const ()) },
    Export { name: "?get@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@PEA_W_J@Z", ptr: Ptr(istream::wide_get_str as *const ()) },
    Export { name: "?get@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@PEA_W_J_W@Z", ptr: Ptr(istream::wide_get_str_delim as *const ()) },
    Export { name: "?get@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAGXZ", ptr: Ptr(istream::wide_get as *const ()) },
    Export { name: "?getline@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_J@Z", ptr: Ptr(istream::char_getline as *const ()) },
    Export { name: "?getline@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_JD@Z", ptr: Ptr(istream::char_getline_delim as *const ()) },
    Export { name: "?getline@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@PEAG_J@Z", ptr: Ptr(istream::wide_getline as *const ()) },
    Export { name: "?getline@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@PEAG_JG@Z", ptr: Ptr(istream::wide_getline_delim as *const ()) },
    Export { name: "?getline@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@PEA_W_J@Z", ptr: Ptr(istream::wide_getline as *const ()) },
    Export { name: "?getline@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@PEA_W_J_W@Z", ptr: Ptr(istream::wide_getline_delim as *const ()) },
    Export { name: "?ignore@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(istream::char_ignore as *const ()) },
    Export { name: "?ignore@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@_JG@Z", ptr: Ptr(istream::wide_ignore as *const ()) },
    Export { name: "?ignore@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@_JG@Z", ptr: Ptr(istream::wide_ignore as *const ()) },
    Export { name: "?ipfx@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA_N_N@Z", ptr: Ptr(istream::char_ipfx as *const ()) },
    Export { name: "?ipfx@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA_N_N@Z", ptr: Ptr(istream::wide_ipfx as *const ()) },
    Export { name: "?ipfx@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA_N_N@Z", ptr: Ptr(istream::wide_ipfx as *const ()) },
    Export { name: "?isfx@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(istream::isfx as *const ()) },
    Export { name: "?isfx@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(istream::isfx as *const ()) },
    Export { name: "?isfx@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(istream::isfx as *const ()) },
    Export { name: "?peek@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(istream::char_peek as *const ()) },
    Export { name: "?peek@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAGXZ", ptr: Ptr(istream::wide_peek as *const ()) },
    Export { name: "?peek@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAGXZ", ptr: Ptr(istream::wide_peek as *const ()) },
    Export { name: "?putback@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@D@Z", ptr: Ptr(istream::char_putback as *const ()) },
    Export { name: "?putback@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@G@Z", ptr: Ptr(istream::wide_putback as *const ()) },
    Export { name: "?putback@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@_W@Z", ptr: Ptr(istream::wide_putback as *const ()) },
    Export { name: "?read@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@PEAG_J@Z", ptr: Ptr(istream::wide_read as *const ()) },
    Export { name: "?read@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@PEA_W_J@Z", ptr: Ptr(istream::wide_read as *const ()) },
    Export { name: "?readsome@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA_JPEAD_J@Z", ptr: Ptr(istream::char_readsome as *const ()) },
    Export { name: "?readsome@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA_JPEAG_J@Z", ptr: Ptr(istream::wide_readsome as *const ()) },
    Export { name: "?readsome@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA_JPEA_W_J@Z", ptr: Ptr(istream::wide_readsome as *const ()) },
    Export { name: "?seekg@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(istream::wide_seekg_pos as *const ()) },
    Export { name: "?seekg@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(istream::wide_seekg as *const ()) },
    Export { name: "?seekg@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(istream::wide_seekg_pos as *const ()) },
    Export { name: "?seekg@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(istream::wide_seekg as *const ()) },
    Export { name: "?swap@?$basic_iostream@GU?$char_traits@G@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(istream::io_wide_swap as *const ()) },
    Export { name: "?swap@?$basic_iostream@_WU?$char_traits@_W@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(istream::io_wide_swap as *const ()) },
    Export { name: "?swap@?$basic_istream@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(istream::char_swap as *const ()) },
    Export { name: "?swap@?$basic_istream@GU?$char_traits@G@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(istream::wide_swap as *const ()) },
    Export { name: "?swap@?$basic_istream@_WU?$char_traits@_W@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(istream::wide_swap as *const ()) },
    Export { name: "?sync@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(istream::char_sync as *const ()) },
    Export { name: "?sync@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAHXZ", ptr: Ptr(istream::wide_sync as *const ()) },
    Export { name: "?sync@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAHXZ", ptr: Ptr(istream::wide_sync as *const ()) },
    Export { name: "?tellg@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(istream::wide_tellg as *const ()) },
    Export { name: "?tellg@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(istream::wide_tellg as *const ()) },
    Export { name: "?unget@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(istream::char_unget as *const ()) },
    Export { name: "?unget@?$basic_istream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(istream::wide_unget as *const ()) },
    Export { name: "?unget@?$basic_istream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(istream::wide_unget as *const ()) },

    // Output stream operations
    Export { name: "??0?$basic_ostream@DU?$char_traits@D@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(ostream::char_move as *const ()) },
    Export { name: "??0?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA@W4_Uninitialized@1@_N@Z", ptr: Ptr(ostream::char_uninitialized as *const ()) },
    Export { name: "??0?$basic_ostream@GU?$char_traits@G@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(ostream::short_move as *const ()) },
    Export { name: "??0?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAA@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@_N@Z", ptr: Ptr(ostream::short_ctor as *const ()) },
    Export { name: "??0?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAA@W4_Uninitialized@1@_N@Z", ptr: Ptr(ostream::short_uninitialized as *const ()) },
    Export { name: "??0?$basic_ostream@_WU?$char_traits@_W@std@@@std@@IEAA@$$QEAV01@@Z", ptr: Ptr(ostream::wide_move as *const ()) },
    Export { name: "??0?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@_N@Z", ptr: Ptr(ostream::wide_ctor as *const ()) },
    Export { name: "??0?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAA@W4_Uninitialized@1@_N@Z", ptr: Ptr(ostream::wide_uninitialized as *const ()) },
    Export { name: "??1?$basic_ostream@GU?$char_traits@G@std@@@std@@UEAA@XZ", ptr: Ptr(ostream::NON_DELETING_DTOR as *const ()) },
    Export { name: "??1?$basic_ostream@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(ostream::NON_DELETING_DTOR as *const ()) },
    Export { name: "??4?$basic_ostream@DU?$char_traits@D@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(ostream::char_assign as *const ()) },
    Export { name: "??4?$basic_ostream@GU?$char_traits@G@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(ostream::wide_assign as *const ()) },
    Export { name: "??4?$basic_ostream@_WU?$char_traits@_W@std@@@std@@IEAAAEAV01@$$QEAV01@@Z", ptr: Ptr(ostream::wide_assign as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@O@Z", ptr: Ptr(ostream::CHAR_LONG_DOUBLE) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAV?$basic_ios@DU?$char_traits@D@std@@@1@AEAV21@@Z@Z", ptr: Ptr(ostream::IOS_MANIP as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z", ptr: Ptr(ostream::char_transfer as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@F@Z", ptr: Ptr(ostream::short_i16 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@G@Z", ptr: Ptr(ostream::short_u16 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@H@Z", ptr: Ptr(ostream::short_i32 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@I@Z", ptr: Ptr(ostream::short_u32 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@J@Z", ptr: Ptr(ostream::short_i32 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@K@Z", ptr: Ptr(ostream::short_u32 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@M@Z", ptr: Ptr(ostream::SHORT_F32) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@N@Z", ptr: Ptr(ostream::SHORT_F64) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@O@Z", ptr: Ptr(ostream::SHORT_LONG_DOUBLE) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(ostream::stream_manip as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@P6AAEAV?$basic_ios@GU?$char_traits@G@std@@@1@AEAV21@@Z@Z", ptr: Ptr(ostream::IOS_MANIP as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(ostream::IOS_MANIP as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@GU?$char_traits@G@std@@@1@@Z", ptr: Ptr(ostream::wide_transfer as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@PEBX@Z", ptr: Ptr(ostream::short_ptr as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@_J@Z", ptr: Ptr(ostream::short_i64 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@_K@Z", ptr: Ptr(ostream::short_u64 as *const ()) },
    Export { name: "??6?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV01@_N@Z", ptr: Ptr(ostream::short_bool as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@F@Z", ptr: Ptr(ostream::wide_i16 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@G@Z", ptr: Ptr(ostream::wide_u16 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@H@Z", ptr: Ptr(ostream::wide_i32 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@J@Z", ptr: Ptr(ostream::wide_i32 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@K@Z", ptr: Ptr(ostream::wide_u32 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@M@Z", ptr: Ptr(ostream::WIDE_F32) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@N@Z", ptr: Ptr(ostream::WIDE_F64) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@O@Z", ptr: Ptr(ostream::WIDE_LONG_DOUBLE) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(ostream::stream_manip as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAV?$basic_ios@_WU?$char_traits@_W@std@@@1@AEAV21@@Z@Z", ptr: Ptr(ostream::IOS_MANIP as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@@Z", ptr: Ptr(ostream::wide_transfer as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@PEBX@Z", ptr: Ptr(ostream::wide_ptr as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@_J@Z", ptr: Ptr(ostream::wide_i64 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@_K@Z", ptr: Ptr(ostream::wide_u64 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@_N@Z", ptr: Ptr(ostream::wide_bool as *const ()) },
    Export { name: "??_7?$basic_ostream@DU?$char_traits@D@std@@@std@@6B@", ptr: Ptr(ostream::CHAR_VTABLE.cast()) },
    Export { name: "??_7?$basic_ostream@GU?$char_traits@G@std@@@std@@6B@", ptr: Ptr(ostream::SHORT_VTABLE.cast()) },
    Export { name: "??_7?$basic_ostream@_WU?$char_traits@_W@std@@@std@@6B@", ptr: Ptr(ostream::WIDE_VTABLE.cast()) },
    Export { name: "??_8?$basic_ostream@DU?$char_traits@D@std@@@std@@7B@", ptr: Ptr(ostream::CHAR_VBTABLE.as_ptr().cast()) },
    Export { name: "??_8?$basic_ostream@GU?$char_traits@G@std@@@std@@7B@", ptr: Ptr(ostream::SHORT_VBTABLE.as_ptr().cast()) },
    Export { name: "??_8?$basic_ostream@_WU?$char_traits@_W@std@@@std@@7B@", ptr: Ptr(ostream::WIDE_VBTABLE.as_ptr().cast()) },
    Export { name: "??_D?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(ostream::vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(ostream::vbase_dtor as *const ()) },
    Export { name: "??_D?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(ostream::vbase_dtor as *const ()) },
    Export { name: "?_Osfx@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(ostream::osfx as *const ()) },
    Export { name: "?flush@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(ostream::flush as *const ()) },
    Export { name: "?opfx@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA_NXZ", ptr: Ptr(ostream::opfx as *const ()) },
    Export { name: "?opfx@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAA_NXZ", ptr: Ptr(ostream::opfx as *const ()) },
    Export { name: "?opfx@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAA_NXZ", ptr: Ptr(ostream::opfx as *const ()) },
    Export { name: "?osfx@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(ostream::osfx as *const ()) },
    Export { name: "?osfx@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAXXZ", ptr: Ptr(ostream::osfx as *const ()) },
    Export { name: "?osfx@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(ostream::osfx as *const ()) },
    Export { name: "?put@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@G@Z", ptr: Ptr(ostream::wide_put as *const ()) },
    Export { name: "?put@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@_W@Z", ptr: Ptr(ostream::wide_put as *const ()) },
    Export { name: "?seekp@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(ostream::seekpos as *const ()) },
    Export { name: "?seekp@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(ostream::seekoff as *const ()) },
    Export { name: "?seekp@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(ostream::seekpos as *const ()) },
    Export { name: "?seekp@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(ostream::seekoff as *const ()) },
    Export { name: "?seekp@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(ostream::seekpos as *const ()) },
    Export { name: "?seekp@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(ostream::seekoff as *const ()) },
    Export { name: "?swap@?$basic_ostream@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(ostream::char_swap as *const ()) },
    Export { name: "?swap@?$basic_ostream@GU?$char_traits@G@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(ostream::wide_swap as *const ()) },
    Export { name: "?swap@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(ostream::wide_swap as *const ()) },
    Export { name: "?tellp@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(ostream::tellp as *const ()) },
    Export { name: "?tellp@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(ostream::tellp as *const ()) },
    Export { name: "?write@?$basic_ostream@GU?$char_traits@G@std@@@std@@QEAAAEAV12@PEBG_J@Z", ptr: Ptr(ostream::wide_write as *const ()) },
    Export { name: "?write@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@PEB_W_J@Z", ptr: Ptr(ostream::wide_write as *const ()) },

    // Numeric output facets
    Export { name: "??0?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(num_put::narrow::ctor_locinfo as *const ()) },
    Export { name: "??0?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(num_put::narrow::ctor_refs as *const ()) },
    Export { name: "??0?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(num_put::short::ctor_locinfo as *const ()) },
    Export { name: "??0?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(num_put::short::ctor_refs as *const ()) },
    Export { name: "??0?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(num_put::wide::ctor_locinfo as *const ()) },
    Export { name: "??0?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(num_put::wide::ctor_refs as *const ()) },
    Export { name: "??1?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(facet_dtor as *const ()) },
    Export { name: "??1?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(facet_dtor as *const ()) },
    Export { name: "??1?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(facet_dtor as *const ()) },
    Export { name: "??_7?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@6B@", ptr: Ptr(num_put::narrow::TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@6B@", ptr: Ptr(num_put::short::TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@6B@", ptr: Ptr(num_put::wide::TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(num_put::narrow::ctor as *const ()) },
    Export { name: "??_F?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(num_put::short::ctor as *const ()) },
    Export { name: "??_F?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(num_put::wide::ctor as *const ()) },
    Export { name: "?_Ffmt@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAPEADPEADDH@Z", ptr: Ptr(num_put::ffmt::<false> as *const ()) },
    Export { name: "?_Ffmt@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAPEADPEADDH@Z", ptr: Ptr(num_put::ffmt::<false> as *const ()) },
    Export { name: "?_Ffmt@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAPEADPEADDH@Z", ptr: Ptr(num_put::ffmt::<false> as *const ()) },
    Export { name: "?_Fput@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBD_K@Z", ptr: Ptr(num_put::fput::<0> as *const ()) },
    Export { name: "?_Fput@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBD_K@Z", ptr: Ptr(num_put::fput::<2> as *const ()) },
    Export { name: "?_Fput@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEBD_K@Z", ptr: Ptr(num_put::fput::<1> as *const ()) },
    Export { name: "?_Getcat@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(num_put::char_getcat as *const ()) },
    Export { name: "?_Getcat@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(num_put::short_getcat as *const ()) },
    Export { name: "?_Getcat@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(num_put::wide_getcat as *const ()) },
    Export { name: "?_Ifmt@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAPEADPEADPEBDH@Z", ptr: Ptr(num_put::ifmt as *const ()) },
    Export { name: "?_Ifmt@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAPEADPEADPEBDH@Z", ptr: Ptr(num_put::ifmt as *const ()) },
    Export { name: "?_Ifmt@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAPEADPEADPEBDH@Z", ptr: Ptr(num_put::ifmt as *const ()) },
    Export { name: "?_Init@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(numeric::init as *const ()) },
    Export { name: "?_Init@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(numeric::init as *const ()) },
    Export { name: "?_Init@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(numeric::init as *const ()) },
    Export { name: "?_Iput@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEAD_K@Z", ptr: Ptr(num_put::narrow::iput as *const ()) },
    Export { name: "?_Iput@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEAD_K@Z", ptr: Ptr(num_put::short::iput as *const ()) },
    Export { name: "?_Iput@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEAD_K@Z", ptr: Ptr(num_put::wide::iput as *const ()) },
    Export { name: "?_Put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@PEBD_K@Z", ptr: Ptr(num_put::put_text::<false> as *const ()) },
    Export { name: "?_Put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@PEBG_K@Z", ptr: Ptr(num_put::put_text::<true> as *const ()) },
    Export { name: "?_Put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@PEB_W_K@Z", ptr: Ptr(num_put::put_text::<true> as *const ()) },
    Export { name: "?_Rep@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@D_K@Z", ptr: Ptr(num_put::rep::<false> as *const ()) },
    Export { name: "?_Rep@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@G_K@Z", ptr: Ptr(num_put::rep::<true> as *const ()) },
    Export { name: "?_Rep@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@_W_K@Z", ptr: Ptr(num_put::rep::<true> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DJ@Z", ptr: Ptr(num_put::narrow::do_put::<9> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DK@Z", ptr: Ptr(num_put::narrow::do_put::<8> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DN@Z", ptr: Ptr(num_put::narrow::do_put::<5> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DO@Z", ptr: Ptr(num_put::narrow::do_put::<4> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBX@Z", ptr: Ptr(num_put::narrow::do_put::<3> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@D_J@Z", ptr: Ptr(num_put::narrow::do_put::<7> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@D_K@Z", ptr: Ptr(num_put::narrow::do_put::<6> as *const ()) },
    Export { name: "?do_put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@D_N@Z", ptr: Ptr(num_put::narrow::do_put::<10> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GJ@Z", ptr: Ptr(num_put::short::do_put::<9> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GK@Z", ptr: Ptr(num_put::short::do_put::<8> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GN@Z", ptr: Ptr(num_put::short::do_put::<5> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GO@Z", ptr: Ptr(num_put::short::do_put::<4> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBX@Z", ptr: Ptr(num_put::short::do_put::<3> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@G_J@Z", ptr: Ptr(num_put::short::do_put::<7> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@G_K@Z", ptr: Ptr(num_put::short::do_put::<6> as *const ()) },
    Export { name: "?do_put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@G_N@Z", ptr: Ptr(num_put::short::do_put::<10> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WJ@Z", ptr: Ptr(num_put::wide::do_put::<9> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WK@Z", ptr: Ptr(num_put::wide::do_put::<8> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WN@Z", ptr: Ptr(num_put::wide::do_put::<5> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WO@Z", ptr: Ptr(num_put::wide::do_put::<4> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEBX@Z", ptr: Ptr(num_put::wide::do_put::<3> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_W_J@Z", ptr: Ptr(num_put::wide::do_put::<7> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_W_K@Z", ptr: Ptr(num_put::wide::do_put::<6> as *const ()) },
    Export { name: "?do_put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@MEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_W_N@Z", ptr: Ptr(num_put::wide::do_put::<10> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DJ@Z", ptr: Ptr(num_put::put::<9> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DK@Z", ptr: Ptr(num_put::put::<8> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DN@Z", ptr: Ptr(num_put::put::<5> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DO@Z", ptr: Ptr(num_put::put::<4> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBX@Z", ptr: Ptr(num_put::put::<3> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@D_J@Z", ptr: Ptr(num_put::put::<7> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@D_K@Z", ptr: Ptr(num_put::put::<6> as *const ()) },
    Export { name: "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@D_N@Z", ptr: Ptr(num_put::put::<10> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GJ@Z", ptr: Ptr(num_put::put::<9> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GK@Z", ptr: Ptr(num_put::put::<8> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GN@Z", ptr: Ptr(num_put::put::<5> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GO@Z", ptr: Ptr(num_put::put::<4> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@GPEBX@Z", ptr: Ptr(num_put::put::<3> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@G_J@Z", ptr: Ptr(num_put::put::<7> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@G_K@Z", ptr: Ptr(num_put::put::<6> as *const ()) },
    Export { name: "?put@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@2@V32@AEAVios_base@2@G_N@Z", ptr: Ptr(num_put::put::<10> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WJ@Z", ptr: Ptr(num_put::put::<9> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WK@Z", ptr: Ptr(num_put::put::<8> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WN@Z", ptr: Ptr(num_put::put::<5> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WO@Z", ptr: Ptr(num_put::put::<4> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_WPEBX@Z", ptr: Ptr(num_put::put::<3> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_W_J@Z", ptr: Ptr(num_put::put::<7> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_W_K@Z", ptr: Ptr(num_put::put::<6> as *const ()) },
    Export { name: "?put@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@2@V32@AEAVios_base@2@_W_N@Z", ptr: Ptr(num_put::put::<10> as *const ()) },

    // File stream opening
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEBGHH@Z", ptr: Ptr(fiopen::wide as *const ()) },

    // Standard stream registration
    Export { name: "?_Addstd@ios_base@std@@SAXPEAV12@@Z", ptr: Ptr(ios::add_std as *const ()) },

    // Additional time parsing and ctype overloads
    Export { name: "??$_Getvals@_W@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@IEAAX_WAEBV_Locinfo@1@@Z", ptr: Ptr(time_get::getvals_wide as *const ()) },
    Export { name: "??$_Getvals@_W@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAAX_WAEBV_Locinfo@1@@Z", ptr: Ptr(time_get::getvals_wide as *const ()) },
    Export { name: "??$_Getvals@_W@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@IEAAX_WAEBV_Locinfo@1@@Z", ptr: Ptr(time_get::getvals_wide as *const ()) },
    Export { name: "??0?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAA@PEBD_K@Z", ptr: Ptr(time_get::short::ctor_name as *const ()) },
    Export { name: "??0?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@AEBV_Locinfo@1@_K@Z", ptr: Ptr(time_get::short::ctor_locinfo as *const ()) },
    Export { name: "??0?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAA@_K@Z", ptr: Ptr(time_get::short::ctor_refs as *const ()) },
    Export { name: "??1?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEAA@XZ", ptr: Ptr(time_get::dtor as *const ()) },
    Export { name: "??_F?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEAAXXZ", ptr: Ptr(time_get::short::ctor as *const ()) },
    Export { name: "?_Getcat@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(time_get::short_getcat as *const ()) },
    Export { name: "?_Getfmt@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@PEBD@Z", ptr: Ptr(time_get::short::getfmt as *const ()) },
    Export { name: "?_Getint@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@0HHAEAHAEBV?$ctype@D@2@@Z", ptr: Ptr(time_get::narrow::getint as *const ()) },
    Export { name: "?_Getint@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@0HHAEAHAEBV?$ctype@G@2@@Z", ptr: Ptr(time_get::short::getint as *const ()) },
    Export { name: "?_Getint@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@2@0HHAEAHAEBV?$ctype@_W@2@@Z", ptr: Ptr(time_get::wide::getint as *const ()) },
    Export { name: "?_Init@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@IEAAXAEBV_Locinfo@2@@Z", ptr: Ptr(time_get::short::init as *const ()) },
    Export { name: "?_Tidy@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEAAXXZ", ptr: Ptr(time_get::tidy as *const ()) },
    Export { name: "?date_order@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AW4dateorder@time_base@2@XZ", ptr: Ptr(time_get::date_order as *const ()) },
    Export { name: "?do_date_order@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AW4dateorder@time_base@2@XZ", ptr: Ptr(time_get::do_date_order as *const ()) },
    Export { name: "?do_get@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z", ptr: Ptr(time_get::short::do_get as *const ()) },
    Export { name: "?do_get_date@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::short::do_get_date as *const ()) },
    Export { name: "?do_get_monthname@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::short::do_get_monthname as *const ()) },
    Export { name: "?do_get_time@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::short::do_get_time as *const ()) },
    Export { name: "?do_get_weekday@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::short::do_get_weekday as *const ()) },
    Export { name: "?do_get_year@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@MEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::short::do_get_year as *const ()) },
    Export { name: "?get@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z", ptr: Ptr(time_get::short::get as *const ()) },
    Export { name: "?get@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@PEBG4@Z", ptr: Ptr(time_get::short::get_fmt as *const ()) },
    Export { name: "?get_date@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::short::get_date as *const ()) },
    Export { name: "?get_monthname@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::short::get_monthname as *const ()) },
    Export { name: "?get_time@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::short::get_time as *const ()) },
    Export { name: "?get_weekday@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::short::get_weekday as *const ()) },
    Export { name: "?get_year@?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@GU?$char_traits@G@std@@@2@V32@0AEAVios_base@2@AEAHPEAUtm@@@Z", ptr: Ptr(time_get::short::get_year as *const ()) },

    // Locale family builders
    Export { name: "?_Makeushloc@_Locimp@locale@std@@CAXAEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(locale::make::make_one::<140, b'G'> as *const ()) },
    Export { name: "?_Makewloc@_Locimp@locale@std@@CAXAEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(locale::make::make_one::<140, b'W'> as *const ()) },
    Export { name: "?_Makexloc@_Locimp@locale@std@@CAXAEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(locale::make::make_one::<140, b'D'> as *const ()) },

    // Standard stream objects and pointer cells
    Export { name: "?_Ptr_cerr@std@@3PEAV?$basic_ostream@DU?$char_traits@D@std@@@1@EA", ptr: Ptr(standard::pointer(140, locale::Kind::Char, 2).cast()) },
    Export { name: "?_Ptr_cin@std@@3PEAV?$basic_istream@DU?$char_traits@D@std@@@1@EA", ptr: Ptr(standard::pointer(140, locale::Kind::Char, 0).cast()) },
    Export { name: "?_Ptr_clog@std@@3PEAV?$basic_ostream@DU?$char_traits@D@std@@@1@EA", ptr: Ptr(standard::pointer(140, locale::Kind::Char, 3).cast()) },
    Export { name: "?_Ptr_cout@std@@3PEAV?$basic_ostream@DU?$char_traits@D@std@@@1@EA", ptr: Ptr(standard::pointer(140, locale::Kind::Char, 1).cast()) },
    Export { name: "?_Ptr_wcerr@std@@3PEAV?$basic_ostream@GU?$char_traits@G@std@@@1@EA", ptr: Ptr(standard::pointer(140, locale::Kind::Short, 2).cast()) },
    Export { name: "?_Ptr_wcerr@std@@3PEAV?$basic_ostream@_WU?$char_traits@_W@std@@@1@EA", ptr: Ptr(standard::pointer(140, locale::Kind::Wide, 2).cast()) },
    Export { name: "?_Ptr_wcin@std@@3PEAV?$basic_istream@GU?$char_traits@G@std@@@1@EA", ptr: Ptr(standard::pointer(140, locale::Kind::Short, 0).cast()) },
    Export { name: "?_Ptr_wcin@std@@3PEAV?$basic_istream@_WU?$char_traits@_W@std@@@1@EA", ptr: Ptr(standard::pointer(140, locale::Kind::Wide, 0).cast()) },
    Export { name: "?_Ptr_wclog@std@@3PEAV?$basic_ostream@GU?$char_traits@G@std@@@1@EA", ptr: Ptr(standard::pointer(140, locale::Kind::Short, 3).cast()) },
    Export { name: "?_Ptr_wclog@std@@3PEAV?$basic_ostream@_WU?$char_traits@_W@std@@@1@EA", ptr: Ptr(standard::pointer(140, locale::Kind::Wide, 3).cast()) },
    Export { name: "?_Ptr_wcout@std@@3PEAV?$basic_ostream@GU?$char_traits@G@std@@@1@EA", ptr: Ptr(standard::pointer(140, locale::Kind::Short, 1).cast()) },
    Export { name: "?_Ptr_wcout@std@@3PEAV?$basic_ostream@_WU?$char_traits@_W@std@@@1@EA", ptr: Ptr(standard::pointer(140, locale::Kind::Wide, 1).cast()) },
    Export { name: "?cin@std@@3V?$basic_istream@DU?$char_traits@D@std@@@1@A", ptr: Ptr(standard::object(140, locale::Kind::Char, 0).cast()) },
    Export { name: "?clog@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A", ptr: Ptr(standard::object(140, locale::Kind::Char, 3).cast()) },
    Export { name: "?wcerr@std@@3V?$basic_ostream@GU?$char_traits@G@std@@@1@A", ptr: Ptr(standard::object(140, locale::Kind::Short, 2).cast()) },
    Export { name: "?wcerr@std@@3V?$basic_ostream@_WU?$char_traits@_W@std@@@1@A", ptr: Ptr(standard::object(140, locale::Kind::Wide, 2).cast()) },
    Export { name: "?wcin@std@@3V?$basic_istream@GU?$char_traits@G@std@@@1@A", ptr: Ptr(standard::object(140, locale::Kind::Short, 0).cast()) },
    Export { name: "?wcin@std@@3V?$basic_istream@_WU?$char_traits@_W@std@@@1@A", ptr: Ptr(standard::object(140, locale::Kind::Wide, 0).cast()) },
    Export { name: "?wclog@std@@3V?$basic_ostream@GU?$char_traits@G@std@@@1@A", ptr: Ptr(standard::object(140, locale::Kind::Short, 3).cast()) },
    Export { name: "?wclog@std@@3V?$basic_ostream@_WU?$char_traits@_W@std@@@1@A", ptr: Ptr(standard::object(140, locale::Kind::Wide, 3).cast()) },
    Export { name: "?wcout@std@@3V?$basic_ostream@GU?$char_traits@G@std@@@1@A", ptr: Ptr(standard::object(140, locale::Kind::Short, 1).cast()) },
    Export { name: "?wcout@std@@3V?$basic_ostream@_WU?$char_traits@_W@std@@@1@A", ptr: Ptr(standard::object(140, locale::Kind::Wide, 1).cast()) },

    // PPL guest stack capture
    Export { name: "?CaptureCallstack@platform@details@Concurrency@@YA_KPEAPEAX_K1@Z", ptr: Ptr(crate::msvcrt::capture::capture_callstack as *const ()) },

    // Locales and facets
    Export { name: "??0?$_Yarn@D@std@@QEAA@AEBV01@@Z", ptr: Ptr(locale::yarn_char_copy as *const ()) },
    Export { name: "??0?$_Yarn@D@std@@QEAA@PEBD@Z", ptr: Ptr(locale::yarn_char_from as *const ()) },
    Export { name: "??0?$_Yarn@D@std@@QEAA@XZ", ptr: Ptr(locale::yarn_char_ctor as *const ()) },
    Export { name: "??0?$_Yarn@G@std@@QEAA@AEBV01@@Z", ptr: Ptr(locale::yarn_wide_copy as *const ()) },
    Export { name: "??0?$_Yarn@G@std@@QEAA@PEBG@Z", ptr: Ptr(locale::yarn_wide_from as *const ()) },
    Export { name: "??0?$_Yarn@G@std@@QEAA@XZ", ptr: Ptr(locale::yarn_wide_ctor as *const ()) },
    Export { name: "??0?$_Yarn@_W@std@@QEAA@AEBV01@@Z", ptr: Ptr(locale::yarn_wide_copy as *const ()) },
    Export { name: "??0?$_Yarn@_W@std@@QEAA@PEB_W@Z", ptr: Ptr(locale::yarn_wide_from as *const ()) },
    Export { name: "??0?$_Yarn@_W@std@@QEAA@XZ", ptr: Ptr(locale::yarn_wide_ctor as *const ()) },
    Export { name: "??0_Facet_base@std@@QEAA@AEBV01@@Z", ptr: Ptr(locale::facet_base::copy::<true> as *const ()) },
    Export { name: "??0_Facet_base@std@@QEAA@XZ", ptr: Ptr(locale::facet_base::ctor::<true> as *const ()) },
    Export { name: "??0_Locimp@locale@std@@AEAA@AEBV012@@Z", ptr: Ptr(locale::locimp_copy as *const ()) },
    Export { name: "??0_Locimp@locale@std@@AEAA@_N@Z", ptr: Ptr(locale::locimp_ctor as *const ()) },
    Export { name: "??0_Timevec@std@@QEAA@AEBV01@@Z", ptr: Ptr(locale::timevec_copy as *const ()) },
    Export { name: "??0_Timevec@std@@QEAA@PEAX@Z", ptr: Ptr(locale::timevec_from as *const ()) },
    Export { name: "??0id@locale@std@@QEAA@_K@Z", ptr: Ptr(locale::id_from as *const ()) },
    Export { name: "??1?$_Yarn@D@std@@QEAA@XZ", ptr: Ptr(locale::yarn_tidy as *const ()) },
    Export { name: "??1?$_Yarn@G@std@@QEAA@XZ", ptr: Ptr(locale::yarn_tidy as *const ()) },
    Export { name: "??1?$_Yarn@_W@std@@QEAA@XZ", ptr: Ptr(locale::yarn_tidy as *const ()) },
    Export { name: "??1_Facet_base@std@@UEAA@XZ", ptr: Ptr(locale::facet_base::destroy as *const ()) },
    Export { name: "??1_Locimp@locale@std@@MEAA@XZ", ptr: Ptr(locale::locimp_destroy as *const ()) },
    Export { name: "??1_Timevec@std@@QEAA@XZ", ptr: Ptr(locale::timevec_dtor as *const ()) },
    Export { name: "??4?$_Yarn@D@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(locale::yarn_char_assign as *const ()) },
    Export { name: "??4?$_Yarn@G@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(locale::yarn_wide_assign as *const ()) },
    Export { name: "??4?$_Yarn@G@std@@QEAAAEAV01@PEBG@Z", ptr: Ptr(locale::yarn_wide_set as *const ()) },
    Export { name: "??4?$_Yarn@_W@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(locale::yarn_wide_assign as *const ()) },
    Export { name: "??4?$_Yarn@_W@std@@QEAAAEAV01@PEB_W@Z", ptr: Ptr(locale::yarn_wide_set as *const ()) },
    Export { name: "??4_Facet_base@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(locale::facet_base::assign as *const ()) },
    Export { name: "??4_Timevec@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(locale::timevec_assign as *const ()) },
    Export { name: "??_7_Facet_base@std@@6B@", ptr: Ptr(locale::facet_base::VC14.slots.as_ptr() as *const ()) },
    Export { name: "??_7_Locimp@locale@std@@6B@", ptr: Ptr(locale::LOCIMP_TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_7facet@locale@std@@6B@", ptr: Ptr(locale::FACET_TABLE.slots.as_ptr() as *const ()) },
    Export { name: "??_F_Locinfo@std@@QEAAXXZ", ptr: Ptr(locale::locinfo_default as *const ()) },
    Export { name: "??_F_Timevec@std@@QEAAXXZ", ptr: Ptr(locale::timevec_ctor as *const ()) },
    Export { name: "??_Ffacet@locale@std@@QEAAXXZ", ptr: Ptr(locale::facet_default as *const ()) },
    Export { name: "??_Fid@locale@std@@QEAAXXZ", ptr: Ptr(locale::id_default as *const ()) },
    Export { name: "?_Addcats@_Locinfo@std@@QEAAAEAV12@HPEBD@Z", ptr: Ptr(locale::locinfo_addcats as *const ()) },
    Export { name: "?_C_str@?$_Yarn@D@std@@QEBAPEBDXZ", ptr: Ptr(locale::yarn_char_str as *const ()) },
    Export { name: "?_C_str@?$_Yarn@G@std@@QEBAPEBGXZ", ptr: Ptr(locale::yarn_wide_str as *const ()) },
    Export { name: "?_C_str@?$_Yarn@_W@std@@QEBAPEB_WXZ", ptr: Ptr(locale::yarn_wide_str as *const ()) },
    Export { name: "?_Clocptr@_Locimp@locale@std@@0PEAV123@EA", ptr: Ptr(&locale::CLASSIC.imp as *const _ as *const ()) },
    Export { name: "?_Empty@?$_Yarn@D@std@@QEBA_NXZ", ptr: Ptr(locale::yarn_empty as *const ()) },
    Export { name: "?_Empty@?$_Yarn@G@std@@QEBA_NXZ", ptr: Ptr(locale::yarn_empty as *const ()) },
    Export { name: "?_Empty@?$_Yarn@_W@std@@QEBA_NXZ", ptr: Ptr(locale::yarn_empty as *const ()) },
    Export { name: "?_Getcat@facet@locale@std@@SA_KPEAPEBV123@PEBV23@@Z", ptr: Ptr(locale::facet_getcat as *const ()) },
    Export { name: "?_Getctype@_Locinfo@std@@QEBA?AU_Ctypevec@@XZ", ptr: Ptr(locale::locinfo_getctype as *const ()) },
    Export { name: "?_Getdateorder@_Locinfo@std@@QEBAHXZ", ptr: Ptr(locale::locinfo_dateorder as *const ()) },
    Export { name: "?_Getdays@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(locale::locinfo_days as *const ()) },
    Export { name: "?_Getmonths@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(locale::locinfo_months as *const ()) },
    Export { name: "?_Getptr@_Timevec@std@@QEBAPEAXXZ", ptr: Ptr(locale::timevec_get as *const ()) },
    Export { name: "?_Gettnames@_Locinfo@std@@QEBA?AV_Timevec@2@XZ", ptr: Ptr(locale::locinfo_tnames as *const ()) },
    Export { name: "?_Locimp_ctor@_Locimp@locale@std@@CAXPEAV123@AEBV123@@Z", ptr: Ptr(locale::locimp_copy as *const ()) },
    Export { name: "?_Locimp_dtor@_Locimp@locale@std@@CAXPEAV123@@Z", ptr: Ptr(locale::locimp_destroy as *const ()) },
    Export { name: "?_Locinfo_Addcats@_Locinfo@std@@SAAEAV12@PEAV12@HPEBD@Z", ptr: Ptr(locale::locinfo_addcats as *const ()) },
    Export { name: "?_Locinfo_ctor@_Locinfo@std@@SAXPEAV12@HPEBD@Z", ptr: Ptr(locale::locinfo_from_category as *const ()) },
    Export { name: "?_Locinfo_ctor@_Locinfo@std@@SAXPEAV12@PEBD@Z", ptr: Ptr(locale::locinfo_from as *const ()) },
    Export { name: "?_Locinfo_dtor@_Locinfo@std@@SAXPEAV12@@Z", ptr: Ptr(locale::locinfo_destroy as *const ()) },
    Export { name: "?_Setgloballocale@locale@std@@CAXPEAX@Z", ptr: Ptr(locale::set_global as *const ()) },
    Export { name: "?_Tidy@?$_Yarn@D@std@@AEAAXXZ", ptr: Ptr(locale::yarn_tidy as *const ()) },
    Export { name: "?_Tidy@?$_Yarn@G@std@@AEAAXXZ", ptr: Ptr(locale::yarn_tidy as *const ()) },
    Export { name: "?_Tidy@?$_Yarn@_W@std@@AEAAXXZ", ptr: Ptr(locale::yarn_tidy as *const ()) },
    Export { name: "?_W_Gettnames@_Locinfo@std@@QEBA?AV_Timevec@2@XZ", ptr: Ptr(locale::locinfo_wtnames as *const ()) },
    Export { name: "?c_str@?$_Yarn@G@std@@QEBAPEBGXZ", ptr: Ptr(locale::yarn_wide_str as *const ()) },
    Export { name: "?c_str@?$_Yarn@_W@std@@QEBAPEB_WXZ", ptr: Ptr(locale::yarn_wide_str as *const ()) },
    Export { name: "?classic@locale@std@@SAAEBV12@XZ", ptr: Ptr(locale::locale_classic as *const ()) },
    Export { name: "?empty@?$_Yarn@D@std@@QEBA_NXZ", ptr: Ptr(locale::yarn_empty as *const ()) },
    Export { name: "?empty@?$_Yarn@G@std@@QEBA_NXZ", ptr: Ptr(locale::yarn_empty as *const ()) },
    Export { name: "?empty@?$_Yarn@_W@std@@QEBA_NXZ", ptr: Ptr(locale::yarn_empty as *const ()) },
    Export { name: "?empty@locale@std@@SA?AV12@XZ", ptr: Ptr(locale::locale_empty as *const ()) },
    Export { name: "?global@locale@std@@SA?AV12@AEBV12@@Z", ptr: Ptr(locale::locale_global as *const ()) },
    Export { name: "?id@?$collate@G@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_COLLATE_G as *const _ as *const ()) },
    Export { name: "?id@?$collate@_W@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_COLLATE_W as *const _ as *const ()) },
    Export { name: "?id@?$ctype@G@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_CTYPE_G as *const _ as *const ()) },
    Export { name: "?id@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_NUM_GET_D as *const _ as *const ()) },
    Export { name: "?id@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_NUM_GET_G as *const _ as *const ()) },
    Export { name: "?id@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_NUM_GET_W as *const _ as *const ()) },
    Export { name: "?id@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_NUM_PUT_D as *const _ as *const ()) },
    Export { name: "?id@?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_NUM_PUT_G as *const _ as *const ()) },
    Export { name: "?id@?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_NUM_PUT_W as *const _ as *const ()) },
    Export { name: "?id@?$numpunct@G@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_NUMPUNCT_G as *const _ as *const ()) },
    Export { name: "?id@?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_TIME_GET_D as *const _ as *const ()) },
    Export { name: "?id@?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_TIME_GET_W as *const _ as *const ()) },
    Export { name: "?id@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_TIME_PUT_G as *const _ as *const ()) },
    Export { name: "?id@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&locale::ID_TIME_PUT_W as *const _ as *const ()) },

    // Allocation, iterator and runtime support
    Export { name: "?_Winerror_message@std@@YAKKPEADK@Z", ptr: Ptr(support::winerror_message as *const ()) },
    Export { name: "?set_new_handler@std@@YAP6AXXZP6AXXZ@Z", ptr: Ptr(support::set_new_handler::<140> as *const ()) },

    // Filesystem helpers
    Export { name: "_Stat", ptr: Ptr(filesystem::stat::<u16, false> as *const ()) },
    Export { name: "_Lstat", ptr: Ptr(filesystem::stat::<u16, false> as *const ()) },
    Export { name: "_Current_get", ptr: Ptr(filesystem::current_get as *const ()) },
    Export { name: "_Current_set", ptr: Ptr(filesystem::current_set::<u16> as *const ()) },
    Export { name: "_Temp_get", ptr: Ptr(filesystem::temp_get as *const ()) },
    Export { name: "_File_size", ptr: Ptr(filesystem::file_size::<u16, false> as *const ()) },
    Export { name: "_Make_dir", ptr: Ptr(filesystem::make_dir::<u16> as *const ()) },
    Export { name: "_Remove_dir", ptr: Ptr(filesystem::remove_dir::<u16> as *const ()) },
    Export { name: "_Unlink", ptr: Ptr(filesystem::unlink::<u16> as *const ()) },
    Export { name: "_Rename", ptr: Ptr(filesystem::rename::<u16> as *const ()) },
    Export { name: "_Copy_file", ptr: Ptr(filesystem::copy_file as *const ()) },
    Export { name: "_Resize", ptr: Ptr(filesystem::resize as *const ()) },
    Export { name: "_Last_write_time", ptr: Ptr(filesystem::last_write_time::<u16, false> as *const ()) },
    Export { name: "_Set_last_write_time", ptr: Ptr(filesystem::set_last_write_time as *const ()) },
    Export { name: "_Equivalent", ptr: Ptr(filesystem::equivalent::<u16, false> as *const ()) },
    Export { name: "_Link", ptr: Ptr(filesystem::link::<u16> as *const ()) },
    Export { name: "_Symlink", ptr: Ptr(filesystem::symlink::<u16> as *const ()) },
    Export { name: "_Open_dir", ptr: Ptr(filesystem::open_dir::<u16, false> as *const ()) },
    Export { name: "_Read_dir", ptr: Ptr(filesystem::read_dir::<u16, false> as *const ()) },
    Export { name: "_Close_dir", ptr: Ptr(filesystem::close_dir as *const ()) },

    // Desktop task context operations
    Export { name: "?_Assign@_ContextCallback@details@Concurrency@@AEAAXPEAX@Z", ptr: Ptr(desktop_assign_context as *const ()) },
    Export { name: "?_IsNonBlockingThread@_Task_impl_base@details@Concurrency@@SA_NXZ", ptr: Ptr(is_current_origin_sta as *const ()) },

    // Linear congruential arithmetic
    Export { name: "?_MP_Add@std@@YAXQEA_K_K@Z", ptr: Ptr(multprec::add as *const ()) },
    Export { name: "?_MP_Get@std@@YA_KQEA_K@Z", ptr: Ptr(multprec::get as *const ()) },
    Export { name: "?_MP_Mul@std@@YAXQEA_K_K1@Z", ptr: Ptr(multprec::mul as *const ()) },
    Export { name: "?_MP_Rem@std@@YAXQEA_K_K@Z", ptr: Ptr(multprec::rem::<140> as *const ()) },

    // MSVC binary64 long double and scaled conversions
    Export { name: "_LExp", ptr: Ptr(crate::bridge_entry!(mpw_exp)) },
    Export { name: "_WStod", ptr: Ptr(wide_parse::wstod as *const ()) },
    Export { name: "_WStodx", ptr: Ptr(wide_parse::wstodx as *const ()) },
    Export { name: "_WStof", ptr: Ptr(wide_parse::wstof as *const ()) },
    Export { name: "_WStofx", ptr: Ptr(wide_parse::wstofx as *const ()) },
    Export { name: "_WStold", ptr: Ptr(wide_parse::wstod as *const ()) },
    Export { name: "_WStoldx", ptr: Ptr(wide_parse::wstodx as *const ()) },

    // SRW desktop compatibility and recursive critical sections
    Export { name: "_Mtx_timedlock", ptr: Ptr(desktop::timed_lock as *const ()) },
    Export { name: "_Mtxinit", ptr: Ptr(desktop::init_recursive as *const ()) },
    Export { name: "_Mtxdst", ptr: Ptr(crate::sync::DeleteCriticalSection as *const ()) },
    Export { name: "_Mtxlock", ptr: Ptr(crate::sync::EnterCriticalSection as *const ()) },
    Export { name: "_Mtxunlock", ptr: Ptr(crate::sync::LeaveCriticalSection as *const ()) },
    Export { name: "__set_stl_sync_api_mode", ptr: Ptr(desktop::set_sync_api_mode as *const ()) },
    Export { name: "_Thrd_exit", ptr: Ptr(desktop::thread_exit as *const ()) },
    Export { name: "_Thrd_abort", ptr: Ptr(desktop::thread_abort as *const ()) },

    // Desktop STL OS wrappers (Microsoft STL stl/src/winapisupp.cpp)
    Export { name: "__crtCreateSymbolicLinkW", ptr: Ptr(crate::kernel32::file::CreateSymbolicLinkW as *const ()) },
    Export { name: "__crtGetFileInformationByHandleEx", ptr: Ptr(crate::kernel32::file::GetFileInformationByHandleEx as *const ()) },
    Export { name: "__crtSetFileInformationByHandle", ptr: Ptr(crate::kernel32::file::SetFileInformationByHandle as *const ()) },
    Export { name: "__crtGetSystemTimePreciseAsFileTime", ptr: Ptr(crate::kernel32::time::GetSystemTimePreciseAsFileTime as *const ()) },
    Export { name: "__crtInitOnceExecuteOnce", ptr: Ptr(crate::sync::InitOnceExecuteOnce as *const ()) },
    Export { name: "__crtIsPackagedApp", ptr: Ptr(desktop::is_packaged_app as *const ()) },

    // Desktop NLS wrappers (Microsoft STL stl/src/winapinls.cpp)
    Export { name: "__crtCompareStringEx", ptr: Ptr(crate::msvcrt::systime::__crtCompareStringEx as *const ()) },
    Export { name: "__crtLCMapStringEx", ptr: Ptr(crate::msvcrt::systime::__crtLCMapStringEx as *const ()) },
    Export { name: "__crtGetLocaleInfoEx", ptr: Ptr(crate::kernel32::string::GetLocaleInfoEx as *const ()) },

    // STL initialization, private wrapup and critical sections
    Export { name: "?_Atexit@@YAXP6AXXZ@Z", ptr: Ptr(legacy::startup::atexit::<140> as *const ()) },

    // Numeric alphabets, stream initialization and time facets
    Export { name: "??0_UShinit@std@@QEAA@XZ", ptr: Ptr(ios::ushort_ctor::<140> as *const ()) },
    Export { name: "??0time_base@std@@QEAA@_K@Z", ptr: Ptr(time_get::base::ctor::<140> as *const ()) },
    Export { name: "??1_UShinit@std@@QEAA@XZ", ptr: Ptr(ios::ushort_dtor::<140> as *const ()) },
    Export { name: "??1time_base@std@@UEAA@XZ", ptr: Ptr(time_get::base::dtor::<140> as *const ()) },
    Export { name: "??4?$_Iosb@H@std@@QAEAAV01@$$QAV01@@Z", ptr: Ptr(ios::init_assign as *const ()) },
    Export { name: "??4?$_Iosb@H@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(ios::init_assign as *const ()) },
    Export { name: "??4_Crt_new_delete@std@@QEAAAEAU01@$$QEAU01@@Z", ptr: Ptr(ios::init_assign as *const ()) },
    Export { name: "??4_Crt_new_delete@std@@QEAAAEAU01@AEBU01@@Z", ptr: Ptr(ios::init_assign as *const ()) },
    Export { name: "??4_Init_locks@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(ios::init_assign as *const ()) },
    Export { name: "??4_UShinit@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(ios::init_assign as *const ()) },
    Export { name: "??_Ftime_base@std@@QEAAXXZ", ptr: Ptr(time_get::base::init::<140> as *const ()) },
    Export { name: "?_Src@?1??_Getffld@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@3@1AEAVios_base@3@PEAH@Z@4QBDB", ptr: Ptr(num_get::DEC_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getffld@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@3@1AEAVios_base@3@PEAH@Z@4QBDB", ptr: Ptr(num_get::DEC_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getffld@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@3@1AEAVios_base@3@PEAH@Z@4QBDB", ptr: Ptr(num_get::DEC_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getffldx@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@3@1AEAVios_base@3@PEAH@Z@4QBDB", ptr: Ptr(num_get::HEX_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getffldx@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@3@1AEAVios_base@3@PEAH@Z@4QBDB", ptr: Ptr(num_get::HEX_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getffldx@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@3@1AEAVios_base@3@PEAH@Z@4QBDB", ptr: Ptr(num_get::HEX_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getifld@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@3@1HAEBVlocale@3@@Z@4QBDB", ptr: Ptr(num_get::INT_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getifld@?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@GU?$char_traits@G@std@@@3@1HAEBVlocale@3@@Z@4QBDB", ptr: Ptr(num_get::INT_SOURCE.as_ptr() as *const ()) },
    Export { name: "?_Src@?1??_Getifld@?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@3@1HAEBVlocale@3@@Z@4QBDB", ptr: Ptr(num_get::INT_SOURCE.as_ptr() as *const ()) },

    // CRT conversions, diagnostics and experimental filesystem
    Export { name: "?_Rng_abort@std@@YAXPEBD@Z", ptr: Ptr(support::diagnostic_abort::<140> as *const ()) },
    Export { name: "_Chmod", ptr: Ptr(filesystem::chmod as *const ()) },
    Export { name: "_Hard_links", ptr: Ptr(filesystem::hard_links as *const ()) },
    Export { name: "_Statvfs", ptr: Ptr(filesystem::space as *const ()) },
    Export { name: "_Symlink_get", ptr: Ptr(filesystem::symlink_get as *const ()) },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[inline]
    unsafe fn stream_ios_w(stream: *mut u8) -> *mut BasicIosW {
        stream_ios(stream) as *mut BasicIosW
    }


    #[test]
    fn numeric_exports_preserve_win32_long_width_and_errno() {
        use crate::ucrt::errno;
        let old = errno::get();
        unsafe {
            let stolx: unsafe extern "win64" fn(*const u8, *mut *mut u8, i32, *mut i32) -> i32 =
                std::mem::transmute(shared_export("_Stolx"));
            let stoulx: unsafe extern "win64" fn(*const u8, *mut *mut u8, i32, *mut i32) -> u32 =
                std::mem::transmute(shared_export("_Stoulx"));
            let stoullx: unsafe extern "win64" fn(*const u8, *mut *mut u8, i32, *mut i32) -> u64 =
                std::mem::transmute(shared_export("_Stoullx"));
            let mut out = [0xa5u8; 15];
            let end = out.as_mut_ptr().add(1).cast::<*mut u8>();
            let status = out.as_mut_ptr().add(10).cast::<i32>();
            let text = b"2147483648tail\0".as_ptr();
            errno::set(17);
            assert_eq!(stolx(text, end, 10, status), i32::MIN);
            assert_eq!(end.read_unaligned().cast_const(), text.add(10));
            assert_eq!(status.read_unaligned(), errno::ERANGE);
            assert_eq!(errno::get(), 17);
            assert_eq!(
                stoulx(b"-0xFF\0".as_ptr(), end, 0, status),
                0u32.wrapping_sub(255)
            );
            assert_eq!(status.read_unaligned(), 0);
            assert_eq!(errno::get(), 17);
            assert_eq!(stoulx(b"4294967297\0".as_ptr(), end, 10, status), 1);
            assert_eq!(status.read_unaligned(), errno::ERANGE);
            assert_eq!(errno::get(), 17);
            assert_eq!(
                stoullx(b"18446744073709551616\0".as_ptr(), end, 10, status),
                u64::MAX
            );
            assert_eq!(status.read_unaligned(), errno::ERANGE);
            assert_eq!(errno::get(), errno::ERANGE);
            assert_eq!(shared_export("_Stodx"), crate::bridge_entry!(mpw_stodx));
            let value = mpw_stodx(b"2.5tail\0".as_ptr(), end, -1, status);
            assert!((value - 0.25).abs() < 1e-12);
            assert_eq!(status.read_unaligned(), 0);
            assert_eq!(errno::get(), errno::ERANGE);
            let inf = mpw_stodx(b"inf\0".as_ptr(), end, 0, status);
            assert!(inf.is_infinite());
            assert_eq!(status.read_unaligned(), 0);
            let huge = mpw_stodx(b"2e999\0".as_ptr(), end, 0, status);
            assert!(huge.is_infinite());
            assert_eq!(status.read_unaligned(), errno::ERANGE);
            assert_eq!((out[0], out[9], out[14]), (0xa5, 0xa5, 0xa5));
        }
        errno::set(old);
    }

    #[test]
    fn numeric_classification_and_extended_precision_exports() {
        unsafe {
            let classify: unsafe extern "win64" fn(*const f64) -> i16 =
                std::mem::transmute(shared_export("_LDtest"));
            let classify_f: unsafe extern "win64" fn(*const f32) -> i16 =
                std::mem::transmute(shared_export("_FDtest"));
            for (name, class) in [
                ("_Denorm", -2),
                ("_Hugeval", 1),
                ("_LInf", 1),
                ("_Nan", 2),
                ("_LSnan", 2),
            ] {
                assert_eq!(classify(shared_export(name).cast()), class);
            }
            assert_eq!(classify_f(shared_export("_FDenorm").cast()), -2);
            assert_eq!(classify_f(shared_export("_FInf").cast()), 1);
            assert_eq!(classify_f(shared_export("_FSnan").cast()), 2);
            assert_eq!(classify(&-0.0), 0);
            assert_eq!(classify(&-1.0), -1);
            assert_eq!(shared_export("_Exp"), crate::bridge_entry!(mpw_exp));
            let mut x = 0.5f64;
            assert_eq!(mpw_exp(&mut x, f64::MAX, -2), -1);
            assert!((x / f64::MAX - 0.5f64.exp() / 4.0).abs() < 1e-14);
            let lgamma: unsafe extern "win64" fn(f64) -> f64 =
                std::mem::transmute(shared_export("?_XLgamma@std@@YAOO@Z"));
            assert!((lgamma(5.0) - 24f64.ln()).abs() < 1e-13);
            assert!(lgamma(-0.5).is_nan());
            assert_eq!(
                shared_export("?_BADOFF@std@@3_JB")
                    .cast::<i64>()
                    .read_unaligned(),
                -1
            );
        }
    }

    #[test]
    fn locale_snapshots_and_explicit_character_ranges_handle_odd_addresses() {
        use crate::misc::msvcp_win::Ctypevec;
        unsafe {
            let get: unsafe extern "win64" fn(*mut Ctypevec) -> *mut Ctypevec =
                std::mem::transmute(shared_export("_Getctype"));
            let classify: unsafe extern "win64" fn(
                *const u16,
                *const u16,
                *mut i16,
                *const c_void,
            ) -> *const u16 = std::mem::transmute(shared_export("_Getwctypes"));
            let xfrm: unsafe extern "win64" fn(
                *mut u16,
                *mut u16,
                *const u16,
                *const u16,
                *const c_void,
            ) -> usize = std::mem::transmute(shared_export("_Wcsxfrm"));
            let mut slot = [0x73u8; 34];
            let out = slot.as_mut_ptr().add(1).cast::<Ctypevec>();
            assert_eq!(get(out), out);
            let data = out.read_unaligned();
            assert_eq!(data.delfl, 1);
            assert!(!data.table.is_null());
            assert_ne!(
                data.table,
                crate::ucrt::string::__pctype_func().cast::<i16>() as *const i16
            );
            assert_ne!(data.table.add(b'A' as usize).read_unaligned() & 1, 0);
            crate::ucrt::heap::free(data.table.cast_mut().cast());
            crate::ucrt::heap::free(data.locale_name.cast());
            assert_eq!((slot[0], slot[33]), (0x73, 0x73));
            let mut input = [0u8; 8];
            let mut output = [0xA5u8; 8];
            let first = input.as_mut_ptr().add(1).cast::<u16>();
            let masks = output.as_mut_ptr().add(1).cast::<i16>();
            first.write_unaligned(0x03a9);
            first.add(1).write_unaligned(b'4' as u16);
            first.add(2).write_unaligned(b' ' as u16);
            assert_eq!(
                classify(first, first.add(3), masks, std::ptr::null()),
                first.add(3).cast_const()
            );
            assert_ne!(masks.read_unaligned() & 0x101, 0);
            assert_ne!(masks.add(1).read_unaligned() & 4, 0);
            assert_ne!(masks.add(2).read_unaligned() & 8, 0);
            let coll = Collvec {
                page: 0,
                _pad: 0,
                locale_name: std::ptr::null_mut(),
            };
            let key = masks.cast::<u16>();
            let saved = output;
            assert_eq!(
                xfrm(
                    key,
                    key.add(2),
                    first,
                    first.add(3),
                    std::ptr::from_ref(&coll).cast()
                ),
                3
            );
            assert_eq!(output, saved);
            assert_eq!(
                xfrm(
                    key,
                    key.add(3),
                    first,
                    first.add(3),
                    std::ptr::from_ref(&coll).cast()
                ),
                3
            );
            assert_eq!(&output[1..7], &input[1..7]);
            assert_eq!((output[0], output[7]), (0xa5, 0xa5));
            let to_byte: unsafe extern "win64" fn(*const u16, *mut u8) -> i32 =
                std::mem::transmute(shared_export("_To_byte"));
            let to_wide: unsafe extern "win64" fn(*const u8, *mut u16) -> i32 =
                std::mem::transmute(shared_export("_To_wide"));
            let mut wide = [0xa5u8; 522];
            let mut bytes = [0xa5u8; 262];
            let w = wide.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(to_wide(b"foo\0".as_ptr(), w), 4);
            assert_eq!(to_byte(w, bytes.as_mut_ptr().add(1)), 4);
            assert_eq!(&bytes[..6], b"\xa5foo\0\xa5");
            assert_eq!(to_wide(std::ptr::null(), w), 0);
        }
    }

    #[test]
    fn crt_synchronization_delegates_keep_kernel_handles_and_fifth_argument() {
        use crate::kernel32::threads::{ReleaseSemaphore, WaitForSingleObjectEx};
        let resolve = |name| EXTRA_EXPORTS.iter().find(|e| e.name == name).unwrap().ptr.0;
        unsafe {
            let event: unsafe extern "win64" fn(*mut c_void, *const u16, u32, u32) -> *mut c_void =
                std::mem::transmute(resolve("__crtCreateEventExW"));
            let semaphore: unsafe extern "win64" fn(
                *mut c_void,
                i32,
                i32,
                *const u16,
                u32,
                u32,
            ) -> *mut c_void = std::mem::transmute(resolve("__crtCreateSemaphoreExW"));
            let handle = event(std::ptr::null_mut(), std::ptr::null(), 2, 0x1f0003);
            assert!(!handle.is_null());
            assert_eq!(WaitForSingleObjectEx(handle, 0, 0), 0);
            assert_eq!(WaitForSingleObjectEx(handle, 0, 0), 258);
            assert_eq!(CloseHandle(handle), 1);
            let handle = semaphore(std::ptr::null_mut(), 1, 2, std::ptr::null(), 0, 0x1f0003);
            assert!(!handle.is_null());
            assert_eq!(WaitForSingleObjectEx(handle, 0, 0), 0);
            assert_eq!(WaitForSingleObjectEx(handle, 0, 0), 258);
            assert_eq!(ReleaseSemaphore(handle, 2, std::ptr::null_mut()), 1);
            assert_eq!(ReleaseSemaphore(handle, 1, std::ptr::null_mut()), 0);
            assert_eq!(CloseHandle(handle), 1);
            assert_eq!(
                resolve("__crtSetThreadpoolWait"),
                crate::kernel32::threadpool::SetThreadpoolWait as *const ()
            );
            assert_eq!(
                resolve("__crtSetThreadpoolTimer"),
                crate::kernel32::threadpool::SetThreadpoolTimer as *const ()
            );
            assert_eq!(
                resolve("__crtFreeLibraryWhenCallbackReturns"),
                crate::kernel32::module::FreeLibraryWhenCallbackReturns as *const ()
            );
        }
    }

    fn shared_export(name: &str) -> *const () {
        let find = |table: &[Export]| {
            table
                .iter()
                .find(|e| e.name == name)
                .unwrap_or_else(|| panic!("missing {name}"))
                .ptr
                .0
        };
        let ptr = find(EXTRA_EXPORTS);
        assert!(!ptr.is_null());
        assert_eq!(ptr, find(crate::misc::msvcp_win::EXTRA_EXPORTS), "{name}");
        ptr
    }

    #[test]
    fn mutex_and_condition_variable_owners_use_unaligned_win64_storage() {
        unsafe {
            let init: unsafe extern "win64" fn(*mut *mut MtxInternal, i32) -> i32 =
                std::mem::transmute(shared_export("_Mtx_init"));
            let destroy: unsafe extern "win64" fn(*mut MtxInternal) =
                std::mem::transmute(shared_export("_Mtx_destroy"));
            let clear: unsafe extern "win64" fn(*mut MtxInternal) =
                std::mem::transmute(shared_export("_Mtx_clear_owner"));
            let reset: unsafe extern "win64" fn(*mut MtxInternal) =
                std::mem::transmute(shared_export("_Mtx_reset_owner"));
            let getcs: unsafe extern "win64" fn(*mut MtxInternal) -> *mut c_void =
                std::mem::transmute(shared_export("_Mtx_getconcrtcs"));
            let mut out = [0xABu8; 10];
            let p = out.as_mut_ptr().add(1).cast::<*mut MtxInternal>();
            assert_eq!(init(std::ptr::null_mut(), 0), 4);
            assert_eq!(init(p, 0), 0);
            let m = p.read_unaligned();
            assert!(!m.is_null());
            assert_eq!(_Mtx_lock(m), 0);
            assert_eq!(_Mtx_lock(m), 3);
            assert_eq!(_Mtx_trylock(m), 3);
            assert_eq!(_Mtx_unlock(m), 0);
            destroy(m);
            assert_eq!((out[0], out[9]), (0xAB, 0xAB));

            let mut mem = [0x55u8; 82];
            let mut cv = [0xAAu8; 18];
            let m = mem.as_mut_ptr().add(1).cast::<MtxInternal>();
            let c = cv.as_mut_ptr().add(1).cast::<CndInternal>();
            _Mtx_init_in_situ(m, 0x102);
            _Cnd_init_in_situ(c);
            assert_eq!(getcs(m), mem.as_mut_ptr().add(17).cast());
            assert_eq!(_Mtx_lock(m), 0);
            assert_eq!(_Mtx_trylock(m), 0);
            assert_eq!(_Mtx_unlock(m), 0);
            clear(m);
            assert_eq!(_Mtx_current_owns(m), 0);
            assert_eq!(std::ptr::addr_of!((*m).count).read_unaligned(), 0);
            assert_ne!(getcs(m).cast::<usize>().read_unaligned(), 0);
            reset(m);
            assert_eq!(_Mtx_current_owns(m), 1);
            let past = Xtime { sec: 0, nsec: 0 };
            assert_eq!(_Cnd_timedwait(c, m, &past), 2);
            assert_eq!(_Mtx_current_owns(m), 1);
            assert_eq!(_Mtx_unlock(m), 0);
            assert_eq!(getcs(m).cast::<usize>().read_unaligned(), 0);
            _Mtx_destroy_in_situ(m);
            _Cnd_destroy_in_situ(c);
            assert_eq!((mem[0], mem[81], cv[0], cv[17]), (0x55, 0x55, 0xAA, 0xAA));
        }
    }

    #[test]
    fn xtime_rounds_up_then_returns_windows_long_and_thread_identifiers_compare_by_id() {
        unsafe {
            let diff: unsafe extern "win64" fn(*const Xtime, *const Xtime) -> i32 =
                std::mem::transmute(shared_export("_Xtime_diff_to_millis2"));
            let now: unsafe extern "win64" fn(*mut Xtime, i32) -> i32 =
                std::mem::transmute(shared_export("xtime_get"));
            let origin = Xtime { sec: 0, nsec: 0 };
            let mut mem = [0u8; 17];
            let p = mem.as_mut_ptr().add(1).cast::<Xtime>();
            for (sec, nsec, expected) in [
                (1, -1, 1000),
                (-1, 1, 0),
                (0, 1, 1),
                (0, 1_234_000_001, 1235),
                (2_147_483, 647_000_000, i32::MAX),
                (2_147_483, 647_000_001, i32::MIN),
            ] {
                p.write_unaligned(Xtime { sec, nsec });
                assert_eq!(diff(p, &origin), expected);
            }
            assert_eq!(now(p, 0), 0);
            assert_eq!(p.read_unaligned().nsec, 647_000_001);
            assert_eq!(now(p, 1), 1);
            assert!((0..1_000_000_000).contains(&p.read_unaligned().nsec));

            let current: unsafe extern "win64" fn(*mut ThrdT) -> *mut ThrdT =
                std::mem::transmute(shared_export("_Thrd_current"));
            let equal: unsafe extern "win64" fn(*const ThrdT, *const ThrdT) -> i32 =
                std::mem::transmute(shared_export("_Thrd_equal"));
            let p = p.cast::<ThrdT>();
            assert_eq!(current(p), p);
            let mut other = ThrdT {
                hnd: std::ptr::null_mut(),
                id: GetCurrentThreadId(),
            };
            assert_eq!(equal(p, &other), 1);
            other.id = other.id.wrapping_add(1);
            assert_eq!(equal(p, &other), 0);
            for name in ["_Thrd_create", "_Thrd_start"] {
                let start: unsafe extern "win64" fn(*mut ThrdT, *mut c_void, *mut c_void) -> i32 =
                    std::mem::transmute(shared_export(name));
                assert_eq!(start(p, std::ptr::null_mut(), std::ptr::null_mut()), 4);
            }
        }
    }

    #[test]
    fn exception_vector_delete_uses_the_dynamic_type_stride_and_owns_each_message() {
        use crate::ucrt::heap;
        unsafe {
            let size = std::mem::size_of::<StdException>();
            for slots in [EXCEPTION_VTABLE, RUNTIME_ERROR_VTABLE] {
                let delete: unsafe extern "win64" fn(*mut StdException, u32) -> *mut StdException =
                    std::mem::transmute(slots[0].0);
                let cookie = heap::malloc(8 + 2 * size).cast::<usize>();
                assert!(!cookie.is_null());
                let objects = cookie.add(1).cast::<StdException>();
                let mut diagnostics = [std::ptr::null_mut(); 2];
                for (i, diag) in diagnostics.iter_mut().enumerate() {
                    *diag = heap::malloc(2);
                    assert!(!diag.is_null());
                    diag.cast::<[u8; 2]>().write_unaligned([b'a' + i as u8, 0]);
                    objects.add(i).write_unaligned(StdException {
                        vtable: slots.as_ptr(),
                        data: crate::misc::vcruntime140::StdExceptionData {
                            what: diag.cast(),
                            do_free: 1,
                        },
                    });
                }
                cookie.write_unaligned(usize::MAX);
                assert!(delete(objects, 3).is_null());
                assert!(diagnostics.iter().all(|&p| crate::heap::is_ours(p)));
                cookie.write_unaligned(2);
                assert_eq!(delete(objects, 3), objects);
                assert!(!crate::heap::is_ours(cookie.cast()));
                assert!(diagnostics.iter().all(|&p| !crate::heap::is_ours(p)));
            }
            let delete: unsafe extern "win64" fn(*mut StdSystemError, u32) -> *mut StdSystemError =
                std::mem::transmute(SYSTEM_ERROR_VTABLE[0].0);
            let cookie = heap::malloc(8 + 2 * std::mem::size_of::<StdSystemError>()).cast::<usize>();
            assert!(!cookie.is_null());
            let objects = cookie.add(1).cast::<StdSystemError>();
            init_thread_error(objects, 22);
            init_thread_error(objects.add(1), 16);
            cookie.write_unaligned(3);
            assert!(delete(objects, 2).is_null());
            assert_eq!(CStr::from_ptr(exception_what(objects.cast())), c"invalid argument: invalid argument");
            cookie.write_unaligned(2);
            assert_eq!(delete(objects, 3), objects);
            assert!(!crate::heap::is_ours(cookie.cast()));
        }
    }

    #[test]
    fn exception_ptr_swap_moves_both_words_and_compare_uses_record_identity() {
        unsafe {
            let swap: unsafe extern "win64" fn(*mut ExceptionPtr, *mut ExceptionPtr) =
                std::mem::transmute(shared_export("?__ExceptionPtrSwap@@YAXPEAX0@Z"));
            let equal: unsafe extern "win64" fn(*const ExceptionPtr, *const ExceptionPtr) -> u8 =
                std::mem::transmute(shared_export("?__ExceptionPtrCompare@@YA_NPEBX0@Z"));
            let mut mem = [0x55u8; 34];
            let a = mem.as_mut_ptr().add(1).cast::<ExceptionPtr>();
            let b = a.add(1);
            let mut record = crate::unwind::guest_exception_record(0xe001_0001, 0, &[123]);
            let slot = crate::misc::vcruntime140::__current_exception();
            let previous = slot.read_unaligned();
            slot.write_unaligned(std::ptr::addr_of_mut!(record).cast());
            exception_ptr_current_exception(a);
            slot.write_unaligned(previous);
            exception_ptr_create(b);
            let ctrl = a.read_unaligned().ctrl;
            assert_eq!(equal(a, b), 0);
            swap(a, b);
            swap(b, b);
            assert_eq!(exception_ptr_to_bool(a), 0);
            assert_eq!(b.read_unaligned().ctrl, ctrl);
            assert_eq!((*ctrl).load(Ordering::Relaxed), 1);
            exception_ptr_copy(a, b);
            assert_eq!(equal(a, b), 1);
            assert_eq!((*ctrl).load(Ordering::Relaxed), 2);
            exception_ptr_destroy(a);
            exception_ptr_destroy(b);
            assert_eq!(equal(a, b), 1);
            assert_eq!((mem[0], mem[33]), (0x55, 0x55));
        }
    }

    #[test]
    fn chores_resubmit_the_existing_work_and_async_ids_advance() {
        unsafe extern "win64" fn increment(ctx: *mut c_void) {
            (*ctx.cast::<AtomicU32>()).fetch_add(1, Ordering::Relaxed);
        }
        unsafe {
            let id: unsafe extern "win64" fn() -> u32 = std::mem::transmute(shared_export(
                "?GetNextAsyncId@platform@details@Concurrency@@YAIXZ",
            ));
            assert_eq!(id().wrapping_add(1), id());
            let resubmit: unsafe extern "win64" fn(*const ThreadpoolChore) -> i32 = std::mem::transmute(
                shared_export("?_Reschedule_chore@details@Concurrency@@YAHPEBU_Threadpool_chore@12@@Z"),
            );
            let mut bytes = [0xAAu8; 26];
            let chore = bytes.as_mut_ptr().add(1).cast::<ThreadpoolChore>();
            let calls = AtomicU32::new(0);
            let cb = increment as *const () as usize;
            crate::register_native_va(cb as u64, cb);
            chore.write_unaligned(ThreadpoolChore {
                work: std::ptr::null_mut(),
                callback: cb,
                context: std::ptr::from_ref(&calls).cast_mut().cast(),
            });
            assert_eq!(resubmit(chore), -1);
            assert_eq!(schedule_chore(chore), 0);
            let work = std::ptr::addr_of!((*chore).work).read_unaligned();
            assert_eq!(resubmit(chore), 0);
            assert_eq!(std::ptr::addr_of!((*chore).work).read_unaligned(), work);
            crate::kernel32::threadpool::WaitForThreadpoolWorkCallbacks(work, 0);
            release_chore(chore);
            assert_eq!(resubmit(chore), -1);
            assert_eq!(calls.load(Ordering::Relaxed), 2);
            assert_eq!((bytes[0], bytes[25]), (0xAA, 0xAA));
        }
    }

    #[test]
    fn exported_standard_streams_have_writable_format_state() {
        standard::initialize();
        for name in ["cout", "cerr"] {
            let symbol = format!("?{name}@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A");
            let stream = crate::lookup("msvcp140.dll", &symbol).unwrap();
            let alias = crate::lookup("msvcp_win.dll", &symbol).unwrap();
            assert_eq!(alias, stream);
            unsafe {
                // Follow the vbtable exactly as in an inline MSVC insertion operator.
                let ios = stream_ios(stream.cast_mut().cast());
                let saved = ios_base_width_set(ios, 17);
                let via_alias = stream_ios(std::hint::black_box(alias).cast_mut().cast());
                assert_eq!(ios_base_width_get(via_alias), 17);
                ios_base_width_set(ios, saved);
            }
        }
    }

    #[test]
    fn msvcp140_runtime_locale_and_streams_roundtrip() {
        unsafe {
            assert!(_Thrd_hardware_concurrency() >= 1);

            // Spin lock acquires and releases cleanly across threads.
            _Lock_shared_ptr_spin_lock();
            _Unlock_shared_ptr_spin_lock();

            // _FExp scales exp(*px) * y * 2^eoff and returns MSVC FP class codes.
            let mut x = 0.0f32;
            assert_eq!(fexp_impl(&mut x, 1.5, 2), -1); // 1.5 * 4 = 6.0 (_FINITE)
            assert!((x - 6.0).abs() < 1e-5);
            let mut z = 1.0f32;
            assert_eq!(fexp_impl(&mut z, 0.0, 0), 0); // FP_ZERO
            assert_eq!(z, 0.0);
            let mut ov = 200.0f32;
            assert_eq!(fexp_impl(&mut ov, 1.0, 0), 1); // _INFCODE
            assert!(ov.is_infinite());

            // _Locinfo(int, const char*), _Getname, _New_Locimp(bool), _Makeloc, ctype<wchar_t>.
            let mut li = [0u8; 0x68];
            locinfo_ctor_cat(li.as_mut_ptr(), 0x3f, c"en-US".as_ptr());
            assert_eq!(CStr::from_ptr(locinfo_getname(li.as_ptr())).to_bytes(), b"en-US");
            let imp = locimp_new_bool(1);
            assert!(!imp.is_null());
            assert_eq!((*imp).transparent, 1);
            let imp2 = locimp_makeloc(li.as_ptr(), 0x3f, imp, std::ptr::null());
            assert_eq!(imp2, imp);
            // Unaligned caller-supplied Locimp passed to _Makeloc / _New_Locimp / facet helpers.
            let mut raw_imp = [0u8; std::mem::size_of::<Locimp>() + 8];
            let unaligned_imp = raw_imp.as_mut_ptr().add(1) as *mut Locimp;
            assert!(!unaligned_imp.is_aligned());
            facet_ctor(unaligned_imp as *mut Facet, 2);
            facet_incref(unaligned_imp as *mut Facet);
            assert_eq!(read_field::<_, u32>(unaligned_imp, std::mem::offset_of!(Locimp, refs)), 3);
            assert!(facet_decref(unaligned_imp as *mut Facet).is_null());
            assert_eq!(read_field::<_, u32>(unaligned_imp, std::mem::offset_of!(Locimp, refs)), 2);
            let imp_u = locimp_makeloc(li.as_ptr(), 0x3f, unaligned_imp, std::ptr::null());
            assert_eq!(imp_u, unaligned_imp);
            assert_eq!(read_field::<_, i32>(unaligned_imp, std::mem::offset_of!(Locimp, catmask)), 0x3f);
            let u_name: *mut c_char = read_field(unaligned_imp, std::mem::offset_of!(Locimp, name));
            assert!(!u_name.is_null());
            assert_eq!(CStr::from_ptr(u_name).to_bytes(), b"en-US");
            let cloned_from_unaligned = locimp_new(unaligned_imp);
            assert!(!cloned_from_unaligned.is_null());
            assert!(read_field::<_, usize>(cloned_from_unaligned, std::mem::offset_of!(Locimp, facetcount)) > 0);
            // The stack fixture owns its facet vector and name, not its outer storage.
            locale::locimp_destroy(unaligned_imp);
            for owned in [cloned_from_unaligned, imp] {
                locale::locale_dtor(&mut [0, owned as usize]);
            }
            let mut wfac: *const Facet = std::ptr::null();
            assert_eq!(ctype_w_getcat(&mut wfac, std::ptr::null()), 2);
            assert!(!wfac.is_null());
            let cw = wfac as *const CtypeW;
            assert_eq!(ctype_w_widen_char(cw, b'z'), b'z' as u16);
            let mut wbuf: [u16; 4] = [b'a' as u16, b'B' as u16, b'z' as u16, b'9' as u16];
            let end = ctype_w_toupper_range(cw, wbuf.as_mut_ptr(), wbuf.as_ptr().add(4));
            assert_eq!(end, wbuf.as_ptr().add(4));
            assert_eq!(wbuf, [b'A' as u16, b'B' as u16, b'Z' as u16, b'9' as u16]);
            // Unaligned caller-supplied ctype<wchar_t> and ctype<char> destroying destructors (flags == 0).
            let mut raw_cw = [0u8; std::mem::size_of::<CtypeW>() + 8];
            let unaligned_cw = raw_cw.as_mut_ptr().add(1) as *mut CtypeW;
            assert!(!unaligned_cw.is_aligned());
            write_field(unaligned_cw, std::mem::offset_of!(CtypeW, vtable), ctype::WIDE_VTABLE.slots.as_ptr());
            assert_eq!(ctype::wide_deleting_dtor(unaligned_cw, 0), unaligned_cw);
            assert_eq!(
                read_field::<_, *const Ptr>(unaligned_cw, std::mem::offset_of!(CtypeW, vtable)),
                FACET_VTABLE.as_ptr()
            );
            let mut raw_cc = [0u8; std::mem::size_of::<CtypeChar>() + 8];
            let unaligned_cc = raw_cc.as_mut_ptr().add(1) as *mut CtypeChar;
            assert!(!unaligned_cc.is_aligned());
            write_field(unaligned_cc, std::mem::offset_of!(CtypeChar, vtable), ctype::CHAR_VTABLE.slots.as_ptr());
            assert_eq!(ctype::char_deleting_dtor(unaligned_cc, 0), unaligned_cc);
            assert_eq!(
                read_field::<_, *const Ptr>(unaligned_cc, std::mem::offset_of!(CtypeChar, vtable)),
                FACET_VTABLE.as_ptr()
            );
            ctype::wide_deleting_dtor(wfac.cast_mut().cast(), 1);
            locinfo_dtor(li.as_mut_ptr());

            // Narrow basic_streambuf + basic_ios + ios_base helpers.
            let mut sb: BasicStreambuf = std::mem::zeroed();
            streambuf_ctor(&mut sb);
            let mut gmem = *b"abcd";
            let mut pmem = [0u8; 16];
            streambuf_setg(&mut sb, gmem.as_mut_ptr(), gmem.as_mut_ptr(), gmem.as_mut_ptr().add(4));
            streambuf_setp2(&mut sb, pmem.as_mut_ptr(), pmem.as_mut_ptr().add(16));
            assert_eq!(streambuf_gnavail(&sb), 4);
            assert_eq!(streambuf_pnavail(&sb), 16);
            assert_eq!(*streambuf_gninc(&mut sb), b'a');
            assert_eq!(streambuf_gnavail(&sb), 3);
            assert_eq!(*streambuf_gndec(&mut sb), b'a');
            assert_eq!(streambuf_gnavail(&sb), 4);
            streambuf_gbump(&mut sb, 2);
            assert_eq!(*streambuf_gptr(&sb), b'c');
            streambuf_pbump(&mut sb, 1);
            assert_eq!(streambuf_pnavail(&sb), 15);

            // Copy ctor + copy assign preserve buffer pointers cleanly (including unaligned objects).
            let mut sb_copy: BasicStreambuf = std::mem::zeroed();
            streambuf_copy_ctor(&mut sb_copy, &sb);
            assert_eq!(streambuf_gnavail(&sb_copy), 2);
            assert_eq!(streambuf_pnavail(&sb_copy), 15);
            streambuf_dtor(&mut sb_copy);

            let mut raw_sb1 = vec![0xAAu8; std::mem::size_of::<BasicStreambuf>() + 8];
            let mut raw_sb2 = vec![0xBBu8; std::mem::size_of::<BasicStreambuf>() + 8];
            let mut raw_sb3 = vec![0xCCu8; std::mem::size_of::<BasicStreambuf>() + 8];
            let u_sb1 = raw_sb1.as_mut_ptr().add(1) as *mut BasicStreambuf;
            let u_sb2 = raw_sb2.as_mut_ptr().add(3) as *mut BasicStreambuf;
            let u_sb3 = raw_sb3.as_mut_ptr().add(5) as *mut BasicStreambuf;
            assert!(!u_sb1.is_aligned() && !u_sb2.is_aligned() && !u_sb3.is_aligned());
            streambuf_ctor(u_sb1);
            let mut ug = *b"wxyz";
            let mut up = [0u8; 8];
            streambuf_setg(u_sb1, ug.as_mut_ptr(), ug.as_mut_ptr(), ug.as_mut_ptr().add(4));
            streambuf_setp2(u_sb1, up.as_mut_ptr(), up.as_mut_ptr().add(8));
            assert_eq!(streambuf_gnavail(u_sb1), 4);
            assert_eq!(streambuf_pnavail(u_sb1), 8);
            assert_eq!(*streambuf_gninc(u_sb1), b'w');
            assert_eq!(streambuf_gnavail(u_sb1), 3);
            assert_eq!(*streambuf_gndec(u_sb1), b'w');
            streambuf_gbump(u_sb1, 1);
            streambuf_pbump(u_sb1, 2);
            assert_eq!(streambuf_gnavail(u_sb1), 3);
            assert_eq!(streambuf_pnavail(u_sb1), 6);
            streambuf_copy_ctor(u_sb2, u_sb1);
            assert_eq!(streambuf_gnavail(u_sb2), 3);
            assert_eq!(streambuf_pnavail(u_sb2), 6);
            assert_eq!(streambuf_gptr(u_sb2), ug.as_mut_ptr().add(1));
            streambuf_ctor(u_sb3);
            streambuf_copy_assign(u_sb3, u_sb2);
            assert_eq!(streambuf_gnavail(u_sb3), 3);
            assert_eq!(streambuf_pnavail(u_sb3), 6);
            assert_eq!(streambuf_sputc(u_sb3, b'!'), b'!' as i32);
            assert_eq!(up[2], b'!');
            assert_eq!(streambuf_sgetc(u_sb3), b'x' as i32);
            assert_eq!(streambuf_sbumpc(u_sb3), b'x' as i32);
            streambuf_dtor(u_sb3);
            streambuf_dtor(u_sb2);
            streambuf_dtor(u_sb1);

            // Wide basic_streambuf + basic_iostream + ostream formatting & manipulators.
            let mut wsb: BasicStreambufW = std::mem::zeroed();
            streambuf_w_ctor(&mut wsb);
            let mut wpmem = [0u16; 32];
            streambuf_w_setp2(&mut wsb, wpmem.as_mut_ptr(), wpmem.as_mut_ptr().add(32));
            let mut wiostr = [0u8; 0x20 + std::mem::size_of::<BasicIosW>()];
            iostream_w_ctor(wiostr.as_mut_ptr(), &mut wsb, 1);
            let wios = stream_ios_w(wiostr.as_mut_ptr());
            assert_eq!(ios_base_bool(wios as *const BasicIos), 1);
            assert_eq!(ios_w_fill_set(wios, b'0' as u16), b' ' as u16);
            assert_eq!(ios_w_fill_get(wios), b'0' as u16);
            ios_base_setf2(wios as *mut BasicIos, 0x0800 | 0x0004, 0x0E00 | 0x0004); // hex | uppercase
            assert_eq!(ios_base_width_set(wios as *mut BasicIos, 4), 0);
            assert_eq!(ios_base_width_get(wios as *const BasicIos), 4);
            ostream_w_shl_u32(wiostr.as_mut_ptr(), 0x2A);
            assert_eq!(ios_base_width_get(wios as *const BasicIos), 0);
            let written = (streambuf_w_pptr(&wsb) as usize - wpmem.as_ptr() as usize) / 2;
            let text = String::from_utf16_lossy(&wpmem[..written]);
            assert_eq!(text, "002A");
            assert_eq!(streambuf_w_sputc(&mut wsb, b'!' as u16), b'!' as u16);
            assert_eq!(wpmem[written], b'!' as u16);
            ios_w_dtor(wios);
            streambuf_w_dtor(&mut wsb);

            // Unaligned wide-stream objects (odd byte offset, !is_aligned()) must never UB/abort.
            let mut raw_wsb = vec![0xCCu8; std::mem::size_of::<BasicStreambufW>() + 8];
            let unaligned_wsb = raw_wsb.as_mut_ptr().add(1) as *mut BasicStreambufW;
            assert!(!unaligned_wsb.is_aligned());
            streambuf_w_ctor(unaligned_wsb);

            let mut raw_wbuf = [0u8; 66];
            let unaligned_g = raw_wbuf.as_mut_ptr().add(1) as *mut u16;
            for (i, u) in "ABCD".encode_utf16().enumerate() {
                std::ptr::write_unaligned(unaligned_g.add(i), u);
            }
            let unaligned_p = raw_wbuf.as_mut_ptr().add(17) as *mut u16;
            streambuf_w_setg(unaligned_wsb, unaligned_g, unaligned_g, unaligned_g.add(4));
            streambuf_w_setp2(unaligned_wsb, unaligned_p, unaligned_p.add(16));
            assert_eq!(streambuf_w_eback(unaligned_wsb), unaligned_g);
            assert_eq!(streambuf_w_gptr(unaligned_wsb), unaligned_g);
            assert_eq!(streambuf_w_egptr(unaligned_wsb), unaligned_g.add(4));
            assert_eq!(streambuf_w_pbase(unaligned_wsb), unaligned_p);
            assert_eq!(streambuf_w_pptr(unaligned_wsb), unaligned_p);
            assert_eq!(streambuf_w_epptr(unaligned_wsb), unaligned_p.add(16));

            let mut got_w = [0u16; 2];
            assert_eq!(streambuf_w_xsgetn(unaligned_wsb, got_w.as_mut_ptr(), 2), 2);
            assert_eq!(got_w, [b'A' as u16, b'B' as u16]);
            streambuf_w_gbump(unaligned_wsb, 1);
            assert_eq!(streambuf_w_gptr(unaligned_wsb), unaligned_g.add(3));
            assert_eq!(streambuf_w_sputc(unaligned_wsb, b'X' as u16), b'X' as u16);
            let pn = streambuf_w_pninc(unaligned_wsb);
            assert_eq!(pn, unaligned_p.add(1));
            std::ptr::write_unaligned(pn, b'Y' as u16);
            assert_eq!(std::ptr::read_unaligned(unaligned_p), b'X' as u16);
            assert_eq!(std::ptr::read_unaligned(unaligned_p.add(1)), b'Y' as u16);

            let mut raw_wiostr = vec![0xDDu8; 0x20 + std::mem::size_of::<BasicIosW>() + 8];
            let unaligned_wiostr = raw_wiostr.as_mut_ptr().add(3);
            assert!(!(unaligned_wiostr as *const BasicIosW).is_aligned());
            iostream_w_ctor(unaligned_wiostr, unaligned_wsb, 1);
            let unaligned_wios = stream_ios_w(unaligned_wiostr);
            assert!(!unaligned_wios.is_aligned());
            assert_eq!(ios_w_rdbuf_get(unaligned_wios), unaligned_wsb);
            assert!(ios_w_tie_get(unaligned_wios).is_null());
            assert_eq!(ios_base_bool(unaligned_wios as *const BasicIos), 1);
            assert_eq!(ios_w_fill_set(unaligned_wios, b'*' as u16), b' ' as u16);
            assert_eq!(ios_w_fill_get(unaligned_wios), b'*' as u16);
            ios_base_setf2(unaligned_wios as *mut BasicIos, 0x0800 | 0x0004, 0x0E00 | 0x0004);
            ios_base_width_set(unaligned_wios as *mut BasicIos, 3);
            ostream_w_shl_u32(unaligned_wiostr, 0xF);
            assert_eq!(std::ptr::read_unaligned(unaligned_p.add(2)), b'*' as u16);
            assert_eq!(std::ptr::read_unaligned(unaligned_p.add(3)), b'*' as u16);
            assert_eq!(std::ptr::read_unaligned(unaligned_p.add(4)), b'F' as u16);
            ostream_w_flush(unaligned_wiostr);
            ostream_w_osfx(unaligned_wiostr);
            ios_w_setstate(unaligned_wios, 1, 0);
            ios_w_dtor(unaligned_wios);
            streambuf_w_dtor(unaligned_wsb);

            let mut raw_ios_standalone = vec![0xEEu8; std::mem::size_of::<BasicIosW>() + 8];
            let unaligned_ios_standalone = raw_ios_standalone.as_mut_ptr().add(3) as *mut BasicIosW;
            assert!(!unaligned_ios_standalone.is_aligned());
            ios_w_ctor(unaligned_ios_standalone);
            ios_w_dtor(unaligned_ios_standalone);

            // Narrow basic_ios ctor(sb) + rdbuf + copyfmt + tellp.
            let mut ios1: BasicIos = std::mem::zeroed();
            ios_ctor_sb(&mut ios1, &mut sb);
            assert_eq!(ios_rdbuf_get(&ios1), &mut sb as *mut BasicStreambuf);
            assert_eq!(ios_fill_get(&ios1), b' ');
            assert_eq!(ios_base_bool(&ios1), 1);
            assert_eq!(ios_rdbuf_set(&mut ios1, std::ptr::null_mut()), &mut sb as *mut BasicStreambuf);
            assert_eq!(ios_base_bool(&ios1), 0);
            ios_dtor(&mut ios1);
            streambuf_dtor(&mut sb);

            // Verify every newly added Spider-Man 2 msvcp140 symbol resolves via lookup().
            for sym in [
                "_FExp",
                "_Lock_shared_ptr_spin_lock",
                "_Thrd_hardware_concurrency",
                "_Unlock_shared_ptr_spin_lock",
                "?_Raise_handler@std@@3P6AXAEBVexception@stdext@@@ZEA",
                "?_Xoverflow_error@std@@YAXPEBD@Z",
                "?_Xruntime_error@std@@YAXPEBD@Z",
                "??0_Locinfo@std@@QEAA@HPEBD@Z",
                "?_Getname@_Locinfo@std@@QEBAPEBDXZ",
                "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@_N@Z",
                "?_Makeloc@_Locimp@locale@std@@CAPEAV123@AEBV_Locinfo@3@HPEAV123@PEBV23@@Z",
                "?id@?$ctype@_W@std@@2V0locale@2@A",
                "?_Getcat@?$ctype@_W@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z",
                "?toupper@?$ctype@_W@std@@QEBAPEB_WPEA_WPEB_W@Z",
                "?widen@?$ctype@_W@std@@QEBA_WD@Z",
                "??Bios_base@std@@QEBA_NXZ",
                "?flags@ios_base@std@@QEBAHXZ",
                "?setf@ios_base@std@@QEAAHH@Z",
                "?setf@ios_base@std@@QEAAHHH@Z",
                "?width@ios_base@std@@QEBA_JXZ",
                "?width@ios_base@std@@QEAA_J_J@Z",
                "?setw@std@@YA?AU?$_Smanip@_J@1@_J@Z",
                "?setprecision@std@@YA?AU?$_Smanip@_J@1@_J@Z",
                "?tellp@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ",
                "??0?$basic_iostream@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@@Z",
                "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@I@Z",
            ] {
                assert!(crate::lookup("msvcp140.dll", sym).is_some(), "missing {sym}");
            }
        }
    }

    #[test]
    fn smanip_setw_and_setprecision_format_wide_and_narrow_streams() {
        unsafe {
            type SmanipFn = unsafe extern "win64" fn(*mut BasicIos, i64);

            // Wide stream: format hex values with std::setw + fill('0'), matching
            // PCI\VEN_106B&DEV_C140&SUBSYS_106B0001&REV_01 style formatting.
            let mut wsb: BasicStreambufW = std::mem::zeroed();
            streambuf_w_ctor(&mut wsb);
            let mut wpmem = [0u16; 64];
            streambuf_w_setp2(&mut wsb, wpmem.as_mut_ptr(), wpmem.as_mut_ptr().add(64));
            let mut wiostr = [0u8; 0x20 + std::mem::size_of::<BasicIosW>()];
            iostream_w_ctor(wiostr.as_mut_ptr(), &mut wsb, 1);
            let wios = stream_ios_w(wiostr.as_mut_ptr());

            ios_base_setf2(wios as *mut BasicIos, 0x0800, 0x0E00); // std::hex
            ios_base_setf1(wios as *mut BasicIos, 0x0004); // std::uppercase
            ios_w_fill_set(wios, b'0' as u16);

            let mut m = [0usize; 2];
            assert_eq!(smanip_setw(&mut m, 2), &mut m as *mut [usize; 2]);
            let sw_fn: SmanipFn = std::mem::transmute(m[0]);
            sw_fn(wios as *mut BasicIos, m[1] as i64);
            assert_eq!(ios_base_width_get(wios as *const BasicIos), 2);
            ostream_w_shl_u32(wiostr.as_mut_ptr(), 0x1);
            assert_eq!(ios_base_width_get(wios as *const BasicIos), 0);

            assert_eq!(smanip_setw(&mut m, 8), &mut m as *mut [usize; 2]);
            let sw_fn: SmanipFn = std::mem::transmute(m[0]);
            sw_fn(wios as *mut BasicIos, m[1] as i64);
            ostream_w_shl_u32(wiostr.as_mut_ptr(), 0x00AB_C140);

            let written = (streambuf_w_pptr(&wsb) as usize - wpmem.as_ptr() as usize) / 2;
            assert_eq!(String::from_utf16_lossy(&wpmem[..written]), "0100ABC140");

            // setprecision updates ios_base::prec on both BasicIosW and BasicIos.
            assert_eq!(smanip_setprecision(&mut m, 12), &mut m as *mut [usize; 2]);
            let sp_fn: SmanipFn = std::mem::transmute(m[0]);
            sp_fn(wios as *mut BasicIos, m[1] as i64);
            assert_eq!(read_field::<BasicIosW, i64>(wios, std::mem::offset_of!(BasicIosW, prec)), 12);

            ios_w_dtor(wios);
            streambuf_w_dtor(&mut wsb);

            // Narrow stream: std::setw + hex + uppercase + u32/u64 formatting.
            let mut sb: BasicStreambuf = std::mem::zeroed();
            streambuf_ctor(&mut sb);
            let mut pmem = [0u8; 64];
            streambuf_setp2(&mut sb, pmem.as_mut_ptr(), pmem.as_mut_ptr().add(64));
            let mut ostr = [0u8; 0x10 + std::mem::size_of::<BasicIos>()];
            ostream_ctor(ostr.as_mut_ptr(), &mut sb, 0, 1);
            let ios = stream_ios(ostr.as_mut_ptr());
            ios_base_setf2(ios, 0x0800 | 0x0004, 0x0E00 | 0x0004);
            write_field(ios, std::mem::offset_of!(BasicIos, fillch), b'0');

            smanip_setw(&mut m, 4);
            let sw_fn: SmanipFn = std::mem::transmute(m[0]);
            sw_fn(ios, m[1] as i64);
            ostream_shl_u32(ostr.as_mut_ptr(), 0x1A);

            smanip_setw(&mut m, 6);
            sw_fn(ios, m[1] as i64);
            ostream_shl_u64(ostr.as_mut_ptr(), 0x2B);

            smanip_setprecision(&mut m, 9);
            let sp_fn: SmanipFn = std::mem::transmute(m[0]);
            sp_fn(ios, m[1] as i64);
            assert_eq!(read_field::<BasicIos, i64>(ios, std::mem::offset_of!(BasicIos, prec)), 9);

            let n = streambuf_pptr(&sb) as usize - pmem.as_ptr() as usize;
            assert_eq!(std::str::from_utf8(&pmem[..n]).unwrap(), "001A00002B");

            ios_dtor(ios);
            streambuf_dtor(&mut sb);
        }
    }

    #[test]
    fn fill_seekg_tellg_codecvt_w_getcat_and_execute_once() {
        use std::sync::atomic::AtomicI32;

        static SEEKOFF_CALLS: AtomicI32 = AtomicI32::new(0);
        static SEEKPOS_CALLS: AtomicI32 = AtomicI32::new(0);
        static LAST_SEEKOFF_ARGS: Mutex<(i64, i32, i32)> = Mutex::new((0, 0, 0));
        static LAST_SEEKPOS_ARGS: Mutex<([i64; 3], i32)> = Mutex::new(([0, 0, 0], 0));
        static CUR_POS: AtomicI32 = AtomicI32::new(12);

        unsafe extern "win64" fn custom_seekoff(
            _this: *mut BasicStreambuf,
            out: *mut [i64; 3],
            off: i64,
            way: i32,
            mode: i32,
        ) -> *mut [i64; 3] {
            SEEKOFF_CALLS.fetch_add(1, Ordering::SeqCst);
            *LAST_SEEKOFF_ARGS.lock().unwrap() = (off, way, mode);
            let next = match way {
                0 => off,                                               // beg
                1 => CUR_POS.load(Ordering::SeqCst) as i64 + off,       // cur
                2 => 100 + off,                                         // end
                _ => -1,
            };
            if next < 0 {
                std::ptr::write_unaligned(out, [-1, 0, 0]);
            } else {
                CUR_POS.store(next as i32, Ordering::SeqCst);
                std::ptr::write_unaligned(out, [next, 0, 0]);
            }
            out
        }

        unsafe extern "win64" fn custom_seekpos(
            _this: *mut BasicStreambuf,
            out: *mut [i64; 3],
            pos: *const [i64; 3],
            mode: i32,
        ) -> *mut [i64; 3] {
            SEEKPOS_CALLS.fetch_add(1, Ordering::SeqCst);
            let p = std::ptr::read_unaligned(pos);
            *LAST_SEEKPOS_ARGS.lock().unwrap() = (p, mode);
            let total = p[0].wrapping_add(p[1]);
            if total < 0 {
                std::ptr::write_unaligned(out, [-1, 0, 0]);
            } else {
                CUR_POS.store(total as i32, Ordering::SeqCst);
                std::ptr::write_unaligned(out, [total, 0, p[2]]);
            }
            out
        }

        unsafe {
            // 1. Export resolution for all 5 new msvcp140 symbols.
            for sym in [
                "?fill@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAADD@Z",
                "?seekg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z",
                "?_Getcat@?$codecvt@_WDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z",
                "?_XGetLastError@std@@YAXXZ",
                "?_Execute_once@std@@YAHAEAUonce_flag@1@P6AHPEAX1PEAPEAX@Z1@Z",
            ] {
                assert!(crate::lookup("msvcp140.dll", sym).is_some(), "missing {sym}");
            }

            // 2. basic_ios<char>::fill(char) on unaligned BasicIos + null safety.
            assert_eq!(ios_fill_set(std::ptr::null_mut(), b'*'), b' ');
            let mut raw_ios = vec![0u8; std::mem::size_of::<BasicIos>() + 8];
            let u_ios = raw_ios.as_mut_ptr().add(3) as *mut BasicIos;
            assert!(!u_ios.is_aligned());
            ios_ctor(u_ios);
            ios_init(u_ios, std::ptr::null_mut());
            assert_eq!(ios_fill_get(u_ios), b' ');
            assert_eq!(ios_fill_set(u_ios, b'0'), b' ');
            assert_eq!(ios_fill_get(u_ios), b'0');
            assert_eq!(ios_fill_set(u_ios, b'_'), b'0');
            assert_eq!(ios_fill_get(u_ios), b'_');
            ios_dtor(u_ios);

            // 3. codecvt<wchar_t, char, _Mbstatet>::_Getcat + unaligned ctors.
            let mut raw_ppf = [0u8; std::mem::size_of::<*const Facet>() + 8];
            let u_ppf = raw_ppf.as_mut_ptr().add(3) as *mut *const Facet;
            assert!(!u_ppf.is_aligned());
            std::ptr::write_unaligned(u_ppf, std::ptr::null());
            assert_eq!(codecvt_w_getcat(u_ppf, std::ptr::null()), 2);
            let fac = std::ptr::read_unaligned(u_ppf);
            assert!(!fac.is_null());
            let cw = fac as *mut CodecvtW;
            assert_eq!(read_field::<_, *const Ptr>(cw, std::mem::offset_of!(CodecvtW, vtable)), codecvt::WIDE.slots.as_ptr());
            assert_eq!(read_field::<_, u32>(cw, std::mem::offset_of!(CodecvtW, refs)), 0);
            // Calling _Getcat again when *ppf is non-null must not overwrite it.
            assert_eq!(codecvt_w_getcat(u_ppf, std::ptr::null()), 2);
            assert_eq!(std::ptr::read_unaligned(u_ppf), fac);
            // Verify codecvt_w_in works on the allocated facet.
            let src = b"Hi";
            let mut fnxt: *const u8 = std::ptr::null();
            let mut dst = [0u16; 2];
            let mut tnxt: *mut u16 = std::ptr::null_mut();
            let mut st = 0u64;
            assert_eq!(
                codecvt_w_in(cw, &mut st, src.as_ptr(), src.as_ptr().add(2), &mut fnxt, dst.as_mut_ptr(), dst.as_mut_ptr().add(2), &mut tnxt),
                0
            );
            assert_eq!(dst, [b'H' as u16, b'i' as u16]);
            codecvt::codecvt_deleting_dtor(fac as *mut Facet, 1);

            let mut raw_cw = vec![0u8; std::mem::size_of::<CodecvtW>() + 8];
            let u_cw = raw_cw.as_mut_ptr().add(1) as *mut CodecvtW;
            assert!(!u_cw.is_aligned());
            codecvt_w_ctor(u_cw, 3);
            assert_eq!(read_field::<_, u32>(u_cw, std::mem::offset_of!(CodecvtW, refs)), 3);

            let mut raw_cu32 = vec![0u8; std::mem::size_of::<CodecvtU32>() + 8];
            let u_cu32 = raw_cu32.as_mut_ptr().add(1) as *mut CodecvtU32;
            assert!(!u_cu32.is_aligned());
            codecvt_u32_ctor(u_cu32, 2);
            assert_eq!(read_field::<_, u32>(u_cu32, std::mem::offset_of!(CodecvtU32, maxcode)), u32::MAX);

            // 4. basic_istream<char>::seekg(fpos), seekg(off, way), and tellg() on unaligned objects.
            SEEKOFF_CALLS.store(0, Ordering::SeqCst);
            SEEKPOS_CALLS.store(0, Ordering::SeqCst);
            CUR_POS.store(12, Ordering::SeqCst);

            let mut custom_vt = BASIC_STREAMBUF_VTABLE;
            custom_vt[10] = Ptr(custom_seekoff as *const ());
            custom_vt[11] = Ptr(custom_seekpos as *const ());

            let mut raw_sb = vec![0u8; std::mem::size_of::<BasicStreambuf>() + 8];
            let u_sb = raw_sb.as_mut_ptr().add(3) as *mut BasicStreambuf;
            assert!(!u_sb.is_aligned());
            streambuf_ctor(u_sb);
            write_field(u_sb, std::mem::offset_of!(BasicStreambuf, vtable), custom_vt.as_ptr());

            let mut raw_istr = vec![0u8; 0x18 + std::mem::size_of::<BasicIos>() + 8];
            let u_istr = raw_istr.as_mut_ptr().add(5);
            istream_ctor(u_istr, u_sb, 0, 1);
            let istr_ios = stream_ios(u_istr);
            assert!(!istr_ios.is_aligned());

            // tellg dispatches vtable[10] with (0, cur=1, in=1) into unaligned fpos output.
            let mut raw_pos = [0u8; 24 + 8];
            let u_pos = raw_pos.as_mut_ptr().add(3) as *mut [i64; 3];
            assert!(!u_pos.is_aligned());
            assert_eq!(istream_tellg(u_istr, u_pos), u_pos);
            assert_eq!(std::ptr::read_unaligned(u_pos), [12, 0, 0]);
            assert_eq!(*LAST_SEEKOFF_ARGS.lock().unwrap(), (0, 1, 1));

            // seekg(fpos) clears eofbit first and invokes vtable[11] with mode=in(1).
            ios_setstate(istr_ios, 1, 0); // eofbit
            assert_eq!(ios_good(istr_ios), 0);
            std::ptr::write_unaligned(u_pos, [42, 0, 7]);
            assert_eq!(istream_seekg_pos(u_istr, u_pos), u_istr);
            assert_eq!(ios_good(istr_ios), 1);
            assert_eq!(*LAST_SEEKPOS_ARGS.lock().unwrap(), ([42, 0, 7], 1));
            assert_eq!(CUR_POS.load(Ordering::SeqCst), 42);

            // seekg(off, way) clears eofbit and invokes vtable[10] with (off, way, in=1).
            ios_setstate(istr_ios, 1, 0);
            assert_eq!(istream_seekg(u_istr, -10, 2 /* end */), u_istr);
            assert_eq!(ios_good(istr_ios), 1);
            assert_eq!(*LAST_SEEKOFF_ARGS.lock().unwrap(), (-10, 2, 1));
            assert_eq!(CUR_POS.load(Ordering::SeqCst), 90);

            // seekg(fpos(-1)) sets failbit (2); subsequent tellg returns [-1, 0, 0] and
            // subsequent seekg(pos) does not invoke seekpos while failbit is set.
            std::ptr::write_unaligned(u_pos, [-1, 0, 0]);
            istream_seekg_pos(u_istr, u_pos);
            assert_eq!(read_field::<_, i32>(istr_ios, std::mem::offset_of!(BasicIos, mystate)) & 2, 2);
            let prev_seekpos = SEEKPOS_CALLS.load(Ordering::SeqCst);
            let prev_seekoff = SEEKOFF_CALLS.load(Ordering::SeqCst);
            std::ptr::write_unaligned(u_pos, [5, 0, 0]);
            istream_seekg_pos(u_istr, u_pos);
            assert_eq!(SEEKPOS_CALLS.load(Ordering::SeqCst), prev_seekpos);
            istream_tellg(u_istr, u_pos);
            assert_eq!(std::ptr::read_unaligned(u_pos), [-1, 0, 0]);
            assert_eq!(SEEKOFF_CALLS.load(Ordering::SeqCst), prev_seekoff);

            // Clear failbit and verify null pos sets failbit.
            ios_clear(istr_ios, 0, 0);
            istream_seekg_pos(u_istr, std::ptr::null());
            assert_eq!(read_field::<_, i32>(istr_ios, std::mem::offset_of!(BasicIos, mystate)) & 2, 2);

            ios_dtor(istr_ios);
            streambuf_dtor(u_sb);

            // 5. std::_Execute_once: null validation, retry on failure, single execution on success, unaligned flag.
            unsafe extern "win64" fn once_cb(
                _once: *mut c_void,
                param: *mut c_void,
                _ctx: *mut *mut c_void,
            ) -> i32 {
                let state = &*(param as *const AtomicI32);
                let prev = state.fetch_add(1, Ordering::SeqCst);
                if prev == 0 { 0 } else { 1 } // Fail first attempt, succeed second.
            }

            crate::teb::set_last_error(0);
            assert_eq!(execute_once(std::ptr::null_mut(), Some(once_cb), std::ptr::null_mut()), 0);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_PARAMETER);

            let mut raw_flag = [0u8; 16];
            let u_flag = raw_flag.as_mut_ptr().add(3) as *mut c_void;
            assert!(!(u_flag as *const usize).is_aligned());
            crate::teb::set_last_error(0);
            assert_eq!(execute_once(u_flag, None, std::ptr::null_mut()), 0);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_PARAMETER);

            let calls = AtomicI32::new(0);
            let param = (&calls as *const AtomicI32) as *mut c_void;
            // First call returns 0 (failed init), leaving flag retryable.
            assert_eq!(execute_once(u_flag, Some(once_cb), param), 0);
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            // Second call succeeds and marks once_flag complete.
            assert_eq!(execute_once(u_flag, Some(once_cb), param), 1);
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            // Subsequent calls return 1 without re-running callback.
            assert_eq!(execute_once(u_flag, Some(once_cb), param), 1);
            assert_eq!(execute_once(u_flag, Some(once_cb), param), 1);
            assert_eq!(calls.load(Ordering::SeqCst), 2);
        }
    }

    #[test]
    fn xget_last_error_system_error_metadata_and_lifecycle() {
        unsafe {
            ensure_vtables_registered();
            let (ti, base) = system_error_metadata().expect("reachable relative metadata");
            let attrs = std::ptr::read_unaligned(ti as *const u32);
            let unwind_rva = std::ptr::read_unaligned(ti.add(4) as *const i32);
            let cta_rva = std::ptr::read_unaligned(ti.add(12) as *const i32);
            assert_eq!(attrs, 0);
            assert_ne!(unwind_rva, 0);
            assert_eq!(
                (base as isize + unwind_rva as isize) as usize,
                system_error_unwind_dtor as *const () as usize
            );
            assert!(cta_rva > 0);

            let cta = (base as isize + cta_rva as isize) as *const i32;
            assert_eq!(std::ptr::read_unaligned(cta), 4);

            let expected: [(&str, i32, usize); 4] = [
                (
                    ".?AVsystem_error@std@@",
                    0x28,
                    system_error_copy_ctor as *const () as usize,
                ),
                (
                    ".?AV_System_error@std@@",
                    0x28,
                    ios::system_base_copy_ctor as *const () as usize,
                ),
                (
                    ".?AVruntime_error@std@@",
                    0x18,
                    runtime_error_copy_ctor as *const () as usize,
                ),
                (
                    ".?AVexception@std@@",
                    0x18,
                    exception_copy_ctor as *const () as usize,
                ),
            ];
            let mut copy_fns = [0usize; 4];
            for (i, &(want_name, want_size, want_copy)) in expected.iter().enumerate() {
                let ct_rva = std::ptr::read_unaligned(cta.add(1 + i));
                let ct = (base as isize + ct_rva as isize) as *const u8;
                let props = std::ptr::read_unaligned(ct as *const u32);
                let td_rva = std::ptr::read_unaligned(ct.add(4) as *const i32);
                let pmd = [
                    std::ptr::read_unaligned(ct.add(8) as *const i32),
                    std::ptr::read_unaligned(ct.add(12) as *const i32),
                    std::ptr::read_unaligned(ct.add(16) as *const i32),
                ];
                let sz = std::ptr::read_unaligned(ct.add(20) as *const i32);
                let copy_rva = std::ptr::read_unaligned(ct.add(24) as *const i32);
                assert_eq!(props, 0);
                assert_eq!(pmd, [0, -1, 0]);
                assert_eq!(sz, want_size);
                assert_ne!(copy_rva, 0);
                let copy_va = (base as isize + copy_rva as isize) as usize;
                assert_eq!(copy_va, want_copy);
                copy_fns[i] = copy_va;

                let td = (base as isize + td_rva as isize) as *const u8;
                let got_name = CStr::from_ptr(td.add(16) as *const c_char).to_str().unwrap();
                assert_eq!(got_name, want_name);
            }

            // Construct a heap-allocated StdSystemError for ERROR_ACCESS_DENIED (5 -> EACCES 13).
            let obj = crate::ucrt::heap::calloc(1, std::mem::size_of::<StdSystemError>())
                as *mut StdSystemError;
            assert!(!obj.is_null());
            init_system_error(obj, 5);
            assert_eq!(
                CStr::from_ptr(exception_what(obj.cast())).to_str().unwrap(),
                "permission denied"
            );
            let code: StdErrorCode = read_field(obj, std::mem::offset_of!(StdSystemError, code));
            assert_eq!(code.val, 5);
            assert_eq!(code.cat, &SYSTEM_CATEGORY as *const StdErrorCategory);
            assert_eq!(CStr::from_ptr(system_category_name(code.cat)).to_str().unwrap(), "system");

            // error_category virtuals: default_error_condition, equivalent, message.
            let mut cond = StdErrorCode { val: 0, _pad: 0, cat: std::ptr::null() };
            system_category_default_error_condition(code.cat, &mut cond, 5);
            assert_eq!(cond.val, 13); // EACCES
            assert_eq!(cond.cat, &GENERIC_CATEGORY as *const StdErrorCategory);
            assert_eq!(error_category_equiv_code_int(code.cat, &code, 5), 1);
            assert_eq!(error_category_equiv_int_cond(code.cat, 5, &cond), 1);

            let mut msg_str = [0u8; 32];
            system_category_message(code.cat, &mut msg_str, 5);
            let msg_len = u64::from_le_bytes(msg_str[16..24].try_into().unwrap()) as usize;
            let msg_cap = u64::from_le_bytes(msg_str[24..32].try_into().unwrap()) as usize;
            assert_eq!(msg_len, "permission denied".len());
            assert!(msg_cap >= 16);
            let msg_ptr = u64::from_le_bytes(msg_str[0..8].try_into().unwrap()) as *mut c_void;
            assert_eq!(CStr::from_ptr(msg_ptr.cast()).to_str().unwrap(), "permission denied");
            crate::ucrt::heap::free(msg_ptr);

            // Unmapped Win32 error formats fallback string and preserves system category.
            let mut unmapped_cond = StdErrorCode { val: 0, _pad: 0, cat: std::ptr::null() };
            system_category_default_error_condition(code.cat, &mut unmapped_cond, 99_999);
            assert_eq!(unmapped_cond.val, 99_999);
            assert_eq!(unmapped_cond.cat, &SYSTEM_CATEGORY as *const StdErrorCategory);
            assert_eq!(system_error_message(99_999), "system error 99999");

            // Copy-construct into unaligned catch buffers for all 4 catchable types via ThrowInfo copy_fn RVAs.
            let mut raw_se = [0u8; std::mem::size_of::<StdSystemError>() + 8];
            let u_se = raw_se.as_mut_ptr().add(3) as *mut StdSystemError;
            assert!(!u_se.is_aligned());
            let _ = crate::call_guest8(copy_fns[0], u_se as u64, obj as u64, 0, 0, 0, 0, 0, 0);
            assert_eq!(
                CStr::from_ptr(exception_what(u_se.cast())).to_str().unwrap(),
                "permission denied"
            );
            assert_eq!(
                read_field::<_, StdErrorCode>(u_se, std::mem::offset_of!(StdSystemError, code)).val,
                5
            );
            let type_name = |p: *mut u8| {
                let descriptor = crate::misc::vcruntime140::__RTtypeid(p);
                assert!(!descriptor.is_null());
                CStr::from_ptr(descriptor.add(16).cast()).to_str().unwrap()
            };
            assert_eq!(type_name(u_se.cast()), expected[0].0);
            exception_deleting_dtor(u_se.cast(), 0);
            let _ = crate::call_guest8(copy_fns[1], u_se as u64, obj as u64, 0, 0, 0, 0, 0, 0);
            assert_eq!(type_name(u_se.cast()), expected[1].0);
            assert_eq!(read_field::<_, StdErrorCode>(u_se, std::mem::offset_of!(StdSystemError, code)).val, 5);
            exception_deleting_dtor(u_se.cast(), 0);

            let mut raw_re = [0u8; std::mem::size_of::<StdException>() + 8];
            let u_re = raw_re.as_mut_ptr().add(3) as *mut StdException;
            let _ = crate::call_guest8(copy_fns[2], u_re as u64, obj as u64, 0, 0, 0, 0, 0, 0);
            assert_eq!(
                CStr::from_ptr(exception_what(u_re)).to_str().unwrap(),
                "permission denied"
            );
            assert_eq!(type_name(u_re.cast()), expected[2].0);
            exception_deleting_dtor(u_re, 0);

            let mut raw_ex = [0u8; std::mem::size_of::<StdException>() + 8];
            let u_ex = raw_ex.as_mut_ptr().add(1) as *mut StdException;
            let _ = crate::call_guest8(copy_fns[3], u_ex as u64, obj as u64, 0, 0, 0, 0, 0, 0);
            assert_eq!(
                CStr::from_ptr(exception_what(u_ex)).to_str().unwrap(),
                "permission denied"
            );
            assert_eq!(type_name(u_ex.cast()), expected[3].0);
            exception_deleting_dtor(u_ex, 0);

            // Destroy the original thrown object through vcruntime140::destruct_exception_object.
            let rec = crate::unwind::ExceptionRecord {
                code: crate::unwind::CXX_EXCEPTION,
                flags: crate::unwind::EXCEPTION_NONCONTINUABLE,
                record: std::ptr::null_mut(),
                address: std::ptr::null_mut(),
                number_parameters: 4,
                _pad: 0,
                information: [0x1993_0520, obj as u64, ti as u64, base as u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            };
            crate::misc::vcruntime140::destruct_exception_object(&rec);
        }
    }
}
