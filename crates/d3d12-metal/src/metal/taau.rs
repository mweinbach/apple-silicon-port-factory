//! Native Metal 4 GPU-compute Temporal Anti-Aliasing & Upsampling (TAAU).
//!
//! On Apple GPU family 9 (macOS), Apple's `MTLFXTemporalScaler` and
//! `MTL4FXTemporalScaler` route through the Neural Engine with a synchronous
//! `~6 ms/frame` `ANE_ProgramSendRequest` stall inside `preCommit`. Running
//! genuine multi-frame temporal accumulation directly on the GPU compute units
//! (depth-dilated 3x3 motion vectors, unjittered Gaussian reconstruction in
//! perceptual log-luminance space, 5-tap Catmull-Rom history reprojection,
//! velocity/reactivity-adaptive YCoCg variance clipping, and gentle RCAS
//! sharpening) eliminates the ANE bottleneck and cross-queue stalls while
//! preserving full temporal anti-aliasing and upscaling.
//!
//! Controlled by `PORT_TEMPORAL_BACKEND` (`auto`, `compute`, `metalfx`):
//! - `auto` (default): selects GPU-compute TAAU on macOS Apple9 when running a
//!   `compat` shader profile (`Profile::Strict` keeps `MTL4FXTemporalScaler`
//!   untouched) and the `port_taau_*` entries are present in the active utility
//!   library.
//! - `compute`: prefers GPU-compute TAAU on any GPU when kernels and formats
//!   are supported (falling back to MetalFX Temporal otherwise).
//! - `metalfx`: always uses Apple MetalFX Temporal.

use super::metalfx::TemporalUpscaleParams;
use super::clear::MtlComputePso;
use super::resource::MtlTexture;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

pub(super) const TG_SIZE: [u32; 3] = [16, 16, 1];
const MAX_CONTEXTS: usize = 16;

const RESOLVE_F: &str = "port_taau_resolve_f";
const RESOLVE_D: &str = "port_taau_resolve_d";
const RCAS: &str = "port_taau_rcas";

pub(super) const FLAG_RESET: u32 = 1 << 0;
pub(super) const FLAG_DEPTH_REV: u32 = 1 << 1;
pub(super) const FLAG_HAS_REACTIVE: u32 = 1 << 2;
pub(super) const FLAG_HAS_EXPOSURE: u32 = 1 << 3;
pub(super) const FLAG_OUT_RES_MV: u32 = 1 << 4;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct TaauParams {
    pub render_size: [u32; 2],
    pub out_size: [u32; 2],
    pub color_origin: [u32; 2],
    pub depth_origin: [u32; 2],
    pub motion_origin: [u32; 2],
    pub reactive_origin: [u32; 2],
    pub out_origin: [u32; 2],
    pub mv_max: [u32; 2],
    pub inv_render_size: [f32; 2],
    pub inv_out_size: [f32; 2],
    pub jitter: [f32; 2],
    pub mv_uv_scale: [f32; 2],
    pub mv_jitter_cancel: [f32; 2],
    pub pre_exp_ratio: f32,
    pub sharpness: f32,
    pub scale_avg: f32,
    pub flags: u32,
}
const _: () = assert!(std::mem::size_of::<TaauParams>() == 120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackendMode {
    Auto,
    Compute,
    MetalFx,
}

pub(crate) fn parse_backend_env(raw: Option<&str>) -> BackendMode {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("compute" | "taau" | "gpu") => BackendMode::Compute,
        Some("metalfx" | "mfx" | "ane") => BackendMode::MetalFx,
        _ => BackendMode::Auto,
    }
}

#[inline]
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

pub(crate) fn should_prefer_compute(mode: BackendMode, apple9: bool, compat: bool) -> bool {
    match mode {
        BackendMode::Compute => true,
        BackendMode::MetalFx => false,
        BackendMode::Auto => apple9 && compat,
    }
}

