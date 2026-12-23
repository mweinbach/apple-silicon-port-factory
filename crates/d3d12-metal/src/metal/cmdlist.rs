//! Command allocators and command lists: D3D12 commands are encoded into an
//! `MTL4CommandBuffer` at record time.
//!
//! Barriers (memo §3.8, pitfall 7): the first encoder of a list and the first
//! encoder after any `ResourceBarrier` (or internal producer such as a copy or
//! ExecuteIndirect expansion) start with a queue barrier all-stages →
//! all-stages; a barrier inside a render pass ends the pass. Encoder
//! boundaries alone do not serialize: D3D12 requires an explicit barrier for
//! every cross-state dependency, except render-target/depth writes that stay
//! in the same state across passes, which are tracked per resource and get a
//! fragment → fragment barrier when a later pass attaches the same resource.
//! Whole-subresource clears are deferred and folded into the next render
//! pass's load action (`AW2_LEGACY_BARRIERS=1` restores the old model).

mod barrier_app;
mod barrier_sync;
mod clears;
mod compute;
mod copy;
mod depth_trace;
mod draw;
mod draw_copy;
mod fragment_filters;
mod fragment_visibility;
mod encoder;
mod exact_binds;
mod indirect;
mod cubin_rt;
mod dlss45_rt;
mod metalfx_rt;
mod native;
pub(super) mod opts;
mod state;
#[cfg(test)]
mod tests;
mod transitions;

#[cfg(target_os = "macos")]
pub(crate) use copy::metal_pixel_format_view_compatible;
#[cfg(target_os = "macos")]
pub(crate) use copy::plane_option;
pub use super::native::{AliasingBarrier, IndirectBuffer};
use super::native::BufferAddress;
pub use compute::DescriptorBindings;
pub use copy::{split_subresource, CopyBox, CopyLoc};
pub use depth_trace::depth_trace_enabled;
pub use draw::d3d12_sample_position_to_metal;
pub use opts::{copy_queue_light, take_ios_icb_pass_splits};
#[allow(unused_imports)]
pub(crate) use opts::{
    opt_barrier_tight_v2_env, opt_blit_list_narrow_v2_env, opt_clear_cs_exact_sync_env,
    opt_clear_cs_tile4_env, opt_clear_isolate_coalesce_env, opt_clear_keep_dsv_env,
    opt_clear_keep_smart_env, opt_clear_overlap_exact_env, opt_clear_pass_fold_v2_env,
    opt_clear_prelist_overlap_env, opt_clear_zero_qb_coalesce_env, opt_copy_queue_light_env,
    opt_cs_bind_cache_env, opt_cs_bind_intra_safe_env, opt_cs_fast_bind_exact_env,
    opt_cs_intra_barrier_exact_env, opt_cs_intra_barrier_v2_env, opt_cs_mid_qb_defer_v3_env,
    opt_cs_mid_qb_res_defer_v5_env, opt_cs_mid_qb_touch_defer_env, opt_cs_mid_qb_unpoison_v4_env,
    opt_cs_to_ps_overlap_env, opt_cs_to_ps_overlap_v2_env, opt_cs_uav_producer_exact_env,
    opt_desc_table_cs_fast_env, opt_desc_table_res_exact_env, opt_ei_dispatch_exact_env,
    opt_empty_enc_elide_env, opt_fast_bind_pso_env, opt_fast_enc_state_env,
    opt_gfx_desc_table_exact_env, opt_gfx_overlap_capped_env, opt_gfx_overlap_frag_cap_env,
    opt_gfx_to_ps_overlap_env, opt_gfx_to_ps_overlap_v2_env, opt_ib_bindless_war_env,
    opt_ib_exact_obl_env, opt_ib_substage_narrow_env, opt_ib_tight_env,
    opt_ib_uav0_unbounded_exact_env, opt_icb_batch_env, opt_icb_enc_barrier_exact_env,
    opt_icb_prepass_compute_env, opt_list_barrier_tight_env, opt_list_boundary_overlap_env,
    opt_list_start_render_split_env, opt_list_start_substage_env, opt_mid_qb_stagesync_env,
    opt_ps_srv_class_exact_env, opt_ps_to_cs_hk_overlap_env, opt_ps_to_cs_overlap_env,
    opt_ps_to_cs_overlap_v2_env, opt_queue_start_stage_exact_env, opt_render_dom_exact_env,
    opt_render_split_stage_sync_env, opt_ro_dsv_dontcare_env, opt_rp_keep_write_env,
    opt_rp_keep_write_exact_env, opt_rp_split_exact_keep_env, opt_sm66_handle_kind_exact_env,
    opt_sm66_handle_kind_v2_env, opt_split_compute_exact_env, opt_split_res_soft_sync_env,
    opt_stagesync_barrier_v2_env, opt_subrange_uav_barrier_env, opt_uav0_clear_overlap_env,
    opt_vs_buf_defer_exact_env,
};
pub use state::{
    filter_res_state_bits, is_read_to_read_transition, state_stages, state_stages_for_res,
    view_flags, Barrier, GfxState, Predication, TargetView,
};

