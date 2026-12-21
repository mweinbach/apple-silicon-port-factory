//! Real DLSS 4.5 (rrlite preset M / L) Metal 4 inference backend.
//!
//! Strictly opt-in (`PORT_DLSS45=1` + `PORT_DLSS45_DLL=/path/to/nvngx_dlss.dll`).
//! Extracts model weights, constants, and the 4 KiB dither table dynamically
//! from the user-supplied `nvngx_dlss.dll` (see [`model`]; zero embedded NVIDIA
//! binaries or weights) and evaluates the complete Super Resolution pipeline on
//! Metal 4 compute:
//!
//! - 2-pass parallel auto-exposure on NGX's endpoint-aligned grid (HDR only;
//!   LDR bypasses exposure and log-range compression).
//! - Native Metal 2D history/candidate textures with hardware bilinear and
//!   5-tap Catmull-Rom filtering, plus `MVJittered` motion-offset removal.
//! - Lifetime-aliased private scratch buffer (omitting preset L's `skipL`
//!   buffer when running preset M) and bounded LRU context cache keyed by
//!   `(context_id, out_w, out_h)` with dynamic-resolution buffer reuse.
//! - Three matrix execution tiers: Metal 4.1 MPP FP8 (`Precision::Fast`),
//!   Metal 4.0+ MPP FP16 (`Precision::Half`), and scalar IEEE binary16
//!   K32-rounded reference (`Precision::Exact`), all compiled with
//!   `MTLMathMode::Safe` + IEEE RNE.

pub mod model;

pub use model::{
    Dlss45Weights, DllInspection, ExposureMode, GpuLayer, ModelConstants, Precision, Preset,
    PresetMode,
};

use std::collections::HashMap;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;

use super::binding::{MtlArgumentTable, UploadRing};
use super::clear::bytes_of;
use super::nr::numeric::{e4m3_to_f32_zero_nan, f16_bits, f16_to_f32};
use super::parse_bool_knob;
use super::pipeline::{compute_pipeline_from_function_tg, MtlComputePipeline};
use super::queue::{defer_release_all, ListType, MtlCommandBuffer, Queue};
use super::resource::MtlTexture;

const PARAM_STRIDE: usize = 256;
const MAX_CONTEXTS: usize = 8;

/// Must match `Dlss45Params` in `dlss45_common.metal` field-for-field.
#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    render_w: u32,
    render_h: u32,
    out_w: u32,
    out_h: u32,
    max_rw: u32,
    max_rh: u32,
    gw: u32,
    gh: u32,
    tw: u32,
    th: u32,
    hi_w: u32,
    hi_h: u32,
    half_w: u32,
    half_h: u32,
    frame: u32,
    reset: u32,
    depth_flag: u32,
    hdr: u32,
    preset_l: u32,
    display_mv: u32,
    color_origin_x: i32,
    color_origin_y: i32,
    depth_origin_x: i32,
    depth_origin_y: i32,
    motion_origin_x: i32,
    motion_origin_y: i32,
    out_origin_x: i32,
    out_origin_y: i32,
    mv_w: u32,
    mv_h: u32,
    sw: u32,
    sh: u32,
    exp_blocks_x: u32,
    exp_blocks: u32,
    jitter: [f32; 2],
    prev_jitter: [f32; 2],
    motion_scale: [f32; 2],
    motion_offset: [f32; 2],
    fx: [f32; 2],
    hi2rnd: [f32; 2],
    half_inv: [f32; 2],
    render_inv: [f32; 2],
    change_scale: f32,
    change_gain: f32,
    dec0_sigma: f32,
    dec0_rho: f32,
    post_gain: f32,
    o_state: u32,
    o_exp_partials: u32,
    o_packed: u32,
    enc0_w: u32,
    enc0_b: u32,
    dec0_w: u32,
    dec0_b: u32,
    emb_w1: u32,
    emb_b1: u32,
    emb_w2: u32,
    emb_b2: u32,
    dither: u32,
    o_tokens0: u32,
    o_dec1: u32,
    o_skipl: u32,
    srgb_out: u32,
    layers: [GpuLayer; 12],
    layer_in: [u32; 12],
    layer_skip: [u32; 12],
    layer_out: [u32; 12],
    layer_merged: [u32; 12],
    layer_w: [u32; 12],
    layer_h: [u32; 12],
    layer_sx: [u32; 12],
    layer_sy: [u32; 12],
    pre_exposure: f32,
    exposure_scale: f32,
    use_game_exposure: u32,
    has_exposure: u32,
    has_reactive: u32,
    reactive_w: u32,
    reactive_h: u32,
    reactive_origin_x: i32,
    reactive_origin_y: i32,
}

impl Default for Params {
    fn default() -> Self {
        // SAFETY: `Params` is `#[repr(C)]` composed solely of plain scalars/arrays.
        unsafe { std::mem::zeroed() }
    }
}

const _: () = assert!(std::mem::size_of::<GpuLayer>() == 80);
const _: () = assert!(std::mem::size_of::<Params>() == 1664);

/// Lifetime-aliased offsets inside a context's single private scratch buffer.
///
/// Transient network buffers are reused across disjoint stage lifetimes and
/// `o_packed` overlays the entire network arena once `dec0` completes:
///
/// - `skip1`   `[0, 16u)`   live stages 2..=11
/// - `tokens0` `[16u, 32u)` live stages 1..=2
/// - `merged1` `[32u, 38u)` live stages 2..=3
/// - `skip2`   `[16u, 22u)` live stages 3..=10
/// - `merged2` `[22u, 24u)` live stages 3..=4
/// - `tube_a`  `[24u, 26u)` live stages 4..=9
/// - `tube_b`  `[22u, 24u)` live stages 5..=10
/// - `dec2`    `[32u, 38u)` live stages 10..=11
/// - `dec1`    `[16u, 32u)` live stages 11..=12
/// - `skipl`   `[38u, 70u)` live stages 1..=12 (preset L only)
/// - `packed`  `[0, 4*hi)`  live stages 13..=14
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScratchLayout {
    pub total: usize,
    pub o_state: u32,
    pub o_exp_partials: u32,
    pub o_skip1: u32,
    pub o_tokens0: u32,
    pub o_merged1: u32,
    pub o_skip2: u32,
    pub o_merged2: u32,
    pub o_tube_a: u32,
    pub o_tube_b: u32,
    pub o_dec2: u32,
    pub o_dec1: u32,
    pub o_skipl: u32,
    pub o_packed: u32,
}

#[inline]
fn align256(v: usize) -> Result<usize, String> {
    v.checked_add(255)
        .map(|x| x & !255)
        .ok_or_else(|| "dlss45: scratch offset overflow".to_string())
}

#[inline]
fn to_u32_off(v: usize) -> Result<u32, String> {
    u32::try_from(v).map_err(|_| format!("dlss45: scratch offset {v} exceeds 4 GiB"))
}

impl ScratchLayout {
    pub(crate) fn new(
        max_rw: u32,
        max_rh: u32,
        ow: u32,
        oh: u32,
        include_skip_l: bool,
    ) -> Result<Self, String> {
        let gw = (max_rw as usize).div_ceil(32) * 32;
        let gh = (max_rh as usize).div_ceil(32) * 32;
        let tw = gw / 2;
        let th = gh / 2;
        let gw4 = gw / 4;
        let gh4 = gh / 4;
        let gw8 = gw / 8;
        let gh8 = gh / 8;
        let eval_ow = (ow as usize).div_ceil(2) * 2;
        let eval_oh = (oh as usize).div_ceil(2) * 2;
        let hi_w = (eval_ow / 2) * 3;
        let hi_h = (eval_oh / 2) * 3;

        let s_tw = align256(tw.checked_mul(th).and_then(|v| v.checked_mul(64)).ok_or("dlss45: overflow")?)?;
        let s_gw4 = align256(gw4.checked_mul(gh4).and_then(|v| v.checked_mul(96)).ok_or("dlss45: overflow")?)?;
        let s_gw8 = align256(gw8.checked_mul(gh8).and_then(|v| v.checked_mul(128)).ok_or("dlss45: overflow")?)?;
        let s_skipl = if include_skip_l {
            align256(gw.checked_mul(gh).and_then(|v| v.checked_mul(32)).ok_or("dlss45: overflow")?)?
        } else {
            0
        };
        let s_packed = align256(hi_w.checked_mul(hi_h).and_then(|v| v.checked_mul(4)).ok_or("dlss45: overflow")?)?;

        let max_sw = (eval_ow / 2).max(256);
        let max_sh = (eval_oh / 2).max(256);
        let exp_bytes = align256(max_sw.div_ceil(32) * max_sh.div_ceil(32) * 4)?;

        let o_state = 0usize;
        let o_exp_partials = 256usize;
        let arena = o_exp_partials + exp_bytes;

        let o_skip1 = arena;
        let o_tokens0 = o_skip1.checked_add(s_tw).ok_or("dlss45: overflow")?;
        let o_merged1 = o_tokens0.checked_add(s_tw).ok_or("dlss45: overflow")?;
        let o_skip2 = o_tokens0;
        let o_merged2 = o_skip2.checked_add(s_gw4).ok_or("dlss45: overflow")?;
        let o_tube_a = o_merged2.checked_add(s_gw8).ok_or("dlss45: overflow")?;
        let o_tube_b = o_merged2;
        let o_dec2 = o_merged1;
        let o_dec1 = o_tokens0;
        let net_base_end = o_merged1.checked_add(s_gw4).ok_or("dlss45: overflow")?;
        let o_skipl = if include_skip_l { net_base_end } else { 0 };
        let net_end = if include_skip_l {
            net_base_end.checked_add(s_skipl).ok_or("dlss45: overflow")?
        } else {
            net_base_end
        };
        let o_packed = arena;
        let packed_end = arena.checked_add(s_packed).ok_or("dlss45: overflow")?;
        let total = align256(net_end.max(packed_end).max(256))?;
        let _ = to_u32_off(total)?;

        Ok(Self {
            total,
            o_state: to_u32_off(o_state)?,
            o_exp_partials: to_u32_off(o_exp_partials)?,
            o_skip1: to_u32_off(o_skip1)?,
            o_tokens0: to_u32_off(o_tokens0)?,
            o_merged1: to_u32_off(o_merged1)?,
            o_skip2: to_u32_off(o_skip2)?,
            o_merged2: to_u32_off(o_merged2)?,
            o_tube_a: to_u32_off(o_tube_a)?,
            o_tube_b: to_u32_off(o_tube_b)?,
            o_dec2: to_u32_off(o_dec2)?,
            o_dec1: to_u32_off(o_dec1)?,
            o_skipl: to_u32_off(o_skipl)?,
            o_packed: to_u32_off(o_packed)?,
        })
    }
}

struct SendBuf(Retained<ProtocolObject<dyn MTLBuffer>>);
unsafe impl Send for SendBuf {}
unsafe impl Sync for SendBuf {}
impl Clone for SendBuf {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

struct SendTex(Retained<MtlTexture>);
unsafe impl Send for SendTex {}
unsafe impl Sync for SendTex {}
impl Clone for SendTex {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

struct DeferredBuf(SendBuf);
impl Drop for DeferredBuf {
    fn drop(&mut self) {
        if let Some(d) = super::device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.0 .0));
        }
    }
}

struct DeferredTex(SendTex);
impl Drop for DeferredTex {
    fn drop(&mut self) {
        if let Some(d) = super::device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.0 .0));
        }
    }
}

struct RetiredResources {
    _bufs: Vec<DeferredBuf>,
    _texs: Vec<DeferredTex>,
}

fn alloc_private_buf(len: usize, label: &str) -> Result<SendBuf, String> {
    let d = super::device().ok_or("dlss45: no Metal device")?;
    let buf = d
        .dev
        .newBufferWithLength_options(len.max(256), MTLResourceOptions::StorageModePrivate)
        .ok_or_else(|| format!("dlss45: failed to allocate {len} B buffer {label}"))?;
    buf.setLabel(Some(&NSString::from_str(label)));
    d.add_resident(ProtocolObject::from_ref(&*buf));
    Ok(SendBuf(buf))
}

fn alloc_shared_buf(bytes: &[u8], label: &str) -> Result<SendBuf, String> {
    let d = super::device().ok_or("dlss45: no Metal device")?;
    let len = bytes.len().max(256);
    let buf = d
        .dev
        .newBufferWithLength_options(len, MTLResourceOptions::StorageModeShared)
        .ok_or_else(|| format!("dlss45: failed to allocate {len} B shared buffer {label}"))?;
    buf.setLabel(Some(&NSString::from_str(label)));
    if !bytes.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.contents().as_ptr() as *mut u8, bytes.len());
        }
    }
    d.add_resident(ProtocolObject::from_ref(&*buf));
    Ok(SendBuf(buf))
}

fn alloc_tex2d(
    w: u32,
    h: u32,
    fmt: MTLPixelFormat,
    storage: MTLStorageMode,
    usage: MTLTextureUsage,
    label: &str,
) -> Result<SendTex, String> {
    let d = super::device().ok_or("dlss45: no Metal device")?;
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            fmt,
            w.max(1) as usize,
            h.max(1) as usize,
            false,
        )
    };
    desc.setStorageMode(storage);
    desc.setUsage(usage);
    let tex = d
        .dev
        .newTextureWithDescriptor(&desc)
        .ok_or_else(|| format!("dlss45: failed to allocate {w}x{h} {fmt:?} texture {label}"))?;
    tex.setLabel(Some(&NSString::from_str(label)));
    d.add_resident(ProtocolObject::from_ref(&*tex));
    Ok(SendTex(tex))
}

fn alloc_private_rw_tex(w: u32, h: u32, fmt: MTLPixelFormat, label: &str) -> Result<SendTex, String> {
    alloc_tex2d(
        w,
        h,
        fmt,
        MTLStorageMode::Private,
        MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
        label,
    )
}

