//! Optional native Metal 4.1 OpenDLSS-NR (DLSS 5 Neural Rendering) backend.
//!
//! Strictly **opt-in** (default OFF; `PORT_NR=1` + `PORT_NR_MODEL=/path/to/dir`).
//! Implements the 71-block (`310.8.0`) and 31-block (`310.9.16`) shifted-window
//! Swin / global-ViT U-Net with two execution modes:
//!
//! * [`NrPrecision::Fast`] *(default)*: uses Metal 4.1
//!   `mpp::tensor_ops::matmul2d` over native `metal_fp8_e4m3_format` tensors
//!   while keeping every E4M3/FP16 publication point, SiLU, softmax tree, and
//!   split-K partition order. Accumulates in hardware `half` rather than Ada's
//!   F13 fixed-point dot product.
//! * [`NrPrecision::Exact`]: emulates Ada's 16-product F13 (FP8) and 8-product
//!   F24 (FP16) fixed-point dot products for bit-exact parity verification.
//!
//! Ported from `maanHimself/OpenDLSS-NR` (MIT License). Contains zero NVIDIA
//! software, headers, model weights, or extraction instructions.

pub mod geometry;
pub mod graph;
pub mod model;
pub mod numeric;
pub mod parity;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;

use crate::metal::binding::{new_argument_table, MtlArgumentTable, UploadRing};
use crate::metal::clear::bytes_of;
use crate::metal::parse_bool_knob;
use crate::metal::queue::{ListType, MtlCommandBuffer, Queue};
use crate::metal::resource::MtlTexture;

use geometry::Geometry;
use graph::{
    encode_plan, kernels, record_network, ActivationPool, Kernels, NrFrameParams,
    NrPreprocessProxyParams, FRAME_FLOAT_HDR, FRAME_HAS_EXPOSURE, FRAME_HAS_MOTION,
    FRAME_HISTORY_VALID, FRAME_LINEAR_LDR,
};
use model::{DeferredBuf, Model, SendBuf};
use parity::{
    bytes_to_f32_vec, compare_e4, compare_f32_bits, compare_output, plan_fixture,
    summarize_head_diff, CompareReport, ParityReport, Verdict,
};

const MAX_CONTEXTS: usize = 16;

/// Matrix-multiplication precision mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NrPrecision {
    /// Metal 4.1 MPP `metal_fp8_e4m3_format` `matmul2d` (fast, fused C=32/MLP/norm+attn).
    #[default]
    Fast,
    /// Metal 4.0+ MPP `int8_t x int8_t -> int32_t` (per-channel weight, dynamic per-row
    /// activation; targets M5 Apple10 NAX and macOS/iOS 26.0+ without FP8).
    Int8,
    /// Metal 4.1 (27.3+) OCP MXINT8 (`int8_t` + block-32 UE8M0 scale plane -> `half`).
    MxInt8,
    /// Software Ada F13/F24 fixed-point dot product (slow, bit-exact reference).
    Exact,
}

impl NrPrecision {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "exact" | "ref" | "f13" => Self::Exact,
            "int8" | "i8" => Self::Int8,
            "mxint8" | "mxi8" => Self::MxInt8,
            _ => Self::Fast,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Int8 => "int8",
            Self::MxInt8 => "mxint8",
            Self::Exact => "exact",
        }
    }
}

/// Built-in CG2R style preset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NrStyle {
    #[default]
    Off,
    Natural,
    Cinematic,
}

impl NrStyle {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "natural" | "nat" => Self::Natural,
            "2" | "cinematic" | "cine" => Self::Cinematic,
            _ => Self::Off,
        }
    }

    pub fn as_f32(self) -> f32 {
        match self {
            Self::Off => 0.0,
            Self::Natural => 1.0,
            Self::Cinematic => 2.0,
        }
    }
}

/// Runtime OpenDLSS-NR configuration resolved from `PORT_NR*` environment knobs.
#[derive(Clone, Debug)]
pub struct NrConfig {
    pub enabled: bool,
    pub model_dir: Option<PathBuf>,
    pub precision: NrPrecision,
    pub verify_hashes: bool,
    pub temporal: bool,
    pub style: NrStyle,
    pub intensity: f32,
    pub color_strength: f32,
    pub paper_white: f32,
    pub local_tone: f32,
    pub local_structure: f32,
    pub skin_structure: f32,
    pub auto_mask: bool,
}

impl Default for NrConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model_dir: None,
            precision: NrPrecision::Fast,
            verify_hashes: true,
            temporal: true,
            style: NrStyle::Off,
            intensity: 1.0,
            color_strength: 1.0,
            paper_white: 1.0,
            local_tone: 1.0,
            local_structure: 1.0,
            skin_structure: -1.0,
            auto_mask: true,
        }
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn env_f32(name: &str, default: f32, lo: f32, hi: f32) -> f32 {
    env_nonempty(name)
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map_or(default, |v| v.clamp(lo, hi))
}

