//! ID3D12CommandQueue on `MTL4CommandQueue`.
//!
//! Every queue has an internal timeline (`MTLSharedEvent`) signaled after
//! each submission; objects whose lifetime must outlast GPU use are parked
//! with [`Queue::defer_release`] until the timeline passes.

use super::fence::{Fence, MtlEvent};
use super::pipeline::lifecycle::PendingFirstUses;
use super::temporal_queue::TemporalQueue;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::Message;
use objc2_metal::*;
use std::collections::VecDeque;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

pub type MtlQueue = ProtocolObject<dyn MTL4CommandQueue>;
pub type MtlCommandBuffer = ProtocolObject<dyn MTL4CommandBuffer>;

enum RawSubmit {
    Immediate,
    D3dLists,
    UnplacedPresent,
}

/// Result of [`Queue::execute_command_lists`] / [`Queue::execute_command_lists_at`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecuteResult {
    pub submitted_cbs: usize,
    pub timeline_value: u64,
}

/// Capture the `ExecuteCommandLists` submission timestamp when pass-timing is active (0 otherwise).
#[inline]
pub fn capture_submit_timestamp() -> u64 {
    if super::passtiming::enabled() {
        super::passtiming::mach_now()
    } else {
        0
    }
}

/// `AW2_SUBMIT_COALESCE`: elide 0-work command-buffer commits (`submit_coalesced`),
/// skip per-`ExecuteCommandLists` `signalEvent_value` timeline drains (`submit_nosig`)
/// on `ListType::Direct` (`q0`) by signaling `Queue::timeline` lazily on demand
/// (`last_submitted` / `Present` / `defer_release` / `wait_idle`), and batch `PassLog`
/// completion callbacks onto that single timeline signal while keeping `Queue::submit`
/// (`sq`/`pq`) unconditionally eager. Default **on** (`AW2_SUBMIT_COALESCE=0` disables).
pub fn submit_coalesce() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("AW2_SUBMIT_COALESCE").is_none_or(|v| v != "0"))
}

/// `PORT_FENCE_SIGNAL_COALESCE` (legacy alias `AW2_FENCE_SIGNAL_COALESCE`):
/// coalesce mid-frame D3D12 `ID3D12CommandQueue::Signal` calls on `ListType::Direct`
/// (`q0`) after buffered command lists. Emit them before the next nonempty submission,
/// on cross-queue `Wait`, CPU `Wait` / `SetEventOnCompletion`,
/// `signal_cpu`, `Present` / `flush_timeline`, `wait_idle`, CS idle timeout, and
/// `GetCompletedValue` spin-polls. Default **on** (`=0` disables).
pub fn fence_signal_coalesce() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("PORT_FENCE_SIGNAL_COALESCE")
            .or_else(|| std::env::var_os("AW2_FENCE_SIGNAL_COALESCE"))
            .is_none_or(|v| v != "0")
    })
}

/// `PORT_ASYNC_COMMIT`: opt-in offload of Direct-queue `MTL4CommandQueue::commit:count:`
/// (plus fused ordered `signalEvent`/`waitForEvent` ops) to a dedicated in-order worker
/// thread. Default **off** (`PORT_ASYNC_COMMIT=1` enables): under `PORT_MESH_SHADERS=1`,
/// cross-thread commit handoff regressed Cauldron Lake p95 (+1.1–1.6 ms) and >16 ms tail
/// frames (2.5–4x) relative to inline commit with `PORT_QUEUE_START_STAGE_EXACT=1`.
pub fn async_commit() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PORT_ASYNC_COMMIT").is_some_and(|v| v != "0"))
}

/// `PORT_ASYNC_ML_COMMIT`: selectively offload Direct-queue `MTL4CommandQueue::commit:count:`
/// batches containing MetalFX / ML work (`CommandList::has_ml_work`) onto the queue's
/// lazy in-order [`CommitWorker`] while keeping ordinary render/compute commits inline.
/// While an offloaded ML commit is in flight, subsequent commits, signals, and waits on
/// the same queue serialize behind it on the worker to preserve strict FIFO order.
/// Default **on** (`PORT_ASYNC_ML_COMMIT=0` disables).
pub fn async_ml_commit() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PORT_ASYNC_ML_COMMIT").is_none_or(|v| v != "0"))
}

/// `D3D12_COMMAND_LIST_TYPE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListType {
    Direct = 0,
    Bundle = 1,
    Compute = 2,
    Copy = 3,
}

impl ListType {
    pub fn from_raw(v: u32) -> Option<ListType> {
        Some(match v {
            0 => ListType::Direct,
            1 => ListType::Bundle,
            2 => ListType::Compute,
            3 => ListType::Copy,
            _ => return None,
        })
    }
}

type Deferred = Box<dyn Send>;

struct DeferredFenceSig {
    ev_key: usize,
    ev: Retained<MtlEvent>,
    fence_ptr: usize,
    val: u64,
}

pub struct Queue {
    temporal: Arc<TemporalQueue>,
    pub q: Retained<MtlQueue>,
    pub kind: ListType,
    pub timeline: Fence,
    admission_error: Arc<Mutex<Option<String>>>,
    /// Packed `(next << 1) | (unsignaled as u64)` so `last_submitted()` observes
    /// `(next, unsignaled)` atomically with zero tearing and zero locks.
    timeline_state: AtomicU64,
    has_deferred: AtomicBool,
    deferred: Mutex<Vec<(u64, Deferred)>>,
    /// Serializes submissions so timeline values are monotonic.
    submit: Mutex<()>,
    /// Strongest GPU wait enqueued since the last submission (diagnostics):
    /// 0 none, 1 already reached, 2 on another queue's signal, 3 on a CPU
    /// signal not yet made.
    pub pending_wait: AtomicU8,
    registered_active: AtomicBool,
    pending_log_count: AtomicUsize,
    pending_pass_logs: Mutex<Vec<super::passtiming::PassLog>>,
    pub(crate) opt_submit_coalesce: AtomicBool,
    is_swapchain_internal: bool,
    pub(crate) opt_fence_signal_coalesce: AtomicBool,
    has_deferred_signals: AtomicBool,
    deferred_signals: Mutex<Vec<DeferredFenceSig>>,
    /// Buffered closed `(MTL4CommandBuffer, alloc_key)` pairs from adjacent
    /// `submit_d3d_lists` calls coalesced into a single `MTL4CommandQueue::commit:count:`
    /// batch when ordering, fence, and signal semantics allow.
    has_pending_cbs: AtomicBool,
    /// True when at least one buffered command buffer in `pending_cbs` recorded
    /// MetalFX / ML work (`CommandList::has_ml_work`), selecting async commit offload
    /// when `PORT_ASYNC_ML_COMMIT=1`.
    pending_has_ml: AtomicBool,
    pending_cbs: Mutex<Vec<(Retained<MtlCommandBuffer>, usize)>>,
    /// True while a thread holding `self.submit` is transferring buffered CBs into a
    /// synchronous `MTL4CommandQueue::commit:count:` call (closes the race window between
    /// draining `pending_cbs` and `commit:count:` returning).
    sync_committing: AtomicBool,
    /// When true (`PORT_ASYNC_COMMIT=1`), route every commit/signal/wait on this queue
    /// through `commit_worker`; when false, only route ML batches (and follow-up ops
    /// queued while an offloaded op is still in flight).
    async_commit_all: bool,
    /// Optional dedicated in-order commit worker for non-swapchain queues so slow
    /// MetalFX `preCommit` calls (or residency updates deferred behind them) never
    /// stall `d3d12-metal-cs`.
    commit_worker: Option<Arc<CommitWorker>>,
    /// Dedicated lazily-created `MTLSharedEvent` witnessing deferred CPU timestamp
    /// resolves whenever a guest fence signal is emitted alongside them (cannot be
    /// advanced by guest `ID3D12Fence::Signal`).
    ts_witness_ev: OnceLock<Retained<MtlEvent>>,
    ts_witness_val: AtomicU64,
    has_unwitnessed_cpu_ts: AtomicBool,
    ts_unwitnessed: Mutex<Vec<super::query::CommittedCpuTsRecording>>,
}
unsafe impl Send for Queue {}
unsafe impl Sync for Queue {}

/// Maximum buffered `MTL4CommandBuffer`s per queue before forcing a batched commit
/// (keeps GPU execution overlapping CPU encoding while cutting per-frame commits ~2-3x).
const MAX_COALESCED_CBS: usize = 4;

/// Total uncommitted command buffers currently buffered across all live queues.
static GLOBAL_PENDING_CBS: AtomicUsize = AtomicUsize::new(0);
/// Total command buffers currently queued or executing on async [`CommitWorker`] threads.
static GLOBAL_INFLIGHT_COMMIT_CBS: AtomicUsize = AtomicUsize::new(0);
/// Total ops (commits, signals, waits) currently queued or executing on async [`CommitWorker`] threads.
static GLOBAL_INFLIGHT_COMMIT_OPS: AtomicUsize = AtomicUsize::new(0);
/// Total ML-flagged commit ops currently queued or executing on async [`CommitWorker`] threads.
/// Checked alongside [`Device::residency_ml_commit_active`] so concurrent queues with pending
/// residency additions still offload during the window between enqueue and worker pop.
static GLOBAL_INFLIGHT_ML_OPS: AtomicUsize = AtomicUsize::new(0);
/// Total live queues currently holding deferred fence signals.
static GLOBAL_PENDING_SIGS: AtomicUsize = AtomicUsize::new(0);

/// Lock-free check for whether any queue currently holds buffered uncommitted command buffers.
#[inline]
pub fn has_pending_cbs() -> bool {
    GLOBAL_PENDING_CBS.load(Ordering::Acquire) > 0
}

/// Lock-free check for whether any queue currently holds deferred fence signals.
#[inline]
pub fn has_pending_signals() -> bool {
    GLOBAL_PENDING_SIGS.load(Ordering::Acquire) > 0
}

/// Lock-free check for whether any command buffer is either buffered in `pending_cbs`,
/// still in flight inside an async [`CommitWorker`], or holds active recording-level mesh
/// ICB ownership that must be released on `CommandList::begin` / `CommandAllocator::reset`.
#[inline]
pub fn has_uncommitted_cbs() -> bool {
    GLOBAL_PENDING_CBS.load(Ordering::Acquire) > 0
        || GLOBAL_INFLIGHT_COMMIT_CBS.load(Ordering::Acquire) > 0
        || crate::mesh::has_active_mesh_icbs()
}

/// Lock-free check for whether any queue currently holds buffered command buffers or deferred signals.
#[inline]
pub fn has_pending_work() -> bool {
    GLOBAL_PENDING_CBS.load(Ordering::Acquire) > 0
        || GLOBAL_PENDING_SIGS.load(Ordering::Acquire) > 0
}

fn active_queues() -> &'static Mutex<Vec<usize>> {
    static Q: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();
    Q.get_or_init(Default::default)
}

/// Wrapper allowing externally synchronized Metal 4 retained objects to cross into
/// [`CommitWorker`].
struct SendMtl<T>(T);
unsafe impl<T> Send for SendMtl<T> {}
unsafe impl<T> Sync for SendMtl<T> {}

/// Non-zero sentinel allocator key for one-shot private internal command buffers
/// (e.g. native depth-order `Envelope` / `Boundary`) whose `MTL4CommandAllocator`
/// is owned exclusively by the deferred submission hold and never reset by any
/// guest `CommandAllocator`. Odd so it cannot alias any aligned pointer.
const PRIVATE_ALLOC_KEY: usize = 1;

enum CommitOp {
    Commit {
        cbs: Vec<(Retained<MtlCommandBuffer>, usize)>,
        has_ml: bool,
    },
    CommitAndSignals {
        cbs: Vec<(Retained<MtlCommandBuffer>, usize)>,
        signals: Vec<(Retained<MtlEvent>, u64)>,
        has_ml: bool,
    },
    Signal(Retained<MtlEvent>, u64),
    Wait(Retained<MtlEvent>, u64),
}
unsafe impl Send for CommitOp {}

struct CommitWorkerInner {
    queue: VecDeque<CommitOp>,
    /// `(cb_ptr, alloc_key)` of the batch currently inside `commit_cbs`.
    active_cbs: Vec<(usize, usize)>,
    active_op: bool,
    waiters: usize,
    shutdown: bool,
}

/// Dedicated per-queue in-order Metal 4 commit/event thread.
struct CommitWorker {
    temporal: Arc<TemporalQueue>,
    q: SendMtl<Retained<MtlQueue>>,
    kind: ListType,
    is_swapchain_internal: bool,
    inner: Mutex<CommitWorkerInner>,
    work_cv: Condvar,
    done_cv: Condvar,
    in_flight_ops: AtomicUsize,
    in_flight_cbs: AtomicUsize,
    started: AtomicBool,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
    #[cfg(test)]
    test_hold: (Mutex<(bool, bool)>, Condvar),
}

impl CommitWorker {
    fn new(
        q: Retained<MtlQueue>,
        temporal: Arc<TemporalQueue>,
        kind: ListType,
        is_swapchain_internal: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            temporal,
            q: SendMtl(q),
            kind,
            is_swapchain_internal,
            inner: Mutex::new(CommitWorkerInner {
                queue: VecDeque::new(),
                active_cbs: Vec::new(),
                active_op: false,
                waiters: 0,
                shutdown: false,
            }),
            work_cv: Condvar::new(),
            done_cv: Condvar::new(),
            in_flight_ops: AtomicUsize::new(0),
            in_flight_cbs: AtomicUsize::new(0),
            started: AtomicBool::new(false),
            handle: Mutex::new(None),
            #[cfg(test)]
            test_hold: (Mutex::new((false, false)), Condvar::new()),
        })
    }

    #[cfg(test)]
    fn test_arm_hold(&self) {
        let mut g = self.test_hold.0.lock().unwrap();
        *g = (true, false);
    }

    #[cfg(test)]
    fn test_wait_held(&self) {
        let mut g = self.test_hold.0.lock().unwrap();
        while !g.1 {
            g = self.test_hold.1.wait(g).unwrap();
        }
    }

    #[cfg(test)]
    fn test_release_hold(&self) {
        let mut g = self.test_hold.0.lock().unwrap();
        g.0 = false;
        self.test_hold.1.notify_all();
    }

    #[inline]
    fn ensure_started(self: &Arc<Self>) {
        if self.started.load(Ordering::Acquire) {
            return;
        }
        let mut h = self.handle.lock().unwrap();
        if self.started.load(Ordering::Relaxed) {
            return;
        }
        let me = Arc::clone(self);
        let jh = std::thread::Builder::new()
            .name("d3d12-metal-commit".into())
            .spawn(move || me.run())
            .expect("spawn d3d12-metal-commit thread");
        *h = Some(jh);
        self.started.store(true, Ordering::Release);
    }

    fn run(self: Arc<Self>) {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        unsafe {
            libc::pthread_set_qos_class_self_np(
                libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE,
                0,
            );
        }
        loop {
            let op = {
                let mut g = self.inner.lock().unwrap();
                loop {
                    if let Some(op) = g.queue.pop_front() {
                        g.active_op = true;
                        let op_cbs = match &op {
                            CommitOp::Commit { cbs, .. }
                            | CommitOp::CommitAndSignals { cbs, .. } => Some(cbs.as_slice()),
                            _ => None,
                        };
                        if let Some(cbs) = op_cbs {
                            g.active_cbs.clear();
                            g.active_cbs.reserve(cbs.len());
                            for (c, ak) in cbs {
                                g.active_cbs.push((Retained::as_ptr(c) as usize, *ak));
                            }
                        }
                        break op;
                    }
                    if g.shutdown {
                        return;
                    }
                    g = self.work_cv.wait(g).unwrap();
                }
            };
            let committed_cbs = match &op {
                CommitOp::Commit { cbs, .. } | CommitOp::CommitAndSignals { cbs, .. } => cbs.len(),
                _ => 0,
            };
            let op_has_ml = matches!(
                &op,
                CommitOp::Commit { has_ml: true, .. }
                    | CommitOp::CommitAndSignals { has_ml: true, .. }
            );
            #[cfg(test)]
            {
                let mut hg = self.test_hold.0.lock().unwrap();
                if hg.0 {
                    hg.1 = true;
                    self.test_hold.1.notify_all();
                    while hg.0 {
                        hg = self.test_hold.1.wait(hg).unwrap();
                    }
                    hg.1 = false;
                }
            }
            objc2::rc::autoreleasepool(|_| match op {
                CommitOp::Commit { cbs, has_ml } => {
                    commit_retained_cbs(
                        &self.temporal,
                        &self.q.0,
                        &cbs,
                        self.kind,
                        self.is_swapchain_internal,
                        has_ml,
                    );
                    drop(cbs);
                }
                CommitOp::CommitAndSignals { cbs, signals, has_ml } => {
                    if !cbs.is_empty() {
                        commit_retained_cbs(
                            &self.temporal,
                            &self.q.0,
                            &cbs,
                            self.kind,
                            self.is_swapchain_internal,
                            has_ml,
                        );
                        drop(cbs);
                    }
                    for (ev, val) in signals {
                        self.q.0.signalEvent_value(ProtocolObject::from_ref(&*ev), val);
                    }
                }
                CommitOp::Signal(ev, val) => {
                    self.q.0.signalEvent_value(ProtocolObject::from_ref(&*ev), val);
                }
                CommitOp::Wait(ev, val) => {
                    self.q.0.waitForEvent_value(ProtocolObject::from_ref(&*ev), val);
                }
            });
            let mut g = self.inner.lock().unwrap();
            g.active_op = false;
            if committed_cbs > 0 {
                g.active_cbs.clear();
                self.in_flight_cbs.fetch_sub(committed_cbs, Ordering::AcqRel);
                GLOBAL_INFLIGHT_COMMIT_CBS.fetch_sub(committed_cbs, Ordering::AcqRel);
            }
            if op_has_ml {
                GLOBAL_INFLIGHT_ML_OPS.fetch_sub(1, Ordering::AcqRel);
            }
            self.in_flight_ops.fetch_sub(1, Ordering::AcqRel);
            GLOBAL_INFLIGHT_COMMIT_OPS.fetch_sub(1, Ordering::AcqRel);
            if g.waiters > 0 {
                self.done_cv.notify_all();
            }
        }
    }

    #[cfg(test)]
    #[inline]
    fn is_started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }

    fn enqueue_commit(
        self: &Arc<Self>,
        cbs: Vec<(Retained<MtlCommandBuffer>, usize)>,
        has_ml: bool,
    ) {
        if cbs.is_empty() {
            return;
        }
        self.ensure_started();
        let n = cbs.len();
        let mut g = self.inner.lock().unwrap();
        g.queue.push_back(CommitOp::Commit { cbs, has_ml });
        GLOBAL_INFLIGHT_COMMIT_OPS.fetch_add(1, Ordering::SeqCst);
        if has_ml {
            GLOBAL_INFLIGHT_ML_OPS.fetch_add(1, Ordering::SeqCst);
        }
        self.in_flight_ops.fetch_add(1, Ordering::SeqCst);
        self.in_flight_cbs.fetch_add(n, Ordering::SeqCst);
        GLOBAL_INFLIGHT_COMMIT_CBS.fetch_add(n, Ordering::SeqCst);
        self.work_cv.notify_one();
    }

    fn enqueue_commit_and_signals(
        self: &Arc<Self>,
        cbs: Vec<(Retained<MtlCommandBuffer>, usize)>,
        mut signals: Vec<(Retained<MtlEvent>, u64)>,
        has_ml: bool,
    ) {
        if cbs.is_empty() && signals.is_empty() {
            return;
        }
        if signals.is_empty() {
            self.enqueue_commit(cbs, has_ml);
            return;
        }
        if cbs.is_empty() && signals.len() == 1 {
            let (ev, val) = signals.pop().unwrap();
            self.enqueue_signal(ev, val);
            return;
        }
        self.ensure_started();
        let n = cbs.len();
        let op_has_ml = has_ml && n > 0;
        let mut g = self.inner.lock().unwrap();
        g.queue.push_back(CommitOp::CommitAndSignals { cbs, signals, has_ml: op_has_ml });
        GLOBAL_INFLIGHT_COMMIT_OPS.fetch_add(1, Ordering::SeqCst);
        if op_has_ml {
            GLOBAL_INFLIGHT_ML_OPS.fetch_add(1, Ordering::SeqCst);
        }
        self.in_flight_ops.fetch_add(1, Ordering::SeqCst);
        if n > 0 {
            self.in_flight_cbs.fetch_add(n, Ordering::SeqCst);
            GLOBAL_INFLIGHT_COMMIT_CBS.fetch_add(n, Ordering::SeqCst);
        }
        self.work_cv.notify_one();
    }

    fn enqueue_signal(self: &Arc<Self>, ev: Retained<MtlEvent>, val: u64) {
        self.ensure_started();
        let mut g = self.inner.lock().unwrap();
        g.queue.push_back(CommitOp::Signal(ev, val));
        GLOBAL_INFLIGHT_COMMIT_OPS.fetch_add(1, Ordering::SeqCst);
        self.in_flight_ops.fetch_add(1, Ordering::SeqCst);
        self.work_cv.notify_one();
    }

    fn enqueue_wait(self: &Arc<Self>, ev: Retained<MtlEvent>, val: u64) {
        self.ensure_started();
        let mut g = self.inner.lock().unwrap();
        g.queue.push_back(CommitOp::Wait(ev, val));
        GLOBAL_INFLIGHT_COMMIT_OPS.fetch_add(1, Ordering::SeqCst);
        self.in_flight_ops.fetch_add(1, Ordering::SeqCst);
        self.work_cv.notify_one();
    }

    fn wait_if_cb_or_allocs_in_flight(&self, cb_ptr: usize, alloc_keys: &[usize]) {
        if self.in_flight_cbs.load(Ordering::Acquire) == 0 {
            return;
        }
        let matches_alloc = |ak: usize| -> bool {
            !alloc_keys.is_empty() && (ak == 0 || alloc_keys.contains(&ak))
        };
        let matches = |g: &CommitWorkerInner| {
            g.active_cbs
                .iter()
                .any(|&(p, ak)| (cb_ptr != 0 && p == cb_ptr) || matches_alloc(ak))
                || g.queue.iter().any(|op| match op {
                    CommitOp::Commit { cbs, .. } | CommitOp::CommitAndSignals { cbs, .. } => {
                        cbs.iter().any(|(c, ak)| {
                            (cb_ptr != 0 && Retained::as_ptr(c) as usize == cb_ptr)
                                || matches_alloc(*ak)
                        })
                    }
                    _ => false,
                })
        };
        let mut g = self.inner.lock().unwrap();
        if !matches(&g) {
            return;
        }
        g.waiters += 1;
        while matches(&g) {
            g = self.done_cv.wait(g).unwrap();
        }
        g.waiters -= 1;
    }

    fn wait_if_cb_or_alloc_in_flight(&self, cb_ptr: usize, alloc_key: usize) {
        if alloc_key == 0 {
            self.wait_if_cb_or_allocs_in_flight(cb_ptr, &[]);
        } else {
            self.wait_if_cb_or_allocs_in_flight(cb_ptr, &[alloc_key]);
        }
    }

    fn drain(&self) {
        if self.in_flight_ops.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut g = self.inner.lock().unwrap();
        if !g.active_op && g.queue.is_empty() {
            return;
        }
        g.waiters += 1;
        while g.active_op || !g.queue.is_empty() {
            g = self.done_cv.wait(g).unwrap();
        }
        g.waiters -= 1;
    }

    fn shutdown_and_join(&self) {
        if !self.started.load(Ordering::Acquire) {
            return;
        }
        {
            let mut g = self.inner.lock().unwrap();
            g.shutdown = true;
            self.work_cv.notify_all();
        }
        if let Some(jh) = self.handle.lock().unwrap().take() {
            let _ = jh.join();
        }
    }
}

struct DeferredReaper {
    pending: Mutex<Vec<Deferred>>,
    cv: Condvar,
}

fn deferred_reaper() -> &'static DeferredReaper {
    static REAPER: OnceLock<DeferredReaper> = OnceLock::new();
    REAPER.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("d3d12-deferred-reaper".into())
            .spawn(|| {
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                unsafe {
                    // Match `USER_INITIATED` so dropping GPU resources (which touches
                    // `Device::residency_state`) never priority-inverts `d3d12-metal-cs`.
                    libc::pthread_set_qos_class_self_np(
                        libc::qos_class_t::QOS_CLASS_USER_INITIATED,
                        0,
                    );
                }
                let r = deferred_reaper();
                loop {
                    let batch = {
                        let mut g = r.pending.lock().unwrap();
                        while g.is_empty() {
                            g = r.cv.wait(g).unwrap();
                        }
                        std::mem::take(&mut *g)
                    };
                    objc2::rc::autoreleasepool(|_| drop(batch));
                }
            });
        DeferredReaper { pending: Mutex::new(Vec::new()), cv: Condvar::new() }
    })
}

/// Hand completed deferred releases to the background reaper thread so Metal
/// resource/heap deallocation never stalls `d3d12-metal-cs`.
#[inline]
fn reap_deferred_async(mut expired: Vec<Deferred>) {
    if expired.is_empty() {
        return;
    }
    let r = deferred_reaper();
    let mut g = r.pending.lock().unwrap();
    if g.is_empty() {
        *g = std::mem::take(&mut expired);
    } else {
        g.append(&mut expired);
    }
    r.cv.notify_one();
}

