//! Universal opt-in motion-assisted Frame Generation (2x/3x/4x) on Metal 4.
//!
//! Disabled by default (`PORT_FRAME_GEN=off`). When enabled, synthesizes genuine
//! intermediate frame(s) between consecutive swapchain back buffers using the
//! game's own depth, motion vectors, reactive mask, and scene-cut `reset` signal
//! captured during temporal upscaling (`CommandList::upscale_temporal_with`).
//!
//! Two backends are supported via `PORT_FRAME_GEN_BACKEND` (`auto`, `compute`, `metalfx`):
//! - `compute`: GPU-compute bidirectional motion warp (`port_fg_*` in `framegen.metal`)
//!   supporting 2x, 3x, and 4x multipliers with quarter-resolution closest-depth
//!   forward projection, silhouette consistency refinement, bidirectional depth/bounds/
//!   color disocclusion, reactive ghost suppression, and static HUD/UI preservation.
//! - `metalfx`: Apple's native `MTL4FXFrameInterpolator` (strictly 2x midpoint).
//!   If `PORT_FRAME_GEN` requests 3x/4x with `backend=metalfx`, the multiplier is
//!   honestly capped to 2x with a warning (or `auto` picks `compute`).
//!
//! ## Honesty & Safety Guarantees
//! - Every generated frame is genuinely synthesized on the GPU and (for on-screen
//!   swapchains) presented to its own `CAMetalDrawable` before the real frame.
//!   Offscreen swapchains execute the real GPU passes on the swapchain's queue so
//!   their GPU cost is honestly included in `gpu_busy_ms` and frame wall time.
//! - No frame is generated on frame 1, after a swapchain resize, across a scene-cut
//!   `reset`, when no valid temporal motion guide arrived for that frame (e.g. 2D
//!   menus or loading screens), when guide output dimensions differ from the
//!   swapchain, or when a legacy sealed utility library lacks `port_fg_*` (never
//!   compiles MSL at runtime in a cache-only bundle).
//! - Rendered presents and generated frames are always tracked and reported
//!   separately via [`FrameGenStats`]; generated frames never inflate the D3D12
//!   rendered frame counter used by `frames.csv`, `PORT_INPUT_SCRIPT`, or
//!   `frame_breakdown.json`'s `window.fps`.

use super::clear::MtlComputePso;
use super::present_thread::{srgb_linear_twin, SendTex};
use super::resource::{MtlBuffer, MtlTexture};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSRange, NSString};
use objc2_metal::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

pub(super) const TG_SIZE: [u32; 3] = [16, 16, 1];
/// Maximum total displayed frames per rendered frame (4x = 3 generated + 1 real).
pub const MAX_MULTIPLIER: u32 = 4;
/// Maximum generated intermediate frames per rendered frame.
pub const MAX_GENERATED_PER_PRESENT: usize = (MAX_MULTIPLIER - 1) as usize;
const GUIDE_RING: usize = 3;
const PROJ_MAX_DIM: u32 = 1023;
const MAX_JITTER_CONTEXTS: usize = 16;

const CAPTURE_GUIDE_F: &str = "port_fg_capture_guide_f";
const CAPTURE_GUIDE_D: &str = "port_fg_capture_guide_d";
const CAPTURE_MFX_F: &str = "port_fg_capture_mfx_f";
const CAPTURE_MFX_D: &str = "port_fg_capture_mfx_d";
const HUD_MASK: &str = "port_fg_hud_mask";
const PROJECT: &str = "port_fg_project";
const INTERPOLATE: &str = "port_fg_interpolate";

pub(super) const GFLAG_DEPTH_REV: u32 = 1 << 0;
pub(super) const GFLAG_HAS_REACTIVE: u32 = 1 << 1;
pub(super) const GFLAG_OUT_RES_MV: u32 = 1 << 2;

const IFLAG_HAS_PREV_GUIDE: u32 = 1 << 0;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct FgGuideParams {
    pub render_size: [u32; 2],
    pub out_size: [u32; 2],
    pub guide_size: [u32; 2],
    pub depth_origin: [u32; 2],
    pub motion_origin: [u32; 2],
    pub reactive_origin: [u32; 2],
    pub mv_max: [u32; 2],
    pub inv_render_size: [f32; 2],
    pub inv_guide_size: [f32; 2],
    pub jitter: [f32; 2],
    pub mv_uv_scale: [f32; 2],
    pub mv_jitter_cancel: [f32; 2],
    pub flags: u32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<FgGuideParams>() == 104);

#[repr(C)]
#[derive(Clone, Copy)]
struct FgInterpParams {
    out_size: [u32; 2],
    guide_size: [u32; 2],
    proj_size: [u32; 2],
    inv_out_size: [f32; 2],
    inv_guide_size: [f32; 2],
    inv_proj_size: [f32; 2],
    t: f32,
    flags: u32,
}
const _: () = assert!(std::mem::size_of::<FgInterpParams>() == 56);

/// Configured frame-generation backend preference (`PORT_FRAME_GEN_BACKEND`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendMode {
    Auto,
    Compute,
    MetalFx,
}

/// Active resolved frame-generation backend.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveBackend {
    Off = 0,
    Compute = 1,
    MetalFx = 2,
}

impl ActiveBackend {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Compute => "compute",
            Self::MetalFx => "metalfx",
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Compute,
            2 => Self::MetalFx,
            _ => Self::Off,
        }
    }
}

/// Parse `PORT_FRAME_GEN` into a target multiplier in `1..=4` (`1` = disabled).
pub fn parse_multiplier_env(raw: Option<&str>) -> u32 {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("" | "0" | "off" | "false" | "no" | "1" | "1x") => 1,
        Some("on" | "true" | "yes" | "2" | "2x") => 2,
        Some("3" | "3x") => 3,
        Some("4" | "4x") => 4,
        Some(other) => {
            log::warn!(target: "d3d", "framegen: unrecognized PORT_FRAME_GEN={other:?}; expected off/2x/3x/4x");
            1
        }
    }
}

/// Parse `PORT_FRAME_GEN_BACKEND`.
pub fn parse_backend_env(raw: Option<&str>) -> BackendMode {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("compute" | "gpu" | "warp") => BackendMode::Compute,
        Some("metalfx" | "mfx" | "apple") => BackendMode::MetalFx,
        _ => BackendMode::Auto,
    }
}

/// Resolve `(effective_multiplier, active_backend)` from user preference and device/kernel support.
pub fn resolve_config(
    requested_mult: u32,
    mode: BackendMode,
    has_compute: bool,
    has_metalfx: bool,
    apple9_only: bool,
    compat: bool,
) -> (u32, ActiveBackend) {
    let mult = requested_mult.clamp(1, MAX_MULTIPLIER);
    if mult < 2 {
        return (1, ActiveBackend::Off);
    }
    match mode {
        BackendMode::Compute => {
            if has_compute {
                (mult, ActiveBackend::Compute)
            } else {
                (1, ActiveBackend::Off)
            }
        }
        BackendMode::MetalFx => {
            if has_metalfx {
                // `MTL4FXFrameInterpolator` synthesizes strictly one midpoint frame (2x).
                (2, ActiveBackend::MetalFx)
            } else if has_compute {
                (mult, ActiveBackend::Compute)
            } else {
                (1, ActiveBackend::Off)
            }
        }
        BackendMode::Auto => {
            if mult > 2 {
                if has_compute {
                    (mult, ActiveBackend::Compute)
                } else if has_metalfx {
                    (2, ActiveBackend::MetalFx)
                } else {
                    (1, ActiveBackend::Off)
                }
            } else if has_compute && (apple9_only && compat || !has_metalfx) {
                (2, ActiveBackend::Compute)
            } else if has_metalfx {
                (2, ActiveBackend::MetalFx)
            } else if has_compute {
                (2, ActiveBackend::Compute)
            } else {
                (1, ActiveBackend::Off)
            }
        }
    }
}

fn requested_multiplier() -> u32 {
    static MULT: OnceLock<u32> = OnceLock::new();
    *MULT.get_or_init(|| parse_multiplier_env(std::env::var("PORT_FRAME_GEN").ok().as_deref()))
}

fn backend_mode() -> BackendMode {
    static MODE: OnceLock<BackendMode> = OnceLock::new();
    *MODE.get_or_init(|| {
        parse_backend_env(std::env::var("PORT_FRAME_GEN_BACKEND").ok().as_deref())
    })
}

/// Diagnostic toggle (`PORT_FRAME_GEN_CAPTURE_TRIPLETS=1`, default off): when a
/// frame capture fires on a present that generated intermediate frame(s), also
/// queue sibling `*_prev.png` and `*_fg{k}.png` captures for visual inspection.
#[inline]
pub fn capture_triplets_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("PORT_FRAME_GEN_CAPTURE_TRIPLETS")
            .ok()
            .is_some_and(|v| super::parse_bool_knob(&v))
    })
}

/// Fast-path check: true when `PORT_FRAME_GEN` is configured to `2x`, `3x`, or `4x`.
#[inline(always)]
pub fn enabled() -> bool {
    requested_multiplier() >= 2
}

/// Configured target multiplier (`1` when disabled, `2..=4` when enabled).
#[inline(always)]
pub fn multiplier() -> u32 {
    requested_multiplier()
}