use self::opts::CmdListOpts;
use self::state::{
    BarrierState, BindTableCache, ClearState, Encoder, IcbBatchState, IntraComputeState,
    RenderPassSyncState,
};
#[cfg(test)]
use self::state::GFX_DIRTY_ALL;
use super::binding::{new_argument_table, MtlArgumentTable, RootState, UploadRing};
use super::encstats as stats;
use super::passtiming as pt;
use super::pipeline::ComputePipeline;
use super::query::QueryHeap;
use super::queue::{ListType, MtlCommandBuffer};
use super::resource::Resource;
use objc2::rc::Retained;
use objc2::Message;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::sync::{Arc, Mutex};

pub type MtlAllocator = ProtocolObject<dyn MTL4CommandAllocator>;

#[derive(Default)]
pub struct MfxFencePool {
    fences: Vec<Retained<ProtocolObject<dyn MTLFence>>>,
    cursor: usize,
}

impl MfxFencePool {
    pub fn acquire(&mut self) -> Option<Retained<ProtocolObject<dyn MTLFence>>> {
        if self.cursor < self.fences.len() {
            let f = self.fences[self.cursor].clone();
            self.cursor += 1;
            return Some(f);
        }
        let f = super::device()?.dev.newFence()?;
        self.fences.push(f.clone());
        self.cursor += 1;
        Some(f)
    }

    pub fn reset(&mut self) {
        self.cursor = 0;
    }
}

/// Maximum lazily-created overflow `MTL4CommandAllocator`s per [`CommandAllocator`]
/// used to avoid blocking `CommandList::begin` behind an in-flight async `CommitWorker`
/// (e.g. MetalFX `preCommit` ANE evaluation).
const MAX_EXTRA_ALLOCS: usize = 32;

/// Maximum lazily-created spare `MTL4CommandBuffer`s per [`CommandList`] rotated in
/// when `self.cb` is still in flight inside an async `CommitWorker`.
const MAX_SPARE_CBS: usize = 32;

pub struct CommandAllocator {
    pub a: Retained<MtlAllocator>,
    /// Lazily-created overflow `MTL4CommandAllocator`s used when `self.a` is currently
    /// busy in an async `CommitWorker` (or `pending_cbs` while `CommitWorker` is active)
    /// so `CommandList::begin(&alloc)` never blocks on MetalFX `preCommit`. All extra
    /// allocators are flushed and reset alongside `self.a` on [`Self::reset`] and drained
    /// on [`Drop`].
    extra_allocs: Mutex<Vec<Retained<MtlAllocator>>>,
    pub kind: ListType,
    /// Transient GPU memory (CPU-written root argument images & params) of lists recorded here.
    pub ring: Arc<Mutex<UploadRing>>,
    /// GPU-written, GPU-read transient buffers for `ExecuteIndirect` ICB expansion
    /// (`range_out`, `tlab_out`, `args_out`), rewindable between GPU-synchronized batches.
    pub icb_scratch: Arc<Mutex<UploadRing>>,
    /// Retired acceleration structures replaced while recording on this allocator;
    /// kept alive until [`Self::reset`] (when the app guarantees GPU completion).
    pub rt_keep: Arc<Mutex<Vec<crate::rt::accel::Retired>>>,
    /// GPU-encoded `ExecuteIndirect` commands of lists recorded here.
    pub icbs: Arc<Mutex<super::indirect_icb::IcbRing>>,
    /// Per-allocator MetalFX fences (rewound on `CommandAllocator::reset` after GPU completion).
    pub mfx_fences: Arc<Mutex<MfxFencePool>>,
    /// Exclusively-leased scratch `MTL4CounterHeap` slices owned by lists recorded on this
    /// allocator; kept reserved until [`Self::reset`] / drop (after GPU completion).
    pub ts_scratch_leases: Arc<Mutex<Vec<super::query::TimestampScratchLease>>>,
}
unsafe impl Send for CommandAllocator {}
unsafe impl Sync for CommandAllocator {}

impl CommandAllocator {
    pub fn new(kind: ListType) -> Option<CommandAllocator> {
        let d = super::device()?;
        Some(CommandAllocator {
            a: d.dev.newCommandAllocator()?,
            extra_allocs: Mutex::new(Vec::new()),
            kind,
            ring: Arc::default(),
            icb_scratch: Arc::new(Mutex::new(UploadRing::new_gpu_scratch())),
            rt_keep: Arc::default(),
            icbs: Arc::default(),
            mfx_fences: Arc::default(),
            ts_scratch_leases: Arc::default(),
        })
    }

    /// Pick an idle overflow `MTL4CommandAllocator` whose pointer is not in `busy`,
    /// lazily creating one (up to [`MAX_EXTRA_ALLOCS`]) when `self.a` is busy.
    fn pick_or_create_idle_extra(
        &self,
        busy: &super::queue::SmallKeySet,
    ) -> Option<Retained<MtlAllocator>> {
        let mut extras = self.extra_allocs.lock().unwrap();
        for ea in extras.iter() {
            if !busy.contains(Retained::as_ptr(ea) as usize) {
                return Some(ea.clone());
            }
        }
        if extras.len() < MAX_EXTRA_ALLOCS {
            let fresh = super::device()?.dev.newCommandAllocator()?;
            extras.push(fresh.clone());
            return Some(fresh);
        }
        None
    }

