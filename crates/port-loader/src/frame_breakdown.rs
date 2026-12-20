//! Unified generic per-frame performance breakdown profiler
//! (`--frame-breakdown <PATH>` / `PORT_FRAME_BREAKDOWN`, optional
//! `--frame-breakdown-range <START>..<END>` / `PORT_FRAME_BREAKDOWN_RANGE`).
//!
//! Captures a single self-contained JSON report plus a human-readable `.summary.txt`
//! (and log summary) across a frame window covering:
//! 1. **Present pacing**: `dt_ms`, `present_ms`, non-Present CPU time, `gpu_busy_ms`,
//!    `sync` intervals, percentiles (`p50`/`p95`/`p99`), jitter, and hitch counts.
//! 2. **Guest & runtime CPU time per thread**: grouped into generic roles (`main`,
//!    `render`, `submit`, `jobs`, `io`, `audio`, `other`) plus per-thread user/kernel
//!    CPU times from Mach `THREAD_BASIC_INFO` and host `d3d12-metal-cs` encode/flush stats.
//! 3. **JIT/AOT miss & compile stalls**: per-frame `aot_misses`, `jit_compiles`,
//!    `jit_compile_ms`, `aot_kills`, interpreter fallback steps, and AOT hit ratio.
//! 4. **Bridge call counts**: `jit_host_xfer` (slow vs `xfer_plain`), `call_va8`
//!    host→guest entries, and D3D12 `ExecuteCommandLists` / Metal CB counts.
//! 5. **GPU command-buffer time per pass**: structured `MTL4CounterHeap` intervals from
//!    `d3d12_metal::metal::passtiming` (by encoder kind, top passes, top shaders/MetalFX,
//!    barrier idle, and submission latencies).

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[cfg(any(target_os = "macos", target_os = "ios"))]
use d3d12_metal::metal::passtiming::{
    ContributorKey, PassContributorSummary, PassTimingSnapshot, SubmitTimelineRecord,
};
#[cfg(any(target_os = "macos", target_os = "ios"))]
use d3d12_metal::metal::pipeline::lifecycle::{
    CacheOutcomeKind, PipelineBuildReason, PipelineLifecycleEvent, PipelineLifecycleSnapshot,
};
use x86_runtime::pc_sample::PcSampleWindowSnapshot;

/// Inclusive-start, optional exclusive-end (or inclusive via `..=`) 1-based frame window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRange {
    pub start: u32,
    /// Exclusive upper bound (`None` = until process exit).
    pub end_exclusive: Option<u32>,
}

impl Default for FrameRange {
    fn default() -> Self {
        Self { start: 1, end_exclusive: None }
    }
}

impl FrameRange {
    /// Parse `"100..400"` (`[100, 400)`), `"100..=400"` (`[100, 400]`),
    /// `"1500.."` (`[1500, ∞)`), or `"..300"` (`[1, 300)`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        if s.is_empty() {
            return Ok(Self::default());
        }
        let (left, right, inclusive) = if let Some((a, b)) = s.split_once("..=") {
            (a.trim(), b.trim(), true)
        } else if let Some((a, b)) = s.split_once("..") {
            (a.trim(), b.trim(), false)
        } else {
            return Err(format!(
                "invalid frame breakdown range {raw:?} (expected START..END, START..=END, START.., or ..END)"
            ));
        };
        let start = if left.is_empty() {
            1u32
        } else {
            let v: u32 = left
                .parse()
                .map_err(|_| format!("invalid range start {left:?} in {raw:?}"))?;
            if v == 0 {
                return Err(format!("frame range start must be >= 1, got {raw:?}"));
            }
            v
        };
        let end_exclusive = if right.is_empty() {
            if inclusive {
                return Err(format!("inclusive range {raw:?} requires an end frame"));
            }
            None
        } else {
            let v: u32 = right
                .parse()
                .map_err(|_| format!("invalid range end {right:?} in {raw:?}"))?;
            let excl = if inclusive {
                v.checked_add(1)
                    .ok_or_else(|| format!("frame range end overflow in {raw:?}"))?
            } else {
                v
            };
            if excl <= start {
                return Err(format!(
                    "frame range end must be > start ({start}), got {raw:?}"
                ));
            }
            Some(excl)
        };
        Ok(Self { start, end_exclusive })
    }

    #[inline]
    pub fn contains(&self, frame: u32) -> bool {
        frame >= self.start && self.end_exclusive.is_none_or(|end| frame < end)
    }

    #[inline]
    pub fn is_last_frame(&self, frame: u32) -> bool {
        self.end_exclusive.is_some_and(|end| frame + 1 == end)
    }
}

/// Generic engine-agnostic thread role categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThreadRole {
    Main,
    Render,
    Submit,
    Jobs,
    Io,
    Audio,
    Other,
}

impl ThreadRole {
    pub const ALL: [ThreadRole; 7] = [
        Self::Main,
        Self::Render,
        Self::Submit,
        Self::Jobs,
        Self::Io,
        Self::Audio,
        Self::Other,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Render => "render",
            Self::Submit => "submit",
            Self::Jobs => "jobs",
            Self::Io => "io",
            Self::Audio => "audio",
            Self::Other => "other",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Main => 0,
            Self::Render => 1,
            Self::Submit => 2,
            Self::Jobs => 3,
            Self::Io => 4,
            Self::Audio => 5,
            Self::Other => 6,
        }
    }
}

/// Generic thread-role classifier using OS thread metadata and observed graphics activity
/// (zero game-specific identifiers).
pub fn classify_thread_role(
    tid: u32,
    name: &str,
    start_address: usize,
    sibling_count: usize,
    initial_tid: u32,
    present_tid: u32,
    submit_tid: u32,
    is_host_cs: bool,
) -> ThreadRole {
    if is_host_cs {
        return ThreadRole::Submit;
    }
    let lower = name.to_ascii_lowercase();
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

/// Synthetic TID assigned to the host `d3d12-metal-cs` command-stream encoding thread.
const HOST_CS_TID: u32 = u32::MAX;

#[derive(Clone, Copy, Default)]
struct ThreadCpuSample {
    kernel_100ns: u64,
    user_100ns: u64,
}

#[derive(Clone, Default)]
struct ThreadAccum {
    tid: u32,
    name: String,
    role: Option<ThreadRole>,
    user_100ns: u64,
    kernel_100ns: u64,
}

#[derive(Clone, Debug, Default)]
struct FrameRecord {
    frame: u32,
    elapsed_ms: f64,
    host_start_ts_ns: u64,
    host_end_ts_ns: u64,
    dt_ms: f64,
    present_ms: f64,
    cpu_non_present_ms: f64,
    sync: u32,
    captured: bool,
    gpu_busy_ms: f64,
    cs_encode_ms: f64,
    cs_flush_wait_ms: f64,
    role_cpu_ms: [f64; 7],
    aot_misses: u64,
    jit_compiles: u64,
    jit_compile_ms: f64,
    aot_kills: u64,
    interp_fast_steps: u64,
    interp_generic_steps: u64,
    aot_insns: u64,
    runtime_jit_insns: u64,
    slow_bridge_calls: u64,
    plain_bridge_calls: u64,
    host_to_guest_calls: u64,
    d3d12_ecl_calls: u64,
    d3d12_submit_cbs: u64,
    lse2_traps: u64,
    lse2_patched: u64,
    lse2_repeat: u64,
    fg_generated: u64,
    fg_skipped_reset: u64,
    fg_skipped_no_guide: u64,
    fg_skipped_size: u64,
}

#[derive(Clone, Debug, Default)]
struct FrameGenSummary {
    enabled: bool,
    backend: &'static str,
    target_multiplier: u32,
    generated_frames: u64,
    displayed_frames: u64,
    displayed_fps: f64,
    effective_multiplier: f64,
    skipped_reset: u64,
    skipped_no_guide: u64,
    skipped_size_mismatch: u64,
}

struct PrevSnapshot {
    ts_ns: u64,
    gpu_busy_ns: Option<u64>,
    cs_encode_ns: u64,
    cs_flush_ns: u64,
    ecl_calls: u64,
    submit_cbs: u64,
    lse2_total: u64,
    lse2_patched: u64,
    fg_generated: u64,
    fg_skipped_reset: u64,
    fg_skipped_no_guide: u64,
    fg_skipped_size: u64,
    jit: x86_runtime::emu::FrameJitSnapshot,
    aot_kills: u64,
    bridge: x86_runtime::emu::BridgeCallCounters,
    threads: HashMap<u32, ThreadCpuSample>,
}

struct BreakdownState {
    path: PathBuf,
    range: FrameRange,
    pc_sample_hz: u64,
    exe: String,
    game_dir: String,
    manifest: String,
    first_ts_ns: Option<u64>,
    prev: Option<PrevSnapshot>,
    window_started: bool,
    finalizing: bool,
    written: bool,
    present_tid: u32,
    submit_tid: u32,
    frames: Vec<FrameRecord>,
    thread_accums: HashMap<u32, ThreadAccum>,
    /// Maps Darwin `pthread_threadid_np` -> `(guest_tid_or_HOST_CS_TID, name, role)` for
    /// classifying cross-crate pipeline lifecycle callers (`critical` vs `worker`).
    host_tid_map: HashMap<u64, (u32, String, ThreadRole)>,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    gpu_passes: Option<PassTimingSnapshot>,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pipeline_lifecycle: Option<PipelineLifecycleSnapshot>,
    cpu_profile: Option<PcSampleWindowSnapshot>,
}

static STATE: Mutex<Option<BreakdownState>> = Mutex::new(None);
/// Serializes disk writes so watchdog termination never truncates an in-flight finalizer write.
/// Always acquired BEFORE `STATE`.
static WRITE_LOCK: Mutex<()> = Mutex::new(());
static FINALIZER: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

fn try_lock_bounded<T>(
    m: &Mutex<T>,
    timeout: std::time::Duration,
) -> Option<std::sync::MutexGuard<'_, T>> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match m.try_lock() {
            Ok(g) => return Some(g),
            Err(std::sync::TryLockError::Poisoned(p)) => return Some(p.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                if std::time::Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }
}

/// Configure the unified per-frame breakdown profiler and install its Present & exit hooks.
pub fn configure(
    path: PathBuf,
    range: FrameRange,
    pc_sample_hz: u64,
    exe: String,
    game_dir: String,
    manifest: Option<String>,
) {
    if let Some(handle) = FINALIZER.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = handle.join();
    }
    let effective_pc_hz = if pc_sample_hz > 0 {
        pc_sample_hz
    } else {
        x86_runtime::pc_sample::env_rate_hz()
    };
    {
        let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
        *g = Some(BreakdownState {
            path: path.clone(),
            range,
            pc_sample_hz: effective_pc_hz,
            exe,
            game_dir,
            manifest: manifest.unwrap_or_default(),
            first_ts_ns: None,
            prev: None,
            window_started: false,
            finalizing: false,
            written: false,
            present_tid: 0,
            submit_tid: 0,
            frames: Vec::with_capacity(512),
            thread_accums: HashMap::new(),
            host_tid_map: HashMap::new(),
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            gpu_passes: None,
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            pipeline_lifecycle: None,
            cpu_profile: None,
        });
    }
    let win_start = range.start.max(2) as u64;
    let win_end = range.end_exclusive.map(|e| e as u64);
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        d3d12_metal::metal::queue::enable_perf_meter();
        d3d12_metal::metal::passtiming::enable_programmatic();
        // Frame 1 establishes the initial `prev` baseline when `range.start == 1`, so the
        // first recorded `FrameRecord` is `range.start.max(2)`.
        d3d12_metal::metal::passtiming::configure_window(win_start, win_end);
        d3d12_metal::metal::pipeline::lifecycle::enable_programmatic();
        d3d12_metal::metal::pipeline::lifecycle::configure_window(win_start, win_end);
    }
    if effective_pc_hz > 0 {
        x86_runtime::pc_sample::enable_detail_programmatic();
        x86_runtime::pc_sample::configure_window(win_start, win_end);
        if pc_sample_hz > 0 {
            x86_runtime::pc_sample::start_programmatic(pc_sample_hz);
        }
    }
    x86_runtime::emu::enable_translated_accounting();
    x86_runtime::emu::enable_bridge_counters();
    win32_rt::thread::enable_retired_thread_samples();
    let _ = win32_rt::thread::take_retired_thread_samples();
    win32_rt::present::register_present_hook(on_present_hook);
    win32_rt::process::register_exit_hook(write_on_exit);
    log::info!(
        target: "perf",
        "frame_breakdown: enabled -> {} (range {}..{}, pc_hz={})",
        path.display(),
        range.start,
        range
            .end_exclusive
            .map(|e| e.to_string())
            .unwrap_or_default(),
        effective_pc_hz,
    );
}

/// Update target metadata after manifest/PE canonicalization.
pub fn update_target(exe: String, game_dir: String, manifest: Option<String>) {
    if let Ok(mut g) = STATE.lock() {
        if let Some(st) = g.as_mut() {
            st.exe = exe;
            st.game_dir = game_dir;
            if let Some(m) = manifest {
                st.manifest = m;
            }
        }
    }
}

fn merge_thread_samples(
    live: Vec<(u32, String, usize, bool, ThreadCpuSample)>,
    retired: Vec<win32_rt::thread::RetiredThreadCpuSample>,
) -> (
    HashMap<u32, ThreadCpuSample>,
    Vec<(u32, String, usize, bool, ThreadCpuSample)>,
) {
    let mut map = HashMap::with_capacity(live.len());
    let mut meta = Vec::with_capacity(live.len() + retired.len());
    let mut live_idx: HashMap<u32, usize> = HashMap::with_capacity(live.len());
    for entry in live {
        let (tid, _, _, _, sample) = entry;
        live_idx.insert(tid, meta.len());
        map.insert(tid, sample);
        meta.push(entry);
    }
    for r in retired {
        if r.tid == 0 {
            continue;
        }
        let sample = ThreadCpuSample {
            kernel_100ns: r.kernel_100ns,
            user_100ns: r.user_100ns,
        };
        if let Some(&idx) = live_idx.get(&r.tid) {
            // Thread was still in `all_threads()` while exiting: keep the monotonic max
            // in BOTH `meta` and `map` so if it is still briefly visible on the next frame,
            // its delta is 0 rather than double-counting its whole lifetime.
            let entry = &mut meta[idx];
            if entry.1.is_empty() && !r.name.is_empty() {
                entry.1 = r.name;
            }
            if entry.2 == 0 && r.start_address != 0 {
                entry.2 = r.start_address;
            }
            entry.4.kernel_100ns = entry.4.kernel_100ns.max(sample.kernel_100ns);
            entry.4.user_100ns = entry.4.user_100ns.max(sample.user_100ns);
            map.insert(r.tid, entry.4);
        } else {
            // Thread already left `THREADS`: include its terminal sample in `meta` for this
            // frame's delta (subtracting any previous snapshot) and omit it from `map`.
            meta.push((r.tid, r.name, r.start_address, false, sample));
        }
    }
    (map, meta)
}

fn capture_thread_snapshot(
    cs_mach_port: u32,
) -> (
    HashMap<u32, ThreadCpuSample>,
    Vec<(u32, String, usize, bool, ThreadCpuSample)>,
    HashMap<u32, u64>,
) {
    // Enumerate live threads BEFORE draining retired samples (paired with
    // `finish_current_thread` pushing retired samples BEFORE removing from `THREADS`)
    // so an exiting thread can never slip between snapshots.
    let live = win32_rt::thread::all_threads();
    let mut live_meta = Vec::with_capacity(live.len() + 1);
    let mut host_tids = HashMap::with_capacity(live.len() + 1);
    for t in live {
        let tid = t.tid.load(std::sync::atomic::Ordering::Relaxed) as u32;
        if tid == 0 {
            continue;
        }
        let htid = t.host_tid.load(std::sync::atomic::Ordering::Acquire);
        if htid != 0 {
            host_tids.insert(tid, htid);
        }
        let (_, _, k, u) = t.times_100ns();
        let name = t.name.lock().map(|g| g.clone()).unwrap_or_default();
        let start_addr = t.start_address.load(std::sync::atomic::Ordering::Relaxed);
        let sample = ThreadCpuSample { kernel_100ns: k, user_100ns: u };
        live_meta.push((tid, name, start_addr, false, sample));
    }
    let cs_htid = win32_rt::d3d12::cs::host_tid();
    if cs_htid != 0 {
        host_tids.insert(HOST_CS_TID, cs_htid);
    }
    if cs_mach_port != 0 {
        if let Some((k, u)) = win32_rt::thread::mach_thread_cpu_100ns(cs_mach_port) {
            let sample = ThreadCpuSample { kernel_100ns: k, user_100ns: u };
            live_meta.push((
                HOST_CS_TID,
                "d3d12-metal-cs".to_string(),
                0,
                true,
                sample,
            ));
        }
    }
    let retired = win32_rt::thread::take_retired_thread_samples();
    let (map, meta) = merge_thread_samples(live_meta, retired);
    (map, meta, host_tids)
}