/// Inline capacity of [`PreparedSubmit`] (covers the common `1..=8` list `ExecuteCommandLists`
/// without heap allocation).
const PREPARED_INLINE_CAP: usize = 8;

// Keep candidates with the exact prepared recording. Admission can still
// fail, and a new recording can replace the list before this batch submits.
struct PreparedObservation {
    log: Option<Arc<Mutex<Option<super::passtiming::PassLog>>>>,
    uses: Option<(usize, PendingFirstUses)>,
}

/// Command buffers and pass-timing metadata extracted from closed [`CommandList`]s
/// so callers can release per-list locks before committing to Metal.
pub struct PreparedSubmit {
    inline: [Option<(Retained<MtlCommandBuffer>, usize)>; PREPARED_INLINE_CAP],
    inline_len: usize,
    overflow: Vec<(Retained<MtlCommandBuffer>, usize)>,
    pass_logs: Vec<super::passtiming::PassLog>,
    any_ml_work: bool,
    t_ecl: u64,
    coalesce: bool,
    pt_on: bool,
    observations: Vec<PreparedObservation>,
}

impl PreparedSubmit {
    #[inline]
    fn push_cb(&mut self, cb: Retained<MtlCommandBuffer>, alloc_key: usize) {
        if self.overflow.is_empty() && self.inline_len < PREPARED_INLINE_CAP {
            self.inline[self.inline_len] = Some((cb, alloc_key));
            self.inline_len += 1;
        } else {
            if self.overflow.is_empty() {
                self.overflow.reserve(PREPARED_INLINE_CAP * 2);
                for slot in &mut self.inline[..self.inline_len] {
                    if let Some(item) = slot.take() {
                        self.overflow.push(item);
                    }
                }
                self.inline_len = 0;
            }
            self.overflow.push((cb, alloc_key));
        }
    }

    #[inline]
    fn len(&self) -> usize {
        if !self.overflow.is_empty() {
            self.overflow.len()
        } else {
            self.inline_len
        }
    }
}

/// Wrapper allowing `Arc<DropOnly<T>>` to be `Send` for any `T: Send` without a `Mutex`.
///
/// SOUNDNESS: `DropOnly<T>` never exposes `&T` (shared references are impossible), so `T`
/// is only accessed when the final `Arc` drops `DropOnly<T>` with exclusive ownership
/// synchronized by `Arc`'s Release/Acquire refcount decrement.
struct DropOnly<T>(T);
unsafe impl<T: Send> Sync for DropOnly<T> {}

/// Park `obj` until all currently live queues have finished work submitted so far.
pub fn defer_release_all<T: Send + 'static>(obj: T) {
    let aq = active_queues().lock().unwrap();
    if aq.is_empty() {
        drop(aq);
        drop(obj);
        return;
    }
    if aq.len() == 1 {
        // SAFETY: holding `active_queues` prevents any listed `Queue` from completing `Drop`.
        let q = unsafe { &*(aq[0] as *const Queue) };
        let immediate = q.defer_release_or_return(Box::new(obj));
        drop(aq);
        drop(immediate);
        return;
    }
    let arc = std::sync::Arc::new(DropOnly(obj));
    for &p in aq.iter() {
        // SAFETY: holding `active_queues` prevents any listed `Queue` from completing `Drop`.
        let q = unsafe { &*(p as *const Queue) };
        let _ = q.defer_release_or_return(Box::new(arc.clone()));
    }
    drop(aq);
    drop(arc);
}

/// Reap completed deferred releases across every live queue (including idle Copy/Compute
/// queues that haven't submitted recently so they never pin retired GPU allocations).
pub fn collect_all() -> usize {
    let mut expired: Vec<Deferred> = Vec::new();
    {
        let qs = active_queues().lock().unwrap();
        for &p in qs.iter() {
            // SAFETY: `active_queues` lock prevents any listed `Queue` from completing `Drop`.
            let q = unsafe { &*(p as *const Queue) };
            q.drain_completed_into(&mut expired);
        }
    }
    let n = expired.len();
    drop(expired);
    n
}

/// GPU timeline sink for diagnostics: `f(queue_kind, n_command_buffers, commit_ns,
/// gpu_start_ns, gpu_end_ns)`, all on the host `CLOCK_UPTIME_RAW` nanosecond clock
/// (Metal's `GPUStartTime`/`GPUEndTime` share the mach host timebase). Called from a Metal
/// callback thread once the GPU has finished each commit.
pub type GpuFeedbackHook = fn(u32, u32, u64, u64, u64);

static FEEDBACK_HOOK: AtomicUsize = AtomicUsize::new(0);
static SUBMIT_EPOCH: AtomicU64 = AtomicU64::new(1);

/// Monotonic process-wide epoch incremented whenever non-empty command buffers are committed.
#[inline]
pub fn submit_epoch() -> u64 {
    SUBMIT_EPOCH.load(Ordering::Acquire)
}

/// Install the GPU timeline sink (diagnostic only; when unset each submit pays one relaxed load).
pub fn set_feedback_hook(f: GpuFeedbackHook) {
    FEEDBACK_HOOK.store(f as usize, Ordering::Release);
}

#[derive(Default)]
struct PerfMeterState {
    last_end_ns: u64,
    busy_ns: u64,
    submits: u64,
    cbs: u64,
}

static PERF_METER: Mutex<PerfMeterState> = Mutex::new(PerfMeterState {
    last_end_ns: 0,
    busy_ns: 0,
    submits: 0,
    cbs: 0,
});
static PERF_METER_TOTAL_BUSY_NS: AtomicU64 = AtomicU64::new(0);

fn perf_meter_callback(queue_kind: u32, n_cbs: u32, _commit_ns: u64, gpu_start_ns: u64, gpu_end_ns: u64) {
    // Track merged non-overlapping GPU busy time on Direct queues (`ListType::Direct as u32 == 0`).
    if queue_kind != ListType::Direct as u32 || gpu_end_ns <= gpu_start_ns {
        return;
    }
    if let Ok(mut st) = PERF_METER.lock() {
        let start = gpu_start_ns.max(st.last_end_ns);
        if gpu_end_ns > start {
            let delta = gpu_end_ns - start;
            st.busy_ns = st.busy_ns.saturating_add(delta);
            PERF_METER_TOTAL_BUSY_NS.fetch_add(delta, Ordering::Relaxed);
            st.last_end_ns = gpu_end_ns;
        }
        st.submits = st.submits.saturating_add(1);
        st.cbs = st.cbs.saturating_add(n_cbs as u64);
    }
}

/// Enable lightweight Direct-queue GPU busy-time metering via `MTL4CommitFeedback`
/// unless another feedback hook is already installed.
pub fn enable_perf_meter() {
    let _ = FEEDBACK_HOOK.compare_exchange(
        0,
        (perf_meter_callback as GpuFeedbackHook) as usize,
        Ordering::AcqRel,
        Ordering::Acquire,
    );
}

/// Non-destructively read the monotonic cumulative Direct-queue GPU busy time in
/// nanoseconds when the built-in perf meter is active, or `None` if GPU busy
/// metering is disabled or another feedback hook owns the slot.
pub fn perf_meter_total_busy_ns() -> Option<u64> {
    if FEEDBACK_HOOK.load(Ordering::Relaxed) == (perf_meter_callback as GpuFeedbackHook) as usize {
        Some(PERF_METER_TOTAL_BUSY_NS.load(Ordering::Relaxed))
    } else {
        None
    }
}

/// Return and reset `(gpu_busy_ns, submits, cbs)` accumulated since the previous call.
pub fn take_perf_meter_sample() -> (u64, u64, u64) {
    let mut st = PERF_METER.lock().unwrap();
    let out = (st.busy_ns, st.submits, st.cbs);
    st.busy_ns = 0;
    st.submits = 0;
    st.cbs = 0;
    out
}

extern "C" {
    fn clock_gettime_nsec_np(clock_id: u32) -> u64;
}
/// `CLOCK_UPTIME_RAW` on Darwin.
const CLOCK_UPTIME_RAW: u32 = 8;

#[inline]
pub(crate) fn now_uptime_ns() -> u64 {
    unsafe { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }
}

/// Preserve optional timing while checking actual completion for native writes.
#[cold]
#[inline(never)]
fn commit_with_feedback(
    q: &MtlQueue, ptrs: &mut [NonNull<MtlCommandBuffer>], kind: ListType,
    hook: Option<GpuFeedbackHook>, writes: Vec<super::native::WriteFeedback>,
) {
    let opts = MTL4CommitOptions::new();
    if hook.is_none() && writes.is_empty() {
        unsafe {
            #[cfg(target_os = "ios")]
            crate::lifecycle::track(&opts);
            q.commit_count_options(NonNull::new(ptrs.as_mut_ptr()).unwrap(), ptrs.len(), &opts);
        }
        return;
    }
    #[cfg(target_os = "ios")]
    crate::lifecycle::begin_flight();
    let n = ptrs.len() as u32;
    let commit_ns = if hook.is_some() { now_uptime_ns() } else { 0 };
    let block = block2::RcBlock::new(move |fb: NonNull<ProtocolObject<dyn MTL4CommitFeedback>>| {
        let fb = unsafe { fb.as_ref() };
        for write in &writes {
            write.completed(fb.error().is_none());
        }
        if let Some(hook) = hook {
            let s = (fb.GPUStartTime() * 1e9) as u64;
            let e = (fb.GPUEndTime() * 1e9) as u64;
            hook(kind as u32, n, commit_ns, s, e);
        }
        #[cfg(target_os = "ios")]
        crate::lifecycle::end_flight();
    });
    unsafe {
        opts.addFeedbackHandler(&*block as *const _ as *mut _);
        q.commit_count_options(NonNull::new(ptrs.as_mut_ptr()).unwrap(), ptrs.len(), &opts);
    }
}

#[cfg(test)]
static TEST_COMMIT_CALLS: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static TEST_COMMIT_CBS: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn record_test_commit(n: usize) {
    #[cfg(test)]
    {
        TEST_COMMIT_CALLS.fetch_add(1, Ordering::Relaxed);
        TEST_COMMIT_CBS.fetch_add(n, Ordering::Relaxed);
    }
    #[cfg(not(test))]
    let _ = n;
}

/// Commit `cbs` to `q` using a stack-allocated pointer array for `<= 32` command
/// buffers (falling back to heap allocation only for larger batches).
///
/// Swapchain-internal queues (`pq` / `sq`) are excluded from the built-in Direct-queue
/// `perf_meter_callback` so async present blits do not contaminate `q0`'s `gpu_busy`
/// timestamps or submit/CB counts (custom diagnostic feedback hooks still observe them).
#[inline]
fn should_install_feedback(hook: usize, is_swapchain_internal: bool) -> bool {
    hook != 0
        && !(is_swapchain_internal && hook == (perf_meter_callback as GpuFeedbackHook) as usize)
}

#[inline]
fn commit_cbs(
    temporal: &TemporalQueue,
    q: &MtlQueue,
    cbs: &[&MtlCommandBuffer],
    kind: ListType,
    is_swapchain_internal: bool,
    has_ml: bool,
) {
    let hook = FEEDBACK_HOOK.load(Ordering::Relaxed);
    let feedback = should_install_feedback(hook, is_swapchain_internal).then(|| unsafe {
        std::mem::transmute::<usize, GpuFeedbackHook>(hook)
    });
    temporal.submit(q, cbs, kind, feedback, |group, writes| {
        commit_native(q, group, kind, feedback, writes, has_ml);
    });
}

#[inline]
pub(super) fn commit_native(
    q: &MtlQueue,
    cbs: &[&MtlCommandBuffer],
    kind: ListType,
    feedback: Option<GpuFeedbackHook>,
    writes: Vec<super::native::WriteFeedback>,
    is_ml: bool,
) {
    let run = || {
        #[cfg(target_os = "ios")]
        let _submission = crate::lifecycle::enter();
        for write in &writes {
            write.committing(cbs.len());
        }
        #[cfg(target_os = "macos")]
        if super::dispatch_snapshot::commit(q, cbs, kind, feedback, &writes) {
            return;
        }
        const STACK_CAP: usize = 32;
        if cbs.len() <= STACK_CAP {
            let mut stack: [std::mem::MaybeUninit<NonNull<MtlCommandBuffer>>; STACK_CAP] =
                [const { std::mem::MaybeUninit::uninit() }; STACK_CAP];
            for (dst, &cb) in stack.iter_mut().zip(cbs.iter()) {
                dst.write(NonNull::from(cb));
            }
            // SAFETY: the first `cbs.len()` slots were just initialized above.
            let slice = unsafe {
                std::slice::from_raw_parts_mut(stack.as_mut_ptr() as *mut NonNull<MtlCommandBuffer>, cbs.len())
            };
            if cfg!(target_os = "ios") || feedback.is_some() || !writes.is_empty() {
                commit_with_feedback(q, slice, kind, feedback, writes);
            } else {
                unsafe { q.commit_count(NonNull::new(slice.as_mut_ptr()).unwrap(), slice.len()) };
            }
        } else {
            let mut ptrs: Vec<NonNull<MtlCommandBuffer>> = cbs.iter().map(|c| NonNull::from(*c)).collect();
            if cfg!(target_os = "ios") || feedback.is_some() || !writes.is_empty() {
                commit_with_feedback(q, &mut ptrs, kind, feedback, writes);
            } else {
                unsafe { q.commit_count(NonNull::new(ptrs.as_mut_ptr()).unwrap(), ptrs.len()) };
            }
        }
    };
    if let Some(d) = super::device() {
        d.with_committed_residency_mode(is_ml, run);
    } else {
        run();
    }
}

/// Commit retained command buffers onto `q`, flushing device residency first.
fn commit_retained_cbs(
    temporal: &TemporalQueue,
    q: &MtlQueue,
    cbs: &[(Retained<MtlCommandBuffer>, usize)],
    kind: ListType,
    is_swapchain_internal: bool,
    has_ml: bool,
) {
    if cbs.is_empty() {
        return;
    }
    const STACK_CAP: usize = 32;
    let n = cbs.len();
    if n <= STACK_CAP {
        let mut stack: [std::mem::MaybeUninit<&MtlCommandBuffer>; STACK_CAP] =
            [const { std::mem::MaybeUninit::uninit() }; STACK_CAP];
        for (dst, (cb, _)) in stack.iter_mut().zip(cbs.iter()) {
            dst.write(&**cb);
        }
        // SAFETY: the first `n` slots were just initialized above, and `cbs`
        // keeps every `MTL4CommandBuffer` alive across `commit_cbs`.
        let slice = unsafe {
            std::slice::from_raw_parts(stack.as_ptr() as *const &MtlCommandBuffer, n)
        };
        commit_cbs(temporal, q, slice, kind, is_swapchain_internal, has_ml);
    } else {
        let refs: Vec<&MtlCommandBuffer> = cbs.iter().map(|(cb, _)| &**cb).collect();
        commit_cbs(temporal, q, &refs, kind, is_swapchain_internal, has_ml);
    }
}

/// RAII guard keeping `GLOBAL_INFLIGHT_COMMIT_CBS` and `q.sync_committing` non-zero
/// across a synchronous `MTL4CommandQueue::commit:count:` call so concurrent
/// `CommandList::begin` / `CommandAllocator::reset` calls on other threads observe
/// the in-flight commit and serialize on `q.submit`.
struct SyncCommitGuard<'a> {
    q: &'a Queue,
    n: usize,
}

impl<'a> SyncCommitGuard<'a> {
    /// Caller must hold `q.submit`.
    #[inline]
    fn enter(q: &'a Queue, n: usize) -> Self {
        debug_assert!(n > 0);
        GLOBAL_INFLIGHT_COMMIT_CBS.fetch_add(n, Ordering::SeqCst);
        q.sync_committing.store(true, Ordering::SeqCst);
        Self { q, n }
    }
}

impl Drop for SyncCommitGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        self.q.sync_committing.store(false, Ordering::Release);
        GLOBAL_INFLIGHT_COMMIT_CBS.fetch_sub(self.n, Ordering::AcqRel);
    }
}

/// Buffered command buffers drained from `Queue::pending_cbs` whose
/// `GLOBAL_PENDING_CBS` / `q.has_pending_cbs` accounting is held open until
/// either [`SyncCommitGuard`] or [`CommitWorker`] takes over in-flight tracking,
/// preventing any zero-window race with concurrent `CommandList::begin` or
/// `CommandAllocator::reset`.
struct TakenPendingCbs<'a> {
    q: &'a Queue,
    cbs: Vec<(Retained<MtlCommandBuffer>, usize)>,
    pending_count: usize,
    has_ml: bool,
}

impl<'a> TakenPendingCbs<'a> {
    #[inline]
    fn empty(q: &'a Queue) -> Self {
        Self { q, cbs: Vec::new(), pending_count: 0, has_ml: false }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.cbs.is_empty()
    }

    #[inline]
    fn release_pending_accounting(&mut self) {
        if self.pending_count > 0 {
            let n = self.pending_count;
            self.pending_count = 0;
            self.q.has_pending_cbs.store(false, Ordering::Release);
            GLOBAL_PENDING_CBS.fetch_sub(n, Ordering::AcqRel);
        }
    }

    #[inline]
    fn into_vec(mut self) -> Vec<(Retained<MtlCommandBuffer>, usize)> {
        self.release_pending_accounting();
        std::mem::take(&mut self.cbs)
    }
}

impl Drop for TakenPendingCbs<'_> {
    #[inline]
    fn drop(&mut self) {
        self.release_pending_accounting();
    }
}

/// Small inline pointer set avoiding heap allocations on the common `<= 32`
/// in-flight/buffered command-buffer path.
#[derive(Default)]
pub(crate) struct SmallKeySet {
    inline: [usize; 32],
    inline_len: usize,
    overflow: Vec<usize>,
}

impl SmallKeySet {
    #[inline]
    pub(crate) fn push(&mut self, key: usize) {
        if key == 0 || self.contains(key) {
            return;
        }
        if self.inline_len < self.inline.len() {
            self.inline[self.inline_len] = key;
            self.inline_len += 1;
        } else {
            self.overflow.push(key);
        }
    }

    #[inline]
    pub(crate) fn contains(&self, key: usize) -> bool {
        self.inline[..self.inline_len].contains(&key) || self.overflow.contains(&key)
    }
}

/// Snapshot of command-buffer and allocator pointers currently buffered in
/// `pending_cbs` or in flight on an async [`CommitWorker`], gathered without
/// blocking on `CommitWorker` so `CommandList::begin` can rotate to an idle
/// spare command buffer / allocator instead of stalling behind MetalFX `preCommit`.
#[derive(Default)]
pub(crate) struct BeginBusyKeys {
    pub(crate) cbs: SmallKeySet,
    pub(crate) allocs: SmallKeySet,
    /// True if any buffered or in-flight CB has unknown `alloc_key == 0` (legacy
    /// `submit_d3d_lists` / `submit` without allocator tracking), requiring conservative sync.
    pub(crate) any_unknown_alloc: bool,
}

impl Queue {
    #[inline]
    fn pack_timeline_state(next: u64, unsignaled: bool) -> u64 {
        (next << 1) | u64::from(unsignaled)
    }

    #[inline]
    fn unpack_timeline_state(st: u64) -> (u64, bool) {
        (st >> 1, (st & 1) != 0)
    }

    #[inline]
    fn is_unsignaled(&self) -> bool {
        (self.timeline_state.load(Ordering::Acquire) & 1) != 0
    }

    pub fn new(kind: ListType, label: &str) -> Option<Queue> {
        Self::new_inner(kind, label, async_commit(), async_ml_commit())
    }

    #[cfg(test)]
    fn new_with_async_commit(kind: ListType, label: &str, use_async_commit: bool) -> Option<Queue> {
        Self::new_inner(kind, label, use_async_commit, false)
    }

    #[cfg(test)]
    fn new_with_async_modes(
        kind: ListType,
        label: &str,
        use_async_commit: bool,
        use_async_ml_commit: bool,
    ) -> Option<Queue> {
        Self::new_inner(kind, label, use_async_commit, use_async_ml_commit)
    }

    fn new_inner(
        kind: ListType,
        label: &str,
        use_async_commit: bool,
        use_async_ml_commit: bool,
    ) -> Option<Queue> {
        let d = super::device()?;
        let desc = MTL4CommandQueueDescriptor::new();
        desc.setLabel(Some(&objc2_foundation::NSString::from_str(label)));
        let q = d.dev.newMTL4CommandQueueWithDescriptor_error(&desc).ok()?;
        d.attach_residency(&q);
        let lower = label.to_ascii_lowercase();
        let is_swapchain_internal = lower.contains("swapchain") || lower.contains("present");
        let allow_direct_coalesce = kind == ListType::Direct && !is_swapchain_internal;
        let async_commit_all = allow_direct_coalesce && use_async_commit;
        let temporal = Arc::default();
        let commit_worker = if !is_swapchain_internal && (use_async_commit || use_async_ml_commit) {
            Some(CommitWorker::new(q.clone(), Arc::clone(&temporal), kind, is_swapchain_internal))
        } else {
            None
        };
        Some(Queue {
            temporal,
            q,
            kind,
            timeline: Fence::new(0)?,
            admission_error: Arc::new(Mutex::new(None)),
            timeline_state: AtomicU64::new(Self::pack_timeline_state(1, false)),
            has_deferred: AtomicBool::new(false),
            deferred: Mutex::new(Vec::new()),
            submit: Mutex::new(()),
            pending_wait: AtomicU8::new(0),
            registered_active: AtomicBool::new(false),
            pending_log_count: AtomicUsize::new(0),
            pending_pass_logs: Mutex::new(Vec::new()),
            opt_submit_coalesce: AtomicBool::new(kind == ListType::Direct && submit_coalesce()),
            is_swapchain_internal,
            opt_fence_signal_coalesce: AtomicBool::new(allow_direct_coalesce && fence_signal_coalesce()),
            has_deferred_signals: AtomicBool::new(false),
            deferred_signals: Mutex::new(Vec::new()),
            has_pending_cbs: AtomicBool::new(false),
            pending_has_ml: AtomicBool::new(false),
            pending_cbs: Mutex::new(Vec::new()),
            sync_committing: AtomicBool::new(false),
            async_commit_all,
            commit_worker,
            ts_witness_ev: OnceLock::new(),
            ts_witness_val: AtomicU64::new(0),
            has_unwitnessed_cpu_ts: AtomicBool::new(false),
            ts_unwitnessed: Mutex::new(Vec::new()),
        })
    }

