//! Native Apple MetalFX spatial and temporal upscaling on Metal 4
//! (`MTL4FXSpatialScaler` and `MTL4FXTemporalScaler`).
//!
//! Dynamically loads `/System/Library/Frameworks/MetalFX.framework/MetalFX` via
//! `dlopen` + Objective-C runtime dispatch so builds never require hard-linking
//! `MetalFX.framework` and gracefully fall back (temporal -> spatial -> compute
//! bilinear kernel) when MetalFX is unavailable or does not support a given
//! texture format or usage combination.
//!
//! Controlled by `PORT_METALFX` / `AW2_METALFX` (default ON when supported;
//! set to `0` to force the bilinear compute shader).

use super::queue::MtlCommandBuffer;
use super::resource::{MtlTexture, Resource};
use objc2::{msg_send, Message};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, ProtocolObject};
use objc2_metal::*;
use std::collections::HashMap;
use std::ffi::CStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const METALFX_PATH: &CStr = c"/System/Library/Frameworks/MetalFX.framework/MetalFX";
const MAX_SCRATCH_CACHE: usize = 16;

/// Which backend actually executed a temporal/spatial upscale request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpscaleBackend {
    /// Native Metal 4 `MTL4FXTemporalScaler`.
    TemporalMetalFx,
    /// Native Metal 4 `MTL4FXTemporalDenoisedScaler` (denoising temporal upscaler,
    /// backing DLSS Ray Reconstruction / NGX `RayReconstruction`).
    TemporalDenoisedMetalFx,
    /// Native Metal 4 GPU-compute temporal anti-aliasing & upscaling (`port_taau_*`).
    TemporalCompute,
    /// Real DLSS 4.5 (rrlite preset M/L) GPU-compute inference (`PORT_DLSS45=1`).
    TemporalDlss45,
    /// Native Metal 4 `MTL4FXSpatialScaler`.
    SpatialMetalFx,
    /// Built-in compute bilinear upscale kernel (`port_upscale_2d_f`).
    BilinearCompute,
}

/// `MTLFXSpatialScalerColorProcessingMode`.
#[repr(isize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorProcessingMode {
    /// Perceptual / sRGB LDR color space.
    Perceptual = 0,
    /// Linear `[0, 1]` color space.
    Linear = 1,
    /// High dynamic range (`[0, +inf)` with reversible tone mapping).
    Hdr = 2,
}

/// Cache key for `MTL4FXSpatialScaler` instances:
/// `(input_w, input_h, color_fmt, output_w, output_h, output_fmt)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScalerKey {
    pub input_w: u32,
    pub input_h: u32,
    pub color_fmt: usize,
    pub output_w: u32,
    pub output_h: u32,
    pub output_fmt: usize,
}

/// A cached `MTL4FXSpatialScaler` instance and its hardware texture-usage requirements.
pub struct SpatialScaler {
    obj: Retained<AnyObject>,
    pub color_usage: MTLTextureUsage,
    pub output_usage: MTLTextureUsage,
    pub mode: ColorProcessingMode,
    has_fence_setter: bool,
}

// SAFETY: `SpatialScaler` is only mutated while holding its enclosing `Mutex`,
// and `MTL4FXSpatialScaler` objects may be encoded from any thread when externally synchronized.
unsafe impl Send for SpatialScaler {}
unsafe impl Sync for SpatialScaler {}

impl SpatialScaler {
    /// Whether the MetalFX scaler exposes `setFence:` on this OS/device.
    pub(crate) fn has_fence(&self) -> bool {
        self.has_fence_setter
    }

    /// Encode MetalFX spatial upscaling directly into an open `MTL4CommandBuffer`
    /// (caller must ensure no active command encoder is open on `cb` and that
    /// prior/subsequent GPU stages are synchronized with Metal 4 queue barriers).
    pub fn encode(
        &mut self,
        cb: &MtlCommandBuffer,
        color: &MtlTexture,
        output: &MtlTexture,
        content_w: u32,
        content_h: u32,
        fence: Option<&ProtocolObject<dyn MTLFence>>,
    ) {
        unsafe {
            let _: () = msg_send![&*self.obj, setColorTexture: color];
            let _: () = msg_send![&*self.obj, setOutputTexture: output];
            let _: () = msg_send![&*self.obj, setInputContentWidth: content_w as usize];
            let _: () = msg_send![&*self.obj, setInputContentHeight: content_h as usize];
            if self.has_fence_setter {
                let _: () = msg_send![&*self.obj, setFence: fence];
            }
            let _: () = msg_send![&*self.obj, encodeToCommandBuffer: cb];
            // Release texture/fence references immediately so cached scalers never pin
            // transient render targets across resizes or resource destruction.
            let _: () = msg_send![&*self.obj, setColorTexture: None::<&MtlTexture>];
            let _: () = msg_send![&*self.obj, setOutputTexture: None::<&MtlTexture>];
            if self.has_fence_setter {
                let _: () = msg_send![&*self.obj, setFence: None::<&ProtocolObject<dyn MTLFence>>];
            }
        }
        ENCODE_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

static ENCODE_COUNT: AtomicU64 = AtomicU64::new(0);
static TEMPORAL_ENCODE_COUNT: AtomicU64 = AtomicU64::new(0);
static DENOISED_ENCODE_COUNT: AtomicU64 = AtomicU64::new(0);
static FRAME_INTERP_ENCODE_COUNT: AtomicU64 = AtomicU64::new(0);

/// Total number of MetalFX spatial scaler encodes performed in this process.
pub fn encode_count() -> u64 {
    ENCODE_COUNT.load(Ordering::Relaxed)
}

/// Total number of MetalFX temporal scaler encodes performed in this process.
pub fn temporal_encode_count() -> u64 {
    TEMPORAL_ENCODE_COUNT.load(Ordering::Relaxed)
}

/// Total number of `MTL4FXTemporalDenoisedScaler` (DLSS-RR equivalent) encodes.
pub fn denoised_encode_count() -> u64 {
    DENOISED_ENCODE_COUNT.load(Ordering::Relaxed)
}

/// Total number of `MTL4FXFrameInterpolator` (DLSS-G equivalent) encodes.
pub fn frame_interpolate_encode_count() -> u64 {
    FRAME_INTERP_ENCODE_COUNT.load(Ordering::Relaxed)
}

/// Cache key / creation descriptor for `MTL4FXTemporalScaler` instances:
/// keyed by `(input_w, input_h, output_w, output_h, color_fmt, depth_fmt,
/// motion_fmt, output_fmt)` plus descriptor-time options (`reactive_fmt`,
/// `auto_exposure`, `dynamic_resolution`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TemporalScalerKey {
    pub context_id: u64,
    pub input_w: u32,
    pub input_h: u32,
    pub output_w: u32,
    pub output_h: u32,
    pub color_fmt: usize,
    pub depth_fmt: usize,
    pub motion_fmt: usize,
    pub output_fmt: usize,
    pub reactive_fmt: Option<usize>,
    pub auto_exposure: bool,
    pub dynamic_resolution: bool,
    pub output_resolution_motion_vectors: bool,
    pub jittered_motion_vectors: bool,
}

impl TemporalScalerKey {
    pub fn new(
        input_w: u32,
        input_h: u32,
        output_w: u32,
        output_h: u32,
        color_fmt: MTLPixelFormat,
        depth_fmt: MTLPixelFormat,
        motion_fmt: MTLPixelFormat,
        output_fmt: MTLPixelFormat,
    ) -> Self {
        Self {
            context_id: 0,
            input_w,
            input_h,
            output_w,
            output_h,
            color_fmt: color_fmt.0,
            depth_fmt: depth_fmt.0,
            motion_fmt: motion_fmt.0,
            output_fmt: output_fmt.0,
            reactive_fmt: None,
            auto_exposure: false,
            dynamic_resolution: false,
            output_resolution_motion_vectors: false,
            jittered_motion_vectors: false,
        }
    }

    pub fn with_context_id(mut self, context_id: u64) -> Self {
        self.context_id = context_id;
        self
    }

    pub fn with_reactive_format(mut self, fmt: Option<MTLPixelFormat>) -> Self {
        self.reactive_fmt = fmt.map(|f| f.0);
        self
    }

    pub fn with_auto_exposure(mut self, enabled: bool) -> Self {
        self.auto_exposure = enabled;
        self
    }

    pub fn with_dynamic_resolution(mut self, enabled: bool) -> Self {
        self.dynamic_resolution = enabled;
        self
    }

    pub fn with_output_resolution_motion_vectors(mut self, enabled: bool) -> Self {
        self.output_resolution_motion_vectors = enabled;
        self
    }

    pub fn with_jittered_motion_vectors(mut self, enabled: bool) -> Self {
        self.jittered_motion_vectors = enabled;
        self
    }
}

/// Low-level Metal texture inputs for a single `TemporalScaler::encode` pass.
pub struct TemporalInputs<T, F> {
    pub color: T,
    pub depth: T,
    pub motion: T,
    pub output: T,
    pub exposure: Option<T>,
    pub reactive_mask: Option<T>,
    pub content_w: u32,
    pub content_h: u32,
    pub color_offset: [u32; 2],
    pub depth_offset: [u32; 2],
    pub motion_offset: [u32; 2],
    pub reactive_offset: [u32; 2],
    pub output_offset: [u32; 2],
    pub jitter_offset: [f32; 2],
    pub motion_vector_scale: [f32; 2],
    pub reset: bool,
    pub depth_reversed: bool,
    pub pre_exposure: f32,
    pub fence: Option<F>,
}

pub type TemporalEncodeInputs<'a> =
    TemporalInputs<&'a MtlTexture, &'a ProtocolObject<dyn MTLFence>>;
pub(super) type RetainedTemporalInputs =
    TemporalInputs<Retained<MtlTexture>, Retained<ProtocolObject<dyn MTLFence>>>;

impl<T, F> TemporalInputs<T, F> {
    fn map_resources<'a, U, G>(
        &'a self,
        texture: impl Fn(&'a T) -> U,
        fence: impl Fn(&'a F) -> G,
    ) -> TemporalInputs<U, G> {
        TemporalInputs {
            color: texture(&self.color),
            depth: texture(&self.depth),
            motion: texture(&self.motion),
            output: texture(&self.output),
            exposure: self.exposure.as_ref().map(&texture),
            reactive_mask: self.reactive_mask.as_ref().map(&texture),
            content_w: self.content_w,
            content_h: self.content_h,
            color_offset: self.color_offset,
            depth_offset: self.depth_offset,
            motion_offset: self.motion_offset,
            reactive_offset: self.reactive_offset,
            output_offset: self.output_offset,
            jitter_offset: self.jitter_offset,
            motion_vector_scale: self.motion_vector_scale,
            reset: self.reset,
            depth_reversed: self.depth_reversed,
            pre_exposure: self.pre_exposure,
            fence: self.fence.as_ref().map(fence),
        }
    }
}

impl TemporalEncodeInputs<'_> {
    pub(super) fn retained(&self) -> RetainedTemporalInputs {
        self.map_resources(|t| t.retain(), |f| f.retain())
    }
}

impl RetainedTemporalInputs {
    pub(super) fn borrowed(&self) -> TemporalEncodeInputs<'_> {
        self.map_resources(|t| &**t, |f| &**f)
    }
}

/// High-level D3D12 `Resource` parameters for `CommandList::upscale_temporal`.
pub struct TemporalUpscaleParams<'a> {
    pub context_id: u64,
    pub output: &'a Resource,
    pub color: &'a Resource,
    pub depth: &'a Resource,
    pub motion: &'a Resource,
    pub exposure: Option<&'a Resource>,
    pub reactive_mask: Option<&'a Resource>,
    pub render_size: [u32; 2],
    pub upscale_size: [u32; 2],
    pub jitter_offset: [f32; 2],
    pub motion_vector_scale: [f32; 2],
    pub reset: bool,
    pub depth_reversed: bool,
    pub pre_exposure: f32,
    /// Optional multiplier applied to the HDR exposure texture / exposure state
    /// (`SL::DLSSOptions::exposureScale` / `NGX DLSS.Exposure.Scale`, default `1.0`).
    pub exposure_scale: f32,
    pub auto_exposure: bool,
    pub dynamic_resolution: bool,
    pub output_resolution_motion_vectors: bool,
    pub jittered_motion_vectors: bool,
    /// Explicit HDR/LDR hint from NGX (`IS_HDR`) or Streamline (`colorBuffersHDR`).
    /// When `None`, backends infer from the input color pixel format.
    pub color_is_hdr: Option<bool>,
    /// Optional NGX/Streamline render preset hint (e.g. `12` = L, `13` = M, `0` = auto).
    pub render_preset: u32,
    pub color_origin: [u32; 2],
    pub depth_origin: [u32; 2],
    pub motion_origin: [u32; 2],
    pub reactive_origin: [u32; 2],
    pub output_origin: [u32; 2],
    pub camera_near: Option<f32>,
    pub camera_far: Option<f32>,
    pub camera_fov_deg: Option<f32>,
    pub fence: Option<&'a ProtocolObject<dyn MTLFence>>,
}

impl<'a> TemporalUpscaleParams<'a> {
    pub fn new(
        output: &'a Resource,
        color: &'a Resource,
        depth: &'a Resource,
        motion: &'a Resource,
        render_size: [u32; 2],
        upscale_size: [u32; 2],
    ) -> Self {
        Self {
            context_id: 0,
            output,
            color,
            depth,
            motion,
            exposure: None,
            reactive_mask: None,
            render_size,
            upscale_size,
            jitter_offset: [0.0, 0.0],
            motion_vector_scale: [1.0, 1.0],
            reset: false,
            depth_reversed: false,
            pre_exposure: 1.0,
            exposure_scale: 1.0,
            auto_exposure: false,
            dynamic_resolution: false,
            output_resolution_motion_vectors: false,
            jittered_motion_vectors: false,
            color_is_hdr: None,
            render_preset: 0,
            color_origin: [0, 0],
            depth_origin: [0, 0],
            motion_origin: [0, 0],
            reactive_origin: [0, 0],
            output_origin: [0, 0],
            camera_near: None,
            camera_far: None,
            camera_fov_deg: None,
            fence: None,
        }
    }
}

/// A cached `MTL4FXTemporalScaler` instance and its hardware texture-usage requirements.
pub struct TemporalScaler {
    /// Encoded on the companion queue of a split recording. Its history textures are
    /// never shared with an inline instance, which another queue could be using.
    pub(super) companion: bool,
    obj: Retained<AnyObject>,
    pub input_w: u32,
    pub input_h: u32,
    pub output_w: u32,
    pub output_h: u32,
    pub color_usage: MTLTextureUsage,
    pub depth_usage: MTLTextureUsage,
    pub motion_usage: MTLTextureUsage,
    pub output_usage: MTLTextureUsage,
    pub reactive_usage: Option<MTLTextureUsage>,
    pub auto_exposure: bool,
    pub dynamic_resolution: bool,
    pub min_scale: f32,
    pub max_scale: f32,
    has_exposure_setter: bool,
    has_reactive_setter: bool,
    has_pre_exposure_setter: bool,
    has_fence_setter: bool,
    has_content_offsets: bool,
}

// SAFETY: `TemporalScaler` is only mutated while holding its enclosing `Mutex`,
// and `MTL4FXTemporalScaler` objects may be encoded from any thread when externally synchronized.
unsafe impl Send for TemporalScaler {}
unsafe impl Sync for TemporalScaler {}

impl TemporalScaler {
    /// Whether the MetalFX temporal scaler exposes `setFence:` on this OS/device.
    pub(crate) fn has_fence(&self) -> bool {
        self.has_fence_setter
    }

    /// Whether the MetalFX temporal scaler exposes macOS 27 / Metal 4.1 zero-copy content
    /// and output offset setters (`setColorContentOffsetX:`, `setOutputOffsetX:`, etc.).
    pub(crate) fn has_content_offsets(&self) -> bool {
        self.has_content_offsets
    }

    /// Encode MetalFX temporal upscaling directly into an open `MTL4CommandBuffer`
    /// (caller must ensure no active command encoder is open on `cb` and that
    /// prior/subsequent GPU stages are synchronized with Metal 4 queue barriers).
    pub fn encode(&mut self, cb: &MtlCommandBuffer, inputs: &TemporalEncodeInputs<'_>) {
        let pre_exp = if inputs.pre_exposure.is_finite() && inputs.pre_exposure > 0.0 {
            inputs.pre_exposure
        } else {
            1.0
        };
        unsafe {
            let _: () = msg_send![&*self.obj, setColorTexture: inputs.color];
            let _: () = msg_send![&*self.obj, setDepthTexture: inputs.depth];
            let _: () = msg_send![&*self.obj, setMotionTexture: inputs.motion];
            let _: () = msg_send![&*self.obj, setOutputTexture: inputs.output];
            if self.has_exposure_setter {
                let exp = if self.auto_exposure { None } else { inputs.exposure };
                let _: () = msg_send![&*self.obj, setExposureTexture: exp];
            }
            if self.has_reactive_setter && self.reactive_usage.is_some() {
                let _: () = msg_send![&*self.obj, setReactiveMaskTexture: inputs.reactive_mask];
            }
            let _: () = msg_send![&*self.obj, setInputContentWidth: inputs.content_w as usize];
            let _: () = msg_send![&*self.obj, setInputContentHeight: inputs.content_h as usize];
            if self.has_content_offsets {
                let _: () = msg_send![&*self.obj, setColorContentOffsetX: inputs.color_offset[0] as usize];
                let _: () = msg_send![&*self.obj, setColorContentOffsetY: inputs.color_offset[1] as usize];
                let _: () = msg_send![&*self.obj, setDepthContentOffsetX: inputs.depth_offset[0] as usize];
                let _: () = msg_send![&*self.obj, setDepthContentOffsetY: inputs.depth_offset[1] as usize];
                let _: () = msg_send![&*self.obj, setMotionContentOffsetX: inputs.motion_offset[0] as usize];
                let _: () = msg_send![&*self.obj, setMotionContentOffsetY: inputs.motion_offset[1] as usize];
                if self.has_reactive_setter && self.reactive_usage.is_some() {
                    let _: () = msg_send![&*self.obj, setReactiveMaskContentOffsetX: inputs.reactive_offset[0] as usize];
                    let _: () = msg_send![&*self.obj, setReactiveMaskContentOffsetY: inputs.reactive_offset[1] as usize];
                }
                let _: () = msg_send![&*self.obj, setOutputOffsetX: inputs.output_offset[0] as usize];
                let _: () = msg_send![&*self.obj, setOutputOffsetY: inputs.output_offset[1] as usize];
            }
            let _: () = msg_send![&*self.obj, setJitterOffsetX: inputs.jitter_offset[0]];
            let _: () = msg_send![&*self.obj, setJitterOffsetY: inputs.jitter_offset[1]];
            let _: () = msg_send![&*self.obj, setMotionVectorScaleX: inputs.motion_vector_scale[0]];
            let _: () = msg_send![&*self.obj, setMotionVectorScaleY: inputs.motion_vector_scale[1]];
            let _: () = msg_send![&*self.obj, setReset: Bool::new(inputs.reset)];
            let _: () = msg_send![&*self.obj, setDepthReversed: Bool::new(inputs.depth_reversed)];
            if self.has_pre_exposure_setter {
                let _: () = msg_send![&*self.obj, setPreExposure: pre_exp];
            }
            if self.has_fence_setter {
                let _: () = msg_send![&*self.obj, setFence: inputs.fence];
            }
            let _: () = msg_send![&*self.obj, encodeToCommandBuffer: cb];
            // Release texture/fence references immediately so cached scalers never pin
            // transient render targets across resizes or resource destruction.
            if self.has_content_offsets {
                let _: () = msg_send![&*self.obj, setColorContentOffsetX: 0usize];
                let _: () = msg_send![&*self.obj, setColorContentOffsetY: 0usize];
                let _: () = msg_send![&*self.obj, setDepthContentOffsetX: 0usize];
                let _: () = msg_send![&*self.obj, setDepthContentOffsetY: 0usize];
                let _: () = msg_send![&*self.obj, setMotionContentOffsetX: 0usize];
                let _: () = msg_send![&*self.obj, setMotionContentOffsetY: 0usize];
                if self.has_reactive_setter && self.reactive_usage.is_some() {
                    let _: () = msg_send![&*self.obj, setReactiveMaskContentOffsetX: 0usize];
                    let _: () = msg_send![&*self.obj, setReactiveMaskContentOffsetY: 0usize];
                }
                let _: () = msg_send![&*self.obj, setOutputOffsetX: 0usize];
                let _: () = msg_send![&*self.obj, setOutputOffsetY: 0usize];
            }
            let _: () = msg_send![&*self.obj, setColorTexture: None::<&MtlTexture>];
            let _: () = msg_send![&*self.obj, setDepthTexture: None::<&MtlTexture>];
            let _: () = msg_send![&*self.obj, setMotionTexture: None::<&MtlTexture>];
            let _: () = msg_send![&*self.obj, setOutputTexture: None::<&MtlTexture>];
            if self.has_exposure_setter {
                let _: () = msg_send![&*self.obj, setExposureTexture: None::<&MtlTexture>];
            }
            if self.has_reactive_setter && self.reactive_usage.is_some() {
                let _: () = msg_send![&*self.obj, setReactiveMaskTexture: None::<&MtlTexture>];
            }
            if self.has_fence_setter {
                let _: () = msg_send![&*self.obj, setFence: None::<&ProtocolObject<dyn MTLFence>>];
            }
        }
        TEMPORAL_ENCODE_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

// ============================================================================
// MTL4FXTemporalDenoisedScaler (DLSS-RR equivalent: denoise + temporal upscale)
// ============================================================================

/// Cache key / creation descriptor for `MTL4FXTemporalDenoisedScaler` instances.
///
/// MetalFX declares every optional AOV pixel format at scaler-creation time, so
/// the set of present AOV formats is part of the key (a change in the tagged AOV
/// set creates a fresh scaler and resets temporal history).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DenoisedScalerKey {
    pub context_id: u64,
    pub input_w: u32,
    pub input_h: u32,
    pub output_w: u32,
    pub output_h: u32,
    pub color_fmt: usize,
    pub depth_fmt: usize,
    pub motion_fmt: usize,
    pub output_fmt: usize,
    pub diffuse_albedo_fmt: Option<usize>,
    pub specular_albedo_fmt: Option<usize>,
    pub normal_fmt: Option<usize>,
    pub roughness_fmt: Option<usize>,
    pub specular_hit_distance_fmt: Option<usize>,
    pub denoise_strength_mask_fmt: Option<usize>,
    pub transparency_overlay_fmt: Option<usize>,
    pub reactive_fmt: Option<usize>,
    pub auto_exposure: bool,
}

impl DenoisedScalerKey {
    pub fn new(
        input_w: u32,
        input_h: u32,
        output_w: u32,
        output_h: u32,
        color_fmt: MTLPixelFormat,
        depth_fmt: MTLPixelFormat,
        motion_fmt: MTLPixelFormat,
        output_fmt: MTLPixelFormat,
    ) -> Self {
        Self {
            context_id: 0,
            input_w,
            input_h,
            output_w,
            output_h,
            color_fmt: color_fmt.0,
            depth_fmt: depth_fmt.0,
            motion_fmt: motion_fmt.0,
            output_fmt: output_fmt.0,
            diffuse_albedo_fmt: None,
            specular_albedo_fmt: None,
            normal_fmt: None,
            roughness_fmt: None,
            specular_hit_distance_fmt: None,
            denoise_strength_mask_fmt: None,
            transparency_overlay_fmt: None,
            reactive_fmt: None,
            auto_exposure: false,
        }
    }

    pub fn with_context_id(mut self, context_id: u64) -> Self {
        self.context_id = context_id;
        self
    }

    pub fn with_diffuse_albedo_format(mut self, fmt: Option<MTLPixelFormat>) -> Self {
        self.diffuse_albedo_fmt = fmt.map(|f| f.0);
        self
    }

    pub fn with_specular_albedo_format(mut self, fmt: Option<MTLPixelFormat>) -> Self {
        self.specular_albedo_fmt = fmt.map(|f| f.0);
        self
    }

    pub fn with_normal_format(mut self, fmt: Option<MTLPixelFormat>) -> Self {
        self.normal_fmt = fmt.map(|f| f.0);
        self
    }

    pub fn with_roughness_format(mut self, fmt: Option<MTLPixelFormat>) -> Self {
        self.roughness_fmt = fmt.map(|f| f.0);
        self
    }

    pub fn with_specular_hit_distance_format(mut self, fmt: Option<MTLPixelFormat>) -> Self {
        self.specular_hit_distance_fmt = fmt.map(|f| f.0);
        self
    }

    pub fn with_denoise_strength_mask_format(mut self, fmt: Option<MTLPixelFormat>) -> Self {
        self.denoise_strength_mask_fmt = fmt.map(|f| f.0);
        self
    }

