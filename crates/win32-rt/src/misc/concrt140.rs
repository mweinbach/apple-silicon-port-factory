// Ported from Wine 11.23 dlls/concrt140/ & dlls/msvcrt/concurrency.c (LGPL-2.1-or-later)
//! `concrt140.dll`: Microsoft Concurrency Runtime (ConcRT / PPL).
//!
//! Implements MSVC x64 `Concurrency::*` and `Concurrency::details::*` exports:
//! - Heap allocator (`Alloc`, `Free`)
//! - Hardware / OS queries (`GetProcessorCount`, `GetProcessorNodeCount`, `GetOSVersion`,
//!   `GetExecutionContextId`, `GetSchedulerId`, `_GetConcurrency`, `_GetCombinableSize`)
//! - Cooperative synchronization (`critical_section`, `critical_section::scoped_lock`,
//!   `event` + `wait_for_multiple`, `reader_writer_lock` + `scoped_lock`/`scoped_lock_read`,
//!   `_Condition_variable`, `_NonReentrantPPLLock`, `_ReentrantPPLLock`,
//!   `_ReentrantBlockingLock`, `_NonReentrantBlockingLock`, `_ReaderWriterLock`)
//! - Cooperative contexts & schedulers (`Context`, `_Context`, `SchedulerPolicy`,
//!   `Scheduler`, `CurrentScheduler`, `_Scheduler`, `_CurrentScheduler`, `_Timer`,
//!   `_SpinWait<0/1>`, `_SpinCount`, `_Runtime_object`, `_Byte_reverse_table`)
//! - Concurrency exception types (`improper_lock`, `improper_scheduler_attach`,
//!   `improper_scheduler_detach`, `invalid_multiple_scheduling`,
//!   `invalid_scheduler_policy_*`, `missing_wait`, `scheduler_resource_allocation_error`).

use crate::kernel32::threadpool::{
    CloseThreadpoolTimer, CloseThreadpoolWork, CreateThreadpoolTimer, CreateThreadpoolWork,
    SetThreadpoolTimer, SubmitThreadpoolWork, TpTimer, WaitForThreadpoolTimerCallbacks,
};
use crate::kernel32::threads::{
    CloseHandle, CreateEventW, GetCurrentThreadId, ResetEvent, SetEvent, WaitForMultipleObjectsEx,
    WaitForSingleObjectEx,
};
use crate::sync::{
    AcquireSRWLockExclusive, AcquireSRWLockShared, CriticalSection, DeleteCriticalSection,
    EnterCriticalSection, InitializeConditionVariable, InitializeCriticalSection,
    InitializeSRWLock, LeaveCriticalSection, ReleaseSRWLockExclusive, ReleaseSRWLockShared,
    SleepConditionVariableSRW, TryAcquireSRWLockExclusive, TryAcquireSRWLockShared,
    TryEnterCriticalSection, WakeAllConditionVariable, WakeConditionVariable,
};
use crate::types::{BOOL, FALSE, FILETIME, HANDLE, INFINITE, TRUE, WAIT_OBJECT_0};
use crate::{Export, Ptr};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub static ORDINALS: &[(u16, &str)] = &[];

const COOPERATIVE_TIMEOUT_INFINITE: u32 = u32::MAX;
const COOPERATIVE_WAIT_TIMEOUT: usize = usize::MAX;

/// `Concurrency::IResourceManager::OSVersion::WIN8` (modern Win8/10/11).
const CONCRT_OS_VERSION_WIN8: i32 = 4;

// ---------------------------------------------------------------------------
// 1. Static lookup tables & global queries
// ---------------------------------------------------------------------------

const fn make_byte_reverse_table() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0usize;
    while i < 256 {
        t[i] = (i as u8).reverse_bits();
        i += 1;
    }
    t
}

/// `?_Byte_reverse_table@details@Concurrency@@3QBEB` (256-byte read-only bit-reversal table).
static BYTE_REVERSE_TABLE: [u8; 256] = make_byte_reverse_table();

static NEXT_CONTEXT_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_SCHEDULER_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_RUNTIME_OBJECT_ID: AtomicI32 = AtomicI32::new(0);

unsafe extern "win64" fn concrt_alloc(size: usize) -> *mut c_void {
    loop {
        let p = crate::ucrt::heap::malloc(size);
        if !p.is_null() {
            return p;
        }
        if crate::ucrt::runtime::_callnewh(size) == 0 {
            break;
        }
    }
    log::error!("concrt140: Concurrency::Alloc({size}) out of memory");
    super::vcruntime140::_CxxThrowException(std::ptr::null_mut(), std::ptr::null());
    std::ptr::null_mut()
}

unsafe extern "win64" fn concrt_free(mem: *mut c_void) {
    crate::ucrt::heap::free(mem);
}

unsafe extern "win64" fn concrt_get_processor_count() -> u32 {
    crate::process::num_cpus().max(1)
}

unsafe extern "win64" fn concrt_get_processor_node_count() -> u32 {
    1
}

unsafe extern "win64" fn concrt_get_os_version() -> i32 {
    CONCRT_OS_VERSION_WIN8
}

unsafe extern "win64" fn concrt_get_concurrency() -> u32 {
    crate::process::num_cpus().max(1)
}

unsafe extern "win64" fn concrt_get_combinable_size() -> usize {
    let cpus = crate::process::num_cpus().max(1) as usize;
    // Standard ConcRT combinable bucket sizes are primes >= 2 * num_cpus.
    const PRIMES: &[usize] = &[11, 17, 23, 37, 67, 131, 257, 521];
    for &p in PRIMES {
        if p >= cpus * 2 {
            return p;
        }
    }
    521
}

unsafe extern "win64" fn concrt_spin_count_value() -> u32 {
    if crate::process::num_cpus() > 1 { 4000 } else { 0 }
}

unsafe extern "win64" fn concrt_wait(ms: u32) {
    if ms == 0 {
        std::thread::yield_now();
    } else {
        std::thread::sleep(Duration::from_millis(ms as u64));
    }
}

unsafe extern "win64" fn concrt_is_current_task_group_canceling() -> u8 {
    0
}

unsafe extern "win64" fn concrt_trace_agents(_event_type: i32, _id: i64) {}

unsafe extern "win64" fn concrt_trace_ppl_function(_guid: *const u8, _level: u8, _event_type: i32) {}

// ---------------------------------------------------------------------------
// 2. SchedulerPolicy
// ---------------------------------------------------------------------------

const POLICY_SCHEDULER_KIND: u32 = 0;
const POLICY_MAX_CONCURRENCY: u32 = 1;
const POLICY_MIN_CONCURRENCY: u32 = 2;
const POLICY_TARGET_OVERSUBSCRIPTION: u32 = 3;
const POLICY_LOCAL_CONTEXT_CACHE_SIZE: u32 = 4;
const POLICY_CONTEXT_STACK_SIZE: u32 = 5;
const POLICY_CONTEXT_PRIORITY: u32 = 6;
const POLICY_SCHEDULING_PROTOCOL: u32 = 7;
const POLICY_DYNAMIC_PROGRESS_FEEDBACK: u32 = 8;
const POLICY_WINRT_INIT: u32 = 9;
const LAST_POLICY_ID: usize = 10;

const INHERIT_THREAD_PRIORITY: u32 = 0x0000_F000;
const THREAD_PRIORITY_IDLE: i32 = -15;
const THREAD_PRIORITY_TIME_CRITICAL: i32 = 15;
const THREAD_PRIORITY_NORMAL: u32 = 0;

#[repr(C)]
#[derive(Clone, Copy)]
struct PolicyContainer {
    policies: [u32; LAST_POLICY_ID],
}

impl Default for PolicyContainer {
    fn default() -> Self {
        let mut p = [0u32; LAST_POLICY_ID];
        p[POLICY_SCHEDULER_KIND as usize] = 0;
        p[POLICY_MAX_CONCURRENCY as usize] = u32::MAX;
        p[POLICY_MIN_CONCURRENCY as usize] = 1;
        p[POLICY_TARGET_OVERSUBSCRIPTION as usize] = 1;
        p[POLICY_LOCAL_CONTEXT_CACHE_SIZE as usize] = 8;
        p[POLICY_CONTEXT_STACK_SIZE as usize] = 0;
        p[POLICY_CONTEXT_PRIORITY as usize] = THREAD_PRIORITY_NORMAL;
        p[POLICY_SCHEDULING_PROTOCOL as usize] = 0;
        p[POLICY_DYNAMIC_PROGRESS_FEEDBACK as usize] = 1;
        p[POLICY_WINRT_INIT as usize] = 0;
        Self { policies: p }
    }
}

#[repr(C)]
pub struct SchedulerPolicy {
    policy_container: *mut PolicyContainer,
}

unsafe fn throw_concrt_error(msg: &str) {
    log::warn!("concrt140: throwing ConcRT exception: {msg}");
    super::vcruntime140::_CxxThrowException(std::ptr::null_mut(), std::ptr::null());
}

unsafe extern "win64" fn scheduler_policy_ctor(this: *mut SchedulerPolicy) -> *mut SchedulerPolicy {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let container = Box::into_raw(Box::new(PolicyContainer::default()));
    std::ptr::write_unaligned(this, SchedulerPolicy { policy_container: container });
    this
}

unsafe extern "win64" fn scheduler_policy_dtor(this: *mut SchedulerPolicy) {
    if this.is_null() {
        return;
    }
    let pol = std::ptr::read_unaligned(this);
    if !pol.policy_container.is_null() {
        drop(Box::from_raw(pol.policy_container));
        std::ptr::write_unaligned(this, SchedulerPolicy { policy_container: std::ptr::null_mut() });
    }
}

unsafe extern "win64" fn scheduler_policy_op_assign(
    this: *mut SchedulerPolicy,
    rhs: *const SchedulerPolicy,
) -> *mut SchedulerPolicy {
    if this.is_null() || rhs.is_null() {
        return this;
    }
    let dst = std::ptr::read_unaligned(this);
    let src = std::ptr::read_unaligned(rhs);
    if !dst.policy_container.is_null() && !src.policy_container.is_null() {
        *dst.policy_container = *src.policy_container;
    }
    this
}

unsafe extern "win64" fn scheduler_policy_copy_ctor(
    this: *mut SchedulerPolicy,
    rhs: *const SchedulerPolicy,
) -> *mut SchedulerPolicy {
    scheduler_policy_ctor(this);
    scheduler_policy_op_assign(this, rhs)
}

unsafe extern "win64" fn scheduler_policy_get_value(
    this: *const SchedulerPolicy,
    key: u32,
) -> u32 {
    if key as usize >= LAST_POLICY_ID {
        throw_concrt_error("invalid_scheduler_policy_key");
        return 0;
    }
    if this.is_null() {
        return 0;
    }
    let pol = std::ptr::read_unaligned(this);
    if pol.policy_container.is_null() {
        return 0;
    }
    (*pol.policy_container).policies[key as usize]
}

unsafe extern "win64" fn scheduler_policy_set_value(
    this: *mut SchedulerPolicy,
    key: u32,
    val: u32,
) -> u32 {
    if key == POLICY_MIN_CONCURRENCY
        || key == POLICY_MAX_CONCURRENCY
        || key as usize >= LAST_POLICY_ID
    {
        throw_concrt_error("invalid_scheduler_policy_key");
        return 0;
    }
    let valid = match key {
        POLICY_SCHEDULER_KIND => val == 0,
        POLICY_TARGET_OVERSUBSCRIPTION => val != 0,
        POLICY_CONTEXT_PRIORITY => {
            let iv = val as i32;
            (-7..=6).contains(&iv)
                || iv == THREAD_PRIORITY_IDLE
                || iv == THREAD_PRIORITY_TIME_CRITICAL
                || val == INHERIT_THREAD_PRIORITY
        }
        POLICY_SCHEDULING_PROTOCOL | POLICY_DYNAMIC_PROGRESS_FEEDBACK | POLICY_WINRT_INIT => {
            val == 0 || val == 1
        }
        _ => true,
    };
    if !valid {
        throw_concrt_error("invalid_scheduler_policy_value");
        return 0;
    }
    if this.is_null() {
        return 0;
    }
    let pol = std::ptr::read_unaligned(this);
    if pol.policy_container.is_null() {
        return 0;
    }
    let prev = (*pol.policy_container).policies[key as usize];
    (*pol.policy_container).policies[key as usize] = val;
    prev
}

unsafe extern "win64" fn scheduler_policy_set_concurrency_limits(
    this: *mut SchedulerPolicy,
    min_c: u32,
    max_c: u32,
) {
    if min_c > max_c {
        throw_concrt_error("invalid_scheduler_policy_thread_specification");
        return;
    }
    if max_c == 0 {
        throw_concrt_error("invalid_scheduler_policy_value");
        return;
    }
    if this.is_null() {
        return;
    }
    let pol = std::ptr::read_unaligned(this);
    if !pol.policy_container.is_null() {
        (*pol.policy_container).policies[POLICY_MIN_CONCURRENCY as usize] = min_c;
        (*pol.policy_container).policies[POLICY_MAX_CONCURRENCY as usize] = max_c;
    }
}

unsafe extern "win64" fn scheduler_policy_ctor_policies_impl(
    args: *const u64,
    max_slots: usize,
) -> *mut SchedulerPolicy {
    if args.is_null() || max_slots < 2 {
        return std::ptr::null_mut();
    }
    let this = std::ptr::read_unaligned(args) as usize as *mut SchedulerPolicy;
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let n = std::ptr::read_unaligned(args.add(1)) as usize;
    scheduler_policy_ctor(this);
    let pol = std::ptr::read_unaligned(this);
    if pol.policy_container.is_null() {
        return this;
    }
    let mut min_c = (*pol.policy_container).policies[POLICY_MIN_CONCURRENCY as usize];
    let mut max_c = (*pol.policy_container).policies[POLICY_MAX_CONCURRENCY as usize];
    let max_pairs = max_slots.saturating_sub(2) / 2;
    let count = n.min(max_pairs);
    for i in 0..count {
        let key = std::ptr::read_unaligned(args.add(2 + i * 2)) as u32;
        let val = std::ptr::read_unaligned(args.add(3 + i * 2)) as u32;
        if key == POLICY_MIN_CONCURRENCY {
            min_c = val;
        } else if key == POLICY_MAX_CONCURRENCY {
            max_c = val;
        } else {
            scheduler_policy_set_value(this, key, val);
        }
    }
    scheduler_policy_set_concurrency_limits(this, min_c, max_c);
    this
}

