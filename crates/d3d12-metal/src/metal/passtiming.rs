//! Per-encoder GPU intervals (`PORT_PASS_TIMING=1`, legacy alias `AW2_PASS_TIMING`, diagnostics).
//!
//! By default each encoder writes a relaxed-granularity timestamp when it opens and
//! before it ends (relaxed timestamps snap to encoder boundaries and don't
//! split or serialize work). The logs of a submission are resolved on the CPU
//! when its timeline value completes. Intervals are walked in submission
//! order: an encoder's duration is `end - start`; the GPU idle before it is
//! how far its start lies past the latest end seen so far. [`dump`] logs
//! per-frame busy time, idle by encoder kind / barrier / transition, and the
//! costliest encoders.
//!
//! With PORT_PASS_TIMING_COMPUTE_BOUNDARIES=1, command-buffer timestamps
//! enclose regular compute encoders, including blit and zero-work encoders.
//! This may serialize work. These wider intervals are diagnostic only.
//!
//! Logs use fixed slices of a few shared counter heaps (the system limits
//! the number and size of counter heaps; the app needs its own).

use super::query::MtlCounterHeap;
use objc2::rc::Retained;
use objc2_foundation::NSRange;
use objc2_metal::*;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

mod slices;

/// Heap entries per slice. A recording starts with one slice, using
/// two entries per encoder. Split mode can use one encoder per dispatch.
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
    pub const METALFX_DENOISED: u64 = 0xffff_ff00_0000_000d;
    pub const METALFX_FRAME_INTERP: u64 = 0xffff_ff00_0000_000e;
    pub const CUBIN: u64 = 0xffff_ff00_0000_000f;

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
            METALFX_DENOISED => Some("port:metalfx_denoised"),
            METALFX_FRAME_INTERP => Some("port:metalfx_frame_interp"),
            CUBIN => Some("port:cubin"),
            _ => None,
        }
    }
}

/// Stage slots in the portable recipe, including emulated stages. Preserve
/// each stage's own producer, since a linked pair can mix DXBC and DXIL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PipelineStages<T> {
    pub vs: Option<T>,
    pub ps: Option<T>,
    pub cs: Option<T>,
    pub gs: Option<T>,
    pub hs: Option<T>,
    pub ds: Option<T>,
    pub as_: Option<T>,
    pub ms: Option<T>,
}

pub type PipelineStageKeys = PipelineStages<u128>;
pub(crate) type StageArtifacts<'a> = PipelineStages<&'a dxil_metal::CompiledShader>;

impl StageArtifacts<'_> {
    pub(crate) fn keys(self) -> PipelineStageKeys {
        self.map(|s| s.key)
    }

    pub(crate) fn producers(self) -> PipelineStages<dxil_metal::ShaderProducer> {
        self.map(|s| s.producer)
    }
}

impl<T> Default for PipelineStages<T> {
    fn default() -> Self {
        Self {
            vs: None,
            ps: None,
            cs: None,
            gs: None,
            hs: None,
            ds: None,
            as_: None,
            ms: None,
        }
    }
}

impl<T> PipelineStages<T> {
    pub fn named(self) -> [(&'static str, Option<T>); 8] {
        [
            ("vs", self.vs),
            ("ps", self.ps),
            ("cs", self.cs),
            ("gs", self.gs),
            ("hs", self.hs),
            ("ds", self.ds),
            ("as", self.as_),
            ("ms", self.ms),
        ]
    }

    fn map<U>(self, f: impl Fn(T) -> U) -> PipelineStages<U> {
        PipelineStages {
            vs: self.vs.map(&f),
            ps: self.ps.map(&f),
            cs: self.cs.map(&f),
            gs: self.gs.map(&f),
            hs: self.hs.map(&f),
            ds: self.ds.map(&f),
            as_: self.as_.map(&f),
            ms: self.ms.map(&f),
        }
    }
}

/// Variant inputs distinguishing device-specific PSO specializations built from the same
/// stage shaders or portable recipe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PipelineVariantInputs {
    pub tbuf_has_read: bool,
    pub tbuf_has_write: bool,
    pub tbuf_read_volatile: bool,
    pub tbuf_write_volatile: bool,
    pub tbuf_read_mask: u64,
    pub tbuf_write_mask: u64,
    pub tbuf_spec_gen: u64,
    pub icb_enabled: bool,
    pub lazy_icb: bool,
    pub pin_tg: bool,
    pub threadgroup: [u32; 3],
    pub immut_opt: bool,
    pub pso_opt_v2: bool,
    pub null_ps_elided: bool,
    pub sched_salt: u128,
}

/// Canonical identity of one PSO variant or internal synthetic GPU operation that contributes
/// work to a Metal encoder.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ContributorKey {
    /// Compact 64-bit shader identifier (compute: `cs as u64`; graphics: `vs ^ ps.rot1`;
    /// mesh: `ms ^ ps.rot1 ^ as.rot2`; synthetic: `synth::*`).
    pub shader_key: u64,
    /// Human-readable internal tag (e.g. `"port:metalfx_temporal"`, `"aw2:copy_blit"`) when synthetic.
    pub tag: Option<&'static str>,
    /// Pipeline kind: `"compute"`, `"graphics"`, `"geometry"`, `"tessellation"`, `"mesh"`, `"synthetic"`.
    pub pso_kind: &'static str,
    /// Process-unique PSO object UID (`0` for synthetic or legacy entries).
    pub pso_uid: u64,
    /// Portable `PsoManifest` recipe key (`hash128(encode_recipe(...))`), when available.
    pub portable_recipe_key: Option<u128>,
    /// Base device PSO cache key before `air_tbuf` specialization mixing.
    pub base_device_key: Option<u128>,
    /// Active device PSO cache key passed to `dxil_metal::pso_cache::PipelineCache`.
    pub device_key: Option<u128>,
    /// Full 128-bit stage shader keys (`CompiledShader::key`).
    pub stages: PipelineStageKeys,
    /// From the actual artifact, even on cache hits. Leave absent for synthetic
    /// work without a source artifact. A historical artifact can say Unrecorded.
    pub stage_producers: PipelineStages<dxil_metal::ShaderProducer>,
    /// Variant inputs explaining why this exact device PSO key was produced.
    pub variant: PipelineVariantInputs,
}

impl ContributorKey {
    pub fn synthetic(synth_key: u64) -> Self {
        Self {
            shader_key: synth_key,
            tag: synth::name(synth_key),
            pso_kind: "synthetic",
            pso_uid: 0,
            portable_recipe_key: None,
            base_device_key: None,
            device_key: None,
            stages: PipelineStageKeys::default(),
            stage_producers: Default::default(),
            variant: PipelineVariantInputs::default(),
        }
    }

    pub fn legacy(enc_kind: u8, shader_key: u64) -> Self {
        if let Some(tag) = synth::name(shader_key) {
            return Self {
                shader_key,
                tag: Some(tag),
                pso_kind: "synthetic",
                pso_uid: 0,
                portable_recipe_key: None,
                base_device_key: None,
                device_key: None,
                stages: PipelineStageKeys::default(),
                stage_producers: Default::default(),
                variant: PipelineVariantInputs::default(),
            };
        }
        let pso_kind = match enc_kind {
            kind::COMPUTE => "compute",
            kind::DRAW => "graphics",
            _ => "synthetic",
        };
        Self {
            shader_key,
            tag: None,
            pso_kind,
            pso_uid: 0,
            portable_recipe_key: None,
            base_device_key: None,
            device_key: None,
            stages: PipelineStageKeys::default(),
            stage_producers: Default::default(),
            variant: PipelineVariantInputs::default(),
        }
    }
}