    pub fn with_transparency_overlay_format(mut self, fmt: Option<MTLPixelFormat>) -> Self {
        self.transparency_overlay_fmt = fmt.map(|f| f.0);
        self
    }

    pub fn with_reactive_format(mut self, fmt: Option<MTLPixelFormat>) -> Self {
        self.reactive_fmt = fmt.map(|f| f.0);
        self
    }

    pub fn with_auto_exposure(mut self, enabled: bool) -> Self {
        self.auto_exposure = enabled;
        self
    }
}

/// Low-level Metal texture inputs for a single `DenoisedScaler::encode` pass.
pub struct DenoisedEncodeInputs<'a> {
    pub color: &'a MtlTexture,
    pub depth: &'a MtlTexture,
    pub motion: &'a MtlTexture,
    pub output: &'a MtlTexture,
    pub exposure: Option<&'a MtlTexture>,
    pub reactive_mask: Option<&'a MtlTexture>,
    pub diffuse_albedo: Option<&'a MtlTexture>,
    pub specular_albedo: Option<&'a MtlTexture>,
    pub normal: Option<&'a MtlTexture>,
    pub roughness: Option<&'a MtlTexture>,
    pub specular_hit_distance: Option<&'a MtlTexture>,
    pub denoise_strength_mask: Option<&'a MtlTexture>,
    pub transparency_overlay: Option<&'a MtlTexture>,
    pub jitter_offset: [f32; 2],
    pub motion_vector_scale: [f32; 2],
    pub reset: bool,
    pub depth_reversed: bool,
    pub pre_exposure: f32,
    /// Optional 4x4 world-to-view camera matrix stored in row-major row-vector layout
    /// (Streamline/NGX convention; translation in `m[12..16]`), which maps directly to
    /// the four column vectors of Metal's column-major `simd_float4x4`.
    pub world_to_view: Option<[f32; 16]>,
    /// Optional 4x4 view-to-clip projection matrix in the same convention.
    pub view_to_clip: Option<[f32; 16]>,
    pub fence: Option<&'a ProtocolObject<dyn MTLFence>>,
}

/// ABI-compatible layout for Apple's `simd_float4x4` (`struct { simd_float4 columns[4]; }`).
///
/// On AArch64, this is a 4-element homogeneous floating-point aggregate (HFA) passed
/// directly in `v0..v3`, unlike `[[f32; 4]; 4]` which is 16 floats and passed indirectly.
#[cfg(target_arch = "aarch64")]
#[repr(C)]
#[derive(Clone, Copy)]
struct SimdFloat4x4([core::arch::aarch64::float32x4_t; 4]);

#[cfg(target_arch = "x86_64")]
#[repr(C)]
#[derive(Clone, Copy)]
struct SimdFloat4x4([core::arch::x86_64::__m128; 4]);

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
impl SimdFloat4x4 {
    /// Load 16 floats as four consecutive `simd_float4` columns. A row-major row-vector
    /// matrix `M` (`v * M`, translation in `m[12..16]`) corresponds directly to column-major
    /// column-vector `M^T` (`(v * M)^T = M^T * v^T`), so no transpose is performed.
    #[inline]
    fn from_columns(m: [f32; 16]) -> Self {
        #[cfg(target_arch = "aarch64")]
        unsafe {
            use core::arch::aarch64::vld1q_f32;
            let p = m.as_ptr();
            Self([
                vld1q_f32(p),
                vld1q_f32(p.add(4)),
                vld1q_f32(p.add(8)),
                vld1q_f32(p.add(12)),
            ])
        }
        #[cfg(target_arch = "x86_64")]
        unsafe {
            use core::arch::x86_64::_mm_loadu_ps;
            let p = m.as_ptr();
            Self([
                _mm_loadu_ps(p),
                _mm_loadu_ps(p.add(4)),
                _mm_loadu_ps(p.add(8)),
                _mm_loadu_ps(p.add(12)),
            ])
        }
    }

    #[cfg(all(test, target_arch = "aarch64"))]
    #[inline]
    fn to_columns(self) -> [f32; 16] {
        let mut out = [0.0f32; 16];
        unsafe {
            use core::arch::aarch64::vst1q_f32;
            let p = out.as_mut_ptr();
            vst1q_f32(p, self.0[0]);
            vst1q_f32(p.add(4), self.0[1]);
            vst1q_f32(p.add(8), self.0[2]);
            vst1q_f32(p.add(12), self.0[3]);
        }
        out
    }
}

#[inline]
fn finite_nonzero_matrix(m: [f32; 16]) -> bool {
    let mut nonzero = false;
    for &v in &m {
        if !v.is_finite() {
            return false;
        }
        if v != 0.0 {
            nonzero = true;
        }
    }
    nonzero
}

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
#[allow(improper_ctypes_definitions)]
#[inline]
unsafe fn set_scaler_matrix(obj: &AnyObject, sel: objc2::runtime::Sel, m: [f32; 16]) {
    // Dispatch directly via `objc_msgSend` because `MTLFXTemporalDenoisedScalerBase`
    // encodes `simd_float4x4` as `{?=[4]}` which lacks a matching `objc2::Encode` type.
    type Setter = unsafe extern "C" fn(*const AnyObject, objc2::runtime::Sel, SimdFloat4x4);
    let f: Setter = unsafe { std::mem::transmute(objc2::ffi::objc_msgSend as *const ()) };
    unsafe { f(obj as *const AnyObject, sel, SimdFloat4x4::from_columns(m)) };
}

#[cfg(all(test, target_arch = "aarch64"))]
#[allow(improper_ctypes_definitions)]
#[inline]
unsafe fn get_scaler_matrix(obj: &AnyObject, sel: objc2::runtime::Sel) -> [f32; 16] {
    type Getter = unsafe extern "C" fn(*const AnyObject, objc2::runtime::Sel) -> SimdFloat4x4;
    let f: Getter = unsafe { std::mem::transmute(objc2::ffi::objc_msgSend as *const ()) };
    unsafe { f(obj as *const AnyObject, sel) }.to_columns()
}

/// A cached `MTL4FXTemporalDenoisedScaler` instance and its hardware texture-usage requirements.
pub struct DenoisedScaler {
    obj: Retained<AnyObject>,
    pub input_w: u32,
    pub input_h: u32,
    pub output_w: u32,
    pub output_h: u32,
    pub color_usage: MTLTextureUsage,
    pub depth_usage: MTLTextureUsage,
    pub motion_usage: MTLTextureUsage,
    pub output_usage: MTLTextureUsage,
    pub reactive_usage: Option<MTLTextureUsage>,
    pub diffuse_albedo_usage: Option<MTLTextureUsage>,
    pub specular_albedo_usage: Option<MTLTextureUsage>,
    pub normal_usage: Option<MTLTextureUsage>,
    pub roughness_usage: Option<MTLTextureUsage>,
    pub specular_hit_distance_usage: Option<MTLTextureUsage>,
    pub denoise_strength_mask_usage: Option<MTLTextureUsage>,
    pub transparency_overlay_usage: Option<MTLTextureUsage>,
    pub auto_exposure: bool,
    has_exposure_setter: bool,
    has_pre_exposure_setter: bool,
    has_world_to_view_setter: bool,
    has_view_to_clip_setter: bool,
    has_fence_setter: bool,
}

// SAFETY: `DenoisedScaler` is only mutated while holding its enclosing `Mutex`,
// and `MTL4FXTemporalDenoisedScaler` objects may be encoded from any thread when externally synchronized.
unsafe impl Send for DenoisedScaler {}
unsafe impl Sync for DenoisedScaler {}

impl DenoisedScaler {
    pub(crate) fn has_fence(&self) -> bool {
        self.has_fence_setter
    }

    /// Encode MetalFX denoising + temporal upscaling directly into an open `MTL4CommandBuffer`
    /// (caller must ensure no active command encoder is open on `cb` and that
    /// prior/subsequent GPU stages are synchronized with Metal 4 queue barriers).
    pub fn encode(&mut self, cb: &MtlCommandBuffer, inputs: &DenoisedEncodeInputs<'_>) {
        let pre_exp = if inputs.pre_exposure.is_finite() && inputs.pre_exposure > 0.0 {
            inputs.pre_exposure
        } else {
            1.0
        };
        unsafe {
            let _: () = msg_send![&*self.obj, setColorTexture: inputs.color];
            let _: () = msg_send![&*self.obj, setDepthTexture: inputs.depth];
            let _: () = msg_send![&*self.obj, setMotionTexture: inputs.motion];
            let _: () = msg_send![&*self.obj, setOutputTexture: inputs.output];
            if self.has_exposure_setter {
                let exp = if self.auto_exposure { None } else { inputs.exposure };
                let _: () = msg_send![&*self.obj, setExposureTexture: exp];
            }
            if self.reactive_usage.is_some() {
                let _: () = msg_send![&*self.obj, setReactiveMaskTexture: inputs.reactive_mask];
            }
            if self.diffuse_albedo_usage.is_some() {
                let _: () = msg_send![&*self.obj, setDiffuseAlbedoTexture: inputs.diffuse_albedo];
            }
            if self.specular_albedo_usage.is_some() {
                let _: () = msg_send![&*self.obj, setSpecularAlbedoTexture: inputs.specular_albedo];
            }
            if self.normal_usage.is_some() {
                let _: () = msg_send![&*self.obj, setNormalTexture: inputs.normal];
            }
            if self.roughness_usage.is_some() {
                let _: () = msg_send![&*self.obj, setRoughnessTexture: inputs.roughness];
            }
            if self.specular_hit_distance_usage.is_some() {
                let _: () = msg_send![&*self.obj, setSpecularHitDistanceTexture: inputs.specular_hit_distance];
            }
            if self.denoise_strength_mask_usage.is_some() {
                let _: () = msg_send![&*self.obj, setDenoiseStrengthMaskTexture: inputs.denoise_strength_mask];
            }
            if self.transparency_overlay_usage.is_some() {
                let _: () = msg_send![&*self.obj, setTransparencyOverlayTexture: inputs.transparency_overlay];
            }
            let _: () = msg_send![&*self.obj, setJitterOffsetX: inputs.jitter_offset[0]];
            let _: () = msg_send![&*self.obj, setJitterOffsetY: inputs.jitter_offset[1]];
            let _: () = msg_send![&*self.obj, setMotionVectorScaleX: inputs.motion_vector_scale[0]];
            let _: () = msg_send![&*self.obj, setMotionVectorScaleY: inputs.motion_vector_scale[1]];
            let _: () = msg_send![&*self.obj, setShouldResetHistory: Bool::new(inputs.reset)];
            let _: () = msg_send![&*self.obj, setDepthReversed: Bool::new(inputs.depth_reversed)];
            if self.has_pre_exposure_setter {
                let _: () = msg_send![&*self.obj, setPreExposure: pre_exp];
            }
            if self.has_world_to_view_setter {
                if let Some(m) = inputs.world_to_view.filter(|&m| finite_nonzero_matrix(m)) {
                    set_scaler_matrix(&self.obj, objc2::sel!(setWorldToViewMatrix:), m);
                }
            }
            if self.has_view_to_clip_setter {
                if let Some(m) = inputs.view_to_clip.filter(|&m| finite_nonzero_matrix(m)) {
                    set_scaler_matrix(&self.obj, objc2::sel!(setViewToClipMatrix:), m);
                }
            }
            if self.has_fence_setter {
                let _: () = msg_send![&*self.obj, setFence: inputs.fence];
            }
            let _: () = msg_send![&*self.obj, encodeToCommandBuffer: cb];
            // Release texture/fence references immediately so cached scalers never pin
            // transient render targets across resizes or resource destruction.
            let _: () = msg_send![&*self.obj, setColorTexture: None::<&MtlTexture>];
            let _: () = msg_send![&*self.obj, setDepthTexture: None::<&MtlTexture>];
            let _: () = msg_send![&*self.obj, setMotionTexture: None::<&MtlTexture>];
            let _: () = msg_send![&*self.obj, setOutputTexture: None::<&MtlTexture>];
            if self.has_exposure_setter {
                let _: () = msg_send![&*self.obj, setExposureTexture: None::<&MtlTexture>];
            }
            if self.reactive_usage.is_some() {
                let _: () = msg_send![&*self.obj, setReactiveMaskTexture: None::<&MtlTexture>];
            }
            if self.diffuse_albedo_usage.is_some() {
                let _: () = msg_send![&*self.obj, setDiffuseAlbedoTexture: None::<&MtlTexture>];
            }
            if self.specular_albedo_usage.is_some() {
                let _: () = msg_send![&*self.obj, setSpecularAlbedoTexture: None::<&MtlTexture>];
            }
            if self.normal_usage.is_some() {
                let _: () = msg_send![&*self.obj, setNormalTexture: None::<&MtlTexture>];
            }
            if self.roughness_usage.is_some() {
                let _: () = msg_send![&*self.obj, setRoughnessTexture: None::<&MtlTexture>];
            }
            if self.specular_hit_distance_usage.is_some() {
                let _: () = msg_send![&*self.obj, setSpecularHitDistanceTexture: None::<&MtlTexture>];
            }
            if self.denoise_strength_mask_usage.is_some() {
                let _: () = msg_send![&*self.obj, setDenoiseStrengthMaskTexture: None::<&MtlTexture>];
            }
            if self.transparency_overlay_usage.is_some() {
                let _: () = msg_send![&*self.obj, setTransparencyOverlayTexture: None::<&MtlTexture>];
            }
            if self.has_fence_setter {
                let _: () = msg_send![&*self.obj, setFence: None::<&ProtocolObject<dyn MTLFence>>];
            }
        }
        DENOISED_ENCODE_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

/// High-level D3D12 `Resource` parameters for `CommandList::upscale_temporal_denoised`.
/// `base` carries the standard color/depth/motion/exposure/reactive inputs and
/// conventions; the optional AOVs feed the denoiser.
pub struct DenoisedUpscaleParams<'a> {
    pub base: TemporalUpscaleParams<'a>,
    pub diffuse_albedo: Option<&'a Resource>,
    pub specular_albedo: Option<&'a Resource>,
    pub normal: Option<&'a Resource>,
    pub roughness: Option<&'a Resource>,
    pub specular_hit_distance: Option<&'a Resource>,
    pub transparency_overlay: Option<&'a Resource>,
    /// True when roughness is packed into `normal.w` (NGX `DLSS_Roughness_Mode_Packed` /
    /// Streamline `DLSSDNormalRoughnessMode::ePacked`).
    pub normal_roughness_packed: bool,
    /// Optional 4x4 world-to-view camera matrix (row-major row-vector layout).
    pub world_to_view: Option<[f32; 16]>,
    /// Optional 4x4 view-to-clip projection matrix (row-major row-vector layout).
    pub view_to_clip: Option<[f32; 16]>,
}

impl<'a> DenoisedUpscaleParams<'a> {
    pub fn new(base: TemporalUpscaleParams<'a>) -> Self {
        Self {
            base,
            diffuse_albedo: None,
            specular_albedo: None,
            normal: None,
            roughness: None,
            specular_hit_distance: None,
            transparency_overlay: None,
            normal_roughness_packed: false,
            world_to_view: None,
            view_to_clip: None,
        }
    }
}

// ============================================================================
// MTL4FXFrameInterpolator (DLSS-G equivalent: frame interpolation)
// ============================================================================

/// Cache key / creation descriptor for `MTL4FXFrameInterpolator` instances.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FrameInterpolatorKey {
    pub context_id: u64,
    /// Width/height of the depth and motion input textures.
    pub input_w: u32,
    pub input_h: u32,
    /// Width/height of the color input, UI overlay and output textures.
    pub output_w: u32,
    pub output_h: u32,
    pub color_fmt: usize,
    pub depth_fmt: usize,
    pub motion_fmt: usize,
    pub output_fmt: usize,
    pub ui_fmt: Option<usize>,
    pub distortion: bool,
    /// True when MetalFX manages previous-color history internally
    /// (`requiresPrevColorTexture = NO`, macOS 27+).
    pub internal_history: bool,
}

impl FrameInterpolatorKey {
    pub fn new(
        input_w: u32,
        input_h: u32,
        output_w: u32,
        output_h: u32,
        color_fmt: MTLPixelFormat,
        depth_fmt: MTLPixelFormat,
        motion_fmt: MTLPixelFormat,
        output_fmt: MTLPixelFormat,
    ) -> Self {
        Self {
            context_id: 0,
            input_w,
            input_h,
            output_w,
            output_h,
            color_fmt: color_fmt.0,
            depth_fmt: depth_fmt.0,
            motion_fmt: motion_fmt.0,
            output_fmt: output_fmt.0,
            ui_fmt: None,
            distortion: false,
            internal_history: false,
        }
    }

    pub fn with_context_id(mut self, context_id: u64) -> Self {
        self.context_id = context_id;
        self
    }

    pub fn with_ui_format(mut self, fmt: Option<MTLPixelFormat>) -> Self {
        self.ui_fmt = fmt.map(|f| f.0);
        self
    }

    pub fn with_distortion(mut self, enabled: bool) -> Self {
        self.distortion = enabled;
        self
    }

    pub fn with_internal_history(mut self, enabled: bool) -> Self {
        self.internal_history = enabled;
        self
    }
}

/// Low-level Metal texture inputs for a single `FrameInterpolator::encode` pass.
pub struct FrameInterpolateInputs<'a> {
    /// Current frame color texture (output resolution).
    pub color: &'a MtlTexture,
    /// Previous frame color texture (ignored when MetalFX owns history internally).
    pub prev_color: Option<&'a MtlTexture>,
    /// Depth texture (input resolution).
    pub depth: &'a MtlTexture,
    /// Motion-vector texture (input resolution).
    pub motion: &'a MtlTexture,
    /// Interpolated output frame (output resolution).
    pub output: &'a MtlTexture,
    /// Optional UI texture (output resolution).
    pub ui: Option<&'a MtlTexture>,
    /// Optional bidirectional distortion field.
    pub distortion: Option<&'a MtlTexture>,
    pub motion_vector_scale: [f32; 2],
    pub jitter_offset: [f32; 2],
    pub delta_time: f32,
    pub near_plane: f32,
    pub far_plane: f32,
    pub field_of_view: f32,
    pub aspect_ratio: f32,
    pub reset: bool,
    pub depth_reversed: bool,
    /// True when `ui` is a precomposition of `color` and UI (so MetalFX
    /// decomposites `color` before recompositing UI onto the generated frame).
    pub ui_composited: bool,
    /// Active content region inside the input textures (0 = full texture).
    pub content_size: [u32; 2],
    pub fence: Option<&'a ProtocolObject<dyn MTLFence>>,
}

/// A cached `MTL4FXFrameInterpolator` instance and its hardware texture-usage requirements.
pub struct FrameInterpolator {
    obj: Retained<AnyObject>,
    pub input_w: u32,
    pub input_h: u32,
    pub output_w: u32,
    pub output_h: u32,
    pub color_usage: MTLTextureUsage,
    pub depth_usage: MTLTextureUsage,
    pub motion_usage: MTLTextureUsage,
    pub output_usage: MTLTextureUsage,
    pub ui_usage: Option<MTLTextureUsage>,
    pub distortion_usage: Option<MTLTextureUsage>,
    pub internal_history: bool,
    has_fence_setter: bool,
    has_content_size: bool,
    has_ui_composited: bool,
    has_distortion_setter: bool,
}

// SAFETY: `FrameInterpolator` is only mutated while holding its enclosing `Mutex`,
// and `MTL4FXFrameInterpolator` objects may be encoded from any thread when externally synchronized.
unsafe impl Send for FrameInterpolator {}
unsafe impl Sync for FrameInterpolator {}

impl FrameInterpolator {
    pub(crate) fn has_fence(&self) -> bool {
        self.has_fence_setter
    }

