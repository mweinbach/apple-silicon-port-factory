//! User-mode synchronization primitives whose state lives in Windows-owned
//! memory: CRITICAL_SECTION, SRWLOCK, CONDITION_VARIABLE, INIT_ONCE,
//! WaitOnAddress, SYNCHRONIZATION_BARRIER, SLIST.
//!
//! Barrier, critical section and list API contracts adapted from Wine 12.0-rc2,
//! dlls/{kernel32,kernelbase,ntdll}/sync.c (LGPL-2.1-or-later).
//! Copyright 1996, 1997, 1998 Marcus Meissner
//! Copyright 1997, 1998, 1999 Alexandre Julliard
//! Copyright 1999, 2000 Juergen Schmied
//! Copyright 2003 Eric Pouech
//!
//! Contended blocking uses a sharded, 128-byte cache-line-aligned intrusive
//! wait table (`AddrWaitTable`) backed by each thread's own 128B-aligned
//! [`crate::park::Parker`] (`__ulock_wait` / `__ulock_wake`), eliminating
//! `parking_lot_core`'s macOS `pthread_cond` / `pthread_mutex` syscall overhead
//! and 64-byte bucket false sharing.

use crate::park::{self, Parker, WordLock};
use crate::types::*;
use std::cell::UnsafeCell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Sharded 128B-aligned intrusive wait table backed by per-thread `__ulock`
// ---------------------------------------------------------------------------

const WAIT_BUCKET_BITS: u32 = 10;
const WAIT_BUCKETS: usize = 1 << WAIT_BUCKET_BITS; // 1024 buckets * 128 B = 128 KiB
const MAX_CONCURRENT_WAIT_SPINNERS: u32 = 2;

const TOKEN_DEFAULT: u8 = 0;
const TOKEN_SRW_READER: u8 = 1;
const TOKEN_SRW_WRITER: u8 = 2;
const TOKEN_CV: u8 = 3;

const UNPARK_DEFAULT: u8 = 0;
const UNPARK_ALLOW_READER: u8 = 1;
const UNPARK_WRITER_HANDOFF: u8 = 2;
const UNPARK_WRITER_IN_FLIGHT: u8 = 3;

/// Enable wait morphing from `SleepConditionVariableSRW` (exclusive, infinite)
/// directly onto the associated `SRWLOCK`'s wait queue on `Wake*ConditionVariable`
/// (`PORT_CV_REQUEUE=0` disables for A/B profiling).
#[inline(always)]
fn cv_requeue_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("PORT_CV_REQUEUE")
            .ok()
            .is_some_and(|v| v.trim() == "0")
    })
}

thread_local! {
    static SYNC_PARKER: Arc<Parker> = Arc::new(Parker::new());
}

#[inline]
fn try_claim_spinner(spinners: &AtomicU32) -> bool {
    let mut cur = spinners.load(Relaxed);
    while cur < MAX_CONCURRENT_WAIT_SPINNERS {
        match spinners.compare_exchange_weak(cur, cur + 1, Acquire, Relaxed) {
            Ok(_) => return true,
            Err(v) => cur = v,
        }
    }
    false
}

/// Stack-allocated doubly-linked intrusive waiter node.
///
/// SAFETY: All non-atomic fields are owned exclusively by the enclosing bucket's
/// `WordLock` while `in_queue == true`. A waker writes `unpark_token`,
/// `requeued`, `cv_accounted`, clones `Arc<Parker>`, unlinks the node, and then
/// stores `in_queue = false` with `Release` ordering. Once the waiter observes
/// `in_queue.load(Acquire) == false`, it regains exclusive ownership of the node
/// without re-acquiring the bucket lock.
struct WaitNode {
    prev: *mut WaitNode,
    next: *mut WaitNode,
    key: usize,
    requeue_srw: usize,
    parker: *const Parker,
    park_token: u8,
    unpark_token: u8,
    requeued: bool,
    cv_accounted: bool,
    in_queue: AtomicBool,
    bucket_idx: AtomicU16,
    wake_info: crate::wait_trace::WakeInfo,
}

impl WaitNode {
    #[inline]
    const fn new(
        key: usize,
        park_token: u8,
        requeue_srw: usize,
        bucket_idx: u16,
        parker: *const Parker,
    ) -> Self {
        Self {
            prev: std::ptr::null_mut(),
            next: std::ptr::null_mut(),
            key,
            requeue_srw,
            parker,
            park_token,
            unpark_token: UNPARK_DEFAULT,
            requeued: false,
            cv_accounted: false,
            in_queue: AtomicBool::new(false),
            bucket_idx: AtomicU16::new(bucket_idx),
            wake_info: crate::wait_trace::WakeInfo::empty(),
        }
    }
}

/// Cache-line-aligned (128 B on Apple Silicon) wait bucket preventing false
/// sharing between unrelated addresses.
#[repr(align(128))]
struct AddrBucket {
    lock: WordLock,
    /// Number of waiters currently queued (or validating) in this bucket.
    /// Zero allows lock-free zero-waiter wakes after a `SeqCst` fence.
    waiters: AtomicU32,
    /// Active spinners on addresses hashing to this bucket (capped at 2).
    spinners: AtomicU32,
    head: UnsafeCell<*mut WaitNode>,
    tail: UnsafeCell<*mut WaitNode>,
    /// 64-bit per-bucket Bloom mask of keys currently queued (or validating) in
    /// this bucket, reducing false-positive zero-waiter bucket locks by ~64x.
    bloom: AtomicU64,
    /// Key of the single `SRWLOCK` writer wake currently in flight for this bucket
    /// (`0` = none), coalescing barging-burst wakes into at most one waking writer.
    srw_waking_key: AtomicUsize,
}

unsafe impl Sync for AddrBucket {}

#[inline(always)]
fn key_bloom_bit(key: usize) -> u64 {
    1u64 << ((key.wrapping_mul(0x517C_C1B7_2722_0A95) >> 58) & 63)
}

impl AddrBucket {
    const fn new() -> Self {
        Self {
            lock: WordLock::new(),
            waiters: AtomicU32::new(0),
            spinners: AtomicU32::new(0),
            head: UnsafeCell::new(std::ptr::null_mut()),
            tail: UnsafeCell::new(std::ptr::null_mut()),
            bloom: AtomicU64::new(0),
            srw_waking_key: AtomicUsize::new(0),
        }
    }

    #[inline]
    unsafe fn recompute_bloom_locked(&self) {
        let mut cur = *self.head.get();
        if cur.is_null() {
            self.bloom.store(0, Release);
            return;
        }
        let mut mask = 0u64;
        while !cur.is_null() {
            mask |= key_bloom_bit((*cur).key);
            cur = (*cur).next;
        }
        self.bloom.store(mask, Release);
    }

    #[inline]
    unsafe fn push_tail_locked(&self, node: *mut WaitNode) {
        let head = &mut *self.head.get();
        let tail = &mut *self.tail.get();
        (*node).prev = *tail;
        (*node).next = std::ptr::null_mut();
        if !(*tail).is_null() {
            (**tail).next = node;
        } else {
            *head = node;
        }
        *tail = node;
    }

    #[inline]
    unsafe fn unlink_locked(&self, node: *mut WaitNode) {
        let head = &mut *self.head.get();
        let tail = &mut *self.tail.get();
        let prev = (*node).prev;
        let next = (*node).next;
        if !prev.is_null() {
            (*prev).next = next;
        } else {
            *head = next;
        }
        if !next.is_null() {
            (*next).prev = prev;
        } else {
            *tail = prev;
        }
        (*node).prev = std::ptr::null_mut();
        (*node).next = std::ptr::null_mut();
    }

    /// Unlink `node`, decrement `waiters`, record `unpark_token`, clone its
    /// `Arc<Parker>`, and release ownership (`in_queue = false`, `Release`).
    /// Caller updates `bloom` when removing the last node for a key.
    #[inline]
    unsafe fn pop_node_locked(
        &self,
        node: *mut WaitNode,
        unpark_token: u8,
        wake: Option<&crate::wait_trace::WakeInfo>,
    ) -> Arc<Parker> {
        self.unlink_locked(node);
        self.waiters.fetch_sub(1, Relaxed);
        (*node).unpark_token = unpark_token;
        if let Some(w) = wake {
            (*node).wake_info = *w;
        }
        Arc::increment_strong_count((*node).parker);
        let parker = Arc::from_raw((*node).parker);
        (*node).in_queue.store(false, Release);
        parker
    }
}

static WAIT_TABLE: [AddrBucket; WAIT_BUCKETS] = [const { AddrBucket::new() }; WAIT_BUCKETS];

#[inline(always)]
fn bucket_of(key: usize) -> usize {
    (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - WAIT_BUCKET_BITS)) & (WAIT_BUCKETS - 1)
}

/// RAII token proving the current thread owns `WAIT_TABLE[bucket_of(key)].srw_waking_key == key`
/// while holding a `TerminateDeferGuard` so async `SIGUSR1` cannot strand `srw_waking_key`.
struct SrwInFlight {
    key: usize,
    disarmed: bool,
    _defer: crate::thread::TerminateDeferGuard,
}

impl SrwInFlight {
    #[inline]
    fn enter(key: usize) -> Self {
        Self {
            key,
            disarmed: false,
            _defer: crate::thread::TerminateDeferGuard::enter(),
        }
    }

    #[inline]
    fn release_acquired(mut self) {
        self.disarmed = true;
        let b = &WAIT_TABLE[bucket_of(self.key)];
        let _ = b.srw_waking_key.compare_exchange(self.key, 0, SeqCst, Relaxed);
        // `_defer` drops here strictly after `srw_waking_key` is cleared.
    }

    #[cold]
    unsafe fn abort_and_handoff(mut self, lock: AtomicWord) {
        self.disarmed = true;
        let b = &WAIT_TABLE[bucket_of(self.key)];
        let _ = b.srw_waking_key.compare_exchange(self.key, 0, SeqCst, Relaxed);
        // Pass the wake baton to the next parked waiter before `_defer` drops and exits.
        srw_wake(lock);
    }
}

impl Drop for SrwInFlight {
    fn drop(&mut self) {
        if !self.disarmed {
            let b = &WAIT_TABLE[bucket_of(self.key)];
            let _ = b.srw_waking_key.compare_exchange(self.key, 0, SeqCst, Relaxed);
        }
    }
}

/// Small stack-allocated batch for calling `Parker::unpark()` outside bucket locks.
struct SyncWakeBatch {
    inline: [Option<Arc<Parker>>; 16],
    len: usize,
    extra: Vec<Arc<Parker>>,
}

impl SyncWakeBatch {
    #[inline]
    fn new() -> Self {
        Self {
            inline: [const { None }; 16],
            len: 0,
            extra: Vec::new(),
        }
    }

    #[inline]
    fn push(&mut self, p: Arc<Parker>) {
        if self.len < 16 {
            self.inline[self.len] = Some(p);
            self.len += 1;
        } else {
            self.extra.push(p);
        }
    }

    #[inline]
    fn unpark_all(mut self) {
        for slot in &mut self.inline[..self.len] {
            if let Some(p) = slot.take() {
                p.unpark();
            }
        }
        for p in self.extra {
            p.unpark();
        }
    }
}

enum ParkOutcome {
    /// Validation returned `false` before sleeping.
    Invalid,
    /// Woken by a waker (or early after being morphed onto `SRWLOCK`).
    Unparked {
        token: u8,
        cv_accounted: bool,
        requeued: bool,
        self_unlinked: bool,
        in_flight: Option<SrwInFlight>,
        wake: crate::wait_trace::WakeInfo,
    },
    /// Deadline expired or interrupted by `TerminateThread`.
    TimedOut { cv_accounted: bool },
}

/// Park the current thread on `key` while `validate()` holds under the bucket lock.
///
/// Dekker ordering: updates `bucket.waiters`, `bucket.bloom`, and clears any prior
/// `SrwInFlight` token with `SeqCst` + full `SeqCst` fence strictly BEFORE calling
/// `validate()`, pairing with every waker's `fence(SeqCst)` + `SeqCst` checks.
#[inline]
fn park_on_addr(
    key: usize,
    park_token: u8,
    requeue_srw: usize,
    deadline_ticks: Option<u64>,
    is_lock: bool,
    in_flight: &mut Option<SrwInFlight>,
    mut validate: impl FnMut() -> bool,
) -> ParkOutcome {
    // Borrow TLS `Arc<Parker>` directly to avoid 2 atomic refcount RMWs per park;
    // wakers still increment strong count while `in_queue == true`.
    SYNC_PARKER
        .try_with(|parker| {
            park_on_addr_with(
                parker,
                key,
                park_token,
                requeue_srw,
                deadline_ticks,
                is_lock,
                in_flight,
                &mut validate,
            )
        })
        .unwrap_or_else(|_| {
            let parker = Arc::new(Parker::new());
            park_on_addr_with(
                &parker,
                key,
                park_token,
                requeue_srw,
                deadline_ticks,
                is_lock,
                in_flight,
                &mut validate,
            )
        })
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn park_on_addr_with(
    parker: &Arc<Parker>,
    key: usize,
    park_token: u8,
    requeue_srw: usize,
    deadline_ticks: Option<u64>,
    is_lock: bool,
    in_flight: &mut Option<SrwInFlight>,
    mut validate: impl FnMut() -> bool,
) -> ParkOutcome {
    // Keep async `TerminateThread` (SIGUSR1) deferred while our stack-local `WaitNode`
    // may be linked in `WAIT_TABLE` so the node is always unlinked before `pthread_exit`
    // can reclaim this stack.
    let _term_defer = crate::thread::TerminateDeferGuard::enter();
    let init_idx = bucket_of(key);
    let bit = key_bloom_bit(key);
    let node = UnsafeCell::new(WaitNode::new(
        key,
        park_token,
        requeue_srw,
        init_idx as u16,
        Arc::as_ptr(parker),
    ));
    let node_ptr = node.get();

    loop {
        // Arm strictly BEFORE inserting into the bucket so any subsequent pop+unpark
        // is guaranteed to observe IDLE/SLEEPING rather than racing with arm().
        parker.arm();
        let b = &WAIT_TABLE[init_idx];
        b.lock.lock();
        // If this writer was woken as the single in-flight SRW writer and is now
        // re-parking, clear `srw_waking_key` strictly BEFORE `fence(SeqCst) + validate()`
        // so a concurrent `srw_wake` cannot skip waking while we park.
        let had_in_flight = in_flight.is_some();
        if let Some(tok) = in_flight.take() {
            tok.release_acquired();
        }
        // Publish waiter presence with a full StoreLoad barrier BEFORE re-checking
        // the guest predicate (`validate`), preventing lost wakeups on ARM64.
        b.waiters.fetch_add(1, SeqCst);
        b.bloom.fetch_or(bit, SeqCst);
        std::sync::atomic::fence(SeqCst);
        if !validate() {
            b.waiters.fetch_sub(1, Relaxed);
            unsafe { b.recompute_bloom_locked() };
            if had_in_flight && b.srw_waking_key.compare_exchange(0, key, AcqRel, Relaxed).is_ok() {
                // Re-arm `SrwInFlight` while still holding `b.lock` and `_term_defer`
                // so a concurrent `srw_wake` that deferred to our `srw_waking_key`
                // cannot leave parked waiters stranded if `TerminateThread` fires
                // before `acquire_srw_exclusive_inner` acquires or hands off.
                *in_flight = Some(SrwInFlight::enter(key));
            }
            b.lock.unlock();
            return ParkOutcome::Invalid;
        }
        unsafe {
            (*node_ptr).key = key;
            (*node_ptr).park_token = park_token;
            (*node_ptr).unpark_token = UNPARK_DEFAULT;
            (*node_ptr).requeue_srw = requeue_srw;
            (*node_ptr).requeued = false;
            (*node_ptr).cv_accounted = false;
            (*node_ptr).wake_info = crate::wait_trace::WakeInfo::empty();
            (*node_ptr).bucket_idx.store(init_idx as u16, Relaxed);
            (*node_ptr).in_queue.store(true, Relaxed);
            b.push_tail_locked(node_ptr);
        }
        b.lock.unlock();

        let interrupted = if is_lock {
            parker.park_lock_sleep_only_ticks(deadline_ticks)
        } else {
            parker.park_sleep_only_ticks(deadline_ticks)
        };

        // Fast path: waker already unlinked `node` and released ownership ->
        // zero bucket lock acquisition on wakeup.
        if !unsafe { (*node_ptr).in_queue.load(Acquire) } {
            let (token, requeued, cv_accounted, node_key, wake) = unsafe {
                (
                    (*node_ptr).unpark_token,
                    (*node_ptr).requeued,
                    (*node_ptr).cv_accounted,
                    (*node_ptr).key,
                    (*node_ptr).wake_info,
                )
            };
            // Acquire `SrwInFlight`'s defer guard while `_term_defer` is still held so
            // `defer_terminate` never drops to 0 before `acquire_srw_exclusive_inner`.
            let new_in_flight = (token == UNPARK_WRITER_IN_FLIGHT).then(|| SrwInFlight::enter(node_key));
            return ParkOutcome::Unparked {
                token,
                cv_accounted,
                requeued,
                self_unlinked: false,
                in_flight: new_in_flight,
                wake,
            };
        }

        // Slow path: still marked `in_queue` (timeout, EINTR, or stale prior unpark).
        // Lock the node's current bucket (retrying if concurrently morphed to another bucket).
        let mut unlinked_by_self = false;
        loop {
            let idx = unsafe { (*node_ptr).bucket_idx.load(Acquire) } as usize;
            let cur_b = &WAIT_TABLE[idx];
            cur_b.lock.lock();
            // Acquire pairs with a waker's Release store of `in_queue = false` even if
            // the node was morphed to and popped from a different bucket before we locked `cur_b`.
            if !unsafe { (*node_ptr).in_queue.load(Acquire) } {
                cur_b.lock.unlock();
                break;
            }
            if unsafe { (*node_ptr).bucket_idx.load(Acquire) } as usize != idx {
                cur_b.lock.unlock();
                continue;
            }
            unsafe {
                cur_b.unlink_locked(node_ptr);
                cur_b.waiters.fetch_sub(1, Relaxed);
                cur_b.recompute_bloom_locked();
                (*node_ptr).in_queue.store(false, Relaxed);
            }
            unlinked_by_self = true;
            cur_b.lock.unlock();
            break;
        }

        let (token, requeued, cv_accounted, node_key, wake) = unsafe {
            (
                (*node_ptr).unpark_token,
                (*node_ptr).requeued,
                (*node_ptr).cv_accounted,
                (*node_ptr).key,
                (*node_ptr).wake_info,
            )
        };
        if !unlinked_by_self {
            let new_in_flight = (token == UNPARK_WRITER_IN_FLIGHT).then(|| SrwInFlight::enter(node_key));
            return ParkOutcome::Unparked {
                token,
                cv_accounted,
                requeued,
                self_unlinked: false,
                in_flight: new_in_flight,
                wake,
            };
        }
        if requeued {
            // Already morphed from CV -> SRW (and `cv_accounted == true`); return so
            // `cv_wait` proceeds directly to reacquiring the SRWLock.
            return ParkOutcome::Unparked {
                token: UNPARK_DEFAULT,
                cv_accounted,
                requeued: true,
                self_unlinked: true,
                in_flight: None,
                wake,
            };
        }
        if interrupted || park::deadline_expired(deadline_ticks) {
            return ParkOutcome::TimedOut { cv_accounted };
        }
        // Spurious early return from a stale delayed unpark on a prior wait: re-validate and retry.
    }
}

/// Wake one waiter parked on `key` (FIFO from `head`, used for locks and `WakeByAddressSingle`).
#[inline]
fn unpark_one_fifo_with_wake(key: usize, wake: Option<&crate::wait_trace::WakeInfo>) {
    std::sync::atomic::fence(SeqCst);
    let b = &WAIT_TABLE[bucket_of(key)];
    if (b.bloom.load(SeqCst) & key_bloom_bit(key)) == 0 {
        return;
    }
    // Defer async `TerminateThread` across both removal and `unpark()` so unlocking
    // `b.lock` cannot `pthread_exit` and strand an already-unlinked waiter asleep.
    let _term_defer = crate::thread::TerminateDeferGuard::enter();
    let mut woke: Option<Arc<Parker>> = None;
    b.lock.lock();
    let mut cur = unsafe { *b.head.get() };
    while !cur.is_null() {
        let next = unsafe { (*cur).next };
        if unsafe { (*cur).key } == key {
            woke = Some(unsafe { b.pop_node_locked(cur, UNPARK_DEFAULT, wake) });
            unsafe { b.recompute_bloom_locked() };
            break;
        }
        cur = next;
    }
    b.lock.unlock();
    if let Some(p) = woke {
        p.unpark();
    }
}

/// Wake all waiters parked on `key` (LIFO unpark order for warm cache locality).
#[inline]
fn unpark_all_key_with_wake(key: usize, wake: Option<&crate::wait_trace::WakeInfo>) {
    std::sync::atomic::fence(SeqCst);
    let b = &WAIT_TABLE[bucket_of(key)];
    if (b.bloom.load(SeqCst) & key_bloom_bit(key)) == 0 {
        return;
    }
    // Defer async `TerminateThread` across both removal and `unpark_all()` so unlocking
    // `b.lock` cannot `pthread_exit` and strand already-unlinked waiters asleep.
    let _term_defer = crate::thread::TerminateDeferGuard::enter();
    let mut batch = SyncWakeBatch::new();
    let mut popped = false;
    b.lock.lock();
    let mut cur = unsafe { *b.tail.get() };
    while !cur.is_null() {
        let prev = unsafe { (*cur).prev };
        if unsafe { (*cur).key } == key {
            batch.push(unsafe { b.pop_node_locked(cur, UNPARK_DEFAULT, wake) });
            popped = true;
        }
        cur = prev;
    }
    if popped {
        unsafe { b.recompute_bloom_locked() };
    }
    b.lock.unlock();
    batch.unpark_all();
}

// ---------------------------------------------------------------------------
// CRITICAL_SECTION (40 bytes):
//   +0x00 DebugInfo  +0x08 LockCount(i32)  +0x0C RecursionCount(i32)
//   +0x10 OwningThread  +0x18 LockSemaphore  +0x20 SpinCount
// LockCount is used as a 3-state futex word: -1 free, 0 locked, 1 locked+waiters
// (Drepper "mutex3" offset by -1 so a freshly initialized CS reads -1 like on
// Windows).
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct CriticalSection {
    pub debug_info: usize,
    pub lock_count: AtomicI32,
    pub recursion_count: AtomicI32,
    pub owning_thread: AtomicUsize,
    pub lock_semaphore: usize,
    pub spin_count: usize,
}

const _: () = {
    assert!(std::mem::size_of::<usize>() == 8);
    assert!(std::mem::size_of::<CriticalSection>() == 40);
};

const CRITICAL_SECTION_NO_DEBUG_INFO: u32 = 0x0100_0000;
const CRITICAL_SECTION_FORCE_DEBUG_INFO: u32 = 0x1000_0000;
pub(crate) const RTL_CRITSECT_TYPE: u16 = 0;

struct CsStats {
    entry_count: AtomicU32,
    contention_count: AtomicU32,
    waiters: AtomicU32,
}

impl CsStats {
    const fn new() -> Self {
        Self {
            entry_count: AtomicU32::new(0),
            contention_count: AtomicU32::new(0),
            waiters: AtomicU32::new(0),
        }
    }
}

static CS_REGISTRY: Mutex<BTreeMap<usize, Arc<CsStats>>> = Mutex::new(BTreeMap::new());

fn cs_registry_register(addr: usize, track: bool) {
    let mut reg = crate::thread::defer_lock(&CS_REGISTRY);
    if track {
        reg.insert(addr, Arc::new(CsStats::new()));
    } else {
        reg.remove(&addr);
    }
}

fn cs_registry_remove(addr: usize) {
    let mut reg = crate::thread::defer_lock(&CS_REGISTRY);
    reg.remove(&addr);
}

fn cs_registry_get(addr: usize) -> Option<Arc<CsStats>> {
    let reg = crate::thread::defer_lock(&CS_REGISTRY);
    reg.get(&addr).cloned()
}

struct CsWaitGuard(Option<Arc<CsStats>>);

impl CsWaitGuard {
    fn enter(addr: usize) -> Self {
        let stats = cs_registry_get(addr);
        if let Some(ref s) = stats {
            s.entry_count.fetch_add(1, Relaxed);
            s.waiters.fetch_add(1, Relaxed);
        }
        Self(stats)
    }

    fn record_contention(&self) {
        if let Some(ref s) = self.0 {
            s.contention_count.fetch_add(1, Relaxed);
        }
    }
}

impl Drop for CsWaitGuard {
    fn drop(&mut self) {
        if let Some(ref s) = self.0 {
            s.waiters.fetch_sub(1, Relaxed);
        }
    }
}

fn safe_read_guest(addr: usize, out: &mut [u8]) -> bool {
    if !crate::kernel32::memory::guest_io_accessible(addr, out.len(), false) {
        return false;
    }
    if crate::crash::safe_read(addr as u64, out) {
        return true;
    }
    unsafe { crate::kernel32::memory::read_guest_io_bytes(addr as *const u8, out).is_ok() }
}

/// Snapshot of a live managed guest `CRITICAL_SECTION` for
/// `RtlQueryProcessLockInformation` (`RTL_PROCESS_LOCK_INFORMATION`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CriticalSectionSnapshot {
    pub address: usize,
    pub lock_type: u16,
    pub creator_backtrace_index: u16,
    pub owning_thread: usize,
    pub lock_count: i32,
    pub contention_count: u32,
    pub entry_count: u32,
    pub recursion_count: i32,
    pub waiting_shared: u32,
    pub waiting_exclusive: u32,
}