#[inline]
fn backend_mode() -> BackendMode {
    static MODE: OnceLock<BackendMode> = OnceLock::new();
    *MODE.get_or_init(|| parse_backend_env(std::env::var("PORT_TEMPORAL_BACKEND").ok().as_deref()))
}

#[inline]
pub(super) fn preferred_for(params: &TemporalUpscaleParams<'_>) -> bool {
    if params.fence.is_some() {
        return false;
    }
    let mode = backend_mode();
    should_prefer_compute(mode, is_apple9_only(), super::m41::auto_compat_enabled())
}

#[cfg(test)]
pub(super) fn parse_and_select_for_test(raw: Option<&str>, apple9: bool, compat: bool) -> bool {
    should_prefer_compute(parse_backend_env(raw), apple9, compat)
}

pub(super) fn is_depth_pixel_format(fmt: MTLPixelFormat) -> bool {
    matches!(
        fmt,
        MTLPixelFormat::Depth32Float
            | MTLPixelFormat::Depth32Float_Stencil8
            | MTLPixelFormat::Depth16Unorm
    )
}

pub(super) fn is_writable_color_format(fmt: MTLPixelFormat) -> bool {
    matches!(
        fmt,
        MTLPixelFormat::RGBA16Float
            | MTLPixelFormat::RG11B10Float
            | MTLPixelFormat::RGBA32Float
            | MTLPixelFormat::RGBA8Unorm
            | MTLPixelFormat::BGRA8Unorm
            | MTLPixelFormat::RGB10A2Unorm
            | MTLPixelFormat::BGR10A2Unorm
            | MTLPixelFormat::RGBA16Unorm
    )
}

pub(super) struct TaauKernels {
    pub resolve_f: Retained<MtlComputePso>,
    pub resolve_d: Retained<MtlComputePso>,
    pub rcas: Retained<MtlComputePso>,
}

// SAFETY: Compiled Metal compute pipeline states are immutable and thread-safe.
unsafe impl Send for TaauKernels {}
unsafe impl Sync for TaauKernels {}

/// Load the three `port_taau_*` compute pipelines from the shared utility library.
/// Returns `Ok(None)` when running against an older sealed precompiled utility
/// library that predates TAAU (never compiles a replacement when runtime source
/// compilation is disabled).
pub(super) fn kernels() -> Result<Option<&'static TaauKernels>, String> {
    static SLOT: OnceLock<Result<Option<TaauKernels>, String>> = OnceLock::new();
    SLOT.get_or_init(|| {
        let lib = super::clear::utility_library()?;
        let names = lib.functionNames();
        let all = [RESOLVE_F, RESOLVE_D, RCAS];
        if dxil_metal::pso_cache::utility_library_path().is_some()
            && all.iter().all(|n| !names.containsObject(&NSString::from_str(n)))
        {
            return Ok(None);
        }
        let resolve_f =
            super::pipeline::compute_pipeline_from_function_tg(lib, RESOLVE_F, Some(TG_SIZE))?;
        let resolve_d =
            super::pipeline::compute_pipeline_from_function_tg(lib, RESOLVE_D, Some(TG_SIZE))?;
        let rcas = super::pipeline::compute_pipeline_from_function_tg(lib, RCAS, Some(TG_SIZE))?;
        Ok(Some(TaauKernels { resolve_f, resolve_d, rcas }))
    })
    .as_ref()
    .map(Option::as_ref)
    .map_err(Clone::clone)
}

/// Prewarm the bundled `port_taau_*` PSOs into the device archive when present.
pub(super) fn prewarm_kernels() -> Result<usize, String> {
    Ok(kernels()?.map_or(0, |_| 3))
}

pub(super) struct SendTex(pub(super) Retained<MtlTexture>);
unsafe impl Send for SendTex {}
unsafe impl Sync for SendTex {}

struct DeferredTex(SendTex);
impl Drop for DeferredTex {
    fn drop(&mut self) {
        if let Some(d) = super::device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.0 .0));
        }
    }
}

