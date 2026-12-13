// Ported from Wine 11.23 dlls/concrt140/ & dlls/msvcrt/concurrency.c (LGPL-2.1-or-later)
// Additional ABI contracts from Wine 12.0-rc2 dlls/concrt140/concrt140.spec and
// dlls/msvcrt/concurrency.c, Copyright 2017 Piotr Caban (LGPL-2.1-or-later).
// SpinWait tests also reference Wine 12.0-rc2 dlls/msvcr100/tests/msvcr100.c,
// Copyright 2012 Dan Kegel (LGPL-2.1-or-later).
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
//! - Classic ETW provider registration and PPL / agent event payloads
//! - Asynchronous agent lifecycle and terminal waits, without message-block ports
//! - Concurrent queue/vector v4 with guest element and page allocation callbacks
//! - Concurrency exception types (`improper_lock`, `improper_scheduler_attach`,
//!   `improper_scheduler_detach`, `invalid_multiple_scheduling`,
//!   `invalid_scheduler_policy_*`, `missing_wait`, `context_self_unblock`,
//!   `default_scheduler_exists`, `invalid_oversubscribe_operation`,
//!   `operation_timed_out`, `scheduler_resource_allocation_error`).

mod agent;
pub(crate) mod cancellation;
pub(super) mod diagnostic;
pub(super) use agent::{vc10_agent_ctor_scheduler, vc10_status_port};
pub(super) mod cache;
mod exceptions;
use exceptions::*;
mod location;
pub(super) use location::legacy_from_numa_node;
mod locks;
pub(crate) mod manager;
use locks::*;
pub(super) mod queue;
mod resources;
mod scheduler;
mod trace;
pub(super) use trace::{vc10_disable, vc10_enable, vc10_ppl};
pub(super) use scheduler::{current_scheduler_get_vc100, scheduler_create_vc100};
pub(super) mod vector;

use crate::kernel32::threadpool::{
    create_host_timer, CloseThreadpoolTimer, SetThreadpoolTimer, TpTimer,
    queue_user_work, WaitForThreadpoolTimerCallbacks,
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
use crate::ucrt::cxx::{throw_concurrency_failure, ConcurrencyFailure};
use crate::{Export, Ptr};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub static ORDINALS: &[(u16, &str)] = &[];

const COOPERATIVE_TIMEOUT_INFINITE: u32 = u32::MAX;
const COOPERATIVE_WAIT_TIMEOUT: usize = usize::MAX;

/// `IResourceManager::OSVersion::Win8OrLater` in concrtrm.h. Value 5
/// remains assigned to the legacy UmsThreadAwareOS enumerator.
const CONCRT_OS_VERSION_WIN8: i32 = 6;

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
pub(super) static BYTE_REVERSE_TABLE: [u8; 256] = make_byte_reverse_table();

static NEXT_CONTEXT_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_SCHEDULER_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_VIRTUAL_PROCESSOR_ID: AtomicU32 = AtomicU32::new(1);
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
    crate::ucrt::cxx::throw_bad_alloc()
}

unsafe extern "win64" fn concrt_free(mem: *mut c_void) {
    crate::ucrt::heap::free(mem);
}

unsafe extern "win64" fn concrt_get_processor_count() -> u32 {
    resources::allowed_processors().count_ones().max(1)
}

unsafe extern "win64" fn concrt_get_processor_node_count() -> u32 {
    1
}

unsafe extern "win64" fn concrt_get_os_version() -> i32 {
    CONCRT_OS_VERSION_WIN8
}

// MSVC 14.16 crt/src/concrt/utils.cpp, Log2(size_t) returns the index
// of the most significant set bit. A zero input has no defined bit index
// (_BitScanReverse64), so use the container's zero-segment convention.
unsafe extern "win64" fn details_log2(value: usize) -> u32 {
    value.checked_ilog2().unwrap_or(0)
}

// MSVC 14.16 Timer.h declares this borrowed HANDLE. Timer.cpp passes it to
// both CreateTimerQueueTimer and DeleteTimerQueueTimer. Keep the queue alive
// for the runtime's lifetime, independently of individual timer lifetimes.
unsafe extern "win64" fn shared_timer_queue() -> HANDLE {
    static QUEUE: OnceLock<usize> = OnceLock::new();
    *QUEUE.get_or_init(|| crate::kernel32::threadpool::CreateTimerQueue() as usize) as HANDLE
}

unsafe extern "win64" fn concrt_get_concurrency() -> u32 {
    resources::allowed_processors().count_ones().max(1)
}

// MSVC 14.16 crt/src/concrt/ppl.cpp uses the current scheduler's
// virtual processor count without implicitly attaching a scheduler.
fn combinable_buckets(processors: u32) -> usize {
    if processors == u32::MAX {
        return 11;
    }
    let limit = processors as usize * 2;
    [11, 19, 37, 67, 73, 151, 281]
        .into_iter()
        .find(|&prime| prime > limit)
        .unwrap_or(281)
}

pub(super) unsafe extern "win64" fn concrt_get_combinable_size() -> usize {
    combinable_buckets(current_scheduler_get_num_vprocs())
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
    crate::msvcrt::tasks::current_canceling()
}

// MSVC 14.16 concrt.h _StackGuard mutates the reference in its inline ctor
// and dtor. The slot belongs to the current context and is initially zero.
unsafe extern "win64" fn current_inline_depth() -> *mut usize {
    std::ptr::addr_of_mut!((*get_current_context()).inline_depth)
}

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
    let container = manager::allocate_policy(PolicyContainer::default());
    std::ptr::write_unaligned(this, SchedulerPolicy { policy_container: container });
    this
}

unsafe extern "win64" fn scheduler_policy_dtor(this: *mut SchedulerPolicy) {
    if this.is_null() {
        return;
    }
    let pol = std::ptr::read_unaligned(this);
    if !pol.policy_container.is_null() {
        let _ = manager::take_policy(pol.policy_container);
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
        dst.policy_container.write_unaligned(src.policy_container.read_unaligned());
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
        throw_concurrency_failure(ConcurrencyFailure::InvalidSchedulerPolicyKey, Some(c"Invalid policy"));
    }
    if this.is_null() {
        return 0;
    }
    let pol = std::ptr::read_unaligned(this);
    if pol.policy_container.is_null() {
        return 0;
    }
    pol.policy_container.cast::<u32>().add(key as usize).read_unaligned()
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
        let message = match key {
            POLICY_MIN_CONCURRENCY => c"MinConcurrency",
            POLICY_MAX_CONCURRENCY => c"MaxConcurrency",
            _ => c"Invalid policy",
        };
        throw_concurrency_failure(ConcurrencyFailure::InvalidSchedulerPolicyKey, Some(message));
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
        let message = match key {
            POLICY_SCHEDULER_KIND => c"SchedulerKind",
            POLICY_TARGET_OVERSUBSCRIPTION => c"TargetOversubscriptionFactor",
            POLICY_CONTEXT_PRIORITY => c"ContextPriority",
            _ => c"SchedulingProtocol",
        };
        throw_concurrency_failure(ConcurrencyFailure::InvalidSchedulerPolicyValue, Some(message));
    }
    if this.is_null() {
        return 0;
    }
    let pol = std::ptr::read_unaligned(this);
    if pol.policy_container.is_null() {
        return 0;
    }
    let field = pol.policy_container.cast::<u32>().add(key as usize);
    let prev = field.read_unaligned();
    field.write_unaligned(val);
    prev
}

unsafe extern "win64" fn scheduler_policy_set_concurrency_limits(
    this: *mut SchedulerPolicy,
    min_c: u32,
    max_c: u32,
) {
    if min_c > max_c {
        throw_concurrency_failure(ConcurrencyFailure::InvalidSchedulerPolicyThreadSpecification, None);
    }
    if max_c == 0 {
        throw_concurrency_failure(ConcurrencyFailure::InvalidSchedulerPolicyValue, Some(c"MaxConcurrency"));
    }
    if this.is_null() {
        return;
    }
    let pol = std::ptr::read_unaligned(this);
    if !pol.policy_container.is_null() {
        let fields = pol.policy_container.cast::<u32>();
        fields.add(POLICY_MIN_CONCURRENCY as usize).write_unaligned(min_c);
        fields.add(POLICY_MAX_CONCURRENCY as usize).write_unaligned(max_c);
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
    // Validate the complete argument list before publishing an allocation.
    // A policy exception unwinds the guest without running Rust destructors.
    let mut values = PolicyContainer::default();
    let mut min_c = values.policies[POLICY_MIN_CONCURRENCY as usize];
    let mut max_c = values.policies[POLICY_MAX_CONCURRENCY as usize];
    let mut temp = SchedulerPolicy { policy_container: &mut values };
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
            scheduler_policy_set_value(&mut temp, key, val);
        }
    }
    scheduler_policy_set_concurrency_limits(&mut temp, min_c, max_c);
    this.write_unaligned(SchedulerPolicy { policy_container: manager::allocate_policy(values) });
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
    virtual_processors: Box<[u32]>,
    policy: PolicyContainer,
    shutdown_events: Mutex<Vec<usize>>,
    vc100: scheduler::Vc100,
    resources: resources::Lease,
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

