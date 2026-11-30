// Ported from Wine 11.23 dlls/msvcp140_atomic_wait/ (LGPL-2.1-or-later)
//! `msvcp140_atomic_wait.dll`: MSVC C++20 `<atomic>` wait/notify, `<shared_mutex>`
//! instance locking, `<execution>` parallel threadpool work, and `<chrono>` TZDB.
//!
//! Backed directly by `crate::sync` (`WaitOnAddress`, `WakeByAddressSingle`,
//! `WakeByAddressAll`, `SRWLOCK`), `crate::kernel32::threadpool` (`TpWork`),
//! `crate::ucrt::heap`, and host IANA timezone metadata.

use crate::kernel32::threadpool::{
    CloseThreadpoolWork, CreateThreadpoolWork, SubmitThreadpoolWork, TpWork,
    WaitForThreadpoolWorkCallbacks,
};
use crate::sync::{InitializeSRWLock, WaitOnAddress, WakeByAddressAll, WakeByAddressSingle};
use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_TIMEOUT};
use crate::types::{BOOL, DWORD, FALSE, INFINITE, SIZE_T, TRUE};
use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// 1. Hardware threads & CRT heap helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn __std_parallel_algorithms_hw_threads() -> u32 {
    crate::process::num_cpus().max(1)
}

pub unsafe extern "win64" fn __std_calloc_crt(count: usize, size: usize) -> *mut c_void {
    crate::ucrt::heap::calloc(count, size)
}

pub unsafe extern "win64" fn __std_free_crt(ptr: *mut c_void) {
    crate::ucrt::heap::free(ptr);
}

// ---------------------------------------------------------------------------
// 2. Parallel algorithms threadpool work wrappers
// ---------------------------------------------------------------------------

type WorkCb = unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void);

/// `TP_CALLBACK_PRIORITY_INVALID` in Windows SDK `winnt.h`.
const TP_CALLBACK_PRIORITY_INVALID: u32 = 3;

pub unsafe extern "win64" fn __std_create_threadpool_work(
    callback: Option<WorkCb>,
    context: *mut c_void,
    environ: *mut c_void,
) -> *mut TpWork {
    let Some(cb) = callback else {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    if !environ.is_null() {
        let env_bytes = environ as *const u8;
        let version = std::ptr::read_unaligned(env_bytes as *const u32);
        if version >= 3 {
            // TP_CALLBACK_ENVIRON_V3::CallbackPriority sits at offset 60 on Win64.
            let priority = std::ptr::read_unaligned(env_bytes.add(60) as *const u32);
            if priority >= TP_CALLBACK_PRIORITY_INVALID {
                crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
                return std::ptr::null_mut();
            }
        }
    }
    CreateThreadpoolWork(cb, context, environ)
}

pub unsafe extern "win64" fn __std_submit_threadpool_work(work: *mut TpWork) {
    if !work.is_null() {
        SubmitThreadpoolWork(work);
    }
}

pub unsafe extern "win64" fn __std_bulk_submit_threadpool_work(work: *mut TpWork, count: usize) {
    if work.is_null() {
        return;
    }
    for _ in 0..count {
        SubmitThreadpoolWork(work);
    }
}

pub unsafe extern "win64" fn __std_wait_for_threadpool_work_callbacks(
    work: *mut TpWork,
    cancel: BOOL,
) {
    if !work.is_null() {
        WaitForThreadpoolWorkCallbacks(work, cancel);
    }
}

pub unsafe extern "win64" fn __std_close_threadpool_work(work: *mut TpWork) {
    if !work.is_null() {
        CloseThreadpoolWork(work);
    }
}

// ---------------------------------------------------------------------------
// 3. Direct & indirect C++20 atomic wait / notify + striped mutex + 128-bit CAS
// ---------------------------------------------------------------------------

static ATOMIC_API_LEVEL: AtomicU32 = AtomicU32::new(2); // 2 = has WaitOnAddress

pub unsafe extern "win64" fn __std_atomic_set_api_level(requested: u32) -> u32 {
    let level = requested.min(2);
    ATOMIC_API_LEVEL.store(level, Ordering::Release);
    level
}

pub unsafe extern "win64" fn __std_atomic_has_cmpxchg16b() -> i32 {
    1
}

/// Striped locks used for atomic 128-bit CAS fallback (unaligned-safe across ARM64/x86_64)
/// and `__std_atomic_get_mutex` striped SRWLOCK table.
const ATOMIC_STRIPE_COUNT: usize = 64;

fn cas128_stripe(addr: usize) -> &'static Mutex<()> {
    static STRIPES: OnceLock<Box<[Mutex<()>; ATOMIC_STRIPE_COUNT]>> = OnceLock::new();
    let table = STRIPES.get_or_init(|| {
        let v: Vec<Mutex<()>> = (0..ATOMIC_STRIPE_COUNT).map(|_| Mutex::new(())).collect();
        v.into_boxed_slice().try_into().ok().unwrap()
    });
    &table[(addr >> 4) & (ATOMIC_STRIPE_COUNT - 1)]
}