    /// Encode MetalFX frame interpolation directly into an open `MTL4CommandBuffer`
    /// (caller must ensure no active command encoder is open on `cb` and that
    /// prior/subsequent GPU stages are synchronized with Metal 4 queue barriers).
    pub fn encode(&mut self, cb: &MtlCommandBuffer, inputs: &FrameInterpolateInputs<'_>) {
        let delta_time = if inputs.delta_time.is_finite() && inputs.delta_time > 0.0 {
            inputs.delta_time
        } else {
            1.0 / 60.0
        };
        let sanitize = |v: f32, fallback: f32| if v.is_finite() && v > 0.0 { v } else { fallback };
        unsafe {
            let _: () = msg_send![&*self.obj, setColorTexture: inputs.color];
            if !self.internal_history {
                if let Some(prev) = inputs.prev_color {
                    let _: () = msg_send![&*self.obj, setPrevColorTexture: prev];
                }
            }
            let _: () = msg_send![&*self.obj, setDepthTexture: inputs.depth];
            let _: () = msg_send![&*self.obj, setMotionTexture: inputs.motion];
            let _: () = msg_send![&*self.obj, setOutputTexture: inputs.output];
            if self.ui_usage.is_some() {
                let _: () = msg_send![&*self.obj, setUITexture: inputs.ui];
                if self.has_ui_composited {
                    let _: () = msg_send![&*self.obj, setIsUITextureComposited: Bool::new(inputs.ui.is_some() && inputs.ui_composited)];
                }
            }
            if self.has_distortion_setter && self.distortion_usage.is_some() {
                let _: () = msg_send![&*self.obj, setDistortionTexture: inputs.distortion];
            }
            let _: () = msg_send![&*self.obj, setMotionVectorScaleX: inputs.motion_vector_scale[0]];
            let _: () = msg_send![&*self.obj, setMotionVectorScaleY: inputs.motion_vector_scale[1]];
            let _: () = msg_send![&*self.obj, setJitterOffsetX: inputs.jitter_offset[0]];
            let _: () = msg_send![&*self.obj, setJitterOffsetY: inputs.jitter_offset[1]];
            let _: () = msg_send![&*self.obj, setDeltaTime: delta_time];
            let _: () = msg_send![&*self.obj, setNearPlane: sanitize(inputs.near_plane, 0.1)];
            let _: () = msg_send![&*self.obj, setFarPlane: sanitize(inputs.far_plane, 1000.0)];
            let _: () = msg_send![&*self.obj, setFieldOfView: sanitize(inputs.field_of_view, 60.0)];
            let _: () = msg_send![&*self.obj, setAspectRatio: sanitize(inputs.aspect_ratio, 16.0 / 9.0)];
            let _: () = msg_send![&*self.obj, setShouldResetHistory: Bool::new(inputs.reset)];
            let _: () = msg_send![&*self.obj, setDepthReversed: Bool::new(inputs.depth_reversed)];
            if self.has_content_size && inputs.content_size[0] > 0 && inputs.content_size[1] > 0 {
                let _: () = msg_send![&*self.obj, setContentWidth: inputs.content_size[0] as usize];
                let _: () = msg_send![&*self.obj, setContentHeight: inputs.content_size[1] as usize];
            }
            if self.has_fence_setter {
                let _: () = msg_send![&*self.obj, setFence: inputs.fence];
            }
            let _: () = msg_send![&*self.obj, encodeToCommandBuffer: cb];
            // Release texture/fence references immediately so cached interpolators never pin
            // transient render targets across resizes or resource destruction.
            if self.has_content_size && inputs.content_size[0] > 0 && inputs.content_size[1] > 0 {
                let _: () = msg_send![&*self.obj, setContentWidth: 0usize];
                let _: () = msg_send![&*self.obj, setContentHeight: 0usize];
            }
            let _: () = msg_send![&*self.obj, setColorTexture: None::<&MtlTexture>];
            if !self.internal_history {
                let _: () = msg_send![&*self.obj, setPrevColorTexture: None::<&MtlTexture>];
            }
            let _: () = msg_send![&*self.obj, setDepthTexture: None::<&MtlTexture>];
            let _: () = msg_send![&*self.obj, setMotionTexture: None::<&MtlTexture>];
            let _: () = msg_send![&*self.obj, setOutputTexture: None::<&MtlTexture>];
            if self.ui_usage.is_some() {
                let _: () = msg_send![&*self.obj, setUITexture: None::<&MtlTexture>];
                if self.has_ui_composited {
                    let _: () = msg_send![&*self.obj, setIsUITextureComposited: Bool::NO];
                }
            }
            if self.has_distortion_setter && self.distortion_usage.is_some() {
                let _: () = msg_send![&*self.obj, setDistortionTexture: None::<&MtlTexture>];
            }
            if self.has_fence_setter {
                let _: () = msg_send![&*self.obj, setFence: None::<&ProtocolObject<dyn MTLFence>>];
            }
        }
        FRAME_INTERP_ENCODE_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

/// High-level D3D12 `Resource` parameters for `CommandList::frame_interpolate`.
pub struct FrameInterpolateParams<'a> {
    pub context_id: u64,
    pub output: &'a Resource,
    pub color: &'a Resource,
    pub prev_color: Option<&'a Resource>,
    pub depth: &'a Resource,
    pub motion: &'a Resource,
    pub ui: Option<&'a Resource>,
    pub distortion: Option<&'a Resource>,
    pub output_size: [u32; 2],
    pub input_size: [u32; 2],
    pub motion_vector_scale: [f32; 2],
    pub jitter_offset: [f32; 2],
    pub reset: bool,
    pub depth_reversed: bool,
    pub delta_time: f32,
    pub near_plane: f32,
    pub far_plane: f32,
    pub field_of_view: f32,
    pub aspect_ratio: f32,
    pub ui_composited: bool,
    pub fence: Option<&'a ProtocolObject<dyn MTLFence>>,
}

impl<'a> FrameInterpolateParams<'a> {
    pub fn new(
        output: &'a Resource,
        color: &'a Resource,
        depth: &'a Resource,
        motion: &'a Resource,
    ) -> Self {
        Self {
            context_id: 0,
            output,
            color,
            prev_color: None,
            depth,
            motion,
            ui: None,
            distortion: None,
            output_size: [0, 0],
            input_size: [0, 0],
            motion_vector_scale: [1.0, 1.0],
            jitter_offset: [0.0, 0.0],
            reset: false,
            depth_reversed: false,
            delta_time: 1.0 / 60.0,
            near_plane: 0.1,
            far_plane: 1000.0,
            field_of_view: 60.0,
            aspect_ratio: 16.0 / 9.0,
            ui_composited: false,
            fence: None,
        }
    }
}

/// Returns the `ColorProcessingMode` for a color-renderable floating-point or
/// normalized format supported by `MTL4FXSpatialScaler`, or `None` for integer,
/// depth/stencil, compressed, or non-renderable formats.
///
/// Floating-point HDR formats (`RGBA16Float`, `RG11B10Float`, `RGBA32Float`)
/// deliberately use [`ColorProcessingMode::Linear`] rather than
/// [`ColorProcessingMode::Hdr`]: Apple's Metal 4 spatial scaler `Hdr` mode
/// applies a reversible Reinhard-like tone compression (`y = x / (1 + x)`) at
/// reduced internal precision near `y = 1.0`, which causes severe flat contour
/// plateaus, edge ringing, and a `~484` highlight clamp on pre-exposed linear
/// HDR scene buffers (`10..5000+`, as produced by Northlight/UE5 before
/// post-upscale exposure division). `Linear` mode is scale-invariant across
/// the full floating-point HDR range without clamping or dark/sky banding.
pub fn color_processing_mode(fmt: MTLPixelFormat) -> Option<ColorProcessingMode> {
    match fmt {
        MTLPixelFormat::RGBA8Unorm
        | MTLPixelFormat::RGBA8Unorm_sRGB
        | MTLPixelFormat::BGRA8Unorm
        | MTLPixelFormat::BGRA8Unorm_sRGB
        | MTLPixelFormat::RGB10A2Unorm
        | MTLPixelFormat::BGR10A2Unorm
        | MTLPixelFormat::RGBA16Unorm => Some(ColorProcessingMode::Perceptual),
        MTLPixelFormat::RGBA16Float
        | MTLPixelFormat::RG11B10Float
        | MTLPixelFormat::RGBA32Float => Some(ColorProcessingMode::Linear),
        _ => None,
    }
}

/// True when `fmt` is a valid depth texture pixel format for `MTL4FXTemporalScaler`.
pub fn temporal_depth_format_supported(fmt: MTLPixelFormat) -> bool {
    matches!(
        fmt,
        MTLPixelFormat::Depth32Float
            | MTLPixelFormat::Depth32Float_Stencil8
            | MTLPixelFormat::Depth16Unorm
            | MTLPixelFormat::R32Float
            | MTLPixelFormat::R16Float
            | MTLPixelFormat::R16Unorm
    )
}

/// True when `fmt` is a valid motion-vector texture pixel format for `MTL4FXTemporalScaler`.
pub fn temporal_motion_format_supported(fmt: MTLPixelFormat) -> bool {
    matches!(
        fmt,
        MTLPixelFormat::RG16Float
            | MTLPixelFormat::RG32Float
            | MTLPixelFormat::RGBA16Float
            | MTLPixelFormat::RGBA32Float
    )
}

/// True when `fmt` is a valid reactive-mask texture pixel format for `MTL4FXTemporalScaler`.
pub fn temporal_reactive_format_supported(fmt: MTLPixelFormat) -> bool {
    matches!(
        fmt,
        MTLPixelFormat::R8Unorm
            | MTLPixelFormat::R16Unorm
            | MTLPixelFormat::R16Float
            | MTLPixelFormat::R32Float
            | MTLPixelFormat::RGBA8Unorm
            | MTLPixelFormat::RGBA16Float
    )
}

/// Choose the MetalFX color processing mode for an `(input, output)` format pair.
/// Both formats must be color-renderable floating-point or normalized formats.
pub fn select_color_processing_mode(
    color_fmt: MTLPixelFormat,
    output_fmt: MTLPixelFormat,
) -> Option<ColorProcessingMode> {
    let in_mode = color_processing_mode(color_fmt)?;
    let out_mode = color_processing_mode(output_fmt)?;
    Some(match (in_mode, out_mode) {
        (ColorProcessingMode::Hdr, _) | (_, ColorProcessingMode::Hdr) => ColorProcessingMode::Hdr,
        (ColorProcessingMode::Linear, _) | (_, ColorProcessingMode::Linear) => ColorProcessingMode::Linear,
        _ => ColorProcessingMode::Perceptual,
    })
}

struct SendTex(Retained<MtlTexture>);
unsafe impl Send for SendTex {}
unsafe impl Sync for SendTex {}

struct FrameInterpolatorEntry {
    obj: Retained<AnyObject>,
    has_depth_rev: bool,
    has_camera_planes: bool,
    has_fov: bool,
    has_aspect: bool,
    has_content_size: bool,
}
unsafe impl Send for FrameInterpolatorEntry {}
unsafe impl Sync for FrameInterpolatorEntry {}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FrameInterpKey {
    context_id: u64,
    w: u32,
    h: u32,
    color_fmt: usize,
    depth_fmt: usize,
    motion_fmt: usize,
}

struct MetalFxRuntime {
    spatial_desc_cls: Option<&'static AnyClass>,
    temporal_desc_cls: Option<&'static AnyClass>,
    denoised_desc_cls: Option<&'static AnyClass>,
    frame_interp_desc_cls: Option<&'static AnyClass>,
    temporal_min_scale: f32,
    temporal_max_scale: f32,
    /// Dedicated `MTL4Compiler` without `MTL4PipelineDataSetSerializer`.
    /// Sharing `PipelineCache`'s serializer-backed compiler with MetalFX
    /// scaler creation triggers a NULL `dispatch_data_create_map` crash inside
    /// `-[_MTLBinaryArchive newArchiverIdWithBinaryKey:entry:srcArchiverId:functionType:]`
    /// after compiling lazy PSO variants in the same session.
    compiler: Retained<ProtocolObject<dyn MTL4Compiler>>,
    scalers: Mutex<HashMap<ScalerKey, Option<Arc<Mutex<SpatialScaler>>>>>,
    temporal_scalers: Mutex<HashMap<(TemporalScalerKey, bool), Option<Arc<Mutex<TemporalScaler>>>>>,
    framegen_interpolators: Mutex<HashMap<FrameInterpKey, Option<Arc<Mutex<FrameInterpolatorEntry>>>>>,
    denoised_scalers: Mutex<HashMap<DenoisedScalerKey, Option<Arc<Mutex<DenoisedScaler>>>>>,
    frame_interpolators: Mutex<HashMap<FrameInterpolatorKey, Option<Arc<Mutex<FrameInterpolator>>>>>,
    scratch: Mutex<HashMap<(u32, u32, usize, usize, u8), SendTex>>,
}

impl MetalFxRuntime {
    fn compiler(&self) -> Option<Retained<ProtocolObject<dyn MTL4Compiler>>> {
        Some(self.compiler.clone())
    }
}

unsafe impl Send for MetalFxRuntime {}
unsafe impl Sync for MetalFxRuntime {}

fn probe_m4_descriptor_class(
    cls_name: &CStr,
    dev: &ProtocolObject<dyn MTLDevice>,
    kind: &str,
    dev_name: &str,
) -> Option<&'static AnyClass> {
    let Some(cls) = AnyClass::get(cls_name) else {
        log::warn!(target: "d3d", "metalfx: {} class missing", cls_name.to_string_lossy());
        return None;
    };
    let has_m4_query: Bool = unsafe {
        msg_send![cls, respondsToSelector: objc2::sel!(supportsMetal4FX:)]
    };
    if !has_m4_query.as_bool() {
        log::info!(target: "d3d", "metalfx: {kind} supportsMetal4FX: unavailable on this OS");
        return None;
    }
    let supported: Bool = unsafe { msg_send![cls, supportsMetal4FX: dev] };
    if !supported.as_bool() {
        log::info!(target: "d3d", "metalfx: device {dev_name} does not support Metal 4 FX {kind} scaling");
        return None;
    }
    Some(cls)
}

fn runtime() -> Option<&'static MetalFxRuntime> {
    static RT: OnceLock<Option<MetalFxRuntime>> = OnceLock::new();
    RT.get_or_init(|| {
        let d = super::device()?;
        let handle = unsafe { libc::dlopen(METALFX_PATH.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
        if handle.is_null() {
            log::info!(target: "d3d", "metalfx: MetalFX.framework unavailable; using compute upscale fallback");
            return None;
        }
        let spatial_desc_cls =
            probe_m4_descriptor_class(c"MTLFXSpatialScalerDescriptor", &*d.dev, "spatial", &d.name);
        let temporal_desc_cls =
            probe_m4_descriptor_class(c"MTLFXTemporalScalerDescriptor", &*d.dev, "temporal", &d.name);
        let denoised_desc_cls = probe_m4_descriptor_class(
            c"MTLFXTemporalDenoisedScalerDescriptor",
            &*d.dev,
            "denoised temporal",
            &d.name,
        );
        let frame_interp_desc_cls = probe_m4_descriptor_class(
            c"MTLFXFrameInterpolatorDescriptor",
            &*d.dev,
            "frame interpolation",
            &d.name,
        );
        if spatial_desc_cls.is_none()
            && temporal_desc_cls.is_none()
            && denoised_desc_cls.is_none()
            && frame_interp_desc_cls.is_none()
        {
            return None;
        }
        let cdesc = MTL4CompilerDescriptor::new();
        let compiler = match d.dev.newCompilerWithDescriptor_error(&cdesc) {
            Ok(c) => c,
            Err(e) => {
                log::warn!(target: "d3d", "metalfx: newCompilerWithDescriptor failed: {e}");
                return None;
            }
        };
        let (temporal_min_scale, temporal_max_scale) = if let Some(tcls) = temporal_desc_cls {
            let has_min: Bool = unsafe {
                msg_send![tcls, respondsToSelector: objc2::sel!(supportedInputContentMinScaleForDevice:)]
            };
            let has_max: Bool = unsafe {
                msg_send![tcls, respondsToSelector: objc2::sel!(supportedInputContentMaxScaleForDevice:)]
            };
            let min_s: f32 = if has_min.as_bool() {
                unsafe { msg_send![tcls, supportedInputContentMinScaleForDevice: &*d.dev] }
            } else {
                1.0
            };
            let max_s: f32 = if has_max.as_bool() {
                unsafe { msg_send![tcls, supportedInputContentMaxScaleForDevice: &*d.dev] }
            } else {
                3.0
            };
            (min_s, max_s)
        } else {
            (1.0, 1.0)
        };
        log::info!(
            target: "d3d",
            "metalfx: Metal 4 FX ready on {} (spatial={}, temporal={}, denoised={}, frame-interp={}, scale=[{:.2}, {:.2}])",
            d.name,
            spatial_desc_cls.is_some(),
            temporal_desc_cls.is_some(),
            denoised_desc_cls.is_some(),
            frame_interp_desc_cls.is_some(),
            temporal_min_scale,
            temporal_max_scale,
        );
        Some(MetalFxRuntime {
            spatial_desc_cls,
            temporal_desc_cls,
            denoised_desc_cls,
            frame_interp_desc_cls,
            temporal_min_scale,
            temporal_max_scale,
            compiler,
            scalers: Mutex::new(HashMap::new()),
            temporal_scalers: Mutex::new(HashMap::new()),
            framegen_interpolators: Mutex::new(HashMap::new()),
            denoised_scalers: Mutex::new(HashMap::new()),
            frame_interpolators: Mutex::new(HashMap::new()),
            scratch: Mutex::new(HashMap::new()),
        })
    })
    .as_ref()
}

fn env_enabled() -> bool {
    static ENV_ON: OnceLock<bool> = OnceLock::new();
    *ENV_ON.get_or_init(|| {
        std::env::var_os("PORT_METALFX")
            .or_else(|| std::env::var_os("AW2_METALFX"))
            .is_none_or(|v| v != "0")
    })
}

fn temporal_env_enabled() -> bool {
    static TEMPORAL_ON: OnceLock<bool> = OnceLock::new();
    *TEMPORAL_ON.get_or_init(|| {
        std::env::var_os("PORT_METALFX_TEMPORAL")
            .or_else(|| std::env::var_os("AW2_METALFX_TEMPORAL"))
            .is_none_or(|v| v != "0")
    })
}

/// True when `MetalFX.framework` loaded and this GPU supports Metal 4 spatial scaling.
pub fn is_available() -> bool {
    runtime().is_some_and(|rt| rt.spatial_desc_cls.is_some())
}

/// True when `MetalFX.framework` loaded and this GPU supports Metal 4 temporal scaling.
pub fn is_temporal_available() -> bool {
    runtime().is_some_and(|rt| rt.temporal_desc_cls.is_some())
}

/// True when `MetalFX.framework` loaded and this GPU supports `MTL4FXFrameInterpolator`.
pub fn frame_interpolator_supported() -> bool {
    runtime().is_some_and(|rt| rt.frame_interp_desc_cls.is_some())
}

/// Evict any cached `MTL4FXFrameInterpolator` owned by `context_id`.
pub(super) fn evict_frame_interpolator(context_id: u64) {
    if let Some(rt) = runtime() {
        rt.framegen_interpolators
            .lock()
            .unwrap()
            .retain(|k, _| k.context_id != context_id);
    }
}

/// Sanitize optional game camera parameters into valid `MTL4FXFrameInterpolator`
/// `(near_plane, far_plane, fov_deg, aspect_ratio)` values (`near < far`,
/// finite positive planes, vertical FOV in degrees). Handles reversed-Z and
/// infinite far planes (where FSR passes `FLT_MAX` in `cameraNear`).
pub(super) fn sanitize_frame_interp_camera(
    w: u32,
    h: u32,
    camera_near: Option<f32>,
    camera_far: Option<f32>,
    camera_fov_deg: Option<f32>,
) -> (f32, f32, f32, f32) {
    let mut near = 0.1f32;
    let mut far = 10_000.0f32;
    let is_inf_plane = |v: f32| !v.is_finite() || v <= 0.0 || v > 1e10;
    if let (Some(a), Some(b)) = (camera_near, camera_far) {
        if is_inf_plane(a) && !is_inf_plane(b) {
            near = b.clamp(1e-4, 1e4);
            far = (near * 100_000.0).clamp(near + 1.0, 1e6);
        } else if is_inf_plane(b) && !is_inf_plane(a) {
            near = a.clamp(1e-4, 1e4);
            far = (near * 100_000.0).clamp(near + 1.0, 1e6);
        } else if !is_inf_plane(a) && !is_inf_plane(b) && (a - b).abs() > 1e-4 {
            let (lo, hi) = if a < b { (a, b) } else { (b, a) };
            near = lo.clamp(1e-4, 1e4);
            far = hi.clamp(near + 1e-2, 1e6);
        }
    }
    let fov_deg = camera_fov_deg
        .filter(|f| f.is_finite() && (5.0..=170.0).contains(f))
        .unwrap_or(60.0);
    let aspect = (w.max(1) as f32) / (h.max(1) as f32);
    (near, far, fov_deg, aspect)
}

/// Encode a single `MTL4FXFrameInterpolator` midpoint pass (2x) directly into an
/// open `MTL4CommandBuffer` (no active command encoder). Returns `false` if this
/// device/OS or format combination is unsupported.
#[allow(clippy::too_many_arguments)]
pub(super) fn encode_frame_interpolator(
    cb: &MtlCommandBuffer,
    context_id: u64,
    w: u32,
    h: u32,
    color_fmt: MTLPixelFormat,
    color: &MtlTexture,
    prev_color: &MtlTexture,
    depth: &MtlTexture,
    motion: &MtlTexture,
    output: &MtlTexture,
    depth_reversed: bool,
    reset_history: bool,
    delta_time: f32,
    camera_near: Option<f32>,
    camera_far: Option<f32>,
    camera_fov_deg: Option<f32>,
) -> bool {
    let Some(rt) = runtime() else {
        return false;
    };
    let Some(desc_cls) = rt.frame_interp_desc_cls else {
        return false;
    };
    let depth_fmt = depth.pixelFormat();
    let motion_fmt = motion.pixelFormat();
    let key = FrameInterpKey {
        context_id,
        w,
        h,
        color_fmt: color_fmt.0,
        depth_fmt: depth_fmt.0,
        motion_fmt: motion_fmt.0,
    };
    let entry_opt = {
        let mut map = rt.framegen_interpolators.lock().unwrap();
        if let Some(existing) = map.get(&key) {
            existing.clone()
        } else {
            let Some(d) = super::device() else {
                return false;
            };
            let created = objc2::rc::autoreleasepool(|_| {
                let desc: Retained<AnyObject> = unsafe { msg_send![desc_cls, new] };
                let has_ctor: Bool = unsafe {
                    msg_send![&*desc, respondsToSelector: objc2::sel!(newFrameInterpolatorWithDevice:compiler:)]
                };
                if !has_ctor.as_bool() {
                    return None;
                }
                unsafe {
                    let _: () = msg_send![&*desc, setInputWidth: w as usize];
                    let _: () = msg_send![&*desc, setInputHeight: h as usize];
                    let _: () = msg_send![&*desc, setOutputWidth: w as usize];
                    let _: () = msg_send![&*desc, setOutputHeight: h as usize];
                    let _: () = msg_send![&*desc, setColorTextureFormat: color_fmt];
                    let _: () = msg_send![&*desc, setOutputTextureFormat: output.pixelFormat()];
                    let _: () = msg_send![&*desc, setDepthTextureFormat: depth_fmt];
                    let _: () = msg_send![&*desc, setMotionTextureFormat: motion_fmt];
                    let has_prev: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setRequiresPrevColorTexture:)];
                    if has_prev.as_bool() {
                        let _: () = msg_send![&*desc, setRequiresPrevColorTexture: Bool::YES];
                    }
                }
                let compiler = rt.compiler()?;
                let obj: Option<Retained<AnyObject>> = unsafe {
                    msg_send![&*desc, newFrameInterpolatorWithDevice: &*d.dev, compiler: &*compiler]
                };
                let obj = obj?;
                let has_depth_rev: Bool =
                    unsafe { msg_send![&*obj, respondsToSelector: objc2::sel!(setDepthReversed:)] };
                let has_camera_planes: Bool =
                    unsafe { msg_send![&*obj, respondsToSelector: objc2::sel!(setNearPlane:)] };
                let has_fov: Bool =
                    unsafe { msg_send![&*obj, respondsToSelector: objc2::sel!(setFieldOfView:)] };
                let has_aspect: Bool =
                    unsafe { msg_send![&*obj, respondsToSelector: objc2::sel!(setAspectRatio:)] };
                let has_content_size: Bool =
                    unsafe { msg_send![&*obj, respondsToSelector: objc2::sel!(setContentWidth:)] };
                Some(Arc::new(Mutex::new(FrameInterpolatorEntry {
                    obj,
                    has_depth_rev: has_depth_rev.as_bool(),
                    has_camera_planes: has_camera_planes.as_bool(),
                    has_fov: has_fov.as_bool(),
                    has_aspect: has_aspect.as_bool(),
                    has_content_size: has_content_size.as_bool(),
                })))
            });
            map.insert(key, created.clone());
            created
        }
    };
    let Some(entry) = entry_opt else {
        return false;
    };
    let (near_plane, far_plane, fov_deg, aspect_ratio) =
        sanitize_frame_interp_camera(w, h, camera_near, camera_far, camera_fov_deg);
    let guard = entry.lock().unwrap();
    unsafe {
        if guard.has_content_size {
            let _: () = msg_send![&*guard.obj, setContentWidth: w as usize];
            let _: () = msg_send![&*guard.obj, setContentHeight: h as usize];
        }
        let _: () = msg_send![&*guard.obj, setColorTexture: color];
        let _: () = msg_send![&*guard.obj, setPrevColorTexture: prev_color];
        let _: () = msg_send![&*guard.obj, setDepthTexture: depth];
        let _: () = msg_send![&*guard.obj, setMotionTexture: motion];
        let _: () = msg_send![&*guard.obj, setOutputTexture: output];
        let _: () = msg_send![&*guard.obj, setMotionVectorScaleX: 1.0f32];
        let _: () = msg_send![&*guard.obj, setMotionVectorScaleY: 1.0f32];
        let _: () = msg_send![&*guard.obj, setDeltaTime: delta_time];
        if guard.has_camera_planes {
            let _: () = msg_send![&*guard.obj, setNearPlane: near_plane];
            let _: () = msg_send![&*guard.obj, setFarPlane: far_plane];
        }
        if guard.has_fov {
            let _: () = msg_send![&*guard.obj, setFieldOfView: fov_deg];
        }
        if guard.has_aspect {
            let _: () = msg_send![&*guard.obj, setAspectRatio: aspect_ratio];
        }
        let _: () = msg_send![&*guard.obj, setShouldResetHistory: Bool::new(reset_history)];
        if guard.has_depth_rev {
            let _: () = msg_send![&*guard.obj, setDepthReversed: Bool::new(depth_reversed)];
        }
        let _: () = msg_send![&*guard.obj, encodeToCommandBuffer: cb];
        let _: () = msg_send![&*guard.obj, setColorTexture: None::<&MtlTexture>];
        let _: () = msg_send![&*guard.obj, setPrevColorTexture: None::<&MtlTexture>];
        let _: () = msg_send![&*guard.obj, setDepthTexture: None::<&MtlTexture>];
        let _: () = msg_send![&*guard.obj, setMotionTexture: None::<&MtlTexture>];
        let _: () = msg_send![&*guard.obj, setOutputTexture: None::<&MtlTexture>];
    }
    true
}

/// True when MetalFX.framework loaded and this GPU supports Metal 4
/// `MTL4FXTemporalDenoisedScaler` (DLSS Ray Reconstruction equivalent).
pub fn is_denoised_temporal_available() -> bool {
    runtime().is_some_and(|rt| rt.denoised_desc_cls.is_some())
}

/// True when MetalFX.framework loaded and this GPU supports Metal 4
/// `MTL4FXFrameInterpolator` (DLSS Frame Generation equivalent).
pub fn is_frame_interpolator_available() -> bool {
    runtime().is_some_and(|rt| rt.frame_interp_desc_cls.is_some())
}
/// Supported `(min_scale, max_scale)` dynamic-resolution bounds for `MTL4FXTemporalScaler`.
pub fn temporal_scale_limits() -> Option<(f32, f32)> {
    let rt = runtime()?;
    rt.temporal_desc_cls?;
    Some((rt.temporal_min_scale, rt.temporal_max_scale))
}

/// True when MetalFX spatial upscaling is both enabled (`PORT_METALFX` / `AW2_METALFX` != `0`)
/// and supported by the active Metal 4 device.
pub fn is_enabled() -> bool {
    env_enabled() && is_available()
}

/// True when MetalFX temporal upscaling is both enabled (`PORT_METALFX` != `0` and
/// `PORT_METALFX_TEMPORAL` != `0`) and supported by the active Metal 4 device.
pub fn is_temporal_enabled() -> bool {
    env_enabled() && temporal_env_enabled() && is_temporal_available()
}

/// True when MetalFX denoised temporal scaling is enabled and supported.
pub fn is_denoised_temporal_enabled() -> bool {
    env_enabled() && temporal_env_enabled() && is_denoised_temporal_available()
}

/// True when MetalFX frame interpolation is enabled and supported.
pub fn is_frame_interpolator_enabled() -> bool {
    env_enabled() && temporal_env_enabled() && is_frame_interpolator_available()
}