fn take_baseline(
    now_ns: u64,
) -> (
    PrevSnapshot,
    Vec<(u32, String, usize, bool, ThreadCpuSample)>,
    HashMap<u32, u64>,
    u32,
) {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let (gpu_busy_ns, fg_snap) = (
        d3d12_metal::metal::queue::perf_meter_total_busy_ns(),
        d3d12_metal::metal::framegen::stats(),
    );
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let (fg_generated, fg_skipped_reset, fg_skipped_no_guide, fg_skipped_size) = (
        fg_snap.generated_frames,
        fg_snap.skipped_reset,
        fg_snap.skipped_no_guide,
        fg_snap.skipped_size_mismatch,
    );
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let (gpu_busy_ns, fg_generated, fg_skipped_reset, fg_skipped_no_guide, fg_skipped_size) =
        (None, 0u64, 0u64, 0u64, 0u64);

    let (cs_encode_ns, cs_flush_ns, _cs_jobs, cs_mach_port) =
        win32_rt::d3d12::cs::cumulative_stats();
    let (ecl_calls, _ecl_lists, submit_cbs, submit_tid) =
        win32_rt::d3d12::queue::submit_counters();
    let (lse2_total, lse2_patched) = crate::signals::lse2_unaligned_trap_counts();
    let jit = x86_runtime::emu::frame_jit_snapshot();
    let aot_kills = x86_runtime::emu::tier_stats().aot_kills;
    let bridge = x86_runtime::emu::bridge_call_counters();
    let (threads, thread_meta, host_tids) = capture_thread_snapshot(cs_mach_port);

    (
        PrevSnapshot {
            ts_ns: now_ns,
            gpu_busy_ns,
            cs_encode_ns,
            cs_flush_ns,
            ecl_calls,
            submit_cbs,
            lse2_total,
            lse2_patched,
            fg_generated,
            fg_skipped_reset,
            fg_skipped_no_guide,
            fg_skipped_size,
            jit,
            aot_kills,
            bridge,
            threads,
        },
        thread_meta,
        host_tids,
        submit_tid,
    )
}

fn on_present_hook(_hwnd: usize, frame: u32) {
    let (now_ns, present_ns, sync, present_tid) = win32_rt::present::last_present_meta();
    let captured = win32_rt::present::last_present_captured();
    let mut finalize_end: Option<u64> = None;
    {
        let Ok(mut guard) = STATE.lock() else { return };
        let Some(st) = guard.as_mut() else { return };
        if st.written || st.finalizing {
            return;
        }
        if st.first_ts_ns.is_none() {
            st.first_ts_ns = Some(now_ns);
        }
        if present_tid != 0 {
            st.present_tid = present_tid;
        }

        // Before the configured window: keep a fresh baseline right before `range.start`.
        if frame < st.range.start {
            if frame + 1 == st.range.start {
                let (snap, _meta, _host_tids, submit_tid) = take_baseline(now_ns);
                if submit_tid != 0 {
                    st.submit_tid = submit_tid;
                }
                st.prev = Some(snap);
                st.window_started = true;
            }
            return;
        }

        if !st.range.contains(frame) {
            return;
        }

        if !st.window_started {
            st.window_started = true;
        }

        let (cur, thread_meta, host_tids, submit_tid) = take_baseline(now_ns);
        if submit_tid != 0 {
            st.submit_tid = submit_tid;
        }

        let initial_tid = win32_rt::thread::initial_tid();
        let mut start_counts: HashMap<usize, usize> = HashMap::new();
        for &(_, _, start_addr, is_host_cs, _) in &thread_meta {
            if !is_host_cs && start_addr != 0 {
                *start_counts.entry(start_addr).or_insert(0) += 1;
            }
        }

        let mut role_cpu_100ns = [0u64; 7];
        if let Some(prev) = st.prev.as_ref() {
            let dt_ns = now_ns.saturating_sub(prev.ts_ns);
            let dt_ms = dt_ns as f64 / 1e6;
            let present_ms = present_ns as f64 / 1e6;
            let cpu_non_present_ms = (dt_ms - present_ms).max(0.0);
            let gpu_busy_ms = match (cur.gpu_busy_ns, prev.gpu_busy_ns) {
                (Some(c), Some(p)) => c.saturating_sub(p) as f64 / 1e6,
                _ => 0.0,
            };
            let cs_encode_ms = cur.cs_encode_ns.saturating_sub(prev.cs_encode_ns) as f64 / 1e6;
            let cs_flush_wait_ms = cur.cs_flush_ns.saturating_sub(prev.cs_flush_ns) as f64 / 1e6;

            for (tid, name, start_addr, is_host_cs, sample) in thread_meta {
                let p_sample = prev.threads.get(&tid).copied().unwrap_or_default();
                let dk = sample.kernel_100ns.saturating_sub(p_sample.kernel_100ns);
                let du = sample.user_100ns.saturating_sub(p_sample.user_100ns);
                let sib = start_counts.get(&start_addr).copied().unwrap_or(0);
                let role = classify_thread_role(
                    tid,
                    &name,
                    start_addr,
                    sib,
                    initial_tid,
                    st.present_tid,
                    st.submit_tid,
                    is_host_cs,
                );
                if let Some(&htid) = host_tids.get(&tid) {
                    st.host_tid_map.insert(htid, (tid, name.clone(), role));
                }
                role_cpu_100ns[role.index()] =
                    role_cpu_100ns[role.index()].saturating_add(dk + du);
                let acc = st.thread_accums.entry(tid).or_insert_with(|| ThreadAccum {
                    tid,
                    name: name.clone(),
                    role: Some(role),
                    user_100ns: 0,
                    kernel_100ns: 0,
                });
                if acc.name.is_empty() && !name.is_empty() {
                    acc.name = name;
                }
                acc.role = Some(role);
                acc.user_100ns = acc.user_100ns.saturating_add(du);
                acc.kernel_100ns = acc.kernel_100ns.saturating_add(dk);
            }

            let mut role_cpu_ms = [0.0f64; 7];
            for i in 0..7 {
                role_cpu_ms[i] = role_cpu_100ns[i] as f64 / 10_000.0;
            }

            let lse2_traps = cur.lse2_total.saturating_sub(prev.lse2_total);
            let lse2_patched = cur.lse2_patched.saturating_sub(prev.lse2_patched);
            let lse2_repeat = lse2_traps.saturating_sub(lse2_patched);
            let elapsed_ms = now_ns.saturating_sub(st.first_ts_ns.unwrap_or(now_ns)) as f64 / 1e6;
            st.frames.push(FrameRecord {
                frame,
                elapsed_ms,
                host_start_ts_ns: prev.ts_ns,
                host_end_ts_ns: now_ns,
                dt_ms,
                present_ms,
                cpu_non_present_ms,
                sync,
                captured,
                gpu_busy_ms,
                cs_encode_ms,
                cs_flush_wait_ms,
                role_cpu_ms,
                aot_misses: cur.jit.aot_misses.saturating_sub(prev.jit.aot_misses),
                jit_compiles: cur
                    .jit
                    .runtime_jit_compiles
                    .saturating_sub(prev.jit.runtime_jit_compiles),
                jit_compile_ms: cur
                    .jit
                    .jit_compile_ns
                    .saturating_sub(prev.jit.jit_compile_ns) as f64
                    / 1e6,
                aot_kills: cur.aot_kills.saturating_sub(prev.aot_kills),
                interp_fast_steps: cur
                    .jit
                    .interp_fast_steps
                    .saturating_sub(prev.jit.interp_fast_steps),
                interp_generic_steps: cur
                    .jit
                    .interp_generic_steps
                    .saturating_sub(prev.jit.interp_generic_steps),
                aot_insns: cur.jit.aot_insns.saturating_sub(prev.jit.aot_insns),
                runtime_jit_insns: cur
                    .jit
                    .runtime_jit_insns
                    .saturating_sub(prev.jit.runtime_jit_insns),
                slow_bridge_calls: cur
                    .bridge
                    .slow_xfer_total
                    .saturating_sub(prev.bridge.slow_xfer_total),
                plain_bridge_calls: cur
                    .bridge
                    .plain_xfer_total
                    .saturating_sub(prev.bridge.plain_xfer_total),
                host_to_guest_calls: cur
                    .bridge
                    .host_to_guest_total
                    .saturating_sub(prev.bridge.host_to_guest_total),
                d3d12_ecl_calls: cur.ecl_calls.saturating_sub(prev.ecl_calls),
                d3d12_submit_cbs: cur.submit_cbs.saturating_sub(prev.submit_cbs),
                lse2_traps,
                lse2_patched,
                lse2_repeat,
                fg_generated: cur.fg_generated.saturating_sub(prev.fg_generated),
                fg_skipped_reset: cur.fg_skipped_reset.saturating_sub(prev.fg_skipped_reset),
                fg_skipped_no_guide: cur.fg_skipped_no_guide.saturating_sub(prev.fg_skipped_no_guide),
                fg_skipped_size: cur.fg_skipped_size.saturating_sub(prev.fg_skipped_size),
            });
        }

        st.prev = Some(cur);

        if st.range.is_last_frame(frame) {
            st.finalizing = true;
            let end_excl = (frame as u64).saturating_add(1);
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            {
                d3d12_metal::metal::passtiming::close_window(end_excl);
                d3d12_metal::metal::pipeline::lifecycle::close_window(end_excl);
            }
            if st.pc_sample_hz > 0 {
                x86_runtime::pc_sample::close_window(end_excl);
            }
            finalize_end = Some(end_excl);
        }
    }

    if let Some(end_excl) = finalize_end {
        spawn_finalizer(end_excl);
    }
}

fn spawn_finalizer(end_exclusive: u64) {
    let mut fin = FINALIZER.lock().unwrap_or_else(|e| e.into_inner());
    if fin.is_some() {
        return;
    }
    let builder = std::thread::Builder::new().name("frame-breakdown-finalize".into());
    match builder.spawn(move || {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            d3d12_metal::metal::passtiming::close_window(end_exclusive);
            let _ = d3d12_metal::metal::passtiming::wait_window_resolved(
                std::time::Duration::from_secs(2),
            );
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let _ = end_exclusive;
        write_report_now(false);
    }) {
        Ok(h) => *fin = Some(h),
        Err(_) => {
            drop(fin);
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            {
                d3d12_metal::metal::passtiming::close_window(end_exclusive);
                let _ = d3d12_metal::metal::passtiming::wait_window_resolved(
                    std::time::Duration::from_secs(2),
                );
            }
            write_report_now(false);
        }
    }
}

/// Process exit hook: distinguishes provisional crash-report flushes (where an
/// unhandled-exception filter may still resume execution) from terminal exits.
pub fn write_on_exit() {
    write_on_exit_inner(win32_rt::process::is_terminal_exit());
}

fn write_on_exit_inner(terminal: bool) {
    if !terminal {
        write_provisional_snapshot();
        return;
    }
    if let Some(handle) = FINALIZER.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = handle.join();
    }
    let close_end = {
        let g = STATE.lock().unwrap_or_else(|e| e.into_inner());
        match g.as_ref() {
            Some(st) if !st.written => Some(
                st.frames
                    .last()
                    .map_or(0, |f| (f.frame as u64).saturating_add(1)),
            ),
            _ => None,
        }
    };
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(end_excl) = close_end {
        d3d12_metal::metal::passtiming::close_window(end_excl);
        d3d12_metal::metal::pipeline::lifecycle::close_window(end_excl);
        if end_excl > 0 {
            let _ = d3d12_metal::metal::passtiming::wait_window_resolved(
                std::time::Duration::from_secs(2),
            );
        }
    }
    if let Some(end_excl) = close_end {
        x86_runtime::pc_sample::close_window(end_excl);
    }
    write_report_now(false);
}