fn is_apple9_only() -> bool {
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| {
        cfg!(target_os = "macos")
            && super::device().is_some_and(|d| {
                d.dev.supportsFamily(MTLGPUFamily::Apple9)
                    && !d.dev.supportsFamily(MTLGPUFamily::Apple10)
            })
    })
}

fn want_mfx_capture() -> bool {
    let mult = requested_multiplier();
    if mult < 2 {
        return false;
    }
    match backend_mode() {
        BackendMode::Compute => false,
        BackendMode::MetalFx => super::metalfx::frame_interpolator_supported(),
        BackendMode::Auto => {
            if mult > 2 {
                return false;
            }
            let has_compute = kernels().ok().flatten().is_some();
            let has_mfx = super::metalfx::frame_interpolator_supported();
            matches!(
                resolve_config(
                    mult,
                    BackendMode::Auto,
                    has_compute,
                    has_mfx,
                    is_apple9_only(),
                    super::m41::auto_compat_enabled(),
                )
                .1,
                ActiveBackend::MetalFx
            )
        }
    }
}

/// Monotonic process-wide frame-generation counters (rendered and generated kept separate).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameGenStats {
    pub enabled: bool,
    pub target_multiplier: u32,
    pub backend: &'static str,
    pub rendered_presents: u64,
    pub generated_frames: u64,
    pub skipped_first: u64,
    pub skipped_reset: u64,
    pub skipped_no_guide: u64,
    pub skipped_size_mismatch: u64,
    pub skipped_no_slot: u64,
}

static STAT_BACKEND: AtomicU8 = AtomicU8::new(0);
static STAT_MULT: AtomicU8 = AtomicU8::new(1);
static STAT_RENDERED: AtomicU64 = AtomicU64::new(0);
static STAT_GENERATED: AtomicU64 = AtomicU64::new(0);
static STAT_SKIP_FIRST: AtomicU64 = AtomicU64::new(0);
static STAT_SKIP_RESET: AtomicU64 = AtomicU64::new(0);
static STAT_SKIP_NO_GUIDE: AtomicU64 = AtomicU64::new(0);
static STAT_SKIP_SIZE: AtomicU64 = AtomicU64::new(0);
static STAT_SKIP_SLOT: AtomicU64 = AtomicU64::new(0);
static LOGGED_INIT: AtomicBool = AtomicBool::new(false);
static LOGGED_MISSING_KERNELS: AtomicBool = AtomicBool::new(false);
static LOGGED_MFX_CAP: AtomicBool = AtomicBool::new(false);

/// Snapshot monotonic frame-generation counters.
pub fn stats() -> FrameGenStats {
    let on = enabled();
    let backend = ActiveBackend::from_u8(STAT_BACKEND.load(Ordering::Relaxed));
    let mult = if on {
        let m = STAT_MULT.load(Ordering::Relaxed) as u32;
        if m >= 2 { m } else { requested_multiplier() }
    } else {
        1
    };
    FrameGenStats {
        enabled: on,
        target_multiplier: mult,
        backend: if on && backend == ActiveBackend::Off {
            match backend_mode() {
                BackendMode::Compute => "compute",
                BackendMode::MetalFx => "metalfx",
                BackendMode::Auto => "auto",
            }
        } else {
            backend.label()
        },
        rendered_presents: STAT_RENDERED.load(Ordering::Relaxed),
        generated_frames: STAT_GENERATED.load(Ordering::Relaxed),
        skipped_first: STAT_SKIP_FIRST.load(Ordering::Relaxed),
        skipped_reset: STAT_SKIP_RESET.load(Ordering::Relaxed),
        skipped_no_guide: STAT_SKIP_NO_GUIDE.load(Ordering::Relaxed),
        skipped_size_mismatch: STAT_SKIP_SIZE.load(Ordering::Relaxed),
        skipped_no_slot: STAT_SKIP_SLOT.load(Ordering::Relaxed),
    }
}

pub(super) fn note_skipped_no_slot() {
    STAT_RENDERED.fetch_add(1, Ordering::Relaxed);
    STAT_SKIP_SLOT.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub(super) fn guide_dims(out_w: u32, out_h: u32) -> [u32; 2] {
    [out_w.div_ceil(2).max(1), out_h.div_ceil(2).max(1)]
}

#[inline]
pub(super) fn proj_dims(out_w: u32, out_h: u32) -> [u32; 2] {
    [
        out_w.div_ceil(4).clamp(1, PROJ_MAX_DIM),
        out_h.div_ceil(4).clamp(1, PROJ_MAX_DIM),
    ]
}

pub(super) struct FgKernels {
    pub capture_guide_f: Retained<MtlComputePso>,
    pub capture_guide_d: Retained<MtlComputePso>,
    pub capture_mfx_f: Retained<MtlComputePso>,
    pub capture_mfx_d: Retained<MtlComputePso>,
    pub hud_mask: Retained<MtlComputePso>,
    pub project: Retained<MtlComputePso>,
    pub interpolate: Retained<MtlComputePso>,
}

// SAFETY: Compiled Metal compute pipeline states are immutable and thread-safe.
unsafe impl Send for FgKernels {}
unsafe impl Sync for FgKernels {}

/// Load the seven `port_fg_*` compute pipelines from the shared utility library.
/// Returns `Ok(None)` when running against a legacy sealed utility library that
/// predates frame generation (never compiles MSL at runtime in cache-only mode).
pub(super) fn kernels() -> Result<Option<&'static FgKernels>, String> {
    static SLOT: OnceLock<Result<Option<FgKernels>, String>> = OnceLock::new();
    SLOT.get_or_init(|| {
        let lib = super::clear::utility_library()?;
        let names = lib.functionNames();
        let all = [
            CAPTURE_GUIDE_F,
            CAPTURE_GUIDE_D,
            CAPTURE_MFX_F,
            CAPTURE_MFX_D,
            HUD_MASK,
            PROJECT,
            INTERPOLATE,
        ];
        if dxil_metal::pso_cache::utility_library_path().is_some()
            && all.iter().any(|n| !names.containsObject(&NSString::from_str(n)))
        {
            if !LOGGED_MISSING_KERNELS.swap(true, Ordering::Relaxed) {
                log::warn!(
                    target: "d3d",
                    "framegen: bundled utility library lacks port_fg_* kernels; compute frame generation unavailable until utilities are rebuilt"
                );
            }
            return Ok(None);
        }
        let capture_guide_f =
            super::pipeline::compute_pipeline_from_function_tg(lib, CAPTURE_GUIDE_F, Some(TG_SIZE))?;
        let capture_guide_d =
            super::pipeline::compute_pipeline_from_function_tg(lib, CAPTURE_GUIDE_D, Some(TG_SIZE))?;
        let capture_mfx_f =
            super::pipeline::compute_pipeline_from_function_tg(lib, CAPTURE_MFX_F, Some(TG_SIZE))?;
        let capture_mfx_d =
            super::pipeline::compute_pipeline_from_function_tg(lib, CAPTURE_MFX_D, Some(TG_SIZE))?;
        let hud_mask =
            super::pipeline::compute_pipeline_from_function_tg(lib, HUD_MASK, Some(TG_SIZE))?;
        let project =
            super::pipeline::compute_pipeline_from_function_tg(lib, PROJECT, Some(TG_SIZE))?;
        let interpolate =
            super::pipeline::compute_pipeline_from_function_tg(lib, INTERPOLATE, Some(TG_SIZE))?;
        Ok(Some(FgKernels {
            capture_guide_f,
            capture_guide_d,
            capture_mfx_f,
            capture_mfx_d,
            hud_mask,
            project,
            interpolate,
        }))
    })
    .as_ref()
    .map(Option::as_ref)
    .map_err(Clone::clone)
}

/// Prewarm the bundled `port_fg_*` PSOs into the device archive when present.
pub(super) fn prewarm_kernels() -> Result<usize, String> {
    Ok(kernels()?.map_or(0, |_| 7))
}

struct DeferredTex(SendTex);
impl Drop for DeferredTex {
    fn drop(&mut self) {
        if let Some(d) = super::device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.0 .0));
        }
    }
}

struct SendBuf(Retained<MtlBuffer>);
unsafe impl Send for SendBuf {}
unsafe impl Sync for SendBuf {}

fn alloc_private_tex(
    w: u32,
    h: u32,
    fmt: MTLPixelFormat,
    usage: MTLTextureUsage,
    label: &str,
) -> Option<SendTex> {
    let d = super::device()?;
    let desc = MTLTextureDescriptor::new();
    unsafe {
        desc.setTextureType(MTLTextureType::Type2D);
        desc.setPixelFormat(fmt);
        desc.setWidth(w as usize);
        desc.setHeight(h as usize);
        desc.setMipmapLevelCount(1);
        desc.setArrayLength(1);
        desc.setSampleCount(1);
        desc.setStorageMode(MTLStorageMode::Private);
        desc.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
        desc.setUsage(usage);
    }
    let tex = d.dev.newTextureWithDescriptor(&desc)?;
    tex.setLabel(Some(&NSString::from_str(label)));
    d.add_resident(ProtocolObject::from_ref(&*tex));
    Some(SendTex(tex))
}