    /// `ID3D12CommandAllocator::Reset` (the app guarantees GPU completion).
    pub fn reset(&self) {
        let extras: Vec<Retained<MtlAllocator>> = {
            let g = self.extra_allocs.lock().unwrap();
            if g.is_empty() {
                Vec::new()
            } else {
                g.clone()
            }
        };
        if super::queue::has_uncommitted_cbs() {
            if extras.is_empty() {
                super::queue::Queue::flush_if_allocs_pending(&[Retained::as_ptr(&self.a) as usize]);
            } else {
                let mut keys = Vec::with_capacity(1 + extras.len());
                keys.push(Retained::as_ptr(&self.a) as usize);
                for ea in &extras {
                    keys.push(Retained::as_ptr(ea) as usize);
                }
                super::queue::Queue::flush_if_allocs_pending(&keys);
            }
        }
        self.a.reset();
        for ea in &extras {
            ea.reset();
        }
        self.ring.lock().unwrap().reset();
        self.icb_scratch.lock().unwrap().reset();
        self.rt_keep.lock().unwrap().clear();
        self.icbs.lock().unwrap().reset();
        self.mfx_fences.lock().unwrap().reset();
        let drained_leases = std::mem::take(&mut *self.ts_scratch_leases.lock().unwrap());
        if !drained_leases.is_empty() {
            super::query::drain_ready_cpu_ts_resolves();
            drop(drained_leases);
        }
    }

    #[cfg(test)]
    pub(crate) fn extra_alloc_count(&self) -> usize {
        self.extra_allocs.lock().unwrap().len()
    }
}

impl Drop for CommandAllocator {
    fn drop(&mut self) {
        if super::queue::has_uncommitted_cbs() {
            let extras = self.extra_allocs.get_mut().unwrap();
            if extras.is_empty() {
                super::queue::Queue::flush_if_allocs_pending(&[Retained::as_ptr(&self.a) as usize]);
            } else {
                let mut keys = Vec::with_capacity(1 + extras.len());
                keys.push(Retained::as_ptr(&self.a) as usize);
                for ea in extras.iter() {
                    keys.push(Retained::as_ptr(ea) as usize);
                }
                super::queue::Queue::flush_if_allocs_pending(&keys);
            }
        }
    }
}