#[cfg(target_arch = "x86_64")]
unsafe extern "win64" fn scheduler_policy_ctor_policies_x64(args: *const u64) -> *mut SchedulerPolicy {
    scheduler_policy_ctor_policies_impl(args, 64)
}

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "win64" fn scheduler_policy_ctor_policies() -> *mut SchedulerPolicy {
    std::arch::naked_asm!(
        "mov [rsp+8], rcx",
        "mov [rsp+16], rdx",
        "mov [rsp+24], r8",
        "mov [rsp+32], r9",
        "sub rsp, 40",
        "lea rcx, [rsp+48]",
        "call {imp}",
        "add rsp, 40",
        "ret",
        imp = sym scheduler_policy_ctor_policies_x64,
    )
}

#[cfg(not(target_arch = "x86_64"))]
unsafe extern "win64" fn scheduler_policy_ctor_policies(
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
    a7: u64,
    a8: u64,
    a9: u64,
    a10: u64,
    a11: u64,
) -> *mut SchedulerPolicy {
    let (rsp_lo, rsp_hi) = crate::incoming_rsp();
    if rsp_lo != 0 && rsp_hi.saturating_sub(rsp_lo) >= 0x20 {
        std::ptr::write_unaligned(rsp_lo as *mut u64, a0);
        std::ptr::write_unaligned((rsp_lo + 8) as *mut u64, a1);
        std::ptr::write_unaligned((rsp_lo + 16) as *mut u64, a2);
        std::ptr::write_unaligned((rsp_lo + 24) as *mut u64, a3);
        let avail_slots = ((rsp_hi - rsp_lo) / 8).min(64) as usize;
        return scheduler_policy_ctor_policies_impl(rsp_lo as *const u64, avail_slots);
    }
    let args = [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11];
    scheduler_policy_ctor_policies_impl(args.as_ptr(), args.len())
}

// ---------------------------------------------------------------------------
// 3. ThreadScheduler & CurrentScheduler & _Scheduler
// ---------------------------------------------------------------------------

#[repr(C)]
struct SchedulerVtbl {
    vector_dtor: unsafe extern "win64" fn(*mut ThreadScheduler, u32) -> *mut ThreadScheduler,
    id: unsafe extern "win64" fn(*const ThreadScheduler) -> u32,
    get_num_vprocs: unsafe extern "win64" fn(*const ThreadScheduler) -> u32,
    get_policy: unsafe extern "win64" fn(*const ThreadScheduler, *mut SchedulerPolicy) -> *mut SchedulerPolicy,
    reference: unsafe extern "win64" fn(*mut ThreadScheduler) -> u32,
    release: unsafe extern "win64" fn(*mut ThreadScheduler) -> u32,
    register_shutdown_event: unsafe extern "win64" fn(*mut ThreadScheduler, HANDLE),
    attach: unsafe extern "win64" fn(*mut ThreadScheduler),
    create_schedule_group_loc: unsafe extern "win64" fn(*mut ThreadScheduler, *mut c_void) -> *mut c_void,
    create_schedule_group: unsafe extern "win64" fn(*mut ThreadScheduler) -> *mut c_void,
    schedule_task_loc: unsafe extern "win64" fn(*mut ThreadScheduler, usize, *mut c_void, *mut c_void),
    schedule_task: unsafe extern "win64" fn(*mut ThreadScheduler, usize, *mut c_void),
    is_available_location: unsafe extern "win64" fn(*const ThreadScheduler, *const c_void) -> u8,
}

#[repr(C)]
pub struct ThreadScheduler {
    vtbl: *const SchedulerVtbl,
    refs: AtomicU32,
    id: u32,
    virt_proc_no: u32,
    policy: PolicyContainer,
    shutdown_events: Mutex<Vec<usize>>,
}

unsafe impl Send for ThreadScheduler {}
unsafe impl Sync for ThreadScheduler {}

static THREAD_SCHEDULER_VTBL: SchedulerVtbl = SchedulerVtbl {
    vector_dtor: scheduler_vector_dtor,
    id: scheduler_id,
    get_num_vprocs: scheduler_get_num_vprocs,
    get_policy: scheduler_get_policy,
    reference: scheduler_reference,
    release: scheduler_release,
    register_shutdown_event: scheduler_register_shutdown_event,
    attach: scheduler_attach,
    create_schedule_group_loc: scheduler_create_schedule_group_loc,
    create_schedule_group: scheduler_create_schedule_group,
    schedule_task_loc: scheduler_schedule_task_loc,
    schedule_task: scheduler_schedule_task,
    is_available_location: scheduler_is_available_location,
};

fn default_policy_store() -> &'static Mutex<PolicyContainer> {
    static POL: OnceLock<Mutex<PolicyContainer>> = OnceLock::new();
    POL.get_or_init(|| Mutex::new(PolicyContainer::default()))
}

fn default_scheduler_ptr() -> *mut ThreadScheduler {
    static DEF: OnceLock<usize> = OnceLock::new();
    let ptr = *DEF.get_or_init(|| {
        let pol = *default_policy_store().lock().unwrap_or_else(|e| e.into_inner());
        create_scheduler_from_policy(pol) as usize
    });
    ptr as *mut ThreadScheduler
}

fn create_scheduler_from_policy(pol: PolicyContainer) -> *mut ThreadScheduler {
    crate::com::register_vtbl_struct(&THREAD_SCHEDULER_VTBL);
    let cpus = crate::process::num_cpus().max(1);
    let max_c = pol.policies[POLICY_MAX_CONCURRENCY as usize];
    let virt_proc_no = max_c.min(cpus).max(1);
    let id = NEXT_SCHEDULER_ID.fetch_add(1, Ordering::Relaxed);
    Box::into_raw(Box::new(ThreadScheduler {
        vtbl: &THREAD_SCHEDULER_VTBL,
        refs: AtomicU32::new(1),
        id,
        virt_proc_no,
        policy: pol,
        shutdown_events: Mutex::new(Vec::new()),
    }))
}

unsafe extern "win64" fn scheduler_vector_dtor(
    this: *mut ThreadScheduler,
    flags: u32,
) -> *mut ThreadScheduler {
    if this.is_null() {
        return std::ptr::null_mut();
    }
    let events = {
        let mut g = (*this).shutdown_events.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *g)
    };
    for ev in events {
        SetEvent(ev as HANDLE);
    }
    if (flags & 1) != 0 {
        drop(Box::from_raw(this));
    }
    this
}

unsafe extern "win64" fn scheduler_id(this: *const ThreadScheduler) -> u32 {
    if this.is_null() { u32::MAX } else { (*this).id }
}

unsafe extern "win64" fn scheduler_get_num_vprocs(this: *const ThreadScheduler) -> u32 {
    if this.is_null() { u32::MAX } else { (*this).virt_proc_no }
}

unsafe extern "win64" fn scheduler_get_policy(
    this: *const ThreadScheduler,
    sret: *mut SchedulerPolicy,
) -> *mut SchedulerPolicy {
    if sret.is_null() {
        return std::ptr::null_mut();
    }
    let pol = if this.is_null() { PolicyContainer::default() } else { (*this).policy };
    let container = Box::into_raw(Box::new(pol));
    std::ptr::write_unaligned(sret, SchedulerPolicy { policy_container: container });
    sret
}

unsafe extern "win64" fn scheduler_reference(this: *mut ThreadScheduler) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn scheduler_release(this: *mut ThreadScheduler) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        scheduler_vector_dtor(this, 1);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn scheduler_register_shutdown_event(
    this: *mut ThreadScheduler,
    ev: HANDLE,
) {
    if this.is_null() || ev.is_null() {
        return;
    }
    (*this).shutdown_events.lock().unwrap_or_else(|e| e.into_inner()).push(ev as usize);
}

unsafe extern "win64" fn scheduler_attach(this: *mut ThreadScheduler) {
    if this.is_null() {
        return;
    }
    let ctx = get_current_context();
    let mut stack = (*ctx).schedulers.lock().unwrap_or_else(|e| e.into_inner());
    if stack.last().copied() == Some(this as usize) {
        drop(stack);
        throw_concrt_error("improper_scheduler_attach");
        return;
    }
    scheduler_reference(this);
    stack.push(this as usize);
}

unsafe extern "win64" fn scheduler_create_schedule_group_loc(
    _this: *mut ThreadScheduler,
    _placement: *mut c_void,
) -> *mut c_void {
    std::ptr::null_mut()
}

unsafe extern "win64" fn scheduler_create_schedule_group(
    _this: *mut ThreadScheduler,
) -> *mut c_void {
    std::ptr::null_mut()
}

struct ScheduledTaskPayload {
    proc_va: usize,
    data: usize,
    sched: usize,
}

unsafe extern "win64" fn scheduled_task_tp_cb(
    _inst: *mut c_void,
    ctx: *mut c_void,
    _work: *mut c_void,
) {
    let payload = Box::from_raw(ctx as *mut ScheduledTaskPayload);
    let sched = payload.sched as *mut ThreadScheduler;
    let cur = get_current_scheduler();
    let attached = if cur != sched {
        scheduler_attach(sched);
        true
    } else {
        false
    };
    scheduler_release(sched);
    crate::call_guest8(payload.proc_va, payload.data as u64, 0, 0, 0, 0, 0, 0, 0);
    if attached {
        current_scheduler_detach();
    }
}

unsafe extern "win64" fn scheduler_schedule_task_loc(
    this: *mut ThreadScheduler,
    proc_va: usize,
    data: *mut c_void,
    _placement: *mut c_void,
) {
    if this.is_null() || proc_va == 0 {
        return;
    }
    scheduler_reference(this);
    let payload = Box::into_raw(Box::new(ScheduledTaskPayload {
        proc_va,
        data: data as usize,
        sched: this as usize,
    }));
    let cb_addr = scheduled_task_tp_cb as *const () as usize;
    crate::register_native_va(cb_addr as u64, cb_addr);
    let work = CreateThreadpoolWork(scheduled_task_tp_cb, payload.cast(), std::ptr::null_mut());
    if work.is_null() {
        scheduler_release(this);
        drop(Box::from_raw(payload));
        throw_concrt_error("scheduler_resource_allocation_error");
        return;
    }
    SubmitThreadpoolWork(work);
    CloseThreadpoolWork(work);
}

unsafe extern "win64" fn scheduler_schedule_task(
    this: *mut ThreadScheduler,
    proc_va: usize,
    data: *mut c_void,
) {
    scheduler_schedule_task_loc(this, proc_va, data, std::ptr::null_mut());
}

unsafe extern "win64" fn scheduler_is_available_location(
    _this: *const ThreadScheduler,
    _placement: *const c_void,
) -> u8 {
    0
}

unsafe extern "win64" fn scheduler_create(policy: *const SchedulerPolicy) -> *mut ThreadScheduler {
    let pol = if !policy.is_null() {
        let p = std::ptr::read_unaligned(policy);
        if !p.policy_container.is_null() {
            *p.policy_container
        } else {
            PolicyContainer::default()
        }
    } else {
        PolicyContainer::default()
    };
    create_scheduler_from_policy(pol)
}

unsafe extern "win64" fn scheduler_reset_default_policy() {
    *default_policy_store().lock().unwrap_or_else(|e| e.into_inner()) = PolicyContainer::default();
}

unsafe extern "win64" fn scheduler_set_default_policy(policy: *const SchedulerPolicy) {
    if policy.is_null() {
        return;
    }
    let p = std::ptr::read_unaligned(policy);
    if !p.policy_container.is_null() {
        *default_policy_store().lock().unwrap_or_else(|e| e.into_inner()) = *p.policy_container;
    }
}

unsafe extern "win64" fn current_scheduler_create(policy: *const SchedulerPolicy) {
    let sched = scheduler_create(policy);
    scheduler_attach(sched);
    // Attach took a reference; transfer creation ref ownership cleanly so Detach destroys it.
    scheduler_release(sched);
}

unsafe extern "win64" fn current_scheduler_detach() {
    let Some(ctx) = try_get_current_context() else {
        throw_concrt_error("improper_scheduler_detach");
        return;
    };
    let popped = {
        let mut stack = (*ctx).schedulers.lock().unwrap_or_else(|e| e.into_inner());
        if stack.len() <= 1 {
            None
        } else {
            stack.pop()
        }
    };
    match popped {
        Some(raw) => {
            scheduler_release(raw as *mut ThreadScheduler);
        }
        None => throw_concrt_error("improper_scheduler_detach"),
    }
}

unsafe extern "win64" fn current_scheduler_get() -> *mut ThreadScheduler {
    get_current_scheduler()
}

unsafe extern "win64" fn current_scheduler_get_num_vprocs() -> u32 {
    match try_get_current_scheduler() {
        Some(s) => scheduler_get_num_vprocs(s),
        None => u32::MAX,
    }
}

unsafe extern "win64" fn current_scheduler_get_policy(
    sret: *mut SchedulerPolicy,
) -> *mut SchedulerPolicy {
    scheduler_get_policy(get_current_scheduler(), sret)
}

unsafe extern "win64" fn current_scheduler_id() -> u32 {
    match try_get_current_scheduler() {
        Some(s) => scheduler_id(s),
        None => u32::MAX,
    }
}

unsafe extern "win64" fn current_scheduler_is_available_location(placement: *const c_void) -> u8 {
    match try_get_current_scheduler() {
        Some(s) => scheduler_is_available_location(s, placement),
        None => 0,
    }
}

unsafe extern "win64" fn current_scheduler_register_shutdown_event(ev: HANDLE) {
    scheduler_register_shutdown_event(get_current_scheduler(), ev);
}

unsafe extern "win64" fn current_scheduler_schedule_task(proc_va: usize, data: *mut c_void) {
    scheduler_schedule_task(get_current_scheduler(), proc_va, data);
}

unsafe extern "win64" fn current_scheduler_schedule_task_loc(
    proc_va: usize,
    data: *mut c_void,
    placement: *mut c_void,
) {
    scheduler_schedule_task_loc(get_current_scheduler(), proc_va, data, placement);
}

unsafe extern "win64" fn current_scheduler_create_schedule_group() -> *mut c_void {
    scheduler_create_schedule_group(get_current_scheduler())
}

unsafe extern "win64" fn current_scheduler_create_schedule_group_loc(
    placement: *mut c_void,
) -> *mut c_void {
    scheduler_create_schedule_group_loc(get_current_scheduler(), placement)
}

#[repr(C)]
struct DetailsScheduler {
    scheduler: *mut ThreadScheduler,
}

