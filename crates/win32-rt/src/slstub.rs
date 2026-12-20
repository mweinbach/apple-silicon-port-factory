//! Builtin `sl.interposer.dll` (NVIDIA Streamline), replacing the game-dir
//! DLL via the loader's builtin-override list.
//!
//! * Forwards the D3D12/DXGI exports games delay-import from `sl.interposer.dll`
//!   (`CreateDXGIFactory1`, `D3D12CreateDevice`, ...) straight to our native
//!   dxgi/d3d12 builtins — no proxies.
//! * Implements `kFeatureDLSS` (0, Super Resolution) on D3D12 backed by
//!   `MTL4FXTemporalScaler` (`crate::d3d12::cmdlist::upscale_temporal`, with
//!   spatial fallback when temporal inputs are absent or disabled).
//! * Honestly reports NVIDIA-only features (`DLSS_G`, `DLSS_RR`, `Reflex`,
//!   `PCL`, `DeepDVC`, `NIS`, `Latewarp`, `DirectSR`) and non-D3D12 render APIs
//!   as `eErrorFeatureNotSupported`.
//!
//! ABI & struct layouts match `third_party/streamline/include/{sl_core_api.h,
//! sl_core_types.h,sl_consts.h,sl_dlss.h,sl_struct.h,sl_version.h,sl_result.h}`.

use crate::d3d12::com::{guid, Guid};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

/// `sl::Result` values (`sl_result.h`).
pub mod result {
    pub const OK: i32 = 0;
    pub const ERROR_INVALID_PARAMETER: i32 = 25;
    pub const ERROR_FEATURE_MISSING: i32 = 31;
    pub const ERROR_FEATURE_NOT_SUPPORTED: i32 = 32;
}
use result::*;

pub const K_FEATURE_DLSS: u32 = 0;

const K_BUFFER_TYPE_DEPTH: u32 = 0;
const K_BUFFER_TYPE_MOTION_VECTORS: u32 = 1;
const K_BUFFER_TYPE_SCALING_INPUT_COLOR: u32 = 3;
const K_BUFFER_TYPE_SCALING_OUTPUT_COLOR: u32 = 4;
const K_BUFFER_TYPE_EXPOSURE: u32 = 13;
const K_BUFFER_TYPE_BIAS_CURRENT_COLOR_HINT: u32 = 29;
const K_BUFFER_TYPE_REACTIVE_MASK_HINT: u32 = 36;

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

static REQUIRED_DLSS_TAGS: [u32; 4] = [
    K_BUFFER_TYPE_DEPTH,
    K_BUFFER_TYPE_MOTION_VECTORS,
    K_BUFFER_TYPE_SCALING_INPUT_COLOR,
    K_BUFFER_TYPE_SCALING_OUTPUT_COLOR,
];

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
        }
    }
}

#[derive(Clone, Copy, Default)]
struct SlConsts {
    jitter_offset: [f32; 2],
    mvec_scale: [f32; 2],
    depth_inverted: bool,
    camera_motion_included: Option<bool>,
    reset: bool,
    motion_vectors_jittered: bool,
    camera_near: Option<f32>,
    camera_far: Option<f32>,
    camera_fov_deg: Option<f32>,
}

#[derive(Default)]
struct ViewportState {
    opts: DlssOpts,
    tags: HashMap<u32, TaggedBuf>,
    volatile_snapshots: HashMap<u32, SnapshotRing>,
    consts_by_frame: HashMap<u32, SlConsts>,
    latest_consts: Option<SlConsts>,
    first_eval: bool,
    logged_first_eval: bool,
}

struct SlState {
    render_api: u32,
    dlss_loaded: bool,
    viewports: HashMap<u32, ViewportState>,
}

impl Default for SlState {
    fn default() -> Self {
        Self {
            render_api: RENDER_API_D3D12,
            dlss_loaded: true,
            viewports: HashMap::new(),
        }
    }
}

/// Namespace tag separating Streamline viewport temporal-scaler histories from
/// other upscaler bridges (`0` = shared default context).
const STREAMLINE_CONTEXT_TAG: u64 = 0x534C_0000_0000_0000;

#[inline]
fn streamline_context_id(vp_id: u32) -> u64 {
    STREAMLINE_CONTEXT_TAG | (vp_id as u64)
}

static STATE: OnceLock<Mutex<SlState>> = OnceLock::new();

