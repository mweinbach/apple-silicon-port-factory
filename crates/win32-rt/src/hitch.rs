//! Zero-overhead hitch, stutter, and multi-thread stall detector.
//!
//! Designed to stay enabled at all times (including on end-user laptops) with
//! negligible steady-state cost (~5 ns per tracked boundary: a commpage clock
//! read and relaxed atomic stores, with zero heap allocations, locks, or log I/O
//! during normal frames).
//!
//! Diagnostics are emitted **only** when an anomaly occurs:
//! 1. **Slow individual operation** (`>= AW2_HITCH_OP_MS`, default `20 ms`):
//!    logs the slow PSO compile, disk read, GPU fence wait, resource allocation,
//!    or contended lock/handle wait along with the calling thread and its
//!    symbolized mixed PE (`.pdata`) + host (`rbp`) backtrace.
//! 2. **Frame-time spike / stutter** (`>= AW2_HITCH_MS`, default `50 ms`, and
//!    `>= 2.5x` rolling frame-time EMA or `>= 100 ms`):
//!    emits a per-frame breakdown at `IDXGISwapChain::Present` attributing the
//!    spike across PSO compilation (cold compiles vs archive/memory hits),
//!    command submission, GPU fence waits, drawable present, resource allocation,
//!    disk file I/O, and lock/handle waits.
//! 3. **Live multi-thread stall watchdog** (`>= AW2_STALL_MS`, default `250 ms`
//!    without a `Present`, with exponential backoff per frame):
//!    wakes a background thread that inspects all Windows threads' lock-free
//!    activity slots and captures live `SIGUSR2` mixed guest/host backtraces of
//!    stalled threads while the freeze is still happening.
//!
//! All hitch/stall reports are logged to target `hitch` (`WARN`) and appended to
//! `out/hitch/hitch-<pid>.log` (override with `AW2_HITCH_LOG=/path/to/file` or
//! disable entirely with `AW2_HITCH_MS=0`).

use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Activity category stored in each thread's lock-free `ThreadObj::act_kind` slot.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActKind {
    Idle = 0,
    Present = 1,
    CmdSubmit = 2,
    FenceWait = 3,
    PsoCompile = 4,
    ResourceAlloc = 5,
    FileIo = 6,
    LockWait = 7,
    HandleWait = 8,
    PsoLookup = 9,
    CondWait = 10,
    AddrWait = 11,
    Sleep = 12,
}

impl ActKind {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Present,
            2 => Self::CmdSubmit,
            3 => Self::FenceWait,
            4 => Self::PsoCompile,
            5 => Self::ResourceAlloc,
            6 => Self::FileIo,
            7 => Self::LockWait,
            8 => Self::HandleWait,
            9 => Self::PsoLookup,
            10 => Self::CondWait,
            11 => Self::AddrWait,
            12 => Self::Sleep,
            _ => Self::Idle,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Present => "Present",
            Self::CmdSubmit => "ExecuteCommandLists",
            Self::FenceWait => "FenceWait",
            Self::PsoCompile => "PsoCompile",
            Self::ResourceAlloc => "ResourceAlloc",
            Self::FileIo => "FileIo",
            Self::LockWait => "LockWait",
            Self::HandleWait => "HandleWait",
            Self::PsoLookup => "PsoLookup",
            Self::CondWait => "CondWait",
            Self::AddrWait => "AddrWait",
            Self::Sleep => "Sleep",
        }
    }
}

extern "C" {
    fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;
}

/// Monotonic nanoseconds from the macOS commpage (`CLOCK_UPTIME_RAW`, no syscall).
#[inline(always)]
pub fn now_ns() -> u64 {
    unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) }
}

/// Span ids reported through [`set_span_hook`].
pub const SPAN_CV_WAIT: u64 = 1;
pub const SPAN_PRESENT: u64 = 2;
pub const SPAN_OBJ_WAIT: u64 = 3;

/// Optional external timeline sink (aw2-game's job profiler): `f(id, t0_ns, t1_ns)` on the
/// [`now_ns`] clock. Diagnostic only; when unset each span costs one relaxed load.
static SPAN_HOOK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn set_span_hook(f: fn(u64, u64, u64)) {
    SPAN_HOOK.store(f as usize, std::sync::atomic::Ordering::Release);
}

/// Queue operations reported through [`set_queue_hook`].
/// App-thread calls: `ExecuteCommandLists` (`a` = list count), `Signal`, `Wait` (`a` = fence, `b` = value).
pub const QOP_ECL_CALL: u32 = 0;
pub const QOP_SIGNAL_CALL: u32 = 1;
pub const QOP_WAIT_CALL: u32 = 2;
/// The same `Signal`/`Wait` when the command-stream thread hands it to Metal.
pub const QOP_SIGNAL_EXEC: u32 = 3;
pub const QOP_WAIT_EXEC: u32 = 4;

/// Optional D3D12 queue-operation sink: `f(op, queue_kind, a, b)` at [`now_ns`] (diagnostic only).
static QUEUE_HOOK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn set_queue_hook(f: fn(u32, u32, u64, u64)) {
    QUEUE_HOOK.store(f as usize, std::sync::atomic::Ordering::Release);
}

/// Report a queue operation (one relaxed load when no hook is installed).
#[inline(always)]
pub fn queue_op(op: u32, kind: u32, a: u64, b: u64) {
    let h = QUEUE_HOOK.load(std::sync::atomic::Ordering::Relaxed);
    if h != 0 {
        let f: fn(u32, u32, u64, u64) = unsafe { std::mem::transmute(h) };
        f(op, kind, a, b);
    }
}

/// GPU commit timeline sink (see `d3d12_metal::metal::queue::GpuFeedbackHook`).
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn set_gpu_hook(f: d3d12_metal::metal::queue::GpuFeedbackHook) {
    d3d12_metal::metal::queue::set_feedback_hook(f);
}

/// Start of a hooked span (0 when no hook is installed).
#[inline(always)]
pub fn span_begin() -> u64 {
    if SPAN_HOOK.load(std::sync::atomic::Ordering::Relaxed) != 0 {
        now_ns()
    } else {
        0
    }
}

/// End a span started with [`span_begin`].
#[inline(always)]
pub fn span_end(t0: u64, id: u64) {
    if t0 != 0 {
        span_end_slow(t0, id);
    }
}

#[cold]
#[inline(never)]
fn span_end_slow(t0: u64, id: u64) {
    let h = SPAN_HOOK.load(std::sync::atomic::Ordering::Acquire);
    if h != 0 {
        let f: fn(u64, u64, u64) = unsafe { std::mem::transmute(h) };
        f(id, t0, now_ns());
    }
}

struct Config {
    enabled: bool,
    /// Frame delta threshold in nanoseconds (`AW2_HITCH_MS`, default 50 ms).
    frame_threshold_ns: u64,
    /// Single-operation threshold in nanoseconds (`AW2_HITCH_OP_MS`, default 20 ms).
    op_threshold_ns: u64,
    /// Live watchdog stall threshold in nanoseconds (`AW2_STALL_MS`, default 250 ms; 0 = off).
    stall_threshold_ns: u64,
    /// Optional log file path (`AW2_HITCH_LOG` or `out/hitch/hitch-<pid>.log`).
    log_path: Option<PathBuf>,
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(default)
}

fn env_u64_pair(primary: &str, fallback: &str, default: u64) -> u64 {
    std::env::var(primary)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or_else(|| std::env::var(fallback).ok().and_then(|s| s.trim().parse::<u64>().ok()))
        .unwrap_or(default)
}

#[inline(always)]
fn cfg() -> &'static Config {
    static CFG: OnceLock<Config> = OnceLock::new();
    CFG.get_or_init(|| {
        let frame_ms = env_u64_pair("PORT_HITCH_MS", "AW2_HITCH_MS", 50);
        let op_ms = env_u64_pair("PORT_HITCH_OP_MS", "AW2_HITCH_OP_MS", 20);
        let stall_ms = env_u64_pair("PORT_STALL_MS", "AW2_STALL_MS", 2000);
        let enabled = frame_ms > 0;
        let log_path = if !enabled {
            None
        } else if let Some(p) = std::env::var_os("PORT_HITCH_LOG").or_else(|| std::env::var_os("AW2_HITCH_LOG")) {
            (!p.is_empty() && p != "0").then(|| PathBuf::from(p))
        } else if cfg!(test) {
            None
        } else {
            let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let log_dir_name = crate::config::app_config().log_dir_name;
            let dir = if repo_root.join("Cargo.toml").is_file() {
                repo_root.join("out/hitch")
            } else if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
                home.join("Library/Logs").join(&log_dir_name).join("hitch")
            } else {
                PathBuf::from("/tmp").join(&log_dir_name).join("hitch")
            };
            Some(dir.join(format!("hitch-{}.log", std::process::id())))
        };
        Config {
            enabled,
            frame_threshold_ns: frame_ms.saturating_mul(1_000_000),
            op_threshold_ns: op_ms.saturating_mul(1_000_000),
            stall_threshold_ns: stall_ms.saturating_mul(1_000_000),
            log_path,
        }
    })
}

// ---------------------------------------------------------------------------
// Lock-free per-frame accumulators (swapped to 0 once per Present)
// ---------------------------------------------------------------------------

struct FrameAccum {
    // All-threads totals (concurrent threads may sum > frame wall time)
    cmd_submit_ns: AtomicU64,
    cmd_submit_cbs: AtomicU64,
    cs_flush_ns: AtomicU64,
    cs_flush_calls: AtomicU64,
    fence_wait_ns: AtomicU64,
    fence_wait_calls: AtomicU64,
    fence_poll_pause_ns: AtomicU64,
    pso_compile_ns: AtomicU64,
    pso_compile_calls: AtomicU64,
    pso_lookup_ns: AtomicU64,
    pso_lookup_calls: AtomicU64,
    res_alloc_ns: AtomicU64,
    res_alloc_count: AtomicU64,
    res_alloc_bytes: AtomicU64,
    file_io_ns: AtomicU64,
    file_io_calls: AtomicU64,
    file_io_bytes: AtomicU64,
    lock_wait_ns: AtomicU64,
    lock_wait_calls: AtomicU64,
    handle_wait_ns: AtomicU64,
    handle_wait_calls: AtomicU64,
    cond_wait_ns: AtomicU64,
    cond_wait_calls: AtomicU64,
    addr_wait_ns: AtomicU64,
    addr_wait_calls: AtomicU64,
    sleep_ns: AtomicU64,
    sleep_calls: AtomicU64,

    // Frame-producer-thread-only totals (serialized on the presenting thread)
    prod_cmd_submit_ns: AtomicU64,
    prod_cs_flush_ns: AtomicU64,
    prod_cs_flush_calls: AtomicU64,
    prod_fence_wait_ns: AtomicU64,
    prod_fence_wait_calls: AtomicU64,
    prod_fence_poll_pause_ns: AtomicU64,
    prod_pso_compile_ns: AtomicU64,
    prod_pso_compile_calls: AtomicU64,
    prod_pso_lookup_ns: AtomicU64,
    prod_pso_lookup_calls: AtomicU64,
    prod_res_alloc_ns: AtomicU64,
    prod_file_io_ns: AtomicU64,
    prod_lock_wait_ns: AtomicU64,
    prod_lock_wait_calls: AtomicU64,
    prod_handle_wait_ns: AtomicU64,
    prod_handle_wait_calls: AtomicU64,
    prod_cond_wait_ns: AtomicU64,
    prod_cond_wait_calls: AtomicU64,
    prod_addr_wait_ns: AtomicU64,
    prod_addr_wait_calls: AtomicU64,
    prod_sleep_ns: AtomicU64,
    prod_sleep_calls: AtomicU64,
}

