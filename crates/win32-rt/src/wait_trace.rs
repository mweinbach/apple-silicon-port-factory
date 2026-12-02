//! Inexpensive opt-in bounded wait-to-wake causality tracer.
//!
//! Disabled by default (`PORT_WAIT_TRACE=0`): hot wait/signal fast paths pay a
//! single relaxed `AtomicU8` load and branch when off.
//!
//! When enabled (`PORT_WAIT_TRACE=1` or `PORT_WAIT_TRACE_OUT=<path>`), each
//! active thread lazily registers a fixed-size per-thread seqlock ring buffer
//! (zero global locks, zero heap allocations on steady-state wait/signal paths).
//! Records capture:
//! - Blocking waits and their outcomes (signaled, spun, timed out, APC, abandoned,
//!   or tight fence poll backoff) with monotonic `CLOCK_UPTIME_RAW` timestamps.
//! - Signals/wakes with direct signaler handoff where available and object-level
//!   monotonic sequence stamps for spin/race correlation.
//! - Stable object identity with reuse protection: globally monotonic 64-bit IDs
//!   for kernel objects, fences, and storage queues, plus generation counters for
//!   guest-address primitives (`CRITICAL_SECTION`, `SRWLOCK`, `CONDITION_VARIABLE`,
//!   `INIT_ONCE`, `WaitOnAddress`).
//! - Generic thread role (`main`, `render`, `submit`, `jobs`, `io`, `audio`,
//!   `gpu_feedback`, `dstorage`, `host_runtime`, `other`) and existing frame ID.
//! - Queue/fence, swapchain-latency, and DirectStorage readiness events that link
//!   to waiting threads.
//!
//! On a frame hitch or live stall (cold path), [`analyze_frame_waits`] walks the
//! frame producer's wait intervals, resolves direct and transitive signalers,
//! links GPU fence / swapchain / storage readiness, and explicitly reports
//! uncertainty whenever a chain cannot be resolved (e.g. ring overflow,
//! concurrent signal ambiguity, or an upstream thread without a traced wait).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Opt-in toggle
// ---------------------------------------------------------------------------

/// `0` = uninitialized, `1` = disabled, `2` = enabled.
static ENABLED_STATE: AtomicU8 = AtomicU8::new(0);

#[cold]
#[inline(never)]
fn init_enabled_cold() -> bool {
    let from_flag = std::env::var("PORT_WAIT_TRACE")
        .ok()
        .is_some_and(|v| {
            let t = v.trim();
            !t.is_empty() && t != "0" && !t.eq_ignore_ascii_case("false") && !t.eq_ignore_ascii_case("off")
        });
    let from_out = std::env::var_os("PORT_WAIT_TRACE_OUT")
        .is_some_and(|v| !v.is_empty() && v != "0");
    let on = from_flag || from_out;
    let state = if on { 2 } else { 1 };
    let _ = ENABLED_STATE.compare_exchange(0, state, Ordering::AcqRel, Ordering::Acquire);
    ENABLED_STATE.load(Ordering::Acquire) == 2
}

/// Fast check for whether the opt-in bounded wait-to-wake trace is active.
/// Steady-state cost when disabled: one relaxed byte load.
#[inline(always)]
pub fn enabled() -> bool {
    match ENABLED_STATE.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => init_enabled_cold(),
    }
}

/// Optional JSONL file path for structured hitch wait-trace output (`PORT_WAIT_TRACE_OUT`).
pub fn jsonl_output_path() -> Option<&'static std::path::PathBuf> {
    static OUT: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    OUT.get_or_init(|| {
        std::env::var_os("PORT_WAIT_TRACE_OUT")
            .filter(|v| !v.is_empty() && v != "0")
            .map(std::path::PathBuf::from)
    })
    .as_ref()
}

/// Programmatically toggle wait tracing (used by tests and diagnostics).
/// Returns the previous enabled state.
pub fn set_enabled(on: bool) -> bool {
    let prev = ENABLED_STATE.swap(if on { 2 } else { 1 }, Ordering::AcqRel);
    prev == 2
}

// ---------------------------------------------------------------------------
// Stable object identity + reuse protection
// ---------------------------------------------------------------------------

static NEXT_OBJECT_ID: AtomicU64 = AtomicU64::new(1);

/// Allocate a globally unique, never-reused 64-bit identity for a kernel object,
/// D3D12 fence, or storage queue.
#[inline]
pub fn next_object_id() -> u64 {
    NEXT_OBJECT_ID.fetch_add(1, Ordering::Relaxed)
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WaitObjKind {
    Unknown = 0,
    EventAuto = 1,
    EventManual = 2,
    Semaphore = 3,
    Mutex = 4,
    WaitableTimer = 5,
    Thread = 6,
    Process = 7,
    MsgQueue = 8,
    CriticalSection = 9,
    SrwLock = 10,
    CondVar = 11,
    Address = 12,
    InitOnce = 13,
    Fence = 14,
    SwapchainLatency = 15,
    Iocp = 16,
    CsFlush = 17,
    MultiWait = 18,
    Sleep = 19,
}

impl WaitObjKind {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::EventAuto,
            2 => Self::EventManual,
            3 => Self::Semaphore,
            4 => Self::Mutex,
            5 => Self::WaitableTimer,
            6 => Self::Thread,
            7 => Self::Process,
            8 => Self::MsgQueue,
            9 => Self::CriticalSection,
            10 => Self::SrwLock,
            11 => Self::CondVar,
            12 => Self::Address,
            13 => Self::InitOnce,
            14 => Self::Fence,
            15 => Self::SwapchainLatency,
            16 => Self::Iocp,
            17 => Self::CsFlush,
            18 => Self::MultiWait,
            19 => Self::Sleep,
            _ => Self::Unknown,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::EventAuto => "EventAuto",
            Self::EventManual => "EventManual",
            Self::Semaphore => "Semaphore",
            Self::Mutex => "Mutex",
            Self::WaitableTimer => "Timer",
            Self::Thread => "Thread",
            Self::Process => "Process",
            Self::MsgQueue => "MsgQueue",
            Self::CriticalSection => "CriticalSection",
            Self::SrwLock => "SRWLock",
            Self::CondVar => "CondVar",
            Self::Address => "Address",
            Self::InitOnce => "InitOnce",
            Self::Fence => "Fence",
            Self::SwapchainLatency => "SwapchainLatency",
            Self::Iocp => "IOCP",
            Self::CsFlush => "CsFlush",
            Self::MultiWait => "MultiWait",
            Self::Sleep => "Sleep",
        }
    }

    pub const fn is_guest_address_kind(self) -> bool {
        matches!(
            self,
            Self::CriticalSection | Self::SrwLock | Self::CondVar | Self::Address | Self::InitOnce
        )
    }

    pub const fn is_lock_kind(self) -> bool {
        matches!(self, Self::CriticalSection | Self::SrwLock | Self::Mutex)
    }
}

/// Stable object key combining type tag, stable ID (or guest address), and
/// reuse-protection generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ObjectKey {
    pub kind: WaitObjKind,
    pub id: u64,
    pub gen: u32,
}

impl ObjectKey {
    #[inline(always)]
    pub const fn kernel(kind: WaitObjKind, id: u64) -> Self {
        Self { kind, id, gen: 0 }
    }

    #[inline(always)]
    pub const fn with_gen(kind: WaitObjKind, id: u64, gen: u32) -> Self {
        Self { kind, id, gen }
    }
}

const ADDR_GEN_SLOTS: usize = 4096;
static ADDR_GEN: [AtomicU32; ADDR_GEN_SLOTS] = [const { AtomicU32::new(1) }; ADDR_GEN_SLOTS];