/// Fetch or create a cached `MTL4FXSpatialScaler` for `(input_w, input_h, color_fmt)`
/// -> `(output_w, output_h, output_fmt)`. Unsupported combinations are negative-cached
/// so repeated calls fall back to the compute shader without re-probing MetalFX.
pub fn get_or_create_scaler(
    input_w: u32,
    input_h: u32,
    color_fmt: MTLPixelFormat,
    output_w: u32,
    output_h: u32,
    output_fmt: MTLPixelFormat,
) -> Option<Arc<Mutex<SpatialScaler>>> {
    if input_w == 0 || input_h == 0 || output_w == 0 || output_h == 0 {
        return None;
    }
    let mode = select_color_processing_mode(color_fmt, output_fmt)?;
    let rt = runtime()?;
    let desc_cls = rt.spatial_desc_cls?;
    let key = ScalerKey {
        input_w,
        input_h,
        color_fmt: color_fmt.0,
        output_w,
        output_h,
        output_fmt: output_fmt.0,
    };
    if let Some(cached) = rt.scalers.lock().unwrap().get(&key) {
        return cached.clone();
    }

    let d = super::device()?;
    let created: Option<Arc<Mutex<SpatialScaler>>> = objc2::rc::autoreleasepool(|_| {
        let desc: Retained<AnyObject> = unsafe { msg_send![desc_cls, new] };
        let has_m4_ctor: Bool = unsafe {
            msg_send![&*desc, respondsToSelector: objc2::sel!(newSpatialScalerWithDevice:compiler:)]
        };
        if !has_m4_ctor.as_bool() {
            return None;
        }
        unsafe {
            let _: () = msg_send![&*desc, setInputWidth: input_w as usize];
            let _: () = msg_send![&*desc, setInputHeight: input_h as usize];
            let _: () = msg_send![&*desc, setOutputWidth: output_w as usize];
            let _: () = msg_send![&*desc, setOutputHeight: output_h as usize];
            let _: () = msg_send![&*desc, setColorTextureFormat: color_fmt];
            let _: () = msg_send![&*desc, setOutputTextureFormat: output_fmt];
            let _: () = msg_send![&*desc, setColorProcessingMode: mode as isize];
            let has_sync: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setRequiresSynchronousInitialization:)];
            if has_sync.as_bool() {
                let _: () = msg_send![&*desc, setRequiresSynchronousInitialization: Bool::YES];
            }
        }
        let compiler = rt.compiler()?;
        let obj: Option<Retained<AnyObject>> = unsafe {
            msg_send![&*desc, newSpatialScalerWithDevice: &*d.dev, compiler: &*compiler]
        };
        let obj = obj?;
        let color_usage: MTLTextureUsage = unsafe { msg_send![&*obj, colorTextureUsage] };
        let output_usage: MTLTextureUsage = unsafe { msg_send![&*obj, outputTextureUsage] };
        let has_fence_setter: Bool = unsafe {
            msg_send![&*obj, respondsToSelector: objc2::sel!(setFence:)]
        };
        log::debug!(
            target: "d3d",
            "metalfx: created spatial scaler {}x{} ({:?}) -> {}x{} ({:?}) mode={:?} in_usage={:?} out_usage={:?}",
            input_w,
            input_h,
            color_fmt,
            output_w,
            output_h,
            output_fmt,
            mode,
            color_usage,
            output_usage
        );
        Some(Arc::new(Mutex::new(SpatialScaler {
            obj,
            color_usage,
            output_usage,
            mode,
            has_fence_setter: has_fence_setter.as_bool(),
        })))
    });

    let mut cache = rt.scalers.lock().unwrap();
    cache.entry(key).or_insert_with(|| created).clone()
}

/// True when a usable (non-negative-cached) `MTL4FXTemporalScaler` already exists for `key`.
pub fn has_cached_temporal_scaler(key: TemporalScalerKey) -> bool {
    let Some(rt) = runtime() else {
        return false;
    };
    let cache = rt.temporal_scalers.lock().unwrap();
    [false, true].iter().any(|&companion| cache.get(&(key, companion)).is_some_and(Option::is_some))
}

/// Remove all cached `MTL4FXTemporalScaler` instances belonging to `context_id`
/// (e.g. when a Streamline viewport or upscaler context is freed).
pub fn evict_temporal_scaler_context(context_id: u64) {
    super::taau::evict_context(context_id);
    super::nr::evict_context(context_id);
    super::dlss45::evict_context(context_id);
    let Some(rt) = runtime() else {
        return;
    };
    rt.temporal_scalers
        .lock()
        .unwrap()
        .retain(|(k, _), _| k.context_id != context_id);
    rt.denoised_scalers
        .lock()
        .unwrap()
        .retain(|k, _| k.context_id != context_id);
    rt.frame_interpolators
        .lock()
        .unwrap()
        .retain(|k, _| k.context_id != context_id);
}

#[cfg(test)]
pub(crate) fn temporal_scaler_count_for_context(context_id: u64) -> usize {
    let Some(rt) = runtime() else {
        return 0;
    };
    rt.temporal_scalers
        .lock()
        .unwrap()
        .iter()
        .filter(|((k, _), v)| k.context_id == context_id && v.is_some())
        .count()
}

/// Fetch or create a cached `MTL4FXTemporalScaler` for `key`.
/// Unsupported format/dimension combinations are logged clearly and negative-cached
/// so callers fall back cleanly to spatial/bilinear upscaling without re-probing.
pub fn get_or_create_temporal_scaler(key: TemporalScalerKey) -> Option<Arc<Mutex<TemporalScaler>>> {
    temporal_scaler(key, false)
}

pub(super) fn temporal_scaler(key: TemporalScalerKey, companion: bool) -> Option<Arc<Mutex<TemporalScaler>>> {
    if key.input_w == 0 || key.input_h == 0 || key.output_w == 0 || key.output_h == 0 {
        return None;
    }
    let color_fmt = MTLPixelFormat(key.color_fmt);
    let depth_fmt = MTLPixelFormat(key.depth_fmt);
    let motion_fmt = MTLPixelFormat(key.motion_fmt);
    let output_fmt = MTLPixelFormat(key.output_fmt);
    let reactive_fmt = key.reactive_fmt.map(MTLPixelFormat);

    if color_processing_mode(color_fmt).is_none()
        || color_processing_mode(output_fmt).is_none()
        || !temporal_depth_format_supported(depth_fmt)
        || !temporal_motion_format_supported(motion_fmt)
        || reactive_fmt.is_some_and(|rf| !temporal_reactive_format_supported(rf))
    {
        return None;
    }

    let rt = runtime()?;
    let desc_cls = rt.temporal_desc_cls?;
    if let Some(cached) = rt.temporal_scalers.lock().unwrap().get(&(key, companion)) {
        return cached.clone();
    }

    let d = super::device()?;
    let created: Option<Arc<Mutex<TemporalScaler>>> = objc2::rc::autoreleasepool(|_| {
        let desc: Retained<AnyObject> = unsafe { msg_send![desc_cls, new] };
        let has_m4_ctor: Bool = unsafe {
            msg_send![&*desc, respondsToSelector: objc2::sel!(newTemporalScalerWithDevice:compiler:)]
        };
        if !has_m4_ctor.as_bool() {
            log::warn!(target: "d3d", "metalfx: MTLFXTemporalScalerDescriptor lacks newTemporalScalerWithDevice:compiler:");
            return None;
        }
        unsafe {
            let _: () = msg_send![&*desc, setInputWidth: key.input_w as usize];
            let _: () = msg_send![&*desc, setInputHeight: key.input_h as usize];
            let _: () = msg_send![&*desc, setOutputWidth: key.output_w as usize];
            let _: () = msg_send![&*desc, setOutputHeight: key.output_h as usize];
            let _: () = msg_send![&*desc, setColorTextureFormat: color_fmt];
            let _: () = msg_send![&*desc, setDepthTextureFormat: depth_fmt];
            let _: () = msg_send![&*desc, setMotionTextureFormat: motion_fmt];
            let _: () = msg_send![&*desc, setOutputTextureFormat: output_fmt];
            let _: () = msg_send![&*desc, setAutoExposureEnabled: Bool::new(key.auto_exposure)];
            let has_sync: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setRequiresSynchronousInitialization:)];
            if has_sync.as_bool() {
                let _: () = msg_send![&*desc, setRequiresSynchronousInitialization: Bool::YES];
            }
            if key.dynamic_resolution {
                let has_drs: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setInputContentPropertiesEnabled:)];
                if has_drs.as_bool() {
                    let _: () = msg_send![&*desc, setInputContentPropertiesEnabled: Bool::YES];
                    let _: () = msg_send![&*desc, setInputContentMinScale: rt.temporal_min_scale];
                    let _: () = msg_send![&*desc, setInputContentMaxScale: rt.temporal_max_scale];
                } else {
                    log::warn!(target: "d3d", "metalfx: dynamic resolution unsupported on MTLFXTemporalScalerDescriptor");
                    return None;
                }
            }
            if key.output_resolution_motion_vectors {
                let has_out_mv: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setOutputResolutionMotionVectorsEnabled:)];
                if has_out_mv.as_bool() {
                    let _: () = msg_send![&*desc, setOutputResolutionMotionVectorsEnabled: Bool::YES];
                } else {
                    log::warn!(target: "d3d", "metalfx: output-resolution motion vectors unsupported on MTLFXTemporalScalerDescriptor");
                    return None;
                }
            }
            if key.jittered_motion_vectors {
                let has_jit_mv: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setJitteredMotionVectorsEnabled:)];
                if has_jit_mv.as_bool() {
                    let _: () = msg_send![&*desc, setJitteredMotionVectorsEnabled: Bool::YES];
                } else {
                    log::warn!(target: "d3d", "metalfx: jittered motion vectors unsupported on MTLFXTemporalScalerDescriptor");
                    return None;
                }
            }
            if let Some(rf) = reactive_fmt {
                let has_re: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setReactiveMaskTextureEnabled:)];
                let has_rf: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setReactiveMaskTextureFormat:)];
                if has_re.as_bool() && has_rf.as_bool() {
                    let _: () = msg_send![&*desc, setReactiveMaskTextureEnabled: Bool::YES];
                    let _: () = msg_send![&*desc, setReactiveMaskTextureFormat: rf];
                } else {
                    log::warn!(target: "d3d", "metalfx: reactive mask unsupported on MTLFXTemporalScalerDescriptor");
                    return None;
                }
            }
        }
        let compiler = rt.compiler()?;
        let obj: Option<Retained<AnyObject>> =
            unsafe { msg_send![&*desc, newTemporalScalerWithDevice: &*d.dev, compiler: &*compiler] };
        let Some(obj) = obj else {
            log::warn!(
                target: "d3d",
                "metalfx: MTL4FXTemporalScaler unsupported for {}x{} (color={:?}, depth={:?}, motion={:?}, reactive={:?}) -> {}x{} ({:?}); falling back",
                key.input_w,
                key.input_h,
                color_fmt,
                depth_fmt,
                motion_fmt,
                reactive_fmt,
                key.output_w,
                key.output_h,
                output_fmt,
            );
            return None;
        };
        let color_usage: MTLTextureUsage = unsafe { msg_send![&*obj, colorTextureUsage] };
        let depth_usage: MTLTextureUsage = unsafe { msg_send![&*obj, depthTextureUsage] };
        let motion_usage: MTLTextureUsage = unsafe { msg_send![&*obj, motionTextureUsage] };
        let output_usage: MTLTextureUsage = unsafe { msg_send![&*obj, outputTextureUsage] };
        let reactive_usage = if reactive_fmt.is_some() {
            let has_new: Bool = unsafe {
                msg_send![&*obj, respondsToSelector: objc2::sel!(reactiveMaskTextureUsage)]
            };
            let has_old: Bool = unsafe {
                msg_send![&*obj, respondsToSelector: objc2::sel!(reactiveTextureUsage)]
            };
            let u: MTLTextureUsage = if has_new.as_bool() {
                unsafe { msg_send![&*obj, reactiveMaskTextureUsage] }
            } else if has_old.as_bool() {
                unsafe { msg_send![&*obj, reactiveTextureUsage] }
            } else {
                MTLTextureUsage::ShaderRead
            };
            Some(u)
        } else {
            None
        };
        let has_min: Bool = unsafe { msg_send![&*obj, respondsToSelector: objc2::sel!(inputContentMinScale)] };
        let has_max: Bool = unsafe { msg_send![&*obj, respondsToSelector: objc2::sel!(inputContentMaxScale)] };
        let min_scale: f32 = if has_min.as_bool() {
            unsafe { msg_send![&*obj, inputContentMinScale] }
        } else {
            rt.temporal_min_scale
        };
        let max_scale: f32 = if has_max.as_bool() {
            unsafe { msg_send![&*obj, inputContentMaxScale] }
        } else {
            rt.temporal_max_scale
        };
        let has_exposure_setter: Bool = unsafe {
            msg_send![&*obj, respondsToSelector: objc2::sel!(setExposureTexture:)]
        };
        let has_reactive_setter: Bool = unsafe {
            msg_send![&*obj, respondsToSelector: objc2::sel!(setReactiveMaskTexture:)]
        };
        let has_pre_exposure_setter: Bool = unsafe {
            msg_send![&*obj, respondsToSelector: objc2::sel!(setPreExposure:)]
        };
        let has_fence_setter: Bool = unsafe {
            msg_send![&*obj, respondsToSelector: objc2::sel!(setFence:)]
        };
        let has_content_offsets: bool = unsafe {
            let c: Bool = msg_send![&*obj, respondsToSelector: objc2::sel!(setColorContentOffsetX:)];
            let d: Bool = msg_send![&*obj, respondsToSelector: objc2::sel!(setDepthContentOffsetX:)];
            let m: Bool = msg_send![&*obj, respondsToSelector: objc2::sel!(setMotionContentOffsetX:)];
            let r: Bool = msg_send![&*obj, respondsToSelector: objc2::sel!(setReactiveMaskContentOffsetX:)];
            let o: Bool = msg_send![&*obj, respondsToSelector: objc2::sel!(setOutputOffsetX:)];
            c.as_bool() && d.as_bool() && m.as_bool() && r.as_bool() && o.as_bool()
        };
        log::debug!(
            target: "d3d",
            "metalfx: created temporal scaler {}x{} (color={:?}, depth={:?}, motion={:?}, reactive={:?}) -> {}x{} ({:?}) usages=(c={:?}, d={:?}, m={:?}, o={:?}, r={:?}) drs={} offsets={} scale=[{:.2},{:.2}]",
            key.input_w,
            key.input_h,
            color_fmt,
            depth_fmt,
            motion_fmt,
            reactive_fmt,
            key.output_w,
            key.output_h,
            output_fmt,
            color_usage,
            depth_usage,
            motion_usage,
            output_usage,
            reactive_usage,
            key.dynamic_resolution,
            has_content_offsets,
            min_scale,
            max_scale,
        );
        Some(Arc::new(Mutex::new(TemporalScaler {
            companion,
            obj,
            input_w: key.input_w,
            input_h: key.input_h,
            output_w: key.output_w,
            output_h: key.output_h,
            color_usage,
            depth_usage,
            motion_usage,
            output_usage,
            reactive_usage,
            auto_exposure: key.auto_exposure,
            dynamic_resolution: key.dynamic_resolution,
            min_scale,
            max_scale,
            has_exposure_setter: has_exposure_setter.as_bool(),
            has_reactive_setter: has_reactive_setter.as_bool(),
            has_pre_exposure_setter: has_pre_exposure_setter.as_bool(),
            has_fence_setter: has_fence_setter.as_bool(),
            has_content_offsets,
        })))
    });

    let mut cache = rt.temporal_scalers.lock().unwrap();
    cache.entry((key, companion)).or_insert(created).clone()
}

macro_rules! opt_texture_usage {
    ($obj:expr, $enabled:expr, $sel:ident) => {{
        let enabled: bool = $enabled;
        if enabled {
            let has: Bool = {
                let b: Bool = msg_send![$obj, respondsToSelector: objc2::sel!($sel)];
                b
            };
            if has.as_bool() {
                let u: MTLTextureUsage = msg_send![$obj, $sel];
                Some(u)
            } else {
                Some(MTLTextureUsage::ShaderRead)
            }
        } else {
            None
        }
    }};
}

fn responds_to(obj: &AnyObject, sel: objc2::runtime::Sel) -> bool {
    unsafe {
        let b: Bool = msg_send![obj, respondsToSelector: sel];
        b.as_bool()
    }
}

/// Fetch or create a cached `MTL4FXTemporalDenoisedScaler` for `key`.
/// Unsupported format/dimension combinations are logged and negative-cached so
/// callers fall back cleanly to standard temporal upscaling.
pub fn get_or_create_denoised_scaler(
    key: DenoisedScalerKey,
) -> Option<Arc<Mutex<DenoisedScaler>>> {
    if key.input_w == 0 || key.input_h == 0 || key.output_w == 0 || key.output_h == 0 {
        return None;
    }
    let rt = runtime()?;
    let desc_cls = rt.denoised_desc_cls?;
    if let Some(cached) = rt.denoised_scalers.lock().unwrap().get(&key) {
        return cached.clone();
    }
    let d = super::device()?;
    let created: Option<Arc<Mutex<DenoisedScaler>>> = objc2::rc::autoreleasepool(|_| {
        let desc: Retained<AnyObject> = unsafe { msg_send![desc_cls, new] };
        let has_m4_ctor: Bool = unsafe {
            msg_send![&*desc, respondsToSelector: objc2::sel!(newTemporalDenoisedScalerWithDevice:compiler:)]
        };
        if !has_m4_ctor.as_bool() {
            log::warn!(target: "d3d", "metalfx: MTLFXTemporalDenoisedScalerDescriptor lacks newTemporalDenoisedScalerWithDevice:compiler:");
            return None;
        }
        unsafe {
            let _: () = msg_send![&*desc, setInputWidth: key.input_w as usize];
            let _: () = msg_send![&*desc, setInputHeight: key.input_h as usize];
            let _: () = msg_send![&*desc, setOutputWidth: key.output_w as usize];
            let _: () = msg_send![&*desc, setOutputHeight: key.output_h as usize];
            let _: () = msg_send![&*desc, setColorTextureFormat: MTLPixelFormat(key.color_fmt)];
            let _: () = msg_send![&*desc, setDepthTextureFormat: MTLPixelFormat(key.depth_fmt)];
            let _: () = msg_send![&*desc, setMotionTextureFormat: MTLPixelFormat(key.motion_fmt)];
            let _: () = msg_send![&*desc, setOutputTextureFormat: MTLPixelFormat(key.output_fmt)];
            if let Some(f) = key.diffuse_albedo_fmt {
                let _: () = msg_send![&*desc, setDiffuseAlbedoTextureFormat: MTLPixelFormat(f)];
            }
            if let Some(f) = key.specular_albedo_fmt {
                let _: () = msg_send![&*desc, setSpecularAlbedoTextureFormat: MTLPixelFormat(f)];
            }
            if let Some(f) = key.normal_fmt {
                let _: () = msg_send![&*desc, setNormalTextureFormat: MTLPixelFormat(f)];
            }
            if let Some(f) = key.roughness_fmt {
                let _: () = msg_send![&*desc, setRoughnessTextureFormat: MTLPixelFormat(f)];
            }
            if let Some(f) = key.specular_hit_distance_fmt {
                let has_en: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setSpecularHitDistanceTextureEnabled:)];
                if has_en.as_bool() {
                    let _: () = msg_send![&*desc, setSpecularHitDistanceTextureEnabled: Bool::YES];
                }
                let _: () = msg_send![&*desc, setSpecularHitDistanceTextureFormat: MTLPixelFormat(f)];
            }
            if let Some(f) = key.denoise_strength_mask_fmt {
                let has_en: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setDenoiseStrengthMaskTextureEnabled:)];
                if has_en.as_bool() {
                    let _: () = msg_send![&*desc, setDenoiseStrengthMaskTextureEnabled: Bool::YES];
                }
                let _: () = msg_send![&*desc, setDenoiseStrengthMaskTextureFormat: MTLPixelFormat(f)];
            }
            if let Some(f) = key.transparency_overlay_fmt {
                let has_en: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setTransparencyOverlayTextureEnabled:)];
                if has_en.as_bool() {
                    let _: () = msg_send![&*desc, setTransparencyOverlayTextureEnabled: Bool::YES];
                }
                let _: () = msg_send![&*desc, setTransparencyOverlayTextureFormat: MTLPixelFormat(f)];
            }
            if let Some(f) = key.reactive_fmt {
                let _: () = msg_send![&*desc, setReactiveMaskTextureEnabled: Bool::YES];
                let _: () = msg_send![&*desc, setReactiveMaskTextureFormat: MTLPixelFormat(f)];
            }
            let has_auto: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setAutoExposureEnabled:)];
            if has_auto.as_bool() {
                let _: () = msg_send![&*desc, setAutoExposureEnabled: Bool::new(key.auto_exposure)];
            }
            let has_sync: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setRequiresSynchronousInitialization:)];
            if has_sync.as_bool() {
                let _: () = msg_send![&*desc, setRequiresSynchronousInitialization: Bool::YES];
            }
        }
        let compiler = rt.compiler()?;
        let obj: Option<Retained<AnyObject>> = unsafe {
            msg_send![&*desc, newTemporalDenoisedScalerWithDevice: &*d.dev, compiler: &*compiler]
        };
        let Some(obj) = obj else {
            log::warn!(
                target: "d3d",
                "metalfx: MTL4FXTemporalDenoisedScaler unsupported for {}x{} (color={:?}, depth={:?}, motion={:?}, reactive={:?}, albedo={:?}/{:?}, normal={:?}, roughness={:?}) -> {}x{} ({:?}); falling back",
                key.input_w,
                key.input_h,
                MTLPixelFormat(key.color_fmt),
                MTLPixelFormat(key.depth_fmt),
                MTLPixelFormat(key.motion_fmt),
                key.reactive_fmt.map(MTLPixelFormat),
                key.diffuse_albedo_fmt.map(MTLPixelFormat),
                key.specular_albedo_fmt.map(MTLPixelFormat),
                key.normal_fmt.map(MTLPixelFormat),
                key.roughness_fmt.map(MTLPixelFormat),
                key.output_w,
                key.output_h,
                MTLPixelFormat(key.output_fmt),
            );
            return None;
        };
        unsafe {
            let color_usage: MTLTextureUsage = msg_send![&*obj, colorTextureUsage];
            let depth_usage: MTLTextureUsage = msg_send![&*obj, depthTextureUsage];
            let motion_usage: MTLTextureUsage = msg_send![&*obj, motionTextureUsage];
            let output_usage: MTLTextureUsage = msg_send![&*obj, outputTextureUsage];
            let reactive_usage = if key.reactive_fmt.is_some() {
                let u: MTLTextureUsage = if responds_to(&obj, objc2::sel!(reactiveMaskTextureUsage)) {
                    msg_send![&*obj, reactiveMaskTextureUsage]
                } else if responds_to(&obj, objc2::sel!(reactiveTextureUsage)) {
                    msg_send![&*obj, reactiveTextureUsage]
                } else {
                    MTLTextureUsage::ShaderRead
                };
                Some(u)
            } else {
                None
            };
            let diffuse_albedo_usage = opt_texture_usage!(
                &*obj,
                key.diffuse_albedo_fmt.is_some(),
                diffuseAlbedoTextureUsage
            );
            let specular_albedo_usage = opt_texture_usage!(
                &*obj,
                key.specular_albedo_fmt.is_some(),
                specularAlbedoTextureUsage
            );
            let normal_usage = opt_texture_usage!(&*obj, key.normal_fmt.is_some(), normalTextureUsage);
            let roughness_usage =
                opt_texture_usage!(&*obj, key.roughness_fmt.is_some(), roughnessTextureUsage);
            let specular_hit_distance_usage = opt_texture_usage!(
                &*obj,
                key.specular_hit_distance_fmt.is_some(),
                specularHitDistanceTextureUsage
            );
            let denoise_strength_mask_usage = opt_texture_usage!(
                &*obj,
                key.denoise_strength_mask_fmt.is_some(),
                denoiseStrengthMaskTextureUsage
            );
            let transparency_overlay_usage = opt_texture_usage!(
                &*obj,
                key.transparency_overlay_fmt.is_some(),
                transparencyOverlayTextureUsage
            );
            let has_exposure_setter = responds_to(&obj, objc2::sel!(setExposureTexture:));
            let has_pre_exposure_setter = responds_to(&obj, objc2::sel!(setPreExposure:));
            let has_world_to_view_setter = responds_to(&obj, objc2::sel!(setWorldToViewMatrix:));
            let has_view_to_clip_setter = responds_to(&obj, objc2::sel!(setViewToClipMatrix:));
            let has_fence_setter = responds_to(&obj, objc2::sel!(setFence:));
            log::debug!(
                target: "d3d",
                "metalfx: created temporal-denoised scaler {}x{} -> {}x{} (color={:?}, depth={:?}, motion={:?}, out={:?}, reactive={:?}, auto_exp={}) usages=(c={:?}, d={:?}, m={:?}, o={:?}, albedo={:?}/{:?}, normal={:?}, roughness={:?})",
                key.input_w,
                key.input_h,
                key.output_w,
                key.output_h,
                MTLPixelFormat(key.color_fmt),
                MTLPixelFormat(key.depth_fmt),
                MTLPixelFormat(key.motion_fmt),
                MTLPixelFormat(key.output_fmt),
                key.reactive_fmt.map(MTLPixelFormat),
                key.auto_exposure,
                color_usage,
                depth_usage,
                motion_usage,
                output_usage,
                diffuse_albedo_usage,
                specular_albedo_usage,
                normal_usage,
                roughness_usage,
            );
            Some(Arc::new(Mutex::new(DenoisedScaler {
                obj,
                input_w: key.input_w,
                input_h: key.input_h,
                output_w: key.output_w,
                output_h: key.output_h,
                color_usage,
                depth_usage,
                motion_usage,
                output_usage,
                reactive_usage,
                diffuse_albedo_usage,
                specular_albedo_usage,
                normal_usage,
                roughness_usage,
                specular_hit_distance_usage,
                denoise_strength_mask_usage,
                transparency_overlay_usage,
                auto_exposure: key.auto_exposure,
                has_exposure_setter,
                has_pre_exposure_setter,
                has_world_to_view_setter,
                has_view_to_clip_setter,
                has_fence_setter,
            })))
        }
    });
    let mut cache = rt.denoised_scalers.lock().unwrap();
    cache.entry(key).or_insert(created).clone()
}

