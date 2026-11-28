//! Per-encoder GPU intervals (`PORT_PASS_TIMING=1`, legacy alias `AW2_PASS_TIMING`, diagnostics).
//!
//! Every encoder writes a relaxed-granularity timestamp when it opens and
//! before it ends (relaxed timestamps snap to encoder boundaries and don't
//! split or serialize work). The logs of a submission are resolved on the CPU
//! when its timeline value completes. Intervals are walked in submission
//! order: an encoder's duration is `end - start`; the GPU idle before it is
//! how far its start lies past the latest end seen so far. [`dump`] logs
//! per-frame busy time, idle by encoder kind / barrier / transition, and the
//! costliest encoders.
//!
//! Logs use fixed slices of a few shared counter heaps (the system limits
//! the number and size of counter heaps; the app needs its own).

use super::query::MtlCounterHeap;
use objc2::rc::Retained;
use objc2_foundation::NSRange;
use objc2_metal::*;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Heap entries per list recording (two per encoder; split mode needs one
/// encoder per dispatch/draw).
const SLICE: usize = 512;
/// Entries per counter heap (`8` slices of `512` timestamps = `4096` entries).
const HEAP_ENTRIES: usize = 4096;
const PER_HEAP: usize = HEAP_ENTRIES / SLICE;
/// Counter heaps created (`8 * 4096 * 8B = 256 KB` total). Apple AGX enforces a
/// ~31–32 `MTL4CounterHeap` per-process ceiling; keeping `HEAPS == 8` leaves
/// 23–24 hardware counter heaps free for Northlight's D3D12 `CreateQueryHeap`.
const HEAPS: usize = 8;
const _: () = assert!(PER_HEAP == 8);
/// Gaps longer than this are idle between frames, not pass bubbles.
const MAX_GAP_NS: u64 = 20_000_000;

/// Encoder kinds.
pub mod kind {
    pub const DRAW: u8 = 0;
    pub const CLEAR: u8 = 1;
    pub const UTIL: u8 = 2;
    pub const COMPUTE: u8 = 3;
    pub const ML: u8 = 4;
    pub const COUNT: usize = 5;
    pub const NAMES: [&str; COUNT] = ["draw", "clear", "util", "compute", "ml"];
}

/// Synthetic shader keys for internal utility / copy / clear / RT / ML encoders
/// that do not bind a converted DXIL game shader (previously logged as `0`).
pub mod synth {
    pub const CLEAR_CS: u64 = 0xffff_ff00_0000_0001;
    pub const CLEAR_UAV: u64 = 0xffff_ff00_0000_0002;
    pub const UPSCALE: u64 = 0xffff_ff00_0000_0003;
    pub const COPY_BLIT: u64 = 0xffff_ff00_0000_0004;
    pub const EI_EXPAND: u64 = 0xffff_ff00_0000_0005;
    pub const RT_ACCEL: u64 = 0xffff_ff00_0000_0006;
    pub const RT_RAYS: u64 = 0xffff_ff00_0000_0007;
    pub const CLEAR_PASS: u64 = 0xffff_ff00_0000_0008;
    pub const RESOLVE: u64 = 0xffff_ff00_0000_0009;
    pub const FILL_OCCL: u64 = 0xffff_ff00_0000_000a;
    pub const METALFX_TEMPORAL: u64 = 0xffff_ff00_0000_000b;
    pub const METALFX_SPATIAL: u64 = 0xffff_ff00_0000_000c;

    pub fn name(key: u64) -> Option<&'static str> {
        match key {
            CLEAR_CS => Some("aw2:clear_cs"),
            CLEAR_UAV => Some("aw2:clear_uav"),
            UPSCALE => Some("aw2:upscale"),
            COPY_BLIT => Some("aw2:copy_blit"),
            EI_EXPAND => Some("aw2:ei_expand"),
            RT_ACCEL => Some("aw2:rt_accel"),
            RT_RAYS => Some("aw2:rt_rays"),
            CLEAR_PASS => Some("aw2:clear_pass"),
            RESOLVE => Some("aw2:resolve"),
            FILL_OCCL => Some("aw2:fill_occl"),
            METALFX_TEMPORAL => Some("port:metalfx_temporal"),
            METALFX_SPATIAL => Some("port:metalfx_spatial"),
            _ => None,
        }
    }
}

/// What one encoder recorded.
#[derive(Clone, Copy, Default)]
pub struct PassMeta {
    pub kind: u8,
    /// Opening queue barrier: 0 none, 1 stage-masked, 2 all → all.
    pub sync: u8,
    pub draws: u32,
    pub dispatches: u32,
    pub icb: u32,
    pub w: u32,
    pub h: u32,
    /// Shader identity of the encoder's last dispatch/draw (low 64 bits of the
    /// compiled shader cache key; graphics: VS key ^ PS key rotated).
    pub shader: u64,
}

struct PoolState {
    n_heaps: usize,
    active_count: [u8; HEAPS],
    dirty_mask: [u8; HEAPS],
    clean_mask: [u8; HEAPS],
    open_heap: usize,
    rr_heap: usize,
}

impl PoolState {
    fn new(n_heaps: usize) -> Self {
        let n = n_heaps.min(HEAPS);
        let mut clean_mask = [0u8; HEAPS];
        for m in clean_mask.iter_mut().take(n) {
            *m = 0xFF;
        }
        Self {
            n_heaps: n,
            active_count: [0; HEAPS],
            dirty_mask: [0; HEAPS],
            clean_mask,
            open_heap: 0,
            rr_heap: 0,
        }
    }

    fn take_clean_on(&mut self, h: usize) -> u32 {
        let sub = self.clean_mask[h].trailing_zeros() as usize;
        debug_assert!(sub < PER_HEAP);
        self.clean_mask[h] &= !(1u8 << sub);
        self.active_count[h] += 1;
        (h * PER_HEAP + sub) as u32
    }

    fn acquire_slice(&mut self) -> Option<u32> {
        if self.n_heaps == 0 {
            return None;
        }
        // Pack into an already-active heap with remaining clean slices so a frame's
        // ~5–10 lists stay within 1–2 heaps while the other 6–7 heaps drain completely.
        for off in 0..self.n_heaps {
            let h = (self.open_heap + off) % self.n_heaps;
            if self.active_count[h] > 0 && self.clean_mask[h] != 0 {
                self.open_heap = h;
                return Some(self.take_clean_on(h));
            }
        }
        // Otherwise open the next quiescent heap in FIFO ring order.
        for off in 0..self.n_heaps {
            let h = (self.rr_heap + off) % self.n_heaps;
            if self.clean_mask[h] != 0 {
                self.open_heap = h;
                self.rr_heap = (h + 1) % self.n_heaps;
                return Some(self.take_clean_on(h));
            }
        }
        None
    }

    /// Release `slice` (`used` slots written). Returns `Some(h)` iff heap `h` is
    /// 100% quiescent (`active_count[h] == 0`) and has dirty slices to invalidate.
    fn release_slice(&mut self, slice: u32, used: usize) -> Option<usize> {
        let h = slice as usize / PER_HEAP;
        let sub = slice as usize % PER_HEAP;
        if h >= self.n_heaps || sub >= PER_HEAP {
            return None;
        }
        debug_assert!(self.active_count[h] > 0);
        self.active_count[h] = self.active_count[h].saturating_sub(1);
        let bit = 1u8 << sub;
        if used > 0 {
            self.dirty_mask[h] |= bit;
        } else {
            self.clean_mask[h] |= bit;
        }
        if self.active_count[h] == 0 && self.dirty_mask[h] != 0 {
            self.clean_mask[h] |= self.dirty_mask[h];
            self.dirty_mask[h] = 0;
            Some(h)
        } else {
            None
        }
    }
}

struct Shared {
    heaps: Vec<Retained<MtlCounterHeap>>,
    pool: Mutex<PoolState>,
}
// Counter heaps are thread-safe Metal objects.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

fn shared() -> Option<&'static Shared> {
    static S: OnceLock<Option<Shared>> = OnceLock::new();
    S.get_or_init(|| {
        let d = super::device()?;
        let mut heaps = Vec::new();
        for _ in 0..HEAPS {
            let desc = MTL4CounterHeapDescriptor::new();
            desc.setType(MTL4CounterHeapType::Timestamp);
            unsafe { desc.setCount(HEAP_ENTRIES) };
            match d.dev.newCounterHeapWithDescriptor_error(&desc) {
                Ok(h) => heaps.push(h),
                Err(e) => {
                    log::warn!(target: "d3d", "pass timing: newCounterHeap({HEAP_ENTRIES}): {e}");
                    break;
                }
            }
        }
        let n_heaps = heaps.len();
        let slices = n_heaps * PER_HEAP;
        log::info!(target: "d3d", "pass timing: {slices} slices of {SLICE} timestamps in {n_heaps} heaps");
        (slices > 0).then(|| Shared { heaps, pool: Mutex::new(PoolState::new(n_heaps)) })
    })
    .as_ref()
}

#[cfg(test)]
pub(crate) fn dedicated_heap_pool_counts() -> Option<(usize, usize)> {
    let s = shared()?;
    Some((s.heaps.len(), PER_HEAP))
}

