//! CRT startup/shutdown: initializers, onexit tables, argv/environ, exit,
//! signals, floating-point control, threads, invalid-parameter handling.

use super::errno::{self, EINVAL};
use crate::heap;
use crate::process as pr;
use crate::strings::*;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

type Pvfv = unsafe extern "win64" fn();
type Pifv = unsafe extern "win64" fn() -> i32;

// ---------------------------------------------------------------------------
// Initializers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn _initterm(mut b: *const Option<Pvfv>, e: *const Option<Pvfv>) {
    while b < e {
        if let Some(f) = b.read_unaligned() {
            crate::call_guest8(f as usize, 0, 0, 0, 0, 0, 0, 0, 0);
        }
        b = b.add(1);
    }
}

pub unsafe extern "win64" fn _initterm_e(mut b: *const Option<Pifv>, e: *const Option<Pifv>) -> i32 {
    while b < e {
        if let Some(f) = b.read_unaligned() {
            let r = crate::call_guest8(f as usize, 0, 0, 0, 0, 0, 0, 0, 0) as i32;
            if r != 0 {
                log::warn!("_initterm_e: initializer {:p} returned {r}", f as *const ());
                return r;
            }
        }
        b = b.add(1);
    }
    0
}

// ---------------------------------------------------------------------------
// onexit tables. Pointers are stored raw (only ucrt code touches them).
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/msvcrt/exit.c and dlls/ucrtbase/tests/misc.c,
// Copyright 2000 Jon Griffiths. SPDX-License-Identifier: LGPL-2.1-or-later
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OnexitTable {
    first: *mut usize,
    last: *mut usize,
    end: *mut usize,
}

impl OnexitTable {
    const EMPTY: Self = Self {
        first: std::ptr::null_mut(),
        last: std::ptr::null_mut(),
        end: std::ptr::null_mut(),
    };

    // Check byte distances before deriving element addresses. offset_from
    // would itself have undefined behavior for an invalid guest table.
    unsafe fn lengths(&self) -> Option<(usize, usize)> {
        if self.first.is_null() {
            return Some((0, 0));
        }
        let used = (self.last as usize).checked_sub(self.first as usize)?;
        let size = (self.end as usize).checked_sub(self.first as usize)?;
        if used > size || used % 8 != 0 || size % 8 != 0 || size > isize::MAX as usize {
            return None;
        }
        if size > heap::size(self.first.cast())? {
            return None;
        }
        Some((used / 8, size / 8))
    }
}

static TABLE_LOCK: Mutex<()> = Mutex::new(());

pub unsafe extern "win64" fn _initialize_onexit_table(t: *mut OnexitTable) -> i32 {
    if t.is_null() {
        return -1;
    }
    let _g = crate::thread::defer_lock(&TABLE_LOCK);
    let table = t.read_unaligned();
    if table.first == table.end {
        // Some callers initialize all three fields to a non-null sentinel.
        t.write_unaligned(OnexitTable::EMPTY);
    }
    0
}

pub unsafe extern "win64" fn _register_onexit_function(t: *mut OnexitTable, f: usize) -> i32 {
    if t.is_null() {
        return -1;
    }
    let _g = crate::thread::defer_lock(&TABLE_LOCK);
    let mut table = t.read_unaligned();
    let Some((used, capacity)) = table.lengths() else { return -1 };
    if used == capacity {
        let Some(new_count) = capacity.checked_mul(2).map(|n| n.max(32)) else { return -1 };
        let Some(bytes) = new_count.checked_mul(8).filter(|n| *n <= isize::MAX as usize) else {
            return -1;
        };
        let p = heap::realloc(table.first.cast(), bytes, false, false).cast::<usize>();
        if p.is_null() {
            return -1;
        }
        table.first = p;
        table.last = p.add(used);
        table.end = p.add(new_count);
    }
    table.last.write_unaligned(f);
    table.last = table.last.add(1);
    t.write_unaligned(table);
    0
}

pub unsafe extern "win64" fn _execute_onexit_table(t: *mut OnexitTable) -> i32 {
    if t.is_null() {
        return -1;
    }
    let (first, count) = {
        let _g = crate::thread::defer_lock(&TABLE_LOCK);
        let table = t.read_unaligned();
        if table.first.is_null() || table.first >= table.last {
            return 0;
        }
        let Some((count, _)) = table.lengths() else { return -1 };
        t.write_unaligned(OnexitTable::EMPTY);
        (table.first, count)
    };
    // A callback may register into the newly empty table. The detached
    // array belongs to this invocation and no lock crosses the callback.
    for i in (0..count).rev() {
        let f = first.add(i).read_unaligned();
        if f != 0 {
            crate::call_guest8(f, 0, 0, 0, 0, 0, 0, 0, 0);
        }
    }
    heap::free(first.cast());
    0
}

struct Global(std::cell::UnsafeCell<OnexitTable>);
unsafe impl Sync for Global {}
static ATEXIT: Global = Global(std::cell::UnsafeCell::new(OnexitTable::EMPTY));
static QUICK_EXIT: Global = Global(std::cell::UnsafeCell::new(OnexitTable::EMPTY));

pub unsafe extern "win64" fn _crt_atexit(f: usize) -> i32 {
    _register_onexit_function(ATEXIT.0.get(), f)
}
pub unsafe extern "win64" fn atexit(f: usize) -> i32 {
    _register_onexit_function(ATEXIT.0.get(), f)
}
pub unsafe extern "win64" fn _crt_at_quick_exit(f: usize) -> i32 {
    _register_onexit_function(QUICK_EXIT.0.get(), f)
}
pub unsafe extern "win64" fn at_quick_exit(f: usize) -> i32 {
    _register_onexit_function(QUICK_EXIT.0.get(), f)
}

static TLS_EXIT_CB: AtomicUsize = AtomicUsize::new(0);

pub unsafe extern "win64" fn _register_thread_local_exe_atexit_callback(cb: usize) {
    TLS_EXIT_CB.store(cb, Ordering::SeqCst);
}

static EXITING: AtomicI32 = AtomicI32::new(0);

/// `exit`/`_cexit` common path: thread_local dtors, atexit, stdio flush.
unsafe fn run_exit_handlers() {
    if EXITING.swap(1, Ordering::SeqCst) != 0 {
        return;
    }
    let cb = TLS_EXIT_CB.swap(0, Ordering::SeqCst);
    if cb != 0 {
        crate::call_guest8(cb, 0, 0 /* DLL_PROCESS_DETACH */, 0, 0, 0, 0, 0, 0);
    }
    _execute_onexit_table(ATEXIT.0.get());
    super::stdio::flush_all();
    // _cexit returns to the caller. Later registrations must be executable.
    EXITING.store(0, Ordering::SeqCst);
}

pub unsafe extern "win64" fn exit(code: i32) -> ! {
    log::info!("exit({code})");
    run_exit_handlers();
    pr::exit_process(code as u32)
}
pub unsafe extern "win64" fn _exit(code: i32) -> ! {
    pr::exit_process(code as u32)
}
pub unsafe extern "win64" fn _Exit(code: i32) -> ! {
    pr::exit_process(code as u32)
}
pub unsafe extern "win64" fn quick_exit(code: i32) -> ! {
    _execute_onexit_table(QUICK_EXIT.0.get());
    pr::exit_process(code as u32)
}
pub unsafe extern "win64" fn _cexit() {
    run_exit_handlers();
}
pub unsafe extern "win64" fn _c_exit() {}

// ---------------------------------------------------------------------------
// argv / environ / command line
// ---------------------------------------------------------------------------

// Startup globals and argument validation follow Wine 12.0-rc2
// dlls/msvcrt/{data,heap}.c, Copyright 2000 Jon Griffiths.
// SPDX-License-Identifier: LGPL-2.1-or-later
struct Slot<T>(std::cell::UnsafeCell<T>);
unsafe impl<T> Sync for Slot<T> {}

static ARGC: Slot<i32> = Slot(std::cell::UnsafeCell::new(0));
static ARGV: Slot<usize> = Slot(std::cell::UnsafeCell::new(0));
static WARGV: Slot<usize> = Slot(std::cell::UnsafeCell::new(0));
static ENVIRON: Slot<usize> = Slot(std::cell::UnsafeCell::new(0));
static WENVIRON: Slot<usize> = Slot(std::cell::UnsafeCell::new(0));
static INITIAL_ENVIRON: Slot<usize> = Slot(std::cell::UnsafeCell::new(0));
static INITIAL_WENVIRON: Slot<usize> = Slot(std::cell::UnsafeCell::new(0));

// MinGW-w64 lib-common/ucrtbase-common.def.in marks this symbol DATA.
// Its address is the char** slot, not the table itself.
// @exports __dcrt_initial_narrow_environment
pub const __dcrt_initial_narrow_environment: *mut usize = INITIAL_ENVIRON.0.get();

static INITIAL_ENV_GEN: AtomicU32 = AtomicU32::new(u32::MAX);
static ENV_TABLES_LOCK: Mutex<MutableEnv> = Mutex::new(MutableEnv {
    generation: None,
    entries: Vec::new(),
});
static ACMDLN: Slot<usize> = Slot(std::cell::UnsafeCell::new(0));
static WCMDLN: Slot<usize> = Slot(std::cell::UnsafeCell::new(0));
static PGMPTR: Slot<usize> = Slot(std::cell::UnsafeCell::new(0));
static WPGMPTR: Slot<usize> = Slot(std::cell::UnsafeCell::new(0));

// Direct data imports in legacy CRTs and UCRT's __p_* accessors must
// refer to the same slots, including writes made by the guest at startup.
pub(crate) const DATA_ARGC: crate::Ptr = crate::Ptr(ARGC.0.get().cast());
pub(crate) const DATA_ARGV: crate::Ptr = crate::Ptr(ARGV.0.get().cast());
pub(crate) const DATA_WARGV: crate::Ptr = crate::Ptr(WARGV.0.get().cast());
pub(crate) const DATA_ENVIRON: crate::Ptr = crate::Ptr(ENVIRON.0.get().cast());
pub(crate) const DATA_ACMDLN: crate::Ptr = crate::Ptr(ACMDLN.0.get().cast());
pub(crate) const DATA_WCMDLN: crate::Ptr = crate::Ptr(WCMDLN.0.get().cast());
pub(crate) const DATA_PGMPTR: crate::Ptr = crate::Ptr(PGMPTR.0.get().cast());
pub(crate) const DATA_WPGMPTR: crate::Ptr = crate::Ptr(WPGMPTR.0.get().cast());

pub(crate) fn initial_argv() -> (i32, *mut *mut u8, *mut *mut u16) {
    static ARGS: OnceLock<(i32, usize, usize)> = OnceLock::new();
    let &(count, a, w) = ARGS.get_or_init(|| {
        let v = pr::split_cmdline(&pr::config().cmdline);
        let mut a: Vec<*mut u8> = v.iter().map(|s| leak_ansi_z(s)).collect();
        a.push(std::ptr::null_mut());
        let mut w: Vec<*mut u16> = v.iter().map(|s| leak_wide_z(s)).collect();
        w.push(std::ptr::null_mut());
        (
            v.len() as i32,
            Box::leak(a.into_boxed_slice()).as_mut_ptr() as usize,
            Box::leak(w.into_boxed_slice()).as_mut_ptr() as usize,
        )
    });
    (count, a as *mut *mut u8, w as *mut *mut u16)
}

pub(crate) fn init_data_exports() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // Data imports can resolve before process::init supplies argv. Return
    // the stable slots without committing the one-time initialization yet.
    let Some(cfg) = pr::try_config() else { return };
    ONCE.call_once(|| unsafe {
        super::time::clock_origin();
        let (count, a, w) = initial_argv();
        *ARGC.0.get() = count;
        *ARGV.0.get() = a as usize;
        *WARGV.0.get() = w as usize;
        *ACMDLN.0.get() = pr::cmdline_a() as usize;
        *WCMDLN.0.get() = pr::cmdline_w() as usize;
        *PGMPTR.0.get() = leak_ansi_z(&cfg.exe_path) as usize;
        *WPGMPTR.0.get() = leak_wide_z(&cfg.exe_path) as usize;
        super::time::initialize_tz();
    });
}

fn crt_initial_vars() -> Vec<(String, String)> {
    // Shell-maintained =C: entries belong to the Win32 environment only.
    pr::initial_env_vars().into_iter().filter(|(name, _)| !name.starts_with('=')).collect()
}

fn build_narrow_env_table(vars: &[(String, String)]) -> *mut *mut u8 {
    let mut a: Vec<*mut u8> = vars.iter().map(|(k, v)| leak_ansi_z(&format!("{k}={v}"))).collect();
    a.push(std::ptr::null_mut());
    Box::leak(a.into_boxed_slice()).as_mut_ptr()
}

fn build_wide_env_table(vars: &[(String, String)]) -> *mut *mut u16 {
    let mut w: Vec<*mut u16> = vars.iter().map(|(k, v)| leak_wide_z(&format!("{k}={v}"))).collect();
    w.push(std::ptr::null_mut());
    Box::leak(w.into_boxed_slice()).as_mut_ptr()
}