#[inline(always)]
fn addr_gen_slot(kind: WaitObjKind, addr: usize) -> usize {
    let mixed = (addr as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ ((kind as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
    ((mixed >> 52) as usize) & (ADDR_GEN_SLOTS - 1)
}

/// Current reuse-protection generation for a guest-memory sync primitive at `addr`.
#[inline(always)]
pub fn addr_gen(kind: WaitObjKind, addr: usize) -> u32 {
    ADDR_GEN[addr_gen_slot(kind, addr)].load(Ordering::Acquire)
}

/// Advance the reuse-protection generation when a guest-memory sync primitive is
/// initialized or deleted (`InitializeCriticalSection*`, `DeleteCriticalSection`,
/// `InitializeSRWLock`, `InitializeConditionVariable`, `InitOnceInitialize`).
/// No-op when wait tracing is disabled.
#[inline(always)]
pub fn bump_addr_gen(kind: WaitObjKind, addr: usize) {
    if enabled() {
        let slot = addr_gen_slot(kind, addr);
        let next = ADDR_GEN[slot].fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        if next == 0 {
            ADDR_GEN[slot].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Optional human-readable metadata for notable waitable objects (bounded table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObjMeta {
    Named(String),
    SwapchainLatency(u64),
    Iocp,
    DStorageQueue(String),
    DStorageCustomDecomp,
    DStorageError,
    AudioEvent,
    Thread(u32),
}

const MAX_OBJ_META_ENTRIES: usize = 8192;

struct ObjMetaTable {
    map: HashMap<u64, ObjMeta>,
    order: std::collections::VecDeque<u64>,
}

fn obj_meta_table() -> &'static Mutex<ObjMetaTable> {
    static TBL: OnceLock<Mutex<ObjMetaTable>> = OnceLock::new();
    TBL.get_or_init(|| {
        Mutex::new(ObjMetaTable {
            map: HashMap::new(),
            order: std::collections::VecDeque::new(),
        })
    })
}

/// Register descriptive metadata for an `obj_id` (bounded FIFO eviction).
pub fn register_obj_meta(obj_id: u64, meta: ObjMeta) {
    if obj_id == 0 {
        return;
    }
    let mut g = crate::thread::defer_lock(obj_meta_table());
    if let std::collections::hash_map::Entry::Occupied(mut e) = g.map.entry(obj_id) {
        e.insert(meta);
        return;
    }
    if g.map.len() >= MAX_OBJ_META_ENTRIES {
        if let Some(evict) = g.order.pop_front() {
            g.map.remove(&evict);
        }
    }
    g.order.push_back(obj_id);
    g.map.insert(obj_id, meta);
}

pub fn lookup_obj_meta(obj_id: u64) -> Option<ObjMeta> {
    if obj_id == 0 {
        return None;
    }
    let g = crate::thread::defer_lock(obj_meta_table());
    g.map.get(&obj_id).cloned()
}

// ---------------------------------------------------------------------------
// Generic thread role classification (game-agnostic)
// ---------------------------------------------------------------------------

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThreadRole {
    Main = 0,
    Render = 1,
    Submit = 2,
    Jobs = 3,
    Io = 4,
    Audio = 5,
    GpuFeedback = 6,
    DStorage = 7,
    HostRuntime = 8,
    Other = 9,
}

impl ThreadRole {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Main,
            1 => Self::Render,
            2 => Self::Submit,
            3 => Self::Jobs,
            4 => Self::Io,
            5 => Self::Audio,
            6 => Self::GpuFeedback,
            7 => Self::DStorage,
            8 => Self::HostRuntime,
            _ => Self::Other,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Render => "render",
            Self::Submit => "submit",
            Self::Jobs => "jobs",
            Self::Io => "io",
            Self::Audio => "audio",
            Self::GpuFeedback => "gpu_feedback",
            Self::DStorage => "dstorage",
            Self::HostRuntime => "host_runtime",
            Self::Other => "other",
        }
    }
}

/// Bit 31 marks synthetic thread IDs assigned to host-only OS threads (no Win32 TEB).
pub const HOST_TID_FLAG: u32 = 0x8000_0000;
static NEXT_HOST_TID: AtomicU32 = AtomicU32::new(1);

#[inline]
pub fn is_host_tid(tid: u32) -> bool {
    (tid & HOST_TID_FLAG) != 0
}

/// Classify a thread into a generic, game-agnostic role using OS metadata and
/// observed graphics activity.
pub fn classify_thread_role(
    tid: u32,
    name: &str,
    start_address: usize,
    sibling_count: usize,
    initial_tid: u32,
    present_tid: u32,
    submit_tid: u32,
    is_host: bool,
) -> ThreadRole {
    let lower = name.to_ascii_lowercase();
    if is_host {
        if lower.contains("d3d12-metal-cs")
            || lower.contains("d3d12-metal-commit")
            || lower.contains("submit")
        {
            return ThreadRole::Submit;
        }
        if lower.contains("shared_event_listener")
            || lower.contains("mtl")
            || lower.contains("metal")
        {
            return ThreadRole::GpuFeedback;
        }
        if lower.contains("dstorage") {
            return ThreadRole::DStorage;
        }
        if lower.contains("audio") || lower.contains("coreaudio") || lower.contains("xaudio") {
            return ThreadRole::Audio;
        }
        return ThreadRole::HostRuntime;
    }
    if lower.contains("submit")
        || lower.contains("cmdqueue")
        || lower.contains("command queue")
        || lower.contains("present")
    {
        return ThreadRole::Submit;
    }
    if lower.contains("render")
        || lower.contains("gfx")
        || lower.contains("d3d")
        || lower.contains("rhi")
    {
        return ThreadRole::Render;
    }
    if lower.contains("audio")
        || lower.contains("sound")
        || lower.contains("wwise")
        || lower.contains("fmod")
        || lower.contains("xaudio")
        || lower.contains("mixer")
        || lower.contains("bink")
    {
        return ThreadRole::Audio;
    }
    if lower.contains("io")
        || lower.contains("stream")
        || lower.contains("disk")
        || lower.contains("file")
        || lower.contains("archive")
        || lower.contains("asset")
        || lower.contains("loading")
    {
        return ThreadRole::Io;
    }
    if lower.contains("job")
        || lower.contains("worker")
        || lower.contains("task")
        || lower.contains("pool")
        || lower.contains("fiber")
        || lower.contains("async")
        || lower.contains("pipeline")
        || lower.contains("compile")
        || lower.contains("physics")
    {
        return ThreadRole::Jobs;
    }
    if tid != 0 && tid == present_tid && tid != initial_tid {
        return ThreadRole::Render;
    }
    if tid != 0 && tid == submit_tid && tid != initial_tid && tid != present_tid {
        return ThreadRole::Submit;
    }
    if (tid != 0 && tid == initial_tid)
        || lower.contains("main")
        || lower.contains("message")
        || lower.contains("gamethread")
    {
        return ThreadRole::Main;
    }
    if start_address != 0 && sibling_count >= 3 {
        return ThreadRole::Jobs;
    }
    ThreadRole::Other
}

fn current_os_thread_name() -> String {
    if let Some(n) = std::thread::current().name() {
        if !n.is_empty() {
            return n.to_string();
        }
    }
    #[cfg(target_vendor = "apple")]
    {
        let mut buf = [0u8; 64];
        let rc = unsafe {
            libc::pthread_getname_np(libc::pthread_self(), buf.as_mut_ptr() as *mut libc::c_char, buf.len())
        };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if end > 0 {
                return String::from_utf8_lossy(&buf[..end]).into_owned();
            }
        }
    }
    String::new()
}

// ---------------------------------------------------------------------------
// Signal source, wake confidence, wait outcome, and handoff structs
// ---------------------------------------------------------------------------

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalSource {
    Unknown = 0,
    GuestApi = 1,
    GpuFence = 2,
    CpuFence = 3,
    SwapchainLatency = 4,
    DStorageEvent = 5,
    DStorageFence = 6,
    DStorageDecomp = 7,
    FileIo = 8,
    Timer = 9,
    Audio = 10,
    ThreadExit = 11,
    UserMessage = 12,
    Apc = 13,
    CsThread = 14,
}

impl SignalSource {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::GuestApi,
            2 => Self::GpuFence,
            3 => Self::CpuFence,
            4 => Self::SwapchainLatency,
            5 => Self::DStorageEvent,
            6 => Self::DStorageFence,
            7 => Self::DStorageDecomp,
            8 => Self::FileIo,
            9 => Self::Timer,
            10 => Self::Audio,
            11 => Self::ThreadExit,
            12 => Self::UserMessage,
            13 => Self::Apc,
            14 => Self::CsThread,
            _ => Self::Unknown,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::GuestApi => "GuestApi",
            Self::GpuFence => "GpuFence",
            Self::CpuFence => "CpuFence",
            Self::SwapchainLatency => "SwapchainLatency",
            Self::DStorageEvent => "DStorageEvent",
            Self::DStorageFence => "DStorageFence",
            Self::DStorageDecomp => "DStorageDecomp",
            Self::FileIo => "FileIo",
            Self::Timer => "Timer",
            Self::Audio => "Audio",
            Self::ThreadExit => "ThreadExit",
            Self::UserMessage => "UserMessage",
            Self::Apc => "Apc",
            Self::CsThread => "CsThread",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeConfidence {
    None = 0,
    DirectHandoff = 1,
    ExactSeqMatch = 2,
    TimestampMatch = 3,
    ConcurrentAmbiguous = 4,
    Unresolved = 5,
}

impl WakeConfidence {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::DirectHandoff,
            2 => Self::ExactSeqMatch,
            3 => Self::TimestampMatch,
            4 => Self::ConcurrentAmbiguous,
            5 => Self::Unresolved,
            _ => Self::None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::DirectHandoff => "direct",
            Self::ExactSeqMatch => "exact_seq",
            Self::TimestampMatch => "timestamp_match",
            Self::ConcurrentAmbiguous => "concurrent_ambiguous",
            Self::Unresolved => "unresolved",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitOutcome {
    Signaled = 1,
    SignaledSpun = 2,
    SignaledImmediate = 3,
    TimedOut = 4,
    ApcInterrupted = 5,
    Abandoned = 6,
    Failed = 7,
    FencePollBackoff = 8,
}

impl WaitOutcome {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Signaled,
            2 => Self::SignaledSpun,
            3 => Self::SignaledImmediate,
            4 => Self::TimedOut,
            5 => Self::ApcInterrupted,
            6 => Self::Abandoned,
            7 => Self::Failed,
            8 => Self::FencePollBackoff,
            _ => Self::Failed,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Signaled => "signaled",
            Self::SignaledSpun => "signaled_spun",
            Self::SignaledImmediate => "signaled_imm",
            Self::TimedOut => "timed_out",
            Self::ApcInterrupted => "apc",
            Self::Abandoned => "abandoned",
            Self::Failed => "failed",
            Self::FencePollBackoff => "fence_poll_backoff",
        }
    }
}

/// Wait-call metadata flags stored in `TraceRecord`.
pub const WAIT_FLAG_WAIT_ALL: u8 = 1 << 0;
pub const WAIT_FLAG_MULTI_OBJ: u8 = 1 << 1;
pub const WAIT_FLAG_ALERTABLE: u8 = 1 << 2;
pub const WAIT_FLAG_HAD_TIMEOUT: u8 = 1 << 3;
pub const WAIT_FLAG_SPUN: u8 = 1 << 4;
pub const WAIT_FLAG_WAIT_MORPHED: u8 = 1 << 5;
pub const WAIT_FLAG_SELF_UNLINKED: u8 = 1 << 6;

/// Context describing why a synchronization object is being signaled.
#[derive(Clone, Copy, Debug)]
pub struct SignalContext {
    pub source: SignalSource,
    pub source_id: u64,
    pub source_val: u64,
}

impl SignalContext {
    #[inline(always)]
    pub const fn guest_api() -> Self {
        Self { source: SignalSource::GuestApi, source_id: 0, source_val: 0 }
    }

    #[inline(always)]
    pub const fn gpu_fence(fence_id: u64, value: u64) -> Self {
        Self { source: SignalSource::GpuFence, source_id: fence_id, source_val: value }
    }

    #[inline(always)]
    pub const fn cpu_fence(fence_id: u64, value: u64) -> Self {
        Self { source: SignalSource::CpuFence, source_id: fence_id, source_val: value }
    }

    #[inline(always)]
    pub const fn swapchain_latency(swapchain_id: u64, timeline_value: u64) -> Self {
        Self {
            source: SignalSource::SwapchainLatency,
            source_id: swapchain_id,
            source_val: timeline_value,
        }
    }

    #[inline(always)]
    pub const fn dstorage_event(queue_id: u64, detail: u64) -> Self {
        Self { source: SignalSource::DStorageEvent, source_id: queue_id, source_val: detail }
    }

    #[inline(always)]
    pub const fn dstorage_fence(queue_id: u64, value: u64) -> Self {
        Self { source: SignalSource::DStorageFence, source_id: queue_id, source_val: value }
    }

    #[inline(always)]
    pub const fn dstorage_decomp(queue_id: u64) -> Self {
        Self { source: SignalSource::DStorageDecomp, source_id: queue_id, source_val: 0 }
    }

    #[inline(always)]
    pub const fn file_io(io_id: u64) -> Self {
        Self { source: SignalSource::FileIo, source_id: io_id, source_val: 0 }
    }

    #[inline(always)]
    pub const fn timer(timer_id: u64) -> Self {
        Self { source: SignalSource::Timer, source_id: timer_id, source_val: 0 }
    }

    #[inline(always)]
    pub const fn audio() -> Self {
        Self { source: SignalSource::Audio, source_id: 0, source_val: 0 }
    }

    #[inline(always)]
    pub const fn thread_exit(tid: u32) -> Self {
        Self { source: SignalSource::ThreadExit, source_id: tid as u64, source_val: 0 }
    }

    #[inline(always)]
    pub const fn user_message() -> Self {
        Self { source: SignalSource::UserMessage, source_id: 0, source_val: 0 }
    }

    #[inline(always)]
    pub const fn apc() -> Self {
        Self { source: SignalSource::Apc, source_id: 0, source_val: 0 }
    }

    #[inline(always)]
    pub const fn cs_thread(job_seq: u64) -> Self {
        Self { source: SignalSource::CsThread, source_id: job_seq, source_val: 0 }
    }
}

/// Signaler handoff payload stored directly on a popped waiter node (`LocalNode`,
/// `WaitNode`) or on a kernel object's lock-free [`LastSignalStamp`].
#[derive(Clone, Copy, Debug, Default)]
pub struct WakeInfo {
    pub waker_tid: u32,
    pub waker_role: u8,
    pub source: u8,
    pub confidence: u8,
    pub signal_seq: u64,
    pub signal_ns: u64,
    pub source_id: u64,
    pub source_val: u64,
    pub obj_id: u64,
}

impl WakeInfo {
    #[inline(always)]
    pub const fn empty() -> Self {
        Self {
            waker_tid: 0,
            waker_role: ThreadRole::Other as u8,
            source: SignalSource::Unknown as u8,
            confidence: WakeConfidence::None as u8,
            signal_seq: 0,
            signal_ns: 0,
            source_id: 0,
            source_val: 0,
            obj_id: 0,
        }
    }

    #[inline(always)]
    pub const fn is_present(&self) -> bool {
        self.signal_ns != 0 || self.waker_tid != 0 || self.source != 0
    }
}

/// Lock-free atomic stamp embedded in waitable objects (`Event`, `Semaphore`,
/// `MutexObj`, `WaitableTimer`, `ThreadObj`) to record the latest
/// signal without mutexes or unsafe memory accesses.
///
/// Only touched when [`enabled()`] is `true`; zero traffic on the normal fast path.
pub struct LastSignalStamp {
    /// Upper bits count committed publications. The low bit marks a writer in progress.
    seqlock: AtomicU64,
    /// Packed thread ID, role, signal source, and handoff confidence.
    meta: AtomicU64,
    signal_ns: AtomicU64,
    source_id: AtomicU64,
    source_val: AtomicU64,
    obj_id: AtomicU64,
}

impl LastSignalStamp {
    pub const fn new() -> Self {
        Self {
            seqlock: AtomicU64::new(0),
            meta: AtomicU64::new(0),
            signal_ns: AtomicU64::new(0),
            source_id: AtomicU64::new(0),
            source_val: AtomicU64::new(0),
            obj_id: AtomicU64::new(0),
        }
    }

    #[inline(always)]
    pub fn current_seq(&self) -> u64 {
        self.seqlock.load(Ordering::Acquire) >> 1
    }

    /// Increment the object's signal sequence and publish `info` atomically.
    /// Returns the assigned monotonic `signal_seq`.
    pub fn publish(&self, info: &mut WakeInfo) -> u64 {
        let seq = self.write(info, None);
        info.signal_seq = seq;
        seq
    }

    fn write(&self, info: &WakeInfo, forwarded_seq: Option<&AtomicU64>) -> u64 {
        // Multiple threads may signal the same object concurrently; acquire the
        // seqlock write slot via CAS on even -> odd so writers never corrupt each other.
        let mut s = self.seqlock.load(Ordering::Relaxed);
        loop {
            if (s & 1) != 0 {
                std::hint::spin_loop();
                s = self.seqlock.load(Ordering::Relaxed);
                continue;
            }
            match self
                .seqlock
                .compare_exchange_weak(s, s.wrapping_add(1), Ordering::Acquire, Ordering::Relaxed)
            {
                Ok(_) => break,
                Err(cur) => s = cur,
            }
        }
        // A reader that observes a payload store must also observe the odd version
        // at its validation load, or a later committed version.
        std::sync::atomic::fence(Ordering::Release);
        let committed = s.wrapping_add(2);
        let mut packed_meta = (info.waker_tid as u64)
            | ((info.waker_role as u64) << 32)
            | ((info.source as u64) << 40);
        if let Some(slot) = forwarded_seq {
            slot.store(info.signal_seq, Ordering::Relaxed);
            packed_meta |= (info.confidence as u64) << 48;
        }
        self.meta.store(packed_meta, Ordering::Relaxed);
        self.signal_ns.store(info.signal_ns, Ordering::Relaxed);
        self.source_id.store(info.source_id, Ordering::Relaxed);
        self.source_val.store(info.source_val, Ordering::Relaxed);
        self.obj_id.store(info.obj_id, Ordering::Relaxed);
        self.seqlock.store(committed, Ordering::Release);
        committed >> 1
    }

    /// Lock-free consistent read of the most recently published signal stamp.
    pub fn snapshot(&self) -> Option<WakeInfo> {
        self.read_after(0, None)
    }

    fn read_after(&self, previous: u64, forwarded_seq: Option<&AtomicU64>) -> Option<WakeInfo> {
        for _ in 0..8 {
            let s1 = self.seqlock.load(Ordering::Acquire);
            if s1 == 0 {
                return None;
            }
            if (s1 & 1) != 0 {
                std::hint::spin_loop();
                continue;
            }
            let version = s1 >> 1;
            if version == previous {
                return None;
            }
            let signal_seq = forwarded_seq.map_or(version, |slot| slot.load(Ordering::Relaxed));
            let packed_meta = self.meta.load(Ordering::Relaxed);
            let signal_ns = self.signal_ns.load(Ordering::Relaxed);
            let source_id = self.source_id.load(Ordering::Relaxed);
            let source_val = self.source_val.load(Ordering::Relaxed);
            let obj_id = self.obj_id.load(Ordering::Relaxed);
            std::sync::atomic::fence(Ordering::Acquire);
            let s2 = self.seqlock.load(Ordering::Acquire);
            if s1 == s2 {
                return Some(WakeInfo {
                    waker_tid: packed_meta as u32,
                    waker_role: (packed_meta >> 32) as u8,
                    source: (packed_meta >> 40) as u8,
                    confidence: (packed_meta >> 48) as u8,
                    signal_seq,
                    signal_ns,
                    source_id,
                    source_val,
                    obj_id,
                });
            }
        }
        None
    }
}

/// A waiter can receive handoffs from different objects. Its local publication
/// version detects new handoffs, while the payload keeps the source object's sequence.
pub(crate) struct WaiterWakeStamp {
    stamp: LastSignalStamp,
    source_seq: AtomicU64,
}

impl WaiterWakeStamp {
    pub(crate) const fn new() -> Self {
        Self { stamp: LastSignalStamp::new(), source_seq: AtomicU64::new(0) }
    }

    pub(crate) fn version(&self) -> u64 {
        self.stamp.current_seq()
    }

    pub(crate) fn forward(&self, info: &WakeInfo) {
        self.stamp.write(info, Some(&self.source_seq));
    }

    pub(crate) fn snapshot_after(&self, previous: u64) -> Option<WakeInfo> {
        self.stamp.read_after(previous, Some(&self.source_seq))
    }
}

// ---------------------------------------------------------------------------
// Lock-free per-thread bounded trace ring (seqlock over [AtomicU64; 8])
// ---------------------------------------------------------------------------

/// Records per thread ring buffer (power of 2; 4096 * 72B = ~288 KiB per active thread).
pub const THREAD_RING_CAP: usize = 4096;
const THREAD_RING_MASK: usize = THREAD_RING_CAP - 1;
const MAX_REGISTERED_RINGS: usize = 512;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordKind {
    Empty = 0,
    WaitEnd = 1,
    Signal = 2,
    QueueOp = 3,
    FenceEvent = 4,
    StorageEvent = 5,
}

impl RecordKind {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::WaitEnd,
            2 => Self::Signal,
            3 => Self::QueueOp,
            4 => Self::FenceEvent,
            5 => Self::StorageEvent,
            _ => Self::Empty,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueSubKind {
    EclCall = 1,
    EclExec = 2,
    SignalCall = 3,
    SignalExec = 4,
    WaitCall = 5,
    WaitExec = 6,
    PresentSubmit = 7,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FenceSubKind {
    ArmEvent = 1,
    CpuSignal = 2,
    GpuComplete = 3,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageSubKind {
    Submit = 1,
    ReadyEvent = 2,
    ReadyFenceGpu = 3,
    ReadyFenceCpu = 4,
    ReadyStatus = 5,
    CustomDecompReady = 6,
}

/// Compact 64-byte POD trace record packed into `[u64; 8]`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TraceRecord {
    /// Word 0: `[rec_kind:8 | obj_kind:8 | subkind_or_outcome:8 | thread_role:8 | frame_id:32]`.
    pub w0: u64,
    /// Word 1: monotonic timestamp in nanoseconds (`t_end_ns` for `WaitEnd`).
    pub ts_ns: u64,
    /// Word 2: primary object ID (`obj_id`, guest address, `fence_id`, or `storage_queue_id`).
    pub obj_id: u64,
    /// Word 3: `t_begin_ns` for `WaitEnd`; `obj_gen` or secondary ID for other records.
    pub w3: u64,
    /// Word 4: for `WaitEnd`: `(obj_gen: u32) | (waker_tid: u32 << 32)`;
    /// for `Signal`: `signal_seq`; for `QueueOp`/`FenceEvent`: `fence_value`.
    pub w4: u64,
    /// Word 5: for `WaitEnd`: `wake_signal_ns`; for `Signal`: `source_id`;
    /// for `FenceEvent(ArmEvent)`: `event_obj_id`; for `QueueOp`: `(queue_kind: u32) | (n_cbs: u32 << 32)`.
    pub w5: u64,
    /// Word 6: for `WaitEnd`: `[wake_source:8 | wake_confidence:8 | waker_role:8 | wait_flags:8 | wake_seq_lo32:32]`;
    /// for `Signal`: `[signal_source:8 | signal_flags:8 | obj_gen:32 | ...]`;
    /// for `StorageEvent`: `linked_obj_id`.
    pub w6: u64,
    /// Word 7: for `WaitEnd`: `wake_source_id` (or `source_val` / satisfied object);
    /// for `Signal`: `source_val` (e.g. full 64-bit fence/timeline value);
    /// for `StorageEvent`: `value_or_count`.
    pub w7: u64,
}

impl TraceRecord {
    #[inline(always)]
    fn pack_w0(rec_kind: RecordKind, obj_kind: WaitObjKind, sub: u8, role: ThreadRole, frame_id: u32) -> u64 {
        (rec_kind as u64)
            | ((obj_kind as u64) << 8)
            | ((sub as u64) << 16)
            | ((role as u64) << 24)
            | ((frame_id as u64) << 32)
    }

    #[inline(always)]
    pub fn rec_kind(&self) -> RecordKind {
        RecordKind::from_u8(self.w0 as u8)
    }

    #[inline(always)]
    pub fn obj_kind(&self) -> WaitObjKind {
        WaitObjKind::from_u8((self.w0 >> 8) as u8)
    }

    #[inline(always)]
    pub fn sub(&self) -> u8 {
        (self.w0 >> 16) as u8
    }

    #[inline(always)]
    pub fn role(&self) -> ThreadRole {
        ThreadRole::from_u8((self.w0 >> 24) as u8)
    }

    #[inline(always)]
    pub fn frame_id(&self) -> u32 {
        (self.w0 >> 32) as u32
    }

    #[inline(always)]
    fn to_words(&self) -> [u64; 8] {
        [self.w0, self.ts_ns, self.obj_id, self.w3, self.w4, self.w5, self.w6, self.w7]
    }

    #[inline(always)]
    fn from_words(w: [u64; 8]) -> Self {
        Self {
            w0: w[0],
            ts_ns: w[1],
            obj_id: w[2],
            w3: w[3],
            w4: w[4],
            w5: w[5],
            w6: w[6],
            w7: w[7],
        }
    }

    // Typed WaitEnd accessors
    #[inline(always)]
    pub fn wait_begin_ns(&self) -> u64 {
        self.w3
    }

    #[inline(always)]
    pub fn wait_obj_gen(&self) -> u32 {
        self.w4 as u32
    }

    #[inline(always)]
    pub fn wait_waker_tid(&self) -> u32 {
        (self.w4 >> 32) as u32
    }

    #[inline(always)]
    pub fn wait_signal_ns(&self) -> u64 {
        self.w5
    }

    #[inline(always)]
    pub fn wait_source(&self) -> SignalSource {
        SignalSource::from_u8(self.w6 as u8)
    }

    #[inline(always)]
    pub fn wait_confidence(&self) -> WakeConfidence {
        WakeConfidence::from_u8((self.w6 >> 8) as u8)
    }

    #[inline(always)]
    pub fn wait_waker_role(&self) -> ThreadRole {
        ThreadRole::from_u8((self.w6 >> 16) as u8)
    }

    #[inline(always)]
    pub fn wait_flags(&self) -> u8 {
        (self.w6 >> 24) as u8
    }

    #[inline(always)]
    pub fn wait_signal_seq_lo32(&self) -> u32 {
        (self.w6 >> 32) as u32
    }

    #[inline(always)]
    pub fn wait_source_id(&self) -> u64 {
        self.w7
    }

    // Typed Signal accessors
    #[inline(always)]
    pub fn signal_obj_gen(&self) -> u32 {
        self.w3 as u32
    }

    #[inline(always)]
    pub fn signal_seq(&self) -> u64 {
        self.w4
    }

    #[inline(always)]
    pub fn signal_source_id(&self) -> u64 {
        self.w5
    }

    #[inline(always)]
    pub fn signal_source(&self) -> SignalSource {
        SignalSource::from_u8(self.w6 as u8)
    }

    #[inline(always)]
    pub fn signal_source_val(&self) -> u64 {
        self.w7
    }
}

struct TraceSlot {
    /// `0` = empty; odd = writer updating; even `2 * seq` = stable.
    seq: AtomicU64,
    words: [AtomicU64; 8],
}

impl TraceSlot {
    const fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            words: [const { AtomicU64::new(0) }; 8],
        }
    }
}

/// Active in-progress wait state on a thread (for live stall watchdogs &
/// mid-wait cross-thread visibility).
struct ActiveWaitState {
    seqlock: AtomicU64,
    obj_id: AtomicU64,
    meta: AtomicU64, // (kind: u8) | (flags: u8 << 8) | (gen: u32 << 32)
    start_ns: AtomicU64,
}

impl ActiveWaitState {
    const fn new() -> Self {
        Self {
            seqlock: AtomicU64::new(0),
            obj_id: AtomicU64::new(0),
            meta: AtomicU64::new(0),
            start_ns: AtomicU64::new(0),
        }
    }

    fn set(&self, kind: WaitObjKind, obj_id: u64, gen: u32, flags: u8, start_ns: u64) {
        let s = self.seqlock.load(Ordering::Relaxed);
        self.seqlock.store(s.wrapping_add(1), Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.obj_id.store(obj_id, Ordering::Relaxed);
        let packed = (kind as u64) | ((flags as u64) << 8) | ((gen as u64) << 32);
        self.meta.store(packed, Ordering::Relaxed);
        self.start_ns.store(start_ns, Ordering::Relaxed);
        self.seqlock.store(s.wrapping_add(2), Ordering::Release);
    }

    fn clear(&self) {
        let s = self.seqlock.load(Ordering::Relaxed);
        self.seqlock.store(s.wrapping_add(1), Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.obj_id.store(0, Ordering::Relaxed);
        self.meta.store(0, Ordering::Relaxed);
        self.start_ns.store(0, Ordering::Relaxed);
        self.seqlock.store(s.wrapping_add(2), Ordering::Release);
    }

    fn snapshot(&self) -> Option<(WaitObjKind, u64, u32, u8, u64)> {
        for _ in 0..4 {
            let s1 = self.seqlock.load(Ordering::Acquire);
            if s1 == 0 || (s1 & 1) != 0 {
                return None;
            }
            let obj_id = self.obj_id.load(Ordering::Relaxed);
            let meta = self.meta.load(Ordering::Relaxed);
            let start_ns = self.start_ns.load(Ordering::Relaxed);
            std::sync::atomic::fence(Ordering::Acquire);
            let s2 = self.seqlock.load(Ordering::Acquire);
            if s1 == s2 {
                if start_ns == 0 {
                    return None;
                }
                return Some((
                    WaitObjKind::from_u8(meta as u8),
                    obj_id,
                    (meta >> 32) as u32,
                    (meta >> 8) as u8,
                    start_ns,
                ));
            }
        }
        None
    }
}

struct ThreadTraceRing {
    /// Windows TID (`> 0` and bit 31 clear) or synthetic host TID (`HOST_TID_FLAG | seq`).
    tid: AtomicU32,
    /// True if this thread has no Win32 TEB (e.g. `d3d12-metal-cs`, `MTLSharedEventListener`, `dstorage`).
    is_host: std::sync::atomic::AtomicBool,
    /// Cached role (refreshed when guest name or present/submit tid becomes known).
    role: AtomicU8,
    /// Captured OS/Win32 thread name (updated lazily on cold registration / refresh).
    name: Mutex<String>,
    /// Monotonic count of records written by this thread (`published`).
    published: AtomicU64,
    /// Active in-progress wait (if currently blocked).
    active_wait: ActiveWaitState,
    /// Fixed-size seqlock ring buffer (single writer = owning OS thread).
    slots: Box<[TraceSlot]>,
}

impl ThreadTraceRing {
    fn new_for_current() -> Arc<Self> {
        let win_tid = crate::teb::current_tid();
        let (tid, is_host, name, role) = if win_tid != 0 {
            let name = crate::thread::current_thread_object()
                .and_then(|t| t.name.try_lock().ok().map(|n| n.clone()))
                .unwrap_or_default();
            let start_addr = crate::thread::current_thread_object()
                .map(|t| t.start_address.load(Ordering::Relaxed))
                .unwrap_or(0);
            let role = classify_thread_role(
                win_tid,
                &name,
                start_addr,
                1,
                crate::thread::initial_tid(),
                crate::hitch::last_present_tid(),
                crate::d3d12::queue::submit_counters().3,
                false,
            );
            (win_tid, false, name, role)
        } else {
            let htid = HOST_TID_FLAG | (NEXT_HOST_TID.fetch_add(1, Ordering::Relaxed) & 0x7FFF_FFFF);
            let name = current_os_thread_name();
            let role = classify_thread_role(htid, &name, 0, 1, 0, 0, 0, true);
            (htid, true, name, role)
        };
        let slots = (0..THREAD_RING_CAP)
            .map(|_| TraceSlot::new())
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let ring = Arc::new(Self {
            tid: AtomicU32::new(tid),
            is_host: std::sync::atomic::AtomicBool::new(is_host),
            role: AtomicU8::new(role as u8),
            name: Mutex::new(name),
            published: AtomicU64::new(0),
            active_wait: ActiveWaitState::new(),
            slots,
        });
        register_ring(Arc::clone(&ring));
        ring
    }

    #[inline]
    fn current_tid_and_role(&self) -> (u32, ThreadRole) {
        let mut tid = self.tid.load(Ordering::Relaxed);
        // If a thread was first touched before TEB install (rare), pick up its Windows TID.
        if (tid & HOST_TID_FLAG) != 0 {
            let wt = crate::teb::current_tid();
            if wt != 0 {
                self.tid.store(wt, Ordering::Relaxed);
                self.is_host.store(false, Ordering::Relaxed);
                if let Ok(name) = self.name.try_lock() {
                    let role = classify_thread_role(
                        wt,
                        &name,
                        0,
                        1,
                        crate::thread::initial_tid(),
                        crate::hitch::last_present_tid(),
                        crate::d3d12::queue::submit_counters().3,
                        false,
                    );
                    self.role.store(role as u8, Ordering::Relaxed);
                }
                tid = wt;
            }
        }
        let role = ThreadRole::from_u8(self.role.load(Ordering::Relaxed));
        (tid, role)
    }

    #[inline]
    fn push(&self, rec: TraceRecord) {
        let next = self.published.load(Ordering::Relaxed).wrapping_add(1);
        let slot = &self.slots[(next as usize) & THREAD_RING_MASK];
        slot.seq.store((next << 1) | 1, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        let words = rec.to_words();
        for (dst, &w) in slot.words.iter().zip(words.iter()) {
            dst.store(w, Ordering::Relaxed);
        }
        slot.seq.store(next << 1, Ordering::Release);
        self.published.store(next, Ordering::Release);
    }

    fn reset(&self) {
        self.active_wait.clear();
        for slot in self.slots.iter() {
            slot.seq.store(0, Ordering::Release);
        }
        self.published.store(0, Ordering::Release);
    }

    /// Snapshot all stable records in chronological order, plus `(overflowed_past_window, torn_count)`.
    fn snapshot_window(&self, window_start_ns: u64, window_end_ns: u64) -> (Vec<TraceRecord>, bool, usize) {
        let pub_end = self.published.load(Ordering::Acquire);
        if pub_end == 0 {
            return (Vec::new(), false, 0);
        }
        let start_seq = pub_end.saturating_sub(THREAD_RING_CAP as u64).saturating_add(1);
        let mut out = Vec::new();
        let mut torn = 0usize;
        let mut oldest_ts: Option<u64> = None;

        for seq in start_seq..=pub_end {
            let slot = &self.slots[(seq as usize) & THREAD_RING_MASK];
            let mut read_ok = None;
            for _ in 0..3 {
                let s1 = slot.seq.load(Ordering::Acquire);
                if s1 == 0 || (s1 & 1) != 0 {
                    continue;
                }
                let mut words = [0u64; 8];
                for (dst, src) in words.iter_mut().zip(slot.words.iter()) {
                    *dst = src.load(Ordering::Relaxed);
                }
                std::sync::atomic::fence(Ordering::Acquire);
                let s2 = slot.seq.load(Ordering::Acquire);
                if s1 == s2 {
                    read_ok = Some(TraceRecord::from_words(words));
                    break;
                }
            }
            if let Some(rec) = read_ok {
                if oldest_ts.is_none() {
                    oldest_ts = Some(rec.ts_ns);
                }
                let overlaps = match rec.rec_kind() {
                    RecordKind::WaitEnd => {
                        rec.ts_ns >= window_start_ns && rec.wait_begin_ns() <= window_end_ns
                    }
                    RecordKind::Empty => false,
                    _ => rec.ts_ns >= window_start_ns && rec.ts_ns <= window_end_ns,
                };
                if overlaps {
                    out.push(rec);
                }
            } else {
                torn += 1;
            }
        }

        let overflowed = pub_end > THREAD_RING_CAP as u64
            && oldest_ts.is_some_and(|t| t > window_start_ns);
        (out, overflowed, torn)
    }
}

static RINGS: Mutex<Vec<Arc<ThreadTraceRing>>> = Mutex::new(Vec::new());

fn register_ring(ring: Arc<ThreadTraceRing>) {
    let mut g = crate::thread::defer_lock(&RINGS);
    if g.len() >= MAX_REGISTERED_RINGS {
        // Prefer evicting rings with no recent writes when over the bound.
        if let Some(pos) = g.iter().position(|r| Arc::strong_count(r) == 1) {
            g.remove(pos);
        } else {
            g.remove(0);
        }
    }
    g.push(ring);
}

thread_local! {
    static THREAD_RING: std::cell::RefCell<Option<Arc<ThreadTraceRing>>> = const { std::cell::RefCell::new(None) };
}

#[inline]
fn with_current_ring<R>(f: impl FnOnce(&ThreadTraceRing) -> R) -> Option<R> {
    THREAD_RING
        .try_with(|cell| {
            let mut b = cell.borrow_mut();
            let ring = b.get_or_insert_with(ThreadTraceRing::new_for_current);
            f(ring)
        })
        .ok()
}

/// Update the current thread's cached trace name/role when its Windows thread
/// description is changed (`SetThreadDescription`, MSVC `0x406D1388`, etc.).
pub fn refresh_current_thread_identity(name: &str) {
    if !enabled() {
        return;
    }
    let _ = with_current_ring(|ring| {
        if let Ok(mut n) = ring.name.try_lock() {
            n.clear();
            n.push_str(name);
        }
        let tid = ring.tid.load(Ordering::Relaxed);
        let start_addr = crate::thread::current_thread_object()
            .map(|t| t.start_address.load(Ordering::Relaxed))
            .unwrap_or(0);
        let role = classify_thread_role(
            tid,
            name,
            start_addr,
            1,
            crate::thread::initial_tid(),
            crate::hitch::last_present_tid(),
            crate::d3d12::queue::submit_counters().3,
            ring.is_host.load(Ordering::Relaxed),
        );
        ring.role.store(role as u8, Ordering::Relaxed);
    });
}

/// Reset all trace rings and metadata (for deterministic unit tests).
pub fn reset_for_test() {
    let rings: Vec<Arc<ThreadTraceRing>> = {
        let g = crate::thread::defer_lock(&RINGS);
        g.clone()
    };
    for r in rings {
        r.reset();
    }
    let mut m = crate::thread::defer_lock(obj_meta_table());
    m.map.clear();
    m.order.clear();
}

// ---------------------------------------------------------------------------
// Recording helpers (called only when `enabled()` is true)
// ---------------------------------------------------------------------------

/// Return `(tid, role)` for the current OS/guest thread.
#[inline]
pub fn current_tid_and_role() -> (u32, ThreadRole) {
    with_current_ring(|r| r.current_tid_and_role()).unwrap_or_else(|| {
        let wt = crate::teb::current_tid();
        (wt, ThreadRole::Other)
    })
}

/// Mark the current thread as actively blocked on `(kind, obj_id, gen)` for
/// live stall watchdogs.
#[inline]
pub fn begin_active_wait(kind: WaitObjKind, obj_id: u64, gen: u32, flags: u8, start_ns: u64) {
    if !enabled() {
        return;
    }
    let _ = with_current_ring(|r| {
        r.active_wait.set(kind, obj_id, gen, flags, start_ns);
    });
}

/// Clear the current thread's active-wait marker.
#[inline]
pub fn end_active_wait() {
    if !enabled() {
        return;
    }
    let _ = with_current_ring(|r| r.active_wait.clear());
}

/// Record a signal on `(kind, obj_id, gen)` into the calling thread's ring and
/// optionally stamp `stamp`, returning the constructed [`WakeInfo`] for direct
/// handoff to popped waiter nodes.
#[cold]
#[inline(never)]
pub fn record_signal_and_stamp(
    kind: WaitObjKind,
    obj_id: u64,
    gen: u32,
    ctx: SignalContext,
    sub_kind: u8,
    signal_flags: u8,
    stamp: Option<&LastSignalStamp>,
) -> WakeInfo {
    let ts = crate::hitch::now_ns();
    let frame = crate::hitch::current_frame();
    let (tid, role) = current_tid_and_role();
    let mut info = WakeInfo {
        waker_tid: tid,
        waker_role: role as u8,
        source: ctx.source as u8,
        confidence: WakeConfidence::DirectHandoff as u8,
        signal_seq: 0,
        signal_ns: ts,
        source_id: ctx.source_id,
        source_val: ctx.source_val,
        obj_id,
    };
    let seq = if let Some(st) = stamp {
        st.publish(&mut info)
    } else {
        0
    };
    let rec = TraceRecord {
        w0: TraceRecord::pack_w0(RecordKind::Signal, kind, sub_kind, role, frame),
        ts_ns: ts,
        obj_id,
        w3: gen as u64,
        w4: seq,
        w5: ctx.source_id,
        w6: (ctx.source as u64) | ((signal_flags as u64) << 8),
        w7: ctx.source_val,
    };
    let _ = with_current_ring(|r| r.push(rec));
    info
}

/// Signal sub-kinds for `RecordKind::Signal`.
pub const SIG_SET: u8 = 1;
pub const SIG_PULSE: u8 = 2;
pub const SIG_RELEASE: u8 = 3;
pub const SIG_NOTIFY: u8 = 4;
pub const SIG_WAKE_ONE: u8 = 5;
pub const SIG_WAKE_ALL: u8 = 6;
pub const SIG_FIRE: u8 = 7;
pub const SIG_EXIT: u8 = 8;

/// Signal flags in `Signal` record `w6 >> 8`.
pub const SIG_FLAG_REDUNDANT: u8 = 1 << 0;
pub const SIG_FLAG_HAD_SLEEPERS: u8 = 1 << 1;
pub const SIG_FLAG_HAD_COMPLEX: u8 = 1 << 2;

/// Record a completed wait on the current thread.
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub fn record_wait_end(
    kind: WaitObjKind,
    obj_id: u64,
    obj_gen: u32,
    t_begin_ns: u64,
    t_end_ns: u64,
    outcome: WaitOutcome,
    wait_flags: u8,
    wake: WakeInfo,
) {
    let frame = crate::hitch::current_frame();
    let _ = with_current_ring(|r| {
        r.active_wait.clear();
        let (_tid, role) = r.current_tid_and_role();
        let rec = TraceRecord {
            w0: TraceRecord::pack_w0(RecordKind::WaitEnd, kind, outcome as u8, role, frame),
            ts_ns: t_end_ns,
            obj_id,
            w3: t_begin_ns,
            w4: (obj_gen as u64) | ((wake.waker_tid as u64) << 32),
            w5: wake.signal_ns,
            w6: (wake.source as u64)
                | ((wake.confidence as u64) << 8)
                | ((wake.waker_role as u64) << 16)
                | ((wait_flags as u64) << 24)
                | (((wake.signal_seq as u32) as u64) << 32),
            w7: if wake.source_id != 0 { wake.source_id } else { wake.source_val },
        };
        r.push(rec);
    });
}

/// Resolve a spin/non-direct wait wake against an object's [`LastSignalStamp`].
#[inline]
pub fn resolve_from_stamp(
    stamp: &LastSignalStamp,
    seq_before: u64,
    expected_obj_id: u64,
) -> WakeInfo {
    if let Some(mut info) = stamp.snapshot() {
        if expected_obj_id == 0 || info.obj_id == expected_obj_id {
            if info.signal_seq == seq_before.wrapping_add(1) {
                info.confidence = WakeConfidence::ExactSeqMatch as u8;
                return info;
            } else if info.signal_seq > seq_before {
                info.confidence = WakeConfidence::ConcurrentAmbiguous as u8;
                return info;
            }
        }
    }
    let mut u = WakeInfo::empty();
    u.confidence = WakeConfidence::Unresolved as u8;
    u.obj_id = expected_obj_id;
    u
}

/// Record a D3D12 command queue operation (`ExecuteCommandLists`, `Signal`, `Wait`, `Present`).
#[cold]
#[inline(never)]
pub fn record_queue_op(sub: QueueSubKind, queue_kind: u32, fence_or_sc_id: u64, value_or_cbs: u64) {
    let ts = crate::hitch::now_ns();
    let frame = crate::hitch::current_frame();
    let _ = with_current_ring(|r| {
        let (_tid, role) = r.current_tid_and_role();
        let rec = TraceRecord {
            w0: TraceRecord::pack_w0(RecordKind::QueueOp, WaitObjKind::Fence, sub as u8, role, frame),
            ts_ns: ts,
            obj_id: fence_or_sc_id,
            w3: 0,
            w4: value_or_cbs,
            w5: queue_kind as u64,
            w6: 0,
            w7: 0,
        };
        r.push(rec);
    });
}

/// Record a D3D12 fence event (`SetEventOnCompletion` arm, CPU `Signal`, or GPU completion).
#[cold]
#[inline(never)]
pub fn record_fence_event(sub: FenceSubKind, fence_id: u64, value: u64, target_event_obj_id: u64) {
    let ts = crate::hitch::now_ns();
    let frame = crate::hitch::current_frame();
    let _ = with_current_ring(|r| {
        let (_tid, role) = r.current_tid_and_role();
        let rec = TraceRecord {
            w0: TraceRecord::pack_w0(RecordKind::FenceEvent, WaitObjKind::Fence, sub as u8, role, frame),
            ts_ns: ts,
            obj_id: fence_id,
            w3: 0,
            w4: value,
            w5: target_event_obj_id,
            w6: 0,
            w7: 0,
        };
        r.push(rec);
    });
}

/// Record a DirectStorage submission or readiness completion event.
#[cold]
#[inline(never)]
pub fn record_storage_event(sub: StorageSubKind, queue_id: u64, linked_obj_id: u64, value_or_count: u64) {
    let ts = crate::hitch::now_ns();
    let frame = crate::hitch::current_frame();
    let _ = with_current_ring(|r| {
        let (_tid, role) = r.current_tid_and_role();
        let rec = TraceRecord {
            w0: TraceRecord::pack_w0(RecordKind::StorageEvent, WaitObjKind::Unknown, sub as u8, role, frame),
            ts_ns: ts,
            obj_id: queue_id,
            w3: 0,
            w4: value_or_count,
            w5: 0,
            w6: linked_obj_id,
            w7: value_or_count,
        };
        r.push(rec);
    });
}

// ---------------------------------------------------------------------------
// Cold-path causal analysis & hitch attribution
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ThreadIdentity {
    pub tid: u32,
    pub is_host: bool,
    pub name: String,
    pub role: ThreadRole,
    pub priority: Option<i32>,
    pub qos: &'static str,
}

impl ThreadIdentity {
    pub fn display_label(&self) -> String {
        let sched_tag = match (self.priority, self.qos.is_empty()) {
            (Some(p), false) => format!(" prio={p} qos={}", self.qos),
            (Some(p), true) => format!(" prio={p}"),
            (None, false) => format!(" qos={}", self.qos),
            (None, true) => String::new(),
        };
        if self.is_host {
            if self.name.is_empty() {
                format!("host:0x{:x} [{}{sched_tag}]", self.tid & !HOST_TID_FLAG, self.role.as_str())
            } else {
                format!("host:{:?} [{}{sched_tag}]", self.name, self.role.as_str())
            }
        } else if self.name.is_empty() {
            format!("tid 0x{:x} [{}{sched_tag}]", self.tid, self.role.as_str())
        } else {
            format!("tid 0x{:x} {:?} [{}{sched_tag}]", self.tid, self.name, self.role.as_str())
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReadinessLink {
    pub kind: &'static str,
    pub detail: String,
    pub submit_to_exec_ns: Option<u64>,
    pub exec_to_ready_ns: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct WaitHop {
    pub waiter: ThreadIdentity,
    pub obj_kind: WaitObjKind,
    pub obj_id: u64,
    pub obj_gen: u32,
    pub obj_label: String,
    pub t_begin_ns: u64,
    pub t_end_ns: u64,
    pub clamped_dur_ns: u64,
    pub outcome: WaitOutcome,
    pub wait_flags: u8,
    pub waker: Option<ThreadIdentity>,
    pub wake_source: SignalSource,
    pub wake_source_id: u64,
    pub wake_signal_ns: u64,
    pub wake_lag_ns: Option<u64>,
    pub confidence: WakeConfidence,
    pub uncertainty_note: Option<String>,
    pub readiness: Option<ReadinessLink>,
}

#[derive(Clone, Debug)]
pub struct DependencyChain {
    pub hops: Vec<WaitHop>,
    /// Terminal category attributed to this producer wait.
    pub terminal_category: DependencyCategory,
    /// Explanatory note when the chain stopped before reaching a hardware/storage/timeout root.
    pub terminal_note: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DependencyCategory {
    GpuFence,
    SwapchainLatency,
    Storage,
    CsFlush,
    Lock,
    ThreadDependency,
    TimeoutOrSleep,
    Audio,
    Apc,
    Unresolved,
}

impl DependencyCategory {
    pub const fn cause_label(self) -> &'static str {
        match self {
            Self::GpuFence => "GPU_FENCE_WAIT",
            Self::SwapchainLatency => "SWAPCHAIN_LATENCY_WAIT",
            Self::Storage => "STORAGE_WAIT",
            Self::CsFlush => "CS_FLUSH_WAIT",
            Self::Lock => "LOCK_CONTENTION",
            Self::ThreadDependency => "WAIT_DEPENDENCY",
            Self::TimeoutOrSleep => "WAIT_TIMEOUT",
            Self::Audio => "AUDIO_WAIT",
            Self::Apc => "APC_WAIT",
            Self::Unresolved => "WAIT_UNRESOLVED",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ProducerWaitBreakdown {
    pub total_wait_ns: u64,
    pub gpu_fence_ns: u64,
    pub swapchain_latency_ns: u64,
    pub storage_ns: u64,
    pub cs_flush_ns: u64,
    pub lock_ns: u64,
    pub thread_dep_ns: u64,
    pub timeout_or_sleep_ns: u64,
    pub audio_ns: u64,
    pub apc_ns: u64,
    pub unresolved_ns: u64,
    pub wait_count: u64,
}

impl ProducerWaitBreakdown {
    fn add_category(&mut self, cat: DependencyCategory, ns: u64) {
        match cat {
            DependencyCategory::GpuFence => self.gpu_fence_ns = self.gpu_fence_ns.saturating_add(ns),
            DependencyCategory::SwapchainLatency => {
                self.swapchain_latency_ns = self.swapchain_latency_ns.saturating_add(ns)
            }
            DependencyCategory::Storage => self.storage_ns = self.storage_ns.saturating_add(ns),
            DependencyCategory::CsFlush => self.cs_flush_ns = self.cs_flush_ns.saturating_add(ns),
            DependencyCategory::Lock => self.lock_ns = self.lock_ns.saturating_add(ns),
            DependencyCategory::ThreadDependency => {
                self.thread_dep_ns = self.thread_dep_ns.saturating_add(ns)
            }
            DependencyCategory::TimeoutOrSleep => {
                self.timeout_or_sleep_ns = self.timeout_or_sleep_ns.saturating_add(ns)
            }
            DependencyCategory::Audio => self.audio_ns = self.audio_ns.saturating_add(ns),
            DependencyCategory::Apc => self.apc_ns = self.apc_ns.saturating_add(ns),
            DependencyCategory::Unresolved => {
                self.unresolved_ns = self.unresolved_ns.saturating_add(ns)
            }
        }
    }

    /// Return the largest wait category `(category, ns)`.
    pub fn dominant_category(&self) -> Option<(DependencyCategory, u64)> {
        let items = [
            (DependencyCategory::GpuFence, self.gpu_fence_ns),
            (DependencyCategory::SwapchainLatency, self.swapchain_latency_ns),
            (DependencyCategory::Storage, self.storage_ns),
            (DependencyCategory::CsFlush, self.cs_flush_ns),
            (DependencyCategory::Lock, self.lock_ns),
            (DependencyCategory::ThreadDependency, self.thread_dep_ns),
            (DependencyCategory::TimeoutOrSleep, self.timeout_or_sleep_ns),
            (DependencyCategory::Audio, self.audio_ns),
            (DependencyCategory::Apc, self.apc_ns),
            (DependencyCategory::Unresolved, self.unresolved_ns),
        ];
        items
            .into_iter()
            .filter(|&(_, ns)| ns > 0)
            .max_by_key(|&(_, ns)| ns)
    }
}

#[derive(Clone, Debug)]
pub struct FrameWaitAnalysis {
    pub frame: u32,
    pub producer: ThreadIdentity,
    pub t_frame_start_ns: u64,
    pub t_frame_end_ns: u64,
    pub breakdown: ProducerWaitBreakdown,
    pub chains: Vec<DependencyChain>,
    pub uncertainty: Vec<String>,
    pub overflowed_tids: Vec<u32>,
    pub torn_reads: usize,
}

fn format_obj_label(kind: WaitObjKind, id: u64, gen: u32) -> String {
    let base = if kind.is_guest_address_kind() {
        format!("{}@0x{id:x}(gen={gen})", kind.label())
    } else if gen != 0 {
        format!("{}#{id}(gen={gen})", kind.label())
    } else {
        format!("{}#{id}", kind.label())
    };
    if let Some(meta) = lookup_obj_meta(id) {
        match meta {
            ObjMeta::Named(n) => format!("{base}({n:?})"),
            ObjMeta::SwapchainLatency(sc) => format!("{base}(SwapchainLatency#{sc})"),
            ObjMeta::Iocp => format!("{base}(IOCP)"),
            ObjMeta::DStorageQueue(n) if !n.is_empty() => format!("{base}(DStorage:{n:?})"),
            ObjMeta::DStorageQueue(_) => format!("{base}(DStorage)"),
            ObjMeta::DStorageCustomDecomp => format!("{base}(DStorageCustomDecomp)"),
            ObjMeta::DStorageError => format!("{base}(DStorageError)"),
            ObjMeta::AudioEvent => format!("{base}(Audio)"),
            ObjMeta::Thread(tid) => format!("{base}(tid=0x{tid:x})"),
        }
    } else {
        base
    }
}

fn build_thread_directory(rings: &[Arc<ThreadTraceRing>]) -> HashMap<u32, ThreadIdentity> {
    let initial_tid = crate::thread::initial_tid();
    let present_tid = crate::hitch::last_present_tid();
    let submit_tid = crate::d3d12::queue::submit_counters().3;

    let live = crate::thread::all_threads();
    let mut start_counts: HashMap<usize, usize> = HashMap::new();
    for t in &live {
        let sa = t.start_address.load(Ordering::Relaxed);
        if sa != 0 {
            *start_counts.entry(sa).or_insert(0) += 1;
        }
    }

    let mut dir: HashMap<u32, ThreadIdentity> = HashMap::new();
    for t in &live {
        let tid = t.tid.load(Ordering::Relaxed) as u32;
        if tid == 0 {
            continue;
        }
        let name = t.name.try_lock().map(|n| n.clone()).unwrap_or_default();
        let sa = t.start_address.load(Ordering::Relaxed);
        let sib = start_counts.get(&sa).copied().unwrap_or(0);
        let role = classify_thread_role(tid, &name, sa, sib, initial_tid, present_tid, submit_tid, false);
        let priority = Some(t.priority.load(Ordering::Relaxed));
        let qos = crate::thread::sched::qos_label_for_thread(t);
        dir.insert(
            tid,
            ThreadIdentity { tid, is_host: false, name, role, priority, qos },
        );
    }

    for r in rings {
        let tid = r.tid.load(Ordering::Relaxed);
        if tid == 0 {
            continue;
        }
        if let Some(existing) = dir.get_mut(&tid) {
            r.role.store(existing.role as u8, Ordering::Relaxed);
            if existing.name.is_empty() {
                if let Ok(rn) = r.name.try_lock() {
                    if !rn.is_empty() {
                        existing.name = rn.clone();
                    }
                }
            }
        } else {
            let name = r.name.try_lock().map(|n| n.clone()).unwrap_or_default();
            let r_is_host = r.is_host.load(Ordering::Relaxed);
            let role = classify_thread_role(
                tid,
                &name,
                0,
                1,
                initial_tid,
                present_tid,
                submit_tid,
                r_is_host,
            );
            dir.insert(
                tid,
                ThreadIdentity { tid, is_host: r_is_host, name, role, priority: None, qos: "" },
            );
        }
    }
    dir
}

fn lookup_identity(dir: &HashMap<u32, ThreadIdentity>, tid: u32, fallback_role: ThreadRole) -> ThreadIdentity {
    if let Some(id) = dir.get(&tid) {
        return id.clone();
    }
    ThreadIdentity {
        tid,
        is_host: is_host_tid(tid),
        name: String::new(),
        role: fallback_role,
        priority: None,
        qos: "",
    }
}

fn classify_hop_category(hop: &WaitHop) -> DependencyCategory {
    match hop.outcome {
        WaitOutcome::TimedOut => return DependencyCategory::TimeoutOrSleep,
        WaitOutcome::ApcInterrupted => return DependencyCategory::Apc,
        WaitOutcome::FencePollBackoff => return DependencyCategory::GpuFence,
        _ => {}
    }
    if hop.obj_kind == WaitObjKind::Sleep || hop.obj_kind == WaitObjKind::WaitableTimer {
        return DependencyCategory::TimeoutOrSleep;
    }
    if hop.obj_kind == WaitObjKind::CsFlush || hop.wake_source == SignalSource::CsThread {
        return DependencyCategory::CsFlush;
    }
    match hop.wake_source {
        SignalSource::GpuFence | SignalSource::CpuFence => return DependencyCategory::GpuFence,
        SignalSource::SwapchainLatency => return DependencyCategory::SwapchainLatency,
        SignalSource::DStorageEvent | SignalSource::DStorageFence | SignalSource::DStorageDecomp | SignalSource::FileIo => {
            return DependencyCategory::Storage;
        }
        SignalSource::Audio => return DependencyCategory::Audio,
        SignalSource::Timer => return DependencyCategory::TimeoutOrSleep,
        SignalSource::Apc => return DependencyCategory::Apc,
        _ => {}
    }
    if hop.obj_kind == WaitObjKind::Fence {
        return DependencyCategory::GpuFence;
    }
    if hop.obj_kind == WaitObjKind::SwapchainLatency {
        return DependencyCategory::SwapchainLatency;
    }
    if hop.obj_kind == WaitObjKind::Iocp {
        return DependencyCategory::Storage;
    }
    if hop.obj_kind.is_lock_kind() {
        return DependencyCategory::Lock;
    }
    if matches!(hop.confidence, WakeConfidence::Unresolved | WakeConfidence::ConcurrentAmbiguous | WakeConfidence::None)
        && hop.waker.is_none()
    {
        return DependencyCategory::Unresolved;
    }
    if hop.confidence == WakeConfidence::Unresolved {
        return DependencyCategory::Unresolved;
    }
    DependencyCategory::ThreadDependency
}

struct SnapshotData {
    dir: HashMap<u32, ThreadIdentity>,
    waits_by_tid: HashMap<u32, Vec<TraceRecord>>,
    signals: Vec<(u32, TraceRecord)>,
    queue_ops: Vec<(u32, TraceRecord)>,
    fence_events: Vec<(u32, TraceRecord)>,
    storage_events: Vec<(u32, TraceRecord)>,
    overflowed_tids: Vec<u32>,
    torn_reads: usize,
}

fn capture_snapshot(window_start_ns: u64, window_end_ns: u64) -> SnapshotData {
    let rings: Vec<Arc<ThreadTraceRing>> = {
        let g = crate::thread::defer_lock(&RINGS);
        g.clone()
    };
    let dir = build_thread_directory(&rings);
    let mut waits_by_tid: HashMap<u32, Vec<TraceRecord>> = HashMap::new();
    let mut signals = Vec::new();
    let mut queue_ops = Vec::new();
    let mut fence_events = Vec::new();
    let mut storage_events = Vec::new();
    let mut overflowed_tids = Vec::new();
    let mut torn_reads = 0usize;

    for r in &rings {
        let tid = r.tid.load(Ordering::Relaxed);
        let (recs, ov, torn) = r.snapshot_window(window_start_ns, window_end_ns);
        if ov {
            overflowed_tids.push(tid);
        }
        torn_reads += torn;
        for rec in recs {
            match rec.rec_kind() {
                RecordKind::WaitEnd => {
                    waits_by_tid.entry(tid).or_default().push(rec);
                }
                RecordKind::Signal => signals.push((tid, rec)),
                RecordKind::QueueOp => queue_ops.push((tid, rec)),
                RecordKind::FenceEvent => fence_events.push((tid, rec)),
                RecordKind::StorageEvent => storage_events.push((tid, rec)),
                RecordKind::Empty => {}
            }
        }
    }
    SnapshotData {
        dir,
        waits_by_tid,
        signals,
        queue_ops,
        fence_events,
        storage_events,
        overflowed_tids,
        torn_reads,
    }
}

fn recover_signal_value(snap: &SnapshotData, hop: &WaitHop, seq_lo32: u32) -> Option<u64> {
    if hop.obj_kind == WaitObjKind::Fence {
        return (hop.wake_source_id != 0).then_some(hop.wake_source_id);
    }
    // Look up the exact Signal record matching `(obj_id, signal_seq)` or `wake_signal_ns`
    // so we recover the full 64-bit fence/timeline value without ambiguity.
    if seq_lo32 != 0 {
        if let Some((_, sr)) = snap.signals.iter().find(|(_, s)| {
            s.obj_id == hop.obj_id
                && s.obj_kind() == hop.obj_kind
                && (s.signal_seq() as u32) == seq_lo32
        }) {
            return Some(sr.signal_source_val());
        }
    }
    if hop.wake_signal_ns != 0 {
        if let Some((_, sr)) = snap.signals.iter().find(|(_, s)| {
            s.obj_id == hop.obj_id
                && s.obj_kind() == hop.obj_kind
                && s.ts_ns == hop.wake_signal_ns
        }) {
            return Some(sr.signal_source_val());
        }
    }
    None
}

fn format_dstorage_queue(qid: u64) -> String {
    if let Some(ObjMeta::DStorageQueue(name)) = lookup_obj_meta(qid) {
        if !name.is_empty() {
            return format!("DStorage#{qid}({name:?})");
        }
    }
    format!("DStorage#{qid}")
}

fn find_readiness_link(
    snap: &SnapshotData,
    hop: &WaitHop,
    seq_lo32: u32,
) -> Option<ReadinessLink> {
    let ready_ts = if hop.wake_signal_ns != 0 { hop.wake_signal_ns } else { hop.t_end_ns };
    let target_val = recover_signal_value(snap, hop, seq_lo32);
    let effective_source = if hop.obj_kind == WaitObjKind::Fence && hop.wake_source == SignalSource::Unknown {
        SignalSource::GpuFence
    } else {
        hop.wake_source
    };
    match effective_source {
        SignalSource::GpuFence | SignalSource::CpuFence => {
            let fence_id = if hop.obj_kind == WaitObjKind::Fence {
                hop.obj_id
            } else {
                hop.wake_source_id
            };
            if fence_id == 0 {
                return None;
            }
            let val_matches = |v: u64| target_val.is_none_or(|tv| v == tv);
            // Look for matching QueueSignalCall / QueueSignalExec / StorageReadyFence / CpuSignal.
            let mut best_call: Option<(u32, TraceRecord)> = None;
            let mut best_exec: Option<(u32, TraceRecord)> = None;
            for &(tid, rec) in &snap.queue_ops {
                if rec.obj_id != fence_id
                    || rec.ts_ns > ready_ts.saturating_add(500_000)
                    || !val_matches(rec.w4)
                {
                    continue;
                }
                if rec.sub() == QueueSubKind::SignalCall as u8
                    && best_call.is_none_or(|(_, prev)| rec.ts_ns >= prev.ts_ns)
                {
                    best_call = Some((tid, rec));
                } else if rec.sub() == QueueSubKind::SignalExec as u8
                    && best_exec.is_none_or(|(_, prev)| rec.ts_ns >= prev.ts_ns)
                {
                    best_exec = Some((tid, rec));
                }
            }
            // Check if DirectStorage signaled this fence.
            let ds_fence = snap
                .storage_events
                .iter()
                .filter(|(_, r)| {
                    r.w6 == fence_id
                        && (r.sub() == StorageSubKind::ReadyFenceGpu as u8
                            || r.sub() == StorageSubKind::ReadyFenceCpu as u8)
                        && r.ts_ns <= ready_ts.saturating_add(500_000)
                        && val_matches(r.w4)
                })
                .max_by_key(|(_, r)| r.ts_ns)
                .copied();

            if let Some((_, dsr)) = ds_fence {
                let qid = dsr.obj_id;
                let val = dsr.w4;
                let sub_mode = if dsr.sub() == StorageSubKind::ReadyFenceGpu as u8 {
                    "gpu_copy_queue"
                } else {
                    "cpu"
                };
                let submit = snap
                    .storage_events
                    .iter()
                    .filter(|(_, r)| r.obj_id == qid && r.sub() == StorageSubKind::Submit as u8 && r.ts_ns <= dsr.ts_ns)
                    .max_by_key(|(_, r)| r.ts_ns)
                    .map(|(_, r)| r.ts_ns);
                let exec_to_ready = Some(ready_ts.saturating_sub(dsr.ts_ns));
                let submit_to_exec = submit.map(|t| dsr.ts_ns.saturating_sub(t));
                return Some(ReadinessLink {
                    kind: "dstorage_fence",
                    detail: format!(
                        "{} -> Fence#{fence_id} val={val} ({sub_mode})",
                        format_dstorage_queue(qid)
                    ),
                    submit_to_exec_ns: submit_to_exec,
                    exec_to_ready_ns: exec_to_ready,
                });
            }

            if let Some((call_tid, call_rec)) = best_call {
                let caller = lookup_identity(&snap.dir, call_tid, call_rec.role());
                let val = call_rec.w4;
                let qkind = match call_rec.w5 as u32 {
                    0 => "Direct",
                    2 => "Compute",
                    3 => "Copy",
                    other => return Some(ReadinessLink {
                        kind: "gpu_fence",
                        detail: format!("Queue({other}) Signal(Fence#{fence_id} val={val}) by {}", caller.display_label()),
                        submit_to_exec_ns: None,
                        exec_to_ready_ns: Some(ready_ts.saturating_sub(call_rec.ts_ns)),
                    }),
                };
                let submit_to_exec = best_exec
                    .filter(|(_, er)| er.ts_ns >= call_rec.ts_ns)
                    .map(|(_, er)| er.ts_ns.saturating_sub(call_rec.ts_ns));
                let exec_base = best_exec.map_or(call_rec.ts_ns, |(_, er)| er.ts_ns);
                let exec_to_ready = Some(ready_ts.saturating_sub(exec_base));
                return Some(ReadinessLink {
                    kind: "gpu_fence",
                    detail: format!(
                        "Queue({qkind}) Signal(Fence#{fence_id} val={val}) by {}",
                        caller.display_label()
                    ),
                    submit_to_exec_ns: submit_to_exec,
                    exec_to_ready_ns: exec_to_ready,
                });
            }
            // Check CPU fence signal.
            let cpu_sig = snap
                .fence_events
                .iter()
                .filter(|(_, r)| {
                    r.obj_id == fence_id
                        && r.sub() == FenceSubKind::CpuSignal as u8
                        && r.ts_ns <= ready_ts.saturating_add(500_000)
                        && val_matches(r.w4)
                })
                .max_by_key(|(_, r)| r.ts_ns)
                .copied();
            if let Some((sig_tid, sr)) = cpu_sig {
                let signer = lookup_identity(&snap.dir, sig_tid, sr.role());
                return Some(ReadinessLink {
                    kind: "cpu_fence",
                    detail: format!(
                        "Fence#{fence_id} CPU Signal(val={}) by {}",
                        sr.w4,
                        signer.display_label()
                    ),
                    submit_to_exec_ns: None,
                    exec_to_ready_ns: Some(ready_ts.saturating_sub(sr.ts_ns)),
                });
            }
            Some(ReadinessLink {
                kind: "gpu_fence",
                detail: match target_val {
                    Some(v) => format!("Fence#{fence_id} val={v} (producer signal outside lookback window)"),
                    None => format!("Fence#{fence_id} (producer signal outside lookback window)"),
                },
                submit_to_exec_ns: None,
                exec_to_ready_ns: None,
            })
        }
        SignalSource::SwapchainLatency => {
            let sc_id = hop.wake_source_id;
            let submit = snap
                .queue_ops
                .iter()
                .filter(|(_, r)| {
                    r.obj_id == sc_id
                        && r.sub() == QueueSubKind::PresentSubmit as u8
                        && r.ts_ns <= ready_ts
                        && target_val.is_none_or(|tv| r.w4 == tv)
                })
                .max_by_key(|(_, r)| r.ts_ns)
                .copied();
            if let Some((_, pr)) = submit {
                return Some(ReadinessLink {
                    kind: "swapchain_latency",
                    detail: format!(
                        "Swapchain#{sc_id} Present timeline v={} completed on GPU",
                        pr.w4
                    ),
                    submit_to_exec_ns: None,
                    exec_to_ready_ns: Some(ready_ts.saturating_sub(pr.ts_ns)),
                });
            }
            Some(ReadinessLink {
                kind: "swapchain_latency",
                detail: match target_val {
                    Some(v) => format!("Swapchain#{sc_id} frame-latency permit released (timeline v={v})"),
                    None => format!("Swapchain#{sc_id} frame-latency permit released"),
                },
                submit_to_exec_ns: None,
                exec_to_ready_ns: None,
            })
        }
        SignalSource::DStorageEvent | SignalSource::DStorageFence | SignalSource::DStorageDecomp => {
            let qid = hop.wake_source_id;
            let qlabel = format_dstorage_queue(qid);
            let submit = snap
                .storage_events
                .iter()
                .filter(|(_, r)| {
                    r.obj_id == qid
                        && r.sub() == StorageSubKind::Submit as u8
                        && r.ts_ns <= ready_ts
                })
                .max_by_key(|(_, r)| r.ts_ns)
                .copied();
            if let Some((sub_tid, sr)) = submit {
                let submitter = lookup_identity(&snap.dir, sub_tid, sr.role());
                return Some(ReadinessLink {
                    kind: "dstorage",
                    detail: format!(
                        "{qlabel} batch ({} items) submitted by {}",
                        sr.w4,
                        submitter.display_label()
                    ),
                    submit_to_exec_ns: None,
                    exec_to_ready_ns: Some(ready_ts.saturating_sub(sr.ts_ns)),
                });
            }
            Some(ReadinessLink {
                kind: "dstorage",
                detail: format!("{qlabel} readiness notification"),
                submit_to_exec_ns: None,
                exec_to_ready_ns: None,
            })
        }
        _ => None,
    }
}

fn build_hop(
    snap: &SnapshotData,
    waiter_tid: u32,
    rec: &TraceRecord,
    clamp_start_ns: u64,
    clamp_end_ns: u64,
) -> WaitHop {
    let waiter = lookup_identity(&snap.dir, waiter_tid, rec.role());
    let obj_kind = rec.obj_kind();
    let obj_id = rec.obj_id;
    let obj_gen = rec.wait_obj_gen();
    let t_begin = rec.wait_begin_ns();
    let t_end = rec.ts_ns;
    let eff_start = t_begin.max(clamp_start_ns);
    let eff_end = t_end.min(clamp_end_ns);
    let clamped_dur_ns = eff_end.saturating_sub(eff_start);
    let outcome = WaitOutcome::from_u8(rec.sub());
    let wait_flags = rec.wait_flags();

    let mut waker_tid = rec.wait_waker_tid();
    let mut waker_role = rec.wait_waker_role();
    let mut wake_source = rec.wait_source();
    let mut wake_source_id = rec.wait_source_id();
    let mut wake_signal_ns = rec.wait_signal_ns();
    let mut wake_seq_lo32 = rec.wait_signal_seq_lo32();
    let mut confidence = rec.wait_confidence();
    let mut uncertainty_note: Option<String> = None;

    // Fallback correlation against captured Signal records when the wait did not
    // receive a direct node handoff or exact sequence match.
    if !matches!(outcome, WaitOutcome::TimedOut | WaitOutcome::Failed | WaitOutcome::FencePollBackoff)
        && obj_kind != WaitObjKind::Sleep
        && (waker_tid == 0
            || matches!(
                confidence,
                WakeConfidence::Unresolved | WakeConfidence::None | WakeConfidence::ConcurrentAmbiguous
            ))
    {
        let search_lo = t_begin.saturating_sub(1_000_000);
        let search_hi = t_end.saturating_add(250_000);
        let matches: Vec<(u32, TraceRecord)> = snap
            .signals
            .iter()
            .filter(|(_, s)| {
                s.obj_id == obj_id
                    && s.obj_kind() == obj_kind
                    && s.signal_obj_gen() == obj_gen
                    && s.ts_ns >= search_lo
                    && s.ts_ns <= search_hi
            })
            .copied()
            .collect();
        if matches.len() == 1 {
            let (stid, srec) = matches[0];
            waker_tid = stid;
            waker_role = srec.role();
            wake_source = srec.signal_source();
            wake_source_id = srec.signal_source_id();
            wake_signal_ns = srec.ts_ns;
            wake_seq_lo32 = srec.signal_seq() as u32;
            confidence = WakeConfidence::TimestampMatch;
        } else if matches.len() > 1 {
            // Multiple concurrent signals matched this exact object in the window:
            // report the closest preceding signal as candidate and preserve ambiguity!
            if let Some(&(stid, srec)) = matches
                .iter()
                .filter(|(_, s)| s.ts_ns <= t_end)
                .max_by_key(|(_, s)| s.ts_ns)
                .or_else(|| matches.last())
            {
                if waker_tid == 0 {
                    waker_tid = stid;
                    waker_role = srec.role();
                    wake_source = srec.signal_source();
                    wake_source_id = srec.signal_source_id();
                    wake_signal_ns = srec.ts_ns;
                    wake_seq_lo32 = srec.signal_seq() as u32;
                }
            }
            confidence = WakeConfidence::ConcurrentAmbiguous;
            uncertainty_note = Some(format!(
                "{} concurrent signals on same object in wait window",
                matches.len()
            ));
        } else if waker_tid == 0 {
            confidence = WakeConfidence::Unresolved;
            if !snap.overflowed_tids.is_empty() {
                uncertainty_note = Some(format!(
                    "no matching signal in window ({} thread ring(s) overflowed)",
                    snap.overflowed_tids.len()
                ));
            } else {
                uncertainty_note = Some("no matching signal recorded in trace window".into());
            }
        }
    }

    if confidence == WakeConfidence::ConcurrentAmbiguous && uncertainty_note.is_none() {
        uncertainty_note = Some("multiple concurrent signals raced during wait".into());
    }
    if confidence == WakeConfidence::Unresolved && uncertainty_note.is_none() {
        uncertainty_note = Some("signaler could not be resolved".into());
    }

    let waker = (waker_tid != 0).then(|| lookup_identity(&snap.dir, waker_tid, waker_role));
    let wake_lag_ns = (wake_signal_ns != 0 && t_end >= wake_signal_ns).then(|| t_end - wake_signal_ns);

    let mut hop = WaitHop {
        waiter,
        obj_kind,
        obj_id,
        obj_gen,
        obj_label: format_obj_label(obj_kind, obj_id, obj_gen),
        t_begin_ns: t_begin,
        t_end_ns: t_end,
        clamped_dur_ns,
        outcome,
        wait_flags,
        waker,
        wake_source,
        wake_source_id,
        wake_signal_ns,
        wake_lag_ns,
        confidence,
        uncertainty_note,
        readiness: None,
    };
    hop.readiness = find_readiness_link(snap, &hop, wake_seq_lo32);
    hop
}

/// Analyze all waits on `producer_tid` overlapping `[t_frame_start_ns, t_frame_end_ns]`,
/// resolve direct and transitive dependency chains, and explicitly report any uncertainty.
pub fn analyze_frame_waits(
    frame: u32,
    producer_tid: u32,
    t_frame_start_ns: u64,
    t_frame_end_ns: u64,
) -> Option<FrameWaitAnalysis> {
    if !enabled() || producer_tid == 0 || t_frame_end_ns <= t_frame_start_ns {
        return None;
    }
    // Look back 500 ms before frame start so queue submissions, fence arms, and
    // waits that began in the previous frame are captured.
    let lookback_start = t_frame_start_ns.saturating_sub(500_000_000);
    let snap = capture_snapshot(lookback_start, t_frame_end_ns);
    let producer = lookup_identity(&snap.dir, producer_tid, ThreadRole::Render);

    let mut prod_waits: Vec<TraceRecord> = snap
        .waits_by_tid
        .get(&producer_tid)
        .map(|v| {
            v.iter()
                .copied()
                .filter(|r| r.ts_ns > t_frame_start_ns && r.wait_begin_ns() < t_frame_end_ns)
                .collect()
        })
        .unwrap_or_default();
    prod_waits.sort_by_key(|r| (r.wait_begin_ns(), r.ts_ns));

    let mut breakdown = ProducerWaitBreakdown::default();
    let mut uncertainty: Vec<String> = Vec::new();
    if !snap.overflowed_tids.is_empty() {
        uncertainty.push(format!("ring_overflow({} threads)", snap.overflowed_tids.len()));
    }
    if snap.torn_reads > 0 {
        uncertainty.push(format!("torn_reads({})", snap.torn_reads));
    }

    // Build causal chains for each producer wait, merging intervals sequentially
    // so nested waits (e.g. APC during alertable wait) never double-count wall time.
    let mut chains: Vec<DependencyChain> = Vec::new();
    let mut covered_until = t_frame_start_ns;
    let mut unresolved_count = 0usize;
    let mut ambiguous_count = 0usize;

    for rec in &prod_waits {
        let clamped_lo = rec.wait_begin_ns().max(t_frame_start_ns).max(covered_until);
        let clamped_hi = rec.ts_ns.min(t_frame_end_ns);
        let non_overlap_ns = clamped_hi.saturating_sub(clamped_lo);
        if clamped_hi > covered_until {
            covered_until = clamped_hi;
        }
        breakdown.wait_count += 1;
        breakdown.total_wait_ns = breakdown.total_wait_ns.saturating_add(non_overlap_ns);

        let hop0 = build_hop(&snap, producer_tid, rec, t_frame_start_ns, t_frame_end_ns);
        let mut hops = vec![hop0];
        let mut visited: HashSet<u32> = HashSet::new();
        visited.insert(producer_tid);

        // Follow transitive upstream waits when a guest thread woke our thread and
        // spent a meaningful part of the wait interval itself blocked.
        let mut terminal_note: Option<String> = None;
        const MAX_DEPTH: usize = 6;
        while hops.len() < MAX_DEPTH {
            let cur = hops.last().unwrap();
            let cur_cat = classify_hop_category(cur);
            if matches!(
                cur_cat,
                DependencyCategory::GpuFence
                    | DependencyCategory::SwapchainLatency
                    | DependencyCategory::Storage
                    | DependencyCategory::CsFlush
                    | DependencyCategory::TimeoutOrSleep
                    | DependencyCategory::Audio
                    | DependencyCategory::Apc
                    | DependencyCategory::Unresolved
            ) {
                break;
            }
            let Some(ref waker) = cur.waker else {
                break;
            };
            // If this hop spent the majority of its clamped wait in post-signal wake lag
            // (>= 50% of clamped duration and >= 2 ms), the delay occurred AFTER the waker
            // already signaled (OS scheduler lag, priority/QoS starvation, or lock reacquire
            // delay), so walking further into the waker's earlier pre-signal waits would
            // misattribute the stall.
            if let Some(lag_ns) = cur.wake_lag_ns {
                if lag_ns >= 2_000_000 && lag_ns.saturating_mul(2) >= cur.clamped_dur_ns {
                    terminal_note = Some(format!(
                        "post-signal wakeup lag {:.2}ms on {} after signal from {} (scheduler preemption, priority/QoS starvation, or contention)",
                        lag_ns as f64 / 1e6,
                        cur.waiter.display_label(),
                        waker.display_label(),
                    ));
                    break;
                }
            }
            if !visited.insert(waker.tid) {
                terminal_note = Some(format!("cycle detected at {}", waker.display_label()));
                break;
            }
            let win_lo = cur.t_begin_ns;
            let win_hi = if cur.wake_signal_ns != 0 { cur.wake_signal_ns } else { cur.t_end_ns };
            let cur_dur = win_hi.saturating_sub(win_lo);
            if cur_dur < 200_000 {
                // Sub-0.2 ms hop: not worth chaining further.
                break;
            }
            // Find the longest traced wait on `waker.tid` overlapping `[win_lo, win_hi]`
            // and ending at or before `win_hi` (+small clock skew guard).
            let upstream = snap.waits_by_tid.get(&waker.tid).and_then(|v| {
                v.iter()
                    .filter(|r| {
                        r.ts_ns > win_lo
                            && r.wait_begin_ns() < win_hi
                            && r.ts_ns <= win_hi.saturating_add(250_000)
                    })
                    .max_by_key(|r| {
                        r.ts_ns.min(win_hi).saturating_sub(r.wait_begin_ns().max(win_lo))
                    })
                    .copied()
            });
            if let Some(up_rec) = upstream {
                let up_overlap = up_rec
                    .ts_ns
                    .min(win_hi)
                    .saturating_sub(up_rec.wait_begin_ns().max(win_lo));
                if up_overlap >= 200_000 && up_overlap.saturating_mul(5) >= cur_dur {
                    let next_hop = build_hop(&snap, waker.tid, &up_rec, win_lo, win_hi);
                    hops.push(next_hop);
                    continue;
                }
                let up_label = format_obj_label(up_rec.obj_kind(), up_rec.obj_id, up_rec.wait_obj_gen());
                if snap.overflowed_tids.contains(&waker.tid) {
                    terminal_note = Some(format!(
                        "upstream {} ring overflowed during window (longest seen wait {:.2}ms on {up_label} / {:.2}ms)",
                        waker.display_label(),
                        up_overlap as f64 / 1e6,
                        cur_dur as f64 / 1e6,
                    ));
                } else {
                    terminal_note = Some(format!(
                        "upstream {} spent most of interval running/active (longest wait {:.2}ms on {up_label} / {:.2}ms)",
                        waker.display_label(),
                        up_overlap as f64 / 1e6,
                        cur_dur as f64 / 1e6,
                    ));
                }
                break;
            }
            if snap.overflowed_tids.contains(&waker.tid) {
                terminal_note = Some(format!(
                    "upstream {} ring overflowed during window",
                    waker.display_label()
                ));
            } else {
                terminal_note = Some(format!(
                    "upstream {} had no traced blocking wait during interval (active CPU, spin, or preemption)",
                    waker.display_label()
                ));
            }
            break;
        }

        let last_hop = hops.last().unwrap();
        let terminal_cat = classify_hop_category(last_hop);
        // Only promote the producer wait's category to an upstream hardware/storage/timeout
        // terminal root if that upstream hop accounts for a substantial share (>= 25%) of
        // the producer wait; a brief 5 ms sleep/fence must not hijack a 150 ms stall.
        let attributed_cat = if hops.len() > 1
            && last_hop.clamped_dur_ns.saturating_mul(4) >= hops[0].clamped_dur_ns
            && matches!(
                terminal_cat,
                DependencyCategory::GpuFence
                    | DependencyCategory::SwapchainLatency
                    | DependencyCategory::Storage
                    | DependencyCategory::CsFlush
                    | DependencyCategory::TimeoutOrSleep
            )
        {
            terminal_cat
        } else {
            classify_hop_category(&hops[0])
        };

        if matches!(hops[0].confidence, WakeConfidence::Unresolved) {
            unresolved_count += 1;
        } else if matches!(hops[0].confidence, WakeConfidence::ConcurrentAmbiguous) {
            ambiguous_count += 1;
        }

        breakdown.add_category(attributed_cat, non_overlap_ns);
        chains.push(DependencyChain {
            hops,
            terminal_category: attributed_cat,
            terminal_note,
        });
    }

    if unresolved_count > 0 {
        uncertainty.push(format!("unresolved_waits({unresolved_count})"));
    }
    if ambiguous_count > 0 {
        uncertainty.push(format!("concurrent_ambiguous_waits({ambiguous_count})"));
    }

    // Keep the top 8 longest producer waits for compact reporting.
    chains.sort_by(|a, b| {
        b.hops[0]
            .clamped_dur_ns
            .cmp(&a.hops[0].clamped_dur_ns)
            .then_with(|| a.hops[0].t_begin_ns.cmp(&b.hops[0].t_begin_ns))
    });
    chains.truncate(8);

    Some(FrameWaitAnalysis {
        frame,
        producer,
        t_frame_start_ns,
        t_frame_end_ns,
        breakdown,
        chains,
        uncertainty,
        overflowed_tids: snap.overflowed_tids,
        torn_reads: snap.torn_reads,
    })
}

/// Format a human-readable wait-trace section for `[HITCH:FRAME]` logs.
pub fn format_analysis_report(a: &FrameWaitAnalysis) -> String {
    let mut out = String::new();
    let win_ms = a.t_frame_end_ns.saturating_sub(a.t_frame_start_ns) as f64 / 1_000_000.0;
    let unc = if a.uncertainty.is_empty() {
        "none".to_string()
    } else {
        a.uncertainty.join(", ")
    };
    let _ = writeln!(
        out,
        "  wait_trace (producer {}, frame #{}, window {win_ms:.1}ms, waits={}, total_wait={:.1}ms, uncertainty={unc}):",
        a.producer.display_label(),
        a.frame,
        a.breakdown.wait_count,
        a.breakdown.total_wait_ns as f64 / 1_000_000.0,
    );
    if a.chains.is_empty() {
        let _ = writeln!(out, "    (no blocking waits recorded on frame producer during frame window)");
        return out;
    }
    for (idx, chain) in a.chains.iter().enumerate() {
        let h0 = &chain.hops[0];
        let dur_ms = h0.clamped_dur_ns as f64 / 1_000_000.0;
        let rel_begin = h0.t_begin_ns.saturating_sub(a.t_frame_start_ns) as f64 / 1_000_000.0;
        let rel_end = h0.t_end_ns.saturating_sub(a.t_frame_start_ns) as f64 / 1_000_000.0;
        let waker_desc = match &h0.waker {
            Some(w) => format!(
                "woken by {} via {} ({})",
                w.display_label(),
                h0.wake_source.label(),
                h0.confidence.label()
            ),
            None if h0.outcome == WaitOutcome::TimedOut => "timed out (no signaler)".into(),
            None if h0.outcome == WaitOutcome::FencePollBackoff => {
                "tight GetCompletedValue poll backoff".into()
            }
            None => format!(
                "waker=UNKNOWN via {} ({})",
                h0.wake_source.label(),
                h0.confidence.label()
            ),
        };
        let lag_str = h0
            .wake_lag_ns
            .map(|ns| format!(", wake_lag={:.2}ms", ns as f64 / 1_000_000.0))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "    #{} dur={dur_ms:.2}ms [t+{rel_begin:.2}ms..+{rel_end:.2}ms] {} outcome={} cat={} -> {waker_desc}{lag_str}",
            idx + 1,
            h0.obj_label,
            h0.outcome.label(),
            chain.terminal_category.cause_label(),
        );
        if let Some(ref note) = h0.uncertainty_note {
            let _ = writeln!(out, "       uncertainty: {note}");
        }
        if let Some(ref rl) = h0.readiness {
            let timing = match (rl.submit_to_exec_ns, rl.exec_to_ready_ns) {
                (Some(se), Some(er)) => format!(
                    " (submit->exec={:.2}ms, exec->ready={:.2}ms)",
                    se as f64 / 1e6,
                    er as f64 / 1e6
                ),
                (None, Some(er)) => format!(" (submit->ready={:.2}ms)", er as f64 / 1e6),
                _ => String::new(),
            };
            let _ = writeln!(out, "       readiness[{}]: {}{timing}", rl.kind, rl.detail);
        }
        for (hop_idx, hop) in chain.hops.iter().enumerate().skip(1) {
            let h_dur = hop.clamped_dur_ns as f64 / 1_000_000.0;
            let h_waker = match &hop.waker {
                Some(w) => format!(
                    "woken by {} via {} ({})",
                    w.display_label(),
                    hop.wake_source.label(),
                    hop.confidence.label()
                ),
                None if hop.outcome == WaitOutcome::TimedOut => "timed out".into(),
                None => format!("waker=UNKNOWN ({})", hop.confidence.label()),
            };
            let h_lag = hop
                .wake_lag_ns
                .filter(|&ns| ns >= 500_000)
                .map(|ns| format!(", wake_lag={:.2}ms", ns as f64 / 1_000_000.0))
                .unwrap_or_default();
            let h_flags = format_wait_flags_suffix(hop.wait_flags);
            let _ = writeln!(
                out,
                "       <- hop{hop_idx}: {} waited {h_dur:.2}ms on {} ({}{h_flags}) -> {h_waker}{h_lag}",
                hop.waiter.display_label(),
                hop.obj_label,
                hop.outcome.label(),
            );
            if let Some(ref rl) = hop.readiness {
                let timing = match (rl.submit_to_exec_ns, rl.exec_to_ready_ns) {
                    (Some(se), Some(er)) => format!(
                        " (submit->exec={:.2}ms, exec->ready={:.2}ms)",
                        se as f64 / 1e6,
                        er as f64 / 1e6
                    ),
                    (None, Some(er)) => format!(" (submit->ready={:.2}ms)", er as f64 / 1e6),
                    _ => String::new(),
                };
                let _ = writeln!(out, "          readiness[{}]: {}{timing}", rl.kind, rl.detail);
            }
        }
        if let Some(ref note) = chain.terminal_note {
            let _ = writeln!(out, "       chain_end: {note}");
        }
    }
    out
}

/// Format active in-progress wait details for `[HITCH:STALL]` live watchdog reports.
pub fn format_active_wait_for_stall(target_tid: u32, now_ns: u64) -> Option<String> {
    if !enabled() || target_tid == 0 {
        return None;
    }
    let rings: Vec<Arc<ThreadTraceRing>> = {
        let g = RINGS.try_lock().ok()?;
        g.clone()
    };
    let ring = rings.iter().find(|r| r.tid.load(Ordering::Relaxed) == target_tid)?;
    let (kind, obj_id, obj_gen, _flags, start_ns) = ring.active_wait.snapshot()?;
    let dur_ms = now_ns.saturating_sub(start_ns) as f64 / 1_000_000.0;
    let label = format_obj_label(kind, obj_id, obj_gen);

    // Check recent signals or armed fences for this object in the last 5 seconds.
    let lookback = start_ns.saturating_sub(5_000_000_000);
    let dir = build_thread_directory(&rings);
    let mut last_sig: Option<(u32, TraceRecord)> = None;
    let mut armed_fence: Option<(u32, TraceRecord)> = None;
    for r in &rings {
        let tid = r.tid.load(Ordering::Relaxed);
        let (recs, _, _) = r.snapshot_window(lookback, now_ns);
        for rec in recs {
            if rec.rec_kind() == RecordKind::Signal
                && rec.obj_id == obj_id
                && rec.obj_kind() == kind
                && rec.signal_obj_gen() == obj_gen
                && last_sig.is_none_or(|(_, prev)| rec.ts_ns >= prev.ts_ns)
            {
                last_sig = Some((tid, rec));
            } else if rec.rec_kind() == RecordKind::FenceEvent
                && rec.sub() == FenceSubKind::ArmEvent as u8
                && rec.w5 == obj_id
                && armed_fence.is_none_or(|(_, prev)| rec.ts_ns >= prev.ts_ns)
            {
                armed_fence = Some((tid, rec));
            }
        }
    }
    let mut out = format!("  active wait on tid 0x{target_tid:x}: {label} for {dur_ms:.1}ms");
    if let Some((stid, sr)) = last_sig {
        let ago_ms = now_ns.saturating_sub(sr.ts_ns) as f64 / 1_000_000.0;
        let who = lookup_identity(&dir, stid, sr.role());
        let _ = write!(
            out,
            "; last_signal by {} via {} {ago_ms:.1}ms ago",
            who.display_label(),
            sr.signal_source().label()
        );
    } else {
        let _ = write!(out, "; last_signal=none_in_window");
    }
    if let Some((ftid, fr)) = armed_fence {
        let who = lookup_identity(&dir, ftid, fr.role());
        let _ = write!(
            out,
            "; armed_fence=Fence#{} val={} by {}",
            fr.obj_id,
            fr.w4,
            who.display_label()
        );
    }
    Some(out)
}

fn format_wait_flags_suffix(flags: u8) -> String {
    let mut parts: Vec<&'static str> = Vec::new();
    if flags & WAIT_FLAG_WAIT_MORPHED != 0 {
        parts.push("morphed");
    }
    if flags & WAIT_FLAG_SELF_UNLINKED != 0 {
        parts.push("self_unlinked");
    }
    if flags & WAIT_FLAG_HAD_TIMEOUT != 0 {
        parts.push("timeout");
    }
    if flags & WAIT_FLAG_WAIT_ALL != 0 {
        parts.push("wait_all");
    }
    if flags & WAIT_FLAG_ALERTABLE != 0 {
        parts.push("alertable");
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(", {}", parts.join(","))
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Format one JSONL record for `PORT_WAIT_TRACE_OUT` on a frame hitch.
pub fn format_analysis_jsonl(
    cause: &str,
    dt_ns: u64,
    ema_ns: u64,
    present_ns: u64,
    captured: bool,
    a: &FrameWaitAnalysis,
) -> String {
    let mut out = String::with_capacity(1024);
    let _ = write!(
        out,
        "{{\"frame\":{},\"cause\":{},\"captured\":{captured},\"dt_ms\":{:.3},\"ema_ms\":{:.3},\"present_ms\":{:.3},\"t_start_ns\":{},\"t_end_ns\":{},\"producer\":{{\"tid\":{},\"name\":{},\"role\":{}}},\"wait_breakdown\":{{\"total_ms\":{:.3},\"wait_count\":{},\"gpu_fence_ms\":{:.3},\"swapchain_latency_ms\":{:.3},\"storage_ms\":{:.3},\"cs_flush_ms\":{:.3},\"lock_ms\":{:.3},\"thread_dep_ms\":{:.3},\"timeout_or_sleep_ms\":{:.3},\"audio_ms\":{:.3},\"apc_ms\":{:.3},\"unresolved_ms\":{:.3}}},\"uncertainty\":[",
        a.frame,
        json_escape(cause),
        dt_ns as f64 / 1e6,
        ema_ns as f64 / 1e6,
        present_ns as f64 / 1e6,
        a.t_frame_start_ns,
        a.t_frame_end_ns,
        a.producer.tid,
        json_escape(&a.producer.name),
        json_escape(a.producer.role.as_str()),
        a.breakdown.total_wait_ns as f64 / 1e6,
        a.breakdown.wait_count,
        a.breakdown.gpu_fence_ns as f64 / 1e6,
        a.breakdown.swapchain_latency_ns as f64 / 1e6,
        a.breakdown.storage_ns as f64 / 1e6,
        a.breakdown.cs_flush_ns as f64 / 1e6,
        a.breakdown.lock_ns as f64 / 1e6,
        a.breakdown.thread_dep_ns as f64 / 1e6,
        a.breakdown.timeout_or_sleep_ns as f64 / 1e6,
        a.breakdown.audio_ns as f64 / 1e6,
        a.breakdown.apc_ns as f64 / 1e6,
        a.breakdown.unresolved_ns as f64 / 1e6,
    );
    for (i, u) in a.uncertainty.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&json_escape(u));
    }
    out.push_str("],\"chains\":[");
    for (ci, chain) in a.chains.iter().enumerate() {
        if ci > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"category\":{},\"terminal_note\":{},\"hops\":[",
            json_escape(chain.terminal_category.cause_label()),
            chain
                .terminal_note
                .as_deref()
                .map(json_escape)
                .unwrap_or_else(|| "null".into()),
        );
        for (hi, h) in chain.hops.iter().enumerate() {
            if hi > 0 {
                out.push(',');
            }
            let waker_json = match &h.waker {
                Some(w) => format!(
                    "{{\"tid\":{},\"is_host\":{},\"name\":{},\"role\":{},\"priority\":{},\"qos\":{}}}",
                    w.tid,
                    w.is_host,
                    json_escape(&w.name),
                    json_escape(w.role.as_str()),
                    w.priority.map(|p| p.to_string()).unwrap_or_else(|| "null".into()),
                    json_escape(w.qos),
                ),
                None => "null".into(),
            };
            let readiness_json = match &h.readiness {
                Some(rl) => format!(
                    "{{\"kind\":{},\"detail\":{},\"submit_to_exec_ms\":{},\"exec_to_ready_ms\":{}}}",
                    json_escape(rl.kind),
                    json_escape(&rl.detail),
                    rl.submit_to_exec_ns
                        .map(|n| format!("{:.3}", n as f64 / 1e6))
                        .unwrap_or_else(|| "null".into()),
                    rl.exec_to_ready_ns
                        .map(|n| format!("{:.3}", n as f64 / 1e6))
                        .unwrap_or_else(|| "null".into()),
                ),
                None => "null".into(),
            };
            let _ = write!(
                out,
                "{{\"waiter\":{{\"tid\":{},\"name\":{},\"role\":{},\"priority\":{},\"qos\":{}}},\"obj_kind\":{},\"obj_id\":{},\"obj_gen\":{},\"obj_label\":{},\"t_begin_ns\":{},\"t_end_ns\":{},\"dur_ms\":{:.3},\"outcome\":{},\"wait_flags\":{},\"wake_source\":{},\"confidence\":{},\"wake_lag_ms\":{},\"waker\":{},\"readiness\":{},\"uncertainty\":{}}}",
                h.waiter.tid,
                json_escape(&h.waiter.name),
                json_escape(h.waiter.role.as_str()),
                h.waiter.priority.map(|p| p.to_string()).unwrap_or_else(|| "null".into()),
                json_escape(h.waiter.qos),
                json_escape(h.obj_kind.label()),
                h.obj_id,
                h.obj_gen,
                json_escape(&h.obj_label),
                h.t_begin_ns,
                h.t_end_ns,
                h.clamped_dur_ns as f64 / 1e6,
                json_escape(h.outcome.label()),
                h.wait_flags,
                json_escape(h.wake_source.label()),
                json_escape(h.confidence.label()),
                h.wake_lag_ns
                    .map(|n| format!("{:.3}", n as f64 / 1e6))
                    .unwrap_or_else(|| "null".into()),
                waker_json,
                readiness_json,
                h.uncertainty_note
                    .as_deref()
                    .map(json_escape)
                    .unwrap_or_else(|| "null".into()),
            );
        }
        out.push_str("]}");
    }
    out.push_str("]}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::{self, Event, KObject, Semaphore, WaitResult};
    use std::sync::atomic::AtomicU32;
    use std::time::Duration;

    struct TraceGuard(bool);

    impl TraceGuard {
        fn enable() -> Self {
            let prev = set_enabled(true);
            reset_for_test();
            Self(prev)
        }
    }

    impl Drop for TraceGuard {
        fn drop(&mut self) {
            reset_for_test();
            set_enabled(self.0);
        }
    }

    #[test]
    fn stable_object_ids_and_addr_gen_protect_against_reuse() {
        let _g = TraceGuard::enable();
        let id1 = next_object_id();
        let id2 = next_object_id();
        assert_ne!(id1, id2);
        assert!(id2 > id1);

        let fake_addr = 0x7FFF_0010_0040usize;
        let g0 = addr_gen(WaitObjKind::CriticalSection, fake_addr);
        bump_addr_gen(WaitObjKind::CriticalSection, fake_addr);
        let g1 = addr_gen(WaitObjKind::CriticalSection, fake_addr);
        assert_ne!(g0, g1);

        // Distinct kind at same address hashes independently or still stays valid.
        let cv_g0 = addr_gen(WaitObjKind::CondVar, fake_addr);
        bump_addr_gen(WaitObjKind::CondVar, fake_addr);
        assert_ne!(cv_g0, addr_gen(WaitObjKind::CondVar, fake_addr));

        // Verify generation mismatch prevents stale signals from correlating across reuse.
        let t_start = crate::hitch::now_ns();
        let prod_tid = current_tid_and_role().0;
        let addr = 0x7FFF_0020_0080usize;
        let gen1 = addr_gen(WaitObjKind::CondVar, addr);
        let waker_done = std::sync::Arc::new(std::sync::Barrier::new(2));
        let waker_done_c = Arc::clone(&waker_done);
        let th = std::thread::Builder::new()
            .name("worker-reuse-sig".into())
            .spawn(move || {
                let _ = record_signal_and_stamp(
                    WaitObjKind::CondVar,
                    addr as u64,
                    gen1,
                    SignalContext::guest_api(),
                    SIG_WAKE_ONE,
                    0,
                    None,
                );
                waker_done_c.wait();
            })
            .unwrap();
        waker_done.wait();
        th.join().unwrap();

        bump_addr_gen(WaitObjKind::CondVar, addr);
        let gen2 = addr_gen(WaitObjKind::CondVar, addr);
        assert_ne!(gen1, gen2);
        let w0 = crate::hitch::now_ns();
        std::thread::sleep(Duration::from_millis(2));
        let w1 = crate::hitch::now_ns();
        let mut unresolved = WakeInfo::empty();
        unresolved.confidence = WakeConfidence::Unresolved as u8;
        record_wait_end(
            WaitObjKind::CondVar,
            addr as u64,
            gen2,
            w0,
            w1,
            WaitOutcome::Signaled,
            0,
            unresolved,
        );
        let t_end = crate::hitch::now_ns();
        let an = analyze_frame_waits(10, prod_tid, t_start, t_end).expect("analysis");
        assert_eq!(an.chains.len(), 1);
        assert_eq!(an.chains[0].hops[0].waker.as_ref().map(|w| w.tid), None);
        assert_eq!(an.chains[0].hops[0].confidence, WakeConfidence::Unresolved);
        assert_eq!(an.chains[0].terminal_category, DependencyCategory::Unresolved);
    }

    #[test]
    fn thread_role_classifier_is_generic_and_covers_host_and_guest_roles() {
        assert_eq!(
            classify_thread_role(0x100, "", 0, 1, 0x100, 0x200, 0x300, false),
            ThreadRole::Main
        );
        assert_eq!(
            classify_thread_role(0x200, "InternalRenderThread", 0, 1, 0x100, 0x200, 0x300, false),
            ThreadRole::Render
        );
        assert_eq!(
            classify_thread_role(0x300, "Submit Thread", 0, 1, 0x100, 0x200, 0x300, false),
            ThreadRole::Submit
        );
        assert_eq!(
            classify_thread_role(0x400, "Archive IO", 0, 1, 0x100, 0x200, 0x300, false),
            ThreadRole::Io
        );
        assert_eq!(
            classify_thread_role(0x500, "Worker 3", 0, 1, 0x100, 0x200, 0x300, false),
            ThreadRole::Jobs
        );
        assert_eq!(
            classify_thread_role(HOST_TID_FLAG | 1, "d3d12-metal-cs", 0, 1, 0, 0, 0, true),
            ThreadRole::Submit
        );
        assert_eq!(
            classify_thread_role(HOST_TID_FLAG | 2, "port.mtl.shared_event_listener", 0, 1, 0, 0, 0, true),
            ThreadRole::GpuFeedback
        );
        assert_eq!(
            classify_thread_role(HOST_TID_FLAG | 3, "dstorage-queue-0", 0, 1, 0, 0, 0, true),
            ThreadRole::DStorage
        );
    }

    #[test]
    fn signaled_event_wait_attributes_exact_waker_and_timestamps() {
        let _g = TraceGuard::enable();
        let ev = Arc::new(Event::new(false, false, Some("TestSignalEv".into())));
        let ev_id = ev.obj_id();
        let waker_tid_slot = Arc::new(AtomicU32::new(0));

        let t_start = crate::hitch::now_ns();
        let ev_c = Arc::clone(&ev);
        let tid_c = Arc::clone(&waker_tid_slot);
        let th = std::thread::Builder::new()
            .name("worker-job-sig".into())
            .spawn(move || {
                // Simulate a Win32 guest worker thread (has TEB + Windows TID + description).
                let _ = crate::teb::thread_id();
                refresh_current_thread_identity("worker-job-sig");
                tid_c.store(current_tid_and_role().0, Ordering::Release);
                std::thread::sleep(Duration::from_millis(12));
                ev_c.set();
            })
            .unwrap();

        let res = ev.wait_single_fast(Some(Duration::from_secs(2)));
        assert_eq!(res, WaitResult::Object(0));
        th.join().unwrap();
        let t_end = crate::hitch::now_ns();
        let prod_tid = current_tid_and_role().0;

        let expected_waker = waker_tid_slot.load(Ordering::Acquire);
        assert_ne!(expected_waker, 0);
        assert_ne!(expected_waker, prod_tid);

        let an = analyze_frame_waits(42, prod_tid, t_start, t_end).expect("analysis");
        assert_eq!(an.frame, 42);
        assert_eq!(an.chains.len(), 1);
        let hop = &an.chains[0].hops[0];
        assert_eq!(hop.obj_kind, WaitObjKind::EventAuto);
        assert_eq!(hop.obj_id, ev_id);
        assert!(hop.obj_label.contains("TestSignalEv"));
        assert!(matches!(hop.outcome, WaitOutcome::Signaled | WaitOutcome::SignaledSpun));
        assert!(matches!(
            hop.confidence,
            WakeConfidence::DirectHandoff | WakeConfidence::ExactSeqMatch
        ));
        let waker = hop.waker.as_ref().expect("waker resolved");
        assert_eq!(waker.tid, expected_waker);
        assert_eq!(waker.role, ThreadRole::Jobs);
        assert!(hop.clamped_dur_ns >= 8_000_000, "dur={}", hop.clamped_dur_ns);
        assert!(hop.t_begin_ns >= t_start && hop.t_end_ns <= t_end);
        assert_eq!(an.chains[0].terminal_category, DependencyCategory::ThreadDependency);
        assert!(
            an.chains[0]
                .terminal_note
                .as_deref()
                .is_some_and(|n| n.contains("no traced blocking wait")),
            "expected terminal note explaining upstream had no wait, got {:?}",
            an.chains[0].terminal_note
        );
    }

    #[test]
    fn timed_out_waits_report_timeout_without_fabricating_signaler() {
        let _g = TraceGuard::enable();
        let ev = Arc::new(Event::new(false, false, None));
        let t_start = crate::hitch::now_ns();

        // Single-object timeout.
        assert_eq!(ev.wait_single_fast(Some(Duration::from_millis(8))), WaitResult::Timeout);

        // WaitOnAddress timeout.
        let mut word: u32 = 7;
        let cmp: u32 = 7;
        let ok = unsafe {
            crate::sync::WaitOnAddress(
                (&mut word as *mut u32).cast(),
                (&cmp as *const u32).cast(),
                4,
                8,
            )
        };
        assert_eq!(ok, crate::types::FALSE);

        // Multi-object timeout.
        let ev2 = Arc::new(Event::new(true, false, None));
        let objs: [Arc<dyn KObject>; 2] = [ev.clone(), ev2.clone()];
        assert_eq!(
            handles::wait_for_duration(&objs, false, Some(Duration::from_millis(8)), false),
            WaitResult::Timeout
        );
        let t_end = crate::hitch::now_ns();
        let prod_tid = current_tid_and_role().0;

        let an = analyze_frame_waits(77, prod_tid, t_start, t_end).expect("analysis");
        assert_eq!(an.chains.len(), 3);
        for chain in &an.chains {
            assert_eq!(chain.terminal_category, DependencyCategory::TimeoutOrSleep);
            assert_eq!(chain.hops[0].outcome, WaitOutcome::TimedOut);
            assert!(chain.hops[0].waker.is_none());
            assert_eq!(chain.hops[0].confidence, WakeConfidence::None);
        }
        assert_eq!(an.breakdown.dominant_category().map(|(c, _)| c), Some(DependencyCategory::TimeoutOrSleep));
    }

    #[test]
    fn multi_wait_any_and_wait_all_preserve_semantics_and_attribute_limiting_signaler() {
        let _g = TraceGuard::enable();

        // Part 1: WaitForMultipleObjects(wait_any) wakes on index 1.
        let e0 = Arc::new(Event::new(false, false, Some("Any0".into())));
        let e1 = Arc::new(Event::new(false, false, Some("Any1".into())));
        let waker_any = Arc::new(AtomicU32::new(0));
        let t0 = crate::hitch::now_ns();
        let e1_c = Arc::clone(&e1);
        let w_c = Arc::clone(&waker_any);
        let th1 = std::thread::Builder::new()
            .name("io-worker-any".into())
            .spawn(move || {
                w_c.store(current_tid_and_role().0, Ordering::Release);
                std::thread::sleep(Duration::from_millis(10));
                e1_c.set();
            })
            .unwrap();
        let objs: [Arc<dyn KObject>; 2] = [e0.clone(), e1.clone()];
        let r = handles::wait_for_duration(&objs, false, Some(Duration::from_secs(2)), false);
        assert_eq!(r, WaitResult::Object(1));
        th1.join().unwrap();
        let t1 = crate::hitch::now_ns();
        let prod_tid = current_tid_and_role().0;

        let an_any = analyze_frame_waits(101, prod_tid, t0, t1).expect("any analysis");
        assert_eq!(an_any.chains.len(), 1);
        assert_eq!(an_any.chains[0].hops[0].obj_id, e1.obj_id());
        assert_eq!(
            an_any.chains[0].hops[0].waker.as_ref().map(|w| w.tid),
            Some(waker_any.load(Ordering::Acquire))
        );
        assert_ne!(an_any.chains[0].hops[0].wait_flags & WAIT_FLAG_MULTI_OBJ, 0);
        assert_eq!(an_any.chains[0].hops[0].wait_flags & WAIT_FLAG_WAIT_ALL, 0);

        // Part 2: WaitForMultipleObjects(wait_all) wakes only after BOTH are set;
        // limiting signaler is the second thread.
        let a0 = Arc::new(Event::new(true, false, Some("All0".into())));
        let a1 = Arc::new(Event::new(true, false, Some("All1".into())));
        let waker_second = Arc::new(AtomicU32::new(0));
        let t2 = crate::hitch::now_ns();
        let a0_c = Arc::clone(&a0);
        let th_a = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            a0_c.set();
        });
        let a1_c = Arc::clone(&a1);
        let ws_c = Arc::clone(&waker_second);
        let th_b = std::thread::Builder::new()
            .name("worker-all-limiting".into())
            .spawn(move || {
                ws_c.store(current_tid_and_role().0, Ordering::Release);
                std::thread::sleep(Duration::from_millis(18));
                a1_c.set();
            })
            .unwrap();
        let objs2: [Arc<dyn KObject>; 2] = [a0.clone(), a1.clone()];
        let r2 = handles::wait_for_duration(&objs2, true, Some(Duration::from_secs(2)), false);
        assert_eq!(r2, WaitResult::Object(0));
        th_a.join().unwrap();
        th_b.join().unwrap();
        let t3 = crate::hitch::now_ns();

        let an_all = analyze_frame_waits(102, prod_tid, t2, t3).expect("all analysis");
        assert_eq!(an_all.chains.len(), 1);
        assert_ne!(an_all.chains[0].hops[0].wait_flags & WAIT_FLAG_WAIT_ALL, 0);
        assert_eq!(
            an_all.chains[0].hops[0].waker.as_ref().map(|w| w.tid),
            Some(waker_second.load(Ordering::Acquire))
        );
    }

    #[test]
    fn concurrent_waits_preserve_permit_conservation_and_flag_ambiguous_races() {
        let _g = TraceGuard::enable();
        let sem = Arc::new(Semaphore::new(0, 16, None));
        let woken = Arc::new(AtomicU32::new(0));
        let n_waiters = 4usize;

        let mut handles_vec = Vec::new();
        for i in 0..n_waiters {
            let s = Arc::clone(&sem);
            let w = Arc::clone(&woken);
            handles_vec.push(
                std::thread::Builder::new()
                    .name(format!("concurrent-waiter-{i}"))
                    .spawn(move || {
                        let r = s.wait_single_fast(Some(Duration::from_secs(2)));
                        assert_eq!(r, WaitResult::Object(0));
                        w.fetch_add(1, Ordering::AcqRel);
                    })
                    .unwrap(),
            );
        }
        std::thread::sleep(Duration::from_millis(8));
        // Release exactly 4 permits from 2 concurrent releasers (2 each).
        let s1 = Arc::clone(&sem);
        let s2 = Arc::clone(&sem);
        let r1 = std::thread::spawn(move || assert!(s1.release(2).is_some()));
        let r2 = std::thread::spawn(move || assert!(s2.release(2).is_some()));
        r1.join().unwrap();
        r2.join().unwrap();
        for h in handles_vec {
            h.join().unwrap();
        }
        assert_eq!(woken.load(Ordering::Acquire), n_waiters as u32);
        // Zero leftover permits.
        assert_eq!(sem.wait_single_fast(Some(Duration::ZERO)), WaitResult::Timeout);

        // Concurrent signal ambiguity detection on LastSignalStamp (spin race with >1 signal).
        let stamp = LastSignalStamp::new();
        let obj_id = next_object_id();
        let seq0 = stamp.current_seq();
        let mut info1 = WakeInfo {
            waker_tid: 0x111,
            waker_role: ThreadRole::Jobs as u8,
            source: SignalSource::GuestApi as u8,
            signal_ns: 1000,
            obj_id,
            ..WakeInfo::empty()
        };
        let mut info2 = WakeInfo {
            waker_tid: 0x222,
            waker_role: ThreadRole::Jobs as u8,
            source: SignalSource::GuestApi as u8,
            signal_ns: 2000,
            obj_id,
            ..WakeInfo::empty()
        };
        stamp.publish(&mut info1);
        stamp.publish(&mut info2);
        let resolved = resolve_from_stamp(&stamp, seq0, obj_id);
        assert_eq!(
            WakeConfidence::from_u8(resolved.confidence),
            WakeConfidence::ConcurrentAmbiguous
        );
    }

    #[test]
    fn bucketed_waits_preserve_reused_events_signal_sequences_and_fence_values() {
        let _g = TraceGuard::enable();
        let events = [
            Arc::new(Event::new(false, false, None)),
            Arc::new(Event::new(false, false, None)),
        ];
        let objects: Vec<Arc<dyn KObject>> =
            events.iter().map(|e| e.clone() as Arc<dyn KObject>).collect();
        let fence = next_object_id();
        let start = crate::hitch::now_ns();
        let signal = |event: &Event, value| {
            record_queue_op(QueueSubKind::SignalCall, 0, fence, value);
            record_queue_op(QueueSubKind::SignalExec, 0, fence, value);
            event.set_with_context(SignalContext::gpu_fence(fence, value));
        };
        signal(&events[0], 0x1_0000_0011);
        events[0].reset();

        // A's second signal is this waiter's first handoff. B's first signal
        // then reaches the same waiter in its second registration.
        let cases = [(0, 2, 0x2_0000_0022), (1, 1, 0x3_0000_0033)];
        std::thread::scope(|scope| {
            let (next, ready) = std::sync::mpsc::sync_channel::<usize>(0);
            let events = &events;
            scope.spawn(move || {
                for (i, _, value) in cases {
                    assert_eq!(ready.recv().unwrap(), i);
                    let end = std::time::Instant::now() + Duration::from_secs(5);
                    while events[i].diag_state().3 == 0 {
                        assert!(std::time::Instant::now() < end, "bucketed waiter did not register");
                        std::thread::yield_now();
                    }
                    // The waiter releases this lock after installing and arming its bucket entries.
                    let _registered = handles::wait_lock();
                    signal(&events[i], value);
                }
            });
            for (i, _, _) in cases {
                next.send(i).unwrap();
                assert_eq!(handles::wait_for(&objects, false, 5000, false), WaitResult::Object(i));
            }
        });

        let end = crate::hitch::now_ns();
        let tid = current_tid_and_role().0;
        let snap = capture_snapshot(start, end);
        let waits = &snap.waits_by_tid[&tid];
        assert_eq!(waits.len(), cases.len());
        for (rec, (i, seq, value)) in waits.iter().zip(cases) {
            assert_eq!(rec.obj_id, events[i].obj_id());
            assert_eq!(rec.wait_confidence(), WakeConfidence::DirectHandoff);
            let hop = build_hop(&snap, tid, rec, start, end);
            assert_eq!(recover_signal_value(&snap, &hop, rec.wait_signal_seq_lo32()), Some(value));
            assert_eq!(rec.wait_signal_seq_lo32(), seq);
            assert!(hop.readiness.unwrap().detail.contains(&format!("val={value}")));
        }
    }

    #[test]
    fn unsequenced_apc_handoffs_use_the_waiter_version_for_freshness() {
        let waiter = WaiterWakeStamp::new();
        let wake = WakeInfo {
            source: SignalSource::Apc as u8,
            confidence: WakeConfidence::DirectHandoff as u8,
            ..WakeInfo::empty()
        };
        for _ in 0..2 {
            let before = waiter.version();
            assert!(waiter.snapshot_after(before).is_none());
            waiter.forward(&wake);
            let delivered = waiter.snapshot_after(before).unwrap();
            assert_eq!(delivered.signal_seq, 0);
            assert_eq!(delivered.confidence, wake.confidence);
            assert_eq!(delivered.source, wake.source);
        }
    }

    #[test]
    fn concurrent_signal_snapshots_pair_each_sequence_with_its_publisher() {
        const WRITERS: usize = 8;
        const SIGNALS: usize = 1024;
        let stamp = LastSignalStamp::new();
        let start = std::sync::Barrier::new(WRITERS);
        let records = std::thread::scope(|scope| {
            let mut threads = Vec::new();
            for writer in 0..WRITERS {
                let (stamp, start) = (&stamp, &start);
                threads.push(scope.spawn(move || {
                    let mut records = Vec::with_capacity(SIGNALS);
                    start.wait();
                    for n in 0..SIGNALS {
                        let mut info = WakeInfo {
                            waker_tid: writer as u32 + 1,
                            source_val: n as u64,
                            ..WakeInfo::empty()
                        };
                        let seq = stamp.publish(&mut info);
                        assert_eq!(info.signal_seq, seq);
                        records.push((info, stamp.snapshot()));
                    }
                    records
                }));
            }
            threads
                .into_iter()
                .flat_map(|t| t.join().unwrap())
                .collect::<Vec<_>>()
        });

        assert_eq!(stamp.current_seq(), (WRITERS * SIGNALS) as u64);
        let mut published = vec![None; records.len() + 1];
        for (info, _) in &records {
            let owner = (info.waker_tid, info.source_val);
            assert!(published[info.signal_seq as usize].replace(owner).is_none());
        }
        let last = stamp.snapshot().unwrap();
        assert_eq!(last.signal_seq, stamp.current_seq());
        for snapshot in records
            .iter()
            .filter_map(|(_, snapshot)| *snapshot)
            .chain([last])
        {
            assert_eq!(
                published[snapshot.signal_seq as usize],
                Some((snapshot.waker_tid, snapshot.source_val))
            );
        }
    }

    #[test]
    fn transitive_two_hop_chain_connects_gpu_fence_and_dstorage_readiness() {
        let _g = TraceGuard::enable();
        let prod_tid = current_tid_and_role().0;

        // Hop 0: Producer waits on ev_prod.
        // Hop 1: Worker waits on ev_fence (armed on Fence#fid val=99 after Queue::Signal),
        // then signals ev_prod.
        let ev_prod = Arc::new(Event::new(false, false, Some("FrameDone".into())));
        let ev_fence = Arc::new(Event::new(false, false, Some("FenceEv".into())));
        let fence_id = next_object_id();
        let fence_val = 99u64;

        let t_start = crate::hitch::now_ns();
        record_queue_op(QueueSubKind::SignalCall, 0, fence_id, fence_val);
        record_queue_op(QueueSubKind::SignalExec, 0, fence_id, fence_val);
        record_fence_event(FenceSubKind::ArmEvent, fence_id, fence_val, ev_fence.obj_id());

        let ep_c = Arc::clone(&ev_prod);
        let ef_c = Arc::clone(&ev_fence);
        let th_worker = std::thread::Builder::new()
            .name("worker-render-helper".into())
            .spawn(move || {
                assert_eq!(ef_c.wait_single_fast(Some(Duration::from_secs(2))), WaitResult::Object(0));
                ep_c.set();
            })
            .unwrap();

        let ef_gpu = Arc::clone(&ev_fence);
        let th_gpu = std::thread::Builder::new()
            .name("port.mtl.shared_event_listener".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(12));
                ef_gpu.set_with_context(SignalContext::gpu_fence(fence_id, fence_val));
            })
            .unwrap();

        assert_eq!(ev_prod.wait_single_fast(Some(Duration::from_secs(2))), WaitResult::Object(0));
        th_worker.join().unwrap();
        th_gpu.join().unwrap();
        let t_end = crate::hitch::now_ns();

        let an = analyze_frame_waits(200, prod_tid, t_start, t_end).expect("analysis");
        assert_eq!(an.chains.len(), 1);
        let chain = &an.chains[0];
        assert_eq!(chain.hops.len(), 2, "expected 2-hop transitive chain: {:?}", chain.hops);
        assert_eq!(chain.terminal_category, DependencyCategory::GpuFence);
        let rl = chain.hops[1].readiness.as_ref().expect("gpu_fence readiness link");
        assert_eq!(rl.kind, "gpu_fence");
        assert!(rl.detail.contains(&format!("Fence#{fence_id} val={fence_val}")));
        assert!(rl.submit_to_exec_ns.is_some());
        assert!(rl.exec_to_ready_ns.is_some());

        // Also validate DirectStorage readiness link on a second wait.
        let ds_q = next_object_id();
        register_obj_meta(ds_q, ObjMeta::DStorageQueue("Streaming".into()));
        let ev_ds = Arc::new(Event::new(false, false, None));
        let t_ds0 = crate::hitch::now_ns();
        record_storage_event(StorageSubKind::Submit, ds_q, 0, 8);
        let ev_ds_c = Arc::clone(&ev_ds);
        let th_ds = std::thread::Builder::new()
            .name("dstorage-queue-0".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(10));
                record_storage_event(StorageSubKind::ReadyEvent, ds_q, ev_ds_c.obj_id(), 0);
                ev_ds_c.set_with_context(SignalContext::dstorage_event(ds_q, 0));
            })
            .unwrap();
        assert_eq!(ev_ds.wait_single_fast(Some(Duration::from_secs(2))), WaitResult::Object(0));
        th_ds.join().unwrap();
        let t_ds1 = crate::hitch::now_ns();

        let an_ds = analyze_frame_waits(201, prod_tid, t_ds0, t_ds1).expect("ds analysis");
        assert_eq!(an_ds.chains.len(), 1);
        assert_eq!(an_ds.chains[0].terminal_category, DependencyCategory::Storage);
        let rl_ds = an_ds.chains[0].hops[0].readiness.as_ref().expect("dstorage readiness link");
        assert_eq!(rl_ds.kind, "dstorage");
        assert!(rl_ds.detail.contains("Streaming"));
        assert!(rl_ds.exec_to_ready_ns.is_some());
    }

    #[test]
    fn ring_overflow_and_unresolved_wait_report_explicit_uncertainty() {
        let _g = TraceGuard::enable();
        let prod_tid = current_tid_and_role().0;
        let t_start = crate::hitch::now_ns();

        // Spawn a noisy thread that overflows its 2048-slot ring buffer after t_start.
        let th_noisy = std::thread::Builder::new()
            .name("worker-noisy".into())
            .spawn(move || {
                let dummy = next_object_id();
                for _ in 0..(THREAD_RING_CAP + 256) {
                    let _ = record_signal_and_stamp(
                        WaitObjKind::EventAuto,
                        dummy,
                        0,
                        SignalContext::guest_api(),
                        SIG_SET,
                        0,
                        None,
                    );
                }
            })
            .unwrap();
        th_noisy.join().unwrap();

        // Record an unresolved producer wait with no matching signal.
        let w0 = crate::hitch::now_ns();
        std::thread::sleep(Duration::from_millis(3));
        let w1 = crate::hitch::now_ns();
        let mut u = WakeInfo::empty();
        u.confidence = WakeConfidence::Unresolved as u8;
        record_wait_end(
            WaitObjKind::EventAuto,
            next_object_id(),
            0,
            w0,
            w1,
            WaitOutcome::Signaled,
            0,
            u,
        );
        let t_end = crate::hitch::now_ns();

        let an = analyze_frame_waits(300, prod_tid, t_start, t_end).expect("analysis");
        assert!(!an.overflowed_tids.is_empty(), "expected overflowed ring to be flagged");
        assert_eq!(an.chains.len(), 1);
        assert_eq!(an.chains[0].terminal_category, DependencyCategory::Unresolved);
        assert!(
            an.uncertainty.iter().any(|u| u.contains("ring_overflow")),
            "expected ring overflow uncertainty, got {:?}",
            an.uncertainty
        );
        let report = format_analysis_report(&an);
        assert!(report.contains("WAIT_UNRESOLVED"));
        let jsonl = format_analysis_jsonl("WAIT_UNRESOLVED", t_end - t_start, 16_666_667, 50_000, true, &an);
        assert!(jsonl.contains(r#""captured":true"#));
        assert!(jsonl.contains("\"cause\":\"WAIT_UNRESOLVED\""));
        assert!(jsonl.contains("ring_overflow"));
    }

    #[test]
    fn brief_upstream_sleep_does_not_hijack_long_dependency_category() {
        let _g = TraceGuard::enable();
        let prod_tid = current_tid_and_role().0;
        let ev = Arc::new(Event::new(false, false, None));
        let ev_w = Arc::clone(&ev);

        let t_start = crate::hitch::now_ns();
        let worker = std::thread::Builder::new()
            .name("worker-brief-sleep".into())
            .spawn(move || {
                // Brief 4 ms tracked sleep, followed by ~45 ms of active work before signaling.
                let s0 = crate::hitch::now_ns();
                std::thread::sleep(Duration::from_millis(4));
                let s1 = crate::hitch::now_ns();
                record_wait_end(
                    WaitObjKind::Sleep,
                    4,
                    0,
                    s0,
                    s1,
                    WaitOutcome::TimedOut,
                    WAIT_FLAG_HAD_TIMEOUT,
                    WakeInfo::empty(),
                );
                let spin_until = std::time::Instant::now() + Duration::from_millis(45);
                while std::time::Instant::now() < spin_until {
                    std::hint::spin_loop();
                }
                ev_w.set();
            })
            .unwrap();

        assert_eq!(ev.wait_single_fast(Some(Duration::from_secs(2))), WaitResult::Object(0));
        worker.join().unwrap();
        let t_end = crate::hitch::now_ns();

        let an = analyze_frame_waits(301, prod_tid, t_start, t_end).expect("analysis");
        assert_eq!(an.chains.len(), 1);
        assert_eq!(
            an.chains[0].terminal_category,
            DependencyCategory::ThreadDependency,
            "a 4 ms upstream sleep must not hijack a ~50 ms wait into WAIT_TIMEOUT: {:?}",
            an.chains[0]
        );
        let note = an.chains[0].terminal_note.as_deref().unwrap_or("");
        assert!(
            note.contains("spent most of interval running/active"),
            "expected honest terminal note about brief upstream sleep, got {note:?}"
        );
    }

    #[test]
    fn large_post_signal_wake_lag_stops_chain_and_reports_scheduler_delay() {
        let _g = TraceGuard::enable();
        let prod_tid = current_tid_and_role().0;
        let t_start = crate::hitch::now_ns();

        // Simulate a worker thread signaling an object 40 ms before the waiter finally resumed.
        let (tx, rx) = std::sync::mpsc::channel::<WakeInfo>();
        let waker_th = std::thread::Builder::new()
            .name("worker-signaler".into())
            .spawn(move || {
                // Pre-signal wait on waker that should NOT be blamed when wake_lag dominates.
                let s0 = crate::hitch::now_ns();
                std::thread::sleep(Duration::from_millis(10));
                let s1 = crate::hitch::now_ns();
                record_wait_end(
                    WaitObjKind::Sleep,
                    10,
                    0,
                    s0,
                    s1,
                    WaitOutcome::TimedOut,
                    WAIT_FLAG_HAD_TIMEOUT,
                    WakeInfo::empty(),
                );
                let wi = record_signal_and_stamp(
                    WaitObjKind::CondVar,
                    0xDEAD_BEE0,
                    1,
                    SignalContext::guest_api(),
                    SIG_WAKE_ONE,
                    SIG_FLAG_HAD_SLEEPERS,
                    None,
                );
                tx.send(wi).unwrap();
            })
            .unwrap();

        let w0 = crate::hitch::now_ns();
        let wi = rx.recv().unwrap();
        waker_th.join().unwrap();
        // Simulate 40 ms post-signal scheduler wake lag before WaitEnd is recorded.
        std::thread::sleep(Duration::from_millis(40));
        let w1 = crate::hitch::now_ns();
        record_wait_end(
            WaitObjKind::CondVar,
            0xDEAD_BEE0,
            1,
            w0,
            w1,
            WaitOutcome::Signaled,
            0,
            wi,
        );
        let t_end = crate::hitch::now_ns();

        let an = analyze_frame_waits(302, prod_tid, t_start, t_end).expect("analysis");
        assert_eq!(an.chains.len(), 1);
        assert_eq!(an.chains[0].hops.len(), 1, "should stop chain at post-signal wake lag hop");
        let lag_ms = an.chains[0].hops[0].wake_lag_ns.unwrap_or(0) as f64 / 1e6;
        assert!(lag_ms >= 35.0, "expected >= 35 ms wake lag, got {lag_ms:.2} ms");
        let note = an.chains[0].terminal_note.as_deref().unwrap_or("");
        assert!(
            note.contains("post-signal wakeup lag"),
            "expected post-signal wakeup lag terminal note, got {note:?}"
        );
    }

    #[test]
    fn disabled_wait_trace_is_noop_and_returns_none() {
        let prev = set_enabled(false);
        assert!(!enabled());
        let ev = Arc::new(Event::new(false, false, None));
        let ev_c = Arc::clone(&ev);
        let th = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(3));
            ev_c.set();
        });
        assert_eq!(ev.wait_single_fast(Some(Duration::from_secs(1))), WaitResult::Object(0));
        th.join().unwrap();
        assert!(analyze_frame_waits(1, 1, 0, crate::hitch::now_ns()).is_none());
        set_enabled(prev);
    }
}
