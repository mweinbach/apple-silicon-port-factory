//! Native `nvngx_dlss.dll` / `_nvngx.dll` / `nvngx_dlssg.dll` / `nvngx_dlssd.dll`
//! (NVIDIA NGX DLSS Super Resolution) bridge over MetalFX.
//!
//! While Streamline games load `sl.interposer.dll`, games that integrate NVIDIA NGX
//! directly load `nvngx_dlss.dll` / `_nvngx.dll` and call `NVSDK_NGX_D3D12_*` /
//! `NVSDK_NGX_VULKAN_*`. (Intel XeSS lives in `libxess.rs`.)
//!
//! Capability reporting is strictly honest:
//! * D3D12 `SuperSampling` (`NVSDK_NGX_Feature_SuperSampling = 1`) is supported
//!   and dispatched through MetalFX Temporal (`upscale_temporal`, with spatial
//!   fallback when depth or motion vectors are absent).
//! * D3D12 `RayReconstruction` (`13`) is backed by
//!   `MTL4FXTemporalDenoisedScaler` (`upscale_temporal_denoised`), with standard
//!   temporal upscaling as its fallback.
//! * D3D12 `FrameGeneration` (`11`) is backed by `MTL4FXFrameInterpolator`
//!   (`frame_interpolate`) and emits one interpolated frame per evaluate call.
//! * `DeepDVC` (`12`) and all Vulkan NGX features are honestly reported
//!   unavailable (`Available = 0`) and rejected with
//!   `NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED` (`0xBAD0_0001`).

#![allow(non_snake_case)]

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// `NVSDK_NGX_Result` values (`nvsdk_ngx_defs.h`).
pub const NVSDK_NGX_RESULT_SUCCESS: i32 = 1;
pub const NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED: i32 = 0xBAD0_0001u32 as i32;
pub const NVSDK_NGX_RESULT_FAIL_PLATFORM_ERROR: i32 = 0xBAD0_0002u32 as i32;
pub const NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_FOUND: i32 = 0xBAD0_0004u32 as i32;
pub const NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER: i32 = 0xBAD0_0005u32 as i32;

// `NVSDK_NGX_Feature` values (`nvsdk_ngx_defs.h`).
pub const NVSDK_NGX_FEATURE_SUPER_SAMPLING: u32 = 1;
pub const NVSDK_NGX_FEATURE_IMAGE_SIGNAL_PROCESSING: u32 = 9;
pub const NVSDK_NGX_FEATURE_FRAME_GENERATION: u32 = 11;
pub const NVSDK_NGX_FEATURE_DEEP_DVC: u32 = 12;
pub const NVSDK_NGX_FEATURE_RAY_RECONSTRUCTION: u32 = 13;

// `NVSDK_NGX_Feature_Support_Result` bitfield (`nvsdk_ngx_defs.h`).
const NGX_FEATURE_SUPPORT_SUPPORTED: u32 = 0;
const NGX_FEATURE_SUPPORT_ADAPTER_UNSUPPORTED: u32 = 4;
const NGX_FEATURE_SUPPORT_NOT_IMPLEMENTED: u32 = 16;

// `NVSDK_NGX_GPU_Arch` values (`nvsdk_ngx_defs.h`).
const NGX_GPU_ARCH_NOT_SUPPORTED: u32 = 0;
const NGX_GPU_ARCH_TURING: u32 = 0x0160;
const NGX_GPU_ARCH_ADA: u32 = 0x0190;

static NEXT_NGX_HANDLE: AtomicUsize = AtomicUsize::new(0x4E47_5801);
/// Namespace tag separating direct NGX feature histories from Streamline
/// (`0x534C_...`) and the default shared context (`0`).
const NGX_CONTEXT_TAG: u64 = 0x4E47_5800_0000_0000;

#[inline]
fn ngx_context_id(handle: usize) -> u64 {
    NGX_CONTEXT_TAG | ((handle as u64) & 0x0000_FFFF_FFFF_FFFF)
}

const NGX_DLSS_FLAG_IS_HDR: i64 = 1 << 0;
const NGX_DLSS_FLAG_MV_LOW_RES: i64 = 1 << 1;
const NGX_DLSS_FLAG_MV_JITTERED: i64 = 1 << 2;
const NGX_DLSS_FLAG_DEPTH_INVERTED: i64 = 1 << 3;
const NGX_DLSS_FLAG_AUTO_EXPOSURE: i64 = 1 << 6;

fn ngx_feature_name(feature_id: u32) -> &'static str {
    match feature_id {
        NVSDK_NGX_FEATURE_SUPER_SAMPLING => "SuperSampling",
        NVSDK_NGX_FEATURE_IMAGE_SIGNAL_PROCESSING => "ImageSignalProcessing",
        NVSDK_NGX_FEATURE_FRAME_GENERATION => "FrameGeneration",
        NVSDK_NGX_FEATURE_DEEP_DVC => "DeepDVC",
        NVSDK_NGX_FEATURE_RAY_RECONSTRUCTION => "RayReconstruction",
        _ => "Unknown",
    }
}

#[derive(Clone, Copy, Default)]
struct NgxFeatureState {
    feature_id: u32,
    create_flags: i64,
    has_create_flags: bool,
    out_size: [u32; 2],
    render_preset: u32,
    roughness_packed: bool,
    first_eval: bool,
    /// Hosted NGX snippet kind and feature handle when delegated to the real
    /// `nvngx_dlss.dll`, `nvngx_dlssd.dll`, or `nvngx_dlssg.dll`.
    hosted_kind: Option<crate::dlssg_host::NgxKind>,
    hosted_handle: usize,
}

fn read_ngx_render_preset(b: &NgxParameterBlock) -> u32 {
    let pq = b.ints.get("PerfQualityValue").copied().unwrap_or(2);
    let key = match pq {
        0 => "DLSS.Hint.Render.Preset.Performance",
        1 => "DLSS.Hint.Render.Preset.Balanced",
        2 => "DLSS.Hint.Render.Preset.Quality",
        3 => "DLSS.Hint.Render.Preset.UltraPerformance",
        4 => "DLSS.Hint.Render.Preset.UltraQuality",
        5 => "DLSS.Hint.Render.Preset.DLAA",
        _ => "DLSS.Hint.Render.Preset.Quality",
    };
    b.ints.get(key).copied().unwrap_or(0).max(0) as u32
}

fn ngx_features() -> &'static Mutex<HashMap<usize, NgxFeatureState>> {
    static MAP: OnceLock<Mutex<HashMap<usize, NgxFeatureState>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Default)]
struct NgxParameterBlock {
    ints: HashMap<String, i64>,
    floats: HashMap<String, f64>,
    ptrs: HashMap<String, usize>,
}

fn ngx_params() -> &'static Mutex<HashMap<usize, NgxParameterBlock>> {
    static MAP: OnceLock<Mutex<HashMap<usize, NgxParameterBlock>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn read_key(name: *const u8) -> String {
    if name.is_null() {
        return String::new();
    }
    CStr::from_ptr(name as *const c_char)
        .to_string_lossy()
        .into_owned()
}

// ============================================================================
// NVSDK_NGX_Parameter vtable (used by games to set/get DLSS resolutions & resources)
// ============================================================================

unsafe extern "win64" fn ngx_param_set_ull(this: usize, name: *const u8, val: u64) {
    let key = read_key(name);
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&this) {
        b.ints.insert(key, val as i64);
    }
}

unsafe extern "win64" fn ngx_param_set_f(this: usize, name: *const u8, val: f32) {
    let key = read_key(name);
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&this) {
        b.floats.insert(key, val as f64);
    }
}
crate::win64_bridge!(fn ngx_param_set_f(usize, *const u8, f32) -> ());

unsafe extern "win64" fn ngx_param_set_d(this: usize, name: *const u8, val: f64) {
    let key = read_key(name);
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&this) {
        b.floats.insert(key, val);
    }
}
crate::win64_bridge!(fn ngx_param_set_d(usize, *const u8, f64) -> ());

unsafe extern "win64" fn ngx_param_set_ui(this: usize, name: *const u8, val: u32) {
    let key = read_key(name);
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&this) {
        b.ints.insert(key, val as i64);
    }
}

unsafe extern "win64" fn ngx_param_set_i(this: usize, name: *const u8, val: i32) {
    let key = read_key(name);
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&this) {
        b.ints.insert(key, val as i64);
    }
}

unsafe extern "win64" fn ngx_param_set_ptr(this: usize, name: *const u8, val: usize) {
    let key = read_key(name);
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&this) {
        b.ptrs.insert(key, val);
    }
}

unsafe extern "win64" fn ngx_param_get_ull(
    this: usize,
    name: *const u8,
    out: *mut u64,
) -> i32 {
    if out.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    let key = read_key(name);
    let found = ngx_params()
        .lock()
        .unwrap()
        .get(&this)
        .and_then(|b| b.ints.get(&key).copied());
    match found {
        Some(val) => {
            std::ptr::write_unaligned(out, val as u64);
            NVSDK_NGX_RESULT_SUCCESS
        }
        None => {
            std::ptr::write_unaligned(out, 0);
            NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
        }
    }
}

unsafe extern "win64" fn ngx_param_get_f(
    this: usize,
    name: *const u8,
    out: *mut f32,
) -> i32 {
    if out.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    let key = read_key(name);
    let found = ngx_params()
        .lock()
        .unwrap()
        .get(&this)
        .and_then(|b| b.floats.get(&key).copied());
    match found {
        Some(val) => {
            std::ptr::write_unaligned(out, val as f32);
            NVSDK_NGX_RESULT_SUCCESS
        }
        None => {
            std::ptr::write_unaligned(out, 0.0);
            NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
        }
    }
}

unsafe extern "win64" fn ngx_param_get_d(
    this: usize,
    name: *const u8,
    out: *mut f64,
) -> i32 {
    if out.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    let key = read_key(name);
    let found = ngx_params()
        .lock()
        .unwrap()
        .get(&this)
        .and_then(|b| b.floats.get(&key).copied());
    match found {
        Some(val) => {
            std::ptr::write_unaligned(out, val);
            NVSDK_NGX_RESULT_SUCCESS
        }
        None => {
            std::ptr::write_unaligned(out, 0.0);
            NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
        }
    }
}

unsafe extern "win64" fn ngx_param_get_ui(
    this: usize,
    name: *const u8,
    out: *mut u32,
) -> i32 {
    if out.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    let key = read_key(name);
    let found = ngx_params()
        .lock()
        .unwrap()
        .get(&this)
        .and_then(|b| b.ints.get(&key).copied());
    match found {
        Some(val) => {
            std::ptr::write_unaligned(out, val as u32);
            NVSDK_NGX_RESULT_SUCCESS
        }
        None => {
            std::ptr::write_unaligned(out, 0);
            NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
        }
    }
}

unsafe extern "win64" fn ngx_param_get_i(
    this: usize,
    name: *const u8,
    out: *mut i32,
) -> i32 {
    if out.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    let key = read_key(name);
    let found = ngx_params()
        .lock()
        .unwrap()
        .get(&this)
        .and_then(|b| b.ints.get(&key).copied());
    match found {
        Some(val) => {
            std::ptr::write_unaligned(out, val as i32);
            NVSDK_NGX_RESULT_SUCCESS
        }
        None => {
            std::ptr::write_unaligned(out, 0);
            NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
        }
    }
}

