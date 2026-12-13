//! Legacy CRT startup and process data, adapted from Wine 12.0-rc2,
//! dlls/msvcrt/{console,data,environ,errno,except,exit,heap,math,thread}.c and
//! dlls/msvcrt/tests/{data,environ}.c.
//! Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen,
//! 1997, 2000 Uwe Bonnes, 2000 Jon Griffiths, 2004 Mike Hearn,
//! 2005 Juan Lang, 2006 Andrew Ziem and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::file::{FindClose, FindFirstFileW, FindNextFileW};
use crate::process;
use crate::strings::{from_ansi, from_wide, leak_ansi_z, leak_wide_z, to_wide_z};
use crate::teb::{OS_BUILD, OS_MAJOR, OS_MINOR};
use crate::types::INVALID_HANDLE_VALUE;
use crate::ucrt::{conio, env, errno, runtime, stdio, time};
use crate::unwind;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

pub use crate::ucrt::runtime::_set_app_type as __set_app_type;

// The generated DLL table casts each item to *const (). Export the address
// of the writable variable itself, including for pointer-valued variables.
pub const __argc: *const () = runtime::DATA_ARGC.0;
pub const __argv: *const () = runtime::DATA_ARGV.0;
pub const __wargv: *const () = runtime::DATA_WARGV.0;
pub const _acmdln: *const () = runtime::DATA_ACMDLN.0;
pub const _wcmdln: *const () = runtime::DATA_WCMDLN.0;
pub const _pgmptr: *const () = runtime::DATA_PGMPTR.0;
pub const _wpgmptr: *const () = runtime::DATA_WPGMPTR.0;
pub const _fmode: *const () = stdio::FMODE.as_ptr().cast();
pub const _commode: *const () = stdio::COMMODE.as_ptr().cast();
pub const _daylight: *const () = time::DAYLIGHT.as_ptr().cast();
pub const _dstbias: *const () = time::DSTBIAS.as_ptr().cast();
pub const _timezone: *const () = time::TIMEZONE.as_ptr().cast();
pub const _tzname: *const () = time::DATA_TZNAME.0;
static HUGE: AtomicU64 = AtomicU64::new(f64::INFINITY.to_bits());
pub const _HUGE: *const () = HUGE.as_ptr().cast();

// These are snapshots of GetVersionExW at CRT load. Later writes to a CRT
// variable do not affect either the PEB or another variable in this group.
static OS_PLATFORM: AtomicU32 = AtomicU32::new(2); // VER_PLATFORM_WIN32_NT
static OS_VER: AtomicU32 = AtomicU32::new(OS_BUILD);
static WIN_MAJOR: AtomicU32 = AtomicU32::new(OS_MAJOR);
static WIN_MINOR: AtomicU32 = AtomicU32::new(OS_MINOR);
static WIN_VER: AtomicU32 = AtomicU32::new((OS_MAJOR << 8) | OS_MINOR);
pub const _osplatform: *const () = OS_PLATFORM.as_ptr().cast();
pub const _osver: *const () = OS_VER.as_ptr().cast();
pub const _winmajor: *const () = WIN_MAJOR.as_ptr().cast();
pub const _winminor: *const () = WIN_MINOR.as_ptr().cast();
pub const _winver: *const () = WIN_VER.as_ptr().cast();

// Wine's _MSVCR_VER=0 CRT does not raise STATUS_INVALID_CRUNTIME_PARAMETER
// when no invalid-parameter handler is installed (errno.c). Versions 80+
// use the fatal default, so keep those imports on the newer handlers.
unsafe fn legacy_invalid() -> i32 {
    errno::set(errno::EINVAL);
    let empty = std::ptr::null();
    super::_invalid_parameter(empty, empty, empty, 0, 0);
    errno::EINVAL
}

unsafe fn version(out: *mut u32, slot: &AtomicU32) -> i32 {
    if out.is_null() {
        return legacy_invalid();
    }
    out.write_unaligned(slot.load(Ordering::Relaxed));
    0
}

pub unsafe extern "win64" fn _get_osplatform(out: *mut u32) -> i32 {
    version(out, &OS_PLATFORM)
}

pub unsafe extern "win64" fn _get_osver(out: *mut u32) -> i32 {
    version(out, &OS_VER)
}

pub unsafe extern "win64" fn _get_winmajor(out: *mut u32) -> i32 {
    version(out, &WIN_MAJOR)
}

pub unsafe extern "win64" fn _get_winminor(out: *mut u32) -> i32 {
    version(out, &WIN_MINOR)
}

pub unsafe extern "win64" fn _get_fmode(out: *mut i32) -> i32 {
    if out.is_null() {
        return legacy_invalid();
    }
    stdio::_get_fmode(out)
}

pub unsafe extern "win64" fn _set_fmode(mode: i32) -> i32 {
    if !matches!(mode, stdio::O_BINARY | stdio::O_TEXT) {
        return legacy_invalid();
    }
    stdio::_set_fmode(mode)
}

pub unsafe extern "win64" fn _get_pgmptr(out: *mut *mut u8) -> i32 {
    if out.is_null() {
        return legacy_invalid();
    }
    runtime::_get_pgmptr(out.cast())
}

pub unsafe extern "win64" fn _get_wpgmptr(out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return legacy_invalid();
    }
    runtime::_get_wpgmptr(out.cast())
}

pub unsafe extern "win64" fn _set_new_mode(mode: i32) -> i32 {
    if !matches!(mode, 0 | 1) {
        legacy_invalid();
        return -1;
    }
    runtime::_set_new_mode(mode)
}

pub unsafe extern "win64" fn _controlfp_s(cur: *mut u32, new: u32, mask: u32) -> i32 {
    if runtime::invalid_controlfp(new, mask) {
        // The invalid-parameter handler may itself change the control word.
        let error = legacy_invalid();
        if !cur.is_null() {
            cur.write_unaligned(runtime::_controlfp(0, 0));
        }
        return error;
    }
    runtime::_controlfp_s(cur, new, mask)
}

pub unsafe extern "win64" fn _cgets(buffer: *mut u8) -> *mut u8 {
    if buffer.is_null() {
        legacy_invalid();
        return std::ptr::null_mut();
    }
    conio::_cgets(buffer)
}

pub unsafe extern "win64" fn _cputs(text: *const u8) -> i32 {
    if text.is_null() {
        legacy_invalid();
        return -1;
    }
    runtime::_cputs(text)
}

pub unsafe extern "win64" fn _cputws(text: *const u16) -> i32 {
    if text.is_null() {
        legacy_invalid();
        return -1;
    }
    conio::_cputws(text)
}

// Legacy start routines use process-only validation and do not acquire an
// extra module reference. Handle ownership belongs to the shared CRT path.
pub unsafe extern "win64" fn _beginthread(
    start: Option<unsafe extern "win64" fn(*mut c_void)>,
    stack: u32,
    arg: *mut c_void,
) -> usize {
    runtime::beginthread_impl(start, stack, arg, true)
}

pub unsafe extern "win64" fn _beginthreadex(
    sec: *mut c_void,
    stack: u32,
    start: Option<crate::thread::ThreadProc>,
    arg: *mut c_void,
    flags: u32,
    tid: *mut u32,
) -> usize {
    runtime::beginthreadex_impl(sec, stack, start, arg, flags, tid, true)
}

// _environ starts out equal to __initenv. The wide table appears on the
// first wide CRT operation, capturing the environment as it exists then.
// Keep these slots separate from the UCRT's immutable startup snapshots.
static INITENV: AtomicUsize = AtomicUsize::new(0);
static WINITENV: AtomicUsize = AtomicUsize::new(0);
static WENVIRON: AtomicUsize = AtomicUsize::new(0);
static LATEST_WIDE: Mutex<usize> = Mutex::new(0);
pub const __initenv: *const () = INITENV.as_ptr().cast();
pub const __winitenv: *const () = WINITENV.as_ptr().cast();
pub const _environ: *const () = runtime::DATA_ENVIRON.0;
pub const _wenviron: *const () = WENVIRON.as_ptr().cast();

/// Called under the UCRT environment table lock. Old arrays remain valid
/// for the process lifetime, including the two initial CRT snapshots.
pub(crate) fn publish_environment(narrow: usize, wide: usize, initial: bool) {
    let mut latest = crate::thread::defer_lock(&LATEST_WIDE);
    *latest = wide;
    if initial {
        INITENV.store(narrow, Ordering::Release);
        WINITENV.store(0, Ordering::Release);
        WENVIRON.store(0, Ordering::Release);
    } else if WINITENV.load(Ordering::Acquire) != 0 {
        WENVIRON.store(wide, Ordering::Release);
    }
}

pub(super) fn wide_environment() -> *mut *mut u16 {
    // Lock ordering is UCRT first. No guest callback runs under either lock.
    runtime::init_environment_exports();
    let latest = crate::thread::defer_lock(&LATEST_WIDE);
    if WINITENV.load(Ordering::Acquire) == 0 {
        WINITENV.store(*latest, Ordering::Release);
        WENVIRON.store(*latest, Ordering::Release);
    }
    WENVIRON.load(Ordering::Acquire) as *mut *mut u16
}

pub unsafe extern "win64" fn __p___initenv() -> *mut *mut *mut u8 {
    INITENV.as_ptr().cast()
}