unsafe extern "win64" fn details_scheduler_ctor_sched(
    this: *mut DetailsScheduler,
    sched: *mut ThreadScheduler,
) -> *mut DetailsScheduler {
    if !this.is_null() {
        std::ptr::write_unaligned(this, DetailsScheduler { scheduler: sched });
    }
    this
}

unsafe extern "win64" fn details_scheduler_ctor(
    this: *mut DetailsScheduler,
) -> *mut DetailsScheduler {
    details_scheduler_ctor_sched(this, std::ptr::null_mut())
}

unsafe extern "win64" fn details_scheduler_get(
    this: *const DetailsScheduler,
) -> *mut ThreadScheduler {
    if this.is_null() {
        std::ptr::null_mut()
    } else {
        std::ptr::read_unaligned(this).scheduler
    }
}

unsafe extern "win64" fn details_scheduler_reference(this: *mut DetailsScheduler) -> u32 {
    if this.is_null() {
        0
    } else {
        scheduler_reference(std::ptr::read_unaligned(this).scheduler)
    }
}

unsafe extern "win64" fn details_scheduler_release(this: *mut DetailsScheduler) -> u32 {
    if this.is_null() {
        0
    } else {
        scheduler_release(std::ptr::read_unaligned(this).scheduler)
    }
}

unsafe extern "win64" fn details_current_scheduler_get(
    sret: *mut DetailsScheduler,
) -> *mut DetailsScheduler {
    details_scheduler_ctor_sched(sret, get_current_scheduler())
}

unsafe extern "win64" fn details_current_scheduler_get_num_vprocs() -> u32 {
    let s = get_current_scheduler();
    scheduler_get_num_vprocs(s)
}

unsafe extern "win64" fn details_current_scheduler_id() -> u32 {
    let s = get_current_scheduler();
    scheduler_id(s)
}

// ---------------------------------------------------------------------------
// 4. Context & _Context
// ---------------------------------------------------------------------------

#[repr(C)]
struct ContextVtbl {
    get_id: unsafe extern "win64" fn(*const ExternalContext) -> u32,
    get_vproc_id: unsafe extern "win64" fn(*const ExternalContext) -> u32,
    get_sched_group_id: unsafe extern "win64" fn(*const ExternalContext) -> u32,
    unblock: unsafe extern "win64" fn(*mut ExternalContext),
    is_sync_blocked: unsafe extern "win64" fn(*const ExternalContext) -> u8,
    vector_dtor: unsafe extern "win64" fn(*mut ExternalContext, u32) -> *mut ExternalContext,
    block: unsafe extern "win64" fn(*mut ExternalContext),
    yield_fn: unsafe extern "win64" fn(*mut ExternalContext),
    spin_yield: unsafe extern "win64" fn(*mut ExternalContext),
    oversubscribe: unsafe extern "win64" fn(*mut ExternalContext, u8),
    alloc: unsafe extern "win64" fn(*mut ExternalContext, usize) -> *mut c_void,
    free: unsafe extern "win64" fn(*mut ExternalContext, *mut c_void),
    enter_crit_region: unsafe extern "win64" fn(*mut ExternalContext) -> i32,
    enter_hyper_crit_region: unsafe extern "win64" fn(*mut ExternalContext) -> i32,
    exit_crit_region: unsafe extern "win64" fn(*mut ExternalContext) -> i32,
    exit_hyper_crit_region: unsafe extern "win64" fn(*mut ExternalContext) -> i32,
    get_crit_region_type: unsafe extern "win64" fn(*const ExternalContext) -> i32,
    get_context_kind: unsafe extern "win64" fn(*const ExternalContext) -> i32,
}

#[repr(C)]
pub struct ExternalContext {
    vtbl: *const ContextVtbl,
    id: u32,
    oversubscribe_depth: AtomicI32,
    crit_region_depth: AtomicI32,
    block_state: Mutex<i32>,
    block_cv: Condvar,
    schedulers: Mutex<Vec<usize>>,
}

static EXTERNAL_CONTEXT_VTBL: ContextVtbl = ContextVtbl {
    get_id: ext_ctx_get_id,
    get_vproc_id: ext_ctx_get_vproc_id,
    get_sched_group_id: ext_ctx_get_sched_group_id,
    unblock: ext_ctx_unblock,
    is_sync_blocked: ext_ctx_is_sync_blocked,
    vector_dtor: ext_ctx_vector_dtor,
    block: ext_ctx_block,
    yield_fn: ext_ctx_yield,
    spin_yield: ext_ctx_spin_yield,
    oversubscribe: ext_ctx_oversubscribe,
    alloc: ext_ctx_alloc,
    free: ext_ctx_free,
    enter_crit_region: ext_ctx_enter_crit_region,
    enter_hyper_crit_region: ext_ctx_enter_crit_region,
    exit_crit_region: ext_ctx_exit_crit_region,
    exit_hyper_crit_region: ext_ctx_exit_crit_region,
    get_crit_region_type: ext_ctx_get_crit_region_type,
    get_context_kind: ext_ctx_get_context_kind,
};

struct ThreadContextSlot {
    ptr: *mut ExternalContext,
}

impl Drop for ThreadContextSlot {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                let scheds = {
                    let mut g = (*self.ptr).schedulers.lock().unwrap_or_else(|e| e.into_inner());
                    std::mem::take(&mut *g)
                };
                for raw in scheds {
                    scheduler_release(raw as *mut ThreadScheduler);
                }
                drop(Box::from_raw(self.ptr));
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

thread_local! {
    static TLS_CONTEXT: RefCell<ThreadContextSlot> = const { RefCell::new(ThreadContextSlot { ptr: std::ptr::null_mut() }) };
}

fn try_get_current_context() -> Option<*mut ExternalContext> {
    TLS_CONTEXT.with(|slot| {
        let p = slot.borrow().ptr;
        if p.is_null() { None } else { Some(p) }
    })
}

unsafe fn get_current_context() -> *mut ExternalContext {
    if let Some(p) = try_get_current_context() {
        return p;
    }
    crate::com::register_vtbl_struct(&EXTERNAL_CONTEXT_VTBL);
    let def_sched = default_scheduler_ptr();
    scheduler_reference(def_sched);
    let ctx = Box::into_raw(Box::new(ExternalContext {
        vtbl: &EXTERNAL_CONTEXT_VTBL,
        id: NEXT_CONTEXT_ID.fetch_add(1, Ordering::Relaxed),
        oversubscribe_depth: AtomicI32::new(0),
        crit_region_depth: AtomicI32::new(0),
        block_state: Mutex::new(0),
        block_cv: Condvar::new(),
        schedulers: Mutex::new(vec![def_sched as usize]),
    }));
    TLS_CONTEXT.with(|slot| {
        slot.borrow_mut().ptr = ctx;
    });
    ctx
}

unsafe fn try_get_current_scheduler() -> Option<*mut ThreadScheduler> {
    let ctx = try_get_current_context()?;
    let stack = (*ctx).schedulers.lock().unwrap_or_else(|e| e.into_inner());
    stack.last().copied().map(|p| p as *mut ThreadScheduler)
}

unsafe fn get_current_scheduler() -> *mut ThreadScheduler {
    let ctx = get_current_context();
    let stack = (*ctx).schedulers.lock().unwrap_or_else(|e| e.into_inner());
    stack
        .last()
        .copied()
        .map(|p| p as *mut ThreadScheduler)
        .unwrap_or_else(default_scheduler_ptr)
}

unsafe extern "win64" fn ext_ctx_get_id(this: *const ExternalContext) -> u32 {
    if this.is_null() { u32::MAX } else { (*this).id }
}

unsafe extern "win64" fn ext_ctx_get_vproc_id(_this: *const ExternalContext) -> u32 {
    u32::MAX
}

unsafe extern "win64" fn ext_ctx_get_sched_group_id(_this: *const ExternalContext) -> u32 {
    u32::MAX
}

unsafe extern "win64" fn ext_ctx_block(this: *mut ExternalContext) {
    if this.is_null() {
        return;
    }
    let mut credits = (*this).block_state.lock().unwrap_or_else(|e| e.into_inner());
    *credits -= 1;
    while *credits < 0 {
        credits = (*this).block_cv.wait(credits).unwrap_or_else(|e| e.into_inner());
    }
}

unsafe extern "win64" fn ext_ctx_unblock(this: *mut ExternalContext) {
    if this.is_null() {
        return;
    }
    let mut credits = (*this).block_state.lock().unwrap_or_else(|e| e.into_inner());
    *credits += 1;
    (*this).block_cv.notify_all();
}

unsafe extern "win64" fn ext_ctx_is_sync_blocked(this: *const ExternalContext) -> u8 {
    if this.is_null() {
        return 0;
    }
    let credits = *(*this).block_state.lock().unwrap_or_else(|e| e.into_inner());
    u8::from(credits < 0)
}

unsafe extern "win64" fn ext_ctx_vector_dtor(
    this: *mut ExternalContext,
    _flags: u32,
) -> *mut ExternalContext {
    this
}

unsafe extern "win64" fn ext_ctx_yield(_this: *mut ExternalContext) {
    std::thread::yield_now();
}

unsafe extern "win64" fn ext_ctx_spin_yield(_this: *mut ExternalContext) {
    std::hint::spin_loop();
}

unsafe extern "win64" fn ext_ctx_oversubscribe(this: *mut ExternalContext, begin: u8) {
    if this.is_null() {
        return;
    }
    if begin != 0 {
        (*this).oversubscribe_depth.fetch_add(1, Ordering::Relaxed);
    } else {
        (*this).oversubscribe_depth.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn ext_ctx_alloc(_this: *mut ExternalContext, size: usize) -> *mut c_void {
    concrt_alloc(size)
}

unsafe extern "win64" fn ext_ctx_free(_this: *mut ExternalContext, mem: *mut c_void) {
    concrt_free(mem)
}

unsafe extern "win64" fn ext_ctx_enter_crit_region(this: *mut ExternalContext) -> i32 {
    if this.is_null() { 0 } else { (*this).crit_region_depth.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "win64" fn ext_ctx_exit_crit_region(this: *mut ExternalContext) -> i32 {
    if this.is_null() { 0 } else { (*this).crit_region_depth.fetch_sub(1, Ordering::Relaxed) - 1 }
}

unsafe extern "win64" fn ext_ctx_get_crit_region_type(this: *const ExternalContext) -> i32 {
    if this.is_null() {
        0
    } else {
        i32::from((*this).crit_region_depth.load(Ordering::Relaxed) > 0)
    }
}

unsafe extern "win64" fn ext_ctx_get_context_kind(_this: *const ExternalContext) -> i32 {
    0 // ExternalContext
}

unsafe extern "win64" fn context_current_context() -> *mut ExternalContext {
    get_current_context()
}

#[repr(C)]
pub struct DetailsContext {
    pub ctx: *mut ExternalContext,
}

/// `?_CurrentContext@_Context@details@Concurrency@@SA?AV123@XZ` (MSVC x64 hidden sret in rcx).
unsafe extern "win64" fn details_context_current_context(
    sret: *mut DetailsContext,
) -> *mut DetailsContext {
    let ctx = get_current_context();
    if !sret.is_null() {
        std::ptr::write_unaligned(sret, DetailsContext { ctx });
    }
    sret
}

unsafe extern "win64" fn context_id() -> u32 {
    match try_get_current_context() {
        Some(c) => (*c).id,
        None => u32::MAX,
    }
}

unsafe extern "win64" fn concrt_get_execution_context_id() -> u32 {
    (*get_current_context()).id
}

unsafe extern "win64" fn concrt_get_scheduler_id() -> u32 {
    scheduler_id(get_current_scheduler())
}

unsafe extern "win64" fn context_schedule_group_id() -> u32 {
    u32::MAX
}

unsafe extern "win64" fn context_virtual_processor_id() -> u32 {
    u32::MAX
}

unsafe extern "win64" fn context_yield() {
    std::thread::yield_now();
}

unsafe extern "win64" fn context_spin_yield() {
    std::hint::spin_loop();
}

unsafe extern "win64" fn context_block() {
    ext_ctx_block(get_current_context());
}

unsafe extern "win64" fn context_oversubscribe(begin: u8) {
    ext_ctx_oversubscribe(get_current_context(), begin);
}

unsafe extern "win64" fn context_is_canceling() -> u8 {
    0
}

unsafe extern "win64" fn details_context_is_sync_blocked(this: *const DetailsContext) -> u8 {
    if this.is_null() {
        return 0;
    }
    ext_ctx_is_sync_blocked(std::ptr::read_unaligned(this).ctx)
}

// ---------------------------------------------------------------------------
// 5. Synchronization primitives: critical_section, event, reader_writer_lock,
//    _Condition_variable, _NonReentrantPPLLock, _ReentrantPPLLock,
//    _ReentrantBlockingLock, _ReaderWriterLock
// ---------------------------------------------------------------------------

/// Inline state inside MSVC x64 `Concurrency::critical_section` (24 bytes <= 56B MSVC size).
#[repr(C)]
pub struct ConcrtCriticalSection {
    srw: usize,
    cv: usize,
    owner_tid: u32,
    locked: u32,
}
const _: () = assert!(std::mem::size_of::<ConcrtCriticalSection>() <= 56);

unsafe extern "win64" fn critical_section_ctor(
    this: *mut ConcrtCriticalSection,
) -> *mut ConcrtCriticalSection {
    if !this.is_null() {
        std::ptr::write_unaligned(
            this,
            ConcrtCriticalSection { srw: 0, cv: 0, owner_tid: 0, locked: 0 },
        );
        InitializeSRWLock(std::ptr::addr_of_mut!((*this).srw).cast());
        InitializeConditionVariable(std::ptr::addr_of_mut!((*this).cv).cast());
    }
    this
}

unsafe extern "win64" fn critical_section_dtor(_this: *mut ConcrtCriticalSection) {}

unsafe extern "win64" fn critical_section_lock(this: *mut ConcrtCriticalSection) {
    if this.is_null() {
        return;
    }
    let tid = GetCurrentThreadId();
    let srw = std::ptr::addr_of_mut!((*this).srw).cast();
    let cv = std::ptr::addr_of_mut!((*this).cv).cast();
    let locked_ptr = std::ptr::addr_of_mut!((*this).locked);
    let owner_ptr = std::ptr::addr_of_mut!((*this).owner_tid);
    AcquireSRWLockExclusive(srw);
    if std::ptr::read_unaligned(locked_ptr) != 0 && std::ptr::read_unaligned(owner_ptr) == tid {
        ReleaseSRWLockExclusive(srw);
        throw_concrt_error("improper_lock: critical_section already locked by thread");
        return;
    }
    while std::ptr::read_unaligned(locked_ptr) != 0 {
        SleepConditionVariableSRW(cv, srw, INFINITE, 0);
    }
    std::ptr::write_unaligned(locked_ptr, 1);
    std::ptr::write_unaligned(owner_ptr, tid);
    ReleaseSRWLockExclusive(srw);
}

unsafe extern "win64" fn critical_section_try_lock(this: *mut ConcrtCriticalSection) -> u8 {
    if this.is_null() {
        return 0;
    }
    let tid = GetCurrentThreadId();
    let srw = std::ptr::addr_of_mut!((*this).srw).cast();
    let locked_ptr = std::ptr::addr_of_mut!((*this).locked);
    let owner_ptr = std::ptr::addr_of_mut!((*this).owner_tid);
    AcquireSRWLockExclusive(srw);
    let acquired = if std::ptr::read_unaligned(locked_ptr) == 0 {
        std::ptr::write_unaligned(locked_ptr, 1);
        std::ptr::write_unaligned(owner_ptr, tid);
        1
    } else {
        0
    };
    ReleaseSRWLockExclusive(srw);
    acquired
}

unsafe extern "win64" fn critical_section_try_lock_for(
    this: *mut ConcrtCriticalSection,
    timeout_ms: u32,
) -> u8 {
    if this.is_null() {
        return 0;
    }
    if timeout_ms == 0 {
        return critical_section_try_lock(this);
    }
    let tid = GetCurrentThreadId();
    let srw = std::ptr::addr_of_mut!((*this).srw).cast();
    let cv = std::ptr::addr_of_mut!((*this).cv).cast();
    let locked_ptr = std::ptr::addr_of_mut!((*this).locked);
    let owner_ptr = std::ptr::addr_of_mut!((*this).owner_tid);
    let start = Instant::now();
    AcquireSRWLockExclusive(srw);
    if std::ptr::read_unaligned(locked_ptr) != 0 && std::ptr::read_unaligned(owner_ptr) == tid {
        ReleaseSRWLockExclusive(srw);
        throw_concrt_error("improper_lock: critical_section already locked by thread");
        return 0;
    }
    while std::ptr::read_unaligned(locked_ptr) != 0 {
        let rem = if timeout_ms == COOPERATIVE_TIMEOUT_INFINITE {
            INFINITE
        } else {
            let elapsed = start.elapsed().as_millis();
            if elapsed >= timeout_ms as u128 {
                ReleaseSRWLockExclusive(srw);
                return 0;
            }
            (timeout_ms as u128 - elapsed) as u32
        };
        let ok = SleepConditionVariableSRW(cv, srw, rem, 0);
        if ok == FALSE && std::ptr::read_unaligned(locked_ptr) != 0 {
            ReleaseSRWLockExclusive(srw);
            return 0;
        }
    }
    std::ptr::write_unaligned(locked_ptr, 1);
    std::ptr::write_unaligned(owner_ptr, tid);
    ReleaseSRWLockExclusive(srw);
    1
}

unsafe extern "win64" fn critical_section_unlock(this: *mut ConcrtCriticalSection) {
    if this.is_null() {
        return;
    }
    let srw = std::ptr::addr_of_mut!((*this).srw).cast();
    let cv = std::ptr::addr_of_mut!((*this).cv).cast();
    let locked_ptr = std::ptr::addr_of_mut!((*this).locked);
    let owner_ptr = std::ptr::addr_of_mut!((*this).owner_tid);
    AcquireSRWLockExclusive(srw);
    std::ptr::write_unaligned(locked_ptr, 0);
    std::ptr::write_unaligned(owner_ptr, 0);
    WakeConditionVariable(cv);
    ReleaseSRWLockExclusive(srw);
}

unsafe extern "win64" fn critical_section_native_handle(
    this: *mut ConcrtCriticalSection,
) -> *mut ConcrtCriticalSection {
    this
}

#[repr(C)]
pub struct CsScopedLock {
    cs: *mut ConcrtCriticalSection,
}

unsafe extern "win64" fn cs_scoped_lock_ctor(
    this: *mut CsScopedLock,
    cs: *mut ConcrtCriticalSection,
) -> *mut CsScopedLock {
    if !this.is_null() {
        std::ptr::write_unaligned(this, CsScopedLock { cs });
        critical_section_lock(cs);
    }
    this
}

unsafe extern "win64" fn cs_scoped_lock_dtor(this: *mut CsScopedLock) {
    if !this.is_null() {
        let cs = std::ptr::read_unaligned(this).cs;
        critical_section_unlock(cs);
    }
}

// `_NonReentrantPPLLock` wraps `critical_section`.
unsafe extern "win64" fn nonreentrant_ppl_lock_acquire(
    this: *mut ConcrtCriticalSection,
    _wait_node: *mut c_void,
) {
    critical_section_lock(this);
}

// `_ReentrantPPLLock` wraps `critical_section` plus `(count, owner)` right after it.
#[repr(C)]
pub struct ReentrantPplLock {
    cs: ConcrtCriticalSection,
    count: u32,
    owner: u32,
}

unsafe extern "win64" fn reentrant_ppl_lock_ctor(
    this: *mut ReentrantPplLock,
) -> *mut ReentrantPplLock {
    if !this.is_null() {
        critical_section_ctor(std::ptr::addr_of_mut!((*this).cs));
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*this).count), 0);
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*this).owner), 0);
    }
    this
}