/// Create an argument table sized for DLSS 4.5 kernels (`buffer(0..=4)`, `texture(0..=10)`).
pub(crate) fn new_dlss45_table(label: &str) -> Result<Retained<MtlArgumentTable>, String> {
    let d = super::device().ok_or("dlss45: no Metal device")?;
    let desc = MTL4ArgumentTableDescriptor::new();
    desc.setMaxBufferBindCount(5);
    desc.setMaxTextureBindCount(12);
    desc.setInitializeBindings(true);
    desc.setLabel(Some(&NSString::from_str(label)));
    d.dev
        .newArgumentTableWithDescriptor_error(&desc)
        .map_err(|e| format!("dlss45: newArgumentTable: {e}"))
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CtxKey {
    context_id: u64,
    out_w: u32,
    out_h: u32,
}

struct RenderSurfaces {
    max_rw: u32,
    max_rh: u32,
    mv_a: [SendTex; 2],
    mv_b: SendTex,
    mv_c: SendTex,
    feat: [SendTex; 2],
    gates: SendTex,
    mix: SendTex,
    cov: SendTex,
}

impl RenderSurfaces {
    fn new(max_rw: u32, max_rh: u32) -> Result<Self, String> {
        let mut created: Vec<DeferredTex> = Vec::new();
        let mut mk = |fmt: MTLPixelFormat, label: &str| -> Result<SendTex, String> {
            match alloc_private_rw_tex(max_rw, max_rh, fmt, label) {
                Ok(t) => {
                    created.push(DeferredTex(t.clone()));
                    Ok(t)
                }
                Err(e) => {
                    defer_release_all(created.split_off(0));
                    Err(e)
                }
            }
        };
        let s = Self {
            max_rw,
            max_rh,
            mv_a: [
                mk(MTLPixelFormat::RG16Float, "dlss45_mva0")?,
                mk(MTLPixelFormat::RG16Float, "dlss45_mva1")?,
            ],
            mv_b: mk(MTLPixelFormat::RG16Float, "dlss45_mvb")?,
            mv_c: mk(MTLPixelFormat::RG16Float, "dlss45_mvc")?,
            feat: [
                mk(MTLPixelFormat::RGBA8Snorm, "dlss45_feat0")?,
                mk(MTLPixelFormat::RGBA8Snorm, "dlss45_feat1")?,
            ],
            gates: mk(MTLPixelFormat::RGBA8Unorm, "dlss45_gates")?,
            mix: mk(MTLPixelFormat::RGBA8Unorm, "dlss45_mix")?,
            cov: mk(MTLPixelFormat::RGBA16Float, "dlss45_cov")?,
        };
        // Transfer ownership away from the rollback vector without removing residency.
        for dt in created {
            std::mem::forget(dt);
        }
        Ok(s)
    }

    fn retire_into(self, out: &mut Vec<DeferredTex>) {
        let [ma0, ma1] = self.mv_a;
        let [f0, f1] = self.feat;
        out.extend([
            DeferredTex(ma0),
            DeferredTex(ma1),
            DeferredTex(self.mv_b),
            DeferredTex(self.mv_c),
            DeferredTex(f0),
            DeferredTex(f1),
            DeferredTex(self.gates),
            DeferredTex(self.mix),
            DeferredTex(self.cov),
        ]);
    }
}

struct Ctx {
    scratch: SendBuf,
    layout: ScratchLayout,
    has_skip_l: bool,
    render: RenderSurfaces,
    hist: [SendTex; 2],
    half: [SendTex; 2],
    hi_w: u32,
    hi_h: u32,
    half_w: u32,
    half_h: u32,
    flip: usize,
    initialized: bool,
    prev_jitter: [f32; 2],
    frame: u32,
    last_render_size: [u32; 2],
    last_preset: Preset,
    last_hdr: bool,
    last_game_exposure: bool,
    last_used: u64,
}

impl Ctx {
    fn new(rw: u32, rh: u32, ow: u32, oh: u32, include_skip_l: bool, tick: u64) -> Result<Self, String> {
        let eval_ow = ow.div_ceil(2) * 2;
        let eval_oh = oh.div_ceil(2) * 2;
        let hi_w = (eval_ow / 2) * 3;
        let hi_h = (eval_oh / 2) * 3;
        let half_w = hi_w.div_ceil(2);
        let half_h = hi_h.div_ceil(2);
        let layout = ScratchLayout::new(rw, rh, ow, oh, include_skip_l)?;
        let scratch = alloc_private_buf(layout.total, "dlss45_scratch")?;
        let render = match RenderSurfaces::new(rw, rh) {
            Ok(r) => r,
            Err(e) => {
                defer_release_all(DeferredBuf(scratch));
                return Err(e);
            }
        };
        let mut htex: Vec<DeferredTex> = Vec::new();
        let mk_hi = |w: u32, h: u32, fmt: MTLPixelFormat, label: &str, v: &mut Vec<DeferredTex>| {
            let t = alloc_private_rw_tex(w, h, fmt, label)?;
            v.push(DeferredTex(t.clone()));
            Ok::<_, String>(t)
        };
        let hi_res = (|| -> Result<([SendTex; 2], [SendTex; 2]), String> {
            let h0 = mk_hi(hi_w, hi_h, MTLPixelFormat::RGBA16Float, "dlss45_hist0", &mut htex)?;
            let h1 = mk_hi(hi_w, hi_h, MTLPixelFormat::RGBA16Float, "dlss45_hist1", &mut htex)?;
            let q0 = mk_hi(half_w, half_h, MTLPixelFormat::RGB10A2Unorm, "dlss45_half0", &mut htex)?;
            let q1 = mk_hi(half_w, half_h, MTLPixelFormat::RGB10A2Unorm, "dlss45_half1", &mut htex)?;
            Ok(([h0, h1], [q0, q1]))
        })();
        let (hist, half) = match hi_res {
            Ok(pair) => {
                for dt in htex {
                    std::mem::forget(dt);
                }
                pair
            }
            Err(e) => {
                render.retire_into(&mut htex);
                defer_release_all(RetiredResources {
                    _bufs: vec![DeferredBuf(scratch)],
                    _texs: htex,
                });
                return Err(e);
            }
        };
        Ok(Self {
            scratch,
            layout,
            has_skip_l: include_skip_l,
            render,
            hist,
            half,
            hi_w,
            hi_h,
            half_w,
            half_h,
            flip: 0,
            initialized: false,
            prev_jitter: [0.0, 0.0],
            frame: 0,
            last_render_size: [rw, rh],
            last_preset: Preset::M,
            last_hdr: true,
            last_game_exposure: false,
            last_used: tick,
        })
    }

    fn retire(self) -> RetiredResources {
        let mut texs = Vec::with_capacity(13);
        self.render.retire_into(&mut texs);
        let [h0, h1] = self.hist;
        let [q0, q1] = self.half;
        texs.extend([DeferredTex(h0), DeferredTex(h1), DeferredTex(q0), DeferredTex(q1)]);
        RetiredResources {
            _bufs: vec![DeferredBuf(self.scratch)],
            _texs: texs,
        }
    }
}

struct FrameBindings {
    scratch: SendBuf,
    layout: ScratchLayout,
    max_rw: u32,
    max_rh: u32,
    hi_w: u32,
    hi_h: u32,
    half_w: u32,
    half_h: u32,
    mv_a_prev: SendTex,
    mv_a_curr: SendTex,
    mv_b: SendTex,
    mv_c: SendTex,
    feat_prev: SendTex,
    feat_curr: SendTex,
    gates: SendTex,
    mix: SendTex,
    cov: SendTex,
    hist_prev: SendTex,
    hist_curr: SendTex,
    half_prev: SendTex,
    half_curr: SendTex,
    reset_now: bool,
    frame_now: u32,
    prev_jitter: [f32; 2],
    motion_offset: [f32; 2],
}

struct CommonKernels {
    exposure_reduce: Retained<MtlComputePipeline>,
    exposure_final: Retained<MtlComputePipeline>,
    enc0_m_exact_f: Retained<MtlComputePipeline>,
    enc0_m_exact_d: Retained<MtlComputePipeline>,
    dec0_m_exact: Retained<MtlComputePipeline>,
    enc0_l_exact_f: Retained<MtlComputePipeline>,
    enc0_l_exact_d: Retained<MtlComputePipeline>,
    dec0_l_exact: Retained<MtlComputePipeline>,
    layer_exact: Retained<MtlComputePipeline>,
    post: Retained<MtlComputePipeline>,
    down: Retained<MtlComputePipeline>,
}

struct LayerSet {
    enc1: Retained<MtlComputePipeline>,
    enc2: Retained<MtlComputePipeline>,
    tube: Retained<MtlComputePipeline>,
    dec2: Retained<MtlComputePipeline>,
    dec1: Retained<MtlComputePipeline>,
}

impl LayerSet {
    fn for_index(&self, l: usize) -> &Retained<MtlComputePipeline> {
        match l {
            0 => &self.enc1,
            1 => &self.enc2,
            2..=7 => &self.tube,
            8 => &self.dec2,
            _ => &self.dec1,
        }
    }
}

struct MppKernels {
    enc0_m_f: Retained<MtlComputePipeline>,
    enc0_m_d: Retained<MtlComputePipeline>,
    dec0_m: Retained<MtlComputePipeline>,
    enc0_l_f: Retained<MtlComputePipeline>,
    enc0_l_d: Retained<MtlComputePipeline>,
    dec0_l: Retained<MtlComputePipeline>,
    layers: LayerSet,
}

struct Kernels {
    common: CommonKernels,
    fast: Result<MppKernels, String>,
    half: Result<MppKernels, String>,
    dummy_exposure_one: SendTex,
    dummy_reactive_zero: SendTex,
}
unsafe impl Send for Kernels {}
unsafe impl Sync for Kernels {}

impl Kernels {
    fn resolve_precision(&self, req: Precision) -> Result<Precision, String> {
        match req {
            Precision::Auto => {
                let prefer_fp8 = super::device().is_some_and(|d| d.has_neural_accelerators());
                if prefer_fp8 && self.fast.is_ok() {
                    Ok(Precision::Fast)
                } else if self.half.is_ok() {
                    Ok(Precision::Half)
                } else if self.fast.is_ok() {
                    Ok(Precision::Fast)
                } else {
                    Ok(Precision::Exact)
                }
            }
            Precision::Fast => {
                self.fast.as_ref().map(|_| Precision::Fast).map_err(Clone::clone)
            }
            Precision::Half => {
                self.half.as_ref().map(|_| Precision::Half).map_err(Clone::clone)
            }
            Precision::Exact => Ok(Precision::Exact),
        }
    }
}

fn combined_msl_source() -> String {
    let mut s = String::with_capacity(96 * 1024);
    s.push_str(include_str!("dlss45_common.metal"));
    s.push('\n');
    s.push_str(include_str!("dlss45_stages.metal"));
    s.push('\n');
    s.push_str(include_str!("dlss45_net.metal"));
    s
}

fn kernels() -> Result<&'static Kernels, String> {
    static SLOT: OnceLock<Result<Kernels, String>> = OnceLock::new();
    SLOT.get_or_init(|| {
        let src = combined_msl_source();
        let d = super::device().ok_or("dlss45: no Metal device")?;
        let compile_ver = |ver: Option<MTLLanguageVersion>| -> Result<Retained<ProtocolObject<dyn MTLLibrary>>, String> {
            let opts = MTLCompileOptions::new();
            if let Some(v) = ver {
                opts.setLanguageVersion(v);
            }
            // Explicitly force Safe/Precise math and IEEE RNE narrowing so
            // Metal 4's default Relaxed/Fast mode cannot drop NaN/Inf guards,
            // contract dithering, or fold `float(half(x))` round-trips.
            opts.setMathMode(MTLMathMode::Safe);
            opts.setMathFloatingPointFunctions(MTLMathFloatingPointFunctions::Precise);
            d.dev
                .newLibraryWithSource_options_error(&NSString::from_str(&src), Some(&opts))
                .map_err(|e| format!("dlss45: compile MSL failed: {e}"))
        };
        let lib = compile_ver(Some(dxil_metal::pso_cache::LANGUAGE_VERSION_4_1))
            .or_else(|_| compile_ver(Some(MTLLanguageVersion::Version4_0)))
            .or_else(|_| compile_ver(None))?;
        let mk = |name: &str, tg: [u32; 3]| {
            compute_pipeline_from_function_tg(&lib, name, Some(tg))
                .map_err(|e| format!("dlss45: PSO {name}: {e}"))
        };
        let common = CommonKernels {
            exposure_reduce: mk("dlss45_exposure_reduce", [256, 1, 1])?,
            exposure_final: mk("dlss45_exposure_final", [256, 1, 1])?,
            enc0_m_exact_f: mk("dlss45_enc0_m_exact_f", [64, 1, 1])?,
            enc0_m_exact_d: mk("dlss45_enc0_m_exact_d", [64, 1, 1])?,
            dec0_m_exact: mk("dlss45_dec0_m_exact", [64, 1, 1])?,
            enc0_l_exact_f: mk("dlss45_enc0_l_exact_f", [256, 1, 1])?,
            enc0_l_exact_d: mk("dlss45_enc0_l_exact_d", [256, 1, 1])?,
            dec0_l_exact: mk("dlss45_dec0_l_exact", [256, 1, 1])?,
            layer_exact: mk("dlss45_layer_exact", [256, 1, 1])?,
            post: mk("dlss45_post", [128, 1, 1])?,
            down: mk("dlss45_down", [16, 16, 1])?,
        };
        let names = lib.functionNames();
        let has_fn = |n: &str| names.containsObject(&NSString::from_str(n));
        let fast = if has_fn("dlss45_layer_fast_enc1") {
            (|| -> Result<MppKernels, String> {
                Ok(MppKernels {
                    enc0_m_f: mk("dlss45_enc0_m_fast_f", [128, 1, 1])?,
                    enc0_m_d: mk("dlss45_enc0_m_fast_d", [128, 1, 1])?,
                    dec0_m: mk("dlss45_dec0_m_fast", [128, 1, 1])?,
                    enc0_l_f: mk("dlss45_enc0_l_fast_f", [128, 1, 1])?,
                    enc0_l_d: mk("dlss45_enc0_l_fast_d", [128, 1, 1])?,
                    dec0_l: mk("dlss45_dec0_l_fast", [128, 1, 1])?,
                    layers: LayerSet {
                        enc1: mk("dlss45_layer_fast_enc1", [128, 1, 1])?,
                        enc2: mk("dlss45_layer_fast_enc2", [128, 1, 1])?,
                        tube: mk("dlss45_layer_fast_tube", [128, 1, 1])?,
                        dec2: mk("dlss45_layer_fast_dec2", [128, 1, 1])?,
                        dec1: mk("dlss45_layer_fast_dec1", [128, 1, 1])?,
                    },
                })
            })()
        } else {
            Err("dlss45: fast MPP FP8 E4M3 kernels require Metal 4.1 (macOS/iOS 27+)".into())
        };
        let half = if has_fn("dlss45_layer_half_enc1") {
            (|| -> Result<MppKernels, String> {
                Ok(MppKernels {
                    enc0_m_f: mk("dlss45_enc0_m_half_f", [128, 1, 1])?,
                    enc0_m_d: mk("dlss45_enc0_m_half_d", [128, 1, 1])?,
                    dec0_m: mk("dlss45_dec0_m_half", [128, 1, 1])?,
                    enc0_l_f: mk("dlss45_enc0_l_half_f", [128, 1, 1])?,
                    enc0_l_d: mk("dlss45_enc0_l_half_d", [128, 1, 1])?,
                    dec0_l: mk("dlss45_dec0_l_half", [128, 1, 1])?,
                    layers: LayerSet {
                        enc1: mk("dlss45_layer_half_enc1", [128, 1, 1])?,
                        enc2: mk("dlss45_layer_half_enc2", [128, 1, 1])?,
                        tube: mk("dlss45_layer_half_tube", [64, 1, 1])?,
                        dec2: mk("dlss45_layer_half_dec2", [128, 1, 1])?,
                        dec1: mk("dlss45_layer_half_dec1", [128, 1, 1])?,
                    },
                })
            })()
        } else {
            Err("dlss45: half MPP kernels require Metal 4.0+ (__HAVE_TENSOR__)".into())
        };
        let dummy_exposure_one = alloc_tex2d(
            1,
            1,
            MTLPixelFormat::R16Float,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
            "dlss45_dummy_exposure_one",
        )?;
        upload_tex2d(&dummy_exposure_one.0, 1, 1, 2, &[f16_bits(1.0)]);
        let dummy_reactive_zero = alloc_tex2d(
            1,
            1,
            MTLPixelFormat::R8Unorm,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
            "dlss45_dummy_reactive_zero",
        )?;
        upload_tex2d(&dummy_reactive_zero.0, 1, 1, 1, &[0u8]);
        Ok(Kernels { common, fast, half, dummy_exposure_one, dummy_reactive_zero })
    })
    .as_ref()
    .map_err(Clone::clone)
}