/// First dynamic contributor ID (`1..=14` are pre-assigned to `synth::*` constants for
/// lock-free hot-path attribution of internal utility/copy/clear/ML passes).
const FIRST_DYNAMIC_CONTRIB_ID: u32 = 16;

/// Lock-free mapping from `synth::*` constants to fixed contributor IDs `1..=15`.
#[inline]
pub const fn synth_contrib_id(synth_key: u64) -> u32 {
    match synth_key {
        synth::CLEAR_CS => 1,
        synth::CLEAR_UAV => 2,
        synth::UPSCALE => 3,
        synth::COPY_BLIT => 4,
        synth::EI_EXPAND => 5,
        synth::RT_ACCEL => 6,
        synth::RT_RAYS => 7,
        synth::CLEAR_PASS => 8,
        synth::RESOLVE => 9,
        synth::FILL_OCCL => 10,
        synth::METALFX_TEMPORAL => 11,
        synth::METALFX_SPATIAL => 12,
        synth::METALFX_DENOISED => 13,
        synth::METALFX_FRAME_INTERP => 14,
        synth::CUBIN => 15,
        _ => 0,
    }
}

const fn synth_key_from_contrib_id(id: u32) -> Option<u64> {
    match id {
        1 => Some(synth::CLEAR_CS),
        2 => Some(synth::CLEAR_UAV),
        3 => Some(synth::UPSCALE),
        4 => Some(synth::COPY_BLIT),
        5 => Some(synth::EI_EXPAND),
        6 => Some(synth::RT_ACCEL),
        7 => Some(synth::RT_RAYS),
        8 => Some(synth::CLEAR_PASS),
        9 => Some(synth::RESOLVE),
        10 => Some(synth::FILL_OCCL),
        11 => Some(synth::METALFX_TEMPORAL),
        12 => Some(synth::METALFX_SPATIAL),
        13 => Some(synth::METALFX_DENOISED),
        14 => Some(synth::METALFX_FRAME_INTERP),
        15 => Some(synth::CUBIN),
        _ => None,
    }
}

struct ContributorRegistry {
    by_key: HashMap<ContributorKey, u32>,
    entries: Vec<ContributorKey>,
}

fn contrib_registry() -> &'static RwLock<ContributorRegistry> {
    static REG: OnceLock<RwLock<ContributorRegistry>> = OnceLock::new();
    REG.get_or_init(|| {
        RwLock::new(ContributorRegistry {
            by_key: HashMap::with_capacity(256),
            entries: Vec::with_capacity(256),
        })
    })
}

/// Intern a PSO or custom contributor identity, returning a stable non-zero contributor ID.
pub fn intern_contributor(key: ContributorKey) -> u32 {
    if key.pso_kind == "synthetic" && key.pso_uid == 0 && key.device_key.is_none() {
        let sid = synth_contrib_id(key.shader_key);
        if sid != 0 {
            return sid;
        }
    }
    let reg = contrib_registry();
    if let Some(&id) = reg.read().unwrap().by_key.get(&key) {
        return id;
    }
    let mut g = reg.write().unwrap();
    if let Some(&id) = g.by_key.get(&key) {
        return id;
    }
    let id = FIRST_DYNAMIC_CONTRIB_ID.saturating_add(g.entries.len() as u32);
    g.entries.push(key.clone());
    g.by_key.insert(key, id);
    id
}

/// A pipeline only needs a process-lifetime identity while a consumer is recording.
pub(crate) fn intern_pipeline_contributor(key: &ContributorKey) -> u32 {
    if enabled()
        || super::pipeline::lifecycle::collect_window()
        || super::cmdlist::depth_trace_enabled()
        || super::recipe_trace::selected(key)
    {
        intern_contributor(key.clone())
    } else {
        0
    }
}

/// Resolve an interned contributor ID back to its full [`ContributorKey`].
pub fn lookup_contributor(id: u32) -> Option<ContributorKey> {
    if id == 0 {
        return None;
    }
    if let Some(sk) = synth_key_from_contrib_id(id) {
        return Some(ContributorKey::synthetic(sk));
    }
    let idx = id.checked_sub(FIRST_DYNAMIC_CONTRIB_ID)? as usize;
    contrib_registry().read().unwrap().entries.get(idx).cloned()
}

// Most draws miss a narrow recipe filter. Check the interned identity
// under the registry read lock and clone only on a hit.
pub(super) fn traced_contributor(id: u32) -> Option<ContributorKey> {
    let idx = id.checked_sub(FIRST_DYNAMIC_CONTRIB_ID)? as usize;
    let reg = contrib_registry().read().unwrap();
    let key = reg.entries.get(idx)?;
    super::recipe_trace::selected(key).then(|| key.clone())
}

fn intern_legacy_shader_contributor(enc_kind: u8, shader_key: u64) -> u32 {
    let sid = synth_contrib_id(shader_key);
    if sid != 0 {
        return sid;
    }
    intern_contributor(ContributorKey::legacy(enc_kind, shader_key))
}

