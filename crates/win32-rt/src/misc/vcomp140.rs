// Ported from Wine 11.23 dlls/vcomp/ & dlls/vcomp140/ (LGPL-2.1-or-later)
// Dynamic scheduler updated against Wine 12.0-rc2 dlls/vcomp/main.c and tests/vcomp.c.
// Copyright 2011 Austin English, 2012 Dan Kegel, 2015-2016 Sebastian Lackner.
//! `vcomp140.dll`: Microsoft Visual C++ OpenMP 2.0 runtime.
//!
//! Implements the complete `vcomp140.spec` export surface:
//! - Parallel team fork/join (`_vcomp_fork`, `C2VectParallel`) backed by Windows
//!   threads via `crate::thread::spawn` and `crate::call_guest8`
//! - Static, chunked dynamic, and guided loop scheduling (32-bit and 64-bit)
//! - Barriers, flushes, master, single, sections, copyprivate, ordered loops
//! - Critical sections (`_vcomp_enter_critsect`, `_vcomp_leave_critsect`) and
//!   OpenMP simple & nestable locks (`omp_*_lock`, `omp_*_nest_lock`)
//! - Atomic RMW & reduction operations for `i1/i2/i4/i8`, `u1/u2/u4/u8`, and `r4/r8`
//!   (all float/double-taking and float/double-returning exports use `win64_bridge!`)
//! - High-resolution wall-clock timers (`omp_get_wtime`, `omp_get_wtick`).

use crate::kernel32::threads::GetCurrentThreadId;
use crate::sync::{
    CriticalSection, DeleteCriticalSection, EnterCriticalSection, InitializeCriticalSection,
    LeaveCriticalSection, TryEnterCriticalSection,
};
use crate::types::BOOL;
use crate::va::win64_varargs_thunk;
use crate::{Export, Ptr};
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// 1. Global OpenMP configuration & wall-clock timer
// ---------------------------------------------------------------------------

static OMP_DYNAMIC: AtomicBool = AtomicBool::new(false);
static OMP_NESTED: AtomicBool = AtomicBool::new(false);
static OMP_NUM_THREADS: AtomicI32 = AtomicI32::new(0);

fn default_num_procs() -> i32 {
    crate::process::num_cpus().max(1) as i32
}

fn current_default_num_threads() -> i32 {
    let n = OMP_NUM_THREADS.load(Ordering::Acquire);
    if n >= 1 { n } else { default_num_procs() }
}

fn wtime_epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

pub unsafe extern "win64" fn omp_get_num_procs() -> i32 {
    default_num_procs()
}

pub unsafe extern "win64" fn omp_get_max_threads() -> i32 {
    current_default_num_threads()
}

pub unsafe extern "win64" fn omp_set_num_threads(num_threads: i32) {
    if num_threads >= 1 {
        OMP_NUM_THREADS.store(num_threads, Ordering::Release);
    }
}

pub unsafe extern "win64" fn omp_get_dynamic() -> i32 {
    i32::from(OMP_DYNAMIC.load(Ordering::Acquire))
}

pub unsafe extern "win64" fn omp_set_dynamic(val: i32) {
    OMP_DYNAMIC.store(val != 0, Ordering::Release);
}

pub unsafe extern "win64" fn omp_get_nested() -> i32 {
    i32::from(OMP_NESTED.load(Ordering::Acquire))
}

pub unsafe extern "win64" fn omp_set_nested(val: i32) {
    OMP_NESTED.store(val != 0, Ordering::Release);
}

#[allow(unused_variables, unused_mut)]
mod omp_time_bridges {
    use super::wtime_epoch;

    pub(super) unsafe extern "win64" fn omp_get_wtime_impl() -> f64 {
        wtime_epoch().elapsed().as_secs_f64()
    }
    crate::win64_bridge!(fn omp_get_wtime_impl() -> f64);

    pub(super) unsafe extern "win64" fn omp_get_wtick_impl() -> f64 {
        1e-6
    }
    crate::win64_bridge!(fn omp_get_wtick_impl() -> f64);
}
use omp_time_bridges::{omp_get_wtick_impl, omp_get_wtime_impl};

// ---------------------------------------------------------------------------
// 2. Per-team / per-thread OpenMP execution state
// ---------------------------------------------------------------------------

const VCOMP_DYNAMIC_FLAGS_STATIC: u32 = 0x01;
const VCOMP_DYNAMIC_FLAGS_CHUNKED: u32 = 0x02;
const VCOMP_DYNAMIC_FLAGS_GUIDED: u32 = 0x03;
const VCOMP_DYNAMIC_FLAGS_DYNAMIC: u32 = 0x20;
const VCOMP_DYNAMIC_FLAGS_INCREMENT: u32 = 0x40;

struct TeamShared {
    num_threads: AtomicI32,
    state: Mutex<TeamMutable>,
    cv: Condvar,
}

struct TeamMutable {
    started: bool,
    barrier_gen: u32,
    barrier_count: i32,
    single: u32,
    section: u32,
    num_sections: i32,
    section_index: i32,
    dynamic: u32,
    dynamic_first: u64,
    dynamic_last: u64,
    dynamic_iterations: u128,
    dynamic_step: i64,
    dynamic_chunksize: u64,
    copyprivate_ptr: usize,
    ordered_next: i32,
}

impl TeamShared {
    fn new_with_start(num_threads: i32, started: bool) -> Arc<Self> {
        Arc::new(Self {
            num_threads: AtomicI32::new(num_threads),
            state: Mutex::new(TeamMutable {
                started,
                barrier_gen: 0,
                barrier_count: 0,
                single: 0,
                section: 0,
                num_sections: 0,
                section_index: 0,
                dynamic: 0,
                dynamic_first: 0,
                dynamic_last: 0,
                dynamic_iterations: 0,
                dynamic_step: 1,
                dynamic_chunksize: 1,
                copyprivate_ptr: 0,
                ordered_next: 0,
            }),
            cv: Condvar::new(),
        })
    }

    fn new(num_threads: i32) -> Arc<Self> {
        Self::new_with_start(num_threads, true)
    }

    fn new_pending(num_threads: i32) -> Arc<Self> {
        Self::new_with_start(num_threads, false)
    }

    #[inline]
    fn num_threads(&self) -> i32 {
        self.num_threads.load(Ordering::Acquire)
    }

