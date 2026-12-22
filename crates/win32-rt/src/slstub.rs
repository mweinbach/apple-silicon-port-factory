//! Builtin `sl.interposer.dll` (NVIDIA Streamline), replacing the game-dir
//! DLL via the loader's builtin-override list.
//!
//! * Forwards the D3D12/DXGI exports games delay-import from `sl.interposer.dll`
//!   (`CreateDXGIFactory1`, `D3D12CreateDevice`, ...) straight to our native
//!   dxgi/d3d12 builtins — no proxies.
//! * Implements on D3D12:
//!   - `kFeatureDLSS` (0, Super Resolution) backed by `MTL4FXTemporalScaler`
//!     (`crate::d3d12::cmdlist::upscale_temporal`, with spatial fallback).
//!   - `kFeatureDLSS_RR` (1001, Ray Reconstruction) backed by
//!     `MTL4FXTemporalDenoisedScaler` (`upscale_temporal_denoised`).
//!   - `kFeatureDLSS_G` (1000, Frame Generation) backed by
//!     `MTL4FXFrameInterpolator` (`frame_interpolate`, explicit-evaluate path).
//! * Honestly reports other NVIDIA-only features (`Reflex`, `PCL`, `DeepDVC`,
//!   `NIS`, `Latewarp`, `DirectSR`, `DLSS_NR`) and non-D3D12 render APIs as
//!   `eErrorFeatureNotSupported`.
//!
//! ABI & struct layouts match `third_party/streamline/include/{sl_core_api.h,
//! sl_core_types.h,sl_consts.h,sl_dlss.h,sl_struct.h,sl_version.h,sl_result.h}`.

use crate::d3d12::com::{guid, Guid};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// `sl::Result` values (`sl_result.h`).
pub mod result {
    pub const OK: i32 = 0;
    pub const ERROR_D3D_API: i32 = 11;
    pub const ERROR_INVALID_PARAMETER: i32 = 25;
    pub const ERROR_FEATURE_MISSING: i32 = 31;
    pub const ERROR_FEATURE_NOT_SUPPORTED: i32 = 32;
}
use result::*;

pub const K_FEATURE_DLSS: u32 = 0;
pub const K_FEATURE_REFLEX: u32 = 3;
pub const K_FEATURE_PCL: u32 = 4;
pub const K_FEATURE_DLSS_G: u32 = 1000;
pub const K_FEATURE_DLSS_RR: u32 = 1001;

const K_BUFFER_TYPE_DEPTH: u32 = 0;
const K_BUFFER_TYPE_MOTION_VECTORS: u32 = 1;
const K_BUFFER_TYPE_HUDLESS_COLOR: u32 = 2;
const K_BUFFER_TYPE_SCALING_INPUT_COLOR: u32 = 3;
const K_BUFFER_TYPE_SCALING_OUTPUT_COLOR: u32 = 4;
const K_BUFFER_TYPE_NORMALS: u32 = 5;
const K_BUFFER_TYPE_ROUGHNESS: u32 = 6;
const K_BUFFER_TYPE_ALBEDO: u32 = 7;
const K_BUFFER_TYPE_SPECULAR_ALBEDO: u32 = 8;
const K_BUFFER_TYPE_SPECULAR_MOTION_VECTORS: u32 = 10;
const K_BUFFER_TYPE_EXPOSURE: u32 = 13;
const K_BUFFER_TYPE_NORMAL_ROUGHNESS: u32 = 14;
const K_BUFFER_TYPE_UI_COLOR_AND_ALPHA: u32 = 23;
const K_BUFFER_TYPE_BIAS_CURRENT_COLOR_HINT: u32 = 29;
const K_BUFFER_TYPE_REACTIVE_MASK_HINT: u32 = 36;
const K_BUFFER_TYPE_SPECULAR_HIT_DISTANCE: u32 = 42;
const K_BUFFER_TYPE_LINEAR_DEPTH: u32 = 49;
const K_BUFFER_TYPE_BIDIRECTIONAL_DISTORTION: u32 = 50;
const K_BUFFER_TYPE_TRANSPARENCY_LAYER: u32 = 51;
const K_BUFFER_TYPE_BACKBUFFER: u32 = 53;
const K_BUFFER_TYPE_SSS_GUIDE: u32 = 58;
const K_BUFFER_TYPE_DOF_GUIDE: u32 = 64;
const K_BUFFER_TYPE_UI_ALPHA: u32 = 69;

const RENDER_API_D3D12: u32 = 1;

const FEATURE_REQ_D3D12_SUPPORTED: u32 = 1 << 1;

const SL_BOOL_FALSE: u8 = 0;
const SL_BOOL_TRUE: u8 = 1;

// `sl::ResourceLifecycle` (`sl_core_types.h`).
const LIFECYCLE_ONLY_VALID_NOW: u32 = 0;
const LIFECYCLE_VALID_UNTIL_PRESENT: u32 = 1;
const LIFECYCLE_VALID_UNTIL_EVALUATE: u32 = 2;

// `sl::StructType` GUIDs from `sl_core_types.h`, `sl_consts.h`, `sl_dlss.h`.
const PREFERENCES_TYPE: Guid = guid("1ca10965-bf8e-432b-8da1-6716d879fb14");
const FRAME_TOKEN_TYPE: Guid = guid("830a0f35-db84-4171-a804-59b206499b18");
const VIEWPORT_HANDLE_TYPE: Guid = guid("171b6435-9b3c-4fc8-9994-fbe52569aaa4");
const RESOURCE_TAG_TYPE: Guid = guid("4c6a5aad-b445-496c-87ff-1af3845be653");
const CONSTANTS_TYPE: Guid = guid("dcd35ad7-4e4a-4bad-a90c-e0c49eb23afe");
const DLSS_OPTIONS_TYPE: Guid = guid("6ac826e4-4c61-4101-a92d-638d421057b8");
const DLSS_D_OPTIONS_TYPE: Guid = guid("0ad87504-774e-4bf3-9633-a44d1f7f9cb8");
const DLSS_G_OPTIONS_TYPE: Guid = guid("fac5f1cb-2dfd-4f36-a1e6-3a9e865256c5");

static REQUIRED_DLSS_TAGS: [u32; 4] = [
    K_BUFFER_TYPE_DEPTH,
    K_BUFFER_TYPE_MOTION_VECTORS,
    K_BUFFER_TYPE_SCALING_INPUT_COLOR,
    K_BUFFER_TYPE_SCALING_OUTPUT_COLOR,
];

static REQUIRED_DLSS_RR_TAGS: [u32; 8] = [
    K_BUFFER_TYPE_DEPTH,
    K_BUFFER_TYPE_MOTION_VECTORS,
    K_BUFFER_TYPE_SCALING_INPUT_COLOR,
    K_BUFFER_TYPE_SCALING_OUTPUT_COLOR,
    K_BUFFER_TYPE_ALBEDO,
    K_BUFFER_TYPE_SPECULAR_ALBEDO,
    K_BUFFER_TYPE_NORMALS,
    K_BUFFER_TYPE_ROUGHNESS,
];

static REQUIRED_DLSS_G_TAGS: [u32; 2] = [K_BUFFER_TYPE_DEPTH, K_BUFFER_TYPE_MOTION_VECTORS];

pub static EXPORTS: &[crate::Export] = exports![
    slInit, slShutdown, slIsFeatureSupported, slIsFeatureLoaded, slSetFeatureLoaded, slEvaluateFeature,
    slAllocateResources, slFreeResources, slSetTag, slGetFeatureRequirements, slGetFeatureVersion,
    slUpgradeInterface, slSetConstants, slGetNativeInterface, slGetFeatureFunction, slGetNewFrameToken,
    slSetD3DDevice;
    "CreateDXGIFactory" => crate::dxgi::CreateDXGIFactory,
    "CreateDXGIFactory1" => crate::dxgi::CreateDXGIFactory1,
    "CreateDXGIFactory2" => crate::dxgi::CreateDXGIFactory2,
    "DXGIGetDebugInterface1" => crate::dxgi::DXGIGetDebugInterface1,
    "D3D12CreateDevice" => crate::d3d12::D3D12CreateDevice,
    "D3D12GetDebugInterface" => crate::d3d12::D3D12GetDebugInterface,
    "D3D12SerializeRootSignature" => crate::d3d12::D3D12SerializeRootSignature,
    "D3D12SerializeVersionedRootSignature" => crate::d3d12::D3D12SerializeVersionedRootSignature,
    "D3D12CreateRootSignatureDeserializer" => crate::d3d12::D3D12CreateRootSignatureDeserializer,
    "D3D12CreateVersionedRootSignatureDeserializer" => crate::d3d12::D3D12CreateVersionedRootSignatureDeserializer,
    "D3D12EnableExperimentalFeatures" => crate::d3d12::D3D12EnableExperimentalFeatures,
];