/// Fetch or create a cached `MTL4FXFrameInterpolator` for `key`.
pub fn get_or_create_frame_interpolator(
    key: FrameInterpolatorKey,
) -> Option<Arc<Mutex<FrameInterpolator>>> {
    if key.input_w == 0 || key.input_h == 0 || key.output_w == 0 || key.output_h == 0 {
        return None;
    }
    let rt = runtime()?;
    let desc_cls = rt.frame_interp_desc_cls?;
    if let Some(cached) = rt.frame_interpolators.lock().unwrap().get(&key) {
        return cached.clone();
    }
    let d = super::device()?;
    let created: Option<Arc<Mutex<FrameInterpolator>>> = objc2::rc::autoreleasepool(|_| {
        let desc: Retained<AnyObject> = unsafe { msg_send![desc_cls, new] };
        let has_m4_ctor: Bool = unsafe {
            msg_send![&*desc, respondsToSelector: objc2::sel!(newFrameInterpolatorWithDevice:compiler:)]
        };
        if !has_m4_ctor.as_bool() {
            log::warn!(target: "d3d", "metalfx: MTLFXFrameInterpolatorDescriptor lacks newFrameInterpolatorWithDevice:compiler:");
            return None;
        }
        unsafe {
            let _: () = msg_send![&*desc, setInputWidth: key.input_w as usize];
            let _: () = msg_send![&*desc, setInputHeight: key.input_h as usize];
            let _: () = msg_send![&*desc, setOutputWidth: key.output_w as usize];
            let _: () = msg_send![&*desc, setOutputHeight: key.output_h as usize];
            let _: () = msg_send![&*desc, setColorTextureFormat: MTLPixelFormat(key.color_fmt)];
            let _: () = msg_send![&*desc, setDepthTextureFormat: MTLPixelFormat(key.depth_fmt)];
            let _: () = msg_send![&*desc, setMotionTextureFormat: MTLPixelFormat(key.motion_fmt)];
            let _: () = msg_send![&*desc, setOutputTextureFormat: MTLPixelFormat(key.output_fmt)];
            if let Some(f) = key.ui_fmt {
                let has_ui: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setUITextureFormat:)];
                if has_ui.as_bool() {
                    let _: () = msg_send![&*desc, setUITextureFormat: MTLPixelFormat(f)];
                }
            }
            if key.distortion {
                let has_dist: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setDistortionTextureEnabled:)];
                if has_dist.as_bool() {
                    let _: () = msg_send![&*desc, setDistortionTextureEnabled: Bool::YES];
                }
            }
            if key.internal_history {
                let has_prev: Bool = msg_send![&*desc, respondsToSelector: objc2::sel!(setRequiresPrevColorTexture:)];
                if has_prev.as_bool() {
                    let _: () = msg_send![&*desc, setRequiresPrevColorTexture: Bool::NO];
                }
            }
        }
        let compiler = rt.compiler()?;
        let obj: Option<Retained<AnyObject>> = unsafe {
            msg_send![&*desc, newFrameInterpolatorWithDevice: &*d.dev, compiler: &*compiler]
        };
        let Some(obj) = obj else {
            log::warn!(
                target: "d3d",
                "metalfx: MTL4FXFrameInterpolator unsupported for in={}x{} color={:?} depth={:?} motion={:?} -> out={}x{} ({:?}) ui={:?}",
                key.input_w,
                key.input_h,
                MTLPixelFormat(key.color_fmt),
                MTLPixelFormat(key.depth_fmt),
                MTLPixelFormat(key.motion_fmt),
                key.output_w,
                key.output_h,
                MTLPixelFormat(key.output_fmt),
                key.ui_fmt.map(MTLPixelFormat),
            );
            return None;
        };
        unsafe {
            let color_usage: MTLTextureUsage = msg_send![&*obj, colorTextureUsage];
            let depth_usage: MTLTextureUsage = msg_send![&*obj, depthTextureUsage];
            let motion_usage: MTLTextureUsage = msg_send![&*obj, motionTextureUsage];
            let output_usage: MTLTextureUsage = msg_send![&*obj, outputTextureUsage];
            let ui_usage = opt_texture_usage!(&*obj, key.ui_fmt.is_some(), uiTextureUsage);
            let distortion_usage = if key.distortion
                && responds_to(&obj, objc2::sel!(setDistortionTexture:))
            {
                Some(MTLTextureUsage::ShaderRead)
            } else {
                None
            };
            log::debug!(
                target: "d3d",
                "metalfx: created frame interpolator in={}x{} -> out={}x{} (color={:?}, depth={:?}, motion={:?}, out={:?}, ui={:?}, internal_history={}) usages=(c={:?}, d={:?}, m={:?}, o={:?}, ui={:?})",
                key.input_w,
                key.input_h,
                key.output_w,
                key.output_h,
                MTLPixelFormat(key.color_fmt),
                MTLPixelFormat(key.depth_fmt),
                MTLPixelFormat(key.motion_fmt),
                MTLPixelFormat(key.output_fmt),
                key.ui_fmt.map(MTLPixelFormat),
                key.internal_history,
                color_usage,
                depth_usage,
                motion_usage,
                output_usage,
                ui_usage,
            );
            let has_fence_setter = responds_to(&obj, objc2::sel!(setFence:));
            let has_content_size = responds_to(&obj, objc2::sel!(setContentWidth:));
            let has_ui_composited = responds_to(&obj, objc2::sel!(setIsUITextureComposited:));
            let has_distortion_setter = responds_to(&obj, objc2::sel!(setDistortionTexture:));
            Some(Arc::new(Mutex::new(FrameInterpolator {
                obj,
                input_w: key.input_w,
                input_h: key.input_h,
                output_w: key.output_w,
                output_h: key.output_h,
                color_usage,
                depth_usage,
                motion_usage,
                output_usage,
                ui_usage,
                distortion_usage,
                internal_history: key.internal_history,
                has_fence_setter,
                has_content_size,
                has_ui_composited,
                has_distortion_setter,
            })))
        }
    });
    let mut cache = rt.frame_interpolators.lock().unwrap();
    cache.entry(key).or_insert(created).clone()
}

/// True when `MTLFXFrameInterpolatorDescriptor` supports `requiresPrevColorTexture = NO`
/// (macOS 27+), letting MetalFX manage previous-frame color history internally.
pub fn frame_interpolator_supports_internal_history() -> bool {
    static HAS_INTERNAL_HISTORY: OnceLock<bool> = OnceLock::new();
    *HAS_INTERNAL_HISTORY.get_or_init(|| {
        let Some(rt) = runtime() else {
            return false;
        };
        let Some(cls) = rt.frame_interp_desc_cls else {
            return false;
        };
        let desc: Retained<AnyObject> = unsafe { msg_send![cls, new] };
        responds_to(&desc, objc2::sel!(setRequiresPrevColorTexture:))
    })
}

/// Remove all cached denoised temporal scalers belonging to `context_id`.
pub fn evict_denoised_scaler_context(context_id: u64) {
    let Some(rt) = runtime() else {
        return;
    };
    rt.denoised_scalers
        .lock()
        .unwrap()
        .retain(|k, _| k.context_id != context_id);
}

/// Remove all cached frame interpolators belonging to `context_id`.
pub fn evict_frame_interpolator_context(context_id: u64) {
    let Some(rt) = runtime() else {
        return;
    };
    rt.frame_interpolators
        .lock()
        .unwrap()
        .retain(|k, _| k.context_id != context_id);
}

/// Cached private `RenderTarget` output texture for UAV-only D3D12 upscale targets
/// that lack `MTLTextureUsage::RenderTarget` (e.g. FSR2 / DLSS / XeSS compute UAV outputs).
pub fn scratch_output_texture(w: u32, h: u32, fmt: MTLPixelFormat) -> Option<Retained<MtlTexture>> {
    scratch_output_texture_with_usage(w, h, fmt, MTLTextureUsage::RenderTarget)
}

/// Cached private output texture satisfying `required_usage | ShaderRead` for targets
/// that lack `RenderTarget`, `ShaderWrite`, or `Private` storage (e.g. UAV-only or
/// RTV-only targets used with `MTL4FXSpatialScaler` / `MTL4FXTemporalScaler`).
pub fn scratch_output_texture_with_usage(
    w: u32,
    h: u32,
    fmt: MTLPixelFormat,
    required_usage: MTLTextureUsage,
) -> Option<Retained<MtlTexture>> {
    scratch_texture_slot(0, w, h, fmt, required_usage)
}