/// Write a best-effort breakdown snapshot on a provisional `crash::report()` hook
/// without marking the capture finalized or closing the GPU pass-timing window, so
/// resumed execution after a handled exception keeps recording the full window.
fn write_provisional_snapshot() {
    let Some(_write_guard) = try_lock_bounded(&WRITE_LOCK, std::time::Duration::from_millis(50))
    else {
        return;
    };
    let Some(guard) = try_lock_bounded(&STATE, std::time::Duration::from_millis(50)) else {
        return;
    };
    let Some(st) = guard.as_ref() else { return };
    if st.written {
        return;
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let gpu_override = if st.gpu_passes.is_none() && !st.frames.is_empty() {
        let n = st.frames.len().max(1) as u64;
        d3d12_metal::metal::passtiming::try_peek_window_snapshot(n)
    } else {
        None
    };
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let gpu_override: Option<()> = None;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let pipe_override = if st.pipeline_lifecycle.is_none() {
        d3d12_metal::metal::pipeline::lifecycle::try_peek_window_snapshot()
    } else {
        None
    };
    let cpu_override = if st.cpu_profile.is_none() && st.pc_sample_hz > 0 {
        x86_runtime::pc_sample::try_peek_window_snapshot()
    } else {
        None
    };

    let mut report = build_report(st, pipe_override.as_ref(), cpu_override.as_ref());
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(gp) = gpu_override {
        report.gpu_passes = Some(gp);
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = gpu_override;

    let json = render_json(&report);
    let summary = render_summary(&report);
    let path = st.path.clone();
    drop(guard);

    write_report_files(&path, &json, &summary);
}

/// Watchdog-safe flush invoked right before `libc::_exit` on timeout.
///
/// Uses bounded locks and a short GPU-drain timeout so `--frame-breakdown` with
/// `--timeout-secs` (including the default open-ended window) emits its JSON and
/// `.summary.txt` files before exit without risking a watchdog hang.
pub fn flush_for_watchdog() {
    let close_end = {
        let Some(g) = try_lock_bounded(&STATE, std::time::Duration::from_millis(50)) else {
            return;
        };
        match g.as_ref() {
            None => return,
            Some(st) if st.written => {
                drop(g);
                // If the background finalizer already marked `written` and is still writing
                // files to disk under `WRITE_LOCK`, wait briefly so `_exit` does not truncate.
                let _ = try_lock_bounded(&WRITE_LOCK, std::time::Duration::from_millis(200));
                return;
            }
            Some(st) => st
                .frames
                .last()
                .map_or(0, |f| (f.frame as u64).saturating_add(1)),
        }
    };

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        d3d12_metal::metal::passtiming::try_close_window(close_end);
        d3d12_metal::metal::pipeline::lifecycle::try_close_window(close_end);
        if close_end > 0 {
            let _ = d3d12_metal::metal::passtiming::wait_window_resolved(
                std::time::Duration::from_millis(200),
            );
        }
    }
    x86_runtime::pc_sample::close_window(close_end);

    write_report_now(true);
}

fn write_report_now(watchdog: bool) {
    let _write_guard = if watchdog {
        match try_lock_bounded(&WRITE_LOCK, std::time::Duration::from_millis(200)) {
            Some(g) => g,
            None => return,
        }
    } else {
        WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    };

    let mut guard = if watchdog {
        match try_lock_bounded(&STATE, std::time::Duration::from_millis(50)) {
            Some(g) => g,
            None => return,
        }
    } else {
        STATE.lock().unwrap_or_else(|e| e.into_inner())
    };
    let Some(st) = guard.as_mut() else { return };
    if st.written {
        return;
    }
    st.written = true;
    st.finalizing = true;

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if st.gpu_passes.is_none() && !st.frames.is_empty() {
        let n = st.frames.len().max(1) as u64;
        st.gpu_passes = if watchdog {
            d3d12_metal::metal::passtiming::try_take_window_snapshot(n)
        } else {
            d3d12_metal::metal::passtiming::take_window_snapshot(n)
        };
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if st.pipeline_lifecycle.is_none() {
        st.pipeline_lifecycle = if watchdog {
            d3d12_metal::metal::pipeline::lifecycle::try_peek_window_snapshot()
        } else {
            d3d12_metal::metal::pipeline::lifecycle::take_window_snapshot()
        };
    }
    if st.cpu_profile.is_none() && st.pc_sample_hz > 0 {
        st.cpu_profile = if watchdog {
            x86_runtime::pc_sample::try_peek_window_snapshot()
        } else {
            x86_runtime::pc_sample::take_window_snapshot()
        };
    }

    let report = build_report(st, None, None);
    let json = render_json(&report);
    let summary = render_summary(&report);
    let path = st.path.clone();
    drop(guard);

    write_report_files(&path, &json, &summary);
}

fn write_report_files(path: &Path, json: &str, summary: &str) {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::write(path, json) {
        Ok(()) => log::info!(target: "perf", "frame_breakdown: wrote {}", path.display()),
        Err(e) => log::warn!(
            target: "perf",
            "frame_breakdown: failed to write {}: {e}",
            path.display()
        ),
    }

    let summary_path = summary_path_for(path);
    if let Err(e) = std::fs::write(&summary_path, summary) {
        log::warn!(
            target: "perf",
            "frame_breakdown: failed to write {}: {e}",
            summary_path.display()
        );
    } else {
        log::info!(
            target: "perf",
            "frame_breakdown: wrote {}",
            summary_path.display()
        );
    }
    for line in summary.lines() {
        log::info!(target: "perf", "{line}");
    }
}

fn summary_path_for(json_path: &Path) -> PathBuf {
    let mut s = json_path.as_os_str().to_os_string();
    if json_path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        let mut p = json_path.to_path_buf();
        p.set_extension("summary.txt");
        return p;
    }
    s.push(".summary.txt");
    PathBuf::from(s)
}

#[derive(Clone, Debug, Default)]
struct DistStats {
    mean: f64,
    p50: f64,
    p95: f64,
    p99: f64,
    min: f64,
    max: f64,
}

fn compute_dist(vals: &[f64]) -> DistStats {
    if vals.is_empty() {
        return DistStats::default();
    }
    let mut s: Vec<f64> = vals.iter().copied().filter(|v| v.is_finite()).collect();
    if s.is_empty() {
        return DistStats::default();
    }
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    let mean = s.iter().sum::<f64>() / n as f64;
    let pct = |p: f64| -> f64 {
        let idx = ((p * (n.saturating_sub(1)) as f64).round() as usize).min(n - 1);
        s[idx]
    };
    DistStats {
        mean,
        p50: pct(0.50),
        p95: pct(0.95),
        p99: pct(0.99),
        min: s[0],
        max: s[n - 1],
    }
}

#[derive(Clone, Debug)]
struct RoleSummary {
    role: &'static str,
    total_ms: f64,
    ms_per_frame: f64,
    pct_of_frame_wall: f64,
}

#[derive(Clone, Debug)]
struct ThreadSummary {
    tid: u32,
    name: String,
    role: &'static str,
    user_ms: f64,
    kernel_ms: f64,
    total_ms: f64,
    ms_per_frame: f64,
    pct_of_frame_wall: f64,
}

#[derive(Clone, Debug)]
struct LimiterDiagnosis {
    primary: &'static str,
    detail: String,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[derive(Clone, Debug)]
struct ClassifiedPipelineEvent {
    ev: PipelineLifecycleEvent,
    caller_tid: Option<u32>,
    caller_name: String,
    caller_role: &'static str,
    first_use_tid: Option<u32>,
    first_use_name: String,
    first_use_role: &'static str,
    path_class: &'static str,
    ready_to_first_use_ms: Option<f64>,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[derive(Clone, Debug, Default)]
struct PipelineLifecycleReport {
    total_recorded: u64,
    dropped_overflow: u64,
    in_window_builds: u64,
    in_window_first_uses: u64,
    compiled_count: u64,
    archive_hit_count: u64,
    memory_hit_count: u64,
    in_flight_wait_count: u64,
    tbuf_respec_count: u64,
    lazy_icb_count: u64,
    critical_builds: u64,
    critical_compiled: u64,
    critical_compile_ms: f64,
    critical_wait_ms: f64,
    critical_archive_hits: u64,
    critical_tbuf_respecs: u64,
    critical_lazy_icbs: u64,
    worker_builds: u64,
    worker_compiled: u64,
    worker_compile_ms: f64,
    worker_archive_hits: u64,
    events: Vec<ClassifiedPipelineEvent>,
}

#[derive(Clone, Debug)]
struct CorrelatedFrameReport {
    frame: FrameRecord,
    cpu: Option<x86_runtime::pc_sample::FrameCpuSampleSummary>,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    gpu_submits: Vec<SubmitTimelineRecord>,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pipeline_events: Vec<ClassifiedPipelineEvent>,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn classify_pipeline_event(
    ev: &PipelineLifecycleEvent,
    host_tid_map: &HashMap<u64, (u32, String, ThreadRole)>,
) -> ClassifiedPipelineEvent {
    let (caller_tid, caller_name, caller_role_enum) = host_tid_map
        .get(&ev.caller_host_tid)
        .map(|(t, n, r)| (Some(*t), n.clone(), Some(*r)))
        .unwrap_or((None, String::new(), None));
    let (first_use_tid, first_use_name, first_use_role_enum) = ev
        .first_use
        .and_then(|fu| host_tid_map.get(&fu.caller_host_tid))
        .map(|(t, n, r)| (Some(*t), n.clone(), Some(*r)))
        .unwrap_or((None, String::new(), None));

    let path_class = if ev.in_prewarm {
        "background_prewarm"
    } else if ev.outcome == CacheOutcomeKind::InFlightWaitHit {
        "critical_in_flight_wait"
    } else if ev.reason != PipelineBuildReason::Create {
        "critical_inline_variant"
    } else if matches!(
        caller_role_enum,
        Some(ThreadRole::Main | ThreadRole::Render | ThreadRole::Submit)
    ) || ev.first_use.is_some_and(|fu| {
        fu.caller_host_tid != 0
            && fu.caller_host_tid == ev.caller_host_tid
            && fu.frame == ev.ready_frame
    }) {
        "critical_path"
    } else if caller_role_enum.is_some()
        || ev.first_use.is_some_and(|fu| {
            fu.caller_host_tid != 0 && fu.caller_host_tid != ev.caller_host_tid
        })
    {
        "background_worker"
    } else {
        "unclassified"
    };

    let ready_to_first_use_ms = ev
        .first_use
        .map(|fu| fu.ts_ns.saturating_sub(ev.ready_ts_ns) as f64 / 1e6);

    ClassifiedPipelineEvent {
        ev: ev.clone(),
        caller_tid,
        caller_name,
        caller_role: caller_role_enum.map_or("unknown", ThreadRole::as_str),
        first_use_tid,
        first_use_name,
        first_use_role: first_use_role_enum.map_or("unknown", ThreadRole::as_str),
        path_class,
        ready_to_first_use_ms,
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn build_pipeline_lifecycle_report(
    snap: &PipelineLifecycleSnapshot,
    host_tid_map: &HashMap<u64, (u32, String, ThreadRole)>,
) -> PipelineLifecycleReport {
    let mut rep = PipelineLifecycleReport {
        total_recorded: snap.total_recorded,
        dropped_overflow: snap.dropped_overflow,
        in_window_builds: snap.in_window_builds,
        in_window_first_uses: snap.in_window_first_uses,
        compiled_count: snap.compiled_count,
        archive_hit_count: snap.archive_hit_count,
        memory_hit_count: snap.memory_hit_count,
        in_flight_wait_count: snap.in_flight_wait_count,
        tbuf_respec_count: snap.tbuf_respec_count,
        lazy_icb_count: snap.lazy_icb_count,
        ..Default::default()
    };
    let mut classified: Vec<ClassifiedPipelineEvent> = Vec::with_capacity(snap.events.len());
    for ev in &snap.events {
        let c = classify_pipeline_event(ev, host_tid_map);
        let in_win = ev.request_frame >= snap.window_start_frame
            && snap.window_end_frame.is_none_or(|e| ev.request_frame < e)
            || (ev.ready_frame >= snap.window_start_frame
                && snap.window_end_frame.is_none_or(|e| ev.ready_frame < e));
        if in_win {
            let is_critical = matches!(
                c.path_class,
                "critical_path" | "critical_inline_variant" | "critical_in_flight_wait"
            );
            let is_worker = matches!(c.path_class, "background_worker" | "background_prewarm");
            if is_critical {
                rep.critical_builds += 1;
                rep.critical_wait_ms += ev.wait_us / 1e3;
                match ev.outcome {
                    CacheOutcomeKind::Compiled => {
                        rep.critical_compiled += 1;
                        rep.critical_compile_ms += ev.compile_us / 1e3;
                    }
                    CacheOutcomeKind::ArchiveHit => rep.critical_archive_hits += 1,
                    _ => {}
                }
                match ev.reason {
                    PipelineBuildReason::TbufRespec => rep.critical_tbuf_respecs += 1,
                    PipelineBuildReason::LazyIcb => rep.critical_lazy_icbs += 1,
                    PipelineBuildReason::Create => {}
                }
            } else if is_worker {
                rep.worker_builds += 1;
                match ev.outcome {
                    CacheOutcomeKind::Compiled => {
                        rep.worker_compiled += 1;
                        rep.worker_compile_ms += ev.compile_us / 1e3;
                    }
                    CacheOutcomeKind::ArchiveHit => rep.worker_archive_hits += 1,
                    _ => {}
                }
            }
        }
        classified.push(c);
    }
    // Prioritize non-trivial builds (compiled, archive hit, in-flight wait, respec, lazy ICB),
    // then critical-path builds and events with observed `first_use`, then background-worker
    // memory hits, ordered by `total_us` descending within each bucket and capped at 256.
    classified.sort_by(|a, b| {
        let bucket = |c: &ClassifiedPipelineEvent| -> u8 {
            if c.ev.outcome != CacheOutcomeKind::MemoryHit
                || c.ev.reason != PipelineBuildReason::Create
            {
                0
            } else if matches!(
                c.path_class,
                "critical_path" | "critical_inline_variant" | "critical_in_flight_wait"
            ) || c.ev.first_use.is_some()
            {
                1
            } else {
                2
            }
        };
        bucket(a)
            .cmp(&bucket(b))
            .then_with(|| b.ev.total_us.total_cmp(&a.ev.total_us))
            .then_with(|| a.ev.event_seq.cmp(&b.ev.event_seq))
    });
    classified.truncate(256);
    rep.events = classified;
    rep
}

struct BreakdownReport {
    exe: String,
    game_dir: String,
    manifest: String,
    clock_origin_ns: u64,
    requested_start: u32,
    requested_end_exclusive: Option<u32>,
    first_frame: u32,
    last_frame: u32,
    frame_count: usize,
    wall_ms_total: f64,
    fps: f64,
    dt_ms: DistStats,
    present_ms: DistStats,
    cpu_non_present_ms: DistStats,
    gpu_busy_ms: DistStats,
    cs_encode_ms: DistStats,
    cs_flush_wait_ms: DistStats,
    hitches_25ms: usize,
    hitches_50ms: usize,
    sync_vsync_frames: usize,
    sync_immediate_frames: usize,
    captured_frames: usize,
    roles: Vec<RoleSummary>,
    threads: Vec<ThreadSummary>,
    aot_misses_total: u64,
    jit_compiles_total: u64,
    jit_compile_ms_total: f64,
    jit_compile_max_frame_ms: f64,
    aot_kills_total: u64,
    interp_fast_total: u64,
    interp_generic_total: u64,
    aot_insns_total: u64,
    runtime_jit_insns_total: u64,
    aot_hit_pct: f64,
    slow_bridge_total: u64,
    plain_bridge_total: u64,
    host_to_guest_total: u64,
    d3d12_ecl_total: u64,
    d3d12_submit_cbs_total: u64,
    lse2_traps_total: u64,
    lse2_patched_total: u64,
    lse2_repeat_total: u64,
    frame_gen: FrameGenSummary,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    gpu_passes: Option<PassTimingSnapshot>,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pipeline_lifecycle: Option<PipelineLifecycleReport>,
    cpu_profile: Option<PcSampleWindowSnapshot>,
    correlated_frames: Vec<CorrelatedFrameReport>,
    limiter: LimiterDiagnosis,
    frames: Vec<FrameRecord>,
}

fn diagnose_limiter(
    dt: &DistStats,
    pres: &DistStats,
    cpu_np: &DistStats,
    gpu: &DistStats,
    cs_enc: &DistStats,
    cs_flush: &DistStats,
    jit_compile_ms_per_frame: f64,
    sync_vsync_pct: f64,
    threads: &[ThreadSummary],
    top_gpu_label: Option<&str>,
) -> LimiterDiagnosis {
    if dt.mean <= 0.0 {
        return LimiterDiagnosis {
            primary: "insufficient_frames",
            detail: "no frames captured in breakdown window".to_string(),
        };
    }
    if jit_compile_ms_per_frame >= 2.0 {
        return LimiterDiagnosis {
            primary: "jit_compile_stalls",
            detail: format!(
                "runtime JIT compiles average {jit_compile_ms_per_frame:.2} ms/frame (of {:.2} ms frame time)",
                dt.mean
            ),
        };
    }
    if pres.mean >= 0.55 * dt.mean && gpu.mean < 0.70 * dt.mean && cpu_np.mean < 0.50 * dt.mean {
        let vsync_note = if sync_vsync_pct >= 50.0 {
            format!("VSync sync>=1 on {sync_vsync_pct:.0}% of frames")
        } else {
            "non-VSync Present wait".to_string()
        };
        return LimiterDiagnosis {
            primary: "present_pacing",
            detail: format!(
                "Present wait dominates ({:.2} ms/f = {:.0}% of {:.2} ms frame; {vsync_note}); non-Present CPU {:.2} ms/f, CS encode {:.2} ms/f, GPU busy {:.2} ms/f",
                pres.mean,
                100.0 * pres.mean / dt.mean,
                dt.mean,
                cpu_np.mean,
                cs_enc.mean,
                gpu.mean,
            ),
        };
    }
    if gpu.mean >= 0.75 * dt.mean && gpu.mean >= cpu_np.mean {
        let pass_note = top_gpu_label
            .map(|s| format!("; top pass: {s}"))
            .unwrap_or_default();
        return LimiterDiagnosis {
            primary: "gpu_bound",
            detail: format!(
                "GPU busy {:.2} ms/f ({:.0}% of {:.2} ms frame) vs non-Present CPU {:.2} ms/f{pass_note}",
                gpu.mean,
                100.0 * gpu.mean / dt.mean,
                dt.mean,
                cpu_np.mean,
            ),
        };
    }
    if cs_flush.mean >= 0.30 * dt.mean || cs_enc.mean >= 0.65 * dt.mean {
        return LimiterDiagnosis {
            primary: "cpu_submit_cs",
            detail: format!(
                "D3D12 command-stream encoding ({:.2} ms/f) / flush wait ({:.2} ms/f) saturating {:.2} ms frame (GPU busy {:.2} ms/f)",
                cs_enc.mean, cs_flush.mean, dt.mean, gpu.mean,
            ),
        };
    }
    if let Some(top_t) = threads.first() {
        return LimiterDiagnosis {
            primary: "cpu_guest",
            detail: format!(
                "CPU-limited: non-Present CPU {:.2} ms/f, GPU busy {:.2} ms/f; hottest thread [{}: tid {:#x} {:?}] at {:.2} ms/f ({:.0}% of wall)",
                cpu_np.mean,
                gpu.mean,
                top_t.role,
                top_t.tid,
                top_t.name,
                top_t.ms_per_frame,
                top_t.pct_of_frame_wall,
            ),
        };
    }
    LimiterDiagnosis {
        primary: "cpu_guest",
        detail: format!(
            "CPU-limited: non-Present CPU {:.2} ms/f vs GPU busy {:.2} ms/f (frame {:.2} ms/f)",
            cpu_np.mean, gpu.mean, dt.mean
        ),
    }
}

fn build_report(
    st: &BreakdownState,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pipe_override: Option<&PipelineLifecycleSnapshot>,
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    _pipe_override: Option<&()>,
    cpu_override: Option<&PcSampleWindowSnapshot>,
) -> BreakdownReport {
    let n = st.frames.len();
    let nf = n.max(1) as f64;
    let first_frame = st.frames.first().map_or(0, |f| f.frame);
    let last_frame = st.frames.last().map_or(0, |f| f.frame);

    let dts: Vec<f64> = st.frames.iter().map(|f| f.dt_ms).collect();
    let press: Vec<f64> = st.frames.iter().map(|f| f.present_ms).collect();
    let cpus: Vec<f64> = st.frames.iter().map(|f| f.cpu_non_present_ms).collect();
    let gpus: Vec<f64> = st.frames.iter().map(|f| f.gpu_busy_ms).collect();
    let cs_encs: Vec<f64> = st.frames.iter().map(|f| f.cs_encode_ms).collect();
    let cs_flushes: Vec<f64> = st.frames.iter().map(|f| f.cs_flush_wait_ms).collect();

    let wall_ms_total: f64 = norm_zero(dts.iter().fold(0.0f64, |acc, &x| acc + x));
    let dt_ms = compute_dist(&dts);
    let present_ms = compute_dist(&press);
    let cpu_non_present_ms = compute_dist(&cpus);
    let gpu_busy_ms = compute_dist(&gpus);
    let cs_encode_ms = compute_dist(&cs_encs);
    let cs_flush_wait_ms = compute_dist(&cs_flushes);
    let fps = if dt_ms.mean > 0.0 {
        1000.0 / dt_ms.mean
    } else {
        0.0
    };
    let hitches_25ms = dts.iter().filter(|&&d| d >= 25.0).count();
    let hitches_50ms = dts.iter().filter(|&&d| d >= 50.0).count();
    let sync_vsync_frames = st.frames.iter().filter(|f| f.sync >= 1).count();
    let sync_immediate_frames = n.saturating_sub(sync_vsync_frames);
    let captured_frames = st.frames.iter().filter(|f| f.captured).count();

    let mut role_totals_ms = [0.0f64; 7];
    for f in &st.frames {
        for i in 0..7 {
            role_totals_ms[i] += f.role_cpu_ms[i];
        }
    }
    let roles: Vec<RoleSummary> = ThreadRole::ALL
        .iter()
        .map(|&r| {
            let total_ms = role_totals_ms[r.index()];
            let mpf = total_ms / nf;
            let pct = if dt_ms.mean > 0.0 {
                100.0 * mpf / dt_ms.mean
            } else {
                0.0
            };
            RoleSummary {
                role: r.as_str(),
                total_ms,
                ms_per_frame: mpf,
                pct_of_frame_wall: pct,
            }
        })
        .collect();

    let mut threads: Vec<ThreadSummary> = st
        .thread_accums
        .values()
        .map(|a| {
            let user_ms = a.user_100ns as f64 / 10_000.0;
            let kernel_ms = a.kernel_100ns as f64 / 10_000.0;
            let total_ms = user_ms + kernel_ms;
            let mpf = total_ms / nf;
            let pct = if dt_ms.mean > 0.0 {
                100.0 * mpf / dt_ms.mean
            } else {
                0.0
            };
            ThreadSummary {
                tid: a.tid,
                name: a.name.clone(),
                role: a.role.unwrap_or(ThreadRole::Other).as_str(),
                user_ms,
                kernel_ms,
                total_ms,
                ms_per_frame: mpf,
                pct_of_frame_wall: pct,
            }
        })
        .filter(|t| t.total_ms > 0.001)
        .collect();
    threads.sort_by(|a, b| b.total_ms.total_cmp(&a.total_ms));

    let aot_misses_total: u64 = st.frames.iter().map(|f| f.aot_misses).sum();
    let jit_compiles_total: u64 = st.frames.iter().map(|f| f.jit_compiles).sum();
    let jit_compile_ms_total: f64 = norm_zero(
        st.frames
            .iter()
            .fold(0.0f64, |acc, f| acc + f.jit_compile_ms),
    );
    let jit_compile_max_frame_ms = st
        .frames
        .iter()
        .map(|f| f.jit_compile_ms)
        .fold(0.0f64, f64::max);
    let aot_kills_total: u64 = st.frames.iter().map(|f| f.aot_kills).sum();
    let interp_fast_total: u64 = st.frames.iter().map(|f| f.interp_fast_steps).sum();
    let interp_generic_total: u64 = st.frames.iter().map(|f| f.interp_generic_steps).sum();
    let aot_insns_total: u64 = st.frames.iter().map(|f| f.aot_insns).sum();
    let runtime_jit_insns_total: u64 = st.frames.iter().map(|f| f.runtime_jit_insns).sum();
    let tot_insns = aot_insns_total
        .saturating_add(runtime_jit_insns_total)
        .saturating_add(interp_fast_total)
        .saturating_add(interp_generic_total);
    let aot_hit_pct = if tot_insns > 0 {
        100.0 * aot_insns_total as f64 / tot_insns as f64
    } else {
        100.0
    };

    let slow_bridge_total: u64 = st.frames.iter().map(|f| f.slow_bridge_calls).sum();
    let plain_bridge_total: u64 = st.frames.iter().map(|f| f.plain_bridge_calls).sum();
    let host_to_guest_total: u64 = st.frames.iter().map(|f| f.host_to_guest_calls).sum();
    let d3d12_ecl_total: u64 = st.frames.iter().map(|f| f.d3d12_ecl_calls).sum();
    let d3d12_submit_cbs_total: u64 = st.frames.iter().map(|f| f.d3d12_submit_cbs).sum();
    let lse2_traps_total: u64 = st.frames.iter().map(|f| f.lse2_traps).sum();
    let lse2_patched_total: u64 = st.frames.iter().map(|f| f.lse2_patched).sum();
    let lse2_repeat_total: u64 = st.frames.iter().map(|f| f.lse2_repeat).sum();
    let fg_gen_total: u64 = st.frames.iter().map(|f| f.fg_generated).sum();
    let fg_skip_reset: u64 = st.frames.iter().map(|f| f.fg_skipped_reset).sum();
    let fg_skip_no_guide: u64 = st.frames.iter().map(|f| f.fg_skipped_no_guide).sum();
    let fg_skip_size: u64 = st.frames.iter().map(|f| f.fg_skipped_size).sum();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let (fg_enabled, fg_backend, fg_target_mult) = {
        let s = d3d12_metal::metal::framegen::stats();
        (s.enabled || fg_gen_total > 0, s.backend, s.target_multiplier)
    };
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let (fg_enabled, fg_backend, fg_target_mult) = (false, "off", 1u32);
    let fg_rendered = st.frames.len() as u64;
    let fg_displayed = fg_rendered.saturating_add(fg_gen_total);
    let fg_displayed_fps = if wall_ms_total > 0.0 {
        (fg_displayed as f64) * 1000.0 / wall_ms_total
    } else {
        0.0
    };
    let fg_eff_mult = if fg_rendered > 0 {
        fg_displayed as f64 / fg_rendered as f64
    } else {
        1.0
    };
    let frame_gen = FrameGenSummary {
        enabled: fg_enabled,
        backend: fg_backend,
        target_multiplier: fg_target_mult,
        generated_frames: fg_gen_total,
        displayed_frames: fg_displayed,
        displayed_fps: fg_displayed_fps,
        effective_multiplier: fg_eff_mult,
        skipped_reset: fg_skip_reset,
        skipped_no_guide: fg_skip_no_guide,
        skipped_size_mismatch: fg_skip_size,
    };

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let top_gpu_label: Option<String> = st.gpu_passes.as_ref().and_then(|gp| {
        gp.top_shaders.first().map(|s| {
            if s.mixed {
                format!(
                    "{} mixed:{:016x} ({} contribs, {:.1} disp/enc, {:.2} ms/f [{}])",
                    s.kind,
                    s.group_key,
                    s.contributor_count,
                    s.dispatches,
                    s.dur_ms,
                    gp.timing_resolution
                )
            } else {
                let tag = s.tag.unwrap_or("shader");
                format!(
                    "{} {:#018x} [{}] {}x{} ({:.2} ms/f [{}])",
                    s.kind, s.shader_key, tag, s.w, s.h, s.dur_ms, s.attribution
                )
            }
        })
    });
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let top_gpu_label: Option<String> = None;

    let cpu_profile = cpu_override
        .cloned()
        .or_else(|| st.cpu_profile.clone())
        .filter(|c| c.total_samples > 0 || c.sweeps > 0);

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let pipeline_lifecycle = pipe_override
        .or(st.pipeline_lifecycle.as_ref())
        .filter(|p| p.in_window_builds > 0 || p.in_window_first_uses > 0 || !p.events.is_empty())
        .map(|p| build_pipeline_lifecycle_report(p, &st.host_tid_map));

    // Build correlated per-frame detail for hitches, critical compile frames, alignment trap
    // frames, and the slowest frames overall (up to 24 frames).
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let mut submits_by_frame: BTreeMap<u64, Vec<SubmitTimelineRecord>> = BTreeMap::new();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(gp) = &st.gpu_passes {
        for sub in &gp.submit_timeline {
            submits_by_frame.entry(sub.frame).or_default().push(sub.clone());
        }
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let mut pipe_by_frame: BTreeMap<u64, Vec<ClassifiedPipelineEvent>> = BTreeMap::new();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(pl) = &pipeline_lifecycle {
        for c in &pl.events {
            let mut touched = vec![c.ev.request_frame, c.ev.ready_frame];
            if let Some(fu) = c.ev.first_use {
                touched.push(fu.frame);
                touched.push(fu.submit_frame);
            }
            touched.sort_unstable();
            touched.dedup();
            for fr in touched {
                let v = pipe_by_frame.entry(fr).or_default();
                if v.len() < 16 {
                    v.push(c.clone());
                }
            }
        }
    }

    let mut ranked_indices: Vec<usize> = (0..st.frames.len()).collect();
    ranked_indices.sort_by(|&a, &b| {
        let fa = &st.frames[a];
        let fb = &st.frames[b];
        let a_hitch = fa.dt_ms >= 25.0;
        let b_hitch = fb.dt_ms >= 25.0;
        b_hitch
            .cmp(&a_hitch)
            .then_with(|| fb.dt_ms.total_cmp(&fa.dt_ms))
            .then_with(|| fa.frame.cmp(&fb.frame))
    });
    let mut correlated_frames = Vec::new();
    for idx in ranked_indices.into_iter().take(24) {
        let fr = st.frames[idx].clone();
        let f64_id = fr.frame as u64;
        let cpu = cpu_profile.as_ref().and_then(|c| c.by_frame.get(&f64_id).cloned());
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let gpu_submits = submits_by_frame.remove(&f64_id).unwrap_or_default();
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let pipeline_events = pipe_by_frame.remove(&f64_id).unwrap_or_default();
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let has_extra = cpu.is_some()
            || !gpu_submits.is_empty()
            || !pipeline_events.is_empty()
            || fr.lse2_traps > 0;
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let has_extra = cpu.is_some() || fr.lse2_traps > 0;
        if has_extra {
            correlated_frames.push(CorrelatedFrameReport {
                frame: fr,
                cpu,
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                gpu_submits,
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                pipeline_events,
            });
        }
    }

    let sync_vsync_pct = 100.0 * sync_vsync_frames as f64 / nf;
    let limiter = diagnose_limiter(
        &dt_ms,
        &present_ms,
        &cpu_non_present_ms,
        &gpu_busy_ms,
        &cs_encode_ms,
        &cs_flush_wait_ms,
        jit_compile_ms_total / nf,
        sync_vsync_pct,
        &threads,
        top_gpu_label.as_deref(),
    );

    BreakdownReport {
        exe: st.exe.clone(),
        game_dir: st.game_dir.clone(),
        manifest: st.manifest.clone(),
        clock_origin_ns: st.first_ts_ns.unwrap_or(0),
        requested_start: st.range.start,
        requested_end_exclusive: st.range.end_exclusive,
        first_frame,
        last_frame,
        frame_count: n,
        wall_ms_total,
        fps,
        dt_ms,
        present_ms,
        cpu_non_present_ms,
        gpu_busy_ms,
        cs_encode_ms,
        cs_flush_wait_ms,
        hitches_25ms,
        hitches_50ms,
        sync_vsync_frames,
        sync_immediate_frames,
        captured_frames,
        roles,
        threads,
        aot_misses_total,
        jit_compiles_total,
        jit_compile_ms_total,
        jit_compile_max_frame_ms,
        aot_kills_total,
        interp_fast_total,
        interp_generic_total,
        aot_insns_total,
        runtime_jit_insns_total,
        aot_hit_pct,
        slow_bridge_total,
        plain_bridge_total,
        host_to_guest_total,
        d3d12_ecl_total,
        d3d12_submit_cbs_total,
        lse2_traps_total,
        lse2_patched_total,
        lse2_repeat_total,
        frame_gen,
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        gpu_passes: st.gpu_passes.clone(),
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        pipeline_lifecycle,
        cpu_profile,
        correlated_frames,
        limiter,
        frames: st.frames.clone(),
    }
}

fn render_summary(r: &BreakdownReport) -> String {
    let nf = r.frame_count.max(1) as f64;
    let mut s = String::with_capacity(2048);
    let _ = writeln!(s, "=== Per-Frame Breakdown Summary ===");
    let _ = writeln!(
        s,
        "Target: {} | Window: frames {}..={} ({} frames, {:.1} ms wall) | FPS: {:.2}",
        r.exe, r.first_frame, r.last_frame, r.frame_count, r.wall_ms_total, r.fps
    );
    let _ = writeln!(
        s,
        "Primary Limiter: [{}] {}",
        r.limiter.primary, r.limiter.detail
    );
    let _ = writeln!(s, "\n[Present Pacing]");
    let _ = writeln!(
        s,
        "  frame dt_ms        : mean={:6.2}  p50={:6.2}  p95={:6.2}  p99={:6.2}  min={:6.2}  max={:6.2}  (hitches >=25ms: {}, >=50ms: {})",
        r.dt_ms.mean, r.dt_ms.p50, r.dt_ms.p95, r.dt_ms.p99, r.dt_ms.min, r.dt_ms.max, r.hitches_25ms, r.hitches_50ms
    );
    let _ = writeln!(
        s,
        "  present_ms         : mean={:6.2}  p50={:6.2}  p95={:6.2}  max={:6.2}  (sync>=1: {}, sync=0: {}, captured: {})",
        r.present_ms.mean, r.present_ms.p50, r.present_ms.p95, r.present_ms.max, r.sync_vsync_frames, r.sync_immediate_frames, r.captured_frames
    );
    let _ = writeln!(
        s,
        "  cpu_non_present_ms : mean={:6.2}  p50={:6.2}  p95={:6.2}  max={:6.2}",
        r.cpu_non_present_ms.mean, r.cpu_non_present_ms.p50, r.cpu_non_present_ms.p95, r.cpu_non_present_ms.max
    );
    let _ = writeln!(
        s,
        "  gpu_busy_ms        : mean={:6.2}  p50={:6.2}  p95={:6.2}  max={:6.2}",
        r.gpu_busy_ms.mean, r.gpu_busy_ms.p50, r.gpu_busy_ms.p95, r.gpu_busy_ms.max
    );
    let _ = writeln!(
        s,
        "  cs_encode_ms       : mean={:6.2}  p95={:6.2}  | cs_flush_wait_ms: mean={:6.2}  p95={:6.2}",
        r.cs_encode_ms.mean, r.cs_encode_ms.p95, r.cs_flush_wait_ms.mean, r.cs_flush_wait_ms.p95
    );
    if r.frame_gen.enabled {
        let _ = writeln!(
            s,
            "  frame_generation   : backend={} target={}x rendered={} ({:.2} FPS) generated={} displayed={} ({:.2} FPS, {:.3}x) skip(reset={},noguide={},size={})",
            r.frame_gen.backend,
            r.frame_gen.target_multiplier,
            r.frame_count,
            r.fps,
            r.frame_gen.generated_frames,
            r.frame_gen.displayed_frames,
            r.frame_gen.displayed_fps,
            r.frame_gen.effective_multiplier,
            r.frame_gen.skipped_reset,
            r.frame_gen.skipped_no_guide,
            r.frame_gen.skipped_size_mismatch,
        );
    }

    let _ = writeln!(s, "\n[CPU Time by Thread Role (Mach user+kernel)]");
    for role in &r.roles {
        if role.total_ms > 0.001 {
            let _ = writeln!(
                s,
                "  {:<8} : {:6.2} ms/frame ({:5.1}% of wall, {:8.1} ms total)",
                role.role, role.ms_per_frame, role.pct_of_frame_wall, role.total_ms
            );
        }
    }
    let _ = writeln!(s, "  Top individual threads:");
    for t in r.threads.iter().take(12) {
        let tid_str = if t.tid == HOST_CS_TID {
            "host-cs".to_string()
        } else {
            format!("{:#x}", t.tid)
        };
        let _ = writeln!(
            s,
            "    {:>8} [{:<6}] {:<26} : {:6.2} ms/f (user {:5.2}, sys {:5.2}, {:5.1}% wall)",
            tid_str,
            t.role,
            if t.name.is_empty() { "<unnamed>" } else { &t.name },
            t.ms_per_frame,
            t.user_ms / nf,
            t.kernel_ms / nf,
            t.pct_of_frame_wall,
        );
    }

    let _ = writeln!(s, "\n[JIT / AOT & Bridge Calls]");
    let _ = writeln!(
        s,
        "  AOT hit rate       : {:.4}% (aot_insns={}, runtime_jit_insns={}, interp_fast={}, interp_generic={})",
        r.aot_hit_pct, r.aot_insns_total, r.runtime_jit_insns_total, r.interp_fast_total, r.interp_generic_total
    );
    let _ = writeln!(
        s,
        "  JIT/AOT stalls     : aot_misses={} jit_compiles={} jit_compile_ms={:.3} (max_frame={:.3} ms) aot_kills={}",
        r.aot_misses_total, r.jit_compiles_total, r.jit_compile_ms_total, r.jit_compile_max_frame_ms, r.aot_kills_total
    );
    let _ = writeln!(
        s,
        "  Bridge calls/frame : slow_xfer={:.1}  plain_xfer={:.1}  host_to_guest={:.1}  d3d12_ecl={:.1}  metal_cbs={:.1}",
        r.slow_bridge_total as f64 / nf,
        r.plain_bridge_total as f64 / nf,
        r.host_to_guest_total as f64 / nf,
        r.d3d12_ecl_total as f64 / nf,
        r.d3d12_submit_cbs_total as f64 / nf,
    );
    if r.lse2_traps_total > 0 {
        let _ = writeln!(
            s,
            "  LSE2 align traps   : total={} patched={} repeat={} ({:.2}/frame)",
            r.lse2_traps_total,
            r.lse2_patched_total,
            r.lse2_repeat_total,
            r.lse2_traps_total as f64 / nf,
        );
    }

    if let Some(cp) = &r.cpu_profile {
        let _ = writeln!(s, "\n[CPU Mapped Hot Sites (AOT -> Guest Op)]");
        let _ = writeln!(
            s,
            "  rate={} Hz  sweeps={}  samples={} (aot={} host={} other={})",
            cp.rate_hz, cp.sweeps, cp.total_samples, cp.aot_samples, cp.host_samples, cp.other_samples
        );
        #[cfg(target_arch = "aarch64")]
        for m in &cp.aot_modules {
            let _ = writeln!(
                s,
                "  aot_image {} file={} key={:016x} ver={} img={:016x}:{:016x} cg={:016x} knobs={:016x}",
                m.module,
                m.aot_file,
                m.key_id,
                m.format_version,
                m.image_hash[0],
                m.image_hash[1],
                m.codegen_hash,
                m.knobs,
            );
        }
        for site in cp.top_sites.iter().take(15) {
            let guest_str = match site.guest_rva {
                Some(rva) => format!("{:#x} ({}) [{}]", rva, site.guest_form, site.guest_code),
                None => format!("{} ({})", site.span_kind, site.guest_form),
            };
            let _ = writeln!(
                s,
                "    {:5.1}% ({:5}) {}+{:#x} {} [{}] -> {} [{}]",
                site.pct,
                site.samples,
                site.module,
                site.block_rva,
                site.site_tag,
                site.span_tag,
                guest_str,
                site.map_source,
            );
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(gp) = &r.gpu_passes {
        let _ = writeln!(s, "\n[GPU Command-Buffer Time per Pass]");
        let _ = writeln!(
            s,
            "  resolution={} lists/f={:.1} busy={:.3} ms/f idle_in_list={:.3} ms/f idle_list_start={:.3} ms/f mixed_enc={:.1}/f ({:.3} ms/f) (barriers none={:.3} masked={:.3} full={:.3}; bad={} overflow={} no_slice={})",
            gp.timing_resolution,
            gp.lists_per_frame,
            gp.busy_ms,
            gp.idle_in_list_ms,
            gp.idle_list_start_ms,
            gp.mixed_encoder_count_per_frame,
            gp.mixed_encoder_dur_ms,
            gp.idle_by_barrier_ms[0],
            gp.idle_by_barrier_ms[1],
            gp.idle_by_barrier_ms[2],
            gp.bad,
            gp.overflow,
            gp.no_slice,
        );
        for k in &gp.by_kind {
            if k.count_per_frame > 0.0 || k.dur_ms > 0.0 {
                let _ = writeln!(
                    s,
                    "  kind {:<8} : dur={:6.3}ms excl={:6.3}ms idle={:6.3}ms n/f={:.1}",
                    k.kind, k.dur_ms, k.excl_ms, k.idle_ms, k.count_per_frame
                );
            }
        }
        let _ = writeln!(s, "  Top GPU encoder groups (measured at {}):", gp.timing_resolution);
        for sh in gp.top_shaders.iter().take(12) {
            if sh.mixed {
                let _ = writeln!(
                    s,
                    "    {:6.3} ms/f ({:4.1}%) {:<7} mixed:{:016x} ({} contribs) {:>4}x{:<4} n/f={:4.1} mean={:6.1}us draws={:.1} disp={:.1} icb={:.1} [mixed_encoder]",
                    sh.dur_ms,
                    sh.pct,
                    sh.kind,
                    sh.group_key,
                    sh.contributor_count,
                    sh.w,
                    sh.h,
                    sh.count_per_frame,
                    sh.mean_us,
                    sh.draws,
                    sh.dispatches,
                    sh.icb,
                );
                for c in sh.contributors.iter().take(6) {
                    let lbl = c.key.tag.map_or_else(
                        || format!("{:016x} ({})", c.key.shader_key, c.key.pso_kind),
                        |t| t.to_string(),
                    );
                    let _ = writeln!(
                        s,
                        "      - {lbl} draws={:.1}/enc disp={:.1}/enc icb={:.1}/enc (tbuf_gen={} icb={})",
                        c.draws,
                        c.dispatches,
                        c.icb,
                        c.key.variant.tbuf_spec_gen,
                        c.key.variant.icb_enabled,
                    );
                }
            } else {
                let tag = sh.tag.map_or(String::new(), |t| format!(" [{t}]"));
                let _ = writeln!(
                    s,
                    "    {:6.3} ms/f ({:4.1}%) {:<7} {:016x} {:>4}x{:<4} n/f={:4.1} mean={:6.1}us draws={:.1} disp={:.1} [{}]{tag}",
                    sh.dur_ms,
                    sh.pct,
                    sh.kind,
                    sh.shader_key,
                    sh.w,
                    sh.h,
                    sh.count_per_frame,
                    sh.mean_us,
                    sh.draws,
                    sh.dispatches,
                    sh.attribution,
                );
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(pl) = &r.pipeline_lifecycle {
        let _ = writeln!(s, "\n[Pipeline Variants & Lifecycle (Critical vs Worker)]");
        let _ = writeln!(
            s,
            "  in_window: builds={} first_uses={} (compiled={} archive_hit={} mem_hit={} in_flight_wait={} tbuf_respec={} lazy_icb={})",
            pl.in_window_builds,
            pl.in_window_first_uses,
            pl.compiled_count,
            pl.archive_hit_count,
            pl.memory_hit_count,
            pl.in_flight_wait_count,
            pl.tbuf_respec_count,
            pl.lazy_icb_count,
        );
        let _ = writeln!(
            s,
            "  critical : builds={} compiled={} ({:.2} ms) wait={:.2} ms archive_hits={} tbuf_respecs={} lazy_icbs={}",
            pl.critical_builds,
            pl.critical_compiled,
            pl.critical_compile_ms,
            pl.critical_wait_ms,
            pl.critical_archive_hits,
            pl.critical_tbuf_respecs,
            pl.critical_lazy_icbs,
        );
        let _ = writeln!(
            s,
            "  worker   : builds={} compiled={} ({:.2} ms) archive_hits={}",
            pl.worker_builds,
            pl.worker_compiled,
            pl.worker_compile_ms,
            pl.worker_archive_hits,
        );
        for c in pl.events.iter().take(8) {
            let fu_str = match c.ev.first_use {
                Some(fu) => format!(
                    "first_use=f{} submit=f{} q{} L{} (+{:.2}ms)",
                    fu.frame,
                    fu.submit_frame,
                    fu.queue,
                    fu.list_ord,
                    c.ready_to_first_use_ms.unwrap_or(0.0)
                ),
                None => "first_use=none".to_string(),
            };
            let _ = writeln!(
                s,
                "    [{}] {} {} {:016x} ({}) req=f{} ready=f{} total={:.1}us compile={:.1}us wait={:.1}us role={} {fu_str}",
                c.path_class,
                c.ev.reason.as_str(),
                c.ev.outcome.as_str(),
                c.ev.contributor.shader_key,
                c.ev.contributor.pso_kind,
                c.ev.request_frame,
                c.ev.ready_frame,
                c.ev.total_us,
                c.ev.compile_us,
                c.ev.wait_us,
                c.caller_role,
            );
        }
    }

    if !r.correlated_frames.is_empty() {
        let _ = writeln!(s, "\n[Correlated Slowest / Hitch Frames]");
        for cf in r.correlated_frames.iter().take(5) {
            let cpu_s = cf.cpu.as_ref().map_or(0, |c| c.total_samples);
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            let (n_sub, n_pipe) = (cf.gpu_submits.len(), cf.pipeline_events.len());
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            let (n_sub, n_pipe) = (0usize, 0usize);
            let _ = writeln!(
                s,
                "  f{} dt={:.2}ms present={:.2}ms gpu_busy={:.2}ms lse2={} pc_samples={} gpu_submits={} pipe_events={}",
                cf.frame.frame,
                cf.frame.dt_ms,
                cf.frame.present_ms,
                cf.frame.gpu_busy_ms,
                cf.frame.lse2_traps,
                cpu_s,
                n_sub,
                n_pipe,
            );
        }
    }
    s
}

#[inline]
fn norm_zero(v: f64) -> f64 {
    if !v.is_finite() || v == 0.0 {
        0.0
    } else {
        v
    }
}

fn fmt_f(v: f64) -> String {
    format!("{:.4}", norm_zero(v))
}

fn write_dist_json(out: &mut String, d: &DistStats) {
    let _ = write!(
        out,
        "{{\"mean\":{},\"p50\":{},\"p95\":{},\"p99\":{},\"min\":{},\"max\":{}}}",
        fmt_f(d.mean),
        fmt_f(d.p50),
        fmt_f(d.p95),
        fmt_f(d.p99),
        fmt_f(d.min),
        fmt_f(d.max),
    );
}

fn opt_hex128(v: Option<u128>) -> String {
    match v {
        Some(x) => json_quote(&format!("{x:032x}")),
        None => "null".to_string(),
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn stage_json<T>(slots: [(&str, Option<T>); 8], value: impl Fn(T) -> String) -> String {
    let mut out = String::from("{");
    for (i, (name, slot)) in slots.into_iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        let _ = write!(out, "\"{}\":{}", name, slot.map_or_else(|| "null".into(), &value));
    }
    out.push('}');
    out
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn write_contributor_key_json(out: &mut String, k: &ContributorKey) {
    let tag_json = k.tag.map_or_else(|| "null".to_string(), json_quote);
    let _ = write!(
        out,
        "{{\"shader_key\":{},\"tag\":{tag_json},\"pso_kind\":{},\"pso_uid\":{},\"portable_recipe_key\":{},\"base_device_key\":{},\"device_key\":{},\"stages\":{},\"stage_producers\":{},\"variant\":{{\"tbuf_has_read\":{},\"tbuf_has_write\":{},\"tbuf_read_volatile\":{},\"tbuf_write_volatile\":{},\"tbuf_read_mask\":{},\"tbuf_write_mask\":{},\"tbuf_spec_gen\":{},\"icb_enabled\":{},\"lazy_icb\":{},\"pin_tg\":{},\"threadgroup\":[{},{},{}],\"immut_opt\":{},\"pso_opt_v2\":{},\"null_ps_elided\":{},\"sched_salt\":{}}}}}",
        json_quote(&format!("{:016x}", k.shader_key)),
        json_quote(k.pso_kind),
        k.pso_uid,
        opt_hex128(k.portable_recipe_key),
        opt_hex128(k.base_device_key),
        opt_hex128(k.device_key),
        stage_json(k.stages.named(), |key| opt_hex128(Some(key))),
        stage_json(k.stage_producers.named(), |producer| json_quote(producer.as_str())),
        k.variant.tbuf_has_read,
        k.variant.tbuf_has_write,
        k.variant.tbuf_read_volatile,
        k.variant.tbuf_write_volatile,
        json_quote(&format!("{:#x}", k.variant.tbuf_read_mask)),
        json_quote(&format!("{:#x}", k.variant.tbuf_write_mask)),
        k.variant.tbuf_spec_gen,
        k.variant.icb_enabled,
        k.variant.lazy_icb,
        k.variant.pin_tg,
        k.variant.threadgroup[0],
        k.variant.threadgroup[1],
        k.variant.threadgroup[2],
        k.variant.immut_opt,
        k.variant.pso_opt_v2,
        k.variant.null_ps_elided,
        json_quote(&format!("{:032x}", k.variant.sched_salt)),
    );
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn write_pass_contributors_json(out: &mut String, contribs: &[PassContributorSummary]) {
    out.push('[');
    for (i, c) in contribs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{{\"contrib_id\":{},\"key\":", c.contrib_id);
        write_contributor_key_json(out, &c.key);
        let _ = write!(
            out,
            ",\"draws\":{},\"dispatches\":{},\"icb\":{},\"draws_per_frame\":{},\"dispatches_per_frame\":{},\"icb_per_frame\":{}}}",
            fmt_f(c.draws),
            fmt_f(c.dispatches),
            fmt_f(c.icb),
            fmt_f(c.draws_per_frame),
            fmt_f(c.dispatches_per_frame),
            fmt_f(c.icb_per_frame),
        );
    }
    out.push(']');
}

fn write_sampled_site_json(out: &mut String, site: &x86_runtime::pc_sample::SampledSiteSummary) {
    let guest_rva = site
        .guest_rva
        .map_or_else(|| "null".to_string(), |r| json_quote(&format!("{r:#x}")));
    let op_index = site
        .op_index
        .map_or_else(|| "null".to_string(), |v| v.to_string());
    let arm64 = site
        .arm64_word
        .map_or_else(|| "null".to_string(), |w| json_quote(&format!("{w:08x}")));
    let _ = write!(
        out,
        "{{\"module\":{},\"aot_file\":{},\"key_id\":{},\"format_version\":{},\"image_hash\":{},\"codegen_hash\":{},\"knobs\":{},\"block_rva\":{},\"site_tag\":{},\"span_tag\":{},\"span_kind\":{},\"guest_rva\":{guest_rva},\"guest_len\":{},\"op_index\":{op_index},\"guest_count\":{},\"guest_form\":{},\"guest_code\":{},\"arm64_word\":{arm64},\"map_source\":{},\"samples\":{},\"pct\":{}}}",
        json_quote(&site.module),
        json_quote(&site.aot_file),
        json_quote(&format!("{:016x}", site.key_id)),
        site.format_version,
        json_quote(&format!("{:016x}:{:016x}", site.image_hash[0], site.image_hash[1])),
        json_quote(&format!("{:016x}", site.codegen_hash)),
        json_quote(&format!("{:016x}", site.knobs)),
        json_quote(&format!("{:#x}", site.block_rva)),
        json_quote(&site.site_tag),
        json_quote(&site.span_tag),
        json_quote(&site.span_kind),
        site.guest_len,
        site.guest_count,
        json_quote(&site.guest_form),
        json_quote(&site.guest_code),
        json_quote(&site.map_source),
        site.samples,
        fmt_f(site.pct),
    );
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn write_pipeline_event_json(out: &mut String, c: &ClassifiedPipelineEvent) {
    let caller_tid = c
        .caller_tid
        .map_or_else(|| "null".to_string(), |t| t.to_string());
    let fu_json = match c.ev.first_use {
        Some(fu) => {
            let fu_tid = c
                .first_use_tid
                .map_or_else(|| "null".to_string(), |t| t.to_string());
            let r2f = c
                .ready_to_first_use_ms
                .map_or_else(|| "null".to_string(), fmt_f);
            format!(
                "{{\"frame\":{},\"submit_frame\":{},\"ts_ns\":{},\"queue\":{},\"list_ord\":{},\"caller_host_tid\":{},\"caller_tid\":{fu_tid},\"caller_name\":{},\"caller_role\":{},\"ready_to_first_use_ms\":{r2f}}}",
                fu.frame,
                fu.submit_frame,
                fu.ts_ns,
                fu.queue,
                fu.list_ord,
                fu.caller_host_tid,
                json_quote(&c.first_use_name),
                json_quote(c.first_use_role),
            )
        }
        None => "null".to_string(),
    };
    let _ = write!(
        out,
        "{{\"event_seq\":{},\"pso_uid\":{},\"contrib_id\":{},\"path_class\":{},\"reason\":{},\"outcome\":{},\"request_frame\":{},\"ready_frame\":{},\"request_ts_ns\":{},\"ready_ts_ns\":{},\"total_us\":{},\"lookup_us\":{},\"wait_us\":{},\"compile_us\":{},\"caller_host_tid\":{},\"caller_tid\":{caller_tid},\"caller_name\":{},\"caller_role\":{},\"in_prewarm\":{},\"first_use\":{fu_json},\"contributor\":",
        c.ev.event_seq,
        c.ev.pso_uid,
        c.ev.contrib_id,
        json_quote(c.path_class),
        json_quote(c.ev.reason.as_str()),
        json_quote(c.ev.outcome.as_str()),
        c.ev.request_frame,
        c.ev.ready_frame,
        c.ev.request_ts_ns,
        c.ev.ready_ts_ns,
        fmt_f(c.ev.total_us),
        fmt_f(c.ev.lookup_us),
        fmt_f(c.ev.wait_us),
        fmt_f(c.ev.compile_us),
        c.ev.caller_host_tid,
        json_quote(&c.caller_name),
        json_quote(c.caller_role),
        c.ev.in_prewarm,
    );
    write_contributor_key_json(out, &c.ev.contributor);
    out.push('}');
}

fn render_json(r: &BreakdownReport) -> String {
    let nf = r.frame_count.max(1) as f64;
    let mut out = String::with_capacity(16384);
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "  \"schema_version\": 1,");
    let _ = writeln!(out, "  \"clock_domain\": \"mach_absolute_time_ns\",");
    let _ = writeln!(out, "  \"clock_origin_ns\": {},", r.clock_origin_ns);
    let _ = writeln!(out, "  \"target\": {{");
    let _ = writeln!(out, "    \"exe\": {},", json_quote(&r.exe));
    let _ = writeln!(out, "    \"game_dir\": {},", json_quote(&r.game_dir));
    let _ = writeln!(out, "    \"manifest\": {}", json_quote(&r.manifest));
    let _ = writeln!(out, "  }},");

    let _ = writeln!(out, "  \"window\": {{");
    let _ = writeln!(out, "    \"requested_start\": {},", r.requested_start);
    match r.requested_end_exclusive {
        Some(e) => {
            let _ = writeln!(out, "    \"requested_end_exclusive\": {e},");
        }
        None => {
            let _ = writeln!(out, "    \"requested_end_exclusive\": null,");
        }
    }
    let _ = writeln!(out, "    \"first_frame\": {},", r.first_frame);
    let _ = writeln!(out, "    \"last_frame\": {},", r.last_frame);
    let _ = writeln!(out, "    \"frame_count\": {},", r.frame_count);
    let _ = writeln!(out, "    \"wall_ms_total\": {},", fmt_f(r.wall_ms_total));
    let _ = writeln!(out, "    \"fps\": {}", fmt_f(r.fps));
    let _ = writeln!(out, "  }},");

    let _ = writeln!(out, "  \"limiter\": {{");
    let _ = writeln!(out, "    \"primary\": {},", json_quote(r.limiter.primary));
    let _ = writeln!(out, "    \"detail\": {}", json_quote(&r.limiter.detail));
    let _ = writeln!(out, "  }},");

    let _ = writeln!(out, "  \"present_pacing\": {{");
    let _ = write!(out, "    \"dt_ms\": ");
    write_dist_json(&mut out, &r.dt_ms);
    let _ = writeln!(out, ",");
    let _ = write!(out, "    \"present_ms\": ");
    write_dist_json(&mut out, &r.present_ms);
    let _ = writeln!(out, ",");
    let _ = write!(out, "    \"cpu_non_present_ms\": ");
    write_dist_json(&mut out, &r.cpu_non_present_ms);
    let _ = writeln!(out, ",");
    let _ = write!(out, "    \"gpu_busy_ms\": ");
    write_dist_json(&mut out, &r.gpu_busy_ms);
    let _ = writeln!(out, ",");
    let _ = write!(out, "    \"cs_encode_ms\": ");
    write_dist_json(&mut out, &r.cs_encode_ms);
    let _ = writeln!(out, ",");
    let _ = write!(out, "    \"cs_flush_wait_ms\": ");
    write_dist_json(&mut out, &r.cs_flush_wait_ms);
    let _ = writeln!(out, ",");
    let _ = writeln!(out, "    \"hitches_25ms\": {},", r.hitches_25ms);
    let _ = writeln!(out, "    \"hitches_50ms\": {},", r.hitches_50ms);
    let _ = writeln!(out, "    \"sync_vsync_frames\": {},", r.sync_vsync_frames);
    let _ = writeln!(out, "    \"sync_immediate_frames\": {},", r.sync_immediate_frames);
    let _ = writeln!(out, "    \"captured_frames\": {}", r.captured_frames);
    let _ = writeln!(out, "  }},");
    let _ = writeln!(out, "  \"frame_generation\": {{");
    let _ = writeln!(out, "    \"enabled\": {},", r.frame_gen.enabled);
    let _ = writeln!(out, "    \"backend\": {},", json_quote(r.frame_gen.backend));
    let _ = writeln!(out, "    \"target_multiplier\": {},", r.frame_gen.target_multiplier);
    let _ = writeln!(out, "    \"rendered_frames\": {},", r.frame_count);
    let _ = writeln!(out, "    \"generated_frames\": {},", r.frame_gen.generated_frames);
    let _ = writeln!(out, "    \"displayed_frames\": {},", r.frame_gen.displayed_frames);
    let _ = writeln!(out, "    \"rendered_fps\": {},", fmt_f(r.fps));
    let _ = writeln!(out, "    \"displayed_fps\": {},", fmt_f(r.frame_gen.displayed_fps));
    let _ = writeln!(out, "    \"effective_multiplier\": {},", fmt_f(r.frame_gen.effective_multiplier));
    let _ = writeln!(out, "    \"skipped_reset\": {},", r.frame_gen.skipped_reset);
    let _ = writeln!(out, "    \"skipped_no_guide\": {},", r.frame_gen.skipped_no_guide);
    let _ = writeln!(out, "    \"skipped_size_mismatch\": {}", r.frame_gen.skipped_size_mismatch);
    let _ = writeln!(out, "  }},");

    let _ = writeln!(out, "  \"cpu_by_role\": [");
    for (i, role) in r.roles.iter().enumerate() {
        let comma = if i + 1 < r.roles.len() { "," } else { "" };
        let _ = writeln!(
            out,
            "    {{\"role\":{},\"total_ms\":{},\"ms_per_frame\":{},\"pct_of_frame_wall\":{}}}{comma}",
            json_quote(role.role),
            fmt_f(role.total_ms),
            fmt_f(role.ms_per_frame),
            fmt_f(role.pct_of_frame_wall),
        );
    }
    let _ = writeln!(out, "  ],");

    let _ = writeln!(out, "  \"threads\": [");
    for (i, t) in r.threads.iter().enumerate() {
        let comma = if i + 1 < r.threads.len() { "," } else { "" };
        let _ = writeln!(
            out,
            "    {{\"tid\":{},\"name\":{},\"role\":{},\"user_ms\":{},\"kernel_ms\":{},\"total_ms\":{},\"ms_per_frame\":{},\"pct_of_frame_wall\":{}}}{comma}",
            t.tid,
            json_quote(&t.name),
            json_quote(t.role),
            fmt_f(t.user_ms),
            fmt_f(t.kernel_ms),
            fmt_f(t.total_ms),
            fmt_f(t.ms_per_frame),
            fmt_f(t.pct_of_frame_wall),
        );
    }
    let _ = writeln!(out, "  ],");

    let _ = writeln!(out, "  \"jit_aot\": {{");
    let _ = writeln!(out, "    \"aot_insns\": {},", r.aot_insns_total);
    let _ = writeln!(out, "    \"runtime_jit_insns\": {},", r.runtime_jit_insns_total);
    let _ = writeln!(out, "    \"aot_hit_pct\": {},", fmt_f(r.aot_hit_pct));
    let _ = writeln!(out, "    \"aot_misses\": {},", r.aot_misses_total);
    let _ = writeln!(out, "    \"jit_compiles\": {},", r.jit_compiles_total);
    let _ = writeln!(out, "    \"jit_compile_ms_total\": {},", fmt_f(r.jit_compile_ms_total));
    let _ = writeln!(
        out,
        "    \"jit_compile_ms_per_frame\": {},",
        fmt_f(r.jit_compile_ms_total / nf)
    );
    let _ = writeln!(
        out,
        "    \"jit_compile_max_frame_ms\": {},",
        fmt_f(r.jit_compile_max_frame_ms)
    );
    let _ = writeln!(out, "    \"aot_kills\": {},", r.aot_kills_total);
    let _ = writeln!(out, "    \"interp_fast_steps\": {},", r.interp_fast_total);
    let _ = writeln!(out, "    \"interp_generic_steps\": {},", r.interp_generic_total);
    let _ = writeln!(out, "    \"lse2_traps_total\": {},", r.lse2_traps_total);
    let _ = writeln!(out, "    \"lse2_patched_total\": {},", r.lse2_patched_total);
    let _ = writeln!(out, "    \"lse2_repeat_total\": {}", r.lse2_repeat_total);
    let _ = writeln!(out, "  }},");

    let _ = writeln!(out, "  \"bridge_calls\": {{");
    let _ = writeln!(out, "    \"slow_host_xfer_total\": {},", r.slow_bridge_total);
    let _ = writeln!(
        out,
        "    \"slow_host_xfer_per_frame\": {},",
        fmt_f(r.slow_bridge_total as f64 / nf)
    );
    let _ = writeln!(out, "    \"plain_host_xfer_total\": {},", r.plain_bridge_total);
    let _ = writeln!(
        out,
        "    \"plain_host_xfer_per_frame\": {},",
        fmt_f(r.plain_bridge_total as f64 / nf)
    );
    let _ = writeln!(out, "    \"host_to_guest_va8_total\": {},", r.host_to_guest_total);
    let _ = writeln!(
        out,
        "    \"host_to_guest_va8_per_frame\": {},",
        fmt_f(r.host_to_guest_total as f64 / nf)
    );
    let _ = writeln!(out, "    \"d3d12_ecl_total\": {},", r.d3d12_ecl_total);
    let _ = writeln!(
        out,
        "    \"d3d12_ecl_per_frame\": {},",
        fmt_f(r.d3d12_ecl_total as f64 / nf)
    );
    let _ = writeln!(out, "    \"d3d12_submit_cbs_total\": {},", r.d3d12_submit_cbs_total);
    let _ = writeln!(
        out,
        "    \"d3d12_submit_cbs_per_frame\": {}",
        fmt_f(r.d3d12_submit_cbs_total as f64 / nf)
    );
    let _ = writeln!(out, "  }},");

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(gp) = &r.gpu_passes {
        let _ = writeln!(out, "  \"gpu_passes\": {{");
        let _ = writeln!(out, "    \"frames\": {},", gp.frames);
        let _ = writeln!(
            out,
            "    \"timing_resolution\": {},",
            json_quote(gp.timing_resolution)
        );
        let _ = writeln!(out, "    \"lists_per_frame\": {},", fmt_f(gp.lists_per_frame));
        let _ = writeln!(out, "    \"busy_ms\": {},", fmt_f(gp.busy_ms));
        let _ = writeln!(out, "    \"idle_in_list_ms\": {},", fmt_f(gp.idle_in_list_ms));
        let _ = writeln!(out, "    \"idle_list_start_ms\": {},", fmt_f(gp.idle_list_start_ms));
        let _ = writeln!(
            out,
            "    \"idle_by_barrier_ms\": [{}, {}, {}],",
            fmt_f(gp.idle_by_barrier_ms[0]),
            fmt_f(gp.idle_by_barrier_ms[1]),
            fmt_f(gp.idle_by_barrier_ms[2])
        );
        let _ = writeln!(out, "    \"bad\": {},", gp.bad);
        let _ = writeln!(out, "    \"overflow\": {},", gp.overflow);
        let _ = writeln!(out, "    \"no_slice\": {},", gp.no_slice);
        let _ = writeln!(
            out,
            "    \"mixed_encoder_count_per_frame\": {},",
            fmt_f(gp.mixed_encoder_count_per_frame)
        );
        let _ = writeln!(
            out,
            "    \"mixed_encoder_dur_ms\": {},",
            fmt_f(gp.mixed_encoder_dur_ms)
        );
        let _ = writeln!(out, "    \"by_kind\": [");
        for (i, k) in gp.by_kind.iter().enumerate() {
            let comma = if i + 1 < gp.by_kind.len() { "," } else { "" };
            let _ = writeln!(
                out,
                "      {{\"kind\":{},\"dur_ms\":{},\"excl_ms\":{},\"idle_ms\":{},\"count_per_frame\":{}}}{comma}",
                json_quote(k.kind),
                fmt_f(k.dur_ms),
                fmt_f(k.excl_ms),
                fmt_f(k.idle_ms),
                fmt_f(k.count_per_frame),
            );
        }
        let _ = writeln!(out, "    ],");
        let _ = writeln!(out, "    \"top_passes\": [");
        for (i, p) in gp.top_passes.iter().enumerate() {
            let comma = if i + 1 < gp.top_passes.len() { "," } else { "" };
            let _ = write!(
                out,
                "      {{\"list_ord\":{},\"enc_ord\":{},\"kind\":{},\"w\":{},\"h\":{},\"dur_ms\":{},\"excl_ms\":{},\"idle_ms\":{},\"count_per_frame\":{},\"mean_us\":{},\"draws\":{},\"dispatches\":{},\"icb\":{},\"mixed\":{},\"attribution\":{},\"contributors\":",
                p.list_ord,
                p.enc_ord,
                json_quote(p.kind),
                p.w,
                p.h,
                fmt_f(p.dur_ms),
                fmt_f(p.excl_ms),
                fmt_f(p.idle_ms),
                fmt_f(p.count_per_frame),
                fmt_f(p.mean_us),
                fmt_f(p.draws),
                fmt_f(p.dispatches),
                fmt_f(p.icb),
                p.mixed,
                json_quote(p.attribution),
            );
            write_pass_contributors_json(&mut out, &p.contributors);
            let _ = writeln!(out, "}}{comma}");
        }
        let _ = writeln!(out, "    ],");
        let _ = writeln!(out, "    \"top_shaders\": [");
        for (i, sh) in gp.top_shaders.iter().enumerate() {
            let comma = if i + 1 < gp.top_shaders.len() { "," } else { "" };
            let tag_json = match sh.tag {
                Some(t) => json_quote(t),
                None => "null".to_string(),
            };
            let _ = write!(
                out,
                "      {{\"kind\":{},\"shader_key\":{},\"group_key\":{},\"tag\":{tag_json},\"mixed\":{},\"attribution\":{},\"contributor_count\":{},\"w\":{},\"h\":{},\"dur_ms\":{},\"excl_ms\":{},\"pct\":{},\"count_per_frame\":{},\"mean_us\":{},\"draws\":{},\"dispatches\":{},\"icb\":{},\"contributors\":",
                json_quote(sh.kind),
                json_quote(&format!("{:016x}", sh.shader_key)),
                json_quote(&format!("{:016x}", sh.group_key)),
                sh.mixed,
                json_quote(sh.attribution),
                sh.contributor_count,
                sh.w,
                sh.h,
                fmt_f(sh.dur_ms),
                fmt_f(sh.excl_ms),
                fmt_f(sh.pct),
                fmt_f(sh.count_per_frame),
                fmt_f(sh.mean_us),
                fmt_f(sh.draws),
                fmt_f(sh.dispatches),
                fmt_f(sh.icb),
            );
            write_pass_contributors_json(&mut out, &sh.contributors);
            let _ = writeln!(out, "}}{comma}");
        }
        let _ = writeln!(out, "    ],");
        let _ = writeln!(out, "    \"by_contributor\": [");
        for (i, c) in gp.by_contributor.iter().enumerate() {
            let comma = if i + 1 < gp.by_contributor.len() { "," } else { "" };
            let _ = write!(out, "      {{\"contrib_id\":{},\"key\":", c.contrib_id);
            write_contributor_key_json(&mut out, &c.key);
            let _ = writeln!(
                out,
                ",\"exclusive_dur_ms\":{},\"exclusive_excl_ms\":{},\"exclusive_enc_per_frame\":{},\"mixed_encoder_dur_ms\":{},\"mixed_encoder_excl_ms\":{},\"mixed_enc_per_frame\":{},\"exclusive_draws_per_frame\":{},\"exclusive_dispatches_per_frame\":{},\"exclusive_icb_per_frame\":{},\"mixed_draws_per_frame\":{},\"mixed_dispatches_per_frame\":{},\"mixed_icb_per_frame\":{},\"total_draws_per_frame\":{},\"total_dispatches_per_frame\":{},\"total_icb_per_frame\":{}}}{comma}",
                fmt_f(c.exclusive_dur_ms),
                fmt_f(c.exclusive_excl_ms),
                fmt_f(c.exclusive_enc_per_frame),
                fmt_f(c.mixed_encoder_dur_ms),
                fmt_f(c.mixed_encoder_excl_ms),
                fmt_f(c.mixed_enc_per_frame),
                fmt_f(c.exclusive_draws_per_frame),
                fmt_f(c.exclusive_dispatches_per_frame),
                fmt_f(c.exclusive_icb_per_frame),
                fmt_f(c.mixed_draws_per_frame),
                fmt_f(c.mixed_dispatches_per_frame),
                fmt_f(c.mixed_icb_per_frame),
                fmt_f(c.total_draws_per_frame),
                fmt_f(c.total_dispatches_per_frame),
                fmt_f(c.total_icb_per_frame),
            );
        }
        let _ = writeln!(out, "    ],");
        let _ = writeln!(out, "    \"submits\": [");
        for (i, sb) in gp.submits.iter().enumerate() {
            let comma = if i + 1 < gp.submits.len() { "," } else { "" };
            let _ = writeln!(
                out,
                "      {{\"list_ord\":{},\"queue\":{},\"wait\":{},\"count_per_frame\":{},\"ecl_to_commit_us\":{},\"commit_to_start_us\":{},\"idle_ms\":{},\"commit_vs_idle_us\":{}}}{comma}",
                sb.list_ord,
                sb.queue,
                sb.wait,
                fmt_f(sb.count_per_frame),
                fmt_f(sb.ecl_to_commit_us),
                fmt_f(sb.commit_to_start_us),
                fmt_f(sb.idle_ms),
                fmt_f(sb.commit_vs_idle_us),
            );
        }
        let _ = writeln!(out, "    ]");
        let _ = writeln!(out, "  }},");
    } else {
        let _ = writeln!(out, "  \"gpu_passes\": null,");
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = writeln!(out, "  \"gpu_passes\": null,");

    if let Some(cp) = &r.cpu_profile {
        let _ = writeln!(out, "  \"cpu_profile\": {{");
        let _ = writeln!(out, "    \"rate_hz\": {},", cp.rate_hz);
        let _ = writeln!(out, "    \"sweeps\": {},", cp.sweeps);
        let _ = writeln!(out, "    \"total_samples\": {},", cp.total_samples);
        let _ = writeln!(out, "    \"aot_samples\": {},", cp.aot_samples);
        let _ = writeln!(out, "    \"host_samples\": {},", cp.host_samples);
        let _ = writeln!(out, "    \"other_samples\": {},", cp.other_samples);
        let _ = writeln!(out, "    \"first_ts_ns\": {},", cp.first_ts_ns);
        let _ = writeln!(out, "    \"last_ts_ns\": {},", cp.last_ts_ns);
        let _ = writeln!(out, "    \"aot_modules\": [");
        #[cfg(target_arch = "aarch64")]
        for (i, m) in cp.aot_modules.iter().enumerate() {
            let comma = if i + 1 < cp.aot_modules.len() { "," } else { "" };
            let _ = writeln!(
                out,
                "      {{\"module\":{},\"aot_file\":{},\"key_id\":{},\"format_version\":{},\"image_hash\":{},\"image_base\":{},\"image_size\":{},\"codegen_hash\":{},\"knobs\":{}}}{comma}",
                json_quote(&m.module),
                json_quote(&m.aot_file),
                json_quote(&format!("{:016x}", m.key_id)),
                m.format_version,
                json_quote(&format!("{:016x}:{:016x}", m.image_hash[0], m.image_hash[1])),
                json_quote(&format!("{:#x}", m.image_base)),
                json_quote(&format!("{:#x}", m.image_size)),
                json_quote(&format!("{:016x}", m.codegen_hash)),
                json_quote(&format!("{:016x}", m.knobs)),
            );
        }
        let _ = writeln!(out, "    ],");
        let _ = writeln!(out, "    \"by_module\": [");
        for (i, (m, cnt, pct)) in cp.by_module.iter().enumerate() {
            let comma = if i + 1 < cp.by_module.len() { "," } else { "" };
            let _ = writeln!(
                out,
                "      {{\"module\":{},\"samples\":{},\"pct\":{}}}{comma}",
                json_quote(m),
                cnt,
                fmt_f(*pct),
            );
        }
        let _ = writeln!(out, "    ],");
        let _ = writeln!(out, "    \"top_sites\": [");
        for (i, site) in cp.top_sites.iter().enumerate() {
            let comma = if i + 1 < cp.top_sites.len() { "," } else { "" };
            out.push_str("      ");
            write_sampled_site_json(&mut out, site);
            let _ = writeln!(out, "{comma}");
        }
        let _ = writeln!(out, "    ],");
        let _ = writeln!(out, "    \"top_host\": [");
        for (i, h) in cp.top_host.iter().enumerate() {
            let comma = if i + 1 < cp.top_host.len() { "," } else { "" };
            let _ = writeln!(
                out,
                "      {{\"symbol\":{},\"samples\":{},\"pct\":{}}}{comma}",
                json_quote(&h.symbol),
                h.samples,
                fmt_f(h.pct),
            );
        }
        let _ = writeln!(out, "    ]");
        let _ = writeln!(out, "  }},");
    } else {
        let _ = writeln!(out, "  \"cpu_profile\": null,");
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(pl) = &r.pipeline_lifecycle {
        let _ = writeln!(out, "  \"pipeline_lifecycle\": {{");
        let _ = writeln!(out, "    \"total_recorded\": {},", pl.total_recorded);
        let _ = writeln!(out, "    \"dropped_overflow\": {},", pl.dropped_overflow);
        let _ = writeln!(out, "    \"in_window_builds\": {},", pl.in_window_builds);
        let _ = writeln!(out, "    \"in_window_first_uses\": {},", pl.in_window_first_uses);
        let _ = writeln!(out, "    \"compiled_count\": {},", pl.compiled_count);
        let _ = writeln!(out, "    \"archive_hit_count\": {},", pl.archive_hit_count);
        let _ = writeln!(out, "    \"memory_hit_count\": {},", pl.memory_hit_count);
        let _ = writeln!(out, "    \"in_flight_wait_count\": {},", pl.in_flight_wait_count);
        let _ = writeln!(out, "    \"tbuf_respec_count\": {},", pl.tbuf_respec_count);
        let _ = writeln!(out, "    \"lazy_icb_count\": {},", pl.lazy_icb_count);
        let _ = writeln!(out, "    \"critical_builds\": {},", pl.critical_builds);
        let _ = writeln!(out, "    \"critical_compiled\": {},", pl.critical_compiled);
        let _ = writeln!(out, "    \"critical_compile_ms\": {},", fmt_f(pl.critical_compile_ms));
        let _ = writeln!(out, "    \"critical_wait_ms\": {},", fmt_f(pl.critical_wait_ms));
        let _ = writeln!(out, "    \"critical_archive_hits\": {},", pl.critical_archive_hits);
        let _ = writeln!(out, "    \"critical_tbuf_respecs\": {},", pl.critical_tbuf_respecs);
        let _ = writeln!(out, "    \"critical_lazy_icbs\": {},", pl.critical_lazy_icbs);
        let _ = writeln!(out, "    \"worker_builds\": {},", pl.worker_builds);
        let _ = writeln!(out, "    \"worker_compiled\": {},", pl.worker_compiled);
        let _ = writeln!(out, "    \"worker_compile_ms\": {},", fmt_f(pl.worker_compile_ms));
        let _ = writeln!(out, "    \"worker_archive_hits\": {},", pl.worker_archive_hits);
        let _ = writeln!(out, "    \"events\": [");
        for (i, c) in pl.events.iter().enumerate() {
            let comma = if i + 1 < pl.events.len() { "," } else { "" };
            out.push_str("      ");
            write_pipeline_event_json(&mut out, c);
            let _ = writeln!(out, "{comma}");
        }
        let _ = writeln!(out, "    ]");
        let _ = writeln!(out, "  }},");
    } else {
        let _ = writeln!(out, "  \"pipeline_lifecycle\": null,");
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = writeln!(out, "  \"pipeline_lifecycle\": null,");

    let _ = writeln!(out, "  \"correlated_frames\": [");
    for (i, cf) in r.correlated_frames.iter().enumerate() {
        let comma = if i + 1 < r.correlated_frames.len() { "," } else { "" };
        let _ = write!(
            out,
            "    {{\"frame\":{},\"host_start_ts_ns\":{},\"host_end_ts_ns\":{},\"dt_ms\":{},\"present_ms\":{},\"cpu_non_present_ms\":{},\"gpu_busy_ms\":{},\"cs_encode_ms\":{},\"cs_flush_wait_ms\":{},\"lse2_traps\":{},\"lse2_patched\":{},\"lse2_repeat\":{},\"cpu\":",
            cf.frame.frame,
            cf.frame.host_start_ts_ns,
            cf.frame.host_end_ts_ns,
            fmt_f(cf.frame.dt_ms),
            fmt_f(cf.frame.present_ms),
            fmt_f(cf.frame.cpu_non_present_ms),
            fmt_f(cf.frame.gpu_busy_ms),
            fmt_f(cf.frame.cs_encode_ms),
            fmt_f(cf.frame.cs_flush_wait_ms),
            cf.frame.lse2_traps,
            cf.frame.lse2_patched,
            cf.frame.lse2_repeat,
        );
        if let Some(c) = &cf.cpu {
            let _ = write!(
                out,
                "{{\"sweeps\":{},\"total_samples\":{},\"aot_samples\":{},\"host_samples\":{},\"other_samples\":{},\"first_ts_ns\":{},\"last_ts_ns\":{},\"top_sites\":[",
                c.sweeps, c.total_samples, c.aot_samples, c.host_samples, c.other_samples, c.first_ts_ns, c.last_ts_ns
            );
            for (si, site) in c.top_sites.iter().take(6).enumerate() {
                if si > 0 {
                    out.push(',');
                }
                write_sampled_site_json(&mut out, site);
            }
            out.push_str("],\"top_host\":[");
            for (hi, h) in c.top_host.iter().take(4).enumerate() {
                if hi > 0 {
                    out.push(',');
                }
                let _ = write!(
                    out,
                    "{{\"symbol\":{},\"samples\":{},\"pct\":{}}}",
                    json_quote(&h.symbol),
                    h.samples,
                    fmt_f(h.pct)
                );
            }
            out.push_str("]}");
        } else {
            out.push_str("null");
        }
        out.push_str(",\"gpu_submits\":[");
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        for (si, sub) in cf.gpu_submits.iter().enumerate() {
            if si > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"submit_seq\":{},\"list_ord\":{},\"queue\":{},\"wait\":{},\"ecl_ts_ns\":{},\"commit_ts_ns\":{},\"gpu_start_ts_ns\":{},\"gpu_end_ts_ns\":{},\"gpu_busy_us\":{},\"gpu_idle_in_list_us\":{},\"list_gap_us\":{},\"encoders\":[",
                sub.submit_seq,
                sub.list_ord,
                sub.queue,
                sub.wait,
                sub.ecl_ts_ns,
                sub.commit_ts_ns,
                sub.gpu_start_ts_ns,
                sub.gpu_end_ts_ns,
                fmt_f(sub.gpu_busy_us),
                fmt_f(sub.gpu_idle_in_list_us),
                fmt_f(sub.list_gap_us),
            );
            for (ei, enc) in sub.encoders.iter().enumerate() {
                if ei > 0 {
                    out.push(',');
                }
                let _ = write!(
                    out,
                    "{{\"enc_ord\":{},\"kind\":{},\"sync\":{},\"w\":{},\"h\":{},\"start_ts_ns\":{},\"end_ts_ns\":{},\"dur_us\":{},\"excl_us\":{},\"gap_us\":{},\"draws\":{},\"dispatches\":{},\"icb\":{},\"mixed\":{},\"contributors\":",
                    enc.enc_ord,
                    json_quote(enc.kind),
                    enc.sync,
                    enc.w,
                    enc.h,
                    enc.start_ts_ns,
                    enc.end_ts_ns,
                    fmt_f(enc.dur_us),
                    fmt_f(enc.excl_us),
                    fmt_f(enc.gap_us),
                    enc.draws,
                    enc.dispatches,
                    enc.icb,
                    enc.mixed,
                );
                write_pass_contributors_json(&mut out, &enc.contributors);
                out.push('}');
            }
            out.push_str("]}");
        }
        out.push_str("],\"pipeline_events\":[");
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        for (pi, pe) in cf.pipeline_events.iter().enumerate() {
            if pi > 0 {
                out.push(',');
            }
            write_pipeline_event_json(&mut out, pe);
        }
        let _ = writeln!(out, "]}}{comma}");
    }
    let _ = writeln!(out, "  ],");

    let _ = writeln!(out, "  \"frames\": [");
    for (i, f) in r.frames.iter().enumerate() {
        let comma = if i + 1 < r.frames.len() { "," } else { "" };
        let _ = writeln!(
            out,
            "    {{\"frame\":{},\"elapsed_ms\":{},\"host_start_ts_ns\":{},\"host_end_ts_ns\":{},\"dt_ms\":{},\"present_ms\":{},\"cpu_non_present_ms\":{},\"sync\":{},\"captured\":{},\"gpu_busy_ms\":{},\"cs_encode_ms\":{},\"cs_flush_wait_ms\":{},\"cpu_main_ms\":{},\"cpu_render_ms\":{},\"cpu_submit_ms\":{},\"cpu_jobs_ms\":{},\"cpu_other_ms\":{},\"aot_misses\":{},\"jit_compiles\":{},\"jit_compile_ms\":{},\"slow_bridge_calls\":{},\"plain_bridge_calls\":{},\"d3d12_ecl_calls\":{},\"lse2_traps\":{},\"lse2_patched\":{},\"lse2_repeat\":{}}}{comma}",
            f.frame,
            fmt_f(f.elapsed_ms),
            f.host_start_ts_ns,
            f.host_end_ts_ns,
            fmt_f(f.dt_ms),
            fmt_f(f.present_ms),
            fmt_f(f.cpu_non_present_ms),
            f.sync,
            f.captured,
            fmt_f(f.gpu_busy_ms),
            fmt_f(f.cs_encode_ms),
            fmt_f(f.cs_flush_wait_ms),
            fmt_f(f.role_cpu_ms[ThreadRole::Main.index()]),
            fmt_f(f.role_cpu_ms[ThreadRole::Render.index()]),
            fmt_f(f.role_cpu_ms[ThreadRole::Submit.index()]),
            fmt_f(f.role_cpu_ms[ThreadRole::Jobs.index()]),
            fmt_f(
                f.role_cpu_ms[ThreadRole::Io.index()]
                    + f.role_cpu_ms[ThreadRole::Audio.index()]
                    + f.role_cpu_ms[ThreadRole::Other.index()]
            ),
            f.aot_misses,
            f.jit_compiles,
            fmt_f(f.jit_compile_ms),
            f.slow_bridge_calls,
            f.plain_bridge_calls,
            f.d3d12_ecl_calls,
            f.lse2_traps,
            f.lse2_patched,
            f.lse2_repeat,
        );
    }
    let _ = writeln!(out, "  ]");
    out.push_str("}\n");
    out
}

fn json_quote(s: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_range_parsing_and_membership() {
        let r1 = FrameRange::parse("100..400").unwrap();
        assert_eq!(r1, FrameRange { start: 100, end_exclusive: Some(400) });
        assert!(!r1.contains(99));
        assert!(r1.contains(100));
        assert!(r1.contains(399));
        assert!(r1.is_last_frame(399));
        assert!(!r1.contains(400));

        let r2 = FrameRange::parse("50..=75").unwrap();
        assert_eq!(r2, FrameRange { start: 50, end_exclusive: Some(76) });
        assert!(r2.contains(75));
        assert!(r2.is_last_frame(75));
        assert!(!r2.contains(76));

        let r3 = FrameRange::parse("200..").unwrap();
        assert_eq!(r3, FrameRange { start: 200, end_exclusive: None });
        assert!(r3.contains(10_000));
        assert!(!r3.is_last_frame(10_000));

        let r4 = FrameRange::parse("..50").unwrap();
        assert_eq!(r4, FrameRange { start: 1, end_exclusive: Some(50) });

        assert!(FrameRange::parse("0..10").is_err());
        assert!(FrameRange::parse("10..10").is_err());
        assert!(FrameRange::parse("20..10").is_err());
        assert!(FrameRange::parse("10..=").is_err());
        assert!(FrameRange::parse("bad").is_err());
    }

    #[test]
    fn thread_role_classification_is_generic() {
        assert_eq!(
            classify_thread_role(HOST_CS_TID, "d3d12-metal-cs", 0, 1, 0x100, 0x1c8, 0x1fc, true),
            ThreadRole::Submit
        );
        assert_eq!(
            classify_thread_role(0x100, "", 0x140001000, 1, 0x100, 0x1c8, 0x1fc, false),
            ThreadRole::Main
        );
        assert_eq!(
            classify_thread_role(0x1c8, "InternalRenderThread", 0x140002000, 1, 0x100, 0x1c8, 0x1fc, false),
            ThreadRole::Render
        );
        assert_eq!(
            classify_thread_role(0x1fc, "Submit Thread", 0x140003000, 2, 0x100, 0x1c8, 0x1fc, false),
            ThreadRole::Submit
        );
        assert_eq!(
            classify_thread_role(0x208, "Physics Worker 0", 0x140004000, 8, 0x100, 0x1c8, 0x1fc, false),
            ThreadRole::Jobs
        );
        // Unnamed worker pool (3+ threads sharing same guest start_address) -> Jobs.
        assert_eq!(
            classify_thread_role(0x210, "", 0x140005000, 6, 0x100, 0x1c8, 0x1fc, false),
            ThreadRole::Jobs
        );
        assert_eq!(
            classify_thread_role(0x1bc, "Archive Resolve IO", 0x140006000, 1, 0x100, 0x1c8, 0x1fc, false),
            ThreadRole::Io
        );
        assert_eq!(
            classify_thread_role(0x238, "Audio Mixer", 0x140007000, 1, 0x100, 0x1c8, 0x1fc, false),
            ThreadRole::Audio
        );
    }

    #[test]
    fn limiter_diagnosis_and_json_summary_roundtrip() {
        let mut st = BreakdownState {
            path: PathBuf::from("/tmp/test_breakdown.json"),
            range: FrameRange::parse("10..12").unwrap(),
            pc_sample_hz: 0,
            exe: "TestGame.exe".to_string(),
            game_dir: "/tmp/game".to_string(),
            manifest: "games/test/game.toml".to_string(),
            first_ts_ns: Some(0),
            prev: None,
            window_started: true,
            finalizing: false,
            written: false,
            present_tid: 0x1c8,
            submit_tid: 0x1fc,
            frames: vec![
                FrameRecord {
                    frame: 10,
                    elapsed_ms: 100.0,
                    host_start_ts_ns: 1_000_000_000,
                    host_end_ts_ns: 1_016_600_000,
                    dt_ms: 16.6,
                    present_ms: 12.0,
                    cpu_non_present_ms: 4.6,
                    sync: 1,
                    captured: false,
                    gpu_busy_ms: 3.1,
                    cs_encode_ms: 2.2,
                    cs_flush_wait_ms: 0.4,
                    role_cpu_ms: [1.0, 2.5, 2.0, 0.8, 0.0, 0.2, 0.0],
                    aot_misses: 0,
                    jit_compiles: 0,
                    jit_compile_ms: 0.0,
                    aot_kills: 0,
                    interp_fast_steps: 0,
                    interp_generic_steps: 0,
                    aot_insns: 1_000_000,
                    runtime_jit_insns: 0,
                    slow_bridge_calls: 120,
                    plain_bridge_calls: 450,
                    host_to_guest_calls: 15,
                    d3d12_ecl_calls: 4,
                    d3d12_submit_cbs: 8,
                    lse2_traps: 0,
                    lse2_patched: 0,
                    lse2_repeat: 0,
                    fg_generated: 0,
                    fg_skipped_reset: 0,
                    fg_skipped_no_guide: 0,
                    fg_skipped_size: 0,
                },
                FrameRecord {
                    frame: 11,
                    elapsed_ms: 116.8,
                    host_start_ts_ns: 1_016_600_000,
                    host_end_ts_ns: 1_033_400_000,
                    dt_ms: 16.8,
                    present_ms: 12.2,
                    cpu_non_present_ms: 4.6,
                    sync: 1,
                    captured: true,
                    gpu_busy_ms: 3.3,
                    cs_encode_ms: 2.4,
                    cs_flush_wait_ms: 0.5,
                    role_cpu_ms: [1.1, 2.6, 2.1, 0.9, 0.0, 0.2, 0.0],
                    aot_misses: 0,
                    jit_compiles: 0,
                    jit_compile_ms: 0.0,
                    aot_kills: 0,
                    interp_fast_steps: 0,
                    interp_generic_steps: 0,
                    aot_insns: 1_000_000,
                    runtime_jit_insns: 0,
                    slow_bridge_calls: 122,
                    plain_bridge_calls: 460,
                    host_to_guest_calls: 16,
                    d3d12_ecl_calls: 4,
                    d3d12_submit_cbs: 8,
                    lse2_traps: 0,
                    lse2_patched: 0,
                    lse2_repeat: 0,
                    fg_generated: 0,
                    fg_skipped_reset: 0,
                    fg_skipped_no_guide: 0,
                    fg_skipped_size: 0,
                },
            ],
            thread_accums: HashMap::from([(
                0x1c8,
                ThreadAccum {
                    tid: 0x1c8,
                    name: "RenderThread".to_string(),
                    role: Some(ThreadRole::Render),
                    user_100ns: 45_000,
                    kernel_100ns: 6_000,
                },
            )]),
            host_tid_map: HashMap::new(),
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            gpu_passes: None,
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            pipeline_lifecycle: None,
            cpu_profile: None,
        };
        let rep = build_report(&st, None, None);
        assert_eq!(rep.limiter.primary, "present_pacing");
        assert_eq!(rep.frame_count, 2);
        assert!((rep.aot_hit_pct - 100.0).abs() < 1e-6);

        let json = render_json(&rep);
        assert!(json.contains("\"schema_version\": 1"));
        assert!(json.contains("\"clock_domain\": \"mach_absolute_time_ns\""));
        assert!(json.contains("\"primary\": \"present_pacing\""));
        assert!(json.contains("\"captured_frames\": 1"));
        assert!(json.contains("\"captured\":false"));
        assert!(json.contains("\"captured\":true"));
        assert!(json.contains("\"slow_host_xfer_total\": 242"));
        assert!(json.contains("\"plain_host_xfer_total\": 910"));

        let sum = render_summary(&rep);
        assert!(sum.contains("Primary Limiter: [present_pacing]"));
        assert!(sum.contains("captured: 1"));
        assert!(sum.contains("RenderThread"));
        assert_eq!(
            summary_path_for(Path::new("/tmp/foo.json")),
            PathBuf::from("/tmp/foo.summary.txt")
        );

        // GPU-bound diagnosis case.
        st.frames[0].present_ms = 1.0;
        st.frames[0].cpu_non_present_ms = 15.6;
        st.frames[0].gpu_busy_ms = 16.0;
        st.frames[1].present_ms = 1.0;
        st.frames[1].cpu_non_present_ms = 15.8;
        st.frames[1].gpu_busy_ms = 16.2;
        let rep_gpu = build_report(&st, None, None);
        assert_eq!(rep_gpu.limiter.primary, "gpu_bound");
    }

    #[test]
    fn empty_window_formats_positive_zero_and_watchdog_flushes_open_ended_report() {
        let dir = std::env::temp_dir().join(format!("port_fb_watchdog_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let out_json = dir.join("breakdown.json");
        let out_summary = summary_path_for(&out_json);

        // Install an open-ended capture state with zero captured frames to exercise both
        // `-0.0` normalization and watchdog flushing before `libc::_exit`.
        {
            let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
            *g = Some(BreakdownState {
                path: out_json.clone(),
                range: FrameRange::default(),
                pc_sample_hz: 0,
                exe: "WatchdogTest.exe".to_string(),
                game_dir: "/tmp/game".to_string(),
                manifest: String::new(),
                first_ts_ns: None,
                prev: None,
                window_started: false,
                finalizing: false,
                written: false,
                present_tid: 0,
                submit_tid: 0,
                frames: Vec::new(),
                thread_accums: HashMap::new(),
                host_tid_map: HashMap::new(),
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                gpu_passes: None,
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                pipeline_lifecycle: None,
                cpu_profile: None,
            });
        }

        flush_for_watchdog();

        let json = std::fs::read_to_string(&out_json).expect("watchdog must flush breakdown json");
        let summary =
            std::fs::read_to_string(&out_summary).expect("watchdog must flush breakdown summary");
        assert!(json.contains("\"frame_count\": 0"));
        assert!(json.contains("\"wall_ms_total\": 0.0000"));
        assert!(json.contains("\"jit_compile_ms_total\": 0.0000"));
        assert!(!json.contains("-0.0"), "JSON must never emit -0.0: {json}");
        assert!(!summary.contains("-0.0"), "summary must never emit -0.0: {summary}");
        assert!(summary.contains("Primary Limiter: [insufficient_frames]"));

        // Second watchdog call is a no-op once written.
        flush_for_watchdog();

        {
            let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
            *g = None;
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn provisional_crash_hook_does_not_truncate_capture_window() {
        let dir = std::env::temp_dir().join(format!("port_fb_provisional_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let out_json = dir.join("breakdown.json");

        let make_frame = |frame: u32| FrameRecord {
            frame,
            elapsed_ms: frame as f64 * 16.0,
            dt_ms: 16.0,
            present_ms: 1.0,
            cpu_non_present_ms: 15.0,
            sync: 0,
            gpu_busy_ms: 3.0,
            ..Default::default()
        };

        {
            let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
            *g = Some(BreakdownState {
                path: out_json.clone(),
                range: FrameRange::default(),
                pc_sample_hz: 0,
                exe: "ProvisionalTest.exe".to_string(),
                game_dir: "/tmp/game".to_string(),
                manifest: String::new(),
                first_ts_ns: Some(0),
                prev: None,
                window_started: true,
                finalizing: false,
                written: false,
                present_tid: 0,
                submit_tid: 0,
                frames: vec![make_frame(2)],
                thread_accums: HashMap::new(),
                host_tid_map: HashMap::new(),
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                gpu_passes: None,
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                pipeline_lifecycle: None,
                cpu_profile: None,
            });
        }

        // Provisional crash-report flush writes current data without setting `written`/`finalizing`.
        write_on_exit_inner(false);
        let prov_json = std::fs::read_to_string(&out_json).expect("provisional json written");
        assert!(prov_json.contains("\"frame_count\": 1"));

        // Guest resumes after exception filter and records another frame.
        {
            let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
            let st = g.as_mut().unwrap();
            assert!(!st.written, "provisional hook must not mark breakdown written");
            assert!(!st.finalizing, "provisional hook must not mark breakdown finalizing");
            st.frames.push(make_frame(3));
        }

        // Real terminal exit finalizes and overwrites with all captured frames.
        write_on_exit_inner(true);
        let final_json = std::fs::read_to_string(&out_json).expect("final json written");
        assert!(final_json.contains("\"frame_count\": 2"));
        {
            let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
            assert!(g.as_ref().unwrap().written);
            *g = None;
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_thread_samples_preserves_exiting_and_short_lived_workers_without_double_counting() {
        use win32_rt::thread::RetiredThreadCpuSample;

        // Previous snapshot saw thread 0x200 at (k=10, u=20) and thread 0x300 at (k=5, u=10).
        let prev = HashMap::from([
            (0x200u32, ThreadCpuSample { kernel_100ns: 10, user_100ns: 20 }),
            (0x300u32, ThreadCpuSample { kernel_100ns: 5, user_100ns: 10 }),
        ]);

        // Between Presents:
        // - 0x200 ran to (k=15, u=50) and exited (no longer in live list).
        // - 0x300 is mid-exit (still in live at (k=8, u=30), also in retired at (k=9, u=35)).
        // - 0x400 was created AND exited between Presents at (k=4, u=40).
        let live = vec![(
            0x300u32,
            "RenderWorker".to_string(),
            0x1400_1000,
            false,
            ThreadCpuSample { kernel_100ns: 8, user_100ns: 30 },
        )];
        let retired = vec![
            RetiredThreadCpuSample {
                tid: 0x200,
                name: "JobWorker0".to_string(),
                start_address: 0x1400_2000,
                kernel_100ns: 15,
                user_100ns: 50,
            },
            RetiredThreadCpuSample {
                tid: 0x300,
                name: "RenderWorker".to_string(),
                start_address: 0x1400_1000,
                kernel_100ns: 9,
                user_100ns: 35,
            },
            RetiredThreadCpuSample {
                tid: 0x400,
                name: "ShortIoLoader".to_string(),
                start_address: 0x1400_3000,
                kernel_100ns: 4,
                user_100ns: 40,
            },
        ];

        let (cur_map, meta) = merge_thread_samples(live, retired);
        assert_eq!(meta.len(), 3);
        // 0x200 and 0x400 already left `THREADS`, so `cur_map` omits them; 0x300 is still in
        // `live`, so `cur_map` retains its merged terminal sample (9, 35) to prevent double count.
        assert!(!cur_map.contains_key(&0x200));
        assert!(!cur_map.contains_key(&0x400));
        assert_eq!(cur_map.get(&0x300).map(|s| (s.kernel_100ns, s.user_100ns)), Some((9, 35)));

        let delta_of = |tid: u32| -> (u64, u64) {
            let sample = meta.iter().find(|e| e.0 == tid).unwrap().4;
            let p = prev.get(&tid).copied().unwrap_or_default();
            (
                sample.kernel_100ns.saturating_sub(p.kernel_100ns),
                sample.user_100ns.saturating_sub(p.user_100ns),
            )
        };
        assert_eq!(delta_of(0x200), (5, 30), "exited observed thread must keep terminal delta");
        assert_eq!(delta_of(0x300), (4, 25), "live+retired overlap must merge monotonically once");
        assert_eq!(delta_of(0x400), (4, 40), "short-lived thread must contribute full lifetime");
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn correlated_cpu_gpu_and_pipeline_lifecycle_export_is_honest_and_valid_json() {
        use d3d12_metal::metal::passtiming::{
            ContributorPassSummary, EncoderTimelineRecord, PipelineStageKeys,
            PipelineVariantInputs, ShaderPassTiming,
        };
        use d3d12_metal::metal::pipeline::lifecycle::PipelineFirstUse;

        let ck_a = ContributorKey {
            shader_key: 0x1111_2222_3333_4444,
            tag: None,
            pso_kind: "compute",
            pso_uid: 101,
            portable_recipe_key: Some(0xa001),
            base_device_key: Some(0xb001),
            device_key: Some(0xc001),
            stages: PipelineStageKeys { cs: Some(0xdead_1111_2222_3333_4444), ..Default::default() },
            stage_producers: d3d12_metal::metal::passtiming::PipelineStages {
                cs: Some(dxil_metal::ShaderProducer::NativeDxil),
                ..Default::default()
            },
            variant: PipelineVariantInputs {
                pin_tg: true,
                threadgroup: [8, 8, 1],
                immut_opt: true,
                ..Default::default()
            },
        };
        let ck_b = ContributorKey {
            shader_key: 0x5555_6666_7777_8888,
            tag: None,
            pso_kind: "compute",
            pso_uid: 102,
            portable_recipe_key: Some(0xa002),
            base_device_key: Some(0xb002),
            device_key: Some(0xc002),
            stages: PipelineStageKeys { cs: Some(0xbeef_5555_6666_7777_8888), ..Default::default() },
            stage_producers: Default::default(),
            variant: PipelineVariantInputs {
                tbuf_has_read: true,
                tbuf_read_mask: 0x7,
                tbuf_spec_gen: 1,
                ..Default::default()
            },
        };
        let c_a = PassContributorSummary {
            contrib_id: 20,
            key: ck_a.clone(),
            draws: 0.0,
            dispatches: 40.0,
            icb: 0.0,
            draws_per_frame: 0.0,
            dispatches_per_frame: 40.0,
            icb_per_frame: 0.0,
        };
        let c_b = PassContributorSummary {
            contrib_id: 21,
            key: ck_b.clone(),
            draws: 0.0,
            dispatches: 21.0,
            icb: 0.0,
            draws_per_frame: 0.0,
            dispatches_per_frame: 21.0,
            icb_per_frame: 0.0,
        };
        let gpu_snap = PassTimingSnapshot {
            frames: 1,
            timing_resolution: "encoder_boundary",
            lists_per_frame: 1.0,
            busy_ms: 2.15,
            mixed_encoder_count_per_frame: 1.0,
            mixed_encoder_dur_ms: 2.15,
            top_shaders: vec![ShaderPassTiming {
                kind: "compute",
                shader_key: 0,
                group_key: 0x9999_8888_7777_6666,
                tag: None,
                mixed: true,
                attribution: "mixed_encoder",
                contributor_count: 2,
                contributors: vec![c_a.clone(), c_b.clone()],
                w: 0,
                h: 0,
                dur_ms: 2.15,
                excl_ms: 2.15,
                pct: 100.0,
                count_per_frame: 1.0,
                mean_us: 2150.0,
                draws: 0.0,
                dispatches: 61.0,
                icb: 0.0,
            }],
            by_contributor: vec![
                ContributorPassSummary {
                    contrib_id: 20,
                    key: ck_a.clone(),
                    exclusive_dur_ms: 0.0,
                    exclusive_excl_ms: 0.0,
                    exclusive_enc_per_frame: 0.0,
                    mixed_encoder_dur_ms: 2.15,
                    mixed_encoder_excl_ms: 2.15,
                    mixed_enc_per_frame: 1.0,
                    exclusive_draws_per_frame: 0.0,
                    exclusive_dispatches_per_frame: 0.0,
                    exclusive_icb_per_frame: 0.0,
                    mixed_draws_per_frame: 0.0,
                    mixed_dispatches_per_frame: 40.0,
                    mixed_icb_per_frame: 0.0,
                    total_draws_per_frame: 0.0,
                    total_dispatches_per_frame: 40.0,
                    total_icb_per_frame: 0.0,
                },
            ],
            submit_timeline: vec![SubmitTimelineRecord {
                frame: 50,
                submit_seq: 901,
                list_ord: 0,
                queue: 0,
                wait: 0,
                ecl_ts_ns: 5_000_000_000,
                commit_ts_ns: 5_000_100_000,
                gpu_start_ts_ns: 5_000_200_000,
                gpu_end_ts_ns: 5_002_350_000,
                gpu_busy_us: 2150.0,
                gpu_idle_in_list_us: 0.0,
                list_gap_us: 0.0,
                encoders: vec![EncoderTimelineRecord {
                    enc_ord: 0,
                    kind: "compute",
                    sync: 1,
                    w: 0,
                    h: 0,
                    start_ts_ns: 5_000_200_000,
                    end_ts_ns: 5_002_350_000,
                    dur_us: 2150.0,
                    excl_us: 2150.0,
                    gap_us: 0.0,
                    draws: 0,
                    dispatches: 61,
                    icb: 0,
                    mixed: true,
                    contributors: vec![c_a, c_b],
                }],
            }],
            ..Default::default()
        };

        let pipe_snap = PipelineLifecycleSnapshot {
            window_start_frame: 50,
            window_end_frame: Some(51),
            total_recorded: 2,
            dropped_overflow: 0,
            in_window_builds: 2,
            in_window_first_uses: 2,
            compiled_count: 2,
            tbuf_respec_count: 1,
            events: vec![
                PipelineLifecycleEvent {
                    event_seq: 1,
                    pso_uid: 101,
                    contrib_id: 20,
                    contributor: ck_a,
                    reason: PipelineBuildReason::Create,
                    outcome: CacheOutcomeKind::Compiled,
                    request_frame: 50,
                    ready_frame: 50,
                    request_ts_ns: 4_995_000_000,
                    ready_ts_ns: 4_997_000_000,
                    total_us: 2000.0,
                    lookup_us: 10.0,
                    wait_us: 0.0,
                    compile_us: 1990.0,
                    caller_host_tid: 7002,
                    in_prewarm: false,
                    first_use: Some(PipelineFirstUse {
                        frame: 50,
                        submit_frame: 50,
                        ts_ns: 5_000_050_000,
                        queue: 0,
                        list_ord: 0,
                        caller_host_tid: 7001,
                    }),
                },
                PipelineLifecycleEvent {
                    event_seq: 2,
                    pso_uid: 102,
                    contrib_id: 21,
                    contributor: ck_b,
                    reason: PipelineBuildReason::TbufRespec,
                    outcome: CacheOutcomeKind::Compiled,
                    request_frame: 50,
                    ready_frame: 50,
                    request_ts_ns: 4_999_000_000,
                    ready_ts_ns: 4_999_900_000,
                    total_us: 900.0,
                    lookup_us: 5.0,
                    wait_us: 0.0,
                    compile_us: 895.0,
                    caller_host_tid: 7001,
                    in_prewarm: false,
                    first_use: Some(PipelineFirstUse {
                        frame: 50,
                        submit_frame: 50,
                        ts_ns: 4_999_950_000,
                        queue: 0,
                        list_ord: 0,
                        caller_host_tid: 7001,
                    }),
                },
            ],
            ..Default::default()
        };

        let site = x86_runtime::pc_sample::SampledSiteSummary {
            module: "synth.exe".to_string(),
            aot_file: "synth.exe-1234567890abcdef.aot".to_string(),
            key_id: 0x1234_5678_90ab_cdef,
            format_version: 9,
            image_hash: [0x1111, 0x2222],
            codegen_hash: 0x3333,
            knobs: 0x4444,
            block_rva: 0x1000,
            site_tag: "hot+0x34".to_string(),
            span_tag: "hot[0x30..0x40]".to_string(),
            span_kind: "guest_op".to_string(),
            guest_rva: Some(0x1005),
            guest_len: 5,
            op_index: Some(1),
            guest_count: 1,
            guest_form: "lock cmpxchg [rcx], edx".to_string(),
            guest_code: "Cmpxchg_rm32_r32".to_string(),
            arm64_word: Some(0x88ea_fc08),
            map_source: "aot_retranslate_verified".to_string(),
            samples: 12,
            pct: 100.0,
        };
        let mut by_frame = BTreeMap::new();
        by_frame.insert(
            50,
            x86_runtime::pc_sample::FrameCpuSampleSummary {
                frame: 50,
                sweeps: 4,
                total_samples: 12,
                aot_samples: 12,
                host_samples: 0,
                other_samples: 0,
                first_ts_ns: 4_998_000_000,
                last_ts_ns: 5_001_000_000,
                top_sites: vec![site.clone()],
                top_host: Vec::new(),
            },
        );
        let cpu_snap = PcSampleWindowSnapshot {
            rate_hz: 125,
            sweeps: 4,
            total_samples: 12,
            aot_samples: 12,
            host_samples: 0,
            other_samples: 0,
            first_ts_ns: 4_998_000_000,
            last_ts_ns: 5_001_000_000,
            #[cfg(target_arch = "aarch64")]
            aot_modules: Vec::new(),
            by_module: vec![("synth.exe".to_string(), 12, 100.0)],
            top_sites: vec![site],
            top_host: Vec::new(),
            by_frame,
        };

        let st = BreakdownState {
            path: PathBuf::from("/tmp/corr_test.json"),
            range: FrameRange::parse("50..51").unwrap(),
            pc_sample_hz: 125,
            exe: "synth.exe".to_string(),
            game_dir: "/tmp/game".to_string(),
            manifest: String::new(),
            first_ts_ns: Some(4_900_000_000),
            prev: None,
            window_started: true,
            finalizing: false,
            written: false,
            present_tid: 0x100,
            submit_tid: HOST_CS_TID,
            frames: vec![FrameRecord {
                frame: 50,
                elapsed_ms: 105.0,
                host_start_ts_ns: 4_995_000_000,
                host_end_ts_ns: 5_030_000_000,
                dt_ms: 35.0,
                present_ms: 1.0,
                cpu_non_present_ms: 34.0,
                sync: 0,
                gpu_busy_ms: 2.15,
                lse2_traps: 3,
                lse2_patched: 2,
                lse2_repeat: 1,
                fg_generated: 0,
                fg_skipped_reset: 0,
                fg_skipped_no_guide: 0,
                fg_skipped_size: 0,
                ..Default::default()
            }],
            thread_accums: HashMap::new(),
            host_tid_map: HashMap::from([
                (7001u64, (HOST_CS_TID, "d3d12-metal-cs".to_string(), ThreadRole::Submit)),
                (7002u64, (0x208u32, "JobWorker0".to_string(), ThreadRole::Jobs)),
            ]),
            gpu_passes: Some(gpu_snap),
            pipeline_lifecycle: Some(pipe_snap),
            cpu_profile: Some(cpu_snap),
        };

        let rep = build_report(&st, None, None);
        let pl = rep.pipeline_lifecycle.as_ref().expect("pipeline lifecycle report");
        assert_eq!(pl.critical_compiled, 1, "tbuf_respec on CS thread is critical");
        assert_eq!(pl.worker_compiled, 1, "create on JobWorker0 is background worker");
        assert_eq!(pl.critical_tbuf_respecs, 1);
        assert_eq!(rep.correlated_frames.len(), 1);
        assert_eq!(rep.correlated_frames[0].frame.frame, 50);
        assert_eq!(rep.correlated_frames[0].gpu_submits.len(), 1);
        assert_eq!(rep.correlated_frames[0].pipeline_events.len(), 2);

        let json = render_json(&rep);
        assert!(json.contains("\"timing_resolution\": \"encoder_boundary\""));
        assert!(json.contains("\"attribution\":\"mixed_encoder\""));
        assert!(json.contains("\"lock cmpxchg [rcx], edx\""));
        assert!(json.contains("\"path_class\":\"critical_inline_variant\""));
        assert!(json.contains("\"path_class\":\"background_worker\""));
        assert!(json.contains(r#""stage_producers":{"vs":null,"ps":null,"cs":"native-dxil""#));
        assert!(json.contains(r#""stage_producers":{"vs":null,"ps":null,"cs":null"#));
        assert!(json.contains("\"submit_seq\":901"));
        assert!(json.contains("\"first_use\":{\"frame\":50,\"submit_frame\":50"));
        assert!(json.contains("\"lse2_traps\":3,\"lse2_patched\":2,\"lse2_repeat\":1"));
        assert!(!json.contains("-0.0"));

        let sum = render_summary(&rep);
        assert!(sum.contains("mixed:9999888877776666 (2 contribs)"));
        assert!(sum.contains("lock cmpxchg [rcx], edx"));
        assert!(sum.contains("critical : builds=1 compiled=1"));
        assert!(sum.contains("worker   : builds=1 compiled=1"));
    }
}