unsafe fn ensure_initial_environ_locked() {
    let init_gen = pr::env_init_gen();
    if INITIAL_ENV_GEN.load(Ordering::Acquire) == init_gen
        && *INITIAL_ENVIRON.0.get() != 0
        && *INITIAL_WENVIRON.0.get() != 0
    {
        return;
    }
    let vars = crt_initial_vars();
    *INITIAL_ENVIRON.0.get() = build_narrow_env_table(&vars) as usize;
    *INITIAL_WENVIRON.0.get() = build_wide_env_table(&vars) as usize;
    INITIAL_ENV_GEN.store(init_gen, Ordering::Release);
}

// _putenv and getenv share the mutable CRT table. Win32 environment changes
// alone do not rebuild it. Matching the pointers and order exercised by Wine
// 12.0-rc2 dlls/msvcrt/tests/environ.c requires reusing unchanged entries.
// dlls/msvcrt/environ.c (LGPL-2.1-or-later), Copyright 1996,1998 Marcus
// Meissner, 1996 Jukka Iivonen, 1997,2000 Uwe Bonnes, 2000 Jon Griffiths.
struct EnvEntry {
    key: Vec<u16>,
    narrow: usize,
    wide: usize,
    narrow_value: usize,
    wide_value: usize,
}

fn env_key(name: &str) -> Vec<u16> {
    name.encode_utf16().map(crate::ntdll::upcase_unit).collect()
}

impl EnvEntry {
    fn new(name: &str, value: &str) -> Self {
        let entry = format!("{name}={value}");
        let narrow = leak_ansi_z(&entry);
        let wide = leak_wide_z(&entry);
        Self {
            key: env_key(name),
            narrow: narrow as usize,
            wide: wide as usize,
            narrow_value: narrow.wrapping_add(name.len() + 1) as usize,
            wide_value: wide.wrapping_add(name.encode_utf16().count() + 1) as usize,
        }
    }
}

struct MutableEnv {
    generation: Option<u32>,
    entries: Vec<EnvEntry>,
}

impl MutableEnv {
    // A previously published table may still be held by the guest or by
    // a legacy startup snapshot. Never mutate those tables during publish.
    unsafe fn publish(&self, initial: bool) {
        let mut narrow = Vec::with_capacity(self.entries.len() + 1);
        let mut wide = Vec::with_capacity(self.entries.len() + 1);
        for entry in &self.entries {
            narrow.push(entry.narrow as *mut u8);
            wide.push(entry.wide as *mut u16);
        }
        narrow.push(std::ptr::null_mut());
        wide.push(std::ptr::null_mut());
        *ENVIRON.0.get() = Box::leak(narrow.into_boxed_slice()).as_mut_ptr() as usize;
        *WENVIRON.0.get() = Box::leak(wide.into_boxed_slice()).as_mut_ptr() as usize;
        crate::msvcrt::startup::publish_environment(*ENVIRON.0.get(), *WENVIRON.0.get(), initial);
    }

    unsafe fn prepare(&mut self) {
        let generation = pr::env_init_gen();
        if self.generation != Some(generation) {
            ensure_initial_environ_locked();
            self.entries = crt_initial_vars().iter()
                .map(|(k, v)| EnvEntry::new(k, v)).collect();
            self.generation = Some(generation);
            self.publish(true);
        } else if *ENVIRON.0.get() == 0 || *WENVIRON.0.get() == 0 {
            self.publish(false);
        }
    }
}

pub(super) fn env_value(name: &str) -> Option<(*mut u8, *mut u16)> {
    let key = env_key(name);
    let mut table = crate::thread::defer_lock(&ENV_TABLES_LOCK);
    unsafe { table.prepare() };
    table.entries.iter().find(|entry| entry.key == key)
        .map(|e| (e.narrow_value as *mut u8, e.wide_value as *mut u16))
}

// PATH search and temporary-name selection use _wgetenv in the CRT.
// Copy the value before a filesystem lookup or a callback can reenter us.
pub(super) fn getenv_string(name: &str) -> Option<String> {
    env_value(name).map(|(_, wide)| unsafe { from_wide(wide) })
}

pub(super) fn update_env(name: &str, value: Option<&str>) {
    let mut table = crate::thread::defer_lock(&ENV_TABLES_LOCK);
    unsafe { table.prepare() };
    pr::set_env(name, value);
    let key = env_key(name);
    let index = table.entries.iter().position(|entry| entry.key == key);
    match (index, value) {
        (Some(i), Some(value)) => table.entries[i] = EnvEntry::new(name, value),
        (Some(i), None) => { table.entries.remove(i); }
        (None, Some(value)) => table.entries.push(EnvEntry::new(name, value)),
        (None, None) => return,
    }
    unsafe { table.publish(false) };
}

// corecrt_startup.h: requesting no arguments skips argv processing.
// Both encodings share argc, so expansion publishes the two arrays together.
unsafe fn configure_argv(mode: i32) -> i32 {
    match mode {
        0 => 0,
        1 | 2 => match crate::msvcrt::startup::configure_argv(mode == 2) {
            Ok(_) => 0,
            Err(error) => {
                errno::set(error);
                error
            }
        },
        _ => {
            errno::set(EINVAL);
            invalid_parameter("_configure_argv");
            EINVAL
        }
    }
}

pub unsafe extern "win64" fn _configure_narrow_argv(mode: i32) -> i32 {
    configure_argv(mode)
}
pub unsafe extern "win64" fn _configure_wide_argv(mode: i32) -> i32 {
    configure_argv(mode)
}
pub unsafe extern "win64" fn _initialize_narrow_environment() -> i32 {
    init_environment_exports();
    0
}
pub unsafe extern "win64" fn _initialize_wide_environment() -> i32 {
    init_environment_exports();
    0
}
/// A new CRT-heap copy of the current Win32 double-NUL block. This raw
/// representation includes drive entries and Win32-only updates that are
/// intentionally absent from the CRT's initial and mutable pointer arrays.
pub unsafe extern "win64" fn __dcrt_get_wide_environment_from_os() -> *mut u16 {
    let units = pr::environment_units();
    let Some(bytes) = units.len().checked_mul(std::mem::size_of::<u16>()) else {
        errno::set(errno::ENOMEM);
        return std::ptr::null_mut();
    };
    let result = super::heap::malloc(bytes).cast::<u16>();
    if !result.is_null() {
        std::ptr::copy_nonoverlapping(units.as_ptr(), result, units.len());
    }
    result
}

pub unsafe extern "win64" fn _get_initial_narrow_environment() -> *mut *mut u8 {
    let _g = crate::thread::defer_lock(&ENV_TABLES_LOCK);
    ensure_initial_environ_locked();
    *INITIAL_ENVIRON.0.get() as *mut *mut u8
}
pub unsafe extern "win64" fn _get_initial_wide_environment() -> *mut *mut u16 {
    let _g = crate::thread::defer_lock(&ENV_TABLES_LOCK);
    ensure_initial_environ_locked();
    *INITIAL_WENVIRON.0.get() as *mut *mut u16
}
pub unsafe extern "win64" fn __p___argc() -> *mut i32 {
    init_data_exports();
    ARGC.0.get()
}
pub unsafe extern "win64" fn __p___argv() -> *mut usize {
    init_data_exports();
    ARGV.0.get()
}
pub unsafe extern "win64" fn __p___wargv() -> *mut usize {
    init_data_exports();
    WARGV.0.get()
}
/// Snapshot both tables under the same lock as _putenv and _wputenv.
/// A replaced table remains allocated for readers holding its old address.
pub(crate) unsafe fn current_environ() -> (*mut *mut u8, *mut *mut u16) {
    let mut table = crate::thread::defer_lock(&ENV_TABLES_LOCK);
    table.prepare();
    (*ENVIRON.0.get() as *mut *mut u8, *WENVIRON.0.get() as *mut *mut u16)
}

pub(crate) fn init_environment_exports() {
    unsafe { current_environ() };
    super::time::initialize_tz();
}

pub unsafe extern "win64" fn __p__environ() -> *mut usize {
    init_environment_exports();
    ENVIRON.0.get()
}
pub unsafe extern "win64" fn __p__wenviron() -> *mut usize {
    init_environment_exports();
    WENVIRON.0.get()
}
pub unsafe extern "win64" fn __p__acmdln() -> *mut usize {
    init_data_exports();
    ACMDLN.0.get()
}
pub unsafe extern "win64" fn __p__wcmdln() -> *mut usize {
    init_data_exports();
    WCMDLN.0.get()
}
pub unsafe extern "win64" fn __p__pgmptr() -> *mut usize {
    init_data_exports();
    PGMPTR.0.get()
}
pub unsafe extern "win64" fn __p__wpgmptr() -> *mut usize {
    init_data_exports();
    WPGMPTR.0.get()
}
pub unsafe extern "win64" fn _get_pgmptr(out: *mut usize) -> i32 {
    if out.is_null() {
        errno::set(EINVAL);
        invalid_parameter("_get_pgmptr");
        return EINVAL;
    }
    init_data_exports();
    out.write_unaligned(*PGMPTR.0.get());
    0
}
pub unsafe extern "win64" fn _get_wpgmptr(out: *mut usize) -> i32 {
    if out.is_null() {
        errno::set(EINVAL);
        invalid_parameter("_get_wpgmptr");
        return EINVAL;
    }
    init_data_exports();
    out.write_unaligned(*WPGMPTR.0.get());
    0
}

/// Skip argv[0] (quoted or not) and following blanks, like the CRT.
fn skip_program_name<T: Copy + Into<u32>>(s: &[T]) -> usize {
    let mut i = 0;
    let mut inq = false;
    while i < s.len() {
        let c: u32 = s[i].into();
        if c == 0 {
            return i;
        }
        if c == b'"' as u32 {
            inq = !inq;
        } else if !inq && (c == b' ' as u32 || c == b'\t' as u32) {
            break;
        }
        i += 1;
    }
    while i < s.len() {
        let c: u32 = s[i].into();
        if c == b' ' as u32 || c == b'\t' as u32 {
            i += 1;
        } else {
            break;
        }
    }
    i
}

pub unsafe extern "win64" fn _get_narrow_winmain_command_line() -> *mut u8 {
    let p = pr::cmdline_a();
    let s = std::slice::from_raw_parts(p, strlen(p) + 1);
    p.add(skip_program_name(s))
}
pub unsafe extern "win64" fn _get_wide_winmain_command_line() -> *mut u16 {
    let p = pr::cmdline_w();
    let s = std::slice::from_raw_parts(p, wcslen(p) + 1);
    p.add(skip_program_name(s))
}

// ---------------------------------------------------------------------------
// App type, error mode and process utilities
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/msvcrt/misc.c, Copyright 2000 Jon Griffiths,
// LGPL-2.1-or-later. The CRT entry has no return value. Keep the session
// audio implementation's last error available to the caller.
pub unsafe extern "win64" fn _beep(frequency: u32, duration: u32) {
    crate::kernel32::process::Beep(frequency, duration);
}

// corecrt_startup.h: _crt_unknown_app, _crt_console_app, _crt_gui_app.
static APP_TYPE: AtomicI32 = AtomicI32::new(0);
pub unsafe extern "win64" fn _set_app_type(t: i32) {
    APP_TYPE.store(t, Ordering::Release);
}
pub unsafe extern "win64" fn _query_app_type() -> i32 {
    APP_TYPE.load(Ordering::Acquire)
}
static ERROR_MODE: AtomicI32 = AtomicI32::new(0);
pub unsafe extern "win64" fn _set_error_mode(m: i32) -> i32 {
    set_error_mode_impl(m, invalid_parameter)
}

pub(crate) fn legacy_set_error_mode(m: i32) -> i32 {
    if m == 3 { // _REPORT_ERRMODE
        ERROR_MODE.load(Ordering::Acquire)
    } else {
        ERROR_MODE.swap(m, Ordering::AcqRel)
    }
}

pub(crate) fn set_error_mode_impl(m: i32, invalid: fn(&str)) -> i32 {
    match m {
        0..=3 => legacy_set_error_mode(m),
        _ => {
            errno::set(EINVAL);
            invalid("_set_error_mode");
            -1
        }
    }
}

pub unsafe extern "win64" fn __setusermatherr(f: *const c_void) {
    super::math::set_user_matherr(f as usize);
}
// Release UCRT starts with _CALL_REPORTFAULT. Keep the mask separate
// from the legacy CRT instances. The common termination implementation
// re-reads it after SIGABRT, since a handler may change the behavior.
static ABORT_BEHAVIOR: crate::msvcrt::startup::AbortBehavior =
    crate::msvcrt::startup::AbortBehavior::new(140);

pub unsafe extern "win64" fn _set_abort_behavior(flags: u32, mask: u32) -> u32 {
    ABORT_BEHAVIOR.set(flags, mask)
}
pub unsafe extern "win64" fn _getpid() -> i32 {
    std::process::id() as i32
}