static ACCUM: FrameAccum = FrameAccum {
    cmd_submit_ns: AtomicU64::new(0),
    cmd_submit_cbs: AtomicU64::new(0),
    cs_flush_ns: AtomicU64::new(0),
    cs_flush_calls: AtomicU64::new(0),
    fence_wait_ns: AtomicU64::new(0),
    fence_wait_calls: AtomicU64::new(0),
    fence_poll_pause_ns: AtomicU64::new(0),
    pso_compile_ns: AtomicU64::new(0),
    pso_compile_calls: AtomicU64::new(0),
    pso_lookup_ns: AtomicU64::new(0),
    pso_lookup_calls: AtomicU64::new(0),
    res_alloc_ns: AtomicU64::new(0),
    res_alloc_count: AtomicU64::new(0),
    res_alloc_bytes: AtomicU64::new(0),
    file_io_ns: AtomicU64::new(0),
    file_io_calls: AtomicU64::new(0),
    file_io_bytes: AtomicU64::new(0),
    lock_wait_ns: AtomicU64::new(0),
    lock_wait_calls: AtomicU64::new(0),
    handle_wait_ns: AtomicU64::new(0),
    handle_wait_calls: AtomicU64::new(0),
    cond_wait_ns: AtomicU64::new(0),
    cond_wait_calls: AtomicU64::new(0),
    addr_wait_ns: AtomicU64::new(0),
    addr_wait_calls: AtomicU64::new(0),
    sleep_ns: AtomicU64::new(0),
    sleep_calls: AtomicU64::new(0),

    prod_cmd_submit_ns: AtomicU64::new(0),
    prod_cs_flush_ns: AtomicU64::new(0),
    prod_cs_flush_calls: AtomicU64::new(0),
    prod_fence_wait_ns: AtomicU64::new(0),
    prod_fence_wait_calls: AtomicU64::new(0),
    prod_fence_poll_pause_ns: AtomicU64::new(0),
    prod_pso_compile_ns: AtomicU64::new(0),
    prod_pso_compile_calls: AtomicU64::new(0),
    prod_pso_lookup_ns: AtomicU64::new(0),
    prod_pso_lookup_calls: AtomicU64::new(0),
    prod_res_alloc_ns: AtomicU64::new(0),
    prod_file_io_ns: AtomicU64::new(0),
    prod_lock_wait_ns: AtomicU64::new(0),
    prod_lock_wait_calls: AtomicU64::new(0),
    prod_handle_wait_ns: AtomicU64::new(0),
    prod_handle_wait_calls: AtomicU64::new(0),
    prod_cond_wait_ns: AtomicU64::new(0),
    prod_cond_wait_calls: AtomicU64::new(0),
    prod_addr_wait_ns: AtomicU64::new(0),
    prod_addr_wait_calls: AtomicU64::new(0),
    prod_sleep_ns: AtomicU64::new(0),
    prod_sleep_calls: AtomicU64::new(0),
};

#[derive(Default, Clone, Copy)]
struct FrameSnapshot {
    cmd_submit_ns: u64,
    cmd_submit_cbs: u64,
    cs_flush_ns: u64,
    cs_flush_calls: u64,
    fence_wait_ns: u64,
    fence_wait_calls: u64,
    fence_poll_pause_ns: u64,
    pso_compile_ns: u64,
    pso_compile_calls: u64,
    pso_lookup_ns: u64,
    pso_lookup_calls: u64,
    res_alloc_ns: u64,
    res_alloc_count: u64,
    res_alloc_bytes: u64,
    file_io_ns: u64,
    file_io_calls: u64,
    file_io_bytes: u64,
    lock_wait_ns: u64,
    lock_wait_calls: u64,
    handle_wait_ns: u64,
    handle_wait_calls: u64,
    cond_wait_ns: u64,
    cond_wait_calls: u64,
    addr_wait_ns: u64,
    addr_wait_calls: u64,
    sleep_ns: u64,
    sleep_calls: u64,

    prod_cmd_submit_ns: u64,
    prod_cs_flush_ns: u64,
    prod_cs_flush_calls: u64,
    prod_fence_wait_ns: u64,
    prod_fence_wait_calls: u64,
    prod_fence_poll_pause_ns: u64,
    prod_pso_compile_ns: u64,
    prod_pso_compile_calls: u64,
    prod_pso_lookup_ns: u64,
    prod_pso_lookup_calls: u64,
    prod_res_alloc_ns: u64,
    prod_file_io_ns: u64,
    prod_lock_wait_ns: u64,
    prod_lock_wait_calls: u64,
    prod_handle_wait_ns: u64,
    prod_handle_wait_calls: u64,
    prod_cond_wait_ns: u64,
    prod_cond_wait_calls: u64,
    prod_addr_wait_ns: u64,
    prod_addr_wait_calls: u64,
    prod_sleep_ns: u64,
    prod_sleep_calls: u64,
}

impl FrameSnapshot {
    fn prod_untyped_wait_ns(&self) -> u64 {
        self.prod_handle_wait_ns
            .saturating_add(self.prod_cond_wait_ns)
            .saturating_add(self.prod_addr_wait_ns)
    }
}

fn take_frame_snapshot() -> FrameSnapshot {
    FrameSnapshot {
        cmd_submit_ns: ACCUM.cmd_submit_ns.swap(0, Ordering::Relaxed),
        cmd_submit_cbs: ACCUM.cmd_submit_cbs.swap(0, Ordering::Relaxed),
        cs_flush_ns: ACCUM.cs_flush_ns.swap(0, Ordering::Relaxed),
        cs_flush_calls: ACCUM.cs_flush_calls.swap(0, Ordering::Relaxed),
        fence_wait_ns: ACCUM.fence_wait_ns.swap(0, Ordering::Relaxed),
        fence_wait_calls: ACCUM.fence_wait_calls.swap(0, Ordering::Relaxed),
        fence_poll_pause_ns: ACCUM.fence_poll_pause_ns.swap(0, Ordering::Relaxed),
        pso_compile_ns: ACCUM.pso_compile_ns.swap(0, Ordering::Relaxed),
        pso_compile_calls: ACCUM.pso_compile_calls.swap(0, Ordering::Relaxed),
        pso_lookup_ns: ACCUM.pso_lookup_ns.swap(0, Ordering::Relaxed),
        pso_lookup_calls: ACCUM.pso_lookup_calls.swap(0, Ordering::Relaxed),
        res_alloc_ns: ACCUM.res_alloc_ns.swap(0, Ordering::Relaxed),
        res_alloc_count: ACCUM.res_alloc_count.swap(0, Ordering::Relaxed),
        res_alloc_bytes: ACCUM.res_alloc_bytes.swap(0, Ordering::Relaxed),
        file_io_ns: ACCUM.file_io_ns.swap(0, Ordering::Relaxed),
        file_io_calls: ACCUM.file_io_calls.swap(0, Ordering::Relaxed),
        file_io_bytes: ACCUM.file_io_bytes.swap(0, Ordering::Relaxed),
        lock_wait_ns: ACCUM.lock_wait_ns.swap(0, Ordering::Relaxed),
        lock_wait_calls: ACCUM.lock_wait_calls.swap(0, Ordering::Relaxed),
        handle_wait_ns: ACCUM.handle_wait_ns.swap(0, Ordering::Relaxed),
        handle_wait_calls: ACCUM.handle_wait_calls.swap(0, Ordering::Relaxed),
        cond_wait_ns: ACCUM.cond_wait_ns.swap(0, Ordering::Relaxed),
        cond_wait_calls: ACCUM.cond_wait_calls.swap(0, Ordering::Relaxed),
        addr_wait_ns: ACCUM.addr_wait_ns.swap(0, Ordering::Relaxed),
        addr_wait_calls: ACCUM.addr_wait_calls.swap(0, Ordering::Relaxed),
        sleep_ns: ACCUM.sleep_ns.swap(0, Ordering::Relaxed),
        sleep_calls: ACCUM.sleep_calls.swap(0, Ordering::Relaxed),

        prod_cmd_submit_ns: ACCUM.prod_cmd_submit_ns.swap(0, Ordering::Relaxed),
        prod_cs_flush_ns: ACCUM.prod_cs_flush_ns.swap(0, Ordering::Relaxed),
        prod_cs_flush_calls: ACCUM.prod_cs_flush_calls.swap(0, Ordering::Relaxed),
        prod_fence_wait_ns: ACCUM.prod_fence_wait_ns.swap(0, Ordering::Relaxed),
        prod_fence_wait_calls: ACCUM.prod_fence_wait_calls.swap(0, Ordering::Relaxed),
        prod_fence_poll_pause_ns: ACCUM.prod_fence_poll_pause_ns.swap(0, Ordering::Relaxed),
        prod_pso_compile_ns: ACCUM.prod_pso_compile_ns.swap(0, Ordering::Relaxed),
        prod_pso_compile_calls: ACCUM.prod_pso_compile_calls.swap(0, Ordering::Relaxed),
        prod_pso_lookup_ns: ACCUM.prod_pso_lookup_ns.swap(0, Ordering::Relaxed),
        prod_pso_lookup_calls: ACCUM.prod_pso_lookup_calls.swap(0, Ordering::Relaxed),
        prod_res_alloc_ns: ACCUM.prod_res_alloc_ns.swap(0, Ordering::Relaxed),
        prod_file_io_ns: ACCUM.prod_file_io_ns.swap(0, Ordering::Relaxed),
        prod_lock_wait_ns: ACCUM.prod_lock_wait_ns.swap(0, Ordering::Relaxed),
        prod_lock_wait_calls: ACCUM.prod_lock_wait_calls.swap(0, Ordering::Relaxed),
        prod_handle_wait_ns: ACCUM.prod_handle_wait_ns.swap(0, Ordering::Relaxed),
        prod_handle_wait_calls: ACCUM.prod_handle_wait_calls.swap(0, Ordering::Relaxed),
        prod_cond_wait_ns: ACCUM.prod_cond_wait_ns.swap(0, Ordering::Relaxed),
        prod_cond_wait_calls: ACCUM.prod_cond_wait_calls.swap(0, Ordering::Relaxed),
        prod_addr_wait_ns: ACCUM.prod_addr_wait_ns.swap(0, Ordering::Relaxed),
        prod_addr_wait_calls: ACCUM.prod_addr_wait_calls.swap(0, Ordering::Relaxed),
        prod_sleep_ns: ACCUM.prod_sleep_ns.swap(0, Ordering::Relaxed),
        prod_sleep_calls: ACCUM.prod_sleep_calls.swap(0, Ordering::Relaxed),
    }
}

/// Pre-first-frame / lifecycle heartbeat source for the stall watchdog.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeartbeatKind {
    None = 0,
    Launch = 1,
    LoaderMap = 2,
    LoaderDllInit = 3,
    LoaderEntry = 4,
    MessagePump = 5,
    Present = 6,
}

impl HeartbeatKind {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Launch,
            2 => Self::LoaderMap,
            3 => Self::LoaderDllInit,
            4 => Self::LoaderEntry,
            5 => Self::MessagePump,
            6 => Self::Present,
            _ => Self::None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Launch => "launch",
            Self::LoaderMap => "loader:map",
            Self::LoaderDllInit => "loader:dll_init",
            Self::LoaderEntry => "loader:entry",
            Self::MessagePump => "message_pump",
            Self::Present => "present",
        }
    }
}