    #[cfg(test)]
    pub(crate) fn set_submit_coalesce(&self, on: bool) {
        if !on {
            {
                let _g = self.submit.lock().unwrap();
                let _ = self.flush_timeline_locked();
            }
            self.collect();
        }
        self.opt_submit_coalesce.store(on && self.kind == ListType::Direct, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn set_fence_signal_coalesce(&self, on: bool) {
        let allow = on && self.kind == ListType::Direct && !self.is_swapchain_internal;
        if !allow {
            let _g = self.submit.lock().unwrap();
            self.flush_fence_signals_locked();
        }
        self.opt_fence_signal_coalesce.store(allow, Ordering::Release);
    }

    #[inline]
    fn with_live_queue<R>(q_addr: usize, f: impl FnOnce(&Queue) -> R) -> Option<R> {
        if q_addr == 0 {
            return None;
        }
        let aq = active_queues().lock().unwrap();
        if !aq.contains(&q_addr) {
            return None;
        }
        // SAFETY: `q_addr` remains valid while present in `active_queues`, and `f`
        // only acquires `q.submit` (never `active_queues`), preserving lock order.
        let q = unsafe { &*(q_addr as *const Queue) };
        Some(f(q))
    }

    pub(crate) fn flush_fence_signals_by_addr(q_addr: usize) {
        let _ = Self::with_live_queue(q_addr, |q| {
            if q.has_deferred_signals.load(Ordering::Acquire) {
                let _g = q.submit.lock().unwrap();
                q.flush_fence_signals_locked();
            }
        });
    }

    /// Drain any in-flight async [`CommitWorker`] ops on `q_addr` without holding
    /// `active_queues` or `q.submit` (used by `Fence::signal_cpu` when no deferred
    /// signal remains in `deferred_signals` but an earlier flushed `signalEvent`
    /// may still be queued on `CommitWorker`).
    pub(crate) fn drain_commit_worker_by_addr(q_addr: usize) {
        if q_addr == 0 || GLOBAL_INFLIGHT_COMMIT_OPS.load(Ordering::Acquire) == 0 {
            return;
        }
        let cw = Self::with_live_queue(q_addr, |q| {
            q.commit_worker
                .as_ref()
                .filter(|cw| cw.in_flight_ops.load(Ordering::Acquire) > 0)
                .cloned()
        })
        .flatten();
        if let Some(cw) = cw {
            cw.drain();
        }
    }

    #[inline]
    fn stamp_pending_pass_logs_locked(&self) {
        if self.pending_log_count.load(Ordering::Relaxed) == 0 {
            return;
        }
        let now = super::passtiming::mach_now();
        let mut pl = self.pending_pass_logs.lock().unwrap();
        for log in pl.iter_mut() {
            log.stamp_commit(now);
        }
    }

    /// Return the queue's [`CommitWorker`] when this operation (holding `self.submit`)
    /// must be offloaded:
    /// - always when `PORT_ASYNC_COMMIT=1` (`self.async_commit_all`),
    /// - when this batch contains MetalFX / ML work (`batch_has_ml`),
    /// - while `CommitWorker` still has any in-flight op (`in_flight_ops > 0`), so
    ///   subsequent commits, signals, and waits serialize in strict FIFO queue order, or
    /// - when submitting command buffers while a staged residency addition would wait
    ///   behind an active or queued ML commit on another queue.
    #[inline]
    fn use_commit_worker_locked(&self, batch_has_ml: bool, has_cbs: bool) -> Option<&Arc<CommitWorker>> {
        let cw = self.commit_worker.as_ref()?;
        if self.async_commit_all
            || batch_has_ml
            || cw.in_flight_ops.load(Ordering::Acquire) > 0
            || (has_cbs
                && super::device().is_some_and(|d| {
                    d.has_pending_residency_add()
                        && (d.residency_ml_commit_active()
                            || GLOBAL_INFLIGHT_ML_OPS.load(Ordering::Acquire) > 0)
                }))
        {
            Some(cw)
        } else {
            None
        }
    }

    /// Attach a monotonically-increasing GPU witness `(ev, val)` to every
    /// unwitnessed deferred CPU timestamp recording queued on this queue, reusing
    /// `self.timeline.ev` when it is the sole signal in the batch (zero extra
    /// `signalEvent` calls) and otherwise prepending `self.ts_witness_ev` before
    /// the first guest/timeline signal. Caller must hold `self.submit`.
    #[inline]
    fn witness_cpu_ts_locked(
        &self,
        signals: &mut Vec<(Retained<MtlEvent>, u64)>,
        final_ev: Option<(&MtlEvent, u64)>,
    ) {
        if !self.has_unwitnessed_cpu_ts.load(Ordering::Acquire) {
            return;
        }
        let recordings = {
            let mut u = self.ts_unwitnessed.lock().unwrap();
            self.has_unwitnessed_cpu_ts.store(false, Ordering::Release);
            std::mem::take(&mut *u)
        };
        if recordings.is_empty() {
            return;
        }
        let tl_ptr = Retained::as_ptr(&self.timeline.ev);
        let (ev, val) = if signals.is_empty()
            && final_ev.is_some_and(|(fe, _)| std::ptr::eq(fe as *const MtlEvent, tl_ptr))
        {
            (self.timeline.ev.clone(), final_ev.unwrap().1)
        } else if final_ev.is_none()
            && signals.len() == 1
            && std::ptr::eq(Retained::as_ptr(&signals[0].0), tl_ptr)
        {
            (signals[0].0.clone(), signals[0].1)
        } else {
            let ev = self
                .ts_witness_ev
                .get_or_init(|| {
                    super::device()
                        .expect("Metal 4 device")
                        .dev
                        .newSharedEvent()
                        .expect("timestamp witness shared event")
                })
                .clone();
            let wv = self.ts_witness_val.fetch_add(1, Ordering::Relaxed) + 1;
            signals.insert(0, (ev.clone(), wv));
            (ev, wv)
        };
        super::query::enqueue_witnessed_cpu_ts(ev, val, recordings);
    }

    #[inline]
    fn record_cpu_ts_rec_locked(&self, rec: &super::query::CpuTsRecording) {
        if let Some(committed) = rec.upgrade_for_commit() {
            self.ts_unwitnessed.lock().unwrap().push(committed);
            self.has_unwitnessed_cpu_ts.store(true, Ordering::Release);
        }
    }

    /// Witness any buffered/unwitnessed deferred CPU timestamp batches across all
    /// live queues when the scratch pool is momentarily exhausted.
    pub(crate) fn flush_all_unwitnessed_cpu_ts() {
        let aq = active_queues().lock().unwrap();
        for &p in aq.iter() {
            // SAFETY: `active_queues` lock prevents any listed `Queue` from completing `Drop`.
            let q = unsafe { &*(p as *const Queue) };
            if q.has_pending_cbs.load(Ordering::Acquire)
                || q.has_unwitnessed_cpu_ts.load(Ordering::Acquire)
            {
                if let Ok(_g) = q.submit.try_lock() {
                    if q.has_pending_cbs.load(Ordering::Acquire) {
                        q.flush_pending_cbs_locked();
                    }
                    if q.has_unwitnessed_cpu_ts.load(Ordering::Acquire) {
                        q.flush_unwitnessed_cpu_ts_signal_locked();
                    }
                }
            }
        }
    }

    fn flush_unwitnessed_cpu_ts_signal_locked(&self) {
        let mut sigs = Vec::new();
        self.witness_cpu_ts_locked(&mut sigs, None);
        if sigs.is_empty() {
            return;
        }
        if let Some(cw) = self.use_commit_worker_locked(false, false) {
            for (ev, val) in sigs {
                cw.enqueue_signal(ev, val);
            }
        } else {
            for (ev, val) in sigs {
                self.q.signalEvent_value(ProtocolObject::from_ref(&*ev), val);
            }
        }
    }

    /// Commit any prefix preceding a CB that requires a WAW/RAW CPU-timestamp drain
    /// and collect deferred CPU timestamp resolves for the remaining retained CBs.
    /// Caller must hold `self.submit`.
    fn stage_cpu_ts_retained_locked(
        &self,
        cbs: &mut Vec<(Retained<MtlCommandBuffer>, usize)>,
        has_ml: bool,
    ) {
        if !super::query::has_cb_cpu_ts_attachments() {
            return;
        }
        let mut start = 0usize;
        while start < cbs.len() {
            if let Some(rec) = super::query::cb_cpu_ts_recording(&cbs[start].0) {
                if !rec.drain_bufs.is_empty() {
                    if start > 0 {
                        let prefix: Vec<_> = cbs.drain(..start).collect();
                        record_test_commit(prefix.len());
                        if let Some(cw) = self.use_commit_worker_locked(has_ml, true) {
                            cw.enqueue_commit(prefix, has_ml);
                        } else {
                            let _guard = SyncCommitGuard::enter(self, prefix.len());
                            commit_retained_cbs(
                                &self.temporal,
                                &self.q,
                                &prefix,
                                self.kind,
                                self.is_swapchain_internal,
                                has_ml,
                            );
                        }
                        start = 0;
                    }
                    self.flush_unwitnessed_cpu_ts_signal_locked();
                    super::query::wait_and_drain_cpu_ts_for_bufs(&rec.drain_bufs);
                }
                self.record_cpu_ts_rec_locked(&rec);
            }
            start += 1;
        }
    }

    /// Same as [`Self::stage_cpu_ts_retained_locked`] for borrowed CB slices inside
    /// inline `submit_eager`. Caller must hold `self.submit`.
    fn commit_refs_with_cpu_ts_locked(&self, refs: &[&MtlCommandBuffer], has_ml: bool) {
        if !super::query::has_cb_cpu_ts_attachments() {
            record_test_commit(refs.len());
            commit_cbs(&self.temporal, &self.q, refs, self.kind, self.is_swapchain_internal, has_ml);
            return;
        }
        let mut seg_start = 0usize;
        for (i, &cb) in refs.iter().enumerate() {
            if let Some(rec) = super::query::cb_cpu_ts_recording(cb) {
                if !rec.drain_bufs.is_empty() {
                    if i > seg_start {
                        let seg = &refs[seg_start..i];
                        record_test_commit(seg.len());
                        commit_cbs(&self.temporal, &self.q, seg, self.kind, self.is_swapchain_internal, has_ml);
                        seg_start = i;
                    }
                    self.flush_unwitnessed_cpu_ts_signal_locked();
                    super::query::wait_and_drain_cpu_ts_for_bufs(&rec.drain_bufs);
                }
                self.record_cpu_ts_rec_locked(&rec);
            }
        }
        if seg_start < refs.len() {
            let seg = &refs[seg_start..];
            record_test_commit(seg.len());
            commit_cbs(&self.temporal, &self.q, seg, self.kind, self.is_swapchain_internal, has_ml);
        }
    }

    #[inline]
    fn dispatch_commit_locked(&self, mut taken: TakenPendingCbs<'_>) {
        if taken.is_empty() {
            return;
        }
        self.stamp_pending_pass_logs_locked();
        let has_ml = taken.has_ml;
        self.stage_cpu_ts_retained_locked(&mut taken.cbs, has_ml);
        let n = taken.cbs.len();
        if n == 0 {
            taken.release_pending_accounting();
            return;
        }
        record_test_commit(n);
        let mut witness_sigs = Vec::new();
        if self.has_unwitnessed_cpu_ts.load(Ordering::Acquire)
            && self.ts_unwitnessed.lock().unwrap().len() >= 16
        {
            self.witness_cpu_ts_locked(&mut witness_sigs, None);
        }
        if let Some(cw) = self.use_commit_worker_locked(has_ml, true) {
            let cbs = std::mem::take(&mut taken.cbs);
            if witness_sigs.is_empty() {
                cw.enqueue_commit(cbs, has_ml);
            } else {
                cw.enqueue_commit_and_signals(cbs, witness_sigs, has_ml);
            }
            taken.release_pending_accounting();
        } else {
            let _sync_guard = SyncCommitGuard::enter(self, n);
            let cbs = taken.into_vec();
            commit_retained_cbs(&self.temporal, &self.q, &cbs, self.kind, self.is_swapchain_internal, has_ml);
            for (ev, val) in witness_sigs {
                self.q.signalEvent_value(ProtocolObject::from_ref(&*ev), val);
            }
        }
    }

    /// Dispatch a commit batch and any immediately-following event signals as a single
    /// fused [`CommitOp`] on [`CommitWorker`] (one mutex acquisition and one condvar wake)
    /// when async commit is active, or inline in strict FIFO order otherwise.
    #[inline]
    fn dispatch_commit_and_signals_locked(
        &self,
        mut taken: TakenPendingCbs<'_>,
        mut signals: Vec<(Retained<MtlEvent>, u64)>,
    ) {
        if taken.is_empty() && signals.is_empty() {
            return;
        }
        let has_ml = taken.has_ml;
        if !taken.is_empty() {
            self.stamp_pending_pass_logs_locked();
            self.stage_cpu_ts_retained_locked(&mut taken.cbs, has_ml);
        }
        let n = taken.cbs.len();
        if n > 0 {
            record_test_commit(n);
        }
        if !signals.is_empty() {
            self.witness_cpu_ts_locked(&mut signals, None);
        }
        if let Some(cw) = self.use_commit_worker_locked(has_ml, n > 0) {
            let cbs = std::mem::take(&mut taken.cbs);
            cw.enqueue_commit_and_signals(cbs, signals, has_ml);
            taken.release_pending_accounting();
        } else {
            if n > 0 {
                let _sync_guard = SyncCommitGuard::enter(self, n);
                let cbs = taken.into_vec();
                commit_retained_cbs(&self.temporal, &self.q, &cbs, self.kind, self.is_swapchain_internal, has_ml);
            }
            for (ev, val) in signals {
                self.q.signalEvent_value(ProtocolObject::from_ref(&*ev), val);
            }
        }
    }

    #[inline]
    fn dispatch_wait_locked(&self, ev: &MtlEvent, val: u64) {
        if let Some(cw) = self.use_commit_worker_locked(false, false) {
            cw.enqueue_wait(ev.retain(), val);
        } else {
            self.q.waitForEvent_value(ProtocolObject::from_ref(ev), val);
        }
    }

    /// Take any buffered uncommitted command buffers without dispatching them yet.
    /// `GLOBAL_PENDING_CBS` and `self.has_pending_cbs` remain armed until the
    /// returned [`TakenPendingCbs`] hands ownership to [`SyncCommitGuard`] or
    /// [`CommitWorker`] (or drops). Caller must hold `self.submit`.
    #[inline]
    fn take_pending_cbs_locked(&self) -> TakenPendingCbs<'_> {
        if !self.has_pending_cbs.load(Ordering::Acquire) {
            return TakenPendingCbs::empty(self);
        }
        let has_ml = self.pending_has_ml.swap(false, Ordering::AcqRel);
        let cbs = {
            let mut pc = self.pending_cbs.lock().unwrap();
            std::mem::take(&mut *pc)
        };
        let pending_count = cbs.len();
        if pending_count == 0 {
            self.has_pending_cbs.store(false, Ordering::Release);
        }
        TakenPendingCbs { q: self, cbs, pending_count, has_ml }
    }

    /// Flush any buffered uncommitted command buffers on `self.q` in a single
    /// `MTL4CommandQueue::commit:count:` call. Caller must hold `self.submit`.
    fn flush_pending_cbs_locked(&self) {
        let taken = self.take_pending_cbs_locked();
        if !taken.is_empty() {
            self.dispatch_commit_locked(taken);
        }
    }

    /// Flush buffered `pending_cbs` on any live queue holding `cur_cb` (and, when
    /// `CommitWorker` is idle on that queue, any queue holding `flush_alloc_if_no_worker`),
    /// synchronize past any concurrent synchronous `commit:count:`, and return a
    /// non-blocking snapshot of all command-buffer and allocator pointers still
    /// buffered in `pending_cbs` or in flight inside a [`CommitWorker`].
    pub(crate) fn prepare_begin_busy_keys(
        cur_cb: &MtlCommandBuffer,
        flush_alloc_if_no_worker: usize,
    ) -> BeginBusyKeys {
        let mut out = BeginBusyKeys::default();
        if GLOBAL_PENDING_CBS.load(Ordering::Acquire) == 0
            && GLOBAL_INFLIGHT_COMMIT_CBS.load(Ordering::Acquire) == 0
        {
            return out;
        }
        let cur_cb_ptr = cur_cb as *const MtlCommandBuffer as usize;
        let aq = active_queues().lock().unwrap();
        for &p in aq.iter() {
            // SAFETY: `active_queues` lock prevents any listed `Queue` from completing `Drop`.
            let q = unsafe { &*(p as *const Queue) };
            if q.has_pending_cbs.load(Ordering::Acquire)
                || q.sync_committing.load(Ordering::Acquire)
            {
                let _g = q.submit.lock().unwrap();
                // Acquiring `q.submit` guarantees any concurrent synchronous
                // `commit:count:` (`sync_committing`) on `q` has returned.
                let worker_busy = q
                    .commit_worker
                    .as_ref()
                    .is_some_and(|cw| cw.in_flight_cbs.load(Ordering::Acquire) > 0);
                let mut flush_pending = false;
                {
                    let pc = q.pending_cbs.lock().unwrap();
                    for (c, ak) in pc.iter() {
                        let cp = Retained::as_ptr(c) as usize;
                        if cp == cur_cb_ptr {
                            flush_pending = true;
                            break;
                        }
                        if !worker_busy
                            && flush_alloc_if_no_worker != 0
                            && (*ak == 0 || *ak == flush_alloc_if_no_worker)
                        {
                            flush_pending = true;
                            break;
                        }
                    }
                }
                if flush_pending {
                    // When `CommitWorker` is idle and batch has no ML work this commits
                    // inline; when `CommitWorker` is busy or batch has ML work this
                    // enqueues non-blockingly onto `CommitWorker` and is captured below.
                    q.flush_pending_cbs_locked();
                } else if q.has_pending_cbs.load(Ordering::Acquire) {
                    let pc = q.pending_cbs.lock().unwrap();
                    for (c, ak) in pc.iter() {
                        out.cbs.push(Retained::as_ptr(c) as usize);
                        if *ak == 0 {
                            out.any_unknown_alloc = true;
                        } else {
                            out.allocs.push(*ak);
                        }
                    }
                }
            }
            if let Some(cw) = &q.commit_worker {
                if cw.in_flight_cbs.load(Ordering::Acquire) > 0 {
                    let g = cw.inner.lock().unwrap();
                    for &(cp, ak) in &g.active_cbs {
                        out.cbs.push(cp);
                        if ak == 0 {
                            out.any_unknown_alloc = true;
                        } else {
                            out.allocs.push(ak);
                        }
                    }
                    for op in &g.queue {
                        if let CommitOp::Commit { cbs, .. }
                        | CommitOp::CommitAndSignals { cbs, .. } = op
                        {
                            for (c, ak) in cbs {
                                out.cbs.push(Retained::as_ptr(c) as usize);
                                if *ak == 0 {
                                    out.any_unknown_alloc = true;
                                } else {
                                    out.allocs.push(*ak);
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// Ensure `cb` is no longer buffered in `pending_cbs`, neither `cb` nor `alloc_key`
    /// is still in flight on a synchronous `commit:count:` or an async [`CommitWorker`],
    /// and any prior recording-level mesh ICB ownership for `cb` is released before
    /// `CommandList::begin(&alloc)`.
    pub(crate) fn flush_if_cb_or_alloc_in_flight(cb: &MtlCommandBuffer, alloc_key: usize) {
        if !has_uncommitted_cbs() {
            return;
        }
        let target = cb as *const MtlCommandBuffer as usize;
        if GLOBAL_PENDING_CBS.load(Ordering::Acquire) > 0
            || GLOBAL_INFLIGHT_COMMIT_CBS.load(Ordering::Acquire) > 0
        {
            const INLINE_W: usize = 4;
            let mut inline_w: [Option<Arc<CommitWorker>>; INLINE_W] = [const { None }; INLINE_W];
            let mut inline_len = 0usize;
            let mut overflow_w: Vec<Arc<CommitWorker>> = Vec::new();
            {
                let aq = active_queues().lock().unwrap();
                for &p in aq.iter() {
                    // SAFETY: `active_queues` lock prevents any listed `Queue` from completing `Drop`.
                    let q = unsafe { &*(p as *const Queue) };
                    if q.has_pending_cbs.load(Ordering::Acquire)
                        || q.sync_committing.load(Ordering::Acquire)
                    {
                        let _g = q.submit.lock().unwrap();
                        let found = {
                            let pc = q.pending_cbs.lock().unwrap();
                            pc.iter().any(|(c, ak)| {
                                Retained::as_ptr(c) as usize == target
                                    || (alloc_key != 0 && (*ak == 0 || *ak == alloc_key))
                            })
                        };
                        if found {
                            q.flush_pending_cbs_locked();
                        }
                    }
                    if let Some(cw) = &q.commit_worker {
                        if cw.in_flight_cbs.load(Ordering::Acquire) > 0 {
                            if inline_len < INLINE_W {
                                inline_w[inline_len] = Some(Arc::clone(cw));
                                inline_len += 1;
                            } else {
                                overflow_w.push(Arc::clone(cw));
                            }
                        }
                    }
                }
            }
            for slot in &mut inline_w[..inline_len] {
                if let Some(cw) = slot.take() {
                    cw.wait_if_cb_or_alloc_in_flight(target, alloc_key);
                }
            }
            for cw in overflow_w {
                cw.wait_if_cb_or_alloc_in_flight(target, alloc_key);
            }
        }
        if crate::mesh::has_active_mesh_icbs() {
            crate::mesh::release_mesh_icbs_for_cb(target);
        }
    }

    /// Flush buffered command buffers on whichever live queue holds a CB recorded
    /// with any key in `alloc_keys` (or an unknown `0` alloc_key), wait for any
    /// matching synchronous commit or async [`CommitWorker`] batch to return from
    /// `commit:count:`, and release recording-level mesh ICB ownership for every
    /// key before `CommandAllocator::reset()` or `Drop`.
    pub(crate) fn flush_if_allocs_pending(alloc_keys: &[usize]) {
        if alloc_keys.is_empty() || !has_uncommitted_cbs() {
            return;
        }
        if GLOBAL_PENDING_CBS.load(Ordering::Acquire) > 0
            || GLOBAL_INFLIGHT_COMMIT_CBS.load(Ordering::Acquire) > 0
        {
            const INLINE_W: usize = 4;
            let mut inline_w: [Option<Arc<CommitWorker>>; INLINE_W] = [const { None }; INLINE_W];
            let mut inline_len = 0usize;
            let mut overflow_w: Vec<Arc<CommitWorker>> = Vec::new();
            {
                let aq = active_queues().lock().unwrap();
                for &p in aq.iter() {
                    // SAFETY: `active_queues` lock prevents any listed `Queue` from completing `Drop`.
                    let q = unsafe { &*(p as *const Queue) };
                    if q.has_pending_cbs.load(Ordering::Acquire)
                        || q.sync_committing.load(Ordering::Acquire)
                    {
                        let _g = q.submit.lock().unwrap();
                        let found = {
                            let pc = q.pending_cbs.lock().unwrap();
                            pc.iter().any(|(_, ak)| *ak == 0 || alloc_keys.contains(ak))
                        };
                        if found {
                            q.flush_pending_cbs_locked();
                        }
                    }
                    if let Some(cw) = &q.commit_worker {
                        if cw.in_flight_cbs.load(Ordering::Acquire) > 0 {
                            if inline_len < INLINE_W {
                                inline_w[inline_len] = Some(Arc::clone(cw));
                                inline_len += 1;
                            } else {
                                overflow_w.push(Arc::clone(cw));
                            }
                        }
                    }
                }
            }
            for slot in &mut inline_w[..inline_len] {
                if let Some(cw) = slot.take() {
                    cw.wait_if_cb_or_allocs_in_flight(0, alloc_keys);
                }
            }
            for cw in overflow_w {
                cw.wait_if_cb_or_allocs_in_flight(0, alloc_keys);
            }
        }
        if crate::mesh::has_active_mesh_icbs() {
            for &ak in alloc_keys {
                crate::mesh::release_mesh_icbs_for_alloc(ak);
            }
        }
    }

    #[inline]
    fn set_has_deferred_signals(&self, on: bool) {
        let prev = self.has_deferred_signals.swap(on, Ordering::AcqRel);
        if on && !prev {
            GLOBAL_PENDING_SIGS.fetch_add(1, Ordering::AcqRel);
        } else if !on && prev {
            GLOBAL_PENDING_SIGS.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Flush buffered uncommitted command buffers on every live queue (called before
    /// `CommandAllocator::reset()` or on `cs::flush()`).
    pub fn flush_all_pending_cbs() {
        if !has_pending_cbs() {
            return;
        }
        let aq = active_queues().lock().unwrap();
        for &p in aq.iter() {
            // SAFETY: `active_queues` lock prevents any listed `Queue` from completing `Drop`.
            let q = unsafe { &*(p as *const Queue) };
            if q.has_pending_cbs.load(Ordering::Acquire) {
                let _g = q.submit.lock().unwrap();
                q.flush_pending_cbs_locked();
            }
        }
    }

    /// Flush buffered command buffers AND deferred fence signals on every live queue
    /// (called when the CS thread idles so no pending GPU commit or signal stays buffered).
    pub fn flush_all_pending_work() {
        if !has_pending_work() {
            return;
        }
        let aq = active_queues().lock().unwrap();
        for &p in aq.iter() {
            // SAFETY: `active_queues` lock prevents any listed `Queue` from completing `Drop`.
            let q = unsafe { &*(p as *const Queue) };
            if q.has_pending_cbs.load(Ordering::Acquire)
                || q.has_deferred_signals.load(Ordering::Acquire)
            {
                let _g = q.submit.lock().unwrap();
                let cbs = q.take_pending_cbs_locked();
                let sigs = q.take_deferred_fence_signals_locked();
                q.dispatch_commit_and_signals_locked(cbs, sigs);
            }
        }
    }

    /// Resolve any pending deferred GPU signal on `q_addr` for `ev_key` before a CPU
    /// `Fence::signal_cpu(v)`: cancels stale `<= v` GPU signals so a later GPU flush
    /// can never overwrite `v` backward, or emits `> v` onto `q_addr` after setting `v`.
    pub(crate) fn resolve_for_cpu_signal(
        q_addr: usize,
        ev_key: usize,
        fence_ptr: usize,
        v: u64,
    ) -> bool {
        Self::with_live_queue(q_addr, |q| {
            let _g = q.submit.lock().unwrap();
            let mut ds = q.deferred_signals.lock().unwrap();
            let mut greater_sig: Option<(Retained<MtlEvent>, u64)> = None;
            ds.retain(|e| {
                if e.ev_key == ev_key {
                    if e.val > v {
                        greater_sig = Some((e.ev.clone(), e.val));
                    }
                    false
                } else {
                    true
                }
            });
            q.set_has_deferred_signals(!ds.is_empty());
            drop(ds);
            if fence_ptr != 0 {
                // Drain any in-flight async signal ops before mutating `ev` on CPU so
                // a previously queued `signalEvent(ev, <= v)` cannot overwrite `v`.
                if let Some(cw) = &q.commit_worker {
                    cw.drain();
                }
                let f = unsafe { &*(fence_ptr as *const Fence) };
                f.pending_sig_queue.store(0, Ordering::Release);
                f.pending_sig_value.store(0, Ordering::Release);
                f.poll_count.store(0, Ordering::Release);
                f.ev.setSignaledValue(v);
                f.note_cpu_signal_applied(v);
            }
            if let Some((ev, gv)) = greater_sig {
                let cbs = q.take_pending_cbs_locked();
                if fence_ptr != 0 {
                    let f = unsafe { &*(fence_ptr as *const Fence) };
                    f.note_gpu_signal_emitted(gv);
                }
                q.dispatch_commit_and_signals_locked(cbs, vec![(ev, gv)]);
            }
            true
        })
        .unwrap_or(false)
    }

    pub(crate) fn detach_dropped_fence(q_addr: usize, ev_key: usize, fence_ptr: usize) {
        let _ = Self::with_live_queue(q_addr, |q| {
            let _g = q.submit.lock().unwrap();
            let mut ds = q.deferred_signals.lock().unwrap();
            for e in ds.iter_mut() {
                if e.ev_key == ev_key && e.fence_ptr == fence_ptr {
                    e.fence_ptr = 0;
                }
            }
        });
    }

    /// Drain all deferred `ID3D12CommandQueue::Signal` entries in enqueue order,
    /// updating per-fence state and returning `(event, value)` pairs ready to emit.
    /// Caller must hold `self.submit`.
    fn take_deferred_fence_signals_locked(&self) -> Vec<(Retained<MtlEvent>, u64)> {
        if !self.has_deferred_signals.load(Ordering::Acquire) {
            return Vec::new();
        }
        self.set_has_deferred_signals(false);
        let entries = {
            let mut ds = self.deferred_signals.lock().unwrap();
            std::mem::take(&mut *ds)
        };
        if entries.is_empty() {
            return Vec::new();
        }
        let me = self as *const Queue as usize;
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            if entry.fence_ptr != 0 {
                let f = unsafe { &*(entry.fence_ptr as *const Fence) };
                let _ = f.pending_sig_queue.compare_exchange(
                    me,
                    0,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                );
                f.pending_sig_value.store(0, Ordering::Release);
                f.poll_count.store(0, Ordering::Release);
                f.note_gpu_signal_emitted(entry.val);
            }
            out.push((entry.ev, entry.val));
        }
        out
    }

    /// Emit all deferred `ID3D12CommandQueue::Signal` events in enqueue order
    /// (fusing any pending CB commit + signals into one `CommitOp`).
    /// Caller must hold `self.submit`.
    fn flush_fence_signals_locked(&self) {
        if !self.has_deferred_signals.load(Ordering::Acquire) {
            return;
        }
        let sigs = self.take_deferred_fence_signals_locked();
        if sigs.is_empty() {
            return;
        }
        // Any buffered CBs submitted prior to these signals MUST commit before signaling.
        let cbs = self.take_pending_cbs_locked();
        self.dispatch_commit_and_signals_locked(cbs, sigs);
    }

    #[inline]
    fn ensure_registered_active(&self) {
        if !self.registered_active.swap(true, Ordering::AcqRel) {
            let addr = self as *const Queue as usize;
            let mut aq = active_queues().lock().unwrap();
            if !aq.contains(&addr) {
                aq.push(addr);
            }
        }
    }

    /// Emit `signalEvent_value(&self.timeline.ev, v)` if any committed command buffers
    /// or `PassLog`s are awaiting a timeline value, fusing pending CBs, deferred fence
    /// signals, and the timeline signal into a single `CommitOp`. Caller must hold
    /// `self.submit` and run [`Self::collect`] AFTER releasing `self.submit`.
    fn flush_timeline_locked(&self) -> u64 {
        let cbs = self.take_pending_cbs_locked();
        let mut sigs = self.take_deferred_fence_signals_locked();
        let mut logs = if self.pending_log_count.load(Ordering::Acquire) > 0 {
            let mut pl = self.pending_pass_logs.lock().unwrap();
            self.pending_log_count.store(0, Ordering::Release);
            std::mem::take(&mut *pl)
        } else {
            Vec::new()
        };
        if !logs.is_empty() {
            let now = super::passtiming::mach_now();
            for log in &mut logs {
                log.stamp_commit(now);
            }
        }
        let (v, was_unsignaled) = Self::unpack_timeline_state(self.timeline_state.load(Ordering::Acquire));
        if !was_unsignaled && logs.is_empty() && !self.has_unwitnessed_cpu_ts.load(Ordering::Acquire) {
            self.dispatch_commit_and_signals_locked(cbs, sigs);
            return v - 1;
        }
        self.timeline.note_gpu_signal_emitted(v);
        sigs.push((self.timeline.ev.clone(), v));
        self.dispatch_commit_and_signals_locked(cbs, sigs);
        self.timeline_state
            .store(Self::pack_timeline_state(v + 1, false), Ordering::Release);
        if !logs.is_empty() {
            self.timeline
                .on_completion_no_flush(v, Box::new(move || super::passtiming::resolve(logs)));
        }
        v
    }

    /// Commit closed command buffers in order and **always** advance and signal
    /// `self.timeline` eagerly (`v >= 1`). Used by `Swapchain` (`sq`), `PresentThread`
    /// (`pq`), offscreen/main present blits, and internal/test callers that synchronize
    /// directly on the returned timeline value.
    pub fn submit(&self, cbs: &[&MtlCommandBuffer]) -> u64 {
        self.submit_with_logs(cbs, Vec::new())
    }

    /// Submit a single internally encoded present whose entire resource set is
    /// known to be independent of placed heaps, preserving its allocator key so
    /// concurrent `CommandList::begin` calls never observe an unknown allocator.
    pub(super) fn submit_unplaced_present_with_alloc(
        &self,
        cb: &MtlCommandBuffer,
        alloc_key: usize,
    ) -> u64 {
        let keys = [alloc_key];
        self.try_submit_raw_with_allocs(&[cb], Some(&keys), Vec::new, RawSubmit::UnplacedPresent)
            .unwrap_or_else(|e| self.reject_submission(e))
    }

    pub(super) fn submit_with_alloc(&self, cb: &MtlCommandBuffer, alloc_key: usize) -> u64 {
        let keys = [alloc_key];
        self.try_submit_raw_with_allocs(&[cb], Some(&keys), Vec::new, RawSubmit::Immediate)
            .unwrap_or_else(|e| self.reject_submission(e))
    }

    /// Submit one closed runtime command list and eagerly signal its timeline value.
    pub fn submit_immediate_list(&self, list: &mut super::cmdlist::CommandList) -> u64 {
        self.try_submit_immediate_list(list).unwrap_or_else(|e| self.reject_submission(e))
    }

    /// Like [`Self::try_submit`] for an immediate list. Only consume its pass
    /// log and trace first uses once the entire recording passes admission.
    pub fn try_submit_immediate_list(&self, list: &mut super::cmdlist::CommandList) -> Result<u64, String> {
        let keys = [list.alloc_key()];
        let alloc_keys = (keys[0] != 0).then_some(keys.as_slice());
        if !list.has_pass_log() && !super::pipeline::lifecycle::track_submissions() {
            return self.try_submit_raw_with_allocs(&[&list.cb], alloc_keys, Vec::new, RawSubmit::Immediate);
        }
        let cb = list.cb.clone();
        self.try_submit_raw_with_allocs(
            &[&cb],
            alloc_keys,
            || {
                let mut log = list.take_pass_log();
                if let Some(p) = &mut log {
                    let wait = self.pending_wait.swap(0, Ordering::Relaxed);
                    p.submitted(super::passtiming::mach_now(), self.kind as u8, wait);
                }
                self.trace_list_submission(&cb, &mut list.first_uses, log.as_ref());
                log.into_iter().collect()
            },
            RawSubmit::Immediate,
        )
    }

    #[inline]
    fn trace_list_submission(
        &self,
        cb: &MtlCommandBuffer,
        uses: &mut PendingFirstUses,
        log: Option<&super::passtiming::PassLog>,
    ) {
        if super::pipeline::lifecycle::track_submissions() {
            // Standalone lifecycle tracing and exhausted counter heaps still get real ordinals.
            let (frame, ord) = log.map_or_else(
                super::passtiming::next_list_submission,
                super::passtiming::PassLog::submission,
            );
            uses.submitted(frame, self.kind as u8, ord);
            uses.recipes.admitted(cb, frame, self as *const _ as usize, self.kind, ord);
        }
    }

    #[inline]
    fn retire_mesh_icbs_for_ptrs(&self, cb_ptrs: &[usize]) {
        if !crate::mesh::has_active_mesh_icbs() {
            return;
        }
        for &ptr in cb_ptrs {
            if let Some(lease) = crate::mesh::retain_mesh_icbs_for_cb(ptr) {
                self.defer_release(Box::new(lease));
            }
        }
    }

    /// Commit closed command buffers in order and eagerly signal `self.timeline`,
    /// folding in any previously deferred `unsignaled` command buffers or `PassLog`s.
    pub fn submit_with_logs(&self, cbs: &[&MtlCommandBuffer], logs: Vec<super::passtiming::PassLog>) -> u64 {
        self.try_submit_raw(cbs, || logs, RawSubmit::Immediate).unwrap_or_else(|e| self.reject_submission(e))
    }

    /// Like [`Self::submit`], returning the native admission diagnostic before
    /// any command buffer in a rejected batch is committed.
    pub fn try_submit(&self, cbs: &[&MtlCommandBuffer]) -> Result<u64, String> {
        self.try_submit_raw(cbs, Vec::new, RawSubmit::Immediate)
    }

    /// Most recent unconsumed compatibility rejection or asynchronous native
    /// mip fault. Wait for the submitted timeline before checking execution.
    /// Fallible APIs still return admission failures directly to their caller.
    pub fn take_submission_error(&self) -> Option<String> {
        self.admission_error.lock().unwrap().take()
    }

    fn reject_submission(&self, error: String) -> u64 {
        log::error!(target: "d3d", "queue rejected entire submission: {error}");
        *self.admission_error.lock().unwrap() = Some(error);
        // Preserve eager timeline progress for callers that wait on the value.
        self.submit_with_logs_inner(&[], None, Vec::new(), false)
    }

    fn try_submit_raw(
        &self,
        cbs: &[&MtlCommandBuffer],
        logs: impl FnOnce() -> Vec<super::passtiming::PassLog>,
        kind: RawSubmit,
    ) -> Result<u64, String> {
        self.try_submit_raw_with_allocs(cbs, None, logs, kind)
    }

    fn try_submit_raw_with_allocs(
        &self,
        cbs: &[&MtlCommandBuffer],
        alloc_keys: Option<&[usize]>,
        logs: impl FnOnce() -> Vec<super::passtiming::PassLog>,
        kind: RawSubmit,
    ) -> Result<u64, String> {
        let (hold, gate) = super::native::admit_observed(
            cbs.iter().copied(), None::<fn(String)>, Some(&self.admission_error),
            matches!(kind, RawSubmit::UnplacedPresent) && cbs.len() == 1,
        )?;
        let logs = logs();
        let value = if let Some(gate) = gate.as_deref() {
            let gate = (gate, hold.as_ref().and_then(|h| h.depth_boundary()));
            if let Some((before, after)) = hold.as_ref().and_then(|h| h.depth_commands()) {
                let mut ordered = Vec::with_capacity(cbs.len() + 2);
                ordered.push(before);
                ordered.extend_from_slice(cbs);
                ordered.push(after);
                if let Some(ak) = alloc_keys {
                    let mut keys = Vec::with_capacity(cbs.len() + 2);
                    keys.push(PRIVATE_ALLOC_KEY);
                    for i in 0..cbs.len() {
                        keys.push(ak.get(i).copied().unwrap_or(0));
                    }
                    keys.push(PRIVATE_ALLOC_KEY);
                    self.submit_eager(&ordered, Some(&keys), logs, false, Some(gate))
                } else {
                    self.submit_eager(&ordered, None, logs, false, Some(gate))
                }
            } else {
                self.submit_eager(cbs, alloc_keys, logs, false, Some(gate))
            }
        } else if matches!(kind, RawSubmit::D3dLists) {
            self.submit_d3d_lists_inner(cbs, alloc_keys, logs, false)
        } else {
            self.submit_with_logs_inner(cbs, alloc_keys, logs, false)
        };
        if let Some(hold) = hold {
            hold.enqueued();
            self.defer_release(Box::new(hold));
        }
        Ok(value)
    }

    fn submit_with_logs_inner(
        &self,
        cbs: &[&MtlCommandBuffer],
        alloc_keys: Option<&[usize]>,
        logs: Vec<super::passtiming::PassLog>,
        cbs_has_ml: bool,
    ) -> u64 {
        self.submit_eager(cbs, alloc_keys, logs, cbs_has_ml, None)
    }

    fn submit_eager(
        &self,
        cbs: &[&MtlCommandBuffer],
        alloc_keys: Option<&[usize]>,
        mut logs: Vec<super::passtiming::PassLog>,
        cbs_has_ml: bool,
        native_gate: Option<(&Fence, Option<&MtlCommandBuffer>)>,
    ) -> u64 {
        self.ensure_registered_active();
        let cb_ptrs: Vec<usize> = if crate::mesh::has_active_mesh_icbs() {
            cbs.iter().map(|&cb| cb as *const MtlCommandBuffer as usize).collect()
        } else {
            Vec::new()
        };
        let v = {
            let _g = self.submit.lock().unwrap();
            if !cbs.is_empty() {
                // A guest fence marks the end of the preceding batch. A later commit
                // can block in Metal, including on a dependency of the fence consumer.
                self.flush_fence_signals_locked();
            }
            if self.pending_log_count.load(Ordering::Acquire) > 0 {
                let mut pl = self.pending_pass_logs.lock().unwrap();
                self.pending_log_count.store(0, Ordering::Release);
                if !pl.is_empty() {
                    pl.append(&mut logs);
                    logs = std::mem::take(&mut *pl);
                }
            }
            if !logs.is_empty() {
                let now = super::passtiming::mach_now();
                for log in &mut logs {
                    log.stamp_commit(now);
                }
            }
            let mut pending = self.take_pending_cbs_locked();
            let mut sigs = self.take_deferred_fence_signals_locked();
            let (v, _) = Self::unpack_timeline_state(self.timeline_state.load(Ordering::Acquire));
            let (event, value) = native_gate.map_or((&self.timeline.ev, v), |(g, _)| (&g.ev, 1));
            let batch_has_ml = pending.has_ml || cbs_has_ml;
            let has_cbs = !pending.is_empty() || !cbs.is_empty();
            if self.use_commit_worker_locked(batch_has_ml, has_cbs).is_some() {
                if !cbs.is_empty() {
                    pending.cbs.reserve(cbs.len());
                    for (idx, &cb) in cbs.iter().enumerate() {
                        let ak = alloc_keys.and_then(|ks| ks.get(idx).copied()).unwrap_or(0);
                        pending.cbs.push((cb.retain(), ak));
                    }
                    SUBMIT_EPOCH.fetch_add(1, Ordering::AcqRel);
                }
                pending.has_ml = batch_has_ml;
                self.timeline.note_gpu_signal_emitted(v);
                sigs.push((event.clone(), value));
                self.dispatch_commit_and_signals_locked(pending, sigs);
            } else {
                if !pending.is_empty() || !cbs.is_empty() {
                    let total = pending.cbs.len() + cbs.len();
                    let _sync_guard = SyncCommitGuard::enter(self, total);
                    let pending_vec = pending.into_vec();
                    if pending_vec.is_empty() {
                        self.commit_refs_with_cpu_ts_locked(cbs, batch_has_ml);
                        SUBMIT_EPOCH.fetch_add(1, Ordering::AcqRel);
                    } else if cbs.is_empty() {
                        let refs: Vec<&MtlCommandBuffer> = pending_vec.iter().map(|(c, _)| &**c).collect();
                        self.commit_refs_with_cpu_ts_locked(&refs, batch_has_ml);
                    } else {
                        let mut combined: Vec<&MtlCommandBuffer> =
                            Vec::with_capacity(pending_vec.len() + cbs.len());
                        combined.extend(pending_vec.iter().map(|(c, _)| &**c));
                        combined.extend_from_slice(cbs);
                        self.commit_refs_with_cpu_ts_locked(&combined, batch_has_ml);
                        SUBMIT_EPOCH.fetch_add(1, Ordering::AcqRel);
                    }
                }
                self.witness_cpu_ts_locked(&mut sigs, Some((event, value)));
                for (ev, sv) in sigs {
                    self.q.signalEvent_value(ProtocolObject::from_ref(&*ev), sv);
                }
                self.timeline.note_gpu_signal_emitted(v);
                self.q.signalEvent_value(ProtocolObject::from_ref(&**event), value);
            }
            if let Some((gate, boundary)) = native_gate {
                if let Some(cb) = boundary {
                    // A distinct commit isolates earlier physical feedback
                    // from the wait that acknowledges it. Preserve FIFO when
                    // the commit worker owns any preceding signals.
                    if let Some(cw) = self.use_commit_worker_locked(false, true) {
                        cw.enqueue_commit(vec![(cb.retain(), PRIVATE_ALLOC_KEY)], false);
                    } else {
                        commit_cbs(&self.temporal, &self.q, &[cb], self.kind, self.is_swapchain_internal, false);
                    }
                }
                // Keep this pair under the same submit lock, including when
                // the worker switches back to inline submission. Only the GPU
                // waits. A later guest fence cannot race ahead of diagnosis.
                self.dispatch_wait_locked(&gate.ev, 2);
                if let Some(cw) = self.use_commit_worker_locked(false, false) {
                    cw.enqueue_signal(self.timeline.ev.clone(), v);
                } else {
                    self.q.signalEvent_value(ProtocolObject::from_ref(&*self.timeline.ev), v);
                }
            }
            self.timeline_state
                .store(Self::pack_timeline_state(v + 1, false), Ordering::Release);
            if !logs.is_empty() {
                self.timeline
                    .on_completion_no_flush(v, Box::new(move || super::passtiming::resolve(logs)));
            }
            v
        };
        if !cb_ptrs.is_empty() {
            self.retire_mesh_icbs_for_ptrs(&cb_ptrs);
        }
        self.collect_async();
        v
    }

    /// Submit D3D12 `ExecuteCommandLists` command buffers. When `AW2_SUBMIT_COALESCE=1`
    /// is enabled on a `ListType::Direct` queue (`q0`), buffers adjacent command buffers
    /// into a single Metal `commit:count:` batch, skips per-call `signalEvent_value`
    /// timeline drains (`submit_nosig`), and batches `PassLog` callbacks until an ordering
    /// or demand boundary (`signal`, non-elided `wait`, `flush_timeline`, `Present`,
    /// `wait_idle`, `submit`, CB reuse, `MAX_COALESCED_CBS`, or 8 pending `PassLog`s).
    pub fn submit_d3d_lists(&self, cbs: &[&MtlCommandBuffer], logs: Vec<super::passtiming::PassLog>) -> u64 {
        self.try_submit_raw(cbs, || logs, RawSubmit::D3dLists).unwrap_or_else(|e| self.reject_submission(e))
    }

    fn submit_d3d_lists_inner(
        &self,
        cbs: &[&MtlCommandBuffer],
        alloc_keys: Option<&[usize]>,
        logs: Vec<super::passtiming::PassLog>,
        eager_flush: bool,
    ) -> u64 {
        let coalesce = self.kind == ListType::Direct
            && !self.is_swapchain_internal
            && self.opt_submit_coalesce.load(Ordering::Relaxed);
        if !coalesce {
            return self.submit_with_logs_inner(cbs, alloc_keys, logs, false);
        }
        self.ensure_registered_active();
        let cb_ptrs: Vec<usize> = if crate::mesh::has_active_mesh_icbs() {
            cbs.iter().map(|&cb| cb as *const MtlCommandBuffer as usize).collect()
        } else {
            Vec::new()
        };
        let out = {
            let _g = self.submit.lock().unwrap();
            if cbs.is_empty() && logs.is_empty() {
                super::encstats::inc(&super::encstats::c::submit_nosig);
                let (next, _) = Self::unpack_timeline_state(self.timeline_state.load(Ordering::Acquire));
                next - 1
            } else {
                if !cbs.is_empty() {
                    self.flush_fence_signals_locked();
                    // Flush first if any incoming CB is already buffered (re-execution of the
                    // same command buffer) or appending would exceed our batch cap.
                    if self.has_pending_cbs.load(Ordering::Acquire) {
                        let need_flush = {
                            let pc = self.pending_cbs.lock().unwrap();
                            pc.len() + cbs.len() > MAX_COALESCED_CBS
                                || cbs.iter().any(|&cb| {
                                    let ptr = cb as *const MtlCommandBuffer as usize;
                                    pc.iter().any(|(c, _)| Retained::as_ptr(c) as usize == ptr)
                                })
                        };
                        if need_flush {
                            self.flush_pending_cbs_locked();
                        }
                    }
                    let (had_existing, new_len) = {
                        let mut pc = self.pending_cbs.lock().unwrap();
                        let had = !pc.is_empty();
                        pc.reserve(cbs.len());
                        for (idx, &cb) in cbs.iter().enumerate() {
                            let ak = alloc_keys.and_then(|ks| ks.get(idx).copied()).unwrap_or(0);
                            pc.push((cb.retain(), ak));
                        }
                        self.has_pending_cbs.store(true, Ordering::Release);
                        (had, pc.len())
                    };
                    GLOBAL_PENDING_CBS.fetch_add(cbs.len(), Ordering::AcqRel);
                    if had_existing {
                        super::encstats::inc(&super::encstats::c::submit_coalesced);
                    }
                    SUBMIT_EPOCH.fetch_add(1, Ordering::AcqRel);
                    let (next, _) = Self::unpack_timeline_state(self.timeline_state.load(Ordering::Acquire));
                    self.timeline_state
                        .store(Self::pack_timeline_state(next, true), Ordering::Release);
                    if eager_flush || new_len >= MAX_COALESCED_CBS {
                        self.flush_pending_cbs_locked();
                    }
                }
                let total_logs = if !logs.is_empty() {
                    let mut pl = self.pending_pass_logs.lock().unwrap();
                    if !pl.is_empty() {
                        super::encstats::inc(&super::encstats::c::submit_coalesced);
                    }
                    pl.extend(logs);
                    let len = pl.len();
                    self.pending_log_count.store(len, Ordering::Release);
                    len
                } else {
                    self.pending_log_count.load(Ordering::Relaxed)
                };
                if total_logs >= 8 {
                    self.flush_timeline_locked()
                } else {
                    super::encstats::inc(&super::encstats::c::submit_nosig);
                    let (next, _) = Self::unpack_timeline_state(self.timeline_state.load(Ordering::Acquire));
                    next - 1
                }
            }
        };
        if !cb_ptrs.is_empty() {
            self.retire_mesh_icbs_for_ptrs(&cb_ptrs);
        }
        self.collect_async();
        out
    }

    /// Begin gathering closed [`CommandList`]s for submission so callers can drop
    /// per-list locks before calling [`Self::submit_prepared`].
    #[inline]
    pub fn begin_prepare(&self, t_ecl: u64) -> PreparedSubmit {
        PreparedSubmit {
            inline: [const { None }; PREPARED_INLINE_CAP],
            inline_len: 0,
            overflow: Vec::new(),
            pass_logs: Vec::new(),
            any_ml_work: false,
            t_ecl,
            coalesce: self.kind == ListType::Direct
                && self.opt_submit_coalesce.load(Ordering::Relaxed),
            pt_on: super::passtiming::enabled(),
            observations: Vec::new(),
        }
    }

    /// Extract the closed command buffer and pass-timing log from one [`CommandList`].
    #[inline]
    pub fn prepare_list(
        &self,
        batch: &mut PreparedSubmit,
        list: &mut super::cmdlist::CommandList,
        idx: usize,
    ) {
        if list.is_open() {
            log::error!(target: "d3d", "ExecuteCommandLists: list {idx} is still open (not Closed); skipped");
            return;
        }
        if list.kind != self.kind && self.kind != ListType::Direct {
            log::error!(target: "d3d", "ExecuteCommandLists: {:?} list on a {:?} queue", list.kind, self.kind);
        }
        if batch.coalesce && list.has_commands() && !list.has_gpu_work_recorded() {
            let _ = list.take_pass_log();
            super::encstats::inc(&super::encstats::c::submit_coalesced);
            return;
        }
        if batch.pt_on || super::pipeline::lifecycle::track_submissions() {
            let log = list.prepare_pass_log();
            // Keep the original candidates on the list for a repaired retry.
            let uses = list.has_commands().then(|| (batch.len(), list.first_uses.clone()));
            batch.observations.push(PreparedObservation { log, uses });
        }
        if list.has_commands() {
            batch.any_ml_work |= list.has_ml_work_recorded();
            batch.push_cb(list.cb.retain(), list.alloc_key());
        }
    }

    /// Submit a [`PreparedSubmit`] batch after all [`CommandList`] locks have been released.
    pub fn submit_prepared(&self, batch: PreparedSubmit) -> ExecuteResult {
        self.try_submit_prepared(batch).unwrap_or_else(|e| ExecuteResult {
            submitted_cbs: 0,
            timeline_value: self.reject_submission(e),
        })
    }

    /// Resolve all native descriptors at submission, including changes made
    /// since [`Self::prepare_list`]. No part of a rejected batch executes.
    pub fn try_submit_prepared(&self, batch: PreparedSubmit) -> Result<ExecuteResult, String> {
        self.try_submit_observed(batch, None::<fn(String)>)
    }

    /// Compatibility spelling. Also reports faults from guarded compute dispatches.
    pub fn try_submit_prepared_with_ray_fault(
        &self,
        batch: PreparedSubmit,
        on_fault: impl FnOnce(String) + Send + 'static,
    ) -> Result<ExecuteResult, String> {
        self.try_submit_prepared_with_native_fault(batch, on_fault)
    }

    /// As [`Self::try_submit_prepared`], with ordered native execution diagnostics.
    /// Rejection still returns synchronously and leaves the recording retryable.
    /// For rays and guarded compute, report the first GPU diagnostic in this batch
    /// before the queue timeline and subsequent signals can pass it. No callback
    /// runs on success. The callback runs on a dedicated event listener and must
    /// return promptly without panicking, taking queue locks or waiting on GPU work.
    pub fn try_submit_prepared_with_native_fault(
        &self,
        batch: PreparedSubmit,
        on_fault: impl FnOnce(String) + Send + 'static,
    ) -> Result<ExecuteResult, String> {
        self.try_submit_observed(batch, Some(on_fault))
    }

    fn try_submit_observed(
        &self,
        mut batch: PreparedSubmit,
        on_fault: Option<impl FnOnce(String) + Send + 'static>,
    ) -> Result<ExecuteResult, String> {
        let cbs = batch.inline[..batch.inline_len].iter().flatten().chain(&batch.overflow);
        let (hold, gate) = super::native::admit_observed(
            cbs.map(|(cb, _)| &**cb), on_fault, Some(&self.admission_error), false,
        )?;
        // Only an accepted batch may consume the pending wait, the frame's
        // list ordinals or a contributor's first use. Preserve list order
        // even if counter exhaustion left some lists without pass logs.
        let mut wait = None;
        for observation in batch.observations.drain(..) {
            let mut log = observation.log.and_then(|slot| slot.lock().unwrap().take());
            if let Some(p) = &mut log {
                let wait = *wait.get_or_insert_with(|| self.pending_wait.swap(0, Ordering::Relaxed));
                if batch.coalesce && observation.uses.is_some() {
                    p.submitted_deferred(batch.t_ecl, self.kind as u8, wait);
                } else {
                    p.submitted(batch.t_ecl, self.kind as u8, wait);
                }
            }
            if let Some((index, mut uses)) = observation.uses {
                let (cb, _) = if batch.overflow.is_empty() {
                    batch.inline[index].as_ref().expect("prepared inline buffer")
                } else {
                    &batch.overflow[index]
                };
                self.trace_list_submission(cb, &mut uses, log.as_ref());
            }
            if let Some(p) = log {
                batch.pass_logs.push(p);
            }
        }
        let gate = gate.as_deref().map(|g| (g, hold.as_ref().and_then(|h| h.depth_boundary())));
        let result = if let Some((before, after)) = hold.as_ref().and_then(|h| h.depth_commands()) {
            // Keep private encoders inside the single ordered submission,
            // including when the worker commits a temporal split.
            let submitted_cbs = batch.len();
            let mut refs = Vec::with_capacity(submitted_cbs + 2);
            let mut keys = Vec::with_capacity(submitted_cbs + 2);
            refs.push(before);
            keys.push(PRIVATE_ALLOC_KEY);
            for (cb, ak) in batch.inline[..batch.inline_len].iter().flatten().chain(&batch.overflow) {
                refs.push(&**cb);
                keys.push(*ak);
            }
            refs.push(after);
            keys.push(PRIVATE_ALLOC_KEY);
            let timeline_value = self.submit_eager(&refs, Some(&keys), batch.pass_logs, batch.any_ml_work, gate);
            ExecuteResult { submitted_cbs, timeline_value }
        } else {
            self.submit_prepared_inner(batch, gate)
        };
        if let Some(hold) = hold {
            hold.enqueued();
            // last_submitted includes pending coalesced and asynchronous work.
            self.defer_release(Box::new(hold));
        }
        Ok(result)
    }

    fn submit_prepared_inner(&self, mut batch: PreparedSubmit, native_gate: Option<(&Fence, Option<&MtlCommandBuffer>)>) -> ExecuteResult {
        let submitted_cbs = batch.len();
        let coalesce = self.kind == ListType::Direct
            && !self.is_swapchain_internal
            && self.opt_submit_coalesce.load(Ordering::Relaxed);
        if !coalesce || native_gate.is_some() {
            let timeline_value = if !batch.overflow.is_empty() {
                let refs: Vec<&MtlCommandBuffer> =
                    batch.overflow.iter().map(|(c, _)| &**c).collect();
                let keys: Vec<usize> = batch.overflow.iter().map(|(_, ak)| *ak).collect();
                self.submit_eager(&refs, Some(&keys), batch.pass_logs, batch.any_ml_work, native_gate)
            } else {
                let mut stack: [std::mem::MaybeUninit<&MtlCommandBuffer>; PREPARED_INLINE_CAP] =
                    [const { std::mem::MaybeUninit::uninit() }; PREPARED_INLINE_CAP];
                let mut keys = [0usize; PREPARED_INLINE_CAP];
                for ((dst, key), slot) in stack
                    .iter_mut()
                    .zip(keys.iter_mut())
                    .zip(batch.inline[..batch.inline_len].iter())
                {
                    let (cb, ak) = slot.as_ref().unwrap();
                    dst.write(&**cb);
                    *key = *ak;
                }
                let refs = unsafe {
                    std::slice::from_raw_parts(
                        stack.as_ptr() as *const &MtlCommandBuffer,
                        batch.inline_len,
                    )
                };
                self.submit_eager(
                    refs,
                    Some(&keys[..batch.inline_len]),
                    batch.pass_logs,
                    batch.any_ml_work,
                    native_gate,
                )
            };
            return ExecuteResult { submitted_cbs, timeline_value };
        }
        self.ensure_registered_active();
        let cb_ptrs: Vec<usize> = if crate::mesh::has_active_mesh_icbs() && submitted_cbs > 0 {
            if !batch.overflow.is_empty() {
                batch.overflow.iter().map(|(c, _)| Retained::as_ptr(c) as usize).collect()
            } else {
                batch.inline[..batch.inline_len]
                    .iter()
                    .filter_map(|s| s.as_ref().map(|(c, _)| Retained::as_ptr(c) as usize))
                    .collect()
            }
        } else {
            Vec::new()
        };
        let out = {
            let _g = self.submit.lock().unwrap();
            if submitted_cbs == 0 && batch.pass_logs.is_empty() {
                super::encstats::inc(&super::encstats::c::submit_nosig);
                let (next, _) = Self::unpack_timeline_state(self.timeline_state.load(Ordering::Acquire));
                next - 1
            } else {
                if submitted_cbs > 0 {
                    self.flush_fence_signals_locked();
                    if self.has_pending_cbs.load(Ordering::Acquire) {
                        let need_flush = (batch.any_ml_work
                            && !self.pending_has_ml.load(Ordering::Acquire))
                            || {
                            let pc = self.pending_cbs.lock().unwrap();
                            pc.len() + submitted_cbs > MAX_COALESCED_CBS
                                || if !batch.overflow.is_empty() {
                                    batch.overflow.iter().any(|(cb, _)| {
                                        let ptr = Retained::as_ptr(cb) as usize;
                                        pc.iter().any(|(c, _)| Retained::as_ptr(c) as usize == ptr)
                                    })
                                } else {
                                    batch.inline[..batch.inline_len].iter().any(|slot| {
                                        let ptr = Retained::as_ptr(&slot.as_ref().unwrap().0) as usize;
                                        pc.iter().any(|(c, _)| Retained::as_ptr(c) as usize == ptr)
                                    })
                                }
                        };
                        if need_flush {
                            self.flush_pending_cbs_locked();
                        }
                    }
                    let (had_existing, new_len) = {
                        let mut pc = self.pending_cbs.lock().unwrap();
                        let had = !pc.is_empty();
                        pc.reserve(submitted_cbs);
                        if !batch.overflow.is_empty() {
                            pc.append(&mut batch.overflow);
                        } else {
                            for slot in &mut batch.inline[..batch.inline_len] {
                                if let Some(item) = slot.take() {
                                    pc.push(item);
                                }
                            }
                        }
                        if batch.any_ml_work {
                            self.pending_has_ml.store(true, Ordering::Release);
                        }
                        self.has_pending_cbs.store(true, Ordering::Release);
                        (had, pc.len())
                    };
                    GLOBAL_PENDING_CBS.fetch_add(submitted_cbs, Ordering::AcqRel);
                    if had_existing {
                        super::encstats::inc(&super::encstats::c::submit_coalesced);
                    }
                    SUBMIT_EPOCH.fetch_add(1, Ordering::AcqRel);
                    let (next, _) = Self::unpack_timeline_state(self.timeline_state.load(Ordering::Acquire));
                    self.timeline_state
                        .store(Self::pack_timeline_state(next, true), Ordering::Release);
                    let total_logs = if !batch.pass_logs.is_empty() {
                        let mut pl = self.pending_pass_logs.lock().unwrap();
                        if !pl.is_empty() {
                            super::encstats::inc(&super::encstats::c::submit_coalesced);
                        }
                        pl.extend(batch.pass_logs);
                        let len = pl.len();
                        self.pending_log_count.store(len, Ordering::Release);
                        len
                    } else {
                        self.pending_log_count.load(Ordering::Relaxed)
                    };
                    if total_logs >= 8 {
                        self.flush_timeline_locked()
                    } else {
                        if batch.any_ml_work || new_len >= MAX_COALESCED_CBS {
                            self.flush_pending_cbs_locked();
                        }
                        super::encstats::inc(&super::encstats::c::submit_nosig);
                        let (next, _) = Self::unpack_timeline_state(self.timeline_state.load(Ordering::Acquire));
                        next - 1
                    }
                } else {
                    let total_logs = if !batch.pass_logs.is_empty() {
                        let mut pl = self.pending_pass_logs.lock().unwrap();
                        if !pl.is_empty() {
                            super::encstats::inc(&super::encstats::c::submit_coalesced);
                        }
                        pl.extend(batch.pass_logs);
                        let len = pl.len();
                        self.pending_log_count.store(len, Ordering::Release);
                        len
                    } else {
                        self.pending_log_count.load(Ordering::Relaxed)
                    };
                    if total_logs >= 8 {
                        self.flush_timeline_locked()
                    } else {
                        super::encstats::inc(&super::encstats::c::submit_nosig);
                        let (next, _) = Self::unpack_timeline_state(self.timeline_state.load(Ordering::Acquire));
                        next - 1
                    }
                }
            }
        };
        if !cb_ptrs.is_empty() {
            self.retire_mesh_icbs_for_ptrs(&cb_ptrs);
        }
        self.collect_async();
        ExecuteResult { submitted_cbs, timeline_value: out }
    }

    /// Submit closed D3D12 command lists, handling submit coalescing, pass-timing
    /// log collection, and `MTL4CommandBuffer` submission inside `d3d12-metal`.
    pub fn execute_command_lists(&self, lists: &mut [&mut super::cmdlist::CommandList]) -> ExecuteResult {
        self.execute_command_lists_at(lists, capture_submit_timestamp())
    }

    /// As [`Self::execute_command_lists`], returning admission errors directly.
    pub fn try_execute_command_lists(
        &self,
        lists: &mut [&mut super::cmdlist::CommandList],
    ) -> Result<ExecuteResult, String> {
        let mut batch = self.begin_prepare(capture_submit_timestamp());
        for (i, list) in lists.iter_mut().enumerate() {
            self.prepare_list(&mut batch, list, i);
        }
        self.try_submit_prepared(batch)
    }

    /// Same as [`Self::execute_command_lists`], using a caller-captured `t_ecl`
    /// timestamp from [`capture_submit_timestamp`] (for async command-stream threads).
    pub fn execute_command_lists_at(
        &self,
        lists: &mut [&mut super::cmdlist::CommandList],
        t_ecl: u64,
    ) -> ExecuteResult {
        let mut batch = self.begin_prepare(t_ecl);
        for (i, list) in lists.iter_mut().enumerate() {
            self.prepare_list(&mut batch, list, i);
        }
        self.submit_prepared(batch)
    }

    /// Value the timeline will reach once everything submitted so far is done.
    ///
    /// Lock-free and non-flushing: when a coalesced batch is pending without a
    /// timeline signal yet (`unsignaled == true`), returns the upcoming signal
    /// value (`next`) so [`Self::defer_release`] keeps retired objects alive until
    /// that coalesced batch completes on GPU without defeating `AW2_SUBMIT_COALESCE`.
    /// Callers that wait on `self.timeline` (`wait_idle`, cross-queue `Swapchain`
    /// sync) MUST call [`Self::flush_timeline`] so the GPU signal is emitted.
    #[inline]
    pub fn last_submitted(&self) -> u64 {
        let (next, unsignaled) = Self::unpack_timeline_state(self.timeline_state.load(Ordering::Acquire));
        if unsignaled {
            next
        } else {
            next - 1
        }
    }

    /// Flush any pending coalesced command buffers, pass logs, or deferred fence
    /// signals onto `self.q` and return the timeline value guaranteed to be
    /// signaled once all submitted work completes on GPU.
    pub fn flush_timeline(&self) -> u64 {
        if self.has_pending_cbs.load(Ordering::Acquire)
            || self.is_unsignaled()
            || self.pending_log_count.load(Ordering::Acquire) > 0
            || self.has_deferred_signals.load(Ordering::Acquire)
            || self.has_unwitnessed_cpu_ts.load(Ordering::Acquire)
        {
            let v = {
                let _g = self.submit.lock().unwrap();
                self.flush_timeline_locked()
            };
            self.collect_async();
            return v;
        }
        let (next, _) = Self::unpack_timeline_state(self.timeline_state.load(Ordering::Acquire));
        next - 1
    }

    pub fn signal(&self, f: &Fence, v: u64) {
        use std::sync::atomic::Ordering as O;
        self.ensure_registered_active();
        let me = self as *const Queue as usize;
        // If `f` had a deferred signal on a DIFFERENT queue, flush that queue BEFORE
        // acquiring `self.submit` so cross-queue signals remain strictly ordered.
        let prev_pending_q = f.pending_sig_queue.load(O::Acquire);
        if prev_pending_q != 0 && prev_pending_q != me {
            Self::flush_fence_signals_by_addr(prev_pending_q);
        }
        let _g = self.submit.lock().unwrap();
        if self.kind != ListType::Direct && self.pending_log_count.load(O::Relaxed) > 0 {
            let _ = self.flush_timeline_locked();
        }
        if f.sig_queue.swap(me, O::AcqRel) != me {
            f.sig_value.store(v, O::Release);
        } else {
            f.sig_value.fetch_max(v, O::AcqRel);
        }
        let has_unmet_wait = {
            let wt = f.wait_target.load(O::SeqCst);
            wt != 0 && f.emitted_sig_value() < wt
        };
        if self.kind == ListType::Direct
            && !self.is_swapchain_internal
            && self.opt_fence_signal_coalesce.load(O::Relaxed)
            && !has_unmet_wait
        {
            let ev_key = f.ev_key();
            let f_ptr = f as *const Fence as usize;
            let now_ns = now_uptime_ns();
            let mut ds = self.deferred_signals.lock().unwrap();
            if let Some(existing) = ds.iter_mut().find(|e| e.ev_key == ev_key) {
                existing.val = existing.val.max(v);
                existing.fence_ptr = f_ptr;
                super::encstats::inc(&super::encstats::c::fence_sig_coalesced);
                let max_v = existing.val;
                drop(ds);
                f.pending_sig_value.store(max_v, O::Release);
                f.pending_sig_queue.store(me, O::SeqCst);
            } else {
                ds.push(DeferredFenceSig {
                    ev_key,
                    ev: f.ev.clone(),
                    fence_ptr: f_ptr,
                    val: v,
                });
                self.set_has_deferred_signals(true);
                drop(ds);
                f.pending_sig_ns.store(now_ns, O::Release);
                f.poll_count.store(0, O::Release);
                f.pending_sig_value.store(v, O::Release);
                f.pending_sig_queue.store(me, O::SeqCst);
            }
            // Dekker `SeqCst` handshake with `Queue::wait_with`, `Fence::wait_cpu`,
            // and `Fence::on_completion`: if a concurrent GPU or CPU waiter
            // published `wait_target` while we were deferring, flush immediately so
            // it can never deadlock even with `AW2_D3D_CS=0`.
            let wt_after = f.wait_target.load(O::SeqCst);
            if wt_after != 0 && f.emitted_sig_value() < wt_after {
                self.flush_fence_signals_locked();
            }
            return;
        }
        let cbs = self.take_pending_cbs_locked();
        let mut sigs = self.take_deferred_fence_signals_locked();
        f.note_gpu_signal_emitted(v);
        sigs.push((f.ev.clone(), v));
        self.dispatch_commit_and_signals_locked(cbs, sigs);
    }

    /// `ID3D12CommandQueue::Wait`. A wait on a value this queue itself
    /// already signalled is dropped: work after it starts in a later command
    /// list, whose first encoder waits for all earlier work on the queue
    /// (the list-start full queue barrier, `FullWhy::ListStart`), which is
    /// what the event round trip enforced. Removing that barrier requires
    /// restoring the wait.
    pub fn wait(&self, f: &Fence, v: u64) {
        self.wait_with(f, v, super::cmdlist::opt_list_barrier_tight_env());
    }

    pub(crate) fn wait_with(&self, f: &Fence, v: u64, list_barrier_tight: bool) {
        use std::sync::atomic::Ordering as O;
        let me = self as *const Queue as usize;
        let same_q_elided = !list_barrier_tight
            && f.sig_queue.load(O::Acquire) == me
            && f.sig_value.load(O::Acquire) >= v;
        if !same_q_elided && f.completed_raw() < v {
            // Publish the pending GPU wait before reading `pending_sig_queue`
            // (Dekker `SeqCst` handshake with `Queue::signal`) so a producer
            // signaling `f` concurrently or later flushes eagerly instead of
            // deferring behind this wait (including when `AW2_D3D_CS=0`).
            f.wait_target.fetch_max(v, O::SeqCst);
        }
        // Cross-queue wait (or `AW2_LIST_BARRIER_TIGHT=1` same-queue event wait):
        // flush `sig_q`'s deferred fence signals BEFORE acquiring `self.submit` so we
        // never lock `sig_q.submit` inside `self.submit` and `f.ev` is guaranteed to be
        // signaled on `sig_q` prior to `self.q.waitForEvent_value(&f.ev, v)`.
        let pending_q = f.pending_sig_queue.load(O::SeqCst);
        if pending_q != 0
            && (pending_q != me || list_barrier_tight)
            && f.pending_sig_value.load(O::Acquire) >= v
            && f.completed_raw() < v
        {
            Self::flush_fence_signals_by_addr(pending_q);
        }
        let _g = self.submit.lock().unwrap();
        if !list_barrier_tight
            && f.sig_queue.load(O::Acquire) == me
            && f.sig_value.load(O::Acquire) >= v
        {
            super::encstats::inc(&super::encstats::c::qw_elided);
            return;
        }
        super::encstats::inc(&super::encstats::c::qw_event);
        let kind = if f.completed_raw() >= v {
            1
        } else if f.sig_queue.load(O::Acquire) != 0 {
            2
        } else {
            3
        };
        self.flush_pending_cbs_locked();
        self.flush_fence_signals_locked();
        self.pending_wait.fetch_max(kind, O::Relaxed);
        self.dispatch_wait_locked(&f.ev, v);
    }

    /// Park `obj` until all work submitted so far has completed, or return `Some(obj)`
    /// if the queue has already reached `last_submitted()` so callers holding outer
    /// locks (like `active_queues`) can drop `obj` outside those locks.
    fn defer_release_or_return(&self, obj: Deferred) -> Option<Deferred> {
        let v = self.last_submitted();
        if self.timeline.completed_raw() >= v {
            return Some(obj);
        }
        let mut d = self.deferred.lock().unwrap();
        d.push((v, obj));
        self.has_deferred.store(true, Ordering::Release);
        None
    }

    /// Keep `obj` alive until all work submitted so far has completed.
    pub fn defer_release(&self, obj: Deferred) {
        drop(self.defer_release_or_return(obj));
    }

    /// Move deferred objects whose submissions have completed into `out` (dropping outside locks).
    fn drain_completed_into(&self, out: &mut Vec<Deferred>) {
        if !self.has_deferred.load(Ordering::Acquire) {
            return;
        }
        let done = self.timeline.completed_raw();
        let mut d = self.deferred.lock().unwrap();
        if d.is_empty() {
            self.has_deferred.store(false, Ordering::Release);
            return;
        }
        if d.iter().any(|(v, _)| *v <= done) {
            let prev = std::mem::take(&mut *d);
            for (v, obj) in prev {
                if v <= done {
                    out.push(obj);
                } else {
                    d.push((v, obj));
                }
            }
            if d.is_empty() {
                self.has_deferred.store(false, Ordering::Release);
            }
        }
    }

    /// Drop deferred objects whose submissions have completed synchronously on the
    /// calling thread (used by `wait_idle`, iOS Jetsam reclamation, and tests).
    pub fn collect(&self) {
        if !self.has_deferred.load(Ordering::Acquire) {
            return;
        }
        let mut expired = Vec::new();
        self.drain_completed_into(&mut expired);
        drop(expired);
    }

    /// Reap completed deferred objects asynchronously on a background utility thread
    /// so Metal resource/heap deallocation never stalls `d3d12-metal-cs`.
    pub fn collect_async(&self) {
        if !self.has_deferred.load(Ordering::Acquire) {
            return;
        }
        let mut expired = Vec::new();
        self.drain_completed_into(&mut expired);
        if !expired.is_empty() {
            reap_deferred_async(expired);
        }
    }

    /// Block until the queue is idle.
    pub fn wait_idle(&self) {
        let v = self.flush_timeline();
        self.timeline.wait_cpu(v, u64::MAX);
        self.collect();
        if let Some(d) = super::device() {
            d.commit_residency();
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        let addr = self as *const Queue as usize;
        active_queues().lock().unwrap().retain(|&p| p != addr);
        if self.has_pending_cbs.load(Ordering::Acquire)
            || self.is_unsignaled()
            || self.pending_log_count.load(Ordering::Acquire) > 0
            || self.has_deferred_signals.load(Ordering::Acquire)
            || self.has_unwitnessed_cpu_ts.load(Ordering::Acquire)
        {
            let _g = self.submit.lock().unwrap();
            let _ = self.flush_timeline_locked();
        }
        if let Some(cw) = &self.commit_worker {
            cw.shutdown_and_join();
        }
        // Ensure any GPU work using deferred resources has completed before
        // `self.deferred` drops (even if no submit or `wait_idle` followed a
        // coalesced `submit_d3d_lists` + `defer_release`).
        let max_v = self
            .deferred
            .get_mut()
            .unwrap()
            .iter()
            .map(|(v, _)| *v)
            .max()
            .unwrap_or(0);
        if max_v > 0 && self.timeline.completed() < max_v {
            self.timeline.wait_cpu(max_v, u64::MAX);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_signal_reaches_gpu_while_a_later_commit_is_held() {
        use super::super::cmdlist::{CommandAllocator, CommandList};

        if super::super::device().is_none() {
            return;
        }
        let q = Queue::new_with_async_modes(ListType::Direct, "signal ordering", false, true).unwrap();
        q.set_fence_signal_coalesce(true);
        let fence = Fence::new(0).unwrap();
        let allocator = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&allocator).unwrap();
        list.close().unwrap();

        q.signal(&fence, 1);
        let worker = q.commit_worker.as_ref().unwrap();
        worker.test_arm_hold();
        q.submit_with_logs_inner(&[&list.cb], None, Vec::new(), true);
        worker.test_wait_held();
        // Observe the event directly so a guest wait cannot flush the queue for us.
        let signaled = fence.ev.waitUntilSignaledValue_timeoutMS(1, 1000);
        worker.test_release_hold();
        q.wait_idle();
        assert!(signaled, "work submitted after Signal held the earlier fence");
    }

    #[test]
    fn list_barrier_tight_restores_same_queue_fence_wait_events() {
        if super::super::device().is_none() {
            return;
        }
        let q = Queue::new(ListType::Direct, "g32 same-queue wait test").unwrap();
        let f = Fence::new(0).unwrap();
        q.signal(&f, 7);

        let elided0 = super::super::encstats::c::qw_elided.load(Ordering::Relaxed);
        let event0 = super::super::encstats::c::qw_event.load(Ordering::Relaxed);

        // Legacy list-start barrier mode elides same-queue waits already signaled.
        q.wait_with(&f, 7, false);
        assert!(super::super::encstats::c::qw_elided.load(Ordering::Relaxed) > elided0);
        assert_eq!(super::super::encstats::c::qw_event.load(Ordering::Relaxed), event0);

        // `AW2_LIST_BARRIER_TIGHT=1` must NOT elide same-queue fence waits because
        // `FullWhy::ListStart` (`All -> All`) is replaced by stage-masked sync.
        q.wait_with(&f, 7, true);
        assert!(super::super::encstats::c::qw_event.load(Ordering::Relaxed) > event0);
        q.submit(&[]);
        q.wait_idle();
        f.wait_cpu(7, u64::MAX);
        assert_eq!(f.completed(), 7);
    }

    #[test]
    fn submit_coalesce_batches_signals_and_pass_logs_until_demand_on_gpu() {
        use super::super::cmdlist::{Barrier, CommandAllocator, CommandList};
        use super::super::passtiming::PassLog;
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};
        use std::sync::Arc;

        if super::super::device().is_none() {
            return;
        }
        let _stats_guard = super::super::encstats::test_lock();
        let make_buf = |ty: u32| {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let hp = HeapProperties { Type: ty, ..Default::default() };
            Resource::new_committed(&d, &hp, MTLTextureUsage::empty(), "g34 queue test buf").unwrap()
        };

        let q = Queue::new(ListType::Direct, "g34 submit coalesce test").unwrap();
        q.set_submit_coalesce(true);

        let a_empty = CommandAllocator::new(ListType::Direct).unwrap();
        let a0 = CommandAllocator::new(ListType::Direct).unwrap();
        let a1 = CommandAllocator::new(ListType::Direct).unwrap();
        let a2 = CommandAllocator::new(ListType::Direct).unwrap();

        let mut l_empty = CommandList::new(ListType::Direct).unwrap();
        let mut l0 = CommandList::new(ListType::Direct).unwrap();
        let mut l1 = CommandList::new(ListType::Direct).unwrap();
        let mut l2 = CommandList::new(ListType::Direct).unwrap();

        let up = make_buf(heap_type::UPLOAD);
        let mid0 = make_buf(heap_type::DEFAULT);
        let mid1 = make_buf(heap_type::DEFAULT);
        let rb = make_buf(heap_type::READBACK);
        unsafe {
            *(up.buffer().unwrap().contents().as_ptr() as *mut u32) = 0xcafe_d00d;
        }

        // 1) Zero-GPU-work command list (`L0`–`L2` barrier/state-only lists) MUST report
        // `!has_gpu_work_recorded()` and elide submission when `PORT_EMPTY_ENC_ELIDE` is ON.
        l_empty.begin(&a_empty).unwrap();
        l_empty.barrier_list(&[Barrier::Uav(0)]);
        l_empty.close().unwrap();
        assert_eq!(l_empty.has_commands(), !l_empty.opts.opt_empty_enc_elide);
        assert!(!l_empty.has_gpu_work_recorded());

        // 2) Record 3 real-GPU dependent Blit submissions (`up -> mid0 -> mid1 -> rb`).
        l0.begin(&a0).unwrap();
        l0.copy_buffer(&mid0, 0, &up, 0, 16).unwrap();
        l0.close().unwrap();
        assert!(l0.has_gpu_work_recorded());

        l1.begin(&a1).unwrap();
        l1.barrier_list(&[Barrier::Transition(&mid0 as *const Resource as usize, 0x400, 0x800)]);
        l1.copy_buffer(&mid1, 0, &mid0, 0, 16).unwrap();
        l1.close().unwrap();
        assert!(l1.has_gpu_work_recorded());

        l2.begin(&a2).unwrap();
        l2.barrier_list(&[Barrier::Transition(&mid1 as *const Resource as usize, 0x400, 0x800)]);
        l2.copy_buffer(&rb, 0, &mid1, 0, 16).unwrap();
        l2.close().unwrap();
        assert!(l2.has_gpu_work_recorded());

        let nosig0 = super::super::encstats::c::submit_nosig.load(Ordering::Relaxed);
        let coal0 = super::super::encstats::c::submit_coalesced.load(Ordering::Relaxed);

        let log_vec = || PassLog::acquire().into_iter().collect::<Vec<_>>();
        let logs0 = log_vec();
        let logs1 = log_vec();
        let logs2 = log_vec();
        let had_logs = !logs0.is_empty() && !logs1.is_empty() && !logs2.is_empty();

        // Empty D3D submission + 3 real-GPU D3D submissions MUST NOT emit `signalEvent_value` yet!
        assert_eq!(q.submit_d3d_lists(&[], Vec::new()), 0);
        assert_eq!(q.submit_d3d_lists(&[&l0.cb], logs0), 0);
        assert_eq!(q.submit_d3d_lists(&[&l1.cb], logs1), 0);
        assert_eq!(q.submit_d3d_lists(&[&l2.cb], logs2), 0);

        let (next_val, unsig) = Queue::unpack_timeline_state(q.timeline_state.load(Ordering::Acquire));
        assert_eq!(
            next_val,
            1,
            "lazy timeline coalescing must emit 0 timeline signals during burst submit"
        );
        assert!(unsig);
        assert!(super::super::encstats::c::submit_nosig.load(Ordering::Relaxed) >= nosig0 + 4);
        if had_logs {
            assert_eq!(q.pending_log_count.load(Ordering::Acquire), 3);
            assert!(super::super::encstats::c::submit_coalesced.load(Ordering::Relaxed) >= coal0 + 2);
        }

        // `defer_release` / `last_submitted` MUST NOT flush the coalesced batch:
        // it parks the deferred object on the upcoming coalesced signal value (`1`)
        // while keeping `unsignaled == true` and 0 timeline signals emitted.
        struct DropTracker(Arc<AtomicBool>);
        impl Drop for DropTracker {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        assert_eq!(q.last_submitted(), 1, "last_submitted must return upcoming coalesced signal value without flushing");
        q.defer_release(Box::new(DropTracker(dropped.clone())));
        let (next_after_defer, unsig_after_defer) =
            Queue::unpack_timeline_state(q.timeline_state.load(Ordering::Acquire));
        assert_eq!(next_after_defer, 1, "defer_release must not force an immediate timeline flush");
        assert!(unsig_after_defer, "coalesced batch must stay unsignaled after defer_release");
        assert!(!dropped.load(Ordering::Acquire), "deferred object must remain live until coalesced batch completes");
        if had_logs {
            assert_eq!(q.pending_log_count.load(Ordering::Acquire), 3);
        }

        // Demand (`flush_timeline` / `wait_idle`) flushes ALL 3 submissions onto a SINGLE timeline signal (`v == 1`).
        assert_eq!(q.flush_timeline(), 1);
        let (next_after_flush, unsig_after_flush) =
            Queue::unpack_timeline_state(q.timeline_state.load(Ordering::Acquire));
        assert_eq!(next_after_flush, 2, "flush must advance timeline by exactly 1 tick");
        assert!(!unsig_after_flush);
        assert_eq!(q.pending_log_count.load(Ordering::Acquire), 0);

        q.wait_idle();
        assert_eq!(q.timeline.completed(), 1);
        assert!(dropped.load(Ordering::Acquire));
        let word = unsafe { *(rb.buffer().unwrap().contents().as_ptr() as *const u32) };
        assert_eq!(word, 0xcafe_d00d);

        // Direct `Queue::submit` (used by `sq`/`pq`/internal callers) MUST ALWAYS signal eagerly (`v >= 1`),
        // even when `opt_submit_coalesce` is active on a `ListType::Direct` queue!
        assert_eq!(q.submit(&[]), 2);
        q.timeline.wait_cpu(2, u64::MAX);
        assert_eq!(q.timeline.completed(), 2);

        // Verify `Queue::drop` flushes an unsignaled coalesced batch and waits for GPU completion
        // before dropping deferred resources even when no further submit or `wait_idle` happens.
        let dropped_on_drop = Arc::new(AtomicBool::new(false));
        {
            let q_drop = Queue::new(ListType::Direct, "g35 drop flush test").unwrap();
            q_drop.set_submit_coalesce(true);
            let a_d = CommandAllocator::new(ListType::Direct).unwrap();
            let mut l_d = CommandList::new(ListType::Direct).unwrap();
            l_d.begin(&a_d).unwrap();
            l_d.copy_buffer(&rb, 0, &up, 0, 16).unwrap();
            l_d.close().unwrap();
            assert_eq!(q_drop.submit_d3d_lists(&[&l_d.cb], Vec::new()), 0);
            assert!(q_drop.is_unsignaled());
            q_drop.defer_release(Box::new(DropTracker(dropped_on_drop.clone())));
            assert!(q_drop.is_unsignaled());
            assert!(!dropped_on_drop.load(Ordering::Acquire));
        }
        assert!(dropped_on_drop.load(Ordering::Acquire), "Queue::drop must flush & wait before releasing deferred items");
    }

    #[test]
    fn fence_signal_coalesce_batches_q0_signals_flushes_cross_queue_cpu_and_spin_polls_on_gpu() {
        use super::super::cmdlist::{Barrier, CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        if super::super::device().is_none() {
            return;
        }
        if std::env::var_os("PORT_FENCE_SIGNAL_COALESCE").is_none()
            && std::env::var_os("AW2_FENCE_SIGNAL_COALESCE").is_none()
        {
            assert!(fence_signal_coalesce(), "PORT_FENCE_SIGNAL_COALESCE must default ON");
        }
        let _stats_guard = super::super::encstats::test_lock();
        let make_buf = |ty: u32| {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let hp = HeapProperties { Type: ty, ..Default::default() };
            Resource::new_committed(&d, &hp, MTLTextureUsage::empty(), "g37 fence coalesce buf").unwrap()
        };

        let q0 = Queue::new(ListType::Direct, "D3D12 Direct queue").unwrap();
        q0.set_submit_coalesce(true);
        q0.set_fence_signal_coalesce(true);

        // Internal swapchain queues MUST reject fence signal coalescing even if requested!
        let sq = Queue::new(ListType::Direct, "swapchain staging").unwrap();
        sq.set_fence_signal_coalesce(true);
        assert!(!sq.opt_fence_signal_coalesce.load(Ordering::Acquire));

        let q_copy = Queue::new(ListType::Copy, "D3D12 Copy queue").unwrap();

        let up = make_buf(heap_type::UPLOAD);
        let mid0 = make_buf(heap_type::DEFAULT);
        let mid1 = make_buf(heap_type::DEFAULT);
        let rb_copy = make_buf(heap_type::READBACK);
        let rb_spin = make_buf(heap_type::READBACK);
        unsafe {
            *(up.buffer().unwrap().contents().as_ptr() as *mut u32) = 0xfeed_c0de;
        }

        let a0 = CommandAllocator::new(ListType::Direct).unwrap();
        let a1 = CommandAllocator::new(ListType::Direct).unwrap();
        let a2 = CommandAllocator::new(ListType::Direct).unwrap();
        let a3 = CommandAllocator::new(ListType::Direct).unwrap();
        let ac = CommandAllocator::new(ListType::Copy).unwrap();

        let mut l0 = CommandList::new(ListType::Direct).unwrap();
        let mut l1 = CommandList::new(ListType::Direct).unwrap();
        let mut l2 = CommandList::new(ListType::Direct).unwrap();
        let mut l3 = CommandList::new(ListType::Direct).unwrap();
        let mut lc = CommandList::new(ListType::Copy).unwrap();

        // Adjacent signals can share an event. Work on either side of a signal cannot.
        l0.begin(&a0).unwrap();
        l0.copy_buffer(&mid0, 0, &up, 0, 16).unwrap();
        l0.close().unwrap();

        l1.begin(&a1).unwrap();
        l1.barrier_list(&[Barrier::Transition(&mid0 as *const Resource as usize, 0x400, 0x800)]);
        l1.copy_buffer(&mid1, 0, &mid0, 0, 16).unwrap();
        l1.close().unwrap();

        l2.begin(&a2).unwrap();
        l2.barrier_list(&[Barrier::Transition(&mid1 as *const Resource as usize, 0x400, 0x800)]);
        l2.copy_buffer(&rb_spin, 0, &mid1, 0, 16).unwrap();
        l2.close().unwrap();

        l3.begin(&a3).unwrap();
        l3.barrier_list(&[Barrier::Uav(0)]);
        l3.close().unwrap();

        let f = Fence::new(0).unwrap();
        let sig_coal0 = super::super::encstats::c::fence_sig_coalesced.load(Ordering::Relaxed);
        let elided0 = super::super::encstats::c::qw_elided.load(Ordering::Relaxed);

        q0.submit_d3d_lists(&[&l0.cb], Vec::new());
        q0.signal(&f, 1);
        q0.signal(&f, 2);
        assert!(super::super::encstats::c::fence_sig_coalesced.load(Ordering::Relaxed) > sig_coal0);
        q0.execute_command_lists(&mut [&mut l1]);
        assert!(f.ev.waitUntilSignaledValue_timeoutMS(2, 1000));
        assert!(q0.has_pending_cbs.load(Ordering::Acquire));
        q0.signal(&f, 3);
        assert!(q0.has_deferred_signals.load(Ordering::Acquire));

        // A cross-queue wait releases the buffered producer before copying its output.
        lc.begin(&ac).unwrap();
        lc.copy_buffer(&rb_copy, 0, &mid1, 0, 16).unwrap();
        lc.close().unwrap();
        q_copy.wait(&f, 3);
        assert!(!q0.has_deferred_signals.load(Ordering::Acquire), "cross-queue wait must eagerly flush q0 deferred signals");
        q_copy.submit(&[&lc.cb]);
        q_copy.wait_idle();
        let copy_word = unsafe { *(rb_copy.buffer().unwrap().contents().as_ptr() as *const u32) };
        assert_eq!(copy_word, 0xfeed_c0de);

        // Same-queue waits can still elide the event round trip.
        q0.submit_d3d_lists(&[&l2.cb], Vec::new());
        q0.signal(&f, 4);
        q0.wait_with(&f, 4, false);
        assert!(super::super::encstats::c::qw_elided.load(Ordering::Relaxed) > elided0, "same-queue wait must still elide via qw_elided");
        q0.submit_d3d_lists(&[&l3.cb], Vec::new());
        assert_eq!(f.emitted_sig_value(), 4);
        q0.signal(&f, 5);
        assert!(q0.has_deferred_signals.load(Ordering::Acquire));

        // (c) `f_cpu.signal_cpu(10)` cancels stale deferred `<= 10` GPU signal so a subsequent flush
        //     NEVER regresses `f_cpu.completed()` backward from `10`!
        let f_cpu = Fence::new(0).unwrap();
        q0.signal(&f_cpu, 5);
        assert_eq!(f_cpu.pending_sig_value.load(Ordering::Acquire), 5);
        f_cpu.signal_cpu(10);
        assert_eq!(f_cpu.pending_sig_queue.load(Ordering::Acquire), 0);
        assert_eq!(f_cpu.completed(), 10);

        // (d) `Fence::completed()` spin-poll loop (`for _ in 0..16 { if f.completed() >= 5 { break; } }`)
        //     keeps `< 8` mid-frame polls buffered, then flushes automatically at poll 8 and reaches `5`
        //     without calling `wait_cpu` or `last_submitted`!
        for _ in 0..4 {
            let _ = f.completed();
        }
        assert!(
            q0.has_deferred_signals.load(Ordering::Acquire),
            "< 8 polls on a newly deferred batch must NOT break coalescing"
        );
        let mut reached = false;
        for _ in 0..16 {
            if f.completed() >= 5 {
                reached = true;
                break;
            }
        }
        assert!(!q0.has_deferred_signals.load(Ordering::Acquire), "spin-poll loop must automatically flush deferred signals");
        if !reached {
            // In the rare event GPU execution took > 1ms under heavy system load, poll without wait_cpu/last_submitted.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while std::time::Instant::now() < deadline {
                if f.completed() >= 5 {
                    reached = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_micros(100));
            }
        }
        assert!(reached, "Fence::completed() spin-poll must reach 5 without wait_cpu or last_submitted");
        let spin_word = unsafe { *(rb_spin.buffer().unwrap().contents().as_ptr() as *const u32) };
        assert_eq!(spin_word, 0xfeed_c0de);

        // Verify `f_cpu` remained at `10` (never regressed to `5`) even after `q0` flushed and idled!
        q0.wait_idle();
        assert_eq!(f_cpu.completed(), 10);
    }

    #[test]
    fn execute_command_lists_coalesces_empty_and_runs_gpu_copy() {
        use super::super::cmdlist::{Barrier, CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        if super::super::device().is_none() {
            return;
        }
        let _stats_guard = super::super::encstats::test_lock();
        let make_buf = |ty: u32| {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let hp = HeapProperties { Type: ty, ..Default::default() };
            Resource::new_committed_default(&d, &hp, "execute_command_lists test buf").unwrap()
        };

        let q = Queue::new(ListType::Direct, "execute_command_lists test queue").unwrap();
        q.set_submit_coalesce(true);

        let up = make_buf(heap_type::UPLOAD);
        let rb = make_buf(heap_type::READBACK);
        assert!(up.allocated_bytes() >= 64);
        unsafe {
            *(up.cpu_ptr().unwrap() as *mut u32) = 0x1357_2468;
        }

        let a_empty = CommandAllocator::new(ListType::Direct).unwrap();
        let a_copy = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l_empty = CommandList::new(ListType::Direct).unwrap();
        let mut l_copy = CommandList::new(ListType::Direct).unwrap();

        l_empty.begin(&a_empty).unwrap();
        l_empty.barrier_list(&[Barrier::Uav(0)]);
        l_empty.close().unwrap();

        l_copy.begin(&a_copy).unwrap();
        l_copy.copy_buffer(&rb, 0, &up, 0, 16).unwrap();
        l_copy.close().unwrap();

        let res = q.execute_command_lists(&mut [&mut l_empty, &mut l_copy]);
        assert_eq!(res.submitted_cbs, 1, "empty barrier-only list should be coalesced");
        q.wait_idle();
        let word = unsafe { *(rb.cpu_ptr().unwrap() as *const u32) };
        assert_eq!(word, 0x1357_2468);
    }

    #[test]
    fn submit_d3d_lists_coalesces_adjacent_commits_and_preserves_fence_signal_wait_and_cb_reuse() {
        use super::super::cmdlist::{Barrier, CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        if super::super::device().is_none() {
            return;
        }
        let _stats_guard = super::super::encstats::test_lock();
        let make_buf = |ty: u32| {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let hp = HeapProperties { Type: ty, ..Default::default() };
            Resource::new_committed_default(&d, &hp, "submit coalesce cb test buf").unwrap()
        };

        let q = Queue::new(ListType::Direct, "submit coalesce cb test queue").unwrap();
        q.set_submit_coalesce(true);
        q.set_fence_signal_coalesce(false);

        let up0 = make_buf(heap_type::UPLOAD);
        let up1 = make_buf(heap_type::UPLOAD);
        let mid0 = make_buf(heap_type::DEFAULT);
        let mid1 = make_buf(heap_type::DEFAULT);
        let rb0 = make_buf(heap_type::READBACK);
        let rb1 = make_buf(heap_type::READBACK);
        let rb_reuse = make_buf(heap_type::READBACK);
        unsafe {
            *(up0.cpu_ptr().unwrap() as *mut u32) = 0x1122_3344;
            *(up1.cpu_ptr().unwrap() as *mut u32) = 0xDEAD_BEEF;
        }

        let a0 = CommandAllocator::new(ListType::Direct).unwrap();
        let a1 = CommandAllocator::new(ListType::Direct).unwrap();
        let a2 = CommandAllocator::new(ListType::Direct).unwrap();
        let a3 = CommandAllocator::new(ListType::Direct).unwrap();
        let a4 = CommandAllocator::new(ListType::Direct).unwrap();
        let a5 = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l0 = CommandList::new(ListType::Direct).unwrap();
        let mut l1 = CommandList::new(ListType::Direct).unwrap();
        let mut l2 = CommandList::new(ListType::Direct).unwrap();
        let mut l3 = CommandList::new(ListType::Direct).unwrap();

        l0.begin(&a0).unwrap();
        l0.copy_buffer(&mid0, 0, &up0, 0, 16).unwrap();
        l0.close().unwrap();

        l1.begin(&a1).unwrap();
        l1.barrier_list(&[Barrier::Transition(&mid0 as *const Resource as usize, 0x400, 0x800)]);
        l1.copy_buffer(&mid1, 0, &mid0, 0, 16).unwrap();
        l1.close().unwrap();

        l2.begin(&a2).unwrap();
        l2.barrier_list(&[Barrier::Transition(&mid1 as *const Resource as usize, 0x400, 0x800)]);
        l2.copy_buffer(&rb0, 0, &mid1, 0, 16).unwrap();
        l2.close().unwrap();

        l3.begin(&a3).unwrap();
        l3.copy_buffer(&rb1, 0, &up1, 0, 16).unwrap();
        l3.close().unwrap();

        // Snapshot commit counters so we can count exact Metal `commit_cbs` calls.
        let calls0 = TEST_COMMIT_CALLS.load(Ordering::Relaxed);
        let cbs0 = TEST_COMMIT_CBS.load(Ordering::Relaxed);

        // 1) Three adjacent `submit_d3d_lists` calls buffer into `pending_cbs` with ZERO Metal commits yet.
        assert_eq!(q.submit_d3d_lists(&[&l0.cb], Vec::new()), 0);
        assert_eq!(q.submit_d3d_lists(&[&l1.cb], Vec::new()), 0);
        assert_eq!(q.submit_d3d_lists(&[&l2.cb], Vec::new()), 0);
        assert!(q.has_pending_cbs.load(Ordering::Acquire));
        assert_eq!(q.pending_cbs.lock().unwrap().len(), 3);
        assert_eq!(
            TEST_COMMIT_CALLS.load(Ordering::Relaxed) - calls0,
            0,
            "adjacent submits must stay buffered until boundary"
        );
        assert_eq!(TEST_COMMIT_CBS.load(Ordering::Relaxed) - cbs0, 0);

        // 2) `q.signal(&f, 1)` MUST flush all 3 buffered CBs in a SINGLE Metal commit BEFORE signaling.
        let f = Fence::new(0).unwrap();
        q.signal(&f, 1);
        assert!(!q.has_pending_cbs.load(Ordering::Acquire));
        assert_eq!(
            TEST_COMMIT_CALLS.load(Ordering::Relaxed) - calls0,
            1,
            "3 adjacent submits must coalesce into 1 Metal commit"
        );
        assert_eq!(TEST_COMMIT_CBS.load(Ordering::Relaxed) - cbs0, 3);

        // Wait on fence `f == 1` — `rb0` MUST already contain the result of `l0 -> l1 -> l2`.
        f.wait_cpu(1, u64::MAX);
        assert_eq!(unsafe { *(rb0.cpu_ptr().unwrap() as *const u32) }, 0x1122_3344);

        // 3) Same-queue elided `wait_with(&f, 1, false)` preserves buffering, whereas
        //    non-elided `wait_with(&f_ext, 1, false)` flushes BEFORE encoding `waitForEvent`.
        assert_eq!(q.submit_d3d_lists(&[&l3.cb], Vec::new()), 0);
        assert!(q.has_pending_cbs.load(Ordering::Acquire));
        q.wait_with(&f, 1, false);
        assert!(
            q.has_pending_cbs.load(Ordering::Acquire),
            "elided same-queue wait must not break submit coalescing"
        );
        let f_ext = Fence::new(1).unwrap();
        q.wait_with(&f_ext, 1, false);
        assert!(
            !q.has_pending_cbs.load(Ordering::Acquire),
            "non-elided fence wait must flush pending CBs before waiting"
        );

        // 4) Re-beginning a `CommandList` whose `cb` is still buffered in `pending_cbs`
        //    MUST flush `pending_cbs` before `beginCommandBufferWithAllocator` (no Metal error).
        l3.begin(&a4).unwrap();
        l3.copy_buffer(&rb1, 0, &up1, 0, 16).unwrap();
        l3.close().unwrap();
        assert_eq!(q.submit_d3d_lists(&[&l3.cb], Vec::new()), 0);
        assert!(q.has_pending_cbs.load(Ordering::Acquire));
        l3.begin(&a5).unwrap();
        assert!(
            !q.has_pending_cbs.load(Ordering::Acquire),
            "CommandList::begin on a buffered CB must flush pending_cbs first"
        );
        l3.copy_buffer(&rb_reuse, 0, &up1, 0, 16).unwrap();
        l3.close().unwrap();
        let _ = q.submit_d3d_lists(&[&l3.cb], Vec::new());
        q.wait_idle();
        assert_eq!(unsafe { *(rb1.cpu_ptr().unwrap() as *const u32) }, 0xDEAD_BEEF);
        assert_eq!(unsafe { *(rb_reuse.cpu_ptr().unwrap() as *const u32) }, 0xDEAD_BEEF);

        // 5) Interleaved Execute/Signal pairs preserve each fence's position on the queue.
        q.set_fence_signal_coalesce(true);
        let a6 = CommandAllocator::new(ListType::Direct).unwrap();
        let a7 = CommandAllocator::new(ListType::Direct).unwrap();
        let a8 = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l4 = CommandList::new(ListType::Direct).unwrap();
        let mut l5 = CommandList::new(ListType::Direct).unwrap();
        let mut l6 = CommandList::new(ListType::Direct).unwrap();
        let rb_sig = make_buf(heap_type::READBACK);
        let f_sig = Fence::new(0).unwrap();

        l4.begin(&a6).unwrap();
        l4.copy_buffer(&mid0, 0, &up1, 0, 16).unwrap();
        l4.close().unwrap();
        l5.begin(&a7).unwrap();
        l5.barrier_list(&[Barrier::Transition(&mid0 as *const Resource as usize, 0x400, 0x800)]);
        l5.copy_buffer(&rb_sig, 0, &mid0, 0, 16).unwrap();
        l5.close().unwrap();

        let calls_sig0 = TEST_COMMIT_CALLS.load(Ordering::Relaxed);
        let cbs_sig0 = TEST_COMMIT_CBS.load(Ordering::Relaxed);
        let tl_before = q.last_submitted();
        assert_eq!(q.submit_d3d_lists(&[&l4.cb], Vec::new()), tl_before);
        q.signal(&f_sig, 1);
        assert_eq!(q.submit_d3d_lists(&[&l5.cb], Vec::new()), tl_before);
        q.signal(&f_sig, 2);
        assert!(q.has_pending_cbs.load(Ordering::Acquire));
        assert!(q.has_deferred_signals.load(Ordering::Acquire));
        assert_eq!(TEST_COMMIT_CALLS.load(Ordering::Relaxed) - calls_sig0, 1);
        assert!(f_sig.ev.waitUntilSignaledValue_timeoutMS(1, 1000));

        // Waiting for the second signal commits the remaining command buffer.
        f_sig.wait_cpu(2, u64::MAX);
        assert_eq!(
            TEST_COMMIT_CALLS.load(Ordering::Relaxed) - calls_sig0,
            2,
            "each batch ends at its own signal"
        );
        assert_eq!(TEST_COMMIT_CBS.load(Ordering::Relaxed) - cbs_sig0, 2);
        assert_eq!(unsafe { *(rb_sig.cpu_ptr().unwrap() as *const u32) }, 0xDEAD_BEEF);

        // 6) Resetting an unrelated free `CommandAllocator` MUST NOT flush `pending_cbs`,
        //    whereas resetting the allocator backing a buffered CB MUST flush before `reset()`.
        let a_free = CommandAllocator::new(ListType::Direct).unwrap();
        let a_used = CommandAllocator::new(ListType::Direct).unwrap();
        l6.begin(&a_used).unwrap();
        l6.copy_buffer(&rb_sig, 0, &up0, 0, 16).unwrap();
        l6.close().unwrap();
        let calls_alloc0 = TEST_COMMIT_CALLS.load(Ordering::Relaxed);
        let _ = q.execute_command_lists(&mut [&mut l6]);
        assert!(q.has_pending_cbs.load(Ordering::Acquire));
        a_free.reset();
        assert!(
            q.has_pending_cbs.load(Ordering::Acquire),
            "resetting an unrelated allocator must preserve pending_cbs coalescing"
        );
        assert_eq!(TEST_COMMIT_CALLS.load(Ordering::Relaxed) - calls_alloc0, 0);
        a_used.reset();
        assert!(
            !q.has_pending_cbs.load(Ordering::Acquire),
            "resetting the backing allocator must flush pending_cbs first"
        );
        assert_eq!(TEST_COMMIT_CALLS.load(Ordering::Relaxed) - calls_alloc0, 1);
        q.wait_idle();

        // 7) A command list flagged with `has_ml_work` flushes eagerly inside
        //    `execute_command_lists` instead of staying buffered (when prior non-ML
        //    CBs are buffered, they flush separately first so GPU work starts immediately).
        l6.begin(&a8).unwrap();
        l6.copy_buffer(&rb_sig, 0, &up0, 0, 16).unwrap();
        l6.has_ml_work = true;
        l6.close().unwrap();
        let calls_ml0 = TEST_COMMIT_CALLS.load(Ordering::Relaxed);
        let _ = q.execute_command_lists(&mut [&mut l6]);
        assert!(
            !q.has_pending_cbs.load(Ordering::Acquire),
            "ML command list must flush eagerly on ExecuteCommandLists"
        );
        assert_eq!(TEST_COMMIT_CALLS.load(Ordering::Relaxed) - calls_ml0, 1);
        q.wait_idle();
        assert_eq!(unsafe { *(rb_sig.cpu_ptr().unwrap() as *const u32) }, 0x1122_3344);
    }

    /// Regression test for cross-queue waits enqueued BEFORE their producer signal
    /// when fence-signal coalescing is ON and no CS worker thread is running
    /// (`AW2_D3D_CS=0` inline mode):
    /// `copy.Wait(f, v)` -> `copy.Signal(g, v)` -> `direct.Signal(f, v)` -> CPU wait / poll `g`.
    #[test]
    fn cross_queue_wait_before_signal_makes_progress_without_cs_thread_on_gpu() {
        use super::super::cmdlist::{CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};
        use std::sync::Arc;

        if super::super::device().is_none() {
            return;
        }
        let direct = Queue::new(ListType::Direct, "cross-q wait-before-sig direct").unwrap();
        let copy = Queue::new(ListType::Copy, "cross-q wait-before-sig copy").unwrap();
        direct.set_submit_coalesce(true);
        direct.set_fence_signal_coalesce(true);

        let f = Fence::new(0).unwrap();
        let g = Fence::new(0).unwrap();

        let make_buf = |ty: u32| -> Resource {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 256,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let hp = HeapProperties { Type: ty, ..Default::default() };
            Resource::new_committed_default(&d, &hp, "cross-q wait-before-sig buf").unwrap()
        };
        let up = make_buf(heap_type::UPLOAD);
        let rb = make_buf(heap_type::READBACK);
        unsafe { *(up.cpu_ptr().unwrap() as *mut u32) = 0xCAFE_BABE };
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&a).unwrap();
        l.copy_buffer(&rb, 0, &up, 0, 16).unwrap();
        l.close().unwrap();

        // 1) CPU spin-poll on `g.completed()` after `copy.Wait(f, 1)` -> `copy.Signal(g, 1)`
        //    -> `direct.Execute([l])` -> `direct.Signal(f, 1)`.
        copy.wait_with(&f, 1, false);
        copy.signal(&g, 1);
        let _ = direct.execute_command_lists(&mut [&mut l]);
        direct.signal(&f, 1);
        assert!(
            !direct.has_pending_cbs.load(Ordering::Acquire)
                && !direct.has_deferred_signals.load(Ordering::Acquire),
            "direct.signal(f, 1) must flush eagerly when copy already waits on f >= 1"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while g.completed() < 1 {
            assert!(
                std::time::Instant::now() < deadline,
                "cross-queue wait-before-signal deadlocked on g.completed()"
            );
            std::thread::yield_now();
        }
        assert_eq!(unsafe { *(rb.cpu_ptr().unwrap() as *const u32) }, 0xCAFE_BABE);

        // 2) Blocking `g.wait_cpu(2, 5000)` on a wait-before-signal chain.
        copy.wait_with(&f, 2, false);
        copy.signal(&g, 2);
        direct.signal(&f, 2);
        assert!(
            g.wait_cpu(2, 5000),
            "cross-queue wait-before-signal deadlocked on g.wait_cpu(2)"
        );

        // 3) `g.on_completion(3, ...)` callback (`SetEventOnCompletion`) on a wait-before-signal chain.
        copy.wait_with(&f, 3, false);
        copy.signal(&g, 3);
        direct.signal(&f, 3);
        let fired = Arc::new(AtomicBool::new(false));
        let fired_c = fired.clone();
        g.on_completion(3, Box::new(move || fired_c.store(true, Ordering::Release)));
        let deadline3 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !fired.load(Ordering::Acquire) {
            assert!(
                std::time::Instant::now() < deadline3,
                "cross-queue wait-before-signal deadlocked on g.on_completion(3)"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        // 4) Once `f` has reached `wait_target` (3), subsequent signals without new
        //    external waiters resume coalescing normally.
        assert!(f.wait_cpu(3, 5000));
        direct.signal(&f, 4);
        direct.signal(&f, 5);
        assert!(
            direct.has_deferred_signals.load(Ordering::Acquire),
            "fence signals must resume coalescing once prior wait_target is satisfied"
        );
        assert!(f.wait_cpu(5, 5000));

        // 5) CPU `SetEventOnCompletion` (`on_completion`) registered BEFORE `direct.signal`
        //    must publish `wait_target` so the subsequent signal flushes eagerly with no CS thread.
        let fired6 = Arc::new(AtomicBool::new(false));
        let fired6_c = fired6.clone();
        f.on_completion(6, Box::new(move || fired6_c.store(true, Ordering::Release)));
        direct.signal(&f, 6);
        assert!(
            !direct.has_deferred_signals.load(Ordering::Acquire),
            "direct.signal(f, 6) must flush eagerly when on_completion(6) was registered first"
        );
        let deadline6 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !fired6.load(Ordering::Acquire) {
            assert!(
                std::time::Instant::now() < deadline6,
                "on_completion(6) registered before direct.signal(f, 6) deadlocked"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        // 6) Blocking `wait_cpu(7)` started on another thread BEFORE `direct.signal(f, 7)`
        //    must also publish `wait_target` so `direct.signal(f, 7)` flushes eagerly.
        let f_shared = Arc::new(Fence::new(0).unwrap());
        let f_bg = f_shared.clone();
        let entered = Arc::new(AtomicBool::new(false));
        let entered_bg = entered.clone();
        let waiter = std::thread::spawn(move || {
            entered_bg.store(true, Ordering::Release);
            f_bg.wait_cpu(7, 5000)
        });
        // Wait until background thread has entered `wait_cpu` and published `wait_target = 7`.
        let wait_pub = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !entered.load(Ordering::Acquire) || f_shared.wait_target.load(Ordering::Acquire) < 7 {
            assert!(std::time::Instant::now() < wait_pub);
            std::thread::yield_now();
        }
        direct.signal(&f_shared, 7);
        assert!(
            !direct.has_deferred_signals.load(Ordering::Acquire),
            "direct.signal(f_shared, 7) must flush eagerly when wait_cpu(7) is already waiting"
        );
        // Once `emitted_sig_value` reaches `wait_target` (7), subsequent signals resume coalescing.
        direct.signal(&f_shared, 8);
        assert!(
            direct.has_deferred_signals.load(Ordering::Acquire),
            "subsequent signals must resume coalescing once waited value is emitted"
        );
        assert!(
            waiter.join().unwrap(),
            "background wait_cpu(7) registered before direct.signal(7) deadlocked"
        );
        assert!(f_shared.wait_cpu(8, 5000));

        direct.wait_idle();
        copy.wait_idle();
    }

    #[test]
    fn collect_async_offloads_expired_drops_and_submit_prepared_handles_inline_and_overflow() {
        use super::super::cmdlist::{CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};
        use std::sync::Arc;
        use std::thread::ThreadId;

        if super::super::device().is_none() {
            return;
        }
        let q = Queue::new(ListType::Direct, "async collect + prepared submit test").unwrap();
        q.set_submit_coalesce(true);

        // 1) Verify `collect_async` drops expired items off the calling thread and resets `has_deferred`.
        struct RecordThreadDrop {
            slot: Arc<Mutex<Option<ThreadId>>>,
        }
        impl Drop for RecordThreadDrop {
            fn drop(&mut self) {
                *self.slot.lock().unwrap() = Some(std::thread::current().id());
            }
        }

        let make_buf = |ty: u32| -> Resource {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let hp = HeapProperties { Type: ty, ..Default::default() };
            Resource::new_committed_default(&d, &hp, "prepared submit test buf").unwrap()
        };
        let up = make_buf(heap_type::UPLOAD);
        let rb = make_buf(heap_type::READBACK);
        unsafe { *(up.cpu_ptr().unwrap() as *mut u32) = 0x55AA_1234 };

        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.copy_buffer(&rb, 0, &up, 0, 16).unwrap();
        l.close().unwrap();

        let mut batch = q.begin_prepare(0);
        q.prepare_list(&mut batch, &mut l, 0);
        let res = q.submit_prepared(batch);
        assert_eq!(res.submitted_cbs, 1);

        let drop_tid = Arc::new(Mutex::new(None));
        q.defer_release(Box::new(RecordThreadDrop { slot: drop_tid.clone() }));
        assert!(q.has_deferred.load(Ordering::Acquire));

        let v = q.flush_timeline();
        assert!(q.timeline.wait_cpu(v, 5000));
        let caller_tid = std::thread::current().id();
        q.collect_async();
        assert!(
            !q.has_deferred.load(Ordering::Acquire),
            "has_deferred must clear once all expired items are drained"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let dropped_on = loop {
            if let Some(tid) = *drop_tid.lock().unwrap() {
                break tid;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "background reaper did not drop expired deferred item in time"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_ne!(
            dropped_on, caller_tid,
            "collect_async must drop expired deferred items off the submission thread"
        );
        assert_eq!(unsafe { *(rb.cpu_ptr().unwrap() as *const u32) }, 0x55AA_1234);

        // 2) Verify `PreparedSubmit` overflow path (> PREPARED_INLINE_CAP = 8 lists) executes all copies.
        const N_OVERFLOW: usize = PREPARED_INLINE_CAP + 2;
        let allocs: Vec<_> = (0..N_OVERFLOW)
            .map(|_| CommandAllocator::new(ListType::Direct).unwrap())
            .collect();
        let mut lists: Vec<_> = (0..N_OVERFLOW)
            .map(|_| CommandList::new(ListType::Direct).unwrap())
            .collect();
        let rbs: Vec<_> = (0..N_OVERFLOW).map(|_| make_buf(heap_type::READBACK)).collect();
        let mut ov_batch = q.begin_prepare(0);
        for i in 0..N_OVERFLOW {
            lists[i].begin(&allocs[i]).unwrap();
            lists[i].copy_buffer(&rbs[i], 0, &up, 0, 16).unwrap();
            lists[i].close().unwrap();
            q.prepare_list(&mut ov_batch, &mut lists[i], i);
        }
        let ov_res = q.submit_prepared(ov_batch);
        assert_eq!(ov_res.submitted_cbs, N_OVERFLOW);
        q.wait_idle();
        for (i, r) in rbs.iter().enumerate() {
            assert_eq!(
                unsafe { *(r.cpu_ptr().unwrap() as *const u32) },
                0x55AA_1234,
                "overflow PreparedSubmit list {i} copy failed"
            );
        }
    }

    #[test]
    fn async_commit_worker_preserves_order_reuse_cross_queue_and_cpu_signal_on_gpu() {
        use super::super::cmdlist::{Barrier, CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        if super::super::device().is_none() {
            return;
        }
        if std::env::var_os("PORT_ASYNC_COMMIT").is_none() {
            assert!(!async_commit(), "PORT_ASYNC_COMMIT must default OFF");
            let default_direct = Queue::new(ListType::Direct, "default direct").unwrap();
            assert!(
                !default_direct.async_commit_all,
                "default Direct queue must keep non-ML commits inline when PORT_ASYNC_COMMIT is unset"
            );
            if std::env::var_os("PORT_ASYNC_ML_COMMIT").is_none() {
                assert!(async_ml_commit(), "PORT_ASYNC_ML_COMMIT must default ON");
                let cw = default_direct
                    .commit_worker
                    .as_ref()
                    .expect("default Direct queue must construct lazy CommitWorker for ML offload");
                assert!(
                    !cw.is_started(),
                    "lazy CommitWorker must not spawn a thread before ML work is submitted"
                );
            }
        }
        let inline_only = Queue::new_with_async_modes(ListType::Direct, "inline only", false, false).unwrap();
        assert!(
            inline_only.commit_worker.is_none(),
            "Direct queue with both async modes disabled must not allocate CommitWorker"
        );
        let direct = Queue::new_with_async_commit(ListType::Direct, "async commit direct", true).unwrap();
        let present =
            Queue::new_with_async_commit(ListType::Direct, "swapchain present queue", true).unwrap();
        let copy = Queue::new_with_async_commit(ListType::Copy, "async commit copy", true).unwrap();
        assert!(direct.commit_worker.is_some(), "opt-in Direct queue must use CommitWorker");
        assert!(present.commit_worker.is_none(), "swapchain-internal queue must not spawn CommitWorker");
        assert!(
            copy.commit_worker.as_ref().is_none_or(|cw| !cw.is_started()),
            "Copy queue must not spawn CommitWorker unless residency would block"
        );

        let make_buf = |ty: u32| -> Resource {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let hp = HeapProperties { Type: ty, ..Default::default() };
            Resource::new_committed_default(&d, &hp, "async commit test buf").unwrap()
        };
        let up1 = make_buf(heap_type::UPLOAD);
        let up2 = make_buf(heap_type::UPLOAD);
        let mid = make_buf(heap_type::DEFAULT);
        let rb = make_buf(heap_type::READBACK);
        unsafe {
            *(up1.cpu_ptr().unwrap() as *mut u32) = 0x1111_2222;
            *(up2.cpu_ptr().unwrap() as *mut u32) = 0x3333_4444;
        }

        let a1 = CommandAllocator::new(ListType::Direct).unwrap();
        let a2 = CommandAllocator::new(ListType::Direct).unwrap();
        let a_copy = CommandAllocator::new(ListType::Copy).unwrap();
        let mut l_ml = CommandList::new(ListType::Direct).unwrap();
        let mut l_post = CommandList::new(ListType::Direct).unwrap();
        let mut l_copy = CommandList::new(ListType::Copy).unwrap();

        // 1) ML-flagged list triggers eager dispatch onto `CommitWorker`; a second list
        //    on a different allocator records + submits right behind it, then a Copy queue
        //    waits on `direct.timeline` before copying `mid` -> `rb` (cross-queue wait-before-signal).
        l_ml.begin(&a1).unwrap();
        l_ml.copy_buffer(&mid, 0, &up1, 0, 16).unwrap();
        l_ml.has_ml_work = true;
        l_ml.close().unwrap();
        let _ = direct.execute_command_lists(&mut [&mut l_ml]);

        l_post.begin(&a2).unwrap();
        l_post.barrier_list(&[Barrier::Transition(&mid as *const Resource as usize, 0x400, 0x400)]);
        l_post.copy_buffer(&mid, 0, &up2, 0, 16).unwrap();
        l_post.close().unwrap();
        let _ = direct.execute_command_lists(&mut [&mut l_post]);

        let vm = direct.flush_timeline();
        copy.wait(&direct.timeline, vm);
        l_copy.begin(&a_copy).unwrap();
        l_copy.copy_buffer(&rb, 0, &mid, 0, 16).unwrap();
        l_copy.close().unwrap();
        let _ = copy.execute_command_lists(&mut [&mut l_copy]);
        copy.wait_idle();
        assert_eq!(
            unsafe { *(rb.cpu_ptr().unwrap() as *const u32) },
            0x3333_4444,
            "async CommitWorker must preserve strict FIFO commit + cross-queue timeline order"
        );

        // 2) Immediate re-begin of `l_ml` on `a1` right after eager async submit + allocator reset
        //    must safely synchronize against `CommitWorker` with 0 Metal validation errors.
        l_ml.begin(&a1).unwrap();
        l_ml.copy_buffer(&rb, 0, &up1, 0, 16).unwrap();
        l_ml.has_ml_work = true;
        l_ml.close().unwrap();
        let _ = direct.execute_command_lists(&mut [&mut l_ml]);
        // Re-begin `l_ml` immediately while `CommitWorker` may still be committing it:
        l_ml.begin(&a2).unwrap();
        l_ml.copy_buffer(&rb, 0, &up2, 0, 16).unwrap();
        l_ml.close().unwrap();
        let _ = direct.execute_command_lists(&mut [&mut l_ml]);
        direct.wait_idle();
        a1.reset();
        a2.reset();
        assert_eq!(unsafe { *(rb.cpu_ptr().unwrap() as *const u32) }, 0x3333_4444);

        // 3) `Fence::signal_cpu` must drain `CommitWorker` so an earlier GPU signal cannot
        //    overwrite the CPU-signaled value backward.
        let f_cpu = Fence::new(0).unwrap();
        direct.signal(&f_cpu, 1);
        let _ = direct.flush_timeline();
        f_cpu.signal_cpu(5);
        direct.wait_idle();
        assert_eq!(f_cpu.completed(), 5);
    }

    #[test]
    fn selective_async_ml_commit_keeps_non_ml_inline_and_offloads_ml_in_order_on_gpu() {
        use super::super::cmdlist::{Barrier, CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        if super::super::device().is_none() {
            return;
        }
        let direct =
            Queue::new_with_async_modes(ListType::Direct, "selective ml direct", false, true)
                .unwrap();
        let copy =
            Queue::new_with_async_modes(ListType::Copy, "selective ml copy", false, true).unwrap();
        let present = Queue::new_with_async_modes(
            ListType::Direct,
            "swapchain present selective",
            false,
            true,
        )
        .unwrap();
        assert!(!direct.async_commit_all);
        let cw = direct.commit_worker.as_ref().expect("selective ML Direct queue has lazy worker");
        assert!(!cw.is_started(), "worker must start lazily only on ML work");
        assert!(
            copy.commit_worker.as_ref().is_none_or(|cw| !cw.is_started()),
            "Copy queue must keep CommitWorker unstarted until residency would block"
        );
        assert!(
            present.commit_worker.is_none(),
            "swapchain-internal queue must never allocate CommitWorker"
        );

        let make_buf = |ty: u32, fill: u32| -> Resource {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let hp = HeapProperties { Type: ty, ..Default::default() };
            let r = Resource::new_committed_default(&d, &hp, "selective ml test buf").unwrap();
            if let Some(p) = r.cpu_ptr() {
                unsafe { std::ptr::write_unaligned(p as *mut u32, fill) };
            }
            r
        };
        let up1 = make_buf(heap_type::UPLOAD, 0xAAAA_1111);
        let up2 = make_buf(heap_type::UPLOAD, 0xBBBB_2222);
        let up3 = make_buf(heap_type::UPLOAD, 0xCCCC_3333);
        let mid = make_buf(heap_type::DEFAULT, 0);
        let rb = make_buf(heap_type::READBACK, 0);

        let a1 = CommandAllocator::new(ListType::Direct).unwrap();
        let a2 = CommandAllocator::new(ListType::Direct).unwrap();
        let a_copy = CommandAllocator::new(ListType::Copy).unwrap();
        let mut l1 = CommandList::new(ListType::Direct).unwrap();
        let mut l2 = CommandList::new(ListType::Direct).unwrap();
        let mut l_copy = CommandList::new(ListType::Copy).unwrap();

        // 1) Non-ML submit + signal + wait + flush must execute 100% inline and NEVER
        //    spawn CommitWorker's background thread.
        let f_inline = Fence::new(0).unwrap();
        l1.begin(&a1).unwrap();
        l1.copy_buffer(&mid, 0, &up1, 0, 16).unwrap();
        l1.close().unwrap();
        let _ = direct.execute_command_lists(&mut [&mut l1]);
        direct.signal(&f_inline, 1);
        let v_inline = direct.flush_timeline();
        copy.wait(&direct.timeline, v_inline);
        l_copy.begin(&a_copy).unwrap();
        l_copy.copy_buffer(&rb, 0, &mid, 0, 16).unwrap();
        l_copy.close().unwrap();
        let _ = copy.execute_command_lists(&mut [&mut l_copy]);
        copy.wait_idle();
        assert_eq!(
            unsafe { std::ptr::read_unaligned(rb.cpu_ptr().unwrap() as *const u32) },
            0xAAAA_1111
        );
        assert!(
            !cw.is_started(),
            "non-ML commits, signals, and flushes must stay inline without starting CommitWorker"
        );
        a1.reset();
        a_copy.reset();

        // 2) ML-flagged submit starts CommitWorker and serializes immediate follow-up
        //    non-ML submits, cross-queue waits, and CB reuse in strict FIFO order.
        l1.begin(&a1).unwrap();
        l1.copy_buffer(&mid, 0, &up1, 0, 16).unwrap();
        l1.has_ml_work = true;
        l1.close().unwrap();
        let _ = direct.execute_command_lists(&mut [&mut l1]);
        assert!(cw.is_started(), "ML-flagged submit must dispatch onto CommitWorker");

        l2.begin(&a2).unwrap();
        l2.barrier_list(&[Barrier::Transition(&mid as *const Resource as usize, 0x400, 0x400)]);
        l2.copy_buffer(&mid, 0, &up2, 0, 16).unwrap();
        l2.close().unwrap();
        let _ = direct.execute_command_lists(&mut [&mut l2]);

        let v_ml = direct.flush_timeline();
        copy.wait(&direct.timeline, v_ml);
        l_copy.begin(&a_copy).unwrap();
        l_copy.copy_buffer(&rb, 0, &mid, 0, 16).unwrap();
        l_copy.close().unwrap();
        let _ = copy.execute_command_lists(&mut [&mut l_copy]);
        copy.wait_idle();
        assert_eq!(
            unsafe { std::ptr::read_unaligned(rb.cpu_ptr().unwrap() as *const u32) },
            0xBBBB_2222,
            "selective ML offload must preserve strict FIFO order across ML + follow-up + Copy wait"
        );

        // 3) Immediate re-begin of ML list while CommitWorker may still be committing it
        //    plus non-coalesced ML path (`set_submit_coalesce(false)`).
        direct.set_submit_coalesce(false);
        a1.reset();
        a2.reset();
        l1.begin(&a1).unwrap();
        l1.copy_buffer(&rb, 0, &up2, 0, 16).unwrap();
        l1.has_ml_work = true;
        l1.close().unwrap();
        let _ = direct.execute_command_lists(&mut [&mut l1]);
        l1.begin(&a2).unwrap();
        l1.copy_buffer(&rb, 0, &up3, 0, 16).unwrap();
        l1.close().unwrap();
        let _ = direct.execute_command_lists(&mut [&mut l1]);
        direct.wait_idle();
        assert_eq!(
            unsafe { std::ptr::read_unaligned(rb.cpu_ptr().unwrap() as *const u32) },
            0xCCCC_3333
        );

        // 4) `Fence::signal_cpu` after flushed GPU signal drains any in-flight CommitWorker op.
        let f_cpu = Fence::new(0).unwrap();
        direct.signal(&f_cpu, 1);
        let _ = direct.flush_timeline();
        f_cpu.signal_cpu(9);
        direct.wait_idle();
        assert_eq!(f_cpu.completed(), 9);
    }

    #[test]
    fn perf_meter_excludes_swapchain_internal_queues() {
        let pm = (perf_meter_callback as GpuFeedbackHook) as usize;
        assert!(should_install_feedback(pm, false), "q0 must install perf_meter_callback");
        assert!(
            !should_install_feedback(pm, true),
            "swapchain-internal present/staging queues must be excluded from q0 perf_meter"
        );
        fn custom_hook(_: u32, _: u32, _: u64, _: u64, _: u64) {}
        let custom = (custom_hook as GpuFeedbackHook) as usize;
        assert!(
            should_install_feedback(custom, true),
            "custom diagnostic feedback hooks must still observe swapchain-internal queues"
        );
        assert!(!should_install_feedback(0, false));
        assert!(!should_install_feedback(0, true));
    }

    #[test]
    fn concurrent_sync_commit_and_list_or_allocator_reuse_is_race_free_on_gpu() {
        use super::super::cmdlist::{CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;

        let Some(dev) = super::super::device() else {
            return;
        };
        let q = Arc::new(
            Queue::new_with_async_commit(ListType::Direct, "sync commit race test", false)
                .unwrap(),
        );
        q.set_submit_coalesce(true);
        q.set_fence_signal_coalesce(true);

        let make_buf = |ty: u32, fill: u32| {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let r = Resource::new_committed_default(
                &d,
                &HeapProperties { Type: ty, ..Default::default() },
                "sync-race-buf",
            )
            .unwrap();
            if let Some(p) = r.cpu_ptr() {
                unsafe { std::ptr::write_unaligned(p as *mut u32, fill) };
            }
            r
        };

        let up_a = make_buf(heap_type::UPLOAD, 0xA1A2_A3A4);
        let up_b = make_buf(heap_type::UPLOAD, 0xB1B2_B3B4);
        let rb = make_buf(heap_type::READBACK, 0);
        let a1 = CommandAllocator::new(ListType::Direct).unwrap();
        let a2 = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        let fence = Arc::new(Fence::new(0).unwrap());

        let stop = Arc::new(AtomicBool::new(false));
        let stop_f = stop.clone();
        let fence_t = fence.clone();
        let q_t = q.clone();
        // Background thread hammers synchronous commit via Fence::completed() and
        // Queue::flush_fence_signals_by_addr / flush_timeline while the main thread
        // immediately re-begins the command list on the alternate allocator.
        let flusher = std::thread::spawn(move || {
            let q_addr = &*q_t as *const Queue as usize;
            let mut i = 0u64;
            while !stop_f.load(Ordering::Relaxed) {
                let _ = fence_t.completed();
                if (i & 3) == 0 {
                    Queue::flush_fence_signals_by_addr(q_addr);
                } else if (i & 7) == 5 {
                    let _ = q_t.flush_timeline();
                }
                i = i.wrapping_add(1);
                std::thread::yield_now();
            }
        });

        let stop_r = stop.clone();
        // Concurrent residency-set mutator racing against MTL4CommandQueue::commit:count:.
        let res_mutator = std::thread::spawn(move || {
            while !stop_r.load(Ordering::Relaxed) {
                if let Some(b) = dev
                    .dev
                    .newBufferWithLength_options(4096, MTLResourceOptions::StorageModeShared)
                {
                    let alloc = ProtocolObject::from_ref(&*b);
                    dev.add_resident(alloc);
                    dev.commit_residency();
                    dev.remove_resident(alloc);
                }
            }
        });

        for step in 1u64..=48 {
            let (alloc, src) = if (step & 1) == 1 {
                (&a1, &up_a)
            } else {
                (&a2, &up_b)
            };
            if step > 2 {
                fence.wait_cpu(step - 2, u64::MAX);
                alloc.reset();
            }
            list.begin(alloc).unwrap();
            list.copy_buffer(&rb, 0, src, 0, 16).unwrap();
            list.close().unwrap();
            let _ = q.execute_command_lists(&mut [&mut list]);
            q.signal(&fence, step);
        }

        stop.store(true, Ordering::Relaxed);
        flusher.join().unwrap();
        res_mutator.join().unwrap();
        q.wait_idle();
        fence.wait_cpu(48, u64::MAX);
        assert_eq!(unsafe { std::ptr::read_unaligned(rb.cpu_ptr().unwrap() as *const u32) }, 0xB1B2_B3B4);
    }

    /// Regression test for Apple MetalTools `MTL_SHADER_VALIDATION=1` crash
    /// (`HeapUsageTable::processHeapEntry` -> `-[MTLGPUDebugHeap enumerateBufferIndices:]`
    /// sent to a deallocated heap) when a `CommandList` that dispatched compute shaders
    /// is reused after a previously-resident `Heap` has been dropped and evicted from the
    /// device residency set.
    #[test]
    fn gpu_cmdlist_reuse_after_heap_drop_survives_shader_validation() {
        use crate::metal::clear::ClearValue;
        use crate::metal::cmdlist::{CommandAllocator, CommandList};
        use crate::metal::heap::Heap;
        use crate::metal::resource::Resource;
        use crate::types::{dim, heap_type, resource_flags, HeapDesc, HeapProperties, ResourceDesc};

        let Some(dev) = crate::metal::device() else {
            return;
        };
        let q = Queue::new(ListType::Direct, "sv-heap-drop").unwrap();
        let alloc1 = CommandAllocator::new(ListType::Direct).unwrap();
        let alloc2 = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();

        let uav_buf_desc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 256,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let uav_buf = Resource::new_committed(
            &uav_buf_desc,
            &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
            MTLTextureUsage::empty(),
            "sv-uav-buf",
        )
        .unwrap();
        let rb_desc = ResourceDesc { Flags: 0, ..uav_buf_desc };
        let rb = Resource::new_committed(
            &rb_desc,
            &HeapProperties { Type: heap_type::READBACK, ..Default::default() },
            MTLTextureUsage::empty(),
            "sv-rb-buf",
        )
        .unwrap();
        // D3D12_UNORDERED_ACCESS_VIEW_DESC for R32_UINT typed buffer (64 elements).
        let mut uav_desc = [0u8; 40];
        uav_desc[0..4].copy_from_slice(&42u32.to_le_bytes()); // DXGI_FORMAT_R32_UINT
        uav_desc[4..8].copy_from_slice(&1u32.to_le_bytes()); // D3D12_UAV_DIMENSION_BUFFER
        uav_desc[16..20].copy_from_slice(&64u32.to_le_bytes()); // NumElements

        // Phase 1: create a placement Heap + placed buffer, record & commit a compute
        // shader dispatch (`clear_uav`) on `list` while the heap is resident.
        {
            let heap = Arc::new(
                Heap::new(
                    &HeapDesc {
                        SizeInBytes: 64 * 1024,
                        Properties: HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
                        Alignment: 64 * 1024,
                        Flags: 0,
                    },
                    "sv-ephemeral-heap",
                )
                .unwrap(),
            );
            let _placed = Resource::new_placed(
                &heap,
                0,
                &uav_buf_desc,
                MTLTextureUsage::empty(),
                "sv-placed-buf",
            )
            .unwrap();
            list.begin(&alloc1).unwrap();
            list.clear_uav(&uav_buf, Some(&uav_desc), ClearValue::Uint([0x1122_3344, 0, 0, 0]), &[])
                .unwrap();
            list.barrier();
            list.copy_buffer(&rb, 0, &uav_buf, 0, 16).unwrap();
            list.close().unwrap();
            let _ = q.execute_command_lists(&mut [&mut list]);
            q.wait_idle();
            assert_eq!(
                unsafe { std::ptr::read_unaligned(rb.cpu_ptr().unwrap() as *const u32) },
                0x1122_3344
            );
            // Drop `_placed` and `heap`: removes `MTLHeap` from `Device::residency`.
        }
        // Commit the residency removal and release `pending_removals` so the `MTLHeap`
        // is truly deallocated before `list` is reused (reproducing the MetalTools UAF).
        dev.commit_residency();

        // Phase 2: reuse the exact same `CommandList` for a second compute dispatch and commit.
        list.begin(&alloc2).unwrap();
        list.clear_uav(&uav_buf, Some(&uav_desc), ClearValue::Uint([0x5566_7788, 0, 0, 0]), &[])
            .unwrap();
        list.barrier();
        list.copy_buffer(&rb, 0, &uav_buf, 0, 16).unwrap();
        list.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut list]);
        q.wait_idle();
        assert_eq!(
            unsafe { std::ptr::read_unaligned(rb.cpu_ptr().unwrap() as *const u32) },
            0x5566_7788
        );
    }

    #[test]
    fn gpu_commit_with_pending_residency_removal_skips_commit_and_validates() {
        use super::super::cmdlist::{CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        let Some(dev) = super::super::device() else {
            return;
        };
        let q = Queue::new_with_async_commit(ListType::Direct, "res removal gpu test", false).unwrap();
        let make_buf = |ty: u32, fill: u32| {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let r = Resource::new_committed_default(&d, &HeapProperties { Type: ty, ..Default::default() }, "res_rem_gpu").unwrap();
            if let Some(p) = r.cpu_ptr() {
                unsafe { *(p as *mut u32) = fill };
            }
            r
        };
        let up = make_buf(heap_type::UPLOAD, 0xA1B2_C3D4);
        let rb = make_buf(heap_type::READBACK, 0);
        let ephemeral = make_buf(heap_type::DEFAULT, 0);
        dev.commit_residency();

        // Drop `ephemeral` so its allocation enters `pending_removals` without marking `add_dirty`.
        drop(ephemeral);
        let commits_before = super::super::encstats::c::res_commit.load(Ordering::Relaxed);

        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.copy_buffer(&rb, 0, &up, 0, 16).unwrap();
        list.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut list]);
        Queue::flush_all_pending_cbs();

        assert_eq!(
            super::super::encstats::c::res_commit.load(Ordering::Relaxed),
            commits_before,
            "GPU submit with only pending residency removals must not run residency.commit()"
        );
        q.wait_idle();
        assert_eq!(unsafe { *(rb.cpu_ptr().unwrap() as *const u32) }, 0xA1B2_C3D4);
        // `wait_idle` explicitly drains pending removals.
        assert!(
            super::super::encstats::c::res_commit.load(Ordering::Relaxed) > commits_before,
            "wait_idle must flush pending residency removals"
        );
    }

    #[test]
    fn pass_log_deferred_commit_stamps_on_actual_flush() {
        let Some(_) = super::super::device() else {
            return;
        };
        let mut log = super::super::passtiming::PassLog::acquire().expect("pass log");
        let t_ecl = super::super::passtiming::mach_now();
        log.submitted_deferred(t_ecl, 0, 0);
        let t_actual = t_ecl.saturating_add(500);
        log.stamp_commit(t_actual);
        // Second stamp is a no-op (preserves first actual commit timestamp).
        log.stamp_commit(t_actual.saturating_add(999));
        // Cleanly release the counter-heap slice.
        drop(log);
    }

    #[test]
    fn async_commit_swaps_spare_cb_and_extra_alloc_without_blocking_on_commit_worker() {
        use super::super::cmdlist::{Barrier, CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        if super::super::device().is_none() {
            return;
        }
        let q = Queue::new_with_async_modes(
            ListType::Direct,
            "spare cb and alloc swap test",
            false,
            true,
        )
        .unwrap();
        q.set_submit_coalesce(true);
        let cw = q.commit_worker.as_ref().expect("selective ML CommitWorker").clone();

        let make_buf = |ty: u32, fill: u32| {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let r = Resource::new_committed_default(
                &d,
                &HeapProperties { Type: ty, ..Default::default() },
                "spare swap buf",
            )
            .unwrap();
            if let Some(p) = r.cpu_ptr() {
                unsafe { std::ptr::write_unaligned(p as *mut u32, fill) };
            }
            r
        };

        let up1 = make_buf(heap_type::UPLOAD, 0x1111_1111);
        let up2 = make_buf(heap_type::UPLOAD, 0x2222_2222);
        let up3 = make_buf(heap_type::UPLOAD, 0x3333_3333);
        let up4 = make_buf(heap_type::UPLOAD, 0x4444_4444);
        let mid = make_buf(heap_type::DEFAULT, 0);
        let rb = make_buf(heap_type::READBACK, 0);

        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let primary_alloc_key = Retained::as_ptr(&alloc.a) as usize;
        let mut l1 = CommandList::new(ListType::Direct).unwrap();
        let mut l2 = CommandList::new(ListType::Direct).unwrap();

        // Hold CommitWorker inside active_cbs on the ML-flagged L1 commit.
        cw.test_arm_hold();

        l1.begin(&alloc).unwrap();
        let cb1_ptr = Retained::as_ptr(&l1.cb) as usize;
        assert_eq!(l1.alloc_key(), primary_alloc_key);
        l1.copy_buffer(&mid, 0, &up1, 0, 16).unwrap();
        l1.has_ml_work = true;
        l1.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut l1]);

        // Wait until CommitWorker has popped L1 into `active_cbs` and is paused there.
        cw.test_wait_held();

        // 1) Different CommandList on the SAME CommandAllocator must rotate to an idle
        //    extra MTL4CommandAllocator without blocking on the held CommitWorker.
        l2.begin(&alloc).unwrap();
        assert_eq!(alloc.extra_alloc_count(), 1);
        assert_ne!(l2.alloc_key(), primary_alloc_key);
        let extra0_key = l2.alloc_key();
        l2.barrier_list(&[Barrier::Transition(&mid as *const Resource as usize, 0x400, 0x400)]);
        l2.copy_buffer(&mid, 0, &up2, 0, 16).unwrap();
        l2.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut l2]);

        // 2) Same CommandList (`l1`) on the SAME CommandAllocator while `cb1_ptr` +
        //    `primary_alloc_key` are still in CommitWorker and `extra0_key` is in
        //    `pending_cbs` must rotate BOTH `self.cb` (to a spare CB) and `alloc` (to a
        //    second extra allocator) with zero blocking.
        l1.begin(&alloc).unwrap();
        if !super::super::device::shader_validation_enabled() {
            assert_eq!(l1.spare_cb_count(), 1);
        }
        assert_ne!(Retained::as_ptr(&l1.cb) as usize, cb1_ptr);
        assert_eq!(alloc.extra_alloc_count(), 2);
        assert_ne!(l1.alloc_key(), primary_alloc_key);
        assert_ne!(l1.alloc_key(), extra0_key);
        l1.barrier_list(&[Barrier::Transition(&mid as *const Resource as usize, 0x400, 0x400)]);
        l1.copy_buffer(&mid, 0, &up3, 0, 16).unwrap();
        l1.barrier_list(&[Barrier::Transition(&mid as *const Resource as usize, 0x400, 0x800)]);
        l1.copy_buffer(&rb, 0, &mid, 0, 16).unwrap();
        l1.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut l1]);

        // Release CommitWorker and verify strict FIFO GPU execution order across all 3 lists.
        cw.test_release_hold();
        q.wait_idle();
        assert_eq!(
            unsafe { std::ptr::read_unaligned(rb.cpu_ptr().unwrap() as *const u32) },
            0x3333_3333,
            "spare CB + extra allocator swap must preserve strict FIFO GPU order"
        );

        // 3) Resetting `alloc` while a CB recorded on an extra allocator is still buffered
        //    in `pending_cbs` must flush `pending_cbs` before resetting all allocators.
        alloc.reset();
        cw.test_arm_hold();
        l1.begin(&alloc).unwrap();
        l1.copy_buffer(&mid, 0, &up1, 0, 16).unwrap();
        l1.has_ml_work = true;
        l1.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut l1]);
        cw.test_wait_held();

        l2.begin(&alloc).unwrap();
        assert_ne!(l2.alloc_key(), primary_alloc_key);
        // Must reuse an existing extra allocator rather than growing beyond 2.
        assert_eq!(alloc.extra_alloc_count(), 2);
        l2.barrier_list(&[Barrier::Transition(&mid as *const Resource as usize, 0x400, 0x400)]);
        l2.copy_buffer(&rb, 0, &up4, 0, 16).unwrap();
        l2.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut l2]);
        assert!(q.has_pending_cbs.load(Ordering::Acquire));

        cw.test_release_hold();
        // Calling `alloc.reset()` immediately must flush `l2` (on extra_alloc) and wait
        // for `CommitWorker` before resetting `alloc.a` and all `extra_allocs`.
        alloc.reset();
        assert!(
            !q.has_pending_cbs.load(Ordering::Acquire),
            "CommandAllocator::reset must flush buffered CBs recorded on extra allocators"
        );
        q.wait_idle();
        assert_eq!(
            unsafe { std::ptr::read_unaligned(rb.cpu_ptr().unwrap() as *const u32) },
            0x4444_4444
        );
    }

    #[test]
    fn copy_queue_offloads_when_residency_add_would_block_behind_ml_commit() {
        use super::super::cmdlist::{CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        let Some(dev) = super::super::device() else {
            return;
        };
        dev.commit_residency();

        let direct = Queue::new_with_async_modes(
            ListType::Direct,
            "copy offload ml direct",
            false,
            true,
        )
        .unwrap();
        let copy =
            Queue::new_with_async_modes(ListType::Copy, "copy offload ml copy", false, true)
                .unwrap();
        direct.set_submit_coalesce(true);
        let cw = direct.commit_worker.as_ref().expect("selective ML worker").clone();
        let copy_cw = copy.commit_worker.as_ref().expect("lazy copy worker").clone();
        assert!(!copy_cw.is_started());

        let make_buf = |ty: u32, fill: u32| {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let r = Resource::new_committed_default(
                &d,
                &HeapProperties { Type: ty, ..Default::default() },
                "copy offload ml buf",
            )
            .unwrap();
            if let Some(p) = r.cpu_ptr() {
                unsafe { std::ptr::write_unaligned(p as *mut u32, fill) };
            }
            r
        };
        let up = make_buf(heap_type::UPLOAD, 0xCAFE_BABE);
        let rb = make_buf(heap_type::READBACK, 0);
        let d_up = make_buf(heap_type::UPLOAD, 0xDEAD_BEEF);
        let d_rb = make_buf(heap_type::READBACK, 0);

        let d_alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut d_cl = CommandList::new(ListType::Direct).unwrap();
        let c_alloc = CommandAllocator::new(ListType::Copy).unwrap();
        let mut c_cl = CommandList::new(ListType::Copy).unwrap();

        // Pause the Direct CommitWorker before it enters `with_committed_residency_mode`
        // so `GLOBAL_INFLIGHT_ML_OPS > 0` while `residency_ml_commit_active()` is still false.
        cw.test_arm_hold();
        d_cl.begin(&d_alloc).unwrap();
        d_cl.copy_buffer(&d_rb, 0, &d_up, 0, 16).unwrap();
        d_cl.has_ml_work = true;
        d_cl.close().unwrap();
        let _ = direct.execute_command_lists(&mut [&mut d_cl]);
        cw.test_wait_held();
        assert!(GLOBAL_INFLIGHT_ML_OPS.load(Ordering::Acquire) > 0);
        assert!(!dev.residency_ml_commit_active());

        let probe_buf = dev
            .dev
            .newBufferWithLength_options(256, MTLResourceOptions::StorageModeShared)
            .expect("probe buffer");
        let probe_alloc = ProtocolObject::from_ref(&*probe_buf);
        dev.add_resident(probe_alloc);
        assert!(dev.has_pending_residency_add());

        c_cl.begin(&c_alloc).unwrap();
        c_cl.copy_buffer(&rb, 0, &up, 0, 16).unwrap();
        c_cl.close().unwrap();
        let _ = copy.submit_immediate_list(&mut c_cl);
        assert!(
            copy_cw.is_started(),
            "Copy queue must offload to its lazy CommitWorker when a residency add overlaps an ML commit"
        );

        cw.test_release_hold();
        copy.wait_idle();
        direct.wait_idle();
        assert_eq!(
            unsafe { std::ptr::read_unaligned(rb.cpu_ptr().unwrap() as *const u32) },
            0xCAFE_BABE
        );
        dev.remove_resident(probe_alloc);
        dev.commit_residency();
        assert_eq!(GLOBAL_INFLIGHT_ML_OPS.load(Ordering::Acquire), 0);
    }

    #[test]
    fn present_alloc_key_and_many_extra_allocs_avoid_blocking_on_commit_worker() {
        use super::super::cmdlist::{Barrier, CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        if super::super::device().is_none() {
            return;
        }
        if async_ml_commit() {
            assert!(
                !super::super::temporal_queue::preferred(),
                "inline MTL4FXTemporalScaler should stay preferred when async ML commit offload is enabled"
            );
        }

        // Avoid "present"/"swapchain" in the label so the queue acts as a main Direct queue.
        let q = Queue::new_with_async_modes(
            ListType::Direct,
            "alloc key and overflow rotate test",
            false,
            true,
        )
        .unwrap();
        q.set_submit_coalesce(true);
        let cw = q.commit_worker.as_ref().expect("selective ML worker").clone();

        let make_buf = |ty: u32, fill: u32| {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let r = Resource::new_committed_default(
                &d,
                &HeapProperties { Type: ty, ..Default::default() },
                "overflow rotate buf",
            )
            .unwrap();
            if let Some(p) = r.cpu_ptr() {
                unsafe { std::ptr::write_unaligned(p as *mut u32, fill) };
            }
            r
        };
        let uploads: Vec<Resource> =
            (1u32..=8).map(|i| make_buf(heap_type::UPLOAD, 0x1000_0000 + i)).collect();
        let mid = make_buf(heap_type::DEFAULT, 0);
        let rb = make_buf(heap_type::READBACK, 0);

        let ml_alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut ml_cl = CommandList::new(ListType::Direct).unwrap();
        let tracked_alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut tracked_cl = CommandList::new(ListType::Direct).unwrap();
        let probe_cl = CommandList::new(ListType::Direct).unwrap();

        cw.test_arm_hold();
        ml_cl.begin(&ml_alloc).unwrap();
        ml_cl.copy_buffer(&mid, 0, &uploads[0], 0, 16).unwrap();
        ml_cl.has_ml_work = true;
        ml_cl.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut ml_cl]);
        cw.test_wait_held();

        tracked_cl.begin(&tracked_alloc).unwrap();
        tracked_cl.close().unwrap();
        let tracked_key = Retained::as_ptr(&tracked_alloc.a) as usize;
        let _ = q.submit_unplaced_present_with_alloc(&tracked_cl.cb, tracked_key);

        let busy = Queue::prepare_begin_busy_keys(&probe_cl.cb, 0);
        assert!(
            !busy.any_unknown_alloc,
            "tracked unplaced submit must not poison busy-key snapshot with unknown alloc"
        );
        assert!(
            busy.allocs.contains(tracked_key),
            "tracked unplaced submit must record its allocator key"
        );

        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l_rot = CommandList::new(ListType::Direct).unwrap();
        for up in &uploads {
            l_rot.begin(&alloc).unwrap();
            l_rot.barrier_list(&[Barrier::Transition(&mid as *const Resource as usize, 0x400, 0x400)]);
            l_rot.copy_buffer(&mid, 0, up, 0, 16).unwrap();
            if std::ptr::eq(up, uploads.last().unwrap()) {
                l_rot.barrier_list(&[Barrier::Transition(&mid as *const Resource as usize, 0x400, 0x800)]);
                l_rot.copy_buffer(&rb, 0, &mid, 0, 16).unwrap();
            }
            l_rot.close().unwrap();
            let _ = q.execute_command_lists(&mut [&mut l_rot]);
        }
        assert!(
            alloc.extra_alloc_count() >= 5,
            "allocator must rotate past legacy MAX_EXTRA_ALLOCS=4 cap (got {})",
            alloc.extra_alloc_count()
        );

        cw.test_release_hold();
        q.wait_idle();
        assert_eq!(
            unsafe { std::ptr::read_unaligned(rb.cpu_ptr().unwrap() as *const u32) },
            0x1000_0008,
            "8-way rotated overflow CBs must preserve strict FIFO GPU order"
        );
    }

    #[test]
    fn ml_batch_flushes_prior_pending_non_ml_cbs_separately() {
        use super::super::cmdlist::{Barrier, CommandAllocator, CommandList};
        use super::super::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        if super::super::device().is_none() {
            return;
        }
        let q = Queue::new_with_async_modes(
            ListType::Direct,
            "ml flush prior test",
            false,
            true,
        )
        .unwrap();
        q.set_submit_coalesce(true);
        let cw = q.commit_worker.as_ref().expect("selective ML worker").clone();

        let make_buf = |ty: u32, fill: u32| {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let r = Resource::new_committed_default(
                &d,
                &HeapProperties { Type: ty, ..Default::default() },
                "ml flush prior buf",
            )
            .unwrap();
            if let Some(p) = r.cpu_ptr() {
                unsafe { std::ptr::write_unaligned(p as *mut u32, fill) };
            }
            r
        };
        let up0 = make_buf(heap_type::UPLOAD, 0xAAAA_5555);
        let up1 = make_buf(heap_type::UPLOAD, 0xBBBB_6666);
        let mid = make_buf(heap_type::DEFAULT, 0);
        let rb = make_buf(heap_type::READBACK, 0);

        let a0 = CommandAllocator::new(ListType::Direct).unwrap();
        let a1 = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l0 = CommandList::new(ListType::Direct).unwrap();
        let mut l1 = CommandList::new(ListType::Direct).unwrap();

        l0.begin(&a0).unwrap();
        l0.copy_buffer(&mid, 0, &up0, 0, 16).unwrap();
        l0.close().unwrap();

        let calls0 = TEST_COMMIT_CALLS.load(Ordering::Relaxed);
        let _ = q.execute_command_lists(&mut [&mut l0]);
        assert!(q.has_pending_cbs.load(Ordering::Acquire));
        assert_eq!(TEST_COMMIT_CALLS.load(Ordering::Relaxed) - calls0, 0);
        assert!(!cw.is_started());

        l1.begin(&a1).unwrap();
        l1.barrier_list(&[Barrier::Transition(&mid as *const Resource as usize, 0x400, 0x400)]);
        l1.copy_buffer(&mid, 0, &up1, 0, 16).unwrap();
        l1.barrier_list(&[Barrier::Transition(&mid as *const Resource as usize, 0x400, 0x800)]);
        l1.copy_buffer(&rb, 0, &mid, 0, 16).unwrap();
        l1.has_ml_work = true;
        l1.close().unwrap();

        let _ = q.execute_command_lists(&mut [&mut l1]);
        assert!(!q.has_pending_cbs.load(Ordering::Acquire));
        assert_eq!(
            TEST_COMMIT_CALLS.load(Ordering::Relaxed) - calls0,
            2,
            "prior buffered non-ML CBs must flush separately before the ML batch"
        );
        assert!(cw.is_started());

        q.wait_idle();
        assert_eq!(
            unsafe { std::ptr::read_unaligned(rb.cpu_ptr().unwrap() as *const u32) },
            0xBBBB_6666
        );
    }
}