impl NrConfig {
    pub fn from_env() -> Self {
        let model_dir = env_nonempty("PORT_NR_MODEL").map(PathBuf::from);
        let enabled = env_nonempty("PORT_NR").is_some_and(|v| parse_bool_knob(&v));
        let precision = env_nonempty("PORT_NR_PRECISION")
            .map_or(NrPrecision::Fast, |v| NrPrecision::parse(&v));
        let verify_hashes = env_nonempty("PORT_NR_VERIFY")
            .map_or(true, |v| parse_bool_knob(&v));
        let temporal = env_nonempty("PORT_NR_TEMPORAL")
            .map_or(true, |v| parse_bool_knob(&v));
        let style = env_nonempty("PORT_NR_STYLE")
            .map_or(NrStyle::Off, |v| NrStyle::parse(&v));
        let skin_raw = env_f32("PORT_NR_SKIN_STRUCTURE", -1.0, -1.0, 2.0);
        Self {
            enabled,
            model_dir,
            precision,
            verify_hashes,
            temporal,
            style,
            intensity: env_f32("PORT_NR_INTENSITY", 1.0, 0.0, 1.0),
            color_strength: env_f32("PORT_NR_COLOR_STRENGTH", 1.0, 0.0, 1.0),
            paper_white: env_f32("PORT_NR_PAPER_WHITE", 1.0, 0.05, 10_000.0),
            local_tone: env_f32("PORT_NR_LOCAL_TONE", 1.0, 0.0, 2.0),
            local_structure: env_f32("PORT_NR_LOCAL_STRUCTURE", 1.0, 0.0, 2.0),
            skin_structure: if skin_raw < 0.0 { -1.0 } else { skin_raw },
            auto_mask: env_nonempty("PORT_NR_AUTO_MASK")
                .map_or(true, |v| parse_bool_knob(&v)),
        }
    }
}

/// Fast-path check for whether `PORT_NR=1` is set (zero GPU initialization when false).
#[inline]
pub fn enabled() -> bool {
    static CACHED: OnceLock<bool> = OnceLock::new();
    *CACHED.get_or_init(|| env_nonempty("PORT_NR").is_some_and(|v| parse_bool_knob(&v)))
}

struct SendTex(Retained<MtlTexture>);
unsafe impl Send for SendTex {}
unsafe impl Sync for SendTex {}

struct DeferredTex(SendTex);
impl Drop for DeferredTex {
    fn drop(&mut self) {
        if let Some(d) = crate::metal::device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.0 .0));
        }
    }
}

fn new_history_texture(w: u32, h: u32) -> Result<SendTex, String> {
    let d = crate::metal::device().ok_or_else(|| "nr: no Metal device".to_string())?;
    let desc = MTLTextureDescriptor::new();
    unsafe {
        desc.setTextureType(MTLTextureType::Type2D);
        desc.setPixelFormat(MTLPixelFormat::RGBA16Float);
        desc.setWidth(w as usize);
        desc.setHeight(h as usize);
        desc.setMipmapLevelCount(1);
        desc.setArrayLength(1);
        desc.setSampleCount(1);
        desc.setStorageMode(MTLStorageMode::Private);
        desc.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
    }
    let tex = d
        .dev
        .newTextureWithDescriptor(&desc)
        .ok_or_else(|| format!("nr: failed to allocate {w}x{h} history texture"))?;
    tex.setLabel(Some(&NSString::from_str("port_nr_history")));
    d.add_resident(ProtocolObject::from_ref(&*tex));
    Ok(SendTex(tex))
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CtxKey {
    context_id: u64,
    w: u32,
    h: u32,
}

struct NrContext {
    geom: Geometry,
    hist: [SendTex; 2],
    write_idx: usize,
    initialized: bool,
    frame_seed: u32,
    last_render_size: [u32; 2],
    prev_jitter: [f32; 2],
    last_used: u64,
    pool: ActivationPool,
    features_slot: usize,
    head_slot: usize,
}

impl NrContext {
    fn retire(mut self) {
        let [h0, h1] = self.hist;
        crate::metal::queue::defer_release_all(DeferredTex(h0));
        crate::metal::queue::defer_release_all(DeferredTex(h1));
        self.pool.clear();
    }
}

pub(crate) struct FrameHookInput<'a> {
    pub context_id: u64,
    pub render_size: [u32; 2],
    pub out_size: [u32; 2],
    pub src_tex: &'a MtlTexture,
    pub src_origin: [u32; 2],
    pub dst_tex: &'a MtlTexture,
    pub dst_origin: [u32; 2],
    pub fmt: MTLPixelFormat,
    pub motion_tex: Option<&'a MtlTexture>,
    pub motion_origin: [u32; 2],
    pub mv_max: [u32; 2],
    pub motion_vector_scale: [f32; 2],
    pub out_res_mv: bool,
    pub jitter_offset: [f32; 2],
    pub jittered_mv: bool,
    pub exposure_tex: Option<&'a MtlTexture>,
    pub reset: bool,
}