pub struct CommandList {
    pub kind: ListType,
    pub cb: Retained<MtlCommandBuffer>,
    native_checks: Option<Box<super::native::Plan>>,
    copy_pass: Option<draw_copy::Pending>,
    native_view_chunks: usize,
    queue_temporal: bool,
    recording_allocator: Option<Retained<MtlAllocator>>,
    temporal_segments: Vec<super::temporal_queue::Segment>,
    /// Lazily-created spare `MTL4CommandBuffer`s rotated in when `self.cb` is still
    /// in flight inside an async `CommitWorker` so `begin` never stalls behind MetalFX.
    spare_cbs: Vec<Retained<MtlCommandBuffer>>,
    pub label: String,
    pub compute_root: RootState,
    pub gfx_root: RootState,
    pub gfx: GfxState,
    /// Timeline optimization toggles (initialized from env vars, overridable in tests).
    pub(crate) opts: CmdListOpts,
    /// Cross-encoder / list-level barrier tracking, stage generations, and scratch vectors.
    bar: BarrierState,
    /// Intra-compute-encoder touch sets, obligations, substage buckets, and scratch vectors.
    ib: IntraComputeState,
    /// Open render-pass kept-write tracking, per-stage exact bindings, UAV hazards, and state cache.
    rp_sync: RenderPassSyncState,
    /// Deferred whole-subresource clears and `DiscardResource` marks.
    clears: ClearState,
    /// `ExecuteIndirect` ICB batching, ring handles, and pass-split counters.
    icb: IcbBatchState,
    /// Dirty-tracked `MTL4ArgumentTable` slots plus token-validated compute & graphics bind caches.
    binds: BindTableCache,
    open: bool,
    /// Begun at least once (an executable command buffer exists).
    recorded: bool,
    /// True when the current recording encoded an opaque MetalFX ML pass whose
    /// `preCommit` runs ANE evaluation (flush immediately on submit instead of
    /// deferring into `Present` / `cs::flush`).
    pub(super) has_ml_work: bool,
    /// Raw pointer identity of the `MTL4CommandAllocator` backing the current/most-recent recording.
    alloc_key: usize,
    enc: Encoder,
    ring: Option<Arc<Mutex<UploadRing>>>,
    table: Retained<MtlArgumentTable>,
    /// GPU addresses of the bound CBV/SRV/UAV and sampler heaps.
    heaps: [u64; 2],
    native_heaps: DescriptorBindings,
    /// Resolved `(base_gpu_va, byte_len, base_cpu_ptr)` of `heaps[0]`.
    heap0_cpu: Option<(u64, u64, usize)>,
    compute_pso: Option<Arc<ComputePipeline>>,
    /// The compute PSO is set on the current encoder.
    compute_pso_bound: bool,
    /// `air_tbuf` specialization generation of the Metal compute PSO currently bound on the open encoder.
    compute_pso_tbuf_gen: Option<u64>,
    rt_pso: Option<Arc<crate::rt::pipeline::StateObject>>,
    occlusion: Option<super::query::ActiveOcclusion>,
    /// Active `PIPELINE_STATISTICS` / `PIPELINE_STATISTICS1` query recording.
    pub(super) pipeline_stats: Option<super::query::ActivePipelineStats>,
    /// True once a render pass has opened/enabled the current `occlusion` query slot.
    occl_drew: bool,
    /// `MtlBuffer` pointer attached as `visibilityResultBuffer` on the open render pass.
    enc_vis_buf: Option<usize>,
    /// True if the open render pass uses `MTLVisibilityResultType::Reset`.
    enc_vis_reset: bool,
    /// Query slot indices already enabled in the open `Reset` render pass.
    enc_vis_used_indices: Vec<u32>,
    /// Staged GPU timestamps written into this list's exclusively-leased scratch
    /// `MTL4CounterHeap` slice and awaiting `resolveCounterHeap` into their `QueryHeap` backing buffers.
    pub(super) pending_staged_ts: Vec<super::query::PendingStagedTimestamp>,
    /// Staged `TIMESTAMP` resolves targeting `READBACK` buffers deferred for CPU
    /// `MTL4CounterHeap::resolveCounterRange:` after GPU completion of this CB.
    pub(super) pending_cpu_ts: Vec<super::query::CpuTsResolve>,
    /// `MTLBuffer` pointers whose in-flight deferred CPU timestamp resolves must
    /// complete and drain before this command buffer is committed (WAW/RAW guard).
    pub(super) cpu_ts_drain_bufs: Vec<usize>,
    /// Exclusively-owned scratch `MTL4CounterHeap` slice for staged timestamps on the open recording.
    pub(super) ts_scratch_lease: Option<super::query::TimestampScratchLease>,
    /// Next slot offset within `ts_scratch_lease` (`0..SCRATCH_SLICE_LEN`).
    pub(super) ts_scratch_cursor: usize,
    /// True once scratch pool exhaustion forced `ts_scratch_cursor` to wrap onto
    /// the same lease within this recording (disables CPU-deferred resolves for
    /// the remainder of the recording).
    pub(super) ts_scratch_wrapped: bool,
    /// Bound `CommandAllocator`'s scratch-lease retention list (transferred on `close()` or lease rollover).
    pub(super) ts_scratch_keep: Option<Arc<Mutex<Vec<super::query::TimestampScratchLease>>>>,
    /// Number of D3D12 `writeTimestampWithGranularity` calls issued on the open encoder
    /// (Apple AGX silently drops the 5th+ timestamp inside a single encoder to 0).
    pub(super) enc_ts_count: u8,
    predication: Option<Predication>,
    named_predicate: Option<BufferAddress>,
    /// Argument table of utility kernels (ClearUAV, RT), created on first use.
    util_table: Option<Retained<MtlArgumentTable>>,
    cubin_table: Option<Retained<MtlArgumentTable>>,
    dlss45_table: Option<Retained<MtlArgumentTable>>,
    /// Lazily allocated fragment-stage argument table used when a draw binds a pixel shader
    /// that uses Rasterizer Order Views (`struct.UniformFramentStruct { bufROG }` at slot 5),
    /// keeping vertex/mesh slot 5 (`IRRuntimeDrawInfo`) isolated from fragment slot 5.
    frag_rov_table: Option<Retained<MtlArgumentTable>>,
    /// Lazily allocated fence updated before opaque MetalFX passes (`MTL4FX*Scaler::setFence:`).
    mfx_fence: Option<Retained<ProtocolObject<dyn MTLFence>>>,
    /// Bound `CommandAllocator`'s MetalFX fence pool for per-recording fence isolation.
    mfx_fences: Option<Arc<Mutex<MfxFencePool>>>,
    /// Deferred post-MetalFX fence wait folded into the next encoder's `begin_barrier`
    /// (or flushed in `close()` if MetalFX was the last operation on the command buffer).
    pending_mfx_wait_fence: Option<Retained<ProtocolObject<dyn MTLFence>>>,
    /// Consumer stages on the open/next encoder that still need to wait on `pending_mfx_wait_fence`.
    pending_mfx_wait_stages: MTLStages,
    /// Producer stages of the MetalFX pass awaiting device-memory visibility.
    pending_mfx_after: MTLStages,
    /// True once the first post-MetalFX encoder has emitted a stage-scoped
    /// producer barrier releasing the MetalFX fence to all subsequent encoders.
    pending_mfx_cross_enc_released: bool,
    rt_keep: Option<Arc<Mutex<Vec<crate::rt::accel::Retired>>>>,
    /// Per-encoder GPU timestamps of this recording (`PORT_PASS_TIMING`), lazily acquired on first `pt_open`.
    pt: Option<pt::PassLog>,
    // Keep the timestamp slice with a closed recording until a prepared
    // batch wins admission. A rejected attempt must leave it retryable.
    prepared_log: Option<Arc<Mutex<Option<pt::PassLog>>>>,
    pub(super) first_uses: super::pipeline::lifecycle::PendingFirstUses,
    pt_armed: bool,
    // Opt-in snapshots only. Keep CPU descriptor handles out of the encoding path.
    depth_origin: Option<Box<dyn Fn() -> String + Send>>,
    last_depth_pass: Option<String>,
    // Immutable across resets. No environment or global lookup on each draw.
    indexed_trace: Option<&'static depth_trace::IndexedDraw>,
    /// Last shader recorded on this list (for `PORT_DIAG_GPU_NAN` pass attribution; zero overhead when off).
    diag_last_kind: &'static str,
    diag_last_key: u64,
    diag_last_vs_key: u64,
}
unsafe impl Send for CommandList {}