pub(crate) fn snapshot_critical_sections() -> Vec<CriticalSectionSnapshot> {
    let entries: Vec<(usize, Arc<CsStats>)> = {
        let reg = crate::thread::defer_lock(&CS_REGISTRY);
        reg.iter().map(|(&addr, stats)| (addr, Arc::clone(stats))).collect()
    };
    let mut out = Vec::with_capacity(entries.len());
    for (addr, stats) in entries {
        let mut raw = [0u8; 40];
        if !safe_read_guest(addr, &mut raw) {
            continue;
        }
        let debug_info = usize::from_le_bytes(raw[0x00..0x08].try_into().unwrap());
        let raw_lock_count = i32::from_le_bytes(raw[0x08..0x0c].try_into().unwrap());
        let raw_recursion = i32::from_le_bytes(raw[0x0c..0x10].try_into().unwrap());
        let raw_owner = usize::from_le_bytes(raw[0x10..0x18].try_into().unwrap());

        let valid_debug = if debug_info == usize::MAX {
            true
        } else if debug_info != 0 {
            let mut dbg_hdr = [0u8; 16];
            safe_read_guest(debug_info, &mut dbg_hdr)
                && usize::from_le_bytes(dbg_hdr[8..16].try_into().unwrap()) == addr
        } else {
            false
        };
        if !valid_debug || !(-1..=1).contains(&raw_lock_count) || raw_recursion < 0 {
            continue;
        }

        let waiters = stats.waiters.load(Relaxed);
        let entry_count = stats.entry_count.load(Relaxed);
        let contention_count = stats.contention_count.load(Relaxed);
        let (owning_thread, recursion_count, lock_count) = if raw_lock_count == -1 {
            (0, 0, 0)
        } else {
            let rec = raw_recursion.max(if raw_owner != 0 { 1 } else { 0 });
            let count = 1i32.saturating_add(waiters.min(i32::MAX as u32) as i32);
            (raw_owner, rec, count)
        };
        out.push(CriticalSectionSnapshot {
            address: addr,
            lock_type: RTL_CRITSECT_TYPE,
            creator_backtrace_index: 0,
            owning_thread,
            lock_count,
            contention_count,
            entry_count,
            recursion_count,
            waiting_shared: 0,
            waiting_exclusive: 0,
        });
    }
    out
}

#[cold]
unsafe fn cs_lock_slow(cs: &CriticalSection) {
    let key = cs as *const _ as usize;
    let spin_cfg = cs.spin_count & 0xFFFF;
    if spin_cfg > 0 {
        let iters = spin_cfg.min(4000);
        let max_ticks = park::us_to_ticks(16);
        let start = park::ticks_now();
        let mut c = cs.lock_count.load(Relaxed);
        for i in 0..iters {
            if c == -1 && cs.lock_count.compare_exchange_weak(-1, 0, Acquire, Relaxed).is_ok() {
                park::record_lock_spin_hit();
                return;
            }
            std::hint::spin_loop();
            if (i & 7) == 7 && park::ticks_now().wrapping_sub(start) >= max_ticks {
                break;
            }
            c = cs.lock_count.load(Relaxed);
        }
    } else if park::spin_lock_until(u64::MAX, || {
        cs.lock_count.load(Relaxed) == -1
            && cs.lock_count.compare_exchange_weak(-1, 0, Acquire, Relaxed).is_ok()
    }) {
        return;
    }

    let mut c = cs.lock_count.load(Relaxed);
    if c != 1 {
        c = cs.lock_count.swap(1, Acquire);
    }
    if c != -1 {
        let _scope = crate::hitch::Scope::enter(crate::hitch::ActKind::LockWait, key as u64);
        let wait_stats = CsWaitGuard::enter(key);
        let tracing = crate::wait_trace::enabled();
        let (t_begin, obj_gen) = if tracing {
            let t0 = crate::hitch::now_ns();
            let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::CriticalSection, key);
            crate::wait_trace::begin_active_wait(
                crate::wait_trace::WaitObjKind::CriticalSection,
                key as u64,
                g,
                0,
                t0,
            );
            (t0, g)
        } else {
            (0, 0)
        };
        let mut last_wake = crate::wait_trace::WakeInfo::empty();
        let mut no_if = None;
        while c != -1 {
            wait_stats.record_contention();
            if let ParkOutcome::Unparked { wake, .. } = park_on_addr(key, TOKEN_DEFAULT, 0, None, true, &mut no_if, || {
                cs.lock_count.load(Acquire) == 1
            }) {
                if wake.is_present() {
                    last_wake = wake;
                }
            }
            c = cs.lock_count.swap(1, Acquire);
        }
        if tracing {
            if !last_wake.is_present() {
                last_wake.confidence = crate::wait_trace::WakeConfidence::Unresolved as u8;
            }
            crate::wait_trace::record_wait_end(
                crate::wait_trace::WaitObjKind::CriticalSection,
                key as u64,
                obj_gen,
                t_begin,
                crate::hitch::now_ns(),
                crate::wait_trace::WaitOutcome::Signaled,
                0,
                last_wake,
            );
        }
    }
}

pub unsafe extern "win64" fn InitializeCriticalSection(cs: *mut CriticalSection) {
    InitializeCriticalSectionEx(cs, 0, 0);
}

pub unsafe extern "win64" fn InitializeCriticalSectionAndSpinCount(cs: *mut CriticalSection, spin: u32) -> BOOL {
    InitializeCriticalSectionEx(cs, spin, 0)
}

pub unsafe extern "win64" fn InitializeCriticalSectionEx(cs: *mut CriticalSection, spin: u32, flags: u32) -> BOOL {
    if cs.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    crate::wait_trace::bump_addr_gen(crate::wait_trace::WaitObjKind::CriticalSection, cs as usize);
    let base = cs as *mut u8;
    std::ptr::write_unaligned(base as *mut usize, usize::MAX);
    std::ptr::write_unaligned(base.add(0x08) as *mut i32, -1);
    std::ptr::write_unaligned(base.add(0x0c) as *mut i32, 0);
    std::ptr::write_unaligned(base.add(0x10) as *mut usize, 0);
    std::ptr::write_unaligned(base.add(0x18) as *mut usize, 0);
    std::ptr::write_unaligned(base.add(0x20) as *mut usize, (spin & 0x7fff_ffff) as usize);
    let track = (flags & CRITICAL_SECTION_NO_DEBUG_INFO) == 0
        || (flags & CRITICAL_SECTION_FORCE_DEBUG_INFO) != 0;
    cs_registry_register(cs as usize, track);
    TRUE
}

pub unsafe extern "win64" fn SetCriticalSectionSpinCount(cs: *mut CriticalSection, spin: u32) -> u32 {
    let p = (cs as *mut u8).add(0x20) as *mut usize;
    let old = std::ptr::read_unaligned(p) as u32;
    std::ptr::write_unaligned(p, spin as usize);
    old
}

pub unsafe extern "win64" fn ReinitializeCriticalSection(cs: *mut CriticalSection) {
    // The legacy API leaves sections with a global lock semaphore alone.
    if !cs.is_null() && std::ptr::addr_of!((*cs).lock_semaphore).read_unaligned() == 0 {
        InitializeCriticalSection(cs);
    }
}

pub unsafe extern "win64" fn UninitializeCriticalSection(cs: *mut CriticalSection) {
    DeleteCriticalSection(cs);
}

pub unsafe extern "win64" fn DeleteCriticalSection(cs: *mut CriticalSection) {
    if !cs.is_null() {
        cs_registry_remove(cs as usize);
        crate::wait_trace::bump_addr_gen(crate::wait_trace::WaitObjKind::CriticalSection, cs as usize);
        // Only MakeCriticalSectionGlobal owns a semaphore. Never close
        // an arbitrary guest value copied into the LockSemaphore field.
        crate::kernel32::legacy::release_global_semaphore(cs as usize);
        // Preserve SpinCount on teardown, as RtlDeleteCriticalSection does.
        let base = cs.cast::<u8>();
        base.cast::<usize>().write_unaligned(0);
        base.add(0x08).cast::<i32>().write_unaligned(-1);
        base.add(0x0c).cast::<i32>().write_unaligned(0);
        base.add(0x10).cast::<usize>().write_unaligned(0);
        base.add(0x18).cast::<usize>().write_unaligned(0);
    }
}

#[inline(never)]
pub unsafe extern "win64" fn EnterCriticalSection(cs: *mut CriticalSection) {
    let tid = crate::teb::thread_id() as usize;
    if (cs as usize) & 7 != 0 {
        let key = cs as usize;
        let base = cs as *mut u8;
        {
            let _g = unaligned_lock(key);
            let own = std::ptr::read_unaligned(base.add(0x10) as *const usize);
            if own == tid {
                let r = std::ptr::read_unaligned(base.add(0x0c) as *const i32);
                std::ptr::write_unaligned(base.add(0x0c) as *mut i32, r.wrapping_add(1));
                return;
            }
            let lc = std::ptr::read_unaligned(base.add(0x08) as *const i32);
            if lc == -1 {
                std::ptr::write_unaligned(base.add(0x08) as *mut i32, 0);
                std::ptr::write_unaligned(base.add(0x10) as *mut usize, tid);
                std::ptr::write_unaligned(base.add(0x0c) as *mut i32, 1);
                return;
            }
            // Mark contended so LeaveCriticalSection wakes a waiter.
            std::ptr::write_unaligned(base.add(0x08) as *mut i32, 1);
        }
        let _scope = crate::hitch::Scope::enter(crate::hitch::ActKind::LockWait, key as u64);
        let wait_stats = CsWaitGuard::enter(key);
        let tracing = crate::wait_trace::enabled();
        let (t_begin, obj_gen) = if tracing {
            let t0 = crate::hitch::now_ns();
            let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::CriticalSection, key);
            crate::wait_trace::begin_active_wait(
                crate::wait_trace::WaitObjKind::CriticalSection,
                key as u64,
                g,
                0,
                t0,
            );
            (t0, g)
        } else {
            (0, 0)
        };
        let mut last_wake = crate::wait_trace::WakeInfo::empty();
        let mut no_if = None;
        loop {
            wait_stats.record_contention();
            if let ParkOutcome::Unparked { wake, .. } = park_on_addr(key, TOKEN_DEFAULT, 0, None, true, &mut no_if, || {
                let _g = unaligned_lock(key);
                std::ptr::read_unaligned(base.add(0x08) as *const i32) == 1
            }) {
                if wake.is_present() {
                    last_wake = wake;
                }
            }
            let _g = unaligned_lock(key);
            let lc = std::ptr::read_unaligned(base.add(0x08) as *const i32);
            if lc == -1 {
                // Keep lock_count = 1 (contended) in case other waiters are still parked.
                std::ptr::write_unaligned(base.add(0x08) as *mut i32, 1);
                std::ptr::write_unaligned(base.add(0x10) as *mut usize, tid);
                std::ptr::write_unaligned(base.add(0x0c) as *mut i32, 1);
                drop(_g);
                if tracing {
                    if !last_wake.is_present() {
                        last_wake.confidence = crate::wait_trace::WakeConfidence::Unresolved as u8;
                    }
                    crate::wait_trace::record_wait_end(
                        crate::wait_trace::WaitObjKind::CriticalSection,
                        key as u64,
                        obj_gen,
                        t_begin,
                        crate::hitch::now_ns(),
                        crate::wait_trace::WaitOutcome::Signaled,
                        0,
                        last_wake,
                    );
                }
                return;
            }
            if lc != 1 {
                std::ptr::write_unaligned(base.add(0x08) as *mut i32, 1);
            }
        }
    }
    let cs = &*cs;
    if cs.owning_thread.load(Relaxed) == tid {
        let r = cs.recursion_count.load(Relaxed);
        cs.recursion_count.store(r.wrapping_add(1), Relaxed);
        return;
    }
    if cs.lock_count.compare_exchange(-1, 0, Acquire, Relaxed).is_err() {
        cs_lock_slow(cs);
    }
    cs.owning_thread.store(tid, Relaxed);
    cs.recursion_count.store(1, Relaxed);
}

pub unsafe extern "win64" fn TryEnterCriticalSection(cs: *mut CriticalSection) -> BOOL {
    let tid = crate::teb::thread_id() as usize;
    if (cs as usize) & 7 != 0 {
        let _g = unaligned_lock(cs as usize);
        let base = cs as *mut u8;
        let own = std::ptr::read_unaligned(base.add(0x10) as *const usize);
        if own == tid {
            let r = std::ptr::read_unaligned(base.add(0x0c) as *const i32);
            std::ptr::write_unaligned(base.add(0x0c) as *mut i32, r.wrapping_add(1));
            return TRUE;
        }
        let lc = std::ptr::read_unaligned(base.add(0x08) as *const i32);
        if lc == -1 {
            std::ptr::write_unaligned(base.add(0x08) as *mut i32, 0);
            std::ptr::write_unaligned(base.add(0x10) as *mut usize, tid);
            std::ptr::write_unaligned(base.add(0x0c) as *mut i32, 1);
            return TRUE;
        }
        return FALSE;
    }
    let cs = &*cs;
    if cs.owning_thread.load(Relaxed) == tid {
        let r = cs.recursion_count.load(Relaxed);
        cs.recursion_count.store(r.wrapping_add(1), Relaxed);
        return TRUE;
    }
    if cs.lock_count.compare_exchange(-1, 0, Acquire, Relaxed).is_ok() {
        cs.owning_thread.store(tid, Relaxed);
        cs.recursion_count.store(1, Relaxed);
        TRUE
    } else {
        FALSE
    }
}

#[inline(never)]
pub unsafe extern "win64" fn LeaveCriticalSection(cs: *mut CriticalSection) {
    if (cs as usize) & 7 != 0 {
        let key = cs as usize;
        let wake = {
            let _g = unaligned_lock(key);
            let base = cs as *mut u8;
            let r = std::ptr::read_unaligned(base.add(0x0c) as *const i32);
            std::ptr::write_unaligned(base.add(0x0c) as *mut i32, r.wrapping_sub(1));
            if r != 1 {
                return;
            }
            std::ptr::write_unaligned(base.add(0x10) as *mut usize, 0);
            let lc = std::ptr::read_unaligned(base.add(0x08) as *const i32);
            std::ptr::write_unaligned(base.add(0x08) as *mut i32, -1);
            lc == 1
        };
        if wake {
            let winfo = if crate::wait_trace::enabled() {
                let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::CriticalSection, key);
                Some(crate::wait_trace::record_signal_and_stamp(
                    crate::wait_trace::WaitObjKind::CriticalSection,
                    key as u64,
                    g,
                    crate::wait_trace::SignalContext::guest_api(),
                    crate::wait_trace::SIG_RELEASE,
                    crate::wait_trace::SIG_FLAG_HAD_SLEEPERS,
                    None,
                ))
            } else {
                None
            };
            unpark_one_fifo_with_wake(key, winfo.as_ref());
        }
        return;
    }
    let cs = &*cs;
    let r = cs.recursion_count.load(Relaxed);
    cs.recursion_count.store(r.wrapping_sub(1), Relaxed);
    if r != 1 {
        return;
    }
    cs.owning_thread.store(0, Relaxed);
    if cs.lock_count.swap(-1, Release) == 1 {
        let key = cs as *const _ as usize;
        let winfo = if crate::wait_trace::enabled() {
            let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::CriticalSection, key);
            Some(crate::wait_trace::record_signal_and_stamp(
                crate::wait_trace::WaitObjKind::CriticalSection,
                key as u64,
                g,
                crate::wait_trace::SignalContext::guest_api(),
                crate::wait_trace::SIG_RELEASE,
                crate::wait_trace::SIG_FLAG_HAD_SLEEPERS,
                None,
            ))
        } else {
            None
        };
        unpark_one_fifo_with_wake(key, winfo.as_ref());
    }
}

pub(crate) unsafe fn is_cs_locked(cs: *const CriticalSection) -> bool {
    !cs.is_null() && cs_get_recursion(cs.cast_mut()) != 0
}

/// Alignment-safe check for `RtlIsCriticalSectionLockedByThread`.
pub(crate) unsafe fn is_cs_locked_by_thread(cs: *const CriticalSection, tid: usize) -> bool {
    if (cs as usize) & 7 != 0 {
        let _g = unaligned_lock(cs as usize);
        let own = std::ptr::read_unaligned((cs as *const u8).add(0x10) as *const usize);
        own == tid && std::ptr::read_unaligned((cs as *const u8).add(0x0c) as *const i32) != 0
    } else {
        (*cs).owning_thread.load(Relaxed) == tid && (*cs).recursion_count.load(Relaxed) != 0
    }
}

#[inline]
unsafe fn cs_get_recursion(cs: *mut CriticalSection) -> i32 {
    if (cs as usize) & 7 != 0 {
        let _g = unaligned_lock(cs as usize);
        std::ptr::read_unaligned((cs as *const u8).add(0x0c) as *const i32)
    } else {
        (*cs).recursion_count.load(Relaxed)
    }
}

#[inline]
unsafe fn cs_set_recursion(cs: *mut CriticalSection, val: i32) {
    if (cs as usize) & 7 != 0 {
        let _g = unaligned_lock(cs as usize);
        std::ptr::write_unaligned((cs as *mut u8).add(0x0c) as *mut i32, val);
    } else {
        (*cs).recursion_count.store(val, Relaxed);
    }
}

// ---------------------------------------------------------------------------
// Alignment-safe pointer-sized atomic word helper (x86_64 allows unaligned
// SRWLOCK / CONDITION_VARIABLE / INIT_ONCE in byte buffers; arm64 hardware
// atomics fault on <8-byte alignment).
// ---------------------------------------------------------------------------

const UNALIGNED_SHARDS: usize = 64;
static UNALIGNED_SYNC_LOCKS: [std::sync::Mutex<()>; UNALIGNED_SHARDS] =
    [const { std::sync::Mutex::new(()) }; UNALIGNED_SHARDS];

#[inline]
fn unaligned_lock(addr: usize) -> std::sync::MutexGuard<'static, ()> {
    let idx = (addr.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) & (UNALIGNED_SHARDS - 1);
    UNALIGNED_SYNC_LOCKS[idx].lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Copy, Clone)]
struct AtomicWord(*mut usize);

impl AtomicWord {
    #[inline]
    fn from_ptr(p: *mut c_void) -> Self {
        Self(p as *mut usize)
    }
    #[inline]
    fn addr(self) -> usize {
        self.0 as usize
    }
    #[inline]
    unsafe fn load(self, order: std::sync::atomic::Ordering) -> usize {
        if (self.0 as usize) & 7 == 0 {
            (&*(self.0 as *const AtomicUsize)).load(order)
        } else {
            let _g = unaligned_lock(self.0 as usize);
            std::ptr::read_unaligned(self.0)
        }
    }
    #[inline]
    unsafe fn store(self, val: usize, order: std::sync::atomic::Ordering) {
        if (self.0 as usize) & 7 == 0 {
            (&*(self.0 as *const AtomicUsize)).store(val, order);
        } else {
            let _g = unaligned_lock(self.0 as usize);
            std::ptr::write_unaligned(self.0, val);
        }
    }
    #[inline]
    unsafe fn compare_exchange(
        self,
        current: usize,
        new: usize,
        success: std::sync::atomic::Ordering,
        failure: std::sync::atomic::Ordering,
    ) -> Result<usize, usize> {
        if (self.0 as usize) & 7 == 0 {
            (&*(self.0 as *const AtomicUsize)).compare_exchange(current, new, success, failure)
        } else {
            let _g = unaligned_lock(self.0 as usize);
            let prev = std::ptr::read_unaligned(self.0);
            if prev == current {
                std::ptr::write_unaligned(self.0, new);
                Ok(prev)
            } else {
                Err(prev)
            }
        }
    }
    #[inline]
    unsafe fn compare_exchange_weak(
        self,
        current: usize,
        new: usize,
        success: std::sync::atomic::Ordering,
        failure: std::sync::atomic::Ordering,
    ) -> Result<usize, usize> {
        self.compare_exchange(current, new, success, failure)
    }
    #[inline]
    unsafe fn fetch_and(self, val: usize, order: std::sync::atomic::Ordering) -> usize {
        if (self.0 as usize) & 7 == 0 {
            (&*(self.0 as *const AtomicUsize)).fetch_and(val, order)
        } else {
            let _g = unaligned_lock(self.0 as usize);
            let prev = std::ptr::read_unaligned(self.0);
            std::ptr::write_unaligned(self.0, prev & val);
            prev
        }
    }
    #[inline]
    unsafe fn fetch_or(self, val: usize, order: std::sync::atomic::Ordering) -> usize {
        if (self.0 as usize) & 7 == 0 {
            (&*(self.0 as *const AtomicUsize)).fetch_or(val, order)
        } else {
            let _g = unaligned_lock(self.0 as usize);
            let prev = std::ptr::read_unaligned(self.0);
            std::ptr::write_unaligned(self.0, prev | val);
            prev
        }
    }
    #[inline]
    unsafe fn fetch_add(self, val: usize, order: std::sync::atomic::Ordering) -> usize {
        if (self.0 as usize) & 7 == 0 {
            (&*(self.0 as *const AtomicUsize)).fetch_add(val, order)
        } else {
            let _g = unaligned_lock(self.0 as usize);
            let prev = std::ptr::read_unaligned(self.0);
            std::ptr::write_unaligned(self.0, prev.wrapping_add(val));
            prev
        }
    }
    #[inline]
    unsafe fn fetch_sub(self, val: usize, order: std::sync::atomic::Ordering) -> usize {
        if (self.0 as usize) & 7 == 0 {
            (&*(self.0 as *const AtomicUsize)).fetch_sub(val, order)
        } else {
            let _g = unaligned_lock(self.0 as usize);
            let prev = std::ptr::read_unaligned(self.0);
            std::ptr::write_unaligned(self.0, prev.wrapping_sub(val));
            prev
        }
    }
}