// Frame timing, pre-first-frame heartbeat, & PSO cache baselines
static LAUNCH_NS: AtomicU64 = AtomicU64::new(0);
static LAST_HEARTBEAT_NS: AtomicU64 = AtomicU64::new(0);
static LAST_HEARTBEAT_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_HEARTBEAT_KIND: AtomicU8 = AtomicU8::new(0);
static LAST_HEARTBEAT_TID: AtomicU32 = AtomicU32::new(0);
static LAST_HEARTBEAT_PTHREAD: AtomicUsize = AtomicUsize::new(0);
static LAST_STAGE_DETAIL: Mutex<String> = Mutex::new(String::new());

static LAST_PRESENT_NS: AtomicU64 = AtomicU64::new(0);
static EMA_FRAME_NS: AtomicU64 = AtomicU64::new(16_666_667); // 60 FPS initial baseline
static CURRENT_FRAME: AtomicU32 = AtomicU32::new(0);
static LAST_PRESENT_TID: AtomicU32 = AtomicU32::new(0);
static LAST_PRESENT_PTHREAD: AtomicUsize = AtomicUsize::new(0);

/// Latest presented frame index (`0` before the first `Present`).
#[inline(always)]
pub fn current_frame() -> u32 {
    CURRENT_FRAME.load(Ordering::Relaxed)
}

/// Windows TID of the thread that last called `Present` (`0` before first `Present` or on host thread).
#[inline(always)]
pub fn last_present_tid() -> u32 {
    LAST_PRESENT_TID.load(Ordering::Relaxed)
}

#[inline(always)]
fn is_producer_thread() -> bool {
    let pt = LAST_PRESENT_PTHREAD.load(Ordering::Relaxed);
    if pt != 0 {
        return pt == (unsafe { libc::pthread_self() as usize });
    }
    let tid = LAST_PRESENT_TID.load(Ordering::Relaxed);
    tid != 0 && tid == crate::teb::current_tid()
}

/// Record a lock-free progress heartbeat (loader milestones, Win32 message pump, present).
///
/// While no frame has presented yet (`LAST_PRESENT_NS == 0`), the stall watchdog resets its
/// deadline whenever the heartbeat sequence advances; once a frame stops making progress for
/// `PORT_STALL_MS` / `AW2_STALL_MS`, it emits a pre-first-frame `[HITCH:STALL]` report.
#[inline(always)]
pub fn heartbeat(kind: HeartbeatKind) {
    let now = now_ns();
    LAST_HEARTBEAT_NS.store(now, Ordering::Relaxed);
    LAST_HEARTBEAT_KIND.store(kind as u8, Ordering::Relaxed);
    let tid = if crate::teb::current_raw().is_null() { 0 } else { crate::teb::thread_id() };
    LAST_HEARTBEAT_TID.store(tid, Ordering::Relaxed);
    LAST_HEARTBEAT_PTHREAD.store(unsafe { libc::pthread_self() as usize }, Ordering::Relaxed);
    LAST_HEARTBEAT_SEQ.fetch_add(1, Ordering::Release);
}

/// Record a loader/startup stage detail (e.g. PE map, `DllMain`, exe entry) and emit a heartbeat.
pub fn heartbeat_stage(kind: HeartbeatKind, detail: &str) {
    if let Ok(mut s) = LAST_STAGE_DETAIL.lock() {
        s.clear();
        s.push_str(detail);
    }
    heartbeat(kind);
}

fn last_stage_detail() -> String {
    LAST_STAGE_DETAIL
        .try_lock()
        .map(|s| s.clone())
        .unwrap_or_default()
}

/// Snapshot of the watchdog's launch, heartbeat, and presentation state.
#[derive(Debug, Clone)]
pub struct WatchdogState {
    pub launch_ns: u64,
    pub last_present_ns: u64,
    pub current_frame: u32,
    pub last_heartbeat_ns: u64,
    pub last_heartbeat_kind: HeartbeatKind,
    pub last_heartbeat_seq: u64,
    pub last_heartbeat_tid: u32,
    pub last_stage_detail: String,
}

/// Read the current watchdog/heartbeat state (for diagnostics, boot reports, and tests).
pub fn watchdog_state() -> WatchdogState {
    WatchdogState {
        launch_ns: LAUNCH_NS.load(Ordering::Acquire),
        last_present_ns: LAST_PRESENT_NS.load(Ordering::Acquire),
        current_frame: CURRENT_FRAME.load(Ordering::Acquire),
        last_heartbeat_ns: LAST_HEARTBEAT_NS.load(Ordering::Acquire),
        last_heartbeat_kind: HeartbeatKind::from_u8(LAST_HEARTBEAT_KIND.load(Ordering::Acquire)),
        last_heartbeat_seq: LAST_HEARTBEAT_SEQ.load(Ordering::Acquire),
        last_heartbeat_tid: LAST_HEARTBEAT_TID.load(Ordering::Acquire),
        last_stage_detail: last_stage_detail(),
    }
}

/// Start the stall watchdog at process launch (before the first frame presents).
///
/// Safe to call multiple times; call after `crash::install()` so `SIGUSR2` stack
/// snapshots are ready if a pre-first-frame deadlock occurs.
pub fn start_watchdog() {
    let now = now_ns();
    let _ = LAUNCH_NS.compare_exchange(0, now, Ordering::AcqRel, Ordering::Relaxed);
    if LAST_HEARTBEAT_NS.load(Ordering::Acquire) == 0 {
        heartbeat(HeartbeatKind::Launch);
    }
    ensure_watchdog_started();
}

static PREV_T1_COMPILES: AtomicU64 = AtomicU64::new(0);
static PREV_T1_COMPILE_NS: AtomicU64 = AtomicU64::new(0);
static PREV_T1_DISK_HITS: AtomicU64 = AtomicU64::new(0);
static PREV_T1_MEMORY_HITS: AtomicU64 = AtomicU64::new(0);

static PREV_PSO_ARCHIVE_HITS: AtomicU64 = AtomicU64::new(0);
static PREV_PSO_MEMORY_HITS: AtomicU64 = AtomicU64::new(0);
static PREV_PSO_COMPILES: AtomicU64 = AtomicU64::new(0);
static PREV_PSO_COMPILE_NS: AtomicU64 = AtomicU64::new(0);
static PREV_PSO_LOOKUP_NS: AtomicU64 = AtomicU64::new(0);

static TOTAL_FRAME_HITCHES: AtomicU64 = AtomicU64::new(0);
static TOTAL_OP_HITCHES: AtomicU64 = AtomicU64::new(0);
static TOTAL_STALL_REPORTS: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// RAII activity scope for potentially blocking calls
// ---------------------------------------------------------------------------

pub struct Scope {
    kind: ActKind,
    start_ns: u64,
    arg: u64,
    prev: (u8, u64, u64),
}

impl Scope {
    #[inline(always)]
    pub fn enter(kind: ActKind, arg: u64) -> Self {
        let start_ns = now_ns();
        let prev = crate::thread::enter_activity(kind as u8, start_ns, arg);
        Self { kind, start_ns, arg, prev }
    }

    #[inline(always)]
    pub fn elapsed_ns(&self) -> u64 {
        now_ns().saturating_sub(self.start_ns)
    }

    /// Reclassify this scope's final kind before leaving (e.g. `PsoCompile` -> `PsoLookup`
    /// when a PSO creation call hit memory/archive cache with zero cold compiles) and return
    /// elapsed nanoseconds.
    #[inline(always)]
    pub fn finish_as(mut self, final_kind: ActKind) -> u64 {
        let elapsed = now_ns().saturating_sub(self.start_ns);
        self.kind = final_kind;
        drop(self);
        elapsed
    }
}

impl Drop for Scope {
    #[inline(always)]
    fn drop(&mut self) {
        crate::thread::leave_activity(self.prev);
        let elapsed = now_ns().saturating_sub(self.start_ns);
        let prod = is_producer_thread();
        match self.kind {
            ActKind::FenceWait => {
                ACCUM.fence_wait_ns.fetch_add(elapsed, Ordering::Relaxed);
                ACCUM.fence_wait_calls.fetch_add(1, Ordering::Relaxed);
                if prod {
                    ACCUM.prod_fence_wait_ns.fetch_add(elapsed, Ordering::Relaxed);
                    ACCUM.prod_fence_wait_calls.fetch_add(1, Ordering::Relaxed);
                }
            }
            ActKind::LockWait => {
                ACCUM.lock_wait_ns.fetch_add(elapsed, Ordering::Relaxed);
                ACCUM.lock_wait_calls.fetch_add(1, Ordering::Relaxed);
                if prod {
                    ACCUM.prod_lock_wait_ns.fetch_add(elapsed, Ordering::Relaxed);
                    ACCUM.prod_lock_wait_calls.fetch_add(1, Ordering::Relaxed);
                }
            }
            ActKind::HandleWait => {
                ACCUM.handle_wait_ns.fetch_add(elapsed, Ordering::Relaxed);
                ACCUM.handle_wait_calls.fetch_add(1, Ordering::Relaxed);
                if prod {
                    ACCUM.prod_handle_wait_ns.fetch_add(elapsed, Ordering::Relaxed);
                    ACCUM.prod_handle_wait_calls.fetch_add(1, Ordering::Relaxed);
                }
            }
            ActKind::CondWait => {
                ACCUM.cond_wait_ns.fetch_add(elapsed, Ordering::Relaxed);
                ACCUM.cond_wait_calls.fetch_add(1, Ordering::Relaxed);
                if prod {
                    ACCUM.prod_cond_wait_ns.fetch_add(elapsed, Ordering::Relaxed);
                    ACCUM.prod_cond_wait_calls.fetch_add(1, Ordering::Relaxed);
                }
            }
            ActKind::AddrWait => {
                ACCUM.addr_wait_ns.fetch_add(elapsed, Ordering::Relaxed);
                ACCUM.addr_wait_calls.fetch_add(1, Ordering::Relaxed);
                if prod {
                    ACCUM.prod_addr_wait_ns.fetch_add(elapsed, Ordering::Relaxed);
                    ACCUM.prod_addr_wait_calls.fetch_add(1, Ordering::Relaxed);
                }
            }
            ActKind::Sleep => {
                ACCUM.sleep_ns.fetch_add(elapsed, Ordering::Relaxed);
                ACCUM.sleep_calls.fetch_add(1, Ordering::Relaxed);
                if prod {
                    ACCUM.prod_sleep_ns.fetch_add(elapsed, Ordering::Relaxed);
                    ACCUM.prod_sleep_calls.fetch_add(1, Ordering::Relaxed);
                }
            }
            _ => {}
        }
        let c = cfg();
        if c.enabled && elapsed >= c.op_threshold_ns && matches!(self.kind, ActKind::FenceWait | ActKind::LockWait) {
            report_slow_scope_cold(self.kind, self.arg, elapsed);
        }
    }
}

// ---------------------------------------------------------------------------
// Operation recording hooks (hot path = 1 clock difference + relaxed adds)
// ---------------------------------------------------------------------------

#[inline(always)]
pub fn record_pso(stage: &str, name: &str, elapsed_ns: u64) {
    record_pso_ex(stage, name, elapsed_ns, true);
}