fn alloc_buf(len: usize, opts: MTLResourceOptions, label: &str) -> Option<SendBuf> {
    let d = super::device()?;
    let buf = d.dev.newBufferWithLength_options(len.max(256), opts)?;
    buf.setLabel(Some(&NSString::from_str(label)));
    d.add_resident(ProtocolObject::from_ref(&*buf));
    Some(SendBuf(buf))
}

struct MfxGuideSlot {
    motion: SendTex,
    depth: SendTex,
}

struct GuideSlot {
    guide: SendTex,
    mfx: Option<MfxGuideSlot>,
}

struct GuideRing {
    out_size: [u32; 2],
    guide_size: [u32; 2],
    slots: [GuideSlot; GUIDE_RING],
}

impl GuideRing {
    fn retire(self) {
        for s in self.slots {
            super::queue::defer_release_all(DeferredTex(s.guide));
            if let Some(m) = s.mfx {
                super::queue::defer_release_all(DeferredTex(m.motion));
                super::queue::defer_release_all(DeferredTex(m.depth));
            }
        }
    }
}

struct GuideHub {
    ring: Option<GuideRing>,
    write_idx: usize,
    prev_idx: Option<usize>,
    prev_out_size: [u32; 2],
    seq: u64,
    consumed_seq: u64,
    pending_reset: bool,
    pending_depth_rev: bool,
    pending_out_size: [u32; 2],
    pending_has_mfx: bool,
    pending_camera_near: Option<f32>,
    pending_camera_far: Option<f32>,
    pending_camera_fov_deg: Option<f32>,
    jitter_by_ctx: HashMap<u64, ([u32; 2], [f32; 2])>,
}

impl GuideHub {
    fn new() -> Self {
        Self {
            ring: None,
            write_idx: 0,
            prev_idx: None,
            prev_out_size: [0, 0],
            seq: 0,
            consumed_seq: 0,
            pending_reset: false,
            pending_depth_rev: false,
            pending_out_size: [0, 0],
            pending_has_mfx: false,
            pending_camera_near: None,
            pending_camera_far: None,
            pending_camera_fov_deg: None,
            jitter_by_ctx: HashMap::new(),
        }
    }
}

fn guide_hub() -> &'static Mutex<GuideHub> {
    static HUB: OnceLock<Mutex<GuideHub>> = OnceLock::new();
    HUB.get_or_init(|| Mutex::new(GuideHub::new()))
}

/// Target textures and uniform parameters prepared for a single
/// `CommandList::upscale_temporal_with` motion-guide capture pass.
pub(super) struct GuideCaptureStep {
    pub guide: Retained<MtlTexture>,
    pub mfx: Option<(Retained<MtlTexture>, Retained<MtlTexture>)>,
    pub params: FgGuideParams,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_guide_capture(
    context_id: u64,
    render_size: [u32; 2],
    out_size: [u32; 2],
    depth_origin: [u32; 2],
    motion_origin: [u32; 2],
    reactive_origin: [u32; 2],
    mv_max: [u32; 2],
    jitter_offset: [f32; 2],
    motion_vector_scale: [f32; 2],
    reset: bool,
    depth_reversed: bool,
    has_reactive: bool,
    out_res_mv: bool,
    jittered_mv: bool,
    camera_near: Option<f32>,
    camera_far: Option<f32>,
    camera_fov_deg: Option<f32>,
) -> Option<GuideCaptureStep> {
    if !enabled() || render_size[0] == 0 || render_size[1] == 0 || out_size[0] < 4 || out_size[1] < 4
    {
        return None;
    }
    let need_mfx = want_mfx_capture();
    let gsz = guide_dims(out_size[0], out_size[1]);
    let mut retired: Option<GuideRing> = None;

    let step = {
        let mut hub = guide_hub().lock().unwrap();
        let need_alloc = match &hub.ring {
            Some(r) => {
                r.out_size != out_size || (need_mfx && r.slots.iter().any(|s| s.mfx.is_none()))
            }
            None => true,
        };
        if need_alloc {
            retired = hub.ring.take();
            hub.prev_idx = None;
            hub.write_idx = 0;
            hub.pending_has_mfx = false;
            drop(hub);

            let rw_usage = MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite;
            let mut built = Vec::with_capacity(GUIDE_RING);
            for _ in 0..GUIDE_RING {
                let guide = alloc_private_tex(
                    gsz[0],
                    gsz[1],
                    MTLPixelFormat::RGBA16Float,
                    rw_usage,
                    "port_fg_guide",
                )?;
                let mfx = if need_mfx {
                    let motion = alloc_private_tex(
                        out_size[0],
                        out_size[1],
                        MTLPixelFormat::RG16Float,
                        rw_usage,
                        "port_fg_mfx_mv",
                    )?;
                    let depth = alloc_private_tex(
                        out_size[0],
                        out_size[1],
                        MTLPixelFormat::R32Float,
                        rw_usage,
                        "port_fg_mfx_depth",
                    )?;
                    Some(MfxGuideSlot { motion, depth })
                } else {
                    None
                };
                built.push(GuideSlot { guide, mfx });
            }
            let slots: [GuideSlot; GUIDE_RING] = built.try_into().ok()?;
            let new_ring = GuideRing {
                out_size,
                guide_size: gsz,
                slots,
            };
            hub = guide_hub().lock().unwrap();
            hub.ring = Some(new_ring);
        }

        if hub.jitter_by_ctx.len() >= MAX_JITTER_CONTEXTS
            && !hub.jitter_by_ctx.contains_key(&context_id)
        {
            hub.jitter_by_ctx.clear();
        }
        let jitter = [
            if jitter_offset[0].is_finite() { jitter_offset[0] } else { 0.0 },
            if jitter_offset[1].is_finite() { jitter_offset[1] } else { 0.0 },
        ];
        let prev_j = hub.jitter_by_ctx.insert(context_id, (render_size, jitter));
        let mv_ref = if out_res_mv { out_size } else { render_size };
        let mv_uv_scale = [
            if motion_vector_scale[0].is_finite() {
                motion_vector_scale[0] / mv_ref[0].max(1) as f32
            } else {
                0.0
            },
            if motion_vector_scale[1].is_finite() {
                motion_vector_scale[1] / mv_ref[1].max(1) as f32
            } else {
                0.0
            },
        ];
        let mv_jitter_cancel = match prev_j {
            Some((prev_rs, pj)) if jittered_mv && !reset && prev_rs == render_size => [
                (pj[0] - jitter[0]) / render_size[0].max(1) as f32,
                (pj[1] - jitter[1]) / render_size[1].max(1) as f32,
            ],
            _ => [0.0, 0.0],
        };

        let widx = hub.write_idx;
        let slot = &hub.ring.as_ref().unwrap().slots[widx];
        let guide = slot.guide.0.clone();
        let mfx = slot
            .mfx
            .as_ref()
            .filter(|_| need_mfx)
            .map(|m| (m.motion.0.clone(), m.depth.0.clone()));
        hub.seq = hub.seq.wrapping_add(1);
        hub.pending_reset = reset;
        hub.pending_depth_rev = depth_reversed;
        hub.pending_out_size = out_size;
        hub.pending_has_mfx = mfx.is_some();
        hub.pending_camera_near = camera_near;
        hub.pending_camera_far = camera_far;
        hub.pending_camera_fov_deg = camera_fov_deg;

        let mut flags = 0u32;
        if depth_reversed {
            flags |= GFLAG_DEPTH_REV;
        }
        if has_reactive {
            flags |= GFLAG_HAS_REACTIVE;
        }
        if out_res_mv {
            flags |= GFLAG_OUT_RES_MV;
        }
        GuideCaptureStep {
            guide,
            mfx,
            params: FgGuideParams {
                render_size,
                out_size,
                guide_size: gsz,
                depth_origin,
                motion_origin,
                reactive_origin,
                mv_max,
                inv_render_size: [1.0 / render_size[0] as f32, 1.0 / render_size[1] as f32],
                inv_guide_size: [1.0 / gsz[0] as f32, 1.0 / gsz[1] as f32],
                jitter,
                mv_uv_scale,
                mv_jitter_cancel,
                flags,
                _pad: 0,
            },
        }
    };

    if let Some(old) = retired {
        old.retire();
    }
    Some(step)
}

struct ReadyGuide {
    cur: Retained<MtlTexture>,
    prev: Option<Retained<MtlTexture>>,
    guide_size: [u32; 2],
    mfx_cur: Option<(Retained<MtlTexture>, Retained<MtlTexture>)>,
    depth_reversed: bool,
    camera_near: Option<f32>,
    camera_far: Option<f32>,
    camera_fov_deg: Option<f32>,
}

enum GuideConsume {
    Ready(ReadyGuide),
    Reset,
    NoGuide,
    SizeMismatch,
}

fn take_guide_for_present(out_w: u32, out_h: u32) -> GuideConsume {
    let mut hub = guide_hub().lock().unwrap();
    if hub.seq == hub.consumed_seq {
        hub.prev_idx = None;
        return GuideConsume::NoGuide;
    }
    hub.consumed_seq = hub.seq;
    let Some(ring) = hub.ring.as_ref() else {
        hub.prev_idx = None;
        return GuideConsume::NoGuide;
    };
    if hub.pending_out_size != [out_w, out_h] || ring.out_size != [out_w, out_h] {
        hub.prev_idx = None;
        return GuideConsume::SizeMismatch;
    }
    let widx = hub.write_idx;
    let cur = ring.slots[widx].guide.0.clone();
    let gsz = ring.guide_size;
    let mfx_cur = if hub.pending_has_mfx {
        ring.slots[widx]
            .mfx
            .as_ref()
            .map(|m| (m.motion.0.clone(), m.depth.0.clone()))
    } else {
        None
    };
    let prev = hub
        .prev_idx
        .filter(|_| hub.prev_out_size == [out_w, out_h])
        .map(|pi| ring.slots[pi].guide.0.clone());
    let reset = hub.pending_reset;
    let depth_reversed = hub.pending_depth_rev;
    let camera_near = hub.pending_camera_near;
    let camera_far = hub.pending_camera_far;
    let camera_fov_deg = hub.pending_camera_fov_deg;

    hub.prev_idx = Some(widx);
    hub.prev_out_size = [out_w, out_h];
    hub.write_idx = (widx + 1) % GUIDE_RING;
    if reset {
        return GuideConsume::Reset;
    }
    GuideConsume::Ready(ReadyGuide {
        cur,
        prev,
        guide_size: gsz,
        mfx_cur,
        depth_reversed,
        camera_near,
        camera_far,
        camera_fov_deg,
    })
}

/// Reset pending guide state (used by swapchain resize and unit tests).
pub(super) fn reset_guides() {
    let mut hub = guide_hub().lock().unwrap();
    hub.prev_idx = None;
    hub.consumed_seq = hub.seq;
}

struct HistoryTex {
    tex: SendTex,
    linear_view: Option<SendTex>,
}

impl HistoryTex {
    fn sample_tex(&self) -> &MtlTexture {
        self.linear_view
            .as_ref()
            .map_or(&*self.tex.0, |v| &*v.0)
    }
}

struct ArgTable(Retained<ProtocolObject<dyn MTL4ArgumentTable>>);
unsafe impl Send for ArgTable {}
unsafe impl Sync for ArgTable {}

/// Per-swapchain GPU resources and state for opt-in frame generation.
pub(crate) struct SwapchainFrameGen {
    width: u32,
    height: u32,
    storage_fmt: MTLPixelFormat,
    proj_size: [u32; 2],
    mult: u32,
    backend: ActiveBackend,
    history: [HistoryTex; 2],
    cur_hist: usize,
    has_prev: bool,
    mfx_initialized: bool,
    last_present_t: Option<std::time::Instant>,
    /// `out_rings[out_slot][k]` holds generated frame `k` (`k in 0..mult-1`).
    out_rings: Vec<Vec<SendTex>>,
    hud_mask: SendTex,
    proj: SendBuf,
    params_buf: SendBuf,
    arg_table: ArgTable,
    mfx_context_id: u64,
}

static NEXT_CTX_ID: AtomicU64 = AtomicU64::new(1);

/// Result of encoding frame generation for one rendered `Present`.
pub(crate) struct EncodedFrameGen {
    pub generated: u32,
    pub outputs: [Option<SendTex>; MAX_GENERATED_PER_PRESENT],
    pub prev_tex: Option<SendTex>,
}

impl SwapchainFrameGen {
    /// Allocate frame-generation resources for a `w × h` swapchain of `backbuf_fmt`
    /// with `out_slots` independent output rings (e.g. `present_thread::SLOTS` for
    /// async on-screen presents, `1` for offscreen/sync).
    pub(crate) fn new(
        w: u32,
        h: u32,
        backbuf_fmt: MTLPixelFormat,
        out_slots: usize,
    ) -> Result<Option<Self>, String> {
        let req_mult = requested_multiplier();
        if req_mult < 2 || w == 0 || h == 0 {
            return Ok(None);
        }
        Self::new_with_config(w, h, backbuf_fmt, out_slots, req_mult, backend_mode())
    }