unsafe extern "win64" fn ngx_param_get_ptr(
    this: usize,
    name: *const u8,
    out: *mut usize,
) -> i32 {
    if out.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    let key = read_key(name);
    let found = ngx_params()
        .lock()
        .unwrap()
        .get(&this)
        .and_then(|b| b.ptrs.get(&key).copied());
    match found {
        Some(val) => {
            std::ptr::write_unaligned(out, val);
            NVSDK_NGX_RESULT_SUCCESS
        }
        None => {
            std::ptr::write_unaligned(out, 0);
            NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
        }
    }
}

unsafe extern "win64" fn ngx_param_reset(this: usize) {
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&this) {
        b.ints.clear();
        b.floats.clear();
        b.ptrs.clear();
    }
}

fn dlss_quality_scale(perf_quality: i64) -> f32 {
    match perf_quality {
        0 => 2.0,   // MaxPerf
        1 => 1.724, // Balanced (~58%)
        2 => 1.5,   // MaxQuality (~66.7%)
        3 => 3.0,   // UltraPerformance (~33.3%)
        4 => 1.3,   // UltraQuality (~77%)
        5 => 1.0,   // DLAA (100%)
        _ => 1.5,
    }
}

/// Callback for `NVSDK_NGX_DLSS_GetOptimalSettingsCallback`.
pub unsafe extern "win64" fn ngx_dlss_optimal_settings_callback(params: usize) -> i32 {
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&params) {
        let out_w = b.ints.get("Width").copied().unwrap_or(1920).max(64) as u32;
        let out_h = b.ints.get("Height").copied().unwrap_or(1080).max(64) as u32;
        let pq = b.ints.get("PerfQualityValue").copied().unwrap_or(2);
        let scale = dlss_quality_scale(pq);
        let render_w = ((out_w as f32 / scale).round() as u32).clamp(1, out_w);
        let render_h = ((out_h as f32 / scale).round() as u32).clamp(1, out_h);
        let min_w = ((out_w as f32 / 3.0).round() as u32).clamp(1, render_w);
        let min_h = ((out_h as f32 / 3.0).round() as u32).clamp(1, render_h);

        b.ints.insert("OutWidth".to_string(), render_w as i64);
        b.ints.insert("OutHeight".to_string(), render_h as i64);
        b.ints.insert(
            "DLSS.Render.Subrect.Dimensions.Width".to_string(),
            render_w as i64,
        );
        b.ints.insert(
            "DLSS.Render.Subrect.Dimensions.Height".to_string(),
            render_h as i64,
        );
        b.ints
            .insert("DLSS.Get.Dynamic.Max.Render.Width".to_string(), out_w as i64);
        b.ints.insert(
            "DLSS.Get.Dynamic.Max.Render.Height".to_string(),
            out_h as i64,
        );
        b.ints
            .insert("DLSS.Get.Dynamic.Min.Render.Width".to_string(), min_w as i64);
        b.ints.insert(
            "DLSS.Get.Dynamic.Min.Render.Height".to_string(),
            min_h as i64,
        );
        b.floats.insert("Sharpness".to_string(), 0.0);
        return NVSDK_NGX_RESULT_SUCCESS;
    }
    NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
}

#[repr(C)]
struct NgxParamObject {
    #[allow(dead_code)]
    vtable: *const usize,
}

fn ngx_param_vtable() -> &'static [usize; 17] {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    VTBL.get_or_init(|| {
        // MSVC Win64 ABI emits overloaded virtual function groups in reverse
        // declaration order (`Set(void*)` at slot 0 .. `Set(ULL)` at slot 7,
        // `Get(void**)` at slot 8 .. `Get(ULL*)` at slot 15, `Reset()` at 16).
        let slots = [
            ngx_param_set_ptr as *const () as usize, // 0: Set(void*)
            ngx_param_set_ptr as *const () as usize, // 1: Set(ID3D12Resource*)
            ngx_param_set_ptr as *const () as usize, // 2: Set(ID3D11Resource*)
            ngx_param_set_i as *const () as usize,   // 3: Set(int)
            ngx_param_set_ui as *const () as usize,  // 4: Set(unsigned int)
            crate::bridge_entry!(ngx_param_set_d) as usize, // 5: Set(double)
            crate::bridge_entry!(ngx_param_set_f) as usize, // 6: Set(float)
            ngx_param_set_ull as *const () as usize, // 7: Set(unsigned long long)
            ngx_param_get_ptr as *const () as usize, // 8: Get(void**)
            ngx_param_get_ptr as *const () as usize, // 9: Get(ID3D12Resource**)
            ngx_param_get_ptr as *const () as usize, // 10: Get(ID3D11Resource**)
            ngx_param_get_i as *const () as usize,   // 11: Get(int*)
            ngx_param_get_ui as *const () as usize,  // 12: Get(unsigned int*)
            ngx_param_get_d as *const () as usize,   // 13: Get(double*)
            ngx_param_get_f as *const () as usize,   // 14: Get(float*)
            ngx_param_get_ull as *const () as usize, // 15: Get(unsigned long long*)
            ngx_param_reset as *const () as usize,   // 16: Reset()
        ];
        for &fn_ptr in &slots {
            crate::register_native_va(fn_ptr as u64, fn_ptr);
        }
        let cb_ptr = ngx_dlss_optimal_settings_callback as *const () as usize;
        crate::register_native_va(cb_ptr as u64, cb_ptr);
        slots
    })
}

pub(crate) fn alloc_raw_params(populate_caps: bool) -> usize {
    if populate_caps {
        return alloc_ngx_parameter_block(true);
    }
    let obj = Box::into_raw(Box::new(NgxParamObject {
        vtable: ngx_param_vtable().as_ptr(),
    })) as usize;
    ngx_params().lock().unwrap().insert(obj, NgxParameterBlock::default());
    obj
}

pub(crate) fn destroy_raw_params(params: usize) {
    let _ = NVSDK_NGX_D3D12_DestroyParameters(params);
}

pub(crate) fn param_reset(params: usize) {
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&params) {
        b.ints.clear();
        b.floats.clear();
        b.ptrs.clear();
    }
}

pub(crate) fn param_set_i(params: usize, key: &str, val: i32) {
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&params) {
        b.ints.insert(key.to_string(), val as i64);
    }
}

pub(crate) fn param_set_ui(params: usize, key: &str, val: u32) {
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&params) {
        b.ints.insert(key.to_string(), val as i64);
    }
}

pub(crate) fn param_set_ull(params: usize, key: &str, val: u64) {
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&params) {
        b.ints.insert(key.to_string(), val as i64);
    }
}

pub(crate) fn param_set_f(params: usize, key: &str, val: f32) {
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&params) {
        b.floats.insert(key.to_string(), val as f64);
    }
}

pub(crate) fn param_set_ptr(params: usize, key: &str, val: usize) {
    if let Some(b) = ngx_params().lock().unwrap().get_mut(&params) {
        b.ptrs.insert(key.to_string(), val);
    }
}

pub(crate) fn param_get_i(params: usize, key: &str) -> Option<i32> {
    ngx_params()
        .lock()
        .unwrap()
        .get(&params)
        .and_then(|b| b.ints.get(key).copied())
        .map(|v| v as i32)
}

pub(crate) fn param_get_ui(params: usize, key: &str) -> Option<u32> {
    ngx_params()
        .lock()
        .unwrap()
        .get(&params)
        .and_then(|b| b.ints.get(key).copied())
        .map(|v| v as u32)
}

pub(crate) fn param_get_ptr(params: usize, key: &str) -> Option<usize> {
    ngx_params()
        .lock()
        .unwrap()
        .get(&params)
        .and_then(|b| b.ptrs.get(key).copied())
}

fn alloc_ngx_parameter_block(super_sampling_available: bool) -> usize {
    let obj = Box::into_raw(Box::new(NgxParamObject {
        vtable: ngx_param_vtable().as_ptr(),
    })) as usize;
    let mut block = NgxParameterBlock::default();
    let sr_avail = i64::from(super_sampling_available);
    let sr_init_result = if super_sampling_available {
        NVSDK_NGX_RESULT_SUCCESS as i64
    } else {
        NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED as i64
    };
    block
        .ints
        .insert("SuperSampling.Available".to_string(), sr_avail);
    block
        .ints
        .insert("SuperSampling.NeedsUpdatedDriver".to_string(), 0);
    block
        .ints
        .insert("SuperSampling.MinDriverVersionMajor".to_string(), 512);
    block
        .ints
        .insert("SuperSampling.MinDriverVersionMinor".to_string(), 0);
    block
        .ints
        .insert("SuperSampling.FeatureInitResult".to_string(), sr_init_result);
    let d3d12_available = i64::from(super_sampling_available);
    let d3d12_init_result = if super_sampling_available {
        NVSDK_NGX_RESULT_SUCCESS as i64
    } else {
        NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED as i64
    };
    // Ray Reconstruction (denoising temporal upscale) is backed by
    // `MTL4FXTemporalDenoisedScaler` (with spatial fallback), while Frame
    // Generation requires either a hosted `nvngx_dlssg.dll` or an enabled
    // `MTL4FXFrameInterpolator` because it has no compute fallback.
    block.ints.insert("RayReconstruction.Available".to_string(), d3d12_available);
    block.ints.insert("SuperSamplingDenoising.Available".to_string(), d3d12_available);
    block
        .ints
        .insert("SuperSamplingDenoising.NeedsUpdatedDriver".to_string(), 0);
    block
        .ints
        .insert("SuperSamplingDenoising.MinDriverVersionMajor".to_string(), 512);
    block
        .ints
        .insert("SuperSamplingDenoising.MinDriverVersionMinor".to_string(), 0);
    block.ints.insert(
        "SuperSamplingDenoising.FeatureInitResult".to_string(),
        d3d12_init_result,
    );
    let fg_supported = super_sampling_available
        && (crate::dlssg_host::is_enabled() || crate::d3d12::cmdlist::frame_interpolate_enabled());
    let fg_available = i64::from(fg_supported);
    let fg_init_result = if fg_supported {
        NVSDK_NGX_RESULT_SUCCESS as i64
    } else {
        NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED as i64
    };
    block.ints.insert("FrameGeneration.Available".to_string(), fg_available);
    block.ints.insert("FrameInterpolation.Available".to_string(), fg_available);
    block.ints.insert(
        "FrameInterpolation.FeatureInitResult".to_string(),
        fg_init_result,
    );
    block.ints.insert("DLSSG.Available".to_string(), fg_available);
    block.ints.insert("DLSSD.Available".to_string(), d3d12_available);
    block.ints.insert("DeepDVC.Available".to_string(), 0);
    if super_sampling_available {
        block.ptrs.insert(
            "DLSSOptimalSettingsCallback".to_string(),
            ngx_dlss_optimal_settings_callback as *const () as usize,
        );
        block.ptrs.insert(
            "DLSSDOptimalSettingsCallback".to_string(),
            ngx_dlss_optimal_settings_callback as *const () as usize,
        );
    }
    ngx_params().lock().unwrap().insert(obj, block);
    obj
}