#[inline(always)]
pub fn record_pso_ex(stage: &str, name: &str, elapsed_ns: u64, compiled: bool) {
    let prod = is_producer_thread();
    if compiled {
        ACCUM.pso_compile_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
        ACCUM.pso_compile_calls.fetch_add(1, Ordering::Relaxed);
        if prod {
            ACCUM.prod_pso_compile_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
            ACCUM.prod_pso_compile_calls.fetch_add(1, Ordering::Relaxed);
        }
    } else {
        ACCUM.pso_lookup_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
        ACCUM.pso_lookup_calls.fetch_add(1, Ordering::Relaxed);
        if prod {
            ACCUM.prod_pso_lookup_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
            ACCUM.prod_pso_lookup_calls.fetch_add(1, Ordering::Relaxed);
        }
    }
    let c = cfg();
    if c.enabled && elapsed_ns >= c.op_threshold_ns {
        report_slow_pso_cold(stage, name, elapsed_ns, compiled);
    }
}

#[inline(always)]
pub fn record_cs_flush(elapsed_ns: u64) {
    ACCUM.cs_flush_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
    ACCUM.cs_flush_calls.fetch_add(1, Ordering::Relaxed);
    if is_producer_thread() {
        ACCUM.prod_cs_flush_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
        ACCUM.prod_cs_flush_calls.fetch_add(1, Ordering::Relaxed);
    }
}

#[inline(always)]
pub fn record_fence_poll_pause(elapsed_ns: u64) {
    ACCUM.fence_wait_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
    ACCUM.fence_poll_pause_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
    if is_producer_thread() {
        ACCUM.prod_fence_wait_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
        ACCUM.prod_fence_poll_pause_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
    }
}

#[inline(always)]
pub fn record_cmd_submit(num_cbs: u64, elapsed_ns: u64) {
    ACCUM.cmd_submit_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
    ACCUM.cmd_submit_cbs.fetch_add(num_cbs, Ordering::Relaxed);
    if is_producer_thread() {
        ACCUM.prod_cmd_submit_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
    }
    let c = cfg();
    if c.enabled && elapsed_ns >= c.op_threshold_ns {
        report_slow_op_cold("ExecuteCommandLists", &format!("{num_cbs} command buffers"), elapsed_ns);
    }
}

#[inline(always)]
pub fn record_resource_alloc(bytes: u64, detail: &str, elapsed_ns: u64) {
    ACCUM.res_alloc_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
    ACCUM.res_alloc_count.fetch_add(1, Ordering::Relaxed);
    ACCUM.res_alloc_bytes.fetch_add(bytes, Ordering::Relaxed);
    if is_producer_thread() {
        ACCUM.prod_res_alloc_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
    }
    let c = cfg();
    if c.enabled && elapsed_ns >= c.op_threshold_ns {
        report_slow_op_cold(
            "CreateResource",
            &format!("{detail} ({:.2} MiB)", bytes as f64 / (1024.0 * 1024.0)),
            elapsed_ns,
        );
    }
}

#[inline(always)]
pub fn record_file_io(op: &str, path: &str, bytes: u64, elapsed_ns: u64) {
    ACCUM.file_io_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
    ACCUM.file_io_calls.fetch_add(1, Ordering::Relaxed);
    ACCUM.file_io_bytes.fetch_add(bytes, Ordering::Relaxed);
    if is_producer_thread() {
        ACCUM.prod_file_io_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
    }
    let c = cfg();
    if c.enabled && elapsed_ns >= c.op_threshold_ns {
        report_slow_op_cold(
            op,
            &format!("{path:?} ({} bytes)", bytes),
            elapsed_ns,
        );
    }
}

// ---------------------------------------------------------------------------
// Optional guest-CPU profiler (the x86-64 interpreter lives in aw2-game, which
// this crate cannot depend on; the loader registers these hooks).
// ---------------------------------------------------------------------------

/// Resolves a guest PC to the start of its `.pdata` function, if known.
pub type FuncStartFn<'a> = &'a dyn Fn(u64) -> Option<u64>;
/// Symbolizes a guest or host address.
pub type SymbolizeFn<'a> = &'a dyn Fn(u64) -> String;

#[derive(Clone, Copy)]
pub struct CpuProfilerHooks {
    /// Append a profile of the frame that just ended to a `[HITCH:FRAME]` report.
    pub frame_report: fn(&mut String, FuncStartFn<'_>, SymbolizeFn<'_>),
    /// Append a cumulative profile (written periodically to `emu-prof-<pid>.log`).
    pub cumulative_report: fn(&mut String, FuncStartFn<'_>, SymbolizeFn<'_>),
    /// Called once per `Present`, after any hitch report for the ending frame.
    pub on_frame: fn(),
}

static CPU_HOOKS: OnceLock<CpuProfilerHooks> = OnceLock::new();

pub fn set_cpu_profiler(h: CpuProfilerHooks) {
    let _ = CPU_HOOKS.set(h);
}

fn guest_func_start(pc: u64) -> Option<u64> {
    let (base, rf) = crate::try_loader()?.lookup_function_entry(pc)?;
    if rf.is_null() {
        return None;
    }
    // SAFETY: `rf` points into the mapped image's .pdata; unwind info lives in the same image.
    unsafe {
        let mut begin = (*rf).begin_rva;
        let mut unwind = (*rf).unwind_rva;
        // Chained fragments (UNW_FLAG_CHAININFO = 4) carry their parent RUNTIME_FUNCTION
        // after the (even-padded) unwind-code array.
        for _ in 0..8 {
            if unwind == 0 || unwind & 1 != 0 {
                break;
            }
            let ui = (base + unwind as u64) as *const u8;
            let flags = *ui >> 3;
            if flags & 4 == 0 {
                break;
            }
            let count = *ui.add(2) as usize;
            let parent = ui.add(4 + ((count + 1) & !1) * 2) as *const u32;
            begin = parent.read_unaligned();
            unwind = parent.add(2).read_unaligned();
        }
        Some(base + begin as u64)
    }
}

fn symbolize_u64(pc: u64) -> String {
    crate::symbolize(pc as usize)
}

static LAST_CPU_REPORT_NS: AtomicU64 = AtomicU64::new(0);

/// The per-frame interpreter profile (hot guest functions, native call tables) is
/// built synchronously on the presenting thread and costs 100+ ms, which itself
/// stutters the game. It is opt-in (`AW2_HITCH_CPU_REPORT=1`) and spaced at least
/// `AW2_HITCH_CPU_REPORT_S` seconds apart (default 5). The cumulative profile is
/// still written off-thread by [`ensure_prof_writer_started`].
fn append_cpu_frame_report(out: &mut String) {
    static ENABLED: OnceLock<(bool, u64)> = OnceLock::new();
    let (enabled, min_gap_ns) = *ENABLED.get_or_init(|| {
        (env_u64("AW2_HITCH_CPU_REPORT", 0) != 0, env_u64("AW2_HITCH_CPU_REPORT_S", 5).saturating_mul(1_000_000_000))
    });
    if !enabled {
        return;
    }
    let now = now_ns();
    let last = LAST_CPU_REPORT_NS.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < min_gap_ns {
        return;
    }
    LAST_CPU_REPORT_NS.store(now, Ordering::Relaxed);
    if let Some(h) = CPU_HOOKS.get() {
        (h.frame_report)(out, &guest_func_start, &symbolize_u64);
    }
}

static PROF_WRITER_STARTED: AtomicBool = AtomicBool::new(false);

/// Periodically (every `AW2_EMU_PROF_INTERVAL_S`, default 10 s) overwrite
/// `out/hitch/emu-prof-<pid>.log` with the cumulative interpreter profile.
fn ensure_prof_writer_started() {
    if CPU_HOOKS.get().is_none() {
        return;
    }
    let Some(log_path) = cfg().log_path.clone() else { return };
    if PROF_WRITER_STARTED.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_err() {
        return;
    }
    let interval = env_u64("AW2_EMU_PROF_INTERVAL_S", 10).max(1);
    let path = log_path.with_file_name(format!("emu-prof-{}.log", std::process::id()));
    let _ = std::thread::Builder::new().name("aw2-emu-prof".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_secs(interval));
        let Some(h) = CPU_HOOKS.get() else { return };
        let mut out = String::new();
        let frame = CURRENT_FRAME.load(Ordering::Relaxed);
        let _ = writeln!(out, "# aw2 interpreter profile (cumulative) at frame #{frame}");
        let _ = writeln!(out, "# AW2_EMU_PROF=2 adds a mnemonic histogram; AW2_EMU_PROF=0 disables.");
        (h.cumulative_report)(&mut out, &guest_func_start, &symbolize_u64);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("log.tmp");
        if std::fs::write(&tmp, out.as_bytes()).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    });
}

/// Called once per `IDXGISwapChain::Present` after `sc.present(sync)` completes.
#[inline(always)]
pub fn on_present(frame: u32, present_drawable_ns: u64) {
    on_present_with_capture(frame, present_drawable_ns, false);
}

/// Like [`on_present`], tagging frames that accepted a backbuffer capture so
/// `[HITCH:FRAME]` reports distinguish captured frames from steady-state frames.
#[inline(always)]
pub fn on_present_with_capture(frame: u32, present_drawable_ns: u64, captured: bool) {
    on_present_inner(frame, present_drawable_ns, captured, now_ns());
    if let Some(h) = CPU_HOOKS.get() {
        (h.on_frame)();
    }
}