    pub(crate) fn new_with_config(
        w: u32,
        h: u32,
        backbuf_fmt: MTLPixelFormat,
        out_slots: usize,
        req_mult: u32,
        mode: BackendMode,
    ) -> Result<Option<Self>, String> {
        if req_mult < 2 || w == 0 || h == 0 {
            return Ok(None);
        }
        let d = super::device().ok_or("framegen: no Metal device")?;
        let storage_fmt = srgb_linear_twin(backbuf_fmt).unwrap_or(backbuf_fmt);
        if !super::taau::is_writable_color_format(storage_fmt) {
            log::warn!(
                target: "d3d",
                "framegen: unsupported swapchain format {backbuf_fmt:?}; disabling"
            );
            return Ok(None);
        }
        let has_compute = kernels()?.is_some();
        let has_mfx = super::metalfx::frame_interpolator_supported();
        let (mult, backend) = resolve_config(
            req_mult,
            mode,
            has_compute,
            has_mfx,
            is_apple9_only(),
            super::m41::auto_compat_enabled(),
        );
        if backend == ActiveBackend::Off || mult < 2 {
            log::warn!(
                target: "d3d",
                "framegen: requested {req_mult}x (backend={mode:?}) but neither compute kernels nor MetalFX frame interpolator are available"
            );
            return Ok(None);
        }
        if mode == BackendMode::MetalFx && req_mult > 2 && backend == ActiveBackend::MetalFx {
            if !LOGGED_MFX_CAP.swap(true, Ordering::Relaxed) {
                log::warn!(
                    target: "d3d",
                    "framegen: MTL4FXFrameInterpolator only supports 2x midpoint interpolation; capping requested {req_mult}x to 2x"
                );
            }
        }
        let linear_twin = srgb_linear_twin(backbuf_fmt);
        let hist_usage = if linear_twin.is_some() {
            MTLTextureUsage::ShaderRead | MTLTextureUsage::PixelFormatView
        } else {
            MTLTextureUsage::ShaderRead
        };
        let make_hist = || -> Option<HistoryTex> {
            let tex = alloc_private_tex(w, h, backbuf_fmt, hist_usage, "port_fg_history")?;
            let linear_view = linear_twin
                .and_then(|lf| tex.0.newTextureViewWithPixelFormat(lf))
                .map(|v| {
                    d.add_resident(ProtocolObject::from_ref(&*v));
                    SendTex(v)
                });
            Some(HistoryTex { tex, linear_view })
        };
        let h0 = make_hist().ok_or("framegen: history texture 0")?;
        let h1 = make_hist().ok_or("framegen: history texture 1")?;

        let slots = out_slots.max(1);
        let per_slot = (mult - 1) as usize;
        let out_usage = MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite;
        let fg_out_usage = if backend == ActiveBackend::MetalFx {
            // `MTL4FXFrameInterpolator` writes `outputTexture` via a render pass.
            out_usage | MTLTextureUsage::RenderTarget
        } else {
            out_usage
        };
        let mut out_rings = Vec::with_capacity(slots);
        for _ in 0..slots {
            let mut ring = Vec::with_capacity(per_slot);
            for _ in 0..per_slot {
                ring.push(
                    alloc_private_tex(w, h, storage_fmt, fg_out_usage, "port_fg_output")
                        .ok_or("framegen: output texture")?,
                );
            }
            out_rings.push(ring);
        }

        let hud_mask = alloc_private_tex(w, h, MTLPixelFormat::R8Unorm, out_usage, "port_fg_hud")
            .ok_or("framegen: hud mask texture")?;

        let proj_size = proj_dims(w, h);
        let proj_bytes = (proj_size[0] as usize) * (proj_size[1] as usize) * 4;
        let proj = alloc_buf(
            proj_bytes,
            MTLResourceOptions::StorageModePrivate | MTLResourceOptions::HazardTrackingModeUntracked,
            "port_fg_proj",
        )
        .ok_or("framegen: proj buffer")?;
        // 8 ring slots * 4 uniform slices * 256-byte stride = 8 KiB.
        let params_buf = alloc_buf(
            8 * 4 * 256,
            MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked,
            "port_fg_params",
        )
        .ok_or("framegen: params buffer")?;

        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setMaxTextureBindCount(6);
        atd.setMaxBufferBindCount(2);
        let arg_table = d
            .dev
            .newArgumentTableWithDescriptor_error(&atd)
            .map_err(|e| format!("framegen: argument table: {e}"))?;

        d.commit_residency();

        STAT_BACKEND.store(backend as u8, Ordering::Relaxed);
        STAT_MULT.store(mult as u8, Ordering::Relaxed);
        if !LOGGED_INIT.swap(true, Ordering::Relaxed) {
            log::info!(
                target: "d3d",
                "framegen: enabled {mult}x (backend={}, {}x{}, fmt={backbuf_fmt:?}, proj={}x{}, rendered and displayed FPS are tracked separately)",
                backend.label(),
                w,
                h,
                proj_size[0],
                proj_size[1],
            );
        }
        reset_guides();
        Ok(Some(Self {
            width: w,
            height: h,
            storage_fmt,
            proj_size,
            mult,
            backend,
            history: [h0, h1],
            cur_hist: 0,
            has_prev: false,
            mfx_initialized: false,
            last_present_t: None,
            out_rings,
            hud_mask,
            proj,
            params_buf,
            arg_table: ArgTable(arg_table),
            mfx_context_id: NEXT_CTX_ID.fetch_add(1, Ordering::Relaxed),
        }))
    }