#[allow(clippy::too_many_arguments)]
fn build_temporal_desc_ctx(
    b: &NgxParameterBlock,
    context_id: u64,
    create_flags: i64,
    has_create_flags: bool,
    out_size: [u32; 2],
    create_preset: u32,
    first_eval: bool,
) -> Option<(crate::d3d12::cmdlist::TemporalUpscaleDesc, bool)> {
    let color_in = b.ptrs.get("Color").copied().unwrap_or(0);
    let color_out = b.ptrs.get("Output").copied().unwrap_or(0);
    if color_in == 0 || color_out == 0 {
        return None;
    }
    let depth = b.ptrs.get("Depth").copied().unwrap_or(0);
    let motion = b.ptrs.get("MotionVectors").copied().unwrap_or(0);
    let exposure = b.ptrs.get("ExposureTexture").copied().unwrap_or(0);
    let reactive = b
        .ptrs
        .get("DLSS.Input.Bias.Current.Color.Mask")
        .copied()
        .unwrap_or(0);
    let jx = b.floats.get("Jitter.Offset.X").copied().unwrap_or(0.0) as f32;
    let jy = b.floats.get("Jitter.Offset.Y").copied().unwrap_or(0.0) as f32;
    let mv_sx = b.floats.get("MV.Scale.X").copied().unwrap_or(1.0) as f32;
    let mv_sy = b.floats.get("MV.Scale.Y").copied().unwrap_or(1.0) as f32;
    let raw_pre_exp = b.floats.get("DLSS.Pre.Exposure").copied().unwrap_or(1.0) as f32;
    let raw_exp_scale = b.floats.get("DLSS.Exposure.Scale").copied().unwrap_or(1.0) as f32;
    let desc_reset = b.ints.get("Reset").copied().unwrap_or(0) != 0;
    let rw = b
        .ints
        .get("DLSS.Render.Subrect.Dimensions.Width")
        .copied()
        .unwrap_or(0)
        .max(0) as u32;
    let rh = b
        .ints
        .get("DLSS.Render.Subrect.Dimensions.Height")
        .copied()
        .unwrap_or(0)
        .max(0) as u32;
    let render_size = [rw, rh];

    let pre_exposure = if raw_pre_exp.is_finite() && raw_pre_exp > 0.0 {
        raw_pre_exp
    } else {
        1.0
    };
    let exposure_scale = if raw_exp_scale.is_finite() && raw_exp_scale > 0.0 {
        raw_exp_scale
    } else {
        1.0
    };
    let is_hdr = (create_flags & NGX_DLSS_FLAG_IS_HDR) != 0;
    let auto_exposure = (create_flags & NGX_DLSS_FLAG_AUTO_EXPOSURE) != 0
        || (is_hdr && exposure == 0 && (pre_exposure - 1.0).abs() < 1e-4);
    let out_res_mv = (create_flags & NGX_DLSS_FLAG_MV_LOW_RES) == 0 && create_flags != 0;

    let eval_preset = read_ngx_render_preset(b);
    let render_preset = if eval_preset != 0 { eval_preset } else { create_preset };

    let desc = crate::d3d12::cmdlist::TemporalUpscaleDesc {
        context_id,
        output: color_out as *mut c_void,
        color: color_in as *mut c_void,
        depth: depth as *mut c_void,
        motion: motion as *mut c_void,
        exposure: exposure as *mut c_void,
        reactive_mask: reactive as *mut c_void,
        render_size,
        upscale_size: out_size,
        jitter_offset: [
            if jx.is_finite() { jx } else { 0.0 },
            if jy.is_finite() { jy } else { 0.0 },
        ],
        motion_vector_scale: [
            if mv_sx.is_finite() { mv_sx } else { 1.0 },
            if mv_sy.is_finite() { mv_sy } else { 1.0 },
        ],
        reset: desc_reset || first_eval,
        depth_reversed: (create_flags & NGX_DLSS_FLAG_DEPTH_INVERTED) != 0,
        pre_exposure,
        exposure_scale,
        auto_exposure,
        dynamic_resolution: render_size != [0, 0],
        output_resolution_motion_vectors: out_res_mv,
        jittered_motion_vectors: (create_flags & NGX_DLSS_FLAG_MV_JITTERED) != 0,
        color_is_hdr: has_create_flags.then_some(is_hdr),
        render_preset,
        color_origin: [0, 0],
        depth_origin: [0, 0],
        motion_origin: [0, 0],
        reactive_origin: [0, 0],
        output_origin: [0, 0],
        camera_near: None,
        camera_far: None,
        camera_fov_deg: None,
    };
    let has_temporal_inputs = depth != 0 && motion != 0;
    Some((desc, has_temporal_inputs))
}

fn param_ptr(b: &NgxParameterBlock, keys: &[&str]) -> usize {
    for k in keys {
        if let Some(&v) = b.ptrs.get(*k) {
            if v != 0 {
                return v;
            }
        }
    }
    0
}

/// Read an optional 4x4 `float` matrix pointer (`WorldToViewMatrix` / `ViewToClipMatrix`).
///
/// # Safety
/// If `key` is bound to a non-null pointer in `b`, it must be readable for 16 `f32` values.
unsafe fn read_ngx_matrix(b: &NgxParameterBlock, key: &str) -> Option<[f32; 16]> {
    let ptr = b.ptrs.get(key).copied().unwrap_or(0);
    if ptr == 0 {
        None
    } else {
        Some(unsafe { std::ptr::read_unaligned(ptr as *const [f32; 16]) })
    }
}

/// # Safety
/// Any non-null `WorldToViewMatrix` or `ViewToClipMatrix` pointer stored in `b` must
/// point to 16 readable `f32` values.
#[allow(clippy::too_many_arguments)]
unsafe fn build_denoised_desc(
    b: &NgxParameterBlock,
    context_id: u64,
    create_flags: i64,
    has_create_flags: bool,
    out_size: [u32; 2],
    create_preset: u32,
    create_roughness_packed: bool,
    first_eval: bool,
) -> Option<(crate::d3d12::cmdlist::DenoisedUpscaleDesc, bool)> {
    let (base, has_temporal_inputs) = build_temporal_desc_ctx(
        b,
        context_id,
        create_flags,
        has_create_flags,
        out_size,
        create_preset,
        first_eval,
    )?;
    let normal_roughness_packed = b
        .ints
        .get("DLSS.Roughness.Mode")
        .copied()
        .map_or(create_roughness_packed, |v| v != 0);
    let diffuse = param_ptr(
        b,
        &["DLSS.Input.DiffuseAlbedo", "GBuffer.DiffuseAlbedo", "DiffuseAlbedo"],
    );
    let specular = param_ptr(
        b,
        &["DLSS.Input.SpecularAlbedo", "GBuffer.SpecularAlbedo", "SpecularAlbedo"],
    );
    let normal = param_ptr(b, &["GBuffer.Normals", "DLSS.Input.Normals", "Normals"]);
    let roughness = if normal_roughness_packed {
        0
    } else {
        param_ptr(b, &["GBuffer.Roughness", "DLSS.Input.Roughness", "Roughness"])
    };
    let hit = param_ptr(b, &["DLSSD.SpecularHitDistance", "SpecularHitDistance"]);
    let overlay = param_ptr(
        b,
        &["DLSS.TransparencyLayer", "DLSSD.TransparencyLayer", "TransparencyLayer"],
    );
    let world_to_view = unsafe { read_ngx_matrix(b, "WorldToViewMatrix") };
    let view_to_clip = unsafe { read_ngx_matrix(b, "ViewToClipMatrix") };
    Some((
        crate::d3d12::cmdlist::DenoisedUpscaleDesc {
            base,
            diffuse_albedo: diffuse as *mut c_void,
            specular_albedo: specular as *mut c_void,
            normal: normal as *mut c_void,
            roughness: roughness as *mut c_void,
            specular_hit_distance: hit as *mut c_void,
            transparency_overlay: overlay as *mut c_void,
            normal_roughness_packed,
            world_to_view,
            view_to_clip,
        },
        has_temporal_inputs,
    ))
}

fn build_frame_interp_desc(
    b: &NgxParameterBlock,
    create_flags: i64,
    out_size: [u32; 2],
    context_id: u64,
    first_eval: bool,
) -> Option<crate::d3d12::cmdlist::FrameInterpolateDesc> {
    let color = param_ptr(
        b,
        &[
            "Hudless",
            "HUDLessColor",
            "FrameGeneration.Hudless",
            "Color",
            "DLSS.Input.Color",
            "FrameGeneration.Color",
            "Backbuffer",
        ],
    );
    let output = param_ptr(
        b,
        &[
            "Output",
            "DLSS.Output.Color",
            "FrameGeneration.Output",
            "Backbuffer",
        ],
    );
    let depth = param_ptr(b, &["Depth", "DLSS.Input.Depth"]);
    let motion = param_ptr(b, &["MotionVectors", "DLSS.Input.MotionVectors"]);
    if color == 0 || output == 0 || depth == 0 || motion == 0 {
        return None;
    }
    let ui = param_ptr(
        b,
        &[
            "UIColorAndAlpha",
            "UIAlpha",
            "DLSS.GUI.ColorAndAlpha",
            "FrameGeneration.UI",
        ],
    );
    let distortion = param_ptr(
        b,
        &["BidirectionalDistortionField", "DistortionField"],
    );
    let rw = b
        .ints
        .get("DLSS.Render.Subrect.Dimensions.Width")
        .copied()
        .unwrap_or(0)
        .max(0) as u32;
    let rh = b
        .ints
        .get("DLSS.Render.Subrect.Dimensions.Height")
        .copied()
        .unwrap_or(0)
        .max(0) as u32;
    let jx = b.floats.get("Jitter.Offset.X").copied().unwrap_or(0.0) as f32;
    let jy = b.floats.get("Jitter.Offset.Y").copied().unwrap_or(0.0) as f32;
    let mv_sx = b.floats.get("MV.Scale.X").copied().unwrap_or(1.0) as f32;
    let mv_sy = b.floats.get("MV.Scale.Y").copied().unwrap_or(1.0) as f32;
    let desc_reset = b.ints.get("Reset").copied().unwrap_or(0) != 0;
    let delta_time = b
        .floats
        .get("FrameGeneration.DeltaTime")
        .or_else(|| b.floats.get("DeltaTime"))
        .copied()
        .unwrap_or(1.0 / 60.0) as f32;
    let color_is_hudless = b.ptrs.contains_key("Hudless")
        || b.ptrs.contains_key("HUDLessColor");
    let ui_composited = ui != 0 && !color_is_hudless;
    Some(crate::d3d12::cmdlist::FrameInterpolateDesc {
        context_id,
        output: output as *mut c_void,
        color: color as *mut c_void,
        prev_color: std::ptr::null_mut(),
        depth: depth as *mut c_void,
        motion: motion as *mut c_void,
        ui: ui as *mut c_void,
        distortion: distortion as *mut c_void,
        output_size: out_size,
        input_size: [rw, rh],
        motion_vector_scale: [
            if mv_sx.is_finite() { mv_sx } else { 1.0 },
            if mv_sy.is_finite() { mv_sy } else { 1.0 },
        ],
        jitter_offset: [
            if jx.is_finite() { jx } else { 0.0 },
            if jy.is_finite() { jy } else { 0.0 },
        ],
        reset: desc_reset || first_eval,
        depth_reversed: (create_flags & NGX_DLSS_FLAG_DEPTH_INVERTED) != 0
            || b.ints.get("DepthInverted").copied().unwrap_or(0) != 0,
        delta_time: if delta_time.is_finite() && delta_time > 0.0 {
            delta_time
        } else {
            1.0 / 60.0
        },
        near_plane: 0.1,
        far_plane: 1000.0,
        field_of_view: 60.0,
        aspect_ratio: 16.0 / 9.0,
        ui_composited,
    })
}