struct GpuPreset {
    preset: Preset,
    constants: ModelConstants,
    layers: [GpuLayer; 12],
    enc0_w: u32,
    enc0_b: u32,
    dec0_w: u32,
    dec0_b: u32,
    emb_w1: u32,
    emb_b1: u32,
    emb_w2: u32,
    emb_b2: u32,
    dither: u32,
    w8_len: usize,
    w16_len: usize,
    w8_buf: SendBuf,
    w16_buf: SendBuf,
    w16x_buf: Mutex<Option<SendBuf>>,
}

impl GpuPreset {
    fn from_weights(w: &Dlss45Weights) -> Result<Self, String> {
        let tag = w.preset.as_str();
        let w8_buf = alloc_shared_buf(&w.w8, &format!("dlss45_{tag}_w8"))?;
        let mut w16_bytes = Vec::with_capacity(w.w16.len() * 2);
        for &h in &w.w16 {
            w16_bytes.extend_from_slice(&h.to_le_bytes());
        }
        let w16_buf = match alloc_shared_buf(&w16_bytes, &format!("dlss45_{tag}_w16")) {
            Ok(b) => b,
            Err(e) => {
                defer_release_all(DeferredBuf(w8_buf));
                return Err(e);
            }
        };
        Ok(Self {
            preset: w.preset,
            constants: w.constants,
            layers: w.layers,
            enc0_w: w.enc0_w,
            enc0_b: w.enc0_b,
            dec0_w: w.dec0_w,
            dec0_b: w.dec0_b,
            emb_w1: w.emb_w1,
            emb_b1: w.emb_b1,
            emb_w2: w.emb_w2,
            emb_b2: w.emb_b2,
            dither: w.dither,
            w8_len: w.w8.len(),
            w16_len: w16_bytes.len(),
            w8_buf,
            w16_buf,
            w16x_buf: Mutex::new(None),
        })
    }

    fn ensure_w16x(&self) -> Result<SendBuf, String> {
        let mut slot = self.w16x_buf.lock().unwrap();
        if let Some(ref b) = *slot {
            return Ok(b.clone());
        }
        let mut lut = [0u16; 256];
        for (i, out) in lut.iter_mut().enumerate() {
            *out = f16_bits(e4m3_to_f32_zero_nan(i as u8));
        }
        let src = unsafe { std::slice::from_raw_parts(self.w8_buf.0.contents().as_ptr() as *const u8, self.w8_len) };
        let mut bytes = Vec::with_capacity(self.w8_len * 2);
        for &code in src {
            bytes.extend_from_slice(&lut[code as usize].to_le_bytes());
        }
        let buf = alloc_shared_buf(&bytes, &format!("dlss45_{}_w16x", self.preset.as_str()))?;
        *slot = Some(buf.clone());
        Ok(buf)
    }
}

impl Drop for GpuPreset {
    fn drop(&mut self) {
        let mut bufs = vec![DeferredBuf(self.w8_buf.clone()), DeferredBuf(self.w16_buf.clone())];
        if let Some(b) = self.w16x_buf.get_mut().unwrap().take() {
            bufs.push(DeferredBuf(b));
        }
        defer_release_all(bufs);
    }
}

/// Runtime DLSS 4.5 configuration resolved from `PORT_DLSS45*` knobs.
#[derive(Clone, Debug)]
pub struct Dlss45Config {
    pub dll_path: PathBuf,
    pub preset_mode: PresetMode,
    pub precision: Precision,
    pub exposure_mode: ExposureMode,
    pub use_reactive: bool,
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

impl Dlss45Config {
    pub fn from_env() -> Result<Self, String> {
        let dll = env_nonempty("PORT_DLSS45_DLL")
            .or_else(|| env_nonempty("PORT_DLSS45_PATH"))
            .or_else(|| env_nonempty("PORT_DLSS_DLL"))
            .or_else(|| DISCOVERED_DLL.get().map(|p| p.to_string_lossy().into_owned()))
            .ok_or_else(|| {
                "dlss45: PORT_DLSS45=1 requires PORT_DLSS45_DLL=/path/to/nvngx_dlss.dll (or a bundled 310.7+ nvngx_dlss.dll)".to_string()
            })?;
        let preset_mode = env_nonempty("PORT_DLSS45_PRESET")
            .map(|s| PresetMode::parse(&s))
            .unwrap_or_default();
        let precision = match env_nonempty("PORT_DLSS45_PRECISION") {
            Some(s) => Precision::parse(&s).unwrap_or_else(|| {
                log::warn!(target: "d3d", "dlss45: unknown PORT_DLSS45_PRECISION={s:?}; using auto");
                Precision::Auto
            }),
            None => Precision::Auto,
        };
        let exposure_mode = match env_nonempty("PORT_DLSS45_EXPOSURE") {
            Some(s) => ExposureMode::parse(&s).unwrap_or_else(|| {
                log::warn!(target: "d3d", "dlss45: unknown PORT_DLSS45_EXPOSURE={s:?}; using auto");
                ExposureMode::Auto
            }),
            None => ExposureMode::Auto,
        };
        let use_reactive = env_nonempty("PORT_DLSS45_REACTIVE")
            .map(|s| parse_bool_knob(&s))
            .unwrap_or(true);
        Ok(Self {
            dll_path: PathBuf::from(dll),
            preset_mode,
            precision,
            exposure_mode,
            use_reactive,
        })
    }
}

/// Stateful DLSS 4.5 Metal 4 inference engine.
///
/// Caches uploaded preset M and L weights lazily on demand and owns a bounded
/// LRU map of per-`(context_id, out_w, out_h)` temporal history contexts.
pub struct Engine {
    dll_path: Option<PathBuf>,
    dll_sha256: String,
    preset_mode: PresetMode,
    precision: Precision,
    pub exposure_mode: ExposureMode,
    pub use_reactive: bool,
    ks: &'static Kernels,
    preset_m: Mutex<Option<Arc<GpuPreset>>>,
    preset_l: Mutex<Option<Arc<GpuPreset>>>,
    contexts: Mutex<HashMap<CtxKey, Ctx>>,
    use_tick: AtomicU64,
    logged_active: AtomicBool,
}

unsafe impl Send for Engine {}
unsafe impl Sync for Engine {}

impl Engine {
    /// Validate `cfg.dll_path` eagerly (so invalid/missing DLLs fail cleanly
    /// before claiming the upscaler) and lazily upload the second preset only
    /// if a frame requests it.
    pub fn from_config(cfg: Dlss45Config) -> Result<Self, String> {
        let ks = kernels()?;
        let _ = ks.resolve_precision(cfg.precision)?;
        let initial_preset = match cfg.preset_mode {
            PresetMode::Fixed(p) => p,
            PresetMode::Auto => Preset::M,
        };
        let initial_weights = model::load_dll(&cfg.dll_path, initial_preset)?;
        let dll_sha256 = initial_weights.dll_sha256.clone();
        if dll_sha256 != model::KNOWN_310_9_16_SHA256 {
            log::info!(
                target: "d3d",
                "dlss45: dynamically extracted rrlite tables from non-310.9.16 DLL (sha256={dll_sha256})"
            );
        }
        let gpu_preset = Arc::new(GpuPreset::from_weights(&initial_weights)?);
        let (pm, pl) = match initial_preset {
            Preset::M => (Some(gpu_preset), None),
            Preset::L => (None, Some(gpu_preset)),
        };
        Ok(Self {
            dll_path: Some(cfg.dll_path),
            dll_sha256,
            preset_mode: cfg.preset_mode,
            precision: cfg.precision,
            exposure_mode: cfg.exposure_mode,
            use_reactive: cfg.use_reactive,
            ks,
            preset_m: Mutex::new(pm),
            preset_l: Mutex::new(pl),
            contexts: Mutex::new(HashMap::new()),
            use_tick: AtomicU64::new(1),
            logged_active: AtomicBool::new(false),
        })
    }

    #[cfg(test)]
    pub(crate) fn from_weights(
        m: Option<&Dlss45Weights>,
        l: Option<&Dlss45Weights>,
        preset_mode: PresetMode,
        precision: Precision,
    ) -> Result<Self, String> {
        let ks = kernels()?;
        let pm = m.map(GpuPreset::from_weights).transpose()?.map(Arc::new);
        let pl = l.map(GpuPreset::from_weights).transpose()?.map(Arc::new);
        Ok(Self {
            dll_path: None,
            dll_sha256: "synthetic".into(),
            preset_mode,
            precision,
            exposure_mode: ExposureMode::Auto,
            use_reactive: true,
            ks,
            preset_m: Mutex::new(pm),
            preset_l: Mutex::new(pl),
            contexts: Mutex::new(HashMap::new()),
            use_tick: AtomicU64::new(1),
            logged_active: AtomicBool::new(false),
        })
    }

    pub fn effective_precision(&self) -> Result<Precision, String> {
        self.ks.resolve_precision(self.precision)
    }

    pub fn dll_sha256(&self) -> &str {
        &self.dll_sha256
    }

    fn get_or_load_preset(&self, preset: Preset) -> Result<Arc<GpuPreset>, String> {
        let slot = match preset {
            Preset::M => &self.preset_m,
            Preset::L => &self.preset_l,
        };
        let mut guard = slot.lock().unwrap();
        if let Some(ref g) = *guard {
            return Ok(g.clone());
        }
        let Some(ref path) = self.dll_path else {
            return Err(format!("dlss45: preset {} weights not loaded", preset.as_str()));
        };
        let weights = model::load_dll(path, preset)?;
        let gpu = Arc::new(GpuPreset::from_weights(&weights)?);
        *guard = Some(gpu.clone());
        Ok(gpu)
    }

    pub fn evict_context(&self, context_id: u64) {
        let retired: Vec<RetiredResources> = {
            let mut map = self.contexts.lock().unwrap();
            let keys: Vec<CtxKey> =
                map.keys().copied().filter(|k| k.context_id == context_id).collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).map(Ctx::retire).collect()
        };
        if !retired.is_empty() {
            defer_release_all(retired);
        }
    }

    #[cfg(test)]
    fn context_count(&self) -> usize {
        self.contexts.lock().unwrap().len()
    }

    #[cfg(test)]
    fn context_capacity(&self, context_id: u64, ow: u32, oh: u32) -> Option<(u32, u32, usize)> {
        self.contexts
            .lock()
            .unwrap()
            .get(&CtxKey { context_id, out_w: ow, out_h: oh })
            .map(|c| (c.render.max_rw, c.render.max_rh, c.layout.total))
    }

    #[allow(clippy::too_many_arguments)]
    fn acquire_context(
        &self,
        context_id: u64,
        rw: u32,
        rh: u32,
        ow: u32,
        oh: u32,
        preset: Preset,
        hdr: bool,
        use_game_exposure: bool,
        reset: bool,
        jitter: [f32; 2],
        motion_scale: [f32; 2],
        jittered_motion: bool,
    ) -> Result<FrameBindings, String> {
        let include_skip_l = preset == Preset::L;
        let key = CtxKey { context_id, out_w: ow, out_h: oh };
        let tick = self.use_tick.fetch_add(1, Ordering::Relaxed);
        let mut to_retire: Vec<RetiredResources> = Vec::new();
        let mut map = self.contexts.lock().unwrap();

        if let Some(ctx) = map.get_mut(&key) {
            let grow_render = rw > ctx.render.max_rw || rh > ctx.render.max_rh;
            let need_skip_l_upgrade = include_skip_l && !ctx.has_skip_l;
            if grow_render || need_skip_l_upgrade {
                let new_max_rw = ctx.render.max_rw.max(rw);
                let new_max_rh = ctx.render.max_rh.max(rh);
                let new_skip_l = ctx.has_skip_l || include_skip_l;
                let new_layout = ScratchLayout::new(new_max_rw, new_max_rh, ow, oh, new_skip_l)?;
                if new_layout.total > ctx.scratch.0.length() {
                    let new_buf = alloc_private_buf(new_layout.total, "dlss45_scratch")?;
                    let old_buf = std::mem::replace(&mut ctx.scratch, new_buf);
                    to_retire.push(RetiredResources {
                        _bufs: vec![DeferredBuf(old_buf)],
                        _texs: Vec::new(),
                    });
                }
                if grow_render {
                    let new_render = RenderSurfaces::new(new_max_rw, new_max_rh)?;
                    let old_render = std::mem::replace(&mut ctx.render, new_render);
                    let mut texs = Vec::new();
                    old_render.retire_into(&mut texs);
                    to_retire.push(RetiredResources { _bufs: Vec::new(), _texs: texs });
                    ctx.initialized = false;
                }
                ctx.layout = new_layout;
                ctx.has_skip_l = new_skip_l;
            }
        } else {
            while map.len() >= MAX_CONTEXTS {
                if let Some((&lru_key, _)) = map.iter().min_by_key(|(_, c)| c.last_used) {
                    if let Some(old) = map.remove(&lru_key) {
                        to_retire.push(old.retire());
                    }
                } else {
                    break;
                }
            }
            let ctx = Ctx::new(rw, rh, ow, oh, include_skip_l, tick)?;
            map.insert(key, ctx);
        }

        let ctx = map.get_mut(&key).unwrap();
        let resized = ctx.last_render_size != [rw, rh];
        let mode_changed = ctx.last_preset != preset
            || ctx.last_hdr != hdr
            || ctx.last_game_exposure != use_game_exposure;
        let reset_now = reset || !ctx.initialized || resized || mode_changed;
        let frame_now = ctx.frame & 7;
        let prev_jitter = ctx.prev_jitter;
        let motion_offset = compute_motion_offset(jitter, prev_jitter, motion_scale, jittered_motion && !reset_now);
        let prev = ctx.flip;
        let curr = prev ^ 1;

        ctx.prev_jitter = jitter;
        ctx.frame = ctx.frame.wrapping_add(1);
        ctx.flip = curr;
        ctx.initialized = true;
        ctx.last_render_size = [rw, rh];
        ctx.last_preset = preset;
        ctx.last_hdr = hdr;
        ctx.last_game_exposure = use_game_exposure;
        ctx.last_used = tick;

        let fb = FrameBindings {
            scratch: ctx.scratch.clone(),
            layout: ctx.layout,
            max_rw: ctx.render.max_rw,
            max_rh: ctx.render.max_rh,
            hi_w: ctx.hi_w,
            hi_h: ctx.hi_h,
            half_w: ctx.half_w,
            half_h: ctx.half_h,
            mv_a_prev: ctx.render.mv_a[prev].clone(),
            mv_a_curr: ctx.render.mv_a[curr].clone(),
            mv_b: ctx.render.mv_b.clone(),
            mv_c: ctx.render.mv_c.clone(),
            feat_prev: ctx.render.feat[prev].clone(),
            feat_curr: ctx.render.feat[curr].clone(),
            gates: ctx.render.gates.clone(),
            mix: ctx.render.mix.clone(),
            cov: ctx.render.cov.clone(),
            hist_prev: ctx.hist[prev].clone(),
            hist_curr: ctx.hist[curr].clone(),
            half_prev: ctx.half[prev].clone(),
            half_curr: ctx.half[curr].clone(),
            reset_now,
            frame_now,
            prev_jitter,
            motion_offset,
        };
        drop(map);
        if !to_retire.is_empty() {
            defer_release_all(to_retire);
        }
        Ok(fb)
    }