impl CommandList {
    /// A list that will be submitted through the D3D queue, which can order
    /// native MetalFX command buffers between Metal 4 encoders.
    pub fn new_for_queue(kind: ListType) -> Option<CommandList> {
        let mut list = Self::new(kind)?;
        list.queue_temporal = matches!(kind, ListType::Direct | ListType::Compute)
            && super::temporal_queue::preferred();
        Some(list)
    }

    pub fn new(kind: ListType) -> Option<CommandList> {
        let d = super::device()?;
        let opts = CmdListOpts::from_env();
        let mut compute_root = RootState::default();
        let mut gfx_root = RootState::default();
        compute_root.dedup = opts.opt_fast_enc_state;
        gfx_root.dedup = opts.opt_fast_enc_state;
        Some(CommandList {
            kind,
            cb: d.dev.newCommandBuffer()?,
            native_checks: None,
            copy_pass: None,
            native_view_chunks: 0,
            queue_temporal: false,
            recording_allocator: None,
            temporal_segments: Vec::new(),
            spare_cbs: Vec::new(),
            label: String::new(),
            compute_root,
            gfx_root,
            gfx: GfxState::default(),
            opts,
            bar: BarrierState::new(),
            ib: IntraComputeState::new(),
            rp_sync: RenderPassSyncState::new(),
            clears: ClearState::default(),
            icb: IcbBatchState::default(),
            binds: BindTableCache::new(),
            open: false,
            recorded: false,
            has_ml_work: false,
            alloc_key: 0,
            enc: Encoder::None,
            ring: None,
            table: new_argument_table("aw2 command list")?,
            heaps: [0; 2],
            native_heaps: Default::default(),
            heap0_cpu: None,
            compute_pso: None,
            compute_pso_bound: false,
            compute_pso_tbuf_gen: None,
            rt_pso: None,
            occlusion: None,
            pipeline_stats: None,
            occl_drew: false,
            enc_vis_buf: None,
            enc_vis_reset: false,
            enc_vis_used_indices: Vec::new(),
            pending_staged_ts: Vec::new(),
            pending_cpu_ts: Vec::new(),
            cpu_ts_drain_bufs: Vec::new(),
            ts_scratch_lease: None,
            ts_scratch_cursor: 0,
            ts_scratch_wrapped: false,
            ts_scratch_keep: None,
            enc_ts_count: 0,
            predication: None,
            named_predicate: None,
            util_table: None,
            cubin_table: None,
            dlss45_table: None,
            frag_rov_table: None,
            mfx_fence: None,
            mfx_fences: None,
            pending_mfx_wait_fence: None,
            pending_mfx_wait_stages: MTLStages::empty(),
            pending_mfx_after: MTLStages::empty(),
            pending_mfx_cross_enc_released: false,
            rt_keep: None,
            pt: None,
            prepared_log: None,
            first_uses: Default::default(),
            pt_armed: false,
            depth_origin: None,
            last_depth_pass: None,
            indexed_trace: depth_trace::indexed_filter(),
            diag_last_kind: "none",
            diag_last_key: 0,
            diag_last_vs_key: 0,
        })
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn set_fast_enc_state(&mut self, on: bool) {
        self.opts.opt_fast_enc_state = on;
        self.compute_root.dedup = on;
        self.gfx_root.dedup = on;
        self.rp_sync.enc_render_cache.reset();
        self.gfx.dirty = GFX_DIRTY_ALL;
        self.rp_sync.last_draw_params_len = 0;
        self.rp_sync.last_draw_params_va = 0;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Closed with a recorded command buffer (safe to commit).
    pub fn has_commands(&self) -> bool {
        self.recorded && !self.open
    }

    /// Whether at least one GPU encoder, timestamp query, or counter resolve was
    /// encoded during the current/most-recent `begin..close` recording.
    #[inline]
    pub fn has_gpu_work_recorded(&self) -> bool {
        self.bar.has_gpu_work
    }

    /// Whether the current/most-recent recording encoded an opaque MetalFX ML pass
    /// whose `preCommit` runs ANE evaluation.
    #[inline]
    pub fn has_ml_work_recorded(&self) -> bool {
        self.has_ml_work
    }

    #[inline]
    pub(super) fn is_predicated(&self) -> bool {
        self.predication.is_some()
    }

    #[inline]
    pub(super) fn mark_ts_resolved_range(&mut self, heap_ptr: usize, lo: usize, hi: usize) {
        self.bar.ts_resolved_slots.push((heap_ptr, lo, hi));
    }

    /// Raw pointer identity of the `MTL4CommandAllocator` used for the current/most-recent recording.
    #[inline]
    pub(super) fn alloc_key(&self) -> usize {
        self.alloc_key
    }

    #[cfg(test)]
    pub(crate) fn spare_cb_count(&self) -> usize {
        self.spare_cbs.len()
    }

    /// `Reset(allocator, pso)` / creation: begin recording (all list state
    /// is reset, D3D12 semantics).
    pub fn begin(&mut self, alloc: &CommandAllocator) -> Result<(), String> {
        if self.open {
            return Err("command list is already open".into());
        }
        if super::hazard_audit::is_capturing() {
            super::hazard_audit::on_cmdlist_reset(self as *const Self as usize);
        }
        let sv = super::device::shader_validation_enabled();
        let primary_alloc_key = Retained::as_ptr(&alloc.a) as usize;
        let mut extra_alloc: Option<Retained<MtlAllocator>> = None;
        if super::queue::has_uncommitted_cbs() {
            let busy = super::queue::Queue::prepare_begin_busy_keys(&self.cb, primary_alloc_key);
            let cur_cb_ptr = Retained::as_ptr(&self.cb) as usize;
            let mut waited_both = false;

            if self.alloc_key != 0 && sv {
                // Work around an Apple MetalTools bug under `MTL_SHADER_VALIDATION=1`:
                // `MTL4GPUDebugCommandBuffer` caches non-retaining `MTLGPUDebugHeap` pointers in
                // its internal `HeapUsageTable` across `beginCommandBufferWithAllocator:` reuse,
                // crashing in `preCommit:` if any previously-resident heap has since been freed.
                if let Some(fresh) = super::device().and_then(|d| d.dev.newCommandBuffer()) {
                    if !busy.cbs.contains(cur_cb_ptr) {
                        super::query::clear_cb_cpu_ts(&self.cb);
                        if crate::mesh::has_active_mesh_icbs() {
                            crate::mesh::release_mesh_icbs_for_cb(cur_cb_ptr);
                        }
                    }
                    self.cb = fresh;
                } else if busy.cbs.contains(cur_cb_ptr) {
                    super::queue::Queue::flush_if_cb_or_alloc_in_flight(&self.cb, primary_alloc_key);
                    waited_both = true;
                }
            } else if busy.cbs.contains(cur_cb_ptr) {
                if let Some(idx) = self
                    .spare_cbs
                    .iter()
                    .position(|c| !busy.cbs.contains(Retained::as_ptr(c) as usize))
                {
                    let idle = self.spare_cbs.swap_remove(idx);
                    let old = std::mem::replace(&mut self.cb, idle);
                    self.spare_cbs.push(old);
                } else if self.spare_cbs.len() < MAX_SPARE_CBS {
                    if let Some(fresh) = super::device().and_then(|d| d.dev.newCommandBuffer()) {
                        let old = std::mem::replace(&mut self.cb, fresh);
                        self.spare_cbs.push(old);
                    } else {
                        super::queue::Queue::flush_if_cb_or_alloc_in_flight(
                            &self.cb,
                            primary_alloc_key,
                        );
                        waited_both = true;
                    }
                } else {
                    super::queue::Queue::flush_if_cb_or_alloc_in_flight(
                        &self.cb,
                        primary_alloc_key,
                    );
                    waited_both = true;
                }
            }

            if !waited_both {
                if busy.any_unknown_alloc {
                    super::queue::Queue::flush_if_cb_or_alloc_in_flight(
                        &self.cb,
                        primary_alloc_key,
                    );
                } else if busy.allocs.contains(primary_alloc_key) {
                    if let Some(ea) = alloc.pick_or_create_idle_extra(&busy.allocs) {
                        extra_alloc = Some(ea);
                    } else {
                        super::queue::Queue::flush_if_cb_or_alloc_in_flight(
                            &self.cb,
                            primary_alloc_key,
                        );
                    }
                }
                if crate::mesh::has_active_mesh_icbs() {
                    crate::mesh::release_mesh_icbs_for_cb(Retained::as_ptr(&self.cb) as usize);
                }
            }
            if super::query::has_cb_cpu_ts_attachments() {
                for c in &self.spare_cbs {
                    if !busy.cbs.contains(Retained::as_ptr(c) as usize) {
                        super::query::clear_cb_cpu_ts(c);
                    }
                }
            }
        } else {
            if super::query::has_cb_cpu_ts_attachments() {
                for c in &self.spare_cbs {
                    super::query::clear_cb_cpu_ts(c);
                }
            }
            if self.alloc_key != 0 && sv {
                if let Some(fresh) = super::device().and_then(|d| d.dev.newCommandBuffer()) {
                    super::query::clear_cb_cpu_ts(&self.cb);
                    self.cb = fresh;
                }
            }
        }
        super::query::clear_cb_cpu_ts(&self.cb);
        self.native_view_chunks = super::native::begin(&mut self.cb)?;
        self.copy_pass = None;
        self.native_checks = None;
        let mtl_alloc: &MtlAllocator = extra_alloc.as_deref().unwrap_or(&alloc.a);
        if self.queue_temporal {
            super::temporal_queue::clear_recording(&self.cb);
            self.recording_allocator = Some(mtl_alloc.retain());
        }
        #[cfg(target_os = "macos")]
        super::dispatch_snapshot::clear_recording(&self.cb);
        self.cb.beginCommandBufferWithAllocator(mtl_alloc);
        if !self.label.is_empty() {
            self.cb.setLabel(Some(&objc2_foundation::NSString::from_str(&self.label)));
        }
        self.pt = None;
        self.prepared_log = None;
        self.first_uses.clear();
        self.depth_origin = None;
        self.last_depth_pass = None;
        self.pt_armed = pt::enabled();
        stats::inc(&stats::c::lists);
        self.open = true;
        self.recorded = true;
        self.has_ml_work = false;
        self.alloc_key = mtl_alloc as *const MtlAllocator as usize;
        let list_tight = self.list_barrier_tight_active();
        self.bar.reset_for_begin(list_tight);
        self.ib.ib_obl.clear();
        self.ib.ib_obl_all = false;
        self.ib.ib_cs_clear = false;
        self.ib.ib_touch.clear_exact();
        self.ib_reset_tight();
        self.rp_sync.reset_for_begin();
        self.invalidate_table_cache();
        self.clears.pending_clears.clear();
        self.clears.discards.clear();
        self.enc = Encoder::None;
        self.ring = Some(alloc.ring.clone());
        self.rt_keep = Some(alloc.rt_keep.clone());
        self.mfx_fences = Some(alloc.mfx_fences.clone());
        self.ts_scratch_keep = Some(alloc.ts_scratch_leases.clone());
        self.icb.reset_for_begin(alloc.icb_scratch.clone(), alloc.icbs.clone());
        self.binds.cs_bind_cache.valid = false;
        self.binds.gfx_bind_cache.invalidate();
        self.pending_mfx_wait_fence = None;
        self.pending_mfx_wait_stages = MTLStages::empty();
        self.pending_mfx_after = MTLStages::empty();
        self.pending_mfx_cross_enc_released = false;
        self.compute_root = RootState::default();
        self.gfx_root = RootState::default();
        self.compute_root.dedup = self.opts.opt_fast_enc_state;
        self.gfx_root.dedup = self.opts.opt_fast_enc_state;
        self.heaps = [0; 2];
        self.native_heaps = Default::default();
        self.heap0_cpu = None;
        self.compute_pso = None;
        self.compute_pso_bound = false;
        self.rt_pso = None;
        self.occlusion = None;
        self.pipeline_stats = None;
        self.occl_drew = false;
        self.enc_vis_buf = None;
        self.enc_vis_reset = false;
        self.enc_vis_used_indices.clear();
        self.pending_staged_ts.clear();
        self.pending_cpu_ts.clear();
        self.cpu_ts_drain_bufs.clear();
        self.ts_scratch_lease = None;
        self.ts_scratch_cursor = 0;
        self.ts_scratch_wrapped = false;
        self.enc_ts_count = 0;
        self.set_predication(None);
        self.gfx = GfxState::default();
        Ok(())
    }

    /// `ClearState(initial_pso)`: resets pipeline, root argument, IA, RS, and OM
    /// bindings while preserving descriptor heaps and predication (D3D12 semantics).
    pub fn clear_state(&mut self) {
        self.end_encoder();
        self.rp_sync.cur_draw_exact_valid = false;
        self.binds.cs_bind_cache.valid = false;
        self.binds.gfx_bind_cache.invalidate();
        self.rp_sync.cs_hk_profile = super::pipeline::HandleKindProfile::OPAQUE;
        self.compute_root = RootState::default();
        self.gfx_root = RootState::default();
        self.compute_root.dedup = self.opts.opt_fast_enc_state;
        self.gfx_root.dedup = self.opts.opt_fast_enc_state;
        self.compute_pso = None;
        self.compute_pso_bound = false;
        self.rt_pso = None;
        self.gfx = GfxState::default();
        self.depth_origin = None;
        self.rp_sync.last_draw_params_len = 0;
        self.rp_sync.last_draw_params_va = 0;
    }

    /// `SetPredication(buffer_gpu_va, op)` (`None` disables predication).
    pub fn set_predication(&mut self, pred: Option<(u64, u32)>) {
        self.predication = pred.map(|(gpu_va, op)| Predication { gpu_va, op });
        self.named_predicate = None;
    }

    /// Preserve the particular buffer supplied to D3D SetPredication.
    pub fn set_predication_buffer(&mut self, buffer: IndirectBuffer, op: u32) -> Result<(), String> {
        if !buffer.covers(8, 8) {
            return Err("invalid predicate buffer range or alignment".into());
        }
        let address = buffer.address();
        self.predication = Some(Predication { gpu_va: address.va(), op });
        self.named_predicate = Some(address);
        Ok(())
    }

    /// Start a measurement on a freshly opened list. Metal allows later work to
    /// start before a command-buffer timestamp. Resolve the opening slot into
    /// `readback[slot]` now and make all subsequent stages wait for that blit.
    /// The caller must keep both objects live and verify the resolved value against
    /// the same slot after completion. The interval includes this synchronization.
    pub fn write_timing_start(
        &mut self,
        heap: &QueryHeap,
        slot: u32,
        readback: &Resource,
    ) -> Result<(), String> {
        if !self.open || !matches!(self.enc, Encoder::None) || self.has_gpu_work_recorded() {
            return Err("timing must start on a freshly opened command list".into());
        }
        self.write_timestamp(heap, slot)?;
        self.timing_barrier(MTLStages::All, MTLStages::Blit)?;
        self.resolve_timestamps_gpu(heap, slot, 1, readback, u64::from(slot) * 8)?;
        self.end_encoder(); // Staged timestamp heaps finish the resolve with a buffer copy.
        self.timing_barrier(MTLStages::Blit, MTLStages::All)
    }

    // The resolve is real Blit work between the two barriers. Keep the measurement
    // ordering independent of the guest's barrier and timestamp precision options.
    fn timing_barrier(&self, after: MTLStages, before: MTLStages) -> Result<(), String> {
        let e = self.cb.computeCommandEncoder().ok_or("timestamp barrier encoder")?;
        e.barrierAfterQueueStages_beforeStages_visibilityOptions(
            after,
            before,
            MTL4VisibilityOptions::Device,
        );
        e.endEncoding();
        Ok(())
    }

    /// `Close`.
    pub fn close(&mut self) -> Result<(), String> {
        self.close_inner(None)
    }

    /// Finish a list measurement after all deferred work and the final encoder.
    /// As with `write_timestamp`, the caller owns the heap through completion.
    pub fn close_with_timestamp(&mut self, heap: &QueryHeap, slot: u32) -> Result<(), String> {
        self.close_inner(Some((heap, slot)))
    }

    fn close_inner(&mut self, timing: Option<(&QueryHeap, u32)>) -> Result<(), String> {
        if !self.open {
            return Err("command list is not open".into());
        }
        let mut result = self.flush_clears(&stats::c::cf_close, |_| true)
            .and_then(|()| self.flush_depth_handoff());
        self.flush_pending_mfx_wait_fence_on_close();
        if !self.pending_cpu_ts.is_empty() && self.ts_scratch_keep.is_none() {
            // Without an allocator lease list, weak attachment handles would expire at
            // close; materialize onto the GPU timeline instead.
            self.flush_cpu_ts_to_gpu();
        }
        if !self.pending_staged_ts.is_empty() {
            self.flush_staged_timestamps();
        }
        if self.list_barrier_tight_active() {
            result = result.and(self.emit_close_producer_barriers());
        } else if !opts::legacy_barriers()
            && opts::barrier_masks()
            && !self.is_copy_queue_light()
        {
            result = result.and(self.emit_close_trailing_producer_barriers());
        }
        // Different ExecuteCommandLists calls are alias boundaries even
        // when their logical command buffers share one physical commit.
        // The final volatile descriptors are not known at Close, so keep
        // the trailing producer barrier whenever placed heap aliasing exists.
        if super::resource::any_placed_alias()
            && self.native_checks.as_ref().is_some_and(|plan| {
                matches!(
                    plan.steps.last(),
                    Some(super::native::Step::Group(_) | super::native::Step::Access(_))
                )
            })
        {
            self.order_placements();
        }
        self.end_encoder();
        if let Some((heap, slot)) = timing {
            // No encoder is open, so this samples completion of the whole command
            // buffer, including clears and indirect batches emitted during Close.
            result = result.and_then(|()| {
                self.write_timestamp(heap, slot)?;
                if heap.is_staged_timestamp() {
                    self.timing_barrier(MTLStages::All, MTLStages::Blit)?;
                    self.flush_staged_timestamps();
                }
                Ok(())
            });
        }
        if let Some(lease) = self.ts_scratch_lease.take() {
            self.ts_scratch_cursor = 0;
            if let Some(keep) = &self.ts_scratch_keep {
                keep.lock().unwrap().push(lease);
            }
        }
        self.cb.endCommandBuffer();
        if !self.temporal_segments.is_empty() {
            if let Some(checks) = &mut self.native_checks {
                checks.temporal_passes = self.temporal_segments.len();
            }
            // Restore the original logical CB. Each pass now owns its following
            // Metal 4 segment; no recorded object holds a reference to itself.
            for segment in self.temporal_segments.iter_mut().rev() {
                std::mem::swap(&mut self.cb, &mut segment.cb);
            }
            super::temporal_queue::attach_recording(&self.cb, std::mem::take(&mut self.temporal_segments));
        }
        if !self.pending_cpu_ts.is_empty() || !self.cpu_ts_drain_bufs.is_empty() {
            super::query::attach_cb_cpu_ts(
                &self.cb,
                std::mem::take(&mut self.pending_cpu_ts),
                std::mem::take(&mut self.cpu_ts_drain_bufs),
            );
        }
        if let Some(mut checks) = self.native_checks.take() {
            if let Some(e) = &checks.error {
                result = Err(e.clone());
            } else if let Err(e) = &result {
                // The raw command buffer is also exposed to Rust callers.
                // Keep a failed initialization clear from being submitted.
                checks.error = Some(e.clone());
            }
            let ring = self.ring.clone().ok_or("native recording lost its upload ring")?;
            super::native::attach(&self.cb, self.native_view_chunks, checks, ring, self.icb.icb_scratch.clone());
        }
        self.first_uses.recipes.final_bindings(self);
        self.recording_allocator = None;
        self.open = false;
        self.pt_armed = false;
        if self.opts.opt_empty_enc_elide && !self.bar.has_gpu_work {
            self.recorded = false;
            self.pt = None;
            stats::inc(&stats::c::empty_list_elided);
        }
        result
    }
}