// ============================================================================
// NVIDIA NGX D3D12 & Vulkan Exports
// ============================================================================

pub extern "win64" fn NVSDK_NGX_D3D12_Init(
    _app_id: u64,
    _app_data_path: *const u16,
    device: usize,
    _feature_info: usize,
    _sdk_version: u32,
) -> i32 {
    crate::dlssg_host::set_device(device as *mut c_void);
    NVSDK_NGX_RESULT_SUCCESS
}

pub extern "win64" fn NVSDK_NGX_D3D12_Init_Ext(
    _app_id: u64,
    _app_data_path: *const u16,
    device: usize,
    _sdk_version: u32,
    _feature_info: usize,
) -> i32 {
    crate::dlssg_host::set_device(device as *mut c_void);
    NVSDK_NGX_RESULT_SUCCESS
}

pub extern "win64" fn NVSDK_NGX_D3D12_Init_ProjectID(
    _project_id: *const u8,
    _engine_type: u32,
    _engine_version: *const u8,
    _app_data_path: *const u16,
    device: usize,
    _feature_info: usize,
    _sdk_version: u32,
) -> i32 {
    crate::dlssg_host::set_device(device as *mut c_void);
    NVSDK_NGX_RESULT_SUCCESS
}

pub extern "win64" fn NVSDK_NGX_D3D12_Shutdown() -> i32 {
    NVSDK_NGX_RESULT_SUCCESS
}

pub extern "win64" fn NVSDK_NGX_D3D12_Shutdown1(_device: usize) -> i32 {
    NVSDK_NGX_RESULT_SUCCESS
}

pub extern "win64" fn NVSDK_NGX_D3D12_GetCapabilityParameters(out_params: *mut usize) -> i32 {
    if out_params.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    unsafe { std::ptr::write_unaligned(out_params, alloc_ngx_parameter_block(true)) };
    NVSDK_NGX_RESULT_SUCCESS
}

/// `NVSDK_NGX_D3D12_GetFeatureRequirements` (`nvsdk_ngx.h`).
///
/// `discovery_info` starts with `SDKVersion: u32` (`+0`) and `FeatureID: u32` (`+4`).
/// `out_supported` is `NVSDK_NGX_FeatureRequirement`: `FeatureSupported: u32` (`+0`),
/// `MinHWArchitecture: u32` (`+4`), `MinOSVersion: [u8; 255]` (`+8`).
pub unsafe extern "win64" fn NVSDK_NGX_D3D12_GetFeatureRequirements(
    _adapter: usize,
    discovery_info: *const c_void,
    out_supported: *mut c_void,
) -> i32 {
    if discovery_info.is_null() || out_supported.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    let info = discovery_info as *const u8;
    let feature_id = unsafe { std::ptr::read_unaligned(info.add(4) as *const u32) };
    let (support, min_arch) = match feature_id {
        NVSDK_NGX_FEATURE_SUPER_SAMPLING
        | NVSDK_NGX_FEATURE_IMAGE_SIGNAL_PROCESSING
        | NVSDK_NGX_FEATURE_RAY_RECONSTRUCTION => {
            (NGX_FEATURE_SUPPORT_SUPPORTED, NGX_GPU_ARCH_TURING)
        }
        NVSDK_NGX_FEATURE_FRAME_GENERATION => {
            let supported = crate::dlssg_host::is_enabled()
                || crate::d3d12::cmdlist::frame_interpolate_enabled();
            if supported {
                (NGX_FEATURE_SUPPORT_SUPPORTED, NGX_GPU_ARCH_ADA)
            } else {
                (NGX_FEATURE_SUPPORT_ADAPTER_UNSUPPORTED, NGX_GPU_ARCH_ADA)
            }
        }
        _ => (NGX_FEATURE_SUPPORT_NOT_IMPLEMENTED, NGX_GPU_ARCH_NOT_SUPPORTED),
    };
    let mut min_os = [0u8; 255];
    let os = b"10.0.19041.0";
    min_os[..os.len()].copy_from_slice(os);
    let out = out_supported as *mut u8;
    unsafe {
        std::ptr::write_unaligned(out as *mut u32, support);
        std::ptr::write_unaligned(out.add(4) as *mut u32, min_arch);
        std::ptr::copy_nonoverlapping(min_os.as_ptr(), out.add(8), min_os.len());
    }
    NVSDK_NGX_RESULT_SUCCESS
}

pub extern "win64" fn NVSDK_NGX_D3D12_AllocateParameters(out_params: *mut usize) -> i32 {
    if out_params.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    unsafe { std::ptr::write_unaligned(out_params, alloc_ngx_parameter_block(true)) };
    NVSDK_NGX_RESULT_SUCCESS
}

pub extern "win64" fn NVSDK_NGX_D3D12_DestroyParameters(params: usize) -> i32 {
    if ngx_params().lock().unwrap().remove(&params).is_some() {
        unsafe { drop(Box::from_raw(params as *mut NgxParamObject)) };
    }
    NVSDK_NGX_RESULT_SUCCESS
}

pub extern "win64" fn NVSDK_NGX_D3D12_CreateFeature(
    cmd_list: usize,
    feature_id: u32,
    params: usize,
    out_handle: *mut usize,
) -> i32 {
    if out_handle.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    match feature_id {
        NVSDK_NGX_FEATURE_SUPER_SAMPLING
        | NVSDK_NGX_FEATURE_IMAGE_SIGNAL_PROCESSING
        | NVSDK_NGX_FEATURE_FRAME_GENERATION
        | NVSDK_NGX_FEATURE_RAY_RECONSTRUCTION => {
            let (create_flags, has_create_flags, out_size, render_preset, roughness_packed) = ngx_params()
                .lock()
                .unwrap()
                .get(&params)
                .map(|b| {
                    let raw_flags = b.ints.get("DLSS.Feature.Create.Flags").copied();
                    let flags = raw_flags.unwrap_or(0);
                    let ow = b.ints.get("OutWidth").copied().unwrap_or(0).max(0) as u32;
                    let oh = b.ints.get("OutHeight").copied().unwrap_or(0).max(0) as u32;
                    let packed = b.ints.get("DLSS.Roughness.Mode").copied().unwrap_or(0) != 0;
                    (flags, raw_flags.is_some(), [ow, oh], read_ngx_render_preset(b), packed)
                })
                .unwrap_or((0, false, [0, 0], 0, false));
            let want_kind = if cmd_list == 0 {
                None
            } else if feature_id == NVSDK_NGX_FEATURE_FRAME_GENERATION
                && crate::dlssg_host::is_enabled()
            {
                Some(crate::dlssg_host::NgxKind::FrameGeneration)
            } else if feature_id == NVSDK_NGX_FEATURE_RAY_RECONSTRUCTION
                && crate::dlssg_host::rr_enabled()
            {
                Some(crate::dlssg_host::NgxKind::RayReconstruction)
            } else if feature_id == NVSDK_NGX_FEATURE_SUPER_SAMPLING
                && crate::dlssg_host::sr_enabled()
                && !crate::d3d12::cmdlist::dlss45_enabled()
                && !crate::dlssg_host::try_use_native_dlss45(render_preset)
            {
                Some(crate::dlssg_host::NgxKind::SuperResolution)
            } else {
                None
            };
            let (hosted_kind, hosted_handle, hosted_err) = if let Some(kind) = want_kind {
                match unsafe { crate::dlssg_host::ngx_create_feature_for(kind, cmd_list, params) } {
                    Ok(h) => (Some(kind), h, None),
                    Err(code) => {
                        let note = if kind == crate::dlssg_host::NgxKind::FrameGeneration
                            && !crate::d3d12::cmdlist::frame_interpolate_enabled()
                        {
                            "MetalFX frame interpolation is unavailable"
                        } else {
                            "falling back to MetalFX"
                        };
                        log::warn!(
                            target: "d3d",
                            "ngx({kind:?}): direct CreateFeature failed ({code:#x}); {note}"
                        );
                        (None, 0, Some(code))
                    }
                }
            } else {
                (None, 0, None)
            };
            if feature_id == NVSDK_NGX_FEATURE_FRAME_GENERATION
                && hosted_handle == 0
                && !crate::d3d12::cmdlist::frame_interpolate_enabled()
            {
                unsafe { std::ptr::write_unaligned(out_handle, 0) };
                return hosted_err
                    .filter(|&c| c != NVSDK_NGX_RESULT_SUCCESS)
                    .unwrap_or(NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED);
            }
            let handle = NEXT_NGX_HANDLE.fetch_add(1, Ordering::Relaxed);
            ngx_features().lock().unwrap().insert(
                handle,
                NgxFeatureState {
                    feature_id,
                    create_flags,
                    has_create_flags,
                    out_size,
                    render_preset,
                    roughness_packed,
                    first_eval: true,
                    hosted_kind,
                    hosted_handle,
                },
            );
            unsafe { std::ptr::write_unaligned(out_handle, handle) };
            NVSDK_NGX_RESULT_SUCCESS
        }
        other => {
            unsafe { std::ptr::write_unaligned(out_handle, 0) };
            log::debug!(
                target: "d3d",
                "NVSDK_NGX_D3D12_CreateFeature: unsupported feature_id={other} ({}) -> FAIL_FeatureNotSupported",
                ngx_feature_name(other)
            );
            NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
        }
    }
}