    /// Encode frame generation for one rendered `Present` into `cb` (no encoder may
    /// be open on `cb`; this method ends every encoder it creates).
    ///
    /// Always copies `src` into the ping-pong `history` buffer so the next frame
    /// has a valid `F0`, even when interpolation is skipped on frame 1 / reset / no-guide.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_present(
        &mut self,
        cb: &ProtocolObject<dyn MTL4CommandBuffer>,
        ring_slot: usize,
        out_slot: usize,
        src: &MtlTexture,
        src_linear: Option<&MtlTexture>,
        after_stages: MTLStages,
    ) -> Result<EncodedFrameGen, String> {
        let now = std::time::Instant::now();
        let dt_secs = self
            .last_present_t
            .replace(now)
            .map_or(1.0 / 60.0, |prev| now.duration_since(prev).as_secs_f32())
            .clamp(0.001, 0.25);

        STAT_RENDERED.fetch_add(1, Ordering::Relaxed);
        let consume = take_guide_for_present(self.width, self.height);

        let cur_idx = self.cur_hist;
        let prev_idx = cur_idx ^ 1;
        let mut outputs: [Option<SendTex>; MAX_GENERATED_PER_PRESENT] = [None, None, None];

        if !self.has_prev {
            STAT_SKIP_FIRST.fetch_add(1, Ordering::Relaxed);
            self.encode_history_copy(cb, src, cur_idx, after_stages)?;
            self.cur_hist = prev_idx;
            self.has_prev = true;
            self.mfx_initialized = false;
            return Ok(EncodedFrameGen {
                generated: 0,
                outputs,
                prev_tex: None,
            });
        }

        let ready = match consume {
            GuideConsume::Ready(r) => r,
            GuideConsume::Reset => {
                STAT_SKIP_RESET.fetch_add(1, Ordering::Relaxed);
                self.encode_history_copy(cb, src, cur_idx, after_stages)?;
                self.cur_hist = prev_idx;
                self.mfx_initialized = false;
                return Ok(EncodedFrameGen {
                    generated: 0,
                    outputs,
                    prev_tex: None,
                });
            }
            GuideConsume::NoGuide => {
                STAT_SKIP_NO_GUIDE.fetch_add(1, Ordering::Relaxed);
                self.encode_history_copy(cb, src, cur_idx, after_stages)?;
                self.cur_hist = prev_idx;
                self.mfx_initialized = false;
                return Ok(EncodedFrameGen {
                    generated: 0,
                    outputs,
                    prev_tex: None,
                });
            }
            GuideConsume::SizeMismatch => {
                STAT_SKIP_SIZE.fetch_add(1, Ordering::Relaxed);
                self.encode_history_copy(cb, src, cur_idx, after_stages)?;
                self.cur_hist = prev_idx;
                self.mfx_initialized = false;
                return Ok(EncodedFrameGen {
                    generated: 0,
                    outputs,
                    prev_tex: None,
                });
            }
        };

        let slot = out_slot % self.out_rings.len();
        let src_sample = src_linear.unwrap_or(src);
        let prev_sample = self.history[prev_idx].sample_tex();
        let prev_tex_ret = self.history[prev_idx].tex.0.clone();

        if self.backend == ActiveBackend::MetalFx && self.mult == 2 {
            if let Some((ref mfx_mv, ref mfx_depth)) = ready.mfx_cur {
                let out_tex = &self.out_rings[slot][0].0;
                // Ensure `src`, `mfx_mv`, `mfx_depth`, and any prior MetalFX pass are
                // visible before `MTL4FXFrameInterpolator` (compute + render passes).
                let e = cb
                    .computeCommandEncoder()
                    .ok_or("framegen: mfx barrier encoder")?;
                e.barrierAfterQueueStages_beforeStages_visibilityOptions(
                    after_stages | MTLStages::Dispatch | MTLStages::Fragment | MTLStages::Blit,
                    MTLStages::All,
                    MTL4VisibilityOptions::Device,
                );
                e.endEncoding();
                let ok = super::metalfx::encode_frame_interpolator(
                    cb,
                    self.mfx_context_id,
                    self.width,
                    self.height,
                    self.storage_fmt,
                    src_sample,
                    prev_sample,
                    mfx_depth,
                    mfx_mv,
                    out_tex,
                    ready.depth_reversed,
                    !self.mfx_initialized,
                    dt_secs,
                    ready.camera_near,
                    ready.camera_far,
                    ready.camera_fov_deg,
                );
                if ok {
                    self.mfx_initialized = true;
                    // `MTL4FXFrameInterpolator` uses both compute and fragment passes.
                    self.encode_history_copy(
                        cb,
                        src,
                        cur_idx,
                        MTLStages::Dispatch | MTLStages::Fragment | MTLStages::Blit,
                    )?;
                    outputs[0] = Some(SendTex(out_tex.clone()));
                    self.cur_hist = prev_idx;
                    STAT_GENERATED.fetch_add(1, Ordering::Relaxed);
                    return Ok(EncodedFrameGen {
                        generated: 1,
                        outputs,
                        prev_tex: Some(SendTex(prev_tex_ret)),
                    });
                }
                // Fall back to compute kernels if MetalFX rejected this format pair.
                if kernels()?.is_some() {
                    log::warn!(
                        target: "d3d",
                        "framegen: MTL4FXFrameInterpolator declined {}x{} ({:?}); falling back to compute",
                        self.width,
                        self.height,
                        self.storage_fmt,
                    );
                    self.backend = ActiveBackend::Compute;
                    STAT_BACKEND.store(ActiveBackend::Compute as u8, Ordering::Relaxed);
                } else {
                    self.encode_history_copy(cb, src, cur_idx, after_stages)?;
                    self.cur_hist = prev_idx;
                    return Ok(EncodedFrameGen {
                        generated: 0,
                        outputs,
                        prev_tex: None,
                    });
                }
            }
        }

        let Some(ks) = kernels()? else {
            self.encode_history_copy(cb, src, cur_idx, after_stages)?;
            self.cur_hist = prev_idx;
            return Ok(EncodedFrameGen {
                generated: 0,
                outputs,
                prev_tex: None,
            });
        };

        let gen_count = (self.mult - 1) as usize;
        let proj_bytes = (self.proj_size[0] as usize) * (self.proj_size[1] as usize) * 4;
        let has_prev_g = ready.prev.is_some();
        let guide_prev_tex: &MtlTexture = ready.prev.as_deref().unwrap_or(&ready.cur);
        let base_param_off = (ring_slot & 7) * 4 * 256;
        let params_cpu = self.params_buf.0.contents().as_ptr() as *mut u8;
        let params_gpu = self.params_buf.0.gpuAddress();
        let proj_gpu = self.proj.0.gpuAddress();

        let proj_grid = MTLSize {
            width: (self.proj_size[0] as usize).div_ceil(TG_SIZE[0] as usize),
            height: (self.proj_size[1] as usize).div_ceil(TG_SIZE[1] as usize),
            depth: 1,
        };
        let out_grid = MTLSize {
            width: (self.width as usize).div_ceil(TG_SIZE[0] as usize),
            height: (self.height as usize).div_ceil(TG_SIZE[1] as usize),
            depth: 1,
        };
        let tg = MTLSize {
            width: TG_SIZE[0] as usize,
            height: TG_SIZE[1] as usize,
            depth: 1,
        };

        let e = cb
            .computeCommandEncoder()
            .ok_or("framegen: compute encoder")?;
        e.barrierAfterQueueStages_beforeStages_visibilityOptions(
            after_stages | MTLStages::Dispatch | MTLStages::Blit,
            MTLStages::Blit | MTLStages::Dispatch,
            MTL4VisibilityOptions::Device,
        );
        // Copy current back buffer into the writable history slot so F0 is ready
        // on the next frame (prev_idx stays untouched for all interpolation reads).
        copy_full_2d(&e, src, &self.history[cur_idx].tex.0);

        let t = &self.arg_table.0;
        let write_params = |off: usize, frac: f32| {
            let ip = FgInterpParams {
                out_size: [self.width, self.height],
                guide_size: ready.guide_size,
                proj_size: self.proj_size,
                inv_out_size: [1.0 / self.width as f32, 1.0 / self.height as f32],
                inv_guide_size: [
                    1.0 / ready.guide_size[0] as f32,
                    1.0 / ready.guide_size[1] as f32,
                ],
                inv_proj_size: [
                    1.0 / self.proj_size[0] as f32,
                    1.0 / self.proj_size[1] as f32,
                ],
                t: frac,
                flags: if has_prev_g { IFLAG_HAS_PREV_GUIDE } else { 0 },
            };
            unsafe {
                std::ptr::copy_nonoverlapping(
                    crate::metal::clear::bytes_of(&ip).as_ptr(),
                    params_cpu.add(off),
                    std::mem::size_of::<FgInterpParams>(),
                );
            }
        };
        write_params(base_param_off, 1.0 / self.mult as f32);
        // Build the static HUD/UI mask once per rendered frame (shared across all
        // intermediate outputs `k`); `port_fg_project`'s Dispatch->Dispatch barrier
        // ensures `hud_mask` is visible before `port_fg_interpolate` runs.
        unsafe {
            t.setAddress_atIndex(params_gpu + base_param_off as u64, 0);
            t.setTexture_atIndex(prev_sample.gpuResourceID(), 0);
            t.setTexture_atIndex(src_sample.gpuResourceID(), 1);
            t.setTexture_atIndex(ready.cur.gpuResourceID(), 2);
            t.setTexture_atIndex(self.hud_mask.0.gpuResourceID(), 3);
        }
        e.setArgumentTable(Some(t));
        e.setComputePipelineState(&ks.hud_mask);
        e.dispatchThreadgroups_threadsPerThreadgroup(out_grid, tg);

        for k in 0..gen_count {
            let off = base_param_off + k * 256;
            if k > 0 {
                write_params(off, (k + 1) as f32 / self.mult as f32);
            }
            if k > 0 {
                e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                    MTLStages::Dispatch,
                    MTLStages::Blit,
                    MTL4VisibilityOptions::Device,
                );
            }
            unsafe {
                e.fillBuffer_range_value(
                    &self.proj.0,
                    NSRange {
                        location: 0,
                        length: proj_bytes,
                    },
                    0,
                );
            }
            e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                MTLStages::Blit,
                MTLStages::Dispatch,
                MTL4VisibilityOptions::Device,
            );
            unsafe {
                t.setAddress_atIndex(params_gpu + off as u64, 0);
                t.setAddress_atIndex(proj_gpu, 1);
                t.setTexture_atIndex(ready.cur.gpuResourceID(), 0);
            }
            e.setArgumentTable(Some(t));
            e.setComputePipelineState(&ks.project);
            e.dispatchThreadgroups_threadsPerThreadgroup(proj_grid, tg);
            e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                MTLStages::Dispatch,
                MTLStages::Dispatch,
                MTL4VisibilityOptions::Device,
            );
            let out_tex = &self.out_rings[slot][k].0;
            unsafe {
                t.setTexture_atIndex(prev_sample.gpuResourceID(), 0);
                t.setTexture_atIndex(src_sample.gpuResourceID(), 1);
                t.setTexture_atIndex(guide_prev_tex.gpuResourceID(), 2);
                t.setTexture_atIndex(ready.cur.gpuResourceID(), 3);
                t.setTexture_atIndex(out_tex.gpuResourceID(), 4);
                t.setTexture_atIndex(self.hud_mask.0.gpuResourceID(), 5);
            }
            e.setArgumentTable(Some(t));
            e.setComputePipelineState(&ks.interpolate);
            e.dispatchThreadgroups_threadsPerThreadgroup(out_grid, tg);
            outputs[k] = Some(SendTex(out_tex.clone()));
        }
        e.endEncoding();

        self.cur_hist = prev_idx;
        STAT_GENERATED.fetch_add(gen_count as u64, Ordering::Relaxed);
        Ok(EncodedFrameGen {
            generated: gen_count as u32,
            outputs,
            prev_tex: Some(SendTex(prev_tex_ret)),
        })
    }

    fn encode_history_copy(
        &self,
        cb: &ProtocolObject<dyn MTL4CommandBuffer>,
        src: &MtlTexture,
        cur_idx: usize,
        after_stages: MTLStages,
    ) -> Result<(), String> {
        let e = cb
            .computeCommandEncoder()
            .ok_or("framegen: history copy encoder")?;
        e.barrierAfterQueueStages_beforeStages_visibilityOptions(
            after_stages,
            MTLStages::Blit,
            MTL4VisibilityOptions::Device,
        );
        copy_full_2d(&e, src, &self.history[cur_idx].tex.0);
        e.endEncoding();
        Ok(())
    }
}