pub unsafe extern "win64" fn __p___winitenv() -> *mut *mut *mut u16 {
    WINITENV.as_ptr().cast()
}

pub unsafe extern "win64" fn __p__wenviron() -> *mut *mut *mut u16 {
    WENVIRON.as_ptr().cast()
}

pub unsafe extern "win64" fn _get_environ(out: *mut *mut *mut u8) {
    if out.is_null() {
        errno::set(errno::EINVAL);
        return;
    }
    out.write_unaligned(runtime::current_environ().0);
}

pub unsafe extern "win64" fn _get_wenviron(out: *mut *mut *mut u16) {
    if out.is_null() {
        errno::set(errno::EINVAL);
        return;
    }
    // Reading this variable alone does not initialize the wide table.
    out.write_unaligned(WENVIRON.load(Ordering::Acquire) as *mut *mut u16);
}

pub unsafe extern "win64" fn getenv(name: *const u8) -> *mut u8 {
    if name.is_null() {
        legacy_invalid();
        return std::ptr::null_mut();
    }
    env::getenv(name)
}

pub unsafe extern "win64" fn _wgetenv(name: *const u16) -> *mut u16 {
    if name.is_null() {
        legacy_invalid();
        return std::ptr::null_mut();
    }
    wide_environment();
    env::_wgetenv(name)
}

// A mismatched buffer and capacity is an error even when the variable
// does not exist. The CRT writes zero to a supplied length first.
unsafe fn valid_buffer<T>(len: *mut usize, buf: *mut T, count: usize) -> bool {
    if len.is_null() {
        return false;
    }
    if buf.is_null() != (count == 0) {
        len.write_unaligned(0);
        return false;
    }
    true
}

pub unsafe extern "win64" fn getenv_s(
    len: *mut usize,
    buf: *mut u8,
    count: usize,
    name: *const u8,
) -> i32 {
    if !valid_buffer(len, buf, count) {
        return legacy_invalid();
    }
    env::getenv_s(len, buf, count, name)
}

pub unsafe extern "win64" fn _wgetenv_s(
    len: *mut usize,
    buf: *mut u16,
    count: usize,
    name: *const u16,
) -> i32 {
    if !valid_buffer(len, buf, count) {
        return legacy_invalid();
    }
    if !name.is_null() {
        wide_environment();
    }
    env::_wgetenv_s(len, buf, count, name)
}

pub unsafe extern "win64" fn _wputenv(s: *const u16) -> i32 {
    if !s.is_null() && from_wide(s).contains('=') {
        wide_environment();
    }
    env::_wputenv(s)
}

pub unsafe extern "win64" fn _putenv_s(name: *const u8, value: *const u8) -> i32 {
    if name.is_null() || value.is_null() {
        return legacy_invalid();
    }
    env::_putenv_s(name, value)
}

pub unsafe extern "win64" fn _wputenv_s(name: *const u16, value: *const u16) -> i32 {
    if name.is_null() || value.is_null() {
        return legacy_invalid();
    }
    wide_environment();
    env::_wputenv_s(name, value)
}

// FindFirstFileW enforces the guest mount table and DOS wildcard matching.
// Only the final component expands. Keep the original path separators.
unsafe fn expand_arguments(cmdline: &str) -> Option<Vec<String>> {
    if !cmdline.contains(['*', '?']) {
        return None;
    }
    let mut result = Vec::new();
    let mut matched = false;
    for arg in process::split_cmdline(cmdline) {
        let start = arg.rfind(['\\', '/']).map_or(0, |i| i + 1);
        let before = result.len();
        if arg[start..].contains(['*', '?']) {
            // WIN32_FIND_DATAW is 592 bytes. cFileName begins at byte 44.
            let mut data = [0u16; 296];
            let h = FindFirstFileW(to_wide_z(&arg).as_ptr(), data.as_mut_ptr().cast());
            if h != INVALID_HANDLE_VALUE {
                loop {
                    let name = from_wide(data.as_ptr().add(22));
                    if name != "." && name != ".." {
                        result.push(format!("{}{name}", &arg[..start]));
                        matched = true;
                    }
                    if FindNextFileW(h, data.as_mut_ptr().cast()) == 0 {
                        break;
                    }
                }
                FindClose(h);
            }
        }
        if result.len() == before {
            result.push(arg);
        }
    }
    matched.then_some(result)
}

// The guest may retain argv from an earlier invocation. Like the UCRT
// originals, these are process-lifetime allocations. Re-scan on every
// expansion but reuse the storage when the resulting arguments repeat.
type ArgTables = HashMap<Vec<String>, (usize, usize)>;
static EXPANDED: Mutex<Option<ArgTables>> = Mutex::new(None);

fn argument_tables(args: &[String]) -> Result<(usize, usize), i32> {
    let size = args.len().checked_add(1).ok_or(errno::E2BIG)?;
    let mut a = Vec::new();
    let mut w = Vec::new();
    a.try_reserve_exact(size).map_err(|_| errno::ENOMEM)?;
    w.try_reserve_exact(size).map_err(|_| errno::ENOMEM)?;
    for arg in args {
        a.push(leak_ansi_z(arg));
        w.push(leak_wide_z(arg));
    }
    a.push(std::ptr::null_mut());
    w.push(std::ptr::null_mut());
    Ok((
        a.leak().as_mut_ptr() as usize,
        w.leak().as_mut_ptr() as usize,
    ))
}

pub(crate) unsafe fn configure_argv(expand: bool) -> Result<(i32, usize, usize), i32> {
    let cfg = process::try_config().ok_or(errno::EINVAL)?;
    runtime::init_data_exports();
    let expanded = if expand {
        expand_arguments(&cfg.cmdline)
    } else {
        None
    };
    // Defer guest thread termination until the tables and count have all
    // been published and the lock has been released.
    let mut guard = crate::thread::defer_lock(&EXPANDED);
    let (count, a, w) = if let Some(args) = expanded {
        let tables = guard.get_or_insert_with(HashMap::new);
        let count = i32::try_from(args.len()).map_err(|_| errno::E2BIG)?;
        let (a, w) = if let Some(&pair) = tables.get(&args) {
            pair
        } else {
            tables.try_reserve(1).map_err(|_| errno::ENOMEM)?;
            let pair = argument_tables(&args)?;
            tables.insert(args, pair);
            pair
        };
        (count, a, w)
    } else {
        let (count, a, w) = runtime::initial_argv();
        (count, a as usize, w as usize)
    };

    // Both encodings share a single count. Publish them together without
    // modifying the original pointer arrays or dereferencing guest input.
    runtime::__p___argv().write_unaligned(a);
    runtime::__p___wargv().write_unaligned(w);
    runtime::__p___argc().write_unaligned(count);
    Ok((count, a, w))
}

unsafe fn main_args<T>(
    argc: *mut i32,
    argv: *mut *mut *mut T,
    envp: *mut *mut *mut T,
    expand: i32,
    new_mode: *const i32,
    wide: bool,
    set_new_mode: unsafe extern "win64" fn(i32) -> i32,
) -> i32 {
    if argc.is_null() || argv.is_null() || envp.is_null() {
        errno::set(errno::EINVAL);
        return -1;
    }
    let (count, a, w) = match configure_argv(expand != 0) {
        Ok(data) => data,
        Err(e) => {
            errno::set(e);
            return -1;
        }
    };
    let environment = if wide {
        wide_environment().cast::<*mut T>()
    } else {
        runtime::current_environ().0.cast::<*mut T>()
    };
    argc.write_unaligned(count);
    argv.write_unaligned(if wide { w } else { a } as *mut *mut T);
    envp.write_unaligned(environment);
    if !new_mode.is_null() {
        set_new_mode(new_mode.read_unaligned());
    }
    0
}

pub unsafe extern "win64" fn __getmainargs(
    argc: *mut i32,
    argv: *mut *mut *mut u8,
    envp: *mut *mut *mut u8,
    expand: i32,
    new_mode: *const i32,
) -> i32 {
    main_args(argc, argv, envp, expand, new_mode, false, _set_new_mode)
}

pub unsafe extern "win64" fn __wgetmainargs(
    argc: *mut i32,
    argv: *mut *mut *mut u16,
    envp: *mut *mut *mut u16,
    expand: i32,
    new_mode: *const i32,
) -> i32 {
    main_args(argc, argv, envp, expand, new_mode, true, _set_new_mode)
}

pub unsafe extern "win64" fn abort() -> ! {
    // The system CRT has neither _set_abort_behavior nor fast fail.
    runtime::raise(runtime::SIGABRT);
    runtime::_exit(3)
}

// Wine exit.c builds the release CRT with different message and fast-fail
// branches for each generation. The same mask bits can be read and updated
// even on versions where abort() itself does not inspect them.
pub(crate) struct AbortBehavior {
    flags: AtomicU32,
    version: u32,
}

impl AbortBehavior {
    const WRITE_ABORT_MSG: u32 = 1;
    const CALL_REPORTFAULT: u32 = 2;

    pub(crate) const fn new(version: u32) -> Self {
        // The release UCRT enables reporting alone. VC80 through VC120
        // expose both bits initially, including when one has no effect.
        let flags = if version >= 140 {
            Self::CALL_REPORTFAULT
        } else {
            Self::WRITE_ABORT_MSG | Self::CALL_REPORTFAULT
        };
        Self {
            flags: AtomicU32::new(flags),
            version,
        }
    }