static DEFAULT_SCHEDULER: OnceLock<usize> = OnceLock::new();

fn default_scheduler_ptr() -> *mut ThreadScheduler {
    if let Some(&ptr) = DEFAULT_SCHEDULER.get() {
        return ptr as *mut ThreadScheduler;
    }
    // Serialize the first publication with SetDefaultSchedulerPolicy. No
    // caller may successfully set a policy after its snapshot was taken.
    let pol = default_policy_store().lock().unwrap_or_else(|e| e.into_inner());
    *DEFAULT_SCHEDULER.get_or_init(|| create_scheduler_from_policy(*pol) as usize)
        as *mut ThreadScheduler
}

fn create_scheduler_from_policy(pol: PolicyContainer) -> *mut ThreadScheduler {
    crate::com::register_vtbl_struct(&THREAD_SCHEDULER_VTBL);
    let resources = resources::Lease::acquire();
    let cpus = resources.capacity();
    let max_c = pol.policies[POLICY_MAX_CONCURRENCY as usize];
    let virt_proc_no = max_c.min(cpus).max(1);
    let id = next_id(&NEXT_SCHEDULER_ID);
    Box::into_raw(Box::new(ThreadScheduler {
        vtbl: &THREAD_SCHEDULER_VTBL,
        refs: AtomicU32::new(1),
        id,
        // MSVC 14.16 VirtualProcessorRoot.h assigns process-unique root
        // IDs. An OS processor number identifies a resource, not a root.
        virtual_processors: (0..virt_proc_no)
            .map(|_| next_id(&NEXT_VIRTUAL_PROCESSOR_ID))
            .collect(),
        policy: pol,
        shutdown_events: Mutex::new(Vec::new()),
        vc100: scheduler::Vc100::new(),
        resources,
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
    if this.is_null() { u32::MAX } else { (&*this).virtual_processors.len() as u32 }
}

unsafe extern "win64" fn scheduler_get_policy(
    this: *const ThreadScheduler,
    sret: *mut SchedulerPolicy,
) -> *mut SchedulerPolicy {
    if sret.is_null() {
        return std::ptr::null_mut();
    }
    let pol = if this.is_null() { PolicyContainer::default() } else { (*this).policy };
    let container = manager::allocate_policy(pol);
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
    if stack.last().map(|s| s.scheduler) == Some(this as usize) {
        drop(stack);
        throw_concurrency_failure(ConcurrencyFailure::ImproperSchedulerAttach, None);
    }
    scheduler_reference(this);
    stack.push(SchedulerBinding::external(this));
}

unsafe extern "win64" fn scheduler_create_schedule_group_loc(
    this: *mut ThreadScheduler,
    _placement: *mut c_void,
) -> *mut c_void {
    // Placement is an affinity hint. The threadpool has one scheduling
    // domain, so both overloads create a group in that domain.
    scheduler::new_group(this)
}

unsafe extern "win64" fn scheduler_create_schedule_group(
    this: *mut ThreadScheduler,
) -> *mut c_void {
    scheduler::new_group(this)
}

struct ScheduledTaskPayload {
    proc_va: usize,
    data: usize,
    sched: usize,
    group: usize,
}

unsafe fn run_scheduled_task(payload: ScheduledTaskPayload) {
    let ScheduledTaskPayload { proc_va, data, sched, group } = payload;
    let scheduler = &*(sched as *mut ThreadScheduler);
    let group = group as *mut scheduler::Group;
    let _worker_mask = scheduler.resources.enter();
    let index = scheduler.resources.worker_index() % scheduler.virtual_processors.len();
    let binding = SchedulerBinding {
        scheduler: sched,
        group_id: scheduler::group_id(group),
        virtual_processor_id: scheduler.virtual_processors[index],
    };
    // The queued reference owns the bottom entry of this task's stack.
    // It is not an explicit guest Attach. A nested Attach hides the worker
    // IDs until Detach, and no guest attachment can escape into another
    // callback on the same threadpool worker.
    let context = get_current_context();
    let replace = |next| {
        let mut stack = (*context).schedulers.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *stack, next)
    };
    let saved = replace(vec![binding]);
    crate::call_guest8(proc_va, data as u64, 0, 0, 0, 0, 0, 0, 0);
    let finished = replace(saved);
    scheduler::group_release(group);
    for entry in finished.into_iter().rev() {
        scheduler_release(entry.scheduler as *mut ThreadScheduler);
    }
}

unsafe fn enqueue_task(
    this: *mut ThreadScheduler,
    proc_va: usize,
    data: *mut c_void,
    group: *mut scheduler::Group,
) -> bool {
    if this.is_null() || proc_va == 0 {
        return false;
    }
    scheduler_reference(this);
    scheduler::group_reference(group);
    let payload = ScheduledTaskPayload {
        proc_va,
        data: data as usize,
        sched: this as usize,
        group: group as usize,
    };
    // This closure is internal runtime work. Only the actual task supplied
    // by the caller crosses the Win64 callback bridge.
    if queue_user_work(0, move || unsafe { run_scheduled_task(payload) }) == FALSE {
        scheduler::group_release(group);
        scheduler_release(this);
        return false;
    }
    true
}

// Shared with the VC12 structured task collection. The caller owns the
// chore data and must retain it until the callback runs. Failed submission
// leaves ownership with the caller and does not raise an exception.
pub(crate) unsafe fn task_context() -> usize {
    get_current_context() as usize
}

pub(crate) unsafe fn task_scheduler() -> usize {
    get_current_scheduler() as usize
}

pub(crate) unsafe fn schedule_chore(proc_va: usize, data: usize, _placement: *mut c_void) -> bool {
    enqueue_task(
        task_scheduler() as *mut ThreadScheduler,
        proc_va,
        data as *mut c_void,
        std::ptr::null_mut(),
    )
}

unsafe extern "win64" fn scheduler_schedule_task_loc(
    this: *mut ThreadScheduler,
    proc_va: usize,
    data: *mut c_void,
    _placement: *mut c_void,
) {
    if !this.is_null() && proc_va != 0 && !enqueue_task(this, proc_va, data, std::ptr::null_mut()) {
        throw_concrt_error("scheduler_resource_allocation_error");
    }
}

unsafe extern "win64" fn scheduler_schedule_task(
    this: *mut ThreadScheduler,
    proc_va: usize,
    data: *mut c_void,
) {
    scheduler_schedule_task_loc(this, proc_va, data, std::ptr::null_mut());
}

unsafe extern "win64" fn scheduler_is_available_location(
    this: *const ThreadScheduler,
    placement: *const c_void,
) -> u8 {
    (!this.is_null() && location::available(placement)) as u8
}

unsafe extern "win64" fn scheduler_create(policy: *const SchedulerPolicy) -> *mut ThreadScheduler {
    let pol = if !policy.is_null() {
        let p = std::ptr::read_unaligned(policy);
        if !p.policy_container.is_null() {
            p.policy_container.read_unaligned()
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
        let mut current = default_policy_store().lock().unwrap_or_else(|e| e.into_inner());
        // MSVC 14.16 SchedulerBase.cpp allows Reset after creation but
        // rejects an explicit replacement while the default is live.
        if DEFAULT_SCHEDULER.get().is_some() {
            drop(current);
            throw_concurrency_failure(ConcurrencyFailure::DefaultSchedulerExists, None);
        }
        *current = p.policy_container.read_unaligned();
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
        throw_concurrency_failure(ConcurrencyFailure::ImproperSchedulerDetach, None);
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
        Some(entry) => {
            scheduler_release(entry.scheduler as *mut ThreadScheduler);
        }
        None => throw_concurrency_failure(ConcurrencyFailure::ImproperSchedulerDetach, None),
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
    current_scheduler_schedule_task_loc(proc_va, data, std::ptr::null_mut());
}

unsafe extern "win64" fn current_scheduler_schedule_task_loc(
    proc_va: usize,
    data: *mut c_void,
    placement: *mut c_void,
) {
    if proc_va != 0 && !schedule_chore(proc_va, data as usize, placement) {
        throw_concrt_error("scheduler_resource_allocation_error");
    }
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

unsafe extern "win64" fn details_scheduler_ctor(this: *mut DetailsScheduler) {
    details_scheduler_ctor_sched(this, std::ptr::null_mut());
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

// _Scheduler holds a borrowed Scheduler*, which may refer to a guest
// implementation. Wine 12.0-rc2 dlls/msvcrt/concurrency.c dispatches these
// through the same Reference and Release virtuals in both scheduler ABIs.
unsafe fn scheduler_virtual_ref(this: *const DetailsScheduler, slot: usize) -> u32 {
    let scheduler = details_scheduler_get(this);
    if scheduler.is_null() {
        return 0;
    }
    let table = scheduler.cast::<*const usize>().read_unaligned();
    if table.is_null() {
        return 0;
    }
    let callback = table.add(slot).read_unaligned();
    if callback == 0 {
        return 0;
    }
    crate::call_guest8(callback, scheduler as u64, 0, 0, 0, 0, 0, 0, 0) as u32
}

unsafe extern "win64" fn details_scheduler_reference(this: *mut DetailsScheduler) -> u32 {
    scheduler_virtual_ref(this, 4)
}

unsafe extern "win64" fn details_scheduler_release(this: *mut DetailsScheduler) -> u32 {
    scheduler_virtual_ref(this, 5)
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

#[derive(Clone, Copy)]
struct SchedulerBinding {
    scheduler: usize,
    group_id: u32,
    virtual_processor_id: u32,
}

impl SchedulerBinding {
    fn external(scheduler: *mut ThreadScheduler) -> Self {
        Self {
            scheduler: scheduler as usize,
            group_id: u32::MAX,
            virtual_processor_id: u32::MAX,
        }
    }
}

#[repr(C)]
pub struct ExternalContext {
    vtbl: *const ContextVtbl,
    id: u32,
    oversubscribe_depth: AtomicI32,
    crit_region_depth: AtomicI32,
    inline_depth: usize,
    block_state: Mutex<i32>,
    block_cv: Condvar,
    schedulers: Mutex<Vec<SchedulerBinding>>,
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
                for entry in scheds.into_iter().rev() {
                    scheduler_release(entry.scheduler as *mut ThreadScheduler);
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
        id: next_id(&NEXT_CONTEXT_ID),
        oversubscribe_depth: AtomicI32::new(0),
        crit_region_depth: AtomicI32::new(0),
        inline_depth: 0,
        block_state: Mutex::new(0),
        block_cv: Condvar::new(),
        schedulers: Mutex::new(vec![SchedulerBinding::external(def_sched)]),
    }));
    TLS_CONTEXT.with(|slot| {
        slot.borrow_mut().ptr = ctx;
    });
    ctx
}

unsafe fn context_binding(ctx: *const ExternalContext) -> Option<SchedulerBinding> {
    if ctx.is_null() {
        return None;
    }
    let stack = (*ctx).schedulers.lock().unwrap_or_else(|e| e.into_inner());
    stack.last().copied()
}

unsafe fn try_get_current_scheduler() -> Option<*mut ThreadScheduler> {
    context_binding(try_get_current_context()?).map(|b| b.scheduler as *mut ThreadScheduler)
}

unsafe fn get_current_scheduler() -> *mut ThreadScheduler {
    context_binding(get_current_context())
        .map(|b| b.scheduler as *mut ThreadScheduler)
        .unwrap_or_else(default_scheduler_ptr)
}

unsafe extern "win64" fn ext_ctx_get_id(this: *const ExternalContext) -> u32 {
    if this.is_null() { u32::MAX } else { (*this).id }
}

unsafe extern "win64" fn ext_ctx_get_vproc_id(this: *const ExternalContext) -> u32 {
    context_binding(this).map_or(u32::MAX, |entry| entry.virtual_processor_id)
}

unsafe extern "win64" fn ext_ctx_get_sched_group_id(this: *const ExternalContext) -> u32 {
    context_binding(this).map_or(u32::MAX, |entry| entry.group_id)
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
    // MSVC 14.16 ExternalContextBase.cpp rejects self-unblock before
    // touching the switching fence. A peer may post one early unblock.
    if try_get_current_context() == Some(this) {
        throw_concurrency_failure(ConcurrencyFailure::ContextSelfUnblock, None);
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
    } else if (*this).oversubscribe_depth.fetch_update(
        Ordering::Relaxed,
        Ordering::Relaxed,
        |depth| (depth > 0).then(|| depth - 1),
    ).is_err() {
        // An unmatched end must leave the depth at zero, even when the
        // guest catches the exception and starts another balanced region.
        throw_concurrency_failure(ConcurrencyFailure::InvalidOversubscribeOperation, None);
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
    task_context() as *mut ExternalContext
}

#[repr(C)]
pub struct DetailsContext {
    pub ctx: *mut ExternalContext,
}

// _Context wraps a borrowed Context*. It can also point at a guest implementation.
unsafe extern "win64" fn details_context_ctor(
    this: *mut DetailsContext,
    ctx: *mut ExternalContext,
) -> *mut DetailsContext {
    if !this.is_null() {
        this.write_unaligned(DetailsContext { ctx });
    }
    this
}

// The default argument of details::_Context in MSVC 14.16 concrt.h is nullptr.
unsafe extern "win64" fn details_context_default_ctor(this: *mut DetailsContext) {
    details_context_ctor(this, std::ptr::null_mut());
}

/// `?_CurrentContext@_Context@details@Concurrency@@SA?AV123@XZ` (MSVC x64 hidden sret in rcx).
/// VC11 .spec lists the hidden pointer and VC12 omits it. Both return the nontrivial _Context via RCX.
unsafe extern "win64" fn details_context_current_context(
    sret: *mut DetailsContext,
) -> *mut DetailsContext {
    details_context_ctor(sret, get_current_context())
}

unsafe extern "win64" fn context_id() -> u32 {
    match try_get_current_context() {
        Some(c) => (*c).id,
        None => u32::MAX,
    }
}

// These free functions allocate IDs for third-party IExecutionContext and
// IScheduler implementations. They must neither attach a scheduler nor
// return the caller's Context::Id() / CurrentScheduler::Id().
fn next_id(counter: &AtomicU32) -> u32 {
    loop {
        let id = counter.fetch_add(1, Ordering::Relaxed);
        if id != u32::MAX && id != 0 {
            return id;
        }
    }
}

unsafe extern "win64" fn concrt_get_execution_context_id() -> u32 {
    next_id(&NEXT_CONTEXT_ID)
}

unsafe extern "win64" fn concrt_get_scheduler_id() -> u32 {
    next_id(&NEXT_SCHEDULER_ID)
}

unsafe extern "win64" fn context_schedule_group_id() -> u32 {
    match try_get_current_context() {
        Some(ctx) => ext_ctx_get_sched_group_id(ctx),
        None => u32::MAX,
    }
}

unsafe extern "win64" fn context_virtual_processor_id() -> u32 {
    match try_get_current_context() {
        Some(ctx) => ext_ctx_get_vproc_id(ctx),
        None => u32::MAX,
    }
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
    crate::msvcrt::tasks::current_canceling()
}

unsafe extern "win64" fn details_context_is_sync_blocked(this: *const DetailsContext) -> u8 {
    if this.is_null() {
        return 0;
    }
    let ctx = this.read_unaligned().ctx;
    if ctx.is_null() {
        return 0;
    }
    // Context::IsSynchronouslyBlocked is vtable slot 4. Never interpret the
    // private fields of a foreign Context as a Rust ExternalContext.
    let vtbl = ctx.cast::<*const usize>().read_unaligned();
    if vtbl.is_null() {
        return 0;
    }
    let callback = vtbl.add(4).read_unaligned();
    if callback == 0 {
        return 0;
    }
    crate::call_guest8(callback, ctx as u64, 0, 0, 0, 0, 0, 0, 0) as u8
}

// ---------------------------------------------------------------------------
// 5. Synchronization primitives: critical_section, event, reader_writer_lock,
//    _Condition_variable, _NonReentrantPPLLock, _ReentrantPPLLock,
//    _ReentrantBlockingLock, _ReaderWriterLock
// ---------------------------------------------------------------------------

/// Inline state shared with the VC11/12 mutex adapter via _Mtx_getconcrtcs.
/// The MSVC x64 `Concurrency::critical_section` storage is 56 bytes.
#[repr(C)]
pub struct ConcrtCriticalSection {
    srw: usize,
    cv: usize,
    owner_tid: u32,
    locked: u32,
}
const _: () = assert!(std::mem::size_of::<ConcrtCriticalSection>() <= 56);

pub(super) unsafe extern "win64" fn critical_section_ctor(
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

pub(super) unsafe extern "win64" fn critical_section_dtor(_this: *mut ConcrtCriticalSection) {}

pub(super) unsafe extern "win64" fn critical_section_lock(this: *mut ConcrtCriticalSection) {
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
        throw_concurrency_failure(ConcurrencyFailure::ImproperLock, Some(c"Already locked"));
    }
    while std::ptr::read_unaligned(locked_ptr) != 0 {
        SleepConditionVariableSRW(cv, srw, INFINITE, 0);
    }
    std::ptr::write_unaligned(locked_ptr, 1);
    std::ptr::write_unaligned(owner_ptr, tid);
    ReleaseSRWLockExclusive(srw);
}

pub(super) unsafe extern "win64" fn critical_section_try_lock(this: *mut ConcrtCriticalSection) -> u8 {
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

pub(super) unsafe extern "win64" fn critical_section_try_lock_for(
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
        throw_concurrency_failure(ConcurrencyFailure::ImproperLock, Some(c"Already locked"));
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

pub(super) unsafe extern "win64" fn critical_section_unlock(this: *mut ConcrtCriticalSection) {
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
        throw_concurrency_failure(ConcurrencyFailure::ImproperLock, Some(c"Already locked"));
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
        throw_concurrency_failure(ConcurrencyFailure::ImproperLock, Some(c"Already locked as writer"));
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

/// `Concurrency::details::_Condition_variable` (16 bytes, fits VC11/12 and VC14).
#[repr(C)]
pub struct ConcrtConditionVariable {
    srw: usize,
    cv: usize,
}

pub(super) unsafe extern "win64" fn condvar_ctor(
    this: *mut ConcrtConditionVariable,
) -> *mut ConcrtConditionVariable {
    if !this.is_null() {
        std::ptr::write_unaligned(this, ConcrtConditionVariable { srw: 0, cv: 0 });
        InitializeSRWLock(std::ptr::addr_of_mut!((*this).srw).cast());
        InitializeConditionVariable(std::ptr::addr_of_mut!((*this).cv).cast());
    }
    this
}

pub(super) unsafe extern "win64" fn condvar_dtor(_this: *mut ConcrtConditionVariable) {}

pub(super) unsafe extern "win64" fn condvar_wait_for(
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

pub(super) unsafe extern "win64" fn condvar_wait(
    this: *mut ConcrtConditionVariable,
    cs: *mut ConcrtCriticalSection,
) {
    let _ = condvar_wait_for(this, cs, INFINITE);
}

pub(super) unsafe extern "win64" fn condvar_notify_one(this: *mut ConcrtConditionVariable) {
    if this.is_null() {
        return;
    }
    let srw = std::ptr::addr_of_mut!((*this).srw).cast();
    let cv = std::ptr::addr_of_mut!((*this).cv).cast();
    AcquireSRWLockExclusive(srw);
    WakeConditionVariable(cv);
    ReleaseSRWLockExclusive(srw);
}

pub(super) unsafe extern "win64" fn condvar_notify_all(this: *mut ConcrtConditionVariable) {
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

unsafe extern "win64" fn spin_wait_default_ctor_yield(this: *mut SpinWait) {
    let yf = context_yield as *const () as usize;
    crate::register_native_va(yf as u64, yf);
    spin_wait_ctor_yield(this, yf);
}

unsafe extern "win64" fn spin_wait_default_ctor(this: *mut SpinWait) {
    let yf = context_yield as *const () as usize;
    crate::register_native_va(yf as u64, yf);
    spin_wait_ctor(this, yf);
}

// Both template specializations hold only counters and a borrowed callback.
// Moving has the same memberwise semantics as copying these scalar members.
unsafe extern "win64" fn spin_wait_assign(
    this: *mut SpinWait,
    rhs: *const SpinWait,
) -> *mut SpinWait {
    if !this.is_null() && !rhs.is_null() {
        this.write_unaligned(rhs.read_unaligned());
    }
    this
}

unsafe extern "win64" fn spin_wait_move_assign(
    this: *mut SpinWait,
    rhs: *mut SpinWait,
) -> *mut SpinWait {
    spin_wait_assign(this, rhs)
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

// Wine 12.0-rc2 dlls/msvcrt/concurrency.c, SpinWait__SpinOnce, and
// dlls/msvcr100/tests/msvcr100.c, test__SpinWait. The first call consumes a
// spin. The false return resets the cycle so callers can retry after blocking.
unsafe extern "win64" fn spin_wait_spin_once(this: *mut SpinWait) -> u8 {
    if this.is_null() {
        return 0;
    }
    let mut sw = this.read_unaligned();
    if sw.state == SPINWAIT_INIT {
        spin_wait_reset(this);
        sw = this.read_unaligned();
    }
    match sw.state {
        SPINWAIT_SPIN => {
            std::hint::spin_loop();
            sw.spin = sw.spin.wrapping_sub(1);
            if sw.spin == 0 {
                sw.state = if sw.yield_enabled != 0 { SPINWAIT_YIELD } else { SPINWAIT_DONE };
            }
            this.write_unaligned(sw);
            1
        }
        SPINWAIT_YIELD => {
            sw.state = SPINWAIT_DONE;
            this.write_unaligned(sw);
            spin_wait_do_yield(this);
            1
        }
        _ => {
            spin_wait_reset(this);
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
    let t = create_host_timer(timer_tp_cb, this.cast());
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

// ---------------------------------------------------------------------------
// 7. Export table (Wine 11.23 and 12.0-rc2 x64 mangled names)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "?CreateResourceManager@Concurrency@@YAPEAUIResourceManager@1@XZ", ptr: Ptr(manager::vc14 as *const ()) },
    Export { name: "?_CleanupToken@_StructuredTaskCollection@details@Concurrency@@AEAAXXZ", ptr: Ptr(cancellation::cleanup as *const ()) },
    Export { name: "?_ConcRT_Trace@details@Concurrency@@YAXHPEB_WZZ", ptr: Ptr(diagnostic::concrt_trace as *const ()) },
    Export { name: "?_ConcRT_CoreAssert@details@Concurrency@@YAXPEBD0H@Z", ptr: Ptr(diagnostic::core_assert::<140> as *const ()) },
    Export { name: "?status_port@agent@Concurrency@@QEAAPEAV?$ISource@W4agent_status@Concurrency@@@2@XZ", ptr: Ptr(agent::status_port as *const ()) },
    // Allocator & global queries
    Export { name: "?Log2@details@Concurrency@@YAK_K@Z", ptr: Ptr(details_log2 as *const ()) },
    Export { name: "?GetSharedTimerQueue@details@Concurrency@@YAPEAXXZ", ptr: Ptr(shared_timer_queue as *const ()) },
    Export { name: "?NFS_Allocate@details@Concurrency@@YAPEAX_K0PEAX@Z", ptr: Ptr(cache::allocate as *const ()) },
    Export { name: "?NFS_Free@details@Concurrency@@YAXPEAX@Z", ptr: Ptr(cache::free as *const ()) },
    Export { name: "?NFS_GetLineSize@details@Concurrency@@YA_KXZ", ptr: Ptr(cache::line_size as *const ()) },
    Export { name: "?Alloc@Concurrency@@YAPEAX_K@Z", ptr: Ptr(concrt_alloc as *const ()) },
    Export { name: "?Free@Concurrency@@YAXPEAX@Z", ptr: Ptr(concrt_free as *const ()) },
    Export { name: "?set_task_execution_resources@Concurrency@@YAX_K@Z", ptr: Ptr(resources::set_mask as *const ()) },
    Export { name: "?set_task_execution_resources@Concurrency@@YAXGPEAU_GROUP_AFFINITY@@@Z", ptr: Ptr(resources::set_groups as *const ()) },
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
    Export { name: "?EnableTracing@Concurrency@@YAJXZ", ptr: Ptr(trace::deprecated_toggle as *const ()) },
    Export { name: "?DisableTracing@Concurrency@@YAJXZ", ptr: Ptr(trace::deprecated_toggle as *const ()) },
    Export { name: "?_GetConcRTTraceInfo@Concurrency@@YAPEBU_CONCRT_TRACE_INFO@details@1@XZ", ptr: Ptr(trace::info as *const ()) },
    Export { name: "?_Trace_agents@Concurrency@@YAXW4Agents_EventType@1@_JZZ", ptr: Ptr(trace::agents as *const ()) },
    Export { name: "?_Trace_ppl_function@Concurrency@@YAXAEBU_GUID@@EW4ConcRT_EventType@1@@Z", ptr: Ptr(trace::ppl as *const ()) },
    Export { name: "?_Byte_reverse_table@details@Concurrency@@3QBEB", ptr: Ptr(BYTE_REVERSE_TABLE.as_ptr().cast()) },
    Export { name: "?_GetCurrentInlineDepth@_StackGuard@details@Concurrency@@CAAEA_KXZ", ptr: Ptr(current_inline_depth as *const ()) },
    // Concurrent vector v4
    Export { name: "?_Segment_index_of@_Concurrent_vector_base_v4@details@Concurrency@@KA_K_K@Z", ptr: Ptr(vector::segment_index as *const ()) },
    Export { name: "??1_Concurrent_vector_base_v4@details@Concurrency@@IEAA@XZ", ptr: Ptr(vector::dtor as *const ()) },
    Export { name: "?_Internal_throw_exception@_Concurrent_vector_base_v4@details@Concurrency@@IEBAX_K@Z", ptr: Ptr(vector::throw_exception as *const ()) },
    Export { name: "?_Internal_capacity@_Concurrent_vector_base_v4@details@Concurrency@@IEBA_KXZ", ptr: Ptr(vector::capacity as *const ()) },
    Export { name: "?_Internal_reserve@_Concurrent_vector_base_v4@details@Concurrency@@IEAAX_K00@Z", ptr: Ptr(vector::reserve as *const ()) },
    Export { name: "?_Internal_clear@_Concurrent_vector_base_v4@details@Concurrency@@IEAA_KP6AXPEAX_K@Z@Z", ptr: Ptr(vector::clear as *const ()) },
    Export { name: "?_Internal_compact@_Concurrent_vector_base_v4@details@Concurrency@@IEAAPEAX_KPEAXP6AX10@ZP6AX1PEBX0@Z@Z", ptr: Ptr(vector::compact as *const ()) },
    Export { name: "?_Internal_copy@_Concurrent_vector_base_v4@details@Concurrency@@IEAAXAEBV123@_KP6AXPEAXPEBX1@Z@Z", ptr: Ptr(vector::copy as *const ()) },
    Export { name: "?_Internal_assign@_Concurrent_vector_base_v4@details@Concurrency@@IEAAXAEBV123@_KP6AXPEAX1@ZP6AX2PEBX1@Z5@Z", ptr: Ptr(vector::assign as *const ()) },
    Export { name: "?_Internal_grow_by@_Concurrent_vector_base_v4@details@Concurrency@@IEAA_K_K0P6AXPEAXPEBX0@Z2@Z", ptr: Ptr(vector::grow_by as *const ()) },
    Export { name: "?_Internal_grow_to_at_least_with_result@_Concurrent_vector_base_v4@details@Concurrency@@IEAA_K_K0P6AXPEAXPEBX0@Z2@Z", ptr: Ptr(vector::grow_to_at_least as *const ()) },
    Export { name: "?_Internal_push_back@_Concurrent_vector_base_v4@details@Concurrency@@IEAAPEAX_KAEA_K@Z", ptr: Ptr(vector::push_back as *const ()) },
    Export { name: "?_Internal_resize@_Concurrent_vector_base_v4@details@Concurrency@@IEAAX_K00P6AXPEAX0@ZP6AX1PEBX0@Z3@Z", ptr: Ptr(vector::resize as *const ()) },
    Export { name: "?_Internal_swap@_Concurrent_vector_base_v4@details@Concurrency@@IEAAXAEAV123@@Z", ptr: Ptr(vector::swap as *const ()) },
    // Concurrent queue v4
    Export { name: "??0_Concurrent_queue_iterator_base_v4@details@Concurrency@@IEAA@AEBV_Concurrent_queue_base_v4@12@@Z", ptr: Ptr(queue::iterator_ctor as *const ()) },
    Export { name: "??1_Concurrent_queue_iterator_base_v4@details@Concurrency@@IEAA@XZ", ptr: Ptr(queue::iterator_dtor as *const ()) },
    Export { name: "?_Assign@_Concurrent_queue_iterator_base_v4@details@Concurrency@@IEAAXAEBV123@@Z", ptr: Ptr(queue::iterator_assign as *const ()) },
    Export { name: "?_Advance@_Concurrent_queue_iterator_base_v4@details@Concurrency@@IEAAXXZ", ptr: Ptr(queue::iterator_advance as *const ()) },
    Export { name: "??0_Concurrent_queue_base_v4@details@Concurrency@@IEAA@_K@Z", ptr: Ptr(queue::ctor as *const ()) },
    Export { name: "??1_Concurrent_queue_base_v4@details@Concurrency@@MEAA@XZ", ptr: Ptr(queue::dtor as *const ()) },
    Export { name: "?_Internal_throw_exception@_Concurrent_queue_base_v4@details@Concurrency@@IEBAXXZ", ptr: Ptr(queue::throw_exception as *const ()) },
    Export { name: "?_Internal_empty@_Concurrent_queue_base_v4@details@Concurrency@@IEBA_NXZ", ptr: Ptr(queue::empty as *const ()) },
    Export { name: "?_Internal_size@_Concurrent_queue_base_v4@details@Concurrency@@IEBA_KXZ", ptr: Ptr(queue::size as *const ()) },
    Export { name: "?_Internal_push@_Concurrent_queue_base_v4@details@Concurrency@@IEAAXPEBX@Z", ptr: Ptr(queue::push as *const ()) },
    Export { name: "?_Internal_move_push@_Concurrent_queue_base_v4@details@Concurrency@@IEAAXPEAX@Z", ptr: Ptr(queue::move_push as *const ()) },
    Export { name: "?_Internal_pop_if_present@_Concurrent_queue_base_v4@details@Concurrency@@IEAA_NPEAX@Z", ptr: Ptr(queue::pop_if_present as *const ()) },
    Export { name: "?_Internal_finish_clear@_Concurrent_queue_base_v4@details@Concurrency@@IEAAXXZ", ptr: Ptr(queue::finish_clear as *const ()) },
    Export { name: "?_Internal_swap@_Concurrent_queue_base_v4@details@Concurrency@@IEAAXAEAV123@@Z", ptr: Ptr(queue::swap as *const ()) },
    // Context & _Context
    Export { name: "??_F_Context@details@Concurrency@@QEAAXXZ", ptr: Ptr(details_context_default_ctor as *const ()) },
    Export { name: "??0_Context@details@Concurrency@@QEAA@PEAVContext@2@@Z", ptr: Ptr(details_context_ctor as *const ()) },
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
    Export { name: "?current@location@Concurrency@@SA?AV12@XZ", ptr: Ptr(location::current as *const ()) },
    Export { name: "?_Current_node@location@Concurrency@@SA?AV12@XZ", ptr: Ptr(location::current_node as *const ()) },
    Export { name: "?from_numa_node@location@Concurrency@@SA?AV12@G@Z", ptr: Ptr(location::from_numa_node as *const ()) },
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
    Export { name: "??0_ReentrantLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(locks::reentrant_ctor as *const ()) },
    Export { name: "?_Acquire@_ReentrantLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(locks::reentrant_acquire as *const ()) },
    Export { name: "?_TryAcquire@_ReentrantLock@details@Concurrency@@QEAA_NXZ", ptr: Ptr(locks::reentrant_try_acquire as *const ()) },
    Export { name: "?_Release@_ReentrantLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(locks::reentrant_release as *const ()) },
    Export { name: "??0_SpinLock@details@Concurrency@@QEAA@AECJ@Z", ptr: Ptr(locks::spin_lock_ctor as *const ()) },
    Export { name: "??1_SpinLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(locks::spin_lock_dtor as *const ()) },
    Export { name: "??0_ReaderWriterLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(details_rwl_ctor as *const ()) },
    Export { name: "?_AcquireRead@_ReaderWriterLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(details_rwl_acquire_read as *const ()) },
    Export { name: "?_AcquireWrite@_ReaderWriterLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(details_rwl_acquire_write as *const ()) },
    Export { name: "?_TryAcquireWrite@_ReaderWriterLock@details@Concurrency@@QEAA_NXZ", ptr: Ptr(details_rwl_try_acquire_write as *const ()) },
    Export { name: "?_ReleaseRead@_ReaderWriterLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(details_rwl_release_read as *const ()) },
    Export { name: "?_ReleaseWrite@_ReaderWriterLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(details_rwl_release_write as *const ()) },
    // _Condition_variable
    Export { name: "??0_Condition_variable@details@Concurrency@@QEAA@XZ", ptr: Ptr(condvar_ctor as *const ()) },
    Export { name: "??1_Condition_variable@details@Concurrency@@QEAA@XZ", ptr: Ptr(condvar_dtor as *const ()) },
    Export { name: "?wait@_Condition_variable@details@Concurrency@@QEAAXAEAVcritical_section@3@@Z", ptr: Ptr(condvar_wait as *const ()) },
    Export { name: "?wait_for@_Condition_variable@details@Concurrency@@QEAA_NAEAVcritical_section@3@I@Z", ptr: Ptr(condvar_wait_for as *const ()) },
    Export { name: "?notify_one@_Condition_variable@details@Concurrency@@QEAAXXZ", ptr: Ptr(condvar_notify_one as *const ()) },
    Export { name: "?notify_all@_Condition_variable@details@Concurrency@@QEAAXXZ", ptr: Ptr(condvar_notify_all as *const ()) },
    // _SpinWait<0/1>
    Export { name: "??4?$_SpinWait@$00@details@Concurrency@@QEAAAEAV012@AEBV012@@Z", ptr: Ptr(spin_wait_assign as *const ()) },
    Export { name: "??4?$_SpinWait@$00@details@Concurrency@@QEAAAEAV012@$$QEAV012@@Z", ptr: Ptr(spin_wait_move_assign as *const ()) },
    Export { name: "??4?$_SpinWait@$0A@@details@Concurrency@@QEAAAEAV012@AEBV012@@Z", ptr: Ptr(spin_wait_assign as *const ()) },
    Export { name: "??4?$_SpinWait@$0A@@details@Concurrency@@QEAAAEAV012@$$QEAV012@@Z", ptr: Ptr(spin_wait_move_assign as *const ()) },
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
    // Agent lifecycle, synchronous status and terminal waits.
    Export { name: "??0agent@Concurrency@@QEAA@AEAVScheduleGroup@1@@Z", ptr: Ptr(agent::ctor_group as *const ()) },
    Export { name: "??0agent@Concurrency@@QEAA@AEAVScheduler@1@@Z", ptr: Ptr(agent::ctor_scheduler as *const ()) },
    Export { name: "??0agent@Concurrency@@QEAA@XZ", ptr: Ptr(agent::ctor as *const ()) },
    Export { name: "??1agent@Concurrency@@UEAA@XZ", ptr: Ptr(agent::dtor as *const ()) },
    Export { name: "?cancel@agent@Concurrency@@QEAA_NXZ", ptr: Ptr(agent::cancel as *const ()) },
    Export { name: "?done@agent@Concurrency@@IEAA_NXZ", ptr: Ptr(agent::done as *const ()) },
    Export { name: "?start@agent@Concurrency@@QEAA_NXZ", ptr: Ptr(agent::start as *const ()) },
    Export { name: "?status@agent@Concurrency@@QEAA?AW4agent_status@2@XZ", ptr: Ptr(agent::status as *const ()) },
    Export { name: "?wait@agent@Concurrency@@SA?AW4agent_status@2@PEAV12@I@Z", ptr: Ptr(agent::wait as *const ()) },
    Export { name: "?wait_for_all@agent@Concurrency@@SAX_KPEAPEAV12@PEAW4agent_status@2@I@Z", ptr: Ptr(agent::wait_for_all as *const ()) },
    Export { name: "?wait_for_one@agent@Concurrency@@SAX_KPEAPEAV12@AEAW4agent_status@2@AEA_KI@Z", ptr: Ptr(agent::wait_for_one as *const ()) },
    // Shared VC12 / ConcRT structured task ABI.
    Export { name: "??0_Cancellation_beacon@details@Concurrency@@QEAA@XZ", ptr: Ptr(crate::msvcrt::tasks::m120_cancel_beacon_ctor as *const ()) },
    Export { name: "??0_StructuredTaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z", ptr: Ptr(crate::msvcrt::tasks::m120_stc_ctor as *const ()) },
    Export { name: "??1_Cancellation_beacon@details@Concurrency@@QEAA@XZ", ptr: Ptr(crate::msvcrt::tasks::m120_cancel_beacon_dtor as *const ()) },
    Export { name: "??1_StructuredTaskCollection@details@Concurrency@@QEAA@XZ", ptr: Ptr(crate::msvcrt::tasks::m120_stc_dtor as *const ()) },
    Export { name: "?_Abort@_StructuredTaskCollection@details@Concurrency@@AEAAXXZ", ptr: Ptr(crate::msvcrt::tasks::m120_stc_abort as *const ()) },
    Export { name: "?_Cancel@_StructuredTaskCollection@details@Concurrency@@QEAAXXZ", ptr: Ptr(crate::msvcrt::tasks::m120_stc_cancel as *const ()) },
    Export { name: "?_CheckTaskCollection@_UnrealizedChore@details@Concurrency@@IEAAXXZ", ptr: Ptr(crate::msvcrt::tasks::m120_chore_check as *const ()) },
    Export { name: "?_Confirm_cancel@_Cancellation_beacon@details@Concurrency@@QEAA_NXZ", ptr: Ptr(crate::msvcrt::tasks::m120_cancel_beacon_confirm as *const ()) },
    Export { name: "?_IsCanceling@_StructuredTaskCollection@details@Concurrency@@QEAA_NXZ", ptr: Ptr(crate::msvcrt::tasks::m120_stc_is_canceling as *const ()) },
    Export { name: "?_RunAndWait@_StructuredTaskCollection@details@Concurrency@@QEAA?AW4_TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z", ptr: Ptr(crate::msvcrt::tasks::m120_stc_run_and_wait as *const ()) },
    Export { name: "?_Schedule@_StructuredTaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z", ptr: Ptr(crate::msvcrt::tasks::m120_stc_schedule as *const ()) },
    Export { name: "?_Schedule@_StructuredTaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z", ptr: Ptr(crate::msvcrt::tasks::m120_stc_schedule_loc as *const ()) },
    // Unstructured collections share the VC12 task executor.
    Export { name: "??0_TaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z", ptr: Ptr(crate::msvcrt::tasks::tc_ctor_token as *const ()) },
    Export { name: "??0_TaskCollection@details@Concurrency@@QEAA@XZ", ptr: Ptr(crate::msvcrt::tasks::tc_ctor as *const ()) },
    Export { name: "??1_TaskCollection@details@Concurrency@@QEAA@XZ", ptr: Ptr(crate::msvcrt::tasks::tc_dtor as *const ()) },
    Export { name: "?_Cancel@_TaskCollection@details@Concurrency@@QEAAXXZ", ptr: Ptr(crate::msvcrt::tasks::tc_cancel as *const ()) },
    Export { name: "?_IsCanceling@_TaskCollection@details@Concurrency@@QEAA_NXZ", ptr: Ptr(crate::msvcrt::tasks::tc_is_canceling as *const ()) },
    Export { name: "?_RunAndWait@_TaskCollection@details@Concurrency@@QEAA?AW4_TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z", ptr: Ptr(crate::msvcrt::tasks::tc_run_and_wait as *const ()) },
    Export { name: "?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z", ptr: Ptr(crate::msvcrt::tasks::tc_schedule as *const ()) },
    Export { name: "?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z", ptr: Ptr(crate::msvcrt::tasks::tc_schedule_loc as *const ()) },
    Export { name: "?_Destroy@_AsyncTaskCollection@details@Concurrency@@EEAAXXZ", ptr: Ptr(crate::msvcrt::tasks::async_destroy as *const ()) },
    Export { name: "?_NewCollection@_AsyncTaskCollection@details@Concurrency@@SAPEAV123@PEAV_CancellationTokenState@23@@Z", ptr: Ptr(crate::msvcrt::tasks::async_new as *const ()) },
    // Exception constructors preserve derived RTTI and own a copy of the message.
    Export { name: "??0bad_target@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<BadTarget> as *const ()) },
    Export { name: "??0bad_target@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<BadTarget> as *const ()) },
    Export { name: "??0context_self_unblock@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<ContextSelfUnblock> as *const ()) },
    Export { name: "??0context_self_unblock@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<ContextSelfUnblock> as *const ()) },
    Export { name: "??0context_unblock_unbalanced@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<ContextUnblockUnbalanced> as *const ()) },
    Export { name: "??0context_unblock_unbalanced@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<ContextUnblockUnbalanced> as *const ()) },
    Export { name: "??0default_scheduler_exists@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<DefaultSchedulerExists> as *const ()) },
    Export { name: "??0default_scheduler_exists@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<DefaultSchedulerExists> as *const ()) },
    Export { name: "??0improper_lock@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<ImproperLock> as *const ()) },
    Export { name: "??0improper_lock@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<ImproperLock> as *const ()) },
    Export { name: "??0improper_scheduler_attach@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<ImproperSchedulerAttach> as *const ()) },
    Export { name: "??0improper_scheduler_attach@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<ImproperSchedulerAttach> as *const ()) },
    Export { name: "??0improper_scheduler_detach@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<ImproperSchedulerDetach> as *const ()) },
    Export { name: "??0improper_scheduler_detach@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<ImproperSchedulerDetach> as *const ()) },
    Export { name: "??0improper_scheduler_reference@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<ImproperSchedulerReference> as *const ()) },
    Export { name: "??0improper_scheduler_reference@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<ImproperSchedulerReference> as *const ()) },
    Export { name: "??0invalid_link_target@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<InvalidLinkTarget> as *const ()) },
    Export { name: "??0invalid_link_target@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<InvalidLinkTarget> as *const ()) },
    Export { name: "??0invalid_multiple_scheduling@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<InvalidMultipleScheduling> as *const ()) },
    Export { name: "??0invalid_multiple_scheduling@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<InvalidMultipleScheduling> as *const ()) },
    Export { name: "??0invalid_oversubscribe_operation@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<InvalidOversubscribeOperation> as *const ()) },
    Export { name: "??0invalid_oversubscribe_operation@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<InvalidOversubscribeOperation> as *const ()) },
    Export { name: "??0invalid_scheduler_policy_key@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<InvalidSchedulerPolicyKey> as *const ()) },
    Export { name: "??0invalid_scheduler_policy_key@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<InvalidSchedulerPolicyKey> as *const ()) },
    Export { name: "??0invalid_scheduler_policy_thread_specification@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<InvalidSchedulerPolicyThreadSpecification> as *const ()) },
    Export { name: "??0invalid_scheduler_policy_thread_specification@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<InvalidSchedulerPolicyThreadSpecification> as *const ()) },
    Export { name: "??0invalid_scheduler_policy_value@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<InvalidSchedulerPolicyValue> as *const ()) },
    Export { name: "??0invalid_scheduler_policy_value@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<InvalidSchedulerPolicyValue> as *const ()) },
    Export { name: "??0message_not_found@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<MessageNotFound> as *const ()) },
    Export { name: "??0message_not_found@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<MessageNotFound> as *const ()) },
    Export { name: "??0missing_wait@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<MissingWait> as *const ()) },
    Export { name: "??0missing_wait@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<MissingWait> as *const ()) },
    Export { name: "??0nested_scheduler_missing_detach@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<NestedSchedulerMissingDetach> as *const ()) },
    Export { name: "??0nested_scheduler_missing_detach@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<NestedSchedulerMissingDetach> as *const ()) },
    Export { name: "??0operation_timed_out@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<OperationTimedOut> as *const ()) },
    Export { name: "??0operation_timed_out@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<OperationTimedOut> as *const ()) },
    Export { name: "??0scheduler_not_attached@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<SchedulerNotAttached> as *const ()) },
    Export { name: "??0scheduler_not_attached@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<SchedulerNotAttached> as *const ()) },
    Export { name: "??0unsupported_os@Concurrency@@QEAA@XZ", ptr: Ptr(default_ctor::<UnsupportedOs> as *const ()) },
    Export { name: "??0unsupported_os@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(message_ctor::<UnsupportedOs> as *const ()) },
    Export { name: "??0scheduler_worker_creation_error@Concurrency@@QEAA@J@Z", ptr: Ptr(worker_error_ctor as *const ()) },
    Export { name: "??0scheduler_worker_creation_error@Concurrency@@QEAA@PEBDJ@Z", ptr: Ptr(worker_error_ctor_name as *const ()) },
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
    fn details_context_borrows_and_dispatches_foreign_vtable() {
        // The native fallback invokes a full eight-slot dispatcher. Match
        // that ABI and leave garbage above AL to check the C++ bool return.
        unsafe extern "win64" fn blocked(
            ctx: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            0xab00 | (ctx as *const u8).add(8).read() as u64
        }
        unsafe {
            type Ctor = unsafe extern "win64" fn(*mut DetailsContext, *mut ExternalContext) -> *mut DetailsContext;
            let _: Ctor = details_context_ctor;
            let ctor: Ctor = std::mem::transmute(
                crate::lookup("concrt140.dll", "??0_Context@details@Concurrency@@QEAA@PEAVContext@2@@Z").unwrap(),
            );
            let mut storage = [0xa5u8; 10];
            let wrapper = storage.as_mut_ptr().add(1).cast();
            let mut foreign = [0u8; 10];
            let ctx = foreign.as_mut_ptr().add(1).cast::<ExternalContext>();
            let mut vtable = [0usize; 5];
            vtable[4] = blocked as *const () as usize;
            crate::register_native_va(vtable[4] as u64, vtable[4]);
            ctx.cast::<*const usize>().write_unaligned(vtable.as_ptr());
            assert_eq!(ctor(wrapper, ctx), wrapper);
            assert_eq!(details_context_is_sync_blocked(wrapper), 0);
            ctx.cast::<u8>().add(8).write(1);
            assert_eq!(details_context_is_sync_blocked(wrapper), 1);
            type DefaultCtor = unsafe extern "win64" fn(*mut DetailsContext);
            let _: DefaultCtor = details_context_default_ctor;
            let default_ctor: DefaultCtor = std::mem::transmute(
                crate::lookup("concrt140.dll", "??_F_Context@details@Concurrency@@QEAAXXZ").unwrap(),
            );
            default_ctor(wrapper);
            assert!(wrapper.read_unaligned().ctx.is_null());
            assert_eq!(details_context_is_sync_blocked(wrapper), 0);
            assert_eq!((storage[0], storage[9]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn stack_guard_depth_is_a_thread_local_reference() {
        unsafe {
            let depth: unsafe extern "win64" fn() -> *mut usize = current_inline_depth;
            assert_eq!(
                crate::lookup("concrt140.dll", "?_GetCurrentInlineDepth@_StackGuard@details@Concurrency@@CAAEA_KXZ"),
                Some(depth as *const ())
            );
            let local = depth();
            assert_eq!(local, std::ptr::addr_of_mut!((*get_current_context()).inline_depth));
            let original = local.read_unaligned();
            local.write_unaligned(9);
            assert_eq!(depth(), local);
            let worker = std::thread::spawn(move || {
                let peer = depth();
                assert_eq!(peer.read_unaligned(), 0);
                peer.write_unaligned(13);
                assert_eq!(depth().read_unaligned(), 13);
                peer as usize
            });
            assert_ne!(worker.join().unwrap(), local as usize);
            assert_eq!(depth().read_unaligned(), 9);
            local.write_unaligned(original);
        }
    }

    #[test]
    fn details_rwl_readers_exclude_writers_and_writer_releases() {
        unsafe {
            type LockFn = unsafe extern "win64" fn(*mut DetailsReaderWriterLock);
            let read: LockFn = details_rwl_acquire_read;
            let write: LockFn = details_rwl_acquire_write;
            let release_read: LockFn = details_rwl_release_read;
            let release_write: LockFn = details_rwl_release_write;
            let try_write: unsafe extern "win64" fn(*mut DetailsReaderWriterLock) -> u8 =
                details_rwl_try_acquire_write;
            for (name, address) in [
                ("?_AcquireRead@_ReaderWriterLock@details@Concurrency@@QEAAXXZ", read as *const ()),
                ("?_AcquireWrite@_ReaderWriterLock@details@Concurrency@@QEAAXXZ", write as *const ()),
                ("?_ReleaseRead@_ReaderWriterLock@details@Concurrency@@QEAAXXZ", release_read as *const ()),
                ("?_ReleaseWrite@_ReaderWriterLock@details@Concurrency@@QEAAXXZ", release_write as *const ()),
                ("?_TryAcquireWrite@_ReaderWriterLock@details@Concurrency@@QEAA_NXZ", try_write as *const ()),
            ] {
                assert_eq!(crate::lookup("concrt140.dll", name), Some(address));
            }
            assert_eq!(try_write(std::ptr::null_mut()), 0);
            let mut bytes = [0xacu8; 10];
            let lock = details_rwl_ctor(bytes.as_mut_ptr().add(1).cast());
            read(lock);
            assert_eq!(lock.read_unaligned().state, 1);
            let addr = lock as usize;
            std::thread::spawn(move || {
                let peer = addr as *mut DetailsReaderWriterLock;
                read(peer);
                assert_eq!(try_write(peer), 0);
                release_read(peer);
            }).join().unwrap();
            assert_eq!(try_write(lock), 0);
            release_read(lock);
            assert_eq!(try_write(lock), 1);
            assert_eq!(lock.read_unaligned().state, -1);
            assert_eq!(lock.read_unaligned().writers, 1);
            assert_eq!(try_write(lock), 0);
            release_write(lock);
            write(lock);
            release_write(lock);
            assert_eq!(lock.read_unaligned().state, 0);
            assert_eq!(lock.read_unaligned().writers, 0);
            assert_eq!((bytes[0], bytes[9]), (0xac, 0xac));
        }
    }

    #[test]
    fn spin_wait_consumes_initial_spin_and_resets_after_block() {
        static YIELDS: AtomicU32 = AtomicU32::new(0);
        unsafe extern "win64" fn yielded() {
            YIELDS.fetch_add(1, Ordering::Relaxed);
        }
        let _: unsafe extern "win64" fn(*mut SpinWait) = spin_wait_default_ctor;
        let _: unsafe extern "win64" fn(*mut SpinWait) = spin_wait_default_ctor_yield;
        unsafe {
            assert_eq!(spin_wait_spin_once(std::ptr::null_mut()), 0);
            let callback = yielded as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            let count = concrt_spin_count_value();
            for enabled in [true, false] {
                let mut bytes = [0x6du8; 26];
                let object = bytes.as_mut_ptr().add(1).cast::<SpinWait>();
                let ctor = if enabled { spin_wait_ctor_yield } else { spin_wait_ctor };
                ctor(object, callback);
                if count != 0 {
                    assert_eq!(spin_wait_spin_once(object), 1);
                    assert_eq!(object.read_unaligned().spin, count - 1);
                }
                YIELDS.store(0, Ordering::Relaxed);
                ctor(object, callback);
                spin_wait_set_spin_count(object, 2);
                assert_eq!(spin_wait_spin_once(object), 1);
                assert_eq!(object.read_unaligned().spin, 1);
                assert_eq!(spin_wait_spin_once(object), 1);
                assert_eq!(object.read_unaligned().spin, 0);
                assert_eq!(YIELDS.load(Ordering::Relaxed), 0);
                if enabled {
                    assert_eq!(spin_wait_spin_once(object), 1);
                }
                assert_eq!(spin_wait_spin_once(object), 0);
                assert_eq!(YIELDS.load(Ordering::Relaxed), u32::from(enabled));
                assert_eq!(object.read_unaligned().spin, count);
                assert_eq!(spin_wait_spin_once(object), 1);
                assert_eq!((bytes[0], bytes[25]), (0x6d, 0x6d));
            }
        }
    }

    #[test]
    fn spin_wait_copy_and_move_preserve_each_specialization() {
        unsafe {
            let copy: unsafe extern "win64" fn(*mut SpinWait, *const SpinWait) -> *mut SpinWait =
                spin_wait_assign;
            let move_from: unsafe extern "win64" fn(*mut SpinWait, *mut SpinWait) -> *mut SpinWait =
                spin_wait_move_assign;
            assert_eq!(size_of::<SpinWait>(), 24);
            for (enabled, suffix) in [(0, "$0A@"), (1, "$00")] {
                let prefix = format!("??4?$_SpinWait@{suffix}@details@Concurrency@@QEAAAEAV012@");
                assert_eq!(crate::lookup("concrt140.dll", &(prefix.clone() + "AEBV012@@Z")), Some(copy as *const ()));
                assert_eq!(crate::lookup("concrt140.dll", &(prefix + "$$QEAV012@@Z")), Some(move_from as *const ()));
                let mut src = [0u8; 25];
                let mut dst = [0xabu8; 26];
                let rhs = src.as_mut_ptr().add(1).cast();
                let this = dst.as_mut_ptr().add(1).cast();
                let yield_fn = context_yield as *const () as usize;
                if enabled == 1 {
                    spin_wait_ctor_yield(rhs, yield_fn);
                } else {
                    spin_wait_ctor(rhs, yield_fn);
                }
                spin_wait_set_spin_count(rhs, 2);
                assert_eq!(copy(this, rhs), this);
                assert_eq!(spin_wait_spin_once(this), 1);
                assert_eq!(this.read_unaligned().spin, 1);
                assert_eq!(move_from(this, rhs), this);
                assert_eq!(move_from(this, this), this);
                let value = this.read_unaligned();
                assert_eq!((value.spin, value.yield_enabled, value.state), (2, enabled, SPINWAIT_SPIN));
                assert_eq!(value.yield_func, yield_fn);
                assert_eq!((dst[0], dst[25]), (0xab, 0xab));
            }
        }
    }

    #[test]
    fn resource_helpers_use_win64_widths_and_a_live_shared_timer_queue() {
        use crate::kernel32::threadpool::{
            ChangeTimerQueueTimer, CreateTimerQueueTimer, DeleteTimerQueueTimer,
        };
        use crate::types::INVALID_HANDLE_VALUE;
        use std::ptr::null_mut;

        unsafe extern "win64" fn unused(_: *mut c_void, _: u8) {}

        let _: unsafe extern "win64" fn(usize) -> u32 = details_log2;
        let _: unsafe extern "win64" fn() -> HANDLE = shared_timer_queue;
        assert_eq!(crate::lookup("concrt140.dll", "?Log2@details@Concurrency@@YAK_K@Z"), Some(details_log2 as *const ()));
        assert_eq!(crate::lookup("concrt140.dll", "?GetSharedTimerQueue@details@Concurrency@@YAPEAXXZ"), Some(shared_timer_queue as *const ()));
        unsafe {
            for (value, expected) in [(1, 0), (7, 2), (8, 3), (1usize << 40, 40), (usize::MAX, 63)] {
                assert_eq!(details_log2(value), expected);
            }
            let q = shared_timer_queue();
            assert!(!q.is_null());
            assert_eq!(q as usize, std::thread::spawn(|| shared_timer_queue() as usize).join().unwrap());
            let mut timer = null_mut();
            assert_eq!(CreateTimerQueueTimer(&mut timer, q, Some(unused), null_mut(), 60_000, 0, 0), TRUE);
            assert_eq!(ChangeTimerQueueTimer(q, timer, 60_000, 0), TRUE);
            assert_eq!(DeleteTimerQueueTimer(q, timer, INVALID_HANDLE_VALUE), TRUE);
            assert_eq!(ChangeTimerQueueTimer(q, timer, 60_000, 0), FALSE);
            assert_eq!(q, shared_timer_queue());
        }
    }

    #[test]
    fn resource_manager_ids_are_unique_and_do_not_attach_the_caller() {
        for (name, func) in [
            ("?GetExecutionContextId@Concurrency@@YAIXZ", concrt_get_execution_context_id as unsafe extern "win64" fn() -> u32),
            ("?GetSchedulerId@Concurrency@@YAIXZ", concrt_get_scheduler_id),
        ] {
            assert_eq!(crate::lookup("concrt140.dll", name), Some(func as *const ()));
        }
        for (processors, expected) in [(5, 11), (6, 19), (10, 37), (34, 73), (37, 151), (76, 281), (160, 281)] {
            assert_eq!(combinable_buckets(processors), expected);
        }
        let counter = AtomicU32::new(u32::MAX);
        assert_eq!(next_id(&counter), 1);
        std::thread::spawn(|| unsafe {
            assert_eq!(concrt_get_combinable_size(), 11);
            let ctx = concrt_get_execution_context_id();
            let sched = concrt_get_scheduler_id();
            assert_ne!(ctx, concrt_get_execution_context_id());
            assert_ne!(sched, concrt_get_scheduler_id());
            assert_eq!(context_id(), u32::MAX);
            assert_eq!(current_scheduler_id(), u32::MAX);
            current_scheduler_get();
            assert_ne!(context_id(), ctx);
            assert_ne!(current_scheduler_id(), sched);
            assert_ne!(context_id(), concrt_get_execution_context_id());
            assert_ne!(current_scheduler_id(), concrt_get_scheduler_id());
            assert_eq!(concrt_get_os_version(), 6);
        }).join().unwrap();
    }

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