unsafe extern "win64" fn reentrant_ppl_lock_acquire(
    this: *mut ReentrantPplLock,
    _wait_node: *mut c_void,
) {
    if this.is_null() {
        return;
    }
    let tid = GetCurrentThreadId();
    let srw = std::ptr::addr_of_mut!((*this).cs.srw).cast();
    let cv = std::ptr::addr_of_mut!((*this).cs.cv).cast();
    let locked_ptr = std::ptr::addr_of_mut!((*this).cs.locked);
    let cs_owner_ptr = std::ptr::addr_of_mut!((*this).cs.owner_tid);
    let count_ptr = std::ptr::addr_of_mut!((*this).count);
    let owner_ptr = std::ptr::addr_of_mut!((*this).owner);

    // Synchronize all reads/writes of `owner`, `count`, and `cs.locked` under `cs.srw`
    // using unaligned pointer operations so both data races and unaligned guest pointers are safe.
    AcquireSRWLockExclusive(srw);
    if std::ptr::read_unaligned(locked_ptr) != 0 && std::ptr::read_unaligned(owner_ptr) == tid {
        let next = std::ptr::read_unaligned(count_ptr).saturating_add(1);
        std::ptr::write_unaligned(count_ptr, next);
        ReleaseSRWLockExclusive(srw);
        return;
    }
    while std::ptr::read_unaligned(locked_ptr) != 0 {
        SleepConditionVariableSRW(cv, srw, INFINITE, 0);
    }
    std::ptr::write_unaligned(locked_ptr, 1);
    std::ptr::write_unaligned(cs_owner_ptr, tid);
    std::ptr::write_unaligned(owner_ptr, tid);
    std::ptr::write_unaligned(count_ptr, 1);
    ReleaseSRWLockExclusive(srw);
}

unsafe extern "win64" fn reentrant_ppl_lock_release(this: *mut ReentrantPplLock) {
    if this.is_null() {
        return;
    }
    let srw = std::ptr::addr_of_mut!((*this).cs.srw).cast();
    let cv = std::ptr::addr_of_mut!((*this).cs.cv).cast();
    let locked_ptr = std::ptr::addr_of_mut!((*this).cs.locked);
    let cs_owner_ptr = std::ptr::addr_of_mut!((*this).cs.owner_tid);
    let count_ptr = std::ptr::addr_of_mut!((*this).count);
    let owner_ptr = std::ptr::addr_of_mut!((*this).owner);

    AcquireSRWLockExclusive(srw);
    let cur = std::ptr::read_unaligned(count_ptr);
    if cur > 1 {
        std::ptr::write_unaligned(count_ptr, cur - 1);
        ReleaseSRWLockExclusive(srw);
        return;
    }
    std::ptr::write_unaligned(count_ptr, 0);
    std::ptr::write_unaligned(owner_ptr, 0);
    std::ptr::write_unaligned(locked_ptr, 0);
    std::ptr::write_unaligned(cs_owner_ptr, 0);
    WakeConditionVariable(cv);
    ReleaseSRWLockExclusive(srw);
}

#[repr(C)]
struct ReentrantPplScopedLock {
    lock: *mut ReentrantPplLock,
}

unsafe extern "win64" fn reentrant_ppl_scoped_lock_ctor(
    this: *mut ReentrantPplScopedLock,
    lock: *mut ReentrantPplLock,
) -> *mut ReentrantPplScopedLock {
    if !this.is_null() {
        std::ptr::write_unaligned(this, ReentrantPplScopedLock { lock });
        reentrant_ppl_lock_acquire(lock, std::ptr::null_mut());
    }
    this
}

unsafe extern "win64" fn reentrant_ppl_scoped_lock_dtor(this: *mut ReentrantPplScopedLock) {
    if !this.is_null() {
        let lock = std::ptr::read_unaligned(this).lock;
        reentrant_ppl_lock_release(lock);
    }
}

// `_ReentrantBlockingLock` / `_NonReentrantBlockingLock` wrap Win32 `CRITICAL_SECTION`.
unsafe extern "win64" fn blocking_lock_ctor(this: *mut CriticalSection) -> *mut CriticalSection {
    if !this.is_null() {
        InitializeCriticalSection(this);
    }
    this
}

unsafe extern "win64" fn blocking_lock_dtor(this: *mut CriticalSection) {
    if !this.is_null() {
        DeleteCriticalSection(this);
    }
}

unsafe extern "win64" fn blocking_lock_acquire(this: *mut CriticalSection) {
    if !this.is_null() {
        EnterCriticalSection(this);
    }
}

unsafe extern "win64" fn blocking_lock_release(this: *mut CriticalSection) {
    if !this.is_null() {
        LeaveCriticalSection(this);
    }
}

unsafe extern "win64" fn blocking_lock_try_acquire(this: *mut CriticalSection) -> u8 {
    if this.is_null() { 0 } else { u8::from(TryEnterCriticalSection(this) != 0) }
}

/// `Concurrency::event` backed by a real Win32 manual-reset event handle.
#[repr(C)]
pub struct ConcrtEvent {
    handle: HANDLE,
}

unsafe extern "win64" fn event_ctor(this: *mut ConcrtEvent) -> *mut ConcrtEvent {
    if !this.is_null() {
        let h = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
        std::ptr::write_unaligned(this, ConcrtEvent { handle: h });
    }
    this
}

unsafe extern "win64" fn event_dtor(this: *mut ConcrtEvent) {
    if !this.is_null() {
        let h = std::ptr::read_unaligned(this).handle;
        if !h.is_null() {
            CloseHandle(h);
            std::ptr::write_unaligned(this, ConcrtEvent { handle: std::ptr::null_mut() });
        }
    }
}

unsafe extern "win64" fn event_set(this: *mut ConcrtEvent) {
    if !this.is_null() {
        let h = std::ptr::read_unaligned(this).handle;
        if !h.is_null() {
            SetEvent(h);
        }
    }
}

unsafe extern "win64" fn event_reset(this: *mut ConcrtEvent) {
    if !this.is_null() {
        let h = std::ptr::read_unaligned(this).handle;
        if !h.is_null() {
            ResetEvent(h);
        }
    }
}

unsafe extern "win64" fn event_wait(this: *mut ConcrtEvent, timeout: u32) -> usize {
    if this.is_null() {
        return COOPERATIVE_WAIT_TIMEOUT;
    }
    let h = std::ptr::read_unaligned(this).handle;
    if h.is_null() {
        return COOPERATIVE_WAIT_TIMEOUT;
    }
    let r = WaitForSingleObjectEx(h, timeout, FALSE);
    if r == WAIT_OBJECT_0 { 0 } else { COOPERATIVE_WAIT_TIMEOUT }
}

unsafe extern "win64" fn event_wait_for_multiple(
    events: *const *mut ConcrtEvent,
    count: usize,
    wait_all: u8,
    timeout: u32,
) -> usize {
    if count == 0 {
        return 0;
    }
    if events.is_null() {
        return COOPERATIVE_WAIT_TIMEOUT;
    }
    let mut handles = Vec::with_capacity(count);
    for i in 0..count {
        let ev = std::ptr::read_unaligned(events.add(i));
        if ev.is_null() {
            return COOPERATIVE_WAIT_TIMEOUT;
        }
        handles.push(std::ptr::read_unaligned(ev).handle);
    }
    let r = WaitForMultipleObjectsEx(
        handles.len() as u32,
        handles.as_ptr(),
        BOOL::from(wait_all != 0),
        timeout,
        FALSE,
    );
    if r >= WAIT_OBJECT_0 && (r - WAIT_OBJECT_0) < handles.len() as u32 {
        (r - WAIT_OBJECT_0) as usize
    } else {
        COOPERATIVE_WAIT_TIMEOUT
    }
}

/// `Concurrency::reader_writer_lock` backed by `SRWLOCK` + out-of-band writer TID tracking
/// (16 bytes <= 56B MSVC size; avoids unaligned `&AtomicU32` on guest memory).
#[repr(C)]
pub struct ConcrtReaderWriterLock {
    srw: usize,
    _reserved: [u32; 2],
}
const _: () = assert!(std::mem::size_of::<ConcrtReaderWriterLock>() <= 56);

fn rwl_writers() -> &'static Mutex<HashMap<usize, u32>> {
    static MAP: OnceLock<Mutex<HashMap<usize, u32>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn rwl_current_writer(lock: *const ConcrtReaderWriterLock) -> u32 {
    rwl_writers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(lock as usize))
        .copied()
        .unwrap_or(0)
}

fn rwl_set_writer(lock: *const ConcrtReaderWriterLock, tid: u32) {
    let mut map = rwl_writers().lock().unwrap_or_else(|e| e.into_inner());
    if tid == 0 {
        map.remove(&(lock as usize));
    } else {
        map.insert(lock as usize, tid);
    }
}

unsafe extern "win64" fn rwl_ctor(
    this: *mut ConcrtReaderWriterLock,
) -> *mut ConcrtReaderWriterLock {
    if !this.is_null() {
        std::ptr::write_bytes(this as *mut u8, 0, std::mem::size_of::<ConcrtReaderWriterLock>());
        rwl_set_writer(this, 0);
        InitializeSRWLock(std::ptr::addr_of_mut!((*this).srw).cast());
    }
    this
}

unsafe extern "win64" fn rwl_dtor(this: *mut ConcrtReaderWriterLock) {
    if !this.is_null() {
        rwl_set_writer(this, 0);
    }
}