// ---------------------------------------------------------------------------
// Invalid parameter / assert / abort / terminate
// ---------------------------------------------------------------------------

// Handler precedence follows Wine 12.0-rc2 dlls/msvcrt/errno.c.
// Copyright 2000 Jon Griffiths. LGPL-2.1-or-later.
thread_local! {
    static THREAD_INVALID_PARAM_HANDLER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    // Wine 12.0-rc2 dlls/msvcrt/cpp.c keeps terminate_handler in thread data.
    static TERMINATE_HANDLER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
static INVALID_PARAM_HANDLER: AtomicUsize = AtomicUsize::new(0);

// The WinRT bad_alloc catch path in __BuildCatchObject consults this
// process-wide guest callback. Invoke it only in the matching catch path.
static WINRT_OOM_CALLBACK: AtomicUsize = AtomicUsize::new(0);

pub unsafe extern "win64" fn _SetWinRTOutOfMemoryExceptionCallback(callback: usize) {
    WINRT_OOM_CALLBACK.store(callback, Ordering::Release);
}

pub(crate) fn winrt_oom_callback() -> usize {
    WINRT_OOM_CALLBACK.load(Ordering::Acquire)
}

pub unsafe extern "win64" fn _set_invalid_parameter_handler(h: usize) -> usize {
    INVALID_PARAM_HANDLER.swap(h, Ordering::SeqCst)
}
pub unsafe extern "win64" fn _get_invalid_parameter_handler() -> usize {
    INVALID_PARAM_HANDLER.load(Ordering::SeqCst)
}
pub unsafe extern "win64" fn _set_thread_local_invalid_parameter_handler(h: usize) -> usize {
    THREAD_INVALID_PARAM_HANDLER.with(|slot| slot.replace(h))
}
pub unsafe extern "win64" fn _get_thread_local_invalid_parameter_handler() -> usize {
    THREAD_INVALID_PARAM_HANDLER.with(|slot| slot.get())
}

fn dispatch_invalid_parameter(what: &str, args: [u64; 5]) {
    let local = THREAD_INVALID_PARAM_HANDLER.with(|slot| slot.get());
    if local != 0 {
        invoke_invalid_parameter_handler(local, what, args);
    } else {
        dispatch_process_invalid_parameter(what, args);
    }
}

pub(crate) fn dispatch_process_invalid_parameter(what: &str, args: [u64; 5]) {
    invoke_invalid_parameter_handler(INVALID_PARAM_HANDLER.load(Ordering::SeqCst), what, args);
}

fn invoke_invalid_parameter_handler(handler: usize, what: &str, args: [u64; 5]) {
    if handler != 0 {
        // The user may replace a handler or call into the CRT from the handler.
        // No TLS borrow or lock survives the call into guest code.
        let [expr, func, file, line, reserved] = args;
        unsafe { crate::call_guest8(handler, expr, func, file, line, reserved, 0, 0, 0) };
        return;
    }
    log::error!("CRT invalid parameter ({what}) with no handler installed: terminating (STATUS_INVALID_CRUNTIME_PARAMETER)");
    unsafe { crate::crash::report_here(&format!("CRT invalid parameter ({what})")) };
    pr::exit_process(0xC000_0417)
}

/// Release CRT checks pass no debug strings to the user handler.
pub fn invalid_parameter(what: &str) {
    dispatch_invalid_parameter(what, [0; 5]);
}

pub unsafe extern "win64" fn _invalid_parameter_noinfo() {
    invalid_parameter("_invalid_parameter_noinfo");
}
pub unsafe extern "win64" fn _invalid_parameter_noinfo_noreturn() -> ! {
    invalid_parameter("_invalid_parameter_noinfo_noreturn");
    pr::exit_process(0xC000_0417)
}
pub unsafe extern "win64" fn _invalid_parameter(
    expr: *const u16, func: *const u16, file: *const u16, line: u32, reserved: usize,
) {
    dispatch_invalid_parameter(
        "_invalid_parameter",
        [expr as u64, func as u64, file as u64, u64::from(line), reserved as u64],
    );
}
pub unsafe extern "win64" fn _invoke_watson(_e: *const u16, _f: *const u16, _file: *const u16, _line: u32, _r: usize) -> ! {
    log::error!("_invoke_watson: fatal CRT error");
    crate::crash::report_here("_invoke_watson");
    pr::exit_process(0xC000_0409)
}

pub unsafe extern "win64" fn _wassert(msg: *const u16, file: *const u16, line: u32) {
    crate::msvcrt::startup::assert_failure(
        &from_wide(msg),
        &from_wide(file),
        line,
        abort,
        (_wassert as *const (), "ucrtbase.dll", "_wassert"),
    )
}
pub unsafe extern "win64" fn _assert(msg: *const u8, file: *const u8, line: u32) {
    crate::msvcrt::startup::assert_failure(
        &from_ansi(msg),
        &from_ansi(file),
        line,
        abort,
        (_assert as *const (), "ucrtbase.dll", "_assert"),
    )
}

// Preserve the calling export when a C++ runtime delegates to UCRT abort.
pub(crate) unsafe fn abort_from(host: *const ()) -> ! {
    ABORT_BEHAVIOR.abort(host)
}

pub unsafe extern "win64" fn abort() -> ! {
    abort_from(abort as *const ())
}

pub unsafe extern "win64" fn terminate() -> ! {
    let h = _get_terminate();
    log::error!("terminate() called");
    if h != 0 {
        crate::call_guest8(h, 0, 0, 0, 0, 0, 0, 0, 0);
    }
    abort()
}
pub unsafe extern "win64" fn set_terminate(h: usize) -> usize {
    TERMINATE_HANDLER.with(|slot| slot.replace(h))
}
pub unsafe extern "win64" fn _get_terminate() -> usize {
    TERMINATE_HANDLER.with(|slot| slot.get())
}

// ---------------------------------------------------------------------------
// Signals
// ---------------------------------------------------------------------------

pub const SIGINT: i32 = 2;
pub const SIGILL: i32 = 4;
pub const SIGFPE: i32 = 8;
pub const SIGSEGV: i32 = 11;
pub const SIGTERM: i32 = 15;
pub const SIGBREAK: i32 = 21;
pub const SIGABRT: i32 = 22;
const SIG_DFL: usize = 0;
const SIG_IGN: usize = 1;
const SIG_ERR: usize = usize::MAX;

// Wine 12.0-rc2 dlls/msvcrt/except.c and tests/signal.c, LGPL-2.1-or-later.
// Copyright 2000 Jon Griffiths, 2005 Juan Lang. Signal callbacks are guest
// addresses. No host signal disposition is installed or modified.
static SIGNALS: Mutex<[usize; 23]> = Mutex::new([0; 23]);

thread_local! {
    // Exceptions are synchronous with the faulting thread. Ctrl+C, break,
    // termination and abort retain process-wide dispositions.
    static FAULT_SIGNALS: std::cell::Cell<[usize; 3]> = const { std::cell::Cell::new([0; 3]) };
}

fn signal_number(sig: i32) -> Option<i32> {
    match sig {
        SIGINT | SIGILL | SIGFPE | SIGSEGV | SIGTERM | SIGBREAK | SIGABRT => Some(sig),
        6 => Some(SIGABRT), // SIGABRT_COMPAT
        _ => None,
    }
}

fn update_signal(sig: i32, update: impl FnOnce(usize) -> usize) -> usize {
    let local = match sig {
        SIGILL => 0,
        SIGFPE => 1,
        SIGSEGV => 2,
        _ => {
            let mut slots = SIGNALS.lock().unwrap_or_else(|e| e.into_inner());
            let slot = &mut slots[sig as usize];
            let prev = *slot;
            *slot = update(prev);
            return prev;
        }
    };
    FAULT_SIGNALS.with(|storage| {
        let mut slots = storage.get();
        let prev = slots[local];
        slots[local] = update(prev);
        storage.set(slots);
        prev
    })
}

fn take_signal(sig: i32) -> usize {
    update_signal(sig, |handler| if handler == SIG_IGN { SIG_IGN } else { SIG_DFL })
}

fn invalid_signal(legacy: bool, what: &str) {
    errno::set(EINVAL);
    if !legacy {
        invalid_parameter(what);
    }
}

pub(crate) unsafe fn signal_impl(sig: i32, h: usize, legacy: bool) -> usize {
    let Some(sig) = signal_number(sig) else {
        invalid_signal(legacy, "signal: invalid signal number");
        return SIG_ERR;
    };
    // The historical SIG_GET query never installs a pointer. Reject SIG_SGE,
    // SIG_ACK and SIG_ERR rather than dispatching them as guest addresses.
    if matches!(h, 3 | 4 | SIG_ERR) {
        invalid_signal(legacy, "signal: invalid disposition");
        return SIG_ERR;
    }
    update_signal(sig, |old| if h == 2 { old } else { h })
}

pub unsafe extern "win64" fn signal(sig: i32, h: usize) -> usize {
    signal_impl(sig, h, false)
}

// Save and restore each callback's exception data so a nested signal sees
// only its own record. Dispositions were updated before entering guest code.
unsafe fn call_signal(handler: usize, sig: i32, subcode: i32, ptrs: *mut c_void) {
    let slot = __pxcptinfoptrs();
    let fpe = __fpecode();
    let fault = matches!(sig, SIGSEGV | SIGFPE | SIGILL);
    let saved_record = slot.read();
    let saved_fpe = fpe.read();
    if fault {
        slot.write(ptrs);
    }
    if sig == SIGFPE {
        fpe.write(subcode);
    }
    crate::call_guest8(handler, sig as u64, subcode as u64, 0, 0, 0, 0, 0, 0);
    if sig == SIGFPE {
        fpe.write(saved_fpe);
    }
    if fault {
        slot.write(saved_record);
    }
}

// Release UCRT abort checks the current disposition first. The default
// leaves error reporting enabled, unlike an explicit raise(SIGABRT), which
// terminates with exit code 3. Acquire and consume the handler together so
// another thread cannot install a different disposition between the two.
pub(crate) unsafe fn raise_abrt_if_installed() {
    match take_signal(SIGABRT) {
        SIG_DFL | SIG_IGN => {}
        handler => call_signal(handler, SIGABRT, 0, std::ptr::null_mut()),
    }
}

pub(crate) unsafe fn raise_impl(sig: i32, legacy: bool) -> i32 {
    let Some(sig) = signal_number(sig) else {
        invalid_signal(legacy, "raise: invalid signal number");
        return -1;
    };
    match take_signal(sig) {
        SIG_IGN => 0,
        SIG_DFL => {
            log::error!("raise({sig}): default action, terminating with code 3");
            pr::exit_process(3)
        }
        handler => {
            let subcode = if sig == SIGFPE { 0x8c } else { 0 }; // _FPE_EXPLICITGEN
            call_signal(handler, sig, subcode, std::ptr::null_mut());
            0
        }
    }
}

pub unsafe extern "win64" fn raise(sig: i32) -> i32 {
    raise_impl(sig, false)
}

pub unsafe extern "win64" fn __pxcptinfoptrs() -> *mut *mut c_void {
    thread_local!(static P: std::cell::Cell<*mut c_void> = const { std::cell::Cell::new(std::ptr::null_mut()) });
    P.with(|c| c.as_ptr())
}

pub unsafe extern "win64" fn __fpecode() -> *mut i32 {
    thread_local!(static P: std::cell::Cell<i32> = const { std::cell::Cell::new(0) });
    P.with(|c| c.as_ptr())
}

// The seven STATUS_FLOAT_* exception codes are consecutive. The MSVC
// _FPE_* subcodes in include/msvcrt/float.h use a different order.
fn exception_signal(code: u32) -> Option<(i32, i32)> {
    match code {
        crate::unwind::STATUS_ACCESS_VIOLATION => Some((SIGSEGV, 0)),
        crate::unwind::STATUS_ILLEGAL_INSTRUCTION | 0xc000_0096 => Some((SIGILL, 0)),
        0xc000_008d..=0xc000_0093 => {
            const CODES: [i32; 7] = [0x82, 0x83, 0x86, 0x81, 0x84, 0x8a, 0x85];
            Some((SIGFPE, CODES[(code - 0xc000_008d) as usize]))
        }
        _ => None,
    }
}

pub unsafe extern "win64" fn _seh_filter_exe(_code: u32, ptrs: *mut c_void) -> i32 {
    if ptrs.is_null() {
        return 0;
    }
    let record = ptrs.cast::<*const u32>().read_unaligned();
    if record.is_null() {
        return 0;
    }
    let Some((sig, detail)) = exception_signal(record.read_unaligned()) else {
        return 0;
    };
    match take_signal(sig) {
        SIG_DFL => 0, // EXCEPTION_CONTINUE_SEARCH
        SIG_IGN => -1,
        handler => {
            call_signal(handler, sig, detail, ptrs);
            -1 // EXCEPTION_CONTINUE_EXECUTION
        }
    }
}

pub unsafe extern "win64" fn _seh_filter_dll(code: u32, ptrs: *mut c_void) -> i32 {
    // Wine's __CppXcptFilter: DLL startup only filters C++ exceptions.
    if code != crate::unwind::CXX_EXCEPTION {
        return 0;
    }
    _seh_filter_exe(code, ptrs)
}

pub unsafe extern "win64" fn _XcptFilter(code: u32, ptrs: *mut c_void) -> i32 {
    _seh_filter_exe(code, ptrs)
}

// ---------------------------------------------------------------------------
// Floating point control (MXCSR on x64)
// ---------------------------------------------------------------------------

// Win64 fenv encoding and exception selection adapted from Wine 12.0-rc2
// dlls/msvcrt/math.c (_setfp_sse, fenv_encode/decode) and include/msvcrt/fenv.h.
// Copyright 2000 Jon Griffiths. LGPL-2.1-or-later.

#[cfg(not(target_arch = "x86_64"))]
thread_local! {
    static MXCSR_TLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0x1F80) };
}