// ---------------------------------------------------------------------------
// Win64 ABI structures (`sl_struct.h`, `sl_core_types.h`, `sl_consts.h`, `sl_dlss.h`)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct SlBaseStructure {
    next: *const SlBaseStructure,
    struct_type: Guid,
    struct_version: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SlVersion {
    major: u32,
    minor: u32,
    build: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SlExtent {
    top: u32,
    left: u32,
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SlViewportHandle {
    base: SlBaseStructure,
    value: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SlResource {
    base: SlBaseStructure,
    res_type: u8,
    _pad0: [u8; 7],
    native: *mut c_void,
    memory: *mut c_void,
    view: *mut c_void,
    state: u32,
    width: u32,
    height: u32,
    native_format: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SlResourceTag {
    base: SlBaseStructure,
    resource: *const SlResource,
    buf_type: u32,
    lifecycle: u32,
    extent: SlExtent,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SlPreferencesPrefix {
    base: SlBaseStructure,
    show_console: u8,
    _pad0: [u8; 3],
    log_level: u32,
    paths_to_plugins: *const *const u16,
    num_paths_to_plugins: u32,
    _pad1: u32,
    path_to_logs_and_data: *const u16,
    allocate_callback: *const c_void,
    release_callback: *const c_void,
    log_message_callback: *const c_void,
    flags: u64,
    features_to_load: *const u32,
    num_features_to_load: u32,
    application_id: u32,
    engine: u32,
    _pad2: u32,
    engine_version: *const c_char,
    project_id: *const c_char,
    render_api: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SlDlssOptionsV1 {
    base: SlBaseStructure,
    mode: u32,
    output_width: u32,
    output_height: u32,
    sharpness: f32,
    pre_exposure: f32,
    exposure_scale: f32,
    color_buffers_hdr: u8,
    indicator_invert_axis_x: u8,
    indicator_invert_axis_y: u8,
    _pad0: u8,
    dlaa_preset: u32,
    quality_preset: u32,
    balanced_preset: u32,
    performance_preset: u32,
    ultra_performance_preset: u32,
    ultra_quality_preset: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SlDlssOptimalSettings {
    base: SlBaseStructure,
    optimal_render_width: u32,
    optimal_render_height: u32,
    optimal_sharpness: f32,
    render_width_min: u32,
    render_height_min: u32,
    render_width_max: u32,
    render_height_max: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SlDlssState {
    base: SlBaseStructure,
    estimated_vram_usage_in_bytes: u64,
}

/// `sl::DLSSDOptions` (`sl_dlss_d.h`, `kStructVersion3`).
#[repr(C)]
#[derive(Clone, Copy)]
struct SlDlssDOptionsV1 {
    base: SlBaseStructure,
    mode: u32,
    output_width: u32,
    output_height: u32,
    sharpness: f32,
    pre_exposure: f32,
    exposure_scale: f32,
    color_buffers_hdr: u8,
    indicator_invert_axis_x: u8,
    indicator_invert_axis_y: u8,
    _pad0: u8,
    normal_roughness_mode: u32,
    world_to_camera_view: [f32; 16],
    camera_view_to_world: [f32; 16],
    alpha_upscaling_enabled: u8,
    _pad1: [u8; 3],
    dlaa_preset: u32,
    quality_preset: u32,
    balanced_preset: u32,
    performance_preset: u32,
    ultra_performance_preset: u32,
    ultra_quality_preset: u32,
}

/// `sl::DLSSDOptimalSettings` (`sl_dlss_d.h`, `kStructVersion1`).
#[repr(C)]
#[derive(Clone, Copy)]
struct SlDlssDOptimalSettings {
    base: SlBaseStructure,
    optimal_render_width: u32,
    optimal_render_height: u32,
    optimal_sharpness: f32,
    render_width_min: u32,
    render_height_min: u32,
    render_width_max: u32,
    render_height_max: u32,
}

/// `sl::DLSSDState` (`sl_dlss_d.h`, `kStructVersion1`).
#[repr(C)]
#[derive(Clone, Copy)]
struct SlDlssDState {
    base: SlBaseStructure,
    estimated_vram_usage_in_bytes: u64,
}

/// `sl::DLSSGOptions` (`sl_dlss_g.h`, `kStructVersion5`).
#[repr(C)]
#[derive(Clone, Copy)]
struct SlDlssGOptionsV1 {
    base: SlBaseStructure,
    mode: u32,
    num_frames_to_generate: u32,
    flags: u32,
    dynamic_res_width: u32,
    dynamic_res_height: u32,
    num_back_buffers: u32,
    mvec_depth_width: u32,
    mvec_depth_height: u32,
    color_width: u32,
    color_height: u32,
    color_buffer_format: u32,
    mvec_buffer_format: u32,
    depth_buffer_format: u32,
    hudless_buffer_format: u32,
    ui_buffer_format: u32,
    _pad0: u32,
    on_error_callback: *const c_void,
    b_reserved15: u8,
    _pad1: [u8; 3],
    queue_parallelism_mode: u32,
    enable_user_interface_recomposition: u8,
    _pad2: [u8; 3],
    dynamic_target_frame_rate: f32,
}

/// `sl::DLSSGState` (`sl_dlss_g.h`, `kStructVersion4`).
#[repr(C)]
#[derive(Clone, Copy)]
struct SlDlssGState {
    base: SlBaseStructure,
    estimated_vram_usage_in_bytes: u64,
    status: u32,
    min_width_or_height: u32,
    num_frames_actually_presented: u32,
    num_frames_to_generate_max: u32,
    b_reserved4: u8,
    b_is_vsync_support_available: u8,
    _pad0: [u8; 6],
    inputs_processing_completion_fence: *mut c_void,
    last_present_inputs_processing_completion_fence_value: u64,
    b_is_dynamic_mfg_supported: u8,
    _pad1: [u8; 7],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SlConstantsV1 {
    base: SlBaseStructure,
    camera_view_to_clip: [f32; 16],
    clip_to_camera_view: [f32; 16],
    clip_to_lens_clip: [f32; 16],
    clip_to_prev_clip: [f32; 16],
    prev_clip_to_clip: [f32; 16],
    jitter_offset: [f32; 2],
    mvec_scale: [f32; 2],
    camera_pinhole_offset: [f32; 2],
    camera_pos: [f32; 3],
    camera_up: [f32; 3],
    camera_right: [f32; 3],
    camera_fwd: [f32; 3],
    camera_near: f32,
    camera_far: f32,
    camera_fov: f32,
    camera_aspect_ratio: f32,
    motion_vectors_invalid_value: f32,
    depth_inverted: u8,
    camera_motion_included: u8,
    motion_vectors_3d: u8,
    reset: u8,
    orthographic_projection: u8,
    motion_vectors_dilated: u8,
    motion_vectors_jittered: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SlFeatureRequirementsPrefix {
    base: SlBaseStructure,
    flags: u32,
    max_num_cpu_threads: u32,
    max_num_viewports: u32,
    num_required_tags: u32,
    required_tags: *const u32,
    os_version_detected: SlVersion,
    os_version_required: SlVersion,
    driver_version_detected: SlVersion,
    driver_version_required: SlVersion,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SlFeatureVersion {
    base: SlBaseStructure,
    version_sl: SlVersion,
    version_ngx: SlVersion,
}

const _: () = {
    assert!(std::mem::size_of::<SlBaseStructure>() == 0x20);
    assert!(std::mem::offset_of!(SlViewportHandle, value) == 0x20);
    assert!(std::mem::offset_of!(SlResource, native) == 0x28);
    assert!(std::mem::offset_of!(SlResource, width) == 0x44);
    assert!(std::mem::offset_of!(SlResourceTag, resource) == 0x20);
    assert!(std::mem::offset_of!(SlResourceTag, buf_type) == 0x28);
    assert!(std::mem::offset_of!(SlResourceTag, extent) == 0x30);
    assert!(std::mem::size_of::<SlResourceTag>() == 0x40);
    assert!(std::mem::offset_of!(SlPreferencesPrefix, features_to_load) == 0x60);
    assert!(std::mem::offset_of!(SlPreferencesPrefix, render_api) == 0x88);
    assert!(std::mem::offset_of!(SlDlssOptionsV1, mode) == 0x20);
    assert!(std::mem::offset_of!(SlDlssOptionsV1, color_buffers_hdr) == 0x38);
    assert!(std::mem::offset_of!(SlDlssOptionsV1, dlaa_preset) == 0x3C);
    assert!(std::mem::offset_of!(SlDlssOptionsV1, ultra_quality_preset) == 0x50);
    assert!(std::mem::size_of::<SlDlssOptionsV1>() == 0x58);
    assert!(std::mem::offset_of!(SlDlssOptimalSettings, optimal_render_width) == 0x20);
    assert!(std::mem::offset_of!(SlDlssState, estimated_vram_usage_in_bytes) == 0x20);
    assert!(std::mem::size_of::<SlDlssDOptionsV1>() == 0xE0);
    assert!(std::mem::offset_of!(SlDlssDOptionsV1, color_buffers_hdr) == 0x38);
    assert!(std::mem::offset_of!(SlDlssDOptionsV1, normal_roughness_mode) == 0x3C);
    assert!(std::mem::offset_of!(SlDlssDOptionsV1, world_to_camera_view) == 0x40);
    assert!(std::mem::offset_of!(SlDlssDOptionsV1, camera_view_to_world) == 0x80);
    assert!(std::mem::offset_of!(SlDlssDOptionsV1, alpha_upscaling_enabled) == 0xC0);
    assert!(std::mem::offset_of!(SlDlssDOptionsV1, dlaa_preset) == 0xC4);
    assert!(std::mem::offset_of!(SlDlssDOptionsV1, ultra_quality_preset) == 0xD8);
    assert!(std::mem::size_of::<SlDlssDOptimalSettings>() == 0x40);
    assert!(std::mem::offset_of!(SlDlssDOptimalSettings, optimal_render_width) == 0x20);
    assert!(std::mem::size_of::<SlDlssDState>() == 0x28);
    assert!(std::mem::offset_of!(SlDlssDState, estimated_vram_usage_in_bytes) == 0x20);
    assert!(std::mem::size_of::<SlDlssGOptionsV1>() == 0x78);
    assert!(std::mem::offset_of!(SlDlssGOptionsV1, mode) == 0x20);
    assert!(std::mem::offset_of!(SlDlssGOptionsV1, flags) == 0x28);
    assert!(std::mem::offset_of!(SlDlssGOptionsV1, color_height) == 0x44);
    assert!(std::mem::offset_of!(SlDlssGOptionsV1, on_error_callback) == 0x60);
    assert!(std::mem::offset_of!(SlDlssGOptionsV1, b_reserved15) == 0x68);
    assert!(std::mem::offset_of!(SlDlssGOptionsV1, queue_parallelism_mode) == 0x6C);
    assert!(std::mem::offset_of!(SlDlssGOptionsV1, enable_user_interface_recomposition) == 0x70);
    assert!(std::mem::offset_of!(SlDlssGOptionsV1, dynamic_target_frame_rate) == 0x74);
    assert!(std::mem::size_of::<SlDlssGState>() == 0x58);
    assert!(std::mem::offset_of!(SlDlssGState, estimated_vram_usage_in_bytes) == 0x20);
    assert!(std::mem::offset_of!(SlDlssGState, status) == 0x28);
    assert!(std::mem::offset_of!(SlDlssGState, num_frames_to_generate_max) == 0x34);
    assert!(std::mem::offset_of!(SlDlssGState, b_reserved4) == 0x38);
    assert!(std::mem::offset_of!(SlDlssGState, b_is_vsync_support_available) == 0x39);
    assert!(std::mem::offset_of!(SlDlssGState, inputs_processing_completion_fence) == 0x40);
    assert!(std::mem::offset_of!(SlDlssGState, last_present_inputs_processing_completion_fence_value) == 0x48);
    assert!(std::mem::offset_of!(SlDlssGState, b_is_dynamic_mfg_supported) == 0x50);
    assert!(std::mem::offset_of!(SlConstantsV1, jitter_offset) == 0x160);
    assert!(std::mem::offset_of!(SlConstantsV1, mvec_scale) == 0x168);
    assert!(std::mem::offset_of!(SlConstantsV1, depth_inverted) == 0x1BC);
    assert!(std::mem::offset_of!(SlConstantsV1, reset) == 0x1BF);
    assert!(std::mem::offset_of!(SlConstantsV1, motion_vectors_jittered) == 0x1C2);
    assert!(std::mem::offset_of!(SlFeatureRequirementsPrefix, required_tags) == 0x30);
    assert!(std::mem::offset_of!(SlFeatureVersion, version_ngx) == 0x2C);
};

// ---------------------------------------------------------------------------
// Internal runtime state for kFeatureDLSS
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct TaggedBuf {
    native: usize,
    res_size: [u32; 2],
    extent: SlExtent,
    lifecycle: u32,
    present_epoch: u32,
}

/// Owned D3D12 snapshot texture allocated by `slSetTag` for `eOnlyValidNow` volatile inputs.
struct OwnedSnapshot(*mut c_void);

unsafe impl Send for OwnedSnapshot {}

impl Drop for OwnedSnapshot {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { crate::d3d12::cmdlist::release_resource_iface(self.0) };
        }
    }
}

/// 3-slot ring of reusable snapshot textures per `(viewport, buffer_type)` so pipelined
/// frames in flight do not overwrite an earlier frame's volatile snapshot before GPU execution.
#[derive(Default)]
struct SnapshotRing {
    slots: [Option<OwnedSnapshot>; 3],
    next: usize,
}

impl SnapshotRing {
    fn take_next(&mut self) -> (usize, Option<*mut c_void>) {
        let idx = self.next % self.slots.len();
        self.next = (idx + 1) % self.slots.len();
        let raw = self.slots[idx].take().map(|mut s| {
            let p = s.0;
            s.0 = std::ptr::null_mut();
            p
        });
        (idx, raw)
    }

    fn put_back(&mut self, idx: usize, raw: Option<*mut c_void>) {
        self.slots[idx] = raw.filter(|p| !p.is_null()).map(OwnedSnapshot);
    }
}

#[derive(Clone, Copy)]
struct DlssOpts {
    mode: u32,
    output_width: u32,
    output_height: u32,
    pre_exposure: f32,
    exposure_scale: f32,
    color_buffers_hdr: bool,
    use_auto_exposure: bool,
    alpha_upscaling_enabled: bool,
    render_preset: u32,
}

impl Default for DlssOpts {
    fn default() -> Self {
        Self {
            mode: 3, // eMaxQuality
            output_width: 0,
            output_height: 0,
            pre_exposure: 1.0,
            exposure_scale: 1.0,
            color_buffers_hdr: true,
            use_auto_exposure: false,
            alpha_upscaling_enabled: false,
            render_preset: 0,
        }
    }
}

/// Parsed `sl::DLSSDOptions` (DLSS Ray Reconstruction / DLSS 4.5 presets).
#[derive(Clone, Copy)]
struct DlssDOpts {
    mode: u32,
    output_width: u32,
    output_height: u32,
    pre_exposure: f32,
    exposure_scale: f32,
    color_buffers_hdr: bool,
    normal_roughness_mode: u32,
    world_to_camera_view: [f32; 16],
    camera_view_to_world: [f32; 16],
    alpha_upscaling_enabled: bool,
    render_preset: u32,
}

impl Default for DlssDOpts {
    fn default() -> Self {
        Self {
            mode: 3, // eMaxQuality
            output_width: 0,
            output_height: 0,
            pre_exposure: 1.0,
            exposure_scale: 1.0,
            color_buffers_hdr: true,
            normal_roughness_mode: 0,
            world_to_camera_view: identity_matrix(),
            camera_view_to_world: identity_matrix(),
            alpha_upscaling_enabled: false,
            render_preset: 0,
        }
    }
}

/// Parsed `sl::DLSSGOptions` (DLSS Frame Generation / DLSS 4.5 dynamic MFG).
#[derive(Clone, Copy)]
struct DlssGOpts {
    mode: u32,
    num_frames_to_generate: u32,
    flags: u32,
    dynamic_res_width: u32,
    dynamic_res_height: u32,
    num_back_buffers: u32,
    mvec_depth_width: u32,
    mvec_depth_height: u32,
    color_width: u32,
    color_height: u32,
    enable_user_interface_recomposition: bool,
    dynamic_target_frame_rate: f32,
}

impl Default for DlssGOpts {
    fn default() -> Self {
        Self {
            mode: 0, // eOff
            num_frames_to_generate: 1,
            flags: 0,
            dynamic_res_width: 0,
            dynamic_res_height: 0,
            num_back_buffers: 0,
            mvec_depth_width: 0,
            mvec_depth_height: 0,
            color_width: 0,
            color_height: 0,
            enable_user_interface_recomposition: false,
            dynamic_target_frame_rate: 0.0,
        }
    }
}

fn identity_matrix() -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}

#[derive(Clone, Copy)]
struct SlConsts {
    camera_view_to_clip: [f32; 16],
    clip_to_camera_view: [f32; 16],
    clip_to_lens_clip: [f32; 16],
    clip_to_prev_clip: [f32; 16],
    prev_clip_to_clip: [f32; 16],
    jitter_offset: [f32; 2],
    mvec_scale: [f32; 2],
    camera_pinhole_offset: [f32; 2],
    camera_pos: [f32; 3],
    camera_up: [f32; 3],
    camera_right: [f32; 3],
    camera_fwd: [f32; 3],
    motion_vectors_invalid_value: f32,
    depth_inverted: bool,
    camera_motion_included: Option<bool>,
    reset: bool,
    orthographic_projection: bool,
    motion_vectors_dilated: bool,
    motion_vectors_jittered: bool,
    camera_near: f32,
    camera_far: f32,
    camera_fov: f32,
    camera_aspect_ratio: f32,
    camera_near_opt: Option<f32>,
    camera_far_opt: Option<f32>,
    camera_fov_deg: Option<f32>,
}

impl Default for SlConsts {
    fn default() -> Self {
        Self {
            camera_view_to_clip: identity_matrix(),
            clip_to_camera_view: identity_matrix(),
            clip_to_lens_clip: identity_matrix(),
            clip_to_prev_clip: identity_matrix(),
            prev_clip_to_clip: identity_matrix(),
            jitter_offset: [0.0; 2],
            mvec_scale: [f32::NAN; 2],
            camera_pinhole_offset: [0.0; 2],
            camera_pos: [0.0; 3],
            camera_up: [0.0, 1.0, 0.0],
            camera_right: [1.0, 0.0, 0.0],
            camera_fwd: [0.0, 0.0, 1.0],
            motion_vectors_invalid_value: 0.0,
            depth_inverted: false,
            camera_motion_included: None,
            reset: false,
            orthographic_projection: false,
            motion_vectors_dilated: false,
            motion_vectors_jittered: false,
            camera_near: 0.1,
            camera_far: 1000.0,
            camera_fov: 60.0,
            camera_aspect_ratio: 16.0 / 9.0,
            camera_near_opt: None,
            camera_far_opt: None,
            camera_fov_deg: None,
        }
    }
}

#[derive(Default)]
struct ViewportState {
    opts: DlssOpts,
    dlssd_opts: DlssDOpts,
    dlssg_opts: DlssGOpts,
    tags: HashMap<u32, TaggedBuf>,
    /// Extra tags snapshotted during `slEvaluateFeature(DLSS)` when a caller
    /// marked `DEPTH`/`MOTION_VECTORS` as `eValidUntilEvaluate` while DLSS-G
    /// needs them at `Present`.
    fg_tags: HashMap<u32, TaggedBuf>,
    volatile_snapshots: HashMap<u32, SnapshotRing>,
    consts_by_frame: HashMap<u32, SlConsts>,
    latest_consts: Option<SlConsts>,
    latest_frame_idx: u32,
    first_eval: bool,
    fg_first_present: bool,
    /// Swapchain currently associated with this viewport for present-time DLSS-G
    /// (prevents a second swapchain from hijacking this viewport's history).
    fg_swapchain_id: Option<u64>,
    fg_presented_since_query: u32,
    logged_first_eval: bool,
    logged_first_present_fg: bool,
    logged_sr_opts: bool,
    logged_rr_opts: bool,
    logged_sr_fallback: bool,
    logged_rr_fallback: bool,
    last_dlssg_ns: u64,
}

struct SlState {
    render_api: u32,
    dlss_loaded: bool,
    dlss_g_loaded: bool,
    dlss_rr_loaded: bool,
    reflex_loaded: bool,
    pcl_loaded: bool,
    viewports: HashMap<u32, ViewportState>,
}

impl Default for SlState {
    fn default() -> Self {
        Self {
            render_api: RENDER_API_D3D12,
            dlss_loaded: true,
            dlss_g_loaded: true,
            dlss_rr_loaded: true,
            reflex_loaded: true,
            pcl_loaded: true,
            viewports: HashMap::new(),
        }
    }
}

static HAS_ACTIVE_DLSSG: AtomicBool = AtomicBool::new(false);
static DLSSG_FRAME_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Lock-free fast-path check called by `d3d12::swapchain::Present`.
#[inline]
pub(crate) fn has_active_dlssg() -> bool {
    HAS_ACTIVE_DLSSG.load(Ordering::Acquire)
}

fn refresh_active_dlssg(st: &SlState) {
    let active = st.dlss_g_loaded
        && st
            .viewports
            .values()
            .any(|v| v.dlssg_opts.mode != 0);
    HAS_ACTIVE_DLSSG.store(active, Ordering::Release);
}

/// Namespace tag separating Streamline viewport temporal-scaler histories from
/// other upscaler bridges (`0` = shared default context).
const STREAMLINE_CONTEXT_TAG: u64 = 0x534C_0000_0000_0000;
/// Separate history namespace for `kFeatureDLSS_G` frame interpolators.
const STREAMLINE_FG_CONTEXT_TAG: u64 = 0x534C_4700_0000_0000;

#[inline]
fn streamline_context_id(vp_id: u32) -> u64 {
    STREAMLINE_CONTEXT_TAG | (vp_id as u64)
}

#[inline]
fn streamline_fg_context_id(vp_id: u32) -> u64 {
    STREAMLINE_FG_CONTEXT_TAG | (vp_id as u64)
}

static STATE: OnceLock<Mutex<SlState>> = OnceLock::new();

fn state() -> &'static Mutex<SlState> {
    STATE.get_or_init(|| Mutex::new(SlState::default()))
}

/// Snapshot of an active `kFeatureDLSS_G` viewport's tags and constants taken
/// right before `IDXGISwapChain::Present` submits the real back buffer.
pub(crate) struct PresentDlssgJob {
    pub vp_id: u32,
    pub num_frames_to_generate: u32,
    pub use_real_dll: bool,
    pub log_first: bool,
    pub dll_inputs: crate::dlssg_host::DlssgEvalInputs,
    pub mfx_desc: Option<crate::d3d12::cmdlist::FrameInterpolateDesc>,
}

fn to_subrect(b: Option<TaggedBuf>) -> crate::dlssg_host::Subrect {
    match b {
        Some(t) => crate::dlssg_host::Subrect {
            left: t.extent.left,
            top: t.extent.top,
            width: t.extent.width,
            height: t.extent.height,
        },
        None => Default::default(),
    }
}

/// Clear any present-time DLSS-G viewport association pinned to `swapchain_id`.
pub(crate) fn on_swapchain_destroyed(swapchain_id: u64) {
    let Some(m) = STATE.get() else {
        return;
    };
    let mut st = m.lock().unwrap_or_else(|e| e.into_inner());
    for v in st.viewports.values_mut() {
        if v.fg_swapchain_id == Some(swapchain_id) {
            v.fg_swapchain_id = None;
        }
    }
}

/// Select the enabled DLSS-G viewport belonging to `swapchain_id` / `bb_addr`.
///
/// 1. Prefer a unique enabled viewport whose active `kBufferTypeBackbuffer` tag
///    explicitly names `bb_addr` (viewports tagged with a different non-null
///    backbuffer are never eligible).
/// 2. Otherwise, because Streamline permits omitting `kBufferTypeBackbuffer` or
///    passing a null resource pointer when attached to a single swapchain, pick
///    a unique enabled untagged viewport only if it is already pinned to
///    `swapchain_id` or `sole_swapchain` is true — never guessing across
///    multiple swapchains or multiple untagged viewports.
fn select_present_dlssg_viewport(
    viewports: &HashMap<u32, ViewportState>,
    bb_addr: usize,
    cur_epoch: u32,
    swapchain_id: u64,
    sole_swapchain: bool,
) -> Option<u32> {
    let mut exact: Option<u32> = None;
    let mut exact_count = 0usize;
    let mut untagged: Option<u32> = None;
    let mut untagged_count = 0usize;
    for (&vp_id, v) in viewports {
        if v.dlssg_opts.mode == 0 {
            continue;
        }
        let tagged_bb = v
            .tags
            .get(&K_BUFFER_TYPE_BACKBUFFER)
            .filter(|b| b.lifecycle == LIFECYCLE_VALID_UNTIL_EVALUATE || b.present_epoch == cur_epoch)
            .copied()
            .or_else(|| v.fg_tags.get(&K_BUFFER_TYPE_BACKBUFFER).copied())
            .filter(|b| b.native != 0);
        if let Some(bb) = tagged_bb {
            if bb.native == bb_addr {
                exact = Some(vp_id);
                exact_count += 1;
            }
            continue;
        }
        let matches_sc = match v.fg_swapchain_id {
            Some(id) => id == swapchain_id,
            None => sole_swapchain,
        };
        if matches_sc {
            untagged = Some(vp_id);
            untagged_count += 1;
        }
    }
    if exact_count > 0 {
        return (exact_count == 1).then_some(exact?);
    }
    (untagged_count == 1).then_some(untagged?)
}

/// Inspect active viewports for `kFeatureDLSS_G` with `mode != eOff` and build
/// a present-time interpolation job for `backbuffer`. Returns `None` when
/// DLSS-G is off, no unique matching viewport exists, or required depth/motion
/// tags were not supplied this frame.
pub(crate) unsafe fn take_present_dlssg_job(
    backbuffer: *mut c_void,
    bb_w: u32,
    bb_h: u32,
    bb_fmt: u32,
    swapchain_id: u64,
    sole_swapchain: bool,
) -> Option<PresentDlssgJob> {
    if !has_active_dlssg() || backbuffer.is_null() || bb_w == 0 || bb_h == 0 {
        return None;
    }
    let m = STATE.get()?;
    let now_ns = crate::hitch::now_ns();
    let cur_epoch = crate::present::present_count();
    let mut st = m.lock().unwrap_or_else(|e| e.into_inner());
    if !st.dlss_g_loaded {
        return None;
    }
    let vp_id = select_present_dlssg_viewport(
        &st.viewports,
        backbuffer as usize,
        cur_epoch,
        swapchain_id,
        sole_swapchain,
    )?;
    let entry = st.viewports.get_mut(&vp_id)?;
    let opts_g = entry.dlssg_opts;
    let consts = entry.latest_consts.unwrap_or_default();
    let get_tag = |btype: u32| -> Option<TaggedBuf> {
        entry
            .tags
            .get(&btype)
            .filter(|b| b.lifecycle == LIFECYCLE_VALID_UNTIL_EVALUATE || b.present_epoch == cur_epoch)
            .copied()
            .or_else(|| entry.fg_tags.get(&btype).copied())
    };
    let hudless = get_tag(K_BUFFER_TYPE_HUDLESS_COLOR);
    let ui = get_tag(K_BUFFER_TYPE_UI_COLOR_AND_ALPHA).or_else(|| get_tag(K_BUFFER_TYPE_UI_ALPHA));
    let depth = get_tag(K_BUFFER_TYPE_DEPTH).or_else(|| get_tag(K_BUFFER_TYPE_LINEAR_DEPTH));
    let mvec = get_tag(K_BUFFER_TYPE_MOTION_VECTORS);
    let distortion = get_tag(K_BUFFER_TYPE_BIDIRECTIONAL_DISTORTION);
    let tagged_bb = get_tag(K_BUFFER_TYPE_BACKBUFFER);
    let (Some(depth), Some(mvec)) = (depth, mvec) else {
        static LOGGED_MISSING: AtomicBool = AtomicBool::new(false);
        if !LOGGED_MISSING.swap(true, Ordering::Relaxed) {
            log::info!(
                target: "d3d",
                "dlssg present hook: vp={vp_id} mode={} waiting for tags (depth={}, mv={}, hudless={}, ui={})",
                opts_g.mode,
                depth.is_some(),
                mvec.is_some(),
                hudless.is_some(),
                ui.is_some(),
            );
        }
        return None;
    };
    if !crate::d3d12::cmdlist::is_valid_resource(depth.native as *mut c_void)
        || !crate::d3d12::cmdlist::is_valid_resource(mvec.native as *mut c_void)
    {
        return None;
    }
    let first = entry.fg_first_present;
    entry.fg_first_present = false;
    entry.fg_swapchain_id = Some(swapchain_id);
    let log_first = !entry.logged_first_present_fg;
    entry.logged_first_present_fg = true;
    let prev_ns = entry.last_dlssg_ns;
    entry.last_dlssg_ns = now_ns;
    let frame_id = if entry.latest_frame_idx != 0 {
        entry.latest_frame_idx as u64
    } else {
        DLSSG_FRAME_COUNTER.fetch_add(1, Ordering::Relaxed)
    };
    drop(st);

    let delta_time = if prev_ns != 0 && now_ns > prev_ns {
        (((now_ns - prev_ns) as f64) / 1e9).clamp(1.0 / 240.0, 0.1) as f32
    } else {
        1.0 / 60.0
    };
    let use_real_dll = crate::dlssg_host::is_enabled();
    let max_mfg = crate::dlssg_host::max_frames_to_generate().min(3);
    let mult_over = crate::dlssg_host::multiplier_override();
    let num_frames = if use_real_dll && mult_over >= 2 {
        (mult_over - 1).clamp(1, max_mfg)
    } else {
        opts_g.num_frames_to_generate.clamp(1, max_mfg)
    };
    let depth_size = crate::d3d12::cmdlist::resource_dimensions(depth.native as *mut c_void)
        .unwrap_or(depth.res_size);
    let mvecs_size = crate::d3d12::cmdlist::resource_dimensions(mvec.native as *mut c_void)
        .unwrap_or(mvec.res_size);
    let mv_scale_uv = [
        if consts.mvec_scale[0].is_finite() { consts.mvec_scale[0] } else { 1.0 },
        if consts.mvec_scale[1].is_finite() { consts.mvec_scale[1] } else { 1.0 },
    ];
    let color_fmt = hudless
        .map(|h| crate::d3d12::cmdlist::resource_format(h.native as *mut c_void))
        .filter(|&f| f != 0)
        .unwrap_or(bb_fmt);
    let is_hdr = matches!(color_fmt, 10 | 26); // R16G16B16A16_FLOAT / R11G11B10_FLOAT
    let dynamic_res = dlssg_dynamic_res(opts_g);
    let dll_inputs = crate::dlssg_host::DlssgEvalInputs {
        vp_id,
        frame_id,
        width: bb_w,
        height: bb_h,
        backbuffer_format: bb_fmt,
        is_hdr,
        dynamic_res,
        backbuffer,
        hudless: tagged_ptr(hudless),
        ui: tagged_ptr(ui),
        depth: depth.native as *mut c_void,
        mvecs: mvec.native as *mut c_void,
        backbuffer_rect: to_subrect(tagged_bb),
        hudless_rect: to_subrect(hudless),
        ui_rect: to_subrect(ui),
        depth_rect: to_subrect(Some(depth)),
        mvecs_rect: to_subrect(Some(mvec)),
        mvecs_size,
        depth_size,
        camera: crate::dlssg_host::DlssgCamera {
            view_to_clip: consts.camera_view_to_clip,
            clip_to_view: consts.clip_to_camera_view,
            clip_to_lens: consts.clip_to_lens_clip,
            clip_to_prev: consts.clip_to_prev_clip,
            prev_to_clip: consts.prev_clip_to_clip,
            pos: consts.camera_pos,
            up: consts.camera_up,
            right: consts.camera_right,
            fwd: consts.camera_fwd,
            pinhole_offset: consts.camera_pinhole_offset,
            jitter: consts.jitter_offset,
            mvec_scale_uv: mv_scale_uv,
            mvec_invalid_value: consts.motion_vectors_invalid_value,
            near: consts.camera_near,
            far: consts.camera_far,
            fov: consts.camera_fov,
            aspect: consts.camera_aspect_ratio,
            depth_inverted: consts.depth_inverted,
            camera_motion_included: consts.camera_motion_included.unwrap_or(true),
            mvec_dilated: consts.motion_vectors_dilated,
            ortho: consts.orthographic_projection,
            reset: consts.reset || first,
        },
    };
    let bb_tag = TaggedBuf {
        native: backbuffer as usize,
        res_size: [bb_w, bb_h],
        extent: SlExtent { left: 0, top: 0, width: bb_w, height: bb_h },
        lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
        present_epoch: cur_epoch,
    };
    let color_in = hudless.unwrap_or(bb_tag);
    let mfx_desc = if !use_real_dll && crate::d3d12::cmdlist::frame_interpolate_enabled() {
        Some(build_dlssg_desc(
            vp_id,
            color_in,
            bb_tag,
            depth,
            mvec,
            ui,
            distortion,
            hudless.is_some(),
            opts_g,
            consts,
            first || prev_ns == 0,
            delta_time,
            |p| crate::d3d12::cmdlist::resource_dimensions(p as *mut c_void),
        ))
    } else {
        None
    };
    Some(PresentDlssgJob {
        vp_id,
        num_frames_to_generate: num_frames,
        use_real_dll,
        log_first,
        dll_inputs,
        mfx_desc,
    })
}

/// Record how many frames (generated + real) were presented for `vp_id`.
pub(crate) fn record_dlssg_presented(vp_id: u32, count: u32) {
    let Some(m) = STATE.get() else {
        return;
    };
    let mut st = m.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = st.viewports.get_mut(&vp_id) {
        entry.fg_presented_since_query = entry.fg_presented_since_query.saturating_add(count);
    }
}

/// Expire frame/present-scoped Streamline global resource tags when a swapchain
/// frame finishes presenting (`crate::present::on_present_with_sync`).
///
/// Snapshot backing rings (`volatile_snapshots`) stay pooled for reuse across
/// frames until `slFreeResources` / `slShutdown` or an explicit null untag.
pub(crate) fn on_present() {
    let Some(m) = STATE.get() else {
        return;
    };
    let mut st = m.lock().unwrap_or_else(|e| e.into_inner());
    for entry in st.viewports.values_mut() {
        entry.tags.retain(|_, b| {
            !matches!(
                b.lifecycle,
                LIFECYCLE_ONLY_VALID_NOW | LIFECYCLE_VALID_UNTIL_PRESENT
            )
        });
        entry.fg_tags.clear();
    }
}

#[inline]
fn is_valid_sl_float(v: f32) -> bool {
    // `sl::INVALID_FLOAT` is `FLT_MAX` (~3.4e38), which passes `is_finite()`.
    v.is_finite() && v.abs() < 1e30
}

fn dlss_supported_for_api(render_api: u32) -> bool {
    render_api == RENDER_API_D3D12
}

/// True for Streamline features backed by this builtin's MetalFX bridges on D3D12:
/// DLSS Super Resolution (0), DLSS Frame Generation (1000), DLSS Ray Reconstruction (1001).
fn feature_supported_for_api(feature: u32, render_api: u32) -> bool {
    if !dlss_supported_for_api(render_api) {
        return false;
    }
    match feature {
        K_FEATURE_DLSS | K_FEATURE_DLSS_G | K_FEATURE_DLSS_RR => true,
        // Expose Reflex and PCL (backed by `nvapi64`) when the real DLSS-G host
        // is enabled, since Streamline games require Reflex/PCL for DLSS-G.
        K_FEATURE_REFLEX | K_FEATURE_PCL => crate::dlssg_host::is_enabled(),
        _ => false,
    }
}

fn dlss_feature_loaded(st: &SlState, feature: u32) -> Option<bool> {
    match feature {
        K_FEATURE_DLSS => Some(st.dlss_loaded),
        K_FEATURE_DLSS_G => Some(st.dlss_g_loaded),
        K_FEATURE_DLSS_RR => Some(st.dlss_rr_loaded),
        K_FEATURE_REFLEX if crate::dlssg_host::is_enabled() => Some(st.reflex_loaded),
        K_FEATURE_PCL if crate::dlssg_host::is_enabled() => Some(st.pcl_loaded),
        _ => None,
    }
}

fn dlss_mode_scale(mode: u32) -> Option<f32> {
    match mode {
        0 => None,        // eOff
        1 => Some(2.0),   // eMaxPerformance (50%)
        2 => Some(1.724), // eBalanced (~58%)
        3 => Some(1.5),   // eMaxQuality (~66.7%)
        4 => Some(3.0),   // eUltraPerformance (~33.3%)
        5 => Some(1.3),   // eUltraQuality (~77%)
        6 => Some(1.0),   // eDLAA (100%)
        _ => Some(1.5),
    }
}

fn compute_optimal_settings(mode: u32, out_w: u32, out_h: u32) -> (u32, u32, u32, u32, u32, u32) {
    let Some(scale) = dlss_mode_scale(mode) else {
        return (0, 0, 0, 0, 0, 0);
    };
    if out_w == 0 || out_h == 0 || out_w == u32::MAX || out_h == u32::MAX {
        return (0, 0, 0, 0, 0, 0);
    }
    let round_dim = |d: u32, s: f32| -> u32 {
        let v = (d as f32 / s).round() as u32;
        v.clamp(1, d)
    };
    let opt_w = round_dim(out_w, scale);
    let opt_h = round_dim(out_h, scale);
    let (min_w, min_h, max_w, max_h) = if mode == 6 {
        // eDLAA runs at native output resolution without dynamic scaling.
        (out_w, out_h, out_w, out_h)
    } else {
        let mw = ((out_w as f32 / 3.0).round() as u32).clamp(1, opt_w);
        let mh = ((out_h as f32 / 3.0).round() as u32).clamp(1, opt_h);
        (mw, mh, out_w, out_h)
    };
    (opt_w, opt_h, min_w, min_h, max_w, max_h)
}

unsafe fn resolve_optimal_settings(
    kind: crate::dlssg_host::NgxKind,
    mode: u32,
    render_preset: u32,
    out_w: u32,
    out_h: u32,
) -> (u32, u32, u32, u32, u32, u32) {
    if mode == 0 || out_w == 0 || out_h == 0 || out_w == u32::MAX || out_h == u32::MAX {
        return (0, 0, 0, 0, 0, 0);
    }
    let use_native_45 = kind == crate::dlssg_host::NgxKind::SuperResolution
        && (crate::d3d12::cmdlist::dlss45_enabled()
            || crate::dlssg_host::try_use_native_dlss45(render_preset));
    if !use_native_45 {
        let pq = mode.saturating_sub(1).min(5) as i32;
        if let Some(bounds) = crate::dlssg_host::query_optimal_settings(kind, pq, out_w, out_h) {
            return bounds;
        }
    }
    compute_optimal_settings(mode, out_w, out_h)
}

unsafe fn read_viewport_id(vp: *const c_void) -> u32 {
    if vp.is_null() {
        return 0;
    }
    let h = std::ptr::read_unaligned(vp as *const SlViewportHandle);
    h.value
}

unsafe fn read_frame_index(frame: *const c_void) -> u32 {
    if frame.is_null() {
        return 0;
    }
    let ft = frame as *const FrameToken;
    // Direct check against our own ring of static tokens avoids re-entering guest code.
    let ring = tokens();
    let base = ring.as_ptr() as usize;
    let end = base + std::mem::size_of_val(ring);
    let p = ft as usize;
    if p >= base && p < end && (p - base) % std::mem::size_of::<FrameToken>() == 0 {
        return (*ft).index.load(Ordering::Acquire);
    }
    0
}

unsafe fn read_dlss_options(ptr: *const c_void) -> DlssOpts {
    let raw = std::ptr::read_unaligned(ptr as *const SlDlssOptionsV1);
    let ver = raw.base.struct_version;
    let use_auto_exposure = if ver >= 2 {
        std::ptr::read_unaligned((ptr as *const u8).add(0x54)) == SL_BOOL_TRUE
    } else {
        false
    };
    let alpha_upscaling_enabled = if ver >= 3 {
        std::ptr::read_unaligned((ptr as *const u8).add(0x55)) == SL_BOOL_TRUE
    } else {
        false
    };
    let render_preset = match raw.mode {
        1 => raw.performance_preset,
        2 => raw.balanced_preset,
        3 => raw.quality_preset,
        4 => raw.ultra_performance_preset,
        5 => raw.ultra_quality_preset,
        6 => raw.dlaa_preset,
        _ => 0,
    };
    DlssOpts {
        mode: raw.mode,
        output_width: if raw.output_width == u32::MAX { 0 } else { raw.output_width },
        output_height: if raw.output_height == u32::MAX { 0 } else { raw.output_height },
        pre_exposure: if is_valid_sl_float(raw.pre_exposure) && raw.pre_exposure > 0.0 {
            raw.pre_exposure
        } else {
            1.0
        },
        exposure_scale: if is_valid_sl_float(raw.exposure_scale) && raw.exposure_scale > 0.0 {
            raw.exposure_scale
        } else {
            1.0
        },
        color_buffers_hdr: raw.color_buffers_hdr != SL_BOOL_FALSE,
        use_auto_exposure,
        alpha_upscaling_enabled,
        render_preset,
    }
}

unsafe fn read_dlssd_options(ptr: *const c_void) -> DlssDOpts {
    // Copy only the versioned prefix so v1/v2 callers are not read past the
    // end of their `DLSSDOptions` allocation (v2 adds `alphaUpscalingEnabled`,
    // v3 adds the six per-mode render presets).
    let base = std::ptr::read_unaligned(ptr as *const SlBaseStructure);
    let ver = base.struct_version.max(1);
    let copy_len = match ver {
        1 => std::mem::offset_of!(SlDlssDOptionsV1, alpha_upscaling_enabled),
        2 => std::mem::offset_of!(SlDlssDOptionsV1, alpha_upscaling_enabled) + 1,
        _ => std::mem::size_of::<SlDlssDOptionsV1>(),
    };
    let mut raw: SlDlssDOptionsV1 = std::mem::zeroed();
    std::ptr::copy_nonoverlapping(
        ptr as *const u8,
        (&mut raw as *mut SlDlssDOptionsV1).cast(),
        copy_len,
    );
    let mut w2c = [0.0f32; 16];
    let mut c2w = [0.0f32; 16];
    for i in 0..16 {
        w2c[i] = if is_valid_sl_float(raw.world_to_camera_view[i]) {
            raw.world_to_camera_view[i]
        } else {
            0.0
        };
        c2w[i] = if is_valid_sl_float(raw.camera_view_to_world[i]) {
            raw.camera_view_to_world[i]
        } else {
            0.0
        };
    }
    DlssDOpts {
        mode: raw.mode,
        output_width: if raw.output_width == u32::MAX { 0 } else { raw.output_width },
        output_height: if raw.output_height == u32::MAX { 0 } else { raw.output_height },
        pre_exposure: if is_valid_sl_float(raw.pre_exposure) && raw.pre_exposure > 0.0 {
            raw.pre_exposure
        } else {
            1.0
        },
        exposure_scale: if is_valid_sl_float(raw.exposure_scale) && raw.exposure_scale > 0.0 {
            raw.exposure_scale
        } else {
            1.0
        },
        color_buffers_hdr: raw.color_buffers_hdr != SL_BOOL_FALSE,
        normal_roughness_mode: raw.normal_roughness_mode,
        world_to_camera_view: w2c,
        camera_view_to_world: c2w,
        alpha_upscaling_enabled: raw.alpha_upscaling_enabled == SL_BOOL_TRUE,
        render_preset: match raw.mode {
            1 => raw.performance_preset,
            2 => raw.balanced_preset,
            3 => raw.quality_preset,
            4 => raw.ultra_performance_preset,
            5 => raw.ultra_quality_preset,
            6 => raw.dlaa_preset,
            _ => 0,
        },
    }
}

unsafe fn read_dlssg_options(ptr: *const c_void) -> DlssGOpts {
    // Copy only the versioned prefix so Streamline 2.7 (v1/v2/v3) callers do
    // not get read past the end of their stack-allocated `DLSSGOptions`.
    let base = std::ptr::read_unaligned(ptr as *const SlBaseStructure);
    let ver = base.struct_version.max(1);
    let copy_len = match ver {
        1 => std::mem::offset_of!(SlDlssGOptionsV1, b_reserved15),
        2 => std::mem::offset_of!(SlDlssGOptionsV1, queue_parallelism_mode),
        3 => std::mem::offset_of!(SlDlssGOptionsV1, enable_user_interface_recomposition),
        4 => std::mem::offset_of!(SlDlssGOptionsV1, dynamic_target_frame_rate),
        _ => std::mem::size_of::<SlDlssGOptionsV1>(),
    };
    let mut raw: SlDlssGOptionsV1 = std::mem::zeroed();
    std::ptr::copy_nonoverlapping(ptr as *const u8, (&mut raw as *mut SlDlssGOptionsV1).cast(), copy_len);
    DlssGOpts {
        mode: raw.mode,
        num_frames_to_generate: if raw.num_frames_to_generate == 0 || raw.num_frames_to_generate > 5 {
            1
        } else {
            raw.num_frames_to_generate
        },
        flags: raw.flags,
        dynamic_res_width: if raw.dynamic_res_width == u32::MAX { 0 } else { raw.dynamic_res_width },
        dynamic_res_height: if raw.dynamic_res_height == u32::MAX { 0 } else { raw.dynamic_res_height },
        num_back_buffers: raw.num_back_buffers,
        mvec_depth_width: raw.mvec_depth_width,
        mvec_depth_height: raw.mvec_depth_height,
        color_width: raw.color_width,
        color_height: raw.color_height,
        enable_user_interface_recomposition: ver >= 4 && raw.enable_user_interface_recomposition == SL_BOOL_TRUE,
        dynamic_target_frame_rate: if ver >= 5
            && is_valid_sl_float(raw.dynamic_target_frame_rate)
            && raw.dynamic_target_frame_rate >= 0.0
        {
            raw.dynamic_target_frame_rate
        } else {
            0.0
        },
    }
}

fn sanitize_mat4(m: [f32; 16]) -> [f32; 16] {
    if m.iter().all(|&v| is_valid_sl_float(v)) {
        m
    } else {
        identity_matrix()
    }
}

fn sanitize_vec3(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    if v.iter().all(|&x| is_valid_sl_float(x)) {
        v
    } else {
        fallback
    }
}

unsafe fn read_sl_constants(ptr: *const c_void) -> SlConsts {
    let raw = std::ptr::read_unaligned(ptr as *const SlConstantsV1);
    let camera_motion_included = match raw.camera_motion_included {
        SL_BOOL_FALSE => Some(false),
        SL_BOOL_TRUE => Some(true),
        _ => None,
    };
    SlConsts {
        camera_view_to_clip: sanitize_mat4(raw.camera_view_to_clip),
        clip_to_camera_view: sanitize_mat4(raw.clip_to_camera_view),
        clip_to_lens_clip: sanitize_mat4(raw.clip_to_lens_clip),
        clip_to_prev_clip: sanitize_mat4(raw.clip_to_prev_clip),
        prev_clip_to_clip: sanitize_mat4(raw.prev_clip_to_clip),
        jitter_offset: [
            if is_valid_sl_float(raw.jitter_offset[0]) { raw.jitter_offset[0] } else { 0.0 },
            if is_valid_sl_float(raw.jitter_offset[1]) { raw.jitter_offset[1] } else { 0.0 },
        ],
        mvec_scale: [
            if is_valid_sl_float(raw.mvec_scale[0]) { raw.mvec_scale[0] } else { f32::NAN },
            if is_valid_sl_float(raw.mvec_scale[1]) { raw.mvec_scale[1] } else { f32::NAN },
        ],
        camera_pinhole_offset: [
            if is_valid_sl_float(raw.camera_pinhole_offset[0]) { raw.camera_pinhole_offset[0] } else { 0.0 },
            if is_valid_sl_float(raw.camera_pinhole_offset[1]) { raw.camera_pinhole_offset[1] } else { 0.0 },
        ],
        camera_pos: sanitize_vec3(raw.camera_pos, [0.0; 3]),
        camera_up: sanitize_vec3(raw.camera_up, [0.0, 1.0, 0.0]),
        camera_right: sanitize_vec3(raw.camera_right, [1.0, 0.0, 0.0]),
        camera_fwd: sanitize_vec3(raw.camera_fwd, [0.0, 0.0, 1.0]),
        motion_vectors_invalid_value: if raw.motion_vectors_invalid_value.is_finite() {
            raw.motion_vectors_invalid_value
        } else {
            0.0
        },
        depth_inverted: raw.depth_inverted == SL_BOOL_TRUE,
        camera_motion_included,
        reset: raw.reset == SL_BOOL_TRUE,
        orthographic_projection: raw.orthographic_projection == SL_BOOL_TRUE,
        motion_vectors_dilated: raw.motion_vectors_dilated == SL_BOOL_TRUE,
        motion_vectors_jittered: raw.motion_vectors_jittered == SL_BOOL_TRUE,
        camera_near: if is_valid_sl_float(raw.camera_near) && raw.camera_near > 0.0 {
            raw.camera_near
        } else {
            0.1
        },
        camera_far: if is_valid_sl_float(raw.camera_far) && raw.camera_far > 0.0 {
            raw.camera_far
        } else {
            1000.0
        },
        camera_fov: if is_valid_sl_float(raw.camera_fov) && raw.camera_fov > 0.0 {
            raw.camera_fov
        } else {
            60.0
        },
        camera_aspect_ratio: if is_valid_sl_float(raw.camera_aspect_ratio)
            && raw.camera_aspect_ratio > 0.0
        {
            raw.camera_aspect_ratio
        } else {
            16.0 / 9.0
        },
        camera_near_opt: is_valid_sl_float(raw.camera_near).then_some(raw.camera_near),
        camera_far_opt: is_valid_sl_float(raw.camera_far).then_some(raw.camera_far),
        camera_fov_deg: (is_valid_sl_float(raw.camera_fov) && raw.camera_fov > 0.05)
            .then(|| if raw.camera_fov <= std::f32::consts::PI { raw.camera_fov.to_degrees() } else { raw.camera_fov }),
    }
}

unsafe fn read_resource_tag(tag_ptr: *const SlResourceTag) -> (u32, u32, Option<TaggedBuf>) {
    let tag = std::ptr::read_unaligned(tag_ptr);
    if tag.resource.is_null() {
        return (tag.buf_type, tag.lifecycle, None);
    }
    let res = std::ptr::read_unaligned(tag.resource);
    if res.native.is_null() {
        return (tag.buf_type, tag.lifecycle, None);
    }
    (
        tag.buf_type,
        tag.lifecycle,
        Some(TaggedBuf {
            native: res.native as usize,
            res_size: [res.width, res.height],
            extent: tag.extent,
            lifecycle: tag.lifecycle,
            present_epoch: crate::present::present_count(),
        }),
    )
}

fn feature_name(f: u32) -> String {
    // sl_consts.h kFeature*.
    let n = match f {
        0 => "DLSS",
        1 => "NRD",
        2 => "NIS",
        3 => "Reflex",
        4 => "PCL",
        5 => "DeepDVC",
        6 => "Latewarp",
        1000 => "DLSS_G",
        1001 => "DLSS_RR",
        1002 => "NvPerf",
        1003 => "DirectSR",
        1004 => "DLSS_NR",
        9999 => "ImGUI",
        u32::MAX => "Common",
        _ => "",
    };
    if n.is_empty() {
        format!("feature {f}")
    } else {
        format!("{n} ({f})")
    }
}

// ---------------------------------------------------------------------------
// DLSS feature functions returned by `slGetFeatureFunction(kFeatureDLSS, ...)`
// ---------------------------------------------------------------------------

unsafe extern "win64" fn sl_dlss_get_optimal_settings(
    options: *const c_void,
    settings: *mut c_void,
) -> i32 {
    if options.is_null() || settings.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let opts = read_dlss_options(options);
    let (opt_w, opt_h, min_w, min_h, max_w, max_h) = resolve_optimal_settings(
        crate::dlssg_host::NgxKind::SuperResolution,
        opts.mode,
        opts.render_preset,
        opts.output_width,
        opts.output_height,
    );
    let out = settings as *mut SlDlssOptimalSettings;
    let base = std::ptr::read_unaligned(settings as *const SlBaseStructure);
    std::ptr::write_unaligned(
        out,
        SlDlssOptimalSettings {
            base,
            optimal_render_width: opt_w,
            optimal_render_height: opt_h,
            optimal_sharpness: 0.0,
            render_width_min: min_w,
            render_height_min: min_h,
            render_width_max: max_w,
            render_height_max: max_h,
        },
    );
    OK
}

unsafe extern "win64" fn sl_dlss_set_options(
    viewport: *const c_void,
    options: *const c_void,
) -> i32 {
    if viewport.is_null() || options.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let vp_id = read_viewport_id(viewport);
    let opts = read_dlss_options(options);
    let mut st = state().lock().unwrap();
    let vp = st.viewports.entry(vp_id).or_insert_with(|| ViewportState {
        first_eval: true,
        ..Default::default()
    });
    let reset_eval = vp.opts.mode != opts.mode
        || vp.opts.output_width != opts.output_width
        || vp.opts.output_height != opts.output_height
        || vp.opts.render_preset != opts.render_preset;
    let changed = reset_eval
        || !vp.logged_sr_opts
        || vp.opts.color_buffers_hdr != opts.color_buffers_hdr
        || vp.opts.use_auto_exposure != opts.use_auto_exposure
        || vp.opts.alpha_upscaling_enabled != opts.alpha_upscaling_enabled
        || vp.opts.pre_exposure.to_bits() != opts.pre_exposure.to_bits()
        || vp.opts.exposure_scale.to_bits() != opts.exposure_scale.to_bits();
    if reset_eval {
        vp.first_eval = true;
        vp.logged_sr_fallback = false;
    }
    vp.logged_sr_opts = true;
    vp.opts = opts;
    if changed {
        log::info!(
            target: "d3d",
            "slDLSSSetOptions(vp={vp_id}): mode={} out={}x{} preset={} hdr={} auto_exp={} pre_exp={:.3} exp_scale={:.3}",
            opts.mode,
            opts.output_width,
            opts.output_height,
            opts.render_preset,
            opts.color_buffers_hdr,
            opts.use_auto_exposure,
            opts.pre_exposure,
            opts.exposure_scale,
        );
    } else {
        log::debug!(
            target: "d3d",
            "slDLSSSetOptions(vp={vp_id}): mode={} out={}x{} preset={} hdr={} auto_exp={} pre_exp={:.3} exp_scale={:.3}",
            opts.mode,
            opts.output_width,
            opts.output_height,
            opts.render_preset,
            opts.color_buffers_hdr,
            opts.use_auto_exposure,
            opts.pre_exposure,
            opts.exposure_scale,
        );
    }
    OK
}

unsafe extern "win64" fn sl_dlss_get_state(
    viewport: *const c_void,
    out_state: *mut c_void,
) -> i32 {
    if viewport.is_null() || out_state.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let vp_id = read_viewport_id(viewport);
    let est_bytes = {
        let st = state().lock().unwrap();
        let (w, h) = st
            .viewports
            .get(&vp_id)
            .map(|v| (v.opts.output_width.max(1920), v.opts.output_height.max(1080)))
            .unwrap_or((1920, 1080));
        (w as u64) * (h as u64) * 16
    };
    let base = std::ptr::read_unaligned(out_state as *const SlBaseStructure);
    std::ptr::write_unaligned(
        out_state as *mut SlDlssState,
        SlDlssState {
            base,
            estimated_vram_usage_in_bytes: est_bytes,
        },
    );
    OK
}

// ---------------------------------------------------------------------------
// DLSS Ray Reconstruction feature functions (`kFeatureDLSS_RR`, 1001)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn sl_dlssd_get_optimal_settings(
    options: *const c_void,
    settings: *mut c_void,
) -> i32 {
    if options.is_null() || settings.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let opts = read_dlssd_options(options);
    let (opt_w, opt_h, min_w, min_h, max_w, max_h) = resolve_optimal_settings(
        crate::dlssg_host::NgxKind::RayReconstruction,
        opts.mode,
        opts.render_preset,
        opts.output_width,
        opts.output_height,
    );
    let base = std::ptr::read_unaligned(settings as *const SlBaseStructure);
    std::ptr::write_unaligned(
        settings as *mut SlDlssDOptimalSettings,
        SlDlssDOptimalSettings {
            base,
            optimal_render_width: opt_w,
            optimal_render_height: opt_h,
            optimal_sharpness: 0.0,
            render_width_min: min_w,
            render_height_min: min_h,
            render_width_max: max_w,
            render_height_max: max_h,
        },
    );
    OK
}

unsafe extern "win64" fn sl_dlssd_set_options(
    viewport: *const c_void,
    options: *const c_void,
) -> i32 {
    if viewport.is_null() || options.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let vp_id = read_viewport_id(viewport);
    let opts = read_dlssd_options(options);
    let mut st = state().lock().unwrap();
    let vp = st.viewports.entry(vp_id).or_insert_with(|| ViewportState {
        first_eval: true,
        ..Default::default()
    });
    let reset_eval = vp.dlssd_opts.mode != opts.mode
        || vp.dlssd_opts.output_width != opts.output_width
        || vp.dlssd_opts.output_height != opts.output_height
        || vp.dlssd_opts.normal_roughness_mode != opts.normal_roughness_mode
        || vp.dlssd_opts.render_preset != opts.render_preset;
    let changed = reset_eval
        || !vp.logged_rr_opts
        || vp.dlssd_opts.color_buffers_hdr != opts.color_buffers_hdr
        || vp.dlssd_opts.alpha_upscaling_enabled != opts.alpha_upscaling_enabled
        || vp.dlssd_opts.pre_exposure.to_bits() != opts.pre_exposure.to_bits()
        || vp.dlssd_opts.exposure_scale.to_bits() != opts.exposure_scale.to_bits();
    if reset_eval {
        vp.first_eval = true;
        vp.logged_rr_fallback = false;
    }
    vp.logged_rr_opts = true;
    vp.dlssd_opts = opts;
    if changed {
        log::info!(
            target: "d3d",
            "slDLSSDSetOptions(vp={vp_id}): mode={} out={}x{} preset={} hdr={} pre_exp={:.3} exp_scale={:.3} normal_roughness_mode={} alpha_upscale={}",
            opts.mode,
            opts.output_width,
            opts.output_height,
            opts.render_preset,
            opts.color_buffers_hdr,
            opts.pre_exposure,
            opts.exposure_scale,
            opts.normal_roughness_mode,
            opts.alpha_upscaling_enabled,
        );
    } else {
        log::debug!(
            target: "d3d",
            "slDLSSDSetOptions(vp={vp_id}): mode={} out={}x{} preset={} hdr={} pre_exp={:.3} exp_scale={:.3} normal_roughness_mode={} alpha_upscale={}",
            opts.mode,
            opts.output_width,
            opts.output_height,
            opts.render_preset,
            opts.color_buffers_hdr,
            opts.pre_exposure,
            opts.exposure_scale,
            opts.normal_roughness_mode,
            opts.alpha_upscaling_enabled,
        );
    }
    OK
}

unsafe extern "win64" fn sl_dlssd_get_state(
    viewport: *const c_void,
    out_state: *mut c_void,
) -> i32 {
    if viewport.is_null() || out_state.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let vp_id = read_viewport_id(viewport);
    let est_bytes = {
        let st = state().lock().unwrap();
        let (w, h) = st
            .viewports
            .get(&vp_id)
            .map(|v| (v.dlssd_opts.output_width.max(1920), v.dlssd_opts.output_height.max(1080)))
            .unwrap_or((1920, 1080));
        (w as u64) * (h as u64) * 20
    };
    let base = std::ptr::read_unaligned(out_state as *const SlBaseStructure);
    std::ptr::write_unaligned(
        out_state as *mut SlDlssDState,
        SlDlssDState {
            base,
            estimated_vram_usage_in_bytes: est_bytes,
        },
    );
    OK
}

// ---------------------------------------------------------------------------
// DLSS Frame Generation feature functions (`kFeatureDLSS_G`, 1000)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn sl_dlssg_set_options(
    viewport: *const c_void,
    options: *const c_void,
) -> i32 {
    if viewport.is_null() || options.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let vp_id = read_viewport_id(viewport);
    let opts = read_dlssg_options(options);
    let mut st = state().lock().unwrap();
    let vp = st.viewports.entry(vp_id).or_insert_with(|| ViewportState {
        first_eval: true,
        fg_first_present: true,
        ..Default::default()
    });
    let was_on = vp.dlssg_opts.mode != 0;
    let now_on = opts.mode != 0;
    let changed = vp.dlssg_opts.mode != opts.mode
        || vp.dlssg_opts.num_frames_to_generate != opts.num_frames_to_generate
        || vp.dlssg_opts.color_width != opts.color_width
        || vp.dlssg_opts.color_height != opts.color_height;
    vp.dlssg_opts = opts;
    if !now_on {
        vp.fg_swapchain_id = None;
    } else if !was_on {
        vp.fg_first_present = true;
        vp.logged_first_present_fg = false;
    }
    if changed {
        vp.last_dlssg_ns = 0;
    }
    refresh_active_dlssg(&st);
    drop(st);
    static LOGGED_FIRST_SET: AtomicBool = AtomicBool::new(false);
    if changed || !LOGGED_FIRST_SET.swap(true, Ordering::Relaxed) {
        log::info!(
            target: "d3d",
            "slDLSSGSetOptions(vp={vp_id}): mode={} frames_to_generate={} flags={:#x} dynamic_res={}x{} back_buffers={} dynamic_target_fps={:.1} ui_recomp={}",
            opts.mode,
            opts.num_frames_to_generate,
            opts.flags,
            opts.dynamic_res_width,
            opts.dynamic_res_height,
            opts.num_back_buffers,
            opts.dynamic_target_frame_rate,
            opts.enable_user_interface_recomposition,
        );
    }
    OK
}

unsafe extern "win64" fn sl_dlssg_get_state(
    viewport: *const c_void,
    out_state: *mut c_void,
    options: *const c_void,
) -> i32 {
    if viewport.is_null() || out_state.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let vp_id = read_viewport_id(viewport);
    let req_opts = if options.is_null() { None } else { Some(read_dlssg_options(options)) };
    let (w, h, presented) = {
        let mut st = state().lock().unwrap();
        let vp = st.viewports.get_mut(&vp_id);
        let (ow, oh, pres) = match vp {
            Some(v) => {
                let p = std::mem::replace(&mut v.fg_presented_since_query, 0);
                (
                    v.opts.output_width.max(v.dlssg_opts.color_width).max(1920),
                    v.opts.output_height.max(v.dlssg_opts.color_height).max(1080),
                    p,
                )
            }
            None => (1920, 1080, 0),
        };
        (ow, oh, pres)
    };
    let request_estimate = req_opts.is_some_and(|o| (o.flags & (1 << 2)) != 0);
    let est_bytes = if request_estimate { (w as u64) * (h as u64) * 32 } else { 0 };
    let base = std::ptr::read_unaligned(out_state as *const SlBaseStructure);
    let ver = base.struct_version.max(1);
    let full = SlDlssGState {
        base,
        estimated_vram_usage_in_bytes: est_bytes,
        status: 0, // eOk
        min_width_or_height: 64,
        num_frames_actually_presented: presented,
        num_frames_to_generate_max: crate::dlssg_host::max_frames_to_generate(),
        b_reserved4: SL_BOOL_FALSE,
        b_is_vsync_support_available: SL_BOOL_TRUE,
        _pad0: [0; 6],
        inputs_processing_completion_fence: std::ptr::null_mut(),
        last_present_inputs_processing_completion_fence_value: 0,
        b_is_dynamic_mfg_supported: SL_BOOL_FALSE,
        _pad1: [0; 7],
    };
    // Copy only up to the caller's declared `struct_version` size (preserving
    // `base` at 0..0x20) so Streamline 2.7 v1/v2/v3 callers never overflow.
    let write_end = match ver {
        1 => std::mem::offset_of!(SlDlssGState, num_frames_to_generate_max),
        2 => std::mem::offset_of!(SlDlssGState, b_is_vsync_support_available) + 1,
        3 => std::mem::offset_of!(SlDlssGState, b_is_dynamic_mfg_supported),
        _ => std::mem::size_of::<SlDlssGState>(),
    };
    let payload_off = std::mem::size_of::<SlBaseStructure>();
    std::ptr::copy_nonoverlapping(
        (&full as *const SlDlssGState as *const u8).add(payload_off),
        (out_state as *mut u8).add(payload_off),
        write_end.saturating_sub(payload_off),
    );
    static LOGGED_FIRST_GET: AtomicBool = AtomicBool::new(false);
    if !LOGGED_FIRST_GET.swap(true, Ordering::Relaxed) {
        log::info!(
            target: "d3d",
            "slDLSSGGetState(vp={vp_id}, ver={ver}): max_gen={} write_end={write_end:#x}",
            full.num_frames_to_generate_max,
        );
    }
    OK
}

// ---------------------------------------------------------------------------
// Streamline Reflex (`3`) & PCL (`4`) feature functions (when `PORT_DLSSG=1`)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn sl_reflex_get_state(out_state: *mut c_void) -> i32 {
    if out_state.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    // `sl::ReflexState`: after 0x20-byte base, `lowLatencyAvailable: bool` (+0x20),
    // `latencyReportAvailable: bool` (+0x21), `statsWindowMessage: u32` (+0x24).
    let dst = out_state as *mut u8;
    std::ptr::write_unaligned(dst.add(0x20), 1u8);
    std::ptr::write_unaligned(dst.add(0x21), 0u8);
    std::ptr::write_unaligned(dst.add(0x24) as *mut u32, 0u32);
    OK
}

unsafe extern "win64" fn sl_reflex_sleep(_frame: *const c_void) -> i32 {
    crate::misc::nvapi64::NvAPI_D3D_Sleep(0);
    OK
}

unsafe extern "win64" fn sl_reflex_set_options(options: *const c_void) -> i32 {
    if options.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let src = options as *const u8;
    let mode = std::ptr::read_unaligned(src.add(0x20) as *const u32);
    let frame_limit_us = std::ptr::read_unaligned(src.add(0x24) as *const u32);
    crate::misc::nvapi64::set_reflex_options_raw(mode != 0, frame_limit_us);
    OK
}

unsafe extern "win64" fn sl_reflex_set_camera_data(
    _vp: *const c_void,
    _frame: *const c_void,
    _data: *const c_void,
) -> i32 {
    OK
}

unsafe extern "win64" fn sl_reflex_get_predicted_camera_data(
    _vp: *const c_void,
    _frame: *const c_void,
    _out_data: *mut c_void,
) -> i32 {
    ERROR_FEATURE_NOT_SUPPORTED
}

unsafe extern "win64" fn sl_pcl_get_state(out_state: *mut c_void) -> i32 {
    if out_state.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned((out_state as *mut u8).add(0x20) as *mut u32, 0u32);
    OK
}

unsafe extern "win64" fn sl_pcl_set_marker(_marker: u32, frame: *const c_void) -> i32 {
    let idx = if frame.is_null() { 0 } else { read_frame_index(frame) as u64 };
    crate::misc::nvapi64::note_reflex_marker(idx);
    OK
}

unsafe extern "win64" fn sl_pcl_set_options(_options: *const c_void) -> i32 {
    OK
}

// ---------------------------------------------------------------------------
// Core Streamline API exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn slInit(pref: *const c_void, sdk_version: u64) -> i32 {
    let mut render_api = RENDER_API_D3D12;
    let mut dlss_loaded = true;
    let mut dlss_g_loaded = true;
    let mut dlss_rr_loaded = true;
    let mut reflex_loaded = true;
    let mut pcl_loaded = true;
    if !pref.is_null() {
        let p = std::ptr::read_unaligned(pref as *const SlPreferencesPrefix);
        if p.base.struct_type == PREFERENCES_TYPE {
            render_api = p.render_api;
            if !p.features_to_load.is_null() && p.num_features_to_load > 0 {
                let count = (p.num_features_to_load as usize).min(64);
                let mut has_dlss = false;
                let mut has_dlss_g = false;
                let mut has_dlss_rr = false;
                let mut has_reflex = false;
                let mut has_pcl = false;
                for i in 0..count {
                    match std::ptr::read_unaligned(p.features_to_load.add(i)) {
                        K_FEATURE_DLSS => has_dlss = true,
                        K_FEATURE_DLSS_G => has_dlss_g = true,
                        K_FEATURE_DLSS_RR => has_dlss_rr = true,
                        K_FEATURE_REFLEX => has_reflex = true,
                        K_FEATURE_PCL => has_pcl = true,
                        _ => {}
                    }
                }
                let supported = dlss_supported_for_api(render_api);
                dlss_loaded = supported && has_dlss;
                dlss_g_loaded = supported && has_dlss_g;
                dlss_rr_loaded = supported && has_dlss_rr;
                reflex_loaded = supported && has_reflex;
                pcl_loaded = supported && (has_pcl || has_reflex);
            } else {
                let supported = dlss_supported_for_api(render_api);
                dlss_loaded = supported;
                dlss_g_loaded = supported;
                dlss_rr_loaded = supported;
                reflex_loaded = supported;
                pcl_loaded = supported;
            }
        }
    }
    let dropped_viewports = {
        let mut st = state().lock().unwrap();
        st.render_api = render_api;
        st.dlss_loaded = dlss_loaded;
        st.dlss_g_loaded = dlss_g_loaded;
        st.dlss_rr_loaded = dlss_rr_loaded;
        st.reflex_loaded = reflex_loaded;
        st.pcl_loaded = pcl_loaded;
        let old = std::mem::take(&mut st.viewports);
        refresh_active_dlssg(&st);
        old
    };
    for &vp_id in dropped_viewports.keys() {
        crate::d3d12::cmdlist::evict_temporal_scaler_context(streamline_context_id(vp_id));
        crate::d3d12::cmdlist::evict_temporal_scaler_context(streamline_fg_context_id(vp_id));
        crate::dlssg_host::release_viewport(vp_id);
        crate::dlssg_host::release_viewport_sr(vp_id);
        crate::dlssg_host::release_viewport_rr(vp_id);
    }
    drop(dropped_viewports);
    log::info!(
        "sl.interposer (builtin): slInit(sdk={sdk_version:#x}, render_api={render_api}) -> eOk (DLSS loaded={dlss_loaded}, DLSS_G loaded={dlss_g_loaded}, DLSS_RR loaded={dlss_rr_loaded}, Reflex={reflex_loaded}, PCL={pcl_loaded}; dlssg_dll={})",
        crate::dlssg_host::is_enabled(),
    );
    OK
}

pub unsafe extern "win64" fn slShutdown() -> i32 {
    let dropped_viewports = {
        let mut st = state().lock().unwrap();
        st.dlss_loaded = false;
        st.dlss_g_loaded = false;
        st.dlss_rr_loaded = false;
        st.reflex_loaded = false;
        st.pcl_loaded = false;
        let old = std::mem::take(&mut st.viewports);
        refresh_active_dlssg(&st);
        old
    };
    for &vp_id in dropped_viewports.keys() {
        crate::d3d12::cmdlist::evict_temporal_scaler_context(streamline_context_id(vp_id));
        crate::d3d12::cmdlist::evict_temporal_scaler_context(streamline_fg_context_id(vp_id));
        crate::dlssg_host::release_viewport(vp_id);
        crate::dlssg_host::release_viewport_sr(vp_id);
        crate::dlssg_host::release_viewport_rr(vp_id);
    }
    drop(dropped_viewports);
    OK
}

pub unsafe extern "win64" fn slIsFeatureSupported(feature: u32, _adapter: *const c_void) -> i32 {
    let api = state().lock().unwrap().render_api;
    if feature_supported_for_api(feature, api) {
        let path = match feature {
            K_FEATURE_DLSS if crate::d3d12::cmdlist::dlss45_enabled() => {
                "native Metal DLSS 4.5 (rrlite M/L)"
            }
            K_FEATURE_DLSS if crate::dlssg_host::sr_enabled() => {
                "nvngx_dlss.dll host (auto DLSS 4.5 / PTX-to-MSL cubin)"
            }
            K_FEATURE_DLSS => "MetalFX temporal bridge",
            K_FEATURE_DLSS_G if crate::dlssg_host::is_enabled() => {
                "nvngx_dlssg.dll PTX-to-MSL host (2x-4x MFG)"
            }
            K_FEATURE_DLSS_G => "MetalFX frame-interpolator bridge",
            K_FEATURE_DLSS_RR if crate::dlssg_host::rr_enabled() => {
                "nvngx_dlssd.dll PTX-to-MSL host (Ray Reconstruction)"
            }
            K_FEATURE_DLSS_RR => "MetalFX denoised-temporal bridge",
            K_FEATURE_REFLEX => "NVAPI Reflex bridge",
            K_FEATURE_PCL => "NVAPI PCL bridge",
            _ => "MetalFX bridge",
        };
        log::info!(
            "sl.interposer (builtin): slIsFeatureSupported({}) -> eOk ({path})",
            feature_name(feature)
        );
        return OK;
    }
    log::info!(
        "sl.interposer (builtin): slIsFeatureSupported({}) -> eErrorFeatureNotSupported",
        feature_name(feature)
    );
    ERROR_FEATURE_NOT_SUPPORTED
}

pub unsafe extern "win64" fn slIsFeatureLoaded(feature: u32, loaded: *mut bool) -> i32 {
    if loaded.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = state().lock().unwrap();
    if feature_supported_for_api(feature, st.render_api) {
        if let Some(v) = dlss_feature_loaded(&st, feature) {
            std::ptr::write_unaligned(loaded, v);
            return OK;
        }
    }
    std::ptr::write_unaligned(loaded, false);
    log::debug!("slIsFeatureLoaded({}) -> not loaded", feature_name(feature));
    ERROR_FEATURE_NOT_SUPPORTED
}

pub unsafe extern "win64" fn slSetFeatureLoaded(feature: u32, loaded: bool) -> i32 {
    let mut st = state().lock().unwrap();
    if feature_supported_for_api(feature, st.render_api) {
        match feature {
            K_FEATURE_DLSS => st.dlss_loaded = loaded,
            K_FEATURE_DLSS_G => {
                st.dlss_g_loaded = loaded;
                if !loaded {
                    for v in st.viewports.values_mut() {
                        v.fg_swapchain_id = None;
                    }
                }
                refresh_active_dlssg(&st);
            }
            K_FEATURE_DLSS_RR => st.dlss_rr_loaded = loaded,
            K_FEATURE_REFLEX => st.reflex_loaded = loaded,
            K_FEATURE_PCL => st.pcl_loaded = loaded,
            _ => {}
        }
        return OK;
    }
    if loaded {
        log::info!(
            "sl.interposer (builtin): slSetFeatureLoaded({}, true) -> eErrorFeatureMissing",
            feature_name(feature)
        );
        ERROR_FEATURE_MISSING
    } else {
        OK
    }
}

pub unsafe extern "win64" fn slAllocateResources(
    _cmd: *mut c_void,
    feature: u32,
    vp: *const u32,
) -> i32 {
    let mut st = state().lock().unwrap();
    if !feature_supported_for_api(feature, st.render_api) {
        log::warn!(
            "sl.interposer (builtin): slAllocateResources({}) on an unsupported feature",
            feature_name(feature)
        );
        return ERROR_FEATURE_NOT_SUPPORTED;
    }
    let vp_id = read_viewport_id(vp as *const c_void);
    let entry = st.viewports.entry(vp_id).or_insert_with(|| ViewportState {
        first_eval: true,
        ..Default::default()
    });
    entry.first_eval = true;
    OK
}

pub unsafe extern "win64" fn slFreeResources(feature: u32, vp: *const u32) -> i32 {
    let vp_id = read_viewport_id(vp as *const c_void);
    match feature {
        K_FEATURE_DLSS => {
            crate::d3d12::cmdlist::evict_temporal_scaler_context(streamline_context_id(vp_id));
            crate::dlssg_host::release_viewport_sr(vp_id);
            let mut st = state().lock().unwrap();
            if let Some(entry) = st.viewports.get_mut(&vp_id) {
                entry.opts = DlssOpts::default();
                entry.first_eval = true;
                entry.logged_sr_opts = false;
                entry.logged_sr_fallback = false;
            }
        }
        K_FEATURE_DLSS_RR => {
            crate::d3d12::cmdlist::evict_temporal_scaler_context(streamline_context_id(vp_id));
            crate::dlssg_host::release_viewport_rr(vp_id);
            let mut st = state().lock().unwrap();
            if let Some(entry) = st.viewports.get_mut(&vp_id) {
                entry.dlssd_opts = DlssDOpts::default();
                entry.first_eval = true;
                entry.logged_rr_opts = false;
                entry.logged_rr_fallback = false;
            }
        }
        K_FEATURE_DLSS_G => {
            crate::d3d12::cmdlist::evict_temporal_scaler_context(streamline_fg_context_id(vp_id));
            crate::dlssg_host::release_viewport(vp_id);
            let mut st = state().lock().unwrap();
            if let Some(entry) = st.viewports.get_mut(&vp_id) {
                entry.dlssg_opts = DlssGOpts::default();
                entry.fg_first_present = true;
                entry.fg_swapchain_id = None;
                entry.fg_tags.clear();
            }
            refresh_active_dlssg(&st);
        }
        _ => {}
    }
    log::debug!("slFreeResources({})", feature_name(feature));
    OK
}

pub unsafe extern "win64" fn slSetTag(
    vp: *const u32,
    tags: *const c_void,
    n: u32,
    cmd: *mut c_void,
) -> i32 {
    if tags.is_null() || n == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    {
        let st = state().lock().unwrap();
        if !dlss_supported_for_api(st.render_api) {
            return ERROR_FEATURE_NOT_SUPPORTED;
        }
    }
    let vp_id = read_viewport_id(vp as *const c_void);
    let base = tags as *const SlResourceTag;
    let count = (n as usize).min(64);

    // Pre-read and validate the entire batch before mutating viewport state or recording copies.
    let mut parsed = Vec::with_capacity(count);
    for i in 0..count {
        let (btype, lifecycle, buf) = read_resource_tag(base.add(i));
        if let Some(b) = buf {
            if !matches!(
                lifecycle,
                LIFECYCLE_ONLY_VALID_NOW
                    | LIFECYCLE_VALID_UNTIL_PRESENT
                    | LIFECYCLE_VALID_UNTIL_EVALUATE
            ) {
                log::warn!(
                    target: "d3d",
                    "slSetTag(vp={vp_id}, buf={btype}): unknown lifecycle {lifecycle} -> eErrorInvalidParameter"
                );
                return ERROR_INVALID_PARAMETER;
            }
            if lifecycle == LIFECYCLE_ONLY_VALID_NOW {
                if btype == K_BUFFER_TYPE_SCALING_OUTPUT_COLOR {
                    log::warn!(
                        target: "d3d",
                        "slSetTag(vp={vp_id}): eOnlyValidNow is invalid for scaling output buffer -> eErrorInvalidParameter"
                    );
                    return ERROR_INVALID_PARAMETER;
                }
                if cmd.is_null()
                    || !crate::d3d12::cmdlist::is_valid_command_list(cmd)
                    || !crate::d3d12::cmdlist::is_valid_resource(b.native as *mut c_void)
                {
                    log::warn!(
                        target: "d3d",
                        "slSetTag(vp={vp_id}, buf={btype}): eOnlyValidNow requires a valid D3D12 command list and resource to snapshot -> eErrorInvalidParameter"
                    );
                    return ERROR_INVALID_PARAMETER;
                }
            }
        }
        parsed.push((btype, lifecycle, buf));
    }

    let mut dropped_rings: Vec<SnapshotRing> = Vec::new();
    for (btype, lifecycle, opt_buf) in parsed {
        match opt_buf {
            None => {
                let mut st = state().lock().unwrap();
                if let Some(entry) = st.viewports.get_mut(&vp_id) {
                    entry.tags.remove(&btype);
                    if let Some(ring) = entry.volatile_snapshots.remove(&btype) {
                        dropped_rings.push(ring);
                    }
                }
            }
            Some(mut b) if lifecycle == LIFECYCLE_ONLY_VALID_NOW => {
                // Take the next ring slot outside the SlState lock so D3D12 allocation/copy
                // never executes while holding the Streamline mutex.
                let (slot_idx, mut raw_slot) = {
                    let mut st = state().lock().unwrap();
                    let entry = st.viewports.entry(vp_id).or_insert_with(|| ViewportState {
                        first_eval: true,
                        ..Default::default()
                    });
                    entry.volatile_snapshots.entry(btype).or_default().take_next()
                };
                let snap = crate::d3d12::cmdlist::snapshot_resource(
                    cmd,
                    b.native as *mut c_void,
                    &mut raw_slot,
                );
                let mut st = state().lock().unwrap();
                let entry = st.viewports.entry(vp_id).or_insert_with(|| ViewportState {
                    first_eval: true,
                    ..Default::default()
                });
                entry
                    .volatile_snapshots
                    .entry(btype)
                    .or_default()
                    .put_back(slot_idx, raw_slot);
                let Some((snap_ptr, dims)) = snap else {
                    drop(st);
                    drop(dropped_rings);
                    return ERROR_INVALID_PARAMETER;
                };
                b.native = snap_ptr as usize;
                b.res_size = dims;
                entry.tags.insert(btype, b);
            }
            Some(b) => {
                let mut st = state().lock().unwrap();
                let entry = st.viewports.entry(vp_id).or_insert_with(|| ViewportState {
                    first_eval: true,
                    ..Default::default()
                });
                entry.tags.insert(btype, b);
                if let Some(ring) = entry.volatile_snapshots.remove(&btype) {
                    dropped_rings.push(ring);
                }
            }
        }
    }
    drop(dropped_rings);
    OK
}

pub unsafe extern "win64" fn slSetConstants(
    values: *const c_void,
    frame: *const c_void,
    vp: *const u32,
) -> i32 {
    if values.is_null() || frame.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut st = state().lock().unwrap();
    if !dlss_supported_for_api(st.render_api) {
        return ERROR_FEATURE_NOT_SUPPORTED;
    }
    let vp_id = read_viewport_id(vp as *const c_void);
    let frame_idx = read_frame_index(frame);
    let c = read_sl_constants(values);
    let entry = st.viewports.entry(vp_id).or_insert_with(|| ViewportState {
        first_eval: true,
        ..Default::default()
    });
    if entry.consts_by_frame.len() >= 16 {
        entry.consts_by_frame.clear();
    }
    entry.consts_by_frame.insert(frame_idx, c);
    entry.latest_consts = Some(c);
    entry.latest_frame_idx = frame_idx;
    OK
}

fn any_ngx_host_enabled() -> bool {
    crate::dlssg_host::is_enabled()
        || crate::dlssg_host::sr_enabled()
        || crate::dlssg_host::rr_enabled()
}

pub unsafe extern "win64" fn slGetFeatureRequirements(feature: u32, req: *mut c_void) -> i32 {
    if req.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let api = state().lock().unwrap().render_api;
    if !feature_supported_for_api(feature, api) {
        log::info!(
            "sl.interposer (builtin): slGetFeatureRequirements({}) -> eErrorFeatureNotSupported",
            feature_name(feature)
        );
        return ERROR_FEATURE_NOT_SUPPORTED;
    }
    let tags: &'static [u32] = match feature {
        K_FEATURE_DLSS_G => &REQUIRED_DLSS_G_TAGS,
        K_FEATURE_DLSS_RR => &REQUIRED_DLSS_RR_TAGS,
        K_FEATURE_REFLEX | K_FEATURE_PCL => &[],
        _ => &REQUIRED_DLSS_TAGS,
    };
    let drv = if any_ngx_host_enabled() {
        SlVersion { major: 572, minor: 16, build: 0 }
    } else {
        SlVersion { major: 560, minor: 0, build: 0 }
    };
    let base = std::ptr::read_unaligned(req as *const SlBaseStructure);
    std::ptr::write_unaligned(
        req as *mut SlFeatureRequirementsPrefix,
        SlFeatureRequirementsPrefix {
            base,
            flags: FEATURE_REQ_D3D12_SUPPORTED,
            max_num_cpu_threads: 0,
            max_num_viewports: 16,
            num_required_tags: tags.len() as u32,
            required_tags: if tags.is_empty() { std::ptr::null() } else { tags.as_ptr() },
            os_version_detected: SlVersion { major: 10, minor: 0, build: 19045 },
            os_version_required: SlVersion { major: 10, minor: 0, build: 19041 },
            driver_version_detected: drv,
            driver_version_required: SlVersion { major: 512, minor: 0, build: 0 },
        },
    );
    OK
}

pub unsafe extern "win64" fn slGetFeatureVersion(feature: u32, ver: *mut c_void) -> i32 {
    if ver.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let api = state().lock().unwrap().render_api;
    if !feature_supported_for_api(feature, api) {
        log::info!(
            "sl.interposer (builtin): slGetFeatureVersion({}) -> eErrorFeatureNotSupported",
            feature_name(feature)
        );
        return ERROR_FEATURE_NOT_SUPPORTED;
    }
    let base = std::ptr::read_unaligned(ver as *const SlBaseStructure);
    std::ptr::write_unaligned(
        ver as *mut SlFeatureVersion,
        SlFeatureVersion {
            base,
            version_sl: SlVersion { major: 2, minor: 14, build: 16 },
            version_ngx: if any_ngx_host_enabled() {
                SlVersion { major: 3, minor: 10, build: 0 }
            } else {
                SlVersion { major: 3, minor: 7, build: 0 }
            },
        },
    );
    OK
}

pub unsafe extern "win64" fn slEvaluateFeature(
    feature: u32,
    frame: *const c_void,
    inputs: *const c_void,
    n: u32,
    cmd: *mut c_void,
) -> i32 {
    let api = state().lock().unwrap().render_api;
    if !matches!(feature, K_FEATURE_DLSS | K_FEATURE_DLSS_G | K_FEATURE_DLSS_RR)
        || !dlss_supported_for_api(api)
    {
        log::warn!(
            "sl.interposer (builtin): slEvaluateFeature({}) on an unsupported feature",
            feature_name(feature)
        );
        return ERROR_FEATURE_NOT_SUPPORTED;
    }

    // Parse inputs[] array + chained `.next` structures (ViewportHandle, local ResourceTags,
    // optional local DLSSOptions / DLSSDOptions / DLSSGOptions / Constants).
    let mut vp_id = 0u32;
    let mut local_tags: HashMap<u32, Option<TaggedBuf>> = HashMap::new();
    let mut local_opts: Option<DlssOpts> = None;
    let mut local_dlssd: Option<DlssDOpts> = None;
    let mut local_dlssg: Option<DlssGOpts> = None;
    let mut local_consts: Option<SlConsts> = None;

    if !inputs.is_null() && n > 0 {
        let arr = inputs as *const *const SlBaseStructure;
        for i in 0..(n as usize).min(64) {
            let mut cur = std::ptr::read_unaligned(arr.add(i));
            let mut hops = 0u32;
            while !cur.is_null() && hops < 32 {
                hops += 1;
                let hdr = std::ptr::read_unaligned(cur);
                if hdr.struct_type == VIEWPORT_HANDLE_TYPE {
                    vp_id = read_viewport_id(cur as *const c_void);
                } else if hdr.struct_type == RESOURCE_TAG_TYPE {
                    let (bt, _lifecycle, buf) = read_resource_tag(cur as *const SlResourceTag);
                    local_tags.insert(bt, buf);
                } else if hdr.struct_type == DLSS_OPTIONS_TYPE {
                    local_opts = Some(read_dlss_options(cur as *const c_void));
                } else if hdr.struct_type == DLSS_D_OPTIONS_TYPE {
                    local_dlssd = Some(read_dlssd_options(cur as *const c_void));
                } else if hdr.struct_type == DLSS_G_OPTIONS_TYPE {
                    local_dlssg = Some(read_dlssg_options(cur as *const c_void));
                } else if hdr.struct_type == CONSTANTS_TYPE {
                    local_consts = Some(read_sl_constants(cur as *const c_void));
                }
                cur = hdr.next;
            }
        }
    }

    let frame_idx = read_frame_index(frame);
    let cur_epoch = crate::present::present_count();
    let (opts, opts_d, opts_g, consts, mut tags, first_eval, should_log, last_g_ns) = {
        let mut st = state().lock().unwrap();
        let entry = st.viewports.entry(vp_id).or_insert_with(|| ViewportState {
            first_eval: true,
            ..Default::default()
        });
        // Defense-in-depth expiration: discard present-scoped global tags from an earlier Present
        // epoch while preserving `eValidUntilEvaluate` tags until this viewport actually evaluates.
        entry.tags.retain(|_, b| {
            b.lifecycle == LIFECYCLE_VALID_UNTIL_EVALUATE || b.present_epoch == cur_epoch
        });
        let opts = local_opts.unwrap_or(entry.opts);
        let opts_d = local_dlssd.unwrap_or(entry.dlssd_opts);
        let opts_g = local_dlssg.unwrap_or(entry.dlssg_opts);
        let consts = local_consts
            .or_else(|| entry.consts_by_frame.get(&frame_idx).copied())
            .or(entry.latest_consts)
            .unwrap_or_default();
        // Consume `eValidUntilEvaluate` tags atomically on entry so every return path
        // (including `DLSSMode::eOff`, validation errors, and unsupported options) expires them
        // before returning to the caller.
        let snapshot = entry.tags.clone();
        entry.tags.retain(|_, b| b.lifecycle != LIFECYCLE_VALID_UNTIL_EVALUATE);
        (
            opts,
            opts_d,
            opts_g,
            consts,
            snapshot,
            entry.first_eval,
            !entry.logged_first_eval,
            entry.last_dlssg_ns,
        )
    };

    if opts_g.mode != 0 && feature != K_FEATURE_DLSS_G && !cmd.is_null() {
        for &btype in &[
            K_BUFFER_TYPE_DEPTH,
            K_BUFFER_TYPE_LINEAR_DEPTH,
            K_BUFFER_TYPE_MOTION_VECTORS,
            K_BUFFER_TYPE_HUDLESS_COLOR,
            K_BUFFER_TYPE_UI_COLOR_AND_ALPHA,
            K_BUFFER_TYPE_UI_ALPHA,
            K_BUFFER_TYPE_BACKBUFFER,
            K_BUFFER_TYPE_BIDIRECTIONAL_DISTORTION,
        ] {
            if let Some(mut b) = tags.get(&btype).copied() {
                if b.lifecycle == LIFECYCLE_VALID_UNTIL_EVALUATE
                    && crate::d3d12::cmdlist::is_valid_command_list(cmd)
                    && crate::d3d12::cmdlist::is_valid_resource(b.native as *mut c_void)
                {
                    let snap_key = btype | 0x8000_0000;
                    let (slot_idx, mut raw_slot) = {
                        let mut st = state().lock().unwrap();
                        let entry = st.viewports.entry(vp_id).or_default();
                        entry.volatile_snapshots.entry(snap_key).or_default().take_next()
                    };
                    let snap = crate::d3d12::cmdlist::snapshot_resource(
                        cmd,
                        b.native as *mut c_void,
                        &mut raw_slot,
                    );
                    let mut st = state().lock().unwrap();
                    if let Some(entry) = st.viewports.get_mut(&vp_id) {
                        entry
                            .volatile_snapshots
                            .entry(snap_key)
                            .or_default()
                            .put_back(slot_idx, raw_slot);
                        if let Some((snap_ptr, dims)) = snap {
                            b.native = snap_ptr as usize;
                            b.res_size = dims;
                            entry.fg_tags.insert(btype, b);
                        }
                    }
                }
            }
        }
    }

    if (feature == K_FEATURE_DLSS && opts.mode == 0)
        || (feature == K_FEATURE_DLSS_RR && opts_d.mode == 0)
        || (feature == K_FEATURE_DLSS_G && opts_g.mode == 0)
    {
        // DLSSMode::eOff -> no-op.
        return OK;
    }

    for (bt, buf) in local_tags {
        match buf {
            Some(b) => {
                tags.insert(bt, b);
            }
            None => {
                tags.remove(&bt);
            }
        }
    }

    if feature == K_FEATURE_DLSS {
        let Some(color_in) = tags.get(&K_BUFFER_TYPE_SCALING_INPUT_COLOR).copied() else {
            return ERROR_INVALID_PARAMETER;
        };
        let Some(color_out) = tags.get(&K_BUFFER_TYPE_SCALING_OUTPUT_COLOR).copied() else {
            return ERROR_INVALID_PARAMETER;
        };
        let depth = tags.get(&K_BUFFER_TYPE_DEPTH).copied();
        let mvec = tags.get(&K_BUFFER_TYPE_MOTION_VECTORS).copied();
        let exposure = tags.get(&K_BUFFER_TYPE_EXPOSURE).copied();
        let reactive = tags
            .get(&K_BUFFER_TYPE_REACTIVE_MASK_HINT)
            .or_else(|| tags.get(&K_BUFFER_TYPE_BIAS_CURRENT_COLOR_HINT))
            .copied();

        let has_temporal = depth.is_some() && mvec.is_some();
        let use_temporal = crate::d3d12::cmdlist::temporal_upscale_enabled() && has_temporal;
        let real_sr = crate::dlssg_host::sr_enabled();
        let use_native_45 = crate::d3d12::cmdlist::dlss45_enabled()
            || (real_sr && crate::dlssg_host::try_use_native_dlss45(opts.render_preset));

        // `cameraMotionIncluded == eFalse` supplies object-only motion vectors and requires
        // reconstructing camera motion from depth + `clipToPrevClip`, which neither MetalFX
        // nor direct NGX evaluation (without Streamline's MV pass) performs.
        // Reject honestly rather than silently feeding object-only MVs to temporal reprojection.
        if use_temporal && consts.camera_motion_included == Some(false) {
            log::warn!(
                target: "d3d",
                "slEvaluateFeature(DLSS, vp={vp_id}): cameraMotionIncluded=eFalse (object-only motion vectors) is not supported -> eErrorFeatureNotSupported"
            );
            return ERROR_FEATURE_NOT_SUPPORTED;
        }

        // MetalFX applies `preExposure` directly, but does not expose a separate `exposureScale`
        // multiplier for `exposureTexture`. Reject non-unit values honestly rather than silently
        // running temporal accumulation with the wrong exposure normalization.
        if use_temporal
            && (opts.exposure_scale - 1.0).abs() > 1e-4
            && !use_native_45
            && !real_sr
        {
            log::warn!(
                target: "d3d",
                "slEvaluateFeature(DLSS, vp={vp_id}): non-unit DLSSOptions::exposureScale={:.4} is not supported -> eErrorFeatureNotSupported",
                opts.exposure_scale,
            );
            return ERROR_FEATURE_NOT_SUPPORTED;
        }

        if cmd.is_null() {
            return ERROR_INVALID_PARAMETER;
        }

        let desc = build_dlss_temporal_desc(
            vp_id,
            color_in,
            color_out,
            depth,
            mvec,
            exposure,
            reactive,
            opts,
            consts,
            first_eval,
            |p| crate::d3d12::cmdlist::resource_dimensions(p as *mut c_void),
        );

        if should_log {
            log::info!(
                target: "d3d",
                "slEvaluateFeature(DLSS, vp={vp_id}): temporal={use_temporal} mode={} render={}x{} upscale={}x{} jitter=({:.3},{:.3}) mv_scale=({:.2},{:.2}) pre_exp={:.3} auto_exp={} depth_rev={} cam_mv={:?} drs={} out_res_mv={} jit_mv={} depth={} mv={} exp={} reactive={} alpha_upscale={}",
                opts.mode,
                desc.render_size[0],
                desc.render_size[1],
                desc.upscale_size[0],
                desc.upscale_size[1],
                desc.jitter_offset[0],
                desc.jitter_offset[1],
                desc.motion_vector_scale[0],
                desc.motion_vector_scale[1],
                desc.pre_exposure,
                desc.auto_exposure,
                desc.depth_reversed,
                consts.camera_motion_included,
                desc.dynamic_resolution,
                desc.output_resolution_motion_vectors,
                desc.jittered_motion_vectors,
                depth.is_some(),
                mvec.is_some(),
                exposure.is_some(),
                reactive.is_some(),
                opts.alpha_upscaling_enabled,
            );
        }

        let encoded = if use_temporal {
            if use_native_45 {
                crate::d3d12::cmdlist::dlss45_with_auto_enabled(|| {
                    crate::d3d12::cmdlist::upscale_temporal(cmd, desc)
                })
            } else if real_sr {
                let sr_in = crate::dlssg_host::SrEvalInputs {
                    vp_id,
                    perf_quality: opts.mode.saturating_sub(1).min(5) as i32,
                    render_preset: opts.render_preset,
                    optimal_render_size: resolve_optimal_render_size(
                        crate::dlssg_host::NgxKind::SuperResolution,
                        opts.mode,
                        opts.render_preset,
                        desc.upscale_size,
                        desc.render_size,
                    ),
                    render_size: desc.render_size,
                    out_size: desc.upscale_size,
                    color: color_in.native as *mut c_void,
                    color_rect: to_subrect(Some(color_in)),
                    output: color_out.native as *mut c_void,
                    output_rect: to_subrect(Some(color_out)),
                    depth: depth.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                    depth_rect: to_subrect(depth),
                    mvec: mvec.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                    mvec_rect: to_subrect(mvec),
                    exposure: exposure.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                    reactive: reactive.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                    reactive_rect: to_subrect(reactive),
                    jitter: desc.jitter_offset,
                    mv_scale: desc.motion_vector_scale,
                    pre_exposure: desc.pre_exposure,
                    exposure_scale: opts.exposure_scale,
                    is_hdr: opts.color_buffers_hdr,
                    auto_exposure: desc.auto_exposure,
                    depth_inverted: desc.depth_reversed,
                    mv_low_res: !desc.output_resolution_motion_vectors,
                    mv_jittered: desc.jittered_motion_vectors,
                    alpha_upscaling: opts.alpha_upscaling_enabled,
                    reset: desc.reset,
                };
                match crate::dlssg_host::evaluate_streamline_sr(cmd, &sr_in) {
                    Ok(()) => true,
                    Err(e) => {
                        if (opts.exposure_scale - 1.0).abs() > 1e-4 {
                            log::warn!(
                                target: "d3d",
                                "{e}; non-unit exposureScale={:.4} cannot fall back to MetalFX -> eErrorFeatureNotSupported",
                                opts.exposure_scale,
                            );
                            return ERROR_FEATURE_NOT_SUPPORTED;
                        }
                        let log_fallback = should_log || {
                            let mut st = state().lock().unwrap();
                            st.viewports.get_mut(&vp_id).is_some_and(|vp| {
                                if vp.logged_sr_fallback {
                                    false
                                } else {
                                    vp.logged_sr_fallback = true;
                                    true
                                }
                            })
                        };
                        if log_fallback {
                            log::warn!(target: "d3d", "{e}; falling back to MetalFX");
                        }
                        crate::d3d12::cmdlist::upscale_temporal(cmd, desc)
                    }
                }
            } else {
                crate::d3d12::cmdlist::upscale_temporal(cmd, desc)
            }
        } else {
            crate::d3d12::cmdlist::upscale_resources_subrect(
                cmd,
                desc.output,
                desc.color,
                desc.render_size,
                desc.upscale_size,
                desc.color_origin,
                desc.output_origin,
            )
        };

        if encoded {
            mark_sl_eval_done(vp_id);
            OK
        } else {
            ERROR_INVALID_PARAMETER
        }
    } else if feature == K_FEATURE_DLSS_RR {
        let Some(color_in) = tags.get(&K_BUFFER_TYPE_SCALING_INPUT_COLOR).copied() else {
            return ERROR_INVALID_PARAMETER;
        };
        let Some(color_out) = tags.get(&K_BUFFER_TYPE_SCALING_OUTPUT_COLOR).copied() else {
            return ERROR_INVALID_PARAMETER;
        };
        let hw_depth = tags.get(&K_BUFFER_TYPE_DEPTH).copied();
        let linear_depth = tags.get(&K_BUFFER_TYPE_LINEAR_DEPTH).copied();
        // `sl.dlss_d` prefers linear depth when supplied; MetalFX denoised scaling expects HW depth.
        let (rr_depth, use_hw_depth) = select_rr_depth(hw_depth, linear_depth);
        let depth = hw_depth.or(linear_depth);
        let mvec = tags.get(&K_BUFFER_TYPE_MOTION_VECTORS).copied();
        let exposure = tags.get(&K_BUFFER_TYPE_EXPOSURE).copied();
        let reactive = tags
            .get(&K_BUFFER_TYPE_REACTIVE_MASK_HINT)
            .or_else(|| tags.get(&K_BUFFER_TYPE_BIAS_CURRENT_COLOR_HINT))
            .copied();
        let albedo = tags.get(&K_BUFFER_TYPE_ALBEDO).copied();
        let specular_albedo = tags.get(&K_BUFFER_TYPE_SPECULAR_ALBEDO).copied();
        let normal = if opts_d.normal_roughness_mode != 0 {
            tags.get(&K_BUFFER_TYPE_NORMAL_ROUGHNESS)
                .or_else(|| tags.get(&K_BUFFER_TYPE_NORMALS))
                .copied()
        } else {
            tags.get(&K_BUFFER_TYPE_NORMALS)
                .or_else(|| tags.get(&K_BUFFER_TYPE_NORMAL_ROUGHNESS))
                .copied()
        };
        let roughness = tags.get(&K_BUFFER_TYPE_ROUGHNESS).copied();
        let hit_distance = tags.get(&K_BUFFER_TYPE_SPECULAR_HIT_DISTANCE).copied();
        let specular_mvec = tags.get(&K_BUFFER_TYPE_SPECULAR_MOTION_VECTORS).copied();
        let overlay = tags.get(&K_BUFFER_TYPE_TRANSPARENCY_LAYER).copied();
        let sss_guide = tags.get(&K_BUFFER_TYPE_SSS_GUIDE).copied();
        let dof_guide = tags.get(&K_BUFFER_TYPE_DOF_GUIDE).copied();

        if cmd.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        let has_temporal = depth.is_some() && mvec.is_some();
        let use_temporal = crate::d3d12::cmdlist::temporal_upscale_enabled() && has_temporal;
        let real_rr = crate::dlssg_host::rr_enabled();
        if use_temporal && consts.camera_motion_included == Some(false) {
            log::warn!(
                target: "d3d",
                "slEvaluateFeature(DLSS_RR, vp={vp_id}): cameraMotionIncluded=eFalse (object-only motion vectors) is not supported -> eErrorFeatureNotSupported"
            );
            return ERROR_FEATURE_NOT_SUPPORTED;
        }
        if use_temporal && (opts_d.exposure_scale - 1.0).abs() > 1e-4 && !real_rr {
            log::warn!(
                target: "d3d",
                "slEvaluateFeature(DLSS_RR, vp={vp_id}): non-unit DLSSDOptions::exposureScale={:.4} is not supported -> eErrorFeatureNotSupported",
                opts_d.exposure_scale,
            );
            return ERROR_FEATURE_NOT_SUPPORTED;
        }
        let base_opts = DlssOpts {
            mode: opts_d.mode,
            output_width: opts_d.output_width,
            output_height: opts_d.output_height,
            pre_exposure: opts_d.pre_exposure,
            exposure_scale: opts_d.exposure_scale,
            color_buffers_hdr: opts_d.color_buffers_hdr,
            use_auto_exposure: false,
            alpha_upscaling_enabled: opts_d.alpha_upscaling_enabled,
            render_preset: opts_d.render_preset,
        };
        let base = build_dlss_temporal_desc(
            vp_id,
            color_in,
            color_out,
            depth,
            mvec,
            exposure,
            reactive,
            base_opts,
            consts,
            first_eval,
            |p| crate::d3d12::cmdlist::resource_dimensions(p as *mut c_void),
        );
        let (output, color, render_size, upscale_size, color_origin, output_origin) = (
            base.output,
            base.color,
            base.render_size,
            base.upscale_size,
            base.color_origin,
            base.output_origin,
        );
        let normal_roughness_packed = opts_d.normal_roughness_mode != 0;
        let mut denoised = build_dlss_denoised_desc(
            base,
            albedo,
            specular_albedo,
            normal,
            if normal_roughness_packed { None } else { roughness },
            hit_distance,
            overlay,
        );
        denoised.normal_roughness_packed = normal_roughness_packed;
        denoised.world_to_view = Some(opts_d.world_to_camera_view);
        denoised.view_to_clip = Some(consts.camera_view_to_clip);
        if should_log {
            let mut tag_ids: Vec<u32> = tags.keys().copied().collect();
            tag_ids.sort_unstable();
            log::info!(
                target: "d3d",
                "slEvaluateFeature(DLSS_RR, vp={vp_id}): temporal={use_temporal} mode={} render={}x{} upscale={}x{} jitter=({:.3},{:.3}) mv_scale=({:.2},{:.2}) pre_exp={:.3} depth_rev={} hw_depth={} lin_depth={} use_hw_depth={} normal_roughness_mode={} albedo={} spec_albedo={} normal={} roughness={} spec_mvec={} hit={} overlay={} sss={} dof={} w2c[15]={:.3} c2w[15]={:.3} denoised={} tags={tag_ids:?}",
                opts_d.mode,
                render_size[0],
                render_size[1],
                upscale_size[0],
                upscale_size[1],
                consts.jitter_offset[0],
                consts.jitter_offset[1],
                denoised.base.motion_vector_scale[0],
                denoised.base.motion_vector_scale[1],
                opts_d.pre_exposure,
                consts.depth_inverted,
                hw_depth.is_some(),
                linear_depth.is_some(),
                use_hw_depth,
                opts_d.normal_roughness_mode,
                albedo.is_some(),
                specular_albedo.is_some(),
                normal.is_some(),
                roughness.is_some(),
                specular_mvec.is_some(),
                hit_distance.is_some(),
                overlay.is_some(),
                sss_guide.is_some(),
                dof_guide.is_some(),
                opts_d.world_to_camera_view[15],
                opts_d.camera_view_to_world[15],
                crate::d3d12::cmdlist::denoised_upscale_enabled(),
            );
        }
        let encoded = if use_temporal {
            if real_rr {
                let rr_in = crate::dlssg_host::RrEvalInputs {
                    base: crate::dlssg_host::SrEvalInputs {
                        vp_id,
                        perf_quality: opts_d.mode.saturating_sub(1).min(5) as i32,
                        render_preset: opts_d.render_preset,
                        optimal_render_size: resolve_optimal_render_size(
                            crate::dlssg_host::NgxKind::RayReconstruction,
                            opts_d.mode,
                            opts_d.render_preset,
                            upscale_size,
                            render_size,
                        ),
                        render_size,
                        out_size: upscale_size,
                        color: color_in.native as *mut c_void,
                        color_rect: to_subrect(Some(color_in)),
                        output: color_out.native as *mut c_void,
                        output_rect: to_subrect(Some(color_out)),
                        depth: rr_depth.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                        depth_rect: to_subrect(rr_depth),
                        mvec: mvec.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                        mvec_rect: to_subrect(mvec),
                        exposure: exposure.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                        reactive: reactive.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                        reactive_rect: to_subrect(reactive),
                        jitter: denoised.base.jitter_offset,
                        mv_scale: denoised.base.motion_vector_scale,
                        pre_exposure: denoised.base.pre_exposure,
                        exposure_scale: opts_d.exposure_scale,
                        is_hdr: opts_d.color_buffers_hdr,
                        // `sl.dlss_d` never sets `NVSDK_NGX_DLSS_Feature_Flags_AutoExposure`.
                        auto_exposure: false,
                        depth_inverted: denoised.base.depth_reversed,
                        mv_low_res: !denoised.base.output_resolution_motion_vectors,
                        mv_jittered: denoised.base.jittered_motion_vectors,
                        alpha_upscaling: opts_d.alpha_upscaling_enabled,
                        reset: denoised.base.reset,
                    },
                    diffuse_albedo: albedo.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                    diffuse_rect: to_subrect(albedo),
                    specular_albedo: specular_albedo.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                    specular_rect: to_subrect(specular_albedo),
                    normals: normal.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                    normals_rect: to_subrect(normal),
                    roughness: if opts_d.normal_roughness_mode != 0 {
                        std::ptr::null_mut()
                    } else {
                        roughness.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void)
                    },
                    roughness_rect: to_subrect(roughness),
                    specular_hit_dist: hit_distance.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                    specular_hit_rect: to_subrect(hit_distance),
                    specular_mvec: specular_mvec.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                    transparency_layer: overlay.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                    transparency_rect: to_subrect(overlay),
                    sss_guide: sss_guide.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                    sss_guide_rect: to_subrect(sss_guide),
                    dof_guide: dof_guide.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
                    dof_guide_rect: to_subrect(dof_guide),
                    normal_roughness_mode: opts_d.normal_roughness_mode,
                    use_hw_depth,
                    world_to_view: opts_d.world_to_camera_view,
                    view_to_clip: consts.camera_view_to_clip,
                };
                match crate::dlssg_host::evaluate_streamline_rr(cmd, &rr_in) {
                    Ok(()) => true,
                    Err(e) => {
                        if (opts_d.exposure_scale - 1.0).abs() > 1e-4 {
                            log::warn!(
                                target: "d3d",
                                "{e}; non-unit exposureScale={:.4} cannot fall back to MetalFX -> eErrorFeatureNotSupported",
                                opts_d.exposure_scale,
                            );
                            return ERROR_FEATURE_NOT_SUPPORTED;
                        }
                        let log_fallback = should_log || {
                            let mut st = state().lock().unwrap();
                            st.viewports.get_mut(&vp_id).is_some_and(|vp| {
                                if vp.logged_rr_fallback {
                                    false
                                } else {
                                    vp.logged_rr_fallback = true;
                                    true
                                }
                            })
                        };
                        if log_fallback {
                            log::warn!(target: "d3d", "{e}; falling back to MetalFX");
                        }
                        crate::d3d12::cmdlist::upscale_temporal_denoised(cmd, denoised)
                    }
                }
            } else {
                crate::d3d12::cmdlist::upscale_temporal_denoised(cmd, denoised)
            }
        } else {
            crate::d3d12::cmdlist::upscale_resources_subrect(
                cmd,
                output,
                color,
                render_size,
                upscale_size,
                color_origin,
                output_origin,
            )
        };
        if encoded {
            mark_sl_eval_done(vp_id);
            OK
        } else {
            ERROR_INVALID_PARAMETER
        }
    } else {
        // K_FEATURE_DLSS_G (1000): explicit evaluate path for frame interpolation.
        let hudless = tags.get(&K_BUFFER_TYPE_HUDLESS_COLOR).copied();
        let backbuffer = tags.get(&K_BUFFER_TYPE_BACKBUFFER).copied();
        let scaling_in = tags.get(&K_BUFFER_TYPE_SCALING_INPUT_COLOR).copied();
        let scaling_out = tags.get(&K_BUFFER_TYPE_SCALING_OUTPUT_COLOR).copied();
        let color_in = hudless.or(scaling_in).or(backbuffer);
        let color_out = scaling_out.or(backbuffer).or(scaling_in);
        let depth = tags
            .get(&K_BUFFER_TYPE_DEPTH)
            .or_else(|| tags.get(&K_BUFFER_TYPE_LINEAR_DEPTH))
            .copied();
        let mvec = tags.get(&K_BUFFER_TYPE_MOTION_VECTORS).copied();
        let ui = tags
            .get(&K_BUFFER_TYPE_UI_COLOR_AND_ALPHA)
            .or_else(|| tags.get(&K_BUFFER_TYPE_UI_ALPHA))
            .copied();
        let distortion = tags.get(&K_BUFFER_TYPE_BIDIRECTIONAL_DISTORTION).copied();
        let (Some(color_in), Some(color_out), Some(depth), Some(mvec)) =
            (color_in, color_out, depth, mvec)
        else {
            log::warn!(
                target: "d3d",
                "slEvaluateFeature(DLSS_G, vp={vp_id}): missing required color/output/depth/motion tags -> eErrorInvalidParameter"
            );
            return ERROR_INVALID_PARAMETER;
        };
        if cmd.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        let now_ns = crate::hitch::now_ns();
        let delta_time = if last_g_ns != 0 && now_ns > last_g_ns {
            (((now_ns - last_g_ns) as f64) / 1e9).clamp(1.0 / 240.0, 0.1) as f32
        } else {
            1.0 / 60.0
        };
        let desc = build_dlssg_desc(
            vp_id,
            color_in,
            color_out,
            depth,
            mvec,
            ui,
            distortion,
            hudless.is_some(),
            opts_g,
            consts,
            first_eval || last_g_ns == 0,
            delta_time,
            |p| crate::d3d12::cmdlist::resource_dimensions(p as *mut c_void),
        );
        if should_log {
            log::info!(
                target: "d3d",
                "slEvaluateFeature(DLSS_G, vp={vp_id}): mode={} frames={} render={}x{} out={}x{} mv_scale=({:.2},{:.2}) jitter=({:.3},{:.3}) delta_t={:.4} depth_rev={} ui={} ui_composited={} distortion={} dynamic_fps={:.1} ui_recomp={} frame_interp={}",
                opts_g.mode,
                opts_g.num_frames_to_generate,
                desc.input_size[0],
                desc.input_size[1],
                desc.output_size[0],
                desc.output_size[1],
                desc.motion_vector_scale[0],
                desc.motion_vector_scale[1],
                desc.jitter_offset[0],
                desc.jitter_offset[1],
                desc.delta_time,
                desc.depth_reversed,
                ui.is_some(),
                desc.ui_composited,
                distortion.is_some(),
                opts_g.dynamic_target_frame_rate,
                opts_g.enable_user_interface_recomposition,
                crate::d3d12::cmdlist::frame_interpolate_enabled(),
            );
        }
        match crate::d3d12::cmdlist::frame_interpolate(cmd, desc) {
            crate::d3d12::cmdlist::FrameInterpolateStatus::Encoded => {
                mark_sl_eval_done(vp_id);
                let mut st = state().lock().unwrap();
                if let Some(entry) = st.viewports.get_mut(&vp_id) {
                    entry.last_dlssg_ns = now_ns;
                }
                OK
            }
            crate::d3d12::cmdlist::FrameInterpolateStatus::InvalidArgs => ERROR_INVALID_PARAMETER,
            crate::d3d12::cmdlist::FrameInterpolateStatus::Unavailable => {
                ERROR_FEATURE_NOT_SUPPORTED
            }
            crate::d3d12::cmdlist::FrameInterpolateStatus::Failed => ERROR_D3D_API,
        }
    }
}

unsafe fn mark_sl_eval_done(vp_id: u32) {
    let mut st = state().lock().unwrap();
    if let Some(entry) = st.viewports.get_mut(&vp_id) {
        entry.first_eval = false;
        entry.logged_first_eval = true;
    }
}

fn tagged_ptr(b: Option<TaggedBuf>) -> *mut c_void {
    b.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void)
}

