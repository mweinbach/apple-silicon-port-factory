//! Host runtime for NVIDIA's unmodified `nvngx_dlssg.dll` (310.x, 2×–4× MFG).
//!
//! Strictly opt-in (`PORT_DLSSG=1` or `PORT_DLSSG_DLL=/path/to/nvngx_dlssg.dll`).
//! When disabled (default), zero DLL loading or per-frame overhead occurs and
//! DLSS Frame Generation stays on the built-in `MTL4FXFrameInterpolator` bridge.
//!
//! How it works:
//! 1. Loads the user-supplied `nvngx_dlssg.dll` directly through
//!    [`crate::LoaderOps::load_host_library`] (bypassing `dll_map.rs`'s builtin
//!    `nvngx_dlss.dll` redirect) and initializes it on the active `ID3D12Device`.
//! 2. Wraps every call into the DLL with [`crate::misc::nvapi64::with_dlssg_call`] so
//!    `NvAPI_Initialize`, `NvAPI_GPU_GetArchInfo` (Blackwell `0x1b0` for 2×–4×
//!    MFG), driver version `572.16`, `NvAPI_D3D12_IsFatbinPTXSupported`, and the
//!    `GetModuleHandleExW(FROM_ADDRESS)` caller-path check succeed strictly for
//!    `nvngx_dlssg.dll` without affecting the host game's NVAPI queries.
//! 3. `nvngx_dlssg.dll` compiles its embedded CUDA fatbin/PTX kernels through
//!    our `NvAPI_D3D12_CreateCubinComputeShader*` bridge (`d3d12-metal`'s
//!    clean-room PTX-to-MSL 4.0 runtime) and dispatches them straight onto the
//!    D3D12 command list.
//!
//! Zero NVIDIA binaries, weights, or shader code are stored in this repository.

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::misc::nvapi64::with_dlssg_call;
use crate::misc::nvngx_dlss::{
    alloc_raw_params, destroy_raw_params, param_get_i, param_get_ui, param_reset, param_set_f,
    param_set_i, param_set_ptr, param_set_ui, param_set_ull, NVSDK_NGX_FEATURE_FRAME_GENERATION,
    NVSDK_NGX_RESULT_SUCCESS,
};

const NVSDK_NGX_VERSION_API: u64 = 0x15;

/// Optional rectangular sub-region (`left, top, width, height`).
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Subrect {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

/// Camera and motion-vector constants forwarded to `nvngx_dlssg.dll`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DlssgCamera {
    pub view_to_clip: [f32; 16],
    pub clip_to_view: [f32; 16],
    pub clip_to_lens: [f32; 16],
    pub clip_to_prev: [f32; 16],
    pub prev_to_clip: [f32; 16],
    pub pos: [f32; 3],
    pub up: [f32; 3],
    pub right: [f32; 3],
    pub fwd: [f32; 3],
    pub pinhole_offset: [f32; 2],
    pub jitter: [f32; 2],
    pub mvec_scale_uv: [f32; 2],
    pub mvec_invalid_value: f32,
    pub near: f32,
    pub far: f32,
    pub fov: f32,
    pub aspect: f32,
    pub depth_inverted: bool,
    pub camera_motion_included: bool,
    pub mvec_dilated: bool,
    pub ortho: bool,
    pub reset: bool,
}

/// Inputs for generating `outputs.len()` (`1..=3`) intermediate frames for a
/// single game-rendered frame (`frame_id`).
#[derive(Clone, Debug)]
pub(crate) struct DlssgEvalInputs {
    pub vp_id: u32,
    pub frame_id: u64,
    pub width: u32,
    pub height: u32,
    pub backbuffer_format: u32,
    pub is_hdr: bool,
    pub dynamic_res: bool,
    pub backbuffer: *mut c_void,
    pub hudless: *mut c_void,
    pub ui: *mut c_void,
    pub depth: *mut c_void,
    pub mvecs: *mut c_void,
    pub backbuffer_rect: Subrect,
    pub hudless_rect: Subrect,
    pub ui_rect: Subrect,
    pub depth_rect: Subrect,
    pub mvecs_rect: Subrect,
    pub mvecs_size: [u32; 2],
    pub depth_size: [u32; 2],
    pub camera: DlssgCamera,
}