fn new_history_texture(w: u32, h: u32) -> Option<SendTex> {
    let d = super::device()?;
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
    let tex = d.dev.newTextureWithDescriptor(&desc)?;
    tex.setLabel(Some(&NSString::from_str("port_taau_history")));
    d.add_resident(ProtocolObject::from_ref(&*tex));
    Some(SendTex(tex))
}

fn new_dummy_1x1(fmt: MTLPixelFormat, bytes: &[u8], bpr: usize, label: &str) -> Option<SendTex> {
    let d = super::device()?;
    let desc = MTLTextureDescriptor::new();
    unsafe {
        desc.setTextureType(MTLTextureType::Type2D);
        desc.setPixelFormat(fmt);
        desc.setWidth(1);
        desc.setHeight(1);
        desc.setMipmapLevelCount(1);
        desc.setArrayLength(1);
        desc.setSampleCount(1);
        desc.setStorageMode(MTLStorageMode::Shared);
        desc.setUsage(MTLTextureUsage::ShaderRead);
    }
    let tex = d.dev.newTextureWithDescriptor(&desc)?;
    tex.setLabel(Some(&NSString::from_str(label)));
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize { width: 1, height: 1, depth: 1 },
    };
    unsafe {
        tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            region,
            0,
            std::ptr::NonNull::new(bytes.as_ptr().cast_mut().cast()).unwrap(),
            bpr,
        );
    }
    d.add_resident(ProtocolObject::from_ref(&*tex));
    Some(SendTex(tex))
}

pub(super) struct DummyTextures {
    pub reactive_zero: SendTex,
    pub exposure_one: SendTex,
}

pub(super) fn dummy_textures() -> Option<&'static DummyTextures> {
    static DUMMIES: OnceLock<Option<DummyTextures>> = OnceLock::new();
    DUMMIES
        .get_or_init(|| {
            let reactive_zero =
                new_dummy_1x1(MTLPixelFormat::R8Unorm, &[0u8], 1, "port_taau_dummy_reactive")?;
            let one_f16 = 0x3C00u16.to_le_bytes();
            let exposure_one =
                new_dummy_1x1(MTLPixelFormat::R16Float, &one_f16, 2, "port_taau_dummy_exposure")?;
            Some(DummyTextures { reactive_zero, exposure_one })
        })
        .as_ref()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CtxKey {
    context_id: u64,
    out_w: u32,
    out_h: u32,
}

struct TaauContext {
    hist: [SendTex; 2],
    write_idx: usize,
    initialized: bool,
    last_render_size: [u32; 2],
    prev_jitter: [f32; 2],
    prev_pre_exposure: f32,
    last_used: u64,
}

impl TaauContext {
    fn retire(self) {
        let [h0, h1] = self.hist;
        super::queue::defer_release_all(DeferredTex(h0));
        super::queue::defer_release_all(DeferredTex(h1));
    }
}

fn contexts() -> &'static Mutex<HashMap<CtxKey, TaauContext>> {
    static MAP: OnceLock<Mutex<HashMap<CtxKey, TaauContext>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

static USE_TICK: AtomicU64 = AtomicU64::new(1);
static ENCODE_COUNT: AtomicU64 = AtomicU64::new(0);
static LOGGED_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(super) fn note_active_once(render_w: u32, render_h: u32, out_w: u32, out_h: u32) {
    if !LOGGED_ACTIVE.swap(true, Ordering::Relaxed) {
        log::info!(
            target: "d3d",
            "taau: using GPU-compute temporal upscaler (port_taau, {}x{} -> {}x{}, set PORT_TEMPORAL_BACKEND=metalfx for MetalFX Temporal)",
            render_w,
            render_h,
            out_w,
            out_h,
        );
    }
}

/// Evict all GPU-compute temporal history buffers owned by `context_id`.
pub(crate) fn evict_context(context_id: u64) {
    let mut retired = Vec::new();
    {
        let mut map = contexts().lock().unwrap();
        let keys: Vec<CtxKey> = map
            .keys()
            .copied()
            .filter(|k| k.context_id == context_id)
            .collect();
        for k in keys {
            if let Some(ctx) = map.remove(&k) {
                retired.push(ctx);
            }
        }
    }
    for ctx in retired {
        ctx.retire();
    }
}