unsafe extern "win64" fn rwl_lock(this: *mut ConcrtReaderWriterLock) {
    if this.is_null() {
        return;
    }
    let tid = GetCurrentThreadId();
    if rwl_current_writer(this) == tid {
        throw_concrt_error("improper_lock: reader_writer_lock already locked by writer");
        return;
    }
    AcquireSRWLockExclusive(std::ptr::addr_of_mut!((*this).srw).cast());
    rwl_set_writer(this, tid);
}

unsafe extern "win64" fn rwl_lock_read(this: *mut ConcrtReaderWriterLock) {
    if this.is_null() {
        return;
    }
    let tid = GetCurrentThreadId();
    if rwl_current_writer(this) == tid {
        throw_concrt_error("improper_lock: reader_writer_lock already locked as writer");
        return;
    }
    AcquireSRWLockShared(std::ptr::addr_of_mut!((*this).srw).cast());
}

unsafe extern "win64" fn rwl_try_lock(this: *mut ConcrtReaderWriterLock) -> u8 {
    if this.is_null() {
        return 0;
    }
    let tid = GetCurrentThreadId();
    if rwl_current_writer(this) == tid {
        return 0;
    }
    if TryAcquireSRWLockExclusive(std::ptr::addr_of_mut!((*this).srw).cast()) != 0 {
        rwl_set_writer(this, tid);
        1
    } else {
        0
    }
}

unsafe extern "win64" fn rwl_try_lock_read(this: *mut ConcrtReaderWriterLock) -> u8 {
    if this.is_null() {
        return 0;
    }
    let tid = GetCurrentThreadId();
    if rwl_current_writer(this) == tid {
        return 0;
    }
    u8::from(TryAcquireSRWLockShared(std::ptr::addr_of_mut!((*this).srw).cast()) != 0)
}

unsafe extern "win64" fn rwl_unlock(this: *mut ConcrtReaderWriterLock) {
    if this.is_null() {
        return;
    }
    let tid = GetCurrentThreadId();
    if rwl_current_writer(this) == tid {
        rwl_set_writer(this, 0);
        ReleaseSRWLockExclusive(std::ptr::addr_of_mut!((*this).srw).cast());
    } else {
        ReleaseSRWLockShared(std::ptr::addr_of_mut!((*this).srw).cast());
    }
}

#[repr(C)]
pub struct RwlScopedLock {
    lock: *mut ConcrtReaderWriterLock,
}

unsafe extern "win64" fn rwl_scoped_lock_ctor(
    this: *mut RwlScopedLock,
    lock: *mut ConcrtReaderWriterLock,
) -> *mut RwlScopedLock {
    if !this.is_null() {
        std::ptr::write_unaligned(this, RwlScopedLock { lock });
        rwl_lock(lock);
    }
    this
}

unsafe extern "win64" fn rwl_scoped_lock_read_ctor(
    this: *mut RwlScopedLock,
    lock: *mut ConcrtReaderWriterLock,
) -> *mut RwlScopedLock {
    if !this.is_null() {
        std::ptr::write_unaligned(this, RwlScopedLock { lock });
        rwl_lock_read(lock);
    }
    this
}

unsafe extern "win64" fn rwl_scoped_lock_dtor(this: *mut RwlScopedLock) {
    if !this.is_null() {
        rwl_unlock(std::ptr::read_unaligned(this).lock);
    }
}

/// `Concurrency::details::_ReaderWriterLock` (8-byte state/count).
#[repr(C)]
struct DetailsReaderWriterLock {
    state: i32,
    count: i32,
}

unsafe extern "win64" fn details_rwl_ctor(
    this: *mut DetailsReaderWriterLock,
) -> *mut DetailsReaderWriterLock {
    if !this.is_null() {
        std::ptr::write_unaligned(this, DetailsReaderWriterLock { state: 0, count: 0 });
    }
    this
}

/// `Concurrency::details::_Condition_variable` (16 bytes <= 72B MSVC size).
#[repr(C)]
pub struct ConcrtConditionVariable {
    srw: usize,
    cv: usize,
}

unsafe extern "win64" fn condvar_ctor(
    this: *mut ConcrtConditionVariable,
) -> *mut ConcrtConditionVariable {
    if !this.is_null() {
        std::ptr::write_unaligned(this, ConcrtConditionVariable { srw: 0, cv: 0 });
        InitializeSRWLock(std::ptr::addr_of_mut!((*this).srw).cast());
        InitializeConditionVariable(std::ptr::addr_of_mut!((*this).cv).cast());
    }
    this
}

unsafe extern "win64" fn condvar_dtor(_this: *mut ConcrtConditionVariable) {}

unsafe extern "win64" fn condvar_wait_for(
    this: *mut ConcrtConditionVariable,
    cs: *mut ConcrtCriticalSection,
    timeout: u32,
) -> u8 {
    if this.is_null() || cs.is_null() {
        return 0;
    }
    let srw = std::ptr::addr_of_mut!((*this).srw).cast();
    let cv = std::ptr::addr_of_mut!((*this).cv).cast();
    AcquireSRWLockExclusive(srw);
    critical_section_unlock(cs);
    let ok = SleepConditionVariableSRW(cv, srw, timeout, 0);
    ReleaseSRWLockExclusive(srw);
    critical_section_lock(cs);
    u8::from(ok != FALSE)
}

unsafe extern "win64" fn condvar_wait(
    this: *mut ConcrtConditionVariable,
    cs: *mut ConcrtCriticalSection,
) {
    let _ = condvar_wait_for(this, cs, INFINITE);
}

unsafe extern "win64" fn condvar_notify_one(this: *mut ConcrtConditionVariable) {
    if this.is_null() {
        return;
    }
    let srw = std::ptr::addr_of_mut!((*this).srw).cast();
    let cv = std::ptr::addr_of_mut!((*this).cv).cast();
    AcquireSRWLockExclusive(srw);
    WakeConditionVariable(cv);
    ReleaseSRWLockExclusive(srw);
}

unsafe extern "win64" fn condvar_notify_all(this: *mut ConcrtConditionVariable) {
    if this.is_null() {
        return;
    }
    let srw = std::ptr::addr_of_mut!((*this).srw).cast();
    let cv = std::ptr::addr_of_mut!((*this).cv).cast();
    AcquireSRWLockExclusive(srw);
    WakeAllConditionVariable(cv);
    ReleaseSRWLockExclusive(srw);
}

// ---------------------------------------------------------------------------
// 6. _SpinWait<0/1>, _Runtime_object, _Timer, exception ctors
// ---------------------------------------------------------------------------

#[repr(C)]
struct SpinWait {
    spin: u32,
    yield_enabled: u32,
    state: u32,
    yield_func: usize,
}

const SPINWAIT_INIT: u32 = 0;
const SPINWAIT_SPIN: u32 = 1;
const SPINWAIT_YIELD: u32 = 2;
const SPINWAIT_DONE: u32 = 3;

unsafe extern "win64" fn spin_wait_ctor_yield(this: *mut SpinWait, yf: usize) -> *mut SpinWait {
    if !this.is_null() {
        std::ptr::write_unaligned(
            this,
            SpinWait { spin: 0, yield_enabled: 1, state: SPINWAIT_INIT, yield_func: yf },
        );
    }
    this
}

unsafe extern "win64" fn spin_wait_ctor(this: *mut SpinWait, yf: usize) -> *mut SpinWait {
    if !this.is_null() {
        std::ptr::write_unaligned(
            this,
            SpinWait { spin: 0, yield_enabled: 0, state: SPINWAIT_INIT, yield_func: yf },
        );
    }
    this
}

unsafe extern "win64" fn spin_wait_default_ctor_yield(this: *mut SpinWait) -> *mut SpinWait {
    let yf = context_yield as *const () as usize;
    crate::register_native_va(yf as u64, yf);
    spin_wait_ctor_yield(this, yf)
}

unsafe extern "win64" fn spin_wait_default_ctor(this: *mut SpinWait) -> *mut SpinWait {
    let yf = context_yield as *const () as usize;
    crate::register_native_va(yf as u64, yf);
    spin_wait_ctor(this, yf)
}

unsafe extern "win64" fn spin_wait_do_yield(this: *mut SpinWait) {
    if this.is_null() {
        return;
    }
    let sw = std::ptr::read_unaligned(this);
    if sw.yield_enabled != 0 && sw.yield_func != 0 {
        crate::call_guest8(sw.yield_func, 0, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe extern "win64" fn spin_wait_number_of_spins(_this: *mut SpinWait) -> u32 {
    1
}

unsafe extern "win64" fn spin_wait_set_spin_count(this: *mut SpinWait, spin: u32) {
    if this.is_null() {
        return;
    }
    let mut sw = std::ptr::read_unaligned(this);
    sw.spin = spin;
    sw.state = if spin != 0 { SPINWAIT_SPIN } else { SPINWAIT_YIELD };
    std::ptr::write_unaligned(this, sw);
}

unsafe extern "win64" fn spin_wait_reset(this: *mut SpinWait) {
    spin_wait_set_spin_count(this, concrt_spin_count_value());
}

unsafe extern "win64" fn spin_wait_should_spin_again(this: *mut SpinWait) -> u8 {
    if this.is_null() {
        return 0;
    }
    let mut sw = std::ptr::read_unaligned(this);
    sw.spin = sw.spin.wrapping_sub(1);
    let rem = sw.spin;
    std::ptr::write_unaligned(this, sw);
    u8::from(rem > 0)
}

unsafe extern "win64" fn spin_wait_spin_once(this: *mut SpinWait) -> u8 {
    if this.is_null() {
        return 0;
    }
    let mut sw = std::ptr::read_unaligned(this);
    match sw.state {
        SPINWAIT_INIT => {
            sw.spin = concrt_spin_count_value();
            sw.state = if sw.spin != 0 { SPINWAIT_SPIN } else { SPINWAIT_YIELD };
            std::ptr::write_unaligned(this, sw);
            1
        }
        SPINWAIT_SPIN => {
            std::hint::spin_loop();
            sw.spin = sw.spin.saturating_sub(1);
            if sw.spin == 0 {
                sw.state = SPINWAIT_YIELD;
            }
            std::ptr::write_unaligned(this, sw);
            1
        }
        SPINWAIT_YIELD => {
            sw.state = SPINWAIT_DONE;
            std::ptr::write_unaligned(this, sw);
            spin_wait_do_yield(this);
            1
        }
        _ => {
            std::thread::yield_now();
            0
        }
    }
}

#[repr(C)]
struct RuntimeObjectVtbl {
    get_id: unsafe extern "win64" fn(*const RuntimeObject) -> i32,
}

#[repr(C)]
struct RuntimeObject {
    vtbl: *const RuntimeObjectVtbl,
    id: i32,
}

static RUNTIME_OBJECT_VTBL: RuntimeObjectVtbl = RuntimeObjectVtbl { get_id: runtime_object_get_id };

unsafe extern "win64" fn runtime_object_get_id(this: *const RuntimeObject) -> i32 {
    if this.is_null() { 0 } else { std::ptr::read_unaligned(this).id }
}

unsafe extern "win64" fn runtime_object_ctor_id(
    this: *mut RuntimeObject,
    id: i32,
) -> *mut RuntimeObject {
    crate::com::register_vtbl_struct(&RUNTIME_OBJECT_VTBL);
    if !this.is_null() {
        std::ptr::write_unaligned(this, RuntimeObject { vtbl: &RUNTIME_OBJECT_VTBL, id });
    }
    this
}

unsafe extern "win64" fn runtime_object_ctor(this: *mut RuntimeObject) -> *mut RuntimeObject {
    let id = NEXT_RUNTIME_OBJECT_ID.fetch_add(2, Ordering::Relaxed);
    runtime_object_ctor_id(this, id)
}

/// `Concurrency::details::_Timer` layout matches Wine 11.23 `concrt140/tests/concrt140.c`.
#[repr(C)]
pub struct ConcrtTimer {
    pub vtbl: *const usize,
    pub timer: *mut TpTimer,
    pub elapse: u32,
    pub repeat: u8,
}

#[repr(C)]
struct TimerVtbl {
    dtor: unsafe extern "win64" fn(*mut ConcrtTimer, u32) -> *mut ConcrtTimer,
    callback: usize,
}

static TIMER_VTBL: TimerVtbl = TimerVtbl { dtor: timer_vector_dtor, callback: 0 };

unsafe extern "win64" fn timer_vector_dtor(this: *mut ConcrtTimer, flags: u32) -> *mut ConcrtTimer {
    timer_dtor(this);
    if (flags & 1) != 0 && !this.is_null() {
        concrt_free(this.cast());
    }
    this
}

unsafe extern "win64" fn timer_ctor(
    this: *mut ConcrtTimer,
    elapse: u32,
    repeat: u8,
) -> *mut ConcrtTimer {
    crate::com::register_vtbl_struct(&TIMER_VTBL);
    if !this.is_null() {
        std::ptr::write_unaligned(
            this,
            ConcrtTimer {
                vtbl: (&TIMER_VTBL as *const TimerVtbl).cast(),
                timer: std::ptr::null_mut(),
                elapse,
                repeat,
            },
        );
    }
    this
}

unsafe extern "win64" fn timer_tp_cb(_inst: *mut c_void, ctx: *mut c_void, _timer: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let vtbl = std::ptr::read_unaligned(ctx as *const *const usize);
    if !vtbl.is_null() {
        let cb = std::ptr::read_unaligned(vtbl.add(1));
        if cb != 0 {
            crate::call_guest8(cb, ctx as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

unsafe extern "win64" fn timer_start(this: *mut ConcrtTimer) {
    if this.is_null() {
        return;
    }
    let timer_ptr = std::ptr::addr_of_mut!((*this).timer);
    if !std::ptr::read_unaligned(timer_ptr).is_null() {
        timer_stop(this);
    }
    let cb_addr = timer_tp_cb as *const () as usize;
    crate::register_native_va(cb_addr as u64, cb_addr);
    let t = CreateThreadpoolTimer(timer_tp_cb, this.cast(), std::ptr::null_mut());
    if t.is_null() {
        return;
    }
    std::ptr::write_unaligned(timer_ptr, t);
    let elapse = std::ptr::read_unaligned(std::ptr::addr_of!((*this).elapse));
    let repeat = std::ptr::read_unaligned(std::ptr::addr_of!((*this).repeat)) != 0;
    let rel_100ns = -((elapse as i64) * 10_000);
    let ft = FILETIME::from_u64(rel_100ns as u64);
    SetThreadpoolTimer(t, &ft, if repeat { elapse } else { 0 }, 0);
}

unsafe extern "win64" fn timer_stop(this: *mut ConcrtTimer) {
    if this.is_null() {
        return;
    }
    let timer_ptr = std::ptr::addr_of_mut!((*this).timer);
    let t = std::ptr::read_unaligned(timer_ptr);
    if !t.is_null() {
        SetThreadpoolTimer(t, std::ptr::null(), 0, 0);
        WaitForThreadpoolTimerCallbacks(t, TRUE);
        CloseThreadpoolTimer(t);
        std::ptr::write_unaligned(timer_ptr, std::ptr::null_mut());
    }
}

unsafe extern "win64" fn timer_dtor(this: *mut ConcrtTimer) {
    if !this.is_null() && !std::ptr::read_unaligned(std::ptr::addr_of!((*this).timer)).is_null() {
        timer_stop(this);
    }
}

/// ConcRT `std::exception`-derived error object (`scheduler_resource_allocation_error`, etc.).
#[repr(C)]
struct ConcrtException {
    vtbl: *const usize,
    data: super::vcruntime140::StdExceptionData,
    hr: i32,
}

unsafe extern "win64" fn concrt_exc_dtor(this: *mut ConcrtException, flags: u32) -> *mut ConcrtException {
    if !this.is_null() {
        let data_ptr = std::ptr::addr_of_mut!((*this).data);
        let mut local_data = std::ptr::read_unaligned(data_ptr);
        super::vcruntime140::__std_exception_destroy(&mut local_data);
        std::ptr::write_unaligned(data_ptr, local_data);
        if (flags & 1) != 0 {
            concrt_free(this.cast());
        }
    }
    this
}

unsafe extern "win64" fn concrt_exc_what(this: *const ConcrtException) -> *const c_char {
    if this.is_null() {
        return c"Concurrency exception".as_ptr();
    }
    let data = std::ptr::read_unaligned(std::ptr::addr_of!((*this).data));
    if data.what.is_null() { c"Concurrency exception".as_ptr() } else { data.what }
}

#[repr(C)]
struct ConcrtExcVtbl {
    dtor: unsafe extern "win64" fn(*mut ConcrtException, u32) -> *mut ConcrtException,
    what: unsafe extern "win64" fn(*const ConcrtException) -> *const c_char,
}

static CONCRT_EXC_VTBL: ConcrtExcVtbl = ConcrtExcVtbl {
    dtor: concrt_exc_dtor,
    what: concrt_exc_what,
};

unsafe extern "win64" fn concrt_exc_ctor_default(this: *mut ConcrtException) -> *mut ConcrtException {
    crate::com::register_vtbl_struct(&CONCRT_EXC_VTBL);
    if !this.is_null() {
        std::ptr::write_unaligned(
            std::ptr::addr_of_mut!((*this).vtbl),
            (&CONCRT_EXC_VTBL as *const ConcrtExcVtbl).cast(),
        );
        std::ptr::write_unaligned(
            std::ptr::addr_of_mut!((*this).data),
            super::vcruntime140::StdExceptionData { what: std::ptr::null(), do_free: 0 },
        );
    }
    this
}

unsafe extern "win64" fn concrt_exc_ctor_str(
    this: *mut ConcrtException,
    msg: *const c_char,
) -> *mut ConcrtException {
    crate::com::register_vtbl_struct(&CONCRT_EXC_VTBL);
    if !this.is_null() {
        std::ptr::write_unaligned(
            std::ptr::addr_of_mut!((*this).vtbl),
            (&CONCRT_EXC_VTBL as *const ConcrtExcVtbl).cast(),
        );
        let mut local_data = super::vcruntime140::StdExceptionData { what: std::ptr::null(), do_free: 0 };
        if !msg.is_null() {
            let src = super::vcruntime140::StdExceptionData { what: msg, do_free: 1 };
            super::vcruntime140::__std_exception_copy(&src, &mut local_data);
        }
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*this).data), local_data);
    }
    this
}

unsafe extern "win64" fn sched_alloc_err_ctor(
    this: *mut ConcrtException,
    hr: i32,
) -> *mut ConcrtException {
    concrt_exc_ctor_default(this);
    if !this.is_null() {
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*this).hr), hr);
    }
    this
}

unsafe extern "win64" fn sched_alloc_err_ctor_name(
    this: *mut ConcrtException,
    msg: *const c_char,
    hr: i32,
) -> *mut ConcrtException {
    concrt_exc_ctor_str(this, msg);
    if !this.is_null() {
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*this).hr), hr);
    }
    this
}