/// Reusable GPU runtime (loaded model + compiled kernels + per-context state)
/// shared across all command lists and viewports.
pub struct Engine {
    pub config: NrConfig,
    pub model: Arc<Model>,
    ks: &'static Kernels,
    contexts: Mutex<HashMap<CtxKey, NrContext>>,
    tick: AtomicU64,
    logged_active: AtomicBool,
}

impl Engine {
    pub fn from_config(config: NrConfig) -> Result<Self, String> {
        let dir = config
            .model_dir
            .as_deref()
            .ok_or_else(|| "nr: PORT_NR=1 requires PORT_NR_MODEL=<model directory>".to_string())?;
        let ks = kernels()?;
        ks.check_precision(config.precision)?;
        let model = Arc::new(Model::load(dir, config.verify_hashes)?);
        match config.precision {
            NrPrecision::Int8 => {
                model.ensure_int8()?;
            }
            NrPrecision::MxInt8 => {
                model.ensure_mxint8()?;
            }
            NrPrecision::Fast | NrPrecision::Exact => {}
        }
        Ok(Self {
            config,
            model,
            ks,
            contexts: Mutex::new(HashMap::new()),
            tick: AtomicU64::new(1),
            logged_active: AtomicBool::new(false),
        })
    }

    /// Encode preprocess -> NR network -> HDR-preserving composite into an open
    /// `MTL4ComputeCommandEncoder` (caller must ensure `src_tex != dst_tex` or
    /// stage through a scratch texture, and restore its own argument table/PSO).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_frame(
        &self,
        enc: &ProtocolObject<dyn MTL4ComputeCommandEncoder>,
        table: &MtlArgumentTable,
        ring: &Arc<Mutex<UploadRing>>,
        input: &FrameHookInput<'_>,
    ) -> Result<(), String> {
        let [w, h] = input.out_size;
        let geom = Geometry::from_valid(w, h)?;
        let key = CtxKey { context_id: input.context_id, w, h };
        let tick = self.tick.fetch_add(1, Ordering::Relaxed);
        let mut evicted: Option<NrContext> = None;

        let mut map = self.contexts.lock().unwrap();
        if !map.contains_key(&key) {
            if map.len() >= MAX_CONTEXTS {
                if let Some((&oldest, _)) = map.iter().min_by_key(|(_, v)| v.last_used) {
                    evicted = map.remove(&oldest);
                }
            }
            let h0 = new_history_texture(w, h)?;
            let h1 = new_history_texture(w, h)?;
            let mut pool = ActivationPool::default();
            let full_alloc = geometry::align_rows(geom.full_rows()) as usize;
            let features_slot = pool.acquire(full_alloc * 16 * 4)?;
            let head_slot = pool.acquire(full_alloc * 4 * 4)?;
            map.insert(
                key,
                NrContext {
                    geom,
                    hist: [h0, h1],
                    write_idx: 0,
                    initialized: false,
                    frame_seed: 0,
                    last_render_size: input.render_size,
                    prev_jitter: input.jitter_offset,
                    last_used: tick,
                    pool,
                    features_slot,
                    head_slot,
                },
            );
        }
        let ctx = map.get_mut(&key).unwrap();
        ctx.last_used = tick;
        let reset = input.reset || !ctx.initialized || !self.config.temporal;
        let seed = ctx.frame_seed;
        ctx.frame_seed = ctx.frame_seed.wrapping_add(1);
        let jitter = [
            if input.jitter_offset[0].is_finite() { input.jitter_offset[0] } else { 0.0 },
            if input.jitter_offset[1].is_finite() { input.jitter_offset[1] } else { 0.0 },
        ];
        let mv_ref = if input.out_res_mv { input.out_size } else { input.render_size };
        let mv_uv_scale = [
            if input.motion_vector_scale[0].is_finite() {
                input.motion_vector_scale[0] / mv_ref[0].max(1) as f32
            } else {
                0.0
            },
            if input.motion_vector_scale[1].is_finite() {
                input.motion_vector_scale[1] / mv_ref[1].max(1) as f32
            } else {
                0.0
            },
        ];
        let mv_jitter = if input.jittered_mv && !reset && ctx.last_render_size == input.render_size {
            [
                (ctx.prev_jitter[0] - jitter[0]) / input.render_size[0].max(1) as f32,
                (ctx.prev_jitter[1] - jitter[1]) / input.render_size[1].max(1) as f32,
            ]
        } else {
            [0.0, 0.0]
        };
        let read_idx = ctx.write_idx ^ 1;
        let write_idx = ctx.write_idx;
        let hist_prev = ctx.hist[read_idx].0.clone();
        let hist_next = ctx.hist[write_idx].0.clone();
        ctx.write_idx ^= 1;
        ctx.initialized = true;
        ctx.last_render_size = input.render_size;
        ctx.prev_jitter = jitter;

        let is_float_hdr = matches!(
            input.fmt,
            MTLPixelFormat::RGBA16Float | MTLPixelFormat::RG11B10Float | MTLPixelFormat::RGBA32Float
        );
        let is_linear_ldr = matches!(
            input.fmt,
            MTLPixelFormat::RGBA8Unorm_sRGB | MTLPixelFormat::BGRA8Unorm_sRGB
        );
        let mut flags = 0u32;
        if !reset {
            flags |= FRAME_HISTORY_VALID;
        }
        if input.motion_tex.is_some() {
            flags |= FRAME_HAS_MOTION;
        }
        if input.exposure_tex.is_some() {
            flags |= FRAME_HAS_EXPOSURE;
        }
        if is_float_hdr {
            flags |= FRAME_FLOAT_HDR;
        } else if is_linear_ldr {
            flags |= FRAME_LINEAR_LDR;
        }

        let feat_va = ctx.pool.va(ctx.features_slot);
        let head_va = ctx.pool.va(ctx.head_slot);
        let base_fp = NrFrameParams {
            buf_va: feat_va,
            full_w: ctx.geom.full_width,
            full_h: ctx.geom.full_height,
            valid_w: w,
            valid_h: h,
            src_origin_x: input.src_origin[0],
            src_origin_y: input.src_origin[1],
            mv_origin_x: input.motion_origin[0],
            mv_origin_y: input.motion_origin[1],
            mv_max_x: input.mv_max[0],
            mv_max_y: input.mv_max[1],
            out_origin_x: input.dst_origin[0],
            out_origin_y: input.dst_origin[1],
            mv_uv_scale_x: mv_uv_scale[0],
            mv_uv_scale_y: mv_uv_scale[1],
            mv_jitter_x: mv_jitter[0],
            mv_jitter_y: mv_jitter[1],
            auto_mask: if self.config.auto_mask { 1.0 } else { 0.0 },
            paper_white: self.config.paper_white,
            color_strength: self.config.color_strength,
            intensity: self.config.intensity,
            local_tone: self.config.local_tone,
            local_structure: self.config.local_structure,
            skin_structure: self.config.skin_structure,
            style: self.config.style.as_f32(),
            blend_scale: self.model.blend_scale,
            seed,
            flags,
            _pad0: 0,
        };
        let comp_fp = NrFrameParams { buf_va: head_va, ..base_fp };

        let g_copy = ctx.geom;
        let plan = record_network(
            &self.model,
            &g_copy,
            self.config.precision,
            &mut ctx.pool,
            feat_va,
            head_va,
            false,
        )?;
        let (pre_va, comp_va, slab_va) = {
            let mut rg = ring.lock().unwrap();
            let pre_va = rg.upload(bytes_of(&base_fp), 256)?;
            let comp_va = rg.upload(bytes_of(&comp_fp), 256)?;
            let slab_va = rg.upload(&plan.slab.bytes, 256)?;
            (pre_va, comp_va, slab_va)
        };

        let motion_bind: &MtlTexture = input.motion_tex.unwrap_or(&*hist_prev);
        let exp_bind: &MtlTexture = input.exposure_tex.unwrap_or(&*hist_prev);
        unsafe {
            table.setAddress_atIndex(pre_va, 0);
            table.setTexture_atIndex(input.src_tex.gpuResourceID(), 0);
            table.setTexture_atIndex(hist_prev.gpuResourceID(), 1);
            table.setTexture_atIndex(motion_bind.gpuResourceID(), 2);
            table.setTexture_atIndex(exp_bind.gpuResourceID(), 3);
        }
        enc.setArgumentTable(Some(table));
        enc.setComputePipelineState(&self.ks.ops.preprocess_frame);
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize {
                width: (g_copy.full_width as usize).div_ceil(8),
                height: (g_copy.full_height as usize).div_ceil(8),
                depth: 1,
            },
            MTLSize { width: 8, height: 8, depth: 1 },
        );
        enc.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
            MTLStages::Dispatch,
            MTLStages::Dispatch,
            MTL4VisibilityOptions::Device,
        );

        encode_plan(enc, table, self.ks, &ctx.pool, &plan, slab_va)?;

        unsafe {
            table.setAddress_atIndex(comp_va, 0);
            table.setTexture_atIndex(input.src_tex.gpuResourceID(), 0);
            table.setTexture_atIndex(hist_prev.gpuResourceID(), 1);
            table.setTexture_atIndex(motion_bind.gpuResourceID(), 2);
            table.setTexture_atIndex(exp_bind.gpuResourceID(), 3);
            table.setTexture_atIndex(input.dst_tex.gpuResourceID(), 4);
            table.setTexture_atIndex(hist_next.gpuResourceID(), 5);
        }
        enc.setArgumentTable(Some(table));
        enc.setComputePipelineState(&self.ks.ops.composite_frame);
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize { width: (w as usize).div_ceil(8), height: (h as usize).div_ceil(8), depth: 1 },
            MTLSize { width: 8, height: 8, depth: 1 },
        );

        if !self.logged_active.swap(true, Ordering::Relaxed) {
            log::info!(
                target: "d3d",
                "nr: active ({}-block, precision={}, {}x{} -> padded {}x{}, {} dispatches, {:.1} MiB act pool, temporal={}, style={:?})",
                self.model.topology.block_count,
                self.config.precision.as_str(),
                w,
                h,
                g_copy.full_width,
                g_copy.full_height,
                plan.dispatches,
                ctx.pool.total_allocated_bytes() as f64 / (1024.0 * 1024.0),
                self.config.temporal,
                self.config.style,
            );
        }
        drop(map);
        if let Some(old) = evicted {
            old.retire();
        }
        Ok(())
    }

    pub fn evict_context(&self, context_id: u64) {
        let removed: Vec<NrContext> = {
            let mut map = self.contexts.lock().unwrap();
            let keys: Vec<CtxKey> =
                map.keys().copied().filter(|k| k.context_id == context_id).collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).collect()
        };
        for ctx in removed {
            ctx.retire();
        }
    }
}