fn hash_contrib_group(enc_kind: u8, ids: &[u32]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ (enc_kind as u64);
    for &id in ids {
        h ^= id as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// One contributor's operation counts within a single GPU encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassContribCount {
    pub contrib_id: u32,
    pub draws: u32,
    pub dispatches: u32,
    pub icb: u32,
}

/// What one encoder recorded.
#[derive(Clone, Default)]
pub struct PassMeta {
    pub kind: u8,
    /// Opening queue barrier: 0 none, 1 stage-masked, 2 all → all.
    pub sync: u8,
    pub draws: u32,
    pub dispatches: u32,
    pub icb: u32,
    pub w: u32,
    pub h: u32,
    /// First/representative 64-bit shader key for legacy single-shader callers and unit tests.
    /// Multi-contributor attribution always uses [`Self::contributors`].
    pub shader: u64,
    /// All unique PSO/synthetic contributors executed inside this encoder, preserving first-seen
    /// order and exact per-contributor draw/dispatch/ICB counts.
    pub contributors: Vec<PassContribCount>,
}

impl PassMeta {
    /// Record work performed by `contrib_id` inside this encoder without overwriting earlier
    /// contributors.
    #[inline]
    pub fn record_contributor(
        &mut self,
        contrib_id: u32,
        shader_key: u64,
        draws: u32,
        dispatches: u32,
        icb: u32,
    ) {
        self.draws = self.draws.saturating_add(draws);
        self.dispatches = self.dispatches.saturating_add(dispatches);
        self.icb = self.icb.saturating_add(icb);
        if self.shader == 0 && shader_key != 0 {
            self.shader = shader_key;
        }
        let cid = if contrib_id != 0 {
            contrib_id
        } else if shader_key != 0 {
            intern_legacy_shader_contributor(self.kind, shader_key)
        } else {
            return;
        };
        if let Some(last) = self.contributors.last_mut() {
            if last.contrib_id == cid {
                last.draws = last.draws.saturating_add(draws);
                last.dispatches = last.dispatches.saturating_add(dispatches);
                last.icb = last.icb.saturating_add(icb);
                return;
            }
        }
        if let Some(existing) = self.contributors.iter_mut().find(|c| c.contrib_id == cid) {
            existing.draws = existing.draws.saturating_add(draws);
            existing.dispatches = existing.dispatches.saturating_add(dispatches);
            existing.icb = existing.icb.saturating_add(icb);
        } else {
            self.contributors.push(PassContribCount { contrib_id: cid, draws, dispatches, icb });
        }
    }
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
    slices: slices::Slices,
    metas: Vec<PassMeta>,
    /// Logical start-slot offset within the recording (`0, 2, 4, ...`) for each entry in
    /// `metas`; decoupled from `metas.len()` so discarded ML timestamp slots are
    /// never reused within the same recording.
    slots: Vec<u16>,
    cur: PassMeta,
    /// Logical start-slot offset reserved for the currently open encoder.
    cur_slot: u16,
    /// The open encoder has a start timestamp.
    open: bool,
    /// Opaque MetalFX / ML pass bracketed between the pre-sync encoder's end
    /// timestamp and the next encoder's opening timestamp (zero extra encoders),
    /// paired with its reserved logical start-slot offset.
    pending_ml: Option<(PassMeta, u16)>,
    /// True if an ML pass was discarded with no intervening timed encoder yet;
    /// prevents a back-to-back scaler on `Encoder::None` from falsely bracketing
    /// back across the discarded scaler to `st.last_end`.
    prev_discarded_ml: bool,
    /// Monotonically advancing slot cursor across all owned slices (always
    /// a multiple of 2). Never rolled back on `discard_ml()`, preventing unordered
    /// GPU writes from racing on a reused slot and tracking the dirty range for `Drop`.
    next_slot: usize,
    overflow: u32,
    /// Submission ordinal of the list within its frame.
    ord: u32,
    /// Monotonic global submission sequence assigned in [`Self::submitted`].
    submit_seq: u64,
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

// The ordinal resets on Present. Reserve it and its frame under the same lock.
static LIST_ORD: Mutex<u32> = Mutex::new(0);
static SUBMIT_SEQ: AtomicU64 = AtomicU64::new(1);
static SUBMIT_FRAME: AtomicU64 = AtomicU64::new(1);
static NO_SLICE: AtomicU64 = AtomicU64::new(0);
static FORCE_ENABLED: AtomicBool = AtomicBool::new(false);
static WINDOW_ACTIVE: AtomicBool = AtomicBool::new(false);
static WINDOW_GEN_SEQ: AtomicU64 = AtomicU64::new(0);

/// Maximum number of per-submission GPU timeline records retained inside one capture window.
const MAX_WINDOW_SUBMITS: usize = 16_384;

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    #[cfg(target_vendor = "apple")]
    fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;
    #[cfg(target_vendor = "apple")]
    fn pthread_threadid_np(thread: *mut libc::c_void, thread_id: *mut u64) -> i32;
}

/// CPU clock for submission times. Counter-heap timestamps on Apple GPUs
/// are in the same domain (mach ticks at `timestamp_frequency`), so CPU and
/// GPU times compare directly.
pub fn mach_now() -> u64 {
    unsafe { mach_absolute_time() }
}

/// Monotonic host timestamp in nanoseconds (`CLOCK_UPTIME_RAW` on Apple, matching
/// `win32_rt::hitch::now_ns()` and `mach_absolute_time()` scaled by `timestamp_frequency`).
#[inline]
pub fn host_now_ns() -> u64 {
    #[cfg(target_vendor = "apple")]
    unsafe {
        clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW)
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        0
    }
}

/// Stable 64-bit OS thread ID for cross-crate caller correlation (`pthread_threadid_np` on Apple).
#[inline]
pub fn current_host_tid() -> u64 {
    #[cfg(target_vendor = "apple")]
    {
        let mut tid = 0u64;
        unsafe {
            let _ = pthread_threadid_np(std::ptr::null_mut(), &mut tid);
        }
        tid
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        0
    }
}

/// Current pass-timing measurement resolution label.
#[inline]
pub fn timing_resolution_label() -> &'static str {
    resolution(split(), compute_boundaries())
}

fn resolution(split: bool, boundaries: bool) -> &'static str {
    match (split, boundaries) {
        (false, false) => "encoder_boundary",
        (true, false) => "per_operation_split",
        (false, true) => "compute_command_buffer_boundary",
        (true, true) => "per_operation_split_compute_command_buffer_boundary",
    }
}

/// Only change how pass logging measures compute. Guest timestamp queries
/// and the choice of whether to collect a log are independent.
pub(super) fn compute_boundaries() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("PORT_PASS_TIMING_COMPUTE_BOUNDARIES")
            .is_ok_and(|value| value.trim() == "1")
    })
}

/// A frame was presented (submissions before it have been made).
pub fn frame_mark() {
    let mut ord = LIST_ORD.lock().unwrap_or_else(|e| e.into_inner());
    *ord = 0;
    SUBMIT_FRAME.fetch_add(1, Ordering::AcqRel);
}