#[cfg(target_arch = "x86_64")]
fn get_mxcsr() -> u32 {
    let mut v: u32 = 0;
    unsafe { std::arch::asm!("stmxcsr [{}]", in(reg) &mut v, options(nostack)) };
    v
}
#[cfg(not(target_arch = "x86_64"))]
fn get_mxcsr() -> u32 {
    MXCSR_TLS.with(|c| c.get())
}

#[cfg(target_arch = "x86_64")]
fn set_mxcsr(v: u32) {
    unsafe { std::arch::asm!("ldmxcsr [{}]", in(reg) &v, options(nostack)) };
}
#[cfg(not(target_arch = "x86_64"))]
fn set_mxcsr(v: u32) {
    MXCSR_TLS.with(|c| c.set(v));
}

/// Current guest thread's x86 MXCSR register (synchronized with `x86-runtime`).
pub fn guest_mxcsr() -> u32 {
    get_mxcsr()
}

/// Update the guest thread's x86 MXCSR register (synchronized with `x86-runtime`).
pub fn set_guest_mxcsr(v: u32) {
    set_mxcsr(v & 0xFFFF);
}

const EM_INEXACT: u32 = 0x1;
const EM_UNDERFLOW: u32 = 0x2;
const EM_OVERFLOW: u32 = 0x4;
const EM_ZERODIVIDE: u32 = 0x8;
const EM_INVALID: u32 = 0x10;
const EM_DENORMAL: u32 = 0x80000;
const FE_ALL_EXCEPT: u32 = EM_INEXACT | EM_UNDERFLOW | EM_OVERFLOW | EM_ZERODIVIDE | EM_INVALID;
const MCW_EM: u32 = FE_ALL_EXCEPT | EM_DENORMAL;
const MCW_RC: u32 = 0x300;
const MCW_DN: u32 = 0x0300_0000;
const MCW_IC: u32 = 0x40000;

fn mxcsr_to_cw(m: u32) -> u32 {
    // MXCSR mask bits 7..12 mirror status bits 0..5.
    let mut cw = status_from_mxcsr(m >> 7) | ((m >> 5) & MCW_RC);
    cw |= match (m & 0x8000 != 0, m & 0x40 != 0) {
        (true, true) => 0x0100_0000,
        (false, true) => 0x0200_0000,
        (true, false) => 0x0300_0000,
        _ => 0,
    };
    cw
}

fn status_to_mxcsr(s: u32) -> u32 {
    ((s & EM_INVALID) >> 4)
        | ((s & EM_DENORMAL) >> 18)
        | ((s & EM_ZERODIVIDE) >> 1)
        | ((s & EM_OVERFLOW) << 1)
        | ((s & EM_UNDERFLOW) << 3)
        | ((s & EM_INEXACT) << 5)
}

fn cw_to_mxcsr(cw: u32) -> u32 {
    let mut m = (status_to_mxcsr(cw) << 7) | ((cw & MCW_RC) << 5);
    m |= match cw & MCW_DN {
        0x0100_0000 => 0x8040,
        0x0200_0000 => 0x40,
        0x0300_0000 => 0x8000,
        _ => 0,
    };
    m
}

fn controlfp(new: u32, mask: u32) -> u32 {
    let mask = mask & (MCW_EM | MCW_RC | MCW_DN);
    let old = get_mxcsr();
    let cur = mxcsr_to_cw(old);
    let cw = (cur & !mask) | (new & mask);
    if cw != cur {
        // A control-only change clears SSE status. Queries and no-op updates
        // preserve it, as does an explicit environment restore below.
        set_mxcsr(cw_to_mxcsr(cw));
    }
    cw
}

pub unsafe extern "win64" fn _controlfp(new: u32, mask: u32) -> u32 {
    controlfp(new, mask & !EM_DENORMAL)
}
pub unsafe extern "win64" fn _set_controlfp(new: u32, mask: u32) {
    _controlfp(new, mask);
}
pub unsafe extern "win64" fn _control87(new: u32, mask: u32) -> u32 {
    controlfp(new, mask)
}
pub unsafe extern "win64" fn __control87_2(new: u32, mask: u32, x87: *mut u32, sse: *mut u32) -> i32 {
    let v = controlfp(new, mask);
    if !x87.is_null() {
        x87.write_unaligned(v);
    }
    if !sse.is_null() {
        sse.write_unaligned(v);
    }
    1
}
pub(crate) fn invalid_controlfp(new: u32, mask: u32) -> bool {
    // Precision control is not supported on x64.
    new & mask & !(MCW_EM | MCW_RC | MCW_DN | MCW_IC) != 0
}
pub unsafe extern "win64" fn _controlfp_s(cur: *mut u32, new: u32, mask: u32) -> i32 {
    if invalid_controlfp(new, mask) {
        invalid_parameter("_controlfp_s");
        if !cur.is_null() {
            cur.write_unaligned(controlfp(0, 0));
        }
        errno::set(EINVAL);
        return EINVAL;
    }
    let v = _controlfp(new, mask);
    if !cur.is_null() {
        cur.write_unaligned(v);
    }
    0
}

pub(super) fn status_from_mxcsr(m: u32) -> u32 {
    let mut s = 0;
    if m & 0x1 != 0 {
        s |= 0x10; // _SW_INVALID
    }
    if m & 0x2 != 0 {
        s |= 0x80000; // _SW_DENORMAL
    }
    if m & 0x4 != 0 {
        s |= 0x8; // _SW_ZERODIVIDE
    }
    if m & 0x8 != 0 {
        s |= 0x4; // _SW_OVERFLOW
    }
    if m & 0x10 != 0 {
        s |= 0x2; // _SW_UNDERFLOW
    }
    if m & 0x20 != 0 {
        s |= 0x1; // _SW_INEXACT
    }
    s
}

pub unsafe extern "win64" fn _clearfp() -> u32 {
    let m = get_mxcsr();
    set_mxcsr(m & !0x3F);
    status_from_mxcsr(m)
}
pub unsafe extern "win64" fn _statusfp() -> u32 {
    status_from_mxcsr(get_mxcsr())
}
pub unsafe extern "win64" fn _statusfp2(x87: *mut u32, sse: *mut u32) {
    let s = status_from_mxcsr(get_mxcsr());
    if !x87.is_null() {
        x87.write_unaligned(0);
    }
    if !sse.is_null() {
        sse.write_unaligned(s);
    }
}
pub unsafe extern "win64" fn _fpreset() {
    set_mxcsr(0x1F80);
}
pub unsafe extern "win64" fn fegetround() -> i32 {
    // MSVC FE_* values: TONEAREST 0, DOWNWARD 0x100, UPWARD 0x200, TOWARDZERO 0x300
    (((get_mxcsr() >> 13) & 3) << 8) as i32
}
pub unsafe extern "win64" fn __fpe_flt_rounds() -> i32 {
    // C99/C11 FLT_ROUNDS mapping from MXCSR RC bits (14:13):
    // 0 (TONEAREST) -> 1, 1 (DOWNWARD) -> 3, 2 (UPWARD) -> 2, 3 (TOWARDZERO) -> 0.
    match (get_mxcsr() >> 13) & 3 {
        0 => 1,
        1 => 3,
        2 => 2,
        3 => 0,
        _ => -1,
    }
}
pub unsafe extern "win64" fn fesetround(r: i32) -> i32 {
    if r as u32 & !MCW_RC != 0 {
        return 1;
    }
    controlfp(r as u32, MCW_RC);
    0
}

// x64 UCRT fenv_t is two 32-bit words. It duplicates the SSE exception
// and rounding bits in the top byte. Denormal is represented by bit 5
// instead of bit 19, and the two flush controls are in bits 10..11.
fn fenv_encode(word: u32) -> u32 {
    let flags = (word & FE_ALL_EXCEPT) | ((word & EM_DENORMAL) >> 14);
    let round = word & MCW_RC;
    flags | (flags << 24) | round | (round << 22) | ((word & MCW_DN) >> 14)
}

fn fenv_decode(encoded: u32) -> Option<u32> {
    let word = (encoded & (FE_ALL_EXCEPT | MCW_RC)) | ((encoded & 0x0c20) << 14);
    (fenv_encode(word) == encoded).then_some(word)
}

fn set_exception_bits(mask: u32, value: u32) {
    let bits = status_to_mxcsr(mask & FE_ALL_EXCEPT);
    set_mxcsr((get_mxcsr() & !bits) | (status_to_mxcsr(value) & bits));
}

pub unsafe extern "win64" fn fegetenv(env: *mut u32) -> i32 {
    if env.is_null() {
        return 1;
    }
    let m = get_mxcsr();
    env.write_unaligned(fenv_encode(mxcsr_to_cw(m)));
    env.add(1).write_unaligned(fenv_encode(status_from_mxcsr(m)));
    0
}

pub unsafe extern "win64" fn fesetenv(env: *const u32) -> i32 {
    if env.is_null() {
        return 1;
    }
    let (control, status) = (env.read_unaligned(), env.add(1).read_unaligned());
    if control == 0 && status == 0 {
        _fpreset(); // FE_DFL_ENV
        return 0;
    }
    let (Some(cw), Some(sw)) = (fenv_decode(control), fenv_decode(status)) else {
        return 1;
    };
    set_mxcsr(cw_to_mxcsr(cw) | status_to_mxcsr(sw));
    0
}

pub unsafe extern "win64" fn fegetexceptflag(status: *mut u32, excepts: i32) -> i32 {
    if status.is_null() {
        return 1;
    }
    status.write_unaligned(fenv_encode(_statusfp() & excepts as u32));
    0
}

pub unsafe extern "win64" fn fesetexceptflag(status: *const u32, excepts: i32) -> i32 {
    let mask = excepts as u32 & FE_ALL_EXCEPT;
    if mask == 0 {
        return 0;
    }
    if status.is_null() {
        return 1;
    }
    let Some(value) = fenv_decode(status.read_unaligned() & fenv_encode(mask)) else {
        return 1;
    };
    set_exception_bits(mask, value);
    0
}

pub unsafe extern "win64" fn feclearexcept(e: i32) -> i32 {
    set_exception_bits(e as u32, 0);
    0
}
pub unsafe extern "win64" fn fetestexcept(e: i32) -> i32 {
    (status_from_mxcsr(get_mxcsr()) as i32) & e
}
pub unsafe extern "win64" fn feholdexcept(env: *mut u32) -> i32 {
    if fegetenv(env) != 0 {
        return 1;
    }
    set_mxcsr((get_mxcsr() & !0x3f) | 0x1f80);
    0
}

// MSVCR120 uses an older, unmirrored fenv_t. Keep its private DLL entry
// points on the same per-thread MXCSR as _statusfp, _controlfp and UCRT.
const MSVCR120_CONTROL: u32 = FE_ALL_EXCEPT | MCW_RC;

pub(crate) unsafe extern "win64" fn msvcr120_fegetenv(env: *mut u32) -> i32 {
    if env.is_null() {
        return 1;
    }
    let m = get_mxcsr();
    env.write_unaligned(mxcsr_to_cw(m) & MSVCR120_CONTROL);
    env.add(1).write_unaligned(status_from_mxcsr(m));
    0
}

pub(crate) unsafe extern "win64" fn msvcr120_fesetenv(env: *const u32) -> i32 {
    if env.is_null() {
        return 1;
    }
    let (control, status) = (env.read_unaligned(), env.add(1).read_unaligned());
    if control == 0 && status == 0 {
        _fpreset();
        return 0;
    }
    let cw = (mxcsr_to_cw(get_mxcsr()) & !MSVCR120_CONTROL) | (control & MSVCR120_CONTROL);
    let sw = status | ((status & 0x20) << 14);
    set_mxcsr(cw_to_mxcsr(cw) | status_to_mxcsr(sw));
    0
}

pub(crate) unsafe extern "win64" fn msvcr120_feholdexcept(env: *mut u32) -> i32 {
    if msvcr120_fegetenv(env) != 0 {
        return 1;
    }
    set_mxcsr((get_mxcsr() & !0x3f) | cw_to_mxcsr(FE_ALL_EXCEPT));
    0
}