#[repr(C)]
struct AtomicSrwSlot {
    srw: std::cell::UnsafeCell<usize>,
}
unsafe impl Sync for AtomicSrwSlot {}

pub unsafe extern "win64" fn __std_atomic_get_mutex(key: *const c_void) -> *mut c_void {
    static SLOTS: OnceLock<Box<[AtomicSrwSlot; ATOMIC_STRIPE_COUNT]>> = OnceLock::new();
    let table = SLOTS.get_or_init(|| {
        let v: Vec<AtomicSrwSlot> = (0..ATOMIC_STRIPE_COUNT)
            .map(|_| AtomicSrwSlot { srw: std::cell::UnsafeCell::new(0) })
            .collect();
        v.into_boxed_slice().try_into().ok().unwrap()
    });
    let idx = ((key as usize).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) & (ATOMIC_STRIPE_COUNT - 1);
    table[idx].srw.get().cast()
}

pub unsafe extern "win64" fn __std_atomic_compare_exchange_128(
    dest: *mut i64,
    exchange_high: i64,
    exchange_low: i64,
    comparand_result: *mut i64,
) -> u8 {
    if dest.is_null() || comparand_result.is_null() {
        return 0;
    }
    let _g = cas128_stripe(dest as usize).lock().unwrap_or_else(|e| e.into_inner());
    let cur_lo = std::ptr::read_unaligned(dest);
    let cur_hi = std::ptr::read_unaligned(dest.add(1));
    let exp_lo = std::ptr::read_unaligned(comparand_result);
    let exp_hi = std::ptr::read_unaligned(comparand_result.add(1));
    if cur_lo == exp_lo && cur_hi == exp_hi {
        std::ptr::write_unaligned(dest, exchange_low);
        std::ptr::write_unaligned(dest.add(1), exchange_high);
        1
    } else {
        std::ptr::write_unaligned(comparand_result, cur_lo);
        std::ptr::write_unaligned(comparand_result.add(1), cur_hi);
        0
    }
}

pub unsafe extern "win64" fn __std_atomic_wait_direct(
    addr: *mut c_void,
    cmp: *const c_void,
    size: SIZE_T,
    timeout: DWORD,
) -> BOOL {
    WaitOnAddress(addr, cmp, size, timeout)
}

pub unsafe extern "win64" fn __std_atomic_notify_one_direct(addr: *mut c_void) {
    WakeByAddressSingle(addr);
}

pub unsafe extern "win64" fn __std_atomic_notify_all_direct(addr: *mut c_void) {
    WakeByAddressAll(addr);
}

pub unsafe extern "win64" fn __std_execution_wait_on_uchar(addr: *mut u8, val: u8) {
    if addr.is_null() {
        return;
    }
    let mut cmp = val;
    let _ = WaitOnAddress(addr.cast(), (&mut cmp as *mut u8).cast(), 1, INFINITE);
}

pub unsafe extern "win64" fn __std_execution_wake_by_address_all(addr: *mut c_void) {
    if !addr.is_null() {
        WakeByAddressAll(addr);
    }
}

pub unsafe extern "win64" fn __std_atomic_wait_get_deadline(timeout: u64) -> u64 {
    if timeout == INFINITE as u64 || timeout == u64::MAX {
        return u64::MAX;
    }
    crate::kernel32::time::GetTickCount64().saturating_add(timeout)
}