#[inline(always)]
fn on_present_inner(frame: u32, present_drawable_ns: u64, captured: bool, now: u64) {
    let prev = LAST_PRESENT_NS.swap(now, Ordering::Relaxed);
    CURRENT_FRAME.store(frame, Ordering::Relaxed);

    let tid = if crate::teb::current_raw().is_null() { 0 } else { crate::teb::thread_id() };
    let pt = unsafe { libc::pthread_self() as usize };
    LAST_PRESENT_TID.store(tid, Ordering::Relaxed);
    LAST_PRESENT_PTHREAD.store(pt, Ordering::Relaxed);
    LAST_HEARTBEAT_NS.store(now, Ordering::Relaxed);
    LAST_HEARTBEAT_KIND.store(HeartbeatKind::Present as u8, Ordering::Relaxed);
    LAST_HEARTBEAT_TID.store(tid, Ordering::Relaxed);
    LAST_HEARTBEAT_PTHREAD.store(pt, Ordering::Relaxed);
    LAST_HEARTBEAT_SEQ.fetch_add(1, Ordering::Release);

    let snap = take_frame_snapshot();
    let pso = poll_pso_stats_delta();

    let c = cfg();
    if !c.enabled {
        return;
    }
    ensure_watchdog_started();
    ensure_prof_writer_started();

    if prev == 0 {
        return;
    }
    let dt_ns = now.saturating_sub(prev);
    let ema_ns = EMA_FRAME_NS.load(Ordering::Relaxed);

    // Warmup first 4 frames before triggering frame-spike alerts.
    // On iOS, sustained gameplay baselines can sit at 40-80 ms; raise the unconditional
    // absolute floor to 250 ms and rate-limit non-extreme reports to 1/s so synchronous
    // hitch file I/O never slows down the presenting thread every frame.
    let abs_floor_ns = if cfg!(target_os = "ios") { 250_000_000 } else { 100_000_000 };
    let is_hitch = frame > 4
        && dt_ns >= c.frame_threshold_ns
        && (dt_ns >= (ema_ns.saturating_mul(5)) / 2 || dt_ns >= abs_floor_ns);

    if is_hitch {
        static LAST_FRAME_HITCH_NS: AtomicU64 = AtomicU64::new(0);
        let allow_emit = if cfg!(target_os = "ios") && dt_ns < 500_000_000 {
            let last = LAST_FRAME_HITCH_NS.load(Ordering::Relaxed);
            last == 0 || now.saturating_sub(last) >= 1_000_000_000
        } else {
            true
        };
        if allow_emit {
            LAST_FRAME_HITCH_NS.store(now, Ordering::Relaxed);
            report_frame_hitch_cold(
                frame,
                prev,
                now,
                dt_ns,
                ema_ns,
                present_drawable_ns,
                captured,
                &snap,
                &pso,
            );
            // Reset the frame start timestamp after emitting the hitch report so
            // symbolization/logging time is not charged to the next frame's dt_ns.
            LAST_PRESENT_NS.store(now_ns(), Ordering::Relaxed);
        }
    }

    // Update EMA (clamped to 200 ms so a single loading pause doesn't blind subsequent hitch detection).
    let clamped_dt = dt_ns.min(200_000_000);
    let next_ema = (ema_ns.saturating_mul(7).saturating_add(clamped_dt)) / 8;
    EMA_FRAME_NS.store(next_ema.max(1_000_000), Ordering::Relaxed);
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct PsoStatsDelta {
    t1_initialized: bool,
    t1_compiles: u64,
    t1_compile_ns: u64,
    t1_disk_hits: u64,
    t1_mem_hits: u64,
    t2_initialized: bool,
    t2_compiles: u64,
    t2_compile_ns: u64,
    t2_archive_hits: u64,
    t2_mem_hits: u64,
    t2_lookup_ns: u64,
}

impl PsoStatsDelta {
    #[inline]
    fn any_initialized(&self) -> bool {
        self.t1_initialized || self.t2_initialized
    }

    #[inline]
    fn any_cold_compile(&self) -> bool {
        self.t1_compiles > 0 || self.t2_compiles > 0
    }

    #[inline]
    fn total_compile_ns(&self) -> u64 {
        self.t1_compile_ns.saturating_add(self.t2_compile_ns)
    }
}

fn poll_pso_stats_delta() -> PsoStatsDelta {
    let mut out = PsoStatsDelta::default();
    if let Some(t1) = dxil_metal::ShaderPipeline::stats_if_initialized() {
        out.t1_initialized = true;
        let prev_c = PREV_T1_COMPILES.swap(t1.compiles, Ordering::Relaxed);
        let prev_cn = PREV_T1_COMPILE_NS.swap(t1.compile_nanos, Ordering::Relaxed);
        let prev_d = PREV_T1_DISK_HITS.swap(t1.disk_hits, Ordering::Relaxed);
        let prev_m = PREV_T1_MEMORY_HITS.swap(t1.memory_hits, Ordering::Relaxed);
        out.t1_compiles = t1.compiles.saturating_sub(prev_c);
        out.t1_compile_ns = t1.compile_nanos.saturating_sub(prev_cn);
        out.t1_disk_hits = t1.disk_hits.saturating_sub(prev_d);
        out.t1_mem_hits = t1.memory_hits.saturating_sub(prev_m);
    }
    if let Some(st) = d3d12_metal::metal::pipeline::pso_cache_stats_if_initialized() {
        out.t2_initialized = true;
        let prev_a = PREV_PSO_ARCHIVE_HITS.swap(st.archive_hits, Ordering::Relaxed);
        let prev_m = PREV_PSO_MEMORY_HITS.swap(st.memory_hits, Ordering::Relaxed);
        let prev_c = PREV_PSO_COMPILES.swap(st.compiles, Ordering::Relaxed);
        let prev_n = PREV_PSO_COMPILE_NS.swap(st.compile_nanos, Ordering::Relaxed);
        let prev_l = PREV_PSO_LOOKUP_NS.swap(st.lookup_nanos, Ordering::Relaxed);
        out.t2_archive_hits = st.archive_hits.saturating_sub(prev_a);
        out.t2_mem_hits = st.memory_hits.saturating_sub(prev_m);
        out.t2_compiles = st.compiles.saturating_sub(prev_c);
        out.t2_compile_ns = st.compile_nanos.saturating_sub(prev_n);
        out.t2_lookup_ns = st.lookup_nanos.saturating_sub(prev_l);
    }
    out
}

// ---------------------------------------------------------------------------
// Cold reporting paths (only executed when a hitch or stall actually happens)
// ---------------------------------------------------------------------------

static LOG_LOCK: Mutex<()> = Mutex::new(());
static WAIT_TRACE_OUT_LOCK: Mutex<()> = Mutex::new(());

fn emit_wait_trace_jsonl(line: &str) {
    let Some(path) = crate::wait_trace::jsonl_output_path() else { return };
    let _g = WAIT_TRACE_OUT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
        if !line.ends_with('\n') {
            let _ = f.write_all(b"\n");
        }
    }
}

fn emit_report(text: &str) {
    for line in text.lines() {
        log::warn!(target: "hitch", "{line}");
    }
    let Some(path) = &cfg().log_path else { return };
    let _g = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(text.as_bytes());
        if !text.ends_with('\n') {
            let _ = f.write_all(b"\n");
        }
    }
}

fn current_thread_summary() -> String {
    let tid = if crate::teb::current_raw().is_null() { 0 } else { crate::teb::thread_id() };
    let name = crate::thread::current_thread_object()
        .and_then(|t| t.name.try_lock().ok().map(|n| n.clone()))
        .unwrap_or_default();
    if name.is_empty() {
        format!("tid 0x{tid:x}")
    } else {
        format!("tid 0x{tid:x} {name:?}")
    }
}

fn format_inline_backtrace(max_frames: usize) -> String {
    let pcs = crate::crash::walk_current(max_frames + 2);
    let mut out = String::new();
    // Skip the top hitch/crash frames so the caller's Win32/guest frames come first.
    for (idx, pc) in pcs.into_iter().skip(2).take(max_frames).enumerate() {
        let _ = writeln!(out, "    #{idx:<2} {}", crate::symbolize(pc as usize));
    }
    out
}

#[cold]
#[inline(never)]
fn report_slow_pso_cold(stage: &str, name: &str, elapsed_ns: u64, compiled: bool) {
    TOTAL_OP_HITCHES.fetch_add(1, Ordering::Relaxed);
    let frame = CURRENT_FRAME.load(Ordering::Relaxed);
    let ms = elapsed_ns as f64 / 1_000_000.0;
    let thr = current_thread_summary();
    let bt = format_inline_backtrace(10);
    let what = if compiled { "slow PSO compile" } else { "slow PSO cache lookup" };
    let msg = format!(
        "[HITCH:OP] Frame #{frame} {what} ({stage} {name:?}) took {ms:.2} ms on {thr}\n{bt}"
    );
    emit_report(&msg);
}

#[cold]
#[inline(never)]
fn report_slow_op_cold(op: &str, detail: &str, elapsed_ns: u64) {
    TOTAL_OP_HITCHES.fetch_add(1, Ordering::Relaxed);
    let frame = CURRENT_FRAME.load(Ordering::Relaxed);
    let ms = elapsed_ns as f64 / 1_000_000.0;
    let thr = current_thread_summary();
    let bt = format_inline_backtrace(10);
    let msg = format!(
        "[HITCH:OP] Frame #{frame} slow {op} ({detail}) took {ms:.2} ms on {thr}\n{bt}"
    );
    emit_report(&msg);
}

#[cold]
#[inline(never)]
fn report_slow_scope_cold(kind: ActKind, arg: u64, elapsed_ns: u64) {
    let render_tid = LAST_PRESENT_TID.load(Ordering::Relaxed);
    let my_tid = if crate::teb::current_raw().is_null() { 0 } else { crate::teb::thread_id() };
    // Background worker threads legitimately park on locks/fences; only report individual
    // scope waits on the render/main thread (or before the first present).
    if render_tid != 0 && my_tid != render_tid {
        return;
    }
    TOTAL_OP_HITCHES.fetch_add(1, Ordering::Relaxed);
    let frame = CURRENT_FRAME.load(Ordering::Relaxed);
    let ms = elapsed_ns as f64 / 1_000_000.0;
    let thr = current_thread_summary();
    let detail = describe_activity_arg(kind, arg);
    let bt = format_inline_backtrace(10);
    let msg = format!(
        "[HITCH:OP] Frame #{frame} slow {} ({detail}) took {ms:.2} ms on {thr}\n{bt}",
        kind.label()
    );
    emit_report(&msg);
}