/// The timestamp log of one list recording.
pub struct PassLog {
    slice: u32,
    metas: Vec<PassMeta>,
    /// Start-slot offset within the slice (`0, 2, 4, ...`) for each entry in
    /// `metas`; decoupled from `metas.len()` so discarded ML timestamp slots are
    /// never reused within the same recording.
    slots: Vec<u16>,
    cur: PassMeta,
    /// Start-slot offset within the slice reserved for the currently open encoder.
    cur_slot: u16,
    /// The open encoder has a start timestamp.
    open: bool,
    /// Opaque MetalFX / ML pass bracketed between the pre-sync encoder's end
    /// timestamp and the next encoder's opening timestamp (zero extra encoders),
    /// paired with its reserved start-slot offset within the slice.
    pending_ml: Option<(PassMeta, u16)>,
    /// True if an ML pass was discarded with no intervening timed encoder yet;
    /// prevents a back-to-back scaler on `Encoder::None` from falsely bracketing
    /// back across the discarded scaler to `st.last_end`.
    prev_discarded_ml: bool,
    /// Monotonically advancing counter-heap slot cursor within this slice (always
    /// a multiple of 2). Never rolled back on `discard_ml()`, preventing unordered
    /// GPU writes from racing on a reused slot and tracking the dirty range for `Drop`.
    next_slot: usize,
    overflow: u32,
    /// Submission ordinal of the list within its frame.
    ord: u32,
    /// CPU times (mach ticks) of ExecuteCommandLists and of the commit.
    t_ecl: u64,
    t_commit: u64,
    queue: u8,
    /// `Queue::pending_wait` consumed by this submission.
    wait: u8,
    /// 1-based submission frame stamped in [`Self::submitted`] (`0` if never submitted).
    frame: u64,
    /// Capture-window generation stamped in [`Self::submitted`] (`0` if outside window).
    window_gen: u64,
    /// True while this `PassLog` is tracked in `WINDOW.pending_by_frame`.
    window_tracked: bool,
}

static LIST_ORD: AtomicU32 = AtomicU32::new(0);
static SUBMIT_FRAME: AtomicU64 = AtomicU64::new(1);
static NO_SLICE: AtomicU64 = AtomicU64::new(0);
static FORCE_ENABLED: AtomicBool = AtomicBool::new(false);
static WINDOW_ACTIVE: AtomicBool = AtomicBool::new(false);
static WINDOW_GEN_SEQ: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
}

/// CPU clock for submission times. Counter-heap timestamps on Apple GPUs
/// are in the same domain (mach ticks at `timestamp_frequency`), so CPU and
/// GPU times compare directly.
pub fn mach_now() -> u64 {
    unsafe { mach_absolute_time() }
}

/// A frame was presented (submissions before it have been made).
pub fn frame_mark() {
    LIST_ORD.store(0, Ordering::Relaxed);
    SUBMIT_FRAME.fetch_add(1, Ordering::AcqRel);
}

/// Current 1-based GPU submission frame counter (advanced on each `Present`).
pub fn current_submit_frame() -> u64 {
    SUBMIT_FRAME.load(Ordering::Acquire)
}

fn enabled_from_env() -> bool {
    super::env_canonical_or_alias("PORT_PASS_TIMING", "AW2_PASS_TIMING")
        .is_some_and(|v| super::parse_bool_knob(&v))
}

fn split_from_env() -> bool {
    super::env_canonical_or_alias("PORT_PASS_TIMING", "AW2_PASS_TIMING")
        .is_some_and(|v| v.trim() == "2")
}

/// Whether `PORT_PASS_TIMING` / `AW2_PASS_TIMING` was explicitly enabled via environment.
pub fn env_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(enabled_from_env)
}

/// Programmatically enable pass timing (used by unified frame breakdown diagnostics).
pub fn enable_programmatic() {
    FORCE_ENABLED.store(true, std::sync::atomic::Ordering::Release);
}

/// Whether pass timing was enabled programmatically (e.g., by `--frame-breakdown`).
pub fn programmatic_enabled() -> bool {
    FORCE_ENABLED.load(std::sync::atomic::Ordering::Acquire)
}

pub fn enabled() -> bool {
    FORCE_ENABLED.load(std::sync::atomic::Ordering::Relaxed) || env_enabled()
}

/// `PORT_PASS_TIMING=2` (legacy alias `AW2_PASS_TIMING=2`): give every
/// dispatch/draw its own encoder so each is timed alone (serializes the GPU;
/// per-shader cost ranking only).
pub fn split() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(split_from_env)
}

impl PassLog {
    /// A log for a list starting to record (None when no slice is free).
    pub fn acquire() -> Option<PassLog> {
        let s = shared()?;
        let Some(slice) = s.pool.lock().unwrap().acquire_slice() else {
            NO_SLICE.fetch_add(1, Ordering::Relaxed);
            if WINDOW_ACTIVE.load(Ordering::Acquire) {
                let frame = SUBMIT_FRAME.load(Ordering::Acquire);
                if let Ok(mut wg) = WINDOW.lock() {
                    if let Some(w) = wg.as_mut() {
                        if !w.closed && w.accepts_frame(frame) {
                            w.no_slice += 1;
                        }
                    }
                }
            }
            return None;
        };
        Some(PassLog {
            slice,
            metas: Vec::with_capacity(64),
            slots: Vec::with_capacity(64),
            cur: PassMeta::default(),
            cur_slot: 0,
            open: false,
            pending_ml: None,
            prev_discarded_ml: false,
            next_slot: 0,
            overflow: 0,
            ord: 0,
            t_ecl: 0,
            t_commit: 0,
            queue: 0,
            wait: 0,
            frame: 0,
            window_gen: 0,
            window_tracked: false,
        })
    }

    pub fn heap(&self) -> &'static MtlCounterHeap {
        &shared().expect("pass log without heap").heaps[self.slice as usize / PER_HEAP]
    }

    /// First heap index of the slice.
    fn base(&self) -> usize {
        self.slice as usize % PER_HEAP * SLICE
    }

    /// The list is being submitted (assigns its ordinal within the frame).
    /// `t_ecl`: [`mach_now`] when the app called ExecuteCommandLists; the
    /// commit time is taken now.
    pub fn submitted(&mut self, t_ecl: u64, queue: u8, wait: u8) {
        self.submitted_with_commit(t_ecl, mach_now(), queue, wait);
    }

    /// Like [`Self::submitted`], but leaves `t_commit` unstamped (`0`) until the
    /// buffered command buffer is actually committed via [`Self::stamp_commit`].
    pub fn submitted_deferred(&mut self, t_ecl: u64, queue: u8, wait: u8) {
        self.submitted_with_commit(t_ecl, 0, queue, wait);
    }

    /// Record the actual `MTL4CommandQueue::commit:count:` timestamp if this log
    /// was deferred during submit coalescing.
    #[inline]
    pub fn stamp_commit(&mut self, t_commit: u64) {
        if self.t_commit == 0 {
            self.t_commit = t_commit;
        }
    }

    fn submitted_with_commit(&mut self, t_ecl: u64, t_commit: u64, queue: u8, wait: u8) {
        self.ord = LIST_ORD.fetch_add(1, Ordering::Relaxed);
        self.t_ecl = t_ecl;
        self.t_commit = t_commit;
        self.queue = queue;
        self.wait = wait;
        let frame = SUBMIT_FRAME.load(Ordering::Acquire);
        self.frame = frame;
        if !self.window_tracked && WINDOW_ACTIVE.load(Ordering::Acquire) {
            if let Ok(mut wg) = WINDOW.lock() {
                if let Some(w) = wg.as_mut() {
                    if let Some(gen) = w.register_submission(frame) {
                        self.window_gen = gen;
                        self.window_tracked = true;
                    }
                }
            }
        }
    }

    /// An encoder opened: heap index for its start timestamp (None when the
    /// slice is full).
    pub fn open(&mut self, kind: u8, sync: u8) -> Option<usize> {
        self.prev_discarded_ml = false;
        self.cur = PassMeta { kind, sync, ..PassMeta::default() };
        if self.next_slot + 2 > SLICE {
            self.open = false;
            self.overflow += 1;
            return None;
        }
        let slot = self.next_slot;
        self.next_slot += 2;
        self.cur_slot = slot as u16;
        self.open = true;
        Some(self.base() + slot)
    }

    pub fn cur(&mut self) -> &mut PassMeta {
        &mut self.cur
    }

    /// The open encoder already recorded a dispatch, draw or ICB execution.
    pub fn has_work(&self) -> bool {
        self.open && self.cur.draws + self.cur.dispatches + self.cur.icb > 0
    }

    /// The encoder is ending: heap index for its end timestamp.
    pub fn close(&mut self) -> Option<usize> {
        if !std::mem::take(&mut self.open) {
            return None;
        }
        self.metas.push(self.cur);
        self.slots.push(self.cur_slot);
        Some(self.base() + self.cur_slot as usize + 1)
    }

    /// Begin timing an opaque MetalFX / ML pass encoded directly on the command buffer:
    /// returns the start-timestamp heap index to stamp on the pre-sync encoder right before
    /// `endEncoding()`. Must be called when no regular encoder pass is open (`!self.open`)
    /// and no prior ML pass is still pending or was just discarded without an intervening
    /// timed encoder.
    pub fn open_ml(&mut self, shader: u64, w: u32, h: u32, sync: u8) -> Option<usize> {
        if self.open || self.pending_ml.is_some() || self.prev_discarded_ml {
            return None;
        }
        if self.next_slot + 2 > SLICE {
            self.overflow += 1;
            return None;
        }
        let slot = self.next_slot;
        self.next_slot += 2;
        self.pending_ml = Some((
            PassMeta {
                kind: kind::ML,
                sync,
                dispatches: 1,
                w,
                h,
                shader,
                ..PassMeta::default()
            },
            slot as u16,
        ));
        Some(self.base() + slot)
    }

    /// True when an opaque MetalFX / ML pass is currently open and awaiting a
    /// synchronized post-MetalFX endpoint timestamp.
    #[inline]
    pub fn has_pending_ml(&self) -> bool {
        self.pending_ml.is_some()
    }

    /// Discard a pending opaque MetalFX / ML pass without emitting a `PassMeta`
    /// (used when no synchronized endpoint timestamp exists without splitting or
    /// adding GPU work, e.g. a Fragment-only Render wait or consecutive direct-output
    /// MetalFX scalers separated only by a 0-dispatch sync encoder). Its reserved
    /// counter-heap slots remain consumed so no subsequent pass can race with the
    /// already-encoded start timestamp write.
    pub fn discard_ml(&mut self) {
        if self.pending_ml.take().is_some() {
            self.prev_discarded_ml = true;
        }
    }

    /// Finish timing a pending opaque MetalFX / ML pass on the next encoder's opening
    /// (after its `waitForFence`): returns the end-timestamp heap index to stamp.
    pub fn close_ml(&mut self) -> Option<usize> {
        let (meta, slot) = self.pending_ml.take()?;
        self.metas.push(meta);
        self.slots.push(slot);
        Some(self.base() + slot as usize + 1)
    }
}