pub unsafe extern "win64" fn __std_atomic_wait_get_remaining_timeout(deadline: u64) -> DWORD {
    if deadline == u64::MAX {
        return INFINITE;
    }
    let now = crate::kernel32::time::GetTickCount64();
    if now >= deadline {
        0
    } else {
        (deadline - now).min((INFINITE - 1) as u64) as DWORD
    }
}

const INDIRECT_BUCKETS: usize = 128;

struct IndirectBucket {
    gen: AtomicU64,
    lock: Mutex<()>,
    cv: Condvar,
}

fn indirect_bucket(addr: usize) -> &'static IndirectBucket {
    static BUCKETS: OnceLock<Box<[IndirectBucket; INDIRECT_BUCKETS]>> = OnceLock::new();
    let table = BUCKETS.get_or_init(|| {
        let v: Vec<IndirectBucket> = (0..INDIRECT_BUCKETS)
            .map(|_| IndirectBucket {
                gen: AtomicU64::new(0),
                lock: Mutex::new(()),
                cv: Condvar::new(),
            })
            .collect();
        v.into_boxed_slice().try_into().ok().unwrap()
    });
    let h = addr.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 57;
    &table[h & (INDIRECT_BUCKETS - 1)]
}

/// Indirect wait with custom equality callback `_Are_equal(storage, comparand, size, param)`.
///
/// Uses an atomic generation counter so the bucket lock is NEVER held while invoking
/// the guest predicate via `crate::call_guest8`, preventing re-entrancy deadlocks while
/// remaining free of lost wakeups.
pub unsafe extern "win64" fn __std_atomic_wait_indirect(
    storage: *const c_void,
    comparand: *mut c_void,
    size: SIZE_T,
    param: *mut c_void,
    are_equal: *const c_void,
    timeout: DWORD,
) -> BOOL {
    if storage.is_null() || comparand.is_null() || are_equal.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let bucket = indirect_bucket(storage as usize);
    let start = Instant::now();
    loop {
        let gen = bucket.gen.load(Ordering::Acquire);
        let eq = crate::call_guest8(
            are_equal as usize,
            storage as u64,
            comparand as u64,
            size as u64,
            param as u64,
            0,
            0,
            0,
            0,
        );
        if (eq & 0xFF) == 0 {
            return TRUE;
        }
        if timeout == 0 {
            crate::teb::set_last_error(ERROR_TIMEOUT);
            return FALSE;
        }
        let guard = bucket.lock.lock().unwrap_or_else(|e| e.into_inner());
        if bucket.gen.load(Ordering::Acquire) != gen {
            // A notify arrived while checking `_Are_equal`; return TRUE to let caller re-check.
            return TRUE;
        }
        if timeout == INFINITE {
            let _guard = bucket.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
            return TRUE;
        }
        let elapsed_ms = start.elapsed().as_millis();
        if elapsed_ms >= timeout as u128 {
            crate::teb::set_last_error(ERROR_TIMEOUT);
            return FALSE;
        }
        let rem = Duration::from_millis((timeout as u128 - elapsed_ms) as u64);
        let (_guard, res) = bucket.cv.wait_timeout(guard, rem).unwrap_or_else(|e| e.into_inner());
        if res.timed_out() {
            crate::teb::set_last_error(ERROR_TIMEOUT);
            return FALSE;
        }
        return TRUE;
    }
}

pub unsafe extern "win64" fn __std_atomic_notify_one_indirect(storage: *const c_void) {
    if storage.is_null() {
        return;
    }
    let bucket = indirect_bucket(storage as usize);
    let _guard = bucket.lock.lock().unwrap_or_else(|e| e.into_inner());
    bucket.gen.fetch_add(1, Ordering::Release);
    bucket.cv.notify_one();
}

pub unsafe extern "win64" fn __std_atomic_notify_all_indirect(storage: *const c_void) {
    if storage.is_null() {
        return;
    }
    let bucket = indirect_bucket(storage as usize);
    let _guard = bucket.lock.lock().unwrap_or_else(|e| e.into_inner());
    bucket.gen.fetch_add(1, Ordering::Release);
    bucket.cv.notify_all();
}

// ---------------------------------------------------------------------------
// 4. Shared mutex per-instance table (`std::shared_mutex` / `std::shared_timed_mutex`)
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct SharedMutex {
    pub srwlock: usize,
}