pub(super) struct FrameStep {
    pub hist_prev: Retained<MtlTexture>,
    pub hist_next: Retained<MtlTexture>,
    pub params: TaauParams,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn step_context(
    context_id: u64,
    render_size: [u32; 2],
    out_size: [u32; 2],
    color_origin: [u32; 2],
    depth_origin: [u32; 2],
    motion_origin: [u32; 2],
    reactive_origin: [u32; 2],
    out_origin: [u32; 2],
    mv_max: [u32; 2],
    jitter_offset: [f32; 2],
    motion_vector_scale: [f32; 2],
    pre_exposure: f32,
    req_reset: bool,
    depth_reversed: bool,
    has_reactive: bool,
    has_exposure: bool,
    out_res_mv: bool,
    jittered_mv: bool,
) -> Option<FrameStep> {
    let key = CtxKey { context_id, out_w: out_size[0], out_h: out_size[1] };
    let tick = USE_TICK.fetch_add(1, Ordering::Relaxed);
    let mut evicted: Option<TaauContext> = None;

    let step = {
        let mut map = contexts().lock().unwrap();
        if !map.contains_key(&key) {
            if map.len() >= MAX_CONTEXTS {
                if let Some((&oldest_key, _)) = map.iter().min_by_key(|(_, v)| v.last_used) {
                    evicted = map.remove(&oldest_key);
                }
            }
            drop(map);
            let h0 = new_history_texture(out_size[0], out_size[1])?;
            let h1 = new_history_texture(out_size[0], out_size[1])?;
            let ctx = TaauContext {
                hist: [h0, h1],
                write_idx: 0,
                initialized: false,
                last_render_size: render_size,
                prev_jitter: jitter_offset,
                prev_pre_exposure: pre_exposure,
                last_used: tick,
            };
            map = contexts().lock().unwrap();
            map.entry(key).or_insert(ctx);
        }
        let ctx = map.get_mut(&key).unwrap();
        ctx.last_used = tick;
        let reset = req_reset || !ctx.initialized;
        let cur_pre_exp = if pre_exposure.is_finite() && pre_exposure > 0.0 {
            pre_exposure
        } else {
            1.0
        };
        let pre_exp_ratio = if reset || ctx.prev_pre_exposure <= 0.0 {
            1.0
        } else {
            (cur_pre_exp / ctx.prev_pre_exposure).clamp(1e-4, 1e4)
        };
        let jitter = [
            if jitter_offset[0].is_finite() { jitter_offset[0] } else { 0.0 },
            if jitter_offset[1].is_finite() { jitter_offset[1] } else { 0.0 },
        ];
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
        let mv_jitter_cancel = if jittered_mv && !reset && ctx.last_render_size == render_size {
            [
                (ctx.prev_jitter[0] - jitter[0]) / render_size[0].max(1) as f32,
                (ctx.prev_jitter[1] - jitter[1]) / render_size[1].max(1) as f32,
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
        ctx.last_render_size = render_size;
        ctx.prev_jitter = jitter;
        ctx.prev_pre_exposure = cur_pre_exp;

        let scale_x = out_size[0] as f32 / render_size[0].max(1) as f32;
        let scale_y = out_size[1] as f32 / render_size[1].max(1) as f32;
        let scale_avg = 0.5 * (scale_x + scale_y);
        let mut flags = 0u32;
        if reset {
            flags |= FLAG_RESET;
        }
        if depth_reversed {
            flags |= FLAG_DEPTH_REV;
        }
        if has_reactive {
            flags |= FLAG_HAS_REACTIVE;
        }
        if has_exposure {
            flags |= FLAG_HAS_EXPOSURE;
        }
        if out_res_mv {
            flags |= FLAG_OUT_RES_MV;
        }
        // Subtle contrast-adaptive sharpening (0.12 at 1.0x Native AA, up to 0.16 when upscaling).
        let sharpness = if scale_avg > 1.02 { 0.15 } else { 0.11 };
        FrameStep {
            hist_prev,
            hist_next,
            params: TaauParams {
                render_size,
                out_size,
                color_origin,
                depth_origin,
                motion_origin,
                reactive_origin,
                out_origin,
                mv_max,
                inv_render_size: [1.0 / render_size[0] as f32, 1.0 / render_size[1] as f32],
                inv_out_size: [1.0 / out_size[0] as f32, 1.0 / out_size[1] as f32],
                jitter,
                mv_uv_scale,
                mv_jitter_cancel,
                pre_exp_ratio,
                sharpness,
                scale_avg,
                flags,
            },
        }
    };

    if let Some(old) = evicted {
        old.retire();
    }
    ENCODE_COUNT.fetch_add(1, Ordering::Relaxed);
    Some(step)
}

#[cfg(test)]
pub(super) fn encode_count() -> u64 {
    ENCODE_COUNT.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::PlacedFootprint;
    use crate::metal::{
        cmdlist::{CommandAllocator, CommandList, CopyLoc, TargetView},
        queue::{ListType, Queue},
        resource::Resource,
    };
    use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};

    #[test]
    fn backend_selection_respects_mode_and_strict_profile() {
        assert!(!parse_and_select_for_test(None, true, false));
        assert!(parse_and_select_for_test(None, true, true));
        assert!(!parse_and_select_for_test(None, false, true));
        assert!(!parse_and_select_for_test(Some("metalfx"), true, true));
        assert!(parse_and_select_for_test(Some("compute"), false, false));
        assert!(parse_and_select_for_test(Some("taau"), false, false));
        assert!(parse_and_select_for_test(Some("auto"), true, true));
        assert!(!parse_and_select_for_test(Some("auto"), true, false));
    }

    fn make_tex(w: u32, h: u32, dxgi: u32, res_flags: u32, label: &str) -> Resource {
        let desc = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: w as u64,
            Height: h,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: dxgi,
            SampleCount: 1,
            Flags: res_flags,
            ..Default::default()
        };
        let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
        Resource::new_committed_default(&desc, &hp, label).unwrap()
    }

    fn make_readback(bytes: u64) -> Resource {
        let desc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        };
        let hp = HeapProperties { Type: heap_type::READBACK, ..Default::default() };
        Resource::new_committed_default(&desc, &hp, "taau-rb").unwrap()
    }