fn global_engine_slot() -> &'static OnceLock<Result<Engine, String>> {
    static SLOT: OnceLock<Result<Engine, String>> = OnceLock::new();
    &SLOT
}

static TEST_ENGINE_OVERRIDE: OnceLock<Mutex<Option<Arc<Engine>>>> = OnceLock::new();

#[cfg(test)]
pub(crate) fn set_test_engine(engine: Option<Arc<Engine>>) {
    let slot = TEST_ENGINE_OVERRIDE.get_or_init(|| Mutex::new(None));
    *slot.lock().unwrap() = engine;
}

pub(crate) enum ActiveEngine {
    Global(&'static Engine),
    Override(Arc<Engine>),
}

impl std::ops::Deref for ActiveEngine {
    type Target = Engine;
    fn deref(&self) -> &Engine {
        match self {
            Self::Global(e) => e,
            Self::Override(e) => e,
        }
    }
}

/// Returns the active [`Engine`] when `PORT_NR=1` (or an active test override is set).
/// Logs initialization errors once and returns `None` so callers keep rendering honestly.
pub(crate) fn active_engine() -> Option<ActiveEngine> {
    if let Some(ov) = TEST_ENGINE_OVERRIDE.get().and_then(|m| m.lock().unwrap().clone()) {
        return Some(ActiveEngine::Override(ov));
    }
    if !enabled() {
        return None;
    }
    match global_engine_slot().get_or_init(|| {
        let cfg = NrConfig::from_env();
        let res = Engine::from_config(cfg);
        if let Err(ref e) = res {
            log::error!(target: "d3d", "{e}");
        }
        res
    }) {
        Ok(e) => Some(ActiveEngine::Global(e)),
        Err(_) => None,
    }
}

/// Evict cached NR history and activation pools for `context_id`.
pub fn evict_context(context_id: u64) {
    if let Some(Ok(e)) = global_engine_slot().get() {
        e.evict_context(context_id);
    }
    if let Some(ov) = TEST_ENGINE_OVERRIDE.get().and_then(|m| m.lock().unwrap().clone()) {
        ov.evict_context(context_id);
    }
}

/// Standalone synchronous Metal 4 runner for offline benchmarking, parity tests,
/// and `fast`-vs-`exact` comparison (used by `d3d12-replay` and GPU tests).
pub struct Session {
    pub model: Model,
    ks: &'static Kernels,
    queue: Queue,
    alloc: Retained<ProtocolObject<dyn MTL4CommandAllocator>>,
    cb: Retained<MtlCommandBuffer>,
    table: Retained<MtlArgumentTable>,
    ring: UploadRing,
}

pub struct BenchResult {
    pub block_count: u32,
    pub precision: NrPrecision,
    pub geometry: Geometry,
    pub dispatches: u32,
    pub weight_bytes: usize,
    pub pool_bytes: usize,
    pub peak_live_bytes: usize,
    pub min_ms: f64,
    pub median_ms: f64,
    pub mean_ms: f64,
}

pub struct RunOutput {
    pub head: Vec<f32>,
    pub boundaries: HashMap<String, Vec<u8>>,
    pub dispatches: u32,
    pub elapsed_ms: f64,
    pub pool_bytes: usize,
    pub peak_live_bytes: usize,
}

fn alloc_shared_buf(len: usize, label: &str) -> Result<SendBuf, String> {
    let dev = crate::metal::device().ok_or_else(|| "nr: no Metal device".to_string())?;
    let buf = dev
        .dev
        .newBufferWithLength_options(len.max(16), MTLResourceOptions::StorageModeShared)
        .ok_or_else(|| format!("nr: failed to allocate {len} B shared buffer {label}"))?;
    buf.setLabel(Some(&NSString::from_str(label)));
    dev.add_resident(ProtocolObject::from_ref(&*buf));
    Ok(SendBuf(buf))
}

impl Session {
    pub fn open(model_dir: &Path, verify_hashes: bool) -> Result<Self, String> {
        let dev = crate::metal::device().ok_or_else(|| "nr: no Metal device".to_string())?;
        let ks = kernels()?;
        let model = Model::load(model_dir, verify_hashes)?;
        let queue = Queue::new(ListType::Compute, "port_nr_session")
            .ok_or_else(|| "nr: create compute queue failed".to_string())?;
        let alloc = dev
            .dev
            .newCommandAllocator()
            .ok_or_else(|| "nr: create command allocator failed".to_string())?;
        let cb = dev
            .dev
            .newCommandBuffer()
            .ok_or_else(|| "nr: create command buffer failed".to_string())?;
        let table = new_argument_table("port_nr_session")
            .ok_or_else(|| "nr: create argument table failed".to_string())?;
        Ok(Self { model, ks, queue, alloc, cb, table, ring: UploadRing::default() })
    }