// ---------------------------------------------------------------------------
// SRWLOCK (pointer-sized):
//   bit 0: SRW_WRITER          (held exclusively)
//   bit 1: SRW_PARKED          (one or more threads parked)
//   bit 2: SRW_WAITING_WRITER  (writer waiting -> new readers yield)
//   bits 3..: reader count     (step SRW_READER = 8)
// ---------------------------------------------------------------------------

pub const SRW_WRITER: usize = 1;
pub const SRW_PARKED: usize = 2;
pub const SRW_WAITING_WRITER: usize = 4;
pub const SRW_READER: usize = 8;
const SRW_READERS_MASK: usize = !7;

#[inline]
unsafe fn srw(p: *mut c_void) -> AtomicWord {
    AtomicWord::from_ptr(p)
}

unsafe fn srw_park_writer(lock: AtomicWord, in_flight: &mut Option<SrwInFlight>) -> bool {
    let s = lock.load(Relaxed);
    if s & (SRW_WRITER | SRW_READERS_MASK) == 0 {
        return false;
    }
    let want = s | SRW_PARKED | SRW_WAITING_WRITER;
    if s != want && lock.compare_exchange(s, want, Relaxed, Relaxed).is_err() {
        return false;
    }
    let key = lock.addr();
    let _scope = crate::hitch::Scope::enter(crate::hitch::ActKind::LockWait, key as u64);
    let tracing = crate::wait_trace::enabled();
    let (t_begin, obj_gen) = if tracing {
        let t0 = crate::hitch::now_ns();
        let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::SrwLock, key);
        crate::wait_trace::begin_active_wait(crate::wait_trace::WaitObjKind::SrwLock, key as u64, g, 0, t0);
        (t0, g)
    } else {
        (0, 0)
    };
    let r = park_on_addr(key, TOKEN_SRW_WRITER, 0, None, true, in_flight, || {
        let s = lock.load(Acquire);
        (s & (SRW_PARKED | SRW_WAITING_WRITER) == (SRW_PARKED | SRW_WAITING_WRITER))
            && (s & (SRW_WRITER | SRW_READERS_MASK) != 0)
    });
    match r {
        ParkOutcome::Unparked { token, in_flight: new_if, wake, .. } => {
            if tracing {
                let mut w = wake;
                if !w.is_present() {
                    w.confidence = crate::wait_trace::WakeConfidence::Unresolved as u8;
                }
                crate::wait_trace::record_wait_end(
                    crate::wait_trace::WaitObjKind::SrwLock,
                    key as u64,
                    obj_gen,
                    t_begin,
                    crate::hitch::now_ns(),
                    crate::wait_trace::WaitOutcome::Signaled,
                    0,
                    w,
                );
            }
            *in_flight = new_if;
            token == UNPARK_WRITER_HANDOFF || token == UNPARK_WRITER_IN_FLIGHT
        }
        ParkOutcome::TimedOut { .. } => {
            if tracing {
                crate::wait_trace::record_wait_end(
                    crate::wait_trace::WaitObjKind::SrwLock,
                    key as u64,
                    obj_gen,
                    t_begin,
                    crate::hitch::now_ns(),
                    crate::wait_trace::WaitOutcome::TimedOut,
                    0,
                    crate::wait_trace::WakeInfo::empty(),
                );
            }
            false
        }
        ParkOutcome::Invalid => {
            if tracing {
                crate::wait_trace::end_active_wait();
            }
            false
        }
    }
}

unsafe fn srw_park_reader(lock: AtomicWord, block_mask: usize) -> bool {
    let s = lock.load(Relaxed);
    if s & block_mask == 0 {
        return false;
    }
    if s & SRW_PARKED == 0 && lock.compare_exchange(s, s | SRW_PARKED, Relaxed, Relaxed).is_err() {
        return false;
    }
    let key = lock.addr();
    let _scope = crate::hitch::Scope::enter(crate::hitch::ActKind::LockWait, key as u64);
    let tracing = crate::wait_trace::enabled();
    let (t_begin, obj_gen) = if tracing {
        let t0 = crate::hitch::now_ns();
        let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::SrwLock, key);
        crate::wait_trace::begin_active_wait(crate::wait_trace::WaitObjKind::SrwLock, key as u64, g, 0, t0);
        (t0, g)
    } else {
        (0, 0)
    };
    let mut no_if = None;
    let r = park_on_addr(key, TOKEN_SRW_READER, 0, None, true, &mut no_if, || {
        let s = lock.load(Acquire);
        s & SRW_PARKED != 0 && (s & block_mask != 0)
    });
    match r {
        ParkOutcome::Unparked { token, wake, .. } => {
            if tracing {
                let mut w = wake;
                if !w.is_present() {
                    w.confidence = crate::wait_trace::WakeConfidence::Unresolved as u8;
                }
                crate::wait_trace::record_wait_end(
                    crate::wait_trace::WaitObjKind::SrwLock,
                    key as u64,
                    obj_gen,
                    t_begin,
                    crate::hitch::now_ns(),
                    crate::wait_trace::WaitOutcome::Signaled,
                    0,
                    w,
                );
            }
            token == UNPARK_ALLOW_READER
        }
        ParkOutcome::TimedOut { .. } => {
            if tracing {
                crate::wait_trace::record_wait_end(
                    crate::wait_trace::WaitObjKind::SrwLock,
                    key as u64,
                    obj_gen,
                    t_begin,
                    crate::hitch::now_ns(),
                    crate::wait_trace::WaitOutcome::TimedOut,
                    0,
                    crate::wait_trace::WakeInfo::empty(),
                );
            }
            false
        }
        ParkOutcome::Invalid => {
            if tracing {
                crate::wait_trace::end_active_wait();
            }
            false
        }
    }
}

#[cold]
unsafe fn srw_wake(lock: AtomicWord) {
    // Barging-aware single-in-flight writer-priority wake:
    // 1. Pre-lock fast suppression: if another exclusive writer already barged in
    //    (or a previously woken writer for `key` is already in flight) while
    //    `SRW_PARKED` remains set, skip locking `b.lock` and issuing `__ulock_wake`
    //    — that writer will wake the next waiter on release (or clear `srw_waking_key`
    //    before `fence(SeqCst) + validate()` if it re-parks).
    // 2. Otherwise walk `b` in a single pass with O(1) early-break once the first
    //    FIFO writer + 1 extra waiter are found, using a direct `Option<Arc<Parker>>`
    //    for single-writer wakes (avoiding 128 B `SyncWakeBatch` init).
    let key = lock.addr();
    let b = &WAIT_TABLE[bucket_of(key)];
    std::sync::atomic::fence(SeqCst);
    let s0 = lock.load(SeqCst);
    if (s0 & SRW_PARKED) == 0 {
        return;
    }
    if (s0 & SRW_WRITER) != 0 || b.srw_waking_key.load(SeqCst) == key {
        park::record_coalesced_wake_stat();
        return;
    }

    let _term_defer = crate::thread::TerminateDeferGuard::enter();
    let mut single_wake: Option<Arc<Parker>> = None;
    let mut reader_batch: Option<SyncWakeBatch> = None;
    b.lock.lock();

    let mut first_writer: *mut WaitNode = std::ptr::null_mut();
    let mut extra_writer = false;
    let mut has_any_reader = false;
    let mut cur = *b.head.get();
    while !cur.is_null() {
        let next = (*cur).next;
        if (*cur).key == key {
            if (*cur).park_token == TOKEN_SRW_WRITER {
                if first_writer.is_null() {
                    first_writer = cur;
                } else {
                    extra_writer = true;
                }
            } else {
                has_any_reader = true;
            }
            // Once we have the first FIFO writer AND know at least one more waiter
            // remains for `key`, neither `SRW_PARKED` nor `SRW_WAITING_WRITER` can be
            // cleared — stop walking remote-stack WaitNodes immediately.
            if !first_writer.is_null() && (extra_writer || has_any_reader) {
                break;
            }
        }
        cur = next;
    }

    if !first_writer.is_null() {
        let cur_s = lock.load(Acquire);
        // Suppress popping a writer if a holder (writer or reader) currently owns the
        // lock OR another woken writer for `key` is already in flight while `SRW_PARKED`
        // is set.
        if (cur_s & SRW_PARKED) != 0
            && ((cur_s & (SRW_WRITER | SRW_READERS_MASK)) != 0
                || b.srw_waking_key.load(Acquire) == key)
        {
            b.lock.unlock();
            park::record_coalesced_wake_stat();
            return;
        }
        let winfo = if crate::wait_trace::enabled() {
            let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::SrwLock, key);
            Some(crate::wait_trace::record_signal_and_stamp(
                crate::wait_trace::WaitObjKind::SrwLock,
                key as u64,
                g,
                crate::wait_trace::SignalContext::guest_api(),
                crate::wait_trace::SIG_RELEASE,
                crate::wait_trace::SIG_FLAG_HAD_SLEEPERS,
                None,
            ))
        } else {
            None
        };
        // Clear `SRW_PARKED` strictly BEFORE `pop_node_locked` releases `in_queue = false`
        // so a final writer waking early (e.g. stale delayed notification) cannot reacquire
        // while `SRW_PARKED` is still set and leave `SRW_WAITING_WRITER` orphaned.
        if !extra_writer && !has_any_reader {
            lock.fetch_and(!SRW_PARKED, Release);
            single_wake = Some(b.pop_node_locked(first_writer, UNPARK_WRITER_HANDOFF, winfo.as_ref()));
            b.recompute_bloom_locked();
        } else {
            let tok = if b.srw_waking_key.compare_exchange(0, key, AcqRel, Relaxed).is_ok() {
                UNPARK_WRITER_IN_FLIGHT
            } else {
                UNPARK_WRITER_HANDOFF
            };
            single_wake = Some(b.pop_node_locked(first_writer, tok, winfo.as_ref()));
        }
    } else if has_any_reader {
        let winfo = if crate::wait_trace::enabled() {
            let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::SrwLock, key);
            Some(crate::wait_trace::record_signal_and_stamp(
                crate::wait_trace::WaitObjKind::SrwLock,
                key as u64,
                g,
                crate::wait_trace::SignalContext::guest_api(),
                crate::wait_trace::SIG_RELEASE,
                crate::wait_trace::SIG_FLAG_HAD_SLEEPERS,
                None,
            ))
        } else {
            None
        };
        // Clear `SRW_PARKED | SRW_WAITING_WRITER` strictly BEFORE popping readers so no
        // early-waking reader observes stale waiter bits or races with a new waiter's bits.
        lock.fetch_and(!(SRW_PARKED | SRW_WAITING_WRITER), Release);
        let mut batch = SyncWakeBatch::new();
        let mut cur = *b.head.get();
        while !cur.is_null() {
            let next = (*cur).next;
            if (*cur).key == key {
                batch.push(b.pop_node_locked(cur, UNPARK_ALLOW_READER, winfo.as_ref()));
            }
            cur = next;
        }
        b.recompute_bloom_locked();
        reader_batch = Some(batch);
    } else {
        lock.fetch_and(!(SRW_PARKED | SRW_WAITING_WRITER), Release);
    }

    b.lock.unlock();
    if let Some(p) = single_wake {
        p.unpark();
    } else if let Some(batch) = reader_batch {
        batch.unpark_all();
    }
}

pub unsafe extern "win64" fn InitializeSRWLock(p: *mut c_void) {
    crate::wait_trace::bump_addr_gen(crate::wait_trace::WaitObjKind::SrwLock, p as usize);
    srw(p).store(0, Relaxed);
}

#[inline(never)]
pub unsafe extern "win64" fn TryAcquireSRWLockExclusive(p: *mut c_void) -> BOOLEAN {
    let l = srw(p);
    let s = l.load(Relaxed);
    (s & (SRW_WRITER | SRW_READERS_MASK) == 0 && l.compare_exchange(s, s | SRW_WRITER, Acquire, Relaxed).is_ok()) as u8
}

#[inline]
unsafe fn finish_srw_in_flight_acquired(l: AtomicWord, in_flight: &mut Option<SrwInFlight>) {
    if let Some(tok) = in_flight.take() {
        if crate::thread::is_current_terminate_requested() {
            // Never returned to guest: release the lock we just acquired and pass the
            // baton before `tok._defer` drops and terminates this thread.
            let prev = l.fetch_and(!SRW_WRITER, Release);
            if prev & SRW_PARKED != 0 {
                tok.abort_and_handoff(l);
            } else {
                tok.release_acquired();
            }
            return;
        }
        tok.release_acquired();
    }
}

#[inline]
unsafe fn acquire_srw_exclusive_inner(
    p: *mut c_void,
    mut owns_waiting_bit: bool,
    mut in_flight: Option<SrwInFlight>,
) {
    let l = srw(p);
    // Uncontended single-CAS fast path.
    if !owns_waiting_bit && in_flight.is_none() && l.compare_exchange_weak(0, SRW_WRITER, Acquire, Relaxed).is_ok() {
        return;
    }
    loop {
        if in_flight.is_some() && crate::thread::is_current_terminate_requested() {
            in_flight.take().unwrap().abort_and_handoff(l);
            return;
        }
        let s = l.load(Relaxed);
        if s & (SRW_WRITER | SRW_READERS_MASK) == 0 {
            let next = if owns_waiting_bit && (s & SRW_PARKED == 0) {
                (s & !SRW_WAITING_WRITER) | SRW_WRITER
            } else {
                s | SRW_WRITER
            };
            if l.compare_exchange_weak(s, next, Acquire, Relaxed).is_ok() {
                finish_srw_in_flight_acquired(l, &mut in_flight);
                return;
            }
            continue;
        }
        let mut terminated = false;
        let spun = park::spin_lock_until(u64::MAX, || {
            if in_flight.is_some() && crate::thread::is_current_terminate_requested() {
                terminated = true;
                return true;
            }
            let s = l.load(Relaxed);
            if s & (SRW_WRITER | SRW_READERS_MASK) == 0 {
                let next = if owns_waiting_bit && (s & SRW_PARKED == 0) {
                    (s & !SRW_WAITING_WRITER) | SRW_WRITER
                } else {
                    s | SRW_WRITER
                };
                return l.compare_exchange_weak(s, next, Acquire, Relaxed).is_ok();
            }
            false
        });
        if terminated {
            if let Some(tok) = in_flight.take() {
                tok.abort_and_handoff(l);
            }
            return;
        }
        if spun {
            finish_srw_in_flight_acquired(l, &mut in_flight);
            return;
        }
        if srw_park_writer(l, &mut in_flight) {
            owns_waiting_bit = true;
        }
    }
}

#[inline(never)]
pub unsafe extern "win64" fn AcquireSRWLockExclusive(p: *mut c_void) {
    acquire_srw_exclusive_inner(p, false, None);
}

#[inline(never)]
pub unsafe extern "win64" fn ReleaseSRWLockExclusive(p: *mut c_void) {
    let l = srw(p);
    let prev = l.fetch_and(!SRW_WRITER, Release);
    if prev & SRW_PARKED != 0 {
        srw_wake(l);
    }
}

#[inline(never)]
pub unsafe extern "win64" fn TryAcquireSRWLockShared(p: *mut c_void) -> BOOLEAN {
    let l = srw(p);
    let mut s = l.load(Relaxed);
    while s & (SRW_WRITER | SRW_WAITING_WRITER) == 0 {
        match l.compare_exchange_weak(s, s + SRW_READER, Acquire, Relaxed) {
            Ok(_) => return 1,
            Err(v) => s = v,
        }
    }
    0
}

#[inline(never)]
pub unsafe extern "win64" fn AcquireSRWLockShared(p: *mut c_void) {
    let l = srw(p);
    let mut allow_bypass = false;
    loop {
        let block_mask = if allow_bypass {
            SRW_WRITER
        } else {
            SRW_WRITER | SRW_WAITING_WRITER
        };
        let s = l.load(Relaxed);
        if s & block_mask == 0 {
            if l.compare_exchange_weak(s, s + SRW_READER, Acquire, Relaxed).is_ok() {
                return;
            }
            continue;
        }
        if park::spin_lock_until(u64::MAX, || {
            let s = l.load(Relaxed);
            s & block_mask == 0 && l.compare_exchange_weak(s, s + SRW_READER, Acquire, Relaxed).is_ok()
        }) {
            return;
        }
        allow_bypass = srw_park_reader(l, block_mask);
    }
}

#[inline(never)]
pub unsafe extern "win64" fn ReleaseSRWLockShared(p: *mut c_void) {
    let l = srw(p);
    let prev = l.fetch_sub(SRW_READER, Release);
    if (prev & SRW_PARKED != 0) && ((prev - SRW_READER) & SRW_READERS_MASK == 0) {
        srw_wake(l);
    }
}

// ---------------------------------------------------------------------------
// CONDITION_VARIABLE (pointer-sized):
//   bits  0..16: active waiter count (spinning + parked; 0 skips wake work)
//   bits 16..32: parked waiter count (actually sleeping in WAIT_TABLE;
//                0 skips bucket lock / unpark while still waking spinners via seq)
//   bits 32..64: sequence counter
// ---------------------------------------------------------------------------

const CV_ACTIVE_MASK: usize = 0x0000_FFFF;
const CV_ACTIVE_INC: usize = 1;
const CV_PARKED_SHIFT: u32 = 16;
const CV_PARKED_MASK: usize = 0xFFFF_0000;
const CV_PARKED_INC: usize = 1usize << CV_PARKED_SHIFT;
const CV_SEQ_SHIFT: u32 = 32;
const CV_SEQ_INC: usize = 1usize << CV_SEQ_SHIFT;