pub(crate) unsafe extern "win64" fn msvcr120_fegetexceptflag(status: *mut u32, excepts: i32) -> i32 {
    if status.is_null() {
        return 1;
    }
    let sw = _statusfp() & excepts as u32;
    status.write_unaligned((sw & FE_ALL_EXCEPT) | ((sw & EM_DENORMAL) >> 14));
    0
}

pub(crate) unsafe extern "win64" fn msvcr120_fesetexceptflag(status: *const u32, excepts: i32) -> i32 {
    let mask = excepts as u32 & FE_ALL_EXCEPT;
    if mask == 0 {
        return 0;
    }
    if status.is_null() {
        return 1;
    }
    set_exception_bits(mask, status.read_unaligned());
    0
}

pub(crate) unsafe extern "win64" fn msvcr120_feraiseexcept(excepts: i32) -> i32 {
    set_exception_bits(excepts as u32, FE_ALL_EXCEPT);
    0
}

pub(crate) unsafe extern "win64" fn msvcr120_feupdateenv(env: *const u32) -> i32 {
    let pending = fetestexcept(FE_ALL_EXCEPT as i32);
    if msvcr120_fesetenv(env) != 0 {
        return 1;
    }
    msvcr120_feraiseexcept(pending)
}

// ---------------------------------------------------------------------------
// Threads
// ---------------------------------------------------------------------------

// Thread startup ownership follows Wine 12.0-rc2 dlls/msvcrt/thread.c,
// Copyright 2000 Jon Griffiths. SPDX-License-Identifier: LGPL-2.1-or-later
//
// _beginthread owns the returned handle. _beginthreadex leaves it with
// the caller. Both hold a module reference across the guest start routine.
struct StartModule(usize);

impl StartModule {
    fn acquire(entry: usize, legacy: bool) -> Self {
        let module = if legacy {
            None
        } else {
            crate::try_loader().and_then(|loader| {
                let base = loader.module_from_address(entry)?;
                loader.add_ref_module(base, false).then_some(base)
            })
        };
        Self(module.unwrap_or_default())
    }
}