    fn wait_for_start(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while !st.started {
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn start_with(&self, actual_threads: i32) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.num_threads.store(actual_threads.max(1), Ordering::Release);
        st.started = true;
        self.cv.notify_all();
    }

    fn barrier(&self) {
        let n = self.num_threads();
        if n <= 1 {
            return;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.barrier_count += 1;
        if st.barrier_count >= n {
            st.barrier_gen = st.barrier_gen.wrapping_add(1);
            st.barrier_count = 0;
            self.cv.notify_all();
        } else {
            let gen = st.barrier_gen;
            while st.barrier_gen == gen {
                st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

#[derive(Clone)]
struct ThreadState {
    team: Arc<TeamShared>,
    thread_num: i32,
    parallel: bool,
    fork_threads: i32,
    single: u32,
    section: u32,
    dynamic: u32,
    dynamic_type: u32,
    dynamic_begin: u64,
    dynamic_end: u64,
}

impl ThreadState {
    fn new_root() -> Self {
        Self {
            team: TeamShared::new(1),
            thread_num: 0,
            parallel: false,
            fork_threads: 0,
            single: 0,
            section: 0,
            dynamic: 0,
            dynamic_type: 0,
            dynamic_begin: 0,
            dynamic_end: 0,
        }
    }

    fn for_team(team: Arc<TeamShared>, thread_num: i32, parallel: bool) -> Self {
        Self {
            team,
            thread_num,
            parallel,
            fork_threads: 0,
            single: 0,
            section: 0,
            dynamic: 0,
            dynamic_type: 0,
            dynamic_begin: 0,
            dynamic_end: 0,
        }
    }
}

thread_local! {
    static TLS_OMP: RefCell<ThreadState> = RefCell::new(ThreadState::new_root());
}

fn with_tls<R>(f: impl FnOnce(&mut ThreadState) -> R) -> R {
    TLS_OMP.with(|c| f(&mut c.borrow_mut()))
}

pub unsafe extern "win64" fn omp_get_num_threads() -> i32 {
    with_tls(|t| t.team.num_threads())
}

pub unsafe extern "win64" fn omp_get_thread_num() -> i32 {
    with_tls(|t| t.thread_num)
}

pub unsafe extern "win64" fn _vcomp_get_thread_num() -> i32 {
    with_tls(|t| t.thread_num)
}

pub unsafe extern "win64" fn omp_in_parallel() -> i32 {
    with_tls(|t| i32::from(t.parallel))
}

pub unsafe extern "win64" fn _vcomp_set_num_threads(num_threads: i32) {
    if num_threads >= 1 {
        with_tls(|t| t.fork_threads = num_threads);
    }
}

pub unsafe extern "win64" fn _vcomp_flush() {
    std::sync::atomic::fence(Ordering::SeqCst);
}

pub unsafe extern "win64" fn _vcomp_barrier() {
    let team = with_tls(|t| Arc::clone(&t.team));
    team.barrier();
}

pub unsafe extern "win64" fn _vcomp_master_begin() -> i32 {
    with_tls(|t| i32::from(t.thread_num == 0))
}

pub unsafe extern "win64" fn _vcomp_master_end() {}

pub unsafe extern "win64" fn _vcomp_master_barrier() {
    _vcomp_barrier();
}

pub unsafe extern "win64" fn _vcomp_single_begin(_flags: i32) -> i32 {
    with_tls(|t| {
        t.single = t.single.wrapping_add(1);
        let mut st = t.team.state.lock().unwrap_or_else(|e| e.into_inner());
        if t.single.wrapping_sub(st.single) as i32 > 0 {
            st.single = t.single;
            1
        } else {
            0
        }
    })
}

pub unsafe extern "win64" fn _vcomp_single_end() {}

pub unsafe extern "win64" fn _vcomp_sections_init(n: i32) {
    with_tls(|t| {
        t.section = t.section.wrapping_add(1);
        let mut st = t.team.state.lock().unwrap_or_else(|e| e.into_inner());
        if t.section.wrapping_sub(st.section) as i32 > 0 {
            st.section = t.section;
            st.num_sections = n;
            st.section_index = 0;
        }
    });
}

pub unsafe extern "win64" fn _vcomp_sections_next() -> i32 {
    with_tls(|t| {
        let mut st = t.team.state.lock().unwrap_or_else(|e| e.into_inner());
        if t.section == st.section && st.section_index < st.num_sections {
            let i = st.section_index;
            st.section_index += 1;
            i
        } else {
            -1
        }
    })
}

pub unsafe extern "win64" fn _vcomp_copyprivate_broadcast(ptr: *mut c_void) {
    let team = with_tls(|t| Arc::clone(&t.team));
    {
        let mut st = team.state.lock().unwrap_or_else(|e| e.into_inner());
        st.copyprivate_ptr = ptr as usize;
    }
    // Barrier 1: publish `copyprivate_ptr` to all receiving threads.
    team.barrier();
    // Barrier 2: match `_vcomp_copyprivate_receive`'s second barrier so no thread
    // overwrites `copyprivate_ptr` before all receivers have read it.
    team.barrier();
}

pub unsafe extern "win64" fn _vcomp_copyprivate_receive() -> *mut c_void {
    let team = with_tls(|t| Arc::clone(&t.team));
    team.barrier();
    let p = team.state.lock().unwrap_or_else(|e| e.into_inner()).copyprivate_ptr;
    team.barrier();
    p as *mut c_void
}

pub unsafe extern "win64" fn _vcomp_ordered_begin() {
    let (team, tid) = with_tls(|t| (Arc::clone(&t.team), t.thread_num));
    let n = team.num_threads();
    let mut st = team.state.lock().unwrap_or_else(|e| e.into_inner());
    while st.ordered_next != tid && n > 1 {
        st = team.cv.wait(st).unwrap_or_else(|e| e.into_inner());
    }
}

pub unsafe extern "win64" fn _vcomp_ordered_end() {
    let team = with_tls(|t| Arc::clone(&t.team));
    let n = team.num_threads().max(1);
    let mut st = team.state.lock().unwrap_or_else(|e| e.into_inner());
    st.ordered_next = (st.ordered_next + 1) % n;
    team.cv.notify_all();
}

pub unsafe extern "win64" fn _vcomp_ordered_loop_end() {
    let team = with_tls(|t| Arc::clone(&t.team));
    let mut st = team.state.lock().unwrap_or_else(|e| e.into_inner());
    st.ordered_next = 0;
    team.cv.notify_all();
}

// ---------------------------------------------------------------------------
// 3. Static & dynamic loop schedulers (32-bit and 64-bit)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn _vcomp_for_static_simple_init(
    mut first: u32,
    last: u32,
    mut step: i32,
    increment: BOOL,
    begin: *mut u32,
    end: *mut u32,
) {
    let (num_threads, thread_num) = with_tls(|t| (t.team.num_threads() as u32, t.thread_num as u32));
    if num_threads <= 1 {
        if !begin.is_null() {
            std::ptr::write_unaligned(begin, first);
        }
        if !end.is_null() {
            std::ptr::write_unaligned(end, last);
        }
        return;
    }
    if step <= 0 {
        if !begin.is_null() {
            std::ptr::write_unaligned(begin, 0);
        }
        if !end.is_null() {
            std::ptr::write_unaligned(end, if increment != 0 { u32::MAX } else { 1 });
        }
        return;
    }
    let step_u = step as u64;
    let iterations: u64 = if increment != 0 {
        1u64 + (last.wrapping_sub(first) as u64 / step_u)
    } else {
        let it = 1u64 + (first.wrapping_sub(last) as u64 / step_u);
        step = step.wrapping_neg();
        it
    };
    let nt = num_threads as u64;
    let mut per_thread = iterations / nt;
    let remaining = iterations - per_thread * nt;
    if (thread_num as u64) < remaining {
        per_thread += 1;
    } else if per_thread != 0 {
        first = first.wrapping_add((remaining as u32).wrapping_mul(step as u32));
    } else {
        if !begin.is_null() {
            std::ptr::write_unaligned(begin, first);
        }
        if !end.is_null() {
            std::ptr::write_unaligned(end, first.wrapping_sub(step as u32));
        }
        return;
    }
    let b = first.wrapping_add((per_thread as u32).wrapping_mul(thread_num).wrapping_mul(step as u32));
    let e = b.wrapping_add(((per_thread - 1) as u32).wrapping_mul(step as u32));
    if !begin.is_null() {
        std::ptr::write_unaligned(begin, b);
    }
    if !end.is_null() {
        std::ptr::write_unaligned(end, e);
    }
}

pub unsafe extern "win64" fn _vcomp_for_static_simple_init_i8(
    mut first: u64,
    last: u64,
    mut step: i64,
    increment: BOOL,
    begin: *mut u64,
    end: *mut u64,
) {
    let (num_threads, thread_num) = with_tls(|t| (t.team.num_threads() as u64, t.thread_num as u64));
    if num_threads <= 1 {
        if !begin.is_null() {
            std::ptr::write_unaligned(begin, first);
        }
        if !end.is_null() {
            std::ptr::write_unaligned(end, last);
        }
        return;
    }
    if step <= 0 {
        if !begin.is_null() {
            std::ptr::write_unaligned(begin, 0);
        }
        if !end.is_null() {
            std::ptr::write_unaligned(end, if increment != 0 { u64::MAX } else { 1 });
        }
        return;
    }
    let step_u = step as u128;
    let iterations: u128 = if increment != 0 {
        1u128 + (last.wrapping_sub(first) as u128 / step_u)
    } else {
        let it = 1u128 + (first.wrapping_sub(last) as u128 / step_u);
        step = step.wrapping_neg();
        it
    };
    let nt = num_threads as u128;
    let mut per_thread = iterations / nt;
    let remaining = iterations - per_thread * nt;
    if (thread_num as u128) < remaining {
        per_thread += 1;
    } else if per_thread != 0 {
        first = first.wrapping_add((remaining as u64).wrapping_mul(step as u64));
    } else {
        if !begin.is_null() {
            std::ptr::write_unaligned(begin, first);
        }
        if !end.is_null() {
            std::ptr::write_unaligned(end, first.wrapping_sub(step as u64));
        }
        return;
    }
    let b = first.wrapping_add((per_thread as u64).wrapping_mul(thread_num).wrapping_mul(step as u64));
    let e = b.wrapping_add(((per_thread - 1) as u64).wrapping_mul(step as u64));
    if !begin.is_null() {
        std::ptr::write_unaligned(begin, b);
    }
    if !end.is_null() {
        std::ptr::write_unaligned(end, e);
    }
}

pub unsafe extern "win64" fn _vcomp_for_static_init(
    first: i32,
    last: i32,
    mut step: i32,
    mut chunksize: i32,
    loops: *mut u32,
    begin: *mut i32,
    end: *mut i32,
    next: *mut i32,
    lastchunk: *mut i32,
) {
    let (num_threads, thread_num) = with_tls(|t| (t.team.num_threads() as u32, t.thread_num as u32));
    if num_threads <= 1 && chunksize != 1 {
        if !loops.is_null() {
            std::ptr::write_unaligned(loops, 1);
        }
        if !begin.is_null() {
            std::ptr::write_unaligned(begin, first);
        }
        if !end.is_null() {
            std::ptr::write_unaligned(end, last);
        }
        if !next.is_null() {
            std::ptr::write_unaligned(next, 0);
        }
        if !lastchunk.is_null() {
            std::ptr::write_unaligned(lastchunk, first);
        }
        return;
    }
    if first == last {
        if !loops.is_null() {
            std::ptr::write_unaligned(loops, u32::from(thread_num == 0));
        }
        if thread_num == 0 {
            if !begin.is_null() {
                std::ptr::write_unaligned(begin, first);
            }
            if !end.is_null() {
                std::ptr::write_unaligned(end, last);
            }
            if !next.is_null() {
                std::ptr::write_unaligned(next, 0);
            }
            if !lastchunk.is_null() {
                std::ptr::write_unaligned(lastchunk, first);
            }
        }
        return;
    }
    if step <= 0 {
        if !loops.is_null() {
            std::ptr::write_unaligned(loops, 0);
        }
        return;
    }
    let iterations: u64 = if first < last {
        1 + ((last as i64 - first as i64) as u64) / (step as u64)
    } else {
        let it = 1 + ((first as i64 - last as i64) as u64) / (step as u64);
        step = step.wrapping_neg();
        it
    };
    if chunksize < 1 {
        chunksize = 1;
    }
    let cs = chunksize as u64;
    let num_chunks = iterations.div_ceil(cs);
    let nt = num_threads.max(1) as u64;
    let per_thread = num_chunks / nt;
    let remaining = num_chunks - per_thread * nt;
    let b = first.wrapping_add((thread_num as i32).wrapping_mul(chunksize).wrapping_mul(step));
    let e = b.wrapping_add(chunksize.wrapping_sub(1).wrapping_mul(step));
    let nx = chunksize.wrapping_mul(num_threads as i32).wrapping_mul(step);
    let lc = first.wrapping_add(((num_chunks - 1) as i32).wrapping_mul(chunksize).wrapping_mul(step));
    if !loops.is_null() {
        let thread_loops = per_thread + u64::from((thread_num as u64) < remaining);
        std::ptr::write_unaligned(loops, u32::try_from(thread_loops).unwrap_or(u32::MAX));
    }
    if !begin.is_null() {
        std::ptr::write_unaligned(begin, b);
    }
    if !end.is_null() {
        std::ptr::write_unaligned(end, e);
    }
    if !next.is_null() {
        std::ptr::write_unaligned(next, nx);
    }
    if !lastchunk.is_null() {
        std::ptr::write_unaligned(lastchunk, lc);
    }
}

pub unsafe extern "win64" fn _vcomp_for_static_init_i8(
    first: i64,
    last: i64,
    mut step: i64,
    mut chunksize: i64,
    loops: *mut u64,
    begin: *mut i64,
    end: *mut i64,
    next: *mut i64,
    lastchunk: *mut i64,
) {
    let (num_threads, thread_num) = with_tls(|t| (t.team.num_threads() as u64, t.thread_num as u64));
    if num_threads <= 1 && chunksize != 1 {
        if !loops.is_null() {
            std::ptr::write_unaligned(loops, 1);
        }
        if !begin.is_null() {
            std::ptr::write_unaligned(begin, first);
        }
        if !end.is_null() {
            std::ptr::write_unaligned(end, last);
        }
        if !next.is_null() {
            std::ptr::write_unaligned(next, 0);
        }
        if !lastchunk.is_null() {
            std::ptr::write_unaligned(lastchunk, first);
        }
        return;
    }
    if first == last {
        if !loops.is_null() {
            std::ptr::write_unaligned(loops, u64::from(thread_num == 0));
        }
        if thread_num == 0 {
            if !begin.is_null() {
                std::ptr::write_unaligned(begin, first);
            }
            if !end.is_null() {
                std::ptr::write_unaligned(end, last);
            }
            if !next.is_null() {
                std::ptr::write_unaligned(next, 0);
            }
            if !lastchunk.is_null() {
                std::ptr::write_unaligned(lastchunk, first);
            }
        }
        return;
    }
    if step <= 0 {
        if !loops.is_null() {
            std::ptr::write_unaligned(loops, 0);
        }
        return;
    }
    let iterations: u128 = if first < last {
        1u128 + ((last as i128 - first as i128) as u128 / step as u128)
    } else {
        let it = 1u128 + ((first as i128 - last as i128) as u128 / step as u128);
        step = step.wrapping_neg();
        it
    };
    if chunksize < 1 {
        chunksize = 1;
    }
    let cs = chunksize as u128;
    let num_chunks = iterations.div_ceil(cs);
    let nt = num_threads.max(1) as u128;
    let per_thread = num_chunks / nt;
    let remaining = num_chunks - per_thread * nt;
    let b = first.wrapping_add((thread_num as i64).wrapping_mul(chunksize).wrapping_mul(step));
    let e = b.wrapping_add(chunksize.wrapping_sub(1).wrapping_mul(step));
    let nx = chunksize.wrapping_mul(num_threads as i64).wrapping_mul(step);
    let lc = first.wrapping_add(((num_chunks - 1) as i64).wrapping_mul(chunksize).wrapping_mul(step));
    if !loops.is_null() {
        let thread_loops = per_thread + u128::from((thread_num as u128) < remaining);
        std::ptr::write_unaligned(loops, u64::try_from(thread_loops).unwrap_or(u64::MAX));
    }
    if !begin.is_null() {
        std::ptr::write_unaligned(begin, b);
    }
    if !end.is_null() {
        std::ptr::write_unaligned(end, e);
    }
    if !next.is_null() {
        std::ptr::write_unaligned(next, nx);
    }
    if !lastchunk.is_null() {
        std::ptr::write_unaligned(lastchunk, lc);
    }
}

pub unsafe extern "win64" fn _vcomp_for_static_end() {}

fn for_dynamic_init_common(
    flags: u32,
    mut first: u64,
    last: u64,
    span: u64,
    mut step: i64,
    chunksize: u64,
) {
    let mut ty = flags & !VCOMP_DYNAMIC_FLAGS_INCREMENT;
    // Only 0x22 is synonymous with fixed chunks. Other combinations with
    // the 0x20 bit still take the guided fallback.
    if ty == (VCOMP_DYNAMIC_FLAGS_DYNAMIC | VCOMP_DYNAMIC_FLAGS_CHUNKED) {
        ty = VCOMP_DYNAMIC_FLAGS_CHUNKED;
    }
    with_tls(|t| {
        if step <= 0 {
            t.dynamic_type = 0;
            return;
        }
        let step_u = step as u128;
        let iterations: u128 = 1u128 + (span as u128 / step_u);
        if (flags & VCOMP_DYNAMIC_FLAGS_INCREMENT) == 0 {
            step = step.wrapping_neg();
        }
        let num_threads = t.team.num_threads().max(1) as u128;
        let thread_num = t.thread_num as u128;
        if ty == VCOMP_DYNAMIC_FLAGS_STATIC {
            let mut per_thread = iterations / num_threads;
            let remaining = iterations - per_thread * num_threads;
            if thread_num < remaining {
                per_thread += 1;
            } else if per_thread != 0 {
                first = first.wrapping_add((remaining as u64).wrapping_mul(step as u64));
            } else {
                t.dynamic_type = 0;
                return;
            }
            t.dynamic_type = VCOMP_DYNAMIC_FLAGS_STATIC;
            t.dynamic_begin = first.wrapping_add(
                (per_thread as u64)
                    .wrapping_mul(thread_num as u64)
                    .wrapping_mul(step as u64),
            );
            t.dynamic_end = t.dynamic_begin.wrapping_add(
                ((per_thread - 1) as u64).wrapping_mul(step as u64),
            );
        } else {
            if ty != VCOMP_DYNAMIC_FLAGS_CHUNKED && ty != VCOMP_DYNAMIC_FLAGS_GUIDED {
                ty = VCOMP_DYNAMIC_FLAGS_GUIDED;
            }
            let mut st = t.team.state.lock().unwrap_or_else(|e| e.into_inner());
            t.dynamic = t.dynamic.wrapping_add(1);
            t.dynamic_type = ty;
            if t.dynamic.wrapping_sub(st.dynamic) as i32 > 0 {
                st.dynamic = t.dynamic;
                st.dynamic_first = first;
                st.dynamic_last = last;
                st.dynamic_iterations = iterations;
                st.dynamic_step = step;
                st.dynamic_chunksize = chunksize.max(1);
            }
        }
    });
}

fn for_dynamic_next_common() -> Option<(u64, u64)> {
    with_tls(|t| {
        if t.dynamic_type == VCOMP_DYNAMIC_FLAGS_STATIC {
            t.dynamic_type = 0;
            return Some((t.dynamic_begin, t.dynamic_end));
        }
        if t.dynamic_type == VCOMP_DYNAMIC_FLAGS_CHUNKED || t.dynamic_type == VCOMP_DYNAMIC_FLAGS_GUIDED {
            let num_threads = t.team.num_threads().max(1) as u128;
            let mut st = t.team.state.lock().unwrap_or_else(|e| e.into_inner());
            if t.dynamic == st.dynamic && st.dynamic_iterations != 0 {
                // Keep the full 2^64 iteration count representable, including when
                // the caller requests a minimum chunk larger than the remaining work.
                let chunk = st.dynamic_chunksize as u128;
                let target = if t.dynamic_type == VCOMP_DYNAMIC_FLAGS_GUIDED {
                    st.dynamic_iterations.div_ceil(num_threads).max(chunk)
                } else {
                    chunk
                };
                let iters = st.dynamic_iterations.min(target);
                let b = st.dynamic_first;
                let mut e = b.wrapping_add(((iters - 1) as u64).wrapping_mul(st.dynamic_step as u64));
                st.dynamic_iterations -= iters;
                st.dynamic_first = st.dynamic_first.wrapping_add((iters as u64).wrapping_mul(st.dynamic_step as u64));
                if st.dynamic_iterations == 0 {
                    e = st.dynamic_last;
                }
                return Some((b, e));
            }
        }
        None
    })
}

pub unsafe extern "win64" fn _vcomp_for_dynamic_init(
    flags: u32,
    first: u32,
    last: u32,
    step: i32,
    chunksize: u32,
) {
    let span = if (flags & VCOMP_DYNAMIC_FLAGS_INCREMENT) != 0 {
        last.wrapping_sub(first) as u64
    } else {
        first.wrapping_sub(last) as u64
    };
    for_dynamic_init_common(flags, first as u64, last as u64, span, step as i64, chunksize as u64);
}

pub unsafe extern "win64" fn _vcomp_for_dynamic_init_i8(
    flags: u32,
    first: u64,
    last: u64,
    step: i64,
    chunksize: u64,
) {
    let span = if (flags & VCOMP_DYNAMIC_FLAGS_INCREMENT) != 0 {
        last.wrapping_sub(first)
    } else {
        first.wrapping_sub(last)
    };
    for_dynamic_init_common(flags, first, last, span, step, chunksize);
}

pub unsafe extern "win64" fn _vcomp_for_dynamic_next(begin: *mut u32, end: *mut u32) -> i32 {
    match for_dynamic_next_common() {
        Some((b, e)) => {
            if !begin.is_null() {
                std::ptr::write_unaligned(begin, b as u32);
            }
            if !end.is_null() {
                std::ptr::write_unaligned(end, e as u32);
            }
            1
        }
        None => 0,
    }
}

pub unsafe extern "win64" fn _vcomp_for_dynamic_next_i8(begin: *mut u64, end: *mut u64) -> i32 {
    match for_dynamic_next_common() {
        Some((b, e)) => {
            if !begin.is_null() {
                std::ptr::write_unaligned(begin, b);
            }
            if !end.is_null() {
                std::ptr::write_unaligned(end, e);
            }
            1
        }
        None => 0,
    }
}

// ---------------------------------------------------------------------------
// 4. Parallel fork (`_vcomp_fork`) & `C2VectParallel`
// ---------------------------------------------------------------------------

unsafe fn invoke_wrapper_args(wrapper: usize, args: &[u64]) {
    if wrapper == 0 {
        return;
    }
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    crate::call_guest8(wrapper, a(0), a(1), a(2), a(3), a(4), a(5), a(6), a(7));
}

unsafe fn run_fork(mut ifval: BOOL, wrapper: usize, call_args: Vec<u64>) {
    let (prev, desired_threads) = with_tls(|t| {
        if t.parallel && !OMP_NESTED.load(Ordering::Acquire) {
            ifval = 0;
        }
        let n = if ifval == 0 {
            1
        } else if t.fork_threads > 0 {
            t.fork_threads
        } else {
            current_default_num_threads()
        };
        (t.clone(), n.clamp(1, 64))
    });

    let parallel = ifval != 0 || prev.parallel;
    // Start gate ensures workers wait until `spawned` is finalized, so even on
    // partial thread-spawn failure master and all spawned workers share ONE
    // `TeamShared` with exact `num_threads == spawned + 1` and contiguous TIDs.
    let team = TeamShared::new_pending(desired_threads);
    let done = Arc::new((Mutex::new(0i32), Condvar::new()));
    let mut spawned = 0i32;

    if desired_threads > 1 {
        let shared_args = Arc::new(call_args.clone());
        for _ in 1..desired_threads {
            let tid = spawned + 1;
            let team_w = Arc::clone(&team);
            let args_w = Arc::clone(&shared_args);
            let done_w = Arc::clone(&done);
            let body: Box<dyn FnOnce() -> u32 + Send> = Box::new(move || {
                team_w.wait_for_start();
                let saved = with_tls(|t| {
                    let old = t.clone();
                    *t = ThreadState::for_team(team_w, tid, parallel);
                    old
                });
                invoke_wrapper_args(wrapper, &args_w);
                with_tls(|t| *t = saved);
                let (m, cv) = &*done_w;
                let mut finished = m.lock().unwrap_or_else(|e| e.into_inner());
                *finished += 1;
                cv.notify_all();
                0
            });
            if crate::thread::spawn(body, 256 * 1024, false, false).is_ok() {
                spawned += 1;
            }
        }
    }

    team.start_with(spawned + 1);

    with_tls(|t| {
        *t = ThreadState::for_team(Arc::clone(&team), 0, parallel);
    });
    invoke_wrapper_args(wrapper, &call_args);
    with_tls(|t| {
        *t = prev;
        t.fork_threads = 0;
    });

    if spawned > 0 {
        let (m, cv) = &*done;
        let mut finished = m.lock().unwrap_or_else(|e| e.into_inner());
        while *finished < spawned {
            finished = cv.wait(finished).unwrap_or_else(|e| e.into_inner());
        }
    }
}

unsafe extern "win64" fn vcomp_fork_impl(args: *const u64) -> i32 {
    let ifval = std::ptr::read_unaligned(args) as i32;
    let nargs = (std::ptr::read_unaligned(args.add(1)) as i32).clamp(0, 128) as usize;
    let wrapper = std::ptr::read_unaligned(args.add(2)) as usize;
    let mut call_args = Vec::with_capacity(nargs);
    for i in 0..nargs {
        call_args.push(std::ptr::read_unaligned(args.add(3 + i)));
    }
    run_fork(ifval, wrapper, call_args);
    0
}

win64_varargs_thunk!(_vcomp_fork => vcomp_fork_impl);

unsafe fn invoke_c2_vect_slice(func: usize, s_val: i32, e_val: i32, extra: &[u64]) {
    let mut call_args = Vec::with_capacity(2 + extra.len());
    call_args.push(s_val as u32 as u64);
    call_args.push(e_val as u32 as u64);
    call_args.extend_from_slice(extra);
    invoke_wrapper_args(func, &call_args);
}

unsafe fn run_c2_vect_parallel<F>(
    start: i32,
    end: i32,
    step: i32,
    end_included: bool,
    thread_count: i32,
    func: usize,
    extra: Vec<u64>,
    mut spawn_worker: F,
) where
    F: FnMut(Box<dyn FnOnce() -> u32 + Send>) -> Result<(), ()>,
{
    if step == 0 || (step > 0 && end < start) || (step < 0 && end > start) || thread_count <= 1 {
        invoke_c2_vect_slice(func, start, end, &extra);
        return;
    }

    let step_sign = if step > 0 { 1i32 } else { -1i32 };
    let range_offset = step_sign * i32::from(!end_included);
    let range = end.wrapping_sub(start).wrapping_add(step).wrapping_sub(range_offset);
    let step_count = if step < 0 {
        (range.wrapping_neg() as u32) / (step.wrapping_neg() as u32)
    } else {
        (range as u32) / (step as u32)
    };
    if step_count < 2 {
        invoke_c2_vect_slice(func, start, end, &extra);
        return;
    }

    let nthreads = (thread_count as u32).min(step_count).clamp(1, 64);
    let steps_per = step_count / nthreads;
    let rem = step_count % nthreads;
    let extra = Arc::new(extra);
    let done = Arc::new((Mutex::new(0u32), Condvar::new()));
    let mut spawned = 0u32;

    for tid in 1..nthreads {
        let (c_start, c_end) = if tid < rem {
            let cs = tid * (steps_per + 1);
            (cs, cs + steps_per + 1)
        } else {
            let cs = rem + steps_per * tid;
            (cs, cs + steps_per)
        };
        let s_val = start.wrapping_add((c_start as i32).wrapping_mul(step));
        let e_val = start.wrapping_add(((c_end - 1) as i32).wrapping_mul(step)).wrapping_add(range_offset);
        let extra_w = Arc::clone(&extra);
        let done_w = Arc::clone(&done);
        let body: Box<dyn FnOnce() -> u32 + Send> = Box::new(move || {
            invoke_c2_vect_slice(func, s_val, e_val, &extra_w);
            let (m, cv) = &*done_w;
            let mut f = m.lock().unwrap_or_else(|e| e.into_inner());
            *f += 1;
            cv.notify_all();
            0
        });
        if spawn_worker(body).is_ok() {
            spawned += 1;
        } else {
            // Execute the worker slice inline on the master thread so no
            // iterations are silently dropped on thread-spawn failure.
            invoke_c2_vect_slice(func, s_val, e_val, &extra);
        }
    }

    // Master thread executes slice 0.
    let c_end0 = if 0 < rem { steps_per + 1 } else { steps_per };
    let e_val0 = start.wrapping_add(((c_end0 - 1) as i32).wrapping_mul(step)).wrapping_add(range_offset);
    invoke_c2_vect_slice(func, start, e_val0, &extra);

    if spawned > 0 {
        let (m, cv) = &*done;
        let mut f = m.lock().unwrap_or_else(|e| e.into_inner());
        while *f < spawned {
            f = cv.wait(f).unwrap_or_else(|e| e.into_inner());
        }
    }
}

unsafe extern "win64" fn c2_vect_parallel_impl(args: *const u64) -> i32 {
    let start = std::ptr::read_unaligned(args) as i32;
    let end = std::ptr::read_unaligned(args.add(1)) as i32;
    let step = std::ptr::read_unaligned(args.add(2)) as i32;
    let end_included = std::ptr::read_unaligned(args.add(3)) as i32 != 0;
    let thread_count = std::ptr::read_unaligned(args.add(4)) as i32;
    let _dynamic_dist = std::ptr::read_unaligned(args.add(5)) as i32 != 0;
    let func = std::ptr::read_unaligned(args.add(6)) as usize;
    let nargs = (std::ptr::read_unaligned(args.add(7)) as i32).clamp(0, 128) as usize;

    let mut extra = Vec::with_capacity(nargs.saturating_sub(2));
    for i in 0..nargs.saturating_sub(2) {
        extra.push(std::ptr::read_unaligned(args.add(8 + i)));
    }

    run_c2_vect_parallel(
        start,
        end,
        step,
        end_included,
        thread_count,
        func,
        extra,
        |body| crate::thread::spawn(body, 256 * 1024, false, false).map(|_| ()).map_err(|_| ()),
    );
    0
}

win64_varargs_thunk!(C2VectParallel => c2_vect_parallel_impl);

// ---------------------------------------------------------------------------
// 5. Critical sections & OpenMP simple/nestable locks
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct OmpLock {
    cs: CriticalSection,
    owner_tid: AtomicU32,
    nest_count: AtomicU32,
}

unsafe fn alloc_omp_lock() -> *mut OmpLock {
    let p = Box::into_raw(Box::new(OmpLock {
        cs: std::mem::zeroed(),
        owner_tid: AtomicU32::new(0),
        nest_count: AtomicU32::new(0),
    }));
    InitializeCriticalSection(std::ptr::addr_of_mut!((*p).cs));
    p
}

unsafe fn free_omp_lock(p: *mut OmpLock) {
    if !p.is_null() {
        DeleteCriticalSection(std::ptr::addr_of_mut!((*p).cs));
        drop(Box::from_raw(p));
    }
}

pub unsafe extern "win64" fn omp_init_lock(lock: *mut *mut OmpLock) {
    if !lock.is_null() {
        std::ptr::write_unaligned(lock, alloc_omp_lock());
    }
}

pub unsafe extern "win64" fn omp_init_nest_lock(lock: *mut *mut OmpLock) {
    omp_init_lock(lock);
}

pub unsafe extern "win64" fn omp_destroy_lock(lock: *mut *mut OmpLock) {
    if !lock.is_null() {
        let p = std::ptr::read_unaligned(lock);
        free_omp_lock(p);
        std::ptr::write_unaligned(lock, std::ptr::null_mut());
    }
}

pub unsafe extern "win64" fn omp_destroy_nest_lock(lock: *mut *mut OmpLock) {
    omp_destroy_lock(lock);
}

pub unsafe extern "win64" fn omp_set_lock(lock: *mut *mut OmpLock) {
    if lock.is_null() {
        return;
    }
    let p = std::ptr::read_unaligned(lock);
    if p.is_null() {
        return;
    }
    EnterCriticalSection(std::ptr::addr_of_mut!((*p).cs));
    (*p).owner_tid.store(GetCurrentThreadId(), Ordering::Release);
    (*p).nest_count.store(1, Ordering::Release);
}

pub unsafe extern "win64" fn omp_unset_lock(lock: *mut *mut OmpLock) {
    if lock.is_null() {
        return;
    }
    let p = std::ptr::read_unaligned(lock);
    if p.is_null() {
        return;
    }
    (*p).nest_count.store(0, Ordering::Release);
    (*p).owner_tid.store(0, Ordering::Release);
    LeaveCriticalSection(std::ptr::addr_of_mut!((*p).cs));
}

pub unsafe extern "win64" fn omp_test_lock(lock: *mut *mut OmpLock) -> i32 {
    if lock.is_null() {
        return 0;
    }
    let p = std::ptr::read_unaligned(lock);
    if p.is_null() {
        return 0;
    }
    let tid = GetCurrentThreadId();
    if (*p).owner_tid.load(Ordering::Acquire) == tid {
        return 0;
    }
    if TryEnterCriticalSection(std::ptr::addr_of_mut!((*p).cs)) != 0 {
        (*p).owner_tid.store(tid, Ordering::Release);
        (*p).nest_count.store(1, Ordering::Release);
        1
    } else {
        0
    }
}

pub unsafe extern "win64" fn omp_set_nest_lock(lock: *mut *mut OmpLock) {
    if lock.is_null() {
        return;
    }
    let p = std::ptr::read_unaligned(lock);
    if p.is_null() {
        return;
    }
    EnterCriticalSection(std::ptr::addr_of_mut!((*p).cs));
    (*p).owner_tid.store(GetCurrentThreadId(), Ordering::Release);
    (*p).nest_count.fetch_add(1, Ordering::AcqRel);
}

pub unsafe extern "win64" fn omp_unset_nest_lock(lock: *mut *mut OmpLock) {
    if lock.is_null() {
        return;
    }
    let p = std::ptr::read_unaligned(lock);
    if p.is_null() {
        return;
    }
    let prev = (*p).nest_count.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        (*p).owner_tid.store(0, Ordering::Release);
    }
    LeaveCriticalSection(std::ptr::addr_of_mut!((*p).cs));
}

pub unsafe extern "win64" fn omp_test_nest_lock(lock: *mut *mut OmpLock) -> i32 {
    if lock.is_null() {
        return 0;
    }
    let p = std::ptr::read_unaligned(lock);
    if p.is_null() {
        return 0;
    }
    if TryEnterCriticalSection(std::ptr::addr_of_mut!((*p).cs)) != 0 {
        (*p).owner_tid.store(GetCurrentThreadId(), Ordering::Release);
        ((*p).nest_count.fetch_add(1, Ordering::AcqRel) + 1) as i32
    } else {
        0
    }
}

pub unsafe extern "win64" fn _vcomp_enter_critsect(critsect: *mut *mut CriticalSection) {
    if critsect.is_null() {
        return;
    }
    static INIT_LOCK: Mutex<()> = Mutex::new(());
    let mut cur = if critsect.is_aligned() {
        (*(critsect as *const AtomicUsize)).load(Ordering::Acquire) as *mut CriticalSection
    } else {
        let _g = INIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::ptr::read_unaligned(critsect)
    };
    if cur.is_null() {
        let fresh = Box::into_raw(Box::new(std::mem::zeroed::<CriticalSection>()));
        InitializeCriticalSection(fresh);
        if critsect.is_aligned() {
            let slot = &*(critsect as *const AtomicUsize);
            match slot.compare_exchange(0, fresh as usize, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => cur = fresh,
                Err(existing) => {
                    DeleteCriticalSection(fresh);
                    drop(Box::from_raw(fresh));
                    cur = existing as *mut CriticalSection;
                }
            }
        } else {
            let _g = INIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let again = std::ptr::read_unaligned(critsect);
            if again.is_null() {
                std::ptr::write_unaligned(critsect, fresh);
                cur = fresh;
            } else {
                DeleteCriticalSection(fresh);
                drop(Box::from_raw(fresh));
                cur = again;
            }
        }
    }
    EnterCriticalSection(cur);
}

pub unsafe extern "win64" fn _vcomp_leave_critsect(critsect: *mut CriticalSection) {
    if !critsect.is_null() {
        LeaveCriticalSection(critsect);
    }
}

// ---------------------------------------------------------------------------
// 6. Atomic RMW & reduction primitives (unaligned-safe striped locking)
// ---------------------------------------------------------------------------

const STRIPE_COUNT: usize = 64;

fn atomic_stripe(addr: usize) -> &'static Mutex<()> {
    static STRIPES: OnceLock<Box<[Mutex<()>; STRIPE_COUNT]>> = OnceLock::new();
    let table = STRIPES.get_or_init(|| {
        let v: Vec<Mutex<()>> = (0..STRIPE_COUNT).map(|_| Mutex::new(())).collect();
        v.into_boxed_slice().try_into().ok().unwrap()
    });
    &table[(addr >> 3) & (STRIPE_COUNT - 1)]
}

#[inline]
unsafe fn atomic_rmw<T: Copy>(dest: *mut T, f: impl FnOnce(T) -> T) {
    if dest.is_null() {
        return;
    }
    let _g = atomic_stripe(dest as usize).lock().unwrap_or_else(|e| e.into_inner());
    let old = std::ptr::read_unaligned(dest);
    std::ptr::write_unaligned(dest, f(old));
}

// i1
pub unsafe extern "win64" fn _vcomp_atomic_add_i1(dest: *mut i8, val: i8) { atomic_rmw(dest, |o| o.wrapping_add(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_sub_i1(dest: *mut i8, val: i8) { atomic_rmw(dest, |o| o.wrapping_sub(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_mul_i1(dest: *mut i8, val: i8) { atomic_rmw(dest, |o| o.wrapping_mul(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_div_i1(dest: *mut i8, val: i8) { if val != 0 { atomic_rmw(dest, |o| o.wrapping_div(val)); } }
pub unsafe extern "win64" fn _vcomp_atomic_div_ui1(dest: *mut u8, val: u8) { if val != 0 { atomic_rmw(dest, |o| o.wrapping_div(val)); } }
pub unsafe extern "win64" fn _vcomp_atomic_and_i1(dest: *mut i8, val: i8) { atomic_rmw(dest, |o| o & val); }
pub unsafe extern "win64" fn _vcomp_atomic_or_i1(dest: *mut i8, val: i8) { atomic_rmw(dest, |o| o | val); }
pub unsafe extern "win64" fn _vcomp_atomic_xor_i1(dest: *mut i8, val: i8) { atomic_rmw(dest, |o| o ^ val); }
pub unsafe extern "win64" fn _vcomp_atomic_shl_i1(dest: *mut i8, val: u32) { atomic_rmw(dest, |o| o.wrapping_shl(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_shr_i1(dest: *mut i8, val: u32) { atomic_rmw(dest, |o| o.wrapping_shr(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_shr_ui1(dest: *mut u8, val: u32) { atomic_rmw(dest, |o| o.wrapping_shr(val)); }

// i2
pub unsafe extern "win64" fn _vcomp_atomic_add_i2(dest: *mut i16, val: i16) { atomic_rmw(dest, |o| o.wrapping_add(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_sub_i2(dest: *mut i16, val: i16) { atomic_rmw(dest, |o| o.wrapping_sub(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_mul_i2(dest: *mut i16, val: i16) { atomic_rmw(dest, |o| o.wrapping_mul(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_div_i2(dest: *mut i16, val: i16) { if val != 0 { atomic_rmw(dest, |o| o.wrapping_div(val)); } }
pub unsafe extern "win64" fn _vcomp_atomic_div_ui2(dest: *mut u16, val: u16) { if val != 0 { atomic_rmw(dest, |o| o.wrapping_div(val)); } }
pub unsafe extern "win64" fn _vcomp_atomic_and_i2(dest: *mut i16, val: i16) { atomic_rmw(dest, |o| o & val); }
pub unsafe extern "win64" fn _vcomp_atomic_or_i2(dest: *mut i16, val: i16) { atomic_rmw(dest, |o| o | val); }
pub unsafe extern "win64" fn _vcomp_atomic_xor_i2(dest: *mut i16, val: i16) { atomic_rmw(dest, |o| o ^ val); }
pub unsafe extern "win64" fn _vcomp_atomic_shl_i2(dest: *mut i16, val: u32) { atomic_rmw(dest, |o| o.wrapping_shl(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_shr_i2(dest: *mut i16, val: u32) { atomic_rmw(dest, |o| o.wrapping_shr(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_shr_ui2(dest: *mut u16, val: u32) { atomic_rmw(dest, |o| o.wrapping_shr(val)); }

// i4
pub unsafe extern "win64" fn _vcomp_atomic_add_i4(dest: *mut i32, val: i32) { atomic_rmw(dest, |o| o.wrapping_add(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_sub_i4(dest: *mut i32, val: i32) { atomic_rmw(dest, |o| o.wrapping_sub(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_mul_i4(dest: *mut i32, val: i32) { atomic_rmw(dest, |o| o.wrapping_mul(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_div_i4(dest: *mut i32, val: i32) { if val != 0 { atomic_rmw(dest, |o| o.wrapping_div(val)); } }
pub unsafe extern "win64" fn _vcomp_atomic_div_ui4(dest: *mut u32, val: u32) { if val != 0 { atomic_rmw(dest, |o| o.wrapping_div(val)); } }
pub unsafe extern "win64" fn _vcomp_atomic_and_i4(dest: *mut i32, val: i32) { atomic_rmw(dest, |o| o & val); }
pub unsafe extern "win64" fn _vcomp_atomic_or_i4(dest: *mut i32, val: i32) { atomic_rmw(dest, |o| o | val); }
pub unsafe extern "win64" fn _vcomp_atomic_xor_i4(dest: *mut i32, val: i32) { atomic_rmw(dest, |o| o ^ val); }
pub unsafe extern "win64" fn _vcomp_atomic_shl_i4(dest: *mut i32, val: u32) { atomic_rmw(dest, |o| o.wrapping_shl(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_shr_i4(dest: *mut i32, val: u32) { atomic_rmw(dest, |o| o.wrapping_shr(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_shr_ui4(dest: *mut u32, val: u32) { atomic_rmw(dest, |o| o.wrapping_shr(val)); }

// i8
pub unsafe extern "win64" fn _vcomp_atomic_add_i8(dest: *mut i64, val: i64) { atomic_rmw(dest, |o| o.wrapping_add(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_sub_i8(dest: *mut i64, val: i64) { atomic_rmw(dest, |o| o.wrapping_sub(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_mul_i8(dest: *mut i64, val: i64) { atomic_rmw(dest, |o| o.wrapping_mul(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_div_i8(dest: *mut i64, val: i64) { if val != 0 { atomic_rmw(dest, |o| o.wrapping_div(val)); } }
pub unsafe extern "win64" fn _vcomp_atomic_div_ui8(dest: *mut u64, val: u64) { if val != 0 { atomic_rmw(dest, |o| o.wrapping_div(val)); } }
pub unsafe extern "win64" fn _vcomp_atomic_and_i8(dest: *mut i64, val: i64) { atomic_rmw(dest, |o| o & val); }
pub unsafe extern "win64" fn _vcomp_atomic_or_i8(dest: *mut i64, val: i64) { atomic_rmw(dest, |o| o | val); }
pub unsafe extern "win64" fn _vcomp_atomic_xor_i8(dest: *mut i64, val: i64) { atomic_rmw(dest, |o| o ^ val); }
pub unsafe extern "win64" fn _vcomp_atomic_shl_i8(dest: *mut i64, val: u32) { atomic_rmw(dest, |o| o.wrapping_shl(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_shr_i8(dest: *mut i64, val: u32) { atomic_rmw(dest, |o| o.wrapping_shr(val)); }
pub unsafe extern "win64" fn _vcomp_atomic_shr_ui8(dest: *mut u64, val: u32) { atomic_rmw(dest, |o| o.wrapping_shr(val)); }

// Integer reductions (0/1=add, 2=mul, 3=and, 4=or, 5=xor, 6=bool_and, 7=bool_or)
pub unsafe extern "win64" fn _vcomp_reduction_i1(flags: u32, dest: *mut i8, val: i8) {
    match ((flags >> 8) & 0xF).min(7) {
        0 | 1 => _vcomp_atomic_add_i1(dest, val),
        2 => _vcomp_atomic_mul_i1(dest, val),
        3 => _vcomp_atomic_and_i1(dest, val),
        4 => _vcomp_atomic_or_i1(dest, val),
        5 => _vcomp_atomic_xor_i1(dest, val),
        6 => atomic_rmw(dest, |o| i8::from(o != 0 && val != 0)),
        _ => atomic_rmw(dest, |o| if o != 0 { o } else { i8::from(val != 0) }),
    }
}
pub unsafe extern "win64" fn _vcomp_reduction_u1(flags: u32, dest: *mut i8, val: i8) {
    _vcomp_reduction_i1(flags, dest, val);
}

pub unsafe extern "win64" fn _vcomp_reduction_i2(flags: u32, dest: *mut i16, val: i16) {
    match ((flags >> 8) & 0xF).min(7) {
        0 | 1 => _vcomp_atomic_add_i2(dest, val),
        2 => _vcomp_atomic_mul_i2(dest, val),
        3 => _vcomp_atomic_and_i2(dest, val),
        4 => _vcomp_atomic_or_i2(dest, val),
        5 => _vcomp_atomic_xor_i2(dest, val),
        6 => atomic_rmw(dest, |o| i16::from(o != 0 && val != 0)),
        _ => atomic_rmw(dest, |o| if o != 0 { o } else { i16::from(val != 0) }),
    }
}
pub unsafe extern "win64" fn _vcomp_reduction_u2(flags: u32, dest: *mut i16, val: i16) {
    _vcomp_reduction_i2(flags, dest, val);
}

pub unsafe extern "win64" fn _vcomp_reduction_i4(flags: u32, dest: *mut i32, val: i32) {
    match ((flags >> 8) & 0xF).min(7) {
        0 | 1 => _vcomp_atomic_add_i4(dest, val),
        2 => _vcomp_atomic_mul_i4(dest, val),
        3 => _vcomp_atomic_and_i4(dest, val),
        4 => _vcomp_atomic_or_i4(dest, val),
        5 => _vcomp_atomic_xor_i4(dest, val),
        6 => atomic_rmw(dest, |o| i32::from(o != 0 && val != 0)),
        _ => atomic_rmw(dest, |o| if o != 0 { o } else { i32::from(val != 0) }),
    }
}
pub unsafe extern "win64" fn _vcomp_reduction_u4(flags: u32, dest: *mut i32, val: i32) {
    _vcomp_reduction_i4(flags, dest, val);
}

pub unsafe extern "win64" fn _vcomp_reduction_i8(flags: u32, dest: *mut i64, val: i64) {
    match ((flags >> 8) & 0xF).min(7) {
        0 | 1 => _vcomp_atomic_add_i8(dest, val),
        2 => _vcomp_atomic_mul_i8(dest, val),
        3 => _vcomp_atomic_and_i8(dest, val),
        4 => _vcomp_atomic_or_i8(dest, val),
        5 => _vcomp_atomic_xor_i8(dest, val),
        6 => atomic_rmw(dest, |o| i64::from(o != 0 && val != 0)),
        _ => atomic_rmw(dest, |o| if o != 0 { o } else { i64::from(val != 0) }),
    }
}
pub unsafe extern "win64" fn _vcomp_reduction_u8(flags: u32, dest: *mut i64, val: i64) {
    _vcomp_reduction_i8(flags, dest, val);
}

// Floating-point atomics & reductions (ALL bridged with win64_bridge!)
unsafe extern "win64" fn atomic_add_r4_impl(dest: *mut f32, val: f32) { atomic_rmw(dest, |o| o + val); }
crate::win64_bridge!(fn atomic_add_r4_impl(*mut f32, f32) -> ());

unsafe extern "win64" fn atomic_sub_r4_impl(dest: *mut f32, val: f32) { atomic_rmw(dest, |o| o - val); }
crate::win64_bridge!(fn atomic_sub_r4_impl(*mut f32, f32) -> ());

unsafe extern "win64" fn atomic_mul_r4_impl(dest: *mut f32, val: f32) { atomic_rmw(dest, |o| o * val); }
crate::win64_bridge!(fn atomic_mul_r4_impl(*mut f32, f32) -> ());

unsafe extern "win64" fn atomic_div_r4_impl(dest: *mut f32, val: f32) { atomic_rmw(dest, |o| o / val); }
crate::win64_bridge!(fn atomic_div_r4_impl(*mut f32, f32) -> ());

unsafe extern "win64" fn atomic_add_r8_impl(dest: *mut f64, val: f64) { atomic_rmw(dest, |o| o + val); }
crate::win64_bridge!(fn atomic_add_r8_impl(*mut f64, f64) -> ());

unsafe extern "win64" fn atomic_sub_r8_impl(dest: *mut f64, val: f64) { atomic_rmw(dest, |o| o - val); }
crate::win64_bridge!(fn atomic_sub_r8_impl(*mut f64, f64) -> ());

unsafe extern "win64" fn atomic_mul_r8_impl(dest: *mut f64, val: f64) { atomic_rmw(dest, |o| o * val); }
crate::win64_bridge!(fn atomic_mul_r8_impl(*mut f64, f64) -> ());

unsafe extern "win64" fn atomic_div_r8_impl(dest: *mut f64, val: f64) { atomic_rmw(dest, |o| o / val); }
crate::win64_bridge!(fn atomic_div_r8_impl(*mut f64, f64) -> ());

unsafe extern "win64" fn reduction_r4_impl(flags: u32, dest: *mut f32, val: f32) {
    match ((flags >> 8) & 0xF).min(7) {
        0 | 1 => atomic_add_r4_impl(dest, val),
        2 => atomic_mul_r4_impl(dest, val),
        6 => atomic_rmw(dest, |o| if o != 0.0 { f32::from(val != 0.0) } else { 0.0 }),
        _ => atomic_rmw(dest, |o| if o != 0.0 { o } else { f32::from(val != 0.0) }),
    }
}
crate::win64_bridge!(fn reduction_r4_impl(u32, *mut f32, f32) -> ());

unsafe extern "win64" fn reduction_r8_impl(flags: u32, dest: *mut f64, val: f64) {
    match ((flags >> 8) & 0xF).min(7) {
        0 | 1 => atomic_add_r8_impl(dest, val),
        2 => atomic_mul_r8_impl(dest, val),
        6 => atomic_rmw(dest, |o| if o != 0.0 { f64::from(val != 0.0) } else { 0.0 }),
        _ => atomic_rmw(dest, |o| if o != 0.0 { o } else { f64::from(val != 0.0) }),
    }
}
crate::win64_bridge!(fn reduction_r8_impl(u32, *mut f64, f64) -> ());

pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "_vcomp_atomic_add_r4", ptr: Ptr(crate::bridge_entry!(atomic_add_r4_impl)) },
    Export { name: "_vcomp_atomic_sub_r4", ptr: Ptr(crate::bridge_entry!(atomic_sub_r4_impl)) },
    Export { name: "_vcomp_atomic_mul_r4", ptr: Ptr(crate::bridge_entry!(atomic_mul_r4_impl)) },
    Export { name: "_vcomp_atomic_div_r4", ptr: Ptr(crate::bridge_entry!(atomic_div_r4_impl)) },
    Export { name: "_vcomp_atomic_add_r8", ptr: Ptr(crate::bridge_entry!(atomic_add_r8_impl)) },
    Export { name: "_vcomp_atomic_sub_r8", ptr: Ptr(crate::bridge_entry!(atomic_sub_r8_impl)) },
    Export { name: "_vcomp_atomic_mul_r8", ptr: Ptr(crate::bridge_entry!(atomic_mul_r8_impl)) },
    Export { name: "_vcomp_atomic_div_r8", ptr: Ptr(crate::bridge_entry!(atomic_div_r8_impl)) },
    Export { name: "_vcomp_reduction_r4", ptr: Ptr(crate::bridge_entry!(reduction_r4_impl)) },
    Export { name: "_vcomp_reduction_r8", ptr: Ptr(crate::bridge_entry!(reduction_r8_impl)) },
    Export { name: "omp_get_wtime", ptr: Ptr(crate::bridge_entry!(omp_get_wtime_impl)) },
    Export { name: "omp_get_wtick", ptr: Ptr(crate::bridge_entry!(omp_get_wtick_impl)) },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI64;

    #[test]
    fn atomics_reductions_locks_and_wtime() {
        unsafe {
            assert!(omp_get_num_procs() >= 1);
            assert!(omp_get_max_threads() >= 1);
            assert_eq!(omp_get_num_threads(), 1);
            assert_eq!(omp_get_thread_num(), 0);
            assert_eq!(omp_in_parallel(), 0);

            let t0 = omp_get_wtime_impl();
            let tick = omp_get_wtick_impl();
            assert!(t0 >= 0.0);
            assert!(tick > 0.0 && tick < 1.0);

            // Atomics + reductions
            let mut x4 = 10i32;
            _vcomp_atomic_add_i4(&mut x4, 5);
            assert_eq!(x4, 15);
            _vcomp_atomic_mul_i4(&mut x4, 3);
            assert_eq!(x4, 45);
            _vcomp_reduction_i4(0x100, &mut x4, 5); // add
            assert_eq!(x4, 50);

            let mut f4 = 2.5f32;
            atomic_add_r4_impl(&mut f4, 1.5);
            assert_eq!(f4, 4.0);
            reduction_r4_impl(0x200, &mut f4, 3.0); // mul
            assert_eq!(f4, 12.0);

            let mut f8 = 10.0f64;
            atomic_div_r8_impl(&mut f8, 4.0);
            assert_eq!(f8, 2.5);

            // Simple & nestable locks
            let mut lk: *mut OmpLock = std::ptr::null_mut();
            omp_init_lock(&mut lk);
            assert!(!lk.is_null());
            assert_eq!(omp_test_lock(&mut lk), 1);
            assert_eq!(omp_test_lock(&mut lk), 0); // non-nestable rejects same thread
            omp_unset_lock(&mut lk);
            omp_destroy_lock(&mut lk);
            assert!(lk.is_null());

            let mut nlk: *mut OmpLock = std::ptr::null_mut();
            omp_init_nest_lock(&mut nlk);
            assert_eq!(omp_test_nest_lock(&mut nlk), 1);
            assert_eq!(omp_test_nest_lock(&mut nlk), 2);
            omp_unset_nest_lock(&mut nlk);
            omp_unset_nest_lock(&mut nlk);
            omp_destroy_nest_lock(&mut nlk);

            // Lazy critical section
            let mut cs_ptr: *mut CriticalSection = std::ptr::null_mut();
            _vcomp_enter_critsect(&mut cs_ptr);
            assert!(!cs_ptr.is_null());
            _vcomp_leave_critsect(cs_ptr);
            DeleteCriticalSection(cs_ptr);
            drop(Box::from_raw(cs_ptr));
        }
    }

    #[test]
    fn parallel_fork_static_dynamic_barrier_and_sections() {
        unsafe extern "win64" fn fork_body(sum_ptr: *mut AtomicI64, single_ptr: *mut AtomicI32, sec_ptr: *mut AtomicI32) {
            assert_eq!(omp_in_parallel(), 1);
            assert_eq!(omp_get_num_threads(), 4);

            // Static simple loop 0..=99
            let mut b = 0u32;
            let mut e = 0u32;
            _vcomp_for_static_simple_init(0, 99, 1, 1, &mut b, &mut e);
            let mut local = 0i64;
            if b <= e {
                for i in b..=e {
                    local += i as i64;
                }
            }
            (*sum_ptr).fetch_add(local, Ordering::Relaxed);
            _vcomp_barrier();

            if _vcomp_single_begin(0) != 0 {
                (*single_ptr).fetch_add(1, Ordering::Relaxed);
                _vcomp_single_end();
            }
            _vcomp_barrier();

            // Dynamic chunked loop 1..=20
            _vcomp_for_dynamic_init(VCOMP_DYNAMIC_FLAGS_CHUNKED | VCOMP_DYNAMIC_FLAGS_INCREMENT, 1, 20, 1, 3);
            while _vcomp_for_dynamic_next(&mut b, &mut e) != 0 {
                for i in b..=e {
                    (*sum_ptr).fetch_add(i as i64, Ordering::Relaxed);
                }
            }
            _vcomp_barrier();

            _vcomp_sections_init(5);
            loop {
                let s = _vcomp_sections_next();
                if s < 0 {
                    break;
                }
                (*sec_ptr).fetch_add(1, Ordering::Relaxed);
            }
            _vcomp_barrier();
        }

        unsafe {
            let sum = AtomicI64::new(0);
            let single_hits = AtomicI32::new(0);
            let sec_hits = AtomicI32::new(0);
            _vcomp_set_num_threads(4);
            run_fork(
                1,
                fork_body as *const () as usize,
                vec![
                    (&sum as *const AtomicI64) as u64,
                    (&single_hits as *const AtomicI32) as u64,
                    (&sec_hits as *const AtomicI32) as u64,
                ],
            );
            // sum(0..=99) = 4950, sum(1..=20) = 210 -> total 5160
            assert_eq!(sum.load(Ordering::Acquire), 4950 + 210);
            assert_eq!(single_hits.load(Ordering::Acquire), 1);
            assert_eq!(sec_hits.load(Ordering::Acquire), 5);

            assert!(crate::lookup("vcomp140.dll", "_vcomp_fork").is_some());
            assert!(crate::lookup("vcomp140.dll", "omp_get_wtime").is_some());
            assert!(crate::lookup("vcomp140.dll", "_vcomp_atomic_add_r8").is_some());
        }
    }

    #[test]
    fn copyprivate_broadcast_and_receive_multithreaded() {
        unsafe extern "win64" fn cp_body(received_sum: *mut AtomicI64, vals: *const i64) {
            for round in 0..3usize {
                let ptr = if _vcomp_single_begin(0) != 0 {
                    let p = vals.add(round) as *mut c_void;
                    _vcomp_copyprivate_broadcast(p);
                    _vcomp_single_end();
                    p
                } else {
                    _vcomp_copyprivate_receive()
                };
                let v = std::ptr::read_unaligned(ptr as *const i64);
                (*received_sum).fetch_add(v, Ordering::Relaxed);
                _vcomp_barrier();
            }
        }

        unsafe {
            let vals = [10i64, 200i64, 3000i64];
            let received_sum = AtomicI64::new(0);
            _vcomp_set_num_threads(4);
            run_fork(
                1,
                cp_body as *const () as usize,
                vec![
                    (&received_sum as *const AtomicI64) as u64,
                    vals.as_ptr() as u64,
                ],
            );
            // All 4 threads receive (10 + 200 + 3000) = 3210 each -> 12840 total.
            assert_eq!(received_sum.load(Ordering::Acquire), 4 * (10 + 200 + 3000));
        }
    }

    #[test]
    fn critsect_concurrent_aligned_and_unaligned_init() {
        use std::cell::UnsafeCell;

        struct SyncCell(UnsafeCell<u32>);
        unsafe impl Sync for SyncCell {}

        // 1) Aligned slot concurrent lazy init + mutual exclusion.
        unsafe {
            let mut slot: *mut CriticalSection = std::ptr::null_mut();
            let slot_addr = (&mut slot as *mut *mut CriticalSection) as usize;
            let counter = Arc::new(SyncCell(UnsafeCell::new(0)));
            let mut handles = Vec::new();
            for _ in 0..4 {
                let c = Arc::clone(&counter);
                handles.push(std::thread::spawn(move || {
                    let p = slot_addr as *mut *mut CriticalSection;
                    for _ in 0..250 {
                        _vcomp_enter_critsect(p);
                        let v = *c.0.get();
                        *c.0.get() = v + 1;
                        let cs = (*(p as *const AtomicUsize)).load(Ordering::Acquire)
                            as *mut CriticalSection;
                        _vcomp_leave_critsect(cs);
                    }
                }));
            }
            for h in handles {
                h.join().unwrap();
            }
            assert_eq!(*counter.0.get(), 1000);
            assert!(!slot.is_null());
            DeleteCriticalSection(slot);
            drop(Box::from_raw(slot));
        }

        // 2) Unaligned slot (offset +1 in byte buffer) concurrent lazy init + mutual exclusion.
        unsafe {
            let mut buf = [0u8; 24];
            let unaligned_addr = buf.as_mut_ptr().add(1) as usize;
            assert!(!(unaligned_addr as *mut *mut CriticalSection).is_aligned());
            let counter = Arc::new(SyncCell(UnsafeCell::new(0)));
            let mut handles = Vec::new();
            for _ in 0..4 {
                let c = Arc::clone(&counter);
                handles.push(std::thread::spawn(move || {
                    let p = unaligned_addr as *mut *mut CriticalSection;
                    for _ in 0..250 {
                        _vcomp_enter_critsect(p);
                        let v = *c.0.get();
                        *c.0.get() = v + 1;
                        let cs = std::ptr::read_unaligned(p);
                        _vcomp_leave_critsect(cs);
                    }
                }));
            }
            for h in handles {
                h.join().unwrap();
            }
            assert_eq!(*counter.0.get(), 1000);
            let cs = std::ptr::read_unaligned(unaligned_addr as *mut *mut CriticalSection);
            assert!(!cs.is_null());
            DeleteCriticalSection(cs);
            drop(Box::from_raw(cs));
        }
    }

    #[test]
    fn c2_vect_parallel_spawn_failure_executes_inline() {
        unsafe extern "win64" fn accum_excl(
            s: i32,
            e: i32,
            sum_ptr: *mut AtomicI64,
            cnt_ptr: *mut AtomicI32,
        ) {
            for i in s..e {
                (*sum_ptr).fetch_add(i as i64, Ordering::Relaxed);
                (*cnt_ptr).fetch_add(1, Ordering::Relaxed);
            }
        }

        unsafe extern "win64" fn accum_incl(
            s: i32,
            e: i32,
            sum_ptr: *mut AtomicI64,
            cnt_ptr: *mut AtomicI32,
        ) {
            for i in s..=e {
                (*sum_ptr).fetch_add(i as i64, Ordering::Relaxed);
                (*cnt_ptr).fetch_add(1, Ordering::Relaxed);
            }
        }

        // All worker spawns fail -> every slice executes inline on master.
        unsafe {
            let sum = AtomicI64::new(0);
            let cnt = AtomicI32::new(0);
            run_c2_vect_parallel(
                0,
                100,
                1,
                false,
                4,
                accum_excl as *const () as usize,
                vec![(&sum as *const AtomicI64) as u64, (&cnt as *const AtomicI32) as u64],
                |_| Err(()),
            );
            assert_eq!(cnt.load(Ordering::Acquire), 100);
            assert_eq!(sum.load(Ordering::Acquire), 4950);
        }

        // Partial spawn failure -> spawned workers + inline fallbacks cover every iteration once.
        unsafe {
            let sum = AtomicI64::new(0);
            let cnt = AtomicI32::new(0);
            let mut call_idx = 0usize;
            run_c2_vect_parallel(
                0,
                100,
                1,
                true,
                4,
                accum_incl as *const () as usize,
                vec![(&sum as *const AtomicI64) as u64, (&cnt as *const AtomicI32) as u64],
                |body| {
                    call_idx += 1;
                    if call_idx % 2 == 1 {
                        Err(())
                    } else {
                        crate::thread::spawn(body, 256 * 1024, false, false)
                            .map(|_| ())
                            .map_err(|_| ())
                    }
                },
            );
            assert_eq!(cnt.load(Ordering::Acquire), 101);
            assert_eq!(sum.load(Ordering::Acquire), 5050);
        }
    }

    #[test]
    fn static_i8_and_dynamic_guided_extreme_bounds_no_overflow() {
        unsafe {
            let saved = with_tls(|t| t.clone());

            // 1) _vcomp_for_static_init_i8 over full i64::MIN..=i64::MAX with step=1, chunksize=1 on 4-thread team.
            let team4 = TeamShared::new(4);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team4), 0, true));
            let (mut loops, mut b, mut e, mut nx, mut lc) = (0u64, 0i64, 0i64, 0i64, 0i64);
            _vcomp_for_static_init_i8(i64::MIN, i64::MAX, 1, 1, &mut loops, &mut b, &mut e, &mut nx, &mut lc);
            assert_eq!(loops, 1u64 << 62);
            assert_eq!(b, i64::MIN);
            assert_eq!(e, i64::MIN);
            assert_eq!(nx, 4);
            assert_eq!(lc, i64::MAX);

            // Descending full i64::MAX..=i64::MIN with step=1, chunksize=2 on 2-thread team.
            let team2 = TeamShared::new(2);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team2), 0, true));
            _vcomp_for_static_init_i8(i64::MAX, i64::MIN, 1, 2, &mut loops, &mut b, &mut e, &mut nx, &mut lc);
            assert_eq!(loops, 1u64 << 62);
            assert_eq!(b, i64::MAX);
            assert_eq!(e, i64::MAX - 1);
            assert_eq!(lc, i64::MIN + 1);

            // Single-threaded full i64::MIN..=i64::MAX with chunksize=1 saturates loops instead of panicking.
            let team1 = TeamShared::new(1);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team1), 0, false));
            _vcomp_for_static_init_i8(i64::MIN, i64::MAX, 1, 1, &mut loops, &mut b, &mut e, &mut nx, &mut lc);
            assert_eq!(loops, u64::MAX);
            assert_eq!(lc, i64::MAX);

            // 2) _vcomp_for_static_simple_init_i8 over 0..=u64::MAX on 2-thread team.
            let (mut ub0, mut ue0, mut ub1, mut ue1) = (0u64, 0u64, 0u64, 0u64);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team2), 0, true));
            _vcomp_for_static_simple_init_i8(0, u64::MAX, 1, 1, &mut ub0, &mut ue0);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team2), 1, true));
            _vcomp_for_static_simple_init_i8(0, u64::MAX, 1, 1, &mut ub1, &mut ue1);
            assert_eq!((ub0, ue0), (0, (1u64 << 63) - 1));
            assert_eq!((ub1, ue1), (1u64 << 63, u64::MAX));

            // 3) for_dynamic_next_common guided mode with iterations == u64::MAX (0..=u64::MAX-1) on 4-thread team.
            let team4_dyn = TeamShared::new(4);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team4_dyn), 0, true));
            _vcomp_for_dynamic_init_i8(
                VCOMP_DYNAMIC_FLAGS_GUIDED | VCOMP_DYNAMIC_FLAGS_INCREMENT,
                0,
                u64::MAX - 1,
                1,
                1,
            );
            let (mut db, mut de) = (0u64, 0u64);
            assert_eq!(_vcomp_for_dynamic_next_i8(&mut db, &mut de), 1);
            assert_eq!(db, 0);
            assert_eq!(de, (1u64 << 62) - 1);

            // Guided mode with full 0..=u64::MAX (iterations == 2^64) on 4-thread team.
            _vcomp_for_dynamic_init_i8(
                VCOMP_DYNAMIC_FLAGS_GUIDED | VCOMP_DYNAMIC_FLAGS_INCREMENT,
                0,
                u64::MAX,
                1,
                1,
            );
            assert_eq!(_vcomp_for_dynamic_next_i8(&mut db, &mut de), 1);
            assert_eq!(db, 0);
            assert_eq!(de, (1u64 << 62) - 1);

            // Guided mode with full 0..=u64::MAX on 1-thread team finishes in one chunk.
            let team1_dyn = TeamShared::new(1);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team1_dyn), 0, false));
            _vcomp_for_dynamic_init_i8(
                VCOMP_DYNAMIC_FLAGS_GUIDED | VCOMP_DYNAMIC_FLAGS_INCREMENT,
                0,
                u64::MAX,
                1,
                1,
            );
            assert_eq!(_vcomp_for_dynamic_next_i8(&mut db, &mut de), 1);
            assert_eq!((db, de), (0, u64::MAX));
            assert_eq!(_vcomp_for_dynamic_next_i8(&mut db, &mut de), 0);

            with_tls(|t| *t = saved);
        }
    }

    #[test]
    fn dynamic_flag_preserves_fixed_chunks_and_64_bit_endpoints() {
        let team = TeamShared::new(2);
        let saved = with_tls(|t| std::mem::replace(t, ThreadState::for_team(team, 0, true)));
        unsafe {
            // A guided first chunk would have five iterations instead of three.
            for flags in [0x02, 0x22] {
                _vcomp_for_dynamic_init(flags | VCOMP_DYNAMIC_FLAGS_INCREMENT, 0, 29, 3, 3);
                let (mut begin, mut end) = (0, 0);
                for expected in [(0, 6), (9, 15), (18, 24), (27, 29)] {
                    assert_eq!(_vcomp_for_dynamic_next(&mut begin, &mut end), 1);
                    assert_eq!((begin, end), expected);
                }
                assert_eq!(_vcomp_for_dynamic_next(&mut begin, &mut end), 0);
                assert_eq!((begin, end), (27, 29));

                let base = 1u64 << 42;
                _vcomp_for_dynamic_init_i8(flags, base + 29, base, 3, 3);
                let mut buf = [0xabu8; 19];
                let begin = buf.as_mut_ptr().add(1).cast::<u64>();
                let end = buf.as_mut_ptr().add(10).cast::<u64>();
                for (lo, hi) in [(29, 23), (20, 14), (11, 5), (2, 0)] {
                    assert_eq!(_vcomp_for_dynamic_next_i8(begin, end), 1);
                    assert_eq!((begin.read_unaligned(), end.read_unaligned()), (base + lo, base + hi));
                }
                let unchanged = buf;
                assert_eq!(_vcomp_for_dynamic_next_i8(begin, end), 0);
                assert_eq!(buf, unchanged);
                assert_eq!((buf[0], buf[9], buf[18]), (0xab, 0xab, 0xab));
                for step in [0, -1, i64::MIN] {
                    _vcomp_for_dynamic_init_i8(flags, base, 0, step, 3);
                    assert_eq!(_vcomp_for_dynamic_next_i8(begin, end), 0);
                    assert_eq!(buf, unchanged);
                }
            }
            // A non-chunked type combined with 0x20 does not become static.
            _vcomp_for_dynamic_init_i8(0x61, 0, 29, 3, 3);
            let (mut b, mut e) = (0, 0);
            assert_eq!(_vcomp_for_dynamic_next_i8(&mut b, &mut e), 1);
            assert_eq!((b, e), (0, 12));
            assert_eq!(_vcomp_for_dynamic_next_i8(&mut b, &mut e), 1);
            assert_eq!((b, e), (15, 21));
        }
        with_tls(|t| *t = saved);
    }

    #[test]
    fn dynamic_i8_late_worker_does_not_consume_the_next_loop() {
        let team = TeamShared::new(2);
        let mut other = ThreadState::for_team(Arc::clone(&team), 1, true);
        let saved = with_tls(|t| std::mem::replace(t, ThreadState::for_team(team, 0, true)));
        let swap_threads = |other: &mut ThreadState| with_tls(|t| std::mem::swap(t, other));
        unsafe {
            let flags = VCOMP_DYNAMIC_FLAGS_DYNAMIC | VCOMP_DYNAMIC_FLAGS_CHUNKED;
            let start = u32::MAX as u64 + 9;
            let (mut b, mut e) = (0, 0);
            _vcomp_for_dynamic_init_i8(flags, start, start - 9, 1, 5);
            assert_eq!(_vcomp_for_dynamic_next_i8(&mut b, &mut e), 1);
            assert_eq!((b, e), (start, start - 4));
            swap_threads(&mut other);
            _vcomp_for_dynamic_init_i8(flags, start, start - 9, 1, 5);
            assert_eq!(_vcomp_for_dynamic_next_i8(&mut b, &mut e), 1);
            assert_eq!((b, e), (start - 5, start - 9));
            _vcomp_for_dynamic_init_i8(flags, 19, 3, 4, 2);
            swap_threads(&mut other);
            assert_eq!(_vcomp_for_dynamic_next_i8(&mut b, &mut e), 0);
            assert_eq!((b, e), (start - 5, start - 9));
            _vcomp_for_dynamic_init_i8(flags, 19, 3, 4, 2);
            assert_eq!(_vcomp_for_dynamic_next_i8(&mut b, &mut e), 1);
            assert_eq!((b, e), (19, 15));
        }
        with_tls(|t| *t = saved);
    }

    #[test]
    fn dynamic_32bit_signed_crossing_zero_both_directions() {
        unsafe {
            let saved = with_tls(|t| t.clone());
            let team4 = TeamShared::new(4);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team4), 0, true));

            // 1) Ascending chunked: for (int i = -5; i <= 5; ++i), chunksize = 3.
            _vcomp_for_dynamic_init(
                VCOMP_DYNAMIC_FLAGS_CHUNKED | VCOMP_DYNAMIC_FLAGS_INCREMENT,
                (-5i32) as u32,
                5u32,
                1,
                3,
            );
            let mut visited = Vec::new();
            let (mut b, mut e) = (0u32, 0u32);
            while _vcomp_for_dynamic_next(&mut b, &mut e) != 0 {
                let mut cur = b as i32;
                let end = e as i32;
                assert!(cur <= end && visited.len() < 32);
                loop {
                    visited.push(cur);
                    if cur == end {
                        break;
                    }
                    cur += 1;
                }
            }
            assert_eq!(visited, vec![-5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5]);

            // 2) Descending chunked: for (int i = 5; i >= -5; --i), chunksize = 4.
            _vcomp_for_dynamic_init(
                VCOMP_DYNAMIC_FLAGS_CHUNKED,
                5u32,
                (-5i32) as u32,
                1,
                4,
            );
            visited.clear();
            while _vcomp_for_dynamic_next(&mut b, &mut e) != 0 {
                let mut cur = b as i32;
                let end = e as i32;
                assert!(cur >= end && visited.len() < 32);
                loop {
                    visited.push(cur);
                    if cur == end {
                        break;
                    }
                    cur -= 1;
                }
            }
            assert_eq!(visited, vec![5, 4, 3, 2, 1, 0, -1, -2, -3, -4, -5]);

            // 3) Ascending guided with step = 2: -5..=5 -> [-5, -3, -1, 1, 3, 5].
            _vcomp_for_dynamic_init(
                VCOMP_DYNAMIC_FLAGS_GUIDED | VCOMP_DYNAMIC_FLAGS_INCREMENT,
                (-5i32) as u32,
                5u32,
                2,
                1,
            );
            visited.clear();
            while _vcomp_for_dynamic_next(&mut b, &mut e) != 0 {
                let mut cur = b as i32;
                let end = e as i32;
                assert!(cur <= end && visited.len() < 32);
                loop {
                    visited.push(cur);
                    if cur == end {
                        break;
                    }
                    cur += 2;
                }
            }
            assert_eq!(visited, vec![-5, -3, -1, 1, 3, 5]);

            // 4) Descending guided with step = 2: 5..=-5 -> [5, 3, 1, -1, -3, -5].
            _vcomp_for_dynamic_init(
                VCOMP_DYNAMIC_FLAGS_GUIDED,
                5u32,
                (-5i32) as u32,
                2,
                1,
            );
            visited.clear();
            while _vcomp_for_dynamic_next(&mut b, &mut e) != 0 {
                let mut cur = b as i32;
                let end = e as i32;
                assert!(cur >= end && visited.len() < 32);
                loop {
                    visited.push(cur);
                    if cur == end {
                        break;
                    }
                    cur -= 2;
                }
            }
            assert_eq!(visited, vec![5, 3, 1, -1, -3, -5]);

            // 5) Static-via-dynamic crossing zero across 2 threads: -5..=5 -> [-5..=0], [1..=5].
            let team2 = TeamShared::new(2);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team2), 0, true));
            _vcomp_for_dynamic_init(
                VCOMP_DYNAMIC_FLAGS_STATIC | VCOMP_DYNAMIC_FLAGS_INCREMENT,
                (-5i32) as u32,
                5u32,
                1,
                1,
            );
            assert_eq!(_vcomp_for_dynamic_next(&mut b, &mut e), 1);
            assert_eq!((b as i32, e as i32), (-5, 0));
            assert_eq!(_vcomp_for_dynamic_next(&mut b, &mut e), 0);

            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team2), 1, true));
            _vcomp_for_dynamic_init(
                VCOMP_DYNAMIC_FLAGS_STATIC | VCOMP_DYNAMIC_FLAGS_INCREMENT,
                (-5i32) as u32,
                5u32,
                1,
                1,
            );
            assert_eq!(_vcomp_for_dynamic_next(&mut b, &mut e), 1);
            assert_eq!((b as i32, e as i32), (1, 5));
            assert_eq!(_vcomp_for_dynamic_next(&mut b, &mut e), 0);

            with_tls(|t| *t = saved);
        }
    }

    #[test]
    fn static_32bit_full_span_no_truncation_or_wrap() {
        unsafe {
            let saved = with_tls(|t| t.clone());

            // 1) _vcomp_for_static_simple_init over 0..=u32::MAX on 2-thread team.
            let team2 = TeamShared::new(2);
            let (mut b0, mut e0, mut b1, mut e1) = (0u32, 0u32, 0u32, 0u32);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team2), 0, true));
            _vcomp_for_static_simple_init(0, u32::MAX, 1, 1, &mut b0, &mut e0);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team2), 1, true));
            _vcomp_for_static_simple_init(0, u32::MAX, 1, 1, &mut b1, &mut e1);
            assert_eq!((b0, e0), (0, 0x7FFF_FFFF));
            assert_eq!((b1, e1), (0x8000_0000, u32::MAX));

            // Signed full span i32::MIN..=i32::MAX ascending & descending on 2-thread team.
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team2), 0, true));
            _vcomp_for_static_simple_init(i32::MIN as u32, i32::MAX as u32, 1, 1, &mut b0, &mut e0);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team2), 1, true));
            _vcomp_for_static_simple_init(i32::MIN as u32, i32::MAX as u32, 1, 1, &mut b1, &mut e1);
            assert_eq!((b0 as i32, e0 as i32), (i32::MIN, -1));
            assert_eq!((b1 as i32, e1 as i32), (0, i32::MAX));

            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team2), 0, true));
            _vcomp_for_static_simple_init(i32::MAX as u32, i32::MIN as u32, 1, 0, &mut b0, &mut e0);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team2), 1, true));
            _vcomp_for_static_simple_init(i32::MAX as u32, i32::MIN as u32, 1, 0, &mut b1, &mut e1);
            assert_eq!((b0 as i32, e0 as i32), (i32::MAX, 0));
            assert_eq!((b1 as i32, e1 as i32), (-1, i32::MIN));

            // 2) _vcomp_for_static_init over i32::MIN..=i32::MAX with step=1, chunksize=1 on 4-thread team.
            let team4 = TeamShared::new(4);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team4), 0, true));
            let (mut loops, mut b, mut e, mut nx, mut lc) = (0u32, 0i32, 0i32, 0i32, 0i32);
            _vcomp_for_static_init(i32::MIN, i32::MAX, 1, 1, &mut loops, &mut b, &mut e, &mut nx, &mut lc);
            assert_eq!(loops, 1u32 << 30);
            assert_eq!(b, i32::MIN);
            assert_eq!(e, i32::MIN);
            assert_eq!(nx, 4);
            assert_eq!(lc, i32::MAX);

            // Descending i32::MAX..=i32::MIN with step=1, chunksize=2 on 2-thread team.
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team2), 0, true));
            _vcomp_for_static_init(i32::MAX, i32::MIN, 1, 2, &mut loops, &mut b, &mut e, &mut nx, &mut lc);
            assert_eq!(loops, 1u32 << 30);
            assert_eq!(b, i32::MAX);
            assert_eq!(e, i32::MAX - 1);
            assert_eq!(lc, i32::MIN + 1);

            // Single-threaded full i32::MIN..=i32::MAX with chunksize=1 saturates loops instead of truncating to 0.
            let team1 = TeamShared::new(1);
            with_tls(|t| *t = ThreadState::for_team(Arc::clone(&team1), 0, false));
            _vcomp_for_static_init(i32::MIN, i32::MAX, 1, 1, &mut loops, &mut b, &mut e, &mut nx, &mut lc);
            assert_eq!(loops, u32::MAX);
            assert_eq!(lc, i32::MAX);

            with_tls(|t| *t = saved);
        }
    }
}