unsafe fn cv_wait(
    cv: *mut c_void,
    ms: u32,
    requeue_srw: usize,
    release: impl FnOnce(),
    reacquire: impl FnOnce(bool, Option<SrwInFlight>),
) -> BOOL {
    let word = AtomicWord::from_ptr(cv);
    let s0 = word.fetch_add(CV_ACTIVE_INC, SeqCst);
    let seq0 = s0 >> CV_SEQ_SHIFT;
    release();

    if ms == 0 {
        let woken = (word.load(Acquire) >> CV_SEQ_SHIFT) != seq0;
        word.fetch_sub(CV_ACTIVE_INC, Release);
        reacquire(false, None);
        if woken {
            return TRUE;
        }
        crate::teb::set_last_error(err::ERROR_TIMEOUT);
        return FALSE;
    }

    let dl = park::deadline_from_ms(ms);
    let cv_key = cv as usize;
    let cv_scope = crate::hitch::Scope::enter(crate::hitch::ActKind::CondWait, cv_key as u64);
    let tracing = crate::wait_trace::enabled();
    let base_flags = if ms != INFINITE {
        crate::wait_trace::WAIT_FLAG_HAD_TIMEOUT
    } else {
        0
    };
    let (t_begin, obj_gen) = if tracing {
        let t0 = crate::hitch::now_ns();
        let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::CondVar, cv_key);
        crate::wait_trace::begin_active_wait(
            crate::wait_trace::WaitObjKind::CondVar,
            cv_key as u64,
            g,
            base_flags,
            t0,
        );
        (t0, g)
    } else {
        (0, 0)
    };
    let cv_bucket = &WAIT_TABLE[bucket_of(cv_key)];
    if park::spin_enabled() {
        let _spin_defer = crate::thread::TerminateDeferGuard::enter();
        if try_claim_spinner(&cv_bucket.spinners) {
            let hit = park::spin_until_ticks(dl, u64::MAX, || {
                (word.load(Acquire) >> CV_SEQ_SHIFT) != seq0
                    || crate::thread::is_current_terminate_requested()
            });
            cv_bucket.spinners.fetch_sub(1, Release);
            drop(_spin_defer);
            if hit {
                word.fetch_sub(CV_ACTIVE_INC, Release);
                if tracing {
                    let mut u = crate::wait_trace::WakeInfo::empty();
                    u.confidence = crate::wait_trace::WakeConfidence::Unresolved as u8;
                    crate::wait_trace::record_wait_end(
                        crate::wait_trace::WaitObjKind::CondVar,
                        cv_key as u64,
                        obj_gen,
                        t_begin,
                        crate::hitch::now_ns(),
                        crate::wait_trace::WaitOutcome::SignaledSpun,
                        base_flags | crate::wait_trace::WAIT_FLAG_SPUN,
                        u,
                    );
                }
                drop(cv_scope);
                reacquire(false, None);
                return TRUE;
            }
        }
    }

    // Advertise parked before entering `WAIT_TABLE`; total-ordered with
    // `Wake*ConditionVariable`'s `fetch_add(CV_SEQ_INC, SeqCst)` on the same word.
    let s1 = word.fetch_add(CV_PARKED_INC, SeqCst);
    if (s1 >> CV_SEQ_SHIFT) != seq0 {
        word.fetch_sub(CV_ACTIVE_INC + CV_PARKED_INC, Release);
        if tracing {
            let mut u = crate::wait_trace::WakeInfo::empty();
            u.confidence = crate::wait_trace::WakeConfidence::Unresolved as u8;
            crate::wait_trace::record_wait_end(
                crate::wait_trace::WaitObjKind::CondVar,
                cv_key as u64,
                obj_gen,
                t_begin,
                crate::hitch::now_ns(),
                crate::wait_trace::WaitOutcome::SignaledSpun,
                base_flags | crate::wait_trace::WAIT_FLAG_SPUN,
                u,
            );
        }
        drop(cv_scope);
        reacquire(false, None);
        return TRUE;
    }

    // Only allow wait morphing onto exclusive SRWLock for infinite waits so
    // morphed waiters never interact with CV timeout handling.
    let morph_srw = if ms == INFINITE { requeue_srw } else { 0 };
    let mut no_if = None;
    let r = park_on_addr(cv_key, TOKEN_CV, morph_srw, dl, false, &mut no_if, || {
        (word.load(SeqCst) >> CV_SEQ_SHIFT) == seq0
    });

    let (timed_out, cv_accounted, srw_handoff, srw_in_flight, wake_info, extra_flags) = match r {
        ParkOutcome::Invalid => (false, false, false, None, crate::wait_trace::WakeInfo::empty(), 0u8),
        ParkOutcome::Unparked { token, cv_accounted, requeued, self_unlinked, in_flight, wake } => {
            let mut f = 0u8;
            if requeued {
                f |= crate::wait_trace::WAIT_FLAG_WAIT_MORPHED;
            }
            if self_unlinked {
                f |= crate::wait_trace::WAIT_FLAG_SELF_UNLINKED;
            }
            (
                false,
                cv_accounted,
                token == UNPARK_WRITER_HANDOFF || token == UNPARK_WRITER_IN_FLIGHT,
                in_flight,
                wake,
                f,
            )
        }
        ParkOutcome::TimedOut { cv_accounted } => {
            (true, cv_accounted, false, None, crate::wait_trace::WakeInfo::empty(), 0u8)
        }
    };
    if !cv_accounted {
        word.fetch_sub(CV_ACTIVE_INC + CV_PARKED_INC, Release);
    }
    if tracing {
        let mut w = wake_info;
        let outcome = if timed_out {
            crate::wait_trace::WaitOutcome::TimedOut
        } else {
            if !w.is_present() {
                w.confidence = crate::wait_trace::WakeConfidence::Unresolved as u8;
            }
            crate::wait_trace::WaitOutcome::Signaled
        };
        crate::wait_trace::record_wait_end(
            crate::wait_trace::WaitObjKind::CondVar,
            cv_key as u64,
            obj_gen,
            t_begin,
            crate::hitch::now_ns(),
            outcome,
            base_flags | extra_flags,
            w,
        );
    }
    drop(cv_scope);
    reacquire(srw_handoff, srw_in_flight);
    if timed_out {
        crate::teb::set_last_error(err::ERROR_TIMEOUT);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn InitializeConditionVariable(cv: *mut c_void) {
    crate::wait_trace::bump_addr_gen(crate::wait_trace::WaitObjKind::CondVar, cv as usize);
    AtomicWord::from_ptr(cv).store(0, Relaxed);
}

pub unsafe extern "win64" fn SleepConditionVariableCS(cv: *mut c_void, cs: *mut CriticalSection, ms: u32) -> BOOL {
    // Windows releases the CS fully (and restores recursion count on reacquire).
    let rec = cs_get_recursion(cs);
    cv_wait(
        cv,
        ms,
        0,
        || {
            cs_set_recursion(cs, 1);
            LeaveCriticalSection(cs);
        },
        |_, _| {
            EnterCriticalSection(cs);
            cs_set_recursion(cs, rec);
        },
    )
}

pub unsafe extern "win64" fn SleepConditionVariableSRW(cv: *mut c_void, lock: *mut c_void, ms: u32, flags: u32) -> BOOL {
    const CONDITION_VARIABLE_LOCKMODE_SHARED: u32 = 1;
    let t0 = crate::hitch::span_begin();
    let r = if flags & CONDITION_VARIABLE_LOCKMODE_SHARED != 0 {
        cv_wait(cv, ms, 0, || ReleaseSRWLockShared(lock), |_, _| AcquireSRWLockShared(lock))
    } else {
        cv_wait(
            cv,
            ms,
            lock as usize,
            || ReleaseSRWLockExclusive(lock),
            |handoff, in_flight| acquire_srw_exclusive_inner(lock, handoff, in_flight),
        )
    };
    crate::hitch::span_end(t0, crate::hitch::SPAN_CV_WAIT);
    r
}

/// Try to ensure `SRW_PARKED | SRW_WAITING_WRITER` is set on `srw_word` while
/// `srw_word` is currently held. Returns `true` if `srw_word` is held and the
/// parked bit is guaranteed visible to the holder's future `ReleaseSRWLock*`,
/// or `false` if `srw_word` is currently free.
#[inline]
unsafe fn srw_mark_parked_if_held(srw_word: AtomicWord) -> bool {
    let mut s = srw_word.load(Relaxed);
    loop {
        if s & (SRW_WRITER | SRW_READERS_MASK) == 0 {
            return false;
        }
        let want = s | SRW_PARKED | SRW_WAITING_WRITER;
        if s == want {
            return true;
        }
        match srw_word.compare_exchange_weak(s, want, AcqRel, Relaxed) {
            Ok(_) => return true,
            Err(v) => s = v,
        }
    }
}

#[inline(never)]
pub unsafe extern "win64" fn WakeConditionVariable(cv: *mut c_void) {
    // Pair with waiter's `fetch_add(CV_ACTIVE_INC, SeqCst)` even when caller wrote
    // predicate without a SeqCst barrier.
    std::sync::atomic::fence(SeqCst);
    let w = AtomicWord::from_ptr(cv);
    if (w.load(SeqCst) & (CV_ACTIVE_MASK | CV_PARKED_MASK)) == 0 {
        return;
    }
    let prev = w.fetch_add(CV_SEQ_INC, SeqCst);
    let cv_key = cv as usize;
    let had_parked = (prev & CV_PARKED_MASK) != 0;
    let winfo = if crate::wait_trace::enabled() {
        let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::CondVar, cv_key);
        let sflags = if had_parked { crate::wait_trace::SIG_FLAG_HAD_SLEEPERS } else { 0 };
        Some(crate::wait_trace::record_signal_and_stamp(
            crate::wait_trace::WaitObjKind::CondVar,
            cv_key as u64,
            g,
            crate::wait_trace::SignalContext::guest_api(),
            crate::wait_trace::SIG_WAKE_ONE,
            sflags,
            None,
        ))
    } else {
        None
    };
    if !had_parked {
        park::record_cheap_wake_stat();
        return;
    }

    let cv_idx = bucket_of(cv_key);
    let cv_b = &WAIT_TABLE[cv_idx];
    if (cv_b.bloom.load(SeqCst) & key_bloom_bit(cv_key)) == 0 {
        return;
    }

    let _term_defer = crate::thread::TerminateDeferGuard::enter();
    let mut woke: Option<Arc<Parker>> = None;
    cv_b.lock.lock();
    let mut cur = *cv_b.tail.get();
    while !cur.is_null() {
        let prev_node = (*cur).prev;
        if (*cur).key == cv_key && (*cur).park_token == TOKEN_CV {
            let srw_addr = (*cur).requeue_srw;
            // Wait morphing: if the caller still holds the associated exclusive SRWLock,
            // move the waiter directly onto the SRWLock wait queue instead of waking it
            // into an immediate SRW collision.
            if srw_addr != 0 && cv_requeue_enabled() {
                let srw_word = AtomicWord::from_ptr(srw_addr as *mut c_void);
                if srw_word.load(Relaxed) & (SRW_WRITER | SRW_READERS_MASK) != 0 {
                    let srw_idx = bucket_of(srw_addr);
                    let srw_b = &WAIT_TABLE[srw_idx];
                    let same_bucket = srw_idx == cv_idx;
                    if same_bucket || srw_b.lock.try_lock() {
                        cv_b.unlink_locked(cur);
                        (*cur).key = srw_addr;
                        (*cur).park_token = TOKEN_SRW_WRITER;
                        (*cur).requeue_srw = 0;
                        (*cur).requeued = true;
                        (*cur).cv_accounted = true;
                        if let Some(ref wi) = winfo {
                            (*cur).wake_info = *wi;
                        }
                        (*cur).bucket_idx.store(srw_idx as u16, Release);
                        srw_b.push_tail_locked(cur);
                        if !same_bucket {
                            srw_b.waiters.fetch_add(1, SeqCst);
                            srw_b.bloom.fetch_or(key_bloom_bit(srw_addr), SeqCst);
                            cv_b.waiters.fetch_sub(1, Relaxed);
                        }
                        // Decrement CV counts strictly before releasing `srw_b` or
                        // popping the node, so neither caller nor waiter can UAF `cv`.
                        w.fetch_sub(CV_ACTIVE_INC + CV_PARKED_INC, Release);
                        if !srw_mark_parked_if_held(srw_word) {
                            // Lock became free while morphing: wake the node directly.
                            woke = Some(srw_b.pop_node_locked(cur, UNPARK_DEFAULT, winfo.as_ref()));
                            if !same_bucket {
                                srw_b.recompute_bloom_locked();
                            }
                        }
                        cv_b.recompute_bloom_locked();
                        if !same_bucket {
                            srw_b.lock.unlock();
                        }
                        break;
                    }
                }
            }
            (*cur).cv_accounted = true;
            // Decrement CV counts strictly before `pop_node_locked` releases `in_queue`.
            w.fetch_sub(CV_ACTIVE_INC + CV_PARKED_INC, Release);
            woke = Some(cv_b.pop_node_locked(cur, UNPARK_DEFAULT, winfo.as_ref()));
            cv_b.recompute_bloom_locked();
            break;
        }
        cur = prev_node;
    }
    cv_b.lock.unlock();
    if let Some(p) = woke {
        p.unpark();
    }
}

#[inline(never)]
pub unsafe extern "win64" fn WakeAllConditionVariable(cv: *mut c_void) {
    std::sync::atomic::fence(SeqCst);
    let w = AtomicWord::from_ptr(cv);
    if (w.load(SeqCst) & (CV_ACTIVE_MASK | CV_PARKED_MASK)) == 0 {
        return;
    }
    let prev = w.fetch_add(CV_SEQ_INC, SeqCst);
    let cv_key = cv as usize;
    let had_parked = (prev & CV_PARKED_MASK) != 0;
    let winfo = if crate::wait_trace::enabled() {
        let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::CondVar, cv_key);
        let sflags = if had_parked { crate::wait_trace::SIG_FLAG_HAD_SLEEPERS } else { 0 };
        Some(crate::wait_trace::record_signal_and_stamp(
            crate::wait_trace::WaitObjKind::CondVar,
            cv_key as u64,
            g,
            crate::wait_trace::SignalContext::guest_api(),
            crate::wait_trace::SIG_WAKE_ALL,
            sflags,
            None,
        ))
    } else {
        None
    };
    if !had_parked {
        park::record_cheap_wake_stat();
        return;
    }

    let cv_idx = bucket_of(cv_key);
    let cv_b = &WAIT_TABLE[cv_idx];
    if (cv_b.bloom.load(SeqCst) & key_bloom_bit(cv_key)) == 0 {
        return;
    }

    let _term_defer = crate::thread::TerminateDeferGuard::enter();
    let mut batch = SyncWakeBatch::new();
    cv_b.lock.lock();

    // Peek the first matching waiter (O(1) in the uncollided case) to see if we
    // can wait-morph exclusive SRWLock waiters in a single pass.
    let mut morph_srw: usize = 0;
    if cv_requeue_enabled() {
        let mut cur = *cv_b.tail.get();
        while !cur.is_null() {
            if (*cur).key == cv_key && (*cur).park_token == TOKEN_CV {
                morph_srw = (*cur).requeue_srw;
                break;
            }
            cur = (*cur).prev;
        }
    }

    // Local singly-linked list (via `node.next`) of directly-popped CV waiters whose
    // `in_queue` stays `true` until after the single batched `w.fetch_sub(...)`.
    let mut pop_head: *mut WaitNode = std::ptr::null_mut();
    let mut pop_tail: *mut WaitNode = std::ptr::null_mut();
    let mut pop_count: u32 = 0;

    let mut morphed = false;
    if morph_srw != 0 {
        let srw_word = AtomicWord::from_ptr(morph_srw as *mut c_void);
        let should_morph = cv_b.waiters.load(Relaxed) >= 2
            || (srw_word.load(Relaxed) & (SRW_WRITER | SRW_READERS_MASK) != 0);
        if should_morph {
            let srw_idx = bucket_of(morph_srw);
            let srw_b = &WAIT_TABLE[srw_idx];
            let same_bucket = srw_idx == cv_idx;
            if same_bucket || srw_b.lock.try_lock() {
                let mut first_morphed: *mut WaitNode = std::ptr::null_mut();
                let mut requeued_count: u32 = 0;
                // Walk LIFO (tail -> prev) once so the hottest worker wakes first,
                // batching `waiters` and CV count updates outside the loop.
                let mut cur = *cv_b.tail.get();
                while !cur.is_null() {
                    let prev_node = (*cur).prev;
                    if (*cur).key == cv_key && (*cur).park_token == TOKEN_CV {
                        if (*cur).requeue_srw == morph_srw {
                            cv_b.unlink_locked(cur);
                            (*cur).key = morph_srw;
                            (*cur).park_token = TOKEN_SRW_WRITER;
                            (*cur).requeue_srw = 0;
                            (*cur).requeued = true;
                            (*cur).cv_accounted = true;
                            if let Some(ref wi) = winfo {
                                (*cur).wake_info = *wi;
                            }
                            (*cur).bucket_idx.store(srw_idx as u16, Release);
                            srw_b.push_tail_locked(cur);
                            if first_morphed.is_null() {
                                first_morphed = cur;
                            }
                            requeued_count += 1;
                        } else {
                            cv_b.unlink_locked(cur);
                            (*cur).cv_accounted = true;
                            if pop_tail.is_null() {
                                pop_head = cur;
                            } else {
                                (*pop_tail).next = cur;
                            }
                            pop_tail = cur;
                            pop_count += 1;
                        }
                    }
                    cur = prev_node;
                }
                let total_cv = requeued_count + pop_count;
                if total_cv > 0 {
                    debug_assert!((total_cv as usize) <= CV_ACTIVE_MASK);
                    if same_bucket {
                        if pop_count > 0 {
                            cv_b.waiters.fetch_sub(pop_count, Relaxed);
                        }
                    } else {
                        if requeued_count > 0 {
                            srw_b.waiters.fetch_add(requeued_count, SeqCst);
                            srw_b.bloom.fetch_or(key_bloom_bit(morph_srw), SeqCst);
                        }
                        cv_b.waiters.fetch_sub(total_cv, Relaxed);
                    }
                    // Update CV word strictly before releasing `in_queue` on any waiter
                    // or unlocking `srw_b` so freeing `cv` on either side cannot UAF.
                    w.fetch_sub((total_cv as usize) * (CV_ACTIVE_INC + CV_PARKED_INC), Release);
                }
                if requeued_count > 0 && !srw_mark_parked_if_held(srw_word) {
                    // SRWLock is currently free: publish SRW_PARKED | SRW_WAITING_WRITER
                    // BEFORE popping `first_morphed` so `first_morphed` cannot observe
                    // `in_queue == false` and release the lock before the bit is visible.
                    if requeued_count > 1 {
                        srw_word.fetch_or(SRW_PARKED | SRW_WAITING_WRITER, AcqRel);
                        let tok = if srw_b
                            .srw_waking_key
                            .compare_exchange(0, morph_srw, AcqRel, Relaxed)
                            .is_ok()
                        {
                            UNPARK_WRITER_IN_FLIGHT
                        } else {
                            UNPARK_WRITER_HANDOFF
                        };
                        batch.push(srw_b.pop_node_locked(first_morphed, tok, winfo.as_ref()));
                    } else {
                        batch.push(srw_b.pop_node_locked(first_morphed, UNPARK_DEFAULT, winfo.as_ref()));
                        if !same_bucket {
                            srw_b.recompute_bloom_locked();
                        }
                    }
                }
                if total_cv > 0 {
                    cv_b.recompute_bloom_locked();
                }
                if !same_bucket {
                    srw_b.lock.unlock();
                }
                morphed = true;
            }
        }
    }

    if !morphed {
        let mut cur = *cv_b.tail.get();
        while !cur.is_null() {
            let prev_node = (*cur).prev;
            if (*cur).key == cv_key && (*cur).park_token == TOKEN_CV {
                cv_b.unlink_locked(cur);
                (*cur).cv_accounted = true;
                if pop_tail.is_null() {
                    pop_head = cur;
                } else {
                    (*pop_tail).next = cur;
                }
                pop_tail = cur;
                pop_count += 1;
            }
            cur = prev_node;
        }
        if pop_count > 0 {
            debug_assert!((pop_count as usize) <= CV_ACTIVE_MASK);
            cv_b.waiters.fetch_sub(pop_count, Relaxed);
            cv_b.recompute_bloom_locked();
            w.fetch_sub((pop_count as usize) * (CV_ACTIVE_INC + CV_PARKED_INC), Release);
        }
    }

    // Release ownership of directly-popped CV nodes now that `w` will never be touched again.
    let mut pnode = pop_head;
    while !pnode.is_null() {
        let next = (*pnode).next;
        (*pnode).next = std::ptr::null_mut();
        (*pnode).unpark_token = UNPARK_DEFAULT;
        if let Some(ref wi) = winfo {
            (*pnode).wake_info = *wi;
        }
        Arc::increment_strong_count((*pnode).parker);
        let parker = Arc::from_raw((*pnode).parker);
        (*pnode).in_queue.store(false, Release);
        batch.push(parker);
        pnode = next;
    }

    cv_b.lock.unlock();
    batch.unpark_all();
}

// ---------------------------------------------------------------------------
// INIT_ONCE (pointer-sized): low 2 bits state (0 uninitialized, 1 sync running,
// 2 complete, 3 async running), upper bits = 4-byte-aligned context pointer.
// Matches Windows RTL_RUN_ONCE / InitOnce* state machine.
// ---------------------------------------------------------------------------

const INIT_ONCE_CHECK_ONLY: u32 = 1;
const INIT_ONCE_ASYNC: u32 = 2;
const INIT_ONCE_INIT_FAILED: u32 = 4;

pub type InitOnceFn = unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> BOOL;

pub unsafe extern "win64" fn InitOnceInitialize(once: *mut c_void) {
    if !once.is_null() {
        crate::wait_trace::bump_addr_gen(crate::wait_trace::WaitObjKind::InitOnce, once as usize);
        AtomicWord::from_ptr(once).store(0, Relaxed);
    }
}

pub unsafe extern "win64" fn InitOnceBeginInitialize(
    once: *mut c_void,
    flags: u32,
    pending: *mut BOOL,
    ctx: *mut *mut c_void,
) -> BOOL {
    if once.is_null()
        || pending.is_null()
        || (flags & !(INIT_ONCE_CHECK_ONLY | INIT_ONCE_ASYNC)) != 0
        || (flags & (INIT_ONCE_CHECK_ONLY | INIT_ONCE_ASYNC)) == (INIT_ONCE_CHECK_ONLY | INIT_ONCE_ASYNC)
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let word = AtomicWord::from_ptr(once);
    loop {
        let value = word.load(Acquire);
        match value & 3 {
            2 => {
                pending.write_unaligned(FALSE);
                if !ctx.is_null() {
                    ctx.write_unaligned((value & !3) as *mut c_void);
                }
                return TRUE;
            }
            state => {
                if flags & INIT_ONCE_CHECK_ONLY != 0 {
                    // Per Microsoft Learn (InitOnceBeginInitialize): INIT_ONCE_CHECK_ONLY
                    // returns FALSE when initialization has not yet completed.
                    std::ptr::write_unaligned(pending, FALSE);
                    crate::teb::set_last_error(err::ERROR_GEN_FAILURE);
                    return FALSE;
                }
                if flags & INIT_ONCE_ASYNC != 0 {
                    match state {
                        0 => {
                            if word.compare_exchange(0, 3, AcqRel, Acquire).is_ok() {
                                std::ptr::write_unaligned(pending, TRUE);
                                return TRUE;
                            }
                        }
                        3 => {
                            // Multiple threads may race asynchronous initialization without blocking.
                            std::ptr::write_unaligned(pending, TRUE);
                            return TRUE;
                        }
                        _ => {
                            // Synchronous initialization is already in progress; cannot mix modes.
                            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                            return FALSE;
                        }
                    }
                } else {
                    match state {
                        0 => {
                            if word.compare_exchange(0, 1, AcqRel, Acquire).is_ok() {
                                std::ptr::write_unaligned(pending, TRUE);
                                return TRUE;
                            }
                        }
                        1 => {
                            let key = once as usize;
                            let _scope = crate::hitch::Scope::enter(crate::hitch::ActKind::LockWait, key as u64);
                            let tracing = crate::wait_trace::enabled();
                            let (t_begin, obj_gen) = if tracing {
                                let t0 = crate::hitch::now_ns();
                                let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::InitOnce, key);
                                crate::wait_trace::begin_active_wait(
                                    crate::wait_trace::WaitObjKind::InitOnce,
                                    key as u64,
                                    g,
                                    0,
                                    t0,
                                );
                                (t0, g)
                            } else {
                                (0, 0)
                            };
                            let mut no_if = None;
                            let r = park_on_addr(key, TOKEN_DEFAULT, 0, None, false, &mut no_if, || {
                                word.load(Acquire) & 3 == 1
                            });
                            if tracing {
                                match r {
                                    ParkOutcome::Unparked { mut wake, .. } => {
                                        if !wake.is_present() {
                                            wake.confidence = crate::wait_trace::WakeConfidence::Unresolved as u8;
                                        }
                                        crate::wait_trace::record_wait_end(
                                            crate::wait_trace::WaitObjKind::InitOnce,
                                            key as u64,
                                            obj_gen,
                                            t_begin,
                                            crate::hitch::now_ns(),
                                            crate::wait_trace::WaitOutcome::Signaled,
                                            0,
                                            wake,
                                        );
                                    }
                                    ParkOutcome::TimedOut { .. } => {
                                        crate::wait_trace::record_wait_end(
                                            crate::wait_trace::WaitObjKind::InitOnce,
                                            key as u64,
                                            obj_gen,
                                            t_begin,
                                            crate::hitch::now_ns(),
                                            crate::wait_trace::WaitOutcome::TimedOut,
                                            0,
                                            crate::wait_trace::WakeInfo::empty(),
                                        );
                                    }
                                    ParkOutcome::Invalid => crate::wait_trace::end_active_wait(),
                                }
                            }
                        }
                        _ => {
                            // Asynchronous initialization is already in progress; synchronous call fails.
                            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                            return FALSE;
                        }
                    }
                }
            }
        }
    }
}

/// Read only the INIT_ONCE state bits for the NT status-code wrapper.
/// The caller validates the address before inspecting a guest word.
pub(crate) unsafe fn init_once_state(once: *mut c_void) -> usize {
    AtomicWord::from_ptr(once).load(Acquire) & 3
}

pub unsafe extern "win64" fn InitOnceComplete(once: *mut c_void, flags: u32, ctx: *mut c_void) -> BOOL {
    if once.is_null()
        || (flags & !(INIT_ONCE_ASYNC | INIT_ONCE_INIT_FAILED)) != 0
        || (flags & (INIT_ONCE_ASYNC | INIT_ONCE_INIT_FAILED)) == (INIT_ONCE_ASYNC | INIT_ONCE_INIT_FAILED)
        || ((ctx as usize) & 3) != 0
        || (flags == INIT_ONCE_INIT_FAILED && !ctx.is_null())
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let a = AtomicWord::from_ptr(once);
    let wake_once = |key: usize| {
        let winfo = if crate::wait_trace::enabled() {
            let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::InitOnce, key);
            Some(crate::wait_trace::record_signal_and_stamp(
                crate::wait_trace::WaitObjKind::InitOnce,
                key as u64,
                g,
                crate::wait_trace::SignalContext::guest_api(),
                crate::wait_trace::SIG_WAKE_ALL,
                0,
                None,
            ))
        } else {
            None
        };
        unpark_all_key_with_wake(key, winfo.as_ref());
    };
    if flags & INIT_ONCE_ASYNC != 0 {
        let done = (ctx as usize & !3) | 2;
        match a.compare_exchange(3, done, AcqRel, Acquire) {
            Ok(_) => {
                wake_once(once as usize);
                TRUE
            }
            Err(cur) if (cur & 3) == 2 => {
                // Another racing INIT_ONCE_ASYNC thread won completion first.
                crate::teb::set_last_error(err::ERROR_GEN_FAILURE);
                FALSE
            }
            Err(_) => {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                FALSE
            }
        }
    } else if flags & INIT_ONCE_INIT_FAILED != 0 {
        match a.compare_exchange(1, 0, AcqRel, Acquire) {
            Ok(_) => {
                wake_once(once as usize);
                TRUE
            }
            Err(_) => {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                FALSE
            }
        }
    } else {
        let done = (ctx as usize & !3) | 2;
        match a.compare_exchange(1, done, AcqRel, Acquire) {
            Ok(_) => {
                wake_once(once as usize);
                TRUE
            }
            Err(_) => {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                FALSE
            }
        }
    }
}