    #[test]
    fn taau_kernels_compile_accumulate_and_evict_cleanly() {
        if crate::metal::device().is_none() {
            return;
        }
        let _ks = kernels().expect("taau kernel load").expect("taau kernels present");
        let q = Queue::new(ListType::Direct, "taau-test").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();

        let (rw, rh, ow, oh) = (32u32, 32u32, 64u32, 64u32);
        let rtv_uav = resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_UNORDERED_ACCESS;
        let color = make_tex(rw, rh, 10, rtv_uav, "taau-color");
        let depth_f = make_tex(rw, rh, 41, rtv_uav, "taau-depth-f");
        let depth_d = make_tex(rw, rh, 40, resource_flags::ALLOW_DEPTH_STENCIL, "taau-depth-d");
        let motion = make_tex(rw, rh, 34, rtv_uav, "taau-motion");
        let reactive = make_tex(rw, rh, 61, rtv_uav, "taau-reactive");
        let out_direct = make_tex(ow, oh, 10, rtv_uav, "taau-out-direct");
        let out_rt_only = make_tex(ow, oh, 10, resource_flags::ALLOW_RENDER_TARGET, "taau-out-rt");
        let rb = make_readback((ow * oh * 8) as u64);
        let fp = PlacedFootprint {
            offset: 0,
            format: 10,
            width: ow,
            height: oh,
            depth: 1,
            row_pitch: ow * 8,
            _pad: 0,
        };

        let ctx_id = 0x7A41_0001u64;
        let before = encode_count();
        for (i, use_depth_fmt, use_rt_out) in [
            (0usize, false, false),
            (1, false, false),
            (2, true, false),
            (3, false, true),
        ] {
            list.begin(&alloc).unwrap();
            unsafe {
                // High-dynamic-range constant input (> 1.0) verifying log-luminance round-trip.
                list.clear_rtv(&TargetView::rtv(&color, None).unwrap(), [1.6, 0.4, 2.5, 1.0], &[])
                    .unwrap();
                list.clear_rtv(&TargetView::rtv(&depth_f, None).unwrap(), [0.5; 4], &[]).unwrap();
                list.clear_dsv(&TargetView::dsv(&depth_d, None).unwrap(), true, 0.5, false, 0, &[])
                    .unwrap();
                list.clear_rtv(&TargetView::rtv(&motion, None).unwrap(), [0.0; 4], &[]).unwrap();
                list.clear_rtv(&TargetView::rtv(&reactive, None).unwrap(), [0.0; 4], &[]).unwrap();
            }
            let d_res = if use_depth_fmt { &depth_d } else { &depth_f };
            let o_res = if use_rt_out { &out_rt_only } else { &out_direct };
            let mut p = TemporalUpscaleParams::new(o_res, &color, d_res, &motion, [rw, rh], [ow, oh]);
            p.context_id = ctx_id;
            p.reset = i == 0;
            p.jitter_offset = if i & 1 == 0 { [-0.25, 0.125] } else { [0.25, -0.125] };
            p.motion_vector_scale = [rw as f32, rh as f32];
            p.reactive_mask = Some(&reactive);
            assert!(list.upscale_temporal_compute_for_test(&p).unwrap());
            list.copy_texture_region(
                CopyLoc::Footprint(&rb, fp),
                [0, 0, 0],
                CopyLoc::Subresource(o_res, 0),
                None,
            )
            .unwrap();
            list.close().unwrap();
            q.execute_command_lists(&mut [&mut list]);
            q.wait_idle();
            alloc.reset();
        }
        assert_eq!(encode_count() - before, 4);

        let f16_to_f32 = |h: u16| -> f32 {
            let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
            let e = ((h >> 10) & 0x1f) as i32;
            let m = (h & 0x3ff) as u32;
            if e == 0 {
                s * (m as f32) * 2f32.powi(-24)
            } else {
                s * (1.0 + m as f32 / 1024.0) * 2f32.powi(e - 15)
            }
        };
        let ptr = rb.cpu_ptr().unwrap() as *const u16;
        let base = ((oh / 2 * ow + ow / 2) * 4) as usize;
        let px = [0, 1, 2].map(|k| f16_to_f32(unsafe { std::ptr::read_unaligned(ptr.add(base + k)) }));
        assert!((px[0] - 1.6).abs() < 0.05, "r={}", px[0]);
        assert!((px[1] - 0.4).abs() < 0.05, "g={}", px[1]);
        assert!((px[2] - 2.5).abs() < 0.08, "b={}", px[2]);

        // High-HDR highlight (5000.0) must not plateau at 1024, and reactive=1.0
        // must immediately override prior history without NaN propagation.
        list.begin(&alloc).unwrap();
        unsafe {
            list.clear_rtv(&TargetView::rtv(&color, None).unwrap(), [5000.0, 2500.0, 100.0, 1.0], &[])
                .unwrap();
            list.clear_rtv(&TargetView::rtv(&depth_f, None).unwrap(), [0.5; 4], &[]).unwrap();
            list.clear_rtv(&TargetView::rtv(&motion, None).unwrap(), [0.0; 4], &[]).unwrap();
            list.clear_rtv(&TargetView::rtv(&reactive, None).unwrap(), [1.0; 4], &[]).unwrap();
        }
        let mut p_hdr = TemporalUpscaleParams::new(&out_direct, &color, &depth_f, &motion, [rw, rh], [ow, oh]);
        p_hdr.context_id = ctx_id;
        p_hdr.reset = false;
        p_hdr.motion_vector_scale = [rw as f32, rh as f32];
        p_hdr.reactive_mask = Some(&reactive);
        assert!(list.upscale_temporal_compute_for_test(&p_hdr).unwrap());
        list.copy_texture_region(
            CopyLoc::Footprint(&rb, fp),
            [0, 0, 0],
            CopyLoc::Subresource(&out_direct, 0),
            None,
        )
        .unwrap();
        list.close().unwrap();
        q.execute_command_lists(&mut [&mut list]);
        q.wait_idle();
        alloc.reset();
        let hdr_px = [0, 1, 2].map(|k| f16_to_f32(unsafe { std::ptr::read_unaligned(ptr.add(base + k)) }));
        assert!(hdr_px[0] > 4200.0 && hdr_px[0] < 5800.0, "hdr r={}", hdr_px[0]);
        assert!(hdr_px[1] > 2100.0 && hdr_px[1] < 2900.0, "hdr g={}", hdr_px[1]);
        assert!(hdr_px[2] > 80.0 && hdr_px[2] < 130.0, "hdr b={}", hdr_px[2]);

        evict_context(ctx_id);
        assert!(contexts().lock().unwrap().keys().all(|k| k.context_id != ctx_id));

        // Non-multiple-of-16 1:1 native-AA dimensions exercise both iterations of
        // the 19x19 resolve and 18x18 RCAS shared-memory tile loads plus inactive
        // edge lanes reaching the threadgroup barrier.
        let (ow2, oh2) = (37u32, 29u32);
        let c2 = make_tex(ow2, oh2, 10, rtv_uav, "taau-c-odd");
        let d2 = make_tex(ow2, oh2, 41, rtv_uav, "taau-d-odd");
        let m2 = make_tex(ow2, oh2, 34, rtv_uav, "taau-m-odd");
        let o2 = make_tex(ow2, oh2, 10, rtv_uav, "taau-o-odd");
        let pitch2 = (ow2 * 8).next_multiple_of(256);
        let rb2 = make_readback((pitch2 * oh2) as u64);
        let fp2 = PlacedFootprint {
            offset: 0,
            format: 10,
            width: ow2,
            height: oh2,
            depth: 1,
            row_pitch: pitch2,
            _pad: 0,
        };
        let ctx2 = 0x7A41_0002u64;
        list.begin(&alloc).unwrap();
        unsafe {
            list.clear_rtv(&TargetView::rtv(&c2, None).unwrap(), [0.75, 1.25, 0.25, 1.0], &[]).unwrap();
            list.clear_rtv(&TargetView::rtv(&d2, None).unwrap(), [0.5; 4], &[]).unwrap();
            list.clear_rtv(&TargetView::rtv(&m2, None).unwrap(), [0.0; 4], &[]).unwrap();
        }
        let mut p2 = TemporalUpscaleParams::new(&o2, &c2, &d2, &m2, [ow2, oh2], [ow2, oh2]);
        p2.context_id = ctx2;
        p2.reset = true;
        p2.jitter_offset = [0.35, -0.35];
        assert!(list.upscale_temporal_compute_for_test(&p2).unwrap());
        list.copy_texture_region(
            CopyLoc::Footprint(&rb2, fp2),
            [0, 0, 0],
            CopyLoc::Subresource(&o2, 0),
            None,
        )
        .unwrap();
        list.close().unwrap();
        q.execute_command_lists(&mut [&mut list]);
        q.wait_idle();
        alloc.reset();
        let ptr2 = rb2.cpu_ptr().unwrap() as *const u8;
        let last = ((oh2 - 1) * pitch2 + (ow2 - 1) * 8) as usize;
        let corner = [0, 1, 2].map(|k| {
            f16_to_f32(unsafe { std::ptr::read_unaligned(ptr2.add(last + k * 2) as *const u16) })
        });
        assert!((corner[0] - 0.75).abs() < 0.05, "corner r={}", corner[0]);
        assert!((corner[1] - 1.25).abs() < 0.05, "corner g={}", corner[1]);
        assert!((corner[2] - 0.25).abs() < 0.05, "corner b={}", corner[2]);
        evict_context(ctx2);
    }
}