pub extern "win64" fn NVSDK_NGX_D3D12_EvaluateFeature(
    cmd_list: usize,
    feature_handle: usize,
    params: usize,
    callback: usize,
) -> i32 {
    let Some((
        feature_id,
        create_flags,
        has_create_flags,
        out_size,
        render_preset,
        roughness_packed,
        first_eval,
        hosted_kind,
        hosted_handle,
    )) = ({
        let mut f = ngx_features().lock().unwrap();
        f.get_mut(&feature_handle).map(|st| {
            let first = st.first_eval;
            if st.feature_id != NVSDK_NGX_FEATURE_FRAME_GENERATION {
                st.first_eval = false;
            }
            (
                st.feature_id,
                st.create_flags,
                st.has_create_flags,
                st.out_size,
                st.render_preset,
                st.roughness_packed,
                first,
                st.hosted_kind,
                st.hosted_handle,
            )
        })
    }) else {
        return NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_FOUND;
    };
    let context_id = ngx_context_id(feature_handle);

    if let (Some(kind), h) = (hosted_kind, hosted_handle) {
        if h != 0 && cmd_list != 0 {
            let rc = unsafe {
                crate::dlssg_host::ngx_evaluate_feature_for(kind, cmd_list, h, params, callback)
            };
            if rc == NVSDK_NGX_RESULT_SUCCESS {
                if first_eval && feature_id == NVSDK_NGX_FEATURE_FRAME_GENERATION {
                    if let Some(st) = ngx_features().lock().unwrap().get_mut(&feature_handle) {
                        st.first_eval = false;
                    }
                }
                return rc;
            }
            if kind == crate::dlssg_host::NgxKind::FrameGeneration {
                return rc;
            }
            log::warn!(target: "d3d", "ngx({kind:?}): EvaluateFeature failed ({rc:#x}); falling back to MetalFX");
        }
    }

    if feature_id == NVSDK_NGX_FEATURE_RAY_RECONSTRUCTION {
        let eval = ngx_params()
            .lock()
            .unwrap()
            .get(&params)
            .and_then(|b| unsafe {
                build_denoised_desc(
                    b,
                    context_id,
                    create_flags,
                    has_create_flags,
                    out_size,
                    render_preset,
                    roughness_packed,
                    first_eval,
                )
            });
        if let Some((desc, has_temporal_inputs)) = eval {
            if cmd_list != 0 {
                if crate::d3d12::cmdlist::temporal_upscale_enabled() && has_temporal_inputs {
                    unsafe {
                        crate::d3d12::cmdlist::upscale_temporal_denoised(
                            cmd_list as *mut c_void,
                            desc,
                        );
                    }
                } else {
                    let base = desc.base;
                    unsafe {
                        crate::d3d12::cmdlist::upscale_resources(
                            cmd_list as *mut c_void,
                            base.output,
                            base.color,
                            base.render_size,
                            base.upscale_size,
                        );
                    }
                }
            }
        }
        return NVSDK_NGX_RESULT_SUCCESS;
    }
    if feature_id == NVSDK_NGX_FEATURE_FRAME_GENERATION {
        if cmd_list == 0 {
            return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
        }
        let Some(desc) = ngx_params()
            .lock()
            .unwrap()
            .get(&params)
            .and_then(|b| build_frame_interp_desc(b, create_flags, out_size, context_id, first_eval))
        else {
            return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
        };
        return match unsafe {
            crate::d3d12::cmdlist::frame_interpolate(cmd_list as *mut c_void, desc)
        } {
            crate::d3d12::cmdlist::FrameInterpolateStatus::Encoded => {
                if first_eval {
                    if let Some(st) = ngx_features().lock().unwrap().get_mut(&feature_handle) {
                        st.first_eval = false;
                    }
                }
                NVSDK_NGX_RESULT_SUCCESS
            }
            crate::d3d12::cmdlist::FrameInterpolateStatus::InvalidArgs => {
                NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
            }
            crate::d3d12::cmdlist::FrameInterpolateStatus::Unavailable => {
                NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
            }
            crate::d3d12::cmdlist::FrameInterpolateStatus::Failed => {
                NVSDK_NGX_RESULT_FAIL_PLATFORM_ERROR
            }
        };
    }

    let eval = ngx_params()
        .lock()
        .unwrap()
        .get(&params)
        .and_then(|b| {
            build_temporal_desc_ctx(
                b,
                context_id,
                create_flags,
                has_create_flags,
                out_size,
                render_preset,
                first_eval,
            )
        });

    if let Some((desc, has_temporal_inputs)) = eval {
        if cmd_list != 0 {
            if crate::d3d12::cmdlist::temporal_upscale_enabled() && has_temporal_inputs {
                let auto_45 = feature_id == NVSDK_NGX_FEATURE_SUPER_SAMPLING
                    && crate::dlssg_host::sr_enabled()
                    && crate::dlssg_host::try_use_native_dlss45(desc.render_preset);
                unsafe {
                    if auto_45 {
                        crate::d3d12::cmdlist::dlss45_with_auto_enabled(|| {
                            crate::d3d12::cmdlist::upscale_temporal(cmd_list as *mut c_void, desc);
                        });
                    } else {
                        crate::d3d12::cmdlist::upscale_temporal(cmd_list as *mut c_void, desc);
                    }
                }
            } else {
                unsafe {
                    crate::d3d12::cmdlist::upscale_resources(
                        cmd_list as *mut c_void,
                        desc.output,
                        desc.color,
                        desc.render_size,
                        desc.upscale_size,
                    );
                }
            }
        }
    }
    NVSDK_NGX_RESULT_SUCCESS
}

pub extern "win64" fn NVSDK_NGX_D3D12_ReleaseFeature(feature_handle: usize) -> i32 {
    let Some(st) = ngx_features().lock().unwrap().remove(&feature_handle) else {
        return NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_FOUND;
    };
    if let Some(kind) = st.hosted_kind {
        if st.hosted_handle != 0 {
            unsafe {
                let _ = crate::dlssg_host::ngx_release_feature_for(kind, st.hosted_handle);
            }
        }
    }
    crate::d3d12::cmdlist::evict_temporal_scaler_context(ngx_context_id(feature_handle));
    NVSDK_NGX_RESULT_SUCCESS
}

pub extern "win64" fn NVSDK_NGX_VULKAN_Init(
    _app_id: u64,
    _app_data_path: *const u16,
    _instance: usize,
    _phys_dev: usize,
    _device: usize,
    _get_inst_proc: usize,
    _get_dev_proc: usize,
    _feature_info: usize,
    _sdk_version: u32,
) -> i32 {
    // Native-unsupported (NVIDIA NGX SDK `nvsdk_ngx_vk.h`, `nvsdk_ngx_defs.h`):
    // Vulkan NGX requires an NVIDIA Vulkan driver (`VK_NVX_binary_import` /
    // `VK_NVX_image_view_handle`), returning `NVSDK_NGX_Result_FAIL_FeatureNotSupported`
    // on non-NVIDIA hardware.
    log::debug!(
        target: "d3d",
        "NVSDK_NGX_VULKAN_Init: non-NVIDIA GPU -> FAIL_FeatureNotSupported"
    );
    NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
}

pub extern "win64" fn NVSDK_NGX_VULKAN_GetCapabilityParameters(out_params: *mut usize) -> i32 {
    if out_params.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    unsafe { std::ptr::write_unaligned(out_params, alloc_ngx_parameter_block(false)) };
    NVSDK_NGX_RESULT_SUCCESS
}

pub extern "win64" fn NVSDK_NGX_VULKAN_AllocateParameters(out_params: *mut usize) -> i32 {
    if out_params.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    unsafe { std::ptr::write_unaligned(out_params, alloc_ngx_parameter_block(false)) };
    NVSDK_NGX_RESULT_SUCCESS
}

pub extern "win64" fn NVSDK_NGX_VULKAN_CreateFeature(
    _cmd_buf: usize,
    feature_id: u32,
    _params: usize,
    out_handle: *mut usize,
) -> i32 {
    if !out_handle.is_null() {
        unsafe { std::ptr::write_unaligned(out_handle, 0) };
    }
    // Native-unsupported (NVIDIA NGX SDK `nvsdk_ngx_vk.h`): no NVIDIA Vulkan NGX
    // driver on Apple Silicon -> `NVSDK_NGX_Result_FAIL_FeatureNotSupported`.
    log::debug!(
        target: "d3d",
        "NVSDK_NGX_VULKAN_CreateFeature(feature_id={feature_id} {}): non-NVIDIA GPU -> FAIL_FeatureNotSupported",
        ngx_feature_name(feature_id)
    );
    NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
}

pub extern "win64" fn NVSDK_NGX_VULKAN_EvaluateFeature(
    _cmd_buf: usize,
    _feature_handle: usize,
    _params: usize,
    _callback: usize,
) -> i32 {
    // Native-unsupported (NVIDIA NGX SDK `nvsdk_ngx_vk.h`): no NVIDIA Vulkan NGX
    // driver on Apple Silicon -> `NVSDK_NGX_Result_FAIL_FeatureNotSupported`.
    log::debug!(
        target: "d3d",
        "NVSDK_NGX_VULKAN_EvaluateFeature: non-NVIDIA GPU -> FAIL_FeatureNotSupported"
    );
    NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
}

pub extern "win64" fn NVSDK_NGX_VULKAN_ReleaseFeature(_feature_handle: usize) -> i32 {
    // Native-unsupported (NVIDIA NGX SDK `nvsdk_ngx_vk.h`): no NVIDIA Vulkan NGX
    // driver on Apple Silicon -> `NVSDK_NGX_Result_FAIL_FeatureNotSupported`.
    log::debug!(
        target: "d3d",
        "NVSDK_NGX_VULKAN_ReleaseFeature: non-NVIDIA GPU -> FAIL_FeatureNotSupported"
    );
    NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
}