    pub fn preprocess_proxy(
        &mut self,
        geom: &Geometry,
        proxy_rgba_f32: &[f32],
        src_w: u32,
        src_h: u32,
        cond: &parity::Conditioning,
    ) -> Result<Vec<f32>, String> {
        let proxy_bytes = proxy_rgba_f32.len() * 4;
        let proxy_buf = alloc_shared_buf(proxy_bytes, "nr_proxy")?;
        unsafe {
            std::ptr::copy_nonoverlapping(
                proxy_rgba_f32.as_ptr() as *const u8,
                proxy_buf.0.contents().as_ptr() as *mut u8,
                proxy_bytes,
            );
        }
        let feat_elems = (geom.full_rows() as usize) * 16;
        let feat_buf = alloc_shared_buf(feat_elems * 4, "nr_features")?;
        let params = NrPreprocessProxyParams {
            proxy_va: proxy_buf.0.gpuAddress(),
            features_va: feat_buf.0.gpuAddress(),
            full_w: geom.full_width,
            full_h: geom.full_height,
            valid_w: geom.valid_width,
            valid_h: geom.valid_height,
            src_w,
            src_h,
            seed: cond.seed,
            auto_mask: if cond.auto_mask { 1.0 } else { 0.0 },
            local_tone: cond.local_tone,
            local_structure: cond.local_structure,
            skin_structure: cond.skin_structure,
            style: cond.style,
        };
        self.ring.reset();
        let pva = self.ring.upload(bytes_of(&params), 256)?;
        self.alloc.reset();
        self.cb.beginCommandBufferWithAllocator(&self.alloc);
        let enc = self
            .cb
            .computeCommandEncoder()
            .ok_or_else(|| "nr: computeCommandEncoder nil".to_string())?;
        unsafe { self.table.setAddress_atIndex(pva, 0) };
        enc.setArgumentTable(Some(&self.table));
        enc.setComputePipelineState(&self.ks.ops.preprocess_proxy);
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize {
                width: (geom.full_width as usize).div_ceil(8),
                height: (geom.full_height as usize).div_ceil(8),
                depth: 1,
            },
            MTLSize { width: 8, height: 8, depth: 1 },
        );
        enc.endEncoding();
        self.cb.endCommandBuffer();
        let ticket = self.queue.submit(&[&self.cb]);
        self.queue.timeline.wait_cpu(ticket, u64::MAX);
        let slice = unsafe {
            std::slice::from_raw_parts(feat_buf.0.contents().as_ptr() as *const f32, feat_elems)
        };
        let out = slice.to_vec();
        crate::metal::queue::defer_release_all(DeferredBuf(proxy_buf));
        crate::metal::queue::defer_release_all(DeferredBuf(feat_buf));
        Ok(out)
    }