struct SharedMutexEntry {
    refs: usize,
    ptr: *mut SharedMutex,
}
unsafe impl Send for SharedMutexEntry {}

fn shared_mutex_map() -> &'static Mutex<HashMap<usize, SharedMutexEntry>> {
    static MAP: OnceLock<Mutex<HashMap<usize, SharedMutexEntry>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub unsafe extern "win64" fn __std_acquire_shared_mutex_for_instance(
    ptr: *mut c_void,
) -> *mut SharedMutex {
    let key = ptr as usize;
    let mut map = shared_mutex_map().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = map.get_mut(&key) {
        entry.refs += 1;
        return entry.ptr;
    }
    let boxed = Box::into_raw(Box::new(SharedMutex { srwlock: 0 }));
    InitializeSRWLock((&mut (*boxed).srwlock as *mut usize).cast());
    map.insert(key, SharedMutexEntry { refs: 1, ptr: boxed });
    boxed
}

pub unsafe extern "win64" fn __std_release_shared_mutex_for_instance(ptr: *mut c_void) {
    let key = ptr as usize;
    let to_free = {
        let mut map = shared_mutex_map().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&key) {
            entry.refs -= 1;
            if entry.refs == 0 {
                map.remove(&key).map(|e| e.ptr)
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some(raw) = to_free {
        drop(Box::from_raw(raw));
    }
}

// ---------------------------------------------------------------------------
// 5. C++20 `<chrono>` TZDB helpers (`__std_tzdb_*`)
// ---------------------------------------------------------------------------

const TZDB_ERROR_SUCCESS: u32 = 0;
const TZDB_ERROR_WIN: u32 = 1;

#[repr(C)]
pub struct TzdbTimeZones {
    pub error: u32,
    pub _pad: u32,
    pub ver: *mut c_char,
    pub count: u32,
    pub _pad2: u32,
    pub names: *mut *mut c_char,
    pub links: *mut *mut c_char,
}

#[repr(C)]
pub struct TzdbCurrentZone {
    pub error: u32,
    pub _pad: u32,
    pub name: *mut c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TzdbLeapSecond {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub negative: u16,
    pub reserved: u16,
}

#[repr(C)]
pub struct TzdbSysInfo {
    pub error: u32,
    pub _pad: u32,
    pub begin: i64,
    pub end: i64,
    pub offset: i32,
    pub save: i32,
    pub abbrev: *mut c_char,
}

unsafe fn alloc_cstr(s: &str) -> *mut c_char {
    let bytes = s.as_bytes();
    let p = crate::ucrt::heap::malloc(bytes.len() + 1) as *mut u8;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    *p.add(bytes.len()) = 0;
    p.cast()
}

fn detect_local_iana_zone() -> String {
    if let Ok(tz) = std::env::var("TZ") {
        let trimmed = tz.trim().trim_start_matches(':');
        if !trimmed.is_empty() && trimmed.is_ascii() {
            return trimmed.to_string();
        }
    }
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        let s = target.to_string_lossy();
        if let Some((_, rest)) = s.split_once("zoneinfo/") {
            if !rest.is_empty() {
                return rest.to_string();
            }
        }
    }
    "Etc/UTC".to_string()
}

/// Core canonical IANA time zones (guaranteed to include `UTC`, `Etc/UTC`,
/// and major regions; local host zone is always merged in if not present).
const BASE_IANA_ZONES: &[&str] = &[
    "Africa/Cairo",
    "Africa/Johannesburg",
    "America/Anchorage",
    "America/Chicago",
    "America/Denver",
    "America/Los_Angeles",
    "America/New_York",
    "America/Phoenix",
    "America/Sao_Paulo",
    "America/Toronto",
    "Asia/Dubai",
    "Asia/Hong_Kong",
    "Asia/Kolkata",
    "Asia/Seoul",
    "Asia/Shanghai",
    "Asia/Singapore",
    "Asia/Tokyo",
    "Australia/Sydney",
    "Etc/GMT",
    "Etc/UTC",
    "Europe/Amsterdam",
    "Europe/Berlin",
    "Europe/Helsinki",
    "Europe/London",
    "Europe/Madrid",
    "Europe/Moscow",
    "Europe/Paris",
    "Europe/Stockholm",
    "Europe/Warsaw",
    "Europe/Zurich",
    "Pacific/Auckland",
    "Pacific/Honolulu",
    "UTC",
];

/// Historical IANA/UTC leap seconds (1972-07-01 through 2017-01-01, 27 entries).
const IANA_LEAP_SECONDS: &[(u16, u16, u16)] = &[
    (1972, 7, 1),
    (1973, 1, 1),
    (1974, 1, 1),
    (1975, 1, 1),
    (1976, 1, 1),
    (1977, 1, 1),
    (1978, 1, 1),
    (1979, 1, 1),
    (1980, 1, 1),
    (1981, 7, 1),
    (1982, 7, 1),
    (1983, 7, 1),
    (1985, 7, 1),
    (1988, 1, 1),
    (1990, 1, 1),
    (1991, 1, 1),
    (1992, 7, 1),
    (1993, 7, 1),
    (1994, 7, 1),
    (1996, 1, 1),
    (1997, 7, 1),
    (1999, 1, 1),
    (2006, 1, 1),
    (2009, 1, 1),
    (2012, 7, 1),
    (2015, 7, 1),
    (2017, 1, 1),
];

pub unsafe extern "win64" fn __std_tzdb_get_time_zones() -> *mut TzdbTimeZones {
    let z = crate::ucrt::heap::calloc(1, std::mem::size_of::<TzdbTimeZones>()) as *mut TzdbTimeZones;
    if z.is_null() {
        return std::ptr::null_mut();
    }
    let local = detect_local_iana_zone();
    let mut zones: Vec<String> = BASE_IANA_ZONES.iter().map(|s| (*s).to_string()).collect();
    if !zones.iter().any(|z| z == &local) {
        zones.push(local);
        zones.sort();
    }
    let count = zones.len();
    let names = crate::ucrt::heap::calloc(count, std::mem::size_of::<*mut c_char>())
        as *mut *mut c_char;
    let links = crate::ucrt::heap::calloc(count, std::mem::size_of::<*mut c_char>())
        as *mut *mut c_char;
    let ver = alloc_cstr("2024a");
    if names.is_null() || links.is_null() || ver.is_null() {
        crate::ucrt::heap::free(names.cast());
        crate::ucrt::heap::free(links.cast());
        crate::ucrt::heap::free(ver.cast());
        (*z).error = TZDB_ERROR_WIN;
        return z;
    }
    for (i, name) in zones.iter().enumerate() {
        std::ptr::write_unaligned(names.add(i), alloc_cstr(name));
        std::ptr::write_unaligned(links.add(i), std::ptr::null_mut());
    }
    (*z).error = TZDB_ERROR_SUCCESS;
    (*z).ver = ver;
    (*z).count = count as u32;
    (*z).names = names;
    (*z).links = links;
    z
}

pub unsafe extern "win64" fn __std_tzdb_delete_time_zones(z: *mut TzdbTimeZones) {
    if z.is_null() {
        return;
    }
    let count = (*z).count as usize;
    if !(*z).names.is_null() {
        for i in 0..count {
            crate::ucrt::heap::free(std::ptr::read_unaligned((*z).names.add(i)).cast());
        }
        crate::ucrt::heap::free((*z).names.cast());
    }
    if !(*z).links.is_null() {
        for i in 0..count {
            crate::ucrt::heap::free(std::ptr::read_unaligned((*z).links.add(i)).cast());
        }
        crate::ucrt::heap::free((*z).links.cast());
    }
    crate::ucrt::heap::free((*z).ver.cast());
    crate::ucrt::heap::free(z.cast());
}

pub unsafe extern "win64" fn __std_tzdb_get_current_zone() -> *mut TzdbCurrentZone {
    let c =
        crate::ucrt::heap::calloc(1, std::mem::size_of::<TzdbCurrentZone>()) as *mut TzdbCurrentZone;
    if c.is_null() {
        return std::ptr::null_mut();
    }
    let local = detect_local_iana_zone();
    (*c).error = TZDB_ERROR_SUCCESS;
    (*c).name = alloc_cstr(&local);
    if (*c).name.is_null() {
        (*c).error = TZDB_ERROR_WIN;
    }
    c
}

pub unsafe extern "win64" fn __std_tzdb_delete_current_zone(c: *mut TzdbCurrentZone) {
    if c.is_null() {
        return;
    }
    crate::ucrt::heap::free((*c).name.cast());
    crate::ucrt::heap::free(c.cast());
}

pub unsafe extern "win64" fn __std_tzdb_get_leap_seconds(
    prev_size: usize,
    new_size: *mut usize,
) -> *mut TzdbLeapSecond {
    let total = IANA_LEAP_SECONDS.len();
    if prev_size >= total {
        if !new_size.is_null() {
            std::ptr::write_unaligned(new_size, 0);
        }
        return std::ptr::null_mut();
    }
    let buf = crate::ucrt::heap::calloc(total, std::mem::size_of::<TzdbLeapSecond>())
        as *mut TzdbLeapSecond;
    if buf.is_null() {
        if !new_size.is_null() {
            std::ptr::write_unaligned(new_size, 0);
        }
        return std::ptr::null_mut();
    }
    for (i, &(year, month, day)) in IANA_LEAP_SECONDS.iter().enumerate() {
        std::ptr::write_unaligned(
            buf.add(i),
            TzdbLeapSecond { year, month, day, hour: 0, negative: 0, reserved: 0 },
        );
    }
    if !new_size.is_null() {
        std::ptr::write_unaligned(new_size, total);
    }
    buf
}

pub unsafe extern "win64" fn __std_tzdb_delete_leap_seconds(l: *mut TzdbLeapSecond) {
    if !l.is_null() {
        crate::ucrt::heap::free(l.cast());
    }
}

pub unsafe extern "win64" fn __std_tzdb_get_sys_info(
    tz: *const c_char,
    tz_len: usize,
    sys_ms: i64,
) -> *mut TzdbSysInfo {
    let info = crate::ucrt::heap::calloc(1, std::mem::size_of::<TzdbSysInfo>()) as *mut TzdbSysInfo;
    if info.is_null() {
        return std::ptr::null_mut();
    }
    let name = if !tz.is_null() && tz_len > 0 {
        std::str::from_utf8(std::slice::from_raw_parts(tz.cast::<u8>(), tz_len))
            .unwrap_or("UTC")
    } else {
        "UTC"
    };
    let (offset_sec, save_sec, abbrev) = if name == "UTC" || name == "Etc/UTC" || name == "Etc/GMT" {
        (0i32, 0i32, "UTC".to_string())
    } else {
        let secs = (sys_ms / 1000) as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if !libc::localtime_r(&secs, &mut tm).is_null() {
            let abbr = if !tm.tm_zone.is_null() {
                std::ffi::CStr::from_ptr(tm.tm_zone).to_string_lossy().into_owned()
            } else {
                "LOCAL".to_string()
            };
            let save = if tm.tm_isdst > 0 { 3600 } else { 0 };
            (tm.tm_gmtoff as i32, save, abbr)
        } else {
            (0, 0, "UTC".to_string())
        }
    };
    (*info).error = TZDB_ERROR_SUCCESS;
    (*info).begin = i64::MIN / 2;
    (*info).end = i64::MAX / 2;
    (*info).offset = offset_sec;
    (*info).save = save_sec;
    (*info).abbrev = alloc_cstr(&abbrev);
    info
}

pub unsafe extern "win64" fn __std_tzdb_delete_sys_info(info: *mut TzdbSysInfo) {
    if info.is_null() {
        return;
    }
    crate::ucrt::heap::free((*info).abbrev.cast());
    crate::ucrt::heap::free(info.cast());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI32, AtomicU8, AtomicU64};

    #[test]
    fn direct_wait_and_execution_uchar() {
        unsafe {
            assert!(__std_parallel_algorithms_hw_threads() >= 1);
            assert_eq!(__std_atomic_has_cmpxchg16b(), 1);
            assert_eq!(__std_atomic_set_api_level(2), 2);

            let mut val: u64 = 0;
            let mut cmp: u64 = 0;
            // Invalid size fails with ERROR_INVALID_PARAMETER.
            assert_eq!(
                __std_atomic_wait_direct((&mut val as *mut u64).cast(), (&cmp as *const u64).cast(), 5, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            // Matching value with 0 timeout times out.
            assert_eq!(
                __std_atomic_wait_direct((&mut val as *mut u64).cast(), (&cmp as *const u64).cast(), 8, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_TIMEOUT);

            // Different value returns immediately with TRUE.
            cmp = 1;
            assert_eq!(
                __std_atomic_wait_direct((&mut val as *mut u64).cast(), (&cmp as *const u64).cast(), 8, 0),
                TRUE
            );

            // Cross-thread wake on u8 via __std_execution_wait_on_uchar / wake_by_address_all.
            let phase = Arc::new(AtomicU8::new(0));
            let p2 = Arc::clone(&phase);
            let t = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(15));
                p2.store(1, Ordering::Release);
                __std_execution_wake_by_address_all(p2.as_ptr().cast());
            });
            while phase.load(Ordering::Acquire) == 0 {
                __std_execution_wait_on_uchar(phase.as_ptr(), 0);
            }
            t.join().unwrap();
            assert_eq!(phase.load(Ordering::Acquire), 1);
        }
    }

    #[test]
    fn indirect_wait_notify_and_deadlines() {
        unsafe extern "win64" fn eq_u64(
            storage: *const c_void,
            comparand: *mut c_void,
            _size: usize,
            _param: *mut c_void,
        ) -> u8 {
            let a = (*(storage as *const AtomicU64)).load(Ordering::Acquire);
            let b = std::ptr::read_unaligned(comparand as *const u64);
            u8::from(a == b)
        }

        unsafe {
            assert_eq!(__std_atomic_wait_get_deadline(INFINITE as u64), u64::MAX);
            assert_eq!(__std_atomic_wait_get_remaining_timeout(u64::MAX), INFINITE);
            let dl = __std_atomic_wait_get_deadline(500);
            assert_ne!(dl, u64::MAX);
            assert!(__std_atomic_wait_get_remaining_timeout(dl) <= 500);

            let cell = Arc::new(AtomicU64::new(42));
            let mut cmp = 99u64;
            // Not equal -> immediate TRUE.
            assert_eq!(
                __std_atomic_wait_indirect(
                    Arc::as_ptr(&cell).cast(),
                    (&mut cmp as *mut u64).cast(),
                    8,
                    std::ptr::null_mut(),
                    eq_u64 as *const c_void,
                    0
                ),
                TRUE
            );
            // Equal with 0 timeout -> FALSE + ERROR_TIMEOUT.
            cmp = 42;
            assert_eq!(
                __std_atomic_wait_indirect(
                    Arc::as_ptr(&cell).cast(),
                    (&mut cmp as *mut u64).cast(),
                    8,
                    std::ptr::null_mut(),
                    eq_u64 as *const c_void,
                    0
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_TIMEOUT);

            // Cross-thread indirect wake.
            let c2 = Arc::clone(&cell);
            let t = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(15));
                c2.store(100, Ordering::Release);
                __std_atomic_notify_all_indirect(Arc::as_ptr(&c2).cast());
            });
            while cell.load(Ordering::Acquire) == 42 {
                let mut expected = 42u64;
                let ok = __std_atomic_wait_indirect(
                    Arc::as_ptr(&cell).cast(),
                    (&mut expected as *mut u64).cast(),
                    8,
                    std::ptr::null_mut(),
                    eq_u64 as *const c_void,
                    2_000,
                );
                assert_eq!(ok, TRUE);
            }
            t.join().unwrap();
            assert_eq!(cell.load(Ordering::Acquire), 100);
        }
    }

    #[test]
    fn cas128_shared_mutex_threadpool_and_tzdb() {
        unsafe extern "win64" fn tp_cb(
            _inst: *mut c_void,
            ctx: *mut c_void,
            _work: *mut c_void,
        ) {
            (*(ctx as *const AtomicI32)).fetch_add(1, Ordering::Relaxed);
        }

        unsafe {
            // 128-bit CAS
            let mut target = [10i64, 20i64];
            let mut cmp = [10i64, 20i64];
            assert_eq!(__std_atomic_compare_exchange_128(target.as_mut_ptr(), 40, 30, cmp.as_mut_ptr()), 1);
            assert_eq!(target, [30, 40]);
            // Failed CAS updates comparand with current value.
            assert_eq!(__std_atomic_compare_exchange_128(target.as_mut_ptr(), 99, 88, cmp.as_mut_ptr()), 0);
            assert_eq!(cmp, [30, 40]);

            // Shared mutex per-instance refcounting + real SRWLOCK usage.
            let m1 = __std_acquire_shared_mutex_for_instance(std::ptr::null_mut());
            let m2 = __std_acquire_shared_mutex_for_instance(std::ptr::null_mut());
            let m3 = __std_acquire_shared_mutex_for_instance(1usize as *mut c_void);
            assert!(!m1.is_null());
            assert_eq!(m1, m2);
            assert_ne!(m1, m3);
            __std_release_shared_mutex_for_instance(std::ptr::null_mut());
            __std_release_shared_mutex_for_instance(1usize as *mut c_void);
            crate::sync::AcquireSRWLockExclusive((&mut (*m1).srwlock as *mut usize).cast());
            crate::sync::ReleaseSRWLockExclusive((&mut (*m1).srwlock as *mut usize).cast());
            __std_release_shared_mutex_for_instance(std::ptr::null_mut());

            // Striped atomic mutex returns stable non-null SRWLOCK pointer.
            let sm = __std_atomic_get_mutex((&target as *const [i64; 2]).cast());
            assert!(!sm.is_null());
            assert_eq!(sm, __std_atomic_get_mutex((&target as *const [i64; 2]).cast()));

            // Threadpool bulk submit + invalid V3 priority rejection.
            let mut env3 = [0u8; 72];
            std::ptr::write_unaligned(env3.as_mut_ptr() as *mut u32, 3);
            std::ptr::write_unaligned(env3.as_mut_ptr().add(60) as *mut u32, TP_CALLBACK_PRIORITY_INVALID);
            assert!(
                __std_create_threadpool_work(Some(tp_cb), std::ptr::null_mut(), env3.as_mut_ptr().cast())
                    .is_null()
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            let counter = AtomicI32::new(0);
            let work = __std_create_threadpool_work(
                Some(tp_cb),
                (&counter as *const AtomicI32).cast_mut().cast(),
                std::ptr::null_mut(),
            );
            assert!(!work.is_null());
            __std_bulk_submit_threadpool_work(work, 7);
            __std_wait_for_threadpool_work_callbacks(work, FALSE);
            __std_close_threadpool_work(work);
            assert_eq!(counter.load(Ordering::Acquire), 7);

            // TZDB zones + current zone + leap seconds + sys_info.
            let zones = __std_tzdb_get_time_zones();
            assert!(!zones.is_null());
            assert_eq!((*zones).error, TZDB_ERROR_SUCCESS);
            assert!((*zones).count >= BASE_IANA_ZONES.len() as u32);
            let cur = __std_tzdb_get_current_zone();
            assert!(!cur.is_null());
            assert_eq!((*cur).error, TZDB_ERROR_SUCCESS);
            let cur_name = CStr::from_ptr((*cur).name).to_str().unwrap().to_string();
            let found = (0..(*zones).count as usize).any(|i| {
                let n = std::ptr::read_unaligned((*zones).names.add(i));
                CStr::from_ptr(n).to_str().unwrap() == cur_name
            });
            assert!(found, "current zone {cur_name} must exist in time zone list");
            __std_tzdb_delete_current_zone(cur);
            __std_tzdb_delete_time_zones(zones);

            let mut ls_count = 0usize;
            let ls = __std_tzdb_get_leap_seconds(0, &mut ls_count);
            assert!(!ls.is_null());
            assert_eq!(ls_count, IANA_LEAP_SECONDS.len());
            __std_tzdb_delete_leap_seconds(ls);

            let mut ls_none = 0xDEADusize;
            assert!(__std_tzdb_get_leap_seconds(100, &mut ls_none).is_null());
            assert_eq!(ls_none, 0);

            let info = __std_tzdb_get_sys_info(c"UTC".as_ptr(), 3, 0);
            assert!(!info.is_null());
            assert_eq!((*info).offset, 0);
            assert_eq!(CStr::from_ptr((*info).abbrev).to_str().unwrap(), "UTC");
            __std_tzdb_delete_sys_info(info);

            assert!(crate::lookup("msvcp140_atomic_wait.dll", "__std_atomic_wait_direct").is_some());
        }
    }
}