    pub(crate) fn set(&self, flags: u32, mask: u32) -> u32 {
        self.flags
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                Some((old & !mask) | (flags & mask))
            })
            .unwrap()
    }

    fn show_message(&self) -> bool {
        matches!(self.version, 80 | 90 | 120)
            && self.flags.load(Ordering::Relaxed) & Self::WRITE_ABORT_MSG != 0
    }

    fn report_fault(&self) -> bool {
        self.version >= 110 && self.flags.load(Ordering::Relaxed) & Self::CALL_REPORTFAULT != 0
    }

    pub(crate) unsafe fn abort(&self, host: *const ()) -> ! {
        if self.show_message() {
            if use_message_box() {
                error_dialog("Runtime error!", "abnormal program termination", 0);
            } else {
                runtime::_cputs(b"\nabnormal program termination\n\0".as_ptr());
            }
        }
        if self.version >= 140 {
            // The release UCRT skips SIG_DFL so it can report the failure.
            runtime::raise_abrt_if_installed();
        } else {
            runtime::raise(runtime::SIGABRT);
        }
        // A returning handler may have changed the flag.
        if self.report_fault() {
            FatalError::Abort.terminate(host);
        }
        runtime::_exit(3)
    }
}

enum FatalError {
    Abort,
    InvalidArgument,
    StackCookie(usize),
}

impl FatalError {
    // Report the guest call site. On Win64 __report_gsfailure takes the
    // cookie in RCX, while the fast-fail reason is ExceptionInformation[0].
    fn record(&self, ctx: &mut unwind::Context) -> unwind::ExceptionRecord {
        const FAST_FAIL_STACK_COOKIE_CHECK_FAILURE: u64 = 2;
        const FAST_FAIL_INVALID_ARG: u64 = 5;
        const FAST_FAIL_FATAL_APP_EXIT: u64 = 7;
        let reason = match *self {
            Self::Abort => FAST_FAIL_FATAL_APP_EXIT,
            Self::InvalidArgument => FAST_FAIL_INVALID_ARG,
            Self::StackCookie(cookie) => {
                ctx.gpr[unwind::RCX] = cookie as u64;
                FAST_FAIL_STACK_COOKIE_CHECK_FAILURE
            }
        };
        let mut rec =
            unwind::guest_exception_record(unwind::STATUS_STACK_BUFFER_OVERRUN, ctx.rip, &[reason]);
        rec.flags = unwind::EXCEPTION_NONCONTINUABLE;
        rec
    }

    unsafe fn terminate(self, host: *const ()) -> ! {
        let mut ctx = unwind::Context::zeroed();
        if unwind::guest_caller_context(host as usize, &mut ctx).is_none() {
            if let Some(guest) = crate::crash::capture_guest_context() {
                ctx = guest;
            } else {
                unwind::RtlCaptureContext(&mut ctx);
            }
        }
        let rec = self.record(&mut ctx);
        let title = match self {
            Self::Abort => "abort(): FAST_FAIL_FATAL_APP_EXIT",
            Self::InvalidArgument => "__fastfail: FAST_FAIL_INVALID_ARG",
            Self::StackCookie(_) => "__report_gsfailure: FAST_FAIL_STACK_COOKIE_CHECK_FAILURE",
        };
        // User-mode fast fail bypasses vectored, frame-based and unhandled
        // exception filters. Use the ordinary local report and NT exit path.
        crate::crash::report(title, Some(&rec), &ctx);
        process::exit_process(rec.code)
    }
}

/// For guest CRT routines that explicitly issue __fastfail(FAST_FAIL_INVALID_ARG).
/// Supply the exporting function's address so the report identifies its caller.
pub(crate) unsafe fn fast_fail_invalid_arg(host: *const ()) -> ! {
    FatalError::InvalidArgument.terminate(host)
}

// Microsoft /GS, AMD64 process.h calling convention. Windows 8 and later
// terminate via __fastfail, including the runtime's Windows 10 guest.
pub unsafe extern "win64" fn __report_gsfailure(cookie: usize) -> ! {
    FatalError::StackCookie(cookie).terminate(__report_gsfailure as *const ())
}

macro_rules! abort_exports {
    ($version:literal) => {
        static ABORT_BEHAVIOR: super::AbortBehavior = super::AbortBehavior::new($version);

        pub unsafe extern "win64" fn _set_abort_behavior(flags: u32, mask: u32) -> u32 {
            ABORT_BEHAVIOR.set(flags, mask)
        }

        pub unsafe extern "win64" fn abort() -> ! {
            ABORT_BEHAVIOR.abort(abort as *const ())
        }

        const DLL: &str = concat!("msvcr", stringify!($version), ".dll");

        pub unsafe extern "win64" fn _assert(expr: *const u8, file: *const u8, line: u32) {
            super::assert_failure(
                &super::from_ansi(expr),
                &super::from_ansi(file),
                line,
                abort,
                (_assert as *const (), DLL, "_assert"),
            )
        }

        pub unsafe extern "win64" fn _wassert(expr: *const u16, file: *const u16, line: u32) {
            super::assert_failure(
                &super::from_wide(expr),
                &super::from_wide(file),
                line,
                abort,
                (_wassert as *const (), DLL, "_wassert"),
            )
        }
    };
}

pub(crate) mod vc80 {
    abort_exports!(80);
}
pub(crate) mod vc90 {
    abort_exports!(90);
}
pub(crate) mod vc100 {
    abort_exports!(100);
}
pub(crate) mod vc110 {
    abort_exports!(110);
}

// MSVCR80 through MSVCR120 have a fatal default for invalid parameters but
// predate UCRT's per-thread override. Validate before entering shared code so
// neither that override nor the pre-80 default can handle a versioned call.
pub(crate) mod vc120 {
    use super::*;
    abort_exports!(120);

    fn invalid(name: &str) -> i32 {
        errno::set(errno::EINVAL);
        crate::msvcrt::compat::msvcr120_invalid_parameter(name);
        errno::EINVAL
    }

    pub unsafe extern "win64" fn signal(number: i32, handler: usize) -> usize {
        // signal_impl rejects SIG_ERR before installation. It can never
        // appear as the previous disposition of a valid signal.
        let old = runtime::signal_impl(number, handler, true);
        if old == usize::MAX {
            invalid("signal");
        }
        old
    }

    pub unsafe extern "win64" fn raise(number: i32) -> i32 {
        // Returning handlers and SIG_IGN yield zero. The only -1 is an
        // invalid signal number, independent of a handler's return register.
        let status = runtime::raise_impl(number, true);
        if status == -1 {
            invalid("raise");
        }
        status
    }

    pub unsafe extern "win64" fn _get_fmode(out: *mut i32) -> i32 {
        if out.is_null() {
            return invalid("_get_fmode");
        }
        stdio::_get_fmode(out)
    }

    pub unsafe extern "win64" fn _set_fmode(mode: i32) -> i32 {
        // VS 2008 and 2013 document _O_WTEXT in the accepted set. Wine
        // data.c leaves that case as a TODO for its shared implementation.
        if !matches!(mode, stdio::O_BINARY | stdio::O_TEXT | stdio::O_WTEXT) {
            return invalid("_set_fmode");
        }
        stdio::_set_fmode(mode)
    }

    pub unsafe extern "win64" fn _get_pgmptr(out: *mut *mut u8) -> i32 {
        if out.is_null() {
            return invalid("_get_pgmptr");
        }
        runtime::_get_pgmptr(out.cast())
    }

    pub unsafe extern "win64" fn _get_wpgmptr(out: *mut *mut u16) -> i32 {
        if out.is_null() {
            return invalid("_get_wpgmptr");
        }
        runtime::_get_wpgmptr(out.cast())
    }

    pub unsafe extern "win64" fn _set_new_mode(mode: i32) -> i32 {
        if !matches!(mode, 0 | 1) {
            invalid("_set_new_mode");
            return -1;
        }
        runtime::_set_new_mode(mode)
    }

    pub unsafe extern "win64" fn _controlfp_s(cur: *mut u32, new: u32, mask: u32) -> i32 {
        if runtime::invalid_controlfp(new, mask) {
            let error = invalid("_controlfp_s");
            if !cur.is_null() {
                cur.write_unaligned(runtime::_controlfp(0, 0));
            }
            return error;
        }
        runtime::_controlfp_s(cur, new, mask)
    }

    pub unsafe extern "win64" fn _cgets(buffer: *mut u8) -> *mut u8 {
        if buffer.is_null() {
            invalid("_cgets");
            return std::ptr::null_mut();
        }
        conio::_cgets(buffer)
    }

    pub unsafe extern "win64" fn _cgetws(buffer: *mut u16) -> *mut u16 {
        if buffer.is_null() {
            invalid("_cgetws");
            return std::ptr::null_mut();
        }
        conio::_cgetws(buffer)
    }

    unsafe fn valid_read<T: From<u8>>(buffer: *mut T, size: usize, read: *mut usize) -> bool {
        if !conio::valid_console_buffer(buffer, size) {
            return false;
        }
        // A valid buffer is cleared before reporting a missing count.
        if read.is_null() {
            buffer.write_unaligned(0.into());
            return false;
        }
        true
    }