impl Drop for PassLog {
    fn drop(&mut self) {
        if self.window_tracked {
            self.window_tracked = false;
            let notify = {
                let mut wg = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
                wg.as_mut()
                    .is_some_and(|w| w.finish_submission(self.window_gen, self.frame))
            };
            if notify {
                WINDOW_CV.notify_all();
            }
        }
        if let Some(s) = shared() {
            let used = self.next_slot.min(SLICE);
            let mut pool = s.pool.lock().unwrap();
            if let Some(h) = pool.release_slice(self.slice, used) {
                unsafe { s.heaps[h].invalidateCounterRange(NSRange::new(0, HEAP_ENTRIES)) };
            }
        }
    }
}

#[derive(Default)]
struct PassAgg {
    dur: u64,
    /// Part of the interval not overlapping earlier encoders.
    excl: u64,
    gap: u64,
    n: u64,
    draws: u64,
    dispatches: u64,
    icb: u64,
    sync: [u64; 3],
}

#[derive(Default)]
struct Agg {
    /// Union of encoder intervals.
    busy: u64,
    kind_dur: [u64; kind::COUNT],
    kind_excl: [u64; kind::COUNT],
    kind_n: [u64; kind::COUNT],
    /// Idle before encoders of a kind, inside a list.
    kind_gap: [u64; kind::COUNT],
    /// Idle before encoders by opening barrier, inside a list.
    sync_gap: [u64; 3],
    /// Idle by (previous kind, kind), inside a list.
    trans_gap: [[u64; kind::COUNT]; kind::COUNT],
    /// Idle before the first encoder of a list (submission boundaries).
    list_gap: u64,
    lists: u64,
    bad: u64,
    overflow: u64,
    /// By (list ordinal in frame, encoder ordinal, kind, width, height).
    passes: HashMap<(u32, u32, u8, u32, u32), PassAgg>,
    /// By (kind, shader key, width, height): split mode makes this per dispatch/draw.
    shaders: HashMap<(u8, u64, u32, u32), PassAgg>,
    /// Submission latency by (list ordinal in frame, queue type, preceding wait kind).
    subs: HashMap<(u32, u8, u8), SubAgg>,
}

/// CPU→GPU latency of the lists submitted at one ordinal (ns sums).
#[derive(Default)]
struct SubAgg {
    n: u64,
    /// ExecuteCommandLists → commit (CS-thread encode backlog).
    ecl_commit: u64,
    /// Commit → first encoder start on the GPU.
    commit_start: i64,
    /// Lists whose first encoder found the GPU idle.
    n_gap: u64,
    gap: u64,
    /// For those: commit minus the time the GPU went idle (> 0: the CPU
    /// submitted late).
    commit_vs_idle: i64,
}

struct State {
    agg: Agg,
    /// Latest primary (`Direct` / `Compute`) encoder end seen (ticks).
    last_end: u64,
    /// Latest encoder end seen per `ListType` (`0..4`), isolating async `Copy` (`q3`)
    /// background DMA from `Direct` (`q0`) `last_end` / `busy` / `list_gap` (`AW2_COPY_QUEUE_LIGHT=1`).
    last_end_by_q: [u64; 4],
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Isolated frame-scoped GPU pass-timing capture used by `--frame-breakdown`.
///
/// Associates each submitted [`PassLog`] with its 1-based submission frame so:
/// 1. Pre-window GPU submissions that complete after the window opens never leak in.
/// 2. Trailing GPU submissions belonging to the window are awaited before the report
///    is finalized, instead of being dropped when the CPU finishes its last `Present`.
struct WindowState {
    gen: u64,
    start_frame: u64,
    end_exclusive: Option<u64>,
    closed: bool,
    pending_by_frame: BTreeMap<u64, u64>,
    no_slice: u64,
    state: State,
}

impl WindowState {
    fn new(gen: u64, start_frame: u64, end_exclusive: Option<u64>) -> Self {
        Self {
            gen,
            start_frame,
            end_exclusive,
            closed: false,
            pending_by_frame: BTreeMap::new(),
            no_slice: 0,
            state: State { agg: Agg::default(), last_end: 0, last_end_by_q: [0; 4] },
        }
    }

    #[inline]
    fn accepts_frame(&self, frame: u64) -> bool {
        frame >= self.start_frame && self.end_exclusive.is_none_or(|e| frame < e)
    }

    fn in_window_pending(&self) -> u64 {
        self.pending_by_frame
            .iter()
            .filter(|(&f, _)| self.accepts_frame(f))
            .map(|(_, &c)| c)
            .sum()
    }

    fn register_submission(&mut self, frame: u64) -> Option<u64> {
        if self.closed || !self.accepts_frame(frame) {
            return None;
        }
        *self.pending_by_frame.entry(frame).or_insert(0) += 1;
        Some(self.gen)
    }

    fn finish_submission(&mut self, window_gen: u64, frame: u64) -> bool {
        if window_gen != self.gen {
            return false;
        }
        if let Some(c) = self.pending_by_frame.get_mut(&frame) {
            *c = c.saturating_sub(1);
            if *c == 0 {
                self.pending_by_frame.remove(&frame);
            }
        }
        self.in_window_pending() == 0
    }