fn parse_bool_env(name: &str) -> Option<bool> {
    let v = std::env::var(name).ok()?;
    let t = v.trim();
    if t.is_empty() {
        return None;
    }
    Some(!matches!(
        t.to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    ))
}

/// True when the user opted into running the real `nvngx_dlssg.dll` host
/// (`PORT_DLSSG=1` or non-empty `PORT_DLSSG_DLL` / `PORT_DLSSG_PATH`).
pub fn is_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        if let Some(b) = parse_bool_env("PORT_DLSSG") {
            return b;
        }
        resolve_dll_path_explicit().is_some()
    })
}

/// Optional override for the total frame-rate multiplier (`0` = follow game,
/// `2` = 1 generated frame, `3` = 2 generated frames, `4` = 3 generated frames).
pub fn multiplier_override() -> u32 {
    static MULT: OnceLock<u32> = OnceLock::new();
    *MULT.get_or_init(|| {
        std::env::var("PORT_DLSSG_MULTIPLIER")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .map_or(0, |m| match m {
                2 | 3 | 4 => m,
                _ => 0,
            })
    })
}

/// True when present-time frame pacing (`presentAfterMinimumDuration`) is enabled
/// (default `true`; `PORT_DLSSG_PACING=0` disables).
pub fn pacing_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_bool_env("PORT_DLSSG_PACING").unwrap_or(true))
}

fn resolve_dll_path_explicit() -> Option<PathBuf> {
    for key in ["PORT_DLSSG_DLL", "PORT_DLSSG_PATH"] {
        if let Some(v) = std::env::var_os(key).filter(|s| !s.is_empty()) {
            return Some(PathBuf::from(v));
        }
    }
    None
}