fn optimal_render_size(mode: u32, upscale_size: [u32; 2], fallback: [u32; 2]) -> [u32; 2] {
    let (ow, oh, _, _, _, _) = compute_optimal_settings(mode, upscale_size[0], upscale_size[1]);
    if ow > 0 && oh > 0 { [ow, oh] } else { fallback }
}

unsafe fn resolve_optimal_render_size(
    kind: crate::dlssg_host::NgxKind,
    mode: u32,
    render_preset: u32,
    upscale_size: [u32; 2],
    fallback: [u32; 2],
) -> [u32; 2] {
    if mode > 0 && upscale_size[0] > 0 && upscale_size[1] > 0 {
        let (ow, oh, _, _, _, _) =
            resolve_optimal_settings(kind, mode, render_preset, upscale_size[0], upscale_size[1]);
        if ow > 0 && oh > 0 {
            return [ow, oh];
        }
    }
    optimal_render_size(mode, upscale_size, fallback)
}

fn select_rr_depth(hw_depth: Option<TaggedBuf>, linear_depth: Option<TaggedBuf>) -> (Option<TaggedBuf>, bool) {
    (linear_depth.or(hw_depth), linear_depth.is_none())
}

fn dlssg_dynamic_res(opts_g: DlssGOpts) -> bool {
    const DLSSG_FLAG_DYNAMIC_RES: u32 = 1 << 1;
    (opts_g.flags & DLSSG_FLAG_DYNAMIC_RES) != 0
        || (opts_g.dynamic_res_width > 0 && opts_g.dynamic_res_height > 0)
}