fn state() -> &'static Mutex<SlState> {
    STATE.get_or_init(|| Mutex::new(SlState::default()))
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
        jitter_offset: [
            if is_valid_sl_float(raw.jitter_offset[0]) { raw.jitter_offset[0] } else { 0.0 },
            if is_valid_sl_float(raw.jitter_offset[1]) { raw.jitter_offset[1] } else { 0.0 },
        ],
        mvec_scale: [
            if is_valid_sl_float(raw.mvec_scale[0]) { raw.mvec_scale[0] } else { f32::NAN },
            if is_valid_sl_float(raw.mvec_scale[1]) { raw.mvec_scale[1] } else { f32::NAN },
        ],
        depth_inverted: raw.depth_inverted == SL_BOOL_TRUE,
        camera_motion_included,
        reset: raw.reset == SL_BOOL_TRUE,
        motion_vectors_jittered: raw.motion_vectors_jittered == SL_BOOL_TRUE,
        camera_near: is_valid_sl_float(raw.camera_near).then_some(raw.camera_near),
        camera_far: is_valid_sl_float(raw.camera_far).then_some(raw.camera_far),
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
    let (opt_w, opt_h, min_w, min_h, max_w, max_h) =
        compute_optimal_settings(opts.mode, opts.output_width, opts.output_height);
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
    if vp.opts.mode != opts.mode
        || vp.opts.output_width != opts.output_width
        || vp.opts.output_height != opts.output_height
    {
        vp.first_eval = true;
    }
    vp.opts = opts;
    log::info!(
        target: "d3d",
        "slDLSSSetOptions(vp={vp_id}): mode={} out={}x{} hdr={} auto_exp={} pre_exp={:.3} exp_scale={:.3}",
        opts.mode,
        opts.output_width,
        opts.output_height,
        opts.color_buffers_hdr,
        opts.use_auto_exposure,
        opts.pre_exposure,
        opts.exposure_scale,
    );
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
// Core Streamline API exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn slInit(pref: *const c_void, sdk_version: u64) -> i32 {
    let mut render_api = RENDER_API_D3D12;
    let mut dlss_loaded = true;
    if !pref.is_null() {
        let p = std::ptr::read_unaligned(pref as *const SlPreferencesPrefix);
        if p.base.struct_type == PREFERENCES_TYPE {
            render_api = p.render_api;
            if !p.features_to_load.is_null() && p.num_features_to_load > 0 {
                let count = (p.num_features_to_load as usize).min(64);
                let mut has_dlss = false;
                for i in 0..count {
                    if std::ptr::read_unaligned(p.features_to_load.add(i)) == K_FEATURE_DLSS {
                        has_dlss = true;
                        break;
                    }
                }
                dlss_loaded = dlss_supported_for_api(render_api) && has_dlss;
            } else {
                dlss_loaded = dlss_supported_for_api(render_api);
            }
        }
    }
    let dropped_viewports = {
        let mut st = state().lock().unwrap();
        st.render_api = render_api;
        st.dlss_loaded = dlss_loaded;
        std::mem::take(&mut st.viewports)
    };
    for &vp_id in dropped_viewports.keys() {
        crate::d3d12::cmdlist::evict_temporal_scaler_context(streamline_context_id(vp_id));
    }
    drop(dropped_viewports);
    log::info!(
        "sl.interposer (builtin): slInit(sdk={sdk_version:#x}, render_api={render_api}) -> eOk (kFeatureDLSS MetalFX bridge loaded={dlss_loaded})"
    );
    OK
}

pub unsafe extern "win64" fn slShutdown() -> i32 {
    let dropped_viewports = {
        let mut st = state().lock().unwrap();
        st.dlss_loaded = false;
        std::mem::take(&mut st.viewports)
    };
    for &vp_id in dropped_viewports.keys() {
        crate::d3d12::cmdlist::evict_temporal_scaler_context(streamline_context_id(vp_id));
    }
    drop(dropped_viewports);
    OK
}