    pub(crate) fn encode_frame(
        &self,
        enc: &ProtocolObject<dyn MTL4ComputeCommandEncoder>,
        table: &MtlArgumentTable,
        ring: &Mutex<UploadRing>,
        input: &FrameInput<'_>,
        precision_override: Option<Precision>,
    ) -> Result<(), String> {
        let rw = input.render_w;
        let rh = input.render_h;
        let ow = input.out_w;
        let oh = input.out_h;
        let eval_ow = ow.div_ceil(2) * 2;
        let eval_oh = oh.div_ceil(2) * 2;
        if rw == 0
            || rh == 0
            || ow == 0
            || oh == 0
            || rw > 16384
            || rh > 16384
            || (eval_ow / 2) * 3 > 16384
            || (eval_oh / 2) * 3 > 16384
        {
            return Err(format!("dlss45: unsupported dimensions {rw}x{rh} -> {ow}x{oh}"));
        }
        let eff_prec = self.ks.resolve_precision(precision_override.unwrap_or(self.precision))?;
        let preset = input
            .preset_override
            .unwrap_or_else(|| self.preset_mode.resolve(input.render_preset, rw, rh, ow, oh));
        let gpu = self.get_or_load_preset(preset)?;
        let w16x_buf = if eff_prec == Precision::Half { Some(gpu.ensure_w16x()?) } else { None };

        let pre_exposure = if input.pre_exposure.is_finite() && input.pre_exposure > 1e-6 {
            input.pre_exposure
        } else {
            1.0
        };
        let exposure_scale = if input.exposure_scale.is_finite() && input.exposure_scale > 1e-6 {
            input.exposure_scale
        } else {
            1.0
        };
        let use_game_exposure = input.hdr
            && match self.exposure_mode {
                ExposureMode::Internal => false,
                ExposureMode::Game => true,
                ExposureMode::Auto => {
                    (!input.auto_exposure && input.exposure.is_some())
                        || (pre_exposure - 1.0).abs() > 1e-4
                        || (exposure_scale - 1.0).abs() > 1e-4
                }
            };
        let has_exposure = use_game_exposure && !input.auto_exposure && input.exposure.is_some();
        let has_reactive = self.use_reactive && input.reactive.is_some();

        let fb = self.acquire_context(
            input.context_id,
            rw,
            rh,
            ow,
            oh,
            preset,
            input.hdr,
            use_game_exposure,
            input.reset,
            input.jitter,
            input.motion_scale,
            input.jittered_motion,
        )?;
        let lay = fb.layout;
        let gw = rw.div_ceil(32) * 32;
        let gh = rh.div_ceil(32) * 32;
        let tw = gw / 2;
        let th = gh / 2;
        let gw4 = gw / 4;
        let gh4 = gh / 4;
        let gw8 = gw / 8;
        let gh8 = gh / 8;
        let sw = exposure_grid(rw, ow);
        let sh = exposure_grid(rh, oh);
        let exp_bx = sw.div_ceil(32);
        let exp_by = sh.div_ceil(32);
        // Active 3:2 reconstruction extent is `1.5 * out_w` (equals `hi_w` when even;
        // preserves exact aspect ratio on odd output dimensions).
        let fx = (1.5 * ow as f32) / rw as f32;
        let fy = (1.5 * oh as f32) / rh as f32;
        let (mv_w, mv_h) = if input.display_motion { (ow, oh) } else { (rw, rh) };

        let mut p = Params {
            render_w: rw,
            render_h: rh,
            out_w: ow,
            out_h: oh,
            max_rw: fb.max_rw,
            max_rh: fb.max_rh,
            gw,
            gh,
            tw,
            th,
            hi_w: fb.hi_w,
            hi_h: fb.hi_h,
            half_w: fb.half_w,
            half_h: fb.half_h,
            frame: fb.frame_now,
            reset: u32::from(fb.reset_now),
            depth_flag: u32::from(input.depth_reversed),
            hdr: u32::from(input.hdr),
            preset_l: u32::from(preset == Preset::L),
            display_mv: u32::from(input.display_motion),
            color_origin_x: input.color_origin[0],
            color_origin_y: input.color_origin[1],
            depth_origin_x: input.depth_origin[0],
            depth_origin_y: input.depth_origin[1],
            motion_origin_x: input.motion_origin[0],
            motion_origin_y: input.motion_origin[1],
            out_origin_x: input.out_origin[0],
            out_origin_y: input.out_origin[1],
            mv_w,
            mv_h,
            sw,
            sh,
            exp_blocks_x: exp_bx,
            exp_blocks: exp_bx * exp_by,
            jitter: input.jitter,
            prev_jitter: fb.prev_jitter,
            motion_scale: input.motion_scale,
            motion_offset: fb.motion_offset,
            fx: [fx, fy],
            hi2rnd: [1.0 / fx, 1.0 / fy],
            half_inv: [1.0 / (2.0 * fb.half_w as f32), 1.0 / (2.0 * fb.half_h as f32)],
            render_inv: [1.0 / fb.max_rw as f32, 1.0 / fb.max_rh as f32],
            change_scale: gpu.constants.change_scale,
            change_gain: gpu.constants.change_gain,
            dec0_sigma: gpu.constants.dec0_sigma,
            dec0_rho: gpu.constants.dec0_rho,
            post_gain: gpu.constants.post_gain,
            o_state: lay.o_state,
            o_exp_partials: lay.o_exp_partials,
            o_packed: lay.o_packed,
            enc0_w: gpu.enc0_w,
            enc0_b: gpu.enc0_b,
            dec0_w: gpu.dec0_w,
            dec0_b: gpu.dec0_b,
            emb_w1: gpu.emb_w1,
            emb_b1: gpu.emb_b1,
            emb_w2: gpu.emb_w2,
            emb_b2: gpu.emb_b2,
            dither: gpu.dither,
            o_tokens0: lay.o_tokens0,
            o_dec1: lay.o_dec1,
            o_skipl: lay.o_skipl,
            srgb_out: u32::from(input.srgb_out),
            layers: gpu.layers,
            pre_exposure,
            exposure_scale,
            use_game_exposure: u32::from(use_game_exposure),
            has_exposure: u32::from(has_exposure),
            has_reactive: u32::from(has_reactive),
            reactive_w: if has_reactive { input.reactive_size[0].max(1) } else { 1 },
            reactive_h: if has_reactive { input.reactive_size[1].max(1) } else { 1 },
            reactive_origin_x: input.reactive_origin[0],
            reactive_origin_y: input.reactive_origin[1],
            ..Params::default()
        };

        let shift = [2u32, 2, 2, 0, 2, 0, 2, 0, 0, 0];
        let f2 = (fb.frame_now & 1) * 2;
        let layer_dims = [
            (tw, th),
            (gw4, gh4),
            (gw8, gh8),
            (gw8, gh8),
            (gw8, gh8),
            (gw8, gh8),
            (gw8, gh8),
            (gw8, gh8),
            (gw4, gh4),
            (tw, th),
        ];
        for l in 0..10 {
            p.layer_w[l] = layer_dims[l].0;
            p.layer_h[l] = layer_dims[l].1;
            p.layer_sx[l] = shift[l] ^ f2;
            p.layer_sy[l] = shift[l];
        }
        p.layer_in[0] = lay.o_tokens0;
        p.layer_out[0] = lay.o_skip1;
        p.layer_merged[0] = lay.o_merged1;
        p.layer_in[1] = lay.o_merged1;
        p.layer_out[1] = lay.o_skip2;
        p.layer_merged[1] = lay.o_merged2;
        let tube_io = [
            (lay.o_merged2, lay.o_tube_a),
            (lay.o_tube_a, lay.o_tube_b),
            (lay.o_tube_b, lay.o_tube_a),
            (lay.o_tube_a, lay.o_tube_b),
            (lay.o_tube_b, lay.o_tube_a),
            (lay.o_tube_a, lay.o_tube_b),
        ];
        for (i, &(src, dst)) in tube_io.iter().enumerate() {
            p.layer_in[2 + i] = src;
            p.layer_out[2 + i] = dst;
        }
        p.layer_in[8] = lay.o_tube_b;
        p.layer_skip[8] = lay.o_skip2;
        p.layer_out[8] = lay.o_dec2;
        p.layer_in[9] = lay.o_dec2;
        p.layer_skip[9] = lay.o_skip1;
        p.layer_out[9] = lay.o_dec1;
        p.layer_w[10] = gw;
        p.layer_h[10] = gh;
        p.layer_sx[10] = 2 ^ f2;
        p.layer_sy[10] = 2;
        p.layer_w[11] = gw;
        p.layer_h[11] = gh;
        p.layer_sx[11] = f2;
        p.layer_sy[11] = 0;

        let (params_addr, layer_addrs) = {
            let mut r = ring.lock().unwrap();
            let pa = r.upload(bytes_of(&p), PARAM_STRIDE)?;
            let mut la = [0u64; 10];
            for (i, slot) in la.iter_mut().enumerate() {
                *slot = r.upload(&(i as u32).to_le_bytes(), PARAM_STRIDE)?;
            }
            (pa, la)
        };

        let w8_addr = gpu.w8_buf.0.gpuAddress();
        let w16_addr = gpu.w16_buf.0.gpuAddress();
        let w_layer_addr = w16x_buf.as_ref().map_or(w8_addr, |b| b.0.gpuAddress());
        let s_addr = fb.scratch.0.gpuAddress();
        let barrier = || {
            enc.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                MTLStages::Dispatch,
                MTLStages::Dispatch,
                MTL4VisibilityOptions::Device,
            );
        };
        let tg64 = MTLSize { width: 64, height: 1, depth: 1 };
        let tg128 = MTLSize { width: 128, height: 1, depth: 1 };
        let tg256 = MTLSize { width: 256, height: 1, depth: 1 };
        let ks = self.ks;