    fn close(&mut self, end_exclusive: u64) {
        self.closed = true;
        self.end_exclusive = Some(match self.end_exclusive {
            Some(cur) => cur.min(end_exclusive),
            None => end_exclusive,
        });
    }
}

static WINDOW: Mutex<Option<WindowState>> = Mutex::new(None);
static WINDOW_CV: Condvar = Condvar::new();

/// Configure an isolated frame-scoped GPU pass-timing capture window `[start_frame, end_exclusive)`.
pub fn configure_window(start_frame: u64, end_exclusive: Option<u64>) {
    let gen = WINDOW_GEN_SEQ.fetch_add(1, Ordering::AcqRel).wrapping_add(1).max(1);
    let mut wg = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    *wg = Some(WindowState::new(gen, start_frame, end_exclusive));
    WINDOW_ACTIVE.store(true, Ordering::Release);
    WINDOW_CV.notify_all();
}

/// Seal the active capture window at `end_exclusive` so no submissions from `frame >= end_exclusive`
/// enter the window or block [`wait_window_resolved`].
pub fn close_window(end_exclusive: u64) {
    let mut wg = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(w) = wg.as_mut() {
        w.close(end_exclusive);
    }
    drop(wg);
    WINDOW_CV.notify_all();
}

/// Non-blocking [`close_window`] variant safe for watchdog termination paths.
pub fn try_close_window(end_exclusive: u64) {
    if let Ok(mut wg) = WINDOW.try_lock() {
        if let Some(w) = wg.as_mut() {
            w.close(end_exclusive);
        }
        drop(wg);
        WINDOW_CV.notify_all();
    }
}

/// Wait up to `timeout` for all GPU `PassLog`s submitted inside the active capture window to
/// resolve (or drop). Returns `true` if all in-window submissions have completed.
pub fn wait_window_resolved(timeout: Duration) -> bool {
    if !WINDOW_ACTIVE.load(Ordering::Acquire) {
        return true;
    }
    let deadline = Instant::now() + timeout;
    let mut wg = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let pending = wg.as_ref().map_or(0, WindowState::in_window_pending);
        if pending == 0 {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let (next, res) = WINDOW_CV
            .wait_timeout(wg, deadline.saturating_duration_since(now))
            .unwrap_or_else(|e| e.into_inner());
        wg = next;
        if res.timed_out() {
            return wg.as_ref().map_or(0, WindowState::in_window_pending) == 0;
        }
    }
}

fn take_window_snapshot_locked(wg: &mut Option<WindowState>, frames: u64) -> Option<PassTimingSnapshot> {
    let w = wg.as_mut()?;
    w.closed = true;
    WINDOW_ACTIVE.store(false, Ordering::Release);
    if w.state.agg.lists == 0 {
        return None;
    }
    let a = std::mem::take(&mut w.state.agg);
    let no_slice = std::mem::take(&mut w.no_slice);
    Some(build_snapshot(&a, frames, no_slice, 40))
}

/// Consume the isolated capture window's resolved GPU pass timings averaged over `frames` frames.
pub fn take_window_snapshot(frames: u64) -> Option<PassTimingSnapshot> {
    let mut wg = WINDOW.lock().ok()?;
    take_window_snapshot_locked(&mut wg, frames)
}

/// Non-blocking [`take_window_snapshot`] variant safe for watchdog termination paths.
pub fn try_take_window_snapshot(frames: u64) -> Option<PassTimingSnapshot> {
    let mut wg = WINDOW.try_lock().ok()?;
    take_window_snapshot_locked(&mut wg, frames)
}

/// Non-destructive, non-blocking snapshot of the active capture window for provisional
/// crash-report flushes that must not close or consume the window if execution resumes.
pub fn try_peek_window_snapshot(frames: u64) -> Option<PassTimingSnapshot> {
    let wg = WINDOW.try_lock().ok()?;
    let w = wg.as_ref()?;
    if w.state.agg.lists == 0 {
        return None;
    }
    Some(build_snapshot(&w.state.agg, frames, w.no_slice, 40))
}

#[allow(clippy::too_many_arguments)]
fn resolve_slice_into(
    st: &mut State,
    ord: u32,
    queue: u8,
    wait: u8,
    t_ecl: u64,
    t_commit: u64,
    metas: &[PassMeta],
    ts: &[u64],
    copy_light: bool,
    freq: u128,
) {
    let ns = |t: u64| (t as u128 * 1_000_000_000 / freq) as u64;
    let dns = |a: u64, b: u64| (a as i128 - b as i128) * 1_000_000_000 / freq as i128;
    if ts.len() < 2 * metas.len() {
        return;
    }
    st.agg.lists += 1;
    let isolate_copy_q = copy_light && queue == 3;
    let mut prev_kind: Option<usize> = None;
    let mut prev_pass_end: u64 = 0;
    for (i, m) in metas.iter().enumerate() {
        let (mut s, mut e) = (ts[2 * i], ts[2 * i + 1]);
        // On Apple TBDR, a render pass that closed with 0 draws/ICBs may never
        // execute the vertex phase (`s == 0` or `MTLCounterErrorValue` while
        // `Fragment` tile load/store wrote a valid `e`), and a 0-dispatch Blit/
        // barrier-only compute encoder (`L1#0` on `q0` or `q3`) may snap to one
        // boundary endpoint. Coalesce the missing endpoint rather than dropping
        // the pass as `bad`.
        let valid = |t: u64| t != 0 && t < u64::MAX - 1;
        let zero_work_coalesce = (m.kind != kind::COMPUTE
            && m.kind != kind::ML
            && m.draws == 0
            && m.icb == 0)
            || (m.draws == 0 && m.dispatches == 0 && m.icb == 0);
        if zero_work_coalesce {
            if !valid(s) && valid(e) {
                s = e;
            } else if !valid(e) && valid(s) {
                e = s;
            }
        }
        if m.kind == kind::ML {
            if !valid(s) && valid(e) && valid(prev_pass_end) && prev_pass_end <= e {
                // Pre-MetalFX sync ran on a 0-dispatch compute encoder whose relaxed
                // timestamp resolved to 0 on AGX; bracket from the immediately preceding
                // valid encoder's end in this same recording (never across submissions
                // or skipped bad passes).
                s = prev_pass_end;
            }
        }
        if !valid(s) || !valid(e) || e < s {
            st.agg.bad += 1;
            prev_pass_end = 0;
            continue;
        }
        prev_pass_end = e;
        let k = (m.kind as usize).min(kind::COUNT - 1);
        let dur = ns(e - s);
        let q_idx = (queue as usize) & 3;
        let (prev_end, gap, excl) = if isolate_copy_q {
            let pe = st.last_end_by_q[q_idx];
            let g = if pe != 0 && s > pe { ns(s - pe) } else { 0 };
            let g = if g > MAX_GAP_NS { 0 } else { g };
            let bf = s.max(pe);
            let ex = if e > bf { ns(e - bf) } else { 0 };
            st.last_end_by_q[q_idx] = pe.max(e);
            (pe, g, ex)
        } else {
            let pe = st.last_end;
            let g = if pe != 0 && s > pe { ns(s - pe) } else { 0 };
            let g = if g > MAX_GAP_NS { 0 } else { g };
            let bf = s.max(pe);
            let ex = if e > bf { ns(e - bf) } else { 0 };
            st.agg.busy += ex;
            st.last_end = pe.max(e);
            st.last_end_by_q[q_idx] = st.last_end_by_q[q_idx].max(e);
            (pe, g, ex)
        };
        let a = &mut st.agg;
        a.kind_dur[k] += dur;
        if !isolate_copy_q {
            a.kind_excl[k] += excl;
        }
        a.kind_n[k] += 1;
        match prev_kind {
            None => {
                if !isolate_copy_q {
                    a.list_gap += gap;
                }
                let tc = if t_commit != 0 { t_commit } else { t_ecl };
                let sa = a.subs.entry((ord, queue, wait)).or_default();
                sa.n += 1;
                sa.ecl_commit += dns(tc, t_ecl).max(0) as u64;
                sa.commit_start += dns(s, tc) as i64;
                if gap > 0 {
                    sa.n_gap += 1;
                    sa.gap += gap;
                    sa.commit_vs_idle += dns(tc, prev_end) as i64;
                }
            }
            Some(pk) => {
                if !isolate_copy_q {
                    a.kind_gap[k] += gap;
                    a.sync_gap[(m.sync as usize).min(2)] += gap;
                    a.trans_gap[pk][k] += gap;
                }
            }
        }
        prev_kind = Some(k);
        let p = a.passes.entry((ord, i as u32, m.kind, m.w, m.h)).or_default();
        p.dur += dur;
        p.excl += excl;
        p.gap += gap;
        p.n += 1;
        p.draws += m.draws as u64;
        p.dispatches += m.dispatches as u64;
        p.icb += m.icb as u64;
        p.sync[(m.sync as usize).min(2)] += 1;
        let q = a.shaders.entry((m.kind, m.shader, m.w, m.h)).or_default();
        q.dur += dur;
        q.excl += excl;
        q.gap += gap;
        q.n += 1;
        q.draws += m.draws as u64;
        q.dispatches += m.dispatches as u64;
        q.icb += m.icb as u64;
    }
}

fn pack_pass_timestamps(slots: &[u16], raw_ts: &[u64]) -> Vec<u64> {
    let mut ts = Vec::with_capacity(slots.len() * 2);
    for &slot in slots {
        let idx = slot as usize;
        if idx + 1 < raw_ts.len() {
            ts.push(raw_ts[idx]);
            ts.push(raw_ts[idx + 1]);
        } else {
            ts.push(0);
            ts.push(0);
        }
    }
    ts
}

#[cfg(test)]
fn resolve_into(st: &mut State, logs: &[PassLog], copy_light: bool) {
    let freq = super::query::timestamp_frequency().max(1) as u128;
    for log in logs {
        st.agg.overflow += log.overflow as u64;
        let n = log.metas.len();
        let n_slots = log.next_slot.min(SLICE);
        if n == 0 || n_slots == 0 {
            continue;
        }
        let Some(data) = (unsafe { log.heap().resolveCounterRange(NSRange::new(log.base(), n_slots)) }) else { continue };
        let bytes = data.to_vec();
        let raw_ts: Vec<u64> = bytes.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect();
        let ts = pack_pass_timestamps(&log.slots, &raw_ts);
        resolve_slice_into(st, log.ord, log.queue, log.wait, log.t_ecl, log.t_commit, &log.metas, &ts, copy_light, freq);
    }
}

/// Resolve the logs of a completed submission (in submission order); the
/// slices return to the pool when the logs drop.
pub fn resolve(mut logs: Vec<PassLog>) {
    if shared().is_none() {
        return;
    }
    let freq = super::query::timestamp_frequency().max(1) as u128;
    let copy_light = super::cmdlist::copy_queue_light();
    let resolved_ts: Vec<Option<Vec<u64>>> = logs
        .iter()
        .map(|log| {
            let n = log.metas.len();
            let n_slots = log.next_slot.min(SLICE);
            if n == 0 || n_slots == 0 {
                return None;
            }
            let data = unsafe { log.heap().resolveCounterRange(NSRange::new(log.base(), n_slots)) }?;
            let bytes = data.to_vec();
            let raw_ts: Vec<u64> = bytes
                .chunks_exact(8)
                .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
                .collect();
            Some(pack_pass_timestamps(&log.slots, &raw_ts))
        })
        .collect();

    {
        let mut g = STATE.lock().unwrap();
        let st = g.get_or_insert_with(|| State { agg: Agg::default(), last_end: 0, last_end_by_q: [0; 4] });
        for (log, ts_opt) in logs.iter().zip(resolved_ts.iter()) {
            st.agg.overflow += log.overflow as u64;
            if let Some(ts) = ts_opt {
                resolve_slice_into(
                    st,
                    log.ord,
                    log.queue,
                    log.wait,
                    log.t_ecl,
                    log.t_commit,
                    &log.metas,
                    ts,
                    copy_light,
                    freq,
                );
            }
        }
    }

    if logs.iter().any(|l| l.window_tracked) {
        let mut notify = false;
        {
            let mut wg = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
            for (log, ts_opt) in logs.iter_mut().zip(resolved_ts.iter()) {
                if !log.window_tracked {
                    continue;
                }
                log.window_tracked = false;
                if let Some(w) = wg.as_mut() {
                    if log.window_gen == w.gen {
                        if w.accepts_frame(log.frame) {
                            w.state.agg.overflow += log.overflow as u64;
                            if let Some(ts) = ts_opt {
                                resolve_slice_into(
                                    &mut w.state,
                                    log.ord,
                                    log.queue,
                                    log.wait,
                                    log.t_ecl,
                                    log.t_commit,
                                    &log.metas,
                                    ts,
                                    copy_light,
                                    freq,
                                );
                            }
                        }
                        if w.finish_submission(log.window_gen, log.frame) {
                            notify = true;
                        }
                    }
                }
            }
        }
        if notify {
            WINDOW_CV.notify_all();
        }
    }

    drop(logs);
}

#[cfg(test)]
pub(crate) struct TestPassSummary {
    pub bad: u64,
    pub kind_n: [u64; kind::COUNT],
    /// `(kind, shader_key, count, dispatches)`
    pub shaders: Vec<(u8, u64, u64, u64)>,
    pub raw_ts: Vec<(u64, u64)>,
}

#[cfg(test)]
pub(crate) fn resolve_for_test(logs: Vec<PassLog>) -> TestPassSummary {
    resolve_for_test_with(logs, super::cmdlist::copy_queue_light())
}

#[cfg(test)]
pub(crate) fn resolve_for_test_with(logs: Vec<PassLog>, copy_light: bool) -> TestPassSummary {
    let mut raw_ts = Vec::new();
    for log in &logs {
        let n = log.metas.len();
        if n > 0 {
            if let Some(data) = unsafe { log.heap().resolveCounterRange(NSRange::new(log.base(), 2 * n)) } {
                let bytes = data.to_vec();
                let ts: Vec<u64> = bytes.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect();
                for i in 0..n {
                    if 2 * i + 1 < ts.len() {
                        raw_ts.push((ts[2 * i], ts[2 * i + 1]));
                    }
                }
            }
        }
    }
    let mut st = State { agg: Agg::default(), last_end: 0, last_end_by_q: [0; 4] };
    resolve_into(&mut st, &logs, copy_light);
    let shaders = st
        .agg
        .shaders
        .into_iter()
        .map(|((k, key, _w, _h), p)| (k, key, p.n, p.dispatches))
        .collect();
    drop(logs);
    TestPassSummary { bad: st.agg.bad, kind_n: st.agg.kind_n, shaders, raw_ts }
}

/// Per-encoder-kind GPU timing summary (averaged per frame).
#[derive(Clone, Debug, Default)]
pub struct PassKindTiming {
    pub kind: &'static str,
    pub dur_ms: f64,
    pub excl_ms: f64,
    pub idle_ms: f64,
    pub count_per_frame: f64,
}

/// One costliest GPU pass (`(list_ord, enc_ord, kind, w, h)`) averaged per frame.
#[derive(Clone, Debug)]
pub struct PassEntryTiming {
    pub list_ord: u32,
    pub enc_ord: u32,
    pub kind: &'static str,
    pub w: u32,
    pub h: u32,
    pub dur_ms: f64,
    pub excl_ms: f64,
    pub idle_ms: f64,
    pub count_per_frame: f64,
    pub mean_us: f64,
    pub draws: f64,
    pub dispatches: f64,
    pub icb: f64,
    pub sync_counts: [u64; 3],
}

/// One costliest shader/internal pass group averaged per frame.
#[derive(Clone, Debug)]
pub struct ShaderPassTiming {
    pub kind: &'static str,
    pub shader_key: u64,
    pub tag: Option<&'static str>,
    pub w: u32,
    pub h: u32,
    pub dur_ms: f64,
    pub excl_ms: f64,
    pub pct: f64,
    pub count_per_frame: f64,
    pub mean_us: f64,
    pub draws: f64,
    pub dispatches: f64,
    pub icb: f64,
}

/// CPU→GPU command-buffer submission latency summary for one list ordinal.
#[derive(Clone, Debug)]
pub struct SubmitLatencyTiming {
    pub list_ord: u32,
    pub queue: u8,
    pub wait: u8,
    pub count_per_frame: f64,
    pub ecl_to_commit_us: f64,
    pub commit_to_start_us: f64,
    pub idle_ms: f64,
    pub idle_count_per_frame: f64,
    pub commit_vs_idle_us: f64,
}

/// Structured GPU pass-timing snapshot exported to JSON/summary profilers.
#[derive(Clone, Debug, Default)]
pub struct PassTimingSnapshot {
    pub frames: u64,
    pub lists_per_frame: f64,
    pub busy_ms: f64,
    pub idle_in_list_ms: f64,
    pub idle_list_start_ms: f64,
    pub idle_by_barrier_ms: [f64; 3],
    pub bad: u64,
    pub overflow: u64,
    pub no_slice: u64,
    pub by_kind: Vec<PassKindTiming>,
    pub top_passes: Vec<PassEntryTiming>,
    pub top_shaders: Vec<ShaderPassTiming>,
    pub submits: Vec<SubmitLatencyTiming>,
}

/// Reset accumulated pass-timing aggregates without disturbing timeline continuity.
pub fn reset() {
    if let Ok(mut g) = STATE.lock() {
        if let Some(st) = g.as_mut() {
            st.agg = Agg::default();
        }
    }
    NO_SLICE.store(0, std::sync::atomic::Ordering::Relaxed);
}

fn build_snapshot(a: &Agg, frames: u64, no_slice: u64, max_entries: usize) -> PassTimingSnapshot {
    let f = frames.max(1) as f64;
    let ms = |ns: u64| ns as f64 / 1e6 / f;
    let gap_in: u64 = a.kind_gap.iter().sum();

    let mut by_kind = Vec::with_capacity(kind::COUNT);
    for k in 0..kind::COUNT {
        by_kind.push(PassKindTiming {
            kind: kind::NAMES[k],
            dur_ms: ms(a.kind_dur[k]),
            excl_ms: ms(a.kind_excl[k]),
            idle_ms: ms(a.kind_gap[k]),
            count_per_frame: a.kind_n[k] as f64 / f,
        });
    }

    let mut subs_vec: Vec<_> = a.subs.iter().collect();
    subs_vec.sort_by_key(|(k, _)| *k);
    let submits = subs_vec
        .into_iter()
        .map(|(&(lord, q, w), sa)| {
            let n = sa.n.max(1) as f64;
            let ng = sa.n_gap.max(1) as f64;
            SubmitLatencyTiming {
                list_ord: lord,
                queue: q,
                wait: w,
                count_per_frame: sa.n as f64 / f,
                ecl_to_commit_us: sa.ecl_commit as f64 / 1e3 / n,
                commit_to_start_us: sa.commit_start as f64 / 1e3 / n,
                idle_ms: ms(sa.gap),
                idle_count_per_frame: sa.n_gap as f64 / f,
                commit_vs_idle_us: sa.commit_vs_idle as f64 / 1e3 / ng,
            }
        })
        .collect();

    let mut passes_vec: Vec<_> = a.passes.iter().collect();
    passes_vec.sort_by(|x, y| (y.1.excl + y.1.gap).cmp(&(x.1.excl + x.1.gap)));
    let top_passes = passes_vec
        .into_iter()
        .take(max_entries)
        .map(|(&(lord, ord, k, w, h), p)| {
            let n = p.n.max(1) as f64;
            PassEntryTiming {
                list_ord: lord,
                enc_ord: ord,
                kind: kind::NAMES[(k as usize).min(kind::COUNT - 1)],
                w,
                h,
                dur_ms: ms(p.dur),
                excl_ms: ms(p.excl),
                idle_ms: ms(p.gap),
                count_per_frame: p.n as f64 / f,
                mean_us: p.dur as f64 / 1e3 / n,
                draws: p.draws as f64 / n,
                dispatches: p.dispatches as f64 / n,
                icb: p.icb as f64 / n,
                sync_counts: p.sync,
            }
        })
        .collect();

    let total_shader_dur: u64 = a.shaders.values().map(|p| p.dur).sum();
    let mut shaders_vec: Vec<_> = a.shaders.iter().collect();
    shaders_vec.sort_by(|x, y| y.1.dur.cmp(&x.1.dur));
    let top_shaders = shaders_vec
        .into_iter()
        .take(max_entries)
        .map(|(&(k, key, w, h), p)| {
            let n = p.n.max(1) as f64;
            ShaderPassTiming {
                kind: kind::NAMES[(k as usize).min(kind::COUNT - 1)],
                shader_key: key,
                tag: synth::name(key),
                w,
                h,
                dur_ms: ms(p.dur),
                excl_ms: ms(p.excl),
                pct: p.dur as f64 * 100.0 / total_shader_dur.max(1) as f64,
                count_per_frame: p.n as f64 / f,
                mean_us: p.dur as f64 / 1e3 / n,
                draws: p.draws as f64 / n,
                dispatches: p.dispatches as f64 / n,
                icb: p.icb as f64 / n,
            }
        })
        .collect();

    PassTimingSnapshot {
        frames: frames.max(1),
        lists_per_frame: a.lists as f64 / f,
        busy_ms: ms(a.busy),
        idle_in_list_ms: ms(gap_in),
        idle_list_start_ms: ms(a.list_gap),
        idle_by_barrier_ms: [ms(a.sync_gap[0]), ms(a.sync_gap[1]), ms(a.sync_gap[2])],
        bad: a.bad,
        overflow: a.overflow,
        no_slice,
        by_kind,
        top_passes,
        top_shaders,
        submits,
    }
}

/// Capture a structured snapshot of GPU pass timings averaged over `frames` frames.
/// When `reset_agg` is true, resets the accumulated aggregates after snapshotting.
pub fn snapshot(frames: u64, reset_agg: bool) -> Option<PassTimingSnapshot> {
    let mut g = STATE.lock().ok()?;
    let st = g.as_mut()?;
    if st.agg.lists == 0 {
        return None;
    }
    let no_slice = if reset_agg {
        NO_SLICE.swap(0, std::sync::atomic::Ordering::Relaxed)
    } else {
        NO_SLICE.load(std::sync::atomic::Ordering::Relaxed)
    };
    let snap = if reset_agg {
        let a = std::mem::take(&mut st.agg);
        build_snapshot(&a, frames, no_slice, 40)
    } else {
        build_snapshot(&st.agg, frames, no_slice, 40)
    };
    Some(snap)
}

/// Log per-frame averages over the last `frames` frames and reset.
pub fn dump(frames: u64) {
    let a = {
        let mut g = STATE.lock().unwrap();
        let Some(st) = g.as_mut() else { return };
        std::mem::take(&mut st.agg)
    };
    let f = frames.max(1) as f64;
    let ms = |ns: u64| ns as f64 / 1e6 / f;
    let gap_in: u64 = a.kind_gap.iter().sum();
    let mut s = format!(
        "passtime/frame: lists={:.1} busy={:.3}ms idle_in_list={:.3}ms idle_list_start={:.3}ms",
        a.lists as f64 / f,
        ms(a.busy),
        ms(gap_in),
        ms(a.list_gap)
    );
    for k in 0..kind::COUNT {
        s.push_str(&format!(" {}=dur {:.3} excl {:.3} idle {:.3} n {:.1};", kind::NAMES[k], ms(a.kind_dur[k]), ms(a.kind_excl[k]), ms(a.kind_gap[k]), a.kind_n[k] as f64 / f));
    }
    s.push_str(&format!(
        " idle_by_barrier none={:.3} masked={:.3} full={:.3} bad={} overflow={} no_slice={}",
        ms(a.sync_gap[0]),
        ms(a.sync_gap[1]),
        ms(a.sync_gap[2]),
        a.bad,
        a.overflow,
        NO_SLICE.swap(0, std::sync::atomic::Ordering::Relaxed)
    ));
    log::info!(target: "d3d", "{s}");
    let mut t = String::from("passtime idle by transition (ms/frame):");
    for p in 0..kind::COUNT {
        for k in 0..kind::COUNT {
            if a.trans_gap[p][k] != 0 {
                t.push_str(&format!(" {}->{}={:.3}", kind::NAMES[p], kind::NAMES[k], ms(a.trans_gap[p][k])));
            }
        }
    }
    log::info!(target: "d3d", "{t}");
    let mut subs: Vec<_> = a.subs.into_iter().collect();
    subs.sort_by_key(|x| x.0);
    for ((lord, q, w), sa) in subs {
        let n = sa.n.max(1) as f64;
        let ng = sa.n_gap.max(1) as f64;
        log::info!(
            target: "d3d",
            "passtime submit: L{} q{} w{} n/f={:.2} ecl->commit={:6.1}us commit->start={:6.1}us idle={:.3}ms/f idle_n/f={:.2} commit_after_idle={:6.1}us",
            lord,
            q,
            w,
            sa.n as f64 / f,
            sa.ecl_commit as f64 / 1e3 / n,
            sa.commit_start as f64 / 1e3 / n,
            ms(sa.gap),
            sa.n_gap as f64 / f,
            sa.commit_vs_idle as f64 / 1e3 / ng,
        );
    }
    let mut v: Vec<_> = a.passes.into_iter().collect();
    v.sort_by(|x, y| (y.1.excl + y.1.gap).cmp(&(x.1.excl + x.1.gap)));
    for ((lord, ord, k, w, h), p) in v.into_iter().take(60) {
        let n = p.n.max(1) as f64;
        log::info!(
            target: "d3d",
            "passtime: excl={:6.3} dur={:6.3} idle={:6.3}ms/f n/f={:.2} mean={:6.1}us L{}#{} {} {}x{} draws={:.1} disp={:.1} icb={:.1} sync={}/{}/{}",
            ms(p.excl),
            ms(p.dur),
            ms(p.gap),
            p.n as f64 / f,
            p.dur as f64 / 1e3 / n,
            lord,
            ord,
            kind::NAMES[(k as usize).min(kind::COUNT - 1)],
            w,
            h,
            p.draws as f64 / n,
            p.dispatches as f64 / n,
            p.icb as f64 / n,
            p.sync[0],
            p.sync[1],
            p.sync[2],
        );
    }
    let total: u64 = a.shaders.values().map(|p| p.dur).sum();
    let mut v: Vec<_> = a.shaders.into_iter().collect();
    v.sort_by(|x, y| y.1.dur.cmp(&x.1.dur));
    for ((k, key, w, h), p) in v.into_iter().take(60) {
        let n = p.n.max(1) as f64;
        let suffix = synth::name(key).map_or_else(String::new, |tag| format!(" [{tag}]"));
        log::info!(
            target: "d3d",
            "passtime shader: dur={:6.3}ms/f ({:4.1}%) n/f={:5.1} mean={:6.1}us {} {:016x} {}x{} draws={:.1} disp={:.1} icb={:.1}{suffix}",
            ms(p.dur),
            p.dur as f64 * 100.0 / total.max(1) as f64,
            p.n as f64 / f,
            p.dur as f64 / 1e3 / n,
            kind::NAMES[(k as usize).min(kind::COUNT - 1)],
            key,
            w,
            h,
            p.draws as f64 / n,
            p.dispatches as f64 / n,
            p.icb as f64 / n,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_queue_light_isolates_q3_timeline_and_coalesces_zero_work_blit_stamps() {
        // 1 GHz synthetic clock (`1 tick == 1 ns`) for exact nanosecond assertions.
        let freq = 1_000_000_000_u128;

        let q0_pass0 = [PassMeta {
            kind: kind::COMPUTE,
            sync: 2,
            dispatches: 4,
            shader: 0x1111,
            ..Default::default()
        }];
        // Interleaved async `Copy` (`q3`) DMA running past `q0_pass0` (`[1_200, 5_000]`),
        // followed by a second `q0` submission starting at `2_500..4_500`.
        let q3_copy = [PassMeta {
            kind: kind::UTIL,
            sync: 1,
            shader: synth::COPY_BLIT,
            ..Default::default()
        }];
        let q0_pass1 = [PassMeta {
            kind: kind::DRAW,
            sync: 2,
            draws: 10,
            w: 1280,
            h: 720,
            shader: 0x2222,
            ..Default::default()
        }];

        // Legacy (`copy_light = false`): `q3` advances shared `st.last_end` to `5_000`,
        // erasing `q0_pass1`'s true `500 ns` idle gap (`2_500 - 2_000`) AND hiding `q0_pass1`'s
        // exclusive GPU busy time (`[2_500, 4_500]` lies inside `5_000`)!
        let mut st_legacy = State { agg: Agg::default(), last_end: 0, last_end_by_q: [0; 4] };
        resolve_slice_into(&mut st_legacy, 0, 0, 0, 900, 950, &q0_pass0, &[1_000, 2_000], false, freq);
        resolve_slice_into(&mut st_legacy, 1, 3, 0, 950, 980, &q3_copy, &[1_200, 5_000], false, freq);
        resolve_slice_into(&mut st_legacy, 2, 0, 0, 2_100, 2_200, &q0_pass1, &[2_500, 4_500], false, freq);
        assert_eq!(st_legacy.last_end, 5_000);
        assert_eq!(st_legacy.agg.list_gap, 0, "legacy shared timeline loses q0 idle gap behind q3 end");
        assert_eq!(st_legacy.agg.kind_excl[kind::DRAW as usize], 0);

        // `AW2_COPY_QUEUE_LIGHT=1` (`copy_light = true`): `q3` tracks its own `last_end_by_q[3] = 5_000`
        // without polluting `st.last_end` (`2_000 -> 4_500`), preserving `q0`'s exact `500 ns` `list_gap`
        // and `2_000 ns` `DRAW` exclusive busy time (`busy = 1_000 + 2_000 = 3_000 ns`)!
        let mut st_iso = State { agg: Agg::default(), last_end: 0, last_end_by_q: [0; 4] };
        resolve_slice_into(&mut st_iso, 0, 0, 0, 900, 950, &q0_pass0, &[1_000, 2_000], true, freq);
        resolve_slice_into(&mut st_iso, 1, 3, 0, 950, 980, &q3_copy, &[1_200, 5_000], true, freq);
        resolve_slice_into(&mut st_iso, 2, 0, 0, 2_100, 2_200, &q0_pass1, &[2_500, 4_500], true, freq);
        assert_eq!(st_iso.last_end, 4_500);
        assert_eq!(st_iso.last_end_by_q[3], 5_000);
        assert_eq!(st_iso.agg.list_gap, 500, "isolated q0 timeline must preserve exact 500ns list_gap");
        assert_eq!(st_iso.agg.kind_excl[kind::DRAW as usize], 2_000);
        assert_eq!(st_iso.agg.busy, 3_000);
        assert_eq!(st_iso.agg.kind_dur[kind::UTIL as usize], 3_800, "q3 pass duration still reported in kind_dur");

        // Zero-work render/clear/util and zero-dispatch compute/Blit encoders missing one
        // boundary timestamp (`[0, 6_000]` or `[6_000, u64::MAX]`) coalesce cleanly (`bad == 0`,
        // `dur == 0`) regardless of `copy_light`, while non-empty passes (`draws > 0` /
        // `dispatches > 0`) still flag `bad == 1` on missing or inverted timestamps.
        let zero_work_clear = [PassMeta {
            kind: kind::CLEAR,
            sync: 1,
            shader: synth::CLEAR_PASS,
            ..Default::default()
        }];
        let zero_work_cs = [PassMeta {
            kind: kind::COMPUTE,
            sync: 1,
            shader: synth::COPY_BLIT,
            ..Default::default()
        }];
        let real_work_cs = [PassMeta {
            kind: kind::COMPUTE,
            sync: 1,
            dispatches: 1,
            shader: 0x3333,
            ..Default::default()
        }];

        resolve_slice_into(&mut st_legacy, 3, 0, 0, 5_000, 5_100, &zero_work_clear, &[0, 5_500], false, freq);
        resolve_slice_into(&mut st_legacy, 4, 0, 0, 5_500, 5_600, &zero_work_cs, &[6_000, u64::MAX], false, freq);
        assert_eq!(st_legacy.agg.bad, 0, "0-work clear and 0-work compute must coalesce even when copy_light=false");

        resolve_slice_into(&mut st_iso, 3, 0, 0, 5_000, 5_100, &zero_work_cs, &[6_000, u64::MAX], true, freq);
        resolve_slice_into(&mut st_iso, 4, 3, 0, 5_200, 5_300, &zero_work_cs, &[0, 6_500], true, freq);
        assert_eq!(st_iso.agg.bad, 0, "0-work Blit/compute boundary missing one endpoint must coalesce cleanly");

        resolve_slice_into(&mut st_iso, 5, 0, 0, 7_000, 7_100, &real_work_cs, &[7_500, u64::MAX], true, freq);
        assert_eq!(st_iso.agg.bad, 1, "non-empty dispatch missing end timestamp must still count as bad");
    }

    #[test]
    fn quiescent_heap_pool_counts_and_deferred_invalidation() {
        let mut p = PoolState::new(HEAPS);
        // First 3 acquisitions pack onto heap 0 (`slices 0, 1, 2`), leaving heaps 1..7 untouched.
        let s0 = p.acquire_slice().expect("s0");
        let s1 = p.acquire_slice().expect("s1");
        let s2 = p.acquire_slice().expect("s2");
        assert_eq!((s0, s1, s2), (0, 1, 2));
        assert_eq!(p.active_count[0], 3);
        assert_eq!(p.clean_mask[0], 0b1111_1000);

        // Dropping `s0` (`used = 4`) while `s1` and `s2` are still active MUST NOT invalidate heap 0,
        // and MUST NOT return slice 0 to `clean_mask[0]` prematurely.
        assert_eq!(p.release_slice(s0, 4), None);
        assert_eq!(p.active_count[0], 2);
        assert_eq!(p.dirty_mask[0], 0b0000_0001);
        assert_eq!(p.clean_mask[0], 0b1111_1000);

        // Next acquisition on active heap 0 skips dirty slice 0 and takes clean slice 3.
        let s3 = p.acquire_slice().expect("s3");
        assert_eq!(s3, 3);
        assert_eq!(p.active_count[0], 3);

        // Dropping an unused slice (`s2`, `used = 0`) returns its bit directly to `clean_mask[0]`
        // without invalidating while `s1` and `s3` remain active.
        assert_eq!(p.release_slice(s2, 0), None);
        assert_eq!(p.active_count[0], 2);
        assert_eq!(p.clean_mask[0] & (1 << 2), 1 << 2);

        // Dropping `s1` (`used = 2`) still leaves `s3` active -> still no invalidation!
        assert_eq!(p.release_slice(s1, 2), None);
        assert_eq!(p.active_count[0], 1);
        assert_eq!(p.dirty_mask[0], 0b0000_0011);

        // Dropping the LAST active slice `s3` (`used = 6`) brings `active_count[0] == 0` with
        // `dirty_mask[0] != 0` -> triggers exactly ONE quiescent whole-heap invalidation on heap 0
        // and restores all 8 slices of heap 0 to `clean_mask[0] == 0xFF`!
        assert_eq!(p.release_slice(s3, 6), Some(0));
        assert_eq!(p.active_count[0], 0);
        assert_eq!(p.dirty_mask[0], 0);
        assert_eq!(p.clean_mask[0], 0xFF);

        // Next burst after heap 0 drained advances FIFO ring cursor to heap 1 (`slice == 8`).
        let next = p.acquire_slice().expect("next burst");
        assert_eq!(next, PER_HEAP as u32);
        assert_eq!(p.release_slice(next, 0), None, "0-used quiescent release needs no invalidation");

        // Exhaust all 64 slices across all 8 heaps, verify 65th returns None, then drain cleanly.
        let mut all = Vec::new();
        while let Some(sl) = p.acquire_slice() {
            all.push(sl);
        }
        assert_eq!(all.len(), HEAPS * PER_HEAP);
        assert_eq!(p.acquire_slice(), None);
        let mut invalidated_heaps = Vec::new();
        for sl in all {
            if let Some(h) = p.release_slice(sl, 2) {
                invalidated_heaps.push(h);
            }
        }
        invalidated_heaps.sort_unstable();
        assert_eq!(invalidated_heaps, (0..HEAPS).collect::<Vec<_>>());

        if super::super::device().is_some() {
            let (heaps, per_heap) = dedicated_heap_pool_counts().expect("passtiming shared pool");
            assert_eq!(heaps, 8, "passtiming must allocate strictly 8 MTL4CounterHeaps on AGX");
            assert_eq!(per_heap, 8, "each 4096-entry heap must expose 8 slices of 512 timestamps");
        }
    }

    #[test]
    fn port_pass_timing_precedence_canonical_beats_alias() {
        let _lock = super::super::env_test_lock();
        let prev_p = std::env::var_os("PORT_PASS_TIMING");
        let prev_a = std::env::var_os("AW2_PASS_TIMING");
        struct Restore(Option<std::ffi::OsString>, Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("PORT_PASS_TIMING", v),
                    None => std::env::remove_var("PORT_PASS_TIMING"),
                }
                match &self.1 {
                    Some(v) => std::env::set_var("AW2_PASS_TIMING", v),
                    None => std::env::remove_var("AW2_PASS_TIMING"),
                }
            }
        }
        let _restore = Restore(prev_p, prev_a);

        std::env::remove_var("PORT_PASS_TIMING");
        std::env::remove_var("AW2_PASS_TIMING");
        assert!(!enabled_from_env());
        assert!(!split_from_env());

        // Legacy alias still works.
        std::env::set_var("AW2_PASS_TIMING", "1");
        assert!(enabled_from_env());
        assert!(!split_from_env());
        std::env::set_var("AW2_PASS_TIMING", "2");
        assert!(enabled_from_env());
        assert!(split_from_env());

        // Canonical overrides alias (off beats split, split beats off).
        std::env::set_var("PORT_PASS_TIMING", "0");
        assert!(!enabled_from_env());
        assert!(!split_from_env());

        std::env::set_var("AW2_PASS_TIMING", "0");
        std::env::set_var("PORT_PASS_TIMING", "2");
        assert!(enabled_from_env());
        assert!(split_from_env());

        // Empty canonical falls back to alias.
        std::env::set_var("PORT_PASS_TIMING", "");
        std::env::set_var("AW2_PASS_TIMING", "1");
        assert!(enabled_from_env());
        assert!(!split_from_env());
    }

    #[test]
    fn ml_pass_accounts_gpu_busy_and_flags_inverted_timestamps_honestly() {
        let freq = 1_000_000_000_u128;
        let metas = [
            PassMeta {
                kind: kind::COMPUTE,
                sync: 1,
                dispatches: 2,
                shader: 0x100,
                ..Default::default()
            },
            PassMeta {
                kind: kind::ML,
                sync: 1,
                dispatches: 1,
                w: 1440,
                h: 810,
                shader: synth::METALFX_TEMPORAL,
                ..Default::default()
            },
            PassMeta {
                kind: kind::COMPUTE,
                sync: 1,
                dispatches: 1,
                shader: 0x200,
                ..Default::default()
            },
            // Inverted ML timestamps (e < s) must NOT be silently clamped to 0.
            PassMeta {
                kind: kind::ML,
                sync: 1,
                dispatches: 1,
                w: 1440,
                h: 810,
                shader: synth::METALFX_SPATIAL,
                ..Default::default()
            },
        ];
        // Pre-compute: [1000, 1500], ML temporal (0-dispatch pre-sync start=0 -> bracketed from
        // prev_end=1500 to 3500), post-compute: [3500, 4000], inverted ML spatial: [4000, 3900]
        // -> honestly flagged as bad == 1.
        let ts = [1000, 1500, 0, 3500, 3500, 4000, 4000, 3900];
        let mut st = State { agg: Agg::default(), last_end: 0, last_end_by_q: [0; 4] };
        resolve_slice_into(&mut st, 0, 0, 0, 900, 950, &metas, &ts, false, freq);

        assert_eq!(st.agg.bad, 1);
        assert_eq!(st.agg.kind_dur[kind::ML as usize], 2000);
        assert_eq!(st.agg.kind_excl[kind::ML as usize], 2000);
        assert_eq!(st.agg.kind_n[kind::ML as usize], 1);
        assert_eq!(st.agg.busy, 3000);
        assert_eq!(st.agg.sync_gap[1], 0);
        assert_eq!(synth::name(synth::METALFX_TEMPORAL), Some("port:metalfx_temporal"));
        assert_eq!(synth::name(synth::METALFX_SPATIAL), Some("port:metalfx_spatial"));

        // A new submission starting with an ML pass whose 0-dispatch pre-sync start resolved
        // to 0 must NOT backfill from the previous submission's `st.last_end` (which would
        // absorb inter-submission idle time into ML duration and busy time).
        let ml_only = [PassMeta {
            kind: kind::ML,
            sync: 1,
            dispatches: 1,
            w: 1440,
            h: 810,
            shader: synth::METALFX_TEMPORAL,
            ..Default::default()
        }];
        resolve_slice_into(&mut st, 1, 0, 0, 5_000, 5_100, &ml_only, &[0, 8_000], false, freq);
        assert_eq!(st.agg.bad, 2);
        assert_eq!(st.agg.kind_dur[kind::ML as usize], 2000);
        assert_eq!(st.agg.kind_n[kind::ML as usize], 1);
        assert_eq!(st.agg.busy, 3000);

        // An ML pass with missing start immediately after a bad pass in the same list must
        // likewise NOT backfill across the skipped bad pass.
        let after_bad = [
            PassMeta {
                kind: kind::COMPUTE,
                sync: 1,
                dispatches: 1,
                shader: 0x300,
                ..Default::default()
            },
            PassMeta {
                kind: kind::COMPUTE,
                sync: 1,
                dispatches: 1,
                shader: 0x301,
                ..Default::default()
            },
            PassMeta {
                kind: kind::ML,
                sync: 1,
                dispatches: 1,
                w: 1440,
                h: 810,
                shader: synth::METALFX_SPATIAL,
                ..Default::default()
            },
        ];
        resolve_slice_into(
            &mut st,
            2,
            0,
            0,
            9_000,
            9_100,
            &after_bad,
            &[10_000, 10_500, 0, 0, 0, 12_000],
            false,
            freq,
        );
        assert_eq!(st.agg.bad, 4);
        assert_eq!(st.agg.kind_dur[kind::ML as usize], 2000);
        assert_eq!(st.agg.kind_n[kind::ML as usize], 1);
        assert_eq!(st.agg.busy, 3500);
    }

    #[test]
    fn discard_ml_drops_unsynchronized_span_blocks_chained_ml_and_reserves_slots() {
        let Some(mut log) = PassLog::acquire() else {
            return;
        };
        let ml0_s = log.open_ml(synth::METALFX_TEMPORAL, 1440, 810, 1).expect("ml0_s");
        assert!(log.has_pending_ml());
        assert_eq!(log.next_slot, 2);
        log.discard_ml();
        assert!(!log.has_pending_ml());
        assert!(log.metas.is_empty());
        assert!(log.slots.is_empty());
        assert_eq!(log.next_slot, 2);
        assert!(log.close_ml().is_none());
        // A back-to-back scaler without an intervening timed encoder must not open an ML span
        // (its 0-dispatch start would otherwise falsely bracket back across the discarded pass).
        assert!(log.open_ml(synth::METALFX_SPATIAL, 1440, 810, 1).is_none());
        assert_eq!(log.next_slot, 2);
        // Opening a regular timed encoder MUST NOT reuse the discarded ML pass's slot index
        // (prevents an earlier Fragment timestamp write from racing with the new pass's start).
        let cs_s = log.open(kind::COMPUTE, 1).expect("cs_s");
        assert_eq!(cs_s, ml0_s + 2);
        let cs_e = log.close().expect("cs_e");
        assert_eq!(cs_e, ml0_s + 3);
        let ml1_s = log.open_ml(synth::METALFX_SPATIAL, 1440, 810, 1).expect("ml1_s");
        assert_eq!(ml1_s, ml0_s + 4);
        let ml1_e = log.close_ml().expect("ml1_e");
        assert_eq!(ml1_e, ml0_s + 5);
        assert_eq!(log.next_slot, 6);
        assert_eq!(log.metas.len(), 2);
        assert_eq!(log.slots, vec![2, 4]);
        // Packing resolved counter-heap timestamps must skip the reserved discarded pair [0, 1].
        let raw_ts = [999, 0, 1_000, 1_500, 1_500, 3_500];
        assert_eq!(pack_pass_timestamps(&log.slots, &raw_ts), vec![1_000, 1_500, 1_500, 3_500]);
    }

    #[test]
    fn build_snapshot_exports_per_kind_pass_shader_and_submit_timings() {
        let freq = 1_000_000_000_u128; // 1 tick = 1 ns
        let metas = [
            PassMeta { kind: kind::DRAW, sync: 1, draws: 12, w: 1920, h: 1080, shader: 0x1111, ..Default::default() },
            PassMeta { kind: kind::ML, sync: 1, dispatches: 1, w: 1920, h: 1080, shader: synth::METALFX_TEMPORAL, ..Default::default() },
        ];
        let mut st = State { agg: Agg::default(), last_end: 0, last_end_by_q: [0; 4] };
        resolve_slice_into(
            &mut st,
            0,
            0,
            0,
            500_000,
            600_000,
            &metas,
            &[1_000_000, 3_000_000, 3_500_000, 4_500_000],
            false,
            freq,
        );
        let snap = build_snapshot(&st.agg, 2, 0, 16);
        assert_eq!(snap.frames, 2);
        assert!((snap.busy_ms - 1.5).abs() < 1e-6); // (2ms + 1ms) / 2 frames
        assert!((snap.idle_in_list_ms - 0.25).abs() < 1e-6); // 0.5ms / 2 frames
        assert_eq!(snap.by_kind.len(), kind::COUNT);
        assert_eq!(snap.top_passes.len(), 2);
        assert_eq!(snap.top_shaders.len(), 2);
        assert_eq!(snap.top_shaders[0].shader_key, 0x1111);
        assert_eq!(snap.top_shaders[1].tag, Some("port:metalfx_temporal"));
        assert_eq!(snap.submits.len(), 1);
        assert!((snap.submits[0].ecl_to_commit_us - 100.0).abs() < 1e-3);
    }

    #[test]
    fn window_capture_filters_out_of_window_frames_and_waits_for_deferred_resolution() {
        let freq = 1_000_000_000_u128; // 1 tick = 1 ns
        let pass_pre = [PassMeta { kind: kind::DRAW, sync: 1, draws: 1, w: 640, h: 360, shader: 0xAAAA, ..Default::default() }];
        let pass_in = [PassMeta { kind: kind::COMPUTE, sync: 1, dispatches: 2, w: 1920, h: 1080, shader: 0xBBBB, ..Default::default() }];
        let pass_post = [PassMeta { kind: kind::DRAW, sync: 1, draws: 3, w: 1920, h: 1080, shader: 0xCCCC, ..Default::default() }];

        // Window covers strictly GPU submission frames [10, 12) => frames 10 and 11.
        configure_window(10, Some(12));

        // Pre-window frame 9 submission is rejected even if it resolves while the window is open.
        let (gen_pre, gen_f10, gen_f11, gen_post) = {
            let mut wg = WINDOW.lock().unwrap();
            let w = wg.as_mut().unwrap();
            let g9 = w.register_submission(9);
            let g10 = w.register_submission(10);
            let g11 = w.register_submission(11);
            let g12 = w.register_submission(12);
            assert_eq!(w.in_window_pending(), 2);
            (g9, g10, g11, g12)
        };
        assert_eq!(gen_pre, None);
        assert!(gen_f10.is_some());
        assert_eq!(gen_f10, gen_f11);
        assert_eq!(gen_post, None);

        // Seal window while frames 10 & 11 are still in-flight on the GPU.
        close_window(12);
        assert!(!wait_window_resolved(Duration::from_millis(5)));

        // Resolve frame 9 (pre-window), frame 10, frame 11 (deferred on another thread),
        // and frame 12 (post-window) out-of-band.
        let g10 = gen_f10.unwrap();
        let g11 = gen_f11.unwrap();
        let resolver = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            let notify = {
                let mut wg = WINDOW.lock().unwrap();
                let w = wg.as_mut().unwrap();
                // Pre-window frame 9 and post-window frame 12 must not be accepted.
                assert!(!w.accepts_frame(9));
                assert!(!w.accepts_frame(12));
                let _ = &pass_pre;
                let _ = &pass_post;

                // Resolve frame 10 (2 ms busy) and frame 11 (4 ms busy).
                assert!(w.accepts_frame(10));
                resolve_slice_into(&mut w.state, 0, 0, 0, 900_000, 950_000, &pass_in, &[1_000_000, 3_000_000], false, freq);
                assert!(!w.finish_submission(g10, 10));

                assert!(w.accepts_frame(11));
                resolve_slice_into(&mut w.state, 0, 0, 0, 4_900_000, 4_950_000, &pass_in, &[5_000_000, 9_000_000], false, freq);
                w.finish_submission(g11, 11)
            };
            assert!(notify);
            WINDOW_CV.notify_all();
        });