fn build_dlss_denoised_desc(
    base: crate::d3d12::cmdlist::TemporalUpscaleDesc,
    albedo: Option<TaggedBuf>,
    specular_albedo: Option<TaggedBuf>,
    normal: Option<TaggedBuf>,
    roughness: Option<TaggedBuf>,
    specular_hit_distance: Option<TaggedBuf>,
    transparency_overlay: Option<TaggedBuf>,
) -> crate::d3d12::cmdlist::DenoisedUpscaleDesc {
    crate::d3d12::cmdlist::DenoisedUpscaleDesc {
        base,
        diffuse_albedo: tagged_ptr(albedo),
        specular_albedo: tagged_ptr(specular_albedo),
        normal: tagged_ptr(normal),
        roughness: tagged_ptr(roughness),
        specular_hit_distance: tagged_ptr(specular_hit_distance),
        transparency_overlay: tagged_ptr(transparency_overlay),
        normal_roughness_packed: false,
        world_to_view: None,
        view_to_clip: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_dlssg_desc<F>(
    vp_id: u32,
    color_in: TaggedBuf,
    color_out: TaggedBuf,
    depth: TaggedBuf,
    mvec: TaggedBuf,
    ui: Option<TaggedBuf>,
    distortion: Option<TaggedBuf>,
    color_is_hudless: bool,
    opts: DlssGOpts,
    consts: SlConsts,
    first_eval: bool,
    delta_time: f32,
    mut query_dims: F,
) -> crate::d3d12::cmdlist::FrameInterpolateDesc
where
    F: FnMut(usize) -> Option<[u32; 2]>,
{
    let color_dims = if color_in.res_size[0] > 0 && color_in.res_size[1] > 0 {
        color_in.res_size
    } else {
        query_dims(color_in.native).unwrap_or([0, 0])
    };
    let output_size = if color_out.extent.width > 0 && color_out.extent.height > 0 {
        [color_out.extent.width, color_out.extent.height]
    } else if color_out.res_size[0] > 0 && color_out.res_size[1] > 0 {
        color_out.res_size
    } else if opts.color_width > 0 && opts.color_height > 0 {
        [opts.color_width, opts.color_height]
    } else {
        color_dims
    };
    let depth_dims = if depth.res_size[0] > 0 && depth.res_size[1] > 0 {
        depth.res_size
    } else {
        query_dims(depth.native).unwrap_or([0, 0])
    };
    let input_size = if depth.extent.width > 0 && depth.extent.height > 0 {
        [depth.extent.width, depth.extent.height]
    } else if opts.mvec_depth_width > 0 && opts.mvec_depth_height > 0 {
        [opts.mvec_depth_width, opts.mvec_depth_height]
    } else {
        depth_dims
    };
    let mv_scale = if consts.mvec_scale[0].is_finite()
        && consts.mvec_scale[1].is_finite()
        && input_size[0] > 0
        && input_size[1] > 0
    {
        [
            consts.mvec_scale[0] * input_size[0] as f32,
            consts.mvec_scale[1] * input_size[1] as f32,
        ]
    } else {
        [1.0, 1.0]
    };
    let ui_composited = !color_is_hudless && ui.is_some();
    crate::d3d12::cmdlist::FrameInterpolateDesc {
        context_id: streamline_fg_context_id(vp_id),
        output: color_out.native as *mut c_void,
        color: color_in.native as *mut c_void,
        prev_color: std::ptr::null_mut(),
        depth: depth.native as *mut c_void,
        motion: mvec.native as *mut c_void,
        ui: tagged_ptr(ui),
        distortion: tagged_ptr(distortion),
        output_size,
        input_size,
        motion_vector_scale: mv_scale,
        jitter_offset: consts.jitter_offset,
        reset: consts.reset || first_eval,
        depth_reversed: consts.depth_inverted,
        delta_time,
        near_plane: consts.camera_near,
        far_plane: consts.camera_far,
        field_of_view: consts.camera_fov,
        aspect_ratio: consts.camera_aspect_ratio,
        ui_composited,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_dlss_temporal_desc<F>(
    vp_id: u32,
    color_in: TaggedBuf,
    color_out: TaggedBuf,
    depth: Option<TaggedBuf>,
    mvec: Option<TaggedBuf>,
    exposure: Option<TaggedBuf>,
    reactive: Option<TaggedBuf>,
    opts: DlssOpts,
    consts: SlConsts,
    first_eval: bool,
    mut query_dims: F,
) -> crate::d3d12::cmdlist::TemporalUpscaleDesc
where
    F: FnMut(usize) -> Option<[u32; 2]>,
{
    let color_tex_dims = if color_in.res_size[0] > 0 && color_in.res_size[1] > 0 {
        color_in.res_size
    } else {
        query_dims(color_in.native).unwrap_or([0, 0])
    };
    let render_size = if color_in.extent.width > 0 && color_in.extent.height > 0 {
        [color_in.extent.width, color_in.extent.height]
    } else {
        color_tex_dims
    };

    let out_tex_dims = if color_out.res_size[0] > 0 && color_out.res_size[1] > 0 {
        color_out.res_size
    } else {
        query_dims(color_out.native).unwrap_or([0, 0])
    };
    let upscale_size = if color_out.extent.width > 0 && color_out.extent.height > 0 {
        [color_out.extent.width, color_out.extent.height]
    } else if opts.output_width > 0 && opts.output_height > 0 {
        [opts.output_width, opts.output_height]
    } else {
        out_tex_dims
    };

    // Detect high-resolution motion vectors (matching `sl.dlss/dlssEntry.cpp` and `sl.dlss_d`).
    let out_res_mv = mvec.is_some_and(|mv| {
        let mv_dims = if mv.extent.width > 0 && mv.extent.height > 0 {
            [mv.extent.width, mv.extent.height]
        } else if mv.res_size[0] > 0 && mv.res_size[1] > 0 {
            mv.res_size
        } else {
            query_dims(mv.native).unwrap_or([0, 0])
        };
        upscale_size[0] > 0
            && upscale_size[1] > 0
            && render_size != upscale_size
            && (mv_dims[0] > render_size[0] || mv_dims[1] > render_size[1])
    });

    // Streamline `sl::Constants::mvecScale` normalizes raw motion vectors into [-1, 1] UV space;
    // multiply by `(renderWidth, renderHeight)` to produce pixel-space MV scale for MetalFX
    // (matching official `sl.dlss/dlssEntry.cpp:704-705`).
    let mv_scale = if consts.mvec_scale[0].is_finite()
        && consts.mvec_scale[1].is_finite()
        && render_size[0] > 0
        && render_size[1] > 0
    {
        [
            consts.mvec_scale[0] * render_size[0] as f32,
            consts.mvec_scale[1] * render_size[1] as f32,
        ]
    } else {
        [1.0, 1.0]
    };

    let exposure_ptr = exposure.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void);
    let reactive_ptr = reactive.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void);
    let auto_exposure = opts.use_auto_exposure
        || (opts.color_buffers_hdr && exposure_ptr.is_null() && (opts.pre_exposure - 1.0).abs() < 1e-4);

    let dynamic_resolution = render_size[0] > 0
        && render_size[1] > 0
        && color_tex_dims[0] > 0
        && color_tex_dims[1] > 0
        && render_size != color_tex_dims;

    crate::d3d12::cmdlist::TemporalUpscaleDesc {
        context_id: streamline_context_id(vp_id),
        output: color_out.native as *mut c_void,
        color: color_in.native as *mut c_void,
        depth: depth.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
        motion: mvec.map_or(std::ptr::null_mut(), |b| b.native as *mut c_void),
        exposure: exposure_ptr,
        reactive_mask: reactive_ptr,
        render_size,
        upscale_size,
        jitter_offset: consts.jitter_offset,
        motion_vector_scale: mv_scale,
        reset: consts.reset || first_eval,
        depth_reversed: consts.depth_inverted,
        pre_exposure: opts.pre_exposure,
        exposure_scale: opts.exposure_scale,
        auto_exposure,
        dynamic_resolution,
        output_resolution_motion_vectors: out_res_mv,
        jittered_motion_vectors: consts.motion_vectors_jittered,
        color_is_hdr: Some(opts.color_buffers_hdr),
        render_preset: opts.render_preset,
        color_origin: [color_in.extent.left, color_in.extent.top],
        depth_origin: depth.map_or([0, 0], |b| [b.extent.left, b.extent.top]),
        motion_origin: mvec.map_or([0, 0], |b| [b.extent.left, b.extent.top]),
        reactive_origin: reactive.map_or([0, 0], |b| [b.extent.left, b.extent.top]),
        output_origin: [color_out.extent.left, color_out.extent.top],
        camera_near: consts.camera_near_opt,
        camera_far: consts.camera_far_opt,
        camera_fov_deg: consts.camera_fov_deg,
    }
}

/// No proxies exist: the base interface is the interface.
pub unsafe extern "win64" fn slUpgradeInterface(base: *mut *mut c_void) -> i32 {
    if base.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    OK
}

/// Register dynamically returned Streamline feature functions with `VA_DISPATCH`
/// so translated guest code on ARM64 can invoke pointers obtained via `slGetFeatureFunction`.
pub(crate) fn register_host_thunks() {
    for addr in [
        sl_dlss_get_optimal_settings as *const () as usize,
        sl_dlss_set_options as *const () as usize,
        sl_dlss_get_state as *const () as usize,
        sl_dlssd_get_optimal_settings as *const () as usize,
        sl_dlssd_set_options as *const () as usize,
        sl_dlssd_get_state as *const () as usize,
        sl_dlssg_set_options as *const () as usize,
        sl_dlssg_get_state as *const () as usize,
        sl_reflex_get_state as *const () as usize,
        sl_reflex_sleep as *const () as usize,
        sl_reflex_set_options as *const () as usize,
        sl_reflex_set_camera_data as *const () as usize,
        sl_reflex_get_predicted_camera_data as *const () as usize,
        sl_pcl_get_state as *const () as usize,
        sl_pcl_set_marker as *const () as usize,
        sl_pcl_set_options as *const () as usize,
    ] {
        crate::register_native_va(addr as u64, addr);
    }
}

pub unsafe extern "win64" fn slGetNativeInterface(proxy: *mut c_void, base: *mut *mut c_void) -> i32 {
    if base.is_null() || proxy.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    crate::d3d12::com::com_add_ref(proxy);
    std::ptr::write_unaligned(base, proxy);
    OK
}

pub unsafe extern "win64" fn slGetFeatureFunction(
    feature: u32,
    name: *const c_char,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let n = if name.is_null() {
        String::new()
    } else {
        CStr::from_ptr(name).to_string_lossy().into_owned()
    };
    let api = state().lock().unwrap().render_api;
    if feature_supported_for_api(feature, api) {
        let ptr: Option<*mut c_void> = match (feature, n.as_str()) {
            (K_FEATURE_DLSS, "slDLSSGetOptimalSettings") => {
                Some(sl_dlss_get_optimal_settings as *mut c_void)
            }
            (K_FEATURE_DLSS, "slDLSSSetOptions") => Some(sl_dlss_set_options as *mut c_void),
            (K_FEATURE_DLSS, "slDLSSGetState") => Some(sl_dlss_get_state as *mut c_void),
            (K_FEATURE_DLSS_RR, "slDLSSDGetOptimalSettings") => {
                Some(sl_dlssd_get_optimal_settings as *mut c_void)
            }
            (K_FEATURE_DLSS_RR, "slDLSSDSetOptions") => {
                Some(sl_dlssd_set_options as *mut c_void)
            }
            (K_FEATURE_DLSS_RR, "slDLSSDGetState") => Some(sl_dlssd_get_state as *mut c_void),
            (K_FEATURE_DLSS_G, "slDLSSGSetOptions") => {
                Some(sl_dlssg_set_options as *mut c_void)
            }
            (K_FEATURE_DLSS_G, "slDLSSGGetState") => Some(sl_dlssg_get_state as *mut c_void),
            (K_FEATURE_REFLEX, "slReflexGetState") => Some(sl_reflex_get_state as *mut c_void),
            (K_FEATURE_REFLEX, "slReflexSleep") => Some(sl_reflex_sleep as *mut c_void),
            (K_FEATURE_REFLEX, "slReflexSetOptions") => Some(sl_reflex_set_options as *mut c_void),
            (K_FEATURE_REFLEX, "slReflexSetCameraData") => {
                Some(sl_reflex_set_camera_data as *mut c_void)
            }
            (K_FEATURE_REFLEX, "slReflexGetPredictedCameraData") => {
                Some(sl_reflex_get_predicted_camera_data as *mut c_void)
            }
            (K_FEATURE_PCL, "slPCLGetState") => Some(sl_pcl_get_state as *mut c_void),
            (K_FEATURE_PCL, "slPCLSetMarker") => Some(sl_pcl_set_marker as *mut c_void),
            (K_FEATURE_PCL, "slPCLSetOptions") => Some(sl_pcl_set_options as *mut c_void),
            _ => None,
        };
        if let Some(p) = ptr {
            let addr = p as usize;
            crate::register_native_va(addr as u64, addr);
            crate::debug_assert_guest_callable(addr, "slGetFeatureFunction");
            std::ptr::write_unaligned(out, p);
            return OK;
        }
        log::info!(
            "sl.interposer (builtin): slGetFeatureFunction({}, {n:?}) -> null, eErrorFeatureMissing",
            feature_name(feature)
        );
        return ERROR_FEATURE_MISSING;
    }
    log::info!(
        "sl.interposer (builtin): slGetFeatureFunction({}, {n:?}) -> null, eErrorFeatureNotSupported",
        feature_name(feature)
    );
    ERROR_FEATURE_NOT_SUPPORTED
}

pub unsafe extern "win64" fn slSetD3DDevice(dev: *mut c_void) -> i32 {
    log::debug!("slSetD3DDevice({dev:?})");
    crate::dlssg_host::set_device(dev);
    OK
}

// ---------------------------------------------------------------------------
// Frame tokens: `struct FrameToken { virtual operator uint32_t() const = 0; }`
// ---------------------------------------------------------------------------

/// Layout: vptr, then `sl::BaseStructure` {next, structType, structVersion}.
#[repr(C)]
struct FrameToken {
    vtbl: *const usize,
    next: usize,
    struct_type: Guid,
    struct_version: usize,
    index: AtomicU32,
}

unsafe extern "win64" fn frame_token_value(this: *const FrameToken) -> u32 {
    (*this).index.load(Ordering::Acquire)
}

/// Streamline keeps a small ring of tokens; the game holds the pointer for
/// the frame. A ring of 64 static tokens is plenty.
const RING: usize = 64;

fn tokens() -> &'static [FrameToken] {
    static T: OnceLock<usize> = OnceLock::new();
    let p = *T.get_or_init(|| {
        let vt = crate::d3d12::com::build_vtable(
            "sl::FrameToken",
            &[("operator uint32_t", Some(frame_token_value as *const ()))],
        );
        let v: Vec<FrameToken> = (0..RING)
            .map(|_| FrameToken {
                vtbl: vt,
                next: 0,
                struct_type: FRAME_TOKEN_TYPE,
                struct_version: 1,
                index: AtomicU32::new(0),
            })
            .collect();
        Box::leak(v.into_boxed_slice()).as_ptr() as usize
    });
    unsafe { std::slice::from_raw_parts(p as *const FrameToken, RING) }
}

static FRAME: AtomicU32 = AtomicU32::new(0);

pub unsafe extern "win64" fn slGetNewFrameToken(
    token: *mut *const c_void,
    frame_index: *const u32,
) -> i32 {
    if token.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let idx = if frame_index.is_null() {
        FRAME.fetch_add(1, Ordering::AcqRel)
    } else {
        std::ptr::read_unaligned(frame_index)
    };
    let t = &tokens()[idx as usize % RING];
    t.index.store(idx, Ordering::Release);
    std::ptr::write_unaligned(token, t as *const FrameToken as *const c_void);
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    const RENDER_API_D3D11: u32 = 0;
    const RENDER_API_VULKAN: u32 = 2;

    fn mk_base(g: Guid, v: usize) -> SlBaseStructure {
        SlBaseStructure {
            next: std::ptr::null(),
            struct_type: g,
            struct_version: v,
        }
    }

    #[test]
    fn frame_tokens_and_dlss_feature_lifecycle() {
        unsafe {
            // Initialize Streamline on D3D12 with DLSS + Reflex + DLSS_G requested.
            let feats = [K_FEATURE_DLSS, 3u32, 1000u32];
            let pref = SlPreferencesPrefix {
                base: mk_base(PREFERENCES_TYPE, 1),
                show_console: 0,
                _pad0: [0; 3],
                log_level: 1,
                paths_to_plugins: std::ptr::null(),
                num_paths_to_plugins: 0,
                _pad1: 0,
                path_to_logs_and_data: std::ptr::null(),
                allocate_callback: std::ptr::null(),
                release_callback: std::ptr::null(),
                log_message_callback: std::ptr::null(),
                flags: 0,
                features_to_load: feats.as_ptr(),
                num_features_to_load: feats.len() as u32,
                application_id: 0,
                engine: 0,
                _pad2: 0,
                engine_version: std::ptr::null(),
                project_id: std::ptr::null(),
                render_api: RENDER_API_D3D12,
            };
            assert_eq!(slInit(&pref as *const _ as *const c_void, 0x0002_0007_0002_fedc), OK);

            let mut t: *const c_void = std::ptr::null();
            assert_eq!(slGetNewFrameToken(&mut t, &41), OK);
            let vt = *(t as *const *const usize);
            let f: unsafe extern "win64" fn(*const c_void) -> u32 = std::mem::transmute(*vt);
            assert_eq!(f(t), 41);

            // DLSS SR / Frame Generation / Ray Reconstruction are supported on D3D12;
            // NVIDIA-only features (Reflex, etc.) remain unsupported.
            assert_eq!(slIsFeatureSupported(K_FEATURE_DLSS, std::ptr::null()), OK);
            assert_eq!(slIsFeatureSupported(3, std::ptr::null()), ERROR_FEATURE_NOT_SUPPORTED);
            assert_eq!(slIsFeatureSupported(K_FEATURE_DLSS_G, std::ptr::null()), OK);
            assert_eq!(slIsFeatureSupported(K_FEATURE_DLSS_RR, std::ptr::null()), OK);
            assert_eq!(slIsFeatureSupported(1002, std::ptr::null()), ERROR_FEATURE_NOT_SUPPORTED);

            let mut loaded = false;
            assert_eq!(slIsFeatureLoaded(K_FEATURE_DLSS, &mut loaded), OK);
            assert!(loaded);
            // DLSS_G was requested in the slInit feature list, DLSS_RR was not.
            assert_eq!(slIsFeatureLoaded(K_FEATURE_DLSS_G, &mut loaded), OK);
            assert!(loaded);
            assert_eq!(slIsFeatureLoaded(K_FEATURE_DLSS_RR, &mut loaded), OK);
            assert!(!loaded);
            assert_eq!(slIsFeatureLoaded(1002, &mut loaded), ERROR_FEATURE_NOT_SUPPORTED);
            assert!(!loaded);

            // Feature requirements & version for DLSS.
            let mut req = SlFeatureRequirementsPrefix {
                base: mk_base(guid("66714097-ac6d-4bc6-8915-1e0f55a6b61f"), 1),
                flags: 0,
                max_num_cpu_threads: 0,
                max_num_viewports: 0,
                num_required_tags: 0,
                required_tags: std::ptr::null(),
                os_version_detected: SlVersion::default(),
                os_version_required: SlVersion::default(),
                driver_version_detected: SlVersion::default(),
                driver_version_required: SlVersion::default(),
            };
            assert_eq!(slGetFeatureRequirements(K_FEATURE_DLSS, &mut req as *mut _ as *mut c_void), OK);
            assert_eq!(req.flags, FEATURE_REQ_D3D12_SUPPORTED);
            assert_eq!(req.num_required_tags, 4);
            assert!(!req.required_tags.is_null());
            assert_eq!(slGetFeatureRequirements(K_FEATURE_DLSS_RR, &mut req as *mut _ as *mut c_void), OK);
            assert_eq!(req.num_required_tags, 8);
            assert_eq!(slGetFeatureRequirements(K_FEATURE_DLSS_G, &mut req as *mut _ as *mut c_void), OK);
            assert_eq!(req.num_required_tags, 2);

            let mut ver = SlFeatureVersion {
                base: mk_base(guid("6d5b51f0-076b-486d-9995-5a561043f5c1"), 1),
                version_sl: SlVersion::default(),
                version_ngx: SlVersion::default(),
            };
            assert_eq!(slGetFeatureVersion(K_FEATURE_DLSS, &mut ver as *mut _ as *mut c_void), OK);
            assert_eq!(ver.version_sl.major, 2);
            assert_eq!(ver.version_sl.minor, 14);
            assert_eq!(ver.version_ngx.major, 3);

            // Feature functions resolve for DLSS / DLSS_RR / DLSS_G, fail cleanly for unsupported features.
            let mut fn_opt: *mut c_void = std::ptr::null_mut();
            let mut fn_set: *mut c_void = std::ptr::null_mut();
            let mut fn_state: *mut c_void = std::ptr::null_mut();
            assert_eq!(slGetFeatureFunction(K_FEATURE_DLSS, c"slDLSSGetOptimalSettings".as_ptr(), &mut fn_opt), OK);
            assert_eq!(slGetFeatureFunction(K_FEATURE_DLSS, c"slDLSSSetOptions".as_ptr(), &mut fn_set), OK);
            assert_eq!(slGetFeatureFunction(K_FEATURE_DLSS, c"slDLSSGetState".as_ptr(), &mut fn_state), OK);
            assert!(!fn_opt.is_null() && !fn_set.is_null() && !fn_state.is_null());

            let mut d_opt: *mut c_void = std::ptr::null_mut();
            let mut d_set: *mut c_void = std::ptr::null_mut();
            let mut d_state: *mut c_void = std::ptr::null_mut();
            assert_eq!(slGetFeatureFunction(K_FEATURE_DLSS_RR, c"slDLSSDGetOptimalSettings".as_ptr(), &mut d_opt), OK);
            assert_eq!(slGetFeatureFunction(K_FEATURE_DLSS_RR, c"slDLSSDSetOptions".as_ptr(), &mut d_set), OK);
            assert_eq!(slGetFeatureFunction(K_FEATURE_DLSS_RR, c"slDLSSDGetState".as_ptr(), &mut d_state), OK);
            assert!(!d_opt.is_null() && !d_set.is_null() && !d_state.is_null());

            let mut g_set: *mut c_void = std::ptr::null_mut();
            let mut g_state: *mut c_void = std::ptr::null_mut();
            assert_eq!(slGetFeatureFunction(K_FEATURE_DLSS_G, c"slDLSSGSetOptions".as_ptr(), &mut g_set), OK);
            assert_eq!(slGetFeatureFunction(K_FEATURE_DLSS_G, c"slDLSSGGetState".as_ptr(), &mut g_state), OK);
            assert!(!g_set.is_null() && !g_state.is_null());

            let mut bad_fn: *mut c_void = 1 as *mut c_void;
            assert_eq!(slGetFeatureFunction(3, c"slReflexSleep".as_ptr(), &mut bad_fn), ERROR_FEATURE_NOT_SUPPORTED);
            assert!(bad_fn.is_null());

            // Invoke slDLSSGetOptimalSettings for Quality (3) at 1920x1080 -> 1280x720.
            let opts_q = SlDlssOptionsV1 {
                base: mk_base(DLSS_OPTIONS_TYPE, 1),
                mode: 3, // eMaxQuality
                output_width: 1920,
                output_height: 1080,
                sharpness: 0.0,
                pre_exposure: 1.0,
                exposure_scale: 1.0,
                color_buffers_hdr: SL_BOOL_TRUE,
                indicator_invert_axis_x: SL_BOOL_FALSE,
                indicator_invert_axis_y: SL_BOOL_FALSE,
                _pad0: 0,
                dlaa_preset: 0,
                quality_preset: 0,
                balanced_preset: 0,
                performance_preset: 0,
                ultra_performance_preset: 0,
                ultra_quality_preset: 0,
            };
            let mut opt_out = SlDlssOptimalSettings {
                base: mk_base(guid("ef1d0957-fd58-4df7-b504-8b69d8aa6b76"), 1),
                optimal_render_width: 0,
                optimal_render_height: 0,
                optimal_sharpness: 0.0,
                render_width_min: 0,
                render_height_min: 0,
                render_width_max: 0,
                render_height_max: 0,
            };
            let get_opt: unsafe extern "win64" fn(*const c_void, *mut c_void) -> i32 = std::mem::transmute(fn_opt);
            assert_eq!(get_opt(&opts_q as *const _ as *const c_void, &mut opt_out as *mut _ as *mut c_void), OK);
            assert_eq!((opt_out.optimal_render_width, opt_out.optimal_render_height), (1280, 720));
            assert_eq!((opt_out.render_width_max, opt_out.render_height_max), (1920, 1080));
            assert_eq!((opt_out.render_width_min, opt_out.render_height_min), (640, 360));

            // SetOptions + GetState + AllocateResources.
            let vp = SlViewportHandle { base: mk_base(VIEWPORT_HANDLE_TYPE, 1), value: 7 };
            let set_opts: unsafe extern "win64" fn(*const c_void, *const c_void) -> i32 = std::mem::transmute(fn_set);
            let get_state: unsafe extern "win64" fn(*const c_void, *mut c_void) -> i32 = std::mem::transmute(fn_state);
            assert_eq!(set_opts(&vp as *const _ as *const c_void, &opts_q as *const _ as *const c_void), OK);
            assert_eq!(slAllocateResources(std::ptr::null_mut(), K_FEATURE_DLSS, &vp as *const _ as *const u32), OK);
            let mut dlss_st = SlDlssState {
                base: mk_base(guid("9366b056-8c01-463c-bb91-e68782636ce9"), 1),
                estimated_vram_usage_in_bytes: 0,
            };
            assert_eq!(get_state(&vp as *const _ as *const c_void, &mut dlss_st as *mut _ as *mut c_void), OK);
            assert!(dlss_st.estimated_vram_usage_in_bytes > 0);

            // DLSS 4.5 options v3: useAutoExposure (0x54) and alphaUpscalingEnabled (0x55).
            let mut opts_v3 = SlDlssOptionsV1 {
                base: mk_base(DLSS_OPTIONS_TYPE, 3),
                mode: 3,
                output_width: 1920,
                output_height: 1080,
                sharpness: 0.0,
                pre_exposure: 1.0,
                exposure_scale: 1.0,
                color_buffers_hdr: SL_BOOL_TRUE,
                indicator_invert_axis_x: SL_BOOL_FALSE,
                indicator_invert_axis_y: SL_BOOL_FALSE,
                _pad0: 0,
                dlaa_preset: 0,
                quality_preset: 0,
                balanced_preset: 0,
                performance_preset: 0,
                ultra_performance_preset: 0,
                ultra_quality_preset: 0,
            };
            let opts_v3_bytes = &mut opts_v3 as *mut SlDlssOptionsV1 as *mut u8;
            *opts_v3_bytes.add(0x54) = SL_BOOL_TRUE;
            *opts_v3_bytes.add(0x55) = SL_BOOL_TRUE;
            let parsed_v3 = read_dlss_options(&opts_v3 as *const _ as *const c_void);
            assert!(parsed_v3.use_auto_exposure);
            assert!(parsed_v3.alpha_upscaling_enabled);

            // DLSS Ray Reconstruction: DLSSDOptions / OptimalSettings / State.
            let mut d_opts: SlDlssDOptionsV1 = std::mem::zeroed();
            d_opts.base = mk_base(DLSS_D_OPTIONS_TYPE, 3);
            d_opts.mode = 3; // eMaxQuality
            d_opts.output_width = 1920;
            d_opts.output_height = 1080;
            d_opts.color_buffers_hdr = SL_BOOL_TRUE;
            d_opts.pre_exposure = 1.0;
            d_opts.exposure_scale = 1.0;
            d_opts.normal_roughness_mode = 1; // ePacked
            d_opts.world_to_camera_view = identity_matrix();
            d_opts.camera_view_to_world = identity_matrix();
            d_opts.alpha_upscaling_enabled = SL_BOOL_TRUE;
            d_opts.dlaa_preset = 12; // ePresetL
            d_opts.quality_preset = 13; // ePresetM
            let parsed_d = read_dlssd_options(&d_opts as *const _ as *const c_void);
            assert_eq!(parsed_d.mode, 3);
            assert_eq!(parsed_d.normal_roughness_mode, 1);
            assert!(parsed_d.alpha_upscaling_enabled);
            assert_eq!(parsed_d.world_to_camera_view, identity_matrix());
            let get_d_opt: unsafe extern "win64" fn(*const c_void, *mut c_void) -> i32 = std::mem::transmute(d_opt);
            let set_d: unsafe extern "win64" fn(*const c_void, *const c_void) -> i32 = std::mem::transmute(d_set);
            let get_d_state: unsafe extern "win64" fn(*const c_void, *mut c_void) -> i32 = std::mem::transmute(d_state);
            let mut d_opt_out: SlDlssDOptimalSettings = std::mem::zeroed();
            d_opt_out.base = mk_base(guid("fbd0c637-a28f-41f2-bc91-b421faee8e1e"), 1);
            assert_eq!(get_d_opt(&d_opts as *const _ as *const c_void, &mut d_opt_out as *mut _ as *mut c_void), OK);
            assert_eq!((d_opt_out.optimal_render_width, d_opt_out.optimal_render_height), (1280, 720));
            assert_eq!(set_d(&vp as *const _ as *const c_void, &d_opts as *const _ as *const c_void), OK);
            assert_eq!(slAllocateResources(std::ptr::null_mut(), K_FEATURE_DLSS_RR, &vp as *const _ as *const u32), OK);
            let mut d_state_out: SlDlssDState = std::mem::zeroed();
            d_state_out.base = mk_base(guid("71873c14-f8ca-4767-9eaf-3b4393ea98fa"), 1);
            assert_eq!(get_d_state(&vp as *const _ as *const c_void, &mut d_state_out as *mut _ as *mut c_void), OK);
            assert!(d_state_out.estimated_vram_usage_in_bytes > 0);
            {
                let st = state().lock().unwrap();
                let stored = st.viewports.get(&7).unwrap().dlssd_opts;
                assert_eq!(stored.mode, 3);
                assert_eq!(stored.normal_roughness_mode, 1);
            }

            // DLSS 4.5 Frame Generation: DLSSGOptions v5 (dynamic MFG target FPS) + State v4.
            let mut g_opts: SlDlssGOptionsV1 = std::mem::zeroed();
            g_opts.base = mk_base(DLSS_G_OPTIONS_TYPE, 5);
            g_opts.mode = 3; // eDynamic
            g_opts.num_frames_to_generate = 2;
            g_opts.flags = 1 << 2; // eRequestVRAMEstimate
            g_opts.color_width = 2560;
            g_opts.color_height = 1440;
            g_opts.dynamic_target_frame_rate = 120.0;
            g_opts.enable_user_interface_recomposition = SL_BOOL_TRUE;
            let parsed_g = read_dlssg_options(&g_opts as *const _ as *const c_void);
            assert_eq!(parsed_g.mode, 3);
            assert_eq!(parsed_g.num_frames_to_generate, 2);
            assert_eq!(parsed_g.flags, 1 << 2);
            assert_eq!(parsed_g.dynamic_target_frame_rate, 120.0);
            assert!(parsed_g.enable_user_interface_recomposition);
            let set_g: unsafe extern "win64" fn(*const c_void, *const c_void) -> i32 = std::mem::transmute(g_set);
            let get_g_state: unsafe extern "win64" fn(*const c_void, *mut c_void, *const c_void) -> i32 =
                std::mem::transmute(g_state);
            assert_eq!(set_g(&vp as *const _ as *const c_void, &g_opts as *const _ as *const c_void), OK);
            let mut g_state_out: SlDlssGState = std::mem::zeroed();
            g_state_out.base = mk_base(guid("cc8ac8e1-a179-44f5-97fa-e74112f9bc61"), 4);
            assert_eq!(
                get_g_state(
                    &vp as *const _ as *const c_void,
                    &mut g_state_out as *mut _ as *mut c_void,
                    &g_opts as *const _ as *const c_void,
                ),
                OK
            );
            assert_eq!(g_state_out.status, 0); // eOk
            assert_eq!(g_state_out.num_frames_to_generate_max, 1);
            assert_eq!(g_state_out.b_is_dynamic_mfg_supported, SL_BOOL_FALSE);
            assert_eq!(g_state_out.b_is_vsync_support_available, SL_BOOL_TRUE);
            assert!(g_state_out.estimated_vram_usage_in_bytes > 0);
            // Without eRequestVRAMEstimate the estimate stays zero (cheap per-frame query).
            g_opts.flags = 0;
            g_state_out.estimated_vram_usage_in_bytes = 1;
            assert_eq!(
                get_g_state(
                    &vp as *const _ as *const c_void,
                    &mut g_state_out as *mut _ as *mut c_void,
                    &g_opts as *const _ as *const c_void,
                ),
                OK
            );
            assert_eq!(g_state_out.estimated_vram_usage_in_bytes, 0);

            // Parameter validation on slSetTag / slSetConstants.
            assert_eq!(slSetTag(std::ptr::null(), std::ptr::null(), 1, std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(slSetTag(&vp as *const _ as *const u32, &vp as *const _ as *const c_void, 0, std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(slSetConstants(std::ptr::null(), t, std::ptr::null()), ERROR_INVALID_PARAMETER);
            assert_eq!(slSetConstants(&vp as *const _ as *const c_void, std::ptr::null(), std::ptr::null()), ERROR_INVALID_PARAMETER);

            // Vulkan and D3D11 RenderAPIs honestly report DLSS unsupported (D3D12-only MetalFX bridge).
            let mut vk_pref = pref;
            vk_pref.render_api = RENDER_API_VULKAN;
            assert_eq!(slInit(&vk_pref as *const _ as *const c_void, 0), OK);
            assert_eq!(slIsFeatureSupported(K_FEATURE_DLSS, std::ptr::null()), ERROR_FEATURE_NOT_SUPPORTED);
            let mut d11_pref = pref;
            d11_pref.render_api = RENDER_API_D3D11;
            assert_eq!(slInit(&d11_pref as *const _ as *const c_void, 0), OK);
            assert_eq!(slIsFeatureSupported(K_FEATURE_DLSS, std::ptr::null()), ERROR_FEATURE_NOT_SUPPORTED);
            assert_eq!(slShutdown(), OK);
        }
    }

    #[test]
    fn dlss_temporal_desc_maps_streamline_mvec_scale_extents_and_invalid_float() {
        let color_in = TaggedBuf {
            native: 0x1000,
            res_size: [1920, 1080],
            extent: SlExtent { top: 4, left: 8, width: 1280, height: 720 },
            lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
            present_epoch: 0,
        };
        let color_out = TaggedBuf {
            native: 0x2000,
            res_size: [1920, 1080],
            extent: SlExtent { top: 0, left: 0, width: 1920, height: 1080 },
            lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
            present_epoch: 0,
        };
        let depth = TaggedBuf {
            native: 0x3000,
            res_size: [1920, 1080],
            extent: SlExtent { top: 4, left: 8, width: 1280, height: 720 },
            lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
            present_epoch: 0,
        };
        let mvec = TaggedBuf {
            native: 0x4000,
            res_size: [1920, 1080],
            extent: SlExtent { top: 0, left: 0, width: 1920, height: 1080 },
            lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
            present_epoch: 0,
        };
        let opts = DlssOpts {
            mode: 3,
            output_width: 1920,
            output_height: 1080,
            pre_exposure: 1.0,
            exposure_scale: 1.0,
            color_buffers_hdr: true,
            use_auto_exposure: false,
            alpha_upscaling_enabled: false,
            render_preset: 0,
        };
        // Streamline mvecScale = (-1.0, 1.0) in [-1, 1] UV space -> (-1280.0, 720.0) in pixel space.
        let consts = SlConsts {
            jitter_offset: [0.25, -0.375],
            mvec_scale: [-1.0, 1.0],
            depth_inverted: true,
            camera_motion_included: Some(true),
            reset: false,
            motion_vectors_jittered: true,
            camera_near: 0.1,
            camera_far: 1000.0,
            camera_fov: 60.0,
            camera_aspect_ratio: 16.0 / 9.0,
            ..Default::default()
        };
        let desc = build_dlss_temporal_desc(
            1,
            color_in,
            color_out,
            Some(depth),
            Some(mvec),
            None,
            None,
            opts,
            consts,
            true,
            |_| None,
        );
        let desc_vp2 = build_dlss_temporal_desc(
            2,
            color_in,
            color_out,
            Some(depth),
            Some(mvec),
            None,
            None,
            opts,
            consts,
            true,
            |_| None,
        );
        assert_eq!(desc.context_id, streamline_context_id(1));
        assert_eq!(desc_vp2.context_id, streamline_context_id(2));
        assert_ne!(desc.context_id, desc_vp2.context_id);
        assert_ne!(desc.context_id, 0);
        assert_eq!(desc.render_size, [1280, 720]);
        assert_eq!(desc.upscale_size, [1920, 1080]);
        assert_eq!(desc.color_origin, [8, 4]); // [left, top]
        assert_eq!(desc.depth_origin, [8, 4]);
        assert_eq!(desc.motion_vector_scale, [-1280.0, 720.0]);
        assert_eq!(desc.jitter_offset, [0.25, -0.375]);
        assert!(desc.reset); // first_eval == true
        assert!(desc.depth_reversed);
        assert!(desc.auto_exposure); // HDR with no exposure texture and unit pre_exposure
        assert!(desc.dynamic_resolution); // subrect 1280x720 inside 1920x1080 backing texture
        assert!(desc.output_resolution_motion_vectors); // MV 1920x1080 != render 1280x720
        assert!(desc.jittered_motion_vectors);

        // `sl::INVALID_FLOAT` (f32::MAX) must be sanitized to safe defaults rather than passed to MetalFX.
        assert!(!is_valid_sl_float(f32::MAX));
        assert!(!is_valid_sl_float(-f32::MAX));
        assert!(is_valid_sl_float(-0.5));
    }

    #[test]
    fn dlss_denoised_and_framegen_desc_builders_map_tags_and_scales() {
        let mk = |native: usize, w: u32, h: u32, left: u32, top: u32, ew: u32, eh: u32| TaggedBuf {
            native,
            res_size: [w, h],
            extent: SlExtent { top, left, width: ew, height: eh },
            lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
            present_epoch: 0,
        };
        let color_in = mk(0x1000, 1280, 720, 0, 0, 1280, 720);
        let color_out = mk(0x2000, 1920, 1080, 0, 0, 1920, 1080);
        let depth = mk(0x3000, 1280, 720, 0, 0, 1280, 720);
        let mvec = mk(0x4000, 1280, 720, 0, 0, 1280, 720);
        let albedo = mk(0x5000, 1280, 720, 0, 0, 1280, 720);
        let spec_albedo = mk(0x6000, 1280, 720, 0, 0, 1280, 720);
        let normal = mk(0x7000, 1280, 720, 0, 0, 1280, 720);
        let roughness = mk(0x8000, 1280, 720, 0, 0, 1280, 720);
        let hit = mk(0x9000, 1280, 720, 0, 0, 1280, 720);
        let overlay = mk(0xa000, 1280, 720, 0, 0, 1280, 720);
        let consts = SlConsts {
            jitter_offset: [0.25, -0.5],
            mvec_scale: [-1.0, 1.0],
            depth_inverted: true,
            camera_motion_included: Some(true),
            reset: false,
            motion_vectors_jittered: false,
            camera_near: 0.1,
            camera_far: 1000.0,
            camera_fov: 75.0,
            camera_aspect_ratio: 16.0 / 9.0,
            ..Default::default()
        };
        let base_opts = DlssOpts {
            mode: 3,
            output_width: 1920,
            output_height: 1080,
            pre_exposure: 1.0,
            exposure_scale: 1.0,
            color_buffers_hdr: true,
            use_auto_exposure: false,
            alpha_upscaling_enabled: false,
            render_preset: 0,
        };
        let base = build_dlss_temporal_desc(
            5,
            color_in,
            color_out,
            Some(depth),
            Some(mvec),
            None,
            None,
            base_opts,
            consts,
            true,
            |_| None,
        );
        let denoised = build_dlss_denoised_desc(
            base,
            Some(albedo),
            Some(spec_albedo),
            Some(normal),
            Some(roughness),
            Some(hit),
            Some(overlay),
        );
        assert_eq!(denoised.base.render_size, [1280, 720]);
        assert_eq!(denoised.base.upscale_size, [1920, 1080]);
        assert_eq!(denoised.base.motion_vector_scale, [-1280.0, 720.0]);
        assert_eq!(denoised.base.context_id, streamline_context_id(5));
        assert_eq!(denoised.diffuse_albedo as usize, 0x5000);
        assert_eq!(denoised.specular_albedo as usize, 0x6000);
        assert_eq!(denoised.normal as usize, 0x7000);
        assert_eq!(denoised.roughness as usize, 0x8000);
        assert_eq!(denoised.specular_hit_distance as usize, 0x9000);
        assert_eq!(denoised.transparency_overlay as usize, 0xa000);

        let hudless = mk(0xb000, 1920, 1080, 0, 0, 1920, 1080);
        let output = mk(0xc000, 1920, 1080, 0, 0, 1920, 1080);
        let ui = mk(0xd000, 1920, 1080, 0, 0, 1920, 1080);
        let distortion = mk(0xe000, 960, 540, 0, 0, 960, 540);
        let gopts = DlssGOpts {
            mode: 1,
            num_frames_to_generate: 1,
            flags: 0,
            dynamic_res_width: 0,
            dynamic_res_height: 0,
            num_back_buffers: 2,
            mvec_depth_width: 0,
            mvec_depth_height: 0,
            color_width: 1920,
            color_height: 1080,
            enable_user_interface_recomposition: true,
            dynamic_target_frame_rate: 0.0,
        };
        let g = build_dlssg_desc(
            7,
            hudless,
            output,
            depth,
            mvec,
            Some(ui),
            Some(distortion),
            true,
            gopts,
            consts,
            true,
            1.0 / 60.0,
            |_| None,
        );
        assert_eq!(g.context_id, streamline_fg_context_id(7));
        assert_ne!(g.context_id, streamline_context_id(7));
        assert_eq!(g.output_size, [1920, 1080]);
        assert_eq!(g.input_size, [1280, 720]);
        assert_eq!(g.motion_vector_scale, [-1280.0, 720.0]);
        assert_eq!(g.jitter_offset, [0.25, -0.5]);
        assert!(g.reset);
        assert!(g.depth_reversed);
        assert!(!g.ui_composited);
        assert_eq!(g.color as usize, 0xb000);
        assert_eq!(g.output as usize, 0xc000);
        assert_eq!(g.ui as usize, 0xd000);
        assert_eq!(g.distortion as usize, 0xe000);
        assert!((g.delta_time - 1.0 / 60.0).abs() < 1e-6);
        assert_eq!(g.near_plane, 0.1);
        assert_eq!(g.field_of_view, 75.0);

        // Final-color input + UI overlay is reported as composited UI.
        let g2 = build_dlssg_desc(
            7,
            output,
            output,
            depth,
            mvec,
            Some(ui),
            None,
            false,
            gopts,
            consts,
            false,
            1.0 / 60.0,
            |_| None,
        );
        assert!(g2.ui_composited);
        assert!(!g2.reset);
    }

    #[test]
    fn sl_init_reads_unaligned_guest_feature_array() {
        unsafe {
            // Place `[3u32, K_FEATURE_DLSS, 1000u32]` at byte offset +1 so the pointer is
            // deliberately misaligned for `u32` (align 4).
            let mut raw = [0u8; 16];
            raw[1..5].copy_from_slice(&3u32.to_le_bytes());
            raw[5..9].copy_from_slice(&K_FEATURE_DLSS.to_le_bytes());
            raw[9..13].copy_from_slice(&1000u32.to_le_bytes());
            let unaligned_ptr = raw.as_ptr().add(1) as *const u32;
            assert_ne!((unaligned_ptr as usize) % std::mem::align_of::<u32>(), 0);

            let pref = SlPreferencesPrefix {
                base: mk_base(PREFERENCES_TYPE, 1),
                show_console: 0,
                _pad0: [0; 3],
                log_level: 1,
                paths_to_plugins: std::ptr::null(),
                num_paths_to_plugins: 0,
                _pad1: 0,
                path_to_logs_and_data: std::ptr::null(),
                allocate_callback: std::ptr::null(),
                release_callback: std::ptr::null(),
                log_message_callback: std::ptr::null(),
                flags: 0,
                features_to_load: unaligned_ptr,
                num_features_to_load: 3,
                application_id: 0,
                engine: 0,
                _pad2: 0,
                engine_version: std::ptr::null(),
                project_id: std::ptr::null(),
                render_api: RENDER_API_D3D12,
            };
            assert_eq!(slInit(&pref as *const _ as *const c_void, 0), OK);
            let mut loaded = false;
            assert_eq!(slIsFeatureLoaded(K_FEATURE_DLSS, &mut loaded), OK);
            assert!(loaded, "DLSS must be detected from an unaligned feature array");
            assert_eq!(slShutdown(), OK);
        }
    }

    #[test]
    fn sl_evaluate_feature_rejects_object_only_motion_vectors() {
        unsafe {
            assert_eq!(slInit(std::ptr::null(), 0), OK);
            let mut token: *const c_void = std::ptr::null();
            assert_eq!(slGetNewFrameToken(&mut token, &1), OK);
            let vp = SlViewportHandle { base: mk_base(VIEWPORT_HANDLE_TYPE, 1), value: 3 };

            let mk_consts = |cam_included: u8| -> SlConstantsV1 {
                let mut c: SlConstantsV1 = std::mem::zeroed();
                c.base = mk_base(CONSTANTS_TYPE, 1);
                c.mvec_scale = [1.0, 1.0];
                c.depth_inverted = SL_BOOL_TRUE;
                c.camera_motion_included = cam_included;
                c.reset = SL_BOOL_FALSE;
                c
            };

            let c_false = mk_consts(SL_BOOL_FALSE);
            assert_eq!(read_sl_constants(&c_false as *const _ as *const c_void).camera_motion_included, Some(false));
            let c_true = mk_consts(SL_BOOL_TRUE);
            assert_eq!(read_sl_constants(&c_true as *const _ as *const c_void).camera_motion_included, Some(true));
            let c_invalid = mk_consts(2);
            assert_eq!(read_sl_constants(&c_invalid as *const _ as *const c_void).camera_motion_included, None);

            assert_eq!(
                slSetConstants(
                    &c_false as *const _ as *const c_void,
                    token,
                    &vp as *const _ as *const u32,
                ),
                OK
            );

            let mk_res = |ptr: usize| SlResource {
                base: mk_base(guid("3a9d70cf-2418-4b72-8391-13f8721c7261"), 1),
                res_type: 0,
                _pad0: [0; 7],
                native: ptr as *mut c_void,
                memory: std::ptr::null_mut(),
                view: std::ptr::null_mut(),
                state: 0,
                width: 1280,
                height: 720,
                native_format: 0,
            };
            let r_in = mk_res(0x1000);
            let r_out = mk_res(0x2000);
            let r_depth = mk_res(0x3000);
            let r_mv = mk_res(0x4000);
            let tags = [
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &r_in,
                    buf_type: K_BUFFER_TYPE_SCALING_INPUT_COLOR,
                    lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
                    extent: SlExtent { top: 0, left: 0, width: 1280, height: 720 },
                },
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &r_out,
                    buf_type: K_BUFFER_TYPE_SCALING_OUTPUT_COLOR,
                    lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
                    extent: SlExtent { top: 0, left: 0, width: 1920, height: 1080 },
                },
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &r_depth,
                    buf_type: K_BUFFER_TYPE_DEPTH,
                    lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
                    extent: SlExtent { top: 0, left: 0, width: 1280, height: 720 },
                },
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &r_mv,
                    buf_type: K_BUFFER_TYPE_MOTION_VECTORS,
                    lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
                    extent: SlExtent { top: 0, left: 0, width: 1280, height: 720 },
                },
            ];
            assert_eq!(
                slSetTag(&vp as *const _ as *const u32, tags.as_ptr() as *const c_void, tags.len() as u32, std::ptr::null_mut()),
                OK
            );
            let vp_ptr: *const SlBaseStructure = &vp as *const _ as *const SlBaseStructure;
            let rc = slEvaluateFeature(
                K_FEATURE_DLSS,
                token,
                &vp_ptr as *const _ as *const c_void,
                1,
                std::ptr::null_mut(),
            );
            if crate::d3d12::cmdlist::temporal_upscale_enabled() {
                assert_eq!(
                    rc, ERROR_FEATURE_NOT_SUPPORTED,
                    "cameraMotionIncluded=eFalse must be rejected honestly rather than feeding object-only MVs to MetalFX"
                );
            }
            assert_eq!(slShutdown(), OK);
        }
    }

    #[test]
    fn sl_set_tag_only_valid_now_snapshots_and_survives_source_release() {
        use crate::d3d12::com::{com_release, Obj};
        use crate::d3d12::vtables::{
            ID3D12CommandQueue1, ID3D12GraphicsCommandList10, IID_ID3D12CommandAllocator,
            IID_ID3D12CommandQueue, IID_ID3D12GraphicsCommandList, IID_ID3D12Resource,
        };
        use crate::d3d12::{cmdlist, cs, queue, resource};
        use d3d12_metal::metal::queue::ListType;
        use d3d12_metal::types::{
            dim, heap_type, resource_flags, CommandQueueDesc, HeapProperties, ResourceDesc,
        };

        unsafe {
            assert_eq!(slInit(std::ptr::null(), 0), OK);
            let vp = SlViewportHandle { base: mk_base(VIEWPORT_HANDLE_TYPE, 1), value: 9 };

            // Validation failures on eOnlyValidNow / unknown lifecycle never install volatile tags.
            let fake_res = SlResource {
                base: mk_base(guid("3a9d70cf-2418-4b72-8391-13f8721c7261"), 1),
                res_type: 0,
                _pad0: [0; 7],
                native: 0x1234 as *mut c_void,
                memory: std::ptr::null_mut(),
                view: std::ptr::null_mut(),
                state: 0,
                width: 64,
                height: 64,
                native_format: 0,
            };
            let bad_null_cmd = SlResourceTag {
                base: mk_base(RESOURCE_TAG_TYPE, 1),
                resource: &fake_res,
                buf_type: K_BUFFER_TYPE_SCALING_INPUT_COLOR,
                lifecycle: LIFECYCLE_ONLY_VALID_NOW,
                extent: SlExtent { top: 0, left: 0, width: 64, height: 64 },
            };
            assert_eq!(
                slSetTag(&vp as *const _ as *const u32, &bad_null_cmd as *const _ as *const c_void, 1, std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER,
                "eOnlyValidNow with null command list must fail"
            );
            let bad_lifecycle = SlResourceTag { lifecycle: 99, ..bad_null_cmd };
            assert_eq!(
                slSetTag(&vp as *const _ as *const u32, &bad_lifecycle as *const _ as *const c_void, 1, std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );

            if d3d12_metal::metal::device().is_none() {
                assert_eq!(slShutdown(), OK);
                return;
            }

            let qd = CommandQueueDesc { Type: ListType::Direct as u32, Priority: 0, Flags: 0, NodeMask: 1 };
            let mut q_ptr = std::ptr::null_mut();
            assert_eq!(queue::create(&qd, &IID_ID3D12CommandQueue, &mut q_ptr), crate::types::S_OK);
            let q_obj = Obj::<queue::CommandQueue>::from_iface(q_ptr).unwrap();

            let mut alloc_ptr = std::ptr::null_mut();
            assert_eq!(
                queue::create_allocator(ListType::Direct as u32, &IID_ID3D12CommandAllocator, &mut alloc_ptr),
                crate::types::S_OK
            );
            let mut list_ptr = std::ptr::null_mut();
            assert_eq!(
                cmdlist::create(
                    ListType::Direct as u32,
                    alloc_ptr,
                    std::ptr::null_mut(),
                    &IID_ID3D12GraphicsCommandList,
                    &mut list_ptr,
                ),
                crate::types::S_OK
            );

            let hp = HeapProperties { Type: heap_type::DEFAULT, ..Default::default() };
            let mk_tex = |w: u64, h: u32, fmt: u32, flags: u32| -> *mut c_void {
                let rd = ResourceDesc {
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
                let mut out = std::ptr::null_mut();
                assert_eq!(
                    resource::create_committed(&hp, 0, &rd, 0, std::ptr::null(), &IID_ID3D12Resource, &mut out),
                    crate::types::S_OK
                );
                out
            };

            let src_color = mk_tex(128, 128, 10, resource_flags::ALLOW_RENDER_TARGET); // RGBA16F
            let dst_color = mk_tex(256, 256, 10, resource_flags::ALLOW_UNORDERED_ACCESS | resource_flags::ALLOW_RENDER_TARGET);
            let depth_tex = mk_tex(128, 128, 40, resource_flags::ALLOW_DEPTH_STENCIL); // D32_FLOAT
            let mv_tex = mk_tex(128, 128, 34, resource_flags::ALLOW_RENDER_TARGET); // RG16F

            // Output buffer cannot be eOnlyValidNow.
            let sl_out_bad = SlResource {
                base: mk_base(guid("3a9d70cf-2418-4b72-8391-13f8721c7261"), 1),
                res_type: 0,
                _pad0: [0; 7],
                native: dst_color,
                memory: std::ptr::null_mut(),
                view: std::ptr::null_mut(),
                state: 0,
                width: 256,
                height: 256,
                native_format: 0,
            };
            let bad_out_tag = SlResourceTag {
                base: mk_base(RESOURCE_TAG_TYPE, 1),
                resource: &sl_out_bad,
                buf_type: K_BUFFER_TYPE_SCALING_OUTPUT_COLOR,
                lifecycle: LIFECYCLE_ONLY_VALID_NOW,
                extent: SlExtent { top: 0, left: 0, width: 256, height: 256 },
            };
            assert_eq!(
                slSetTag(&vp as *const _ as *const u32, &bad_out_tag as *const _ as *const c_void, 1, list_ptr),
                ERROR_INVALID_PARAMETER
            );

            // Tag volatile input color with eOnlyValidNow and immediately destroy caller's resource.
            let sl_in = SlResource { native: src_color, width: 0, height: 0, ..sl_out_bad };
            let volatile_tag = SlResourceTag {
                base: mk_base(RESOURCE_TAG_TYPE, 1),
                resource: &sl_in,
                buf_type: K_BUFFER_TYPE_SCALING_INPUT_COLOR,
                lifecycle: LIFECYCLE_ONLY_VALID_NOW,
                extent: SlExtent::default(),
            };
            assert_eq!(
                slSetTag(&vp as *const _ as *const u32, &volatile_tag as *const _ as *const c_void, 1, list_ptr),
                OK
            );

            let snap_ptr = {
                let st = state().lock().unwrap();
                let entry = st.viewports.get(&9).expect("viewport 9 exists");
                let tagged = entry.tags.get(&K_BUFFER_TYPE_SCALING_INPUT_COLOR).expect("color tag stored");
                assert_ne!(
                    tagged.native, src_color as usize,
                    "eOnlyValidNow must store a private GPU snapshot, not the volatile source pointer"
                );
                assert_eq!(tagged.res_size, [128, 128]);
                tagged.native as *mut c_void
            };
            assert_eq!(cmdlist::resource_dimensions(snap_ptr), Some([128, 128]));

            // Release the caller's original volatile resource before slEvaluateFeature runs.
            let src_obj = Obj::<resource::Resource>::from_iface(src_color).unwrap();
            assert_eq!(Obj::release(src_obj), 0);

            // Tag output + depth + motion vectors with eValidUntilEvaluate, set valid constants, evaluate.
            let sl_depth = SlResource { native: depth_tex, width: 128, height: 128, ..sl_out_bad };
            let sl_mv = SlResource { native: mv_tex, width: 128, height: 128, ..sl_out_bad };
            let eval_tags = [
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &sl_out_bad,
                    buf_type: K_BUFFER_TYPE_SCALING_OUTPUT_COLOR,
                    lifecycle: LIFECYCLE_VALID_UNTIL_EVALUATE,
                    extent: SlExtent { top: 0, left: 0, width: 256, height: 256 },
                },
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &sl_depth,
                    buf_type: K_BUFFER_TYPE_DEPTH,
                    lifecycle: LIFECYCLE_VALID_UNTIL_EVALUATE,
                    extent: SlExtent { top: 0, left: 0, width: 128, height: 128 },
                },
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &sl_mv,
                    buf_type: K_BUFFER_TYPE_MOTION_VECTORS,
                    lifecycle: LIFECYCLE_VALID_UNTIL_EVALUATE,
                    extent: SlExtent { top: 0, left: 0, width: 128, height: 128 },
                },
            ];
            assert_eq!(
                slSetTag(&vp as *const _ as *const u32, eval_tags.as_ptr() as *const c_void, eval_tags.len() as u32, list_ptr),
                OK
            );

            let mut token: *const c_void = std::ptr::null();
            assert_eq!(slGetNewFrameToken(&mut token, &2), OK);
            let mut c_ok: SlConstantsV1 = std::mem::zeroed();
            c_ok.base = mk_base(CONSTANTS_TYPE, 1);
            c_ok.mvec_scale = [1.0, 1.0];
            c_ok.depth_inverted = SL_BOOL_TRUE;
            c_ok.camera_motion_included = SL_BOOL_TRUE;
            c_ok.reset = SL_BOOL_TRUE;
            assert_eq!(
                slSetConstants(&c_ok as *const _ as *const c_void, token, &vp as *const _ as *const u32),
                OK
            );

            let vp_ptr: *const SlBaseStructure = &vp as *const _ as *const SlBaseStructure;
            assert_eq!(
                slEvaluateFeature(K_FEATURE_DLSS, token, &vp_ptr as *const _ as *const c_void, 1, list_ptr),
                OK
            );

            // Verify eValidUntilEvaluate tags were evicted while the owned snapshot remained intact.
            {
                let st = state().lock().unwrap();
                let entry = st.viewports.get(&9).expect("viewport 9 exists");
                assert!(!entry.tags.contains_key(&K_BUFFER_TYPE_SCALING_OUTPUT_COLOR));
                assert!(!entry.tags.contains_key(&K_BUFFER_TYPE_DEPTH));
                assert!(!entry.tags.contains_key(&K_BUFFER_TYPE_MOTION_VECTORS));
                assert!(entry.tags.contains_key(&K_BUFFER_TYPE_SCALING_INPUT_COLOR));
            }

            // Close and submit on the Metal 4 queue to verify the snapshot copy + MetalFX
            // temporal upscale execute cleanly even though `src_color` was already released.
            let list_vtbl = *(list_ptr as *const *const usize);
            let close_slot = ID3D12GraphicsCommandList10
                .iter()
                .position(|&m| m == "Close")
                .unwrap();
            let close_fn: unsafe extern "win64" fn(*mut c_void) -> crate::types::HRESULT =
                std::mem::transmute(*list_vtbl.add(close_slot));
            assert_eq!(close_fn(list_ptr), crate::types::S_OK);

            let q_vtbl = *(q_ptr as *const *const usize);
            let ecl_slot = ID3D12CommandQueue1
                .iter()
                .position(|&m| m == "ExecuteCommandLists")
                .unwrap();
            let ecl_fn: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void) =
                std::mem::transmute(*q_vtbl.add(ecl_slot));
            let lists = [list_ptr];
            ecl_fn(q_ptr, 1, lists.as_ptr());

            assert_eq!(slShutdown(), OK);
            com_release(dst_color);
            com_release(depth_tex);
            com_release(mv_tex);
            com_release(list_ptr);
            com_release(alloc_ptr);

            cs::flush();
            Obj::get(q_obj).q.wait_idle();
            com_release(q_ptr);
        }
    }

    #[test]
    fn sl_present_expires_present_scoped_tags() {
        unsafe {
            assert_eq!(slInit(std::ptr::null(), 0), OK);
            let vp = SlViewportHandle { base: mk_base(VIEWPORT_HANDLE_TYPE, 1), value: 11 };
            let mk_res = |ptr: usize| SlResource {
                base: mk_base(guid("3a9d70cf-2418-4b72-8391-13f8721c7261"), 1),
                res_type: 0,
                _pad0: [0; 7],
                native: ptr as *mut c_void,
                memory: std::ptr::null_mut(),
                view: std::ptr::null_mut(),
                state: 0,
                width: 1280,
                height: 720,
                native_format: 0,
            };
            let r_in = mk_res(0x1000);
            let r_out = mk_res(0x2000);
            let r_exp = mk_res(0x5000);
            let tags = [
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &r_in,
                    buf_type: K_BUFFER_TYPE_SCALING_INPUT_COLOR,
                    lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
                    extent: SlExtent { top: 0, left: 0, width: 1280, height: 720 },
                },
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &r_out,
                    buf_type: K_BUFFER_TYPE_SCALING_OUTPUT_COLOR,
                    lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
                    extent: SlExtent { top: 0, left: 0, width: 1920, height: 1080 },
                },
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &r_exp,
                    buf_type: K_BUFFER_TYPE_EXPOSURE,
                    lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
                    extent: SlExtent { top: 0, left: 0, width: 1, height: 1 },
                },
            ];
            assert_eq!(
                slSetTag(&vp as *const _ as *const u32, tags.as_ptr() as *const c_void, tags.len() as u32, std::ptr::null_mut()),
                OK
            );
            {
                let st = state().lock().unwrap();
                let entry = st.viewports.get(&11).unwrap();
                assert_eq!(entry.tags.len(), 3);
            }

            // Presenting advances the frame boundary and expires all `eValidUntilPresent` tags.
            crate::present::on_present(crate::present::PresentApi::D3d12, 0, 0);
            {
                let st = state().lock().unwrap();
                let entry = st.viewports.get(&11).unwrap();
                assert!(
                    entry.tags.is_empty(),
                    "eValidUntilPresent tags must be cleared on Present so stale pointers cannot carry into the next frame"
                );
            }

            // Re-tagging only color/output on the next frame must not resurrect the old exposure tag.
            assert_eq!(
                slSetTag(&vp as *const _ as *const u32, tags.as_ptr() as *const c_void, 2, std::ptr::null_mut()),
                OK
            );
            {
                let st = state().lock().unwrap();
                let entry = st.viewports.get(&11).unwrap();
                assert!(entry.tags.contains_key(&K_BUFFER_TYPE_SCALING_INPUT_COLOR));
                assert!(entry.tags.contains_key(&K_BUFFER_TYPE_SCALING_OUTPUT_COLOR));
                assert!(!entry.tags.contains_key(&K_BUFFER_TYPE_EXPOSURE));
            }

            // Viewport B tags resources with `eValidUntilEvaluate`; an unrelated swapchain Present
            // must NOT expire viewport B's tags before viewport B calls `slEvaluateFeature`.
            let vp_b = SlViewportHandle { base: mk_base(VIEWPORT_HANDLE_TYPE, 1), value: 12 };
            let eval_tags = [
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &r_in,
                    buf_type: K_BUFFER_TYPE_SCALING_INPUT_COLOR,
                    lifecycle: LIFECYCLE_VALID_UNTIL_EVALUATE,
                    extent: SlExtent { top: 0, left: 0, width: 1280, height: 720 },
                },
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &r_out,
                    buf_type: K_BUFFER_TYPE_SCALING_OUTPUT_COLOR,
                    lifecycle: LIFECYCLE_VALID_UNTIL_EVALUATE,
                    extent: SlExtent { top: 0, left: 0, width: 1920, height: 1080 },
                },
            ];
            assert_eq!(
                slSetTag(&vp_b as *const _ as *const u32, eval_tags.as_ptr() as *const c_void, eval_tags.len() as u32, std::ptr::null_mut()),
                OK
            );
            crate::present::on_present(crate::present::PresentApi::D3d12, 0, 0);
            {
                let st = state().lock().unwrap();
                let entry_b = st.viewports.get(&12).unwrap();
                assert_eq!(
                    entry_b.tags.len(),
                    2,
                    "eValidUntilEvaluate tags must survive unrelated swapchain Presents"
                );
            }
            // When DLSS is Off (`mode = 0`), `slEvaluateFeature` succeeds as a no-op AND must
            // still consume viewport B's `eValidUntilEvaluate` tags so caller-freed resources
            // cannot dangle into a subsequent evaluation.
            let mut token_b: *const c_void = std::ptr::null();
            assert_eq!(slGetNewFrameToken(&mut token_b, &5), OK);
            let mut opts_b = SlDlssOptionsV1 {
                base: mk_base(DLSS_OPTIONS_TYPE, 1),
                mode: 0, // DLSSMode::eOff
                output_width: 1920,
                output_height: 1080,
                sharpness: 0.0,
                pre_exposure: 1.0,
                exposure_scale: 1.0,
                color_buffers_hdr: SL_BOOL_TRUE,
                indicator_invert_axis_x: SL_BOOL_FALSE,
                indicator_invert_axis_y: SL_BOOL_FALSE,
                _pad0: 0,
                dlaa_preset: 0,
                quality_preset: 0,
                balanced_preset: 0,
                performance_preset: 0,
                ultra_performance_preset: 0,
                ultra_quality_preset: 0,
            };
            let vp_b_ptr: *const SlBaseStructure = &vp_b as *const _ as *const SlBaseStructure;
            assert_eq!(
                sl_dlss_set_options(&vp_b as *const _ as *const c_void, &opts_b as *const _ as *const c_void),
                OK
            );
            assert_eq!(
                slEvaluateFeature(K_FEATURE_DLSS, token_b, &vp_b_ptr as *const _ as *const c_void, 1, std::ptr::null_mut()),
                OK
            );
            {
                let st = state().lock().unwrap();
                let entry_b = st.viewports.get(&12).unwrap();
                assert!(
                    entry_b.tags.is_empty(),
                    "eValidUntilEvaluate tags must be consumed even on DLSSMode::eOff early return"
                );
            }

            // Re-tag all four temporal inputs with `eValidUntilEvaluate`, advance Present on
            // an unrelated swapchain, and confirm they survive Present and reach the
            // non-unit `exposureScale` rejection (which must ALSO consume them before returning).
            let r_depth = mk_res(0x3000);
            let r_mv = mk_res(0x4000);
            let temporal_tags = [
                eval_tags[0],
                eval_tags[1],
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &r_depth,
                    buf_type: K_BUFFER_TYPE_DEPTH,
                    lifecycle: LIFECYCLE_VALID_UNTIL_EVALUATE,
                    extent: SlExtent { top: 0, left: 0, width: 1280, height: 720 },
                },
                SlResourceTag {
                    base: mk_base(RESOURCE_TAG_TYPE, 1),
                    resource: &r_mv,
                    buf_type: K_BUFFER_TYPE_MOTION_VECTORS,
                    lifecycle: LIFECYCLE_VALID_UNTIL_EVALUATE,
                    extent: SlExtent { top: 0, left: 0, width: 1280, height: 720 },
                },
            ];
            assert_eq!(
                slSetTag(&vp_b as *const _ as *const u32, temporal_tags.as_ptr() as *const c_void, temporal_tags.len() as u32, std::ptr::null_mut()),
                OK
            );
            crate::present::on_present(crate::present::PresentApi::D3d12, 0, 0);
            opts_b.mode = 3; // eMaxQuality
            opts_b.exposure_scale = 2.5;
            assert!((read_dlss_options(&opts_b as *const _ as *const c_void).exposure_scale - 2.5).abs() < 1e-6);
            assert_eq!(
                sl_dlss_set_options(&vp_b as *const _ as *const c_void, &opts_b as *const _ as *const c_void),
                OK
            );
            let rc_exp = slEvaluateFeature(K_FEATURE_DLSS, token_b, &vp_b_ptr as *const _ as *const c_void, 1, std::ptr::null_mut());
            if crate::d3d12::cmdlist::temporal_upscale_enabled() {
                assert_eq!(
                    rc_exp, ERROR_FEATURE_NOT_SUPPORTED,
                    "non-unit DLSSOptions::exposureScale must be rejected honestly rather than ignored"
                );
            }
            {
                let st = state().lock().unwrap();
                let entry_b = st.viewports.get(&12).unwrap();
                assert!(
                    entry_b.tags.is_empty(),
                    "eValidUntilEvaluate tags must also be consumed on error return paths"
                );
            }
            assert_eq!(slShutdown(), OK);
        }
    }

    #[test]
    fn dlssd_options_respect_struct_version() {
        let v1_len = std::mem::offset_of!(SlDlssDOptionsV1, alpha_upscaling_enabled);
        let v2_len = v1_len + 1;
        assert_eq!(v1_len, 0xC0);
        assert_eq!(v2_len, 0xC1);
        assert_eq!(std::mem::size_of::<SlDlssDOptionsV1>(), 0xE0);

        unsafe {
            let mut full: SlDlssDOptionsV1 = std::mem::zeroed();
            full.base = mk_base(DLSS_D_OPTIONS_TYPE, 3);
            full.mode = 3; // eMaxQuality
            full.output_width = 2560;
            full.output_height = 1440;
            full.pre_exposure = 1.5;
            full.exposure_scale = 2.0;
            full.color_buffers_hdr = SL_BOOL_TRUE;
            full.normal_roughness_mode = 1; // ePacked
            full.world_to_camera_view = identity_matrix();
            full.camera_view_to_world = identity_matrix();
            full.alpha_upscaling_enabled = SL_BOOL_TRUE;
            full.quality_preset = 6; // ePresetF

            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let map = libc::mmap(
                std::ptr::null_mut(),
                page * 2,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(map, libc::MAP_FAILED);
            assert_eq!(libc::mprotect((map as *mut u8).add(page).cast(), page, libc::PROT_NONE), 0);
            let guard = (map as *mut u8).add(page);

            // v0 (clamped to v1) and v1 right against the guard page must not read past `0xC0`.
            for ver in [0usize, 1] {
                full.base.struct_version = ver;
                let dst = guard.sub(v1_len);
                std::ptr::copy_nonoverlapping((&full as *const SlDlssDOptionsV1).cast::<u8>(), dst, v1_len);
                let parsed = read_dlssd_options(dst.cast());
                assert_eq!(parsed.mode, 3);
                assert_eq!((parsed.output_width, parsed.output_height), (2560, 1440));
                assert_eq!(parsed.normal_roughness_mode, 1);
                assert!(!parsed.alpha_upscaling_enabled);
                assert_eq!(parsed.render_preset, 0);
            }

            // v2 right against the guard page reads `alphaUpscalingEnabled` and stops before presets.
            full.base.struct_version = 2;
            let dst2 = guard.sub(v2_len);
            std::ptr::copy_nonoverlapping((&full as *const SlDlssDOptionsV1).cast::<u8>(), dst2, v2_len);
            let p2 = read_dlssd_options(dst2.cast());
            assert!(p2.alpha_upscaling_enabled);
            assert_eq!(p2.render_preset, 0);

            // v3 reads both `alphaUpscalingEnabled` and the mode-selected preset.
            full.base.struct_version = 3;
            let p3 = read_dlssd_options((&full as *const SlDlssDOptionsV1).cast());
            assert!(p3.alpha_upscaling_enabled);
            assert_eq!(p3.render_preset, 6);

            assert_eq!(libc::munmap(map, page * 2), 0);
        }
    }

    #[test]
    fn dlssg_options_and_state_respect_struct_version() {
        unsafe {
            let mut raw = [0xA5u8; std::mem::size_of::<SlDlssGOptionsV1>()];
            let mut opts: SlDlssGOptionsV1 = std::mem::zeroed();
            opts.base = mk_base(DLSS_G_OPTIONS_TYPE, 1);
            opts.mode = 1;
            opts.num_frames_to_generate = 3;
            opts.flags = 0x8;
            opts.enable_user_interface_recomposition = SL_BOOL_TRUE;
            opts.dynamic_target_frame_rate = 120.0;
            let v1_len = std::mem::offset_of!(SlDlssGOptionsV1, b_reserved15);
            std::ptr::copy_nonoverlapping(
                (&opts as *const SlDlssGOptionsV1).cast::<u8>(),
                raw.as_mut_ptr(),
                v1_len,
            );
            let p1 = read_dlssg_options(raw.as_ptr().cast());
            assert_eq!(p1.mode, 1);
            assert_eq!(p1.num_frames_to_generate, 3);
            assert!(!p1.enable_user_interface_recomposition);
            assert_eq!(p1.dynamic_target_frame_rate, 0.0);

            // v3 must ignore trailing v4/v5 bytes (Alan Wake 2 uses v3).
            opts.base.struct_version = 3;
            let p3 = read_dlssg_options((&opts as *const SlDlssGOptionsV1).cast());
            assert!(!p3.enable_user_interface_recomposition);
            assert_eq!(p3.dynamic_target_frame_rate, 0.0);

            // v5 reads both v4 and v5 fields.
            opts.base.struct_version = 5;
            let p5 = read_dlssg_options((&opts as *const SlDlssGOptionsV1).cast());
            assert!(p5.enable_user_interface_recomposition);
            assert!((p5.dynamic_target_frame_rate - 120.0).abs() < 1e-6);

            // `sl_dlssg_get_state` must not overwrite sentinel bytes past caller's version.
            let vp = SlViewportHandle { base: mk_base(VIEWPORT_HANDLE_TYPE, 1), value: 77 };
            for (ver, expected_end) in [
                (1usize, std::mem::offset_of!(SlDlssGState, num_frames_to_generate_max)),
                (3usize, std::mem::offset_of!(SlDlssGState, b_is_dynamic_mfg_supported)),
                (4usize, std::mem::size_of::<SlDlssGState>()),
            ] {
                let mut buf = [0x5Au8; std::mem::size_of::<SlDlssGState>()];
                let hdr = mk_base(guid("cc8ac8e1-a179-44f5-97fa-e74112f9bc61"), ver);
                std::ptr::write_unaligned(buf.as_mut_ptr().cast::<SlBaseStructure>(), hdr);
                assert_eq!(
                    sl_dlssg_get_state(
                        (&vp as *const SlViewportHandle).cast(),
                        buf.as_mut_ptr().cast(),
                        std::ptr::null(),
                    ),
                    OK
                );
                assert!(
                    buf[expected_end..].iter().all(|&b| b == 0x5A),
                    "sl_dlssg_get_state(v{ver}) overwrote bytes at or past {expected_end:#x}"
                );
            }
        }
    }

    #[test]
    fn dlssg_free_resources_and_reflex_pcl_gating() {
        unsafe {
            let feats = [K_FEATURE_DLSS, K_FEATURE_REFLEX, K_FEATURE_PCL, K_FEATURE_DLSS_G];
            let pref = SlPreferencesPrefix {
                base: mk_base(PREFERENCES_TYPE, 1),
                show_console: 0,
                _pad0: [0; 3],
                log_level: 1,
                paths_to_plugins: std::ptr::null(),
                num_paths_to_plugins: 0,
                _pad1: 0,
                path_to_logs_and_data: std::ptr::null(),
                allocate_callback: std::ptr::null(),
                release_callback: std::ptr::null(),
                log_message_callback: std::ptr::null(),
                flags: 0,
                features_to_load: feats.as_ptr(),
                num_features_to_load: feats.len() as u32,
                application_id: 0,
                engine: 0,
                _pad2: 0,
                engine_version: std::ptr::null(),
                project_id: std::ptr::null(),
                render_api: RENDER_API_D3D12,
            };
            assert_eq!(slInit((&pref as *const SlPreferencesPrefix).cast(), 0x0002_0007_0000_0000), OK);

            let want_reflex = crate::dlssg_host::is_enabled();
            let want_rc = if want_reflex { OK } else { ERROR_FEATURE_NOT_SUPPORTED };
            let mut reflex_loaded = !want_reflex;
            let mut pcl_loaded = !want_reflex;
            assert_eq!(slIsFeatureLoaded(K_FEATURE_REFLEX, &mut reflex_loaded), want_rc);
            assert_eq!(slIsFeatureLoaded(K_FEATURE_PCL, &mut pcl_loaded), want_rc);
            assert_eq!(reflex_loaded, want_reflex);
            assert_eq!(pcl_loaded, want_reflex);
            let mut fn_ptr: *mut c_void = std::ptr::null_mut();
            let rc_fn = slGetFeatureFunction(
                K_FEATURE_REFLEX,
                b"slReflexSleep\0".as_ptr().cast(),
                &mut fn_ptr,
            );
            assert_eq!(rc_fn == OK && !fn_ptr.is_null(), want_reflex);

            // Freeing DLSS_G must leave DLSS SR options untouched, and vice versa.
            let vp = SlViewportHandle { base: mk_base(VIEWPORT_HANDLE_TYPE, 1), value: 88 };
            let mut sr: SlDlssOptionsV1 = std::mem::zeroed();
            sr.base = mk_base(DLSS_OPTIONS_TYPE, 1);
            sr.mode = 3;
            sr.output_width = 1920;
            sr.output_height = 1080;
            let vp_ptr = (&vp as *const SlViewportHandle).cast::<c_void>();
            assert_eq!(sl_dlss_set_options(vp_ptr, (&sr as *const SlDlssOptionsV1).cast()), OK);
            let mut fg: SlDlssGOptionsV1 = std::mem::zeroed();
            fg.base = mk_base(DLSS_G_OPTIONS_TYPE, 3);
            fg.mode = 1;
            fg.num_frames_to_generate = 3;
            let fg_ptr = (&fg as *const SlDlssGOptionsV1).cast::<c_void>();
            assert_eq!(sl_dlssg_set_options(vp_ptr, fg_ptr), OK);
            assert!(has_active_dlssg());

            assert_eq!(slFreeResources(K_FEATURE_DLSS_G, vp_ptr.cast()), OK);
            assert!(!has_active_dlssg());
            {
                let st = state().lock().unwrap();
                let entry = st.viewports.get(&88).expect("viewport preserved");
                assert_eq!(entry.opts.mode, 3);
                assert_eq!(entry.opts.output_width, 1920);
                assert_eq!(entry.dlssg_opts.mode, 0);
            }

            assert_eq!(sl_dlssg_set_options(vp_ptr, fg_ptr), OK);
            assert_eq!(slFreeResources(K_FEATURE_DLSS, vp_ptr.cast()), OK);
            assert!(has_active_dlssg());
            {
                let st = state().lock().unwrap();
                let entry = st.viewports.get(&88).expect("viewport preserved");
                assert_eq!(entry.opts.output_width, 0);
                assert_eq!(entry.opts.output_height, 0);
                assert_eq!(entry.dlssg_opts.mode, 1);
            }
            assert_eq!(slShutdown(), OK);
        }
    }

    #[test]
    fn select_present_dlssg_viewport_matches_backbuffer_and_swapchain() {
        let mut vps: HashMap<u32, ViewportState> = HashMap::new();
        let mut v0 = ViewportState::default();
        v0.dlssg_opts.mode = 1;
        vps.insert(0, v0);

        // Single untagged viewport allowed only on sole swapchain or after pinning.
        assert_eq!(select_present_dlssg_viewport(&vps, 0x1000, 1, 10, true), Some(0));
        assert_eq!(select_present_dlssg_viewport(&vps, 0x1000, 1, 10, false), None);

        // Once pinned to swapchain 10, another swapchain (20) must not steal it.
        vps.get_mut(&0).unwrap().fg_swapchain_id = Some(10);
        assert_eq!(select_present_dlssg_viewport(&vps, 0x1000, 1, 10, false), Some(0));
        assert_eq!(select_present_dlssg_viewport(&vps, 0x2000, 1, 20, false), None);

        // Adding a second untagged viewport on the sole swapchain is ambiguous -> None.
        vps.get_mut(&0).unwrap().fg_swapchain_id = None;
        let mut v1 = ViewportState::default();
        v1.dlssg_opts.mode = 1;
        vps.insert(1, v1);
        assert_eq!(select_present_dlssg_viewport(&vps, 0x1000, 1, 10, true), None);

        // Explicit non-null backbuffer tags disambiguate viewports and reject unmatched buffers.
        vps.get_mut(&0).unwrap().tags.insert(
            K_BUFFER_TYPE_BACKBUFFER,
            TaggedBuf { native: 0x1000, present_epoch: 5, ..Default::default() },
        );
        vps.get_mut(&1).unwrap().tags.insert(
            K_BUFFER_TYPE_BACKBUFFER,
            TaggedBuf { native: 0x2000, present_epoch: 5, ..Default::default() },
        );
        assert_eq!(select_present_dlssg_viewport(&vps, 0x1000, 5, 10, false), Some(0));
        assert_eq!(select_present_dlssg_viewport(&vps, 0x2000, 5, 20, false), Some(1));
        assert_eq!(select_present_dlssg_viewport(&vps, 0x3000, 5, 30, true), None);
    }

    #[test]
    fn dlss_helpers_handle_drs_rr_depth_hires_mv_and_flag_dynamic_res() {
        assert_eq!(optimal_render_size(2, [1920, 1080], [648, 368]), [1114, 626]);
        assert_eq!(optimal_render_size(0, [1920, 1080], [648, 368]), [648, 368]);

        let hw = TaggedBuf { native: 0x10, ..Default::default() };
        let lin = TaggedBuf { native: 0x20, ..Default::default() };
        let (picked, use_hw) = select_rr_depth(Some(hw), Some(lin));
        assert_eq!(picked.unwrap().native, 0x20);
        assert!(!use_hw);
        let (picked, use_hw) = select_rr_depth(Some(hw), None);
        assert_eq!(picked.unwrap().native, 0x10);
        assert!(use_hw);

        assert!(dlssg_dynamic_res(DlssGOpts { flags: 1 << 1, ..Default::default() }));
        assert!(dlssg_dynamic_res(DlssGOpts {
            dynamic_res_width: 1280,
            dynamic_res_height: 720,
            ..Default::default()
        }));
        assert!(!dlssg_dynamic_res(DlssGOpts::default()));

        let mk = |w, h| TaggedBuf { native: 0x100, res_size: [w, h], ..Default::default() };
        let opts = DlssOpts { output_width: 1920, output_height: 1080, ..Default::default() };
        let hires = build_dlss_temporal_desc(
            0, mk(648, 368), mk(1920, 1080), Some(mk(648, 368)), Some(mk(1280, 720)),
            None, None, opts, SlConsts::default(), false, |_| None,
        );
        assert!(hires.output_resolution_motion_vectors);
        let dummy = build_dlss_temporal_desc(
            0, mk(1280, 720), mk(1920, 1080), Some(mk(1280, 720)), Some(mk(4, 4)),
            None, None, opts, SlConsts::default(), false, |_| None,
        );
        assert!(!dummy.output_resolution_motion_vectors);
    }

    #[test]
    fn dlss_and_dlssd_set_options_reset_on_preset_and_roughness_mode() {
        unsafe {
            let mut pref: SlPreferencesPrefix = std::mem::zeroed();
            pref.base = mk_base(PREFERENCES_TYPE, 1);
            pref.render_api = RENDER_API_D3D12;
            assert_eq!(slInit((&pref as *const SlPreferencesPrefix).cast(), 0x0002_0007_0000_0000), OK);

            let vp = SlViewportHandle { base: mk_base(VIEWPORT_HANDLE_TYPE, 1), value: 91 };
            let vp_ptr = (&vp as *const SlViewportHandle).cast::<c_void>();
            let mut sr: SlDlssOptionsV1 = std::mem::zeroed();
            sr.base = mk_base(DLSS_OPTIONS_TYPE, 1);
            sr.mode = 3;
            sr.output_width = 1920;
            sr.output_height = 1080;
            sr.quality_preset = 5;
            assert_eq!(sl_dlss_set_options(vp_ptr, (&sr as *const SlDlssOptionsV1).cast()), OK);
            {
                let mut st = state().lock().unwrap();
                let e = st.viewports.get_mut(&91).unwrap();
                assert!(e.logged_sr_opts);
                e.first_eval = false;
                e.logged_sr_fallback = true;
            }
            assert_eq!(sl_dlss_set_options(vp_ptr, (&sr as *const SlDlssOptionsV1).cast()), OK);
            {
                let st = state().lock().unwrap();
                let e = st.viewports.get(&91).unwrap();
                assert!(!e.first_eval);
                assert!(e.logged_sr_fallback);
            }
            sr.quality_preset = 10;
            assert_eq!(sl_dlss_set_options(vp_ptr, (&sr as *const SlDlssOptionsV1).cast()), OK);
            {
                let mut st = state().lock().unwrap();
                let e = st.viewports.get_mut(&91).unwrap();
                assert!(e.first_eval);
                assert!(!e.logged_sr_fallback);
                e.first_eval = false;
            }

            let mut rr: SlDlssDOptionsV1 = std::mem::zeroed();
            rr.base = mk_base(DLSS_D_OPTIONS_TYPE, 1);
            rr.mode = 3;
            rr.output_width = 1920;
            rr.output_height = 1080;
            rr.normal_roughness_mode = 0;
            assert_eq!(sl_dlssd_set_options(vp_ptr, (&rr as *const SlDlssDOptionsV1).cast()), OK);
            {
                let mut st = state().lock().unwrap();
                let e = st.viewports.get_mut(&91).unwrap();
                assert!(e.logged_rr_opts);
                e.first_eval = false;
                e.logged_rr_fallback = true;
            }
            // Per-frame camera matrix update must not reset first_eval.
            rr.world_to_camera_view[0] = 2.0;
            assert_eq!(sl_dlssd_set_options(vp_ptr, (&rr as *const SlDlssDOptionsV1).cast()), OK);
            {
                let st = state().lock().unwrap();
                let e = st.viewports.get(&91).unwrap();
                assert!(!e.first_eval);
                assert!(e.logged_rr_fallback);
            }
            // Normal/roughness mode change resets both.
            rr.normal_roughness_mode = 1;
            assert_eq!(sl_dlssd_set_options(vp_ptr, (&rr as *const SlDlssDOptionsV1).cast()), OK);
            {
                let st = state().lock().unwrap();
                let e = st.viewports.get(&91).unwrap();
                assert!(e.first_eval);
                assert!(!e.logged_rr_fallback);
            }
            assert_eq!(slShutdown(), OK);
        }
    }
}