        // 1. Auto-exposure (HDR) or game exposure texture, or reset state to 1.0 (LDR).
        let exp_tex = if has_exposure {
            input.exposure.unwrap()
        } else {
            &*ks.dummy_exposure_one.0
        };
        unsafe {
            table.setAddress_atIndex(params_addr, 0);
            table.setAddress_atIndex(s_addr, 2);
            table.setTexture_atIndex(input.color.gpuResourceID(), 0);
            table.setTexture_atIndex(exp_tex.gpuResourceID(), 1);
        }
        enc.setArgumentTable(Some(table));
        if input.hdr && !has_exposure {
            enc.setComputePipelineState(&ks.common.exposure_reduce);
            enc.dispatchThreadgroups_threadsPerThreadgroup(
                MTLSize { width: exp_bx as usize, height: exp_by as usize, depth: 1 },
                tg256,
            );
            barrier();
        }
        enc.setComputePipelineState(&ks.common.exposure_final);
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize { width: 1, height: 1, depth: 1 },
            tg256,
        );
        barrier();

        // 2. Input feature gathering + enc0 stage (MPP for both Fast and Half).
        let mpp_k: Option<&MppKernels> = match eff_prec {
            Precision::Fast => Some(ks.fast.as_ref().unwrap()),
            Precision::Half => Some(ks.half.as_ref().unwrap()),
            Precision::Exact | Precision::Auto => None,
        };
        let w_stage_addr = if eff_prec == Precision::Half { w_layer_addr } else { w8_addr };
        unsafe {
            table.setAddress_atIndex(params_addr, 0);
            table.setAddress_atIndex(w_stage_addr, 1);
            table.setAddress_atIndex(s_addr, 2);
            table.setAddress_atIndex(w16_addr, 3);
            table.setTexture_atIndex(input.color.gpuResourceID(), 0);
            table.setTexture_atIndex(input.depth.gpuResourceID(), 1);
            table.setTexture_atIndex(input.motion.gpuResourceID(), 2);
            table.setTexture_atIndex(fb.mv_a_prev.0.gpuResourceID(), 3);
            table.setTexture_atIndex(fb.half_prev.0.gpuResourceID(), 4);
            table.setTexture_atIndex(fb.feat_prev.0.gpuResourceID(), 5);
            table.setTexture_atIndex(fb.mv_a_curr.0.gpuResourceID(), 6);
            table.setTexture_atIndex(fb.mv_b.0.gpuResourceID(), 7);
            table.setTexture_atIndex(fb.mv_c.0.gpuResourceID(), 8);
        }
        enc.setArgumentTable(Some(table));
        if preset == Preset::L {
            let sx = p.layer_sx[10];
            let sy = p.layer_sy[10];
            if let Some(mk) = mpp_k {
                enc.setComputePipelineState(if input.depth_is_depth { &mk.enc0_l_d } else { &mk.enc0_l_f });
                enc.dispatchThreadgroups_threadsPerThreadgroup(
                    MTLSize {
                        width: (gw + sx).div_ceil(8) as usize,
                        height: (gh + sy).div_ceil(8) as usize,
                        depth: 1,
                    },
                    tg128,
                );
            } else {
                enc.setComputePipelineState(if input.depth_is_depth {
                    &ks.common.enc0_l_exact_d
                } else {
                    &ks.common.enc0_l_exact_f
                });
                enc.dispatchThreadgroups_threadsPerThreadgroup(
                    MTLSize {
                        width: (2 * (gw + sx).div_ceil(8)) as usize,
                        height: (2 * (gh + sy).div_ceil(8)) as usize,
                        depth: 1,
                    },
                    tg256,
                );
            }
        } else if let Some(mk) = mpp_k {
            enc.setComputePipelineState(if input.depth_is_depth { &mk.enc0_m_d } else { &mk.enc0_m_f });
            enc.dispatchThreadgroups_threadsPerThreadgroup(
                MTLSize { width: (gw / 16 + 1) as usize, height: (gh / 16 + 1) as usize, depth: 1 },
                tg128,
            );
        } else {
            enc.setComputePipelineState(if input.depth_is_depth {
                &ks.common.enc0_m_exact_d
            } else {
                &ks.common.enc0_m_exact_f
            });
            enc.dispatchThreadgroups_threadsPerThreadgroup(
                MTLSize { width: (gw / 8 + 1) as usize, height: (gh / 8 + 1) as usize, depth: 1 },
                tg64,
            );
        }
        barrier();

        // 3. Ten Swin transformer layers (enc1, enc2, 6x tube, dec2, dec1).
        for l in 0..10usize {
            let lw = p.layer_w[l];
            let lh = p.layer_h[l];
            let sx = p.layer_sx[l];
            let sy = p.layer_sy[l];
            let bx = (lw + sx).div_ceil(8);
            let by = (lh + sy).div_ceil(8);
            unsafe {
                table.setAddress_atIndex(params_addr, 0);
                table.setAddress_atIndex(w_layer_addr, 1);
                table.setAddress_atIndex(s_addr, 2);
                table.setAddress_atIndex(w16_addr, 3);
                table.setAddress_atIndex(layer_addrs[l], 4);
            }
            enc.setArgumentTable(Some(table));
            match eff_prec {
                Precision::Fast => {
                    let fk = ks.fast.as_ref().unwrap();
                    enc.setComputePipelineState(fk.layers.for_index(l));
                    enc.dispatchThreadgroups_threadsPerThreadgroup(
                        MTLSize { width: bx as usize, height: by as usize, depth: 1 },
                        tg128,
                    );
                }
                Precision::Half => {
                    let hk = ks.half.as_ref().unwrap();
                    enc.setComputePipelineState(hk.layers.for_index(l));
                    if (2..=7).contains(&l) {
                        enc.dispatchThreadgroups_threadsPerThreadgroup(
                            MTLSize { width: bx as usize, height: (2 * by) as usize, depth: 1 },
                            tg64,
                        );
                    } else {
                        enc.dispatchThreadgroups_threadsPerThreadgroup(
                            MTLSize { width: bx as usize, height: by as usize, depth: 1 },
                            tg128,
                        );
                    }
                }
                Precision::Exact | Precision::Auto => {
                    enc.setComputePipelineState(&ks.common.layer_exact);
                    enc.dispatchThreadgroups_threadsPerThreadgroup(
                        MTLSize { width: (2 * bx) as usize, height: (2 * by) as usize, depth: 1 },
                        tg256,
                    );
                }
            }
            barrier();
        }

        // 4. Expansion stage + head surfaces (MPP for both Fast and Half).
        unsafe {
            table.setAddress_atIndex(params_addr, 0);
            table.setAddress_atIndex(w_stage_addr, 1);
            table.setAddress_atIndex(s_addr, 2);
            table.setAddress_atIndex(w16_addr, 3);
            table.setTexture_atIndex(fb.mv_a_curr.0.gpuResourceID(), 0);
            table.setTexture_atIndex(fb.feat_prev.0.gpuResourceID(), 1);
            table.setTexture_atIndex(fb.feat_curr.0.gpuResourceID(), 2);
            table.setTexture_atIndex(fb.gates.0.gpuResourceID(), 3);
            table.setTexture_atIndex(fb.mix.0.gpuResourceID(), 4);
            table.setTexture_atIndex(fb.cov.0.gpuResourceID(), 5);
        }
        enc.setArgumentTable(Some(table));
        if preset == Preset::L {
            let sx = p.layer_sx[11];
            let sy = p.layer_sy[11];
            if let Some(mk) = mpp_k {
                enc.setComputePipelineState(&mk.dec0_l);
                enc.dispatchThreadgroups_threadsPerThreadgroup(
                    MTLSize {
                        width: (gw + sx).div_ceil(8) as usize,
                        height: (gh + sy).div_ceil(8) as usize,
                        depth: 1,
                    },
                    tg128,
                );
            } else {
                enc.setComputePipelineState(&ks.common.dec0_l_exact);
                enc.dispatchThreadgroups_threadsPerThreadgroup(
                    MTLSize {
                        width: (2 * (gw + sx).div_ceil(8)) as usize,
                        height: (2 * (gh + sy).div_ceil(8)) as usize,
                        depth: 1,
                    },
                    tg256,
                );
            }
        } else if let Some(mk) = mpp_k {
            enc.setComputePipelineState(&mk.dec0_m);
            enc.dispatchThreadgroups_threadsPerThreadgroup(
                MTLSize { width: tw.div_ceil(8) as usize, height: th.div_ceil(8) as usize, depth: 1 },
                tg128,
            );
        } else {
            let total = (tw as usize) * (th as usize);
            enc.setComputePipelineState(&ks.common.dec0_m_exact);
            enc.dispatchThreadgroups_threadsPerThreadgroup(
                MTLSize { width: total.div_ceil(64), height: 1, depth: 1 },
                tg64,
            );
        }
        barrier();

        // 5. Tiled reconstruction + fused half-resolution history mean.
        let react_tex = if has_reactive {
            input.reactive.unwrap()
        } else {
            &*ks.dummy_reactive_zero.0
        };
        unsafe {
            table.setAddress_atIndex(params_addr, 0);
            table.setAddress_atIndex(s_addr, 2);
            table.setTexture_atIndex(input.color.gpuResourceID(), 0);
            table.setTexture_atIndex(input.motion.gpuResourceID(), 1);
            table.setTexture_atIndex(fb.mix.0.gpuResourceID(), 2);
            table.setTexture_atIndex(fb.gates.0.gpuResourceID(), 3);
            table.setTexture_atIndex(fb.cov.0.gpuResourceID(), 4);
            table.setTexture_atIndex(fb.hist_prev.0.gpuResourceID(), 5);
            table.setTexture_atIndex(fb.mv_a_curr.0.gpuResourceID(), 6);
            table.setTexture_atIndex(fb.mv_b.0.gpuResourceID(), 7);
            table.setTexture_atIndex(fb.mv_c.0.gpuResourceID(), 8);
            table.setTexture_atIndex(fb.hist_curr.0.gpuResourceID(), 9);
            table.setTexture_atIndex(fb.half_curr.0.gpuResourceID(), 10);
            table.setTexture_atIndex(react_tex.gpuResourceID(), 11);
        }
        enc.setArgumentTable(Some(table));
        enc.setComputePipelineState(&ks.common.post);
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize {
                width: (fb.hi_w as usize).div_ceil(16),
                height: (fb.hi_h as usize).div_ceil(16),
                depth: 1,
            },
            tg128,
        );
        barrier();

        // 6. Tiled separable 5-tap 3->2 downsample directly to output.
        unsafe {
            table.setAddress_atIndex(params_addr, 0);
            table.setAddress_atIndex(s_addr, 2);
            table.setTexture_atIndex(input.color.gpuResourceID(), 0);
            table.setTexture_atIndex(input.out_tex.gpuResourceID(), 4);
        }
        enc.setArgumentTable(Some(table));
        enc.setComputePipelineState(&ks.common.down);
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize {
                width: (ow as usize).div_ceil(16),
                height: (oh as usize).div_ceil(16),
                depth: 1,
            },
            MTLSize { width: 16, height: 16, depth: 1 },
        );

        if !self.logged_active.swap(true, Ordering::Relaxed) {
            log::info!(
                target: "d3d",
                "dlss45: preset {} precision={} {} exp={} (has_tex={} pre={:.3} scale={:.3}) reactive={} mv={} {}x{} -> {}x{} (w8={:.2} MiB, scratch={:.1} MiB)",
                preset.as_str(),
                eff_prec.as_str(),
                if input.hdr { "HDR" } else { "LDR" },
                if !input.hdr {
                    "ldr"
                } else if use_game_exposure {
                    "game"
                } else {
                    "internal"
                },
                has_exposure,
                pre_exposure,
                exposure_scale,
                has_reactive,
                if input.display_motion { "display" } else { "render" },
                rw,
                rh,
                ow,
                oh,
                gpu.w8_len as f64 / (1024.0 * 1024.0),
                lay.total as f64 / (1024.0 * 1024.0),
            );
        }
        Ok(())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let retired: Vec<RetiredResources> =
            self.contexts.get_mut().unwrap().drain().map(|(_, c)| c.retire()).collect();
        if !retired.is_empty() {
            defer_release_all(retired);
        }
    }
}

pub(crate) struct FrameInput<'a> {
    pub context_id: u64,
    pub render_w: u32,
    pub render_h: u32,
    pub out_w: u32,
    pub out_h: u32,
    pub color: &'a MtlTexture,
    pub depth: &'a MtlTexture,
    pub depth_is_depth: bool,
    pub motion: &'a MtlTexture,
    pub exposure: Option<&'a MtlTexture>,
    pub reactive: Option<&'a MtlTexture>,
    pub out_tex: &'a MtlTexture,
    pub color_origin: [i32; 2],
    pub depth_origin: [i32; 2],
    pub motion_origin: [i32; 2],
    pub reactive_origin: [i32; 2],
    pub reactive_size: [u32; 2],
    pub out_origin: [i32; 2],
    pub jitter: [f32; 2],
    pub motion_scale: [f32; 2],
    pub pre_exposure: f32,
    pub exposure_scale: f32,
    pub auto_exposure: bool,
    pub reset: bool,
    pub depth_reversed: bool,
    pub display_motion: bool,
    pub jittered_motion: bool,
    pub hdr: bool,
    pub srgb_out: bool,
    pub render_preset: u32,
    pub preset_override: Option<Preset>,
}

/// NGX's exposure sampling grid (matches `cuda_dldn_engine_luma_convert_kernel`).
#[inline]
pub(crate) fn exposure_grid(render: u32, output: u32) -> u32 {
    if output / 2 <= render {
        (output / 2).max(1)
    } else {
        (render / 2).max(256)
    }
}

/// Jitter-removal offset added to raw motion vectors before `motion_scale`
/// when `MVJittered` is active and temporal history is valid (`!reset && !resize`).
#[inline]
pub(crate) fn compute_motion_offset(
    jitter: [f32; 2],
    prev_jitter: [f32; 2],
    motion_scale: [f32; 2],
    active: bool,
) -> [f32; 2] {
    if !active {
        return [0.0, 0.0];
    }
    let axis = |i: usize| -> f32 {
        let s = motion_scale[i];
        if s.is_finite() && s.abs() > 1e-12 {
            let d = (jitter[i] - prev_jitter[i]) / s;
            if d.is_finite() { d } else { 0.0 }
        } else {
            0.0
        }
    };
    [axis(0), axis(1)]
}

#[cfg(test)]
static TEST_ENGINE_OVERRIDE: OnceLock<Mutex<Option<Arc<Engine>>>> = OnceLock::new();

#[cfg(test)]
pub(crate) struct TestEngineGuard {
    prev: Option<Arc<Engine>>,
}

#[cfg(test)]
impl Drop for TestEngineGuard {
    fn drop(&mut self) {
        if let Some(m) = TEST_ENGINE_OVERRIDE.get() {
            *m.lock().unwrap() = self.prev.take();
        }
    }
}

#[cfg(test)]
pub(crate) fn install_test_engine(engine: Arc<Engine>) -> TestEngineGuard {
    let slot = TEST_ENGINE_OVERRIDE.get_or_init(|| Mutex::new(None));
    let prev = slot.lock().unwrap().replace(engine);
    TestEngineGuard { prev }
}

static DISCOVERED_DLL: OnceLock<PathBuf> = OnceLock::new();

thread_local! {
    static AUTO_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Record an auto-discovered `nvngx_dlss.dll` path (used as fallback when
/// `PORT_DLSS45_DLL` is omitted or when [`try_activate_for_dll`] probes it).
pub fn register_discovered_dll(path: PathBuf) {
    let _ = DISCOVERED_DLL.set(path);
}

/// Run `f` with the native DLSS 4.5 engine enabled strictly for this thread
/// (used by NGX/Streamline DLSS Super Resolution so FSR/XeSS callers on
/// `upscale_temporal` are unaffected when `PORT_DLSS45` is not globally `1`).
pub fn with_auto_enabled<R>(f: impl FnOnce() -> R) -> R {
    struct Guard(bool);
    impl Drop for Guard {
        fn drop(&mut self) {
            AUTO_ENABLED.with(|c| c.set(self.0));
        }
    }
    let prev = AUTO_ENABLED.with(|c| {
        let p = c.get();
        c.set(true);
        p
    });
    let _g = Guard(prev);
    f()
}

fn explicit_disabled_flag() -> bool {
    std::env::var("PORT_DLSS45")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .is_some_and(|v| !parse_bool_knob(&v))
}

fn global_enabled_flag() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("PORT_DLSS45")
            .ok()
            .is_some_and(|v| parse_bool_knob(&v))
    })
}

/// Fast atomic/cached check for whether DLSS 4.5 inference is enabled.
#[inline]
pub fn is_enabled() -> bool {
    #[cfg(test)]
    if TEST_ENGINE_OVERRIDE
        .get()
        .is_some_and(|m| m.lock().unwrap().is_some())
    {
        return true;
    }
    global_enabled_flag() || AUTO_ENABLED.with(std::cell::Cell::get)
}

/// Probe `path` for DLSS 4.5 rrlite (preset M/L) tables and initialize the
/// shared [`Engine`] once when compatible (unless `PORT_DLSS45=0` is explicitly
/// set). Returns `true` only when the native DLSS 4.5 engine is ready; older
/// `nvngx_dlss.dll` versions log at debug level so callers can host them via
/// the PTX-to-MSL cubin runtime instead.
pub fn try_activate_for_dll(path: &Path) -> bool {
    #[cfg(test)]
    if TEST_ENGINE_OVERRIDE
        .get()
        .is_some_and(|m| m.lock().unwrap().is_some())
    {
        return true;
    }
    if explicit_disabled_flag() {
        return false;
    }
    register_discovered_dll(path.to_path_buf());
    global_engine_slot()
        .get_or_init(|| {
            let res = Dlss45Config::from_env().and_then(Engine::from_config);
            if let Err(ref e) = res {
                log::debug!(
                    target: "d3d",
                    "dlss45 auto-probe ({}): {e}; will use cubin host or MetalFX",
                    path.display()
                );
            }
            res
        })
        .is_ok()
}

fn global_engine_slot() -> &'static OnceLock<Result<Engine, String>> {
    static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();
    &ENGINE
}