pub extern "win64" fn NVSDK_NGX_VULKAN_Shutdown1(_device: usize) -> i32 {
    NVSDK_NGX_RESULT_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ngx_capability_params_report_honestly_and_missing_keys_fail() {
        let mut params = 0usize;
        assert_eq!(
            NVSDK_NGX_D3D12_GetCapabilityParameters(&mut params),
            NVSDK_NGX_RESULT_SUCCESS
        );
        assert_ne!(params, 0);

        unsafe {
            let mut val: i32 = -1;
            // Only SuperSampling is available.
            assert_eq!(
                ngx_param_get_i(params, b"SuperSampling.Available\0".as_ptr(), &mut val),
                NVSDK_NGX_RESULT_SUCCESS
            );
            assert_eq!(val, 1);

            for key in [
                b"RayReconstruction.Available\0".as_slice(),
                b"SuperSamplingDenoising.Available\0".as_slice(),
                b"DLSSD.Available\0".as_slice(),
            ] {
                val = 99;
                assert_eq!(
                    ngx_param_get_i(params, key.as_ptr(), &mut val),
                    NVSDK_NGX_RESULT_SUCCESS
                );
                assert_eq!(val, 1, "key {:?} must be 1 (MetalFX bridge)", CStr::from_bytes_with_nul(key));
            }
            let expected_fg = i32::from(
                crate::dlssg_host::is_enabled() || crate::d3d12::cmdlist::frame_interpolate_enabled(),
            );
            for key in [
                b"FrameGeneration.Available\0".as_slice(),
                b"FrameInterpolation.Available\0".as_slice(),
                b"DLSSG.Available\0".as_slice(),
            ] {
                val = 99;
                assert_eq!(
                    ngx_param_get_i(params, key.as_ptr(), &mut val),
                    NVSDK_NGX_RESULT_SUCCESS
                );
                assert_eq!(
                    val,
                    expected_fg,
                    "key {:?} must match frame-generation availability",
                    CStr::from_bytes_with_nul(key)
                );
            }
            val = 99;
            assert_eq!(
                ngx_param_get_i(params, b"FrameInterpolation.FeatureInitResult\0".as_ptr(), &mut val),
                NVSDK_NGX_RESULT_SUCCESS
            );
            assert_eq!(
                val,
                if expected_fg == 1 {
                    NVSDK_NGX_RESULT_SUCCESS
                } else {
                    NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
                }
            );
            val = 99;
            assert_eq!(
                ngx_param_get_i(params, b"DeepDVC.Available\0".as_ptr(), &mut val),
                NVSDK_NGX_RESULT_SUCCESS
            );
            assert_eq!(val, 0);
            // DLSSDOptimalSettingsCallback is published alongside the DLSS callback
            // (MSVC Win64 reverse-overload order puts `Get(void**)` at slot 8).
            let vtbl = std::ptr::read_unaligned(params as *const *const usize);
            let get_void_ptr: unsafe extern "win64" fn(usize, *const u8, *mut usize) -> i32 =
                std::mem::transmute(std::ptr::read_unaligned(vtbl.add(8)));
            let mut d_cb = 0usize;
            assert_eq!(
                get_void_ptr(params, b"DLSSDOptimalSettingsCallback\0".as_ptr(), &mut d_cb),
                NVSDK_NGX_RESULT_SUCCESS
            );
            assert_eq!(d_cb, ngx_dlss_optimal_settings_callback as *const () as usize);

            // Missing keys MUST NOT default to 1; they return INVALID_PARAMETER and write 0.
            let mut u64_out = 77u64;
            let mut u32_out = 77u32;
            let mut i32_out = 77i32;
            let mut f32_out = 77.0f32;
            let mut f64_out = 77.0f64;
            let mut ptr_out = 77usize;
            assert_eq!(
                ngx_param_get_ull(params, b"Missing.Key\0".as_ptr(), &mut u64_out),
                NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
            );
            assert_eq!(u64_out, 0);
            assert_eq!(
                ngx_param_get_ui(params, b"Missing.Key\0".as_ptr(), &mut u32_out),
                NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
            );
            assert_eq!(u32_out, 0);
            assert_eq!(
                ngx_param_get_i(params, b"Missing.Key\0".as_ptr(), &mut i32_out),
                NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
            );
            assert_eq!(i32_out, 0);
            assert_eq!(
                ngx_param_get_f(params, b"Missing.Key\0".as_ptr(), &mut f32_out),
                NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
            );
            assert_eq!(f32_out, 0.0);
            assert_eq!(
                ngx_param_get_d(params, b"Missing.Key\0".as_ptr(), &mut f64_out),
                NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
            );
            assert_eq!(f64_out, 0.0);
            assert_eq!(
                ngx_param_get_ptr(params, b"Missing.Ptr\0".as_ptr(), &mut ptr_out),
                NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
            );
            assert_eq!(ptr_out, 0);

            // Vtable slot 8 (`Get(void**)`, MSVC reverse-overload order) retrieves DLSSOptimalSettingsCallback without resetting.
            let vtbl = std::ptr::read_unaligned(params as *const *const usize);
            let get_void_ptr: unsafe extern "win64" fn(usize, *const u8, *mut usize) -> i32 =
                std::mem::transmute(std::ptr::read_unaligned(vtbl.add(8)));
            let mut cb = 0usize;
            assert_eq!(
                get_void_ptr(params, b"DLSSOptimalSettingsCallback\0".as_ptr(), &mut cb),
                NVSDK_NGX_RESULT_SUCCESS
            );
            assert_eq!(cb, ngx_dlss_optimal_settings_callback as *const () as usize);

            // Set/Get round-trip + optimal settings callback.
            ngx_param_set_ui(params, b"Width\0".as_ptr(), 1920);
            ngx_param_set_ui(params, b"Height\0".as_ptr(), 1080);
            ngx_param_set_i(params, b"PerfQualityValue\0".as_ptr(), 0); // MaxPerf (2.0x)
            assert_eq!(
                ngx_dlss_optimal_settings_callback(params),
                NVSDK_NGX_RESULT_SUCCESS
            );
            let (mut ow, mut oh) = (0u32, 0u32);
            assert_eq!(
                ngx_param_get_ui(params, b"OutWidth\0".as_ptr(), &mut ow),
                NVSDK_NGX_RESULT_SUCCESS
            );
            assert_eq!(
                ngx_param_get_ui(params, b"OutHeight\0".as_ptr(), &mut oh),
                NVSDK_NGX_RESULT_SUCCESS
            );
            assert_eq!((ow, oh), (960, 540));
        }

        assert_eq!(
            NVSDK_NGX_D3D12_DestroyParameters(params),
            NVSDK_NGX_RESULT_SUCCESS
        );
    }

    #[test]
    fn ngx_d3d12_feature_validation_and_temporal_desc() {
        let mut params = 0usize;
        assert_eq!(
            NVSDK_NGX_D3D12_AllocateParameters(&mut params),
            NVSDK_NGX_RESULT_SUCCESS
        );

        unsafe {
            ngx_param_set_i(
                params,
                b"DLSS.Feature.Create.Flags\0".as_ptr(),
                (NGX_DLSS_FLAG_IS_HDR
                    | NGX_DLSS_FLAG_DEPTH_INVERTED
                    | NGX_DLSS_FLAG_MV_LOW_RES
                    | NGX_DLSS_FLAG_MV_JITTERED
                    | NGX_DLSS_FLAG_AUTO_EXPOSURE) as i32,
            );
            ngx_param_set_ui(params, b"OutWidth\0".as_ptr(), 2560);
            ngx_param_set_ui(params, b"OutHeight\0".as_ptr(), 1440);
        }

        // DeepDVC (and unknown ids) remain unsupported.
        for bad_feat in [NVSDK_NGX_FEATURE_DEEP_DVC, 99] {
            let mut h = 0xDEADusize;
            assert_eq!(
                NVSDK_NGX_D3D12_CreateFeature(0, bad_feat, params, &mut h),
                NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
            );
            assert_eq!(h, 0);
        }

        // SuperSampling, ImageSignalProcessing, RayReconstruction and FrameGeneration succeed.
        let mut sr_handle = 0usize;
        assert_eq!(
            NVSDK_NGX_D3D12_CreateFeature(0, NVSDK_NGX_FEATURE_SUPER_SAMPLING, params, &mut sr_handle),
            NVSDK_NGX_RESULT_SUCCESS
        );
        assert_ne!(sr_handle, 0);

        let mut isp_handle = 0usize;
        assert_eq!(
            NVSDK_NGX_D3D12_CreateFeature(
                0,
                NVSDK_NGX_FEATURE_IMAGE_SIGNAL_PROCESSING,
                params,
                &mut isp_handle
            ),
            NVSDK_NGX_RESULT_SUCCESS
        );
        assert_ne!(isp_handle, 0);

        let mut rr_handle = 0usize;
        assert_eq!(
            NVSDK_NGX_D3D12_CreateFeature(
                0,
                NVSDK_NGX_FEATURE_RAY_RECONSTRUCTION,
                params,
                &mut rr_handle
            ),
            NVSDK_NGX_RESULT_SUCCESS
        );
        assert_ne!(rr_handle, 0);
        let mut fg_handle = 0xDEADusize;
        let fg_rc = NVSDK_NGX_D3D12_CreateFeature(
            0,
            NVSDK_NGX_FEATURE_FRAME_GENERATION,
            params,
            &mut fg_handle,
        );
        if crate::d3d12::cmdlist::frame_interpolate_enabled() {
            assert_eq!(fg_rc, NVSDK_NGX_RESULT_SUCCESS);
            assert_ne!(fg_handle, 0);
        } else {
            assert_eq!(fg_rc, NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED);
            assert_eq!(fg_handle, 0);
        }

        unsafe {
            ngx_param_set_ptr(params, b"Color\0".as_ptr(), 0x1000);
            ngx_param_set_ptr(params, b"Output\0".as_ptr(), 0x2000);
            ngx_param_set_ptr(params, b"Depth\0".as_ptr(), 0x3000);
            ngx_param_set_ptr(params, b"MotionVectors\0".as_ptr(), 0x4000);
            ngx_param_set_ptr(params, b"DLSS.Input.Bias.Current.Color.Mask\0".as_ptr(), 0x5000);
            ngx_param_set_f(params, b"Jitter.Offset.X\0".as_ptr(), 0.25);
            ngx_param_set_f(params, b"Jitter.Offset.Y\0".as_ptr(), -0.25);
            ngx_param_set_f(params, b"MV.Scale.X\0".as_ptr(), -1.0);
            ngx_param_set_f(params, b"MV.Scale.Y\0".as_ptr(), 1.0);
            ngx_param_set_f(params, b"DLSS.Pre.Exposure\0".as_ptr(), 2.0);
            ngx_param_set_ui(params, b"DLSS.Render.Subrect.Dimensions.Width\0".as_ptr(), 1280);
            ngx_param_set_ui(params, b"DLSS.Render.Subrect.Dimensions.Height\0".as_ptr(), 720);
        }

        let st = *ngx_features().lock().unwrap().get(&sr_handle).unwrap();
        let (desc, has_temporal) = {
            let guard = ngx_params().lock().unwrap();
            build_temporal_desc_ctx(
                guard.get(&params).unwrap(),
                ngx_context_id(sr_handle),
                st.create_flags,
                st.has_create_flags,
                st.out_size,
                st.render_preset,
                st.first_eval,
            )
                .unwrap()
        };
        assert!(has_temporal);
        assert_eq!(desc.color as usize, 0x1000);
        assert_eq!(desc.output as usize, 0x2000);
        assert_eq!(desc.depth as usize, 0x3000);
        assert_eq!(desc.motion as usize, 0x4000);
        assert_eq!(desc.reactive_mask as usize, 0x5000);
        assert_eq!(desc.render_size, [1280, 720]);
        assert_eq!(desc.upscale_size, [2560, 1440]);
        assert_eq!(desc.jitter_offset, [0.25, -0.25]);
        assert_eq!(desc.motion_vector_scale, [-1.0, 1.0]);
        assert!((desc.pre_exposure - 2.0).abs() < 1e-6);
        assert!(desc.depth_reversed);
        assert!(desc.auto_exposure);
        assert!(desc.jittered_motion_vectors);
        assert!(!desc.output_resolution_motion_vectors);
        assert_eq!(desc.context_id, ngx_context_id(sr_handle));
        assert_eq!(desc.color_is_hdr, Some(true));
        assert!(desc.reset);

        // Evaluating with an unknown handle fails honestly.
        assert_eq!(
            NVSDK_NGX_D3D12_EvaluateFeature(0, 0xBAD_9999, params, 0),
            NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_FOUND
        );

        assert_eq!(
            NVSDK_NGX_D3D12_ReleaseFeature(sr_handle),
            NVSDK_NGX_RESULT_SUCCESS
        );
        assert_eq!(
            NVSDK_NGX_D3D12_ReleaseFeature(sr_handle),
            NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_FOUND
        );
        assert_eq!(
            NVSDK_NGX_D3D12_ReleaseFeature(isp_handle),
            NVSDK_NGX_RESULT_SUCCESS
        );
        assert_eq!(
            NVSDK_NGX_D3D12_ReleaseFeature(rr_handle),
            NVSDK_NGX_RESULT_SUCCESS
        );
        if fg_handle != 0 {
            assert_eq!(
                NVSDK_NGX_D3D12_ReleaseFeature(fg_handle),
                NVSDK_NGX_RESULT_SUCCESS
            );
        }
        assert_eq!(
            NVSDK_NGX_D3D12_DestroyParameters(params),
            NVSDK_NGX_RESULT_SUCCESS
        );
    }

    #[test]
    fn ngx_ray_reconstruction_and_frame_generation_desc_builders() {
        let mut params = 0usize;
        assert_eq!(
            NVSDK_NGX_D3D12_AllocateParameters(&mut params),
            NVSDK_NGX_RESULT_SUCCESS
        );
        unsafe {
            ngx_param_set_i(
                params,
                b"DLSS.Feature.Create.Flags\0".as_ptr(),
                NGX_DLSS_FLAG_DEPTH_INVERTED as i32,
            );
            ngx_param_set_ui(params, b"OutWidth\0".as_ptr(), 2560);
            ngx_param_set_ui(params, b"OutHeight\0".as_ptr(), 1440);
            ngx_param_set_ptr(params, b"Color\0".as_ptr(), 0x1000);
            ngx_param_set_ptr(params, b"Output\0".as_ptr(), 0x2000);
            ngx_param_set_ptr(params, b"Depth\0".as_ptr(), 0x3000);
            ngx_param_set_ptr(params, b"MotionVectors\0".as_ptr(), 0x4000);
            ngx_param_set_ptr(params, b"DLSS.Input.DiffuseAlbedo\0".as_ptr(), 0x5000);
            ngx_param_set_ptr(params, b"DLSS.Input.SpecularAlbedo\0".as_ptr(), 0x6000);
            ngx_param_set_ptr(params, b"DLSS.Input.Normals\0".as_ptr(), 0x7000);
            ngx_param_set_ptr(params, b"DLSS.Input.Roughness\0".as_ptr(), 0x8000);
            ngx_param_set_ptr(params, b"DLSSD.SpecularHitDistance\0".as_ptr(), 0x9000);
            ngx_param_set_ptr(params, b"DLSSD.TransparencyLayer\0".as_ptr(), 0xa000);
            ngx_param_set_ptr(params, b"Hudless\0".as_ptr(), 0xb000);
            ngx_param_set_ptr(params, b"UIColorAndAlpha\0".as_ptr(), 0xc000);
            ngx_param_set_ptr(params, b"BidirectionalDistortionField\0".as_ptr(), 0xd000);
            ngx_param_set_f(params, b"Jitter.Offset.X\0".as_ptr(), 0.5);
            ngx_param_set_f(params, b"Jitter.Offset.Y\0".as_ptr(), -0.25);
            ngx_param_set_f(params, b"MV.Scale.X\0".as_ptr(), -1.0);
            ngx_param_set_f(params, b"MV.Scale.Y\0".as_ptr(), 1.0);
            ngx_param_set_f(params, b"FrameGeneration.DeltaTime\0".as_ptr(), 1.0 / 120.0);
            ngx_param_set_ui(params, b"DLSS.Render.Subrect.Dimensions.Width\0".as_ptr(), 1280);
            ngx_param_set_ui(params, b"DLSS.Render.Subrect.Dimensions.Height\0".as_ptr(), 720);
        }

        let (denoised, has_temporal, fg) = {
            let guard = ngx_params().lock().unwrap();
            let block = guard.get(&params).unwrap();
            let (denoised, has_temporal) = unsafe {
                build_denoised_desc(
                    block,
                    0,
                    NGX_DLSS_FLAG_DEPTH_INVERTED,
                    true,
                    [2560, 1440],
                    0,
                    false,
                    true,
                )
            }
            .unwrap();
            let fg = build_frame_interp_desc(
                block,
                NGX_DLSS_FLAG_DEPTH_INVERTED,
                [2560, 1440],
                ngx_context_id(0x42),
                true,
            )
            .unwrap();
            (denoised, has_temporal, fg)
        };
        assert!(has_temporal);
        assert_eq!(denoised.base.render_size, [1280, 720]);
        assert_eq!(denoised.base.upscale_size, [2560, 1440]);
        assert_eq!(denoised.base.motion_vector_scale, [-1.0, 1.0]);
        assert_eq!(denoised.base.jitter_offset, [0.5, -0.25]);
        assert_eq!(denoised.base.context_id, 0);
        assert_eq!(fg.context_id, ngx_context_id(0x42));
        assert_eq!(denoised.diffuse_albedo as usize, 0x5000);
        assert_eq!(denoised.specular_albedo as usize, 0x6000);
        assert_eq!(denoised.normal as usize, 0x7000);
        assert_eq!(denoised.roughness as usize, 0x8000);
        assert_eq!(denoised.specular_hit_distance as usize, 0x9000);
        assert_eq!(denoised.transparency_overlay as usize, 0xa000);

        assert_eq!(fg.color as usize, 0xb000, "hudless color preferred when present");
        assert_eq!(fg.output as usize, 0x2000);
        assert_eq!(fg.ui as usize, 0xc000);
        assert_eq!(fg.distortion as usize, 0xd000);
        assert_eq!(fg.output_size, [2560, 1440]);
        assert_eq!(fg.input_size, [1280, 720]);
        assert_eq!(fg.motion_vector_scale, [-1.0, 1.0]);
        assert!((fg.delta_time - 1.0 / 120.0).abs() < 1e-6);
        assert!(fg.depth_reversed);
        assert!(fg.reset);
        assert!(!fg.ui_composited, "hudless + separate UI is not composited");

        assert_eq!(
            NVSDK_NGX_D3D12_DestroyParameters(params),
            NVSDK_NGX_RESULT_SUCCESS
        );
    }

    #[test]
    fn ngx_vulkan_honestly_reports_unsupported() {
        let mut vk_params = 0usize;
        assert_eq!(
            NVSDK_NGX_VULKAN_GetCapabilityParameters(&mut vk_params),
            NVSDK_NGX_RESULT_SUCCESS
        );
        assert_ne!(vk_params, 0);
        unsafe {
            let mut sr = 1i32;
            assert_eq!(
                ngx_param_get_i(vk_params, b"SuperSampling.Available\0".as_ptr(), &mut sr),
                NVSDK_NGX_RESULT_SUCCESS
            );
            assert_eq!(sr, 0);
        }

        assert_eq!(
            NVSDK_NGX_VULKAN_Init(0, std::ptr::null(), 0, 0, 0, 0, 0, 0, 0),
            NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
        );
        let mut h = 0x1234usize;
        assert_eq!(
            NVSDK_NGX_VULKAN_CreateFeature(0, NVSDK_NGX_FEATURE_SUPER_SAMPLING, vk_params, &mut h),
            NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
        );
        assert_eq!(h, 0);
        assert_eq!(
            NVSDK_NGX_VULKAN_EvaluateFeature(0, 1, vk_params, 0),
            NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
        );
        assert_eq!(
            NVSDK_NGX_VULKAN_ReleaseFeature(1),
            NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
        );
        assert_eq!(
            NVSDK_NGX_D3D12_DestroyParameters(vk_params),
            NVSDK_NGX_RESULT_SUCCESS
        );
    }

    #[test]
    fn ngx_param_vtable_matches_msvc_reverse_overload_order() {
        let vt = ngx_param_vtable();
        assert_eq!(vt[0], ngx_param_set_ptr as *const () as usize);
        assert_eq!(vt[1], ngx_param_set_ptr as *const () as usize);
        assert_eq!(vt[2], ngx_param_set_ptr as *const () as usize);
        assert_eq!(vt[3], ngx_param_set_i as *const () as usize);
        assert_eq!(vt[4], ngx_param_set_ui as *const () as usize);
        assert_eq!(vt[7], ngx_param_set_ull as *const () as usize);
        assert_eq!(vt[8], ngx_param_get_ptr as *const () as usize);
        assert_eq!(vt[9], ngx_param_get_ptr as *const () as usize);
        assert_eq!(vt[10], ngx_param_get_ptr as *const () as usize);
        assert_eq!(vt[11], ngx_param_get_i as *const () as usize);
        assert_eq!(vt[12], ngx_param_get_ui as *const () as usize);
        assert_eq!(vt[13], ngx_param_get_d as *const () as usize);
        assert_eq!(vt[14], ngx_param_get_f as *const () as usize);
        assert_eq!(vt[15], ngx_param_get_ull as *const () as usize);
        assert_eq!(vt[16], ngx_param_reset as *const () as usize);

        unsafe {
            let p = alloc_raw_params(false);
            assert_ne!(p, 0);
            param_set_ptr(p, "k.ptr", 0x1234_5678);
            param_set_i(p, "k.i", -42);
            param_set_ui(p, "k.ui", 3);
            param_set_f(p, "k.f", 0.75);
            param_set_ull(p, "k.ull", 0xDEAD_BEEF_CAFE_0001);
            assert_eq!(param_get_i(p, "k.i"), Some(-42));
            assert_eq!(param_get_ui(p, "k.ui"), Some(3));
            let mut got_ptr = 0usize;
            let mut got_f = 0.0f32;
            let mut got_ull = 0u64;
            assert_eq!(ngx_param_get_ptr(p, b"k.ptr\0".as_ptr(), &mut got_ptr), NVSDK_NGX_RESULT_SUCCESS);
            assert_eq!(ngx_param_get_f(p, b"k.f\0".as_ptr(), &mut got_f), NVSDK_NGX_RESULT_SUCCESS);
            assert_eq!(ngx_param_get_ull(p, b"k.ull\0".as_ptr(), &mut got_ull), NVSDK_NGX_RESULT_SUCCESS);
            assert_eq!(got_ptr, 0x1234_5678);
            assert!((got_f - 0.75).abs() < 1e-6);
            assert_eq!(got_ull, 0xDEAD_BEEF_CAFE_0001);
            param_reset(p);
            assert_eq!(param_get_ui(p, "k.ui"), None);
            destroy_raw_params(p);
        }
    }

    #[test]
    fn ngx_frame_generation_propagates_invalid_and_unavailable_outcomes() {
        let mut params = 0usize;
        assert_eq!(
            NVSDK_NGX_D3D12_AllocateParameters(&mut params),
            NVSDK_NGX_RESULT_SUCCESS
        );
        let fg_handle = NEXT_NGX_HANDLE.fetch_add(1, Ordering::Relaxed);
        ngx_features().lock().unwrap().insert(
            fg_handle,
            NgxFeatureState {
                feature_id: NVSDK_NGX_FEATURE_FRAME_GENERATION,
                out_size: [64, 64],
                first_eval: true,
                ..Default::default()
            },
        );

        // Readable dummy COM object whose vtable does not match `CommandList` or `Resource`.
        let foreign_vtbl = [0usize; 4];
        let mut foreign_obj = foreign_vtbl.as_ptr() as usize;
        let foreign = (&mut foreign_obj as *mut usize) as usize;

        // Null command list and missing required resources must fail instead of returning success.
        assert_eq!(
            NVSDK_NGX_D3D12_EvaluateFeature(0, fg_handle, params, 0),
            NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
        );
        assert_eq!(
            NVSDK_NGX_D3D12_EvaluateFeature(foreign, fg_handle, params, 0),
            NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
        );
        assert_eq!(
            NVSDK_NGX_D3D12_EvaluateFeature(foreign, fg_handle, 0, 0),
            NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
        );

        unsafe {
            ngx_param_set_ptr(params, b"Color\0".as_ptr(), foreign);
            ngx_param_set_ptr(params, b"Output\0".as_ptr(), foreign);
            ngx_param_set_ptr(params, b"Depth\0".as_ptr(), foreign);
            ngx_param_set_ptr(params, b"MotionVectors\0".as_ptr(), foreign);
        }
        // Foreign command list fails honestly.
        assert_eq!(
            NVSDK_NGX_D3D12_EvaluateFeature(foreign, fg_handle, params, 0),
            NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
        );

        unsafe {
            if let Some((alloc, list)) = crate::d3d12::cmdlist::create_internal_direct_pair() {
                // `create_internal_direct_pair` returns a closed list; foreign resources also reject.
                assert_eq!(
                    crate::d3d12::cmdlist::reset_list(list, alloc),
                    0
                );
                assert_eq!(
                    NVSDK_NGX_D3D12_EvaluateFeature(list as usize, fg_handle, params, 0),
                    NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
                );
                if let (Some(color), Some(output), Some(depth), Some(motion)) = (
                    crate::d3d12::cmdlist::create_fg_output_resource(64, 64, 28),
                    crate::d3d12::cmdlist::create_fg_output_resource(32, 32, 28),
                    crate::d3d12::cmdlist::create_fg_output_resource(64, 64, 28),
                    crate::d3d12::cmdlist::create_fg_output_resource(64, 64, 28),
                ) {
                    ngx_param_set_ptr(params, b"Color\0".as_ptr(), color as usize);
                    ngx_param_set_ptr(params, b"Output\0".as_ptr(), output as usize);
                    ngx_param_set_ptr(params, b"Depth\0".as_ptr(), depth as usize);
                    ngx_param_set_ptr(params, b"MotionVectors\0".as_ptr(), motion as usize);

                    // Backend returns `Ok(false)` (either because MetalFX is disabled/unsupported
                    // or because color 64x64 != output 32x32); must NOT report success.
                    assert_eq!(
                        NVSDK_NGX_D3D12_EvaluateFeature(list as usize, fg_handle, params, 0),
                        NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED
                    );

                    let _ = crate::d3d12::cmdlist::close_list(list);
                    assert_eq!(
                        NVSDK_NGX_D3D12_EvaluateFeature(list as usize, fg_handle, params, 0),
                        NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
                    );

                    crate::d3d12::cs::flush();
                    crate::d3d12::cmdlist::release_com(motion);
                    crate::d3d12::cmdlist::release_com(depth);
                    crate::d3d12::cmdlist::release_com(output);
                    crate::d3d12::cmdlist::release_com(color);
                } else {
                    let _ = crate::d3d12::cmdlist::close_list(list);
                    crate::d3d12::cs::flush();
                }
                crate::d3d12::cmdlist::release_com(list);
                crate::d3d12::cmdlist::release_com(alloc);
            }
        }

        // Failed evaluations must leave `first_eval` set so history is still reset once valid.
        assert!(ngx_features().lock().unwrap().get(&fg_handle).unwrap().first_eval);
        assert_eq!(
            NVSDK_NGX_D3D12_ReleaseFeature(fg_handle),
            NVSDK_NGX_RESULT_SUCCESS
        );
        assert_eq!(
            NVSDK_NGX_D3D12_DestroyParameters(params),
            NVSDK_NGX_RESULT_SUCCESS
        );
    }

    #[test]
    fn ngx_d3d12_get_feature_requirements_abi_and_features() {
        #[repr(C)]
        struct DiscoveryPrefix {
            sdk_version: u32,
            feature_id: u32,
        }
        #[repr(C)]
        struct Requirement {
            feature_supported: u32,
            min_hw_architecture: u32,
            min_os_version: [u8; 255],
        }
        assert_eq!(std::mem::size_of::<Requirement>(), 264);
        assert_eq!(std::mem::offset_of!(Requirement, feature_supported), 0);
        assert_eq!(std::mem::offset_of!(Requirement, min_hw_architecture), 4);
        assert_eq!(std::mem::offset_of!(Requirement, min_os_version), 8);

        let info = DiscoveryPrefix { sdk_version: 0x15, feature_id: NVSDK_NGX_FEATURE_RAY_RECONSTRUCTION };
        let mut req = Requirement { feature_supported: 99, min_hw_architecture: 99, min_os_version: [0xAA; 255] };
        unsafe {
            assert_eq!(
                NVSDK_NGX_D3D12_GetFeatureRequirements(0, std::ptr::null(), &mut req as *mut _ as *mut c_void),
                NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
            );
            assert_eq!(
                NVSDK_NGX_D3D12_GetFeatureRequirements(0, &info as *const _ as *const c_void, std::ptr::null_mut()),
                NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
            );
        }

        let query = |feature_id: u32| -> (u32, u32, String) {
            let mut d_buf = [0u8; 16];
            let mut r_buf = [0xAAu8; 272];
            // Offset by 1 byte to exercise unaligned reads/writes.
            d_buf[1..5].copy_from_slice(&0x15u32.to_le_bytes());
            d_buf[5..9].copy_from_slice(&feature_id.to_le_bytes());
            let rc = unsafe {
                NVSDK_NGX_D3D12_GetFeatureRequirements(
                    0,
                    d_buf[1..].as_ptr() as *const c_void,
                    r_buf[1..].as_mut_ptr() as *mut c_void,
                )
            };
            assert_eq!(rc, NVSDK_NGX_RESULT_SUCCESS);
            let sup = u32::from_le_bytes(r_buf[1..5].try_into().unwrap());
            let arch = u32::from_le_bytes(r_buf[5..9].try_into().unwrap());
            let os = CStr::from_bytes_until_nul(&r_buf[9..264])
                .unwrap()
                .to_str()
                .unwrap()
                .to_string();
            (sup, arch, os)
        };

        for fid in [
            NVSDK_NGX_FEATURE_SUPER_SAMPLING,
            NVSDK_NGX_FEATURE_IMAGE_SIGNAL_PROCESSING,
            NVSDK_NGX_FEATURE_RAY_RECONSTRUCTION,
        ] {
            let (sup, arch, os) = query(fid);
            assert_eq!(sup, NGX_FEATURE_SUPPORT_SUPPORTED, "feature {fid} should be supported");
            assert_eq!(arch, NGX_GPU_ARCH_TURING);
            assert_eq!(os, "10.0.19041.0");
        }
        let expected_fg_sup = if crate::dlssg_host::is_enabled()
            || crate::d3d12::cmdlist::frame_interpolate_enabled()
        {
            NGX_FEATURE_SUPPORT_SUPPORTED
        } else {
            NGX_FEATURE_SUPPORT_ADAPTER_UNSUPPORTED
        };
        assert_eq!(query(NVSDK_NGX_FEATURE_FRAME_GENERATION), (expected_fg_sup, NGX_GPU_ARCH_ADA, "10.0.19041.0".into()));
        assert_eq!(query(NVSDK_NGX_FEATURE_DEEP_DVC).0, NGX_FEATURE_SUPPORT_NOT_IMPLEMENTED);
        assert_eq!(query(999).0, NGX_FEATURE_SUPPORT_NOT_IMPLEMENTED);
    }

    #[test]
    fn ngx_ray_reconstruction_canonical_gbuffer_packed_roughness_and_matrices() {
        let mut params = 0usize;
        assert_eq!(
            NVSDK_NGX_D3D12_GetCapabilityParameters(&mut params),
            NVSDK_NGX_RESULT_SUCCESS
        );
        let w2v = [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0];
        let v2c = [16.0f32, 0.0, 0.0, 0.0, 0.0, 1.5, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.1, 0.0];
        unsafe {
            for (key, expected) in [
                (b"SuperSamplingDenoising.NeedsUpdatedDriver\0".as_slice(), 0),
                (b"SuperSamplingDenoising.MinDriverVersionMajor\0".as_slice(), 512),
                (b"SuperSamplingDenoising.MinDriverVersionMinor\0".as_slice(), 0),
                (b"SuperSampling.MinDriverVersionMajor\0".as_slice(), 512),
                (b"SuperSampling.MinDriverVersionMinor\0".as_slice(), 0),
            ] {
                let mut v = -1i32;
                assert_eq!(ngx_param_get_i(params, key.as_ptr(), &mut v), NVSDK_NGX_RESULT_SUCCESS);
                assert_eq!(v, expected, "key {:?}", CStr::from_bytes_with_nul(key));
            }
            ngx_param_set_ptr(params, b"Color\0".as_ptr(), 0x1000);
            ngx_param_set_ptr(params, b"Output\0".as_ptr(), 0x2000);
            ngx_param_set_ptr(params, b"Depth\0".as_ptr(), 0x3000);
            ngx_param_set_ptr(params, b"MotionVectors\0".as_ptr(), 0x4000);
            ngx_param_set_ptr(params, b"GBuffer.DiffuseAlbedo\0".as_ptr(), 0x5100);
            ngx_param_set_ptr(params, b"GBuffer.SpecularAlbedo\0".as_ptr(), 0x6100);
            ngx_param_set_ptr(params, b"GBuffer.Normals\0".as_ptr(), 0x7100);
            ngx_param_set_ptr(params, b"GBuffer.Roughness\0".as_ptr(), 0x8100);
            ngx_param_set_ptr(params, b"DLSS.TransparencyLayer\0".as_ptr(), 0xa100);
            ngx_param_set_ptr(params, b"WorldToViewMatrix\0".as_ptr(), w2v.as_ptr() as usize);
            ngx_param_set_ptr(params, b"ViewToClipMatrix\0".as_ptr(), v2c.as_ptr() as usize);
        }
        let (unpacked, _) = {
            let guard = ngx_params().lock().unwrap();
            let block = guard.get(&params).unwrap();
            unsafe { build_denoised_desc(block, 0, 0, false, [1920, 1080], 0, false, true) }.unwrap()
        };
        assert_eq!(unpacked.diffuse_albedo as usize, 0x5100);
        assert_eq!(unpacked.specular_albedo as usize, 0x6100);
        assert_eq!(unpacked.normal as usize, 0x7100);
        assert_eq!(unpacked.roughness as usize, 0x8100);
        assert_eq!(unpacked.transparency_overlay as usize, 0xa100);
        assert!(!unpacked.normal_roughness_packed);
        assert_eq!(unpacked.world_to_view, Some(w2v));
        assert_eq!(unpacked.view_to_clip, Some(v2c));

        // Packed mode at CreateFeature omits separate roughness and flags `normal_roughness_packed`.
        let (packed, _) = {
            let guard = ngx_params().lock().unwrap();
            let block = guard.get(&params).unwrap();
            unsafe { build_denoised_desc(block, 0, 0, false, [1920, 1080], 0, true, false) }.unwrap()
        };
        assert!(packed.normal_roughness_packed);
        assert!(packed.roughness.is_null());

        // Eval-block `DLSS.Roughness.Mode` also overrides create-time unpacked mode.
        unsafe { ngx_param_set_ui(params, b"DLSS.Roughness.Mode\0".as_ptr(), 1) };
        let mut handle = 0usize;
        assert_eq!(
            NVSDK_NGX_D3D12_CreateFeature(0, NVSDK_NGX_FEATURE_RAY_RECONSTRUCTION, params, &mut handle),
            NVSDK_NGX_RESULT_SUCCESS
        );
        assert!(ngx_features().lock().unwrap().get(&handle).unwrap().roughness_packed);
        let (packed_eval, _) = {
            let guard = ngx_params().lock().unwrap();
            let block = guard.get(&params).unwrap();
            unsafe { build_denoised_desc(block, 0, 0, false, [1920, 1080], 0, false, false) }.unwrap()
        };
        assert!(packed_eval.normal_roughness_packed);
        assert!(packed_eval.roughness.is_null());

        assert_eq!(NVSDK_NGX_D3D12_ReleaseFeature(handle), NVSDK_NGX_RESULT_SUCCESS);
        assert_eq!(NVSDK_NGX_D3D12_DestroyParameters(params), NVSDK_NGX_RESULT_SUCCESS);
    }
}