pub unsafe extern "win64" fn slIsFeatureSupported(feature: u32, _adapter: *const c_void) -> i32 {
    let api = state().lock().unwrap().render_api;
    if feature == K_FEATURE_DLSS && dlss_supported_for_api(api) {
        log::info!(
            "sl.interposer (builtin): slIsFeatureSupported(DLSS (0)) -> eOk (MetalFX Temporal bridge)"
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
    if feature == K_FEATURE_DLSS && dlss_supported_for_api(st.render_api) {
        std::ptr::write_unaligned(loaded, st.dlss_loaded);
        return OK;
    }
    std::ptr::write_unaligned(loaded, false);
    log::debug!("slIsFeatureLoaded({}) -> not loaded", feature_name(feature));
    ERROR_FEATURE_NOT_SUPPORTED
}

pub unsafe extern "win64" fn slSetFeatureLoaded(feature: u32, loaded: bool) -> i32 {
    let mut st = state().lock().unwrap();
    if feature == K_FEATURE_DLSS && dlss_supported_for_api(st.render_api) {
        st.dlss_loaded = loaded;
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
    if feature != K_FEATURE_DLSS || !dlss_supported_for_api(st.render_api) {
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
    let dropped = if feature == K_FEATURE_DLSS {
        let vp_id = read_viewport_id(vp as *const c_void);
        crate::d3d12::cmdlist::evict_temporal_scaler_context(streamline_context_id(vp_id));
        let mut st = state().lock().unwrap();
        st.viewports.remove(&vp_id)
    } else {
        None
    };
    drop(dropped);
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
    OK
}

pub unsafe extern "win64" fn slGetFeatureRequirements(feature: u32, req: *mut c_void) -> i32 {
    if req.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let api = state().lock().unwrap().render_api;
    if feature != K_FEATURE_DLSS || !dlss_supported_for_api(api) {
        log::info!(
            "sl.interposer (builtin): slGetFeatureRequirements({}) -> eErrorFeatureNotSupported",
            feature_name(feature)
        );
        return ERROR_FEATURE_NOT_SUPPORTED;
    }
    let base = std::ptr::read_unaligned(req as *const SlBaseStructure);
    std::ptr::write_unaligned(
        req as *mut SlFeatureRequirementsPrefix,
        SlFeatureRequirementsPrefix {
            base,
            flags: FEATURE_REQ_D3D12_SUPPORTED,
            max_num_cpu_threads: 0,
            max_num_viewports: 16,
            num_required_tags: REQUIRED_DLSS_TAGS.len() as u32,
            required_tags: REQUIRED_DLSS_TAGS.as_ptr(),
            os_version_detected: SlVersion { major: 10, minor: 0, build: 19045 },
            os_version_required: SlVersion { major: 10, minor: 0, build: 19041 },
            driver_version_detected: SlVersion { major: 560, minor: 0, build: 0 },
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
    if feature != K_FEATURE_DLSS || !dlss_supported_for_api(api) {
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
            version_sl: SlVersion { major: 2, minor: 7, build: 2 },
            version_ngx: SlVersion { major: 3, minor: 7, build: 0 },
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
    if feature != K_FEATURE_DLSS || !dlss_supported_for_api(api) {
        log::warn!(
            "sl.interposer (builtin): slEvaluateFeature({}) on an unsupported feature",
            feature_name(feature)
        );
        return ERROR_FEATURE_NOT_SUPPORTED;
    }

    // Parse inputs[] array + chained `.next` structures (ViewportHandle, local ResourceTags,
    // optional local DLSSOptions / Constants).
    let mut vp_id = 0u32;
    let mut local_tags: HashMap<u32, Option<TaggedBuf>> = HashMap::new();
    let mut local_opts: Option<DlssOpts> = None;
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
                } else if hdr.struct_type == CONSTANTS_TYPE {
                    local_consts = Some(read_sl_constants(cur as *const c_void));
                }
                cur = hdr.next;
            }
        }
    }

    let frame_idx = read_frame_index(frame);
    let cur_epoch = crate::present::present_count();
    let (opts, consts, mut tags, first_eval, should_log) = {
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
        let consts = local_consts
            .or_else(|| entry.consts_by_frame.get(&frame_idx).copied())
            .or(entry.latest_consts)
            .unwrap_or_default();
        // Consume `eValidUntilEvaluate` tags atomically on entry so every return path
        // (including `DLSSMode::eOff`, validation errors, and unsupported options) expires them
        // before returning to the caller.
        let snapshot = entry.tags.clone();
        entry.tags.retain(|_, b| b.lifecycle != LIFECYCLE_VALID_UNTIL_EVALUATE);
        (opts, consts, snapshot, entry.first_eval, !entry.logged_first_eval)
    };

    if opts.mode == 0 {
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

    // `cameraMotionIncluded == eFalse` supplies object-only motion vectors and requires
    // reconstructing camera motion from depth + `clipToPrevClip`, which MetalFX does not do.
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
    if use_temporal && (opts.exposure_scale - 1.0).abs() > 1e-4 {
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
            "slEvaluateFeature(DLSS, vp={vp_id}): temporal={use_temporal} mode={} render={}x{} upscale={}x{} jitter=({:.3},{:.3}) mv_scale=({:.2},{:.2}) pre_exp={:.3} auto_exp={} depth_rev={} cam_mv={:?} drs={} out_res_mv={} jit_mv={} depth={} mv={} exp={} reactive={}",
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
        );
    }

    let encoded = if use_temporal {
        crate::d3d12::cmdlist::upscale_temporal(cmd, desc)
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

    // Mark first evaluation complete once encoding succeeded (`eValidUntilEvaluate` tags were
    // already consumed on entry so every return path expires them).
    if encoded {
        let mut st = state().lock().unwrap();
        if let Some(entry) = st.viewports.get_mut(&vp_id) {
            entry.first_eval = false;
            entry.logged_first_eval = true;
        }
    }

    if encoded { OK } else { ERROR_INVALID_PARAMETER }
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

    // Detect display-resolution motion vectors (e.g. MV buffer matches output dims != render dims).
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
            && mv_dims == upscale_size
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
        auto_exposure,
        dynamic_resolution,
        output_resolution_motion_vectors: out_res_mv,
        jittered_motion_vectors: consts.motion_vectors_jittered,
        color_origin: [color_in.extent.left, color_in.extent.top],
        depth_origin: depth.map_or([0, 0], |b| [b.extent.left, b.extent.top]),
        motion_origin: mvec.map_or([0, 0], |b| [b.extent.left, b.extent.top]),
        reactive_origin: reactive.map_or([0, 0], |b| [b.extent.left, b.extent.top]),
        output_origin: [color_out.extent.left, color_out.extent.top],
        camera_near: consts.camera_near,
        camera_far: consts.camera_far,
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
    if feature == K_FEATURE_DLSS && dlss_supported_for_api(api) {
        let ptr: Option<*mut c_void> = match n.as_str() {
            "slDLSSGetOptimalSettings" => Some(sl_dlss_get_optimal_settings as *mut c_void),
            "slDLSSSetOptions" => Some(sl_dlss_set_options as *mut c_void),
            "slDLSSGetState" => Some(sl_dlss_get_state as *mut c_void),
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
            "sl.interposer (builtin): slGetFeatureFunction(DLSS (0), {n:?}) -> null, eErrorFeatureMissing"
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

            // DLSS is supported & loaded on D3D12; NVIDIA-only features remain unsupported.
            assert_eq!(slIsFeatureSupported(K_FEATURE_DLSS, std::ptr::null()), OK);
            assert_eq!(slIsFeatureSupported(3, std::ptr::null()), ERROR_FEATURE_NOT_SUPPORTED);
            assert_eq!(slIsFeatureSupported(1000, std::ptr::null()), ERROR_FEATURE_NOT_SUPPORTED);
            assert_eq!(slIsFeatureSupported(1001, std::ptr::null()), ERROR_FEATURE_NOT_SUPPORTED);

            let mut loaded = false;
            assert_eq!(slIsFeatureLoaded(K_FEATURE_DLSS, &mut loaded), OK);
            assert!(loaded);
            assert_eq!(slIsFeatureLoaded(1000, &mut loaded), ERROR_FEATURE_NOT_SUPPORTED);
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

            let mut ver = SlFeatureVersion {
                base: mk_base(guid("6d5b51f0-076b-486d-9995-5a561043f5c1"), 1),
                version_sl: SlVersion::default(),
                version_ngx: SlVersion::default(),
            };
            assert_eq!(slGetFeatureVersion(K_FEATURE_DLSS, &mut ver as *mut _ as *mut c_void), OK);
            assert_eq!(ver.version_sl.major, 2);
            assert_eq!(ver.version_ngx.major, 3);

            // Feature functions resolve for DLSS, fail cleanly for unsupported features.
            let mut fn_opt: *mut c_void = std::ptr::null_mut();
            let mut fn_set: *mut c_void = std::ptr::null_mut();
            let mut fn_state: *mut c_void = std::ptr::null_mut();
            assert_eq!(slGetFeatureFunction(K_FEATURE_DLSS, c"slDLSSGetOptimalSettings".as_ptr(), &mut fn_opt), OK);
            assert_eq!(slGetFeatureFunction(K_FEATURE_DLSS, c"slDLSSSetOptions".as_ptr(), &mut fn_set), OK);
            assert_eq!(slGetFeatureFunction(K_FEATURE_DLSS, c"slDLSSGetState".as_ptr(), &mut fn_state), OK);
            assert!(!fn_opt.is_null() && !fn_set.is_null() && !fn_state.is_null());

            let mut bad_fn: *mut c_void = 1 as *mut c_void;
            assert_eq!(slGetFeatureFunction(1000, c"slDLSSGSetOptions".as_ptr(), &mut bad_fn), ERROR_FEATURE_NOT_SUPPORTED);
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
        };
        // Streamline mvecScale = (-1.0, 1.0) in [-1, 1] UV space -> (-1280.0, 720.0) in pixel space.
        let consts = SlConsts {
            jitter_offset: [0.25, -0.375],
            mvec_scale: [-1.0, 1.0],
            depth_inverted: true,
            camera_motion_included: Some(true),
            reset: false,
            motion_vectors_jittered: true,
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
}