impl Drop for SwapchainFrameGen {
    fn drop(&mut self) {
        super::metalfx::evict_frame_interpolator(self.mfx_context_id);
        for ring in self.out_rings.drain(..) {
            for tex in ring {
                super::queue::defer_release_all(DeferredTex(tex));
            }
        }
        if let Some(d) = super::device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.hud_mask.0));
            d.remove_resident(ProtocolObject::from_ref(&*self.proj.0));
            d.remove_resident(ProtocolObject::from_ref(&*self.params_buf.0));
            for h in &self.history {
                d.remove_resident(ProtocolObject::from_ref(&*h.tex.0));
                if let Some(v) = &h.linear_view {
                    d.remove_resident(ProtocolObject::from_ref(&*v.0));
                }
            }
        }
    }
}

#[inline]
fn copy_full_2d(
    e: &ProtocolObject<dyn MTL4ComputeCommandEncoder>,
    src: &MtlTexture,
    dst: &MtlTexture,
) {
    let w = src.width().min(dst.width());
    let h = src.height().min(dst.height());
    if w == 0 || h == 0 {
        return;
    }
    unsafe {
        e.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
            src,
            0,
            0,
            MTLOrigin { x: 0, y: 0, z: 0 },
            MTLSize { width: w, height: h, depth: 1 },
            dst,
            0,
            0,
            MTLOrigin { x: 0, y: 0, z: 0 },
        );
    }
}