    pub unsafe extern "win64" fn _cgets_s(buffer: *mut u8, size: usize, read: *mut usize) -> i32 {
        if !valid_read(buffer, size, read) {
            return invalid("_cgets_s");
        }
        conio::_cgets_s(buffer, size, read)
    }

    pub unsafe extern "win64" fn _cgetws_s(buffer: *mut u16, size: usize, read: *mut usize) -> i32 {
        if !valid_read(buffer, size, read) {
            return invalid("_cgetws_s");
        }
        conio::_cgetws_s(buffer, size, read)
    }

    pub unsafe extern "win64" fn _cputs(text: *const u8) -> i32 {
        if text.is_null() {
            invalid("_cputs");
            return -1;
        }
        runtime::_cputs(text)
    }

    pub unsafe extern "win64" fn _cputws(text: *const u16) -> i32 {
        if text.is_null() {
            invalid("_cputws");
            return -1;
        }
        conio::_cputws(text)
    }

    pub unsafe extern "win64" fn _beginthread(
        start: Option<unsafe extern "win64" fn(*mut c_void)>,
        stack: u32,
        arg: *mut c_void,
    ) -> usize {
        if start.is_none() {
            invalid("_beginthread");
            return usize::MAX;
        }
        runtime::beginthread_impl(start, stack, arg, true)
    }

    pub unsafe extern "win64" fn _beginthreadex(
        sec: *mut c_void,
        stack: u32,
        start: Option<crate::thread::ThreadProc>,
        arg: *mut c_void,
        flags: u32,
        tid: *mut u32,
    ) -> usize {
        if start.is_none() {
            invalid("_beginthreadex");
            return 0;
        }
        runtime::beginthreadex_impl(sec, stack, start, arg, flags, tid, true)
    }

    pub unsafe extern "win64" fn getenv(name: *const u8) -> *mut u8 {
        if name.is_null() {
            invalid("getenv");
            return std::ptr::null_mut();
        }
        env::getenv(name)
    }

    pub unsafe extern "win64" fn _wgetenv(name: *const u16) -> *mut u16 {
        if name.is_null() {
            invalid("_wgetenv");
            return std::ptr::null_mut();
        }
        wide_environment();
        env::_wgetenv(name)
    }

    pub unsafe extern "win64" fn getenv_s(
        len: *mut usize,
        buf: *mut u8,
        count: usize,
        name: *const u8,
    ) -> i32 {
        if !valid_buffer(len, buf, count) {
            return invalid("getenv_s");
        }
        env::getenv_s(len, buf, count, name)
    }

    pub unsafe extern "win64" fn _wgetenv_s(
        len: *mut usize,
        buf: *mut u16,
        count: usize,
        name: *const u16,
    ) -> i32 {
        if !valid_buffer(len, buf, count) {
            return invalid("_wgetenv_s");
        }
        if !name.is_null() {
            wide_environment();
        }
        env::_wgetenv_s(len, buf, count, name)
    }

    pub unsafe extern "win64" fn _dupenv_s(
        out: *mut *mut u8,
        len: *mut usize,
        name: *const u8,
    ) -> i32 {
        if out.is_null() || name.is_null() {
            return invalid("_dupenv_s");
        }
        env::_dupenv_s(out, len, name)
    }

    pub unsafe extern "win64" fn _wdupenv_s(
        out: *mut *mut u16,
        len: *mut usize,
        name: *const u16,
    ) -> i32 {
        if out.is_null() || name.is_null() {
            return invalid("_wdupenv_s");
        }
        wide_environment();
        env::_wdupenv_s(out, len, name)
    }

    pub unsafe extern "win64" fn _putenv_s(name: *const u8, value: *const u8) -> i32 {
        if name.is_null() || value.is_null() {
            return invalid("_putenv_s");
        }
        env::_putenv_s(name, value)
    }

    pub unsafe extern "win64" fn _wputenv_s(name: *const u16, value: *const u16) -> i32 {
        if name.is_null() || value.is_null() {
            return invalid("_wputenv_s");
        }
        wide_environment();
        env::_wputenv_s(name, value)
    }

    pub unsafe extern "win64" fn __getmainargs(
        argc: *mut i32,
        argv: *mut *mut *mut u8,
        envp: *mut *mut *mut u8,
        expand: i32,
        new_mode: *const i32,
    ) -> i32 {
        main_args(argc, argv, envp, expand, new_mode, false, _set_new_mode)
    }

    pub unsafe extern "win64" fn __wgetmainargs(
        argc: *mut i32,
        argv: *mut *mut *mut u16,
        envp: *mut *mut *mut u16,
        expand: i32,
        new_mode: *const i32,
    ) -> i32 {
        main_args(argc, argv, envp, expand, new_mode, true, _set_new_mode)
    }
}

pub unsafe extern "win64" fn __GetMainArgs(
    argc: *mut i32,
    argv: *mut *mut *mut u8,
    envp: *mut *mut *mut u8,
    expand: i32,
) {
    __getmainargs(argc, argv, envp, expand, &0);
}

// _aexit_rtn is an exported function pointer. Its initial value is the
// same _exit entry already registered by the loader for ucrtbase.dll.
static AEXIT_RTN: AtomicPtr<()> = AtomicPtr::new(runtime::_exit as *const () as *mut ());
pub const _aexit_rtn: *const () = AEXIT_RTN.as_ptr().cast();

unsafe fn use_message_box() -> bool {
    let mode = runtime::_set_error_mode(3); // _REPORT_ERRMODE only queries.
    mode == 2 || (mode == 0 && runtime::_query_app_type() == 2)
}

unsafe fn error_dialog(heading: &str, detail: &str, buttons: u32) -> i32 {
    let exe = process::try_config().map_or("", |cfg| cfg.exe_path.as_str());
    let msg = to_wide_z(&format!("{heading}\n\nProgram: {exe}\n{detail}"));
    let caption = to_wide_z("C++ Runtime Library");
    crate::user32::misc::MessageBoxW(
        std::ptr::null_mut(),
        msg.as_ptr(),
        caption.as_ptr(),
        0x10 | buttons, // MB_ICONERROR
    )
}

unsafe fn print_error(text: &str) {
    for bytes in text.as_bytes().chunks(i32::MAX as usize) {
        stdio::_write(2, bytes.as_ptr().cast(), bytes.len() as u32);
    }
}

unsafe fn report_runtime_error(code: i32) {
    if use_message_box() {
        error_dialog("Runtime error!", &format!("Error: R60{code}"), 0);
    } else {
        print_error(&format!("\nruntime error R60{code}\n"));
    }
}

fn assertion_text(expr: &str, file: &str, line: u32, dialog: bool, dll: &str) -> String {
    if dialog {
        format!("File: {file}\nLine: {line}\n\nExpression: \"{expr}\"")
    } else {
        let end = if dll == "ucrtbase.dll" { "\n" } else { "\n\n" };
        format!("Assertion failed: {expr}, file {file}, line {line}{end}")
    }
}

pub(crate) unsafe fn assert_failure(
    expr: &str,
    file: &str,
    line: u32,
    abort: unsafe extern "win64" fn() -> !,
    (host, dll, name): (*const (), &str, &str),
) {
    let dialog = use_message_box();
    let text = assertion_text(expr, file, line, dialog, dll);
    if dialog {
        // Windows offers Abort, Retry (debug break), and Ignore. The Wine
        // debugger prompt is specific to Wine's own host environment.
        match error_dialog("Assertion failed!", &text, 2) {
            4 => {
                // IDRETRY raises the guest breakpoint, never a host trap.
                return unwind::raise_export_exception(
                    host as usize,
                    dll,
                    name,
                    unwind::STATUS_BREAKPOINT,
                    &[],
                );
            }
            5 => return, // IDIGNORE
            _ => {
                // The dialog already reported the assertion. Wine's GUI
                // path skips the additional abort message and fast-fail.
                runtime::raise(runtime::SIGABRT);
                runtime::_exit(3)
            }
        }
    }
    print_error(&text);
    abort()
}

pub unsafe extern "win64" fn _assert(expr: *const u8, file: *const u8, line: u32) {
    assert_failure(
        &from_ansi(expr),
        &from_ansi(file),
        line,
        abort,
        (_assert as *const (), "msvcrt.dll", "_assert"),
    )
}

pub unsafe extern "win64" fn _wassert(expr: *const u16, file: *const u16, line: u32) {
    assert_failure(
        &from_wide(expr),
        &from_wide(file),
        line,
        abort,
        (_wassert as *const (), "msvcrt.dll", "_wassert"),
    )
}

pub(crate) unsafe fn legacy_runtime_error(code: i32, slot: &AtomicPtr<()>) -> u64 {
    report_runtime_error(code);
    let callback = slot.load(Ordering::Acquire);
    if callback.is_null() || callback.cast_const() == runtime::_exit as *const () {
        runtime::_exit(255);
    }
    crate::call_guest8(callback as usize, 255, 0, 0, 0, 0, 0, 0, 0)
}

pub unsafe extern "win64" fn _amsg_exit(code: i32) {
    legacy_runtime_error(code, &AEXIT_RTN);
}

// The versioned DLL has no writable _aexit_rtn export.
pub unsafe extern "win64" fn msvcr120_amsg_exit(code: i32) -> ! {
    report_runtime_error(code);
    runtime::_exit(255)
}