unsafe extern "win64" fn sched_alloc_err_get_code(this: *const ConcrtException) -> i32 {
    if this.is_null() { 0 } else { std::ptr::read_unaligned(std::ptr::addr_of!((*this).hr)) }
}

// ---------------------------------------------------------------------------
// 7. Export table (`EXTRA_EXPORTS` with exact Wine 11.23 x64 mangled names)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[Export] = &[
    // Allocator & global queries
    Export { name: "?Alloc@Concurrency@@YAPEAX_K@Z", ptr: Ptr(concrt_alloc as *const ()) },
    Export { name: "?Free@Concurrency@@YAXPEAX@Z", ptr: Ptr(concrt_free as *const ()) },
    Export { name: "?GetProcessorCount@Concurrency@@YAIXZ", ptr: Ptr(concrt_get_processor_count as *const ()) },
    Export { name: "?GetProcessorNodeCount@Concurrency@@YAIXZ", ptr: Ptr(concrt_get_processor_node_count as *const ()) },
    Export { name: "?GetOSVersion@Concurrency@@YA?AW4OSVersion@IResourceManager@1@XZ", ptr: Ptr(concrt_get_os_version as *const ()) },
    Export { name: "?GetExecutionContextId@Concurrency@@YAIXZ", ptr: Ptr(concrt_get_execution_context_id as *const ()) },
    Export { name: "?GetSchedulerId@Concurrency@@YAIXZ", ptr: Ptr(concrt_get_scheduler_id as *const ()) },
    Export { name: "?_GetConcurrency@details@Concurrency@@YAIXZ", ptr: Ptr(concrt_get_concurrency as *const ()) },
    Export { name: "?_GetCombinableSize@details@Concurrency@@YA_KXZ", ptr: Ptr(concrt_get_combinable_size as *const ()) },
    Export { name: "?_Value@_SpinCount@details@Concurrency@@SAIXZ", ptr: Ptr(concrt_spin_count_value as *const ()) },
    Export { name: "?wait@Concurrency@@YAXI@Z", ptr: Ptr(concrt_wait as *const ()) },
    Export { name: "?is_current_task_group_canceling@Concurrency@@YA_NXZ", ptr: Ptr(concrt_is_current_task_group_canceling as *const ()) },
    Export { name: "?_Trace_agents@Concurrency@@YAXW4Agents_EventType@1@_JZZ", ptr: Ptr(concrt_trace_agents as *const ()) },
    Export { name: "?_Trace_ppl_function@Concurrency@@YAXAEBU_GUID@@EW4ConcRT_EventType@1@@Z", ptr: Ptr(concrt_trace_ppl_function as *const ()) },
    Export { name: "?_Byte_reverse_table@details@Concurrency@@3QBEB", ptr: Ptr(BYTE_REVERSE_TABLE.as_ptr().cast()) },
    // Context & _Context
    Export { name: "?CurrentContext@Context@Concurrency@@SAPEAV12@XZ", ptr: Ptr(context_current_context as *const ()) },
    Export { name: "?_CurrentContext@_Context@details@Concurrency@@SA?AV123@XZ", ptr: Ptr(details_context_current_context as *const ()) },
    Export { name: "?Id@Context@Concurrency@@SAIXZ", ptr: Ptr(context_id as *const ()) },
    Export { name: "?ScheduleGroupId@Context@Concurrency@@SAIXZ", ptr: Ptr(context_schedule_group_id as *const ()) },
    Export { name: "?VirtualProcessorId@Context@Concurrency@@SAIXZ", ptr: Ptr(context_virtual_processor_id as *const ()) },
    Export { name: "?Yield@Context@Concurrency@@SAXXZ", ptr: Ptr(context_yield as *const ()) },
    Export { name: "?_Yield@_Context@details@Concurrency@@SAXXZ", ptr: Ptr(context_yield as *const ()) },
    Export { name: "?_UnderlyingYield@details@Concurrency@@YAXXZ", ptr: Ptr(context_yield as *const ()) },
    Export { name: "?_SpinYield@Context@Concurrency@@SAXXZ", ptr: Ptr(context_spin_yield as *const ()) },
    Export { name: "?Block@Context@Concurrency@@SAXXZ", ptr: Ptr(context_block as *const ()) },
    Export { name: "?Oversubscribe@Context@Concurrency@@SAX_N@Z", ptr: Ptr(context_oversubscribe as *const ()) },
    Export { name: "?_Oversubscribe@_Context@details@Concurrency@@SAX_N@Z", ptr: Ptr(context_oversubscribe as *const ()) },
    Export { name: "?IsCurrentTaskCollectionCanceling@Context@Concurrency@@SA_NXZ", ptr: Ptr(context_is_canceling as *const ()) },
    Export { name: "?_IsSynchronouslyBlocked@_Context@details@Concurrency@@QEBA_NXZ", ptr: Ptr(details_context_is_sync_blocked as *const ()) },
    // SchedulerPolicy
    Export { name: "??0SchedulerPolicy@Concurrency@@QEAA@XZ", ptr: Ptr(scheduler_policy_ctor as *const ()) },
    Export { name: "??0SchedulerPolicy@Concurrency@@QEAA@AEBV01@@Z", ptr: Ptr(scheduler_policy_copy_ctor as *const ()) },
    Export { name: "??0SchedulerPolicy@Concurrency@@QEAA@_KZZ", ptr: Ptr(scheduler_policy_ctor_policies as *const ()) },
    Export { name: "??1SchedulerPolicy@Concurrency@@QEAA@XZ", ptr: Ptr(scheduler_policy_dtor as *const ()) },
    Export { name: "??4SchedulerPolicy@Concurrency@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(scheduler_policy_op_assign as *const ()) },
    Export { name: "?GetPolicyValue@SchedulerPolicy@Concurrency@@QEBAIW4PolicyElementKey@2@@Z", ptr: Ptr(scheduler_policy_get_value as *const ()) },
    Export { name: "?SetPolicyValue@SchedulerPolicy@Concurrency@@QEAAIW4PolicyElementKey@2@I@Z", ptr: Ptr(scheduler_policy_set_value as *const ()) },
    Export { name: "?SetConcurrencyLimits@SchedulerPolicy@Concurrency@@QEAAXII@Z", ptr: Ptr(scheduler_policy_set_concurrency_limits as *const ()) },
    // Scheduler & CurrentScheduler & _Scheduler & _CurrentScheduler
    Export { name: "?Create@Scheduler@Concurrency@@SAPEAV12@AEBVSchedulerPolicy@2@@Z", ptr: Ptr(scheduler_create as *const ()) },
    Export { name: "?ResetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXXZ", ptr: Ptr(scheduler_reset_default_policy as *const ()) },
    Export { name: "?SetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXAEBVSchedulerPolicy@2@@Z", ptr: Ptr(scheduler_set_default_policy as *const ()) },
    Export { name: "?Create@CurrentScheduler@Concurrency@@SAXAEBVSchedulerPolicy@2@@Z", ptr: Ptr(current_scheduler_create as *const ()) },
    Export { name: "?Detach@CurrentScheduler@Concurrency@@SAXXZ", ptr: Ptr(current_scheduler_detach as *const ()) },
    Export { name: "?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ", ptr: Ptr(current_scheduler_get as *const ()) },
    Export { name: "?GetNumberOfVirtualProcessors@CurrentScheduler@Concurrency@@SAIXZ", ptr: Ptr(current_scheduler_get_num_vprocs as *const ()) },
    Export { name: "?GetPolicy@CurrentScheduler@Concurrency@@SA?AVSchedulerPolicy@2@XZ", ptr: Ptr(current_scheduler_get_policy as *const ()) },
    Export { name: "?Id@CurrentScheduler@Concurrency@@SAIXZ", ptr: Ptr(current_scheduler_id as *const ()) },
    Export { name: "?IsAvailableLocation@CurrentScheduler@Concurrency@@SA_NAEBVlocation@2@@Z", ptr: Ptr(current_scheduler_is_available_location as *const ()) },
    Export { name: "?RegisterShutdownEvent@CurrentScheduler@Concurrency@@SAXPEAX@Z", ptr: Ptr(current_scheduler_register_shutdown_event as *const ()) },
    Export { name: "?ScheduleTask@CurrentScheduler@Concurrency@@SAXP6AXPEAX@Z0@Z", ptr: Ptr(current_scheduler_schedule_task as *const ()) },
    Export { name: "?ScheduleTask@CurrentScheduler@Concurrency@@SAXP6AXPEAX@Z0AEAVlocation@2@@Z", ptr: Ptr(current_scheduler_schedule_task_loc as *const ()) },
    Export { name: "?CreateScheduleGroup@CurrentScheduler@Concurrency@@SAPEAVScheduleGroup@2@XZ", ptr: Ptr(current_scheduler_create_schedule_group as *const ()) },
    Export { name: "?CreateScheduleGroup@CurrentScheduler@Concurrency@@SAPEAVScheduleGroup@2@AEAVlocation@2@@Z", ptr: Ptr(current_scheduler_create_schedule_group_loc as *const ()) },
    Export { name: "??0_Scheduler@details@Concurrency@@QEAA@PEAVScheduler@2@@Z", ptr: Ptr(details_scheduler_ctor_sched as *const ()) },
    Export { name: "??_F_Scheduler@details@Concurrency@@QEAAXXZ", ptr: Ptr(details_scheduler_ctor as *const ()) },
    Export { name: "?_GetScheduler@_Scheduler@details@Concurrency@@QEAAPEAVScheduler@3@XZ", ptr: Ptr(details_scheduler_get as *const ()) },
    Export { name: "?_Reference@_Scheduler@details@Concurrency@@QEAAIXZ", ptr: Ptr(details_scheduler_reference as *const ()) },
    Export { name: "?_Release@_Scheduler@details@Concurrency@@QEAAIXZ", ptr: Ptr(details_scheduler_release as *const ()) },
    Export { name: "?_Get@_CurrentScheduler@details@Concurrency@@SA?AV_Scheduler@23@XZ", ptr: Ptr(details_current_scheduler_get as *const ()) },
    Export { name: "?_GetNumberOfVirtualProcessors@_CurrentScheduler@details@Concurrency@@SAIXZ", ptr: Ptr(details_current_scheduler_get_num_vprocs as *const ()) },
    Export { name: "?_Id@_CurrentScheduler@details@Concurrency@@SAIXZ", ptr: Ptr(details_current_scheduler_id as *const ()) },
    Export { name: "?_ScheduleTask@_CurrentScheduler@details@Concurrency@@SAXP6AXPEAX@Z0@Z", ptr: Ptr(current_scheduler_schedule_task as *const ()) },
    // critical_section & scoped_lock
    Export { name: "??0critical_section@Concurrency@@QEAA@XZ", ptr: Ptr(critical_section_ctor as *const ()) },
    Export { name: "??1critical_section@Concurrency@@QEAA@XZ", ptr: Ptr(critical_section_dtor as *const ()) },
    Export { name: "?lock@critical_section@Concurrency@@QEAAXXZ", ptr: Ptr(critical_section_lock as *const ()) },
    Export { name: "?try_lock@critical_section@Concurrency@@QEAA_NXZ", ptr: Ptr(critical_section_try_lock as *const ()) },
    Export { name: "?try_lock_for@critical_section@Concurrency@@QEAA_NI@Z", ptr: Ptr(critical_section_try_lock_for as *const ()) },
    Export { name: "?unlock@critical_section@Concurrency@@QEAAXXZ", ptr: Ptr(critical_section_unlock as *const ()) },
    Export { name: "?native_handle@critical_section@Concurrency@@QEAAAEAV12@XZ", ptr: Ptr(critical_section_native_handle as *const ()) },
    Export { name: "??0scoped_lock@critical_section@Concurrency@@QEAA@AEAV12@@Z", ptr: Ptr(cs_scoped_lock_ctor as *const ()) },
    Export { name: "??1scoped_lock@critical_section@Concurrency@@QEAA@XZ", ptr: Ptr(cs_scoped_lock_dtor as *const ()) },
    // PPL & blocking locks
    Export { name: "??0_NonReentrantPPLLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(critical_section_ctor as *const ()) },
    Export { name: "?_Acquire@_NonReentrantPPLLock@details@Concurrency@@QEAAXPEAX@Z", ptr: Ptr(nonreentrant_ppl_lock_acquire as *const ()) },
    Export { name: "?_Release@_NonReentrantPPLLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(critical_section_unlock as *const ()) },
    Export { name: "??0_Scoped_lock@_NonReentrantPPLLock@details@Concurrency@@QEAA@AEAV123@@Z", ptr: Ptr(cs_scoped_lock_ctor as *const ()) },
    Export { name: "??1_Scoped_lock@_NonReentrantPPLLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(cs_scoped_lock_dtor as *const ()) },
    Export { name: "??0_ReentrantPPLLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(reentrant_ppl_lock_ctor as *const ()) },
    Export { name: "?_Acquire@_ReentrantPPLLock@details@Concurrency@@QEAAXPEAX@Z", ptr: Ptr(reentrant_ppl_lock_acquire as *const ()) },
    Export { name: "?_Release@_ReentrantPPLLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(reentrant_ppl_lock_release as *const ()) },
    Export { name: "??0_Scoped_lock@_ReentrantPPLLock@details@Concurrency@@QEAA@AEAV123@@Z", ptr: Ptr(reentrant_ppl_scoped_lock_ctor as *const ()) },
    Export { name: "??1_Scoped_lock@_ReentrantPPLLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(reentrant_ppl_scoped_lock_dtor as *const ()) },
    Export { name: "??0_ReentrantBlockingLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(blocking_lock_ctor as *const ()) },
    Export { name: "??1_ReentrantBlockingLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(blocking_lock_dtor as *const ()) },
    Export { name: "?_Acquire@_ReentrantBlockingLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(blocking_lock_acquire as *const ()) },
    Export { name: "?_Release@_ReentrantBlockingLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(blocking_lock_release as *const ()) },
    Export { name: "?_TryAcquire@_ReentrantBlockingLock@details@Concurrency@@QEAA_NXZ", ptr: Ptr(blocking_lock_try_acquire as *const ()) },
    Export { name: "??0_NonReentrantBlockingLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(blocking_lock_ctor as *const ()) },
    Export { name: "??1_NonReentrantBlockingLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(blocking_lock_dtor as *const ()) },
    Export { name: "?_Acquire@_NonReentrantBlockingLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(blocking_lock_acquire as *const ()) },
    Export { name: "?_Release@_NonReentrantBlockingLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(blocking_lock_release as *const ()) },
    Export { name: "?_TryAcquire@_NonReentrantBlockingLock@details@Concurrency@@QEAA_NXZ", ptr: Ptr(blocking_lock_try_acquire as *const ()) },
    // event
    Export { name: "??0event@Concurrency@@QEAA@XZ", ptr: Ptr(event_ctor as *const ()) },
    Export { name: "??1event@Concurrency@@QEAA@XZ", ptr: Ptr(event_dtor as *const ()) },
    Export { name: "?set@event@Concurrency@@QEAAXXZ", ptr: Ptr(event_set as *const ()) },
    Export { name: "?reset@event@Concurrency@@QEAAXXZ", ptr: Ptr(event_reset as *const ()) },
    Export { name: "?wait@event@Concurrency@@QEAA_KI@Z", ptr: Ptr(event_wait as *const ()) },
    Export { name: "?wait_for_multiple@event@Concurrency@@SA_KPEAPEAV12@_K_NI@Z", ptr: Ptr(event_wait_for_multiple as *const ()) },
    // reader_writer_lock & scoped locks
    Export { name: "??0reader_writer_lock@Concurrency@@QEAA@XZ", ptr: Ptr(rwl_ctor as *const ()) },
    Export { name: "??1reader_writer_lock@Concurrency@@QEAA@XZ", ptr: Ptr(rwl_dtor as *const ()) },
    Export { name: "?lock@reader_writer_lock@Concurrency@@QEAAXXZ", ptr: Ptr(rwl_lock as *const ()) },
    Export { name: "?lock_read@reader_writer_lock@Concurrency@@QEAAXXZ", ptr: Ptr(rwl_lock_read as *const ()) },
    Export { name: "?try_lock@reader_writer_lock@Concurrency@@QEAA_NXZ", ptr: Ptr(rwl_try_lock as *const ()) },
    Export { name: "?try_lock_read@reader_writer_lock@Concurrency@@QEAA_NXZ", ptr: Ptr(rwl_try_lock_read as *const ()) },
    Export { name: "?unlock@reader_writer_lock@Concurrency@@QEAAXXZ", ptr: Ptr(rwl_unlock as *const ()) },
    Export { name: "??0scoped_lock@reader_writer_lock@Concurrency@@QEAA@AEAV12@@Z", ptr: Ptr(rwl_scoped_lock_ctor as *const ()) },
    Export { name: "??1scoped_lock@reader_writer_lock@Concurrency@@QEAA@XZ", ptr: Ptr(rwl_scoped_lock_dtor as *const ()) },
    Export { name: "??0scoped_lock_read@reader_writer_lock@Concurrency@@QEAA@AEAV12@@Z", ptr: Ptr(rwl_scoped_lock_read_ctor as *const ()) },
    Export { name: "??1scoped_lock_read@reader_writer_lock@Concurrency@@QEAA@XZ", ptr: Ptr(rwl_scoped_lock_dtor as *const ()) },
    Export { name: "??0_ReaderWriterLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(details_rwl_ctor as *const ()) },
    // _Condition_variable
    Export { name: "??0_Condition_variable@details@Concurrency@@QEAA@XZ", ptr: Ptr(condvar_ctor as *const ()) },
    Export { name: "??1_Condition_variable@details@Concurrency@@QEAA@XZ", ptr: Ptr(condvar_dtor as *const ()) },
    Export { name: "?wait@_Condition_variable@details@Concurrency@@QEAAXAEAVcritical_section@3@@Z", ptr: Ptr(condvar_wait as *const ()) },
    Export { name: "?wait_for@_Condition_variable@details@Concurrency@@QEAA_NAEAVcritical_section@3@I@Z", ptr: Ptr(condvar_wait_for as *const ()) },
    Export { name: "?notify_one@_Condition_variable@details@Concurrency@@QEAAXXZ", ptr: Ptr(condvar_notify_one as *const ()) },
    Export { name: "?notify_all@_Condition_variable@details@Concurrency@@QEAAXXZ", ptr: Ptr(condvar_notify_all as *const ()) },
    // _SpinWait<0/1>
    Export { name: "??0?$_SpinWait@$00@details@Concurrency@@QEAA@P6AXXZ@Z", ptr: Ptr(spin_wait_ctor_yield as *const ()) },
    Export { name: "??0?$_SpinWait@$0A@@details@Concurrency@@QEAA@P6AXXZ@Z", ptr: Ptr(spin_wait_ctor as *const ()) },
    Export { name: "??_F?$_SpinWait@$00@details@Concurrency@@QEAAXXZ", ptr: Ptr(spin_wait_default_ctor_yield as *const ()) },
    Export { name: "??_F?$_SpinWait@$0A@@details@Concurrency@@QEAAXXZ", ptr: Ptr(spin_wait_default_ctor as *const ()) },
    Export { name: "?_DoYield@?$_SpinWait@$00@details@Concurrency@@IEAAXXZ", ptr: Ptr(spin_wait_do_yield as *const ()) },
    Export { name: "?_DoYield@?$_SpinWait@$0A@@details@Concurrency@@IEAAXXZ", ptr: Ptr(spin_wait_do_yield as *const ()) },
    Export { name: "?_NumberOfSpins@?$_SpinWait@$00@details@Concurrency@@IEAAKXZ", ptr: Ptr(spin_wait_number_of_spins as *const ()) },
    Export { name: "?_NumberOfSpins@?$_SpinWait@$0A@@details@Concurrency@@IEAAKXZ", ptr: Ptr(spin_wait_number_of_spins as *const ()) },
    Export { name: "?_Reset@?$_SpinWait@$00@details@Concurrency@@IEAAXXZ", ptr: Ptr(spin_wait_reset as *const ()) },
    Export { name: "?_Reset@?$_SpinWait@$0A@@details@Concurrency@@IEAAXXZ", ptr: Ptr(spin_wait_reset as *const ()) },
    Export { name: "?_SetSpinCount@?$_SpinWait@$00@details@Concurrency@@QEAAXI@Z", ptr: Ptr(spin_wait_set_spin_count as *const ()) },
    Export { name: "?_SetSpinCount@?$_SpinWait@$0A@@details@Concurrency@@QEAAXI@Z", ptr: Ptr(spin_wait_set_spin_count as *const ()) },
    Export { name: "?_ShouldSpinAgain@?$_SpinWait@$00@details@Concurrency@@IEAA_NXZ", ptr: Ptr(spin_wait_should_spin_again as *const ()) },
    Export { name: "?_ShouldSpinAgain@?$_SpinWait@$0A@@details@Concurrency@@IEAA_NXZ", ptr: Ptr(spin_wait_should_spin_again as *const ()) },
    Export { name: "?_SpinOnce@?$_SpinWait@$00@details@Concurrency@@QEAA_NXZ", ptr: Ptr(spin_wait_spin_once as *const ()) },
    Export { name: "?_SpinOnce@?$_SpinWait@$0A@@details@Concurrency@@QEAA_NXZ", ptr: Ptr(spin_wait_spin_once as *const ()) },
    // _Runtime_object & _Timer
    Export { name: "??0_Runtime_object@details@Concurrency@@QEAA@H@Z", ptr: Ptr(runtime_object_ctor_id as *const ()) },
    Export { name: "??0_Runtime_object@details@Concurrency@@QEAA@XZ", ptr: Ptr(runtime_object_ctor as *const ()) },
    Export { name: "??0_Timer@details@Concurrency@@IEAA@I_N@Z", ptr: Ptr(timer_ctor as *const ()) },
    Export { name: "??1_Timer@details@Concurrency@@MEAA@XZ", ptr: Ptr(timer_dtor as *const ()) },
    Export { name: "?_Start@_Timer@details@Concurrency@@IEAAXXZ", ptr: Ptr(timer_start as *const ()) },
    Export { name: "?_Stop@_Timer@details@Concurrency@@IEAAXXZ", ptr: Ptr(timer_stop as *const ()) },
    // Exception constructors
    Export { name: "??0improper_lock@Concurrency@@QEAA@XZ", ptr: Ptr(concrt_exc_ctor_default as *const ()) },
    Export { name: "??0improper_lock@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(concrt_exc_ctor_str as *const ()) },
    Export { name: "??0improper_scheduler_attach@Concurrency@@QEAA@XZ", ptr: Ptr(concrt_exc_ctor_default as *const ()) },
    Export { name: "??0improper_scheduler_attach@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(concrt_exc_ctor_str as *const ()) },
    Export { name: "??0improper_scheduler_detach@Concurrency@@QEAA@XZ", ptr: Ptr(concrt_exc_ctor_default as *const ()) },
    Export { name: "??0improper_scheduler_detach@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(concrt_exc_ctor_str as *const ()) },
    Export { name: "??0invalid_multiple_scheduling@Concurrency@@QEAA@XZ", ptr: Ptr(concrt_exc_ctor_default as *const ()) },
    Export { name: "??0invalid_multiple_scheduling@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(concrt_exc_ctor_str as *const ()) },
    Export { name: "??0invalid_scheduler_policy_key@Concurrency@@QEAA@XZ", ptr: Ptr(concrt_exc_ctor_default as *const ()) },
    Export { name: "??0invalid_scheduler_policy_key@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(concrt_exc_ctor_str as *const ()) },
    Export { name: "??0invalid_scheduler_policy_thread_specification@Concurrency@@QEAA@XZ", ptr: Ptr(concrt_exc_ctor_default as *const ()) },
    Export { name: "??0invalid_scheduler_policy_thread_specification@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(concrt_exc_ctor_str as *const ()) },
    Export { name: "??0invalid_scheduler_policy_value@Concurrency@@QEAA@XZ", ptr: Ptr(concrt_exc_ctor_default as *const ()) },
    Export { name: "??0invalid_scheduler_policy_value@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(concrt_exc_ctor_str as *const ()) },
    Export { name: "??0missing_wait@Concurrency@@QEAA@XZ", ptr: Ptr(concrt_exc_ctor_default as *const ()) },
    Export { name: "??0missing_wait@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(concrt_exc_ctor_str as *const ()) },
    Export { name: "??0scheduler_resource_allocation_error@Concurrency@@QEAA@J@Z", ptr: Ptr(sched_alloc_err_ctor as *const ()) },
    Export { name: "??0scheduler_resource_allocation_error@Concurrency@@QEAA@PEBDJ@Z", ptr: Ptr(sched_alloc_err_ctor_name as *const ()) },
    Export { name: "?get_error_code@scheduler_resource_allocation_error@Concurrency@@QEBAJXZ", ptr: Ptr(sched_alloc_err_get_code as *const ()) },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn alloc_free_queries_and_byte_reverse_table() {
        unsafe {
            assert!(concrt_get_processor_count() >= 1);
            assert_eq!(concrt_get_processor_node_count(), 1);
            assert_eq!(concrt_get_os_version(), CONCRT_OS_VERSION_WIN8);
            assert!(concrt_get_combinable_size() >= 11);

            let p = concrt_alloc(256);
            assert!(!p.is_null());
            std::ptr::write_bytes(p, 0x5A, 256);
            concrt_free(p);

            for (i, &b) in BYTE_REVERSE_TABLE.iter().enumerate() {
                assert_eq!(b, (i as u8).reverse_bits());
            }

            assert!(crate::lookup("concrt140.dll", "?Alloc@Concurrency@@YAPEAX_K@Z").is_some());
            assert!(crate::lookup("concrt140.dll", "?GetProcessorCount@Concurrency@@YAIXZ").is_some());
            assert!(crate::lookup("concrt140.dll", "?_Byte_reverse_table@details@Concurrency@@3QBEB").is_some());
        }
    }

    #[test]
    fn context_scheduler_policy_and_schedule_task() {
        unsafe extern "win64" fn task_cb(arg: *mut c_void) {
            let ev = arg as HANDLE;
            SetEvent(ev);
        }

        unsafe {
            let ctx = context_current_context();
            assert!(!ctx.is_null());
            assert_ne!(context_id(), u32::MAX);
            let mut dctx = DetailsContext { ctx: std::ptr::null_mut() };
            let ret = details_context_current_context(&mut dctx);
            assert_eq!(ret, &mut dctx as *mut DetailsContext);
            assert_eq!(dctx.ctx, ctx);
            context_yield();
            context_oversubscribe(1);
            context_oversubscribe(0);

            // SchedulerPolicy ctor, copy, limits, get/set.
            let mut pol = SchedulerPolicy { policy_container: std::ptr::null_mut() };
            scheduler_policy_ctor(&mut pol);
            assert_eq!(scheduler_policy_get_value(&pol, POLICY_MIN_CONCURRENCY), 1);
            assert_eq!(scheduler_policy_get_value(&pol, POLICY_LOCAL_CONTEXT_CACHE_SIZE), 8);
            scheduler_policy_set_concurrency_limits(&mut pol, 1, 2);
            assert_eq!(scheduler_policy_get_value(&pol, POLICY_MAX_CONCURRENCY), 2);
            let prev = scheduler_policy_set_value(&mut pol, POLICY_LOCAL_CONTEXT_CACHE_SIZE, 16);
            assert_eq!(prev, 8);
            assert_eq!(scheduler_policy_get_value(&pol, POLICY_LOCAL_CONTEXT_CACHE_SIZE), 16);

            // Create custom scheduler, register shutdown event, attach, schedule task, detach.
            let done_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let shutdown_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let sched = scheduler_create(&pol);
            assert!(!sched.is_null());
            let vt = &*(*sched).vtbl;
            assert!((vt.get_num_vprocs)(sched) <= 2);
            (vt.register_shutdown_event)(sched, shutdown_ev);
            (vt.attach)(sched);
            assert_eq!(current_scheduler_get(), sched);
            assert_eq!(current_scheduler_id(), (vt.id)(sched));
            current_scheduler_schedule_task(task_cb as *const () as usize, done_ev);
            assert_eq!(WaitForSingleObjectEx(done_ev, 5_000, FALSE), WAIT_OBJECT_0);
            current_scheduler_detach();
            assert_ne!(current_scheduler_get(), sched);
            // Release our creation ref: returns 0 if the threadpool worker already
            // detached, or 1 if the worker is still unwinding after `SetEvent(done_ev)`,
            // in which case the worker's detach drops the final ref and fires `shutdown_ev`.
            let rem = (vt.release)(sched);
            assert!(rem <= 1, "expected <= 1 remaining scheduler refs, got {rem}");
            assert_eq!(WaitForSingleObjectEx(shutdown_ev, 1_000, FALSE), WAIT_OBJECT_0);

            // Without in-flight workers, releasing the sole ref immediately returns 0 and fires shutdown.
            let sync_shutdown_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let sched2 = scheduler_create(&pol);
            assert!(!sched2.is_null());
            let vt2 = &*(*sched2).vtbl;
            (vt2.register_shutdown_event)(sched2, sync_shutdown_ev);
            assert_eq!((vt2.release)(sched2), 0);
            assert_eq!(WaitForSingleObjectEx(sync_shutdown_ev, 0, FALSE), WAIT_OBJECT_0);
            CloseHandle(sync_shutdown_ev);

            CloseHandle(done_ev);
            CloseHandle(shutdown_ev);
            scheduler_policy_dtor(&mut pol);
        }
    }

    #[test]
    fn critical_section_event_rwl_and_condvar() {
        unsafe {
            // critical_section + try_lock + try_lock_for + scoped_lock
            let mut cs = ConcrtCriticalSection { srw: 0, cv: 0, owner_tid: 0, locked: 0 };
            critical_section_ctor(&mut cs);
            assert_eq!(critical_section_native_handle(&mut cs), &mut cs as *mut _);
            assert_eq!(critical_section_try_lock(&mut cs), 1);
            assert_eq!(critical_section_try_lock(&mut cs), 0);
            critical_section_unlock(&mut cs);
            assert_eq!(critical_section_try_lock_for(&mut cs, 50), 1);
            critical_section_unlock(&mut cs);

            // event + wait_for_multiple
            let mut e1 = ConcrtEvent { handle: std::ptr::null_mut() };
            let mut e2 = ConcrtEvent { handle: std::ptr::null_mut() };
            event_ctor(&mut e1);
            event_ctor(&mut e2);
            assert_eq!(event_wait(&mut e1, 0), COOPERATIVE_WAIT_TIMEOUT);
            event_set(&mut e2);
            let arr = [&mut e1 as *mut ConcrtEvent, &mut e2 as *mut ConcrtEvent];
            assert_eq!(event_wait_for_multiple(arr.as_ptr(), 2, 0, 100), 1);
            assert_eq!(event_wait_for_multiple(arr.as_ptr(), 2, 1, 0), COOPERATIVE_WAIT_TIMEOUT);
            event_set(&mut e1);
            assert_eq!(event_wait_for_multiple(arr.as_ptr(), 2, 1, 100), 0);
            event_reset(&mut e1);
            assert_eq!(event_wait(&mut e1, 0), COOPERATIVE_WAIT_TIMEOUT);
            event_dtor(&mut e1);
            event_dtor(&mut e2);

            // reader_writer_lock concurrent readers + exclusive writer
            let mut rwl = ConcrtReaderWriterLock { srw: 0, _reserved: [0; 2] };
            rwl_ctor(&mut rwl);
            assert_eq!(rwl_try_lock_read(&mut rwl), 1);
            assert_eq!(rwl_try_lock_read(&mut rwl), 1);
            assert_eq!(rwl_try_lock(&mut rwl), 0);
            rwl_unlock(&mut rwl);
            rwl_unlock(&mut rwl);
            assert_eq!(rwl_try_lock(&mut rwl), 1);
            assert_eq!(rwl_try_lock_read(&mut rwl), 0);
            rwl_unlock(&mut rwl);
            rwl_dtor(&mut rwl);

            // _Condition_variable cross-thread wake
            let cv = Arc::new(std::cell::UnsafeCell::new(ConcrtConditionVariable { srw: 0, cv: 0 }));
            let cs_shared = Arc::new(std::cell::UnsafeCell::new(ConcrtCriticalSection {
                srw: 0,
                cv: 0,
                owner_tid: 0,
                locked: 0,
            }));
            let ready = Arc::new(AtomicUsize::new(0));
            condvar_ctor(cv.get());
            critical_section_ctor(cs_shared.get());
            let cv_addr = cv.get() as usize;
            let cs_addr = cs_shared.get() as usize;
            let ready_w = Arc::clone(&ready);
            let t = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(15));
                critical_section_lock(cs_addr as *mut ConcrtCriticalSection);
                ready_w.store(1, Ordering::Release);
                condvar_notify_all(cv_addr as *mut ConcrtConditionVariable);
                critical_section_unlock(cs_addr as *mut ConcrtCriticalSection);
            });
            critical_section_lock(cs_shared.get());
            while ready.load(Ordering::Acquire) == 0 {
                assert_eq!(condvar_wait_for(cv.get(), cs_shared.get(), 2_000), 1);
            }
            critical_section_unlock(cs_shared.get());
            t.join().unwrap();
            condvar_dtor(cv.get());
            critical_section_dtor(cs_shared.get());
            critical_section_dtor(&mut cs);
        }
    }

    #[test]
    fn spin_wait_default_ctors_policy_bounds_and_unaligned_primitives() {
        unsafe {
            // 1. Default constructor closures (??_F?$_SpinWait<0/1>) initialize poisoned memory safely.
            let mut raw1 = [0xAAu8; std::mem::size_of::<SpinWait>() + 1];
            let sw1 = raw1.as_mut_ptr().add(1) as *mut SpinWait; // intentionally unaligned!
            spin_wait_default_ctor_yield(sw1);
            let s1 = std::ptr::read_unaligned(sw1);
            assert_eq!(s1.state, SPINWAIT_INIT);
            assert_eq!(s1.yield_enabled, 1);
            assert_eq!(s1.yield_func, context_yield as *const () as usize);
            spin_wait_set_spin_count(sw1, 0);
            assert_eq!(spin_wait_spin_once(sw1), 1); // enters SPINWAIT_YIELD -> invokes registered yield_func
            assert_eq!(spin_wait_spin_once(sw1), 0); // SPINWAIT_DONE

            let mut raw0 = [0x55u8; std::mem::size_of::<SpinWait>() + 1];
            let sw0 = raw0.as_mut_ptr().add(1) as *mut SpinWait;
            spin_wait_default_ctor(sw0);
            let s0 = std::ptr::read_unaligned(sw0);
            assert_eq!(s0.state, SPINWAIT_INIT);
            assert_eq!(s0.yield_enabled, 0);
            spin_wait_do_yield(sw0);

            // 2. scheduler_policy_ctor_policies_impl handles null `this` and huge `n` safely.
            let null_args = [0u64, u64::MAX, 0, 0];
            assert!(scheduler_policy_ctor_policies_impl(null_args.as_ptr(), null_args.len()).is_null());
            let mut pol = SchedulerPolicy { policy_container: std::ptr::null_mut() };
            let oob_args = [
                (&mut pol as *mut SchedulerPolicy) as u64,
                usize::MAX as u64,
                POLICY_MIN_CONCURRENCY as u64,
                1,
                POLICY_MAX_CONCURRENCY as u64,
                3,
            ];
            assert_eq!(
                scheduler_policy_ctor_policies_impl(oob_args.as_ptr(), oob_args.len()),
                &mut pol as *mut _
            );
            assert_eq!(scheduler_policy_get_value(&pol, POLICY_MIN_CONCURRENCY), 1);
            assert_eq!(scheduler_policy_get_value(&pol, POLICY_MAX_CONCURRENCY), 3);
            scheduler_policy_dtor(&mut pol);

            // 3. Unaligned guest structs + multi-threaded _ReentrantPPLLock contention.
            let mut cs_buf = [0u8; std::mem::size_of::<ConcrtCriticalSection>() + 1];
            let cs = cs_buf.as_mut_ptr().add(1) as *mut ConcrtCriticalSection;
            critical_section_ctor(cs);
            assert_eq!(critical_section_try_lock(cs), 1);
            critical_section_unlock(cs);

            let mut rwl_buf = [0u8; std::mem::size_of::<ConcrtReaderWriterLock>() + 1];
            let rwl = rwl_buf.as_mut_ptr().add(1) as *mut ConcrtReaderWriterLock;
            rwl_ctor(rwl);
            assert_eq!(rwl_try_lock(rwl), 1);
            assert_eq!(rwl_try_lock_read(rwl), 0);
            rwl_unlock(rwl);
            rwl_dtor(rwl);

            let ppl_buf = Arc::new(std::cell::UnsafeCell::new(
                [0u8; std::mem::size_of::<ReentrantPplLock>() + 1],
            ));
            let ppl_addr = (ppl_buf.get() as *mut u8).add(1) as usize;
            reentrant_ppl_lock_ctor(ppl_addr as *mut ReentrantPplLock);
            let shared_counter = Arc::new(AtomicU32::new(0));
            let mut handles = Vec::new();
            for _ in 0..4 {
                let c = Arc::clone(&shared_counter);
                handles.push(std::thread::spawn(move || {
                    let lk = ppl_addr as *mut ReentrantPplLock;
                    for _ in 0..50 {
                        reentrant_ppl_lock_acquire(lk, std::ptr::null_mut());
                        reentrant_ppl_lock_acquire(lk, std::ptr::null_mut()); // reentrant acquire
                        c.fetch_add(1, Ordering::Relaxed);
                        reentrant_ppl_lock_release(lk);
                        reentrant_ppl_lock_release(lk);
                    }
                }));
            }
            for h in handles {
                h.join().unwrap();
            }
            assert_eq!(shared_counter.load(Ordering::Acquire), 200);

            // 4. Unaligned ConcrtTimer (including double _Start without _Stop) & ConcrtException.
            let mut timer_buf = [0u8; std::mem::size_of::<ConcrtTimer>() + 1];
            let tm = timer_buf.as_mut_ptr().add(1) as *mut ConcrtTimer;
            timer_ctor(tm, 500, 0);
            timer_start(tm);
            timer_start(tm); // stops previous timer cleanly without leaking
            timer_stop(tm);
            timer_dtor(tm);

            let mut exc_buf = [0u8; std::mem::size_of::<ConcrtException>() + 1];
            let ex = exc_buf.as_mut_ptr().add(1) as *mut ConcrtException;
            sched_alloc_err_ctor_name(ex, c"unaligned test".as_ptr(), -123);
            assert_eq!(sched_alloc_err_get_code(ex), -123);
            assert_eq!(std::ffi::CStr::from_ptr(concrt_exc_what(ex)).to_str().unwrap(), "unaligned test");
            concrt_exc_dtor(ex, 0);
        }
    }
}