/// Allocate or retrieve a cached private MetalFX scratch texture in a dedicated
/// slot (`slot = 0` output, `1` color, `2` depth, `3` motion, `4` reactive) so
/// simultaneously active subrect staging textures never alias even when their
/// dimensions and pixel formats match.
pub fn scratch_texture_slot(
    slot: u8,
    w: u32,
    h: u32,
    fmt: MTLPixelFormat,
    required_usage: MTLTextureUsage,
) -> Option<Retained<MtlTexture>> {
    if w == 0 || h == 0 {
        return None;
    }
    let rt = runtime()?;
    let usage = MTLTextureUsage::ShaderRead | required_usage;
    let key = (w, h, fmt.0, usage.0, slot);
    {
        let cache = rt.scratch.lock().unwrap();
        if let Some(t) = cache.get(&key) {
            return Some(t.0.clone());
        }
    }
    let d = super::device()?;
    let td = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            fmt,
            w as usize,
            h as usize,
            false,
        )
    };
    td.setStorageMode(MTLStorageMode::Private);
    td.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
    td.setUsage(usage);
    let tex = d.dev.newTextureWithDescriptor(&td)?;
    tex.setLabel(Some(&objc2_foundation::NSString::from_str("port metalfx scratch")));
    d.add_resident(ProtocolObject::from_ref(&*tex));
    let mut cache = rt.scratch.lock().unwrap();
    if cache.len() >= MAX_SCRATCH_CACHE {
        if let Some(evict_key) = cache.keys().next().copied() {
            if let Some(old) = cache.remove(&evict_key) {
                struct DeferredScratchTex(SendTex);
                impl Drop for DeferredScratchTex {
                    fn drop(&mut self) {
                        if let Some(d) = super::device() {
                            d.remove_resident(ProtocolObject::from_ref(&*self.0.0));
                        }
                    }
                }
                super::queue::defer_release_all(DeferredScratchTex(old));
            }
        }
    }
    cache.insert(key, SendTex(tex.clone()));
    Some(tex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::PlacedFootprint;
    use crate::metal::cmdlist::{CommandAllocator, CommandList, CopyLoc, TargetView};
    use crate::metal::queue::{ListType, Queue};
    use crate::metal::resource::Resource;
    use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};

    const RGBA8_UNORM: u32 = 28;
    const RGBA16_FLOAT: u32 = 10;
    const RG16_FLOAT: u32 = 34;
    const D32_FLOAT: u32 = 40;
    const R32_UINT: u32 = 42;
    const R16_FLOAT: u32 = 54;
    const R8_UNORM: u32 = 61;

    fn make_tex(w: u32, h: u32, fmt: u32, flags: u32, label: &str) -> Resource {
        let desc = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: w as u64,
            Height: h,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: fmt,
            SampleCount: 1,
            Flags: flags,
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
        Resource::new_committed_default(&desc, &hp, "metalfx readback").unwrap()
    }

    fn f16_to_f32(h: u16) -> f32 {
        let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
        let e = ((h >> 10) & 0x1f) as i32;
        let m = (h & 0x3ff) as f32;
        s * match e {
            0 => m * 2f32.powi(-24),
            31 => {
                if m == 0.0 {
                    f32::INFINITY
                } else {
                    f32::NAN
                }
            }
            _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
        }
    }

    #[test]
    fn format_selection_rejects_non_color_formats_safely() {
        assert_eq!(color_processing_mode(MTLPixelFormat::RGBA8Unorm), Some(ColorProcessingMode::Perceptual));
        assert_eq!(color_processing_mode(MTLPixelFormat::RGBA8Unorm_sRGB), Some(ColorProcessingMode::Perceptual));
        assert_eq!(color_processing_mode(MTLPixelFormat::BGRA8Unorm), Some(ColorProcessingMode::Perceptual));
        assert_eq!(color_processing_mode(MTLPixelFormat::RGBA16Float), Some(ColorProcessingMode::Linear));
        assert_eq!(color_processing_mode(MTLPixelFormat::RG11B10Float), Some(ColorProcessingMode::Linear));
        assert_eq!(select_color_processing_mode(MTLPixelFormat::RG11B10Float, MTLPixelFormat::RG11B10Float), Some(ColorProcessingMode::Linear));
        assert_eq!(select_color_processing_mode(MTLPixelFormat::RGBA16Float, MTLPixelFormat::RGBA16Float), Some(ColorProcessingMode::Linear));
        assert_eq!(color_processing_mode(MTLPixelFormat::R32Uint), None);
        assert_eq!(color_processing_mode(MTLPixelFormat::RGBA16Sint), None);
        assert_eq!(color_processing_mode(MTLPixelFormat::Depth32Float), None);
        assert_eq!(color_processing_mode(MTLPixelFormat::Depth32Float_Stencil8), None);
        assert!(get_or_create_scaler(64, 64, MTLPixelFormat::Depth32Float, 128, 128, MTLPixelFormat::Depth32Float).is_none());
        assert!(get_or_create_scaler(64, 64, MTLPixelFormat::R32Uint, 128, 128, MTLPixelFormat::R32Uint).is_none());
    }

    #[test]
    fn metalfx_spatial_hdr_preexposed_gradient_and_1to1_lossless_copy_on_gpu() {
        if super::super::device().is_none() || !is_enabled() {
            return;
        }
        // Verify pre-exposed HDR float values (e.g. 50..2000 in RGBA16Float) survive 1.5x spatial
        // upscaling without MetalFX Hdr-mode reversible-Reinhard plateau quantization or 484-clamp,
        // and verify 1:1 native-resolution upscale_resource performs a bit-exact copy without
        // invoking MTL4FXSpatialScaler.
        let q = Queue::new(ListType::Direct, "metalfx hdr/1to1 test").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();

        let src = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "mfx hdr1000 src");
        let dst_up = make_tex(96, 96, RGBA16_FLOAT, resource_flags::ALLOW_UNORDERED_ACCESS, "mfx hdr1000 up");
        let dst_1to1 = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_UNORDERED_ACCESS, "mfx hdr1000 1to1");
        let rb_up = make_readback(1024 * 96);
        let rb_1to1 = make_readback(512 * 64);

        let rtv = TargetView::rtv(&src, None).unwrap();
        let c0 = encode_count();
        l.begin(&alloc).unwrap();
        unsafe {
            // Left half = 50.0, right half = 1200.0 (above the ~484 clamp of MetalFX Hdr mode).
            l.clear_rtv(
                &rtv,
                [15.0, 50.0, 55.0, 1.0],
                &[crate::types::Rect { left: 0, top: 0, right: 32, bottom: 64 }],
            )
            .unwrap();
            l.clear_rtv(
                &rtv,
                [300.0, 1200.0, 1320.0, 1.0],
                &[crate::types::Rect { left: 32, top: 0, right: 64, bottom: 64 }],
            )
            .unwrap();
        }
        // 1:1 native resolution must bypass MTL4FXSpatialScaler and copy losslessly.
        l.upscale_resource(&dst_1to1, &src, [64, 64], [64, 64]).unwrap();
        assert_eq!(encode_count(), c0, "1:1 upscale_resource must bypass MTL4FXSpatialScaler");
        // 1.5x upscale must invoke MTL4FXSpatialScaler in Linear mode and preserve >484 HDR highlights.
        l.upscale_resource(&dst_up, &src, [64, 64], [96, 96]).unwrap();
        assert_eq!(encode_count(), c0 + 1, "1.5x upscale_resource must encode through MTL4FXSpatialScaler");

        let fp_up = PlacedFootprint { offset: 0, format: RGBA16_FLOAT, width: 96, height: 96, depth: 1, row_pitch: 1024, _pad: 0 };
        let fp_1to1 = PlacedFootprint { offset: 0, format: RGBA16_FLOAT, width: 64, height: 64, depth: 1, row_pitch: 512, _pad: 0 };
        l.copy_texture_region(CopyLoc::Footprint(&rb_up, fp_up), [0, 0, 0], CopyLoc::Subresource(&dst_up, 0), None).unwrap();
        l.copy_texture_region(CopyLoc::Footprint(&rb_1to1, fp_1to1), [0, 0, 0], CopyLoc::Subresource(&dst_1to1, 0), None).unwrap();
        l.close().unwrap();

        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();

        // 1:1 copy must be exact on both halves.
        let p1 = unsafe { std::slice::from_raw_parts(rb_1to1.cpu_ptr().unwrap() as *const u16, 64 * 256) };
        let b_l1 = 32 * 256 + 16 * 4;
        let b_r1 = 32 * 256 + 48 * 4;
        assert!((f16_to_f32(p1[b_l1 + 1]) - 50.0).abs() < 1e-2, "1:1 left G={}", f16_to_f32(p1[b_l1 + 1]));
        assert!((f16_to_f32(p1[b_r1 + 1]) - 1200.0).abs() < 1e-1, "1:1 right G={}", f16_to_f32(p1[b_r1 + 1]));

        // 1.5x MetalFX Linear upscale must preserve both 50.0 and 1200.0 accurately (no 484 clamp!).
        let pu = unsafe { std::slice::from_raw_parts(rb_up.cpu_ptr().unwrap() as *const u16, 96 * 512) };
        let b_lu = 48 * 512 + 20 * 4;
        let b_ru = 48 * 512 + 76 * 4;
        let gl = f16_to_f32(pu[b_lu + 1]);
        let gr = f16_to_f32(pu[b_ru + 1]);
        assert!((gl - 50.0).abs() < 2.0, "1.5x left G={gl} expected ~50.0");
        assert!((gr - 1200.0).abs() < 40.0, "1.5x right G={gr} expected ~1200.0 (no HDR 484 clamp)");
    }

    #[test]
    fn metalfx_spatial_upscale_direct_rt_hdr_and_uav_only_on_gpu() {
        if super::super::device().is_none() {
            return;
        }
        assert!(is_available(), "MetalFX.framework must support Metal 4 spatial scaling on this Mac");
        if !is_enabled() {
            return;
        }

        // Verify scaler creation + caching returns the same Arc instance.
        let s1 = get_or_create_scaler(64, 64, MTLPixelFormat::RGBA8Unorm, 128, 128, MTLPixelFormat::RGBA8Unorm)
            .expect("RGBA8Unorm 64x64->128x128 MetalFX scaler");
        let s2 = get_or_create_scaler(64, 64, MTLPixelFormat::RGBA8Unorm, 128, 128, MTLPixelFormat::RGBA8Unorm)
            .expect("cached RGBA8Unorm MetalFX scaler");
        assert!(Arc::ptr_eq(&s1, &s2), "scaler cache must reuse identical key");
        assert_eq!(s1.lock().unwrap().mode, ColorProcessingMode::Perceptual);

        let q = Queue::new(ListType::Direct, "metalfx test queue").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();

        // 1) Direct zero-copy MetalFX path: RGBA8_UNORM RenderTarget (DRS 48x48 inside 64x64 -> 128x128).
        let src_ldr = make_tex(64, 64, RGBA8_UNORM, resource_flags::ALLOW_RENDER_TARGET, "mfx src ldr");
        let dst_ldr_rt = make_tex(128, 128, RGBA8_UNORM, resource_flags::ALLOW_RENDER_TARGET, "mfx dst ldr rt");
        // 2) Scratch-RT + blit MetalFX path: UAV-only dst (no ALLOW_RENDER_TARGET, like FSR2/DLSS/XeSS outputs).
        let dst_ldr_uav = make_tex(128, 128, RGBA8_UNORM, resource_flags::ALLOW_UNORDERED_ACCESS, "mfx dst ldr uav");
        // 3) HDR float path: RGBA16_FLOAT with HDR radiance > 1.0 (e.g. [2.0, 0.5, 0.25, 1.0]).
        let src_hdr = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "mfx src hdr");
        let dst_hdr_rt = make_tex(128, 128, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "mfx dst hdr rt");

        let rb_ldr_rt = make_readback(128 * 4 * 128);
        let rb_ldr_uav = make_readback(128 * 4 * 128);
        let rb_hdr_rt = make_readback(128 * 8 * 128);

        let rtv_ldr = TargetView::rtv(&src_ldr, None).unwrap();
        let rtv_hdr = TargetView::rtv(&src_hdr, None).unwrap();

        let count0 = encode_count();
        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_ldr, [0.25, 0.5, 1.0, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_hdr, [2.0, 0.5, 0.25, 1.0], &[]).unwrap();
        }
        l.upscale_resource(&dst_ldr_rt, &src_ldr, [48, 48], [128, 128]).unwrap();
        l.upscale_resource(&dst_ldr_uav, &src_ldr, [64, 64], [128, 128]).unwrap();
        l.upscale_resource(&dst_hdr_rt, &src_hdr, [64, 64], [128, 128]).unwrap();

        let fp_ldr = PlacedFootprint { offset: 0, format: RGBA8_UNORM, width: 128, height: 128, depth: 1, row_pitch: 512, _pad: 0 };
        let fp_hdr = PlacedFootprint { offset: 0, format: RGBA16_FLOAT, width: 128, height: 128, depth: 1, row_pitch: 1024, _pad: 0 };
        l.copy_texture_region(CopyLoc::Footprint(&rb_ldr_rt, fp_ldr), [0, 0, 0], CopyLoc::Subresource(&dst_ldr_rt, 0), None).unwrap();
        l.copy_texture_region(CopyLoc::Footprint(&rb_ldr_uav, fp_ldr), [0, 0, 0], CopyLoc::Subresource(&dst_ldr_uav, 0), None).unwrap();
        l.copy_texture_region(CopyLoc::Footprint(&rb_hdr_rt, fp_hdr), [0, 0, 0], CopyLoc::Subresource(&dst_hdr_rt, 0), None).unwrap();
        l.close().unwrap();

        assert_eq!(encode_count() - count0, 3, "all three upscales must encode through native MetalFX");

        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();

        // Check center pixel of RGBA8 direct RT upscale (expect ~[64, 128, 255, 255]).
        let px_rt = unsafe { std::slice::from_raw_parts(rb_ldr_rt.cpu_ptr().unwrap(), 128 * 512) };
        let mid_rt = &px_rt[(64 * 128 + 64) * 4..(64 * 128 + 64) * 4 + 4];
        assert!((mid_rt[0] as i32 - 64).abs() <= 2, "rt R={}", mid_rt[0]);
        assert!((mid_rt[1] as i32 - 128).abs() <= 2, "rt G={}", mid_rt[1]);
        assert!((mid_rt[2] as i32 - 255).abs() <= 2, "rt B={}", mid_rt[2]);
        assert_eq!(mid_rt[3], 255, "rt A");

        // Check center pixel of RGBA8 UAV-only scratch+blit upscale.
        let px_uav = unsafe { std::slice::from_raw_parts(rb_ldr_uav.cpu_ptr().unwrap(), 128 * 512) };
        let mid_uav = &px_uav[(64 * 128 + 64) * 4..(64 * 128 + 64) * 4 + 4];
        assert!((mid_uav[0] as i32 - 64).abs() <= 2, "uav R={}", mid_uav[0]);
        assert!((mid_uav[1] as i32 - 128).abs() <= 2, "uav G={}", mid_uav[1]);
        assert!((mid_uav[2] as i32 - 255).abs() <= 2, "uav B={}", mid_uav[2]);
        assert_eq!(mid_uav[3], 255, "uav A");

        // Check center pixel of RGBA16F HDR upscale (HDR R=2.0 must survive reversible tone mapping!).
        let px_hdr = unsafe { std::slice::from_raw_parts(rb_hdr_rt.cpu_ptr().unwrap() as *const u16, 128 * 512) };
        let base = (64 * 128 + 64) * 4;
        let hr = f16_to_f32(px_hdr[base]);
        let hg = f16_to_f32(px_hdr[base + 1]);
        let hb = f16_to_f32(px_hdr[base + 2]);
        let ha = f16_to_f32(px_hdr[base + 3]);
        assert!((hr - 2.0).abs() < 0.05, "hdr R={hr}");
        assert!((hg - 0.5).abs() < 0.05, "hdr G={hg}");
        assert!((hb - 0.25).abs() < 0.05, "hdr B={hb}");
        assert!((ha - 1.0).abs() < 0.05, "hdr A={ha}");
    }

    #[test]
    fn temporal_format_validation_and_cache_keys() {
        assert!(temporal_depth_format_supported(MTLPixelFormat::Depth32Float));
        assert!(temporal_depth_format_supported(MTLPixelFormat::Depth16Unorm));
        assert!(temporal_depth_format_supported(MTLPixelFormat::R32Float));
        assert!(!temporal_depth_format_supported(MTLPixelFormat::RGBA8Unorm));
        assert!(!temporal_depth_format_supported(MTLPixelFormat::R32Uint));

        assert!(temporal_motion_format_supported(MTLPixelFormat::RG16Float));
        assert!(temporal_motion_format_supported(MTLPixelFormat::RG32Float));
        assert!(temporal_motion_format_supported(MTLPixelFormat::RGBA16Float));
        assert!(!temporal_motion_format_supported(MTLPixelFormat::Depth32Float));
        assert!(!temporal_motion_format_supported(MTLPixelFormat::R32Uint));

        assert!(temporal_reactive_format_supported(MTLPixelFormat::R8Unorm));
        assert!(temporal_reactive_format_supported(MTLPixelFormat::R16Float));
        assert!(!temporal_reactive_format_supported(MTLPixelFormat::R32Uint));

        // Unsupported formats must fail cleanly and never panic.
        let bad_depth = TemporalScalerKey::new(
            64,
            64,
            128,
            128,
            MTLPixelFormat::RGBA16Float,
            MTLPixelFormat::R32Uint,
            MTLPixelFormat::RG16Float,
            MTLPixelFormat::RGBA16Float,
        );
        assert!(get_or_create_temporal_scaler(bad_depth).is_none());

        let bad_motion = TemporalScalerKey::new(
            64,
            64,
            128,
            128,
            MTLPixelFormat::RGBA16Float,
            MTLPixelFormat::Depth32Float,
            MTLPixelFormat::R32Uint,
            MTLPixelFormat::RGBA16Float,
        );
        assert!(get_or_create_temporal_scaler(bad_motion).is_none());

        if super::super::device().is_none() || !is_temporal_available() {
            return;
        }
        let k1 = TemporalScalerKey::new(
            64,
            64,
            128,
            128,
            MTLPixelFormat::RGBA16Float,
            MTLPixelFormat::Depth32Float,
            MTLPixelFormat::RG16Float,
            MTLPixelFormat::RGBA16Float,
        );
        let t1 = get_or_create_temporal_scaler(k1).expect("RGBA16F temporal scaler");
        let t2 = get_or_create_temporal_scaler(k1).expect("cached RGBA16F temporal scaler");
        assert!(Arc::ptr_eq(&t1, &t2), "temporal scaler cache must reuse identical key");

        let k_auto = k1.with_auto_exposure(true);
        let t_auto = get_or_create_temporal_scaler(k_auto).expect("auto-exposure temporal scaler");
        assert!(!Arc::ptr_eq(&t1, &t_auto), "auto_exposure must use a distinct cache entry");

        let k_reactive = k1.with_reactive_format(Some(MTLPixelFormat::R8Unorm));
        let t_reactive = get_or_create_temporal_scaler(k_reactive).expect("reactive-mask temporal scaler");
        assert!(!Arc::ptr_eq(&t1, &t_reactive), "reactive format must use a distinct cache entry");
        assert!(t_reactive.lock().unwrap().reactive_usage.is_some());
    }

    #[test]
    fn queued_temporal_passes_order_producers_consumers_and_reset() {
        if !super::super::temporal_queue::preferred() || !is_temporal_enabled() {
            return;
        }
        let q = Queue::new(ListType::Direct, "temporal order test").unwrap();
        let fence = crate::metal::fence::Fence::new(0).unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new_for_queue(ListType::Direct).unwrap();
        let color = make_tex(
            64,
            64,
            RGBA16_FLOAT,
            resource_flags::ALLOW_RENDER_TARGET,
            "color",
        );
        let depth = make_tex(
            64,
            64,
            D32_FLOAT,
            resource_flags::ALLOW_DEPTH_STENCIL,
            "depth",
        );
        let motion = make_tex(
            64,
            64,
            RG16_FLOAT,
            resource_flags::ALLOW_RENDER_TARGET,
            "motion",
        );
        let output = make_tex(
            128,
            128,
            RGBA16_FLOAT,
            resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_UNORDERED_ACCESS,
            "output",
        );
        let readbacks = [make_readback(128 * 128 * 8), make_readback(128 * 128 * 8)];
        let fp = PlacedFootprint {
            offset: 0,
            format: RGBA16_FLOAT,
            width: 128,
            height: 128,
            depth: 1,
            row_pitch: 1024,
            _pad: 0,
        };
        let mut params =
            TemporalUpscaleParams::new(&output, &color, &depth, &motion, [64, 64], [128, 128]);
        params.context_id = 0x544d5051;
        params.reset = true;
        params.auto_exposure = true;
        let colors = [[1.0, 0.25, 0.1, 1.0], [0.1, 0.25, 1.0, 1.0]];

        let before = temporal_encode_count();
        for ticket in 1..=2 {
            list.begin(&alloc).unwrap();
            unsafe {
                list.clear_dsv(
                    &TargetView::dsv(&depth, None).unwrap(),
                    true,
                    0.5,
                    false,
                    0,
                    &[],
                )
                .unwrap();
                list.clear_rtv(&TargetView::rtv(&motion, None).unwrap(), [0.0; 4], &[])
                    .unwrap();
            }
            for (rgb, rb) in colors.iter().zip(&readbacks) {
                unsafe {
                    list.clear_rtv(&TargetView::rtv(&color, None).unwrap(), *rgb, &[])
                        .unwrap();
                }
                assert_eq!(
                    list.upscale_temporal_with_backend(&params).unwrap(),
                    UpscaleBackend::TemporalMetalFx
                );
                list.copy_texture_region(
                    CopyLoc::Footprint(rb, fp),
                    [0; 3],
                    CopyLoc::Subresource(&output, 0),
                    None,
                )
                .unwrap();
            }
            list.close().unwrap();
            assert_eq!(
                temporal_encode_count(),
                before + 2 * (ticket - 1),
                "an unsubmitted recording cannot update temporal history"
            );
            for rb in &readbacks {
                unsafe { std::ptr::write_bytes(rb.cpu_ptr().unwrap(), 0, 128 * 128 * 8) };
            }
            q.execute_command_lists(&mut [&mut list]);
            q.signal(&fence, ticket);
            assert!(
                fence.wait_cpu(ticket, 5000),
                "timed out waiting for temporal output"
            );
            assert_eq!(temporal_encode_count(), before + 2 * ticket);
            for (rgb, rb) in colors.iter().zip(&readbacks) {
                let center =
                    unsafe { rb.cpu_ptr().unwrap().cast::<u16>().add((64 * 128 + 64) * 4) };
                for (channel, &expected) in rgb[..3].iter().enumerate() {
                    let actual = f16_to_f32(unsafe { *center.add(channel) });
                    assert!(
                        (actual - expected).abs() < 0.18,
                        "ticket {ticket}, channel {channel}: {actual} vs {expected}"
                    );
                }
            }
        }

        // Discard a closed recording, then submit the reused command buffer.
        list.begin(&alloc).unwrap();
        list.upscale_temporal(&params).unwrap();
        list.close().unwrap();
        list.begin(&alloc).unwrap();
        unsafe {
            list.clear_rtv(&TargetView::rtv(&color, None).unwrap(), colors[0], &[])
                .unwrap();
        }
        list.close().unwrap();
        q.execute_command_lists(&mut [&mut list]);
        q.signal(&fence, 3);
        assert!(fence.wait_cpu(3, 5000));
        assert_eq!(temporal_encode_count(), before + 4);
        // Release the recording while its producer is blocked on the GPU.
        // The queue owns the original pass and all inputs through submission.
        let gate = crate::metal::fence::Fence::new(0).unwrap();
        q.wait(&gate, 1);
        list.begin(&alloc).unwrap();
        unsafe {
            list.clear_rtv(&TargetView::rtv(&color, None).unwrap(), colors[1], &[])
                .unwrap();
        }
        list.upscale_temporal(&params).unwrap();
        list.copy_texture_region(
            CopyLoc::Footprint(&readbacks[0], fp),
            [0; 3],
            CopyLoc::Subresource(&output, 0),
            None,
        )
        .unwrap();
        list.close().unwrap();
        q.execute_command_lists(&mut [&mut list]);
        q.signal(&fence, 4);
        drop(list);
        assert!(!fence.wait_cpu(4, 0));
        gate.signal_cpu(1);
        assert!(fence.wait_cpu(4, 5000));
        let center = unsafe {
            readbacks[0]
                .cpu_ptr()
                .unwrap()
                .cast::<u16>()
                .add((64 * 128 + 64) * 4)
        };
        assert!(f16_to_f32(unsafe { *center.add(2) }) > 0.8);
        evict_temporal_scaler_context(params.context_id);
    }

    #[test]
    fn metalfx_temporal_upscale_multiframe_jitter_depth_motion_and_fallbacks_on_gpu() {
        check_temporal_sequence(CommandList::new);
    }

    #[test]
    fn queued_temporal_multiframe_jitter_depth_motion_and_fallbacks_on_gpu() {
        if super::super::temporal_queue::preferred() {
            check_temporal_sequence(CommandList::new_for_queue);
        }
    }

    fn check_temporal_sequence(new_list: fn(ListType) -> Option<CommandList>) {
        if super::super::device().is_none() {
            return;
        }
        assert!(
            is_temporal_available(),
            "MetalFX.framework must support Metal 4 temporal scaling on this Mac"
        );
        if !is_temporal_enabled() {
            // When PORT_METALFX=0, temporal upscale must fall back cleanly to BilinearCompute.
            let q = Queue::new(ListType::Direct, "metalfx optout queue").unwrap();
            let alloc = CommandAllocator::new(ListType::Direct).unwrap();
            let mut l = new_list(ListType::Direct).unwrap();
            let color = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "mfx optout c");
            let depth = make_tex(64, 64, D32_FLOAT, resource_flags::ALLOW_DEPTH_STENCIL, "mfx optout d");
            let motion = make_tex(64, 64, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "mfx optout m");
            let out = make_tex(128, 128, RGBA16_FLOAT, resource_flags::ALLOW_UNORDERED_ACCESS, "mfx optout o");
            let rtv = TargetView::rtv(&color, None).unwrap();
            l.begin(&alloc).unwrap();
            unsafe { l.clear_rtv(&rtv, [0.5, 0.25, 0.75, 1.0], &[]).unwrap(); }
            let params = TemporalUpscaleParams::new(&out, &color, &depth, &motion, [64, 64], [128, 128]);
            assert_eq!(l.upscale_temporal_with_backend(&params).unwrap(), UpscaleBackend::BilinearCompute);
            l.close().unwrap();
            q.execute_command_lists(&mut [&mut l]);
            q.wait_idle();
            return;
        }

        let limits = temporal_scale_limits().expect("temporal scale limits");
        eprintln!("metalfx temporal scale limits: min={} max={}", limits.0, limits.1);
        assert!(limits.0 > 0.0 && limits.1 >= limits.0);

        let q = Queue::new(ListType::Direct, "metalfx temporal test queue").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = new_list(ListType::Direct).unwrap();

        // Inputs: 64x64 color (RGBA16F), depth (D32F), motion (RG16F), reactive (R8Unorm), 1x1 exposure (R16F).
        let color = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "mfx t color");
        let depth = make_tex(64, 64, D32_FLOAT, resource_flags::ALLOW_DEPTH_STENCIL, "mfx t depth");
        let motion = make_tex(64, 64, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "mfx t motion");
        let reactive = make_tex(64, 64, R8_UNORM, resource_flags::ALLOW_RENDER_TARGET, "mfx t reactive");
        let exposure = make_tex(1, 1, R16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "mfx t exposure");
        let bad_motion = make_tex(64, 64, R32_UINT, resource_flags::ALLOW_RENDER_TARGET, "mfx t bad motion");

        // Outputs:
        // 1) Direct output with both RT + UAV usage (zero-copy direct MetalFX path).
        let out_direct = make_tex(
            128,
            128,
            RGBA16_FLOAT,
            resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_UNORDERED_ACCESS,
            "mfx t out direct",
        );
        // 2) UAV-only output (no RenderTarget usage -> exercises scratch+blit fallback when RT required).
        let out_uav_only = make_tex(
            128,
            128,
            RGBA16_FLOAT,
            resource_flags::ALLOW_UNORDERED_ACCESS,
            "mfx t out uav",
        );
        // 3) RT-only output (no ShaderWrite usage -> exercises scratch+blit fallback when ShaderWrite required).
        let out_rt_only = make_tex(
            128,
            128,
            RGBA16_FLOAT,
            resource_flags::ALLOW_RENDER_TARGET,
            "mfx t out rt",
        );

        let rb_direct = make_readback(128 * 8 * 128);
        let rb_uav = make_readback(128 * 8 * 128);
        let rb_rt = make_readback(128 * 8 * 128);

        let rtv_color = TargetView::rtv(&color, None).unwrap();
        let dsv_depth = TargetView::dsv(&depth, None).unwrap();
        let rtv_motion = TargetView::rtv(&motion, None).unwrap();
        let rtv_reactive = TargetView::rtv(&reactive, None).unwrap();
        let rtv_exposure = TargetView::rtv(&exposure, None).unwrap();

        let fp_hdr = PlacedFootprint {
            offset: 0,
            format: RGBA16_FLOAT,
            width: 128,
            height: 128,
            depth: 1,
            row_pitch: 1024,
            _pad: 0,
        };

        // 4-frame temporal sequence with a spatially varying 2-half HDR scene:
        // left half warm [1.6, 0.4, 0.2], right half cool [0.2, 0.6, 1.4].
        // Frame 0 resets history; frames 1..3 accumulate with subpixel jitter + depth + motion + reactive + exposure.
        let jitters: [[f32; 2]; 4] = [
            [0.0, 0.0],
            [-0.25, 0.1667],
            [0.25, -0.3333],
            [-0.125, -0.1667],
        ];
        let motions: [[f32; 4]; 4] = [
            [0.0, 0.0, 0.0, 0.0],
            [-0.5, 0.25, 0.0, 0.0],
            [0.25, -0.25, 0.0, 0.0],
            [-0.125, 0.125, 0.0, 0.0],
        ];
        let left_rgb = [1.6f32, 0.4, 0.2];
        let right_rgb = [0.2f32, 0.6, 1.4];

        let tcount0 = temporal_encode_count();
        for frame in 0..4usize {
            l.begin(&alloc).unwrap();
            unsafe {
                l.clear_rtv(
                    &rtv_color,
                    [left_rgb[0], left_rgb[1], left_rgb[2], 1.0],
                    &[crate::types::Rect { left: 0, top: 0, right: 32, bottom: 64 }],
                )
                .unwrap();
                l.clear_rtv(
                    &rtv_color,
                    [right_rgb[0], right_rgb[1], right_rgb[2], 1.0],
                    &[crate::types::Rect { left: 32, top: 0, right: 64, bottom: 64 }],
                )
                .unwrap();
                l.clear_dsv(&dsv_depth, true, 0.5, false, 0, &[]).unwrap();
                l.clear_rtv(&rtv_motion, motions[frame], &[]).unwrap();
                l.clear_rtv(&rtv_reactive, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
                l.clear_rtv(&rtv_exposure, [1.0, 0.0, 0.0, 0.0], &[]).unwrap();
            }

            let mut params = TemporalUpscaleParams::new(&out_direct, &color, &depth, &motion, [64, 64], [128, 128]);
            params.jitter_offset = jitters[frame];
            params.motion_vector_scale = [1.0, 1.0];
            params.reset = frame == 0;
            params.depth_reversed = true;
            params.pre_exposure = 1.0;
            params.exposure = Some(&exposure);
            params.reactive_mask = Some(&reactive);

            let backend = l.upscale_temporal_with_backend(&params).unwrap();
            assert_eq!(backend, UpscaleBackend::TemporalMetalFx, "frame {frame} must run on native MTL4FXTemporalScaler");

            l.copy_texture_region(
                CopyLoc::Footprint(&rb_direct, fp_hdr),
                [0, 0, 0],
                CopyLoc::Subresource(&out_direct, 0),
                None,
            )
            .unwrap();
            l.close().unwrap();

            q.execute_command_lists(&mut [&mut l]);
            q.wait_idle();

            let px = unsafe { std::slice::from_raw_parts(rb_direct.cpu_ptr().unwrap() as *const u16, 128 * 512) };
            for &((sx, sy), expected) in &[((24usize, 64usize), left_rgb), ((104usize, 64usize), right_rgb)] {
                let base = (sy * 128 + sx) * 4;
                let r = f16_to_f32(px[base]);
                let g = f16_to_f32(px[base + 1]);
                let b = f16_to_f32(px[base + 2]);
                assert!(r.is_finite() && g.is_finite() && b.is_finite(), "frame {frame} ({sx},{sy}) non-finite: ({r},{g},{b})");
                assert!(r + g + b > 0.5, "frame {frame} ({sx},{sy}) unexpectedly black: ({r},{g},{b})");
                assert!((r - expected[0]).abs() < 0.2, "frame {frame} ({sx},{sy}) R={r} expected {}", expected[0]);
                assert!((g - expected[1]).abs() < 0.2, "frame {frame} ({sx},{sy}) G={g} expected {}", expected[1]);
                assert!((b - expected[2]).abs() < 0.2, "frame {frame} ({sx},{sy}) B={b} expected {}", expected[2]);
            }
        }
        assert_eq!(temporal_encode_count() - tcount0, 4, "4 temporal frames must encode natively");

        // Verify DRS (48x48 active content inside 64x64 -> 128x128, scale 2.67x within [1, 3])
        // plus pre_exposure=2.0 and out-of-range DRS (16x16 -> 128x128, scale 8x) graceful fallback.
        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_color, [1.2, 0.8, 0.4, 1.0], &[]).unwrap();
            l.clear_dsv(&dsv_depth, true, 0.5, false, 0, &[]).unwrap();
            l.clear_rtv(&rtv_motion, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
        }
        let mut p_drs = TemporalUpscaleParams::new(&out_direct, &color, &depth, &motion, [48, 48], [128, 128]);
        p_drs.reset = true;
        p_drs.pre_exposure = 2.0;
        p_drs.auto_exposure = true;
        assert_eq!(l.upscale_temporal_with_backend(&p_drs).unwrap(), UpscaleBackend::TemporalMetalFx);
        l.copy_texture_region(CopyLoc::Footprint(&rb_direct, fp_hdr), [0, 0, 0], CopyLoc::Subresource(&out_direct, 0), None).unwrap();
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();
        let px_drs = unsafe { std::slice::from_raw_parts(rb_direct.cpu_ptr().unwrap() as *const u16, 128 * 512) };
        let b_drs = (64 * 128 + 64) * 4;
        let dr = f16_to_f32(px_drs[b_drs]);
        let dg = f16_to_f32(px_drs[b_drs + 1]);
        let db = f16_to_f32(px_drs[b_drs + 2]);
        assert!(dr.is_finite() && dg.is_finite() && db.is_finite(), "drs non-finite: ({dr},{dg},{db})");
        assert!((dr - 1.2).abs() < 0.25 && (dg - 0.8).abs() < 0.25 && (db - 0.4).abs() < 0.25, "drs rgb=({dr},{dg},{db})");

        l.begin(&alloc).unwrap();
        let mut p_oob = TemporalUpscaleParams::new(&out_direct, &color, &depth, &motion, [16, 16], [128, 128]);
        p_oob.reset = true;
        assert_eq!(
            l.upscale_temporal_with_backend(&p_oob).unwrap(),
            UpscaleBackend::SpatialMetalFx,
            "scale > max_scale must fall back cleanly without validation error"
        );
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();

        // Verify scratch fallback on UAV-only and RT-only output textures (auto_exposure=true).
        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_color, [0.8, 0.4, 0.2, 1.0], &[]).unwrap();
            l.clear_dsv(&dsv_depth, true, 0.5, false, 0, &[]).unwrap();
            l.clear_rtv(&rtv_motion, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
        }
        let mut p_uav = TemporalUpscaleParams::new(&out_uav_only, &color, &depth, &motion, [64, 64], [128, 128]);
        p_uav.reset = true;
        p_uav.auto_exposure = true;
        assert_eq!(l.upscale_temporal_with_backend(&p_uav).unwrap(), UpscaleBackend::TemporalMetalFx);

        let mut p_rt = TemporalUpscaleParams::new(&out_rt_only, &color, &depth, &motion, [64, 64], [128, 128]);
        p_rt.reset = true;
        p_rt.auto_exposure = true;
        assert_eq!(l.upscale_temporal_with_backend(&p_rt).unwrap(), UpscaleBackend::TemporalMetalFx);

        l.copy_texture_region(CopyLoc::Footprint(&rb_uav, fp_hdr), [0, 0, 0], CopyLoc::Subresource(&out_uav_only, 0), None).unwrap();
        l.copy_texture_region(CopyLoc::Footprint(&rb_rt, fp_hdr), [0, 0, 0], CopyLoc::Subresource(&out_rt_only, 0), None).unwrap();
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();

        for (label, rb) in [("uav-only", &rb_uav), ("rt-only", &rb_rt)] {
            let px = unsafe { std::slice::from_raw_parts(rb.cpu_ptr().unwrap() as *const u16, 128 * 512) };
            let base = (64 * 128 + 64) * 4;
            let r = f16_to_f32(px[base]);
            let g = f16_to_f32(px[base + 1]);
            let b = f16_to_f32(px[base + 2]);
            assert!((r - 0.8).abs() < 0.15, "{label} R={r}");
            assert!((g - 0.4).abs() < 0.15, "{label} G={g}");
            assert!((b - 0.2).abs() < 0.15, "{label} B={b}");
        }

        // Verify graceful fallback to spatial MetalFX when temporal motion format is unsupported.
        l.begin(&alloc).unwrap();
        let mut p_bad = TemporalUpscaleParams::new(&out_direct, &color, &depth, &bad_motion, [64, 64], [128, 128]);
        p_bad.reset = true;
        let fallback_backend = l.upscale_temporal_with_backend(&p_bad).unwrap();
        assert_eq!(fallback_backend, UpscaleBackend::SpatialMetalFx, "unsupported temporal format must fall back to spatial MetalFX");
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();
    }

    #[test]
    fn metalfx_temporal_conventions_d32s8_r32f_exp_and_hdr_on_gpu() {
        if super::super::device().is_none() || !is_temporal_enabled() {
            return;
        }
        assert!(temporal_depth_format_supported(MTLPixelFormat::Depth32Float_Stencil8));

        const D32_FLOAT_S8X24_UINT: u32 = 20;
        const R32_FLOAT: u32 = 41;

        let q = Queue::new(ListType::Direct, "mfx conv queue").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();

        let color = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "p color");
        let depth_s8 = make_tex(64, 64, D32_FLOAT_S8X24_UINT, resource_flags::ALLOW_DEPTH_STENCIL, "p depth s8");
        let motion = make_tex(64, 64, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "p motion");
        let motion_hr = make_tex(128, 128, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "p motion hr");
        let exp_r32f = make_tex(1, 1, R32_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "p exp r32f");
        let out_1to1 = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_UNORDERED_ACCESS, "p out 1to1");
        let out_2x = make_tex(128, 128, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_UNORDERED_ACCESS, "p out 2x");
        let rb_2x = make_readback(128 * 8 * 128);
        let rtv_c = TargetView::rtv(&color, None).unwrap();
        let dsv_d = TargetView::dsv(&depth_s8, None).unwrap();
        let rtv_m = TargetView::rtv(&motion, None).unwrap();
        let rtv_mhr = TargetView::rtv(&motion_hr, None).unwrap();
        let rtv_exp = TargetView::rtv(&exp_r32f, None).unwrap();
        let fp_2x = PlacedFootprint { offset: 0, format: RGBA16_FLOAT, width: 128, height: 128, depth: 1, row_pitch: 1024, _pad: 0 };

        // 1) Depth32Float_Stencil8 + 1:1 Native AA + R32Float 1x1 exposure conversion.
        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_c, [0.5, 0.5, 0.5, 1.0], &[]).unwrap();
            l.clear_dsv(&dsv_d, true, 0.5, true, 0, &[]).unwrap();
            l.clear_rtv(&rtv_m, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
            l.clear_rtv(&rtv_exp, [0.01, 0.0, 0.0, 0.0], &[]).unwrap();
        }
        let mut p1 = TemporalUpscaleParams::new(&out_1to1, &color, &depth_s8, &motion, [64, 64], [64, 64]);
        p1.reset = true;
        p1.exposure = Some(&exp_r32f);
        assert_eq!(l.upscale_temporal_with_backend(&p1).unwrap(), UpscaleBackend::TemporalMetalFx);
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();

        // 2) Jitter sign convention on both axes: positive jitterOffset samples at (p + jitter),
        // pulling the [32..64) white quadrant toward (0,0) and matching FSR3's convention identically.
        let mut sums = [(0.0f32, 0.0f32); 5];
        for (idx, &(jx, jy)) in [(0.0f32, 0.0f32), (0.5, 0.0), (-0.5, 0.0), (0.0, 0.5), (0.0, -0.5)].iter().enumerate() {
            l.begin(&alloc).unwrap();
            unsafe {
                l.clear_rtv(&rtv_c, [0.0, 0.0, 0.0, 1.0], &[]).unwrap();
                l.clear_rtv(
                    &rtv_c,
                    [1.0, 1.0, 1.0, 1.0],
                    &[crate::types::Rect { left: 32, top: 32, right: 64, bottom: 64 }],
                ).unwrap();
                l.clear_dsv(&dsv_d, true, 0.5, false, 0, &[]).unwrap();
                l.clear_rtv(&rtv_m, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
            }
            let mut p = TemporalUpscaleParams::new(&out_2x, &color, &depth_s8, &motion, [64, 64], [128, 128]);
            p.reset = true;
            p.jitter_offset = [jx, jy];
            assert_eq!(l.upscale_temporal_with_backend(&p).unwrap(), UpscaleBackend::TemporalMetalFx);
            assert!(
                l.metalfx_post_sync_clean(),
                "direct MTL4FXTemporalScaler pass must arm stage-scoped post-pass sync (or clean fallback)",
            );
            l.copy_texture_region(CopyLoc::Footprint(&rb_2x, fp_2x), [0, 0, 0], CopyLoc::Subresource(&out_2x, 0), None).unwrap();
            l.close().unwrap();
            q.execute_command_lists(&mut [&mut l]);
            q.wait_idle();
            let px = unsafe { std::slice::from_raw_parts(rb_2x.cpu_ptr().unwrap() as *const u16, 128 * 512) };
            let mut row_sum = 0.0f32;
            let mut col_sum = 0.0f32;
            for i in 0..128 {
                row_sum += f16_to_f32(px[(96 * 128 + i) * 4]);
                col_sum += f16_to_f32(px[(i * 128 + 96) * 4]);
            }
            sums[idx] = (row_sum, col_sum);
        }
        assert!(sums[1].0 > sums[0].0 + 0.5, "+0.5 X jitter must shift white edge left: {:?}", sums);
        assert!(sums[2].0 < sums[0].0 - 0.5, "-0.5 X jitter must shift white edge right: {:?}", sums);
        assert!(sums[3].1 > sums[0].1 + 0.5, "+0.5 Y jitter must shift white edge up: {:?}", sums);
        assert!(sums[4].1 < sums[0].1 - 0.5, "-0.5 Y jitter must shift white edge down: {:?}", sums);

        // 3) Pre-exposed HDR scene values (50..2400) survive accurately with R32Float exposure or auto_exposure.
        for &(use_auto, use_exp_tex) in &[(true, false), (false, true)] {
            l.begin(&alloc).unwrap();
            unsafe {
                l.clear_rtv(&rtv_c, [15.0, 50.0, 55.0, 1.0], &[crate::types::Rect { left: 0, top: 0, right: 32, bottom: 64 }]).unwrap();
                l.clear_rtv(&rtv_c, [300.0, 1200.0, 2400.0, 1.0], &[crate::types::Rect { left: 32, top: 0, right: 64, bottom: 64 }]).unwrap();
                l.clear_dsv(&dsv_d, true, 0.5, false, 0, &[]).unwrap();
                l.clear_rtv(&rtv_m, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
                l.clear_rtv(&rtv_exp, [0.01, 0.0, 0.0, 0.0], &[]).unwrap();
            }
            let mut p = TemporalUpscaleParams::new(&out_2x, &color, &depth_s8, &motion, [64, 64], [128, 128]);
            p.reset = true;
            p.auto_exposure = use_auto;
            if use_exp_tex {
                p.exposure = Some(&exp_r32f);
            }
            assert_eq!(l.upscale_temporal_with_backend(&p).unwrap(), UpscaleBackend::TemporalMetalFx);
            assert!(
                l.metalfx_post_sync_clean(),
                "direct MTL4FXTemporalScaler pass must arm stage-scoped post-pass sync (or clean fallback)",
            );
            l.copy_texture_region(CopyLoc::Footprint(&rb_2x, fp_2x), [0, 0, 0], CopyLoc::Subresource(&out_2x, 0), None).unwrap();
            l.close().unwrap();
            q.execute_command_lists(&mut [&mut l]);
            q.wait_idle();
            let px = unsafe { std::slice::from_raw_parts(rb_2x.cpu_ptr().unwrap() as *const u16, 128 * 512) };
            let bl = (64 * 128 + 24) * 4;
            let br = (64 * 128 + 104) * 4;
            assert!((f16_to_f32(px[bl + 1]) - 50.0).abs() < 2.0, "left G={}", f16_to_f32(px[bl + 1]));
            assert!((f16_to_f32(px[br + 1]) - 1200.0).abs() < 40.0, "right G={}", f16_to_f32(px[br + 1]));
            assert!((f16_to_f32(px[br + 2]) - 2400.0).abs() < 80.0, "right B={}", f16_to_f32(px[br + 2]));
        }

        // 4) Output-resolution + jittered motion vectors descriptor flags.
        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_c, [0.4, 0.6, 0.8, 1.0], &[]).unwrap();
            l.clear_dsv(&dsv_d, true, 0.5, false, 0, &[]).unwrap();
            l.clear_rtv(&rtv_mhr, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
        }
        let mut p_hr = TemporalUpscaleParams::new(&out_2x, &color, &depth_s8, &motion_hr, [64, 64], [128, 128]);
        p_hr.reset = true;
        p_hr.auto_exposure = true;
        p_hr.output_resolution_motion_vectors = true;
        p_hr.jittered_motion_vectors = true;
        let b_hr = l.upscale_temporal_with_backend(&p_hr).unwrap();
        assert!(matches!(b_hr, UpscaleBackend::TemporalMetalFx | UpscaleBackend::SpatialMetalFx));
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();
    }

    #[test]
    fn ffx_generate_reactive_mask_and_subrect_upscale_on_gpu() {
        if super::super::device().is_none() {
            return;
        }
        const R8_UNORM: u32 = 61;

        let q = Queue::new(ListType::Direct, "reactive subrect queue").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();

        // 1) FidelityFX autogen reactive mask compute shader verification.
        let opaque = make_tex(16, 16, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "opaque");
        let pre = make_tex(16, 16, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "pre");
        let reactive = make_tex(16, 16, R8_UNORM, resource_flags::ALLOW_UNORDERED_ACCESS, "reactive");
        let rb_react = make_readback(256 * 16);
        let fp_react = PlacedFootprint { offset: 0, format: R8_UNORM, width: 16, height: 16, depth: 1, row_pitch: 256, _pad: 0 };
        let rtv_o = TargetView::rtv(&opaque, None).unwrap();
        let rtv_p = TargetView::rtv(&pre, None).unwrap();

        // Left half: identical (0.2, 0.2, 0.2) -> delta = 0.0.
        // Right half: opaque=(0.2, 0.2, 0.2), pre=(0.8, 0.2, 0.2) -> delta=(0.6, 0.0, 0.0).
        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_o, [0.2, 0.2, 0.2, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_p, [0.2, 0.2, 0.2, 1.0], &[crate::types::Rect { left: 0, top: 0, right: 8, bottom: 16 }]).unwrap();
            l.clear_rtv(&rtv_p, [0.8, 0.2, 0.2, 1.0], &[crate::types::Rect { left: 8, top: 0, right: 16, bottom: 16 }]).unwrap();
        }
        // USE_COMPONENTS_MAX (8) | APPLY_THRESHOLD (4): scale=1.0, cutoff=0.3, binary=0.9
        l.generate_reactive_mask(&opaque, &pre, &reactive, [16, 16], 1.0, 0.3, 0.9, 8 | 4).unwrap();
        l.copy_texture_region(CopyLoc::Footprint(&rb_react, fp_react), [0, 0, 0], CopyLoc::Subresource(&reactive, 0), None).unwrap();
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();

        let bytes = unsafe { std::slice::from_raw_parts(rb_react.cpu_ptr().unwrap() as *const u8, 256 * 16) };
        let left_v = bytes[8 * 256 + 4] as f32 / 255.0;
        let right_v = bytes[8 * 256 + 12] as f32 / 255.0;
        assert!(left_v < 0.02, "identical pixels must produce 0.0 reactivity, got {left_v}");
        assert!((right_v - 0.9).abs() < 0.02, "above-threshold pixel must produce binary_value=0.9, got {right_v}");

        // 2) Temporal upscale with non-zero input & output subrect base offsets.
        let color = make_tex(128, 128, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "sub color");
        let depth = make_tex(128, 128, D32_FLOAT, resource_flags::ALLOW_DEPTH_STENCIL, "sub depth");
        let motion = make_tex(128, 128, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "sub motion");
        let out = make_tex(192, 192, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_UNORDERED_ACCESS, "sub out");
        let rb_out = make_readback(192 * 8 * 192);
        let fp_out = PlacedFootprint { offset: 0, format: RGBA16_FLOAT, width: 192, height: 192, depth: 1, row_pitch: 192 * 8, _pad: 0 };
        let rtv_c = TargetView::rtv(&color, None).unwrap();
        let dsv_d = TargetView::dsv(&depth, None).unwrap();
        let rtv_m = TargetView::rtv(&motion, None).unwrap();
        let rtv_out = TargetView::rtv(&out, None).unwrap();

        l.begin(&alloc).unwrap();
        unsafe {
            // Color texture: red outside [32..96, 32..96], green inside [32..96, 32..96].
            l.clear_rtv(&rtv_c, [0.9, 0.1, 0.1, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_c, [0.1, 0.8, 0.2, 1.0], &[crate::types::Rect { left: 32, top: 32, right: 96, bottom: 96 }]).unwrap();
            l.clear_dsv(&dsv_d, true, 0.5, false, 0, &[]).unwrap();
            l.clear_rtv(&rtv_m, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
            l.clear_rtv(&rtv_out, [0.05, 0.05, 0.05, 1.0], &[]).unwrap();
        }
        let mut p = TemporalUpscaleParams::new(&out, &color, &depth, &motion, [64, 64], [128, 128]);
        p.reset = true;
        p.color_origin = [32, 32];
        p.depth_origin = [32, 32];
        p.motion_origin = [32, 32];
        p.output_origin = [64, 64];
        l.upscale_temporal_with_backend(&p).unwrap();
        l.copy_texture_region(CopyLoc::Footprint(&rb_out, fp_out), [0, 0, 0], CopyLoc::Subresource(&out, 0), None).unwrap();
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();

        let px = unsafe { std::slice::from_raw_parts(rb_out.cpu_ptr().unwrap() as *const u16, 192 * 192 * 4) };
        let out_bg = (8 * 192 + 8) * 4;
        assert!((f16_to_f32(px[out_bg]) - 0.05).abs() < 0.03, "outside output subrect was overwritten");
        let out_mid = (128 * 192 + 128) * 4;
        let mr = f16_to_f32(px[out_mid]);
        let mg = f16_to_f32(px[out_mid + 1]);
        let mb = f16_to_f32(px[out_mid + 2]);
        assert!((mr - 0.1).abs() < 0.1 && (mg - 0.8).abs() < 0.1 && (mb - 0.2).abs() < 0.1,
            "subrect temporal upscale should sample green subrect (0.1, 0.8, 0.2), got ({mr}, {mg}, {mb})");

        // 3) Bilinear compute fallback (`w < 64` bypasses MetalFX spatial) must clamp
        //    samples to the source subrect so adjacent red pixels never bleed onto the border.
        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_out, [0.05, 0.05, 0.05, 1.0], &[]).unwrap();
        }
        l.upscale_resource_subrect(&out, &color, [16, 16], [32, 32], [32, 32], [16, 16]).unwrap();
        l.copy_texture_region(CopyLoc::Footprint(&rb_out, fp_out), [0, 0, 0], CopyLoc::Subresource(&out, 0), None).unwrap();
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();

        let px2 = unsafe { std::slice::from_raw_parts(rb_out.cpu_ptr().unwrap() as *const u16, 192 * 192 * 4) };
        // Exact top-left border pixel (16, 16) of the 32x32 output subrect must have zero red bleed
        // from source x=31/y=31 (which is red = 0.9).
        let border = (16 * 192 + 16) * 4;
        let br = f16_to_f32(px2[border]);
        let bg = f16_to_f32(px2[border + 1]);
        let bb = f16_to_f32(px2[border + 2]);
        assert!(
            (br - 0.1).abs() < 0.02 && (bg - 0.8).abs() < 0.02 && (bb - 0.2).abs() < 0.02,
            "bilinear subrect border leaked outside source subrect: got ({br}, {bg}, {bb})"
        );
    }

    #[test]
    fn metal41_temporal_offsets_zero_copy_subrect() {
        if super::super::device().is_none() {
            return;
        }
        let _lock = crate::metal::env_test_lock();
        let saved_master = std::env::var_os("PORT_METAL41");
        let saved_sub = std::env::var_os("PORT_METAL41_METALFX_OFFSETS");
        std::env::set_var("PORT_METAL41_METALFX_OFFSETS", "1");
        crate::metal::m41::reset_env_cache();

        use crate::metal::cmdlist::{CommandAllocator, CommandList, CopyLoc, TargetView};
        use crate::metal::queue::{ListType, Queue};
        use crate::metal::resource::Resource;
        use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};

        const RGBA16_FLOAT: u32 = 10;
        const D32_FLOAT: u32 = 40;
        const RG16_FLOAT: u32 = 34;

        let make_tex = |w: u64, h: u32, fmt: u32, flags: u32, name: &str| {
            let desc = ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: w,
                Height: h,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: fmt,
                SampleCount: 1,
                Flags: flags,
                ..Default::default()
            };
            let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
            Resource::new_committed_default(&desc, &hp, name).unwrap()
        };
        let make_readback = |bytes: u64| {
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
            Resource::new_committed_default(&desc, &hp, "mfx offsets rb").unwrap()
        };

        let q = Queue::new(ListType::Direct, "mfx offsets test").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();

        let color = make_tex(128, 128, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "off color");
        let depth = make_tex(128, 128, D32_FLOAT, resource_flags::ALLOW_DEPTH_STENCIL, "off depth");
        let motion = make_tex(128, 128, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "off motion");
        let out = make_tex(
            192,
            192,
            RGBA16_FLOAT,
            resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_UNORDERED_ACCESS,
            "off out",
        );
        let rb_out = make_readback(192 * 8 * 192);
        let fp_out = PlacedFootprint { offset: 0, format: RGBA16_FLOAT, width: 192, height: 192, depth: 1, row_pitch: 192 * 8, _pad: 0 };
        let rtv_c = TargetView::rtv(&color, None).unwrap();
        let dsv_d = TargetView::dsv(&depth, None).unwrap();
        let rtv_m = TargetView::rtv(&motion, None).unwrap();
        let rtv_out = TargetView::rtv(&out, None).unwrap();

        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_c, [0.9, 0.1, 0.1, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_c, [0.1, 0.8, 0.2, 1.0], &[crate::types::Rect { left: 32, top: 32, right: 96, bottom: 96 }]).unwrap();
            l.clear_dsv(&dsv_d, true, 0.5, false, 0, &[]).unwrap();
            l.clear_rtv(&rtv_m, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
            l.clear_rtv(&rtv_out, [0.05, 0.05, 0.05, 1.0], &[]).unwrap();
        }
        let mut p = TemporalUpscaleParams::new(&out, &color, &depth, &motion, [64, 64], [128, 128]);
        p.reset = true;
        p.color_origin = [32, 32];
        p.depth_origin = [32, 32];
        p.motion_origin = [32, 32];
        p.output_origin = [64, 64];
        l.upscale_temporal_with_backend(&p).unwrap();
        l.copy_texture_region(CopyLoc::Footprint(&rb_out, fp_out), [0, 0, 0], CopyLoc::Subresource(&out, 0), None).unwrap();
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();

        let px = unsafe { std::slice::from_raw_parts(rb_out.cpu_ptr().unwrap() as *const u16, 192 * 192 * 4) };
        let out_bg = (8 * 192 + 8) * 4;
        assert!((f16_to_f32(px[out_bg]) - 0.05).abs() < 0.03, "outside output subrect was overwritten");
        let out_mid = (128 * 192 + 128) * 4;
        let mr = f16_to_f32(px[out_mid]);
        let mg = f16_to_f32(px[out_mid + 1]);
        let mb = f16_to_f32(px[out_mid + 2]);
        assert!(
            (mr - 0.1).abs() < 0.1 && (mg - 0.8).abs() < 0.1 && (mb - 0.2).abs() < 0.1,
            "zero-copy MetalFX 27.0 offsets should upscale green subrect (0.1, 0.8, 0.2), got ({mr}, {mg}, {mb})"
        );

        match saved_master {
            Some(v) => std::env::set_var("PORT_METAL41", v),
            None => std::env::remove_var("PORT_METAL41"),
        }
        match saved_sub {
            Some(v) => std::env::set_var("PORT_METAL41_METALFX_OFFSETS", v),
            None => std::env::remove_var("PORT_METAL41_METALFX_OFFSETS"),
        }
        crate::metal::m41::reset_env_cache();
    }

    #[test]
    fn temporal_scaler_cache_isolates_history_by_context_id() {
        if crate::metal::device().is_none() || !is_temporal_enabled() {
            return;
        }
        let ctx_a = 0x5445_5354_0000_0001u64;
        let ctx_b = 0x5445_5354_0000_0002u64;
        evict_temporal_scaler_context(ctx_a);
        evict_temporal_scaler_context(ctx_b);

        let base = TemporalScalerKey::new(
            128,
            128,
            256,
            256,
            MTLPixelFormat::RGBA16Float,
            MTLPixelFormat::Depth32Float,
            MTLPixelFormat::RG16Float,
            MTLPixelFormat::RGBA16Float,
        );
        let key_a = base.with_context_id(ctx_a);
        let key_b = base.with_context_id(ctx_b);
        let scaler_a = get_or_create_temporal_scaler(key_a).expect("scaler A created");
        let scaler_b = get_or_create_temporal_scaler(key_b).expect("scaler B created");
        assert!(
            !Arc::ptr_eq(&scaler_a, &scaler_b),
            "distinct context_ids with identical formats/dims must get independent temporal scalers"
        );
        assert!(has_cached_temporal_scaler(key_a));
        assert!(has_cached_temporal_scaler(key_b));

        evict_temporal_scaler_context(ctx_a);
        assert!(!has_cached_temporal_scaler(key_a));
        assert!(has_cached_temporal_scaler(key_b));

        evict_temporal_scaler_context(ctx_b);
        assert!(!has_cached_temporal_scaler(key_b));
    }

    #[test]
    fn metalfx_temporal_drs_reuses_single_scaler_across_physical_input_resizes() {
        if crate::metal::device().is_none() || !is_temporal_enabled() {
            return;
        }
        use crate::metal::cmdlist::{CommandAllocator, CommandList, CopyLoc, TargetView};
        use crate::metal::queue::{ListType, Queue};
        use crate::metal::resource::Resource;
        use crate::types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc};

        const RGBA16_FLOAT: u32 = 10;
        const D32_FLOAT: u32 = 40;
        const RG16_FLOAT: u32 = 34;
        const R8_UNORM: u32 = 61;

        let ctx_id = 0x4452_535F_5245_5553u64;
        let ctx_out_mv = 0x4452_535F_4F55_544Du64;
        evict_temporal_scaler_context(ctx_id);
        evict_temporal_scaler_context(ctx_out_mv);

        let make_tex = |w: u64, h: u32, fmt: u32, flags: u32, name: &str| {
            let desc = ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: w,
                Height: h,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: fmt,
                SampleCount: 1,
                Flags: flags,
                ..Default::default()
            };
            let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
            Resource::new_committed_default(&desc, &hp, name).unwrap()
        };
        let make_readback = |bytes: u64| {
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
            Resource::new_committed_default(&desc, &hp, "drs rb").unwrap()
        };

        let q = Queue::new(ListType::Direct, "mfx drs reuse queue").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();

        let out = make_tex(
            128,
            128,
            RGBA16_FLOAT,
            resource_flags::ALLOW_RENDER_TARGET | resource_flags::ALLOW_UNORDERED_ACCESS,
            "drs out",
        );
        let rb = make_readback(128 * 8 * 128);
        let fp = PlacedFootprint {
            offset: 0,
            format: RGBA16_FLOAT,
            width: 128,
            height: 128,
            depth: 1,
            row_pitch: 128 * 8,
            _pad: 0,
        };

        // Tuple: (tex_w, tex_h, content_w, content_h, rgb, dynamic_resolution)
        // Covers:
        // - physical input textures shrinking/growing per DRS step (128 -> 96 -> 64)
        // - 3-tier sub-content inside a smaller physical texture (64 < 96 < 128)
        // - non-DRS frame after DRS scaler exists reusing the single cached scaler
        let steps: &[(u32, u32, u32, u32, [f32; 3], bool)] = &[
            (128, 128, 128, 128, [0.8, 0.3, 0.2], true),
            (96, 96, 96, 96, [0.2, 0.7, 0.4], true),
            (64, 64, 64, 64, [0.3, 0.4, 0.9], true),
            (96, 96, 64, 64, [0.6, 0.2, 0.8], true),
            (96, 96, 96, 96, [0.7, 0.6, 0.2], false),
        ];

        for (step_idx, &(tw, th, cw, ch, rgb, drs_flag)) in steps.iter().enumerate() {
            let color = make_tex(tw as u64, th, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "drs color");
            let depth = make_tex(tw as u64, th, D32_FLOAT, resource_flags::ALLOW_DEPTH_STENCIL, "drs depth");
            let motion = make_tex(tw as u64, th, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "drs motion");
            let reactive = make_tex(tw as u64, th, R8_UNORM, resource_flags::ALLOW_RENDER_TARGET, "drs reactive");
            let rtv_c = TargetView::rtv(&color, None).unwrap();
            let dsv_d = TargetView::dsv(&depth, None).unwrap();
            let rtv_m = TargetView::rtv(&motion, None).unwrap();
            let rtv_r = TargetView::rtv(&reactive, None).unwrap();

            l.begin(&alloc).unwrap();
            unsafe {
                l.clear_rtv(&rtv_c, [rgb[0], rgb[1], rgb[2], 1.0], &[]).unwrap();
                l.clear_dsv(&dsv_d, true, 0.5, false, 0, &[]).unwrap();
                l.clear_rtv(&rtv_m, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
                l.clear_rtv(&rtv_r, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
            }
            let mut p = TemporalUpscaleParams::new(&out, &color, &depth, &motion, [cw, ch], [128, 128]);
            p.context_id = ctx_id;
            p.reactive_mask = Some(&reactive);
            p.auto_exposure = true;
            p.dynamic_resolution = drs_flag;
            p.reset = true;
            assert_eq!(
                l.upscale_temporal_with_backend(&p).unwrap(),
                UpscaleBackend::TemporalMetalFx,
                "step {step_idx} ({tw}x{th}, content {cw}x{ch}) must use native MTL4FXTemporalScaler"
            );
            assert_eq!(
                temporal_scaler_count_for_context(ctx_id),
                1,
                "step {step_idx} ({tw}x{th}, content {cw}x{ch}, drs={drs_flag}) must reuse the single cached DRS scaler"
            );
            l.copy_texture_region(
                CopyLoc::Footprint(&rb, fp),
                [0, 0, 0],
                CopyLoc::Subresource(&out, 0),
                None,
            )
            .unwrap();
            l.close().unwrap();
            q.execute_command_lists(&mut [&mut l]);
            q.wait_idle();
            alloc.reset();

            let px = unsafe { std::slice::from_raw_parts(rb.cpu_ptr().unwrap() as *const u16, 128 * 128 * 4) };
            for &(sx, sy) in &[(8usize, 8usize), (64, 64), (120, 120)] {
                let base = (sy * 128 + sx) * 4;
                let r = f16_to_f32(px[base]);
                let g = f16_to_f32(px[base + 1]);
                let b = f16_to_f32(px[base + 2]);
                assert!(
                    (r - rgb[0]).abs() < 0.2 && (g - rgb[1]).abs() < 0.2 && (b - rgb[2]).abs() < 0.2,
                    "step {step_idx} ({tw}x{th}, content {cw}x{ch}) pixel ({sx},{sy}) = ({r},{g},{b}), expected {:?}",
                    rgb
                );
            }
        }

        // Out-of-range scale (8x > max_scale) must fall back before creating any new temporal scaler.
        {
            let color = make_tex(16, 16, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "drs oob color");
            let depth = make_tex(16, 16, D32_FLOAT, resource_flags::ALLOW_DEPTH_STENCIL, "drs oob depth");
            let motion = make_tex(16, 16, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "drs oob motion");
            l.begin(&alloc).unwrap();
            let mut p = TemporalUpscaleParams::new(&out, &color, &depth, &motion, [16, 16], [128, 128]);
            p.context_id = ctx_id;
            p.dynamic_resolution = true;
            p.reset = true;
            assert_eq!(
                l.upscale_temporal_with_backend(&p).unwrap(),
                UpscaleBackend::SpatialMetalFx,
                "out-of-range DRS scale must fall back cleanly"
            );
            assert_eq!(
                temporal_scaler_count_for_context(ctx_id),
                1,
                "out-of-range DRS scale must not compile a second temporal scaler"
            );
            l.close().unwrap();
            q.execute_command_lists(&mut [&mut l]);
            q.wait_idle();
            alloc.reset();
        }

        // Output-resolution motion vectors also reuse 1 DRS scaler across physical input resizes.
        {
            let motion_hr = make_tex(128, 128, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "drs out mv");
            let rtv_mhr = TargetView::rtv(&motion_hr, None).unwrap();
            for &(tw, th) in &[(128u32, 128u32), (96, 96)] {
                let color = make_tex(tw as u64, th, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "drs omv color");
                let depth = make_tex(tw as u64, th, D32_FLOAT, resource_flags::ALLOW_DEPTH_STENCIL, "drs omv depth");
                let rtv_c = TargetView::rtv(&color, None).unwrap();
                let dsv_d = TargetView::dsv(&depth, None).unwrap();
                l.begin(&alloc).unwrap();
                unsafe {
                    l.clear_rtv(&rtv_c, [0.4, 0.6, 0.8, 1.0], &[]).unwrap();
                    l.clear_dsv(&dsv_d, true, 0.5, false, 0, &[]).unwrap();
                    l.clear_rtv(&rtv_mhr, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
                }
                let mut p = TemporalUpscaleParams::new(&out, &color, &depth, &motion_hr, [tw, th], [128, 128]);
                p.context_id = ctx_out_mv;
                p.auto_exposure = true;
                p.dynamic_resolution = true;
                p.output_resolution_motion_vectors = true;
                p.reset = true;
                let backend = l.upscale_temporal_with_backend(&p).unwrap();
                assert_eq!(backend, UpscaleBackend::TemporalMetalFx);
                assert_eq!(temporal_scaler_count_for_context(ctx_out_mv), 1);
                l.close().unwrap();
                q.execute_command_lists(&mut [&mut l]);
                q.wait_idle();
                alloc.reset();
            }
        }

        evict_temporal_scaler_context(ctx_id);
        evict_temporal_scaler_context(ctx_out_mv);
    }

    #[test]
    fn metalfx_temporal_denoised_scaler_encodes_on_gpu() {
        if super::super::device().is_none() || !is_denoised_temporal_enabled() {
            return;
        }
        let q = Queue::new(ListType::Direct, "metalfx denoised test").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();
        let color = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "denoised color");
        let out = make_tex(96, 96, RGBA16_FLOAT, resource_flags::ALLOW_UNORDERED_ACCESS, "denoised out");
        let depth = make_tex(64, 64, D32_FLOAT, resource_flags::ALLOW_DEPTH_STENCIL, "denoised depth");
        let motion = make_tex(64, 64, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "denoised mv");
        let albedo = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "denoised albedo");
        let spec_albedo = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "denoised spec albedo");
        let normal = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "denoised normal");
        let rough = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "denoised rough");
        let rtv_c = TargetView::rtv(&color, None).unwrap();
        let rtv_m = TargetView::rtv(&motion, None).unwrap();
        let rtv_sa = TargetView::rtv(&spec_albedo, None).unwrap();
        let rtv_a = TargetView::rtv(&albedo, None).unwrap();
        let rtv_n = TargetView::rtv(&normal, None).unwrap();
        let rtv_r = TargetView::rtv(&rough, None).unwrap();
        let dsv = TargetView::dsv(&depth, None).unwrap();
        let c0 = denoised_encode_count();
        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_c, [0.5, 0.25, 0.75, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_m, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
            l.clear_rtv(&rtv_a, [0.5, 0.5, 0.5, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_sa, [0.5, 0.5, 0.5, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_n, [0.0, 0.0, 1.0, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_r, [0.5, 0.0, 0.0, 0.0], &[]).unwrap();
            l.clear_dsv(&dsv, true, 0.5, false, 0, &[]).unwrap();
        }
        let mut base = TemporalUpscaleParams::new(&out, &color, &depth, &motion, [64, 64], [96, 96]);
        base.context_id = 0x4e52_0001;
        base.reset = true;
        base.auto_exposure = true;
        let mut p = DenoisedUpscaleParams::new(base);
        p.diffuse_albedo = Some(&albedo);
        p.specular_albedo = Some(&spec_albedo);
        p.normal = Some(&normal);
        p.roughness = Some(&rough);
        let backend = l.upscale_temporal_denoised(&p).unwrap();
        assert_eq!(
            backend,
            UpscaleBackend::TemporalDenoisedMetalFx,
            "MTL4FXTemporalDenoisedScaler should accept RGBA16F color/output + D32F depth + RG16F motion + AOVs"
        );
        assert_eq!(denoised_encode_count(), c0 + 1);
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();
        evict_denoised_scaler_context(0x4e52_0001);
    }

    #[test]
    fn metalfx_denoised_scaler_matrix_round_trip() {
        assert_eq!(std::mem::size_of::<SimdFloat4x4>(), 64);
        assert_eq!(std::mem::align_of::<SimdFloat4x4>(), 16);
        assert!(!finite_nonzero_matrix([0.0; 16]));
        let mut with_nan = [0.0; 16];
        with_nan[0] = 1.0;
        with_nan[7] = f32::NAN;
        assert!(!finite_nonzero_matrix(with_nan));
        let mut with_inf = [0.0; 16];
        with_inf[15] = f32::INFINITY;
        assert!(!finite_nonzero_matrix(with_inf));

        let w2v: [f32; 16] = [
            1.25, -0.5, 0.75, 0.125,
            -2.0, 3.5, 0.0, 4.25,
            0.5, -1.75, 2.5, -0.25,
            10.0, -20.5, 30.25, 1.0,
        ];
        let v2c: [f32; 16] = [
            0.75, 0.0, 0.1, 0.0,
            0.0, 1.3333334, -0.2, 0.0,
            0.0, 0.0, 0.001, -1.0,
            0.0, 0.0, 0.1, 0.0,
        ];
        assert!(finite_nonzero_matrix(w2v));
        assert!(finite_nonzero_matrix(v2c));

        #[cfg(target_arch = "aarch64")]
        {
            assert_eq!(SimdFloat4x4::from_columns(w2v).to_columns(), w2v);
            if super::super::device().is_none() || !is_denoised_temporal_enabled() {
                return;
            }
            let ctx = 0x4e52_0002;
            let key = DenoisedScalerKey::new(
                64,
                64,
                96,
                96,
                MTLPixelFormat::RGBA16Float,
                MTLPixelFormat::Depth32Float,
                MTLPixelFormat::RG16Float,
                MTLPixelFormat::RGBA16Float,
            )
            .with_context_id(ctx)
            .with_auto_exposure(true)
            .with_diffuse_albedo_format(Some(MTLPixelFormat::RGBA16Float))
            .with_specular_albedo_format(Some(MTLPixelFormat::RGBA16Float))
            .with_normal_format(Some(MTLPixelFormat::RGBA16Float))
            .with_roughness_format(Some(MTLPixelFormat::RGBA16Float));
            let Some(scaler_arc) = get_or_create_denoised_scaler(key) else {
                return;
            };
            {
                let scaler = scaler_arc.lock().unwrap();
                if scaler.has_world_to_view_setter
                    && responds_to(&scaler.obj, objc2::sel!(worldToViewMatrix))
                {
                    unsafe {
                        set_scaler_matrix(&scaler.obj, objc2::sel!(setWorldToViewMatrix:), w2v);
                        let got = get_scaler_matrix(&scaler.obj, objc2::sel!(worldToViewMatrix));
                        assert_eq!(
                            got.map(f32::to_bits),
                            w2v.map(f32::to_bits),
                            "worldToViewMatrix must round-trip bit-exact via HFA ABI (got {got:?})"
                        );
                    }
                }
                if scaler.has_view_to_clip_setter
                    && responds_to(&scaler.obj, objc2::sel!(viewToClipMatrix))
                {
                    unsafe {
                        set_scaler_matrix(&scaler.obj, objc2::sel!(setViewToClipMatrix:), v2c);
                        let got = get_scaler_matrix(&scaler.obj, objc2::sel!(viewToClipMatrix));
                        assert_eq!(
                            got.map(f32::to_bits),
                            v2c.map(f32::to_bits),
                            "viewToClipMatrix must round-trip bit-exact via HFA ABI (got {got:?})"
                        );
                    }
                }
            }
            evict_denoised_scaler_context(ctx);
        }
    }

    #[test]
    fn metalfx_temporal_denoised_scaler_packed_normal_roughness_encodes_on_gpu() {
        if super::super::device().is_none() || !is_denoised_temporal_enabled() {
            return;
        }
        let q = Queue::new(ListType::Direct, "metalfx denoised packed test").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();
        let color = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "packed color");
        let out = make_tex(96, 96, RGBA16_FLOAT, resource_flags::ALLOW_UNORDERED_ACCESS, "packed out");
        let depth = make_tex(64, 64, D32_FLOAT, resource_flags::ALLOW_DEPTH_STENCIL, "packed depth");
        let motion = make_tex(64, 64, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "packed mv");
        let albedo = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "packed albedo");
        let spec_albedo = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "packed spec albedo");
        let normal_rough = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "packed normal_rough");
        let rtv_c = TargetView::rtv(&color, None).unwrap();
        let rtv_m = TargetView::rtv(&motion, None).unwrap();
        let rtv_sa = TargetView::rtv(&spec_albedo, None).unwrap();
        let rtv_a = TargetView::rtv(&albedo, None).unwrap();
        let rtv_nr = TargetView::rtv(&normal_rough, None).unwrap();
        let dsv = TargetView::dsv(&depth, None).unwrap();
        let c0 = denoised_encode_count();
        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_c, [0.5, 0.25, 0.75, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_m, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
            l.clear_rtv(&rtv_a, [0.5, 0.5, 0.5, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_sa, [0.5, 0.5, 0.5, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_nr, [0.0, 0.0, 1.0, 0.4], &[]).unwrap();
            l.clear_dsv(&dsv, true, 0.5, false, 0, &[]).unwrap();
        }
        let mut base = TemporalUpscaleParams::new(&out, &color, &depth, &motion, [64, 64], [96, 96]);
        base.context_id = 0x4e52_0003;
        base.reset = true;
        base.auto_exposure = true;
        let mut p = DenoisedUpscaleParams::new(base);
        p.diffuse_albedo = Some(&albedo);
        p.specular_albedo = Some(&spec_albedo);
        p.normal = Some(&normal_rough);
        p.roughness = None;
        p.normal_roughness_packed = true;
        p.world_to_view = Some([
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, 1.5, -3.0, 1.0,
        ]);
        p.view_to_clip = Some([
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 0.0, -1.0,
            0.0, 0.0, 0.1, 0.0,
        ]);
        let backend = l.upscale_temporal_denoised(&p).unwrap();
        assert_eq!(
            backend,
            UpscaleBackend::TemporalDenoisedMetalFx,
            "packed normal+roughness (.a) without separate roughness texture must use MTL4FXTemporalDenoisedScaler"
        );
        assert_eq!(denoised_encode_count(), c0 + 1);
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();
        evict_denoised_scaler_context(0x4e52_0003);
    }

    #[test]
    fn metalfx_frame_interpolator_encodes_on_gpu() {
        if super::super::device().is_none() || !is_frame_interpolator_enabled() {
            return;
        }
        let q = Queue::new(ListType::Direct, "metalfx frame interp test").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();
        let color = make_tex(128, 128, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "frameinterp color");
        let out = make_tex(128, 128, RGBA16_FLOAT, resource_flags::ALLOW_UNORDERED_ACCESS, "frameinterp out");
        let depth = make_tex(128, 128, D32_FLOAT, resource_flags::ALLOW_DEPTH_STENCIL, "frameinterp depth");
        let motion = make_tex(128, 128, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "frameinterp mv");
        let rtv_c = TargetView::rtv(&color, None).unwrap();
        let rtv_m = TargetView::rtv(&motion, None).unwrap();
        let dsv = TargetView::dsv(&depth, None).unwrap();
        let c0 = frame_interpolate_encode_count();
        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_c, [0.25, 0.5, 0.75, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_m, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
            l.clear_dsv(&dsv, true, 0.5, false, 0, &[]).unwrap();
        }
        let mut p = FrameInterpolateParams::new(&out, &color, &depth, &motion);
        p.context_id = 0x4e47_0001;
        p.reset = true;
        p.delta_time = 1.0 / 60.0;
        let ok = l.frame_interpolate(&p).unwrap();
        assert!(
            ok,
            "MTL4FXFrameInterpolator should accept RGBA16F 128x128 color/output + D32F depth + RG16F motion"
        );
        assert_eq!(frame_interpolate_encode_count(), c0 + 1);
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();
        evict_frame_interpolator_context(0x4e47_0001);
    }

    #[test]
    fn dlss45_gpu_smoke_on_gpu() {
        use super::super::dlss45::{
            install_test_engine, Dlss45Config, Engine, ExposureMode, Precision, Preset, PresetMode,
        };
        if super::super::device().is_none() { return; }
        const D32_FLOAT_S8X24_UINT: u32 = 20;
        const RGBA8_UNORM: u32 = 28;
        let engine = match std::env::var("PORT_DLSS45_DLL") {
            Ok(dll) if !dll.trim().is_empty() => Arc::new(
                Engine::from_config(Dlss45Config {
                    dll_path: std::path::PathBuf::from(dll),
                    preset_mode: PresetMode::Auto,
                    precision: Precision::Auto,
                    exposure_mode: ExposureMode::Auto,
                    use_reactive: true,
                })
                .expect("load official dlss45 engine"),
            ),
            _ => {
                let wm = super::super::dlss45::model::synthetic_weights(Preset::M, 7);
                let wl = super::super::dlss45::model::synthetic_weights(Preset::L, 9);
                Arc::new(
                    Engine::from_weights(Some(&wm), Some(&wl), PresetMode::Auto, Precision::Auto)
                        .expect("load synthetic dlss45 engine"),
                )
            }
        };
        let _guard = install_test_engine(engine);
        let q = Queue::new(ListType::Direct, "dlss45 smoke queue").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut l = CommandList::new(ListType::Direct).unwrap();
        let color = make_tex(64, 64, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "dlss45 color");
        let depth = make_tex(64, 64, D32_FLOAT, resource_flags::ALLOW_DEPTH_STENCIL, "dlss45 depth");
        let depth_s8 = make_tex(64, 64, D32_FLOAT_S8X24_UINT, resource_flags::ALLOW_DEPTH_STENCIL, "dlss45 depth s8");
        let motion = make_tex(64, 64, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "dlss45 motion");
        let out = make_tex(128, 128, RGBA16_FLOAT, resource_flags::ALLOW_UNORDERED_ACCESS, "dlss45 out");
        let out_rt = make_tex(128, 128, RGBA16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "dlss45 out rt");
        let color_ldr = make_tex(64, 64, RGBA8_UNORM, resource_flags::ALLOW_RENDER_TARGET, "dlss45 color ldr");
        let out_ldr = make_tex(128, 128, RGBA8_UNORM, resource_flags::ALLOW_UNORDERED_ACCESS, "dlss45 out ldr");
        let rtv_c = TargetView::rtv(&color, None).unwrap();
        let rtv_cl = TargetView::rtv(&color_ldr, None).unwrap();
        let rtv_m = TargetView::rtv(&motion, None).unwrap();
        let dsv = TargetView::dsv(&depth, None).unwrap();
        let dsv_s8 = TargetView::dsv(&depth_s8, None).unwrap();
        let rb = make_readback(128 * 8 * 128);
        let fp = PlacedFootprint { offset: 0, format: RGBA16_FLOAT, width: 128, height: 128, depth: 1, row_pitch: 1024, _pad: 0 };
        l.begin(&alloc).unwrap();
        unsafe {
            l.clear_rtv(&rtv_c, [1.6, 0.4, 0.2, 1.0], &[crate::types::Rect { left: 0, top: 0, right: 32, bottom: 64 }]).unwrap();
            l.clear_rtv(&rtv_c, [0.2, 0.6, 1.4, 1.0], &[crate::types::Rect { left: 32, top: 0, right: 64, bottom: 64 }]).unwrap();
            l.clear_rtv(&rtv_cl, [0.8, 0.3, 0.2, 1.0], &[]).unwrap();
            l.clear_rtv(&rtv_m, [0.0, 0.0, 0.0, 0.0], &[]).unwrap();
            l.clear_dsv(&dsv, true, 0.5, false, 0, &[]).unwrap();
            l.clear_dsv(&dsv_s8, true, 0.5, true, 0, &[]).unwrap();
        }
        let mut p = TemporalUpscaleParams::new(&out, &color, &depth, &motion, [64, 64], [128, 128]);
        p.context_id = 0x444c_5345;
        p.reset = true;
        p.depth_reversed = true;
        p.color_is_hdr = Some(true);
        let backend = l.upscale_temporal_with_backend(&p).unwrap();
        assert_eq!(backend, UpscaleBackend::TemporalDlss45, "dlss45 backend should run (direct UAV)");
        l.copy_texture_region(CopyLoc::Footprint(&rb, fp), [0, 0, 0], CopyLoc::Subresource(&out, 0), None).unwrap();
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();
        let px = unsafe { std::slice::from_raw_parts(rb.cpu_ptr().unwrap() as *const u16, 128 * 128 * 4) };
        let mut nonzero = 0usize;
        let mut finite = true;
        for i in 0..(128 * 128) {
            let r = f16_to_f32(px[4 * i]);
            let g = f16_to_f32(px[4 * i + 1]);
            let b = f16_to_f32(px[4 * i + 2]);
            if !(r.is_finite() && g.is_finite() && b.is_finite()) { finite = false; }
            if r + g + b > 0.01 { nonzero += 1; }
        }
        let at = |x: usize, y: usize| (f16_to_f32(px[4*(y*128+x)]), f16_to_f32(px[4*(y*128+x)+1]), f16_to_f32(px[4*(y*128+x)+2]));
        eprintln!("dlss45 smoke: finite={finite} nonzero={nonzero} left={:?} right={:?} c={:?}", at(48,64), at(104,64), at(64,64));
        assert!(finite, "dlss45 output has non-finite values");
        assert!(nonzero > 1000, "dlss45 output mostly black ({nonzero})");

        // Second temporal frame (non-reset) + RT-only scratch output + D32_FLOAT_S8X24_UINT + preset L hint (12) + LDR.
        l.begin(&alloc).unwrap();
        let mut p2 = TemporalUpscaleParams::new(&out, &color, &depth_s8, &motion, [64, 64], [128, 128]);
        p2.context_id = 0x444c_5345;
        p2.reset = false;
        p2.jitter_offset = [0.25, -0.25];
        p2.depth_reversed = true;
        p2.color_is_hdr = Some(true);
        assert_eq!(l.upscale_temporal_with_backend(&p2).unwrap(), UpscaleBackend::TemporalDlss45);

        let mut p_rt = TemporalUpscaleParams::new(&out_rt, &color, &depth_s8, &motion, [64, 64], [128, 128]);
        p_rt.context_id = 0x444c_5348;
        p_rt.reset = true;
        p_rt.depth_reversed = true;
        p_rt.render_preset = 12; // Preset L via NGX hint
        assert_eq!(l.upscale_temporal_with_backend(&p_rt).unwrap(), UpscaleBackend::TemporalDlss45);

        let mut p_ldr = TemporalUpscaleParams::new(&out_ldr, &color_ldr, &depth, &motion, [64, 64], [128, 128]);
        p_ldr.context_id = 0x444c_5349;
        p_ldr.reset = true;
        p_ldr.color_is_hdr = Some(false);
        assert_eq!(l.upscale_temporal_with_backend(&p_ldr).unwrap(), UpscaleBackend::TemporalDlss45);

        let motion_disp = make_tex(128, 128, RG16_FLOAT, resource_flags::ALLOW_RENDER_TARGET, "dlss45 motion disp");
        let rtv_md = TargetView::rtv(&motion_disp, None).unwrap();
        unsafe { l.clear_rtv(&rtv_md, [0.0, 0.0, 0.0, 0.0], &[]).unwrap(); }
        let mut pd = TemporalUpscaleParams::new(&out, &color, &depth, &motion_disp, [64, 64], [128, 128]);
        pd.context_id = 0x444c_5346;
        pd.reset = true;
        pd.depth_reversed = true;
        pd.output_resolution_motion_vectors = true;
        assert_eq!(l.upscale_temporal_with_backend(&pd).unwrap(), UpscaleBackend::TemporalDlss45);

        l.copy_texture_region(CopyLoc::Footprint(&rb, fp), [0, 0, 0], CopyLoc::Subresource(&out_rt, 0), None).unwrap();
        l.close().unwrap();
        q.execute_command_lists(&mut [&mut l]);
        q.wait_idle();
        let px_rt = unsafe { std::slice::from_raw_parts(rb.cpu_ptr().unwrap() as *const u16, 128 * 128 * 4) };
        let mut finite_rt = true;
        let mut nonzero_rt = 0usize;
        for i in 0..(128 * 128) {
            let r = f16_to_f32(px_rt[4 * i]);
            let g = f16_to_f32(px_rt[4 * i + 1]);
            let b = f16_to_f32(px_rt[4 * i + 2]);
            if !(r.is_finite() && g.is_finite() && b.is_finite()) { finite_rt = false; }
            if r + g + b > 0.01 { nonzero_rt += 1; }
        }
        assert!(finite_rt && nonzero_rt > 1000, "dlss45 preset L scratch/D32S8 invalid: finite={finite_rt} nonzero={nonzero_rt}");
        for id in [0x444c_5345u64, 0x444c_5346, 0x444c_5348, 0x444c_5349] {
            super::super::dlss45::evict_context(id);
        }
    }

    #[test]
    #[ignore]
    fn dlss45_gpu_perf_probe() {
        use super::super::dlss45::{Precision, Preset, Session};
        if super::super::device().is_none() { return; }
        let Ok(dll) = std::env::var("PORT_DLSS45_DLL") else { return; };
        let mut sess = Session::open(std::path::Path::new(&dll)).unwrap();
        for preset in [Preset::M, Preset::L] {
            for (rw, rh, ow, oh) in [(640, 360, 1280, 720), (1280, 720, 2560, 1440), (1920, 1080, 3840, 2160)] {
                let r = sess.bench(preset, Precision::Auto, rw, rh, ow, oh, true, 3, 10).unwrap();
                eprintln!(
                    "dlss45 bench {} {} {}x{}->{}x{}: min={:.3} ms median={:.3} ms mean={:.3} ms scratch={:.1} MiB",
                    r.preset.as_str(),
                    r.precision.as_str(),
                    rw, rh, ow, oh,
                    r.min_ms, r.median_ms, r.mean_ms,
                    r.scratch_bytes as f64 / (1024.0 * 1024.0),
                );
            }
        }
    }
}