/// Resolve the host path to `nvngx_dlssg.dll` (`PORT_DLSSG_DLL` / `PORT_DLSSG_PATH`,
/// or `nvngx_dlssg.dll` next to the guest executable when `PORT_DLSSG=1`).
pub fn resolve_dll_path() -> Option<PathBuf> {
    if let Some(p) = resolve_dll_path_explicit() {
        return Some(p);
    }
    if let Some(loader) = crate::try_loader() {
        if let Some(win_exe) = loader.module_path(None) {
            if let Some(host_exe) = crate::path::to_host(&win_exe) {
                if let Some(dir) = host_exe.parent() {
                    let cand = dir.join("nvngx_dlssg.dll");
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }
    None
}

static D3D_DEVICE: AtomicUsize = AtomicUsize::new(0);

/// Record the `ID3D12Device*` provided by `slSetD3DDevice` or `NVSDK_NGX_D3D12_Init*`.
pub(crate) fn set_device(dev: *mut c_void) {
    if !dev.is_null() {
        D3D_DEVICE.store(dev as usize, Ordering::Release);
    }
}

unsafe extern "win64" fn dlssg_log_callback(
    msg: *const c_char,
    level: u32,
    _component: u32,
) {
    if msg.is_null() {
        return;
    }
    let text = CStr::from_ptr(msg).to_string_lossy();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    match level {
        0 => log::info!(target: "d3d", "dlssg-dll: {trimmed}"),
        1 => log::debug!(target: "d3d", "dlssg-dll: {trimmed}"),
        _ => log::trace!(target: "d3d", "dlssg-dll: {trimmed}"),
    }
}

pub struct DlssgDll {
    #[allow(dead_code)]
    hmod: usize,
    fn_init_ext: usize,
    fn_shutdown1: usize,
    fn_pop_params: usize,
    fn_pop_dev_params: usize,
    fn_create: usize,
    fn_release: usize,
    fn_evaluate: usize,
    fn_set_info_cb: usize,
    pub max_frames_to_generate: u32,
}

unsafe fn proc_addr(loader: &dyn crate::LoaderOps, hmod: usize, name: &str) -> Result<usize, String> {
    loader
        .get_proc_address(hmod, crate::ProcName::Name(name))
        .ok_or_else(|| format!("dlssg: missing export {name} in nvngx_dlssg.dll"))
}

/// Load and initialize `nvngx_dlssg.dll` once against `dev` (or the recorded/singleton
/// `ID3D12Device`). Failures are logged once and cached so frames never retry-stall.
pub unsafe fn ensure_loaded(dev: *mut c_void) -> Result<&'static DlssgDll, String> {
    static INIT: OnceLock<Result<DlssgDll, String>> = OnceLock::new();
    INIT.get_or_init(|| init_once(dev)).as_ref().map_err(Clone::clone)
}

unsafe fn init_once(dev: *mut c_void) -> Result<DlssgDll, String> {
    let path = resolve_dll_path()
        .ok_or_else(|| "dlssg: PORT_DLSSG enabled but nvngx_dlssg.dll path not found (set PORT_DLSSG_DLL)".to_string())?;
    let loader = crate::try_loader()
        .ok_or_else(|| "dlssg: Win32 PE loader is not initialized".to_string())?;

    let mut owned_dev = false;
    let device = if !dev.is_null() {
        dev
    } else {
        let cached = D3D_DEVICE.load(Ordering::Acquire) as *mut c_void;
        if !cached.is_null() {
            cached
        } else {
            let cur = crate::d3d12::device::current_device_iface();
            if cur.is_null() {
                return Err("dlssg: no active ID3D12Device".into());
            }
            owned_dev = true;
            cur
        }
    };

    let t0 = std::time::Instant::now();
    let hmod = with_dlssg_call(|| loader.load_host_library(&path))
        .map_err(|e| format!("dlssg: load_host_library({}) failed (win32 err {e})", path.display()))?;

    let fn_init_ext = proc_addr(loader, hmod, "NVSDK_NGX_D3D12_Init_Ext")?;
    let fn_shutdown1 = loader
        .get_proc_address(hmod, crate::ProcName::Name("NVSDK_NGX_D3D12_Shutdown1"))
        .unwrap_or(0);
    let fn_pop_params = loader
        .get_proc_address(hmod, crate::ProcName::Name("NVSDK_NGX_D3D12_PopulateParameters_Impl"))
        .unwrap_or(0);
    let fn_pop_dev_params = loader
        .get_proc_address(hmod, crate::ProcName::Name("NVSDK_NGX_D3D12_PopulateDeviceParameters_Impl"))
        .unwrap_or(0);
    let fn_create = proc_addr(loader, hmod, "NVSDK_NGX_D3D12_CreateFeature")?;
    let fn_release = proc_addr(loader, hmod, "NVSDK_NGX_D3D12_ReleaseFeature")?;
    let fn_evaluate = proc_addr(loader, hmod, "NVSDK_NGX_D3D12_EvaluateFeature")?;
    let fn_set_info_cb = loader
        .get_proc_address(hmod, crate::ProcName::Name("NVSDK_NGX_SetInfoCallback"))
        .unwrap_or(0);

    if fn_set_info_cb != 0 {
        let cb = dlssg_log_callback as *const () as usize;
        crate::register_native_va(cb as u64, cb);
        let _ = with_dlssg_call(|| crate::call_guest8(fn_set_info_cb, cb as u64, 0, 0, 0, 0, 0, 0, 0));
    }

    let app_data_w: Vec<u16> = "C:\\Users\\Public\\Documents\\NGX\0".encode_utf16().collect();
    let init_params = alloc_raw_params(false);
    param_set_ui(init_params, "Context.GPU.ArchID", 0x1B0);
    param_set_ui(init_params, "LoggingLevel", 1);

    let init_res = with_dlssg_call(|| {
        crate::call_guest8(
            fn_init_ext,
            1, // InApplicationId
            app_data_w.as_ptr() as u64,
            device as u64,
            NVSDK_NGX_VERSION_API,
            init_params as u64,
            0,
            0,
            0,
        ) as i32
    });
    if owned_dev {
        crate::d3d12::com::com_release(device);
    }
    if init_res != NVSDK_NGX_RESULT_SUCCESS {
        destroy_raw_params(init_params);
        let msg = format!(
            "dlssg: NVSDK_NGX_D3D12_Init_Ext({}) failed: {init_res:#x}",
            path.display()
        );
        log::warn!(target: "d3d", "{msg}");
        return Err(msg);
    }

    let cap_params = alloc_raw_params(false);
    if fn_pop_params != 0 {
        let _ = with_dlssg_call(|| crate::call_guest8(fn_pop_params, cap_params as u64, 0, 0, 0, 0, 0, 0, 0));
    }
    if fn_pop_dev_params != 0 {
        let _ = with_dlssg_call(|| crate::call_guest8(fn_pop_dev_params, cap_params as u64, 0, 0, 0, 0, 0, 0, 0));
    }
    let avail = param_get_i(cap_params, "DLSSG.Available")
        .or_else(|| param_get_i(cap_params, "FrameGeneration.Available"))
        .unwrap_or(1);
    let max_mfg = param_get_ui(cap_params, "DLSSG.MultiFrameCountMax")
        .unwrap_or(3)
        .clamp(1, 5);
    destroy_raw_params(cap_params);
    destroy_raw_params(init_params);

    log::info!(
        target: "d3d",
        "dlssg: loaded {} in {:.0} ms (available={avail}, max_frames_to_generate={max_mfg})",
        path.display(),
        t0.elapsed().as_secs_f64() * 1000.0,
    );

    Ok(DlssgDll {
        hmod,
        fn_init_ext,
        fn_shutdown1,
        fn_pop_params,
        fn_pop_dev_params,
        fn_create,
        fn_release,
        fn_evaluate,
        fn_set_info_cb,
        max_frames_to_generate: max_mfg,
    })
}

/// Reported max interpolated frames per real frame (`1..=5`, default `3` = 4× MFG
/// before the DLL is loaded so games expose 2×/3×/4× options in UI).
pub(crate) fn max_frames_to_generate() -> u32 {
    if !is_enabled() {
        return 1;
    }
    3
}

struct Session {
    handle: usize,
    params: usize,
    matrices: Box<[[f32; 16]; 5]>,
    width: u32,
    height: u32,
    format: u32,
    mfc: u32,
    eval_count: u64,
}
unsafe impl Send for Session {}

impl Session {
    unsafe fn destroy(self, dll: &DlssgDll) {
        if self.handle != 0 {
            let _ = with_dlssg_call(|| {
                crate::call_guest8(dll.fn_release, self.handle as u64, 0, 0, 0, 0, 0, 0, 0)
            });
        }
        destroy_raw_params(self.params);
        drop(self.matrices);
    }
}

fn sessions() -> &'static Mutex<HashMap<u32, Session>> {
    static MAP: OnceLock<Mutex<HashMap<u32, Session>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn effective_mfc(requested: u32, max_mfg: u32) -> u32 {
    let over = multiplier_override();
    let want = if over >= 2 { over - 1 } else { requested.max(1) };
    want.clamp(1, max_mfg.min(3))
}

fn set_subrect(params: usize, prefix: &str, r: Subrect, fallback_w: u32, fallback_h: u32) {
    let (w, h) = if r.width > 0 && r.height > 0 {
        (r.width, r.height)
    } else {
        (fallback_w, fallback_h)
    };
    param_set_ui(params, &format!("{prefix}SubrectBaseX"), r.left);
    param_set_ui(params, &format!("{prefix}SubrectBaseY"), r.top);
    param_set_ui(params, &format!("{prefix}SubrectWidth"), w);
    param_set_ui(params, &format!("{prefix}SubrectHeight"), h);
}

static LOGGED_FIRST_EVAL: AtomicBool = AtomicBool::new(false);

/// Generate up to `outputs.len()` (`1..=3`) intermediate frames onto `cmd_list`
/// using the loaded `nvngx_dlssg.dll`. Returns the number of valid interpolated
/// frames written (`0` on reset/cut frames where `DLSSG.OutputDisableInterpolation`
/// is set or on error).
pub(crate) unsafe fn evaluate_streamline_fg(
    cmd_list: *mut c_void,
    inp: &DlssgEvalInputs,
    outputs: &[*mut c_void],
) -> Result<usize, String> {
    if cmd_list.is_null() || inp.backbuffer.is_null() || outputs.is_empty() {
        return Ok(0);
    }
    let dll = ensure_loaded(std::ptr::null_mut())?;
    let mfc = effective_mfc(outputs.len() as u32, dll.max_frames_to_generate).min(outputs.len() as u32);
    let bb_fmt = crate::d3d12::cmdlist::uav_linear_dxgi_format(inp.backbuffer_format);

    let mut map = sessions().lock().unwrap();
    let need_recreate = map.get(&inp.vp_id).is_none_or(|s| {
        s.width != inp.width || s.height != inp.height || s.format != bb_fmt || s.mfc != mfc
    });
    if need_recreate {
        if let Some(old) = map.remove(&inp.vp_id) {
            old.destroy(dll);
        }
        let params = alloc_raw_params(false);
        param_set_ui(params, "Width", inp.width);
        param_set_ui(params, "Height", inp.height);
        param_set_ui(params, "OutWidth", inp.width);
        param_set_ui(params, "OutHeight", inp.height);
        param_set_ui(params, "DLSSG.InternalWidth", inp.width);
        param_set_ui(params, "DLSSG.InternalHeight", inp.height);
        param_set_ui(params, "DLSSG.BackbufferFormat", bb_fmt);
        param_set_ui(params, "DLSSG.MultiFrameCount", mfc);
        param_set_ui(params, "DLSSG.ColorBuffersHDR", u32::from(inp.is_hdr));
        param_set_ui(params, "DLSSG.DynamicResolution", u32::from(inp.dynamic_res));
        param_set_ui(params, "DLSSG.DepthInverted", u32::from(inp.camera.depth_inverted));
        param_set_ui(params, "DLSSG.MvecDilated", u32::from(inp.camera.mvec_dilated));
        param_set_f(params, "DLSSG.MvecInvalidValue", inp.camera.mvec_invalid_value);
        param_set_ui(params, "DLSSG.MenuDetectionEnabled", 0);
        param_set_ui(params, "DLSSG.AsyncCreateEnabled", 0);
        param_set_ui(params, "CreationNodeMask", 1);
        param_set_ui(params, "VisibilityNodeMask", 1);

        let mut handle: usize = 0;
        let t0 = std::time::Instant::now();
        let res = with_dlssg_call(|| {
            crate::call_guest8(
                dll.fn_create,
                cmd_list as u64,
                NVSDK_NGX_FEATURE_FRAME_GENERATION as u64,
                params as u64,
                (&mut handle as *mut usize) as u64,
                0,
                0,
                0,
                0,
            ) as i32
        });
        if res != NVSDK_NGX_RESULT_SUCCESS || handle == 0 {
            destroy_raw_params(params);
            return Err(format!(
                "dlssg: CreateFeature({}x{}, fmt={bb_fmt}, mfc={mfc}) failed: {res:#x}",
                inp.width, inp.height
            ));
        }
        log::info!(
            target: "d3d",
            "dlssg: created feature vp={} {}x{} fmt={bb_fmt} hdr={} mfc={mfc} in {:.0} ms",
            inp.vp_id,
            inp.width,
            inp.height,
            inp.is_hdr,
            t0.elapsed().as_secs_f64() * 1000.0,
        );
        map.insert(
            inp.vp_id,
            Session {
                handle,
                params,
                matrices: Box::new([[0.0; 16]; 5]),
                width: inp.width,
                height: inp.height,
                format: bb_fmt,
                mfc,
                eval_count: 0,
            },
        );
    }

    let sess = map.get_mut(&inp.vp_id).unwrap();
    sess.matrices[0] = inp.camera.view_to_clip;
    sess.matrices[1] = inp.camera.clip_to_view;
    sess.matrices[2] = inp.camera.clip_to_lens;
    sess.matrices[3] = inp.camera.clip_to_prev;
    sess.matrices[4] = inp.camera.prev_to_clip;

    let cubin_before = d3d12_metal::metal::cubin::launch_count();
    let mut produced = 0usize;
    let p = sess.params;
    for idx in 0..mfc {
        let out_res = outputs[idx as usize];
        if out_res.is_null() {
            break;
        }
        param_reset(p);
        param_set_ptr(p, "DLSSG.Backbuffer", inp.backbuffer as usize);
        if !inp.hudless.is_null() {
            param_set_ptr(p, "DLSSG.HUDLess", inp.hudless as usize);
        }
        if !inp.ui.is_null() {
            param_set_ptr(p, "DLSSG.UI", inp.ui as usize);
        }
        if !inp.depth.is_null() {
            param_set_ptr(p, "DLSSG.Depth", inp.depth as usize);
        }
        if !inp.mvecs.is_null() {
            param_set_ptr(p, "DLSSG.MVecs", inp.mvecs as usize);
        }
        param_set_ptr(p, "DLSSG.OutputInterpolated", out_res as usize);
        param_set_ui(p, "DLSSG.MultiFrameCount", mfc);
        // `nvngx_dlssg.dll` uses 1-based `MultiFrameIndex` in `1..=MultiFrameCount`.
        param_set_ui(p, "DLSSG.MultiFrameIndex", idx + 1);
        param_set_ull(p, "DLSSG.BackbufferFrameID", inp.frame_id);
        param_set_ui(p, "DLSSG.BackbufferFormat", bb_fmt);
        param_set_ui(p, "DLSSG.InternalWidth", inp.width);
        param_set_ui(p, "DLSSG.InternalHeight", inp.height);
        param_set_ui(p, "DLSSG.ColorBuffersHDR", u32::from(inp.is_hdr));
        param_set_ui(p, "DLSSG.DynamicResolution", u32::from(inp.dynamic_res));
        param_set_ui(p, "DLSSG.Reset", u32::from((inp.camera.reset || sess.eval_count == 0) && idx == 0));
        param_set_ui(p, "DLSSG.MustCallEval", 1);
        param_set_ui(p, "DLSSG.NotRenderingGameFrames", 0);
        param_set_ui(p, "DLSSG.DepthInverted", u32::from(inp.camera.depth_inverted));
        param_set_ui(p, "DLSSG.MvecDilated", u32::from(inp.camera.mvec_dilated));
        param_set_f(p, "DLSSG.MvecInvalidValue", inp.camera.mvec_invalid_value);
        param_set_f(p, "DLSSG.MvecScaleX", inp.camera.mvec_scale_uv[0]);
        param_set_f(p, "DLSSG.MvecScaleY", inp.camera.mvec_scale_uv[1]);
        param_set_f(p, "DLSSG.JitterOffsetX", inp.camera.jitter[0]);
        param_set_f(p, "DLSSG.JitterOffsetY", inp.camera.jitter[1]);
        param_set_f(p, "DLSSG.CameraNear", inp.camera.near);
        param_set_f(p, "DLSSG.CameraFar", inp.camera.far);
        param_set_f(p, "DLSSG.CameraFOV", inp.camera.fov);
        param_set_f(p, "DLSSG.CameraAspectRatio", inp.camera.aspect);
        param_set_ui(p, "DLSSG.CameraMotionIncluded", u32::from(inp.camera.camera_motion_included));
        param_set_ui(p, "DLSSG.OrthoProjection", u32::from(inp.camera.ortho));
        param_set_f(p, "DLSSG.CameraPosX", inp.camera.pos[0]);
        param_set_f(p, "DLSSG.CameraPosY", inp.camera.pos[1]);
        param_set_f(p, "DLSSG.CameraPosZ", inp.camera.pos[2]);
        param_set_f(p, "DLSSG.CameraUpX", inp.camera.up[0]);
        param_set_f(p, "DLSSG.CameraUpY", inp.camera.up[1]);
        param_set_f(p, "DLSSG.CameraUpZ", inp.camera.up[2]);
        param_set_f(p, "DLSSG.CameraRightX", inp.camera.right[0]);
        param_set_f(p, "DLSSG.CameraRightY", inp.camera.right[1]);
        param_set_f(p, "DLSSG.CameraRightZ", inp.camera.right[2]);
        param_set_f(p, "DLSSG.CameraFwdX", inp.camera.fwd[0]);
        param_set_f(p, "DLSSG.CameraFwdY", inp.camera.fwd[1]);
        param_set_f(p, "DLSSG.CameraFwdZ", inp.camera.fwd[2]);
        param_set_f(p, "DLSSG.CameraPinholeOffsetX", inp.camera.pinhole_offset[0]);
        param_set_f(p, "DLSSG.CameraPinholeOffsetY", inp.camera.pinhole_offset[1]);
        param_set_ptr(p, "DLSSG.CameraViewToClip", sess.matrices[0].as_ptr() as usize);
        param_set_ptr(p, "DLSSG.ClipToCameraView", sess.matrices[1].as_ptr() as usize);
        param_set_ptr(p, "DLSSG.ClipToLensClip", sess.matrices[2].as_ptr() as usize);
        param_set_ptr(p, "DLSSG.ClipToPrevClip", sess.matrices[3].as_ptr() as usize);
        param_set_ptr(p, "DLSSG.PrevClipToClip", sess.matrices[4].as_ptr() as usize);
        let dw = if inp.depth_size[0] > 0 { inp.depth_size[0] } else { inp.width };
        let dh = if inp.depth_size[1] > 0 { inp.depth_size[1] } else { inp.height };
        let mw = if inp.mvecs_size[0] > 0 { inp.mvecs_size[0] } else { inp.width };
        let mh = if inp.mvecs_size[1] > 0 { inp.mvecs_size[1] } else { inp.height };
        set_subrect(p, "DLSSG.Backbuffer", inp.backbuffer_rect, inp.width, inp.height);
        set_subrect(p, "DLSSG.Depth", inp.depth_rect, dw, dh);
        set_subrect(p, "DLSSG.MVecs", inp.mvecs_rect, mw, mh);
        if !inp.hudless.is_null() {
            set_subrect(p, "DLSSG.HUDLess", inp.hudless_rect, inp.width, inp.height);
        }
        if !inp.ui.is_null() {
            set_subrect(p, "DLSSG.UI", inp.ui_rect, inp.width, inp.height);
        }
        param_set_i(p, "DLSSG.OutputDisableInterpolation", 0);

        let res = with_dlssg_call(|| {
            crate::call_guest8(
                dll.fn_evaluate,
                cmd_list as u64,
                sess.handle as u64,
                p as u64,
                0,
                0,
                0,
                0,
                0,
            ) as i32
        });
        if res != NVSDK_NGX_RESULT_SUCCESS {
            return Err(format!("dlssg: EvaluateFeature(idx={idx}/{mfc}) failed: {res:#x}"));
        }
        let disabled = param_get_i(p, "DLSSG.OutputDisableInterpolation").unwrap_or(0);
        if disabled != 0 {
            if idx == 0 {
                sess.eval_count += 1;
                return Ok(0);
            }
            break;
        }
        produced += 1;
    }
    sess.eval_count += 1;
    let cubin_delta = d3d12_metal::metal::cubin::launch_count().saturating_sub(cubin_before);
    static LOGGED_FIRST_CUBIN: AtomicBool = AtomicBool::new(false);
    if !LOGGED_FIRST_EVAL.swap(true, Ordering::Relaxed) {
        log::info!(
            target: "d3d",
            "dlssg: first real EvaluateFeature succeeded (vp={}, {}x{}, mfc={mfc}, produced={produced}, cubin_launches={cubin_delta})",
            inp.vp_id,
            inp.width,
            inp.height,
        );
    } else if cubin_delta > 0 && !LOGGED_FIRST_CUBIN.swap(true, Ordering::Relaxed) {
        log::info!(
            target: "d3d",
            "dlssg: first active-cubin EvaluateFeature (vp={}, {}x{}, mfc={mfc}, produced={produced}, cubin_launches={cubin_delta})",
            inp.vp_id,
            inp.width,
            inp.height,
        );
    }
    let _ = (dll.fn_init_ext, dll.fn_shutdown1, dll.fn_pop_params, dll.fn_pop_dev_params, dll.fn_set_info_cb);
    Ok(produced)
}

/// Release the per-viewport `nvngx_dlssg.dll` feature handle (if any).
pub(crate) unsafe fn release_viewport(vp_id: u32) {
    let Some(sess) = sessions().lock().unwrap().remove(&vp_id) else {
        return;
    };
    if let Ok(dll) = ensure_loaded(std::ptr::null_mut()) {
        sess.destroy(dll);
    } else {
        destroy_raw_params(sess.params);
    }
}

/// Direct NGX passthrough for `NVSDK_NGX_D3D12_CreateFeature(FrameGeneration)`
/// when `PORT_DLSSG=1`.
pub(crate) unsafe fn ngx_create_feature(
    cmd_list: usize,
    params: usize,
) -> Result<usize, i32> {
    let Ok(dll) = ensure_loaded(std::ptr::null_mut()) else {
        return Err(0xBAD0_0001u32 as i32);
    };
    let mut handle: usize = 0;
    let res = with_dlssg_call(|| {
        crate::call_guest8(
            dll.fn_create,
            cmd_list as u64,
            NVSDK_NGX_FEATURE_FRAME_GENERATION as u64,
            params as u64,
            (&mut handle as *mut usize) as u64,
            0,
            0,
            0,
            0,
        ) as i32
    });
    if res == NVSDK_NGX_RESULT_SUCCESS && handle != 0 {
        Ok(handle)
    } else {
        Err(res)
    }
}

/// Direct NGX passthrough for `NVSDK_NGX_D3D12_EvaluateFeature(FrameGeneration)`.
pub(crate) unsafe fn ngx_evaluate_feature(
    cmd_list: usize,
    handle: usize,
    params: usize,
    callback: usize,
) -> i32 {
    let Ok(dll) = ensure_loaded(std::ptr::null_mut()) else {
        return 0xBAD0_0001u32 as i32;
    };
    with_dlssg_call(|| {
        crate::call_guest8(
            dll.fn_evaluate,
            cmd_list as u64,
            handle as u64,
            params as u64,
            callback as u64,
            0,
            0,
            0,
            0,
        ) as i32
    })
}

/// Direct NGX passthrough for `NVSDK_NGX_D3D12_ReleaseFeature(FrameGeneration)`.
pub(crate) unsafe fn ngx_release_feature(handle: usize) -> i32 {
    let Ok(dll) = ensure_loaded(std::ptr::null_mut()) else {
        return NVSDK_NGX_RESULT_SUCCESS;
    };
    with_dlssg_call(|| crate::call_guest8(dll.fn_release, handle as u64, 0, 0, 0, 0, 0, 0, 0) as i32)
}