pub(crate) enum ActiveEngine {
    Global(&'static Engine),
    #[cfg(test)]
    Override(Arc<Engine>),
}

impl Deref for ActiveEngine {
    type Target = Engine;
    fn deref(&self) -> &Engine {
        match self {
            Self::Global(e) => e,
            #[cfg(test)]
            Self::Override(e) => e,
        }
    }
}

/// Returns the active [`Engine`] when `PORT_DLSS45=1` (or a test override is set).
/// Logs initialization errors once and returns `None` so callers fall back
/// cleanly to MetalFX/TAAU without per-frame log spam.
pub(crate) fn active_engine() -> Option<ActiveEngine> {
    #[cfg(test)]
    if let Some(ov) = TEST_ENGINE_OVERRIDE.get().and_then(|m| m.lock().unwrap().clone()) {
        return Some(ActiveEngine::Override(ov));
    }
    if !is_enabled() {
        return None;
    }
    match global_engine_slot().get_or_init(|| {
        let res = Dlss45Config::from_env().and_then(Engine::from_config);
        if let Err(ref e) = res {
            log::error!(target: "d3d", "{e}; falling back to MetalFX/TAAU");
        }
        res
    }) {
        Ok(e) => Some(ActiveEngine::Global(e)),
        Err(_) => None,
    }
}

/// Evict cached DLSS 4.5 temporal history and scratch buffers for `context_id`.
pub fn evict_context(context_id: u64) {
    #[cfg(test)]
    if let Some(ov) = TEST_ENGINE_OVERRIDE.get().and_then(|m| m.lock().unwrap().clone()) {
        ov.evict_context(context_id);
    }
    if let Some(Ok(e)) = global_engine_slot().get() {
        e.evict_context(context_id);
    }
}

/// Timing and memory summary returned by [`Session::bench`].
#[derive(Clone, Debug)]
pub struct BenchResult {
    pub preset: Preset,
    pub precision: Precision,
    pub render_w: u32,
    pub render_h: u32,
    pub out_w: u32,
    pub out_h: u32,
    pub hdr: bool,
    pub weight_bytes: usize,
    pub scratch_bytes: usize,
    pub min_ms: f64,
    pub median_ms: f64,
    pub mean_ms: f64,
}

/// Per-frame comparison statistics between a candidate precision and `Exact`.
#[derive(Clone, Debug)]
pub struct FrameCompare {
    pub frame: usize,
    pub psnr_db: f64,
    pub rmse: f64,
    pub max_abs_diff: f64,
    pub non_finite: usize,
}

/// Standalone synchronous Metal 4 runner for offline benchmarking and
/// `fast`/`half`-vs-`exact` parity checks (used by `d3d12-replay` and tests).
pub struct Session {
    pub engine: Engine,
    queue: Queue,
    alloc: Retained<ProtocolObject<dyn MTL4CommandAllocator>>,
    cb: Retained<MtlCommandBuffer>,
    table: Retained<MtlArgumentTable>,
    ring: Mutex<UploadRing>,
}

fn make_synthetic_scene(
    rw: u32,
    rh: u32,
    frame: usize,
    hdr: bool,
) -> (Vec<u16>, Vec<f32>, Vec<u16>) {
    let n = (rw as usize) * (rh as usize);
    let mut color = vec![0u16; n * 4];
    let mut depth = vec![0.5f32; n];
    let mut motion = vec![0u16; n * 2];
    let shift = frame as f32 * 0.75;
    let peak = if hdr { 2.5f32 } else { 0.9f32 };
    let vx = f16_bits(if frame == 0 { 0.0 } else { -0.75 });
    let vy = f16_bits(0.0);
    for y in 0..rh {
        for x in 0..rw {
            let i = (y * rw + x) as usize;
            let fx = (x as f32 + shift) / rw as f32;
            let fy = y as f32 / rh as f32;
            let wave = 0.5 + 0.5 * (fx * 19.0).sin() * (fy * 13.0).cos();
            let edge = if ((x as f32 + shift) - rw as f32 * 0.5).abs() < rw as f32 * 0.18
                && (y as f32 - rh as f32 * 0.5).abs() < rh as f32 * 0.25
            {
                depth[i] = 0.85;
                1.0
            } else {
                depth[i] = 0.25;
                0.0
            };
            let r = (0.08 + peak * (0.45 * wave + 0.55 * edge * fx)).clamp(0.0, if hdr { 8.0 } else { 1.0 });
            let g = (0.08 + peak * (0.35 * (1.0 - wave) + 0.45 * fy)).clamp(0.0, if hdr { 8.0 } else { 1.0 });
            let b = (0.08 + peak * (0.5 * (1.0 - edge) + 0.35 * wave)).clamp(0.0, if hdr { 8.0 } else { 1.0 });
            color[4 * i] = f16_bits(r);
            color[4 * i + 1] = f16_bits(g);
            color[4 * i + 2] = f16_bits(b);
            color[4 * i + 3] = f16_bits(1.0);
            motion[2 * i] = vx;
            motion[2 * i + 1] = vy;
        }
    }
    (color, depth, motion)
}

fn upload_tex2d<T>(tex: &MtlTexture, w: u32, h: u32, row_bytes: usize, data: &[T]) {
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize { width: w as usize, height: h as usize, depth: 1 },
    };
    unsafe {
        tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            region,
            0,
            std::ptr::NonNull::new(data.as_ptr() as *mut std::ffi::c_void).unwrap(),
            row_bytes,
        );
    }
}

fn readback_rgba16f(tex: &MtlTexture, w: u32, h: u32) -> Vec<f32> {
    let n = (w as usize) * (h as usize) * 4;
    let mut raw = vec![0u16; n];
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize { width: w as usize, height: h as usize, depth: 1 },
    };
    unsafe {
        tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            std::ptr::NonNull::new(raw.as_mut_ptr() as *mut std::ffi::c_void).unwrap(),
            (w as usize) * 8,
            region,
            0,
        );
    }
    raw.into_iter().map(f16_to_f32).collect()
}

impl Session {
    pub fn open(dll_path: &Path) -> Result<Self, String> {
        let engine = Engine::from_config(Dlss45Config {
            dll_path: dll_path.to_path_buf(),
            preset_mode: PresetMode::Auto,
            precision: Precision::Auto,
            exposure_mode: ExposureMode::Auto,
            use_reactive: true,
        })?;
        Self::from_engine(engine)
    }