/// Derive a sibling diagnostic capture path (e.g. `foo/start.png` + `_fg0` -> `foo/start_fg0.png`).
pub(crate) fn sibling_capture_path(base: &str, suffix: &str) -> String {
    if let Some(stem) = base.strip_suffix(".png") {
        format!("{stem}{suffix}.png")
    } else {
        format!("{base}{suffix}.png")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::{
        cmdlist::CommandAllocator,
        queue::{ListType, Queue},
    };

    #[test]
    fn parses_env_knobs_and_resolves_backends() {
        assert_eq!(parse_multiplier_env(None), 1);
        assert_eq!(parse_multiplier_env(Some("")), 1);
        assert_eq!(parse_multiplier_env(Some("off")), 1);
        assert_eq!(parse_multiplier_env(Some("0")), 1);
        assert_eq!(parse_multiplier_env(Some("1x")), 1);
        assert_eq!(parse_multiplier_env(Some("on")), 2);
        assert_eq!(parse_multiplier_env(Some("2x")), 2);
        assert_eq!(parse_multiplier_env(Some("3")), 3);
        assert_eq!(parse_multiplier_env(Some("4x")), 4);
        assert_eq!(parse_multiplier_env(Some("99x")), 1);

        assert_eq!(parse_backend_env(None), BackendMode::Auto);
        assert_eq!(parse_backend_env(Some("compute")), BackendMode::Compute);
        assert_eq!(parse_backend_env(Some("metalfx")), BackendMode::MetalFx);

        // Disabled -> Off.
        assert_eq!(
            resolve_config(1, BackendMode::Auto, true, true, true, true),
            (1, ActiveBackend::Off)
        );
        // 3x auto prefers compute (MetalFX is strictly 2x).
        assert_eq!(
            resolve_config(3, BackendMode::Auto, true, true, false, false),
            (3, ActiveBackend::Compute)
        );
        // 2x auto on Apple9 compat prefers compute; Apple10 prefers MetalFX.
        assert_eq!(
            resolve_config(2, BackendMode::Auto, true, true, true, true),
            (2, ActiveBackend::Compute)
        );
        assert_eq!(
            resolve_config(2, BackendMode::Auto, true, true, false, true),
            (2, ActiveBackend::MetalFx)
        );
        // Explicit MetalFX caps 4x to 2x honestly.
        assert_eq!(
            resolve_config(4, BackendMode::MetalFx, true, true, true, true),
            (2, ActiveBackend::MetalFx)
        );
        // Explicit Compute without kernels turns off honestly.
        assert_eq!(
            resolve_config(2, BackendMode::Compute, false, true, true, true),
            (1, ActiveBackend::Off)
        );
        assert_eq!(sibling_capture_path("/a/start.png", "_fg0"), "/a/start_fg0.png");
        assert_eq!(sibling_capture_path("/a/start", "_prev"), "/a/start_prev.png");
    }

    #[test]
    fn compute_framegen_warps_moving_box_to_midpoint_on_gpu() {
        let Some(d) = crate::metal::device() else {
            return;
        };
        let ks = kernels().expect("fg kernels").expect("fg kernels compiled");
        let (w, h) = (64u32, 32u32);
        let gsz = guide_dims(w, h);
        let q = Queue::new(ListType::Direct, "fg-test").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let cb = d.dev.newCommandBuffer().unwrap();

        let make_shared_rgba8 = |fill: &dyn Fn(u32, u32) -> [u8; 4]| {
            let td = MTLTextureDescriptor::new();
            unsafe {
                td.setTextureType(MTLTextureType::Type2D);
                td.setPixelFormat(MTLPixelFormat::RGBA8Unorm);
                td.setWidth(w as usize);
                td.setHeight(h as usize);
                td.setStorageMode(MTLStorageMode::Shared);
                td.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
            }
            let t = d.dev.newTextureWithDescriptor(&td).unwrap();
            let mut buf = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let p = ((y * w + x) * 4) as usize;
                    buf[p..p + 4].copy_from_slice(&fill(x, y));
                }
            }
            unsafe {
                t.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                    MTLRegion {
                        origin: MTLOrigin { x: 0, y: 0, z: 0 },
                        size: MTLSize { width: w as usize, height: h as usize, depth: 1 },
                    },
                    0,
                    std::ptr::NonNull::new(buf.as_mut_ptr().cast()).unwrap(),
                    (w * 4) as usize,
                );
            }
            d.add_resident(ProtocolObject::from_ref(&*t));
            t
        };

        // White 8x8 square moves from x=[8..16) in F0 to x=[24..32) in F1 (+16 px right).
        // Motion vector at F1 pixel x in [24..32): prev_uv = cur_uv + mv_uv -> mv_uv.x = -16/64 = -0.25.
        let f0 = make_shared_rgba8(&|x, y| {
            if (8..16).contains(&x) && (12..20).contains(&y) {
                [255, 255, 255, 255]
            } else {
                [0, 0, 0, 255]
            }
        });
        let f1 = make_shared_rgba8(&|x, y| {
            if (24..32).contains(&x) && (12..20).contains(&y) {
                [255, 255, 255, 255]
            } else {
                [0, 0, 0, 255]
            }
        });
        let out_rb = make_shared_rgba8(&|_, _| [0, 0, 0, 0]);

        let g_td = MTLTextureDescriptor::new();
        unsafe {
            g_td.setTextureType(MTLTextureType::Type2D);
            g_td.setPixelFormat(MTLPixelFormat::RGBA16Float);
            g_td.setWidth(gsz[0] as usize);
            g_td.setHeight(gsz[1] as usize);
            g_td.setStorageMode(MTLStorageMode::Shared);
            g_td.setUsage(MTLTextureUsage::ShaderRead);
        }
        let guide = d.dev.newTextureWithDescriptor(&g_td).unwrap();
        let mut gbuf = vec![0u16; (gsz[0] * gsz[1] * 4) as usize];
        let guide_prev = d.dev.newTextureWithDescriptor(&g_td).unwrap();
        let mut gpbuf = vec![0u16; (gsz[0] * gsz[1] * 4) as usize];
        // f16(-0.25) = 0xB400, f16(1.0) = 0x3C00
        for gy in 0..gsz[1] {
            for gx in 0..gsz[0] {
                let p = ((gy * gsz[0] + gx) * 4) as usize;
                let x = gx * 2;
                let y = gy * 2;
                if (24..32).contains(&x) && (12..20).contains(&y) {
                    gbuf[p] = 0xB400; // -0.25
                    gbuf[p + 2] = 0x3C00; // 1.0 (near)
                }
                if (8..16).contains(&x) && (12..20).contains(&y) {
                    gpbuf[p] = 0xB400;
                    gpbuf[p + 2] = 0x3C00;
                }
            }
        }
        unsafe {
            guide_prev.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize { width: gsz[0] as usize, height: gsz[1] as usize, depth: 1 },
                },
                0,
                std::ptr::NonNull::new(gpbuf.as_mut_ptr().cast()).unwrap(),
                (gsz[0] * 8) as usize,
            );
            guide.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize { width: gsz[0] as usize, height: gsz[1] as usize, depth: 1 },
                },
                0,
                std::ptr::NonNull::new(gbuf.as_mut_ptr().cast()).unwrap(),
                (gsz[0] * 8) as usize,
            );
        }
        d.add_resident(ProtocolObject::from_ref(&*guide));
        d.add_resident(ProtocolObject::from_ref(&*guide_prev));
        let ps = proj_dims(w, h);
        let hud_mask = alloc_private_tex(
            w,
            h,
            MTLPixelFormat::R8Unorm,
            MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
            "fg-t-hud",
        )
        .unwrap();
        let proj = alloc_buf((ps[0] * ps[1] * 4) as usize, MTLResourceOptions::StorageModePrivate, "fg-t-proj").unwrap();
        let pbuf = alloc_buf(256, MTLResourceOptions::StorageModeShared, "fg-t-p").unwrap();
        let ip = FgInterpParams {
            out_size: [w, h],
            guide_size: gsz,
            proj_size: ps,
            inv_out_size: [1.0 / w as f32, 1.0 / h as f32],
            inv_guide_size: [1.0 / gsz[0] as f32, 1.0 / gsz[1] as f32],
            inv_proj_size: [1.0 / ps[0] as f32, 1.0 / ps[1] as f32],
            t: 0.5,
            flags: IFLAG_HAS_PREV_GUIDE,
        };
        unsafe {
            std::ptr::copy_nonoverlapping(
                crate::metal::clear::bytes_of(&ip).as_ptr(),
                pbuf.0.contents().as_ptr() as *mut u8,
                std::mem::size_of::<FgInterpParams>(),
            );
        }
        d.commit_residency();

        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setMaxTextureBindCount(6);
        atd.setMaxBufferBindCount(2);
        let at = d.dev.newArgumentTableWithDescriptor_error(&atd).unwrap();
        let tg = MTLSize { width: 16, height: 16, depth: 1 };

        cb.beginCommandBufferWithAllocator(&alloc.a);
        let e = cb.computeCommandEncoder().unwrap();
        unsafe {
            at.setAddress_atIndex(pbuf.0.gpuAddress(), 0);
            at.setTexture_atIndex(f0.gpuResourceID(), 0);
            at.setTexture_atIndex(f1.gpuResourceID(), 1);
            at.setTexture_atIndex(guide.gpuResourceID(), 2);
            at.setTexture_atIndex(hud_mask.0.gpuResourceID(), 3);
        }
        e.setArgumentTable(Some(&at));
        e.setComputePipelineState(&ks.hud_mask);
        e.dispatchThreadgroups_threadsPerThreadgroup(MTLSize { width: (w as usize).div_ceil(16), height: (h as usize).div_ceil(16), depth: 1 }, tg);
        unsafe {
            e.fillBuffer_range_value(&proj.0, NSRange { location: 0, length: (ps[0] * ps[1] * 4) as usize }, 0);
        }
        e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(MTLStages::Blit, MTLStages::Dispatch, MTL4VisibilityOptions::Device);
        unsafe {
            at.setAddress_atIndex(pbuf.0.gpuAddress(), 0);
            at.setAddress_atIndex(proj.0.gpuAddress(), 1);
            at.setTexture_atIndex(guide.gpuResourceID(), 0);
        }
        e.setArgumentTable(Some(&at));
        e.setComputePipelineState(&ks.project);
        e.dispatchThreadgroups_threadsPerThreadgroup(MTLSize { width: (ps[0] as usize).div_ceil(16), height: (ps[1] as usize).div_ceil(16), depth: 1 }, tg);
        e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(MTLStages::Dispatch, MTLStages::Dispatch, MTL4VisibilityOptions::Device);
        unsafe {
            at.setTexture_atIndex(f0.gpuResourceID(), 0);
            at.setTexture_atIndex(f1.gpuResourceID(), 1);
            at.setTexture_atIndex(guide_prev.gpuResourceID(), 2);
            at.setTexture_atIndex(guide.gpuResourceID(), 3);
            at.setTexture_atIndex(out_rb.gpuResourceID(), 4);
            at.setTexture_atIndex(hud_mask.0.gpuResourceID(), 5);
        }
        e.setArgumentTable(Some(&at));
        e.setComputePipelineState(&ks.interpolate);
        e.dispatchThreadgroups_threadsPerThreadgroup(MTLSize { width: (w as usize).div_ceil(16), height: (h as usize).div_ceil(16), depth: 1 }, tg);
        e.endEncoding();
        cb.endCommandBuffer();
        q.submit_with_alloc(&cb, Retained::as_ptr(&alloc.a) as usize);
        q.wait_idle();

        let mut got = vec![0u8; (w * h * 4) as usize];
        unsafe {
            out_rb.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::new(got.as_mut_ptr().cast()).unwrap(),
                (w * 4) as usize,
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize { width: w as usize, height: h as usize, depth: 1 },
                },
                0,
            );
        }
        let px = |x: u32, y: u32| got[((y * w + x) * 4) as usize];
        // At t = 0.5 the square must sit at midpoint x = 20 (bright), while F0's
        // old center x = 12 and F1's new center x = 28 stay dark.
        assert!(px(20, 16) > 200, "midpoint (20,16) should be bright, got {}", px(20, 16));
        assert!(px(12, 16) < 40, "F0 center (12,16) should be dark, got {}", px(12, 16));
        assert!(px(28, 16) < 40, "F1 center (28,16) should be dark, got {}", px(28, 16));

        // Clean up residency.
        for t in [&f0, &f1, &out_rb, &guide, &guide_prev] {
            d.remove_resident(ProtocolObject::from_ref(&**t));
        }
        d.remove_resident(ProtocolObject::from_ref(&*hud_mask.0));
        d.remove_resident(ProtocolObject::from_ref(&*proj.0));
        d.remove_resident(ProtocolObject::from_ref(&*pbuf.0));
    }

    #[test]
    fn compute_framegen_preserves_static_hud_without_ghosting() {
        let Some(d) = crate::metal::device() else {
            return;
        };
        let ks = kernels().expect("fg kernels").expect("fg kernels compiled");
        let (w, h) = (128u32, 64u32);
        let gsz = guide_dims(w, h);
        let q = Queue::new(ListType::Direct, "fg-hud-test").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let cb = d.dev.newCommandBuffer().unwrap();

        let make_rgba8 = |fill: &dyn Fn(u32, u32) -> [u8; 4]| {
            let td = MTLTextureDescriptor::new();
            unsafe {
                td.setTextureType(MTLTextureType::Type2D);
                td.setPixelFormat(MTLPixelFormat::RGBA8Unorm);
                td.setWidth(w as usize);
                td.setHeight(h as usize);
                td.setStorageMode(MTLStorageMode::Shared);
                td.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
            }
            let t = d.dev.newTextureWithDescriptor(&td).unwrap();
            let mut buf = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let p = ((y * w + x) * 4) as usize;
                    buf[p..p + 4].copy_from_slice(&fill(x, y));
                }
            }
            unsafe {
                t.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                    MTLRegion {
                        origin: MTLOrigin { x: 0, y: 0, z: 0 },
                        size: MTLSize { width: w as usize, height: h as usize, depth: 1 },
                    },
                    0,
                    std::ptr::NonNull::new(buf.as_mut_ptr().cast()).unwrap(),
                    (w * 4) as usize,
                );
            }
            d.add_resident(ProtocolObject::from_ref(&*t));
            t
        };

        // Background scrolls +16 px right between F0 and F1 (mv_uv.x = -16/128 = -0.125 = 0xB000).
        // A static bright white 16x16 HUD card stays pinned at x=[56..72), y=[24..40).
        let is_hud = |x: u32, y: u32| (56..72).contains(&x) && (24..40).contains(&y);
        let bg = |sx: i32| -> [u8; 4] {
            if sx.rem_euclid(16) < 8 { [30, 50, 90, 255] } else { [55, 80, 120, 255] }
        };
        let f0 = make_rgba8(&|x, y| if is_hud(x, y) { [250, 250, 250, 255] } else { bg(x as i32) });
        let f1 = make_rgba8(&|x, y| if is_hud(x, y) { [250, 250, 250, 255] } else { bg(x as i32 - 16) });
        let out_rb = make_rgba8(&|_, _| [0, 0, 0, 0]);

        let g_td = MTLTextureDescriptor::new();
        unsafe {
            g_td.setTextureType(MTLTextureType::Type2D);
            g_td.setPixelFormat(MTLPixelFormat::RGBA16Float);
            g_td.setWidth(gsz[0] as usize);
            g_td.setHeight(gsz[1] as usize);
            g_td.setStorageMode(MTLStorageMode::Shared);
            g_td.setUsage(MTLTextureUsage::ShaderRead);
        }
        let guide = d.dev.newTextureWithDescriptor(&g_td).unwrap();
        let guide_prev = d.dev.newTextureWithDescriptor(&g_td).unwrap();
        let mut gbuf = vec![0u16; (gsz[0] * gsz[1] * 4) as usize];
        for i in 0..(gsz[0] * gsz[1]) as usize {
            gbuf[i * 4] = 0xB000; // f16(-0.125)
            gbuf[i * 4 + 2] = 0x3800; // f16(0.5)
        }
        for gt in [&guide, &guide_prev] {
            unsafe {
                gt.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                    MTLRegion {
                        origin: MTLOrigin { x: 0, y: 0, z: 0 },
                        size: MTLSize { width: gsz[0] as usize, height: gsz[1] as usize, depth: 1 },
                    },
                    0,
                    std::ptr::NonNull::new(gbuf.as_mut_ptr().cast()).unwrap(),
                    (gsz[0] * 8) as usize,
                );
            }
            d.add_resident(ProtocolObject::from_ref(&**gt));
        }

        let ps = proj_dims(w, h);
        let hud_mask = alloc_private_tex(
            w,
            h,
            MTLPixelFormat::R8Unorm,
            MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
            "fg-th-hud",
        )
        .unwrap();
        let proj = alloc_buf((ps[0] * ps[1] * 4) as usize, MTLResourceOptions::StorageModePrivate, "fg-th-proj").unwrap();
        let pbuf = alloc_buf(256, MTLResourceOptions::StorageModeShared, "fg-th-p").unwrap();
        let ip = FgInterpParams {
            out_size: [w, h],
            guide_size: gsz,
            proj_size: ps,
            inv_out_size: [1.0 / w as f32, 1.0 / h as f32],
            inv_guide_size: [1.0 / gsz[0] as f32, 1.0 / gsz[1] as f32],
            inv_proj_size: [1.0 / ps[0] as f32, 1.0 / ps[1] as f32],
            t: 0.5,
            flags: IFLAG_HAS_PREV_GUIDE,
        };
        unsafe {
            std::ptr::copy_nonoverlapping(
                crate::metal::clear::bytes_of(&ip).as_ptr(),
                pbuf.0.contents().as_ptr() as *mut u8,
                std::mem::size_of::<FgInterpParams>(),
            );
        }
        d.commit_residency();

        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setMaxTextureBindCount(6);
        atd.setMaxBufferBindCount(2);
        let at = d.dev.newArgumentTableWithDescriptor_error(&atd).unwrap();
        let tg = MTLSize { width: 16, height: 16, depth: 1 };
        let ogrid = MTLSize { width: (w as usize).div_ceil(16), height: (h as usize).div_ceil(16), depth: 1 };
        let pgrid = MTLSize { width: (ps[0] as usize).div_ceil(16), height: (ps[1] as usize).div_ceil(16), depth: 1 };

        cb.beginCommandBufferWithAllocator(&alloc.a);
        let e = cb.computeCommandEncoder().unwrap();
        unsafe {
            at.setAddress_atIndex(pbuf.0.gpuAddress(), 0);
            at.setTexture_atIndex(f0.gpuResourceID(), 0);
            at.setTexture_atIndex(f1.gpuResourceID(), 1);
            at.setTexture_atIndex(guide.gpuResourceID(), 2);
            at.setTexture_atIndex(hud_mask.0.gpuResourceID(), 3);
            e.setArgumentTable(Some(&at));
            e.setComputePipelineState(&ks.hud_mask);
            e.dispatchThreadgroups_threadsPerThreadgroup(ogrid, tg);
            e.fillBuffer_range_value(&proj.0, NSRange { location: 0, length: (ps[0] * ps[1] * 4) as usize }, 0);
        }
        e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(MTLStages::Blit, MTLStages::Dispatch, MTL4VisibilityOptions::Device);
        unsafe {
            at.setAddress_atIndex(proj.0.gpuAddress(), 1);
            at.setTexture_atIndex(guide.gpuResourceID(), 0);
            e.setArgumentTable(Some(&at));
            e.setComputePipelineState(&ks.project);
            e.dispatchThreadgroups_threadsPerThreadgroup(pgrid, tg);
        }
        e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(MTLStages::Dispatch, MTLStages::Dispatch, MTL4VisibilityOptions::Device);
        unsafe {
            at.setTexture_atIndex(f0.gpuResourceID(), 0);
            at.setTexture_atIndex(f1.gpuResourceID(), 1);
            at.setTexture_atIndex(guide_prev.gpuResourceID(), 2);
            at.setTexture_atIndex(guide.gpuResourceID(), 3);
            at.setTexture_atIndex(out_rb.gpuResourceID(), 4);
            at.setTexture_atIndex(hud_mask.0.gpuResourceID(), 5);
            e.setArgumentTable(Some(&at));
            e.setComputePipelineState(&ks.interpolate);
            e.dispatchThreadgroups_threadsPerThreadgroup(ogrid, tg);
        }
        e.endEncoding();
        cb.endCommandBuffer();
        q.submit_with_alloc(&cb, Retained::as_ptr(&alloc.a) as usize);
        q.wait_idle();

        let mut got = vec![0u8; (w * h * 4) as usize];
        unsafe {
            out_rb.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                std::ptr::NonNull::new(got.as_mut_ptr().cast()).unwrap(),
                (w * 4) as usize,
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize { width: w as usize, height: h as usize, depth: 1 },
                },
                0,
            );
        }
        let px_r = |x: u32, y: u32| got[((y * w + x) * 4) as usize];
        // HUD center remains pinned bright white.
        assert!(px_r(64, 32) > 235, "HUD center (64,32) must stay white, got {}", px_r(64, 32));
        // Adjacent background +/-8 px (half of 16 px scroll) must NOT get a white HUD ghost.
        assert!(px_r(52, 32) < 90, "left ghost at (52,32): {}", px_r(52, 32));
        assert!(px_r(76, 32) < 90, "right ghost at (76,32): {}", px_r(76, 32));

        // Verify MetalFX camera sanitizer handles normal, reversed-Z, and infinite far planes.
        let (n, f, fov, asp) = super::super::metalfx::sanitize_frame_interp_camera(1920, 1080, Some(f32::MAX), Some(0.05), Some(75.0));
        assert!((n - 0.05).abs() < 1e-4 && f > 100.0 && (fov - 75.0).abs() < 1e-4 && (asp - 16.0 / 9.0).abs() < 1e-3);
        let (n2, f2, fov2, _) = super::super::metalfx::sanitize_frame_interp_camera(1920, 1080, Some(500.0), Some(0.2), Some(-1.0));
        assert!((n2 - 0.2).abs() < 1e-4 && (f2 - 500.0).abs() < 1e-2 && (fov2 - 60.0).abs() < 1e-4);

        for t in [&f0, &f1, &out_rb, &guide, &guide_prev] {
            d.remove_resident(ProtocolObject::from_ref(&**t));
        }
        d.remove_resident(ProtocolObject::from_ref(&*hud_mask.0));
        d.remove_resident(ProtocolObject::from_ref(&*proj.0));
        d.remove_resident(ProtocolObject::from_ref(&*pbuf.0));
    }
}