pub(crate) unsafe fn run_purecall_handler() {
    // _set_purecall_handler is process-wide and shared with VCRUNTIME.
    // A callback may itself change the error mode or the exit handler.
    let handler = runtime::_get_purecall_handler();
    if handler != 0 {
        crate::call_guest8(handler, 0, 0, 0, 0, 0, 0, 0, 0);
    }
}

pub unsafe extern "win64" fn _purecall() -> i32 {
    run_purecall_handler();
    // The compiler declares an int return, but ordinary execution terminates.
    // If a guest-supplied exit routine returns, preserve its low EAX.
    legacy_runtime_error(25, &AEXIT_RTN) as i32
}

pub unsafe extern "win64" fn msvcr120_purecall() -> i32 {
    run_purecall_handler();
    msvcr120_amsg_exit(25)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn export(name: &str) -> *const () {
        crate::lookup("msvcrt.dll", name).unwrap_or_else(|| panic!("missing msvcrt.dll!{name}"))
    }

    unsafe fn value<T: Copy>(name: &str) -> T {
        export(name).cast::<T>().read_unaligned()
    }

    #[test]
    fn version_exports_use_the_actual_writable_slots() {
        static INVALID: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn handler(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            INVALID.fetch_add(1, Ordering::Relaxed);
            0
        }
        type Getter = unsafe extern "win64" fn(*mut u32) -> i32;
        let mut guarded = [0xa5u8; 6];
        unsafe {
            assert_eq!(value::<u32>("_winver"), (OS_MAJOR << 8) | OS_MINOR);
            assert_eq!(value::<f64>("_HUGE"), f64::INFINITY);
            for (data, function, expected) in [
                ("_osplatform", "_get_osplatform", 2),
                ("_osver", "_get_osver", OS_BUILD),
                ("_winmajor", "_get_winmajor", OS_MAJOR),
                ("_winminor", "_get_winminor", OS_MINOR),
            ] {
                let slot = export(data).cast_mut().cast::<u32>();
                assert_eq!(slot.read_unaligned(), expected);
                let get: Getter = std::mem::transmute(export(function));
                let out = guarded.as_mut_ptr().add(1).cast::<u32>();
                assert_eq!(get(out), 0);
                assert_eq!(out.read_unaligned(), expected);
                slot.write_unaligned(0x8000_0011);
                let result = get(out);
                slot.write_unaligned(expected);
                assert_eq!(result, 0);
                assert_eq!(out.read_unaligned(), 0x8000_0011);
                assert_eq!((guarded[0], guarded[5]), (0xa5, 0xa5));

                let old_errno = errno::get();
                let old = runtime::_set_invalid_parameter_handler(handler as *const () as usize);
                INVALID.store(0, Ordering::Relaxed);
                let failure = (get(null_mut()), errno::get());
                runtime::_set_invalid_parameter_handler(old);
                errno::set(old_errno);
                assert_eq!(failure, (errno::EINVAL, errno::EINVAL));
                assert_eq!(INVALID.load(Ordering::Relaxed), 1);
            }
        }
    }

    #[test]
    fn legacy_invalid_arguments_preserve_mode_without_a_handler() {
        // A routing regression to UCRT would make these invalid inputs fatal.
        for (name, expected) in [
            ("_get_fmode", _get_fmode as *const ()),
            ("_set_fmode", _set_fmode as *const ()),
            ("?_set_new_mode@@YAHH@Z", _set_new_mode as *const ()),
            ("_cgets", _cgets as *const ()),
            ("_cputs", _cputs as *const ()),
            ("_cputws", _cputws as *const ()),
        ] {
            assert_eq!(export(name), expected, "{name}");
        }
        assert_eq!(
            crate::lookup("crtdll.dll", "_cgets"),
            Some(_cgets as *const ())
        );
        unsafe {
            let old = runtime::_set_invalid_parameter_handler(0);
            let saved_errno = errno::get();
            let saved_mode = stdio::FMODE.load(Ordering::Relaxed);
            let saved_new = runtime::_query_new_mode();
            let get: unsafe extern "win64" fn(*mut i32) -> i32 =
                std::mem::transmute(export("_get_fmode"));
            let set: unsafe extern "win64" fn(i32) -> i32 =
                std::mem::transmute(export("_set_fmode"));
            let new_mode: unsafe extern "win64" fn(i32) -> i32 =
                std::mem::transmute(export("?_set_new_mode@@YAHH@Z"));
            let cputs: unsafe extern "win64" fn(*const u8) -> i32 =
                std::mem::transmute(export("_cputs"));
            let cputws: unsafe extern "win64" fn(*const u16) -> i32 =
                std::mem::transmute(export("_cputws"));
            let cgets: unsafe extern "win64" fn(*mut u8) -> *mut u8 =
                std::mem::transmute(export("_cgets"));
            let mut len = usize::MAX;
            let result = [
                _get_osver(null_mut()),
                _get_pgmptr(null_mut()),
                _get_wpgmptr(null_mut()),
                get(null_mut()),
                set(0),
                getenv_s(null_mut(), null_mut(), 0, null()),
                _wgetenv_s(&mut len, null_mut(), 1, null()),
                _putenv_s(null(), null()),
                _wputenv_s(null(), null()),
            ];
            let failures = [new_mode(-1), cputs(null()), cputws(null())];
            let input = cgets(null_mut());
            let after = (
                errno::get(),
                stdio::FMODE.load(Ordering::Relaxed),
                runtime::_query_new_mode(),
            );
            runtime::_set_invalid_parameter_handler(old);
            errno::set(saved_errno);
            assert_eq!(result, [errno::EINVAL; 9]);
            assert_eq!(len, 0);
            assert_eq!(failures, [-1; 3]);
            assert!(input.is_null());
            assert_eq!(after, (errno::EINVAL, saved_mode, saved_new));
        }
    }

    #[test]
    fn controlfp_s_reads_back_the_handler_updated_guest_control_word() {
        unsafe extern "win64" fn handler(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            runtime::_controlfp(0x0300, 0x0300); // Round toward zero.
            0
        }
        type Control = unsafe extern "win64" fn(*mut u32, u32, u32) -> i32;
        let mut storage = [0x5au8; 6];
        unsafe {
            let control: Control = std::mem::transmute(export("_controlfp_s"));
            let saved = runtime::guest_mxcsr();
            let saved_errno = errno::get();
            let old = runtime::_set_invalid_parameter_handler(handler as *const () as usize);
            let out = storage.as_mut_ptr().add(1).cast::<u32>();
            let set = control(out, 0x0100, 0x0300);
            let valid = out.read_unaligned();
            let query = control(null_mut(), 0, 0);
            let fail = control(out, 0x8000_0000, 0x8000_0000);
            let invalid = out.read_unaligned();
            let error = errno::get();
            runtime::set_guest_mxcsr(saved);
            runtime::_set_invalid_parameter_handler(old);
            errno::set(saved_errno);
            assert_eq!((set, valid & 0x0300, query), (0, 0x0100, 0));
            assert_eq!(
                (fail, invalid & 0x0300, error),
                (errno::EINVAL, 0x0300, errno::EINVAL)
            );
            assert_eq!((storage[0], storage[5]), (0x5a, 0x5a));
        }
    }

    #[test]
    fn legacy_null_thread_entries_do_not_spawn_or_store_an_id() {
        assert_eq!(export("_beginthread"), _beginthread as *const ());
        assert_eq!(export("_beginthreadex"), _beginthreadex as *const ());
        type Begin = unsafe extern "win64" fn(
            Option<unsafe extern "win64" fn(*mut c_void)>,
            u32,
            *mut c_void,
        ) -> usize;
        type BeginEx = unsafe extern "win64" fn(
            *mut c_void,
            u32,
            Option<crate::thread::ThreadProc>,
            *mut c_void,
            u32,
            *mut u32,
        ) -> usize;
        unsafe {
            let begin: Begin = std::mem::transmute(export("_beginthread"));
            let begin_ex: BeginEx = std::mem::transmute(export("_beginthreadex"));
            let saved = errno::get();
            let old = runtime::_set_invalid_parameter_handler(0);
            let mut tid = 1234;
            errno::set(0);
            let simple = (begin(None, 0, null_mut()), errno::get());
            errno::set(0);
            let extended = (
                begin_ex(null_mut(), 0, None, null_mut(), 0, &mut tid),
                errno::get(),
            );
            runtime::_set_invalid_parameter_handler(old);
            errno::set(saved);
            assert_eq!(simple, (usize::MAX, errno::EINVAL));
            assert_eq!(extended, (0, errno::EINVAL));
            assert_eq!(tid, 1234);
        }
    }

    #[test]
    fn versioned_crts_ignore_the_ucrt_thread_local_invalid_handler() {
        static PROCESS: AtomicUsize = AtomicUsize::new(0);
        static LOCAL: AtomicUsize = AtomicUsize::new(0);
        macro_rules! counter {
            ($name:ident, $slot:ident) => {
                unsafe extern "win64" fn $name(
                    _: u64,
                    _: u64,
                    _: u64,
                    _: u64,
                    _: u64,
                    _: u64,
                    _: u64,
                    _: u64,
                ) -> u64 {
                    $slot.fetch_add(1, Ordering::Relaxed);
                    0
                }
            };
        }
        counter!(process_handler, PROCESS);
        counter!(local_handler, LOCAL);

        macro_rules! check_routes {
            ($($name:ident),+ $(,)?) => {
                $(assert_eq!(
                    crate::lookup("msvcr120.dll", stringify!($name)),
                    Some(vc120::$name as *const ()),
                    stringify!($name),
                );)+
            };
        }
        check_routes!(
            __getmainargs,
            __wgetmainargs,
            signal,
            raise,
            _get_fmode,
            _set_fmode,
            _get_pgmptr,
            _get_wpgmptr,
            _controlfp_s,
            _cgets,
            _cgetws,
            _cgets_s,
            _cgetws_s,
            _cputs,
            _cputws,
            _beginthread,
            _beginthreadex,
            getenv,
            _wgetenv,
            getenv_s,
            _wgetenv_s,
            _dupenv_s,
            _wdupenv_s,
            _putenv_s,
            _wputenv_s,
        );
        assert_eq!(
            crate::lookup("msvcr120.dll", "?_set_new_mode@@YAHH@Z"),
            Some(vc120::_set_new_mode as *const ()),
        );
        unsafe {
            PROCESS.store(0, Ordering::Relaxed);
            LOCAL.store(0, Ordering::Relaxed);
            let saved_errno = errno::get();
            let process =
                runtime::_set_invalid_parameter_handler(process_handler as *const () as usize);
            let local = runtime::_set_thread_local_invalid_parameter_handler(
                local_handler as *const () as usize,
            );
            let mut len = usize::MAX;
            let mut untouched = [0x55u8];
            let mut output = untouched.as_mut_ptr();
            let mut guards = [0x5au8; 4];
            let wide = guards.as_mut_ptr().add(1).cast::<u16>();
            let mut count = usize::MAX;
            let mut mode = [0x5au8; 6];
            let saved_mode = stdio::FMODE.load(Ordering::Relaxed);
            let wide_mode = (
                vc120::_set_fmode(stdio::O_WTEXT),
                vc120::_get_fmode(mode.as_mut_ptr().add(1).cast()),
                stdio::FMODE.load(Ordering::Relaxed),
            );
            stdio::FMODE.store(saved_mode, Ordering::Relaxed);
            let invalid = [
                vc120::_get_fmode(null_mut()),
                vc120::_set_fmode(0),
                vc120::_get_pgmptr(null_mut()),
                vc120::_get_wpgmptr(null_mut()),
                vc120::_controlfp_s(null_mut(), 0x8000_0000, 0x8000_0000),
                vc120::_cgets_s(guards.as_mut_ptr(), 0, &mut count),
                vc120::_cgetws_s(wide, usize::MAX, &mut count),
                vc120::_cgetws_s(wide, 1, null_mut()),
                vc120::getenv_s(null_mut(), null_mut(), 0, null()),
                vc120::_wgetenv_s(&mut len, null_mut(), 1, null()),
                vc120::_dupenv_s(&mut output, null_mut(), null()),
                vc120::_wdupenv_s(null_mut(), null_mut(), null()),
                vc120::_putenv_s(null(), null()),
                vc120::_wputenv_s(null(), null()),
            ];
            let failed = [
                vc120::_set_new_mode(2),
                vc120::_cputs(null()),
                vc120::_cputws(null()),
                vc120::raise(7),
            ];
            let invalid_signals = [
                vc120::signal(-1, 0),
                vc120::signal(runtime::SIGILL, usize::MAX),
            ];
            let missing = [
                vc120::_cgets(null_mut()).is_null(),
                vc120::_cgetws(null_mut()).is_null(),
                vc120::getenv(null()).is_null(),
                vc120::_wgetenv(null()).is_null(),
            ];
            let mut tid = 31;
            let begin = vc120::_beginthread(None, 0, null_mut());
            let begin_ex = vc120::_beginthreadex(null_mut(), 0, None, null_mut(), 0, &mut tid);
            let last = errno::get();
            runtime::_set_thread_local_invalid_parameter_handler(local);
            runtime::_set_invalid_parameter_handler(process);
            errno::set(saved_errno);
            assert_eq!(wide_mode, (0, 0, stdio::O_WTEXT));
            assert_eq!(mode, [0x5a, 0, 0, 1, 0, 0x5a]);
            assert_eq!(invalid, [errno::EINVAL; 14]);
            assert_eq!(failed, [-1; 4]);
            assert_eq!(invalid_signals, [usize::MAX; 2]);
            assert_eq!(missing, [true; 4]);
            assert_eq!(guards, [0x5a, 0, 0, 0x5a]);
            assert_eq!(count, usize::MAX);
            assert_eq!(
                (begin, begin_ex, tid, last),
                (usize::MAX, 0, 31, errno::EINVAL)
            );
            assert_eq!(len, 0);
            assert_eq!(output, untouched.as_mut_ptr());
            assert_eq!(PROCESS.load(Ordering::Relaxed), 26);
            assert_eq!(LOCAL.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn versioned_signals_reset_a_handler_and_preserve_ignore() {
        static SEEN: AtomicU64 = AtomicU64::new(0);
        unsafe extern "win64" fn handler(
            sig: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            SEEN.fetch_add(sig, Ordering::Relaxed);
            u64::MAX
        }
        unsafe {
            SEEN.store(0, Ordering::Relaxed);
            // SIGILL uses a per-thread disposition. Never raise SIG_DFL.
            let sig = runtime::SIGILL;
            let saved = vc120::signal(sig, handler as *const () as usize);
            let handled = vc120::raise(sig);
            let reset = vc120::signal(sig, 1);
            let ignored = vc120::raise(sig);
            let retained = vc120::signal(sig, saved);
            assert_eq!((handled, reset, ignored, retained), (0, 0, 0, 1));
            assert_eq!(SEEN.load(Ordering::Relaxed), sig as u64);
        }
    }

    #[test]
    fn console_input_preserves_guards_for_zero_payloads() {
        // A one-character secure buffer only has room for the terminator.
        // A legacy buffer's header excludes that terminator.
        unsafe {
            let mut bytes = [0, 0x55, 0x55, 0x55];
            let text = bytes.as_mut_ptr().add(2);
            assert_eq!(_cgets(bytes.as_mut_ptr()), text);
            assert_eq!(bytes, [0, 0, 0, 0x55]);
            let mut wide_bytes = [0x5au8; 8];
            let wide = wide_bytes.as_mut_ptr().add(1).cast::<u16>();
            wide.write_unaligned(0);
            assert_eq!(vc120::_cgetws(wide), wide.add(2));
            assert_eq!(wide_bytes, [0x5a, 0, 0, 0, 0, 0, 0, 0x5a]);
            let mut stored = [0x55u8; 10];
            let count = stored.as_mut_ptr().add(1).cast::<usize>();
            wide.write_unaligned(u16::MAX);
            assert_eq!(vc120::_cgetws_s(wide, 1, count), 0);
            assert_eq!(wide_bytes, [0x5a, 0, 0, 0, 0, 0, 0, 0x5a]);
            assert_eq!(stored, [0x55, 0, 0, 0, 0, 0, 0, 0, 0, 0x55]);
            count.write_unaligned(usize::MAX);
            bytes[2] = 0x55;
            assert_eq!(vc120::_cgets_s(text, 1, count), 0);
            assert_eq!(bytes, [0, 0, 0, 0x55]);
            assert_eq!(stored, [0x55, 0, 0, 0, 0, 0, 0, 0, 0, 0x55]);
        }
    }

    #[test]
    fn abort_behavior_is_per_dll_and_preserves_unmasked_bits() {
        type Setter = unsafe extern "win64" fn(u32, u32) -> u32;
        macro_rules! registered_setter {
            ($dll:literal, $generation:ident) => {{
                let setter = crate::lookup($dll, "_set_abort_behavior").unwrap();
                assert_eq!(setter, $generation::_set_abort_behavior as *const (), $dll);
                for (name, entry) in [
                    ("_assert", $generation::_assert as *const ()),
                    ("_wassert", $generation::_wassert as *const ()),
                    ("abort", $generation::abort as *const ()),
                ] {
                    assert_eq!(crate::lookup($dll, name), Some(entry), "{}!{name}", $dll);
                }
                unsafe { std::mem::transmute::<*const (), Setter>(setter) }
            }};
        }
        let setters: [Setter; 5] = [
            registered_setter!("msvcr80.dll", vc80),
            registered_setter!("msvcr90.dll", vc90),
            registered_setter!("msvcr100.dll", vc100),
            registered_setter!("msvcr110.dll", vc110),
            registered_setter!("msvcr120.dll", vc120),
        ];
        unsafe {
            let old = setters.map(|set| set(0, 0));
            let mut seen = [0; 5];
            for (i, set) in setters.iter().enumerate() {
                seen[i] = set((i + 1) as u32, u32::MAX);
            }
            let mut restored = [0; 5];
            for (i, set) in setters.iter().enumerate() {
                restored[i] = set(old[i], u32::MAX);
            }
            assert_eq!(seen, old);
            assert_eq!(restored, [1, 2, 3, 4, 5]);
        }
        for (version, message, fault) in [
            (80, true, false),
            (90, true, false),
            (100, false, false),
            (110, false, true),
            (120, true, true),
        ] {
            let behavior = AbortBehavior::new(version);
            assert_eq!(
                (behavior.show_message(), behavior.report_fault()),
                (message, fault)
            );
            assert_eq!(behavior.set(0x8000_0000, 0x8000_0001), 3);
            assert_eq!(
                (behavior.show_message(), behavior.report_fault()),
                (false, fault)
            );
            assert_eq!(behavior.set(1, 3), 0x8000_0002);
            assert_eq!(
                (behavior.show_message(), behavior.report_fault()),
                (message, false)
            );
            assert_eq!(behavior.set(0, 0), 0x8000_0001);
        }
        let release = AbortBehavior::new(140);
        assert_eq!(release.set(0, 0), 2);
        assert!(release.report_fault() && !release.show_message());
        assert_eq!(release.set(1, 3), 2);
        assert!(!release.report_fault() && !release.show_message());
    }

    #[test]
    fn fast_fail_records_keep_the_guest_call_site_and_win64_cookie() {
        let report: unsafe extern "win64" fn(usize) -> ! = __report_gsfailure;
        assert_eq!(
            crate::lookup("msvcr120.dll", "__report_gsfailure"),
            Some(report as *const ()),
        );
        let cookie = 0x1234_5678_9abc_def0;
        for (failure, reason, rcx) in [
            (FatalError::Abort, 7, 41),
            (FatalError::InvalidArgument, 5, 41),
            (FatalError::StackCookie(cookie), 2, cookie as u64),
        ] {
            let mut ctx = unwind::Context::zeroed();
            ctx.rip = 0x1234_5678_9abc;
            ctx.gpr = [41; 16];
            let rec = failure.record(&mut ctx);
            assert_eq!((rec.code, rec.flags), (0xc000_0409, 1));
            assert!(rec.record.is_null());
            assert_eq!(rec.address as usize, 0x1234_5678_9abc);
            assert_eq!(rec.number_parameters, 1);
            assert_eq!(rec.information[0], reason);
            assert_eq!(rec.information[1..], [0; 14]);
            let mut expected = [41; 16];
            expected[unwind::RCX] = rcx;
            assert_eq!(ctx.gpr, expected);
            assert_eq!(ctx.rip, rec.address as u64);
        }
    }

    #[test]
    fn assertion_destination_follows_the_application_and_error_mode() {
        let plain: unsafe extern "win64" fn() -> ! = abort;
        assert_eq!(export("abort"), plain as *const ());
        assert_eq!(
            crate::lookup("crtdll.dll", "abort"),
            Some(plain as *const ())
        );
        assert_eq!(export("_assert"), _assert as *const ());
        assert_eq!(
            crate::lookup("crtdll.dll", "_assert"),
            Some(_assert as *const ())
        );
        assert_eq!(export("_wassert"), _wassert as *const ());
        unsafe {
            let app = runtime::_query_app_type();
            let old = runtime::_set_error_mode(0);
            __set_app_type(2);
            let default_gui = use_message_box();
            runtime::_set_error_mode(1);
            let force_stderr = use_message_box();
            __set_app_type(1);
            runtime::_set_error_mode(2);
            let force_dialog = use_message_box();
            runtime::_set_error_mode(0);
            let default_console = use_message_box();
            __set_app_type(app);
            runtime::legacy_set_error_mode(old);
            assert!(default_gui && !force_stderr && force_dialog && !default_console);
        }
        assert_eq!(
            assertion_text("β != 0", "t.c", 43, true, "msvcrt.dll"),
            "File: t.c\nLine: 43\n\nExpression: \"β != 0\""
        );
        assert_eq!(
            assertion_text("x", "δ.cpp", 11, false, "msvcrt.dll"),
            "Assertion failed: x, file δ.cpp, line 11\n\n"
        );
        assert_eq!(
            assertion_text("x", "δ.cpp", 11, false, "ucrtbase.dll"),
            "Assertion failed: x, file δ.cpp, line 11\n"
        );
    }

    #[test]
    fn invalid_startup_outputs_leave_other_arguments_untouched() {
        let previous = errno::get();
        unsafe {
            let mut count = 37;
            let mut envp = null_mut();
            assert_eq!(
                __getmainargs(&mut count, null_mut(), &mut envp, 0, null()),
                -1
            );
            assert_eq!((errno::get(), count), (errno::EINVAL, 37));
            assert!(envp.is_null());
            let mut args = null_mut();
            assert_eq!(
                __wgetmainargs(&mut count, &mut args, null_mut(), 1, null()),
                -1
            );
            assert_eq!((errno::get(), count), (errno::EINVAL, 37));
            assert!(args.is_null());
        }
        errno::set(previous);
    }

    #[cfg(target_os = "macos")]
    unsafe fn check_versioned_startup_aliases() {
        type OldArgs =
            unsafe extern "win64" fn(*mut i32, *mut *mut *mut u8, *mut *mut *mut u8, i32);
        type WideArgs = unsafe extern "win64" fn(
            *mut i32,
            *mut *mut *mut u16,
            *mut *mut *mut u16,
            i32,
            *const i32,
        ) -> i32;
        let old: OldArgs =
            std::mem::transmute(crate::lookup("crtdll.dll", "__GetMainArgs").unwrap());
        let vc = |name: &str| crate::lookup("msvcr120.dll", name).unwrap();
        let wide: WideArgs = std::mem::transmute(vc("__wgetmainargs"));
        let mut argc = 0;
        let mut argv = null_mut();
        let mut envp = null_mut();
        runtime::_set_new_mode(1);
        old(&mut argc, &mut argv, &mut envp, 0);
        assert_eq!(runtime::_query_new_mode(), 0);
        assert_eq!(argc, value::<i32>("__argc"));
        assert_eq!(argv, value("__argv"));
        assert_eq!(envp, value("_environ"));
        assert_eq!(
            crate::lookup("crtdll.dll", "__argv_dll"),
            Some(export("__argv"))
        );
        assert_eq!(
            crate::lookup("crtdll.dll", "_aexit_rtn_dll"),
            Some(export("_aexit_rtn"))
        );
        let mut wargv = null_mut();
        let mut wenvp = null_mut();
        assert_eq!(wide(&mut argc, &mut wargv, &mut wenvp, 0, &1), 0);
        assert_eq!(runtime::_query_new_mode(), 1);
        assert_eq!(wargv, value("__wargv"));
        assert_eq!(wenvp, value("_wenviron"));
        for (accessor, data) in [
            ("__p___initenv", "__initenv"),
            ("__p___winitenv", "__winitenv"),
            ("__p__wenviron", "_wenviron"),
        ] {
            let address: unsafe extern "win64" fn() -> *const () =
                std::mem::transmute(vc(accessor));
            assert_eq!(address(), vc(data));
            assert_eq!(vc(data), export(data));
        }
    }

    #[cfg(target_os = "macos")]
    unsafe fn check_legacy_environment_snapshots() {
        // A wide mutation, unlike a narrow query, must capture the pre-write
        // contents of the environment even if __wgetmainargs was never used.
        type Put = unsafe extern "win64" fn(*const u16, *const u16) -> i32;
        type Read<T> = unsafe extern "win64" fn(*mut usize, *mut T, usize, *const T) -> i32;
        let put: Put = std::mem::transmute(export("_wputenv_s"));
        let get: Read<u8> = std::mem::transmute(export("getenv_s"));
        let wget: Read<u16> = std::mem::transmute(export("_wgetenv_s"));
        let lookup: unsafe extern "win64" fn(*const u16) -> *mut u16 =
            std::mem::transmute(export("_wgetenv"));
        process::replace_env(vec![("Key".into(), "old".into())]);
        let mut bytes = [0xa5u8; 20];
        let len = bytes.as_mut_ptr().add(1).cast::<usize>();
        let text = bytes.as_mut_ptr().add(11).cast::<u16>();
        assert_eq!(get(len, null_mut(), 0, b"key\0".as_ptr()), 0);
        assert_eq!(len.read_unaligned(), 4);
        assert_eq!(wget(len, text, 4, null()), 0);
        assert_eq!((len.read_unaligned(), text.read_unaligned()), (0, 0));
        assert_eq!(value::<usize>("__winitenv"), 0);
        assert_eq!(value::<usize>("_wenviron"), 0);

        let name = to_wide_z("Key");
        assert_eq!(put(name.as_ptr(), to_wide_z("a😀").as_ptr()), 0);
        let initial = value::<*mut *mut u16>("__winitenv");
        let current = value::<*mut *mut u16>("_wenviron");
        assert!(!current.is_null() && !initial.is_null() && initial != current);
        assert_eq!(from_wide(initial.read_unaligned()), "Key=old");
        assert_eq!(from_wide(current.read_unaligned()), "Key=a😀");
        assert_eq!(
            lookup(to_wide_z("kEY").as_ptr()),
            current.read_unaligned().add(4)
        );
        assert_eq!(wget(len, text, 3, name.as_ptr()), errno::ERANGE);
        assert_eq!((len.read_unaligned(), text.read_unaligned()), (4, 0));
        assert_eq!(wget(len, text, 4, name.as_ptr()), 0);
        assert_eq!(from_wide(text), "a😀");
        for index in [0, 9, 10, 19] {
            assert_eq!(bytes[index], 0xa5);
        }
        assert_eq!(put(name.as_ptr(), [0u16].as_ptr()), 0);
        assert!(lookup(name.as_ptr()).is_null());
        assert_eq!(value::<*mut *mut u16>("__winitenv"), initial);
        assert_eq!(from_wide(initial.read_unaligned()), "Key=old");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn legacy_startup_shares_live_argv_and_tracks_lazy_wide_environment() {
        // ProcessConfig cannot be unset. Run this test alone in a new process
        // so no other test sees its command line, mounts or environment.
        let thread = std::thread::current();
        let name = thread.name().unwrap();
        if !std::env::args_os().any(|a| a == name) {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--test-threads=1", "--nocapture"])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("legacy startup checked"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        type GetArgs<T> = unsafe extern "win64" fn(
            *mut i32,
            *mut *mut *mut T,
            *mut *mut *mut T,
            i32,
            *const i32,
        ) -> i32;
        type GetEnv<T> = unsafe extern "win64" fn(*mut *mut *mut T);

        let dir = std::env::temp_dir().join(format!("legacy-argv-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"V:\crt-args", &dir);
        std::fs::write(dir.join("a.txt"), []).unwrap();
        std::fs::write(dir.join("β.TXT"), []).unwrap();
        let exe = r"C:\Test Data\probe.exe";
        let cmdline = format!(r#""{exe}" "two words" "" V:\crt-args/*.txt V:\crt-args\missing-?"#);
        process::init(process::ProcessConfig {
            exe_path: exe.into(),
            cmdline: cmdline.clone(),
        });
        process::replace_env(vec![("Sample".into(), "first".into())]);

        unsafe {
            let original = value::<*mut *mut u8>("__argv");
            assert_eq!(value::<i32>("__argc"), 5);
            assert_eq!(from_ansi(original.read_unaligned()), exe);
            assert_eq!(from_ansi(original.add(1).read_unaligned()), "two words");
            assert_eq!(from_ansi(original.add(2).read_unaligned()), "");
            assert_eq!(from_ansi(value("_acmdln")), cmdline);
            assert_eq!(from_wide(value("_wcmdln")), cmdline);
            assert_eq!(from_ansi(value("_pgmptr")), exe);
            assert_eq!(from_wide(value("_wpgmptr")), exe);
            assert_eq!(export("_fmode"), stdio::__p__fmode() as *const ());
            assert_eq!(export("_commode"), stdio::__p__commode() as *const ());
            assert_eq!(export("_daylight"), time::__daylight() as *const ());
            assert_eq!(export("_timezone"), time::__timezone() as *const ());
            assert_eq!(export("_dstbias"), time::__dstbias() as *const ());
            assert_eq!(export("_tzname"), time::__tzname() as *const ());

            // Accessors may not overwrite a guest's prior writes.
            export("__argv")
                .cast_mut()
                .cast::<*mut *mut u8>()
                .write_unaligned(original.add(1));
            assert_eq!(
                runtime::__p___argv().read_unaligned(),
                original.add(1) as usize
            );
            runtime::__p___argv().write_unaligned(original as usize);
            assert_eq!(value::<*mut *mut u8>("__argv"), original);

            let narrow: GetArgs<u8> = std::mem::transmute(export("__getmainargs"));
            let wide: GetArgs<u16> = std::mem::transmute(export("__wgetmainargs"));
            let get_env: GetEnv<u8> = std::mem::transmute(export("_get_environ"));
            let get_wenv: GetEnv<u16> = std::mem::transmute(export("_get_wenviron"));
            let mut frame = [u64::MAX; 4];
            let p = frame.as_mut_ptr().cast::<u8>();
            let argc = p.add(1).cast::<i32>();
            let argv = p.add(7).cast::<*mut *mut u8>();
            let envp = p.add(17).cast::<*mut *mut u8>();
            let mode = p.add(27).cast::<i32>();
            mode.write_unaligned(1);
            assert_eq!(narrow(argc, argv, envp, 0, mode), 0);
            assert_eq!(runtime::_query_new_mode(), 1);
            assert_eq!(argc.read_unaligned(), 5);
            assert_eq!(argv.read_unaligned(), original);
            let initial = envp.read_unaligned();
            assert_eq!(initial, value("__initenv"));
            get_env(envp);
            assert_eq!(envp.read_unaligned(), initial);
            assert_eq!(value::<usize>("_wenviron"), 0);
            get_wenv(envp.cast());
            assert!(envp.read_unaligned().is_null());
            assert_eq!(env::_putenv(b"Sample=second\0".as_ptr()), 0);
            assert_eq!(value::<usize>("_wenviron"), 0);
            assert_eq!(from_ansi(initial.read_unaligned()), "Sample=first");
            assert_ne!(initial, value::<*mut *mut u8>("_environ"));

            assert_eq!(wide(argc, argv.cast(), envp.cast(), 1, null()), 0);
            assert_eq!(runtime::_query_new_mode(), 1);
            assert_eq!(argc.read_unaligned(), 6);
            let wargs = argv.read_unaligned().cast::<*mut u16>();
            assert_eq!(wargs, value("__wargv"));
            assert_eq!(
                from_wide(wargs.add(3).read_unaligned()),
                r"V:\crt-args/a.txt"
            );
            assert_eq!(
                from_wide(wargs.add(4).read_unaligned()),
                r"V:\crt-args/β.TXT"
            );
            assert_eq!(
                from_wide(wargs.add(5).read_unaligned()),
                r"V:\crt-args\missing-?"
            );
            assert!(wargs.add(6).read_unaligned().is_null());
            let winitial = value::<*mut *mut u16>("__winitenv");
            assert_eq!(envp.read_unaligned().cast::<*mut u16>(), winitial);
            assert_eq!(from_wide(winitial.read_unaligned()), "Sample=second");
            let put: unsafe extern "win64" fn(*const u16) -> i32 =
                std::mem::transmute(export("_wputenv"));
            assert_eq!(put(to_wide_z("Sample=Δ").as_ptr()), 0);
            get_wenv(envp.cast());
            let current = envp.read_unaligned().cast::<*mut u16>();
            assert_eq!(current, value("_wenviron"));
            assert_ne!(current, winitial);
            assert_eq!(from_wide(current.read_unaligned()), "Sample=Δ");
            assert_eq!(from_wide(winitial.read_unaligned()), "Sample=second");

            // A subsequent expansion must enumerate the directory again.
            std::fs::write(dir.join("b.txt"), []).unwrap();
            assert_eq!(narrow(argc, argv, envp, 1, null()), 0);
            assert_eq!(argc.read_unaligned(), 7);
            assert_eq!(value::<i32>("__argc"), 7);
            assert_eq!(value::<usize>("__argv"), argv.read_unaligned() as usize);
            assert_eq!(
                from_ansi(argv.read_unaligned().add(4).read_unaligned()),
                r"V:\crt-args/b.txt"
            );
            assert!(argv.read_unaligned().add(7).read_unaligned().is_null());
            assert_eq!(narrow(argc, argv, envp, 0, null()), 0);
            assert_eq!(
                (argc.read_unaligned(), argv.read_unaligned()),
                (5, original)
            );
            assert_eq!(
                from_ansi(original.add(3).read_unaligned()),
                r"V:\crt-args/*.txt"
            );
            for i in [0, 5, 6, 15, 16, 25, 26, 31] {
                assert_eq!(p.add(i).read(), 0xff);
            }
            // A legacy application can replace the runtime-error exit routine.
            static EXIT_CODE: AtomicU32 = AtomicU32::new(0);
            static CALLBACKS: AtomicUsize = AtomicUsize::new(0);
            unsafe extern "win64" fn record(
                code: u64,
                _: u64,
                _: u64,
                _: u64,
                _: u64,
                _: u64,
                _: u64,
                _: u64,
            ) -> u64 {
                CALLBACKS.fetch_add(1, Ordering::Relaxed);
                EXIT_CODE.store(code as u32, Ordering::Relaxed);
                0
            }
            let exit_slot = export("_aexit_rtn").cast_mut().cast::<*const ()>();
            let saved = exit_slot.read_unaligned();
            assert_eq!(saved, runtime::_exit as *const ());
            let report: unsafe extern "win64" fn(i32) = std::mem::transmute(export("_amsg_exit"));
            let old = runtime::_set_error_mode(1);
            exit_slot.write_unaligned(record as *const ());
            report(8);
            assert_eq!(CALLBACKS.load(Ordering::Relaxed), 1);
            assert_eq!(EXIT_CODE.load(Ordering::Relaxed), 255);
            let pure: unsafe extern "win64" fn() -> i32 = std::mem::transmute(export("_purecall"));
            let old_handler = runtime::_set_purecall_handler(record as *const () as usize);
            pure();
            runtime::_set_purecall_handler(old_handler);
            exit_slot.write_unaligned(saved);
            runtime::_set_error_mode(old);
            assert_eq!(CALLBACKS.load(Ordering::Relaxed), 3);
            assert_eq!(EXIT_CODE.load(Ordering::Relaxed), 255);
            let set: unsafe extern "win64" fn(i32) = std::mem::transmute(export("__set_app_type"));
            set(2);
            assert_eq!(runtime::_query_app_type(), 2);
            check_versioned_startup_aliases();
            check_legacy_environment_snapshots();
            process::replace_env(Vec::new());
            assert_eq!(value::<usize>("_wenviron"), 0);
            assert!(value::<*mut *mut u8>("_environ").read_unaligned().is_null());
        }
        for name in ["a.txt", "b.txt", "β.TXT"] {
            std::fs::remove_file(dir.join(name)).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
        println!("legacy startup checked");
    }
}