impl Drop for StartModule {
    fn drop(&mut self) {
        if self.0 != 0 {
            if let Some(loader) = crate::try_loader() {
                loader.free_library(self.0);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct BeginThread {
    entry: usize,
    arg: usize,
    auto_close: usize,
    module: usize,
}

thread_local! {
    static THREAD_START_RESOURCES: std::cell::Cell<(usize, usize)> =
        const { std::cell::Cell::new((0, 0)) };
}

unsafe fn release_thread_resources() {
    // Clear the slots before FreeLibrary, which can call into guest code.
    let (handle, module) = THREAD_START_RESOURCES.with(|slot| slot.replace((0, 0)));
    if handle != 0 {
        crate::kernel32::threads::CloseHandle(handle as HANDLE);
    }
    drop(StartModule(module));
}

unsafe extern "win64" fn begin_thread_tramp(
    p: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
) -> u64 {
    let b = (p as *const BeginThread).read_unaligned();
    THREAD_START_RESOURCES.with(|slot| slot.set((b.auto_close, b.module)));
    let result = crate::call_guest8(b.entry, b.arg as u64, 0, 0, 0, 0, 0, 0, 0);
    release_thread_resources();
    if b.auto_close == 0 { result as u32 as u64 } else { 0 }
}

/// The native startup trampoline must be callable through VA_DISPATCH.
pub(crate) fn register_host_thunks() {
    super::cxx::register_host_thunks();
    let addr = begin_thread_tramp as *const () as usize;
    crate::register_native_va(addr as u64, addr);
}

unsafe fn invalid_thread_start(legacy: bool) {
    errno::set(EINVAL);
    if legacy {
        crate::msvcrt::_invalid_parameter(std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, 0);
    } else {
        invalid_parameter("_beginthread: null start routine");
    }
}

unsafe fn start_thread(
    sec: *mut c_void,
    stack: u32,
    entry: usize,
    arg: *mut c_void,
    flags: u32,
    tid: *mut u32,
    automatic: bool,
    legacy: bool,
) -> usize {
    const CREATE_SUSPENDED: u32 = 4;
    let handle_flags = crate::kernel32::threads::sec_attr_inherit_flags(sec);
    let size = if stack == 0 {
        crate::thread::DEFAULT_STACK_SIZE.load(Ordering::Relaxed)
    } else {
        stack as usize
    };
    register_host_thunks();
    let trampoline = begin_thread_tramp as *const () as usize;
    crate::debug_assert_guest_callable(trampoline, "ucrt::_beginthread");
    let arg = arg as usize;
    // Acquire before the host thread starts. If CreateThread fails or a
    // suspended thread never runs, dropping its closure releases the module.
    let module = StartModule::acquire(entry, legacy);
    // Publish the handle before allowing the callback to run. A one-slot
    // channel never makes the creator wait for DLL_THREAD_ATTACH to return.
    let (publish, receive) = if automatic {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };
    let body = Box::new(move || {
        let auto_close = if let Some(rx) = receive {
            let Ok(handle) = rx.recv() else { return 0 };
            handle
        } else {
            0
        };
        let mut module = module;
        let data = BeginThread { entry, arg, auto_close, module: std::mem::take(&mut module.0) };
        drop(module);
        // No allocation, lock, or module guard must be live at _endthread.
        crate::call_guest8(trampoline, &data as *const _ as u64, 0, 0, 0, 0, 0, 0, 0) as u32
    });
    match crate::thread::spawn_with_start_address(body, size, flags & CREATE_SUSPENDED != 0, false, entry) {
        Ok(thread) => {
            if !tid.is_null() {
                tid.write_unaligned(thread.tid.load(Ordering::Relaxed) as u32);
            }
            let handle = crate::handles::insert_with_flags(thread, handle_flags);
            if let Some(tx) = publish {
                if tx.send(handle as usize).is_err() {
                    // The thread was terminated before executing its body.
                    crate::kernel32::threads::CloseHandle(handle);
                    errno::set(errno::EAGAIN);
                    return usize::MAX;
                }
            }
            handle as usize
        }
        Err(error) => {
            let code = match error.raw_os_error() {
                Some(libc::EAGAIN) => 164, // ERROR_MAX_THRDS_REACHED
                Some(code) => errno_to_win32(code),
                None => err::ERROR_NOT_ENOUGH_MEMORY,
            };
            crate::teb::set_last_error(code);
            super::process::dosmaperr(code);
            if automatic { usize::MAX } else { 0 }
        }
    }
}

pub(crate) unsafe fn beginthread_impl(
    f: Option<unsafe extern "win64" fn(*mut c_void)>,
    stack: u32,
    arg: *mut c_void,
    legacy: bool,
) -> usize {
    let Some(f) = f else {
        invalid_thread_start(legacy);
        return usize::MAX;
    };
    start_thread(std::ptr::null_mut(), stack, f as usize, arg, 0, std::ptr::null_mut(), true, legacy)
}

pub unsafe extern "win64" fn _beginthread(
    f: Option<unsafe extern "win64" fn(*mut c_void)>,
    stack: u32,
    arg: *mut c_void,
) -> usize {
    beginthread_impl(f, stack, arg, false)
}

pub(crate) unsafe fn beginthreadex_impl(
    sec: *mut c_void,
    stack: u32,
    start: Option<crate::thread::ThreadProc>,
    arg: *mut c_void,
    flags: u32,
    tid: *mut u32,
    legacy: bool,
) -> usize {
    let Some(start) = start else {
        invalid_thread_start(legacy);
        return 0;
    };
    start_thread(sec, stack, start as usize, arg, flags, tid, false, legacy)
}

pub unsafe extern "win64" fn _beginthreadex(
    sec: *mut c_void,
    stack: u32,
    start: Option<crate::thread::ThreadProc>,
    arg: *mut c_void,
    flags: u32,
    tid: *mut u32,
) -> usize {
    beginthreadex_impl(sec, stack, start, arg, flags, tid, false)
}

pub unsafe extern "win64" fn _endthreadex(code: u32) -> ! {
    release_thread_resources();
    crate::thread::exit_current_thread(code)
}
pub unsafe extern "win64" fn _endthread() -> ! {
    _endthreadex(0)
}

// ---------------------------------------------------------------------------
// new handler
// ---------------------------------------------------------------------------

static NEW_HANDLER: AtomicUsize = AtomicUsize::new(0);
static NEW_MODE: AtomicI32 = AtomicI32::new(0);

pub unsafe extern "win64" fn _set_new_handler(h: usize) -> usize {
    NEW_HANDLER.swap(h, Ordering::SeqCst)
}
pub unsafe extern "win64" fn _query_new_handler() -> usize {
    NEW_HANDLER.load(Ordering::SeqCst)
}
pub unsafe extern "win64" fn _callnewh(size: usize) -> i32 {
    let h = NEW_HANDLER.load(Ordering::SeqCst);
    if h == 0 {
        return 0;
    }
    let r = crate::call_guest8(h, size as u64, 0, 0, 0, 0, 0, 0, 0) as i32;
    (r != 0) as i32
}
pub unsafe extern "win64" fn _set_new_mode(m: i32) -> i32 {
    if m != 0 && m != 1 {
        errno::set(EINVAL);
        invalid_parameter("_set_new_mode");
        return -1;
    }
    NEW_MODE.swap(m, Ordering::SeqCst)
}
pub unsafe extern "win64" fn _query_new_mode() -> i32 {
    NEW_MODE.load(Ordering::SeqCst)
}

// ---------------------------------------------------------------------------
// conio
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn _cputs(s: *const u8) -> i32 {
    super::conio::cputs(s)
}

pub unsafe extern "win64" fn _getch() -> i32 {
    super::conio::getch()
}

pub unsafe extern "win64" fn _kbhit() -> i32 {
    super::conio::kbhit()
}

/// Resolve the Windows command interpreter (`%COMSPEC%`, defaulting to
/// `C:\Windows\System32\cmd.exe`) if a real guest executable exists at that path.
pub(crate) fn resolve_comspec() -> Option<String> {
    #[cfg(target_os = "ios")]
    {
        return None;
    }
    #[cfg(not(target_os = "ios"))]
    {
        let comspec = pr::get_env("COMSPEC")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "C:\\Windows\\System32\\cmd.exe".into());
        let host = crate::path::to_host(&comspec)?;
        if host.is_file() && !crate::path::is_protected_host_write(&host) {
            Some(comspec)
        } else {
            None
        }
    }
}

pub unsafe extern "win64" fn system(cmd: *const u8) -> i32 {
    super::process::run_system(cmd)
}

pub unsafe extern "win64" fn __threadid() -> u32 {
    crate::teb::thread_id()
}
pub unsafe extern "win64" fn __threadhandle() -> HANDLE {
    crate::handles::CURRENT_THREAD
}

pub unsafe extern "win64" fn _crt_debugger_hook(_r: i32) {}

// Private UCRT runtime/EH exports (imported via `api-ms-win-crt-private-l1-1-0.dll` by
// inbox/OS-built Windows DLLs such as `d3dcompiler_47.dll`).
pub unsafe extern "win64" fn _CxxThrowException(
    exception_object: *mut c_void,
    throw_info: *const u8,
) {
    crate::misc::vcruntime140::_CxxThrowException(exception_object, throw_info)
}

pub unsafe extern "win64" fn __C_specific_handler(
    exc_record: *mut crate::unwind::ExceptionRecord,
    establisher_frame: u64,
    context_record: *mut crate::unwind::Context,
    dispatcher_context: *mut crate::unwind::DispatcherContext,
) -> u32 {
    crate::misc::vcruntime140::__C_specific_handler(
        exc_record,
        establisher_frame,
        context_record,
        dispatcher_context,
    )
}

pub unsafe extern "win64" fn __CxxFrameHandler3(
    exc_record: *mut crate::unwind::ExceptionRecord,
    establisher_frame: u64,
    context_record: *mut crate::unwind::Context,
    dispatcher_context: *mut crate::unwind::DispatcherContext,
) -> u32 {
    crate::misc::vcruntime140::__CxxFrameHandler3(
        exc_record,
        establisher_frame,
        context_record,
        dispatcher_context,
    )
}

// On Win64 the compiler passes the cookie as uintptr_t. Share the
// context-capturing failure path, including its noncontinuable report.
// @exports __report_gsfailure
pub use crate::msvcrt::startup::__report_gsfailure;

// Reuse the original entry points to preserve handler state and avoid a
// Rust frame before capturing the caller's CONTEXT. Despite the older
// one-argument .spec spelling, x64 _setjmp and _setjmpex both save RDX
// in Frame (Wine 12.0-rc2 dlls/ntdll/{ntdll.spec,signal_x86_64.c}).
// @exports __std_terminate _purecall _set_purecall_handler _get_purecall_handler _set_se_translator
// @exports _get_unexpected set_unexpected unexpected __intrinsic_setjmp __intrinsic_setjmpex longjmp _local_unwind
pub use crate::misc::vcruntime140::{
    __intrinsic_setjmp, __intrinsic_setjmp as __intrinsic_setjmpex, __std_terminate,
    _get_purecall_handler, _get_unexpected, _local_unwind, _purecall, _set_purecall_handler, _set_se_translator, longjmp,
    set_unexpected, unexpected,
};

pub unsafe extern "win64" fn _o__purecall() -> ! {
    crate::misc::vcruntime140::_purecall()
}

pub unsafe extern "win64" fn _o___std_type_info_destroy_list(root_node: *mut c_void) {
    crate::misc::vcruntime140::__std_type_info_destroy_list(root_node)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beep_forwards_invalid_frequency_without_changing_crt_errno() {
        let beep: unsafe extern "win64" fn(u32, u32) = _beep;
        assert_eq!(crate::lookup("ucrtbase.dll", "_beep"), Some(beep as *const ()));
        let saved_error = crate::teb::last_error();
        let saved_errno = errno::get();
        errno::set(17);
        for hz in [0, 36, 32_768, u32::MAX] {
            crate::teb::set_last_error(0);
            unsafe { beep(hz, 0) };
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(errno::get(), 17);
        }
        errno::set(saved_errno);
        crate::teb::set_last_error(saved_error);
    }

    #[test]
    fn argument_slot_addresses_do_not_require_a_process_config() {
        unsafe {
            assert_eq!(__p___argc() as *const (), DATA_ARGC.0);
            assert_eq!(__p___argv() as *const (), DATA_ARGV.0);
            assert_eq!(__p___wargv() as *const (), DATA_WARGV.0);
            assert_eq!(__p__acmdln() as *const (), DATA_ACMDLN.0);
            assert_eq!(__p__wcmdln() as *const (), DATA_WCMDLN.0);
            assert_eq!(__p__pgmptr() as *const (), DATA_PGMPTR.0);
            assert_eq!(__p__wpgmptr() as *const (), DATA_WPGMPTR.0);
        }
    }

    #[test]
    fn ucrt_cookie_failure_keeps_the_context_capturing_win64_entry_point() {
        let expected: unsafe extern "win64" fn(usize) -> ! = __report_gsfailure;
        assert_eq!(
            crate::lookup("ucrtbase.dll", "__report_gsfailure"),
            Some(expected as *const ()),
        );
    }

    #[test]
    fn release_abort_only_dispatches_installed_handlers_and_honors_their_edits() {
        static OBSERVED: AtomicU32 = AtomicU32::new(0);
        unsafe extern "win64" fn on_abort(
            sig: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            let previous = signal(SIGABRT, SIG_IGN);
            let before = _set_abort_behavior(0, 2);
            if previous == SIG_DFL && sig == SIGABRT as u64 {
                OBSERVED.store(before, Ordering::Relaxed);
            }
            0
        }
        unsafe {
            type Set = unsafe extern "win64" fn(u32, u32) -> u32;
            let set: Set = std::mem::transmute(crate::lookup("ucrtbase.dll", "_set_abort_behavior").unwrap());
            assert_eq!(crate::lookup("ucrtbase.dll", "abort"), Some(abort as *const ()));
            assert_eq!(crate::lookup("ucrtbase.dll", "_assert"), Some(_assert as *const ()));
            assert_eq!(crate::lookup("ucrtbase.dll", "_wassert"), Some(_wassert as *const ()));
            let old = set(2, u32::MAX);
            let saved = signal(SIGABRT, SIG_DFL);
            OBSERVED.store(0, Ordering::Relaxed);
            raise_abrt_if_installed();
            let first = signal(SIGABRT, on_abort as *const () as usize);
            raise_abrt_if_installed();
            raise_abrt_if_installed();
            let last = signal(SIGABRT, saved);
            let after = set(old, u32::MAX);
            assert_eq!((first, last), (SIG_DFL, SIG_IGN));
            assert_eq!(OBSERVED.load(Ordering::Relaxed), 2);
            assert_eq!(after, 0);
            let fresh = crate::msvcrt::startup::AbortBehavior::new(140);
            assert_eq!(fresh.set(0, 0), 2);
        }
    }

    #[test]
    fn error_and_abort_modes_preserve_unselected_values() {
        unsafe {
            let old = _set_error_mode(2);
            assert_eq!(_set_error_mode(3), 2);
            let saved_errno = errno::get();
            let bad = set_error_mode_impl(4, |name| assert_eq!(name, "_set_error_mode"));
            assert_eq!((bad, errno::get(), _set_error_mode(3)), (-1, EINVAL, 2));
            _set_error_mode(old);
            errno::set(saved_errno);

            let old = _set_abort_behavior(0x22, u32::MAX);
            assert_eq!(_set_abort_behavior(0x11, 0x03), 0x22);
            assert_eq!(_set_abort_behavior(0, 0), 0x21);
            _set_abort_behavior(old, u32::MAX);
        }
    }

    #[test]
    fn signal_filters_supply_unaligned_exception_records_and_restore_tls() {
        static CALLS: Mutex<Vec<(i32, i32, usize, i32)>> = Mutex::new(Vec::new());
        unsafe extern "win64" fn handler(
            s: u64, sub: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            let sig = s as i32;
            CALLS.lock().unwrap().push((
                sig, sub as i32, __pxcptinfoptrs().read() as usize, __fpecode().read(),
            ));
            if sig == SIGFPE {
                // Re-enter the CRT while exception data is installed.
                signal(SIGSEGV, handler as *const () as usize);
                raise(SIGSEGV);
                CALLS.lock().unwrap().push((
                    sig, sub as i32, __pxcptinfoptrs().read() as usize, __fpecode().read(),
                ));
            }
            0
        }
        unsafe {
            CALLS.lock().unwrap().clear();
            let exe: unsafe extern "win64" fn(u32, *mut c_void) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_seh_filter_exe").unwrap());
            let dll: unsafe extern "win64" fn(u32, *mut c_void) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_seh_filter_dll").unwrap());
            let mut pointer_bytes = [0u8; 17];
            let mut record_bytes = [0u8; 153];
            let ptrs = pointer_bytes.as_mut_ptr().add(1).cast::<c_void>();
            let record = record_bytes.as_mut_ptr().add(1).cast::<u32>();
            let av = crate::unwind::STATUS_ACCESS_VIOLATION;
            let div = 0xc000_008e;
            let saved_errno = errno::get();
            let saved_record = __pxcptinfoptrs().replace(0x1234usize as *mut c_void);
            let saved_fpe = __fpecode().replace(0x42);
            let initial_av = signal(SIGSEGV, SIG_DFL);
            let initial_fpe = signal(SIGFPE, handler as *const () as usize);
            let initial_break = signal(SIGBREAK, handler as *const () as usize);

            assert_eq!(exe(div, std::ptr::null_mut()), 0);
            assert_eq!(exe(div, ptrs), 0);
            ptrs.cast::<*mut u32>().write_unaligned(record);
            record.write_unaligned(div);
            assert_eq!(dll(div, ptrs), 0);
            let other = std::thread::spawn(|| signal(SIGFPE, SIG_IGN)).join().unwrap();
            assert_eq!(other, SIG_DFL);
            assert_eq!(exe(div, ptrs), -1);
            assert_eq!(exe(div, ptrs), 0);
            assert_eq!(__pxcptinfoptrs().read() as usize, 0x1234);
            assert_eq!(__fpecode().read(), 0x42);
            assert_eq!(raise(SIGBREAK), 0);
            assert_eq!(signal(SIGBREAK, initial_break), SIG_DFL);

            record.write_unaligned(av);
            assert_eq!(_XcptFilter(av, ptrs), 0);
            assert_eq!(signal(SIGSEGV, SIG_IGN), SIG_DFL);
            assert_eq!(exe(av, ptrs), -1);
            assert_eq!(exe(av, ptrs), -1);
            assert_eq!(signal(SIGSEGV, initial_av), SIG_IGN);
            assert_eq!(signal(SIGFPE, initial_fpe), SIG_DFL);
            assert_eq!(raise_impl(7, true), -1);
            assert_eq!(signal_impl(-1, SIG_DFL, true), SIG_ERR);
            assert_eq!(errno::get(), EINVAL);
            __pxcptinfoptrs().write(saved_record);
            __fpecode().write(saved_fpe);
            errno::set(saved_errno);
            assert_eq!(&*CALLS.lock().unwrap(), &[
                (SIGFPE, 0x83, ptrs as usize, 0x83),
                (SIGSEGV, 0, 0, 0x83),
                (SIGFPE, 0x83, ptrs as usize, 0x83),
                (SIGBREAK, 0, 0x1234, 0x42),
            ]);
            assert_eq!(pointer_bytes[0], 0);
            assert_eq!(record_bytes[0], 0);
        }
    }

    #[test]
    fn crt_thread_ownership_suspended_start_and_unaligned_id() {
        use crate::kernel32::threads as kt;
        use std::ptr::{null, null_mut};
        static CALLED: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn automatic(gate: *mut c_void) {
            if kt::WaitForSingleObject(gate, 5_000) == WAIT_OBJECT_0 {
                CALLED.fetch_add(1, Ordering::SeqCst);
            }
        }
        unsafe extern "win64" fn extended(arg: *mut c_void) -> u32 {
            CALLED.fetch_add(1, Ordering::SeqCst);
            arg as usize as u32
        }
        unsafe {
            let begin: unsafe extern "win64" fn(
                Option<unsafe extern "win64" fn(*mut c_void)>, u32, *mut c_void,
            ) -> usize = std::mem::transmute(crate::lookup("ucrtbase.dll", "_beginthread").unwrap());
            let begin_ex: unsafe extern "win64" fn(
                *mut c_void, u32, Option<crate::thread::ThreadProc>, *mut c_void, u32, *mut u32,
            ) -> usize = std::mem::transmute(crate::lookup("ucrtbase.dll", "_beginthreadex").unwrap());
            CALLED.store(0, Ordering::SeqCst);
            let gate = kt::CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!gate.is_null());
            let raw = begin(Some(automatic), 0, gate);
            assert_ne!(raw, usize::MAX);
            let owned = raw as HANDLE;
            let copy = crate::handles::duplicate(owned).unwrap();
            assert_ne!(kt::SetEvent(gate), FALSE);
            assert_eq!(kt::WaitForSingleObject(copy, 5_000), WAIT_OBJECT_0);
            assert_eq!(CALLED.load(Ordering::SeqCst), 1);
            assert!(crate::handles::get(owned).is_none());
            let mut exit = u32::MAX;
            assert_ne!(kt::GetExitCodeThread(copy, &mut exit), FALSE);
            assert_eq!(exit, 0);
            kt::CloseHandle(copy);
            kt::CloseHandle(gate);

            let mut bytes = [0xcc; 6];
            let id = bytes.as_mut_ptr().add(1).cast::<u32>();
            let mut attrs = [0u8; 25];
            attrs[17] = 1; // SECURITY_ATTRIBUTES.bInheritHandle at offset 16
            let extended = begin_ex(
                attrs.as_mut_ptr().add(1).cast(), 0, Some(extended),
                0xcafe_1234usize as *mut c_void, 4, id,
            ) as HANDLE;
            assert!(!extended.is_null());
            assert_eq!(kt::GetThreadId(extended), id.read_unaligned());
            assert_eq!((bytes[0], bytes[5]), (0xcc, 0xcc));
            assert_eq!(crate::handles::get_flags(extended), Some(crate::handles::HANDLE_FLAG_INHERIT));
            assert_eq!(kt::WaitForSingleObject(extended, 0), WAIT_TIMEOUT);
            assert_eq!(CALLED.load(Ordering::SeqCst), 1);
            assert_eq!(kt::ResumeThread(extended), 1);
            assert_eq!(kt::WaitForSingleObject(extended, 5_000), WAIT_OBJECT_0);
            assert_eq!(CALLED.load(Ordering::SeqCst), 2);
            assert_ne!(kt::GetExitCodeThread(extended, &mut exit), FALSE);
            assert_eq!(exit, 0xcafe_1234);
            assert_ne!(kt::CloseHandle(extended), FALSE);
        }
    }

    #[test]
    fn onexit_handles_unaligned_tables_growth_and_reentrant_registration() {
        static TABLE: AtomicUsize = AtomicUsize::new(0);
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn first(
            _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            let prev = CALLS.load(Ordering::Relaxed);
            CALLS.store(prev * 10 + 1, Ordering::Relaxed);
            0
        }
        unsafe extern "win64" fn second(
            _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            let prev = CALLS.load(Ordering::Relaxed);
            CALLS.store(prev * 10 + 2, Ordering::Relaxed);
            _register_onexit_function(
                TABLE.load(Ordering::Relaxed) as *mut OnexitTable, first as *const () as usize,
            ) as u64
        }
        unsafe {
            let run: unsafe extern "win64" fn(*mut OnexitTable) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_o__execute_onexit_table").unwrap());
            let mut bytes = [0x55u8; 26];
            let table = bytes.as_mut_ptr().add(1).cast::<OnexitTable>();
            TABLE.store(table as usize, Ordering::Relaxed);
            CALLS.store(0, Ordering::Relaxed);
            assert_eq!(_initialize_onexit_table(std::ptr::null_mut()), -1);
            assert_eq!(_register_onexit_function(std::ptr::null_mut(), 0), -1);
            assert_eq!(run(std::ptr::null_mut()), -1);
            // All three fields initially hold the same non-null sentinel.
            assert_eq!(_initialize_onexit_table(table), 0);
            assert!(table.read_unaligned().first.is_null());
            assert_eq!(_register_onexit_function(table, first as *const () as usize), 0);
            for _ in 0..40 {
                assert_eq!(_register_onexit_function(table, 0), 0);
            }
            assert_eq!(_register_onexit_function(table, second as *const () as usize), 0);
            assert_eq!(_initialize_onexit_table(table), 0);
            assert_eq!(table.read_unaligned().lengths(), Some((42, 64)));
            assert_eq!(run(table), 0);
            assert_eq!(CALLS.load(Ordering::Relaxed), 21);
            assert_eq!(run(table), 0);
            assert_eq!(CALLS.load(Ordering::Relaxed), 211);
            assert_eq!(run(table), 0);
            assert!(table.read_unaligned().first.is_null());
            assert_eq!((bytes[0], bytes[25]), (0x55, 0x55));
            TABLE.store(0, Ordering::Relaxed);
        }
    }

    #[test]
    fn startup_modes_validate_and_share_handler_state() {
        static INVALID: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn reject(
            _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            INVALID.fetch_add(1, Ordering::Relaxed);
            0
        }
        unsafe {
            let get_app: unsafe extern "win64" fn() -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_query_app_type").unwrap());
            let app = get_app();
            _set_app_type(2);
            assert_eq!(get_app(), 2);
            _set_app_type(app);
            let old_errno = errno::get();
            let invalid = _set_thread_local_invalid_parameter_handler(reject as *const () as usize);
            INVALID.store(0, Ordering::Relaxed);
            let mode = _set_new_mode(1);
            assert_eq!(_set_new_mode(2), -1);
            assert_eq!(_query_new_mode(), 1);
            assert_eq!(_get_pgmptr(std::ptr::null_mut()), EINVAL);
            assert_eq!(_get_wpgmptr(std::ptr::null_mut()), EINVAL);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(_configure_narrow_argv(-1), EINVAL);
            assert_eq!(_configure_wide_argv(3), EINVAL);
            assert_eq!(_configure_narrow_argv(0), 0);
            assert_eq!(_beginthread(None, 0, std::ptr::null_mut()), usize::MAX);
            assert_eq!(_beginthreadex(
                std::ptr::null_mut(), 0, None, std::ptr::null_mut(), 0, std::ptr::null_mut(),
            ), 0);
            assert_eq!(super::super::env::_putenv_s(std::ptr::null(), b"x\0".as_ptr()), EINVAL);
            assert_eq!(super::super::env::_wputenv_s(to_wide_z("x").as_ptr(), std::ptr::null()), EINVAL);
            assert_eq!(INVALID.load(Ordering::Relaxed), 9);
            _set_thread_local_invalid_parameter_handler(invalid);
            _set_new_mode(mode);
            errno::set(old_errno);
            let marker = reject as *const () as usize;
            let set_oom: unsafe extern "win64" fn(usize) = std::mem::transmute(
                crate::lookup("ucrtbase.dll", "_SetWinRTOutOfMemoryExceptionCallback").unwrap(),
            );
            let old_callback = winrt_oom_callback();
            set_oom(marker);
            assert_eq!(std::thread::spawn(winrt_oom_callback).join().unwrap(), marker);
            set_oom(old_callback);
            let saved = set_terminate(marker);
            let inherited = std::thread::spawn(|| set_terminate(0)).join().unwrap();
            assert_eq!(inherited, 0);
            assert_eq!(_get_terminate(), marker);
            assert_eq!(set_terminate(saved), marker);
            let saved = _set_purecall_handler(marker);
            assert_eq!(crate::misc::vcruntime140::_get_purecall_handler(), marker);
            assert_eq!(_set_purecall_handler(saved), marker);
            let translator = _set_se_translator(marker);
            assert_eq!(crate::misc::vcruntime140::_set_se_translator(translator), marker);
            let saved = set_unexpected(marker);
            assert_eq!(_get_unexpected(), marker);
            assert_eq!(set_unexpected(saved), marker);
            for (name, addr) in [
                ("__intrinsic_setjmp", __intrinsic_setjmp as *const ()),
                ("__intrinsic_setjmpex", __intrinsic_setjmp as *const ()),
                ("longjmp", longjmp as *const ()),
                ("_local_unwind", _local_unwind as *const ()),
                ("__std_terminate", __std_terminate as *const ()),
                ("_purecall", _purecall as *const ()),
            ] {
                assert_eq!(crate::lookup("ucrtbase.dll", name), Some(addr), "{name}");
            }
        }
    }

    #[test]
    fn thread_parameter_handler_precedes_global_and_forwards_stack_slot() {
        static LOCAL_ARGS: Mutex<Option<[u64; 5]>> = Mutex::new(None);
        static GLOBAL_ARGS: Mutex<Option<[u64; 5]>> = Mutex::new(None);
        unsafe extern "win64" fn local(
            a: u64, b: u64, c: u64, d: u64, e: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            *LOCAL_ARGS.lock().unwrap() = Some([a, b, c, d, e]);
            _set_thread_local_invalid_parameter_handler(0);
            0
        }
        unsafe extern "win64" fn global(
            a: u64, b: u64, c: u64, d: u64, e: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            *GLOBAL_ARGS.lock().unwrap() = Some([a, b, c, d, e]);
            0
        }
        let g = global as *const () as usize;
        let l = local as *const () as usize;
        unsafe {
            let old_global = _set_invalid_parameter_handler(g);
            let old_local = _set_thread_local_invalid_parameter_handler(l);
            let states = std::thread::spawn(|| {
                (_get_thread_local_invalid_parameter_handler(), _get_invalid_parameter_handler())
            }).join().unwrap();
            let strings = [65u16, 0, 66, 0, 67, 0];
            let a = strings.as_ptr();
            let b = a.add(2);
            let c = a.add(4);
            let reserved = 0x1234_5678_9abc_def0;
            _invalid_parameter(a, b, c, 37, reserved);
            let first_global = GLOBAL_ARGS.lock().unwrap().take();
            let after_local = _get_thread_local_invalid_parameter_handler();
            let mut buf = [0xabu8; 4];
            let err = crate::ucrt::string::memcpy_s(buf.as_mut_ptr().cast(), buf.len(), std::ptr::null(), 1);
            _set_thread_local_invalid_parameter_handler(old_local);
            _set_invalid_parameter_handler(old_global);
            assert_eq!(states, (0, g));
            assert_eq!(after_local, 0);
            assert_eq!(first_global, None);
            assert_eq!(LOCAL_ARGS.lock().unwrap().take(), Some([a as u64, b as u64, c as u64, 37, reserved as u64]));
            assert_eq!(GLOBAL_ARGS.lock().unwrap().take(), Some([0; 5]));
            assert_eq!((err, buf), (EINVAL, [0; 4]));
        }
    }

    unsafe fn collect_wide_env(mut p: *mut *mut u16) -> Vec<String> {
        assert!(!p.is_null(), "wide env table pointer must not be null");
        let mut out = Vec::new();
        while !(*p).is_null() {
            out.push(from_wide(*p));
            p = p.add(1);
        }
        out
    }

    unsafe fn collect_narrow_env(mut p: *mut *mut u8) -> Vec<String> {
        assert!(!p.is_null(), "narrow env table pointer must not be null");
        let mut out = Vec::new();
        while !(*p).is_null() {
            out.push(from_ansi(*p));
            p = p.add(1);
        }
        out
    }

    #[test]
    fn crt_environment_keeps_entry_order_pointers_and_win32_isolation() {
        use super::super::env::{_putenv, _wgetenv, _wputenv, getenv};
        const FIRST: &str = "__CRT_ENV_KEY_A";
        const SECOND: &str = "__CRT_ENV_KEY_B";
        const OTHER: &str = "__CRT_ENV_WIN32_ONLY";
        let old = [FIRST, SECOND, OTHER].map(|name| (name, pr::get_env(name)));
        for (name, _) in &old {
            update_env(name, None);
        }
        unsafe {
            let count = collect_narrow_env(current_environ().0).len();
            assert_eq!(_putenv(b"__CRT_ENV_KEY_A=alpha\0".as_ptr()), 0);
            let (a, w) = current_environ();
            let first_a = a.add(count).read();
            let first_w = w.add(count).read();
            assert_eq!(from_ansi(first_a), "__CRT_ENV_KEY_A=alpha");
            assert_eq!(getenv(b"__crt_env_key_a\0".as_ptr()), first_a.add(FIRST.len() + 1));
            assert_eq!(_wgetenv(to_wide_z(FIRST).as_ptr()), first_w.add(FIRST.len() + 1));
            pr::set_env(OTHER, Some("external"));
            assert_eq!(_wputenv(to_wide_z("__CRT_ENV_KEY_B=β").as_ptr()), 0);
            let (a, w) = current_environ();
            assert!(getenv(b"__CRT_ENV_WIN32_ONLY\0".as_ptr()).is_null());
            assert_eq!(pr::get_env(OTHER).as_deref(), Some("external"));
            assert_eq!(a.add(count).read(), first_a);
            assert_eq!(w.add(count).read(), first_w);
            let second_a = a.add(count + 1).read();
            let second_w = w.add(count + 1).read();
            assert_eq!(from_wide(second_w), "__CRT_ENV_KEY_B=β");
            assert_eq!(_putenv(b"__crt_env_key_a=next\0".as_ptr()), 0);
            let (a, w) = current_environ();
            assert_eq!(from_ansi(a.add(count).read()), "__crt_env_key_a=next");
            assert_eq!(a.add(count + 1).read(), second_a);
            assert_eq!(w.add(count + 1).read(), second_w);
            assert_eq!(from_ansi(first_a), "__CRT_ENV_KEY_A=alpha");
            assert_eq!(_putenv(b"__CRT_ENV_KEY_A=\0".as_ptr()), 0);
            let (a, w) = current_environ();
            assert_eq!(a.add(count).read(), second_a);
            assert_eq!(w.add(count).read(), second_w);
            assert!(a.add(count + 1).read().is_null());
            assert!(w.add(count + 1).read().is_null());
        }
        for (name, value) in old {
            update_env(name, value.as_deref());
        }
    }

    #[test]
    fn initial_environment_exports_snapshot_isolation_unicode_and_empty() {
        unsafe {
            // 1. Verify actual DLL exports resolve via both ucrtbase.dll and api-ms-win-crt-runtime-l1-1-0.dll.
            let wide_export = crate::lookup("ucrtbase.dll", "_get_initial_wide_environment")
                .expect("ucrtbase.dll!_get_initial_wide_environment must be exported");
            let narrow_export = crate::lookup("ucrtbase.dll", "_get_initial_narrow_environment")
                .expect("ucrtbase.dll!_get_initial_narrow_environment must be exported");
            assert_eq!(
                crate::lookup("api-ms-win-crt-runtime-l1-1-0.dll", "_get_initial_wide_environment"),
                Some(wide_export)
            );
            assert_eq!(
                crate::lookup("api-ms-win-crt-runtime-l1-1-0.dll", "_get_initial_narrow_environment"),
                Some(narrow_export)
            );
            let call_initial_wide: unsafe extern "win64" fn() -> *mut *mut u16 =
                std::mem::transmute(wide_export);
            let call_initial_narrow: unsafe extern "win64" fn() -> *mut *mut u8 =
                std::mem::transmute(narrow_export);

            // 2. Simulate guest child process environment override (including wide/non-ASCII & surrogate pair).
            let child_vars = vec![
                ("=C:".to_string(), r"C:\example".to_string()),
                ("CHILD_KEY".to_string(), "orig".to_string()),
                ("TO_DELETE".to_string(), "gone".to_string()),
                ("UNICODE_VAL".to_string(), "café_日本語_🚀".to_string()),
            ];
            let encoded = pr::encode_env_list(&child_vars);
            let decoded = pr::decode_env_list(&encoded).expect("decode_env_list");
            pr::replace_env(decoded);

            assert_eq!(pr::get_env("=C:").as_deref(), Some(r"C:\example"));
            assert_eq!(_initialize_wide_environment(), 0);
            assert_eq!(_initialize_narrow_environment(), 0);

            let init_w = call_initial_wide();
            let init_a = call_initial_narrow();
            let initial_slot = crate::lookup("ucrtbase.dll", "__dcrt_initial_narrow_environment")
                .unwrap().cast::<*mut *mut u8>();
            assert_eq!(initial_slot.read_unaligned(), init_a);
            let os_copy: unsafe extern "win64" fn() -> *mut u16 = std::mem::transmute(
                crate::lookup("ucrtbase.dll", "__dcrt_get_wide_environment_from_os").unwrap(),
            );
            let expected_block = pr::environment_units();
            let first = os_copy();
            let second = os_copy();
            assert!(!first.is_null() && !second.is_null());
            assert_ne!(first, second);
            assert_eq!(std::slice::from_raw_parts(first, expected_block.len()), expected_block);
            first.write(0);
            assert_eq!(second.read(), '=' as u16);
            assert!(heap::free(first.cast()));
            assert!(heap::free(second.cast()));
            assert_eq!(call_initial_wide(), init_w, "initial wide pointer must be stable");
            assert_eq!(call_initial_narrow(), init_a, "initial narrow pointer must be stable");

            let expected = vec![
                "CHILD_KEY=orig".to_string(),
                "TO_DELETE=gone".to_string(),
                "UNICODE_VAL=café_日本語_🚀".to_string(),
            ];
            assert_eq!(collect_wide_env(init_w), expected);
            assert_eq!(collect_narrow_env(init_a), expected);

            // Verify raw UTF-16 encoding of the surrogate pair in UNICODE_VAL entry.
            let unicode_w_entry = wide_slice(*init_w.add(2));
            let expected_utf16: Vec<u16> = "UNICODE_VAL=café_日本語_🚀".encode_utf16().collect();
            assert_eq!(unicode_w_entry, expected_utf16.as_slice());

            // Mutable environ tables must be distinct allocations from initial snapshots.
            let mut_w_before = *__p__wenviron() as *mut *mut u16;
            let mut_a_before = *__p__environ() as *mut *mut u8;
            assert_ne!(mut_w_before, init_w);
            assert_ne!(mut_a_before, init_a);
            assert_eq!(collect_wide_env(mut_w_before), expected);
            assert_eq!(collect_narrow_env(mut_a_before), expected);

            // 3. Mutate via _wputenv, _putenv, SetEnvironmentVariableW, and direct mutable table write.
            let add_w = to_wide_z("ADDED_W=new_value");
            assert_eq!(super::super::env::_wputenv(add_w.as_ptr()), 0);
            assert_eq!(super::super::env::_putenv(b"CHILD_KEY=mutated\0".as_ptr()), 0);
            let del_w = to_wide_z("TO_DELETE=");
            assert_eq!(super::super::env::_wputenv(del_w.as_ptr()), 0);
            let k32_k = to_wide_z("K32_ONLY");
            let k32_v = to_wide_z("from_kernel32");
            assert_ne!(
                crate::kernel32::process::SetEnvironmentVariableW(k32_k.as_ptr(), k32_v.as_ptr()),
                0
            );

            // Mutable CRT environ reflects CRT mutations.
            let mut_w_after = *__p__wenviron() as *mut *mut u16;
            let mut_a_after = *__p__environ() as *mut *mut u8;
            let mut_w_entries = collect_wide_env(mut_w_after);
            let mut_a_entries = collect_narrow_env(mut_a_after);
            assert!(mut_w_entries.contains(&"ADDED_W=new_value".to_string()));
            assert!(mut_w_entries.contains(&"CHILD_KEY=mutated".to_string()));
            assert!(!mut_w_entries.iter().any(|s| s.starts_with("TO_DELETE=")));
            assert_eq!(mut_a_entries, mut_w_entries);

            // Direct in-place clobber of mutable table must not affect initial snapshot.
            *mut_w_after = std::ptr::null_mut();
            *mut_a_after = std::ptr::null_mut();

            // Initial snapshot pointers and contents remain completely unchanged.
            assert_eq!(call_initial_wide(), init_w);
            assert_eq!(call_initial_narrow(), init_a);
            assert_eq!(collect_wide_env(call_initial_wide()), expected);
            assert_eq!(collect_narrow_env(call_initial_narrow()), expected);

            // 4. Empty environment returns non-null, immediately NULL-terminated tables.
            pr::replace_env(Vec::new());
            let empty_w = call_initial_wide();
            let empty_a = call_initial_narrow();
            assert_eq!(initial_slot.read_unaligned(), empty_a);
            let raw = os_copy();
            assert!(!raw.is_null());
            assert_eq!(raw.cast::<[u16; 2]>().read(), [0, 0]);
            assert!(heap::free(raw.cast()));
            assert!(!empty_w.is_null());
            assert!(!empty_a.is_null());
            assert!((*empty_w).is_null(), "empty wide initial env must be NULL-terminated at [0]");
            assert!((*empty_a).is_null(), "empty narrow initial env must be NULL-terminated at [0]");
            assert!(collect_wide_env(empty_w).is_empty());
            assert!(collect_narrow_env(empty_a).is_empty());

            // 5. Restore standard default environment for any subsequent serial tests.
            pr::init_env(&[]);
            let restored_w = call_initial_wide();
            let restored_entries = collect_wide_env(restored_w);
            assert!(
                restored_entries.iter().any(|s| s == "OS=Windows_NT"),
                "init_env snapshot should include default Windows environment"
            );
        }
    }

    #[test]
    fn fpe_flt_rounds_tracks_mxcsr_rounding_mode() {
        unsafe {
            let saved = fegetround();
            assert_eq!(fesetround(0x000), 0); // FE_TONEAREST
            assert_eq!(__fpe_flt_rounds(), 1);
            assert_eq!(fesetround(0x300), 0); // FE_TOWARDZERO
            assert_eq!(__fpe_flt_rounds(), 0);
            assert_eq!(fesetround(0x200), 0); // FE_UPWARD
            assert_eq!(__fpe_flt_rounds(), 2);
            assert_eq!(fesetround(0x100), 0); // FE_DOWNWARD
            assert_eq!(__fpe_flt_rounds(), 3);
            assert_eq!(fesetround(saved), 0);
        }
    }

    #[test]
    fn getch_kbhit_reads_from_console_pipe_and_eof() {
        use crate::kernel32::file::{GetStdHandle, SetStdHandle};
        use crate::kernel32::threads::CloseHandle;
        const STD_INPUT_HANDLE: u32 = -10i32 as u32;
        unsafe {
            let mut fds = [0i32; 2];
            assert_eq!(libc::pipe(fds.as_mut_ptr()), 0);
            let old_in = GetStdHandle(STD_INPUT_HANDLE);
            let h_read = crate::kernel32::file::wrap_owned_fd(
                std::os::fd::FromRawFd::from_raw_fd(fds[0]),
                crate::kernel32::file::FileKind::Pipe,
                "test-getch-pipe".into(),
                0x8000_0000,
            );
            assert_eq!(SetStdHandle(STD_INPUT_HANDLE, h_read), TRUE);

            assert_eq!(_kbhit(), 0);
            assert_eq!(libc::write(fds[1], b"Az".as_ptr() as *const c_void, 2), 2);
            assert_eq!(_kbhit(), 1);
            assert_eq!(_getch(), b'A' as i32);
            assert_eq!(_getch(), b'z' as i32);
            assert_eq!(_kbhit(), 0);
            // A split CRLF is a single line ending, even when the writer
            // leaves the pipe open after a bare CR.
            assert_eq!(libc::write(fds[1], b"1\r".as_ptr().cast(), 2), 2);
            let mut text = [0x55; 4];
            let mut count = 0;
            assert_eq!(crate::ucrt::conio::_cgets_s(text.as_mut_ptr(), 4, &mut count), 0);
            assert_eq!((count, text), (1, [b'1', 0, 0x55, 0x55]));
            assert_eq!(libc::write(fds[1], b"\n".as_ptr().cast(), 1), 1);
            assert_eq!(_kbhit(), 0);
            libc::close(fds[1]);
            assert_eq!(_getch(), -1);
            assert_eq!(_kbhit(), 0);

            assert_eq!(SetStdHandle(STD_INPUT_HANDLE, old_in), TRUE);
            CloseHandle(h_read);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn kbhit_and_getch_detect_single_keystroke_on_canonical_pty() {
        use crate::kernel32::file::{GetStdHandle, SetStdHandle};
        use crate::kernel32::threads::CloseHandle;
        const STD_INPUT_HANDLE: u32 = -10i32 as u32;
        unsafe {
            let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            assert!(master >= 0);
            assert_eq!(libc::grantpt(master), 0);
            assert_eq!(libc::unlockpt(master), 0);
            let slave_name = libc::ptsname(master);
            assert!(!slave_name.is_null());
            let slave = libc::open(slave_name, libc::O_RDWR | libc::O_NOCTTY);
            assert!(slave >= 0);

            // Ensure canonical input + CR->NL translation are enabled (normal host terminal state).
            let mut tio: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(slave, &mut tio), 0);
            tio.c_iflag |= libc::ICRNL;
            tio.c_lflag |= libc::ICANON | libc::ECHO;
            assert_eq!(libc::tcsetattr(slave, libc::TCSANOW, &tio), 0);

            let old_in = GetStdHandle(STD_INPUT_HANDLE);
            let h_tty = crate::kernel32::file::wrap_owned_fd(
                std::os::fd::FromRawFd::from_raw_fd(slave),
                crate::kernel32::file::FileKind::Console,
                "test-kbhit-pty".into(),
                0x8000_0000,
            );
            assert_eq!(SetStdHandle(STD_INPUT_HANDLE, h_tty), TRUE);

            // Empty canonical PTY reports 0.
            assert_eq!(_kbhit(), 0);
            // Write a single character WITHOUT newline; _kbhit must report 1 and preserve ICANON.
            assert_eq!(libc::write(master, b"A".as_ptr() as *const c_void, 1), 1);
            // Allow kernel PTY line discipline to deliver byte to slave queue.
            let mut ready = 0;
            for _ in 0..20 {
                ready = _kbhit();
                if ready != 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(ready, 1, "_kbhit must detect single keystroke on ICANON PTY before Enter");

            let mut after_kbhit: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(slave, &mut after_kbhit), 0);
            assert_ne!(after_kbhit.c_lflag & libc::ICANON, 0, "_kbhit must restore ICANON");

            assert_eq!(_getch(), b'A' as i32);
            assert_eq!(_kbhit(), 0);

            let mut after_getch: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(slave, &mut after_getch), 0);
            assert_ne!(after_getch.c_lflag & libc::ICANON, 0, "_getch must restore ICANON");
            assert_ne!(after_getch.c_iflag & libc::ICRNL, 0, "_getch must restore ICRNL");

            // Enter key (0x0D) arriving while _getch() is active must NOT be translated to LF (0x0A).
            let writer = std::thread::spawn(move || {
                let mut cur: libc::termios = std::mem::zeroed();
                for _ in 0..200 {
                    if libc::tcgetattr(slave, &mut cur) == 0 && (cur.c_iflag & libc::ICRNL) == 0 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                assert_eq!(libc::write(master, b"\r".as_ptr() as *const c_void, 1), 1);
            });
            assert_eq!(_getch(), b'\r' as i32, "_getch must return CR (0x0D) for Enter on ICRNL PTY");
            writer.join().unwrap();

            let mut after_cr: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(slave, &mut after_cr), 0);
            assert_ne!(after_cr.c_lflag & libc::ICANON, 0, "_getch must restore ICANON after CR");
            assert_ne!(after_cr.c_iflag & libc::ICRNL, 0, "_getch must restore ICRNL after CR");

            // Terminal arrow and function keys use two CRT calls. Unknown
            // sequences and a solitary Escape must remain byte-for-byte intact.
            let keys = b"\x1b[A\x1bOP\x1b[1;5D\x1b[?Xabc\x1b";
            assert_eq!(libc::write(master, keys.as_ptr().cast(), keys.len()), keys.len() as isize);
            assert_eq!(_getch(), 0xe0);
            assert_eq!(_kbhit(), 1);
            assert_eq!(_getch(), 0x48);
            assert_eq!(crate::ucrt::conio::_getwch(), 0);
            assert_eq!(crate::ucrt::conio::_getwch(), 0x3b);
            assert_eq!(_getch(), 0xe0);
            assert_eq!(_getch(), 0x73);
            for &b in b"\x1b[?Xabc\x1b" {
                assert_eq!(_getch(), b as i32);
            }
            assert_eq!(_kbhit(), 0);

            assert_eq!(SetStdHandle(STD_INPUT_HANDLE, old_in), TRUE);
            CloseHandle(h_tty);
            libc::close(master);
        }
    }

    #[test]
    fn system_matches_windows_comspec_contract() {
        unsafe {
            let prev = pr::get_env("COMSPEC");
            pr::set_env("COMSPEC", Some("C:\\NonExistent\\cmd.exe"));
            assert_eq!(system(std::ptr::null()), 0);
            assert_eq!(super::super::process::_wsystem(std::ptr::null()), 0);
            assert_eq!(super::super::process::_wsystem(to_wide_z("echo hello").as_ptr()), -1);
            assert_eq!(errno::get(), errno::ENOENT);
            assert_eq!(system(b"echo hello\0".as_ptr()), -1);
            assert_eq!(errno::get(), errno::ENOENT);
            let huge = format!("{}\0", "a".repeat(33000));
            assert_eq!(system(huge.as_ptr()), -1);
            assert_eq!(errno::get(), 7); // E2BIG
            pr::set_env("COMSPEC", prev.as_deref());
        }
    }
}