pub(super) fn next_list_submission() -> (u64, u32) {
    let mut next = LIST_ORD.lock().unwrap_or_else(|e| e.into_inner());
    let ord = *next;
    *next = ord.wrapping_add(1);
    (current_submit_frame(), ord)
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
            slices: slices::Slices::new(slice, slices::configured_limit()),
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
            submit_seq: 0,
            t_ecl: 0,
            t_commit: 0,
            queue: 0,
            wait: 0,
            frame: 0,
            window_gen: 0,
            window_tracked: false,
        })
    }

    #[inline]
    pub fn ord(&self) -> u32 {
        self.ord
    }

    pub(super) fn submission(&self) -> (u64, u32) {
        (self.frame, self.ord)
    }

    /// Heap for the index returned by the most recent open or close.
    pub fn heap(&self) -> &'static MtlCounterHeap {
        &shared().expect("pass log without heap").heaps[self.slices.heap()]
    }

    fn reserve_pair(&mut self) -> Option<usize> {
        let slot = self.next_slot;
        if !self.slices.reserve(slot, || shared()?.pool.lock().unwrap().acquire_slice()) {
            self.overflow += 1;
            return None;
        }
        self.next_slot += 2;
        Some(slot)
    }

    fn timestamps(&self) -> Option<Vec<u64>> {
        if self.metas.is_empty() {
            return None;
        }
        let heaps = &shared()?.heaps;
        let mut raw = Vec::with_capacity(self.next_slot);
        for (slice, used) in self.slices.spans(self.next_slot) {
            let heap = &heaps[slice as usize / PER_HEAP];
            let base = slice as usize % PER_HEAP * SLICE;
            // The complete range belongs to this recording and stays
            // reserved until resolution finishes and the log drops.
            let data = unsafe { heap.resolveCounterRange(NSRange::new(base, used)) }?;
            let bytes = data.to_vec();
            if bytes.len() != used * 8 {
                return None;
            }
            raw.extend(bytes.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())));
        }
        Some(pack_pass_timestamps(&self.slots, &raw))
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
        let (frame, ord) = next_list_submission();
        self.ord = ord;
        self.submit_seq = SUBMIT_SEQ.fetch_add(1, Ordering::Relaxed);
        self.t_ecl = t_ecl;
        self.t_commit = t_commit;
        self.queue = queue;
        self.wait = wait;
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
        let slot = self.reserve_pair();
        self.start_pass(kind, sync, slot);
        Some(self.slices.select(slot?))
    }

    /// Reserve and select the start before a compute encoder exists. If
    /// encoder creation fails, both slots stay consumed until completion.
    /// Never reuse a destination with an outstanding GPU write.
    pub(super) fn reserve_compute_start(&mut self) -> Option<(usize, usize)> {
        let slot = self.reserve_pair()?;
        Some((slot, self.slices.select(slot)))
    }

    /// Finalize a reservation after begin_barrier has determined sync and
    /// any pending ML endpoint has selected (possibly) another heap.
    pub(super) fn start_pass(&mut self, kind: u8, sync: u8, slot: Option<usize>) {
        self.prev_discarded_ml = false;
        self.cur = PassMeta { kind, sync, ..PassMeta::default() };
        self.open = slot.is_some();
        if let Some(slot) = slot {
            self.cur_slot = slot as u16;
        }
    }

    pub fn cur(&mut self) -> &mut PassMeta {
        &mut self.cur
    }

    /// Record draw/dispatch/ICB work against `contrib_id` inside the currently open encoder
    /// without overwriting earlier contributors.
    #[inline]
    pub fn record_work(
        &mut self,
        contrib_id: u32,
        shader_key: u64,
        draws: u32,
        dispatches: u32,
        icb: u32,
    ) {
        self.cur.record_contributor(contrib_id, shader_key, draws, dispatches, icb);
    }

    /// Record internal utility/copy/clear/expand work inside the currently open encoder.
    #[inline]
    pub fn record_util(&mut self, synth_key: u64, add_dispatches: u32) {
        let cid = synth_contrib_id(synth_key);
        self.cur.record_contributor(cid, synth_key, 0, add_dispatches, 0);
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
        self.metas.push(std::mem::take(&mut self.cur));
        self.slots.push(self.cur_slot);
        Some(self.slices.select(self.cur_slot as usize + 1))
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
        let slot = self.reserve_pair()?;
        let cid = synth_contrib_id(shader);
        let contributors = if cid != 0 {
            vec![PassContribCount { contrib_id: cid, draws: 0, dispatches: 1, icb: 0 }]
        } else {
            Vec::new()
        };
        self.pending_ml = Some((
            PassMeta {
                kind: kind::ML,
                sync,
                dispatches: 1,
                w,
                h,
                shader,
                contributors,
                ..PassMeta::default()
            },
            slot as u16,
        ));
        Some(self.slices.select(slot))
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
        Some(self.slices.select(slot as usize + 1))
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
            let mut pool = s.pool.lock().unwrap();
            for (slice, used) in self.slices.spans(self.next_slot) {
                if let Some(h) = pool.release_slice(slice, used) {
                    unsafe { s.heaps[h].invalidateCounterRange(NSRange::new(0, HEAP_ENTRIES)) };
                }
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
    mixed_n: u64,
    draws: u64,
    dispatches: u64,
    icb: u64,
    sync: [u64; 3],
    /// Per-contributor `(draws, dispatches, icb)` summed across all instances in this bucket.
    contribs: HashMap<u32, (u64, u64, u64)>,
}

#[derive(Default)]
struct ContribAgg {
    exclusive_dur: u64,
    exclusive_excl: u64,
    exclusive_n: u64,
    exclusive_draws: u64,
    exclusive_dispatches: u64,
    exclusive_icb: u64,
    mixed_enc_dur: u64,
    mixed_enc_excl: u64,
    mixed_n: u64,
    mixed_draws: u64,
    mixed_dispatches: u64,
    mixed_icb: u64,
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
    /// Count and duration of encoders with >1 distinct contributor (never billed to a single shader).
    mixed_enc_n: u64,
    mixed_enc_dur: u64,
    /// By (list ordinal in frame, encoder ordinal, kind, width, height).
    passes: HashMap<(u32, u32, u8, u32, u32), PassAgg>,
    /// By (kind, canonical sorted unique contributor IDs, width, height).
    shader_groups: HashMap<(u8, Vec<u32>, u32, u32), PassAgg>,
    /// Per-contributor rollup separating strict single-contributor exclusive timing from
    /// containing mixed-encoder timing.
    by_contributor: HashMap<u32, ContribAgg>,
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
    submits: Vec<SubmitTimelineRecord>,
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
            submits: Vec::new(),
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
    let mut submits = std::mem::take(&mut w.submits);
    submits.sort_by_key(|s| (s.frame, s.submit_seq, s.list_ord));
    let mut snap = build_snapshot(&a, frames, no_slice, 40);
    snap.submit_timeline = submits;
    Some(snap)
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
    let mut snap = build_snapshot(&w.state.agg, frames, w.no_slice, 40);
    let mut submits = w.submits.clone();
    submits.sort_by_key(|s| (s.frame, s.submit_seq, s.list_ord));
    snap.submit_timeline = submits;
    Some(snap)
}

fn effective_contributors(m: &PassMeta) -> Vec<PassContribCount> {
    if !m.contributors.is_empty() {
        return m.contributors.clone();
    }
    if m.shader != 0 {
        let cid = intern_legacy_shader_contributor(m.kind, m.shader);
        if cid != 0 {
            return vec![PassContribCount {
                contrib_id: cid,
                draws: m.draws,
                dispatches: m.dispatches,
                icb: m.icb,
            }];
        }
    }
    Vec::new()
}

fn build_encoder_contributor_summaries(contribs: &[PassContribCount]) -> Vec<PassContributorSummary> {
    let mut out: Vec<PassContributorSummary> = contribs
        .iter()
        .filter_map(|c| {
            let key = lookup_contributor(c.contrib_id)?;
            Some(PassContributorSummary {
                contrib_id: c.contrib_id,
                key,
                draws: c.draws as f64,
                dispatches: c.dispatches as f64,
                icb: c.icb as f64,
                draws_per_frame: c.draws as f64,
                dispatches_per_frame: c.dispatches as f64,
                icb_per_frame: c.icb as f64,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        let ao = a.draws + a.dispatches + a.icb;
        let bo = b.draws + b.dispatches + b.icb;
        bo.total_cmp(&ao).then_with(|| a.contrib_id.cmp(&b.contrib_id))
    });
    out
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
    resolve_slice_into_with_timeline(
        st, ord, queue, wait, t_ecl, t_commit, metas, ts, copy_light, freq, None,
    );
}

#[allow(clippy::too_many_arguments)]
fn resolve_slice_into_with_timeline(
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
    mut timeline_out: Option<(&mut Vec<SubmitTimelineRecord>, u64, u64)>,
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
    let record_tl = timeline_out.as_ref().is_some_and(|(v, _, _)| v.len() < MAX_WINDOW_SUBMITS);
    let mut tl_encoders: Vec<EncoderTimelineRecord> =
        if record_tl { Vec::with_capacity(metas.len()) } else { Vec::new() };
    let mut tl_gpu_start_ns: u64 = u64::MAX;
    let mut tl_gpu_end_ns: u64 = 0;
    let mut tl_busy_ns: u64 = 0;
    let mut tl_idle_in_list_ns: u64 = 0;
    let mut tl_list_gap_ns: u64 = 0;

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
        if zero_work_coalesce && (m.kind != kind::COMPUTE || !compute_boundaries()) {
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
                    tl_list_gap_ns = gap;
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
                    tl_idle_in_list_ns = tl_idle_in_list_ns.saturating_add(gap);
                }
            }
        }
        prev_kind = Some(k);

        let contribs = effective_contributors(m);
        let mut group_ids: Vec<u32> = contribs.iter().map(|c| c.contrib_id).collect();
        group_ids.sort_unstable();
        group_ids.dedup();
        let is_mixed = group_ids.len() > 1;
        if is_mixed {
            a.mixed_enc_n += 1;
            a.mixed_enc_dur += dur;
        }

        let p = a.passes.entry((ord, i as u32, m.kind, m.w, m.h)).or_default();
        p.dur += dur;
        p.excl += excl;
        p.gap += gap;
        p.n += 1;
        if is_mixed {
            p.mixed_n += 1;
        }
        p.draws += m.draws as u64;
        p.dispatches += m.dispatches as u64;
        p.icb += m.icb as u64;
        p.sync[(m.sync as usize).min(2)] += 1;
        for c in &contribs {
            let e = p.contribs.entry(c.contrib_id).or_default();
            e.0 += c.draws as u64;
            e.1 += c.dispatches as u64;
            e.2 += c.icb as u64;
        }

        let q = a.shader_groups.entry((m.kind, group_ids, m.w, m.h)).or_default();
        q.dur += dur;
        q.excl += excl;
        q.gap += gap;
        q.n += 1;
        if is_mixed {
            q.mixed_n += 1;
        }
        q.draws += m.draws as u64;
        q.dispatches += m.dispatches as u64;
        q.icb += m.icb as u64;
        for c in &contribs {
            let e = q.contribs.entry(c.contrib_id).or_default();
            e.0 += c.draws as u64;
            e.1 += c.dispatches as u64;
            e.2 += c.icb as u64;
        }

        if contribs.len() == 1 {
            let c = contribs[0];
            let ca = a.by_contributor.entry(c.contrib_id).or_default();
            ca.exclusive_dur += dur;
            ca.exclusive_excl += excl;
            ca.exclusive_n += 1;
            ca.exclusive_draws += c.draws as u64;
            ca.exclusive_dispatches += c.dispatches as u64;
            ca.exclusive_icb += c.icb as u64;
        } else if contribs.len() > 1 {
            for c in &contribs {
                let ca = a.by_contributor.entry(c.contrib_id).or_default();
                ca.mixed_enc_dur += dur;
                ca.mixed_enc_excl += excl;
                ca.mixed_n += 1;
                ca.mixed_draws += c.draws as u64;
                ca.mixed_dispatches += c.dispatches as u64;
                ca.mixed_icb += c.icb as u64;
            }
        }

        if record_tl {
            let s_ns = ns(s);
            let e_ns = ns(e);
            tl_gpu_start_ns = tl_gpu_start_ns.min(s_ns);
            tl_gpu_end_ns = tl_gpu_end_ns.max(e_ns);
            if !isolate_copy_q {
                tl_busy_ns = tl_busy_ns.saturating_add(excl);
            }
            tl_encoders.push(EncoderTimelineRecord {
                enc_ord: i as u32,
                kind: kind::NAMES[k],
                sync: m.sync,
                w: m.w,
                h: m.h,
                start_ts_ns: s_ns,
                end_ts_ns: e_ns,
                dur_us: dur as f64 / 1e3,
                excl_us: excl as f64 / 1e3,
                gap_us: gap as f64 / 1e3,
                draws: m.draws,
                dispatches: m.dispatches,
                icb: m.icb,
                mixed: is_mixed,
                contributors: build_encoder_contributor_summaries(&contribs),
            });
        }
    }

    if record_tl && !tl_encoders.is_empty() {
        if let Some((out, frame, submit_seq)) = timeline_out.as_mut() {
            let tc = if t_commit != 0 { t_commit } else { t_ecl };
            out.push(SubmitTimelineRecord {
                frame: *frame,
                submit_seq: *submit_seq,
                list_ord: ord,
                queue,
                wait,
                ecl_ts_ns: ns(t_ecl),
                commit_ts_ns: ns(tc),
                gpu_start_ts_ns: if tl_gpu_start_ns == u64::MAX { 0 } else { tl_gpu_start_ns },
                gpu_end_ts_ns: tl_gpu_end_ns,
                gpu_busy_us: tl_busy_ns as f64 / 1e3,
                gpu_idle_in_list_us: tl_idle_in_list_ns as f64 / 1e3,
                list_gap_us: tl_list_gap_ns as f64 / 1e3,
                encoders: tl_encoders,
            });
        }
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
        let Some(ts) = log.timestamps() else {
            st.agg.bad += log.metas.len() as u64;
            continue;
        };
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
    let resolved_ts: Vec<_> = logs.iter().map(PassLog::timestamps).collect();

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
            } else {
                st.agg.bad += log.metas.len() as u64;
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
                                resolve_slice_into_with_timeline(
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
                                    Some((&mut w.submits, log.frame, log.submit_seq)),
                                );
                            } else {
                                w.state.agg.bad += log.metas.len() as u64;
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
    /// `(kind, shader_key, count, dispatches)` (for mixed encoders, `shader_key == 0`).
    pub shaders: Vec<(u8, u64, u64, u64)>,
    pub raw_ts: Vec<(u64, u64)>,
    pub snapshot: PassTimingSnapshot,
}

#[cfg(test)]
pub(crate) fn resolve_for_test(logs: Vec<PassLog>) -> TestPassSummary {
    resolve_for_test_with(logs, super::cmdlist::copy_queue_light())
}

#[cfg(test)]
pub(crate) fn resolve_for_test_with(logs: Vec<PassLog>, copy_light: bool) -> TestPassSummary {
    let mut raw_ts = Vec::new();
    for log in &logs {
        if let Some(ts) = log.timestamps() {
            raw_ts.extend(ts.chunks_exact(2).map(|pair| (pair[0], pair[1])));
        }
    }
    let mut st = State { agg: Agg::default(), last_end: 0, last_end_by_q: [0; 4] };
    resolve_into(&mut st, &logs, copy_light);
    let snapshot = build_snapshot(&st.agg, 1, 0, 64);
    let shaders = st
        .agg
        .shader_groups
        .into_iter()
        .map(|((k, cids, _w, _h), p)| {
            let key = if cids.len() == 1 {
                lookup_contributor(cids[0]).map_or(0, |ck| ck.shader_key)
            } else {
                0
            };
            (k, key, p.n, p.dispatches)
        })
        .collect();
    drop(logs);
    TestPassSummary { bad: st.agg.bad, kind_n: st.agg.kind_n, shaders, raw_ts, snapshot }
}

/// One PSO/shader/synthetic contributor's counts within an encoder or encoder group.
#[derive(Clone, Debug)]
pub struct PassContributorSummary {
    pub contrib_id: u32,
    pub key: ContributorKey,
    pub draws: f64,
    pub dispatches: f64,
    pub icb: f64,
    pub draws_per_frame: f64,
    pub dispatches_per_frame: f64,
    pub icb_per_frame: f64,
}

/// Per-contributor GPU attribution separating strict single-contributor exclusive timing from
/// containing mixed-encoder timing (never double-billing mixed encoders as exclusive time).
#[derive(Clone, Debug)]
pub struct ContributorPassSummary {
    pub contrib_id: u32,
    pub key: ContributorKey,
    pub exclusive_dur_ms: f64,
    pub exclusive_excl_ms: f64,
    pub exclusive_enc_per_frame: f64,
    pub mixed_encoder_dur_ms: f64,
    pub mixed_encoder_excl_ms: f64,
    pub mixed_enc_per_frame: f64,
    pub exclusive_draws_per_frame: f64,
    pub exclusive_dispatches_per_frame: f64,
    pub exclusive_icb_per_frame: f64,
    pub mixed_draws_per_frame: f64,
    pub mixed_dispatches_per_frame: f64,
    pub mixed_icb_per_frame: f64,
    pub total_draws_per_frame: f64,
    pub total_dispatches_per_frame: f64,
    pub total_icb_per_frame: f64,
}

/// Per-encoder GPU timeline entry inside one submission (`CLOCK_UPTIME_RAW`-compatible ns).
#[derive(Clone, Debug)]
pub struct EncoderTimelineRecord {
    pub enc_ord: u32,
    pub kind: &'static str,
    pub sync: u8,
    pub w: u32,
    pub h: u32,
    pub start_ts_ns: u64,
    pub end_ts_ns: u64,
    pub dur_us: f64,
    pub excl_us: f64,
    pub gap_us: f64,
    pub draws: u32,
    pub dispatches: u32,
    pub icb: u32,
    pub mixed: bool,
    pub contributors: Vec<PassContributorSummary>,
}

/// Per-submission GPU timeline record correlated by 1-based frame, `submit_seq`, `list_ord`,
/// queue, wait, and `CLOCK_UPTIME_RAW`-compatible host/GPU nanosecond timestamps.
#[derive(Clone, Debug)]
pub struct SubmitTimelineRecord {
    pub frame: u64,
    pub submit_seq: u64,
    pub list_ord: u32,
    pub queue: u8,
    pub wait: u8,
    pub ecl_ts_ns: u64,
    pub commit_ts_ns: u64,
    pub gpu_start_ts_ns: u64,
    pub gpu_end_ts_ns: u64,
    pub gpu_busy_us: f64,
    pub gpu_idle_in_list_us: f64,
    pub list_gap_us: f64,
    pub encoders: Vec<EncoderTimelineRecord>,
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
    pub mixed: bool,
    pub attribution: &'static str,
    pub contributors: Vec<PassContributorSummary>,
}

/// One costliest shader/internal encoder group averaged per frame.
/// Single-contributor encoders have `mixed == false`, `attribution == "exclusive"` (or
/// `"per_operation_split"`), and `shader_key` set. Multi-contributor batched encoders have
/// `mixed == true`, `attribution == "mixed_encoder"`, `shader_key == 0`, `group_key != 0`,
/// and `contributors` listing every participating PSO/variant with exact op counts.
#[derive(Clone, Debug)]
pub struct ShaderPassTiming {
    pub kind: &'static str,
    pub shader_key: u64,
    pub group_key: u64,
    pub tag: Option<&'static str>,
    pub mixed: bool,
    pub attribution: &'static str,
    pub contributor_count: usize,
    pub contributors: Vec<PassContributorSummary>,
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
    pub timing_resolution: &'static str,
    pub lists_per_frame: f64,
    pub busy_ms: f64,
    pub idle_in_list_ms: f64,
    pub idle_list_start_ms: f64,
    pub idle_by_barrier_ms: [f64; 3],
    pub bad: u64,
    pub overflow: u64,
    pub no_slice: u64,
    pub mixed_encoder_count_per_frame: f64,
    pub mixed_encoder_dur_ms: f64,
    pub by_kind: Vec<PassKindTiming>,
    pub top_passes: Vec<PassEntryTiming>,
    pub top_shaders: Vec<ShaderPassTiming>,
    pub by_contributor: Vec<ContributorPassSummary>,
    pub submits: Vec<SubmitLatencyTiming>,
    pub submit_timeline: Vec<SubmitTimelineRecord>,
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

fn build_agg_contributor_summaries(
    contribs: &HashMap<u32, (u64, u64, u64)>,
    n: f64,
    f: f64,
) -> Vec<PassContributorSummary> {
    let mut out: Vec<PassContributorSummary> = contribs
        .iter()
        .filter_map(|(&cid, &(draws, dispatches, icb))| {
            let key = lookup_contributor(cid)?;
            Some(PassContributorSummary {
                contrib_id: cid,
                key,
                draws: draws as f64 / n,
                dispatches: dispatches as f64 / n,
                icb: icb as f64 / n,
                draws_per_frame: draws as f64 / f,
                dispatches_per_frame: dispatches as f64 / f,
                icb_per_frame: icb as f64 / f,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        let ao = a.draws_per_frame + a.dispatches_per_frame + a.icb_per_frame;
        let bo = b.draws_per_frame + b.dispatches_per_frame + b.icb_per_frame;
        bo.total_cmp(&ao).then_with(|| a.contrib_id.cmp(&b.contrib_id))
    });
    out
}

fn attribution_label(is_mixed: bool, contrib_count: usize, is_split: bool) -> &'static str {
    if is_mixed {
        "mixed_encoder"
    } else if contrib_count == 0 {
        "empty_encoder"
    } else if is_split {
        "per_operation_split"
    } else {
        "exclusive"
    }
}

fn build_snapshot(a: &Agg, frames: u64, no_slice: u64, max_entries: usize) -> PassTimingSnapshot {
    let f = frames.max(1) as f64;
    let ms = |ns: u64| ns as f64 / 1e6 / f;
    let gap_in: u64 = a.kind_gap.iter().sum();
    let is_split = split();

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
            let contributors = build_agg_contributor_summaries(&p.contribs, n, f);
            let is_mixed = p.mixed_n > 0 || contributors.len() > 1;
            let attribution = attribution_label(is_mixed, contributors.len(), is_split);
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
                mixed: is_mixed,
                attribution,
                contributors,
            }
        })
        .collect();

    let total_shader_dur: u64 = a.shader_groups.values().map(|p| p.dur).sum();
    let mut shaders_vec: Vec<_> = a.shader_groups.iter().collect();
    shaders_vec.sort_by(|x, y| y.1.dur.cmp(&x.1.dur));
    let top_shaders = shaders_vec
        .into_iter()
        .take(max_entries)
        .map(|((k, cids, w, h), p)| {
            let n = p.n.max(1) as f64;
            let contributors = build_agg_contributor_summaries(&p.contribs, n, f);
            let is_mixed = cids.len() > 1;
            let (shader_key, group_key, tag) = if cids.len() == 1 {
                let ck = contributors.first().map(|c| &c.key);
                let sk = ck.map_or(0, |c| c.shader_key);
                let tg = ck.and_then(|c| c.tag);
                (sk, sk, tg)
            } else if cids.is_empty() {
                (0, 0, None)
            } else {
                (0, hash_contrib_group(*k, cids), None)
            };
            let attribution = attribution_label(is_mixed, cids.len(), is_split);
            ShaderPassTiming {
                kind: kind::NAMES[(*k as usize).min(kind::COUNT - 1)],
                shader_key,
                group_key,
                tag,
                mixed: is_mixed,
                attribution,
                contributor_count: cids.len(),
                contributors,
                w: *w,
                h: *h,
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

    let mut contrib_vec: Vec<_> = a.by_contributor.iter().collect();
    contrib_vec.sort_by(|x, y| {
        y.1.exclusive_dur
            .cmp(&x.1.exclusive_dur)
            .then_with(|| y.1.mixed_enc_dur.cmp(&x.1.mixed_enc_dur))
            .then_with(|| {
                let yo = y.1.exclusive_draws
                    + y.1.exclusive_dispatches
                    + y.1.exclusive_icb
                    + y.1.mixed_draws
                    + y.1.mixed_dispatches
                    + y.1.mixed_icb;
                let xo = x.1.exclusive_draws
                    + x.1.exclusive_dispatches
                    + x.1.exclusive_icb
                    + x.1.mixed_draws
                    + x.1.mixed_dispatches
                    + x.1.mixed_icb;
                yo.cmp(&xo)
            })
            .then_with(|| x.0.cmp(y.0))
    });
    let by_contributor = contrib_vec
        .into_iter()
        .take(max_entries.saturating_mul(2))
        .filter_map(|(&cid, ca)| {
            let key = lookup_contributor(cid)?;
            Some(ContributorPassSummary {
                contrib_id: cid,
                key,
                exclusive_dur_ms: ms(ca.exclusive_dur),
                exclusive_excl_ms: ms(ca.exclusive_excl),
                exclusive_enc_per_frame: ca.exclusive_n as f64 / f,
                mixed_encoder_dur_ms: ms(ca.mixed_enc_dur),
                mixed_encoder_excl_ms: ms(ca.mixed_enc_excl),
                mixed_enc_per_frame: ca.mixed_n as f64 / f,
                exclusive_draws_per_frame: ca.exclusive_draws as f64 / f,
                exclusive_dispatches_per_frame: ca.exclusive_dispatches as f64 / f,
                exclusive_icb_per_frame: ca.exclusive_icb as f64 / f,
                mixed_draws_per_frame: ca.mixed_draws as f64 / f,
                mixed_dispatches_per_frame: ca.mixed_dispatches as f64 / f,
                mixed_icb_per_frame: ca.mixed_icb as f64 / f,
                total_draws_per_frame: (ca.exclusive_draws + ca.mixed_draws) as f64 / f,
                total_dispatches_per_frame: (ca.exclusive_dispatches + ca.mixed_dispatches) as f64
                    / f,
                total_icb_per_frame: (ca.exclusive_icb + ca.mixed_icb) as f64 / f,
            })
        })
        .collect();

    PassTimingSnapshot {
        frames: frames.max(1),
        timing_resolution: timing_resolution_label(),
        lists_per_frame: a.lists as f64 / f,
        busy_ms: ms(a.busy),
        idle_in_list_ms: ms(gap_in),
        idle_list_start_ms: ms(a.list_gap),
        idle_by_barrier_ms: [ms(a.sync_gap[0]), ms(a.sync_gap[1]), ms(a.sync_gap[2])],
        bad: a.bad,
        overflow: a.overflow,
        no_slice,
        mixed_encoder_count_per_frame: a.mixed_enc_n as f64 / f,
        mixed_encoder_dur_ms: ms(a.mixed_enc_dur),
        by_kind,
        top_passes,
        top_shaders,
        by_contributor,
        submits,
        submit_timeline: Vec::new(),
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
    let total: u64 = a.shader_groups.values().map(|p| p.dur).sum();
    let mut v: Vec<_> = a.shader_groups.into_iter().collect();
    v.sort_by(|x, y| y.1.dur.cmp(&x.1.dur));
    for ((k, cids, w, h), p) in v.into_iter().take(60) {
        let n = p.n.max(1) as f64;
        let kind_name = kind::NAMES[(k as usize).min(kind::COUNT - 1)];
        if cids.len() == 1 {
            let ck = lookup_contributor(cids[0]);
            let key = ck.as_ref().map_or(0, |c| c.shader_key);
            let suffix = ck.as_ref().and_then(|c| c.tag).map_or_else(String::new, |tag| format!(" [{tag}]"));
            log::info!(
                target: "d3d",
                "passtime shader: dur={:6.3}ms/f ({:4.1}%) n/f={:5.1} mean={:6.1}us {} {:016x} {}x{} draws={:.1} disp={:.1} icb={:.1} [exclusive]{suffix}",
                ms(p.dur),
                p.dur as f64 * 100.0 / total.max(1) as f64,
                p.n as f64 / f,
                p.dur as f64 / 1e3 / n,
                kind_name,
                key,
                w,
                h,
                p.draws as f64 / n,
                p.dispatches as f64 / n,
                p.icb as f64 / n,
            );
        } else if cids.is_empty() {
            log::info!(
                target: "d3d",
                "passtime shader: dur={:6.3}ms/f ({:4.1}%) n/f={:5.1} mean={:6.1}us {} 0000000000000000 {}x{} draws={:.1} disp={:.1} icb={:.1} [empty_encoder]",
                ms(p.dur),
                p.dur as f64 * 100.0 / total.max(1) as f64,
                p.n as f64 / f,
                p.dur as f64 / 1e3 / n,
                kind_name,
                w,
                h,
                p.draws as f64 / n,
                p.dispatches as f64 / n,
                p.icb as f64 / n,
            );
        } else {
            let gkey = hash_contrib_group(k, &cids);
            let contribs = build_agg_contributor_summaries(&p.contribs, n, f);
            let parts: Vec<String> = contribs
                .iter()
                .take(4)
                .map(|c| {
                    let lbl = c.key.tag.map_or_else(
                        || format!("{:016x}", c.key.shader_key),
                        |t| t.to_string(),
                    );
                    format!("{lbl}(d={:.1},c={:.1},i={:.1})", c.draws, c.dispatches, c.icb)
                })
                .collect();
            let more = if contribs.len() > 4 {
                format!(" +{} more", contribs.len() - 4)
            } else {
                String::new()
            };
            log::info!(
                target: "d3d",
                "passtime shader: dur={:6.3}ms/f ({:4.1}%) n/f={:5.1} mean={:6.1}us {} mixed:{:016x} ({} contribs) {}x{} draws={:.1} disp={:.1} icb={:.1} [{}{more}]",
                ms(p.dur),
                p.dur as f64 * 100.0 / total.max(1) as f64,
                p.n as f64 / f,
                p.dur as f64 / 1e3 / n,
                kind_name,
                gkey,
                cids.len(),
                w,
                h,
                p.draws as f64 / n,
                p.dispatches as f64 / n,
                p.icb as f64 / n,
                parts.join(", "),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_buffer_compute_resolution_is_distinct_in_both_modes() {
        assert_eq!(resolution(false, false), "encoder_boundary");
        assert_eq!(resolution(true, false), "per_operation_split");
        assert_eq!(resolution(false, true), "compute_command_buffer_boundary");
        assert_eq!(resolution(true, true), "per_operation_split_compute_command_buffer_boundary");
    }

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

    #[test]
    fn pipeline_identities_are_only_retained_while_profiling() {
        // Both switches are process-wide and enabling them is permanent.
        const CHILD: &str = "D3D12_METAL_TEST_CONTRIBUTOR_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg(std::thread::current().name().unwrap())
                .env(CHILD, "1")
                .env("PORT_PASS_TIMING", "0")
                .env("PORT_PIPELINE_TRACE", "0")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let mut key = ContributorKey::legacy(kind::COMPUTE, 0xa123);
        for uid in 1..=64 {
            key.pso_uid = uid;
            assert_eq!(intern_pipeline_contributor(&key), 0);
        }
        assert!(contrib_registry().read().unwrap().entries.is_empty());
        enable_programmatic();
        let id = intern_pipeline_contributor(&key);
        assert_eq!(lookup_contributor(id).as_ref(), Some(&key));
        assert_eq!(intern_pipeline_contributor(&key), id);
    }

    #[test]
    fn mixed_two_shader_encoder_preserves_all_contributors_and_reports_true_resolution() {
        let freq = 1_000_000_000_u128; // 1 tick = 1 ns
        let cs_a_key = ContributorKey {
            shader_key: 0xaaaa_1111_2222_3333,
            tag: None,
            pso_kind: "compute",
            pso_uid: 7001,
            portable_recipe_key: Some(0x1000_0000_0000_0001_0000_0000_0000_000a),
            base_device_key: Some(0xaaaa_0001),
            device_key: Some(0xaaaa_0002),
            stages: PipelineStageKeys { cs: Some(0xdead_0000_aaaa_1111_2222_3333), ..Default::default() },
            stage_producers: Default::default(),
            variant: PipelineVariantInputs {
                pin_tg: true,
                threadgroup: [8, 8, 1],
                immut_opt: true,
                tbuf_has_read: true,
                tbuf_read_mask: 0x3,
                tbuf_spec_gen: 1,
                ..Default::default()
            },
        };
        let cs_b_key = ContributorKey {
            shader_key: 0xbbbb_4444_5555_6666,
            tag: None,
            pso_kind: "compute",
            pso_uid: 7002,
            portable_recipe_key: Some(0x2000_0000_0000_0002_0000_0000_0000_000b),
            base_device_key: Some(0xbbbb_0001),
            device_key: Some(0xbbbb_0001),
            stages: PipelineStageKeys { cs: Some(0xbeef_0000_bbbb_4444_5555_6666), ..Default::default() },
            stage_producers: Default::default(),
            variant: PipelineVariantInputs {
                pin_tg: true,
                threadgroup: [16, 4, 1],
                immut_opt: true,
                ..Default::default()
            },
        };
        let cid_a = intern_contributor(cs_a_key.clone());
        let cid_b = intern_contributor(cs_b_key.clone());

        // Encoder 0: mixed batched compute encoder with 3 dispatches of A and 2 dispatches of B (2.0 ms).
        let mut mixed = PassMeta { kind: kind::COMPUTE, sync: 1, ..Default::default() };
        mixed.record_contributor(cid_a, cs_a_key.shader_key, 0, 1, 0);
        mixed.record_contributor(cid_a, cs_a_key.shader_key, 0, 2, 0);
        mixed.record_contributor(cid_b, cs_b_key.shader_key, 0, 2, 0);
        // Encoder 1: exclusive single-shader compute encoder with 4 dispatches of A (1.0 ms).
        let mut solo = PassMeta { kind: kind::COMPUTE, sync: 1, ..Default::default() };
        solo.record_contributor(cid_a, cs_a_key.shader_key, 0, 4, 0);

        let metas = [mixed, solo];
        let ts = [1_000_000, 3_000_000, 3_200_000, 4_200_000];
        let mut st = State { agg: Agg::default(), last_end: 0, last_end_by_q: [0; 4] };
        let mut timeline = Vec::new();
        resolve_slice_into_with_timeline(
            &mut st,
            0,
            0,
            0,
            800_000,
            900_000,
            &metas,
            &ts,
            false,
            freq,
            Some((&mut timeline, 7, 42)),
        );
        let mut snap = build_snapshot(&st.agg, 1, 0, 32);
        snap.submit_timeline = timeline;

        assert_eq!(snap.timing_resolution, "encoder_boundary");
        assert!((snap.mixed_encoder_count_per_frame - 1.0).abs() < 1e-6);
        assert!((snap.mixed_encoder_dur_ms - 2.0).abs() < 1e-6);
        assert_eq!(snap.top_shaders.len(), 2);

        // Mixed group must NOT bill its 2.0 ms exclusively to the last shader (cs_b).
        let g_mixed = snap.top_shaders.iter().find(|s| s.mixed).expect("mixed group");
        assert_eq!(g_mixed.attribution, "mixed_encoder");
        assert_eq!(g_mixed.shader_key, 0);
        assert_ne!(g_mixed.group_key, 0);
        assert_eq!(g_mixed.contributor_count, 2);
        assert!((g_mixed.dur_ms - 2.0).abs() < 1e-6);
        assert!((g_mixed.dispatches - 5.0).abs() < 1e-6);
        let ca = g_mixed.contributors.iter().find(|c| c.contrib_id == cid_a).expect("cs_a in mixed");
        let cb = g_mixed.contributors.iter().find(|c| c.contrib_id == cid_b).expect("cs_b in mixed");
        assert!((ca.dispatches - 3.0).abs() < 1e-6);
        assert!((cb.dispatches - 2.0).abs() < 1e-6);
        assert_eq!(ca.key.stages.cs, cs_a_key.stages.cs);
        assert_eq!(ca.key.portable_recipe_key, cs_a_key.portable_recipe_key);
        assert_eq!(ca.key.variant.tbuf_spec_gen, 1);
        assert_eq!(cb.key.stages.cs, cs_b_key.stages.cs);

        // Single-shader group is honestly marked exclusive.
        let g_solo = snap.top_shaders.iter().find(|s| !s.mixed).expect("exclusive group");
        assert_eq!(g_solo.attribution, "exclusive");
        assert_eq!(g_solo.shader_key, cs_a_key.shader_key);
        assert!((g_solo.dur_ms - 1.0).abs() < 1e-6);
        assert!((g_solo.dispatches - 4.0).abs() < 1e-6);

        // Per-contributor rollup strictly separates exclusive timing from mixed-encoder bounds.
        let r_a = snap.by_contributor.iter().find(|c| c.contrib_id == cid_a).expect("rollup A");
        assert!((r_a.exclusive_dur_ms - 1.0).abs() < 1e-6);
        assert!((r_a.mixed_encoder_dur_ms - 2.0).abs() < 1e-6);
        assert!((r_a.exclusive_dispatches_per_frame - 4.0).abs() < 1e-6);
        assert!((r_a.mixed_dispatches_per_frame - 3.0).abs() < 1e-6);
        assert!((r_a.total_dispatches_per_frame - 7.0).abs() < 1e-6);

        let r_b = snap.by_contributor.iter().find(|c| c.contrib_id == cid_b).expect("rollup B");
        assert!((r_b.exclusive_dur_ms - 0.0).abs() < 1e-6, "shader B never ran solo");
        assert!((r_b.mixed_encoder_dur_ms - 2.0).abs() < 1e-6);
        assert!((r_b.mixed_dispatches_per_frame - 2.0).abs() < 1e-6);
        assert!((r_b.total_dispatches_per_frame - 2.0).abs() < 1e-6);

        // Submission timeline carries correlated frame, submit_seq, and per-encoder contributors.
        assert_eq!(snap.submit_timeline.len(), 1);
        let sub = &snap.submit_timeline[0];
        assert_eq!(sub.frame, 7);
        assert_eq!(sub.submit_seq, 42);
        assert_eq!(sub.encoders.len(), 2);
        assert!(sub.encoders[0].mixed);
        assert_eq!(sub.encoders[0].contributors.len(), 2);
        assert!(!sub.encoders[1].mixed);

        // Clock domain compatibility check on Apple Silicon hardware.
        if super::super::device().is_some() {
            let f_hw = super::super::query::timestamp_frequency().max(1) as u128;
            let t_mach_ns = (mach_now() as u128 * 1_000_000_000 / f_hw) as u64;
            let t_host_ns = host_now_ns();
            let diff_ns = t_mach_ns.abs_diff(t_host_ns);
            assert!(
                diff_ns < 5_000_000,
                "mach_now scaled by queryTimestampFrequency ({t_mach_ns}) must align with CLOCK_UPTIME_RAW ({t_host_ns}), diff={diff_ns}ns"
            );
        }
    }
}