    pub fn run_features(
        &mut self,
        geom: &Geometry,
        features: &[f32],
        precision: NrPrecision,
        capture_boundaries: bool,
    ) -> Result<RunOutput, String> {
        let want = (geom.full_rows() as usize) * 16;
        if features.len() != want {
            return Err(format!("nr: features len {} != expected {want}", features.len()));
        }
        self.ks.check_precision(precision)?;
        let alloc_rows = geometry::align_rows(geom.full_rows()) as usize;
        let feat_buf = alloc_shared_buf(alloc_rows * 16 * 4, "nr_in_features")?;
        let head_buf = alloc_shared_buf(alloc_rows * 4 * 4, "nr_out_head")?;
        unsafe {
            std::ptr::copy_nonoverlapping(
                features.as_ptr() as *const u8,
                feat_buf.0.contents().as_ptr() as *mut u8,
                want * 4,
            );
        }
        let mut pool = ActivationPool::default();
        let plan = record_network(
            &self.model,
            geom,
            precision,
            &mut pool,
            feat_buf.0.gpuAddress(),
            head_buf.0.gpuAddress(),
            capture_boundaries,
        )?;
        self.ring.reset();
        let slab_va = self.ring.upload(&plan.slab.bytes, 256)?;
        self.alloc.reset();
        self.cb.beginCommandBufferWithAllocator(&self.alloc);
        let enc = self
            .cb
            .computeCommandEncoder()
            .ok_or_else(|| "nr: computeCommandEncoder nil".to_string())?;
        enc.setArgumentTable(Some(&self.table));
        encode_plan(&enc, &self.table, self.ks, &pool, &plan, slab_va)?;
        enc.endEncoding();
        self.cb.endCommandBuffer();
        let t0 = Instant::now();
        let ticket = self.queue.submit(&[&self.cb]);
        self.queue.timeline.wait_cpu(ticket, u64::MAX);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let head_elems = (geom.full_rows() as usize) * 4;
        let head = unsafe {
            std::slice::from_raw_parts(head_buf.0.contents().as_ptr() as *const f32, head_elems)
        }
        .to_vec();
        let mut boundaries = HashMap::with_capacity(plan.captures.len());
        for cap in &plan.captures {
            boundaries.insert(cap.name.clone(), cap.read_bytes());
        }
        let pool_bytes = pool.total_allocated_bytes();
        let peak_live_bytes = pool.peak_live_bytes();
        let dispatches = plan.dispatches;
        drop(plan);
        pool.clear();
        crate::metal::queue::defer_release_all(DeferredBuf(feat_buf));
        crate::metal::queue::defer_release_all(DeferredBuf(head_buf));
        Ok(RunOutput {
            head,
            boundaries,
            dispatches,
            elapsed_ms,
            pool_bytes,
            peak_live_bytes,
        })
    }