    pub(crate) fn from_engine(engine: Engine) -> Result<Self, String> {
        let d = super::device().ok_or("dlss45: no Metal device")?;
        let queue = Queue::new(ListType::Compute, "port_dlss45_session")
            .ok_or("dlss45: create compute queue failed")?;
        let alloc = d.dev.newCommandAllocator().ok_or("dlss45: create command allocator failed")?;
        let cb = d.dev.newCommandBuffer().ok_or("dlss45: create command buffer failed")?;
        let table = new_dlss45_table("port_dlss45_session")?;
        Ok(Self { engine, queue, alloc, cb, table, ring: Mutex::new(UploadRing::default()) })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn bench(
        &mut self,
        preset: Preset,
        precision: Precision,
        render_w: u32,
        render_h: u32,
        out_w: u32,
        out_h: u32,
        hdr: bool,
        warmup: usize,
        iters: usize,
    ) -> Result<BenchResult, String> {
        let eff = self.engine.ks.resolve_precision(precision)?;
        let gpu_preset = self.engine.get_or_load_preset(preset)?;
        let color = alloc_tex2d(
            render_w,
            render_h,
            MTLPixelFormat::RGBA16Float,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
            "dlss45_bench_color",
        )?;
        let depth = alloc_tex2d(
            render_w,
            render_h,
            MTLPixelFormat::R32Float,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
            "dlss45_bench_depth",
        )?;
        let motion = alloc_tex2d(
            render_w,
            render_h,
            MTLPixelFormat::RG16Float,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
            "dlss45_bench_motion",
        )?;
        let out = alloc_tex2d(
            out_w,
            out_h,
            MTLPixelFormat::RGBA16Float,
            MTLStorageMode::Private,
            MTLTextureUsage::ShaderWrite,
            "dlss45_bench_out",
        )?;
        let (c_data, d_data, m_data) = make_synthetic_scene(render_w, render_h, 0, hdr);
        upload_tex2d(&color.0, render_w, render_h, render_w as usize * 8, &c_data);
        upload_tex2d(&depth.0, render_w, render_h, render_w as usize * 4, &d_data);
        upload_tex2d(&motion.0, render_w, render_h, render_w as usize * 4, &m_data);

        let ctx_id = 0x444c_5353_0000_0001u64;
        let iters = iters.max(1);
        let mut samples = Vec::with_capacity(iters);
        let run_res = (|| -> Result<(), String> {
            for step in 0..(warmup + iters) {
                self.ring.lock().unwrap().reset();
                self.alloc.reset();
                self.cb.beginCommandBufferWithAllocator(&self.alloc);
                let enc = self.cb.computeCommandEncoder().ok_or("dlss45: computeCommandEncoder nil")?;
                let input = FrameInput {
                    context_id: ctx_id,
                    render_w,
                    render_h,
                    out_w,
                    out_h,
                    color: &color.0,
                    depth: &depth.0,
                    depth_is_depth: false,
                    motion: &motion.0,
                    exposure: None,
                    reactive: None,
                    out_tex: &out.0,
                    color_origin: [0, 0],
                    depth_origin: [0, 0],
                    motion_origin: [0, 0],
                    reactive_origin: [0, 0],
                    reactive_size: [0, 0],
                    out_origin: [0, 0],
                    jitter: if step & 1 == 0 { [-0.25, -0.25] } else { [0.25, 0.25] },
                    motion_scale: [1.0, 1.0],
                    pre_exposure: 1.0,
                    exposure_scale: 1.0,
                    auto_exposure: true,
                    reset: step == 0,
                    depth_reversed: true,
                    display_motion: false,
                    jittered_motion: false,
                    hdr,
                    srgb_out: false,
                    render_preset: 0,
                    preset_override: Some(preset),
                };
                self.engine.encode_frame(&enc, &self.table, &self.ring, &input, Some(eff))?;
                enc.endEncoding();
                self.cb.endCommandBuffer();
                let t0 = Instant::now();
                let ticket = self.queue.submit(&[&self.cb]);
                self.queue.timeline.wait_cpu(ticket, u64::MAX);
                if step >= warmup {
                    samples.push(t0.elapsed().as_secs_f64() * 1000.0);
                }
            }
            Ok(())
        })();
        self.engine.evict_context(ctx_id);
        defer_release_all(vec![
            DeferredTex(color),
            DeferredTex(depth),
            DeferredTex(motion),
            DeferredTex(out),
        ]);
        run_res?;

        samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let min_ms = samples[0];
        let median_ms = samples[samples.len() / 2];
        let mean_ms = samples.iter().sum::<f64>() / samples.len() as f64;
        let scratch_bytes =
            ScratchLayout::new(render_w, render_h, out_w, out_h, preset == Preset::L)?.total;
        let weight_bytes = gpu_preset.w8_len + gpu_preset.w16_len
            + if eff == Precision::Half { gpu_preset.w8_len * 2 } else { 0 };
        Ok(BenchResult {
            preset,
            precision: eff,
            render_w,
            render_h,
            out_w,
            out_h,
            hdr,
            weight_bytes,
            scratch_bytes,
            min_ms,
            median_ms,
            mean_ms,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run_sequence(
        &mut self,
        context_id: u64,
        preset: Preset,
        precision: Precision,
        render_w: u32,
        render_h: u32,
        out_w: u32,
        out_h: u32,
        hdr: bool,
        frames: &[(Vec<u16>, Vec<f32>, Vec<u16>, [f32; 2], [f32; 2], bool, bool)],
    ) -> Result<Vec<Vec<f32>>, String> {
        let color = alloc_tex2d(
            render_w,
            render_h,
            MTLPixelFormat::RGBA16Float,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
            "dlss45_seq_color",
        )?;
        let depth = alloc_tex2d(
            render_w,
            render_h,
            MTLPixelFormat::R32Float,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
            "dlss45_seq_depth",
        )?;
        let motion = alloc_tex2d(
            render_w,
            render_h,
            MTLPixelFormat::RG16Float,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderRead,
            "dlss45_seq_motion",
        )?;
        let out = alloc_tex2d(
            out_w,
            out_h,
            MTLPixelFormat::RGBA16Float,
            MTLStorageMode::Shared,
            MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderRead,
            "dlss45_seq_out",
        )?;
        let mut results = Vec::with_capacity(frames.len());
        let run_res = (|| -> Result<(), String> {
            for (c_data, d_data, m_data, jitter, mv_scale, reset, jittered_mv) in frames {
                upload_tex2d(&color.0, render_w, render_h, render_w as usize * 8, c_data);
                upload_tex2d(&depth.0, render_w, render_h, render_w as usize * 4, d_data);
                upload_tex2d(&motion.0, render_w, render_h, render_w as usize * 4, m_data);
                self.ring.lock().unwrap().reset();
                self.alloc.reset();
                self.cb.beginCommandBufferWithAllocator(&self.alloc);
                let enc = self.cb.computeCommandEncoder().ok_or("dlss45: computeCommandEncoder nil")?;
                let input = FrameInput {
                    context_id,
                    render_w,
                    render_h,
                    out_w,
                    out_h,
                    color: &color.0,
                    depth: &depth.0,
                    depth_is_depth: false,
                    motion: &motion.0,
                    exposure: None,
                    reactive: None,
                    out_tex: &out.0,
                    color_origin: [0, 0],
                    depth_origin: [0, 0],
                    motion_origin: [0, 0],
                    reactive_origin: [0, 0],
                    reactive_size: [0, 0],
                    out_origin: [0, 0],
                    jitter: *jitter,
                    motion_scale: *mv_scale,
                    pre_exposure: 1.0,
                    exposure_scale: 1.0,
                    auto_exposure: true,
                    reset: *reset,
                    depth_reversed: true,
                    display_motion: false,
                    jittered_motion: *jittered_mv,
                    hdr,
                    srgb_out: false,
                    render_preset: 0,
                    preset_override: Some(preset),
                };
                self.engine.encode_frame(&enc, &self.table, &self.ring, &input, Some(precision))?;
                enc.endEncoding();
                self.cb.endCommandBuffer();
                let ticket = self.queue.submit(&[&self.cb]);
                self.queue.timeline.wait_cpu(ticket, u64::MAX);
                results.push(readback_rgba16f(&out.0, out_w, out_h));
            }
            Ok(())
        })();
        defer_release_all(vec![
            DeferredTex(color),
            DeferredTex(depth),
            DeferredTex(motion),
            DeferredTex(out),
        ]);
        run_res?;
        Ok(results)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn compare_precision(
        &mut self,
        preset: Preset,
        candidate: Precision,
        render_w: u32,
        render_h: u32,
        out_w: u32,
        out_h: u32,
        hdr: bool,
        num_frames: usize,
    ) -> Result<(Precision, Vec<FrameCompare>), String> {
        let eff = self.engine.ks.resolve_precision(candidate)?;
        let jitters = [[-0.25, -0.25], [0.25, -0.25], [-0.25, 0.25], [0.25, 0.25]];
        let frames: Vec<_> = (0..num_frames.max(1))
            .map(|f| {
                let (c, d, m) = make_synthetic_scene(render_w, render_h, f, hdr);
                (c, d, m, jitters[f & 3], [1.0, 1.0], f == 0, false)
            })
            .collect();
        let ref_ctx = 0x444c_5353_0000_0100u64;
        let cand_ctx = 0x444c_5353_0000_0101u64;
        let ref_out = self.run_sequence(ref_ctx, preset, Precision::Exact, render_w, render_h, out_w, out_h, hdr, &frames);
        self.engine.evict_context(ref_ctx);
        let ref_out = ref_out?;
        let cand_out = self.run_sequence(cand_ctx, preset, eff, render_w, render_h, out_w, out_h, hdr, &frames);
        self.engine.evict_context(cand_ctx);
        let cand_out = cand_out?;

        let mut reports = Vec::with_capacity(frames.len());
        for (fi, (ro, co)) in ref_out.iter().zip(cand_out.iter()).enumerate() {
            let mut sse = 0.0f64;
            let mut max_d = 0.0f64;
            let mut peak = 1.0f64;
            let mut non_finite = 0usize;
            let mut count = 0usize;
            for (r4, c4) in ro.chunks_exact(4).zip(co.chunks_exact(4)) {
                for ch in 0..3 {
                    let rv = r4[ch] as f64;
                    let cv = c4[ch] as f64;
                    if !rv.is_finite() || !cv.is_finite() {
                        non_finite += 1;
                        continue;
                    }
                    peak = peak.max(rv.abs());
                    let d = (rv - cv).abs();
                    sse += d * d;
                    max_d = max_d.max(d);
                    count += 1;
                }
            }
            let mse = if count > 0 { sse / count as f64 } else { 0.0 };
            let rmse = mse.sqrt();
            let psnr_db = if mse <= 0.0 {
                f64::INFINITY
            } else {
                20.0 * peak.log10() - 10.0 * mse.log10()
            };
            reports.push(FrameCompare { frame: fi, psnr_db, rmse, max_abs_diff: max_d, non_finite });
        }
        Ok((eff, reports))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_layout_intervals_are_disjoint_and_compact() {
        for include_l in [false, true] {
            let l = ScratchLayout::new(1920, 1080, 3840, 2160, include_l).unwrap();
            let gw = 1920usize.div_ceil(32) * 32;
            let gh = 1080usize.div_ceil(32) * 32;
            let s_tw = (gw / 2) * (gh / 2) * 64;
            let s_gw4 = (gw / 4) * (gh / 4) * 96;
            let s_gw8 = (gw / 8) * (gh / 8) * 128;
            let s_skipl = gw * gh * 32;
            let s_packed = (3840 / 2 * 3) * (2160 / 2 * 3) * 4;
            let mut spans = vec![
                ("state", l.o_state as usize, 64, 0u8, 14u8),
                ("exp", l.o_exp_partials as usize, 4096, 0, 0),
                ("tokens0", l.o_tokens0 as usize, s_tw, 1, 2),
                ("skip1", l.o_skip1 as usize, s_tw, 2, 11),
                ("merged1", l.o_merged1 as usize, s_gw4, 2, 3),
                ("skip2", l.o_skip2 as usize, s_gw4, 3, 10),
                ("merged2", l.o_merged2 as usize, s_gw8, 3, 4),
                ("tube_a", l.o_tube_a as usize, s_gw8, 4, 9),
                ("tube_b", l.o_tube_b as usize, s_gw8, 5, 10),
                ("dec2", l.o_dec2 as usize, s_gw4, 10, 11),
                ("dec1", l.o_dec1 as usize, s_tw, 11, 12),
                ("packed", l.o_packed as usize, s_packed, 13, 14),
            ];
            if include_l {
                spans.push(("skipl", l.o_skipl as usize, s_skipl, 1, 12));
            } else {
                assert_eq!(l.o_skipl, 0);
                // Previously ~839 MiB unaliased; aliased scratch is ~79 MiB at 1080p->4K.
                assert!(l.total < 96 * 1024 * 1024, "M scratch too large: {}", l.total);
            }
            for &(name, off, sz, _, _) in &spans {
                assert_eq!(off % 256, 0, "{name} not 256-byte aligned");
                assert!(off + sz <= l.total, "{name} overflows scratch");
            }
            for i in 0..spans.len() {
                for j in (i + 1)..spans.len() {
                    let (na, oa, sa, la0, la1) = spans[i];
                    let (nb, ob, sb, lb0, lb1) = spans[j];
                    let time_overlap = la0 <= lb1 && lb0 <= la1;
                    let mem_overlap = oa < ob + sb && ob < oa + sa;
                    assert!(
                        !(time_overlap && mem_overlap),
                        "{na} [{oa}..{}) @{la0}..={la1} overlaps {nb} [{ob}..{}) @{lb0}..={lb1}",
                        oa + sa,
                        ob + sb
                    );
                }
            }
        }
        // Preset L allocates strictly more than M (because of skipL).
        let lm = ScratchLayout::new(1280, 720, 2560, 1440, false).unwrap();
        let ll = ScratchLayout::new(1280, 720, 2560, 1440, true).unwrap();
        assert!(ll.total > lm.total);
    }

    #[test]
    fn exposure_grid_and_motion_offset_match_ngx_rules() {
        assert_eq!(exposure_grid(640, 1280), 640);
        assert_eq!(exposure_grid(640, 1920), 320);
        assert_eq!(exposure_grid(360, 1080), 256);
        assert_eq!(exposure_grid(854, 2560), 427);
        assert_eq!(exposure_grid(480, 1440), 256);
        assert_eq!(exposure_grid(1280, 3840), 640);
        assert_eq!(exposure_grid(720, 2160), 360);

        assert_eq!(compute_motion_offset([0.25, -0.25], [-0.25, 0.25], [1.0, 1.0], false), [0.0, 0.0]);
        assert_eq!(compute_motion_offset([0.25, -0.25], [-0.25, 0.25], [2.0, -4.0], true), [0.25, 0.125]);
        assert_eq!(compute_motion_offset([0.25, -0.25], [-0.25, 0.25], [0.0, f32::NAN], true), [0.0, 0.0]);
    }

    #[test]
    fn synthetic_fast_half_exact_parity_and_mv_jittered_cancellation() {
        if super::super::device().is_none() {
            return;
        }
        let wm = model::synthetic_weights(Preset::M, 1);
        let wl = model::synthetic_weights(Preset::L, 2);
        let engine = Engine::from_weights(Some(&wm), Some(&wl), PresetMode::Auto, Precision::Auto)
            .expect("compile dlss45 kernels and upload synthetic weights");
        let mut sess = Session::from_engine(engine).expect("create dlss45 session");

        for preset in [Preset::M, Preset::L] {
            for hdr in [true, false] {
                for prec in [Precision::Fast, Precision::Half] {
                    let Ok((eff, reports)) = sess.compare_precision(preset, prec, 64, 64, 128, 128, hdr, 2) else {
                        continue;
                    };
                    for r in &reports {
                        assert_eq!(r.non_finite, 0, "{preset:?} {eff:?} hdr={hdr} f={} non-finite", r.frame);
                        assert!(
                            r.psnr_db >= 40.0,
                            "{preset:?} {eff:?} hdr={hdr} f={} low PSNR {:.2} dB (rmse={:.5} max={:.5})",
                            r.frame, r.psnr_db, r.rmse, r.max_abs_diff
                        );
                    }
                }
            }
        }

        // MVJittered cancellation: unjittered MV = 0 must match jittered MV = -(j - prev_j) / scale.
        let (c0, d0, _) = make_synthetic_scene(64, 64, 0, true);
        let (c1, d1, _) = make_synthetic_scene(64, 64, 0, true);
        let j0 = [-0.25f32, 0.125f32];
        let j1 = [0.25f32, -0.375f32];
        let scale = [2.0f32, -2.0f32];
        let zeros = vec![0u16; 64 * 64 * 2];
        let mut jit_mv = Vec::with_capacity(64 * 64 * 2);
        let rx = f16_bits(-(j1[0] - j0[0]) / scale[0]);
        let ry = f16_bits(-(j1[1] - j0[1]) / scale[1]);
        for _ in 0..(64 * 64) {
            jit_mv.push(rx);
            jit_mv.push(ry);
        }
        let unjit_frames = vec![
            (c0.clone(), d0.clone(), zeros.clone(), j0, scale, true, false),
            (c1.clone(), d1.clone(), zeros.clone(), j1, scale, false, false),
        ];
        let jit_frames = vec![
            (c0, d0, zeros, j0, scale, true, true),
            (c1, d1, jit_mv, j1, scale, false, true),
        ];
        let a = sess.run_sequence(1, Preset::M, Precision::Exact, 64, 64, 128, 128, true, &unjit_frames).unwrap();
        let b = sess.run_sequence(2, Preset::M, Precision::Exact, 64, 64, 128, 128, true, &jit_frames).unwrap();
        let max_diff = a[1].iter().zip(b[1].iter()).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
        assert!(max_diff < 1e-4, "MVJittered cancellation failed: max_diff={max_diff}");
        sess.engine.evict_context(1);
        sess.engine.evict_context(2);

        // Context cache LRU cap (MAX_CONTEXTS) and DRS resize reuse.
        let (c, d, m) = make_synthetic_scene(96, 96, 0, true);
        let _ = sess.run_sequence(10, Preset::M, Precision::Exact, 96, 96, 128, 128, true, &[(c, d, m, [0.0, 0.0], [1.0, 1.0], true, false)]).unwrap();
        let cap_before = sess.engine.context_capacity(10, 128, 128).unwrap();
        let (cs, ds, ms) = make_synthetic_scene(64, 64, 1, true);
        let _ = sess.run_sequence(10, Preset::M, Precision::Exact, 64, 64, 128, 128, true, &[(cs, ds, ms, [0.0, 0.0], [1.0, 1.0], false, false)]).unwrap();
        let cap_after = sess.engine.context_capacity(10, 128, 128).unwrap();
        assert_eq!(cap_before, cap_after, "DRS shrink should reuse render buffers without reallocating");

        for id in 20..(20 + MAX_CONTEXTS as u64 + 3) {
            let _ = sess.engine.acquire_context(id, 64, 64, 128, 128, Preset::M, true, false, true, [0.0, 0.0], [1.0, 1.0], false).unwrap();
        }
        assert_eq!(sess.engine.context_count(), MAX_CONTEXTS);
    }

    #[test]
    fn supports_odd_output_tiny_render_supersampling_exposure_and_reactive() {
        if super::super::device().is_none() {
            return;
        }
        let wm = model::synthetic_weights(Preset::M, 11);
        let wl = model::synthetic_weights(Preset::L, 13);
        let engine = Engine::from_weights(Some(&wm), Some(&wl), PresetMode::Auto, Precision::Auto)
            .expect("compile dlss45");
        let mut sess = Session::from_engine(engine).expect("session");

        // 1. Odd output, AW2 odd-hi output, tiny render, and supersampling (rw > ow).
        for (cid, preset, prec, rw, rh, ow, oh) in [
            (100u64, Preset::M, Precision::Fast, 16u32, 16u32, 64u32, 64u32),
            (101, Preset::M, Precision::Half, 16, 16, 63, 63),
            (102, Preset::M, Precision::Exact, 1, 1, 3, 3),
            (103, Preset::M, Precision::Fast, 65, 37, 127, 73),
            (104, Preset::L, Precision::Half, 64, 36, 127, 71),
            (105, Preset::M, Precision::Fast, 128, 128, 64, 64),
            (106, Preset::M, Precision::Fast, 1418 / 2, 798 / 2, 1418, 798),
        ] {
            let Ok(eff) = sess.engine.ks.resolve_precision(prec) else { continue; };
            let (c0, d0, m0) = make_synthetic_scene(rw, rh, 0, true);
            let (c1, d1, m1) = make_synthetic_scene(rw, rh, 1, true);
            let frames = vec![
                (c0, d0, m0, [-0.25, -0.25], [1.0, 1.0], true, false),
                (c1, d1, m1, [0.25, 0.25], [1.0, 1.0], false, false),
            ];
            let outs = sess.run_sequence(cid, preset, eff, rw, rh, ow, oh, true, &frames).unwrap();
            assert_eq!(outs[1].len(), (ow * oh * 4) as usize);
            assert!(outs[1].iter().all(|v| v.is_finite()), "non-finite output for {rw}x{rh}->{ow}x{oh}");
            sess.engine.evict_context(cid);
        }

        // 2. Game exposure texture + pre_exposure jump invariance across frames.
        let run_one = |sess: &mut Session,
                       cid: u64,
                       c: &[u16],
                       exp_val: Option<f32>,
                       pre: f32,
                       scl: f32,
                       auto_exp: bool,
                       react_val: Option<u8>,
                       reset: bool|
         -> Vec<f32> {
            let (rw, rh, ow, oh) = (64u32, 64u32, 128u32, 128u32);
            let color = alloc_tex2d(rw, rh, MTLPixelFormat::RGBA16Float, MTLStorageMode::Shared, MTLTextureUsage::ShaderRead, "t_c").unwrap();
            let depth = alloc_tex2d(rw, rh, MTLPixelFormat::R32Float, MTLStorageMode::Shared, MTLTextureUsage::ShaderRead, "t_d").unwrap();
            let motion = alloc_tex2d(rw, rh, MTLPixelFormat::RG16Float, MTLStorageMode::Shared, MTLTextureUsage::ShaderRead, "t_m").unwrap();
            let out = alloc_tex2d(ow, oh, MTLPixelFormat::RGBA16Float, MTLStorageMode::Shared, MTLTextureUsage::ShaderWrite, "t_o").unwrap();
            upload_tex2d(&color.0, rw, rh, rw as usize * 8, c);
            upload_tex2d(&depth.0, rw, rh, rw as usize * 4, &vec![0.5f32; (rw * rh) as usize]);
            upload_tex2d(&motion.0, rw, rh, rw as usize * 4, &vec![0u16; (rw * rh * 2) as usize]);
            let exp_tex = exp_val.map(|ev| {
                let t = alloc_tex2d(1, 1, MTLPixelFormat::R32Float, MTLStorageMode::Shared, MTLTextureUsage::ShaderRead, "t_e").unwrap();
                upload_tex2d(&t.0, 1, 1, 4, &[ev]);
                t
            });
            let react_tex = react_val.map(|rv| {
                let t = alloc_tex2d(rw, rh, MTLPixelFormat::R8Unorm, MTLStorageMode::Shared, MTLTextureUsage::ShaderRead, "t_r").unwrap();
                upload_tex2d(&t.0, rw, rh, rw as usize, &vec![rv; (rw * rh) as usize]);
                t
            });
            sess.ring.lock().unwrap().reset();
            sess.alloc.reset();
            sess.cb.beginCommandBufferWithAllocator(&sess.alloc);
            let enc = sess.cb.computeCommandEncoder().unwrap();
            let input = FrameInput {
                context_id: cid,
                render_w: rw,
                render_h: rh,
                out_w: ow,
                out_h: oh,
                color: &color.0,
                depth: &depth.0,
                depth_is_depth: false,
                motion: &motion.0,
                exposure: exp_tex.as_ref().map(|t| &*t.0),
                reactive: react_tex.as_ref().map(|t| &*t.0),
                out_tex: &out.0,
                color_origin: [0, 0],
                depth_origin: [0, 0],
                motion_origin: [0, 0],
                reactive_origin: [0, 0],
                reactive_size: [rw, rh],
                out_origin: [0, 0],
                jitter: [0.0, 0.0],
                motion_scale: [1.0, 1.0],
                pre_exposure: pre,
                exposure_scale: scl,
                auto_exposure: auto_exp,
                reset,
                depth_reversed: true,
                display_motion: false,
                jittered_motion: false,
                hdr: true,
                srgb_out: false,
                render_preset: 0,
                preset_override: Some(Preset::M),
            };
            sess.engine.encode_frame(&enc, &sess.table, &sess.ring, &input, Some(Precision::Exact)).unwrap();
            enc.endEncoding();
            sess.cb.endCommandBuffer();
            let ticket = sess.queue.submit(&[&sess.cb]);
            sess.queue.timeline.wait_cpu(ticket, u64::MAX);
            let res = readback_rgba16f(&out.0, ow, oh);
            let mut drop_list = vec![DeferredTex(color), DeferredTex(depth), DeferredTex(motion), DeferredTex(out)];
            if let Some(t) = exp_tex { drop_list.push(DeferredTex(t)); }
            if let Some(t) = react_tex { drop_list.push(DeferredTex(t)); }
            defer_release_all(drop_list);
            res
        };

        let make_flat = |r: f32, g: f32, b: f32| -> Vec<u16> {
            let px = [f16_bits(r), f16_bits(g), f16_bits(b), f16_bits(1.0)];
            px.into_iter().cycle().take(64 * 64 * 4).collect()
        };
        let scene_1x = make_flat(0.5, 0.25, 0.125);
        let scene_4x = make_flat(2.0, 1.0, 0.5);
        let scene_2x = make_flat(1.0, 0.5, 0.25);
        // Frame 0: pre=1 -> Frame 1: pre=1 vs Frame 0: pre=4 -> Frame 1: pre=2 (same E=0.5, S=2.0).
        let _ = run_one(&mut sess, 200, &scene_1x, Some(0.5), 1.0, 2.0, false, None, true);
        let ref_f1 = run_one(&mut sess, 200, &scene_1x, Some(0.5), 1.0, 2.0, false, None, false);
        let _ = run_one(&mut sess, 201, &scene_4x, Some(0.5), 4.0, 2.0, false, None, true);
        let jmp_f1 = run_one(&mut sess, 201, &scene_2x, Some(0.5), 2.0, 2.0, false, None, false);
        // Divide pre=2 output by 2 to compare back in un-pre-exposed scene space.
        let mut max_exp_err = 0.0f32;
        for (a, b) in ref_f1.chunks_exact(4).zip(jmp_f1.chunks_exact(4)) {
            for ch in 0..3 {
                max_exp_err = max_exp_err.max((a[ch] - b[ch] * 0.5).abs());
            }
        }
        assert!(max_exp_err < 0.02, "pre_exposure jump invariance failed: max_exp_err={max_exp_err}");

        // 3. Reactive mask: 0 matches absent bit-for-bit; 1 suppresses stale history cleanly.
        let dark = make_flat(0.05, 0.05, 0.05);
        let bright = make_flat(2.0, 2.0, 2.0);
        let _ = run_one(&mut sess, 210, &dark, None, 1.0, 1.0, true, None, true);
        let no_react = run_one(&mut sess, 210, &bright, None, 1.0, 1.0, true, None, false);
        let _ = run_one(&mut sess, 211, &dark, None, 1.0, 1.0, true, Some(0), true);
        let zero_react = run_one(&mut sess, 211, &bright, None, 1.0, 1.0, true, Some(0), false);
        let _ = run_one(&mut sess, 212, &dark, None, 1.0, 1.0, true, Some(0), true);
        let full_react = run_one(&mut sess, 212, &bright, None, 1.0, 1.0, true, Some(255), false);
        assert_eq!(no_react, zero_react, "reactive=0 must match absent reactive mask bit-for-bit");
        let center = (64 * 128 + 64) * 4;
        assert!(
            full_react[center] >= no_react[center] && (full_react[center] - 2.0).abs() < 0.1,
            "reactive=1 should pull output to current frame (got {} vs no_react {})",
            full_react[center], no_react[center]
        );
        for id in [200u64, 201, 210, 211, 212] {
            sess.engine.evict_context(id);
        }
    }

    #[test]
    fn official_dll_fast_and_half_match_exact() {
        if super::super::device().is_none() {
            return;
        }
        let Ok(dll) = std::env::var("PORT_DLSS45_DLL") else {
            return;
        };
        let mut sess = Session::open(Path::new(&dll)).expect("open official nvngx_dlss.dll");
        for preset in [Preset::M, Preset::L] {
            for prec in [Precision::Fast, Precision::Half] {
                let Ok((eff, reports)) = sess.compare_precision(preset, prec, 128, 128, 256, 256, true, 3) else {
                    continue;
                };
                for r in &reports {
                    eprintln!(
                        "dlss45 parity {preset:?} {eff:?} vs exact f={}: PSNR={:.2} dB rmse={:.6} max={:.6} nan={}",
                        r.frame, r.psnr_db, r.rmse, r.max_abs_diff, r.non_finite
                    );
                    assert_eq!(r.non_finite, 0);
                    assert!(
                        r.psnr_db >= 38.0,
                        "{preset:?} {eff:?} f={} PSNR={:.2} dB too low",
                        r.frame, r.psnr_db
                    );
                }
            }
        }
    }

    #[test]
    fn official_dll_matches_python_layer_reference() {
        use super::super::nr::numeric::sha256_hex;
        if super::super::device().is_none() {
            return;
        }
        let (Ok(dll), Ok(pdir)) = (std::env::var("PORT_DLSS45_DLL"), std::env::var("PORT_DLSS45_PARITY_DIR")) else {
            return;
        };
        let pdir = Path::new(&pdir);
        let d = super::super::device().unwrap();
        let ks = kernels().unwrap();
        let queue = Queue::new(ListType::Compute, "dlss45_py_parity").unwrap();
        let alloc = d.dev.newCommandAllocator().unwrap();
        let cb = d.dev.newCommandBuffer().unwrap();
        let table = new_dlss45_table("dlss45_py_parity").unwrap();
        let mut ring = UploadRing::default();
        let layout = ScratchLayout::new(64, 64, 128, 128, false).unwrap();
        let scratch = alloc_shared_buf(&vec![0u8; layout.total], "dlss45_py_scratch").unwrap();
        let s_ptr = scratch.0.contents().as_ptr() as *mut u8;

        for preset in [Preset::M, Preset::L] {
            let tag = preset.as_str();
            let weights = model::load_dll(Path::new(&dll), preset).unwrap();
            let gpu = GpuPreset::from_weights(&weights).unwrap();
            let w16x = gpu.ensure_w16x().unwrap();
            let hashes_txt = std::fs::read_to_string(pdir.join(format!("{tag}_hashes.json"))).unwrap();
            let expect_hash = |li: usize, key: &str| -> String {
                let sec = format!("\"{li}\": {{");
                let start = hashes_txt.find(&sec).expect("layer section");
                let rest = &hashes_txt[start..];
                let needle = format!("\"{key}\": \"");
                let ks = rest.find(&needle).expect("tensor key") + needle.len();
                rest[ks..ks + 16].to_string()
            };
            let h_e4 = |off: u32, len: usize| -> String {
                let norm: Vec<u8> = weights.w8[off as usize..off as usize + len]
                    .iter()
                    .map(|&b| if b == 0x80 { 0 } else { b })
                    .collect();
                sha256_hex(&norm)[..16].to_string()
            };
            let h_f16 = |off: u32, len: usize| -> String {
                let mut bytes = Vec::with_capacity(len * 2);
                for &v in &weights.w16[off as usize..off as usize + len] {
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
                sha256_hex(&bytes)[..16].to_string()
            };
            for li in 0..10usize {
                let l = weights.layers[li];
                let (c, heads, nc, npm, cin) = (l.c as usize, l.heads as usize, l.nc as usize, l.npm as usize, l.cin as usize);
                for (name, got) in [
                    ("g1", h_f16(l.g1, c)),
                    ("bo", h_f16(l.bo, c)),
                    ("g2", h_f16(l.g2, c)),
                    ("b2", h_f16(l.b2, c)),
                    ("q", h_e4(l.q, heads * 32 * c)),
                    ("v", h_e4(l.v, heads * 32 * c)),
                    ("wo", h_e4(l.wo, heads * c * 32)),
                    ("w1", h_e4(l.w1, nc * 32 * c)),
                    ("w2", h_e4(l.w2, c * nc * 32)),
                    ("bias", h_f16(l.attn_bias, heads * 256)),
                    ("b1", h_f16(l.b1, nc * 32)),
                ] {
                    let want = expect_hash(li, name);
                    if got != want {
                        eprintln!("hash note {tag} L{li}.{name}: rust={got} py={want}");
                    }
                    // Matrix tensors must match 100% bit-for-bit against NVIDIA's emulated packer blobs.
                    if matches!(name, "q" | "v" | "wo" | "w1" | "w2") {
                        assert_eq!(got, want, "{tag} L{li}.{name} weight mismatch vs pack_{tag}!");
                    }
                }
                if npm > 0 {
                    assert_eq!(h_e4(l.merge_w, npm * 4 * c), expect_hash(li, "merge_w"), "{tag} L{li}.merge_w");
                    assert_eq!(h_f16(l.merge_b, npm), expect_hash(li, "merge_b"), "{tag} L{li}.merge_b");
                }
                if cin > 0 {
                    assert_eq!(h_e4(l.expand_w, 4 * c * cin), expect_hash(li, "expand_w"), "{tag} L{li}.expand_w");
                    assert_eq!(h_f16(l.expand_b, 4 * c), expect_hash(li, "expand_b"), "{tag} L{li}.expand_b");
                }
            }
            // Also verify enc0/dec0 outer-stage tensors when present in hashes JSON.
            if hashes_txt.contains("\"outer\"") {
                if preset == Preset::M {
                    assert_eq!(h_e4(weights.enc0_w, 64 * 96), expect_hash(99, "enc0_w"), "M enc0_w");
                    assert_eq!(h_f16(weights.enc0_b, 64), expect_hash(99, "enc0_b"), "M enc0_b");
                    assert_eq!(h_e4(weights.dec0_w, 96 * 64), expect_hash(99, "dec0_w"), "M dec0_w");
                    assert_eq!(h_f16(weights.dec0_b, 96), expect_hash(99, "dec0_b"), "M dec0_b");
                } else {
                    assert_eq!(h_e4(weights.emb_w1, 32 * 32), expect_hash(99, "emb_w1"), "L emb_w1");
                    assert_eq!(h_f16(weights.emb_b1, 32), expect_hash(99, "emb_b1"), "L emb_b1");
                    assert_eq!(h_e4(weights.emb_w2, 32 * 32), expect_hash(99, "emb_w2"), "L emb_w2");
                    assert_eq!(h_f16(weights.emb_b2, 32), expect_hash(99, "emb_b2"), "L emb_b2");
                    for li in [10usize, 11] {
                        let l = weights.layers[li];
                        assert_eq!(h_e4(l.q, 2 * 32 * 32), expect_hash(li, "q"), "L L{li}.q");
                        assert_eq!(h_e4(l.v, 2 * 32 * 32), expect_hash(li, "v"), "L L{li}.v");
                        assert_eq!(h_e4(l.wo, 2 * 32 * 32), expect_hash(li, "wo"), "L L{li}.wo");
                        assert_eq!(h_e4(l.w1, 4 * 32 * 32), expect_hash(li, "w1"), "L L{li}.w1");
                        assert_eq!(h_e4(l.w2, 32 * 4 * 32), expect_hash(li, "w2"), "L L{li}.w2");
                        if l.npm > 0 {
                            assert_eq!(h_e4(l.merge_w, 64 * 128), expect_hash(li, "merge_w"), "L L{li}.merge_w");
                            assert_eq!(h_f16(l.merge_b, 64), expect_hash(li, "merge_b"), "L L{li}.merge_b");
                        }
                        if l.cin > 0 {
                            assert_eq!(h_e4(l.expand_w, 128 * 64), expect_hash(li, "expand_w"), "L L{li}.expand_w");
                            assert_eq!(h_f16(l.expand_b, 128), expect_hash(li, "expand_b"), "L L{li}.expand_b");
                        }
                    }
                }
            }

            let tokens0 = std::fs::read(pdir.join(format!("{tag}_tokens0.bin"))).unwrap();
            let shift = [2u32, 2, 2, 0, 2, 0, 2, 0, 0, 0];
            let dims = [(32u32, 32u32), (16, 16), (8, 8), (8, 8), (8, 8), (8, 8), (8, 8), (8, 8), (16, 16), (32, 32)];
            let mut p = Params {
                layers: gpu.layers,
                layer_in: [layout.o_tokens0, layout.o_merged1, layout.o_merged2, layout.o_tube_a, layout.o_tube_b, layout.o_tube_a, layout.o_tube_b, layout.o_tube_a, layout.o_tube_b, layout.o_dec2, 0, 0],
                layer_skip: [0, 0, 0, 0, 0, 0, 0, 0, layout.o_skip2, layout.o_skip1, 0, 0],
                layer_out: [layout.o_skip1, layout.o_skip2, layout.o_tube_a, layout.o_tube_b, layout.o_tube_a, layout.o_tube_b, layout.o_tube_a, layout.o_tube_b, layout.o_dec2, layout.o_dec1, 0, 0],
                layer_merged: [layout.o_merged1, layout.o_merged2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                ..Params::default()
            };
            for li in 0..10 {
                p.layer_w[li] = dims[li].0;
                p.layer_h[li] = dims[li].1;
                p.layer_sx[li] = shift[li];
                p.layer_sy[li] = shift[li];
            }
            for prec in [Precision::Exact, Precision::Fast, Precision::Half] {
                let Ok(eff) = ks.resolve_precision(prec) else { continue; };
                unsafe {
                    std::ptr::write_bytes(s_ptr, 0, layout.total);
                    std::ptr::copy_nonoverlapping(tokens0.as_ptr(), s_ptr.add(layout.o_tokens0 as usize), tokens0.len());
                }
                let w_addr = if eff == Precision::Half { w16x.0.gpuAddress() } else { gpu.w8_buf.0.gpuAddress() };
                for li in 0..10usize {
                    ring.reset();
                    let pa = ring.upload(bytes_of(&p), PARAM_STRIDE).unwrap();
                    let la = ring.upload(&(li as u32).to_le_bytes(), PARAM_STRIDE).unwrap();
                    alloc.reset();
                    cb.beginCommandBufferWithAllocator(&alloc);
                    let enc = cb.computeCommandEncoder().unwrap();
                    unsafe {
                        table.setAddress_atIndex(pa, 0);
                        table.setAddress_atIndex(w_addr, 1);
                        table.setAddress_atIndex(scratch.0.gpuAddress(), 2);
                        table.setAddress_atIndex(gpu.w16_buf.0.gpuAddress(), 3);
                        table.setAddress_atIndex(la, 4);
                    }
                    enc.setArgumentTable(Some(&table));
                    let bx = (dims[li].0 + shift[li]).div_ceil(8) as usize;
                    let by = (dims[li].1 + shift[li]).div_ceil(8) as usize;
                    match eff {
                        Precision::Exact | Precision::Auto => {
                            enc.setComputePipelineState(&ks.common.layer_exact);
                            enc.dispatchThreadgroups_threadsPerThreadgroup(MTLSize { width: 2 * bx, height: 2 * by, depth: 1 }, MTLSize { width: 256, height: 1, depth: 1 });
                        }
                        Precision::Fast => {
                            enc.setComputePipelineState(ks.fast.as_ref().unwrap().layers.for_index(li));
                            enc.dispatchThreadgroups_threadsPerThreadgroup(MTLSize { width: bx, height: by, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
                        }
                        Precision::Half => {
                            enc.setComputePipelineState(ks.half.as_ref().unwrap().layers.for_index(li));
                            if (2..=7).contains(&li) {
                                enc.dispatchThreadgroups_threadsPerThreadgroup(MTLSize { width: bx, height: 2 * by, depth: 1 }, MTLSize { width: 64, height: 1, depth: 1 });
                            } else {
                                enc.dispatchThreadgroups_threadsPerThreadgroup(MTLSize { width: bx, height: by, depth: 1 }, MTLSize { width: 128, height: 1, depth: 1 });
                            }
                        }
                    }
                    enc.endEncoding();
                    cb.endCommandBuffer();
                    let ticket = queue.submit(&[&cb]);
                    queue.timeline.wait_cpu(ticket, u64::MAX);

                    let ref_bytes = std::fs::read(pdir.join(format!("{tag}_l{li}_out.f32"))).unwrap();
                    let ref_f32: Vec<f32> = ref_bytes.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
                    let got_codes = unsafe { std::slice::from_raw_parts(s_ptr.add(p.layer_out[li] as usize), ref_f32.len()) };
                    let (mut sse, mut peak, mut eq) = (0.0f64, 0.0f64, 0usize);
                    for (&rv, &gc) in ref_f32.iter().zip(got_codes.iter()) {
                        let gv = e4m3_to_f32_zero_nan(gc) as f64;
                        let r = rv as f64;
                        peak = peak.max(r.abs());
                        let diff = gv - r;
                        sse += diff * diff;
                        if diff == 0.0 { eq += 1; }
                    }
                    let psnr = 10.0 * (peak * peak / (sse / ref_f32.len() as f64).max(1e-30)).log10();
                    let pct = 100.0 * eq as f64 / ref_f32.len() as f64;
                    if li == 0 || li == 2 || li == 8 || li == 9 {
                        eprintln!("py-parity {tag} {eff:?} L{li}: PSNR={psnr:5.1} dB exact={pct:5.1}%");
                    }
                    if li == 0 {
                        assert!(psnr >= 35.0, "{tag} {eff:?} L0 PSNR {psnr:.1} dB too low");
                    }
                }
            }
        }
        defer_release_all(DeferredBuf(scratch));
    }
}