fn describe_activity_arg(kind: ActKind, arg: u64) -> String {
    match kind {
        ActKind::FenceWait => format!("fence_val={arg}"),
        ActKind::LockWait => {
            // If `arg` points to a CriticalSection, check its `owning_thread` (+0x10)
            // and only report it if it matches an actual live Windows thread TID
            // (so 8-byte SRWLOCK neighbors are not misread as an owner TID).
            if let Some(owner) = crate::crash::read_u64(arg.wrapping_add(0x10)) {
                if owner != 0 && owner < 0x1000_0000 {
                    if let Some(t) = crate::thread::find_by_tid(owner as u32) {
                        let owner_name = t.name.try_lock().ok().map(|n| n.clone()).unwrap_or_default();
                        return format!("lock=0x{arg:x} owner_tid=0x{owner:x} {owner_name:?}");
                    }
                }
            }
            format!("lock=0x{arg:x}")
        }
        ActKind::HandleWait => format!("handles={arg}"),
        ActKind::CondWait => format!("cv=0x{arg:x}"),
        ActKind::AddrWait => format!("addr=0x{arg:x}"),
        ActKind::Sleep => format!("ms={arg}"),
        ActKind::PsoCompile | ActKind::PsoLookup => format!("bytes={arg}"),
        ActKind::FileIo => format!("bytes={arg}"),
        ActKind::ResourceAlloc => format!("bytes={arg}"),
        ActKind::CmdSubmit => format!("cbs={arg}"),
        _ => format!("arg=0x{arg:x}"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FrameClassification {
    cause: &'static str,
    uncertainty: Option<String>,
}

fn classify_frame_hitch(
    dt_ns: u64,
    present_ns: u64,
    captured: bool,
    s: &FrameSnapshot,
    pso: &PsoStatsDelta,
    trace_analysis: Option<&crate::wait_trace::FrameWaitAnalysis>,
) -> FrameClassification {
    // Hard invariant: never label a frame PSO_COMPILE unless an actual cold shader/PSO build ran.
    let actual_cold_compile = pso.any_cold_compile()
        || (!pso.any_initialized() && (s.prod_pso_compile_calls > 0 || s.pso_compile_calls > 0));
    let prod_compile_ns = if actual_cold_compile {
        s.prod_pso_compile_ns
    } else {
        0
    };

    let non_wait_candidates = [
        (prod_compile_ns, "PSO_COMPILE"),
        (s.prod_pso_lookup_ns, "PSO_CACHE_LOOKUP"),
        (s.prod_file_io_ns, "FILE_IO"),
        (s.prod_res_alloc_ns, "RESOURCE_ALLOC"),
        (s.prod_cmd_submit_ns, "CMD_SUBMIT"),
        (present_ns, if captured { "PRESENT_CAPTURE" } else { "PRESENT_DRAWABLE" }),
    ];
    let (best_non_wait_ns, best_non_wait_label) = non_wait_candidates
        .into_iter()
        .max_by_key(|c| c.0)
        .unwrap_or((0, "CPU_GAME_LOGIC"));

    let prod_untyped_wait_ns = s.prod_untyped_wait_ns();
    let prod_accum_wait_ns = s
        .prod_fence_wait_ns
        .saturating_add(s.prod_cs_flush_ns)
        .saturating_add(s.prod_lock_wait_ns)
        .saturating_add(s.prod_sleep_ns)
        .saturating_add(prod_untyped_wait_ns);

    if let Some(an) = trace_analysis {
        let traced_wait_ns = an.breakdown.total_wait_ns;
        let trace_unc = (!an.uncertainty.is_empty()).then(|| an.uncertainty.join("; "));
        if traced_wait_ns > 0 {
            if traced_wait_ns.saturating_mul(4) >= dt_ns && traced_wait_ns >= best_non_wait_ns {
                let cause = if an.breakdown.unresolved_ns.saturating_mul(2) >= traced_wait_ns {
                    "WAIT_UNRESOLVED"
                } else {
                    an.breakdown
                        .dominant_category()
                        .map(|(cat, _)| cat.cause_label())
                        .unwrap_or("WAIT_UNRESOLVED")
                };
                return FrameClassification { cause, uncertainty: trace_unc };
            }
            if best_non_wait_ns.saturating_mul(4) >= dt_ns {
                return FrameClassification {
                    cause: best_non_wait_label,
                    uncertainty: trace_unc,
                };
            }
            return FrameClassification {
                cause: "CPU_GAME_LOGIC",
                uncertainty: trace_unc,
            };
        }
        // Trace was enabled, but recorded 0 producer waits while producer wait accumulators
        // saw >= 25% of frame time (e.g. ring overflow or untraced host block).
        if prod_accum_wait_ns.saturating_mul(4) >= dt_ns && prod_accum_wait_ns >= best_non_wait_ns {
            let mut note = format!(
                "producer waited {:.1}ms per accumulators but wait_trace captured 0 matching records",
                prod_accum_wait_ns as f64 / 1e6
            );
            if let Some(u) = trace_unc {
                let _ = write!(note, " ({u})");
            }
            return FrameClassification {
                cause: "WAIT_UNRESOLVED",
                uncertainty: Some(note),
            };
        }
    }

    // Wait trace disabled (or produced zero wait records): attribute strictly on producer counters.
    if prod_accum_wait_ns.saturating_mul(4) >= dt_ns && prod_accum_wait_ns >= best_non_wait_ns {
        let wait_candidates = [
            (s.prod_fence_wait_ns, "GPU_FENCE_WAIT"),
            (s.prod_cs_flush_ns, "CS_FLUSH_WAIT"),
            (s.prod_lock_wait_ns, "LOCK_CONTENTION"),
            (s.prod_sleep_ns, "WAIT_TIMEOUT"),
            (prod_untyped_wait_ns, "WAIT_UNRESOLVED"),
        ];
        let (_, wait_label) = wait_candidates
            .into_iter()
            .max_by_key(|c| c.0)
            .unwrap_or((0, "WAIT_UNRESOLVED"));
        let uncertainty = if wait_label == "WAIT_UNRESOLVED" || prod_untyped_wait_ns.saturating_mul(4) >= dt_ns {
            Some(format!(
                "producer spent {:.1}ms in handle/cond/addr waits with PORT_WAIT_TRACE=0; signaler unknown",
                prod_untyped_wait_ns as f64 / 1e6
            ))
        } else {
            None
        };
        return FrameClassification { cause: wait_label, uncertainty };
    }

    if best_non_wait_ns.saturating_mul(4) >= dt_ns {
        return FrameClassification {
            cause: best_non_wait_label,
            uncertainty: None,
        };
    }

    // If cold shader/PSO compiles ran in the background (or in a caller that didn't bind
    // producer pthread yet) and producer was neither waiting nor running another bottleneck:
    if actual_cold_compile {
        let bg_compile_ns = s.pso_compile_ns.max(pso.total_compile_ns());
        if bg_compile_ns.saturating_mul(4) >= dt_ns && LAST_PRESENT_PTHREAD.load(Ordering::Relaxed) == 0 {
            return FrameClassification {
                cause: "PSO_COMPILE",
                uncertainty: None,
            };
        }
    }

    FrameClassification {
        cause: "CPU_GAME_LOGIC",
        uncertainty: None,
    }
}

#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn report_frame_hitch_cold(
    frame: u32,
    t_frame_start_ns: u64,
    t_frame_end_ns: u64,
    dt_ns: u64,
    ema_ns: u64,
    present_drawable_ns: u64,
    captured: bool,
    s: &FrameSnapshot,
    pso: &PsoStatsDelta,
) {
    TOTAL_FRAME_HITCHES.fetch_add(1, Ordering::Relaxed);
    let trace_analysis = if crate::wait_trace::enabled() {
        let trace_tid = crate::wait_trace::current_tid_and_role().0;
        crate::wait_trace::analyze_frame_waits(frame, trace_tid, t_frame_start_ns, t_frame_end_ns)
    } else {
        None
    };

    let class = classify_frame_hitch(dt_ns, present_drawable_ns, captured, s, pso, trace_analysis.as_ref());

    let dt_ms = dt_ns as f64 / 1_000_000.0;
    let ema_ms = ema_ns as f64 / 1_000_000.0;
    let spike_ms = dt_ms - ema_ms;
    let present_ms = present_drawable_ns as f64 / 1_000_000.0;
    let cap_tag = if captured { " capture=1" } else { "" };
    let thr = current_thread_summary();

    let mut out = String::new();
    let _ = writeln!(
        out,
        "[HITCH:FRAME] Frame #{frame} took {dt_ms:.1} ms (baseline {ema_ms:.1} ms, +{spike_ms:.1} ms) cause={}{cap_tag} on {thr}:",
        class.cause
    );
    let _ = writeln!(
        out,
        "  producer: present={present_ms:.1}ms | cmd_submit={:.1}ms | cs_flush={:.1}ms ({}) | fence_wait={:.1}ms ({}, poll={:.1}ms) | pso_compile={:.1}ms ({} calls) | pso_lookup={:.1}ms ({} calls) | res_alloc={:.1}ms | file_io={:.1}ms | lock_wait={:.1}ms ({}) | handle_wait={:.1}ms ({}) | cond_wait={:.1}ms ({}) | addr_wait={:.1}ms ({}) | sleep={:.1}ms ({})",
        s.prod_cmd_submit_ns as f64 / 1e6,
        s.prod_cs_flush_ns as f64 / 1e6,
        s.prod_cs_flush_calls,
        s.prod_fence_wait_ns as f64 / 1e6,
        s.prod_fence_wait_calls,
        s.prod_fence_poll_pause_ns as f64 / 1e6,
        s.prod_pso_compile_ns as f64 / 1e6,
        s.prod_pso_compile_calls,
        s.prod_pso_lookup_ns as f64 / 1e6,
        s.prod_pso_lookup_calls,
        s.prod_res_alloc_ns as f64 / 1e6,
        s.prod_file_io_ns as f64 / 1e6,
        s.prod_lock_wait_ns as f64 / 1e6,
        s.prod_lock_wait_calls,
        s.prod_handle_wait_ns as f64 / 1e6,
        s.prod_handle_wait_calls,
        s.prod_cond_wait_ns as f64 / 1e6,
        s.prod_cond_wait_calls,
        s.prod_addr_wait_ns as f64 / 1e6,
        s.prod_addr_wait_calls,
        s.prod_sleep_ns as f64 / 1e6,
        s.prod_sleep_calls,
    );
    let pso_compile_all_ms = if pso.any_cold_compile() || (!pso.any_initialized() && s.pso_compile_calls > 0) {
        s.pso_compile_ns.max(pso.total_compile_ns()) as f64 / 1e6
    } else {
        0.0
    };
    let pso_lookup_all_ms = s.pso_lookup_ns.max(pso.t2_lookup_ns) as f64 / 1e6;
    let _ = writeln!(
        out,
        "  all_threads: cmd_submit={:.1}ms ({} cbs) | cs_flush={:.1}ms ({}) | fence_wait={:.1}ms ({}, poll={:.1}ms) | pso_compile={pso_compile_all_ms:.1}ms ({} calls: t1={}, t2={}) | pso_lookup={pso_lookup_all_ms:.1}ms ({} calls: t1_disk={}, t1_mem={}, t2_arch={}, t2_mem={}) | res_alloc={:.1}ms ({} res, {:.2} MiB) | file_io={:.1}ms ({} ops, {:.2} MiB) | lock_wait={:.1}ms ({}) | handle_wait={:.1}ms ({}) | cond_wait={:.1}ms ({}) | addr_wait={:.1}ms ({}) | sleep={:.1}ms ({})",
        s.cmd_submit_ns as f64 / 1e6,
        s.cmd_submit_cbs,
        s.cs_flush_ns as f64 / 1e6,
        s.cs_flush_calls,
        s.fence_wait_ns as f64 / 1e6,
        s.fence_wait_calls,
        s.fence_poll_pause_ns as f64 / 1e6,
        s.pso_compile_calls,
        pso.t1_compiles,
        pso.t2_compiles,
        s.pso_lookup_calls,
        pso.t1_disk_hits,
        pso.t1_mem_hits,
        pso.t2_archive_hits,
        pso.t2_mem_hits,
        s.res_alloc_ns as f64 / 1e6,
        s.res_alloc_count,
        s.res_alloc_bytes as f64 / (1024.0 * 1024.0),
        s.file_io_ns as f64 / 1e6,
        s.file_io_calls,
        s.file_io_bytes as f64 / (1024.0 * 1024.0),
        s.lock_wait_ns as f64 / 1e6,
        s.lock_wait_calls,
        s.handle_wait_ns as f64 / 1e6,
        s.handle_wait_calls,
        s.cond_wait_ns as f64 / 1e6,
        s.cond_wait_calls,
        s.addr_wait_ns as f64 / 1e6,
        s.addr_wait_calls,
        s.sleep_ns as f64 / 1e6,
        s.sleep_calls,
    );
    if let Some(ref unc) = class.uncertainty {
        let _ = writeln!(out, "  uncertainty: {unc}");
    }
    if let Some(ref an) = trace_analysis {
        out.push_str(&crate::wait_trace::format_analysis_report(an));
        if crate::wait_trace::jsonl_output_path().is_some() {
            let line = crate::wait_trace::format_analysis_jsonl(
                class.cause,
                dt_ns,
                ema_ns,
                present_drawable_ns,
                captured,
                an,
            );
            emit_wait_trace_jsonl(&line);
        }
    }

    // Also list any concurrent threads that are mid-activity right now.
    let now = now_ns();
    let active = active_threads_summary(now);
    if !active.is_empty() {
        let _ = writeln!(out, "  concurrent thread activity: {active}");
    }
    append_cpu_frame_report(&mut out);
    emit_report(&out);
}

fn active_threads_summary(now_ns: u64) -> String {
    let mut parts = Vec::new();
    for t in crate::thread::all_threads() {
        let k = ActKind::from_u8(t.act_kind.load(Ordering::Acquire));
        if k == ActKind::Idle {
            continue;
        }
        let start = t.act_start_ns.load(Ordering::Relaxed);
        let arg = t.act_arg.load(Ordering::Relaxed);
        let dur_ms = now_ns.saturating_sub(start) as f64 / 1_000_000.0;
        let tid = t.tid.load(Ordering::Relaxed);
        let name = t.name.try_lock().map(|n| n.clone()).unwrap_or_default();
        let prio = t.priority.load(Ordering::Relaxed);
        let qos = crate::thread::sched::qos_label_for_thread(&t);
        if qos.is_empty() {
            parts.push(format!(
                "0x{tid:x} {name:?} [p={prio}] in {}({}, {dur_ms:.1}ms)",
                k.label(),
                describe_activity_arg(k, arg)
            ));
        } else {
            parts.push(format!(
                "0x{tid:x} {name:?} [p={prio}/{qos}] in {}({}, {dur_ms:.1}ms)",
                k.label(),
                describe_activity_arg(k, arg)
            ));
        }
    }
    parts.join(", ")
}

// ---------------------------------------------------------------------------
// Live Multi-Thread Stall Watchdog (zero game-thread overhead)
// ---------------------------------------------------------------------------

static WATCHDOG_STARTED: AtomicBool = AtomicBool::new(false);

fn ensure_watchdog_started() {
    let c = cfg();
    if !c.enabled || c.stall_threshold_ns == 0 {
        return;
    }
    if WATCHDOG_STARTED.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
        let _ = std::thread::Builder::new().name("port-hitch-watchdog".into()).spawn(watchdog_loop);
    }
}

fn watchdog_loop() {
    let base_stall_ns = cfg().stall_threshold_ns;
    let mut watched_frame = u32::MAX;
    let mut watched_hb_seq = u64::MAX;
    let mut next_threshold_ns = base_stall_ns;
    let idle_sleep = Duration::from_nanos((base_stall_ns / 2).clamp(50_000_000, 500_000_000));

    loop {
        let last_present = LAST_PRESENT_NS.load(Ordering::Relaxed);
        if last_present == 0 {
            let last_hb = LAST_HEARTBEAT_NS.load(Ordering::Relaxed);
            if last_hb == 0 {
                std::thread::sleep(idle_sleep);
                continue;
            }
            let seq = LAST_HEARTBEAT_SEQ.load(Ordering::Acquire);
            if seq != watched_hb_seq {
                watched_hb_seq = seq;
                next_threshold_ns = base_stall_ns;
            }
            let now = now_ns();
            let elapsed_ns = now.saturating_sub(last_hb);
            if elapsed_ns < next_threshold_ns {
                let remaining = next_threshold_ns - elapsed_ns;
                let sleep_ns = remaining.min(base_stall_ns).max(25_000_000);
                std::thread::sleep(Duration::from_nanos(sleep_ns));
                continue;
            }
            report_live_stall(0, elapsed_ns, now);
            next_threshold_ns = next_threshold_ns
                .saturating_mul(4)
                .min(elapsed_ns.saturating_add(30_000_000_000))
                .max(elapsed_ns.saturating_add(base_stall_ns));
            continue;
        }

        let frame = CURRENT_FRAME.load(Ordering::Relaxed);
        if frame != watched_frame {
            watched_frame = frame;
            next_threshold_ns = base_stall_ns;
        }
        let now = now_ns();
        let elapsed_ns = now.saturating_sub(last_present);
        if elapsed_ns < next_threshold_ns {
            let remaining = next_threshold_ns - elapsed_ns;
            // Sleep until the current threshold could fire, capped at `base_stall_ns`
            // so a new frame stalling right after wake is still detected promptly.
            let sleep_ns = remaining.min(base_stall_ns).max(50_000_000);
            std::thread::sleep(Duration::from_nanos(sleep_ns));
            continue;
        }
        report_live_stall(frame, elapsed_ns, now);
        // Exponential backoff (e.g. 250ms -> 1s -> 4s -> 16s) for the same frame so
        // long loading screens don't spam the log; afterwards report every 30 s.
        next_threshold_ns = next_threshold_ns
            .saturating_mul(4)
            .min(elapsed_ns.saturating_add(30_000_000_000))
            .max(elapsed_ns.saturating_add(base_stall_ns));
    }
}

#[cold]
#[inline(never)]
fn report_live_stall(frame: u32, stall_ns: u64, now: u64) {
    TOTAL_STALL_REPORTS.fetch_add(1, Ordering::Relaxed);
    let stall_ms = stall_ns as f64 / 1_000_000.0;
    let render_tid = LAST_PRESENT_TID.load(Ordering::Relaxed);
    let render_pt = LAST_PRESENT_PTHREAD.load(Ordering::Relaxed);
    let hb_kind = HeartbeatKind::from_u8(LAST_HEARTBEAT_KIND.load(Ordering::Relaxed));
    let hb_tid = LAST_HEARTBEAT_TID.load(Ordering::Relaxed);
    let hb_pt = LAST_HEARTBEAT_PTHREAD.load(Ordering::Relaxed);
    let self_pt = unsafe { libc::pthread_self() as usize };

    let mut out = String::new();
    if frame == 0 {
        let stage = last_stage_detail();
        let stage_suffix = if stage.is_empty() {
            String::new()
        } else {
            format!(", stage={stage:?}")
        };
        let _ = writeln!(
            out,
            "==================== [HITCH:STALL] Pre-first-frame stall: no heartbeat or Present for {stall_ms:.1} ms (last={}, tid=0x{hb_tid:x}{stage_suffix}) ====================",
            hb_kind.label()
        );
    } else {
        let _ = writeln!(
            out,
            "==================== [HITCH:STALL] No Present for {stall_ms:.1} ms (after Frame #{frame}, render tid 0x{render_tid:x}, api={}) ====================",
            crate::present::last_present_api().label()
        );
    }

    let threads = crate::thread::all_threads();
    let mut to_snapshot: Vec<(String, usize)> = Vec::new();
    let mut lock_owner_tid: u32 = 0;

    for t in &threads {
        let tid = t.tid.load(Ordering::Relaxed) as u32;
        let pt = t.pthread.load(Ordering::Relaxed);
        let name = t.name.try_lock().map(|n| n.clone()).unwrap_or_default();
        let kind = ActKind::from_u8(t.act_kind.load(Ordering::Acquire));
        let start = t.act_start_ns.load(Ordering::Relaxed);
        let arg = t.act_arg.load(Ordering::Relaxed);

        if kind != ActKind::Idle {
            let dur_ms = now.saturating_sub(start) as f64 / 1_000_000.0;
            let detail = describe_activity_arg(kind, arg);
            let _ = writeln!(
                out,
                "  thread 0x{tid:x} {name:?}: active in {} ({detail}) for {dur_ms:.1} ms",
                kind.label()
            );
            if kind == ActKind::LockWait
                && ((render_tid != 0 && tid == render_tid)
                    || (frame == 0 && (tid == hb_tid || lock_owner_tid == 0)))
            {
                if let Some(owner) = crate::crash::read_u64(arg.wrapping_add(0x10)) {
                    lock_owner_tid = owner as u32;
                }
            }
        }

        // Snapshot stack if this is the render thread, the last-heartbeat thread (pre-present),
        // a lock owner, a pre-present waiting thread, or a thread executing a tracked operation.
        let interesting = (render_tid != 0 && tid == render_tid)
            || (frame == 0 && hb_tid != 0 && tid == hb_tid)
            || (lock_owner_tid != 0 && tid == lock_owner_tid)
            || (frame == 0
                && matches!(
                    kind,
                    ActKind::LockWait | ActKind::HandleWait | ActKind::CondWait | ActKind::AddrWait
                ))
            || matches!(
                kind,
                ActKind::Present
                    | ActKind::CmdSubmit
                    | ActKind::PsoCompile
                    | ActKind::PsoLookup
                    | ActKind::ResourceAlloc
                    | ActKind::FileIo
            );
        if interesting && pt != 0 && pt != self_pt && to_snapshot.len() < 6 {
            to_snapshot.push((format!("thread 0x{tid:x} {name:?} ({})", kind.label()), pt));
        }
    }

    if crate::wait_trace::enabled() {
        let primary_tid = if frame > 0 { render_tid } else { hb_tid };
        if let Some(line) = crate::wait_trace::format_active_wait_for_stall(primary_tid, now) {
            let _ = writeln!(out, "{line}");
        }
        let mut extra = 0usize;
        for t in &threads {
            if extra >= 4 {
                break;
            }
            let tid = t.tid.load(Ordering::Relaxed) as u32;
            if tid == 0 || tid == primary_tid {
                continue;
            }
            let kind = ActKind::from_u8(t.act_kind.load(Ordering::Acquire));
            if matches!(
                kind,
                ActKind::HandleWait | ActKind::CondWait | ActKind::AddrWait | ActKind::LockWait | ActKind::FenceWait
            ) {
                if let Some(line) = crate::wait_trace::format_active_wait_for_stall(tid, now) {
                    let _ = writeln!(out, "{line}");
                    extra += 1;
                }
            }
        }
    }

    // Ensure the render thread (post-present) or last-heartbeat thread (pre-present),
    // AppKit main thread, and guest main thread are always included.
    if frame > 0 && render_pt != 0 && render_pt != self_pt && !to_snapshot.iter().any(|(_, pt)| *pt == render_pt) {
        to_snapshot.insert(0, (format!("render thread 0x{render_tid:x}"), render_pt));
    }
    if frame == 0 && hb_pt != 0 && hb_pt != self_pt && !to_snapshot.iter().any(|(_, pt)| *pt == hb_pt) {
        to_snapshot.insert(0, (format!("last-heartbeat thread 0x{hb_tid:x} ({})", hb_kind.label()), hb_pt));
    }
    let main_pt = crate::crash::main_pthread();
    if main_pt != 0 && main_pt != self_pt && !to_snapshot.iter().any(|(_, pt)| *pt == main_pt) && to_snapshot.len() < 6 {
        to_snapshot.push(("main thread (AppKit)".into(), main_pt));
    }
    // The guest main thread (lowest Windows tid; runs the exe entry point / game loop).
    if let Some(t) = threads
        .iter()
        .filter(|t| t.pthread.load(Ordering::Relaxed) != 0 && t.tid.load(Ordering::Relaxed) != 0)
        .min_by_key(|t| t.tid.load(Ordering::Relaxed))
    {
        let pt = t.pthread.load(Ordering::Relaxed);
        if pt != self_pt && !to_snapshot.iter().any(|(_, p)| *p == pt) {
            let tid = t.tid.load(Ordering::Relaxed);
            to_snapshot.push((format!("guest main thread 0x{tid:x}"), pt));
        }
    }

    for (label, pt) in &to_snapshot {
        let _ = writeln!(out, "--- {label}{} ---", crate::crash::pthread_label(*pt));
        match unsafe { crate::crash::snapshot_thread(*pt, 20) } {
            Ok(frames) => {
                for (i, pc) in frames.iter().enumerate() {
                    let _ = writeln!(out, "  #{i:<2} {}", crate::symbolize(*pc as usize));
                }
            }
            Err(e) => {
                let _ = writeln!(out, "  (stack snapshot unavailable: {e})");
            }
        }
    }

    // Once per long stall: every other guest thread too (compact: guest frames + first host frames).
    static FULL_DUMP_FRAME: AtomicU32 = AtomicU32::new(u32::MAX);
    if stall_ms >= 20_000.0 && FULL_DUMP_FRAME.swap(frame, Ordering::Relaxed) != frame {
        let _ = writeln!(out, "--- all guest threads (once per stall) ---");
        for t in &threads {
            let pt = t.pthread.load(Ordering::Relaxed);
            if pt == 0 || to_snapshot.iter().any(|(_, p)| *p == pt) {
                continue;
            }
            let tid = t.tid.load(Ordering::Relaxed);
            let kind = ActKind::from_u8(t.act_kind.load(Ordering::Acquire));
            let _ = writeln!(out, "  thread 0x{tid:x} ({}):", kind.label());
            match unsafe { crate::crash::snapshot_thread(pt, 8) } {
                Ok(frames) => {
                    for pc in frames.iter().take(14) {
                        let _ = writeln!(out, "      {}", crate::symbolize(*pc as usize));
                    }
                }
                Err(e) => {
                    let _ = writeln!(out, "      (unavailable: {e})");
                }
            }
        }
    }

    let _ = writeln!(out, "--- interpreter profile since last Present ---");
    append_cpu_frame_report(&mut out);
    let _ = writeln!(out, "==================== end of stall report ====================");
    emit_report(&out);
}

/// Summary counters for tests and diagnostics.
#[derive(Debug, Clone, Copy)]
pub struct HitchStats {
    pub frame_hitches: u64,
    pub op_hitches: u64,
    pub stall_reports: u64,
}

pub fn stats() -> HitchStats {
    HitchStats {
        frame_hitches: TOTAL_FRAME_HITCHES.load(Ordering::Relaxed),
        op_hitches: TOTAL_OP_HITCHES.load(Ordering::Relaxed),
        stall_reports: TOTAL_STALL_REPORTS.load(Ordering::Relaxed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_tracks_nested_thread_activity_and_accumulates() {
        let t0 = now_ns();
        assert!(t0 > 0);
        let before = ACCUM.fence_wait_calls.load(Ordering::Relaxed);
        {
            let _s1 = Scope::enter(ActKind::FenceWait, 42);
            std::thread::sleep(Duration::from_millis(2));
        }
        let after = ACCUM.fence_wait_calls.load(Ordering::Relaxed);
        assert!(after > before);
        assert!(ACCUM.fence_wait_ns.load(Ordering::Relaxed) >= 1_000_000);
    }

    #[test]
    fn dominant_cause_identifies_bottleneck() {
        let mut s = FrameSnapshot::default();
        let mut pso = PsoStatsDelta::default();
        s.prod_pso_compile_ns = 60_000_000;
        s.prod_pso_compile_calls = 1;
        s.pso_compile_ns = 60_000_000;
        s.pso_compile_calls = 1;
        s.prod_file_io_ns = 5_000_000;
        pso.t2_initialized = true;
        pso.t2_compiles = 1;
        pso.t2_compile_ns = 60_000_000;
        assert_eq!(
            classify_frame_hitch(75_000_000, 2_000_000, false, &s, &pso, None).cause,
            "PSO_COMPILE"
        );

        s = FrameSnapshot::default();
        pso = PsoStatsDelta::default();
        s.prod_file_io_ns = 45_000_000;
        assert_eq!(
            classify_frame_hitch(60_000_000, 1_000_000, false, &s, &pso, None).cause,
            "FILE_IO"
        );

        s.prod_file_io_ns = 1_000_000;
        assert_eq!(
            classify_frame_hitch(60_000_000, 1_000_000, false, &s, &pso, None).cause,
            "CPU_GAME_LOGIC"
        );
    }

    #[test]
    fn present_hitch_preserves_capture_marker_and_producer_cause() {
        let mut frame = FrameSnapshot::default();
        let pso = PsoStatsDelta::default();
        for (captured, expected) in [(false, "PRESENT_DRAWABLE"), (true, "PRESENT_CAPTURE")] {
            assert_eq!(classify_frame_hitch(60_000_000, 50_000_000, captured, &frame, &pso, None).cause, expected);
        }
        frame.prod_file_io_ns = 48_000_000;
        assert_eq!(classify_frame_hitch(60_000_000, 1_000_000, true, &frame, &pso, None).cause, "FILE_IO");
    }

    #[test]
    fn warm_hit_only_pso_frame_is_never_labeled_pso_compile() {
        // Reproduces Frame #19: 1,554 memory hits, 0 cold compiles, 0 archive hits,
        // 82.5 ms cumulative lookup time.
        let mut pso = PsoStatsDelta::default();
        pso.t1_initialized = true;
        pso.t2_initialized = true;
        pso.t2_mem_hits = 1554;
        pso.t2_lookup_ns = 82_500_000;

        // Case 1: warm hits ran on the frame producer itself -> PSO_CACHE_LOOKUP, never PSO_COMPILE.
        let mut s = FrameSnapshot::default();
        s.pso_lookup_ns = 82_500_000;
        s.pso_lookup_calls = 1554;
        s.prod_pso_lookup_ns = 82_500_000;
        s.prod_pso_lookup_calls = 1554;
        let cls = classify_frame_hitch(100_000_000, 100_000, false, &s, &pso, None);
        assert_eq!(cls.cause, "PSO_CACHE_LOOKUP");
        assert_ne!(cls.cause, "PSO_COMPILE");

        // Case 2: warm hits ran only on background pipeline worker threads while the frame
        // producer blocked in HandleWait -> WAIT_UNRESOLVED (trace off), never PSO_COMPILE
        // and never CPU_GAME_LOGIC.
        let mut bg = FrameSnapshot::default();
        bg.pso_lookup_ns = 82_500_000;
        bg.pso_lookup_calls = 1554;
        bg.handle_wait_ns = 2_579_400_000;
        bg.handle_wait_calls = 350;
        bg.prod_handle_wait_ns = 95_000_000;
        bg.prod_handle_wait_calls = 3;
        let cls2 = classify_frame_hitch(122_960_000, 40_000, false, &bg, &pso, None);
        assert_eq!(cls2.cause, "WAIT_UNRESOLVED");
        assert!(
            cls2.uncertainty.as_deref().is_some_and(|u| u.contains("PORT_WAIT_TRACE=0")),
            "expected explicit uncertainty when trace is off, got {:?}",
            cls2.uncertainty
        );
    }

    #[test]
    fn parallel_background_handle_waits_do_not_corrupt_unblocked_producer() {
        // Background threads accumulated 2,500 ms of idle handle waits while the producer
        // itself waited 0 ms and spent the frame in CPU logic.
        let mut s = FrameSnapshot::default();
        s.handle_wait_ns = 2_500_000_000;
        s.handle_wait_calls = 400;
        let pso = PsoStatsDelta::default();
        let cls = classify_frame_hitch(80_000_000, 100_000, false, &s, &pso, None);
        assert_eq!(cls.cause, "CPU_GAME_LOGIC");
        assert!(cls.uncertainty.is_none());
    }

    #[test]
    fn traced_producer_wait_resolves_swapchain_latency_and_condvar_causes() {
        let prev = crate::wait_trace::set_enabled(true);
        crate::wait_trace::reset_for_test();
        let prod_tid = crate::wait_trace::current_tid_and_role().0;

        // Simulate a frame producer blocked on a DXGI SwapchainLatency semaphore.
        let sem = std::sync::Arc::new(crate::handles::Semaphore::new(0, 4, None));
        let sc_id = 77u64;
        crate::wait_trace::register_obj_meta(
            sem.obj_id(),
            crate::wait_trace::ObjMeta::SwapchainLatency(sc_id),
        );
        let t0 = now_ns();
        crate::wait_trace::record_queue_op(
            crate::wait_trace::QueueSubKind::PresentSubmit,
            0,
            sc_id,
            1234,
        );
        let sem_c = std::sync::Arc::clone(&sem);
        let th = std::thread::Builder::new()
            .name("port.mtl.shared_event_listener".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                sem_c.release_with_context(
                    1,
                    crate::wait_trace::SignalContext::swapchain_latency(sc_id, 1234),
                );
            })
            .unwrap();
        assert_eq!(
            sem.wait_single_fast(Some(Duration::from_secs(2))),
            crate::handles::WaitResult::Object(0)
        );
        th.join().unwrap();
        let t1 = now_ns();
        let dt_ns = t1.saturating_sub(t0);

        let an = crate::wait_trace::analyze_frame_waits(500, prod_tid, t0, t1).expect("analysis");
        let s = FrameSnapshot::default();
        let pso = PsoStatsDelta::default();
        let cls = classify_frame_hitch(dt_ns, 50_000, false, &s, &pso, Some(&an));
        assert_eq!(cls.cause, "SWAPCHAIN_LATENCY_WAIT");

        // Also test ConditionVariable direct wake -> WAIT_DEPENDENCY.
        let mut srw_word: usize = 0;
        let mut cv_word: usize = 0;
        unsafe {
            crate::sync::InitializeSRWLock((&mut srw_word as *mut usize).cast());
            crate::sync::InitializeConditionVariable((&mut cv_word as *mut usize).cast());
        }
        let srw_addr = &mut srw_word as *mut usize as usize;
        let cv_addr = &mut cv_word as *mut usize as usize;
        let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ready_c = std::sync::Arc::clone(&ready);
        let t2 = now_ns();
        let th2 = std::thread::Builder::new()
            .name("worker-cv-producer".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(15));
                unsafe {
                    crate::sync::AcquireSRWLockExclusive(srw_addr as *mut std::ffi::c_void);
                    ready_c.store(true, Ordering::Release);
                    crate::sync::WakeConditionVariable(cv_addr as *mut std::ffi::c_void);
                    crate::sync::ReleaseSRWLockExclusive(srw_addr as *mut std::ffi::c_void);
                }
            })
            .unwrap();
        unsafe {
            crate::sync::AcquireSRWLockExclusive(srw_addr as *mut std::ffi::c_void);
            while !ready.load(Ordering::Acquire) {
                assert_eq!(
                    crate::sync::SleepConditionVariableSRW(
                        cv_addr as *mut std::ffi::c_void,
                        srw_addr as *mut std::ffi::c_void,
                        2000,
                        0,
                    ),
                    crate::types::TRUE
                );
            }
            crate::sync::ReleaseSRWLockExclusive(srw_addr as *mut std::ffi::c_void);
        }
        th2.join().unwrap();
        let t3 = now_ns();
        let an2 = crate::wait_trace::analyze_frame_waits(501, prod_tid, t2, t3).expect("cv analysis");
        assert!(!an2.chains.is_empty());
        assert_eq!(an2.chains[0].hops[0].obj_kind, crate::wait_trace::WaitObjKind::CondVar);
        assert!(an2.chains[0].hops[0].waker.is_some());
        let cls2 = classify_frame_hitch(t3.saturating_sub(t2), 50_000, false, &s, &pso, Some(&an2));
        assert_eq!(cls2.cause, "WAIT_DEPENDENCY");

        crate::wait_trace::reset_for_test();
        crate::wait_trace::set_enabled(prev);
    }

    #[test]
    fn fast_frames_stay_silent_and_spike_triggers_report() {
        let before = stats();
        let start = now_ns().saturating_sub(60 * 16_000_000 + 65_000_000);
        // Establish a steady 16 ms baseline independent of preceding swapchain tests.
        for f in 1..=60 {
            on_present_inner(f, 500_000, false, start + u64::from(f) * 16_000_000);
        }
        assert_eq!(stats().frame_hitches, before.frame_hitches);
        record_pso("CS", "test_spike_cs", 55_000_000);
        on_present_inner(61, 1_000_000, false, start + 60 * 16_000_000 + 65_000_000);
        let after = stats();
        assert!(after.op_hitches > before.op_hitches);
        assert!(after.frame_hitches > before.frame_hitches);
    }

    #[test]
    fn watchdog_heartbeats_and_stage_details_update_state() {
        start_watchdog();
        let s0 = watchdog_state();
        assert!(s0.launch_ns > 0);
        assert!(s0.last_heartbeat_ns > 0);

        heartbeat_stage(HeartbeatKind::LoaderDllInit, "DllMain(test.dll)");
        let s1 = watchdog_state();
        assert_eq!(s1.last_heartbeat_kind, HeartbeatKind::LoaderDllInit);
        assert_eq!(s1.last_stage_detail, "DllMain(test.dll)");
        assert!(s1.last_heartbeat_seq > s0.last_heartbeat_seq);

        heartbeat(HeartbeatKind::MessagePump);
        let s2 = watchdog_state();
        assert_eq!(s2.last_heartbeat_kind, HeartbeatKind::MessagePump);
        assert!(s2.last_heartbeat_seq > s1.last_heartbeat_seq);
    }
}