pub unsafe extern "win64" fn InitOnceExecuteOnce(once: *mut c_void, f: InitOnceFn, param: *mut c_void, ctx: *mut *mut c_void) -> BOOL {
    let mut pending = FALSE;
    if InitOnceBeginInitialize(once, 0, &mut pending, ctx) == FALSE {
        return FALSE;
    }
    if pending == FALSE {
        return TRUE;
    }
    let mut c: *mut c_void = std::ptr::null_mut();
    let ok = crate::call_guest8(
        f as usize,
        once as u64,
        param as u64,
        (&mut c as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as BOOL;
    if ok != FALSE {
        if InitOnceComplete(once, 0, c) == FALSE {
            InitOnceComplete(once, INIT_ONCE_INIT_FAILED, std::ptr::null_mut());
            return FALSE;
        }
        if !ctx.is_null() {
            std::ptr::write_unaligned(ctx, (c as usize & !3) as *mut c_void);
        }
        TRUE
    } else {
        InitOnceComplete(once, INIT_ONCE_INIT_FAILED, std::ptr::null_mut());
        FALSE
    }
}

// ---------------------------------------------------------------------------
// SYNCHRONIZATION_BARRIER. All state fits in the guest's opaque 32 bytes.
// There is no side table or handle to reclaim when a barrier is reused.
// ---------------------------------------------------------------------------

#[repr(C)]
struct BarrierState {
    spin: i32,
    total: i32,
    cycle: usize,  // high 32 bits generation, low 32 bits arrivals
    active: usize, // participants for which DeleteSynchronizationBarrier waits
}
const _: () = assert!(std::mem::size_of::<BarrierState>() <= 32);

const BARRIER_SPIN_ONLY: u32 = 1;
const BARRIER_BLOCK_ONLY: u32 = 2;
const BARRIER_NO_DELETE: u32 = 4;
const RTL_BARRIER_TRACK_DELETE: u32 = 0x10000;

pub(crate) unsafe fn init_barrier(barrier: *mut c_void, thread_count: i32, spin_count: i32) -> i32 {
    if barrier.is_null() {
        return crate::ntdll::STATUS_INVALID_PARAMETER;
    }
    // RtlInitBarrier leaves range checking to the Win32 wrapper.
    barrier.cast::<BarrierState>().write_unaligned(BarrierState {
        spin: spin_count,
        total: thread_count,
        cycle: 0,
        active: 0,
    });
    crate::ntdll::STATUS_SUCCESS
}

pub unsafe extern "win64" fn InitializeSynchronizationBarrier(
    barrier: *mut c_void,
    thread_count: i32,
    spin_count: i32,
) -> BOOL {
    if thread_count <= 0 || spin_count < -1 || init_barrier(barrier, thread_count, spin_count) != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn DeleteSynchronizationBarrier(barrier: *mut c_void) -> BOOL {
    if !barrier.is_null() {
        let b = barrier.cast::<BarrierState>();
        let active = AtomicWord(std::ptr::addr_of_mut!((*b).active));
        // An idle barrier stays usable. NO_DELETE callers promise to keep
        // the storage alive themselves.
        let _defer = crate::thread::TerminateDeferGuard::enter();
        while active.load(Acquire) != 0 && !crate::thread::is_current_terminate_requested() {
            park_on_addr(active.addr(), TOKEN_DEFAULT, 0, None, false, &mut None, || {
                active.load(Acquire) != 0
            });
        }
    }
    TRUE
}

pub(crate) unsafe fn enter_barrier(barrier: *mut c_void, flags: u32) -> u8 {
    if barrier.is_null() {
        return 0;
    }
    let b = barrier.cast::<BarrierState>();
    let cycle = AtomicWord(std::ptr::addr_of_mut!((*b).cycle));
    let active = AtomicWord(std::ptr::addr_of_mut!((*b).active));
    let tracked = flags & RTL_BARRIER_TRACK_DELETE != 0;
    // Do not exit with a deletion reference outstanding or between the
    // last arrival and wake-all. Interrupted waits drop the reference below.
    let _defer = crate::thread::TerminateDeferGuard::enter();
    if tracked {
        active.fetch_add(1, AcqRel);
    }
    let total = std::ptr::addr_of!((*b).total).read_unaligned() as u32;
    let spin = std::ptr::addr_of!((*b).spin).read_unaligned() as u32;
    let mut prev = cycle.load(Acquire);
    let last = loop {
        let last = (prev as u32).wrapping_add(1) == total;
        // Reset arrivals and advance the generation in one operation. Fast
        // peers may reenter before previous waiters observe this release.
        let next = if last {
            (prev & !0xffff_ffffusize).wrapping_add(1usize << 32)
        } else {
            prev.wrapping_add(1)
        };
        match cycle.compare_exchange_weak(prev, next, AcqRel, Acquire) {
            Ok(_) => break last,
            Err(observed) => prev = observed,
        }
    };
    if last {
        unpark_all_key_with_wake(cycle.addr(), None);
    } else {
        let same_cycle = || cycle.load(Acquire) >> 32 == prev >> 32;
        let block = flags & BARRIER_BLOCK_ONLY != 0;
        let spin_only = !block && flags & BARRIER_SPIN_ONLY != 0;
        // Wine bounds even the default (-1) and LONG_MAX spin counts.
        let mut spins = if block { 0 } else { spin.min(2000) };
        while same_cycle() && !crate::thread::is_current_terminate_requested() {
            if spin_only || spins != 0 {
                spins = spins.saturating_sub(1);
                std::hint::spin_loop();
            } else {
                // Revalidate under the wait-bucket lock to avoid a lost wake.
                park_on_addr(cycle.addr(), TOKEN_DEFAULT, 0, None, false, &mut None, same_cycle);
            }
        }
    }
    if tracked && active.fetch_sub(1, AcqRel) == 1 {
        // Never access guest storage after dropping the final reference.
        unpark_all_key_with_wake(active.addr(), None);
    }
    last as u8
}

pub unsafe extern "win64" fn EnterSynchronizationBarrier(barrier: *mut c_void, flags: u32) -> BOOL {
    if flags & !(BARRIER_SPIN_ONLY | BARRIER_BLOCK_ONLY | BARRIER_NO_DELETE) != 0 {
        crate::unwind::raise_export_exception(
            EnterSynchronizationBarrier as *const () as usize,
            "kernel32.dll",
            "EnterSynchronizationBarrier",
            crate::ntdll::STATUS_INVALID_PARAMETER as u32,
            &[],
        );
        return FALSE;
    }
    let mut rtl_flags = flags & (BARRIER_SPIN_ONLY | BARRIER_BLOCK_ONLY);
    if flags & BARRIER_NO_DELETE == 0 {
        rtl_flags |= RTL_BARRIER_TRACK_DELETE;
    }
    enter_barrier(barrier, rtl_flags) as BOOL
}

// ---------------------------------------------------------------------------
// WaitOnAddress family (api-ms-win-core-synch-l1-2-0)
// ---------------------------------------------------------------------------

unsafe fn mem_equal(a: *const c_void, b: *const c_void, size: usize) -> bool {
    use std::sync::atomic::{fence, AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering};
    // Acquire load on the shared `Address` so lockless `WaitOnAddress` fast-path returns
    // establish a real happens-before edge on ARM64 with prior guest/host producer writes.
    match size {
        1 => {
            let av = (*(a as *const AtomicU8)).load(Ordering::Acquire);
            av == std::ptr::read_unaligned(b as *const u8)
        }
        2 => {
            let av = if (a as usize) & 1 == 0 {
                (*(a as *const AtomicU16)).load(Ordering::Acquire)
            } else {
                let v = std::ptr::read_unaligned(a as *const u16);
                fence(Ordering::Acquire);
                v
            };
            av == std::ptr::read_unaligned(b as *const u16)
        }
        4 => {
            let av = if (a as usize) & 3 == 0 {
                (*(a as *const AtomicU32)).load(Ordering::Acquire)
            } else {
                let v = std::ptr::read_unaligned(a as *const u32);
                fence(Ordering::Acquire);
                v
            };
            av == std::ptr::read_unaligned(b as *const u32)
        }
        8 => {
            let av = if (a as usize) & 7 == 0 {
                (*(a as *const AtomicU64)).load(Ordering::Acquire)
            } else {
                let v = std::ptr::read_unaligned(a as *const u64);
                fence(Ordering::Acquire);
                v
            };
            av == std::ptr::read_unaligned(b as *const u64)
        }
        _ => false,
    }
}

pub unsafe extern "win64" fn WaitOnAddress(addr: *mut c_void, cmp: *const c_void, size: usize, ms: u32) -> BOOL {
    if !matches!(size, 1 | 2 | 4 | 8) || addr.is_null() || cmp.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !mem_equal(addr, cmp, size) {
        return TRUE;
    }
    if ms == 0 {
        crate::teb::set_last_error(err::ERROR_TIMEOUT);
        return FALSE;
    }
    let key = addr as usize;
    let _scope = crate::hitch::Scope::enter(crate::hitch::ActKind::AddrWait, key as u64);
    let dl = park::deadline_from_ms(ms);
    let tracing = crate::wait_trace::enabled();
    let base_flags = if ms != INFINITE {
        crate::wait_trace::WAIT_FLAG_HAD_TIMEOUT
    } else {
        0
    };
    let (t_begin, obj_gen) = if tracing {
        let t0 = crate::hitch::now_ns();
        let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::Address, key);
        crate::wait_trace::begin_active_wait(
            crate::wait_trace::WaitObjKind::Address,
            key as u64,
            g,
            base_flags,
            t0,
        );
        (t0, g)
    } else {
        (0, 0)
    };
    let b = &WAIT_TABLE[bucket_of(key)];
    if park::spin_enabled() {
        let _spin_defer = crate::thread::TerminateDeferGuard::enter();
        if try_claim_spinner(&b.spinners) {
            let hit = park::spin_until_ticks(dl, u64::MAX, || {
                !mem_equal(addr, cmp, size) || crate::thread::is_current_terminate_requested()
            });
            b.spinners.fetch_sub(1, Release);
            drop(_spin_defer);
            if hit {
                if tracing {
                    let mut u = crate::wait_trace::WakeInfo::empty();
                    u.confidence = crate::wait_trace::WakeConfidence::Unresolved as u8;
                    crate::wait_trace::record_wait_end(
                        crate::wait_trace::WaitObjKind::Address,
                        key as u64,
                        obj_gen,
                        t_begin,
                        crate::hitch::now_ns(),
                        crate::wait_trace::WaitOutcome::SignaledSpun,
                        base_flags | crate::wait_trace::WAIT_FLAG_SPUN,
                        u,
                    );
                }
                return TRUE;
            }
        }
    }
    let mut no_if = None;
    let r = park_on_addr(key, TOKEN_DEFAULT, 0, dl, false, &mut no_if, || {
        mem_equal(addr, cmp, size)
    });
    if tracing {
        match &r {
            ParkOutcome::Unparked { wake, .. } => {
                let mut w = *wake;
                if !w.is_present() {
                    w.confidence = crate::wait_trace::WakeConfidence::Unresolved as u8;
                }
                crate::wait_trace::record_wait_end(
                    crate::wait_trace::WaitObjKind::Address,
                    key as u64,
                    obj_gen,
                    t_begin,
                    crate::hitch::now_ns(),
                    crate::wait_trace::WaitOutcome::Signaled,
                    base_flags,
                    w,
                );
            }
            ParkOutcome::TimedOut { .. } => {
                crate::wait_trace::record_wait_end(
                    crate::wait_trace::WaitObjKind::Address,
                    key as u64,
                    obj_gen,
                    t_begin,
                    crate::hitch::now_ns(),
                    crate::wait_trace::WaitOutcome::TimedOut,
                    base_flags,
                    crate::wait_trace::WakeInfo::empty(),
                );
            }
            ParkOutcome::Invalid => {
                let mut u = crate::wait_trace::WakeInfo::empty();
                u.confidence = crate::wait_trace::WakeConfidence::Unresolved as u8;
                crate::wait_trace::record_wait_end(
                    crate::wait_trace::WaitObjKind::Address,
                    key as u64,
                    obj_gen,
                    t_begin,
                    crate::hitch::now_ns(),
                    crate::wait_trace::WaitOutcome::SignaledSpun,
                    base_flags | crate::wait_trace::WAIT_FLAG_SPUN,
                    u,
                );
            }
        }
    }
    if matches!(r, ParkOutcome::TimedOut { .. }) {
        crate::teb::set_last_error(err::ERROR_TIMEOUT);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn WakeByAddressSingle(addr: *mut c_void) {
    // Per Windows docs, WakeByAddressSingle wakes the first thread to wait (FIFO).
    // `unpark_one_fifo_with_wake` issues a `SeqCst` fence before reading `bucket.bloom`
    // and skips locking/syscalls entirely when no waiter is parked in the bucket.
    let key = addr as usize;
    let winfo = if crate::wait_trace::enabled() {
        let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::Address, key);
        Some(crate::wait_trace::record_signal_and_stamp(
            crate::wait_trace::WaitObjKind::Address,
            key as u64,
            g,
            crate::wait_trace::SignalContext::guest_api(),
            crate::wait_trace::SIG_WAKE_ONE,
            0,
            None,
        ))
    } else {
        None
    };
    unpark_one_fifo_with_wake(key, winfo.as_ref());
}

pub unsafe extern "win64" fn WakeByAddressAll(addr: *mut c_void) {
    let key = addr as usize;
    let winfo = if crate::wait_trace::enabled() {
        let g = crate::wait_trace::addr_gen(crate::wait_trace::WaitObjKind::Address, key);
        Some(crate::wait_trace::record_signal_and_stamp(
            crate::wait_trace::WaitObjKind::Address,
            key as u64,
            g,
            crate::wait_trace::SignalContext::guest_api(),
            crate::wait_trace::SIG_WAKE_ALL,
            0,
            None,
        ))
    } else {
        None
    };
    unpark_all_key_with_wake(key, winfo.as_ref());
}

// ---------------------------------------------------------------------------
// Interlocked SLIST (x64 SLIST_HEADER, 16 bytes):
//   low u64: Depth:16 | Sequence:48     high u64: Reserved:4 | NextEntry:60 (ptr >> 4)
// Lock-free 128-bit CAS on 16-byte-aligned headers on aarch64 (caspal / ldaxp+stlxp);
// sharded fallback lock for unaligned headers or non-aarch64 hosts.
// ---------------------------------------------------------------------------

#[repr(C, align(16))]
pub struct SListHeader {
    lo: u64,
    hi: u64,
}

#[inline(always)]
fn slist_depth(lo: u64) -> u16 {
    lo as u16
}
#[inline(always)]
fn slist_seq(lo: u64) -> u64 {
    lo >> 16
}
#[inline(always)]
fn slist_next(hi: u64) -> *mut *mut c_void {
    ((hi >> 4) << 4) as *mut *mut c_void
}
#[inline(always)]
fn slist_pack(next: *mut *mut c_void, depth: u16, seq: u64) -> (u64, u64) {
    (depth as u64 | (seq << 16), (next as u64 >> 4) << 4)
}

#[cfg(all(target_arch = "aarch64", target_feature = "lse"))]
#[inline]
unsafe fn cas128(ptr: *mut u64, mut exp_lo: u64, mut exp_hi: u64, new_lo: u64, new_hi: u64) -> Result<(), (u64, u64)> {
    let orig_lo = exp_lo;
    let orig_hi = exp_hi;
    std::arch::asm!(
        "caspal x0, x1, x2, x3, [{ptr}]",
        ptr = in(reg) ptr,
        inout("x0") exp_lo,
        inout("x1") exp_hi,
        in("x2") new_lo,
        in("x3") new_hi,
        options(nostack, preserves_flags),
    );
    if exp_lo == orig_lo && exp_hi == orig_hi {
        Ok(())
    } else {
        Err((exp_lo, exp_hi))
    }
}

#[cfg(all(target_arch = "aarch64", not(target_feature = "lse")))]
#[inline]
unsafe fn cas128(ptr: *mut u64, exp_lo: u64, exp_hi: u64, new_lo: u64, new_hi: u64) -> Result<(), (u64, u64)> {
    let cur_lo: u64;
    let cur_hi: u64;
    std::arch::asm!(
        "1:",
        "ldaxp {cur_lo}, {cur_hi}, [{ptr}]",
        "cmp {cur_lo}, {exp_lo}",
        "ccmp {cur_hi}, {exp_hi}, #0, eq",
        "b.ne 2f",
        "stlxp {status:w}, {new_lo}, {new_hi}, [{ptr}]",
        "cbnz {status:w}, 1b",
        "b 3f",
        "2:",
        "clrex",
        "3:",
        ptr = in(reg) ptr,
        exp_lo = in(reg) exp_lo,
        exp_hi = in(reg) exp_hi,
        new_lo = in(reg) new_lo,
        new_hi = in(reg) new_hi,
        cur_lo = out(reg) cur_lo,
        cur_hi = out(reg) cur_hi,
        status = out(reg) _,
        options(nostack),
    );
    if cur_lo == exp_lo && cur_hi == exp_hi {
        Ok(())
    } else {
        Err((cur_lo, cur_hi))
    }
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn load128_acquire(h: *const SListHeader) -> (u64, u64) {
    let p = h as *const AtomicU64;
    let hi = (*p.add(1)).load(Acquire);
    let lo = (*p).load(Acquire);
    (lo, hi)
}

#[inline]
unsafe fn read_slist_unaligned(h: *const SListHeader) -> (u64, u64) {
    let p = h as *const u64;
    (std::ptr::read_unaligned(p), std::ptr::read_unaligned(p.add(1)))
}

#[inline]
unsafe fn write_slist_unaligned(h: *mut SListHeader, lo: u64, hi: u64) {
    let p = h as *mut u64;
    std::ptr::write_unaligned(p, lo);
    std::ptr::write_unaligned(p.add(1), hi);
}

pub unsafe extern "win64" fn InitializeSListHead(h: *mut SListHeader) {
    if (h as usize) & 15 == 0 {
        let p = h as *const AtomicU64;
        (*p).store(0, Release);
        (*p.add(1)).store(0, Release);
    } else {
        let _g = unaligned_lock(h as usize);
        write_slist_unaligned(h, 0, 0);
    }
}

pub unsafe extern "win64" fn InterlockedPushEntrySList(h: *mut SListHeader, e: *mut *mut c_void) -> *mut c_void {
    #[cfg(target_arch = "aarch64")]
    if (h as usize) & 15 == 0 {
        let (mut lo, mut hi) = load128_acquire(h);
        loop {
            let old = slist_next(hi);
            std::ptr::write_unaligned(e, old as *mut c_void);
            let (new_lo, new_hi) = slist_pack(e, slist_depth(lo).wrapping_add(1), slist_seq(lo).wrapping_add(1));
            match cas128(h as *mut u64, lo, hi, new_lo, new_hi) {
                Ok(()) => return old as *mut c_void,
                Err((c_lo, c_hi)) => {
                    lo = c_lo;
                    hi = c_hi;
                }
            }
        }
    }
    let _g = unaligned_lock(h as usize);
    let (lo, hi) = read_slist_unaligned(h);
    let old = slist_next(hi);
    std::ptr::write_unaligned(e, old as *mut c_void);
    let (new_lo, new_hi) = slist_pack(e, slist_depth(lo).wrapping_add(1), slist_seq(lo).wrapping_add(1));
    write_slist_unaligned(h, new_lo, new_hi);
    old as *mut c_void
}

pub(crate) unsafe fn first_entry_slist(h: *const SListHeader) -> *mut c_void {
    #[cfg(target_arch = "aarch64")]
    if (h as usize) & 15 == 0 {
        return slist_next((*(h.cast::<AtomicU64>().add(1))).load(Acquire)).cast();
    }
    let _g = unaligned_lock(h as usize);
    slist_next(read_slist_unaligned(h).1).cast()
}

// On Win64 the fastcall and Ex entry points have identical ABIs.
pub unsafe extern "win64" fn InterlockedPushListSList(
    h: *mut SListHeader,
    first: *mut *mut c_void,
    last: *mut *mut c_void,
    count: u32,
) -> *mut c_void {
    InterlockedPushListSListEx(h, first, last, count)
}

pub unsafe extern "win64" fn InterlockedPushListSListEx(
    h: *mut SListHeader,
    first: *mut *mut c_void,
    last: *mut *mut c_void,
    count: u32,
) -> *mut c_void {
    #[cfg(target_arch = "aarch64")]
    if (h as usize) & 15 == 0 {
        let (mut lo, mut hi) = load128_acquire(h);
        loop {
            let old = slist_next(hi);
            std::ptr::write_unaligned(last, old as *mut c_void);
            let (new_lo, new_hi) =
                slist_pack(first, slist_depth(lo).wrapping_add(count as u16), slist_seq(lo).wrapping_add(1));
            match cas128(h as *mut u64, lo, hi, new_lo, new_hi) {
                Ok(()) => return old as *mut c_void,
                Err((c_lo, c_hi)) => {
                    lo = c_lo;
                    hi = c_hi;
                }
            }
        }
    }
    let _g = unaligned_lock(h as usize);
    let (lo, hi) = read_slist_unaligned(h);
    let old = slist_next(hi);
    std::ptr::write_unaligned(last, old as *mut c_void);
    let (new_lo, new_hi) =
        slist_pack(first, slist_depth(lo).wrapping_add(count as u16), slist_seq(lo).wrapping_add(1));
    write_slist_unaligned(h, new_lo, new_hi);
    old as *mut c_void
}

pub unsafe extern "win64" fn InterlockedPopEntrySList(h: *mut SListHeader) -> *mut c_void {
    #[cfg(target_arch = "aarch64")]
    if (h as usize) & 15 == 0 {
        let (mut lo, mut hi) = load128_acquire(h);
        loop {
            let first = slist_next(hi);
            if first.is_null() {
                return std::ptr::null_mut();
            }
            let next = std::ptr::read_unaligned(first) as *mut *mut c_void;
            let (new_lo, new_hi) = slist_pack(next, slist_depth(lo).wrapping_sub(1), slist_seq(lo).wrapping_add(1));
            match cas128(h as *mut u64, lo, hi, new_lo, new_hi) {
                Ok(()) => return first as *mut c_void,
                Err((c_lo, c_hi)) => {
                    lo = c_lo;
                    hi = c_hi;
                }
            }
        }
    }
    let _g = unaligned_lock(h as usize);
    let (lo, hi) = read_slist_unaligned(h);
    let first = slist_next(hi);
    if first.is_null() {
        return std::ptr::null_mut();
    }
    let next = std::ptr::read_unaligned(first) as *mut *mut c_void;
    let (new_lo, new_hi) = slist_pack(next, slist_depth(lo).wrapping_sub(1), slist_seq(lo).wrapping_add(1));
    write_slist_unaligned(h, new_lo, new_hi);
    first as *mut c_void
}

pub unsafe extern "win64" fn InterlockedFlushSList(h: *mut SListHeader) -> *mut c_void {
    #[cfg(target_arch = "aarch64")]
    if (h as usize) & 15 == 0 {
        let (mut lo, mut hi) = load128_acquire(h);
        loop {
            let first = slist_next(hi);
            if first.is_null() {
                return std::ptr::null_mut();
            }
            let (new_lo, new_hi) = slist_pack(std::ptr::null_mut(), 0, slist_seq(lo).wrapping_add(1));
            match cas128(h as *mut u64, lo, hi, new_lo, new_hi) {
                Ok(()) => return first as *mut c_void,
                Err((c_lo, c_hi)) => {
                    lo = c_lo;
                    hi = c_hi;
                }
            }
        }
    }
    let _g = unaligned_lock(h as usize);
    let (lo, hi) = read_slist_unaligned(h);
    let first = slist_next(hi);
    let (new_lo, new_hi) = slist_pack(std::ptr::null_mut(), 0, slist_seq(lo).wrapping_add(1));
    write_slist_unaligned(h, new_lo, new_hi);
    first as *mut c_void
}

pub unsafe extern "win64" fn QueryDepthSList(h: *mut SListHeader) -> u16 {
    #[cfg(target_arch = "aarch64")]
    if (h as usize) & 15 == 0 {
        return slist_depth((*(h as *const AtomicU64)).load(Acquire));
    }
    let _g = unaligned_lock(h as usize);
    slist_depth(read_slist_unaligned(h).0)
}

// ---------------------------------------------------------------------------
// Shared host-side reentrant mutex (`ReentrantLock`) for subsystem DLLs
// ---------------------------------------------------------------------------

/// Reentrant host mutex keyed by `std::thread::ThreadId`, usable directly in
/// `static` items (`const fn new()`). Shared by `mfplat.rs` (`IMFAttributes`
/// `LockStore`/`UnlockStore`) and `bink2w64.rs` (`BinkUtilMutex`).
#[allow(dead_code)]
pub(crate) struct ReentrantLock {
    state: std::sync::Mutex<(Option<std::thread::ThreadId>, u32)>,
    cv: std::sync::Condvar,
}

#[allow(dead_code)]
impl ReentrantLock {
    pub(crate) const fn new() -> Self {
        Self {
            state: std::sync::Mutex::new((None, 0)),
            cv: std::sync::Condvar::new(),
        }
    }

    pub(crate) fn lock(&self) {
        let me = std::thread::current().id();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(owner) = st.0 {
            if owner == me {
                st.1 = st.1.saturating_add(1);
                return;
            }
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        st.0 = Some(me);
        st.1 = 1;
    }

    pub(crate) fn try_lock(&self) -> bool {
        let me = std::thread::current().id();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.0 {
            None => {
                st.0 = Some(me);
                st.1 = 1;
                true
            }
            Some(owner) if owner == me => {
                st.1 = st.1.saturating_add(1);
                true
            }
            Some(_) => false,
        }
    }

    pub(crate) fn lock_timeout(&self, timeout: Duration) -> bool {
        let me = std::thread::current().id();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.0 == Some(me) {
            st.1 = st.1.saturating_add(1);
            return true;
        }
        if st.0.is_none() {
            st.0 = Some(me);
            st.1 = 1;
            return true;
        }
        if timeout.is_zero() {
            return false;
        }
        let deadline = Instant::now() + timeout;
        while st.0.is_some() {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next_st, res) = self
                .cv
                .wait_timeout(st, rem)
                .unwrap_or_else(|e| e.into_inner());
            st = next_st;
            if st.0.is_none() {
                break;
            }
            if res.timed_out() {
                return false;
            }
        }
        st.0 = Some(me);
        st.1 = 1;
        true
    }

    /// Release one recursion level. Returns `true` if the current thread owned the lock.
    pub(crate) fn unlock(&self) -> bool {
        let me = std::thread::current().id();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.0 != Some(me) || st.1 == 0 {
            return false;
        }
        st.1 -= 1;
        if st.1 == 0 {
            st.0 = None;
            self.cv.notify_one();
        }
        true
    }

    /// Execute `f` while holding this reentrant lock, unlocking on exit/unwind.
    pub(crate) fn with_lock<R>(&self, f: impl FnOnce() -> R) -> R {
        self.lock();
        struct Guard<'a>(&'a ReentrantLock);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.unlock();
            }
        }
        let _g = Guard(self);
        f()
    }
}

impl Default for ReentrantLock {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::sync::Arc;

    #[test]
    fn barrier_reuses_generations_with_unaligned_storage() {
        #[repr(align(16))]
        struct Storage([u8; 48]);
        let mut raw = Storage([0x5a; 48]);
        unsafe {
            let barrier = raw.0.as_mut_ptr().add(1).cast::<c_void>();
            assert_eq!(InitializeSynchronizationBarrier(std::ptr::null_mut(), 1, 0), FALSE);
            assert_eq!(InitializeSynchronizationBarrier(barrier, 0, 0), FALSE);
            assert_eq!(InitializeSynchronizationBarrier(barrier, 1, -2), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(InitializeSynchronizationBarrier(barrier, 1, -1), TRUE);
            for flags in [0, BARRIER_SPIN_ONLY, BARRIER_BLOCK_ONLY, BARRIER_NO_DELETE] {
                assert_eq!(EnterSynchronizationBarrier(barrier, flags), TRUE);
            }
            assert_eq!(DeleteSynchronizationBarrier(barrier), TRUE);
            assert_eq!(InitializeSynchronizationBarrier(barrier, 3, 0), TRUE);
            let address = barrier as usize;
            let workers = std::thread::scope(|scope| {
                let mut workers = Vec::new();
                for _ in 0..3 {
                    workers.push(scope.spawn(move || {
                        let mut leaders = [0; 32];
                        for (i, result) in leaders.iter_mut().enumerate() {
                            let flags = if i % 2 == 0 { BARRIER_BLOCK_ONLY } else { 0 };
                            *result = EnterSynchronizationBarrier(address as *mut c_void, flags);
                        }
                        leaders
                    }));
                }
                workers.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>()
            });
            for i in 0..32 {
                assert_eq!(workers.iter().map(|worker| worker[i]).sum::<i32>(), 1);
            }
            assert_eq!(DeleteSynchronizationBarrier(barrier), TRUE);
            assert_eq!((raw.0[0], raw.0[33]), (0x5a, 0x5a));
        }
    }

    #[test]
    fn legacy_critical_section_and_slist_lifecycle() {
        #[repr(align(16))]
        struct Storage([u8; 48]);
        #[repr(C, align(16))]
        struct Entry(*mut c_void);
        let mut raw = Storage([0x5a; 48]);
        unsafe {
            let cs = raw.0.as_mut_ptr().add(1).cast::<CriticalSection>();
            assert_eq!(InitializeCriticalSectionAndSpinCount(cs, 17), TRUE);
            EnterCriticalSection(cs);
            assert!(is_cs_locked(cs));
            assert!(is_cs_locked_by_thread(cs, crate::teb::thread_id() as usize));
            LeaveCriticalSection(cs);
            assert!(!is_cs_locked(cs));
            UninitializeCriticalSection(cs);
            assert_eq!(SetCriticalSectionSpinCount(cs, 19), 17);
            ReinitializeCriticalSection(cs);
            assert_eq!(SetCriticalSectionSpinCount(cs, 0), 0);
            UninitializeCriticalSection(cs);
            assert_eq!((raw.0[0], raw.0[41]), (0x5a, 0x5a));

            let header = raw.0.as_mut_ptr().add(1).cast::<SListHeader>();
            InitializeSListHead(header);
            let mut b = Entry(std::ptr::null_mut());
            let mut a = Entry((&mut b as *mut Entry).cast());
            let first = (&mut a as *mut Entry).cast();
            let last = (&mut b as *mut Entry).cast();
            assert!(InterlockedPushListSList(header, first, last, 2).is_null());
            assert_eq!(QueryDepthSList(header), 2);
            assert_eq!(first_entry_slist(header), first.cast());
            assert_eq!(InterlockedPopEntrySList(header), first.cast());
            assert_eq!(InterlockedFlushSList(header), last.cast());
            assert!(first_entry_slist(header).is_null());
        }
    }

    #[test]
    fn critical_section_contention() {
        struct Shared(std::cell::UnsafeCell<(CriticalSection, u64)>);
        unsafe impl Sync for Shared {}
        unsafe impl Send for Shared {}
        let s = Arc::new(Shared(std::cell::UnsafeCell::new((unsafe { std::mem::zeroed() }, 0))));
        unsafe { InitializeCriticalSection(&mut (*s.0.get()).0) };
        let hs: Vec<_> = (0..8)
            .map(|_| {
                let s = s.clone();
                std::thread::spawn(move || unsafe {
                    let p = s.0.get();
                    for _ in 0..10_000 {
                        EnterCriticalSection(&mut (*p).0);
                        EnterCriticalSection(&mut (*p).0); // recursion
                        (*p).1 += 1;
                        LeaveCriticalSection(&mut (*p).0);
                        LeaveCriticalSection(&mut (*p).0);
                    }
                    crate::teb::uninstall();
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(unsafe { (*s.0.get()).1 }, 80_000);
    }

    #[test]
    fn srw_and_cv() {
        let lock = Box::leak(Box::new(AtomicUsize::new(0))) as *mut AtomicUsize as usize;
        let cv = Box::leak(Box::new(AtomicUsize::new(0))) as *mut AtomicUsize as usize;
        let flag = Arc::new(AtomicU32::new(0));
        let f2 = flag.clone();
        let t = std::thread::spawn(move || unsafe {
            AcquireSRWLockExclusive(lock as _);
            while f2.load(SeqCst) == 0 {
                SleepConditionVariableSRW(cv as _, lock as _, INFINITE, 0);
            }
            ReleaseSRWLockExclusive(lock as _);
            crate::teb::uninstall();
        });
        std::thread::sleep(Duration::from_millis(20));
        unsafe {
            AcquireSRWLockExclusive(lock as _);
            flag.store(1, SeqCst);
            ReleaseSRWLockExclusive(lock as _);
            WakeAllConditionVariable(cv as _);
        }
        t.join().unwrap();
    }

    #[test]
    fn srw_mixed_exclusive_and_shared_contention() {
        struct Shared(std::cell::UnsafeCell<(AtomicUsize, u64)>);
        unsafe impl Sync for Shared {}
        unsafe impl Send for Shared {}
        let s = Arc::new(Shared(std::cell::UnsafeCell::new((AtomicUsize::new(0), 0))));
        let writers: Vec<_> = (0..4)
            .map(|_| {
                let s = s.clone();
                std::thread::spawn(move || unsafe {
                    let p = s.0.get();
                    for _ in 0..2000 {
                        AcquireSRWLockExclusive(&(*p).0 as *const AtomicUsize as *mut c_void);
                        (*p).1 += 1;
                        ReleaseSRWLockExclusive(&(*p).0 as *const AtomicUsize as *mut c_void);
                    }
                    crate::teb::uninstall();
                })
            })
            .collect();
        let readers: Vec<_> = (0..4)
            .map(|_| {
                let s = s.clone();
                std::thread::spawn(move || unsafe {
                    let p = s.0.get();
                    let mut last = 0u64;
                    for _ in 0..4000 {
                        AcquireSRWLockShared(&(*p).0 as *const AtomicUsize as *mut c_void);
                        let cur = (*p).1;
                        assert!(cur >= last, "SRWLock reader observed non-monotonic value");
                        last = cur;
                        ReleaseSRWLockShared(&(*p).0 as *const AtomicUsize as *mut c_void);
                    }
                    crate::teb::uninstall();
                })
            })
            .collect();
        for h in writers.into_iter().chain(readers) {
            h.join().unwrap();
        }
        assert_eq!(unsafe { (*s.0.get()).1 }, 8000);
        assert_eq!(unsafe { (*s.0.get()).0.load(SeqCst) }, 0, "SRWLock state must return to 0 with SRW_PARKED cleared");
    }

    #[test]
    fn slist() {
        unsafe {
            let mut h = SListHeader { lo: 0, hi: 0 };
            #[repr(C, align(16))]
            struct E(*mut c_void, u64);
            let mut a = E(std::ptr::null_mut(), 1);
            let mut b = E(std::ptr::null_mut(), 2);
            InterlockedPushEntrySList(&mut h, &mut a as *mut E as _);
            InterlockedPushEntrySList(&mut h, &mut b as *mut E as _);
            assert_eq!(QueryDepthSList(&mut h), 2);
            assert_eq!(InterlockedPopEntrySList(&mut h), &mut b as *mut E as *mut c_void);
            assert_eq!(InterlockedPopEntrySList(&mut h), &mut a as *mut E as *mut c_void);
            assert!(InterlockedPopEntrySList(&mut h).is_null());
        }
    }

    #[test]
    fn unaligned_critical_section_mutual_exclusion() {
        #[repr(align(16))]
        struct Buf([u8; 64]);
        struct Shared(std::cell::UnsafeCell<(Buf, Buf, u64, u32)>);
        unsafe impl Sync for Shared {}
        unsafe impl Send for Shared {}

        let s = Arc::new(Shared(std::cell::UnsafeCell::new((Buf([0; 64]), Buf([0; 64]), 0, 0))));
        unsafe {
            let p = s.0.get();
            let cs = (*p).0.0.as_mut_ptr().add(1) as *mut CriticalSection;
            assert_ne!((cs as usize) & 7, 0);
            InitializeCriticalSection(cs);
            let cv = (*p).1.0.as_mut_ptr().add(3) as *mut c_void;
            assert_ne!((cv as usize) & 7, 0);
            InitializeConditionVariable(cv);
        }

        // 1. Multi-threaded mutual exclusion + recursion on unaligned CRITICAL_SECTION.
        let hs: Vec<_> = (0..8)
            .map(|_| {
                let s = s.clone();
                std::thread::spawn(move || unsafe {
                    let p = s.0.get();
                    let cs = (*p).0.0.as_mut_ptr().add(1) as *mut CriticalSection;
                    let tid = crate::teb::thread_id() as usize;
                    for _ in 0..4_000 {
                        EnterCriticalSection(cs);
                        assert!(is_cs_locked_by_thread(cs, tid));
                        assert_eq!(TryEnterCriticalSection(cs), TRUE); // recursive
                        let v = (*p).2;
                        std::hint::spin_loop();
                        (*p).2 = v + 1;
                        LeaveCriticalSection(cs);
                        LeaveCriticalSection(cs);
                    }
                    crate::teb::uninstall();
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(unsafe { (*s.0.get()).2 }, 32_000);

        // 2. SleepConditionVariableCS with recursive unaligned CS + unaligned CV.
        let s2 = s.clone();
        let waiter = std::thread::spawn(move || unsafe {
            let p = s2.0.get();
            let cs = (*p).0.0.as_mut_ptr().add(1) as *mut CriticalSection;
            let cv = (*p).1.0.as_mut_ptr().add(3) as *mut c_void;
            EnterCriticalSection(cs);
            EnterCriticalSection(cs); // recursion depth = 2
            while (*p).3 == 0 {
                assert_eq!(SleepConditionVariableCS(cv, cs, INFINITE), TRUE);
            }
            assert_eq!(cs_get_recursion(cs), 2);
            LeaveCriticalSection(cs);
            LeaveCriticalSection(cs);
            crate::teb::uninstall();
        });
        std::thread::sleep(Duration::from_millis(15));
        unsafe {
            let p = s.0.get();
            let cs = (*p).0.0.as_mut_ptr().add(1) as *mut CriticalSection;
            let cv = (*p).1.0.as_mut_ptr().add(3) as *mut c_void;
            EnterCriticalSection(cs);
            (*p).3 = 1;
            LeaveCriticalSection(cs);
            WakeConditionVariable(cv);
        }
        waiter.join().unwrap();
    }

    #[test]
    fn srw_writer_priority_and_clean_state() {
        use std::sync::atomic::AtomicBool;
        let lock = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let writer_done = Arc::new(AtomicBool::new(false));

        // Continuous readers holding overlapping shared locks.
        let readers: Vec<_> = (0..4)
            .map(|_| {
                let l = lock.clone();
                let st = stop.clone();
                std::thread::spawn(move || unsafe {
                    let p = &*l as *const AtomicUsize as *mut c_void;
                    while !st.load(Relaxed) {
                        AcquireSRWLockShared(p);
                        std::thread::sleep(Duration::from_micros(200));
                        ReleaseSRWLockShared(p);
                    }
                    crate::teb::uninstall();
                })
            })
            .collect();

        std::thread::sleep(Duration::from_millis(10));
        let l_w = lock.clone();
        let wd = writer_done.clone();
        let writer = std::thread::spawn(move || unsafe {
            let p = &*l_w as *const AtomicUsize as *mut c_void;
            for _ in 0..20 {
                AcquireSRWLockExclusive(p);
                ReleaseSRWLockExclusive(p);
            }
            wd.store(true, Release);
            crate::teb::uninstall();
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while !writer_done.load(Acquire) {
            assert!(Instant::now() < deadline, "SRWLock writer starved by continuous readers");
            std::thread::sleep(Duration::from_millis(5));
        }
        stop.store(true, Release);
        writer.join().unwrap();
        for r in readers {
            r.join().unwrap();
        }
        assert_eq!(lock.load(SeqCst), 0);
    }

    #[test]
    fn cv_zero_waiter_wake_fast_path() {
        let mut cv: usize = 0;
        let p = &mut cv as *mut usize as *mut c_void;
        unsafe {
            InitializeConditionVariable(p);
            // Zero-waiter wakes must be a no-op without modifying the CV word.
            WakeConditionVariable(p);
            WakeAllConditionVariable(p);
            assert_eq!(cv, 0);
        }
    }

    #[test]
    fn slist_concurrent_push_pop_and_unaligned() {
        #[repr(C, align(16))]
        struct Node {
            _next: *mut c_void,
            _tag: usize,
        }
        struct SharedHeader(std::cell::UnsafeCell<SListHeader>);
        unsafe impl Sync for SharedHeader {}
        unsafe impl Send for SharedHeader {}

        let hdr = Arc::new(SharedHeader(std::cell::UnsafeCell::new(SListHeader { lo: 0, hi: 0 })));
        unsafe { InitializeSListHead(hdr.0.get()) };

        const THREADS: usize = 4;
        const PER_THREAD: usize = 512;
        let popped = Arc::new(AtomicUsize::new(0));
        // Keep all nodes alive until every thread finishes to avoid ABA use-after-free.
        let mut pools: Vec<Box<[Node]>> = (0..THREADS)
            .map(|t| {
                (0..PER_THREAD)
                    .map(|i| Node { _next: std::ptr::null_mut(), _tag: t * PER_THREAD + i })
                    .collect::<Vec<_>>()
                    .into_boxed_slice()
            })
            .collect();
        let raw_pools: Vec<usize> = pools.iter_mut().map(|b| b.as_mut_ptr() as usize).collect();

        let hs: Vec<_> = raw_pools
            .into_iter()
            .map(|base| {
                let hdr = hdr.clone();
                let popped = popped.clone();
                std::thread::spawn(move || unsafe {
                    let h = hdr.0.get();
                    let nodes = base as *mut Node;
                    for i in 0..PER_THREAD {
                        let n = nodes.add(i);
                        InterlockedPushEntrySList(h, n as *mut *mut c_void);
                        if i % 2 == 1 && !InterlockedPopEntrySList(h).is_null() {
                            popped.fetch_add(1, Relaxed);
                        }
                    }
                    while !InterlockedPopEntrySList(h).is_null() {
                        popped.fetch_add(1, Relaxed);
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(popped.load(Acquire), THREADS * PER_THREAD);
        assert_eq!(unsafe { QueryDepthSList(hdr.0.get()) }, 0);
        assert!(unsafe { InterlockedPopEntrySList(hdr.0.get()) }.is_null());
        drop(pools);

        // Unaligned SListHeader fallback path.
        #[repr(align(16))]
        struct Raw([u8; 32]);
        let mut raw = Raw([0u8; 32]);
        unsafe {
            let uh = raw.0.as_mut_ptr().add(1) as *mut SListHeader;
            assert_ne!((uh as usize) & 15, 0);
            InitializeSListHead(uh);
            let mut a = Node { _next: std::ptr::null_mut(), _tag: 1 };
            let mut b = Node { _next: std::ptr::null_mut(), _tag: 2 };
            InterlockedPushEntrySList(uh, &mut a as *mut Node as _);
            InterlockedPushEntrySList(uh, &mut b as *mut Node as _);
            assert_eq!(QueryDepthSList(uh), 2);
            assert_eq!(InterlockedPopEntrySList(uh), &mut b as *mut Node as *mut c_void);
            assert_eq!(InterlockedFlushSList(uh), &mut a as *mut Node as *mut c_void);
            assert_eq!(QueryDepthSList(uh), 0);
        }
    }

    #[test]
    fn reentrant_lock_recursion_timeout_and_contention() {
        let lock = Arc::new(ReentrantLock::new());
        assert!(!lock.unlock(), "unlocking unowned lock must return false");

        // Same-thread reentrancy via lock / try_lock / with_lock.
        lock.lock();
        assert!(lock.try_lock());
        let nested = lock.with_lock(|| 42u32);
        assert_eq!(nested, 42);

        // Other thread sees try_lock == false, lock_timeout == false, unlock == false.
        let l2 = lock.clone();
        let probe = std::thread::spawn(move || {
            assert!(!l2.try_lock());
            assert!(!l2.lock_timeout(Duration::from_millis(15)));
            assert!(!l2.unlock());
        });
        probe.join().unwrap();

        // Still requires 2 unlocks (one for lock(), one for try_lock()).
        assert!(lock.unlock());
        let l3 = lock.clone();
        let probe2 = std::thread::spawn(move || !l3.try_lock());
        assert!(probe2.join().unwrap(), "must remain held after 1 of 2 unlocks");
        assert!(lock.unlock());
        assert!(!lock.unlock());

        // Multi-threaded mutual exclusion + recursion stress.
        let counter = Arc::new(std::cell::UnsafeCell::new(0u64));
        struct SyncCounter(Arc<std::cell::UnsafeCell<u64>>);
        unsafe impl Send for SyncCounter {}
        unsafe impl Sync for SyncCounter {}
        let shared = Arc::new(SyncCounter(counter));

        let hs: Vec<_> = (0..6)
            .map(|_| {
                let l = lock.clone();
                let sc = shared.clone();
                std::thread::spawn(move || {
                    for _ in 0..1000 {
                        l.with_lock(|| {
                            l.with_lock(|| unsafe {
                                *sc.0.get() += 1;
                            });
                        });
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(unsafe { *shared.0.get() }, 6000);
    }

    #[test]
    fn init_once_async_parallel_race_and_check_only() {
        use std::sync::Barrier;

        unsafe {
            let mut once: usize = 0;
            let p = &mut once as *mut usize as *mut c_void;
            InitOnceInitialize(p);

            // INIT_ONCE_CHECK_ONLY before completion returns FALSE with ERROR_GEN_FAILURE.
            let mut pending: BOOL = TRUE;
            let mut ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(InitOnceBeginInitialize(p, INIT_ONCE_CHECK_ONLY, &mut pending, &mut ctx), FALSE);
            assert_eq!(pending, FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_GEN_FAILURE);

            // Invalid flag combination: INIT_ONCE_CHECK_ONLY | INIT_ONCE_ASYNC.
            assert_eq!(
                InitOnceBeginInitialize(p, INIT_ONCE_CHECK_ONLY | INIT_ONCE_ASYNC, &mut pending, &mut ctx),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // 4 threads concurrently call InitOnceBeginInitialize(INIT_ONCE_ASYNC) without blocking each other.
            // Exactly ONE thread wins InitOnceComplete(INIT_ONCE_ASYNC); the other 3 get FALSE.
            let shared_once = Arc::new(AtomicUsize::new(0));
            let barrier = Arc::new(Barrier::new(4));
            let wins = Arc::new(AtomicUsize::new(0));
            let losses = Arc::new(AtomicUsize::new(0));
            let hs: Vec<_> = (1usize..=4)
                .map(|id| {
                    let so = Arc::clone(&shared_once);
                    let b = Arc::clone(&barrier);
                    let w = Arc::clone(&wins);
                    let l = Arc::clone(&losses);
                    std::thread::spawn(move || {
                        let op = &*so as *const AtomicUsize as *mut c_void;
                        let mut pend: BOOL = FALSE;
                        let mut out_ctx: *mut c_void = std::ptr::null_mut();
                        assert_eq!(InitOnceBeginInitialize(op, INIT_ONCE_ASYNC, &mut pend, &mut out_ctx), TRUE);
                        assert_eq!(pend, TRUE, "all racing async threads must enter pending without blocking");
                        // Barrier proves all 4 threads entered INIT_ONCE_ASYNC simultaneously (would deadlock if treated as sync!).
                        b.wait();
                        let val = (id * 0x100) as *mut c_void;
                        if InitOnceComplete(op, INIT_ONCE_ASYNC, val) == TRUE {
                            w.fetch_add(1, AcqRel);
                        } else {
                            assert_eq!(crate::teb::last_error(), err::ERROR_GEN_FAILURE);
                            l.fetch_add(1, AcqRel);
                        }
                        crate::teb::uninstall();
                    })
                })
                .collect();
            for h in hs {
                h.join().unwrap();
            }
            assert_eq!(wins.load(Acquire), 1);
            assert_eq!(losses.load(Acquire), 3);

            // Subsequent INIT_ONCE_CHECK_ONLY succeeds and returns the winning context.
            let op = &*shared_once as *const AtomicUsize as *mut c_void;
            let mut final_pend: BOOL = TRUE;
            let mut final_ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(InitOnceBeginInitialize(op, INIT_ONCE_CHECK_ONLY, &mut final_pend, &mut final_ctx), TRUE);
            assert_eq!(final_pend, FALSE);
            let v = final_ctx as usize;
            assert!([0x100, 0x200, 0x300, 0x400].contains(&v), "unexpected winning ctx {v:#x}");
        }
    }

    #[test]
    fn cv_srw_and_wait_on_address_adaptive_spin_stress() {
        use std::sync::atomic::AtomicU64;

        // 1. Producer/consumer queue over SRWLock + CONDITION_VARIABLE exercising both
        //    spinning wakes (CV_PARKED == 0) and parked wakes (CV_PARKED > 0) + timeouts.
        struct SharedQueue {
            lock: AtomicUsize,
            cv: AtomicUsize,
            items: AtomicU64,
            done: AtomicU32,
        }
        let q = Arc::new(SharedQueue {
            lock: AtomicUsize::new(0),
            cv: AtomicUsize::new(0),
            items: AtomicU64::new(0),
            done: AtomicU32::new(0),
        });
        const CONSUMERS: usize = 6;
        const TOTAL: u64 = 2_000;
        let consumed = Arc::new(AtomicU64::new(0));
        let mut hs = Vec::new();
        for cid in 0..CONSUMERS {
            let q = Arc::clone(&q);
            let c = Arc::clone(&consumed);
            hs.push(std::thread::spawn(move || unsafe {
                let lp = &q.lock as *const AtomicUsize as *mut c_void;
                let cvp = &q.cv as *const AtomicUsize as *mut c_void;
                loop {
                    AcquireSRWLockExclusive(lp);
                    while q.items.load(Relaxed) == 0 && q.done.load(Relaxed) == 0 {
                        let ms = if cid % 3 == 0 { 1 } else { INFINITE };
                        let _ = SleepConditionVariableSRW(cvp, lp, ms, 0);
                    }
                    let got = if q.items.load(Relaxed) > 0 {
                        q.items.fetch_sub(1, Relaxed);
                        true
                    } else {
                        false
                    };
                    let finished = q.done.load(Relaxed) != 0 && q.items.load(Relaxed) == 0;
                    ReleaseSRWLockExclusive(lp);
                    if got {
                        c.fetch_add(1, AcqRel);
                    } else if finished {
                        break;
                    }
                }
                crate::teb::uninstall();
            }));
        }

        unsafe {
            let lp = &q.lock as *const AtomicUsize as *mut c_void;
            let cvp = &q.cv as *const AtomicUsize as *mut c_void;
            for i in 0..TOTAL {
                AcquireSRWLockExclusive(lp);
                q.items.fetch_add(1, Relaxed);
                ReleaseSRWLockExclusive(lp);
                if i % 16 == 0 {
                    WakeAllConditionVariable(cvp);
                } else {
                    WakeConditionVariable(cvp);
                }
                if i % 200 == 0 {
                    std::thread::sleep(Duration::from_micros(200));
                }
            }
            AcquireSRWLockExclusive(lp);
            q.done.store(1, Release);
            ReleaseSRWLockExclusive(lp);
            WakeAllConditionVariable(cvp);
        }
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(consumed.load(Acquire), TOTAL);
        assert_eq!(q.lock.load(SeqCst), 0);
        assert_eq!(
            q.cv.load(SeqCst) & (CV_ACTIVE_MASK | CV_PARKED_MASK),
            0,
            "CV active and parked waiter counts must return to 0"
        );

        // 2. WaitOnAddress / WakeByAddressSingle / WakeByAddressAll rapid handoff + timeout.
        let addr = Arc::new(AtomicU32::new(0));
        let a2 = Arc::clone(&addr);
        let waiter = std::thread::spawn(move || unsafe {
            let p = &*a2 as *const AtomicU32 as *mut c_void;
            for expected in 0u32..500 {
                let cmp = expected;
                while a2.load(Acquire) == expected {
                    assert_eq!(WaitOnAddress(p, &cmp as *const u32 as *const c_void, 4, 5_000), TRUE);
                }
            }
            // Timeout path on unchanged address.
            let stay = 500u32;
            assert_eq!(WaitOnAddress(p, &stay as *const u32 as *const c_void, 4, 5), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_TIMEOUT);
            crate::teb::uninstall();
        });
        unsafe {
            let p = &*addr as *const AtomicU32 as *mut c_void;
            for next in 1u32..=500 {
                addr.store(next, Release);
                if next % 10 == 0 {
                    WakeByAddressAll(p);
                } else {
                    WakeByAddressSingle(p);
                }
                if next % 50 == 0 {
                    std::thread::sleep(Duration::from_micros(100));
                }
            }
        }
        waiter.join().unwrap();
    }

    #[test]
    fn srw_cv_job_pool_16_workers_no_lost_wakeups_and_morphing() {
        use std::sync::atomic::AtomicU64;
        use std::sync::Barrier;

        struct Pool {
            lock: AtomicUsize,
            cv: AtomicUsize,
            jobs: AtomicU64,
            done: AtomicU32,
        }

        let pool = Arc::new(Pool {
            lock: AtomicUsize::new(0),
            cv: AtomicUsize::new(0),
            jobs: AtomicU64::new(0),
            done: AtomicU32::new(0),
        });
        const WORKERS: usize = 16;
        const WAVES: u64 = 120;
        const JOBS_PER_WAVE: u64 = 32;
        let expected_total = WAVES * JOBS_PER_WAVE;
        let completed = Arc::new(AtomicU64::new(0));
        let start = Arc::new(Barrier::new(WORKERS + 1));

        let mut workers = Vec::with_capacity(WORKERS);
        for _ in 0..WORKERS {
            let p = Arc::clone(&pool);
            let done_cnt = Arc::clone(&completed);
            let b = Arc::clone(&start);
            workers.push(std::thread::spawn(move || unsafe {
                let lp = &p.lock as *const AtomicUsize as *mut c_void;
                let cvp = &p.cv as *const AtomicUsize as *mut c_void;
                b.wait();
                loop {
                    AcquireSRWLockExclusive(lp);
                    while p.jobs.load(Relaxed) == 0 && p.done.load(Relaxed) == 0 {
                        assert_eq!(SleepConditionVariableSRW(cvp, lp, INFINITE, 0), TRUE);
                    }
                    let got = if p.jobs.load(Relaxed) > 0 {
                        p.jobs.fetch_sub(1, Relaxed);
                        true
                    } else {
                        false
                    };
                    let quit = p.done.load(Relaxed) != 0 && p.jobs.load(Relaxed) == 0;
                    ReleaseSRWLockExclusive(lp);
                    if got {
                        done_cnt.fetch_add(1, AcqRel);
                    } else if quit {
                        break;
                    }
                }
                crate::teb::uninstall();
            }));
        }

        start.wait();
        unsafe {
            let lp = &pool.lock as *const AtomicUsize as *mut c_void;
            let cvp = &pool.cv as *const AtomicUsize as *mut c_void;
            for wave in 0..WAVES {
                match wave % 4 {
                    0 => {
                        // WakeAll while holding SRWLock (0-wake morphing onto SRW queue).
                        AcquireSRWLockExclusive(lp);
                        pool.jobs.fetch_add(JOBS_PER_WAVE, Relaxed);
                        WakeAllConditionVariable(cvp);
                        ReleaseSRWLockExclusive(lp);
                    }
                    1 => {
                        // WakeAll after releasing SRWLock (1 direct wake + remaining morphed).
                        AcquireSRWLockExclusive(lp);
                        pool.jobs.fetch_add(JOBS_PER_WAVE, Relaxed);
                        ReleaseSRWLockExclusive(lp);
                        WakeAllConditionVariable(cvp);
                    }
                    2 => {
                        // Individual WakeConditionVariable calls while holding SRWLock.
                        for _ in 0..JOBS_PER_WAVE {
                            AcquireSRWLockExclusive(lp);
                            pool.jobs.fetch_add(1, Relaxed);
                            WakeConditionVariable(cvp);
                            ReleaseSRWLockExclusive(lp);
                        }
                    }
                    _ => {
                        // Individual WakeConditionVariable calls after releasing SRWLock.
                        for _ in 0..JOBS_PER_WAVE {
                            AcquireSRWLockExclusive(lp);
                            pool.jobs.fetch_add(1, Relaxed);
                            ReleaseSRWLockExclusive(lp);
                            WakeConditionVariable(cvp);
                        }
                    }
                }
                // Periodically let workers park into deep __ulock_wait sleeps.
                if wave % 12 == 0 {
                    std::thread::sleep(Duration::from_micros(250));
                }
            }
            // Wait for all jobs to drain with a hard timeout catching any lost wakeup.
            let dl = Instant::now() + Duration::from_secs(10);
            while completed.load(Acquire) < expected_total {
                assert!(
                    Instant::now() < dl,
                    "lost wakeup in 16-worker SRW+CV job pool: {}/{}",
                    completed.load(Acquire),
                    expected_total
                );
                std::thread::sleep(Duration::from_micros(100));
            }
            AcquireSRWLockExclusive(lp);
            pool.done.store(1, Release);
            WakeAllConditionVariable(cvp);
            ReleaseSRWLockExclusive(lp);
        }

        for h in workers {
            h.join().unwrap();
        }
        assert_eq!(completed.load(Acquire), expected_total);
        assert_eq!(pool.lock.load(SeqCst), 0, "SRWLock must return to 0");
        assert_eq!(
            pool.cv.load(SeqCst) & (CV_ACTIVE_MASK | CV_PARKED_MASK),
            0,
            "CV active/parked counts must return to 0"
        );
    }

    #[test]
    fn cv_wait_morph_allows_immediate_cv_destruction_after_wake_all() {
        use std::sync::Barrier;

        for _round in 0..40 {
            let lock = Arc::new(AtomicUsize::new(0));
            let cv_box = Box::new(AtomicUsize::new(0));
            let cv_raw = Box::into_raw(cv_box);
            let cv_b = &WAIT_TABLE[bucket_of(cv_raw as usize)];
            let base_waiters = cv_b.waiters.load(Acquire);
            let ready = Arc::new(AtomicUsize::new(0));
            let done = Arc::new(AtomicBool::new(false));
            const WAITERS: usize = 8;
            let bar = Arc::new(Barrier::new(WAITERS + 1));

            let mut hs = Vec::with_capacity(WAITERS);
            for _ in 0..WAITERS {
                let l = Arc::clone(&lock);
                let r = Arc::clone(&ready);
                let d = Arc::clone(&done);
                let b = Arc::clone(&bar);
                let cv_addr = cv_raw as usize;
                hs.push(std::thread::spawn(move || unsafe {
                    let lp = &*l as *const AtomicUsize as *mut c_void;
                    let cvp = cv_addr as *mut c_void;
                    b.wait();
                    AcquireSRWLockExclusive(lp);
                    r.fetch_add(1, AcqRel);
                    while !d.load(Acquire) {
                        assert_eq!(SleepConditionVariableSRW(cvp, lp, INFINITE, 0), TRUE);
                    }
                    ReleaseSRWLockExclusive(lp);
                    crate::teb::uninstall();
                }));
            }

            bar.wait();
            unsafe {
                let lp = &*lock as *const AtomicUsize as *mut c_void;
                let cvp = cv_raw as *mut c_void;
                // Wait until all 8 waiters are actually linked in WAIT_TABLE on `cv`
                // (not merely past `CV_PARKED_INC` before `park_on_addr`).
                let dl = Instant::now() + Duration::from_secs(5);
                while ready.load(Acquire) < WAITERS
                    || (((*cv_raw).load(Acquire) & CV_PARKED_MASK) >> CV_PARKED_SHIFT) < WAITERS
                    || cv_b.waiters.load(Acquire) < base_waiters + WAITERS as u32
                {
                    assert!(Instant::now() < dl, "waiters did not park on CV");
                    std::thread::sleep(Duration::from_micros(50));
                }
                AcquireSRWLockExclusive(lp);
                done.store(true, Release);
                // Wake (or morph) all 8 parked waiters while holding `lock`. Because all 8
                // parked waiters are accounted before WakeAllConditionVariable returns,
                // freeing `cv` immediately before releasing `lock` must be safe under both
                // `PORT_CV_REQUEUE=1` and `PORT_CV_REQUEUE=0`.
                WakeAllConditionVariable(cvp);
                assert_eq!((*cv_raw).load(Acquire) & (CV_ACTIVE_MASK | CV_PARKED_MASK), 0);
                let mut boxed = Box::from_raw(cv_raw);
                *boxed.get_mut() = 0xDEAD_BEEF_DEAD_BEEF;
                drop(boxed);
                ReleaseSRWLockExclusive(lp);

                for h in hs {
                    h.join().unwrap();
                }
            }
            assert_eq!(lock.load(SeqCst), 0);
        }
    }

    #[test]
    fn wait_on_address_lost_wakeup_aba_and_bucket_collision_stress() {
        use std::sync::Barrier;

        // 1. High-concurrency ABA + lost-wakeup stress across 1, 2, 4, 8-byte addresses
        //    (including unaligned addresses and zero-ms poll).
        #[repr(align(16))]
        #[allow(dead_code)]
        struct AlignedBuf([u8; 32]);
        struct SharedCells(UnsafeCell<AlignedBuf>);
        unsafe impl Sync for SharedCells {}
        unsafe impl Send for SharedCells {}

        let buf = Arc::new(SharedCells(UnsafeCell::new(AlignedBuf([0u8; 32]))));
        let offsets_and_sizes: [(usize, usize); 5] = [
            (0, 1), // 1-byte
            (2, 2), // 2-byte aligned
            (3, 2), // 2-byte unaligned
            (8, 4), // 4-byte aligned
            (17, 8), // 8-byte unaligned
        ];
        for (off, sz) in offsets_and_sizes {
            let p_base = buf.0.get() as usize + off;
            let stop = Arc::new(AtomicBool::new(false));
            let progress = Arc::new(AtomicUsize::new(0));
            let bar = Arc::new(Barrier::new(5));
            let mut waiters = Vec::new();
            for wid in 0..4usize {
                let st = Arc::clone(&stop);
                let pr = Arc::clone(&progress);
                let b = Arc::clone(&bar);
                waiters.push(std::thread::spawn(move || unsafe {
                    let p = p_base as *mut c_void;
                    b.wait();
                    let mut seen = 0u64;
                    while !st.load(Acquire) {
                        let cur = match sz {
                            1 => std::ptr::read_unaligned(p as *const u8) as u64,
                            2 => std::ptr::read_unaligned(p as *const u16) as u64,
                            4 => std::ptr::read_unaligned(p as *const u32) as u64,
                            _ => std::ptr::read_unaligned(p as *const u64),
                        };
                        if cur != seen {
                            seen = cur;
                            pr.fetch_add(1, Relaxed);
                        }
                        let cmp_bytes = cur.to_ne_bytes();
                        if wid == 3 {
                            // Exercise 0-ms immediate timeout fast path.
                            let _ = WaitOnAddress(p, cmp_bytes.as_ptr() as *const c_void, sz, 0);
                            std::thread::yield_now();
                        } else {
                            let ms = if wid == 2 { 1 } else { 200 };
                            let _ = WaitOnAddress(p, cmp_bytes.as_ptr() as *const c_void, sz, ms);
                        }
                    }
                    crate::teb::uninstall();
                }));
            }
            bar.wait();
            unsafe {
                let p = p_base as *mut c_void;
                let dl = Instant::now() + Duration::from_secs(5);
                let mut step = 1u64;
                // Run at least 300 updates and keep driving until waiters actually observe
                // progress (zero-waiter WakeByAddress* is fast enough to finish 300 steps
                // before peer threads leave `Barrier::wait()`).
                while step <= 300 || progress.load(Acquire) < 8 {
                    assert!(
                        Instant::now() < dl,
                        "WaitOnAddress size={sz} off={off} made no progress after {step} steps"
                    );
                    // Alternate monotonic updates and rapid ABA (val -> 0 -> val) flips.
                    let val = if step % 5 == 0 { 0u64 } else { step };
                    match sz {
                        1 => std::ptr::write_unaligned(p as *mut u8, val as u8),
                        2 => std::ptr::write_unaligned(p as *mut u16, val as u16),
                        4 => std::ptr::write_unaligned(p as *mut u32, val as u32),
                        _ => std::ptr::write_unaligned(p as *mut u64, val),
                    }
                    if step % 3 == 0 {
                        WakeByAddressAll(p);
                    } else {
                        WakeByAddressSingle(p);
                    }
                    if step % 32 == 0 {
                        std::thread::yield_now();
                    }
                    step += 1;
                }
                stop.store(true, Release);
                // Final flip + WakeByAddressAll guarantees no waiter can hang.
                match sz {
                    1 => std::ptr::write_unaligned(p as *mut u8, 0xFE),
                    2 => std::ptr::write_unaligned(p as *mut u16, 0xFEFE),
                    4 => std::ptr::write_unaligned(p as *mut u32, 0xFEFE_FEFE),
                    _ => std::ptr::write_unaligned(p as *mut u64, 0xFEFE_FEFE_FEFE_FEFE),
                }
                WakeByAddressAll(p);
            }
            for w in waiters {
                w.join().unwrap();
            }
            assert!(progress.load(Acquire) > 0, "WaitOnAddress size={sz} off={off} saw no progress");
        }

        // 2. Bucket-collision stress: place an SRWLOCK, a CV, a WaitOnAddress u32, and a
        //    CRITICAL_SECTION onto keys that deliberately hash to the EXACT SAME WAIT_TABLE bucket.
        let slab = Box::leak(vec![0u64; 65536].into_boxed_slice());
        let base_ptr = slab.as_ptr() as usize;
        let target_b = bucket_of(base_ptr);
        let mut same_bucket_addrs: Vec<usize> = Vec::new();
        for idx in (0..slab.len()).step_by(8) {
            let a = base_ptr + idx * 8;
            if bucket_of(a) == target_b {
                same_bucket_addrs.push(a);
                if same_bucket_addrs.len() == 4 {
                    break;
                }
            }
        }
        assert_eq!(same_bucket_addrs.len(), 4, "must find 4 colliding keys in WAIT_TABLE");
        let srw_addr = same_bucket_addrs[0];
        let cv_addr = same_bucket_addrs[1];
        let woa_addr = same_bucket_addrs[2];
        let cs_addr = same_bucket_addrs[3];
        unsafe {
            InitializeSRWLock(srw_addr as *mut c_void);
            InitializeConditionVariable(cv_addr as *mut c_void);
            InitializeCriticalSection(cs_addr as *mut CriticalSection);
        }

        let srw_counter = Arc::new(AtomicUsize::new(0));
        let cs_counter = Arc::new(AtomicUsize::new(0));
        let cv_flag = Arc::new(AtomicU32::new(0));
        let bar = Arc::new(Barrier::new(8));
        let mut hs = Vec::new();

        // 2 SRW writers + 1 SRW reader on srw_addr
        for i in 0..3 {
            let c = Arc::clone(&srw_counter);
            let b = Arc::clone(&bar);
            hs.push(std::thread::spawn(move || unsafe {
                let lp = srw_addr as *mut c_void;
                b.wait();
                for _ in 0..800 {
                    if i < 2 {
                        AcquireSRWLockExclusive(lp);
                        c.fetch_add(1, Relaxed);
                        ReleaseSRWLockExclusive(lp);
                    } else {
                        AcquireSRWLockShared(lp);
                        let _ = c.load(Relaxed);
                        ReleaseSRWLockShared(lp);
                    }
                }
                crate::teb::uninstall();
            }));
        }
        // 2 CS threads on cs_addr (same bucket!)
        for _ in 0..2 {
            let c = Arc::clone(&cs_counter);
            let b = Arc::clone(&bar);
            hs.push(std::thread::spawn(move || unsafe {
                let cp = cs_addr as *mut CriticalSection;
                b.wait();
                for _ in 0..800 {
                    EnterCriticalSection(cp);
                    c.fetch_add(1, Relaxed);
                    LeaveCriticalSection(cp);
                }
                crate::teb::uninstall();
            }));
        }
        // 1 CV waiter on cv_addr + srw_addr (same bucket -> exercises same-bucket wait morph!)
        {
            let f = Arc::clone(&cv_flag);
            let b = Arc::clone(&bar);
            hs.push(std::thread::spawn(move || unsafe {
                let lp = srw_addr as *mut c_void;
                let cvp = cv_addr as *mut c_void;
                b.wait();
                for target in 1u32..=100 {
                    AcquireSRWLockExclusive(lp);
                    while f.load(Acquire) < target {
                        assert_eq!(SleepConditionVariableSRW(cvp, lp, INFINITE, 0), TRUE);
                    }
                    ReleaseSRWLockExclusive(lp);
                }
                crate::teb::uninstall();
            }));
        }
        // 1 WaitOnAddress waiter on woa_addr (same bucket!)
        {
            let b = Arc::clone(&bar);
            hs.push(std::thread::spawn(move || unsafe {
                let wp = woa_addr as *mut c_void;
                let a = &*(woa_addr as *const AtomicU32);
                b.wait();
                for expected in 0u32..100 {
                    let cmp = expected;
                    while a.load(Acquire) == expected {
                        assert_eq!(
                            WaitOnAddress(wp, &cmp as *const u32 as *const c_void, 4, 5_000),
                            TRUE,
                            "lost wakeup on colliding WaitOnAddress bucket"
                        );
                    }
                }
                crate::teb::uninstall();
            }));
        }

        // Driver thread signals CV and WaitOnAddress across 100 rounds while SRW and CS contend.
        bar.wait();
        unsafe {
            let lp = srw_addr as *mut c_void;
            let cvp = cv_addr as *mut c_void;
            let wp = woa_addr as *mut c_void;
            let a = &*(woa_addr as *const AtomicU32);
            for step in 1u32..=100 {
                AcquireSRWLockExclusive(lp);
                cv_flag.store(step, Release);
                WakeConditionVariable(cvp);
                ReleaseSRWLockExclusive(lp);

                a.store(step, Release);
                WakeByAddressSingle(wp);
                if step % 10 == 0 {
                    std::thread::sleep(Duration::from_micros(50));
                }
            }
        }

        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(srw_counter.load(Acquire), 1600);
        assert_eq!(cs_counter.load(Acquire), 1600);
        assert_eq!(unsafe { (*(srw_addr as *const AtomicUsize)).load(SeqCst) }, 0);
        assert_eq!(
            unsafe { (*(cv_addr as *const AtomicUsize)).load(SeqCst) & (CV_ACTIVE_MASK | CV_PARKED_MASK) },
            0
        );
    }

    #[test]
    fn terminate_thread_while_parked_in_wait_table_unlinks_safely() {
        // Terminating guest threads parked in `WAIT_TABLE` (`WaitOnAddress`, `SRWLOCK`,
        // `CONDITION_VARIABLE`) must defer SIGUSR1 `pthread_exit` until the stack-local
        // `WaitNode` is unlinked, leaving the bucket clean and free of dangling pointers.
        for round in 0..12 {
            let cell = Arc::new(AtomicU32::new(7));
            let key = &*cell as *const AtomicU32 as usize;
            let b = &WAIT_TABLE[bucket_of(key)];

            let cell_w = Arc::clone(&cell);
            let obj = crate::thread::spawn(
                Box::new(move || unsafe {
                    let cmp = 7u32;
                    let _ = WaitOnAddress(
                        &*cell_w as *const AtomicU32 as *mut c_void,
                        &cmp as *const u32 as *const c_void,
                        4,
                        INFINITE,
                    );
                    0u32
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn WaitOnAddress waiter");

            // Wait until the waiter has registered its stack WaitNode in `WAIT_TABLE`.
            let dl = Instant::now() + Duration::from_secs(2);
            while b.waiters.load(Acquire) == 0 {
                assert!(Instant::now() < dl, "round {round}: waiter did not park in WAIT_TABLE");
                std::thread::sleep(Duration::from_micros(50));
            }

            assert!(crate::thread::terminate_thread(&obj, 0xCAFE_0000 + round));
            // Wait for the terminated thread to finish exiting and clean up.
            let dl_exit = Instant::now() + Duration::from_secs(2);
            while obj.exit_code().is_none() {
                assert!(Instant::now() < dl_exit, "round {round}: terminated waiter did not exit");
                std::thread::sleep(Duration::from_micros(50));
            }
            assert_eq!(obj.exit_code(), Some(0xCAFE_0000 + round));
            assert_eq!(
                b.waiters.load(Acquire),
                0,
                "round {round}: stack WaitNode leaked in WAIT_TABLE after TerminateThread"
            );

            // Force a bucket traversal and another wait/wake cycle on the same key to
            // prove the intrusive list has zero dangling pointers.
            unsafe {
                WakeByAddressAll(&*cell as *const AtomicU32 as *mut c_void);
            }
            let cell2 = Arc::clone(&cell);
            let h2 = std::thread::spawn(move || unsafe {
                let cmp = 7u32;
                assert_eq!(
                    WaitOnAddress(
                        &*cell2 as *const AtomicU32 as *mut c_void,
                        &cmp as *const u32 as *const c_void,
                        4,
                        5_000,
                    ),
                    TRUE
                );
                crate::teb::uninstall();
            });
            let dl2 = Instant::now() + Duration::from_secs(2);
            while b.waiters.load(Acquire) == 0 {
                assert!(Instant::now() < dl2, "round {round}: follow-up waiter did not park");
                std::thread::sleep(Duration::from_micros(50));
            }
            cell.store(8, Release);
            unsafe { WakeByAddressSingle(&*cell as *const AtomicU32 as *mut c_void) };
            h2.join().unwrap();
            assert_eq!(b.waiters.load(Acquire), 0);
        }
    }

    #[test]
    fn wake_by_address_single_wakes_waiters_in_fifo_order() {
        use std::sync::mpsc;

        let cell = Arc::new(AtomicU32::new(0));
        let key = &*cell as *const AtomicU32 as usize;
        let b = &WAIT_TABLE[bucket_of(key)];
        let base_waiters = b.waiters.load(Acquire);

        const N: usize = 4;
        let (tx, rx) = mpsc::channel();
        let mut hs = Vec::with_capacity(N);

        // Enqueue waiters one by one so their order in `WAIT_TABLE` is strictly 0, 1, 2, 3.
        for id in 0..N {
            let cell_w = Arc::clone(&cell);
            let tx_w = tx.clone();
            hs.push(std::thread::spawn(move || unsafe {
                let cmp = 0u32;
                assert_eq!(
                    WaitOnAddress(
                        &*cell_w as *const AtomicU32 as *mut c_void,
                        &cmp as *const u32 as *const c_void,
                        4,
                        5_000,
                    ),
                    TRUE
                );
                tx_w.send(id).unwrap();
                crate::teb::uninstall();
            }));
            let dl = Instant::now() + Duration::from_secs(2);
            while b.waiters.load(Acquire) < base_waiters + (id as u32) + 1 {
                assert!(Instant::now() < dl, "waiter {id} did not park in WAIT_TABLE");
                std::thread::sleep(Duration::from_micros(50));
            }
        }

        // Flip cell so each woken waiter exits immediately, then wake strictly one at a time.
        cell.store(1, Release);
        let mut woken = Vec::with_capacity(N);
        for step in 0..N {
            unsafe { WakeByAddressSingle(&*cell as *const AtomicU32 as *mut c_void) };
            let got = rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or_else(|_| panic!("step {step}: WakeByAddressSingle did not wake a waiter"));
            woken.push(got);
        }
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(woken, vec![0, 1, 2, 3], "WakeByAddressSingle must wake waiters in FIFO order");
        assert_eq!(b.waiters.load(Acquire), base_waiters);
    }

    #[test]
    fn terminate_thread_during_wake_still_delivers_unpark() {
        // Reproduce the unlock-before-notify TerminateThread window:
        // Hold `b.lock` while a guest waker thread enters `WakeByAddressAll`, deliver
        // `TerminateThread` while the waker is inside the wake critical section, then
        // release `b.lock`. The waker must NOT `pthread_exit` on `b.lock.unlock()` before
        // calling `batch.unpark_all()`, so the infinite waiter wakes cleanly.
        let mut exercised = 0u32;
        for round in 0u32..24 {
            let cell = Arc::new(AtomicU32::new(0));
            let key = &*cell as *const AtomicU32 as usize;
            let b = &WAIT_TABLE[bucket_of(key)];

            let cell_waiter = Arc::clone(&cell);
            let waiter_done = Arc::new(AtomicBool::new(false));
            let wd_w = Arc::clone(&waiter_done);
            let waiter = std::thread::spawn(move || unsafe {
                let cmp = 0u32;
                while cell_waiter.load(Acquire) == 0 {
                    assert_eq!(
                        WaitOnAddress(
                            &*cell_waiter as *const AtomicU32 as *mut c_void,
                            &cmp as *const u32 as *const c_void,
                            4,
                            INFINITE,
                        ),
                        TRUE
                    );
                }
                wd_w.store(true, Release);
                crate::teb::uninstall();
            });

            let dl = Instant::now() + Duration::from_secs(2);
            while b.waiters.load(Acquire) == 0 {
                assert!(Instant::now() < dl, "round {round}: waiter did not park");
                std::thread::sleep(Duration::from_micros(50));
            }

            // Hold `b.lock` so the waker blocks on `b.lock.lock()` inside `unpark_all_key`
            // after entering its outer `TerminateDeferGuard`.
            let waker_entered = Arc::new(AtomicBool::new(false));
            let we_w = Arc::clone(&waker_entered);
            let cell_waker = Arc::clone(&cell);
            b.lock.lock();
            cell.store(1, Release);
            let waker_obj = crate::thread::spawn(
                Box::new(move || unsafe {
                    we_w.store(true, Release);
                    WakeByAddressAll(&*cell_waker as *const AtomicU32 as *mut c_void);
                    0x9999_9999u32
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn waker thread");

            let dl_e = Instant::now() + Duration::from_secs(2);
            while !waker_entered.load(Acquire) {
                assert!(Instant::now() < dl_e, "round {round}: waker did not start");
                std::thread::sleep(Duration::from_micros(50));
            }
            // Give the waker time to enter `unpark_all_key` and block on `b.lock.lock()`.
            std::thread::sleep(Duration::from_millis(5));

            // Deliver TerminateThread from a helper thread while `b.lock` is still held.
            let waker_for_term = Arc::clone(&waker_obj);
            let term_h = std::thread::spawn(move || {
                crate::thread::terminate_thread(&waker_for_term, 0xBEEF_0000 + round)
            });
            std::thread::sleep(Duration::from_millis(4));

            // Release `b.lock`: if the waker entered `unpark_all_key`, it pops the waiter,
            // unlocks `b.lock` WITHOUT exiting early, calls `batch.unpark_all()`, and exits
            // when its outer `TerminateDeferGuard` drops.
            b.lock.unlock();

            assert!(term_h.join().unwrap(), "round {round}: terminate_thread failed");
            let dl_exit = Instant::now() + Duration::from_secs(2);
            while waker_obj.exit_code().is_none() {
                assert!(Instant::now() < dl_exit, "round {round}: waker did not exit");
                std::thread::sleep(Duration::from_micros(50));
            }

            if b.waiters.load(Acquire) == 0 {
                // Waker definitely ran `unpark_all_key` and popped the node from `WAIT_TABLE`.
                // Verify it also completed `batch.unpark_all()` before exiting on termination.
                assert_eq!(waker_obj.exit_code(), Some(0xBEEF_0000 + round));
                let dl_w = Instant::now() + Duration::from_secs(2);
                while !waiter_done.load(Acquire) {
                    assert!(
                        Instant::now() < dl_w,
                        "round {round}: infinite waiter stranded after waker popped it and was terminated"
                    );
                    std::thread::sleep(Duration::from_micros(100));
                }
                exercised += 1;
            } else {
                // Scheduler jitter: SIGUSR1 killed waker before entering `unpark_all_key`.
                unsafe { WakeByAddressAll(&*cell as *const AtomicU32 as *mut c_void) };
            }
            waiter.join().unwrap();
            assert_eq!(b.waiters.load(Acquire), 0);
            if exercised >= 4 {
                break;
            }
        }
        assert!(
            exercised >= 4,
            "expected at least 4 terminated-during-wake rounds to exercise unpark delivery, got {exercised}"
        );
    }

    #[test]
    fn srw_barging_burst_in_flight_coalescing_and_terminate_handoff() {
        use std::sync::Barrier;

        // 1. Barging burst with 12 parked writers: rapid producer acquire/release bursts
        //    must coalesce in-flight wakes with zero lost wakeups and return lock +
        //    bucket state (waiters, bloom, srw_waking_key) cleanly to 0.
        let lock = Arc::new(AtomicUsize::new(0));
        let key = &*lock as *const AtomicUsize as usize;
        let b = &WAIT_TABLE[bucket_of(key)];
        const WRITERS: usize = 12;
        const ITERS: usize = 200;
        let done_ops = Arc::new(AtomicUsize::new(0));
        let bar = Arc::new(Barrier::new(WRITERS + 1));

        let mut hs = Vec::with_capacity(WRITERS);
        for _ in 0..WRITERS {
            let l = Arc::clone(&lock);
            let d = Arc::clone(&done_ops);
            let bar = Arc::clone(&bar);
            hs.push(std::thread::spawn(move || unsafe {
                let lp = &*l as *const AtomicUsize as *mut c_void;
                bar.wait();
                for _ in 0..ITERS {
                    AcquireSRWLockExclusive(lp);
                    d.fetch_add(1, Relaxed);
                    ReleaseSRWLockExclusive(lp);
                }
                crate::teb::uninstall();
            }));
        }

        // Driver holds lock briefly to force writers to park, then performs rapid barging bursts.
        unsafe {
            let lp = &*lock as *const AtomicUsize as *mut c_void;
            AcquireSRWLockExclusive(lp);
            bar.wait();
            std::thread::sleep(Duration::from_millis(2));
            ReleaseSRWLockExclusive(lp);
            for _ in 0..400 {
                AcquireSRWLockExclusive(lp);
                ReleaseSRWLockExclusive(lp);
            }
        }
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(done_ops.load(Acquire), WRITERS * ITERS);
        assert_eq!(lock.load(SeqCst), 0);
        assert_eq!(b.srw_waking_key.load(SeqCst), 0);
        assert_eq!(b.bloom.load(SeqCst) & key_bloom_bit(key), 0);

        // 2. TerminateThread hitting a writer woken as the single in-flight writer
        //    must clear `srw_waking_key` and pass the baton to the next parked writer.
        for round in 0u32..6 {
            let lock2 = Arc::new(AtomicUsize::new(0));
            let k2 = &*lock2 as *const AtomicUsize as usize;
            let b2 = &WAIT_TABLE[bucket_of(k2)];
            let lp2 = &*lock2 as *const AtomicUsize as *mut c_void;
            unsafe { AcquireSRWLockExclusive(lp2) };

            let l_first = Arc::clone(&lock2);
            let first = crate::thread::spawn(
                Box::new(move || unsafe {
                    AcquireSRWLockExclusive(&*l_first as *const AtomicUsize as *mut c_void);
                    ReleaseSRWLockExclusive(&*l_first as *const AtomicUsize as *mut c_void);
                    0u32
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn first SRW waiter");
            let dl1 = Instant::now() + Duration::from_secs(2);
            while b2.waiters.load(Acquire) < 1 {
                assert!(Instant::now() < dl1, "round {round}: first waiter did not park");
                std::thread::sleep(Duration::from_micros(50));
            }

            let l_second = Arc::clone(&lock2);
            let second_done = Arc::new(AtomicBool::new(false));
            let sd_w = Arc::clone(&second_done);
            let second = std::thread::spawn(move || unsafe {
                let p = &*l_second as *const AtomicUsize as *mut c_void;
                AcquireSRWLockExclusive(p);
                sd_w.store(true, Release);
                ReleaseSRWLockExclusive(p);
                crate::teb::uninstall();
            });
            let dl2 = Instant::now() + Duration::from_secs(2);
            while b2.waiters.load(Acquire) < 2 {
                assert!(Instant::now() < dl2, "round {round}: second waiter did not park");
                std::thread::sleep(Duration::from_micros(50));
            }

            // Wake `first` with `UNPARK_WRITER_IN_FLIGHT` while main STILL holds `lp2`,
            // so `first` holds `SrwInFlight` inside `acquire_srw_exclusive_inner` without
            // being able to acquire `lp2` into guest code. Terminate `first`, then release
            // `lp2` — `srw_waking_key` must be cleared and `second` must wake & finish.
            b2.lock.lock();
            let head = unsafe { *b2.head.get() };
            assert!(!head.is_null());
            assert_eq!(b2.srw_waking_key.compare_exchange(0, k2, AcqRel, Relaxed), Ok(0));
            let first_parker = unsafe { b2.pop_node_locked(head, UNPARK_WRITER_IN_FLIGHT, None) };
            b2.lock.unlock();
            first_parker.unpark();

            assert!(crate::thread::terminate_thread(&first, 0xD00D_0000 + round));
            let dl_ex = Instant::now() + Duration::from_secs(2);
            while first.exit_code().is_none() {
                assert!(Instant::now() < dl_ex, "round {round}: terminated first writer did not exit");
                std::thread::sleep(Duration::from_micros(50));
            }
            assert_eq!(
                b2.srw_waking_key.load(SeqCst),
                0,
                "round {round}: SrwInFlight leaked srw_waking_key on TerminateThread"
            );

            unsafe { ReleaseSRWLockExclusive(lp2) };
            let dl3 = Instant::now() + Duration::from_secs(2);
            while !second_done.load(Acquire) {
                assert!(
                    Instant::now() < dl3,
                    "round {round}: second SRW writer stranded after first writer was terminated"
                );
                std::thread::sleep(Duration::from_micros(100));
            }
            second.join().unwrap();
            assert_eq!(lock2.load(SeqCst), 0);
            assert_eq!(b2.srw_waking_key.load(SeqCst), 0);
            assert_eq!(b2.waiters.load(SeqCst), 0);
        }
    }

    #[test]
    fn wait_on_address_validates_size_and_pointers() {
        unsafe {
            let mut val: u64 = 0x0000_0000_0000_0000;
            let mut cmp: u64 = 0x0000_0000_0000_0000;

            for bad_size in [0usize, 3, 5, 7, 16, usize::MAX] {
                crate::teb::set_last_error(0xDEAD_BEEF);
                assert_eq!(
                    WaitOnAddress(
                        &mut val as *mut u64 as *mut c_void,
                        &cmp as *const u64 as *const c_void,
                        bad_size,
                        0,
                    ),
                    FALSE,
                    "WaitOnAddress must reject AddressSize={bad_size}"
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // Null address or compare pointers fail with ERROR_INVALID_PARAMETER instead of crashing or succeeding.
            crate::teb::set_last_error(0xDEAD_BEEF);
            assert_eq!(WaitOnAddress(std::ptr::null_mut(), std::ptr::null(), 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            crate::teb::set_last_error(0xDEAD_BEEF);
            assert_eq!(
                WaitOnAddress(std::ptr::null_mut(), &cmp as *const u64 as *const c_void, 4, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Non-matching value returns TRUE without clobbering last error; matching width with 0ms times out.
            cmp = 0xFF00;
            crate::teb::set_last_error(0xDEAD_BEEF);
            assert_eq!(
                WaitOnAddress(
                    &mut val as *mut u64 as *mut c_void,
                    &cmp as *const u64 as *const c_void,
                    2,
                    0,
                ),
                TRUE
            );
            assert_eq!(crate::teb::last_error(), 0xDEAD_BEEF);

            assert_eq!(
                WaitOnAddress(
                    &mut val as *mut u64 as *mut c_void,
                    &cmp as *const u64 as *const c_void,
                    1,
                    0,
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_TIMEOUT);

            // WakeByAddressSingle/All with NULL address are safe no-ops preserving last error.
            crate::teb::set_last_error(0x1234_5678);
            WakeByAddressSingle(std::ptr::null_mut());
            WakeByAddressAll(std::ptr::null_mut());
            assert_eq!(crate::teb::last_error(), 0x1234_5678);
        }
    }

    #[test]
    fn critical_section_registry_tracks_lifecycle_recursion_contention_and_flags() {
        let mut raw = [0u8; std::mem::size_of::<CriticalSection>() + 16];
        let cs_aligned = unsafe {
            let p = raw.as_mut_ptr();
            let mis = (p as usize) & 7;
            p.add((8 - mis) & 7).cast::<CriticalSection>()
        };
        let mut raw_unaligned = [0u8; std::mem::size_of::<CriticalSection>() + 16];
        let cs_unaligned = unsafe {
            let p = raw_unaligned.as_mut_ptr();
            let mis = (p as usize) & 7;
            let aligned = p.add((8 - mis) & 7);
            aligned.add(1).cast::<CriticalSection>()
        };
        let mut raw_nodbg = [0u8; std::mem::size_of::<CriticalSection>() + 16];
        let cs_nodbg = unsafe {
            let p = raw_nodbg.as_mut_ptr();
            let mis = (p as usize) & 7;
            p.add((8 - mis) & 7).cast::<CriticalSection>()
        };
        let addr = cs_aligned as usize;
        let uaddr = cs_unaligned as usize;
        let naddr = cs_nodbg as usize;
        let tid = crate::teb::thread_id() as usize;

        unsafe {
            assert_eq!(InitializeCriticalSectionEx(std::ptr::null_mut(), 0, 0), FALSE);
            assert_eq!(InitializeCriticalSectionEx(cs_nodbg, 0, CRITICAL_SECTION_NO_DEBUG_INFO), TRUE);
            assert!(snapshot_critical_sections().iter().all(|s| s.address != naddr));
            assert_eq!(
                InitializeCriticalSectionEx(
                    cs_nodbg,
                    0,
                    CRITICAL_SECTION_NO_DEBUG_INFO | CRITICAL_SECTION_FORCE_DEBUG_INFO,
                ),
                TRUE
            );
            assert!(snapshot_critical_sections().iter().any(|s| s.address == naddr));
            DeleteCriticalSection(cs_nodbg);
            assert!(snapshot_critical_sections().iter().all(|s| s.address != naddr));

            InitializeCriticalSection(cs_aligned);
            InitializeCriticalSection(cs_unaligned);
            let snap = snapshot_critical_sections()
                .into_iter()
                .find(|s| s.address == addr)
                .expect("initialized CS tracked");
            assert_eq!(
                (snap.lock_type, snap.owning_thread, snap.lock_count, snap.recursion_count),
                (RTL_CRITSECT_TYPE, 0, 0, 0)
            );
            assert_eq!((snap.entry_count, snap.contention_count), (0, 0));

            EnterCriticalSection(cs_aligned);
            EnterCriticalSection(cs_aligned);
            EnterCriticalSection(cs_unaligned);
            let held = snapshot_critical_sections()
                .into_iter()
                .find(|s| s.address == addr)
                .unwrap();
            assert_eq!((held.owning_thread, held.lock_count, held.recursion_count), (tid, 1, 2));
            let uheld = snapshot_critical_sections()
                .into_iter()
                .find(|s| s.address == uaddr)
                .unwrap();
            assert_eq!((uheld.owning_thread, uheld.lock_count, uheld.recursion_count), (tid, 1, 1));
            LeaveCriticalSection(cs_unaligned);

            // Trigger real contention from a second thread while cs_aligned is held.
            let waiter_started = Arc::new(AtomicBool::new(false));
            let ws2 = Arc::clone(&waiter_started);
            let worker = std::thread::spawn(move || {
                ws2.store(true, Release);
                EnterCriticalSection(addr as *mut CriticalSection);
                LeaveCriticalSection(addr as *mut CriticalSection);
                crate::teb::uninstall();
            });
            while !waiter_started.load(Acquire) {
                std::thread::yield_now();
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut saw_contended = false;
            while Instant::now() < deadline {
                if let Some(s) = snapshot_critical_sections().into_iter().find(|s| s.address == addr) {
                    if s.lock_count >= 2 && s.entry_count >= 1 && s.contention_count >= 1 {
                        assert_eq!((s.owning_thread, s.recursion_count), (tid, 2));
                        saw_contended = true;
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            LeaveCriticalSection(cs_aligned);
            LeaveCriticalSection(cs_aligned);
            worker.join().unwrap();
            assert!(saw_contended, "contended waiter should be observed in CS snapshot");

            let after = snapshot_critical_sections()
                .into_iter()
                .find(|s| s.address == addr)
                .unwrap();
            assert_eq!((after.owning_thread, after.lock_count, after.recursion_count), (0, 0, 0));
            assert!(after.entry_count >= 1 && after.contention_count >= 1);

            DeleteCriticalSection(cs_aligned);
            DeleteCriticalSection(cs_unaligned);
            assert!(snapshot_critical_sections()
                .iter()
                .all(|s| s.address != addr && s.address != uaddr));
        }
    }
}