        assert!(
            wait_window_resolved(Duration::from_secs(1)),
            "wait_window_resolved must wake once all in-window submissions finish"
        );
        resolver.join().unwrap();

        // Provisional peek must observe the accumulated GPU passes without closing or consuming them.
        let peeked = try_peek_window_snapshot(2).expect("peek window snapshot");
        assert!((peeked.busy_ms - 3.0).abs() < 1e-6);

        let snap = take_window_snapshot(2).expect("window snapshot");
        assert_eq!(snap.frames, 2);
        assert!((snap.busy_ms - 3.0).abs() < 1e-6, "expected (2ms + 4ms)/2 = 3.0ms, got {}", snap.busy_ms);
        assert_eq!(snap.top_shaders.len(), 1);
        assert_eq!(snap.top_shaders[0].shader_key, 0xBBBB);

        // Open-ended window tightened by close_window(22): an uncommitted frame 22 submission
        // must not stall wait_window_resolved, and dropping an unresolved PassLog decrements pending.
        configure_window(20, None);
        let (g20, g22) = {
            let mut wg = WINDOW.lock().unwrap();
            let w = wg.as_mut().unwrap();
            (w.register_submission(20).unwrap(), w.register_submission(22).unwrap())
        };
        // Seal window at [20, 22): frame 22 is excluded immediately, leaving only frame 20 pending.
        close_window(22);
        {
            let wg = WINDOW.lock().unwrap();
            assert_eq!(wg.as_ref().unwrap().in_window_pending(), 1);
            assert!(!wg.as_ref().unwrap().accepts_frame(22));
        }
        // Dropping frame 20 without resolving brings in-window pending to 0 (no deadlock).
        let notify = {
            let mut wg = WINDOW.lock().unwrap();
            wg.as_mut().unwrap().finish_submission(g20, 20)
        };
        assert!(notify);
        WINDOW_CV.notify_all();
        assert!(wait_window_resolved(Duration::from_millis(50)));
        // Clean up frame 22 bookkeeping and deactivate window.
        {
            let mut wg = WINDOW.lock().unwrap();
            let _ = wg.as_mut().unwrap().finish_submission(g22, 22);
        }
        assert!(take_window_snapshot(2).is_none());
    }
}