    pub fn bench(
        &mut self,
        width: u32,
        height: u32,
        precision: NrPrecision,
        warmup: usize,
        iters: usize,
    ) -> Result<BenchResult, String> {
        let geom = Geometry::from_valid(width, height)?;
        self.ks.check_precision(precision)?;
        let alloc_rows = geometry::align_rows(geom.full_rows()) as usize;
        let feat_buf = alloc_shared_buf(alloc_rows * 16 * 4, "nr_bench_in")?;
        let head_buf = alloc_shared_buf(alloc_rows * 4 * 4, "nr_bench_out")?;
        unsafe {
            std::ptr::write_bytes(feat_buf.0.contents().as_ptr() as *mut u8, 0, alloc_rows * 16 * 4);
        }
        let mut pool = ActivationPool::default();
        let plan = record_network(
            &self.model,
            &geom,
            precision,
            &mut pool,
            feat_buf.0.gpuAddress(),
            head_buf.0.gpuAddress(),
            false,
        )?;
        let n_iters = iters.max(1);
        let mut times = Vec::with_capacity(n_iters);
        for r in 0..(warmup + n_iters) {
            self.ring.reset();
            let slab_va = self.ring.upload(&plan.slab.bytes, 256)?;
            self.alloc.reset();
            self.cb.beginCommandBufferWithAllocator(&self.alloc);
            let enc = self
                .cb
                .computeCommandEncoder()
                .ok_or_else(|| "nr: computeCommandEncoder nil".to_string())?;
            enc.setArgumentTable(Some(&self.table));
            encode_plan(&enc, &self.table, self.ks, &pool, &plan, slab_va)?;
            enc.endEncoding();
            self.cb.endCommandBuffer();
            let t0 = Instant::now();
            let ticket = self.queue.submit(&[&self.cb]);
            self.queue.timeline.wait_cpu(ticket, u64::MAX);
            if r >= warmup {
                times.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
        }
        times.sort_by(f64::total_cmp);
        let min_ms = times[0];
        let median_ms = times[times.len() / 2];
        let mean_ms = times.iter().sum::<f64>() / times.len() as f64;
        // Base model buffer stays resident (FP16 adapters, priors, scales, and FP8 weights for
        // cross-precision reuse) alongside the lazily built INT8/MXINT8 bank.
        let weight_bytes = match precision {
            NrPrecision::Int8 => self.model.total_gpu_bytes + self.model.ensure_int8()?.total_gpu_bytes,
            NrPrecision::MxInt8 => self.model.total_gpu_bytes + self.model.ensure_mxint8()?.total_gpu_bytes,
            NrPrecision::Fast | NrPrecision::Exact => self.model.total_gpu_bytes,
        };
        let res = BenchResult {
            block_count: self.model.topology.block_count,
            precision,
            geometry: geom,
            dispatches: plan.dispatches,
            weight_bytes,
            pool_bytes: pool.total_allocated_bytes(),
            peak_live_bytes: pool.peak_live_bytes(),
            min_ms,
            median_ms,
            mean_ms,
        };
        drop(plan);
        pool.clear();
        crate::metal::queue::defer_release_all(DeferredBuf(feat_buf));
        crate::metal::queue::defer_release_all(DeferredBuf(head_buf));
        Ok(res)
    }

    pub fn compare_vs_exact(
        &mut self,
        geom: &Geometry,
        features: &[f32],
        precision: NrPrecision,
    ) -> Result<CompareReport, String> {
        let cand = self.run_features(geom, features, precision, false)?;
        let exact = self.run_features(geom, features, NrPrecision::Exact, false)?;
        Ok(summarize_head_diff(&cand.head, &exact.head, cand.elapsed_ms, exact.elapsed_ms))
    }

    pub fn verify_fixture(
        &mut self,
        fixture_dir: &Path,
        precision: NrPrecision,
        repeats: usize,
    ) -> Result<ParityReport, String> {
        let block_count = self.model.topology.block_count;
        let plan = plan_fixture(fixture_dir, block_count)?;
        let geom = Geometry::from_valid(plan.valid_width, plan.valid_height)?;
        if geom.full_width != plan.full_width || geom.full_height != plan.full_height {
            return Err(format!(
                "fixture fullDimensions {}x{} disagree with runtime {}x{}",
                plan.full_width, plan.full_height, geom.full_width, geom.full_height
            ));
        }
        let (features, input_f32_for_output) = if let Some((ref pp, pw, ph, ref cond)) = plan.proxy {
            let raw = std::fs::read(pp).map_err(|e| format!("read proxy: {e}"))?;
            let proxy_f32 = bytes_to_f32_vec(&raw);
            let feat = self.preprocess_proxy(&geom, &proxy_f32, pw, ph, cond)?;
            (feat, proxy_f32)
        } else {
            let raw = std::fs::read(plan.features.as_ref().unwrap())
                .map_err(|e| format!("read features: {e}"))?;
            let feat = bytes_to_f32_vec(&raw);
            (feat.clone(), feat)
        };

        let n_rep = repeats.max(1);
        let first = self.run_features(&geom, &features, precision, false)?;
        let mut min_ms = first.elapsed_ms;
        let mut repeatable = true;
        for _ in 1..n_rep {
            let next = self.run_features(&geom, &features, precision, false)?;
            min_ms = min_ms.min(next.elapsed_ms);
            if next.head.iter().zip(&first.head).any(|(a, b)| a.to_bits() != b.to_bits()) {
                repeatable = false;
            }
        }
        let mut failures = usize::from(!repeatable);
        let mut bit_exact = 0usize;
        let mut tolerated = 0usize;
        let mut lines = Vec::new();
        let mut inst_matches = true;

        if plan.check_boundaries {
            let inst = self.run_features(&geom, &features, precision, true)?;
            inst_matches = inst.head.iter().zip(&first.head).all(|(a, b)| a.to_bits() == b.to_bits());
            if !inst_matches {
                failures += 1;
                lines.push("instrumented vs production head: DIFFERENT".into());
            }
            for bref in &plan.boundaries {
                let expected = std::fs::read(&bref.path)
                    .map_err(|e| format!("read {}: {e}", bref.path.display()))?;
                match inst.boundaries.get(&bref.name) {
                    None => {
                        failures += 1;
                        lines.push(format!("{:<16} NOT CAPTURED", bref.name));
                    }
                    Some(actual) if actual.len() != expected.len() => {
                        failures += 1;
                        lines.push(format!(
                            "{:<16} SHAPE mismatch: got {}, expected {}",
                            bref.name,
                            actual.len(),
                            expected.len()
                        ));
                    }
                    Some(actual) => {
                        let t = compare_e4(actual, &expected);
                        match t.verdict() {
                            Verdict::BitExact => bit_exact += 1,
                            Verdict::WithinTolerance => tolerated += 1,
                            Verdict::SignedZeroOnly | Verdict::Mismatch => failures += 1,
                        }
                        lines.push(format!(
                            "{:<16} {}x{}x{} {}",
                            bref.name,
                            bref.width,
                            bref.height,
                            bref.channels,
                            t.describe()
                        ));
                    }
                }
            }
        }
        if let Some(ref hf) = plan.head_file {
            let raw = std::fs::read(hf).map_err(|e| format!("read head: {e}"))?;
            let exp = bytes_to_f32_vec(&raw);
            let t = compare_f32_bits(&first.head, &exp);
            match t.verdict() {
                Verdict::BitExact => bit_exact += 1,
                Verdict::WithinTolerance => tolerated += 1,
                Verdict::SignedZeroOnly | Verdict::Mismatch => failures += 1,
            }
            lines.push(format!("head vs reference: {}", t.describe()));
        }
        if let Some(ref of) = plan.output_file {
            let raw = std::fs::read(of).map_err(|e| format!("read output: {e}"))?;
            let t = compare_output(&plan, &first.head, &input_f32_for_output, &raw);
            match t.verdict() {
                Verdict::BitExact => bit_exact += 1,
                Verdict::WithinTolerance => tolerated += 1,
                Verdict::SignedZeroOnly | Verdict::Mismatch => failures += 1,
            }
            lines.push(format!("composed output: {}", t.describe()));
        }

        Ok(ParityReport {
            block_count,
            geometry: geom,
            dispatches: first.dispatches,
            min_ms,
            repeatable,
            instrumented_matches_production: inst_matches,
            nan_weights_replaced: self.model.nan_weights_replaced,
            bit_exact,
            tolerated,
            failures,
            lines,
        })
    }
}

#[cfg(test)]
mod tests;
